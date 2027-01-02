//! FluxUI event loop, double-buffered KMSDRM scheduling, emulator handoff,
//! and headless `--dump-frame` PNG snapshot exporter.

pub mod boot_fx;
pub mod controls;
pub mod default_wallpaper;
pub mod details;
pub mod guide;
pub mod hotkeys;
pub mod hwctrl;
pub mod ingame;
pub mod launch_fx;
pub mod menu;
pub mod network;
pub mod page_fx;
pub mod render;
pub mod silhouettes;
pub mod state;
pub mod sysinfo;

use crate::canvas::{Canvas, SCREEN_H, SCREEN_W};
use crate::sdl2::{InputAction, SdlVideo};
use flux_audio::{AudioEngine, BootAudioAssets, LedAudioThrottler, SfxKind};
use flux_core::{
    FastResumeEntry, FastResumeStartup, LaunchHook, MediaType, PlatformCatalog,
    RetroarchAutoStateOpts, RunnerKind, WaylandBezelHole, build_launch_plan,
    check_startup_fast_resume, clear_attempting, clear_fast_resume, default_fast_resume_dir,
    default_platforms_overlay_dir, execute_launch_plan_cancellable_with_opts, mark_attempting,
};
use flux_led::LedClient;
use flux_libretro::AspectMode;
use flux_mod::{
    AnimationSpeed, CoreRunnerPreference, ListStyle, default_fonts_dir, default_mods_roots,
    default_wallpapers_dir,
};
use flux_web::{NetServicesManager, WebConfig, WebServerContext, WebServerHandle, spawn_server};
use guide::GuideReaderState;
use ingame::{
    InGameExit, InGameSessionState, SuspendedSession, persist_resume_for_suspended,
    persist_sram_for_suspended, prewarm_direct_core, rom_resume_state_path, run_ingame_loop,
    run_ingame_loop_with_prewarm,
    saves_root_dir, try_load_direct_core_with_hw_scale_and_bios,
};
use launch_fx::{
    GALLERY_CENTER_RECT, RIGHT_STAGE_RECT, launch_duration_ms,
    render_disc_spin_frame_with_status_from_rect, render_launch_fx, render_launch_fx_from_rect,
    render_load_keepalive_frame_from_rect,
};
use menu::{PowerAction, SysCategory, SysMenuItem, SysSubPage};
use network::{NetworkCommand, NetworkManager, NetworkSnapshot};
use page_fx::{
    LaunchTransitionDir, LaunchTransitionStyle, TransitionAxis, launch_dim_out_duration_ms,
    launch_transition_duration_ms, render_launch_transition_frame_rotated,
};
use render::{render_frame, render_frame_with_net_timed};
use state::{
    ActiveGameRow, AppState, BiosAlertModalState, BrowseItem, CategoryTab, CloudSyncStage,
    DiscSelectState, EmmcHookModalState, EmmcHookStatus, LedPulseState, NetworkPage, SearchFocus,
    SearchModalState, StartQuickItem,
    StartQuickModalState, SuspendedGameBadge, WifiOskState, build_disc_options,
    emmc_hook_pending_first_boot, probe_emmc_hook_status, run_emmc_hook_action,
    visible_selected_row,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use sysinfo::{
    FLUXOS_POWEROFF_BIN, FLUXOS_REBOOT_BIN, LowBatteryAction, LowBatteryGuard, SystemStatus,
    exec_power_command, request_usb_storage_next_boot,
};

/// Cloud save sync is strictly manual (triggered by long-press Y, START modal, or Web UI),
/// never auto-run on game launch/exit.
struct NoopCloudHook;
impl LaunchHook for NoopCloudHook {}

/// Resolve the live LAN `ip:port` for the Web management UI, returning `None` when offline
/// or when only a loopback/unroutable address is present.
pub(crate) fn resolve_web_listen_addr(
    web_port: Option<u16>,
    sys: &SystemStatus,
    net: &NetworkSnapshot,
) -> Option<String> {
    let port = web_port?;
    let ip = net
        .wifi_ip
        .as_deref()
        .filter(|ip| sys.wifi_up && sysinfo::is_usable_lan_ip(ip))
        .or_else(|| {
            sys.lan_ip
                .as_deref()
                .filter(|ip| sysinfo::is_usable_lan_ip(ip))
        })?;
    Some(format!("{ip}:{port}"))
}

/// Wrap-around upward movement across a `cols`-column platform grid.
pub(crate) fn grid_move_up(idx: usize, count: usize, cols: usize) -> usize {
    if count == 0 || cols == 0 {
        return 0;
    }
    if idx >= cols {
        idx - cols
    } else {
        let col = idx % cols;
        let mut last = ((count - 1) / cols) * cols + col;
        if last >= count {
            last = last.saturating_sub(cols);
        }
        last
    }
}

/// Wrap-around downward movement across a `cols`-column platform grid.
pub(crate) fn grid_move_down(idx: usize, count: usize, cols: usize) -> usize {
    if count == 0 || cols == 0 {
        return 0;
    }
    if idx + cols < count {
        idx + cols
    } else {
        idx % cols
    }
}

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
        hwctrl::reset_panel_refresh();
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
        "cloud_sync" | "y_long" => Some(InputAction::CloudSync),
        "prev_cat" | "l1" => Some(InputAction::PrevCat),
        "next_cat" | "r1" => Some(InputAction::NextCat),
        "jump_prev" | "l2" => Some(InputAction::JumpPrev),
        "jump_next" | "r2" => Some(InputAction::JumpNext),
        "toggle_favorite" | "select" | "sel" => Some(InputAction::ToggleFavorite),
        "exit" | "start" | "st" => Some(InputAction::Exit),
        "quit" => Some(InputAction::Quit),
        "menu" | "back_sys" => Some(InputAction::Menu),
        "home" => Some(InputAction::Home),
        "volume_up" | "vol_up" => Some(InputAction::VolumeUp),
        "volume_down" | "vol_down" => Some(InputAction::VolumeDown),
        "brightness_up" | "bri_up" => Some(InputAction::BrightnessUp),
        "brightness_down" | "bri_down" => Some(InputAction::BrightnessDown),
        "power" | "power_button" => Some(InputAction::PowerButton),
        "power_long" => Some(InputAction::PowerLongPress),
        _ => None,
    }
}

fn trigger_sfx(state: &AppState, audio: &mut AudioEngine, kind: SfxKind) {
    if state.effective_ui_sfx() {
        audio.play_sfx(kind);
    }
}

/// Balanced software gain used when BGM is enabled so loudness follows RK817 system volume directly.
const BGM_SYSTEM_FOLLOW_GAIN: u8 = 75;

fn sync_theme_bgm(state: &AppState, audio: &mut AudioEngine) {
    let theme_sfx_dir = state
        .themes
        .get(state.theme_idx)
        .and_then(|t| t.resolve_sfx_dir());
    audio.set_theme_sfx_dir(theme_sfx_dir);

    audio.set_bgm_volume(BGM_SYSTEM_FOLLOW_GAIN);
    if !state.user_prefs.bgm_enabled || state.user_prefs.effective_bgm_volume() == 0 {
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
    let pkg_dir = std::env::var("FLUXOS_PACKAGE_DIR")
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

fn spawn_emmc_hook_probe(slot: &mut Option<std::sync::mpsc::Receiver<EmmcHookStatus>>) {
    if slot.is_some() {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    *slot = Some(rx);
    std::thread::spawn(move || {
        let _ = tx.send(probe_emmc_hook_status());
    });
}

fn poll_emmc_hook_probe(
    slot: &mut Option<std::sync::mpsc::Receiver<EmmcHookStatus>>,
    state: &mut AppState,
) -> bool {
    let Some(rx) = slot.as_ref() else {
        return false;
    };
    match rx.try_recv() {
        Ok(status) => {
            *slot = None;
            let mut changed = state.emmc_hook_status != status;
            state.emmc_hook_status = status;
            if let Some(m) = state.emmc_hook_modal.as_mut() {
                if m.status != status {
                    m.status = status;
                    changed = true;
                }
            }
            changed
        }
        Err(std::sync::mpsc::TryRecvError::Empty) => false,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
            *slot = None;
            false
        }
    }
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

fn execute_safe_menu_poweroff(
    state: &mut AppState,
    suspended_session: &mut Option<SuspendedSession>,
    audio: &mut AudioEngine,
    sdl_slot: &mut Option<SdlVideo>,
    reason: &str,
) {
    eprintln!("FluxUI safe poweroff ({reason}): persisting state and syncing");
    state.remember_nav_state();
    state.flush_nav_prefs_if_due(Instant::now(), true);
    let mut kept_fast_resume = false;
    if let Some(old) = suspended_session.take() {
        persist_sram_for_suspended(&old);
        if state.user_prefs.effective_auto_save_state(&old.platform.id) {
            persist_resume_for_suspended(&old, state);
        }
        if state.user_prefs.fast_resume {
            let _ = flux_core::save_fast_resume(
                &default_fast_resume_dir(),
                &FastResumeEntry::new(&old.platform.id, &old.game.rom_path, &old.game.title, "direct"),
            );
            kept_fast_resume = true;
        }
        drop(old);
        state.suspended_game = None;
    }
    if !kept_fast_resume {
        clear_fast_resume(&default_fast_resume_dir());
    }
    audio.pause_and_release();
    hwctrl::reset_panel_refresh();
    drop(sdl_slot.take());
    let _ = std::process::Command::new("sync").status();
    if let Err(err) = exec_power_command(FLUXOS_POWEROFF_BIN, "poweroff") {
        eprintln!("FluxUI safe poweroff error ({reason}): {err}");
    }
}

/// Returns `true` when RTC wakealarm expired after `sleep_to_poweroff_mins` on battery,
/// indicating the caller should immediately run `execute_safe_menu_poweroff` without waking the panel.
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
) -> bool {
    if let Some(sess) = suspended_session {
        persist_sram_for_suspended(sess);
    }
    hwctrl::reset_panel_refresh();
    hwctrl::set_backlight_off();
    hwctrl::apply_perf_profile_for_context(
        state.user_prefs.perf_profile,
        None,
        hwctrl::PerfContext::Sleep,
    );
    audio.pause_and_release();

    if !allow_deep_sleep {
        eprintln!(
            "FluxUI sleep: charging/USB power detected, using soft sleep to keep ADB connected"
        );
        led.set_soft_sleep_indicator();
        state.sleeping = true;
        return false;
    }

    led.brightness(0);
    std::thread::sleep(std::time::Duration::from_millis(250));
    let _ = sdl.poll_actions(axis_state);

    let poweroff_mins = state.user_prefs.sleep_to_poweroff_mins;
    let wake_target = if poweroff_mins > 0 {
        hwctrl::arm_rtc_wakealarm(u64::from(poweroff_mins) * 60)
    } else {
        None
    };

    match hwctrl::enter_s3_mem_sleep() {
        Ok(()) => {
            let expired = wake_target.is_some_and(hwctrl::did_rtc_wakealarm_expire);
            if wake_target.is_some() {
                hwctrl::clear_rtc_wakealarm();
            }
            if expired && !hwctrl::is_external_power_or_charging() {
                eprintln!(
                    "FluxUI sleep: RTC wakealarm expired after {poweroff_mins} min, triggering safe poweroff"
                );
                return true;
            }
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
            led.set_effect_code(state.user_prefs.led_effect.as_u8());
            led.set_user_brightness(state.user_prefs.effective_led_brightness());
            led.set_enabled(state.user_prefs.led_enabled);
            if state.user_prefs.led_enabled {
                let lcol = state.active_led_color().to_string();
                led_state.sync_now(led, &lcol);
            } else {
                led.brightness(0);
            }
            audio.resume();
            sync_theme_bgm(state, audio);
            *dirty_frames = 2;
            false
        }
        Err(err) => {
            if wake_target.is_some() {
                hwctrl::clear_rtc_wakealarm();
            }
            eprintln!("FluxUI sleep: S3 mem sleep unavailable ({err}), falling back to soft sleep");
            led.set_soft_sleep_indicator();
            state.sleeping = true;
            false
        }
    }
}

/// Collect unique non-ASCII characters from the initial visible screen (active tabs,
/// platform names, and game titles around `state.game_idx`) so `Canvas::prewarm_boot_glyphs`
/// faults their font pages during `handoff_present` instead of stalling `first_render -> list`.
fn collect_boot_prewarm_text(state: &AppState) -> String {
    let mut out = String::new();
    let mut seen = std::collections::HashSet::new();
    let mut push_str = |s: &str| {
        for ch in s.chars() {
            if !ch.is_ascii() && seen.insert(ch) {
                out.push(ch);
            }
        }
    };

    for tab in state.visible_tabs() {
        push_str(tab.label());
    }
    if let Some(lib) = state.active_library() {
        push_str(&lib.platform.name);
        push_str(&lib.platform.core);
    }
    for lib in state.filtered_libraries().iter().take(16) {
        push_str(&lib.platform.name);
    }

    let items = state.active_browse_items();
    if !items.is_empty() {
        let len = items.len();
        let center = state.game_idx.min(len - 1);
        let mut indices = Vec::with_capacity(32);
        let start = center.saturating_sub(10);
        let end = (center + 14).min(len);
        for i in start..end {
            indices.push(i);
        }
        for offset in 1..=4usize {
            indices.push((center + len - (offset % len)) % len);
            indices.push((center + offset) % len);
        }
        for idx in indices {
            if let Some(BrowseItem::Game(row)) = items.get(idx) {
                push_str(&row.game.title);
                push_str(&row.platform.name);
                push_str(&row.platform.core);
            }
        }
    }
    drop(push_str);
    // Harvest unique non-ASCII glyphs from adjacent platforms first, then remaining
    // platforms, hard-capped at 128 chars so cold-boot prewarm stays O(1) even with
    // thousands of ROMs while covering the ~1.2s window before `fluxui-font-warm` finishes.
    const MAX_PREWARM_CHARS: usize = 128;
    let libs = state.filtered_libraries();
    let n_libs = libs.len();
    let mut order = Vec::with_capacity(n_libs);
    if n_libs > 0 {
        let cur = state.platform_idx.min(n_libs - 1);
        for d in [0usize, 1, 2] {
            if d == 0 {
                order.push(cur);
            } else {
                let r = (cur + d) % n_libs;
                if !order.contains(&r) {
                    order.push(r);
                }
                let l = (cur + n_libs - (d % n_libs)) % n_libs;
                if !order.contains(&l) {
                    order.push(l);
                }
            }
        }
        for i in 0..n_libs {
            if !order.contains(&i) {
                order.push(i);
            }
        }
    }
    'outer: for idx in order {
        let lib = libs[idx];
        for ch in lib.platform.name.chars() {
            if !ch.is_ascii() && seen.insert(ch) {
                out.push(ch);
                if seen.len() >= MAX_PREWARM_CHARS {
                    break 'outer;
                }
            }
        }
        for game in lib.games.iter().take(16) {
            for ch in game.title.chars() {
                if !ch.is_ascii() && seen.insert(ch) {
                    out.push(ch);
                    if seen.len() >= MAX_PREWARM_CHARS {
                        break 'outer;
                    }
                }
            }
        }
    }
    out
}

const DEFAULT_BOOT_GLYPHS_CACHE_PATH: &str = "/mnt/sdcard/.fluxui/boot_glyphs.txt";
const MAX_BOOT_GLYPHS_CACHE_BYTES: usize = 8 * 1024;

fn boot_glyphs_cache_path() -> PathBuf {
    std::env::var_os("FLUXUI_BOOT_GLYPHS_PATH")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_BOOT_GLYPHS_CACHE_PATH))
}

fn load_boot_prewarm_text_from_path(path: &Path) -> String {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return String::new();
    };
    if raw.len() <= MAX_BOOT_GLYPHS_CACHE_BYTES {
        raw
    } else {
        raw.chars().take(MAX_BOOT_GLYPHS_CACHE_BYTES / 4).collect()
    }
}

fn load_cached_boot_prewarm_text() -> String {
    load_boot_prewarm_text_from_path(&boot_glyphs_cache_path())
}

