//! Pocket AIS (RK3562) Multi-Platform BIOS Archive Unpacker & Boot Animation Manager.
//!
//! Strictly gated to Pocket AIS (RK3562) hosts (or offline test override via
//! `FLUXUI_BOOT_ANIM_DIR` / `FLUXUI_POCKET_AIS_MODE=1`). Never writes to internal
//! eMMC `/dev/mmcblk0`; all BIOS files and boot-animation clips reside on the TF card.

use crate::WebServerContext;
use crate::charge_anim::{FitMode, compose_rgb_canvas, decode_any_image_argb};
use flux_core::{
    BiosSpec, PLATFORM_BIOS_CATALOG, PlatformCatalog, bios_core_options_for_platform,
    discover_boot_anim_bios_files, inspect_all_bios, inspect_platform_bios, is_safe_bios_rel_path,
    normalize_bios_platform_id, prepare_effective_system_dir, resolve_bios_dir_from_games,
    scan_platform,
};
use flux_libretro::{JoypadState, LibretroCore, LoadError, resolve_core_path};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::{self, File};
use std::io::{BufReader, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};
use tiny_http::{Header, Method, Request, Response, StatusCode};

pub const MAX_BIOS_PACK_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_BIOS_PACK_ENTRIES: usize = 2048;
pub const MAX_SINGLE_BIOS_BYTES: u64 = 64 * 1024 * 1024;

pub const MAX_BOOT_ANIM_IMPORT_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_BOOT_ANIM_AUDIO_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_BOOT_ANIM_W: usize = 512;
pub const MAX_BOOT_ANIM_H: usize = 384;
pub const MAX_BOOT_ANIM_FRAMES: usize = 1440;
pub const DEFAULT_BOOT_ANIM_FPS: u8 = 60;
pub const MAX_BOOT_ANIM_FPS: u8 = 60;
pub const BOOT_ANIM_BIN_FILENAME: &str = "frames.bin";
const BOOT_ANIM_BIN_MAGIC: &[u8; 8] = b"FXBA0001";

