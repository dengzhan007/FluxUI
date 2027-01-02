//! Unified multi-platform game-pack importer supporting:
//! - Direct `.zip` archive upload from PC (8 MiB chunked streaming to TF card staging dir)
//! - Clickable TF-card directory / `.zip` browser (`GET /api/pack-import/browse`)
//! - Automatic multi-platform detection inside ES-DE roots, standalone `gamelist.xml`,
//!   Pegasus (`metadata.pegasus.txt` / `metadata.txt`), and raw ROM platform folders
//! - One-click multi-platform batch import (`POST /api/pack-import/execute`)

use crate::esde::{EsdeImportOptions, execute_esde_import, plan_esde_import};
use crate::modzip::validate_zip_entry_path;
use crate::{
    WebServerContext, config_dir_of, err_response, find_platform, json_response,
    load_effective_catalog, query_param, read_body_limited, url_decode,
};
use flux_core::{PlatformCatalog, PlatformDef, execute_pegasus_import, plan_pegasus_import};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tiny_http::{Method, Request};
use zip::ZipArchive;

/// Maximum bytes per chunked upload request (8 MiB, safe for 2 GB RAM RK3562).
pub const MAX_PACK_CHUNK_BYTES: usize = 8 * 1024 * 1024;
/// Maximum total `.zip` archive size for server-side upload (16 GiB; FAT32 caps a single file at 4 GiB - 1).
pub const MAX_PACK_ZIP_BYTES: u64 = 16 * 1024 * 1024 * 1024;
/// Maximum extracted uncompressed size across a pack session (128 GiB).
pub const MAX_PACK_EXTRACTED_BYTES: u64 = 128 * 1024 * 1024 * 1024;
/// FAT32 maximum single-file size (4 GiB - 1 byte).
pub const FAT32_MAX_FILE_BYTES: u64 = u32::MAX as u64;
/// Maximum entries allowed in a single game-pack `.zip`.
pub const MAX_PACK_ZIP_ENTRIES: usize = 100_000;

const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp"];
const VIDEO_EXTS: &[&str] = &["mp4", "webm", "mkv"];

