//! Pocket AIS (RK3562) Custom Power-Off Charging Animation Manager.
//!
//! Manages the 7 × 24-bit uncompressed Windows BMP frames (`420x280`, pure `#000000`
//! matte) stored on TF card `p1` (`BASEOS_BOOT`, `/dev/mmcblk1p1`) that Rockchip U-Boot
//! `drivers/power/charge_animation.c` displays during powered-off USB-C charging.
//!
//! Safety invariants:
//! - Pocket AIS / RK3562 only (hidden / unavailable on non-Pocket-AIS hosts unless
//!   `FLUXUI_CHARGE_BMP_DIR` or `BASEOS_BOOT_DIR` is explicitly set for testing).
//! - Strictly targets TF card `/dev/mmcblk1p1` (`BASEOS_BOOT`) and NEVER touches
//!   internal eMMC `/dev/mmcblk0`.
//! - Automatically backs up stock factory BMPs into `<boot_dir>/charge_bmp_stock/`
//!   before the first overwrite so users can restore any single frame or all 7 frames.

use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use tiny_http::{Header, Method, Request, Response, StatusCode};

pub const CHARGE_W: usize = 420;
pub const CHARGE_H: usize = 280;
pub const MAX_CHARGE_UPLOAD_BYTES: usize = 16 * 1024 * 1024;
pub const STOCK_BACKUP_DIR: &str = "charge_bmp_stock";
const BOOT_DEV: &str = "/dev/mmcblk1p1";
const TEMP_MOUNT_DIR: &str = "/run/fluxos-boot";

#[derive(Debug, Clone, Copy)]
pub struct ChargeFrameSpec {
    pub name: &'static str,
    pub soc: i32,
    pub label: &'static str,
}

