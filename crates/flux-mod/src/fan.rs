//! PWM fan control modes, multi-preset custom profiles, performance-profile matching,
//! per-platform overrides, deadband clamping, and stop-spin hysteresis targeting
//! Pocket AIS `pwm-fan` (`hwmon` `pwm1`, 0..=255).

use crate::PerfProfile;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

pub const MAX_CUSTOM_FAN_PRESETS: usize = 16;

/// Empirical Pocket AIS `pwm-fan` minimum stable duty cycle (%).
/// Measured on RK3562 hardware: `pwm1 <= 20` is 0 RPM (deadband), `pwm1 = 30` triggers kickstart
/// transient, and `pwm1 = 40` (~15.7%) is the lowest stable controllable speed (~1539 RPM).
/// Any non-zero target duty `1..=15%` is clamped up to `16%` (`pwm1 = 41`).
pub const MIN_FAN_SPIN_DUTY_PCT: u8 = 16;

/// Default stop-spin thermal hysteresis band (°C).
/// Measured `soc-thermal` quantization step is ~0.56–0.63°C and every `0 -> non-zero` transition
/// triggers a hardware kickstart pulse; a 4°C hysteresis band prevents acoustic hunting.
pub const DEFAULT_FAN_HYSTERESIS_C: u8 = 4;

/// Maximum configurable hysteresis band (°C).
pub const MAX_FAN_HYSTERESIS_C: u8 = 10;

/// Clamp a target duty percentage to respect the Pocket AIS PWM fan deadband:
/// `0` stays off (`0%`), while any non-zero duty is raised to at least `MIN_FAN_SPIN_DUTY_PCT`.
pub fn clamp_spin_duty(duty_pct: u8) -> u8 {
    if duty_pct == 0 {
        0
    } else {
        duty_pct.clamp(MIN_FAN_SPIN_DUTY_PCT, 100)
    }
}

/// PWM fan control mode targeting Pocket AIS `pwm-fan` (`hwmon` `pwm1`, 0..=255).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FanMode {
    /// Automatic thermal curve (balanced default).
    #[default]
    Auto,
    /// Automatically match the active RK3562 `PerfProfile` via `FanPrefs::perf_map`.
    FollowPerf,
    /// Quiet thermal curve (delays spin-up and limits noise at moderate temps).
    Quiet,
    /// Balanced thermal curve.
    Balanced,
    /// Aggressive cooling curve for sustained 3D workloads.
    Performance,
    /// Maximum cooling curve paired with RK3562 `Max` (2.0 GHz / 900 MHz locked) workloads.
    Turbo,
    /// Fan forced off (`pwm1 = 0`, letting the kernel gate `fan-vcc`).
    Off,
    /// Constant user-specified duty percentage (`fixed_pct`, `0..=100`).
    CustomFixed,
    /// User-defined piecewise-linear temperature -> duty curve (`curve`).
    CustomCurve,
}

impl FanMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::FollowPerf => "follow_perf",
            Self::Quiet => "quiet",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
            Self::Turbo => "turbo",
            Self::Off => "off",
            Self::CustomFixed => "custom_fixed",
            Self::CustomCurve => "custom_curve",
        }
    }

    pub fn from_str_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "follow_perf" => Some(Self::FollowPerf),
            "quiet" => Some(Self::Quiet),
            "balanced" => Some(Self::Balanced),
            "performance" => Some(Self::Performance),
            "turbo" => Some(Self::Turbo),
            "off" => Some(Self::Off),
            "custom_fixed" => Some(Self::CustomFixed),
            "custom_curve" => Some(Self::CustomCurve),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动温控",
            Self::FollowPerf => "跟随性能模式",
            Self::Quiet => "静音模式",
            Self::Balanced => "均衡模式",
            Self::Performance => "强冷模式",
            Self::Turbo => "疾风模式",
            Self::Off => "关闭风扇",
            Self::CustomFixed => "固定转速",
            Self::CustomCurve => "自定义曲线",
        }
    }
}

/// Single control point on a PWM fan temperature curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanCurvePoint {
    /// SoC temperature threshold in °C (`30..=95`).
    pub temp_c: u8,
    /// Target PWM duty cycle percentage (`0..=100`).
    pub duty_pct: u8,
}

/// Behavior of a saved named custom fan preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FanCustomKind {
    Fixed,
    #[default]
    Curve,
}

fn default_fan_fixed_pct() -> u8 {
    50
}

fn default_fan_hysteresis_c() -> u8 {
    DEFAULT_FAN_HYSTERESIS_C
}

