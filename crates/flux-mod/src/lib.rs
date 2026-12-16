//! Theme `scheme.toml` and Mod manifest (`mod.toml`) loader.
//! Ready to host the `mlua` scripting sandbox in Phase 4.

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeScheme {
    pub name: String,
    pub bg_color: String,
    pub panel_color: String,
    pub text_primary: String,
    pub text_muted: String,
    pub accent_color: String,
    #[serde(default)]
    pub anim_speed: AnimationSpeed,
}

impl Default for ThemeScheme {
    fn default() -> Self {
        Self {
            name: "Flux Dark".into(),
            bg_color: "#0F1117".into(),
            panel_color: "#181C26".into(),
            text_primary: "#F3F5F9".into(),
            text_muted: "#95A0B5".into(),
            accent_color: "#38BDF8".into(),
            anim_speed: AnimationSpeed::Full,
        }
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