#[inline(always)]
fn rgb565_to_argb(px: u16) -> u32 {
    let r5 = ((px >> 11) & 0x1F) as u32;
    let g6 = ((px >> 5) & 0x3F) as u32;
    let b5 = (px & 0x1F) as u32;
    let r = (r5 << 3) | (r5 >> 2);
    let g = (g6 << 2) | (g6 >> 4);
    let b = (b5 << 3) | (b5 >> 2);
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

pub fn rgb888_to_rgb565(rgb: &[u8]) -> Vec<u16> {
    let mut out = Vec::with_capacity(rgb.len() / 3);
    for px in rgb.chunks_exact(3) {
        let r = ((px[0] as u16) & 0xF8) << 8;
        let g = ((px[1] as u16) & 0xFC) << 3;
        let b = (px[2] as u16) >> 3;
        out.push(r | g | b);
    }
    out
}

/// Encode an RGB565 frame using PackBits RLE (`codec = 1`), falling back to raw
/// little-endian RGB565 (`codec = 0`) unless RLE saves at least 40% of raw size
/// (avoiding branch-heavy RLE decode on high-entropy frames like Sega CD).
pub fn encode_rgb565_frame(pixels: &[u16]) -> (u8, Vec<u8>) {
    let raw_len = pixels.len() * 2;
    let rle_limit = (raw_len * 3) / 5;
    let mut rle = Vec::with_capacity(raw_len.min(65_536));
    let mut i = 0usize;
    while i < pixels.len() {
        let mut run = 1usize;
        while i + run < pixels.len() && run < 129 && pixels[i + run] == pixels[i] {
            run += 1;
        }
        if run >= 2 {
            rle.push((257 - run) as u8);
            rle.extend_from_slice(&pixels[i].to_le_bytes());
            i += run;
        } else {
            let start = i;
            i += 1;
            while i < pixels.len() && (i - start) < 128 {
                if i + 1 < pixels.len() && pixels[i] == pixels[i + 1] {
                    break;
                }
                i += 1;
            }
            let lit_len = i - start;
            rle.push((lit_len - 1) as u8);
            for &px in &pixels[start..i] {
                rle.extend_from_slice(&px.to_le_bytes());
            }
        }
        if rle.len() >= rle_limit {
            let mut raw = Vec::with_capacity(raw_len);
            for &px in pixels {
                raw.extend_from_slice(&px.to_le_bytes());
            }
            return (0, raw);
        }
    }
    (1, rle)
}

/// Decode a single `FXBA0001` RGB565 frame (`codec = 0` raw, `codec = 1` PackBits RLE)
/// directly into `0xFFRRGGBB` ARGB pixels.
pub fn decode_rgb565_frame_to_argb(
    codec: u8,
    data: &[u8],
    pixel_count: usize,
    out: &mut Vec<u32>,
) -> bool {
    // Pre-size `out` once (O(1) no-op when reusing a recycled frame buffer) and write
    // directly into slices to eliminate per-pixel `Vec::push` capacity/len checks.
    out.resize(pixel_count, 0);
    let dst = &mut out[..pixel_count];
    match codec {
        0 => {
            if data.len() < pixel_count * 2 {
                return false;
            }
            for (slot, ch) in dst.iter_mut().zip(data[..pixel_count * 2].chunks_exact(2)) {
                *slot = rgb565_to_argb(u16::from_le_bytes([ch[0], ch[1]]));
            }
            true
        }
        1 => {
            let mut pos = 0usize;
            let mut written = 0usize;
            while pos < data.len() && written < pixel_count {
                let ctrl = data[pos];
                pos += 1;
                if ctrl < 128 {
                    let count = (ctrl as usize) + 1;
                    let need = count * 2;
                    if pos + need > data.len() || written + count > pixel_count {
                        return false;
                    }
                    for (slot, ch) in dst[written..written + count]
                        .iter_mut()
                        .zip(data[pos..pos + need].chunks_exact(2))
                    {
                        *slot = rgb565_to_argb(u16::from_le_bytes([ch[0], ch[1]]));
                    }
                    written += count;
                    pos += need;
                } else {
                    let count = 257usize - (ctrl as usize);
                    if pos + 2 > data.len() || written + count > pixel_count {
                        return false;
                    }
                    let argb = rgb565_to_argb(u16::from_le_bytes([data[pos], data[pos + 1]]));
                    pos += 2;
                    dst[written..written + count].fill(argb);
                    written += count;
                }
            }
            written == pixel_count
        }
        _ => false,
    }
}

fn write_boot_anim_bin(
    path: &Path,
    width: u32,
    height: u32,
    frames: &[(u8, Vec<u8>)],
) -> Result<(), String> {
    let mut f = File::create(path).map_err(|e| format!("创建帧容器失败: {e}"))?;
    let frame_count = frames.len() as u32;
    let mut hdr = [0u8; 24];
    hdr[0..8].copy_from_slice(BOOT_ANIM_BIN_MAGIC);
    hdr[8..12].copy_from_slice(&width.to_le_bytes());
    hdr[12..16].copy_from_slice(&height.to_le_bytes());
    hdr[16..20].copy_from_slice(&frame_count.to_le_bytes());
    f.write_all(&hdr).map_err(|e| format!("写入帧容器头失败: {e}"))?;

    let mut offset = 24u64 + (frames.len() as u64) * 16;
    for (codec, blob) in frames {
        let mut ent = [0u8; 16];
        ent[0..8].copy_from_slice(&offset.to_le_bytes());
        ent[8..12].copy_from_slice(&(blob.len() as u32).to_le_bytes());
        ent[12] = *codec;
        f.write_all(&ent).map_err(|e| format!("写入帧索引失败: {e}"))?;
        offset = offset.saturating_add(blob.len() as u64);
    }
    for (_, blob) in frames {
        f.write_all(blob).map_err(|e| format!("写入帧数据失败: {e}"))?;
    }
    let _ = f.sync_all();
    Ok(())
}

const BOOT_ANIM_READER_BUF_BYTES: usize = 512 * 1024;

/// Fast sequential & random-access reader for `FXBA0001` (`frames.bin`) boot animations.
pub struct BootAnimBinReader {
    file: BufReader<File>,
    width: usize,
    height: usize,
    entries: Vec<(u64, u32, u8)>,
    cur_offset: u64,
}

impl BootAnimBinReader {
    pub fn open(path: &Path) -> Option<Self> {
        let mut file = BufReader::with_capacity(BOOT_ANIM_READER_BUF_BYTES, File::open(path).ok()?);
        let mut hdr = [0u8; 24];
        file.read_exact(&mut hdr).ok()?;
        if &hdr[0..8] != BOOT_ANIM_BIN_MAGIC {
            return None;
        }
        let width = u32::from_le_bytes(hdr[8..12].try_into().ok()?) as usize;
        let height = u32::from_le_bytes(hdr[12..16].try_into().ok()?) as usize;
        let frame_count = u32::from_le_bytes(hdr[16..20].try_into().ok()?) as usize;
        if width == 0
            || height == 0
            || width > 2048
            || height > 2048
            || frame_count == 0
            || frame_count > MAX_BOOT_ANIM_FRAMES
        {
            return None;
        }
        let mut table_bytes = vec![0u8; frame_count * 16];
        file.read_exact(&mut table_bytes).ok()?;
        let mut entries = Vec::with_capacity(frame_count);
        for chunk in table_bytes.chunks_exact(16) {
            let off = u64::from_le_bytes(chunk[0..8].try_into().ok()?);
            let len = u32::from_le_bytes(chunk[8..12].try_into().ok()?);
            let codec = chunk[12];
            entries.push((off, len, codec));
        }
        let cur_offset = 24u64 + (frame_count as u64) * 16;
        Some(Self {
            file,
            width,
            height,
            entries,
            cur_offset,
        })
    }

    pub fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    pub fn frame_count(&self) -> usize {
        self.entries.len()
    }

    /// Read raw encoded frame bytes (without CPU RGB565->ARGB decoding) and return its codec.
    /// Allows callers to decouple sequential TF-card I/O from CPU decoding across threads.
    pub fn read_frame_raw(&mut self, idx: usize, out: &mut Vec<u8>) -> Option<u8> {
        let &(off, len, codec) = self.entries.get(idx)?;
        let pixel_count = self.width.saturating_mul(self.height);
        if (len as usize) > pixel_count.saturating_mul(2).saturating_add(1024) {
            return None;
        }
        if self.cur_offset != off {
            std::io::Seek::seek(&mut self.file, std::io::SeekFrom::Start(off)).ok()?;
            self.cur_offset = off;
        }
        out.resize(len as usize, 0);
        self.file.read_exact(out).ok()?;
        self.cur_offset = off.saturating_add(len as u64);
        Some(codec)
    }

    pub fn read_frame_argb(
        &mut self,
        idx: usize,
        scratch: &mut Vec<u8>,
        out: &mut Vec<u32>,
    ) -> bool {
        let Some(codec) = self.read_frame_raw(idx, scratch) else {
            return false;
        };
        let pixel_count = self.width.saturating_mul(self.height);
        decode_rgb565_frame_to_argb(codec, scratch, pixel_count, out)
    }

    pub fn read_frame_png(&mut self, idx: usize) -> Option<Vec<u8>> {
        let mut scratch = Vec::new();
        let mut argb = Vec::new();
        if !self.read_frame_argb(idx, &mut scratch, &mut argb) {
            return None;
        }
        let mut rgb = Vec::with_capacity(argb.len() * 3);
        for &px in &argb {
            rgb.push(((px >> 16) & 0xFF) as u8);
            rgb.push(((px >> 8) & 0xFF) as u8);
            rgb.push((px & 0xFF) as u8);
        }
        encode_rgb_png(&rgb, self.width as u32, self.height as u32).ok()
    }
}

/// Decode a single `FXBA0001` RGB565 frame (`codec = 0` raw, `codec = 1` PackBits RLE)
/// back into `u16` RGB565 pixels (used for post-capture overscan cropping).
fn decode_rgb565_frame_to_u16(
    codec: u8,
    data: &[u8],
    pixel_count: usize,
    out: &mut Vec<u16>,
) -> bool {
    out.resize(pixel_count, 0);
    let dst = &mut out[..pixel_count];
    match codec {
        0 => {
            if data.len() < pixel_count * 2 {
                return false;
            }
            for (slot, ch) in dst.iter_mut().zip(data[..pixel_count * 2].chunks_exact(2)) {
                *slot = u16::from_le_bytes([ch[0], ch[1]]);
            }
            true
        }
        1 => {
            let mut pos = 0usize;
            let mut written = 0usize;
            while pos < data.len() && written < pixel_count {
                let ctrl = data[pos];
                pos += 1;
                if ctrl < 128 {
                    let count = (ctrl as usize) + 1;
                    let need = count * 2;
                    if pos + need > data.len() || written + count > pixel_count {
                        return false;
                    }
                    for (slot, ch) in dst[written..written + count]
                        .iter_mut()
                        .zip(data[pos..pos + need].chunks_exact(2))
                    {
                        *slot = u16::from_le_bytes([ch[0], ch[1]]);
                    }
                    written += count;
                    pos += need;
                } else {
                    let count = 257usize - (ctrl as usize);
                    if pos + 2 > data.len() || written + count > pixel_count {
                        return false;
                    }
                    let px = u16::from_le_bytes([data[pos], data[pos + 1]]);
                    pos += 2;
                    dst[written..written + count].fill(px);
                    written += count;
                }
            }
            written == pixel_count
        }
        _ => false,
    }
}

/// Expand `(min_x, min_y, max_x, max_y)` to include every non-black pixel in an RGB565 frame
/// (ignoring dark compression/overscan noise with 8-bit RGB <= 12).
fn expand_non_black_bbox_rgb565(
    pixels: &[u16],
    w: usize,
    h: usize,
    bbox: &mut (usize, usize, usize, usize),
) {
    if pixels.len() < w.saturating_mul(h) {
        return;
    }
    for y in 0..h {
        let row = &pixels[y * w..(y + 1) * w];
        for (x, &px) in row.iter().enumerate() {
            if ((px >> 11) & 0x1F) > 1 || ((px >> 5) & 0x3F) > 3 || (px & 0x1F) > 1 {
                if x < bbox.0 {
                    bbox.0 = x;
                }
                if y < bbox.1 {
                    bbox.1 = y;
                }
                if x > bbox.2 {
                    bbox.2 = x;
                }
                if y > bbox.3 {
                    bbox.3 = y;
                }
            }
        }
    }
}

/// Compute a safe common-overscan crop rectangle `(x, y, cw, ch)` from the union
/// non-black bounding box across all recorded frames.
///
/// Only crops when at least 4 pixels of pure-black overscan are trimmed on X or Y
/// (e.g. `pcsx_rearmed` PS1 `256×240` with 49 px vertical overscan -> `256×191`)
/// and guards against over-cropping dark scenes (`cw >= w/2 && ch >= h/2`).
pub fn compute_common_overscan_crop(
    w: usize,
    h: usize,
    bbox: (usize, usize, usize, usize),
) -> Option<(usize, usize, usize, usize)> {
    let (min_x, min_y, max_x, max_y) = bbox;
    if min_x > max_x || min_y > max_y || max_x >= w || max_y >= h {
        return None;
    }
    let cw = max_x - min_x + 1;
    let ch = max_y - min_y + 1;
    let trimmed_x = w.saturating_sub(cw);
    let trimmed_y = h.saturating_sub(ch);
    if (trimmed_x < 4 && trimmed_y < 4)
        || cw < 64
        || ch < 64
        || cw.saturating_mul(2) < w
        || ch.saturating_mul(2) < h
    {
        return None;
    }
    Some((min_x, min_y, cw, ch))
}

fn crop_encoded_rgb565_frames(
    frames: &[(u8, Vec<u8>)],
    src_w: usize,
    src_h: usize,
    crop: (usize, usize, usize, usize),
) -> Vec<(u8, Vec<u8>)> {
    let (cx, cy, cw, ch) = crop;
    let src_pixels = src_w.saturating_mul(src_h);
    let mut full = Vec::with_capacity(src_pixels);
    let mut sub = Vec::with_capacity(cw.saturating_mul(ch));
    let mut out = Vec::with_capacity(frames.len());
    for (codec, blob) in frames {
        if !decode_rgb565_frame_to_u16(*codec, blob, src_pixels, &mut full) {
            out.push((*codec, blob.clone()));
            continue;
        }
        sub.clear();
        for y in cy..(cy + ch) {
            let row_start = y * src_w + cx;
            sub.extend_from_slice(&full[row_start..row_start + cw]);
        }
        out.push(encode_rgb565_frame(&sub));
    }
    out
}

fn is_argb_frame_nearly_solid_white_or_black(pixels: &[u32]) -> bool {
    if pixels.is_empty() {
        return true;
    }
    let max_outliers = pixels.len() / 1000;
    let mut non_white = 0usize;
    let mut non_black = 0usize;
    for &px in pixels {
        let r = (px >> 16) & 0xFF;
        let g = (px >> 8) & 0xFF;
        let b = px & 0xFF;
        if r < 232 || g < 232 || b < 232 {
            non_white += 1;
        }
        if r > 14 || g > 14 || b > 14 {
            non_black += 1;
        }
        if non_white > max_outliers && non_black > max_outliers {
            return false;
        }
    }
    true
}

/// Pre-compute the playable frame count after trimming trailing solid-white /
/// solid-black frames so cold-boot playback starts sequentially with zero tail-seek.
pub fn compute_effective_frame_count_encoded(
    frames: &[(u8, Vec<u8>)],
    pixel_count: usize,
) -> usize {
    let total = frames.len();
    if total == 0 || pixel_count == 0 {
        return total;
    }
    let mut buf = Vec::with_capacity(pixel_count);
    let mut effective = total;
    while effective > 0 {
        let (codec, ref blob) = frames[effective - 1];
        if decode_rgb565_frame_to_argb(codec, blob, pixel_count, &mut buf)
            && is_argb_frame_nearly_solid_white_or_black(&buf)
        {
            effective -= 1;
        } else {
            break;
        }
    }
    if effective == 0 { total } else { effective }
}

/// Returns `true` when the host is Pocket AIS (RK3562) or when an explicit test/dev
/// override env var (`FLUXUI_BOOT_ANIM_DIR` or `FLUXUI_POCKET_AIS_MODE=1`) is set.
pub fn is_bios_pack_available() -> bool {
    if std::env::var("FLUXUI_POCKET_AIS_MODE").is_ok_and(|v| v.trim() == "1") {
        return true;
    }
    if std::env::var_os("FLUXUI_BOOT_ANIM_DIR").is_some_and(|v| !v.is_empty()) {
        return true;
    }
    crate::charge_anim::is_pocket_ais_host()
}

/// Resolve the TF-card directory that stores recorded/imported FluxUI boot animations.
pub fn resolve_boot_anim_dir(games_dir: &Path) -> PathBuf {
    if let Some(env_dir) = std::env::var_os("FLUXUI_BOOT_ANIM_DIR") {
        if !env_dir.is_empty() {
            return PathBuf::from(env_dir);
        }
    }
    games_dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|sd| sd.join(".fluxui").join("boot_anim"))
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/.fluxui/boot_anim"))
}

