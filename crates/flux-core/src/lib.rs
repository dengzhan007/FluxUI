pub mod history;
pub mod launcher;
pub mod platform;
pub mod portmaster;
pub mod scanner;
pub mod search;

pub use history::{
    GamePlayMeta, PlayStatsStore, default_play_stats_path, format_play_duration, now_unix_secs,
};
pub use launcher::{
    LaunchCommand, LaunchHook, LaunchPlan, NoopLaunchHook, build_launch_plan, execute_launch_plan,
    execute_launch_plan_cancellable,
};
pub use platform::{
    MediaType, PlatformCatalog, PlatformCategory, PlatformDef, PlatformSaveRule, RunnerKind,
    default_platforms_overlay_dir, discover_emmc_cores,
};
pub use portmaster::{
    PortMasterApplyReport, PortMasterConfig, PortMasterStatus, apply_portmaster_adaptation,
    inspect_portmaster_status, portmaster_launch_env,
};
pub use scanner::{
    GameEntry, PlatformLibrary, find_platform_dir, game_rel_dir, scan_library, scan_platform,
};
pub use search::{hanzi_pinyin_initial, match_score, matches_query, text_initials};
