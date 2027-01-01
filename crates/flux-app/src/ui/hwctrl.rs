//! Hardware control helpers for Pocket AIS (RK3562):
//! - PWM backlight discovery, 5..=100% mapping, and 0-off for sleep
//! - RK3562 `cpufreq` & Mali-G52 `devfreq` 4-tier OPP scaling (`PowerSave` / `Balanced` / `Performance` / `Max`)
//!   plus dedicated ultra-low-power `Sleep` state (`powersave` min OPP)
//! - Linux S3 Suspend-to-RAM (`mem` / `deep`) ultra-low-power standby with graceful fallback
//! - Power supply / charging detection so idle auto-sleep preserves USB/ADB while charging
//! - CPU/GPU frequency & governor status reader for Web UI
//! - RK3562 MIPI-DSI panel dynamic refresh-rate control (`/sys/kernel/fluxos_panel/`)

use flux_mod::PerfProfile;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PerfCacheKey {
    Sleep,
    MenuAnimPin,
    MenuDynamic(PerfProfile),
    Standard(PerfProfile),
}

/// Cache of the last applied CPU/GPU/DMC tuning state so dedicated `Sleep`, `MenuAnimPin`,
/// and `MenuDynamic` never collide with generic `PerfProfile` transitions.
static LAST_APPLIED_STATE: Mutex<Option<PerfCacheKey>> = Mutex::new(None);

/// Optional join handle for the early `boot-dvfs` thread so `MenuPerfWorker` always waits for
/// initial Boot boost to finish before applying the first menu transition (zero race).
static BOOT_DVFS_HANDLE: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

pub fn register_boot_dvfs_handle(handle: std::thread::JoinHandle<()>) {
    let mut guard = BOOT_DVFS_HANDLE.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(handle);
}

pub fn wait_boot_dvfs_complete() {
    let handle = {
        let mut guard = BOOT_DVFS_HANDLE.lock().unwrap_or_else(|e| e.into_inner());
        guard.take()
    };
    if let Some(h) = handle {
        let _ = h.join();
    }
}

const DEFAULT_PANEL_REFRESH_ROOT: &str = "/sys/kernel/fluxos_panel";
const DEFAULT_PANEL_REFRESH_CONF: &str = "/data/fluxos/panel-refresh.conf";
pub const DEFAULT_PANEL_STOCK_MHZ: u32 = 59_851;
pub const DEFAULT_PANEL_SAFE_MIN_MHZ: u32 = 55_000;
pub const DEFAULT_PANEL_SAFE_MAX_MHZ: u32 = 60_500;
pub const PANEL_STOCK_TOLERANCE_MHZ: u32 = 50;

/// Last applied non-stock panel refresh rate (in mHz), or `None` when at stock / unknown.
static LAST_PANEL_REFRESH_MHZ: Mutex<Option<u32>> = Mutex::new(None);

pub fn panel_refresh_root() -> PathBuf {
    std::env::var_os("FLUXUI_PANEL_REFRESH_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_PANEL_REFRESH_ROOT))
}

pub fn panel_refresh_conf_path() -> PathBuf {
    std::env::var_os("FLUXUI_PANEL_REFRESH_CONF")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_PANEL_REFRESH_CONF))
}

pub fn is_panel_refresh_supported_in(root: &Path) -> bool {
    root.join("refresh_mhz").exists() && root.join("reset").exists()
}

#[allow(dead_code)]
pub fn is_panel_refresh_supported() -> bool {
    is_panel_refresh_supported_in(&panel_refresh_root())
}

fn read_sysfs_u32(path: &Path) -> Option<u32> {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
}

/// Read `(stock_mhz, safe_min_mhz, safe_max_mhz)` from sysfs + optional calibrated
/// `/data/fluxos/panel-refresh.conf` (`SAFE_MIN_MHZ=...`, `SAFE_MAX_MHZ=...`).
/// Calibrated conf bounds take precedence over kernel defaults when valid.
pub fn read_panel_refresh_bounds_in(root: &Path, conf_path: &Path) -> (u32, u32, u32) {
    let stock = read_sysfs_u32(&root.join("stock_mhz")).unwrap_or(DEFAULT_PANEL_STOCK_MHZ);
    let mut safe_min =
        read_sysfs_u32(&root.join("safe_min_mhz")).unwrap_or(DEFAULT_PANEL_SAFE_MIN_MHZ);
    let mut safe_max =
        read_sysfs_u32(&root.join("safe_max_mhz")).unwrap_or(DEFAULT_PANEL_SAFE_MAX_MHZ);

    if let Ok(raw) = fs::read_to_string(conf_path) {
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim();
                let val_str = v.trim().trim_matches('"').trim_matches('\'');
                if let Ok(val) = val_str.parse::<u32>() {
                    if key == "SAFE_MIN_MHZ" && val >= 45_000 {
                        safe_min = val;
                    } else if key == "SAFE_MAX_MHZ" && val <= 66_500 {
                        safe_max = val;
                    }
                }
            }
        }
    }

    if safe_min > safe_max {
        safe_min = DEFAULT_PANEL_SAFE_MIN_MHZ;
        safe_max = DEFAULT_PANEL_SAFE_MAX_MHZ;
    }
    (stock, safe_min, safe_max)
}

/// Check whether the panel sysfs is present and its safe refresh-rate lower bound allows 50 Hz PAL mode.
pub fn panel_supports_50hz_in(root: &Path, conf_path: &Path) -> bool {
    if !is_panel_refresh_supported_in(root) {
        return false;
    }
    let (_, safe_min, _) = read_panel_refresh_bounds_in(root, conf_path);
    safe_min <= 50_000
}

/// Cached check whether the active panel's safe refresh-rate lower bound allows 50 Hz PAL mode.
/// Reads `/sys/kernel/fluxos_panel/safe_min_mhz` + `/data/fluxos/panel-refresh.conf` once per process
/// so UI rendering never performs per-frame sysfs I/O.
pub fn panel_supports_50hz() -> bool {
    static SUPPORTS_50HZ: OnceLock<bool> = OnceLock::new();
    *SUPPORTS_50HZ.get_or_init(|| {
        panel_supports_50hz_in(&panel_refresh_root(), &panel_refresh_conf_path())
    })
}

/// Detect common No-Intro / Redump / GoodTools PAL region tags in a ROM filename.
pub fn is_pal_rom_name(rom_path: &Path) -> bool {
    let Some(name) = rom_path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    const PAL_TOKENS: &[&str] = &[
        "(e)",
        "(eu)",
        "(eur)",
        "(europe)",
        "(pal)",
        "(uk)",
        "(fr)",
        "(france)",
        "(de)",
        "(germany)",
        "(es)",
        "(spain)",
        "(it)",
        "(italy)",
        "(nl)",
        "(netherlands)",
        "(se)",
        "(sweden)",
        "(au)",
        "(australia)",
        "[e]",
        "[pal]",
    ];
    PAL_TOKENS.iter().any(|tok| lower.contains(tok))
}

/// Native platform refresh rate in millihertz (mHz) when exact core FPS is unavailable
/// (e.g. external RetroArch or standalone emulators).
pub fn default_platform_refresh_mhz(platform_id: &str, rom_path: &Path) -> Option<u32> {
    let pid = platform_id.trim().to_ascii_lowercase();
    let is_pal = is_pal_rom_name(rom_path);
    match pid.as_str() {
        // Handhelds are region-independent
        "gb" | "gbc" | "gba" => Some(59_727),
        "nds" => Some(59_826),
        "psp" => Some(59_940),
        "ngp" | "ngpc" => Some(60_000),
        "gg" => Some(59_923),
        "lynx" => Some(60_000),
        "ws" | "wsc" => Some(75_470),
        // Home consoles: PAL 50.000 Hz vs NTSC native
        "fc" | "nes" | "fds" | "sfc" | "snes" => Some(if is_pal { 50_000 } else { 60_098 }),
        "md" | "genesis" | "sms" | "segacd" | "sega32x" | "32x" => {
            Some(if is_pal { 50_000 } else { 59_923 })
        }
        "pce" | "pcecd" | "tg16" | "sgx" => Some(59_826),
        "ps1" | "psx" | "n64" | "dc" | "ss" | "saturn" | "3do" | "ps2" | "gc" | "wii" => {
            Some(if is_pal { 50_000 } else { 59_940 })
        }
        "atari2600" | "atari7800" | "coleco" | "msx" => {
            Some(if is_pal { 50_000 } else { 59_940 })
        }
        "neogeo" | "neogeocd" => Some(59_186),
        "cps1" | "cps2" | "cps3" => Some(59_637),
        "fbneo" | "mame" | "naomi" | "atomiswave" | "arcade" => Some(60_000),
        _ => None,
    }
}

/// Resolve the safe target panel refresh rate (in mHz) for a game launch/resume.
/// Prefers exact `core_fps` when valid (`> 10.0 && < 120.0`), otherwise falls back to
/// `default_platform_refresh_mhz`. Any target outside `safe_min_mhz..=safe_max_mhz`
/// falls back safely to `stock_mhz`.
pub fn resolve_game_refresh_mhz(
    platform_id: &str,
    rom_path: &Path,
    core_fps: Option<f64>,
    stock_mhz: u32,
    safe_min_mhz: u32,
    safe_max_mhz: u32,
) -> u32 {
    let raw_target = core_fps
        .filter(|fps| fps.is_finite() && *fps > 10.0 && *fps < 120.0)
        .map(|fps| (fps * 1000.0).round() as u32)
        .or_else(|| default_platform_refresh_mhz(platform_id, rom_path));

    match raw_target {
        Some(mhz) if mhz >= safe_min_mhz && mhz <= safe_max_mhz => mhz,
        _ => stock_mhz,
    }
}

/// Restore the panel to its exact stock refresh rate (`59.851 Hz`) and cancel any pending revert timer.
pub fn reset_panel_refresh_in(root: &Path) -> bool {
    let reset_path = root.join("reset");
    if !reset_path.exists() {
        return false;
    }
    fs::write(&reset_path, "1\n").is_ok()
}