pub const CHARGE_FRAMES: &[ChargeFrameSpec] = &[
    ChargeFrameSpec {
        name: "battery_0.bmp",
        soc: 5,
        label: "电量 0–19% (帧 0)",
    },
    ChargeFrameSpec {
        name: "battery_1.bmp",
        soc: 20,
        label: "电量 20–39% (帧 1)",
    },
    ChargeFrameSpec {
        name: "battery_2.bmp",
        soc: 40,
        label: "电量 40–59% (帧 2)",
    },
    ChargeFrameSpec {
        name: "battery_3.bmp",
        soc: 60,
        label: "电量 60–79% (帧 3)",
    },
    ChargeFrameSpec {
        name: "battery_4.bmp",
        soc: 80,
        label: "电量 80–99% (帧 4)",
    },
    ChargeFrameSpec {
        name: "battery_5.bmp",
        soc: 100,
        label: "已充满 100% (帧 5)",
    },
    ChargeFrameSpec {
        name: "battery_fail.bmp",
        soc: -1,
        label: "低电量 / 告警帧",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitMode {
    Contain,
    Cover,
    Stretch,
}

impl FitMode {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("cover") => FitMode::Cover,
            Some("stretch") => FitMode::Stretch,
            _ => FitMode::Contain,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            FitMode::Contain => "contain",
            FitMode::Cover => "cover",
            FitMode::Stretch => "stretch",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ChargeFrameInfo {
    pub name: String,
    pub soc: i32,
    pub label: String,
    pub exists: bool,
    pub size_bytes: u64,
    pub width: u32,
    pub height: u32,
    pub has_backup: bool,
    pub customized: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChargeAnimStatus {
    pub available: bool,
    pub reason: Option<String>,
    pub target_width: usize,
    pub target_height: usize,
    pub boot_source: Option<String>,
    pub frames: Vec<ChargeFrameInfo>,
}

pub fn find_frame_spec(name: &str) -> Option<&'static ChargeFrameSpec> {
    let trimmed = name.trim();
    CHARGE_FRAMES.iter().find(|f| f.name == trimmed)
}

fn boot_mount_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

pub(crate) fn is_pocket_ais_host() -> bool {
    if let Ok(rel) = fs::read_to_string("/etc/fluxos-release")
        .or_else(|_| fs::read_to_string("/etc/baseos-release"))
    {
        if rel.to_ascii_lowercase().contains("pocket-ais") {
            return true;
        }
    }
    if let Ok(compat) = fs::read("/proc/device-tree/compatible") {
        let lower = String::from_utf8_lossy(&compat).to_ascii_lowercase();
        if lower.contains("rk3562") {
            return true;
        }
    }
    false
}

fn resolve_override_dir() -> Option<PathBuf> {
    for var in ["FLUXUI_CHARGE_BMP_DIR", "FLUXOS_BOOT_DIR", "BASEOS_BOOT_DIR"] {
        if let Ok(raw) = std::env::var(var) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if p.is_dir() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn find_mounted_boot_partition() -> Option<(PathBuf, bool)> {
    let mounts = fs::read_to_string("/proc/mounts").ok()?;
    for line in mounts.lines() {
        let mut parts = line.split_whitespace();
        let dev = parts.next()?;
        let mp = parts.next()?;
        let _fstype = parts.next()?;
        let opts = parts.next()?;
        if dev == BOOT_DEV {
            let is_ro = opts.split(',').any(|o| o == "ro");
            return Some((PathBuf::from(mp), is_ro));
        }
    }
    None
}

struct BootPartitionGuard {
    dir: PathBuf,
    source_label: String,
    mounted_by_us: bool,
    remounted_rw_from_ro: bool,
}

impl BootPartitionGuard {
    fn open(writable: bool) -> Result<Self, String> {
        if let Some(override_dir) = resolve_override_dir() {
            let label = override_dir.to_string_lossy().into_owned();
            return Ok(Self {
                dir: override_dir,
                source_label: label,
                mounted_by_us: false,
                remounted_rw_from_ro: false,
            });
        }

        if BOOT_DEV.contains("mmcblk0") {
            return Err("refusing to access internal eMMC /dev/mmcblk0".to_string());
        }
        if !is_pocket_ais_host() {
            return Err("关机充电动画仅支持 Pocket AIS (RK3562)".to_string());
        }
        if !Path::new(BOOT_DEV).exists() {
            return Err("未检测到 TF 卡启动分区 (/dev/mmcblk1p1 FLUXOS_BOOT)".to_string());
        }

        if let Some((mp, was_ro)) = find_mounted_boot_partition() {
            let mut remounted = false;
            if writable && was_ro {
                let status = Command::new("mount")
                    .args(["-o", "remount,rw"])
                    .arg(&mp)
                    .status()
                    .map_err(|e| format!("无法重新挂载 FLUXOS_BOOT 为可写: {e}"))?;
                if !status.success() {
                    return Err("无法重新挂载 FLUXOS_BOOT 为可写".to_string());
                }
                remounted = true;
            }
            return Ok(Self {
                dir: mp,
                source_label: format!("{BOOT_DEV} (FLUXOS_BOOT)"),
                mounted_by_us: false,
                remounted_rw_from_ro: remounted,
            });
        }

        let mp = PathBuf::from(TEMP_MOUNT_DIR);
        fs::create_dir_all(&mp).map_err(|e| format!("创建临时挂载点失败: {e}"))?;
        let opts = if writable {
            "rw,utf8,shortname=mixed"
        } else {
            "ro,utf8,shortname=mixed"
        };
        let status = Command::new("mount")
            .args(["-t", "vfat", "-o", opts, BOOT_DEV])
            .arg(&mp)
            .status()
            .map_err(|e| format!("挂载 {BOOT_DEV} 失败: {e}"))?;
        if !status.success() {
            return Err(format!("挂载 TF 卡启动分区 {BOOT_DEV} 失败"));
        }

        Ok(Self {
            dir: mp,
            source_label: format!("{BOOT_DEV} (FLUXOS_BOOT)"),
            mounted_by_us: true,
            remounted_rw_from_ro: false,
        })
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for BootPartitionGuard {
    fn drop(&mut self) {
        if self.mounted_by_us || self.remounted_rw_from_ro {
            #[cfg(unix)]
            unsafe {
                libc::sync();
            }
        }
        if self.mounted_by_us {
            let _ = Command::new("umount").arg(&self.dir).status();
        } else if self.remounted_rw_from_ro {
            let _ = Command::new("mount")
                .args(["-o", "remount,ro"])
                .arg(&self.dir)
                .status();
        }
    }
}

// ---------------------------------------------------------------------------
// Image Decoding (PNG / JPEG / 24-bit & 32-bit Windows BMP), Resize & BMP24
// ---------------------------------------------------------------------------

pub fn inspect_bmp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 26 || &bytes[0..2] != b"BM" {
        return None;
    }
    let dib_size = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    if dib_size < 40 {
        return None;
    }
    let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
    if w <= 0 || h == 0 {
        return None;
    }
    Some((w as u32, h.unsigned_abs()))
}

fn decode_bmp_argb(bytes: &[u8]) -> Option<(usize, usize, Vec<u32>)> {
    if bytes.len() < 54 || &bytes[0..2] != b"BM" {
        return None;
    }
    let pixel_offset = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]) as usize;
    let dib_size = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    if dib_size < 40 {
        return None;
    }
    let width_i = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let height_i = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
    let planes = u16::from_le_bytes([bytes[26], bytes[27]]);
    let bpp = u16::from_le_bytes([bytes[28], bytes[29]]);
    let compression = u32::from_le_bytes([bytes[30], bytes[31], bytes[32], bytes[33]]);

    if planes != 1 || width_i <= 0 || height_i == 0 {
        return None;
    }
    let w = width_i as usize;
    let h = height_i.unsigned_abs() as usize;
    let top_down = height_i < 0;
    if w > 8192 || h > 8192 {
        return None;
    }

    // Support BI_RGB (0) for 24/32-bit, and BI_BITFIELDS (3) for 32-bit BGRA.
    if !((bpp == 24 && compression == 0) || (bpp == 32 && (compression == 0 || compression == 3))) {
        return None;
    }
    let bpp_bytes = (bpp / 8) as usize;
    let row_stride = ((w * bpp_bytes) + 3) & !3;
    let needed = pixel_offset.checked_add(row_stride.checked_mul(h)?)?;
    if bytes.len() < needed {
        return None;
    }

    let mut pixels = vec![0u32; w * h];
    for row in 0..h {
        let src_row = if top_down { row } else { h - 1 - row };
        let row_start = pixel_offset + src_row * row_stride;
        let dst_start = row * w;
        if bpp == 24 {
            for x in 0..w {
                let off = row_start + x * 3;
                let b = bytes[off] as u32;
                let g = bytes[off + 1] as u32;
                let r = bytes[off + 2] as u32;
                pixels[dst_start + x] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            }
        } else {
            for x in 0..w {
                let off = row_start + x * 4;
                let b = bytes[off] as u32;
                let g = bytes[off + 1] as u32;
                let r = bytes[off + 2] as u32;
                let a = bytes[off + 3] as u32;
                let alpha = if compression == 0 && a == 0 { 255 } else { a };
                pixels[dst_start + x] = (alpha << 24) | (r << 16) | (g << 8) | b;
            }
        }
    }
    Some((w, h, pixels))
}

pub fn decode_any_image_argb(bytes: &[u8]) -> Option<(usize, usize, Vec<u32>)> {
    if bytes.starts_with(b"BM") {
        return decode_bmp_argb(bytes);
    }
    crate::decode_image_rgb_argb(bytes)
}

#[inline]
fn composite_black_rgb(argb: u32) -> (f32, f32, f32) {
    let a = ((argb >> 24) & 0xFF) as f32 / 255.0;
    let r = ((argb >> 16) & 0xFF) as f32 * a;
    let g = ((argb >> 8) & 0xFF) as f32 * a;
    let b = (argb & 0xFF) as f32 * a;
    (r, g, b)
}

fn sample_bilinear_rgb(src: &[u32], sw: usize, sh: usize, fx: f32, fy: f32) -> (u8, u8, u8) {
    let x = fx.clamp(0.0, (sw - 1) as f32);
    let y = fy.clamp(0.0, (sh - 1) as f32);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(sw - 1);
    let y1 = (y0 + 1).min(sh - 1);
    let tx = x - x0 as f32;
    let ty = y - y0 as f32;

    let (r00, g00, b00) = composite_black_rgb(src[y0 * sw + x0]);
    let (r10, g10, b10) = composite_black_rgb(src[y0 * sw + x1]);
    let (r01, g01, b01) = composite_black_rgb(src[y1 * sw + x0]);
    let (r11, g11, b11) = composite_black_rgb(src[y1 * sw + x1]);

    let w00 = (1.0 - tx) * (1.0 - ty);
    let w10 = tx * (1.0 - ty);
    let w01 = (1.0 - tx) * ty;
    let w11 = tx * ty;

    let r = (r00 * w00 + r10 * w10 + r01 * w01 + r11 * w11)
        .round()
        .clamp(0.0, 255.0) as u8;
    let g = (g00 * w00 + g10 * w10 + g01 * w01 + g11 * w11)
        .round()
        .clamp(0.0, 255.0) as u8;
    let b = (b00 * w00 + b10 * w10 + b01 * w01 + b11 * w11)
        .round()
        .clamp(0.0, 255.0) as u8;
    (r, g, b)
}

/// Resize & composite ARGB pixels onto a `dst_w × dst_h` pure `#000000` RGB buffer.
pub fn compose_rgb_canvas(
    src: &[u32],
    sw: usize,
    sh: usize,
    dst_w: usize,
    dst_h: usize,
    fit: FitMode,
) -> Vec<u8> {
    let mut rgb = vec![0u8; dst_w * dst_h * 3];
    if sw == 0 || sh == 0 || dst_w == 0 || dst_h == 0 {
        return rgb;
    }

    if sw == dst_w && sh == dst_h {
        for (i, &px) in src.iter().take(dst_w * dst_h).enumerate() {
            let (r, g, b) = composite_black_rgb(px);
            rgb[i * 3] = r.round().clamp(0.0, 255.0) as u8;
            rgb[i * 3 + 1] = g.round().clamp(0.0, 255.0) as u8;
            rgb[i * 3 + 2] = b.round().clamp(0.0, 255.0) as u8;
        }
        return rgb;
    }

    match fit {
        FitMode::Stretch => {
            let sx = sw as f32 / dst_w as f32;
            let sy = sh as f32 / dst_h as f32;
            for dy in 0..dst_h {
                let fy = (dy as f32 + 0.5) * sy - 0.5;
                for dx in 0..dst_w {
                    let fx = (dx as f32 + 0.5) * sx - 0.5;
                    let (r, g, b) = sample_bilinear_rgb(src, sw, sh, fx, fy);
                    let off = (dy * dst_w + dx) * 3;
                    rgb[off] = r;
                    rgb[off + 1] = g;
                    rgb[off + 2] = b;
                }
            }
        }
        FitMode::Contain => {
            let scale = (dst_w as f32 / sw as f32).min(dst_h as f32 / sh as f32);
            let rw = ((sw as f32 * scale).round() as usize).clamp(1, dst_w);
            let rh = ((sh as f32 * scale).round() as usize).clamp(1, dst_h);
            let ox = (dst_w - rw) / 2;
            let oy = (dst_h - rh) / 2;
            let sx = sw as f32 / rw as f32;
            let sy = sh as f32 / rh as f32;
            for iy in 0..rh {
                let fy = (iy as f32 + 0.5) * sy - 0.5;
                let dy = oy + iy;
                for ix in 0..rw {
                    let fx = (ix as f32 + 0.5) * sx - 0.5;
                    let dx = ox + ix;
                    let (r, g, b) = sample_bilinear_rgb(src, sw, sh, fx, fy);
                    let off = (dy * dst_w + dx) * 3;
                    rgb[off] = r;
                    rgb[off + 1] = g;
                    rgb[off + 2] = b;
                }
            }
        }
        FitMode::Cover => {
            let scale = (dst_w as f32 / sw as f32).max(dst_h as f32 / sh as f32);
            let crop_w = dst_w as f32 / scale;
            let crop_h = dst_h as f32 / scale;
            let crop_x0 = (sw as f32 - crop_w) * 0.5;
            let crop_y0 = (sh as f32 - crop_h) * 0.5;
            let sx = crop_w / dst_w as f32;
            let sy = crop_h / dst_h as f32;
            for dy in 0..dst_h {
                let fy = crop_y0 + (dy as f32 + 0.5) * sy - 0.5;
                for dx in 0..dst_w {
                    let fx = crop_x0 + (dx as f32 + 0.5) * sx - 0.5;
                    let (r, g, b) = sample_bilinear_rgb(src, sw, sh, fx, fy);
                    let off = (dy * dst_w + dx) * 3;
                    rgb[off] = r;
                    rgb[off + 1] = g;
                    rgb[off + 2] = b;
                }
            }
        }
    }

    rgb
}

/// Encode an RGB24 buffer into a standard bottom-up 24-bit uncompressed Windows BMP
/// matching PIL `Image.save(..., format="BMP")` and U-Boot `bmp_display`.
pub fn encode_bmp24(rgb: &[u8], w: usize, h: usize) -> Vec<u8> {
    let row_stride = ((w * 3) + 3) & !3;
    let img_size = row_stride * h;
    let file_size = 54 + img_size;
    let mut out = vec![0u8; file_size];

    // BITMAPFILEHEADER (14 bytes)
    out[0] = b'B';
    out[1] = b'M';
    out[2..6].copy_from_slice(&(file_size as u32).to_le_bytes());
    out[10..14].copy_from_slice(&54u32.to_le_bytes());

    // BITMAPINFOHEADER (40 bytes)
    out[14..18].copy_from_slice(&40u32.to_le_bytes());
    out[18..22].copy_from_slice(&(w as i32).to_le_bytes());
    out[22..26].copy_from_slice(&(h as i32).to_le_bytes()); // positive => bottom-up
    out[26..28].copy_from_slice(&1u16.to_le_bytes()); // planes
    out[28..30].copy_from_slice(&24u16.to_le_bytes()); // bpp
    out[30..34].copy_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out[34..38].copy_from_slice(&(img_size as u32).to_le_bytes());
    out[38..42].copy_from_slice(&2835i32.to_le_bytes()); // 72 DPI
    out[42..46].copy_from_slice(&2835i32.to_le_bytes());

    for y in 0..h {
        let src_y = h - 1 - y;
        let dst_row = 54 + y * row_stride;
        let src_row = src_y * w * 3;
        for x in 0..w {
            let s = src_row + x * 3;
            let d = dst_row + x * 3;
            out[d] = rgb[s + 2]; // B
            out[d + 1] = rgb[s + 1]; // G
            out[d + 2] = rgb[s]; // R
        }
    }
    out
}

pub fn render_charge_frame_bmp(input_bytes: &[u8], fit: FitMode) -> Result<Vec<u8>, String> {
    if input_bytes.is_empty() {
        return Err("上传的图片文件为空".to_string());
    }
    if input_bytes.len() > MAX_CHARGE_UPLOAD_BYTES {
        return Err("图片大小超过 16 MiB 限制".to_string());
    }
    let (sw, sh, argb) = decode_any_image_argb(input_bytes)
        .ok_or_else(|| "无法解码图片，请上传有效的 PNG、JPEG 或 24/32 位 BMP 图片".to_string())?;
    let rgb = compose_rgb_canvas(&argb, sw, sh, CHARGE_W, CHARGE_H, fit);
    Ok(encode_bmp24(&rgb, CHARGE_W, CHARGE_H))
}

// ---------------------------------------------------------------------------
// Directory-Scoped Operations (Testable Offline Without Mounting)
// ---------------------------------------------------------------------------

fn atomic_write_file(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = dest
        .parent()
        .ok_or_else(|| "invalid target path".to_string())?;
    let fname = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("frame.bmp");
    let tmp = parent.join(format!(".{fname}.tmp"));
    {
        let mut f = File::create(&tmp).map_err(|e| format!("创建临时文件失败: {e}"))?;
        f.write_all(bytes)
            .map_err(|e| format!("写入 BMP 数据失败: {e}"))?;
        f.sync_all().map_err(|e| format!("刷盘失败: {e}"))?;
    }
    if let Err(e) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("原子替换 {fname} 失败: {e}"));
    }
    Ok(())
}

pub fn inspect_status_in(boot_dir: &Path, source_label: &str) -> ChargeAnimStatus {
    let backup_dir = boot_dir.join(STOCK_BACKUP_DIR);
    let mut frames = Vec::with_capacity(CHARGE_FRAMES.len());
    for spec in CHARGE_FRAMES {
        let cur_path = boot_dir.join(spec.name);
        let bak_path = backup_dir.join(spec.name);
        let has_backup = bak_path.is_file();
        let (exists, size_bytes, width, height, customized) = match fs::read(&cur_path) {
            Ok(cur_bytes) => {
                let (w, h) = inspect_bmp_dimensions(&cur_bytes).unwrap_or((0, 0));
                let is_custom = if has_backup {
                    fs::read(&bak_path)
                        .map(|bak_bytes| bak_bytes != cur_bytes)
                        .unwrap_or(true)
                } else {
                    false
                };
                (true, cur_bytes.len() as u64, w, h, is_custom)
            }
            Err(_) => (false, 0, 0, 0, false),
        };
        frames.push(ChargeFrameInfo {
            name: spec.name.to_string(),
            soc: spec.soc,
            label: spec.label.to_string(),
            exists,
            size_bytes,
            width,
            height,
            has_backup,
            customized,
        });
    }

    ChargeAnimStatus {
        available: true,
        reason: None,
        target_width: CHARGE_W,
        target_height: CHARGE_H,
        boot_source: Some(source_label.to_string()),
        frames,
    }
}

pub fn read_frame_in(boot_dir: &Path, name: &str) -> Result<Vec<u8>, String> {
    let spec = find_frame_spec(name).ok_or_else(|| format!("不支持的充电帧文件名: {name}"))?;
    let path = boot_dir.join(spec.name);
    fs::read(&path).map_err(|e| format!("读取 {} 失败: {e}", spec.name))
}

pub fn upload_frame_in(
    boot_dir: &Path,
    name: &str,
    input_bytes: &[u8],
    fit: FitMode,
) -> Result<usize, String> {
    let spec = find_frame_spec(name).ok_or_else(|| format!("不支持的充电帧文件名: {name}"))?;
    let bmp_bytes = render_charge_frame_bmp(input_bytes, fit)?;

    let dest = boot_dir.join(spec.name);
    let backup_dir = boot_dir.join(STOCK_BACKUP_DIR);
    let backup_path = backup_dir.join(spec.name);
    if !backup_path.is_file() && dest.is_file() {
        fs::create_dir_all(&backup_dir).map_err(|e| format!("创建默认备份目录失败: {e}"))?;
        let orig = fs::read(&dest).map_err(|e| format!("读取原始 {} 失败: {e}", spec.name))?;
        atomic_write_file(&backup_path, &orig)?;
    }

    atomic_write_file(&dest, &bmp_bytes)?;
    Ok(bmp_bytes.len())
}

pub fn reset_frames_in(boot_dir: &Path, name: Option<&str>) -> Result<Vec<String>, String> {
    let backup_dir = boot_dir.join(STOCK_BACKUP_DIR);
    let targets: Vec<&ChargeFrameSpec> = match name {
        Some(n) => {
            let spec =
                find_frame_spec(n).ok_or_else(|| format!("不支持的充电帧文件名: {n}"))?;
            vec![spec]
        }
        None => CHARGE_FRAMES.iter().collect(),
    };

    let mut restored = Vec::new();
    for spec in targets {
        let bak_path = backup_dir.join(spec.name);
        if !bak_path.is_file() {
            if name.is_some() {
                return Err(format!("未找到 {} 的出厂备份（尚未被修改）", spec.name));
            }
            continue;
        }
        let bak_bytes =
            fs::read(&bak_path).map_err(|e| format!("读取 {} 备份失败: {e}", spec.name))?;
        let dest = boot_dir.join(spec.name);
        atomic_write_file(&dest, &bak_bytes)?;
        let _ = fs::remove_file(&bak_path);
        restored.push(spec.name.to_string());
    }

    // Remove the backup directory once all backups have been restored.
    let _ = fs::remove_dir(&backup_dir);

    if restored.is_empty() && name.is_none() {
        return Err("当前所有充电帧均为出厂默认，无需恢复".to_string());
    }
    Ok(restored)
}

// ---------------------------------------------------------------------------
// Public Mounted Entrypoints (Serialized via BOOT_MOUNT_LOCK)
// ---------------------------------------------------------------------------

pub fn inspect_charge_anim_status() -> ChargeAnimStatus {
    let _guard = boot_mount_lock().lock().unwrap_or_else(|e| e.into_inner());
    match BootPartitionGuard::open(false) {
        Ok(bp) => inspect_status_in(bp.path(), &bp.source_label),
        Err(reason) => ChargeAnimStatus {
            available: false,
            reason: Some(reason),
            target_width: CHARGE_W,
            target_height: CHARGE_H,
            boot_source: None,
            frames: Vec::new(),
        },
    }
}

pub fn read_charge_frame(name: &str) -> Result<Vec<u8>, String> {
    let _guard = boot_mount_lock().lock().unwrap_or_else(|e| e.into_inner());
    let bp = BootPartitionGuard::open(false)?;
    read_frame_in(bp.path(), name)
}

pub fn upload_charge_frame(
    name: &str,
    input_bytes: &[u8],
    fit: FitMode,
) -> Result<(usize, ChargeAnimStatus), String> {
    let _guard = boot_mount_lock().lock().unwrap_or_else(|e| e.into_inner());
    let bp = BootPartitionGuard::open(true)?;
    let written = upload_frame_in(bp.path(), name, input_bytes, fit)?;
    let status = inspect_status_in(bp.path(), &bp.source_label);
    Ok((written, status))
}

pub fn reset_charge_frames(name: Option<&str>) -> Result<(Vec<String>, ChargeAnimStatus), String> {
    let _guard = boot_mount_lock().lock().unwrap_or_else(|e| e.into_inner());
    let bp = BootPartitionGuard::open(true)?;
    let restored = reset_frames_in(bp.path(), name)?;
    let status = inspect_status_in(bp.path(), &bp.source_label);
    Ok((restored, status))
}

// ---------------------------------------------------------------------------
// HTTP Route Dispatcher (`/api/ops/charge-anim*`)
// ---------------------------------------------------------------------------

fn json_resp(status: u16, value: serde_json::Value) -> Response<Cursor<Vec<u8>>> {
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp = Response::from_data(body).with_status_code(StatusCode(status));
    if let Ok(h) = Header::from_bytes("Content-Type", "application/json; charset=utf-8") {
        resp.add_header(h);
    }
    resp
}

fn err_resp(status: u16, msg: &str) -> Response<Cursor<Vec<u8>>> {
    json_resp(status, json!({ "ok": false, "error": msg }))
}

fn url_decode_simple(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_param(raw_url: &str, key: &str) -> Option<String> {
    let query = raw_url.split_once('?')?.1;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(url_decode_simple(&v.replace('+', " ")));
            }
        }
    }
    None
}

