//! FluxUI event loop, double-buffered KMSDRM scheduling, emulator handoff,
//! and headless `--dump-frame` PNG snapshot exporter.

pub mod controls;
pub mod details;
pub mod guide;
pub mod hotkeys;
pub mod hwctrl;
pub mod ingame;
pub mod launch_fx;
pub mod network;
pub mod render;
pub mod silhouettes;
pub mod state;
pub mod sysinfo;

use crate::canvas::{Canvas, SCREEN_H, SCREEN_W};
use crate::sdl2::{InputAction, SdlVideo};
use details::GameDetailState;
use flux_audio::{AudioEngine, LedAudioThrottler, SfxKind};
use flux_cloud::{CloudLaunchHook, default_cloud_config_path};
use flux_core::{
    FastResumeEntry, FastResumeStartup, LaunchHook, PlatformCatalog, RetroarchAutoStateOpts,
    RunnerKind, build_launch_plan, check_startup_fast_resume, clear_attempting, clear_fast_resume,
    default_fast_resume_dir, default_platforms_overlay_dir,
    execute_launch_plan_cancellable_with_opts, mark_attempting,
};
use flux_led::LedClient;
use flux_mod::{
    AnimationSpeed, CoreRunnerPreference, default_fonts_dir, default_mods_roots,
    default_wallpapers_dir,
};
use flux_web::{NetServicesManager, WebConfig, WebServerContext, spawn_server};
use guide::GuideReaderState;
use ingame::{
    InGameExit, InGameSessionState, SuspendedSession, persist_sram_for_suspended, run_ingame_loop,
    try_load_direct_core,
};
use launch_fx::{launch_duration_ms, render_launch_fx};
use network::{NetworkCommand, NetworkManager};
use render::{render_frame, render_frame_with_net};
use state::{
    ActiveGameRow, AppState, BrowseItem, CategoryTab, DiscSelectState, LedPulseState, NetworkPage,
    SearchFocus, SearchModalState, SuspendedGameBadge, WifiOskState, build_disc_options,
    visible_selected_row,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use sysinfo::{BASEOS_POWEROFF_BIN, BASEOS_REBOOT_BIN, SystemStatus, exec_power_command};

/// RAII guard that publishes the active in-game platform ID to the Web/Fan controller
/// and triggers immediate PWM fan re-evaluation on both game entry and return to menu.
struct ActivePlatformGuard {
    slot: Arc<Mutex<Option<String>>>,
    prefs_path: Option<PathBuf>,
    fallback_prefs: flux_mod::UserPrefs,
}

impl ActivePlatformGuard {
    fn enter(
        slot: &Arc<Mutex<Option<String>>>,
        platform_id: &str,
        platform_perf_hint: Option<flux_mod::PerfProfile>,
        state: &AppState,
    ) -> Self {
        let normalized = platform_id.trim().to_ascii_lowercase();
        if let Ok(mut g) = slot.lock() {
            *g = Some(normalized.clone());
        }
        let _ = flux_web::fan::apply_fan_for_user_with_hint(
            &state.user_prefs,
            Some(&normalized),
            platform_perf_hint,
        );
        Self {
            slot: Arc::clone(slot),
            prefs_path: state.user_prefs_path.clone(),
            fallback_prefs: state.user_prefs.clone(),
        }
    }
}

impl Drop for ActivePlatformGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.slot.lock() {
            *g = None;
        }
        let prefs = self
            .prefs_path
            .as_deref()
            .map(flux_mod::UserPrefs::load)
            .unwrap_or_else(|| self.fallback_prefs.clone());
        let _ = flux_web::fan::apply_fan_for_user(&prefs, None);
    }
}

pub(crate) fn parse_debug_input_action(raw: &str) -> Option<InputAction> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "up" => Some(InputAction::Up),
        "down" => Some(InputAction::Down),
        "left" => Some(InputAction::Left),
        "right" => Some(InputAction::Right),
        "confirm" | "a" => Some(InputAction::Confirm),
        "back" | "b" => Some(InputAction::Back),
        "toggle_theme" | "x" => Some(InputAction::ToggleTheme),
        "platform_menu" | "y" => Some(InputAction::PlatformMenu),
        "prev_cat" | "l1" => Some(InputAction::PrevCat),
        "next_cat" | "r1" => Some(InputAction::NextCat),
        "jump_prev" | "l2" => Some(InputAction::JumpPrev),
        "jump_next" | "r2" => Some(InputAction::JumpNext),
        "toggle_favorite" | "select" | "sel" => Some(InputAction::ToggleFavorite),
        "exit" | "start" | "st" | "menu" => Some(InputAction::Exit),
        "home" => Some(InputAction::Home),
        "volume_up" | "vol_up" => Some(InputAction::VolumeUp),
        "volume_down" | "vol_down" => Some(InputAction::VolumeDown),
        "power" | "power_button" => Some(InputAction::PowerButton),
        _ => None,
    }
}

fn trigger_sfx(state: &AppState, audio: &mut AudioEngine, kind: SfxKind) {
    if state.effective_ui_sfx() {
        audio.play_sfx(kind);
    }
}

