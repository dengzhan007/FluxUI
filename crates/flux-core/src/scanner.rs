use crate::pegasus::PegasusMetaEntry;
use crate::platform::{PlatformCatalog, PlatformDef};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameEntry {
    pub id: String,
    pub title: String,
    pub rom_path: PathBuf,
    pub cover_path: Option<PathBuf>,
    pub disc_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformLibrary {
    pub platform: PlatformDef,
    pub games: Vec<GameEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LibraryCacheEnvelope {
    version: u32,
    games_root: PathBuf,
    libraries: Vec<PlatformLibrary>,
}

const LIBRARY_CACHE_VERSION: u32 = 1;

/// Load a previously persisted ROM library snapshot when schema version and `games_root` match.
pub fn load_library_cache(cache_path: &Path, games_root: &Path) -> Option<Vec<PlatformLibrary>> {
    let raw = fs::read(cache_path).ok()?;
    let env: LibraryCacheEnvelope = serde_json::from_slice(&raw).ok()?;
    if env.version != LIBRARY_CACHE_VERSION || env.games_root != games_root {
        return None;
    }
    Some(env.libraries)
}

/// Atomically persist the scanned ROM library snapshot so subsequent cold boots skip
/// synchronous TF-card directory scans and refresh in the background instead.
pub fn save_library_cache(cache_path: &Path, games_root: &Path, libraries: &[PlatformLibrary]) {
    let Some(parent) = cache_path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let env = LibraryCacheEnvelope {
        version: LIBRARY_CACHE_VERSION,
        games_root: games_root.to_path_buf(),
        libraries: libraries.to_vec(),
    };
    let Ok(bytes) = serde_json::to_vec(&env) else {
        return;
    };
    let tmp = cache_path.with_extension("json.tmp");
    if fs::write(&tmp, bytes).is_ok() {
        let _ = fs::rename(&tmp, cache_path);
    }
}

#[derive(Debug, Default)]
struct GamelistMeta {
    name: Option<String>,
    image: Option<PathBuf>,
}

struct GamesRootIndex {
    exact: HashMap<String, PathBuf>,
    lower: HashMap<String, PathBuf>,
}

impl GamesRootIndex {
    fn build(games_root: &Path) -> Self {
        let mut exact = HashMap::new();
        let mut lower = HashMap::new();
        let Ok(entries) = fs::read_dir(games_root) else {
            return Self { exact, lower };
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            let is_dir = ft.is_dir() || (ft.is_symlink() && path.is_dir());
            if !is_dir {
                continue;
            }
            if let Some(name) = entry.file_name().to_str() {
                let lower_key = name.to_ascii_lowercase();
                exact.insert(name.to_string(), path.clone());
                lower.entry(lower_key).or_insert(path);
            }
        }
        Self { exact, lower }
    }

    fn resolve(&self, games_root: &Path, rom_dir: &str) -> Option<PathBuf> {
        if rom_dir.contains('/') || rom_dir.contains('\\') {
            return find_platform_dir(games_root, rom_dir);
        }
        if let Some(path) = self.exact.get(rom_dir) {
            return Some(path.clone());
        }
        self.lower.get(&rom_dir.to_ascii_lowercase()).cloned()
    }
}

/// Scan all platforms under `games_root`, hiding platforms with zero ROMs.
/// Reads `games_root` once into a directory index so missing platforms never
/// trigger repeated `read_dir` + `stat` scans on cold TF cards.
pub fn scan_library(catalog: &PlatformCatalog, games_root: &Path) -> Vec<PlatformLibrary> {
    let root_index = GamesRootIndex::build(games_root);
    catalog
        .platforms
        .iter()
        .filter_map(|platform| {
            let dir = root_index.resolve(games_root, &platform.rom_dir)?;
            let games = scan_platform_dir(platform, &dir);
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

pub fn find_platform_dir(games_root: &Path, rom_dir: &str) -> Option<PathBuf> {
    let exact = games_root.join(rom_dir);
    if exact.is_dir() {
        return Some(exact);
    }
    let entries = fs::read_dir(games_root).ok()?;
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if ft.is_dir() || (ft.is_symlink() && path.is_dir()) {
            if let Some(name) = entry.file_name().to_str() {
                if name.eq_ignore_ascii_case(rom_dir) {
                    return Some(path);
                }
            }
        }
    }
    None
}

/// Return the normalized relative subdirectory of `rom_path` inside `platform_dir`,
/// or `None` when the ROM sits directly at the platform root.
pub fn game_rel_dir(rom_path: &Path, platform_dir: &Path) -> Option<String> {
    let parent = rom_path.parent()?;
    let rel = parent.strip_prefix(platform_dir).ok()?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        if let std::path::Component::Normal(s) = comp {
            if let Some(st) = s.to_str() {
                if !st.is_empty() {
                    parts.push(st);
                }
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn should_skip_subdir(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "images"
                | "imgs"
                | "media"
                | "videos"
                | "manuals"
                | "bezels"
                | "saves"
                | "bios"
                | "yabasanshiro"
                | "flycast"
                | "ppsspp"
                | "drastic"
                | "states"
                | "savestates"
                | "cheats"
                | "system"
                | "portmaster"
        )
}

fn should_skip_rom_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return true;
    };
    if name.starts_with('.') {
        return true;
    }
    matches!(
        name.to_ascii_lowercase().as_str(),
        "backup.bin"
            | "bkram.bin"
            | "nvmem.bin"
            | "dc_flash.bin"
            | "dc_boot.bin"
            | "saturn_bios.bin"
            | "sega_101.bin"
            | "mpr-17933.bin"
    )
}

fn collect_rom_files_recursive(
    dir: &Path,
    allowed: &HashSet<String>,
    depth_left: u8,
    out: &mut Vec<PathBuf>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let p = entry.path();
        let is_file = ft.is_file() || (ft.is_symlink() && p.is_file());
        if is_file {
            if !should_skip_rom_file(&p)
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| allowed.contains(&e.to_ascii_lowercase()))
            {
                out.push(p);
            }
        } else if depth_left > 0 && (ft.is_dir() || (ft.is_symlink() && p.is_dir())) {
            let skip = entry.file_name().to_str().is_none_or(should_skip_subdir);
            if !skip {
                collect_rom_files_recursive(&p, allowed, depth_left - 1, out);
            }
        }
    }
}

/// Scan one platform directory (up to 2 subdirectories deep) with multi-disc folding and
/// optional `pegasus_meta.json` / `gamelist.xml` metadata.
pub fn scan_platform(platform: &PlatformDef, games_root: &Path) -> Vec<GameEntry> {
    let Some(dir) = find_platform_dir(games_root, &platform.rom_dir) else {
        return Vec::new();
    };
    scan_platform_dir(platform, &dir)
}

fn scan_platform_dir(platform: &PlatformDef, dir: &Path) -> Vec<GameEntry> {
    let allowed: HashSet<String> = platform
        .extensions
        .iter()
        .map(|ext| ext.trim_start_matches('.').to_ascii_lowercase())
        .collect();

    let mut files: Vec<PathBuf> = Vec::new();
    collect_rom_files_recursive(dir, &allowed, 2, &mut files);
    if files.is_empty() {
        return Vec::new();
    }
    files.sort();

    let meta = load_gamelist_xml(dir);
    let pegasus_meta = load_pegasus_meta(dir);
    let imgs_covers = ImgsCoverIndex::build(dir);

    // Hide raw .bin/.img tracks when a .cue/.chd/.m3u with the same stem exists in the same directory.
    let preferred_stems: HashSet<(PathBuf, String)> = files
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
        .filter_map(|p| {
            let parent = p.parent()?.to_path_buf();
            let stem = p.file_stem()?.to_str()?.to_ascii_lowercase();
            Some((parent, stem))
        })
        .collect();

    let mut grouped: BTreeMap<(PathBuf, String), Vec<PathBuf>> = BTreeMap::new();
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
        let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
        if matches!(ext.as_str(), "bin" | "img")
            && preferred_stems.contains(&(parent.clone(), stem.to_ascii_lowercase()))
        {
            continue;
        }
        let base_key = strip_disc_suffix(stem);
        grouped.entry((parent, base_key)).or_default().push(path);
    }

    let mut result = Vec::with_capacity(grouped.len());
    for ((_, base_title), mut paths) in grouped {
        paths.sort();
        let primary = paths[0].clone();
        let rel_key = primary
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let stem_key = primary
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let info = meta.get(&rel_key);
        let pegasus_title = pegasus_meta
            .get(stem_key)
            .or_else(|| pegasus_meta.get(&base_title))
            .map(|e| e.title.trim())
            .filter(|t| !t.is_empty())
            .map(ToString::to_string);
        let title = pegasus_title
            .or_else(|| info.and_then(|m| m.name.clone()))
            .unwrap_or_else(|| base_title.clone());
        let cover_path = imgs_covers
            .find(&primary)
            .or_else(|| info.and_then(|m| m.image.clone()));
        result.push(GameEntry {
            id: format!("{}:{rel_key}", platform.id),
            title,
            rom_path: primary,
            cover_path,
            disc_paths: paths,
        });
    }
    result.sort_by(|a, b| {
        a.title
            .to_ascii_lowercase()
            .cmp(&b.title.to_ascii_lowercase())
            .then_with(|| a.title.cmp(&b.title))
    });
    result
}

fn load_pegasus_meta(platform_dir: &Path) -> BTreeMap<String, PegasusMetaEntry> {
    let path = platform_dir.join("pegasus_meta.json");
    fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

struct ImgsCoverIndex {
    exact: HashMap<String, (u8, PathBuf)>,
    lower: HashMap<String, (u8, PathBuf)>,
}

impl ImgsCoverIndex {
    fn ext_rank(ext: &str) -> Option<u8> {
        match ext {
            "png" => Some(0),
            "jpg" => Some(1),
            "jpeg" => Some(2),
            "PNG" => Some(3),
            "JPG" => Some(4),
            "JPEG" => Some(5),
            _ => None,
        }
    }

    fn build(platform_dir: &Path) -> Self {
        let mut exact: HashMap<String, (u8, PathBuf)> = HashMap::new();
        let mut lower: HashMap<String, (u8, PathBuf)> = HashMap::new();
        for (folder_idx, folder) in ["Imgs", "imgs"].iter().enumerate() {
            let dir = platform_dir.join(folder);
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            let folder_base = (folder_idx as u8) * 8;
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                let p = entry.path();
                if !(ft.is_file() || (ft.is_symlink() && p.is_file())) {
                    continue;
                }
                let Some(ext) = p.extension().and_then(|e| e.to_str()) else {
                    continue;
                };
                let Some(ext_rank) = Self::ext_rank(ext) else {
                    continue;
                };
                let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let rank = folder_base + ext_rank;
                match exact.get(stem) {
                    Some((cur, _)) if *cur <= rank => {}
                    _ => {
                        exact.insert(stem.to_string(), (rank, p.clone()));
                    }
                }
                let lower_key = stem.to_ascii_lowercase();
                match lower.get(&lower_key) {
                    Some((cur, _)) if *cur <= rank => {}
                    _ => {
                        lower.insert(lower_key, (rank, p));
                    }
                }
            }
        }
        Self { exact, lower }
    }

    fn lookup_stem(&self, stem: &str) -> Option<PathBuf> {
        if stem.is_empty() {
            return None;
        }
        if let Some((_, p)) = self.exact.get(stem) {
            return Some(p.clone());
        }
        self.lower
            .get(&stem.to_ascii_lowercase())
            .map(|(_, p)| p.clone())
    }

    fn find(&self, rom_path: &Path) -> Option<PathBuf> {
        if self.exact.is_empty() {
            return None;
        }
        let stem = rom_path.file_stem().and_then(|s| s.to_str())?;
        if let Some(p) = self.lookup_stem(stem) {
            return Some(p);
        }
        let base_stem = strip_disc_suffix(stem);
        if base_stem != stem {
            return self.lookup_stem(&base_stem);
        }
        None
    }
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
            wayland: false,
            save_rule: None,
            perf_profile: None,
        };

        let games = scan_platform(&ps1, &root);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].title, "最终幻想 VII");
        assert_eq!(games[0].disc_paths.len(), 2);
        assert!(games[0].cover_path.as_ref().unwrap().ends_with("images/ff7.png"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scans_nested_subdirs_skips_media_and_extracts_rel_dir() {
        let root = temp_dir("scanner-subdir");
        let ports_dir = root.join("PORTS");
        let celeste_sub = ports_dir.join("celeste64");
        let nested_sub = celeste_sub.join("cn");
        let images_sub = ports_dir.join("images");
        fs::create_dir_all(&nested_sub).unwrap();
        fs::create_dir_all(&images_sub).unwrap();
        fs::write(ports_dir.join("Celeste64.sh"), b"").unwrap();
        fs::write(celeste_sub.join("SubGame.sh"), b"").unwrap();
        fs::write(nested_sub.join("DeepGame.sh"), b"").unwrap();
        fs::write(images_sub.join("ignored.sh"), b"").unwrap();

        let ports = PlatformDef {
            id: "ports".into(),
            name: "PortMaster".into(),
            category: PlatformCategory::Ports,
            media_type: MediaType::Arcade,
            theme_color: "#00D2D3".into(),
            led_color: "rainbow".into(),
            rom_dir: "Ports".into(),
            extensions: vec!["sh".into()],
            runner: RunnerKind::EmmcBridge,
            core: "/bin/bash".into(),
            args: vec!["{chroot_rom}".into()],
            env: BTreeMap::new(),
            wayland: false,
            save_rule: None,
            perf_profile: None,
        };

        let games = scan_platform(&ports, &root);
        let titles: Vec<&str> = games.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, vec!["Celeste64", "DeepGame", "SubGame"]);
        assert_eq!(game_rel_dir(&games[0].rom_path, &ports_dir), None);
        assert_eq!(
            game_rel_dir(&games[1].rom_path, &ports_dir).as_deref(),
            Some("celeste64/cn")
        );
        assert_eq!(
            game_rel_dir(&games[2].rom_path, &ports_dir).as_deref(),
            Some("celeste64")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn prefers_pegasus_meta_chinese_title_and_imgs_cover() {
        let root = temp_dir("scanner-pegasus");
        let gba_dir = root.join("GBA");
        fs::create_dir_all(gba_dir.join("Imgs")).unwrap();
        fs::write(gba_dir.join("zelda_minish.gba"), b"ROM").unwrap();
        fs::write(gba_dir.join("Imgs/zelda_minish.png"), b"PNG").unwrap();
        fs::write(
            gba_dir.join("pegasus_meta.json"),
            r#"{"zelda_minish":{"title":"塞尔达传说 缩小帽","description":"经典掌机佳作"}}"#,
        )
        .unwrap();

        let gba = PlatformDef {
            id: "gba".into(),
            name: "Game Boy Advance".into(),
            category: PlatformCategory::Handheld,
            media_type: MediaType::Cart,
            theme_color: "#6C5CE7".into(),
            led_color: "blue".into(),
            rom_dir: "GBA".into(),
            extensions: vec!["gba".into()],
            runner: RunnerKind::Retroarch,
            core: "mgba_libretro.so".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            wayland: false,
            save_rule: None,
            perf_profile: None,
        };

        let games = scan_platform(&gba, &root);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].title, "塞尔达传说 缩小帽");
        assert!(games[0]
            .cover_path
            .as_ref()
            .unwrap()
            .ends_with("Imgs/zelda_minish.png"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skips_emulator_internal_subdirs_and_backup_bin_files() {
        let root = temp_dir("scanner-skip-emu-data");
        let saturn_dir = root.join("SATURN");
        let yaba_dir = saturn_dir.join("YabaSanshiro/yabasanshiro");
        fs::create_dir_all(&yaba_dir).unwrap();
        fs::write(yaba_dir.join("backup.bin"), b"BKRAM").unwrap();
        fs::write(saturn_dir.join("backup.bin"), b"BKRAM").unwrap();
        fs::write(saturn_dir.join("saturn_bios.bin"), b"BIOS").unwrap();
        fs::write(saturn_dir.join("Panzer Dragoon II Zwei.chd"), b"CHD").unwrap();

        let ss = PlatformDef {
            id: "ss".into(),
            name: "Sega Saturn".into(),
            category: PlatformCategory::DiscConsole,
            media_type: MediaType::Disc,
            theme_color: "#2E86DE".into(),
            led_color: "blue".into(),
            rom_dir: "SATURN".into(),
            extensions: vec!["chd".into(), "bin".into(), "cue".into()],
            runner: RunnerKind::EmmcBridge,
            core: "/usr/bin/yabasanshiro".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            wayland: true,
            save_rule: None,
            perf_profile: None,
        };

        let games = scan_platform(&ss, &root);
        let titles: Vec<&str> = games.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, vec!["Panzer Dragoon II Zwei"]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scan_library_uses_single_root_index_and_handles_missing_and_case_insensitive_dirs() {
        let root = temp_dir("scanner-lib-index");
        let gba_dir = root.join("gba");
        fs::create_dir_all(gba_dir.join("Imgs")).unwrap();
        fs::write(gba_dir.join("Metroid.gba"), b"ROM").unwrap();
        fs::write(gba_dir.join("Imgs/Metroid.jpg"), b"JPG").unwrap();
        fs::write(gba_dir.join("Imgs/Metroid.png"), b"PNG").unwrap();
        // Empty platform dir should be skipped without error
        fs::create_dir_all(root.join("SFC")).unwrap();

        let make_plat = |id: &str, rom_dir: &str, ext: &str| PlatformDef {
            id: id.into(),
            name: id.to_ascii_uppercase(),
            category: PlatformCategory::Handheld,
            media_type: MediaType::Cart,
            theme_color: "#6C5CE7".into(),
            led_color: "blue".into(),
            rom_dir: rom_dir.into(),
            extensions: vec![ext.into()],
            runner: RunnerKind::Retroarch,
            core: "mgba_libretro.so".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            wayland: false,
            save_rule: None,
            perf_profile: None,
        };

        let catalog = PlatformCatalog {
            platforms: vec![
                make_plat("gba", "GBA", "gba"),
                make_plat("sfc", "SFC", "sfc"),
                make_plat("missing", "MISSING_DIR", "bin"),
            ],
        };

        let libs = scan_library(&catalog, &root);
        assert_eq!(libs.len(), 1);
        assert_eq!(libs[0].platform.id, "gba");
        assert_eq!(libs[0].games.len(), 1);
        assert_eq!(libs[0].games[0].title, "Metroid");
        assert!(libs[0].games[0]
            .cover_path
            .as_ref()
            .unwrap()
            .ends_with("Imgs/Metroid.png"));

        let _ = fs::remove_dir_all(&root);
    }
}
