//! ES-DE (`EmulationStation Desktop Edition`) integration pack parser and importer.
//!
//! Supports both standalone platform folders (`gamelist.xml` + ROMs + `media/` or `images/`)
//! and standard multi-system ES-DE roots (`gamelists/<sys>/gamelist.xml`, `ROMs/<sys>/`,
//! `downloaded_media/<sys>/`).
//!
//! Media mapping into FluxUI's TF card layout (`/mnt/sdcard/Roms/<PLAT>/`):
//! - Primary cover (`covers` / `boxart` / `3dboxes` / `miximages` / `screenshots` / `titlescreens`
//!   / `marquees` / XML `<cover>`/`<boxart>`/`<image>`/`<thumbnail>`) -> `Imgs/<rom_stem>.<ext>`
//! - Screenshot (`screenshots` / `titlescreens` / XML `<screenshot>`/`<titlescreen>`)
//!   -> `Screenshots/<rom_stem>.<ext>` (optional, skipped when identical to chosen cover)
//! - Preview video (`videos` / XML `<video>`) -> `Videos/<rom_stem>.<ext>` (optional)
//! - Description text -> `Info/<rom_stem>.txt`
//! - Localized title & metadata -> merged into `pegasus_meta.json` (`PegasusMetaEntry`)

use flux_core::PegasusMetaEntry;
use roxmltree::Document;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp"];
const VIDEO_EXTS: &[&str] = &["mp4", "webm", "mkv"];

/// Ordered ES-DE media subdirectories searched for primary boxart / cover art.
const COVER_BUCKETS: &[&str] = &[
    "covers",
    "boxart",
    "boxfront",
    "3dboxes",
    "miximages",
    "screenshots",
    "titlescreens",
    "images",
    "marquees",
    "logos",
];

/// Ordered ES-DE media subdirectories searched for screenshots.
const SCREENSHOT_BUCKETS: &[&str] = &["screenshots", "titlescreens"];

/// Ordered ES-DE media subdirectories searched for preview videos.
const VIDEO_BUCKETS: &[&str] = &["videos"];

/// Parsed `<game>` entry from an ES-DE `gamelist.xml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EsdeGame {
    pub path: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub developer: Option<String>,
    pub publisher: Option<String>,
    pub genre: Option<String>,
    pub release: Option<String>,
    pub players: Option<String>,
    pub rating: Option<String>,
    pub hidden: bool,
    pub cover: Option<String>,
    pub boxart: Option<String>,
    pub image: Option<String>,
    pub thumbnail: Option<String>,
    pub screenshot: Option<String>,
    pub titlescreen: Option<String>,
    pub marquee: Option<String>,
    pub video: Option<String>,
}

/// User-configurable options for ES-DE import preview and execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EsdeImportOptions {
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default = "default_true")]
    pub include_videos: bool,
    #[serde(default = "default_true")]
    pub include_screenshots: bool,
    #[serde(default)]
    pub roms_dir: Option<String>,
    #[serde(default)]
    pub media_dir: Option<String>,
}

impl Default for EsdeImportOptions {
    fn default() -> Self {
        Self {
            overwrite: false,
            include_videos: true,
            include_screenshots: true,
            roms_dir: None,
            media_dir: None,
        }
    }
}

fn default_true() -> bool {
    true
}

/// Resolved import action for a single game entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EsdeImportItem {
    pub title: String,
    pub rom_stem: String,
    pub src_rom: PathBuf,
    pub dst_rom: PathBuf,
    pub rom_exists: bool,
    pub src_cover: Option<PathBuf>,
    pub dst_cover: Option<PathBuf>,
    pub cover_source: Option<String>,
    pub src_screenshot: Option<PathBuf>,
    pub dst_screenshot: Option<PathBuf>,
    pub src_video: Option<PathBuf>,
    pub dst_video: Option<PathBuf>,
    pub description: Option<String>,
    pub developer: Option<String>,
    pub genre: Option<String>,
    pub release: Option<String>,
}

/// Dry-run import plan produced by [`plan_esde_import`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EsdeImportPlan {
    pub platform_id: String,
    pub rom_dir_name: String,
    pub system_name: Option<String>,
    pub gamelist_file: PathBuf,
    pub roms_base_dir: PathBuf,
    pub media_roots: Vec<PathBuf>,
    pub items: Vec<EsdeImportItem>,
    pub missing_roms: Vec<String>,
    pub hidden_skipped: usize,
    pub unsafe_paths_skipped: usize,
}

/// Summary report returned by [`execute_esde_import`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EsdeImportReport {
    pub platform_id: String,
    pub roms_copied: usize,
    pub roms_skipped: usize,
    pub covers_copied: usize,
    pub covers_skipped: usize,
    pub screenshots_copied: usize,
    pub screenshots_skipped: usize,
    pub videos_copied: usize,
    pub videos_skipped: usize,
    pub info_written: usize,
    pub metadata_entries_written: usize,
    pub metadata_sidecar_path: PathBuf,
    pub missing_roms: Vec<String>,
    pub errors: Vec<String>,
}

