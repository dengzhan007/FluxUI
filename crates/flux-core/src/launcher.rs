use crate::platform::{PlatformDef, RunnerKind};
use crate::scanner::GameEntry;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const EMMC_BRIDGE_BIN: &str = "/usr/sbin/fluxos-emmc-bridge";
pub const CHROOT_RETROARCH_BIN: &str = "/usr/bin/retroarch";
pub const CHROOT_RETROARCH_APPEND_CFG: &str = "/tmp/fluxui-ra.cfg";
pub const CHROOT_LIBRETRO_DIR: &str = "/usr/lib/libretro";
pub const CHROOT_WAYLAND_RUN_SCRIPT: &str = "/storage/.config/fluxui/flux-wayland-run.sh";
pub const HOST_WAYLAND_RUN_SCRIPT: &str = "/run/emmc-storage/.config/fluxui/flux-wayland-run.sh";
pub const HOST_WAYLAND_BEZEL_RAW: &str = "/run/emmc-sys/tmp/flux-bezel.rgba";
pub const HOST_WAYLAND_BEZEL_HIDE: &str = "/run/emmc-sys/tmp/flux-bezel.hide";
pub const CHROOT_WAYLAND_BEZEL_RAW: &str = "/tmp/flux-bezel.rgba";
pub const CHROOT_WAYLAND_BEZEL_HOOK: &str = "/tmp/mali-wayland/libflux_bezel_hook.so";

/// Detected transparent viewport hole inside a Wayland bezel image (`1024×768`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaylandBezelHole {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    pub canvas_w: usize,
    pub canvas_h: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    pub platform_id: String,
    pub game_title: String,
    pub led_color: String,
    pub command: LaunchCommand,
}

/// Lifecycle hooks invoked around external emulator execution (e.g. LinkSave cloud sync).
pub trait LaunchHook {
    fn pre_launch(&self, _plan: &LaunchPlan) -> Result<(), String> {
        Ok(())
    }

    fn post_exit(&self, _plan: &LaunchPlan, _exit_code: i32) -> Result<(), String> {
        Ok(())
    }
}

pub struct NoopLaunchHook;
impl LaunchHook for NoopLaunchHook {}

/// Maps a host TF-card ROM path (`/mnt/sdcard/Games/...` or `/mnt/sdcard/Roms/...`)
/// to its bind-mounted path inside the `baseos-emmc-bridge` chroot (`/storage/roms/...`).
pub fn map_host_rom_to_chroot(rom_path: &Path) -> String {
    let raw = rom_path.to_string_lossy();
    let normalized = raw.replace('\\', "/");
    let lower = normalized.to_ascii_lowercase();
    if lower.starts_with("/mnt/sdcard/games/ports/") {
        let rel = &normalized["/mnt/sdcard/games/ports/".len()..];
        return format!("/storage/roms/ports/{rel}");
    }
    for prefix in ["/mnt/sdcard/games/", "/mnt/sdcard/roms/"] {
        if lower.starts_with(prefix) {
            let rel = &normalized[prefix.len()..];
            return format!("/storage/roms/{rel}");
        }
    }
    if lower == "/mnt/sdcard/games" || lower == "/mnt/sdcard/roms" {
        return "/storage/roms".to_string();
    }
    raw.into_owned()
}

/// Maps a host TF-card bezel file path (`/mnt/sdcard/Bezels/...`) to its bind-mounted
/// path inside the `baseos-emmc-bridge` chroot (`/storage/bezels/...`).
pub fn map_host_bezel_to_chroot(path: &Path) -> Option<String> {
    let raw = path.to_string_lossy();
    let normalized = raw.replace('\\', "/");
    let lower = normalized.to_ascii_lowercase();
    let prefix = "/mnt/sdcard/bezels/";
    if lower.starts_with(prefix) {
        let rel = &normalized[prefix.len()..];
        if !rel.is_empty() {
            return Some(format!("/storage/bezels/{rel}"));
        }
    }
    None
}

/// Ensure a standard 4-line RetroArch overlay `.cfg` sidecar exists next to a bezel `.png`.
/// Never overwrites an existing `.cfg`, so custom user overlay configs are preserved.
pub fn ensure_bezel_overlay_cfg(png_path: &Path) -> Option<PathBuf> {
    let file_name = png_path.file_name()?.to_str()?;
    let cfg_path = png_path.with_extension("cfg");
    if !cfg_path.is_file() {
        let content = format!(
            "overlays = 1\noverlay0_overlay = \"{file_name}\"\noverlay0_full_screen = true\noverlay0_descs = 0\n"
        );
        if std::fs::write(&cfg_path, content).is_err() {
            return None;
        }
    }
    Some(cfg_path)
}

pub fn resolve_chroot_core_path(core: &str) -> String {
    if let Some(rel) = core.strip_prefix("/run/emmc-sys/") {
        return format!("/{rel}");
    }
    if core.starts_with('/') {
        core.to_string()
    } else {
        format!("{CHROOT_LIBRETRO_DIR}/{core}")
    }
}

pub fn build_launch_plan(platform: &PlatformDef, game: &GameEntry) -> LaunchPlan {
    let has_bridge = Path::new(EMMC_BRIDGE_BIN).exists();
    build_launch_plan_with_bridge(platform, game, has_bridge)
}

fn expand_arg_template(tmpl: &str, host_rom: &str, chroot_rom: &str, core: &str) -> String {
    tmpl.replace("{rom}", host_rom)
        .replace("{chroot_rom}", chroot_rom)
        .replace("{core}", core)
}

pub fn build_launch_plan_with_bridge(
    platform: &PlatformDef,
    game: &GameEntry,
    use_emmc_bridge: bool,
) -> LaunchPlan {
    let host_rom = game.rom_path.to_string_lossy().to_string();
    let chroot_rom = map_host_rom_to_chroot(&game.rom_path);
    let chroot_core = resolve_chroot_core_path(&platform.core);
    let command = match platform.runner {
        RunnerKind::Retroarch => {
            if use_emmc_bridge {
                LaunchCommand {
                    program: PathBuf::from(EMMC_BRIDGE_BIN),
                    args: vec![
                        "exec".into(),
                        "/usr/bin/env".into(),
                        "LD_PRELOAD=/usr/lib/libmali.so.1".into(),
                        CHROOT_RETROARCH_BIN.into(),
                        "--appendconfig".into(),
                        CHROOT_RETROARCH_APPEND_CFG.into(),
                        "-L".into(),
                        chroot_core,
                        chroot_rom,
                    ],
                    env: BTreeMap::new(),
                }
            } else {
                LaunchCommand {
                    program: PathBuf::from("retroarch"),
                    args: vec!["-L".into(), platform.core.clone(), host_rom],
                    env: platform.env.clone(),
                }
            }
        }
        RunnerKind::EmmcBridge => {
            let mut args = vec!["exec".to_string()];
            if platform.wayland {
                args.push(CHROOT_WAYLAND_RUN_SCRIPT.to_string());
            }
            if !platform.env.is_empty() {
                args.push("/usr/bin/env".to_string());
                for (k, v) in &platform.env {
                    args.push(format!("{k}={v}"));
                }
            }
            args.push(platform.core.clone());
            if platform.args.is_empty() {
                args.push(chroot_rom);
            } else {
                for tmpl in &platform.args {
                    args.push(expand_arg_template(tmpl, &host_rom, &chroot_rom, &chroot_core));
                }
            }
            LaunchCommand {
                program: PathBuf::from(EMMC_BRIDGE_BIN),
                args,
                env: BTreeMap::new(),
            }
        }
        RunnerKind::Direct => {
            let args = if platform.args.is_empty() {
                vec![host_rom]
            } else {
                platform
                    .args
                    .iter()
                    .map(|tmpl| expand_arg_template(tmpl, &host_rom, &chroot_rom, &chroot_core))
                    .collect()
            };
            LaunchCommand {
                program: PathBuf::from(&platform.core),
                args,
                env: platform.env.clone(),
            }
        }
    };

    LaunchPlan {
        platform_id: platform.id.clone(),
        game_title: game.title.clone(),
        led_color: platform.led_color.clone(),
        command,
    }
}

/// RetroArch appendconfig injected for `baseos-emmc-bridge` chroot on Pocket AIS:
/// - `linuxraw` input + `linuxraw` joypad (`/dev/input/js0` `rk3562-joystick`), paired with
///   `/dev/tty1` stdin so headless `launch.sh` sessions never hit `udev` missing `/run/udev/`
/// - `gl` + `kms` video and `alsa` on `plughw:0,0` (chroot ALSA `default` fails with `Host is down`)
/// - `+4.0 dB` audio gain to match FluxUI UI SFX perceived loudness
/// - Full `rk3562-joystick` button/axis map + single-press HOME (`btn 10`) menu toggle
pub const CHROOT_RETROARCH_CFG_CONTENT: &str = "\
system_directory = \"/storage/roms/bios\"
global_core_options = \"true\"
core_options_path = \"/storage/.config/retroarch/retroarch-core-options.cfg\"
video_driver = \"gl\"
video_context_driver = \"kms\"
input_driver = \"linuxraw\"
input_joypad_driver = \"linuxraw\"
audio_driver = \"alsa\"
audio_device = \"plughw:0,0\"
audio_volume = \"4.0\"
quit_press_twice = \"false\"
input_autodetect_enable = \"false\"
notification_show_autoconfig = \"false\"
input_player1_joypad_index = \"0\"
input_player1_b_btn = \"0\"
input_player1_a_btn = \"1\"
input_player1_x_btn = \"2\"
input_player1_y_btn = \"3\"
input_player1_l_btn = \"4\"
input_player1_r_btn = \"5\"
input_player1_l2_btn = \"6\"
input_player1_r2_btn = \"7\"
input_player1_select_btn = \"8\"
input_player1_start_btn = \"9\"
input_player1_l3_btn = \"11\"
input_player1_r3_btn = \"12\"
input_player1_up_btn = \"13\"
input_player1_down_btn = \"14\"
input_player1_left_btn = \"15\"
input_player1_right_btn = \"16\"
input_player1_l_x_minus_axis = \"-0\"
input_player1_l_x_plus_axis = \"+0\"
input_player1_l_y_minus_axis = \"-1\"
input_player1_l_y_plus_axis = \"+1\"
input_player1_r_x_minus_axis = \"-3\"
input_player1_r_x_plus_axis = \"+3\"
input_player1_r_y_minus_axis = \"-4\"
input_player1_r_y_plus_axis = \"+4\"
input_enable_hotkey_btn = \"nul\"
input_exit_emulator_btn = \"nul\"
input_menu_toggle_btn = \"10\"
input_menu_toggle_gamepad_combo = \"0\"
input_save_state_btn = \"nul\"
input_load_state_btn = \"nul\"
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetroarchAutoStateOpts {
    pub auto_save: bool,
    pub auto_load: bool,
    /// Optional chroot path to a RetroArch overlay `.cfg` (e.g. `/storage/bezels/gba/classic.cfg`).
    pub overlay_path: Option<String>,
    /// Optional host-side staged `FXBZ` raw RGBA bezel file for the Wayland EGL `LD_PRELOAD` hook.
    pub wayland_bezel_raw: Option<PathBuf>,
    /// Optional transparent viewport hole of the prepared Wayland bezel for auto-alignment (e.g. PPSSPP).
    pub wayland_bezel_hole: Option<WaylandBezelHole>,
}