static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackUploadMeta {
    session_id: String,
    filename: String,
    total_size: u64,
    received: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedPlatformEntry {
    pub id: String,
    pub kind: String, // "esde" | "pegasus" | "raw_roms"
    pub detected_label: String,
    pub source_dir: String,
    pub roms_dir: Option<String>,
    pub media_dir: Option<String>,
    pub platform_id: Option<String>,
    pub platform_name: Option<String>,
    pub rom_dir_name: Option<String>,
    pub rom_count: usize,
    pub cover_count: usize,
    pub screenshot_count: usize,
    pub video_count: usize,
    pub missing_roms: usize,
    pub sample_titles: Vec<String>,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackScanReport {
    pub session_id: Option<String>,
    pub source_kind: String, // "zip" | "dir"
    pub source_dir: String,
    pub platforms: Vec<DetectedPlatformEntry>,
    pub total_games: usize,
    pub matched_platforms: usize,
    pub unmatched_platforms: usize,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct PackExecuteEntry {
    kind: String,
    source_dir: String,
    platform_id: String,
    #[serde(default)]
    roms_dir: Option<String>,
    #[serde(default)]
    media_dir: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct PackExecuteReq {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    cleanup_session: Option<bool>,
    #[serde(default)]
    overwrite: bool,
    #[serde(default = "default_true")]
    include_videos: bool,
    #[serde(default = "default_true")]
    include_screenshots: bool,
    entries: Vec<PackExecuteEntry>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RawRomImportReport {
    pub roms_copied: usize,
    pub roms_skipped: usize,
    pub covers_copied: usize,
    pub covers_skipped: usize,
    pub screenshots_copied: usize,
    pub screenshots_skipped: usize,
    pub videos_copied: usize,
    pub videos_skipped: usize,
    pub info_written: usize,
    pub errors: Vec<String>,
}

pub fn pack_tmp_root(ctx: &WebServerContext) -> PathBuf {
    config_dir_of(ctx).join("tmp_pack_imports")
}

fn new_session_id() -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("pack_{ts}_{seq}")
}

fn is_valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn looks_like_pc_path(raw: &str) -> bool {
    let s = raw.trim();
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }
    if s.starts_with("\\\\")
        || s.starts_with("/Users/")
        || s.starts_with("/Volumes/")
        || s.starts_with("/home/")
        || s.starts_with("C:/")
        || s.starts_with("D:/")
    {
        return true;
    }
    false
}

fn default_browse_root(ctx: &WebServerContext) -> PathBuf {
    if let Some(parent) = ctx.games_dir.parent() {
        if parent.is_dir() {
            return parent.to_path_buf();
        }
    }
    if ctx.games_dir.is_dir() {
        return ctx.games_dir.clone();
    }
    PathBuf::from("/mnt/sdcard")
}

fn dir_pack_hint(dir: &Path) -> Option<&'static str> {
    if find_child_dir_ci(dir, &["gamelists"]).is_some() {
        return Some("ES-DE 根目录");
    }
    if dir.join("gamelist.xml").is_file() {
        return Some("ES-DE 列表");
    }
    if dir.join("metadata.pegasus.txt").is_file() || dir.join("metadata.txt").is_file() {
        return Some("天马整合包");
    }
    if find_child_dir_ci(dir, &["ROMs", "Roms", "roms"]).is_some() {
        return Some("含 Roms 目录");
    }
    None
}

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

fn norm_key(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Match a detected folder / ES-DE system name against FluxUI's `PlatformCatalog`.
pub fn match_platform_id(catalog: &PlatformCatalog, raw_name: &str) -> Option<PlatformDef> {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    // 1. Exact case-insensitive match on id / rom_dir / name
    for p in &catalog.platforms {
        if p.id.eq_ignore_ascii_case(trimmed)
            || p.rom_dir.eq_ignore_ascii_case(trimmed)
            || p.name.eq_ignore_ascii_case(trimmed)
        {
            return Some(p.clone());
        }
    }

    let key = norm_key(trimmed);
    if key.is_empty() {
        return None;
    }
    // 2. Normalized alphanumeric match on id / rom_dir / name
    for p in &catalog.platforms {
        if norm_key(&p.id) == key || norm_key(&p.rom_dir) == key || norm_key(&p.name) == key {
            return Some(p.clone());
        }
    }

    // 3. Common ES-DE / Pegasus / Onion / Batocera / RetroArch aliases
    const ALIAS_GROUPS: &[&[&str]] = &[
        &["fc", "nes", "famicom", "nintendo", "nintendoentertainmentsystem"],
        &["fds", "famicomdisksystem"],
        &["sfc", "snes", "superfamicom", "supernintendo", "supernintendoentertainmentsystem"],
        &["gb", "gameboy"],
        &["gbc", "gameboycolor"],
        &["gba", "gameboyadvance"],
        &["nds", "ds", "nintendods"],
        &["n64", "nintendo64"],
        &["vb", "virtualboy"],
        &["pokemini", "pokemonmini"],
        &["md", "megadrive", "genesis", "segagenesis", "segamegadrive"],
        &["sms", "mastersystem", "segamastersystem"],
        &["gg", "gamegear", "segagamegear"],
        &["segacd", "megacd", "scd"],
        &["sega32x", "32x"],
        &["ss", "saturn", "segasaturn"],
        &["dc", "dreamcast", "segadreamcast"],
        &["ps", "ps1", "psx", "playstation", "sonyplaystation"],
        &["psp", "playstationportable"],
        &["pce", "pcengine", "tg16", "turbografx16", "turbografx"],
        &["pcecd", "pcenginecd", "tgcd", "turbografxcd"],
        &["ngp", "neogeopocket"],
        &["ngpc", "neogeopocketcolor"],
        &["ws", "wonderswan"],
        &["wsc", "wonderswancolor"],
        &["neogeo", "neo"],
        &["fbneo", "fba", "arcade", "mame", "mame2003", "mame2003plus", "cps", "cps1", "cps2", "cps3"],
        &["pico8", "pico"],
        &["msx", "msx1", "msx2"],
        &["atari2600", "a2600", "2600"],
        &["atari7800", "a7800", "7800"],
        &["lynx", "atarilynx"],
        &["dos", "dosbox", "pc"],
        &["scummvm"],
        &["ports", "portmaster"],
    ];

    for group in ALIAS_GROUPS {
        if group.iter().any(|alias| *alias == key) {
            for candidate in *group {
                for p in &catalog.platforms {
                    if norm_key(&p.id) == *candidate || norm_key(&p.rom_dir) == *candidate {
                        return Some(p.clone());
                    }
                }
            }
        }
    }

    None
}

/// Unwrap single non-platform wrapper folders (e.g. `MyPack/ES-DE/...` -> `ES-DE/`).
fn unwrap_pack_root(start: &Path, catalog: &PlatformCatalog) -> PathBuf {
    let mut cur = start.to_path_buf();
    for _ in 0..3 {
        if cur.join("gamelist.xml").is_file()
            || cur.join("metadata.pegasus.txt").is_file()
            || cur.join("metadata.txt").is_file()
            || find_child_dir_ci(&cur, &["gamelists"]).is_some()
        {
            break;
        }
        let Ok(entries) = fs::read_dir(&cur) else {
            break;
        };
        let mut dirs = Vec::new();
        let mut has_regular_files = false;
        for e in entries.flatten() {
            let p = e.path();
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if name.starts_with('.') || name.eq_ignore_ascii_case("__MACOSX") {
                continue;
            }
            if p.is_dir() {
                dirs.push(p);
            } else if p.is_file() {
                // Ignore trivial README/txt files at wrapper root
                let ext = p
                    .extension()
                    .and_then(|x| x.to_str())
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if !matches!(ext.as_str(), "txt" | "md" | "nfo" | "url") {
                    has_regular_files = true;
                }
            }
        }
        if !has_regular_files && dirs.len() == 1 {
            let only = &dirs[0];
            let only_name = only
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            // Do not unwrap if the single child is already a recognized platform folder
            if match_platform_id(catalog, only_name).is_some()
                && !only.join("gamelist.xml").is_file()
                && !only.join("metadata.pegasus.txt").is_file()
                && !only.join("metadata.txt").is_file()
                && find_child_dir_ci(only, &["gamelists"]).is_none()
            {
                break;
            }
            cur = only.clone();
        } else {
            break;
        }
    }
    cur
}

fn is_ignored_subdir(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name.to_ascii_lowercase().as_str(),
            "__macosx"
                | "gamelists"
                | "downloaded_media"
                | "media"
                | "images"
                | "imgs"
                | "screenshots"
                | "videos"
                | "info"
                | "bios"
                | "saves"
                | "states"
                | "themes"
                | "shaders"
                | "bezels"
                | "overlays"
                | "collections"
        )
}

fn list_raw_rom_files(dir: &Path, plat: &PlatformDef) -> Vec<PathBuf> {
    let allowed: HashSet<String> = plat
        .extensions
        .iter()
        .map(|e| e.trim_start_matches('.').to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .collect();
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut roms = Vec::new();
    for e in entries.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if name.starts_with('.')
            || name.eq_ignore_ascii_case("gamelist.xml")
            || name.eq_ignore_ascii_case("metadata.pegasus.txt")
            || name.eq_ignore_ascii_case("metadata.txt")
            || name.eq_ignore_ascii_case("pegasus_meta.json")
        {
            continue;
        }
        let Some(ext) = p.extension().and_then(|x| x.to_str()) else {
            continue;
        };
        let ext_lower = ext.to_ascii_lowercase();
        if allowed.is_empty() || allowed.contains(&ext_lower) {
            roms.push(p);
        }
    }
    roms.sort();
    roms
}

fn find_sidecar_media(dir: &Path, stem: &str, buckets: &[&str], exts: &[&str]) -> Option<PathBuf> {
    for bucket in buckets {
        let Some(sub) = find_child_dir_ci(dir, &[bucket]) else {
            continue;
        };
        for ext in exts {
            let exact = sub.join(format!("{stem}.{ext}"));
            if exact.is_file() {
                return Some(exact);
            }
            let upper = sub.join(format!("{stem}.{}", ext.to_ascii_uppercase()));
            if upper.is_file() {
                return Some(upper);
            }
        }
        if let Ok(entries) = fs::read_dir(&sub) {
            let target = stem.to_ascii_lowercase();
            for e in entries.flatten() {
                let p = e.path();
                if !p.is_file() {
                    continue;
                }
                let ok_ext = p
                    .extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|x| exts.iter().any(|a| a.eq_ignore_ascii_case(x)));
                if !ok_ext {
                    continue;
                }
                if p.file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.to_ascii_lowercase() == target)
                {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn inspect_esde_entry(
    entry_id: String,
    detected_label: String,
    source_dir: &Path,
    roms_dir: Option<PathBuf>,
    media_dir: Option<PathBuf>,
    matched: Option<PlatformDef>,
    roms_root: &Path,
    include_videos: bool,
    include_screenshots: bool,
) -> DetectedPlatformEntry {
    let probe_plat_id = matched
        .as_ref()
        .map(|p| p.id.as_str())
        .unwrap_or(&detected_label);
    let probe_rom_dir = matched
        .as_ref()
        .map(|p| p.rom_dir.as_str())
        .unwrap_or(&detected_label);
    let opts = EsdeImportOptions {
        overwrite: false,
        include_videos,
        include_screenshots,
        roms_dir: roms_dir.as_ref().map(|p| p.to_string_lossy().to_string()),
        media_dir: media_dir.as_ref().map(|p| p.to_string_lossy().to_string()),
    };

    match plan_esde_import(source_dir, probe_plat_id, probe_rom_dir, roms_root, &opts) {
        Ok(plan) => {
            let cover_count = plan.items.iter().filter(|i| i.src_cover.is_some()).count();
            let screenshot_count = plan
                .items
                .iter()
                .filter(|i| i.src_screenshot.is_some())
                .count();
            let video_count = plan.items.iter().filter(|i| i.src_video.is_some()).count();
            let sample_titles = plan
                .items
                .iter()
                .take(4)
                .map(|i| i.title.clone())
                .collect();
            let warning = if matched.is_none() {
                Some("未自动匹配到内置平台，请在右侧手动选择目标平台".into())
            } else if plan.items.is_empty() {
                Some("gamelist.xml 中未找到可导入的本地 ROM 文件".into())
            } else {
                None
            };
            DetectedPlatformEntry {
                id: entry_id,
                kind: "esde".into(),
                detected_label,
                source_dir: source_dir.to_string_lossy().to_string(),
                roms_dir: roms_dir.map(|p| p.to_string_lossy().to_string()),
                media_dir: media_dir.map(|p| p.to_string_lossy().to_string()),
                platform_id: matched.as_ref().map(|p| p.id.clone()),
                platform_name: matched.as_ref().map(|p| p.name.clone()),
                rom_dir_name: matched.as_ref().map(|p| p.rom_dir.clone()),
                rom_count: plan.items.len(),
                cover_count,
                screenshot_count,
                video_count,
                missing_roms: plan.missing_roms.len(),
                sample_titles,
                warning,
            }
        }
        Err(e) => DetectedPlatformEntry {
            id: entry_id,
            kind: "esde".into(),
            detected_label,
            source_dir: source_dir.to_string_lossy().to_string(),
            roms_dir: roms_dir.map(|p| p.to_string_lossy().to_string()),
            media_dir: media_dir.map(|p| p.to_string_lossy().to_string()),
            platform_id: matched.as_ref().map(|p| p.id.clone()),
            platform_name: matched.as_ref().map(|p| p.name.clone()),
            rom_dir_name: matched.as_ref().map(|p| p.rom_dir.clone()),
            rom_count: 0,
            cover_count: 0,
            screenshot_count: 0,
            video_count: 0,
            missing_roms: 0,
            sample_titles: Vec::new(),
            warning: Some(e),
        },
    }
}

fn inspect_pegasus_entry(
    entry_id: String,
    detected_label: String,
    source_dir: &Path,
    matched: Option<PlatformDef>,
    roms_root: &Path,
) -> DetectedPlatformEntry {
    let probe_plat_id = matched
        .as_ref()
        .map(|p| p.id.as_str())
        .unwrap_or(&detected_label);
    let probe_rom_dir = matched
        .as_ref()
        .map(|p| p.rom_dir.as_str())
        .unwrap_or(&detected_label);
    match plan_pegasus_import(source_dir, probe_plat_id, probe_rom_dir, roms_root) {
        Ok(plan) => {
            let cover_count = plan.items.iter().filter(|i| i.src_cover.is_some()).count();
            let sample_titles = plan
                .items
                .iter()
                .take(4)
                .map(|i| i.title.clone())
                .collect();
            let warning = if matched.is_none() {
                Some("未自动匹配到内置平台，请在右侧手动选择目标平台".into())
            } else if plan.items.is_empty() {
                Some("未找到可导入的本地 ROM 文件".into())
            } else {
                None
            };
            DetectedPlatformEntry {
                id: entry_id,
                kind: "pegasus".into(),
                detected_label,
                source_dir: source_dir.to_string_lossy().to_string(),
                roms_dir: None,
                media_dir: None,
                platform_id: matched.as_ref().map(|p| p.id.clone()),
                platform_name: matched.as_ref().map(|p| p.name.clone()),
                rom_dir_name: matched.as_ref().map(|p| p.rom_dir.clone()),
                rom_count: plan.items.len(),
                cover_count,
                screenshot_count: 0,
                video_count: 0,
                missing_roms: plan.missing_roms.len(),
                sample_titles,
                warning,
            }
        }
        Err(e) => DetectedPlatformEntry {
            id: entry_id,
            kind: "pegasus".into(),
            detected_label,
            source_dir: source_dir.to_string_lossy().to_string(),
            roms_dir: None,
            media_dir: None,
            platform_id: matched.as_ref().map(|p| p.id.clone()),
            platform_name: matched.as_ref().map(|p| p.name.clone()),
            rom_dir_name: matched.as_ref().map(|p| p.rom_dir.clone()),
            rom_count: 0,
            cover_count: 0,
            screenshot_count: 0,
            video_count: 0,
            missing_roms: 0,
            sample_titles: Vec::new(),
            warning: Some(e),
        },
    }
}

fn inspect_raw_rom_entry(
    entry_id: String,
    detected_label: String,
    source_dir: &Path,
    plat: &PlatformDef,
) -> Option<DetectedPlatformEntry> {
    let roms = list_raw_rom_files(source_dir, plat);
    if roms.is_empty() {
        return None;
    }
    let mut cover_count = 0usize;
    let mut screenshot_count = 0usize;
    let mut video_count = 0usize;
    let mut sample_titles = Vec::new();
    for rom in &roms {
        let stem = rom
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if sample_titles.len() < 4 && !stem.is_empty() {
            sample_titles.push(stem.to_string());
        }
        if find_sidecar_media(
            source_dir,
            stem,
            &["Imgs", "imgs", "images", "covers", "boxart", "media"],
            IMAGE_EXTS,
        )
        .is_some()
        {
            cover_count += 1;
        }
        if find_sidecar_media(
            source_dir,
            stem,
            &["Screenshots", "screenshots"],
            IMAGE_EXTS,
        )
        .is_some()
        {
            screenshot_count += 1;
        }
        if find_sidecar_media(source_dir, stem, &["Videos", "videos"], VIDEO_EXTS).is_some() {
            video_count += 1;
        }
    }
    Some(DetectedPlatformEntry {
        id: entry_id,
        kind: "raw_roms".into(),
        detected_label,
        source_dir: source_dir.to_string_lossy().to_string(),
        roms_dir: None,
        media_dir: None,
        platform_id: Some(plat.id.clone()),
        platform_name: Some(plat.name.clone()),
        rom_dir_name: Some(plat.rom_dir.clone()),
        rom_count: roms.len(),
        cover_count,
        screenshot_count,
        video_count,
        missing_roms: 0,
        sample_titles,
        warning: None,
    })
}

/// Scan a pack root directory and auto-detect all contained platforms (ES-DE, Pegasus, raw ROM folders).
pub fn scan_pack_root(
    raw_root: &Path,
    catalog: &PlatformCatalog,
    roms_root: &Path,
    include_videos: bool,
    include_screenshots: bool,
    session_id: Option<String>,
    source_kind: &str,
) -> Result<PackScanReport, String> {
    if !raw_root.is_dir() {
        return Err(format!("目录不存在或不是有效目录: {}", raw_root.display()));
    }
    let root = unwrap_pack_root(raw_root, catalog);
    let mut entries: Vec<DetectedPlatformEntry> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut covered_norm_names: HashSet<String> = HashSet::new();
    let mut covered_dirs: HashSet<PathBuf> = HashSet::new();
    let mut next_idx: usize = 1;

    // Pass 1: Standard ES-DE multi-system root (`gamelists/<sys>/gamelist.xml`)
    if let Some(gamelists_dir) = find_child_dir_ci(&root, &["gamelists"]) {
        let mut sys_dirs: Vec<PathBuf> = fs::read_dir(&gamelists_dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && p.join("gamelist.xml").is_file())
            .collect();
        sys_dirs.sort();

        for sys_dir in sys_dirs {
            let sys_name = sys_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            let matched = match_platform_id(catalog, &sys_name);
            let roms_dir = find_child_dir_ci(&root, &["ROMs", "Roms", "roms", "Games", "games"])
                .and_then(|rp| {
                    let mut cands = vec![sys_name.as_str()];
                    if let Some(ref m) = matched {
                        cands.push(m.id.as_str());
                        cands.push(m.rom_dir.as_str());
                    }
                    find_child_dir_ci(&rp, &cands)
                });
            let media_dir = find_child_dir_ci(&root, &["downloaded_media", "media"])
                .and_then(|mp| find_child_dir_ci(&mp, &[&sys_name]));

            if let Some(ref rd) = roms_dir {
                covered_dirs.insert(fs::canonicalize(rd).unwrap_or_else(|_| rd.clone()));
            }
            covered_dirs.insert(fs::canonicalize(&sys_dir).unwrap_or_else(|_| sys_dir.clone()));
            covered_norm_names.insert(norm_key(&sys_name));
            if let Some(ref m) = matched {
                covered_norm_names.insert(norm_key(&m.id));
                covered_norm_names.insert(norm_key(&m.rom_dir));
            }

            let entry = inspect_esde_entry(
                format!("p{next_idx}"),
                sys_name,
                &sys_dir,
                roms_dir,
                media_dir,
                matched,
                roms_root,
                include_videos,
                include_screenshots,
            );
            next_idx += 1;
            entries.push(entry);
        }
    }

    // Pass 2: Single-platform pack directly at `root`
    if entries.is_empty() {
        let folder_name = root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("pack")
            .to_string();
        if root.join("gamelist.xml").is_file() {
            let matched = match_platform_id(catalog, &folder_name);
            let entry = inspect_esde_entry(
                format!("p{next_idx}"),
                folder_name,
                &root,
                None,
                None,
                matched,
                roms_root,
                include_videos,
                include_screenshots,
            );
            next_idx += 1;
            entries.push(entry);
            covered_dirs.insert(fs::canonicalize(&root).unwrap_or_else(|_| root.clone()));
        } else if root.join("metadata.pegasus.txt").is_file() || root.join("metadata.txt").is_file()
        {
            let matched = match_platform_id(catalog, &folder_name);
            let entry = inspect_pegasus_entry(
                format!("p{next_idx}"),
                folder_name,
                &root,
                matched,
                roms_root,
            );
            next_idx += 1;
            entries.push(entry);
            covered_dirs.insert(fs::canonicalize(&root).unwrap_or_else(|_| root.clone()));
        }
    }

    // Pass 3: Multi-platform subfolders under `root` and/or `root/Roms` (`ROMs`, `Games`)
    let mut scan_parents = vec![root.clone()];
    if let Some(roms_sub) = find_child_dir_ci(&root, &["ROMs", "Roms", "roms", "Games", "games"]) {
        scan_parents.push(roms_sub);
    }

    for parent in scan_parents {
        let Ok(rd) = fs::read_dir(&parent) else {
            continue;
        };
        let mut children: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        children.sort();

        for child in children {
            let Some(name) = child.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if is_ignored_subdir(name) {
                continue;
            }
            if matches!(
                name.to_ascii_lowercase().as_str(),
                "roms" | "games"
            ) && parent == root
            {
                continue;
            }
            let canon = fs::canonicalize(&child).unwrap_or_else(|_| child.clone());
            if covered_dirs.contains(&canon) {
                continue;
            }
            let matched = match_platform_id(catalog, name);
            if covered_norm_names.contains(&norm_key(name))
                && !child.join("gamelist.xml").is_file()
                && !child.join("metadata.pegasus.txt").is_file()
                && !child.join("metadata.txt").is_file()
            {
                continue;
            }

            if child.join("gamelist.xml").is_file() {
                let entry = inspect_esde_entry(
                    format!("p{next_idx}"),
                    name.to_string(),
                    &child,
                    None,
                    None,
                    matched,
                    roms_root,
                    include_videos,
                    include_screenshots,
                );
                next_idx += 1;
                covered_dirs.insert(canon);
                entries.push(entry);
            } else if child.join("metadata.pegasus.txt").is_file()
                || child.join("metadata.txt").is_file()
            {
                let entry = inspect_pegasus_entry(
                    format!("p{next_idx}"),
                    name.to_string(),
                    &child,
                    matched,
                    roms_root,
                );
                next_idx += 1;
                covered_dirs.insert(canon);
                entries.push(entry);
            } else if let Some(ref plat) = matched {
                if let Some(entry) =
                    inspect_raw_rom_entry(format!("p{next_idx}"), name.to_string(), &child, plat)
                {
                    next_idx += 1;
                    covered_dirs.insert(canon);
                    entries.push(entry);
                }
            }
        }
    }

    if entries.is_empty() {
        warnings.push(
            "未在该目录/压缩包中检测到 ES-DE (gamelist.xml)、天马 (metadata.pegasus.txt) 或已知平台的 ROM 子文件夹。".into(),
        );
    }

    let total_games: usize = entries.iter().map(|e| e.rom_count).sum();
    let matched_platforms = entries.iter().filter(|e| e.platform_id.is_some()).count();
    let unmatched_platforms = entries.len().saturating_sub(matched_platforms);

    Ok(PackScanReport {
        session_id,
        source_kind: source_kind.to_string(),
        source_dir: root.to_string_lossy().to_string(),
        platforms: entries,
        total_games,
        matched_platforms,
        unmatched_platforms,
        warnings,
    })
}

/// Extract a `.zip` archive safely into `dst_dir` with Zip Slip and Zip Bomb protection.
pub fn extract_pack_zip(zip_path: &Path, dst_dir: &Path) -> Result<usize, String> {
    let file = fs::File::open(zip_path).map_err(|e| format!("打开压缩包失败: {e}"))?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("无效的 .zip 压缩包: {e}"))?;
    if archive.len() > MAX_PACK_ZIP_ENTRIES {
        return Err(format!(
            "压缩包条目数 {} 超过上限 {MAX_PACK_ZIP_ENTRIES}",
            archive.len()
        ));
    }

    fs::create_dir_all(dst_dir).map_err(|e| format!("创建解压目录失败: {e}"))?;
    let mut total_written: u64 = 0;
    let mut files_extracted: usize = 0;
    let mut buf = [0u8; 64 * 1024];

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("读取压缩包条目 #{i} 失败: {e}"))?;
        if entry.is_symlink() {
            return Err(format!("安全拦截：压缩包包含符号链接 {}", entry.name()));
        }
        if let Some(mode) = entry.unix_mode() {
            if (mode & 0o17_0000) == 0o12_0000 {
                return Err(format!("安全拦截：压缩包包含符号链接 {}", entry.name()));
            }
        }
        let parts = validate_zip_entry_path(entry.name())?;
        if entry.is_dir() || parts.is_empty() {
            continue;
        }
        if parts
            .first()
            .is_some_and(|p| p.eq_ignore_ascii_case("__MACOSX"))
            || parts
                .last()
                .is_some_and(|f| f == ".DS_Store" || f.starts_with("._"))
        {
            continue;
        }

        let mut out_path = dst_dir.to_path_buf();
        for seg in &parts {
            out_path.push(seg);
        }
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建子目录失败: {e}"))?;
        }

        let mut out_file =
            fs::File::create(&out_path).map_err(|e| format!("写入解压文件失败: {e}"))?;
        loop {
            let n = entry
                .read(&mut buf)
                .map_err(|e| format!("解压读取失败: {e}"))?;
            if n == 0 {
                break;
            }
            total_written = total_written.saturating_add(n as u64);
            if total_written > MAX_PACK_EXTRACTED_BYTES {
                return Err("解压总大小超过上限，已中止".into());
            }
            out_file
                .write_all(&buf[..n])
                .map_err(|e| format!("写入磁盘失败（请检查 TF 卡剩余空间）: {e}"))?;
        }
        files_extracted += 1;
    }

    if files_extracted == 0 {
        return Err("压缩包内没有可解压的文件".into());
    }
    Ok(files_extracted)
}

fn copy_file_atomic(src: &Path, dst: &Path, overwrite: bool) -> Result<bool, String> {
    if dst.exists() && !overwrite {
        return Ok(false);
    }
    let parent = dst
        .parent()
        .ok_or_else(|| format!("无效目标路径: {}", dst.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    let fname = dst
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = parent.join(format!(".{fname}.fluxtmp"));
    if let Err(e) = fs::copy(src, &tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("复制 {} 失败: {e}", src.display()));
    }
    if let Err(e) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("提交 {} 失败: {e}", dst.display()));
    }
    Ok(true)
}

