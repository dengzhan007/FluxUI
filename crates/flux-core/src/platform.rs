use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformCategory {
    Handheld,
    CartConsole,
    DiscConsole,
    ArcadePorts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaType {
    Cart,
    Disc,
    Arcade,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunnerKind {
    Retroarch,
    EmmcBridge,
    Direct,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformDef {
    pub id: String,
    pub name: String,
    pub category: PlatformCategory,
    pub media_type: MediaType,
    pub theme_color: String,
    #[serde(default = "default_led_color")]
    pub led_color: String,
    pub rom_dir: String,
    pub extensions: Vec<String>,
    pub runner: RunnerKind,
    pub core: String,
}

fn default_led_color() -> String {
    "cyan".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlatformCatalog {
    pub platforms: Vec<PlatformDef>,
}

impl PlatformCatalog {
    pub fn from_toml_str(src: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(src)
    }

    pub fn load_file(path: &Path) -> Result<Self, String> {
        let content = fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        Self::from_toml_str(&content)
            .map_err(|e| format!("failed to parse {}: {e}", path.display()))
    }

    pub fn by_id(&self, id: &str) -> Option<&PlatformDef> {
        self.platforms.iter().find(|p| p.id == id)
    }

    pub fn by_category(&self, cat: PlatformCategory) -> Vec<&PlatformDef> {
        self.platforms.iter().filter(|p| p.category == cat).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_platforms_toml() {
        let src = include_str!("../../../config/platforms.toml");
        let catalog = PlatformCatalog::from_toml_str(src).expect("valid platforms.toml");
        assert!(catalog.platforms.len() >= 20);
        let ps1 = catalog.by_id("ps1").expect("ps1 present");
        assert_eq!(ps1.media_type, MediaType::Disc);
        assert_eq!(ps1.runner, RunnerKind::EmmcBridge);
        let gba = catalog.by_id("gba").expect("gba present");
        assert_eq!(gba.media_type, MediaType::Cart);
    }
}