pub fn default_fan_curve() -> Vec<FanCurvePoint> {
    vec![
        FanCurvePoint {
            temp_c: 50,
            duty_pct: 0,
        },
        FanCurvePoint {
            temp_c: 58,
            duty_pct: 35,
        },
        FanCurvePoint {
            temp_c: 65,
            duty_pct: 65,
        },
        FanCurvePoint {
            temp_c: 75,
            duty_pct: 100,
        },
    ]
}

const FAN_CURVE_QUIET: [FanCurvePoint; 4] = [
    FanCurvePoint {
        temp_c: 50,
        duty_pct: 0,
    },
    FanCurvePoint {
        temp_c: 60,
        duty_pct: 25,
    },
    FanCurvePoint {
        temp_c: 70,
        duty_pct: 55,
    },
    FanCurvePoint {
        temp_c: 80,
        duty_pct: 100,
    },
];

const FAN_CURVE_BALANCED: [FanCurvePoint; 4] = [
    FanCurvePoint {
        temp_c: 50,
        duty_pct: 0,
    },
    FanCurvePoint {
        temp_c: 58,
        duty_pct: 35,
    },
    FanCurvePoint {
        temp_c: 65,
        duty_pct: 65,
    },
    FanCurvePoint {
        temp_c: 75,
        duty_pct: 100,
    },
];

const FAN_CURVE_PERFORMANCE: [FanCurvePoint; 4] = [
    FanCurvePoint {
        temp_c: 40,
        duty_pct: 25,
    },
    FanCurvePoint {
        temp_c: 50,
        duty_pct: 55,
    },
    FanCurvePoint {
        temp_c: 60,
        duty_pct: 80,
    },
    FanCurvePoint {
        temp_c: 70,
        duty_pct: 100,
    },
];

const FAN_CURVE_TURBO: [FanCurvePoint; 4] = [
    FanCurvePoint {
        temp_c: 35,
        duty_pct: 45,
    },
    FanCurvePoint {
        temp_c: 45,
        duty_pct: 70,
    },
    FanCurvePoint {
        temp_c: 55,
        duty_pct: 90,
    },
    FanCurvePoint {
        temp_c: 65,
        duty_pct: 100,
    },
];

/// A user-saved named custom fan preset (fixed duty or 4-point thermal curve).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FanCustomPreset {
    pub id: String,
    pub name: String,
    pub kind: FanCustomKind,
    #[serde(default = "default_fan_fixed_pct")]
    pub fixed_pct: u8,
    #[serde(default = "default_fan_curve")]
    pub curve: Vec<FanCurvePoint>,
}

impl Default for FanCustomPreset {
    fn default() -> Self {
        Self {
            id: "custom-1".to_string(),
            name: "自定义方案".to_string(),
            kind: FanCustomKind::Curve,
            fixed_pct: default_fan_fixed_pct(),
            curve: default_fan_curve(),
        }
    }
}

impl FanCustomPreset {
    pub fn clamped(&self) -> Self {
        let id = sanitize_preset_id(&self.id);
        let name = self.name.trim().to_string();
        Self {
            id: if id.is_empty() {
                "custom-1".to_string()
            } else {
                id
            },
            name: if name.is_empty() {
                "自定义方案".to_string()
            } else {
                name
            },
            kind: self.kind,
            fixed_pct: self.fixed_pct.min(100),
            curve: clamp_fan_curve(&self.curve),
        }
    }

    pub fn evaluate_duty_pct(&self, soc_temp_c: Option<f32>) -> u8 {
        self.evaluate_duty_pct_with_hysteresis(soc_temp_c, false, 0)
    }

    pub fn evaluate_duty_pct_with_hysteresis(
        &self,
        soc_temp_c: Option<f32>,
        was_running: bool,
        hysteresis_c: u8,
    ) -> u8 {
        match self.kind {
            FanCustomKind::Fixed => clamp_spin_duty(self.fixed_pct.min(100)),
            FanCustomKind::Curve => {
                let temp = soc_temp_c.unwrap_or(50.0);
                evaluate_curve_with_hysteresis(
                    &clamp_fan_curve(&self.curve),
                    temp,
                    was_running,
                    hysteresis_c,
                )
            }
        }
    }
}

fn default_perf_fan_power_save() -> String {
    "quiet".to_string()
}

fn default_perf_fan_balanced() -> String {
    "balanced".to_string()
}

fn default_perf_fan_performance() -> String {
    "performance".to_string()
}

fn default_perf_fan_max() -> String {
    "turbo".to_string()
}

fn default_perf_fan_overclock() -> String {
    "turbo".to_string()
}