struct LocatedLayout {
    gamelist_file: PathBuf,
    system_name: Option<String>,
    roms_base_dir: PathBuf,
    media_roots: Vec<PathBuf>,
}

/// Parse an ES-DE `gamelist.xml` (UTF-8, optional BOM).
pub fn parse_esde_gamelist(xml: &str) -> Result<Vec<EsdeGame>, String> {
    let text = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    let doc = Document::parse(text).map_err(|e| format!("解析 gamelist.xml 失败: {e}"))?;
    let mut games = Vec::new();

    for node in doc.descendants().filter(|n| n.has_tag_name("game")) {
        let mut g = EsdeGame::default();
        for child in node.children().filter(|c| c.is_element()) {
            let val = child.text().map(str::trim).filter(|s| !s.is_empty());
            match child.tag_name().name() {
                "path" => {
                    if let Some(v) = val {
                        g.path = v.to_string();
                    }
                }
                "name" => g.name = val.map(ToString::to_string),
                "desc" | "description" => g.description = val.map(ToString::to_string),
                "developer" => g.developer = val.map(ToString::to_string),
                "publisher" => g.publisher = val.map(ToString::to_string),
                "genre" => g.genre = val.map(ToString::to_string),
                "releasedate" | "release" => {
                    g.release = val.map(format_esde_release_date);
                }
                "players" => g.players = val.map(ToString::to_string),
                "rating" => g.rating = val.map(ToString::to_string),
                "hidden" => {
                    g.hidden = matches!(
                        val.map(|s| s.to_ascii_lowercase()).as_deref(),
                        Some("true" | "1" | "yes")
                    );
                }
                "cover" => g.cover = val.map(ToString::to_string),
                "boxart" => g.boxart = val.map(ToString::to_string),
                "image" => g.image = val.map(ToString::to_string),
                "thumbnail" => g.thumbnail = val.map(ToString::to_string),
                "screenshot" => g.screenshot = val.map(ToString::to_string),
                "titlescreen" => g.titlescreen = val.map(ToString::to_string),
                "marquee" => g.marquee = val.map(ToString::to_string),
                "video" => g.video = val.map(ToString::to_string),
                _ => {}
            }
        }
        if !g.path.is_empty() {
            games.push(g);
        }
    }

    Ok(games)
}

/// Convert ES-DE timestamp `YYYYMMDDTHHMMSS` into `YYYY-MM-DD`; leave other formats intact.
fn format_esde_release_date(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 8 && trimmed.as_bytes()[..8].iter().all(u8::is_ascii_digit) {
        let rest_ok = trimmed.len() == 8 || trimmed.as_bytes()[8] == b'T';
        if rest_ok {
            return format!(
                "{}-{}-{}",
                &trimmed[0..4],
                &trimmed[4..6],
                &trimmed[6..8]
            );
        }
    }
    trimmed.to_string()
}

/// Find a child directory matching one of `candidates` (exact match first, then case-insensitive).
fn find_child_dir_ci(parent: &Path, candidates: &[&str]) -> Option<PathBuf> {
    for name in candidates {
        let p = parent.join(name);
        if p.is_dir() {
            return Some(p);
        }
    }
    let entries = fs::read_dir(parent).ok()?;
    let lower_targets: Vec<String> = candidates.iter().map(|s| s.to_ascii_lowercase()).collect();
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
            let lower = name.to_ascii_lowercase();
            if lower_targets.iter().any(|t| t == &lower) {
                return Some(p);
            }
        }
    }
    None
}