fn sync_theme_bgm(state: &AppState, audio: &mut AudioEngine) {
    audio.set_bgm_volume(state.user_prefs.effective_bgm_volume());
    if !state.user_prefs.bgm_enabled {
        audio.stop_bgm();
        return;
    }
    let platform_id = state
        .active_library()
        .map(|l| l.platform.id.as_str())
        .unwrap_or("");
    let theme = state.themes.get(state.theme_idx);
    let mod_root = theme.and_then(|t| t.root_dir.as_deref());
    let scheme_bgm = theme.and_then(|t| t.scheme.bgm_file.as_deref());
    if let Some(candidate) = flux_audio::resolve_platform_bgm_path(
        &flux_audio::default_bgm_dir(),
        mod_root,
        platform_id,
        scheme_bgm,
    ) {
        if audio.start_bgm(&candidate) {
            return;
        }
    }
    let pkg_dir = std::env::var("BASEOS_PACKAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    let pkg_bgm = pkg_dir.join("assets").join("bgm.wav");
    if pkg_bgm.is_file() && audio.start_bgm(&pkg_bgm) {
        return;
    }
    let local_bgm = Path::new("assets/bgm.wav");
    if local_bgm.is_file() && audio.start_bgm(local_bgm) {
        return;
    }
    audio.stop_bgm();
}

/// Zero `/dev/fb0` on Linux KMSDRM handoff so `drm_fb_helper` never flashes stale diagnostics/boot pixels.
fn clear_linux_fb0() {
    #[cfg(unix)]
    {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open("/dev/fb0") {
            let zeros = [0u8; 64 * 1024];
            let total = SCREEN_W * SCREEN_H * 4;
            let mut written = 0;
            while written < total {
                let chunk = (total - written).min(zeros.len());
                if f.write_all(&zeros[..chunk]).is_err() {
                    break;
                }
                written += chunk;
            }
        }
    }
}

/// Edge detector for waking from soft sleep when external USB/AC power is unplugged.
/// Tracks whether external power was observed during sleep so plugging in mid-sleep
/// and unplugging later also triggers wake-up.
pub(crate) fn should_wake_on_power_unplug(
    was_external_power: &mut bool,
    now_external_power: bool,
) -> bool {
    if *was_external_power && !now_external_power {
        *was_external_power = false;
        return true;
    }
    if now_external_power {
        *was_external_power = true;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn enter_menu_sleep(
    state: &mut AppState,
    sdl: &mut SdlVideo,
    audio: &mut AudioEngine,
    led: &LedClient,
    led_state: &mut LedPulseState,
    suspended_session: Option<&SuspendedSession>,
    axis_state: &mut (i8, i8),
    dirty_frames: &mut u8,
    allow_deep_sleep: bool,
) {
    if let Some(sess) = suspended_session {
        persist_sram_for_suspended(sess);
    }
    hwctrl::set_backlight_off();
    hwctrl::apply_perf_profile_for_context(
        state.user_prefs.perf_profile,
        None,
        hwctrl::PerfContext::Sleep,
    );
    led.brightness(0);
    audio.pause_and_release();

    if !allow_deep_sleep {
        eprintln!(
            "FluxUI sleep: charging/USB power detected, using soft sleep to keep ADB connected"
        );
        state.sleeping = true;
        return;
    }

    // Wait briefly so power button release completes before entering S3 mem sleep.
    std::thread::sleep(std::time::Duration::from_millis(250));
    let _ = sdl.poll_actions(axis_state);

    match hwctrl::enter_s3_mem_sleep() {
        Ok(()) => {
            // Drain residual wake-key events so the wakeup press doesn't immediately re-sleep.
            std::thread::sleep(std::time::Duration::from_millis(180));
            let _ = sdl.poll_actions(axis_state);
            let _ = sdl.poll_actions(axis_state);
            state.sleeping = false;
            state.last_activity = Instant::now();
            hwctrl::apply_backlight_pct(state.user_prefs.effective_brightness_pct());
            hwctrl::apply_perf_profile_for_context(
                state.user_prefs.perf_profile,
                None,
                hwctrl::PerfContext::Menu,
            );
            if state.user_prefs.led_enabled {
                led.brightness(state.user_prefs.effective_led_brightness());
                let lcol = state.active_led_color().to_string();
                led_state.set_color(led, &lcol);
            }
            audio.resume();
            sync_theme_bgm(state, audio);
            *dirty_frames = 2;
        }
        Err(err) => {
            eprintln!("FluxUI sleep: S3 mem sleep unavailable ({err}), falling back to soft sleep");
            state.sleeping = true;
        }
    }
}

pub fn run_ui(
    catalog: PlatformCatalog,
    base_platforms_path: PathBuf,
    games_dir: PathBuf,
    audio_enabled: bool,
) -> Result<(), String> {
    clear_linux_fb0();
    let mut sdl_slot = Some(SdlVideo::open("FluxUI", SCREEN_W as i32, SCREEN_H as i32)?);
    let mut canvas = Canvas::new();
    let led = LedClient::from_env();
    let mut state = AppState::new(catalog, games_dir.clone());
    state.apply_theme_assets(&mut canvas);
    let mut audio = AudioEngine::open_best_effort(audio_enabled);
    sync_theme_bgm(&state, &mut audio);
    let mut led_throttler = LedAudioThrottler::default_25hz();
    let mut sys = SystemStatus::new();

    let reload_seq = Arc::new(AtomicU64::new(0));
    let mut last_reload_seq = 0u64;
    let web_suspended = Arc::new(Mutex::new(None::<String>));
    let web_active_platform = Arc::new(Mutex::new(None::<String>));
    let test_hook_enabled = std::env::var("FLUXUI_TEST_HOOK").is_ok_and(|v| v == "1");
    let debug_screenshot = if test_hook_enabled {
        Some(Arc::new(Mutex::new(None::<Vec<u8>>)))
    } else {
        None
    };
    let (debug_input_tx, debug_input_rx) = if test_hook_enabled {
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };
    let web_cfg = WebConfig::default();
    let _web_handle = if web_cfg.enabled {
        let pkg_dir = std::env::var("BASEOS_PACKAGE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        let prefs_path = state.user_prefs_path.clone().unwrap_or_else(|| {
            std::env::var_os("FLUXUI_INSTANCE_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| pkg_dir.clone())
                .join("user.toml")
        });
        let config_dir = prefs_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| pkg_dir.clone());
        let net_services = Arc::new(NetServicesManager::new(
            PathBuf::from("/mnt/sdcard"),
            config_dir,
        ));
        state.net_services = Some(Arc::clone(&net_services));
        let play_stats_path = state
            .play_stats_path
            .clone()
            .unwrap_or_else(flux_core::default_play_stats_path);
        let ctx = WebServerContext {
            version: env!("CARGO_PKG_VERSION").to_string(),
            reload_seq: Arc::clone(&reload_seq),
            user_prefs_path: prefs_path,
            play_stats_path,
            wallpapers_dir: default_wallpapers_dir(),
            fonts_dir: default_fonts_dir(),
            platforms_overlay_dir: default_platforms_overlay_dir(),
            base_platforms_path: base_platforms_path.clone(),
            themes_root: pkg_dir.join("themes"),
            mods_roots: default_mods_roots(&pkg_dir),
            games_dir,
            cloud_config_path: flux_cloud::default_cloud_config_path(),
            saves_dir: ingame::saves_root_dir(),
            bezels_dir: ingame::default_bezels_dir(),
            cheats_dir: flux_libretro::default_cheats_dir(),
            suspended_game: Arc::clone(&web_suspended),
            active_platform: Arc::clone(&web_active_platform),
            debug_screenshot: debug_screenshot.clone(),
            debug_input_tx: debug_input_tx.clone(),
            net_services: Some(net_services),
            netplay: state.netplay.clone(),
        };
        let handle = spawn_server(ctx, web_cfg.port);
        if let Some(ref h) = handle {
            state.web_listen_addr = Some(h.lan_url.clone());
        }
        handle
    } else {
        None
    };

    let mut led_state = LedPulseState::new(&led, state.active_led_color());
    hwctrl::apply_backlight_pct(state.user_prefs.effective_brightness_pct());
    hwctrl::apply_perf_profile_for_context(state.user_prefs.perf_profile, None, hwctrl::PerfContext::Menu);
    led.set_user_brightness(state.user_prefs.effective_led_brightness());
    led.set_enabled(state.user_prefs.led_enabled);
    sdl_slot
        .as_mut()
        .unwrap()
        .set_dpad_debounce(state.user_prefs.dpad_debounce);
    sdl_slot
        .as_mut()
        .unwrap()
        .set_display_color(state.display_color_uniforms(None));
    let mut net_mgr = NetworkManager::new();
    let mut axis_state = (0i8, 0i8);
    let mut dirty_frames: u8 = 2;
    let mut suspended_session: Option<SuspendedSession> = None;
    let mut sleep_was_on_external_power = false;
    let mut last_sleep_power_poll = Instant::now();
    let bench_fps = std::env::var("FLUXUI_BENCH_FPS").is_ok_and(|v| v == "1");
    let mut bench_frames: u32 = 0;
    let mut bench_render_us: u64 = 0;
    let mut bench_present_us: u64 = 0;
    let mut bench_window_start = Instant::now();

    // Fast-Resume boot check (no prompt, no delay; automatic crash-loop fuse via fast_resume.attempting).
    let fr_dir = default_fast_resume_dir();
    match check_startup_fast_resume(&fr_dir, state.user_prefs.fast_resume) {
        FastResumeStartup::TrippedFuse => {
            eprintln!("FluxUI fast-resume: attempting marker detected; fuse tripped and cleared");
            state.set_toast("检测到上次恢复异常，已自动回到主界面".to_string());
        }
        FastResumeStartup::Resume(entry) => {
            let found = state
                .libraries
                .iter()
                .find(|l| l.platform.id == entry.platform_id)
                .and_then(|lib| {
                    lib.games
                        .iter()
                        .find(|g| g.rom_path == entry.rom_path)
                        .map(|g| (lib.platform.clone(), g.clone()))
                });
            if let Some((plat, game)) = found {
                eprintln!(
                    "FluxUI fast-resume: booting directly into [{}] {} ({})",
                    plat.id, game.title, entry.runner
                );
                let _ = mark_attempting(&fr_dir);
                let _ = launch_game_now_opts(
                    &plat,
                    &game,
                    &mut state,
                    &mut sdl_slot,
                    &mut canvas,
                    &mut audio,
                    &sys,
                    &mut suspended_session,
                    &mut axis_state,
                    &mut led_throttler,
                    &mut led_state,
                    &led,
                    &web_active_platform,
                    &mut dirty_frames,
                    false,
                    true,
                );
                clear_fast_resume(&fr_dir);
            } else {
                eprintln!(
                    "FluxUI fast-resume: target ROM not found ({:?}); clearing stale marker",
                    entry.rom_path
                );
                clear_fast_resume(&fr_dir);
            }
        }
        FastResumeStartup::Disabled | FastResumeStartup::None => {}
    }

    loop {
        if state.sleeping {
            let mut wake_actions = sdl_slot.as_mut().unwrap().poll_actions(&mut axis_state);
            if let Some(ref rx) = debug_input_rx {
                while let Ok(raw) = rx.try_recv() {
                    if let Some(act) = parse_debug_input_action(&raw) {
                        wake_actions.push(act);
                    }
                }
            }
            let unplugged_wake = if last_sleep_power_poll.elapsed()
                >= std::time::Duration::from_millis(250)
            {
                last_sleep_power_poll = Instant::now();
                should_wake_on_power_unplug(
                    &mut sleep_was_on_external_power,
                    hwctrl::is_external_power_or_charging(),
                )
            } else {
                false
            };
            if !wake_actions.is_empty() || unplugged_wake {
                if unplugged_wake {
                    eprintln!(
                        "FluxUI sleep: external power unplugged during soft sleep, waking screen"
                    );
                }
                state.sleeping = false;
                sleep_was_on_external_power = false;
                state.last_activity = Instant::now();
                hwctrl::apply_backlight_pct(state.user_prefs.effective_brightness_pct());
                hwctrl::apply_perf_profile_for_context(state.user_prefs.perf_profile, None, hwctrl::PerfContext::Menu);
                if state.user_prefs.led_enabled {
                    led.brightness(state.user_prefs.effective_led_brightness());
                    let lcol = state.active_led_color().to_string();
                    led_state.set_color(&led, &lcol);
                }
                audio.resume();
                sync_theme_bgm(&state, &mut audio);
                dirty_frames = 2;
                // Swallow the wakeup input so we don't accidentally launch a game.
            } else {
                sdl_slot.as_ref().unwrap().delay(50);
            }
            continue;
        }

        if net_mgr.poll() {
            dirty_frames = dirty_frames.max(2);
        }

        let cur_seq = reload_seq.load(Ordering::Acquire);
        if cur_seq != last_reload_seq {
            last_reload_seq = cur_seq;
            state.apply_hot_reload(&base_platforms_path, &mut canvas);
            hwctrl::apply_backlight_pct(state.user_prefs.effective_brightness_pct());
            hwctrl::apply_perf_profile_for_context(
                state.user_prefs.perf_profile,
                None,
                hwctrl::PerfContext::Menu,
            );
            sync_theme_bgm(&state, &mut audio);
            led.set_user_brightness(state.user_prefs.effective_led_brightness());
            led.set_enabled(state.user_prefs.led_enabled);
            sdl_slot
                .as_mut()
                .unwrap()
                .set_dpad_debounce(state.user_prefs.dpad_debounce);
            sdl_slot
                .as_mut()
                .unwrap()
                .set_display_color(state.display_color_uniforms(None));
            let lcol = state.active_led_color().to_string();
            led_state.set_color(&led, &lcol);
            dirty_frames = dirty_frames.max(2);
        }
        if let Ok(mut guard) = web_suspended.lock() {
            *guard = state.suspended_game.as_ref().map(|g| g.game_title.clone());
        }
        led_state.tick(&led);
        audio.tick_idle();
        if let Some(spec) = audio.latest_spectrum() {
            if led_throttler.should_send(Instant::now()) {
                led.audio(spec.level, spec.bass, spec.mid, spec.treble);
            }
        }

        if let Some((_, until)) = &state.status_msg {
            if Instant::now() >= *until {
                state.status_msg = None;
                dirty_frames = dirty_frames.max(2);
            }
        }

        if let Some((_, until)) = &state.volume_osd {
            if Instant::now() >= *until {
                state.volume_osd = None;
                dirty_frames = dirty_frames.max(2);
            }
        }

        if let Some((_, until)) = &state.jump_osd {
            if Instant::now() >= *until {
                state.jump_osd = None;
                dirty_frames = dirty_frames.max(2);
            }
        }

        if sys.refresh_if_needed() {
            dirty_frames = dirty_frames.max(2);
        }

        if state
            .game_detail
            .as_mut()
            .is_some_and(|d| d.poll_video_frame())
        {
            dirty_frames = dirty_frames.max(1);
        }

        let target_row = visible_selected_row(&state) as f32;
        let linear_step = match state.theme().anim_speed {
            AnimationSpeed::Off => 100.0,
            AnimationSpeed::Fast => 0.22,
            AnimationSpeed::Full => 0.14,
        };
        let mut animating = false;
        let dy = target_row - state.cursor_y_anim;
        if dy.abs() > linear_step {
            state.cursor_y_anim += dy.signum() * linear_step;
            animating = true;
        } else if dy.abs() > 0.001 {
            state.cursor_y_anim = target_row;
            animating = true;
        } else {
            state.cursor_y_anim = target_row;
        }
        if state.cover_fade < 0.99 {
            let fade_step = match state.theme().anim_speed {
                AnimationSpeed::Off => 1.0,
                AnimationSpeed::Fast => 0.35,
                AnimationSpeed::Full => 0.25,
            };
            state.cover_fade = (state.cover_fade + fade_step).min(1.0);
            animating = true;
        }
        if !state.show_sys_menu
            && !state.show_grid
            && state.search_modal.is_none()
            && state.game_detail.is_none()
            && state.guide_reader.is_none()
            && state.marquee_active
            && state.theme().anim_speed != AnimationSpeed::Off
        {
            animating = true;
        }

        let mut frame_started: Option<Instant> = None;
        if dirty_frames > 0 || animating {
            let frame_t0 = Instant::now();
            frame_started = Some(frame_t0);
            let t0 = if bench_fps { Some(frame_t0) } else { None };
            render_frame_with_net(&mut canvas, &mut state, &sys, Some(&net_mgr.snapshot));
            let t1 = if bench_fps { Some(Instant::now()) } else { None };
            sdl_slot.as_mut().unwrap().present(&canvas.pixels)?;
            if let Some(ref slot) = debug_screenshot {
                if let Ok(png) = canvas.encode_png() {
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(png);
                    }
                }
            }
            if let (Some(s0), Some(s1)) = (t0, t1) {
                bench_render_us += s1.duration_since(s0).as_micros() as u64;
                bench_present_us += s1.elapsed().as_micros() as u64;
                bench_frames += 1;
                if bench_frames >= 20 {
                    let wall_ms = bench_window_start.elapsed().as_secs_f32() * 1000.0;
                    let avg_render = bench_render_us as f32 / bench_frames as f32 / 1000.0;
                    let avg_present = bench_present_us as f32 / bench_frames as f32 / 1000.0;
                    let avg_frame = avg_render + avg_present;
                    let fps = if avg_frame > 0.01 { 1000.0 / avg_frame } else { 0.0 };
                    eprintln!(
                        "FluxUI perf ({bench_frames}f): render={avg_render:.2}ms present={avg_present:.2}ms total={avg_frame:.2}ms (~{fps:.1} FPS, wall={wall_ms:.0}ms)"
                    );
                    bench_frames = 0;
                    bench_render_us = 0;
                    bench_present_us = 0;
                    bench_window_start = Instant::now();
                }
            }
            if dirty_frames > 0 {
                dirty_frames -= 1;
            }
        }

        let mut actions = sdl_slot.as_mut().unwrap().poll_actions(&mut axis_state);
        if let Some(ref rx) = debug_input_rx {
            while let Ok(raw) = rx.try_recv() {
                if let Some(act) = parse_debug_input_action(&raw) {
                    actions.push(act);
                }
            }
        }
        if !actions.is_empty() {
            state.last_activity = Instant::now();
        } else if state.user_prefs.sleep_timeout_secs > 0
            && state.last_activity.elapsed()
                >= std::time::Duration::from_secs(state.user_prefs.sleep_timeout_secs as u64)
        {
            let allow_deep_sleep = !hwctrl::is_external_power_or_charging();
            enter_menu_sleep(
                &mut state,
                sdl_slot.as_mut().unwrap(),
                &mut audio,
                &led,
                &mut led_state,
                suspended_session.as_ref(),
                &mut axis_state,
                &mut dirty_frames,
                allow_deep_sleep,
            );
            if state.sleeping {
                sleep_was_on_external_power =
                    !allow_deep_sleep || hwctrl::is_external_power_or_charging();
                last_sleep_power_poll = Instant::now();
            }
            continue;
        }
        for action in actions {
            dirty_frames = 2;

            match action {
                InputAction::PowerButton => {
                    enter_menu_sleep(
                        &mut state,
                        sdl_slot.as_mut().unwrap(),
                        &mut audio,
                        &led,
                        &mut led_state,
                        suspended_session.as_ref(),
                        &mut axis_state,
                        &mut dirty_frames,
                        true,
                    );
                    if state.sleeping {
                        sleep_was_on_external_power = hwctrl::is_external_power_or_charging();
                        last_sleep_power_poll = Instant::now();
                    }
                    break;
                }
                InputAction::VolumeUp => {
                    state.adjust_volume(5);
                    continue;
                }
                InputAction::VolumeDown => {
                    state.adjust_volume(-5);
                    continue;
                }
                _ => {}
            }

            if state.guide_reader.is_some() {
                let close = if let Some(reader) = state.guide_reader.as_mut() {
                    reader.handle_action(action)
                } else {
                    false
                };
                if close {
                    trigger_sfx(&state, &mut audio, SfxKind::Back);
                    state.guide_reader = None;
                } else {
                    trigger_sfx(&state, &mut audio, SfxKind::Tick);
                }
                continue;
            }

            if state.game_detail.is_some() {
                match action {
                    InputAction::Back | InputAction::Exit => {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                        state.game_detail = None;
                    }
                    InputAction::Up => {
                        if let Some(d) = state.game_detail.as_mut() {
                            d.scroll_up();
                        }
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                    }
                    InputAction::Down => {
                        if let Some(d) = state.game_detail.as_mut() {
                            d.scroll_down();
                        }
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                    }
                    InputAction::ToggleTheme | InputAction::ToggleFavorite => {
                        let toggle_info = state.game_detail.as_ref().map(|d| {
                            (
                                d.platform.id.clone(),
                                d.game.rom_path.to_string_lossy().into_owned(),
                                d.game.title.clone(),
                            )
                        });
                        if let Some((pid, rom_str, title)) = toggle_info {
                            let fav = state.play_stats.toggle_favorite(&pid, &rom_str, &title);
                            state.save_play_stats();
                            trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                            state.set_toast(if fav {
                                format!("已加入收藏: {title}")
                            } else {
                                format!("已取消收藏: {title}")
                            });
                        }
                    }
                    InputAction::PlatformMenu => {
                        let first_guide = state
                            .game_detail
                            .as_ref()
                            .and_then(|d| d.guide_files.first().cloned());
                        if let Some(path) = first_guide {
                            match GuideReaderState::open(&path) {
                                Ok(reader) => {
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    state.guide_reader = Some(reader);
                                }
                                Err(err) => {
                                    trigger_sfx(&state, &mut audio, SfxKind::Back);
                                    state.set_toast(format!("打开攻略失败: {err}"));
                                }
                            }
                        } else {
                            trigger_sfx(&state, &mut audio, SfxKind::Back);
                            state.set_toast("未找到该游戏的 TXT / EPUB 攻略");
                        }
                    }
                    InputAction::Confirm => {
                        if let Some(detail) = state.game_detail.take() {
                            let row = ActiveGameRow {
                                platform: detail.platform,
                                game: detail.game,
                            };
                            launch_or_resume_row(
                                row,
                                &mut state,
                                &mut sdl_slot,
                                &mut canvas,
                                &mut audio,
                                &sys,
                                &mut suspended_session,
                                &mut axis_state,
                                &mut led_throttler,
                                &mut led_state,
                                &led,
                                &web_active_platform,
                                &mut dirty_frames,
                            )?;
                        }
                    }
                    _ => {}
                }
                continue;
            }

            if state.disc_select.is_some() {
                match action {
                    InputAction::Back | InputAction::Exit => {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                        state.disc_select = None;
                    }
                    InputAction::Up => {
                        let moved = if let Some(ds) = state.disc_select.as_mut() {
                            if !ds.options.is_empty() {
                                ds.selected_idx = if ds.selected_idx == 0 {
                                    ds.options.len() - 1
                                } else {
                                    ds.selected_idx - 1
                                };
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if moved {
                            trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        }
                    }
                    InputAction::Down => {
                        let moved = if let Some(ds) = state.disc_select.as_mut() {
                            if !ds.options.is_empty() {
                                ds.selected_idx = (ds.selected_idx + 1) % ds.options.len();
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if moved {
                            trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        }
                    }
                    InputAction::Confirm => {
                        if let Some(ds) = state.disc_select.take() {
                            let mut launch_game = ds.game.clone();
                            if let Some(opt) = ds.options.get(ds.selected_idx) {
                                launch_game.rom_path = opt.rom_path.clone();
                            }
                            launch_game_now(
                                &ds.platform,
                                &launch_game,
                                &mut state,
                                &mut sdl_slot,
                                &mut canvas,
                                &mut audio,
                                &sys,
                                &mut suspended_session,
                                &mut axis_state,
                                &mut led_throttler,
                                &mut led_state,
                                &led,
                                &web_active_platform,
                                &mut dirty_frames,
                            )?;
                        }
                    }
                    _ => {}
                }
                continue;
            }

            if state.search_modal.is_some() {
                let query_snapshot = state
                    .search_modal
                    .as_ref()
                    .map(|m| m.query.clone())
                    .unwrap_or_default();
                let results = state.search_all_games(&query_snapshot);
                let mut close_search = false;
                let mut launch_row: Option<ActiveGameRow> = None;
                let mut sfx = SfxKind::Tick;

                if let Some(sm) = state.search_modal.as_mut() {
                    if results.is_empty() {
                        sm.result_idx = 0;
                    } else if sm.result_idx >= results.len() {
                        sm.result_idx = results.len() - 1;
                    }

                    match sm.focus {
                        SearchFocus::Keyboard => {
                            let rows = sm.rows();
                            match action {
                                InputAction::Back => {
                                    close_search = true;
                                    sfx = SfxKind::Back;
                                }
                                InputAction::Up => {
                                    sm.osk_row = if sm.osk_row == 0 {
                                        rows.len() - 1
                                    } else {
                                        sm.osk_row - 1
                                    };
                                    sm.osk_col = sm.osk_col.min(rows[sm.osk_row].len() - 1);
                                }
                                InputAction::Down => {
                                    sm.osk_row = (sm.osk_row + 1) % rows.len();
                                    sm.osk_col = sm.osk_col.min(rows[sm.osk_row].len() - 1);
                                }
                                InputAction::Left => {
                                    let len = rows[sm.osk_row].len();
                                    sm.osk_col = if sm.osk_col == 0 { len - 1 } else { sm.osk_col - 1 };
                                }
                                InputAction::Right => {
                                    let len = rows[sm.osk_row].len();
                                    sm.osk_col = (sm.osk_col + 1) % len;
                                }
                                InputAction::ToggleTheme => {
                                    sm.query.pop();
                                    sm.result_idx = 0;
                                    sfx = SfxKind::Back;
                                }
                                InputAction::PlatformMenu => {
                                    if !results.is_empty() {
                                        sm.focus = SearchFocus::Results;
                                        sfx = SfxKind::Toggle;
                                    }
                                }
                                InputAction::Exit => {
                                    if let Some(r) = results.get(sm.result_idx) {
                                        launch_row = Some(r.clone());
                                        close_search = true;
                                        sfx = SfxKind::Confirm;
                                    }
                                }
                                InputAction::Confirm => {
                                    let key = rows[sm.osk_row][sm.osk_col];
                                    match key {
                                        "空格" => {
                                            sm.query.push(' ');
                                            sm.result_idx = 0;
                                        }
                                        "退格" => {
                                            sm.query.pop();
                                            sm.result_idx = 0;
                                            sfx = SfxKind::Back;
                                        }
                                        "清空" => {
                                            sm.query.clear();
                                            sm.result_idx = 0;
                                            sfx = SfxKind::Back;
                                        }
                                        "结果" => {
                                            if !results.is_empty() {
                                                sm.focus = SearchFocus::Results;
                                                sfx = SfxKind::Toggle;
                                            }
                                        }
                                        ch => {
                                            sm.query.push_str(ch);
                                            sm.result_idx = 0;
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        SearchFocus::Results => match action {
                            InputAction::Back | InputAction::Left | InputAction::PlatformMenu => {
                                sm.focus = SearchFocus::Keyboard;
                                sfx = SfxKind::Toggle;
                            }
                            InputAction::ToggleTheme => {
                                sm.query.pop();
                                sm.result_idx = 0;
                                sm.focus = SearchFocus::Keyboard;
                                sfx = SfxKind::Back;
                            }
                            InputAction::Up if !results.is_empty() => {
                                sm.result_idx = if sm.result_idx == 0 {
                                    results.len() - 1
                                } else {
                                    sm.result_idx - 1
                                };
                            }
                            InputAction::Down if !results.is_empty() => {
                                sm.result_idx = (sm.result_idx + 1) % results.len();
                            }
                            InputAction::Confirm | InputAction::Exit => {
                                if let Some(r) = results.get(sm.result_idx) {
                                    launch_row = Some(r.clone());
                                    close_search = true;
                                    sfx = SfxKind::Confirm;
                                }
                            }
                            _ => {}
                        },
                    }
                }

                trigger_sfx(&state, &mut audio, sfx);
                if close_search {
                    state.search_modal = None;
                }
                if let Some(row) = launch_row {
                    launch_or_resume_row(
                        row,
                        &mut state,
                        &mut sdl_slot,
                        &mut canvas,
                        &mut audio,
                        &sys,
                        &mut suspended_session,
                        &mut axis_state,
                        &mut led_throttler,
                        &mut led_state,
                        &led,
                        &web_active_platform,
                        &mut dirty_frames,
                    )?;
                }
                continue;
            }

            if state.network_page != NetworkPage::None {
                match state.network_page {
                    NetworkPage::WifiOsk => {
                        let mut submit: Option<(String, String)> = None;
                        let mut cancel = false;
                        if let Some(osk) = state.wifi_osk.as_mut() {
                            let rows = osk.rows();
                            match action {
                                InputAction::Back => cancel = true,
                                InputAction::Up => {
                                    osk.row = if osk.row == 0 { rows.len() - 1 } else { osk.row - 1 };
                                    osk.col = osk.col.min(rows[osk.row].len() - 1);
                                }
                                InputAction::Down => {
                                    osk.row = (osk.row + 1) % rows.len();
                                    osk.col = osk.col.min(rows[osk.row].len() - 1);
                                }
                                InputAction::Left => {
                                    let len = rows[osk.row].len();
                                    osk.col = if osk.col == 0 { len - 1 } else { osk.col - 1 };
                                }
                                InputAction::Right => {
                                    let len = rows[osk.row].len();
                                    osk.col = (osk.col + 1) % len;
                                }
                                InputAction::ToggleTheme => {
                                    osk.input.pop();
                                }
                                InputAction::PlatformMenu => {
                                    osk.page = (osk.page + 1) % 3;
                                }
                                InputAction::Exit => {
                                    submit = Some((osk.target_ssid.clone(), osk.input.clone()));
                                }
                                InputAction::Confirm => {
                                    let key = rows[osk.row][osk.col];
                                    match key {
                                        "a/A" => osk.page = if osk.page == 1 { 0 } else { 1 },
                                        "符" => osk.page = if osk.page == 2 { 0 } else { 2 },
                                        "空格" => osk.input.push(' '),
                                        "退格" => {
                                            osk.input.pop();
                                        }
                                        "确认" => {
                                            submit = Some((osk.target_ssid.clone(), osk.input.clone()));
                                        }
                                        "取消" => cancel = true,
                                        ch => osk.input.push_str(ch),
                                    }
                                }
                                _ => {}
                            }
                        }
                        if cancel {
                            trigger_sfx(&state, &mut audio, SfxKind::Back);
                            state.wifi_osk = None;
                            state.network_page = NetworkPage::Wifi;
                        } else if let Some((ssid, pw)) = submit {
                            trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                            state.wifi_osk = None;
                            state.network_page = NetworkPage::Wifi;
                            net_mgr.send(NetworkCommand::ConnectWifi {
                                ssid,
                                password: Some(pw),
                            });
                        } else {
                            trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        }
                    }
                    NetworkPage::Wifi => {
                        let total = 2 + net_mgr.snapshot.wifi_networks.len();
                        match action {
                            InputAction::Back | InputAction::Exit => {
                                trigger_sfx(&state, &mut audio, SfxKind::Back);
                                state.network_page = NetworkPage::None;
                            }
                            InputAction::Up => {
                                trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                state.wifi_idx = if state.wifi_idx == 0 {
                                    total.saturating_sub(1)
                                } else {
                                    state.wifi_idx - 1
                                };
                            }
                            InputAction::Down => {
                                trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                state.wifi_idx = (state.wifi_idx + 1) % total.max(1);
                            }
                            InputAction::Confirm => {
                                trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                match state.wifi_idx {
                                    0 => net_mgr.send(NetworkCommand::ToggleWifi(
                                        !net_mgr.snapshot.wifi_enabled,
                                    )),
                                    1 => net_mgr.send(NetworkCommand::RefreshWifi),
                                    idx => {
                                        if let Some(net) = net_mgr.snapshot.wifi_networks.get(idx - 2) {
                                            if net.connected {
                                                net_mgr.send(NetworkCommand::DisconnectWifi);
                                            } else if net.saved || !net.is_secured() {
                                                net_mgr.send(NetworkCommand::ConnectWifi {
                                                    ssid: net.ssid.clone(),
                                                    password: None,
                                                });
                                            } else {
                                                state.wifi_osk =
                                                    Some(WifiOskState::new(net.ssid.clone()));
                                                state.network_page = NetworkPage::WifiOsk;
                                            }
                                        }
                                    }
                                }
                            }
                            InputAction::ToggleTheme => {
                                if state.wifi_idx >= 2 {
                                    if let Some(net) =
                                        net_mgr.snapshot.wifi_networks.get(state.wifi_idx - 2)
                                    {
                                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                        net_mgr.send(NetworkCommand::ForgetWifi(net.ssid.clone()));
                                    }
                                }
                            }
                            InputAction::PlatformMenu => {
                                trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                net_mgr.send(NetworkCommand::DisconnectWifi);
                            }
                            _ => {}
                        }
                    }
                    NetworkPage::Bluetooth => {
                        let total = 2 + net_mgr.snapshot.bt_devices.len();
                        match action {
                            InputAction::Back | InputAction::Exit => {
                                trigger_sfx(&state, &mut audio, SfxKind::Back);
                                state.network_page = NetworkPage::None;
                            }
                            InputAction::Up => {
                                trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                state.bt_idx = if state.bt_idx == 0 {
                                    total.saturating_sub(1)
                                } else {
                                    state.bt_idx - 1
                                };
                            }
                            InputAction::Down => {
                                trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                state.bt_idx = (state.bt_idx + 1) % total.max(1);
                            }
                            InputAction::Confirm => {
                                trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                match state.bt_idx {
                                    0 => net_mgr.send(NetworkCommand::ToggleBt(
                                        !net_mgr.snapshot.bt_powered,
                                    )),
                                    1 => net_mgr.send(NetworkCommand::RefreshBt),
                                    idx => {
                                        if let Some(dev) = net_mgr.snapshot.bt_devices.get(idx - 2) {
                                            if dev.connected {
                                                net_mgr.send(NetworkCommand::DisconnectBt(
                                                    dev.mac.clone(),
                                                ));
                                            } else {
                                                net_mgr.send(NetworkCommand::ConnectBt(
                                                    dev.mac.clone(),
                                                ));
                                            }
                                        }
                                    }
                                }
                            }
                            InputAction::ToggleTheme => {
                                if state.bt_idx >= 2 {
                                    if let Some(dev) =
                                        net_mgr.snapshot.bt_devices.get(state.bt_idx - 2)
                                    {
                                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                        net_mgr.send(NetworkCommand::RemoveBt(dev.mac.clone()));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    NetworkPage::None => {}
                }
                continue;
            }

            if state.show_sys_menu {
                const SYS_MENU_COUNT: usize = 27;
                match action {
                    InputAction::Back | InputAction::Exit => {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                        state.show_sys_menu = false;
                    }
                    InputAction::Up => {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        state.sys_menu_idx = if state.sys_menu_idx == 0 {
                            SYS_MENU_COUNT - 1
                        } else {
                            state.sys_menu_idx - 1
                        };
                    }
                    InputAction::Down => {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        state.sys_menu_idx = (state.sys_menu_idx + 1) % SYS_MENU_COUNT;
                    }
                    InputAction::Left | InputAction::Right | InputAction::Confirm => {
                        let dir: i8 = if action == InputAction::Left { -1 } else { 1 };
                        match state.sys_menu_idx {
                            0 if action == InputAction::Confirm => {
                                trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                state.show_sys_menu = false;
                                state.search_modal = Some(SearchModalState::new());
                            }
                            1 if action == InputAction::Confirm => {
                                if let Some(row) = state.active_selected_row() {
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    state.show_sys_menu = false;
                                    state.game_detail =
                                        Some(GameDetailState::open(row.platform, row.game));
                                } else {
                                    trigger_sfx(&state, &mut audio, SfxKind::Back);
                                    state.set_toast("请先选中一款游戏");
                                }
                            }
                            2 => {
                                state.adjust_volume(dir * 5);
                                trigger_sfx(&state, &mut audio, SfxKind::Tick);
                            }
                            3 => {
                                state.adjust_brightness(dir * 5);
                                trigger_sfx(&state, &mut audio, SfxKind::Tick);
                            }
                            4 => {
                                state.cycle_blue_light(dir);
                                sdl_slot
                                    .as_mut()
                                    .unwrap()
                                    .set_display_color(state.display_color_uniforms(None));
                                trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                state.set_toast(format!(
                                    "护眼蓝光过滤: {}",
                                    state.user_prefs.display_color.blue_light.label()
                                ));
                            }
                            5 => {
                                state.cycle_sleep_timeout(dir);
                                trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                            }
                            6 => {
                                state.cycle_perf_profile(dir);
                                let _ = flux_web::fan::apply_fan_for_user(&state.user_prefs, None);
                                trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                state.set_toast(format!(
                                    "性能模式: {}",
                                    state.user_prefs.perf_profile.label()
                                ));
                            }
                            7 => {
                                state.cycle_fast_forward_speed(dir);
                                trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                state.set_toast(format!(
                                    "快进倍率: {}×",
                                    state.user_prefs.effective_fast_forward_speed()
                                ));
                            }
                            8 => {
                                state.cycle_font_scale(dir);
                                trigger_sfx(&state, &mut audio, SfxKind::Tick);
                            }
                            9 => {
                                state.toggle_ui_sfx();
                                trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                            }
                            10 => {
                                state.toggle_bgm_enabled();
                                sync_theme_bgm(&state, &mut audio);
                                trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                state.set_toast(if state.user_prefs.bgm_enabled {
                                    "背景音乐: 开启".to_string()
                                } else {
                                    "背景音乐: 关闭".to_string()
                                });
                            }
                            11 => {
                                state.adjust_bgm_volume(dir * 5);
                                audio.set_bgm_volume(state.user_prefs.effective_bgm_volume());
                                trigger_sfx(&state, &mut audio, SfxKind::Tick);
                            }
                            12 => {
                                let len = state.themes.len().max(1);
                                let next = if dir < 0 {
                                    if state.theme_idx == 0 { len - 1 } else { state.theme_idx - 1 }
                                } else {
                                    (state.theme_idx + 1) % len
                                };
                                state.set_theme_idx(next, &mut canvas);
                                sync_theme_bgm(&state, &mut audio);
                                trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                            }
                            13 => {
                                let lbl = state.cycle_wallpaper(dir);
                                trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                let lcol = state.active_led_color().to_string();
                                led_state.set_color(&led, &lcol);
                                state.set_toast(format!("壁纸: {lbl}"));
                            }
                            14 => {
                                state.toggle_led_enabled();
                                led.set_enabled(state.user_prefs.led_enabled);
                                if state.user_prefs.led_enabled {
                                    let lcol = state.active_led_color().to_string();
                                    led_state.set_color(&led, &lcol);
                                }
                                trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                            }
                            15 => {
                                state.adjust_led_brightness(dir);
                                led.set_user_brightness(state.user_prefs.effective_led_brightness());
                                trigger_sfx(&state, &mut audio, SfxKind::Tick);
                            }
                            16 => {
                                state.toggle_led_color_source();
                                trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                let lcol = state.active_led_color().to_string();
                                led_state.set_color(&led, &lcol);
                                state.set_toast(format!("摇杆灯: {}", state.led_source_label()));
                            }
                            17 => {
                                state.cycle_dpad_debounce(dir);
                                sdl_slot
                                    .as_mut()
                                    .unwrap()
                                    .set_dpad_debounce(state.user_prefs.dpad_debounce);
                                trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                            }
                            18 => {
                                if let Some(lib) = state.active_library() {
                                    let pid = lib.platform.id.clone();
                                    if let Some(lbl) = state.cycle_platform_core(&pid, dir) {
                                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                        state.set_toast(format!("{} 核心: {lbl}", pid.to_uppercase()));
                                    }
                                }
                            }
                            19 => {
                                if let Some(row) = state.active_selected_row() {
                                    if let Some(lbl) = state.cycle_game_core(
                                        &row.platform.id,
                                        &row.game.rom_path,
                                        dir,
                                    ) {
                                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                        state.set_toast(format!("单游戏核心: {lbl}"));
                                    }
                                }
                            }
                            20 => {
                                let mode = state.toggle_browse_mode();
                                trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                state.set_toast(format!("列表浏览模式: {}", mode.label()));
                            }
                            21 => {
                                state.user_prefs.reflective_bezel = !state.user_prefs.reflective_bezel;
                                state.save_user_prefs();
                                trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                state.set_toast(if state.user_prefs.reflective_bezel {
                                    "动态反射边框: 开启".to_string()
                                } else {
                                    "动态反射边框: 关闭".to_string()
                                });
                            }
                            22 if action == InputAction::Confirm => {
                                trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                state.wifi_idx = 0;
                                net_mgr.snapshot.last_result = None;
                                state.network_page = NetworkPage::Wifi;
                                net_mgr.send(NetworkCommand::RefreshWifi);
                            }
                            23 if action == InputAction::Confirm => {
                                trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                state.bt_idx = 0;
                                net_mgr.snapshot.last_result = None;
                                state.network_page = NetworkPage::Bluetooth;
                                net_mgr.send(NetworkCommand::RefreshBt);
                            }
                            24 if action == InputAction::Confirm => {
                                trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                if let Some(old) = suspended_session.take() {
                                    persist_sram_for_suspended(&old);
                                    drop(old);
                                    state.suspended_game = None;
                                }
                                led.restore();
                                return Ok(());
                            }
                            25 if action == InputAction::Confirm => {
                                trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                clear_fast_resume(&default_fast_resume_dir());
                                if let Some(old) = suspended_session.take() {
                                    persist_sram_for_suspended(&old);
                                    drop(old);
                                    state.suspended_game = None;
                                }
                                led.restore();
                                audio.pause_and_release();
                                drop(sdl_slot.take());
                                if let Err(err) = exec_power_command(BASEOS_REBOOT_BIN, "reboot") {
                                    eprintln!("FluxUI reboot error: {err}");
                                }
                                return Ok(());
                            }
                            26 if action == InputAction::Confirm => {
                                trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                clear_fast_resume(&default_fast_resume_dir());
                                if let Some(old) = suspended_session.take() {
                                    persist_sram_for_suspended(&old);
                                    drop(old);
                                    state.suspended_game = None;
                                }
                                led.restore();
                                audio.pause_and_release();
                                drop(sdl_slot.take());
                                if let Err(err) = exec_power_command(BASEOS_POWEROFF_BIN, "poweroff") {
                                    eprintln!("FluxUI poweroff error: {err}");
                                }
                                return Ok(());
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
                continue;
            }

            if state.show_grid {
                let grid_items = state.grid_platforms();
                let count = grid_items.len();
                match action {
                    InputAction::Back | InputAction::PlatformMenu => {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                        state.show_grid = false;
                    }
                    InputAction::Exit => {
                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                        state.show_grid = false;
                        state.show_sys_menu = true;
                        state.sys_menu_idx = 0;
                    }
                    InputAction::ToggleTheme => {
                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                        let next = (state.theme_idx + 1) % state.themes.len().max(1);
                        state.set_theme_idx(next, &mut canvas);
                        sync_theme_bgm(&state, &mut audio);
                        let name = state.theme().name.clone();
                        state.set_toast(format!("主题: {name}"));
                    }
                    InputAction::Left if count > 0 => {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        state.grid_idx = if state.grid_idx == 0 {
                            count - 1
                        } else {
                            state.grid_idx - 1
                        };
                        let c = state.grid_platforms()[state.grid_idx].led_color.clone();
                        led_state.set_color(&led, &c);
                    }
                    InputAction::Right if count > 0 => {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        state.grid_idx = (state.grid_idx + 1) % count;
                        let c = state.grid_platforms()[state.grid_idx].led_color.clone();
                        led_state.set_color(&led, &c);
                    }
                    InputAction::Up if count > 0 => {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        state.grid_idx = state.grid_idx.saturating_sub(3);
                        let c = state.grid_platforms()[state.grid_idx].led_color.clone();
                        led_state.set_color(&led, &c);
                    }
                    InputAction::Down if count > 0 => {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        state.grid_idx = (state.grid_idx + 3).min(count - 1);
                        let c = state.grid_platforms()[state.grid_idx].led_color.clone();
                        led_state.set_color(&led, &c);
                    }
                    InputAction::Confirm if count > 0 => {
                        trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                        let chosen_id = state.grid_platforms()[state.grid_idx].id.clone();
                        state.cat_idx = 0;
                        state.current_folder = None;
                        if let Some(pos) = state
                            .libraries
                            .iter()
                            .position(|l| l.platform.id == chosen_id)
                        {
                            state.platform_idx = pos;
                            state.game_idx = 0;
                            state.cursor_y_anim = 0.0;
                            state.cover_fade = 0.2;
                            state.reset_marquee();
                        } else {
                            state.set_toast(format!("{} 目录暂无 ROM", chosen_id.to_uppercase()));
                        }
                        state.show_grid = false;
                        let lcol = state.active_led_color().to_string();
                        led_state.set_color(&led, &lcol);
                    }
                    _ => {}
                }
                continue;
            }

            match action {
                InputAction::Exit => {
                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                    state.show_sys_menu = true;
                    state.sys_menu_idx = 0;
                }
                InputAction::ToggleTheme => {
                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                    let next = (state.theme_idx + 1) % state.themes.len().max(1);
                    state.set_theme_idx(next, &mut canvas);
                    sync_theme_bgm(&state, &mut audio);
                    let name = state.theme().name.clone();
                    state.set_toast(format!("主题: {name}"));
                }
                InputAction::ToggleFavorite => {
                    if let Some((title, fav)) = state.toggle_selected_favorite() {
                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                        if fav {
                            state.set_toast(format!("已加入收藏: {title}"));
                        } else {
                            state.set_toast(format!("已取消收藏: {title}"));
                        }
                        let lcol = state.active_led_color().to_string();
                        led_state.set_color(&led, &lcol);
                    }
                }
                InputAction::JumpPrev => {
                    if state.jump_game_initial(false).is_some() {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        let lcol = state.active_led_color().to_string();
                        led_state.set_color(&led, &lcol);
                    }
                }
                InputAction::JumpNext => {
                    if state.jump_game_initial(true).is_some() {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        let lcol = state.active_led_color().to_string();
                        led_state.set_color(&led, &lcol);
                    }
                }
                InputAction::PlatformMenu => {
                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                    state.show_grid = true;
                    state.grid_idx = state
                        .platform_idx
                        .min(state.grid_platforms().len().saturating_sub(1));
                }
                InputAction::PrevCat => {
                    trigger_sfx(&state, &mut audio, SfxKind::Tick);
                    state.cat_idx = if state.cat_idx == 0 {
                        CategoryTab::ALL.len() - 1
                    } else {
                        state.cat_idx - 1
                    };
                    state.platform_idx = 0;
                    state.current_folder = None;
                    state.game_idx = 0;
                    state.cursor_y_anim = 0.0;
                    state.cover_fade = 0.25;
                    state.reset_marquee();
                    let lcol = state.active_led_color().to_string();
                    led_state.set_color(&led, &lcol);
                    sync_theme_bgm(&state, &mut audio);
                }
                InputAction::NextCat => {
                    trigger_sfx(&state, &mut audio, SfxKind::Tick);
                    state.cat_idx = (state.cat_idx + 1) % CategoryTab::ALL.len();
                    state.platform_idx = 0;
                    state.current_folder = None;
                    state.game_idx = 0;
                    state.cursor_y_anim = 0.0;
                    state.cover_fade = 0.25;
                    state.reset_marquee();
                    let lcol = state.active_led_color().to_string();
                    led_state.set_color(&led, &lcol);
                    sync_theme_bgm(&state, &mut audio);
                }
                InputAction::Left => {
                    let count = state.filtered_libraries().len();
                    if count > 0 {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        state.platform_idx = if state.platform_idx == 0 {
                            count - 1
                        } else {
                            state.platform_idx - 1
                        };
                        state.current_folder = None;
                        state.game_idx = 0;
                        state.cursor_y_anim = 0.0;
                        state.cover_fade = 0.25;
                        state.reset_marquee();
                        let lcol = state.active_led_color().to_string();
                        led_state.set_color(&led, &lcol);
                        sync_theme_bgm(&state, &mut audio);
                    }
                }
                InputAction::Right => {
                    let count = state.filtered_libraries().len();
                    if count > 0 {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        state.platform_idx = (state.platform_idx + 1) % count;
                        state.current_folder = None;
                        state.game_idx = 0;
                        state.cursor_y_anim = 0.0;
                        state.cover_fade = 0.25;
                        state.reset_marquee();
                        let lcol = state.active_led_color().to_string();
                        led_state.set_color(&led, &lcol);
                        sync_theme_bgm(&state, &mut audio);
                    }
                }
                InputAction::Up => {
                    let count = state.active_browse_items().len();
                    if count > 0 {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        state.game_idx = if state.game_idx == 0 {
                            count - 1
                        } else {
                            state.game_idx - 1
                        };
                        state.cover_fade = 0.35;
                        state.reset_marquee();
                        if state.is_virtual_tab() {
                            let lcol = state.active_led_color().to_string();
                            led_state.set_color(&led, &lcol);
                        }
                    }
                }
                InputAction::Down => {
                    let count = state.active_browse_items().len();
                    if count > 0 {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        state.game_idx = (state.game_idx + 1) % count;
                        state.cover_fade = 0.35;
                        state.reset_marquee();
                        if state.is_virtual_tab() {
                            let lcol = state.active_led_color().to_string();
                            led_state.set_color(&led, &lcol);
                        }
                    }
                }
                InputAction::Home => {
                    if let Some(mut sess) = suspended_session.take() {
                        trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                        led.mode(&sess.platform.led_color);
                        let platform_perf_hint = sess
                            .platform
                            .perf_profile
                            .as_deref()
                            .and_then(flux_mod::PerfProfile::from_str_opt);
                        let _fan_guard = ActivePlatformGuard::enter(
                            &web_active_platform,
                            &sess.platform.id,
                            platform_perf_hint,
                            &state,
                        );
                        let play_start = Instant::now();
                        let run_res = run_ingame_loop(
                            sdl_slot.as_mut().unwrap(),
                            &mut canvas,
                            &mut audio,
                            &mut state,
                            &sess.platform,
                            &sess.game,
                            &mut sess.core,
                            &mut sess.session,
                        );
                        let play_secs = play_start.elapsed().as_secs();
                        finish_ingame_return(
                            run_res,
                            play_secs,
                            sess,
                            &mut suspended_session,
                            &mut state,
                            sdl_slot.as_mut().unwrap(),
                            &mut axis_state,
                            &mut led_throttler,
                            &mut led_state,
                            &led,
                            &mut dirty_frames,
                        );
                    }
                }
                InputAction::Confirm => {
                    match state.active_selected_browse_item() {
                        Some(BrowseItem::Folder { rel_path, .. }) => {
                            trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                            state.enter_folder(rel_path);
                        }
                        Some(BrowseItem::Game(row)) => {
                            launch_or_resume_row(
                                row,
                                &mut state,
                                &mut sdl_slot,
                                &mut canvas,
                                &mut audio,
                                &sys,
                                &mut suspended_session,
                                &mut axis_state,
                                &mut led_throttler,
                                &mut led_state,
                                &led,
                                &web_active_platform,
                                &mut dirty_frames,
                            )?;
                        }
                        None if !state.is_virtual_tab() => {
                            trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                            state.show_grid = true;
                        }
                        None => {}
                    }
                }
                InputAction::Back => {
                    let _ = state.leave_folder();
                    trigger_sfx(&state, &mut audio, SfxKind::Back);
                }
                InputAction::VolumeUp | InputAction::VolumeDown | InputAction::PowerButton => {}
            }
        }

        if let Some(t0) = frame_started {
            // Pace active frames to <= 60Hz (16.6ms) so RK3562 KMSDRM never hits -EBUSY (-16) pageflip errors.
            let elapsed_us = t0.elapsed().as_micros() as u64;
            if elapsed_us < 16_600 {
                std::thread::sleep(std::time::Duration::from_micros(16_600 - elapsed_us));
            }
        } else if !animating && dirty_frames == 0 {
            sdl_slot.as_mut().unwrap().delay(16);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn launch_or_resume_row(
    row: ActiveGameRow,
    state: &mut AppState,
    sdl_slot: &mut Option<SdlVideo>,
    canvas: &mut Canvas,
    audio: &mut AudioEngine,
    sys: &SystemStatus,
    suspended_session: &mut Option<SuspendedSession>,
    axis_state: &mut (i8, i8),
    led_throttler: &mut LedAudioThrottler,
    led_state: &mut LedPulseState,
    led: &LedClient,
    web_active_platform: &Arc<Mutex<Option<String>>>,
    dirty_frames: &mut u8,
) -> Result<(), String> {
    if suspended_session
        .as_ref()
        .is_some_and(|s| s.game.rom_path == row.game.rom_path)
    {
        if let Some(mut sess) = suspended_session.take() {
            trigger_sfx(state, audio, SfxKind::Confirm);
            led.mode(&sess.platform.led_color);
            let platform_perf_hint = sess
                .platform
                .perf_profile
                .as_deref()
                .and_then(flux_mod::PerfProfile::from_str_opt);
            let _fan_guard = ActivePlatformGuard::enter(
                web_active_platform,
                &sess.platform.id,
                platform_perf_hint,
                state,
            );
            let play_start = Instant::now();
            let run_res = run_ingame_loop(
                sdl_slot.as_mut().unwrap(),
                canvas,
                audio,
                state,
                &sess.platform,
                &sess.game,
                &mut sess.core,
                &mut sess.session,
            );
            let play_secs = play_start.elapsed().as_secs();
            finish_ingame_return(
                run_res,
                play_secs,
                sess,
                suspended_session,
                state,
                sdl_slot.as_mut().unwrap(),
                axis_state,
                led_throttler,
                led_state,
                led,
                dirty_frames,
            );
            return Ok(());
        }
    }

    if row.game.disc_paths.len() > 1 {
        trigger_sfx(state, audio, SfxKind::Toggle);
        let options = build_disc_options(&row.game);
        state.disc_select = Some(DiscSelectState {
            platform: row.platform,
            game: row.game,
            options,
            selected_idx: 0,
        });
        return Ok(());
    }

    let mut skip_auto_load = false;
    if let Some(sdl) = sdl_slot.as_mut() {
        if sdl.is_a_held() {
            let start = Instant::now();
            while start.elapsed().as_millis() < 500 {
                let _ = sdl.poll_actions(axis_state);
                if !sdl.is_a_held() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
            if sdl.is_a_held() {
                skip_auto_load = true;
                state.set_toast("长按 A：从头启动".to_string());
            }
        }
    }

    let res = launch_game_now_opts(
        &row.platform,
        &row.game,
        state,
        sdl_slot,
        canvas,
        audio,
        sys,
        suspended_session,
        axis_state,
        led_throttler,
        led_state,
        led,
        web_active_platform,
        dirty_frames,
        skip_auto_load,
        false,
    );
    clear_fast_resume(&default_fast_resume_dir());
    res
}

#[allow(clippy::too_many_arguments)]
fn launch_game_now(
    platform: &flux_core::PlatformDef,
    game: &flux_core::GameEntry,
    state: &mut AppState,
    sdl_slot: &mut Option<SdlVideo>,
    canvas: &mut Canvas,
    audio: &mut AudioEngine,
    sys: &SystemStatus,
    suspended_session: &mut Option<SuspendedSession>,
    axis_state: &mut (i8, i8),
    led_throttler: &mut LedAudioThrottler,
    led_state: &mut LedPulseState,
    led: &LedClient,
    web_active_platform: &Arc<Mutex<Option<String>>>,
    dirty_frames: &mut u8,
) -> Result<(), String> {
    launch_game_now_opts(
        platform,
        game,
        state,
        sdl_slot,
        canvas,
        audio,
        sys,
        suspended_session,
        axis_state,
        led_throttler,
        led_state,
        led,
        web_active_platform,
        dirty_frames,
        false,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn launch_game_now_opts(
    platform: &flux_core::PlatformDef,
    game: &flux_core::GameEntry,
    state: &mut AppState,
    sdl_slot: &mut Option<SdlVideo>,
    canvas: &mut Canvas,
    audio: &mut AudioEngine,
    sys: &SystemStatus,
    suspended_session: &mut Option<SuspendedSession>,
    axis_state: &mut (i8, i8),
    led_throttler: &mut LedAudioThrottler,
    led_state: &mut LedPulseState,
    led: &LedClient,
    web_active_platform: &Arc<Mutex<Option<String>>>,
    dirty_frames: &mut u8,
    skip_auto_load: bool,
    fast_resume_mode: bool,
) -> Result<(), String> {
    if let Some(old) = suspended_session.take() {
        persist_sram_for_suspended(&old);
        drop(old);
        state.suspended_game = None;
    }

    trigger_sfx(state, audio, SfxKind::Confirm);
    audio.stop_bgm();
    let core_mod = state
        .resolved_game_core_mod(&platform.id, &game.rom_path)
        .cloned();
    let platform_perf_hint = platform
        .perf_profile
        .as_deref()
        .and_then(flux_mod::PerfProfile::from_str_opt);
    hwctrl::apply_perf_profile_for_platform_with_hint(
        state.user_prefs.perf_profile,
        state.user_prefs.platform_perf.get(&platform.id).copied(),
        platform_perf_hint,
        &platform.id,
        hwctrl::PerfContext::InGame,
    );
    let _fan_guard = ActivePlatformGuard::enter(
        web_active_platform,
        &platform.id,
        platform_perf_hint,
        state,
    );
    let mut launch_platform = platform.clone();
    if let Some(ref m) = core_mod {
        match m.entry.runner {
            CoreRunnerPreference::Direct | CoreRunnerPreference::Retroarch => {
                launch_platform.runner = RunnerKind::Retroarch;
                launch_platform.core = m.so_path.to_string_lossy().into_owned();
            }
            CoreRunnerPreference::Standalone => {
                launch_platform.runner = RunnerKind::Direct;
                launch_platform.core = m.so_path.to_string_lossy().into_owned();
                let (args, env) = m.expanded_args_and_env();
                launch_platform.args = args;
                launch_platform.env.extend(env);
                launch_platform.wayland = m.entry.wayland;
            }
            CoreRunnerPreference::EmmcBridge => {
                launch_platform.runner = RunnerKind::EmmcBridge;
                launch_platform.core = m.so_path.to_string_lossy().into_owned();
                let (args, env) = m.expanded_args_and_env();
                launch_platform.args = args;
                launch_platform.env.extend(env);
                launch_platform.wayland = m.entry.wayland;
            }
        }
    }
    let plan = build_launch_plan(&launch_platform, game);
    let total_ms = if fast_resume_mode {
        0
    } else {
        launch_duration_ms(state.theme().anim_speed)
    };
    if total_ms > 0 {
        let theme_snapshot = state.effective_theme();
        let start = Instant::now();
        let mut beat_sent = false;
        loop {
            let elapsed = start.elapsed().as_millis() as u64;
            let p = (elapsed as f32 / total_ms as f32).min(1.0);
            if !beat_sent && p >= 0.33 {
                led.beat(4, &plan.led_color);
                beat_sent = true;
            }
            render_frame(canvas, state, sys);
            let cover = game.cover_path.as_deref().and_then(|cp| state.get_cover(cp));
            render_launch_fx(
                canvas,
                &theme_snapshot,
                platform,
                &game.title,
                cover,
                p,
            );
            let _ = sdl_slot.as_mut().unwrap().present(&canvas.pixels);
            if elapsed >= total_ms {
                break;
            }
            sdl_slot.as_mut().unwrap().delay(16);
        }
    } else {
        led.beat(4, &plan.led_color);
    }

    let cloud_hook = CloudLaunchHook::new(
        default_cloud_config_path(),
        ingame::saves_root_dir(),
        state.catalog.clone(),
    )
    .with_games_dir(state.games_dir.clone());

    let try_direct = launch_platform.runner == RunnerKind::Retroarch
        && core_mod
            .as_ref()
            .is_none_or(|m| m.entry.runner == CoreRunnerPreference::Direct);
    if try_direct {
        let _ = cloud_hook.pre_launch(&plan);
        if let Some(msg) = cloud_hook.take_last_notice() {
            state.set_toast(msg);
        }
        match try_load_direct_core(&launch_platform, game, core_mod.as_ref()) {
            Ok(core) => {
                let mut sess = SuspendedSession {
                    platform: launch_platform.clone(),
                    game: game.clone(),
                    core,
                    session: InGameSessionState {
                        aspect_mode: flux_libretro::AspectMode::from_str_lossy(
                            state.user_prefs.effective_aspect_mode_str(&platform.id),
                        ),
                        skip_auto_load,
                        fast_resume_active: fast_resume_mode,
                        ..InGameSessionState::default()
                    },
                };
                let play_start = Instant::now();
                let _ = flux_core::save_fast_resume(
                    &default_fast_resume_dir(),
                    &FastResumeEntry::new(&platform.id, &game.rom_path, &game.title, "direct"),
                );
                let run_res = run_ingame_loop(
                    sdl_slot.as_mut().unwrap(),
                    canvas,
                    audio,
                    state,
                    &sess.platform,
                    &sess.game,
                    &mut sess.core,
                    &mut sess.session,
                );
                let play_secs = play_start.elapsed().as_secs();
                let is_exited = matches!(run_res, Ok(InGameExit::Exited));
                if is_exited {
                    clear_fast_resume(&default_fast_resume_dir());
                }
                finish_ingame_return(
                    run_res,
                    play_secs,
                    sess,
                    suspended_session,
                    state,
                    sdl_slot.as_mut().unwrap(),
                    axis_state,
                    led_throttler,
                    led_state,
                    led,
                    dirty_frames,
                );
                sync_theme_bgm(state, audio);
                if is_exited {
                    let _ = cloud_hook.post_exit(&plan, 0);
                    if let Some(msg) = cloud_hook.take_last_notice() {
                        state.set_toast(msg);
                    }
                }
                return Ok(());
            }
            Err(err) => {
                eprintln!(
                    "FluxUI direct libretro unavailable [{} / {}]: {err}; falling back to RetroArch",
                    launch_platform.id, launch_platform.core
                );
            }
        }
    }

    audio.pause_and_release();
    clear_linux_fb0();
    drop(sdl_slot.take());
    eprintln!(
        "FluxUI launch [{}]: {} {}",
        plan.platform_id,
        plan.command.program.display(),
        plan.command.args.join(" ")
    );
    let vol_watcher = crate::sdl2::evdev::InGameVolumeWatcher::start(state.system_volume);
    let force_exit = vol_watcher.force_exit_flag();
    let play_start = Instant::now();
    let auto_state_opts = RetroarchAutoStateOpts {
        auto_save: state.user_prefs.effective_auto_save_state(&platform.id),
        auto_load: !skip_auto_load && state.user_prefs.effective_auto_load_state(&platform.id),
    };
    let runner_tier = if launch_platform.runner == RunnerKind::Retroarch {
        "retroarch"
    } else if platform.id == "ports" {
        "portmaster"
    } else {
        "standalone"
    };
    let _ = flux_core::save_fast_resume(
        &default_fast_resume_dir(),
        &FastResumeEntry::new(&platform.id, &game.rom_path, &game.title, runner_tier),
    );
    let res = execute_launch_plan_cancellable_with_opts(
        &plan,
        &cloud_hook,
        Some(&force_exit),
        auto_state_opts,
    );
    if fast_resume_mode {
        clear_attempting(&default_fast_resume_dir());
    }
    clear_fast_resume(&default_fast_resume_dir());
    let play_secs = play_start.elapsed().as_secs();
    state.system_volume = vol_watcher.stop();
    std::thread::sleep(std::time::Duration::from_millis(60));
    clear_linux_fb0();
    *sdl_slot = Some(SdlVideo::open("FluxUI", SCREEN_W as i32, SCREEN_H as i32)?);
    sdl_slot
        .as_mut()
        .unwrap()
        .set_dpad_debounce(state.user_prefs.dpad_debounce);
    sdl_slot
        .as_mut()
        .unwrap()
        .set_display_color(state.display_color_uniforms(None));
    hwctrl::apply_perf_profile_for_context(state.user_prefs.perf_profile, None, hwctrl::PerfContext::Menu);
    audio.resume();
    sync_theme_bgm(state, audio);
    led_throttler.reset();
    *dirty_frames = 2;
    let lcol = state.active_led_color().to_string();
    led_state.set_color(led, &lcol);
    state.record_play_session(&platform.id, game, play_secs);
    if let Some(msg) = cloud_hook.take_last_notice() {
        state.set_toast(msg);
    }
    match res {
        Ok(0) => {}
        Ok(code) => {
            eprintln!("FluxUI launch exited with code={code}");
            state.set_toast(format!("模拟器退出 (code={code})"));
        }
        Err(err) => {
            eprintln!("FluxUI launch error: {err}");
            state.set_toast(format!("启动失败: {err}"));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn finish_ingame_return(
    run_res: Result<InGameExit, String>,
    play_secs: u64,
    sess: SuspendedSession,
    suspended_slot: &mut Option<SuspendedSession>,
    state: &mut AppState,
    sdl: &mut SdlVideo,
    axis_state: &mut (i8, i8),
    led_throttler: &mut LedAudioThrottler,
    led_state: &mut LedPulseState,
    led: &LedClient,
    dirty_frames: &mut u8,
) {
    let _ = sdl.poll_actions(axis_state);
    sdl.set_display_color(state.display_color_uniforms(None));
    hwctrl::apply_perf_profile_for_context(state.user_prefs.perf_profile, None, hwctrl::PerfContext::Menu);
    state.last_activity = Instant::now();
    led_throttler.reset();
    *dirty_frames = 2;
    state.reset_marquee();
    let lcol = state.active_led_color().to_string();
    led_state.set_color(led, &lcol);
    state.record_play_session(&sess.platform.id, &sess.game, play_secs);
    match run_res {
        Ok(InGameExit::Suspended) => {
            state.suspended_game = Some(SuspendedGameBadge {
                platform_id: sess.platform.id.clone(),
                game_title: sess.game.title.clone(),
                rom_path: sess.game.rom_path.clone(),
                cover_path: sess.game.cover_path.clone(),
            });
            *suspended_slot = Some(sess);
        }
        Ok(InGameExit::Exited) => {
            drop(sess);
            *suspended_slot = None;
            state.suspended_game = None;
        }
        Err(err) => {
            drop(sess);
            *suspended_slot = None;
            state.suspended_game = None;
            eprintln!("FluxUI direct libretro runtime error: {err}");
            state.set_toast(format!("运行异常: {err}"));
        }
    }
}

/// Headless 1024×768 PNG snapshot exporter (`--dump-frame <dir>`).
/// Does not touch SDL2 or `/dev/input/event*`.
pub fn dump_frames(catalog: PlatformCatalog, out_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut canvas = Canvas::new();
    let mut state = AppState::new_for_snapshot(catalog);
    state.apply_theme_assets(&mut canvas);
    let sys = SystemStatus::snapshot_mock();
    let mut written = Vec::new();

    // 1. Editorial Dark main view
    state.theme_idx = 0;
    state.show_grid = false;
    state.platform_idx = 0;
    state.game_idx = 0;
    state.cursor_y_anim = 0.0;
    render_frame(&mut canvas, &mut state, &sys);
    let p1 = out_dir.join("01-dark-main.png");
    canvas.save_png(&p1)?;
    written.push(p1);

    // 2. Editorial Paper main view
    state.theme_idx = 1;
    render_frame(&mut canvas, &mut state, &sys);
    let p2 = out_dir.join("02-paper-main.png");
    canvas.save_png(&p2)?;
    written.push(p2);

    // 3. Platform grid overlay (on Editorial Dark, showcasing full platform catalog)
    state.theme_idx = 0;
    state.show_grid = true;
    state.grid_idx = 2;
    let saved_libs = std::mem::take(&mut state.libraries);
    render_frame(&mut canvas, &mut state, &sys);
    state.libraries = saved_libs;
    let p3 = out_dir.join("03-platform-grid.png");
    canvas.save_png(&p3)?;
    written.push(p3);
    state.show_grid = false;

    // 4-6. Launch animation keyframes (Cart, Disc, Arcade)
    let launch_cases = [
        (0usize, 0.55f32, "04-launch-cart.png"),
        (1usize, 0.55f32, "05-launch-disc.png"),
        (2usize, 0.52f32, "06-launch-arcade.png"),
    ];
    for (plat_idx, progress, filename) in launch_cases {
        state.platform_idx = plat_idx.min(state.libraries.len().saturating_sub(1));
        state.game_idx = 0;
        state.cursor_y_anim = 0.0;
        render_frame(&mut canvas, &mut state, &sys);
        if let Some(lib) = state.active_library().cloned() {
            if let Some(game) = lib.games.first() {
                let theme = state.theme().clone();
                render_launch_fx(&mut canvas, &theme, &lib.platform, &game.title, None, progress);
            }
        }
        let path = out_dir.join(filename);
        canvas.save_png(&path)?;
        written.push(path);
    }

    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::{parse_debug_input_action, should_wake_on_power_unplug};
    use crate::sdl2::InputAction;

    #[test]
    fn wakes_from_soft_sleep_on_external_power_unplug_edge() {
        // Started plugged in: staying plugged does not wake; unplugging wakes.
        let mut was_ext = true;
        assert!(!should_wake_on_power_unplug(&mut was_ext, true));
        assert!(was_ext);
        assert!(should_wake_on_power_unplug(&mut was_ext, false));
        assert!(!was_ext);
        // Staying unplugged does not re-trigger.
        assert!(!should_wake_on_power_unplug(&mut was_ext, false));

        // Started unplugged: plugging in arms detector; later unplugging wakes.
        let mut was_ext_later = false;
        assert!(!should_wake_on_power_unplug(&mut was_ext_later, false));
        assert!(!should_wake_on_power_unplug(&mut was_ext_later, true));
        assert!(was_ext_later);
        assert!(should_wake_on_power_unplug(&mut was_ext_later, false));
    }

    #[test]
    fn parses_debug_input_actions_case_insensitively() {
        assert_eq!(parse_debug_input_action("START"), Some(InputAction::Exit));
        assert_eq!(parse_debug_input_action("a"), Some(InputAction::Confirm));
        assert_eq!(parse_debug_input_action("  L2 "), Some(InputAction::JumpPrev));
        assert_eq!(parse_debug_input_action("toggle_favorite"), Some(InputAction::ToggleFavorite));
        assert_eq!(parse_debug_input_action("unknown_btn"), None);
    }
}