/// Mapping from RK3562 `PerfProfile` to fan selector (`"quiet"`, `"balanced"`, `"performance"`,
/// `"turbo"`, `"off"`, `"auto"`, `"custom_fixed"`, `"custom_curve"`, or `"preset:<id>"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FanPerfMap {
    #[serde(default = "default_perf_fan_power_save")]
    pub power_save: String,
    #[serde(default = "default_perf_fan_balanced")]
    pub balanced: String,
    #[serde(default = "default_perf_fan_performance")]
    pub performance: String,
    #[serde(default = "default_perf_fan_max")]
    pub max: String,
    #[serde(default = "default_perf_fan_overclock")]
    pub overclock: String,
}

impl Default for FanPerfMap {
    fn default() -> Self {
        Self {
            power_save: default_perf_fan_power_save(),
            balanced: default_perf_fan_balanced(),
            performance: default_perf_fan_performance(),
            max: default_perf_fan_max(),
            overclock: default_perf_fan_overclock(),
        }
    }
}

impl FanPerfMap {
    pub fn target_for(&self, perf: PerfProfile) -> &str {
        match perf {
            PerfProfile::Auto | PerfProfile::Balanced => &self.balanced,
            PerfProfile::PowerSave => &self.power_save,
            PerfProfile::Performance => &self.performance,
            PerfProfile::Max => &self.max,
            PerfProfile::Overclock => &self.overclock,
        }
    }

    fn clamped(&self, valid_preset_ids: &HashSet<String>) -> Self {
        Self {
            power_save: sanitize_selector(&self.power_save, valid_preset_ids, false)
                .unwrap_or_else(default_perf_fan_power_save),
            balanced: sanitize_selector(&self.balanced, valid_preset_ids, false)
                .unwrap_or_else(default_perf_fan_balanced),
            performance: sanitize_selector(&self.performance, valid_preset_ids, false)
                .unwrap_or_else(default_perf_fan_performance),
            max: sanitize_selector(&self.max, valid_preset_ids, false)
                .unwrap_or_else(default_perf_fan_max),
            overclock: sanitize_selector(&self.overclock, valid_preset_ids, false)
                .unwrap_or_else(default_perf_fan_overclock),
        }
    }
}

/// Concrete fan strategy resolved for the current runtime context (active game platform + perf profile).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedFanTarget {
    pub selector: String,
    pub label: String,
    /// `"platform_override"`, `"follow_perf"`, `"custom_preset"`, or `"global"`.
    pub source: String,
    pub effective_perf: PerfProfile,
    pub active_platform: Option<String>,
}

/// Persistent PWM fan preferences configurable from the Web management UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FanPrefs {
    pub mode: FanMode,
    /// Optional active saved custom preset ID (`custom_presets`). When present and valid,
    /// takes precedence over `mode` for global operation.
    #[serde(default)]
    pub active_preset_id: Option<String>,
    #[serde(default = "default_fan_fixed_pct")]
    pub fixed_pct: u8,
    #[serde(default = "default_fan_curve")]
    pub curve: Vec<FanCurvePoint>,
    /// Stop-spin hysteresis band in °C (`0..=10`, default `4`) to prevent acoustic kickstart hunting.
    #[serde(default = "default_fan_hysteresis_c")]
    pub hysteresis_c: u8,
    /// User-saved named custom presets (up to `MAX_CUSTOM_FAN_PRESETS`).
    #[serde(default)]
    pub custom_presets: Vec<FanCustomPreset>,
    /// Mapping used when `mode == FanMode::FollowPerf` or a platform selects `"follow_perf"`.
    #[serde(default)]
    pub perf_map: FanPerfMap,
    /// Per-platform fan overrides keyed by lowercase `platform_id` (e.g. `"psp" -> "performance"`,
    /// `"dc" -> "preset:dc-cool"`, `"gba" -> "follow_perf"`).
    #[serde(default)]
    pub platform_modes: BTreeMap<String, String>,
}

impl Default for FanPrefs {
    fn default() -> Self {
        Self {
            mode: FanMode::Auto,
            active_preset_id: None,
            fixed_pct: default_fan_fixed_pct(),
            curve: default_fan_curve(),
            hysteresis_c: DEFAULT_FAN_HYSTERESIS_C,
            custom_presets: Vec::new(),
            perf_map: FanPerfMap::default(),
            platform_modes: BTreeMap::new(),
        }
    }
}