// ---------------------------------------------------------------------------
// 1. Multi-Platform BIOS Archive Unpacker
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BiosUnpackItem {
    pub archive_entry: String,
    pub target_rel_path: String,
    pub platform_id: String,
    pub size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BiosUnpackReport {
    pub installed: Vec<BiosUnpackItem>,
    pub updated: Vec<BiosUnpackItem>,
    pub skipped: Vec<BiosUnpackItem>,
    pub invalid: Vec<BiosUnpackItem>,
    pub unrecognized: Vec<String>,
    pub unrecognized_total: usize,
    pub platforms_ready: Vec<String>,
}

fn match_bios_catalog_entry(archive_name: &str) -> Option<(&'static str, &'static BiosSpec, &'static str)> {
    let normalized = archive_name.replace('\\', "/");
    let trimmed = normalized.trim_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    // Ignore macOS resource forks and hidden metadata files.
    for seg in trimmed.split('/') {
        if seg.eq_ignore_ascii_case("__MACOSX") || seg.starts_with('.') {
            return None;
        }
    }
    let file_name = Path::new(trimmed).file_name()?.to_str()?;

    for def in PLATFORM_BIOS_CATALOG {
        for spec in def.specs {
            for &cand in spec.filenames {
                let cand_base = Path::new(cand)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(cand);
                if file_name.eq_ignore_ascii_case(cand_base) {
                    // Canonical target: if the spec's primary filename lives in a subdir
                    // (e.g. `dc/dc_boot.bin`), place it in that subdir automatically.
                    let primary = spec.filenames.first().copied().unwrap_or(cand);
                    let target = if primary.contains('/') && !cand.contains('/') {
                        primary
                    } else {
                        cand
                    };
                    return Some((def.platform_id, spec, target));
                }
            }
        }
    }
    None
}

fn bios_size_valid(size: u64, spec: &BiosSpec) -> Result<(), String> {
    if size == 0 {
        return Err("文件为空 (0 B)".to_string());
    }
    if !spec.expected_sizes.is_empty() {
        if spec.expected_sizes.contains(&size) {
            Ok(())
        } else {
            let exp = spec
                .expected_sizes
                .iter()
                .map(|b| format!("{b} B"))
                .collect::<Vec<_>>()
                .join(" / ");
            Err(format!("大小不符（实际 {size} B，期望 {exp}）"))
        }
    } else if size >= spec.min_bytes {
        Ok(())
    } else {
        Err(format!(
            "文件过小（实际 {size} B，期望 ≥{} B）",
            spec.min_bytes
        ))
    }
}

fn atomic_write_bytes(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = dest
        .parent()
        .ok_or_else(|| "invalid destination path".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    let fname = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file.tmp");
    let tmp = parent.join(format!(".{fname}.tmp.{}", std::process::id()));
    {
        let mut f = File::create(&tmp).map_err(|e| format!("创建临时文件失败: {e}"))?;
        f.write_all(bytes)
            .map_err(|e| format!("写入文件失败: {e}"))?;
        let _ = f.sync_all();
    }
    if let Err(e) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("替换文件 {fname} 失败: {e}"));
    }
    Ok(())
}

/// Unpack a multi-platform BIOS `.zip` archive into `bios_dir`, automatically
/// matching canonical filenames across all 15 platforms in `PLATFORM_BIOS_CATALOG`,
/// validating byte sizes, and routing Dreamcast/NAOMI files into `dc/`.
pub fn unpack_bios_zip_into(
    zip_bytes: &[u8],
    bios_dir: &Path,
    overwrite: bool,
) -> Result<BiosUnpackReport, String> {
    if zip_bytes.is_empty() {
        return Err("上传的 BIOS 压缩包为空".to_string());
    }
    if zip_bytes.len() > MAX_BIOS_PACK_BYTES {
        return Err("BIOS 压缩包超过 128 MiB 限制".to_string());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes))
        .map_err(|e| format!("无法解析 ZIP 压缩包: {e}"))?;
    if archive.len() > MAX_BIOS_PACK_ENTRIES {
        return Err(format!(
            "压缩包内文件数 ({}) 超过安全上限 ({MAX_BIOS_PACK_ENTRIES})",
            archive.len()
        ));
    }

    fs::create_dir_all(bios_dir).map_err(|e| format!("创建 Bios 目录失败: {e}"))?;

    let mut installed = Vec::new();
    let mut updated = Vec::new();
    let mut skipped = Vec::new();
    let mut invalid = Vec::new();
    let mut unrecognized = Vec::new();
    let mut unrecognized_total = 0usize;

    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|e| format!("读取压缩包条目 #{idx} 失败: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let raw_name = entry.name().to_string();
        let norm_name = raw_name.replace('\\', "/");
        if norm_name
            .split('/')
            .any(|seg| seg.eq_ignore_ascii_case("__MACOSX") || seg.starts_with('.'))
        {
            continue;
        }

        let Some((platform_id, spec, target_rel)) = match_bios_catalog_entry(&norm_name) else {
            unrecognized_total += 1;
            if unrecognized.len() < 50 {
                unrecognized.push(norm_name);
            }
            continue;
        };

        if !is_safe_bios_rel_path(target_rel) {
            continue;
        }

        if entry.size() > MAX_SINGLE_BIOS_BYTES {
            invalid.push(BiosUnpackItem {
                archive_entry: norm_name,
                target_rel_path: target_rel.to_string(),
                platform_id: platform_id.to_string(),
                size_bytes: entry.size(),
                reason: Some("单文件超过 64 MiB 安全上限".to_string()),
            });
            continue;
        }

        let mut payload = Vec::new();
        entry
            .take(MAX_SINGLE_BIOS_BYTES + 1)
            .read_to_end(&mut payload)
            .map_err(|e| format!("解压 {norm_name} 失败: {e}"))?;
        let actual_size = payload.len() as u64;

        if let Err(reason) = bios_size_valid(actual_size, spec) {
            invalid.push(BiosUnpackItem {
                archive_entry: norm_name,
                target_rel_path: target_rel.to_string(),
                platform_id: platform_id.to_string(),
                size_bytes: actual_size,
                reason: Some(reason),
            });
            continue;
        }

        let dest = bios_dir.join(target_rel);
        let existed = dest.is_file();
        if existed && !overwrite {
            let existing_size = fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
            if bios_size_valid(existing_size, spec).is_ok() {
                skipped.push(BiosUnpackItem {
                    archive_entry: norm_name,
                    target_rel_path: target_rel.to_string(),
                    platform_id: platform_id.to_string(),
                    size_bytes: actual_size,
                    reason: Some("已存在有效 BIOS，保持不变".to_string()),
                });
                continue;
            }
        }

        atomic_write_bytes(&dest, &payload)?;
        let item = BiosUnpackItem {
            archive_entry: norm_name,
            target_rel_path: target_rel.to_string(),
            platform_id: platform_id.to_string(),
            size_bytes: actual_size,
            reason: None,
        };
        if existed {
            updated.push(item);
        } else {
            installed.push(item);
        }
    }

    let platforms_ready = inspect_all_bios(bios_dir)
        .into_iter()
        .filter(|r| r.status == "ok")
        .map(|r| r.platform_id)
        .collect();

    Ok(BiosUnpackReport {
        installed,
        updated,
        skipped,
        invalid,
        unrecognized,
        unrecognized_total,
        platforms_ready,
    })
}

