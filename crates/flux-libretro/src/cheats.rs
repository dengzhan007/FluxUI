//! RetroArch `.cht` cheat file parser, writer, and platform/ROM discovery.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheatEntry {
    pub index: usize,
    pub desc: String,
    pub code: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheatSet {
    pub entries: Vec<CheatEntry>,
}

pub fn default_cheats_dir() -> PathBuf {
    std::env::var_os("FLUXUI_CHEATS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Cheats"))
}

/// Find `/mnt/sdcard/Cheats/<platform>/<rom_stem>.cht` with case-insensitive stem matching.
pub fn find_cheat_file(cheats_root: &Path, platform_id: &str, rom_path: &Path) -> Option<PathBuf> {
    let dir = cheats_root.join(platform_id);
    if !dir.is_dir() {
        return None;
    }
    let stem = rom_path.file_stem()?.to_str()?;
    let exact = dir.join(format!("{stem}.cht"));
    if exact.is_file() {
        return Some(exact);
    }
    let target_lower = stem.to_ascii_lowercase();
    let entries = fs::read_dir(&dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let is_cht = p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("cht"));
        if !is_cht {
            continue;
        }
        if let Some(s) = p.file_stem().and_then(|s| s.to_str()) {
            if s.to_ascii_lowercase() == target_lower {
                return Some(p);
            }
        }
    }
    None
}

fn unquote(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2 && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\''))) {
        t[1..t.len() - 1].replace("\\\"", "\"")
    } else {
        t.to_string()
    }
}

fn parse_bool(raw: &str) -> bool {
    matches!(
        unquote(raw).to_ascii_lowercase().as_str(),
        "true" | "1" | "yes" | "on"
    )
}

impl CheatSet {
    pub fn parse_str(src: &str) -> Self {
        let mut count: Option<usize> = None;
        let mut descs: BTreeMap<usize, String> = BTreeMap::new();
        let mut codes: BTreeMap<usize, String> = BTreeMap::new();
        let mut enables: BTreeMap<usize, bool> = BTreeMap::new();

        for raw_line in src.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            if key == "cheats" {
                count = unquote(val).parse::<usize>().ok();
                continue;
            }
            if let Some(rest) = key.strip_prefix("cheat") {
                if let Some((idx_str, field)) = rest.split_once('_') {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        match field {
                            "desc" => {
                                descs.insert(idx, unquote(val));
                            }
                            "code" => {
                                codes.insert(idx, unquote(val));
                            }
                            "enable" => {
                                enables.insert(idx, parse_bool(val));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        let max_idx = count
            .unwrap_or_else(|| {
                descs
                    .keys()
                    .chain(codes.keys())
                    .chain(enables.keys())
                    .copied()
                    .max()
                    .map(|m| m + 1)
                    .unwrap_or(0)
            });

        let mut entries = Vec::new();
        for i in 0..max_idx {
            let Some(code) = codes.get(&i).cloned() else {
                continue;
            };
            if code.trim().is_empty() {
                continue;
            }
            let desc = descs
                .get(&i)
                .cloned()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Cheat #{}", i + 1));
            let enabled = enables.get(&i).copied().unwrap_or(false);
            entries.push(CheatEntry {
                index: i,
                desc,
                code,
                enabled,
            });
        }
        Self { entries }
    }

    pub fn load_file(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed to read cheat file {}: {e}", path.display()))?;
        Ok(Self::parse_str(&raw))
    }

    pub fn to_cht_string(&self) -> String {
        let mut out = format!("cheats = {}\n\n", self.entries.len());
        for (i, entry) in self.entries.iter().enumerate() {
            let desc = entry.desc.replace('"', "\\\"");
            let code = entry.code.replace('"', "\\\"");
            out.push_str(&format!(
                "cheat{i}_desc = \"{desc}\"\ncheat{i}_code = \"{code}\"\ncheat{i}_enable = {}\n\n",
                if entry.enabled { "true" } else { "false" }
            ));
        }
        out
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create cheat dir {}: {e}", parent.display()))?;
        }
        let mut tmp_os = path.as_os_str().to_os_string();
        tmp_os.push(".tmp");
        let tmp = PathBuf::from(tmp_os);
        fs::write(&tmp, self.to_cht_string())
            .map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("failed to rename {}: {e}", path.display())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_toggles_and_roundtrips_cht_file() {
        let src = r#"
# GBA Pokemon Emerald cheats
cheats = 2

cheat0_desc = "Infinite Money"
cheat0_code = "820257BC 423F"
cheat0_enable = false

cheat1_desc = "Rare Candy"
cheat1_code = "82025840 0044"
cheat1_enable = true
"#;
        let mut set = CheatSet::parse_str(src);
        assert_eq!(set.entries.len(), 2);
        assert_eq!(set.entries[0].desc, "Infinite Money");
        assert!(!set.entries[0].enabled);
        assert_eq!(set.entries[1].code, "82025840 0044");
        assert!(set.entries[1].enabled);

        set.entries[0].enabled = true;
        set.entries[1].enabled = false;

        let root = std::env::temp_dir().join(format!("fluxui_cht_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let cht_path = root.join("gba").join("Pokemon.cht");
        set.save_atomic(&cht_path).unwrap();

        let found = find_cheat_file(&root, "gba", Path::new("/roms/pokemon.gba")).unwrap();
        assert_eq!(found.canonicalize().unwrap(), cht_path.canonicalize().unwrap());

        let reloaded = CheatSet::load_file(&found).unwrap();
        assert!(reloaded.entries[0].enabled);
        assert!(!reloaded.entries[1].enabled);
        let _ = fs::remove_dir_all(&root);
    }
}
