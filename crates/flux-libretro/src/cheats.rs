//! RetroArch `.cht` cheat file parser, writer, and two-tier (stock eMMC DB + TF-card user) discovery.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Read-only stock AISOS/AisRock libretro-database cheat root mounted from eMMC squashfs.
pub const STOCK_CHEAT_DB_ROOT: &str = "/run/emmc-sys/usr/share/libretro-database/cht";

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

pub fn default_stock_cheats_dir() -> PathBuf {
    std::env::var_os("FLUXUI_STOCK_CHEATS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(STOCK_CHEAT_DB_ROOT))
}

/// Map FluxUI platform IDs to libretro-database `cht/<System>` subdirectory names.
pub fn stock_cheat_subdirs(platform_id: &str) -> &'static [&'static str] {
    match platform_id.trim().to_ascii_lowercase().as_str() {
        "fc" | "nes" => &["Nintendo - Nintendo Entertainment System"],
        "sfc" | "snes" => &["Nintendo - Super Nintendo Entertainment System"],
        "gb" => &["Nintendo - Game Boy"],
        "gbc" => &["Nintendo - Game Boy Color"],
        "gba" => &["Nintendo - Game Boy Advance"],
        "n64" => &["Nintendo - Nintendo 64"],
        "nds" => &["Nintendo - Nintendo DS"],
        "vb" => &["Nintendo - Virtual Boy"],
        "fds" => &["Nintendo - Family Computer Disk System"],
        "poke" => &["Nintendo - Pokemon Mini"],
        "md" | "genesis" => &["Sega - Mega Drive - Genesis"],
        "sms" => &["Sega - Master System - Mark III"],
        "gg" => &["Sega - Game Gear"],
        "segacd" => &["Sega - Mega-CD - Sega CD"],
        "sega32x" | "32x" => &["Sega - 32X"],
        "ss" | "saturn" => &["Sega - Saturn"],
        "dc" => &["Sega - Dreamcast"],
        "ps1" | "psx" => &["Sony - PlayStation"],
        "psp" => &["Sony - PlayStation Portable"],
        "pce" => &["NEC - PC Engine - TurboGrafx 16"],
        "pcecd" => &["NEC - PC Engine CD - TurboGrafx-CD"],
        "ngp" => &["SNK - Neo Geo Pocket"],
        "ngpc" => &["SNK - Neo Geo Pocket Color"],
        "ws" => &["Bandai - WonderSwan"],
        "wsc" => &["Bandai - WonderSwan Color"],
        "fbneo" | "cps1" | "cps2" | "cps3" | "neogeo" | "mame" | "arcade" | "pgm" | "naomi"
        | "atomiswave" => &["FBNeo - Arcade Games", "MAME"],
        "atari2600" => &["Atari - 2600"],
        "atari5200" => &["Atari - 5200"],
        "atari7800" => &["Atari - 7800"],
        "lynx" => &["Atari - Lynx"],
        "jaguar" => &["Atari - Jaguar"],
        "coleco" => &["Coleco - ColecoVision"],
        "msx" | "msx2" => &["Microsoft - MSX - MSX2 - MSX2P - MSX Turbo R"],
        "dos" => &["DOS"],
        "intellivision" => &["Mattel - Intellivision"],
        "3do" => &["The 3DO Company - 3DO"],
        _ => &[],
    }
}

/// Strip parenthesized/bracketed region/version tags like `(USA)`, `[!]`, and normalize separators
/// so ROM filenames can match libretro-database `.cht` titles even when region tags differ.
fn normalize_rom_stem(stem: &str) -> String {
    let mut cleaned = String::with_capacity(stem.len());
    let mut depth_paren = 0u32;
    let mut depth_brack = 0u32;
    for ch in stem.chars() {
        match ch {
            '(' => depth_paren = depth_paren.saturating_add(1),
            ')' => depth_paren = depth_paren.saturating_sub(1),
            '[' => depth_brack = depth_brack.saturating_add(1),
            ']' => depth_brack = depth_brack.saturating_sub(1),
            _ if depth_paren == 0 && depth_brack == 0 => cleaned.push(ch),
            _ => {}
        }
    }
    let mut out = String::with_capacity(cleaned.len());
    let mut prev_space = true;
    for ch in cleaned.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

fn find_cht_in_dir(dir: &Path, stem: &str, allow_normalized: bool) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let exact = dir.join(format!("{stem}.cht"));
    if exact.is_file() {
        return Some(exact);
    }
    let target_lower = stem.to_ascii_lowercase();
    let target_norm = if allow_normalized {
        let n = normalize_rom_stem(stem);
        (!n.is_empty()).then_some(n)
    } else {
        None
    };
    let entries = fs::read_dir(dir).ok()?;
    let mut norm_match: Option<PathBuf> = None;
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
            if norm_match.is_none() {
                if let Some(ref tn) = target_norm {
                    if normalize_rom_stem(s) == *tn {
                        norm_match = Some(p);
                    }
                }
            }
        }
    }
    norm_match
}

/// Find `/mnt/sdcard/Cheats/<platform>/<rom_stem>.cht` with case-insensitive stem matching.
pub fn find_cheat_file(cheats_root: &Path, platform_id: &str, rom_path: &Path) -> Option<PathBuf> {
    let dir = cheats_root.join(platform_id);
    let stem = rom_path.file_stem()?.to_str()?;
    find_cht_in_dir(&dir, stem, false)
}