/// Apply `target_mhz` to `/sys/kernel/fluxos_panel/`.
/// - Gracefully no-ops (`None`) if the sysfs ABI is absent.
/// - If `target_mhz` is out of safe bounds or within `PANEL_STOCK_TOLERANCE_MHZ` of `stock_mhz`,
///   calls `reset` so the panel stays at exact stock VPLL (`59.851 Hz`) and returns `Some(stock_mhz)`.
/// - Otherwise writes `refresh_mhz` and immediately disarms `revert_ms` (`"0\n"`) so the kernel's
///   default 7-second safety revert timer does not snap back mid-game.
pub fn apply_panel_refresh_mhz_in(root: &Path, conf_path: &Path, target_mhz: u32) -> Option<u32> {
    if !is_panel_refresh_supported_in(root) {
        return None;
    }
    let (stock_mhz, safe_min_mhz, safe_max_mhz) = read_panel_refresh_bounds_in(root, conf_path);
    if target_mhz < safe_min_mhz
        || target_mhz > safe_max_mhz
        || target_mhz.abs_diff(stock_mhz) <= PANEL_STOCK_TOLERANCE_MHZ
    {
        let _ = reset_panel_refresh_in(root);
        return Some(stock_mhz);
    }
    if fs::write(root.join("refresh_mhz"), format!("{target_mhz}\n")).is_ok() {
        let revert_path = root.join("revert_ms");
        if revert_path.exists() {
            let _ = fs::write(&revert_path, "0\n");
        }
        Some(target_mhz)
    } else {
        None
    }
}

/// Apply the optimal panel refresh rate for a game launch/resume (deduplicated via `LAST_PANEL_REFRESH_MHZ`).
pub fn apply_panel_refresh_for_game(
    platform_id: &str,
    rom_path: &Path,
    core_fps: Option<f64>,
) -> Option<u32> {
    let root = panel_refresh_root();
    if !is_panel_refresh_supported_in(&root) {
        return None;
    }
    let conf_path = panel_refresh_conf_path();
    let (stock_mhz, safe_min_mhz, safe_max_mhz) = read_panel_refresh_bounds_in(&root, &conf_path);
    let target = resolve_game_refresh_mhz(
        platform_id,
        rom_path,
        core_fps,
        stock_mhz,
        safe_min_mhz,
        safe_max_mhz,
    );
    let effective = if target.abs_diff(stock_mhz) <= PANEL_STOCK_TOLERANCE_MHZ {
        stock_mhz
    } else {
        target
    };
    let mut guard = LAST_PANEL_REFRESH_MHZ
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if *guard == Some(effective) {
        return Some(effective);
    }
    let applied = apply_panel_refresh_mhz_in(&root, &conf_path, target);
    if let Some(val) = applied {
        *guard = if val == stock_mhz { None } else { Some(val) };
    }
    applied
}

/// Restore stock panel refresh rate (`59.851 Hz`) on return to menu, sleep, or exit.
pub fn reset_panel_refresh() -> bool {
    let mut guard = LAST_PANEL_REFRESH_MHZ
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *guard = None;
    reset_panel_refresh_in(&panel_refresh_root())
}

