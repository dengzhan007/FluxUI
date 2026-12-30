//! Theme `scheme.toml`, free-layout `layout.toml`, and Mod manifest (`mod.toml`) loader.
//!
//! Designed for zero-overhead extensibility:
//! - Default built-in presets (`Editorial Dark` / `Editorial Paper` / `Cover Gallery`) run with zero extra assets.
//! - Mod authors can ship a lightweight folder (`mod.toml` + `scheme.toml` + optional `layout.toml` + font/bg/image PNGs)
//!   to customize palette, surface translucency, typography, full declarative free-layout geometry,
//!   and media styling without bloating the core runtime.

pub mod fan;
pub mod layout;
pub mod lua_sandbox;
pub use fan::{
    DEFAULT_FAN_HYSTERESIS_C, FanCurvePoint, FanCustomKind, FanCustomPreset, FanMode, FanPerfMap,
    FanPrefs, MAX_CUSTOM_FAN_PRESETS, MAX_FAN_HYSTERESIS_C, MIN_FAN_SPIN_DUTY_PCT,
    ResolvedFanTarget, clamp_fan_curve, clamp_spin_duty, default_fan_curve,
};
pub use flux_libretro::{FrameBlend, LcdResponse, VideoFilter};
pub use layout::{
    BgShaderPreset, CategoryHighlightStyle, CoverMode, CursorGlideMode, DialogTheme, EasingCurve,
    ElementEnterAnim, ElementEnterKind, ElementFocusAnim, ElementFocusKind, ElementIdleAnim,
    ElementIdleKind, ElementKind, GradientDir, ImageFit, LaunchTransitionPref, LayoutElement,
    LayoutRect, ListStyle, NineSliceSpec, OsdPosition, OsdTheme, OverlayTheme, PageTransitionKind,
    SelectionStyle, TextAlign, ThemeBackground, ThemeFrames, ThemeLayout, ThemeMotion,
    is_safe_theme_asset_rel,
};
pub use lua_sandbox::{
    ALL_HOOKS, ALL_PERMISSIONS, DEFAULT_LUA_TIMEOUT_MS, DiscoveredScriptMod, ManualActionDef,
    ModPermissionEntry, ModPermissionsStore, SandboxRuntimePaths, ScriptActionManifest,
    ScriptRunResult, discover_script_mods, run_script_hook, trigger_hook_for_enabled_mods,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Discover all available themes across `themes_root` and every directory in `mods_roots`
/// (e.g. both `/opt/fluxui/mods` and `/mnt/sdcard/Mods`), preserving override order.
pub fn discover_themes_in_roots(themes_root: &Path, mods_roots: &[PathBuf]) -> Vec<LoadedTheme> {
    let mut out = vec![
        LoadedTheme::builtin(ThemeScheme::editorial_dark()),
        LoadedTheme::builtin(ThemeScheme::editorial_paper()),
        LoadedTheme::builtin(ThemeScheme::cover_gallery()),
        LoadedTheme::builtin(ThemeScheme::unslop()),
    ];

    if let Ok(entries) = fs::read_dir(themes_root) {
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            let scheme_path = dir.join("scheme.toml");
            if let Some(loaded) = load_theme_with_layout(&dir, &scheme_path) {
                if let Some(existing) = out.iter_mut().find(|t| t.scheme.id == loaded.scheme.id) {
                    *existing = loaded;
                } else {
                    out.push(loaded);
                }
            }
        }
    }

    for mods_root in mods_roots {
        for m in discover_mods(mods_root) {
            if !m.manifest.enabled {
                continue;
            }
            if let Some(scheme_rel) = &m.manifest.scheme_file {
                let scheme_path = m.root.join(scheme_rel);
                if let Some(loaded) = load_theme_with_layout(&m.root, &scheme_path) {
                    if let Some(existing) = out.iter_mut().find(|t| t.scheme.id == loaded.scheme.id)
                    {
                        *existing = loaded;
                    } else {
                        out.push(loaded);
                    }
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod theme_roots_tests {
    use super::*;

    #[test]
    fn discover_themes_in_roots_scans_all_mods_roots() {
        let root = std::env::temp_dir().join(format!(
            "fluxui_theme_multi_mods_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let themes_dir = root.join("themes");
        let mods_primary = root.join("opt_mods");
        let mods_sd = root.join("sdcard_mods");
        let mod_a = mods_primary.join("theme-primary");
        let mod_b = mods_sd.join("theme-sd");
        fs::create_dir_all(&themes_dir).unwrap();
        fs::create_dir_all(&mod_a).unwrap();
        fs::create_dir_all(&mod_b).unwrap();

        fs::write(
            mod_a.join("mod.toml"),
            "id = \"theme-primary\"\nname = \"Primary\"\nversion = \"1.0.0\"\nscheme_file = \"scheme.toml\"\nenabled = true\n",
        )
        .unwrap();
        fs::write(
            mod_a.join("scheme.toml"),
            "id = \"theme-primary\"\nname = \"Primary Theme\"\nvariant = \"dark\"\n",
        )
        .unwrap();

        fs::write(
            mod_b.join("mod.toml"),
            "id = \"theme-sd\"\nname = \"SD Theme\"\nversion = \"1.0.0\"\nscheme_file = \"scheme.toml\"\nenabled = true\n",
        )
        .unwrap();
        fs::write(
            mod_b.join("scheme.toml"),
            "id = \"theme-sd\"\nname = \"SD Card Theme\"\nvariant = \"dark\"\n",
        )
        .unwrap();

        let themes = discover_themes_in_roots(&themes_dir, &[mods_primary, mods_sd]);
        assert!(themes.iter().any(|t| t.scheme.id == "theme-primary"));
        assert!(themes.iter().any(|t| t.scheme.id == "theme-sd"));

        let _ = fs::remove_dir_all(&root);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimationSpeed {
    Full,
    Fast,
    Off,
}

impl Default for AnimationSpeed {
    fn default() -> Self {
        Self::Full
    }
}

impl AnimationSpeed {
    pub fn label(self) -> &'static str {
        match self {
            Self::Full => "流畅",
            Self::Fast => "快速",
            Self::Off => "关闭",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        let all = [Self::Full, Self::Fast, Self::Off];
        let idx = all.iter().position(|&v| v == self).unwrap_or(0) as i32;
        let next = (idx + if dir < 0 { -1 } else { 1 }).rem_euclid(all.len() as i32) as usize;
        all[next]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeVariant {
    Dark,
    Light,
}

impl Default for ThemeVariant {
    fn default() -> Self {
        Self::Dark
    }
}

/// Visual style for procedural placeholder covers when a ROM has no cover image.
/// Mod authors can select a style in `scheme.toml` via `silhouette_style = "..."`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SilhouetteStyle {
    /// Hardware-inspired tactile cartridge / optical disc / arcade cabinet silhouette.
    #[default]
    Tactile,
    /// Clean minimalist editorial poster card with bold accent rule.
    Minimal,
    /// High-contrast dark retro-tech silhouette with double neon outline and scanlines.
    RetroNeon,
    /// Archival print-sleeve aesthetic with double inset frame and stamped platform seal.
    PaperPrint,
}

impl SilhouetteStyle {
    pub const ALL: [SilhouetteStyle; 4] = [
        Self::Tactile,
        Self::Minimal,
        Self::RetroNeon,
        Self::PaperPrint,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Tactile => "实体卡带",
            Self::Minimal => "极简海报",
            Self::RetroNeon => "复古霓虹",
            Self::PaperPrint => "纸质典藏",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        let idx = Self::ALL.iter().position(|&v| v == self).unwrap_or(0);
        let len = Self::ALL.len() as i32;
        let next = (idx as i32 + dir as i32).rem_euclid(len) as usize;
        Self::ALL[next]
    }
}

/// Right-side cover presentation mode: framed on cartridge/disc/cabinet vs. raw cover art.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverPresentation {
    /// Map cover art onto cartridge label / optical disc surface / arcade CRT frame.
    #[default]
    Framed,
    /// Display raw cover image directly without media frame.
    Raw,
}

impl CoverPresentation {
    pub const ALL: [CoverPresentation; 2] = [Self::Framed, Self::Raw];

    pub fn label(self) -> &'static str {
        match self {
            Self::Framed => "卡带与光盘",
            Self::Raw => "原始封面",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Framed => Self::Raw,
            Self::Raw => Self::Framed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowseMode {
    #[default]
    Flat,
    Folder,
}

impl BrowseMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Flat => "平铺模式",
            Self::Folder => "文件夹模式",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Flat => Self::Folder,
            Self::Folder => Self::Flat,
        }
    }
}

/// Accent color source mode for FluxUI highlights, active tabs, and focus bars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccentColorMode {
    /// Follow the active platform's theme color (default).
    #[default]
    FollowPlatform,
    /// Follow the active joystick LED preset color.
    FollowLed,
    /// Use a user-selected custom `#RRGGBB` accent color (configured via Web `:8080`).
    Custom,
    /// Follow the dominant color extracted from the active wallpaper.
    FollowWallpaper,
}

impl AccentColorMode {
    pub const ALL: [AccentColorMode; 4] = [
        Self::FollowPlatform,
        Self::FollowLed,
        Self::Custom,
        Self::FollowWallpaper,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::FollowPlatform => "跟随平台色",
            Self::FollowLed => "跟随摇杆灯",
            Self::Custom => "自定义强调色",
            Self::FollowWallpaper => "跟随壁纸主色",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        let idx = Self::ALL.iter().position(|&v| v == self).unwrap_or(0);
        let len = Self::ALL.len() as i32;
        let next = (idx as i32 + dir as i32).rem_euclid(len) as usize;
        Self::ALL[next]
    }
}

/// Normalize a `#RGB` or `#RRGGBB` hex color string into canonical uppercase `#RRGGBB`.
pub fn normalize_hex_color(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('#');
    if trimmed.len() == 3 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = String::with_capacity(7);
        out.push('#');
        for &ch in trimmed.as_bytes() {
            let c = (ch as char).to_ascii_uppercase();
            out.push(c);
            out.push(c);
        }
        return Some(out);
    }
    if trimmed.len() == 6 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(format!("#{}", trimmed.to_ascii_uppercase()));
    }
    None
}

/// Global eye-care warm blue-light attenuation filter applied in Mali-G52 GLES2 shaders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlueLightFilter {
    #[default]
    Off,
    Light,
    Medium,
    Strong,
}

impl BlueLightFilter {
    pub const ALL: [BlueLightFilter; 4] = [Self::Off, Self::Light, Self::Medium, Self::Strong];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "关闭",
            Self::Light => "轻度暖色",
            Self::Medium => "中度护眼",
            Self::Strong => "深度护眼",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        let idx = Self::ALL.iter().position(|&v| v == self).unwrap_or(0);
        let len = Self::ALL.len() as i32;
        let next = (idx as i32 + dir as i32).rem_euclid(len) as usize;
        Self::ALL[next]
    }

    pub fn rgb_tint(self) -> [f32; 3] {
        match self {
            Self::Off => [1.0, 1.0, 1.0],
            Self::Light => [1.0, 0.94, 0.84],
            Self::Medium => [1.0, 0.87, 0.70],
            Self::Strong => [1.0, 0.78, 0.54],
        }
    }
}

/// Handheld LCD color/gamma correction profile applied in the in-game GLES2 shader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandheldColorMode {
    #[default]
    Auto,
    Off,
    Gba,
    Gbc,
    Gb,
}

impl HandheldColorMode {
    pub const ALL: [HandheldColorMode; 5] =
        [Self::Auto, Self::Off, Self::Gba, Self::Gbc, Self::Gb];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动 (按平台)",
            Self::Off => "关闭 (原始)",
            Self::Gba => "GBA 液晶校色",
            Self::Gbc => "GBC 液晶校色",
            Self::Gb => "GB 液晶校色",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        let idx = Self::ALL.iter().position(|&v| v == self).unwrap_or(0);
        let len = Self::ALL.len() as i32;
        let next = (idx as i32 + dir as i32).rem_euclid(len) as usize;
        Self::ALL[next]
    }

    /// Resolve to shader uniform ID: 0=Off, 1=GBA, 2=GBC, 3=GB.
    pub fn effective_shader_id(self, platform_id: &str) -> i32 {
        match self {
            Self::Off => 0,
            Self::Gba => 1,
            Self::Gbc => 2,
            Self::Gb => 3,
            Self::Auto => match platform_id.trim().to_ascii_lowercase().as_str() {
                "gba" => 1,
                "gbc" => 2,
                "gb" => 3,
                _ => 0,
            },
        }
    }
}

/// Classic Game Boy (DMG / Pocket / Light / Amber / SGB) 4-shade colorization palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GbPalette {
    #[default]
    Off,
    DmgGreen,
    PocketGrey,
    GbLight,
    Amber,
    SgbWarm,
}

impl GbPalette {
    pub const ALL: [GbPalette; 6] = [
        Self::Off,
        Self::DmgGreen,
        Self::PocketGrey,
        Self::GbLight,
        Self::Amber,
        Self::SgbWarm,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "原始画面",
            Self::DmgGreen => "DMG 经典绿",
            Self::PocketGrey => "Pocket 灰白",
            Self::GbLight => "GB Light 蓝绿",
            Self::Amber => "复古琥珀",
            Self::SgbWarm => "SGB 暖棕",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        let idx = Self::ALL.iter().position(|&v| v == self).unwrap_or(0);
        let len = Self::ALL.len() as i32;
        let next = (idx as i32 + dir as i32).rem_euclid(len) as usize;
        Self::ALL[next]
    }

    pub fn shader_id(self) -> i32 {
        match self {
            Self::Off => 0,
            Self::DmgGreen => 1,
            Self::PocketGrey => 2,
            Self::GbLight => 3,
            Self::Amber => 4,
            Self::SgbWarm => 5,
        }
    }
}

fn default_contrast() -> u8 {
    100
}

fn default_saturation() -> u8 {
    100
}

/// Display panel BCSH (Brightness / Contrast / Saturation / Hue), color temperature,
/// eye-care blue-light filter, and handheld LCD color/palette correction preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DisplayColorPrefs {
    /// Brightness offset in `-50..=50` (0 = neutral).
    pub brightness: i8,
    /// Contrast percentage in `50..=150` (100 = neutral).
    #[serde(default = "default_contrast")]
    pub contrast: u8,
    /// Saturation percentage in `0..=200` (100 = neutral).
    #[serde(default = "default_saturation")]
    pub saturation: u8,
    /// Hue rotation in degrees `-180..=180` (0 = neutral).
    pub hue: i16,
    /// Color temperature offset in `-50..=50` (positive = warmer, negative = cooler, 0 = neutral).
    pub color_temp: i8,
    /// Eye-care blue-light filter strength.
    pub blue_light: BlueLightFilter,
    /// Handheld LCD color/gamma correction (`Auto` applies GBA/GBC/GB automatically).
    pub handheld_color: HandheldColorMode,
    /// Monochrome GB 4-shade palette override (applied on `gb` platform).
    pub gb_palette: GbPalette,
}

impl Default for DisplayColorPrefs {
    fn default() -> Self {
        Self {
            brightness: 0,
            contrast: default_contrast(),
            saturation: default_saturation(),
            hue: 0,
            color_temp: 0,
            blue_light: BlueLightFilter::Off,
            handheld_color: HandheldColorMode::Auto,
            gb_palette: GbPalette::Off,
        }
    }
}

impl DisplayColorPrefs {
    pub fn clamped(&self) -> Self {
        Self {
            brightness: self.brightness.clamp(-50, 50),
            contrast: self.contrast.clamp(50, 150),
            saturation: self.saturation.clamp(0, 200),
            hue: self.hue.clamp(-180, 180),
            color_temp: self.color_temp.clamp(-50, 50),
            blue_light: self.blue_light,
            handheld_color: self.handheld_color,
            gb_palette: self.gb_palette,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Apply a named BCSH / color-temperature preset while preserving handheld color & GB palette
    /// choices (except `"standard"` / `"default"` which resets all display color parameters).
    pub fn apply_preset(&mut self, name: &str) -> bool {
        match name.trim().to_ascii_lowercase().as_str() {
            "standard" | "default" => {
                self.reset();
                true
            }
            "warm_eye_care" | "warm" => {
                self.brightness = 0;
                self.contrast = 98;
                self.saturation = 96;
                self.hue = 0;
                self.color_temp = 22;
                self.blue_light = BlueLightFilter::Medium;
                true
            }
            "vivid" => {
                self.brightness = 3;
                self.contrast = 112;
                self.saturation = 125;
                self.hue = 0;
                self.color_temp = -5;
                self.blue_light = BlueLightFilter::Off;
                true
            }
            "retro_film" | "retro" => {
                self.brightness = -2;
                self.contrast = 108;
                self.saturation = 88;
                self.hue = 4;
                self.color_temp = 14;
                self.blue_light = BlueLightFilter::Light;
                true
            }
            _ => false,
        }
    }

    /// Shader uniform `u_bcsh = (brightness_offset, contrast_scale, saturation_scale, hue_rad)`.
    pub fn bcsh_uniform(&self) -> [f32; 4] {
        let c = self.clamped();
        [
            c.brightness as f32 / 100.0,
            c.contrast as f32 / 100.0,
            c.saturation as f32 / 100.0,
            (c.hue as f32).to_radians(),
        ]
    }

    /// Shader uniform `u_color_tint = (r_gain, g_gain, b_gain, 1.0)` combining color temperature
    /// and blue-light filter into a single zero-overhead multiplicative pass.
    pub fn tint_uniform(&self) -> [f32; 4] {
        let c = self.clamped();
        let t = c.color_temp as f32 / 50.0;
        let temp_r = if t >= 0.0 {
            1.0 + 0.08 * t
        } else {
            1.0 + 0.16 * t
        };
        let temp_g = if t >= 0.0 {
            1.0 - 0.02 * t
        } else {
            1.0 + 0.03 * t
        };
        let temp_b = if t >= 0.0 {
            1.0 - 0.24 * t
        } else {
            1.0 - 0.10 * t
        };
        let bl = c.blue_light.rgb_tint();
        [temp_r * bl[0], temp_g * bl[1], temp_b * bl[2], 1.0]
    }

    pub fn effective_handheld_mode(&self, platform_id: &str) -> i32 {
        self.handheld_color.effective_shader_id(platform_id)
    }

    pub fn effective_gb_palette(&self, platform_id: &str) -> i32 {
        if platform_id.trim().eq_ignore_ascii_case("gb") {
            self.gb_palette.shader_id()
        } else {
            0
        }
    }
}

/// All 16 libretro digital joypad buttons, every one individually remappable and turbo-capable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameButton {
    Up,
    Down,
    Left,
    Right,
    A,
    B,
    X,
    Y,
    L1,
    R1,
    L2,
    R2,
    L3,
    R3,
    Start,
    Select,
}

impl GameButton {
    pub const ALL: [GameButton; 16] = [
        Self::Up,
        Self::Down,
        Self::Left,
        Self::Right,
        Self::A,
        Self::B,
        Self::X,
        Self::Y,
        Self::L1,
        Self::R1,
        Self::L2,
        Self::R2,
        Self::L3,
        Self::R3,
        Self::Start,
        Self::Select,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Up => "方向 上 (Up)",
            Self::Down => "方向 下 (Down)",
            Self::Left => "方向 左 (Left)",
            Self::Right => "方向 右 (Right)",
            Self::A => "按键 A",
            Self::B => "按键 B",
            Self::X => "按键 X",
            Self::Y => "按键 Y",
            Self::L1 => "肩键 L1",
            Self::R1 => "肩键 R1",
            Self::L2 => "扳机 L2",
            Self::R2 => "扳机 R2",
            Self::L3 => "左摇杆下压 L3",
            Self::R3 => "右摇杆下压 R3",
            Self::Start => "START",
            Self::Select => "SELECT",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Up => "上",
            Self::Down => "下",
            Self::Left => "左",
            Self::Right => "右",
            Self::A => "A",
            Self::B => "B",
            Self::X => "X",
            Self::Y => "Y",
            Self::L1 => "L1",
            Self::R1 => "R1",
            Self::L2 => "L2",
            Self::R2 => "R2",
            Self::L3 => "L3",
            Self::R3 => "R3",
            Self::Start => "START",
            Self::Select => "SELECT",
        }
    }
}

