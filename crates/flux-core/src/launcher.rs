use crate::platform::{PlatformDef, RunnerKind};
use crate::scanner::GameEntry;
use std::path::PathBuf;
use std::process::Command;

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

pub fn build_launch_plan(platform: &PlatformDef, game: &GameEntry) -> LaunchPlan {
    let rom_arg = game.rom_path.to_string_lossy().to_string();
    let command = match platform.runner {
        RunnerKind::Retroarch => LaunchCommand {
            program: PathBuf::from("retroarch"),
            args: vec!["-L".into(), platform.core.clone(), rom_arg],
        },
        RunnerKind::EmmcBridge => LaunchCommand {
            program: PathBuf::from("/usr/sbin/baseos-emmc-bridge"),
            args: vec!["exec".into(), platform.core.clone(), rom_arg],
        },
        RunnerKind::Direct => LaunchCommand {
            program: PathBuf::from(&platform.core),
            args: vec![rom_arg],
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
    let status = Command::new(&plan.command.program)
        .args(&plan.command.args)
        .status()
        .map_err(|e| format!("failed to spawn {}: {e}", plan.command.program.display()))?;
    let code = status.code().unwrap_or(-1);
    hook.post_exit(plan, code)?;
    Ok(code)
}