#[cfg(test)]
mod panel_refresh_tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_panel_tmp(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("fluxui_panel_{name}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detects_pal_roms_and_resolves_platform_and_core_fps_targets() {
        assert!(is_pal_rom_name(Path::new("/roms/sfc/Super Mario World (Europe).sfc")));
        assert!(is_pal_rom_name(Path::new("/roms/ps1/Crash Bandicoot (PAL).chd")));
        assert!(is_pal_rom_name(Path::new("/roms/md/Sonic [E].bin")));
        assert!(!is_pal_rom_name(Path::new("/roms/sfc/Super Mario World (USA).sfc")));
        assert!(is_pal_rom_name(Path::new("/roms/gba/Pokemon Emerald (Europe).gba")));

        // Handhelds ignore PAL tag and keep native LCD rate
        assert_eq!(
            default_platform_refresh_mhz("gba", Path::new("/roms/gba/Aria (Europe).gba")),
            Some(59_727)
        );
        assert_eq!(
            default_platform_refresh_mhz("fc", Path::new("/roms/fc/Mario (USA).nes")),
            Some(60_098)
        );
        assert_eq!(
            default_platform_refresh_mhz("fc", Path::new("/roms/fc/Mario (Europe).nes")),
            Some(50_000)
        );
        assert_eq!(
            default_platform_refresh_mhz("ps1", Path::new("/roms/ps1/FF7 (USA).chd")),
            Some(59_940)
        );
        assert_eq!(
            default_platform_refresh_mhz("ps1", Path::new("/roms/ps1/FF7 (EUR).chd")),
            Some(50_000)
        );

        // Exact core_fps overrides platform default when within safe bounds
        assert_eq!(
            resolve_game_refresh_mhz(
                "gba",
                Path::new("/roms/gba/test.gba"),
                Some(59.7275),
                59_851,
                49_500,
                60_500
            ),
            59_728
        );
        // Out-of-bounds 75.47 Hz WS/WSC safely falls back to stock_mhz
        assert_eq!(
            resolve_game_refresh_mhz(
                "wsc",
                Path::new("/roms/wsc/gunpey.wsc"),
                None,
                59_851,
                49_500,
                60_500
            ),
            59_851
        );
        // Invalid core_fps (0.0 or NaN) falls back to platform default
        assert_eq!(
            resolve_game_refresh_mhz(
                "sfc",
                Path::new("/roms/sfc/zelda (USA).sfc"),
                Some(0.0),
                59_851,
                49_500,
                60_500
            ),
            60_098
        );
    }

    #[test]
    fn panel_refresh_sysfs_apply_disarms_revert_honors_conf_and_resets_near_stock() {
        let tmp = make_panel_tmp("abi");
        let missing = tmp.join("nonexistent");
        assert!(!is_panel_refresh_supported_in(&missing));
        assert!(!panel_supports_50hz_in(&missing, &tmp.join("none.conf")));
        assert_eq!(apply_panel_refresh_mhz_in(&missing, &tmp.join("none.conf"), 50_000), None);
        assert!(!reset_panel_refresh_in(&missing));

        let sysfs = tmp.join("fluxos_panel");
        fs::create_dir_all(&sysfs).unwrap();
        fs::write(sysfs.join("stock_mhz"), "59851\n").unwrap();
        fs::write(sysfs.join("safe_min_mhz"), "49500\n").unwrap();
        fs::write(sysfs.join("safe_max_mhz"), "60500\n").unwrap();
        fs::write(sysfs.join("refresh_mhz"), "59851\n").unwrap();
        fs::write(sysfs.join("revert_ms"), "7000\n").unwrap();
        fs::write(sysfs.join("reset"), "0\n").unwrap();

        let conf = tmp.join("panel-refresh.conf");
        fs::write(&conf, "# calibrated\nSAFE_MIN_MHZ=48000\nSAFE_MAX_MHZ=62000\n").unwrap();

        assert!(is_panel_refresh_supported_in(&sysfs));
        assert!(panel_supports_50hz_in(&sysfs, &conf));
        fs::write(sysfs.join("safe_min_mhz"), "55000\n").unwrap();
        assert!(!panel_supports_50hz_in(&sysfs, &tmp.join("none.conf")));
        fs::write(sysfs.join("safe_min_mhz"), "49500\n").unwrap();
        assert_eq!(read_panel_refresh_bounds_in(&sysfs, &conf), (59_851, 48_000, 62_000));

        // Non-stock rate within calibrated conf bounds writes refresh_mhz and disarms revert_ms
        assert_eq!(apply_panel_refresh_mhz_in(&sysfs, &conf, 50_000), Some(50_000));
        assert_eq!(fs::read_to_string(sysfs.join("refresh_mhz")).unwrap().trim(), "50000");
        assert_eq!(fs::read_to_string(sysfs.join("revert_ms")).unwrap().trim(), "0");

        // Rate within 50 mHz of stock (59826 vs 59851) calls reset instead of tweaking VPLL
        assert_eq!(apply_panel_refresh_mhz_in(&sysfs, &conf, 59_826), Some(59_851));
        assert_eq!(fs::read_to_string(sysfs.join("reset")).unwrap().trim(), "1");

        // Out-of-bounds rate (75000) falls back to reset / stock
        fs::write(sysfs.join("reset"), "0\n").unwrap();
        assert_eq!(apply_panel_refresh_mhz_in(&sysfs, &conf, 75_000), Some(59_851));
        assert_eq!(fs::read_to_string(sysfs.join("reset")).unwrap().trim(), "1");

        let _ = fs::remove_dir_all(&tmp);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerfContext {
    /// Temporary full-speed boost during UI cold/warm startup (before SDL/GLES init and first
    /// render) until the first frame / boot crossfade completes, then drops to `Menu` (`PowerSave`).
    Boot,
    Menu,
    /// Dynamic background shader / ambient animation in the main menu: runs at `Balanced`
    /// (`CPU 600–1416 MHz`, `GPU 300–600 MHz`, `DMC 324–798 MHz`) so 60 Hz waves/particles
    /// never starve at `PowerSave` caps while staying cool.
    MenuDynamic,
    MenuAnim,
    /// Temporary full-speed boost during core/ROM load (`try_load_direct_core`) to accelerate
    /// large archive decompression and decryption before restoring the platform's `InGame` profile.
    GameLoad,
    InGame,
    Paused,
    FastForward,
    Sleep,
}

// Verified Pocket AIS (RK3562) OPP bounds:
// CPU policy0: 408 / 600 / 816 / 1008 / 1200 / 1416 / 1608 / 1800 / 2016 MHz
// GPU Mali-G52: 300 / 400 / 500 / 600 / 700 / 800 / 900 MHz
const CPU_POWERSAVE_MAX_KHZ: u64 = 1_008_000;
const CPU_BALANCED_MIN_KHZ: u64 = 600_000;
const CPU_BALANCED_MAX_KHZ: u64 = 1_416_000;
const CPU_PERFORMANCE_MIN_KHZ: u64 = 1_008_000;
const CPU_PERFORMANCE_MAX_KHZ: u64 = 1_800_000;
const CPU_MENU_ANIM_MIN_KHZ: u64 = 1_200_000;
const CPU_MENU_ANIM_MAX_KHZ: u64 = 1_800_000;
const CPU_STOCK_MAX_KHZ: u64 = 2_016_000;

const GPU_POWERSAVE_MAX_HZ: u64 = 400_000_000;
const GPU_BALANCED_MIN_HZ: u64 = 300_000_000;
const GPU_BALANCED_MAX_HZ: u64 = 600_000_000;
const GPU_MENU_ANIM_MIN_HZ: u64 = 400_000_000;
const GPU_MENU_ANIM_MAX_HZ: u64 = 700_000_000;
const GPU_PERFORMANCE_MIN_HZ: u64 = 500_000_000;
const GPU_PERFORMANCE_MAX_HZ: u64 = 800_000_000;

// Verified Pocket AIS (RK3562) DMC (DDR memory controller) OPPs:
// 324 / 528 / 780 / 798 MHz
const DMC_POWERSAVE_MAX_HZ: u64 = 528_000_000;
const DMC_PERFORMANCE_MIN_HZ: u64 = 528_000_000;

/// Resolve the effective CPU/GPU performance profile for the current context with strict 3-level
/// in-game precedence:
/// 1. Per-game override (`game_override`, ignoring `Auto`)
/// 2. Per-platform override (`platform_override`, ignoring `Auto`)
/// 3. If global is `Auto`: Mod/custom `platform_default` → built-in `flux_mod::default_platform_perf`
/// 4. Else fixed global profile (`PowerSave` / `Balanced` / `Performance` / `Max`)
///
/// `Menu` and `Paused` ALWAYS stay cool & 60 FPS at `PowerSave` regardless of global mode.
pub fn resolve_effective_perf_profile_for_game(
    global: PerfProfile,
    platform_override: Option<PerfProfile>,
    game_override: Option<PerfProfile>,
    platform_id: Option<&str>,
    platform_default: Option<PerfProfile>,
    context: PerfContext,
) -> PerfProfile {
    match context {
        PerfContext::Sleep | PerfContext::Menu | PerfContext::Paused => PerfProfile::PowerSave,
        PerfContext::MenuDynamic => match global {
            PerfProfile::Max | PerfProfile::Overclock => PerfProfile::Max,
            PerfProfile::Performance => PerfProfile::Performance,
            _ => PerfProfile::Balanced,
        },
        // Menu interaction/page-switch/boot-window burst: reports Performance, while
        // `apply_perf_state_for_context` pins DMC to 798 MHz (`performance`) with CPU 1200–1800 MHz
        // and GPU 400–700 MHz to eliminate RK3562 LPDDR retraining stutters.
        PerfContext::MenuAnim => PerfProfile::Performance,
        PerfContext::InGame => {
            if let Some(gov) = game_override.filter(|&p| p != PerfProfile::Auto) {
                gov
            } else if let Some(ov) = platform_override.filter(|&p| p != PerfProfile::Auto) {
                ov
            } else if global == PerfProfile::Auto {
                platform_default
                    .filter(|&p| p != PerfProfile::Auto)
                    .or_else(|| platform_id.map(flux_mod::default_platform_perf))
                    .unwrap_or(PerfProfile::Balanced)
            } else {
                global
            }
        }
        PerfContext::Boot | PerfContext::GameLoad | PerfContext::FastForward => PerfProfile::Max,
    }
}

/// Resolve the effective CPU/GPU performance profile for the current context,
/// consulting platform override, Mod default hint, built-in heuristic (under `Auto`), and global fallback.
pub fn resolve_effective_perf_profile_with_hint(
    global: PerfProfile,
    platform_override: Option<PerfProfile>,
    platform_id: Option<&str>,
    platform_default: Option<PerfProfile>,
    context: PerfContext,
) -> PerfProfile {
    resolve_effective_perf_profile_for_game(
        global,
        platform_override,
        None,
        platform_id,
        platform_default,
        context,
    )
}

/// Resolve the effective CPU/GPU performance profile for the current context,
/// optionally consulting `flux_mod::default_platform_perf` when in-game without an override.
pub fn resolve_effective_perf_profile_for_platform(
    global: PerfProfile,
    platform_override: Option<PerfProfile>,
    platform_id: Option<&str>,
    context: PerfContext,
) -> PerfProfile {
    resolve_effective_perf_profile_with_hint(global, platform_override, platform_id, None, context)
}

/// Resolve the effective CPU performance profile for the current context.
pub fn resolve_effective_perf_profile(
    global: PerfProfile,
    platform_override: Option<PerfProfile>,
    context: PerfContext,
) -> PerfProfile {
    resolve_effective_perf_profile_for_platform(global, platform_override, None, context)
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Default)]
pub struct PerfGovernorCache {
    last_applied: Option<PerfProfile>,
}

impl PerfGovernorCache {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn apply_if_changed_in(&mut self, root: &Path, profile: PerfProfile) -> Option<usize> {
        if self.last_applied == Some(profile) {
            return None;
        }
        let applied = apply_perf_profile_in(root, profile);
        self.last_applied = Some(profile);
        Some(applied)
    }
}

const DEFAULT_BACKLIGHT_ROOT: &str = "/sys/class/backlight";
const DEFAULT_CPUFREQ_ROOT: &str = "/sys/devices/system/cpu/cpufreq";
const DEFAULT_DEVFREQ_ROOT: &str = "/sys/class/devfreq";
const DEFAULT_POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";
const DEFAULT_POWER_STATE_PATH: &str = "/sys/power/state";
const DEFAULT_MEM_SLEEP_PATH: &str = "/sys/power/mem_sleep";

pub fn power_supply_root() -> PathBuf {
    std::env::var_os("FLUXUI_POWER_SUPPLY_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_POWER_SUPPLY_ROOT))
}

/// RK817 charging current hysteresis thresholds (microamps, positive = charging, negative = discharging).
pub const CHARGE_CURRENT_ON_UA: i64 = 50_000;
pub const CHARGE_CURRENT_OFF_UA: i64 = -20_000;

static LAST_CHARGING_STATE: Mutex<Option<bool>> = Mutex::new(None);

/// Resolve charging state with RK817 `current_now` hysteresis fallback:
/// - `> +50_000 µA`: definitely charging
/// - `< -20_000 µA`: definitely discharging (overrides bogus RK817 `status=Charging` / `online=1`)
/// - Deadband `[-20_000, +50_000]`: `Full` stays true, otherwise keep `prev_charging` if known,
///   or fall back to `status == Charging || external_online`.
pub fn resolve_charging_with_hysteresis(
    raw_status: Option<&str>,
    current_now_ua: Option<i64>,
    external_online: bool,
    prev_charging: Option<bool>,
) -> bool {
    let status_trimmed = raw_status.map(str::trim).unwrap_or("");
    let status_is_full = status_trimmed.eq_ignore_ascii_case("full");
    let status_is_charging = status_trimmed.eq_ignore_ascii_case("charging");

    if let Some(ua) = current_now_ua {
        if ua > CHARGE_CURRENT_ON_UA {
            return true;
        }
        if ua < CHARGE_CURRENT_OFF_UA {
            return false;
        }
        if status_is_full {
            return true;
        }
        return prev_charging.unwrap_or(status_is_charging || external_online);
    }

    status_is_charging || status_is_full || external_online
}

fn read_power_supply_snapshot_in(
    root: &Path,
) -> Option<(Option<u8>, Option<String>, Option<i64>, bool)> {
    let entries = fs::read_dir(root).ok()?;
    let mut capacity: Option<u8> = None;
    let mut raw_status: Option<String> = None;
    let mut current_now_ua: Option<i64> = None;
    let mut external_online = false;

    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let is_battery = fs::read_to_string(dir.join("type"))
            .ok()
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("battery"))
            || dir.join("capacity").exists();

        if is_battery {
            if capacity.is_none() {
                capacity = fs::read_to_string(dir.join("capacity"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u8>().ok())
                    .map(|p| p.min(100));
            }
            if raw_status.is_none() {
                raw_status = fs::read_to_string(dir.join("status"))
                    .ok()
                    .map(|s| s.trim().to_string());
            }
            if current_now_ua.is_none() {
                current_now_ua = fs::read_to_string(dir.join("current_now"))
                    .ok()
                    .and_then(|s| s.trim().parse::<i64>().ok());
            }
        } else if let Ok(online) = fs::read_to_string(dir.join("online")) {
            if online.trim() == "1" {
                external_online = true;
            }
        }
    }

    Some((capacity, raw_status, current_now_ua, external_online))
}

/// Read `(capacity_pct, charging)` from a `power_supply` root using RK817 `current_now` hysteresis.
pub fn read_battery_status_in(root: &Path, prev_charging: Option<bool>) -> (Option<u8>, bool) {
    let Some((capacity, raw_status, current_now_ua, external_online)) =
        read_power_supply_snapshot_in(root)
    else {
        return (None, false);
    };
    let charging = resolve_charging_with_hysteresis(
        raw_status.as_deref(),
        current_now_ua,
        external_online,
        prev_charging,
    );
    (capacity, charging)
}

/// Read `(capacity_pct, charging)` from system `power_supply` root with stateful hysteresis.
pub fn read_battery_status() -> (Option<u8>, bool) {
    let mut guard = LAST_CHARGING_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let (cap, chg) = read_battery_status_in(&power_supply_root(), *guard);
    *guard = Some(chg);
    (cap, chg)
}

/// Returns `true` when external power (USB / AC `online == 1`) is connected OR the battery is
/// actively charging.
///
/// Decoupled from `resolve_charging_with_hysteresis()` for online USB/AC supplies: on RK817 at
/// 100% / `Full`, transient load spikes can pull `current_now < -20 mA` even while USB-C is
/// plugged in. An online external power supply MUST always block S3 suspend so ADB / USB stays up.
pub fn is_external_power_or_charging_in(root: &Path) -> bool {
    let Some((_capacity, raw_status, current_now_ua, external_online)) =
        read_power_supply_snapshot_in(root)
    else {
        return false;
    };
    if external_online {
        return true;
    }
    resolve_charging_with_hysteresis(raw_status.as_deref(), current_now_ua, false, None)
}

pub fn is_external_power_or_charging() -> bool {
    is_external_power_or_charging_in(&power_supply_root())
}

const DEFAULT_RTC_ROOT: &str = "/sys/class/rtc/rtc0";

pub fn rtc_root() -> PathBuf {
    std::env::var_os("FLUXUI_RTC_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_RTC_ROOT))
}

pub fn read_rtc_epoch_in(rtc_dir: &Path) -> Option<u64> {
    fs::read_to_string(rtc_dir.join("since_epoch"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
}

pub fn clear_rtc_wakealarm_in(rtc_dir: &Path) -> bool {
    let alarm = rtc_dir.join("wakealarm");
    if !alarm.exists() {
        return false;
    }
    fs::write(&alarm, "0\n").is_ok()
}

/// Arm RK817 RTC wakealarm `delay_secs` seconds from current `since_epoch`.
/// Returns the armed target epoch on success, or `None` if disabled (`delay_secs == 0`) or unsupported.
pub fn arm_rtc_wakealarm_in(rtc_dir: &Path, delay_secs: u64) -> Option<u64> {
    if delay_secs == 0 {
        let _ = clear_rtc_wakealarm_in(rtc_dir);
        return None;
    }
    let alarm = rtc_dir.join("wakealarm");
    if !alarm.exists() {
        return None;
    }
    let now = read_rtc_epoch_in(rtc_dir)?;
    let target = now.saturating_add(delay_secs);
    let _ = fs::write(&alarm, "0\n");
    fs::write(&alarm, format!("{target}\n")).ok()?;
    Some(target)
}

/// Returns `true` if the RTC `since_epoch` has reached (within 2s tolerance) the armed wakealarm epoch.
pub fn did_rtc_wakealarm_expire_in(rtc_dir: &Path, armed_target_epoch: u64) -> bool {
    read_rtc_epoch_in(rtc_dir)
        .is_some_and(|now| now >= armed_target_epoch.saturating_sub(2))
}

pub fn arm_rtc_wakealarm(delay_secs: u64) -> Option<u64> {
    arm_rtc_wakealarm_in(&rtc_root(), delay_secs)
}

pub fn clear_rtc_wakealarm() -> bool {
    clear_rtc_wakealarm_in(&rtc_root())
}

pub fn did_rtc_wakealarm_expire(armed_target_epoch: u64) -> bool {
    did_rtc_wakealarm_expire_in(&rtc_root(), armed_target_epoch)
}

pub fn power_state_path() -> PathBuf {
    std::env::var_os("FLUXUI_POWER_STATE_PATH")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_POWER_STATE_PATH))
}

pub fn mem_sleep_path() -> PathBuf {
    std::env::var_os("FLUXUI_MEM_SLEEP_PATH")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_MEM_SLEEP_PATH))
}

