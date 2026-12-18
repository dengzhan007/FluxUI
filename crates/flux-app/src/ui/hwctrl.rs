//! Hardware control helpers for Pocket AIS (RK3562):
//! - PWM backlight discovery, 5..=100% mapping, and 0-off for soft sleep
//! - RK3562 `cpufreq` governor switching (`PowerSave` / `Balanced` / `Performance`)
//! - CPU frequency & governor status reader for Web UI

use flux_mod::PerfProfile;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static LAST_APPLIED_PROFILE: Mutex<Option<PerfProfile>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerfContext {
    Menu,
    InGame,
    Paused,
    FastForward,
    Sleep,
}

/// Resolve the effective CPU performance profile for the current context.
pub fn resolve_effective_perf_profile(
    global: PerfProfile,
    platform_override: Option<PerfProfile>,
    context: PerfContext,
) -> PerfProfile {
    match context {
        PerfContext::Sleep => PerfProfile::PowerSave,
        PerfContext::Menu | PerfContext::Paused => {
            if global == PerfProfile::Balanced {
                PerfProfile::PowerSave
            } else {
                global
            }
        }
        PerfContext::InGame => platform_override.unwrap_or(global),
        PerfContext::FastForward => PerfProfile::Performance,
    }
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

pub fn choose_governor(profile: PerfProfile, available: &str) -> &'static str {
    let prefs: &[&str] = match profile {
        PerfProfile::PowerSave => &["powersave", "schedutil", "ondemand", "conservative"],
        PerfProfile::Balanced => &["schedutil", "ondemand", "interactive", "powersave"],
        PerfProfile::Performance => &["performance", "schedutil", "ondemand"],
    };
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

pub fn apply_perf_profile_in(root: &Path, profile: PerfProfile) -> usize {
    let policies = discover_cpufreq_policies_in(root);
    let mut applied = 0;
    for pol in policies {
        let avail = fs::read_to_string(pol.join("scaling_available_governors")).unwrap_or_default();
        let gov = choose_governor(profile, &avail);
        if fs::write(pol.join("scaling_governor"), format!("{gov}\n")).is_ok() {
            applied += 1;
        }
    }
    applied
}

pub fn apply_perf_profile(profile: PerfProfile) -> usize {
    let mut guard = LAST_APPLIED_PROFILE.lock().unwrap_or_else(|e| e.into_inner());
    if *guard == Some(profile) {
        return 0;
    }
    let applied = apply_perf_profile_in(&cpufreq_root(), profile);
    *guard = Some(profile);
    applied
}

pub fn apply_perf_profile_for_context(
    global: PerfProfile,
    platform_override: Option<PerfProfile>,
    context: PerfContext,
) -> usize {
    let target = resolve_effective_perf_profile(global, platform_override, context);
    apply_perf_profile(target)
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

        // PowerSave without powersave governor falls back to schedutil
        assert_eq!(apply_perf_profile_in(&root, PerfProfile::PowerSave), 1);
        assert_eq!(
            fs::read_to_string(pol0.join("scaling_governor"))
                .unwrap()
                .trim(),
            "schedutil"
        );

        assert_eq!(apply_perf_profile_in(&root, PerfProfile::Performance), 1);
        assert_eq!(
            fs::read_to_string(pol0.join("scaling_governor"))
                .unwrap()
                .trim(),
            "performance"
        );

        let (gov, mhz) = read_cpu_freq_info_in(&root);
        assert_eq!(gov, "performance");
        assert_eq!(mhz, Some(1416));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_effective_perf_profile_covers_all_five_contexts() {
        // Balanced global: Menu/Paused/Sleep drop to PowerSave; InGame uses Balanced or override; FastForward -> Performance
        assert_eq!(
            resolve_effective_perf_profile(PerfProfile::Balanced, None, PerfContext::Menu),
            PerfProfile::PowerSave
        );
        assert_eq!(
            resolve_effective_perf_profile(PerfProfile::Balanced, None, PerfContext::Paused),
            PerfProfile::PowerSave
        );
        assert_eq!(
            resolve_effective_perf_profile(PerfProfile::Balanced, None, PerfContext::Sleep),
            PerfProfile::PowerSave
        );
        assert_eq!(
            resolve_effective_perf_profile(PerfProfile::Balanced, None, PerfContext::InGame),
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
        assert_eq!(
            resolve_effective_perf_profile(PerfProfile::Balanced, None, PerfContext::FastForward),
            PerfProfile::Performance
        );

        // User-locked Performance: Menu/Paused stay Performance, Sleep still PowerSave
        assert_eq!(
            resolve_effective_perf_profile(PerfProfile::Performance, None, PerfContext::Menu),
            PerfProfile::Performance
        );
        assert_eq!(
            resolve_effective_perf_profile(PerfProfile::Performance, None, PerfContext::Paused),
            PerfProfile::Performance
        );
        assert_eq!(
            resolve_effective_perf_profile(PerfProfile::Performance, None, PerfContext::Sleep),
            PerfProfile::PowerSave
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
}
