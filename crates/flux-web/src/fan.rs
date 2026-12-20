//! PWM fan hardware discovery, thermal telemetry, and background curve controller.
//!
//! Verified Pocket AIS hardware layout:
//! - Fan hwmon: `/sys/class/hwmon/hwmon5 -> ../../devices/platform/pwm-fan/hwmon/hwmon5`
//!   (`pwm1` accepts `0..=255`; `0` lets the kernel gate `fan-vcc`, optional `fan1_input` RPM)
//!   - Hardware deadband: `pwm1 <= 20` is `0 RPM`; lowest stable controllable RPM is `pwm1 >= 40`
//!     (~16% duty, ~1540 RPM), and `0 -> non-zero` triggers a brief hardware kickstart pulse.
//! - SoC thermal: `/sys/class/thermal/thermal_zone0` (`type = soc-thermal`, `temp` in millidegrees C)
//! - Battery thermal: `/sys/class/thermal/thermal_zone1` (`type = battery`, `temp` in millidegrees C)

use flux_mod::{
    FanCurvePoint, FanCustomKind, FanCustomPreset, FanMode, FanPerfMap, FanPrefs,
    MIN_FAN_SPIN_DUTY_PCT, PerfProfile, UserPrefs,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub fn default_hwmon_dir() -> PathBuf {
    std::env::var_os("FLUXUI_HWMON_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/sys/class/hwmon"))
}

pub fn default_thermal_dir() -> PathBuf {
    std::env::var_os("FLUXUI_THERMAL_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/sys/class/thermal"))
}

pub fn pct_to_pwm(pct: u8) -> u8 {
    let clamped = pct.min(100) as u16;
    ((clamped * 255 + 50) / 100) as u8
}

pub fn pwm_to_pct(pwm: u8) -> u8 {
    (((pwm as u16) * 100 + 127) / 255).min(100) as u8
}

pub fn builtin_curves_map() -> BTreeMap<String, Vec<FanCurvePoint>> {
    let mut map = BTreeMap::new();
    for mode in [
        FanMode::Auto,
        FanMode::Quiet,
        FanMode::Balanced,
        FanMode::Performance,
        FanMode::Turbo,
    ] {
        map.insert(
            mode.as_str().to_string(),
            FanPrefs::preset_curve(mode).to_vec(),
        );
    }
    map
}

/// Discover the Linux `pwm-fan` hwmon node containing `pwm1`.
pub fn discover_fan_hwmon(hwmon_root: &Path) -> Option<PathBuf> {
    let Ok(entries) = fs::read_dir(hwmon_root) else {
        return None;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("pwm1").exists())
        .collect();
    dirs.sort();

    for dir in &dirs {
        let name_matches = fs::read_to_string(dir.join("name"))
            .map(|s| s.trim().to_ascii_lowercase().contains("fan"))
            .unwrap_or(false);
        let link_matches = fs::read_link(dir)
            .ok()
            .or_else(|| fs::canonicalize(dir).ok())
            .map(|p| p.to_string_lossy().to_ascii_lowercase().contains("pwm-fan"))
            .unwrap_or(false);
        if name_matches || link_matches {
            return Some(dir.clone());
        }
    }
    dirs.into_iter().next()
}

