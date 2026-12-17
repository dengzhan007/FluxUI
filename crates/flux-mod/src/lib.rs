//! Theme `scheme.toml` and Mod manifest (`mod.toml`) loader.
//!
//! Designed for zero-overhead extensibility:
//! - Default built-in presets (`Editorial Dark` / `Editorial Paper`) run with zero extra assets.
//! - Mod authors can ship a lightweight folder (`mod.toml` + `scheme.toml` + optional font/bg PNG)
//!   to customize palette, surface translucency, typography, layout geometry, and media styling
//!   without bloating the core runtime.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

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
}

impl ThemeScheme {
    /// Default sleek dark editorial theme (inspired by linkSlot tactile feel + magazine typography).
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
        }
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

    pub fn resolved_font_path(&self) -> Option<PathBuf> {
        let rel = self.scheme.font_file.as_deref()?;
        self.root_dir.as_ref().map(|d| d.join(rel))
    }

    pub fn resolved_background_path(&self) -> Option<PathBuf> {
        let rel = self.scheme.background_image.as_deref()?;
        self.root_dir.as_ref().map(|d| d.join(rel))
    }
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
}

fn default_enabled() -> bool {
    true
}

#[derive(Debug, Clone)]
pub struct DiscoveredMod {
    pub root: PathBuf,
    pub manifest: ModManifest,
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
/// + enabled Mod theme packs (`mods/<dir>/mod.toml` referencing `scheme_file`).
pub fn discover_themes(themes_root: &Path, mods_root: &Path) -> Vec<LoadedTheme> {
    let mut out = vec![
        LoadedTheme::builtin(ThemeScheme::editorial_dark()),
        LoadedTheme::builtin(ThemeScheme::editorial_paper()),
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
            if let Ok(scheme) = ThemeScheme::load_file(&scheme_path) {
                if let Some(existing) = out.iter_mut().find(|t| t.scheme.id == scheme.id) {
                    *existing = LoadedTheme {
                        scheme,
                        root_dir: Some(dir),
                    };
                } else {
                    out.push(LoadedTheme {
                        scheme,
                        root_dir: Some(dir),
                    });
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
            if let Ok(scheme) = ThemeScheme::load_file(&scheme_path) {
                if let Some(existing) = out.iter_mut().find(|t| t.scheme.id == scheme.id) {
                    *existing = LoadedTheme {
                        scheme,
                        root_dir: Some(m.root),
                    };
                } else {
                    out.push(LoadedTheme {
                        scheme,
                        root_dir: Some(m.root),
                    });
                }
            }
        }
    }

    out
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserPrefs {
    pub theme_id: Option<String>,
    pub font_scale: Option<f32>,
    pub ui_sfx: Option<bool>,
}

impl UserPrefs {
    pub const FONT_SCALE_PRESETS: [f32; 4] = [0.85, 1.00, 1.15, 1.30];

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
        assert!(scheme.show_status_bar);
        assert!(scheme.ui_sfx);
        assert!(scheme.bgm_file.is_none());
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
        let prefs = UserPrefs {
            theme_id: Some("editorial-paper".into()),
            font_scale: Some(1.15),
            ui_sfx: Some(false),
        };
        prefs.save(&path).expect("save user prefs");
        let loaded = UserPrefs::load(&path);
        assert_eq!(loaded, prefs);
        let _ = fs::remove_dir_all(&dir);
    }
}