/// Target binding for a physical `GameButton` (any of the 16 libretro digital buttons or `Disabled`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemapTarget {
    Up,
    Down,
    Left,
    Right,
    A,
    B,
    X,
    Y,
    L1,
    R1,
    L2,
    R2,
    L3,
    R3,
    Start,
    Select,
    Disabled,
}

impl RemapTarget {
    pub const ALL: [RemapTarget; 17] = [
        Self::Up,
        Self::Down,
        Self::Left,
        Self::Right,
        Self::A,
        Self::B,
        Self::X,
        Self::Y,
        Self::L1,
        Self::R1,
        Self::L2,
        Self::R2,
        Self::L3,
        Self::R3,
        Self::Start,
        Self::Select,
        Self::Disabled,
    ];

    pub fn from_button(btn: GameButton) -> Self {
        match btn {
            GameButton::Up => Self::Up,
            GameButton::Down => Self::Down,
            GameButton::Left => Self::Left,
            GameButton::Right => Self::Right,
            GameButton::A => Self::A,
            GameButton::B => Self::B,
            GameButton::X => Self::X,
            GameButton::Y => Self::Y,
            GameButton::L1 => Self::L1,
            GameButton::R1 => Self::R1,
            GameButton::L2 => Self::L2,
            GameButton::R2 => Self::R2,
            GameButton::L3 => Self::L3,
            GameButton::R3 => Self::R3,
            GameButton::Start => Self::Start,
            GameButton::Select => Self::Select,
        }
    }

    pub fn as_button(self) -> Option<GameButton> {
        match self {
            Self::Up => Some(GameButton::Up),
            Self::Down => Some(GameButton::Down),
            Self::Left => Some(GameButton::Left),
            Self::Right => Some(GameButton::Right),
            Self::A => Some(GameButton::A),
            Self::B => Some(GameButton::B),
            Self::X => Some(GameButton::X),
            Self::Y => Some(GameButton::Y),
            Self::L1 => Some(GameButton::L1),
            Self::R1 => Some(GameButton::R1),
            Self::L2 => Some(GameButton::L2),
            Self::R2 => Some(GameButton::R2),
            Self::L3 => Some(GameButton::L3),
            Self::R3 => Some(GameButton::R3),
            Self::Start => Some(GameButton::Start),
            Self::Select => Some(GameButton::Select),
            Self::Disabled => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self.as_button() {
            Some(b) => b.short_label(),
            None => "禁用",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        let idx = Self::ALL.iter().position(|&t| t == self).unwrap_or(0);
        let next = if dir < 0 {
            if idx == 0 {
                Self::ALL.len() - 1
            } else {
                idx - 1
            }
        } else {
            (idx + 1) % Self::ALL.len()
        };
        Self::ALL[next]
    }
}

fn default_turbo_hz() -> u8 {
    15
}

/// Per-game or global button remapping + Turbo rapid-fire configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControlProfile {
    /// Physical button -> logical target button (or `Disabled`). Absent keys use identity mapping.
    pub remap: BTreeMap<GameButton, RemapTarget>,
    /// Physical buttons with Turbo rapid-fire enabled.
    pub turbo_buttons: Vec<GameButton>,
    /// Turbo toggle rate in Hz (5 / 10 / 15 / 20 / 30).
    #[serde(default = "default_turbo_hz")]
    pub turbo_hz: u8,
}

impl Default for ControlProfile {
    fn default() -> Self {
        Self {
            remap: BTreeMap::new(),
            turbo_buttons: Vec::new(),
            turbo_hz: default_turbo_hz(),
        }
    }
}

impl ControlProfile {
    pub const TURBO_HZ_PRESETS: [u8; 5] = [5, 10, 15, 20, 30];

    pub fn effective_target(&self, phys: GameButton) -> RemapTarget {
        self.remap
            .get(&phys)
            .copied()
            .unwrap_or_else(|| RemapTarget::from_button(phys))
    }

    pub fn set_remap(&mut self, phys: GameButton, target: RemapTarget) {
        if target == RemapTarget::from_button(phys) {
            self.remap.remove(&phys);
        } else {
            self.remap.insert(phys, target);
        }
    }

    pub fn is_turbo(&self, phys: GameButton) -> bool {
        self.turbo_buttons.contains(&phys)
    }

    pub fn toggle_turbo(&mut self, phys: GameButton) -> bool {
        if let Some(pos) = self.turbo_buttons.iter().position(|&b| b == phys) {
            self.turbo_buttons.remove(pos);
            false
        } else {
            self.turbo_buttons.push(phys);
            self.turbo_buttons.sort();
            self.turbo_buttons.dedup();
            true
        }
    }

    pub fn clamp_turbo_hz(hz: u8) -> u8 {
        match hz {
            0..=7 => 5,
            8..=12 => 10,
            13..=17 => 15,
            18..=24 => 20,
            _ => 30,
        }
    }

    pub fn effective_turbo_hz(&self) -> u8 {
        Self::clamp_turbo_hz(self.turbo_hz)
    }

    pub fn cycle_turbo_hz(&mut self, dir: i8) -> u8 {
        let cur = self.effective_turbo_hz();
        let idx = Self::TURBO_HZ_PRESETS
            .iter()
            .position(|&h| h == cur)
            .unwrap_or(2);
        let len = Self::TURBO_HZ_PRESETS.len() as i32;
        let next = (idx as i32 + dir as i32).rem_euclid(len) as usize;
        self.turbo_hz = Self::TURBO_HZ_PRESETS[next];
        self.turbo_hz
    }

    pub fn reset(&mut self) {
        self.remap.clear();
        self.turbo_buttons.clear();
        self.turbo_hz = default_turbo_hz();
    }

    pub fn is_default(&self) -> bool {
        self.remap.is_empty()
            && self.turbo_buttons.is_empty()
            && self.effective_turbo_hz() == default_turbo_hz()
    }

    pub fn custom_count(&self) -> usize {
        self.remap.len() + self.turbo_buttons.len()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeScheme {
    pub id: String,
    pub name: String,
    pub author: String,
    pub variant: ThemeVariant,

    // Palette
    pub bg_color: String,
    pub bg_bottom: String,
    pub panel_color: String,
    pub surface_color: String,
    pub card_color: String,
    pub text_primary: String,
    pub text_muted: String,
    pub accent_color: String,
    pub badge_bg: String,
    pub badge_text: String,
    pub divider_color: String,

    // Material & atmosphere (0.0..=1.0)
    pub ambient_glow: f32,
    pub shadow_strength: f32,
    pub hairline_alpha: f32,
    pub card_radius: i32,
    pub item_radius: i32,

    // Placeholder cover / media silhouette customization (Mod-customizable)
    pub silhouette_style: SilhouetteStyle,
    pub silhouette_shell_color: Option<String>,
    pub silhouette_label_color: Option<String>,
    pub silhouette_accent_color: Option<String>,
    pub silhouette_palette: BTreeMap<String, String>,

    // Layout geometry (Mod-customizable)
    pub list_ratio: f32,
    pub visible_rows: usize,
    pub font_scale: f32,
    pub show_status_bar: bool,
    pub show_category_bar: bool,
    pub show_key_hints: bool,
    pub show_media_stage: bool,
    pub anim_speed: AnimationSpeed,

    // Optional Mod assets (relative to theme/mod directory)
    pub font_file: Option<String>,
    pub background_image: Option<String>,
    pub bgm_file: Option<String>,
    pub ui_sfx: bool,
    /// Optional relative directory for theme SFX overrides (defaults to `<theme_root>/sfx/` if present).
    pub sfx_dir: Option<String>,

    // Declarative free-layout engine (`layout.toml` or inline `[layout]` table)
    pub layout_file: Option<String>,
    pub layout: Option<ThemeLayout>,

    // Phase 1 Full-Element Theme: global motion & overlay/OSD/dialog styling
    pub motion: ThemeMotion,
    pub overlay: OverlayTheme,
    pub osd: OsdTheme,
    pub dialog: DialogTheme,

    // Phase 2 Full-Element Theme: global 9-slice frame overrides (`[frames]`)
    pub frames: ThemeFrames,

    // Phase 3 Full-Element Theme: dynamic background shader or animated GIF/APNG (`[background]`)
    pub background: ThemeBackground,
}

impl ThemeScheme {
    /// Default sleek dark editorial theme.
    pub fn editorial_dark() -> Self {
        Self {
            id: "editorial-dark".into(),
            name: "Editorial Dark".into(),
            author: "FluxUI".into(),
            variant: ThemeVariant::Dark,
            bg_color: "#0D1016".into(),
            bg_bottom: "#080A0E".into(),
            panel_color: "#151922".into(),
            surface_color: "#1B212E".into(),
            card_color: "#131720".into(),
            text_primary: "#F4F6FA".into(),
            text_muted: "#8B96AC".into(),
            accent_color: "#38BDF8".into(),
            badge_bg: "#232A39".into(),
            badge_text: "#DCE4F2".into(),
            divider_color: "#262E3F".into(),
            ambient_glow: 0.22,
            shadow_strength: 0.45,
            hairline_alpha: 0.14,
            card_radius: 18,
            item_radius: 11,
            silhouette_style: SilhouetteStyle::Tactile,
            silhouette_shell_color: None,
            silhouette_label_color: None,
            silhouette_accent_color: None,
            silhouette_palette: BTreeMap::new(),
            list_ratio: 0.55,
            visible_rows: 6,
            font_scale: 1.0,
            show_status_bar: true,
            show_category_bar: true,
            show_key_hints: true,
            show_media_stage: true,
            anim_speed: AnimationSpeed::Full,
            font_file: None,
            background_image: None,
            bgm_file: None,
            ui_sfx: true,
            sfx_dir: None,
            layout_file: None,
            layout: None,
            motion: ThemeMotion::default(),
            overlay: OverlayTheme::default(),
            osd: OsdTheme::default(),
            dialog: DialogTheme::default(),
            frames: ThemeFrames::default(),
            background: ThemeBackground::default(),
        }
    }

    /// Warm-paper minimalist magazine light theme.
    pub fn editorial_paper() -> Self {
        Self {
            id: "editorial-paper".into(),
            name: "Editorial Paper".into(),
            author: "FluxUI".into(),
            variant: ThemeVariant::Light,
            bg_color: "#F6F4EF".into(),
            bg_bottom: "#ECE8DF".into(),
            panel_color: "#FFFFFF".into(),
            surface_color: "#EFECE4".into(),
            card_color: "#FFFFFF".into(),
            text_primary: "#171A21".into(),
            text_muted: "#6C7280".into(),
            accent_color: "#0284C7".into(),
            badge_bg: "#E6E1D6".into(),
            badge_text: "#2A303D".into(),
            divider_color: "#DBD5C9".into(),
            ambient_glow: 0.14,
            shadow_strength: 0.16,
            hairline_alpha: 0.12,
            card_radius: 18,
            item_radius: 11,
            silhouette_style: SilhouetteStyle::PaperPrint,
            silhouette_shell_color: None,
            silhouette_label_color: None,
            silhouette_accent_color: None,
            silhouette_palette: BTreeMap::new(),
            list_ratio: 0.55,
            visible_rows: 6,
            font_scale: 1.0,
            show_status_bar: true,
            show_category_bar: true,
            show_key_hints: true,
            show_media_stage: true,
            anim_speed: AnimationSpeed::Full,
            font_file: None,
            background_image: None,
            bgm_file: None,
            ui_sfx: true,
            sfx_dir: None,
            layout_file: None,
            layout: None,
            motion: ThemeMotion::default(),
            overlay: OverlayTheme::default(),
            osd: OsdTheme::default(),
            dialog: DialogTheme::default(),
            frames: ThemeFrames::default(),
            background: ThemeBackground::default(),
        }
    }

    /// Built-in showcase theme constructed 100% via the declarative `ThemeLayout` engine:
    /// horizontal CoverFlow carousel + floating bottom metadata dock.
    pub fn cover_gallery() -> Self {
        Self {
            id: "cover-gallery".into(),
            name: "封面画廊 (自由排版)".into(),
            author: "FluxUI".into(),
            layout: Some(ThemeLayout::cover_gallery_preset()),
            ..Self::editorial_dark()
        }
    }

    /// Built-in anti-slop theme (`unslop`), informed by Damir Sokolovsky's
    /// `heydamir/unslop` (CC BY 4.0, https://github.com/heydamir/unslop):
    /// single warm neutral ramp (`#12110F`..`#EFE9DE`), 3 text roles, 1 accent (`#D46A43`),
    /// strict 4px grid, nested radii (`16 = 4 + 12`), zero radial glow or shader noise,
    /// restrained fade motion, and cohesive overlay/OSD/dialog chrome.
    pub fn unslop() -> Self {
        let motion = ThemeMotion {
            page_transition: PageTransitionKind::Fade,
            easing: EasingCurve::EaseOut,
            duration_ms: Some(180),
            cursor_glide: CursorGlideMode::Smooth,
            launch_transition: LaunchTransitionPref::Auto,
        };
        Self {
            id: "unslop".into(),
            name: "Atelier Unslop".into(),
            author: "FluxUI (after heydamir/unslop, CC BY 4.0)".into(),
            variant: ThemeVariant::Dark,
            bg_color: "#161513".into(),
            bg_bottom: "#161513".into(),
            panel_color: "#1C1A18".into(),
            surface_color: "#262421".into(),
            card_color: "#1C1A18".into(),
            text_primary: "#EFE9DE".into(),
            text_muted: "#8A847A".into(),
            accent_color: "#D46A43".into(),
            badge_bg: "#262421".into(),
            badge_text: "#AAA398".into(),
            divider_color: "#2D2A26".into(),
            ambient_glow: 0.0,
            shadow_strength: 0.12,
            hairline_alpha: 0.08,
            card_radius: 16,
            item_radius: 8,
            silhouette_style: SilhouetteStyle::Minimal,
            silhouette_shell_color: None,
            silhouette_label_color: None,
            silhouette_accent_color: None,
            silhouette_palette: BTreeMap::new(),
            list_ratio: 0.50,
            visible_rows: 7,
            font_scale: 1.0,
            show_status_bar: true,
            show_category_bar: true,
            show_key_hints: true,
            show_media_stage: true,
            anim_speed: AnimationSpeed::Full,
            font_file: None,
            background_image: None,
            bgm_file: None,
            ui_sfx: true,
            sfx_dir: None,
            layout_file: None,
            layout: Some(ThemeLayout::unslop_preset()),
            motion,
            overlay: OverlayTheme {
                scrim_color: Some("#12110F".into()),
                scrim_alpha: Some(0.72),
                toast_bg: Some("#1C1A18".into()),
                toast_border: Some("#38342E".into()),
                toast_text: Some("#EFE9DE".into()),
                toast_radius: Some(8),
                toast_y: Some(648),
                toast_frame: None,
            },
            osd: OsdTheme {
                position: OsdPosition::Top,
                bg: Some("#1C1A18".into()),
                track: Some("#2D2A26".into()),
                fill: Some("#D46A43".into()),
                border: Some("#38342E".into()),
                text: Some("#EFE9DE".into()),
                radius: Some(8),
                width: Some(340),
                height: Some(44),
                frame: None,
            },
            dialog: DialogTheme {
                bg: Some("#1C1A18".into()),
                surface: Some("#262421".into()),
                border: Some("#38342E".into()),
                divider: Some("#2D2A26".into()),
                title_color: Some("#EFE9DE".into()),
                text_color: Some("#AAA398".into()),
                radius: Some(16),
                shadow: Some(0.18),
                frame: None,
            },
            frames: ThemeFrames::default(),
            background: ThemeBackground::default(),
        }
    }

    /// Resolve effective accent hex color for a platform's placeholder silhouette:
    /// `silhouette_palette[platform_id]` > `silhouette_accent_color` > `fallback_color`.
    pub fn resolve_silhouette_accent<'a>(
        &'a self,
        platform_id: &str,
        fallback_color: &'a str,
    ) -> &'a str {
        let needle = platform_id.trim();
        if !needle.is_empty() {
            if let Some(exact) = self
                .silhouette_palette
                .get(needle)
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return exact;
            }
            for (k, v) in &self.silhouette_palette {
                let trimmed = v.trim();
                if !trimmed.is_empty() && k.trim().eq_ignore_ascii_case(needle) {
                    return trimmed;
                }
            }
        }
        if let Some(global) = self
            .silhouette_accent_color
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return global;
        }
        fallback_color
    }

    /// Return effective theme motion settings (`layout.motion` overrides `scheme.motion` when set).
    pub fn effective_motion(&self) -> ThemeMotion {
        self.layout
            .as_ref()
            .and_then(|l| l.motion)
            .unwrap_or(self.motion)
    }

    /// Return effective Phase 3 dynamic background configuration (`layout.background` overrides
    /// `scheme.background` when present).
    pub fn effective_background(&self) -> ThemeBackground {
        self.layout
            .as_ref()
            .and_then(|l| l.background.clone())
            .unwrap_or_else(|| self.background.clone())
    }

    pub fn clamped_font_scale(&self) -> f32 {
        self.font_scale.clamp(0.80, 1.60)
    }

    pub fn scaled_font(&self, base: u16) -> u16 {
        ((base as f32 * self.clamped_font_scale()).round() as u16).max(10)
    }

    pub fn load_file(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed to read theme {}: {e}", path.display()))?;
        toml::from_str::<Self>(&raw)
            .map_err(|e| format!("failed to parse theme {}: {e}", path.display()))
    }
}