fn execute_raw_roms_import(
    source_dir: &Path,
    plat: &PlatformDef,
    roms_root: &Path,
    overwrite: bool,
    include_videos: bool,
    include_screenshots: bool,
) -> Result<RawRomImportReport, String> {
    let roms = list_raw_rom_files(source_dir, plat);
    let dst_rom_dir = roms_root.join(&plat.rom_dir);
    fs::create_dir_all(&dst_rom_dir).map_err(|e| format!("创建目标 ROM 目录失败: {e}"))?;

    let mut rep = RawRomImportReport::default();
    for src_rom in roms {
        let Some(fname) = src_rom.file_name() else {
            continue;
        };
        let dst_rom = dst_rom_dir.join(fname);
        match copy_file_atomic(&src_rom, &dst_rom, overwrite) {
            Ok(true) => rep.roms_copied += 1,
            Ok(false) => rep.roms_skipped += 1,
            Err(e) => {
                rep.errors.push(e);
                continue;
            }
        }
        let stem = src_rom
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if stem.is_empty() {
            continue;
        }
        if let Some(src_cover) = find_sidecar_media(
            source_dir,
            stem,
            &["Imgs", "imgs", "images", "covers", "boxart", "media"],
            IMAGE_EXTS,
        ) {
            let ext = src_cover
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("png")
                .to_ascii_lowercase();
            let dst_cover = dst_rom_dir.join("Imgs").join(format!("{stem}.{ext}"));
            match copy_file_atomic(&src_cover, &dst_cover, overwrite) {
                Ok(true) => rep.covers_copied += 1,
                Ok(false) => rep.covers_skipped += 1,
                Err(e) => rep.errors.push(e),
            }
        }
        if include_screenshots {
            if let Some(src_shot) = find_sidecar_media(
                source_dir,
                stem,
                &["Screenshots", "screenshots"],
                IMAGE_EXTS,
            ) {
                let ext = src_shot
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("png")
                    .to_ascii_lowercase();
                let dst_shot = dst_rom_dir.join("Screenshots").join(format!("{stem}.{ext}"));
                match copy_file_atomic(&src_shot, &dst_shot, overwrite) {
                    Ok(true) => rep.screenshots_copied += 1,
                    Ok(false) => rep.screenshots_skipped += 1,
                    Err(e) => rep.errors.push(e),
                }
            }
        }
        if include_videos {
            if let Some(src_vid) =
                find_sidecar_media(source_dir, stem, &["Videos", "videos"], VIDEO_EXTS)
            {
                let ext = src_vid
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("mp4")
                    .to_ascii_lowercase();
                let dst_vid = dst_rom_dir.join("Videos").join(format!("{stem}.{ext}"));
                match copy_file_atomic(&src_vid, &dst_vid, overwrite) {
                    Ok(true) => rep.videos_copied += 1,
                    Ok(false) => rep.videos_skipped += 1,
                    Err(e) => rep.errors.push(e),
                }
            }
        }
        if let Some(info_dir) = find_child_dir_ci(source_dir, &["Info", "info"]) {
            let src_info = info_dir.join(format!("{stem}.txt"));
            if src_info.is_file() {
                let dst_info = dst_rom_dir.join("Info").join(format!("{stem}.txt"));
                match copy_file_atomic(&src_info, &dst_info, overwrite) {
                    Ok(true) => rep.info_written += 1,
                    Ok(false) => {}
                    Err(e) => rep.errors.push(e),
                }
            }
        }
    }
    Ok(rep)
}