fn locate_esde_layout(
    source_dir: &Path,
    platform_id: &str,
    rom_dir_name: &str,
    opts: &EsdeImportOptions,
) -> Result<LocatedLayout, String> {
    if !source_dir.is_dir() {
        return Err(format!("源目录不存在或不是目录: {}", source_dir.display()));
    }

    let direct_xml = source_dir.join("gamelist.xml");
    let (gamelist_file, system_name, esde_root) = if direct_xml.is_file() {
        // Check if `source_dir` itself is `<esde_root>/gamelists/<sys>`.
        let parent_is_gamelists = source_dir
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("gamelists"));
        if parent_is_gamelists {
            let sys = source_dir
                .file_name()
                .and_then(|n| n.to_str())
                .map(ToString::to_string);
            let root = source_dir
                .parent()
                .and_then(Path::parent)
                .map(Path::to_path_buf);
            (direct_xml, sys, root)
        } else {
            (direct_xml, None, None)
        }
    } else if let Some(gamelists_dir) = find_child_dir_ci(source_dir, &["gamelists"]) {
        let sys_dir = find_child_dir_ci(&gamelists_dir, &[platform_id, rom_dir_name]).ok_or_else(
            || {
                format!(
                    "未在 {} 下找到匹配平台 {platform_id} / {rom_dir_name} 的 gamelist.xml",
                    gamelists_dir.display()
                )
            },
        )?;
        let xml_path = sys_dir.join("gamelist.xml");
        if !xml_path.is_file() {
            return Err(format!("未找到 {}", xml_path.display()));
        }
        let sys = sys_dir
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToString::to_string);
        (xml_path, sys, Some(source_dir.to_path_buf()))
    } else {
        return Err(format!(
            "未在 {} 或其 gamelists/ 子目录下找到 gamelist.xml",
            source_dir.display()
        ));
    };

    let roms_base_dir = if let Some(ref ov) = opts.roms_dir {
        let trimmed = ov.trim();
        if trimmed.is_empty() {
            detect_roms_base(source_dir, esde_root.as_deref(), system_name.as_deref(), platform_id, rom_dir_name)
        } else {
            let p = PathBuf::from(trimmed);
            if !p.is_dir() {
                return Err(format!("指定的 roms_dir 不存在或不是目录: {}", p.display()));
            }
            p
        }
    } else {
        detect_roms_base(source_dir, esde_root.as_deref(), system_name.as_deref(), platform_id, rom_dir_name)
    };

    let media_roots = if let Some(ref ov) = opts.media_dir {
        let trimmed = ov.trim();
        if trimmed.is_empty() {
            collect_media_roots(source_dir, &roms_base_dir, esde_root.as_deref(), system_name.as_deref())
        } else {
            let p = PathBuf::from(trimmed);
            if !p.is_dir() {
                return Err(format!("指定的 media_dir 不存在或不是目录: {}", p.display()));
            }
            vec![p]
        }
    } else {
        collect_media_roots(source_dir, &roms_base_dir, esde_root.as_deref(), system_name.as_deref())
    };

    Ok(LocatedLayout {
        gamelist_file,
        system_name,
        roms_base_dir,
        media_roots,
    })
}

fn detect_roms_base(
    source_dir: &Path,
    esde_root: Option<&Path>,
    system_name: Option<&str>,
    platform_id: &str,
    rom_dir_name: &str,
) -> PathBuf {
    if let Some(root) = esde_root {
        if let Some(roms_parent) = find_child_dir_ci(root, &["ROMs", "Roms", "roms", "Games", "games"]) {
            let mut candidates: Vec<&str> = Vec::new();
            if let Some(sys) = system_name {
                candidates.push(sys);
            }
            candidates.push(platform_id);
            candidates.push(rom_dir_name);
            if let Some(sys_roms) = find_child_dir_ci(&roms_parent, &candidates) {
                return sys_roms;
            }
        }
    }
    source_dir.to_path_buf()
}

fn collect_media_roots(
    source_dir: &Path,
    roms_base_dir: &Path,
    esde_root: Option<&Path>,
    system_name: Option<&str>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let (Some(root), Some(sys)) = (esde_root, system_name) {
        for media_parent_name in ["downloaded_media", "media", "images"] {
            if let Some(parent) = find_child_dir_ci(root, &[media_parent_name]) {
                if let Some(sys_dir) = find_child_dir_ci(&parent, &[sys]) {
                    candidates.push(sys_dir);
                }
            }
        }
    }
    for base in [source_dir, roms_base_dir] {
        for name in ["downloaded_media", "media", "images"] {
            if let Some(dir) = find_child_dir_ci(base, &[name]) {
                candidates.push(dir);
            }
        }
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for p in candidates {
        let key = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if seen.insert(key) {
            out.push(p);
        }
    }
    out
}

/// Resolve a relative path from `gamelist.xml` safely inside `base_dir`.
/// Blocks absolute paths, Windows drive prefixes, parent directory traversal (`..`),
/// and symlink escapes outside `base_dir`.
fn resolve_safe_rel(base_dir: &Path, raw_rel: &str) -> Option<PathBuf> {
    let normalized = raw_rel.trim().replace('\\', "/");
    if normalized.is_empty() {
        return None;
    }
    // Strip leading `./` segments
    let mut rel_str = normalized.as_str();
    while let Some(rest) = rel_str.strip_prefix("./") {
        rel_str = rest;
    }
    let rel_path = Path::new(rel_str);
    let mut clean = PathBuf::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        return None;
    }
    let candidate = base_dir.join(&clean);
    if !candidate.is_file() {
        return None;
    }
    // Verify canonical path does not escape `base_dir` via symlink.
    if let (Ok(canon_base), Ok(canon_cand)) = (fs::canonicalize(base_dir), fs::canonicalize(&candidate)) {
        if !canon_cand.starts_with(&canon_base) {
            return None;
        }
    }
    Some(candidate)
}

fn find_safe_rel_in_bases(bases: &[&Path], raw_rel: &str) -> Option<PathBuf> {
    for base in bases {
        if let Some(found) = resolve_safe_rel(base, raw_rel) {
            return Some(found);
        }
    }
    None
}

