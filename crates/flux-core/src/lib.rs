pub mod bios;
pub mod bios_scan;
pub mod fast_resume;
pub mod history;
pub mod i18n;
pub mod launcher;
pub mod pegasus;
pub mod platform;
pub mod portmaster;
pub mod save_guard;
pub mod scanner;
pub mod search;

pub use bios::{
    BiosEntryStatus, BiosFileInfo, BiosFileState, BiosSpec, PLATFORM_BIOS_CATALOG,
    PlatformBiosDef, PlatformBiosReport, bios_core_options_for_platform,
    discover_boot_anim_bios_files, inspect_all_bios, inspect_platform_bios, is_safe_bios_rel_path,
    list_installed_bios_files, normalize_bios_platform_id, prepare_effective_system_dir,
    resolve_bios_dir_from_games,
};
pub use bios_scan::{
    BiosScanReport, CoreBiosProbe, MissingBiosCoreRef, MissingBiosItem,
    inspect_missing_bios_for_core_files, inspect_missing_bios_for_cores,
    platforms_for_core_filename, resolve_auto_bios_rel_path,
};
pub use fast_resume::{
    FAST_RESUME_ATTEMPTING_FILE, FAST_RESUME_FILE, FastResumeEntry, FastResumeStartup,
    check_startup_fast_resume, clear_attempting, clear_fast_resume, default_fast_resume_dir,
    fast_resume_attempting_path, fast_resume_path, is_attempting, load_fast_resume,
    mark_attempting, save_fast_resume,
};
pub use history::{
    GamePlayMeta, PlayStatsStore, default_play_stats_path, format_play_duration, now_unix_secs,
};
pub use i18n::{
    BUILTIN_I18N_ENTRIES, DEFAULT_LOCALE, EN_LOCALE, ExternalLocaleFile, LocalePackInfo,
    builtin_en_strings, builtin_zh_strings, list_available_locales, load_locale_strings,
    normalize_locale_code, tr,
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
pub use save_guard::{
    BATTERY_SAVE_EXTENSIONS, ResumeGuardDecision, SAVE_GUARD_VERSION, SaveGuardEntry,
    SaveGuardMeta, collect_battery_save_paths, crc32_bytes, crc32_file, resume_guard_path,
    retroarch_auto_state_path, verify_resume_guard, write_resume_guard,
};
pub use scanner::{
    GameEntry, PlatformLibrary, find_platform_dir, game_rel_dir, load_library_cache,
    save_library_cache, scan_library, scan_platform,
};
pub use search::{hanzi_pinyin_initial, match_score, matches_query, text_initials};