/// Dispatch all `/api/pack-import/*` HTTP requests.
pub fn handle_pack_import_request(
    mut req: Request,
    ctx: &WebServerContext,
    raw_url: &str,
    path: &str,
) {
    let method = req.method().clone();
    let resp = match (method, path) {
        (Method::Get, "/api/pack-import/browse") => handle_browse(ctx, raw_url),
        (Method::Post, "/api/pack-import/upload/init") => handle_upload_init(&mut req, ctx),
        (Method::Post, "/api/pack-import/upload/chunk") => {
            handle_upload_chunk(&mut req, ctx, raw_url)
        }
        (Method::Post, "/api/pack-import/upload/file") => {
            handle_upload_extracted_file(&mut req, ctx, raw_url)
        }
        (Method::Post, "/api/pack-import/upload/inspect") => handle_upload_inspect(&mut req, ctx),
        (Method::Post, "/api/pack-import/scan-dir") => handle_scan_dir(&mut req, ctx),
        (Method::Post, "/api/pack-import/execute") => handle_execute(&mut req, ctx),
        (Method::Delete, p) if p.starts_with("/api/pack-import/session/") => {
            let sid = url_decode(&p["/api/pack-import/session/".len()..]);
            if !is_valid_session_id(&sid) {
                err_response(400, "invalid session_id")
            } else {
                let dir = pack_tmp_root(ctx).join(&sid);
                if dir.exists() {
                    let _ = fs::remove_dir_all(&dir);
                }
                json_response(200, json!({ "ok": true, "session_id": sid }))
            }
        }
        _ => err_response(404, "not found"),
    };
    let _ = req.respond(resp);
}