fn is_unsafe_rel(raw_rel: &str) -> bool {
    let normalized = raw_rel.trim().replace('\\', "/");
    if normalized.is_empty() {
        return false;
    }
    let mut rel_str = normalized.as_str();
    while let Some(rest) = rel_str.strip_prefix("./") {
        rel_str = rest;
    }
    Path::new(rel_str).components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

fn find_media_in_bucket(dir: &Path, stem: &str, exts: &[&str], suffixes: &[&str]) -> Option<PathBuf> {
    if !dir.is_dir() || stem.is_empty() {
        return None;
    }
    // Direct exact match first (fast path)
    for suffix in suffixes {
        let candidate_stem = format!("{stem}{suffix}");
        for ext in exts {
            for e in [ext.to_string(), ext.to_ascii_uppercase()] {
                let p = dir.join(format!("{candidate_stem}.{e}"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    // Case-insensitive stem fallback
    let target_lowers: Vec<String> = suffixes
        .iter()
        .map(|s| format!("{stem}{s}").to_ascii_lowercase())
        .collect();
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(ext) = p.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let ext_lower = ext.to_ascii_lowercase();
        if !exts.iter().any(|allowed| allowed.eq_ignore_ascii_case(&ext_lower)) {
            continue;
        }
        let Some(fstem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let fstem_lower = fstem.to_ascii_lowercase();
        if target_lowers.iter().any(|t| t == &fstem_lower) {
            return Some(p);
        }
    }
    None
}

fn resolve_cover(
    game: &EsdeGame,
    rom_stem: &str,
    xml_bases: &[&Path],
    media_roots: &[PathBuf],
) -> (Option<PathBuf>, Option<String>) {
    let explicit = [
        ("xml:cover", &game.cover),
        ("xml:boxart", &game.boxart),
        ("xml:image", &game.image),
        ("xml:thumbnail", &game.thumbnail),
        ("xml:marquee", &game.marquee),
    ];
    for (tag, val) in explicit {
        if let Some(rel) = val {
            if let Some(p) = find_safe_rel_in_bases(xml_bases, rel) {
                return (Some(p), Some(tag.to_string()));
            }
        }
    }

    for root in media_roots {
        for bucket in COVER_BUCKETS {
            let Some(bucket_dir) = find_child_dir_ci(root, &[bucket]) else {
                continue;
            };
            let suffixes: &[&str] = match *bucket {
                "images" => &["", "-image", "-cover", "-thumb"],
                "covers" | "boxart" | "boxfront" => &["", "-cover", "-boxart"],
                _ => &[""],
            };
            if let Some(p) = find_media_in_bucket(&bucket_dir, rom_stem, IMAGE_EXTS, suffixes) {
                return (Some(p), Some((*bucket).to_string()));
            }
        }
        // Also support flat `images/<stem>.png` directly under `media_root`.
        if let Some(p) = find_media_in_bucket(root, rom_stem, IMAGE_EXTS, &["", "-image", "-cover"]) {
            let tag = root
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("media")
                .to_string();
            return (Some(p), Some(tag));
        }
    }

    (None, None)
}

fn resolve_screenshot(
    game: &EsdeGame,
    rom_stem: &str,
    xml_bases: &[&Path],
    media_roots: &[PathBuf],
) -> Option<PathBuf> {
    for val in [&game.screenshot, &game.titlescreen] {
        if let Some(rel) = val {
            if let Some(p) = find_safe_rel_in_bases(xml_bases, rel) {
                return Some(p);
            }
        }
    }
    for root in media_roots {
        for bucket in SCREENSHOT_BUCKETS {
            if let Some(bucket_dir) = find_child_dir_ci(root, &[bucket]) {
                if let Some(p) = find_media_in_bucket(&bucket_dir, rom_stem, IMAGE_EXTS, &[""]) {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn resolve_video(
    game: &EsdeGame,
    rom_stem: &str,
    xml_bases: &[&Path],
    media_roots: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(ref rel) = game.video {
        if let Some(p) = find_safe_rel_in_bases(xml_bases, rel) {
            return Some(p);
        }
    }
    for root in media_roots {
        for bucket in VIDEO_BUCKETS {
            if let Some(bucket_dir) = find_child_dir_ci(root, &[bucket]) {
                if let Some(p) =
                    find_media_in_bucket(&bucket_dir, rom_stem, VIDEO_EXTS, &["", "-video"])
                {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn norm_ext_lower(path: &Path, fallback: &str) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

/// Build a dry-run import plan from an ES-DE source directory into FluxUI's
/// `<roms_root>/<rom_dir_name>` tree (`Imgs/`, `Screenshots/`, `Videos/`, `Info/`, `pegasus_meta.json`).
pub fn plan_esde_import(
    source_dir: &Path,
    platform_id: &str,
    rom_dir_name: &str,
    roms_root: &Path,
    opts: &EsdeImportOptions,
) -> Result<EsdeImportPlan, String> {
    let layout = locate_esde_layout(source_dir, platform_id, rom_dir_name, opts)?;
    let xml = fs::read_to_string(&layout.gamelist_file)
        .map_err(|e| format!("读取 {} 失败: {e}", layout.gamelist_file.display()))?;
    let games = parse_esde_gamelist(&xml)?;

    let gamelist_dir = layout
        .gamelist_file
        .parent()
        .unwrap_or(source_dir)
        .to_path_buf();
    let dst_rom_dir = roms_root.join(rom_dir_name);
    let dst_img_dir = dst_rom_dir.join("Imgs");
    let dst_shot_dir = dst_rom_dir.join("Screenshots");
    let dst_video_dir = dst_rom_dir.join("Videos");

    let mut plan = EsdeImportPlan {
        platform_id: platform_id.to_string(),
        rom_dir_name: rom_dir_name.to_string(),
        system_name: layout.system_name,
        gamelist_file: layout.gamelist_file,
        roms_base_dir: layout.roms_base_dir.clone(),
        media_roots: layout.media_roots.clone(),
        items: Vec::new(),
        missing_roms: Vec::new(),
        hidden_skipped: 0,
        unsafe_paths_skipped: 0,
    };

    let rom_bases: Vec<&Path> = if gamelist_dir == layout.roms_base_dir {
        vec![layout.roms_base_dir.as_path()]
    } else {
        vec![layout.roms_base_dir.as_path(), gamelist_dir.as_path()]
    };
    let mut xml_bases: Vec<&Path> = vec![gamelist_dir.as_path()];
    if layout.roms_base_dir != gamelist_dir {
        xml_bases.push(layout.roms_base_dir.as_path());
    }
    for mr in &layout.media_roots {
        xml_bases.push(mr.as_path());
    }

    for game in &games {
        if game.hidden {
            plan.hidden_skipped += 1;
            continue;
        }
        if is_unsafe_rel(&game.path) {
            plan.unsafe_paths_skipped += 1;
            continue;
        }
        let Some(src_rom) = find_safe_rel_in_bases(&rom_bases, &game.path) else {
            plan.missing_roms.push(game.path.clone());
            continue;
        };
        let Some(file_name) = src_rom.file_name().map(|n| n.to_os_string()) else {
            continue;
        };
        let rom_stem = src_rom
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        if rom_stem.is_empty() || rom_stem == "." || rom_stem == ".." {
            plan.unsafe_paths_skipped += 1;
            continue;
        }

        let (src_cover, cover_source) = resolve_cover(game, &rom_stem, &xml_bases, &layout.media_roots);
        let dst_cover = src_cover.as_ref().map(|c| {
            let ext = norm_ext_lower(c, "png");
            dst_img_dir.join(format!("{rom_stem}.{ext}"))
        });

        let src_screenshot = if opts.include_screenshots {
            let cand = resolve_screenshot(game, &rom_stem, &xml_bases, &layout.media_roots);
            match (&cand, &src_cover) {
                (Some(s), Some(c)) if s == c => None,
                _ => cand,
            }
        } else {
            None
        };
        let dst_screenshot = src_screenshot.as_ref().map(|s| {
            let ext = norm_ext_lower(s, "png");
            dst_shot_dir.join(format!("{rom_stem}.{ext}"))
        });

        let src_video = if opts.include_videos {
            resolve_video(game, &rom_stem, &xml_bases, &layout.media_roots)
        } else {
            None
        };
        let dst_video = src_video.as_ref().map(|v| {
            let ext = norm_ext_lower(v, "mp4");
            dst_video_dir.join(format!("{rom_stem}.{ext}"))
        });

        let dst_rom = dst_rom_dir.join(&file_name);
        let rom_exists = dst_rom.exists();
        let title = game
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&rom_stem)
            .to_string();

        plan.items.push(EsdeImportItem {
            title,
            rom_stem,
            src_rom,
            dst_rom,
            rom_exists,
            src_cover,
            dst_cover,
            cover_source,
            src_screenshot,
            dst_screenshot,
            src_video,
            dst_video,
            description: game.description.clone(),
            developer: game.developer.clone(),
            genre: game.genre.clone(),
            release: game.release.clone(),
        });
    }

    Ok(plan)
}

fn copy_file_atomic(src: &Path, dst: &Path, overwrite: bool) -> Result<bool, String> {
    if dst.exists() && !overwrite {
        return Ok(false);
    }
    let parent = dst
        .parent()
        .ok_or_else(|| format!("无效目标路径: {}", dst.display()))?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
    let fname = dst
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = parent.join(format!(".{fname}.fluxtmp"));
    if let Err(e) = fs::copy(src, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "复制 {} -> {} 失败: {e}",
            src.display(),
            dst.display()
        ));
    }
    if let Err(e) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "提交文件 {} 失败: {e}",
            dst.display()
        ));
    }
    Ok(true)
}

fn write_text_atomic(dst: &Path, content: &str, overwrite: bool) -> Result<bool, String> {
    if dst.exists() && !overwrite {
        return Ok(false);
    }
    let parent = dst
        .parent()
        .ok_or_else(|| format!("无效目标路径: {}", dst.display()))?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
    let fname = dst
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = parent.join(format!(".{fname}.fluxtmp"));
    if let Err(e) = fs::write(&tmp, content) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("写入 {} 失败: {e}", dst.display()));
    }
    if let Err(e) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("提交文件 {} 失败: {e}", dst.display()));
    }
    Ok(true)
}

/// Execute a previously planned ES-DE import, atomically copying ROMs, covers, screenshots,
/// videos, descriptions (`Info/`), and merging localized metadata into `pegasus_meta.json`.
pub fn execute_esde_import(
    plan: &EsdeImportPlan,
    roms_root: &Path,
    overwrite: bool,
) -> Result<EsdeImportReport, String> {
    let dst_rom_dir = roms_root.join(&plan.rom_dir_name);
    fs::create_dir_all(&dst_rom_dir)
        .map_err(|e| format!("创建 ROM 目录 {} 失败: {e}", dst_rom_dir.display()))?;

    let sidecar_path = dst_rom_dir.join("pegasus_meta.json");
    let mut meta_map: BTreeMap<String, PegasusMetaEntry> = fs::read_to_string(&sidecar_path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();

    let mut report = EsdeImportReport {
        platform_id: plan.platform_id.clone(),
        metadata_sidecar_path: sidecar_path.clone(),
        missing_roms: plan.missing_roms.clone(),
        ..Default::default()
    };

    for item in &plan.items {
        match copy_file_atomic(&item.src_rom, &item.dst_rom, overwrite) {
            Ok(true) => report.roms_copied += 1,
            Ok(false) => report.roms_skipped += 1,
            Err(e) => {
                report.errors.push(e);
                continue;
            }
        }

        if let (Some(src), Some(dst)) = (&item.src_cover, &item.dst_cover) {
            match copy_file_atomic(src, dst, overwrite) {
                Ok(true) => report.covers_copied += 1,
                Ok(false) => report.covers_skipped += 1,
                Err(e) => report.errors.push(e),
            }
        }

        if let (Some(src), Some(dst)) = (&item.src_screenshot, &item.dst_screenshot) {
            match copy_file_atomic(src, dst, overwrite) {
                Ok(true) => report.screenshots_copied += 1,
                Ok(false) => report.screenshots_skipped += 1,
                Err(e) => report.errors.push(e),
            }
        }

        if let (Some(src), Some(dst)) = (&item.src_video, &item.dst_video) {
            match copy_file_atomic(src, dst, overwrite) {
                Ok(true) => report.videos_copied += 1,
                Ok(false) => report.videos_skipped += 1,
                Err(e) => report.errors.push(e),
            }
        }

        if let Some(ref desc) = item.description {
            let trimmed = desc.trim();
            if !trimmed.is_empty() {
                let info_dst = dst_rom_dir.join("Info").join(format!("{}.txt", item.rom_stem));
                match write_text_atomic(&info_dst, trimmed, overwrite) {
                    Ok(true) => report.info_written += 1,
                    Ok(false) => {}
                    Err(e) => report.errors.push(e),
                }
            }
        }

        if overwrite || !meta_map.contains_key(&item.rom_stem) {
            meta_map.insert(
                item.rom_stem.clone(),
                PegasusMetaEntry {
                    title: item.title.clone(),
                    description: item.description.clone(),
                    developer: item.developer.clone(),
                    genre: item.genre.clone(),
                    release: item.release.clone(),
                },
            );
        }
    }

    let json = serde_json::to_string_pretty(&meta_map)
        .map_err(|e| format!("序列化 pegasus_meta.json 失败: {e}"))?;
    write_text_atomic(&sidecar_path, &json, true)?;
    report.metadata_entries_written = meta_map.len();

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("fluxui_esde_{tag}_{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_gamelist_xml_with_bom_chinese_meta_and_hidden_flag() {
        let xml = "\u{feff}<?xml version=\"1.0\"?>\
<gameList>\
  <folder><path>./rpg</path><name>RPG</name></folder>\
  <game>\
    <path>./zelda_minish.gba</path>\
    <name>塞尔达传说 缩小帽</name>\
    <desc>经典掌机动作冒险。</desc>\
    <developer>Capcom</developer>\
    <publisher>Nintendo</publisher>\
    <genre>动作冒险</genre>\
    <releasedate>20041104T000000</releasedate>\
    <players>1</players>\
    <cover>./media/covers/zelda_minish.png</cover>\
    <screenshot>./media/screenshots/zelda_minish.jpg</screenshot>\
    <video>./media/videos/zelda_minish.mp4</video>\
  </game>\
  <game>\
    <path>./secret.gba</path>\
    <name>Hidden Game</name>\
    <hidden>true</hidden>\
  </game>\
</gameList>";

        let games = parse_esde_gamelist(xml).unwrap();
        assert_eq!(games.len(), 2);
        assert_eq!(games[0].name.as_deref(), Some("塞尔达传说 缩小帽"));
        assert_eq!(games[0].release.as_deref(), Some("2004-11-04"));
        assert_eq!(games[0].developer.as_deref(), Some("Capcom"));
        assert_eq!(games[0].cover.as_deref(), Some("./media/covers/zelda_minish.png"));
        assert_eq!(games[0].video.as_deref(), Some("./media/videos/zelda_minish.mp4"));
        assert!(!games[0].hidden);
        assert!(games[1].hidden);
    }

    #[test]
    fn formats_esde_release_dates_cleanly() {
        assert_eq!(format_esde_release_date("19991231T000000"), "1999-12-31");
        assert_eq!(format_esde_release_date("20041104"), "2004-11-04");
        assert_eq!(format_esde_release_date("2001-05-01"), "2001-05-01");
        assert_eq!(format_esde_release_date("unknown"), "unknown");
    }

    #[test]
    fn plans_and_executes_standard_esde_root_layout_with_media_mapping() {
        let root = temp_dir("std_root");
        let esde = root.join("ES-DE");
        let roms_out = root.join("Roms");

        fs::create_dir_all(esde.join("gamelists/gba")).unwrap();
        fs::create_dir_all(esde.join("ROMs/gba")).unwrap();
        fs::create_dir_all(esde.join("downloaded_media/gba/covers")).unwrap();
        fs::create_dir_all(esde.join("downloaded_media/gba/screenshots")).unwrap();
        fs::create_dir_all(esde.join("downloaded_media/gba/videos")).unwrap();
        fs::create_dir_all(esde.join("downloaded_media/gba/miximages")).unwrap();

        fs::write(esde.join("ROMs/gba/metroid_fusion.gba"), b"METROID_ROM").unwrap();
        fs::write(esde.join("ROMs/gba/golden_sun.gba"), b"GS_ROM").unwrap();
        fs::write(
            esde.join("downloaded_media/gba/covers/metroid_fusion.png"),
            b"COVER_PNG",
        )
        .unwrap();
        fs::write(
            esde.join("downloaded_media/gba/screenshots/metroid_fusion.jpg"),
            b"SHOT_JPG",
        )
        .unwrap();
        fs::write(
            esde.join("downloaded_media/gba/videos/metroid_fusion.mp4"),
            b"VIDEO_MP4",
        )
        .unwrap();
        // Second game has only miximage fallback (no cover/screenshot/video)
        fs::write(
            esde.join("downloaded_media/gba/miximages/golden_sun.webp"),
            b"MIX_WEBP",
        )
        .unwrap();

        fs::write(
            esde.join("gamelists/gba/gamelist.xml"),
            r#"<gameList>
  <game>
    <path>./metroid_fusion.gba</path>
    <name>密特罗德 融合</name>
    <desc>探索 BSL 空间站。</desc>
    <developer>Nintendo</developer>
    <genre>动作</genre>
    <releasedate>20021118T000000</releasedate>
  </game>
  <game>
    <path>./golden_sun.gba</path>
    <name>黄金太阳 开启的封印</name>
  </game>
  <game>
    <path>./missing.gba</path>
    <name>缺失游戏</name>
  </game>
  <game>
    <path>./hidden.gba</path>
    <name>隐藏游戏</name>
    <hidden>true</hidden>
  </game>
  <game>
    <path>../../etc/passwd</path>
    <name>遍历攻击</name>
  </game>
</gameList>"#,
        )
        .unwrap();

        let opts = EsdeImportOptions::default();
        let plan = plan_esde_import(&esde, "gba", "GBA", &roms_out, &opts).unwrap();
        assert_eq!(plan.system_name.as_deref(), Some("gba"));
        assert_eq!(plan.items.len(), 2);
        assert_eq!(plan.missing_roms, vec!["./missing.gba"]);
        assert_eq!(plan.hidden_skipped, 1);
        assert_eq!(plan.unsafe_paths_skipped, 1);

        let metroid = &plan.items[0];
        assert_eq!(metroid.title, "密特罗德 融合");
        assert_eq!(metroid.cover_source.as_deref(), Some("covers"));
        assert!(metroid.src_screenshot.is_some());
        assert!(metroid.src_video.is_some());

        let gs = &plan.items[1];
        assert_eq!(gs.cover_source.as_deref(), Some("miximages"));
        assert!(gs.src_screenshot.is_none());
        assert!(gs.src_video.is_none());

        let rep = execute_esde_import(&plan, &roms_out, false).unwrap();
        assert_eq!(rep.roms_copied, 2);
        assert_eq!(rep.covers_copied, 2);
        assert_eq!(rep.screenshots_copied, 1);
        assert_eq!(rep.videos_copied, 1);
        assert_eq!(rep.info_written, 1);
        assert_eq!(rep.metadata_entries_written, 2);
        assert!(rep.errors.is_empty());

        assert!(roms_out.join("GBA/metroid_fusion.gba").is_file());
        assert!(roms_out.join("GBA/Imgs/metroid_fusion.png").is_file());
        assert!(roms_out.join("GBA/Screenshots/metroid_fusion.jpg").is_file());
        assert!(roms_out.join("GBA/Videos/metroid_fusion.mp4").is_file());
        assert!(roms_out.join("GBA/Imgs/golden_sun.webp").is_file());
        assert_eq!(
            fs::read_to_string(roms_out.join("GBA/Info/metroid_fusion.txt")).unwrap(),
            "探索 BSL 空间站。"
        );
        let sidecar = fs::read_to_string(roms_out.join("GBA/pegasus_meta.json")).unwrap();
        assert!(sidecar.contains("密特罗德 融合"));
        assert!(sidecar.contains("2002-11-18"));

        // Second run without overwrite skips all existing files
        let rep2 = execute_esde_import(&plan, &roms_out, false).unwrap();
        assert_eq!(rep2.roms_copied, 0);
        assert_eq!(rep2.roms_skipped, 2);
        assert_eq!(rep2.covers_copied, 0);
        assert_eq!(rep2.covers_skipped, 2);
        assert_eq!(rep2.screenshots_skipped, 1);
        assert_eq!(rep2.videos_skipped, 1);
        assert_eq!(rep2.info_written, 0);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn standalone_pack_with_screenshot_fallback_does_not_duplicate_cover_to_screenshots() {
        let root = temp_dir("standalone");
        let pack = root.join("pack_snes");
        let roms_out = root.join("Roms");

        fs::create_dir_all(pack.join("media/screenshots")).unwrap();
        fs::write(pack.join("chrono.sfc"), b"CHRONO").unwrap();
        fs::write(pack.join("media/screenshots/chrono.png"), b"SHOT").unwrap();
        fs::write(
            pack.join("gamelist.xml"),
            "<gameList><game><path>./chrono.sfc</path><name>时空之轮</name></game></gameList>",
        )
        .unwrap();

        let opts = EsdeImportOptions {
            include_screenshots: true,
            include_videos: false,
            ..Default::default()
        };
        let plan = plan_esde_import(&pack, "sfc", "SFC", &roms_out, &opts).unwrap();
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].cover_source.as_deref(), Some("screenshots"));
        // Screenshot equals chosen cover -> not duplicated into Screenshots/
        assert!(plan.items[0].src_screenshot.is_none());

        let rep = execute_esde_import(&plan, &roms_out, false).unwrap();
        assert_eq!(rep.covers_copied, 1);
        assert_eq!(rep.screenshots_copied, 0);
        assert!(roms_out.join("SFC/Imgs/chrono.png").is_file());
        assert!(!roms_out.join("SFC/Screenshots/chrono.png").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn preserves_existing_pegasus_meta_entries_when_overwrite_is_false() {
        let root = temp_dir("merge_meta");
        let pack = root.join("pack");
        let roms_out = root.join("Roms");
        fs::create_dir_all(&pack).unwrap();
        fs::create_dir_all(roms_out.join("GBA")).unwrap();
        fs::write(
            roms_out.join("GBA/pegasus_meta.json"),
            r#"{"existing_game":{"title":"自定义标题"}}"#,
        )
        .unwrap();
        fs::write(pack.join("new_game.gba"), b"ROM").unwrap();
        fs::write(
            pack.join("gamelist.xml"),
            "<gameList><game><path>./new_game.gba</path><name>新游戏</name></game></gameList>",
        )
        .unwrap();

        let plan =
            plan_esde_import(&pack, "gba", "GBA", &roms_out, &EsdeImportOptions::default())
                .unwrap();
        let rep = execute_esde_import(&plan, &roms_out, false).unwrap();
        assert_eq!(rep.metadata_entries_written, 2);

        let raw = fs::read_to_string(roms_out.join("GBA/pegasus_meta.json")).unwrap();
        let parsed: BTreeMap<String, PegasusMetaEntry> = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed["existing_game"].title, "自定义标题");
        assert_eq!(parsed["new_game"].title, "新游戏");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_invalid_xml_and_missing_gamelist() {
        let root = temp_dir("errors");
        let err = parse_esde_gamelist("<gameList><unclosed>").unwrap_err();
        assert!(err.contains("gamelist.xml"));

        let err2 =
            plan_esde_import(&root, "gba", "GBA", &root.join("Roms"), &EsdeImportOptions::default())
                .unwrap_err();
        assert!(err2.contains("gamelist.xml"));
        let _ = fs::remove_dir_all(&root);
    }
}
