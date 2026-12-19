//! Play statistics persistence (`play_stats.toml`): favorites, play count, play time, and recent history.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn default_play_stats_path() -> PathBuf {
    std::env::var_os("FLUXUI_INSTANCE_DIR")
        .map(|d| PathBuf::from(d).join("play_stats.toml"))
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Config/play_stats.toml"))
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn format_play_duration(secs: u64) -> String {
    if secs == 0 {
        String::new()
    } else if secs < 60 {
        format!("已玩 {secs}s")
    } else if secs < 3600 {
        format!("已玩 {}m", secs / 60)
    } else {
        format!("已玩 {:.1}h", secs as f64 / 3600.0)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GamePlayMeta {
    pub platform_id: String,
    pub rom_path: String,
    pub title: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub play_count: u32,
    #[serde(default)]
    pub play_seconds: u64,
    #[serde(default)]
    pub last_played_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlayStatsStore {
    #[serde(default)]
    pub entries: BTreeMap<String, GamePlayMeta>,
}

impl PlayStatsStore {
    pub fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        toml::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let body = toml::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, body)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn is_favorite(&self, rom_path: &str) -> bool {
        self.entries.get(rom_path).is_some_and(|e| e.favorite)
    }

    pub fn get(&self, rom_path: &str) -> Option<&GamePlayMeta> {
        self.entries.get(rom_path)
    }

    pub fn toggle_favorite(&mut self, platform_id: &str, rom_path: &str, title: &str) -> bool {
        let entry = self
            .entries
            .entry(rom_path.to_string())
            .or_insert_with(|| GamePlayMeta {
                platform_id: platform_id.to_string(),
                rom_path: rom_path.to_string(),
                title: title.to_string(),
                ..Default::default()
            });
        if !platform_id.is_empty() {
            entry.platform_id = platform_id.to_string();
        }
        if !title.is_empty() {
            entry.title = title.to_string();
        }
        entry.favorite = !entry.favorite;
        entry.favorite
    }

    /// Re-key an existing play stats record when a ROM is renamed on disk.
    pub fn rename_rom(&mut self, old_rom_path: &str, new_rom_path: &str, new_title: &str) -> bool {
        if let Some(mut meta) = self.entries.remove(old_rom_path) {
            meta.rom_path = new_rom_path.to_string();
            if !new_title.is_empty() {
                meta.title = new_title.to_string();
            }
            self.entries.insert(new_rom_path.to_string(), meta);
            true
        } else {
            false
        }
    }

    pub fn record_session(
        &mut self,
        platform_id: &str,
        rom_path: &str,
        title: &str,
        duration_secs: u64,
        now_unix: u64,
    ) {
        let entry = self
            .entries
            .entry(rom_path.to_string())
            .or_insert_with(|| GamePlayMeta {
                platform_id: platform_id.to_string(),
                rom_path: rom_path.to_string(),
                title: title.to_string(),
                ..Default::default()
            });
        if !platform_id.is_empty() {
            entry.platform_id = platform_id.to_string();
        }
        if !title.is_empty() {
            entry.title = title.to_string();
        }
        entry.play_count = entry.play_count.saturating_add(1);
        entry.play_seconds = entry.play_seconds.saturating_add(duration_secs);
        entry.last_played_unix = entry.last_played_unix.max(now_unix);
    }

    pub fn recent_entries(&self, limit: usize) -> Vec<&GamePlayMeta> {
        let mut items: Vec<&GamePlayMeta> = self
            .entries
            .values()
            .filter(|e| e.last_played_unix > 0)
            .collect();
        items.sort_by(|a, b| {
            b.last_played_unix
                .cmp(&a.last_played_unix)
                .then_with(|| a.title.cmp(&b.title))
        });
        items.truncate(limit);
        items
    }

    pub fn favorite_entries(&self) -> Vec<&GamePlayMeta> {
        let mut items: Vec<&GamePlayMeta> = self.entries.values().filter(|e| e.favorite).collect();
        items.sort_by(|a, b| {
            a.title
                .to_ascii_lowercase()
                .cmp(&b.title.to_ascii_lowercase())
                .then_with(|| a.title.cmp(&b.title))
        });
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("fluxui-stats-{tag}-{nanos}.toml"))
    }

    #[test]
    fn roundtrip_favorites_and_recent_sorting() {
        let path = temp_file("roundtrip");
        let mut store = PlayStatsStore::default();

        assert!(store.toggle_favorite("gba", "/roms/gba/zelda.gba", "Zelda"));
        assert!(store.is_favorite("/roms/gba/zelda.gba"));
        assert!(!store.toggle_favorite("gba", "/roms/gba/zelda.gba", "Zelda"));
        assert!(!store.is_favorite("/roms/gba/zelda.gba"));
        assert!(store.toggle_favorite("gba", "/roms/gba/zelda.gba", "Zelda"));
        assert!(store.toggle_favorite("ps1", "/roms/ps1/ff7.cue", "Final Fantasy VII"));

        store.record_session("gba", "/roms/gba/zelda.gba", "Zelda", 120, 1000);
        store.record_session("gba", "/roms/gba/zelda.gba", "Zelda", 60, 2000);
        store.record_session("sfc", "/roms/sfc/chrono.sfc", "Chrono Trigger", 300, 1500);

        store.save(&path).unwrap();
        let loaded = PlayStatsStore::load(&path);

        let zelda = loaded.get("/roms/gba/zelda.gba").unwrap();
        assert_eq!(zelda.play_count, 2);
        assert_eq!(zelda.play_seconds, 180);
        assert_eq!(zelda.last_played_unix, 2000);
        assert!(zelda.favorite);

        let recent = loaded.recent_entries(10);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].title, "Zelda");
        assert_eq!(recent[1].title, "Chrono Trigger");

        let favs = loaded.favorite_entries();
        assert_eq!(favs.len(), 2);
        assert_eq!(favs[0].title, "Final Fantasy VII");
        assert_eq!(favs[1].title, "Zelda");

        let mut renamed = loaded;
        assert!(renamed.rename_rom("/roms/gba/zelda.gba", "/roms/gba/minish.gba", "Minish Cap"));
        assert!(renamed.get("/roms/gba/zelda.gba").is_none());
        let minish = renamed.get("/roms/gba/minish.gba").unwrap();
        assert!(minish.favorite);
        assert_eq!(minish.play_seconds, 180);
        assert_eq!(minish.title, "Minish Cap");

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn duration_formatting_covers_ranges() {
        assert_eq!(format_play_duration(0), "");
        assert_eq!(format_play_duration(45), "已玩 45s");
        assert_eq!(format_play_duration(720), "已玩 12m");
        assert_eq!(format_play_duration(5400), "已玩 1.5h");
    }
}