/// Returns true if the kernel advertises Suspend-to-RAM (`mem`) in `/sys/power/state`.
pub fn supports_s3_mem_in(state_path: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(state_path) else {
        return false;
    };
    raw.split_whitespace().any(|tok| tok == "mem")
}

/// Attempt to enter true Linux S3 Suspend-to-RAM (`mem` + `deep`).
///
/// Blocks inside the kernel until a configured hardware wakeup source (e.g. RK817 power key)
/// resumes the SoC. Returns `Err` if disabled via `FLUXUI_DEEP_SLEEP=0`, unsupported, or if
/// writing `/sys/power/state` fails (so callers can seamlessly fall back to soft sleep).
pub fn enter_s3_mem_sleep_in(state_path: &Path, mem_sleep_path: &Path) -> Result<(), String> {
    if std::env::var("FLUXUI_DEEP_SLEEP").as_deref() == Ok("0") {
        return Err("disabled via FLUXUI_DEEP_SLEEP=0".to_string());
    }
    if !supports_s3_mem_in(state_path) {
        return Err(format!(
            "kernel does not advertise 'mem' in {}",
            state_path.display()
        ));
    }
    if let Ok(raw_mode) = fs::read_to_string(mem_sleep_path) {
        let has_deep = raw_mode
            .split_whitespace()
            .any(|tok| tok.trim_matches(|c| c == '[' || c == ']') == "deep");
        let already_deep = raw_mode.split_whitespace().any(|tok| tok == "[deep]");
        if has_deep && !already_deep {
            let _ = fs::write(mem_sleep_path, "deep\n");
        }
    }
    #[cfg(unix)]
    unsafe {
        libc::sync();
    }
    fs::write(state_path, "mem\n")
        .map_err(|e| format!("failed to enter S3 mem sleep via {}: {e}", state_path.display()))
}

pub fn enter_s3_mem_sleep() -> Result<(), String> {
    enter_s3_mem_sleep_in(&power_state_path(), &mem_sleep_path())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklightNode {
    pub dir: PathBuf,
    pub max_brightness: u32,
}

impl BacklightNode {
    pub fn discover() -> Option<Self> {
        if let Some(env_dir) = std::env::var_os("FLUXUI_BACKLIGHT_DIR").filter(|v| !v.is_empty()) {
            return Self::discover_in(Path::new(&env_dir));
        }
        Self::discover_in(Path::new(DEFAULT_BACKLIGHT_ROOT))
    }

    pub fn discover_in(root: &Path) -> Option<Self> {
        if let Some(node) = Self::try_node(root) {
            return Some(node);
        }
        let entries = fs::read_dir(root).ok()?;
        let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        dirs.sort();
        for dir in dirs {
            if let Some(node) = Self::try_node(&dir) {
                return Some(node);
            }
        }
        None
    }

    fn try_node(dir: &Path) -> Option<Self> {
        let bri_path = dir.join("brightness");
        let max_path = dir.join("max_brightness");
        if !bri_path.exists() || !max_path.exists() {
            return None;
        }
        let raw_max = fs::read_to_string(&max_path).ok()?;
        let max_brightness = raw_max.trim().parse::<u32>().ok()?;
        if max_brightness == 0 {
            return None;
        }
        Some(Self {
            dir: dir.to_path_buf(),
            max_brightness,
        })
    }

    pub fn pct_to_raw(pct: u8, max_brightness: u32) -> u32 {
        let clamped = (pct as u32).clamp(5, 100);
        let max_b = max_brightness.max(1);
        ((clamped * max_b + 50) / 100).clamp(1, max_b)
    }

    pub fn set_brightness_pct(&self, pct: u8) -> Result<(), String> {
        let raw = Self::pct_to_raw(pct, self.max_brightness);
        fs::write(self.dir.join("brightness"), format!("{raw}\n"))
            .map_err(|e| format!("failed to write backlight {}: {e}", self.dir.display()))
    }

    pub fn set_off(&self) -> Result<(), String> {
        fs::write(self.dir.join("brightness"), "0\n")
            .map_err(|e| format!("failed to turn off backlight {}: {e}", self.dir.display()))
    }
}

pub fn apply_backlight_pct(pct: u8) -> bool {
    let Some(node) = BacklightNode::discover() else {
        return false;
    };
    node.set_brightness_pct(pct).is_ok()
}

pub fn set_backlight_off() -> bool {
    let Some(node) = BacklightNode::discover() else {
        return false;
    };
    node.set_off().is_ok()
}

pub fn cpufreq_root() -> PathBuf {
    std::env::var_os("FLUXUI_CPUFREQ_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_CPUFREQ_ROOT))
}

pub fn discover_cpufreq_policies_in(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if root.join("scaling_governor").exists() {
        out.push(root.to_path_buf());
        return out;
    }
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.join("scaling_governor").exists() {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn pick_governor(prefs: &[&'static str], available: &str) -> &'static str {
    let avail: Vec<&str> = available.split_whitespace().collect();
    if avail.is_empty() {
        return prefs[0];
    }
    for &cand in prefs {
        if avail.contains(&cand) {
            return cand;
        }
    }
    prefs[0]
}

pub fn choose_governor(profile: PerfProfile, available: &str) -> &'static str {
    let prefs: &[&'static str] = match profile {
        PerfProfile::Auto
        | PerfProfile::PowerSave
        | PerfProfile::Balanced
        | PerfProfile::Performance => &["schedutil", "ondemand", "interactive", "powersave"],
        PerfProfile::Max | PerfProfile::Overclock => &["performance", "schedutil", "ondemand"],
    };
    pick_governor(prefs, available)
}

pub fn choose_sleep_governor(available: &str) -> &'static str {
    pick_governor(&["powersave", "schedutil", "ondemand", "conservative"], available)
}

pub fn parse_opp_frequencies(raw: &str) -> Vec<u64> {
    let mut freqs: Vec<u64> = raw
        .split_whitespace()
        .filter_map(|tok| tok.parse::<u64>().ok())
        .filter(|&f| f > 0)
        .collect();
    freqs.sort_unstable();
    freqs.dedup();
    freqs
}

pub fn nearest_opp_at_or_above(opps: &[u64], target: u64) -> Option<u64> {
    if opps.is_empty() {
        return None;
    }
    opps.iter()
        .copied()
        .find(|&f| f >= target)
        .or_else(|| opps.last().copied())
}

pub fn nearest_opp_at_or_below(opps: &[u64], target: u64) -> Option<u64> {
    if opps.is_empty() {
        return None;
    }
    opps.iter()
        .rev()
        .copied()
        .find(|&f| f <= target)
        .or_else(|| opps.first().copied())
}

#[allow(dead_code)]
pub fn nearest_opp(opps: &[u64], target: u64) -> Option<u64> {
    opps.iter()
        .copied()
        .min_by_key(|&f| f.abs_diff(target))
}

pub fn devfreq_root() -> PathBuf {
    std::env::var_os("FLUXUI_DEVFREQ_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_DEVFREQ_ROOT))
}

pub fn discover_gpu_devfreq_in(root: &Path) -> Option<PathBuf> {
    if root.join("governor").exists() {
        return Some(root.to_path_buf());
    }
    let entries = fs::read_dir(root).ok()?;
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().contains("gpu"))
                && p.join("governor").exists()
        })
        .collect();
    dirs.sort();
    dirs.into_iter().next()
}

pub fn choose_gpu_governor(profile: PerfProfile, available: &str) -> &'static str {
    let prefs: &[&'static str] = match profile {
        PerfProfile::Auto
        | PerfProfile::PowerSave
        | PerfProfile::Balanced
        | PerfProfile::Performance => &["simple_ondemand", "dmc_ondemand", "powersave"],
        PerfProfile::Max | PerfProfile::Overclock => &["performance", "simple_ondemand"],
    };
    pick_governor(prefs, available)
}

pub fn choose_gpu_sleep_governor(available: &str) -> &'static str {
    pick_governor(&["powersave", "simple_ondemand", "dmc_ondemand"], available)
}

fn write_freq_bounds(
    min_path: &Path,
    max_path: &Path,
    min_freq: u64,
    max_freq: u64,
) {
    // Write max before raising min, and lower min before lowering max,
    // so kernel sysfs never rejects a transient min > max state.
    let _ = fs::write(max_path, format!("{max_freq}\n"));
    let _ = fs::write(min_path, format!("{min_freq}\n"));
    let _ = fs::write(max_path, format!("{max_freq}\n"));
}