/// Find a matching read-only stock `.cht` file in `/run/emmc-sys/usr/share/libretro-database/cht/<System>/`.
pub fn find_stock_cheat_file(
    stock_root: &Path,
    platform_id: &str,
    rom_path: &Path,
) -> Option<PathBuf> {
    if !stock_root.is_dir() {
        return None;
    }
    let stem = rom_path.file_stem()?.to_str()?;
    for subdir in stock_cheat_subdirs(platform_id) {
        let dir = stock_root.join(subdir);
        if let Some(found) = find_cht_in_dir(&dir, stem, true) {
            return Some(found);
        }
    }
    None
}

/// Return the writable TF-card cheat save path for a ROM (reusing an existing user `.cht` if present,
/// otherwise `<cheats_root>/<platform_id>/<rom_stem>.cht`). Never points to stock eMMC DB.
pub fn user_cheat_save_path(cheats_root: &Path, platform_id: &str, rom_path: &Path) -> PathBuf {
    if let Some(existing) = find_cheat_file(cheats_root, platform_id, rom_path) {
        return existing;
    }
    let stem = rom_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("game");
    cheats_root.join(platform_id).join(format!("{stem}.cht"))
}

/// Merge read-only stock DB cheats with user TF-card supplement/override cheats.
/// Matching codes in `user` override `enabled` (and `desc` if non-empty); extra entries in `user` are appended.
pub fn merge_stock_and_user(stock: Option<CheatSet>, user: Option<CheatSet>) -> CheatSet {
    let mut entries = stock.map(|s| s.entries).unwrap_or_default();
    if let Some(u) = user {
        for u_entry in u.entries {
            let u_code = u_entry.code.trim().to_ascii_lowercase();
            let u_desc = u_entry.desc.trim().to_ascii_lowercase();
            let existing_idx = entries
                .iter()
                .position(|e| {
                    e.code.trim().to_ascii_lowercase() == u_code
                        && e.desc.trim().to_ascii_lowercase() == u_desc
                })
                .or_else(|| {
                    entries
                        .iter()
                        .position(|e| e.code.trim().to_ascii_lowercase() == u_code)
                });
            if let Some(idx) = existing_idx {
                let target = &mut entries[idx];
                target.enabled = u_entry.enabled;
                if !u_entry.desc.trim().is_empty() {
                    target.desc = u_entry.desc;
                }
            } else {
                entries.push(u_entry);
            }
        }
    }
    for (i, entry) in entries.iter_mut().enumerate() {
        entry.index = i;
    }
    CheatSet { entries }
}

/// Load merged cheats (stock DB + user TF supplement) and return `(merged_set, writable_tf_path, found_any)`.
pub fn load_merged_cheats(
    cheats_root: &Path,
    stock_root: &Path,
    platform_id: &str,
    rom_path: &Path,
) -> (CheatSet, PathBuf, bool) {
    let stock_set = find_stock_cheat_file(stock_root, platform_id, rom_path)
        .and_then(|p| CheatSet::load_file(&p).ok());
    let user_path_opt = find_cheat_file(cheats_root, platform_id, rom_path);
    let user_set = user_path_opt
        .as_deref()
        .and_then(|p| CheatSet::load_file(p).ok());
    let found_any = stock_set.is_some() || user_set.is_some();
    let save_path = user_path_opt
        .unwrap_or_else(|| user_cheat_save_path(cheats_root, platform_id, rom_path));
    let merged = merge_stock_and_user(stock_set, user_set);
    (merged, save_path, found_any)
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

    #[test]
    fn merges_stock_db_and_user_supplement_with_copy_on_write_tf_save_path() {
        let root = std::env::temp_dir().join(format!("fluxui_cht_merge_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let user_root = root.join("user_cheats");
        let stock_root = root.join("stock_cht");
        let gba_stock = stock_root.join("Nintendo - Game Boy Advance");
        fs::create_dir_all(&gba_stock).unwrap();
        fs::create_dir_all(user_root.join("gba")).unwrap();

        let stock_file = gba_stock.join("Pokemon - Emerald Version (USA, Europe).cht");
        fs::write(
            &stock_file,
            r#"
cheats = 2
cheat0_desc = "Infinite Money"
cheat0_code = "820257BC 423F"
cheat0_enable = false
cheat1_desc = "Master Ball"
cheat1_code = "82025840 0001"
cheat1_enable = false
"#,
        )
        .unwrap();

        // User ROM has different region tag -> normalized match finds stock DB file.
        let rom = Path::new("/mnt/sdcard/Games/GBA/Pokemon - Emerald Version (CHS) [!].gba");
        let (mut merged, save_path, found_any) =
            load_merged_cheats(&user_root, &stock_root, "gba", rom);
        assert!(found_any);
        assert_eq!(merged.entries.len(), 2);
        assert!(save_path.starts_with(&user_root));
        assert!(!save_path.starts_with(&stock_root));

        // User supplements a custom cheat and toggles a stock cheat on TF card.
        merged.entries[0].enabled = true;
        merged.entries.push(CheatEntry {
            index: 2,
            desc: "Custom Walk Through Walls".into(),
            code: "7881A409 E2026E0C".into(),
            enabled: true,
        });
        merged.save_atomic(&save_path).unwrap();

        // Reloading merges stock DB + user TF supplement cleanly without modifying stock file.
        let (reloaded, _, found_again) = load_merged_cheats(&user_root, &stock_root, "gba", rom);
        assert!(found_again);
        assert_eq!(reloaded.entries.len(), 3);
        assert!(reloaded.entries[0].enabled);
        assert!(!reloaded.entries[1].enabled);
        assert_eq!(reloaded.entries[2].desc, "Custom Walk Through Walls");
        assert!(reloaded.entries[2].enabled);

        let stock_after = CheatSet::load_file(&stock_file).unwrap();
        assert!(!stock_after.entries[0].enabled);

        let _ = fs::remove_dir_all(&root);
    }
}