fn handle_browse(
    ctx: &WebServerContext,
    raw_url: &str,
) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    let default_root = default_browse_root(ctx);
    let requested = query_param(raw_url, "path")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let target = requested
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| default_root.clone());

    if !target.is_dir() {
        return err_response(
            400,
            &format!("目录不存在或无法读取: {}", target.display()),
        );
    }

    let mut dirs = Vec::new();
    let mut zips = Vec::new();
    if let Ok(rd) = fs::read_dir(&target) {
        for e in rd.flatten() {
            let p = e.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.') || name.eq_ignore_ascii_case("System Volume Information") {
                continue;
            }
            if p.is_dir() {
                dirs.push(json!({
                    "name": name,
                    "path": p.to_string_lossy(),
                    "hint": dir_pack_hint(&p),
                }));
            } else if p.is_file()
                && p.extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|x| x.eq_ignore_ascii_case("zip"))
            {
                let size_bytes = p.metadata().map(|m| m.len()).unwrap_or(0);
                zips.push(json!({
                    "name": name,
                    "path": p.to_string_lossy(),
                    "size_bytes": size_bytes,
                }));
            }
        }
    }
    dirs.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase()
            .cmp(&b["name"].as_str().unwrap_or("").to_ascii_lowercase())
    });
    zips.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .to_ascii_lowercase()
            .cmp(&b["name"].as_str().unwrap_or("").to_ascii_lowercase())
    });

    let mut roots = Vec::new();
    let mut seen_roots = HashSet::new();
    let mut push_root = |label: &str, p: PathBuf| {
        if p.is_dir() && seen_roots.insert(p.clone()) {
            roots.push(json!({ "label": label, "path": p.to_string_lossy() }));
        }
    };
    push_root("TF 卡根目录", default_root.clone());
    push_root("Roms 目录", ctx.games_dir.clone());
    for (label, rel) in [
        ("ES-DE", "ES-DE"),
        ("Downloads", "Downloads"),
        ("Download", "Download"),
    ] {
        push_root(label, default_root.join(rel));
    }

    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_string_lossy().to_string());

    json_response(
        200,
        json!({
            "ok": true,
            "path": target.to_string_lossy(),
            "parent": parent,
            "default_root": default_root.to_string_lossy(),
            "roots": roots,
            "dirs": dirs,
            "zips": zips,
        }),
    )
}

fn handle_upload_init(
    req: &mut Request,
    ctx: &WebServerContext,
) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    let bytes = match read_body_limited(req, 64 * 1024) {
        Ok(b) => b,
        Err(e) => return err_response(400, e),
    };
    #[derive(Deserialize)]
    struct InitReq {
        #[serde(default)]
        filename: String,
        #[serde(default)]
        total_size: u64,
        #[serde(default)]
        mode: Option<String>,
    }
    let body: InitReq = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => return err_response(400, &format!("invalid json: {e}")),
    };
    let extracted_mode = body
        .mode
        .as_deref()
        .is_some_and(|m| m.eq_ignore_ascii_case("extracted"));
    let fname = body.filename.trim();
    if !extracted_mode {
        if !fname.to_ascii_lowercase().ends_with(".zip") {
            return err_response(400, "目前仅支持 .zip 格式的整合包压缩文件");
        }
        if body.total_size == 0 || body.total_size > MAX_PACK_ZIP_BYTES {
            return err_response(400, "文件大小无效或超过 16 GiB 上限");
        }
    } else if body.total_size > MAX_PACK_EXTRACTED_BYTES {
        return err_response(400, "整合包解压总大小超过 128 GiB 上限");
    }

    let sid = new_session_id();
    let session_dir = pack_tmp_root(ctx).join(&sid);
    if let Err(e) = fs::create_dir_all(&session_dir) {
        return err_response(500, &format!("创建暂存目录失败: {e}"));
    }
    if extracted_mode {
        if let Err(e) = fs::create_dir_all(session_dir.join("extracted")) {
            let _ = fs::remove_dir_all(&session_dir);
            return err_response(500, &format!("创建解压暂存目录失败: {e}"));
        }
    } else if let Err(e) = fs::File::create(session_dir.join("upload.zip")) {
        let _ = fs::remove_dir_all(&session_dir);
        return err_response(500, &format!("创建暂存压缩包失败: {e}"));
    }
    let meta = PackUploadMeta {
        session_id: sid.clone(),
        filename: if fname.is_empty() {
            "pc_extracted".to_string()
        } else {
            fname.to_string()
        },
        total_size: body.total_size,
        received: 0,
    };
    if let Ok(json_str) = serde_json::to_string(&meta) {
        let _ = fs::write(session_dir.join("meta.json"), json_str);
    }

    json_response(
        200,
        json!({
            "ok": true,
            "session_id": sid,
            "chunk_size": MAX_PACK_CHUNK_BYTES,
            "mode": if extracted_mode { "extracted" } else { "zip" },
        }),
    )
}