pub fn apply_perf_profile_in(root: &Path, profile: PerfProfile) -> usize {
    let policies = discover_cpufreq_policies_in(root);
    let mut applied = 0;
    for pol in policies {
        let avail = fs::read_to_string(pol.join("scaling_available_governors")).unwrap_or_default();
        let gov = choose_governor(profile, &avail);
        let opps_raw = fs::read_to_string(pol.join("scaling_available_frequencies")).unwrap_or_default();
        let opps = parse_opp_frequencies(&opps_raw);
        if let (Some(&min_opp), Some(&max_opp)) = (opps.first(), opps.last()) {
            let (target_min, target_max) = match profile {
                PerfProfile::PowerSave => (
                    min_opp,
                    nearest_opp_at_or_below(&opps, CPU_POWERSAVE_MAX_KHZ).unwrap_or(max_opp),
                ),
                PerfProfile::Auto | PerfProfile::Balanced => (
                    nearest_opp_at_or_above(&opps, CPU_BALANCED_MIN_KHZ).unwrap_or(min_opp),
                    nearest_opp_at_or_below(&opps, CPU_BALANCED_MAX_KHZ).unwrap_or(max_opp),
                ),
                PerfProfile::Performance => (
                    nearest_opp_at_or_above(&opps, CPU_PERFORMANCE_MIN_KHZ).unwrap_or(min_opp),
                    nearest_opp_at_or_below(&opps, CPU_PERFORMANCE_MAX_KHZ).unwrap_or(max_opp),
                ),
                PerfProfile::Max => {
                    let stock_max = nearest_opp_at_or_below(&opps, CPU_STOCK_MAX_KHZ).unwrap_or(max_opp);
                    (stock_max, stock_max)
                }
                PerfProfile::Overclock => (max_opp, max_opp),
            };
            let safe_max = target_max.max(target_min);
            write_freq_bounds(
                &pol.join("scaling_min_freq"),
                &pol.join("scaling_max_freq"),
                target_min,
                safe_max,
            );
        }
        if fs::write(pol.join("scaling_governor"), format!("{gov}\n")).is_ok() {
            applied += 1;
        }
    }
    applied
}

pub fn apply_sleep_profile_in(root: &Path) -> usize {
    let policies = discover_cpufreq_policies_in(root);
    let mut applied = 0;
    for pol in policies {
        let avail = fs::read_to_string(pol.join("scaling_available_governors")).unwrap_or_default();
        let gov = choose_sleep_governor(&avail);
        let opps_raw = fs::read_to_string(pol.join("scaling_available_frequencies")).unwrap_or_default();
        let opps = parse_opp_frequencies(&opps_raw);
        if let Some(&min_opp) = opps.first() {
            write_freq_bounds(
                &pol.join("scaling_min_freq"),
                &pol.join("scaling_max_freq"),
                min_opp,
                min_opp,
            );
        }
        if fs::write(pol.join("scaling_governor"), format!("{gov}\n")).is_ok() {
            applied += 1;
        }
    }
    applied
}

pub fn apply_gpu_perf_profile_in(root: &Path, profile: PerfProfile) -> bool {
    let Some(gpu_dir) = discover_gpu_devfreq_in(root) else {
        return false;
    };
    let avail = fs::read_to_string(gpu_dir.join("available_governors")).unwrap_or_default();
    let gov = choose_gpu_governor(profile, &avail);
    let opps_raw = fs::read_to_string(gpu_dir.join("available_frequencies")).unwrap_or_default();
    let opps = parse_opp_frequencies(&opps_raw);
    if let (Some(&min_opp), Some(&max_opp)) = (opps.first(), opps.last()) {
        let (target_min, target_max) = match profile {
            PerfProfile::PowerSave => (
                min_opp,
                nearest_opp_at_or_below(&opps, GPU_POWERSAVE_MAX_HZ).unwrap_or(max_opp),
            ),
            PerfProfile::Auto | PerfProfile::Balanced => (
                nearest_opp_at_or_above(&opps, GPU_BALANCED_MIN_HZ).unwrap_or(min_opp),
                nearest_opp_at_or_below(&opps, GPU_BALANCED_MAX_HZ).unwrap_or(max_opp),
            ),
            PerfProfile::Performance => (
                nearest_opp_at_or_above(&opps, GPU_PERFORMANCE_MIN_HZ).unwrap_or(min_opp),
                nearest_opp_at_or_below(&opps, GPU_PERFORMANCE_MAX_HZ).unwrap_or(max_opp),
            ),
            PerfProfile::Max | PerfProfile::Overclock => (max_opp, max_opp),
        };
        let safe_max = target_max.max(target_min);
        write_freq_bounds(
            &gpu_dir.join("min_freq"),
            &gpu_dir.join("max_freq"),
            target_min,
            safe_max,
        );
    }
    fs::write(gpu_dir.join("governor"), format!("{gov}\n")).is_ok()
}

pub fn apply_gpu_sleep_profile_in(root: &Path) -> bool {
    let Some(gpu_dir) = discover_gpu_devfreq_in(root) else {
        return false;
    };
    let avail = fs::read_to_string(gpu_dir.join("available_governors")).unwrap_or_default();
    let gov = choose_gpu_sleep_governor(&avail);
    let opps_raw = fs::read_to_string(gpu_dir.join("available_frequencies")).unwrap_or_default();
    let opps = parse_opp_frequencies(&opps_raw);
    if let Some(&min_opp) = opps.first() {
        write_freq_bounds(
            &gpu_dir.join("min_freq"),
            &gpu_dir.join("max_freq"),
            min_opp,
            min_opp,
        );
    }
    fs::write(gpu_dir.join("governor"), format!("{gov}\n")).is_ok()
}

pub fn discover_dmc_devfreq_in(root: &Path) -> Option<PathBuf> {
    let candidate = root.join("dmc");
    if candidate.join("governor").exists() {
        return Some(candidate);
    }
    let entries = fs::read_dir(root).ok()?;
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("dmc"))
                && p.join("governor").exists()
        })
        .collect();
    dirs.sort();
    dirs.into_iter().next()
}

pub fn choose_dmc_governor(profile: PerfProfile, available: &str) -> &'static str {
    let prefs: &[&'static str] = match profile {
        PerfProfile::Auto
        | PerfProfile::PowerSave
        | PerfProfile::Balanced
        | PerfProfile::Performance => &["dmc_ondemand", "simple_ondemand", "powersave"],
        PerfProfile::Max | PerfProfile::Overclock => &["performance", "dmc_ondemand", "simple_ondemand"],
    };
    pick_governor(prefs, available)
}

pub fn apply_dmc_perf_profile_in(root: &Path, profile: PerfProfile) -> bool {
    let Some(dmc_dir) = discover_dmc_devfreq_in(root) else {
        return false;
    };
    let avail = fs::read_to_string(dmc_dir.join("available_governors")).unwrap_or_default();
    let gov = choose_dmc_governor(profile, &avail);
    let opps_raw = fs::read_to_string(dmc_dir.join("available_frequencies")).unwrap_or_default();
    let opps = parse_opp_frequencies(&opps_raw);
    if let (Some(&min_opp), Some(&max_opp)) = (opps.first(), opps.last()) {
        let (target_min, target_max) = match profile {
            PerfProfile::PowerSave => (
                min_opp,
                nearest_opp_at_or_below(&opps, DMC_POWERSAVE_MAX_HZ).unwrap_or(max_opp),
            ),
            PerfProfile::Auto | PerfProfile::Balanced => (min_opp, max_opp),
            PerfProfile::Performance => (
                nearest_opp_at_or_above(&opps, DMC_PERFORMANCE_MIN_HZ).unwrap_or(min_opp),
                max_opp,
            ),
            PerfProfile::Max | PerfProfile::Overclock => (max_opp, max_opp),
        };
        let safe_max = target_max.max(target_min);
        write_freq_bounds(
            &dmc_dir.join("min_freq"),
            &dmc_dir.join("max_freq"),
            target_min,
            safe_max,
        );
    }
    fs::write(dmc_dir.join("governor"), format!("{gov}\n")).is_ok()
}

pub fn apply_dmc_sleep_profile_in(root: &Path) -> bool {
    let Some(dmc_dir) = discover_dmc_devfreq_in(root) else {
        return false;
    };
    let avail = fs::read_to_string(dmc_dir.join("available_governors")).unwrap_or_default();
    let gov = pick_governor(&["powersave", "dmc_ondemand", "simple_ondemand"], &avail);
    let opps_raw = fs::read_to_string(dmc_dir.join("available_frequencies")).unwrap_or_default();
    let opps = parse_opp_frequencies(&opps_raw);
    if let Some(&min_opp) = opps.first() {
        write_freq_bounds(
            &dmc_dir.join("min_freq"),
            &dmc_dir.join("max_freq"),
            min_opp,
            min_opp,
        );
    }
    fs::write(dmc_dir.join("governor"), format!("{gov}\n")).is_ok()
}

/// Apply dedicated `MenuAnim` tuning: CPU `schedutil` 1200–1800 MHz, GPU `simple_ondemand`
/// 400–700 MHz, and DMC pinned to `performance` at top OPP (798 MHz) so RK3562 LPDDR never
/// bounces across `528 <-> 780 <-> 798 MHz` during boot or interactive navigation.
pub fn apply_menu_anim_pin_in(cpufreq: &Path, devfreq: &Path) -> usize {
    let policies = discover_cpufreq_policies_in(cpufreq);
    let mut applied = 0;
    for pol in policies {
        let avail = fs::read_to_string(pol.join("scaling_available_governors")).unwrap_or_default();
        let gov = choose_governor(PerfProfile::Performance, &avail);
        let opps_raw = fs::read_to_string(pol.join("scaling_available_frequencies")).unwrap_or_default();
        let opps = parse_opp_frequencies(&opps_raw);
        if let (Some(&min_opp), Some(&max_opp)) = (opps.first(), opps.last()) {
            let target_min = nearest_opp_at_or_above(&opps, CPU_MENU_ANIM_MIN_KHZ).unwrap_or(min_opp);
            let target_max = nearest_opp_at_or_below(&opps, CPU_MENU_ANIM_MAX_KHZ)
                .unwrap_or(max_opp)
                .max(target_min);
            write_freq_bounds(
                &pol.join("scaling_min_freq"),
                &pol.join("scaling_max_freq"),
                target_min,
                target_max,
            );
        }
        if fs::write(pol.join("scaling_governor"), format!("{gov}\n")).is_ok() {
            applied += 1;
        }
    }
    if let Some(gpu_dir) = discover_gpu_devfreq_in(devfreq) {
        let avail = fs::read_to_string(gpu_dir.join("available_governors")).unwrap_or_default();
        let gov = choose_gpu_governor(PerfProfile::Performance, &avail);
        let opps_raw = fs::read_to_string(gpu_dir.join("available_frequencies")).unwrap_or_default();
        let opps = parse_opp_frequencies(&opps_raw);
        if let (Some(&min_opp), Some(&max_opp)) = (opps.first(), opps.last()) {
            let target_min = nearest_opp_at_or_above(&opps, GPU_MENU_ANIM_MIN_HZ).unwrap_or(min_opp);
            let target_max = nearest_opp_at_or_below(&opps, GPU_MENU_ANIM_MAX_HZ)
                .unwrap_or(max_opp)
                .max(target_min);
            write_freq_bounds(
                &gpu_dir.join("min_freq"),
                &gpu_dir.join("max_freq"),
                target_min,
                target_max,
            );
        }
        let _ = fs::write(gpu_dir.join("governor"), format!("{gov}\n"));
    }
    let _ = apply_dmc_perf_profile_in(devfreq, PerfProfile::Max);
    applied
}

