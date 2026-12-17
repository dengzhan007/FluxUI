use crate::platform::{PlatformCatalog, PlatformDef};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameEntry {
    pub id: String,
    pub title: String,
    pub rom_path: PathBuf,
    pub cover_path: Option<PathBuf>,
    pub disc_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct PlatformLibrary {
    pub platform: PlatformDef,
    pub games: Vec<GameEntry>,
}

#[derive(Debug, Default)]
struct GamelistMeta {
    name: Option<String>,
    image: Option<PathBuf>,
}

/// Scan all platforms under `games_root`, hiding platforms with zero ROMs.
pub fn scan_library(catalog: &PlatformCatalog, games_root: &Path) -> Vec<PlatformLibrary> {
    catalog
        .platforms
        .iter()
        .filter_map(|platform| {
            let games = scan_platform(platform, games_root);
            if games.is_empty() {
                None
            } else {
                Some(PlatformLibrary {
                    platform: platform.clone(),
                    games,
                })
            }
        })
        .collect()
}

/// Scan one platform directory with multi-disc folding and optional gamelist.xml metadata.
pub fn scan_platform(platform: &PlatformDef, games_root: &Path) -> Vec<GameEntry> {
    let dir = games_root.join(&platform.rom_dir);
    let entries = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(_) => return Vec::new(),
    };

    let allowed: HashSet<String> = platform
        .extensions
        .iter()
        .map(|ext| ext.trim_start_matches('.').to_ascii_lowercase())
        .collect();

    let meta = load_gamelist_xml(&dir);

    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .map(|e| allowed.contains(&e.to_ascii_lowercase()))
                .unwrap_or(false)
        })
        .collect();
    files.sort();

    // Hide raw .bin/.img tracks when a .cue/.chd/.m3u with the same stem exists.
    let preferred_stems: HashSet<String> = files
        .iter()
        .filter(|p| {
            matches!(
                p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .as_deref(),
                Some("m3u" | "cue" | "chd")
            )
        })
        .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(|s| s.to_ascii_lowercase()))
        .collect();

    let mut grouped: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for path in files {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if matches!(ext.as_str(), "bin" | "img")
            && preferred_stems.contains(&stem.to_ascii_lowercase())
        {
            continue;
        }
        let base_key = strip_disc_suffix(stem);
        grouped.entry(base_key).or_default().push(path);
    }

    let mut result = Vec::with_capacity(grouped.len());
    for (base_title, mut paths) in grouped {
        paths.sort();
        let primary = paths[0].clone();
        let rel_key = primary
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let info = meta.get(&rel_key);
        let title = info
            .and_then(|m| m.name.clone())
            .unwrap_or_else(|| base_title.clone());
        let cover_path = find_imgs_cover(&dir, &primary)
            .or_else(|| info.and_then(|m| m.image.clone()));
        result.push(GameEntry {
            id: format!("{}:{}", platform.id, rel_key),
            title,
            rom_path: primary,
            cover_path,
            disc_paths: paths,
        });
    }
    result
}

fn find_imgs_cover(platform_dir: &Path, rom_path: &Path) -> Option<PathBuf> {
    let stem = rom_path.file_stem().and_then(|s| s.to_str())?;
    let base_stem = strip_disc_suffix(stem);
    for folder in ["Imgs", "imgs"] {
        let dir = platform_dir.join(folder);
        if !dir.is_dir() {
            continue;
        }
        for candidate_stem in [stem, base_stem.as_str()] {
            if candidate_stem.is_empty() {
                continue;
            }
            for ext in ["png", "jpg", "jpeg", "PNG", "JPG", "JPEG"] {
                let p = dir.join(format!("{candidate_stem}.{ext}"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn strip_disc_suffix(stem: &str) -> String {
    let lower = stem.to_ascii_lowercase();
    for marker in [" (disc ", " (disk ", " [disc ", " [disk "] {
        if let Some(idx) = lower.find(marker) {
            return stem[..idx].trim().to_string();
        }
    }
    stem.trim().to_string()
}

fn load_gamelist_xml(platform_dir: &Path) -> HashMap<String, GamelistMeta> {
    let mut map = HashMap::new();
    let xml_path = platform_dir.join("gamelist.xml");
    let Ok(xml) = fs::read_to_string(&xml_path) else {
        return map;
    };
    let Ok(doc) = roxmltree::Document::parse(&xml) else {
        return map;
    };
    for node in doc.descendants().filter(|n| n.has_tag_name("game")) {
        let mut path_val = None;
        let mut name_val = None;
        let mut img_val = None;
        for child in node.children().filter(|c| c.is_element()) {
            match child.tag_name().name() {
                "path" => path_val = child.text().map(|t| t.trim().to_string()),
                "name" => name_val = child.text().map(|t| t.trim().to_string()),
                "image" => img_val = child.text().map(|t| t.trim().to_string()),
                _ => {}
            }
        }
        if let Some(p) = path_val {
            let file_name = Path::new(&p)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&p)
                .to_string();
            let image = img_val.map(|rel| {
                let cleaned = rel.strip_prefix("./").unwrap_or(&rel);
                platform_dir.join(cleaned)
            });
            map.insert(
                file_name,
                GamelistMeta {
                    name: name_val,
                    image,
                },
            );
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{MediaType, PlatformCategory, RunnerKind};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("fluxui-{tag}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn folds_multi_disc_and_hides_bin_tracks() {
        let root = temp_dir("scanner");
        let ps_dir = root.join("PS");
        fs::create_dir_all(&ps_dir).unwrap();
        fs::write(ps_dir.join("FF7 (Disc 1).cue"), b"").unwrap();
        fs::write(ps_dir.join("FF7 (Disc 1).bin"), b"").unwrap();
        fs::write(ps_dir.join("FF7 (Disc 2).cue"), b"").unwrap();
        fs::write(ps_dir.join("FF7 (Disc 2).bin"), b"").unwrap();
        fs::write(
            ps_dir.join("gamelist.xml"),
            r#"<gameList><game><path>./FF7 (Disc 1).cue</path><name>最终幻想 VII</name><image>./images/ff7.png</image></game></gameList>"#,
        )
        .unwrap();

        let ps1 = PlatformDef {
            id: "ps1".into(),
            name: "PlayStation".into(),
            category: PlatformCategory::DiscConsole,
            media_type: MediaType::Disc,
            theme_color: "#0984E3".into(),
            led_color: "cyan".into(),
            rom_dir: "PS".into(),
            extensions: vec!["cue".into(), "bin".into()],
            runner: RunnerKind::EmmcBridge,
            core: "duckstation".into(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            save_rule: None,
        };

        let games = scan_platform(&ps1, &root);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].title, "最终幻想 VII");
        assert_eq!(games[0].disc_paths.len(), 2);
        assert!(games[0].cover_path.as_ref().unwrap().ends_with("images/ff7.png"));

        let _ = fs::remove_dir_all(&root);
    }
}
