use crate::platform::{PlatformDef, RunnerKind};
use crate::scanner::GameEntry;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const EMMC_BRIDGE_BIN: &str = "/usr/sbin/baseos-emmc-bridge";
pub const CHROOT_RETROARCH_BIN: &str = "/usr/bin/retroarch";
pub const CHROOT_RETROARCH_APPEND_CFG: &str = "/tmp/fluxui-ra.cfg";
pub const CHROOT_LIBRETRO_DIR: &str = "/usr/lib/libretro";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchCommand {
    pub program: PathBuf,
    pub args: Vec<String>,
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
    for prefix in [
        "/mnt/sdcard/Games/Ports/",
        "/mnt/sdcard/Roms/PORTS/",
        "/mnt/sdcard/Roms/ports/",
    ] {
        if let Some(rel) = normalized.strip_prefix(prefix) {
            return format!("/storage/roms/ports/{rel}");
        }
    }
    for prefix in ["/mnt/sdcard/Games/", "/mnt/sdcard/Roms/"] {
        if let Some(rel) = normalized.strip_prefix(prefix) {
            return format!("/storage/roms/{rel}");
        }
    }
    if normalized == "/mnt/sdcard/Games" || normalized == "/mnt/sdcard/Roms" {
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

pub fn build_launch_plan_with_bridge(
    platform: &PlatformDef,
    game: &GameEntry,
    use_emmc_bridge: bool,
) -> LaunchPlan {
    let host_rom = game.rom_path.to_string_lossy().to_string();
    let command = match platform.runner {
        RunnerKind::Retroarch => {
            if use_emmc_bridge {
                LaunchCommand {
                    program: PathBuf::from(EMMC_BRIDGE_BIN),
                    args: vec![
                        "exec".into(),
                        CHROOT_RETROARCH_BIN.into(),
                        "--appendconfig".into(),
                        CHROOT_RETROARCH_APPEND_CFG.into(),
                        "-L".into(),
                        resolve_chroot_core_path(&platform.core),
                        map_host_rom_to_chroot(&game.rom_path),
                    ],
                }
            } else {
                LaunchCommand {
                    program: PathBuf::from("retroarch"),
                    args: vec!["-L".into(), platform.core.clone(), host_rom],
                }
            }
        }
        RunnerKind::EmmcBridge => LaunchCommand {
            program: PathBuf::from(EMMC_BRIDGE_BIN),
            args: vec![
                "exec".into(),
                platform.core.clone(),
                map_host_rom_to_chroot(&game.rom_path),
            ],
        },
        RunnerKind::Direct => LaunchCommand {
            program: PathBuf::from(&platform.core),
            args: vec![host_rom],
        },
    };

    LaunchPlan {
        platform_id: platform.id.clone(),
        game_title: game.title.clone(),
        led_color: platform.led_color.clone(),
        command,
    }
}

pub fn execute_launch_plan(plan: &LaunchPlan, hook: &dyn LaunchHook) -> Result<i32, String> {
    hook.pre_launch(plan)?;
    if plan.command.program == Path::new(EMMC_BRIDGE_BIN)
        && plan
            .command
            .args
            .iter()
            .any(|a| a == CHROOT_RETROARCH_APPEND_CFG)
    {
        // BaseOS uses BusyBox mdev (no udevd /run/udev), so RetroArch's default udev
        // input driver fails inside chroot; force sdl2 input + joypad via /tmp bind.
        let _ = std::fs::write(
            CHROOT_RETROARCH_APPEND_CFG,
            "input_driver = \"sdl2\"\ninput_joypad_driver = \"sdl2\"\n",
        );
    }
    let status = Command::new(&plan.command.program)
        .args(&plan.command.args)
        .status()
        .map_err(|e| format!("failed to spawn {}: {e}", plan.command.program.display()))?;
    let code = status.code().unwrap_or(-1);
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
            map_host_rom_to_chroot(Path::new("/custom/roms/demo.nes")),
            "/custom/roms/demo.nes"
        );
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
}
