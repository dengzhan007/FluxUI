//! Web Collection ZIP export, 8 MiB chunked upload, and SHA-256 deduplicated import.

use crate::modzip::{MAX_ZIP_ENTRY_COUNT, validate_zip_entry_path};
use flux_cloud::crypto::sha256_file;
use flux_core::{PlatformDef, scan_platform};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub const MAX_CHUNK_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_COLLECTION_UNCOMPRESSED_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB
pub const MAX_COLLECTION_ENTRIES: usize = 10_000;
pub const COLLECTION_MANIFEST_NAME: &str = "fluxui-collection.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionManifest {
    pub schema_version: u32,
    pub exported_at_unix: u64,
    pub platform_id: String,
    pub platform_name: String,
    pub rom_dir: String,
    pub include_saves: bool,
    pub items: Vec<CollectionItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionItem {
    pub title: String,
    pub rom_rel: String,
    pub rom_sha256: String,
    pub rom_size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_rel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub info_txt_rel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_rel: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guide_rels: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cheat_rel: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub save_rels: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportSummary {
    pub ok: bool,
    pub platform_id: String,
    pub imported: usize,
    pub skipped_duplicates: usize,
    pub assets_added: usize,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UploadMeta {
    upload_id: String,
    filename: String,
    total_size: u64,
    chunk_size: usize,
    created_at_unix: u64,
}

/// Reader wrapper that deletes the backing temporary file when dropped.
pub struct TempFileReader {
    file: Option<File>,
    path: PathBuf,
}

impl TempFileReader {
    pub fn open(path: PathBuf) -> io::Result<Self> {
        let file = File::open(&path)?;
        Ok(Self {
            file: Some(file),
            path,
        })
    }

    pub fn len(&self) -> u64 {
        self.file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map(|m| m.len())
            .unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Read for TempFileReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.file.as_mut() {
            Some(f) => f.read(buf),
            None => Ok(0),
        }
    }
}

impl Drop for TempFileReader {
    fn drop(&mut self) {
        self.file.take();
        let _ = fs::remove_file(&self.path);
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

pub fn collection_tmp_dir(config_dir: &Path) -> PathBuf {
    let dir = config_dir.join("tmp_collections");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn is_valid_upload_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn add_file_to_zip(
    zip: &mut ZipWriter<File>,
    zip_rel_path: &str,
    src_path: &Path,
    stored: bool,
) -> Result<(), String> {
    let opts = if stored {
        SimpleFileOptions::default().compression_method(CompressionMethod::Stored)
    } else {
        SimpleFileOptions::default().compression_method(CompressionMethod::Deflated)
    };
    zip.start_file(zip_rel_path, opts)
        .map_err(|e| format!("zip start_file {zip_rel_path} failed: {e}"))?;
    let mut f = File::open(src_path).map_err(|e| format!("open {} failed: {e}", src_path.display()))?;
    io::copy(&mut f, zip).map_err(|e| format!("zip write {zip_rel_path} failed: {e}"))?;
    Ok(())
}

fn find_first_with_ext(base_dirs: &[PathBuf], stem: &str, exts: &[&str]) -> Option<PathBuf> {
    for dir in base_dirs {
        for ext in exts {
            let p = dir.join(format!("{stem}.{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn find_all_with_ext(base_dirs: &[PathBuf], stem: &str, exts: &[&str]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for dir in base_dirs {
        for ext in exts {
            let p = dir.join(format!("{stem}.{ext}"));
            if p.is_file() {
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    if seen.insert(name.to_ascii_lowercase()) {
                        out.push(p);
                    }
                }
            }
        }
    }
    out
}

/// Export a single platform's ROMs and associated metadata into a temporary ZIP file.
/// `include_saves` defaults to `false` to prevent accidental cross-device save overwrites.
pub fn export_platform_collection(
    plat: &PlatformDef,
    games_dir: &Path,
    saves_dir: &Path,
    cheats_dir: &Path,
    tmp_dir: &Path,
    include_saves: bool,
) -> Result<(PathBuf, CollectionManifest), String> {
    fs::create_dir_all(tmp_dir).map_err(|e| format!("mkdir tmp failed: {e}"))?;
    let zip_path = tmp_dir.join(format!(
        "fluxui_export_{}_{}.zip",
        plat.id,
        now_nanos()
    ));

    let file = File::create(&zip_path).map_err(|e| format!("create export zip failed: {e}"))?;
    let mut zip = ZipWriter::new(file);

    let plat_dir = games_dir.join(&plat.rom_dir);
    let games = scan_platform(plat, games_dir);

    let cover_dirs = vec![plat_dir.join("Imgs"), plat_dir.join("imgs")];
    let info_dirs = vec![plat_dir.join("Info"), plat_dir.join("info")];
    let video_dirs = vec![plat_dir.join("Videos"), plat_dir.join("videos")];
    let guide_dirs = vec![plat_dir.join("Guides"), plat_dir.join("guides")];
    let cheat_dirs = vec![cheats_dir.join(&plat.id), plat_dir.join("Cheats"), plat_dir.join("cheats")];
    let save_dir = saves_dir.join(&plat.rom_dir);
    let save_dir_alt = saves_dir.join(&plat.id);

    let mut items = Vec::new();
    let mut added_entries: HashSet<String> = HashSet::new();

    for game in games {
        if !game.rom_path.is_file() {
            continue;
        }
        let Some(fname) = game.rom_path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let stem = game
            .rom_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(fname)
            .to_string();
        let rom_sha256 = sha256_file(&game.rom_path)?;
        let rom_size = fs::metadata(&game.rom_path).map(|m| m.len()).unwrap_or(0);
        let rom_rel = format!("roms/{fname}");

        if added_entries.insert(rom_rel.clone()) {
            // Store already-compressed archive extensions without re-deflating.
            let lower = fname.to_ascii_lowercase();
            let stored = lower.ends_with(".zip")
                || lower.ends_with(".7z")
                || lower.ends_with(".chd")
                || lower.ends_with(".cso")
                || lower.ends_with(".rvz");
            add_file_to_zip(&mut zip, &rom_rel, &game.rom_path, stored)?;
        }

        let cover_rel = if let Some(ref c) = game.cover_path {
            if c.is_file() {
                if let Some(cf) = c.file_name().and_then(|s| s.to_str()) {
                    let rel = format!("covers/{cf}");
                    if added_entries.insert(rel.clone()) {
                        add_file_to_zip(&mut zip, &rel, c, true)?;
                    }
                    Some(rel)
                } else {
                    None
                }
            } else {
                None
            }
        } else if let Some(c) = find_first_with_ext(&cover_dirs, &stem, &["png", "jpg", "jpeg", "PNG", "JPG", "JPEG"]) {
            if let Some(cf) = c.file_name().and_then(|s| s.to_str()) {
                let rel = format!("covers/{cf}");
                if added_entries.insert(rel.clone()) {
                    add_file_to_zip(&mut zip, &rel, &c, true)?;
                }
                Some(rel)
            } else {
                None
            }
        } else {
            None
        };

        let info_txt_rel = find_first_with_ext(&info_dirs, &stem, &["txt", "TXT"]).and_then(|p| {
            let f = p.file_name()?.to_str()?;
            let rel = format!("info/{f}");
            if added_entries.insert(rel.clone()) {
                add_file_to_zip(&mut zip, &rel, &p, false).ok()?;
            }
            Some(rel)
        });

        let video_rel = find_first_with_ext(&video_dirs, &stem, &["mp4", "MP4"]).and_then(|p| {
            let f = p.file_name()?.to_str()?;
            let rel = format!("videos/{f}");
            if added_entries.insert(rel.clone()) {
                add_file_to_zip(&mut zip, &rel, &p, true).ok()?;
            }
            Some(rel)
        });

        let mut guide_rels = Vec::new();
        for gp in find_all_with_ext(&guide_dirs, &stem, &["txt", "TXT", "epub", "EPUB"]) {
            if let Some(f) = gp.file_name().and_then(|s| s.to_str()) {
                let rel = format!("guides/{f}");
                if added_entries.insert(rel.clone()) {
                    add_file_to_zip(&mut zip, &rel, &gp, f.to_ascii_lowercase().ends_with(".epub"))?;
                }
                guide_rels.push(rel);
            }
        }

        let cheat_rel = find_first_with_ext(&cheat_dirs, &stem, &["cht", "CHT"]).and_then(|p| {
            let f = p.file_name()?.to_str()?;
            let rel = format!("cheats/{f}");
            if added_entries.insert(rel.clone()) {
                add_file_to_zip(&mut zip, &rel, &p, false).ok()?;
            }
            Some(rel)
        });

        let mut save_rels = Vec::new();
        if include_saves {
            for sp in find_all_with_ext(
                &[save_dir.clone(), save_dir_alt.clone()],
                &stem,
                &["srm", "sav", "state", "auto", "mcr"],
            ) {
                if let Some(f) = sp.file_name().and_then(|s| s.to_str()) {
                    let rel = format!("saves/{f}");
                    if added_entries.insert(rel.clone()) {
                        add_file_to_zip(&mut zip, &rel, &sp, false)?;
                    }
                    save_rels.push(rel);
                }
            }
        }

        items.push(CollectionItem {
            title: game.title,
            rom_rel,
            rom_sha256,
            rom_size,
            cover_rel,
            info_txt_rel,
            video_rel,
            guide_rels,
            cheat_rel,
            save_rels,
        });
    }

    let manifest = CollectionManifest {
        schema_version: 1,
        exported_at_unix: now_unix(),
        platform_id: plat.id.clone(),
        platform_name: plat.name.clone(),
        rom_dir: plat.rom_dir.clone(),
        include_saves,
        items,
    };

    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| format!("serialize manifest failed: {e}"))?;
    zip.start_file(
        COLLECTION_MANIFEST_NAME,
        SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
    )
    .map_err(|e| format!("zip start manifest failed: {e}"))?;
    zip.write_all(&manifest_bytes)
        .map_err(|e| format!("zip write manifest failed: {e}"))?;
    zip.finish()
        .map_err(|e| format!("zip finish failed: {e}"))?;

    Ok((zip_path, manifest))
}

pub fn init_chunked_upload(
    tmp_dir: &Path,
    filename: &str,
    total_size: u64,
    requested_chunk_size: Option<usize>,
) -> Result<(String, usize), String> {
    if total_size == 0 || total_size > MAX_COLLECTION_UNCOMPRESSED_BYTES {
        return Err("invalid total_size (must be > 0 and <= 4 GiB)".into());
    }
    let chunk_size = requested_chunk_size
        .unwrap_or(MAX_CHUNK_BYTES)
        .clamp(64 * 1024, MAX_CHUNK_BYTES);
    let upload_id = format!("col_{}", now_nanos());
    fs::create_dir_all(tmp_dir).map_err(|e| format!("mkdir tmp failed: {e}"))?;
    let meta = UploadMeta {
        upload_id: upload_id.clone(),
        filename: filename.to_string(),
        total_size,
        chunk_size,
        created_at_unix: now_unix(),
    };
    let meta_path = tmp_dir.join(format!("fluxui_col_upload_{upload_id}.json"));
    let part_path = tmp_dir.join(format!("fluxui_col_upload_{upload_id}.part"));
    fs::write(&meta_path, serde_json::to_vec(&meta).unwrap_or_default())
        .map_err(|e| format!("write upload meta failed: {e}"))?;
    File::create(&part_path).map_err(|e| format!("create part file failed: {e}"))?;
    Ok((upload_id, chunk_size))
}

pub fn write_upload_chunk(
    tmp_dir: &Path,
    upload_id: &str,
    index: u64,
    data: &[u8],
) -> Result<u64, String> {
    if !is_valid_upload_id(upload_id) {
        return Err("invalid upload_id".into());
    }
    if data.len() > MAX_CHUNK_BYTES {
        return Err("chunk exceeds 8 MiB limit".into());
    }
    let meta_path = tmp_dir.join(format!("fluxui_col_upload_{upload_id}.json"));
    let part_path = tmp_dir.join(format!("fluxui_col_upload_{upload_id}.part"));
    let meta_bytes =
        fs::read(&meta_path).map_err(|_| "upload session not found".to_string())?;
    let meta: UploadMeta =
        serde_json::from_slice(&meta_bytes).map_err(|_| "corrupt upload meta".to_string())?;
    let offset = index
        .checked_mul(meta.chunk_size as u64)
        .ok_or("chunk offset overflow")?;
    if offset.saturating_add(data.len() as u64) > MAX_COLLECTION_UNCOMPRESSED_BYTES {
        return Err("upload exceeds maximum size limit".into());
    }

    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .open(&part_path)
        .map_err(|e| format!("open part file failed: {e}"))?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("seek part file failed: {e}"))?;
    file.write_all(data)
        .map_err(|e| format!("write chunk failed: {e}"))?;
    file.flush().map_err(|e| format!("flush chunk failed: {e}"))?;
    Ok(offset + data.len() as u64)
}

pub fn cancel_chunked_upload(tmp_dir: &Path, upload_id: &str) -> Result<(), String> {
    if !is_valid_upload_id(upload_id) {
        return Err("invalid upload_id".into());
    }
    let meta_path = tmp_dir.join(format!("fluxui_col_upload_{upload_id}.json"));
    let part_path = tmp_dir.join(format!("fluxui_col_upload_{upload_id}.part"));
    let _ = fs::remove_file(&meta_path);
    let _ = fs::remove_file(&part_path);
    Ok(())
}

pub fn commit_chunked_upload(
    tmp_dir: &Path,
    upload_id: &str,
    plat: &PlatformDef,
    games_dir: &Path,
    saves_dir: &Path,
    cheats_dir: &Path,
) -> Result<ImportSummary, String> {
    if !is_valid_upload_id(upload_id) {
        return Err("invalid upload_id".into());
    }
    let meta_path = tmp_dir.join(format!("fluxui_col_upload_{upload_id}.json"));
    let part_path = tmp_dir.join(format!("fluxui_col_upload_{upload_id}.part"));
    if !part_path.is_file() {
        return Err("upload part file not found".into());
    }
    let res = import_collection_zip(&part_path, plat, games_dir, saves_dir, cheats_dir);
    let _ = fs::remove_file(&meta_path);
    let _ = fs::remove_file(&part_path);
    res
}

fn is_allowed_collection_rel(parts: &[String]) -> bool {
    if parts.is_empty() {
        return false;
    }
    if parts.len() == 1 && parts[0] == COLLECTION_MANIFEST_NAME {
        return true;
    }
    if parts.len() < 2 {
        return false;
    }
    matches!(
        parts[0].as_str(),
        "roms" | "covers" | "info" | "videos" | "guides" | "cheats" | "saves"
    )
}

fn copy_zip_entry_if_missing(
    archive: &mut ZipArchive<File>,
    idx: usize,
    dst: &Path,
    total_written: &mut u64,
) -> Result<bool, String> {
    if dst.exists() {
        return Ok(false);
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    }
    let tmp = dst.with_extension("fluxtmp");
    let entry = archive
        .by_index(idx)
        .map_err(|e| format!("open zip entry failed: {e}"))?;
    let remaining = MAX_COLLECTION_UNCOMPRESSED_BYTES.saturating_sub(*total_written);
    let mut limited = entry.take(remaining.saturating_add(1));
    let mut out = File::create(&tmp).map_err(|e| format!("create tmp failed: {e}"))?;
    let copied = match io::copy(&mut limited, &mut out) {
        Ok(n) => n,
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(format!("extract failed: {e}"));
        }
    };
    *total_written = total_written.saturating_add(copied);
    if *total_written > MAX_COLLECTION_UNCOMPRESSED_BYTES {
        let _ = fs::remove_file(&tmp);
        return Err("Zip Bomb blocked: decompressed bytes exceed limit".into());
    }
    drop(out);
    if let Err(e) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("commit extracted file failed: {e}"));
    }
    Ok(true)
}

fn read_zip_entry_sha256(archive: &mut ZipArchive<File>, idx: usize) -> Result<String, String> {
    let mut entry = archive
        .by_index(idx)
        .map_err(|e| format!("open zip entry failed: {e}"))?;
    let mut hasher = flux_cloud::crypto::Sha256::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = entry
            .read(&mut buf)
            .map_err(|e| format!("read zip entry failed: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

/// Import a collection ZIP into `plat` with Zip Slip validation and ROM SHA-256 deduplication.
pub fn import_collection_zip(
    zip_path: &Path,
    plat: &PlatformDef,
    games_dir: &Path,
    saves_dir: &Path,
    cheats_dir: &Path,
) -> Result<ImportSummary, String> {
    let file = File::open(zip_path).map_err(|e| format!("open collection zip failed: {e}"))?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("invalid collection zip: {e}"))?;

    if archive.len() > MAX_COLLECTION_ENTRIES.max(MAX_ZIP_ENTRY_COUNT) {
        return Err("Zip Bomb blocked: too many entries".into());
    }

    let mut entry_map: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_declared: u64 = 0;

    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("read zip entry {i} failed: {e}"))?;
        if entry.is_symlink() {
            return Err(format!("Zip Slip blocked (symlink): {}", entry.name()));
        }
        if let Some(mode) = entry.unix_mode() {
            if (mode & 0o17_0000) == 0o12_0000 {
                return Err(format!("Zip Slip blocked (unix symlink): {}", entry.name()));
            }
        }
        let parts = validate_zip_entry_path(entry.name())?;
        if entry.is_dir() || parts.is_empty() {
            continue;
        }
        if !is_allowed_collection_rel(&parts) {
            return Err(format!("disallowed collection path: {}", entry.name()));
        }
        total_declared = total_declared.saturating_add(entry.size());
        if total_declared > MAX_COLLECTION_UNCOMPRESSED_BYTES {
            return Err("Zip Bomb blocked: uncompressed size exceeds limit".into());
        }
        let norm = parts.join("/");
        entry_map.insert(norm, i);
    }

    let manifest_idx = *entry_map
        .get(COLLECTION_MANIFEST_NAME)
        .ok_or("missing fluxui-collection.json in archive")?;
    let manifest: CollectionManifest = {
        let mf = archive
            .by_index(manifest_idx)
            .map_err(|e| format!("read manifest failed: {e}"))?;
        let mut raw = Vec::new();
        mf.take(2 * 1024 * 1024 + 1)
            .read_to_end(&mut raw)
            .map_err(|e| format!("read manifest bytes failed: {e}"))?;
        if raw.len() > 2 * 1024 * 1024 {
            return Err("fluxui-collection.json exceeds 2 MiB limit".into());
        }
        serde_json::from_slice(&raw).map_err(|e| format!("invalid manifest json: {e}"))?
    };

    let plat_dir = games_dir.join(&plat.rom_dir);
    fs::create_dir_all(&plat_dir).map_err(|e| format!("create platform dir failed: {e}"))?;

    // Index existing ROMs by SHA-256 (streaming hash).
    let mut existing_hashes: HashMap<String, PathBuf> = HashMap::new();
    for g in scan_platform(plat, games_dir) {
        if g.rom_path.is_file() {
            if let Ok(h) = sha256_file(&g.rom_path) {
                existing_hashes.insert(h, g.rom_path);
            }
        }
    }

    let mut imported = 0usize;
    let mut skipped_duplicates = 0usize;
    let mut assets_added = 0usize;
    let mut total_written = 0u64;
    let mut errors = Vec::new();

    for item in &manifest.items {
        let rom_idx = match entry_map.get(&item.rom_rel) {
            Some(i) => *i,
            None => {
                errors.push(format!("missing rom in zip: {}", item.rom_rel));
                continue;
            }
        };
        let actual_sha = match read_zip_entry_sha256(&mut archive, rom_idx) {
            Ok(h) => h,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        let is_dup = existing_hashes.contains_key(&actual_sha);

        if is_dup {
            skipped_duplicates += 1;
        } else {
            let rom_fname = Path::new(&item.rom_rel)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("rom.bin");
            let mut target_rom = plat_dir.join(rom_fname);
            if target_rom.exists() {
                // Same filename, different SHA-256 -> append short hash suffix to avoid overwrite.
                let stem = Path::new(rom_fname)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("rom");
                let ext = Path::new(rom_fname)
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                let short = &actual_sha[..8.min(actual_sha.len())];
                let renamed = if ext.is_empty() {
                    format!("{stem}_{short}")
                } else {
                    format!("{stem}_{short}.{ext}")
                };
                target_rom = plat_dir.join(renamed);
            }
            match copy_zip_entry_if_missing(&mut archive, rom_idx, &target_rom, &mut total_written) {
                Ok(true) => {
                    imported += 1;
                    existing_hashes.insert(actual_sha.clone(), target_rom);
                }
                Ok(false) => {
                    skipped_duplicates += 1;
                }
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            }
        }

        // Fill missing assets without overwriting existing user files.
        let asset_pairs: Vec<(Option<&String>, PathBuf)> = vec![
            (item.cover_rel.as_ref(), plat_dir.join("Imgs")),
            (item.info_txt_rel.as_ref(), plat_dir.join("Info")),
            (item.video_rel.as_ref(), plat_dir.join("Videos")),
            (item.cheat_rel.as_ref(), cheats_dir.join(&plat.id)),
        ];
        for (rel_opt, dst_dir) in asset_pairs {
            if let Some(rel) = rel_opt {
                if let Some(&idx) = entry_map.get(rel) {
                    if let Some(fname) = Path::new(rel).file_name() {
                        match copy_zip_entry_if_missing(&mut archive, idx, &dst_dir.join(fname), &mut total_written) {
                            Ok(true) => assets_added += 1,
                            Ok(false) => {}
                            Err(e) => errors.push(e),
                        }
                    }
                }
            }
        }
        for rel in &item.guide_rels {
            if let Some(&idx) = entry_map.get(rel) {
                if let Some(fname) = Path::new(rel).file_name() {
                    match copy_zip_entry_if_missing(
                        &mut archive,
                        idx,
                        &plat_dir.join("Guides").join(fname),
                        &mut total_written,
                    ) {
                        Ok(true) => assets_added += 1,
                        Ok(false) => {}
                        Err(e) => errors.push(e),
                    }
                }
            }
        }
        if manifest.include_saves {
            for rel in &item.save_rels {
                if let Some(&idx) = entry_map.get(rel) {
                    if let Some(fname) = Path::new(rel).file_name() {
                        match copy_zip_entry_if_missing(
                            &mut archive,
                            idx,
                            &saves_dir.join(&plat.rom_dir).join(fname),
                            &mut total_written,
                        ) {
                            Ok(true) => assets_added += 1,
                            Ok(false) => {}
                            Err(e) => errors.push(e),
                        }
                    }
                }
            }
        }
    }

    Ok(ImportSummary {
        ok: true,
        platform_id: plat.id.clone(),
        imported,
        skipped_duplicates,
        assets_added,
        errors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flux_col_{tag}_{}", now_nanos()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn gba_plat() -> PlatformDef {
        PlatformDef {
            id: "gba".into(),
            name: "Game Boy Advance".into(),
            category: flux_core::PlatformCategory::Handheld,
            media_type: flux_core::MediaType::Cart,
            theme_color: "#3b82f6".into(),
            led_color: "blue".into(),
            rom_dir: "GBA".into(),
            extensions: vec!["gba".into()],
            runner: flux_core::RunnerKind::Retroarch,
            core: "mgba_libretro.so".into(),
            args: vec![],
            env: BTreeMap::new(),
            wayland: false,
            save_rule: None,
            perf_profile: None,
        }
    }

    #[test]
    fn export_excludes_saves_by_default_and_chunk_import_dedups() {
        let root = temp_dir("exp_imp");
        let games = root.join("Games");
        let saves = root.join("Saves");
        let cheats = root.join("Cheats");
        let tmp = root.join("tmp");
        let plat = gba_plat();

        fs::create_dir_all(games.join("GBA/Imgs")).unwrap();
        fs::create_dir_all(games.join("GBA/Info")).unwrap();
        fs::create_dir_all(saves.join("GBA")).unwrap();
        fs::create_dir_all(cheats.join("gba")).unwrap();

        fs::write(games.join("GBA/Test.gba"), b"GBA_ROM_DATA_12345").unwrap();
        fs::write(games.join("GBA/Imgs/Test.png"), b"\x89PNG\r\n\x1a\nfake").unwrap();
        fs::write(games.join("GBA/Info/Test.txt"), "desc").unwrap();
        fs::write(cheats.join("gba/Test.cht"), "cheats = 0\n").unwrap();
        fs::write(saves.join("GBA/Test.srm"), b"USER_SAVE").unwrap();

        let (zip_path, manifest) =
            export_platform_collection(&plat, &games, &saves, &cheats, &tmp, false).unwrap();
        assert!(!manifest.include_saves);
        assert_eq!(manifest.items.len(), 1);
        assert!(manifest.items[0].save_rels.is_empty());
        assert!(manifest.items[0].cover_rel.is_some());
        assert!(manifest.items[0].info_txt_rel.is_some());
        assert!(manifest.items[0].cheat_rel.is_some());

        // Upload via chunked API
        let raw_zip = fs::read(&zip_path).unwrap();
        let (upload_id, _) = init_chunked_upload(&tmp, "gba.zip", raw_zip.len() as u64, Some(64 * 1024)).unwrap();
        write_upload_chunk(&tmp, &upload_id, 0, &raw_zip).unwrap();

        // Remove cover to verify dedup skips ROM but restores missing asset
        fs::remove_file(games.join("GBA/Imgs/Test.png")).unwrap();

        let summary = commit_chunked_upload(&tmp, &upload_id, &plat, &games, &saves, &cheats).unwrap();
        assert!(summary.ok);
        assert_eq!(summary.imported, 0);
        assert_eq!(summary.skipped_duplicates, 1);
        assert_eq!(summary.assets_added, 1);
        assert!(games.join("GBA/Imgs/Test.png").is_file());

        // Import into fresh dir
        let games2 = root.join("Games2");
        let saves2 = root.join("Saves2");
        let cheats2 = root.join("Cheats2");
        let summary2 = import_collection_zip(&zip_path, &plat, &games2, &saves2, &cheats2).unwrap();
        assert_eq!(summary2.imported, 1);
        assert_eq!(summary2.skipped_duplicates, 0);
        assert!(!saves2.join("GBA/Test.srm").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn import_blocks_zip_slip() {
        let root = temp_dir("zip_slip");
        let zip_path = root.join("bad.zip");
        let file = File::create(&zip_path).unwrap();
        let mut zip = ZipWriter::new(file);
        zip.start_file("../evil.gba", SimpleFileOptions::default()).unwrap();
        zip.write_all(b"evil").unwrap();
        zip.finish().unwrap();

        let res = import_collection_zip(
            &zip_path,
            &gba_plat(),
            &root.join("Games"),
            &root.join("Saves"),
            &root.join("Cheats"),
        );
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("Zip Slip"));
        let _ = fs::remove_dir_all(&root);
    }
}
