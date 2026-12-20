//! In-process libretro game loop, data-driven hotkey state machine, native pause menu,
//! full 16-button remap/Turbo & game hotkeys with Press-A 5s countdown capture,
//! in-game TXT/EPUB guide reader, smooth 60 FPS async XOR+LZ4 Rewind / FF coordination,
//! and `HOME` background suspend / 0ms resume.
//!
//! Reuses FluxUI's existing KMSDRM/GLES2 `SdlVideo`, `Canvas`, `AudioEngine`, and `evdev`
//! devices with zero display/audio teardown or reconnect flicker.

use super::controls::{CapturePollResult, RemapMenuState, apply_controls, render_remap_submenu};
use super::guide::{GuideReaderState, find_guide_files, render_guide_reader};
use super::hotkeys::{HotkeyCommand, HotkeyStateMachine};
use super::render::render_volume_osd;
use super::state::{AppState, visible_window};
use crate::canvas::{
    Canvas, DecodedImage, SCREEN_H, SCREEN_W, load_image, parse_hex_color, with_alpha,
};
use crate::sdl2::{AsyncGamePresenter, GameFrameMeta, InputAction, SdlVideo};
use flux_audio::{AudioEngine, SfxKind};
use flux_core::{GameEntry, PlatformDef};
use flux_libretro::{
    AspectMode, CheatSet, LibretroCore, LoadError, REWIND_SAMPLE_INTERVAL_FRAMES, RewindThread,
    VideoFilter, default_cheats_dir, find_cheat_file, resolve_core_path,
};
use flux_mod::{
    BlueLightFilter, CoreRunnerPreference, DiscoveredCoreMod, GbPalette, HandheldColorMode,
    ThemeScheme, ThemeVariant,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const PAUSE_MENU_COUNT: usize = 18;
const MIN_KMSDRM_FRAME_US: u64 = 16_600;
const FAST_FORWARD_GUARD_US: u64 = 15_500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InGameExit {
    Exited,
    Suspended,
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

fn find_bezel_path(
    bezels_dir: &Path,
    mod_root: Option<&Path>,
    platform_id: &str,
    rom_path: &Path,
) -> Option<PathBuf> {
    let stem = rom_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if !stem.is_empty() {
        let per_rom = bezels_dir.join(platform_id).join(format!("{stem}.png"));
        if per_rom.is_file() {
            return Some(per_rom);
        }
    }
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
    None
}

fn load_bezel_for_game(
    bezels_dir: &Path,
    mod_root: Option<&Path>,
    platform_id: &str,
    rom_path: &Path,
) -> Option<Vec<u32>> {
    let path = find_bezel_path(bezels_dir, mod_root, platform_id, rom_path)?;
    let img = load_image(&path)?;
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
    let size_label = meta.as_ref().filter(|m| m.is_file()).map(|m| format_file_size(m.len()));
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

pub fn rom_save_paths(saves_root: &Path, platform_id: &str, rom_path: &Path) -> (PathBuf, PathBuf) {
    let dir = platform_save_dir(saves_root, platform_id);
    let stem = rom_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("game");
    (dir.join(format!("{stem}.srm")), dir.join(format!("{stem}.state0")))
}

const DIRECT_LIBRETRO_DENYLIST: &[&str] = &[
    "beetle_pce_fast_libretro.so",
    "mame2003_plus_libretro.so",
    "fbneo_libretro.so",
    "mupen64plus_next_libretro.so",
    "yabasanshiro_libretro.so",
    "flycast_libretro.so",
];

pub fn try_load_direct_core(
    platform: &PlatformDef,
    game: &GameEntry,
    core_mod: Option<&DiscoveredCoreMod>,
) -> Result<LibretroCore, LoadError> {
    if std::env::var("FLUXUI_DIRECT_LIBRETRO").as_deref() == Ok("0") {
        return Err(LoadError::CoreNotFound(
            "disabled via FLUXUI_DIRECT_LIBRETRO=0".into(),
        ));
    }
    if core_mod.is_none() && DIRECT_LIBRETRO_DENYLIST.contains(&platform.core.as_str()) {
        return Err(LoadError::CoreNotFound(format!(
            "{} routed to RetroArch (direct-libretro denylist)",
            platform.core
        )));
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
    let sys_dir = bios_dir();
    let saves_root = saves_root_dir();
    let save_dir = platform_save_dir(&saves_root, &platform.id);
    let mut core = LibretroCore::load(&core_path, &game.rom_path, &sys_dir, &save_dir)?;

    let (sram_path, _) = rom_save_paths(&saves_root, &platform.id, &game.rom_path);
    match core.load_sram(&sram_path) {
        Ok(0) => {}
        Ok(n) => eprintln!(
            "FluxUI libretro: loaded SRAM ({n} bytes) from {}",
            sram_path.display()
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

    let (fw, fh) = core.frame_size();
    let thumb_path = rom_save_state_thumb_path(path);
    if let Err(err) = save_frame_thumbnail_png(core.frame_pixels(), fw, fh, &thumb_path) {
        eprintln!("FluxUI libretro: save state thumbnail warning: {err}");
    }
    Ok(data.len())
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
    let saves_root = saves_root_dir();
    let (sram_path, _) = rom_save_paths(&saves_root, &platform.id, &game.rom_path);
    let rom_key = game.rom_path.to_string_lossy().into_owned();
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
    let mut pause_dirty: u8 = 0;
    let mut thumb_cache: [Option<Option<DecodedImage>>; 10] = Default::default();

    // Bezel overlay (loaded once at game start)
    let mod_root = state.themes[state.theme_idx].root_dir.as_deref();
    let bezel_pixels = load_bezel_for_game(
        &default_bezels_dir(),
        mod_root,
        &platform.id,
        &game.rom_path,
    );
    if let Some(bez) = &bezel_pixels {
        sdl.upload_bezel(bez, SCREEN_W as i32, SCREEN_H as i32)?;
    } else {
        sdl.clear_bezel();
    }

    // Cheats (.cht) discovery + initial apply
    let cheat_path = find_cheat_file(&default_cheats_dir(), &platform.id, &game.rom_path);
    let mut cheat_set = cheat_path
        .as_deref()
        .and_then(|p| CheatSet::load_file(p).ok())
        .unwrap_or_default();
    if !cheat_set.entries.is_empty() && core.supports_cheats() {
        if state.netplay.guardrails().cheats_disabled {
            core.reset_cheats();
        } else {
            core.apply_cheats(&cheat_set.entries);
        }
    }
    let mut cheat_menu_open = false;
    let mut cheat_idx: usize = 0;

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

    // Non-blocking background XOR+LZ4 Rewind worker (default: 2D ON / 3D OFF, configurable on Web UI)
    // + FF (Hold + Locked Toggle) mutual-exclusion state
    let mut rewind_active = state.user_prefs.effective_rewind_enabled(&platform.id);
    let rewind_thread = RewindThread::spawn(state.user_prefs.effective_rewind_buffer_mb());
    let mut rewind_frame_counter: u32 = 0;
    let mut rewind_hold_peak_frames: u32 = 1;
    let mut prev_rewind_hud_key: Option<(u8, u32)> = None;
    let mut prev_ff_active = session.fast_forward;
    let mut axis_state = (0i8, 0i8);
    let mut hotkeys = HotkeyStateMachine::new(state.user_prefs.hotkeys.clone());
    let (init_joy, _, init_sys) = sdl.poll_ingame(&mut axis_state);
    hotkeys.reset_with_held(init_joy, init_sys);
    let mut resume_mask = false;
    let mut ingame_toast: Option<(String, Instant)> = None;

    // Auto-load dedicated `resume.state` on fresh game start unless user long-pressed A (skip_auto_load).
    let resume_state_path = rom_resume_state_path(&saves_root, &platform.id, &game.rom_path);
    if !session.skip_auto_load
        && state.user_prefs.effective_auto_load_state(&platform.id)
        && resume_state_path.is_file()
    {
        match load_state_file(core, &resume_state_path, 0) {
            Ok(bytes) => {
                eprintln!(
                    "FluxUI libretro: auto-loaded resume.state ({bytes} bytes) <- {}",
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
    session.skip_auto_load = true;
    let mut overlay_dirty = true;
    let mut prev_has_overlay = false;
    let mut prev_rewinding = false;
    let mut prev_toast_text: Option<String> = None;
    let mut prev_vol_val: Option<u8> = None;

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
    super::hwctrl::apply_perf_profile_for_platform_with_hint(
        state.user_prefs.perf_profile,
        state.user_prefs.platform_perf.get(&platform.id).copied(),
        platform_perf_hint,
        &platform.id,
        init_perf_ctx,
    );

    let mut presenter = AsyncGamePresenter::start(sdl)?;
    let res = (|| -> Result<InGameExit, String> {
    loop {
        let now = Instant::now();
        if let Some((_, until)) = &state.volume_osd {
            if now >= *until {
                state.volume_osd = None;
                if paused {
                    pause_dirty = pause_dirty.max(2);
                }
            }
        }
        if let Some((_, until)) = &ingame_toast {
            if now >= *until {
                ingame_toast = None;
                if paused {
                    pause_dirty = pause_dirty.max(2);
                }
            }
        }

        let (joy, actions, sys_btns) = sdl.poll_ingame(&mut axis_state);

        // Hardware Vol+ / Vol- & PowerButton work seamlessly in both gameplay and pause menu
        if actions.contains(&InputAction::PowerButton) {
            audio.clear_game_stream();
            audio.end_game_stream();
            audio.pause_and_release();
            if !state.netplay.guardrails().guest_sram_write_blocked {
                let _ = core.save_sram(&sram_path);
            }
            super::hwctrl::apply_perf_profile_for_platform_with_hint(
                state.user_prefs.perf_profile,
                state.user_prefs.platform_perf.get(&platform.id).copied(),
                platform_perf_hint,
                &platform.id,
                super::hwctrl::PerfContext::Sleep,
            );
            super::hwctrl::set_backlight_off();
            let led = flux_led::LedClient::from_env();
            led.brightness(0);

            // Wait briefly so power button release completes before entering S3 mem sleep.
            std::thread::sleep(Duration::from_millis(250));
            let _ = sdl.poll_ingame(&mut axis_state);

            match super::hwctrl::enter_s3_mem_sleep() {
                Ok(()) => {
                    // Drain residual wake-key events so wakeup press doesn't re-trigger sleep.
                    std::thread::sleep(Duration::from_millis(180));
                    let _ = sdl.poll_ingame(&mut axis_state);
                }
                Err(err) => {
                    eprintln!(
                        "FluxUI ingame sleep: S3 mem sleep unavailable ({err}), falling back to soft sleep"
                    );
                    let mut was_ext_power = super::hwctrl::is_external_power_or_charging();
                    let mut last_power_poll = Instant::now();
                    loop {
                        sdl.delay(50);
                        let wake_actions = sdl.poll_actions(&mut axis_state);
                        let unplugged_wake = if last_power_poll.elapsed() >= Duration::from_millis(250) {
                            last_power_poll = Instant::now();
                            super::should_wake_on_power_unplug(
                                &mut was_ext_power,
                                super::hwctrl::is_external_power_or_charging(),
                            )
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
            } else if session.fast_forward {
                super::hwctrl::PerfContext::FastForward
            } else {
                super::hwctrl::PerfContext::InGame
            };
            super::hwctrl::apply_perf_profile_for_platform_with_hint(
                state.user_prefs.perf_profile,
                state.user_prefs.platform_perf.get(&platform.id).copied(),
                platform_perf_hint,
                &platform.id,
                wake_ctx,
            );
            if state.user_prefs.led_enabled {
                led.brightness(state.user_prefs.effective_led_brightness());
                let lcol = state.active_led_color().to_string();
                led.mode(&lcol);
            }
            audio.resume();
            audio.begin_game_stream();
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
                    if paused {
                        pause_dirty = pause_dirty.max(2);
                    }
                }
                InputAction::VolumeDown => {
                    state.adjust_volume(-5);
                    if paused {
                        pause_dirty = pause_dirty.max(2);
                    }
                }
                _ => {}
            }
        }

        if paused {
            let state_path =
                rom_save_state_path(&saves_root, &platform.id, &game.rom_path, session.save_slot);
            if let Some(ref mut reader) = guide_reader {
                let mut should_close = false;
                for action in actions {
                    if matches!(action, InputAction::VolumeUp | InputAction::VolumeDown) {
                        continue;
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
                    for action in actions {
                        if matches!(action, InputAction::VolumeUp | InputAction::VolumeDown) {
                            continue;
                        }
                        let out =
                            rm.handle_action(action, joy, sys_btns, now, &mut state.user_prefs);
                        if out.modified {
                            state.save_user_prefs();
                            if out.hotkeys_changed {
                                hotkeys.set_config(state.user_prefs.hotkeys.clone());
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
            } else if cheat_menu_open {
                for action in actions {
                    match action {
                        InputAction::Back => {
                            if let Some(cp) = &cheat_path {
                                let _ = cheat_set.save_atomic(cp);
                            }
                            if core.supports_cheats() {
                                if state.netplay.guardrails().cheats_disabled {
                                    core.reset_cheats();
                                } else {
                                    core.apply_cheats(&cheat_set.entries);
                                }
                            }
                            trigger_sfx(state, audio, SfxKind::Back);
                            cheat_menu_open = false;
                            pause_dirty = 2;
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
                        InputAction::Confirm | InputAction::Left | InputAction::Right => {
                            if let Some(entry) = cheat_set.entries.get_mut(cheat_idx) {
                                entry.enabled = !entry.enabled;
                                trigger_sfx(state, audio, SfxKind::Confirm);
                                pause_dirty = 2;
                            }
                        }
                        _ => {}
                    }
                }
            } else {
                for action in actions {
                    match action {
                        InputAction::Back => {
                            trigger_sfx(state, audio, SfxKind::Back);
                            paused = false;
                            resume_mask = true;
                            hotkeys.reset_with_held(joy, sys_btns);
                            let resume_ctx = if session.fast_forward {
                                super::hwctrl::PerfContext::FastForward
                            } else {
                                super::hwctrl::PerfContext::InGame
                            };
                            super::hwctrl::apply_perf_profile_for_platform_with_hint(
                                state.user_prefs.perf_profile,
                                state.user_prefs.platform_perf.get(&platform.id).copied(),
                                platform_perf_hint,
                                &platform.id,
                                resume_ctx,
                            );
                            next_frame = Instant::now();
                            break;
                        }
                        InputAction::Home => {
                            suspend_session(core, audio, &sram_path);
                            return Ok(InGameExit::Suspended);
                        }
                        InputAction::Up => {
                            trigger_sfx(state, audio, SfxKind::Tick);
                            pause_idx = if pause_idx == 0 {
                                PAUSE_MENU_COUNT - 1
                            } else {
                                pause_idx - 1
                            };
                            pause_dirty = 2;
                        }
                        InputAction::Down => {
                            trigger_sfx(state, audio, SfxKind::Tick);
                            pause_idx = (pause_idx + 1) % PAUSE_MENU_COUNT;
                            pause_dirty = 2;
                        }
                        InputAction::Left => match pause_idx {
                            1 | 2 => {
                                session.save_slot = if session.save_slot == 0 {
                                    9
                                } else {
                                    session.save_slot - 1
                                };
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            5 => {
                                session.aspect_mode = session.aspect_mode.cycle(-1);
                                state.user_prefs.platform_aspect.insert(
                                    platform.id.clone(),
                                    session.aspect_mode.as_str().to_string(),
                                );
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            6 => {
                                state.user_prefs.video_filter =
                                    state.user_prefs.effective_video_filter(&platform.id).cycle(-1);
                                state.user_prefs.platform_filters.remove(&platform.id);
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            7 => {
                                state.user_prefs.bezel_enabled = !state.user_prefs.bezel_enabled;
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            8 => {
                                state.user_prefs.reflective_bezel = !state.user_prefs.reflective_bezel;
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            9 => {
                                state.cycle_blue_light(-1);
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            10 => {
                                state.cycle_handheld_color(-1);
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            11 => {
                                state.cycle_gb_palette(-1);
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            13 => {
                                state.user_prefs.show_fps = !state.user_prefs.show_fps;
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            14 => {
                                state.user_prefs.cycle_fast_forward_speed(-1);
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            15 => {
                                state.adjust_volume(-5);
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            _ => {}
                        },
                        InputAction::Right => match pause_idx {
                            1 | 2 => {
                                session.save_slot = (session.save_slot + 1) % 10;
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            5 => {
                                session.aspect_mode = session.aspect_mode.cycle(1);
                                state.user_prefs.platform_aspect.insert(
                                    platform.id.clone(),
                                    session.aspect_mode.as_str().to_string(),
                                );
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            6 => {
                                state.user_prefs.video_filter =
                                    state.user_prefs.effective_video_filter(&platform.id).cycle(1);
                                state.user_prefs.platform_filters.remove(&platform.id);
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            7 => {
                                state.user_prefs.bezel_enabled = !state.user_prefs.bezel_enabled;
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            8 => {
                                state.user_prefs.reflective_bezel = !state.user_prefs.reflective_bezel;
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            9 => {
                                state.cycle_blue_light(1);
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            10 => {
                                state.cycle_handheld_color(1);
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            11 => {
                                state.cycle_gb_palette(1);
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            13 => {
                                state.user_prefs.show_fps = !state.user_prefs.show_fps;
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            14 => {
                                state.user_prefs.cycle_fast_forward_speed(1);
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            15 => {
                                state.adjust_volume(5);
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            _ => {}
                        },
                        InputAction::Confirm => match pause_idx {
                            0 => {
                                trigger_sfx(state, audio, SfxKind::Confirm);
                                paused = false;
                                resume_mask = true;
                                hotkeys.reset_with_held(joy, sys_btns);
                                let resume_ctx = if session.fast_forward {
                                    super::hwctrl::PerfContext::FastForward
                                } else {
                                    super::hwctrl::PerfContext::InGame
                                };
                                super::hwctrl::apply_perf_profile_for_platform_with_hint(
                                    state.user_prefs.perf_profile,
                                    state.user_prefs.platform_perf.get(&platform.id).copied(),
                                    platform_perf_hint,
                                    &platform.id,
                                    resume_ctx,
                                );
                                next_frame = Instant::now();
                                break;
                            }
                            1 => {
                                match save_state_file(core, &state_path) {
                                    Ok(bytes) => {
                                        thumb_cache[(session.save_slot as usize).min(9)] = None;
                                        eprintln!(
                                            "FluxUI libretro: saved state{} ({bytes} bytes) -> {}",
                                            session.save_slot,
                                            state_path.display()
                                        );
                                        trigger_sfx(state, audio, SfxKind::Confirm);
                                        ingame_toast = Some((
                                            format!("即时存档已保存 (槽位 {})", session.save_slot),
                                            Instant::now() + Duration::from_millis(1600),
                                        ));
                                    }
                                    Err(err) => {
                                        eprintln!("FluxUI libretro: save state error: {err}");
                                        trigger_sfx(state, audio, SfxKind::Back);
                                        ingame_toast = Some((
                                            err,
                                            Instant::now() + Duration::from_millis(1800),
                                        ));
                                    }
                                }
                                pause_dirty = 2;
                            }
                            2 => {
                                // Push pre-load rewind anchor so accidental load can be undone via Rewind
                                if rewind_active && !rewind_thread.is_disabled() {
                                    if let Some(anchor) = core.serialize() {
                                        rewind_thread.push(anchor);
                                    }
                                }
                                match load_state_file(core, &state_path, session.save_slot) {
                                    Ok(bytes) => {
                                        eprintln!(
                                            "FluxUI libretro: loaded state{} ({bytes} bytes) <- {}",
                                            session.save_slot,
                                            state_path.display()
                                        );
                                        audio.clear_game_stream();
                                        trigger_sfx(state, audio, SfxKind::Confirm);
                                        ingame_toast = Some((
                                            format!("已读取即时存档 (槽位 {})", session.save_slot),
                                            Instant::now() + Duration::from_millis(1600),
                                        ));
                                        paused = false;
                                        resume_mask = true;
                                        hotkeys.reset_with_held(joy, sys_btns);
                                        next_frame = Instant::now();
                                        break;
                                    }
                                    Err(err) => {
                                        eprintln!("FluxUI libretro: load state error: {err}");
                                        trigger_sfx(state, audio, SfxKind::Back);
                                        ingame_toast = Some((
                                            err,
                                            Instant::now() + Duration::from_millis(1800),
                                        ));
                                        pause_dirty = 2;
                                    }
                                }
                            }
                            3 => {
                                trigger_sfx(state, audio, SfxKind::Confirm);
                                let has_override = state.user_prefs.game_controls.contains_key(&rom_key);
                                remap_menu = Some(RemapMenuState::new(rom_key.clone(), has_override));
                                pause_dirty = 2;
                            }
                            4 => {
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
                                                Instant::now() + Duration::from_millis(2000),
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
                            5 => {
                                session.aspect_mode = session.aspect_mode.cycle(1);
                                state.user_prefs.platform_aspect.insert(
                                    platform.id.clone(),
                                    session.aspect_mode.as_str().to_string(),
                                );
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            6 => {
                                state.user_prefs.video_filter =
                                    state.user_prefs.effective_video_filter(&platform.id).cycle(1);
                                state.user_prefs.platform_filters.remove(&platform.id);
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            7 => {
                                state.user_prefs.bezel_enabled = !state.user_prefs.bezel_enabled;
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            8 => {
                                state.user_prefs.reflective_bezel = !state.user_prefs.reflective_bezel;
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            9 => {
                                state.cycle_blue_light(1);
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            10 => {
                                state.cycle_handheld_color(1);
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            11 => {
                                state.cycle_gb_palette(1);
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            12 => {
                                if cheat_set.entries.is_empty() {
                                    trigger_sfx(state, audio, SfxKind::Back);
                                    ingame_toast = Some((
                                        "未找到对应 .cht 金手指文件".to_string(),
                                        Instant::now() + Duration::from_millis(1600),
                                    ));
                                } else {
                                    trigger_sfx(state, audio, SfxKind::Confirm);
                                    cheat_menu_open = true;
                                    cheat_idx = cheat_idx.min(cheat_set.entries.len() - 1);
                                }
                                pause_dirty = 2;
                            }
                            13 => {
                                state.user_prefs.show_fps = !state.user_prefs.show_fps;
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            14 => {
                                state.user_prefs.cycle_fast_forward_speed(1);
                                state.save_user_prefs();
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            15 => {
                                state.adjust_volume(5);
                                trigger_sfx(state, audio, SfxKind::Tick);
                                pause_dirty = 2;
                            }
                            16 => {
                                trigger_sfx(state, audio, SfxKind::Confirm);
                                suspend_session(core, audio, &sram_path);
                                return Ok(InGameExit::Suspended);
                            }
                            17 => {
                                trigger_sfx(state, audio, SfxKind::Confirm);
                                if state.user_prefs.effective_auto_save_state(&platform.id) {
                                    auto_save_resume_state_on_exit(
                                        core,
                                        state,
                                        &resume_state_path,
                                    );
                                }
                                persist_sram_and_finish(core, audio, state, &sram_path);
                                return Ok(InGameExit::Exited);
                            }
                            _ => {}
                        },
                        _ => {}
                    }
                }
            }

            if paused && pause_dirty > 0 {
                let since_last = last_flip_start.elapsed();
                if since_last < Duration::from_micros(MIN_KMSDRM_FRAME_US) {
                    std::thread::sleep(Duration::from_micros(MIN_KMSDRM_FRAME_US) - since_last);
                }
                let theme = state.effective_theme();
                let accent = parse_hex_color(&platform.theme_color, 0xFF38_BDF8);
                let active_filter = state.user_prefs.effective_video_filter(&platform.id);
                let preview = load_slot_preview(&state_path, session.save_slot, &mut thumb_cache);
                core.blit_to_canvas_filtered(
                    &mut canvas.pixels,
                    SCREEN_W,
                    SCREEN_H,
                    session.aspect_mode,
                    active_filter,
                );
                if state.user_prefs.bezel_enabled && session.aspect_mode != AspectMode::Full {
                    if let Some(bez) = &bezel_pixels {
                        blend_bezel_overlay(&mut canvas.pixels, bez);
                    }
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
                } else if cheat_menu_open {
                    render_cheat_submenu(
                        canvas,
                        &theme,
                        &game.title,
                        &cheat_set,
                        cheat_idx,
                        core.supports_cheats(),
                        accent,
                    );
                } else {
                    let ctrl_custom = state
                        .user_prefs
                        .effective_control_profile(&rom_key)
                        .custom_count();
                    render_pause_menu(
                        canvas,
                        &theme,
                        &game.title,
                        pause_idx,
                        session.save_slot,
                        ctrl_custom,
                        guide_files.len(),
                        session.aspect_mode,
                        active_filter,
                        state.user_prefs.bezel_enabled,
                        state.user_prefs.reflective_bezel,
                        state.user_prefs.display_color.blue_light,
                        state.user_prefs.display_color.handheld_color,
                        state.user_prefs.display_color.gb_palette,
                        cheat_set.entries.len(),
                        state.user_prefs.show_fps,
                        state.user_prefs.effective_fast_forward_speed(),
                        state.system_volume,
                        &preview,
                        accent,
                    );
                }
                if let Some((msg, _)) = &ingame_toast {
                    render_ingame_toast(canvas, &theme, msg, accent);
                }
                if let Some((vol, _)) = state.volume_osd {
                    render_ingame_volume_osd(canvas, &theme, vol, accent);
                }
                last_flip_start = Instant::now();
                presenter.present_canvas_sync(&canvas.pixels, state.display_color_uniforms(None))?;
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
        for cmd in hk.commands {
            match cmd {
                HotkeyCommand::PauseMenu => {
                    paused = true;
                    audio.clear_game_stream();
                    super::hwctrl::apply_perf_profile_for_platform_with_hint(
                        state.user_prefs.perf_profile,
                        state.user_prefs.platform_perf.get(&platform.id).copied(),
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
                        auto_save_resume_state_on_exit(core, state, &resume_state_path);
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
                    let st_path = rom_save_state_path(
                        &saves_root,
                        &platform.id,
                        &game.rom_path,
                        session.save_slot,
                    );
                    match save_state_file(core, &st_path) {
                        Ok(bytes) => {
                            thumb_cache[(session.save_slot as usize).min(9)] = None;
                            eprintln!(
                                "FluxUI libretro: quick-saved state{} ({bytes} bytes) -> {}",
                                session.save_slot,
                                st_path.display()
                            );
                            ingame_toast = Some((
                                format!("即时存档已保存 (槽位 {})", session.save_slot),
                                Instant::now() + Duration::from_millis(1600),
                            ));
                        }
                        Err(err) => {
                            ingame_toast = Some((err, Instant::now() + Duration::from_millis(1800)));
                        }
                    }
                }
                HotkeyCommand::QuickLoad => {
                    // Push pre-load rewind anchor so an accidental QuickLoad can be undone by rewinding
                    if rewind_active && !rewind_thread.is_disabled() {
                        if let Some(anchor) = core.serialize() {
                            rewind_thread.push(anchor);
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
                            ingame_toast = Some((err, Instant::now() + Duration::from_millis(1800)));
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
                    ingame_toast = Some((
                        label,
                        Instant::now() + Duration::from_millis(1200),
                    ));
                }
                HotkeyCommand::OpenGuide => {
                    if let Some(first_guide) = guide_files.first() {
                        match GuideReaderState::open(first_guide) {
                            Ok(reader) => {
                                paused = true;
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
                HotkeyCommand::Rewind => {}
            }
        }
        if paused {
            continue;
        }

        // Prepare masked joypad state for the core, then apply 16-button remap & Turbo
        let mut core_joy = hk.masked_joy;
        if resume_mask {
            if !joy.a && !joy.b && !joy.x && !joy.select && !joy.start && !sys_btns.back && !sys_btns.home {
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
            eprintln!("FluxUI fast-resume: game ran 180 frames stably; cleared attempting fuse");
        }
        let active_ctrl = state.user_prefs.effective_control_profile(&rom_key);
        core_joy = apply_controls(core_joy, active_ctrl, control_frame_counter, fps);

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

        // Effective FF combines locked Toggle FF (`session.fast_forward`) and Hold FF (`hk.fast_forward_held`),
        // mutually excluded while Rewind is actively held.
        let ff_active = (session.fast_forward || hk.fast_forward_held) && !rewinding;
        if ff_active != prev_ff_active {
            prev_ff_active = ff_active;
            let perf_ctx = if ff_active {
                super::hwctrl::PerfContext::FastForward
            } else {
                super::hwctrl::PerfContext::InGame
            };
            super::hwctrl::apply_perf_profile_for_platform_with_hint(
                state.user_prefs.perf_profile,
                state.user_prefs.platform_perf.get(&platform.id).copied(),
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
                    // Advance 1 neutral frame so the libretro core immediately renders
                    // the restored state into its video framebuffer (smooth 60 FPS reverse playback).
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
            let steps = if ff_active && !np_active { ff_speed.max(1) } else { 1 };
            frames_advanced = 0;
            let mut last_pcm: &[i16] = &[];
            for step in 0..steps {
                if np_active {
                    let st = state.netplay.status();
                    if st.mode == flux_libretro::NetplayMode::Netpacket {
                        if core.supports_netpacket() {
                            for (from_id, to_id, flags, payload) in state.netplay.drain_netpacket_rx() {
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
                if step + 1 < steps && t0.elapsed() >= Duration::from_micros(FAST_FORWARD_GUARD_US) {
                    break;
                }
            }

            if !last_pcm.is_empty() {
                audio.push_pcm_i16(last_pcm);
            }

            if core.shutdown_requested() {
                break;
            }

            // Async XOR+LZ4 snapshot capture every 2 display frames (continues during fast-forward
            // so rewinding after FF steps smoothly through the fast-forwarded stretch).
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

        // Update 250ms rolling FPS counter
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
        let cur_rewind_hud_key = rewinding.then(|| {
            (rewind_bar_pct, (rewind_rem_secs * 10.0).round() as u32)
        });

        let has_overlay = ingame_toast.is_some()
            || state.volume_osd.is_some()
            || state.user_prefs.show_fps
            || rewinding;
        let cur_toast_text = ingame_toast.as_ref().map(|(m, _)| m.as_str());
        let cur_vol_val = state.volume_osd.map(|(v, _)| v);
        if has_overlay != prev_has_overlay
            || rewinding != prev_rewinding
            || cur_rewind_hud_key != prev_rewind_hud_key
            || cur_toast_text != prev_toast_text.as_deref()
            || cur_vol_val != prev_vol_val
        {
            overlay_dirty = true;
            prev_has_overlay = has_overlay;
            prev_rewinding = rewinding;
            prev_rewind_hud_key = cur_rewind_hud_key;
            prev_toast_text = cur_toast_text.map(str::to_string);
            prev_vol_val = cur_vol_val;
        }

        if has_overlay && overlay_dirty {
            canvas.pixels.fill(0);
            let theme = state.effective_theme();
            let accent = parse_hex_color(&platform.theme_color, 0xFF38_BDF8);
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
            if let Some((vol, _)) = state.volume_osd {
                render_ingame_volume_osd(canvas, &theme, vol, accent);
            }
            presenter.upload_overlay(canvas.pixels.clone(), SCREEN_W as i32, SCREEN_H as i32);
            overlay_dirty = false;
        }
        let t2 = Instant::now();

        let (src_w, src_h) = core.frame_size();
        presenter.submit_game_frame(
            core.frame_pixels(),
            GameFrameMeta {
                src_w,
                src_h,
                aspect_ratio: core.aspect_ratio(),
                aspect_mode: session.aspect_mode,
                filter: active_filter,
                draw_bezel: state.user_prefs.bezel_enabled,
                reflective_bezel: state.user_prefs.reflective_bezel,
                draw_overlay: has_overlay,
                color: state.display_color_uniforms(Some(&platform.id)),
            },
        );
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

    presenter.finish(sdl);
    res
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
    let (sram_path, _) = rom_save_paths(&saves_root, &suspended.platform.id, &suspended.game.rom_path);
    if let Err(err) = suspended.core.save_sram(&sram_path) {
        eprintln!("FluxUI libretro: failed to save SRAM before dropping suspended session: {err}");
    }
}

fn auto_save_resume_state_on_exit(
    core: &LibretroCore,
    state: &mut AppState,
    resume_path: &Path,
) {
    match save_state_file(core, resume_path) {
        Ok(bytes) => {
            eprintln!(
                "FluxUI libretro: auto-saved resume.state on exit ({bytes} bytes) -> {}",
                resume_path.display()
            );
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

fn render_ingame_volume_osd(canvas: &mut Canvas, theme: &ThemeScheme, vol: u8, accent: u32) {
    let is_light = theme.variant == ThemeVariant::Light;
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let surface = parse_hex_color(&theme.surface_color, 0xFF1B_212E);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let txt_subtle = if is_light { 0xFF4B_5563 } else { 0xFF9B_A5B7 };
    render_volume_osd(canvas, theme, vol, card_bg, surface, txt_main, txt_subtle, accent);
}

fn render_ingame_toast(canvas: &mut Canvas, theme: &ThemeScheme, msg: &str, accent: u32) {
    let card_bg = parse_hex_color(&theme.card_color, 0xFF13_1720);
    let txt_main = parse_hex_color(&theme.text_primary, 0xFFF4_F6FA);
    let toast_sz = theme.scaled_font(20);
    let tw = canvas.measure_text(toast_sz, msg);
    let box_w = (tw + 48).clamp(220, 680);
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
    canvas.draw_text_centered(bx + bw / 2, by + (bh - sz as i32) / 2, sz, 0xFFE2_E8F0, bw - 8, &label);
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
        canvas.fill_round_rect(track_x, track_y, fill_w.max(6).min(track_w), track_h, 3, accent);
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

    let mw = 740;
    let mh = 560;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;
    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, with_alpha(card_bg, 246));
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(26);
    let sub_sz = theme.scaled_font(17);
    let title = format!("金手指 · {game_title}");
    canvas.draw_text_ellipsis(mx + 28, my + 20, title_sz, txt_main, mw - 56, &title);
    let hint = if core_supported {
        "A 切换启用/禁用 · BACK 保存并立即生效"
    } else {
        "当前核心未导出金手指接口（仍可编辑 .cht）· BACK 返回"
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
    let row_h = 48;
    let start_y = my + 98;
    let lbl_sz = theme.scaled_font(20);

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

#[allow(clippy::too_many_arguments)]
fn render_pause_menu(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    game_title: &str,
    selected_idx: usize,
    save_slot: u8,
    ctrl_custom_count: usize,
    guide_count: usize,
    aspect_mode: AspectMode,
    video_filter: VideoFilter,
    bezel_enabled: bool,
    reflective_bezel: bool,
    blue_light: BlueLightFilter,
    handheld_color: HandheldColorMode,
    gb_palette: GbPalette,
    cheat_count: usize,
    show_fps: bool,
    ff_speed: u8,
    volume: u8,
    preview: &SlotPreviewInfo,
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

    let mw = 860;
    let mh = 620;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;

    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, with_alpha(card_bg, 246));
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(26);
    let sub_sz = theme.scaled_font(17);
    canvas.draw_text_ellipsis(mx + 30, my + 18, title_sz, txt_main, mw - 60, game_title);
    canvas.draw_text(
        mx + 30,
        my + 52,
        sub_sz,
        txt_subtle,
        mw - 60,
        "BACK 菜单 / 长按存档退出 · HOME 挂起 · ◀▶ 调整选项 · A 进入子菜单",
    );
    canvas.fill_rect(mx + 28, my + 82, mw - 56, 1, with_alpha(divider, 160));

    let load_tag = if preview.has_state {
        format!("◀ 槽位 {save_slot} · 已有 ▶")
    } else {
        format!("◀ 槽位 {save_slot} · 空 ▶")
    };
    let remap_tag = if ctrl_custom_count > 0 {
        format!("已改 {ctrl_custom_count} 项 · A 编辑 ▶")
    } else {
        "按键 / 快捷键 · A 进入 ▶".to_string()
    };
    let guide_tag = if guide_count > 0 {
        format!("{guide_count} 份攻略 · A 阅读 ▶")
    } else {
        "无 TXT/EPUB 攻略".to_string()
    };
    let cheat_tag = if cheat_count > 0 {
        format!("{cheat_count} 项 · A 进入 ▶")
    } else {
        "无 .cht 文件".to_string()
    };
    let rows: [(&str, String); PAUSE_MENU_COUNT] = [
        ("继续游戏", "返回画面".to_string()),
        ("即时存档", format!("◀ 槽位 {save_slot} ▶")),
        ("即时读档", load_tag),
        ("改键与快捷键", remap_tag),
        ("游戏攻略", guide_tag),
        ("画面比例", format!("◀ {} ▶", aspect_mode.label())),
        ("画面滤镜", format!("◀ {} ▶", video_filter.label())),
        ("边框覆盖", if bezel_enabled { "◀ 开启 ▶".into() } else { "◀ 关闭 ▶".into() }),
        ("反射边框", if reflective_bezel { "◀ 开启 ▶".into() } else { "◀ 关闭 ▶".into() }),
        ("护眼蓝光", format!("◀ {} ▶", blue_light.label())),
        ("掌机校色", format!("◀ {} ▶", handheld_color.label())),
        ("GB 调色板", format!("◀ {} ▶", gb_palette.label())),
        ("金手指", cheat_tag),
        ("FPS 显示", if show_fps { "◀ 开启 ▶".into() } else { "◀ 关闭 ▶".into() }),
        ("快进倍率", format!("◀ {ff_speed}× ▶")),
        ("系统音量", format!("◀ {}% ▶", volume)),
        ("挂起回主界面", "HOME · 0ms".to_string()),
        ("退出回游戏列表", "保存 .srm".to_string()),
    ];

    let list_w = 530;
    let vis_rows = 12usize;
    let row_h = 41;
    let start_y = my + 96;
    let lbl_sz = theme.scaled_font(19);
    let val_sz = theme.scaled_font(17);
    let (ws, we) = visible_window(PAUSE_MENU_COUNT, selected_idx, vis_rows);

    for (slot, idx) in (ws..we).enumerate() {
        let (label, value) = &rows[idx];
        let ry = start_y + slot as i32 * row_h;
        let selected = idx == selected_idx;
        if selected {
            canvas.fill_round_rect(mx + 24, ry, list_w - 30, row_h - 4, 9, surface);
            canvas.stroke_round_rect(mx + 24, ry, list_w - 30, row_h - 4, 9, hairline);
            let bar_col = if idx == PAUSE_MENU_COUNT - 1 { 0xFFEF_4444 } else { accent };
            canvas.fill_round_rect(mx + 30, ry + 8, 4, row_h - 20, 2, bar_col);
        }
        let lcol = if selected { txt_main } else { txt_subtle };
        let vcol = if selected {
            if idx == PAUSE_MENU_COUNT - 1 { 0xFFEF_4444 } else { accent }
        } else {
            txt_subtle
        };
        let ty = ry + (row_h - 4 - lbl_sz as i32) / 2;
        canvas.draw_text(mx + 44, ty, lbl_sz, lcol, 220, label);
        let vw = canvas.measure_text(val_sz, value);
        let vy = ry + (row_h - 4 - val_sz as i32) / 2;
        canvas.draw_text(mx + list_w - 22 - vw, vy, val_sz, vcol, vw + 8, value);
    }

    // Subtle scroll indicator for the 18-row pause menu
    let track_x = mx + list_w - 6;
    let track_y = start_y + 2;
    let track_h = vis_rows as i32 * row_h - 8;
    canvas.fill_round_rect(track_x, track_y, 3, track_h, 2, with_alpha(txt_subtle, 50));
    let thumb_h = ((track_h * vis_rows as i32) / PAUSE_MENU_COUNT as i32).max(40);
    let max_start = PAUSE_MENU_COUNT.saturating_sub(vis_rows).max(1);
    let thumb_y = track_y + ((track_h - thumb_h) * ws as i32) / max_start as i32;
    canvas.fill_round_rect(track_x, thumb_y, 3, thumb_h, 2, with_alpha(accent, 210));

    // Right-hand Save State Thumbnail Preview Panel
    let px = mx + list_w + 18;
    let pw = mw - list_w - 42;
    let py = start_y;
    let ph = mh - 130;
    canvas.fill_round_rect(px, py, pw, ph, 14, with_alpha(surface, 200));
    canvas.stroke_round_rect(px, py, pw, ph, 14, hairline);

    let thumb_box_w = 240;
    let thumb_box_h = 180;
    let tx = px + (pw - thumb_box_w) / 2;
    let ty = py + 20;
    canvas.fill_round_rect(tx, ty, thumb_box_w, thumb_box_h, 10, 0xFF0A_0D12);
    canvas.stroke_round_rect(tx, ty, thumb_box_w, thumb_box_h, 10, hairline);

    if let Some(img) = &preview.thumb {
        canvas.draw_image_fit(img, tx, ty, thumb_box_w, thumb_box_h);
    } else {
        let placeholder = if preview.has_state { "无预览图" } else { "空槽位" };
        let ph_sz = theme.scaled_font(20);
        canvas.draw_text_centered(
            tx + thumb_box_w / 2,
            ty + (thumb_box_h - ph_sz as i32) / 2,
            ph_sz,
            txt_subtle,
            thumb_box_w - 20,
            placeholder,
        );
    }

    let info_y = ty + thumb_box_h + 22;
    let slot_hdr = format!("存档槽位 {save_slot}");
    let hdr_sz = theme.scaled_font(22);
    canvas.draw_text_centered(px + pw / 2, info_y, hdr_sz, txt_main, pw - 24, &slot_hdr);

    let meta_sz = theme.scaled_font(17);
    if preview.has_state {
        let mtime_txt = preview
            .mtime_label
            .as_deref()
            .unwrap_or("时间未知");
        let size_txt = preview
            .size_label
            .as_deref()
            .unwrap_or("--");
        canvas.draw_text_centered(
            px + pw / 2,
            info_y + 38,
            meta_sz,
            txt_subtle,
            pw - 24,
            mtime_txt,
        );
        canvas.draw_text_centered(
            px + pw / 2,
            info_y + 66,
            meta_sz,
            accent,
            pw - 24,
            size_txt,
        );
    } else {
        canvas.draw_text_centered(
            px + pw / 2,
            info_y + 38,
            meta_sz,
            txt_subtle,
            pw - 24,
            "暂无即时存档",
        );
    }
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
            PathBuf::from("/mnt/sdcard/Saves/gba/釉色最终完美汉化版.srm")
        );
        assert_eq!(
            st0,
            PathBuf::from("/mnt/sdcard/Saves/gba/釉色最终完美汉化版.state0")
        );
    }

    #[test]
    fn pause_menu_and_volume_osd_render_cleanly_without_panicking() {
        let mut canvas = Canvas::new();
        let theme = ThemeScheme::editorial_dark();
        let preview = SlotPreviewInfo {
            has_state: true,
            size_label: Some("412 KB".into()),
            mtime_label: Some("2026-12-17 14:30".into()),
            thumb: None,
        };
        render_pause_menu(
            &mut canvas,
            &theme,
            "釉色最终完美汉化版",
            3,
            2,
            4,
            1,
            AspectMode::Integer,
            VideoFilter::Scanline,
            true,
            true,
            BlueLightFilter::Medium,
            HandheldColorMode::Auto,
            GbPalette::DmgGreen,
            2,
            true,
            4,
            75,
            &preview,
            0xFF4B_5EAA,
        );
        render_fps_capsule(&mut canvas, &theme, 59.7, false, 4, false);
        render_rewind_indicator(&mut canvas, &theme, 0xFF4B_5EAA, 72, 14.5);
        render_ingame_volume_osd(&mut canvas, &theme, 75, 0xFF4B_5EAA);
        render_ingame_toast(&mut canvas, &theme, "即时存档已保存 (槽位 0)", 0xFF4B_5EAA);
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
}