impl Default for ThemeScheme {
    fn default() -> Self {
        Self::editorial_dark()
    }
}

#[derive(Debug, Clone)]
pub struct LoadedTheme {
    pub scheme: ThemeScheme,
    pub root_dir: Option<PathBuf>,
}

impl LoadedTheme {
    pub fn builtin(scheme: ThemeScheme) -> Self {
        Self {
            scheme,
            root_dir: None,
        }
    }

    pub fn resolve_asset_path(&self, rel: &str) -> Option<PathBuf> {
        if !is_safe_theme_asset_rel(rel) {
            return None;
        }
        let dir = self.root_dir.as_ref()?;
        let candidate = dir.join(rel.trim());
        if !candidate.is_file() {
            return None;
        }
        if let (Ok(canon_root), Ok(canon_cand)) = (dir.canonicalize(), candidate.canonicalize()) {
            if !canon_cand.starts_with(&canon_root) {
                return None;
            }
            return Some(canon_cand);
        }
        Some(candidate)
    }

    /// Safely resolve a relative subdirectory inside the theme root (rejecting traversal/symlink escape).
    pub fn resolve_dir_path(&self, rel: &str) -> Option<PathBuf> {
        if !is_safe_theme_asset_rel(rel) {
            return None;
        }
        let dir = self.root_dir.as_ref()?;
        let candidate = dir.join(rel.trim());
        if !candidate.is_dir() {
            return None;
        }
        if let (Ok(canon_root), Ok(canon_cand)) = (dir.canonicalize(), candidate.canonicalize()) {
            if !canon_cand.starts_with(&canon_root) {
                return None;
            }
            return Some(canon_cand);
        }
        Some(candidate)
    }

    /// Resolve optional theme SFX override directory (`scheme.sfx_dir` or default `<theme_root>/sfx/`).
    pub fn resolve_sfx_dir(&self) -> Option<PathBuf> {
        if let Some(rel) = self.scheme.sfx_dir.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return self.resolve_dir_path(rel);
        }
        self.resolve_dir_path("sfx")
    }

    /// Resolve an optional theme icon override under `assets/icons/<name>.(png|jpg)`.
    pub fn resolve_icon_path(&self, name: &str) -> Option<PathBuf> {
        let key = name.trim();
        if key.is_empty() || key.contains('/') || key.contains('\\') || key.contains("..") {
            return None;
        }
        self.resolve_asset_path(&format!("assets/icons/{key}.png"))
            .or_else(|| self.resolve_asset_path(&format!("assets/icons/{key}.jpg")))
    }

    /// Resolve an optional theme keycap override under `assets/keys/<name>.(png|jpg)`.
    pub fn resolve_key_path(&self, name: &str) -> Option<PathBuf> {
        let key = name.trim();
        if key.is_empty() || key.contains('/') || key.contains('\\') || key.contains("..") {
            return None;
        }
        self.resolve_asset_path(&format!("assets/keys/{key}.png"))
            .or_else(|| self.resolve_asset_path(&format!("assets/keys/{key}.jpg")))
    }

    pub fn resolved_font_path(&self) -> Option<PathBuf> {
        let rel = self.scheme.font_file.as_deref()?;
        self.root_dir.as_ref().map(|d| d.join(rel))
    }

    pub fn resolved_background_path(&self) -> Option<PathBuf> {
        let rel = self.scheme.background_image.as_deref()?;
        self.root_dir.as_ref().map(|d| d.join(rel))
    }

    /// Resolve an optional Phase 3 animated background image (`.gif` or multi-frame APNG `.png`).
    /// Returns `(canonical_path, require_multi_frame)`: explicit `[background].animated_image`
    /// sets `require_multi_frame = false`, whereas a `.png` in `scheme.background_image` sets
    /// `require_multi_frame = true` so static PNG wallpapers stay on the static `bg_image` path.
    pub fn resolve_animated_bg_path(&self) -> Option<(PathBuf, bool)> {
        let bg = self.scheme.effective_background();
        if let Some(rel) = bg
            .animated_image
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return self.resolve_asset_path(rel).map(|p| (p, false));
        }
        if let Some(rel) = self
            .scheme
            .background_image
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let lower = rel.to_ascii_lowercase();
            if lower.ends_with(".gif") {
                return self.resolve_asset_path(rel).map(|p| (p, false));
            }
            if lower.ends_with(".png") {
                return self.resolve_asset_path(rel).map(|p| (p, true));
            }
        }
        None
    }
}