// ---------------------------------------------------------------------------
// 2. Boot Animation Library & Cold-Boot Playback Loader
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BootAnimManifest {
    pub id: String,
    pub name: String,
    pub platform_id: String,
    pub fps: u8,
    pub width: u32,
    pub height: u32,
    pub frame_count: u32,
    /// Pre-computed playable frame count after trimming trailing solid-white /
    /// solid-black frames, avoiding a cold-boot seek to the tail of `frames.bin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_frame_count: Option<u32>,
    pub duration_ms: u32,
    pub source: String,
    pub created_unix: u64,
    #[serde(default)]
    pub has_audio: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ActiveBootAnimFile {
    active_id: Option<String>,
    #[serde(default)]
    skippable: bool,
}

/// Recommended default BIOS boot-animation recording duration (in seconds) per
/// platform so longer native console jingles (PS1 ~15.5s, Sega CD ~20.0s) are not
/// truncated by the handheld 4.5s default.
pub fn recommended_boot_anim_duration_secs(platform_id: &str) -> f32 {
    match normalize_bios_platform_id(platform_id).as_str() {
        "ps1" => 15.5,
        "segacd" => 20.0,
        "ss" | "saturn" | "dc" => 12.0,
        "fds" => 8.0,
        "nds" => 6.0,
        _ => 4.5,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RecordablePlatformInfo {
    pub platform_id: String,
    pub platform_name: String,
    pub has_bios: bool,
    pub boot_candidates: Vec<String>,
    pub has_rom: bool,
    pub core_found: bool,
    pub core_name: Option<String>,
    pub hw_render_only: bool,
    pub recommended_duration_secs: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct BootAnimStatusResponse {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub boot_anim_dir: Option<String>,
    pub active_id: Option<String>,
    pub skippable: bool,
    pub clips: Vec<BootAnimManifest>,
    pub recordable_platforms: Vec<RecordablePlatformInfo>,
}

pub fn is_safe_clip_id(id: &str) -> bool {
    let trimmed = id.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 64
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

fn sanitize_clip_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(48));
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if matches!(c, '_' | '-' | ' ') && !out.ends_with('_') {
            out.push('_');
        }
        if out.len() >= 36 {
            break;
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "clip".to_string()
    } else {
        trimmed
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn read_active_config_in(boot_anim_dir: &Path) -> ActiveBootAnimFile {
    let Ok(raw) = fs::read_to_string(boot_anim_dir.join("active.json")) else {
        return ActiveBootAnimFile::default();
    };
    let Ok(mut parsed) = serde_json::from_str::<ActiveBootAnimFile>(&raw) else {
        return ActiveBootAnimFile::default();
    };
    parsed.active_id = parsed
        .active_id
        .map(|s| s.trim().to_string())
        .filter(|id| is_safe_clip_id(id) && boot_anim_dir.join(id).join("manifest.json").is_file());
    parsed
}

fn read_active_id_in(boot_anim_dir: &Path) -> Option<String> {
    read_active_config_in(boot_anim_dir).active_id
}

fn write_active_config_in(
    boot_anim_dir: &Path,
    active_id: Option<&str>,
    skippable: bool,
) -> Result<(), String> {
    fs::create_dir_all(boot_anim_dir).map_err(|e| format!("创建开机动画目录失败: {e}"))?;
    if let Some(id) = active_id {
        if !is_safe_clip_id(id) || !boot_anim_dir.join(id).join("manifest.json").is_file() {
            return Err(format!("开机动画片段不存在: {id}"));
        }
    }
    let payload = ActiveBootAnimFile {
        active_id: active_id.map(str::to_string),
        skippable,
    };
    let bytes = serde_json::to_vec_pretty(&payload).map_err(|e| format!("序列化失败: {e}"))?;
    atomic_write_bytes(&boot_anim_dir.join("active.json"), &bytes)
}

fn write_active_id_in(boot_anim_dir: &Path, active_id: Option<&str>) -> Result<(), String> {
    let existing = read_active_config_in(boot_anim_dir);
    write_active_config_in(boot_anim_dir, active_id, existing.skippable)
}

fn write_skippable_in(boot_anim_dir: &Path, skippable: bool) -> Result<(), String> {
    let existing = read_active_config_in(boot_anim_dir);
    write_active_config_in(boot_anim_dir, existing.active_id.as_deref(), skippable)
}

pub fn list_clips_in(boot_anim_dir: &Path) -> Vec<BootAnimManifest> {
    let Ok(entries) = fs::read_dir(boot_anim_dir) else {
        return Vec::new();
    };
    let mut clips = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let manifest_path = path.join("manifest.json");
        let Ok(raw) = fs::read_to_string(&manifest_path) else {
            continue;
        };
        if let Ok(m) = serde_json::from_str::<BootAnimManifest>(&raw) {
            if is_safe_clip_id(&m.id) && m.frame_count > 0 {
                clips.push(m);
            }
        }
    }
    clips.sort_by(|a, b| {
        b.created_unix
            .cmp(&a.created_unix)
            .then_with(|| a.id.cmp(&b.id))
    });
    clips
}

/// Fast O(1) lookup used by `flux-app` on cold boot.
/// Returns `(clip_dir, manifest, skippable)` or `None` if no custom boot animation is active.
pub fn load_active_boot_anim_with_options(
    games_dir: &Path,
) -> Option<(PathBuf, BootAnimManifest, bool)> {
    let dir = resolve_boot_anim_dir(games_dir);
    let cfg = read_active_config_in(&dir);
    let active_id = cfg.active_id?;
    let clip_dir = dir.join(&active_id);
    let raw = fs::read_to_string(clip_dir.join("manifest.json")).ok()?;
    let manifest: BootAnimManifest = serde_json::from_str(&raw).ok()?;
    if manifest.frame_count == 0
        || (!clip_dir.join(BOOT_ANIM_BIN_FILENAME).is_file()
            && !clip_dir.join("frame_0000.png").is_file())
    {
        return None;
    }
    Some((clip_dir, manifest, cfg.skippable))
}

/// Fast O(1) lookup used by `flux-app` on cold boot.
/// Returns `None` immediately if no custom boot animation is active.
pub fn load_active_boot_anim_frames_dir(games_dir: &Path) -> Option<(PathBuf, BootAnimManifest)> {
    let (clip_dir, manifest, _) = load_active_boot_anim_with_options(games_dir)?;
    Some((clip_dir, manifest))
}

fn encode_rgb_png(rgb: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc
            .write_header()
            .map_err(|e| format!("PNG 编码头失败: {e}"))?;
        writer
            .write_image_data(rgb)
            .map_err(|e| format!("PNG 写入像素失败: {e}"))?;
    }
    Ok(out)
}

fn compute_normalized_dims(sw: usize, sh: usize) -> (usize, usize) {
    if sw == 0 || sh == 0 {
        return (320, 240);
    }
    if sw <= MAX_BOOT_ANIM_W && sh <= MAX_BOOT_ANIM_H {
        return (sw, sh);
    }
    let scale = (MAX_BOOT_ANIM_W as f32 / sw as f32).min(MAX_BOOT_ANIM_H as f32 / sh as f32);
    let dw = ((sw as f32 * scale).round() as usize).clamp(16, MAX_BOOT_ANIM_W);
    let dh = ((sh as f32 * scale).round() as usize).clamp(16, MAX_BOOT_ANIM_H);
    (dw, dh)
}

/// Encode interleaved 44.1 kHz 16-bit stereo PCM samples into a standard RIFF/WAVE file.
pub fn encode_stereo_wav_44100(samples: &[i16]) -> Vec<u8> {
    let stereo_samples = samples.len() & !1;
    let data_bytes = (stereo_samples * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let mut out = Vec::with_capacity(44 + stereo_samples * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2u16.to_le_bytes()); // stereo
    out.extend_from_slice(&44_100u32.to_le_bytes());
    out.extend_from_slice(&(44_100u32 * 4).to_le_bytes()); // byte rate
    out.extend_from_slice(&4u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in &samples[..stereo_samples] {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

fn has_non_silent_pcm(samples: &[i16]) -> bool {
    samples.iter().any(|&s| s.unsigned_abs() > 8)
}

#[allow(clippy::too_many_arguments)]
fn save_clip_frames_in(
    boot_anim_dir: &Path,
    name: &str,
    platform_id: &str,
    fps: u8,
    width: usize,
    height: usize,
    source: &str,
    frames: &[(u8, Vec<u8>)],
    audio_wav: Option<&[u8]>,
    activate: bool,
) -> Result<BootAnimManifest, String> {
    if frames.is_empty() {
        return Err("没有可保存的有效动画帧".to_string());
    }
    let fps_clamped = fps.clamp(5, MAX_BOOT_ANIM_FPS);
    let ts = now_unix_secs();
    let pid_clean = sanitize_clip_id(platform_id);
    let id = format!("{pid_clean}_{ts}");
    let clip_dir = boot_anim_dir.join(&id);
    fs::create_dir_all(&clip_dir).map_err(|e| format!("创建片段目录失败: {e}"))?;

    if let Err(e) = write_boot_anim_bin(
        &clip_dir.join(BOOT_ANIM_BIN_FILENAME),
        width as u32,
        height as u32,
        frames,
    ) {
        let _ = fs::remove_dir_all(&clip_dir);
        return Err(e);
    }

    let has_audio = if let Some(wav) = audio_wav.filter(|b| !b.is_empty()) {
        if let Err(e) = fs::write(clip_dir.join("audio.wav"), wav) {
            let _ = fs::remove_dir_all(&clip_dir);
            return Err(format!("写入开机动画音频失败: {e}"));
        }
        true
    } else {
        false
    };

    let frame_count = frames.len() as u32;
    let effective_frame_count =
        Some(compute_effective_frame_count_encoded(frames, width.saturating_mul(height)) as u32);
    let duration_ms = ((frame_count as u64 * 1000) / fps_clamped as u64) as u32;
    let display_name = if name.trim().is_empty() {
        format!("{} 开机动画", platform_id.to_ascii_uppercase())
    } else {
        name.trim().chars().take(48).collect()
    };
    let manifest = BootAnimManifest {
        id: id.clone(),
        name: display_name,
        platform_id: normalize_bios_platform_id(platform_id),
        fps: fps_clamped,
        width: width as u32,
        height: height as u32,
        frame_count,
        effective_frame_count,
        duration_ms,
        source: source.to_string(),
        created_unix: ts,
        has_audio,
    };
    let manifest_bytes =
        serde_json::to_vec_pretty(&manifest).map_err(|e| format!("序列化 manifest 失败: {e}"))?;
    if let Err(e) = atomic_write_bytes(&clip_dir.join("manifest.json"), &manifest_bytes) {
        let _ = fs::remove_dir_all(&clip_dir);
        return Err(e);
    }

    if activate {
        write_active_id_in(boot_anim_dir, Some(&id))?;
    }
    Ok(manifest)
}

/// Import a `.zip` frame pack (PNG/JPEG/BMP images, e.g. extracted by the Web UI
/// browser video recorder or user-supplied image sequence) into `boot_anim_dir`.
pub fn import_boot_anim_zip_in(
    boot_anim_dir: &Path,
    zip_bytes: &[u8],
    name: &str,
    platform_id: &str,
    fps: u8,
    fit: FitMode,
    activate: bool,
) -> Result<BootAnimManifest, String> {
    if zip_bytes.is_empty() {
        return Err("上传的帧包为空".to_string());
    }
    if zip_bytes.len() > MAX_BOOT_ANIM_IMPORT_BYTES {
        return Err("开机动画帧包超过 64 MiB 限制".to_string());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes))
        .map_err(|e| format!("无法解析帧包 ZIP: {e}"))?;

    let mut image_entries: Vec<(String, usize)> = Vec::new();
    let mut audio_entry_idx: Option<usize> = None;
    for idx in 0..archive.len() {
        let Ok(entry) = archive.by_index(idx) else {
            continue;
        };
        if entry.is_dir() {
            continue;
        }
        let raw_name = entry.name().replace('\\', "/");
        if raw_name
            .split('/')
            .any(|seg| seg.eq_ignore_ascii_case("__MACOSX") || seg.starts_with('.'))
        {
            continue;
        }
        let lower = raw_name.to_ascii_lowercase();
        if lower.ends_with(".png")
            || lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".bmp")
        {
            image_entries.push((raw_name, idx));
        } else if lower.ends_with(".wav") && audio_entry_idx.is_none() {
            audio_entry_idx = Some(idx);
        }
    }
    image_entries.sort_by(|a, b| a.0.cmp(&b.0));

    if image_entries.is_empty() {
        return Err("帧包中未找到 PNG / JPEG / BMP 图片帧".to_string());
    }
    if image_entries.len() > MAX_BOOT_ANIM_FRAMES {
        image_entries.truncate(MAX_BOOT_ANIM_FRAMES);
    }

    let mut target_dims: Option<(usize, usize)> = None;
    let mut encoded_frames = Vec::with_capacity(image_entries.len());

    for (entry_name, idx) in image_entries {
        let entry = archive
            .by_index(idx)
            .map_err(|e| format!("读取帧 {entry_name} 失败: {e}"))?;
        if entry.size() > 16 * 1024 * 1024 {
            return Err(format!("单帧 {entry_name} 超过 16 MiB 限制"));
        }
        let mut raw = Vec::new();
        entry
            .take(16 * 1024 * 1024 + 1)
            .read_to_end(&mut raw)
            .map_err(|e| format!("解压帧 {entry_name} 失败: {e}"))?;
        if raw.len() > 16 * 1024 * 1024 {
            return Err(format!("单帧 {entry_name} 解压后超过 16 MiB 限制"));
        }
        let (sw, sh, argb) = decode_any_image_argb(&raw)
            .ok_or_else(|| format!("无法解码帧图片: {entry_name}"))?;
        let (dw, dh) = *target_dims.get_or_insert_with(|| compute_normalized_dims(sw, sh));
        let rgb = compose_rgb_canvas(&argb, sw, sh, dw, dh, fit);
        let rgb565 = rgb888_to_rgb565(&rgb);
        encoded_frames.push(encode_rgb565_frame(&rgb565));
    }

    let audio_wav = if let Some(aidx) = audio_entry_idx {
        if let Ok(entry) = archive.by_index(aidx) {
            if entry.size() <= MAX_BOOT_ANIM_AUDIO_BYTES as u64 {
                let mut raw = Vec::new();
                if entry
                    .take((MAX_BOOT_ANIM_AUDIO_BYTES + 1) as u64)
                    .read_to_end(&mut raw)
                    .is_ok()
                    && raw.len() >= 44
                    && raw.len() <= MAX_BOOT_ANIM_AUDIO_BYTES
                    && &raw[0..4] == b"RIFF"
                    && &raw[8..12] == b"WAVE"
                {
                    Some(raw)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let (dw, dh) = target_dims.unwrap_or((320, 240));
    let plat = if platform_id.trim().is_empty() {
        "custom"
    } else {
        platform_id.trim()
    };
    save_clip_frames_in(
        boot_anim_dir,
        name,
        plat,
        fps,
        dw,
        dh,
        "web_import",
        &encoded_frames,
        audio_wav.as_deref(),
        activate,
    )
}

pub fn delete_clip_in(boot_anim_dir: &Path, id: &str) -> Result<(), String> {
    if !is_safe_clip_id(id) {
        return Err("非法的开机动画 ID".to_string());
    }
    let clip_dir = boot_anim_dir.join(id);
    if !clip_dir.is_dir() {
        return Err(format!("开机动画片段不存在: {id}"));
    }
    if read_active_id_in(boot_anim_dir).as_deref() == Some(id) {
        let _ = write_active_id_in(boot_anim_dir, None);
    }
    fs::remove_dir_all(&clip_dir).map_err(|e| format!("删除开机动画片段失败: {e}"))
}

// ---------------------------------------------------------------------------
// 3. On-Device Libretro BIOS Boot Animation Recorder
// ---------------------------------------------------------------------------

fn is_hw_render_core(core_name: &str) -> bool {
    let lower = core_name.to_ascii_lowercase();
    lower.contains("flycast")
        || lower.contains("yabasanshiro")
        || lower.contains("mupen64plus_next")
        || lower.contains("parallel_n64")
        || lower.contains("ppsspp")
}

fn load_catalog_for_ctx(ctx: &WebServerContext) -> Option<PlatformCatalog> {
    let mut overlays = vec![ctx.platforms_overlay_dir.clone()];
    overlays.extend(ctx.mods_roots.clone());
    PlatformCatalog::load_with_overlays(&ctx.base_platforms_path, &overlays).ok()
}

fn list_recordable_platforms(ctx: &WebServerContext) -> Vec<RecordablePlatformInfo> {
    let bios_dir = resolve_bios_dir_from_games(&ctx.games_dir);
    let catalog = load_catalog_for_ctx(ctx);
    let mut out = Vec::new();

    for def in PLATFORM_BIOS_CATALOG {
        if !def.specs.iter().any(|s| s.supports_boot_anim) {
            continue;
        }
        let report = inspect_platform_bios(&bios_dir, def.platform_id);
        let candidates = discover_boot_anim_bios_files(&bios_dir, def.platform_id);
        let plat_def = catalog.as_ref().and_then(|cat| {
            cat.platforms
                .iter()
                .find(|p| normalize_bios_platform_id(&p.id) == def.platform_id)
        });
        let (has_rom, core_found, core_name, hw_render_only) = match plat_def {
            Some(p) => {
                let has_rom = !scan_platform(p, &ctx.games_dir).is_empty();
                let core_found = resolve_core_path(&p.core).is_some();
                let hw_only = is_hw_render_core(&p.core);
                (has_rom, core_found, Some(p.core.clone()), hw_only)
            }
            None => (false, false, None, false),
        };

        out.push(RecordablePlatformInfo {
            platform_id: def.platform_id.to_string(),
            platform_name: def.platform_name.to_string(),
            has_bios: report.has_boot_anim_bios,
            boot_candidates: candidates,
            has_rom,
            core_found,
            core_name,
            hw_render_only,
            recommended_duration_secs: recommended_boot_anim_duration_secs(def.platform_id),
        });
    }
    out
}

fn is_frame_mostly_black(pixels: &[u32]) -> bool {
    if pixels.is_empty() {
        return true;
    }
    let step = (pixels.len() / 256).max(1);
    for &px in pixels.iter().step_by(step) {
        let r = (px >> 16) & 0xFF;
        let g = (px >> 8) & 0xFF;
        let b = px & 0xFF;
        if r > 8 || g > 8 || b > 8 {
            return false;
        }
    }
    true
}

#[derive(Debug, Deserialize)]
struct RecordBiosReq {
    platform_id: String,
    #[serde(default)]
    bios_file: Option<String>,
    #[serde(default)]
    duration_secs: Option<f32>,
    #[serde(default)]
    fps: Option<u8>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    activate: bool,
}

fn record_bios_boot_anim(ctx: &WebServerContext, req: &RecordBiosReq) -> Result<BootAnimManifest, String> {
    let pid = normalize_bios_platform_id(&req.platform_id);
    let bios_dir = resolve_bios_dir_from_games(&ctx.games_dir);
    let report = inspect_platform_bios(&bios_dir, &pid);
    if !report.supports_boot_anim {
        return Err(format!("平台 {pid} 不支持 BIOS 开机动画录制"));
    }
    if !report.has_boot_anim_bios {
        return Err(format!(
            "未检测到 {} 有效的开机动画 BIOS，请先上传或解包 BIOS",
            report.platform_name
        ));
    }

    let catalog = load_catalog_for_ctx(ctx)
        .ok_or_else(|| "无法加载平台目录配置 (platforms.toml)".to_string())?;
    let plat_def = catalog
        .platforms
        .iter()
        .find(|p| normalize_bios_platform_id(&p.id) == pid)
        .ok_or_else(|| format!("平台配置中未找到 {pid}"))?;

    if is_hw_render_core(&plat_def.core) {
        return Err(format!(
            "{} 核心 ({}) 依赖 3D 硬件渲染上下文，不支持后台离线录制；请使用「视频/帧包导入」功能导入该平台开机动画",
            report.platform_name, plat_def.core
        ));
    }

    let core_path = resolve_core_path(&plat_def.core)
        .ok_or_else(|| format!("未找到 {} 对应的 libretro 核心 ({})", report.platform_name, plat_def.core))?;

    let games = scan_platform(plat_def, &ctx.games_dir);
    let rom_path = games
        .first()
        .map(|g| g.rom_path.clone())
        .ok_or_else(|| {
            format!(
                "{} 目录 ({}) 暂无可用 ROM（libretro 核心需要至少 1 个 ROM 来触发原机 BIOS 开机动画）",
                report.platform_name, plat_def.rom_dir
            )
        })?;

    let effective_sys_dir =
        prepare_effective_system_dir(&bios_dir, &pid, req.bios_file.as_deref());
    let core_opts = bios_core_options_for_platform(&pid, &plat_def.core, true);
    let tmp_save_dir = std::env::temp_dir().join(format!("fluxui_bios_rec_{}", std::process::id()));
    let _ = fs::create_dir_all(&tmp_save_dir);

    let mut core = match LibretroCore::load_with_hw_scale_and_opts(
        &core_path,
        &rom_path,
        &effective_sys_dir,
        &tmp_save_dir,
        None,
        1,
        &core_opts,
    ) {
        Ok(c) => c,
        Err(LoadError::CoreBusy) => {
            let _ = fs::remove_dir_all(&tmp_save_dir);
            return Err("当前掌机正在运行游戏，请先退出游戏后再录制 BIOS 开机动画".to_string());
        }
        Err(LoadError::HwRenderUnsupported) => {
            let _ = fs::remove_dir_all(&tmp_save_dir);
            return Err("该平台核心需要 3D 硬件上下文，不支持后台录制；请改用「视频/帧包导入」".to_string());
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&tmp_save_dir);
            return Err(format!("加载核心失败: {e}"));
        }
    };

    let core_fps = core.fps().clamp(30.0, 65.0);
    let target_fps = req
        .fps
        .unwrap_or(DEFAULT_BOOT_ANIM_FPS)
        .clamp(10, MAX_BOOT_ANIM_FPS);
    let duration_secs = req
        .duration_secs
        .unwrap_or_else(|| recommended_boot_anim_duration_secs(&pid))
        .clamp(1.5, 24.0);
    let target_frames = ((duration_secs * target_fps as f32).round() as usize)
        .clamp(15, MAX_BOOT_ANIM_FRAMES);
    let stride = ((core_fps / target_fps as f64).round() as usize).max(1);
    let idle_input = JoypadState::default();

    // Advance up to 90 frames to skip initial black power-on lead-in.
    let mut pcm_44100: Vec<i16> = Vec::with_capacity(target_frames * stride * 1500);
    let mut first_visible = false;
    for _ in 0..90 {
        core.run_frame(&idle_input);
        let (fw, fh) = core.frame_size();
        if fw > 0 && fh > 0 && !is_frame_mostly_black(core.frame_pixels()) {
            first_visible = true;
            pcm_44100.extend_from_slice(core.audio_samples_44100());
            break;
        }
    }

    let mut target_dims: Option<(usize, usize)> = None;
    let mut overscan_bbox: Option<(usize, usize, usize, usize)> = None;
    let mut encoded_frames = Vec::with_capacity(target_frames);

    for i in 0..target_frames {
        if i > 0 || !first_visible {
            for _ in 0..stride {
                core.run_frame(&idle_input);
                pcm_44100.extend_from_slice(core.audio_samples_44100());
            }
        }
        let (fw, fh) = core.frame_size();
        let pixels = core.frame_pixels();
        if fw == 0 || fh == 0 || pixels.len() < fw * fh {
            continue;
        }
        let (dw, dh) = *target_dims.get_or_insert_with(|| compute_normalized_dims(fw, fh));
        let rgb = compose_rgb_canvas(pixels, fw, fh, dw, dh, FitMode::Contain);
        let rgb565 = rgb888_to_rgb565(&rgb);
        let bbox = overscan_bbox.get_or_insert((dw, dh, 0, 0));
        expand_non_black_bbox_rgb565(&rgb565, dw, dh, bbox);
        encoded_frames.push(encode_rgb565_frame(&rgb565));
    }

    drop(core);
    let _ = fs::remove_dir_all(&tmp_save_dir);

    if encoded_frames.is_empty() {
        return Err("录制未捕获到有效视频帧，请确认 BIOS 与 ROM 有效".to_string());
    }

    let (mut dw, mut dh) = target_dims.unwrap_or((320, 240));
    if let Some(bbox) = overscan_bbox {
        if let Some(crop) = compute_common_overscan_crop(dw, dh, bbox) {
            encoded_frames = crop_encoded_rgb565_frames(&encoded_frames, dw, dh, crop);
            dw = crop.2;
            dh = crop.3;
        }
    }

    let audio_wav = if has_non_silent_pcm(&pcm_44100) {
        Some(encode_stereo_wav_44100(&pcm_44100))
    } else {
        None
    };

    let clip_name = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{} 原机 BIOS", report.platform_name));

    let boot_anim_dir = resolve_boot_anim_dir(&ctx.games_dir);
    save_clip_frames_in(
        &boot_anim_dir,
        &clip_name,
        &pid,
        target_fps,
        dw,
        dh,
        "libretro_bios",
        &encoded_frames,
        audio_wav.as_deref(),
        req.activate,
    )
}

// ---------------------------------------------------------------------------
// 4. HTTP Route Dispatcher (`/api/bios/unpack` & `/api/bios/boot-anim*`)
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

fn build_status(ctx: &WebServerContext) -> BootAnimStatusResponse {
    if !is_bios_pack_available() {
        return BootAnimStatusResponse {
            available: false,
            reason: Some("多平台 BIOS 解包与开机动画录制仅支持 Pocket AIS (RK3562)".to_string()),
            boot_anim_dir: None,
            active_id: None,
            skippable: false,
            clips: Vec::new(),
            recordable_platforms: Vec::new(),
        };
    }
    let dir = resolve_boot_anim_dir(&ctx.games_dir);
    let cfg = read_active_config_in(&dir);
    BootAnimStatusResponse {
        available: true,
        reason: None,
        boot_anim_dir: Some(dir.to_string_lossy().into_owned()),
        active_id: cfg.active_id,
        skippable: cfg.skippable,
        clips: list_clips_in(&dir),
        recordable_platforms: list_recordable_platforms(ctx),
    }
}

pub(crate) fn handle_bios_pack_request(
    mut req: Request,
    ctx: &WebServerContext,
    raw_url: &str,
    path: &str,
) {
    let method = req.method().clone();
    let resp = match (method, path) {
        (Method::Get, "/api/bios/boot-anim") => {
            let st = build_status(ctx);
            json_resp(200, serde_json::to_value(st).unwrap_or_else(|_| json!({})))
        }
        (Method::Post, "/api/bios/unpack") => {
            if !is_bios_pack_available() {
                err_resp(403, "多平台 BIOS 压缩包解包仅支持 Pocket AIS (RK3562)")
            } else {
                let overwrite = query_param(raw_url, "overwrite")
                    .or_else(|| header_param(&req, "X-Overwrite"))
                    .is_some_and(|v| matches!(v.trim(), "1" | "true" | "yes"));
                let mut buf = Vec::new();
                match req
                    .as_reader()
                    .take((MAX_BIOS_PACK_BYTES + 1) as u64)
                    .read_to_end(&mut buf)
                {
                    Err(e) => err_resp(400, &format!("读取压缩包失败: {e}")),
                    Ok(_) if buf.len() > MAX_BIOS_PACK_BYTES => {
                        err_resp(413, "BIOS 压缩包超过 128 MiB 限制")
                    }
                    Ok(_) => {
                        let bios_dir = resolve_bios_dir_from_games(&ctx.games_dir);
                        match unpack_bios_zip_into(&buf, &bios_dir, overwrite) {
                            Ok(report) => {
                                ctx.reload_seq.fetch_add(1, Ordering::Release);
                                json_resp(
                                    200,
                                    json!({
                                        "ok": true,
                                        "bios_dir": bios_dir.to_string_lossy(),
                                        "report": report,
                                    }),
                                )
                            }
                            Err(e) => err_resp(400, &e),
                        }
                    }
                }
            }
        }
        (Method::Get, "/api/bios/boot-anim/frame") => {
            if !is_bios_pack_available() {
                err_resp(403, "仅支持 Pocket AIS (RK3562)")
            } else {
                let id = query_param(raw_url, "id").unwrap_or_default();
                let index: usize = query_param(raw_url, "index")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                if !is_safe_clip_id(&id) || index >= MAX_BOOT_ANIM_FRAMES {
                    err_resp(400, "非法的片段 ID 或帧序号")
                } else {
                    let clip_dir = resolve_boot_anim_dir(&ctx.games_dir).join(&id);
                    let bin_path = clip_dir.join(BOOT_ANIM_BIN_FILENAME);
                    let png_opt = if bin_path.is_file() {
                        BootAnimBinReader::open(&bin_path).and_then(|mut r| r.read_frame_png(index))
                    } else {
                        fs::read(clip_dir.join(format!("frame_{index:04}.png"))).ok()
                    };
                    match png_opt {
                        Some(bytes) => {
                            let mut r =
                                Response::from_data(bytes).with_status_code(StatusCode(200));
                            if let Ok(h) = Header::from_bytes("Content-Type", "image/png") {
                                r.add_header(h);
                            }
                            if let Ok(h) =
                                Header::from_bytes("Cache-Control", "public, max-age=3600")
                            {
                                r.add_header(h);
                            }
                            r
                        }
                        None => err_resp(404, "动画帧不存在"),
                    }
                }
            }
        }
        (Method::Post, "/api/bios/boot-anim/record") => {
            if !is_bios_pack_available() {
                err_resp(403, "BIOS 开机动画录制仅支持 Pocket AIS (RK3562)")
            } else {
                let mut body = Vec::new();
                let _ = req.as_reader().take(64 * 1024).read_to_end(&mut body);
                match serde_json::from_slice::<RecordBiosReq>(&body) {
                    Err(e) => err_resp(400, &format!("无效的录制参数: {e}")),
                    Ok(rec_req) => match record_bios_boot_anim(ctx, &rec_req) {
                        Ok(clip) => {
                            ctx.reload_seq.fetch_add(1, Ordering::Release);
                            let status = build_status(ctx);
                            json_resp(
                                200,
                                json!({
                                    "ok": true,
                                    "clip": clip,
                                    "status": status,
                                }),
                            )
                        }
                        Err(e) => err_resp(400, &e),
                    },
                }
            }
        }
        (Method::Post, "/api/bios/boot-anim/import") => {
            if !is_bios_pack_available() {
                err_resp(403, "开机动画导入仅支持 Pocket AIS (RK3562)")
            } else {
                let name = header_param(&req, "X-Clip-Name")
                    .or_else(|| query_param(raw_url, "name"))
                    .unwrap_or_default();
                let platform_id = header_param(&req, "X-Platform-Id")
                    .or_else(|| query_param(raw_url, "platform_id"))
                    .unwrap_or_else(|| "custom".to_string());
                let fps: u8 = header_param(&req, "X-Fps")
                    .or_else(|| query_param(raw_url, "fps"))
                    .and_then(|s| s.trim().parse().ok())
                    .unwrap_or(DEFAULT_BOOT_ANIM_FPS);
                let fit = FitMode::parse(
                    header_param(&req, "X-Fit-Mode")
                        .or_else(|| query_param(raw_url, "fit"))
                        .as_deref(),
                );
                let activate = header_param(&req, "X-Activate")
                    .or_else(|| query_param(raw_url, "activate"))
                    .is_some_and(|v| matches!(v.trim(), "1" | "true" | "yes"));

                let mut buf = Vec::new();
                match req
                    .as_reader()
                    .take((MAX_BOOT_ANIM_IMPORT_BYTES + 1) as u64)
                    .read_to_end(&mut buf)
                {
                    Err(e) => err_resp(400, &format!("读取帧包失败: {e}")),
                    Ok(_) if buf.len() > MAX_BOOT_ANIM_IMPORT_BYTES => {
                        err_resp(413, "开机动画帧包超过 64 MiB 限制")
                    }
                    Ok(_) => {
                        let dir = resolve_boot_anim_dir(&ctx.games_dir);
                        match import_boot_anim_zip_in(
                            &dir,
                            &buf,
                            &name,
                            &platform_id,
                            fps,
                            fit,
                            activate,
                        ) {
                            Ok(clip) => {
                                ctx.reload_seq.fetch_add(1, Ordering::Release);
                                let status = build_status(ctx);
                                json_resp(
                                    200,
                                    json!({
                                        "ok": true,
                                        "clip": clip,
                                        "status": status,
                                    }),
                                )
                            }
                            Err(e) => err_resp(400, &e),
                        }
                    }
                }
            }
        }
        (Method::Post, "/api/bios/boot-anim/activate") => {
            if !is_bios_pack_available() {
                err_resp(403, "仅支持 Pocket AIS (RK3562)")
            } else {
                #[derive(Default, Deserialize)]
                struct ActivateReq {
                    id: Option<String>,
                    #[serde(default)]
                    skippable: Option<bool>,
                }
                let mut body = Vec::new();
                let _ = req.as_reader().take(16 * 1024).read_to_end(&mut body);
                let parsed: ActivateReq = if body.is_empty() {
                    ActivateReq::default()
                } else {
                    match serde_json::from_slice(&body) {
                        Ok(v) => v,
                        Err(e) => {
                            let _ = req.respond(err_resp(400, &format!("无效的 JSON 参数: {e}")));
                            return;
                        }
                    }
                };
                let target = parsed
                    .id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let dir = resolve_boot_anim_dir(&ctx.games_dir);
                let write_res = match parsed.skippable {
                    Some(skippable) => write_active_config_in(&dir, target, skippable),
                    None => write_active_id_in(&dir, target),
                };
                match write_res {
                    Ok(()) => {
                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                        let status = build_status(ctx);
                        json_resp(200, json!({ "ok": true, "status": status }))
                    }
                    Err(e) => err_resp(400, &e),
                }
            }
        }
        (Method::Post, "/api/bios/boot-anim/config") => {
            if !is_bios_pack_available() {
                err_resp(403, "仅支持 Pocket AIS (RK3562)")
            } else {
                #[derive(Deserialize)]
                struct ConfigReq {
                    skippable: bool,
                }
                let mut body = Vec::new();
                let _ = req.as_reader().take(16 * 1024).read_to_end(&mut body);
                match serde_json::from_slice::<ConfigReq>(&body) {
                    Err(e) => err_resp(400, &format!("无效的 JSON 参数: {e}")),
                    Ok(parsed) => {
                        let dir = resolve_boot_anim_dir(&ctx.games_dir);
                        match write_skippable_in(&dir, parsed.skippable) {
                            Ok(()) => {
                                ctx.reload_seq.fetch_add(1, Ordering::Release);
                                let status = build_status(ctx);
                                json_resp(200, json!({ "ok": true, "status": status }))
                            }
                            Err(e) => err_resp(400, &e),
                        }
                    }
                }
            }
        }
        (Method::Delete, "/api/bios/boot-anim") => {
            if !is_bios_pack_available() {
                err_resp(403, "仅支持 Pocket AIS (RK3562)")
            } else {
                let id = query_param(raw_url, "id").unwrap_or_default();
                let dir = resolve_boot_anim_dir(&ctx.games_dir);
                match delete_clip_in(&dir, &id) {
                    Ok(()) => {
                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                        let status = build_status(ctx);
                        json_resp(200, json!({ "ok": true, "deleted": id, "status": status }))
                    }
                    Err(e) => err_resp(400, &e),
                }
            }
        }
        _ => err_resp(404, "unknown bios boot-anim endpoint"),
    };
    let _ = req.respond(resp);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut cursor);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for &(name, data) in entries {
                zw.start_file(name, opts).unwrap();
                zw.write_all(data).unwrap();
            }
            zw.finish().unwrap();
        }
        cursor.into_inner()
    }

    fn make_solid_png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for _ in 0..(w * h) {
            data.extend_from_slice(&rgb);
        }
        encode_rgb_png(&data, w, h).unwrap()
    }

    #[test]
    fn unpack_bios_zip_routes_multi_platform_validates_sizes_and_respects_overwrite() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("fluxui_bios_unpack_{nanos}"));
        let bios_dir = root.join("Bios");
        fs::create_dir_all(&bios_dir).unwrap();

        // Pre-seed a valid gba_bios.bin (byte 0 = 0xAA) and a corrupt 0-byte ps1 BIOS
        let mut orig_gba = vec![0xAAu8; 16_384];
        fs::write(bios_dir.join("gba_bios.bin"), &orig_gba).unwrap();
        fs::write(bios_dir.join("scph5501.bin"), b"").unwrap();

        let new_gba = vec![0xBBu8; 16_384];
        let new_ps1 = vec![0x11u8; 524_288];
        let dc_boot = vec![0x22u8; 2_097_152];
        let bad_segacd = vec![0x33u8; 1024]; // wrong size, expected 131_072

        let zip_bytes = make_zip(&[
            ("Nested/GBA/GBA_BIOS.BIN", &new_gba),
            ("PS1/scph5501.bin", &new_ps1),
            ("Dreamcast/dc_boot.bin", &dc_boot),
            ("bios_CD_U.bin", &bad_segacd),
            ("__MACOSX/._gba_bios.bin", b"junk"),
            ("readme.txt", b"hello"),
        ]);

        // Pass 1: overwrite = false -> valid gba skipped, corrupt ps1 repaired/updated, dc_boot routed to dc/dc_boot.bin
        let rep = unpack_bios_zip_into(&zip_bytes, &bios_dir, false).unwrap();
        assert_eq!(rep.installed.len(), 1);
        assert_eq!(rep.installed[0].target_rel_path, "dc/dc_boot.bin");
        assert_eq!(rep.updated.len(), 1);
        assert_eq!(rep.updated[0].target_rel_path, "scph5501.bin");
        assert_eq!(rep.skipped.len(), 1);
        assert_eq!(rep.skipped[0].target_rel_path, "gba_bios.bin");
        assert_eq!(rep.invalid.len(), 1);
        assert_eq!(rep.invalid[0].platform_id, "segacd");
        assert_eq!(rep.unrecognized, vec!["readme.txt".to_string()]);
        assert!(bios_dir.join("dc/dc_boot.bin").is_file());
        assert_eq!(fs::read(bios_dir.join("gba_bios.bin")).unwrap()[0], 0xAA);
        assert_eq!(fs::read(bios_dir.join("scph5501.bin")).unwrap()[0], 0x11);

        // Pass 2: overwrite = true -> replaces valid gba_bios.bin
        let rep2 = unpack_bios_zip_into(&zip_bytes, &bios_dir, true).unwrap();
        assert!(rep2.skipped.is_empty());
        assert!(rep2.updated.iter().any(|i| i.target_rel_path == "gba_bios.bin"));
        orig_gba[0] = 0xBB;
        assert_eq!(fs::read(bios_dir.join("gba_bios.bin")).unwrap()[0], orig_gba[0]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn import_activate_and_delete_boot_anim_clip_roundtrip() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("fluxui_boot_anim_{nanos}"));
        let games_dir = root.join("Games");
        let boot_anim_dir = root.join(".fluxui").join("boot_anim");
        fs::create_dir_all(&games_dir).unwrap();

        let f0 = make_solid_png(640, 480, [255, 0, 0]);
        let f1 = make_solid_png(640, 480, [0, 255, 0]);
        let f2 = make_solid_png(640, 480, [0, 0, 255]);
        let zip_bytes = make_zip(&[
            ("frame_0002.png", &f2),
            ("frame_0000.png", &f0),
            ("frame_0001.png", &f1),
        ]);

        let manifest = import_boot_anim_zip_in(
            &boot_anim_dir,
            &zip_bytes,
            "PS1 Boot",
            "ps1",
            24,
            FitMode::Contain,
            true,
        )
        .unwrap();
        assert_eq!(manifest.frame_count, 3);
        assert_eq!(manifest.fps, 24);
        assert_eq!((manifest.width, manifest.height), (512, 384));
        assert_eq!(read_active_id_in(&boot_anim_dir).as_deref(), Some(manifest.id.as_str()));
        assert!(!read_active_config_in(&boot_anim_dir).skippable);

        let clips = list_clips_in(&boot_anim_dir);
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].name, "PS1 Boot");

        // Enable skippable and verify it persists across activate/deactivate
        write_skippable_in(&boot_anim_dir, true).unwrap();
        assert!(read_active_config_in(&boot_anim_dir).skippable);
        assert_eq!(read_active_id_in(&boot_anim_dir).as_deref(), Some(manifest.id.as_str()));

        // Deactivate then re-activate preserves skippable
        write_active_id_in(&boot_anim_dir, None).unwrap();
        assert_eq!(read_active_id_in(&boot_anim_dir), None);
        assert!(read_active_config_in(&boot_anim_dir).skippable);
        write_active_id_in(&boot_anim_dir, Some(&manifest.id)).unwrap();
        assert_eq!(read_active_id_in(&boot_anim_dir).as_deref(), Some(manifest.id.as_str()));
        assert!(read_active_config_in(&boot_anim_dir).skippable);

        // Delete clears active_id and removes folder
        delete_clip_in(&boot_anim_dir, &manifest.id).unwrap();
        assert_eq!(read_active_id_in(&boot_anim_dir), None);
        assert!(list_clips_in(&boot_anim_dir).is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fxba_bin_container_roundtrips_rle_raw_and_60fps_import() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("fluxui_fxba_bin_{nanos}"));
        let boot_anim_dir = root.join(".fluxui").join("boot_anim");
        fs::create_dir_all(&boot_anim_dir).unwrap();

        // Frame 0: solid white (compresses heavily with RLE codec=1)
        let f0 = make_solid_png(240, 160, [248, 252, 248]);
        // Frame 1: pseudo-random checkerboard (triggers raw codec=0 fallback)
        let mut noisy = Vec::with_capacity(240 * 160 * 3);
        for i in 0..(240 * 160) {
            let v = ((i * 73 + 19) & 0xFF) as u8;
            noisy.extend_from_slice(&[v, v.wrapping_mul(3), v.wrapping_mul(7)]);
        }
        let f1 = encode_rgb_png(&noisy, 240, 160).unwrap();
        let zip_bytes = make_zip(&[("frame_0000.png", &f0), ("frame_0001.png", &f1)]);

        let manifest = import_boot_anim_zip_in(
            &boot_anim_dir,
            &zip_bytes,
            "GBA 60FPS",
            "gba",
            60,
            FitMode::Contain,
            true,
        )
        .unwrap();
        assert_eq!(manifest.fps, 60);
        assert_eq!(manifest.frame_count, 2);

        let bin_path = boot_anim_dir.join(&manifest.id).join(BOOT_ANIM_BIN_FILENAME);
        assert!(bin_path.is_file());
        let mut reader = BootAnimBinReader::open(&bin_path).expect("open FXBA0001");
        assert_eq!(reader.dimensions(), (240, 160));
        assert_eq!(reader.frame_count(), 2);

        let mut scratch = Vec::new();
        let mut argb = Vec::new();
        assert!(reader.read_frame_argb(0, &mut scratch, &mut argb));
        assert_eq!(argb.len(), 240 * 160);
        assert_eq!(argb[0], 0xFFFF_FFFF);
        assert!(reader.read_frame_argb(1, &mut scratch, &mut argb));
        assert_eq!(argb.len(), 240 * 160);
        assert!(reader.read_frame_png(0).is_some_and(|b| b.starts_with(b"\x89PNG")));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn encode_rgb565_falls_back_to_raw_unless_rle_saves_40_percent_and_reuses_decode_buf() {
        // Semi-noisy pattern where RLE saves <40% -> must choose raw codec=0
        let mut semi_noisy = Vec::with_capacity(640);
        for i in 0..640u16 {
            semi_noisy.push(if i % 5 == 0 { i } else { i.wrapping_mul(37) });
        }
        let (codec_raw, raw_blob) = encode_rgb565_frame(&semi_noisy);
        assert_eq!(codec_raw, 0);

        // Compressible pattern (long runs) -> must choose RLE codec=1
        let mut compressible = vec![0xF800u16; 320];
        compressible.extend(std::iter::repeat_n(0x07E0u16, 320));
        let (codec_rle, rle_blob) = encode_rgb565_frame(&compressible);
        assert_eq!(codec_rle, 1);

        // Reuse a single pre-filled decode buffer across raw and RLE decodes
        let mut out = vec![0xDEAD_BEEFu32; 640];
        assert!(decode_rgb565_frame_to_argb(codec_rle, &rle_blob, 640, &mut out));
        assert_eq!(out[0], rgb565_to_argb(0xF800));
        assert_eq!(out[639], rgb565_to_argb(0x07E0));

        assert!(decode_rgb565_frame_to_argb(codec_raw, &raw_blob, 640, &mut out));
        assert_eq!(out[0], rgb565_to_argb(semi_noisy[0]));
        assert_eq!(out[639], rgb565_to_argb(semi_noisy[639]));
    }

    #[test]
    fn recommended_boot_anim_duration_matches_platform_jingles() {
        assert!((recommended_boot_anim_duration_secs("ps1") - 15.5).abs() < 1e-5);
        assert!((recommended_boot_anim_duration_secs("PSX") - 15.5).abs() < 1e-5);
        assert!((recommended_boot_anim_duration_secs("segacd") - 20.0).abs() < 1e-5);
        assert!((recommended_boot_anim_duration_secs("saturn") - 12.0).abs() < 1e-5);
        assert!((recommended_boot_anim_duration_secs("dc") - 12.0).abs() < 1e-5);
        assert!((recommended_boot_anim_duration_secs("fds") - 8.0).abs() < 1e-5);
        assert!((recommended_boot_anim_duration_secs("nds") - 6.0).abs() < 1e-5);
        assert!((recommended_boot_anim_duration_secs("gba") - 4.5).abs() < 1e-5);
        assert!((recommended_boot_anim_duration_secs("gbc") - 4.5).abs() < 1e-5);
    }

    #[test]
    fn overscan_crop_trims_ps1_black_bars_and_preserves_gba_full_frame() {
        // PS1 256x240 with top_blk=24, bot_blk=25 -> active y=[24..214] -> 256x191
        let mut ps1_frame = vec![0u16; 256 * 240];
        for y in 24..=214 {
            for x in 0..256 {
                ps1_frame[y * 256 + x] = 0xFFFF;
            }
        }
        let mut bbox = (256, 240, 0, 0);
        expand_non_black_bbox_rgb565(&ps1_frame, 256, 240, &mut bbox);
        let crop = compute_common_overscan_crop(256, 240, bbox).expect("ps1 crop");
        assert_eq!(crop, (0, 24, 256, 191));

        let encoded = vec![encode_rgb565_frame(&ps1_frame)];
        let cropped = crop_encoded_rgb565_frames(&encoded, 256, 240, crop);
        let mut decoded = Vec::new();
        assert!(decode_rgb565_frame_to_argb(
            cropped[0].0,
            &cropped[0].1,
            256 * 191,
            &mut decoded
        ));
        assert_eq!(decoded[0], 0xFFFF_FFFF);
        assert_eq!(decoded[256 * 191 - 1], 0xFFFF_FFFF);

        // GBA 240x160 full white -> no crop
        let gba_frame = vec![0xFFFFu16; 240 * 160];
        let mut gba_bbox = (240, 160, 0, 0);
        expand_non_black_bbox_rgb565(&gba_frame, 240, 160, &mut gba_bbox);
        assert_eq!(compute_common_overscan_crop(240, 160, gba_bbox), None);

        // All-black clip -> no crop
        assert_eq!(compute_common_overscan_crop(256, 240, (256, 240, 0, 0)), None);
    }

    #[test]
    fn compute_effective_frame_count_encoded_trims_trailing_blanks() {
        let mut logo = vec![0xFFFFu16; 100];
        for px in logo.iter_mut().take(10) {
            *px = 0x001F;
        }
        let white = vec![0xFFFFu16; 100];
        let black = vec![0x0000u16; 100];
        let frames = vec![
            encode_rgb565_frame(&black),
            encode_rgb565_frame(&logo),
            encode_rgb565_frame(&white),
            encode_rgb565_frame(&black),
        ];
        assert_eq!(compute_effective_frame_count_encoded(&frames, 100), 2);
    }
}