impl Default for RetroarchAutoStateOpts {
    fn default() -> Self {
        Self {
            auto_save: true,
            auto_load: true,
            overlay_path: None,
            wayland_bezel_raw: None,
            wayland_bezel_hole: None,
        }
    }
}

pub fn build_chroot_retroarch_cfg(platform_id: &str) -> String {
    build_chroot_retroarch_cfg_with_opts(platform_id, RetroarchAutoStateOpts::default())
}

pub fn build_chroot_retroarch_cfg_with_opts(
    platform_id: &str,
    opts: RetroarchAutoStateOpts,
) -> String {
    let mut cfg = String::from(CHROOT_RETROARCH_CFG_CONTENT);
    // Battery saves (.srm) live alongside ROMs to stay 100% shared with stock AISOS/AisRock;
    // savestates (.state*) are isolated per-platform under `/storage/saves/retroarch/<platform>`
    // so core mismatches between systems never corrupt savestates.
    cfg.push_str("savefiles_in_content_dir = \"true\"\n");
    cfg.push_str("savestates_in_content_dir = \"false\"\n");
    if !platform_id.is_empty() {
        let save_dir = format!("/storage/saves/{platform_id}");
        let state_dir = format!("/storage/saves/retroarch/{platform_id}");
        cfg.push_str(&format!(
            "savefile_directory = \"{save_dir}\"\nsavestate_directory = \"{state_dir}\"\n"
        ));
    }
    cfg.push_str("cheat_database_path = \"/storage/cheats\"\n");
    cfg.push_str("overlay_directory = \"/storage/bezels\"\n");
    if let Some(overlay) = opts.overlay_path.as_deref().filter(|s| !s.is_empty()) {
        cfg.push_str(&format!(
            "input_overlay_enable = \"true\"\ninput_overlay = \"{overlay}\"\ninput_overlay_opacity = \"1.000000\"\ninput_overlay_hide_in_menu = \"true\"\n"
        ));
    } else {
        cfg.push_str("input_overlay_enable = \"false\"\n");
    }
    cfg.push_str(&format!(
        "savestate_auto_save = \"{}\"\nsavestate_auto_load = \"{}\"\n",
        if opts.auto_save { "true" } else { "false" },
        if opts.auto_load { "true" } else { "false" }
    ));
    cfg
}

pub fn patch_flycast_emu_cfg(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 32);
    let mut replaced_backend = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("backend") && trimmed.contains('=') {
            out.push_str("backend = alsa\n");
            replaced_backend = true;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if !replaced_backend {
        out.push_str("\n[audio]\nbackend = alsa\n");
    }
    out
}

