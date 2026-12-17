//! In-process libretro game loop, data-driven hotkey state machine, native pause menu,
//! and `HOME` background suspend / 0ms resume.
//!
//! Reuses FluxUI's existing KMSDRM/GLES2 `SdlVideo`, `Canvas`, `AudioEngine`, and `evdev`
//! devices with zero display/audio teardown or reconnect flicker.

use super::hotkeys::{HotkeyCommand, HotkeyStateMachine};
use super::render::render_volume_osd;
use super::state::AppState;
use crate::canvas::{Canvas, SCREEN_H, SCREEN_W, parse_hex_color, with_alpha};
use crate::sdl2::{InputAction, SdlVideo};
use flux_audio::{AudioEngine, SfxKind};
use flux_core::{GameEntry, PlatformDef};
use flux_libretro::{AspectMode, LibretroCore, LoadError, resolve_core_path};
use flux_mod::{CoreRunnerPreference, DiscoveredCoreMod, ThemeScheme, ThemeVariant};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const PAUSE_MENU_COUNT: usize = 7;
const MIN_KMSDRM_FRAME_US: u64 = 16_600;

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
}

impl Default for InGameSessionState {
    fn default() -> Self {
        Self {
            aspect_mode: AspectMode::AspectFit,
            save_slot: 0,
            fast_forward: false,
        }
    }
}

pub struct SuspendedSession {
    pub platform: PlatformDef,
    pub game: GameEntry,
    pub core: LibretroCore,
    pub session: InGameSessionState,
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

pub fn rom_save_paths(saves_root: &Path, platform_id: &str, rom_path: &Path) -> (PathBuf, PathBuf) {
    let dir = platform_save_dir(saves_root, platform_id);
    let stem = rom_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("game");
    (dir.join(format!("{stem}.srm")), dir.join(format!("{stem}.state0")))
}

/// Attempt 4-tier in-process libretro core loading:
/// 1. User-selected Core Mod / High-priority Core Mod (`core_mod`)
/// 2. `/mnt/sdcard/Cores/<core>.so`
/// 3. Multi-path eMMC probe (with optional read-only `baseos-emmc-bridge mount`)
/// 4. Return `Err(LoadError)` so caller falls back cleanly to RetroArch.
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
    let mut axis_state = (0i8, 0i8);
    let mut hotkeys = HotkeyStateMachine::new(state.user_prefs.hotkeys.clone());
    let (init_joy, _, init_sys) = sdl.poll_ingame(&mut axis_state);
    hotkeys.reset_with_held(init_joy, init_sys);
    let mut resume_mask = false;
    let mut ingame_toast: Option<(String, Instant)> = None;

    let bench_fps = std::env::var("FLUXUI_BENCH_FPS").is_ok_and(|v| v == "1");
    let mut bench_frames: u32 = 0;
    let mut bench_core_us: u64 = 0;
    let mut bench_blit_us: u64 = 0;
    let mut bench_present_us: u64 = 0;
    let mut bench_window = Instant::now();

    let mut next_frame = Instant::now();
    let mut last_flip_start = Instant::now() - frame_dur;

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

