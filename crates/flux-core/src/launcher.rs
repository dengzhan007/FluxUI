use crate::platform::{PlatformDef, RunnerKind};
use crate::scanner::GameEntry;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const EMMC_BRIDGE_BIN: &str = "/usr/sbin/baseos-emmc-bridge";
pub const CHROOT_RETROARCH_BIN: &str = "/usr/bin/retroarch";
pub const CHROOT_RETROARCH_APPEND_CFG: &str = "/tmp/fluxui-ra.cfg";
pub const CHROOT_LIBRETRO_DIR: &str = "/usr/lib/libretro";
pub const CHROOT_WAYLAND_RUN_SCRIPT: &str = "/storage/.config/fluxui/flux-wayland-run.sh";
pub const HOST_WAYLAND_RUN_SCRIPT: &str = "/run/emmc-storage/.config/fluxui/flux-wayland-run.sh";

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

pub fn resolve_chroot_core_path(core: &str) -> String {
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
/// - Full `rk3562-joystick` button/axis map + hotkeys (`SELECT+START` exit, `SELECT+X` menu)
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
input_enable_hotkey_btn = \"8\"
input_exit_emulator_btn = \"9\"
input_menu_toggle_btn = \"2\"
input_save_state_btn = \"5\"
input_load_state_btn = \"4\"
";

pub fn build_chroot_retroarch_cfg(platform_id: &str) -> String {
    let mut cfg = String::from(CHROOT_RETROARCH_CFG_CONTENT);
    if !platform_id.is_empty() {
        let save_dir = format!("/storage/saves/{platform_id}");
        cfg.push_str(&format!(
            "savefile_directory = \"{save_dir}\"\nsavestate_directory = \"{save_dir}\"\n"
        ));
    }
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
  export SDL_VIDEODRIVER=wayland
  export SDL_AUDIODRIVER=alsa
  export AUDIODEV=plughw:0,0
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
  rm -f /run/seatd.sock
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

pub fn execute_launch_plan_cancellable(
    plan: &LaunchPlan,
    hook: &dyn LaunchHook,
    cancel_flag: Option<&std::sync::atomic::AtomicBool>,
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
            }
            let _ = std::fs::write(
                CHROOT_RETROARCH_APPEND_CFG,
                build_chroot_retroarch_cfg(&plan.platform_id),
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
            let _ = std::fs::create_dir_all("/run/emmc-storage/roms/bios/dc");
            #[cfg(unix)]
            {
                let bios_src = Path::new("/storage/roms/bios/dc/dc_boot.bin");
                let flycast_data = Path::new("/run/emmc-storage/.local/share/flycast");
                if Path::new("/run/emmc-storage/roms/bios/dc/dc_boot.bin").exists() {
                    let _ = std::fs::create_dir_all(flycast_data);
                    let link = flycast_data.join("dc_boot.bin");
                    if !link.exists() {
                        let _ = std::os::unix::fs::symlink(bios_src, link);
                    }
                }
            }
        }
        if plan.platform_id == "ss" {
            let _ = Command::new(EMMC_BRIDGE_BIN).arg("mount").status();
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
            if src.join("system").is_dir() {
                copy_missing_files(&src.join("system"), &dst.join("system"));
            }
            #[cfg(unix)]
            {
                for name in [
                    "drastic",
                    "drastic.gptk",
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
                if !dst.join("backup").exists() {
                    let _ = std::os::unix::fs::symlink("/storage/roms/nds", dst.join("backup"));
                }
                if !dst.join("savestates").exists() {
                    let _ = std::os::unix::fs::symlink(
                        "/storage/roms/savestates/nds",
                        dst.join("savestates"),
                    );
                }
                let script = "#!/bin/sh\ncd /storage/.config/drastic || exit 1\nexport LD_LIBRARY_PATH=\"/storage/.config/drastic/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}\"\nGPTOKEYB_PID=\"\"\nif command -v gptokeyb >/dev/null 2>&1 && [ -e drastic.gptk ]; then\n  gptokeyb -k \"drastic\" -c \"drastic.gptk\" --killsignal 15 &\n  GPTOKEYB_PID=$!\nfi\n./drastic \"$@\"\nSTATUS=$?\nif [ -n \"$GPTOKEYB_PID\" ]; then\n  kill -9 \"$GPTOKEYB_PID\" 2>/dev/null || :\nfi\nexit \"$STATUS\"\n";
                write_exec_script_if_changed(&dst.join("flux-launch.sh"), script);
            }
        }
        if plan.platform_id == "psp" {
            let _ = Command::new(EMMC_BRIDGE_BIN).arg("mount").status();
            let dst = Path::new("/run/emmc-storage/.config/ppsspp");
            let src = Path::new("/run/emmc-sys/usr/config/ppsspp");
            if !dst.exists() && src.is_dir() {
                let _ = std::fs::create_dir_all("/run/emmc-storage/.config");
                let _ = Command::new("cp").args(["-rf"]).arg(src).arg(dst).status();
            }
        }
        if plan.platform_id == "ports" {
            let _ = Command::new(EMMC_BRIDGE_BIN).arg("mount").status();
            let cfg_dst = Path::new("/run/emmc-storage/.config/PortMaster");
            let cfg_src = Path::new("/run/emmc-sys/usr/config/PortMaster");
            if !cfg_dst.join("mapper.txt").exists() && cfg_src.is_dir() {
                let _ = std::fs::create_dir_all("/run/emmc-storage/.config");
                let _ = Command::new("cp").args(["-rf"]).arg(cfg_src).arg(cfg_dst).status();
            }
            let pm_dir = Path::new("/run/emmc-storage/roms/ports/PortMaster");
            if !pm_dir.join("control.txt").exists() {
                let _ = Command::new(EMMC_BRIDGE_BIN)
                    .args([
                        "exec",
                        "/usr/bin/unzip",
                        "-oq",
                        "/usr/config/PortMaster/release/PortMaster.zip",
                        "-d",
                        "/storage/roms/ports/",
                    ])
                    .status();
                let _ = std::fs::create_dir_all(pm_dir);
                let _ = std::fs::copy(cfg_src.join("control.txt"), pm_dir.join("control.txt"));
                let _ = std::fs::copy(cfg_src.join("mapper.txt"), pm_dir.join("mapper.txt"));
            }
        }
    }
    let mut cmd = Command::new(&plan.command.program);
    cmd.args(&plan.command.args);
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
                                    "drastic_sense.sh",
                                    "drastic",
                                    "yabasanshiro",
                                    "flycast",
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
        assert!(script.contains("trap cleanup EXIT INT TERM"));
    }
}