/// Write a chunk of a PC-extracted pack file into `extracted_dir/<rel_path>`.
/// Returns `Ok(true)` if written, or `Ok(false)` if skipped (e.g. `__MACOSX` / `.DS_Store`).
pub fn write_extracted_session_file(
    extracted_dir: &Path,
    rel_path: &str,
    offset: u64,
    chunk: &[u8],
) -> Result<bool, String> {
    let parts = validate_zip_entry_path(rel_path)?;
    if parts.is_empty() {
        return Ok(false);
    }
    if parts
        .first()
        .is_some_and(|p| p.eq_ignore_ascii_case("__MACOSX"))
        || parts
            .last()
            .is_some_and(|f| f == ".DS_Store" || f.starts_with("._"))
    {
        return Ok(false);
    }
    let end_offset = offset.saturating_add(chunk.len() as u64);
    if end_offset > FAT32_MAX_FILE_BYTES {
        return Err(format!(
            "单个文件超过 FAT32 的 4 GiB 单文件上限，无法写入 TF 卡: {rel_path}"
        ));
    }

    let mut target = extracted_dir.to_path_buf();
    for seg in &parts {
        target.push(seg);
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建子目录失败: {e}"))?;
    }

    let mut f = if offset == 0 {
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&target)
            .map_err(|e| format!("创建文件失败（请检查 TF 卡空间或文件名）: {e}"))?
    } else {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .open(&target)
            .map_err(|e| format!("打开文件失败: {e}"))?;
        f.seek(SeekFrom::Start(offset))
            .map_err(|e| format!("定位文件分片偏移失败: {e}"))?;
        f
    };
    if !chunk.is_empty() {
        f.write_all(chunk)
            .map_err(|e| format!("写入文件失败（请检查 TF 卡剩余空间）: {e}"))?;
    }
    Ok(true)
}

fn handle_upload_extracted_file(
    req: &mut Request,
    ctx: &WebServerContext,
    raw_url: &str,
) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    let Some(sid) = query_param(raw_url, "session_id") else {
        return err_response(400, "missing session_id");
    };
    if !is_valid_session_id(&sid) {
        return err_response(400, "invalid session_id");
    }
    let Some(rel_path) = query_param(raw_url, "path") else {
        return err_response(400, "missing path");
    };
    let offset: u64 = query_param(raw_url, "offset")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let extracted_dir = pack_tmp_root(ctx).join(&sid).join("extracted");
    if !extracted_dir.is_dir() {
        return err_response(404, "upload session not found");
    }

    let chunk = match read_body_limited(req, MAX_PACK_CHUNK_BYTES) {
        Ok(b) => b,
        Err(e) => return err_response(413, e),
    };

    match write_extracted_session_file(&extracted_dir, &rel_path, offset, &chunk) {
        Ok(written) => json_response(
            200,
            json!({
                "ok": true,
                "session_id": sid,
                "skipped": !written,
                "written": offset.saturating_add(chunk.len() as u64),
            }),
        ),
        Err(e) => err_response(400, &e),
    }
}

fn handle_upload_chunk(
    req: &mut Request,
    ctx: &WebServerContext,
    raw_url: &str,
) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    let Some(sid) = query_param(raw_url, "session_id") else {
        return err_response(400, "missing session_id");
    };
    if !is_valid_session_id(&sid) {
        return err_response(400, "invalid session_id");
    }
    let offset: u64 = query_param(raw_url, "offset")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let session_dir = pack_tmp_root(ctx).join(&sid);
    let zip_path = session_dir.join("upload.zip");
    if !zip_path.is_file() {
        return err_response(404, "upload session not found");
    }

    let chunk = match read_body_limited(req, MAX_PACK_CHUNK_BYTES) {
        Ok(b) => b,
        Err(e) => return err_response(413, e),
    };
    let mut f = match OpenOptions::new().write(true).open(&zip_path) {
        Ok(f) => f,
        Err(e) => return err_response(500, &format!("打开暂存文件失败: {e}")),
    };
    if let Err(e) = f.seek(SeekFrom::Start(offset)) {
        return err_response(500, &format!("定位分片偏移失败: {e}"));
    }
    if let Err(e) = f.write_all(&chunk) {
        return err_response(500, &format!("写入分片失败（请检查 TF 卡空间）: {e}"));
    }

    let received = offset.saturating_add(chunk.len() as u64);
    let meta_path = session_dir.join("meta.json");
    let mut total_size = received;
    if let Ok(raw) = fs::read_to_string(&meta_path) {
        if let Ok(mut meta) = serde_json::from_str::<PackUploadMeta>(&raw) {
            meta.received = meta.received.max(received);
            total_size = meta.total_size;
            if let Ok(s) = serde_json::to_string(&meta) {
                let _ = fs::write(&meta_path, s);
            }
        }
    }

    json_response(
        200,
        json!({
            "ok": true,
            "session_id": sid,
            "received": received,
            "total_size": total_size,
        }),
    )
}

fn handle_upload_inspect(
    req: &mut Request,
    ctx: &WebServerContext,
) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    let bytes = match read_body_limited(req, 64 * 1024) {
        Ok(b) => b,
        Err(e) => return err_response(400, e),
    };
    #[derive(Deserialize)]
    struct InspectReq {
        session_id: String,
        #[serde(default = "default_true")]
        include_videos: bool,
        #[serde(default = "default_true")]
        include_screenshots: bool,
    }
    let body: InspectReq = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => return err_response(400, &format!("invalid json: {e}")),
    };
    if !is_valid_session_id(&body.session_id) {
        return err_response(400, "invalid session_id");
    }
    let session_dir = pack_tmp_root(ctx).join(&body.session_id);
    let zip_path = session_dir.join("upload.zip");
    let extracted_dir = session_dir.join("extracted");

    if !extracted_dir.is_dir() {
        if !zip_path.is_file() {
            return err_response(404, "未找到上传的压缩包会话，请重新选择文件上传");
        }
        if let Err(e) = extract_pack_zip(&zip_path, &extracted_dir) {
            let _ = fs::remove_dir_all(&session_dir);
            return err_response(400, &e);
        }
        // Free TF card space immediately once extracted
        let _ = fs::remove_file(&zip_path);
    }

    let catalog = load_effective_catalog(ctx).unwrap_or_default();
    match scan_pack_root(
        &extracted_dir,
        &catalog,
        &ctx.games_dir,
        body.include_videos,
        body.include_screenshots,
        Some(body.session_id),
        "zip",
    ) {
        Ok(report) => json_response(200, json!({ "ok": true, "report": report })),
        Err(e) => err_response(400, &e),
    }
}