fn apply_perf_state_for_context(profile: PerfProfile, context: PerfContext) -> usize {
    let key = match context {
        PerfContext::Sleep => PerfCacheKey::Sleep,
        PerfContext::MenuAnim => PerfCacheKey::MenuAnimPin,
        PerfContext::MenuDynamic => PerfCacheKey::MenuDynamic(profile),
        _ => PerfCacheKey::Standard(profile),
    };
    let mut guard = LAST_APPLIED_STATE.lock().unwrap_or_else(|e| e.into_inner());
    if *guard == Some(key) {
        return 0;
    }
    let applied = match key {
        PerfCacheKey::Sleep => {
            let n = apply_sleep_profile_in(&cpufreq_root());
            let devfreq = devfreq_root();
            let _ = apply_gpu_sleep_profile_in(&devfreq);
            let _ = apply_dmc_sleep_profile_in(&devfreq);
            n
        }
        PerfCacheKey::MenuAnimPin => apply_menu_anim_pin_in(&cpufreq_root(), &devfreq_root()),
        PerfCacheKey::MenuDynamic(p) => {
            let n = apply_perf_profile_in(&cpufreq_root(), p);
            let devfreq = devfreq_root();
            let _ = apply_gpu_perf_profile_in(&devfreq, p);
            // Keep DMC floor at >=528 MHz during dynamic 60 Hz menu shaders to avoid 324 MHz stalls.
            let dmc_profile = match p {
                PerfProfile::Max | PerfProfile::Overclock => PerfProfile::Max,
                _ => PerfProfile::Performance,
            };
            let _ = apply_dmc_perf_profile_in(&devfreq, dmc_profile);
            n
        }
        PerfCacheKey::Standard(p) => {
            let n = apply_perf_profile_in(&cpufreq_root(), p);
            let devfreq = devfreq_root();
            let _ = apply_gpu_perf_profile_in(&devfreq, p);
            let _ = apply_dmc_perf_profile_in(&devfreq, p);
            n
        }
    };
    *guard = Some(key);
    applied
}

#[allow(dead_code)]
pub fn apply_perf_profile(profile: PerfProfile) -> usize {
    apply_perf_state_for_context(profile, PerfContext::InGame)
}

pub fn apply_perf_profile_for_context(
    global: PerfProfile,
    platform_override: Option<PerfProfile>,
    context: PerfContext,
) -> usize {
    let target = resolve_effective_perf_profile(global, platform_override, context);
    apply_perf_state_for_context(target, context)
}

#[allow(clippy::too_many_arguments)]
pub fn apply_perf_profile_for_game_with_hint(
    global: PerfProfile,
    platform_override: Option<PerfProfile>,
    game_override: Option<PerfProfile>,
    platform_default: Option<PerfProfile>,
    platform_id: &str,
    context: PerfContext,
) -> usize {
    let target = resolve_effective_perf_profile_for_game(
        global,
        platform_override,
        game_override,
        Some(platform_id),
        platform_default,
        context,
    );
    apply_perf_state_for_context(target, context)
}

pub fn apply_perf_profile_for_platform_with_hint(
    global: PerfProfile,
    platform_override: Option<PerfProfile>,
    platform_default: Option<PerfProfile>,
    platform_id: &str,
    context: PerfContext,
) -> usize {
    apply_perf_profile_for_game_with_hint(
        global,
        platform_override,
        None,
        platform_default,
        platform_id,
        context,
    )
}

#[allow(dead_code)]
pub fn apply_perf_profile_for_platform(
    global: PerfProfile,
    platform_override: Option<PerfProfile>,
    platform_id: &str,
    context: PerfContext,
) -> usize {
    apply_perf_profile_for_platform_with_hint(global, platform_override, None, platform_id, context)
}

#[allow(dead_code)]
pub fn read_cpu_freq_info_in(root: &Path) -> (String, Option<u32>) {
    let policies = discover_cpufreq_policies_in(root);
    let Some(first) = policies.first() else {
        return ("unknown".to_string(), None);
    };
    let gov = fs::read_to_string(first.join("scaling_governor"))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    let mhz = fs::read_to_string(first.join("scaling_cur_freq"))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .map(|khz| khz / 1000);
    (gov, mhz)
}

#[allow(dead_code)]
pub fn read_cpu_freq_info() -> (String, Option<u32>) {
    read_cpu_freq_info_in(&cpufreq_root())
}

#[allow(dead_code)]
pub fn read_gpu_freq_info_in(root: &Path) -> (String, Option<u32>) {
    let Some(gpu_dir) = discover_gpu_devfreq_in(root) else {
        return ("unknown".to_string(), None);
    };
    let gov = fs::read_to_string(gpu_dir.join("governor"))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    let mhz = fs::read_to_string(gpu_dir.join("cur_freq"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(|hz| (hz / 1_000_000) as u32);
    (gov, mhz)
}

#[allow(dead_code)]
pub fn read_gpu_freq_info() -> (String, Option<u32>) {
    read_gpu_freq_info_in(&devfreq_root())
}

/// USB-C OTG / gadget role mode (P1-6). Always resets to `Adb` on reboot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UsbOtgMode {
    #[default]
    Adb,
    Ums,
    Host,
}

impl UsbOtgMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Adb => "adb",
            Self::Ums => "ums",
            Self::Host => "host",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "ums" | "storage" => Self::Ums,
            "host" | "otg" => Self::Host,
            _ => Self::Adb,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Adb => "充电与 ADB",
            Self::Ums => "独占 UMS",
            Self::Host => "OTG 主机",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        const ORDER: [UsbOtgMode; 3] = [UsbOtgMode::Adb, UsbOtgMode::Ums, UsbOtgMode::Host];
        let idx = ORDER.iter().position(|&m| m == self).unwrap_or(0) as i32;
        let next = (idx + if dir < 0 { -1 } else { 1 }).rem_euclid(ORDER.len() as i32) as usize;
        ORDER[next]
    }
}

pub const USB_ROLE_BIN: &str = "/usr/sbin/fluxos-usb-role";
pub const USB_ROLE_STATE_FILE: &str = "/run/usb-role-mode";

pub fn read_usb_otg_mode() -> UsbOtgMode {
    if let Ok(raw) = fs::read_to_string(USB_ROLE_STATE_FILE) {
        return UsbOtgMode::from_str_lossy(&raw);
    }
    if Path::new(USB_ROLE_BIN).exists() {
        if let Ok(out) = std::process::Command::new(USB_ROLE_BIN).arg("status").output() {
            if out.status.success() {
                return UsbOtgMode::from_str_lossy(&String::from_utf8_lossy(&out.stdout));
            }
        }
    }
    UsbOtgMode::Adb
}

