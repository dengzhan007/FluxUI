//! In-process libretro game loop, data-driven hotkey state machine, linkSlot-aligned 7-item
//! native pause menu (`即时存档相册` / `金手指` / `查看攻略` / `联机` / `快捷键一览` /
//! `重新开始游戏` / `退出游戏`), long-press Power menu (`重启` / `关机` / `休眠` / `USB 存储模式`),
//! full 16-button remap/Turbo & game hotkeys with Press-A 5s countdown capture,
//! in-game TXT/EPUB guide reader, smooth 60 FPS async XOR+LZ4 Rewind / FF coordination,
//! and `HOME` background suspend / 0ms resume.
//!
//! Reuses FluxUI's existing KMSDRM/GLES2 `SdlVideo`, `Canvas`, `AudioEngine`, and `evdev`
//! devices with zero display/audio teardown or reconnect flicker.

use super::controls::{
    CapturePollResult, RemapMenuState, apply_controls, render_remap_submenu, rotate_joypad_ccw90,
};
use super::guide::{GuideReaderState, find_guide_files, render_guide_reader};
use super::hotkeys::{HotkeyCommand, HotkeyStateMachine};
use super::menu::{PowerAction, PowerMenuState};
use super::render::{render_osd_bar, render_power_menu_modal, render_volume_osd};
use super::state::AppState;
use super::sysinfo::{
    BASEOS_POWEROFF_BIN, BASEOS_REBOOT_BIN, SystemStatus, exec_power_command,
    request_usb_storage_next_boot,
};
use crate::canvas::{
    Canvas, DecodedImage, SCREEN_H, SCREEN_W, load_image, parse_hex_color, with_alpha,
};
use crate::sdl2::{AsyncGamePresenter, GameFrameMeta, InputAction, SdlVideo};
use flux_audio::{AudioEngine, SfxKind};
use flux_core::{GameEntry, PlatformDef};
use flux_libretro::{
    AspectMode, CheatSet, DiscoveredRoom, HostConfig, HwRenderHost, JoinConfig, LibretroCore,
    LoadError, NetplayMode, NetplayState, NetplayStatus, REWIND_SAMPLE_INTERVAL_FRAMES,
    RewindThread, default_cheats_dir, default_stock_cheats_dir, load_merged_cheats,
    resolve_core_path,
};
use flux_mod::{
    CoreRunnerPreference, DiscoveredCoreMod, HotkeyButton, HotkeyConfig, HotkeyTrigger,
    ThemeScheme, ThemeVariant,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const PAUSE_MENU_COUNT: usize = 9;
const MIN_KMSDRM_FRAME_US: u64 = 16_600;
const FAST_FORWARD_GUARD_US: u64 = 15_500;
const MAX_UNDO_LOAD_BYTES: usize = 32 * 1024 * 1024;

#[derive(Default)]
struct SaveUndoState {
    last_saved_slot: Option<u8>,
    last_saved_path: Option<PathBuf>,
    pre_load_snapshot: Option<Vec<u8>>,
    pre_load_slot: Option<u8>,
}

fn save_state_undo_path(state_path: &Path) -> PathBuf {
    let mut os = state_path.as_os_str().to_os_string();
    os.push(".undo");
    PathBuf::from(os)
}

fn backup_before_overwrite(state_path: &Path) -> bool {
    if !state_path.is_file() {
        return false;
    }
    let undo_path = save_state_undo_path(state_path);
    if fs::copy(state_path, &undo_path).is_ok() {
        let thumb = rom_save_state_thumb_path(state_path);
        if thumb.is_file() {
            let _ = fs::copy(&thumb, save_state_undo_path(&thumb));
        }
        true
    } else {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InGameExit {
    Exited,
    Suspended,
    Shutdown,
    ShutdownKeepResume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PauseSubpage {
    None,
    SaveGallery,
    Cheats,
    Netplay,
    HotkeyOverview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InGameSessionState {
    pub aspect_mode: AspectMode,
    pub save_slot: u8,
    pub fast_forward: bool,
    pub skip_auto_load: bool,
    pub fast_resume_active: bool,
}

impl Default for InGameSessionState {
    fn default() -> Self {
        Self {
            aspect_mode: AspectMode::AspectFit,
            save_slot: 0,
            fast_forward: false,
            skip_auto_load: false,
            fast_resume_active: false,
        }
    }
}

pub struct SuspendedSession {
    pub platform: PlatformDef,
    pub game: GameEntry,
    pub core: LibretroCore,
    pub session: InGameSessionState,
}

pub fn default_bezels_dir() -> PathBuf {
    std::env::var_os("FLUXUI_BEZELS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Bezels"))
}

fn bezel_mode_subdir(aspect_mode: AspectMode) -> Option<&'static str> {
    match aspect_mode {
        AspectMode::AspectFit => Some("fit"),
        AspectMode::Integer | AspectMode::SmartInteger => Some("integer"),
        AspectMode::Full => None,
    }
}

fn collect_png_names(dir: &Path, out: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let path = e.path();
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
            continue;
        };
        if !ext.eq_ignore_ascii_case("png") {
            continue;
        }
        if let Some(name) = e.file_name().to_str() {
            if !out.iter().any(|existing| existing.eq_ignore_ascii_case(name)) {
                out.push(name.to_string());
            }
        }
    }
}

/// List all `.png` bezel style filenames for `platform_id` under the active scaling mode:
/// `<bezels_dir>/<integer|fit>/<platform_id>/` (plus legacy `<bezels_dir>/<platform_id>/`
/// in integer mode), sorted alphabetically.
pub fn discover_platform_bezels_for_aspect(
    bezels_dir: &Path,
    platform_id: &str,
    aspect_mode: AspectMode,
) -> Vec<String> {
    let Some(mode) = bezel_mode_subdir(aspect_mode) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    collect_png_names(&bezels_dir.join(mode).join(platform_id), &mut out);
    if mode == "integer" {
        collect_png_names(&bezels_dir.join(platform_id), &mut out);
    }
    out.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    out
}

/// List all `.png` bezel filenames inside `<bezels_dir>/integer/<platform_id>/`
/// (and legacy `<bezels_dir>/<platform_id>/`), sorted alphabetically.
#[cfg(test)]
pub fn discover_platform_bezels(bezels_dir: &Path, platform_id: &str) -> Vec<String> {
    discover_platform_bezels_for_aspect(bezels_dir, platform_id, AspectMode::Integer)
}

/// Resolve the bezel PNG path for a game.
/// Priority:
/// 1. `platform_bezel_pref == Some("off")` -> disabled (`None`)
/// 2. Per-game `<bezels_dir>/<platform_id>/<rom_stem>.png`
/// 3. User-selected `platform_bezel_pref` inside `<bezels_dir>/<platform_id>/` (or `<bezels_dir>/`)
/// 4. `<bezels_dir>/<platform_id>.png`
/// 5. Active theme `<mod_root>/bezels/<platform_id>.png`
/// 6. `<bezels_dir>/default.png`
#[cfg(test)]
pub fn find_bezel_path(
    bezels_dir: &Path,
    mod_root: Option<&Path>,
    platform_id: &str,
    rom_path: &Path,
    platform_bezel_pref: Option<&str>,
) -> Option<PathBuf> {
    find_bezel_path_for_aspect(
        bezels_dir,
        mod_root,
        platform_id,
        rom_path,
        platform_bezel_pref,
        AspectMode::Integer,
    )
}

/// Resolve bezel PNG path with symmetric mode folders (`Bezels/integer/` & `Bezels/fit/`):
/// - `AspectMode::Full` => `None` (no bezel)
/// - `AspectMode::AspectFit` => looks up under `Bezels/fit/` (`<plat>/<rom>.png` -> `<plat>/<pref>` -> `<plat>.png` -> theme `bezels/fit/<plat>.png`),
///   never falling back to `integer/` or root legacy files so 4:3 consoles (FC/SFC) render uncropped full-screen
/// - `AspectMode::Integer` / `SmartInteger` => looks up under `Bezels/integer/` with legacy root fallback (`Bezels/<plat>/...`, `Bezels/<plat>.png`)
pub fn find_bezel_path_for_aspect(
    bezels_dir: &Path,
    mod_root: Option<&Path>,
    platform_id: &str,
    rom_path: &Path,
    platform_bezel_pref: Option<&str>,
    aspect_mode: AspectMode,
) -> Option<PathBuf> {
    if platform_bezel_pref.is_some_and(|p| p.eq_ignore_ascii_case("off")) {
        return None;
    }
    let mode = bezel_mode_subdir(aspect_mode)?;
    let mode_dir = bezels_dir.join(mode);
    let is_integer = mode == "integer";

    // 1. Per-game override inside `<bezels_dir>/<mode>/<platform_id>/<rom_stem>.png`
    let stem = rom_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if !stem.is_empty() {
        let per_rom = mode_dir.join(platform_id).join(format!("{stem}.png"));
        if per_rom.is_file() {
            return Some(per_rom);
        }
        if is_integer {
            let legacy_per_rom = bezels_dir.join(platform_id).join(format!("{stem}.png"));
            if legacy_per_rom.is_file() {
                return Some(legacy_per_rom);
            }
        }
    }

    // 2. User-selected style variant inside `<bezels_dir>/<mode>/<platform_id>/<pref>`
    if let Some(pref) = platform_bezel_pref {
        if !pref.is_empty() {
            let p = Path::new(pref);
            if p.is_absolute() && p.is_file() {
                return Some(p.to_path_buf());
            }
            let in_mode_plat = mode_dir.join(platform_id).join(pref);
            if in_mode_plat.is_file() {
                return Some(in_mode_plat);
            }
            let in_mode_root = mode_dir.join(pref);
            if in_mode_root.is_file() {
                return Some(in_mode_root);
            }
            if is_integer {
                let in_plat = bezels_dir.join(platform_id).join(pref);
                if in_plat.is_file() {
                    return Some(in_plat);
                }
                let in_root = bezels_dir.join(pref);
                if in_root.is_file() {
                    return Some(in_root);
                }
            }
        }
    }

    // 3. Platform default inside `<bezels_dir>/<mode>/<platform_id>.png` or theme `bezels/<mode>/`
    let mode_plat = mode_dir.join(format!("{platform_id}.png"));
    if mode_plat.is_file() {
        return Some(mode_plat);
    }
    if let Some(mroot) = mod_root {
        let mod_mode = mroot
            .join("bezels")
            .join(mode)
            .join(format!("{platform_id}.png"));
        if mod_mode.is_file() {
            return Some(mod_mode);
        }
    }

    // 4. Legacy root fallback (integer mode only)
    if is_integer {
        let per_plat = bezels_dir.join(format!("{platform_id}.png"));
        if per_plat.is_file() {
            return Some(per_plat);
        }
        if let Some(mroot) = mod_root {
            let mod_bezel = mroot.join("bezels").join(format!("{platform_id}.png"));
            if mod_bezel.is_file() {
                return Some(mod_bezel);
            }
        }
        let def = bezels_dir.join("default.png");
        if def.is_file() {
            return Some(def);
        }
    }
    None
}

fn load_and_scale_bezel_png(path: &Path) -> Option<Vec<u32>> {
    let img = load_image(path)?;
    if img.width == 0 || img.height == 0 {
        return None;
    }
    if img.width == SCREEN_W && img.height == SCREEN_H {
        return Some(img.pixels);
    }
    let mut scaled = Vec::with_capacity(SCREEN_W * SCREEN_H);
    for y in 0..SCREEN_H {
        let sy = (y * img.height) / SCREEN_H;
        let row = &img.pixels[sy * img.width..(sy + 1) * img.width];
        for x in 0..SCREEN_W {
            let sx = (x * img.width) / SCREEN_W;
            scaled.push(row[sx]);
        }
    }
    Some(scaled)
}

fn load_bezel_for_game(
    bezels_dir: &Path,
    mod_root: Option<&Path>,
    platform_id: &str,
    rom_path: &Path,
    platform_bezel_pref: Option<&str>,
    aspect_mode: AspectMode,
) -> Option<Vec<u32>> {
    let path = find_bezel_path_for_aspect(
        bezels_dir,
        mod_root,
        platform_id,
        rom_path,
        platform_bezel_pref,
        aspect_mode,
    )?;
    load_and_scale_bezel_png(&path)
}

/// Decode and scale a bezel PNG to `1024×768`, detect its transparent viewport hole,
/// and atomically write the `FXBZ` raw RGBA8888 payload consumed by `libflux_bezel_hook.so`.
pub fn prepare_wayland_bezel_raw(
    png_path: &Path,
    dst_path: &Path,
) -> Result<Option<flux_libretro::BezelHole>, String> {
    use std::io::Write;

    let pixels = load_and_scale_bezel_png(png_path)
        .ok_or_else(|| format!("failed to decode bezel PNG {}", png_path.display()))?;
    let hole = flux_libretro::detect_bezel_transparent_hole(&pixels, SCREEN_W, SCREEN_H);

    if let Some(parent) = dst_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create bezel dir {}: {e}", parent.display()))?;
        }
    }

    let mut tmp_os = dst_path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp_path = PathBuf::from(tmp_os);

    {
        let file = fs::File::create(&tmp_path)
            .map_err(|e| format!("failed to create {}: {e}", tmp_path.display()))?;
        let mut w = std::io::BufWriter::new(file);
        w.write_all(b"FXBZ")
            .map_err(|e| format!("failed to write FXBZ magic: {e}"))?;
        w.write_all(&(SCREEN_W as u32).to_le_bytes())
            .map_err(|e| format!("failed to write FXBZ width: {e}"))?;
        w.write_all(&(SCREEN_H as u32).to_le_bytes())
            .map_err(|e| format!("failed to write FXBZ height: {e}"))?;
        w.write_all(&0u32.to_le_bytes())
            .map_err(|e| format!("failed to write FXBZ flags: {e}"))?;
        let mut rgba = Vec::with_capacity(SCREEN_W * SCREEN_H * 4);
        for px in pixels {
            let r = ((px >> 16) & 0xFF) as u8;
            let g = ((px >> 8) & 0xFF) as u8;
            let b = (px & 0xFF) as u8;
            let a = ((px >> 24) & 0xFF) as u8;
            rgba.extend_from_slice(&[r, g, b, a]);
        }
        w.write_all(&rgba)
            .map_err(|e| format!("failed to write FXBZ pixels: {e}"))?;
        w.flush()
            .map_err(|e| format!("failed to flush FXBZ file: {e}"))?;
    }

    fs::rename(&tmp_path, dst_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("failed to rename bezel raw {}: {e}", dst_path.display())
    })?;

    Ok(hole)
}

#[inline]
fn blend_bezel_overlay(dst: &mut [u32], bezel: &[u32]) {
    if dst.len() < SCREEN_W * SCREEN_H || bezel.len() < SCREEN_W * SCREEN_H {
        return;
    }
    for (d, &s) in dst.iter_mut().zip(bezel.iter()) {
        let a = (s >> 24) & 0xFF;
        if a == 0 {
            continue;
        }
        if a == 255 {
            *d = s;
            continue;
        }
        let inv = 255 - a;
        let dp = *d;
        let r = ((((s >> 16) & 0xFF) * a) + (((dp >> 16) & 0xFF) * inv)) / 255;
        let g = ((((s >> 8) & 0xFF) * a) + (((dp >> 8) & 0xFF) * inv)) / 255;
        let b = (((s & 0xFF) * a) + ((dp & 0xFF) * inv)) / 255;
        *d = 0xFF00_0000 | (r << 16) | (g << 8) | b;
    }
}

pub fn bios_dir() -> PathBuf {
    std::env::var_os("FLUXUI_BIOS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Bios"))
}

pub fn saves_root_dir() -> PathBuf {
    std::env::var_os("FLUXUI_SAVES_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Saves"))
}

pub fn screenshots_root_dir() -> PathBuf {
    std::env::var_os("FLUXUI_SCREENSHOTS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Screenshots"))
}

pub fn platform_save_dir(saves_root: &Path, platform_id: &str) -> PathBuf {
    saves_root.join(platform_id)
}

pub fn rom_save_state_path(
    saves_root: &Path,
    platform_id: &str,
    rom_path: &Path,
    slot: u8,
) -> PathBuf {
    let dir = platform_save_dir(saves_root, platform_id);
    let stem = rom_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("game");
    dir.join(format!("{stem}.state{slot}"))
}

pub fn rom_save_state_thumb_path(state_path: &Path) -> PathBuf {
    let mut os = state_path.as_os_str().to_os_string();
    os.push(".png");
    PathBuf::from(os)
}

/// Dedicated auto-save/resume state path (`<stem>.resume.state`), isolated from manual `slot0..`.
pub fn rom_resume_state_path(
    saves_root: &Path,
    platform_id: &str,
    rom_path: &Path,
) -> PathBuf {
    let dir = platform_save_dir(saves_root, platform_id);
    let stem = rom_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("game");
    dir.join(format!("{stem}.resume.state"))
}

/// Scale an `ARGB8888` frame buffer proportionally to fit within `max_w × max_h`.
pub fn scale_frame_to_thumbnail(
    pixels: &[u32],
    src_w: usize,
    src_h: usize,
    max_w: usize,
    max_h: usize,
) -> Option<(usize, usize, Vec<u32>)> {
    if src_w == 0 || src_h == 0 || max_w == 0 || max_h == 0 || pixels.len() < src_w * src_h {
        return None;
    }
    let scale = (max_w as f32 / src_w as f32)
        .min(max_h as f32 / src_h as f32)
        .min(1.0);
    let dw = ((src_w as f32 * scale).round() as usize).clamp(1, max_w);
    let dh = ((src_h as f32 * scale).round() as usize).clamp(1, max_h);
    let mut out = Vec::with_capacity(dw * dh);
    for y in 0..dh {
        let sy = (y * src_h) / dh;
        let row = sy * src_w;
        for x in 0..dw {
            let sx = (x * src_w) / dw;
            out.push(pixels[row + sx] | 0xFF00_0000);
        }
    }
    Some((dw, dh, out))
}

/// Encode an `ARGB8888` frame buffer as a `<= 240×180` PNG thumbnail using atomic `.tmp` + rename.
pub fn save_frame_thumbnail_png(
    pixels: &[u32],
    src_w: usize,
    src_h: usize,
    png_path: &Path,
) -> Result<(), String> {
    let (dw, dh, scaled) = scale_frame_to_thumbnail(pixels, src_w, src_h, 240, 180)
        .ok_or_else(|| "empty or invalid frame buffer for thumbnail".to_string())?;
    if let Some(parent) = png_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create thumbnail dir {}: {e}", parent.display()))?;
        }
    }
    let mut tmp_os = png_path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp_path = PathBuf::from(tmp_os);

    {
        let file = fs::File::create(&tmp_path)
            .map_err(|e| format!("failed to create {}: {e}", tmp_path.display()))?;
        let w = std::io::BufWriter::new(file);
        let mut encoder = png::Encoder::new(w, dw as u32, dh as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("png header failed: {e}"))?;
        let mut rgba = Vec::with_capacity(dw * dh * 4);
        for px in scaled {
            let r = ((px >> 16) & 0xFF) as u8;
            let g = ((px >> 8) & 0xFF) as u8;
            let b = (px & 0xFF) as u8;
            let a = ((px >> 24) & 0xFF) as u8;
            rgba.extend_from_slice(&[r, g, b, a]);
        }
        writer
            .write_image_data(&rgba)
            .map_err(|e| format!("png write failed: {e}"))?;
    }

    fs::rename(&tmp_path, png_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("failed to rename thumbnail {}: {e}", png_path.display())
    })
}

/// Encode a full-resolution `ARGB8888` frame buffer as a lossless PNG screenshot using atomic `.tmp` + rename.
pub fn save_frame_full_png(
    pixels: &[u32],
    src_w: usize,
    src_h: usize,
    png_path: &Path,
) -> Result<(), String> {
    if src_w == 0 || src_h == 0 || pixels.len() < src_w * src_h {
        return Err("empty or invalid frame buffer for screenshot".to_string());
    }
    if let Some(parent) = png_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create screenshot dir {}: {e}", parent.display()))?;
        }
    }
    let mut tmp_os = png_path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp_path = PathBuf::from(tmp_os);

    {
        let file = fs::File::create(&tmp_path)
            .map_err(|e| format!("failed to create {}: {e}", tmp_path.display()))?;
        let w = std::io::BufWriter::new(file);
        let mut encoder = png::Encoder::new(w, src_w as u32, src_h as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("png header failed: {e}"))?;
        let mut rgba = Vec::with_capacity(src_w * src_h * 4);
        for &px in &pixels[..src_w * src_h] {
            let r = ((px >> 16) & 0xFF) as u8;
            let g = ((px >> 8) & 0xFF) as u8;
            let b = (px & 0xFF) as u8;
            rgba.extend_from_slice(&[r, g, b, 0xFF]);
        }
        writer
            .write_image_data(&rgba)
            .map_err(|e| format!("png write failed: {e}"))?;
    }

    fs::rename(&tmp_path, png_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("failed to rename screenshot {}: {e}", png_path.display())
    })
}

fn format_file_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", (bytes + 512) / 1024)
    } else {
        format!("{bytes} B")
    }
}

fn format_local_mtime(time: std::time::SystemTime) -> String {
    let secs = time
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    #[cfg(unix)]
    unsafe {
        let t = secs as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if !libc::localtime_r(&t, &mut tm).is_null() {
            return format!(
                "{:04}-{:02}-{:02} {:02}:{:02}",
                tm.tm_year + 1900,
                tm.tm_mon + 1,
                tm.tm_mday,
                tm.tm_hour,
                tm.tm_min
            );
        }
    }
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}")
}

struct SlotPreviewInfo {
    has_state: bool,
    size_label: Option<String>,
    mtime_label: Option<String>,
    thumb: Option<DecodedImage>,
}

fn load_slot_preview(
    state_path: &Path,
    slot: u8,
    cache: &mut [Option<Option<DecodedImage>>; 10],
) -> SlotPreviewInfo {
    let idx = (slot as usize).min(9);
    let meta = fs::metadata(state_path).ok();
    let has_state = meta.as_ref().is_some_and(|m| m.is_file());
    let size_label = meta
        .as_ref()
        .filter(|m| m.is_file())
        .map(|m| format_file_size(m.len()));
    let mtime_label = meta
        .as_ref()
        .filter(|m| m.is_file())
        .and_then(|m| m.modified().ok())
        .map(format_local_mtime);

    let thumb = if has_state {
        if cache[idx].is_none() {
            let thumb_path = rom_save_state_thumb_path(state_path);
            cache[idx] = Some(load_image(&thumb_path));
        }
        cache[idx].as_ref().and_then(|o| o.clone())
    } else {
        None
    };

    SlotPreviewInfo {
        has_state,
        size_label,
        mtime_label,
        thumb,
    }
}

/// Canonical battery-save (`.srm`) path alongside the ROM (`<rom_dir>/<stem>.srm`),
/// matching stock AISOS/AisRock `savefiles_in_content_dir = "true"` so battery saves
/// are seamlessly shared across both systems.
pub fn rom_sram_path(saves_root: &Path, platform_id: &str, rom_path: &Path) -> PathBuf {
    let stem = rom_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("game");
    if let Some(parent) = rom_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        parent.join(format!("{stem}.srm"))
    } else {
        platform_save_dir(saves_root, platform_id).join(format!("{stem}.srm"))
    }
}

/// Resolve SRAM path on load: prefer `<rom_dir>/<stem>.srm`, falling back to legacy
/// `/mnt/sdcard/Saves/<platform_id>/<stem>.srm` for seamless migration.
pub fn rom_sram_load_path(saves_root: &Path, platform_id: &str, rom_path: &Path) -> PathBuf {
    let primary = rom_sram_path(saves_root, platform_id, rom_path);
    if primary.is_file() {
        return primary;
    }
    let stem = rom_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("game");
    let legacy = platform_save_dir(saves_root, platform_id).join(format!("{stem}.srm"));
    if legacy.is_file() {
        return legacy;
    }
    primary
}

pub fn rom_save_paths(saves_root: &Path, platform_id: &str, rom_path: &Path) -> (PathBuf, PathBuf) {
    let dir = platform_save_dir(saves_root, platform_id);
    let stem = rom_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("game");
    (
        rom_sram_path(saves_root, platform_id, rom_path),
        dir.join(format!("{stem}.state0")),
    )
}

/// Platforms whose native controllers use `L2`/`R2` as core gameplay inputs (e.g. Dreamcast gas/brake).
/// Bare single-button Hold/DoubleTap hotkeys on `L2`/`R2` are bypassed so triggers pass through cleanly.
pub(crate) fn platform_uses_triggers(platform_id: &str) -> bool {
    matches!(
        platform_id.to_ascii_lowercase().as_str(),
        "dc" | "naomi" | "ps1" | "ss" | "n64" | "psp" | "3do"
    )
}

const DIRECT_LIBRETRO_DENYLIST: &[&str] = &[
    // Real-hardware Pocket AIS test (PR #75 & #76): both GLES3 and GLES2 builds of
    // mupen64plus_next segfault on Mali-G52 Bifrost right after the first HW frame.
    // N64 uses TF-card parallel_n64_libretro.so (verified 58-59 FPS @ 1x/2x/3x) with
    // RetroArch fallback when absent.
    "mupen64plus_next_libretro.so",
    "mupen64plus_next_gles2_libretro.so",
];

// Stock eMMC builds of these cores require GLIBC_2.40 (BaseOS is 2.39).
// TF-card / $FLUXUI_CORES_DIR GLIBC_2.39 overrides are allowed to run in-process.
const EMMC_INCOMPATIBLE_DIRECT_CORES: &[&str] = &[
    "fbneo_libretro.so",
    "yabasanshiro_libretro.so",
];

/// Return whether a `HW_RENDER` core is verified safe with the shared-context SDL2 async Present
/// thread on Pocket AIS Mali-G52 KMSDRM (`flycast`, `yabasanshiro`, `parallel_n64`).
/// `ppsspp` segfaults / drops frames under a surfaceless core context and stays on sync swap.
pub(crate) fn core_supports_hw_async_present(core_name: &str) -> bool {
    let lower = core_name.to_ascii_lowercase();
    lower.contains("flycast") || lower.contains("yabasanshiro") || lower.contains("parallel_n64")
}

/// Optional TF-card `HW_RENDER` libretro core overrides for platforms whose stock default
/// uses standalone `emmc_bridge` (`/usr/bin/yabasanshiro`, `ppsspp`) or RetroArch (`n64`).
pub(crate) fn optional_tf_direct_core_for_platform(platform_id: &str) -> Option<&'static str> {
    match platform_id.to_ascii_lowercase().as_str() {
        "ss" => Some("yabasanshiro_libretro.so"),
        "psp" => Some("ppsspp_libretro.so"),
        "n64" => Some("parallel_n64_libretro.so"),
        _ => None,
    }
}

/// Return a TF-card / `$FLUXUI_CORES_DIR` direct libretro core override for `ss` / `psp`,
/// ignoring stock `/run/emmc-sys` copies so standalone fallback stays untouched when absent.
pub(crate) fn resolve_optional_tf_direct_core(
    platform_id: &str,
    core_search_dirs: &[PathBuf],
) -> Option<PathBuf> {
    let core_name = optional_tf_direct_core_for_platform(platform_id)?;
    let path = flux_libretro::resolve_core_path_in(core_name, core_search_dirs)?;
    if path.starts_with("/run/emmc-sys") {
        return None;
    }
    Some(path)
}

/// Return whether `sys_dir/PPSSPP/` contains the runtime assets required by `ppsspp_libretro.so`.
pub(crate) fn ppsspp_assets_ready(sys_dir: &Path) -> bool {
    sys_dir.join("PPSSPP").join("ppge_atlas.zim").is_file()
}

pub(crate) fn should_skip_direct_core(
    _platform_id: &str,
    core_name: &str,
    core_path: &Path,
    _rom_path: &Path,
) -> bool {
    let file_name = core_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(core_name);
    if DIRECT_LIBRETRO_DENYLIST.contains(&core_name)
        || DIRECT_LIBRETRO_DENYLIST.contains(&file_name)
    {
        return true;
    }
    if (EMMC_INCOMPATIBLE_DIRECT_CORES.contains(&core_name)
        || EMMC_INCOMPATIBLE_DIRECT_CORES.contains(&file_name))
        && core_path.starts_with("/run/emmc-sys")
    {
        return true;
    }
    false
}

#[allow(dead_code)]
pub fn try_load_direct_core(
    platform: &PlatformDef,
    game: &GameEntry,
    core_mod: Option<&DiscoveredCoreMod>,
) -> Result<LibretroCore, LoadError> {
    try_load_direct_core_with_hw(platform, game, core_mod, None)
}

pub fn try_load_direct_core_with_hw(
    platform: &PlatformDef,
    game: &GameEntry,
    core_mod: Option<&DiscoveredCoreMod>,
    hw_host: Option<HwRenderHost>,
) -> Result<LibretroCore, LoadError> {
    try_load_direct_core_with_hw_and_scale(platform, game, core_mod, hw_host, 1)
}

