pub mod fast_resume;
pub mod history;
pub mod launcher;
pub mod pegasus;
pub mod platform;
pub mod portmaster;
pub mod scanner;
pub mod search;

pub use fast_resume::{
    FAST_RESUME_ATTEMPTING_FILE, FAST_RESUME_FILE, FastResumeEntry, FastResumeStartup,
    check_startup_fast_resume, clear_attempting, clear_fast_resume, default_fast_resume_dir,
    fast_resume_attempting_path, fast_resume_path, is_attempting, load_fast_resume,
    mark_attempting, save_fast_resume,
};
pub use history::{
    GamePlayMeta, PlayStatsStore, default_play_stats_path, format_play_duration, now_unix_secs,
};
pub use launcher::{
    LaunchCommand, LaunchHook, LaunchPlan, NoopLaunchHook, RetroarchAutoStateOpts,
    WaylandBezelHole, build_chroot_retroarch_cfg_with_opts, build_launch_plan,
    execute_launch_plan, execute_launch_plan_cancellable,
    execute_launch_plan_cancellable_with_opts,
};
pub use pegasus::{
    PegasusCollection, PegasusGame, PegasusImportItem, PegasusImportPlan, PegasusImportReport,
    PegasusMetaEntry, execute_pegasus_import, find_pegasus_metadata_file, parse_pegasus_metadata,
    plan_pegasus_import,
};
pub use platform::{
    MediaType, PlatformCatalog, PlatformCategory, PlatformDef, PlatformSaveRule, RunnerKind,
    default_platforms_overlay_dir, discover_emmc_cores,
};
pub use portmaster::{
    EMMC_OFFLINE_PORTMASTER_ZIP_CANDIDATES, PORTMASTER_RELEASE_ZIP_URL, PortMasterApplyReport,
    PortMasterConfig, PortMasterStatus, apply_portmaster_adaptation,
    apply_portmaster_adaptation_in, detect_offline_portmaster_zip, detect_portmaster_dirs,
    inspect_portmaster_status, inspect_portmaster_status_in, is_portmaster_installed,
    portmaster_launch_env, preferred_portmaster_ports_dir, resolve_portmaster_download_url,
};
pub use scanner::{
    GameEntry, PlatformLibrary, find_platform_dir, game_rel_dir, scan_library, scan_platform,
};
pub use search::{hanzi_pinyin_initial, match_score, matches_query, text_initials};