pub fn patch_flycast_mapping_cfg(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 32);
    let mut has_home_menu = raw.lines().any(|l| l.trim().ends_with("10:btn_menu"));
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some((lhs, rhs)) = trimmed.split_once('=') {
            if rhs.trim() == "8:btn_menu" {
                out.push_str(&format!("{} = 10:btn_menu\n", lhs.trim()));
                has_home_menu = true;
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    if !has_home_menu {
        out.push_str("bind10 = 10:btn_menu\n");
    }
    out
}

pub fn patch_drastic_cfg(raw: &str) -> String {
    const OVERRIDES: &[(&str, &str)] = &[
        ("controls_a[CONTROL_INDEX_UP]", "1217"),
        ("controls_a[CONTROL_INDEX_DOWN]", "1153"),
        ("controls_a[CONTROL_INDEX_LEFT]", "1216"),
        ("controls_a[CONTROL_INDEX_RIGHT]", "1152"),
        ("controls_a[CONTROL_INDEX_A]", "1025"),
        ("controls_a[CONTROL_INDEX_B]", "1024"),
        ("controls_a[CONTROL_INDEX_X]", "1026"),
        ("controls_a[CONTROL_INDEX_Y]", "1027"),
        ("controls_a[CONTROL_INDEX_L]", "1028"),
        ("controls_a[CONTROL_INDEX_R]", "1029"),
        ("controls_a[CONTROL_INDEX_START]", "1033"),
        ("controls_a[CONTROL_INDEX_SELECT]", "1032"),
        ("controls_a[CONTROL_INDEX_UI_UP]", "1217"),
        ("controls_a[CONTROL_INDEX_UI_DOWN]", "1153"),
        ("controls_a[CONTROL_INDEX_UI_LEFT]", "1216"),
        ("controls_a[CONTROL_INDEX_UI_RIGHT]", "1152"),
        ("controls_b[CONTROL_INDEX_UP]", "1037"),
        ("controls_b[CONTROL_INDEX_DOWN]", "1038"),
        ("controls_b[CONTROL_INDEX_LEFT]", "1039"),
        ("controls_b[CONTROL_INDEX_RIGHT]", "1040"),
        ("controls_b[CONTROL_INDEX_MENU]", "1034"),
        ("controls_b[CONTROL_INDEX_UI_UP]", "1037"),
        ("controls_b[CONTROL_INDEX_UI_DOWN]", "1038"),
        ("controls_b[CONTROL_INDEX_UI_LEFT]", "1039"),
        ("controls_b[CONTROL_INDEX_UI_RIGHT]", "1040"),
        ("controls_b[CONTROL_INDEX_UI_SELECT]", "1025"),
        ("controls_b[CONTROL_INDEX_UI_BACK]", "1024"),
        ("controls_b[CONTROL_INDEX_UI_EXIT]", "1034"),
        ("controls_b[CONTROL_INDEX_UI_SWITCH]", "1034"),
    ];
    let mut seen = [false; 29];
    let mut out = String::with_capacity(raw.len() + 256);
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some((lhs, _)) = trimmed.split_once('=') {
            let key = lhs.trim();
            if let Some(idx) = OVERRIDES.iter().position(|(k, _)| *k == key) {
                out.push_str(key);
                out.push_str(" = ");
                out.push_str(OVERRIDES[idx].1);
                out.push('\n');
                seen[idx] = true;
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    for (idx, (key, val)) in OVERRIDES.iter().enumerate() {
        if !seen[idx] {
            out.push_str(key);
            out.push_str(" = ");
            out.push_str(val);
            out.push('\n');
        }
    }
    out
}

pub fn patch_drastic_gptk(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 16);
    let mut replaced = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some((lhs, _)) = trimmed.split_once('=') {
            if lhs.trim() == "guide" {
                out.push_str("guide = m\n");
                replaced = true;
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    if !replaced {
        out.push_str("guide = m\n");
    }
    out
}

pub fn patch_ppsspp_controls_ini(raw: &str) -> String {
    const PAUSE_LINE: &str = "Pause = 1-111,10-110,10-198";
    let mut out = String::with_capacity(raw.len() + 32);
    let mut replaced = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some((lhs, _)) = trimmed.split_once('=') {
            if lhs.trim() == "Pause" {
                out.push_str(PAUSE_LINE);
                out.push('\n');
                replaced = true;
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    if !replaced {
        if !raw.contains("[ControlMapping]") {
            out.push_str("[ControlMapping]\n");
        }
        out.push_str(PAUSE_LINE);
        out.push('\n');
    }
    out
}

/// Upsert key/value pairs inside a specific `[Section]` of an INI file (creating the section if absent).
fn upsert_ini_section_keys(raw: &str, section: &str, pairs: &[(&str, String)]) -> String {
    let target_header = format!("[{section}]");
    let mut lines: Vec<String> = raw.lines().map(|l| l.to_string()).collect();
    let mut in_section = false;
    let mut section_found = false;
    let mut section_end = lines.len();
    let mut seen = vec![false; pairs.len()];

    for (idx, line) in lines.iter_mut().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_section {
                section_end = idx;
                in_section = false;
            }
            if trimmed.eq_ignore_ascii_case(&target_header) {
                in_section = true;
                section_found = true;
            }
            continue;
        }
        if in_section {
            if let Some((lhs, _)) = trimmed.split_once('=') {
                let key = lhs.trim();
                if let Some(pidx) = pairs.iter().position(|(k, _)| k.eq_ignore_ascii_case(key)) {
                    *line = format!("{} = {}", pairs[pidx].0, pairs[pidx].1);
                    seen[pidx] = true;
                }
            }
        }
    }

    let missing: Vec<String> = pairs
        .iter()
        .enumerate()
        .filter(|(i, _)| !seen[*i])
        .map(|(_, (k, v))| format!("{k} = {v}"))
        .collect();

    if !missing.is_empty() {
        if section_found {
            let mut insert_at = section_end;
            while insert_at > 0 && lines[insert_at - 1].trim().is_empty() {
                insert_at -= 1;
            }
            for (offset, item) in missing.into_iter().enumerate() {
                lines.insert(insert_at + offset, item);
            }
        } else {
            if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(target_header);
            lines.extend(missing);
        }
    }

    let mut out = lines.join("\n");
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Compute PPSSPP `[Graphics]` display offset & scale so PSP's 480×272 (16:9) viewport
/// lands cleanly inside the detected transparent hole of a 4:3 bezel.
pub fn compute_ppsspp_bezel_layout(hole: WaylandBezelHole) -> (f32, f32, f32) {
    let cw = hole.canvas_w.max(1) as f32;
    let ch = hole.canvas_h.max(1) as f32;
    let psp_ar = 480.0f32 / 272.0f32;
    let (base_w, base_h) = if cw / ch <= psp_ar {
        (cw, cw / psp_ar)
    } else {
        (ch * psp_ar, ch)
    };
    let scale = ((hole.w as f32 / base_w).min(hole.h as f32 / base_h)).clamp(0.25, 1.0);
    let rw = base_w * scale;
    let rh = base_h * scale;
    let cx = hole.x as f32 + hole.w as f32 * 0.5;
    let cy = hole.y as f32 + hole.h as f32 * 0.5;
    let rem_x = (cw - rw).max(0.0);
    let rem_y = (ch - rh).max(0.0);
    let offset_x = if rem_x > 1.0 {
        ((cx - rw * 0.5) / rem_x).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let offset_y = if rem_y > 1.0 {
        ((cy - rh * 0.5) / rem_y).clamp(0.0, 1.0)
    } else {
        0.5
    };
    (offset_x, offset_y, scale)
}

/// Patch PPSSPP `ppsspp.ini` `[Graphics]` section to align with a Wayland bezel transparent hole.
pub fn patch_ppsspp_graphics_bezel_ini(raw: &str, hole: WaylandBezelHole) -> String {
    let (ox, oy, scale) = compute_ppsspp_bezel_layout(hole);
    upsert_ini_section_keys(
        raw,
        "Graphics",
        &[
            ("DisplayOffsetX", format!("{ox:.6}")),
            ("DisplayOffsetY", format!("{oy:.6}")),
            ("DisplayScale", format!("{scale:.6}")),
            ("DisplayStretch", "False".to_string()),
        ],
    )
}

/// Restore PPSSPP `ppsspp.ini` `[Graphics]` display offset & scale back to centered defaults
/// when the Wayland bezel overlay is turned off.
pub fn reset_ppsspp_graphics_bezel_ini(raw: &str) -> String {
    upsert_ini_section_keys(
        raw,
        "Graphics",
        &[
            ("DisplayOffsetX", "0.500000".to_string()),
            ("DisplayOffsetY", "0.500000".to_string()),
            ("DisplayScale", "1.000000".to_string()),
        ],
    )
}

pub fn patch_portmaster_device_info(raw: &str) -> String {
    crate::portmaster::patch_device_info(raw)
}

/// Injects Pocket AIS display geometry and unified `SDL_GAMECONTROLLERCONFIG` into
/// `baseos-emmc-bridge exec ...` arguments for PortMaster launches.
pub fn inject_portmaster_env_args(
    args: &[String],
    cfg: &crate::portmaster::PortMasterConfig,
) -> Vec<String> {
    if !cfg.enabled {
        return args.to_vec();
    }
    let env_pairs = crate::portmaster::portmaster_launch_env(cfg);
    let insert_at = if let Some(pos) = args.iter().position(|a| a == CHROOT_WAYLAND_RUN_SCRIPT) {
        pos + 1
    } else if args.first().map(String::as_str) == Some("exec") {
        1
    } else {
        return args.to_vec();
    };
    let mut out = Vec::with_capacity(args.len() + env_pairs.len() + 1);
    out.extend_from_slice(&args[..insert_at]);
    if args.get(insert_at).map(String::as_str) == Some("/usr/bin/env") {
        out.push("/usr/bin/env".to_string());
        for (k, v) in env_pairs {
            out.push(format!("{k}={v}"));
        }
        out.extend_from_slice(&args[insert_at + 1..]);
    } else {
        out.push("/usr/bin/env".to_string());
        for (k, v) in env_pairs {
            out.push(format!("{k}={v}"));
        }
        out.extend_from_slice(&args[insert_at..]);
    }
    out
}

pub fn n64_core_options() -> &'static [(&'static str, &'static str)] {
    &[
        ("mupen64plus-cpucore", "dynamic_recompiler"),
        ("mupen64plus-rdp-plugin", "gliden64"),
        ("mupen64plus-rsp-plugin", "hle"),
        ("mupen64plus-43screensize", "320x240"),
        ("mupen64plus-EnableFBEmulation", "False"),
        ("mupen64plus-ThreadedRenderer", "True"),
        ("mupen64plus-FrameDuping", "True"),
        ("mupen64plus-EnableCopyColorToRDRAM", "Off"),
        ("mupen64plus-EnableCopyDepthToRDRAM", "Off"),
        ("mupen64plus-EnableCopyAuxToRDRAM", "False"),
        ("mupen64plus-EnableLODEmulation", "False"),
        ("mupen64plus-HybridFilter", "False"),
        ("mupen64plus-BilinearMode", "standard"),
    ]
}

/// Links (on Unix) or copies valid, exact-size real NDS BIOS/firmware files from `bios_dir`
/// into DraStic's `system_dir`. Files whose byte size does not match standard Nintendo dumps
/// are ignored so invalid dumps never overwrite working DraStic defaults.
pub fn sync_nds_real_bios(bios_dir: &Path, system_dir: &Path, chroot_bios_dir: &str) -> usize {
    const SPECS: &[(&str, &[&str], u64)] = &[
        ("nds_bios_arm7.bin", &["nds_bios_arm7.bin", "bios7.bin"], 16_384),
        ("nds_bios_arm9.bin", &["nds_bios_arm9.bin", "bios9.bin"], 4_096),
        ("nds_firmware.bin", &["nds_firmware.bin", "firmware.bin"], 262_144),
    ];
    let Ok(entries) = std::fs::read_dir(bios_dir) else {
        return 0;
    };
    let mut files: Vec<(String, PathBuf, u64)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                let name = entry.file_name().to_string_lossy().into_owned();
                files.push((name, path, meta.len()));
            }
        }
    }
    let _ = std::fs::create_dir_all(system_dir);
    let mut synced = 0;
    for &(dst_name, candidates, expected_size) in SPECS {
        let matched = candidates.iter().find_map(|cand| {
            files.iter().find(|(name, _, len)| {
                *len == expected_size && name.eq_ignore_ascii_case(cand)
            })
        });
        let Some((actual_name, src_path, _)) = matched else {
            continue;
        };
        let dst_path = system_dir.join(dst_name);
        let _ = std::fs::remove_file(&dst_path);
        #[cfg(unix)]
        {
            let target = format!("{}/{actual_name}", chroot_bios_dir.trim_end_matches('/'));
            if std::os::unix::fs::symlink(target, &dst_path).is_ok() {
                synced += 1;
            }
        }
        #[cfg(not(unix))]
        {
            let _ = (chroot_bios_dir, actual_name);
            if std::fs::copy(src_path, &dst_path).is_ok() {
                synced += 1;
            }
        }
        #[cfg(unix)]
        let _ = src_path;
    }
    synced
}

pub fn upsert_retroarch_core_options(raw: &str, pairs: &[(&str, &str)]) -> String {
    let mut lines: Vec<String> = raw.lines().map(|l| l.to_string()).collect();
    for &(key, val) in pairs {
        let formatted = format!("{key} = \"{val}\"");
        let mut found = false;
        for line in &mut lines {
            if let Some((lhs, _)) = line.split_once('=') {
                if lhs.trim() == key {
                    *line = formatted.clone();
                    found = true;
                    break;
                }
            }
        }
        if !found {
            lines.push(formatted);
        }
    }
    let mut out = lines.join("\n");
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

pub fn build_wayland_sandbox_script() -> &'static str {
    "\
#!/bin/sh
set -u
if [ \"${FLUX_WAYLAND_INNER:-0}\" = \"1\" ]; then
  unset LD_PRELOAD FLUX_WAYLAND_INNER
  if [ -d /tmp/mali-wayland ]; then
    export LD_LIBRARY_PATH=\"/tmp/mali-wayland${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}\"
  fi
  if [ -f /tmp/flux-bezel.rgba ] && [ -f /tmp/mali-wayland/libflux_bezel_hook.so ]; then
    export FLUX_BEZEL_RAW=\"/tmp/flux-bezel.rgba\"
    export LD_PRELOAD=\"/tmp/mali-wayland/libflux_bezel_hook.so\"
  fi
  export SDL_VIDEODRIVER=wayland
  export SDL_AUDIODRIVER=alsa
  export AUDIODEV=plughw:0,0
  export SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS=1
  export LIBDECOR_PLUGIN_DIR=/nonexistent
  exec \"$@\"
fi
if [ \"$#\" -eq 0 ]; then
  echo \"flux-wayland-run: missing target command\" >&2
  exit 2
fi
export XDG_RUNTIME_DIR=\"/tmp/flux-xdg\"
mkdir -p \"$XDG_RUNTIME_DIR\"
chmod 700 \"$XDG_RUNTIME_DIR\"
rm -f /run/seatd.sock
MALI_WAYLAND_SO=\"/usr/lib/libmali-bifrost-g52-g24p0-wayland-aarch64.so\"
if [ -f \"$MALI_WAYLAND_SO\" ]; then
  mkdir -p /tmp/mali-wayland
  ln -sf \"$MALI_WAYLAND_SO\" /tmp/mali-wayland/libmali.so
  ln -sf \"$MALI_WAYLAND_SO\" /tmp/mali-wayland/libmali.so.1
  ln -sf \"$MALI_WAYLAND_SO\" /tmp/mali-wayland/libEGL.so
  ln -sf \"$MALI_WAYLAND_SO\" /tmp/mali-wayland/libEGL.so.1
  ln -sf \"$MALI_WAYLAND_SO\" /tmp/mali-wayland/libGLESv2.so
  ln -sf \"$MALI_WAYLAND_SO\" /tmp/mali-wayland/libGLESv2.so.2
fi
WESTON_PID=\"\"
cleanup() {
  killall -15 gptokeyb drastic_sense.sh 2>/dev/null || :
  killall -9 gptokeyb drastic_sense.sh 2>/dev/null || :
  if [ -n \"$WESTON_PID\" ]; then
    kill -15 \"$WESTON_PID\" 2>/dev/null || :
    wait \"$WESTON_PID\" 2>/dev/null || :
  fi
  killall -15 weston seatd 2>/dev/null || :
  rm -f /run/seatd.sock /tmp/flux-bezel.hide
}
trap cleanup EXIT INT TERM
export FLUX_WAYLAND_INNER=1
/usr/bin/seatd-launch -- /usr/bin/env LD_PRELOAD=/usr/lib/libmali.so.1 /usr/bin/weston \\
  --shell=kiosk --no-config --backend=drm --idle-time=0 --continue-without-input \\
  --log=/tmp/flux-weston.log -- \"$0\" \"$@\" &
WESTON_PID=$!
wait \"$WESTON_PID\"
RC=$?
WESTON_PID=\"\"
exit \"$RC\"
"
}

#[cfg(unix)]
fn write_exec_script_if_changed(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let needs_write = std::fs::read_to_string(path).ok().as_deref() != Some(script);
    if needs_write && std::fs::write(path, script).is_ok() {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755));
    }
}

/// Ensure a chroot tmpfs directory (under `/run/emmc-storage/...`) is symlinked to a persistent
/// TF-card save directory (`chroot_target`, e.g. `/storage/saves/psp/SAVEDATA`), migrating any
/// existing tmpfs files into `host_target` before replacing the directory with a symlink.
#[cfg(unix)]
fn ensure_chroot_save_symlink(link_path: &Path, host_target: &Path, chroot_target: &str) {
    let _ = std::fs::create_dir_all(host_target);
    if let Some(parent) = link_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(meta) = std::fs::symlink_metadata(link_path) {
        if meta.file_type().is_symlink() {
            if std::fs::read_link(link_path).ok().as_deref() == Some(Path::new(chroot_target)) {
                return;
            }
            let _ = std::fs::remove_file(link_path);
        } else if meta.is_dir() {
            copy_missing_files(link_path, host_target);
            let _ = std::fs::remove_dir_all(link_path);
        }
    }
    let _ = std::os::unix::fs::symlink(chroot_target, link_path);
}

fn copy_missing_files(src_dir: &Path, dst_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(src_dir) else {
        return;
    };
    let _ = std::fs::create_dir_all(dst_dir);
    for entry in entries.flatten() {
        let src_path = entry.path();
        if src_path.is_file() {
            let dst_path = dst_dir.join(entry.file_name());
            if !dst_path.exists() {
                let _ = std::fs::copy(&src_path, &dst_path);
            }
        }
    }
}

pub fn execute_launch_plan(plan: &LaunchPlan, hook: &dyn LaunchHook) -> Result<i32, String> {
    execute_launch_plan_cancellable(plan, hook, None)
}

fn resolve_bundled_lib_from(
    lib_name: &str,
    package_dir: Option<&Path>,
    exe_path: Option<&Path>,
    fallback_path: &Path,
) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::with_capacity(4);
    if let Some(pkg) = package_dir {
        candidates.push(pkg.join("lib").join(lib_name));
    }
    if let Some(exe_dir) = exe_path.and_then(|p| p.parent()) {
        if let Some(parent) = exe_dir.parent() {
            candidates.push(parent.join("lib").join(lib_name));
        }
        candidates.push(exe_dir.join(lib_name));
    }
    candidates.push(fallback_path.to_path_buf());
    candidates.into_iter().find(|p| p.is_file())
}

fn resolve_rkcrypto_stub_from(
    package_dir: Option<&Path>,
    exe_path: Option<&Path>,
    fallback_path: &Path,
) -> Option<PathBuf> {
    resolve_bundled_lib_from("librkcrypto.so", package_dir, exe_path, fallback_path)
}

fn resolve_bezel_hook_from(
    package_dir: Option<&Path>,
    exe_path: Option<&Path>,
    fallback_path: &Path,
) -> Option<PathBuf> {
    resolve_bundled_lib_from("libflux_bezel_hook.so", package_dir, exe_path, fallback_path)
}

fn copy_file_if_changed(src: &Path, dst: &Path) {
    let needs_copy = match (std::fs::metadata(src), std::fs::metadata(dst)) {
        (Ok(sm), Ok(dm)) => sm.len() != dm.len(),
        (Ok(_), Err(_)) => true,
        _ => false,
    };
    if needs_copy {
        let _ = std::fs::copy(src, dst);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dst, std::fs::Permissions::from_mode(0o755));
        }
    }
}

/// Default `keymapv2.json` for standalone `yabasanshiro` targeting Pocket AIS `rk3562-joystick`
/// (verified button indices match `CHROOT_RETROARCH_CFG_CONTENT` and `HARDWARE_QUIRKS.md`).
pub const YABASANSHIRO_RK3562_KEYMAP: &str = r#"{
  "0_rk3562-joystick_1900a4dd726b333536322d6a6f797300": {
    "a": { "id": 1, "type": "button", "value": 1 },
    "analogleft": { "id": 4, "type": "axis", "value": 0 },
    "analogright": { "id": 5, "type": "axis", "value": 0 },
    "analogx": { "id": 0, "type": "axis", "value": 0 },
    "analogy": { "id": 1, "type": "axis", "value": 0 },
    "b": { "id": 0, "type": "button", "value": 1 },
    "c": { "id": 5, "type": "button", "value": 1 },
    "down": { "id": 14, "type": "button", "value": 1 },
    "l": { "id": 6, "type": "button", "value": 1 },
    "left": { "id": 15, "type": "button", "value": 1 },
    "r": { "id": 7, "type": "button", "value": 1 },
    "right": { "id": 16, "type": "button", "value": 1 },
    "select": { "id": 10, "type": "button", "value": 1 },
    "start": { "id": 9, "type": "button", "value": 1 },
    "up": { "id": 13, "type": "button", "value": 1 },
    "x": { "id": 2, "type": "button", "value": 1 },
    "y": { "id": 3, "type": "button", "value": 1 },
    "z": { "id": 4, "type": "button", "value": 1 }
  },
  "player1": {
    "DeviceID": 0,
    "deviceGUID": "1900a4dd726b333536322d6a6f797300",
    "deviceName": "rk3562-joystick",
    "padmode": 0
  }
}
"#;