impl FanPrefs {
    pub fn preset_curve(mode: FanMode) -> &'static [FanCurvePoint] {
        match mode {
            FanMode::Quiet => &FAN_CURVE_QUIET,
            FanMode::Performance => &FAN_CURVE_PERFORMANCE,
            FanMode::Turbo => &FAN_CURVE_TURBO,
            FanMode::Auto
            | FanMode::FollowPerf
            | FanMode::Balanced
            | FanMode::Off
            | FanMode::CustomFixed
            | FanMode::CustomCurve => &FAN_CURVE_BALANCED,
        }
    }

    /// Sanitize all fan fields (clamped curve points, hysteresis, unique preset IDs, valid selectors).
    pub fn clamped(&self) -> Self {
        let mut presets = Vec::with_capacity(self.custom_presets.len().min(MAX_CUSTOM_FAN_PRESETS));
        let mut seen_ids = HashSet::new();
        for raw in self.custom_presets.iter().take(MAX_CUSTOM_FAN_PRESETS) {
            let mut p = raw.clamped();
            if !seen_ids.insert(p.id.clone()) {
                p.id = unique_preset_id(&p.id, &seen_ids);
                seen_ids.insert(p.id.clone());
            }
            presets.push(p);
        }

        let active_preset_id = self
            .active_preset_id
            .as_deref()
            .map(sanitize_preset_id)
            .filter(|id| !id.is_empty() && seen_ids.contains(id));

        let perf_map = self.perf_map.clamped(&seen_ids);

        let mut platform_modes = BTreeMap::new();
        for (raw_pid, raw_sel) in &self.platform_modes {
            let pid = raw_pid.trim().to_ascii_lowercase();
            if pid.is_empty() {
                continue;
            }
            if let Some(sel) = sanitize_selector(raw_sel, &seen_ids, true) {
                platform_modes.insert(pid, sel);
            }
        }

        Self {
            mode: self.mode,
            active_preset_id,
            fixed_pct: self.fixed_pct.min(100),
            curve: clamp_fan_curve(&self.curve),
            hysteresis_c: self.hysteresis_c.min(MAX_FAN_HYSTERESIS_C),
            custom_presets: presets,
            perf_map,
            platform_modes,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Return the active global fan selector string (either `"preset:<id>"` or `mode.as_str()`).
    pub fn global_selector(&self) -> String {
        if let Some(ref pid) = self.active_preset_id {
            if self.custom_presets.iter().any(|p| p.id == *pid) {
                return format!("preset:{pid}");
            }
        }
        self.mode.as_str().to_string()
    }

    /// Create or update a named custom preset, optionally activating it globally.
    pub fn upsert_custom_preset(
        &mut self,
        id: Option<String>,
        name: String,
        kind: FanCustomKind,
        fixed_pct: u8,
        curve: Vec<FanCurvePoint>,
        activate: bool,
    ) -> Result<FanCustomPreset, String> {
        let trimmed_name = name.trim().to_string();
        if trimmed_name.is_empty() {
            return Err("自定义模式名称不能为空".to_string());
        }
        let clean_curve = clamp_fan_curve(&curve);
        let clean_fixed = fixed_pct.min(100);

        let requested_id = id
            .as_deref()
            .map(sanitize_preset_id)
            .filter(|s| !s.is_empty());

        let saved = if let Some(ref target_id) = requested_id {
            if let Some(existing) = self.custom_presets.iter_mut().find(|p| p.id == *target_id) {
                existing.name = trimmed_name;
                existing.kind = kind;
                existing.fixed_pct = clean_fixed;
                existing.curve = clean_curve;
                existing.clone()
            } else {
                if self.custom_presets.len() >= MAX_CUSTOM_FAN_PRESETS {
                    return Err(format!("最多保存 {MAX_CUSTOM_FAN_PRESETS} 套自定义风扇模式"));
                }
                let preset = FanCustomPreset {
                    id: target_id.clone(),
                    name: trimmed_name,
                    kind,
                    fixed_pct: clean_fixed,
                    curve: clean_curve,
                };
                self.custom_presets.push(preset.clone());
                preset
            }
        } else {
            if self.custom_presets.len() >= MAX_CUSTOM_FAN_PRESETS {
                return Err(format!("最多保存 {MAX_CUSTOM_FAN_PRESETS} 套自定义风扇模式"));
            }
            let existing_ids: HashSet<String> =
                self.custom_presets.iter().map(|p| p.id.clone()).collect();
            let base = slug_from_name(&trimmed_name);
            let new_id = unique_preset_id(&base, &existing_ids);
            let preset = FanCustomPreset {
                id: new_id,
                name: trimmed_name,
                kind,
                fixed_pct: clean_fixed,
                curve: clean_curve,
            };
            self.custom_presets.push(preset.clone());
            preset
        };

        if activate {
            self.active_preset_id = Some(saved.id.clone());
        }
        *self = self.clamped();
        Ok(saved)
    }

    /// Delete a saved custom preset by ID and clean up any dangling references.
    pub fn delete_custom_preset(&mut self, id: &str) -> bool {
        let needle = sanitize_preset_id(id);
        let before = self.custom_presets.len();
        self.custom_presets.retain(|p| p.id != needle);
        let removed = self.custom_presets.len() != before;
        if removed {
            let selector = format!("preset:{needle}");
            if self.active_preset_id.as_deref() == Some(needle.as_str()) {
                self.active_preset_id = None;
            }
            self.platform_modes.retain(|_, v| v != &selector);
            *self = self.clamped();
        }
        removed
    }

    /// Resolve the active fan target for a given optional in-game `active_platform`
    /// and effective RK3562 `PerfProfile`.
    pub fn resolve_target(
        &self,
        active_platform: Option<&str>,
        effective_perf: PerfProfile,
    ) -> ResolvedFanTarget {
        let clean = self.clamped();
        let norm_plat = active_platform
            .map(|p| p.trim().to_ascii_lowercase())
            .filter(|p| !p.is_empty());

        let (initial_sel, base_source) = if let Some(ref pid) = norm_plat {
            if let Some(ov) = clean.platform_modes.get(pid) {
                (ov.clone(), "platform_override")
            } else {
                let g = clean.global_selector();
                let src = if g.starts_with("preset:") {
                    "custom_preset"
                } else {
                    "global"
                };
                (g, src)
            }
        } else {
            let g = clean.global_selector();
            let src = if g.starts_with("preset:") {
                "custom_preset"
            } else {
                "global"
            };
            (g, src)
        };

        let (final_sel, final_source) = if initial_sel == "follow_perf" {
            let mapped = clean.perf_map.target_for(effective_perf).to_string();
            let src = if base_source == "platform_override" {
                "platform_override"
            } else {
                "follow_perf"
            };
            (mapped, src)
        } else {
            (initial_sel, base_source)
        };

        let label = clean.selector_label(&final_sel);
        ResolvedFanTarget {
            selector: final_sel,
            label,
            source: final_source.to_string(),
            effective_perf,
            active_platform: norm_plat,
        }
    }

    pub fn selector_label(&self, selector: &str) -> String {
        if let Some(pid) = selector.strip_prefix("preset:") {
            if let Some(p) = self.custom_presets.iter().find(|p| p.id == pid) {
                return match p.kind {
                    FanCustomKind::Fixed => format!("{} (固定 {}%)", p.name, p.fixed_pct),
                    FanCustomKind::Curve => format!("{} (自定义曲线)", p.name),
                };
            }
        }
        FanMode::from_str_id(selector)
            .map(FanMode::label)
            .unwrap_or("自动温控")
            .to_string()
    }

    pub fn evaluate_selector_duty_pct_with_hysteresis(
        &self,
        selector: &str,
        soc_temp_c: Option<f32>,
        was_running: bool,
    ) -> u8 {
        let clean = self.clamped();
        if let Some(pid) = selector.strip_prefix("preset:") {
            if let Some(p) = clean.custom_presets.iter().find(|p| p.id == pid) {
                return p.evaluate_duty_pct_with_hysteresis(
                    soc_temp_c,
                    was_running,
                    clean.hysteresis_c,
                );
            }
        }
        match FanMode::from_str_id(selector).unwrap_or(FanMode::Auto) {
            FanMode::Off => 0,
            FanMode::CustomFixed => clamp_spin_duty(clean.fixed_pct),
            FanMode::CustomCurve => {
                let temp = soc_temp_c.unwrap_or(50.0);
                evaluate_curve_with_hysteresis(&clean.curve, temp, was_running, clean.hysteresis_c)
            }
            mode @ (FanMode::Auto
            | FanMode::FollowPerf
            | FanMode::Quiet
            | FanMode::Balanced
            | FanMode::Performance
            | FanMode::Turbo) => {
                let temp = soc_temp_c.unwrap_or(50.0);
                evaluate_curve_with_hysteresis(
                    Self::preset_curve(mode),
                    temp,
                    was_running,
                    clean.hysteresis_c,
                )
            }
        }
    }

    pub fn evaluate_selector_duty_pct(&self, selector: &str, soc_temp_c: Option<f32>) -> u8 {
        self.evaluate_selector_duty_pct_with_hysteresis(selector, soc_temp_c, false)
    }

    /// Evaluate target PWM duty cycle (`0..=100`) for global defaults (`Balanced` perf, no active platform).
    pub fn evaluate_duty_pct(&self, soc_temp_c: Option<f32>) -> u8 {
        self.evaluate_duty_pct_for(None, PerfProfile::Balanced, soc_temp_c)
            .0
    }

    /// Evaluate target PWM duty cycle (`0..=100`) with stop-spin hysteresis and deadband clamping.
    pub fn evaluate_duty_pct_for_with_hysteresis(
        &self,
        active_platform: Option<&str>,
        effective_perf: PerfProfile,
        soc_temp_c: Option<f32>,
        was_running: bool,
    ) -> (u8, ResolvedFanTarget) {
        let clean = self.clamped();
        let target = clean.resolve_target(active_platform, effective_perf);
        let duty = clean.evaluate_selector_duty_pct_with_hysteresis(
            &target.selector,
            soc_temp_c,
            was_running,
        );
        (duty, target)
    }

    /// Evaluate target PWM duty cycle (`0..=100`) and return the resolved target metadata.
    pub fn evaluate_duty_pct_for(
        &self,
        active_platform: Option<&str>,
        effective_perf: PerfProfile,
        soc_temp_c: Option<f32>,
    ) -> (u8, ResolvedFanTarget) {
        self.evaluate_duty_pct_for_with_hysteresis(active_platform, effective_perf, soc_temp_c, false)
    }
}

pub fn clamp_fan_curve(curve: &[FanCurvePoint]) -> Vec<FanCurvePoint> {
    let mut pts: Vec<FanCurvePoint> = if curve.is_empty() {
        default_fan_curve()
    } else {
        curve
            .iter()
            .take(8)
            .map(|p| FanCurvePoint {
                temp_c: p.temp_c.clamp(30, 95),
                duty_pct: p.duty_pct.min(100),
            })
            .collect()
    };
    pts.sort_by_key(|p| (p.temp_c, p.duty_pct));
    let mut deduped: Vec<FanCurvePoint> = Vec::with_capacity(pts.len());
    for pt in pts {
        if let Some(last) = deduped.last_mut() {
            if last.temp_c == pt.temp_c {
                last.duty_pct = pt.duty_pct;
                continue;
            }
        }
        deduped.push(pt);
    }
    deduped
}

fn sanitize_preset_id(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
            if out.len() >= 32 {
                break;
            }
        }
    }
    out.trim_matches(|c| c == '-' || c == '_').to_string()
}