fn load_theme_with_layout(root_dir: &Path, scheme_path: &Path) -> Option<LoadedTheme> {
    let mut scheme = ThemeScheme::load_file(scheme_path).ok()?;
    if scheme.layout.is_none() {
        let layout_candidate = if let Some(rel) = scheme
            .layout_file
            .as_deref()
            .filter(|r| is_safe_theme_asset_rel(r))
        {
            Some(root_dir.join(rel))
        } else {
            let sibling = root_dir.join("layout.toml");
            sibling.is_file().then_some(sibling)
        };
        if let Some(layout_path) = layout_candidate {
            if layout_path.is_file() {
                if let Ok(layout) = ThemeLayout::load_file(&layout_path) {
                    scheme.layout = Some(layout);
                }
            }
        }
    }
    Some(LoadedTheme {
        scheme,
        root_dir: Some(root_dir.to_path_buf()),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreRunnerPreference {
    /// In-process `flux-libretro` direct execution of a custom `.so` core.
    Direct,
    /// External RetroArch execution of a custom `.so` core.
    Retroarch,
    /// Standalone host binary or launcher script (e.g. Vita3K-Plus, custom emulator).
    Standalone,
    /// Chroot eMMC bridge binary or launcher script.
    EmmcBridge,
}

impl Default for CoreRunnerPreference {
    fn default() -> Self {
        Self::Direct
    }
}

impl CoreRunnerPreference {
    pub fn label(self) -> &'static str {
        match self {
            Self::Direct => "直启核心",
            Self::Retroarch => "RetroArch",
            Self::Standalone => "独立模拟器",
            Self::EmmcBridge => "eMMC 桥接",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreModEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub platforms: Vec<String>,
    /// Path to libretro `.so` core or standalone emulator binary/script
    /// (relative to the Mod root directory or absolute).
    #[serde(alias = "binary", alias = "launcher")]
    pub core_so: String,
    #[serde(default)]
    pub runner: CoreRunnerPreference,
    #[serde(default)]
    pub priority: i32,
    /// Optional argument template for `Standalone` / `EmmcBridge` runners.
    /// Supports `{mod_dir}`, `{rom}`, `{chroot_rom}`, `{core}`.
    #[serde(default)]
    pub args: Vec<String>,
    /// Optional environment variables for `Standalone` / `EmmcBridge` runners.
    /// Values support `{mod_dir}` expansion.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Whether the standalone/bridge launcher requires a Wayland (Weston) sandbox.
    #[serde(default)]
    pub wayland: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub entry_lua: Option<String>,
    #[serde(default)]
    pub scheme_file: Option<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub cores: Vec<CoreModEntry>,
}

fn default_enabled() -> bool {
    true
}

#[derive(Debug, Clone)]
pub struct DiscoveredMod {
    pub root: PathBuf,
    pub manifest: ModManifest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredCoreMod {
    pub mod_id: String,
    pub mod_root: PathBuf,
    pub entry: CoreModEntry,
    pub so_path: PathBuf,
}

impl DiscoveredCoreMod {
    /// Expand `{mod_dir}` placeholders in `entry.args` and `entry.env` values.
    pub fn expanded_args_and_env(&self) -> (Vec<String>, BTreeMap<String, String>) {
        let mod_dir = self.mod_root.to_string_lossy();
        let args = self
            .entry
            .args
            .iter()
            .map(|a| a.replace("{mod_dir}", &mod_dir))
            .collect();
        let env = self
            .entry
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.replace("{mod_dir}", &mod_dir)))
            .collect();
        (args, env)
    }
}

pub fn default_mods_roots(pkg_dir: &Path) -> Vec<PathBuf> {
    let primary = std::env::var_os("FLUXUI_MODS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| pkg_dir.join("mods"));
    let secondary = PathBuf::from("/mnt/sdcard/Mods");
    if primary == secondary {
        vec![primary]
    } else {
        vec![primary, secondary]
    }
}

pub const BUILTIN_ALT_CORE_MOD_ID: &str = "builtin-emmc-alt";

struct BuiltinAltCoreSpec {
    id: &'static str,
    name: &'static str,
    platforms: &'static [&'static str],
    so_file: &'static str,
    runner: CoreRunnerPreference,
}

/// Alternate cores verified present (and ELF64-compatible) on Pocket AIS eMMC `/usr/lib/libretro/`.
/// Priority is `0` so they never override a platform's default core unless explicitly selected.
const BUILTIN_ALT_CORES: &[BuiltinAltCoreSpec] = &[
    // GBA (default: mgba). Note: gpsp_libretro.so is ELFCLASS32; vbam_libretro.so segfaults in direct mode.
    BuiltinAltCoreSpec {
        id: "builtin-gba-vba-next",
        name: "VBA Next · 轻量高速",
        platforms: &["gba"],
        so_file: "vba_next_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    BuiltinAltCoreSpec {
        id: "builtin-gba-beetle",
        name: "Beetle GBA · 精准兼容",
        platforms: &["gba"],
        so_file: "beetle_gba_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    // SFC (default: snes9x2010). Note: bsnes_mercury_performance segfaults in direct mode.
    BuiltinAltCoreSpec {
        id: "builtin-sfc-snes9x2005-plus",
        name: "Snes9x 2005+ · 高速省电",
        platforms: &["sfc"],
        so_file: "snes9x2005_plus_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    BuiltinAltCoreSpec {
        id: "builtin-sfc-snes9x2002",
        name: "Snes9x 2002 · 极速轻量",
        platforms: &["sfc"],
        so_file: "snes9x2002_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    BuiltinAltCoreSpec {
        id: "builtin-sfc-supafaust",
        name: "Supafaust · 低延迟",
        platforms: &["sfc"],
        so_file: "beetle_supafaust_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    // MD (default: genesis_plus_gx).
    BuiltinAltCoreSpec {
        id: "builtin-md-picodrive",
        name: "PicoDrive · 轻量高速",
        platforms: &["md"],
        so_file: "picodrive_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    BuiltinAltCoreSpec {
        id: "builtin-md-gpgx-wide",
        name: "Genesis+ Wide · 宽屏增强",
        platforms: &["md"],
        so_file: "genesis_plus_gx_wide_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    // GB / GBC (default: gambatte).
    BuiltinAltCoreSpec {
        id: "builtin-gb-gearboy",
        name: "Gearboy · 精准轻量",
        platforms: &["gb", "gbc"],
        so_file: "gearboy_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    BuiltinAltCoreSpec {
        id: "builtin-gb-sameboy",
        name: "SameBoy · 高精度",
        platforms: &["gb", "gbc"],
        so_file: "sameboy_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    BuiltinAltCoreSpec {
        id: "builtin-gb-tgbdual",
        name: "TGB Dual · 双机联机",
        platforms: &["gb", "gbc"],
        so_file: "tgbdual_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    // FC / NES (default: fceumm). Note: mesen_libretro.so segfaults in direct mode.
    BuiltinAltCoreSpec {
        id: "builtin-fc-nestopia",
        name: "Nestopia · 高精度",
        platforms: &["fc"],
        so_file: "nestopia_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    BuiltinAltCoreSpec {
        id: "builtin-fc-quicknes",
        name: "QuickNES · 极速省电",
        platforms: &["fc"],
        so_file: "quicknes_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
];

const BUILTIN_CORE_SEARCH_DIRS: &[&str] = &[
    "/run/emmc-sys/usr/lib/libretro",
    "/run/emmc-sys/usr/lib64/libretro",
    "/usr/lib/libretro",
    "/usr/lib/aarch64-linux-gnu/libretro",
];

pub const BUILTIN_PSP_STANDALONE_CORE_ID: &str = "builtin-psp-standalone";

const EMMC_BRIDGE_BIN: &str = "/usr/sbin/baseos-emmc-bridge";

pub fn discover_builtin_alt_cores_in_with_bridge(
    search_dirs: &[PathBuf],
    has_emmc_bridge: bool,
) -> Vec<DiscoveredCoreMod> {
    let mut out = Vec::new();
    for spec in BUILTIN_ALT_CORES {
        let found = search_dirs
            .iter()
            .map(|d| d.join(spec.so_file))
            .find(|p| p.is_file());
        let Some(so_path) = found else {
            continue;
        };
        let mod_root = so_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        out.push(DiscoveredCoreMod {
            mod_id: BUILTIN_ALT_CORE_MOD_ID.to_string(),
            mod_root,
            entry: CoreModEntry {
                id: spec.id.to_string(),
                name: spec.name.to_string(),
                platforms: spec.platforms.iter().map(|s| (*s).to_string()).collect(),
                core_so: spec.so_file.to_string(),
                runner: spec.runner,
                priority: 0,
                args: Vec::new(),
                env: BTreeMap::new(),
                wayland: false,
            },
            so_path,
        });
    }
    // Optional per-game fallback for heavy 3D PSP titles (e.g. God of War):
    // keeps `ppsspp_libretro.so` direct-launch as default (`priority = 0`) while letting
    // users switch individual games to stock eMMC standalone PPSSPP via `emmc_bridge`.
    if has_emmc_bridge {
        out.push(DiscoveredCoreMod {
            mod_id: BUILTIN_ALT_CORE_MOD_ID.to_string(),
            mod_root: PathBuf::from("/usr/sbin"),
            entry: CoreModEntry {
                id: BUILTIN_PSP_STANDALONE_CORE_ID.to_string(),
                name: "PPSSPP 独立版 · 重度 3D".to_string(),
                platforms: vec!["psp".to_string()],
                core_so: "ppsspp".to_string(),
                runner: CoreRunnerPreference::EmmcBridge,
                priority: 0,
                args: vec!["--pause-menu-exit".to_string(), "{chroot_rom}".to_string()],
                env: BTreeMap::new(),
                wayland: true,
            },
            so_path: PathBuf::from("ppsspp"),
        });
    }
    out
}

pub fn discover_builtin_alt_cores_in(search_dirs: &[PathBuf]) -> Vec<DiscoveredCoreMod> {
    discover_builtin_alt_cores_in_with_bridge(search_dirs, false)
}

pub fn discover_builtin_alt_cores() -> Vec<DiscoveredCoreMod> {
    let dirs: Vec<PathBuf> = BUILTIN_CORE_SEARCH_DIRS
        .iter()
        .map(PathBuf::from)
        .collect();
    discover_builtin_alt_cores_in_with_bridge(&dirs, Path::new(EMMC_BRIDGE_BIN).exists())
}

/// Discover user core Mods plus verified built-in alternate eMMC cores (without overriding user IDs).
pub fn discover_all_core_mods(mods_roots: &[PathBuf]) -> Vec<DiscoveredCoreMod> {
    let mut out = discover_core_mods(mods_roots);
    let mut seen_ids: HashSet<String> = out.iter().map(|m| m.entry.id.clone()).collect();
    for builtin in discover_builtin_alt_cores() {
        if seen_ids.insert(builtin.entry.id.clone()) {
            out.push(builtin);
        }
    }
    out.sort_by(|a, b| {
        b.entry
            .priority
            .cmp(&a.entry.priority)
            .then_with(|| a.entry.id.cmp(&b.entry.id))
    });
    out
}

pub fn discover_core_mods(mods_roots: &[PathBuf]) -> Vec<DiscoveredCoreMod> {
    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();
    for root in mods_roots {
        for m in discover_mods(root) {
            if !m.manifest.enabled {
                continue;
            }
            for entry in m.manifest.cores {
                if !seen_ids.insert(entry.id.clone()) {
                    continue;
                }
                let raw_so = Path::new(&entry.core_so);
                let so_path = if raw_so.is_absolute() {
                    raw_so.to_path_buf()
                } else {
                    m.root.join(raw_so)
                };
                if so_path.is_file() {
                    out.push(DiscoveredCoreMod {
                        mod_id: m.manifest.id.clone(),
                        mod_root: m.root.clone(),
                        entry,
                        so_path,
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| {
        b.entry
            .priority
            .cmp(&a.entry.priority)
            .then_with(|| a.entry.id.cmp(&b.entry.id))
    });
    out
}

pub fn discover_mods(mods_root: &Path) -> Vec<DiscoveredMod> {
    let Ok(entries) = fs::read_dir(mods_root) else {
        return Vec::new();
    };
    let mut mods = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let manifest_path = dir.join("mod.toml");
        let Ok(raw) = fs::read_to_string(&manifest_path) else {
            continue;
        };
        if let Ok(manifest) = toml::from_str::<ModManifest>(&raw) {
            mods.push(DiscoveredMod {
                root: dir,
                manifest,
            });
        }
    }
    mods.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
    mods
}

/// Discover all available themes: built-in presets + standalone `themes/<dir>/scheme.toml`
/// + enabled Mod theme packs (`mods/<dir>/mod.toml` referencing `scheme_file`),
/// automatically attaching sibling `layout.toml` or `scheme.layout_file` when present.
pub fn discover_themes(themes_root: &Path, mods_root: &Path) -> Vec<LoadedTheme> {
    let mut out = vec![
        LoadedTheme::builtin(ThemeScheme::editorial_dark()),
        LoadedTheme::builtin(ThemeScheme::editorial_paper()),
        LoadedTheme::builtin(ThemeScheme::cover_gallery()),
        LoadedTheme::builtin(ThemeScheme::unslop()),
    ];

    if let Ok(entries) = fs::read_dir(themes_root) {
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            let scheme_path = dir.join("scheme.toml");
            if let Some(loaded) = load_theme_with_layout(&dir, &scheme_path) {
                if let Some(existing) = out.iter_mut().find(|t| t.scheme.id == loaded.scheme.id) {
                    *existing = loaded;
                } else {
                    out.push(loaded);
                }
            }
        }
    }

    for m in discover_mods(mods_root) {
        if !m.manifest.enabled {
            continue;
        }
        if let Some(scheme_rel) = &m.manifest.scheme_file {
            let scheme_path = m.root.join(scheme_rel);
            if let Some(loaded) = load_theme_with_layout(&m.root, &scheme_path) {
                if let Some(existing) = out.iter_mut().find(|t| t.scheme.id == loaded.scheme.id) {
                    *existing = loaded;
                } else {
                    out.push(loaded);
                }
            }
        }
    }

    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyButton {
    Back,
    Home,
    Start,
    Select,
    A,
    B,
    X,
    Y,
    L1,
    R1,
    L2,
    R2,
    L3,
    R3,
    Up,
    Down,
    Left,
    Right,
}

impl HotkeyButton {
    pub const ALL: [HotkeyButton; 18] = [
        Self::Back,
        Self::Home,
        Self::Start,
        Self::Select,
        Self::A,
        Self::B,
        Self::X,
        Self::Y,
        Self::L1,
        Self::R1,
        Self::L2,
        Self::R2,
        Self::L3,
        Self::R3,
        Self::Up,
        Self::Down,
        Self::Left,
        Self::Right,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Back => "BACK",
            Self::Home => "HOME",
            Self::Start => "START",
            Self::Select => "SELECT",
            Self::A => "A",
            Self::B => "B",
            Self::X => "X",
            Self::Y => "Y",
            Self::L1 => "L1",
            Self::R1 => "R1",
            Self::L2 => "L2",
            Self::R2 => "R2",
            Self::L3 => "L3",
            Self::R3 => "R3",
            Self::Up => "上",
            Self::Down => "下",
            Self::Left => "左",
            Self::Right => "右",
        }
    }

    pub fn as_game_button(self) -> Option<GameButton> {
        match self {
            Self::Back | Self::Home => None,
            Self::Start => Some(GameButton::Start),
            Self::Select => Some(GameButton::Select),
            Self::A => Some(GameButton::A),
            Self::B => Some(GameButton::B),
            Self::X => Some(GameButton::X),
            Self::Y => Some(GameButton::Y),
            Self::L1 => Some(GameButton::L1),
            Self::R1 => Some(GameButton::R1),
            Self::L2 => Some(GameButton::L2),
            Self::R2 => Some(GameButton::R2),
            Self::L3 => Some(GameButton::L3),
            Self::R3 => Some(GameButton::R3),
            Self::Up => Some(GameButton::Up),
            Self::Down => Some(GameButton::Down),
            Self::Left => Some(GameButton::Left),
            Self::Right => Some(GameButton::Right),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HotkeyTrigger {
    ShortPress { button: HotkeyButton },
    LongPress { button: HotkeyButton, hold_ms: u64 },
    /// Active continuously while `button` is held down (e.g. Hold R2 = Fast-Forward, Hold L2 = Rewind).
    Hold { button: HotkeyButton },
    /// Triggered when `button` is pressed twice within `window_ms` (e.g. Double-Tap R2 = Lock Fast-Forward).
    DoubleTap { button: HotkeyButton, window_ms: u64 },
    /// Triggered when any button in `HotkeyConfig.modifiers` is held + `key` is pressed.
    ModifierCombo { key: HotkeyButton },
    /// Triggered when one specific `modifier` is held + `key` is pressed.
    Combo { modifier: HotkeyButton, key: HotkeyButton },
    Disabled,
}

impl HotkeyTrigger {
    pub fn primary_button(&self) -> Option<HotkeyButton> {
        match *self {
            Self::ShortPress { button }
            | Self::LongPress { button, .. }
            | Self::Hold { button }
            | Self::DoubleTap { button, .. } => Some(button),
            Self::ModifierCombo { key } | Self::Combo { key, .. } => Some(key),
            Self::Disabled => None,
        }
    }

    pub fn display_label(&self) -> String {
        match *self {
            Self::ShortPress { button } => format!("短按 {}", button.label()),
            Self::LongPress { button, hold_ms } => {
                format!("长按 {} ({:.1}s)", button.label(), hold_ms as f32 / 1000.0)
            }
            Self::Hold { button } => format!("按住 {}", button.label()),
            Self::DoubleTap { button, .. } => format!("双击 {}", button.label()),
            Self::ModifierCombo { key } => format!("引导键 + {}", key.label()),
            Self::Combo { modifier, key } => format!("{} + {}", modifier.label(), key.label()),
            Self::Disabled => "未绑定".to_string(),
        }
    }

    /// Cycle active trigger mode (`Hold` / `DoubleTap` / `ModifierCombo` / `ShortPress`)
    /// while strictly preserving the bound button. `Disabled` stays `Disabled` (press A to bind
    /// a button first, or press Y to clear).
    pub fn cycle_mode(&self, dir: i8) -> Self {
        let Some(btn) = self.primary_button() else {
            return Self::Disabled;
        };
        let modes = [
            Self::Hold { button: btn },
            Self::DoubleTap {
                button: btn,
                window_ms: 320,
            },
            Self::ModifierCombo { key: btn },
            Self::ShortPress { button: btn },
        ];
        let cur_idx = match self {
            Self::Hold { .. } => 0,
            Self::DoubleTap { .. } => 1,
            Self::ModifierCombo { .. } | Self::Combo { .. } => 2,
            Self::ShortPress { .. } | Self::LongPress { .. } => 3,
            Self::Disabled => return Self::Disabled,
        };
        let next = (cur_idx as i32 + dir as i32).rem_euclid(modes.len() as i32) as usize;
        modes[next].clone()
    }
}

fn default_fast_forward_hold() -> HotkeyTrigger {
    HotkeyTrigger::Hold {
        button: HotkeyButton::R2,
    }
}

fn default_fast_forward_toggle() -> HotkeyTrigger {
    HotkeyTrigger::DoubleTap {
        button: HotkeyButton::R2,
        window_ms: 320,
    }
}

fn default_rewind_trigger() -> HotkeyTrigger {
    HotkeyTrigger::Hold {
        button: HotkeyButton::L2,
    }
}

fn default_open_guide_trigger() -> HotkeyTrigger {
    HotkeyTrigger::ModifierCombo {
        key: HotkeyButton::X,
    }
}

fn default_toggle_fps_trigger() -> HotkeyTrigger {
    HotkeyTrigger::ModifierCombo {
        key: HotkeyButton::Y,
    }
}

fn default_shader_panel_trigger() -> HotkeyTrigger {
    HotkeyTrigger::ModifierCombo {
        key: HotkeyButton::A,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    /// Shared hotkey modifier buttons (default: `[Home, Select]` — both active simultaneously).
    /// Any `ModifierCombo { key }` works identically with every modifier listed here.
    pub modifiers: Vec<HotkeyButton>,
    pub back_short_max_ms: u64,
    #[serde(alias = "start_tap_hold_ms")]
    pub modifier_tap_hold_ms: u64,
    pub pause_menu: HotkeyTrigger,
    pub exit_game: HotkeyTrigger,
    pub suspend_home: HotkeyTrigger,
    pub quick_save: HotkeyTrigger,
    pub quick_load: HotkeyTrigger,
    pub slot_prev: HotkeyTrigger,
    pub slot_next: HotkeyTrigger,
    pub aspect_cycle: HotkeyTrigger,
    /// Hold-to-fast-forward trigger (default: Hold R2).
    #[serde(default = "default_fast_forward_hold")]
    pub fast_forward_hold: HotkeyTrigger,
    /// Toggle/lock fast-forward trigger (default: Double-Tap R2).
    #[serde(default = "default_fast_forward_toggle")]
    pub fast_forward: HotkeyTrigger,
    /// Hold-to-rewind trigger (default: Hold L2).
    #[serde(default = "default_rewind_trigger")]
    pub rewind: HotkeyTrigger,
    /// Open strategy guide reader trigger (default: Modifier + X).
    #[serde(default = "default_open_guide_trigger")]
    pub open_guide: HotkeyTrigger,
    /// Toggle FPS overlay trigger (default: Modifier + Y).
    #[serde(default = "default_toggle_fps_trigger")]
    pub toggle_fps: HotkeyTrigger,
    /// Toggle non-pausing live shader & frame-blend overlay (default: Modifier + A).
    #[serde(default = "default_shader_panel_trigger")]
    pub shader_panel: HotkeyTrigger,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            modifiers: vec![HotkeyButton::Home, HotkeyButton::Select],
            back_short_max_ms: 600,
            modifier_tap_hold_ms: 150,
            pause_menu: HotkeyTrigger::ShortPress {
                button: HotkeyButton::Back,
            },
            exit_game: HotkeyTrigger::LongPress {
                button: HotkeyButton::Back,
                hold_ms: 700,
            },
            suspend_home: HotkeyTrigger::ShortPress {
                button: HotkeyButton::Home,
            },
            quick_save: HotkeyTrigger::ModifierCombo {
                key: HotkeyButton::R1,
            },
            quick_load: HotkeyTrigger::ModifierCombo {
                key: HotkeyButton::L1,
            },
            slot_prev: HotkeyTrigger::ModifierCombo {
                key: HotkeyButton::Left,
            },
            slot_next: HotkeyTrigger::ModifierCombo {
                key: HotkeyButton::Right,
            },
            aspect_cycle: HotkeyTrigger::ModifierCombo {
                key: HotkeyButton::Up,
            },
            fast_forward_hold: default_fast_forward_hold(),
            fast_forward: default_fast_forward_toggle(),
            rewind: default_rewind_trigger(),
            open_guide: default_open_guide_trigger(),
            toggle_fps: default_toggle_fps_trigger(),
            shader_panel: default_shader_panel_trigger(),
        }
    }
}

impl HotkeyConfig {
    /// Read one of the two simultaneous hotkey modifier slots (`0` = primary, `1` = secondary).
    pub fn modifier_slot(&self, slot: usize) -> Option<HotkeyButton> {
        self.modifiers.get(slot).copied()
    }

    /// Update one of the two simultaneous hotkey modifier slots while keeping entries deduplicated.
    pub fn set_modifier_slot(&mut self, slot: usize, btn: Option<HotkeyButton>) {
        let mut s0 = self.modifiers.first().copied();
        let mut s1 = self.modifiers.get(1).copied();
        match slot {
            0 => {
                s0 = btn;
                if s0.is_some() && s0 == s1 {
                    s1 = None;
                }
            }
            1 => {
                s1 = btn;
                if s1.is_some() && s1 == s0 {
                    s0 = None;
                }
            }
            _ => return,
        }
        self.modifiers.clear();
        if let Some(b) = s0 {
            self.modifiers.push(b);
        }
        if let Some(b) = s1 {
            if !self.modifiers.contains(&b) {
                self.modifiers.push(b);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LedColorSource {
    #[default]
    FollowPlatform,
    FollowWallpaper,
    Custom,
}

impl LedColorSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FollowPlatform => "follow_platform",
            Self::FollowWallpaper => "follow_wallpaper",
            Self::Custom => "custom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::FollowPlatform => "跟随当前平台",
            Self::FollowWallpaper => "跟随壁纸主色",
            Self::Custom => "固定颜色",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        const ALL: [LedColorSource; 3] = [
            LedColorSource::FollowPlatform,
            LedColorSource::FollowWallpaper,
            LedColorSource::Custom,
        ];
        let idx = ALL.iter().position(|&e| e == self).unwrap_or(0) as i8;
        let next = (idx + if dir >= 0 { 1 } else { -1 }).rem_euclid(ALL.len() as i8) as usize;
        ALL[next]
    }
}

pub fn default_wallpapers_dir() -> PathBuf {
    std::env::var_os("FLUXUI_WALLPAPERS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Wallpapers"))
}

pub fn is_supported_wallpaper_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            let lower = ext.to_ascii_lowercase();
            matches!(lower.as_str(), "png" | "jpg" | "jpeg")
        })
}

pub fn discover_wallpapers(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_supported_wallpaper_ext(p))
        .collect();
    out.sort_by(|a, b| {
        let na = a.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let nb = b.file_name().and_then(|s| s.to_str()).unwrap_or("");
        na.to_ascii_lowercase()
            .cmp(&nb.to_ascii_lowercase())
            .then_with(|| na.cmp(nb))
    });
    out
}

pub fn default_fonts_dir() -> PathBuf {
    std::env::var_os("FLUXUI_FONTS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Fonts"))
}

pub fn is_supported_font_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            let lower = ext.to_ascii_lowercase();
            matches!(lower.as_str(), "ttf" | "otf" | "ttc")
        })
}

pub fn discover_fonts(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_supported_font_ext(p))
        .collect();
    out.sort_by(|a, b| {
        let na = a.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let nb = b.file_name().and_then(|s| s.to_str()).unwrap_or("");
        na.to_ascii_lowercase()
            .cmp(&nb.to_ascii_lowercase())
            .then_with(|| na.cmp(nb))
    });
    out
}

fn default_rewind_buffer_mb() -> u32 {
    48
}

/// Global rewind policy configurable from the Web management UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RewindMode {
    /// Enable automatically on 2D/classic platforms, disable on 3D/heavy-state platforms.
    #[default]
    Auto,
    /// Force enable rewind on all platforms.
    On,
    /// Force disable rewind on all platforms.
    Off,
}

/// Returns `true` for 3D or large-state platforms where per-frame `retro_serialize`
/// can cause frame drops on RK3562, so `RewindMode::Auto` disables rewind by default.
pub fn is_3d_or_heavy_platform(platform_id: &str) -> bool {
    matches!(
        platform_id.trim().to_ascii_lowercase().as_str(),
        "ps1"
            | "psx"
            | "ps2"
            | "psp"
            | "psv"
            | "n64"
            | "nds"
            | "3ds"
            | "dc"
            | "ss"
            | "saturn"
            | "naomi"
            | "atomiswave"
            | "3do"
            | "sega32x"
            | "32x"
            | "jaguar"
            | "gc"
            | "wii"
            | "dos"
            | "scummvm"
            | "pcfx"
    )
}

fn default_sleep_timeout_secs() -> u32 {
    180
}

/// Pocket AIS hardware joystick LED effect style (driven by MCU via `baseos-ledd`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LedEffect {
    #[default]
    Solid,
    Breath,
    Rainbow,
    RainbowBreath,
}

impl LedEffect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Breath => "breath",
            Self::Rainbow => "rainbow",
            Self::RainbowBreath => "rainbow_breath",
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            Self::Solid => 0,
            Self::Breath => 1,
            Self::Rainbow => 2,
            Self::RainbowBreath => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Solid => "常亮",
            Self::Breath => "硬件呼吸",
            Self::Rainbow => "彩虹流光",
            Self::RainbowBreath => "彩虹呼吸",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        const ALL: [LedEffect; 4] = [
            LedEffect::Solid,
            LedEffect::Breath,
            LedEffect::Rainbow,
            LedEffect::RainbowBreath,
        ];
        let idx = ALL.iter().position(|&e| e == self).unwrap_or(0) as i8;
        let next = (idx + if dir >= 0 { 1 } else { -1 }).rem_euclid(ALL.len() as i8) as usize;
        ALL[next]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LedBgmMode {
    #[default]
    Off,
    SinglePulse,
    NeonSpectrum,
}

impl LedBgmMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::SinglePulse => "single_pulse",
            Self::NeonSpectrum => "neon_spectrum",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "关闭",
            Self::SinglePulse => "单色脉动",
            Self::NeonSpectrum => "霓虹频谱",
        }
    }

    pub fn is_active(self) -> bool {
        self != Self::Off
    }

    pub fn cycle(self, dir: i8) -> Self {
        const ALL: [LedBgmMode; 3] = [
            LedBgmMode::Off,
            LedBgmMode::SinglePulse,
            LedBgmMode::NeonSpectrum,
        ];
        let idx = ALL.iter().position(|&e| e == self).unwrap_or(0) as i8;
        let next = (idx + if dir >= 0 { 1 } else { -1 }).rem_euclid(ALL.len() as i8) as usize;
        ALL[next]
    }
}

pub const LED_CUSTOM_COLOR_PRESETS: [(&str, &str); 7] = [
    ("white", "白色"),
    ("cyan", "青色"),
    ("blue", "蓝色"),
    ("red", "红色"),
    ("yellow", "黄色"),
    ("green", "绿色"),
    ("magenta", "紫色"),
];

pub fn normalize_led_custom_color(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "white" | "w" => "white",
        "cyan" | "c" => "cyan",
        "blue" | "b" => "blue",
        "red" | "r" => "red",
        "yellow" | "y" => "yellow",
        "green" | "g" => "green",
        "magenta" | "purple" | "m" => "magenta",
        _ => "white",
    }
}

/// Normalize a per-platform joystick LED color preset, allowing `"rainbow"` in addition to the 7 solid colors.
pub fn normalize_platform_led_color(raw: &str) -> &'static str {
    if raw.trim().eq_ignore_ascii_case("rainbow") {
        "rainbow"
    } else {
        normalize_led_custom_color(raw)
    }
}

pub fn led_custom_color_label(raw: &str) -> &'static str {
    let norm = normalize_led_custom_color(raw);
    LED_CUSTOM_COLOR_PRESETS
        .iter()
        .find(|(k, _)| *k == norm)
        .map(|(_, lbl)| *lbl)
        .unwrap_or("白色")
}

pub fn cycle_led_custom_color(cur: &str, dir: i8) -> &'static str {
    let norm = normalize_led_custom_color(cur);
    let idx = LED_CUSTOM_COLOR_PRESETS
        .iter()
        .position(|(k, _)| *k == norm)
        .unwrap_or(0) as i8;
    let next = (idx + if dir >= 0 { 1 } else { -1 })
        .rem_euclid(LED_CUSTOM_COLOR_PRESETS.len() as i8) as usize;
    LED_CUSTOM_COLOR_PRESETS[next].0
}

fn default_led_custom_color() -> String {
    "white".to_string()
}