/// Returns `true` when `yabasanshiro`'s `keymapv2.json` is missing or auto-generated empty
/// (8+ unbound `"id": -1` entries), mirroring stock `start_yabasanshiro.sh` self-healing.
pub fn yabasanshiro_keymap_needs_heal(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    trimmed.matches("\"id\": -1").count() >= 8 || trimmed.matches("\"id\":-1").count() >= 8
}

/// EmulationStation XML `input.cfg` for standalone `yabasanshiro` so `rk3562-joystick`
/// binds `hotkeyenable` (menu toggle) to Pocket AIS `HOME` (`button id="10"`).
pub const YABASANSHIRO_RK3562_INPUT_CFG: &str = r#"<?xml version="1.0"?>
<inputList>
	<inputConfig type="joystick" deviceName="rk3562-joystick" deviceGUID="1900a4dd726b333536322d6a6f797300">
		<input name="a" type="button" id="1" value="1" />
		<input name="b" type="button" id="0" value="1" />
		<input name="down" type="button" id="14" value="1" />
		<input name="hotkeyenable" type="button" id="10" value="1" />
		<input name="left" type="button" id="15" value="1" />
		<input name="leftanalogdown" type="axis" id="1" value="1" />
		<input name="leftanalogleft" type="axis" id="0" value="-1" />
		<input name="leftanalogright" type="axis" id="0" value="1" />
		<input name="leftanalogup" type="axis" id="1" value="-1" />
		<input name="leftshoulder" type="button" id="4" value="1" />
		<input name="leftthumb" type="button" id="11" value="1" />
		<input name="lefttrigger" type="button" id="6" value="1" />
		<input name="right" type="button" id="16" value="1" />
		<input name="rightanalogdown" type="axis" id="4" value="1" />
		<input name="rightanalogleft" type="axis" id="3" value="-1" />
		<input name="rightanalogright" type="axis" id="3" value="1" />
		<input name="rightanalogup" type="axis" id="4" value="-1" />
		<input name="rightshoulder" type="button" id="5" value="1" />
		<input name="rightthumb" type="button" id="12" value="1" />
		<input name="righttrigger" type="button" id="7" value="1" />
		<input name="select" type="button" id="10" value="1" />
		<input name="start" type="button" id="9" value="1" />
		<input name="up" type="button" id="13" value="1" />
		<input name="x" type="button" id="3" value="1" />
		<input name="y" type="button" id="2" value="1" />
	</inputConfig>
</inputList>
"#;

/// Returns `true` when `yabasanshiro`'s `input.cfg` is missing, doesn't reference
/// `rk3562-joystick`, or omits the `hotkeyenable` binding required for the `HOME` menu.
pub fn yabasanshiro_input_cfg_needs_heal(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    !trimmed.contains("rk3562-joystick")
        || !trimmed.contains("name=\"hotkeyenable\"")
        || trimmed.contains("name=\"select\" type=\"button\" id=\"8\"")
}

pub fn execute_launch_plan_cancellable(
    plan: &LaunchPlan,
    hook: &dyn LaunchHook,
    cancel_flag: Option<&std::sync::atomic::AtomicBool>,
) -> Result<i32, String> {
    execute_launch_plan_cancellable_with_opts(
        plan,
        hook,
        cancel_flag,
        RetroarchAutoStateOpts::default(),
    )
}