/// Read `(soc_temp_c, battery_temp_c)` from Linux thermal zones (millidegrees C -> °C).
pub fn read_thermal_temps(thermal_root: &Path) -> (Option<f32>, Option<f32>) {
    let Ok(entries) = fs::read_dir(thermal_root) else {
        return (None, None);
    };
    let mut zones: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("thermal_zone"))
        })
        .collect();
    zones.sort();

    let mut soc_exact: Option<f32> = None;
    let mut soc_fuzzy: Option<f32> = None;
    let mut first_temp: Option<f32> = None;
    let mut battery: Option<f32> = None;

    for zone in zones {
        let Ok(raw_temp) = fs::read_to_string(zone.join("temp")) else {
            continue;
        };
        let Ok(milli_c) = raw_temp.trim().parse::<i32>() else {
            continue;
        };
        let temp_c = (milli_c as f32 / 100.0).round() / 10.0;
        if first_temp.is_none() {
            first_temp = Some(temp_c);
        }
        let ztype = fs::read_to_string(zone.join("type"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if ztype == "soc-thermal" {
            soc_exact = Some(temp_c);
        } else if soc_fuzzy.is_none() && (ztype.contains("soc") || ztype.contains("cpu")) {
            soc_fuzzy = Some(temp_c);
        } else if battery.is_none() && (ztype == "battery" || ztype.contains("bat")) {
            battery = Some(temp_c);
        }
    }

    (soc_exact.or(soc_fuzzy).or(first_temp), battery)
}

#[derive(Debug, Clone, Serialize)]
pub struct FanSnapshot {
    pub available: bool,
    pub hwmon_name: Option<String>,
    pub hwmon_path: Option<String>,
    pub soc_temp_c: Option<f32>,
    pub battery_temp_c: Option<f32>,
    pub target_duty_pct: u8,
    pub min_spin_duty_pct: u8,
    pub pwm_raw: Option<u8>,
    pub duty_pct: Option<u8>,
    pub rpm: Option<u32>,
    pub active_platform: Option<String>,
    pub effective_perf_profile: PerfProfile,
    pub effective_selector: String,
    pub effective_label: String,
    pub effective_source: String,
    pub builtin_curves: BTreeMap<String, Vec<FanCurvePoint>>,
    pub prefs: FanPrefs,
    pub error: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct FanPatch {
    pub mode: Option<FanMode>,
    /// Set active saved custom preset ID; empty string clears `active_preset_id` to `None`.
    pub active_preset_id: Option<String>,
    #[serde(default)]
    pub clear_active_preset: Option<bool>,
    pub fixed_pct: Option<u8>,
    pub hysteresis_c: Option<u8>,
    pub curve: Option<Vec<FanCurvePoint>>,
    pub custom_presets: Option<Vec<FanCustomPreset>>,
    pub perf_map: Option<FanPerfMap>,
    pub platform_modes: Option<BTreeMap<String, String>>,
}

impl FanPatch {
    pub fn apply_to(&self, prefs: &mut FanPrefs) {
        if let Some(ref presets) = self.custom_presets {
            prefs.custom_presets = presets.clone();
        }
        if let Some(m) = self.mode {
            prefs.mode = m;
            if self.active_preset_id.is_none() {
                prefs.active_preset_id = None;
            }
        }
        if self.clear_active_preset == Some(true) {
            prefs.active_preset_id = None;
        }
        if let Some(ref pid) = self.active_preset_id {
            let trimmed = pid.trim();
            if trimmed.is_empty() {
                prefs.active_preset_id = None;
            } else {
                prefs.active_preset_id = Some(trimmed.to_string());
            }
        }
        if let Some(pct) = self.fixed_pct {
            prefs.fixed_pct = pct.min(100);
        }
        if let Some(h) = self.hysteresis_c {
            prefs.hysteresis_c = h;
        }
        if let Some(ref curve) = self.curve {
            if !curve.is_empty() {
                prefs.curve = curve.clone();
            }
        }
        if let Some(ref pm) = self.perf_map {
            prefs.perf_map = pm.clone();
        }
        if let Some(ref plat) = self.platform_modes {
            prefs.platform_modes = plat.clone();
        }
        *prefs = prefs.clamped();
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct FanPresetUpsert {
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub kind: FanCustomKind,
    pub fixed_pct: Option<u8>,
    pub curve: Option<Vec<FanCurvePoint>>,
    #[serde(default)]
    pub activate: Option<bool>,
}

fn read_hwmon_metrics(dir: &Path) -> (Option<String>, Option<u8>, Option<u8>, Option<u32>) {
    let hwmon_name = fs::read_to_string(dir.join("name"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let pwm_raw = fs::read_to_string(dir.join("pwm1"))
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .map(|v| v.min(255) as u8);
    let duty_pct = pwm_raw.map(pwm_to_pct);
    let rpm = fs::read_to_string(dir.join("fan1_input"))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok());
    (hwmon_name, pwm_raw, duty_pct, rpm)
}

/// Read current fan telemetry and resolved target for `user` with an optional Mod/custom-platform
/// `perf_profile` hint without writing sysfs.
pub fn read_fan_snapshot_for_user_with_hint_in(
    user: &UserPrefs,
    active_platform: Option<&str>,
    platform_default_perf: Option<PerfProfile>,
    hwmon_root: &Path,
    thermal_root: &Path,
) -> FanSnapshot {
    let clean = user.fan.clamped();
    let (soc_temp_c, battery_temp_c) = read_thermal_temps(thermal_root);
    let builtin_curves = builtin_curves_map();

    if let Some(dir) = discover_fan_hwmon(hwmon_root) {
        let (hwmon_name, pwm_raw, duty_pct, rpm) = read_hwmon_metrics(&dir);
        let was_running = pwm_raw.unwrap_or(0) > 0;
        let (target_duty_pct, target) = user.evaluate_fan_for_with_hint(
            active_platform,
            platform_default_perf,
            soc_temp_c,
            was_running,
        );
        FanSnapshot {
            available: true,
            hwmon_name,
            hwmon_path: Some(dir.to_string_lossy().into_owned()),
            soc_temp_c,
            battery_temp_c,
            target_duty_pct,
            min_spin_duty_pct: MIN_FAN_SPIN_DUTY_PCT,
            pwm_raw,
            duty_pct,
            rpm,
            active_platform: target.active_platform,
            effective_perf_profile: target.effective_perf,
            effective_selector: target.selector,
            effective_label: target.label,
            effective_source: target.source,
            builtin_curves,
            prefs: clean,
            error: None,
        }
    } else {
        let (target_duty_pct, target) = user.evaluate_fan_for_with_hint(
            active_platform,
            platform_default_perf,
            soc_temp_c,
            false,
        );
        FanSnapshot {
            available: false,
            hwmon_name: None,
            hwmon_path: None,
            soc_temp_c,
            battery_temp_c,
            target_duty_pct,
            min_spin_duty_pct: MIN_FAN_SPIN_DUTY_PCT,
            pwm_raw: None,
            duty_pct: None,
            rpm: None,
            active_platform: target.active_platform,
            effective_perf_profile: target.effective_perf,
            effective_selector: target.selector,
            effective_label: target.label,
            effective_source: target.source,
            builtin_curves,
            prefs: clean,
            error: None,
        }
    }
}

/// Read current fan telemetry and resolved target for `user` without writing sysfs.
pub fn read_fan_snapshot_for_user_in(
    user: &UserPrefs,
    active_platform: Option<&str>,
    hwmon_root: &Path,
    thermal_root: &Path,
) -> FanSnapshot {
    read_fan_snapshot_for_user_with_hint_in(user, active_platform, None, hwmon_root, thermal_root)
}

/// Evaluate and apply `user` fan preferences (including `FollowPerf`, per-platform overrides,
/// Mod/custom-platform `perf_profile` hints, PWM deadband clamping, and stop/start hysteresis)
/// to the discovered `pwm-fan` `pwm1` sysfs node.
pub fn apply_fan_for_user_with_hint_in_with_state(
    user: &UserPrefs,
    active_platform: Option<&str>,
    platform_default_perf: Option<PerfProfile>,
    hwmon_root: &Path,
    thermal_root: &Path,
    last_written_pwm: Option<&mut Option<u8>>,
    fan_running: Option<&mut bool>,
) -> FanSnapshot {
    let clean = user.fan.clamped();
    let (soc_temp_c, battery_temp_c) = read_thermal_temps(thermal_root);
    let was_running = fan_running.as_deref().copied().unwrap_or(false);
    let (target_duty_pct, target) = user.evaluate_fan_for_with_hint(
        active_platform,
        platform_default_perf,
        soc_temp_c,
        was_running,
    );
    if let Some(running) = fan_running {
        *running = target_duty_pct > 0;
    }
    let target_pwm = pct_to_pwm(target_duty_pct);
    let builtin_curves = builtin_curves_map();

    let Some(dir) = discover_fan_hwmon(hwmon_root) else {
        return FanSnapshot {
            available: false,
            hwmon_name: None,
            hwmon_path: None,
            soc_temp_c,
            battery_temp_c,
            target_duty_pct,
            min_spin_duty_pct: MIN_FAN_SPIN_DUTY_PCT,
            pwm_raw: None,
            duty_pct: None,
            rpm: None,
            active_platform: target.active_platform,
            effective_perf_profile: target.effective_perf,
            effective_selector: target.selector,
            effective_label: target.label,
            effective_source: target.source,
            builtin_curves,
            prefs: clean,
            error: None,
        };
    };

    let should_write = match &last_written_pwm {
        Some(prev) => **prev != Some(target_pwm),
        None => true,
    };

    let mut error = None;
    if should_write {
        let pwm_path = dir.join("pwm1");
        if let Err(e) = fs::write(&pwm_path, target_pwm.to_string()) {
            error = Some(format!("write {} failed: {e}", pwm_path.display()));
        } else if let Some(prev) = last_written_pwm {
            *prev = Some(target_pwm);
        }
    }

    let (hwmon_name, pwm_raw, duty_pct, rpm) = read_hwmon_metrics(&dir);
    FanSnapshot {
        available: true,
        hwmon_name,
        hwmon_path: Some(dir.to_string_lossy().into_owned()),
        soc_temp_c,
        battery_temp_c,
        target_duty_pct,
        min_spin_duty_pct: MIN_FAN_SPIN_DUTY_PCT,
        pwm_raw,
        duty_pct,
        rpm,
        active_platform: target.active_platform,
        effective_perf_profile: target.effective_perf,
        effective_selector: target.selector,
        effective_label: target.label,
        effective_source: target.source,
        builtin_curves,
        prefs: clean,
        error,
    }
}

/// Evaluate and apply `user` fan preferences (including `FollowPerf`, per-platform overrides,
/// PWM deadband clamping, and stop/start hysteresis) to the discovered `pwm-fan` `pwm1` sysfs node.
pub fn apply_fan_for_user_in_with_state(
    user: &UserPrefs,
    active_platform: Option<&str>,
    hwmon_root: &Path,
    thermal_root: &Path,
    last_written_pwm: Option<&mut Option<u8>>,
    fan_running: Option<&mut bool>,
) -> FanSnapshot {
    apply_fan_for_user_with_hint_in_with_state(
        user,
        active_platform,
        None,
        hwmon_root,
        thermal_root,
        last_written_pwm,
        fan_running,
    )
}

/// Evaluate and apply `user` fan preferences without persistent hysteresis state.
pub fn apply_fan_for_user_in(
    user: &UserPrefs,
    active_platform: Option<&str>,
    hwmon_root: &Path,
    thermal_root: &Path,
    last_written_pwm: Option<&mut Option<u8>>,
) -> FanSnapshot {
    apply_fan_for_user_in_with_state(
        user,
        active_platform,
        hwmon_root,
        thermal_root,
        last_written_pwm,
        None,
    )
}

pub fn read_fan_snapshot_for_user_with_hint(
    user: &UserPrefs,
    active_platform: Option<&str>,
    platform_default_perf: Option<PerfProfile>,
) -> FanSnapshot {
    read_fan_snapshot_for_user_with_hint_in(
        user,
        active_platform,
        platform_default_perf,
        &default_hwmon_dir(),
        &default_thermal_dir(),
    )
}

pub fn read_fan_snapshot_for_user(
    user: &UserPrefs,
    active_platform: Option<&str>,
) -> FanSnapshot {
    read_fan_snapshot_for_user_with_hint(user, active_platform, None)
}

pub fn apply_fan_for_user_with_hint(
    user: &UserPrefs,
    active_platform: Option<&str>,
    platform_default_perf: Option<PerfProfile>,
) -> FanSnapshot {
    apply_fan_for_user_with_hint_in_with_state(
        user,
        active_platform,
        platform_default_perf,
        &default_hwmon_dir(),
        &default_thermal_dir(),
        None,
        None,
    )
}

pub fn apply_fan_for_user(user: &UserPrefs, active_platform: Option<&str>) -> FanSnapshot {
    apply_fan_for_user_with_hint(user, active_platform, None)
}

/// Read current fan telemetry and preferences without writing sysfs (global default context).
pub fn read_fan_snapshot_in(
    prefs: &FanPrefs,
    hwmon_root: &Path,
    thermal_root: &Path,
) -> FanSnapshot {
    let user = UserPrefs {
        fan: prefs.clone(),
        ..UserPrefs::default()
    };
    read_fan_snapshot_for_user_in(&user, None, hwmon_root, thermal_root)
}

/// Evaluate and apply `prefs` to the discovered `pwm-fan` `pwm1` sysfs node (global default context).
pub fn apply_fan_prefs_in(
    prefs: &FanPrefs,
    hwmon_root: &Path,
    thermal_root: &Path,
    last_written_pwm: Option<&mut Option<u8>>,
) -> FanSnapshot {
    let user = UserPrefs {
        fan: prefs.clone(),
        ..UserPrefs::default()
    };
    apply_fan_for_user_in(&user, None, hwmon_root, thermal_root, last_written_pwm)
}

pub fn read_fan_snapshot(prefs: &FanPrefs) -> FanSnapshot {
    read_fan_snapshot_in(prefs, &default_hwmon_dir(), &default_thermal_dir())
}

pub fn apply_fan_prefs(prefs: &FanPrefs) -> FanSnapshot {
    apply_fan_prefs_in(prefs, &default_hwmon_dir(), &default_thermal_dir(), None)
}

pub type PlatformPerfHintLookup = Arc<dyn Fn(&str) -> Option<PerfProfile> + Send + Sync>;

/// Spawn a lightweight background thread that updates `pwm1` every 2 seconds according to
/// `user.toml`'s `[fan]` config, active in-game platform, optional Mod/custom-platform
/// `perf_profile` hint, effective `PerfProfile`, hysteresis state, and live SoC temperature.
/// Exits immediately if no `pwm-fan` hwmon node is present (e.g. on desktop/CI hosts).
pub fn spawn_fan_controller_with_hint(
    prefs_path: PathBuf,
    active_platform: Arc<Mutex<Option<String>>>,
    hint_lookup: Option<PlatformPerfHintLookup>,
    stop: Arc<AtomicBool>,
) -> Option<thread::JoinHandle<()>> {
    let hwmon_root = default_hwmon_dir();
    if discover_fan_hwmon(&hwmon_root).is_none() {
        return None;
    }
    let thermal_root = default_thermal_dir();
    thread::Builder::new()
        .name("fluxui-fan-ctrl".into())
        .spawn(move || {
            let mut last_pwm: Option<u8> = None;
            let mut fan_running = false;
            while !stop.load(Ordering::Acquire) {
                let user = UserPrefs::load(&prefs_path);
                let plat = active_platform.lock().ok().and_then(|g| g.clone());
                let hint = plat
                    .as_deref()
                    .and_then(|pid| hint_lookup.as_ref().and_then(|f| f(pid)));
                let _ = apply_fan_for_user_with_hint_in_with_state(
                    &user,
                    plat.as_deref(),
                    hint,
                    &hwmon_root,
                    &thermal_root,
                    Some(&mut last_pwm),
                    Some(&mut fan_running),
                );
                for _ in 0..10 {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(200));
                }
            }
        })
        .ok()
}

pub fn spawn_fan_controller(
    prefs_path: PathBuf,
    active_platform: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
) -> Option<thread::JoinHandle<()>> {
    spawn_fan_controller_with_hint(prefs_path, active_platform, None, stop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_mock_sysfs(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root =
            std::env::temp_dir().join(format!("fluxui_fan_test_{}_{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let hwmon = root.join("hwmon");
        let thermal = root.join("thermal");
        fs::create_dir_all(hwmon.join("hwmon0")).unwrap();
        fs::write(hwmon.join("hwmon0/name"), "soc_thermal\n").unwrap();

        fs::create_dir_all(hwmon.join("hwmon5")).unwrap();
        fs::write(hwmon.join("hwmon5/name"), "pwmfan\n").unwrap();
        fs::write(hwmon.join("hwmon5/pwm1"), "0\n").unwrap();
        fs::write(hwmon.join("hwmon5/fan1_input"), "3200\n").unwrap();

        fs::create_dir_all(thermal.join("thermal_zone0")).unwrap();
        fs::write(thermal.join("thermal_zone0/type"), "soc-thermal\n").unwrap();
        fs::write(thermal.join("thermal_zone0/temp"), "65000\n").unwrap();

        fs::create_dir_all(thermal.join("thermal_zone1")).unwrap();
        fs::write(thermal.join("thermal_zone1/type"), "battery\n").unwrap();
        fs::write(thermal.join("thermal_zone1/temp"), "28500\n").unwrap();

        (root, hwmon, thermal)
    }

    #[test]
    fn pwm_pct_conversion_roundtrips_cleanly() {
        assert_eq!(pct_to_pwm(0), 0);
        assert_eq!(pct_to_pwm(50), 128);
        assert_eq!(pct_to_pwm(100), 255);
        assert_eq!(pwm_to_pct(0), 0);
        assert_eq!(pwm_to_pct(128), 50);
        assert_eq!(pwm_to_pct(255), 100);
    }

    #[test]
    fn discovers_pwmfan_and_applies_modes_and_custom_curve() {
        let (root, hwmon, thermal) = setup_mock_sysfs("apply");

        let found = discover_fan_hwmon(&hwmon).expect("should find hwmon5");
        assert_eq!(found.file_name().and_then(|s| s.to_str()), Some("hwmon5"));

        let (soc, bat) = read_thermal_temps(&thermal);
        assert_eq!(soc, Some(65.0));
        assert_eq!(bat, Some(28.5));

        // Default Auto at 65°C -> 65% -> pwm1 = 166
        let mut last_pwm = None;
        let snap = apply_fan_prefs_in(&FanPrefs::default(), &hwmon, &thermal, Some(&mut last_pwm));
        assert!(snap.available);
        assert_eq!(snap.hwmon_name.as_deref(), Some("pwmfan"));
        assert_eq!(snap.min_spin_duty_pct, MIN_FAN_SPIN_DUTY_PCT);
        assert!(snap.builtin_curves.contains_key("turbo"));
        assert_eq!(snap.target_duty_pct, 65);
        assert_eq!(snap.pwm_raw, Some(pct_to_pwm(65)));
        assert_eq!(snap.duty_pct, Some(65));
        assert_eq!(snap.rpm, Some(3200));
        assert!(snap.error.is_none());

        // Off mode -> pwm1 = 0
        let off = FanPrefs {
            mode: FanMode::Off,
            ..FanPrefs::default()
        };
        let snap = apply_fan_prefs_in(&off, &hwmon, &thermal, Some(&mut last_pwm));
        assert_eq!(snap.target_duty_pct, 0);
        assert_eq!(snap.pwm_raw, Some(0));
        assert_eq!(
            fs::read_to_string(hwmon.join("hwmon5/pwm1"))
                .unwrap()
                .trim(),
            "0"
        );

        // Custom fixed 80% -> pwm1 = 204
        let fixed = FanPrefs {
            mode: FanMode::CustomFixed,
            fixed_pct: 80,
            ..FanPrefs::default()
        };
        let snap = apply_fan_prefs_in(&fixed, &hwmon, &thermal, Some(&mut last_pwm));
        assert_eq!(snap.target_duty_pct, 80);
        assert_eq!(snap.pwm_raw, Some(204));

        // Custom curve at 65°C between (60, 40) and (70, 80) -> 60% -> pwm1 = 153
        let custom = FanPrefs {
            mode: FanMode::CustomCurve,
            fixed_pct: 50,
            curve: vec![
                FanCurvePoint {
                    temp_c: 40,
                    duty_pct: 0,
                },
                FanCurvePoint {
                    temp_c: 60,
                    duty_pct: 40,
                },
                FanCurvePoint {
                    temp_c: 70,
                    duty_pct: 80,
                },
                FanCurvePoint {
                    temp_c: 80,
                    duty_pct: 100,
                },
            ],
            ..FanPrefs::default()
        };
        let snap = apply_fan_prefs_in(&custom, &hwmon, &thermal, Some(&mut last_pwm));
        assert_eq!(snap.target_duty_pct, 60);
        assert_eq!(snap.pwm_raw, Some(153));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn applies_follow_perf_custom_presets_and_platform_overrides() {
        let (root, hwmon, thermal) = setup_mock_sysfs("advanced");
        let mut user = UserPrefs::default();
        user.perf_profile = PerfProfile::PowerSave;
        user.fan.mode = FanMode::FollowPerf;
        user.fan
            .upsert_custom_preset(
                Some("night-low".into()),
                "夜间微风".into(),
                FanCustomKind::Fixed,
                25,
                flux_mod::default_fan_curve(),
                false,
            )
            .unwrap();
        user.fan.perf_map.power_save = "preset:night-low".into();
        user.fan
            .platform_modes
            .insert("psp".into(), "performance".into());

        // In menu under PowerSave -> FollowPerf resolves to preset:night-low (25%)
        let snap_menu = apply_fan_for_user_in(&user, None, &hwmon, &thermal, None);
        assert_eq!(snap_menu.target_duty_pct, 25);
        assert_eq!(snap_menu.effective_selector, "preset:night-low");
        assert_eq!(snap_menu.effective_source, "follow_perf");
        assert_eq!(snap_menu.effective_perf_profile, PerfProfile::PowerSave);
        assert!(snap_menu.builtin_curves.contains_key("quiet"));
        assert!(snap_menu.builtin_curves.contains_key("turbo"));

        // In PSP game -> platform override "performance" at 65°C -> 90%
        let snap_psp = apply_fan_for_user_in(&user, Some("psp"), &hwmon, &thermal, None);
        assert_eq!(snap_psp.target_duty_pct, 90);
        assert_eq!(snap_psp.effective_selector, "performance");
        assert_eq!(snap_psp.effective_source, "platform_override");
        assert_eq!(snap_psp.active_platform.as_deref(), Some("psp"));

        // Max perf profile -> FollowPerf resolves to Turbo (65°C -> 100%)
        user.perf_profile = PerfProfile::Max;
        let snap_max = apply_fan_for_user_in(&user, None, &hwmon, &thermal, None);
        assert_eq!(snap_max.effective_perf_profile, PerfProfile::Max);
        assert_eq!(snap_max.effective_selector, "turbo");
        assert_eq!(snap_max.target_duty_pct, 100);

        // Mod-added platform hint under Balanced -> FollowPerf resolves to Turbo for "psv"
        user.perf_profile = PerfProfile::Balanced;
        let snap_mod = apply_fan_for_user_with_hint_in_with_state(
            &user,
            Some("psv"),
            Some(PerfProfile::Max),
            &hwmon,
            &thermal,
            None,
            None,
        );
        assert_eq!(snap_mod.effective_perf_profile, PerfProfile::Max);
        assert_eq!(snap_mod.effective_selector, "turbo");
        assert_eq!(snap_mod.effective_source, "follow_perf");
        assert_eq!(snap_mod.target_duty_pct, 100);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn hysteresis_prevents_spin_chatter_around_start_threshold() {
        let (root, hwmon, thermal) = setup_mock_sysfs("hyst");
        let mut user = UserPrefs::default();
        user.fan.mode = FanMode::Balanced; // 45°C -> 0%, 55°C -> 35%, default hyst = 4°C
        let mut last_pwm = None;
        let mut fan_running = false;

        // 1. 43°C while stopped -> stays 0%
        fs::write(thermal.join("thermal_zone0/temp"), "43000\n").unwrap();
        let s1 = apply_fan_for_user_in_with_state(
            &user,
            None,
            &hwmon,
            &thermal,
            Some(&mut last_pwm),
            Some(&mut fan_running),
        );
        assert_eq!(s1.target_duty_pct, 0);
        assert!(!fan_running);

        // 2. Rise to 50°C -> spins up (> 0%), fan_running becomes true
        fs::write(thermal.join("thermal_zone0/temp"), "50000\n").unwrap();
        let s2 = apply_fan_for_user_in_with_state(
            &user,
            None,
            &hwmon,
            &thermal,
            Some(&mut last_pwm),
            Some(&mut fan_running),
        );
        assert!(s2.target_duty_pct >= MIN_FAN_SPIN_DUTY_PCT);
        assert!(fan_running);

        // 3. Drop to 43°C (>= 45 - 4 = 41°C) -> stays at MIN_FAN_SPIN_DUTY_PCT (16%)
        fs::write(thermal.join("thermal_zone0/temp"), "43000\n").unwrap();
        let s3 = apply_fan_for_user_in_with_state(
            &user,
            None,
            &hwmon,
            &thermal,
            Some(&mut last_pwm),
            Some(&mut fan_running),
        );
        assert_eq!(s3.target_duty_pct, MIN_FAN_SPIN_DUTY_PCT);
        assert!(fan_running);

        // 4. Drop to 40°C (< 41°C) -> stops cleanly
        fs::write(thermal.join("thermal_zone0/temp"), "40000\n").unwrap();
        let s4 = apply_fan_for_user_in_with_state(
            &user,
            None,
            &hwmon,
            &thermal,
            Some(&mut last_pwm),
            Some(&mut fan_running),
        );
        assert_eq!(s4.target_duty_pct, 0);
        assert!(!fan_running);

        let _ = fs::remove_dir_all(&root);
    }
}