pub fn try_load_direct_core_with_hw_and_scale(
    platform: &PlatformDef,
    game: &GameEntry,
    core_mod: Option<&DiscoveredCoreMod>,
    hw_host: Option<HwRenderHost>,
    render_scale: u8,
) -> Result<LibretroCore, LoadError> {
    try_load_direct_core_with_hw_scale_and_bios(
        platform,
        game,
        core_mod,
        hw_host,
        render_scale,
        false,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn try_load_direct_core_with_hw_scale_and_bios(
    platform: &PlatformDef,
    game: &GameEntry,
    core_mod: Option<&DiscoveredCoreMod>,
    hw_host: Option<HwRenderHost>,
    render_scale: u8,
    bios_boot_anim: bool,
    selected_bios: Option<&str>,
) -> Result<LibretroCore, LoadError> {
    if std::env::var("FLUXUI_DIRECT_LIBRETRO").as_deref() == Ok("0") {
        return Err(LoadError::CoreNotFound(
            "disabled via FLUXUI_DIRECT_LIBRETRO=0".into(),
        ));
    }
    let core_path = if let Some(m) = core_mod {
        if m.entry.runner == CoreRunnerPreference::Retroarch {
            return Err(LoadError::CoreNotFound(format!(
                "core mod '{}' prefers RetroArch",
                m.entry.id
            )));
        }
        m.so_path.clone()
    } else {
        resolve_core_path(&platform.core)
            .ok_or_else(|| LoadError::CoreNotFound(platform.core.clone()))?
    };
    if core_mod.is_none()
        && should_skip_direct_core(&platform.id, &platform.core, &core_path, &game.rom_path)
    {
        return Err(LoadError::CoreNotFound(format!(
            "{} at {} routed to RetroArch (direct-libretro denylist)",
            platform.core,
            core_path.display()
        )));
    }
    let mut sys_dir = bios_dir();
    let core_file = core_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if core_file.eq_ignore_ascii_case("ppsspp_libretro.so") && !ppsspp_assets_ready(&sys_dir) {
        if let Some(alt_sys) = core_path.parent().map(|d| d.join("system")) {
            if ppsspp_assets_ready(&alt_sys) {
                sys_dir = alt_sys;
            }
        }
        if !ppsspp_assets_ready(&sys_dir) {
            return Err(LoadError::CoreNotFound(format!(
                "PPSSPP assets missing (expected {}/PPSSPP/ppge_atlas.zim)",
                sys_dir.display()
            )));
        }
    }
    let effective_sys_dir =
        flux_core::prepare_effective_system_dir(&sys_dir, &platform.id, selected_bios);
    let bios_opts =
        flux_core::bios_core_options_for_platform(&platform.id, core_file, bios_boot_anim);
    let saves_root = saves_root_dir();
    let save_dir = platform_save_dir(&saves_root, &platform.id);
    let mut core = LibretroCore::load_with_hw_scale_and_opts(
        &core_path,
        &game.rom_path,
        &effective_sys_dir,
        &save_dir,
        hw_host,
        render_scale,
        &bios_opts,
    )?;

    let sram_load_path = rom_sram_load_path(&saves_root, &platform.id, &game.rom_path);
    match core.load_sram(&sram_load_path) {
        Ok(0) => {}
        Ok(n) => eprintln!(
            "FluxUI libretro: loaded SRAM ({n} bytes) from {}",
            sram_load_path.display()
        ),
        Err(err) => eprintln!("FluxUI libretro: SRAM load warning: {err}"),
    }
    Ok(core)
}

fn trigger_sfx(state: &AppState, audio: &mut AudioEngine, kind: SfxKind) {
    if state.effective_ui_sfx() {
        audio.play_sfx(kind);
    }
}

fn save_state_file(core: &LibretroCore, path: &Path) -> Result<usize, String> {
    let data = core
        .serialize()
        .ok_or_else(|| "当前核心不支持即时存档".to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建存档目录: {e}"))?;
    }
    fs::write(path, &data).map_err(|e| format!("写入即时存档失败: {e}"))?;

    if !core.is_hw_render() {
        let (fw, fh) = core.frame_size();
        let thumb_path = rom_save_state_thumb_path(path);
        if let Err(err) = save_frame_thumbnail_png(core.frame_pixels(), fw, fh, &thumb_path) {
            eprintln!("FluxUI libretro: save state thumbnail warning: {err}");
        }
    }
    Ok(data.len())
}

/// Convert the opaque pixel produced by `Canvas::fill_rect(0, 0, W, H, scrim)` over a cleared
/// transparent canvas back into the original translucent `scrim` ARGB value so the GPU `HW_RENDER`
/// FBO texture shows through the dimmed backdrop without any `glReadPixels` roundtrip.
fn replace_exact_scrim_with_alpha(pixels: &mut [u32], scrim: u32) {
    let opaque = crate::canvas::blend_pixel(0, scrim);
    for px in pixels.iter_mut() {
        if *px == opaque {
            *px = scrim;
        }
    }
}

fn load_state_file(core: &mut LibretroCore, path: &Path, slot: u8) -> Result<usize, String> {
    if !path.is_file() {
        return Err(format!("槽位 {slot} 暂无即时存档"));
    }
    let data = fs::read(path).map_err(|e| format!("读取即时存档失败: {e}"))?;
    if core.unserialize(&data) {
        Ok(data.len())
    } else {
        Err("核心拒绝加载该即时存档".to_string())
    }
}

/// Returns `true` when sleep-to-poweroff RTC alarm (or soft-sleep timer) expired on battery
/// and the caller should immediately persist state and power off without waking the panel.
#[allow(clippy::too_many_arguments)]
fn run_ingame_sleep(
    sdl: &mut SdlVideo,
    audio: &mut AudioEngine,
    state: &AppState,
    platform: &PlatformDef,
    platform_perf_hint: Option<flux_mod::PerfProfile>,
    game_perf_override: Option<flux_mod::PerfProfile>,
    core: &LibretroCore,
    sram_path: &Path,
    rom_path: &Path,
    axis_state: &mut (i8, i8),
    paused: bool,
    fast_forward: bool,
) -> bool {
    audio.clear_game_stream();
    audio.end_game_stream();
    audio.pause_and_release();
    if !state.netplay.guardrails().guest_sram_write_blocked {
        let _ = core.save_sram(sram_path);
    }
    super::hwctrl::apply_perf_profile_for_platform_with_hint(
        state.user_prefs.perf_profile,
        state.user_prefs.platform_perf_override(&platform.id),
        platform_perf_hint,
        &platform.id,
        super::hwctrl::PerfContext::Sleep,
    );
    super::hwctrl::reset_panel_refresh();
    super::hwctrl::set_backlight_off();
    let led = flux_led::LedClient::from_env();
    led.brightness(0);

    // Wait briefly so power button release completes before entering S3 mem sleep.
    std::thread::sleep(Duration::from_millis(250));
    let _ = sdl.poll_ingame(axis_state);

    let poweroff_mins = state.user_prefs.sleep_to_poweroff_mins;
    let wake_target = if poweroff_mins > 0 && !super::hwctrl::is_external_power_or_charging() {
        super::hwctrl::arm_rtc_wakealarm(u64::from(poweroff_mins) * 60)
    } else {
        None
    };

    match super::hwctrl::enter_s3_mem_sleep() {
        Ok(()) => {
            let expired = wake_target.is_some_and(super::hwctrl::did_rtc_wakealarm_expire);
            if wake_target.is_some() {
                super::hwctrl::clear_rtc_wakealarm();
            }
            if expired && !super::hwctrl::is_external_power_or_charging() {
                eprintln!(
                    "FluxUI ingame sleep: RTC wakealarm expired after {poweroff_mins} min, triggering safe poweroff"
                );
                return true;
            }
            // Drain residual wake-key events so wakeup press doesn't re-trigger sleep.
            std::thread::sleep(Duration::from_millis(180));
            let _ = sdl.poll_ingame(axis_state);
        }
        Err(err) => {
            if wake_target.is_some() {
                super::hwctrl::clear_rtc_wakealarm();
            }
            eprintln!(
                "FluxUI ingame sleep: S3 mem sleep unavailable ({err}), falling back to soft sleep"
            );
            let mut was_ext_power = super::hwctrl::is_external_power_or_charging();
            let mut last_power_poll = Instant::now();
            let sleep_started = Instant::now();
            loop {
                sdl.delay(50);
                let wake_actions = sdl.poll_actions(axis_state);
                let unplugged_wake = if last_power_poll.elapsed() >= Duration::from_millis(250) {
                    last_power_poll = Instant::now();
                    let ext_now = super::hwctrl::is_external_power_or_charging();
                    if poweroff_mins > 0
                        && !ext_now
                        && sleep_started.elapsed()
                            >= Duration::from_secs(u64::from(poweroff_mins) * 60)
                    {
                        eprintln!(
                            "FluxUI ingame soft sleep: elapsed {poweroff_mins} min on battery, triggering safe poweroff"
                        );
                        return true;
                    }
                    super::should_wake_on_power_unplug(&mut was_ext_power, ext_now)
                } else {
                    false
                };
                if !wake_actions.is_empty() || unplugged_wake {
                    if unplugged_wake {
                        eprintln!(
                            "FluxUI ingame sleep: external power unplugged during soft sleep, waking screen"
                        );
                    }
                    break;
                }
            }
        }
    }

    super::hwctrl::apply_backlight_pct(state.user_prefs.effective_brightness_pct());
    let wake_ctx = if paused {
        super::hwctrl::PerfContext::Paused
    } else if fast_forward {
        super::hwctrl::PerfContext::FastForward
    } else {
        super::hwctrl::PerfContext::InGame
    };
    super::hwctrl::apply_perf_profile_for_game_with_hint(
        state.user_prefs.perf_profile,
        state.user_prefs.platform_perf_override(&platform.id),
        game_perf_override,
        platform_perf_hint,
        &platform.id,
        wake_ctx,
    );
    if state.user_prefs.auto_refresh_rate {
        let _ = super::hwctrl::apply_panel_refresh_for_game(
            &platform.id,
            rom_path,
            Some(core.fps()),
        );
    }
    if state.user_prefs.led_enabled && !state.user_prefs.led_off_in_game {
        led.brightness(state.user_prefs.effective_led_brightness());
        let lcol = state.active_led_color().to_string();
        led.mode(&lcol);
    }
    audio.resume();
    audio.begin_game_stream();
    false
}

/// Outcome of the background prewarm thread overlapped with the UI dim-out transition.
#[derive(Debug, Clone, Default)]
pub struct PrewarmedStart {
    pub auto_load_done: bool,
    pub auto_loaded_bytes: Option<usize>,
    pub auto_load_ms: Option<u64>,
    pub auto_load_err: Option<String>,
    pub auto_load_guard_skipped: Option<String>,
    pub first_frame_ready: bool,
    pub prewarm_ms: u64,
}

/// Silently deserialize `.resume.state` (when requested, present, and battery-save guard matches)
/// and step 1–3 core frames until the first valid video frame is available, discarding all
/// generated audio samples so gameplay opens cleanly with zero pop or crackle.
pub fn prewarm_direct_core(
    core: &mut LibretroCore,
    resume_state_path: Option<&Path>,
    saves_root: &Path,
    platform_id: &str,
    rom_path: &Path,
) -> PrewarmedStart {
    let t0 = Instant::now();
    let mut out = PrewarmedStart {
        auto_load_done: true,
        ..PrewarmedStart::default()
    };

    if let Some(path) = resume_state_path {
        if path.is_file() {
            let load_t0 = Instant::now();
            match flux_core::verify_resume_guard(path, saves_root, platform_id, rom_path) {
                flux_core::ResumeGuardDecision::SkipBatterySaveChanged { reason } => {
                    out.auto_load_guard_skipped = Some(reason);
                    out.auto_load_ms = Some(load_t0.elapsed().as_millis() as u64);
                }
                flux_core::ResumeGuardDecision::Allow
                | flux_core::ResumeGuardDecision::AllowNoGuard => {
                    match load_state_file(core, path, 0) {
                        Ok(bytes) => {
                            out.auto_loaded_bytes = Some(bytes);
                            out.auto_load_ms = Some(load_t0.elapsed().as_millis() as u64);
                        }
                        Err(err) => {
                            out.auto_load_err = Some(err);
                            out.auto_load_ms = Some(load_t0.elapsed().as_millis() as u64);
                        }
                    }
                }
            }
        }
    }

    let neutral = flux_libretro::JoypadState::default();
    for _ in 0..3 {
        core.run_frame(&neutral);
        let (fw, fh) = core.frame_size();
        if fw > 0 && fh > 0 {
            out.first_frame_ready = true;
            break;
        }
    }
    core.clear_audio_buffers();
    out.prewarm_ms = t0.elapsed().as_millis() as u64;
    out
}

#[allow(clippy::too_many_arguments)]
pub fn run_ingame_loop(
    sdl: &mut SdlVideo,
    canvas: &mut Canvas,
    audio: &mut AudioEngine,
    state: &mut AppState,
    platform: &PlatformDef,
    game: &GameEntry,
    core: &mut LibretroCore,
    session: &mut InGameSessionState,
) -> Result<InGameExit, String> {
    run_ingame_loop_with_prewarm(sdl, canvas, audio, state, platform, game, core, session, None)
}

#[allow(clippy::too_many_arguments)]
pub fn run_ingame_loop_with_prewarm(
    sdl: &mut SdlVideo,
    canvas: &mut Canvas,
    audio: &mut AudioEngine,
    state: &mut AppState,
    platform: &PlatformDef,
    game: &GameEntry,
    core: &mut LibretroCore,
    session: &mut InGameSessionState,
    prewarmed: Option<PrewarmedStart>,
) -> Result<InGameExit, String> {
    let saves_root = saves_root_dir();
    let (sram_path, _) = rom_save_paths(&saves_root, &platform.id, &game.rom_path);
    let rom_key = game.rom_path.to_string_lossy().into_owned();
    let mut tate_mode = state.user_prefs.is_game_tate(&rom_key);
    core.set_extra_rotation(if tate_mode { 1 } else { 0 });
    let platform_perf_hint = platform
        .perf_profile
        .as_deref()
        .and_then(flux_mod::PerfProfile::from_str_opt);

    let fps = core.fps();
    let target_frame_us = ((1_000_000.0 / fps).round() as u64).max(MIN_KMSDRM_FRAME_US);
    let frame_dur = Duration::from_micros(target_frame_us);

    eprintln!(
        "FluxUI direct libretro [{}]: core='{}' ({}) rom='{}' fps={:.4}Hz (pace={}us) audio={:.1}Hz",
        platform.id,
        core.library_name(),
        core.core_path().display(),
        game.rom_path.display(),
        fps,
        target_frame_us,
        core.sample_rate()
    );

    audio.begin_game_stream();

    let mut paused = false;
    let mut pause_idx: usize = 0;
    let has_render_scale = flux_mod::platform_supports_render_scale(&platform.id);
    let has_multi_disc = core.disk_count() > 1;
    let pause_menu_count = PAUSE_MENU_COUNT
        + if has_render_scale { 1 } else { 0 }
        + if has_multi_disc { 1 } else { 0 };
    let mut pause_subpage = PauseSubpage::None;
    let mut pause_dirty: u8 = 0;
    let mut thumb_cache: [Option<Option<DecodedImage>>; 10] = Default::default();
    let mut save_undo = SaveUndoState::default();

    // Long-press Power menu (4 items: 重启 / 关机[default] / 休眠 / USB 存储模式)
    let mut power_menu = PowerMenuState::default();
    let mut power_battery_pct: Option<u8> = None;
    let mut power_dirty: u8 = 0;

    // Netplay subpage state
    let mut netplay_rooms: Vec<DiscoveredRoom> = Vec::new();
    let mut netplay_idx: usize = 0;

    // Bezel overlay (loaded at game start; hot-reloadable from the live display panel)
    let bezels_dir = default_bezels_dir();
    let mod_root_owned: Option<PathBuf> = state.themes[state.theme_idx].root_dir.clone();
    let mut platform_bezel_files =
        discover_platform_bezels_for_aspect(&bezels_dir, &platform.id, session.aspect_mode);
    let platform_bezel_pref = state.user_prefs.effective_platform_bezel(&platform.id);
    let mut bezel_pixels = load_bezel_for_game(
        &bezels_dir,
        mod_root_owned.as_deref(),
        &platform.id,
        &game.rom_path,
        platform_bezel_pref,
        session.aspect_mode,
    );
    if let Some(bez) = &bezel_pixels {
        sdl.upload_bezel(bez, SCREEN_W as i32, SCREEN_H as i32)?;
    } else {
        sdl.clear_bezel();
    }

    // Cheats (.cht) two-tier discovery (read-only stock DB + TF-card user supplement)
    let (mut cheat_set, cheat_save_path, _) = load_merged_cheats(
        &default_cheats_dir(),
        &default_stock_cheats_dir(),
        &platform.id,
        &game.rom_path,
    );
    if !cheat_set.entries.is_empty() && core.supports_cheats() {
        if state.netplay.guardrails().cheats_disabled {
            core.reset_cheats();
        } else {
            core.apply_cheats(&cheat_set.entries);
        }
    }
    let mut cheat_idx: usize = 0;
    let mut cheats_dirty = false;

    // In-game Remap & Hotkeys submenu (Press-A 5s countdown capture) + TXT/EPUB Guide reader
    let mut remap_menu: Option<RemapMenuState> = None;
    let mut prev_capture_rem: u8 = 0;
    let guide_files = find_guide_files(&platform.id, &game.rom_path);
    let mut guide_reader: Option<GuideReaderState> = None;
    let mut control_frame_counter: u64 = 0;

    // FPS rolling counter (250ms window)
    let mut fps_window_start = Instant::now();
    let mut fps_window_frames: u32 = 0;
    let mut fps_display_val: f32 = fps as f32;

    // Non-blocking background XOR+LZ4 Rewind worker + FF mutual-exclusion state.
    // Disable rewind automatically on HW_RENDER cores (e.g. Dreamcast ~36MB states) so
    // `retro_serialize()` never stalls frame delivery or audio on RK3562.
    let mut rewind_active =
        !core.is_hw_render() && state.user_prefs.effective_rewind_enabled(&platform.id);
    let rewind_thread = RewindThread::spawn(state.user_prefs.effective_rewind_buffer_mb());
    let mut rewind_frame_counter: u32 = 0;
    let mut rewind_hold_peak_frames: u32 = 1;
    let mut prev_rewind_hud_key: Option<(u8, u32)> = None;
    let mut prev_ff_active = session.fast_forward;
    let mut axis_state = (0i8, 0i8);
    let mut hotkeys = HotkeyStateMachine::new(state.user_prefs.hotkeys.clone());
    eprintln!(
        "FluxUI ingame: hotkeys modifiers={:?} screenshot={:?}",
        state.user_prefs.hotkeys.modifiers, state.user_prefs.hotkeys.screenshot
    );
    hotkeys.set_triggers_passthrough(platform_uses_triggers(&platform.id));
    let (init_joy, _, init_sys) = sdl.poll_ingame(&mut axis_state);
    hotkeys.reset_with_held(init_joy, init_sys);
    let mut resume_mask = false;
    let mut ingame_toast: Option<(String, Instant)> = None;
    let mut low_battery_guard = super::sysinfo::LowBatteryGuard::new();
    let mut last_battery_poll = Instant::now();
    let mut last_audio_poll = Instant::now();
    let mut shader_panel = ShaderPanelState::default();
    let mut shader_panel_wait_release = false;
    let mut prev_shader_panel_key: Option<DisplayPanelRenderKey> = None;
    let mut pause_popup_anim = super::state::PopupAnim::default();
    let mut power_popup_anim = super::state::PopupAnim::with_slide(-28);
    let mut shader_panel_anim = super::state::PopupAnim::default();
    let mut prev_pause_sub_key: u8 = 0;
    let mut prev_power_open = false;
    let mut prev_osd_anim_active = false;
    let rom_perf_key = game.rom_path.to_string_lossy().into_owned();
    let panel_items = display_panel_items(&platform.id);
    let mut reset_blend = true;
    let lcd_response = flux_libretro::LcdResponse::for_platform(&platform.id);

    // Auto-load dedicated `resume.state` on fresh game start unless already handled by prewarm
    // or user long-pressed A (skip_auto_load).
    let resume_state_path = rom_resume_state_path(&saves_root, &platform.id, &game.rom_path);
    let prewarm_frame_ready = prewarmed.as_ref().is_some_and(|pw| pw.first_frame_ready);
    if let Some(pw) = prewarmed {
        if pw.auto_load_done {
            if let Some(bytes) = pw.auto_loaded_bytes {
                eprintln!(
                    "FluxUI libretro: auto-loaded resume.state ({bytes} bytes) in {}ms (prewarmed) <- {}",
                    pw.auto_load_ms.unwrap_or(0),
                    resume_state_path.display()
                );
                ingame_toast = Some((
                    "已从自动存档续玩".to_string(),
                    Instant::now() + Duration::from_secs(2),
                ));
            } else if let Some(reason) = pw.auto_load_guard_skipped {
                eprintln!(
                    "FluxUI libretro: auto-load resume.state blocked by save guard ({reason}); starting from battery save"
                );
                ingame_toast = Some((
                    "检测到局内存档已更新，已跳过旧自动存档".to_string(),
                    Instant::now() + Duration::from_secs(3),
                ));
            } else if let Some(err) = pw.auto_load_err {
                eprintln!(
                    "FluxUI libretro: auto-load resume.state skipped ({err}); starting fresh"
                );
            }
        }
    } else if !session.skip_auto_load
        && state.user_prefs.effective_auto_load_state(&platform.id)
        && resume_state_path.is_file()
    {
        match flux_core::verify_resume_guard(
            &resume_state_path,
            &saves_root,
            &platform.id,
            &game.rom_path,
        ) {
            flux_core::ResumeGuardDecision::SkipBatterySaveChanged { reason } => {
                eprintln!(
                    "FluxUI libretro: auto-load resume.state blocked by save guard ({reason}); starting from battery save"
                );
                ingame_toast = Some((
                    "检测到局内存档已更新，已跳过旧自动存档".to_string(),
                    Instant::now() + Duration::from_secs(3),
                ));
            }
            flux_core::ResumeGuardDecision::Allow
            | flux_core::ResumeGuardDecision::AllowNoGuard => {
                // YabaSanshiro needs a couple of run frames to initialize SH2/CD state before
                // `retro_unserialize` reliably restores instead of reverting to a fresh boot.
                let is_yaba = core
                    .core_path()
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.to_ascii_lowercase().contains("yabasanshiro"));
                if is_yaba && !prewarm_frame_ready {
                    for _ in 0..3 {
                        core.run_frame(&flux_libretro::JoypadState::default());
                    }
                    core.clear_audio_buffers();
                }
                let load_t0 = Instant::now();
                match load_state_file(core, &resume_state_path, 0) {
                    Ok(bytes) => {
                        eprintln!(
                            "FluxUI libretro: auto-loaded resume.state ({bytes} bytes) in {}ms <- {}",
                            load_t0.elapsed().as_millis(),
                            resume_state_path.display()
                        );
                        ingame_toast = Some((
                            "已从自动存档续玩".to_string(),
                            Instant::now() + Duration::from_secs(2),
                        ));
                    }
                    Err(err) => {
                        eprintln!(
                            "FluxUI libretro: auto-load resume.state skipped ({err}); starting fresh"
                        );
                    }
                }
            }
        }
    }
    session.skip_auto_load = true;
    let mut overlay_dirty = true;
    let mut prev_has_overlay = false;
    let mut prev_rewinding = false;
    let mut prev_toast_text: Option<String> = None;
    let mut prev_vol_val: Option<u8> = None;
    let mut prev_bri_val: Option<u8> = None;

    let bench_fps = std::env::var("FLUXUI_BENCH_FPS").is_ok_and(|v| v == "1");
    let mut bench_frames: u32 = 0;
    let mut bench_core_us: u64 = 0;
    let mut bench_blit_us: u64 = 0;
    let mut bench_present_us: u64 = 0;
    let mut bench_window = Instant::now();

    let mut next_frame = Instant::now();
    let mut last_flip_start = Instant::now() - frame_dur;
    sdl.set_swap_interval(0);

    let init_perf_ctx = if session.fast_forward {
        super::hwctrl::PerfContext::FastForward
    } else {
        super::hwctrl::PerfContext::InGame
    };
    super::hwctrl::apply_perf_profile_for_game_with_hint(
        state.user_prefs.perf_profile,
        state.user_prefs.platform_perf_override(&platform.id),
        state.user_prefs.game_perf_override(&rom_perf_key),
        platform_perf_hint,
        &platform.id,
        init_perf_ctx,
    );

    if state.user_prefs.auto_refresh_rate {
        let _ = super::hwctrl::apply_panel_refresh_for_game(
            &platform.id,
            &game.rom_path,
            Some(core.fps()),
        );
    }
    let is_hw_render = core.is_hw_render();
    let anim_speed = state.effective_anim_speed();
    let fx_style = super::page_fx::LaunchTransitionStyle::for_platform_category(platform.category);
    let accent = parse_hex_color(&state.resolved_accent_hex(), 0xFF38_BDF8);
    if !is_hw_render
        && !session.fast_resume_active
        && super::page_fx::launch_transition_duration_ms(anim_speed) > 0
    {
        if !prewarm_frame_ready && core.frame_size() == (0, 0) {
            core.run_frame(&flux_libretro::JoypadState::default());
        }
        let (src_w, src_h) = core.frame_size();
        if src_w > 0 && src_h > 0 {
            let enter_filter = state.user_prefs.effective_video_filter(&platform.id);
            if fx_style == super::page_fx::LaunchTransitionStyle::HandheldLcd {
                play_gpu_handheld_lcd_transition(
                    sdl,
                    core.frame_pixels(),
                    src_w,
                    src_h,
                    core.aspect_ratio(),
                    session.aspect_mode,
                    enter_filter,
                    state.user_prefs.bezel_enabled,
                    state.user_prefs.reflective_bezel,
                    state.display_color_uniforms(Some(&platform.id)),
                    super::page_fx::launch_transition_duration_ms(anim_speed),
                    true,
                );
            } else {
                let enter_handheld = state
                    .user_prefs
                    .display_color
                    .effective_handheld_mode(&platform.id);
                let enter_gb_pal = state
                    .user_prefs
                    .display_color
                    .effective_gb_palette(&platform.id);
                blit_styled_game_frame_to_canvas(
                    canvas,
                    core.frame_pixels(),
                    src_w,
                    src_h,
                    core.aspect_ratio(),
                    session.aspect_mode,
                    enter_filter,
                    enter_handheld,
                    enter_gb_pal,
                );
                if state.user_prefs.bezel_enabled && session.aspect_mode != AspectMode::Full {
                    if let Some(bez) = &bezel_pixels {
                        blend_bezel_overlay(&mut canvas.pixels, bez);
                    }
                }
                super::play_launch_transition_with_style_rotated(
                    sdl,
                    canvas,
                    fx_style,
                    anim_speed,
                    super::page_fx::LaunchTransitionDir::EnterGame,
                    accent,
                    true,
                    tate_mode,
                );
            }
        }
    }

    // Verified HW_RENDER cores (`flycast`, `yabasanshiro`, `parallel_n64`) use the native SDL2
    // shared-context async Present thread (`fb=` double-buffer pageflip, `submit_ms < 0.1ms`).
    // `ppsspp` stays on sync `SDL_GL_SwapWindow` because it requires a non-surfaceless surface.
    let allow_hw_async = match std::env::var("FLUXUI_HW_ASYNC_PRESENT").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => {
            let core_file = core
                .core_path()
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(core.library_name());
            core_supports_hw_async_present(core_file)
        }
    };
    let mut hw_presenter = if is_hw_render && allow_hw_async {
        let hp = sdl.start_hw_async_presenter(SCREEN_W as i32, SCREEN_H as i32);
        if let Some(ref p) = hp {
            if let Some(bez) = &bezel_pixels {
                p.upload_bezel(bez.clone(), SCREEN_W as i32, SCREEN_H as i32);
            } else {
                p.clear_bezel();
            }
        }
        hp
    } else {
        None
    };
    let mut async_presenter = if is_hw_render {
        None
    } else {
        Some(AsyncGamePresenter::start(sdl)?)
    };
    let mut last_web_reload_seq: u64 = super::WEB_RELOAD_SEQ
        .get()
        .map_or(0, |s| s.load(std::sync::atomic::Ordering::Acquire));
    let res = (|| -> Result<InGameExit, String> {
        loop {
            if let Some(seq) = super::WEB_RELOAD_SEQ.get() {
                let cur_seq = seq.load(std::sync::atomic::Ordering::Acquire);
                if cur_seq != last_web_reload_seq {
                    last_web_reload_seq = cur_seq;
                    if let Some(path) = state.user_prefs_path.as_deref() {
                        state.user_prefs = flux_mod::UserPrefs::load(path);
                        hotkeys.set_config(state.user_prefs.hotkeys.clone());
                        sdl.set_hotkey_modifiers(&state.user_prefs.hotkeys.modifiers);
                        sdl.set_dpad_debounce(state.user_prefs.dpad_debounce);
                        sdl.set_trigger_digital(state.user_prefs.trigger_digital);
                        eprintln!(
                            "FluxUI ingame: hot-reloaded user_prefs from Web (seq={cur_seq}, screenshot={:?})",
                            state.user_prefs.hotkeys.screenshot
                        );
                        if paused {
                            pause_dirty = pause_dirty.max(2);
                        }
                    }
                }
            }
            let now = Instant::now();
            let osd_speed = state.effective_anim_speed();
            if power_menu.open && !prev_power_open {
                power_popup_anim.trigger(now);
            } else if !power_menu.open && prev_power_open {
                power_popup_anim.clear();
            }
            prev_power_open = power_menu.open;
            let prev_vol_vis = state.volume_osd_anim.is_visible();
            let vol_tick = state.volume_osd_anim.tick(now, 0.016, osd_speed);
            let vol_animating = vol_tick.is_some_and(|t| t.3);
            if vol_tick.is_none() && (prev_vol_vis || state.volume_osd.is_some()) {
                state.volume_osd = None;
                overlay_dirty = true;
                if power_menu.open {
                    power_dirty = power_dirty.max(2);
                } else if paused {
                    pause_dirty = pause_dirty.max(2);
                }
            }
            let prev_bri_vis = state.brightness_osd_anim.is_visible();
            let bri_tick = state.brightness_osd_anim.tick(now, 0.016, osd_speed);
            let bri_animating = bri_tick.is_some_and(|t| t.3);
            if bri_tick.is_none() && (prev_bri_vis || state.brightness_osd.is_some()) {
                state.brightness_osd = None;
                overlay_dirty = true;
                if power_menu.open {
                    power_dirty = power_dirty.max(2);
                } else if paused {
                    pause_dirty = pause_dirty.max(2);
                }
            }
            let osd_animating = vol_animating || bri_animating;
            if osd_animating {
                overlay_dirty = true;
                if power_menu.open {
                    power_dirty = power_dirty.max(2);
                } else if paused {
                    pause_dirty = pause_dirty.max(2);
                }
            } else if prev_osd_anim_active {
                overlay_dirty = true;
                if power_menu.open {
                    power_dirty = power_dirty.max(2);
                } else if paused {
                    pause_dirty = pause_dirty.max(2);
                }
            }
            prev_osd_anim_active = osd_animating;
            if let Some((_, until)) = &ingame_toast {
                if now >= *until {
                    ingame_toast = None;
                    if power_menu.open {
                        power_dirty = power_dirty.max(2);
                    } else if paused {
                        pause_dirty = pause_dirty.max(2);
                    }
                }
            }

            if last_audio_poll.elapsed() >= Duration::from_millis(500) {
                last_audio_poll = now;
                if let Some(msg) = state.poll_audio_output_switch() {
                    ingame_toast = Some((msg, now + Duration::from_millis(1800)));
                    if power_menu.open {
                        power_dirty = power_dirty.max(2);
                    } else if paused {
                        pause_dirty = pause_dirty.max(2);
                    } else {
                        overlay_dirty = true;
                    }
                }
            }

            if last_battery_poll.elapsed() >= Duration::from_secs(5) {
                last_battery_poll = now;
                let (batt_pct, batt_charging) = super::sysinfo::read_battery();
                match low_battery_guard.update(batt_pct, batt_charging) {
                    super::sysinfo::LowBatteryAction::None => {}
                    super::sysinfo::LowBatteryAction::Warn(pct) => {
                        ingame_toast = Some((
                            format!("电量低 ({pct}%)，请及时充电"),
                            now + Duration::from_millis(3500),
                        ));
                        if power_menu.open {
                            power_dirty = power_dirty.max(2);
                        } else if paused {
                            pause_dirty = pause_dirty.max(2);
                        } else {
                            overlay_dirty = true;
                        }
                        let led = flux_led::LedClient::from_env();
                        led.brightness(state.user_prefs.effective_led_brightness().max(2));
                        led.mode("red");
                    }
                    super::sysinfo::LowBatteryAction::CriticalPoweroff(pct) => {
                        eprintln!(
                            "FluxUI ingame: critical low battery ({pct}%), auto-saving and powering off"
                        );
                        auto_save_resume_state_on_exit(
                            core,
                            state,
                            &resume_state_path,
                            &sram_path,
                            &saves_root,
                            &platform.id,
                            &game.rom_path,
                        );
                        if !state.netplay.guardrails().guest_sram_write_blocked {
                            let _ = core.save_sram(&sram_path);
                        }
                        let _ = std::process::Command::new("sync").status();
                        let _ = exec_power_command(BASEOS_POWEROFF_BIN, "poweroff");
                        persist_sram_and_finish(core, audio, state, &sram_path);
                        return Ok(InGameExit::ShutdownKeepResume);
                    }
                }
            }

            let (joy, actions, sys_btns) = sdl.poll_ingame(&mut axis_state);

            // System termination signal (SIGTERM -> SDL_QUIT): persist saves and exit cleanly
            // without returning to the main UI loop.
            if actions.contains(&InputAction::Quit) {
                if state.user_prefs.effective_auto_save_state(&platform.id) {
                    auto_save_resume_state_on_exit(
                        core,
                        state,
                        &resume_state_path,
                        &sram_path,
                        &saves_root,
                        &platform.id,
                        &game.rom_path,
                    );
                }
                if !state.netplay.guardrails().guest_sram_write_blocked {
                    let _ = core.save_sram(&sram_path);
                }
                audio.end_game_stream();
                return Ok(InGameExit::Shutdown);
            }

            // Long-press Power (>= 900ms) opens the 4-item Power Menu in both gameplay and pause menu.
            if actions.contains(&InputAction::PowerLongPress) && !power_menu.open {
                audio.clear_game_stream();
                power_menu.open_default();
                power_popup_anim.trigger(now);
                prev_power_open = true;
                power_battery_pct = SystemStatus::new().battery_pct;
                power_dirty = 2;
                trigger_sfx(state, audio, SfxKind::Toggle);
            }

            // Short-press Power enters S3 deep sleep directly (unless Power menu is open).
            if actions.contains(&InputAction::PowerButton) && !power_menu.open {
                if run_ingame_sleep(
                    sdl,
                    audio,
                    state,
                    platform,
                    platform_perf_hint,
                    state.user_prefs.game_perf_override(&rom_perf_key),
                    core,
                    &sram_path,
                    &game.rom_path,
                    &mut axis_state,
                    paused,
                    session.fast_forward,
                ) {
                    auto_save_resume_state_on_exit(
                        core,
                        state,
                        &resume_state_path,
                        &sram_path,
                        &saves_root,
                        &platform.id,
                        &game.rom_path,
                    );
                    if !state.netplay.guardrails().guest_sram_write_blocked {
                        let _ = core.save_sram(&sram_path);
                    }
                    let _ = std::process::Command::new("sync").status();
                    let _ = exec_power_command(BASEOS_POWEROFF_BIN, "poweroff");
                    persist_sram_and_finish(core, audio, state, &sram_path);
                    return Ok(InGameExit::ShutdownKeepResume);
                }
                let (w_joy, _, w_sys) = sdl.poll_ingame(&mut axis_state);
                hotkeys.reset_with_held(w_joy, w_sys);
                next_frame = Instant::now();
                last_flip_start = next_frame - frame_dur;
                if paused {
                    pause_dirty = pause_dirty.max(2);
                } else {
                    overlay_dirty = true;
                }
                continue;
            }

            for &action in &actions {
                match action {
                    InputAction::VolumeUp => {
                        state.adjust_volume(5);
                        if power_menu.open {
                            power_dirty = power_dirty.max(2);
                        } else if paused {
                            pause_dirty = pause_dirty.max(2);
                        }
                    }
                    InputAction::VolumeDown => {
                        state.adjust_volume(-5);
                        if power_menu.open {
                            power_dirty = power_dirty.max(2);
                        } else if paused {
                            pause_dirty = pause_dirty.max(2);
                        }
                    }
                    InputAction::BrightnessUp => {
                        state.adjust_brightness(5);
                        hotkeys.consume_active_modifier_combo(joy, sys_btns);
                        if power_menu.open {
                            power_dirty = power_dirty.max(2);
                        } else if paused {
                            pause_dirty = pause_dirty.max(2);
                        }
                    }
                    InputAction::BrightnessDown => {
                        state.adjust_brightness(-5);
                        hotkeys.consume_active_modifier_combo(joy, sys_btns);
                        if power_menu.open {
                            power_dirty = power_dirty.max(2);
                        } else if paused {
                            pause_dirty = pause_dirty.max(2);
                        }
                    }
                    _ => {}
                }
            }

            // Long-Press Power Menu modal handling (takes precedence over pause menu & gameplay)
            if power_menu.open {
                for &action in &actions {
                    match action {
                        InputAction::Up => {
                            power_menu.move_up();
                            trigger_sfx(state, audio, SfxKind::Tick);
                            power_dirty = 2;
                        }
                        InputAction::Down => {
                            power_menu.move_down();
                            trigger_sfx(state, audio, SfxKind::Tick);
                            power_dirty = 2;
                        }
                        InputAction::Back | InputAction::Menu => {
                            power_menu.close();
                            trigger_sfx(state, audio, SfxKind::Back);
                            if paused {
                                pause_dirty = 2;
                            } else {
                                resume_mask = true;
                                hotkeys.reset_with_held(joy, sys_btns);
                                next_frame = Instant::now();
                            }
                            break;
                        }
                        InputAction::Confirm => {
                            let selected = power_menu.selected_action();
                            trigger_sfx(state, audio, SfxKind::Confirm);
                            match selected {
                                PowerAction::Reboot | PowerAction::PowerOff => {
                                    if state.user_prefs.effective_auto_save_state(&platform.id) {
                                        auto_save_resume_state_on_exit(
                                            core,
                                            state,
                                            &resume_state_path,
                                            &sram_path,
                                            &saves_root,
                                            &platform.id,
                                            &game.rom_path,
                                        );
                                    }
                                    if !state.netplay.guardrails().guest_sram_write_blocked {
                                        let _ = core.save_sram(&sram_path);
                                    }
                                    let (primary, fallback) = if selected == PowerAction::Reboot {
                                        (BASEOS_REBOOT_BIN, "reboot")
                                    } else {
                                        (BASEOS_POWEROFF_BIN, "poweroff")
                                    };
                                    match exec_power_command(primary, fallback) {
                                        Ok(()) => {
                                            persist_sram_and_finish(core, audio, state, &sram_path);
                                            return Ok(InGameExit::Shutdown);
                                        }
                                        Err(err) => {
                                            power_menu.close();
                                            ingame_toast = Some((
                                                err,
                                                Instant::now() + Duration::from_millis(2000),
                                            ));
                                            if paused {
                                                pause_dirty = 2;
                                            } else {
                                                resume_mask = true;
                                                hotkeys.reset_with_held(joy, sys_btns);
                                                next_frame = Instant::now();
                                            }
                                        }
                                    }
                                    break;
                                }
                                PowerAction::Sleep => {
                                    power_menu.close();
                                    if run_ingame_sleep(
                                        sdl,
                                        audio,
                                        state,
                                        platform,
                                        platform_perf_hint,
                                        state.user_prefs.game_perf_override(&rom_perf_key),
                                        core,
                                        &sram_path,
                                        &game.rom_path,
                                        &mut axis_state,
                                        paused,
                                        session.fast_forward,
                                    ) {
                                        auto_save_resume_state_on_exit(
                                            core,
                                            state,
                                            &resume_state_path,
                                            &sram_path,
                                            &saves_root,
                                            &platform.id,
                                            &game.rom_path,
                                        );
                                        if !state.netplay.guardrails().guest_sram_write_blocked {
                                            let _ = core.save_sram(&sram_path);
                                        }
                                        let _ = std::process::Command::new("sync").status();
                                        let _ = exec_power_command(BASEOS_POWEROFF_BIN, "poweroff");
                                        persist_sram_and_finish(core, audio, state, &sram_path);
                                        return Ok(InGameExit::ShutdownKeepResume);
                                    }
                                    let (w_joy, _, w_sys) = sdl.poll_ingame(&mut axis_state);
                                    hotkeys.reset_with_held(w_joy, w_sys);
                                    next_frame = Instant::now();
                                    last_flip_start = next_frame - frame_dur;
                                    if paused {
                                        pause_dirty = pause_dirty.max(2);
                                    } else {
                                        overlay_dirty = true;
                                    }
                                    break;
                                }
                                PowerAction::UsbStorage => {
                                    if state.user_prefs.effective_auto_save_state(&platform.id) {
                                        auto_save_resume_state_on_exit(
                                            core,
                                            state,
                                            &resume_state_path,
                                            &sram_path,
                                            &saves_root,
                                            &platform.id,
                                            &game.rom_path,
                                        );
                                    }
                                    if !state.netplay.guardrails().guest_sram_write_blocked {
                                        let _ = core.save_sram(&sram_path);
                                    }
                                    if let Err(err) = request_usb_storage_next_boot() {
                                        power_menu.close();
                                        ingame_toast = Some((
                                            format!("无法进入 USB 存储模式: {err}"),
                                            Instant::now() + Duration::from_millis(2000),
                                        ));
                                        if paused {
                                            pause_dirty = 2;
                                        } else {
                                            resume_mask = true;
                                            hotkeys.reset_with_held(joy, sys_btns);
                                            next_frame = Instant::now();
                                        }
                                        break;
                                    }
                                    match exec_power_command(BASEOS_REBOOT_BIN, "reboot") {
                                        Ok(()) => {
                                            persist_sram_and_finish(core, audio, state, &sram_path);
                                            return Ok(InGameExit::Shutdown);
                                        }
                                        Err(err) => {
                                            power_menu.close();
                                            ingame_toast = Some((
                                                err,
                                                Instant::now() + Duration::from_millis(2000),
                                            ));
                                            if paused {
                                                pause_dirty = 2;
                                            } else {
                                                resume_mask = true;
                                                hotkeys.reset_with_held(joy, sys_btns);
                                                next_frame = Instant::now();
                                            }
                                        }
                                    }
                                    break;
                                }
                            }
                        }
                        _ => {}
                    }
                }

                if power_menu.open && power_dirty > 0 {
                    let since_last = last_flip_start.elapsed();
                    if since_last < Duration::from_micros(MIN_KMSDRM_FRAME_US) {
                        std::thread::sleep(Duration::from_micros(MIN_KMSDRM_FRAME_US) - since_last);
                    }
                    let theme = state.effective_theme();
                    let accent = parse_hex_color(&state.resolved_accent_hex(), 0xFF38_BDF8);
                    let active_filter = state.user_prefs.effective_video_filter(&platform.id);
                    if is_hw_render {
                        canvas.pixels.fill(0);
                    } else {
                        core.blit_to_canvas_filtered(
                            &mut canvas.pixels,
                            SCREEN_W,
                            SCREEN_H,
                            session.aspect_mode,
                            active_filter,
                        );
                        if state.user_prefs.bezel_enabled && session.aspect_mode != AspectMode::Full
                        {
                            if let Some(bez) = &bezel_pixels {
                                blend_bezel_overlay(&mut canvas.pixels, bez);
                            }
                        }
                    }
                    let (pwr_a, pwr_dy, pwr_anim) =
                        power_popup_anim.sample(now, osd_speed, true);
                    if pwr_anim {
                        power_dirty = power_dirty.max(2);
                    }
                    if pwr_dy != 0 || pwr_a < 0.999 {
                        canvas.set_draw_transform(pwr_dy, pwr_a);
                    }
                    render_power_menu_modal(
                        canvas,
                        &theme,
                        power_menu.selected_idx,
                        power_battery_pct,
                        accent,
                    );
                    canvas.reset_draw_transform();
                    if let Some((msg, _)) = &ingame_toast {
                        render_ingame_toast(canvas, &theme, msg, accent);
                    }
                    render_ingame_osd_pills(canvas, &theme, state, accent, now);
                    last_flip_start = Instant::now();
                    if let Some(ref presenter) = async_presenter {
                        presenter.present_canvas_sync(
                            &canvas.pixels,
                            state.display_color_uniforms(None),
                        )?;
                    } else {
                        let is_light = theme.variant == ThemeVariant::Light;
                        let base_scrim = if is_light { 0xC8F0_ECE4 } else { 0xDC07_090E };
                        let scrim = with_alpha(
                            base_scrim,
                            (((base_scrim >> 24) & 0xFF) as f32 * pwr_a).round() as u8,
                        );
                        replace_exact_scrim_with_alpha(&mut canvas.pixels, scrim);
                        if let Some(ref mut hp) = hw_presenter {
                            hp.upload_overlay(
                                canvas.pixels.clone(),
                                SCREEN_W as i32,
                                SCREEN_H as i32,
                            );
                            if let Some(hw) = core.hw_render_frame() {
                                let _ = hp.submit_frame(
                                    hw,
                                    core.aspect_ratio(),
                                    session.aspect_mode,
                                    active_filter,
                                    state.user_prefs.bezel_enabled,
                                    true,
                                    state.display_color_uniforms(Some(&platform.id)),
                                );
                            }
                        } else {
                            sdl.upload_overlay(&canvas.pixels, SCREEN_W as i32, SCREEN_H as i32)?;
                            if let Some(hw) = core.hw_render_frame() {
                                sdl.present_hw_game_frame(
                                    hw,
                                    core.aspect_ratio(),
                                    session.aspect_mode,
                                    active_filter,
                                    state.user_prefs.bezel_enabled,
                                    true,
                                    state.display_color_uniforms(Some(&platform.id)),
                                )?;
                            } else {
                                sdl.present(&canvas.pixels)?;
                            }
                        }
                        overlay_dirty = true;
                    }
                    power_dirty -= 1;
                } else if power_menu.open {
                    sdl.delay(16);
                }
                continue;
            }

            if paused {
                let state_path = rom_save_state_path(
                    &saves_root,
                    &platform.id,
                    &game.rom_path,
                    session.save_slot,
                );
                let mut close_pause_and_resume = false;

                if let Some(ref mut reader) = guide_reader {
                    let mut should_close = false;
                    for &action in &actions {
                        if matches!(
                            action,
                            InputAction::VolumeUp
                                | InputAction::VolumeDown
                                | InputAction::BrightnessUp
                                | InputAction::BrightnessDown
                        ) {
                            continue;
                        }
                        if action == InputAction::Menu {
                            should_close = true;
                            close_pause_and_resume = true;
                            trigger_sfx(state, audio, SfxKind::Back);
                            break;
                        }
                        if reader.handle_action(action) {
                            should_close = true;
                            trigger_sfx(state, audio, SfxKind::Back);
                            break;
                        } else {
                            trigger_sfx(state, audio, SfxKind::Tick);
                            pause_dirty = 2;
                        }
                    }
                    if should_close {
                        guide_reader = None;
                        pause_dirty = 2;
                    }
                } else if let Some(ref mut rm) = remap_menu {
                    if rm.is_capturing() {
                        match rm.poll_capture(joy, sys_btns, now, &mut state.user_prefs) {
                            CapturePollResult::Pending { remaining_secs } => {
                                if remaining_secs != prev_capture_rem {
                                    prev_capture_rem = remaining_secs;
                                    pause_dirty = 2;
                                }
                            }
                            CapturePollResult::Bound {
                                hotkeys_changed,
                                toast,
                            } => {
                                state.save_user_prefs();
                                if hotkeys_changed {
                                    hotkeys.set_config(state.user_prefs.hotkeys.clone());
                                    sdl.set_hotkey_modifiers(&state.user_prefs.hotkeys.modifiers);
                                }
                                trigger_sfx(state, audio, SfxKind::Confirm);
                                ingame_toast =
                                    Some((toast, Instant::now() + Duration::from_millis(1400)));
                                prev_capture_rem = 0;
                                pause_dirty = 2;
                            }
                            CapturePollResult::TimedOut => {
                                trigger_sfx(state, audio, SfxKind::Back);
                                ingame_toast = Some((
                                    "按键捕获超时，已自动退出".to_string(),
                                    Instant::now() + Duration::from_millis(1400),
                                ));
                                prev_capture_rem = 0;
                                pause_dirty = 2;
                            }
                            CapturePollResult::Cancelled => {
                                trigger_sfx(state, audio, SfxKind::Back);
                                prev_capture_rem = 0;
                                pause_dirty = 2;
                            }
                            CapturePollResult::Idle => {}
                        }
                    } else {
                        let mut should_close = false;
                        for &action in &actions {
                            if matches!(
                                action,
                                InputAction::VolumeUp
                                    | InputAction::VolumeDown
                                    | InputAction::BrightnessUp
                                    | InputAction::BrightnessDown
                            ) {
                                continue;
                            }
                            if action == InputAction::Menu {
                                should_close = true;
                                close_pause_and_resume = true;
                                trigger_sfx(state, audio, SfxKind::Back);
                                break;
                            }
                            let out =
                                rm.handle_action(action, joy, sys_btns, now, &mut state.user_prefs);
                            if out.modified {
                                state.save_user_prefs();
                                if out.hotkeys_changed {
                                    hotkeys.set_config(state.user_prefs.hotkeys.clone());
                                    sdl.set_hotkey_modifiers(&state.user_prefs.hotkeys.modifiers);
                                }
                                trigger_sfx(state, audio, SfxKind::Toggle);
                            } else if out.closed {
                                trigger_sfx(state, audio, SfxKind::Back);
                            } else if rm.is_capturing() {
                                trigger_sfx(state, audio, SfxKind::Confirm);
                                prev_capture_rem = 5;
                            } else {
                                trigger_sfx(state, audio, SfxKind::Tick);
                            }
                            if let Some(msg) = out.toast {
                                ingame_toast =
                                    Some((msg, Instant::now() + Duration::from_millis(1400)));
                            }
                            pause_dirty = 2;
                            if out.closed {
                                should_close = true;
                                break;
                            }
                            if rm.is_capturing() {
                                break;
                            }
                        }
                        if should_close {
                            remap_menu = None;
                            pause_dirty = 2;
                        }
                    }
                } else {
                    match pause_subpage {
                        PauseSubpage::SaveGallery => {
                            for &action in &actions {
                                match action {
                                    InputAction::Back => {
                                        trigger_sfx(state, audio, SfxKind::Back);
                                        pause_subpage = PauseSubpage::None;
                                        pause_dirty = 2;
                                        break;
                                    }
                                    InputAction::Menu => {
                                        trigger_sfx(state, audio, SfxKind::Back);
                                        pause_subpage = PauseSubpage::None;
                                        close_pause_and_resume = true;
                                        break;
                                    }
                                    InputAction::Up | InputAction::Left => {
                                        session.save_slot = if session.save_slot == 0 {
                                            9
                                        } else {
                                            session.save_slot - 1
                                        };
                                        trigger_sfx(state, audio, SfxKind::Tick);
                                        pause_dirty = 2;
                                    }
                                    InputAction::Down | InputAction::Right => {
                                        session.save_slot = (session.save_slot + 1) % 10;
                                        trigger_sfx(state, audio, SfxKind::Tick);
                                        pause_dirty = 2;
                                    }
                                    InputAction::Confirm => {
                                        let slot_path = rom_save_state_path(
                                            &saves_root,
                                            &platform.id,
                                            &game.rom_path,
                                            session.save_slot,
                                        );
                                        let pre_snap = core.serialize();
                                        if let Some(ref snap) = pre_snap {
                                            if snap.len() <= MAX_UNDO_LOAD_BYTES {
                                                save_undo.pre_load_snapshot = Some(snap.clone());
                                                save_undo.pre_load_slot = Some(session.save_slot);
                                            }
                                            if rewind_active && !rewind_thread.is_disabled() {
                                                rewind_thread.push(snap.clone());
                                            }
                                        }
                                        match load_state_file(core, &slot_path, session.save_slot) {
                                            Ok(bytes) => {
                                                eprintln!(
                                                    "FluxUI libretro: loaded state{} ({bytes} bytes) <- {}",
                                                    session.save_slot,
                                                    slot_path.display()
                                                );
                                                audio.clear_game_stream();
                                                trigger_sfx(state, audio, SfxKind::Confirm);
                                                ingame_toast = Some((
                                                    format!(
                                                        "已读取即时存档 (槽位 {})",
                                                        session.save_slot
                                                    ),
                                                    Instant::now() + Duration::from_millis(1600),
                                                ));
                                                pause_subpage = PauseSubpage::None;
                                                close_pause_and_resume = true;
                                                break;
                                            }
                                            Err(err) => {
                                                trigger_sfx(state, audio, SfxKind::Back);
                                                ingame_toast = Some((
                                                    err,
                                                    Instant::now() + Duration::from_millis(1800),
                                                ));
                                                pause_dirty = 2;
                                            }
                                        }
                                    }
                                    // Physical X button: overwrite save state in selected slot
                                    InputAction::ToggleTheme => {
                                        let slot_path = rom_save_state_path(
                                            &saves_root,
                                            &platform.id,
                                            &game.rom_path,
                                            session.save_slot,
                                        );
                                        let saved_slot = session.save_slot;
                                        let had_backup = backup_before_overwrite(&slot_path);
                                        match save_state_file(core, &slot_path) {
                                            Ok(bytes) => {
                                                if had_backup {
                                                    save_undo.last_saved_slot = Some(saved_slot);
                                                    save_undo.last_saved_path = Some(slot_path.clone());
                                                }
                                                thumb_cache[(saved_slot as usize).min(9)] = None;
                                                eprintln!(
                                                    "FluxUI libretro: saved state{} ({bytes} bytes) -> {}",
                                                    saved_slot,
                                                    slot_path.display()
                                                );
                                                let msg = if state.user_prefs.auto_increment_save_slot {
                                                    session.save_slot = (saved_slot + 1) % 10;
                                                    format!(
                                                        "即时存档已保存 (槽位 {} → 下次槽位 {})",
                                                        saved_slot, session.save_slot
                                                    )
                                                } else {
                                                    format!("即时存档已保存 (槽位 {saved_slot})")
                                                };
                                                trigger_sfx(state, audio, SfxKind::Confirm);
                                                ingame_toast = Some((
                                                    msg,
                                                    Instant::now() + Duration::from_millis(1600),
                                                ));
                                            }
                                            Err(err) => {
                                                trigger_sfx(state, audio, SfxKind::Back);
                                                ingame_toast = Some((
                                                    err,
                                                    Instant::now() + Duration::from_millis(1800),
                                                ));
                                            }
                                        }
                                        pause_dirty = 2;
                                    }
                                    // Physical Y button: delete save state in selected slot
                                    InputAction::PlatformMenu => {
                                        let slot_path = rom_save_state_path(
                                            &saves_root,
                                            &platform.id,
                                            &game.rom_path,
                                            session.save_slot,
                                        );
                                        let thumb_path = rom_save_state_thumb_path(&slot_path);
                                        if slot_path.is_file() {
                                            let _ = fs::remove_file(&slot_path);
                                            let _ = fs::remove_file(&thumb_path);
                                            thumb_cache[(session.save_slot as usize).min(9)] = None;
                                            trigger_sfx(state, audio, SfxKind::Confirm);
                                            ingame_toast = Some((
                                                format!("已删除槽位 {} 存档", session.save_slot),
                                                Instant::now() + Duration::from_millis(1500),
                                            ));
                                        } else {
                                            trigger_sfx(state, audio, SfxKind::Back);
                                            ingame_toast = Some((
                                                format!("槽位 {} 为空", session.save_slot),
                                                Instant::now() + Duration::from_millis(1200),
                                            ));
                                        }
                                        pause_dirty = 2;
                                    }
                                    // L1: Undo last save overwrite (P1-3)
                                    InputAction::PrevCat => {
                                        if let (Some(u_slot), Some(u_path)) = (
                                            save_undo.last_saved_slot,
                                            save_undo.last_saved_path.clone(),
                                        ) {
                                            let undo_file = save_state_undo_path(&u_path);
                                            if undo_file.is_file()
                                                && fs::rename(&undo_file, &u_path).is_ok()
                                            {
                                                let thumb = rom_save_state_thumb_path(&u_path);
                                                let undo_thumb = save_state_undo_path(&thumb);
                                                if undo_thumb.is_file() {
                                                    let _ = fs::rename(&undo_thumb, &thumb);
                                                }
                                                thumb_cache[(u_slot as usize).min(9)] = None;
                                                save_undo.last_saved_slot = None;
                                                save_undo.last_saved_path = None;
                                                trigger_sfx(state, audio, SfxKind::Confirm);
                                                ingame_toast = Some((
                                                    format!("已撤销槽位 {u_slot} 的上次覆盖存档"),
                                                    Instant::now() + Duration::from_millis(1600),
                                                ));
                                            } else {
                                                trigger_sfx(state, audio, SfxKind::Back);
                                                ingame_toast = Some((
                                                    "暂无可撤销的存档备份".to_string(),
                                                    Instant::now() + Duration::from_millis(1400),
                                                ));
                                            }
                                        } else {
                                            trigger_sfx(state, audio, SfxKind::Back);
                                            ingame_toast = Some((
                                                "暂无可撤销的存档覆盖".to_string(),
                                                Instant::now() + Duration::from_millis(1400),
                                            ));
                                        }
                                        pause_dirty = 2;
                                    }
                                    // R1: Undo last load state (P1-3)
                                    InputAction::NextCat => {
                                        if let Some(snap) = save_undo.pre_load_snapshot.take() {
                                            let prev_slot = save_undo.pre_load_slot.take();
                                            if core.unserialize(&snap) {
                                                audio.clear_game_stream();
                                                trigger_sfx(state, audio, SfxKind::Confirm);
                                                let label = prev_slot
                                                    .map(|s| format!("已撤销槽位 {s} 读档，恢复之前画面"))
                                                    .unwrap_or_else(|| "已撤销上次读档".to_string());
                                                ingame_toast = Some((
                                                    label,
                                                    Instant::now() + Duration::from_millis(1600),
                                                ));
                                                pause_subpage = PauseSubpage::None;
                                                close_pause_and_resume = true;
                                                break;
                                            } else {
                                                trigger_sfx(state, audio, SfxKind::Back);
                                                ingame_toast = Some((
                                                    "撤销读档失败".to_string(),
                                                    Instant::now() + Duration::from_millis(1500),
                                                ));
                                            }
                                        } else {
                                            trigger_sfx(state, audio, SfxKind::Back);
                                            ingame_toast = Some((
                                                "暂无可撤销的读档记录".to_string(),
                                                Instant::now() + Duration::from_millis(1400),
                                            ));
                                        }
                                        pause_dirty = 2;
                                    }
                                    // SELECT: Toggle auto-increment save slot (P1-3)
                                    InputAction::ToggleFavorite => {
                                        state.user_prefs.auto_increment_save_slot =
                                            !state.user_prefs.auto_increment_save_slot;
                                        state.save_user_prefs();
                                        trigger_sfx(state, audio, SfxKind::Toggle);
                                        ingame_toast = Some((
                                            format!(
                                                "存档后自动递增槽位: {}",
                                                if state.user_prefs.auto_increment_save_slot {
                                                    "开启"
                                                } else {
                                                    "关闭"
                                                }
                                            ),
                                            Instant::now() + Duration::from_millis(1500),
                                        ));
                                        pause_dirty = 2;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        PauseSubpage::Cheats => {
                            for &action in &actions {
                                match action {
                                    InputAction::Back | InputAction::Menu => {
                                        if cheats_dirty {
                                            let _ = cheat_set.save_atomic(&cheat_save_path);
                                            cheats_dirty = false;
                                        }
                                        if core.supports_cheats() {
                                            if state.netplay.guardrails().cheats_disabled {
                                                core.reset_cheats();
                                            } else {
                                                core.apply_cheats(&cheat_set.entries);
                                            }
                                        }
                                        trigger_sfx(state, audio, SfxKind::Back);
                                        pause_subpage = PauseSubpage::None;
                                        if action == InputAction::Menu {
                                            close_pause_and_resume = true;
                                        }
                                        pause_dirty = 2;
                                        break;
                                    }
                                    InputAction::Up => {
                                        if !cheat_set.entries.is_empty() {
                                            trigger_sfx(state, audio, SfxKind::Tick);
                                            cheat_idx = if cheat_idx == 0 {
                                                cheat_set.entries.len() - 1
                                            } else {
                                                cheat_idx - 1
                                            };
                                            pause_dirty = 2;
                                        }
                                    }
                                    InputAction::Down => {
                                        if !cheat_set.entries.is_empty() {
                                            trigger_sfx(state, audio, SfxKind::Tick);
                                            cheat_idx = (cheat_idx + 1) % cheat_set.entries.len();
                                            pause_dirty = 2;
                                        }
                                    }
                                    InputAction::Confirm
                                    | InputAction::Left
                                    | InputAction::Right => {
                                        if let Some(entry) = cheat_set.entries.get_mut(cheat_idx) {
                                            entry.enabled = !entry.enabled;
                                            cheats_dirty = true;
                                            trigger_sfx(state, audio, SfxKind::Confirm);
                                            pause_dirty = 2;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        PauseSubpage::Netplay => {
                            let active = state.netplay.is_active();
                            let row_count = if active { 1 } else { 2 + netplay_rooms.len() };
                            if netplay_idx >= row_count {
                                netplay_idx = row_count.saturating_sub(1);
                            }
                            for &action in &actions {
                                match action {
                                    InputAction::Back => {
                                        trigger_sfx(state, audio, SfxKind::Back);
                                        pause_subpage = PauseSubpage::None;
                                        pause_dirty = 2;
                                        break;
                                    }
                                    InputAction::Menu => {
                                        trigger_sfx(state, audio, SfxKind::Back);
                                        pause_subpage = PauseSubpage::None;
                                        close_pause_and_resume = true;
                                        break;
                                    }
                                    InputAction::Up => {
                                        if row_count > 1 {
                                            netplay_idx = if netplay_idx == 0 {
                                                row_count - 1
                                            } else {
                                                netplay_idx - 1
                                            };
                                            trigger_sfx(state, audio, SfxKind::Tick);
                                            pause_dirty = 2;
                                        }
                                    }
                                    InputAction::Down => {
                                        if row_count > 1 {
                                            netplay_idx = (netplay_idx + 1) % row_count;
                                            trigger_sfx(state, audio, SfxKind::Tick);
                                            pause_dirty = 2;
                                        }
                                    }
                                    InputAction::Confirm => {
                                        if active {
                                            state.netplay.stop();
                                            netplay_idx = 0;
                                            trigger_sfx(state, audio, SfxKind::Confirm);
                                            ingame_toast = Some((
                                                "已断开联机".to_string(),
                                                Instant::now() + Duration::from_millis(1600),
                                            ));
                                        } else if netplay_idx == 0 {
                                            let cfg = HostConfig {
                                                platform_id: platform.id.clone(),
                                                game_title: game.title.clone(),
                                                core_name: platform.core.clone(),
                                                mode: NetplayMode::Lockstep,
                                                ..Default::default()
                                            };
                                            match state.netplay.start_host(cfg) {
                                                Ok(st) => {
                                                    trigger_sfx(state, audio, SfxKind::Confirm);
                                                    ingame_toast = Some((
                                                        format!(
                                                            "已创建主机房间 (端口 {})",
                                                            st.tcp_port
                                                        ),
                                                        Instant::now()
                                                            + Duration::from_millis(1800),
                                                    ));
                                                    netplay_idx = 0;
                                                }
                                                Err(err) => {
                                                    trigger_sfx(state, audio, SfxKind::Back);
                                                    ingame_toast = Some((
                                                        format!("创建房间失败: {err}"),
                                                        Instant::now()
                                                            + Duration::from_millis(2000),
                                                    ));
                                                }
                                            }
                                        } else if netplay_idx == 1 {
                                            netplay_rooms = state.netplay.list_rooms(None);
                                            trigger_sfx(state, audio, SfxKind::Tick);
                                            ingame_toast = Some((
                                                format!("发现 {} 个局域网房间", netplay_rooms.len()),
                                                Instant::now() + Duration::from_millis(1500),
                                            ));
                                        } else if let Some(room) =
                                            netplay_rooms.get(netplay_idx - 2).cloned()
                                        {
                                            let cfg = JoinConfig {
                                                host_ip: room.host_ip.clone(),
                                                tcp_port: room.beacon.tcp_port,
                                                client_id: format!("flux-{}", std::process::id()),
                                                nickname: "Player".to_string(),
                                                rom_sha256: String::new(),
                                                core_name: platform.core.clone(),
                                                requested_seat: None,
                                            };
                                            match state.netplay.join_room(cfg) {
                                                Ok(_) => {
                                                    trigger_sfx(state, audio, SfxKind::Confirm);
                                                    ingame_toast = Some((
                                                        format!(
                                                            "已加入 {} 的房间",
                                                            room.beacon.host_name
                                                        ),
                                                        Instant::now()
                                                            + Duration::from_millis(1800),
                                                    ));
                                                    netplay_idx = 0;
                                                }
                                                Err((_code, msg)) => {
                                                    trigger_sfx(state, audio, SfxKind::Back);
                                                    ingame_toast = Some((
                                                        format!("加入房间失败: {msg}"),
                                                        Instant::now()
                                                            + Duration::from_millis(2000),
                                                    ));
                                                }
                                            }
                                        }
                                        pause_dirty = 2;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        PauseSubpage::HotkeyOverview => {
                            for &action in &actions {
                                match action {
                                    InputAction::Back => {
                                        trigger_sfx(state, audio, SfxKind::Back);
                                        pause_subpage = PauseSubpage::None;
                                        pause_dirty = 2;
                                        break;
                                    }
                                    InputAction::Menu => {
                                        trigger_sfx(state, audio, SfxKind::Back);
                                        pause_subpage = PauseSubpage::None;
                                        close_pause_and_resume = true;
                                        break;
                                    }
                                    // Physical X button: jump to 16-button remap & hotkey editor
                                    InputAction::ToggleTheme => {
                                        trigger_sfx(state, audio, SfxKind::Confirm);
                                        let ctrl_key = flux_mod::UserPrefs::control_profile_key(
                                            &rom_key, tate_mode,
                                        );
                                        let has_override =
                                            state.user_prefs.game_controls.contains_key(&ctrl_key);
                                        remap_menu = Some(RemapMenuState::new(
                                            ctrl_key,
                                            has_override,
                                        ));
                                        pause_dirty = 2;
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        PauseSubpage::None => {
                            for &action in &actions {
                                match action {
                                    InputAction::Back | InputAction::Menu => {
                                        trigger_sfx(state, audio, SfxKind::Back);
                                        close_pause_and_resume = true;
                                        break;
                                    }
                                    InputAction::Home => {
                                        suspend_session(core, audio, &sram_path);
                                        return Ok(InGameExit::Suspended);
                                    }
                                    InputAction::Up => {
                                        trigger_sfx(state, audio, SfxKind::Tick);
                                        pause_idx = if pause_idx == 0 {
                                            pause_menu_count - 1
                                        } else {
                                            pause_idx - 1
                                        };
                                        pause_dirty = 2;
                                    }
                                    InputAction::Down => {
                                        trigger_sfx(state, audio, SfxKind::Tick);
                                        pause_idx = (pause_idx + 1) % pause_menu_count;
                                        pause_dirty = 2;
                                    }
                                    InputAction::Left | InputAction::Right => {
                                        let dir = if action == InputAction::Left { -1 } else { 1 };
                                        if pause_idx == 1 {
                                            let next = state.cycle_game_perf(&rom_perf_key, dir);
                                            let lbl = next
                                                .map(|p| p.label().to_string())
                                                .unwrap_or_else(|| {
                                                    state.game_perf_override_label(
                                                        platform,
                                                        &rom_perf_key,
                                                    )
                                                });
                                            ingame_toast = Some((
                                                format!("性能模式: {lbl}（恢复游戏生效）"),
                                                Instant::now() + Duration::from_millis(1400),
                                            ));
                                            trigger_sfx(state, audio, SfxKind::Toggle);
                                            pause_dirty = 2;
                                        } else if has_render_scale && pause_idx == 2 {
                                            let _ = state.cycle_game_render_scale(&rom_perf_key, dir);
                                            let eff = state
                                                .user_prefs
                                                .effective_render_scale(&platform.id, Some(&rom_perf_key));
                                            let needs_restart = core.set_render_scale(eff.multiplier());
                                            let lbl = state.game_render_scale_override_label(
                                                platform,
                                                &rom_perf_key,
                                            );
                                            let note = if needs_restart {
                                                "重开游戏生效"
                                            } else {
                                                "已实时应用"
                                            };
                                            ingame_toast = Some((
                                                format!("渲染分辨率: {lbl}（{note}）"),
                                                Instant::now() + Duration::from_millis(1600),
                                            ));
                                            trigger_sfx(state, audio, SfxKind::Toggle);
                                            pause_dirty = 2;
                                        } else if pause_idx == 2 + if has_render_scale { 1 } else { 0 } {
                                            tate_mode = !tate_mode;
                                            state.user_prefs.set_game_tate(&rom_key, tate_mode);
                                            state.save_user_prefs();
                                            core.set_extra_rotation(if tate_mode { 1 } else { 0 });
                                            ingame_toast = Some((
                                                if tate_mode {
                                                    "竖屏旋转 (TATE): 逆时针 90°（右摇杆/方向键/ABXY 已同步旋转）".to_string()
                                                } else {
                                                    "竖屏旋转 (TATE): 关闭".to_string()
                                                },
                                                Instant::now() + Duration::from_millis(1800),
                                            ));
                                            trigger_sfx(state, audio, SfxKind::Toggle);
                                            pause_dirty = 2;
                                        } else if has_multi_disc
                                            && pause_idx == 3 + if has_render_scale { 1 } else { 0 }
                                        {
                                            let count = core.disk_count();
                                            if count > 1 {
                                                let cur = core.disk_index().unwrap_or(0);
                                                let next = if dir < 0 {
                                                    if cur == 0 { count - 1 } else { cur - 1 }
                                                } else {
                                                    (cur + 1) % count
                                                };
                                                match core.swap_disk(next) {
                                                    Ok(()) => {
                                                        audio.clear_game_stream();
                                                        let lbl = core
                                                            .disk_label(next)
                                                            .unwrap_or_else(|| format!("光盘 {}", next + 1));
                                                        ingame_toast = Some((
                                                            format!("已切换光盘: {}/{count} · {lbl}", next + 1),
                                                            Instant::now() + Duration::from_millis(1800),
                                                        ));
                                                        trigger_sfx(state, audio, SfxKind::Confirm);
                                                    }
                                                    Err(err) => {
                                                        ingame_toast = Some((
                                                            err,
                                                            Instant::now() + Duration::from_millis(1800),
                                                        ));
                                                        trigger_sfx(state, audio, SfxKind::Back);
                                                    }
                                                }
                                                pause_dirty = 2;
                                            }
                                        }
                                    }
                                    InputAction::Confirm => {
                                        let scale_off = if has_render_scale { 1 } else { 0 };
                                        let disc_off = if has_multi_disc { 1 } else { 0 };
                                        match pause_idx {
                                        0 => {
                                            trigger_sfx(state, audio, SfxKind::Confirm);
                                            pause_subpage = PauseSubpage::SaveGallery;
                                            pause_dirty = 2;
                                        }
                                        1 => {
                                            let next = state.cycle_game_perf(&rom_perf_key, 1);
                                            let lbl = next
                                                .map(|p| p.label().to_string())
                                                .unwrap_or_else(|| {
                                                    state.game_perf_override_label(
                                                        platform,
                                                        &rom_perf_key,
                                                    )
                                                });
                                            ingame_toast = Some((
                                                format!("性能模式: {lbl}（恢复游戏生效）"),
                                                Instant::now() + Duration::from_millis(1400),
                                            ));
                                            trigger_sfx(state, audio, SfxKind::Toggle);
                                            pause_dirty = 2;
                                        }
                                        2 if has_render_scale => {
                                            let _ = state.cycle_game_render_scale(&rom_perf_key, 1);
                                            let eff = state
                                                .user_prefs
                                                .effective_render_scale(&platform.id, Some(&rom_perf_key));
                                            let needs_restart = core.set_render_scale(eff.multiplier());
                                            let lbl = state.game_render_scale_override_label(
                                                platform,
                                                &rom_perf_key,
                                            );
                                            let note = if needs_restart {
                                                "重开游戏生效"
                                            } else {
                                                "已实时应用"
                                            };
                                            ingame_toast = Some((
                                                format!("渲染分辨率: {lbl}（{note}）"),
                                                Instant::now() + Duration::from_millis(1600),
                                            ));
                                            trigger_sfx(state, audio, SfxKind::Toggle);
                                            pause_dirty = 2;
                                        }
                                        x if x == 2 + scale_off => {
                                            tate_mode = !tate_mode;
                                            state.user_prefs.set_game_tate(&rom_key, tate_mode);
                                            state.save_user_prefs();
                                            core.set_extra_rotation(if tate_mode { 1 } else { 0 });
                                            ingame_toast = Some((
                                                if tate_mode {
                                                    "竖屏旋转 (TATE): 逆时针 90°（右摇杆/方向键/ABXY 已同步旋转）".to_string()
                                                } else {
                                                    "竖屏旋转 (TATE): 关闭".to_string()
                                                },
                                                Instant::now() + Duration::from_millis(1800),
                                            ));
                                            trigger_sfx(state, audio, SfxKind::Toggle);
                                            pause_dirty = 2;
                                        }
                                        x if has_multi_disc && x == 3 + scale_off => {
                                            let count = core.disk_count();
                                            if count > 1 {
                                                let cur = core.disk_index().unwrap_or(0);
                                                let next = (cur + 1) % count;
                                                match core.swap_disk(next) {
                                                    Ok(()) => {
                                                        audio.clear_game_stream();
                                                        let lbl = core
                                                            .disk_label(next)
                                                            .unwrap_or_else(|| format!("光盘 {}", next + 1));
                                                        ingame_toast = Some((
                                                            format!("已切换光盘: {}/{count} · {lbl}", next + 1),
                                                            Instant::now() + Duration::from_millis(1800),
                                                        ));
                                                        trigger_sfx(state, audio, SfxKind::Confirm);
                                                    }
                                                    Err(err) => {
                                                        ingame_toast = Some((
                                                            err,
                                                            Instant::now() + Duration::from_millis(1800),
                                                        ));
                                                        trigger_sfx(state, audio, SfxKind::Back);
                                                    }
                                                }
                                                pause_dirty = 2;
                                            }
                                        }
                                        x if x == 3 + scale_off + disc_off => {
                                            if cheat_set.entries.is_empty() {
                                                trigger_sfx(state, audio, SfxKind::Back);
                                                ingame_toast = Some((
                                                    "未找到对应 .cht 金手指文件".to_string(),
                                                    Instant::now() + Duration::from_millis(1600),
                                                ));
                                            } else {
                                                trigger_sfx(state, audio, SfxKind::Confirm);
                                                pause_subpage = PauseSubpage::Cheats;
                                                cheat_idx =
                                                    cheat_idx.min(cheat_set.entries.len() - 1);
                                            }
                                            pause_dirty = 2;
                                        }
                                        x if x == 4 + scale_off + disc_off => {
                                            if let Some(first_guide) = guide_files.first() {
                                                match GuideReaderState::open(first_guide) {
                                                    Ok(reader) => {
                                                        trigger_sfx(state, audio, SfxKind::Confirm);
                                                        guide_reader = Some(reader);
                                                    }
                                                    Err(err) => {
                                                        trigger_sfx(state, audio, SfxKind::Back);
                                                        ingame_toast = Some((
                                                            err,
                                                            Instant::now()
                                                                + Duration::from_millis(2000),
                                                        ));
                                                    }
                                                }
                                            } else {
                                                trigger_sfx(state, audio, SfxKind::Back);
                                                ingame_toast = Some((
                                                    format!(
                                                        "未找到攻略 · 请放入 Guides/{}/<游戏名>.txt|.epub",
                                                        platform.id
                                                    ),
                                                    Instant::now() + Duration::from_millis(2200),
                                                ));
                                            }
                                            pause_dirty = 2;
                                        }
                                        x if x == 5 + scale_off + disc_off => {
                                            trigger_sfx(state, audio, SfxKind::Confirm);
                                            netplay_rooms = state.netplay.list_rooms(None);
                                            netplay_idx = 0;
                                            pause_subpage = PauseSubpage::Netplay;
                                            pause_dirty = 2;
                                        }
                                        x if x == 6 + scale_off + disc_off => {
                                            trigger_sfx(state, audio, SfxKind::Confirm);
                                            pause_subpage = PauseSubpage::HotkeyOverview;
                                            pause_dirty = 2;
                                        }
                                        x if x == 7 + scale_off + disc_off => {
                                            trigger_sfx(state, audio, SfxKind::Confirm);
                                            if !state.netplay.guardrails().guest_sram_write_blocked
                                            {
                                                let _ = core.save_sram(&sram_path);
                                            }
                                            core.reset();
                                            audio.clear_game_stream();
                                            ingame_toast = Some((
                                                "游戏已重新开始".to_string(),
                                                Instant::now() + Duration::from_millis(1600),
                                            ));
                                            close_pause_and_resume = true;
                                            break;
                                        }
                                        x if x == 8 + scale_off + disc_off => {
                                            trigger_sfx(state, audio, SfxKind::Confirm);
                                            if state
                                                .user_prefs
                                                .effective_auto_save_state(&platform.id)
                                            {
                                                auto_save_resume_state_on_exit(
                                                    core,
                                                    state,
                                                    &resume_state_path,
                                                    &sram_path,
                                                    &saves_root,
                                                    &platform.id,
                                                    &game.rom_path,
                                                );
                                            }
                                            persist_sram_and_finish(core, audio, state, &sram_path);
                                            return Ok(InGameExit::Exited);
                                        }
                                        _ => {}
                                    }},
                                    _ => {}
                                }
                            }
                        }
                    }
                }

                if close_pause_and_resume {
                    paused = false;
                    pause_subpage = PauseSubpage::None;
                    prev_pause_sub_key = 0;
                    pause_popup_anim.clear();
                    resume_mask = true;
                    hotkeys.reset_with_held(joy, sys_btns);
                    let resume_ctx = if session.fast_forward {
                        super::hwctrl::PerfContext::FastForward
                    } else {
                        super::hwctrl::PerfContext::InGame
                    };
                    super::hwctrl::apply_perf_profile_for_game_with_hint(
                        state.user_prefs.perf_profile,
                        state.user_prefs.platform_perf_override(&platform.id),
                        state.user_prefs.game_perf_override(&rom_perf_key),
                        platform_perf_hint,
                        &platform.id,
                        resume_ctx,
                    );
                    next_frame = Instant::now();
                    continue;
                }

                let cur_pause_sub_key: u8 = if guide_reader.is_some() {
                    7
                } else if remap_menu.is_some() {
                    6
                } else {
                    match pause_subpage {
                        PauseSubpage::None => 1,
                        PauseSubpage::SaveGallery => 2,
                        PauseSubpage::Cheats => 3,
                        PauseSubpage::Netplay => 4,
                        PauseSubpage::HotkeyOverview => 5,
                    }
                };
                if cur_pause_sub_key != prev_pause_sub_key {
                    prev_pause_sub_key = cur_pause_sub_key;
                    pause_popup_anim.trigger(now);
                    pause_dirty = pause_dirty.max(2);
                }
                let (pop_a, pop_dy, pop_anim) =
                    pause_popup_anim.sample(now, osd_speed, true);
                if pop_anim {
                    pause_dirty = pause_dirty.max(2);
                }

                if paused && pause_dirty > 0 {
                    let since_last = last_flip_start.elapsed();
                    if since_last < Duration::from_micros(MIN_KMSDRM_FRAME_US) {
                        std::thread::sleep(Duration::from_micros(MIN_KMSDRM_FRAME_US) - since_last);
                    }
                    let theme = state.effective_theme();
                    let accent = parse_hex_color(&state.resolved_accent_hex(), 0xFF38_BDF8);
                    let active_filter = state.user_prefs.effective_video_filter(&platform.id);
                    if is_hw_render {
                        canvas.pixels.fill(0);
                    } else {
                        core.blit_to_canvas_filtered(
                            &mut canvas.pixels,
                            SCREEN_W,
                            SCREEN_H,
                            session.aspect_mode,
                            active_filter,
                        );
                        if state.user_prefs.bezel_enabled && session.aspect_mode != AspectMode::Full
                        {
                            if let Some(bez) = &bezel_pixels {
                                blend_bezel_overlay(&mut canvas.pixels, bez);
                            }
                        }
                    }
                    let is_light = theme.variant == ThemeVariant::Light;
                    let base_modal_scrim = if guide_reader.is_some() {
                        if is_light { 0xD4F0_ECE4 } else { 0xDC07_090E }
                    } else if remap_menu.is_some() {
                        if is_light { 0xB8F0_ECE4 } else { 0xC407_090E }
                    } else if pause_subpage == PauseSubpage::None {
                        if is_light { 0xA6F0_ECE4 } else { 0xA607_090E }
                    } else {
                        if is_light { 0xB8F0_ECE4 } else { 0xBC07_090E }
                    };
                    let modal_scrim = with_alpha(
                        base_modal_scrim,
                        (((base_modal_scrim >> 24) & 0xFF) as f32 * pop_a).round() as u8,
                    );
                    if pop_dy != 0 || pop_a < 0.999 {
                        canvas.set_draw_transform(pop_dy, pop_a);
                    }
                    if let Some(ref mut reader) = guide_reader {
                        render_guide_reader(canvas, &theme, reader, accent);
                    } else if let Some(ref rm) = remap_menu {
                        render_remap_submenu(
                            canvas,
                            &theme,
                            &game.title,
                            rm,
                            &state.user_prefs,
                            now,
                            accent,
                        );
                    } else {
                        match pause_subpage {
                            PauseSubpage::SaveGallery => {
                                let preview = load_slot_preview(
                                    &state_path,
                                    session.save_slot,
                                    &mut thumb_cache,
                                );
                                let mut slot_exists = [false; 10];
                                for (i, exists) in slot_exists.iter_mut().enumerate() {
                                    let sp = rom_save_state_path(
                                        &saves_root,
                                        &platform.id,
                                        &game.rom_path,
                                        i as u8,
                                    );
                                    *exists = sp.is_file();
                                }
                                render_save_gallery(
                                    canvas,
                                    &theme,
                                    &game.title,
                                    session.save_slot,
                                    &slot_exists,
                                    &preview,
                                    state.user_prefs.auto_increment_save_slot,
                                    accent,
                                );
                            }
                            PauseSubpage::Cheats => {
                                render_cheat_submenu(
                                    canvas,
                                    &theme,
                                    &game.title,
                                    &cheat_set,
                                    cheat_idx,
                                    core.supports_cheats(),
                                    accent,
                                );
                            }
                            PauseSubpage::Netplay => {
                                let np_status = state.netplay.status();
                                render_netplay_submenu(
                                    canvas,
                                    &theme,
                                    &game.title,
                                    &np_status,
                                    &netplay_rooms,
                                    netplay_idx,
                                    accent,
                                );
                            }
                            PauseSubpage::HotkeyOverview => {
                                render_hotkey_overview_submenu(
                                    canvas,
                                    &theme,
                                    &state.user_prefs.hotkeys,
                                    accent,
                                );
                            }
                            PauseSubpage::None => {
                                let np_status = state.netplay.status();
                                let perf_label =
                                    state.game_perf_override_label(platform, &rom_perf_key);
                                let scale_label = if has_render_scale {
                                    Some(state.game_render_scale_override_label(
                                        platform,
                                        &rom_perf_key,
                                    ))
                                } else {
                                    None
                                };
                                let disc_info = if has_multi_disc {
                                    let count = core.disk_count();
                                    let cur = core.disk_index().unwrap_or(0);
                                    let lbl = core
                                        .disk_label(cur)
                                        .unwrap_or_else(|| format!("光盘 {}", cur + 1));
                                    Some((cur + 1, count, lbl))
                                } else {
                                    None
                                };
                                render_pause_menu(
                                    canvas,
                                    &theme,
                                    &game.title,
                                    pause_idx,
                                    session.save_slot,
                                    &perf_label,
                                    scale_label.as_deref(),
                                    tate_mode,
                                    disc_info.as_ref().map(|(c, n, l)| (*c, *n, l.as_str())),
                                    cheat_set.entries.len(),
                                    guide_files.len(),
                                    &np_status,
                                    accent,
                                );
                            }
                        }
                    }
                    canvas.reset_draw_transform();
                    if let Some((msg, _)) = &ingame_toast {
                        render_ingame_toast(canvas, &theme, msg, accent);
                    }
                    render_ingame_osd_pills(canvas, &theme, state, accent, now);
                    last_flip_start = Instant::now();
                    if let Some(ref presenter) = async_presenter {
                        presenter.present_canvas_sync(
                            &canvas.pixels,
                            state.display_color_uniforms(None),
                        )?;
                    } else {
                        replace_exact_scrim_with_alpha(&mut canvas.pixels, modal_scrim);
                        if let Some(ref mut hp) = hw_presenter {
                            hp.upload_overlay(
                                canvas.pixels.clone(),
                                SCREEN_W as i32,
                                SCREEN_H as i32,
                            );
                            if let Some(hw) = core.hw_render_frame() {
                                let _ = hp.submit_frame(
                                    hw,
                                    core.aspect_ratio(),
                                    session.aspect_mode,
                                    active_filter,
                                    state.user_prefs.bezel_enabled,
                                    true,
                                    state.display_color_uniforms(Some(&platform.id)),
                                );
                            }
                        } else {
                            sdl.upload_overlay(&canvas.pixels, SCREEN_W as i32, SCREEN_H as i32)?;
                            if let Some(hw) = core.hw_render_frame() {
                                sdl.present_hw_game_frame(
                                    hw,
                                    core.aspect_ratio(),
                                    session.aspect_mode,
                                    active_filter,
                                    state.user_prefs.bezel_enabled,
                                    true,
                                    state.display_color_uniforms(Some(&platform.id)),
                                )?;
                            } else {
                                sdl.present(&canvas.pixels)?;
                            }
                        }
                        overlay_dirty = true;
                    }
                    pause_dirty -= 1;
                } else if paused {
                    sdl.delay(16);
                }
                continue;
            }

            // Unconditional emergency exit (SELECT + START) so core error screens never trap the user.
            if !resume_mask && joy.select && joy.start {
                trigger_sfx(state, audio, SfxKind::Confirm);
                persist_sram_and_finish(core, audio, state, &sram_path);
                return Ok(InGameExit::Exited);
            }

            // Data-driven hotkey evaluation (always evaluated on raw physical buttons so remapping never locks out hotkeys)
            let hk = hotkeys.update(joy, sys_btns, now);
            let mut shader_panel_toggled = false;
            for cmd in hk.commands {
                match cmd {
                    HotkeyCommand::PauseMenu => {
                        paused = true;
                        pause_subpage = PauseSubpage::None;
                        audio.clear_game_stream();
                        super::hwctrl::apply_perf_profile_for_game_with_hint(
                            state.user_prefs.perf_profile,
                            state.user_prefs.platform_perf_override(&platform.id),
                            state.user_prefs.game_perf_override(&rom_perf_key),
                            platform_perf_hint,
                            &platform.id,
                            super::hwctrl::PerfContext::Paused,
                        );
                        trigger_sfx(state, audio, SfxKind::Toggle);
                        pause_idx = 0;
                        pause_dirty = 2;
                    }
                    HotkeyCommand::ExitGame => {
                        trigger_sfx(state, audio, SfxKind::Confirm);
                        if state.user_prefs.effective_auto_save_state(&platform.id) {
                            auto_save_resume_state_on_exit(
                                core,
                                state,
                                &resume_state_path,
                                &sram_path,
                                &saves_root,
                                &platform.id,
                                &game.rom_path,
                            );
                        }
                        persist_sram_and_finish(core, audio, state, &sram_path);
                        return Ok(InGameExit::Exited);
                    }
                    HotkeyCommand::SuspendHome => {
                        trigger_sfx(state, audio, SfxKind::Toggle);
                        suspend_session(core, audio, &sram_path);
                        return Ok(InGameExit::Suspended);
                    }
                    HotkeyCommand::QuickSave => {
                        let saved_slot = session.save_slot;
                        let st_path = rom_save_state_path(
                            &saves_root,
                            &platform.id,
                            &game.rom_path,
                            saved_slot,
                        );
                        let had_backup = backup_before_overwrite(&st_path);
                        match save_state_file(core, &st_path) {
                            Ok(bytes) => {
                                if had_backup {
                                    save_undo.last_saved_slot = Some(saved_slot);
                                    save_undo.last_saved_path = Some(st_path.clone());
                                }
                                thumb_cache[(saved_slot as usize).min(9)] = None;
                                eprintln!(
                                    "FluxUI libretro: quick-saved state{} ({bytes} bytes) -> {}",
                                    saved_slot,
                                    st_path.display()
                                );
                                let msg = if state.user_prefs.auto_increment_save_slot {
                                    session.save_slot = (saved_slot + 1) % 10;
                                    format!(
                                        "即时存档已保存 (槽位 {} → 下次槽位 {})",
                                        saved_slot, session.save_slot
                                    )
                                } else {
                                    format!("即时存档已保存 (槽位 {saved_slot})")
                                };
                                ingame_toast = Some((
                                    msg,
                                    Instant::now() + Duration::from_millis(1600),
                                ));
                            }
                            Err(err) => {
                                ingame_toast =
                                    Some((err, Instant::now() + Duration::from_millis(1800)));
                            }
                        }
                    }
                    HotkeyCommand::QuickLoad => {
                        let pre_snap = core.serialize();
                        if let Some(ref snap) = pre_snap {
                            if snap.len() <= MAX_UNDO_LOAD_BYTES {
                                save_undo.pre_load_snapshot = Some(snap.clone());
                                save_undo.pre_load_slot = Some(session.save_slot);
                            }
                            if rewind_active && !rewind_thread.is_disabled() {
                                rewind_thread.push(snap.clone());
                            }
                        }
                        let st_path = rom_save_state_path(
                            &saves_root,
                            &platform.id,
                            &game.rom_path,
                            session.save_slot,
                        );
                        match load_state_file(core, &st_path, session.save_slot) {
                            Ok(bytes) => {
                                eprintln!(
                                    "FluxUI libretro: quick-loaded state{} ({bytes} bytes) <- {}",
                                    session.save_slot,
                                    st_path.display()
                                );
                                audio.clear_game_stream();
                                ingame_toast = Some((
                                    format!("已读取即时存档 (槽位 {})", session.save_slot),
                                    Instant::now() + Duration::from_millis(1600),
                                ));
                            }
                            Err(err) => {
                                ingame_toast =
                                    Some((err, Instant::now() + Duration::from_millis(1800)));
                            }
                        }
                    }
                    HotkeyCommand::SlotPrev => {
                        session.save_slot = if session.save_slot == 0 {
                            9
                        } else {
                            session.save_slot - 1
                        };
                        ingame_toast = Some((
                            format!("存档槽位: {}", session.save_slot),
                            Instant::now() + Duration::from_millis(1200),
                        ));
                    }
                    HotkeyCommand::SlotNext => {
                        session.save_slot = (session.save_slot + 1) % 10;
                        ingame_toast = Some((
                            format!("存档槽位: {}", session.save_slot),
                            Instant::now() + Duration::from_millis(1200),
                        ));
                    }
                    HotkeyCommand::AspectCycle => {
                        session.aspect_mode = session.aspect_mode.cycle(1);
                        state.user_prefs.platform_aspect.insert(
                            platform.id.clone(),
                            session.aspect_mode.as_str().to_string(),
                        );
                        state.save_user_prefs();
                        platform_bezel_files = discover_platform_bezels_for_aspect(
                            &bezels_dir,
                            &platform.id,
                            session.aspect_mode,
                        );
                        if state.user_prefs.bezel_enabled {
                            let cur_pref =
                                state.user_prefs.effective_platform_bezel(&platform.id);
                            bezel_pixels = load_bezel_for_game(
                                &bezels_dir,
                                mod_root_owned.as_deref(),
                                &platform.id,
                                &game.rom_path,
                                cur_pref,
                                session.aspect_mode,
                            );
                            if let Some(bez) = &bezel_pixels {
                                if let Some(ref presenter) = async_presenter {
                                    presenter.upload_bezel(
                                        bez.clone(),
                                        SCREEN_W as i32,
                                        SCREEN_H as i32,
                                    );
                                } else if let Some(ref hp) = hw_presenter {
                                    hp.upload_bezel(
                                        bez.clone(),
                                        SCREEN_W as i32,
                                        SCREEN_H as i32,
                                    );
                                } else {
                                    let _ = sdl.upload_bezel(
                                        bez,
                                        SCREEN_W as i32,
                                        SCREEN_H as i32,
                                    );
                                }
                            } else if let Some(ref presenter) = async_presenter {
                                presenter.clear_bezel();
                            } else if let Some(ref hp) = hw_presenter {
                                hp.clear_bezel();
                            } else {
                                sdl.clear_bezel();
                            }
                        }
                        ingame_toast = Some((
                            format!("画面比例: {}", session.aspect_mode.label()),
                            Instant::now() + Duration::from_millis(1200),
                        ));
                    }
                    HotkeyCommand::FastForward => {
                        session.fast_forward = !session.fast_forward;
                        let ff_speed = state.user_prefs.effective_fast_forward_speed();
                        let label = if session.fast_forward {
                            format!("{ff_speed}× 锁定快进: 开启")
                        } else {
                            format!("{ff_speed}× 锁定快进: 关闭")
                        };
                        ingame_toast = Some((label, Instant::now() + Duration::from_millis(1200)));
                    }
                    HotkeyCommand::OpenGuide => {
                        if let Some(first_guide) = guide_files.first() {
                            match GuideReaderState::open(first_guide) {
                                Ok(reader) => {
                                    paused = true;
                                    pause_subpage = PauseSubpage::None;
                                    audio.clear_game_stream();
                                    trigger_sfx(state, audio, SfxKind::Confirm);
                                    guide_reader = Some(reader);
                                    pause_dirty = 2;
                                }
                                Err(err) => {
                                    ingame_toast =
                                        Some((err, Instant::now() + Duration::from_millis(1800)));
                                }
                            }
                        } else {
                            ingame_toast = Some((
                                format!("未找到攻略 · 请放入 Guides/{}/", platform.id),
                                Instant::now() + Duration::from_millis(1800),
                            ));
                        }
                    }
                    HotkeyCommand::ToggleFps => {
                        state.user_prefs.show_fps = !state.user_prefs.show_fps;
                        state.save_user_prefs();
                        let msg = if state.user_prefs.show_fps {
                            "FPS 显示: 开启"
                        } else {
                            "FPS 显示: 关闭"
                        };
                        ingame_toast =
                            Some((msg.to_string(), Instant::now() + Duration::from_millis(1100)));
                    }
                    HotkeyCommand::ShaderPanel => {
                        shader_panel.open = !shader_panel.open;
                        shader_panel_toggled = true;
                        shader_panel_wait_release = shader_panel.open;
                        if shader_panel.open {
                            shader_panel_anim.trigger(now);
                        } else {
                            shader_panel_anim.clear();
                        }
                        overlay_dirty = true;
                        if !shader_panel.open {
                            resume_mask = true;
                        }
                        trigger_sfx(
                            state,
                            audio,
                            if shader_panel.open {
                                SfxKind::Confirm
                            } else {
                                SfxKind::Back
                            },
                        );
                    }
                    HotkeyCommand::Screenshot => {
                        if core.is_hw_render() {
                            eprintln!("FluxUI screenshot skipped: hw_render core");
                            ingame_toast = Some((
                                "硬件渲染核心暂不支持直接截帧".to_string(),
                                Instant::now() + Duration::from_millis(1600),
                            ));
                        } else {
                            let (fw, fh) = core.frame_size();
                            let stem = game
                                .rom_path
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .filter(|s| !s.is_empty())
                                .unwrap_or("game");
                            let ts = flux_core::now_unix_secs();
                            let filename = format!("{stem}_{ts}.png");
                            let shot_path = screenshots_root_dir()
                                .join(&platform.id)
                                .join(&filename);
                            match save_frame_full_png(core.frame_pixels(), fw, fh, &shot_path) {
                                Ok(()) => {
                                    eprintln!(
                                        "FluxUI screenshot saved: {} ({fw}x{fh})",
                                        shot_path.display()
                                    );
                                    trigger_sfx(state, audio, SfxKind::Confirm);
                                    ingame_toast = Some((
                                        format!("已保存截图: {filename}"),
                                        Instant::now() + Duration::from_millis(1600),
                                    ));
                                }
                                Err(err) => {
                                    eprintln!("FluxUI screenshot failed: {err}");
                                    ingame_toast = Some((
                                        "截图保存失败".to_string(),
                                        Instant::now() + Duration::from_millis(1500),
                                    ));
                                }
                            }
                        }
                    }
                    HotkeyCommand::Rewind => {}
                }
            }
            if paused {
                shader_panel.open = false;
                shader_panel_wait_release = false;
                reset_blend = true;
                continue;
            }

            // Non-pausing live Display Preview panel (game keeps running at 60 FPS behind it)
            let panel_peek_hidden = shader_panel.open && joy.x;
            if shader_panel.open && !shader_panel_toggled {
                if shader_panel_wait_release {
                    if !joy.a && !joy.b {
                        shader_panel_wait_release = false;
                    }
                } else if !panel_peek_hidden {
                    let total = panel_items.len().max(1);
                    for &action in &actions {
                        match action {
                            InputAction::Up => {
                                shader_panel.row = if shader_panel.row == 0 {
                                    total - 1
                                } else {
                                    shader_panel.row - 1
                                };
                                shader_panel.ensure_visible(total);
                                overlay_dirty = true;
                                trigger_sfx(state, audio, SfxKind::Tick);
                            }
                            InputAction::Down => {
                                shader_panel.row = (shader_panel.row + 1) % total;
                                shader_panel.ensure_visible(total);
                                overlay_dirty = true;
                                trigger_sfx(state, audio, SfxKind::Tick);
                            }
                            InputAction::PrevCat => {
                                shader_panel.row = shader_panel.row.saturating_sub(3);
                                shader_panel.ensure_visible(total);
                                overlay_dirty = true;
                                trigger_sfx(state, audio, SfxKind::Tick);
                            }
                            InputAction::NextCat => {
                                shader_panel.row = (shader_panel.row + 3).min(total - 1);
                                shader_panel.ensure_visible(total);
                                overlay_dirty = true;
                                trigger_sfx(state, audio, SfxKind::Tick);
                            }
                            InputAction::Left | InputAction::Right => {
                                let dir: i8 = if action == InputAction::Left { -1 } else { 1 };
                                if let Some(&item) = panel_items.get(shader_panel.row) {
                                    match item {
                                        DisplayPanelItem::ShaderFilter => {
                                            let next = state
                                                .user_prefs
                                                .effective_video_filter(&platform.id)
                                                .cycle(dir);
                                            state
                                                .user_prefs
                                                .platform_filters
                                                .insert(platform.id.clone(), next);
                                            state.save_user_prefs();
                                        }
                                        DisplayPanelItem::FrameBlend => {
                                            let next = state
                                                .user_prefs
                                                .effective_frame_blend(&platform.id)
                                                .cycle(dir);
                                            state
                                                .user_prefs
                                                .platform_frame_blends
                                                .insert(platform.id.clone(), next);
                                            state.save_user_prefs();
                                            reset_blend = true;
                                        }
                                        DisplayPanelItem::AspectRatio => {
                                            session.aspect_mode = session.aspect_mode.cycle(dir);
                                            state.user_prefs.platform_aspect.insert(
                                                platform.id.clone(),
                                                session.aspect_mode.as_str().to_string(),
                                            );
                                            state.save_user_prefs();
                                            platform_bezel_files =
                                                discover_platform_bezels_for_aspect(
                                                    &bezels_dir,
                                                    &platform.id,
                                                    session.aspect_mode,
                                                );
                                            if state.user_prefs.bezel_enabled {
                                                let cur_pref = state
                                                    .user_prefs
                                                    .effective_platform_bezel(&platform.id);
                                                bezel_pixels = load_bezel_for_game(
                                                    &bezels_dir,
                                                    mod_root_owned.as_deref(),
                                                    &platform.id,
                                                    &game.rom_path,
                                                    cur_pref,
                                                    session.aspect_mode,
                                                );
                                                if let Some(bez) = &bezel_pixels {
                                                    if let Some(ref presenter) = async_presenter {
                                                        presenter.upload_bezel(
                                                            bez.clone(),
                                                            SCREEN_W as i32,
                                                            SCREEN_H as i32,
                                                        );
                                                    } else if let Some(ref hp) = hw_presenter {
                                                        hp.upload_bezel(
                                                            bez.clone(),
                                                            SCREEN_W as i32,
                                                            SCREEN_H as i32,
                                                        );
                                                    } else {
                                                        let _ = sdl.upload_bezel(
                                                            bez,
                                                            SCREEN_W as i32,
                                                            SCREEN_H as i32,
                                                        );
                                                    }
                                                } else if let Some(ref presenter) = async_presenter
                                                {
                                                    presenter.clear_bezel();
                                                } else if let Some(ref hp) = hw_presenter {
                                                    hp.clear_bezel();
                                                } else {
                                                    sdl.clear_bezel();
                                                }
                                            }
                                        }
                                        DisplayPanelItem::TateRotate => {
                                            tate_mode = !tate_mode;
                                            state.user_prefs.set_game_tate(&rom_key, tate_mode);
                                            state.save_user_prefs();
                                            core.set_extra_rotation(if tate_mode { 1 } else { 0 });
                                            reset_blend = true;
                                            ingame_toast = Some((
                                                if tate_mode {
                                                    "竖屏旋转 (TATE): 逆时针 90°（右摇杆/方向键/ABXY 已同步旋转）".to_string()
                                                } else {
                                                    "竖屏旋转 (TATE): 关闭".to_string()
                                                },
                                                Instant::now() + Duration::from_millis(1600),
                                            ));
                                        }
                                        DisplayPanelItem::Bezel => {
                                            let mut opts: Vec<Option<String>> =
                                                vec![Some("off".to_string()), None];
                                            for f in &platform_bezel_files {
                                                opts.push(Some(f.clone()));
                                            }
                                            let cur_is_off = !state.user_prefs.bezel_enabled
                                                || state
                                                    .user_prefs
                                                    .effective_platform_bezel(&platform.id)
                                                    .is_some_and(|p| p.eq_ignore_ascii_case("off"));
                                            let cur_idx = if cur_is_off {
                                                0
                                            } else {
                                                let cur_pref = state
                                                    .user_prefs
                                                    .effective_platform_bezel(&platform.id);
                                                opts.iter()
                                                    .position(|o| o.as_deref() == cur_pref)
                                                    .unwrap_or(1)
                                            };
                                            let next_idx = if dir < 0 {
                                                if cur_idx == 0 {
                                                    opts.len() - 1
                                                } else {
                                                    cur_idx - 1
                                                }
                                            } else {
                                                (cur_idx + 1) % opts.len()
                                            };
                                            match &opts[next_idx] {
                                                Some(v) if v.eq_ignore_ascii_case("off") => {
                                                    state.user_prefs.platform_bezels.insert(
                                                        platform.id.clone(),
                                                        "off".to_string(),
                                                    );
                                                    bezel_pixels = None;
                                                    if let Some(ref presenter) = async_presenter {
                                                        presenter.clear_bezel();
                                                    } else if let Some(ref hp) = hw_presenter {
                                                        hp.clear_bezel();
                                                    } else {
                                                        sdl.clear_bezel();
                                                    }
                                                }
                                                other => {
                                                    state.user_prefs.bezel_enabled = true;
                                                    match other {
                                                        None => {
                                                            state
                                                                .user_prefs
                                                                .platform_bezels
                                                                .remove(&platform.id);
                                                        }
                                                        Some(fname) => {
                                                            state.user_prefs.platform_bezels.insert(
                                                                platform.id.clone(),
                                                                fname.clone(),
                                                            );
                                                        }
                                                    }
                                                    let new_pref = state
                                                        .user_prefs
                                                        .effective_platform_bezel(&platform.id);
                                                    bezel_pixels = load_bezel_for_game(
                                                        &bezels_dir,
                                                        mod_root_owned.as_deref(),
                                                        &platform.id,
                                                        &game.rom_path,
                                                        new_pref,
                                                        session.aspect_mode,
                                                    );
                                                    if let Some(bez) = &bezel_pixels {
                                                        if let Some(ref presenter) = async_presenter
                                                        {
                                                            presenter.upload_bezel(
                                                                bez.clone(),
                                                                SCREEN_W as i32,
                                                                SCREEN_H as i32,
                                                            );
                                                        } else if let Some(ref hp) = hw_presenter {
                                                            hp.upload_bezel(
                                                                bez.clone(),
                                                                SCREEN_W as i32,
                                                                SCREEN_H as i32,
                                                            );
                                                        } else {
                                                            let _ = sdl.upload_bezel(
                                                                bez,
                                                                SCREEN_W as i32,
                                                                SCREEN_H as i32,
                                                            );
                                                        }
                                                    } else if let Some(ref presenter) =
                                                        async_presenter
                                                    {
                                                        presenter.clear_bezel();
                                                    } else if let Some(ref hp) = hw_presenter {
                                                        hp.clear_bezel();
                                                    } else {
                                                        sdl.clear_bezel();
                                                    }
                                                }
                                            }
                                            state.save_user_prefs();
                                        }
                                        DisplayPanelItem::DynamicBezel => {
                                            state.user_prefs.reflective_bezel =
                                                !state.user_prefs.reflective_bezel;
                                            state.save_user_prefs();
                                        }
                                        DisplayPanelItem::HandheldColor => {
                                            state.cycle_handheld_color(dir);
                                        }
                                        DisplayPanelItem::GbPalette => {
                                            state.cycle_gb_palette(dir);
                                        }
                                        DisplayPanelItem::BlueLight => {
                                            state.cycle_blue_light(dir);
                                            sdl.set_display_color(state.display_color_uniforms(None));
                                        }
                                    }
                                    overlay_dirty = true;
                                    trigger_sfx(state, audio, SfxKind::Toggle);
                                }
                            }
                            InputAction::Back => {
                                shader_panel.open = false;
                                shader_panel_wait_release = false;
                                overlay_dirty = true;
                                resume_mask = true;
                                trigger_sfx(state, audio, SfxKind::Back);
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }

            // Prepare masked joypad state for the core, then apply 16-button remap & Turbo
            let mut core_joy = if shader_panel.open {
                flux_libretro::JoypadState::default()
            } else {
                hk.masked_joy
            };
            if resume_mask {
                if !joy.a
                    && !joy.b
                    && !joy.x
                    && !joy.select
                    && !joy.start
                    && !sys_btns.back
                    && !sys_btns.home
                {
                    resume_mask = false;
                } else {
                    core_joy.a = false;
                    core_joy.b = false;
                    core_joy.x = false;
                    core_joy.select = false;
                    core_joy.start = false;
                }
            }
            control_frame_counter = control_frame_counter.wrapping_add(1);
            if session.fast_resume_active && control_frame_counter >= 180 {
                flux_core::clear_attempting(&flux_core::default_fast_resume_dir());
                session.fast_resume_active = false;
                eprintln!(
                    "FluxUI fast-resume: game ran 180 frames stably; cleared attempting fuse"
                );
            }
            let ctrl_key = flux_mod::UserPrefs::control_profile_key(&rom_key, tate_mode);
            let active_ctrl = state.user_prefs.effective_control_profile(&ctrl_key);
            let base_joy = if tate_mode {
                rotate_joypad_ccw90(core_joy)
            } else {
                core_joy
            };
            core_joy = apply_controls(base_joy, active_ctrl, control_frame_counter, fps);

            if rewind_active && rewind_thread.is_disabled() {
                rewind_active = false;
                ingame_toast = Some((
                    "当前核心存档过大，本次已自动禁用回溯".to_string(),
                    Instant::now() + Duration::from_millis(2400),
                ));
            }

            let rewinding = hk.rewind_held && rewind_active && !rewind_thread.is_disabled();
            if rewinding && !prev_rewinding {
                rewind_hold_peak_frames = rewind_thread.frame_count().max(1);
            }

            let ff_active = (session.fast_forward || hk.fast_forward_held) && !rewinding;
            if ff_active != prev_ff_active {
                prev_ff_active = ff_active;
                let perf_ctx = if ff_active {
                    super::hwctrl::PerfContext::FastForward
                } else {
                    super::hwctrl::PerfContext::InGame
                };
                super::hwctrl::apply_perf_profile_for_game_with_hint(
                    state.user_prefs.perf_profile,
                    state.user_prefs.platform_perf_override(&platform.id),
                    state.user_prefs.game_perf_override(&rom_perf_key),
                    platform_perf_hint,
                    &platform.id,
                    perf_ctx,
                );
            }

            let t0 = Instant::now();
            let ff_speed = state.user_prefs.effective_fast_forward_speed();
            let mut frames_advanced: u32 = 1;
            if rewinding {
                if let Some(snap) = rewind_thread.pop() {
                    if core.unserialize(&snap) {
                        core.run_frame(&flux_libretro::JoypadState::default());
                    }
                    audio.clear_game_stream();
                } else {
                    audio.clear_game_stream();
                    ingame_toast = Some((
                        "已回溯到缓冲起点".to_string(),
                        Instant::now() + Duration::from_millis(1000),
                    ));
                }
            } else {
                let np_active = state.netplay.is_active();
                let steps = if ff_active && !np_active {
                    ff_speed.max(1)
                } else {
                    1
                };
                frames_advanced = 0;
                let mut last_pcm: &[i16] = &[];
                for step in 0..steps {
                    if np_active {
                        let st = state.netplay.status();
                        if st.mode == flux_libretro::NetplayMode::Netpacket {
                            if core.supports_netpacket() {
                                for (from_id, to_id, flags, payload) in
                                    state.netplay.drain_netpacket_rx()
                                {
                                    core.push_netpacket_inbound(from_id, to_id, flags, payload);
                                }
                                core.poll_netpacket();
                            }
                            core.run_frame(&core_joy);
                            if core.supports_netpacket() {
                                for (_, to_id, flags, payload) in core.drain_netpacket_outbound() {
                                    state.netplay.send_netpacket(to_id, flags, payload);
                                }
                            }
                        } else {
                            let seats = if st.local_seat == Some(0) {
                                let csum = if st.frame % 120 == 0 {
                                    core.serialize().map(|raw| {
                                        state.netplay.set_host_state_raw(&raw);
                                        flux_libretro::fnv1a_64(&raw)
                                    })
                                } else {
                                    None
                                };
                                state.netplay.step_lockstep_host(&core_joy, csum)
                            } else {
                                state.netplay.step_lockstep_client(&core_joy)
                            };
                            if let Some(seat_inputs) = seats {
                                core.run_frame_netplay(&seat_inputs);
                            } else {
                                break;
                            }
                        }
                    } else {
                        core.run_frame(&core_joy);
                    }
                    frames_advanced += 1;
                    last_pcm = core.audio_samples_44100();
                    if core.shutdown_requested() {
                        break;
                    }
                    if step + 1 < steps
                        && t0.elapsed() >= Duration::from_micros(FAST_FORWARD_GUARD_US)
                    {
                        break;
                    }
                }

                if !last_pcm.is_empty() {
                    audio.push_pcm_i16(last_pcm);
                }

                if core.shutdown_requested() {
                    break;
                }

                if rewind_active && !np_active && !rewind_thread.is_disabled() {
                    rewind_frame_counter = rewind_frame_counter.wrapping_add(1);
                    if rewind_frame_counter % REWIND_SAMPLE_INTERVAL_FRAMES == 0 {
                        if let Some(snap) = core.serialize() {
                            rewind_thread.push(snap);
                        }
                    }
                }
            }
            let t1 = Instant::now();

            let active_filter = state.user_prefs.effective_video_filter(&platform.id);

            fps_window_frames += if rewinding { 1 } else { frames_advanced };
            let fps_elapsed = now.duration_since(fps_window_start);
            if fps_elapsed >= Duration::from_millis(250) {
                fps_display_val = fps_window_frames as f32 / fps_elapsed.as_secs_f32().max(0.001);
                fps_window_frames = 0;
                fps_window_start = now;
                if state.user_prefs.show_fps {
                    overlay_dirty = true;
                }
            }

            let rewind_rem_secs = if rewinding {
                rewind_thread.buffered_seconds(REWIND_SAMPLE_INTERVAL_FRAMES, fps)
            } else {
                0.0
            };
            let rewind_bar_pct = if rewinding {
                let cur = rewind_thread.frame_count();
                if cur == 0 {
                    0
                } else {
                    ((cur as u64 * 100) / rewind_hold_peak_frames.max(1) as u64).clamp(1, 100) as u8
                }
            } else {
                0
            };
            let cur_rewind_hud_key =
                rewinding.then(|| (rewind_bar_pct, (rewind_rem_secs * 10.0).round() as u32));

            let active_blend = state.user_prefs.effective_frame_blend(&platform.id);
            let active_bezel_label = format_panel_bezel_label(
                state.user_prefs.bezel_enabled,
                state.user_prefs.effective_platform_bezel(&platform.id),
                &platform_bezel_files,
            );
            let cur_shader_panel_key = shader_panel.open.then(|| DisplayPanelRenderKey {
                row: shader_panel.row,
                scroll: shader_panel.scroll,
                peek_hidden: panel_peek_hidden,
                filter: active_filter,
                blend: active_blend,
                aspect: session.aspect_mode,
                tate_mode,
                bezel_label: active_bezel_label.clone(),
                reflective_bezel: state.user_prefs.reflective_bezel,
                handheld_color: state.user_prefs.display_color.handheld_color,
                gb_palette: state.user_prefs.display_color.gb_palette,
                blue_light: state.user_prefs.display_color.blue_light,
            });
            let has_overlay = ingame_toast.is_some()
                || state.volume_osd.is_some()
                || state.volume_osd_anim.is_visible()
                || state.brightness_osd.is_some()
                || state.brightness_osd_anim.is_visible()
                || state.user_prefs.show_fps
                || rewinding
                || shader_panel.open;
            let cur_toast_text = ingame_toast.as_ref().map(|(m, _)| m.as_str());
            let cur_vol_val = state.volume_osd.map(|(v, _)| v);
            let cur_bri_val = state.brightness_osd.map(|(v, _)| v);
            if has_overlay != prev_has_overlay
                || rewinding != prev_rewinding
                || cur_rewind_hud_key != prev_rewind_hud_key
                || cur_toast_text != prev_toast_text.as_deref()
                || cur_vol_val != prev_vol_val
                || cur_bri_val != prev_bri_val
                || cur_shader_panel_key != prev_shader_panel_key
            {
                overlay_dirty = true;
                prev_has_overlay = has_overlay;
                prev_rewinding = rewinding;
                prev_rewind_hud_key = cur_rewind_hud_key;
                prev_toast_text = cur_toast_text.map(str::to_string);
                prev_vol_val = cur_vol_val;
                prev_bri_val = cur_bri_val;
                prev_shader_panel_key = cur_shader_panel_key;
            }

            if has_overlay && overlay_dirty {
                canvas.pixels.fill(0);
                let theme = state.effective_theme();
                let accent = parse_hex_color(&state.resolved_accent_hex(), 0xFF38_BDF8);
                if state.user_prefs.show_fps {
                    render_fps_capsule(
                        canvas,
                        &theme,
                        fps_display_val,
                        ff_active,
                        ff_speed,
                        rewinding,
                    );
                }
                if rewinding {
                    render_rewind_indicator(
                        canvas,
                        &theme,
                        accent,
                        rewind_bar_pct,
                        rewind_rem_secs,
                    );
                }
                if let Some((msg, _)) = &ingame_toast {
                    render_ingame_toast(canvas, &theme, msg, accent);
                }
                render_ingame_osd_pills(canvas, &theme, state, accent, now);
                let mut keep_overlay_dirty = osd_animating;
                if shader_panel.open {
                    let (sp_a, sp_dy, sp_anim) =
                        shader_panel_anim.sample(now, osd_speed, true);
                    if sp_dy != 0 || sp_a < 0.999 {
                        canvas.set_draw_transform(sp_dy, sp_a);
                    }
                    let view = DisplayPanelView {
                        items: &panel_items,
                        selected_row: shader_panel.row,
                        scroll: shader_panel.scroll,
                        peek_hidden: panel_peek_hidden,
                        filter: active_filter,
                        blend: active_blend,
                        lcd_response,
                        aspect: session.aspect_mode,
                        tate_mode,
                        bezel_label: &active_bezel_label,
                        reflective_bezel: state.user_prefs.reflective_bezel,
                        handheld_color: state.user_prefs.display_color.handheld_color,
                        gb_palette: state.user_prefs.display_color.gb_palette,
                        blue_light: state.user_prefs.display_color.blue_light,
                    };
                    render_shader_panel_overlay(canvas, &theme, accent, &view);
                    canvas.reset_draw_transform();
                    if sp_anim {
                        keep_overlay_dirty = true;
                    }
                }
                if let Some(ref presenter) = async_presenter {
                    presenter.upload_overlay(canvas.pixels.clone(), SCREEN_W as i32, SCREEN_H as i32);
                } else if let Some(ref hp) = hw_presenter {
                    hp.upload_overlay(canvas.pixels.clone(), SCREEN_W as i32, SCREEN_H as i32);
                } else {
                    let _ = sdl.upload_overlay(&canvas.pixels, SCREEN_W as i32, SCREEN_H as i32);
                }
                overlay_dirty = keep_overlay_dirty;
            }
            let t2 = Instant::now();

            if let Some(ref mut presenter) = async_presenter {
                let (src_w, src_h) = core.frame_size();
                presenter.submit_game_frame(
                    core.frame_pixels(),
                    GameFrameMeta {
                        src_w,
                        src_h,
                        aspect_ratio: core.aspect_ratio(),
                        aspect_mode: session.aspect_mode,
                        filter: active_filter,
                        frame_blend: active_blend,
                        lcd_response,
                        reset_blend,
                        draw_bezel: state.user_prefs.bezel_enabled,
                        reflective_bezel: state.user_prefs.reflective_bezel,
                        draw_overlay: has_overlay,
                        color: state.display_color_uniforms(Some(&platform.id)),
                    },
                );
            } else if let Some(hw) = core.hw_render_frame() {
                if let Some(ref mut hp) = hw_presenter {
                    let _ = hp.submit_frame(
                        hw,
                        core.aspect_ratio(),
                        session.aspect_mode,
                        active_filter,
                        state.user_prefs.bezel_enabled,
                        has_overlay,
                        state.display_color_uniforms(Some(&platform.id)),
                    );
                } else {
                    sdl.present_hw_game_frame(
                        hw,
                        core.aspect_ratio(),
                        session.aspect_mode,
                        active_filter,
                        state.user_prefs.bezel_enabled,
                        has_overlay,
                        state.display_color_uniforms(Some(&platform.id)),
                    )?;
                }
            }
            reset_blend = false;
            let t3 = Instant::now();

            if bench_fps {
                bench_core_us += t1.duration_since(t0).as_micros() as u64;
                bench_blit_us += t2.duration_since(t1).as_micros() as u64;
                bench_present_us += t3.duration_since(t2).as_micros() as u64;
                bench_frames += 1;
                if bench_frames >= 60 {
                    let wall_s = bench_window.elapsed().as_secs_f32().max(0.001);
                    let eff_fps = bench_frames as f32 / wall_s;
                    eprintln!(
                        "FluxUI ingame perf ({bench_frames}f): core={:.2}ms blit={:.2}ms submit={:.2}ms eff={:.1} FPS",
                        bench_core_us as f32 / bench_frames as f32 / 1000.0,
                        bench_blit_us as f32 / bench_frames as f32 / 1000.0,
                        bench_present_us as f32 / bench_frames as f32 / 1000.0,
                        eff_fps
                    );
                    bench_frames = 0;
                    bench_core_us = 0;
                    bench_blit_us = 0;
                    bench_present_us = 0;
                    bench_window = Instant::now();
                }
            }

            let proposed_next = next_frame + frame_dur;
            let now_after = Instant::now();
            if proposed_next > now_after {
                std::thread::sleep(proposed_next - now_after);
                next_frame = proposed_next;
            } else {
                next_frame = now_after;
            }
        }

        persist_sram_and_finish(core, audio, state, &sram_path);
        Ok(InGameExit::Exited)
    })();

    if let Some(hp) = hw_presenter {
        hp.finish();
    }
    if let Some(presenter) = async_presenter {
        presenter.finish(sdl);
    } else {
        sdl.reset_gl_state();
    }
    if matches!(res, Ok(InGameExit::Exited | InGameExit::Suspended)) {
        if !is_hw_render {
            let exit_speed = state.effective_anim_speed();
            if super::page_fx::launch_transition_duration_ms(exit_speed) > 0 {
                let mut used_gpu_exit = false;
                let mut ready = paused;
                if !paused {
                    let (src_w, src_h) = core.frame_size();
                    if src_w > 0 && src_h > 0 {
                        let exit_filter = state.user_prefs.effective_video_filter(&platform.id);
                        if fx_style == super::page_fx::LaunchTransitionStyle::HandheldLcd {
                            play_gpu_handheld_lcd_transition(
                                sdl,
                                core.frame_pixels(),
                                src_w,
                                src_h,
                                core.aspect_ratio(),
                                session.aspect_mode,
                                exit_filter,
                                state.user_prefs.bezel_enabled,
                                state.user_prefs.reflective_bezel,
                                state.display_color_uniforms(Some(&platform.id)),
                                super::page_fx::launch_transition_duration_ms(exit_speed),
                                false,
                            );
                            used_gpu_exit = true;
                        } else {
                            let exit_handheld = state
                                .user_prefs
                                .display_color
                                .effective_handheld_mode(&platform.id);
                            let exit_gb_pal = state
                                .user_prefs
                                .display_color
                                .effective_gb_palette(&platform.id);
                            blit_styled_game_frame_to_canvas(
                                canvas,
                                core.frame_pixels(),
                                src_w,
                                src_h,
                                core.aspect_ratio(),
                                session.aspect_mode,
                                exit_filter,
                                exit_handheld,
                                exit_gb_pal,
                            );
                            if state.user_prefs.bezel_enabled
                                && session.aspect_mode != AspectMode::Full
                            {
                                if let Some(bez) = &bezel_pixels {
                                    blend_bezel_overlay(&mut canvas.pixels, bez);
                                }
                            }
                            ready = true;
                        }
                    }
                }
                if !used_gpu_exit && ready {
                    // CRT: 息屏收束 (ExitGame). HandheldLcd (paused menu): 渐暗 (EnterGame = 0 -> 1).
                    let exit_dir = match fx_style {
                        super::page_fx::LaunchTransitionStyle::Crt => {
                            super::page_fx::LaunchTransitionDir::ExitGame
                        }
                        super::page_fx::LaunchTransitionStyle::HandheldLcd => {
                            super::page_fx::LaunchTransitionDir::EnterGame
                        }
                    };
                    super::play_launch_transition_with_style_rotated(
                        sdl,
                        canvas,
                        fx_style,
                        exit_speed,
                        exit_dir,
                        accent,
                        false,
                        tate_mode,
                    );
                }
            }
        }
        // Flush both KMSDRM double-buffers to pure black BEFORE resetting panel VPLL
        // refresh rate so the panel mode-reset blanking happens invisibly on black and
        // no stale game frame can ever flash back before the main menu fades in.
        canvas.pixels.fill(0xFF00_0000);
        let _ = sdl.present(&canvas.pixels);
        let _ = sdl.present(&canvas.pixels);
    }
    super::hwctrl::reset_panel_refresh();
    res
}

/// Render a HandheldLcd enter (fade-in from black) or exit (fade-out to black) transition
/// directly through the live GLES2 game pipeline (`present_game_frame_with_bg`), scaling
/// `color.tint` smoothly by `keep` (`0.0..=1.0`). Because `u_color_tint` is applied at the
/// final stage of `GAME_FRAGMENT_SHADER_SRC`, `FourPass` (`lcd1x`), bezel overlay, and glow,
/// every transition frame is 100% pixel-identical to live gameplay with zero brightness or
/// warm-tint jump.
#[allow(clippy::too_many_arguments)]
fn play_gpu_handheld_lcd_transition(
    sdl: &mut SdlVideo,
    src: &[u32],
    src_w: usize,
    src_h: usize,
    aspect_ratio: f32,
    aspect_mode: AspectMode,
    filter: flux_libretro::VideoFilter,
    draw_bezel: bool,
    reflective_bezel: bool,
    base_color: crate::sdl2::DisplayColorUniforms,
    duration_ms: u32,
    fade_in: bool,
) {
    if duration_ms == 0 || src_w == 0 || src_h == 0 || src.len() < src_w * src_h {
        return;
    }
    let mut elapsed_ms = 0.0f32;
    let mut last_frame = Instant::now();
    loop {
        let frame_t0 = Instant::now();
        let dt_ms = frame_t0
            .duration_since(last_frame)
            .as_secs_f32()
            .mul_add(1000.0, 0.0)
            .max(0.0);
        last_frame = frame_t0;
        elapsed_ms += dt_ms;
        let p = (elapsed_ms / duration_ms as f32).clamp(0.0, 1.0);
        let collapse = if fade_in { 1.0 - p } else { p };
        let smooth = collapse * collapse * (3.0 - 2.0 * collapse);
        let keep = (1.0 - smooth).clamp(0.0, 1.0);
        let mut color = base_color;
        color.tint[0] *= keep;
        color.tint[1] *= keep;
        color.tint[2] *= keep;
        let _ = sdl.present_game_frame_with_bg(
            src,
            src_w,
            src_h,
            aspect_ratio,
            aspect_mode,
            filter,
            flux_libretro::FrameBlend::Off,
            flux_libretro::LcdResponse::default(),
            true,
            draw_bezel,
            reflective_bezel,
            false,
            color,
            0xFF00_0000,
        );
        if p >= 1.0 {
            break;
        }
        let elapsed_us = frame_t0.elapsed().as_micros() as u64;
        if elapsed_us < 16_600 {
            std::thread::sleep(std::time::Duration::from_micros(16_600 - elapsed_us));
        }
    }
}

/// Blit a live libretro ARGB8888 frame into `canvas.pixels` with the active software/LCD
/// filter and handheld color-correction / GB 4-shade palette applied so enter/exit transitions
/// match the in-game GLES2 look with zero raw-color flash.
#[allow(clippy::too_many_arguments)]
fn blit_styled_game_frame_to_canvas(
    canvas: &mut Canvas,
    src: &[u32],
    src_w: usize,
    src_h: usize,
    aspect_ratio: f32,
    aspect_mode: AspectMode,
    filter: flux_libretro::VideoFilter,
    handheld_mode: i32,
    gb_palette: i32,
) {
    canvas.pixels.fill(0xFF00_0000);
    if src_w == 0 || src_h == 0 || src.len() < src_w * src_h {
        return;
    }
    let cpu_filter = match filter {
        flux_libretro::VideoFilter::FourPass => flux_libretro::VideoFilter::Lcd3x,
        other => other,
    };
    flux_libretro::blit_to_canvas_filtered(
        src,
        src_w,
        src_h,
        aspect_ratio,
        &mut canvas.pixels,
        SCREEN_W,
        SCREEN_H,
        aspect_mode,
        cpu_filter,
    );
    if gb_palette <= 0 && handheld_mode <= 0 {
        return;
    }
    let (dx0, dy0, dw, dh) = flux_libretro::compute_dest_rect(
        src_w,
        src_h,
        aspect_ratio,
        SCREEN_W,
        SCREEN_H,
        aspect_mode,
    );
    if dw == 0 || dh == 0 {
        return;
    }
    let x_end = (dx0 + dw).min(SCREEN_W);
    let y_end = (dy0 + dh).min(SCREEN_H);
    for y in dy0..y_end {
        let row = &mut canvas.pixels[y * SCREEN_W + dx0..y * SCREEN_W + x_end];
        for px in row.iter_mut() {
            let r = ((*px >> 16) & 0xFF) as f32 / 255.0;
            let g = ((*px >> 8) & 0xFF) as f32 / 255.0;
            let b = (*px & 0xFF) as f32 / 255.0;
            let out = if gb_palette > 0 {
                let luma = r * 0.299 + g * 0.587 + b * 0.114;
                sample_gb_palette_cpu(luma, gb_palette)
            } else {
                apply_handheld_color_cpu([r, g, b], handheld_mode)
            };
            let ro = (out[0].clamp(0.0, 1.0) * 255.0).round() as u32;
            let go = (out[1].clamp(0.0, 1.0) * 255.0).round() as u32;
            let bo = (out[2].clamp(0.0, 1.0) * 255.0).round() as u32;
            *px = 0xFF00_0000 | (ro << 16) | (go << 8) | bo;
        }
    }
}

fn sample_gb_palette_cpu(g: f32, pal: i32) -> [f32; 3] {
    let (c0, c1, c2, c3) = match pal {
        2 => (
            [0.106_f32, 0.118, 0.106],
            [0.337, 0.369, 0.337],
            [0.604, 0.651, 0.588],
            [0.863, 0.894, 0.839],
        ),
        3 => (
            [0.024, 0.196, 0.251],
            [0.059, 0.388, 0.443],
            [0.165, 0.675, 0.690],
            [0.420, 0.878, 0.871],
        ),
        4 => (
            [0.165, 0.086, 0.016],
            [0.459, 0.251, 0.039],
            [0.784, 0.510, 0.098],
            [0.980, 0.816, 0.420],
        ),
        5 => (
            [0.196, 0.129, 0.086],
            [0.478, 0.314, 0.204],
            [0.769, 0.592, 0.412],
            [0.961, 0.902, 0.784],
        ),
        _ => (
            [0.059, 0.220, 0.059],
            [0.188, 0.384, 0.188],
            [0.545, 0.675, 0.059],
            [0.608, 0.737, 0.059],
        ),
    };
    let mix = |a: [f32; 3], b: [f32; 3], t: f32| -> [f32; 3] {
        [
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
        ]
    };
    let t = (g * 3.0).clamp(0.0, 3.0);
    if t < 1.0 {
        mix(c0, c1, t)
    } else if t < 2.0 {
        mix(c1, c2, t - 1.0)
    } else {
        mix(c2, c3, t - 2.0)
    }
}

fn apply_handheld_color_cpu(col: [f32; 3], mode: i32) -> [f32; 3] {
    match mode {
        1 => {
            let lr = col[0].clamp(0.0, 1.0).powf(2.8);
            let lg = col[1].clamp(0.0, 1.0).powf(2.8);
            let lb = col[2].clamp(0.0, 1.0).powf(2.8);
            let cr = (lr * 0.84 + lg * 0.12 + lb * 0.04).clamp(0.0, 1.0);
            let cg = (lr * 0.07 + lg * 0.76 + lb * 0.17).clamp(0.0, 1.0);
            let cb = (lr * 0.04 + lg * 0.18 + lb * 0.78).clamp(0.0, 1.0);
            [cr.powf(1.0 / 2.2), cg.powf(1.0 / 2.2), cb.powf(1.0 / 2.2)]
        }
        2 => {
            let lr = col[0].clamp(0.0, 1.0).powf(2.4);
            let lg = col[1].clamp(0.0, 1.0).powf(2.4);
            let lb = col[2].clamp(0.0, 1.0).powf(2.4);
            let cr = (lr * 0.82 + lg * 0.14 + lb * 0.04).clamp(0.0, 1.0);
            let cg = (lr * 0.06 + lg * 0.78 + lb * 0.16).clamp(0.0, 1.0);
            let cb = (lr * 0.03 + lg * 0.14 + lb * 0.83).clamp(0.0, 1.0);
            [cr.powf(1.0 / 2.2), cg.powf(1.0 / 2.2), cb.powf(1.0 / 2.2)]
        }
        3 => {
            let g = col[0] * 0.299 + col[1] * 0.587 + col[2] * 0.114;
            [
                0.09 + (0.62 - 0.09) * g,
                0.21 + (0.74 - 0.21) * g,
                0.07 + (0.24 - 0.07) * g,
            ]
        }
        _ => col,
    }
}

fn suspend_session(core: &LibretroCore, audio: &mut AudioEngine, sram_path: &Path) {
    audio.clear_game_stream();
    audio.end_game_stream();
    match core.save_sram(sram_path) {
        Ok(0) => {}
        Ok(bytes) => {
            eprintln!(
                "FluxUI libretro: saved SRAM on suspend ({bytes} bytes) -> {}",
                sram_path.display()
            );
        }
        Err(err) => {
            eprintln!("FluxUI libretro: SRAM save warning on suspend: {err}");
        }
    }
}

pub fn persist_sram_for_suspended(suspended: &SuspendedSession) {
    let saves_root = saves_root_dir();
    let (sram_path, _) =
        rom_save_paths(&saves_root, &suspended.platform.id, &suspended.game.rom_path);
    if let Err(err) = suspended.core.save_sram(&sram_path) {
        eprintln!("FluxUI libretro: failed to save SRAM before dropping suspended session: {err}");
    }
}

pub fn persist_resume_for_suspended(suspended: &SuspendedSession, state: &mut AppState) {
    let saves_root = saves_root_dir();
    let (sram_path, _) =
        rom_save_paths(&saves_root, &suspended.platform.id, &suspended.game.rom_path);
    let resume_path =
        rom_resume_state_path(&saves_root, &suspended.platform.id, &suspended.game.rom_path);
    auto_save_resume_state_on_exit(
        &suspended.core,
        state,
        &resume_path,
        &sram_path,
        &saves_root,
        &suspended.platform.id,
        &suspended.game.rom_path,
    );
}

fn auto_save_resume_state_on_exit(
    core: &LibretroCore,
    state: &mut AppState,
    resume_path: &Path,
    sram_path: &Path,
    saves_root: &Path,
    platform_id: &str,
    rom_path: &Path,
) {
    if !state.netplay.guardrails().guest_sram_write_blocked {
        let _ = core.save_sram(sram_path);
    }
    match save_state_file(core, resume_path) {
        Ok(bytes) => {
            eprintln!(
                "FluxUI libretro: auto-saved resume.state on exit ({bytes} bytes) -> {}",
                resume_path.display()
            );
            if let Err(err) =
                flux_core::write_resume_guard(resume_path, saves_root, platform_id, rom_path)
            {
                eprintln!("FluxUI libretro: write resume guard warning: {err}");
            }
            state.set_toast("已自动保存恢复存档".to_string());
        }
        Err(err) => {
            eprintln!("FluxUI libretro: auto-save resume.state on exit skipped: {err}");
        }
    }
}

fn persist_sram_and_finish(
    core: &LibretroCore,
    audio: &mut AudioEngine,
    state: &mut AppState,
    sram_path: &Path,
) {
    match core.save_sram(sram_path) {
        Ok(0) => {}
        Ok(bytes) => {
            eprintln!(
                "FluxUI libretro: saved SRAM ({bytes} bytes) -> {}",
                sram_path.display()
            );
        }
        Err(err) => {
            eprintln!("FluxUI libretro: failed to save SRAM: {err}");
            state.set_toast(format!("存档保存失败: {err}"));
        }
    }
    audio.end_game_stream();
}

const DISPLAY_PANEL_VISIBLE_ROWS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DisplayPanelItem {
    ShaderFilter,
    FrameBlend,
    AspectRatio,
    TateRotate,
    Bezel,
    DynamicBezel,
    HandheldColor,
    GbPalette,
    BlueLight,
}

fn display_panel_items(platform_id: &str) -> Vec<DisplayPanelItem> {
    let mut items = vec![
        DisplayPanelItem::ShaderFilter,
        DisplayPanelItem::FrameBlend,
        DisplayPanelItem::AspectRatio,
        DisplayPanelItem::TateRotate,
        DisplayPanelItem::Bezel,
        DisplayPanelItem::DynamicBezel,
        DisplayPanelItem::HandheldColor,
    ];
    if platform_id.eq_ignore_ascii_case("gb") {
        items.push(DisplayPanelItem::GbPalette);
    }
    items.push(DisplayPanelItem::BlueLight);
    items
}

fn format_panel_bezel_label(
    bezel_enabled: bool,
    pref: Option<&str>,
    available_files: &[String],
) -> String {
    if !bezel_enabled || pref.is_some_and(|p| p.eq_ignore_ascii_case("off")) {
        return "关闭".to_string();
    }
    match pref {
        None => "自动".to_string(),
        Some(fname) => {
            if !available_files.iter().any(|f| f == fname) {
                return "自动".to_string();
            }
            fname
                .strip_suffix(".png")
                .or_else(|| fname.strip_suffix(".PNG"))
                .unwrap_or(fname)
                .to_string()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DisplayPanelRenderKey {
    row: usize,
    scroll: usize,
    peek_hidden: bool,
    filter: flux_libretro::VideoFilter,
    blend: flux_libretro::FrameBlend,
    aspect: AspectMode,
    tate_mode: bool,
    bezel_label: String,
    reflective_bezel: bool,
    handheld_color: flux_mod::HandheldColorMode,
    gb_palette: flux_mod::GbPalette,
    blue_light: flux_mod::BlueLightFilter,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ShaderPanelState {
    open: bool,
    row: usize,
    scroll: usize,
}

impl ShaderPanelState {
    fn ensure_visible(&mut self, total: usize) {
        if total <= DISPLAY_PANEL_VISIBLE_ROWS {
            self.scroll = 0;
            return;
        }
        if self.row < self.scroll {
            self.scroll = self.row;
        } else if self.row >= self.scroll + DISPLAY_PANEL_VISIBLE_ROWS {
            self.scroll = self.row + 1 - DISPLAY_PANEL_VISIBLE_ROWS;
        }
        let max_scroll = total - DISPLAY_PANEL_VISIBLE_ROWS;
        if self.scroll > max_scroll {
            self.scroll = max_scroll;
        }
    }
}

struct DisplayPanelView<'a> {
    items: &'a [DisplayPanelItem],
    selected_row: usize,
    scroll: usize,
    peek_hidden: bool,
    filter: flux_libretro::VideoFilter,
    blend: flux_libretro::FrameBlend,
    lcd_response: flux_libretro::LcdResponse,
    aspect: AspectMode,
    tate_mode: bool,
    bezel_label: &'a str,
    reflective_bezel: bool,
    handheld_color: flux_mod::HandheldColorMode,
    gb_palette: flux_mod::GbPalette,
    blue_light: flux_mod::BlueLightFilter,
}

/// Translucent bottom-centered real-time Display Preview overlay (92% width, 5 visible rows).
/// Rendered onto the in-game overlay layer while the game continues running at 60 FPS.
/// Holding X temporarily hides the panel and displays a compact bottom-right restore pill.
fn render_shader_panel_overlay(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    accent: u32,
    view: &DisplayPanelView<'_>,
) {
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF1_F5F9);
    let txt_dim = parse_hex_color(&theme.text_muted, 0xFF94_A3B8);

    if view.peek_hidden {
        let pill_sz = theme.scaled_font(19);
        let msg = "松开 X 恢复面板";
        let tw = canvas.measure_text(pill_sz, msg);
        let bw = tw + 32;
        let bh = 40;
        let bx = SCREEN_W as i32 - bw - 20;
        let by = SCREEN_H as i32 - bh - 20;
        fill_round_rect_raw(canvas, bx, by, bw, bh, 12, 0xB80C_121E);
        canvas.stroke_round_rect(bx, by, bw, bh, 12, with_alpha(accent, 190));
        canvas.draw_text_centered(
            bx + bw / 2,
            by + (bh - pill_sz as i32) / 2,
            pill_sz,
            txt_main,
            bw - 12,
            msg,
        );
        return;
    }

    let total = view.items.len();
    let vis_count = total.min(DISPLAY_PANEL_VISIBLE_ROWS).max(1);
    let pw = (SCREEN_W as i32 * 92) / 100;
    let row_h = 56;
    let row_gap = 8;
    let header_h = 64;
    let bottom_pad = 16;
    let ph = header_h + vis_count as i32 * row_h + (vis_count as i32 - 1) * row_gap + bottom_pad;
    let px = (SCREEN_W as i32 - pw) / 2;
    let py = SCREEN_H as i32 - ph - 18;

    // Translucent dark glass backdrop (raw ARGB alpha so alpha blending over game video works)
    fill_round_rect_raw(canvas, px, py, pw, ph, 18, 0xCC0C_121E);
    canvas.stroke_round_rect(px, py, pw, ph, 18, with_alpha(accent, 200));

    // Header row
    let hdr_sz = theme.scaled_font(26);
    let hint_sz = theme.scaled_font(19);
    let title = format!("实时画面预览 ({}/{})", (view.selected_row + 1).min(total), total);
    canvas.draw_text(px + 24, py + 15, hdr_sz, accent, 360, &title);

    let hint = "↑↓ 选行 · ◀▶ 调节 · 按住 X 隐藏 · B 关闭";
    let hw = canvas.measure_text(hint_sz, hint);
    canvas.draw_text(
        px + pw - 24 - hw,
        py + 21,
        hint_sz,
        txt_dim,
        hw + 8,
        hint,
    );
    canvas.fill_rect(px + 22, py + 56, pw - 44, 1, with_alpha(txt_dim, 75));

    let lcd_tag = match view.lcd_response {
        flux_libretro::LcdResponse::Dmg => "DMG",
        flux_libretro::LcdResponse::Gbc => "GBC",
        flux_libretro::LcdResponse::Gba => "GBA",
    };

    let has_scroll = total > DISPLAY_PANEL_VISIBLE_ROWS;
    let right_inset = if has_scroll { 34 } else { 22 };
    let row_w = pw - 22 - right_inset;
    let start_y = py + header_h;
    let lbl_sz = theme.scaled_font(25);
    let val_sz = theme.scaled_font(24);

    let start = view.scroll.min(total.saturating_sub(vis_count));
    let end = (start + vis_count).min(total);

    for (vis_idx, idx) in (start..end).enumerate() {
        let item = view.items[idx];
        let (label, value) = match item {
            DisplayPanelItem::ShaderFilter => (
                "画面着色器",
                format!("◀  {}  ▶", view.filter.label()),
            ),
            DisplayPanelItem::FrameBlend => {
                let v = if view.blend == flux_libretro::FrameBlend::Ghosting {
                    format!("◀  {} ({})  ▶", view.blend.label(), lcd_tag)
                } else {
                    format!("◀  {}  ▶", view.blend.label())
                };
                ("GPU 帧混合", v)
            }
            DisplayPanelItem::AspectRatio => (
                "画面比例",
                format!("◀  {}  ▶", view.aspect.label()),
            ),
            DisplayPanelItem::TateRotate => (
                "竖屏旋转 (TATE)",
                format!("◀  {}  ▶", if view.tate_mode { "逆时针 90°" } else { "关闭" }),
            ),
            DisplayPanelItem::Bezel => (
                "遮罩",
                format!("◀  {}  ▶", view.bezel_label),
            ),
            DisplayPanelItem::DynamicBezel => (
                "动态反射遮罩",
                format!(
                    "◀  {}  ▶",
                    if view.reflective_bezel { "开启" } else { "关闭" }
                ),
            ),
            DisplayPanelItem::HandheldColor => (
                "掌机校色",
                format!("◀  {}  ▶", view.handheld_color.label()),
            ),
            DisplayPanelItem::GbPalette => (
                "GB 调色板",
                format!("◀  {}  ▶", view.gb_palette.label()),
            ),
            DisplayPanelItem::BlueLight => (
                "护眼滤蓝光",
                format!("◀  {}  ▶", view.blue_light.label()),
            ),
        };

        let ry = start_y + vis_idx as i32 * (row_h + row_gap);
        let active = idx == view.selected_row;
        let bg = if active {
            with_alpha(accent, 58)
        } else {
            0x4816_2032
        };
        canvas.fill_round_rect(px + 22, ry, row_w, row_h, 12, bg);
        if active {
            canvas.stroke_round_rect(px + 22, ry, row_w, row_h, 12, with_alpha(accent, 230));
            canvas.fill_round_rect(px + 28, ry + 11, 6, row_h - 22, 3, accent);
        }
        let ty = ry + (row_h - lbl_sz as i32) / 2;
        canvas.draw_text(
            px + 46,
            ty,
            lbl_sz,
            if active { txt_main } else { txt_dim },
            320,
            label,
        );
        let vw = canvas.measure_text(val_sz, &value);
        let vy = ry + (row_h - val_sz as i32) / 2;
        canvas.draw_text(
            px + 22 + row_w - 20 - vw,
            vy,
            val_sz,
            if active { accent } else { txt_main },
            vw + 8,
            &value,
        );
    }

    // Compact vertical scrollbar when items exceed visible rows
    if has_scroll {
        let track_x = px + pw - 18;
        let track_y = start_y + 4;
        let track_h = vis_count as i32 * row_h + (vis_count as i32 - 1) * row_gap - 8;
        canvas.fill_round_rect(track_x, track_y, 5, track_h, 3, 0x38FF_FFFF);
        let thumb_h = ((track_h as usize * vis_count) / total).max(28) as i32;
        let max_scroll = total - vis_count;
        let thumb_y = track_y
            + ((track_h - thumb_h) as usize * start / max_scroll.max(1)) as i32;
        canvas.fill_round_rect(track_x, thumb_y, 5, thumb_h, 3, with_alpha(accent, 220));
    }
}

fn fill_round_rect_raw(canvas: &mut Canvas, x: i32, y: i32, w: i32, h: i32, r: i32, color: u32) {
    if w <= 0 || h <= 0 {
        return;
    }
    let r = r.min(w / 2).min(h / 2).max(0);
    let r2 = (r * r) as f32;
    let y0 = y.max(0);
    let y1 = (y + h).min(SCREEN_H as i32);
    for py in y0..y1 {
        let inset = if r == 0 {
            0
        } else if py < y + r {
            let dy = ((y + r) - py) as f32;
            let span = (r2 - dy * dy).max(0.0).sqrt().floor() as i32;
            (r - span).max(0)
        } else if py >= y + h - r {
            let dy = (py - (y + h - r - 1)) as f32;
            let span = (r2 - dy * dy).max(0.0).sqrt().floor() as i32;
            (r - span).max(0)
        } else {
            0
        };
        let sx0 = (x + inset).max(0) as usize;
        let sx1 = (x + w - inset).min(SCREEN_W as i32).max(0) as usize;
        if sx0 < sx1 {
            let row = py as usize * SCREEN_W;
            canvas.pixels[row + sx0..row + sx1].fill(color);
        }
    }
}

fn render_ingame_volume_osd(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    label: &str,
    vol: u8,
    accent: u32,
) {
    let is_light = theme.variant == ThemeVariant::Light;
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_subtle = if is_light { 0xFF4B_5563 } else { 0xFF9B_A5B7 };
    render_volume_osd(canvas, theme, label, vol, card_bg, surface, txt_main, txt_subtle, accent);
}

fn render_ingame_osd_pills(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    state: &AppState,
    accent: u32,
    now: Instant,
) {
    let is_light = theme.variant == ThemeVariant::Light;
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_subtle = if is_light { 0xFF4B_5563 } else { 0xFF9B_A5B7 };
    let osd_speed = state.effective_anim_speed();
    let mut stack_y = 0i32;
    if let Some((alpha, dy, bar_val)) = state.volume_osd_anim.sample(now, osd_speed) {
        canvas.set_draw_transform(dy + stack_y, alpha);
        render_osd_bar(
            canvas,
            theme,
            state.active_audio_output.osd_label(),
            bar_val,
            state.volume_osd_anim.target_val,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            accent,
        );
        canvas.reset_draw_transform();
        stack_y += 54;
    } else if let Some((vol, _)) = state.volume_osd {
        render_ingame_volume_osd(
            canvas,
            theme,
            state.active_audio_output.osd_label(),
            vol,
            accent,
        );
        stack_y += 54;
    }
    if let Some((alpha, dy, bar_val)) = state.brightness_osd_anim.sample(now, osd_speed) {
        canvas.set_draw_transform(dy + stack_y, alpha);
        render_osd_bar(
            canvas,
            theme,
            "亮度",
            bar_val,
            state.brightness_osd_anim.target_val,
            card_bg,
            surface,
            txt_main,
            txt_subtle,
            accent,
        );
        canvas.reset_draw_transform();
    }
}

fn render_ingame_toast(canvas: &mut Canvas, theme: &ThemeScheme, msg: &str, accent: u32) {
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let toast_sz = theme.scaled_font(20);
    let tw = canvas.measure_text(toast_sz, msg);
    let box_w = (tw + 48).clamp(220, 720);
    let bx = (SCREEN_W as i32 - box_w) / 2;
    let by = SCREEN_H as i32 - 74;
    canvas.fill_round_rect(bx, by, box_w, 46, 12, with_alpha(card_bg, 240));
    canvas.stroke_round_rect(bx, by, box_w, 46, 12, with_alpha(accent, 195));
    canvas.draw_text_centered(
        SCREEN_W as i32 / 2,
        by + (46 - toast_sz as i32) / 2,
        toast_sz,
        txt_main,
        box_w - 24,
        msg,
    );
}

fn render_fps_capsule(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    fps_val: f32,
    fast_forward: bool,
    ff_speed: u8,
    rewinding: bool,
) {
    let label = if rewinding {
        "REWIND".to_string()
    } else if fast_forward {
        format!("FF {ff_speed}× {:.0} FPS", fps_val)
    } else {
        format!("{:.1} FPS", fps_val)
    };
    let sz = theme.scaled_font(16);
    let tw = canvas.measure_text(sz, &label);
    let bw = (tw + 20).max(88);
    let bh = 28;
    let bx = SCREEN_W as i32 - bw - 14;
    let by = 14;
    canvas.fill_round_rect(bx, by, bw, bh, 8, 0xB80B_0E14);
    canvas.draw_text_centered(
        bx + bw / 2,
        by + (bh - sz as i32) / 2,
        sz,
        0xFFE2_E8F0,
        bw - 8,
        &label,
    );
}

fn render_rewind_indicator(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    accent: u32,
    bar_pct: u8,
    remaining_secs: f32,
) {
    let sz = theme.scaled_font(16);
    let label = "« REWIND";
    let secs_label = format!("{remaining_secs:.1}s");
    let bw = 204;
    let bh = 46;
    let bx = 14;
    let by = 14;
    canvas.fill_round_rect(bx, by, bw, bh, 10, 0xD40B_0E14);
    canvas.stroke_round_rect(bx, by, bw, bh, 10, with_alpha(accent, 210));
    canvas.draw_text(bx + 12, by + 7, sz, accent, 110, label);
    let sw = canvas.measure_text(sz, &secs_label);
    canvas.draw_text(
        bx + bw - 12 - sw,
        by + 7,
        sz,
        0xFFE2_E8F0,
        sw + 6,
        &secs_label,
    );

    let track_x = bx + 12;
    let track_y = by + 31;
    let track_w = bw - 24;
    let track_h = 6;
    canvas.fill_round_rect(track_x, track_y, track_w, track_h, 3, 0x38FF_FFFF);
    let fill_w = ((track_w as u32 * u32::from(bar_pct.min(100))) / 100) as i32;
    if fill_w > 0 {
        canvas.fill_round_rect(
            track_x,
            track_y,
            fill_w.max(6).min(track_w),
            track_h,
            3,
            accent,
        );
    }
}

fn button_label(btn: HotkeyButton) -> &'static str {
    match btn {
        HotkeyButton::Back => "BACK",
        HotkeyButton::Home => "HOME",
        HotkeyButton::Start => "START",
        HotkeyButton::Select => "SELECT",
        HotkeyButton::A => "A",
        HotkeyButton::B => "B",
        HotkeyButton::X => "X",
        HotkeyButton::Y => "Y",
        HotkeyButton::L1 => "L1",
        HotkeyButton::R1 => "R1",
        HotkeyButton::L2 => "L2",
        HotkeyButton::R2 => "R2",
        HotkeyButton::L3 => "L3",
        HotkeyButton::R3 => "R3",
        HotkeyButton::Up => "↑",
        HotkeyButton::Down => "↓",
        HotkeyButton::Left => "←",
        HotkeyButton::Right => "→",
    }
}

fn format_hotkey_trigger(trig: &HotkeyTrigger, modifiers: &[HotkeyButton]) -> String {
    match trig {
        HotkeyTrigger::ShortPress { button } => format!("短按 {}", button_label(*button)),
        HotkeyTrigger::LongPress { button, hold_ms } => {
            format!("长按 {} ({:.1}s)", button_label(*button), *hold_ms as f32 / 1000.0)
        }
        HotkeyTrigger::Hold { button } => format!("按住 {}", button_label(*button)),
        HotkeyTrigger::DoubleTap { button, .. } => format!("双击 {}", button_label(*button)),
        HotkeyTrigger::ModifierCombo { key } => {
            let mods = if modifiers.is_empty() {
                "MOD".to_string()
            } else {
                modifiers
                    .iter()
                    .map(|b| button_label(*b))
                    .collect::<Vec<_>>()
                    .join("/")
            };
            format!("{mods} + {}", button_label(*key))
        }
        HotkeyTrigger::Combo { modifier, key } => {
            format!("{} + {}", button_label(*modifier), button_label(*key))
        }
        HotkeyTrigger::Disabled => "已禁用".to_string(),
    }
}

/// linkSlot-aligned 9-item (or 10-item on 3D scalable platforms) single-page In-Game Pause Menu.
#[allow(clippy::too_many_arguments)]
fn render_pause_menu(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    game_title: &str,
    selected_idx: usize,
    save_slot: u8,
    perf_label: &str,
    render_scale_label: Option<&str>,
    tate_mode: bool,
    disc_info: Option<(usize, usize, &str)>,
    cheat_count: usize,
    guide_count: usize,
    netplay: &NetplayStatus,
    accent: u32,
) {
    let is_light = theme.variant == ThemeVariant::Light;
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_subtle = if is_light { 0xFF4B_5563 } else { 0xFF9B_A5B7 };
    let divider = parse_hex_color(&theme.divider_color, 0xFF26_2E3F);
    let hairline = with_alpha(
        if is_light { 0x0000_0000 } else { 0x00FF_FFFF },
        (theme.hairline_alpha.clamp(0.0, 1.0) * 255.0) as u8,
    );

    // 65% dimmed game backdrop
    let scrim = if is_light { 0xA6F0_ECE4 } else { 0xA607_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let extra_rows = usize::from(render_scale_label.is_some()) + usize::from(disc_info.is_some());
    let mw = 680;
    let row_h = match extra_rows {
        0 => 56,
        1 => 51,
        _ => 47,
    };
    let mh = if extra_rows >= 2 { 706 } else if extra_rows == 1 { 700 } else { 694 };
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;

    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, with_alpha(card_bg, 248));
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(26);
    let sub_sz = theme.scaled_font(17);
    canvas.draw_text_ellipsis(mx + 32, my + 22, title_sz, txt_main, mw - 64, game_title);
    canvas.draw_text(
        mx + 32,
        my + 58,
        sub_sz,
        txt_subtle,
        mw - 64,
        "游戏已暂停 · BACK 继续游戏 · HOME 后台挂起",
    );
    canvas.fill_rect(mx + 28, my + 90, mw - 56, 1, with_alpha(divider, 160));

    let cheat_tag = if cheat_count > 0 {
        format!("{cheat_count} 项 · A 进入 ▶")
    } else {
        "无 .cht 文件".to_string()
    };
    let guide_tag = if guide_count > 0 {
        format!("{guide_count} 份 · A 阅读 ▶")
    } else {
        "无攻略文件".to_string()
    };
    let netplay_tag = match netplay.state {
        NetplayState::Hosting => format!("主机中 · {} 人 ▶", netplay.seats.len().max(1)),
        NetplayState::Connected => {
            let p = netplay.local_seat.map(|s| s + 1).unwrap_or(2);
            let rtt = netplay
                .rtt_ms
                .map(|r| format!("{r}ms"))
                .unwrap_or_else(|| "--".to_string());
            format!("已联机 · P{p} · {rtt} ▶")
        }
        _ => "局域网联机 · A 进入 ▶".to_string(),
    };

    let mut rows: Vec<(&str, String)> = vec![
        ("即时存档相册", format!("槽位 {save_slot} · A 进入 ▶")),
        ("性能模式", format!("◀  {perf_label}  ▶")),
    ];
    if let Some(s_lbl) = render_scale_label {
        rows.push(("渲染分辨率", format!("◀  {s_lbl}  ▶")));
    }
    rows.push((
        "竖屏旋转 (TATE)",
        format!("◀  {}  ▶", if tate_mode { "逆时针 90°" } else { "关闭" }),
    ));
    if let Some((cur, total, lbl)) = disc_info {
        rows.push(("切换光盘", format!("◀  {cur}/{total} · {lbl}  ▶")));
    }
    rows.push(("金手指", cheat_tag));
    rows.push(("查看攻略", guide_tag));
    rows.push(("联机", netplay_tag));
    rows.push(("快捷键一览", "查看 / X 改键 ▶".to_string()));
    rows.push(("重新开始游戏", "重置当前游戏".to_string()));
    rows.push(("退出游戏", "保存并返回主界面".to_string()));

    let row_count = rows.len();
    let start_y = my + 102;
    let lbl_sz = theme.scaled_font(23);
    let val_sz = theme.scaled_font(18);
    let danger = 0xFFEF_4444;

    for (idx, (label, value)) in rows.iter().enumerate() {
        let ry = start_y + idx as i32 * row_h;
        let selected = idx == selected_idx;
        let is_exit = idx == row_count - 1;
        if selected {
            let fill = if is_exit {
                with_alpha(danger, 36)
            } else {
                surface
            };
            canvas.fill_round_rect(mx + 26, ry, mw - 52, row_h - 8, 12, fill);
            canvas.stroke_round_rect(
                mx + 26,
                ry,
                mw - 52,
                row_h - 8,
                12,
                if is_exit { with_alpha(danger, 160) } else { hairline },
            );
            let bar_col = if is_exit { danger } else { accent };
            canvas.fill_round_rect(mx + 32, ry + 10, 5, row_h - 28, 3, bar_col);
        }
        let lcol = if is_exit {
            if selected {
                0xFFFF_7A7A
            } else {
                with_alpha(danger, 210)
            }
        } else if selected {
            txt_main
        } else {
            txt_subtle
        };
        let vcol = if selected {
            if is_exit { 0xFFFF_7A7A } else { accent }
        } else {
            txt_subtle
        };
        let ty = ry + (row_h - 8 - lbl_sz as i32) / 2;
        canvas.draw_text(mx + 50, ty, lbl_sz, lcol, 280, label);
        let vw = canvas.measure_text(val_sz, value);
        let vy = ry + (row_h - 8 - val_sz as i32) / 2;
        canvas.draw_text(mx + mw - 46 - vw, vy, val_sz, vcol, vw + 8, value);
    }

    canvas.fill_rect(mx + 28, my + mh - 56, mw - 56, 1, with_alpha(divider, 140));
    let foot_sz = theme.scaled_font(17);
    canvas.draw_text_centered(
        mx + mw / 2,
        my + mh - 42,
        foot_sz,
        txt_subtle,
        mw - 56,
        "[↑↓] 选择   [A] 确认   [B / BACK] 继续游戏",
    );
}

/// Full-width Save-State Gallery subpage (`880×610px`, slots 0..=9 + thumbnail preview).
#[allow(clippy::too_many_arguments)]
fn render_save_gallery(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    game_title: &str,
    selected_slot: u8,
    slot_exists: &[bool; 10],
    preview: &SlotPreviewInfo,
    auto_inc: bool,
    accent: u32,
) {
    let is_light = theme.variant == ThemeVariant::Light;
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_subtle = if is_light { 0xFF4B_5563 } else { 0xFF9B_A5B7 };
    let divider = parse_hex_color(&theme.divider_color, 0xFF26_2E3F);
    let hairline = with_alpha(
        if is_light { 0x0000_0000 } else { 0x00FF_FFFF },
        (theme.hairline_alpha.clamp(0.0, 1.0) * 255.0) as u8,
    );

    let scrim = if is_light { 0xB8F0_ECE4 } else { 0xBC07_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let mw = 880;
    let mh = 610;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, with_alpha(card_bg, 248));
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(26);
    let sub_sz = theme.scaled_font(17);
    let title = format!("即时存档相册 · {game_title}");
    canvas.draw_text_ellipsis(mx + 30, my + 20, title_sz, txt_main, mw - 60, &title);
    canvas.draw_text(
        mx + 30,
        my + 54,
        sub_sz,
        txt_subtle,
        mw - 60,
        &format!(
            "[A] 读取  [X] 保存  [Y] 删除  [L1] 撤存档  [R1] 撤读档  [SEL] 自动递增:{}",
            if auto_inc { "开" } else { "关" }
        ),
    );
    canvas.fill_rect(mx + 28, my + 84, mw - 56, 1, with_alpha(divider, 160));

    // Left column: 10 slots (single page, zero scroll)
    let list_w = 390;
    let row_h = 47;
    let start_y = my + 98;
    let lbl_sz = theme.scaled_font(20);
    let val_sz = theme.scaled_font(17);

    for slot in 0..10u8 {
        let ry = start_y + slot as i32 * row_h;
        let selected = slot == selected_slot;
        let has = slot_exists[slot as usize];
        if selected {
            canvas.fill_round_rect(mx + 28, ry, list_w, row_h - 6, 10, surface);
            canvas.stroke_round_rect(mx + 28, ry, list_w, row_h - 6, 10, hairline);
            canvas.fill_round_rect(mx + 34, ry + 8, 4, row_h - 22, 2, accent);
        }
        let ty = ry + (row_h - 6 - lbl_sz as i32) / 2;
        let lcol = if selected { txt_main } else { txt_subtle };
        let label = format!("槽位 {slot}");
        canvas.draw_text(mx + 50, ty, lbl_sz, lcol, 160, &label);
        let status = if has { "已有存档" } else { "空" };
        let scol = if has {
            if selected { accent } else { txt_main }
        } else {
            txt_subtle
        };
        let sw = canvas.measure_text(val_sz, status);
        let vy = ry + (row_h - 6 - val_sz as i32) / 2;
        canvas.draw_text(mx + 28 + list_w - 18 - sw, vy, val_sz, scol, sw + 8, status);
    }

    // Right column: Large thumbnail preview + metadata
    let px = mx + 28 + list_w + 24;
    let pw = mw - 28 - list_w - 24 - 28;
    let py = start_y;
    let ph = mh - 128;
    canvas.fill_round_rect(px, py, pw, ph, 14, with_alpha(surface, 210));
    canvas.stroke_round_rect(px, py, pw, ph, 14, hairline);

    let thumb_box_w = 336;
    let thumb_box_h = 252;
    let tx = px + (pw - thumb_box_w) / 2;
    let ty = py + 24;
    canvas.fill_round_rect(tx, ty, thumb_box_w, thumb_box_h, 12, 0xFF0A_0D12);
    canvas.stroke_round_rect(tx, ty, thumb_box_w, thumb_box_h, 12, hairline);

    if let Some(img) = &preview.thumb {
        canvas.draw_image_fit(img, tx, ty, thumb_box_w, thumb_box_h);
    } else {
        let placeholder = if preview.has_state { "无预览图" } else { "空槽位" };
        let ph_sz = theme.scaled_font(22);
        canvas.draw_text_centered(
            tx + thumb_box_w / 2,
            ty + (thumb_box_h - ph_sz as i32) / 2,
            ph_sz,
            txt_subtle,
            thumb_box_w - 24,
            placeholder,
        );
    }

    let info_y = ty + thumb_box_h + 24;
    let slot_hdr = format!("存档槽位 {selected_slot}");
    let hdr_sz = theme.scaled_font(24);
    canvas.draw_text_centered(px + pw / 2, info_y, hdr_sz, txt_main, pw - 24, &slot_hdr);

    let meta_sz = theme.scaled_font(18);
    if preview.has_state {
        let mtime_txt = preview.mtime_label.as_deref().unwrap_or("时间未知");
        let size_txt = preview.size_label.as_deref().unwrap_or("--");
        canvas.draw_text_centered(
            px + pw / 2,
            info_y + 40,
            meta_sz,
            txt_subtle,
            pw - 24,
            mtime_txt,
        );
        canvas.draw_text_centered(
            px + pw / 2,
            info_y + 72,
            meta_sz,
            accent,
            pw - 24,
            size_txt,
        );
    } else {
        canvas.draw_text_centered(
            px + pw / 2,
            info_y + 42,
            meta_sz,
            txt_subtle,
            pw - 24,
            "按 X 将当前画面保存到此槽位",
        );
    }
}

fn render_cheat_submenu(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    game_title: &str,
    cheat_set: &CheatSet,
    selected_idx: usize,
    core_supported: bool,
    accent: u32,
) {
    let is_light = theme.variant == ThemeVariant::Light;
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_subtle = if is_light { 0xFF4B_5563 } else { 0xFF9B_A5B7 };
    let divider = parse_hex_color(&theme.divider_color, 0xFF26_2E3F);
    let hairline = with_alpha(
        if is_light { 0x0000_0000 } else { 0x00FF_FFFF },
        (theme.hairline_alpha.clamp(0.0, 1.0) * 255.0) as u8,
    );

    let scrim = if is_light { 0xB8F0_ECE4 } else { 0xBC07_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let mw = 760;
    let mh = 580;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, with_alpha(card_bg, 248));
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(26);
    let sub_sz = theme.scaled_font(17);
    let title = format!("金手指 · {game_title}");
    canvas.draw_text_ellipsis(mx + 28, my + 20, title_sz, txt_main, mw - 56, &title);
    let hint = if core_supported {
        "[A] 切换启用/禁用   [B] 保存并返回菜单   [BACK] 返回游戏"
    } else {
        "当前核心未导出金手指接口（仍可编辑 .cht）· [B] 返回"
    };
    canvas.draw_text(mx + 28, my + 54, sub_sz, txt_subtle, mw - 56, hint);
    canvas.fill_rect(mx + 28, my + 84, mw - 56, 1, with_alpha(divider, 160));

    let max_visible = 9usize;
    let total = cheat_set.entries.len();
    let start = if total <= max_visible || selected_idx < max_visible / 2 {
        0
    } else {
        (selected_idx - max_visible / 2).min(total - max_visible)
    };
    let end = (start + max_visible).min(total);
    let row_h = 50;
    let start_y = my + 98;
    let lbl_sz = theme.scaled_font(21);

    for (vis_i, idx) in (start..end).enumerate() {
        let entry = &cheat_set.entries[idx];
        let ry = start_y + vis_i as i32 * row_h;
        let selected = idx == selected_idx;
        if selected {
            canvas.fill_round_rect(mx + 24, ry, mw - 48, row_h - 6, 10, surface);
            canvas.stroke_round_rect(mx + 24, ry, mw - 48, row_h - 6, 10, hairline);
            canvas.fill_round_rect(mx + 30, ry + 8, 4, row_h - 22, 2, accent);
        }
        let ty = ry + (row_h - 6 - lbl_sz as i32) / 2;
        let lcol = if selected { txt_main } else { txt_subtle };
        canvas.draw_text_ellipsis(mx + 46, ty, lbl_sz, lcol, mw - 180, &entry.desc);
        let status = if entry.enabled { "已启用" } else { "关闭" };
        let scol = if entry.enabled { accent } else { txt_subtle };
        let sw = canvas.measure_text(lbl_sz, status);
        canvas.draw_text(mx + mw - 42 - sw, ty, lbl_sz, scol, sw + 8, status);
    }
}

fn render_netplay_submenu(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    game_title: &str,
    status: &NetplayStatus,
    rooms: &[DiscoveredRoom],
    selected_idx: usize,
    accent: u32,
) {
    let is_light = theme.variant == ThemeVariant::Light;
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_subtle = if is_light { 0xFF4B_5563 } else { 0xFF9B_A5B7 };
    let divider = parse_hex_color(&theme.divider_color, 0xFF26_2E3F);
    let hairline = with_alpha(
        if is_light { 0x0000_0000 } else { 0x00FF_FFFF },
        (theme.hairline_alpha.clamp(0.0, 1.0) * 255.0) as u8,
    );

    let scrim = if is_light { 0xB8F0_ECE4 } else { 0xBC07_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let mw = 760;
    let mh = 560;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, with_alpha(card_bg, 248));
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(26);
    let sub_sz = theme.scaled_font(18);
    let title = format!("局域网联机 · {game_title}");
    canvas.draw_text_ellipsis(mx + 30, my + 20, title_sz, txt_main, mw - 60, &title);

    let status_line = match status.state {
        NetplayState::Hosting => format!(
            "状态：主机房间已开启 · 端口 {} · 已连 {} 人",
            status.tcp_port,
            status.seats.len().max(1)
        ),
        NetplayState::Connected => {
            let p = status.local_seat.map(|s| s + 1).unwrap_or(2);
            let rtt = status
                .rtt_ms
                .map(|r| format!("{r}ms"))
                .unwrap_or_else(|| "--".to_string());
            format!(
                "状态：已加入房间 · 席位 P{p} · RTT {rtt} · {} 人",
                status.seats.len().max(1)
            )
        }
        _ => "状态：未联机 · 同一 Wi-Fi / 热点下可自动发现房间".to_string(),
    };
    canvas.draw_text_ellipsis(mx + 30, my + 56, sub_sz, accent, mw - 60, &status_line);
    canvas.fill_rect(mx + 28, my + 90, mw - 56, 1, with_alpha(divider, 160));

    let lbl_sz = theme.scaled_font(21);
    let val_sz = theme.scaled_font(17);
    let row_h = 56;
    let start_y = my + 108;
    let active = !matches!(status.state, NetplayState::Idle);

    if active {
        let danger = 0xFFEF_4444;
        canvas.fill_round_rect(mx + 28, start_y, mw - 56, row_h - 6, 12, with_alpha(danger, 38));
        canvas.stroke_round_rect(
            mx + 28,
            start_y,
            mw - 56,
            row_h - 6,
            12,
            with_alpha(danger, 170),
        );
        canvas.fill_round_rect(mx + 34, start_y + 9, 4, row_h - 24, 2, danger);
        let ty = start_y + (row_h - 6 - lbl_sz as i32) / 2;
        canvas.draw_text(mx + 50, ty, lbl_sz, 0xFFFF_7A7A, 320, "断开当前联机");
        let hint = "按 A 断开";
        let hw = canvas.measure_text(val_sz, hint);
        canvas.draw_text(mx + mw - 44 - hw, ty + 2, val_sz, 0xFFFF_7A7A, hw + 8, hint);

        let info_y = start_y + 82;
        let room_info = format!(
            "房间号：{}   ·   模式：{:?}   ·   同步帧：{}",
            if status.room_id.is_empty() {
                "LAN"
            } else {
                &status.room_id
            },
            status.mode,
            status.frame
        );
        canvas.draw_text_ellipsis(mx + 34, info_y, sub_sz, txt_main, mw - 68, &room_info);
        if !status.last_event.is_empty() {
            canvas.draw_text_ellipsis(
                mx + 34,
                info_y + 36,
                val_sz,
                txt_subtle,
                mw - 68,
                &format!("最近事件：{}", status.last_event),
            );
        }
    } else {
        let mut items: Vec<(String, String)> = vec![
            ("创建主机房间".to_string(), "Lockstep 帧同步 · A 开启".to_string()),
            (
                "刷新局域网房间".to_string(),
                format!("当前发现 {} 个", rooms.len()),
            ),
        ];
        for r in rooms.iter().take(5) {
            items.push((
                format!("{} · {}", r.beacon.host_name, r.beacon.game_title),
                format!(
                    "{}/{} 人 · {} · A 加入",
                    r.beacon.players_count, r.beacon.max_players, r.host_ip
                ),
            ));
        }
        for (idx, (label, value)) in items.iter().enumerate() {
            let ry = start_y + idx as i32 * row_h;
            let selected = idx == selected_idx;
            if selected {
                canvas.fill_round_rect(mx + 28, ry, mw - 56, row_h - 6, 12, surface);
                canvas.stroke_round_rect(mx + 28, ry, mw - 56, row_h - 6, 12, hairline);
                canvas.fill_round_rect(mx + 34, ry + 9, 4, row_h - 24, 2, accent);
            }
            let ty = ry + (row_h - 6 - lbl_sz as i32) / 2;
            let lcol = if selected { txt_main } else { txt_subtle };
            let vcol = if selected { accent } else { txt_subtle };
            canvas.draw_text_ellipsis(mx + 50, ty, lbl_sz, lcol, 340, label);
            let vw = canvas.measure_text(val_sz, value);
            let vy = ry + (row_h - 6 - val_sz as i32) / 2;
            canvas.draw_text(mx + mw - 44 - vw, vy, val_sz, vcol, vw + 8, value);
        }
    }

    canvas.fill_rect(mx + 28, my + mh - 54, mw - 56, 1, with_alpha(divider, 140));
    let foot_sz = theme.scaled_font(17);
    canvas.draw_text_centered(
        mx + mw / 2,
        my + mh - 40,
        foot_sz,
        txt_subtle,
        mw - 56,
        "[↑↓] 选择   [A] 确认   [B] 返回暂停菜单   [BACK] 返回游戏",
    );
}

fn render_hotkey_overview_submenu(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    cfg: &HotkeyConfig,
    accent: u32,
) {
    let is_light = theme.variant == ThemeVariant::Light;
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_subtle = if is_light { 0xFF4B_5563 } else { 0xFF9B_A5B7 };
    let divider = parse_hex_color(&theme.divider_color, 0xFF26_2E3F);
    let hairline = with_alpha(
        if is_light { 0x0000_0000 } else { 0x00FF_FFFF },
        (theme.hairline_alpha.clamp(0.0, 1.0) * 255.0) as u8,
    );

    let scrim = if is_light { 0xB8F0_ECE4 } else { 0xBC07_090E };
    canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, scrim);

    let mw = 780;
    let mh = 648;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, with_alpha(card_bg, 248));
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(26);
    let sub_sz = theme.scaled_font(17);
    canvas.draw_text(mx + 30, my + 20, title_sz, txt_main, mw - 60, "快捷键一览");
    canvas.draw_text(
        mx + 30,
        my + 54,
        sub_sz,
        txt_subtle,
        mw - 60,
        "长按电源键弹出关机菜单 · 按 X 进入按键与快捷键自定义",
    );
    canvas.fill_rect(mx + 28, my + 84, mw - 56, 1, with_alpha(divider, 160));

    let mods = &cfg.modifiers;
    let rows: [(&str, String); 14] = [
        ("呼出/关闭游戏菜单", format_hotkey_trigger(&cfg.pause_menu, mods)),
        ("保存并退出游戏", format_hotkey_trigger(&cfg.exit_game, mods)),
        ("挂起回主界面 (0ms)", format_hotkey_trigger(&cfg.suspend_home, mods)),
        ("快速即时存档", format_hotkey_trigger(&cfg.quick_save, mods)),
        ("快速即时读档", format_hotkey_trigger(&cfg.quick_load, mods)),
        (
            "切换存档槽位",
            format!(
                "{} / {}",
                format_hotkey_trigger(&cfg.slot_prev, mods),
                format_hotkey_trigger(&cfg.slot_next, mods)
            ),
        ),
        (
            "按住快进 / 锁定快进",
            format!(
                "{} / {}",
                format_hotkey_trigger(&cfg.fast_forward_hold, mods),
                format_hotkey_trigger(&cfg.fast_forward, mods)
            ),
        ),
        ("按住时光回溯", format_hotkey_trigger(&cfg.rewind, mods)),
        ("切换画面比例", format_hotkey_trigger(&cfg.aspect_cycle, mods)),
        ("快捷打开攻略", format_hotkey_trigger(&cfg.open_guide, mods)),
        ("切换 FPS 显示", format_hotkey_trigger(&cfg.toggle_fps, mods)),
        ("实时画面预览", format_hotkey_trigger(&cfg.shader_panel, mods)),
        ("游戏内截图", format_hotkey_trigger(&cfg.screenshot, mods)),
        (
            "调节屏幕亮度",
            format!(
                "{} + 音量+ / 音量-",
                if mods.is_empty() {
                    "HOME".to_string()
                } else {
                    mods.iter()
                        .map(|b| button_label(*b))
                        .collect::<Vec<_>>()
                        .join("/")
                }
            ),
        ),
    ];

    let row_h = 34;
    let start_y = my + 92;
    let lbl_sz = theme.scaled_font(19);
    let val_sz = theme.scaled_font(18);
    for (idx, (label, combo)) in rows.iter().enumerate() {
        let ry = start_y + idx as i32 * row_h;
        if idx % 2 == 0 {
            canvas.fill_round_rect(mx + 28, ry, mw - 56, row_h - 4, 8, with_alpha(surface, 130));
        }
        let ty = ry + (row_h - 4 - lbl_sz as i32) / 2;
        canvas.draw_text(mx + 44, ty, lbl_sz, txt_main, 300, label);
        let vw = canvas.measure_text(val_sz, combo);
        let vy = ry + (row_h - 4 - val_sz as i32) / 2;
        canvas.draw_text(mx + mw - 44 - vw, vy, val_sz, accent, vw + 8, combo);
    }

    canvas.fill_rect(mx + 28, my + mh - 54, mw - 56, 1, with_alpha(divider, 140));
    let foot_sz = theme.scaled_font(17);
    canvas.draw_text_centered(
        mx + mw / 2,
        my + mh - 40,
        foot_sz,
        txt_subtle,
        mw - 56,
        "[X] 自定义改键与快捷键   [B] 返回暂停菜单   [BACK] 返回游戏",
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_tf_card_sram_and_state0_paths() {
        let saves = Path::new("/mnt/sdcard/Saves");
        let rom = Path::new("/mnt/sdcard/Roms/GBA/釉色最终完美汉化版.gba");
        let (srm, st0) = rom_save_paths(saves, "gba", rom);
        assert_eq!(
            srm,
            PathBuf::from("/mnt/sdcard/Roms/GBA/釉色最终完美汉化版.srm")
        );
        assert_eq!(
            st0,
            PathBuf::from("/mnt/sdcard/Saves/gba/釉色最终完美汉化版.state0")
        );
    }

    #[test]
    fn find_bezel_path_honors_per_game_platform_pref_and_off() {
        let root = std::env::temp_dir().join(format!("fluxui_bezel_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let plat_dir = root.join("gba");
        fs::create_dir_all(&plat_dir).unwrap();
        fs::write(plat_dir.join("sp_silver.png"), b"PNG").unwrap();
        fs::write(plat_dir.join("sp_black.png"), b"PNG").unwrap();
        fs::write(root.join("gba.png"), b"PNG").unwrap();

        let list = discover_platform_bezels(&root, "gba");
        assert_eq!(list, vec!["sp_black.png", "sp_silver.png"]);

        let rom = Path::new("/mnt/sdcard/Games/GBA/Metroid.gba");
        // Default auto falls back to <platform_id>.png
        assert_eq!(
            find_bezel_path(&root, None, "gba", rom, None),
            Some(root.join("gba.png"))
        );
        // Platform pref picks specific bezel inside Bezels/gba/
        assert_eq!(
            find_bezel_path(&root, None, "gba", rom, Some("sp_silver.png")),
            Some(plat_dir.join("sp_silver.png"))
        );
        // "off" disables bezel for this platform
        assert_eq!(find_bezel_path(&root, None, "gba", rom, Some("off")), None);

        // Per-game override wins over platform pref
        fs::write(plat_dir.join("Metroid.png"), b"PNG").unwrap();
        assert_eq!(
            find_bezel_path(&root, None, "gba", rom, Some("sp_silver.png")),
            Some(plat_dir.join("Metroid.png"))
        );

        // Symmetric mode folders (`Bezels/integer/` & `Bezels/fit/`):
        // per-game overrides, multi-style lists, and platform defaults auto-match the active mode.
        let int_dir = root.join("integer");
        let int_gba = int_dir.join("gba");
        let fit_dir = root.join("fit");
        let fit_gba = fit_dir.join("gba");
        fs::create_dir_all(&int_gba).unwrap();
        fs::create_dir_all(&fit_gba).unwrap();
        fs::write(int_dir.join("gba.png"), b"PNG").unwrap();
        fs::write(int_dir.join("fc.png"), b"PNG").unwrap();
        fs::write(int_gba.join("classic.png"), b"PNG").unwrap();
        fs::write(int_gba.join("Zelda.png"), b"PNG").unwrap();
        fs::write(fit_dir.join("gba.png"), b"PNG").unwrap();
        fs::write(fit_gba.join("classic.png"), b"PNG").unwrap();
        fs::write(fit_gba.join("wide_alt.png"), b"PNG").unwrap();

        let fit_list = discover_platform_bezels_for_aspect(&root, "gba", AspectMode::AspectFit);
        assert_eq!(fit_list, vec!["classic.png", "wide_alt.png"]);
        let int_list = discover_platform_bezels_for_aspect(&root, "gba", AspectMode::Integer);
        assert!(int_list.contains(&"classic.png".to_string()));
        assert!(int_list.contains(&"sp_black.png".to_string()));
        assert!(discover_platform_bezels_for_aspect(&root, "gba", AspectMode::Full).is_empty());

        let gba_other = Path::new("/mnt/sdcard/Games/GBA/Kirby.gba");
        let gba_zelda = Path::new("/mnt/sdcard/Games/GBA/Zelda.gba");
        let fc_rom = Path::new("/mnt/sdcard/Games/FC/Mario.nes");

        // Platform defaults follow active mode folder
        assert_eq!(
            find_bezel_path_for_aspect(&root, None, "gba", gba_other, None, AspectMode::AspectFit),
            Some(fit_dir.join("gba.png"))
        );
        assert_eq!(
            find_bezel_path_for_aspect(&root, None, "gba", gba_other, None, AspectMode::Integer),
            Some(int_dir.join("gba.png"))
        );
        assert_eq!(
            find_bezel_path_for_aspect(&root, None, "gba", gba_other, None, AspectMode::Full),
            None
        );

        // Matching style name auto-switches across modes; integer-only style falls back to fit default
        assert_eq!(
            find_bezel_path_for_aspect(
                &root,
                None,
                "gba",
                gba_other,
                Some("classic.png"),
                AspectMode::AspectFit
            ),
            Some(fit_gba.join("classic.png"))
        );
        assert_eq!(
            find_bezel_path_for_aspect(
                &root,
                None,
                "gba",
                gba_other,
                Some("sp_silver.png"),
                AspectMode::AspectFit
            ),
            Some(fit_dir.join("gba.png"))
        );

        // Per-game override is isolated per mode (`integer/gba/Zelda.png` doesn't leak into AspectFit)
        assert_eq!(
            find_bezel_path_for_aspect(&root, None, "gba", gba_zelda, None, AspectMode::Integer),
            Some(int_gba.join("Zelda.png"))
        );
        assert_eq!(
            find_bezel_path_for_aspect(&root, None, "gba", gba_zelda, None, AspectMode::AspectFit),
            Some(fit_dir.join("gba.png"))
        );
        fs::write(fit_gba.join("Zelda.png"), b"PNG").unwrap();
        assert_eq!(
            find_bezel_path_for_aspect(&root, None, "gba", gba_zelda, None, AspectMode::AspectFit),
            Some(fit_gba.join("Zelda.png"))
        );

        // 4:3 consoles (FC) stay uncropped full-screen in AspectFit and use integer/fc.png in Integer
        assert_eq!(
            find_bezel_path_for_aspect(&root, None, "fc", fc_rom, None, AspectMode::AspectFit),
            None
        );
        assert_eq!(
            find_bezel_path_for_aspect(&root, None, "fc", fc_rom, None, AspectMode::Integer),
            Some(int_dir.join("fc.png"))
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn prepares_wayland_bezel_raw_fxbz_and_detects_transparent_hole() {
        let root = std::env::temp_dir().join(format!(
            "fluxui_wayland_bezel_raw_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        // Build a synthetic 256×192 RGBA PNG (1/4 of 1024×768) with a transparent hole at (8, 5, 240, 136).
        let w = 256usize;
        let h = 192usize;
        let mut rgba = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let off = (y * w + x) * 4;
                let in_hole = (8..248).contains(&x) && (5..141).contains(&y);
                if in_hole {
                    rgba[off..off + 4].copy_from_slice(&[0, 0, 0, 0]);
                } else {
                    rgba[off..off + 4].copy_from_slice(&[0x12, 0x34, 0x56, 0xFF]);
                }
            }
        }
        let png_path = root.join("psp_test.png");
        {
            let file = fs::File::create(&png_path).unwrap();
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(&rgba).unwrap();
        }

        let raw_path = root.join("flux-bezel.rgba");
        let hole = prepare_wayland_bezel_raw(&png_path, &raw_path)
            .expect("prepare_wayland_bezel_raw succeeded")
            .expect("transparent hole detected");

        assert_eq!(hole.x, 32);
        assert_eq!(hole.y, 20);
        assert_eq!(hole.w, 960);
        assert_eq!(hole.h, 544);
        assert_eq!(hole.canvas_w, SCREEN_W);
        assert_eq!(hole.canvas_h, SCREEN_H);

        let bytes = fs::read(&raw_path).unwrap();
        assert_eq!(bytes.len(), 16 + SCREEN_W * SCREEN_H * 4);
        assert_eq!(&bytes[0..4], b"FXBZ");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), SCREEN_W as u32);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), SCREEN_H as u32);
        assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), 0);
        // Top-left corner pixel is opaque (0x12, 0x34, 0x56, 0xFF)
        assert_eq!(&bytes[16..20], &[0x12, 0x34, 0x56, 0xFF]);
        // Center of hole (512, 292) is fully transparent
        let hole_px = 16 + (292 * SCREEN_W + 512) * 4;
        assert_eq!(bytes[hole_px + 3], 0);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pause_menu_has_eight_linkslot_items_and_renders_cleanly() {
        assert_eq!(PAUSE_MENU_COUNT, 9);
        let mut canvas = Canvas::new();
        let theme = ThemeScheme::editorial_dark();
        let np = NetplayStatus::default();
        render_pause_menu(
            &mut canvas,
            &theme,
            "釉色最终完美汉化版",
            0,
            2,
            "跟随平台 (省电)",
            None,
            false,
            None,
            3,
            1,
            &np,
            0xFF4B_5EAA,
        );
        render_pause_menu(
            &mut canvas,
            &theme,
            "Crazy Taxi",
            2,
            0,
            "性能",
            Some("2x 高清"),
            true,
            Some((1, 2, "Disc 1")),
            0,
            0,
            &np,
            0xFFE6_7E22,
        );
        let preview = SlotPreviewInfo {
            has_state: true,
            size_label: Some("412 KB".into()),
            mtime_label: Some("2026-12-17 14:30".into()),
            thumb: None,
        };
        let slot_exists = [true, false, true, false, false, false, false, false, false, false];
        render_save_gallery(
            &mut canvas,
            &theme,
            "釉色最终完美汉化版",
            2,
            &slot_exists,
            &preview,
            false,
            0xFF4B_5EAA,
        );
        render_netplay_submenu(&mut canvas, &theme, "釉色最终完美汉化版", &np, &[], 0, 0xFF4B_5EAA);
        render_hotkey_overview_submenu(&mut canvas, &theme, &HotkeyConfig::default(), 0xFF4B_5EAA);
        render_fps_capsule(&mut canvas, &theme, 59.7, false, 4, false);
        render_rewind_indicator(&mut canvas, &theme, 0xFF4B_5EAA, 72, 14.5);
        render_ingame_volume_osd(&mut canvas, &theme, "扬声器音量", 75, 0xFF4B_5EAA);
        render_ingame_toast(&mut canvas, &theme, "即时存档已保存 (槽位 0)", 0xFF4B_5EAA);
        assert_eq!(canvas.pixels.len(), SCREEN_W * SCREEN_H);
    }

    #[test]
    fn live_display_panel_items_and_rendering_work_for_gb_and_non_gb() {
        let gba_items = display_panel_items("gba");
        assert_eq!(gba_items.len(), 8);
        assert!(gba_items.contains(&DisplayPanelItem::TateRotate));
        assert!(!gba_items.contains(&DisplayPanelItem::GbPalette));
        let gb_items = display_panel_items("gb");
        assert_eq!(gb_items.len(), 9);
        assert!(gb_items.contains(&DisplayPanelItem::GbPalette));

        let avail = vec!["sp_black.png".to_string()];
        assert_eq!(format_panel_bezel_label(false, None, &avail), "关闭");
        assert_eq!(format_panel_bezel_label(true, Some("off"), &avail), "关闭");
        assert_eq!(format_panel_bezel_label(true, None, &avail), "自动");
        assert_eq!(
            format_panel_bezel_label(true, Some("sp_black.png"), &avail),
            "sp_black"
        );
        assert_eq!(
            format_panel_bezel_label(true, Some("integer_only.png"), &avail),
            "自动"
        );

        let mut canvas = Canvas::new();
        let theme = ThemeScheme::editorial_dark();
        let view = DisplayPanelView {
            items: &gb_items,
            selected_row: 6,
            scroll: 2,
            peek_hidden: false,
            filter: flux_libretro::VideoFilter::FourPass,
            blend: flux_libretro::FrameBlend::Ghosting,
            lcd_response: flux_libretro::LcdResponse::Dmg,
            aspect: AspectMode::SmartInteger,
            tate_mode: false,
            bezel_label: "sp_black",
            reflective_bezel: true,
            handheld_color: flux_mod::HandheldColorMode::Auto,
            gb_palette: flux_mod::GbPalette::DmgGreen,
            blue_light: flux_mod::BlueLightFilter::Light,
        };
        render_shader_panel_overlay(&mut canvas, &theme, 0xFF38_BDF8, &view);
        let peek_view = DisplayPanelView { peek_hidden: true, ..view };
        render_shader_panel_overlay(&mut canvas, &theme, 0xFF38_BDF8, &peek_view);
        assert_eq!(canvas.pixels.len(), SCREEN_W * SCREEN_H);
    }

    #[test]
    fn thumbnail_scales_proportionally_and_roundtrips_png_with_missing_fallback() {
        let root = std::env::temp_dir().join(format!("fluxui_thumb_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let state_path = root.join("pokemon.state0");
        let thumb_path = rom_save_state_thumb_path(&state_path);
        assert_eq!(thumb_path, root.join("pokemon.state0.png"));

        let mut cache: [Option<Option<DecodedImage>>; 10] = Default::default();
        let empty = load_slot_preview(&state_path, 0, &mut cache);
        assert!(!empty.has_state);
        assert!(empty.thumb.is_none());

        fs::write(&state_path, b"STATE_BYTES").unwrap();
        let no_png = load_slot_preview(&state_path, 0, &mut cache);
        assert!(no_png.has_state);
        assert!(no_png.thumb.is_none());
        assert_eq!(no_png.size_label.as_deref(), Some("11 B"));

        let frame = vec![0xFF33_6699; 480 * 320];
        save_frame_thumbnail_png(&frame, 480, 320, &thumb_path).unwrap();
        cache[0] = None;
        let with_png = load_slot_preview(&state_path, 0, &mut cache);
        assert!(with_png.has_state);
        let decoded = with_png.thumb.expect("thumbnail decoded");
        assert_eq!((decoded.width, decoded.height), (240, 160));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn direct_libretro_denylist_blocks_unstable_and_hw_render_cores() {
        // PCE / PCECD (beetle_pce_fast) and MAME 2003-Plus now run cleanly in-process
        // after implementing env 65/66 (content_info_override / game_info_ext) and env 27 (log_cb).
        assert!(!should_skip_direct_core(
            "pce",
            "beetle_pce_fast_libretro.so",
            Path::new("/run/emmc-sys/usr/lib/libretro/beetle_pce_fast_libretro.so"),
            Path::new("/mnt/sdcard/Roms/PCE/Soldier Blade (USA).pce"),
        ));
        assert!(!should_skip_direct_core(
            "pcecd",
            "beetle_pce_fast_libretro.so",
            Path::new("/run/emmc-sys/usr/lib/libretro/beetle_pce_fast_libretro.so"),
            Path::new("/mnt/sdcard/Roms/PCECD/DraculaX.cue"),
        ));
        assert!(!should_skip_direct_core(
            "mame",
            "fbalpha2012_libretro.so",
            Path::new("/run/emmc-sys/usr/lib/libretro/fbalpha2012_libretro.so"),
            Path::new("/mnt/sdcard/Roms/MAME/ddonpach.zip"),
        ));
        assert!(!should_skip_direct_core(
            "mame",
            "mame2003_plus_libretro.so",
            Path::new("/run/emmc-sys/usr/lib/libretro/mame2003_plus_libretro.so"),
            Path::new("/mnt/sdcard/Roms/MAME/ddonpach.zip"),
        ));
        // Stock eMMC fbneo_libretro.so (GLIBC_2.40) falls back to RetroArch,
        // while a TF-card GLIBC_2.39 override in /mnt/sdcard/Cores is allowed direct.
        assert!(should_skip_direct_core(
            "fbneo",
            "fbneo_libretro.so",
            Path::new("/run/emmc-sys/usr/lib/libretro/fbneo_libretro.so"),
            Path::new("/mnt/sdcard/Roms/FBNEO/sfiii3.zip"),
        ));
        assert!(!should_skip_direct_core(
            "fbneo",
            "fbneo_libretro.so",
            Path::new("/mnt/sdcard/Cores/fbneo_libretro.so"),
            Path::new("/mnt/sdcard/Roms/FBNEO/sfiii3.zip"),
        ));
        assert!(should_skip_direct_core(
            "neogeo",
            "fbneo_libretro",
            Path::new("/run/emmc-sys/usr/lib/libretro/fbneo_libretro.so"),
            Path::new("/mnt/sdcard/Roms/NEOGEO/mslug3.zip"),
        ));
        assert!(!should_skip_direct_core(
            "neogeo",
            "fbneo_libretro",
            Path::new("/mnt/sdcard/Cores/fbneo_libretro.so"),
            Path::new("/mnt/sdcard/Roms/NEOGEO/mslug3.zip"),
        ));
        // mupen64plus_next_libretro.so remains on RetroArch pending Phase 2c GLideN64/Mali-G52 fix.
        assert!(should_skip_direct_core(
            "n64",
            "mupen64plus_next_libretro.so",
            Path::new("/run/emmc-sys/usr/lib/libretro/mupen64plus_next_libretro.so"),
            Path::new("/mnt/sdcard/Roms/N64/sm64.z64"),
        ));
        assert!(should_skip_direct_core(
            "n64",
            "mupen64plus_next_libretro.so",
            Path::new("/mnt/sdcard/Cores/mupen64plus_next_libretro.so"),
            Path::new("/mnt/sdcard/Roms/N64/sm64.z64"),
        ));
        // Stock eMMC GLIBC_2.40 yabasanshiro_libretro.so stays blocked (fallback),
        // while TF-card GLIBC_2.39 overrides for ss and psp run direct in-process.
        assert!(should_skip_direct_core(
            "ss",
            "yabasanshiro_libretro.so",
            Path::new("/run/emmc-sys/usr/lib/libretro/yabasanshiro_libretro.so"),
            Path::new("/mnt/sdcard/Roms/SATURN/panzer.chd"),
        ));
        assert!(!should_skip_direct_core(
            "ss",
            "yabasanshiro_libretro.so",
            Path::new("/mnt/sdcard/Cores/yabasanshiro_libretro.so"),
            Path::new("/mnt/sdcard/Roms/SATURN/panzer.chd"),
        ));
        assert!(!should_skip_direct_core(
            "psp",
            "ppsspp_libretro.so",
            Path::new("/mnt/sdcard/Cores/ppsspp_libretro.so"),
            Path::new("/mnt/sdcard/Roms/PSP/gow.iso"),
        ));

        // Optional TF-card direct-launch discovery for `ss` and `psp`.
        let tf_tmp = std::env::temp_dir().join("fluxui-phase2b-cores-test");
        let _ = fs::remove_dir_all(&tf_tmp);
        fs::create_dir_all(&tf_tmp).unwrap();
        assert_eq!(
            resolve_optional_tf_direct_core("ss", std::slice::from_ref(&tf_tmp)),
            None
        );
        assert_eq!(
            resolve_optional_tf_direct_core("psp", std::slice::from_ref(&tf_tmp)),
            None
        );
        assert_eq!(
            resolve_optional_tf_direct_core("n64", std::slice::from_ref(&tf_tmp)),
            None
        );
        let yaba_so = tf_tmp.join("yabasanshiro_libretro.so");
        let ppsspp_so = tf_tmp.join("ppsspp_libretro.so");
        let parallel_n64_so = tf_tmp.join("parallel_n64_libretro.so");
        fs::write(&yaba_so, b"").unwrap();
        fs::write(&ppsspp_so, b"").unwrap();
        fs::write(&parallel_n64_so, b"").unwrap();
        assert_eq!(
            resolve_optional_tf_direct_core("ss", std::slice::from_ref(&tf_tmp)),
            Some(yaba_so)
        );
        assert_eq!(
            resolve_optional_tf_direct_core("psp", std::slice::from_ref(&tf_tmp)),
            Some(ppsspp_so)
        );
        assert_eq!(
            resolve_optional_tf_direct_core("n64", std::slice::from_ref(&tf_tmp)),
            Some(parallel_n64_so)
        );
        assert!(should_skip_direct_core(
            "n64",
            "mupen64plus_next_gles2_libretro.so",
            Path::new("/mnt/sdcard/Cores/mupen64plus_next_gles2_libretro.so"),
            Path::new("/mnt/sdcard/Roms/N64/007.n64"),
        ));
        assert!(!should_skip_direct_core(
            "n64",
            "parallel_n64_libretro.so",
            Path::new("/mnt/sdcard/Cores/parallel_n64_libretro.so"),
            Path::new("/mnt/sdcard/Roms/N64/007.n64"),
        ));
        assert_eq!(
            resolve_optional_tf_direct_core("dc", std::slice::from_ref(&tf_tmp)),
            None
        );
        assert!(!ppsspp_assets_ready(&tf_tmp));
        let atlas = tf_tmp.join("PPSSPP").join("ppge_atlas.zim");
        fs::create_dir_all(atlas.parent().unwrap()).unwrap();
        fs::write(&atlas, b"zim").unwrap();
        assert!(ppsspp_assets_ready(&tf_tmp));
        let _ = fs::remove_dir_all(&tf_tmp);
        // Phase 2a: stock eMMC flycast_libretro.so (GLIBC_2.38) runs direct via HW_RENDER (EGL/GLES 3.0).
        assert!(!should_skip_direct_core(
            "dc",
            "flycast_libretro.so",
            Path::new("/run/emmc-sys/usr/lib/libretro/flycast_libretro.so"),
            Path::new("/mnt/sdcard/Roms/DC/sa2.chd"),
        ));
        // Known-good 2D software cores remain allowed for direct mode.
        assert!(!should_skip_direct_core(
            "gba",
            "mgba_libretro.so",
            Path::new("/run/emmc-sys/usr/lib/libretro/mgba_libretro.so"),
            Path::new("/mnt/sdcard/Roms/GBA/test.gba"),
        ));
        assert!(core_supports_hw_async_present("flycast_libretro.so"));
        assert!(core_supports_hw_async_present("yabasanshiro_libretro.so"));
        assert!(core_supports_hw_async_present("parallel_n64_libretro.so"));
        assert!(!core_supports_hw_async_present("ppsspp_libretro.so"));
        assert!(platform_uses_triggers("dc"));
        assert!(platform_uses_triggers("naomi"));
        assert!(platform_uses_triggers("ps1"));
        assert!(!platform_uses_triggers("gba"));
        assert!(!platform_uses_triggers("sfc"));
        assert!(!should_skip_direct_core(
            "sfc",
            "snes9x2010_libretro.so",
            Path::new("/run/emmc-sys/usr/lib/libretro/snes9x2010_libretro.so"),
            Path::new("/mnt/sdcard/Roms/SFC/test.sfc"),
        ));
    }
}
