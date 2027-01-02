//! On-demand `.fxp` Save Sync Extensions (`FxpKind::Sync`).
//!
//! Pure-Rust protocol drivers installed on demand via `.fxp` packs (`Mods/<pack_id>/`):
//! - `savedeck_webdav`: SaveDeck WebDAV battery-save ZIP mirror bridge (diagnose / two-way / pull / push)
//! - `gbastation_http`: GBAStation LAN HTTP battery-save sync (diagnose / two-way / pull / push + SHA-256 verify)

use crate::fxp::{FxpKind, InstalledFxpRecord, InstalledFxpStore};
use crate::{
    WebServerContext, build_fxp_roots, err_response, json_response, read_body_limited, url_decode,
};
use flux_cloud::crypto::Sha256;
use flux_cloud::webdav::WebDavClient;
use flux_cloud::{CloudSyncConfig, backup_before_overwrite};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
#[cfg(test)]
use std::io::Cursor;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tiny_http::{Method, Request};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

const MAX_CONFIG_BODY_BYTES: usize = 256 * 1024;
const MAX_REMOTE_SAVE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SaveDeckConfig {
    pub profile_id: String,
    pub webdav_url: String,
    pub remote_root: String,
    pub username: String,
    pub password: String,
    pub timeout_secs: u64,
    pub mode: String,
    pub on_conflict: String,
    pub backup: bool,
    pub match_by_name: bool,
    pub platform_map: BTreeMap<String, String>,
    pub aliases: BTreeMap<String, String>,
}

impl Default for SaveDeckConfig {
    fn default() -> Self {
        let mut platform_map = BTreeMap::new();
        platform_map.insert("GBA hack".to_string(), "GBA".to_string());
        Self {
            profile_id: String::new(),
            webdav_url: String::new(),
            remote_root: "SaveDeck".to_string(),
            username: String::new(),
            password: String::new(),
            timeout_secs: 10,
            mode: "diagnose".to_string(),
            on_conflict: "newest".to_string(),
            backup: true,
            match_by_name: true,
            platform_map,
            aliases: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GbaStationConfig {
    pub base_url: String,
    pub mode: String,
    pub first_sync: String,
    pub on_conflict: String,
    pub backup: bool,
    pub verify: bool,
    pub timeout_secs: u64,
    pub platforms: Vec<String>,
    pub games: BTreeMap<String, String>,
}

impl Default for GbaStationConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            mode: "two-way".to_string(),
            first_sync: "remote".to_string(),
            on_conflict: "skip".to_string(),
            backup: true,
            verify: true,
            timeout_secs: 10,
            platforms: vec!["GBA".into(), "GB".into(), "GBC".into()],
            games: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncExtItemLog {
    pub platform: String,
    pub game: String,
    pub action: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncExtRunReport {
    pub ok: bool,
    pub pack_id: String,
    pub driver: String,
    pub mode: String,
    pub dry_run: bool,
    pub matched: usize,
    pub uploaded: usize,
    pub downloaded: usize,
    pub skipped: usize,
    pub backups: usize,
    pub conflicts: usize,
    pub errors: Vec<String>,
    pub items: Vec<SyncExtItemLog>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SyncBaselineStore {
    #[serde(default)]
    entries: BTreeMap<String, String>,
}

impl SyncBaselineStore {
    fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create state dir failed: {e}"))?;
        }
        let encoded =
            serde_json::to_string_pretty(self).map_err(|e| format!("serialize state failed: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, encoded).map_err(|e| format!("write state tmp failed: {e}"))?;
        fs::rename(&tmp, path).map_err(|e| format!("commit state failed: {e}"))
    }
}

fn pack_dir_of(ctx: &WebServerContext, pack_id: &str) -> PathBuf {
    let roots = build_fxp_roots(ctx);
    roots.mods_dir.join(pack_id)
}

fn config_path_of(ctx: &WebServerContext, rec: &InstalledFxpRecord) -> PathBuf {
    let roots = build_fxp_roots(ctx);
    if let Some(sp) = &rec.sync_provider {
        let rel = sp.default_config_path.trim().trim_start_matches('/');
        if let Some(rest) = rel.strip_prefix("Mods/") {
            if rest.starts_with(&format!("{}/", rec.id)) && !rest.contains("..") {
                return roots.mods_dir.join(rest);
            }
        }
    }
    roots.mods_dir.join(&rec.id).join("config.json")
}

fn find_installed_sync_pack(ctx: &WebServerContext, pack_id: &str) -> Option<InstalledFxpRecord> {
    let roots = build_fxp_roots(ctx);
    let store = InstalledFxpStore::load(&roots.installed_json_path);
    store
        .packages
        .into_iter()
        .find(|p| p.kind == FxpKind::Sync && p.id == pack_id)
}

fn driver_of(rec: &InstalledFxpRecord) -> String {
    if let Some(sp) = &rec.sync_provider {
        if !sp.driver.trim().is_empty() {
            return sp.driver.trim().to_string();
        }
    }
    if rec.id.contains("savedeck") {
        "savedeck_webdav".to_string()
    } else if rec.id.contains("gbastation") {
        "gbastation_http".to_string()
    } else {
        "unknown".to_string()
    }
}

fn load_config_json(path: &Path, driver: &str) -> Value {
    if let Ok(raw) = fs::read_to_string(path) {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            return v;
        }
    }
    match driver {
        "savedeck_webdav" => serde_json::to_value(SaveDeckConfig::default()).unwrap_or_else(|_| json!({})),
        "gbastation_http" => serde_json::to_value(GbaStationConfig::default()).unwrap_or_else(|_| json!({})),
        _ => json!({}),
    }
}

fn sanitize_config_for_ui(mut val: Value) -> Value {
    if let Some(obj) = val.as_object_mut() {
        let has_pw = obj
            .get("password")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty());
        if obj.contains_key("password") {
            obj.insert("password".into(), Value::String(String::new()));
            obj.insert("has_password".into(), Value::Bool(has_pw));
        }
    }
    val
}

fn save_config_json(path: &Path, incoming: &Value) -> Result<Value, String> {
    let mut merged = fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .unwrap_or_else(|| json!({}));

    if let (Some(dst), Some(src)) = (merged.as_object_mut(), incoming.as_object()) {
        for (k, v) in src {
            if k == "has_password" {
                continue;
            }
            if k == "password" && v.as_str().is_some_and(|s| s.is_empty()) {
                // Keep existing password when empty string is sent from UI
                continue;
            }
            dst.insert(k.clone(), v.clone());
        }
    } else {
        merged = incoming.clone();
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create config dir failed: {e}"))?;
    }
    let text = serde_json::to_string_pretty(&merged)
        .map_err(|e| format!("serialize config failed: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|e| format!("write config tmp failed: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| format!("commit config failed: {e}"))?;
    Ok(merged)
}

fn normalize_key(s: &str) -> String {
    s.trim()
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn find_platform_save_dir(saves_root: &Path, platform: &str) -> PathBuf {
    let exact = saves_root.join(platform);
    if exact.is_dir() {
        return exact;
    }
    let lower = saves_root.join(platform.to_ascii_lowercase());
    if lower.is_dir() {
        return lower;
    }
    let upper = saves_root.join(platform.to_ascii_uppercase());
    if upper.is_dir() {
        return upper;
    }
    if let Ok(entries) = fs::read_dir(saves_root) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Some(n) = p.file_name().and_then(|s| s.to_str()) {
                    if n.eq_ignore_ascii_case(platform) {
                        return p;
                    }
                }
            }
        }
    }
    lower
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct LocalBatterySave {
    platform: String,
    stem: String,
    path: PathBuf,
    mtime_unix: u64,
}

fn scan_local_battery_saves(saves_root: &Path, platform: &str) -> BTreeMap<String, LocalBatterySave> {
    let dir = find_platform_save_dir(saves_root, platform);
    let mut by_stem: BTreeMap<String, LocalBatterySave> = BTreeMap::new();
    let Ok(entries) = fs::read_dir(&dir) else {
        return by_stem;
    };
    let mut candidates: Vec<(String, PathBuf, String, u64, u64)> = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(ext) = p.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()) else {
            continue;
        };
        if ext != "sav" && ext != "srm" {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let meta = fs::metadata(&p).ok();
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let mtime = meta
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        candidates.push((stem.to_string(), p, ext, size, mtime));
    }
    // Prefer non-empty `.sav` over `.srm` (matches SaveDeck / GBAStation convention).
    candidates.sort_by(|a, b| {
        let a_prio = (a.3 > 0, a.2 == "sav");
        let b_prio = (b.3 > 0, b.2 == "sav");
        b_prio.cmp(&a_prio)
    });
    for (stem, path, _, _, mtime_unix) in candidates {
        by_stem.entry(stem.clone()).or_insert(LocalBatterySave {
            platform: platform.to_string(),
            stem,
            path,
            mtime_unix,
        });
    }
    by_stem
}

fn write_file_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create dir failed: {e}"))?;
    }
    let mut tmp_os = dest.as_os_str().to_os_string();
    tmp_os.push(".synctmp");
    let tmp = PathBuf::from(tmp_os);
    fs::write(&tmp, bytes).map_err(|e| format!("write tmp save failed: {e}"))?;
    fs::rename(&tmp, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("commit save failed: {e}")
    })
}