fn slug_from_name(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 24 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "custom".to_string()
    } else {
        trimmed
    }
}

fn unique_preset_id(base: &str, existing: &HashSet<String>) -> String {
    let clean = sanitize_preset_id(base);
    let root = if clean.is_empty() {
        "custom".to_string()
    } else {
        clean
    };
    if !existing.contains(&root) {
        return root;
    }
    for n in 2..=99 {
        let candidate = format!("{root}-{n}");
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
    format!("{root}-x")
}

fn sanitize_selector(
    raw: &str,
    valid_preset_ids: &HashSet<String>,
    allow_follow_perf: bool,
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("follow_global") {
        return None;
    }
    if let Some(pid) = trimmed.strip_prefix("preset:") {
        let clean_id = sanitize_preset_id(pid);
        if !clean_id.is_empty() && valid_preset_ids.contains(&clean_id) {
            return Some(format!("preset:{clean_id}"));
        }
        return None;
    }
    let mode = FanMode::from_str_id(trimmed)?;
    if mode == FanMode::FollowPerf && !allow_follow_perf {
        return None;
    }
    Some(mode.as_str().to_string())
}

fn interpolate_fan_curve(points: &[FanCurvePoint], temp_c: f32) -> u8 {
    let Some(first) = points.first() else {
        return 0;
    };
    if temp_c <= first.temp_c as f32 {
        return first.duty_pct.min(100);
    }
    let last = points.last().unwrap();
    if temp_c >= last.temp_c as f32 {
        return last.duty_pct.min(100);
    }
    for win in points.windows(2) {
        let a = win[0];
        let b = win[1];
        if temp_c >= a.temp_c as f32 && temp_c <= b.temp_c as f32 {
            let span = (b.temp_c as f32) - (a.temp_c as f32);
            if span <= f32::EPSILON {
                return b.duty_pct.min(100);
            }
            let ratio = (temp_c - a.temp_c as f32) / span;
            let duty = a.duty_pct as f32 + (b.duty_pct as f32 - a.duty_pct as f32) * ratio;
            return (duty.round() as i32).clamp(0, 100) as u8;
        }
    }
    last.duty_pct.min(100)
}

fn evaluate_curve_with_hysteresis(
    points: &[FanCurvePoint],
    temp_c: f32,
    was_running: bool,
    hysteresis_c: u8,
) -> u8 {
    let raw = interpolate_fan_curve(points, temp_c);
    if raw > 0 {
        return clamp_spin_duty(raw);
    }
    if was_running && hysteresis_c > 0 {
        let shifted = interpolate_fan_curve(points, temp_c + hysteresis_c as f32);
        if shifted > 0 {
            return MIN_FAN_SPIN_DUTY_PCT;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fan_prefs_clamping_and_curve_interpolation() {
        let def = FanPrefs::default();
        assert_eq!(def.mode, FanMode::Auto);
        assert_eq!(def.hysteresis_c, DEFAULT_FAN_HYSTERESIS_C);
        assert_eq!(def.evaluate_duty_pct(Some(40.0)), 0);
        assert_eq!(def.evaluate_duty_pct(Some(45.0)), 0);
        assert_eq!(def.evaluate_duty_pct(Some(50.0)), 0);
        assert_eq!(def.evaluate_duty_pct(Some(54.0)), 18);
        assert_eq!(def.evaluate_duty_pct(Some(58.0)), 35);
        assert_eq!(def.evaluate_duty_pct(Some(65.0)), 65);
        assert_eq!(def.evaluate_duty_pct(Some(75.0)), 100);
        assert_eq!(def.evaluate_duty_pct(Some(90.0)), 100);

        let quiet = FanPrefs {
            mode: FanMode::Quiet,
            ..FanPrefs::default()
        };
        assert_eq!(quiet.evaluate_duty_pct(Some(50.0)), 0);
        assert_eq!(quiet.evaluate_duty_pct(Some(60.0)), 25);
        assert_eq!(quiet.evaluate_duty_pct(Some(80.0)), 100);

        let perf = FanPrefs {
            mode: FanMode::Performance,
            ..FanPrefs::default()
        };
        assert_eq!(perf.evaluate_duty_pct(Some(35.0)), 25);
        assert_eq!(perf.evaluate_duty_pct(Some(60.0)), 80);

        let turbo = FanPrefs {
            mode: FanMode::Turbo,
            ..FanPrefs::default()
        };
        assert_eq!(turbo.evaluate_duty_pct(Some(35.0)), 45);
        assert_eq!(turbo.evaluate_duty_pct(Some(55.0)), 90);
        assert_eq!(turbo.evaluate_duty_pct(Some(65.0)), 100);

        let off = FanPrefs {
            mode: FanMode::Off,
            ..FanPrefs::default()
        };
        assert_eq!(off.evaluate_duty_pct(Some(85.0)), 0);

        let fixed = FanPrefs {
            mode: FanMode::CustomFixed,
            fixed_pct: 140,
            ..FanPrefs::default()
        };
        assert_eq!(fixed.clamped().fixed_pct, 100);
        assert_eq!(fixed.evaluate_duty_pct(Some(30.0)), 100);

        let custom = FanPrefs {
            mode: FanMode::CustomCurve,
            fixed_pct: 50,
            curve: vec![
                FanCurvePoint {
                    temp_c: 120,
                    duty_pct: 150,
                },
                FanCurvePoint {
                    temp_c: 10,
                    duty_pct: 10,
                },
                FanCurvePoint {
                    temp_c: 50,
                    duty_pct: 40,
                },
            ],
            ..FanPrefs::default()
        };
        let clamped = custom.clamped();
        assert_eq!(
            clamped.curve[0],
            FanCurvePoint {
                temp_c: 30,
                duty_pct: 10
            }
        );
        assert_eq!(
            clamped.curve[1],
            FanCurvePoint {
                temp_c: 50,
                duty_pct: 40
            }
        );
        assert_eq!(
            clamped.curve[2],
            FanCurvePoint {
                temp_c: 95,
                duty_pct: 100
            }
        );
        assert_eq!(clamped.evaluate_duty_pct(Some(40.0)), 25);
    }

    #[test]
    fn fan_deadband_clamp_hysteresis_and_max_perf_turbo_mapping() {
        assert_eq!(clamp_spin_duty(0), 0);
        assert_eq!(clamp_spin_duty(1), MIN_FAN_SPIN_DUTY_PCT);
        assert_eq!(clamp_spin_duty(15), MIN_FAN_SPIN_DUTY_PCT);
        assert_eq!(clamp_spin_duty(16), 16);
        assert_eq!(clamp_spin_duty(42), 42);
        assert_eq!(clamp_spin_duty(120), 100);

        // Deadband clamp on low fixed duty (e.g. 10% -> 16%)
        let low_fixed = FanPrefs {
            mode: FanMode::CustomFixed,
            fixed_pct: 10,
            ..FanPrefs::default()
        };
        assert_eq!(low_fixed.evaluate_duty_pct(Some(40.0)), MIN_FAN_SPIN_DUTY_PCT);

        // Stop-spin hysteresis on Balanced curve (50°C->0%, 58°C->35%, default hyst=4°C)
        let bal = FanPrefs {
            mode: FanMode::Balanced,
            hysteresis_c: 4,
            ..FanPrefs::default()
        };
        // Stopped at 48°C -> stays off
        assert_eq!(
            bal.evaluate_duty_pct_for_with_hysteresis(None, PerfProfile::Balanced, Some(48.0), false)
                .0,
            0
        );
        // Running at 48°C (48 + 4 = 52°C > 50°C) -> holds at MIN_FAN_SPIN_DUTY_PCT (16%)
        assert_eq!(
            bal.evaluate_duty_pct_for_with_hysteresis(None, PerfProfile::Balanced, Some(48.0), true)
                .0,
            MIN_FAN_SPIN_DUTY_PCT
        );
        // Running at 46°C (46 + 4 = 50°C -> 0%) -> stops cleanly
        assert_eq!(
            bal.evaluate_duty_pct_for_with_hysteresis(None, PerfProfile::Balanced, Some(46.0), true)
                .0,
            0
        );

        // FollowPerf maps PerfProfile::Max -> turbo by default
        let follow = FanPrefs {
            mode: FanMode::FollowPerf,
            ..FanPrefs::default()
        };
        let (duty, target) = follow.evaluate_duty_pct_for(None, PerfProfile::Max, Some(55.0));
        assert_eq!(target.selector, "turbo");
        assert_eq!(target.label, "疾风模式");
        assert_eq!(duty, 90);
    }

    #[test]
    fn fan_multi_presets_follow_perf_and_platform_overrides() {
        let mut prefs = FanPrefs::default();
        let p1 = prefs
            .upsert_custom_preset(
                None,
                "夜间静音".into(),
                FanCustomKind::Fixed,
                20,
                default_fan_curve(),
                false,
            )
            .unwrap();
        assert_eq!(p1.id, "custom");

        let p2 = prefs
            .upsert_custom_preset(
                Some("psp-cool".into()),
                "PSP 强冷".into(),
                FanCustomKind::Curve,
                50,
                vec![
                    FanCurvePoint {
                        temp_c: 38,
                        duty_pct: 40,
                    },
                    FanCurvePoint {
                        temp_c: 58,
                        duty_pct: 90,
                    },
                    FanCurvePoint {
                        temp_c: 68,
                        duty_pct: 100,
                    },
                ],
                true,
            )
            .unwrap();
        assert_eq!(p2.id, "psp-cool");
        assert_eq!(prefs.active_preset_id.as_deref(), Some("psp-cool"));

        // Active global preset applies in menu
        let (duty, target) = prefs.evaluate_duty_pct_for(None, PerfProfile::Balanced, Some(48.0));
        assert_eq!(duty, 65);
        assert_eq!(target.selector, "preset:psp-cool");
        assert_eq!(target.source, "custom_preset");

        // Switch global to FollowPerf with custom mapping
        prefs.active_preset_id = None;
        prefs.mode = FanMode::FollowPerf;
        prefs.perf_map.power_save = format!("preset:{}", p1.id);
        prefs.perf_map.performance = "preset:psp-cool".into();

        let (d_ps, t_ps) = prefs.evaluate_duty_pct_for(None, PerfProfile::PowerSave, Some(70.0));
        assert_eq!(d_ps, 20);
        assert_eq!(t_ps.source, "follow_perf");

        let (d_perf, t_perf) =
            prefs.evaluate_duty_pct_for(Some("dc"), PerfProfile::Performance, Some(48.0));
        assert_eq!(d_perf, 65);
        assert_eq!(t_perf.selector, "preset:psp-cool");

        // Platform override beats global FollowPerf
        prefs.platform_modes.insert("gba".into(), "off".into());
        let (d_gba, t_gba) =
            prefs.evaluate_duty_pct_for(Some("GBA"), PerfProfile::Performance, Some(75.0));
        assert_eq!(d_gba, 0);
        assert_eq!(t_gba.source, "platform_override");
        assert_eq!(t_gba.selector, "off");

        // Deleting a referenced preset cleans up active_preset_id, perf_map, and platform_modes
        prefs
            .platform_modes
            .insert("psp".into(), "preset:psp-cool".into());
        assert!(prefs.delete_custom_preset("psp-cool"));
        assert!(!prefs.platform_modes.contains_key("psp"));
        assert_eq!(prefs.perf_map.performance, "performance");
    }
}