fn handle_scan_dir(
    req: &mut Request,
    ctx: &WebServerContext,
) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    let bytes = match read_body_limited(req, 64 * 1024) {
        Ok(b) => b,
        Err(e) => return err_response(400, e),
    };
    #[derive(Deserialize)]
    struct ScanDirReq {
        source_dir: String,
        #[serde(default = "default_true")]
        include_videos: bool,
        #[serde(default = "default_true")]
        include_screenshots: bool,
    }
    let body: ScanDirReq = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => return err_response(400, &format!("invalid json: {e}")),
    };
    let src_str = body.source_dir.trim();
    if src_str.is_empty() {
        return err_response(400, "请先选择整合包目录或 .zip 压缩包");
    }
    let src_path = PathBuf::from(src_str);

    if !src_path.exists() {
        if looks_like_pc_path(src_str) {
            return err_response(
                400,
                "该路径是电脑本地路径，掌机无法直接读取电脑硬盘。请直接点击上方「选择 .zip 压缩包」从电脑上传，或点击「浏览 TF 卡」选择已拷入掌机 TF 卡的目录/压缩包。",
            );
        }
        return err_response(
            400,
            &format!("掌机 TF 卡上未找到该路径: {src_str}（请点击「浏览 TF 卡」直接点选）"),
        );
    }

    let catalog = load_effective_catalog(ctx).unwrap_or_default();

    // Also support selecting a `.zip` file already stored on the TF card
    if src_path.is_file() {
        let is_zip = src_path
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| x.eq_ignore_ascii_case("zip"));
        if !is_zip {
            return err_response(400, "选中的是普通文件，请选择目录或 .zip 压缩包");
        }
        let sid = new_session_id();
        let session_dir = pack_tmp_root(ctx).join(&sid);
        let extracted_dir = session_dir.join("extracted");
        if let Err(e) = extract_pack_zip(&src_path, &extracted_dir) {
            let _ = fs::remove_dir_all(&session_dir);
            return err_response(400, &e);
        }
        return match scan_pack_root(
            &extracted_dir,
            &catalog,
            &ctx.games_dir,
            body.include_videos,
            body.include_screenshots,
            Some(sid),
            "zip",
        ) {
            Ok(report) => json_response(200, json!({ "ok": true, "report": report })),
            Err(e) => err_response(400, &e),
        };
    }

    match scan_pack_root(
        &src_path,
        &catalog,
        &ctx.games_dir,
        body.include_videos,
        body.include_screenshots,
        None,
        "dir",
    ) {
        Ok(report) => json_response(200, json!({ "ok": true, "report": report })),
        Err(e) => err_response(400, &e),
    }
}