// ============================================================================
// Driver 1: SaveDeck WebDAV Battery Bridge (`savedeck_webdav`)
// ============================================================================

#[derive(Debug, Deserialize)]
struct SaveDeckGameMeta {
    #[serde(default)]
    platform: String,
    #[serde(default)]
    name: String,
    #[serde(default, rename = "romStem")]
    rom_stem: String,
    #[serde(default, rename = "saveFileCount")]
    save_file_count: usize,
}

fn resolve_savedeck_webdav(
    ctx: &WebServerContext,
    cfg: &SaveDeckConfig,
) -> Result<(WebDavClient, String), String> {
    let remote_root = cfg.remote_root.trim().trim_matches('/').to_string();
    if !cfg.profile_id.trim().is_empty() {
        let cloud = CloudSyncConfig::load(&ctx.cloud_config_path);
        if let Some(prof) = cloud.profiles.iter().find(|p| p.id == cfg.profile_id.trim()) {
            if prof.provider != "webdav" {
                return Err(format!("所选云配置 '{}' 不是 WebDAV 类型", prof.name));
            }
            if prof.endpoint.trim().is_empty() {
                return Err(format!("所选云配置 '{}' 的 WebDAV 地址为空", prof.name));
            }
            let rr = if remote_root.is_empty() {
                prof.remote_root.trim().trim_matches('/').to_string()
            } else {
                remote_root
            };
            return Ok((
                WebDavClient::new(
                    &prof.endpoint,
                    &prof.username,
                    &prof.password,
                    cfg.timeout_secs.max(prof.timeout_secs).clamp(2, 30),
                ),
                rr,
            ));
        }
    }
    if cfg.webdav_url.trim().is_empty() {
        return Err("请先选择已有 WebDAV 配置档或填写 SaveDeck WebDAV 地址".into());
    }
    Ok((
        WebDavClient::new(
            cfg.webdav_url.trim(),
            cfg.username.trim(),
            &cfg.password,
            cfg.timeout_secs.clamp(2, 30),
        ),
        remote_root,
    ))
}

fn inspect_savedeck_zip(zip_path: &Path) -> Result<(SaveDeckGameMeta, String, Vec<u8>), String> {
    let f = File::open(zip_path).map_err(|e| format!("open zip failed: {e}"))?;
    let mut archive = ZipArchive::new(f).map_err(|e| format!("invalid zip: {e}"))?;

    let meta: SaveDeckGameMeta = {
        let entry = archive
            .by_name("_savedeck/game.json")
            .map_err(|_| "缺少 _savedeck/game.json".to_string())?;
        let mut raw = Vec::new();
        entry
            .take(512 * 1024)
            .read_to_end(&mut raw)
            .map_err(|e| format!("read game.json failed: {e}"))?;
        serde_json::from_slice(&raw).map_err(|e| format!("parse game.json failed: {e}"))?
    };

    if meta.save_file_count > 1 {
        return Err(format!(
            "包含 {} 个存档文件（仅支持单电池存档，已安全跳过）",
            meta.save_file_count
        ));
    }

    let mut save_entries: Vec<String> = Vec::new();
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index(i) {
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().to_string();
            if name.starts_with("_savedeck/") {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".sav") || lower.ends_with(".srm") {
                save_entries.push(name);
            }
        }
    }
    if save_entries.is_empty() {
        return Err("压缩包内未找到 .sav / .srm 电池存档".into());
    }
    if save_entries.len() > 1 {
        return Err(format!(
            "压缩包内有 {} 个电池存档文件（已安全跳过）",
            save_entries.len()
        ));
    }

    let save_entry_name = save_entries.remove(0);
    let mut save_bytes = Vec::new();
    {
        let entry = archive
            .by_name(&save_entry_name)
            .map_err(|e| format!("open save entry failed: {e}"))?;
        entry
            .take(MAX_REMOTE_SAVE_BYTES + 1)
            .read_to_end(&mut save_bytes)
            .map_err(|e| format!("read save entry failed: {e}"))?;
        if save_bytes.len() as u64 > MAX_REMOTE_SAVE_BYTES {
            return Err("远端电池存档超过 16 MiB 上限".into());
        }
    }
    Ok((meta, save_entry_name, save_bytes))
}

fn rebuild_savedeck_zip(
    orig_zip_path: &Path,
    replace_entry: &str,
    new_save_bytes: &[u8],
    out_zip_path: &Path,
) -> Result<(), String> {
    let f = File::open(orig_zip_path).map_err(|e| format!("open orig zip failed: {e}"))?;
    let mut archive = ZipArchive::new(f).map_err(|e| format!("read orig zip failed: {e}"))?;
    let out = File::create(out_zip_path).map_err(|e| format!("create rebuilt zip failed: {e}"))?;
    let mut writer = ZipWriter::new(out);

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("zip entry {i} failed: {e}"))?;
        let name = entry.name().to_string();
        if entry.is_dir() {
            writer
                .add_directory(&name, SimpleFileOptions::default())
                .map_err(|e| format!("add dir failed: {e}"))?;
            continue;
        }
        writer
            .start_file(&name, SimpleFileOptions::default())
            .map_err(|e| format!("start file failed: {e}"))?;
        if name == replace_entry {
            writer
                .write_all(new_save_bytes)
                .map_err(|e| format!("write replaced save failed: {e}"))?;
        } else {
            let mut buf = Vec::new();
            entry
                .read_to_end(&mut buf)
                .map_err(|e| format!("copy entry failed: {e}"))?;
            writer
                .write_all(&buf)
                .map_err(|e| format!("write entry failed: {e}"))?;
        }
    }
    writer
        .finish()
        .map_err(|e| format!("finish rebuilt zip failed: {e}"))?;
    Ok(())
}