        // Hardware Vol+ / Vol- work seamlessly in both gameplay and pause menu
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
            for action in actions {
                match action {
                    InputAction::Back => {
                        trigger_sfx(state, audio, SfxKind::Back);
                        paused = false;
                        resume_mask = true;
                        hotkeys.reset_with_held(joy, sys_btns);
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
                        3 => {
                            session.aspect_mode = session.aspect_mode.cycle(-1);
                            trigger_sfx(state, audio, SfxKind::Tick);
                            pause_dirty = 2;
                        }
                        4 => {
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
                        3 => {
                            session.aspect_mode = session.aspect_mode.cycle(1);
                            trigger_sfx(state, audio, SfxKind::Tick);
                            pause_dirty = 2;
                        }
                        4 => {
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
                            next_frame = Instant::now();
                            break;
                        }
                        1 => {
                            match save_state_file(core, &state_path) {
                                Ok(bytes) => {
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
                            session.aspect_mode = session.aspect_mode.cycle(1);
                            trigger_sfx(state, audio, SfxKind::Tick);
                            pause_dirty = 2;
                        }
                        4 => {
                            state.adjust_volume(5);
                            trigger_sfx(state, audio, SfxKind::Tick);
                            pause_dirty = 2;
                        }
                        5 => {
                            trigger_sfx(state, audio, SfxKind::Confirm);
                            suspend_session(core, audio, &sram_path);
                            return Ok(InGameExit::Suspended);
                        }
                        6 => {
                            trigger_sfx(state, audio, SfxKind::Confirm);
                            persist_sram_and_finish(core, audio, state, &sram_path);
                            return Ok(InGameExit::Exited);
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }

            if paused && pause_dirty > 0 {
                let since_last = last_flip_start.elapsed();
                if since_last < Duration::from_micros(MIN_KMSDRM_FRAME_US) {
                    std::thread::sleep(Duration::from_micros(MIN_KMSDRM_FRAME_US) - since_last);
                }
                let theme = state.effective_theme();
                let accent = parse_hex_color(&platform.theme_color, 0xFF38_BDF8);
                core.blit_to_canvas(&mut canvas.pixels, SCREEN_W, SCREEN_H, session.aspect_mode);
                render_pause_menu(
                    canvas,
                    &theme,
                    &game.title,
                    pause_idx,
                    session.save_slot,
                    session.aspect_mode,
                    state.system_volume,
                    state_path.is_file(),
                    accent,
                );
                if let Some((msg, _)) = &ingame_toast {
                    render_ingame_toast(canvas, &theme, msg, accent);
                }
                if let Some((vol, _)) = state.volume_osd {
                    render_ingame_volume_osd(canvas, &theme, vol, accent);
                }
                last_flip_start = Instant::now();
                sdl.present(&canvas.pixels)?;
                pause_dirty -= 1;
            } else if paused {
                sdl.delay(16);
            }
            continue;
        }

        // Data-driven hotkey evaluation
        let hk = hotkeys.update(joy, sys_btns, now);
        for cmd in hk.commands {
            match cmd {
                HotkeyCommand::PauseMenu => {
                    paused = true;
                    audio.clear_game_stream();
                    trigger_sfx(state, audio, SfxKind::Toggle);
                    pause_idx = 0;
                    pause_dirty = 2;
                }
                HotkeyCommand::ExitGame => {
                    trigger_sfx(state, audio, SfxKind::Confirm);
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
                    ingame_toast = Some((
                        format!("画面比例: {}", session.aspect_mode.label()),
                        Instant::now() + Duration::from_millis(1200),
                    ));
                }
                HotkeyCommand::FastForward => {
                    session.fast_forward = !session.fast_forward;
                    let label = if session.fast_forward {
                        "2× 快进: 开启"
                    } else {
                        "2× 快进: 关闭"
                    };
                    ingame_toast = Some((
                        label.to_string(),
                        Instant::now() + Duration::from_millis(1200),
                    ));
                }
            }
        }
        if paused {
            continue;
        }

        // Prepare masked joypad state for the core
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

        let t0 = Instant::now();
        if session.fast_forward {
            core.run_frame(&core_joy);
            if core.shutdown_requested() {
                break;
            }
        }
        core.run_frame(&core_joy);
        let t1 = Instant::now();

        let pcm = core.audio_samples_44100();
        if !pcm.is_empty() {
            audio.push_pcm_i16(pcm);
        }

        if core.shutdown_requested() {
            break;
        }

        core.blit_to_canvas(&mut canvas.pixels, SCREEN_W, SCREEN_H, session.aspect_mode);
        let has_overlay = ingame_toast.is_some() || state.volume_osd.is_some();
        if has_overlay {
            let theme = state.effective_theme();
            let accent = parse_hex_color(&platform.theme_color, 0xFF38_BDF8);
            if let Some((msg, _)) = &ingame_toast {
                render_ingame_toast(canvas, &theme, msg, accent);
            }
            if let Some((vol, _)) = state.volume_osd {
                render_ingame_volume_osd(canvas, &theme, vol, accent);
            }
        }
        let t2 = Instant::now();

        // Pace flip-to-flip cadence to >= 16.6ms so RK3562 KMSDRM never hits -16 (-EBUSY),
        // while aligning to the core's native frame rate (e.g. GBA 59.7275 Hz = 16.74ms).
        let min_flip_time = last_flip_start + Duration::from_micros(MIN_KMSDRM_FRAME_US);
        let target_flip_time = next_frame.max(min_flip_time);
        let now_before_flip = Instant::now();
        if target_flip_time > now_before_flip {
            std::thread::sleep(target_flip_time - now_before_flip);
        }

        last_flip_start = Instant::now();
        sdl.present(&canvas.pixels)?;
        let t3 = Instant::now();

        if bench_fps {
            bench_core_us += t1.duration_since(t0).as_micros() as u64;
            bench_blit_us += t2.duration_since(t1).as_micros() as u64;
            bench_present_us += t3.duration_since(last_flip_start).as_micros() as u64;
            bench_frames += 1;
            if bench_frames >= 60 {
                let wall_s = bench_window.elapsed().as_secs_f32().max(0.001);
                let eff_fps = bench_frames as f32 / wall_s;
                eprintln!(
                    "FluxUI ingame perf ({bench_frames}f): core={:.2}ms blit={:.2}ms present={:.2}ms eff={:.1} FPS",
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

        let proposed_next = target_flip_time + frame_dur;
        next_frame = if proposed_next < t3 { t3 } else { proposed_next };
    }

    persist_sram_and_finish(core, audio, state, &sram_path);
    Ok(InGameExit::Exited)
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
    let box_w = (tw + 48).clamp(220, 620);
    let bx = (SCREEN_W as i32 - box_w) / 2;
    let by = SCREEN_H as i32 - 74;
    canvas.draw_drop_shadow(bx, by, box_w, 46, 12, theme.shadow_strength);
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

#[allow(clippy::too_many_arguments)]
fn render_pause_menu(
    canvas: &mut Canvas,
    theme: &ThemeScheme,
    game_title: &str,
    selected_idx: usize,
    save_slot: u8,
    aspect_mode: AspectMode,
    volume: u8,
    has_state: bool,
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

    let mw = 640;
    let mh = 560;
    let mx = (SCREEN_W as i32 - mw) / 2;
    let my = (SCREEN_H as i32 - mh) / 2;

    canvas.draw_drop_shadow(mx, my, mw, mh, theme.card_radius, theme.shadow_strength);
    canvas.fill_round_rect(mx, my, mw, mh, theme.card_radius, with_alpha(card_bg, 246));
    canvas.stroke_round_rect(mx, my, mw, mh, theme.card_radius, hairline);

    let title_sz = theme.scaled_font(28);
    let sub_sz = theme.scaled_font(18);
    canvas.draw_text_ellipsis(mx + 30, my + 22, title_sz, txt_main, mw - 60, game_title);
    canvas.draw_text(
        mx + 30,
        my + 58,
        sub_sz,
        txt_subtle,
        mw - 60,
        "BACK 菜单 / 长按退出 · HOME 挂起 · ◀▶ 切槽位",
    );
    canvas.fill_rect(mx + 28, my + 90, mw - 56, 1, with_alpha(divider, 160));

    let load_tag = if has_state {
        format!("◀  槽位 {save_slot} · 已有  ▶")
    } else {
        format!("◀  槽位 {save_slot} · 空  ▶")
    };
    let rows: [(&str, String); PAUSE_MENU_COUNT] = [
        ("继续游戏", "返回画面".to_string()),
        ("即时存档", format!("◀  槽位 {save_slot}  ▶")),
        ("即时读档", load_tag),
        ("画面比例", format!("◀  {}  ▶", aspect_mode.label())),
        ("系统音量", format!("◀  {}%  ▶", volume)),
        ("挂起回主界面", "HOME · 0ms 恢复".to_string()),
        ("退出回游戏列表", "自动保存 .srm".to_string()),
    ];

    let row_h = 60;
    let start_y = my + 106;
    let lbl_sz = theme.scaled_font(24);
    let val_sz = theme.scaled_font(21);

    for (idx, (label, value)) in rows.iter().enumerate() {
        let ry = start_y + idx as i32 * row_h;
        let selected = idx == selected_idx;
        if selected {
            canvas.fill_round_rect(mx + 24, ry, mw - 48, row_h - 6, 11, surface);
            canvas.stroke_round_rect(mx + 24, ry, mw - 48, row_h - 6, 11, hairline);
            let bar_col = if idx == 6 { 0xFFEF_4444 } else { accent };
            canvas.fill_round_rect(mx + 30, ry + 10, 4, row_h - 26, 2, bar_col);
        }
        let lcol = if selected { txt_main } else { txt_subtle };
        let vcol = if selected {
            if idx == 6 { 0xFFEF_4444 } else { accent }
        } else {
            txt_subtle
        };
        let ty = ry + (row_h - 6 - lbl_sz as i32) / 2;
        canvas.draw_text(mx + 46, ty, lbl_sz, lcol, 280, label);
        let vw = canvas.measure_text(val_sz, value);
        let vy = ry + (row_h - 6 - val_sz as i32) / 2;
        canvas.draw_text(mx + mw - 42 - vw, vy, val_sz, vcol, vw + 8, value);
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
        render_pause_menu(
            &mut canvas,
            &theme,
            "釉色最终完美汉化版",
            3,
            2,
            AspectMode::Integer,
            75,
            true,
            0xFF4B_5EAA,
        );
        render_ingame_volume_osd(&mut canvas, &theme, 75, 0xFF4B_5EAA);
        render_ingame_toast(&mut canvas, &theme, "即时存档已保存 (槽位 0)", 0xFF4B_5EAA);
        assert_eq!(canvas.pixels.len(), SCREEN_W * SCREEN_H);
    }
}