fn default_led_brightness() -> u8 {
    3
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DpadDebounceTier {
    #[default]
    Off,
    Light,
    Medium,
    Strong,
}

impl DpadDebounceTier {
    pub fn window_ms(self) -> u64 {
        match self {
            Self::Off => 0,
            Self::Light => 12,
            Self::Medium => 20,
            Self::Strong => 30,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "关闭 (0ms)",
            Self::Light => "轻度 (12ms)",
            Self::Medium => "标准 (20ms)",
            Self::Strong => "强力 (30ms)",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        let all = [Self::Off, Self::Light, Self::Medium, Self::Strong];
        let idx = all.iter().position(|&t| t == self).unwrap_or(0);
        let next = if dir < 0 {
            if idx == 0 { all.len() - 1 } else { idx - 1 }
        } else {
            (idx + 1) % all.len()
        };
        all[next]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerfProfile {
    #[default]
    Auto,
    PowerSave,
    Balanced,
    Performance,
    Max,
}

impl PerfProfile {
    pub const FIXED_TIERS: [PerfProfile; 4] = [
        Self::PowerSave,
        Self::Balanced,
        Self::Performance,
        Self::Max,
    ];

    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "power_save" | "powersave" => Some(Self::PowerSave),
            "balanced" => Some(Self::Balanced),
            "performance" | "perf" => Some(Self::Performance),
            "max" => Some(Self::Max),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::PowerSave => "power_save",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
            Self::Max => "max",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::PowerSave => "省电",
            Self::Balanced => "均衡",
            Self::Performance => "性能",
            Self::Max => "满血",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        let all = [
            Self::Auto,
            Self::PowerSave,
            Self::Balanced,
            Self::Performance,
            Self::Max,
        ];
        let idx = all.iter().position(|&p| p == self).unwrap_or(0);
        let next = if dir < 0 {
            if idx == 0 { all.len() - 1 } else { idx - 1 }
        } else {
            (idx + 1) % all.len()
        };
        all[next]
    }
}

/// Cycle an optional per-platform or per-game performance override:
/// `None <-> PowerSave <-> Balanced <-> Performance <-> Max`.
/// `Some(PerfProfile::Auto)` is treated identically to `None` (follow parent).
pub fn cycle_perf_override(current: Option<PerfProfile>, dir: i8) -> Option<PerfProfile> {
    let cur = match current {
        Some(PerfProfile::Auto) => None,
        other => other,
    };
    let all: [Option<PerfProfile>; 5] = [
        None,
        Some(PerfProfile::PowerSave),
        Some(PerfProfile::Balanced),
        Some(PerfProfile::Performance),
        Some(PerfProfile::Max),
    ];
    let idx = all.iter().position(|&p| p == cur).unwrap_or(0);
    let next = if dir < 0 {
        if idx == 0 { all.len() - 1 } else { idx - 1 }
    } else {
        (idx + 1) % all.len()
    };
    all[next]
}

/// Internal rendering resolution scale for 3D-capable cores.
/// Hierarchy: `game_render_scale > platform_render_scale > X1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderScale {
    #[default]
    Auto,
    X1,
    X2,
    X3,
}

impl RenderScale {
    pub const FIXED_TIERS: [RenderScale; 3] = [Self::X1, Self::X2, Self::X3];

    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "1" | "1x" | "x1" | "native" => Some(Self::X1),
            "2" | "2x" | "x2" => Some(Self::X2),
            "3" | "3x" | "x3" => Some(Self::X3),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::X1 => "x1",
            Self::X2 => "x2",
            Self::X3 => "x3",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::X1 => "1x 原生",
            Self::X2 => "2x 高清",
            Self::X3 => "3x 超清",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::X1 => "1x",
            Self::X2 => "2x",
            Self::X3 => "3x",
        }
    }

    pub fn multiplier(self) -> u8 {
        match self {
            Self::Auto | Self::X1 => 1,
            Self::X2 => 2,
            Self::X3 => 3,
        }
    }
}

/// Cycle an optional per-platform or per-game render scale override:
/// `None <-> X1 <-> X2 <-> X3`. `Some(RenderScale::Auto)` is treated as `None` (follow parent).
pub fn cycle_render_scale_override(current: Option<RenderScale>, dir: i8) -> Option<RenderScale> {
    let cur = match current {
        Some(RenderScale::Auto) => None,
        other => other,
    };
    let all: [Option<RenderScale>; 4] = [
        None,
        Some(RenderScale::X1),
        Some(RenderScale::X2),
        Some(RenderScale::X3),
    ];
    let idx = all.iter().position(|&p| p == cur).unwrap_or(0);
    let next = if dir < 0 {
        if idx == 0 { all.len() - 1 } else { idx - 1 }
    } else {
        (idx + 1) % all.len()
    };
    all[next]
}

/// Return whether `platform_id` supports internal 3D rendering resolution scaling (`1x/2x/3x`).
pub fn platform_supports_render_scale(platform_id: &str) -> bool {
    matches!(
        platform_id.trim().to_ascii_lowercase().as_str(),
        "ps1" | "n64" | "ss" | "dc" | "naomi" | "psp" | "nds"
    )
}

fn default_fast_forward_speed() -> u8 {
    4
}

fn default_bgm_volume() -> u8 {
    55
}