fn save_boot_prewarm_text_to_path(path: &Path, text: &str) {
    if text.is_empty() {
        return;
    }
    if std::fs::read_to_string(path).is_ok_and(|existing| existing == text) {
        return;
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && std::fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    let tmp = path.with_extension("txt.tmp");
    if std::fs::write(&tmp, text.as_bytes()).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

fn spawn_save_cached_boot_prewarm_text(text: String) {
    if text.is_empty() {
        return;
    }
    let path = boot_glyphs_cache_path();
    let _ = std::thread::Builder::new()
        .name("flux-glyph-cache".to_string())
        .spawn(move || {
            save_boot_prewarm_text_to_path(&path, &text);
        });
}

/// Guard that prevents stale or still-held `A` / `Confirm` inputs from passing through
/// into the main menu right after cold boot (crossfade / boot-anim) or returning from a game.
/// Blocks `InputAction::Confirm` until BOTH the cooldown window has elapsed AND at least
/// one poll has observed `!a_held` since arming.
#[derive(Debug, Default)]
pub(crate) struct ConfirmGuard {
    until: Option<Instant>,
    require_release: bool,
}

impl ConfirmGuard {
    pub(crate) fn arm(&mut self, now: Instant, cooldown_ms: u64) {
        self.until = Some(now + std::time::Duration::from_millis(cooldown_ms));
        self.require_release = true;
    }

    pub(crate) fn update_and_should_block(&mut self, now: Instant, a_held: bool) -> bool {
        if !a_held {
            self.require_release = false;
        }
        let in_cooldown = self.until.is_some_and(|u| now < u);
        if !in_cooldown {
            self.until = None;
        }
        in_cooldown || self.require_release
    }
}

pub(crate) static WEB_RELOAD_SEQ: std::sync::OnceLock<Arc<AtomicU64>> =
    std::sync::OnceLock::new();

struct MenuPerfPending {
    latest: Option<(flux_mod::PerfProfile, hwctrl::PerfContext)>,
    shutdown: bool,
}

/// Dedicated background worker for menu-mode CPU/GPU/DMC performance profile
/// transitions (`MenuDynamic` <-> `MenuAnim` <-> `Menu`).
///
/// Applying `sysfs` OPP/governor knobs synchronously in the main 60 FPS loop
/// can stall rendering for tens of milliseconds (especially on the first
/// keypress right after boot, while dynamic wallpaper is flowing). Coalescing
/// pending requests in a single-slot `Mutex` + `Condvar` keeps the main loop
/// non-blocking while ensuring the latest target profile/context is applied
/// without spawning per-keypress threads.
struct MenuPerfWorker {
    state: Arc<(std::sync::Mutex<MenuPerfPending>, std::sync::Condvar)>,
}

impl MenuPerfWorker {
    fn spawn() -> Self {
        let state = Arc::new((
            std::sync::Mutex::new(MenuPerfPending {
                latest: None,
                shutdown: false,
            }),
            std::sync::Condvar::new(),
        ));
        let worker_state = Arc::clone(&state);
        let _ = std::thread::Builder::new()
            .name("fluxui-perf".to_string())
            .spawn(move || {
                hwctrl::wait_boot_dvfs_complete();
                let (lock, cvar) = &*worker_state;
                let mut guard = match lock.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                loop {
                    if let Some((profile, ctx)) = guard.latest.take() {
                        drop(guard);
                        hwctrl::apply_perf_profile_for_context(profile, None, ctx);
                        guard = match lock.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        continue;
                    }
                    if guard.shutdown {
                        break;
                    }
                    guard = match cvar.wait(guard) {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                }
            });
        Self { state }
    }

    fn request(&self, profile: flux_mod::PerfProfile, ctx: hwctrl::PerfContext) {
        let (lock, cvar) = &*self.state;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.latest = Some((profile, ctx));
        cvar.notify_one();
    }
}

impl Drop for MenuPerfWorker {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.state;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.shutdown = true;
        cvar.notify_one();
    }
}

/// Background ROM page-cache warmer modeled on `linkslot::rom_warm`:
/// after the cursor rests on a game for 500ms, a single low-priority (`nice +10`)
/// thread streams ROM files (`<= 32 MiB`) into the Linux OS page cache in 256 KiB
/// chunks so pressing A launches almost instantaneously. Any cursor move, overlay,
/// sleep, or game launch bumps the atomic `turn` counter so an in-flight read
/// aborts within one 256 KiB chunk without competing for TF-card I/O.
const ROM_WARM_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(500);
const ROM_WARM_CHUNK_BYTES: usize = 256 * 1024;
const ROM_WARM_MAX_BYTES: u64 = 32 * 1024 * 1024;
const ROM_WARM_MAX_SEEN: usize = 256;

struct RomWarmJob {
    path: PathBuf,
    mine: u64,
}

#[derive(Default)]
struct RomWarmShared {
    pending: Option<RomWarmJob>,
    shutdown: bool,
}

struct RomPageCacheWarmer {
    shared: Arc<(Mutex<RomWarmShared>, std::sync::Condvar)>,
    turn: Arc<AtomicU64>,
    focused: Option<PathBuf>,
    focused_since: Instant,
    dispatched_for_focus: bool,
    warmed: std::collections::HashSet<PathBuf>,
}

impl RomPageCacheWarmer {
    fn spawn() -> Self {
        let shared = Arc::new((
            Mutex::new(RomWarmShared::default()),
            std::sync::Condvar::new(),
        ));
        let turn = Arc::new(AtomicU64::new(0));
        let worker_shared = Arc::clone(&shared);
        let worker_turn = Arc::clone(&turn);
        let _ = std::thread::Builder::new()
            .name("fluxui-rom-warm".to_string())
            .spawn(move || {
                #[cfg(target_os = "linux")]
                unsafe {
                    let _ = libc::setpriority(libc::PRIO_PROCESS, 0, 10);
                }
                let mut buf = vec![0u8; ROM_WARM_CHUNK_BYTES];
                loop {
                    let job = {
                        let (lock, cv) = &*worker_shared;
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        while guard.pending.is_none() && !guard.shutdown {
                            guard = match cv.wait(guard) {
                                Ok(g) => g,
                                Err(p) => p.into_inner(),
                            };
                        }
                        if guard.shutdown {
                            return;
                        }
                        guard.pending.take()
                    };
                    if let Some(job) = job {
                        Self::warm_file(&job.path, job.mine, &worker_turn, &mut buf);
                    }
                }
            });
        Self {
            shared,
            turn,
            focused: None,
            focused_since: Instant::now(),
            dispatched_for_focus: false,
            warmed: std::collections::HashSet::new(),
        }
    }

    fn warm_file(path: &Path, mine: u64, turn: &AtomicU64, buf: &mut [u8]) -> bool {
        use std::io::Read;
        if turn.load(Ordering::Relaxed) != mine {
            return false;
        }
        let Ok(meta) = std::fs::metadata(path) else {
            return false;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > ROM_WARM_MAX_BYTES {
            return false;
        }
        let Ok(mut file) = std::fs::File::open(path) else {
            return false;
        };
        while turn.load(Ordering::Relaxed) == mine {
            match file.read(buf) {
                Ok(0) => return true,
                Ok(_) => continue,
                Err(_) => return false,
            }
        }
        false
    }

    fn cancel(&mut self) {
        if self.focused.is_none() && !self.dispatched_for_focus {
            return;
        }
        self.turn.fetch_add(1, Ordering::Relaxed);
        self.focused = None;
        self.dispatched_for_focus = false;
        let (lock, _) = &*self.shared;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.pending = None;
    }

    fn tick(&mut self, selected_rom: Option<&Path>, now: Instant) -> bool {
        let Some(rom_path) = selected_rom else {
            if self.focused.is_some() {
                self.cancel();
            }
            return false;
        };
        if self.focused.as_deref() != Some(rom_path) {
            self.turn.fetch_add(1, Ordering::Relaxed);
            self.focused = Some(rom_path.to_path_buf());
            self.focused_since = now;
            self.dispatched_for_focus = false;
            let (lock, _) = &*self.shared;
            let mut guard = match lock.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.pending = None;
            return false;
        }
        if self.dispatched_for_focus || self.warmed.contains(rom_path) {
            return false;
        }
        if now.saturating_duration_since(self.focused_since) < ROM_WARM_DEBOUNCE {
            return false;
        }
        self.dispatched_for_focus = true;
        if self.warmed.len() >= ROM_WARM_MAX_SEEN {
            self.warmed.clear();
        }
        let owned = rom_path.to_path_buf();
        self.warmed.insert(owned.clone());
        let mine = self.turn.fetch_add(1, Ordering::Relaxed) + 1;
        let (lock, cv) = &*self.shared;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.pending = Some(RomWarmJob { path: owned, mine });
        cv.notify_one();
        true
    }
}

impl Drop for RomPageCacheWarmer {
    fn drop(&mut self) {
        self.turn.fetch_add(1, Ordering::Relaxed);
        let (lock, cv) = &*self.shared;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.pending = None;
        guard.shutdown = true;
        cv.notify_all();
    }
}

fn spawn_boot_audio_load(
    state: &AppState,
) -> std::sync::mpsc::Receiver<(usize, String, BootAudioAssets)> {
    let init_theme_idx = state.theme_idx;
    let init_plat_id = state
        .active_library()
        .map(|l| l.platform.id.clone())
        .unwrap_or_default();
    let theme = state.themes.get(init_theme_idx);
    let theme_sfx_dir = theme.and_then(|t| t.resolve_sfx_dir());
    let mod_root = theme.and_then(|t| t.root_dir.clone());
    let scheme_bgm = theme.and_then(|t| t.scheme.bgm_file.clone());
    let want_bgm =
        state.user_prefs.bgm_enabled && state.user_prefs.effective_bgm_volume() > 0;
    let pkg_dir = std::env::var("FLUXOS_PACKAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    let fallback_bgm_paths = vec![
        pkg_dir.join("assets").join("bgm.wav"),
        PathBuf::from("assets/bgm.wav"),
    ];
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("fluxui-boot-audio".to_string())
        .spawn(move || {
            let assets = flux_audio::load_boot_audio_assets(
                flux_audio::default_sounds_dir(),
                theme_sfx_dir,
                flux_audio::default_bgm_dir(),
                mod_root,
                init_plat_id.clone(),
                scheme_bgm,
                fallback_bgm_paths,
                want_bgm,
                BGM_SYSTEM_FOLLOW_GAIN,
            );
            let _ = tx.send((init_theme_idx, init_plat_id, assets));
        });
    rx
}

fn queue_async_theme_bgm(
    state: &AppState,
    audio: &mut AudioEngine,
    boot_audio_rx: &mut Option<std::sync::mpsc::Receiver<(usize, String, BootAudioAssets)>>,
    audio_enabled: bool,
    platform_only: bool,
    force_respawn: bool,
) {
    audio.set_bgm_volume(BGM_SYSTEM_FOLLOW_GAIN);
    if !audio_enabled {
        return;
    }
    let want_bgm =
        state.user_prefs.bgm_enabled && state.user_prefs.effective_bgm_volume() > 0;
    if !want_bgm {
        audio.stop_bgm();
        if platform_only && !force_respawn {
            return;
        }
    }
    if force_respawn || boot_audio_rx.is_none() {
        *boot_audio_rx = Some(spawn_boot_audio_load(state));
    }
}
pub fn run_ui(
    base_platforms_path: PathBuf,
    games_dir: PathBuf,
    audio_enabled: bool,
) -> Result<(), String> {
    let mut boot_timing = boot_fx::BootTiming::start_run_ui();
    boot_fx::trace_display_state("run_ui_start", "");
    let boot_handoff = boot_fx::capture_linux_fb0();
    boot_timing.mark_fb0();
    let fb0_summary = match boot_handoff.as_deref() {
        Some(px) => format!("fb0=Some({})", boot_fx::summarize_argb_frame(px, SCREEN_W, SCREEN_H)),
        None => "fb0=None".to_string(),
    };
    boot_fx::trace_display_state("after_fb0_capture", &fb0_summary);
    let skip_handoff_present = crate::sdl2::should_skip_handoff_present(
        std::env::var("FLUXUI_SKIP_HANDOFF_PRESENT").ok().as_deref(),
    );
    let defer_canvas_to_handoff = boot_handoff.is_some() && !skip_handoff_present;
    let mut canvas_handle: Option<std::thread::JoinHandle<Canvas>> = None;
    let mut state_handle: Option<
        std::thread::JoinHandle<Result<(AppState, state::AppStateBootTiming), String>>,
    > = None;
    let state_platforms_path = base_platforms_path.clone();
    let state_games_dir = games_dir.clone();

    let mut sdl_slot = Some(SdlVideo::open_with_post_dlopen_hook_and_handoff(
        "FluxOS",
        SCREEN_W as i32,
        SCREEN_H as i32,
        boot_handoff.as_deref(),
        || {
            if !defer_canvas_to_handoff {
                canvas_handle = Some(std::thread::spawn(|| {
                    let boot_text = load_cached_boot_prewarm_text();
                    Canvas::new_with_boot_text(&boot_text)
                }));
            }
            // Spawn catalog/clock/ROM loading right after `dlopen` (avoiding single-queue TF-card
            // I/O contention with `libSDL2`/`libmali` loading) so it overlaps `sdl_init` + `win_ctx`
            // + `handoff_present` without blocking `pre_ui` on the main thread.
            let p_path = state_platforms_path.clone();
            let g_dir = state_games_dir.clone();
            state_handle = Some(std::thread::spawn(move || {
                let startup_prefs_path = std::env::var("FLUXUI_PREFS_PATH")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| {
                        g_dir
                            .parent()
                            .map(|p| p.join(".fluxui/user.toml"))
                            .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/.fluxui/user.toml"))
                    });
                flux_web::ops::syshealth::init_clock_on_startup(&startup_prefs_path);
                let pkg_dir = std::env::var("FLUXOS_PACKAGE_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|_| PathBuf::from("."));
                let mut overlay_dirs = vec![default_platforms_overlay_dir()];
                overlay_dirs.extend(default_mods_roots(&pkg_dir));
                let catalog = PlatformCatalog::load_with_overlays(&p_path, &overlay_dirs)
                    .map_err(|err| format!("{err}"))?;
                Ok(AppState::new_for_boot(catalog, g_dir))
            }));
        },
    )?);
    if defer_canvas_to_handoff {
        // Overlap the cached first-screen glyph prewarm (~4.5MB font pages) with the KMSDRM
        // `handoff_present` window without blocking the main thread on `state_handle`.
        canvas_handle = Some(std::thread::spawn(|| {
            let boot_text = load_cached_boot_prewarm_text();
            Canvas::new_with_boot_text(&boot_text)
        }));
    }
    let handoff_present_ms = sdl_slot.as_ref().unwrap().open_timing().handoff_present_ms;
    // Do NOT clear /dev/fb0 yet: SDL2 KMSDRM's first swap queues a page-flip that latches
    // on the next vblank (~16.6 ms later), so zeroing /dev/fb0 here flashes 1 black frame
    // while VOP2 is still scanning out fb0. Clear /dev/fb0 only after the boot crossfade
    // (or first present) has settled on KMSDRM scanout below.
    boot_timing.mark_sdl();
    // Pre-upload the bootlogo `from` texture into `tex_ids[0]` right after SDL/GLES opens,
    // overlapping Mali-G52's ~90ms `glTexImage2D` upload with background canvas/state init
    // so `present_boot_crossfade` only needs to upload the first rendered UI frame (`to`).
    let (boot_handoff_preuploaded, preupload_ms) = if skip_handoff_present {
        if let Some(from_px) = boot_handoff.as_deref() {
            match sdl_slot.as_ref().unwrap().preupload_boot_handoff(from_px) {
                Ok(ms) => {
                    boot_fx::trace_display_state(
                        "after_preupload_handoff",
                        &format!("preupload_ms={ms} ok=true"),
                    );
                    (true, ms)
                }
                Err(err) => {
                    boot_fx::trace_display_state(
                        "after_preupload_handoff",
                        &format!("preupload_ms=0 ok=false err={err}"),
                    );
                    (false, 0)
                }
            }
        } else {
            (false, 0)
        }
    } else {
        (false, 0)
    };
    let mut canvas = match canvas_handle {
        Some(h) => h
            .join()
            .map_err(|_| "FluxUI boot canvas thread panicked".to_string())?,
        None => Canvas::new(),
    };
    boot_timing.mark_canvas();
    let led = LedClient::from_env();
    let (mut state, state_boot_timing) = match state_handle {
        Some(h) => h
            .join()
            .map_err(|_| "FluxUI boot state thread panicked".to_string())??,
        None => {
            let pkg_dir = std::env::var("FLUXOS_PACKAGE_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|_| PathBuf::from("."));
            let mut overlay_dirs = vec![default_platforms_overlay_dir()];
            overlay_dirs.extend(default_mods_roots(&pkg_dir));
            let catalog = PlatformCatalog::load_with_overlays(&base_platforms_path, &overlay_dirs)
                .map_err(|err| format!("{err}"))?;
            AppState::new_for_boot(catalog, games_dir.clone())
        }
    };
    boot_timing.mark_state();
    state.apply_theme_assets(&mut canvas);
    boot_timing.mark_assets();
    let mut audio_slot: Option<AudioEngine> = None;
    boot_timing.mark_audio();
    let mut led_throttler = LedAudioThrottler::default_25hz();
    let mut sys = SystemStatus::new();
    let sys_poller = sysinfo::SystemStatusPoller::spawn();
    let mut last_audio_poll = Instant::now();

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

    hwctrl::apply_backlight_pct(state.user_prefs.effective_brightness_pct());
    led.set_effect_code(state.user_prefs.led_effect.as_u8());
    led.set_user_brightness(state.user_prefs.effective_led_brightness());
    led.set_enabled(state.user_prefs.led_enabled);
    let mut led_state = LedPulseState::new(&led, state.active_led_color());
    sdl_slot
        .as_mut()
        .unwrap()
        .set_dpad_debounce(state.user_prefs.dpad_debounce);
    sdl_slot
        .as_mut()
        .unwrap()
        .set_trigger_digital(state.user_prefs.trigger_digital);
    sdl_slot
        .as_mut()
        .unwrap()
        .set_stick_calibration(crate::sdl2::StickCalibration {
            deadzone_pct: state.user_prefs.stick_deadzone_pct,
            center_lx: state.user_prefs.stick_cal_lx,
            center_ly: state.user_prefs.stick_cal_ly,
            center_rx: state.user_prefs.stick_cal_rx,
            center_ry: state.user_prefs.stick_cal_ry,
        });
    sdl_slot
        .as_mut()
        .unwrap()
        .set_hotkey_modifiers(&state.user_prefs.hotkeys.modifiers);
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
    let mut emmc_hook_probe_rx: Option<std::sync::mpsc::Receiver<EmmcHookStatus>> = None;
    let mut menu_open_latency_t0: Option<Instant> = None;
    let mut menu_open_wait_ms: f32 = 0.0;
    let mut menu_open_boost_ms: f32 = 0.0;
    let mut menu_open_render_ms: f32 = 0.0;

    // Fast-Resume boot check (no prompt, no delay; automatic crash-loop fuse via fast_resume.attempting).
    let fr_dir = default_fast_resume_dir();
    let mut did_fast_resume = false;
    match check_startup_fast_resume(&fr_dir, state.user_prefs.fast_resume) {
        FastResumeStartup::TrippedFuse => {
            eprintln!("FluxUI fast-resume: attempting marker detected; fuse tripped and cleared");
            state.set_toast("检测到上次恢复异常，已自动回到主界面".to_string());
        }
        FastResumeStartup::Resume(entry) => {
            did_fast_resume = true;
            boot_fx::mark_boot_first_frame(boot_fx::read_linux_uptime_ms());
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
                state.finish_deferred_boot_init();
                let audio = audio_slot.get_or_insert_with(|| {
                    let mut a = AudioEngine::open_best_effort(audio_enabled);
                    sync_theme_bgm(&state, &mut a);
                    a
                });
                let shutdown_requested = launch_game_now_opts(
                    &plat,
                    &game,
                    &mut state,
                    &mut sdl_slot,
                    &mut canvas,
                    audio,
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
                    true,
                )
                .unwrap_or(false);
                clear_fast_resume(&fr_dir);
                if shutdown_requested {
                    return Ok(());
                }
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

    // First-boot prompt for optional eMMC stock ROMs hook (never writes silently).
    if !did_fast_resume && emmc_hook_pending_first_boot() {
        let status = probe_emmc_hook_status();
        state.emmc_hook_status = status;
        if status == EmmcHookStatus::NotInstalled {
            state.emmc_hook_modal = Some(EmmcHookModalState::first_boot(status));
        }
    } else {
        spawn_emmc_hook_probe(&mut emmc_hook_probe_rx);
    }

    boot_timing.mark_sys_web();
    let mut from_boot_anim = false;
    if !did_fast_resume {
        // Pre-render the first UI frame before playing any custom BIOS boot animation so the
        // boot-anim -> UI crossfade starts on the very next vblank after the final animation
        // frame (0ms white-screen hold, while any remaining boot-anim audio finishes naturally
        // and hands off to BGM fade-in via `pcm_clip_auto_release`).
        let cpu_pre = hwctrl::read_cpu_freq_info();
        let mut fr_breakdown = boot_fx::FirstRenderBreakdown::default();
        render_frame_with_net_timed(
            &mut canvas,
            &mut state,
            &sys,
            Some(&net_mgr.snapshot),
            &mut fr_breakdown,
        );
        let cpu_post = hwctrl::read_cpu_freq_info();
        boot_timing.mark_first_render();
        boot_fx::trace_display_state(
            "after_first_render",
            &format!(
                "ui={}",
                boot_fx::summarize_argb_frame(&canvas.pixels, SCREEN_W, SCREEN_H)
            ),
        );
        let custom_boot_last = boot_fx::play_custom_boot_animation(
            sdl_slot.as_mut().unwrap(),
            &state.games_dir,
            &mut axis_state,
            &mut audio_slot,
            audio_enabled,
        );
        from_boot_anim = custom_boot_last.is_some();
        // Clear any stale inputs queued during early boot or custom boot animation
        // before the UI crossfades in; inputs pressed once the UI appears are preserved.
        sdl_slot.as_mut().unwrap().drain_inputs(&mut axis_state, 0);
        let crossfade_ms = if from_boot_anim {
            boot_fx::boot_anim_crossfade_duration_ms(state.effective_anim_speed())
        } else {
            boot_fx::boot_crossfade_duration_ms(state.effective_anim_speed())
        };
        if crossfade_ms > 0 {
            boot_fx::play_boot_handoff_crossfade(
                sdl_slot.as_mut().unwrap(),
                &mut canvas,
                custom_boot_last.as_deref().or(boot_handoff.as_deref()),
                state.effective_anim_speed(),
                from_boot_anim,
                boot_handoff_preuploaded && !from_boot_anim,
                |now| state.dynamic_bg_uniforms(now),
            );
            boot_timing.mark_crossfade();
        } else {
            sdl_slot
                .as_mut()
                .unwrap()
                .present_with_dynamic_bg(&canvas.pixels, state.dynamic_bg_uniforms(Instant::now()))?;
            boot_timing.mark_first_present();
        }
        boot_fx::trace_display_state(
            "after_crossfade_or_present",
            &format!("crossfade_ms={crossfade_ms} from_boot_anim={from_boot_anim}"),
        );
        boot_timing.emit_once();
        boot_fx::emit_boot_timing_detail(
            sdl_slot.as_ref().unwrap().open_timing(),
            handoff_present_ms,
            preupload_ms,
            &state_boot_timing,
            &fr_breakdown,
            &cpu_pre,
            &cpu_post,
        );
        dirty_frames = 1;
    }
    drop(boot_handoff);
    // Clear /dev/fb0 off the main UI thread now that KMSDRM has scanned out multiple vblanks,
    // preventing both the 1-frame fb0 black flash during takeover and any post-crossfade stall.
    let _ = std::thread::Builder::new()
        .name("fluxui-clear-fb0".to_string())
        .spawn(|| {
            clear_linux_fb0();
            boot_fx::trace_display_state("after_clear_fb0", "");
        });
    // Run non-first-frame AppState scans (core_mods, cloud_config, RK817 volume,
    // wallpaper list, media dirs) on a background thread so the UI loop starts
    // animating dynamic backgrounds and accepting input immediately after crossfade.
    let mut deferred_boot_rx = state.spawn_deferred_boot_init();
    // Start audio with zero disk I/O so the main loop begins accepting button presses and
    // animating dynamic wallpapers immediately; custom SFX and BGM decoding run off-thread.
    let mut audio = audio_slot.unwrap_or_else(|| AudioEngine::open_fast_boot(audio_enabled));
    let mut boot_audio_rx: Option<
        std::sync::mpsc::Receiver<(usize, String, BootAudioAssets)>,
    > = if audio_enabled {
        Some(spawn_boot_audio_load(&state))
    } else {
        None
    };
    let web_cfg = WebConfig::default();
    let mut _web_handle: Option<WebServerHandle> = None;
    let mut web_port: Option<u16> = None;
    let mut boot_web_rx: Option<
        std::sync::mpsc::Receiver<(Arc<NetServicesManager>, Option<WebServerHandle>)>,
    > = if web_cfg.enabled {
        let pkg_dir = std::env::var("FLUXOS_PACKAGE_DIR")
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
        let play_stats_path = state
            .play_stats_path
            .clone()
            .unwrap_or_else(flux_core::default_play_stats_path);
        let reload_seq_bg = Arc::clone(&reload_seq);
        let base_platforms_bg = base_platforms_path.clone();
        let web_suspended_bg = Arc::clone(&web_suspended);
        let web_active_platform_bg = Arc::clone(&web_active_platform);
        let debug_screenshot_bg = debug_screenshot.clone();
        let debug_input_tx_bg = debug_input_tx.clone();
        let netplay_bg = state.netplay.clone();
        let web_cfg_port = web_cfg.port;
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("fluxui-boot-web".to_string())
            .spawn(move || {
                let net_services = Arc::new(NetServicesManager::new(
                    PathBuf::from("/mnt/sdcard"),
                    config_dir,
                ));
                let ctx = WebServerContext {
                    version: env!("CARGO_PKG_VERSION").to_string(),
                    reload_seq: reload_seq_bg,
                    user_prefs_path: prefs_path,
                    play_stats_path,
                    wallpapers_dir: default_wallpapers_dir(),
                    fonts_dir: default_fonts_dir(),
                    platforms_overlay_dir: default_platforms_overlay_dir(),
                    base_platforms_path: base_platforms_bg,
                    themes_root: pkg_dir.join("themes"),
                    mods_roots: default_mods_roots(&pkg_dir),
                    games_dir,
                    cloud_config_path: flux_cloud::default_cloud_config_path(),
                    saves_dir: ingame::saves_root_dir(),
                    bezels_dir: ingame::default_bezels_dir(),
                    cheats_dir: flux_libretro::default_cheats_dir(),
                    suspended_game: web_suspended_bg,
                    active_platform: web_active_platform_bg,
                    debug_screenshot: debug_screenshot_bg,
                    debug_input_tx: debug_input_tx_bg,
                    net_services: Some(Arc::clone(&net_services)),
                    netplay: netplay_bg,
                };
                let handle = spawn_server(ctx, web_cfg_port);
                let _ = tx.send((net_services, handle));
            });
        Some(rx)
    } else {
        None
    };
    state.web_listen_addr = resolve_web_listen_addr(web_port, &sys, &net_mgr.snapshot);
    let _ = WEB_RELOAD_SEQ.set(Arc::clone(&reload_seq));
    spawn_save_cached_boot_prewarm_text(collect_boot_prewarm_text(&state));
    canvas.spawn_background_font_preread();
    state.spawn_resume_state_scan();
    // Arm ConfirmGuard only when returning from fast-resume, skipping a custom boot animation,
    // or if A is physically held at handoff — never block fresh A presses on a normal cold boot.
    let mut confirm_guard = ConfirmGuard::default();
    if did_fast_resume {
        confirm_guard.arm(Instant::now(), 500);
    } else if from_boot_anim {
        confirm_guard.arm(Instant::now(), 350);
    } else if sdl_slot.as_ref().unwrap().is_a_held() {
        confirm_guard.arm(Instant::now(), 250);
    }

    let mut last_tick = Instant::now();
    let menu_perf_worker = MenuPerfWorker::spawn();
    let mut rom_warmer = RomPageCacheWarmer::spawn();
    let mut menu_perf_ctx: Option<hwctrl::PerfContext> = None;
    let mut menu_anim_hold_until: Option<Instant> = None;
    let mut was_led_preview_locked = false;
    let mut post_exit_diag: Option<(Instant, bool)> = None;
    let mut fast_swap_streak: u8 = 0;
    let mut sleep_entered_at: Option<Instant> = None;
    let mut low_battery_guard = LowBatteryGuard::new();
    let ui_loop_started_at = Instant::now();
    loop {
        if state.sleeping {
            rom_warmer.cancel();
            state.pause_cover_disk_writes();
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
                let ext_now = hwctrl::is_external_power_or_charging();
                let poweroff_mins = state.user_prefs.sleep_to_poweroff_mins;
                if poweroff_mins > 0
                    && !ext_now
                    && sleep_entered_at.is_some_and(|t| {
                        t.elapsed() >= std::time::Duration::from_secs(u64::from(poweroff_mins) * 60)
                    })
                {
                    execute_safe_menu_poweroff(
                        &mut state,
                        &mut suspended_session,
                        &mut audio,
                        &mut sdl_slot,
                        "soft_sleep_timeout",
                    );
                    return Ok(());
                }
                should_wake_on_power_unplug(&mut sleep_was_on_external_power, ext_now)
            } else {
                false
            };
            if wake_actions.contains(&InputAction::Quit) {
                state.remember_nav_state();
                if let Some(old) = suspended_session.take() {
                    persist_sram_for_suspended(&old);
                    drop(old);
                    state.suspended_game = None;
                }
                audio.pause_and_release();
                hwctrl::reset_panel_refresh();
                drop(sdl_slot.take());
                return Ok(());
            }
            if !wake_actions.is_empty() || unplugged_wake {
                if unplugged_wake {
                    eprintln!(
                        "FluxUI sleep: external power unplugged during soft sleep, waking screen"
                    );
                }
                state.sleeping = false;
                sleep_entered_at = None;
                sleep_was_on_external_power = false;
                state.last_activity = Instant::now();
                hwctrl::apply_backlight_pct(state.user_prefs.effective_brightness_pct());
                hwctrl::apply_perf_profile_for_context(state.user_prefs.perf_profile, None, hwctrl::PerfContext::Menu);
                led.set_effect_code(state.user_prefs.led_effect.as_u8());
                led.set_user_brightness(state.user_prefs.effective_led_brightness());
                led.set_enabled(state.user_prefs.led_enabled);
                if state.user_prefs.led_enabled {
                    let lcol = state.active_led_color().to_string();
                    led_state.sync_now(&led, &lcol);
                } else {
                    led.brightness(0);
                }
                audio.resume();
                queue_async_theme_bgm(
                    &state,
                    &mut audio,
                    &mut boot_audio_rx,
                    audio_enabled,
                    false,
                    true,
                );
                menu_perf_ctx = None;
                menu_anim_hold_until = None;
                dirty_frames = 2;
            } else {
                sdl_slot.as_ref().unwrap().delay(50);
            }
            last_tick = Instant::now();
            continue;
        }

        let loop_t0 = Instant::now();
        let mut stall_audio_ms = 0.0f32;
        let mut stall_prefs_ms = 0.0f32;
        let mut stall_perf_ms = 0.0f32;
        let mut stall_render_ms = 0.0f32;
        let mut stall_render_breakdown = boot_fx::FirstRenderBreakdown::default();
        let mut stall_swap_ms = 0.0f32;

        if let Some(ref rx) = deferred_boot_rx {
            match rx.try_recv() {
                Ok(res) => {
                    state.apply_deferred_boot_init(res);
                    deferred_boot_rx = None;
                    dirty_frames = dirty_frames.max(1);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    deferred_boot_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(ref rx) = boot_audio_rx {
            match rx.try_recv() {
                Ok((init_theme_idx, init_plat_id, assets)) => {
                    boot_audio_rx = None;
                    let cur_plat_id = state
                        .active_library()
                        .map(|l| l.platform.id.as_str())
                        .unwrap_or("");
                    let still_initial_target =
                        state.theme_idx == init_theme_idx && cur_plat_id == init_plat_id;
                    let want_bgm = state.user_prefs.bgm_enabled
                        && state.user_prefs.effective_bgm_volume() > 0;
                    audio.apply_async_audio_assets(
                        assets,
                        still_initial_target && want_bgm,
                        still_initial_target,
                    );
                    if !still_initial_target && audio_enabled {
                        // Reload updated theme/platform BGM & SFX off-thread instead of calling
                        // synchronous `sync_theme_bgm` on the main render thread.
                        boot_audio_rx = Some(spawn_boot_audio_load(&state));
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    boot_audio_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        if let Some(ref rx) = boot_web_rx {
            match rx.try_recv() {
                Ok((net_services, handle)) => {
                    boot_web_rx = None;
                    state.net_services = Some(net_services);
                    web_port = handle.as_ref().map(|h| h.port);
                    _web_handle = handle;
                    state.web_listen_addr =
                        resolve_web_listen_addr(web_port, &sys, &net_mgr.snapshot);
                    dirty_frames = dirty_frames.max(1);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    boot_web_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        if net_mgr.poll() {
            let wifi_total = 3 + net_mgr.snapshot.wifi_networks.len();
            if state.wifi_idx >= wifi_total {
                state.wifi_idx = wifi_total.saturating_sub(1);
            }
            let saved_total = net_mgr.snapshot.saved_networks.len();
            if state.wifi_saved_idx >= saved_total {
                state.wifi_saved_idx = saved_total.saturating_sub(1);
            }
            sys_poller.trigger();
            dirty_frames = dirty_frames.max(2);
        }

        let cur_seq = reload_seq.load(Ordering::Acquire);
        if cur_seq != last_reload_seq {
            last_reload_seq = cur_seq;
            state.apply_hot_reload(&base_platforms_path, &mut canvas);
            hwctrl::apply_backlight_pct(state.user_prefs.effective_brightness_pct());
            menu_perf_ctx = None;
            menu_anim_hold_until = None;
            queue_async_theme_bgm(
                &state,
                &mut audio,
                &mut boot_audio_rx,
                audio_enabled,
                false,
                true,
            );
            led.set_effect_code(state.user_prefs.led_effect.as_u8());
            led.set_user_brightness(state.user_prefs.effective_led_brightness());
            led.set_enabled(state.user_prefs.led_enabled);
            sdl_slot
                .as_mut()
                .unwrap()
                .set_dpad_debounce(state.user_prefs.dpad_debounce);
            sdl_slot
                .as_mut()
                .unwrap()
                .set_trigger_digital(state.user_prefs.trigger_digital);
            sdl_slot
                .as_mut()
                .unwrap()
                .set_stick_calibration(crate::sdl2::StickCalibration {
                    deadzone_pct: state.user_prefs.stick_deadzone_pct,
                    center_lx: state.user_prefs.stick_cal_lx,
                    center_ly: state.user_prefs.stick_cal_ly,
                    center_rx: state.user_prefs.stick_cal_rx,
                    center_ry: state.user_prefs.stick_cal_ry,
                });
            sdl_slot
                .as_mut()
                .unwrap()
                .set_hotkey_modifiers(&state.user_prefs.hotkeys.modifiers);
            sdl_slot
                .as_mut()
                .unwrap()
                .set_display_color(state.display_color_uniforms(None));
            let lcol = state.active_led_color().to_string();
            led_state.sync_now(&led, &lcol);
            dirty_frames = dirty_frames.max(2);
        }
        if let Ok(mut guard) = web_suspended.lock() {
            *guard = state.suspended_game.as_ref().map(|g| g.game_title.clone());
        }
        let led_preview_locked = flux_led::is_preview_locked();
        if was_led_preview_locked && !led_preview_locked {
            led.set_effect_code(state.user_prefs.led_effect.as_u8());
            led.set_user_brightness(state.user_prefs.effective_led_brightness());
            led.set_enabled(state.user_prefs.led_enabled);
            if state.user_prefs.led_enabled {
                let lcol = state.active_led_color().to_string();
                led_state.sync_now(&led, &lcol);
            }
        }
        was_led_preview_locked = led_preview_locked;
        led_state.tick(&led);
        let audio_t0 = Instant::now();
        audio.tick_idle();
        stall_audio_ms = audio_t0.elapsed().as_secs_f32() * 1000.0;
        if state.user_prefs.led_enabled {
            match state.user_prefs.led_bgm_mode {
                flux_mod::LedBgmMode::Off => {}
                flux_mod::LedBgmMode::SinglePulse => {
                    if let Some(spec) = audio.latest_spectrum() {
                        if led_throttler.should_send(Instant::now()) {
                            let lcol = state.active_led_color();
                            led.audio_brightness(spec.level, lcol);
                        }
                    }
                }
                flux_mod::LedBgmMode::NeonSpectrum => {
                    if let Some(spec) = audio.latest_spectrum() {
                        if led_throttler.should_send(Instant::now()) {
                            led.audio(spec.level, spec.bass, spec.mid, spec.treble);
                        }
                    }
                }
            }
        }

        if let Some((_, until)) = &state.status_msg {
            if Instant::now() >= *until {
                state.status_msg = None;
                dirty_frames = dirty_frames.max(2);
            }
        }

        let osd_now = Instant::now();
        let osd_speed = state.effective_anim_speed();
        let mut osd_animating = false;
        let prev_vol_vis = state.volume_osd_anim.is_visible();
        let vol_res = state.volume_osd_anim.tick(osd_now, 0.016, osd_speed);
        if let Some((_, _, _, mv)) = vol_res {
            if mv {
                osd_animating = true;
            }
        } else if prev_vol_vis || state.volume_osd.is_some() {
            state.volume_osd = None;
            dirty_frames = dirty_frames.max(2);
        }
        let prev_bri_vis = state.brightness_osd_anim.is_visible();
        let bri_res = state.brightness_osd_anim.tick(osd_now, 0.016, osd_speed);
        if let Some((_, _, _, mv)) = bri_res {
            if mv {
                osd_animating = true;
            }
        } else if prev_bri_vis || state.brightness_osd.is_some() {
            state.brightness_osd = None;
            dirty_frames = dirty_frames.max(2);
        }

        if let Some((_, until)) = &state.jump_osd {
            if Instant::now() >= *until {
                state.jump_osd = None;
                dirty_frames = dirty_frames.max(2);
            }
        }

        if poll_emmc_hook_probe(&mut emmc_hook_probe_rx, &mut state) {
            dirty_frames = dirty_frames.max(2);
        }

        if state.poll_async_covers() {
            dirty_frames = dirty_frames.max(1);
        }

        if last_audio_poll.elapsed() >= std::time::Duration::from_millis(500) {
            last_audio_poll = Instant::now();
            if let Some(msg) = state.poll_audio_output_switch() {
                state.set_toast(msg);
                dirty_frames = dirty_frames.max(2);
            }
        }

        if sys_poller.apply_pending(&mut sys) {
            dirty_frames = dirty_frames.max(2);
            match low_battery_guard.update(sys.battery_pct, sys.charging) {
                LowBatteryAction::None => {}
                LowBatteryAction::Warn(pct) => {
                    state.set_toast(format!("电量低 ({pct}%)，请及时充电"));
                    led.brightness(state.user_prefs.effective_led_brightness().max(2));
                    led.mode("red");
                }
                LowBatteryAction::CriticalPoweroff(pct) => {
                    state.set_toast(format!("电量极低 ({pct}%)，正在安全关机..."));
                    execute_safe_menu_poweroff(
                        &mut state,
                        &mut suspended_session,
                        &mut audio,
                        &mut sdl_slot,
                        "low_battery_menu",
                    );
                    return Ok(());
                }
            }
        }
        let next_web_addr = resolve_web_listen_addr(web_port, &sys, &net_mgr.snapshot);
        if state.web_listen_addr != next_web_addr {
            state.web_listen_addr = next_web_addr;
            dirty_frames = dirty_frames.max(2);
        }

        if state
            .game_detail
            .as_mut()
            .is_some_and(|d| d.poll_video_frame())
        {
            dirty_frames = dirty_frames.max(1);
        }

        let now_tick = Instant::now();
        let dt_secs = now_tick.duration_since(last_tick).as_secs_f32();
        last_tick = now_tick;

        let target_row = visible_selected_row(&state) as f32;
        let linear_step = match state.effective_anim_speed() {
            AnimationSpeed::Off => 100.0,
            AnimationSpeed::Fast => 0.22,
            AnimationSpeed::Full => 0.14,
        };
        let mut animating = osd_animating;
        let mut interactive_animating = osd_animating;

        // Auto-trigger unified popup animation whenever any of the 12 main UI overlays opens
        // or switches sub-page inside `sys_menu` / `network_page`.
        let next_overlay_key: u16 = if state.power_menu.open {
            12
        } else if state.screenshot_gallery.is_some() {
            16
        } else if state.game_switcher.is_some() {
            15
        } else if state.bios_alert_modal.is_some() {
            13
        } else if state.trigger_test_modal.is_some() {
            14
        } else if state.emmc_hook_modal.is_some() {
            11
        } else if state.cloud_sync_overlay.is_some() {
            10
        } else if state.guide_reader.is_some() {
            9
        } else if state.game_detail.is_some() {
            8
        } else if state.start_modal.is_some() {
            7
        } else if state.disc_select.is_some() {
            6
        } else if state.search_modal.is_some() {
            5
        } else if state.info_modal.is_some() {
            4
        } else if state.network_page != NetworkPage::None {
            let sub = match state.network_page {
                NetworkPage::Wifi => 1,
                NetworkPage::WifiSaved => 2,
                NetworkPage::WifiOsk => 3,
                NetworkPage::None => 0,
            };
            0x0300 | sub
        } else if state.sys_menu.open {
            let sub = match state.sys_menu.sub_page {
                Some(sp) => 0x0080 | (sp as u16 + 1),
                None => state
                    .sys_menu
                    .active_category
                    .map(|c| c as u16 + 1)
                    .unwrap_or(0),
            };
            0x0200 | sub
        } else if state.show_grid {
            1
        } else {
            0
        };
        let prev_overlay_key = state.active_overlay_key;
        if next_overlay_key != prev_overlay_key {
            state.active_overlay_key = next_overlay_key;
            let same_overlay_family = prev_overlay_key != 0
                && next_overlay_key != 0
                && (prev_overlay_key & 0xFF00) != 0
                && (prev_overlay_key & 0xFF00) == (next_overlay_key & 0xFF00);
            if next_overlay_key != 0 && !same_overlay_family {
                // Power menu slides down from the top; other modals slide up smoothly.
                state.closing_overlay_key = 0;
                state
                    .popup_anim
                    .set_slide_px(if next_overlay_key == 12 { -28 } else { 28 });
                state.popup_anim.trigger(now_tick);
            } else if next_overlay_key == 0 {
                let exit_key = if prev_overlay_key == 1 || prev_overlay_key == 12 {
                    prev_overlay_key
                } else if (prev_overlay_key & 0xFF00) == 0x0200 {
                    2
                } else {
                    0
                };
                if exit_key != 0 {
                    state.closing_overlay_key = exit_key;
                    state
                        .popup_anim
                        .set_slide_px(if exit_key == 12 { -28 } else { 28 });
                    state.popup_anim.trigger_exit(now_tick);
                } else {
                    state.closing_overlay_key = 0;
                    state.popup_anim.clear();
                }
            }
            dirty_frames = dirty_frames.max(2);
        }
        if state
            .popup_anim
            .is_active(now_tick, state.effective_anim_speed(), false)
        {
            animating = true;
            interactive_animating = true;
        } else if state.closing_overlay_key != 0 {
            state.closing_overlay_key = 0;
            state.popup_anim.clear();
            dirty_frames = dirty_frames.max(2);
        }
        if state.active_overlay_key == 0 && !state.sleeping {
            if state.is_cover_disk_write_paused() {
                state.resume_cover_disk_writes_after(std::time::Duration::from_millis(2000));
            }
            let selected_rom = state.active_selected_row().map(|r| r.game.rom_path);
            rom_warmer.tick(selected_rom.as_deref(), now_tick);
        } else {
            rom_warmer.cancel();
            state.pause_cover_disk_writes();
        }
        let mut cloud_sfx: Option<SfxKind> = None;
        let mut cloud_finished = false;
        if let Some(ov) = state.cloud_sync_overlay.as_mut() {
            if ov.poll() {
                dirty_frames = dirty_frames.max(2);
                match &ov.stage {
                    CloudSyncStage::Done(_) => {
                        cloud_sfx = Some(SfxKind::Confirm);
                        cloud_finished = true;
                    }
                    CloudSyncStage::Error(_) => {
                        cloud_sfx = Some(SfxKind::Back);
                        cloud_finished = true;
                    }
                    CloudSyncStage::Running(_) => {}
                }
            }
            if ov.is_running() {
                animating = true;
            }
        }
        if let Some(prev) = state.trigger_test_modal {
            let live = sdl_slot.as_ref().unwrap().trigger_telemetry();
            if live != prev {
                state.trigger_test_modal = Some(live);
                dirty_frames = dirty_frames.max(2);
            }
            animating = true;
        }
        if cloud_finished {
            net_mgr.send(NetworkCommand::RefreshWifi);
        }
        if let Some(kind) = cloud_sfx {
            trigger_sfx(&state, &mut audio, kind);
        }
        let y_prog = if !state.sys_menu.open
            && !state.power_menu.open
            && state.info_modal.is_none()
            && state.emmc_hook_modal.is_none()
            && state.bios_alert_modal.is_none()
            && !state.show_grid
            && state.search_modal.is_none()
            && state.game_detail.is_none()
            && state.guide_reader.is_none()
            && state.start_modal.is_none()
            && state.cloud_sync_overlay.is_none()
            && state.disc_select.is_none()
            && state.network_page == NetworkPage::None
        {
            sdl_slot.as_ref().unwrap().y_hold_progress()
        } else {
            0.0
        };
        if y_prog == 0.0 && state.y_hold_progress > 0.0 {
            state.y_hold_progress = 0.0;
            dirty_frames = dirty_frames.max(2);
        } else if (y_prog - state.y_hold_progress).abs() > 0.01 {
            state.y_hold_progress = y_prog;
            dirty_frames = dirty_frames.max(1);
        }
        let dy = target_row - state.cursor_y_anim;
        match state.theme().effective_motion().cursor_glide {
            flux_mod::CursorGlideMode::Instant => {
                if dy.abs() > 0.001 {
                    state.cursor_y_anim = target_row;
                    dirty_frames = dirty_frames.max(1);
                } else {
                    state.cursor_y_anim = target_row;
                }
            }
            flux_mod::CursorGlideMode::Spring => {
                let spring_step = (dy.abs() * 0.42).max(linear_step * 0.85);
                if dy.abs() > spring_step {
                    state.cursor_y_anim += dy.signum() * spring_step;
                    animating = true;
                    interactive_animating = true;
                } else if dy.abs() > 0.001 {
                    state.cursor_y_anim = target_row;
                    animating = true;
                    interactive_animating = true;
                } else {
                    state.cursor_y_anim = target_row;
                }
            }
            flux_mod::CursorGlideMode::Smooth => {
                if dy.abs() > linear_step {
                    state.cursor_y_anim += dy.signum() * linear_step;
                    animating = true;
                    interactive_animating = true;
                } else if dy.abs() > 0.001 {
                    state.cursor_y_anim = target_row;
                    animating = true;
                    interactive_animating = true;
                } else {
                    state.cursor_y_anim = target_row;
                }
            }
        }
        if state.cover_fade < 0.99 {
            let fade_step = match state.effective_anim_speed() {
                AnimationSpeed::Off => 1.0,
                AnimationSpeed::Fast => 0.35,
                AnimationSpeed::Full => 0.25,
            };
            state.cover_fade = (state.cover_fade + fade_step).min(1.0);
            animating = true;
            interactive_animating = true;
        }
        if state.carousel_offset != 0.0 {
            if state.tick_carousel_anim(dt_secs) {
                animating = true;
                interactive_animating = true;
            } else {
                dirty_frames = dirty_frames.max(1);
            }
        }
        if state.page_transition.is_some() {
            if state.tick_page_transition(Instant::now()) {
                animating = true;
                interactive_animating = true;
            } else {
                dirty_frames = dirty_frames.max(1);
            }
        }
        if state.has_active_theme_idle_or_enter_anim(Instant::now()) {
            animating = true;
        }
        let dyn_bg_tick = state.tick_dynamic_bg_kind(Instant::now());
        if dyn_bg_tick == state::DynamicBgTick::AnimatedImage {
            dirty_frames = dirty_frames.max(1);
        }
        let shader_only_tick = dyn_bg_tick == state::DynamicBgTick::ShaderOnly;
        if !state.sys_menu.open
            && !state.power_menu.open
            && state.info_modal.is_none()
            && state.emmc_hook_modal.is_none()
            && state.bios_alert_modal.is_none()
            && !state.show_grid
            && state.search_modal.is_none()
            && state.game_detail.is_none()
            && state.guide_reader.is_none()
            && state.start_modal.is_none()
            && state.cloud_sync_overlay.is_none()
            && state.marquee_active
            && state.effective_anim_speed() != AnimationSpeed::Off
            && state.marquee_start.elapsed() >= std::time::Duration::from_millis(1180)
        {
            animating = true;
        }

        let boost_now = Instant::now();
        let prefs_t0 = Instant::now();
        state.flush_nav_prefs_if_due(boost_now, false);
        stall_prefs_ms = prefs_t0.elapsed().as_secs_f32() * 1000.0;
        let boost_t0 = if bench_fps && menu_open_latency_t0.is_some() {
            Some(boost_now)
        } else {
            None
        };
        if interactive_animating {
            menu_anim_hold_until =
                Some(boost_now + std::time::Duration::from_millis(MENU_ANIM_BOOST_HOLD_MS));
        }
        let bg_boot_pending =
            deferred_boot_rx.is_some() || boot_audio_rx.is_some() || boot_web_rx.is_some();
        let boot_elapsed = ui_loop_started_at.elapsed();
        let boot_hold_active = boot_elapsed < std::time::Duration::from_secs(BOOT_PERF_MIN_HOLD_SECS)
            || (bg_boot_pending
                && boot_elapsed < std::time::Duration::from_secs(BOOT_PERF_MAX_HOLD_SECS));
        let hold_active =
            menu_anim_hold_until.is_some_and(|until| boost_now < until) || boot_hold_active;
        if !hold_active {
            menu_anim_hold_until = None;
        }
        let ambient_or_dynamic =
            shader_only_tick || animating || dyn_bg_tick != state::DynamicBgTick::None;
        let target_perf_ctx =
            select_menu_perf_context(interactive_animating, hold_active, ambient_or_dynamic);
        if menu_perf_ctx != Some(target_perf_ctx) {
            let perf_t0 = Instant::now();
            menu_perf_worker.request(state.user_prefs.perf_profile, target_perf_ctx);
            stall_perf_ms = perf_t0.elapsed().as_secs_f32() * 1000.0;
            menu_perf_ctx = Some(target_perf_ctx);
        }
        if let Some(bt0) = boost_t0 {
            menu_open_boost_ms = bt0.elapsed().as_secs_f32() * 1000.0;
        }

        let mut frame_started: Option<Instant> = None;
        if dirty_frames > 0 || animating {
            let frame_t0 = Instant::now();
            if let Some(mt0) = menu_open_latency_t0 {
                menu_open_wait_ms = frame_t0.duration_since(mt0).as_secs_f32() * 1000.0 - menu_open_boost_ms;
            }
            frame_started = Some(frame_t0);
            let t0 = if bench_fps { Some(frame_t0) } else { None };
            render_frame_with_net_timed(
                &mut canvas,
                &mut state,
                &sys,
                Some(&net_mgr.snapshot),
                &mut stall_render_breakdown,
            );
            let t1 = if bench_fps { Some(Instant::now()) } else { None };
            stall_render_ms = frame_t0.elapsed().as_secs_f32() * 1000.0;
            if let (Some(s0), Some(s1)) = (t0, t1) {
                menu_open_render_ms = s1.duration_since(s0).as_secs_f32() * 1000.0;
            }
            let pres_t0 = Instant::now();
            sdl_slot
                .as_mut()
                .unwrap()
                .present_with_dynamic_bg(&canvas.pixels, state.dynamic_bg_uniforms(pres_t0))?;
            stall_swap_ms = pres_t0.elapsed().as_secs_f32() * 1000.0;
            if bench_fps {
                if let Some((ret_t0, ref mut frame_logged)) = post_exit_diag {
                    if !*frame_logged {
                        let pres_ms = pres_t0.elapsed().as_secs_f32() * 1000.0;
                        let render_ms = t0
                            .zip(t1)
                            .map(|(s0, s1)| s1.duration_since(s0).as_secs_f32() * 1000.0)
                            .unwrap_or(0.0);
                        eprintln!(
                            "FluxUI perf: post-exit first frame present=+{:.2}ms (render={render_ms:.2}ms swap={pres_ms:.2}ms)",
                            ret_t0.elapsed().as_secs_f32() * 1000.0
                        );
                        *frame_logged = true;
                    }
                }
            }
            if state.sys_menu.open {
                if let Some(t0) = menu_open_latency_t0.take() {
                    let pres_ms = pres_t0.elapsed().as_secs_f32() * 1000.0;
                    let ms = t0.elapsed().as_secs_f32() * 1000.0;
                    eprintln!(
                        "FluxUI perf: BACK -> sys_menu first frame present={ms:.2}ms (wait={menu_open_wait_ms:.2}ms boost={menu_open_boost_ms:.2}ms render={menu_open_render_ms:.2}ms swap={pres_ms:.2}ms)"
                    );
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
            if let Some(ref slot) = debug_screenshot {
                if let Ok(png) = canvas.encode_png() {
                    if let Ok(mut guard) = slot.lock() {
                        *guard = Some(png);
                    }
                }
            }
            if dirty_frames > 0 {
                dirty_frames -= 1;
            }
        } else if shader_only_tick {
            // Pure GPU dynamic background tick: skip CPU `render_frame` and 3 MB
            // `glTexSubImage2D` upload by recompositing the already-cached VRAM UI texture.
            let frame_t0 = Instant::now();
            frame_started = Some(frame_t0);
            sdl_slot.as_mut().unwrap().present_dynamic_bg_cached(
                &canvas.pixels,
                state.dynamic_bg_uniforms(frame_t0),
            )?;
            stall_swap_ms = frame_t0.elapsed().as_secs_f32() * 1000.0;
            if bench_fps {
                bench_present_us += frame_t0.elapsed().as_micros() as u64;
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
        }

        let poll_t0 = Instant::now();
        let mut actions = sdl_slot.as_mut().unwrap().poll_actions(&mut axis_state);
        let stall_poll_ms = poll_t0.elapsed().as_secs_f32() * 1000.0;
        let queued_actions = actions.len();
        if let Some(ref rx) = debug_input_rx {
            while let Ok(raw) = rx.try_recv() {
                if let Some(act) = parse_debug_input_action(&raw) {
                    actions.push(act);
                }
            }
        }
        if !actions.is_empty() {
            if bench_fps {
                if let Some((ret_t0, _)) = post_exit_diag.take() {
                    eprintln!(
                        "FluxUI perf: post-exit first input at +{:.2}ms actions={actions:?}",
                        ret_t0.elapsed().as_secs_f32() * 1000.0
                    );
                }
            }
            let input_now = Instant::now();
            let prev_idle = state.last_activity.elapsed();
            if prev_idle >= std::time::Duration::from_secs(5) {
                eprintln!(
                    "FluxUI idle: timer reset after {:.1}s by actions={actions:?}",
                    prev_idle.as_secs_f32()
                );
            }
            state.last_activity = input_now;
            menu_anim_hold_until =
                Some(input_now + std::time::Duration::from_millis(MENU_ANIM_BOOST_HOLD_MS));
            if menu_perf_ctx != Some(hwctrl::PerfContext::MenuAnim) {
                menu_perf_worker.request(
                    state.user_prefs.perf_profile,
                    hwctrl::PerfContext::MenuAnim,
                );
                menu_perf_ctx = Some(hwctrl::PerfContext::MenuAnim);
            }
        } else if state.user_prefs.sleep_timeout_secs > 0
            && state.last_activity.elapsed()
                >= std::time::Duration::from_secs(state.user_prefs.sleep_timeout_secs as u64)
        {
            state.flush_nav_prefs_if_due(Instant::now(), true);
            let allow_deep_sleep = !hwctrl::is_external_power_or_charging();
            if enter_menu_sleep(
                &mut state,
                sdl_slot.as_mut().unwrap(),
                &mut audio,
                &led,
                &mut led_state,
                suspended_session.as_ref(),
                &mut axis_state,
                &mut dirty_frames,
                allow_deep_sleep,
            ) {
                execute_safe_menu_poweroff(
                    &mut state,
                    &mut suspended_session,
                    &mut audio,
                    &mut sdl_slot,
                    "rtc_sleep_timeout_idle",
                );
                return Ok(());
            }
            menu_perf_ctx = None;
            menu_anim_hold_until = None;
            if state.sleeping {
                sleep_entered_at = Some(Instant::now());
                sleep_was_on_external_power =
                    !allow_deep_sleep || hwctrl::is_external_power_or_charging();
                last_sleep_power_poll = Instant::now();
            }
            continue;
        }
        let block_confirm = confirm_guard.update_and_should_block(
            Instant::now(),
            sdl_slot.as_ref().unwrap().is_a_held(),
        );
        let action_t0 = Instant::now();
        for action in actions {
            if action == InputAction::Confirm && block_confirm {
                continue;
            }
            dirty_frames = 2;

            match action {
                InputAction::Quit => {
                    state.remember_nav_state();
                    if let Some(old) = suspended_session.take() {
                        persist_sram_for_suspended(&old);
                        drop(old);
                        state.suspended_game = None;
                    }
                    audio.pause_and_release();
                    hwctrl::reset_panel_refresh();
                    drop(sdl_slot.take());
                    return Ok(());
                }
                InputAction::PowerButton => {
                    let allow_deep_sleep = !hwctrl::is_external_power_or_charging();
                    if enter_menu_sleep(
                        &mut state,
                        sdl_slot.as_mut().unwrap(),
                        &mut audio,
                        &led,
                        &mut led_state,
                        suspended_session.as_ref(),
                        &mut axis_state,
                        &mut dirty_frames,
                        allow_deep_sleep,
                    ) {
                        execute_safe_menu_poweroff(
                            &mut state,
                            &mut suspended_session,
                            &mut audio,
                            &mut sdl_slot,
                            "rtc_sleep_timeout_power_btn",
                        );
                        return Ok(());
                    }
                    menu_perf_ctx = None;
                    menu_anim_hold_until = None;
                    if state.sleeping {
                        sleep_entered_at = Some(Instant::now());
                        sleep_was_on_external_power =
                            !allow_deep_sleep || hwctrl::is_external_power_or_charging();
                        last_sleep_power_poll = Instant::now();
                    }
                    break;
                }
                InputAction::PowerLongPress => {
                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                    state.power_menu.open_default();
                    continue;
                }
                InputAction::VolumeUp => {
                    state.adjust_volume(5);
                    continue;
                }
                InputAction::VolumeDown => {
                    state.adjust_volume(-5);
                    continue;
                }
                InputAction::BrightnessUp => {
                    state.adjust_brightness(5);
                    continue;
                }
                InputAction::BrightnessDown => {
                    state.adjust_brightness(-5);
                    continue;
                }
                _ => {}
            }

            // Pressing physical HOME while any menu/modal overlay is open closes all overlays
            // cleanly back to the pre-menu UI position without accidentally resuming a suspended game.
            let any_overlay_open = state.power_menu.open
                || state.cloud_sync_overlay.is_some()
                || state.emmc_hook_modal.is_some()
                || state.trigger_test_modal.is_some()
                || state.game_switcher.is_some()
                || state.screenshot_gallery.is_some()
                || state.bios_alert_modal.is_some()
                || state.info_modal.is_some()
                || state.guide_reader.is_some()
                || state.game_detail.is_some()
                || state.disc_select.is_some()
                || state.start_modal.is_some()
                || state.search_modal.is_some()
                || state.network_page != NetworkPage::None
                || state.sys_menu.open
                || state.show_grid;
            if action == InputAction::Home && any_overlay_open {
                trigger_sfx(&state, &mut audio, SfxKind::Back);
                if state
                    .emmc_hook_modal
                    .as_ref()
                    .is_some_and(|m| m.first_boot)
                {
                    let _ = run_emmc_hook_action("prompt-first-boot --choice no");
                }
                state.power_menu.close();
                state.cloud_sync_overlay = None;
                state.emmc_hook_modal = None;
                state.trigger_test_modal = None;
                state.game_switcher = None;
                state.screenshot_gallery = None;
                state.bios_alert_modal = None;
                state.info_modal = None;
                state.about_scroll = 0;
                state.guide_reader = None;
                state.game_detail = None;
                state.disc_select = None;
                state.start_modal = None;
                state.search_modal = None;
                state.wifi_osk = None;
                state.network_page = NetworkPage::None;
                state.sys_menu.close();
                state.show_grid = false;
                continue;
            }

            // Topmost interactive modal: Long-Press Power Menu (重启 / 关机[default] / 休眠 / USB 存储模式)
            if state.power_menu.open {
                match action {
                    InputAction::Back | InputAction::Menu => {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                        state.power_menu.close();
                    }
                    InputAction::Up => {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        state.power_menu.move_up();
                    }
                    InputAction::Down => {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        state.power_menu.move_down();
                    }
                    InputAction::Confirm => {
                        let chosen = state.power_menu.selected_action();
                        state.power_menu.close();
                        trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                        match chosen {
                            PowerAction::Reboot => {
                                state.remember_nav_state();
                                clear_fast_resume(&default_fast_resume_dir());
                                if let Some(old) = suspended_session.take() {
                                    persist_sram_for_suspended(&old);
                                    drop(old);
                                    state.suspended_game = None;
                                }
                                audio.pause_and_release();
                                hwctrl::reset_panel_refresh();
                                drop(sdl_slot.take());
                                if let Err(err) = exec_power_command(FLUXOS_REBOOT_BIN, "reboot") {
                                    eprintln!("FluxUI reboot error: {err}");
                                }
                                return Ok(());
                            }
                            PowerAction::PowerOff => {
                                state.remember_nav_state();
                                clear_fast_resume(&default_fast_resume_dir());
                                if let Some(old) = suspended_session.take() {
                                    persist_sram_for_suspended(&old);
                                    drop(old);
                                    state.suspended_game = None;
                                }
                                audio.pause_and_release();
                                hwctrl::reset_panel_refresh();
                                drop(sdl_slot.take());
                                if let Err(err) = exec_power_command(FLUXOS_POWEROFF_BIN, "poweroff") {
                                    eprintln!("FluxUI poweroff error: {err}");
                                }
                                return Ok(());
                            }
                            PowerAction::Sleep => {
                                let allow_deep_sleep = !hwctrl::is_external_power_or_charging();
                                if enter_menu_sleep(
                                    &mut state,
                                    sdl_slot.as_mut().unwrap(),
                                    &mut audio,
                                    &led,
                                    &mut led_state,
                                    suspended_session.as_ref(),
                                    &mut axis_state,
                                    &mut dirty_frames,
                                    allow_deep_sleep,
                                ) {
                                    execute_safe_menu_poweroff(
                                        &mut state,
                                        &mut suspended_session,
                                        &mut audio,
                                        &mut sdl_slot,
                                        "rtc_sleep_timeout_power_menu",
                                    );
                                    return Ok(());
                                }
                                menu_perf_ctx = None;
                                menu_anim_hold_until = None;
                                if state.sleeping {
                                    sleep_entered_at = Some(Instant::now());
                                    sleep_was_on_external_power =
                                        !allow_deep_sleep || hwctrl::is_external_power_or_charging();
                                    last_sleep_power_poll = Instant::now();
                                }
                                break;
                            }
                            PowerAction::UsbStorage => {
                                if let Err(err) = request_usb_storage_next_boot() {
                                    state.set_toast(format!("无法进入 USB 存储模式: {err}"));
                                    continue;
                                }
                                state.remember_nav_state();
                                clear_fast_resume(&default_fast_resume_dir());
                                if let Some(old) = suspended_session.take() {
                                    persist_sram_for_suspended(&old);
                                    drop(old);
                                    state.suspended_game = None;
                                }
                                audio.pause_and_release();
                                hwctrl::reset_panel_refresh();
                                drop(sdl_slot.take());
                                if let Err(err) = exec_power_command(FLUXOS_REBOOT_BIN, "reboot") {
                                    eprintln!("FluxUI usb-storage reboot error: {err}");
                                }
                                return Ok(());
                            }
                        }
                    }
                    _ => {}
                }
                continue;
            }

            if state.cloud_sync_overlay.is_some() {
                if matches!(
                    action,
                    InputAction::Back | InputAction::Menu | InputAction::Confirm
                ) {
                    let still_running = state
                        .cloud_sync_overlay
                        .as_ref()
                        .is_some_and(|ov| ov.is_running());
                    state.cloud_sync_overlay = None;
                    trigger_sfx(&state, &mut audio, SfxKind::Back);
                    if still_running {
                        state.set_toast("云同步已在后台继续运行");
                    }
                }
                continue;
            }

            if state.bios_alert_modal.is_some() {
                match action {
                    InputAction::Up
                    | InputAction::Down
                    | InputAction::Left
                    | InputAction::Right => {
                        if let Some(m) = state.bios_alert_modal.as_mut() {
                            m.selected_idx = if m.selected_idx == 0 { 1 } else { 0 };
                            trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        }
                    }
                    InputAction::Confirm => {
                        let sel = state
                            .bios_alert_modal
                            .as_ref()
                            .map(|m| m.selected_idx)
                            .unwrap_or(0);
                        if sel == 1 {
                            if let Some(m) = state.bios_alert_modal.take() {
                                trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                let shutdown_requested = launch_game_now_opts(
                                    &m.platform,
                                    &m.game,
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
                                    m.skip_auto_load,
                                    false,
                                    true,
                                )
                                .unwrap_or(false);
                                clear_fast_resume(&default_fast_resume_dir());
                                if shutdown_requested {
                                    return Ok(());
                                }
                                confirm_guard.arm(Instant::now(), 500);
                            }
                        } else {
                            trigger_sfx(&state, &mut audio, SfxKind::Back);
                            state.bios_alert_modal = None;
                        }
                    }
                    InputAction::Back | InputAction::Menu | InputAction::Exit => {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                        state.bios_alert_modal = None;
                    }
                    _ => {}
                }
                continue;
            }

            if state.emmc_hook_modal.is_some() {
                match action {
                    InputAction::Up
                    | InputAction::Down
                    | InputAction::Left
                    | InputAction::Right => {
                        if let Some(m) = state.emmc_hook_modal.as_mut() {
                            m.selected_idx = if m.selected_idx == 0 { 1 } else { 0 };
                            trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        }
                    }
                    InputAction::Confirm => {
                        let (first_boot, status, sel) = {
                            let m = state.emmc_hook_modal.as_ref().unwrap();
                            (m.first_boot, m.status, m.selected_idx)
                        };
                        if sel == 0 && matches!(status, EmmcHookStatus::NotInstalled | EmmcHookStatus::Installed) {
                            let cmd = if status == EmmcHookStatus::NotInstalled {
                                "install"
                            } else {
                                "uninstall"
                            };
                            match run_emmc_hook_action(cmd) {
                                Ok(msg) => {
                                    let new_status = probe_emmc_hook_status();
                                    state.emmc_hook_status = new_status;
                                    let toast_msg = if cmd == "install" {
                                        "已安装原厂 eMMC 游戏库兼容脚本"
                                    } else {
                                        "已卸载原厂 eMMC 游戏库兼容脚本"
                                    };
                                    if let Some(m) = state.emmc_hook_modal.as_mut() {
                                        m.status = new_status;
                                        m.first_boot = false;
                                        m.message = Some(if msg.is_empty() {
                                            toast_msg.to_string()
                                        } else {
                                            msg
                                        });
                                        m.selected_idx = 1;
                                    }
                                    state.set_toast(toast_msg.to_string());
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                }
                                Err(e) => {
                                    if let Some(m) = state.emmc_hook_modal.as_mut() {
                                        m.message = Some(format!("操作失败: {e}"));
                                    }
                                    state.set_toast(format!("操作失败: {e}"));
                                    trigger_sfx(&state, &mut audio, SfxKind::Back);
                                }
                            }
                        } else {
                            if first_boot {
                                let _ = run_emmc_hook_action("prompt-first-boot --choice no");
                            }
                            state.emmc_hook_modal = None;
                            trigger_sfx(&state, &mut audio, SfxKind::Back);
                        }
                    }
                    InputAction::Back | InputAction::Menu | InputAction::Exit => {
                        let first_boot = state
                            .emmc_hook_modal
                            .as_ref()
                            .is_some_and(|m| m.first_boot);
                        if first_boot {
                            let _ = run_emmc_hook_action("prompt-first-boot --choice no");
                        }
                        state.emmc_hook_modal = None;
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                    }
                    _ => {}
                }
                continue;
            }

            if state.screenshot_gallery.is_some() {
                match action {
                    InputAction::Back | InputAction::Menu => {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                        state.screenshot_gallery = None;
                    }
                    InputAction::Left | InputAction::PrevCat => {
                        if let Some(ref mut gal) = state.screenshot_gallery {
                            if !gal.items.is_empty() {
                                gal.selected_idx = if gal.selected_idx == 0 {
                                    gal.items.len() - 1
                                } else {
                                    gal.selected_idx - 1
                                };
                                trigger_sfx(&state, &mut audio, SfxKind::Tick);
                            }
                        }
                    }
                    InputAction::Right | InputAction::NextCat => {
                        if let Some(ref mut gal) = state.screenshot_gallery {
                            if !gal.items.is_empty() {
                                gal.selected_idx = (gal.selected_idx + 1) % gal.items.len();
                                trigger_sfx(&state, &mut audio, SfxKind::Tick);
                            }
                        }
                    }
                    InputAction::PlatformMenu => {
                        if let Some(name) = state.delete_selected_screenshot() {
                            trigger_sfx(&state, &mut audio, SfxKind::Back);
                            state.set_toast(format!("已删除截图: {name}"));
                        }
                    }
                    _ => {}
                }
                continue;
            }

            if state.game_switcher.is_some() {
                match action {
                    InputAction::Back | InputAction::Menu | InputAction::JumpNext => {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                        state.game_switcher = None;
                    }
                    InputAction::Left | InputAction::PrevCat => {
                        if let Some(ref mut sw) = state.game_switcher {
                            if !sw.cards.is_empty() {
                                sw.selected_idx = if sw.selected_idx == 0 {
                                    sw.cards.len() - 1
                                } else {
                                    sw.selected_idx - 1
                                };
                                trigger_sfx(&state, &mut audio, SfxKind::Tick);
                            }
                        }
                    }
                    InputAction::Right | InputAction::NextCat => {
                        if let Some(ref mut sw) = state.game_switcher {
                            if !sw.cards.is_empty() {
                                sw.selected_idx = (sw.selected_idx + 1) % sw.cards.len();
                                trigger_sfx(&state, &mut audio, SfxKind::Tick);
                            }
                        }
                    }
                    InputAction::PlatformMenu => {
                        if let Some(title) = state.remove_selected_switcher_card() {
                            trigger_sfx(&state, &mut audio, SfxKind::Back);
                            state.set_toast(format!("已从快切器移出: {title}"));
                        }
                    }
                    InputAction::Confirm => {
                        let chosen = state
                            .game_switcher
                            .take()
                            .and_then(|sw| sw.cards.into_iter().nth(sw.selected_idx))
                            .map(|c| c.row);
                        if let Some(row) = chosen {
                            rom_warmer.cancel();
                            if launch_or_resume_row(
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
                            )? {
                                return Ok(());
                            }
                            menu_perf_ctx = None;
                            menu_anim_hold_until = None;
                            confirm_guard.arm(Instant::now(), 500);
                            if bench_fps {
                                post_exit_diag = Some((Instant::now(), false));
                            }
                        }
                    }
                    _ => {}
                }
                continue;
            }

            if let Some(tm) = state.trigger_test_modal {
                match action {
                    InputAction::Back | InputAction::Menu => {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                        state.trigger_test_modal = None;
                    }
                    InputAction::Left | InputAction::Right => {
                        let cur = state.user_prefs.stick_deadzone_pct.min(25);
                        let next = if action == InputAction::Left {
                            cur.saturating_sub(1)
                        } else {
                            (cur + 1).min(25)
                        };
                        if next != cur {
                            state.user_prefs.stick_deadzone_pct = next;
                            state.save_user_prefs();
                            sdl_slot
                                .as_mut()
                                .unwrap()
                                .set_stick_calibration(crate::sdl2::StickCalibration {
                                    deadzone_pct: state.user_prefs.stick_deadzone_pct,
                                    center_lx: state.user_prefs.stick_cal_lx,
                                    center_ly: state.user_prefs.stick_cal_ly,
                                    center_rx: state.user_prefs.stick_cal_rx,
                                    center_ry: state.user_prefs.stick_cal_ry,
                                });
                            trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        }
                    }
                    InputAction::Confirm => {
                        state.user_prefs.stick_cal_lx = tm.lx_raw.clamp(-8000, 8000);
                        state.user_prefs.stick_cal_ly = tm.ly_raw.clamp(-8000, 8000);
                        state.user_prefs.stick_cal_rx = tm.rx_raw.clamp(-8000, 8000);
                        state.user_prefs.stick_cal_ry = tm.ry_raw.clamp(-8000, 8000);
                        state.save_user_prefs();
                        sdl_slot
                            .as_mut()
                            .unwrap()
                            .set_stick_calibration(crate::sdl2::StickCalibration {
                                deadzone_pct: state.user_prefs.stick_deadzone_pct,
                                center_lx: state.user_prefs.stick_cal_lx,
                                center_ly: state.user_prefs.stick_cal_ly,
                                center_rx: state.user_prefs.stick_cal_rx,
                                center_ry: state.user_prefs.stick_cal_ry,
                            });
                        state.set_toast("摇杆中心点已校准");
                        trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                    }
                    InputAction::ToggleTheme => {
                        state.toggle_trigger_digital();
                        sdl_slot
                            .as_mut()
                            .unwrap()
                            .set_trigger_digital(state.user_prefs.trigger_digital);
                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                    }
                    InputAction::PlatformMenu => {
                        state.user_prefs.stick_deadzone_pct = 8;
                        state.user_prefs.stick_cal_lx = 0;
                        state.user_prefs.stick_cal_ly = 0;
                        state.user_prefs.stick_cal_rx = 0;
                        state.user_prefs.stick_cal_ry = 0;
                        state.save_user_prefs();
                        sdl_slot
                            .as_mut()
                            .unwrap()
                            .set_stick_calibration(crate::sdl2::StickCalibration::default());
                        state.set_toast("已恢复摇杆默认校准 (8%)");
                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                    }
                    _ => {}
                }
                continue;
            }

            if let Some((title, _)) = &state.info_modal {
                let is_about = title == "关于 FluxOS";
                if is_about && matches!(action, InputAction::Up | InputAction::Down) {
                    let prev = state.about_scroll;
                    match action {
                        InputAction::Up => {
                            state.about_scroll = state.about_scroll.saturating_sub(1);
                        }
                        InputAction::Down => {
                            state.about_scroll =
                                (state.about_scroll + 1).min(render::ABOUT_MODAL_MAX_SCROLL);
                        }
                        _ => {}
                    }
                    if state.about_scroll != prev {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                    }
                    continue;
                }
                if matches!(
                    action,
                    InputAction::Back | InputAction::Menu | InputAction::Confirm
                ) {
                    trigger_sfx(&state, &mut audio, SfxKind::Back);
                    state.info_modal = None;
                    state.about_scroll = 0;
                }
                continue;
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
                    InputAction::Back | InputAction::Menu | InputAction::Exit => {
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
                            state.invalidate_browse_cache();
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
                            rom_warmer.cancel();
                            if launch_or_resume_row(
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
                            )? {
                                return Ok(());
                            }
                            menu_perf_ctx = None;
                            menu_anim_hold_until = None;
                            confirm_guard.arm(Instant::now(), 500);
                        }
                    }
                    _ => {}
                }
                continue;
            }

            if state.disc_select.is_some() {
                match action {
                    InputAction::Back | InputAction::Menu | InputAction::Exit => {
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
                            if launch_game_now(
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
                            )? {
                                return Ok(());
                            }
                            menu_perf_ctx = None;
                            menu_anim_hold_until = None;
                            confirm_guard.arm(Instant::now(), 500);
                        }
                    }
                    _ => {}
                }
                continue;
            }

            // Handheld START quick modal:
            // pure "current platform / current game" override hub + direct Y/A manual sync.
            if state.start_modal.is_some() {
                match action {
                    InputAction::Back | InputAction::Menu | InputAction::Exit => {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                        state.start_modal = None;
                    }
                    InputAction::Up => {
                        if let Some(sm) = state.start_modal.as_mut() {
                            sm.move_up();
                        }
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                    }
                    InputAction::Down => {
                        if let Some(sm) = state.start_modal.as_mut() {
                            sm.move_down();
                        }
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                    }
                    InputAction::Left | InputAction::Right | InputAction::Confirm => {
                        let dir: i8 = if action == InputAction::Left { -1 } else { 1 };
                        if let Some(sm) = state.start_modal.clone() {
                            match sm.selected_item() {
                                StartQuickItem::Core => {
                                    let changed = if let Some(ref g) = sm.game {
                                        state.cycle_game_core(&sm.platform.id, &g.rom_path, dir)
                                    } else {
                                        state.cycle_platform_core(&sm.platform.id, dir)
                                    };
                                    if changed.is_some() {
                                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    } else {
                                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                    }
                                }
                                StartQuickItem::PlatformPerf => {
                                    state.cycle_platform_perf(&sm.platform.id, dir);
                                    let _ = flux_web::fan::apply_fan_for_user(
                                        &state.user_prefs,
                                        Some(&sm.platform.id),
                                    );
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                StartQuickItem::GamePerf => {
                                    if let Some(ref g) = sm.game {
                                        state.cycle_game_perf(&g.rom_path.to_string_lossy(), dir);
                                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    } else {
                                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                    }
                                }
                                StartQuickItem::PlatformRenderScale => {
                                    state.cycle_platform_render_scale(&sm.platform.id, dir);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                StartQuickItem::GameRenderScale => {
                                    if let Some(ref g) = sm.game {
                                        state.cycle_game_render_scale(
                                            &g.rom_path.to_string_lossy(),
                                            dir,
                                        );
                                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    } else {
                                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                    }
                                }
                                StartQuickItem::PlatformFan => {
                                    let lbl =
                                        state.cycle_platform_fan_mode(&sm.platform.id, dir);
                                    let _ = flux_web::fan::apply_fan_for_user(
                                        &state.user_prefs,
                                        Some(&sm.platform.id),
                                    );
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    state.set_toast(format!("平台风扇模式: {lbl}"));
                                }
                                StartQuickItem::PlatformBezel => {
                                    let lbl =
                                        state.cycle_platform_bezel_for(&sm.platform.id, dir);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    state.set_toast(format!("平台遮罩: {lbl}"));
                                }
                                StartQuickItem::PlatformBios => {
                                    let lbl =
                                        state.cycle_platform_bios_file_for(&sm.platform.id, dir);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    state.set_toast(format!("平台 BIOS: {lbl}"));
                                }
                                StartQuickItem::ListSortFilter => {
                                    let forward = action != InputAction::Left;
                                    let label = state.cycle_game_list_sort(forward);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    state.set_toast(format!("列表排序/筛选: {label}"));
                                }
                                StartQuickItem::RandomGame if action == InputAction::Confirm => {
                                    state.start_modal = None;
                                    if let Some(row) = state.pick_random_game() {
                                        let title = row.game.title.clone();
                                        state.set_toast(format!("随机抽选: {title}"));
                                        rom_warmer.cancel();
                                        if launch_or_resume_row(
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
                                        )? {
                                            return Ok(());
                                        }
                                        menu_perf_ctx = None;
                                        menu_anim_hold_until = None;
                                        confirm_guard.arm(Instant::now(), 500);
                                        if bench_fps {
                                            post_exit_diag = Some((Instant::now(), false));
                                        }
                                    } else {
                                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                                        state.set_toast("当前无可启动游戏".to_string());
                                    }
                                }
                                StartQuickItem::RandomGame => {}
                                StartQuickItem::PlayStats if action == InputAction::Confirm => {
                                    state.start_modal = None;
                                    state.info_modal = Some(state.build_play_stats_modal());
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                }
                                StartQuickItem::PlayStats => {}
                                StartQuickItem::ManualCloudSync
                                    if action == InputAction::Confirm =>
                                {
                                    state.start_modal = None;
                                    if !state.has_configured_cloud_profile() {
                                        trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                        state.info_modal = Some(state.build_cloud_unconfigured_modal());
                                    } else {
                                        let title = sm.game.as_ref().map(|g| g.title.clone());
                                        match state.start_manual_cloud_sync(
                                            &sm.platform,
                                            title,
                                            ingame::saves_root_dir(),
                                        ) {
                                            Ok(()) => trigger_sfx(&state, &mut audio, SfxKind::Confirm),
                                            Err(err) => {
                                                trigger_sfx(&state, &mut audio, SfxKind::Back);
                                                state.set_toast(err);
                                            }
                                        }
                                    }
                                }
                                StartQuickItem::ManualCloudSync => {}
                            }
                        }
                    }
                    InputAction::PlatformMenu | InputAction::CloudSync => {
                        if let Some(sm) = state.start_modal.take() {
                            if !state.has_configured_cloud_profile() {
                                trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                state.info_modal = Some(state.build_cloud_unconfigured_modal());
                            } else {
                                let title = sm.game.as_ref().map(|g| g.title.clone());
                                match state.start_manual_cloud_sync(
                                    &sm.platform,
                                    title,
                                    ingame::saves_root_dir(),
                                ) {
                                    Ok(()) => trigger_sfx(&state, &mut audio, SfxKind::Confirm),
                                    Err(err) => {
                                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                                        state.set_toast(err);
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
                continue;
            }

            // Cross-Platform Search OSK with dedicated direct shortcuts:
            // A=input/launch, B=backspace, Y=case, X=symbols, SEL=toggle focus, START=confirm, BACK=cancel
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

                    if action == InputAction::Menu {
                        close_search = true;
                        sfx = SfxKind::Back;
                    } else if action == InputAction::ToggleFavorite {
                        if sm.focus == SearchFocus::Keyboard && !results.is_empty() {
                            sm.focus = SearchFocus::Results;
                            sfx = SfxKind::Toggle;
                        } else if sm.focus == SearchFocus::Results {
                            sm.focus = SearchFocus::Keyboard;
                            sfx = SfxKind::Toggle;
                        }
                    } else {
                        match sm.focus {
                            SearchFocus::Keyboard => {
                                let rows = sm.rows();
                                match action {
                                    InputAction::Back => {
                                        sm.query.pop();
                                        sm.result_idx = 0;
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
                                    InputAction::PlatformMenu => {
                                        sm.toggle_case();
                                        let new_rows = sm.rows();
                                        sm.osk_col = sm.osk_col.min(new_rows[sm.osk_row].len() - 1);
                                        sfx = SfxKind::Toggle;
                                    }
                                    InputAction::ToggleTheme => {
                                        sm.toggle_symbols();
                                        let new_rows = sm.rows();
                                        sm.osk_col = sm.osk_col.min(new_rows[sm.osk_row].len() - 1);
                                        sfx = SfxKind::Toggle;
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
                                InputAction::Back | InputAction::Left => {
                                    sm.focus = SearchFocus::Keyboard;
                                    sfx = SfxKind::Toggle;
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
                }

                trigger_sfx(&state, &mut audio, sfx);
                if close_search {
                    state.search_modal = None;
                }
                if let Some(row) = launch_row {
                    rom_warmer.cancel();
                    if launch_or_resume_row(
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
                    )? {
                        return Ok(());
                    }
                    menu_perf_ctx = None;
                    menu_anim_hold_until = None;
                    confirm_guard.arm(Instant::now(), 500);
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
                                InputAction::Menu => cancel = true,
                                InputAction::Back => {
                                    osk.input.pop();
                                }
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
                                InputAction::PlatformMenu => {
                                    osk.toggle_case();
                                    let new_rows = osk.rows();
                                    osk.col = osk.col.min(new_rows[osk.row].len() - 1);
                                }
                                InputAction::ToggleTheme => {
                                    osk.toggle_symbols();
                                    let new_rows = osk.rows();
                                    osk.col = osk.col.min(new_rows[osk.row].len() - 1);
                                }
                                InputAction::ToggleFavorite => {
                                    osk.input.push(' ');
                                }
                                InputAction::Exit => {
                                    submit = Some((osk.target_ssid.clone(), osk.input.clone()));
                                }
                                InputAction::Confirm => {
                                    let key = rows[osk.row][osk.col];
                                    match key {
                                        "a/A" => {
                                            osk.toggle_case();
                                            let new_rows = osk.rows();
                                            osk.col = osk.col.min(new_rows[osk.row].len() - 1);
                                        }
                                        "符" => {
                                            osk.toggle_symbols();
                                            let new_rows = osk.rows();
                                            osk.col = osk.col.min(new_rows[osk.row].len() - 1);
                                        }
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
                        let total = 3 + net_mgr.snapshot.wifi_networks.len();
                        match action {
                            InputAction::Back | InputAction::Menu => {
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
                                    2 => {
                                        state.wifi_saved_idx = 0;
                                        state.network_page = NetworkPage::WifiSaved;
                                    }
                                    idx => {
                                        if let Some(net) = net_mgr.snapshot.wifi_networks.get(idx - 3) {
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
                                if state.wifi_idx >= 3 {
                                    if let Some(net) =
                                        net_mgr.snapshot.wifi_networks.get(state.wifi_idx - 3)
                                    {
                                        if net.saved {
                                            trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                            net_mgr
                                                .send(NetworkCommand::ForgetWifi(net.ssid.clone()));
                                        }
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
                    NetworkPage::WifiSaved => {
                        let total = net_mgr.snapshot.saved_networks.len();
                        match action {
                            InputAction::Back | InputAction::Menu => {
                                trigger_sfx(&state, &mut audio, SfxKind::Back);
                                state.network_page = NetworkPage::Wifi;
                            }
                            InputAction::Up => {
                                if total > 0 {
                                    trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                    state.wifi_saved_idx = if state.wifi_saved_idx == 0 {
                                        total.saturating_sub(1)
                                    } else {
                                        state.wifi_saved_idx - 1
                                    };
                                }
                            }
                            InputAction::Down => {
                                if total > 0 {
                                    trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                    state.wifi_saved_idx = (state.wifi_saved_idx + 1) % total;
                                }
                            }
                            InputAction::Confirm => {
                                if let Some(saved_net) =
                                    net_mgr.snapshot.saved_networks.get(state.wifi_saved_idx)
                                {
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    if saved_net.connected {
                                        net_mgr.send(NetworkCommand::DisconnectWifi);
                                    } else {
                                        net_mgr.send(NetworkCommand::ConnectWifi {
                                            ssid: saved_net.ssid.clone(),
                                            password: None,
                                        });
                                    }
                                }
                            }
                            InputAction::ToggleTheme => {
                                if let Some(saved_net) =
                                    net_mgr.snapshot.saved_networks.get(state.wifi_saved_idx)
                                {
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    net_mgr.send(NetworkCommand::ForgetWifi(saved_net.ssid.clone()));
                                }
                            }
                            InputAction::PlatformMenu => {
                                if net_mgr.snapshot.wifi_ssid.is_some() {
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    net_mgr.send(NetworkCommand::DisconnectWifi);
                                }
                            }
                            _ => {}
                        }
                    }
                    NetworkPage::None => {}
                }
                continue;
            }

            // 6-category redesigned UI Settings Menu (Level-1 -> Level-2 -> Level-3 subpages)
            if state.sys_menu.open {
                let vis = state.sys_menu_visibility();
                match action {
                    InputAction::Menu => {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                        state.sys_menu.close();
                    }
                    InputAction::Back => {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                        state.sys_menu.go_back();
                    }
                    InputAction::PrevCat | InputAction::NextCat => {
                        let dir: i8 = if action == InputAction::PrevCat { -1 } else { 1 };
                        if let Some(next_cat) = state.sys_menu.switch_category(dir) {
                            trigger_sfx(&state, &mut audio, SfxKind::Tick);
                            if next_cat == SysCategory::System {
                                spawn_emmc_hook_probe(&mut emmc_hook_probe_rx);
                            }
                        }
                    }
                    InputAction::Up => {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        state.sys_menu.move_up(vis, 7);
                    }
                    InputAction::Down => {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        state.sys_menu.move_down(vis, 7);
                    }
                    InputAction::Left | InputAction::Right | InputAction::Confirm => {
                        if state.sys_menu.active_category.is_none()
                            && state.sys_menu.sub_page.is_none()
                        {
                            if matches!(action, InputAction::Confirm | InputAction::Right) {
                                trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                state.sys_menu.enter_selected_category();
                                if state.sys_menu.active_category == Some(SysCategory::System) {
                                    spawn_emmc_hook_probe(&mut emmc_hook_probe_rx);
                                }
                            }
                        } else if let Some(item) = state.sys_menu.current_item(vis) {
                            let dir: i8 = if action == InputAction::Left { -1 } else { 1 };
                            let active_plat_id = state
                                .active_library()
                                .map(|l| l.platform.id.clone())
                                .unwrap_or_else(|| "global".to_string());
                            match item {
                                SysMenuItem::Brightness => {
                                    state.adjust_brightness(dir * 5);
                                    trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                }
                                SysMenuItem::BlueLight => {
                                    state.cycle_blue_light(dir);
                                    sdl_slot
                                        .as_mut()
                                        .unwrap()
                                        .set_display_color(state.display_color_uniforms(None));
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::AutoRefreshRate => {
                                    state.user_prefs.auto_refresh_rate =
                                        !state.user_prefs.auto_refresh_rate;
                                    state.save_user_prefs();
                                    if !state.user_prefs.auto_refresh_rate {
                                        hwctrl::reset_panel_refresh();
                                    }
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::AspectRatio => {
                                    let cur = AspectMode::from_str_lossy(
                                        state.user_prefs.effective_aspect_mode_str(&active_plat_id),
                                    );
                                    let next = cur.cycle(dir);
                                    state.user_prefs.aspect_mode = next.as_str().to_string();
                                    state.user_prefs.platform_aspect.remove(&active_plat_id);
                                    state.save_user_prefs();
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::ShaderFilter => {
                                    let next = state
                                        .user_prefs
                                        .effective_video_filter(&active_plat_id)
                                        .cycle(dir);
                                    state.user_prefs.video_filter = next;
                                    state.user_prefs.platform_filters.remove(&active_plat_id);
                                    state.save_user_prefs();
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::FrameBlend => {
                                    let next = state
                                        .user_prefs
                                        .effective_frame_blend(&active_plat_id)
                                        .cycle(dir);
                                    state.user_prefs.frame_blend = next;
                                    state.user_prefs.platform_frame_blends.remove(&active_plat_id);
                                    state.save_user_prefs();
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::HandheldColor => {
                                    state.cycle_handheld_color(dir);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::GbPalette => {
                                    state.cycle_gb_palette(dir);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::BezelOverlay => {
                                    state.user_prefs.bezel_enabled =
                                        !state.user_prefs.bezel_enabled;
                                    state.save_user_prefs();
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::DynamicBezel => {
                                    state.user_prefs.reflective_bezel =
                                        !state.user_prefs.reflective_bezel;
                                    state.save_user_prefs();
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::Language => {
                                    let lbl = state.cycle_language(dir);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    let prefix = state
                                        .t("settings.language_saved", "语言已切换")
                                        .to_string();
                                    state.set_toast(format!("{prefix}: {lbl}"));
                                }
                                SysMenuItem::ThemeSelect => {
                                    let len = state.themes.len().max(1);
                                    let next = if dir < 0 {
                                        if state.theme_idx == 0 {
                                            len - 1
                                        } else {
                                            state.theme_idx - 1
                                        }
                                    } else {
                                        (state.theme_idx + 1) % len
                                    };
                                    state.set_theme_idx(next, &mut canvas);
                                    queue_async_theme_bgm(
                                        &state,
                                        &mut audio,
                                        &mut boot_audio_rx,
                                        audio_enabled,
                                        false,
                                        false,
                                    );
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::AccentMode => {
                                    state.cycle_accent_mode(dir);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::Wallpaper => {
                                    let lbl = state.cycle_wallpaper(dir);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    let lcol = state.active_led_color().to_string();
                                    led_state.set_color(&led, &lcol);
                                    state.set_toast(format!("背景壁纸: {lbl}"));
                                }
                                SysMenuItem::WallpaperDim => {
                                    state.adjust_wallpaper_dim(dir as f32 * 0.05);
                                    trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                }
                                SysMenuItem::CoverPresentation => {
                                    state.toggle_cover_presentation();
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::FontScale => {
                                    state.cycle_font_scale(dir);
                                    trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                }
                                SysMenuItem::ListLayout => {
                                    let mode = state.toggle_browse_mode();
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    state.set_toast(format!("列表浏览模式: {}", mode.label()));
                                }
                                SysMenuItem::ShowRecentTab => {
                                    state.toggle_show_recent_tab();
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::AnimationSpeed => {
                                    let speed = state.cycle_animation_speed(dir);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    state.set_toast(format!("动画速度: {}", speed.label()));
                                }
                                SysMenuItem::SystemVolume => {
                                    state.adjust_volume(dir * 5);
                                    trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                }
                                SysMenuItem::UiSfx => {
                                    state.toggle_ui_sfx();
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::BgmToggle => {
                                    state.toggle_bgm_enabled();
                                    queue_async_theme_bgm(
                                        &state,
                                        &mut audio,
                                        &mut boot_audio_rx,
                                        audio_enabled,
                                        false,
                                        false,
                                    );
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::FastForwardRate => {
                                    state.cycle_fast_forward_speed(dir);
                                    trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                }
                                SysMenuItem::ShowFps => {
                                    state.user_prefs.show_fps = !state.user_prefs.show_fps;
                                    state.save_user_prefs();
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::RewindMode => {
                                    state.cycle_rewind_mode(dir);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    state.set_toast(format!(
                                        "时光回溯: {}",
                                        state.rewind_mode_label()
                                    ));
                                }
                                SysMenuItem::AutoSaveLoad => {
                                    let next = !(state.user_prefs.auto_save_state
                                        && state.user_prefs.auto_load_state);
                                    state.user_prefs.auto_save_state = next;
                                    state.user_prefs.auto_load_state = next;
                                    state.save_user_prefs();
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::BiosBootAnim => {
                                    let on = state.toggle_bios_boot_anim();
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    state.set_toast(if on {
                                        "BIOS 开机动画：开启（PS1/GBA/GB/GBC/Sega CD/Saturn/DC）"
                                            .to_string()
                                    } else {
                                        "BIOS 开机动画：关闭".to_string()
                                    });
                                }
                                SysMenuItem::ControlsGuide if action == InputAction::Confirm => {
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    state.info_modal = Some((
                                        "按键与快捷键说明".to_string(),
                                        vec![
                                            "【主界面】A 启动/继续（长按跳过自动读档） · B 返回/关窗".to_string(),
                                            "【主界面】X 全库搜索 · Y 平台网格（长按 1s 手动云同步）".to_string(),
                                            "【主界面】SELECT 收藏 · START 平台/游戏快捷覆写 · L1/R1 切标签".to_string(),
                                            "【主界面】BACK 设置菜单 · HOME 关闭弹窗/秒回挂起游戏".to_string(),
                                            "【游戏内】短按 BACK 暂停菜单 · 长按 BACK (0.7s) 存档并退出".to_string(),
                                            "【游戏内】短按 HOME 挂起秒回 · SELECT+START 紧急退出".to_string(),
                                            "【游戏内】引导键 (HOME/SELECT)+R1/L1 即时存档/读档 · +◀▶ 换槽位".to_string(),
                                            "【游戏内】按住 L2 时光回溯 · 按住 R2 快进 · 双击 R2 锁定快进".to_string(),
                                            "【游戏内】引导键+X/Y/A 攻略/FPS/画面面板 · +音量键 亮度".to_string(),
                                            "【电源键】短按休眠 · 长按 (0.9s) 电源菜单（重启/关机/USB）".to_string(),
                                        ],
                                    ));
                                }
                                SysMenuItem::HotkeyRemap if action == InputAction::Confirm => {
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    let web_hint = state
                                        .web_listen_addr
                                        .as_deref()
                                        .map(|a| format!("Web 端地址：http://{a}"))
                                        .unwrap_or_else(|| "连接 Wi-Fi 后可在 Web 端管理".to_string());
                                    state.info_modal = Some((
                                        "按键与快捷键映射".to_string(),
                                        vec![
                                            "1. 游戏内按 BACK -> 快捷键一览 -> 按 X 进入 16 键改键与连发".to_string(),
                                            "2. 支持 5 秒倒计时按键捕获与单游戏独立配置".to_string(),
                                            format!("3. 也可在浏览器直接编辑：{web_hint}"),
                                        ],
                                    ));
                                }
                                SysMenuItem::DpadDebounce => {
                                    state.cycle_dpad_debounce(dir);
                                    sdl_slot
                                        .as_mut()
                                        .unwrap()
                                        .set_dpad_debounce(state.user_prefs.dpad_debounce);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::TriggerMode => {
                                    state.toggle_trigger_digital();
                                    sdl_slot
                                        .as_mut()
                                        .unwrap()
                                        .set_trigger_digital(state.user_prefs.trigger_digital);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::TriggerTest if action == InputAction::Confirm => {
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    let live = sdl_slot.as_ref().unwrap().trigger_telemetry();
                                    state.trigger_test_modal = Some(live);
                                }
                                SysMenuItem::WifiManager if action == InputAction::Confirm => {
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    state.wifi_idx = 0;
                                    net_mgr.snapshot.last_result = None;
                                    state.network_page = NetworkPage::Wifi;
                                    net_mgr.send(NetworkCommand::RefreshWifi);
                                }
                                SysMenuItem::NetworkServices if action == InputAction::Confirm => {
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    let ip_str = net_mgr
                                        .snapshot
                                        .wifi_ip
                                        .as_deref()
                                        .filter(|ip| sys.wifi_up && sysinfo::is_usable_lan_ip(ip))
                                        .or_else(|| {
                                            sys.lan_ip
                                                .as_deref()
                                                .filter(|ip| sysinfo::is_usable_lan_ip(ip))
                                        })
                                        .unwrap_or("未联网");
                                    let (smb_on, ftp_port, ftp_on, ssh_on) =
                                        if let Some(ref mgr) = state.net_services {
                                            let s = mgr.snapshot(ip_str);
                                            (s.smb.running, s.ftp.port, s.ftp.running, s.ssh.running)
                                        } else {
                                            (
                                                state.user_prefs.smb_enabled,
                                                21,
                                                state.user_prefs.ftp_enabled,
                                                state.user_prefs.ssh_enabled,
                                            )
                                        };
                                    let st = |b: bool| if b { "运行中" } else { "已停止" };
                                    let web_s = state
                                        .web_listen_addr
                                        .as_deref()
                                        .map(|a| format!("http://{a}"))
                                        .unwrap_or_else(|| "未联网（连接 Wi-Fi 后自动启用）".to_string());
                                    state.info_modal = Some((
                                        "网络服务 (Web / SMB / FTP / SSH)".to_string(),
                                        vec![
                                            format!("Web 管理后台：{web_s}"),
                                            format!("SMB 共享 (445)：{}  ·  \\\\{ip_str}\\sdcard", st(smb_on)),
                                            format!("FTP 服务 ({ftp_port})：{}  ·  ftp://{ip_str}:{ftp_port}", st(ftp_on)),
                                            format!("SSH 终端 (22)：{}  ·  ssh root@{ip_str}", st(ssh_on)),
                                            "默认账密：root / root（可在 Web 管理页开关各服务）".to_string(),
                                            "强调色、分平台壁纸、云存档账号均可在 Web 端配置".to_string(),
                                        ],
                                    ));
                                }
                                SysMenuItem::CloudSyncProfile => {
                                    if !state.has_configured_cloud_profile() {
                                        if action == InputAction::Confirm {
                                            trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                            state.info_modal = Some(state.build_cloud_unconfigured_modal());
                                        } else {
                                            trigger_sfx(&state, &mut audio, SfxKind::Back);
                                            state.set_toast("云存档尚未配置，请按 A 查看 Web 配置说明".to_string());
                                        }
                                    } else {
                                        state.cycle_cloud_profile(dir);
                                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    }
                                }
                                SysMenuItem::CloudSyncContent => {
                                    state.toggle_cloud_sync_states();
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::PowerProfile => {
                                    state.cycle_perf_profile(dir);
                                    let _ = flux_web::fan::apply_fan_for_user(&state.user_prefs, None);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::FanMode => {
                                    let mode = state.cycle_global_fan_mode(dir);
                                    let _ = flux_web::fan::apply_fan_for_user(&state.user_prefs, None);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    state.set_toast(format!("风扇模式: {}", mode.label()));
                                }
                                SysMenuItem::AutoSleep => {
                                    state.cycle_sleep_timeout(dir);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::SleepToPoweroff => {
                                    state.cycle_sleep_to_poweroff(dir);
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::UsbOtgMode => match state.cycle_usb_otg_mode(dir) {
                                    Ok(msg) => {
                                        state.set_toast(msg);
                                        trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    }
                                    Err(err) => {
                                        state.set_toast(err);
                                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                                    }
                                },
                                SysMenuItem::LedSubmenu
                                    if matches!(action, InputAction::Confirm | InputAction::Right) =>
                                {
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    state.sys_menu.enter_sub_page(SysSubPage::Led);
                                }
                                SysMenuItem::LedControl => {
                                    flux_led::release_preview_lock();
                                    if action == InputAction::Confirm {
                                        state.toggle_led_enabled();
                                        led.set_enabled(state.user_prefs.led_enabled);
                                        if state.user_prefs.led_enabled {
                                            let lcol = state.active_led_color().to_string();
                                            led_state.sync_now(&led, &lcol);
                                        }
                                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                    } else {
                                        let was_enabled = state.user_prefs.led_enabled;
                                        state.adjust_led_brightness(dir);
                                        let now_enabled = state.user_prefs.led_enabled;
                                        if now_enabled != was_enabled {
                                            led.set_enabled(now_enabled);
                                            if now_enabled {
                                                led.set_user_brightness(
                                                    state.user_prefs.effective_led_brightness(),
                                                );
                                                let lcol = state.active_led_color().to_string();
                                                led_state.sync_now(&led, &lcol);
                                            }
                                            trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                        } else if now_enabled {
                                            led.set_user_brightness(
                                                state.user_prefs.effective_led_brightness(),
                                            );
                                            trigger_sfx(&state, &mut audio, SfxKind::Tick);
                                        }
                                    }
                                }
                                SysMenuItem::LedBgmMode => {
                                    flux_led::release_preview_lock();
                                    state.cycle_led_bgm_mode(dir);
                                    if state.user_prefs.led_enabled
                                        && !state.user_prefs.led_bgm_mode.is_active()
                                    {
                                        let lcol = state.active_led_color().to_string();
                                        led_state.sync_now(&led, &lcol);
                                    }
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::LedEffect => {
                                    flux_led::release_preview_lock();
                                    state.cycle_led_effect(dir);
                                    led.set_effect_code(state.user_prefs.led_effect.as_u8());
                                    if state.user_prefs.led_enabled {
                                        let lcol = state.active_led_color().to_string();
                                        led_state.sync_now(&led, &lcol);
                                    }
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::LedColorSource => {
                                    flux_led::release_preview_lock();
                                    state.cycle_led_color_source(dir);
                                    if state.user_prefs.led_enabled {
                                        let lcol = state.active_led_color().to_string();
                                        led_state.sync_now(&led, &lcol);
                                    }
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::LedCustomColor => {
                                    flux_led::release_preview_lock();
                                    state.cycle_led_custom_color(dir);
                                    if state.user_prefs.led_enabled {
                                        let lcol = state.active_led_color().to_string();
                                        led_state.sync_now(&led, &lcol);
                                    }
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::LedOffInGame => {
                                    state.toggle_led_off_in_game();
                                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                }
                                SysMenuItem::ModsManager if action == InputAction::Confirm => {
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    let mut lines = vec![
                                        format!("已加载主题包：{} 个", state.themes.len()),
                                        format!("已发现核心 Mod：{} 个", state.core_mods.len()),
                                        format!("壁纸数量：{} 张 · 字体数量：{} 个", state.wallpapers.len(), state.fonts.len()),
                                    ];
                                    for m in state.core_mods.iter().take(5) {
                                        lines.push(format!("• {} ({})", m.entry.name, m.entry.platforms.join("/")));
                                    }
                                    state.info_modal = Some(("Mod 与扩展包".to_string(), lines));
                                }
                                SysMenuItem::RescanLibrary if action == InputAction::Confirm => {
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    state.apply_hot_reload(&base_platforms_path, &mut canvas);
                                    let total_games: usize =
                                        state.libraries.iter().map(|l| l.games.len()).sum();
                                    state.set_toast(format!(
                                        "扫描完成：{} 个平台 · {} 款游戏",
                                        state.libraries.len(),
                                        total_games
                                    ));
                                }
                                SysMenuItem::EmmcRomsHook if action == InputAction::Confirm => {
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    let status = state.emmc_hook_status;
                                    state.emmc_hook_modal = Some(EmmcHookModalState::new(false, status));
                                    spawn_emmc_hook_probe(&mut emmc_hook_probe_rx);
                                }
                                SysMenuItem::DateTime if action == InputAction::Confirm => {
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    state.info_modal = Some((
                                        "日期与时间".to_string(),
                                        vec![
                                            format!("当前系统时间：{}", sys.time_str),
                                            "连接 Wi-Fi 后由系统自动通过 NTP 同步时间".to_string(),
                                            "也可在 Web 管理后台校准时区与时间".to_string(),
                                        ],
                                    ));
                                }
                                SysMenuItem::Screenshots if action == InputAction::Confirm => {
                                    if state.open_screenshot_gallery() {
                                        trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    } else {
                                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                                    }
                                }
                                SysMenuItem::About if action == InputAction::Confirm => {
                                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                                    let web_s = state
                                        .web_listen_addr
                                        .as_deref()
                                        .map(|a| format!("http://{a}"))
                                        .unwrap_or_else(|| {
                                            if web_port.is_some() {
                                                "未联网（连接 Wi-Fi 后可用）".to_string()
                                            } else {
                                                "未启动".to_string()
                                            }
                                        });
                                    state.about_scroll = 0;
                                    state.info_modal = Some((
                                        "关于 FluxOS".to_string(),
                                        vec![
                                            format!("版本：FluxOS v{}", env!("CARGO_PKG_VERSION")),
                                            "平台：AISLPC Pocket AIS (RK3562 · 1024×768 4:3 · Mali-G52)".to_string(),
                                            format!("已识别平台：{} 个（支持 46 平台目录）", state.libraries.len()),
                                            format!("Web 管理后台：{web_s}"),
                                            "云存档：纯手动同步（长按 Y / START / Web 端触发，启动退出不阻塞）".to_string(),
                                        ],
                                    ));
                                }
                                _ => {}
                            }
                            let next_vis = state.sys_menu_visibility();
                            state.sys_menu.clamp_selection(next_vis, 7);
                        }
                    }
                    _ => {}
                }
                continue;
            }

            if state.show_grid {
                let count = state.grid_platforms().len();
                match action {
                    InputAction::Back | InputAction::PlatformMenu => {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                        state.show_grid = false;
                    }
                    InputAction::Menu => {
                        if bench_fps {
                            menu_open_latency_t0 = Some(Instant::now());
                        }
                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                        state.show_grid = false;
                        state.sys_menu.open_menu();
                    }
                    InputAction::ToggleTheme => {
                        trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                        state.show_grid = false;
                        state.search_modal = Some(SearchModalState::new());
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
                        state.grid_idx = grid_move_up(state.grid_idx, count, 3);
                        let c = state.grid_platforms()[state.grid_idx].led_color.clone();
                        led_state.set_color(&led, &c);
                    }
                    InputAction::Down if count > 0 => {
                        trigger_sfx(&state, &mut audio, SfxKind::Tick);
                        state.grid_idx = grid_move_down(state.grid_idx, count, 3);
                        let c = state.grid_platforms()[state.grid_idx].led_color.clone();
                        led_state.set_color(&led, &c);
                    }
                    InputAction::Confirm if count > 0 => {
                        trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                        let from_accent = state.current_display_accent(Instant::now());
                        let old_pos = state.platform_idx;
                        let mut transition_dir: Option<i8> = None;
                        let (chosen_id, chosen_name) = {
                            let gp = state.grid_platforms();
                            let chosen = gp[state.grid_idx];
                            (chosen.id.clone(), chosen.name.clone())
                        };
                        if state.is_virtual_tab() {
                            state.virtual_platform_filter = Some(chosen_id);
                            state.game_idx = 0;
                            state.game_scroll = 0;
                            state.cursor_y_anim = 0.0;
                            state.carousel_offset = 0.0;
                            state.cover_fade = 0.2;
                            state.reset_marquee();
                            state.set_toast(format!("已筛选平台: {chosen_name}（按 B 显示全部）"));
                            transition_dir = Some(1);
                        } else {
                            state.current_folder = None;
                            if let Some(pos) = state
                                .filtered_libraries()
                                .iter()
                                .position(|l| l.platform.id == chosen_id)
                            {
                                state.platform_idx = pos;
                                state.game_idx = 0;
                                state.game_scroll = 0;
                                state.cursor_y_anim = 0.0;
                                state.carousel_offset = 0.0;
                                state.cover_fade = 0.2;
                                state.reset_marquee();
                                if pos != old_pos {
                                    transition_dir = Some(if pos < old_pos { -1 } else { 1 });
                                }
                            } else {
                                state.set_toast(format!("{} 目录暂无 ROM", chosen_id.to_uppercase()));
                            }
                        }
                        state.show_grid = false;
                        state.remember_nav_state();
                        state.sync_wallpaper_for_active_platform();
                        if let Some(dir) = transition_dir {
                            state.start_page_transition(dir, from_accent);
                        }
                        let lcol = state.active_led_color().to_string();
                        led_state.set_color(&led, &lcol);
                        queue_async_theme_bgm(
                            &state,
                            &mut audio,
                            &mut boot_audio_rx,
                            audio_enabled,
                            true,
                            false,
                        );
                    }
                    _ => {}
                }
                continue;
            }

            // Main UI Screen Bindings:
            // BACK = Settings Menu, X = Search, Y (short) = Platform Grid, Y (long 1s) = Manual Cloud Sync,
            // SEL = Favorite, START = Core & Cloud Quick Modal
            match action {
                InputAction::Menu => {
                    if bench_fps {
                        menu_open_latency_t0 = Some(Instant::now());
                    }
                    trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                    state.sys_menu.open_menu();
                }
                InputAction::ToggleTheme => {
                    trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                    state.search_modal = Some(SearchModalState::new());
                }
                InputAction::Exit => {
                    if let Some(row) = state.active_selected_row() {
                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                        let show_bios = state.platform_supports_bios_option(&row.platform.id);
                        state.start_modal = Some(StartQuickModalState::new_with_bios(
                            row.platform,
                            Some(row.game),
                            show_bios,
                        ));
                    } else if let Some(lib) = state.active_library().cloned() {
                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                        let show_bios = state.platform_supports_bios_option(&lib.platform.id);
                        state.start_modal = Some(StartQuickModalState::new_with_bios(
                            lib.platform,
                            None,
                            show_bios,
                        ));
                    }
                }
                InputAction::CloudSync => {
                    let target = if let Some(row) = state.active_selected_row() {
                        Some((row.platform, Some(row.game.title)))
                    } else {
                        state
                            .active_library()
                            .cloned()
                            .map(|lib| (lib.platform, None))
                    };
                    if let Some((plat, title)) = target {
                        match state.start_manual_cloud_sync(&plat, title, ingame::saves_root_dir())
                        {
                            Ok(()) => trigger_sfx(&state, &mut audio, SfxKind::Confirm),
                            Err(err) => {
                                trigger_sfx(&state, &mut audio, SfxKind::Back);
                                state.set_toast(err);
                            }
                        }
                    } else {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                        state.set_toast("请先选择一个平台或游戏再同步云存档");
                    }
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
                    if state.open_game_switcher() {
                        trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                    } else {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                    }
                }
                InputAction::PlatformMenu => {
                    let initial_idx = {
                        let plats = state.grid_platforms();
                        if plats.is_empty() {
                            None
                        } else if state.is_virtual_tab() {
                            Some(
                                state
                                    .virtual_platform_filter
                                    .as_deref()
                                    .and_then(|pid| plats.iter().position(|p| p.id == pid))
                                    .unwrap_or(0),
                            )
                        } else {
                            Some(
                                state
                                    .active_library()
                                    .and_then(|lib| {
                                        plats.iter().position(|p| p.id == lib.platform.id)
                                    })
                                    .unwrap_or_else(|| {
                                        state.platform_idx.min(plats.len().saturating_sub(1))
                                    }),
                            )
                        }
                    };
                    if let Some(idx) = initial_idx {
                        trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                        state.show_grid = true;
                        state.grid_idx = idx;
                    } else {
                        trigger_sfx(&state, &mut audio, SfxKind::Back);
                        let msg = match state.current_category() {
                            CategoryTab::Favorite => "暂无已收藏的平台".to_string(),
                            CategoryTab::Recent => "暂无最近游玩的平台".to_string(),
                            cat => format!("「{}」分类暂无平台", cat.label()),
                        };
                        state.set_toast(msg);
                    }
                }
                InputAction::PrevCat => {
                    let tab_count = state.visible_tabs().len().max(1);
                    let from_accent = state.current_display_accent(Instant::now());
                    trigger_sfx(&state, &mut audio, SfxKind::Tick);
                    state.cat_idx = if state.cat_idx == 0 {
                        tab_count - 1
                    } else {
                        state.cat_idx - 1
                    };
                    state.platform_idx = 0;
                    state.current_folder = None;
                    state.virtual_platform_filter = None;
                    state.game_idx = 0;
                    state.game_scroll = 0;
                    state.cursor_y_anim = 0.0;
                    state.carousel_offset = 0.0;
                    state.cover_fade = 0.25;
                    state.reset_marquee();
                    state.remember_nav_state();
                    state.sync_wallpaper_for_active_platform();
                    if tab_count > 1 {
                        state.start_page_transition(-1, from_accent);
                    }
                    let lcol = state.active_led_color().to_string();
                    led_state.set_color(&led, &lcol);
                    queue_async_theme_bgm(
                        &state,
                        &mut audio,
                        &mut boot_audio_rx,
                        audio_enabled,
                        true,
                        false,
                    );
                }
                InputAction::NextCat => {
                    let tab_count = state.visible_tabs().len().max(1);
                    let from_accent = state.current_display_accent(Instant::now());
                    trigger_sfx(&state, &mut audio, SfxKind::Tick);
                    state.cat_idx = (state.cat_idx + 1) % tab_count;
                    state.platform_idx = 0;
                    state.current_folder = None;
                    state.virtual_platform_filter = None;
                    state.game_idx = 0;
                    state.game_scroll = 0;
                    state.cursor_y_anim = 0.0;
                    state.carousel_offset = 0.0;
                    state.cover_fade = 0.25;
                    state.reset_marquee();
                    state.remember_nav_state();
                    state.sync_wallpaper_for_active_platform();
                    if tab_count > 1 {
                        state.start_page_transition(1, from_accent);
                    }
                    let lcol = state.active_led_color().to_string();
                    led_state.set_color(&led, &lcol);
                    queue_async_theme_bgm(
                        &state,
                        &mut audio,
                        &mut boot_audio_rx,
                        audio_enabled,
                        true,
                        false,
                    );
                }
                InputAction::Left | InputAction::Right | InputAction::Up | InputAction::Down => {
                    let is_carousel = state.active_list_style() == ListStyle::Carousel;
                    // In horizontal Cover Gallery (Carousel), Left/Right glide across games
                    // while Up/Down switch platforms; in Vertical/Grid layouts, Up/Down move
                    // across games and Left/Right switch platforms.
                    let (switch_platform, dir): (bool, i8) = match (is_carousel, action) {
                        (true, InputAction::Left) => (false, -1),
                        (true, InputAction::Right) => (false, 1),
                        (true, InputAction::Up) => (true, -1),
                        (true, InputAction::Down) => (true, 1),
                        (false, InputAction::Left) => (true, -1),
                        (false, InputAction::Right) => (true, 1),
                        (false, InputAction::Up) => (false, -1),
                        (false, InputAction::Down) => (false, 1),
                        _ => unreachable!(),
                    };
                    if switch_platform {
                        let count = state.filtered_libraries().len();
                        if count > 0 {
                            let from_accent = state.current_display_accent(Instant::now());
                            trigger_sfx(&state, &mut audio, SfxKind::Tick);
                            state.platform_idx = if dir < 0 {
                                if state.platform_idx == 0 {
                                    count - 1
                                } else {
                                    state.platform_idx - 1
                                }
                            } else {
                                (state.platform_idx + 1) % count
                            };
                            state.current_folder = None;
                            state.game_idx = 0;
                            state.game_scroll = 0;
                            state.cursor_y_anim = 0.0;
                            state.carousel_offset = 0.0;
                            state.cover_fade = 0.25;
                            state.reset_marquee();
                            state.remember_nav_state();
                            state.sync_wallpaper_for_active_platform();
                            if count > 1 {
                                let axis = if is_carousel {
                                    TransitionAxis::Vertical
                                } else {
                                    TransitionAxis::Horizontal
                                };
                                state.start_page_transition_with_axis(dir, axis, from_accent);
                            }
                            let lcol = state.active_led_color().to_string();
                            led_state.set_color(&led, &lcol);
                            queue_async_theme_bgm(
                                &state,
                                &mut audio,
                                &mut boot_audio_rx,
                                audio_enabled,
                                true,
                                false,
                            );
                        }
                    } else {
                        let count = state.active_browse_len();
                        if count > 0 {
                            trigger_sfx(&state, &mut audio, SfxKind::Tick);
                            let prev_idx = state.game_idx;
                            let wrapped = count > 1
                                && ((dir < 0 && prev_idx == 0)
                                    || (dir > 0 && prev_idx + 1 >= count));
                            state.game_idx = if dir < 0 {
                                if prev_idx == 0 {
                                    count - 1
                                } else {
                                    prev_idx - 1
                                }
                            } else {
                                (prev_idx + 1) % count
                            };
                            state.sync_game_scroll();
                            if wrapped {
                                state.cursor_y_anim = visible_selected_row(&state) as f32;
                            }
                            if is_carousel && count > 1 {
                                state.nudge_carousel(dir as f32);
                            }
                            state.cover_fade = 0.35;
                            state.reset_marquee();
                            if state.is_virtual_tab() {
                                let lcol = state.active_led_color().to_string();
                                led_state.set_color(&led, &lcol);
                            }
                        }
                    }
                }
                InputAction::Home => {
                    if let Some(mut sess) = suspended_session.take() {
                        rom_warmer.cancel();
                        state.pause_cover_disk_writes();
                        trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                        apply_ingame_led_state(&led, &state.user_prefs, &sess.platform.led_color);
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
                        if let Some(launch_style) =
                            resolve_theme_launch_style(&state, LaunchTransitionStyle::HandheldLcd)
                        {
                            play_launch_transition_with_style(
                                sdl_slot.as_mut().unwrap(),
                                &mut canvas,
                                launch_style,
                                state.effective_anim_speed(),
                                LaunchTransitionDir::EnterGame,
                                state.current_display_accent(Instant::now()),
                                false,
                                Some(&|now| state.dynamic_bg_uniforms(now)),
                            );
                        }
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
                        if matches!(
                            run_res,
                            Ok(InGameExit::Shutdown | InGameExit::ShutdownKeepResume)
                        ) {
                            state.remember_nav_state();
                            state.flush_nav_prefs_if_due(Instant::now(), true);
                            if matches!(run_res, Ok(InGameExit::Shutdown)) {
                                clear_fast_resume(&default_fast_resume_dir());
                            }
                            drop(sess);
                            audio.pause_and_release();
                            drop(sdl_slot.take());
                            return Ok(());
                        }
                        finish_ingame_return(
                            run_res,
                            play_secs,
                            sess,
                            &mut suspended_session,
                            &mut state,
                            sdl_slot.as_mut().unwrap(),
                            &mut canvas,
                            &mut audio,
                            &sys,
                            &mut axis_state,
                            &mut led_throttler,
                            &mut led_state,
                            &led,
                            &mut dirty_frames,
                        );
                        menu_perf_ctx = None;
                        menu_anim_hold_until = None;
                        confirm_guard.arm(Instant::now(), 500);
                        if bench_fps {
                            post_exit_diag = Some((Instant::now(), false));
                        }
                    }
                }
                InputAction::Confirm => {
                    match state.active_selected_browse_item() {
                        Some(BrowseItem::Folder { rel_path, .. }) => {
                            trigger_sfx(&state, &mut audio, SfxKind::Confirm);
                            state.enter_folder(rel_path);
                        }
                        Some(BrowseItem::Game(row)) => {
                            rom_warmer.cancel();
                            if launch_or_resume_row(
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
                            )? {
                                return Ok(());
                            }
                            menu_perf_ctx = None;
                            menu_anim_hold_until = None;
                            confirm_guard.arm(Instant::now(), 500);
                            if bench_fps {
                                post_exit_diag = Some((Instant::now(), false));
                            }
                        }
                        None if !state.is_virtual_tab() => {
                            if state.grid_platforms().is_empty() {
                                trigger_sfx(&state, &mut audio, SfxKind::Back);
                                state.set_toast(format!(
                                    "「{}」分类暂无平台",
                                    state.current_category().label()
                                ));
                            } else {
                                trigger_sfx(&state, &mut audio, SfxKind::Toggle);
                                state.show_grid = true;
                                state.grid_idx = 0;
                            }
                        }
                        None => {}
                    }
                }
                InputAction::Back => {
                    if state.is_virtual_tab() && state.virtual_platform_filter.is_some() {
                        let from_accent = state.current_display_accent(Instant::now());
                        state.virtual_platform_filter = None;
                        state.game_idx = 0;
                        state.game_scroll = 0;
                        state.cursor_y_anim = 0.0;
                        state.carousel_offset = 0.0;
                        state.cover_fade = 0.25;
                        state.reset_marquee();
                        state.remember_nav_state();
                        state.start_page_transition(-1, from_accent);
                        let lcol = state.active_led_color().to_string();
                        led_state.set_color(&led, &lcol);
                        state.set_toast("已显示全部平台");
                    } else {
                        let _ = state.leave_folder();
                    }
                    trigger_sfx(&state, &mut audio, SfxKind::Back);
                }
                InputAction::Quit
                | InputAction::VolumeUp
                | InputAction::VolumeDown
                | InputAction::BrightnessUp
                | InputAction::BrightnessDown
                | InputAction::PowerButton
                | InputAction::PowerLongPress => {}
            }
        }

        let stall_action_ms = action_t0.elapsed().as_secs_f32() * 1000.0;
        let loop_ms = loop_t0.elapsed().as_secs_f32() * 1000.0;
        let stall_threshold_ms = if ui_loop_started_at.elapsed() < std::time::Duration::from_secs(8)
        {
            40.0
        } else {
            250.0
        };
        if !state.sleeping && loop_ms >= stall_threshold_ms && loop_ms < 5000.0 {
            if stall_render_ms >= 30.0 {
                let b = &stall_render_breakdown;
                eprintln!(
                    "FluxUI stall: {loop_ms:.0}ms (audio={stall_audio_ms:.0} prefs={stall_prefs_ms:.0} perf={stall_perf_ms:.0} render={stall_render_ms:.0}[bg={} top={} list={} stage={}(m={}/r={}/s={}) cov={}/{} rest={}] swap={stall_swap_ms:.0} poll={stall_poll_ms:.0} action={stall_action_ms:.0} queued_actions={queued_actions})",
                    b.bg_ms, b.topbar_ms, b.list_ms, b.stage_ms, b.stage_media_ms, b.stage_resume_ms, b.stage_spec_ms, b.cover_ms, b.cover_count, b.rest_ms
                );
            } else {
                eprintln!(
                    "FluxUI stall: {loop_ms:.0}ms (audio={stall_audio_ms:.0} prefs={stall_prefs_ms:.0} perf={stall_perf_ms:.0} render={stall_render_ms:.0} swap={stall_swap_ms:.0} poll={stall_poll_ms:.0} action={stall_action_ms:.0} queued_actions={queued_actions})"
                );
            }
        }
        if let Some(t0) = frame_started {
            let elapsed_us = t0.elapsed().as_micros() as u64;
            // With KMSDRM `SDL_GL_SetSwapInterval(1)` active, `eglSwapBuffers` paces to
            // hardware VOP2 vblank at exact 60.0 Hz once the 3-buffer swapchain fills.
            // Sleeping on top of VSync adds kernel timer-slack overshoot (~59.1 FPS idle)
            // and can push active frames past vblank into 30 FPS stalls. Only engage the
            // software 16.6ms pacer if >=4 consecutive frames finish in <6ms (VSync off).
            if elapsed_us < 6_000 {
                fast_swap_streak = fast_swap_streak.saturating_add(1);
            } else {
                fast_swap_streak = 0;
            }
            if fast_swap_streak >= 4 && elapsed_us < 16_600 {
                std::thread::sleep(std::time::Duration::from_micros(16_600 - elapsed_us));
            }
        } else if !animating && dirty_frames == 0 {
            fast_swap_streak = 0;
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
) -> Result<bool, String> {
    state.pause_cover_disk_writes();
    if suspended_session
        .as_ref()
        .is_some_and(|s| s.game.rom_path == row.game.rom_path)
    {
        if let Some(mut sess) = suspended_session.take() {
            trigger_sfx(state, audio, SfxKind::Confirm);
            apply_ingame_led_state(led, &state.user_prefs, &sess.platform.led_color);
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
            if let Some(launch_style) =
                resolve_theme_launch_style(state, LaunchTransitionStyle::HandheldLcd)
            {
                play_launch_transition_with_style(
                    sdl_slot.as_mut().unwrap(),
                    canvas,
                    launch_style,
                    state.effective_anim_speed(),
                    LaunchTransitionDir::EnterGame,
                    state.current_display_accent(Instant::now()),
                    false,
                    Some(&|now| state.dynamic_bg_uniforms(now)),
                );
            }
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
            if matches!(
                run_res,
                Ok(InGameExit::Shutdown | InGameExit::ShutdownKeepResume)
            ) {
                state.remember_nav_state();
                state.flush_nav_prefs_if_due(Instant::now(), true);
                if matches!(run_res, Ok(InGameExit::Shutdown)) {
                    clear_fast_resume(&default_fast_resume_dir());
                }
                drop(sess);
                audio.pause_and_release();
                drop(sdl_slot.take());
                return Ok(true);
            }
            finish_ingame_return(
                run_res,
                play_secs,
                sess,
                suspended_session,
                state,
                sdl_slot.as_mut().unwrap(),
                canvas,
                audio,
                sys,
                axis_state,
                led_throttler,
                led_state,
                led,
                dirty_frames,
            );
            return Ok(false);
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
        return Ok(false);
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
) -> Result<bool, String> {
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
        false,
    )
}

/// Phase 2 `HW_RENDER` hook: cores requiring main-thread EGL/GLES3 context creation during
/// `retro_load_game` return `true` here so loading runs synchronously on the UI thread.
fn core_requires_main_thread_load(core_name: &str) -> bool {
    let lower = core_name.to_ascii_lowercase();
    lower.contains("flycast")
        || lower.contains("mupen64plus_next")
        || lower.contains("parallel_n64")
        || lower.contains("yabasanshiro")
        || lower.contains("ppsspp")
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
    ignore_bios_alert: bool,
) -> Result<bool, String> {
    state.pause_cover_disk_writes();
    if platform.id.eq_ignore_ascii_case("ports")
        && !flux_core::is_portmaster_installed(Some(&state.games_dir))
    {
        trigger_sfx(state, audio, SfxKind::Back);
        let web_url = state
            .web_listen_addr
            .as_deref()
            .map(|a| format!("http://{a}"))
            .unwrap_or_else(|| "http://<设备IP>:8080（请先连接 Wi-Fi）".to_string());
        state.info_modal = Some((
            "未检测到 PortMaster 运行环境".to_string(),
            vec![
                "当前 TF 卡尚未安装 PortMaster，无法启动 Ports 移植游戏。".to_string(),
                "请用手机或电脑浏览器打开 Web 管理页一键在线安装：".to_string(),
                format!("1. 访问：{web_url}"),
                "2. 进入「运维与文件」->「PortMaster」卡片".to_string(),
                "3. 点击「一键在线安装 PortMaster」（自动适配 1024×768 与按键）".to_string(),
                "安装完成后掌机会自动刷新，即可正常启动 Ports 游戏。".to_string(),
            ],
        ));
        *dirty_frames = 2;
        return Ok(false);
    }

    if !fast_resume_mode && !ignore_bios_alert {
        let bios_dir = flux_core::resolve_bios_dir_from_games(&state.games_dir);
        let report = flux_core::inspect_platform_bios(&bios_dir, &platform.id);
        if report.needs_launch_alert() {
            trigger_sfx(state, audio, SfxKind::Back);
            let web_url = state
                .web_listen_addr
                .as_deref()
                .map(|a| format!("http://{a}"));
            state.bios_alert_modal = Some(BiosAlertModalState::new(
                platform.clone(),
                game.clone(),
                report,
                bios_dir,
                web_url,
                skip_auto_load,
            ));
            *dirty_frames = 2;
            return Ok(false);
        }
    }

    if let Some(old) = suspended_session.take() {
        persist_sram_for_suspended(&old);
        drop(old);
        state.suspended_game = None;
    }

    audio.stop_bgm();
    let core_mod = state
        .resolved_game_core_mod(&platform.id, &game.rom_path)
        .cloned();
    let platform_perf_hint = platform
        .perf_profile
        .as_deref()
        .and_then(flux_mod::PerfProfile::from_str_opt);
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
    let mut direct_platform = launch_platform.clone();
    if core_mod.is_none()
        && matches!(
            direct_platform.runner,
            RunnerKind::EmmcBridge | RunnerKind::Retroarch
        )
    {
        let mut dirs: Vec<std::path::PathBuf> =
            Vec::with_capacity(flux_libretro::DEFAULT_CORE_SEARCH_DIRS.len() + 1);
        if let Some(custom) = std::env::var_os("FLUXUI_CORES_DIR") {
            if !custom.is_empty() {
                dirs.push(std::path::PathBuf::from(custom));
            }
        }
        for d in flux_libretro::DEFAULT_CORE_SEARCH_DIRS {
            let pb = std::path::PathBuf::from(d);
            if !dirs.contains(&pb) {
                dirs.push(pb);
            }
        }
        if let Some(tf_so) = ingame::resolve_optional_tf_direct_core(&platform.id, &dirs) {
            direct_platform.runner = RunnerKind::Retroarch;
            direct_platform.core = tf_so.to_string_lossy().into_owned();
        }
    }
    let try_direct = direct_platform.runner == RunnerKind::Retroarch
        && core_mod
            .as_ref()
            .is_none_or(|m| m.entry.runner == CoreRunnerPreference::Direct);

    // Boost CPU/GPU to Max (2016 MHz on RK3562) during in-process core/ROM loading to speed up
    // large archive decompression and decryption; restored to `InGame` right after load finishes.
    let initial_perf_ctx = if try_direct {
        hwctrl::PerfContext::GameLoad
    } else {
        hwctrl::PerfContext::InGame
    };
    let game_perf_ov = state
        .user_prefs
        .game_perf_override(&game.rom_path.to_string_lossy());
    hwctrl::apply_perf_profile_for_game_with_hint(
        state.user_prefs.perf_profile,
        state.user_prefs.platform_perf_override(&platform.id),
        game_perf_ov,
        platform_perf_hint,
        &platform.id,
        initial_perf_ctx,
    );

    // Pre-capture the main UI once and clone cover once so launch animations run at solid 60fps.
    let anim_speed = state.effective_anim_speed();
    let total_ms = if fast_resume_mode {
        0
    } else {
        launch_duration_ms(anim_speed)
    };
    let origin_rect = if state.active_list_style() == ListStyle::Carousel {
        GALLERY_CENTER_RECT
    } else {
        RIGHT_STAGE_RECT
    };
    let theme_snapshot = state.effective_theme();
    let cover_owned = game
        .cover_path
        .as_deref()
        .and_then(|cp| state.get_cover(cp))
        .cloned();
    let base_pixels = if total_ms > 0 {
        state.hide_selected_cover_for_launch = true;
        render_frame(canvas, state, sys);
        state.hide_selected_cover_for_launch = false;
        canvas.pixels.clone()
    } else {
        Vec::new()
    };

    // Play media-tailored launch SFX (linkslot-inspired cart insertion / arcade coin / disc spin)
    let launch_sfx = match platform.media_type {
        MediaType::Cart => SfxKind::CartInsert,
        MediaType::Arcade => SfxKind::ArcadeCoin,
        MediaType::Disc => SfxKind::DiscSpin,
    };
    trigger_sfx(state, audio, launch_sfx);

    // Unified background core loading for all `try_direct` media types (`Disc` / `Arcade` / `Cart`).
    // Short loads complete within `total_ms` with zero extra delay; long loads seamlessly enter a
    // 60 FPS keep-alive pulse with peak-aligned LED breathing-to-solid and a 450ms status pill.
    let spawn_bg_load =
        try_direct && !core_requires_main_thread_load(&direct_platform.core) && total_ms > 0;
    let launch_render_scale = state
        .user_prefs
        .effective_render_scale(&direct_platform.id, Some(&game.rom_path.to_string_lossy()))
        .multiplier();
    let launch_bios_boot_anim = state.user_prefs.bios_boot_anim;
    let launch_bios_file = state
        .user_prefs
        .effective_platform_bios_file(&direct_platform.id)
        .map(str::to_string);
    let load_rx = if spawn_bg_load {
        let lp_bg = direct_platform.clone();
        let game_bg = game.clone();
        let cm_bg = core_mod.clone();
        let bios_file_bg = launch_bios_file.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let t0 = Instant::now();
            let res = try_load_direct_core_with_hw_scale_and_bios(
                &lp_bg,
                &game_bg,
                cm_bg.as_ref(),
                None,
                launch_render_scale,
                launch_bios_boot_anim,
                bios_file_bg.as_deref(),
            );
            let load_ms = t0.elapsed().as_millis() as u64;
            let (gov, mhz) = hwctrl::read_cpu_freq_info();
            let _ = tx.send((res, load_ms, gov, mhz));
        });
        Some(rx)
    } else {
        None
    };

    let mut preloaded_direct: Option<(
        Result<flux_libretro::LibretroCore, flux_libretro::LoadError>,
        u64,
        String,
        Option<u32>,
    )> = None;
    let led_on = led.is_enabled();
    let target_bri = led.user_brightness().clamp(1, 4);

    if platform.media_type == MediaType::Disc && spawn_bg_load {
        let rx = load_rx.as_ref().unwrap();
        if led_on {
            led.mode(&plan.led_color);
        }
        // Start breathing at peak (PI) so initial transition from menu solid LED is seamless.
        let mut breath_phase = std::f32::consts::PI;
        let mut last_bri: u8 = target_bri;
        let mut angle_rad: f32 = 0.0;
        let spin_start = Instant::now();
        let mut last_frame = spin_start;
        let mut load_done_at: Option<Instant> = None;

        loop {
            let frame_t0 = Instant::now();
            let dt = frame_t0
                .duration_since(last_frame)
                .as_secs_f32()
                .clamp(0.004, 0.05);
            last_frame = frame_t0;

            let elapsed_ms = spin_start.elapsed().as_millis() as u64;
            let elapsed_secs = elapsed_ms as f32 / 1000.0;
            let intro_p = (elapsed_secs / 0.22).clamp(0.0, 1.0);
            let omega = 2.4 + 5.6 * intro_p;
            angle_rad = (angle_rad + omega * dt) % std::f32::consts::TAU;

            if preloaded_direct.is_none() {
                if let Ok(payload) = rx.try_recv() {
                    preloaded_direct = Some(payload);
                    load_done_at = Some(Instant::now());
                }
            }

            if led_on && !led.is_animated() && target_bri > 1 {
                let speed = if load_done_at.is_some() { 4.2 } else { 2.85 };
                breath_phase = (breath_phase + speed * dt).rem_euclid(std::f32::consts::TAU);
                let wave = 0.5 - 0.5 * breath_phase.cos();
                let bri = (1.0 + wave * (target_bri - 1) as f32).round() as u8;
                if bri != last_bri {
                    led.brightness(bri);
                    last_bri = bri;
                }
            }

            render_disc_spin_frame_with_status_from_rect(
                canvas,
                &base_pixels,
                &theme_snapshot,
                platform,
                &game.title,
                cover_owned.as_ref(),
                origin_rect,
                intro_p,
                angle_rad,
                elapsed_ms,
            );
            let _ = sdl_slot.as_mut().unwrap().present(&canvas.pixels);

            if let Some(done_t) = load_done_at {
                let near_peak = !led_on
                    || led.is_animated()
                    || target_bri <= 1
                    || last_bri >= target_bri
                    || (breath_phase - std::f32::consts::PI).abs() < 0.20
                    || done_t.elapsed().as_millis() >= 1400;
                if intro_p >= 1.0 && near_peak {
                    if led_on {
                        led.mode(&plan.led_color);
                        led.brightness(target_bri);
                    }
                    break;
                }
            }

            let elapsed_us = frame_t0.elapsed().as_micros() as u64;
            if elapsed_us < 16_600 {
                std::thread::sleep(std::time::Duration::from_micros(16_600 - elapsed_us));
            }
        }
    } else if total_ms > 0 {
        let start = Instant::now();
        let mut beat_sent = false;
        let cover_pres = state.user_prefs.cover_presentation;
        let handoff_cap = if !fast_resume_mode && launch_transition_duration_ms(anim_speed) > 0 {
            match platform.media_type {
                MediaType::Arcade => 0.76,
                MediaType::Cart | MediaType::Disc => 0.82,
            }
        } else {
            1.0
        };
        loop {
            let frame_t0 = Instant::now();
            let elapsed = start.elapsed().as_millis() as u64;
            let p = (elapsed as f32 / total_ms as f32).min(1.0);
            if let Some(ref rx) = load_rx {
                if preloaded_direct.is_none() {
                    if let Ok(payload) = rx.try_recv() {
                        preloaded_direct = Some(payload);
                    }
                }
            }
            if !beat_sent && p >= 0.42 {
                led.beat(4, &plan.led_color);
                beat_sent = true;
            }
            // If a cartridge ROM is still loading past the connector catch, hold right at the catch
            // position so transitioning into the keep-alive pulse is visually seamless.
            let render_p = if spawn_bg_load
                && preloaded_direct.is_none()
                && platform.media_type == MediaType::Cart
                && p > 0.50
            {
                0.50
            } else {
                p * handoff_cap
            };
            render_launch_fx_from_rect(
                canvas,
                &base_pixels,
                &theme_snapshot,
                platform,
                &game.title,
                cover_owned.as_ref(),
                cover_pres,
                origin_rect,
                render_p,
            );
            let _ = sdl_slot.as_mut().unwrap().present(&canvas.pixels);
            if elapsed >= total_ms {
                break;
            }
            let elapsed_us = frame_t0.elapsed().as_micros() as u64;
            if elapsed_us < 16_600 {
                std::thread::sleep(std::time::Duration::from_micros(16_600 - elapsed_us));
            }
        }

        // Long-load keep-alive phase for `Arcade` / `Cart` (and modern Ports if ever direct):
        // stay at 60 FPS with breathing glow + peak-aligned LED breathing + 450ms status pill.
        if let Some(ref rx) = load_rx {
            if preloaded_direct.is_none() {
                if led_on {
                    led.mode(&plan.led_color);
                }
                let mut breath_phase = std::f32::consts::PI;
                let mut last_bri: u8 = target_bri;
                let mut last_frame = Instant::now();
                let mut load_done_at: Option<Instant> = None;

                loop {
                    let frame_t0 = Instant::now();
                    let dt = frame_t0
                        .duration_since(last_frame)
                        .as_secs_f32()
                        .clamp(0.004, 0.05);
                    last_frame = frame_t0;
                    let total_elapsed_ms = start.elapsed().as_millis() as u64;

                    if preloaded_direct.is_none() {
                        if let Ok(payload) = rx.try_recv() {
                            preloaded_direct = Some(payload);
                            load_done_at = Some(Instant::now());
                        }
                    }

                    let speed = if load_done_at.is_some() { 4.2 } else { 2.85 };
                    breath_phase = (breath_phase + speed * dt).rem_euclid(std::f32::consts::TAU);
                    if led_on && !led.is_animated() && target_bri > 1 {
                        let wave = 0.5 - 0.5 * breath_phase.cos();
                        let bri = (1.0 + wave * (target_bri - 1) as f32).round() as u8;
                        if bri != last_bri {
                            led.brightness(bri);
                            last_bri = bri;
                        }
                    }

                    render_load_keepalive_frame_from_rect(
                        canvas,
                        &base_pixels,
                        &theme_snapshot,
                        platform,
                        &game.title,
                        cover_owned.as_ref(),
                        cover_pres,
                        origin_rect,
                        breath_phase,
                        total_elapsed_ms,
                    );
                    let _ = sdl_slot.as_mut().unwrap().present(&canvas.pixels);

                    if let Some(done_t) = load_done_at {
                        let near_peak = !led_on
                            || led.is_animated()
                            || target_bri <= 1
                            || last_bri >= target_bri
                            || (breath_phase - std::f32::consts::PI).abs() < 0.20
                            || done_t.elapsed().as_millis() >= 1400;
                        if near_peak {
                            if led_on {
                                led.mode(&plan.led_color);
                                led.brightness(target_bri);
                            }
                            break;
                        }
                    }

                    let elapsed_us = frame_t0.elapsed().as_micros() as u64;
                    if elapsed_us < 16_600 {
                        std::thread::sleep(std::time::Duration::from_micros(16_600 - elapsed_us));
                    }
                }
            }
        }
    } else {
        led.beat(4, &plan.led_color);
    }

    if try_direct {
        let (load_res, load_ms, load_gov, load_mhz) = preloaded_direct.unwrap_or_else(|| {
            let t0 = Instant::now();
            let hw_host = sdl_slot.as_ref().map(SdlVideo::hw_render_host);
            let res = try_load_direct_core_with_hw_scale_and_bios(
                &direct_platform,
                game,
                core_mod.as_ref(),
                hw_host,
                launch_render_scale,
                launch_bios_boot_anim,
                launch_bios_file.as_deref(),
            );
            let ms = t0.elapsed().as_millis() as u64;
            let (gov, mhz) = hwctrl::read_cpu_freq_info();
            (res, ms, gov, mhz)
        });
        match load_res {
            Ok(mut core) => {
                eprintln!(
                    "FluxUI direct libretro load ok [{} / {}] rom='{}' in {}ms (cpu={} {:?}MHz, async={})",
                    direct_platform.id,
                    direct_platform.core,
                    game.rom_path.display(),
                    load_ms,
                    load_gov,
                    load_mhz,
                    spawn_bg_load
                );
                let play_start = Instant::now();
                let _ = flux_core::save_fast_resume(
                    &default_fast_resume_dir(),
                    &FastResumeEntry::new(&platform.id, &game.rom_path, &game.title, "direct"),
                );

                // Overlap `.resume.state` deserialization + silent first-frame prewarm with the
                // dim-out transition (`Full` 200ms / `Fast` 140ms) while keeping `GameLoad` (2016 MHz)
                // active, so the open-screen CRT/LCD animation starts on a ready frame with 0ms stall.
                let can_prewarm = !core_requires_main_thread_load(&direct_platform.core)
                    && !fast_resume_mode
                    && launch_transition_duration_ms(anim_speed) > 0;
                let (core, prewarmed) = if can_prewarm {
                    let prewarm_saves_root = saves_root_dir();
                    let prewarm_platform_id = platform.id.clone();
                    let prewarm_rom_path = game.rom_path.clone();
                    let resume_path = if !skip_auto_load
                        && state.user_prefs.effective_auto_load_state(&platform.id)
                    {
                        Some(rom_resume_state_path(
                            &prewarm_saves_root,
                            &prewarm_platform_id,
                            &prewarm_rom_path,
                        ))
                    } else {
                        None
                    };
                    let prewarm_handle = std::thread::spawn(move || {
                        let pw = prewarm_direct_core(
                            &mut core,
                            resume_path.as_deref(),
                            &prewarm_saves_root,
                            &prewarm_platform_id,
                            &prewarm_rom_path,
                        );
                        (core, pw)
                    });
                    let dim_t0 = Instant::now();
                    if let Some(launch_style) =
                        resolve_theme_launch_style(state, LaunchTransitionStyle::HandheldLcd)
                    {
                        play_launch_transition_with_duration_ms(
                            sdl_slot.as_mut().unwrap(),
                            canvas,
                            launch_style,
                            launch_dim_out_duration_ms(anim_speed),
                            LaunchTransitionDir::EnterGame,
                            state.current_display_accent(Instant::now()),
                            false,
                            Some(&|now| state.dynamic_bg_uniforms(now)),
                        );
                    }
                    let dim_ms = dim_t0.elapsed().as_millis() as u64;
                    let join_t0 = Instant::now();
                    let (core, pw) = match prewarm_handle.join() {
                        Ok(pair) => pair,
                        Err(_) => {
                            hwctrl::apply_perf_profile_for_platform_with_hint(
                                state.user_prefs.perf_profile,
                                state.user_prefs.platform_perf.get(&platform.id).copied(),
                                platform_perf_hint,
                                &platform.id,
                                hwctrl::PerfContext::Menu,
                            );
                            return Err("FluxUI prewarm thread panicked".to_string());
                        }
                    };
                    let wait_after_dim_ms = join_t0.elapsed().as_millis() as u64;
                    eprintln!(
                        "FluxUI prewarm [{}]: prewarm_ms={}ms auto_load_ms={:?}ms dim_ms={}ms wait_after_dim_ms={}ms frame_ready={}",
                        launch_platform.id,
                        pw.prewarm_ms,
                        pw.auto_load_ms,
                        dim_ms,
                        wait_after_dim_ms,
                        pw.first_frame_ready
                    );
                    (core, Some(pw))
                } else {
                    if !fast_resume_mode {
                        if let Some(launch_style) =
                            resolve_theme_launch_style(state, LaunchTransitionStyle::HandheldLcd)
                        {
                            play_launch_transition_with_duration_ms(
                                sdl_slot.as_mut().unwrap(),
                                canvas,
                                launch_style,
                                launch_dim_out_duration_ms(anim_speed),
                                LaunchTransitionDir::EnterGame,
                                state.current_display_accent(Instant::now()),
                                false,
                                Some(&|now| state.dynamic_bg_uniforms(now)),
                            );
                        }
                    }
                    (core, None)
                };

                // Drop from `GameLoad` (2016 MHz) back to the game/platform's `InGame` profile once
                // core loading and prewarm (`.resume.state` + first frame) are complete.
                hwctrl::apply_perf_profile_for_game_with_hint(
                    state.user_prefs.perf_profile,
                    state.user_prefs.platform_perf_override(&platform.id),
                    state.user_prefs.game_perf_override(&game.rom_path.to_string_lossy()),
                    platform_perf_hint,
                    &platform.id,
                    hwctrl::PerfContext::InGame,
                );

                let mut sess = SuspendedSession {
                    platform: direct_platform.clone(),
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
                apply_ingame_led_state(led, &state.user_prefs, &plan.led_color);
                let run_res = run_ingame_loop_with_prewarm(
                    sdl_slot.as_mut().unwrap(),
                    canvas,
                    audio,
                    state,
                    &sess.platform,
                    &sess.game,
                    &mut sess.core,
                    &mut sess.session,
                    prewarmed,
                );
                let play_secs = play_start.elapsed().as_secs();
                if matches!(
                    run_res,
                    Ok(InGameExit::Shutdown | InGameExit::ShutdownKeepResume)
                ) {
                    state.remember_nav_state();
                    state.flush_nav_prefs_if_due(Instant::now(), true);
                    if matches!(run_res, Ok(InGameExit::Shutdown)) {
                        clear_fast_resume(&default_fast_resume_dir());
                    }
                    drop(sess);
                    audio.pause_and_release();
                    drop(sdl_slot.take());
                    return Ok(true);
                }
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
                    canvas,
                    audio,
                    sys,
                    axis_state,
                    led_throttler,
                    led_state,
                    led,
                    dirty_frames,
                );
                return Ok(false);
            }
            Err(err) => {
                hwctrl::apply_perf_profile_for_game_with_hint(
                    state.user_prefs.perf_profile,
                    state.user_prefs.platform_perf_override(&platform.id),
                    state.user_prefs.game_perf_override(&game.rom_path.to_string_lossy()),
                    platform_perf_hint,
                    &platform.id,
                    hwctrl::PerfContext::InGame,
                );
                // Hook point for future missing/invalid BIOS modal alert before RetroArch fallback.
                eprintln!(
                    "FluxUI direct libretro unavailable [{} / {}] rom='{}' in {}ms (cpu={} {:?}MHz, async={}): {err}; falling back to {}",
                    direct_platform.id,
                    direct_platform.core,
                    game.rom_path.display(),
                    load_ms,
                    load_gov,
                    load_mhz,
                    spawn_bg_load,
                    if launch_platform.runner == RunnerKind::EmmcBridge {
                        "standalone emmc_bridge"
                    } else {
                        "RetroArch"
                    }
                );
            }
        }
    }

    if !fast_resume_mode {
        if let Some(launch_style) =
            resolve_theme_launch_style(state, LaunchTransitionStyle::HandheldLcd)
        {
            play_launch_transition_with_style(
                sdl_slot.as_mut().unwrap(),
                canvas,
                launch_style,
                anim_speed,
                LaunchTransitionDir::EnterGame,
                state.current_display_accent(Instant::now()),
                false,
                Some(&|now| state.dynamic_bg_uniforms(now)),
            );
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
    let vol_watcher = crate::sdl2::evdev::InGameVolumeWatcher::start(
        state.system_volume,
        state.user_prefs.effective_brightness_pct(),
        &state.user_prefs.hotkeys.modifiers,
    );
    let force_exit = vol_watcher.force_exit_flag();
    let play_start = Instant::now();
    let bezel_png = if state.user_prefs.bezel_enabled {
        let mod_root = state.themes[state.theme_idx].root_dir.as_deref();
        let aspect_mode = AspectMode::from_str_lossy(
            state.user_prefs.effective_aspect_mode_str(&platform.id),
        );
        ingame::find_bezel_path_for_aspect(
            &ingame::default_bezels_dir(),
            mod_root,
            &platform.id,
            &game.rom_path,
            state.user_prefs.effective_platform_bezel(&platform.id),
            aspect_mode,
        )
    } else {
        None
    };
    let overlay_path = if launch_platform.runner == RunnerKind::Retroarch {
        bezel_png
            .as_deref()
            .and_then(flux_core::launcher::ensure_bezel_overlay_cfg)
            .and_then(|cfg| flux_core::launcher::map_host_bezel_to_chroot(&cfg))
    } else {
        None
    };
    const HOST_STAGED_WAYLAND_BEZEL_RAW: &str = "/tmp/fluxui-wayland-bezel.rgba";
    let (wayland_bezel_raw, wayland_bezel_hole) = if launch_platform.wayland {
        let staged = PathBuf::from(HOST_STAGED_WAYLAND_BEZEL_RAW);
        if let Some(png) = bezel_png.as_deref() {
            match ingame::prepare_wayland_bezel_raw(png, &staged) {
                Ok(hole) => (
                    Some(staged),
                    hole.map(|h| WaylandBezelHole {
                        x: h.x,
                        y: h.y,
                        w: h.w,
                        h: h.h,
                        canvas_w: h.canvas_w,
                        canvas_h: h.canvas_h,
                    }),
                ),
                Err(err) => {
                    eprintln!("FluxUI wayland bezel prepare warning: {err}");
                    let _ = std::fs::remove_file(&staged);
                    (None, None)
                }
            }
        } else {
            let _ = std::fs::remove_file(&staged);
            (None, None)
        }
    } else {
        (None, None)
    };
    let ra_saves_root = saves_root_dir();
    let ra_auto_state_path =
        flux_core::retroarch_auto_state_path(&ra_saves_root, &platform.id, &game.rom_path);
    let ra_auto_save = state.user_prefs.effective_auto_save_state(&platform.id);
    let mut ra_auto_load =
        !skip_auto_load && state.user_prefs.effective_auto_load_state(&platform.id);
    if launch_platform.runner == RunnerKind::Retroarch
        && ra_auto_load
        && ra_auto_state_path.is_file()
    {
        if let flux_core::ResumeGuardDecision::SkipBatterySaveChanged { reason } =
            flux_core::verify_resume_guard(
                &ra_auto_state_path,
                &ra_saves_root,
                &platform.id,
                &game.rom_path,
            )
        {
            eprintln!(
                "FluxUI RetroArch: auto-load state.auto blocked by save guard ({reason}); starting from battery save"
            );
            ra_auto_load = false;
        }
    }
    let auto_state_opts = RetroarchAutoStateOpts {
        auto_save: ra_auto_save,
        auto_load: ra_auto_load,
        overlay_path,
        wayland_bezel_raw,
        wayland_bezel_hole,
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
    apply_ingame_led_state(led, &state.user_prefs, &plan.led_color);
    if state.user_prefs.auto_refresh_rate {
        let _ = hwctrl::apply_panel_refresh_for_game(&platform.id, &game.rom_path, None);
    }
    let res = execute_launch_plan_cancellable_with_opts(
        &plan,
        &NoopCloudHook,
        Some(&force_exit),
        auto_state_opts,
    );
    if launch_platform.runner == RunnerKind::Retroarch
        && ra_auto_save
        && ra_auto_state_path.is_file()
    {
        if let Err(err) = flux_core::write_resume_guard(
            &ra_auto_state_path,
            &ra_saves_root,
            &platform.id,
            &game.rom_path,
        ) {
            eprintln!("FluxUI RetroArch: write resume guard warning: {err}");
        }
    }
    hwctrl::reset_panel_refresh();
    if fast_resume_mode {
        clear_attempting(&default_fast_resume_dir());
    }
    clear_fast_resume(&default_fast_resume_dir());
    let play_secs = play_start.elapsed().as_secs();
    let (final_vol, final_bri) = vol_watcher.stop();
    state.system_volume = final_vol;
    if state.user_prefs.effective_brightness_pct() != final_bri {
        state.user_prefs.brightness_pct = Some(final_bri);
        state.save_user_prefs();
    }
    std::thread::sleep(std::time::Duration::from_millis(60));
    clear_linux_fb0();
    *sdl_slot = Some(SdlVideo::open("FluxOS", SCREEN_W as i32, SCREEN_H as i32)?);
    sdl_slot
        .as_mut()
        .unwrap()
        .set_dpad_debounce(state.user_prefs.dpad_debounce);
    sdl_slot
        .as_mut()
        .unwrap()
        .set_trigger_digital(state.user_prefs.trigger_digital);
    sdl_slot
        .as_mut()
        .unwrap()
        .set_stick_calibration(crate::sdl2::StickCalibration {
            deadzone_pct: state.user_prefs.stick_deadzone_pct,
            center_lx: state.user_prefs.stick_cal_lx,
            center_ly: state.user_prefs.stick_cal_ly,
            center_rx: state.user_prefs.stick_cal_rx,
            center_ry: state.user_prefs.stick_cal_ry,
        });
    sdl_slot
        .as_mut()
        .unwrap()
        .set_hotkey_modifiers(&state.user_prefs.hotkeys.modifiers);
    sdl_slot
        .as_mut()
        .unwrap()
        .set_display_color(state.display_color_uniforms(None));
    hwctrl::apply_perf_profile_for_context(state.user_prefs.perf_profile, None, hwctrl::PerfContext::MenuAnim);
    state.selected_resume_cache = None;
    state.spawn_resume_state_scan();
    audio.resume();
    sync_theme_bgm(state, audio);
    led_throttler.reset();
    *dirty_frames = 2;
    let lcol = state.active_led_color().to_string();
    restore_menu_led_state(led, led_state, &state.user_prefs, &lcol);
    state.record_play_session(&platform.id, game, play_secs);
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
    // Flush stale emulator inputs before the main UI fades in; do not drain again after
    // the transition so Menu/paging presses while the exit toast is visible take effect immediately.
    sdl_slot.as_mut().unwrap().drain_inputs(axis_state, 0);
    let exit_anim_speed = state.effective_anim_speed();
    let exit_dur_ms = launch_transition_duration_ms(exit_anim_speed) / 2;
    if exit_dur_ms > 0 {
        if let Some(launch_style) =
            resolve_theme_launch_style(state, LaunchTransitionStyle::HandheldLcd)
        {
            render_frame(canvas, state, sys);
            play_launch_transition_with_duration_ms(
                sdl_slot.as_mut().unwrap(),
                canvas,
                launch_style,
                exit_dur_ms,
                menu_return_transition_dir(launch_style),
                state.current_display_accent(Instant::now()),
                true,
                Some(&|now| state.dynamic_bg_uniforms(now)),
            );
        }
    }
    let post_ctx = if state.dynamic_bg_uniforms(Instant::now()).is_active() {
        hwctrl::PerfContext::MenuDynamic
    } else {
        hwctrl::PerfContext::Menu
    };
    hwctrl::apply_perf_profile_for_context(state.user_prefs.perf_profile, None, post_ctx);
    Ok(false)
}

fn resolve_theme_launch_style(
    state: &AppState,
    fallback: LaunchTransitionStyle,
) -> Option<LaunchTransitionStyle> {
    match state.theme().effective_motion().launch_transition {
        flux_mod::LaunchTransitionPref::Auto => Some(fallback),
        flux_mod::LaunchTransitionPref::Crt => Some(LaunchTransitionStyle::Crt),
        flux_mod::LaunchTransitionPref::Lcd | flux_mod::LaunchTransitionPref::Fade => {
            Some(LaunchTransitionStyle::HandheldLcd)
        }
        flux_mod::LaunchTransitionPref::None => None,
    }
}

const BOOT_PERF_MIN_HOLD_SECS: u64 = 12;
const BOOT_PERF_MAX_HOLD_SECS: u64 = 30;
const MENU_ANIM_BOOST_HOLD_MS: u64 = 2000;

fn select_menu_perf_context(
    interactive_animating: bool,
    hold_active: bool,
    ambient_or_dynamic_active: bool,
) -> hwctrl::PerfContext {
    if interactive_animating || hold_active {
        hwctrl::PerfContext::MenuAnim
    } else if ambient_or_dynamic_active {
        hwctrl::PerfContext::MenuDynamic
    } else {
        hwctrl::PerfContext::Menu
    }
}

fn menu_return_transition_dir(style: LaunchTransitionStyle) -> LaunchTransitionDir {
    match style {
        LaunchTransitionStyle::Crt => LaunchTransitionDir::EnterGame,
        LaunchTransitionStyle::HandheldLcd => LaunchTransitionDir::ExitGame,
    }
}

/// Play a CRT or Handheld LCD transition using the current `canvas.pixels` as the snapshot.
/// When `warmup_black` is `true`, flushes one pure-black frame before starting the animation
/// timer so KMSDRM mode-set latency never consumes the fade-in / power-ON window.
#[allow(clippy::too_many_arguments)]
pub(super) fn play_launch_transition_with_style(
    sdl: &mut SdlVideo,
    canvas: &mut Canvas,
    style: LaunchTransitionStyle,
    anim_speed: AnimationSpeed,
    dir: LaunchTransitionDir,
    accent: u32,
    warmup_black: bool,
    bg_fn: Option<&dyn Fn(Instant) -> crate::sdl2::DynamicBgUniforms>,
) {
    play_launch_transition_with_duration_ms_rotated(
        sdl,
        canvas,
        style,
        launch_transition_duration_ms(anim_speed),
        dir,
        accent,
        warmup_black,
        false,
        bg_fn,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn play_launch_transition_with_style_rotated(
    sdl: &mut SdlVideo,
    canvas: &mut Canvas,
    style: LaunchTransitionStyle,
    anim_speed: AnimationSpeed,
    dir: LaunchTransitionDir,
    accent: u32,
    warmup_black: bool,
    tate_ccw90: bool,
) {
    play_launch_transition_with_duration_ms_rotated(
        sdl,
        canvas,
        style,
        launch_transition_duration_ms(anim_speed),
        dir,
        accent,
        warmup_black,
        tate_ccw90,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn play_launch_transition_with_duration_ms(
    sdl: &mut SdlVideo,
    canvas: &mut Canvas,
    style: LaunchTransitionStyle,
    duration_ms: u32,
    dir: LaunchTransitionDir,
    accent: u32,
    warmup_black: bool,
    bg_fn: Option<&dyn Fn(Instant) -> crate::sdl2::DynamicBgUniforms>,
) {
    play_launch_transition_with_duration_ms_rotated(
        sdl,
        canvas,
        style,
        duration_ms,
        dir,
        accent,
        warmup_black,
        false,
        bg_fn,
    );
}

#[allow(clippy::too_many_arguments)]
fn play_launch_transition_with_duration_ms_rotated(
    sdl: &mut SdlVideo,
    canvas: &mut Canvas,
    style: LaunchTransitionStyle,
    duration_ms: u32,
    dir: LaunchTransitionDir,
    accent: u32,
    warmup_black: bool,
    tate_ccw90: bool,
    bg_fn: Option<&dyn Fn(Instant) -> crate::sdl2::DynamicBgUniforms>,
) {
    if duration_ms == 0 {
        return;
    }
    let snapshot = canvas.pixels.clone();
    if warmup_black {
        canvas.pixels.fill(0xFF00_0000);
        let _ = sdl.present(&canvas.pixels);
    }
    let dynamic_bg_active = bg_fn.is_some_and(|f| f(Instant::now()).is_active());
    let base_color = sdl.ui_color();
    let mut uploaded_snapshot = false;
    let mut elapsed_ms = 0.0f32;
    let mut last_frame = Instant::now();
    loop {
        let frame_t0 = Instant::now();
        let raw_dt_ms = frame_t0
            .duration_since(last_frame)
            .as_secs_f32()
            .mul_add(1000.0, 0.0);
        let dt_ms = raw_dt_ms.max(0.0);
        last_frame = frame_t0;
        elapsed_ms += dt_ms;
        let progress = (elapsed_ms / duration_ms as f32).clamp(0.0, 1.0);
        if dynamic_bg_active {
            let bg = bg_fn.unwrap()(frame_t0);
            match style {
                LaunchTransitionStyle::HandheldLcd => {
                    let collapse = match dir {
                        LaunchTransitionDir::EnterGame => progress,
                        LaunchTransitionDir::ExitGame => 1.0 - progress,
                    };
                    let smooth = collapse * collapse * (3.0 - 2.0 * collapse);
                    let keep = (1.0 - smooth).clamp(0.0, 1.0);
                    let mut dimmed = base_color;
                    dimmed.tint[0] *= keep;
                    dimmed.tint[1] *= keep;
                    dimmed.tint[2] *= keep;
                    sdl.set_display_color(dimmed);
                    if !uploaded_snapshot {
                        let _ = sdl.present_with_dynamic_bg(&snapshot, bg);
                        uploaded_snapshot = true;
                    } else {
                        let _ = sdl.present_dynamic_bg_cached(&snapshot, bg);
                    }
                }
                LaunchTransitionStyle::Crt => {
                    render_launch_transition_frame_rotated(
                        canvas, &snapshot, style, dir, progress, accent, tate_ccw90,
                    );
                    let _ = sdl.present_with_dynamic_bg(&canvas.pixels, bg);
                }
            }
        } else {
            render_launch_transition_frame_rotated(
                canvas, &snapshot, style, dir, progress, accent, tate_ccw90,
            );
            let _ = sdl.present(&canvas.pixels);
        }
        if progress >= 1.0 {
            break;
        }
        let elapsed_us = frame_t0.elapsed().as_micros() as u64;
        if elapsed_us < 16_600 {
            std::thread::sleep(std::time::Duration::from_micros(16_600 - elapsed_us));
        }
    }
    if dynamic_bg_active && style == LaunchTransitionStyle::HandheldLcd {
        sdl.set_display_color(base_color);
        canvas.pixels.copy_from_slice(&snapshot);
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_ingame_led_state(led: &LedClient, prefs: &flux_mod::UserPrefs, game_led_color: &str) {
    if prefs.led_off_in_game {
        led.brightness(0);
    } else if prefs.led_enabled {
        led.mode(game_led_color);
        led.brightness(prefs.effective_led_brightness());
    }
}

fn restore_menu_led_state(
    led: &LedClient,
    led_state: &mut LedPulseState,
    prefs: &flux_mod::UserPrefs,
    menu_led_color: &str,
) {
    if prefs.led_enabled {
        led.brightness(prefs.effective_led_brightness());
        led_state.sync_now(led, menu_led_color);
    } else {
        led.brightness(0);
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_ingame_return(
    run_res: Result<InGameExit, String>,
    play_secs: u64,
    sess: SuspendedSession,
    suspended_slot: &mut Option<SuspendedSession>,
    state: &mut AppState,
    sdl: &mut SdlVideo,
    canvas: &mut Canvas,
    audio: &mut AudioEngine,
    sys: &SystemStatus,
    axis_state: &mut (i8, i8),
    led_throttler: &mut LedAudioThrottler,
    led_state: &mut LedPulseState,
    led: &LedClient,
    dirty_frames: &mut u8,
) {
    let bench_fps = std::env::var("FLUXUI_BENCH_FPS").is_ok_and(|v| v == "1");
    let ret_t0 = Instant::now();
    sdl.drain_inputs(axis_state, 0);
    sdl.set_swap_interval(1);
    sdl.set_display_color(state.display_color_uniforms(None));
    state.selected_resume_cache = None;
    state.spawn_resume_state_scan();
    state.last_activity = Instant::now();
    led_throttler.reset();
    *dirty_frames = 1;
    state.reset_marquee();
    let lcol = state.active_led_color().to_string();
    restore_menu_led_state(led, led_state, &state.user_prefs, &lcol);
    let platform_category = sess.platform.category;
    let stats_t0 = Instant::now();
    state.record_play_session(&sess.platform.id, &sess.game, play_secs);
    let stats_ms = stats_t0.elapsed().as_secs_f32() * 1000.0;
    let drop_t0 = Instant::now();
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
        Ok(InGameExit::Exited | InGameExit::Shutdown | InGameExit::ShutdownKeepResume) => {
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
    let drop_ms = drop_t0.elapsed().as_secs_f32() * 1000.0;
    // Keep MenuAnim clocks through BGM restore and the exit transition so MP3 decoding
    // never runs at 408 MHz PowerSave after the main UI + save toast are already on screen.
    // Once the UI fades in, return immediately to the main loop with zero blocking work left.
    hwctrl::apply_perf_profile_for_context(state.user_prefs.perf_profile, None, hwctrl::PerfContext::MenuAnim);
    let bgm_t0 = Instant::now();
    sync_theme_bgm(state, audio);
    let bgm_ms = bgm_t0.elapsed().as_secs_f32() * 1000.0;
    let anim_t0 = Instant::now();
    let exit_anim_speed = state.effective_anim_speed();
    let exit_dur_ms = launch_transition_duration_ms(exit_anim_speed) / 2;
    if exit_dur_ms > 0 {
        if let Some(launch_style) =
            resolve_theme_launch_style(state, LaunchTransitionStyle::HandheldLcd)
        {
            render_frame(canvas, state, sys);
            play_launch_transition_with_duration_ms(
                sdl,
                canvas,
                launch_style,
                exit_dur_ms,
                menu_return_transition_dir(launch_style),
                state.current_display_accent(Instant::now()),
                true,
                Some(&|now| state.dynamic_bg_uniforms(now)),
            );
        }
    }
    let anim_ms = anim_t0.elapsed().as_secs_f32() * 1000.0;
    // Reset any pending post-exit toast deadline (e.g. "已自动保存恢复存档") AFTER
    // BGM restore and exit transition complete so it stays visible for the full 1800ms
    // once the main UI actually appears.
    if let Some((_, ref mut expires_at)) = state.status_msg {
        *expires_at = Instant::now() + std::time::Duration::from_millis(1800);
    }
    let perf_t0 = Instant::now();
    let post_ctx = if state.dynamic_bg_uniforms(Instant::now()).is_active() {
        hwctrl::PerfContext::MenuDynamic
    } else {
        hwctrl::PerfContext::Menu
    };
    hwctrl::apply_perf_profile_for_context(state.user_prefs.perf_profile, None, post_ctx);
    let perf_ms = perf_t0.elapsed().as_secs_f32() * 1000.0;
    if bench_fps {
        eprintln!(
            "FluxUI perf: finish_ingame_return total={:.2}ms (stats={stats_ms:.2}ms drop={drop_ms:.2}ms bgm={bgm_ms:.2}ms exit_anim={anim_ms:.2}ms perf_menu={perf_ms:.2}ms)",
            ret_t0.elapsed().as_secs_f32() * 1000.0
        );
    }
    let _ = platform_category;
}

/// Headless 1024×768 PNG snapshot exporter (`--dump-frame <dir>`).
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
    state.game_scroll = 0;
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
        state.game_scroll = 0;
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

    // 7. Cover Gallery main view (floating tactile cartridges in carousel)
    state.theme_idx = 2;
    state.cat_idx = 0;
    state.platform_idx = 0;
    state.game_idx = 2.min(
        state
            .active_library()
            .map(|l| l.games.len().saturating_sub(1))
            .unwrap_or(0),
    );
    state.game_scroll = 0;
    state.sync_game_scroll();
    state.carousel_offset = 0.0;
    state.cursor_y_anim = 0.0;
    render_frame(&mut canvas, &mut state, &sys);
    let p7 = out_dir.join("07-gallery-main.png");
    canvas.save_png(&p7)?;
    written.push(p7);

    // 8. Modern Ports launch FX keyframe (p = 0.55)
    let ports_plat = state
        .catalog
        .platforms
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case("ports"))
        .cloned()
        .unwrap_or_else(|| flux_core::PlatformDef {
            id: "ports".into(),
            name: "PortMaster".into(),
            rom_dir: "PORTS".into(),
            category: flux_core::PlatformCategory::Ports,
            media_type: flux_core::MediaType::Arcade,
            theme_color: "#22C55E".into(),
            led_color: "green".into(),
            runner: flux_core::RunnerKind::EmmcBridge,
            core: "start_portmaster.sh".into(),
            extensions: vec!["sh".into()],
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            wayland: false,
            save_rule: None,
            perf_profile: None,
        });
    state.libraries.push(flux_core::PlatformLibrary {
        platform: ports_plat.clone(),
        games: vec![flux_core::GameEntry {
            id: "ports-celeste64".into(),
            title: "Celeste 64".into(),
            rom_path: PathBuf::from("/mnt/sdcard/Roms/ports/Celeste64.sh"),
            cover_path: None,
            disc_paths: vec![],
        }],
    });
    state.platform_idx = state.libraries.len() - 1;
    state.game_idx = 0;
    state.game_scroll = 0;
    render_frame(&mut canvas, &mut state, &sys);
    let theme = state.theme().clone();
    render_launch_fx(&mut canvas, &theme, &ports_plat, "Celeste 64", None, 0.55);
    let p8 = out_dir.join("08-launch-ports.png");
    canvas.save_png(&p8)?;
    written.push(p8);

    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::{
        ConfirmGuard, NetworkSnapshot, SystemStatus, grid_move_down, grid_move_up,
        parse_debug_input_action, resolve_web_listen_addr, should_wake_on_power_unplug,
    };
    use crate::sdl2::InputAction;
    use std::time::{Duration, Instant};

    #[test]
    fn resolve_web_listen_addr_hides_ip_when_offline_or_loopback() {
        let mut sys = SystemStatus::snapshot_mock();
        let mut net = NetworkSnapshot::default();
        assert_eq!(
            resolve_web_listen_addr(Some(8080), &sys, &net).as_deref(),
            Some("192.168.1.88:8080")
        );

        // Wi-Fi IP takes precedence when Wi-Fi is up
        net.wifi_ip = Some("10.0.0.15".to_string());
        assert_eq!(
            resolve_web_listen_addr(Some(8080), &sys, &net).as_deref(),
            Some("10.0.0.15:8080")
        );

        // When offline, stale wifi_ip and loopback must not be surfaced
        sys.wifi_up = false;
        sys.lan_ip = None;
        assert_eq!(resolve_web_listen_addr(Some(8080), &sys, &net), None);

        sys.lan_ip = Some("127.0.0.1".to_string());
        assert_eq!(resolve_web_listen_addr(Some(8080), &sys, &net), None);

        // Disabled web server never reports an address
        sys.wifi_up = true;
        sys.lan_ip = Some("192.168.1.88".to_string());
        assert_eq!(resolve_web_listen_addr(None, &sys, &net), None);
    }

    #[test]
    fn platform_grid_wraps_cleanly_vertically_on_ragged_last_row() {
        // 10 items in 3 columns: rows [0,1,2], [3,4,5], [6,7,8], [9]
        assert_eq!(grid_move_up(0, 10, 3), 9);
        assert_eq!(grid_move_up(1, 10, 3), 7);
        assert_eq!(grid_move_up(2, 10, 3), 8);
        assert_eq!(grid_move_down(9, 10, 3), 0);
        assert_eq!(grid_move_down(7, 10, 3), 1);
        assert_eq!(grid_move_down(8, 10, 3), 2);
        assert_eq!(grid_move_down(3, 10, 3), 6);
        assert_eq!(grid_move_up(6, 10, 3), 3);
    }

    #[test]
    fn wakes_from_soft_sleep_on_external_power_unplug_edge() {
        let mut was_ext = true;
        assert!(!should_wake_on_power_unplug(&mut was_ext, true));
        assert!(was_ext);
        assert!(should_wake_on_power_unplug(&mut was_ext, false));
        assert!(!was_ext);
        assert!(!should_wake_on_power_unplug(&mut was_ext, false));

        let mut was_ext_later = false;
        assert!(!should_wake_on_power_unplug(&mut was_ext_later, false));
        assert!(!should_wake_on_power_unplug(&mut was_ext_later, true));
        assert!(was_ext_later);
        assert!(should_wake_on_power_unplug(&mut was_ext_later, false));
    }

    #[test]
    fn select_menu_perf_context_covers_interactive_dynamic_and_static_idle() {
        assert_eq!(
            super::select_menu_perf_context(true, false, false),
            super::hwctrl::PerfContext::MenuAnim
        );
        assert_eq!(
            super::select_menu_perf_context(false, true, false),
            super::hwctrl::PerfContext::MenuAnim
        );
        assert_eq!(
            super::select_menu_perf_context(false, false, true),
            super::hwctrl::PerfContext::MenuDynamic
        );
        assert_eq!(
            super::select_menu_perf_context(false, false, false),
            super::hwctrl::PerfContext::Menu
        );
    }

    #[test]
    fn menu_return_transition_dir_expands_crt_and_fades_in_lcd() {
        assert_eq!(
            super::menu_return_transition_dir(super::LaunchTransitionStyle::Crt),
            super::LaunchTransitionDir::EnterGame
        );
        assert_eq!(
            super::menu_return_transition_dir(super::LaunchTransitionStyle::HandheldLcd),
            super::LaunchTransitionDir::ExitGame
        );
    }

    #[test]
    fn parses_debug_input_actions_case_insensitively() {
        assert_eq!(parse_debug_input_action("START"), Some(InputAction::Exit));
        assert_eq!(parse_debug_input_action("menu"), Some(InputAction::Menu));
        assert_eq!(
            parse_debug_input_action("power_long"),
            Some(InputAction::PowerLongPress)
        );
        assert_eq!(parse_debug_input_action("a"), Some(InputAction::Confirm));
        assert_eq!(parse_debug_input_action("  L2 "), Some(InputAction::JumpPrev));
        assert_eq!(
            parse_debug_input_action("toggle_favorite"),
            Some(InputAction::ToggleFavorite)
        );
        assert_eq!(
            parse_debug_input_action("cloud_sync"),
            Some(InputAction::CloudSync)
        );
        assert_eq!(
            parse_debug_input_action("Y_LONG"),
            Some(InputAction::CloudSync)
        );
        assert_eq!(
            parse_debug_input_action("brightness_up"),
            Some(InputAction::BrightnessUp)
        );
        assert_eq!(
            parse_debug_input_action("bri_down"),
            Some(InputAction::BrightnessDown)
        );
        assert_eq!(parse_debug_input_action("quit"), Some(InputAction::Quit));
        assert_eq!(parse_debug_input_action("unknown_btn"), None);
    }

    #[test]
    fn confirm_guard_blocks_during_cooldown_and_until_a_released() {
        let t0 = Instant::now();
        let mut guard = ConfirmGuard::default();
        assert!(!guard.update_and_should_block(t0, false));

        // Arm 500ms cooldown: blocked during cooldown even if A is already released
        guard.arm(t0, 500);
        assert!(guard.update_and_should_block(t0 + Duration::from_millis(100), false));
        assert!(guard.update_and_should_block(t0 + Duration::from_millis(499), false));
        // After cooldown with A released, Confirm is allowed
        assert!(!guard.update_and_should_block(t0 + Duration::from_millis(500), false));

        // If A stays held past cooldown, Confirm remains blocked until A is observed released
        guard.arm(t0, 500);
        assert!(guard.update_and_should_block(t0 + Duration::from_millis(200), true));
        assert!(guard.update_and_should_block(t0 + Duration::from_millis(600), true));
        // Observing release clears require_release and unblocks immediately (cooldown expired)
        assert!(!guard.update_and_should_block(t0 + Duration::from_millis(610), false));
    }

    #[test]
    fn rom_page_cache_warmer_debounces_dedups_and_cancels() {
        use super::RomPageCacheWarmer;
        use std::sync::atomic::{AtomicU64, Ordering};

        let base = std::env::temp_dir().join(format!(
            "fluxui_rom_warm_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let rom_a = base.join("game_a.gba");
        let rom_b = base.join("game_b.gba");
        std::fs::write(&rom_a, vec![0xA5u8; 4096]).unwrap();
        std::fs::write(&rom_b, vec![0x5Au8; 4096]).unwrap();

        let t0 = Instant::now();
        let mut warmer = RomPageCacheWarmer::spawn();
        // Focusing rom_a arms the 500ms debounce without dispatching yet
        assert!(!warmer.tick(Some(&rom_a), t0));
        assert!(!warmer.tick(Some(&rom_a), t0 + std::time::Duration::from_millis(499)));
        // At 500ms it dispatches once and marks rom_a warmed for this boot
        assert!(warmer.tick(Some(&rom_a), t0 + std::time::Duration::from_millis(500)));
        assert!(!warmer.tick(Some(&rom_a), t0 + std::time::Duration::from_millis(900)));

        // Moving to rom_b bumps turn and restarts debounce; returning to rom_a won't re-warm
        let t1 = t0 + std::time::Duration::from_millis(1000);
        let turn_before = warmer.turn.load(Ordering::Relaxed);
        assert!(!warmer.tick(Some(&rom_b), t1));
        assert!(warmer.turn.load(Ordering::Relaxed) > turn_before);
        warmer.cancel();
        assert!(warmer.focused.is_none());
        let t2 = t1 + std::time::Duration::from_millis(100);
        assert!(!warmer.tick(Some(&rom_a), t2));
        assert!(!warmer.tick(Some(&rom_a), t2 + std::time::Duration::from_millis(600)));

        // Direct warm_file guard rejects directories and honors stale turns
        let mut buf = vec![0u8; 1024];
        let turn = AtomicU64::new(7);
        assert!(!RomPageCacheWarmer::warm_file(&base, 7, &turn, &mut buf));
        assert!(!RomPageCacheWarmer::warm_file(&rom_a, 6, &turn, &mut buf));
        assert!(RomPageCacheWarmer::warm_file(&rom_a, 7, &turn, &mut buf));

        let _ = std::fs::remove_dir_all(&base);
    }
}