fn handle_execute(
    req: &mut Request,
    ctx: &WebServerContext,
) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    let bytes = match read_body_limited(req, 256 * 1024) {
        Ok(b) => b,
        Err(e) => return err_response(400, e),
    };
    let body: PackExecuteReq = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => return err_response(400, &format!("invalid json: {e}")),
    };
    if body.entries.is_empty() {
        return err_response(400, "请至少勾选一个要导入的平台");
    }

    let catalog = load_effective_catalog(ctx).unwrap_or_default();
    let mut results = Vec::new();
    let mut platforms_imported = 0usize;
    let mut platforms_failed = 0usize;
    let mut total_roms_copied = 0usize;
    let mut total_roms_skipped = 0usize;
    let mut total_covers_copied = 0usize;
    let mut total_screenshots_copied = 0usize;
    let mut total_videos_copied = 0usize;
    let mut total_info_written = 0usize;

    for item in &body.entries {
        let plat_id = item.platform_id.trim();
        let Some(plat) = find_platform(&catalog, plat_id).cloned() else {
            platforms_failed += 1;
            results.push(json!({
                "ok": false,
                "platform_id": plat_id,
                "source_dir": item.source_dir,
                "error": format!("未知目标平台: {plat_id}"),
            }));
            continue;
        };
        let src = PathBuf::from(item.source_dir.trim());
        if !src.is_dir() {
            platforms_failed += 1;
            results.push(json!({
                "ok": false,
                "platform_id": plat.id,
                "platform_name": plat.name,
                "source_dir": item.source_dir,
                "error": "源目录不存在（可能临时解压会话已清理）",
            }));
            continue;
        }

        match item.kind.as_str() {
            "esde" => {
                let opts = EsdeImportOptions {
                    overwrite: body.overwrite,
                    include_videos: body.include_videos,
                    include_screenshots: body.include_screenshots,
                    roms_dir: item.roms_dir.clone(),
                    media_dir: item.media_dir.clone(),
                };
                match plan_esde_import(&src, &plat.id, &plat.rom_dir, &ctx.games_dir, &opts)
                    .and_then(|plan| execute_esde_import(&plan, &ctx.games_dir, body.overwrite))
                {
                    Ok(rep) => {
                        platforms_imported += 1;
                        total_roms_copied += rep.roms_copied;
                        total_roms_skipped += rep.roms_skipped;
                        total_covers_copied += rep.covers_copied;
                        total_screenshots_copied += rep.screenshots_copied;
                        total_videos_copied += rep.videos_copied;
                        total_info_written += rep.info_written;
                        results.push(json!({
                            "ok": true,
                            "kind": "esde",
                            "platform_id": plat.id,
                            "platform_name": plat.name,
                            "roms_copied": rep.roms_copied,
                            "roms_skipped": rep.roms_skipped,
                            "covers_copied": rep.covers_copied,
                            "screenshots_copied": rep.screenshots_copied,
                            "videos_copied": rep.videos_copied,
                            "info_written": rep.info_written,
                            "errors": rep.errors,
                        }));
                    }
                    Err(e) => {
                        platforms_failed += 1;
                        results.push(json!({
                            "ok": false,
                            "kind": "esde",
                            "platform_id": plat.id,
                            "platform_name": plat.name,
                            "error": e,
                        }));
                    }
                }
            }
            "pegasus" => {
                match plan_pegasus_import(&src, &plat.id, &plat.rom_dir, &ctx.games_dir)
                    .and_then(|plan| execute_pegasus_import(&plan, &ctx.games_dir, body.overwrite))
                {
                    Ok(rep) => {
                        platforms_imported += 1;
                        total_roms_copied += rep.roms_copied;
                        total_roms_skipped += rep.roms_skipped;
                        total_covers_copied += rep.covers_copied;
                        results.push(json!({
                            "ok": true,
                            "kind": "pegasus",
                            "platform_id": plat.id,
                            "platform_name": plat.name,
                            "roms_copied": rep.roms_copied,
                            "roms_skipped": rep.roms_skipped,
                            "covers_copied": rep.covers_copied,
                            "screenshots_copied": 0,
                            "videos_copied": 0,
                            "info_written": 0,
                            "errors": Vec::<String>::new(),
                        }));
                    }
                    Err(e) => {
                        platforms_failed += 1;
                        results.push(json!({
                            "ok": false,
                            "kind": "pegasus",
                            "platform_id": plat.id,
                            "platform_name": plat.name,
                            "error": e,
                        }));
                    }
                }
            }
            "raw_roms" => {
                match execute_raw_roms_import(
                    &src,
                    &plat,
                    &ctx.games_dir,
                    body.overwrite,
                    body.include_videos,
                    body.include_screenshots,
                ) {
                    Ok(rep) => {
                        platforms_imported += 1;
                        total_roms_copied += rep.roms_copied;
                        total_roms_skipped += rep.roms_skipped;
                        total_covers_copied += rep.covers_copied;
                        total_screenshots_copied += rep.screenshots_copied;
                        total_videos_copied += rep.videos_copied;
                        total_info_written += rep.info_written;
                        results.push(json!({
                            "ok": true,
                            "kind": "raw_roms",
                            "platform_id": plat.id,
                            "platform_name": plat.name,
                            "roms_copied": rep.roms_copied,
                            "roms_skipped": rep.roms_skipped,
                            "covers_copied": rep.covers_copied,
                            "screenshots_copied": rep.screenshots_copied,
                            "videos_copied": rep.videos_copied,
                            "info_written": rep.info_written,
                            "errors": rep.errors,
                        }));
                    }
                    Err(e) => {
                        platforms_failed += 1;
                        results.push(json!({
                            "ok": false,
                            "kind": "raw_roms",
                            "platform_id": plat.id,
                            "platform_name": plat.name,
                            "error": e,
                        }));
                    }
                }
            }
            other => {
                platforms_failed += 1;
                results.push(json!({
                    "ok": false,
                    "platform_id": plat.id,
                    "error": format!("不支持的导入类型: {other}"),
                }));
            }
        }
    }

    if total_roms_copied > 0
        || total_covers_copied > 0
        || total_screenshots_copied > 0
        || total_videos_copied > 0
        || total_info_written > 0
    {
        ctx.reload_seq.fetch_add(1, Ordering::Release);
    }

    if body.cleanup_session.unwrap_or(true) {
        if let Some(ref sid) = body.session_id {
            if is_valid_session_id(sid) {
                let _ = fs::remove_dir_all(pack_tmp_root(ctx).join(sid));
            }
        }
    }

    let summary_by_kind: BTreeMap<String, usize> = BTreeMap::new();
    let _ = summary_by_kind;

    json_response(
        200,
        json!({
            "ok": true,
            "platforms_imported": platforms_imported,
            "platforms_failed": platforms_failed,
            "total_roms_copied": total_roms_copied,
            "total_roms_skipped": total_roms_skipped,
            "total_covers_copied": total_covers_copied,
            "total_screenshots_copied": total_screenshots_copied,
            "total_videos_copied": total_videos_copied,
            "total_info_written": total_info_written,
            "results": results,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("fluxui_pack_import_{tag}_{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_catalog() -> PlatformCatalog {
        let toml_str = r##"
[[platforms]]
id = "gba"
name = "Game Boy Advance"
category = "handheld"
media_type = "cart"
theme_color = "#6366F1"
led_color = "blue"
rom_dir = "GBA"
extensions = ["gba", "zip"]
runner = "retroarch"
core = "mgba_libretro.so"

[[platforms]]
id = "sfc"
name = "Super Famicom"
category = "cart_console"
media_type = "cart"
theme_color = "#8B5CF6"
led_color = "purple"
rom_dir = "SFC"
extensions = ["sfc", "smc", "zip"]
runner = "retroarch"
core = "snes9x_libretro.so"

[[platforms]]
id = "ps"
name = "PlayStation"
category = "disc_console"
media_type = "disc"
theme_color = "#3B82F6"
led_color = "blue"
rom_dir = "PS"
extensions = ["chd", "cue", "bin", "pbp"]
runner = "retroarch"
core = "pcsx_rearmed_libretro.so"
"##;
        toml::from_str(toml_str).unwrap()
    }

    #[test]
    fn matches_platform_aliases_against_catalog() {
        let cat = sample_catalog();
        assert_eq!(match_platform_id(&cat, "snes").unwrap().id, "sfc");
        assert_eq!(match_platform_id(&cat, "SuperFamicom").unwrap().id, "sfc");
        assert_eq!(match_platform_id(&cat, "psx").unwrap().id, "ps");
        assert_eq!(match_platform_id(&cat, "PS1").unwrap().id, "ps");
        assert_eq!(match_platform_id(&cat, "GBA").unwrap().id, "gba");
        assert!(match_platform_id(&cat, "unknown_console").is_none());
    }

    #[test]
    fn detects_pc_paths_cleanly() {
        assert!(looks_like_pc_path(r"C:\Users\alice\Downloads\pack"));
        assert!(looks_like_pc_path("D:/Roms/ES-DE"));
        assert!(looks_like_pc_path("/Users/alice/Downloads/pack"));
        assert!(!looks_like_pc_path("/mnt/sdcard/Roms/GBA"));
    }

    #[test]
    fn extracts_zip_and_scans_multi_platform_pack() {
        let root = temp_dir("multi_zip");
        let zip_path = root.join("all_in_one.zip");
        let extracted = root.join("extracted");
        let roms_out = root.join("Roms");
        fs::create_dir_all(&roms_out).unwrap();

        {
            let f = fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            // Wrapper folder + ES-DE GBA + raw SNES folder
            zw.start_file("MyRetroPack/gamelists/gba/gamelist.xml", opts)
                .unwrap();
            zw.write_all(
                b"<gameList><game><path>./metroid.gba</path><name>Metroid Fusion</name></game></gameList>",
            )
            .unwrap();
            zw.start_file("MyRetroPack/ROMs/gba/metroid.gba", opts)
                .unwrap();
            zw.write_all(b"GBA_ROM_DATA").unwrap();
            zw.start_file("MyRetroPack/downloaded_media/gba/covers/metroid.png", opts)
                .unwrap();
            zw.write_all(b"PNG_COVER").unwrap();
            zw.start_file("MyRetroPack/ROMs/snes/chrono.sfc", opts)
                .unwrap();
            zw.write_all(b"SFC_ROM_DATA").unwrap();
            zw.start_file("MyRetroPack/ROMs/snes/Imgs/chrono.png", opts)
                .unwrap();
            zw.write_all(b"SFC_COVER").unwrap();
            zw.finish().unwrap();
        }

        let count = extract_pack_zip(&zip_path, &extracted).unwrap();
        assert_eq!(count, 5);

        let cat = sample_catalog();
        let report = scan_pack_root(
            &extracted,
            &cat,
            &roms_out,
            true,
            true,
            Some("pack_test".into()),
            "zip",
        )
        .unwrap();

        assert_eq!(report.platforms.len(), 2);
        assert_eq!(report.matched_platforms, 2);
        assert_eq!(report.total_games, 2);

        let gba = report
            .platforms
            .iter()
            .find(|p| p.platform_id.as_deref() == Some("gba"))
            .unwrap();
        assert_eq!(gba.kind, "esde");
        assert_eq!(gba.rom_count, 1);
        assert_eq!(gba.cover_count, 1);

        let sfc = report
            .platforms
            .iter()
            .find(|p| p.platform_id.as_deref() == Some("sfc"))
            .unwrap();
        assert_eq!(sfc.kind, "raw_roms");
        assert_eq!(sfc.rom_count, 1);
        assert_eq!(sfc.cover_count, 1);

        // Execute raw_roms import for SFC
        let sfc_plat = find_platform(&cat, "sfc").unwrap();
        let raw_rep = execute_raw_roms_import(
            Path::new(&sfc.source_dir),
            sfc_plat,
            &roms_out,
            false,
            true,
            true,
        )
        .unwrap();
        assert_eq!(raw_rep.roms_copied, 1);
        assert_eq!(raw_rep.covers_copied, 1);
        assert!(roms_out.join("SFC/chrono.sfc").is_file());
        assert!(roms_out.join("SFC/Imgs/chrono.png").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_zip_slip_during_pack_extract() {
        let root = temp_dir("zip_slip");
        let zip_path = root.join("evil.zip");
        let extracted = root.join("extracted");
        {
            let f = fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            zw.start_file("../../etc/evil.txt", opts).unwrap();
            zw.write_all(b"evil").unwrap();
            zw.finish().unwrap();
        }
        let err = extract_pack_zip(&zip_path, &extracted).unwrap_err();
        assert!(err.contains("Zip Slip"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn writes_pc_extracted_files_chunked_and_blocks_zip_slip() {
        let root = temp_dir("pc_extracted");
        let extracted = root.join("extracted");
        fs::create_dir_all(&extracted).unwrap();

        // Multi-chunk write for a ROM file
        assert!(write_extracted_session_file(&extracted, "Pack/Roms/GBA/test.gba", 0, b"HELLO_").unwrap());
        assert!(write_extracted_session_file(&extracted, "Pack/Roms/GBA/test.gba", 6, b"WORLD").unwrap());
        assert_eq!(
            fs::read(extracted.join("Pack/Roms/GBA/test.gba")).unwrap(),
            b"HELLO_WORLD"
        );

        // macOS junk is skipped cleanly
        assert!(!write_extracted_session_file(&extracted, "__MACOSX/._test.gba", 0, b"junk").unwrap());

        // Zip Slip and >4GiB FAT32 single-file writes are rejected
        assert!(write_extracted_session_file(&extracted, "../evil.gba", 0, b"x").is_err());
        assert!(
            write_extracted_session_file(&extracted, "Pack/Roms/PS/huge.iso", FAT32_MAX_FILE_BYTES, b"x")
                .is_err()
        );

        let _ = fs::remove_dir_all(&root);
    }
}