fn default_aspect_mode() -> String {
    "smart_integer".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserPrefs {
    pub theme_id: Option<String>,
    pub font_scale: Option<f32>,
    pub font_file: Option<String>,
    pub silhouette_style: Option<SilhouetteStyle>,
    /// Right-side cover presentation (`framed` = cartridge/disc/arcade frame, `raw` = raw cover).
    #[serde(default)]
    pub cover_presentation: CoverPresentation,
    pub ui_sfx: Option<bool>,
    #[serde(default)]
    pub animation_speed: Option<AnimationSpeed>,
    pub hotkeys: HotkeyConfig,
    pub platform_cores: BTreeMap<String, String>,
    /// Per-game core override keyed by ROM path:
    /// - absent => follow platform core
    /// - `"default"` => force built-in platform core
    /// - `<core_mod_id>` => use the specified Mod core/launcher
    #[serde(default)]
    pub game_cores: BTreeMap<String, String>,
    /// Global default in-game button remap & Turbo profile.
    #[serde(default)]
    pub global_controls: ControlProfile,
    /// Per-game button remap & Turbo overrides keyed by ROM path.
    #[serde(default)]
    pub game_controls: BTreeMap<String, ControlProfile>,
    pub wallpaper: Option<String>,
    /// Optional per-platform wallpaper filename overrides (`platform_id -> wallpaper filename`).
    #[serde(default)]
    pub platform_wallpapers: BTreeMap<String, String>,
    pub wallpaper_dim: Option<f32>,
    /// Accent color source (`follow_platform` / `follow_led` / `custom` / `follow_wallpaper`).
    #[serde(default)]
    pub accent_mode: AccentColorMode,
    /// User-configured custom `#RRGGBB` accent color when `accent_mode == Custom`.
    #[serde(default)]
    pub accent_color: Option<String>,
    /// Whether to show the "最近游玩" tab in the main UI category bar.
    #[serde(default = "default_enabled")]
    pub show_recent_tab: bool,
    /// Last active category tab key (`"all"`, `"recent"`, `"favorite"`, `"handheld"`,
    /// `"cart_console"`, `"disc_console"`, `"arcade"`, `"ports"`) restored on boot.
    #[serde(default)]
    pub last_category: Option<String>,
    /// Last active platform ID (or virtual-tab platform filter ID) restored on boot.
    #[serde(default)]
    pub last_platform_id: Option<String>,
    pub led_color_source: LedColorSource,
    #[serde(default = "default_led_custom_color")]
    pub led_custom_color: String,
    /// Per-LED-color UI accent hex overrides (`"white"|"cyan"|"blue"|"red"|"yellow"|"green"|"magenta" -> "#RRGGBB"`)
    /// for calibrating screen accent colors against Pocket AIS physical joystick LED optics.
    #[serde(default)]
    pub led_preset_hex_overrides: BTreeMap<String, String>,
    /// Per-platform UI accent hex overrides (`platform_id -> "#RRGGBB"`).
    #[serde(default)]
    pub platform_theme_colors: BTreeMap<String, String>,
    /// Per-platform joystick LED preset overrides (`platform_id -> "cyan"|"blue"|...`).
    #[serde(default)]
    pub platform_led_colors: BTreeMap<String, String>,
    pub video_filter: VideoFilter,
    pub platform_filters: BTreeMap<String, VideoFilter>,
    #[serde(default)]
    pub frame_blend: FrameBlend,
    #[serde(default)]
    pub platform_frame_blends: BTreeMap<String, FrameBlend>,
    #[serde(default = "default_enabled")]
    pub bezel_enabled: bool,
    /// Optional per-platform bezel selection (`platform_id -> "off"` or `.png` filename inside `Bezels/<platform_id>/`).
    #[serde(default)]
    pub platform_bezels: BTreeMap<String, String>,
    #[serde(default = "default_enabled")]
    pub reflective_bezel: bool,
    pub show_fps: bool,
    /// Rewind policy (`auto` = 2D on / 3D off, `on` = always on, `off` = always off).
    #[serde(default)]
    pub rewind_mode: RewindMode,
    /// Legacy boolean kept for backward compatibility with older `user.toml` files.
    pub rewind_enabled: bool,
    #[serde(default = "default_rewind_buffer_mb")]
    pub rewind_buffer_mb: u32,
    pub brightness_pct: Option<u8>,
    #[serde(default = "default_sleep_timeout_secs")]
    pub sleep_timeout_secs: u32,
    #[serde(default = "default_enabled")]
    pub led_enabled: bool,
    #[serde(default)]
    pub led_off_in_game: bool,
    #[serde(default = "default_led_brightness")]
    pub led_brightness: u8,
    #[serde(default)]
    pub led_effect: LedEffect,
    #[serde(default)]
    pub led_bgm_mode: LedBgmMode,
    #[serde(default)]
    pub dpad_debounce: DpadDebounceTier,
    #[serde(default)]
    pub trigger_digital: bool,
    #[serde(default)]
    pub perf_profile: PerfProfile,
    #[serde(default)]
    pub platform_perf: BTreeMap<String, PerfProfile>,
    #[serde(default)]
    pub game_perf: BTreeMap<String, PerfProfile>,
    #[serde(default)]
    pub platform_render_scale: BTreeMap<String, RenderScale>,
    #[serde(default)]
    pub game_render_scale: BTreeMap<String, RenderScale>,
    #[serde(default)]
    pub game_tate_mode: BTreeMap<String, bool>,
    #[serde(default = "default_fast_forward_speed")]
    pub fast_forward_speed: u8,
    #[serde(default)]
    pub bgm_enabled: bool,
    #[serde(default = "default_bgm_volume")]
    pub bgm_volume: u8,
    #[serde(default = "default_aspect_mode")]
    pub aspect_mode: String,
    #[serde(default)]
    pub platform_aspect: BTreeMap<String, String>,
    #[serde(default)]
    pub browse_mode: BrowseMode,
    #[serde(default)]
    pub display_color: DisplayColorPrefs,
    /// Optional user override for the GPU dynamic background shader (`None` = auto/default Aurora).
    #[serde(default)]
    pub dynamic_bg_shader: Option<BgShaderPreset>,
    /// Automatically switch the RK3562 LCD refresh rate to match each game/platform's
    /// native FPS (50 / 59.727 / 60.098 Hz, etc.) via `/sys/kernel/baseos_panel/`.
    #[serde(default = "default_enabled")]
    pub auto_refresh_rate: bool,
    /// PWM fan mode, multi-preset custom profiles, perf matching, and per-platform overrides.
    #[serde(default)]
    pub fan: FanPrefs,
    /// Boot directly into the last running game when power was cut in-game (no prompt/delay).
    #[serde(default = "default_enabled")]
    pub fast_resume: bool,
    /// Automatically load `resume.state` (or RetroArch `.state.auto`) when launching a game.
    #[serde(default = "default_enabled")]
    pub auto_load_state: bool,
    /// Per-platform override for `auto_load_state`.
    #[serde(default)]
    pub platform_auto_load: BTreeMap<String, bool>,
    /// Automatically save `resume.state` (or RetroArch `.state.auto`) when exiting a game.
    #[serde(default = "default_enabled")]
    pub auto_save_state: bool,
    /// Per-platform override for `auto_save_state`.
    #[serde(default)]
    pub platform_auto_save: BTreeMap<String, bool>,
    /// Enable SMB file sharing (port 445, reusing eMMC `smbd`). Default `true`.
    #[serde(default = "default_enabled")]
    pub smb_enabled: bool,
    /// Enable embedded pure-Rust FTP server (port 21, fallback 2121). Default `true`.
    #[serde(default = "default_enabled")]
    pub ftp_enabled: bool,
    /// Enable SSH server (port 22, reusing BaseOS `dropbear`). Default `false`.
    #[serde(default)]
    pub ssh_enabled: bool,
    /// Play authentic console BIOS boot animation before launching games (when BIOS is present).
    #[serde(default)]
    pub bios_boot_anim: bool,
    /// Optional per-platform BIOS file override (`platform_id -> relative path in Bios/`).
    #[serde(default)]
    pub platform_bios_files: BTreeMap<String, String>,
}

impl Default for UserPrefs {
    fn default() -> Self {
        Self {
            theme_id: None,
            font_scale: None,
            font_file: None,
            silhouette_style: None,
            cover_presentation: CoverPresentation::Framed,
            ui_sfx: None,
            animation_speed: None,
            hotkeys: HotkeyConfig::default(),
            platform_cores: BTreeMap::new(),
            game_cores: BTreeMap::new(),
            global_controls: ControlProfile::default(),
            game_controls: BTreeMap::new(),
            wallpaper: None,
            platform_wallpapers: BTreeMap::new(),
            wallpaper_dim: None,
            accent_mode: AccentColorMode::FollowPlatform,
            accent_color: None,
            show_recent_tab: true,
            last_category: None,
            last_platform_id: None,
            led_color_source: LedColorSource::default(),
            led_custom_color: default_led_custom_color(),
            led_preset_hex_overrides: BTreeMap::new(),
            platform_theme_colors: BTreeMap::new(),
            platform_led_colors: BTreeMap::new(),
            video_filter: VideoFilter::default(),
            platform_filters: BTreeMap::new(),
            frame_blend: FrameBlend::default(),
            platform_frame_blends: BTreeMap::new(),
            bezel_enabled: true,
            platform_bezels: BTreeMap::new(),
            reflective_bezel: true,
            show_fps: false,
            rewind_mode: RewindMode::Auto,
            rewind_enabled: false,
            rewind_buffer_mb: default_rewind_buffer_mb(),
            brightness_pct: None,
            sleep_timeout_secs: 180,
            led_enabled: true,
            led_off_in_game: false,
            led_brightness: 3,
            led_effect: LedEffect::Solid,
            led_bgm_mode: LedBgmMode::Off,
            dpad_debounce: DpadDebounceTier::Off,
            trigger_digital: false,
            perf_profile: PerfProfile::Auto,
            platform_perf: BTreeMap::new(),
            game_perf: BTreeMap::new(),
            platform_render_scale: BTreeMap::new(),
            game_render_scale: BTreeMap::new(),
            game_tate_mode: BTreeMap::new(),
            fast_forward_speed: default_fast_forward_speed(),
            bgm_enabled: false,
            bgm_volume: default_bgm_volume(),
            aspect_mode: default_aspect_mode(),
            platform_aspect: BTreeMap::new(),
            browse_mode: BrowseMode::Flat,
            display_color: DisplayColorPrefs::default(),
            dynamic_bg_shader: None,
            auto_refresh_rate: true,
            fan: FanPrefs::default(),
            fast_resume: true,
            auto_load_state: true,
            platform_auto_load: BTreeMap::new(),
            auto_save_state: true,
            platform_auto_save: BTreeMap::new(),
            smb_enabled: true,
            ftp_enabled: true,
            ssh_enabled: false,
            bios_boot_anim: false,
            platform_bios_files: BTreeMap::new(),
        }
    }
}

/// Built-in per-platform default performance profile when global mode is `Auto`
/// and the user has not set a manual `game_perf` or `platform_perf` override.
pub fn default_platform_perf(platform_id: &str) -> PerfProfile {
    match platform_id.trim().to_ascii_lowercase().as_str() {
        "psp" | "dc" | "ss" | "saturn" | "n64" | "naomi" | "atomiswave" | "ps2" | "3ds" | "gc"
        | "wii" => PerfProfile::Performance,
        "gb" | "gbc" | "gba" | "fc" | "nes" | "md" | "genesis" | "pce" | "gg" | "sms" | "ngp"
        | "ngpc" | "ws" | "wsc" | "lynx" | "atari2600" | "atari7800" | "coleco" | "msx"
        | "poke" | "pico8" | "tic80" | "supervision" => PerfProfile::PowerSave,
        _ => PerfProfile::Balanced,
    }
}

impl UserPrefs {
    pub const FONT_SCALE_PRESETS: [f32; 3] = [0.90, 1.00, 1.12];
    pub const SLEEP_TIMEOUT_PRESETS: [u32; 5] = [0, 60, 180, 300, 600];
    pub const FAST_FORWARD_SPEED_PRESETS: [u8; 4] = [2, 3, 4, 6];

    pub fn effective_wallpaper_dim(&self) -> f32 {
        self.wallpaper_dim.unwrap_or(0.62).clamp(0.0, 0.85)
    }

    /// Resolve effective custom wallpaper spec for `platform_id`:
    /// `platform_wallpapers[platform_id]` > global `wallpaper` > `None` (built-in default).
    pub fn effective_wallpaper_for(&self, platform_id: Option<&str>) -> Option<&str> {
        if let Some(pid) = platform_id.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(val) = self
                .platform_wallpapers
                .get(pid)
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(val);
            }
            for (k, v) in &self.platform_wallpapers {
                let trimmed = v.trim();
                if !trimmed.is_empty() && k.trim().eq_ignore_ascii_case(pid) {
                    return Some(trimmed);
                }
            }
        }
        self.wallpaper
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn normalized_accent_hex(&self) -> Option<String> {
        self.accent_color.as_deref().and_then(normalize_hex_color)
    }

    pub fn effective_video_filter(&self, platform_id: &str) -> VideoFilter {
        self.platform_filters
            .get(platform_id)
            .copied()
            .unwrap_or(self.video_filter)
    }

    pub fn effective_frame_blend(&self, platform_id: &str) -> FrameBlend {
        self.platform_frame_blends
            .get(platform_id)
            .copied()
            .unwrap_or(self.frame_blend)
    }

    /// Resolve per-platform bezel override (`None` = auto, `Some("off")` = disabled for platform,
    /// `Some("<filename>.png")` = specific bezel file inside `Bezels/<platform_id>/`).
    pub fn effective_platform_bezel(&self, platform_id: &str) -> Option<&str> {
        let pid = platform_id.trim();
        if pid.is_empty() {
            return None;
        }
        if let Some(val) = self
            .platform_bezels
            .get(pid)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val);
        }
        for (k, v) in &self.platform_bezels {
            let trimmed = v.trim();
            if !trimmed.is_empty() && k.trim().eq_ignore_ascii_case(pid) {
                return Some(trimmed);
            }
        }
        None
    }

    /// Resolve optional per-platform selected BIOS relative path (case-insensitive platform lookup).
    pub fn effective_platform_bios_file(&self, platform_id: &str) -> Option<&str> {
        let pid = platform_id.trim();
        if pid.is_empty() {
            return None;
        }
        if let Some(val) = self
            .platform_bios_files
            .get(pid)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        {
            return Some(val);
        }
        for (k, v) in &self.platform_bios_files {
            let trimmed = v.trim();
            if !trimmed.is_empty()
                && !trimmed.eq_ignore_ascii_case("auto")
                && k.trim().eq_ignore_ascii_case(pid)
            {
                return Some(trimmed);
            }
        }
        None
    }

    pub fn effective_aspect_mode_str(&self, platform_id: &str) -> &str {
        self.platform_aspect
            .get(platform_id)
            .map(String::as_str)
            .unwrap_or(self.aspect_mode.as_str())
    }

    pub fn effective_auto_load_state(&self, platform_id: &str) -> bool {
        self.platform_auto_load
            .get(platform_id)
            .copied()
            .unwrap_or(self.auto_load_state)
    }

    pub fn effective_auto_save_state(&self, platform_id: &str) -> bool {
        self.platform_auto_save
            .get(platform_id)
            .copied()
            .unwrap_or(self.auto_save_state)
    }

    pub fn effective_rewind_enabled(&self, platform_id: &str) -> bool {
        match self.rewind_mode {
            RewindMode::Auto => !is_3d_or_heavy_platform(platform_id),
            RewindMode::On => true,
            RewindMode::Off => false,
        }
    }

    pub fn effective_rewind_buffer_mb(&self) -> u32 {
        self.rewind_buffer_mb.clamp(16, 128)
    }

    pub fn effective_brightness_pct(&self) -> u8 {
        self.brightness_pct.unwrap_or(80).clamp(5, 100)
    }

    pub fn effective_led_brightness(&self) -> u8 {
        self.led_brightness.clamp(1, 4)
    }

    pub fn effective_led_custom_color(&self) -> &'static str {
        normalize_led_custom_color(&self.led_custom_color)
    }

    /// Resolve UI accent hex for a hardware LED preset color, honoring user calibration overrides.
    pub fn effective_led_preset_hex(&self, color: &str, default_hex: &str) -> String {
        let key = normalize_led_custom_color(color);
        if let Some(raw) = self.led_preset_hex_overrides.get(key) {
            if let Some(norm) = normalize_hex_color(raw) {
                return norm;
            }
        }
        for (k, v) in &self.led_preset_hex_overrides {
            if normalize_led_custom_color(k) == key {
                if let Some(norm) = normalize_hex_color(v) {
                    return norm;
                }
            }
        }
        default_hex.to_string()
    }

    pub fn normalized_led_preset_hex_overrides(&self) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for (k, v) in &self.led_preset_hex_overrides {
            if let Some(hex) = normalize_hex_color(v) {
                out.insert(normalize_led_custom_color(k).to_string(), hex);
            }
        }
        out
    }

    /// Resolve per-platform UI accent hex (`#RRGGBB`), honoring user overrides in `UserPrefs`.
    pub fn effective_platform_theme_color(&self, platform_id: &str, default_hex: &str) -> String {
        if let Some(raw) = self.platform_theme_colors.get(platform_id) {
            if let Some(norm) = normalize_hex_color(raw) {
                return norm;
            }
        }
        for (k, v) in &self.platform_theme_colors {
            if k.eq_ignore_ascii_case(platform_id) {
                if let Some(norm) = normalize_hex_color(v) {
                    return norm;
                }
            }
        }
        normalize_hex_color(default_hex).unwrap_or_else(|| default_hex.to_string())
    }

    /// Resolve per-platform joystick LED preset color, honoring user overrides in `UserPrefs` (supports `"rainbow"`).
    pub fn effective_platform_led_color(&self, platform_id: &str, default_led: &str) -> String {
        if let Some(raw) = self.platform_led_colors.get(platform_id) {
            return normalize_platform_led_color(raw).to_string();
        }
        for (k, v) in &self.platform_led_colors {
            if k.eq_ignore_ascii_case(platform_id) {
                return normalize_platform_led_color(v).to_string();
            }
        }
        normalize_platform_led_color(default_led).to_string()
    }

    /// Look up a non-`Auto` per-platform performance override (case-insensitive).
    pub fn platform_perf_override(&self, platform_id: &str) -> Option<PerfProfile> {
        if let Some(&ov) = self.platform_perf.get(platform_id) {
            if ov != PerfProfile::Auto {
                return Some(ov);
            }
        }
        let lower = platform_id.trim().to_ascii_lowercase();
        if lower != platform_id {
            if let Some(&ov) = self.platform_perf.get(&lower) {
                if ov != PerfProfile::Auto {
                    return Some(ov);
                }
            }
        }
        None
    }

    /// Look up a non-`Auto` per-game performance override.
    pub fn game_perf_override(&self, rom_path: &str) -> Option<PerfProfile> {
        self.game_perf
            .get(rom_path)
            .copied()
            .filter(|&p| p != PerfProfile::Auto)
    }

    /// Resolve effective in-game performance profile with strict 3-level precedence:
    /// 1. User per-game override (`user.toml` `game_perf[rom_path]`, ignoring `Auto`)
    /// 2. User per-platform override (`user.toml` `platform_perf[platform_id]`, ignoring `Auto`)
    /// 3. If global `perf_profile == Auto`: Mod/custom `PlatformDef.perf_profile` → built-in `default_platform_perf(platform_id)`
    /// 4. Else fixed global `perf_profile` (`PowerSave` / `Balanced` / `Performance` / `Max`)
    pub fn effective_perf_profile_for_game(
        &self,
        platform_id: &str,
        rom_path: Option<&str>,
        platform_default: Option<PerfProfile>,
    ) -> PerfProfile {
        if let Some(rp) = rom_path {
            if let Some(ov) = self.game_perf_override(rp) {
                return ov;
            }
        }
        if let Some(ov) = self.platform_perf_override(platform_id) {
            return ov;
        }
        if self.perf_profile == PerfProfile::Auto {
            platform_default
                .filter(|&p| p != PerfProfile::Auto)
                .unwrap_or_else(|| default_platform_perf(platform_id))
        } else {
            self.perf_profile
        }
    }

    /// Resolve effective performance profile for `platform_id` with an optional Mod/custom-platform
    /// default hint (`PlatformDef.perf_profile`).
    pub fn effective_perf_profile_with_hint(
        &self,
        platform_id: &str,
        platform_default: Option<PerfProfile>,
    ) -> PerfProfile {
        self.effective_perf_profile_for_game(platform_id, None, platform_default)
    }

    pub fn effective_perf_profile(&self, platform_id: &str) -> PerfProfile {
        self.effective_perf_profile_with_hint(platform_id, None)
    }

    /// Look up a non-`Auto` per-platform render scale override (case-insensitive).
    pub fn platform_render_scale_override(&self, platform_id: &str) -> Option<RenderScale> {
        if let Some(&ov) = self.platform_render_scale.get(platform_id) {
            if ov != RenderScale::Auto {
                return Some(ov);
            }
        }
        let lower = platform_id.trim().to_ascii_lowercase();
        if lower != platform_id {
            if let Some(&ov) = self.platform_render_scale.get(&lower) {
                if ov != RenderScale::Auto {
                    return Some(ov);
                }
            }
        }
        None
    }

    /// Look up a non-`Auto` per-game render scale override.
    pub fn game_render_scale_override(&self, rom_path: &str) -> Option<RenderScale> {
        self.game_render_scale
            .get(rom_path)
            .copied()
            .filter(|&s| s != RenderScale::Auto)
    }

    pub fn is_game_tate(&self, rom_path: &str) -> bool {
        self.game_tate_mode.get(rom_path).copied().unwrap_or(false)
    }

    pub fn set_game_tate(&mut self, rom_path: &str, enabled: bool) {
        if enabled {
            self.game_tate_mode.insert(rom_path.to_string(), true);
        } else {
            self.game_tate_mode.remove(rom_path);
        }
    }

    /// Control profile storage key isolating TATE (vertical) remaps from horizontal mode.
    pub fn control_profile_key(rom_path: &str, tate_mode: bool) -> String {
        if tate_mode {
            format!("{rom_path}#tate")
        } else {
            rom_path.to_string()
        }
    }

    /// Resolve effective internal render scale (`X1` / `X2` / `X3`):
    /// `game_render_scale > platform_render_scale > X1`.
    pub fn effective_render_scale(
        &self,
        platform_id: &str,
        rom_path: Option<&str>,
    ) -> RenderScale {
        if let Some(rp) = rom_path {
            if let Some(ov) = self.game_render_scale_override(rp) {
                return ov;
            }
        }
        if let Some(ov) = self.platform_render_scale_override(platform_id) {
            return ov;
        }
        RenderScale::X1
    }

    /// Resolve and evaluate target PWM fan duty (`0..=100`) with stop-spin hysteresis and optional
    /// Mod/custom-platform `perf_profile` hint.
    /// When in menu (`active_platform = None`), always resolves effective perf to `PowerSave`
    /// to keep FluxUI cool and match `hwctrl`.
    pub fn evaluate_fan_for_with_hint(
        &self,
        active_platform: Option<&str>,
        platform_default_perf: Option<PerfProfile>,
        soc_temp_c: Option<f32>,
        was_running: bool,
    ) -> (u8, ResolvedFanTarget) {
        let eff_perf = match active_platform {
            Some(pid) if !pid.trim().is_empty() => {
                self.effective_perf_profile_with_hint(pid, platform_default_perf)
            }
            _ => PerfProfile::PowerSave,
        };
        self.fan.evaluate_duty_pct_for_with_hysteresis(
            active_platform,
            eff_perf,
            soc_temp_c,
            was_running,
        )
    }

    /// Resolve and evaluate target PWM fan duty (`0..=100`) with stop-spin hysteresis for the
    /// current context (`active_platform = Some(id)` while in-game, `None` while in FluxUI menu).
    pub fn evaluate_fan_for_with_hysteresis(
        &self,
        active_platform: Option<&str>,
        soc_temp_c: Option<f32>,
        was_running: bool,
    ) -> (u8, ResolvedFanTarget) {
        self.evaluate_fan_for_with_hint(active_platform, None, soc_temp_c, was_running)
    }

    /// Resolve and evaluate target PWM fan duty (`0..=100`) for the current context
    /// (`active_platform = Some(id)` while in-game, `None` while in the FluxUI menu).
    pub fn evaluate_fan_for(
        &self,
        active_platform: Option<&str>,
        soc_temp_c: Option<f32>,
    ) -> (u8, ResolvedFanTarget) {
        self.evaluate_fan_for_with_hysteresis(active_platform, soc_temp_c, false)
    }

    pub fn clamp_fast_forward_speed(speed: u8) -> u8 {
        match speed {
            0..=2 => 2,
            3 => 3,
            4..=5 => 4,
            _ => 6,
        }
    }

    pub fn effective_fast_forward_speed(&self) -> u8 {
        Self::clamp_fast_forward_speed(self.fast_forward_speed)
    }

    pub fn cycle_fast_forward_speed(&mut self, delta: i32) -> u8 {
        let cur = self.effective_fast_forward_speed();
        let idx = Self::FAST_FORWARD_SPEED_PRESETS
            .iter()
            .position(|&s| s == cur)
            .unwrap_or(2);
        let len = Self::FAST_FORWARD_SPEED_PRESETS.len() as i32;
        let next = (idx as i32 + delta).rem_euclid(len) as usize;
        let val = Self::FAST_FORWARD_SPEED_PRESETS[next];
        self.fast_forward_speed = val;
        val
    }

    pub fn effective_bgm_volume(&self) -> u8 {
        self.bgm_volume.min(100)
    }

    /// Resolve effective control profile (per-game override takes precedence over global).
    pub fn effective_control_profile(&self, rom_path: &str) -> &ControlProfile {
        self.game_controls
            .get(rom_path)
            .unwrap_or(&self.global_controls)
    }

    /// Migrate a per-game core override entry when its ROM file is renamed on disk.
    pub fn rename_game_core_key(&mut self, old_path: &str, new_path: &str) -> bool {
        if old_path == new_path {
            return false;
        }
        if let Some(val) = self.game_cores.remove(old_path) {
            self.game_cores.insert(new_path.to_string(), val);
            true
        } else {
            false
        }
    }

    /// Migrate a per-game control/remap profile when its ROM file is renamed on disk.
    pub fn rename_game_controls_key(&mut self, old_path: &str, new_path: &str) -> bool {
        if old_path == new_path {
            return false;
        }
        if let Some(val) = self.game_controls.remove(old_path) {
            self.game_controls.insert(new_path.to_string(), val);
            true
        } else {
            false
        }
    }

    /// Migrate a per-game performance override when its ROM file is renamed on disk.
    pub fn rename_game_perf_key(&mut self, old_path: &str, new_path: &str) -> bool {
        if old_path == new_path {
            return false;
        }
        if let Some(val) = self.game_perf.remove(old_path) {
            self.game_perf.insert(new_path.to_string(), val);
            true
        } else {
            false
        }
    }

    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|raw| toml::from_str::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create prefs dir {}: {e}", parent.display()))?;
        }
        let raw = toml::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize user prefs: {e}"))?;
        fs::write(path, raw)
            .map_err(|e| format!("failed to write user prefs {}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discover_themes_loads_external_layout_toml_and_safe_assets() {
        let root = std::env::temp_dir().join(format!(
            "fluxui_theme_layout_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let themes_dir = root.join("themes");
        let mods_dir = root.join("mods");
        let custom_dir = themes_dir.join("retro-wall");
        fs::create_dir_all(custom_dir.join("assets")).unwrap();
        fs::create_dir_all(&mods_dir).unwrap();
        fs::write(custom_dir.join("assets/frame.png"), b"\x89PNG").unwrap();
        fs::write(
            custom_dir.join("scheme.toml"),
            r##"
id = "retro-wall"
name = "Retro Wall"
variant = "dark"
"##,
        )
        .unwrap();
        fs::write(
            custom_dir.join("layout.toml"),
            r##"
version = 1
base_width = 1024
base_height = 768

[[elements]]
type = "game_list"
rect = [32, 80, 960, 600]
list_style = "grid"
columns = 4
rows = 2
"##,
        )
        .unwrap();

        let themes = discover_themes(&themes_dir, &mods_dir);
        assert!(themes.iter().any(|t| t.scheme.id == "cover-gallery" && t.scheme.layout.is_some()));
        assert!(themes.iter().any(|t| t.scheme.id == "unslop" && t.scheme.layout.is_some()));
        let custom = themes
            .iter()
            .find(|t| t.scheme.id == "retro-wall")
            .expect("custom theme discovered");
        let layout = custom.scheme.layout.as_ref().expect("sibling layout.toml attached");
        assert_eq!(layout.elements.len(), 1);
        assert_eq!(layout.elements[0].list_style, ListStyle::Grid);
        assert!(custom.resolve_asset_path("assets/frame.png").is_some());
        assert!(custom.resolve_asset_path("../scheme.toml").is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unslop_builtin_matches_bundled_theme_pack() {
        let builtin = ThemeScheme::unslop();
        assert_eq!(builtin.id, "unslop");
        assert_eq!(builtin.name, "Atelier Unslop");
        assert_eq!(builtin.variant, ThemeVariant::Dark);
        assert_eq!(builtin.ambient_glow, 0.0);
        assert_eq!(builtin.silhouette_style, SilhouetteStyle::Minimal);
        assert!(builtin.layout.is_some());

        let scheme_toml = include_str!("../../../themes/unslop/scheme.toml");
        let layout_toml = include_str!("../../../themes/unslop/layout.toml");
        let parsed_scheme: ThemeScheme =
            toml::from_str(scheme_toml).expect("themes/unslop/scheme.toml must parse");
        let parsed_layout: ThemeLayout =
            toml::from_str(layout_toml).expect("themes/unslop/layout.toml must parse");

        assert_eq!(parsed_scheme.id, builtin.id);
        assert_eq!(parsed_scheme.name, builtin.name);
        assert_eq!(parsed_scheme.author, builtin.author);
        assert_eq!(parsed_scheme.bg_color, builtin.bg_color);
        assert_eq!(parsed_scheme.bg_bottom, builtin.bg_bottom);
        assert_eq!(parsed_scheme.panel_color, builtin.panel_color);
        assert_eq!(parsed_scheme.surface_color, builtin.surface_color);
        assert_eq!(parsed_scheme.card_color, builtin.card_color);
        assert_eq!(parsed_scheme.accent_color, builtin.accent_color);
        assert_eq!(parsed_scheme.text_primary, builtin.text_primary);
        assert_eq!(parsed_scheme.text_muted, builtin.text_muted);
        assert_eq!(parsed_scheme.badge_bg, builtin.badge_bg);
        assert_eq!(parsed_scheme.badge_text, builtin.badge_text);
        assert_eq!(parsed_scheme.divider_color, builtin.divider_color);
        assert_eq!(parsed_scheme.ambient_glow, builtin.ambient_glow);
        assert_eq!(parsed_scheme.shadow_strength, builtin.shadow_strength);
        assert_eq!(parsed_scheme.hairline_alpha, builtin.hairline_alpha);
        assert_eq!(parsed_scheme.card_radius, builtin.card_radius);
        assert_eq!(parsed_scheme.item_radius, builtin.item_radius);
        assert_eq!(parsed_scheme.silhouette_style, builtin.silhouette_style);
        assert_eq!(parsed_scheme.motion, builtin.motion);
        assert_eq!(parsed_scheme.overlay, builtin.overlay);
        assert_eq!(parsed_scheme.osd, builtin.osd);
        assert_eq!(parsed_scheme.dialog, builtin.dialog);
        assert_eq!(parsed_scheme.background, builtin.background);
        assert_eq!(Some(parsed_layout), builtin.layout);
    }

    #[test]
    fn accent_color_mode_hex_normalization_and_wallpaper_dim_default() {
        let mut prefs = UserPrefs::default();
        assert_eq!(prefs.accent_mode, AccentColorMode::FollowPlatform);
        assert_eq!(prefs.accent_color, None);
        assert_eq!(prefs.cover_presentation, CoverPresentation::Framed);
        assert_eq!(CoverPresentation::Framed.toggle(), CoverPresentation::Raw);
        assert!(prefs.show_recent_tab);
        assert!((prefs.effective_wallpaper_dim() - 0.62).abs() < f32::EPSILON);

        assert_eq!(normalize_hex_color("#38bdf8").as_deref(), Some("#38BDF8"));
        assert_eq!(normalize_hex_color("f43f5e").as_deref(), Some("#F43F5E"));
        assert_eq!(normalize_hex_color("#0af").as_deref(), Some("#00AAFF"));
        assert_eq!(normalize_hex_color("not-a-hex"), None);
        assert_eq!(normalize_hex_color("#12345"), None);

        prefs.accent_mode = AccentColorMode::Custom;
        prefs.accent_color = Some(" #10b981 ".into());
        assert_eq!(prefs.normalized_accent_hex().as_deref(), Some("#10B981"));
        assert_eq!(AccentColorMode::FollowPlatform.cycle(1), AccentColorMode::FollowLed);
        assert_eq!(AccentColorMode::FollowLed.cycle(1), AccentColorMode::Custom);
        assert_eq!(AccentColorMode::Custom.cycle(1), AccentColorMode::FollowWallpaper);
        assert_eq!(AccentColorMode::FollowWallpaper.cycle(1), AccentColorMode::FollowPlatform);

        prefs.wallpaper = Some("global.jpg".into());
        prefs.platform_wallpapers.insert("gba".into(), "gba_bg.png".into());
        assert_eq!(prefs.effective_wallpaper_for(Some("gba")), Some("gba_bg.png"));
        assert_eq!(prefs.effective_wallpaper_for(Some("GBA")), Some("gba_bg.png"));
        assert_eq!(prefs.effective_wallpaper_for(Some("ps1")), Some("global.jpg"));
        assert_eq!(prefs.effective_wallpaper_for(None), Some("global.jpg"));

        prefs.platform_bezels.insert("gba".into(), "sp_dark.png".into());
        assert_eq!(prefs.effective_platform_bezel("gba"), Some("sp_dark.png"));
        assert_eq!(prefs.effective_platform_bezel("GBA"), Some("sp_dark.png"));
        assert_eq!(prefs.effective_platform_bezel("ps1"), None);
    }

    #[test]
    fn parses_partial_mod_scheme_with_defaults() {
        let raw = r##"
id = "custom-mint"
name = "Mint Pocket"
variant = "light"
bg_color = "#F1F7F4"
accent_color = "#10B981"
list_ratio = 0.44
"##;
        let scheme: ThemeScheme = toml::from_str(raw).expect("scheme should parse");
        assert_eq!(scheme.id, "custom-mint");
        assert_eq!(scheme.variant, ThemeVariant::Light);
        assert_eq!(scheme.visible_rows, 6);
        assert!((scheme.font_scale - 1.0).abs() < f32::EPSILON);
        assert_eq!(scheme.silhouette_style, SilhouetteStyle::Tactile);
        assert!(scheme.silhouette_palette.is_empty());
        assert!(scheme.show_status_bar);
        assert!(scheme.ui_sfx);
        assert!(scheme.bgm_file.is_none());
        assert!(scheme.layout.is_none());
    }

    #[test]
    fn parses_silhouette_style_and_palette_overrides() {
        let raw = r##"
id = "cyber-neon"
name = "Cyber Neon"
variant = "dark"
silhouette_style = "retro_neon"
silhouette_shell_color = "#090D16"
silhouette_label_color = "#111827"
silhouette_accent_color = "#F472B6"

[silhouette_palette]
gba = "#818CF8"
PS1 = "#22D3EE"
"##;
        let scheme: ThemeScheme = toml::from_str(raw).expect("scheme should parse");
        assert_eq!(scheme.silhouette_style, SilhouetteStyle::RetroNeon);
        assert_eq!(scheme.silhouette_shell_color.as_deref(), Some("#090D16"));
        assert_eq!(scheme.silhouette_label_color.as_deref(), Some("#111827"));
        assert_eq!(scheme.resolve_silhouette_accent("gba", "#111111"), "#818CF8");
        assert_eq!(scheme.resolve_silhouette_accent("ps1", "#111111"), "#22D3EE");
        assert_eq!(scheme.resolve_silhouette_accent("sfc", "#111111"), "#F472B6");

        let default_dark = ThemeScheme::editorial_dark();
        assert_eq!(default_dark.silhouette_style, SilhouetteStyle::Tactile);
        assert_eq!(default_dark.resolve_silhouette_accent("sfc", "#A855F7"), "#A855F7");
        assert_eq!(ThemeScheme::editorial_paper().silhouette_style, SilhouetteStyle::PaperPrint);
        assert_eq!(SilhouetteStyle::Tactile.cycle(1), SilhouetteStyle::Minimal);
        assert_eq!(SilhouetteStyle::Tactile.cycle(-1), SilhouetteStyle::PaperPrint);
    }

    #[test]
    fn clamped_font_scale_respects_safe_bounds() {
        let mut s = ThemeScheme::default();
        s.font_scale = 0.5;
        assert!((s.clamped_font_scale() - 0.80).abs() < f32::EPSILON);
        s.font_scale = 2.0;
        assert!((s.clamped_font_scale() - 1.60).abs() < f32::EPSILON);
        s.font_scale = 1.1;
        assert_eq!(s.scaled_font(20), 22);
    }

    #[test]
    fn roundtrips_user_prefs_toml() {
        let dir = std::env::temp_dir().join(format!("fluxui_prefs_test_{}", std::process::id()));
        let path = dir.join("user.toml");
        let mut game_cores = BTreeMap::new();
        game_cores.insert("/mnt/sdcard/Games/GBA/Aria.gba".into(), "armgba".into());
        let mut ctrl = ControlProfile::default();
        ctrl.set_remap(GameButton::A, RemapTarget::B);
        ctrl.set_remap(GameButton::B, RemapTarget::A);
        ctrl.set_remap(GameButton::L3, RemapTarget::Disabled);
        ctrl.toggle_turbo(GameButton::A);
        ctrl.cycle_turbo_hz(1); // 15 -> 20
        let mut game_controls = BTreeMap::new();
        game_controls.insert("/mnt/sdcard/Games/GBA/Aria.gba".into(), ctrl.clone());

        let mut fan = FanPrefs {
            mode: FanMode::CustomCurve,
            fixed_pct: 60,
            curve: vec![
                FanCurvePoint {
                    temp_c: 42,
                    duty_pct: 10,
                },
                FanCurvePoint {
                    temp_c: 62,
                    duty_pct: 70,
                },
                FanCurvePoint {
                    temp_c: 74,
                    duty_pct: 100,
                },
            ],
            ..FanPrefs::default()
        };
        fan.upsert_custom_preset(
            Some("psp-cool".into()),
            "PSP 强冷".into(),
            FanCustomKind::Fixed,
            85,
            default_fan_curve(),
            false,
        )
        .unwrap();
        fan.platform_modes.insert("psp".into(), "preset:psp-cool".into());

        let mut platform_wallpapers = BTreeMap::new();
        platform_wallpapers.insert("gba".into(), "gba_neon.jpg".into());

        let prefs = UserPrefs {
            theme_id: Some("editorial-paper".into()),
            font_scale: Some(1.12),
            font_file: Some("HarmonyOS_Sans_SC.ttf".into()),
            silhouette_style: Some(SilhouetteStyle::RetroNeon),
            cover_presentation: CoverPresentation::Raw,
            ui_sfx: Some(false),
            animation_speed: Some(AnimationSpeed::Fast),
            accent_mode: AccentColorMode::Custom,
            accent_color: Some("#F59E0B".into()),
            platform_wallpapers,
            show_recent_tab: false,
            last_category: Some("handheld".into()),
            last_platform_id: Some("psp".into()),
            browse_mode: BrowseMode::Folder,
            display_color: DisplayColorPrefs {
                brightness: 5,
                contrast: 108,
                saturation: 112,
                hue: -6,
                color_temp: 18,
                blue_light: BlueLightFilter::Medium,
                handheld_color: HandheldColorMode::Gba,
                gb_palette: GbPalette::DmgGreen,
            },
            auto_refresh_rate: false,
            fan,
            game_cores,
            game_controls,
            ..UserPrefs::default()
        };
        prefs.save(&path).expect("save user prefs");
        let mut loaded = UserPrefs::load(&path);
        assert_eq!(loaded, prefs);
        assert_eq!(loaded.font_file.as_deref(), Some("HarmonyOS_Sans_SC.ttf"));
        assert_eq!(loaded.browse_mode, BrowseMode::Folder);
        assert_eq!(loaded.silhouette_style, Some(SilhouetteStyle::RetroNeon));
        assert_eq!(loaded.cover_presentation, CoverPresentation::Raw);
        assert_eq!(loaded.accent_mode, AccentColorMode::Custom);
        assert_eq!(loaded.normalized_accent_hex().as_deref(), Some("#F59E0B"));
        assert_eq!(loaded.effective_wallpaper_for(Some("gba")), Some("gba_neon.jpg"));
        assert!(!loaded.show_recent_tab);
        assert_eq!(loaded.last_category.as_deref(), Some("handheld"));
        assert_eq!(loaded.last_platform_id.as_deref(), Some("psp"));
        assert_eq!(loaded.display_color.blue_light, BlueLightFilter::Medium);
        assert_eq!(loaded.display_color.gb_palette, GbPalette::DmgGreen);
        assert!(UserPrefs::default().auto_refresh_rate);
        assert!(!loaded.auto_refresh_rate);
        assert_eq!(loaded.fan.mode, FanMode::CustomCurve);
        assert_eq!(loaded.fan.curve.len(), 3);
        assert_eq!(loaded.fan.custom_presets.len(), 1);
        assert_eq!(
            loaded.fan.platform_modes.get("psp").map(String::as_str),
            Some("preset:psp-cool")
        );
        let (psp_duty, psp_target) = loaded.evaluate_fan_for(Some("psp"), Some(40.0));
        assert_eq!(psp_duty, 85);
        assert_eq!(psp_target.source, "platform_override");
        assert_eq!(
            loaded.effective_control_profile("/mnt/sdcard/Games/GBA/Aria.gba"),
            &ctrl
        );
        assert!(loaded.rename_game_core_key(
            "/mnt/sdcard/Games/GBA/Aria.gba",
            "/mnt/sdcard/Games/GBA/恶魔城.gba"
        ));
        assert!(loaded.rename_game_controls_key(
            "/mnt/sdcard/Games/GBA/Aria.gba",
            "/mnt/sdcard/Games/GBA/恶魔城.gba"
        ));
        assert!(!loaded.game_cores.contains_key("/mnt/sdcard/Games/GBA/Aria.gba"));
        assert!(!loaded.game_controls.contains_key("/mnt/sdcard/Games/GBA/Aria.gba"));
        assert_eq!(
            loaded
                .game_cores
                .get("/mnt/sdcard/Games/GBA/恶魔城.gba")
                .map(String::as_str),
            Some("armgba")
        );
        assert_eq!(
            loaded.effective_control_profile("/mnt/sdcard/Games/GBA/恶魔城.gba"),
            &ctrl
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovers_and_filters_supported_fonts() {
        let dir = std::env::temp_dir().join(format!("fluxui_fonts_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Zed.OTF"), b"OTTO").unwrap();
        fs::write(dir.join("alpha.ttf"), b"\x00\x01\x00\x00").unwrap();
        fs::write(dir.join("Beta.ttc"), b"ttcf").unwrap();
        fs::write(dir.join("readme.txt"), b"ignore").unwrap();
        fs::write(dir.join("cover.png"), b"ignore").unwrap();
        fs::create_dir_all(dir.join("nested.ttf")).unwrap();

        assert!(is_supported_font_ext(Path::new("foo.ttf")));
        assert!(is_supported_font_ext(Path::new("foo.OTF")));
        assert!(is_supported_font_ext(Path::new("foo.ttc")));
        assert!(!is_supported_font_ext(Path::new("foo.woff2")));
        assert!(!is_supported_font_ext(Path::new("foo.png")));

        let found = discover_fonts(&dir);
        let names: Vec<String> = found
            .iter()
            .filter_map(|p| p.file_name().and_then(|s| s.to_str()).map(String::from))
            .collect();
        assert_eq!(names, vec!["alpha.ttf", "Beta.ttc", "Zed.OTF"]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn display_color_prefs_clamping_presets_and_platform_resolution() {
        let def = DisplayColorPrefs::default();
        assert_eq!(def.bcsh_uniform(), [0.0, 1.0, 1.0, 0.0]);
        assert_eq!(def.tint_uniform(), [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(def.effective_handheld_mode("gba"), 1);
        assert_eq!(def.effective_handheld_mode("gbc"), 2);
        assert_eq!(def.effective_handheld_mode("gb"), 3);
        assert_eq!(def.effective_handheld_mode("sfc"), 0);
        assert_eq!(def.effective_gb_palette("gb"), 0);

        let mut custom = DisplayColorPrefs {
            brightness: 99,
            contrast: 10,
            saturation: 250,
            hue: -240,
            color_temp: 80,
            blue_light: BlueLightFilter::Strong,
            handheld_color: HandheldColorMode::Off,
            gb_palette: GbPalette::DmgGreen,
        };
        let clamped = custom.clamped();
        assert_eq!(clamped.brightness, 50);
        assert_eq!(clamped.contrast, 50);
        assert_eq!(clamped.saturation, 200);
        assert_eq!(clamped.hue, -180);
        assert_eq!(clamped.color_temp, 50);
        assert_eq!(clamped.effective_handheld_mode("gba"), 0);
        assert_eq!(clamped.effective_gb_palette("gb"), 1);
        assert_eq!(clamped.effective_gb_palette("gba"), 0);
        let tint = clamped.tint_uniform();
        assert!(tint[0] > tint[1] && tint[1] > tint[2]);

        assert!(custom.apply_preset("warm_eye_care"));
        assert_eq!(custom.blue_light, BlueLightFilter::Medium);
        assert_eq!(custom.gb_palette, GbPalette::DmgGreen);
        assert!(custom.apply_preset("vivid"));
        assert_eq!(custom.saturation, 125);
        assert!(!custom.apply_preset("nonexistent"));
        assert!(custom.apply_preset("standard"));
        assert_eq!(custom, DisplayColorPrefs::default());
    }

    #[test]
    fn control_profile_supports_all_16_buttons_and_disabled() {
        assert_eq!(GameButton::ALL.len(), 16);
        assert_eq!(RemapTarget::ALL.len(), 17);
        let mut prof = ControlProfile::default();
        assert!(prof.is_default());
        for (i, &btn) in GameButton::ALL.iter().enumerate() {
            let next_btn = GameButton::ALL[(i + 1) % GameButton::ALL.len()];
            prof.set_remap(btn, RemapTarget::from_button(next_btn));
            assert_eq!(prof.effective_target(btn), RemapTarget::from_button(next_btn));
            assert!(prof.toggle_turbo(btn));
            assert!(prof.is_turbo(btn));
        }
        assert_eq!(prof.remap.len(), 16);
        assert_eq!(prof.turbo_buttons.len(), 16);
        prof.set_remap(GameButton::R3, RemapTarget::Disabled);
        assert_eq!(prof.effective_target(GameButton::R3), RemapTarget::Disabled);
        assert_eq!(prof.effective_target(GameButton::R3).as_button(), None);

        prof.set_remap(GameButton::Up, RemapTarget::Up);
        assert!(!prof.remap.contains_key(&GameButton::Up));

        prof.reset();
        assert!(prof.is_default());
    }

    #[test]
    fn rewind_mode_auto_enables_2d_and_disables_3d_platforms() {
        let mut prefs = UserPrefs::default();
        assert_eq!(prefs.rewind_mode, RewindMode::Auto);
        assert_eq!(prefs.effective_rewind_buffer_mb(), 48);

        for id in ["gb", "gbc", "gba", "fc", "sfc", "md", "pce", "cps1", "neogeo", "fbneo"] {
            assert!(prefs.effective_rewind_enabled(id), "2D {id} should default ON");
        }
        for id in ["ps1", "n64", "nds", "psp", "dc", "ss", "naomi", "3do", "sega32x"] {
            assert!(!prefs.effective_rewind_enabled(id), "3D {id} should default OFF");
        }

        prefs.rewind_mode = RewindMode::On;
        assert!(prefs.effective_rewind_enabled("ps1"));
        assert!(prefs.effective_rewind_enabled("gba"));

        prefs.rewind_mode = RewindMode::Off;
        assert!(!prefs.effective_rewind_enabled("gba"));
        assert!(!prefs.effective_rewind_enabled("ps1"));
    }

    #[test]
    fn cycle_mode_preserves_bound_button_across_full_rotation() {
        let mut trig = HotkeyTrigger::Hold {
            button: HotkeyButton::L2,
        };
        for _ in 0..8 {
            trig = trig.cycle_mode(1);
            assert_eq!(trig.primary_button(), Some(HotkeyButton::L2));
        }
        for _ in 0..8 {
            trig = trig.cycle_mode(-1);
            assert_eq!(trig.primary_button(), Some(HotkeyButton::L2));
        }
        assert_eq!(HotkeyTrigger::Disabled.cycle_mode(1), HotkeyTrigger::Disabled);
        assert_eq!(HotkeyTrigger::Disabled.cycle_mode(-1), HotkeyTrigger::Disabled);
    }

    #[test]
    fn discovers_standalone_and_emmc_bridge_emulator_mods() {
        let root = std::env::temp_dir().join(format!(
            "fluxui_standalone_mods_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let mod_vita = root.join("vita3k-plus");
        fs::create_dir_all(mod_vita.join("bin")).unwrap();
        fs::write(mod_vita.join("bin/launch_vita3k.sh"), b"#!/bin/sh\n").unwrap();
        fs::write(
            mod_vita.join("mod.toml"),
            r#"
id = "vita3k-plus"
name = "Vita3K-Plus Mod"
version = "0.2.0"
enabled = true

[[cores]]
id = "vita3k_plus"
name = "Vita3K-Plus"
platforms = ["psv", "psp"]
binary = "bin/launch_vita3k.sh"
runner = "standalone"
priority = 50
wayland = true
args = ["--config", "{mod_dir}/config.yml", "{rom}"]

[cores.env]
VITA3K_HOME = "{mod_dir}/data"
SDL_AUDIODRIVER = "alsa"
"#,
        )
        .unwrap();

        let found = discover_core_mods(&[root.clone()]);
        assert_eq!(found.len(), 1);
        let m = &found[0];
        assert_eq!(m.entry.id, "vita3k_plus");
        assert_eq!(m.entry.runner, CoreRunnerPreference::Standalone);
        assert_eq!(m.entry.runner.label(), "独立模拟器");
        assert!(m.entry.wayland);
        let (args, env) = m.expanded_args_and_env();
        let mod_dir_str = mod_vita.to_string_lossy();
        assert_eq!(
            args,
            vec![
                "--config".to_string(),
                format!("{mod_dir_str}/config.yml"),
                "{rom}".to_string()
            ]
        );
        assert_eq!(
            env.get("VITA3K_HOME").map(String::as_str),
            Some(format!("{mod_dir_str}/data").as_str())
        );
        assert_eq!(env.get("SDL_AUDIODRIVER").map(String::as_str), Some("alsa"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn roundtrips_hotkey_config_toml_and_json() {
        let mut cfg = HotkeyConfig::default();
        assert_eq!(cfg.back_short_max_ms, 600);
        assert_eq!(cfg.modifier_tap_hold_ms, 150);
        assert_eq!(cfg.modifiers, vec![HotkeyButton::Home, HotkeyButton::Select]);
        assert_eq!(
            cfg.fast_forward_hold,
            HotkeyTrigger::Hold {
                button: HotkeyButton::R2
            }
        );
        assert_eq!(
            cfg.fast_forward,
            HotkeyTrigger::DoubleTap {
                button: HotkeyButton::R2,
                window_ms: 320
            }
        );
        assert_eq!(
            cfg.rewind,
            HotkeyTrigger::Hold {
                button: HotkeyButton::L2
            }
        );

        cfg.set_modifier_slot(1, Some(HotkeyButton::L3));
        assert_eq!(cfg.modifiers, vec![HotkeyButton::Home, HotkeyButton::L3]);
        cfg.set_modifier_slot(1, Some(HotkeyButton::Select));
        assert_eq!(cfg.modifiers, vec![HotkeyButton::Home, HotkeyButton::Select]);

        let toml_str = toml::to_string_pretty(&cfg).expect("serialize toml");
        let from_toml: HotkeyConfig = toml::from_str(&toml_str).expect("parse toml");
        assert_eq!(from_toml, cfg);

        let json_str = serde_json::to_string(&cfg).expect("serialize json");
        let from_json: HotkeyConfig = serde_json::from_str(&json_str).expect("parse json");
        assert_eq!(from_json, cfg);
    }

    #[test]
    fn discovers_and_sorts_core_mods_by_priority() {
        let root = std::env::temp_dir().join(format!("fluxui_core_mods_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mod_a = root.join("mod-a");
        let mod_b = root.join("mod-b");
        let mod_disabled = root.join("mod-disabled");
        fs::create_dir_all(mod_a.join("cores")).unwrap();
        fs::create_dir_all(mod_b.join("cores")).unwrap();
        fs::create_dir_all(mod_disabled.join("cores")).unwrap();

        fs::write(mod_a.join("cores/a_libretro.so"), b"elf").unwrap();
        fs::write(mod_b.join("cores/b_libretro.so"), b"elf").unwrap();
        fs::write(mod_disabled.join("cores/d_libretro.so"), b"elf").unwrap();

        fs::write(
            mod_a.join("mod.toml"),
            r#"
id = "mod-a"
name = "Mod A"
version = "1.0.0"
enabled = true

[[cores]]
id = "core-low"
name = "Low Priority"
platforms = ["gba"]
core_so = "cores/a_libretro.so"
priority = 10

[[cores]]
id = "core-missing"
name = "Missing SO"
platforms = ["gba"]
core_so = "cores/missing_libretro.so"
priority = 999
"#,
        )
        .unwrap();

        fs::write(
            mod_b.join("mod.toml"),
            r#"
id = "mod-b"
name = "Mod B"
version = "1.0.0"
enabled = true

[[cores]]
id = "armgba"
name = "armGBA"
platforms = ["gba"]
core_so = "cores/b_libretro.so"
runner = "direct"
priority = 100
"#,
        )
        .unwrap();

        fs::write(
            mod_disabled.join("mod.toml"),
            r#"
id = "mod-disabled"
name = "Disabled"
version = "1.0.0"
enabled = false

[[cores]]
id = "core-off"
name = "Disabled Core"
platforms = ["gba"]
core_so = "cores/d_libretro.so"
priority = 200
"#,
        )
        .unwrap();

        let found = discover_core_mods(&[root.clone()]);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].entry.id, "armgba");
        assert_eq!(found[0].entry.priority, 100);
        assert_eq!(found[1].entry.id, "core-low");

        let mut prefs = UserPrefs::default();
        assert!(prefs.reflective_bezel);
        assert_eq!(prefs.aspect_mode, "smart_integer");
        assert_eq!(prefs.effective_aspect_mode_str("gba"), "smart_integer");
        prefs.platform_aspect.insert("cps3".into(), "aspect_fit".into());
        assert_eq!(prefs.effective_aspect_mode_str("cps3"), "aspect_fit");
        prefs.platform_cores.insert("gba".into(), "armgba".into());
        prefs.reflective_bezel = false;
        let prefs_path = root.join("user.toml");
        prefs.save(&prefs_path).unwrap();
        let reloaded = UserPrefs::load(&prefs_path);
        assert_eq!(reloaded.platform_cores.get("gba").map(String::as_str), Some("armgba"));
        assert_eq!(reloaded.effective_aspect_mode_str("cps3"), "aspect_fit");
        assert_eq!(reloaded.effective_aspect_mode_str("gba"), "smart_integer");
        assert!(!reloaded.reflective_bezel);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fast_forward_speed_and_bgm_defaults_clamp_and_cycle() {
        let mut prefs = UserPrefs::default();
        assert_eq!(prefs.effective_fast_forward_speed(), 4);
        assert!(!prefs.bgm_enabled);
        assert_eq!(prefs.effective_bgm_volume(), 55);

        assert_eq!(UserPrefs::clamp_fast_forward_speed(0), 2);
        assert_eq!(UserPrefs::clamp_fast_forward_speed(3), 3);
        assert_eq!(UserPrefs::clamp_fast_forward_speed(5), 4);
        assert_eq!(UserPrefs::clamp_fast_forward_speed(9), 6);

        assert_eq!(prefs.cycle_fast_forward_speed(1), 6);
        assert_eq!(prefs.cycle_fast_forward_speed(1), 2);
        assert_eq!(prefs.cycle_fast_forward_speed(1), 3);
        assert_eq!(prefs.cycle_fast_forward_speed(-1), 2);

        prefs.bgm_volume = 150;
        assert_eq!(prefs.effective_bgm_volume(), 100);
    }

    #[test]
    fn default_platform_perf_and_override_precedence() {
        for id in ["psp", "dc", "ss", "n64"] {
            assert_eq!(default_platform_perf(id), PerfProfile::Performance, "{id}");
        }
        for id in ["gb", "gbc", "gba", "fc", "md", "pce"] {
            assert_eq!(default_platform_perf(id), PerfProfile::PowerSave, "{id}");
        }
        for id in ["sfc", "ps1", "nds", "segacd", "ports"] {
            assert_eq!(default_platform_perf(id), PerfProfile::Balanced, "{id}");
        }

        assert_eq!(PerfProfile::from_str_opt("auto"), Some(PerfProfile::Auto));
        assert_eq!(PerfProfile::from_str_opt("power_save"), Some(PerfProfile::PowerSave));
        assert_eq!(PerfProfile::from_str_opt("BALANCED"), Some(PerfProfile::Balanced));
        assert_eq!(PerfProfile::from_str_opt("performance"), Some(PerfProfile::Performance));
        assert_eq!(PerfProfile::from_str_opt("max"), Some(PerfProfile::Max));
        assert_eq!(PerfProfile::from_str_opt("unknown"), None);

        assert_eq!(PerfProfile::Auto.cycle(1), PerfProfile::PowerSave);
        assert_eq!(PerfProfile::PowerSave.cycle(1), PerfProfile::Balanced);
        assert_eq!(PerfProfile::Performance.cycle(1), PerfProfile::Max);
        assert_eq!(PerfProfile::Max.cycle(1), PerfProfile::Auto);
        assert_eq!(PerfProfile::Auto.cycle(-1), PerfProfile::Max);
        assert_eq!(PerfProfile::Auto.label(), "自动");
        assert_eq!(PerfProfile::Max.label(), "满血");

        // Override cycler: None <-> PowerSave <-> Balanced <-> Performance <-> Max
        assert_eq!(cycle_perf_override(None, 1), Some(PerfProfile::PowerSave));
        assert_eq!(cycle_perf_override(Some(PerfProfile::Auto), 1), Some(PerfProfile::PowerSave));
        assert_eq!(cycle_perf_override(Some(PerfProfile::Max), 1), None);
        assert_eq!(cycle_perf_override(None, -1), Some(PerfProfile::Max));

        let mut prefs = UserPrefs::default();
        assert_eq!(prefs.perf_profile, PerfProfile::Auto);
        assert_eq!(prefs.effective_perf_profile("dc"), PerfProfile::Performance);
        assert_eq!(prefs.effective_perf_profile("gba"), PerfProfile::PowerSave);
        assert_eq!(prefs.effective_perf_profile("ps1"), PerfProfile::Balanced);

        // Mod-added platform hint overrides built-in fallback under Auto
        assert_eq!(prefs.effective_perf_profile_with_hint("psv", None), PerfProfile::Balanced);
        assert_eq!(
            prefs.effective_perf_profile_with_hint("psv", Some(PerfProfile::Max)),
            PerfProfile::Max
        );
        let (_, psv_target) =
            prefs.evaluate_fan_for_with_hint(Some("psv"), Some(PerfProfile::Max), Some(55.0), false);
        assert_eq!(psv_target.effective_perf, PerfProfile::Max);

        // User per-platform override still takes precedence over Mod hint
        prefs.platform_perf.insert("psv".into(), PerfProfile::Performance);
        assert_eq!(
            prefs.effective_perf_profile_with_hint("psv", Some(PerfProfile::Max)),
            PerfProfile::Performance
        );
        // Per-game override beats per-platform override
        prefs.game_perf.insert("/roms/psv/a.vpk".into(), PerfProfile::Max);
        assert_eq!(
            prefs.effective_perf_profile_for_game("psv", Some("/roms/psv/a.vpk"), Some(PerfProfile::PowerSave)),
            PerfProfile::Max
        );
        assert!(prefs.rename_game_perf_key("/roms/psv/a.vpk", "/roms/psv/b.vpk"));
        assert_eq!(prefs.game_perf.get("/roms/psv/a.vpk"), None);
        assert_eq!(prefs.game_perf.get("/roms/psv/b.vpk"), Some(&PerfProfile::Max));
        prefs.game_perf.clear();
        prefs.platform_perf.remove("psv");

        // Menu always resolves fan effective perf to PowerSave regardless of global mode
        let (_, menu_target) = prefs.evaluate_fan_for(None, Some(45.0));
        assert_eq!(menu_target.effective_perf, PerfProfile::PowerSave);
        prefs.perf_profile = PerfProfile::Max;
        let (_, menu_target_max) = prefs.evaluate_fan_for(None, Some(45.0));
        assert_eq!(menu_target_max.effective_perf, PerfProfile::PowerSave);

        // Balanced is now a pure fixed tier (does NOT auto-tier dc/gba)
        prefs.perf_profile = PerfProfile::Balanced;
        assert_eq!(prefs.effective_perf_profile("dc"), PerfProfile::Balanced);
        assert_eq!(prefs.effective_perf_profile("gba"), PerfProfile::Balanced);
        assert_eq!(
            prefs.effective_perf_profile_with_hint("psv", Some(PerfProfile::Max)),
            PerfProfile::Balanced
        );

        prefs.perf_profile = PerfProfile::Auto;
        prefs.platform_perf.insert("dc".into(), PerfProfile::Balanced);
        prefs.platform_perf.insert("gba".into(), PerfProfile::Max);
        assert_eq!(prefs.effective_perf_profile("dc"), PerfProfile::Balanced);
        assert_eq!(prefs.effective_perf_profile("gba"), PerfProfile::Max);

        prefs.platform_perf.clear();
        prefs.perf_profile = PerfProfile::PowerSave;
        assert_eq!(prefs.effective_perf_profile("dc"), PerfProfile::PowerSave);
        assert_eq!(
            prefs.effective_perf_profile_with_hint("psv", Some(PerfProfile::Max)),
            PerfProfile::PowerSave
        );

        // Backward compatibility: legacy user.toml without game_perf & with perf_profile = "balanced"
        let legacy: UserPrefs = toml::from_str("perf_profile = \"balanced\"\n").unwrap();
        assert_eq!(legacy.perf_profile, PerfProfile::Balanced);
        assert!(legacy.game_perf.is_empty());
        assert!(legacy.platform_render_scale.is_empty());
        assert!(legacy.game_render_scale.is_empty());
    }

    #[test]
    fn render_scale_supports_3d_platforms_and_3_level_precedence() {
        for id in ["ps1", "n64", "ss", "dc", "naomi", "psp", "nds", "DC", "PSP"] {
            assert!(platform_supports_render_scale(id), "{id}");
        }
        for id in ["gb", "gbc", "gba", "fc", "sfc", "md", "pce", "fbneo", "mame"] {
            assert!(!platform_supports_render_scale(id), "{id}");
        }
        assert_eq!(RenderScale::from_str_opt("1x"), Some(RenderScale::X1));
        assert_eq!(RenderScale::from_str_opt("x2"), Some(RenderScale::X2));
        assert_eq!(RenderScale::from_str_opt("3"), Some(RenderScale::X3));
        assert_eq!(RenderScale::from_str_opt("auto"), Some(RenderScale::Auto));
        assert_eq!(RenderScale::from_str_opt("bad"), None);

        assert_eq!(cycle_render_scale_override(None, 1), Some(RenderScale::X1));
        assert_eq!(
            cycle_render_scale_override(Some(RenderScale::X1), 1),
            Some(RenderScale::X2)
        );
        assert_eq!(
            cycle_render_scale_override(Some(RenderScale::X3), 1),
            None
        );
        assert_eq!(
            cycle_render_scale_override(None, -1),
            Some(RenderScale::X3)
        );

        let mut prefs = UserPrefs::default();
        assert_eq!(
            prefs.effective_render_scale("dc", Some("/roms/dc/ct.chd")),
            RenderScale::X1
        );
        prefs
            .platform_render_scale
            .insert("dc".into(), RenderScale::X2);
        assert_eq!(
            prefs.effective_render_scale("dc", Some("/roms/dc/ct.chd")),
            RenderScale::X2
        );
        prefs
            .game_render_scale
            .insert("/roms/dc/ct.chd".into(), RenderScale::X3);
        assert_eq!(
            prefs.effective_render_scale("dc", Some("/roms/dc/ct.chd")),
            RenderScale::X3
        );
        assert_eq!(
            prefs.effective_render_scale("dc", Some("/roms/dc/other.chd")),
            RenderScale::X2
        );
    }

    #[test]
    fn discovers_builtin_alt_cores_from_existing_files_without_overriding_defaults() {
        let dir = std::env::temp_dir().join(format!("fluxui_builtin_cores_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for f in [
            "vba_next_libretro.so",
            "picodrive_libretro.so",
            "quicknes_libretro.so",
        ] {
            fs::write(dir.join(f), b"stub").unwrap();
        }
        // gpsp is ELF32; yabasanshiro_libretro, swanstation, duckstation, mame2015,
        // beetle_pce, and parallel_n64 are removed after real-device failures on Pocket AIS.
        for f in [
            "gpsp_libretro.so",
            "yabasanshiro_libretro.so",
            "swanstation_libretro.so",
            "duckstation_libretro.so",
            "mame2015_libretro.so",
            "beetle_pce_libretro.so",
            "parallel_n64_libretro.so",
        ] {
            fs::write(dir.join(f), b"stub_excluded").unwrap();
        }

        let found = discover_builtin_alt_cores_in(&[dir.clone()]);
        assert_eq!(found.len(), 3);
        assert!(found.iter().all(|m| m.mod_id == BUILTIN_ALT_CORE_MOD_ID));
        assert!(found.iter().all(|m| m.entry.priority == 0));
        for excluded in [
            "gpsp_libretro.so",
            "yabasanshiro_libretro.so",
            "swanstation_libretro.so",
            "duckstation_libretro.so",
            "mame2015_libretro.so",
            "beetle_pce_libretro.so",
            "parallel_n64_libretro.so",
        ] {
            assert!(!found.iter().any(|m| m.entry.core_so == excluded));
        }

        let vba = found.iter().find(|m| m.entry.id == "builtin-gba-vba-next").unwrap();
        assert_eq!(vba.entry.runner, CoreRunnerPreference::Direct);
        let qnes = found.iter().find(|m| m.entry.id == "builtin-fc-quicknes").unwrap();
        assert_eq!(qnes.entry.runner, CoreRunnerPreference::Direct);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovers_psp_standalone_fallback_only_when_emmc_bridge_exists() {
        let none = discover_builtin_alt_cores_in_with_bridge(&[], false);
        assert!(
            !none
                .iter()
                .any(|m| m.entry.id == BUILTIN_PSP_STANDALONE_CORE_ID)
        );

        let with_bridge = discover_builtin_alt_cores_in_with_bridge(&[], true);
        let psp = with_bridge
            .iter()
            .find(|m| m.entry.id == BUILTIN_PSP_STANDALONE_CORE_ID)
            .expect("expected builtin-psp-standalone entry");
        assert_eq!(psp.mod_id, BUILTIN_ALT_CORE_MOD_ID);
        assert_eq!(psp.entry.platforms, vec!["psp".to_string()]);
        assert_eq!(psp.entry.runner, CoreRunnerPreference::EmmcBridge);
        assert_eq!(psp.entry.priority, 0);
        assert!(psp.entry.wayland);
        assert_eq!(psp.so_path, PathBuf::from("ppsspp"));
        assert_eq!(
            psp.entry.args,
            vec!["--pause-menu-exit".to_string(), "{chroot_rom}".to_string()]
        );
    }

    #[test]
    fn platform_led_color_supports_rainbow_default_and_override() {
        assert_eq!(normalize_platform_led_color("rainbow"), "rainbow");
        assert_eq!(normalize_platform_led_color(" RAINBOW "), "rainbow");
        assert_eq!(normalize_platform_led_color("cyan"), "cyan");
        assert_eq!(normalize_platform_led_color("unknown"), "white");

        let mut prefs = UserPrefs::default();
        assert_eq!(prefs.effective_platform_led_color("ports", "rainbow"), "rainbow");
        assert_eq!(prefs.effective_platform_led_color("gba", "blue"), "blue");
        prefs.platform_led_colors.insert("gba".into(), "rainbow".into());
        assert_eq!(prefs.effective_platform_led_color("gba", "blue"), "rainbow");
        assert_eq!(prefs.effective_platform_led_color("GBA", "blue"), "rainbow");
    }

    #[test]
    fn loaded_theme_resolves_sfx_icons_keys_and_blocks_traversal() {
        let root = std::env::temp_dir().join(format!(
            "flux_mod_phase2_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sfx")).unwrap();
        fs::create_dir_all(root.join("assets/icons")).unwrap();
        fs::create_dir_all(root.join("assets/keys")).unwrap();
        fs::write(root.join("assets/icons/wifi_connected.png"), b"png").unwrap();
        fs::write(root.join("assets/keys/a.png"), b"png").unwrap();

        let theme = LoadedTheme {
            scheme: ThemeScheme::editorial_dark(),
            root_dir: Some(root.clone()),
        };

        assert!(theme.resolve_sfx_dir().is_some());
        assert!(theme.resolve_icon_path("wifi_connected").is_some());
        assert!(theme.resolve_icon_path("missing").is_none());
        assert!(theme.resolve_icon_path("../secret").is_none());
        assert!(theme.resolve_key_path("a").is_some());
        assert!(theme.resolve_key_path("b").is_none());
        assert!(theme.resolve_key_path("../a").is_none());

        let _ = fs::remove_dir_all(&root);
    }
}