pub fn apply_usb_otg_mode(mode: UsbOtgMode) -> Result<(), String> {
    if !Path::new(USB_ROLE_BIN).exists() {
        return Err("未检测到 /usr/sbin/fluxos-usb-role".to_string());
    }
    let out = std::process::Command::new(USB_ROLE_BIN)
        .args(["set", mode.as_str()])
        .output()
        .map_err(|e| format!("执行 USB 角色切换失败: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if stderr.is_empty() {
            Err(format!("切换至 {} 失败", mode.label()))
        } else {
            Err(stderr)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_tmp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("fluxui_hwctrl_{name}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn backlight_pct_clamps_to_5_and_maps_linearly_and_sleeps_at_0() {
        let root = make_tmp_dir("bl");
        let node_dir = root.join("backlight");
        fs::create_dir_all(&node_dir).unwrap();
        fs::write(node_dir.join("max_brightness"), "255\n").unwrap();
        fs::write(node_dir.join("brightness"), "128\n").unwrap();

        let node = BacklightNode::discover_in(&root).expect("should discover backlight");
        assert_eq!(node.max_brightness, 255);

        // 0% must clamp to 5% (>= 1) so user never blacks out screen during normal adjustment
        node.set_brightness_pct(0).unwrap();
        let raw_min = fs::read_to_string(node_dir.join("brightness")).unwrap();
        assert_eq!(raw_min.trim(), "13");

        node.set_brightness_pct(100).unwrap();
        let raw_max = fs::read_to_string(node_dir.join("brightness")).unwrap();
        assert_eq!(raw_max.trim(), "255");

        node.set_off().unwrap();
        let raw_off = fs::read_to_string(node_dir.join("brightness")).unwrap();
        assert_eq!(raw_off.trim(), "0");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn perf_profile_selects_available_governor_and_falls_back() {
        let root = make_tmp_dir("cpufreq");
        let pol0 = root.join("policy0");
        fs::create_dir_all(&pol0).unwrap();
        fs::write(
            pol0.join("scaling_available_governors"),
            "schedutil performance\n",
        )
        .unwrap();
        fs::write(pol0.join("scaling_governor"), "schedutil\n").unwrap();
        fs::write(pol0.join("scaling_cur_freq"), "1416000\n").unwrap();

        // PowerSave prefers schedutil (OPP-capped), not powersave deadlock
        assert_eq!(apply_perf_profile_in(&root, PerfProfile::PowerSave), 1);
        assert_eq!(
            fs::read_to_string(pol0.join("scaling_governor"))
                .unwrap()
                .trim(),
            "schedutil"
        );

        // Max locks to performance
        assert_eq!(apply_perf_profile_in(&root, PerfProfile::Max), 1);
        assert_eq!(
            fs::read_to_string(pol0.join("scaling_governor"))
                .unwrap()
                .trim(),
            "performance"
        );

        // Sleep falls back to schedutil when powersave is absent
        assert_eq!(apply_sleep_profile_in(&root), 1);
        assert_eq!(
            fs::read_to_string(pol0.join("scaling_governor"))
                .unwrap()
                .trim(),
            "schedutil"
        );

        let (gov, mhz) = read_cpu_freq_info_in(&root);
        assert_eq!(gov, "schedutil");
        assert_eq!(mhz, Some(1416));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_effective_perf_profile_covers_all_five_contexts() {
        // Menu/Paused/Sleep ALWAYS drop to PowerSave regardless of global mode
        for global in [
            PerfProfile::Auto,
            PerfProfile::PowerSave,
            PerfProfile::Balanced,
            PerfProfile::Performance,
            PerfProfile::Max,
        ] {
            assert_eq!(
                resolve_effective_perf_profile(global, None, PerfContext::Menu),
                PerfProfile::PowerSave
            );
            assert_eq!(
                resolve_effective_perf_profile(global, None, PerfContext::Paused),
                PerfProfile::PowerSave
            );
            assert_eq!(
                resolve_effective_perf_profile(global, None, PerfContext::Sleep),
                PerfProfile::PowerSave
            );
            assert_eq!(
                resolve_effective_perf_profile(global, None, PerfContext::GameLoad),
                PerfProfile::Max
            );
            assert_eq!(
                resolve_effective_perf_profile(global, None, PerfContext::FastForward),
                PerfProfile::Max
            );
        }

        // Fixed Balanced does NOT auto-tier dc/gba; only Auto does
        assert_eq!(
            resolve_effective_perf_profile_for_platform(
                PerfProfile::Balanced,
                None,
                Some("dc"),
                PerfContext::InGame
            ),
            PerfProfile::Balanced
        );
        assert_eq!(
            resolve_effective_perf_profile_for_platform(
                PerfProfile::Balanced,
                None,
                Some("gba"),
                PerfContext::InGame
            ),
            PerfProfile::Balanced
        );
        assert_eq!(
            resolve_effective_perf_profile(
                PerfProfile::Balanced,
                Some(PerfProfile::Performance),
                PerfContext::InGame
            ),
            PerfProfile::Performance
        );

        // Strict 3-level hierarchy: game_override > platform_override > Auto(hint / heuristic) / Global
        assert_eq!(
            resolve_effective_perf_profile_for_game(
                PerfProfile::Auto,
                Some(PerfProfile::Performance),
                Some(PerfProfile::Max),
                Some("dc"),
                Some(PerfProfile::Balanced),
                PerfContext::InGame
            ),
            PerfProfile::Max
        );
        assert_eq!(
            resolve_effective_perf_profile_for_game(
                PerfProfile::Auto,
                Some(PerfProfile::PowerSave),
                Some(PerfProfile::Auto),
                Some("dc"),
                Some(PerfProfile::Max),
                PerfContext::InGame
            ),
            PerfProfile::PowerSave
        );
        assert_eq!(
            resolve_effective_perf_profile_for_game(
                PerfProfile::Auto,
                None,
                None,
                Some("dc"),
                None,
                PerfContext::InGame
            ),
            PerfProfile::Performance
        );

        // Short-lived menu animation boost: lifts CPU/DMC via Performance without pinning GPU to 900 MHz Max
        for global in [
            PerfProfile::Auto,
            PerfProfile::PowerSave,
            PerfProfile::Balanced,
            PerfProfile::Performance,
            PerfProfile::Max,
        ] {
            assert_eq!(
                resolve_effective_perf_profile(global, None, PerfContext::MenuAnim),
                PerfProfile::Performance
            );
        }
    }

    #[test]
    fn perf_governor_cache_deduplicates_identical_profile_writes() {
        let root = make_tmp_dir("cpufreq_cache");
        let pol0 = root.join("policy0");
        fs::create_dir_all(&pol0).unwrap();
        fs::write(
            pol0.join("scaling_available_governors"),
            "powersave schedutil performance\n",
        )
        .unwrap();
        fs::write(pol0.join("scaling_governor"), "schedutil\n").unwrap();

        let mut cache = PerfGovernorCache::default();
        assert_eq!(cache.apply_if_changed_in(&root, PerfProfile::PowerSave), Some(1));
        assert_eq!(cache.apply_if_changed_in(&root, PerfProfile::PowerSave), None);
        assert_eq!(cache.apply_if_changed_in(&root, PerfProfile::Balanced), Some(1));
        assert_eq!(cache.apply_if_changed_in(&root, PerfProfile::Balanced), None);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dynamic_cpu_opp_and_gpu_devfreq_four_tier_and_sleep_scaling() {
        let root = make_tmp_dir("opp_gpu");
        let pol0 = root.join("cpufreq/policy0");
        let gpu = root.join("devfreq/ff320000.gpu");
        let dmc = root.join("devfreq/dmc");
        fs::create_dir_all(&pol0).unwrap();
        fs::create_dir_all(&gpu).unwrap();
        fs::create_dir_all(&dmc).unwrap();

        fs::write(
            pol0.join("scaling_available_governors"),
            "powersave schedutil performance\n",
        )
        .unwrap();
        fs::write(
            pol0.join("scaling_available_frequencies"),
            "408000 600000 816000 1008000 1200000 1416000 1608000 1800000 2016000\n",
        )
        .unwrap();
        fs::write(pol0.join("scaling_governor"), "schedutil\n").unwrap();
        fs::write(pol0.join("scaling_min_freq"), "408000\n").unwrap();
        fs::write(pol0.join("scaling_max_freq"), "2016000\n").unwrap();
        fs::write(pol0.join("scaling_cur_freq"), "1200000\n").unwrap();

        fs::write(
            gpu.join("available_governors"),
            "dmc_ondemand userspace powersave performance simple_ondemand\n",
        )
        .unwrap();
        fs::write(
            gpu.join("available_frequencies"),
            "900000000 800000000 700000000 600000000 500000000 400000000 300000000\n",
        )
        .unwrap();
        fs::write(gpu.join("governor"), "simple_ondemand\n").unwrap();
        fs::write(gpu.join("min_freq"), "300000000\n").unwrap();
        fs::write(gpu.join("max_freq"), "900000000\n").unwrap();
        fs::write(gpu.join("cur_freq"), "300000000\n").unwrap();

        fs::write(
            dmc.join("available_governors"),
            "dmc_ondemand userspace powersave performance simple_ondemand\n",
        )
        .unwrap();
        fs::write(
            dmc.join("available_frequencies"),
            "324000000 528000000 780000000 798000000\n",
        )
        .unwrap();
        fs::write(dmc.join("governor"), "dmc_ondemand\n").unwrap();
        fs::write(dmc.join("min_freq"), "324000000\n").unwrap();
        fs::write(dmc.join("max_freq"), "798000000\n").unwrap();

        // 1. PowerSave: CPU schedutil 408–1008 MHz, GPU simple_ondemand 300–400 MHz
        assert_eq!(apply_perf_profile_in(&pol0, PerfProfile::PowerSave), 1);
        assert!(apply_gpu_perf_profile_in(&root.join("devfreq"), PerfProfile::PowerSave));
        assert_eq!(fs::read_to_string(pol0.join("scaling_governor")).unwrap().trim(), "schedutil");
        assert_eq!(fs::read_to_string(pol0.join("scaling_min_freq")).unwrap().trim(), "408000");
        assert_eq!(fs::read_to_string(pol0.join("scaling_max_freq")).unwrap().trim(), "1008000");
        assert_eq!(fs::read_to_string(gpu.join("governor")).unwrap().trim(), "simple_ondemand");
        assert_eq!(fs::read_to_string(gpu.join("min_freq")).unwrap().trim(), "300000000");
        assert_eq!(fs::read_to_string(gpu.join("max_freq")).unwrap().trim(), "400000000");

        // 2. Balanced: CPU schedutil 600–1416 MHz, GPU simple_ondemand 300–600 MHz
        assert_eq!(apply_perf_profile_in(&pol0, PerfProfile::Balanced), 1);
        assert!(apply_gpu_perf_profile_in(&root.join("devfreq"), PerfProfile::Balanced));
        assert_eq!(fs::read_to_string(pol0.join("scaling_governor")).unwrap().trim(), "schedutil");
        assert_eq!(fs::read_to_string(pol0.join("scaling_min_freq")).unwrap().trim(), "600000");
        assert_eq!(fs::read_to_string(pol0.join("scaling_max_freq")).unwrap().trim(), "1416000");
        assert_eq!(fs::read_to_string(gpu.join("governor")).unwrap().trim(), "simple_ondemand");
        assert_eq!(fs::read_to_string(gpu.join("min_freq")).unwrap().trim(), "300000000");
        assert_eq!(fs::read_to_string(gpu.join("max_freq")).unwrap().trim(), "600000000");

        // 3. Performance: CPU schedutil 1008–1800 MHz, GPU simple_ondemand 500–800 MHz
        assert_eq!(apply_perf_profile_in(&pol0, PerfProfile::Performance), 1);
        assert!(apply_gpu_perf_profile_in(&root.join("devfreq"), PerfProfile::Performance));
        assert_eq!(fs::read_to_string(pol0.join("scaling_governor")).unwrap().trim(), "schedutil");
        assert_eq!(fs::read_to_string(pol0.join("scaling_min_freq")).unwrap().trim(), "1008000");
        assert_eq!(fs::read_to_string(pol0.join("scaling_max_freq")).unwrap().trim(), "1800000");
        assert_eq!(fs::read_to_string(gpu.join("governor")).unwrap().trim(), "simple_ondemand");
        assert_eq!(fs::read_to_string(gpu.join("min_freq")).unwrap().trim(), "500000000");
        assert_eq!(fs::read_to_string(gpu.join("max_freq")).unwrap().trim(), "800000000");

        // 4. Max: CPU performance 2016 MHz locked, GPU performance 900 MHz locked, DMC performance 798 MHz locked
        assert_eq!(apply_perf_profile_in(&pol0, PerfProfile::Max), 1);
        assert!(apply_gpu_perf_profile_in(&root.join("devfreq"), PerfProfile::Max));
        assert!(apply_dmc_perf_profile_in(&root.join("devfreq"), PerfProfile::Max));
        assert_eq!(fs::read_to_string(pol0.join("scaling_governor")).unwrap().trim(), "performance");
        assert_eq!(fs::read_to_string(pol0.join("scaling_min_freq")).unwrap().trim(), "2016000");
        assert_eq!(fs::read_to_string(pol0.join("scaling_max_freq")).unwrap().trim(), "2016000");
        assert_eq!(fs::read_to_string(gpu.join("governor")).unwrap().trim(), "performance");
        assert_eq!(fs::read_to_string(gpu.join("min_freq")).unwrap().trim(), "900000000");
        assert_eq!(fs::read_to_string(gpu.join("max_freq")).unwrap().trim(), "900000000");
        assert_eq!(fs::read_to_string(dmc.join("governor")).unwrap().trim(), "performance");
        assert_eq!(fs::read_to_string(dmc.join("min_freq")).unwrap().trim(), "798000000");
        assert_eq!(fs::read_to_string(dmc.join("max_freq")).unwrap().trim(), "798000000");

        // 5. Dedicated Sleep: CPU powersave 408 MHz locked, GPU powersave 300 MHz locked, DMC powersave 324 MHz locked
        assert_eq!(apply_sleep_profile_in(&pol0), 1);
        assert!(apply_gpu_sleep_profile_in(&root.join("devfreq")));
        assert!(apply_dmc_sleep_profile_in(&root.join("devfreq")));
        assert_eq!(fs::read_to_string(pol0.join("scaling_governor")).unwrap().trim(), "powersave");
        assert_eq!(fs::read_to_string(pol0.join("scaling_min_freq")).unwrap().trim(), "408000");
        assert_eq!(fs::read_to_string(pol0.join("scaling_max_freq")).unwrap().trim(), "408000");
        assert_eq!(fs::read_to_string(gpu.join("governor")).unwrap().trim(), "powersave");
        assert_eq!(fs::read_to_string(gpu.join("min_freq")).unwrap().trim(), "300000000");
        assert_eq!(fs::read_to_string(gpu.join("max_freq")).unwrap().trim(), "300000000");
        assert_eq!(fs::read_to_string(dmc.join("governor")).unwrap().trim(), "powersave");
        assert_eq!(fs::read_to_string(dmc.join("min_freq")).unwrap().trim(), "324000000");
        assert_eq!(fs::read_to_string(dmc.join("max_freq")).unwrap().trim(), "324000000");

        let (gpu_gov, gpu_mhz) = read_gpu_freq_info_in(&root.join("devfreq"));
        assert_eq!(gpu_gov, "powersave");
        assert_eq!(gpu_mhz, Some(300));

        // Platform default perf resolution (under Auto)
        assert_eq!(
            resolve_effective_perf_profile_for_platform(
                PerfProfile::Auto,
                None,
                Some("dc"),
                PerfContext::InGame
            ),
            PerfProfile::Performance
        );
        assert_eq!(
            resolve_effective_perf_profile_for_platform(
                PerfProfile::Auto,
                None,
                Some("gba"),
                PerfContext::InGame
            ),
            PerfProfile::PowerSave
        );
        assert_eq!(
            resolve_effective_perf_profile_for_platform(
                PerfProfile::Auto,
                Some(PerfProfile::Balanced),
                Some("dc"),
                PerfContext::InGame
            ),
            PerfProfile::Balanced
        );
        assert_eq!(
            resolve_effective_perf_profile_for_platform(
                PerfProfile::Auto,
                None,
                Some("dc"),
                PerfContext::Menu
            ),
            PerfProfile::PowerSave
        );

        // Mod-declared default perf_profile hint beats built-in Auto fallback,
        // while user per-platform override still takes top priority.
        assert_eq!(
            resolve_effective_perf_profile_with_hint(
                PerfProfile::Auto,
                None,
                Some("saturn_mod"),
                Some(PerfProfile::Performance),
                PerfContext::InGame
            ),
            PerfProfile::Performance
        );
        assert_eq!(
            resolve_effective_perf_profile_with_hint(
                PerfProfile::Auto,
                Some(PerfProfile::PowerSave),
                Some("saturn_mod"),
                Some(PerfProfile::Max),
                PerfContext::InGame
            ),
            PerfProfile::PowerSave
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn s3_mem_sleep_detects_deep_and_rejects_freeze_only() {
        let root = make_tmp_dir("s3_sleep");
        let state_file = root.join("state");
        let mode_file = root.join("mem_sleep");

        fs::write(&state_file, "freeze\n").unwrap();
        assert!(!supports_s3_mem_in(&state_file));
        assert!(enter_s3_mem_sleep_in(&state_file, &mode_file).is_err());

        fs::write(&state_file, "freeze mem\n").unwrap();
        fs::write(&mode_file, "[s2idle] deep\n").unwrap();
        assert!(supports_s3_mem_in(&state_file));
        enter_s3_mem_sleep_in(&state_file, &mode_file).unwrap();
        assert_eq!(fs::read_to_string(&mode_file).unwrap().trim(), "deep");
        assert_eq!(fs::read_to_string(&state_file).unwrap().trim(), "mem");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_charging_and_external_usb_power_for_safe_auto_sleep() {
        let root = make_tmp_dir("power_supply");
        let bat = root.join("rk817-battery");
        let usb = root.join("rk817-charger");
        fs::create_dir_all(&bat).unwrap();
        fs::create_dir_all(&usb).unwrap();

        fs::write(bat.join("type"), "Battery\n").unwrap();
        fs::write(bat.join("status"), "Discharging\n").unwrap();
        fs::write(bat.join("online"), "1\n").unwrap();
        fs::write(usb.join("type"), "USB\n").unwrap();
        fs::write(usb.join("online"), "0\n").unwrap();
        assert!(!is_external_power_or_charging_in(&root));

        // Battery reports Charging
        fs::write(bat.join("status"), "Charging\n").unwrap();
        assert!(is_external_power_or_charging_in(&root));

        // Battery reports Full
        fs::write(bat.join("status"), "Full\n").unwrap();
        assert!(is_external_power_or_charging_in(&root));

        // Battery reports Not charging / Discharging, but USB charger is online=1
        fs::write(bat.join("status"), "Not charging\n").unwrap();
        fs::write(usb.join("online"), "1\n").unwrap();
        assert!(is_external_power_or_charging_in(&root));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rk817_current_now_hysteresis_overrides_bogus_status_and_holds_deadband() {
        let root = make_tmp_dir("power_hysteresis");
        let bat = root.join("rk817-battery");
        let usb = root.join("rk817-charger");
        fs::create_dir_all(&bat).unwrap();
        fs::create_dir_all(&usb).unwrap();

        fs::write(bat.join("type"), "Battery\n").unwrap();
        fs::write(bat.join("capacity"), "72\n").unwrap();
        fs::write(bat.join("status"), "Charging\n").unwrap();
        fs::write(usb.join("type"), "USB\n").unwrap();
        fs::write(usb.join("online"), "1\n").unwrap();

        // HUD charging icon still respects current_now hysteresis (-350mA => not actively charging),
        // while S3 auto-sleep guard honors usb/online=1 so plugged-in USB/ADB never suspends.
        fs::write(bat.join("current_now"), "-350000\n").unwrap();
        assert_eq!(read_battery_status_in(&root, Some(true)), (Some(72), false));
        assert!(is_external_power_or_charging_in(&root));

        // Full battery (100%) on USB with transient negative load spike (-25mA) MUST still block S3!
        fs::write(bat.join("capacity"), "100\n").unwrap();
        fs::write(bat.join("status"), "Full\n").unwrap();
        fs::write(bat.join("current_now"), "-25000\n").unwrap();
        assert!(is_external_power_or_charging_in(&root));

        // Unplugged (usb online=0) with bogus status=Charging & negative current_now => allows S3!
        fs::write(bat.join("capacity"), "72\n").unwrap();
        fs::write(bat.join("status"), "Charging\n").unwrap();
        fs::write(usb.join("online"), "0\n").unwrap();
        fs::write(bat.join("current_now"), "-350000\n").unwrap();
        assert!(!is_external_power_or_charging_in(&root));

        // Positive current_now > +50mA overrides Discharging status => Charging!
        fs::write(bat.join("status"), "Discharging\n").unwrap();
        fs::write(bat.join("current_now"), "620000\n").unwrap();
        assert_eq!(read_battery_status_in(&root, Some(false)), (Some(72), true));
        assert!(is_external_power_or_charging_in(&root));

        // Deadband [-20mA, +50mA] holds previous state
        fs::write(bat.join("current_now"), "12000\n").unwrap();
        assert_eq!(read_battery_status_in(&root, Some(true)), (Some(72), true));
        assert_eq!(read_battery_status_in(&root, Some(false)), (Some(72), false));

        // Full in deadband stays true
        fs::write(bat.join("status"), "Full\n").unwrap();
        assert_eq!(read_battery_status_in(&root, Some(false)), (Some(72), true));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rtc_wakealarm_arms_clears_and_checks_expiration() {
        let rtc = make_tmp_dir("rtc0");
        fs::write(rtc.join("since_epoch"), "1700000000\n").unwrap();
        fs::write(rtc.join("wakealarm"), "0\n").unwrap();

        // delay=0 disables and clears wakealarm
        assert_eq!(arm_rtc_wakealarm_in(&rtc, 0), None);
        assert_eq!(fs::read_to_string(rtc.join("wakealarm")).unwrap().trim(), "0");

        // Arm for 3600s
        let target = arm_rtc_wakealarm_in(&rtc, 3600).expect("should arm rtc wakealarm");
        assert_eq!(target, 1700003600);
        assert_eq!(
            fs::read_to_string(rtc.join("wakealarm")).unwrap().trim(),
            "1700003600"
        );
        assert!(!did_rtc_wakealarm_expire_in(&rtc, target));

        // Simulate wakeup at target - 1s (within 2s jitter tolerance)
        fs::write(rtc.join("since_epoch"), "1700003599\n").unwrap();
        assert!(did_rtc_wakealarm_expire_in(&rtc, target));

        assert!(clear_rtc_wakealarm_in(&rtc));
        assert_eq!(fs::read_to_string(rtc.join("wakealarm")).unwrap().trim(), "0");

        let _ = fs::remove_dir_all(&rtc);
    }
}
