//! PWM fan hardware discovery, thermal telemetry, and smooth background curve controller.
//!
//! Verified Pocket AIS hardware layout:
//! - Fan hwmon: `/sys/class/hwmon/hwmon5 -> ../../devices/platform/pwm-fan/hwmon/hwmon5`
//!   (`pwm1` accepts `0..=255`; `0` lets the kernel gate `fan-vcc`, optional `fan1_input` RPM,
//!   and `smart` enables/disables the kernel's built-in 45/55/65°C thermal loop)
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
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// Exponential moving average smoothing factor per 1.0s control tick (time constant ~3.5s).
pub const TEMP_EMA_ALPHA_PER_SEC: f32 = 0.25;
/// Maximum upward PWM slew rate per second (~3.1% duty/sec) under normal temperatures.
pub const MAX_PWM_STEP_UP_PER_SEC: f64 = 8.0;
/// Maximum downward PWM slew rate per second (~2.0% duty/sec) for gentle acoustic glide.
pub const MAX_PWM_STEP_DOWN_PER_SEC: f64 = 5.0;
/// Minimum seconds the fan stays spinning after starting before thermal curves may stop it.
pub const MIN_SPIN_DWELL_SECS: f64 = 15.0;
/// Minimum seconds the fan stays stopped after stopping before thermal curves may restart it.
pub const MIN_STOP_DWELL_SECS: f64 = 6.0;
/// Raw SoC temperature (°C) above which EMA & upward slew limits are bypassed for thermal safety.
pub const EMERGENCY_TEMP_C: f32 = 80.0;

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

/// Disable the kernel `pwm-fan` built-in smart thermal loop (`hwmon/smart = 0`) before FluxUI
/// writes `pwm1`, preventing kernel 45/55/65°C steps from fighting FluxUI or causing kickstart bursts.
pub fn ensure_kernel_smart_disabled(dir: &Path) -> Option<String> {
    let smart_path = dir.join("smart");
    if !smart_path.exists() {
        return None;
    }
    let needs_disable = match fs::read_to_string(&smart_path) {
        Ok(val) => val.trim() != "0",
        Err(_) => true,
    };
    if needs_disable {
        if let Err(e) = fs::write(&smart_path, "0") {
            return Some(format!("write {} failed: {e}", smart_path.display()));
        }
    }
    None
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

/// Persistent runtime state shared across the background fan controller, platform-switch guards,
/// and Web API writes so hysteresis, EMA smoothing, dwell timers, and PWM ramping stay coherent.
#[derive(Debug, Default, Clone)]
pub struct FanControllerState {
    pub last_written_pwm: Option<u8>,
    pub fan_running: bool,
    pub smoothed_temp_c: Option<f32>,
    pub last_tick_secs: Option<f64>,
    pub last_start_secs: Option<f64>,
    pub last_stop_secs: Option<f64>,
}

fn shared_fan_state() -> &'static Mutex<FanControllerState> {
    static STATE: OnceLock<Mutex<FanControllerState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(FanControllerState::default()))
}

fn monotonic_secs() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

