//! Hardware control helpers for Pocket AIS (RK3562):
//! - PWM backlight discovery, 5..=100% mapping, and 0-off for sleep
//! - RK3562 `cpufreq` & Mali-G52 `devfreq` 4-tier OPP scaling (`PowerSave` / `Balanced` / `Performance` / `Max`)
//!   plus dedicated ultra-low-power `Sleep` state (`powersave` min OPP)
//! - Linux S3 Suspend-to-RAM (`mem` / `deep`) ultra-low-power standby with graceful fallback
//! - Power supply / charging detection so idle auto-sleep preserves USB/ADB while charging
//! - CPU/GPU frequency & governor status reader for Web UI

use flux_mod::PerfProfile;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// `(profile, is_sleep)` cache so dedicated `Sleep` (`powersave` min OPP) never collides with `PowerSave`.
static LAST_APPLIED_STATE: Mutex<Option<(PerfProfile, bool)>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerfContext {
    /// Temporary full-speed boost during UI cold/warm startup (before SDL/GLES init and first
    /// render) until the first frame / boot crossfade completes, then drops to `Menu` (`PowerSave`).
    Boot,
    Menu,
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

const GPU_POWERSAVE_MAX_HZ: u64 = 400_000_000;
const GPU_BALANCED_MIN_HZ: u64 = 300_000_000;
const GPU_BALANCED_MAX_HZ: u64 = 600_000_000;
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
        PerfContext::MenuAnim => {
            if global == PerfProfile::Max {
                PerfProfile::Max
            } else {
                PerfProfile::Performance
            }
        }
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

/// Returns `true` when the device is charging, full on external power, or connected to an
/// online non-battery power supply (USB / AC). Used so idle auto-sleep falls back to soft sleep
/// and avoids tearing down USB/ADB while plugged in.
pub fn is_external_power_or_charging_in(root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        if let Ok(status) = fs::read_to_string(dir.join("status")) {
            let trimmed = status.trim();
            if trimmed.eq_ignore_ascii_case("charging") || trimmed.eq_ignore_ascii_case("full") {
                return true;
            }
        }
        if let Ok(online) = fs::read_to_string(dir.join("online")) {
            if online.trim() == "1" {
                let is_battery = fs::read_to_string(dir.join("type"))
                    .ok()
                    .is_some_and(|t| t.trim().eq_ignore_ascii_case("battery"));
                if !is_battery {
                    return true;
                }
            }
        }
    }
    false
}

pub fn is_external_power_or_charging() -> bool {
    is_external_power_or_charging_in(&power_supply_root())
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
        PerfProfile::Max => &["performance", "schedutil", "ondemand"],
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
        PerfProfile::Max => &["performance", "simple_ondemand"],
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
                PerfProfile::Max => (max_opp, max_opp),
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
            PerfProfile::Max => (max_opp, max_opp),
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
        PerfProfile::Max => &["performance", "dmc_ondemand", "simple_ondemand"],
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
            PerfProfile::Max => (max_opp, max_opp),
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

fn apply_perf_state(profile: PerfProfile, is_sleep: bool) -> usize {
    let mut guard = LAST_APPLIED_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let key = (profile, is_sleep);
    if *guard == Some(key) {
        return 0;
    }
    let applied = if is_sleep {
        let n = apply_sleep_profile_in(&cpufreq_root());
        let devfreq = devfreq_root();
        let _ = apply_gpu_sleep_profile_in(&devfreq);
        let _ = apply_dmc_sleep_profile_in(&devfreq);
        n
    } else {
        let n = apply_perf_profile_in(&cpufreq_root(), profile);
        let devfreq = devfreq_root();
        let _ = apply_gpu_perf_profile_in(&devfreq, profile);
        let _ = apply_dmc_perf_profile_in(&devfreq, profile);
        n
    };
    *guard = Some(key);
    applied
}

#[allow(dead_code)]
pub fn apply_perf_profile(profile: PerfProfile) -> usize {
    apply_perf_state(profile, false)
}

pub fn apply_perf_profile_for_context(
    global: PerfProfile,
    platform_override: Option<PerfProfile>,
    context: PerfContext,
) -> usize {
    let target = resolve_effective_perf_profile(global, platform_override, context);
    apply_perf_state(target, context == PerfContext::Sleep)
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
    apply_perf_state(target, context == PerfContext::Sleep)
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

        // Short-lived menu animation boost: lifts Auto/PowerSave/Balanced/Performance to Performance; keeps Max
        for global in [
            PerfProfile::Auto,
            PerfProfile::PowerSave,
            PerfProfile::Balanced,
            PerfProfile::Performance,
        ] {
            assert_eq!(
                resolve_effective_perf_profile(global, None, PerfContext::MenuAnim),
                PerfProfile::Performance
            );
        }
        assert_eq!(
            resolve_effective_perf_profile(PerfProfile::Max, None, PerfContext::MenuAnim),
            PerfProfile::Max
        );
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
}