pub fn execute_launch_plan_cancellable_with_opts(
    plan: &LaunchPlan,
    hook: &dyn LaunchHook,
    cancel_flag: Option<&std::sync::atomic::AtomicBool>,
    auto_state_opts: RetroarchAutoStateOpts,
) -> Result<i32, String> {
    hook.pre_launch(plan)?;
    let is_wayland_sandbox = plan
        .command
        .args
        .iter()
        .any(|a| a == CHROOT_WAYLAND_RUN_SCRIPT);
    if plan.command.program == Path::new(EMMC_BRIDGE_BIN) {
        // Prevent baseos-emmc-bridge from creating /mnt/sdcard/Roms/PORTS when Games/Ports is absent.
        if Path::new("/mnt/sdcard/Games").is_dir() && !Path::new("/mnt/sdcard/Games/Ports").exists() {
            let _ = std::fs::create_dir_all("/mnt/sdcard/Games/Ports");
        }
        if is_wayland_sandbox {
            let _ = Command::new(EMMC_BRIDGE_BIN).arg("mount").status();
            let _ = std::fs::create_dir_all("/run/emmc-storage/.config/fluxui");
            // Override PipeWire default PCM inside chroot so FMOD/ALSA apps route to rk817 hardware.
            const CHROOT_ASOUND_CONF: &str = "pcm.!default {\n    type plug\n    slave.pcm \"hw:0,0\"\n}\nctl.!default {\n    type hw\n    card 0\n}\n";
            let asound_path = Path::new("/run/emmc-storage/.config/asound.conf");
            if std::fs::read_to_string(asound_path).ok().as_deref() != Some(CHROOT_ASOUND_CONF) {
                let _ = std::fs::write(asound_path, CHROOT_ASOUND_CONF);
            }
            let mali_dir = Path::new("/run/emmc-sys/tmp/mali-wayland");
            let _ = std::fs::create_dir_all(mali_dir);
            let pkg_dir = std::env::var_os("FLUXOS_PACKAGE_DIR")
                .map(PathBuf::from);
            let exe_path = std::env::current_exe().ok();
            let stub_src = resolve_rkcrypto_stub_from(
                pkg_dir.as_deref(),
                exe_path.as_deref(),
                Path::new("/mnt/sdcard/Frontends/fluxui/lib/librkcrypto.so"),
            );
            if let Some(src_rk) = stub_src {
                copy_file_if_changed(&src_rk, &mali_dir.join("librkcrypto.so"));
                // With the harmless librkcrypto.so stub in place, stock /usr/lib/libSDL2-2.0.so.0
                // (SDL 2.32.8 with Wayland + _udev_device_get_action) works without rebooting.
                for stale in ["libSDL2-2.0.so.0", "libSDL2-2.0.so", "libSDL2.so"] {
                    let p = mali_dir.join(stale);
                    if std::fs::symlink_metadata(&p).is_ok() {
                        let _ = std::fs::remove_file(&p);
                    }
                }
            } else {
                let host_sdl2 = Path::new("/usr/lib/aarch64-linux-gnu/libSDL2-2.0.so.0.3000.0");
                if host_sdl2.is_file() {
                    let dst_sdl2 = mali_dir.join("libSDL2-2.0.so.0");
                    if !dst_sdl2.is_file() {
                        let _ = std::fs::copy(host_sdl2, &dst_sdl2);
                    }
                    #[cfg(unix)]
                    for alias in ["libSDL2-2.0.so", "libSDL2.so"] {
                        let link = mali_dir.join(alias);
                        if !link.exists() {
                            let _ = std::os::unix::fs::symlink("libSDL2-2.0.so.0", link);
                        }
                    }
                }
            }
            let bezel_hook_src = resolve_bezel_hook_from(
                pkg_dir.as_deref(),
                exe_path.as_deref(),
                Path::new("/mnt/sdcard/Frontends/fluxui/lib/libflux_bezel_hook.so"),
            );
            if let Some(src_hook) = bezel_hook_src {
                copy_file_if_changed(&src_hook, &mali_dir.join("libflux_bezel_hook.so"));
            }
            let _ = std::fs::remove_file(HOST_WAYLAND_BEZEL_HIDE);
            if let Some(raw_src) = auto_state_opts.wayland_bezel_raw.as_deref() {
                if raw_src.is_file() {
                    let _ = std::fs::copy(raw_src, HOST_WAYLAND_BEZEL_RAW);
                } else {
                    let _ = std::fs::remove_file(HOST_WAYLAND_BEZEL_RAW);
                }
            } else {
                let _ = std::fs::remove_file(HOST_WAYLAND_BEZEL_RAW);
            }
            let host_sr = Path::new("/usr/lib/aarch64-linux-gnu/libsamplerate.so.0.2.2");
            if host_sr.is_file() {
                let dst_sr = mali_dir.join("libsamplerate.so.0");
                if !dst_sr.is_file() {
                    let _ = std::fs::copy(host_sr, &dst_sr);
                }
            }
            #[cfg(unix)]
            write_exec_script_if_changed(
                Path::new(HOST_WAYLAND_RUN_SCRIPT),
                build_wayland_sandbox_script(),
            );
        }
        if plan
            .command
            .args
            .iter()
            .any(|a| a == CHROOT_RETROARCH_APPEND_CFG)
        {
            if Path::new("/mnt/sdcard/Saves").is_dir() && !plan.platform_id.is_empty() {
                let _ = std::fs::create_dir_all(
                    Path::new("/mnt/sdcard/Saves").join(&plan.platform_id),
                );
                let _ = std::fs::create_dir_all(
                    Path::new("/mnt/sdcard/Saves/retroarch").join(&plan.platform_id),
                );
            }
            let _ = std::fs::write(
                CHROOT_RETROARCH_APPEND_CFG,
                build_chroot_retroarch_cfg_with_opts(&plan.platform_id, auto_state_opts.clone()),
            );
        }
        if plan.platform_id == "dc" {
            let _ = Command::new(EMMC_BRIDGE_BIN).arg("mount").status();
            let dst = Path::new("/run/emmc-storage/.config/flycast");
            let src = Path::new("/run/emmc-sys/usr/config/flycast");
            if !dst.join("emu.cfg").exists() && src.is_dir() {
                let _ = std::fs::create_dir_all("/run/emmc-storage/.config");
                let _ = Command::new("cp").args(["-rf"]).arg(src).arg(dst).status();
            }
            let emu_cfg = dst.join("emu.cfg");
            if let Ok(raw) = std::fs::read_to_string(&emu_cfg) {
                let patched = patch_flycast_emu_cfg(&raw);
                if patched != raw {
                    let _ = std::fs::write(&emu_cfg, patched);
                }
            }
            let mapping_cfg = dst.join("mappings/SDL_retrogame_joypad.cfg");
            if let Ok(raw) = std::fs::read_to_string(&mapping_cfg) {
                let patched = patch_flycast_mapping_cfg(&raw);
                if patched != raw {
                    let _ = std::fs::write(&mapping_cfg, patched.clone());
                }
                let rk_cfg = dst.join("mappings/SDL_rk3562-joystick.cfg");
                let rk_patched = patched.replace("mapping_name = RetroGame Joypad", "mapping_name = rk3562-joystick");
                if std::fs::read_to_string(&rk_cfg).ok().as_deref() != Some(rk_patched.as_str()) {
                    let _ = std::fs::write(&rk_cfg, rk_patched);
                }
            }
            let _ = std::fs::create_dir_all("/run/emmc-storage/roms/bios/dc");
            #[cfg(unix)]
            {
                let flycast_data = Path::new("/run/emmc-storage/.local/share/flycast");
                let tf_dc_saves = Path::new("/mnt/sdcard/Saves/dc");
                ensure_chroot_save_symlink(flycast_data, tf_dc_saves, "/storage/saves/dc");
                let bios_src = Path::new("/storage/roms/bios/dc/dc_boot.bin");
                if Path::new("/run/emmc-storage/roms/bios/dc/dc_boot.bin").exists() {
                    let link = tf_dc_saves.join("dc_boot.bin");
                    if !link.exists() {
                        let _ = std::os::unix::fs::symlink(bios_src, link);
                    }
                }
            }
        }
        if plan.platform_id == "ss" {
            let _ = Command::new(EMMC_BRIDGE_BIN).arg("mount").status();
            if is_wayland_sandbox {
                let dst = Path::new("/run/emmc-storage/.config/yabasanshiro");
                let src = Path::new("/run/emmc-sys/usr/config/yabasanshiro");
                let _ = std::fs::create_dir_all(dst);
                if src.is_dir() && !dst.join(".config").exists() && src.join(".config").is_file() {
                    let _ = std::fs::copy(src.join(".config"), dst.join(".config"));
                }
                let keymap_path = dst.join("keymapv2.json");
                let existing_km = std::fs::read_to_string(&keymap_path).unwrap_or_default();
                if yabasanshiro_keymap_needs_heal(&existing_km) {
                    let _ = std::fs::write(&keymap_path, YABASANSHIRO_RK3562_KEYMAP);
                }
                let input_cfg_path = dst.join("input.cfg");
                let existing_ic = std::fs::read_to_string(&input_cfg_path).unwrap_or_default();
                if yabasanshiro_input_cfg_needs_heal(&existing_ic) {
                    let _ = std::fs::write(&input_cfg_path, YABASANSHIRO_RK3562_INPUT_CFG);
                }
                #[cfg(unix)]
                {
                    ensure_chroot_save_symlink(
                        Path::new("/run/emmc-storage/.local/share/yabasanshiro"),
                        Path::new("/mnt/sdcard/Saves/ss"),
                        "/storage/saves/ss",
                    );
                }
            } else {
                let core_opts = Path::new("/run/emmc-storage/.config/retroarch/retroarch-core-options.cfg");
                if let Some(parent) = core_opts.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let existing = std::fs::read_to_string(core_opts).unwrap_or_default();
                let patched = upsert_retroarch_core_options(
                    &existing,
                    &[
                        ("yabasanshiro_frameskip", "enabled"),
                        ("yabasanshiro_resolution_mode", "original"),
                        ("yabasanshiro_rbg_resolution_mode", "original"),
                        ("yabasanshiro_sh2coretype", "dynarec"),
                    ],
                );
                if patched != existing {
                    let _ = std::fs::write(core_opts, patched);
                }
            }
        }
        if plan.platform_id == "n64" {
            let _ = Command::new(EMMC_BRIDGE_BIN).arg("mount").status();
            let core_opts = Path::new("/run/emmc-storage/.config/retroarch/retroarch-core-options.cfg");
            if let Some(parent) = core_opts.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let existing = std::fs::read_to_string(core_opts).unwrap_or_default();
            let patched = upsert_retroarch_core_options(&existing, n64_core_options());
            if patched != existing {
                let _ = std::fs::write(core_opts, patched);
            }
        }
        if plan.platform_id == "nds" {
            let _ = Command::new(EMMC_BRIDGE_BIN).arg("mount").status();
            let dst = Path::new("/run/emmc-storage/.config/drastic");
            let src = Path::new("/run/emmc-sys/usr/config/drastic");
            let _ = std::fs::create_dir_all(dst.join("config"));
            let _ = std::fs::create_dir_all(dst.join("system"));
            let _ = std::fs::create_dir_all("/run/emmc-storage/roms/savestates/nds");
            let _ = std::fs::create_dir_all("/run/emmc-storage/roms/nds");
            if !dst.join("config/drastic.cfg").exists() && src.join("config").is_dir() {
                copy_missing_files(&src.join("config"), &dst.join("config"));
            }
            let drastic_cfg = dst.join("config/drastic.cfg");
            if let Ok(raw) = std::fs::read_to_string(&drastic_cfg) {
                let patched = patch_drastic_cfg(&raw);
                if patched != raw {
                    let _ = std::fs::write(&drastic_cfg, patched);
                }
            }
            if src.join("system").is_dir() {
                copy_missing_files(&src.join("system"), &dst.join("system"));
            }
            let bios_candidates = [
                Path::new("/mnt/sdcard/Bios"),
                Path::new("/mnt/sdcard/BIOS"),
                Path::new("/run/emmc-storage/roms/bios"),
            ];
            for bios_dir in bios_candidates {
                if sync_nds_real_bios(bios_dir, &dst.join("system"), "/storage/roms/bios") > 0 {
                    break;
                }
            }
            #[cfg(unix)]
            {
                for name in [
                    "drastic",
                    "drastic_logo_0.raw",
                    "drastic_logo_1.raw",
                    "game_database.xml",
                    "lib",
                    "resources",
                    "usrcheat.dat",
                    "usrcheat_chs.dat",
                ] {
                    let link_path = dst.join(name);
                    if !link_path.exists() {
                        let _ = std::os::unix::fs::symlink(
                            format!("/usr/config/drastic/{name}"),
                            &link_path,
                        );
                    }
                }
                let gptk_dst = dst.join("drastic.gptk");
                if let Ok(raw) = std::fs::read_to_string(src.join("drastic.gptk")) {
                    let patched = patch_drastic_gptk(&raw);
                    if std::fs::symlink_metadata(&gptk_dst).is_ok_and(|m| m.file_type().is_symlink()) {
                        let _ = std::fs::remove_file(&gptk_dst);
                    }
                    if std::fs::read_to_string(&gptk_dst).ok().as_deref() != Some(patched.as_str()) {
                        let _ = std::fs::write(&gptk_dst, patched);
                    }
                }
                if !dst.join("backup").exists() {
                    let _ = std::os::unix::fs::symlink("/storage/roms/nds", dst.join("backup"));
                }
                if !dst.join("savestates").exists() {
                    let _ = std::os::unix::fs::symlink(
                        "/storage/roms/savestates/nds",
                        dst.join("savestates"),
                    );
                }
                let script = "#!/bin/sh\ncd /storage/.config/drastic || exit 1\nexport LD_LIBRARY_PATH=\"/storage/.config/drastic/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}\"\nexport SDL_GAMECONTROLLERCONFIG=\"1900a4dd726b333536322d6a6f797300,rk3562-joystick,a:b1,b:b0,x:b2,y:b3,back:b8,start:b9,guide:b10,leftshoulder:b4,rightshoulder:b5,lefttrigger:b6,righttrigger:b7,leftstick:b11,rightstick:b12,dpup:b13,dpdown:b14,dpleft:b15,dpright:b16,leftx:a0,lefty:a1,rightx:a3,righty:a4,platform:Linux,\"\nexec ./drastic \"$@\"\n";
                write_exec_script_if_changed(&dst.join("flux-launch.sh"), script);
            }
        }
        if plan.platform_id == "psp" {
            let _ = Command::new(EMMC_BRIDGE_BIN).arg("mount").status();
            let dst = Path::new("/run/emmc-storage/.config/ppsspp");
            let src = Path::new("/run/emmc-sys/usr/config/ppsspp");
            if src.is_dir() {
                let _ = std::fs::create_dir_all(dst);
                if !dst.join("PSP").exists() && src.join("PSP").is_dir() {
                    let _ = Command::new("cp")
                        .args(["-rf"])
                        .arg(src.join("PSP"))
                        .arg(dst.join("PSP"))
                        .status();
                }
                #[cfg(unix)]
                {
                    let assets_dst = dst.join("assets");
                    let is_real_dir = std::fs::symlink_metadata(&assets_dst)
                        .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink());
                    if is_real_dir {
                        let _ = std::fs::remove_dir_all(&assets_dst);
                    }
                    if std::fs::symlink_metadata(&assets_dst).is_err() {
                        let _ = std::os::unix::fs::symlink("/usr/config/ppsspp/assets", &assets_dst);
                    }
                    ensure_chroot_save_symlink(
                        &dst.join("PSP/SAVEDATA"),
                        Path::new("/mnt/sdcard/Saves/psp/SAVEDATA"),
                        "/storage/saves/psp/SAVEDATA",
                    );
                    ensure_chroot_save_symlink(
                        &dst.join("PSP/PPSSPP_STATE"),
                        Path::new("/mnt/sdcard/Saves/psp/PPSSPP_STATE"),
                        "/storage/saves/psp/PPSSPP_STATE",
                    );
                }
            }
            let controls_ini = dst.join("PSP/SYSTEM/controls.ini");
            if let Ok(raw) = std::fs::read_to_string(&controls_ini) {
                let patched = patch_ppsspp_controls_ini(&raw);
                if patched != raw {
                    let _ = std::fs::write(&controls_ini, patched);
                }
            }
            let ppsspp_ini = dst.join("PSP/SYSTEM/ppsspp.ini");
            let align_marker = dst.join("PSP/SYSTEM/.flux-bezel-aligned");
            if auto_state_opts.wayland_bezel_raw.is_some() {
                if let Some(hole) = auto_state_opts.wayland_bezel_hole {
                    if let Some(parent) = ppsspp_ini.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let raw = std::fs::read_to_string(&ppsspp_ini).unwrap_or_default();
                    let patched = patch_ppsspp_graphics_bezel_ini(&raw, hole);
                    if patched != raw {
                        let _ = std::fs::write(&ppsspp_ini, patched);
                    }
                    let _ = std::fs::write(&align_marker, "1\n");
                }
            } else if align_marker.is_file() {
                if let Ok(raw) = std::fs::read_to_string(&ppsspp_ini) {
                    let restored = reset_ppsspp_graphics_bezel_ini(&raw);
                    if restored != raw {
                        let _ = std::fs::write(&ppsspp_ini, restored);
                    }
                }
                let _ = std::fs::remove_file(&align_marker);
            }
        }
        if plan.platform_id == "ports" {
            let _ = Command::new(EMMC_BRIDGE_BIN).arg("mount").status();
            let cfg_dst = Path::new("/run/emmc-storage/.config/PortMaster");
            let cfg_src = Path::new("/run/emmc-sys/usr/config/PortMaster");
            if cfg_src.is_dir() {
                let _ = std::fs::create_dir_all(cfg_dst);
                for name in ["control.txt", "mapper.txt", "gamecontrollerdb.txt"] {
                    let s = cfg_src.join(name);
                    let d = cfg_dst.join(name);
                    if s.is_file() && !d.exists() {
                        let _ = std::fs::copy(&s, &d);
                    }
                }
                #[cfg(unix)]
                {
                    let rel_dst = cfg_dst.join("release");
                    let is_real_dir = std::fs::symlink_metadata(&rel_dst)
                        .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink());
                    if is_real_dir {
                        let _ = std::fs::remove_dir_all(&rel_dst);
                    }
                    if std::fs::symlink_metadata(&rel_dst).is_err() {
                        let _ = std::os::unix::fs::symlink("/usr/config/PortMaster/release", &rel_dst);
                    }
                }
            }
            let detected_pm_dirs = crate::portmaster::detect_portmaster_dirs(None);
            #[cfg(unix)]
            if let Some(primary_pm_dir) = detected_pm_dirs.first() {
                let chroot_pm_dir = map_host_rom_to_chroot(primary_pm_dir);
                let xdg_share = Path::new("/run/emmc-storage/.local/share");
                let _ = std::fs::create_dir_all(xdg_share);
                let xdg_pm_link = xdg_share.join("PortMaster");
                let needs_link = std::fs::read_link(&xdg_pm_link).ok().as_deref()
                    != Some(Path::new(&chroot_pm_dir));
                if needs_link {
                    if let Ok(meta) = std::fs::symlink_metadata(&xdg_pm_link) {
                        if meta.file_type().is_symlink() || meta.is_file() {
                            let _ = std::fs::remove_file(&xdg_pm_link);
                        } else if meta.is_dir() {
                            let _ = std::fs::remove_dir_all(&xdg_pm_link);
                        }
                    }
                    let _ = std::os::unix::fs::symlink(&chroot_pm_dir, &xdg_pm_link);
                }
            }
            for pm_dir in &detected_pm_dirs {
                let mod_empty = pm_dir.join("mod_.txt");
                if let Ok(raw) = std::fs::read_to_string(&mod_empty) {
                    if raw.contains("mod_${CFW_NAME}.txt") {
                        let patched = raw.replace("mod_${CFW_NAME}.txt", "mod_JELOS.txt");
                        let _ = std::fs::write(&mod_empty, patched);
                    }
                }
            }
            let pm_cfg = crate::portmaster::PortMasterConfig::load(
                &crate::portmaster::PortMasterConfig::default_path(),
            );
            if pm_cfg.enabled {
                let _ = crate::portmaster::apply_portmaster_adaptation(&pm_cfg);
            }
        }
    }
    let mut cmd = Command::new(&plan.command.program);
    if plan.platform_id == "ports" && plan.command.program == Path::new(EMMC_BRIDGE_BIN) {
        if Path::new("/mnt/sdcard/Mods/portmaster-runtime/runtime.sqfs").is_file() {
            cmd.env("FLUXOS_PM_RUNTIME", "1");
        }
        let pm_cfg = crate::portmaster::PortMasterConfig::load(
            &crate::portmaster::PortMasterConfig::default_path(),
        );
        let launch_args = inject_portmaster_env_args(&plan.command.args, &pm_cfg);
        cmd.args(&launch_args);
    } else {
        cmd.args(&plan.command.args);
    }
    if plan.platform_id == "ss" && is_wayland_sandbox {
        let has_saturn_bios = [
            "/mnt/sdcard/Bios/saturn_bios.bin",
            "/mnt/sdcard/BIOS/saturn_bios.bin",
            "/run/emmc-storage/roms/bios/saturn_bios.bin",
        ]
        .iter()
        .any(|p| Path::new(p).is_file());
        if has_saturn_bios && !plan.command.args.iter().any(|a| a == "-b") {
            cmd.args(["-b", "/storage/roms/bios/saturn_bios.bin"]);
        }
    }
    if !plan.command.env.is_empty() {
        cmd.envs(&plan.command.env);
    }
    #[cfg(unix)]
    if plan.command.program == Path::new(EMMC_BRIDGE_BIN) {
        if let Ok(tty) = std::fs::File::open("/dev/tty1")
            .or_else(|_| std::fs::File::open("/dev/tty0"))
        {
            cmd.stdin(std::process::Stdio::from(tty));
        }
    }
    let code = if let Some(flag) = cancel_flag {
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn {}: {e}", plan.command.program.display()))?;
        let pid = child.id();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code().unwrap_or(-1),
                Ok(None) => {
                    if flag.load(std::sync::atomic::Ordering::Relaxed) {
                        eprintln!("FluxUI launch [{}]: force-killing external emulator pid={pid}", plan.platform_id);
                        #[cfg(unix)]
                        {
                            let pid_s = pid.to_string();
                            let _ = Command::new("pkill").args(["-TERM", "-P", &pid_s]).status();
                            let _ = Command::new("kill").args(["-TERM", &pid_s]).status();
                        }
                        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(300);
                        let mut exited = false;
                        while std::time::Instant::now() < deadline {
                            if let Ok(Some(_)) = child.try_wait() {
                                exited = true;
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(25));
                        }
                        if !exited {
                            #[cfg(unix)]
                            {
                                let pid_s = pid.to_string();
                                let _ = Command::new("pkill").args(["-KILL", "-P", &pid_s]).status();
                            }
                            let _ = child.kill();
                            let _ = child.wait();
                        }
                        if is_wayland_sandbox {
                            #[cfg(unix)]
                            {
                                let targets = [
                                    "gptokeyb",
                                    "gptokeyb2",
                                    "drastic_sense.sh",
                                    "drastic",
                                    "yabasanshiro",
                                    "flycast",
                                    "ppsspp",
                                    "PPSSPPSDL",
                                    "Celeste64",
                                    "weston",
                                    "seatd",
                                ];
                                let _ = Command::new("killall").arg("-15").args(targets).status();
                                std::thread::sleep(std::time::Duration::from_millis(200));
                                let _ = Command::new("killall").arg("-9").args(targets).status();
                            }
                        }
                        break -1;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(e) => return Err(format!("wait failed for {}: {e}", plan.command.program.display())),
            }
        }
    } else {
        let status = cmd
            .status()
            .map_err(|e| format!("failed to spawn {}: {e}", plan.command.program.display()))?;
        status.code().unwrap_or(-1)
    };
    hook.post_exit(plan, code)?;
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{MediaType, PlatformCategory};

    fn sample_platform(id: &str, runner: RunnerKind, core: &str) -> PlatformDef {
        PlatformDef {
            id: id.into(),
            name: id.to_uppercase(),
            category: PlatformCategory::Handheld,
            media_type: MediaType::Cart,
            theme_color: "#38BDF8".into(),
            led_color: "blue".into(),
            rom_dir: id.to_uppercase(),
            extensions: vec!["gba".into()],
            runner,
            core: core.into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            wayland: false,
            save_rule: None,
            perf_profile: None,
        }
    }

    fn sample_game(rom_path: &str) -> GameEntry {
        GameEntry {
            id: "test-game".into(),
            title: "Test Game".into(),
            rom_path: PathBuf::from(rom_path),
            cover_path: None,
            disc_paths: vec![PathBuf::from(rom_path)],
        }
    }

    #[test]
    fn maps_host_games_and_roms_paths_to_chroot_storage_roms() {
        assert_eq!(
            map_host_rom_to_chroot(Path::new("/mnt/sdcard/Games/GBA/minish.gba")),
            "/storage/roms/GBA/minish.gba"
        );
        assert_eq!(
            map_host_rom_to_chroot(Path::new("/mnt/sdcard/Roms/PS/ff7.chd")),
            "/storage/roms/PS/ff7.chd"
        );
        assert_eq!(
            map_host_rom_to_chroot(Path::new("/mnt/sdcard/Games/Ports/celeste.sh")),
            "/storage/roms/ports/celeste.sh"
        );
        assert_eq!(
            map_host_rom_to_chroot(Path::new("/mnt/sdcard/Roms/Ports/Celeste64.sh")),
            "/storage/roms/Ports/Celeste64.sh"
        );
        assert!(build_chroot_retroarch_cfg("ps1").contains("system_directory = \"/storage/roms/bios\""));
        assert_eq!(
            map_host_rom_to_chroot(Path::new("/custom/roms/demo.nes")),
            "/custom/roms/demo.nes"
        );
        assert_eq!(
            map_host_bezel_to_chroot(Path::new("/mnt/sdcard/Bezels/gba/sp.cfg")).as_deref(),
            Some("/storage/bezels/gba/sp.cfg")
        );
        assert_eq!(map_host_bezel_to_chroot(Path::new("/tmp/other.cfg")), None);
    }

    #[test]
    fn ensures_bezel_overlay_cfg_without_overwriting_custom_cfg() {
        let root = std::env::temp_dir().join(format!("fluxui_bezel_cfg_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let png = root.join("gba_classic.png");
        std::fs::write(&png, b"\x89PNG").unwrap();

        let cfg = ensure_bezel_overlay_cfg(&png).expect("cfg generated");
        let generated = std::fs::read_to_string(&cfg).unwrap();
        assert!(generated.contains("overlays = 1"));
        assert!(generated.contains("overlay0_overlay = \"gba_classic.png\""));
        assert!(generated.contains("overlay0_full_screen = true"));
        assert!(generated.contains("overlay0_descs = 0"));

        // Custom .cfg must be preserved verbatim.
        std::fs::write(&cfg, "overlays = 1\n# custom\n").unwrap();
        let cfg2 = ensure_bezel_overlay_cfg(&png).expect("cfg preserved");
        assert_eq!(std::fs::read_to_string(&cfg2).unwrap(), "overlays = 1\n# custom\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn patches_flycast_emu_cfg_to_alsa_and_upserts_core_options() {
        let raw = "[audio]\nbackend = pulse\n\n[config]\npvr.AutoSkipFrame = 1\nrend.Resolution = 240\n";
        let patched = patch_flycast_emu_cfg(raw);
        assert!(patched.contains("backend = alsa"));
        assert!(!patched.contains("backend = pulse"));
        assert!(patched.contains("pvr.AutoSkipFrame = 1"));
        assert!(patched.contains("rend.Resolution = 240"));

        let opts = "yabasanshiro_frameskip = \"disabled\"\nother_opt = \"foo\"\n";
        let updated = upsert_retroarch_core_options(
            opts,
            &[
                ("yabasanshiro_frameskip", "enabled"),
                ("yabasanshiro_resolution_mode", "original"),
            ],
        );
        assert!(updated.contains("yabasanshiro_frameskip = \"enabled\""));
        assert!(updated.contains("yabasanshiro_resolution_mode = \"original\""));
        assert!(updated.contains("other_opt = \"foo\""));
    }

    #[test]
    fn builds_retroarch_and_emmc_bridge_commands_for_device() {
        let gba = sample_platform("gba", RunnerKind::Retroarch, "mgba_libretro.so");
        let gba_game = sample_game("/mnt/sdcard/Games/GBA/minish.gba");
        let plan = build_launch_plan_with_bridge(&gba, &gba_game, true);
        assert_eq!(plan.command.program, PathBuf::from(EMMC_BRIDGE_BIN));
        assert_eq!(
            plan.command.args,
            vec![
                "exec",
                "/usr/bin/env",
                "LD_PRELOAD=/usr/lib/libmali.so.1",
                "/usr/bin/retroarch",
                "--appendconfig",
                "/tmp/fluxui-ra.cfg",
                "-L",
                "/usr/lib/libretro/mgba_libretro.so",
                "/storage/roms/GBA/minish.gba",
            ]
        );

        let psp = sample_platform("psp", RunnerKind::EmmcBridge, "ppsspp");
        let psp_game = sample_game("/mnt/sdcard/Games/PSP/ridge.iso");
        let psp_plan = build_launch_plan_with_bridge(&psp, &psp_game, true);
        assert_eq!(psp_plan.command.program, PathBuf::from(EMMC_BRIDGE_BIN));
        assert_eq!(
            psp_plan.command.args,
            vec!["exec", "ppsspp", "/storage/roms/PSP/ridge.iso"]
        );
    }

    #[test]
    fn builds_retroarch_fallback_command_without_bridge() {
        let gba = sample_platform("gba", RunnerKind::Retroarch, "mgba_libretro.so");
        let gba_game = sample_game("/mnt/sdcard/Games/GBA/minish.gba");
        let plan = build_launch_plan_with_bridge(&gba, &gba_game, false);
        assert_eq!(plan.command.program, PathBuf::from("retroarch"));
        assert_eq!(
            plan.command.args,
            vec!["-L", "mgba_libretro.so", "/mnt/sdcard/Games/GBA/minish.gba"]
        );
    }

    #[test]
    fn expands_custom_args_and_env_for_emmc_bridge_and_direct() {
        let mut emu = sample_platform("psp", RunnerKind::EmmcBridge, "/usr/bin/ppsspp");
        emu.args = vec!["--fullscreen".into(), "{chroot_rom}".into(), "--core={core}".into()];
        emu.env.insert("SDL_AUDIODRIVER".into(), "alsa".into());
        let game = sample_game("/mnt/sdcard/Games/PSP/ridge.iso");
        let plan = build_launch_plan_with_bridge(&emu, &game, true);
        assert_eq!(
            plan.command.args,
            vec![
                "exec",
                "/usr/bin/env",
                "SDL_AUDIODRIVER=alsa",
                "/usr/bin/ppsspp",
                "--fullscreen",
                "/storage/roms/PSP/ridge.iso",
                "--core=/usr/bin/ppsspp",
            ]
        );

        let mut direct = sample_platform("pico8", RunnerKind::Direct, "/usr/bin/pico8");
        direct.args = vec!["-run".into(), "{rom}".into()];
        direct.env.insert("HOME".into(), "/mnt/sdcard".into());
        let dplan = build_launch_plan_with_bridge(&direct, &game, false);
        assert_eq!(dplan.command.program, PathBuf::from("/usr/bin/pico8"));
        assert_eq!(dplan.command.args, vec!["-run", "/mnt/sdcard/Games/PSP/ridge.iso"]);
        assert_eq!(dplan.command.env.get("HOME").map(String::as_str), Some("/mnt/sdcard"));
    }

    #[test]
    fn builds_wayland_sandbox_launch_plan_and_script() {
        let mut nds = sample_platform(
            "nds",
            RunnerKind::EmmcBridge,
            "/storage/.config/drastic/flux-launch.sh",
        );
        nds.wayland = true;
        nds.args = vec!["{chroot_rom}".into()];
        nds.env.insert("SDL_AUDIODRIVER".into(), "alsa".into());
        let game = sample_game("/mnt/sdcard/Roms/NDS/MarioKart.nds");
        let plan = build_launch_plan_with_bridge(&nds, &game, true);
        assert_eq!(plan.command.program, PathBuf::from(EMMC_BRIDGE_BIN));
        assert_eq!(
            plan.command.args,
            vec![
                "exec",
                CHROOT_WAYLAND_RUN_SCRIPT,
                "/usr/bin/env",
                "SDL_AUDIODRIVER=alsa",
                "/storage/.config/drastic/flux-launch.sh",
                "/storage/roms/NDS/MarioKart.nds",
            ]
        );

        let script = build_wayland_sandbox_script();
        assert!(script.contains("rm -f /run/seatd.sock"));
        assert!(script.contains("/usr/bin/seatd-launch"));
        assert!(script.contains("/usr/bin/weston"));
        assert!(script.contains("--shell=kiosk"));
        assert!(script.contains("SDL_VIDEODRIVER=wayland"));
        assert!(script.contains("AUDIODEV=plughw:0,0"));
        assert!(script.contains("SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS=1"));
        assert!(script.contains("LIBDECOR_PLUGIN_DIR=/nonexistent"));
        assert!(script.contains("FLUX_BEZEL_RAW=\"/tmp/flux-bezel.rgba\""));
        assert!(script.contains("LD_PRELOAD=\"/tmp/mali-wayland/libflux_bezel_hook.so\""));
        assert!(script.contains("trap cleanup EXIT INT TERM"));
    }

    #[test]
    fn syncs_only_exact_size_nds_real_bios_files() {
        let root = std::env::temp_dir().join(format!("fluxui_nds_bios_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bios = root.join("bios");
        let sys = root.join("system");
        std::fs::create_dir_all(&bios).unwrap();

        std::fs::write(bios.join("bios7.bin"), vec![0x77u8; 16_384]).unwrap();
        std::fs::write(bios.join("nds_bios_arm9.bin"), vec![0x99u8; 4_096]).unwrap();
        // Wrong firmware size (131072 instead of 262144) must NOT be synced.
        std::fs::write(bios.join("firmware.bin"), vec![0x11u8; 131_072]).unwrap();

        let count = sync_nds_real_bios(&bios, &sys, "/storage/roms/bios");
        assert_eq!(count, 2);
        assert!(std::fs::symlink_metadata(sys.join("nds_bios_arm7.bin")).is_ok());
        assert!(std::fs::symlink_metadata(sys.join("nds_bios_arm9.bin")).is_ok());
        assert!(std::fs::symlink_metadata(sys.join("nds_firmware.bin")).is_err());
        #[cfg(unix)]
        {
            assert_eq!(
                std::fs::read_link(sys.join("nds_bios_arm7.bin")).unwrap(),
                PathBuf::from("/storage/roms/bios/bios7.bin")
            );
            assert_eq!(
                std::fs::read_link(sys.join("nds_bios_arm9.bin")).unwrap(),
                PathBuf::from("/storage/roms/bios/nds_bios_arm9.bin")
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn patches_retroarch_drastic_ppsspp_flycast_home_menu_and_n64_options() {
        let ra = build_chroot_retroarch_cfg("n64");
        assert!(ra.contains("input_enable_hotkey_btn = \"nul\""));
        assert!(ra.contains("input_menu_toggle_btn = \"10\""));
        assert!(ra.contains("savefiles_in_content_dir = \"true\""));
        assert!(ra.contains("savestates_in_content_dir = \"false\""));
        assert!(ra.contains("savestate_directory = \"/storage/saves/retroarch/n64\""));
        assert!(ra.contains("cheat_database_path = \"/storage/cheats\""));
        assert!(ra.contains("overlay_directory = \"/storage/bezels\""));

        let dcfg = patch_drastic_cfg(
            "controls_b[CONTROL_INDEX_UP] = 1038\ncontrols_b[CONTROL_INDEX_MENU] = 1035\n",
        );
        assert!(dcfg.contains("controls_b[CONTROL_INDEX_UP] = 1037"));
        assert!(dcfg.contains("controls_b[CONTROL_INDEX_MENU] = 1034"));
        assert!(dcfg.contains("controls_a[CONTROL_INDEX_A] = 1025"));
        assert!(dcfg.contains("controls_b[CONTROL_INDEX_UI_SELECT] = 1025"));

        let gptk = patch_drastic_gptk("back = \\\nstart = \\\nb_hk = m\n");
        assert!(gptk.contains("guide = m"));
        let gptk2 = patch_drastic_gptk("guide = enter\nb_hk = m\n");
        assert!(gptk2.contains("guide = m"));
        assert!(!gptk2.contains("guide = enter"));

        let ini = patch_ppsspp_controls_ini("[ControlMapping]\nUp = 10-19\n");
        assert!(ini.contains("Pause = 1-111,10-110,10-198"));

        let fly = patch_flycast_mapping_cfg("[digital]\nbind8 = 8:btn_menu\nbind9 = 9:btn_start\n");
        assert!(fly.contains("bind8 = 10:btn_menu"));
        assert!(!fly.contains("8:btn_menu"));

        let n64 = upsert_retroarch_core_options("", n64_core_options());
        assert!(n64.contains("mupen64plus-cpucore = \"dynamic_recompiler\""));
        assert!(n64.contains("mupen64plus-EnableFBEmulation = \"False\""));
        assert!(n64.contains("mupen64plus-43screensize = \"320x240\""));
        assert!(n64.contains("mupen64plus-ThreadedRenderer = \"True\""));
    }

    #[test]
    fn computes_and_patches_ppsspp_bezel_layout_and_resets_cleanly() {
        // Standard centered 16:9 hole on 1024x768 (1024x580 centered at y=94)
        let centered_hole = WaylandBezelHole {
            x: 0,
            y: 94,
            w: 1024,
            h: 580,
            canvas_w: 1024,
            canvas_h: 768,
        };
        let (ox, oy, sc) = compute_ppsspp_bezel_layout(centered_hole);
        assert!((ox - 0.5).abs() < 0.01);
        assert!((oy - 0.5).abs() < 0.01);
        assert!((sc - 1.0).abs() < 0.01);

        // Top-shifted bezel with bottom chin (y=20, w=960, h=544)
        let top_hole = WaylandBezelHole {
            x: 32,
            y: 20,
            w: 960,
            h: 544,
            canvas_w: 1024,
            canvas_h: 768,
        };
        let (ox2, oy2, sc2) = compute_ppsspp_bezel_layout(top_hole);
        assert!((ox2 - 0.5).abs() < 0.01);
        assert!(oy2 < 0.15, "expected top-aligned offset_y, got {oy2}");
        assert!((sc2 - 0.9375).abs() < 0.01);

        let raw = "[General]\nFirstRun = False\n\n[Graphics]\nDisplayStretch = True\nDisplayOffsetY = 0.500000\n\n[Sound]\nEnable = True\n";
        let patched = patch_ppsspp_graphics_bezel_ini(raw, top_hole);
        assert!(patched.contains("DisplayStretch = False"));
        assert!(patched.contains(&format!("DisplayOffsetY = {oy2:.6}")));
        assert!(patched.contains(&format!("DisplayScale = {sc2:.6}")));
        assert!(patched.contains("[Sound]\nEnable = True"));

        let restored = reset_ppsspp_graphics_bezel_ini(&patched);
        assert!(restored.contains("DisplayOffsetX = 0.500000"));
        assert!(restored.contains("DisplayOffsetY = 0.500000"));
        assert!(restored.contains("DisplayScale = 1.000000"));
    }

    #[test]
    fn resolves_rkcrypto_stub_and_bezel_hook_paths_by_priority() {
        let tmp = std::env::temp_dir().join("fluxui_test_rkcrypto_stub");
        let _ = std::fs::remove_dir_all(&tmp);
        let pkg_lib = tmp.join("pkg").join("lib");
        let exe_dir = tmp.join("other").join("bin");
        let exe_parent_lib = tmp.join("other").join("lib");
        let fallback = tmp.join("fallback").join("librkcrypto.so");
        std::fs::create_dir_all(&pkg_lib).unwrap();
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::create_dir_all(&exe_parent_lib).unwrap();
        std::fs::create_dir_all(fallback.parent().unwrap()).unwrap();

        std::fs::write(fallback.as_path(), b"fb").unwrap();
        let exe_path = exe_dir.join("fluxui");
        assert_eq!(
            resolve_rkcrypto_stub_from(None, Some(&exe_path), &fallback),
            Some(fallback.clone())
        );

        let exe_stub = exe_parent_lib.join("librkcrypto.so");
        std::fs::write(&exe_stub, b"exe").unwrap();
        assert_eq!(
            resolve_rkcrypto_stub_from(None, Some(&exe_path), &fallback),
            Some(exe_stub)
        );

        let pkg_stub = pkg_lib.join("librkcrypto.so");
        std::fs::write(&pkg_stub, b"pkg").unwrap();
        assert_eq!(
            resolve_rkcrypto_stub_from(Some(&tmp.join("pkg")), Some(&exe_path), &fallback),
            Some(pkg_stub)
        );

        let pkg_hook = pkg_lib.join("libflux_bezel_hook.so");
        std::fs::write(&pkg_hook, b"hook").unwrap();
        assert_eq!(
            resolve_bezel_hook_from(
                Some(&tmp.join("pkg")),
                Some(&exe_path),
                &tmp.join("fallback/libflux_bezel_hook.so")
            ),
            Some(pkg_hook)
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn patches_portmaster_device_info_sdl_resolution() {
        let raw = "# get current resolution\nRESOLUTION=$(\"$SCRIPT_DIR/sdl_resolution.$DEVICE_ARCH\" 2> /dev/null | grep -a 'Current' | awk -F ': ' '{print $2}')\nunset SCRIPT_DIR\n";
        let patched = patch_portmaster_device_info(raw);
        assert!(patched.contains("RESOLUTION=\"1024x768\""));
        assert!(!patched.contains("sdl_resolution."));
        assert!(patched.contains("DISPLAY_WIDTH=1024"));
        assert!(patched.contains("DISPLAY_HEIGHT=768"));
        assert!(patched.contains("ASPECT_X=4"));
        assert!(patched.contains("ASPECT_Y=3"));
        assert!(patched.contains("unset SCRIPT_DIR"));
    }

    #[test]
    fn injects_portmaster_env_args_after_wayland_script() {
        let base = vec![
            "exec".to_string(),
            CHROOT_WAYLAND_RUN_SCRIPT.to_string(),
            "/bin/bash".to_string(),
            "/storage/roms/ports/PortMaster.sh".to_string(),
        ];
        let cfg = crate::portmaster::PortMasterConfig::default();
        let injected = inject_portmaster_env_args(&base, &cfg);
        assert_eq!(injected[0], "exec");
        assert_eq!(injected[1], CHROOT_WAYLAND_RUN_SCRIPT);
        assert_eq!(injected[2], "/usr/bin/env");
        assert!(injected.iter().any(|a| a.starts_with("SDL_GAMECONTROLLERCONFIG=") && a.contains("a:b1,b:b0")));
        assert!(injected.iter().any(|a| a == "DISPLAY_WIDTH=1024"));
        assert!(injected.iter().any(|a| a == "ASPECT_X=4"));
        assert_eq!(injected.last().unwrap(), "/storage/roms/ports/PortMaster.sh");
    }

    #[test]
    fn retroarch_cfg_injects_auto_save_and_auto_load() {
        let def = build_chroot_retroarch_cfg("gba");
        assert!(def.contains("savestate_auto_save = \"true\""));
        assert!(def.contains("savestate_auto_load = \"true\""));
        assert!(def.contains("input_overlay_enable = \"false\""));

        let skip = build_chroot_retroarch_cfg_with_opts(
            "gba",
            RetroarchAutoStateOpts {
                auto_save: true,
                auto_load: false,
                overlay_path: Some("/storage/bezels/gba/sp.cfg".into()),
                ..Default::default()
            },
        );
        assert!(skip.contains("savestate_auto_save = \"true\""));
        assert!(skip.contains("savestate_auto_load = \"false\""));
        assert!(skip.contains("input_overlay_enable = \"true\""));
        assert!(skip.contains("input_overlay = \"/storage/bezels/gba/sp.cfg\""));

        let off = build_chroot_retroarch_cfg_with_opts(
            "ps1",
            RetroarchAutoStateOpts {
                auto_save: false,
                auto_load: false,
                overlay_path: None,
                ..Default::default()
            },
        );
        assert!(off.contains("savestate_auto_save = \"false\""));
        assert!(off.contains("savestate_auto_load = \"false\""));
    }

    #[test]
    fn builds_saturn_wayland_plan_and_heals_empty_yabasanshiro_keymap() {
        let mut ss = sample_platform("ss", RunnerKind::EmmcBridge, "/usr/bin/yabasanshiro");
        ss.wayland = true;
        ss.args = vec!["-r".into(), "2".into(), "-i".into(), "{chroot_rom}".into()];
        ss.env.insert("SDL_AUDIODRIVER".into(), "alsa".into());
        let game = sample_game("/mnt/sdcard/Roms/SATURN/Panzer Dragoon II Zwei (USA).chd");
        let plan = build_launch_plan_with_bridge(&ss, &game, true);
        assert_eq!(plan.command.program, PathBuf::from(EMMC_BRIDGE_BIN));
        assert_eq!(
            plan.command.args,
            vec![
                "exec",
                CHROOT_WAYLAND_RUN_SCRIPT,
                "/usr/bin/env",
                "SDL_AUDIODRIVER=alsa",
                "/usr/bin/yabasanshiro",
                "-r",
                "2",
                "-i",
                "/storage/roms/SATURN/Panzer Dragoon II Zwei (USA).chd",
            ]
        );

        assert!(yabasanshiro_keymap_needs_heal(""));
        let broken = "\"id\": -1,".repeat(10);
        assert!(yabasanshiro_keymap_needs_heal(&broken));
        assert!(!yabasanshiro_keymap_needs_heal(YABASANSHIRO_RK3562_KEYMAP));
        assert!(YABASANSHIRO_RK3562_KEYMAP.contains("0_rk3562-joystick_1900a4dd726b333536322d6a6f797300"));
        assert!(YABASANSHIRO_RK3562_KEYMAP.contains("\"start\": { \"id\": 9"));

        assert!(yabasanshiro_input_cfg_needs_heal(""));
        assert!(yabasanshiro_input_cfg_needs_heal("<inputList></inputList>"));
        assert!(yabasanshiro_input_cfg_needs_heal(
            "<inputConfig deviceName=\"rk3562-joystick\"></inputConfig>"
        ));
        assert!(!yabasanshiro_input_cfg_needs_heal(YABASANSHIRO_RK3562_INPUT_CFG));
        assert!(YABASANSHIRO_RK3562_INPUT_CFG.contains("name=\"hotkeyenable\" type=\"button\" id=\"10\""));
        assert!(YABASANSHIRO_RK3562_INPUT_CFG.contains("name=\"select\" type=\"button\" id=\"10\""));
        assert!(yabasanshiro_input_cfg_needs_heal(
            "<inputConfig deviceName=\"rk3562-joystick\"><input name=\"hotkeyenable\" id=\"10\"/><input name=\"select\" type=\"button\" id=\"8\" value=\"1\"/></inputConfig>"
        ));

        assert_eq!(
            resolve_chroot_core_path("/run/emmc-sys/usr/lib/libretro/yabasanshiro_libretro.so"),
            "/usr/lib/libretro/yabasanshiro_libretro.so"
        );
        assert_eq!(
            resolve_chroot_core_path("/usr/lib/libretro/pcsx_rearmed_libretro.so"),
            "/usr/lib/libretro/pcsx_rearmed_libretro.so"
        );
        assert_eq!(
            resolve_chroot_core_path("mgba_libretro.so"),
            "/usr/lib/libretro/mgba_libretro.so"
        );
    }
}