fn header_param(req: &Request, name: &'static str) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| url_decode_simple(h.value.as_str()))
}

pub(crate) fn handle_charge_anim_request(mut req: Request, raw_url: &str, path: &str) {
    let method = req.method().clone();
    let resp = match (method, path) {
        (Method::Get, "/api/ops/charge-anim") => {
            let st = inspect_charge_anim_status();
            json_resp(200, serde_json::to_value(st).unwrap_or_else(|_| json!({})))
        }
        (Method::Get, "/api/ops/charge-anim/frame") => {
            let name = query_param(raw_url, "name").unwrap_or_default();
            match read_charge_frame(&name) {
                Ok(bytes) => {
                    let mut r = Response::from_data(bytes).with_status_code(StatusCode(200));
                    if let Ok(h) = Header::from_bytes("Content-Type", "image/bmp") {
                        r.add_header(h);
                    }
                    if let Ok(h) = Header::from_bytes("Cache-Control", "no-store") {
                        r.add_header(h);
                    }
                    r
                }
                Err(e) => err_resp(404, &e),
            }
        }
        (Method::Post, "/api/ops/charge-anim/upload") => {
            let name = header_param(&req, "X-Frame-Name")
                .or_else(|| query_param(raw_url, "name"))
                .unwrap_or_default();
            let fit_raw = header_param(&req, "X-Fit-Mode")
                .or_else(|| query_param(raw_url, "fit"));
            let fit = FitMode::parse(fit_raw.as_deref());

            let mut buf = Vec::new();
            let read_res = req
                .as_reader()
                .take((MAX_CHARGE_UPLOAD_BYTES + 1) as u64)
                .read_to_end(&mut buf);
            match read_res {
                Err(e) => err_resp(400, &format!("读取上传数据失败: {e}")),
                Ok(_) if buf.len() > MAX_CHARGE_UPLOAD_BYTES => {
                    err_resp(413, "图片大小超过 16 MiB 限制")
                }
                Ok(_) => match upload_charge_frame(&name, &buf, fit) {
                    Ok((written, status)) => json_resp(
                        200,
                        json!({
                            "ok": true,
                            "frame": name,
                            "fit": fit.as_str(),
                            "size_bytes": written,
                            "status": status,
                        }),
                    ),
                    Err(e) => err_resp(400, &e),
                },
            }
        }
        (Method::Post, "/api/ops/charge-anim/reset") => {
            #[derive(Default, Deserialize)]
            struct ResetReq {
                name: Option<String>,
                #[serde(default)]
                all: bool,
            }
            let mut body_buf = Vec::new();
            let _ = req.as_reader().take(16 * 1024).read_to_end(&mut body_buf);
            let parsed: ResetReq = if body_buf.is_empty() {
                ResetReq::default()
            } else {
                match serde_json::from_slice(&body_buf) {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = req.respond(err_resp(400, &format!("无效的 JSON 参数: {e}")));
                        return;
                    }
                }
            };
            let target = if parsed.all {
                None
            } else {
                parsed.name.as_deref().map(str::trim).filter(|s| !s.is_empty())
            };
            match reset_charge_frames(target) {
                Ok((restored, status)) => json_resp(
                    200,
                    json!({
                        "ok": true,
                        "restored": restored,
                        "status": status,
                    }),
                ),
                Err(e) => err_resp(400, &e),
            }
        }
        _ => err_resp(404, "unknown charge-anim endpoint"),
    };
    let _ = req.respond(resp);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_solid_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut buf, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            let mut data = Vec::with_capacity((w * h * 4) as usize);
            for _ in 0..(w * h) {
                data.extend_from_slice(&rgba);
            }
            writer.write_image_data(&data).unwrap();
        }
        buf
    }

    #[test]
    fn encode_bmp24_matches_uboot_420x280_spec() {
        let mut rgb = vec![0u8; CHARGE_W * CHARGE_H * 3];
        // Top-left pixel = pure red (255, 0, 0), bottom-right = pure blue (0, 0, 255)
        rgb[0] = 255;
        let last = (CHARGE_W * CHARGE_H - 1) * 3;
        rgb[last + 2] = 255;

        let bmp = encode_bmp24(&rgb, CHARGE_W, CHARGE_H);
        assert_eq!(bmp.len(), 54 + CHARGE_W * 3 * CHARGE_H);
        assert_eq!(bmp.len(), 352_854);
        assert_eq!(&bmp[0..2], b"BM");
        assert_eq!(
            inspect_bmp_dimensions(&bmp),
            Some((CHARGE_W as u32, CHARGE_H as u32))
        );

        let (dw, dh, decoded) = decode_any_image_argb(&bmp).expect("decode generated bmp24");
        assert_eq!((dw, dh), (CHARGE_W, CHARGE_H));
        assert_eq!(decoded[0], 0xFFFF_0000);
        assert_eq!(decoded[CHARGE_W * CHARGE_H - 1], 0xFF00_00FF);
    }

    #[test]
    fn png_alpha_contain_cover_stretch_render_correctly() {
        // 100x100 semi-transparent cyan (0, 200, 100, 128) -> composites over black to ~(0, 100, 50)
        let png_bytes = make_solid_png(100, 100, [0, 200, 100, 128]);

        // Contain: 100x100 square centered inside 420x280 => 280x280 centered, left/right 70px black matte
        let bmp_contain = render_charge_frame_bmp(&png_bytes, FitMode::Contain).unwrap();
        let (w, h, px) = decode_any_image_argb(&bmp_contain).unwrap();
        assert_eq!((w, h), (CHARGE_W, CHARGE_H));
        // Far left (x=10, y=140) must be pure black matte
        assert_eq!(px[140 * CHARGE_W + 10], 0xFF00_0000);
        // Center (x=210, y=140) must be ~ (0, 100, 50)
        let center = px[140 * CHARGE_W + 210];
        let g = (center >> 8) & 0xFF;
        let b = center & 0xFF;
        assert!((98..=102).contains(&g), "unexpected green {g}");
        assert!((48..=52).contains(&b), "unexpected blue {b}");

        // Cover: fills entire 420x280 including far left
        let bmp_cover = render_charge_frame_bmp(&png_bytes, FitMode::Cover).unwrap();
        let (_, _, px_cov) = decode_any_image_argb(&bmp_cover).unwrap();
        assert_ne!(px_cov[140 * CHARGE_W + 10], 0xFF00_0000);

        // Stretch: fills entire 420x280
        let bmp_stretch = render_charge_frame_bmp(&png_bytes, FitMode::Stretch).unwrap();
        let (_, _, px_str) = decode_any_image_argb(&bmp_stretch).unwrap();
        assert_ne!(px_str[140 * CHARGE_W + 10], 0xFF00_0000);
    }

    #[test]
    fn upload_backup_and_reset_roundtrip_in_boot_dir() {
        let root = std::env::temp_dir().join(format!(
            "fluxui_charge_anim_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        // Seed 7 stock BMPs (dark gray)
        let stock_png = make_solid_png(64, 64, [32, 32, 32, 255]);
        let stock_bmp = render_charge_frame_bmp(&stock_png, FitMode::Cover).unwrap();
        for spec in CHARGE_FRAMES {
            fs::write(root.join(spec.name), &stock_bmp).unwrap();
        }

        let st0 = inspect_status_in(&root, "test-boot");
        assert!(st0.available);
        assert_eq!(st0.frames.len(), 7);
        assert!(st0.frames.iter().all(|f| f.exists && !f.customized && !f.has_backup));

        // Upload custom blue frame to battery_0.bmp
        let custom_png = make_solid_png(120, 80, [56, 189, 248, 255]);
        let written =
            upload_frame_in(&root, "battery_0.bmp", &custom_png, FitMode::Contain).unwrap();
        assert_eq!(written, 352_854);
        assert!(root.join(STOCK_BACKUP_DIR).join("battery_0.bmp").is_file());

        let st1 = inspect_status_in(&root, "test-boot");
        let f0 = st1.frames.iter().find(|f| f.name == "battery_0.bmp").unwrap();
        assert!(f0.has_backup);
        assert!(f0.customized);
        assert_eq!((f0.width, f0.height), (420, 280));
        assert_eq!(read_frame_in(&root, "battery_0.bmp").unwrap().len(), 352_854);

        // Invalid frame name & invalid image rejected
        assert!(upload_frame_in(&root, "../evil.bmp", &custom_png, FitMode::Contain).is_err());
        assert!(upload_frame_in(&root, "battery_1.bmp", b"not-an-image", FitMode::Contain).is_err());

        // Reset single frame restores exact stock bytes
        let restored = reset_frames_in(&root, Some("battery_0.bmp")).unwrap();
        assert_eq!(restored, vec!["battery_0.bmp".to_string()]);
        assert_eq!(fs::read(root.join("battery_0.bmp")).unwrap(), stock_bmp);
        let st2 = inspect_status_in(&root, "test-boot");
        assert!(!st2.frames[0].customized);

        // Upload two frames then reset all
        upload_frame_in(&root, "battery_2.bmp", &custom_png, FitMode::Cover).unwrap();
        upload_frame_in(&root, "battery_fail.bmp", &custom_png, FitMode::Contain).unwrap();
        let restored_all = reset_frames_in(&root, None).unwrap();
        assert_eq!(restored_all.len(), 2);
        assert!(restored_all.contains(&"battery_2.bmp".to_string()));
        assert!(restored_all.contains(&"battery_fail.bmp".to_string()));
        assert_eq!(fs::read(root.join("battery_2.bmp")).unwrap(), stock_bmp);
        assert_eq!(fs::read(root.join("battery_fail.bmp")).unwrap(), stock_bmp);
        assert!(!root.join(STOCK_BACKUP_DIR).exists());
        assert!(reset_frames_in(&root, None).is_err());

        // Safety invariant: BOOT_DEV must never point to internal eMMC
        assert!(!BOOT_DEV.contains("mmcblk0"));

        let _ = fs::remove_dir_all(&root);
    }
}