fn test_savedeck(ctx: &WebServerContext, cfg: &SaveDeckConfig) -> Result<Value, String> {
    let (client, remote_root) = resolve_savedeck_webdav(ctx, cfg)?;
    let entries = client.propfind_dir(&remote_root)?;
    let zip_count = entries
        .iter()
        .filter(|e| !e.is_dir && e.name.to_ascii_lowercase().ends_with(".zip"))
        .count();
    Ok(json!({
        "ok": true,
        "driver": "savedeck_webdav",
        "remote_root": remote_root,
        "total_entries": entries.len(),
        "zip_archives": zip_count,
        "message": format!("WebDAV 连接成功，在 {} 发现 {} 个 SaveDeck 存档包", if remote_root.is_empty() { "/" } else { &remote_root }, zip_count),
    }))
}

fn run_savedeck(
    ctx: &WebServerContext,
    pack_id: &str,
    cfg: &SaveDeckConfig,
    mode_override: Option<&str>,
) -> Result<SyncExtRunReport, String> {
    let mode = mode_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(cfg.mode.trim())
        .to_ascii_lowercase();
    let dry_run = mode == "diagnose" || mode.is_empty();
    let (client, remote_root) = resolve_savedeck_webdav(ctx, cfg)?;
    let entries = client.propfind_dir(&remote_root)?;

    let mut report = SyncExtRunReport {
        ok: true,
        pack_id: pack_id.to_string(),
        driver: "savedeck_webdav".to_string(),
        mode: if dry_run { "diagnose".into() } else { mode.clone() },
        dry_run,
        ..SyncExtRunReport::default()
    };

    let tmp_dir = std::env::temp_dir().join(format!(
        "flux_savedeck_{}_{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::create_dir_all(&tmp_dir);

    let mut local_cache: BTreeMap<String, BTreeMap<String, LocalBatterySave>> = BTreeMap::new();

    for entry in entries
        .into_iter()
        .filter(|e| !e.is_dir && e.name.to_ascii_lowercase().ends_with(".zip"))
    {
        let remote_rel = if remote_root.is_empty() {
            entry.name.clone()
        } else {
            format!("{remote_root}/{}", entry.name)
        };
        let local_zip = tmp_dir.join(&entry.name);
        if let Err(e) = client.get_file_atomic(&remote_rel, &local_zip) {
            report.errors.push(format!("{}: 下载失败 ({e})", entry.name));
            continue;
        }
        let (meta, save_entry_name, remote_bytes) = match inspect_savedeck_zip(&local_zip) {
            Ok(v) => v,
            Err(reason) => {
                report.skipped += 1;
                report.items.push(SyncExtItemLog {
                    platform: "-".into(),
                    game: entry.name.clone(),
                    action: "skip".into(),
                    detail: reason,
                });
                continue;
            }
        };

        let raw_plat = meta.platform.trim();
        let mapped_plat = cfg
            .platform_map
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(raw_plat))
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| raw_plat.to_string());
        if mapped_plat.is_empty() {
            report.skipped += 1;
            continue;
        }

        let local_saves = local_cache
            .entry(mapped_plat.to_ascii_uppercase())
            .or_insert_with(|| scan_local_battery_saves(&ctx.saves_dir, &mapped_plat));

        // Matching priority: aliases -> romStem -> name (if match_by_name)
        let target_stem_norm = normalize_key(&meta.rom_stem);
        let target_name_norm = normalize_key(&meta.name);
        let mut matched_local: Option<LocalBatterySave> = None;

        for (alias_k, alias_v) in &cfg.aliases {
            let av_norm = normalize_key(alias_v);
            let matches_remote = (!target_stem_norm.is_empty() && av_norm == target_stem_norm)
                || (!target_name_norm.is_empty() && av_norm == target_name_norm);
            if !matches_remote {
                continue;
            }
            let (alias_plat, alias_stem) = match alias_k.split_once('/') {
                Some((p, s)) => (Some(p.trim()), s.trim()),
                None => (None, alias_k.trim()),
            };
            if alias_plat.is_some_and(|p| !p.eq_ignore_ascii_case(&mapped_plat)) {
                continue;
            }
            if let Some(found) = local_saves
                .values()
                .find(|ls| normalize_key(&ls.stem) == normalize_key(alias_stem))
            {
                matched_local = Some(found.clone());
                break;
            }
        }
        if matched_local.is_none() && !target_stem_norm.is_empty() {
            matched_local = local_saves
                .values()
                .find(|ls| normalize_key(&ls.stem) == target_stem_norm)
                .cloned();
        }
        if matched_local.is_none() && cfg.match_by_name && !target_name_norm.is_empty() {
            matched_local = local_saves
                .values()
                .find(|ls| normalize_key(&ls.stem) == target_name_norm)
                .cloned();
        }

        let display_game = if !meta.name.is_empty() {
            meta.name.clone()
        } else if !meta.rom_stem.is_empty() {
            meta.rom_stem.clone()
        } else {
            entry.name.clone()
        };

        let remote_sha = Sha256::digest_hex(&remote_bytes);

        let Some(local_save) = matched_local else {
            // If pull mode and we have a clean rom_stem, we can still pull into local saves dir
            if mode == "pull" && !meta.rom_stem.trim().is_empty() {
                let save_ext = Path::new(&save_entry_name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("sav");
                let dest = find_platform_save_dir(&ctx.saves_dir, &mapped_plat)
                    .join(format!("{}.{}", meta.rom_stem.trim(), save_ext));
                match write_file_atomic(&dest, &remote_bytes) {
                    Ok(()) => {
                        report.matched += 1;
                        report.downloaded += 1;
                        report.items.push(SyncExtItemLog {
                            platform: mapped_plat,
                            game: display_game,
                            action: "pull".into(),
                            detail: format!("已拉取新建本地存档 ({} B)", remote_bytes.len()),
                        });
                    }
                    Err(e) => report.errors.push(format!("{display_game}: 写入失败 ({e})")),
                }
            } else {
                report.skipped += 1;
                report.items.push(SyncExtItemLog {
                    platform: mapped_plat,
                    game: display_game,
                    action: "unmatched".into(),
                    detail: "本地无同名存档（可在映射别名中绑定，或使用仅拉取）".into(),
                });
            }
            continue;
        };

        report.matched += 1;
        let local_bytes = match fs::read(&local_save.path) {
            Ok(b) => b,
            Err(e) => {
                report.errors.push(format!("{display_game}: 读取本地存档失败 ({e})"));
                continue;
            }
        };
        let local_sha = Sha256::digest_hex(&local_bytes);

        if local_sha == remote_sha {
            report.skipped += 1;
            report.items.push(SyncExtItemLog {
                platform: mapped_plat,
                game: display_game,
                action: "in_sync".into(),
                detail: "本地与远端一致".into(),
            });
            continue;
        }

        let decision = match mode.as_str() {
            "pull" => "pull",
            "push" => "push",
            _ => match cfg.on_conflict.trim().to_ascii_lowercase().as_str() {
                "local" => "push",
                "remote" => "pull",
                "skip" => "conflict",
                _ => match entry.mtime_unix {
                    Some(rm) if rm > local_save.mtime_unix => "pull",
                    Some(rm) if local_save.mtime_unix > rm => "push",
                    _ => "conflict",
                },
            },
        };

        if dry_run {
            let label = match decision {
                "pull" => "would_pull",
                "push" => "would_push",
                _ => "conflict",
            };
            if decision == "conflict" {
                report.conflicts += 1;
            }
            report.items.push(SyncExtItemLog {
                platform: mapped_plat,
                game: display_game,
                action: label.into(),
                detail: format!(
                    "预演：本地 {} B vs 远端 {} B",
                    local_bytes.len(),
                    remote_bytes.len()
                ),
            });
            continue;
        }

        match decision {
            "pull" => {
                if cfg.backup {
                    if backup_before_overwrite(&ctx.saves_dir, &mapped_plat.to_ascii_lowercase(), &local_save.path).is_ok() {
                        report.backups += 1;
                    }
                }
                match write_file_atomic(&local_save.path, &remote_bytes) {
                    Ok(()) => {
                        report.downloaded += 1;
                        report.items.push(SyncExtItemLog {
                            platform: mapped_plat,
                            game: display_game,
                            action: "pull".into(),
                            detail: format!("已从 SaveDeck 拉取 ({} B)", remote_bytes.len()),
                        });
                    }
                    Err(e) => report.errors.push(format!("{display_game}: 拉取写入失败 ({e})")),
                }
            }
            "push" => {
                let rebuilt = tmp_dir.join(format!("rebuilt_{}", entry.name));
                if let Err(e) = rebuild_savedeck_zip(&local_zip, &save_entry_name, &local_bytes, &rebuilt) {
                    report.errors.push(format!("{display_game}: 重打包 zip 失败 ({e})"));
                    continue;
                }
                match client.put_file(&remote_rel, &rebuilt) {
                    Ok(_) => {
                        report.uploaded += 1;
                        report.items.push(SyncExtItemLog {
                            platform: mapped_plat,
                            game: display_game,
                            action: "push".into(),
                            detail: format!("已推送至 SaveDeck ({} B)", local_bytes.len()),
                        });
                    }
                    Err(e) => report.errors.push(format!("{display_game}: 推送 WebDAV 失败 ({e})")),
                }
            }
            _ => {
                report.conflicts += 1;
                report.items.push(SyncExtItemLog {
                    platform: mapped_plat,
                    game: display_game,
                    action: "conflict".into(),
                    detail: "双端均有差异且策略为跳过（可切换冲突策略或使用仅拉取/仅推送）".into(),
                });
            }
        }
    }

    let _ = fs::remove_dir_all(&tmp_dir);
    report.ok = report.errors.is_empty();
    Ok(report)
}

// ============================================================================
// Driver 2: GBAStation LAN HTTP Battery Sync (`gbastation_http`)
// ============================================================================

#[derive(Debug, Clone)]
struct GbaStationRemoteGame {
    id: String,
    name: String,
    rom_stem: String,
    platform: String,
}

fn percent_encode_query(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn make_http_agent(timeout_secs: u64) -> ureq::Agent {
    let dur = Duration::from_secs(timeout_secs.clamp(2, 30));
    ureq::AgentBuilder::new()
        .timeout_connect(dur)
        .timeout_read(dur)
        .timeout_write(dur)
        .build()
}

fn fetch_gbastation_games(agent: &ureq::Agent, base_url: &str) -> Result<Vec<GbaStationRemoteGame>, String> {
    let url = format!("{}/api/games", base_url.trim_end_matches('/'));
    let resp = agent
        .get(&url)
        .call()
        .map_err(|e| format!("GET /api/games 失败: {e}"))?;
    let text = resp
        .into_string()
        .map_err(|e| format!("读取 /api/games 响应失败: {e}"))?;
    let val: Value = serde_json::from_str(&text)
        .map_err(|e| format!("解析 /api/games JSON 失败: {e}"))?;
    let arr = if let Some(a) = val.as_array() {
        a.as_slice()
    } else if let Some(a) = val.get("games").and_then(|v| v.as_array()) {
        a.as_slice()
    } else {
        return Err("GBAStation /api/games 返回格式无效".into());
    };

    let mut out = Vec::new();
    for item in arr {
        let id = item
            .get("id")
            .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string())))
            .unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let name = item
            .get("name")
            .or_else(|| item.get("title"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let rom_raw = item
            .get("rom")
            .or_else(|| item.get("path"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let rom_stem = Path::new(rom_raw)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let platform = item
            .get("platform")
            .or_else(|| item.get("console"))
            .and_then(|v| v.as_str())
            .unwrap_or("GBA")
            .trim()
            .to_ascii_uppercase();
        out.push(GbaStationRemoteGame {
            id,
            name,
            rom_stem,
            platform,
        });
    }
    Ok(out)
}

fn fetch_gbastation_battery_entry(
    agent: &ureq::Agent,
    base_url: &str,
    game_id: &str,
) -> Result<Option<(String, String)>, String> {
    let url = format!(
        "{}/api/game/{}/saves",
        base_url.trim_end_matches('/'),
        percent_encode_query(game_id)
    );
    let resp = agent
        .get(&url)
        .call()
        .map_err(|e| format!("GET /api/game/{game_id}/saves 失败: {e}"))?;
    let text = resp
        .into_string()
        .map_err(|e| format!("读取远端存档列表失败: {e}"))?;
    let val: Value = serde_json::from_str(&text)
        .map_err(|e| format!("解析远端存档列表失败: {e}"))?;
    let Some(arr) = val.get("battery").and_then(|v| v.as_array()) else {
        return Ok(None);
    };
    if arr.is_empty() {
        return Ok(None);
    }
    if arr.len() > 1 {
        return Err(format!("远端包含 {} 个电池存档，已安全跳过", arr.len()));
    }
    let entry = &arr[0];
    let path = entry
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let name = entry
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if path.is_empty() {
        return Ok(None);
    }
    Ok(Some((path, name)))
}

fn export_gbastation_battery(
    agent: &ureq::Agent,
    base_url: &str,
    game_id: &str,
    remote_path: &str,
) -> Result<Vec<u8>, String> {
    let url = format!(
        "{}/api/game/{}/save/export?path={}",
        base_url.trim_end_matches('/'),
        percent_encode_query(game_id),
        percent_encode_query(remote_path)
    );
    let resp = agent
        .get(&url)
        .call()
        .map_err(|e| format!("导出远端存档失败: {e}"))?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(MAX_REMOTE_SAVE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("读取远端存档数据失败: {e}"))?;
    if bytes.len() as u64 > MAX_REMOTE_SAVE_BYTES {
        return Err("远端电池存档超过 16 MiB 上限".into());
    }
    Ok(bytes)
}

fn upload_gbastation_battery(
    agent: &ureq::Agent,
    base_url: &str,
    game_id: &str,
    upload_name: &str,
    data: &[u8],
) -> Result<Option<String>, String> {
    let base = base_url.trim_end_matches('/');
    let start_url = format!(
        "{base}/api/game/{}/save/start",
        percent_encode_query(game_id)
    );
    let start_payload = json!({
        "name": upload_name,
        "size": data.len(),
        "type": "battery",
        "slot": 0,
    })
    .to_string();
    let start_resp = agent
        .post(&start_url)
        .set("Content-Type", "application/json")
        .send_string(&start_payload)
        .map_err(|e| format!("启动上传失败: {e}"))?;
    let start_text = start_resp
        .into_string()
        .map_err(|e| format!("读取上传 token 响应失败: {e}"))?;
    let start_data: Value = serde_json::from_str(&start_text)
        .map_err(|e| format!("解析上传 token 失败: {e}"))?;
    let token = start_data
        .get("token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if token.is_empty() {
        return Err("GBAStation 未返回上传 token".into());
    }
    let target_path = start_data
        .get("targetPath")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let cancel_upload = |tok: &str| {
        let cancel_url = format!("{base}/api/upload/cancel");
        let cancel_payload = json!({ "token": tok }).to_string();
        let _ = agent
            .post(&cancel_url)
            .set("Content-Type", "application/json")
            .send_string(&cancel_payload);
    };

    let chunk_url = format!(
        "{base}/api/upload/chunk?token={}&offset=0",
        percent_encode_query(&token)
    );
    if let Err(e) = agent
        .post(&chunk_url)
        .set("Content-Type", "application/octet-stream")
        .send_bytes(data)
    {
        cancel_upload(&token);
        return Err(format!("上传存档分片失败（已尝试取消）: {e}"));
    }

    // Never call cancel on finish failure: chunk already wrote target file.
    let finish_url = format!("{base}/api/upload/finish");
    let finish_payload = json!({ "token": token }).to_string();
    let finish_resp = agent
        .post(&finish_url)
        .set("Content-Type", "application/json")
        .send_string(&finish_payload)
        .map_err(|e| format!("上传完成确认失败（数据可能已写入远端）: {e}"))?;
    let _ = finish_resp.into_string();
    Ok(target_path)
}

fn test_gbastation(cfg: &GbaStationConfig) -> Result<Value, String> {
    if cfg.base_url.trim().is_empty() {
        return Err("请先填写 GBAStation 服务地址（例如 http://192.168.1.23:8080）".into());
    }
    let agent = make_http_agent(cfg.timeout_secs);
    let games = fetch_gbastation_games(&agent, cfg.base_url.trim())?;
    Ok(json!({
        "ok": true,
        "driver": "gbastation_http",
        "base_url": cfg.base_url.trim(),
        "remote_games": games.len(),
        "message": format!("GBAStation 连接成功，共发现 {} 款远端游戏", games.len()),
    }))
}

fn run_gbastation(
    ctx: &WebServerContext,
    pack_id: &str,
    cfg: &GbaStationConfig,
    mode_override: Option<&str>,
) -> Result<SyncExtRunReport, String> {
    if cfg.base_url.trim().is_empty() {
        return Err("请先填写 GBAStation 服务地址".into());
    }
    let mode = mode_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(cfg.mode.trim())
        .to_ascii_lowercase();
    let dry_run = mode == "diagnose";
    let agent = make_http_agent(cfg.timeout_secs);
    let remote_games = fetch_gbastation_games(&agent, cfg.base_url.trim())?;

    let state_path = pack_dir_of(ctx, pack_id).join(".sync_state.json");
    let mut baseline = SyncBaselineStore::load(&state_path);

    let mut report = SyncExtRunReport {
        ok: true,
        pack_id: pack_id.to_string(),
        driver: "gbastation_http".to_string(),
        mode: if mode.is_empty() { "two-way".into() } else { mode.clone() },
        dry_run,
        ..SyncExtRunReport::default()
    };

    let platforms = if cfg.platforms.is_empty() {
        vec!["GBA".to_string(), "GB".to_string(), "GBC".to_string()]
    } else {
        cfg.platforms.clone()
    };

    for plat in &platforms {
        let local_saves = scan_local_battery_saves(&ctx.saves_dir, plat);
        for (stem, local_save) in local_saves {
            // Match via explicit `games` map first, then normalized stem/title
            let mapped_target = cfg
                .games
                .get(&stem)
                .or_else(|| cfg.games.get(&format!("{plat}/{stem}")))
                .map(|s| s.trim());

            let remote_game = if let Some(target) = mapped_target {
                let t_norm = normalize_key(target);
                remote_games.iter().find(|rg| {
                    rg.id == target
                        || normalize_key(&rg.name) == t_norm
                        || normalize_key(&rg.rom_stem) == t_norm
                })
            } else {
                let s_norm = normalize_key(&stem);
                remote_games.iter().find(|rg| {
                    (rg.platform.is_empty() || rg.platform.eq_ignore_ascii_case(plat))
                        && ((!rg.rom_stem.is_empty() && normalize_key(&rg.rom_stem) == s_norm)
                            || (!rg.name.is_empty() && normalize_key(&rg.name) == s_norm))
                })
            };

            let Some(rg) = remote_game else {
                continue;
            };
            report.matched += 1;

            let local_bytes = match fs::read(&local_save.path) {
                Ok(b) => b,
                Err(e) => {
                    report.errors.push(format!("{stem}: 读取本地存档失败 ({e})"));
                    continue;
                }
            };
            let local_sha = Sha256::digest_hex(&local_bytes);

            let remote_entry = match fetch_gbastation_battery_entry(&agent, cfg.base_url.trim(), &rg.id) {
                Ok(v) => v,
                Err(e) => {
                    report.errors.push(format!("{stem}: 查询远端存档失败 ({e})"));
                    continue;
                }
            };

            let state_key = format!("{}::{}", plat.to_ascii_uppercase(), stem);
            let prev_sha = baseline.entries.get(&state_key).cloned();

            let (remote_path_opt, remote_name_opt, remote_bytes_opt, remote_sha_opt) =
                if let Some((rpath, rname)) = remote_entry {
                    match export_gbastation_battery(&agent, cfg.base_url.trim(), &rg.id, &rpath) {
                        Ok(rb) => {
                            let rsha = Sha256::digest_hex(&rb);
                            (Some(rpath), Some(rname), Some(rb), Some(rsha))
                        }
                        Err(e) => {
                            report.errors.push(format!("{stem}: 导出远端存档失败 ({e})"));
                            continue;
                        }
                    }
                } else {
                    (None, None, None, None)
                };

            let decision = match &remote_sha_opt {
                None => {
                    if mode == "pull" {
                        "skip"
                    } else {
                        "push"
                    }
                }
                Some(rsha) if rsha == &local_sha => {
                    if !dry_run {
                        baseline.entries.insert(state_key.clone(), local_sha.clone());
                    }
                    "in_sync"
                }
                Some(rsha) => match mode.as_str() {
                    "pull" => "pull",
                    "push" => "push",
                    _ => match prev_sha.as_deref() {
                        None => match cfg.first_sync.trim().to_ascii_lowercase().as_str() {
                            "local" => "push",
                            "skip" => "conflict",
                            _ => "pull",
                        },
                        Some(base) if base == local_sha => "pull",
                        Some(base) if base == rsha => "push",
                        Some(_) => match cfg.on_conflict.trim().to_ascii_lowercase().as_str() {
                            "local" => "push",
                            "remote" => "pull",
                            _ => "conflict",
                        },
                    },
                },
            };

            if decision == "in_sync" {
                report.skipped += 1;
                report.items.push(SyncExtItemLog {
                    platform: plat.clone(),
                    game: stem,
                    action: "in_sync".into(),
                    detail: "本地与 GBAStation 一致".into(),
                });
                continue;
            }
            if decision == "skip" {
                report.skipped += 1;
                continue;
            }

            if dry_run {
                if decision == "conflict" {
                    report.conflicts += 1;
                }
                report.items.push(SyncExtItemLog {
                    platform: plat.clone(),
                    game: stem,
                    action: if decision == "pull" {
                        "would_pull".into()
                    } else if decision == "push" {
                        "would_push".into()
                    } else {
                        "conflict".into()
                    },
                    detail: format!(
                        "预演：本地 {} B vs 远端 {}",
                        local_bytes.len(),
                        remote_bytes_opt
                            .as_ref()
                            .map(|b| format!("{} B", b.len()))
                            .unwrap_or_else(|| "无存档".into())
                    ),
                });
                continue;
            }

            match decision {
                "pull" => {
                    if let Some(rb) = remote_bytes_opt {
                        if cfg.backup {
                            if backup_before_overwrite(&ctx.saves_dir, &plat.to_ascii_lowercase(), &local_save.path).is_ok() {
                                report.backups += 1;
                            }
                        }
                        match write_file_atomic(&local_save.path, &rb) {
                            Ok(()) => {
                                if let Some(rsha) = remote_sha_opt {
                                    baseline.entries.insert(state_key, rsha);
                                }
                                report.downloaded += 1;
                                report.items.push(SyncExtItemLog {
                                    platform: plat.clone(),
                                    game: stem,
                                    action: "pull".into(),
                                    detail: format!("已从 GBAStation 拉取 ({} B)", rb.len()),
                                });
                            }
                            Err(e) => report.errors.push(format!("{stem}: 写入本地失败 ({e})")),
                        }
                    }
                }
                "push" => {
                    let upload_name = remote_name_opt
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            local_save
                                .path
                                .file_name()
                                .and_then(|s| s.to_str())
                                .map(str::to_string)
                        })
                        .unwrap_or_else(|| "save.sav".to_string());
                    match upload_gbastation_battery(
                        &agent,
                        cfg.base_url.trim(),
                        &rg.id,
                        &upload_name,
                        &local_bytes,
                    ) {
                        Ok(target_path) => {
                            let verify_path = target_path.or(remote_path_opt);
                            if cfg.verify {
                                if let Some(vp) = verify_path {
                                    match export_gbastation_battery(&agent, cfg.base_url.trim(), &rg.id, &vp) {
                                        Ok(check_bytes) => {
                                            if Sha256::digest_hex(&check_bytes) != local_sha {
                                                report.errors.push(format!(
                                                    "{stem}: 上传后 SHA-256 校验不一致"
                                                ));
                                                continue;
                                            }
                                        }
                                        Err(e) => {
                                            report.errors.push(format!("{stem}: 上传后回读校验失败 ({e})"));
                                            continue;
                                        }
                                    }
                                }
                            }
                            baseline.entries.insert(state_key, local_sha);
                            report.uploaded += 1;
                            report.items.push(SyncExtItemLog {
                                platform: plat.clone(),
                                game: stem,
                                action: "push".into(),
                                detail: format!("已推送至 GBAStation ({} B)", local_bytes.len()),
                            });
                        }
                        Err(e) => report.errors.push(format!("{stem}: {e}")),
                    }
                }
                _ => {
                    report.conflicts += 1;
                    report.items.push(SyncExtItemLog {
                        platform: plat.clone(),
                        game: stem,
                        action: "conflict".into(),
                        detail: "双端均有改动且冲突策略为跳过".into(),
                    });
                }
            }
        }
    }

    if !dry_run {
        let _ = baseline.save(&state_path);
    }
    report.ok = report.errors.is_empty();
    Ok(report)
}

// ============================================================================
// HTTP Route Handler (`/api/sync-ext/*`)
// ============================================================================

pub fn handle_sync_ext_request(
    mut req: Request,
    ctx: &WebServerContext,
    _raw_url: &str,
    path: &str,
) {
    let method = req.method().clone();
    match (method, path) {
        (Method::Get, "/api/sync-ext/installed") => {
            let roots = build_fxp_roots(ctx);
            let store = InstalledFxpStore::load(&roots.installed_json_path);
            let items: Vec<Value> = store
                .packages
                .iter()
                .filter(|p| p.kind == FxpKind::Sync)
                .map(|p| {
                    let driver = driver_of(p);
                    let cfg_path = config_path_of(ctx, p);
                    let cfg = sanitize_config_for_ui(load_config_json(&cfg_path, &driver));
                    json!({
                        "id": p.id,
                        "name": p.name,
                        "version": p.version,
                        "description": p.description,
                        "driver": driver,
                        "sync_provider": p.sync_provider,
                        "installed_at_unix": p.installed_at_unix,
                        "config": cfg,
                    })
                })
                .collect();

            let cloud = CloudSyncConfig::load(&ctx.cloud_config_path);
            let webdav_profiles: Vec<Value> = cloud
                .profiles
                .iter()
                .filter(|p| p.provider == "webdav")
                .map(|p| {
                    json!({
                        "id": p.id,
                        "name": p.name,
                        "endpoint": p.endpoint,
                        "remote_root": p.remote_root,
                    })
                })
                .collect();

            let _ = req.respond(json_response(
                200,
                json!({
                    "items": items,
                    "webdav_profiles": webdav_profiles,
                }),
            ));
        }

        (Method::Post, p) if p.starts_with("/api/sync-ext/") && p.ends_with("/config") => {
            let pack_id = url_decode(&p["/api/sync-ext/".len()..p.len() - "/config".len()]);
            let Some(rec) = find_installed_sync_pack(ctx, &pack_id) else {
                let _ = req.respond(err_response(404, "未找到已安装的同步扩展"));
                return;
            };
            let body = match read_body_limited(&mut req, MAX_CONFIG_BODY_BYTES) {
                Ok(b) => b,
                Err(e) => {
                    let _ = req.respond(err_response(400, e));
                    return;
                }
            };
            let incoming: Value = match serde_json::from_slice(&body) {
                Ok(v) => v,
                Err(e) => {
                    let _ = req.respond(err_response(400, &format!("无效的 JSON 配置: {e}")));
                    return;
                }
            };
            let cfg_path = config_path_of(ctx, &rec);
            match save_config_json(&cfg_path, &incoming) {
                Ok(saved) => {
                    let _ = req.respond(json_response(
                        200,
                        json!({
                            "ok": true,
                            "config": sanitize_config_for_ui(saved),
                        }),
                    ));
                }
                Err(e) => {
                    let _ = req.respond(err_response(500, &e));
                }
            }
        }

        (Method::Post, p) if p.starts_with("/api/sync-ext/") && p.ends_with("/test") => {
            let pack_id = url_decode(&p["/api/sync-ext/".len()..p.len() - "/test".len()]);
            let Some(rec) = find_installed_sync_pack(ctx, &pack_id) else {
                let _ = req.respond(err_response(404, "未找到已安装的同步扩展"));
                return;
            };
            let driver = driver_of(&rec);
            let cfg_val = load_config_json(&config_path_of(ctx, &rec), &driver);
            let res = match driver.as_str() {
                "savedeck_webdav" => {
                    let cfg: SaveDeckConfig = serde_json::from_value(cfg_val).unwrap_or_default();
                    test_savedeck(ctx, &cfg)
                }
                "gbastation_http" => {
                    let cfg: GbaStationConfig = serde_json::from_value(cfg_val).unwrap_or_default();
                    test_gbastation(&cfg)
                }
                other => Err(format!("不支持的同步扩展驱动: {other}")),
            };
            match res {
                Ok(v) => {
                    let _ = req.respond(json_response(200, v));
                }
                Err(e) => {
                    let _ = req.respond(err_response(400, &e));
                }
            }
        }

        (Method::Post, p) if p.starts_with("/api/sync-ext/") && p.ends_with("/run") => {
            let pack_id = url_decode(&p["/api/sync-ext/".len()..p.len() - "/run".len()]);
            let Some(rec) = find_installed_sync_pack(ctx, &pack_id) else {
                let _ = req.respond(err_response(404, "未找到已安装的同步扩展"));
                return;
            };
            let body = read_body_limited(&mut req, 32 * 1024).unwrap_or_default();
            let mode_override = serde_json::from_slice::<Value>(&body)
                .ok()
                .and_then(|v| v.get("mode").and_then(|m| m.as_str()).map(str::to_string));

            let driver = driver_of(&rec);
            let cfg_val = load_config_json(&config_path_of(ctx, &rec), &driver);
            let res = match driver.as_str() {
                "savedeck_webdav" => {
                    let cfg: SaveDeckConfig = serde_json::from_value(cfg_val).unwrap_or_default();
                    run_savedeck(ctx, &pack_id, &cfg, mode_override.as_deref())
                }
                "gbastation_http" => {
                    let cfg: GbaStationConfig = serde_json::from_value(cfg_val).unwrap_or_default();
                    run_gbastation(ctx, &pack_id, &cfg, mode_override.as_deref())
                }
                other => Err(format!("不支持的同步扩展驱动: {other}")),
            };
            match res {
                Ok(report) => {
                    let _ = req.respond(json_response(200, json!(report)));
                }
                Err(e) => {
                    let _ = req.respond(err_response(400, &e));
                }
            }
        }

        _ => {
            let _ = req.respond(err_response(404, "sync-ext endpoint not found"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fxp::{FxpFileEntry, FxpManifest, FxpSyncProvider, install_fxp_package};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;

    fn make_temp_ctx(tag: &str) -> (PathBuf, WebServerContext) {
        let root = std::env::temp_dir().join(format!(
            "flux_syncext_{tag}_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("Config/platforms.d")).unwrap();
        fs::create_dir_all(root.join("Games")).unwrap();
        fs::create_dir_all(root.join("Saves/GBA")).unwrap();
        fs::create_dir_all(root.join("Mods")).unwrap();

        let ctx = WebServerContext {
            version: "test".into(),
            reload_seq: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            user_prefs_path: root.join("Config/user.toml"),
            play_stats_path: root.join("Config/play_stats.toml"),
            wallpapers_dir: root.join("Wallpapers"),
            fonts_dir: root.join("Fonts"),
            platforms_overlay_dir: root.join("Config/platforms.d"),
            base_platforms_path: root.join("Config/platforms.toml"),
            themes_root: root.join("Themes"),
            mods_roots: vec![root.join("Mods")],
            games_dir: root.join("Games"),
            cloud_config_path: root.join("Config/cloud_sync.toml"),
            saves_dir: root.join("Saves"),
            bezels_dir: root.join("Bezels"),
            cheats_dir: root.join("Cheats"),
            suspended_game: Arc::new(Mutex::new(None)),
            active_platform: Arc::new(Mutex::new(None)),
            debug_screenshot: None,
            debug_input_tx: None,
            net_services: None,
            netplay: flux_libretro::NetplayManager::new(),
        };
        (root, ctx)
    }

    fn make_savedeck_zip_bytes(platform: &str, name: &str, rom_stem: &str, save_bytes: &[u8]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut z = ZipWriter::new(&mut cursor);
            z.start_file("_savedeck/game.json", SimpleFileOptions::default())
                .unwrap();
            let meta = json!({
                "platform": platform,
                "name": name,
                "romStem": rom_stem,
                "saveFileCount": 1
            });
            z.write_all(&serde_json::to_vec(&meta).unwrap()).unwrap();
            z.start_file(format!("{rom_stem}.sav"), SimpleFileOptions::default())
                .unwrap();
            z.write_all(save_bytes).unwrap();
            z.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn savedeck_webdav_diagnose_pull_and_push_cycle() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", server.server_addr());
        let stop = Arc::new(AtomicBool::new(false));
        let store: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
        let init_zip = make_savedeck_zip_bytes(
            "GBA hack",
            "Dragon Ball - Advanced Adventure",
            "Dragon Ball - Advanced Adventure",
            b"SAVEDECK_REMOTE_SAVE_V1",
        );
        store
            .lock()
            .unwrap()
            .insert("/SaveDeck/abc123.zip".into(), init_zip);

        let stop_c = stop.clone();
        let store_c = store.clone();
        let handle = thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                let Ok(Some(mut req)) = server.recv_timeout(Duration::from_millis(30)) else {
                    continue;
                };
                let method = req.method().as_str().to_string();
                let path = req.url().split('?').next().unwrap_or("/").trim_end_matches('/').to_string();
                match method.as_str() {
                    "PROPFIND" => {
                        let xml = r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:"><d:response><d:href>/SaveDeck/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response><d:response><d:href>/SaveDeck/abc123.zip</d:href><d:propstat><d:prop><d:resourcetype/><d:getcontentlength>128</d:getcontentlength><d:getlastmodified>Fri, 18 Dec 2026 12:00:00 GMT</d:getlastmodified></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
                        let _ = req.respond(tiny_http::Response::from_string(xml).with_status_code(207));
                    }
                    "GET" => {
                        if let Some(data) = store_c.lock().unwrap().get(&path).cloned() {
                            let _ = req.respond(tiny_http::Response::from_data(data).with_status_code(200));
                        } else {
                            let _ = req.respond(tiny_http::Response::from_string("404").with_status_code(404));
                        }
                    }
                    "PUT" => {
                        let mut body = Vec::new();
                        let _ = req.as_reader().read_to_end(&mut body);
                        store_c.lock().unwrap().insert(path, body);
                        let _ = req.respond(tiny_http::Response::from_string("").with_status_code(201));
                    }
                    _ => {
                        let _ = req.respond(tiny_http::Response::from_string("").with_status_code(405));
                    }
                }
            }
        });

        let (root, ctx) = make_temp_ctx("savedeck");
        let local_sav = ctx.saves_dir.join("GBA/龙珠大冒险.sav");
        fs::write(&local_sav, b"LOCAL_OLD_SAVE").unwrap();

        let mut cfg = SaveDeckConfig {
            webdav_url: addr,
            remote_root: "SaveDeck".into(),
            mode: "diagnose".into(),
            on_conflict: "remote".into(),
            ..SaveDeckConfig::default()
        };
        cfg.aliases.insert(
            "GBA/龙珠大冒险".into(),
            "Dragon Ball - Advanced Adventure".into(),
        );

        // 1. Diagnose dry-run touches nothing
        let diag = run_savedeck(&ctx, "sync-savedeck-bridge", &cfg, Some("diagnose")).unwrap();
        assert!(diag.ok);
        assert!(diag.dry_run);
        assert_eq!(diag.matched, 1);
        assert_eq!(diag.items[0].action, "would_pull");
        assert_eq!(fs::read(&local_sav).unwrap(), b"LOCAL_OLD_SAVE");

        // 2. Pull updates local and writes backup
        let pull = run_savedeck(&ctx, "sync-savedeck-bridge", &cfg, Some("pull")).unwrap();
        assert!(pull.ok);
        assert_eq!(pull.downloaded, 1);
        assert_eq!(pull.backups, 1);
        assert_eq!(fs::read(&local_sav).unwrap(), b"SAVEDECK_REMOTE_SAVE_V1");

        // 3. Local edit + Push rebuilds remote zip preserving _savedeck/game.json
        fs::write(&local_sav, b"LOCAL_NEW_PROGRESS_V2").unwrap();
        let push = run_savedeck(&ctx, "sync-savedeck-bridge", &cfg, Some("push")).unwrap();
        assert!(push.ok);
        assert_eq!(push.uploaded, 1);

        let updated_zip = store.lock().unwrap().get("/SaveDeck/abc123.zip").unwrap().clone();
        let mut z = ZipArchive::new(Cursor::new(updated_zip)).unwrap();
        assert!(z.by_name("_savedeck/game.json").is_ok());
        let mut pushed_sav = Vec::new();
        z.by_name("Dragon Ball - Advanced Adventure.sav")
            .unwrap()
            .read_to_end(&mut pushed_sav)
            .unwrap();
        assert_eq!(pushed_sav, b"LOCAL_NEW_PROGRESS_V2");

        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gbastation_http_pull_push_and_sha256_verify() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", server.server_addr());
        let stop = Arc::new(AtomicBool::new(false));
        let remote_save = Arc::new(Mutex::new(b"GBASTATION_REMOTE_V1".to_vec()));
        let staged_upload = Arc::new(Mutex::new(Vec::<u8>::new()));

        let stop_c = stop.clone();
        let remote_c = remote_save.clone();
        let staged_c = staged_upload.clone();
        let handle = thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                let Ok(Some(mut req)) = server.recv_timeout(Duration::from_millis(30)) else {
                    continue;
                };
                let method = req.method().as_str().to_string();
                let full_url = req.url().to_string();
                let path = full_url.split('?').next().unwrap_or("/").to_string();
                match (method.as_str(), path.as_str()) {
                    ("GET", "/api/games") => {
                        let body = json!([
                            { "id": "g1", "name": "Pokemon Emerald", "rom": "Pokemon Emerald.gba", "platform": "GBA" }
                        ])
                        .to_string();
                        let _ = req.respond(tiny_http::Response::from_string(body).with_status_code(200));
                    }
                    ("GET", "/api/game/g1/saves") => {
                        let body = json!({
                            "battery": [{ "name": "Pokemon Emerald.sav", "path": "saves/emerald.sav" }]
                        })
                        .to_string();
                        let _ = req.respond(tiny_http::Response::from_string(body).with_status_code(200));
                    }
                    ("GET", "/api/game/g1/save/export") => {
                        let data = remote_c.lock().unwrap().clone();
                        let _ = req.respond(tiny_http::Response::from_data(data).with_status_code(200));
                    }
                    ("POST", "/api/game/g1/save/start") => {
                        let body = json!({ "token": "tok-123", "targetPath": "saves/emerald.sav" }).to_string();
                        let _ = req.respond(tiny_http::Response::from_string(body).with_status_code(200));
                    }
                    ("POST", "/api/upload/chunk") => {
                        let mut buf = Vec::new();
                        let _ = req.as_reader().read_to_end(&mut buf);
                        *staged_c.lock().unwrap() = buf;
                        let _ = req.respond(tiny_http::Response::from_string("{}").with_status_code(200));
                    }
                    ("POST", "/api/upload/finish") => {
                        let staged = staged_c.lock().unwrap().clone();
                        *remote_c.lock().unwrap() = staged;
                        let _ = req.respond(tiny_http::Response::from_string(r#"{"ok":true}"#).with_status_code(200));
                    }
                    _ => {
                        let _ = req.respond(tiny_http::Response::from_string("404").with_status_code(404));
                    }
                }
            }
        });

        let (root, ctx) = make_temp_ctx("gbastation");
        // Install a dummy sync pack record so pack_dir exists cleanly
        let roots = build_fxp_roots(&ctx);
        let cfg_bytes = br#"{}"#;
        let manifest = FxpManifest {
            schema_version: 1,
            id: "sync-gbastation".into(),
            name: "GBAStation 电池存档同步".into(),
            version: "1.0.0".into(),
            kind: FxpKind::Sync,
            description: "LAN sync".into(),
            guide: None,
            sync_provider: Some(FxpSyncProvider {
                driver: "gbastation_http".into(),
                default_config_path: "Mods/sync-gbastation/config.json".into(),
                supports_diagnose: true,
                supports_playtime: false,
                platforms: vec!["GBA".into(), "GB".into(), "GBC".into()],
            }),
            files: vec![FxpFileEntry {
                src: "payload/config.json".into(),
                dest: "Mods/sync-gbastation/config.json".into(),
                size: cfg_bytes.len() as u64,
                sha256: Sha256::digest_hex(cfg_bytes),
                no_overwrite: true,
            }],
        };
        let fxp_path = root.join("sync-gbastation.fxp");
        {
            let mut z = ZipWriter::new(File::create(&fxp_path).unwrap());
            z.start_file("pack.json", SimpleFileOptions::default()).unwrap();
            z.write_all(&serde_json::to_vec(&manifest).unwrap()).unwrap();
            z.start_file("payload/config.json", SimpleFileOptions::default()).unwrap();
            z.write_all(cfg_bytes).unwrap();
            z.finish().unwrap();
        }
        install_fxp_package(&fxp_path, &roots).unwrap();

        let local_sav = ctx.saves_dir.join("GBA/Pokemon Emerald.sav");
        fs::write(&local_sav, b"LOCAL_INITIAL").unwrap();

        let cfg = GbaStationConfig {
            base_url: addr,
            mode: "two-way".into(),
            first_sync: "remote".into(),
            verify: true,
            ..GbaStationConfig::default()
        };

        // 1. Test connection
        let probe = test_gbastation(&cfg).unwrap();
        assert_eq!(probe["remote_games"], 1);

        // 2. First two-way sync pulls remote (first_sync = "remote")
        let r1 = run_gbastation(&ctx, "sync-gbastation", &cfg, None).unwrap();
        assert!(r1.ok);
        assert_eq!(r1.downloaded, 1);
        assert_eq!(fs::read(&local_sav).unwrap(), b"GBASTATION_REMOTE_V1");

        // 3. Local edit -> two-way pushes & SHA-256 verifies
        fs::write(&local_sav, b"LOCAL_AFTER_GYM_8").unwrap();
        let r2 = run_gbastation(&ctx, "sync-gbastation", &cfg, None).unwrap();
        assert!(r2.ok);
        assert_eq!(r2.uploaded, 1);
        assert_eq!(*remote_save.lock().unwrap(), b"LOCAL_AFTER_GYM_8");

        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
        let _ = fs::remove_dir_all(&root);
    }
}