fn slew_step(rate_per_sec: f64, dt_secs: f64) -> u8 {
    if dt_secs < 0.2 {
        return 0;
    }
    (rate_per_sec * dt_secs).round().clamp(1.0, 255.0) as u8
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

/// Evaluate and smoothly apply `user` fan preferences to `pwm1` using EMA temperature filtering,
/// asymmetric PWM slew-rate limiting, deadband-safe spin-up/spin-down transitions, minimum dwell
/// timers, and kernel `smart = 0` takeover.
pub fn apply_fan_smooth_in(
    user: &UserPrefs,
    active_platform: Option<&str>,
    platform_default_perf: Option<PerfProfile>,
    hwmon_root: &Path,
    thermal_root: &Path,
    state: &mut FanControllerState,
    now_secs: f64,
) -> FanSnapshot {
    let clean = user.fan.clamped();
    let (soc_temp_c, battery_temp_c) = read_thermal_temps(thermal_root);
    let builtin_curves = builtin_curves_map();

    let dt_secs = match state.last_tick_secs {
        Some(prev) if now_secs >= prev => (now_secs - prev).min(5.0),
        Some(_) => 0.0,
        None => 1.0,
    };
    state.last_tick_secs = Some(now_secs);

    let emergency = soc_temp_c.is_some_and(|t| t >= EMERGENCY_TEMP_C);
    let eval_temp_c = match soc_temp_c {
        Some(raw) => {
            let next = if emergency {
                raw
            } else if let Some(prev) = state.smoothed_temp_c {
                let alpha = if dt_secs <= 0.0 {
                    0.0
                } else {
                    1.0 - (1.0 - TEMP_EMA_ALPHA_PER_SEC).powf(dt_secs as f32)
                };
                prev + alpha * (raw - prev)
            } else {
                raw
            };
            state.smoothed_temp_c = Some(next);
            Some(next)
        }
        None => state.smoothed_temp_c,
    };

    let Some(dir) = discover_fan_hwmon(hwmon_root) else {
        let (target_duty_pct, target) = user.evaluate_fan_for_with_hint(
            active_platform,
            platform_default_perf,
            eval_temp_c,
            state.fan_running,
        );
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

    let (_, initial_pwm, _, _) = read_hwmon_metrics(&dir);
    if state.last_written_pwm.is_none() {
        if let Some(hw_pwm) = initial_pwm {
            state.last_written_pwm = Some(hw_pwm);
            if hw_pwm > 0 {
                state.fan_running = true;
                state.last_start_secs.get_or_insert(now_secs);
            }
        }
    }

    let mut error = ensure_kernel_smart_disabled(&dir);

    let (target_duty_pct, target) = user.evaluate_fan_for_with_hint(
        active_platform,
        platform_default_perf,
        eval_temp_c,
        state.fan_running,
    );
    let target_pwm = pct_to_pwm(target_duty_pct);
    let current_pwm = state.last_written_pwm.unwrap_or(0);
    let min_spin_pwm = pct_to_pwm(MIN_FAN_SPIN_DUTY_PCT);
    let immediate_off = target_pwm == 0 && target.selector == "off";

    let next_pwm = if immediate_off {
        0
    } else if emergency && target_pwm > current_pwm {
        target_pwm
    } else if target_pwm == current_pwm {
        current_pwm
    } else if current_pwm == 0 && target_pwm > 0 {
        let stop_dwell_ok = emergency
            || clean.mode == FanMode::CustomFixed
            || state
                .last_stop_secs
                .map_or(true, |t| (now_secs - t) >= MIN_STOP_DWELL_SECS);
        if stop_dwell_ok {
            min_spin_pwm.min(target_pwm)
        } else {
            0
        }
    } else if current_pwm > 0 && target_pwm == 0 {
        let spin_dwell_ok = state
            .last_start_secs
            .map_or(true, |t| (now_secs - t) >= MIN_SPIN_DWELL_SECS);
        if current_pwm > min_spin_pwm {
            let max_down = slew_step(MAX_PWM_STEP_DOWN_PER_SEC, dt_secs);
            current_pwm.saturating_sub(max_down).max(min_spin_pwm)
        } else if spin_dwell_ok {
            0
        } else {
            min_spin_pwm
        }
    } else if current_pwm < min_spin_pwm {
        min_spin_pwm.min(target_pwm)
    } else if target_pwm > current_pwm {
        let max_up = slew_step(MAX_PWM_STEP_UP_PER_SEC, dt_secs);
        current_pwm.saturating_add(max_up).min(target_pwm)
    } else {
        let max_down = slew_step(MAX_PWM_STEP_DOWN_PER_SEC, dt_secs);
        current_pwm
            .saturating_sub(max_down)
            .max(target_pwm)
            .max(min_spin_pwm)
    };

    if current_pwm == 0 && next_pwm > 0 {
        state.last_start_secs = Some(now_secs);
    } else if current_pwm > 0 && next_pwm == 0 {
        state.last_stop_secs = Some(now_secs);
    }
    state.fan_running = next_pwm > 0;

    let should_write = state.last_written_pwm != Some(next_pwm) || initial_pwm != Some(next_pwm);
    if should_write {
        let pwm_path = dir.join("pwm1");
        if let Err(e) = fs::write(&pwm_path, next_pwm.to_string()) {
            if error.is_none() {
                error = Some(format!("write {} failed: {e}", pwm_path.display()));
            }
        } else {
            state.last_written_pwm = Some(next_pwm);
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

/// Evaluate and immediately apply `user` fan preferences (including `FollowPerf`, per-platform
/// overrides, Mod/custom-platform `perf_profile` hints, PWM deadband clamping, kernel `smart = 0`,
/// and stop/start hysteresis) to the discovered `pwm-fan` `pwm1` sysfs node.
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

    let mut error = ensure_kernel_smart_disabled(&dir);

    let should_write = match &last_written_pwm {
        Some(prev) => **prev != Some(target_pwm),
        None => true,
    };

    if should_write {
        let pwm_path = dir.join("pwm1");
        if let Err(e) = fs::write(&pwm_path, target_pwm.to_string()) {
            if error.is_none() {
                error = Some(format!("write {} failed: {e}", pwm_path.display()));
            }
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

/// Apply `user` fan preferences against the live hardware through the shared smooth controller
/// state so platform switches and Web API saves never race with the background controller or
/// reset hysteresis/dwell state.
pub fn apply_fan_for_user_with_hint(
    user: &UserPrefs,
    active_platform: Option<&str>,
    platform_default_perf: Option<PerfProfile>,
) -> FanSnapshot {
    let hwmon_root = default_hwmon_dir();
    let thermal_root = default_thermal_dir();
    let mut state = shared_fan_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    apply_fan_smooth_in(
        user,
        active_platform,
        platform_default_perf,
        &hwmon_root,
        &thermal_root,
        &mut state,
        monotonic_secs(),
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
    let user = UserPrefs {
        fan: prefs.clone(),
        ..UserPrefs::default()
    };
    apply_fan_for_user(&user, None)
}

pub type PlatformPerfHintLookup = Arc<dyn Fn(&str) -> Option<PerfProfile> + Send + Sync>;

/// Spawn a lightweight background thread that updates `pwm1` every 1 second using the shared
/// smooth controller (EMA temperature filtering, asymmetric PWM slew-rate limiting, deadband-safe
/// transitions, minimum dwell timers, and kernel `smart = 0` takeover).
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
            while !stop.load(Ordering::Acquire) {
                let user = UserPrefs::load(&prefs_path);
                let plat = active_platform.lock().ok().and_then(|g| g.clone());
                let hint = plat
                    .as_deref()
                    .and_then(|pid| hint_lookup.as_ref().and_then(|f| f(pid)));
                {
                    let mut state = shared_fan_state()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let _ = apply_fan_smooth_in(
                        &user,
                        plat.as_deref(),
                        hint,
                        &hwmon_root,
                        &thermal_root,
                        &mut state,
                        monotonic_secs(),
                    );
                }
                for _ in 0..5 {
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
        fs::write(hwmon.join("hwmon5/smart"), "1\n").unwrap();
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

        // Default Auto at 65°C -> 65% -> pwm1 = 166, and kernel smart node is disabled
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
        assert_eq!(
            fs::read_to_string(hwmon.join("hwmon5/smart"))
                .unwrap()
                .trim(),
            "0"
        );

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

        // Menu always stays cool at PowerSave even when global perf_profile is Max;
        // in-game resolves to Max -> Turbo (65°C -> 100%).
        user.perf_profile = PerfProfile::Max;
        let snap_menu_max = apply_fan_for_user_in(&user, None, &hwmon, &thermal, None);
        assert_eq!(snap_menu_max.effective_perf_profile, PerfProfile::PowerSave);
        let snap_max = apply_fan_for_user_in(&user, Some("ps1"), &hwmon, &thermal, None);
        assert_eq!(snap_max.effective_perf_profile, PerfProfile::Max);
        assert_eq!(snap_max.effective_selector, "turbo");
        assert_eq!(snap_max.target_duty_pct, 100);

        // Mod-added platform hint under Auto -> FollowPerf resolves to Turbo for "psv"
        user.perf_profile = PerfProfile::Auto;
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
        user.fan.mode = FanMode::Balanced; // 50°C -> 0%, 58°C -> 35%, default hyst = 4°C
        let mut last_pwm = None;
        let mut fan_running = false;

        // 1. 48°C while stopped -> stays 0%
        fs::write(thermal.join("thermal_zone0/temp"), "48000\n").unwrap();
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

        // 2. Rise to 55°C -> spins up (> 0%), fan_running becomes true
        fs::write(thermal.join("thermal_zone0/temp"), "55000\n").unwrap();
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

        // 3. Drop to 48°C (>= 50 - 4 = 46°C) -> stays at MIN_FAN_SPIN_DUTY_PCT (16%)
        fs::write(thermal.join("thermal_zone0/temp"), "48000\n").unwrap();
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

        // 4. Drop to 45°C (< 46°C) -> stops cleanly
        fs::write(thermal.join("thermal_zone0/temp"), "45000\n").unwrap();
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

    #[test]
    fn smooth_controller_disables_smart_and_absorbs_short_thermal_spike() {
        let (root, hwmon, thermal) = setup_mock_sysfs("smooth_spike");
        let mut user = UserPrefs::default();
        user.fan.mode = FanMode::Balanced;
        let mut state = FanControllerState::default();

        // Idle at 46°C -> stopped, and kernel smart node is disabled to "0"
        fs::write(thermal.join("thermal_zone0/temp"), "46000\n").unwrap();
        let s0 = apply_fan_smooth_in(&user, None, None, &hwmon, &thermal, &mut state, 0.0);
        assert_eq!(s0.pwm_raw, Some(0));
        assert_eq!(
            fs::read_to_string(hwmon.join("hwmon5/smart"))
                .unwrap()
                .trim(),
            "0"
        );

        // 1-second transient CPU burst to 68°C -> EMA softens to ~51.5°C, PWM starts gently at
        // MIN_SPIN_PWM (41) instead of slamming to high RPM (~180+)
        fs::write(thermal.join("thermal_zone0/temp"), "68000\n").unwrap();
        let s1 = apply_fan_smooth_in(&user, None, None, &hwmon, &thermal, &mut state, 1.0);
        let min_spin_pwm = pct_to_pwm(MIN_FAN_SPIN_DUTY_PCT);
        assert_eq!(s1.pwm_raw, Some(min_spin_pwm));

        // Return to 46°C -> PWM stays gently at MIN_SPIN_PWM (never surges upward)
        fs::write(thermal.join("thermal_zone0/temp"), "46000\n").unwrap();
        let s2 = apply_fan_smooth_in(&user, None, None, &hwmon, &thermal, &mut state, 2.0);
        assert_eq!(s2.pwm_raw, Some(min_spin_pwm));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn smooth_controller_ramps_pwm_cleanly_without_entering_deadband() {
        let (root, hwmon, thermal) = setup_mock_sysfs("smooth_ramp");
        let user = UserPrefs::default(); // Auto: 65°C -> 65% (pwm 166)
        let mut state = FanControllerState::default();
        let min_spin_pwm = pct_to_pwm(MIN_FAN_SPIN_DUTY_PCT);
        let target_pwm = pct_to_pwm(65);

        // Tick 0 at 65°C from 0 -> jumps cleanly to min_spin_pwm (41), skipping 1..40 deadband
        let mut prev_pwm = 0u8;
        let s0 = apply_fan_smooth_in(&user, None, None, &hwmon, &thermal, &mut state, 0.0);
        let p0 = s0.pwm_raw.unwrap();
        assert_eq!(p0, min_spin_pwm);
        prev_pwm = p0;

        // Subsequent 1s ticks ramp smoothly by <= MAX_PWM_STEP_UP_PER_SEC until target_pwm
        let mut t = 1.0;
        while prev_pwm < target_pwm && t <= 30.0 {
            let s = apply_fan_smooth_in(&user, None, None, &hwmon, &thermal, &mut state, t);
            let p = s.pwm_raw.unwrap();
            assert!(p >= min_spin_pwm, "never enter deadband while spinning");
            assert!(
                p.saturating_sub(prev_pwm) <= MAX_PWM_STEP_UP_PER_SEC as u8,
                "upward step too steep: {prev_pwm} -> {p}"
            );
            prev_pwm = p;
            t += 1.0;
        }
        assert_eq!(prev_pwm, target_pwm);

        // Cool to 35°C -> ramps down gently to min_spin_pwm then drops cleanly to 0 (skipping 1..40)
        fs::write(thermal.join("thermal_zone0/temp"), "35000\n").unwrap();
        let mut stopped = false;
        for step in 0..60 {
            let s = apply_fan_smooth_in(
                &user,
                None,
                None,
                &hwmon,
                &thermal,
                &mut state,
                t + step as f64,
            );
            let p = s.pwm_raw.unwrap();
            assert!(
                p == 0 || p >= min_spin_pwm,
                "must never write deadband pwm 1..40, got {p}"
            );
            if p > 0 {
                assert!(
                    prev_pwm.saturating_sub(p) <= MAX_PWM_STEP_DOWN_PER_SEC as u8,
                    "downward step too steep: {prev_pwm} -> {p}"
                );
            } else {
                assert_eq!(prev_pwm, min_spin_pwm, "should drop to 0 from min_spin_pwm");
                stopped = true;
                break;
            }
            prev_pwm = p;
        }
        assert!(stopped, "fan should eventually stop cleanly when cooled");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn smooth_controller_preserves_state_across_platform_switch_and_respects_emergency_and_off() {
        let (root, hwmon, thermal) = setup_mock_sysfs("smooth_state");
        let mut user = UserPrefs::default();
        user.fan.mode = FanMode::Balanced;
        let mut state = FanControllerState::default();
        let min_spin_pwm = pct_to_pwm(MIN_FAN_SPIN_DUTY_PCT);

        // Start spinning at 58°C
        fs::write(thermal.join("thermal_zone0/temp"), "58000\n").unwrap();
        let s0 = apply_fan_smooth_in(&user, Some("gba"), None, &hwmon, &thermal, &mut state, 0.0);
        assert_eq!(s0.pwm_raw, Some(min_spin_pwm));
        assert!(state.fan_running);

        // Drop to 48°C (inside 50-4=46°C hysteresis band) and simulate returning to menu 0.1s later
        fs::write(thermal.join("thermal_zone0/temp"), "48000\n").unwrap();
        let s1 = apply_fan_smooth_in(&user, None, None, &hwmon, &thermal, &mut state, 0.1);
        assert_eq!(s1.pwm_raw, Some(min_spin_pwm));
        assert!(state.fan_running, "platform switch must not reset hysteresis");

        // Emergency 82°C -> bypasses EMA & slew limit immediately for thermal safety
        fs::write(thermal.join("thermal_zone0/temp"), "82000\n").unwrap();
        let s_emg = apply_fan_smooth_in(&user, None, None, &hwmon, &thermal, &mut state, 1.0);
        assert_eq!(s_emg.pwm_raw, Some(255));

        // Explicit FanMode::Off -> stops immediately without waiting for ramp/dwell
        user.fan.mode = FanMode::Off;
        let s_off = apply_fan_smooth_in(&user, None, None, &hwmon, &thermal, &mut state, 1.1);
        assert_eq!(s_off.pwm_raw, Some(0));
        assert!(!state.fan_running);

        let _ = fs::remove_dir_all(&root);
    }
}
