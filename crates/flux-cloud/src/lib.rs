//!的全平台 WebDAV 云存档同步 (`crates/flux-cloud`)
//!
//! - 纯 Rust `ureq` (`rustls` + `webpki-roots`)，零 `openssl-sys` 依赖
//! - 独立配置 `$FLUXUI_INSTANCE_DIR/cloud_sync.toml`（回退 `/mnt/sdcard/Config/cloud_sync.toml`）
//! - 增量清单 `.flux_sync_manifest.json` + 覆盖前强制备份 `.cloud_backup/`（保留最近 5 份）
//! - 支持 `PlatformSaveRule` 全平台（含 `platforms.d/*.toml` 与递归子目录如 PPSSPP）

pub mod crypto;
pub mod webdav;

use crate::crypto::{now_backup_stamp, sha256_file};
use crate::webdav::{RemoteEntry, WebDavClient};
use flux_core::{LaunchHook, LaunchPlan, PlatformCatalog, PlatformDef, PlatformSaveRule};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

const DEFAULT_SAVE_EXTENSIONS: &[&str] = &[
    "srm", "sav", "mcr", "mcd", "eep", "sra", "fla", "rtc", "dsv", "nv", "hi",
];
const MAX_BACKUPS_PER_FILE: usize = 5;
const MANIFEST_FILENAME: &str = ".flux_sync_manifest.json";
const BACKUP_DIR_NAME: &str = ".cloud_backup";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudSyncConfig {
    pub enabled: bool,
    pub provider: String,
    pub endpoint: String,
    pub remote_root: String,
    pub username: String,
    pub password: String,
    pub timeout_secs: u64,
    pub sync_states: bool,
    pub auto_sync_on_launch: bool,
    pub auto_sync_on_exit: bool,
}

impl Default for CloudSyncConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: "webdav".to_string(),
            endpoint: String::new(),
            remote_root: "FluxUI/Saves".to_string(),
            username: String::new(),
            password: String::new(),
            timeout_secs: 4,
            sync_states: false,
            auto_sync_on_launch: true,
            auto_sync_on_exit: true,
        }
    }
}

/// Sanitized view returned by Web API (never exposes `password`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudSyncConfigView {
    pub enabled: bool,
    pub provider: String,
    pub endpoint: String,
    pub remote_root: String,
    pub username: String,
    pub has_password: bool,
    pub timeout_secs: u64,
    pub sync_states: bool,
    pub auto_sync_on_launch: bool,
    pub auto_sync_on_exit: bool,
}

impl From<&CloudSyncConfig> for CloudSyncConfigView {
    fn from(c: &CloudSyncConfig) -> Self {
        Self {
            enabled: c.enabled,
            provider: c.provider.clone(),
            endpoint: c.endpoint.clone(),
            remote_root: c.remote_root.clone(),
            username: c.username.clone(),
            has_password: !c.password.is_empty(),
            timeout_secs: c.timeout_secs,
            sync_states: c.sync_states,
            auto_sync_on_launch: c.auto_sync_on_launch,
            auto_sync_on_exit: c.auto_sync_on_exit,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudSyncConfigUpdate {
    pub enabled: Option<bool>,
    pub provider: Option<String>,
    pub endpoint: Option<String>,
    pub remote_root: Option<String>,
    pub username: Option<String>,
    /// Empty string or `None` preserves existing password.
    pub password: Option<String>,
    pub timeout_secs: Option<u64>,
    pub sync_states: Option<bool>,
    pub auto_sync_on_launch: Option<bool>,
    pub auto_sync_on_exit: Option<bool>,
}

impl CloudSyncConfig {
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|raw| toml::from_str::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create cloud config dir {}: {e}", parent.display()))?;
        }
        let raw = toml::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize cloud_sync.toml: {e}"))?;
        let mut tmp_os = path.as_os_str().to_os_string();
        tmp_os.push(".tmp");
        let tmp_path = PathBuf::from(tmp_os);
        fs::write(&tmp_path, raw)
            .map_err(|e| format!("failed to write {}: {e}", tmp_path.display()))?;
        fs::rename(&tmp_path, path).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!("failed to rename {}: {e}", path.display())
        })
    }

    pub fn apply_update(&mut self, upd: CloudSyncConfigUpdate) {
        if let Some(v) = upd.enabled {
            self.enabled = v;
        }
        if let Some(v) = upd.provider {
            let t = v.trim();
            if !t.is_empty() {
                self.provider = t.to_string();
            }
        }
        if let Some(v) = upd.endpoint {
            self.endpoint = v.trim().to_string();
        }
        if let Some(v) = upd.remote_root {
            let t = v.trim().trim_matches('/');
            if !t.is_empty() {
                self.remote_root = t.to_string();
            }
        }
        if let Some(v) = upd.username {
            self.username = v.trim().to_string();
        }
        if let Some(v) = upd.password {
            if !v.is_empty() {
                self.password = v;
            }
        }
        if let Some(v) = upd.timeout_secs {
            self.timeout_secs = v.clamp(1, 30);
        }
        if let Some(v) = upd.sync_states {
            self.sync_states = v;
        }
        if let Some(v) = upd.auto_sync_on_launch {
            self.auto_sync_on_launch = v;
        }
        if let Some(v) = upd.auto_sync_on_exit {
            self.auto_sync_on_exit = v;
        }
    }
}

pub fn default_cloud_config_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("FLUXUI_INSTANCE_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("cloud_sync.toml");
    }
    PathBuf::from("/mnt/sdcard/Config/cloud_sync.toml")
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncManifestEntry {
    pub local_mtime: u64,
    pub local_size: u64,
    pub remote_etag: Option<String>,
    pub sha256: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncManifest {
    pub entries: BTreeMap<String, SyncManifestEntry>,
}

impl SyncManifest {
    pub fn load(saves_root: &Path) -> Self {
        let path = saves_root.join(MANIFEST_FILENAME);
        fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, saves_root: &Path) -> Result<(), String> {
        fs::create_dir_all(saves_root)
            .map_err(|e| format!("failed to create saves root {}: {e}", saves_root.display()))?;
        let path = saves_root.join(MANIFEST_FILENAME);
        let tmp = saves_root.join(format!("{MANIFEST_FILENAME}.tmp"));
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize sync manifest: {e}"))?;
        fs::write(&tmp, json).map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, &path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("failed to rename {}: {e}", path.display())
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncSummary {
    pub uploaded: usize,
    pub downloaded: usize,
    pub skipped: usize,
    pub backups: usize,
    pub errors: Vec<String>,
}

impl SyncSummary {
    pub fn merge(&mut self, other: SyncSummary) {
        self.uploaded += other.uploaded;
        self.downloaded += other.downloaded;
        self.skipped += other.skipped;
        self.backups += other.backups;
        self.errors.extend(other.errors);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncDirection {
    Both,
    PullOnly,
    PushOnly,
}

pub fn test_webdav_connection(cfg: &CloudSyncConfig) -> Result<usize, String> {
    if cfg.endpoint.trim().is_empty() {
        return Err("WebDAV 服务器地址不能为空".to_string());
    }
    let client = WebDavClient::new(&cfg.endpoint, &cfg.username, &cfg.password, cfg.timeout_secs);
    client.test_connection(&cfg.remote_root)
}

pub fn is_syncable_save_file(path: &Path, rule: Option<&PlatformSaveRule>, sync_states: bool) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let lower_name = name.to_ascii_lowercase();
    // Never sync thumbnails, temp files, manifest, or backup artifacts
    if lower_name.ends_with(".png")
        || lower_name.ends_with(".tmp")
        || lower_name.ends_with(".uploading")
        || lower_name == MANIFEST_FILENAME
    {
        return false;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if sync_states && (ext == "state" || (ext.starts_with("state") && ext[5..].chars().all(|c| c.is_ascii_digit()))) {
        return true;
    }
    if let Some(r) = rule {
        if !r.extensions.is_empty() {
            return r.extensions.iter().any(|e| e.eq_ignore_ascii_case(&ext));
        }
    }
    DEFAULT_SAVE_EXTENSIONS.iter().any(|e| *e == ext)
}

fn collect_local_files(
    base_dir: &Path,
    curr_dir: &Path,
    rule: Option<&PlatformSaveRule>,
    sync_states: bool,
    out: &mut BTreeMap<String, PathBuf>,
) {
    let Ok(entries) = fs::read_dir(curr_dir) else {
        return;
    };
    let recursive = rule.is_some_and(|r| r.recursive);
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if recursive {
                collect_local_files(base_dir, &p, rule, sync_states, out);
            }
            continue;
        }
        if !p.is_file() || !is_syncable_save_file(&p, rule, sync_states) {
            continue;
        }
        if let Ok(rel) = p.strip_prefix(base_dir) {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            out.insert(rel_str, p);
        }
    }
}

fn collect_remote_files(
    client: &WebDavClient,
    remote_base: &str,
    rel_prefix: &str,
    rule: Option<&PlatformSaveRule>,
    sync_states: bool,
    out: &mut BTreeMap<String, RemoteEntry>,
) -> Result<(), String> {
    let dir_path = if rel_prefix.is_empty() {
        remote_base.to_string()
    } else {
        format!("{remote_base}/{rel_prefix}")
    };
    let entries = client.propfind_dir(&dir_path)?;
    let recursive = rule.is_some_and(|r| r.recursive);
    for entry in entries {
        let rel = if rel_prefix.is_empty() {
            entry.name.clone()
        } else {
            format!("{rel_prefix}/{}", entry.name)
        };
        if entry.is_dir {
            if recursive {
                collect_remote_files(client, remote_base, &rel, rule, sync_states, out)?;
            }
        } else if is_syncable_save_file(Path::new(&entry.name), rule, sync_states) {
            out.insert(rel, entry);
        }
    }
    Ok(())
}

fn file_mtime_and_size(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some((mtime, meta.len()))
}

pub fn backup_before_overwrite(
    saves_root: &Path,
    platform_id: &str,
    local_file: &Path,
) -> Result<PathBuf, String> {
    let backup_dir = saves_root.join(BACKUP_DIR_NAME).join(platform_id);
    fs::create_dir_all(&backup_dir)
        .map_err(|e| format!("failed to create backup dir {}: {e}", backup_dir.display()))?;
    let fname = local_file
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("save.bin");
    let stamp = now_backup_stamp();
    let backup_path = backup_dir.join(format!("{stamp}_{fname}"));
    fs::copy(local_file, &backup_path)
        .map_err(|e| format!("failed to copy backup {}: {e}", backup_path.display()))?;

    // Prune older backups for this filename, keeping at most MAX_BACKUPS_PER_FILE.
    let suffix = format!("_{fname}");
    if let Ok(entries) = fs::read_dir(&backup_dir) {
        let mut matching: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(|n| n.ends_with(&suffix))
            })
            .collect();
        matching.sort();
        if matching.len() > MAX_BACKUPS_PER_FILE {
            let to_remove = matching.len() - MAX_BACKUPS_PER_FILE;
            for old in matching.into_iter().take(to_remove) {
                let _ = fs::remove_file(old);
            }
        }
    }
    Ok(backup_path)
}

pub fn sync_platform(
    cfg: &CloudSyncConfig,
    saves_root: &Path,
    platform: &PlatformDef,
    direction: SyncDirection,
) -> Result<SyncSummary, String> {
    if !cfg.enabled || cfg.endpoint.trim().is_empty() {
        return Ok(SyncSummary::default());
    }
    let rule = platform.save_rule.as_ref();
    let subdir = rule
        .and_then(|r| r.save_subdir.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or(&platform.id);
    let namespace = rule
        .and_then(|r| r.remote_namespace.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or(&platform.id);

    let local_dir = saves_root.join(subdir);
    let remote_base = format!("{}/{}", cfg.remote_root.trim_matches('/'), namespace);

    let client = WebDavClient::new(&cfg.endpoint, &cfg.username, &cfg.password, cfg.timeout_secs);
    client.mkcol_recursive(&remote_base)?;

    let mut local_files = BTreeMap::new();
    collect_local_files(&local_dir, &local_dir, rule, cfg.sync_states, &mut local_files);

    let mut remote_files = BTreeMap::new();
    collect_remote_files(
        &client,
        &remote_base,
        "",
        rule,
        cfg.sync_states,
        &mut remote_files,
    )?;

    let mut manifest = SyncManifest::load(saves_root);
    let mut summary = SyncSummary::default();

    let all_keys: BTreeSet<String> = local_files
        .keys()
        .chain(remote_files.keys())
        .cloned()
        .collect();

    for rel in all_keys {
        let manifest_key = format!("{namespace}/{rel}");
        let local_opt = local_files.get(&rel);
        let remote_opt = remote_files.get(&rel);

        match (local_opt, remote_opt) {
            (Some(local_path), None) => {
                if direction == SyncDirection::PullOnly {
                    summary.skipped += 1;
                    continue;
                }
                let remote_path = format!("{remote_base}/{rel}");
                if let Some((parent_rel, _)) = rel.rsplit_once('/') {
                    let _ = client.mkcol_recursive(&format!("{remote_base}/{parent_rel}"));
                }
                match client.put_file(&remote_path, local_path) {
                    Ok(etag) => {
                        let (mtime, size) = file_mtime_and_size(local_path).unwrap_or((0, 0));
                        let sha256 = sha256_file(local_path).unwrap_or_default();
                        manifest.entries.insert(
                            manifest_key,
                            SyncManifestEntry {
                                local_mtime: mtime,
                                local_size: size,
                                remote_etag: etag,
                                sha256,
                            },
                        );
                        summary.uploaded += 1;
                    }
                    Err(err) => summary.errors.push(err),
                }
            }
            (None, Some(remote)) => {
                if direction == SyncDirection::PushOnly {
                    summary.skipped += 1;
                    continue;
                }
                let dest = local_dir.join(&rel);
                let remote_path = format!("{remote_base}/{rel}");
                match client.get_file_atomic(&remote_path, &dest) {
                    Ok(_) => {
                        let (mtime, size) = file_mtime_and_size(&dest).unwrap_or((0, remote.size));
                        let sha256 = sha256_file(&dest).unwrap_or_default();
                        manifest.entries.insert(
                            manifest_key,
                            SyncManifestEntry {
                                local_mtime: mtime,
                                local_size: size,
                                remote_etag: remote.etag.clone(),
                                sha256,
                            },
                        );
                        summary.downloaded += 1;
                    }
                    Err(err) => summary.errors.push(err),
                }
            }
            (Some(local_path), Some(remote)) => {
                let (local_mtime, local_size) = file_mtime_and_size(local_path).unwrap_or((0, 0));
                let local_sha = sha256_file(local_path).unwrap_or_default();
                let prev = manifest.entries.get(&manifest_key);

                let local_changed = prev.is_none_or(|p| p.sha256 != local_sha);
                let remote_changed = prev.is_none_or(|p| {
                    match (&p.remote_etag, &remote.etag) {
                        (Some(a), Some(b)) => a != b,
                        _ => remote.mtime_unix.is_some_and(|rm| rm > p.local_mtime),
                    }
                });

                if !local_changed && !remote_changed {
                    summary.skipped += 1;
                    continue;
                }

                let prefer_remote = match (local_changed, remote_changed) {
                    (false, true) => true,
                    (true, false) => false,
                    _ => remote.mtime_unix.is_some_and(|rm| rm > local_mtime),
                };

                if prefer_remote {
                    if direction == SyncDirection::PushOnly {
                        summary.skipped += 1;
                        continue;
                    }
                    if let Err(err) = backup_before_overwrite(saves_root, &platform.id, local_path) {
                        summary.errors.push(err);
                        continue;
                    }
                    summary.backups += 1;
                    let remote_path = format!("{remote_base}/{rel}");
                    match client.get_file_atomic(&remote_path, local_path) {
                        Ok(_) => {
                            let (mtime, size) = file_mtime_and_size(local_path).unwrap_or((0, remote.size));
                            let sha256 = sha256_file(local_path).unwrap_or_default();
                            manifest.entries.insert(
                                manifest_key,
                                SyncManifestEntry {
                                    local_mtime: mtime,
                                    local_size: size,
                                    remote_etag: remote.etag.clone(),
                                    sha256,
                                },
                            );
                            summary.downloaded += 1;
                        }
                        Err(err) => summary.errors.push(err),
                    }
                } else {
                    if direction == SyncDirection::PullOnly {
                        summary.skipped += 1;
                        continue;
                    }
                    let remote_path = format!("{remote_base}/{rel}");
                    if let Some((parent_rel, _)) = rel.rsplit_once('/') {
                        let _ = client.mkcol_recursive(&format!("{remote_base}/{parent_rel}"));
                    }
                    match client.put_file(&remote_path, local_path) {
                        Ok(etag) => {
                            manifest.entries.insert(
                                manifest_key,
                                SyncManifestEntry {
                                    local_mtime,
                                    local_size,
                                    remote_etag: etag,
                                    sha256: local_sha,
                                },
                            );
                            summary.uploaded += 1;
                        }
                        Err(err) => summary.errors.push(err),
                    }
                }
            }
            (None, None) => {}
        }
    }

    if let Err(err) = manifest.save(saves_root) {
        summary.errors.push(err);
    }
    Ok(summary)
}

pub fn sync_all_platforms(
    cfg: &CloudSyncConfig,
    saves_root: &Path,
    catalog: &PlatformCatalog,
) -> Result<SyncSummary, String> {
    if !cfg.enabled || cfg.endpoint.trim().is_empty() {
        return Err("云存档同步未启用或 WebDAV 地址为空".to_string());
    }
    let mut total = SyncSummary::default();
    for platform in &catalog.platforms {
        let has_local = saves_root
            .join(
                platform
                    .save_rule
                    .as_ref()
                    .and_then(|r| r.save_subdir.as_deref())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&platform.id),
            )
            .is_dir();
        if !has_local {
            // Still check if remote has saves for platforms with existing remote folders?
            // To keep full sync fast on 20+ platforms, only probe platforms that either have a local save dir
            // or already appear in the manifest; we can also probe remote_root once to find remote namespaces.
            continue;
        }
        match sync_platform(cfg, saves_root, platform, SyncDirection::Both) {
            Ok(s) => total.merge(s),
            Err(err) => total.errors.push(format!("{}: {err}", platform.id)),
        }
    }
    // Also pull any platform present on remote_root that doesn't yet have a local directory
    let client = WebDavClient::new(&cfg.endpoint, &cfg.username, &cfg.password, cfg.timeout_secs);
    if let Ok(remote_dirs) = client.propfind_dir(&cfg.remote_root) {
        for rdir in remote_dirs.into_iter().filter(|e| e.is_dir) {
            if let Some(plat) = catalog.platforms.iter().find(|p| {
                let ns = p
                    .save_rule
                    .as_ref()
                    .and_then(|r| r.remote_namespace.as_deref())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&p.id);
                ns == rdir.name
            }) {
                let local_dir = saves_root.join(
                    plat.save_rule
                        .as_ref()
                        .and_then(|r| r.save_subdir.as_deref())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&plat.id),
                );
                if !local_dir.is_dir() {
                    match sync_platform(cfg, saves_root, plat, SyncDirection::PullOnly) {
                        Ok(s) => total.merge(s),
                        Err(err) => total.errors.push(format!("{}: {err}", plat.id)),
                    }
                }
            }
        }
    }
    Ok(total)
}

/// `LaunchHook` implementation for both direct libretro and external emulators.
/// Never blocks game launch on offline/timeout/auth failure.
pub struct CloudLaunchHook {
    config_path: PathBuf,
    saves_root: PathBuf,
    catalog: PlatformCatalog,
    last_notice: Arc<Mutex<Option<String>>>,
}

impl CloudLaunchHook {
    pub fn new(config_path: PathBuf, saves_root: PathBuf, catalog: PlatformCatalog) -> Self {
        Self {
            config_path,
            saves_root,
            catalog,
            last_notice: Arc::new(Mutex::new(None)),
        }
    }

    pub fn take_last_notice(&self) -> Option<String> {
        self.last_notice.lock().ok().and_then(|mut g| g.take())
    }

    fn set_notice(&self, msg: String) {
        if let Ok(mut g) = self.last_notice.lock() {
            *g = Some(msg);
        }
    }
}

impl LaunchHook for CloudLaunchHook {
    fn pre_launch(&self, plan: &LaunchPlan) -> Result<(), String> {
        let cfg = CloudSyncConfig::load(&self.config_path);
        if !cfg.enabled || !cfg.auto_sync_on_launch || cfg.endpoint.trim().is_empty() {
            return Ok(());
        }
        let Some(plat) = self.catalog.by_id(&plan.platform_id) else {
            return Ok(());
        };
        match sync_platform(&cfg, &self.saves_root, plat, SyncDirection::Both) {
            Ok(s) => {
                if s.downloaded > 0 || s.uploaded > 0 {
                    self.set_notice(format!(
                        "云存档已同步 (↓{} ↑{})",
                        s.downloaded, s.uploaded
                    ));
                }
                if !s.errors.is_empty() {
                    eprintln!("FluxUI cloud pre_launch warning: {}", s.errors.join("; "));
                    self.set_notice("云存档同步部分失败，已使用本地存档".into());
                }
            }
            Err(err) => {
                eprintln!("FluxUI cloud pre_launch offline/error: {err}");
                self.set_notice("云存档离线/超时，已跳过直接启动".into());
            }
        }
        Ok(())
    }

    fn post_exit(&self, plan: &LaunchPlan, _exit_code: i32) -> Result<(), String> {
        let cfg = CloudSyncConfig::load(&self.config_path);
        if !cfg.enabled || !cfg.auto_sync_on_exit || cfg.endpoint.trim().is_empty() {
            return Ok(());
        }
        let Some(plat) = self.catalog.by_id(&plan.platform_id) else {
            return Ok(());
        };
        match sync_platform(&cfg, &self.saves_root, plat, SyncDirection::PushOnly) {
            Ok(s) => {
                if s.uploaded > 0 {
                    self.set_notice(format!("云存档已上传 ({} 个文件)", s.uploaded));
                }
                if !s.errors.is_empty() {
                    eprintln!("FluxUI cloud post_exit warning: {}", s.errors.join("; "));
                }
            }
            Err(err) => {
                eprintln!("FluxUI cloud post_exit offline/error: {err}");
                self.set_notice("云存档上传失败，已保留本地存档".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flux_core::{MediaType, PlatformCategory, RunnerKind};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;

    #[derive(Clone)]
    struct MockItem {
        is_dir: bool,
        data: Vec<u8>,
        mtime_http: String,
        etag: String,
    }

    struct MockWebDav {
        addr: String,
        stop: Arc<AtomicBool>,
        store: Arc<Mutex<HashMap<String, MockItem>>>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl MockWebDav {
        fn start() -> Self {
            let server = tiny_http::Server::http("127.0.0.1:0").expect("bind mock webdav");
            let addr = format!("http://{}", server.server_addr());
            let stop = Arc::new(AtomicBool::new(false));
            let store = Arc::new(Mutex::new(HashMap::<String, MockItem>::new()));
            let stop_c = stop.clone();
            let store_c = store.clone();

            let handle = thread::spawn(move || {
                while !stop_c.load(Ordering::Relaxed) {
                    let Ok(Some(mut req)) = server.recv_timeout(std::time::Duration::from_millis(30)) else {
                        continue;
                    };
                    let method = req.method().as_str().to_string();
                    let raw_url = req.url().split('?').next().unwrap_or("/").to_string();
                    let path = webdav::percent_decode(&raw_url);
                    let norm = path.trim_end_matches('/').to_string();

                    match method.as_str() {
                        "MKCOL" => {
                            store_c.lock().unwrap().insert(
                                norm,
                                MockItem {
                                    is_dir: true,
                                    data: Vec::new(),
                                    mtime_http: "Thu, 17 Dec 2026 12:00:00 GMT".into(),
                                    etag: "dir".into(),
                                },
                            );
                            let _ = req.respond(tiny_http::Response::from_string("").with_status_code(201));
                        }
                        "PUT" => {
                            let mut body = Vec::new();
                            let _ = req.as_reader().read_to_end(&mut body);
                            let etag = format!("etag-{}", body.len());
                            store_c.lock().unwrap().insert(
                                norm,
                                MockItem {
                                    is_dir: false,
                                    data: body,
                                    mtime_http: "Thu, 17 Dec 2026 12:00:00 GMT".into(),
                                    etag: etag.clone(),
                                },
                            );
                            let resp = tiny_http::Response::from_string("")
                                .with_status_code(201)
                                .with_header(
                                    tiny_http::Header::from_bytes("ETag", format!("\"{etag}\"")).unwrap(),
                                );
                            let _ = req.respond(resp);
                        }
                        "GET" => {
                            let guard = store_c.lock().unwrap();
                            if let Some(item) = guard.get(&norm) {
                                let resp = tiny_http::Response::from_data(item.data.clone())
                                    .with_status_code(200);
                                let _ = req.respond(resp);
                            } else {
                                let _ = req.respond(tiny_http::Response::from_string("Not Found").with_status_code(404));
                            }
                        }
                        "PROPFIND" => {
                            let guard = store_c.lock().unwrap();
                            if !norm.is_empty() && !guard.contains_key(&norm) {
                                let _ = req.respond(tiny_http::Response::from_string("Not Found").with_status_code(404));
                                continue;
                            }
                            let prefix = if norm.is_empty() {
                                "/".to_string()
                            } else {
                                format!("{norm}/")
                            };
                            let mut xml = String::from(r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:">"#);
                            xml.push_str(&format!(
                                "<d:response><d:href>{norm}/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
                            ));
                            for (k, v) in guard.iter() {
                                if let Some(rest) = k.strip_prefix(&prefix) {
                                    if !rest.is_empty() && !rest.contains('/') {
                                        let rt = if v.is_dir {
                                            "<d:resourcetype><d:collection/></d:resourcetype>"
                                        } else {
                                            "<d:resourcetype/>"
                                        };
                                        xml.push_str(&format!(
                                            "<d:response><d:href>{k}{}</d:href><d:propstat><d:prop>{rt}<d:getcontentlength>{}</d:getcontentlength><d:getlastmodified>{}</d:getlastmodified><d:getetag>\"{}\"</d:getetag></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>",
                                            if v.is_dir { "/" } else { "" },
                                            v.data.len(),
                                            v.mtime_http,
                                            v.etag
                                        ));
                                    }
                                }
                            }
                            xml.push_str("</d:multistatus>");
                            let _ = req.respond(tiny_http::Response::from_string(xml).with_status_code(207));
                        }
                        _ => {
                            let _ = req.respond(tiny_http::Response::from_string("").with_status_code(405));
                        }
                    }
                }
            });

            Self {
                addr,
                stop,
                store,
                handle: Some(handle),
            }
        }
    }

    impl Drop for MockWebDav {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    fn sample_gba() -> PlatformDef {
        PlatformDef {
            id: "gba".into(),
            name: "Game Boy Advance".into(),
            category: PlatformCategory::Handheld,
            media_type: MediaType::Cart,
            theme_color: "#38BDF8".into(),
            led_color: "blue".into(),
            rom_dir: "GBA".into(),
            extensions: vec!["gba".into()],
            runner: RunnerKind::Retroarch,
            core: "mgba_libretro.so".into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            wayland: false,
            save_rule: None,
        }
    }

    #[test]
    fn webdav_sync_lifecycle_backup_recursive_and_offline_hook() {
        let srv = MockWebDav::start();
        let root = std::env::temp_dir().join(format!("fluxui_cloud_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let saves_root = root.join("Saves");
        let gba_dir = saves_root.join("gba");
        fs::create_dir_all(&gba_dir).unwrap();

        let srm_path = gba_dir.join("pokemon.srm");
        fs::write(&srm_path, b"LOCAL_V1").unwrap();
        // Thumbnail .state0.png MUST be excluded even if sync_states=true
        fs::write(gba_dir.join("pokemon.state0.png"), b"PNG_THUMB").unwrap();

        let cfg = CloudSyncConfig {
            enabled: true,
            provider: "webdav".into(),
            endpoint: srv.addr.clone(),
            remote_root: "FluxUI/Saves".into(),
            username: "u".into(),
            password: "secret".into(),
            timeout_secs: 2,
            sync_states: true,
            auto_sync_on_launch: true,
            auto_sync_on_exit: true,
        };

        let gba = sample_gba();

        // 1. First upload (skips .state0.png)
        let s1 = sync_platform(&cfg, &saves_root, &gba, SyncDirection::Both).unwrap();
        assert_eq!(s1.uploaded, 1);
        assert_eq!(s1.downloaded, 0);
        assert!(s1.errors.is_empty());
        assert!(!srv.store.lock().unwrap().contains_key("/FluxUI/Saves/gba/pokemon.state0.png"));

        // 2. No changes -> manifest skip
        let s2 = sync_platform(&cfg, &saves_root, &gba, SyncDirection::Both).unwrap();
        assert_eq!(s2.uploaded, 0);
        assert_eq!(s2.downloaded, 0);
        assert_eq!(s2.skipped, 1);

        // 3. Remote newer -> pulls and creates .cloud_backup
        {
            let mut guard = srv.store.lock().unwrap();
            let item = guard.get_mut("/FluxUI/Saves/gba/pokemon.srm").unwrap();
            item.data = b"REMOTE_V2".to_vec();
            item.etag = "etag-remote-v2".into();
            item.mtime_http = "Fri, 18 Dec 2026 12:00:00 GMT".into();
        }
        let s3 = sync_platform(&cfg, &saves_root, &gba, SyncDirection::Both).unwrap();
        assert_eq!(s3.downloaded, 1);
        assert_eq!(s3.backups, 1);
        assert_eq!(fs::read(&srm_path).unwrap(), b"REMOTE_V2");
        let backup_dir = saves_root.join(".cloud_backup").join("gba");
        assert!(fs::read_dir(&backup_dir).unwrap().count() == 1);

        // 4. Local newer -> pushes
        fs::write(&srm_path, b"LOCAL_V3_UPDATED").unwrap();
        let s4 = sync_platform(&cfg, &saves_root, &gba, SyncDirection::Both).unwrap();
        assert_eq!(s4.uploaded, 1);
        assert_eq!(
            srv.store.lock().unwrap().get("/FluxUI/Saves/gba/pokemon.srm").unwrap().data,
            b"LOCAL_V3_UPDATED"
        );

        // 5. Recursive PlatformSaveRule (e.g. PPSSPP PSP/SAVEDATA)
        let mut psp = sample_gba();
        psp.id = "psp".into();
        psp.save_rule = Some(PlatformSaveRule {
            save_subdir: Some("psp".into()),
            extensions: vec!["bin".into()],
            recursive: true,
            remote_namespace: Some("psp".into()),
        });
        let psp_nested = saves_root.join("psp/PSP/SAVEDATA/ULUS10000");
        fs::create_dir_all(&psp_nested).unwrap();
        fs::write(psp_nested.join("DATA.BIN"), b"PSP_SAVE").unwrap();
        let s5 = sync_platform(&cfg, &saves_root, &psp, SyncDirection::Both).unwrap();
        assert_eq!(s5.uploaded, 1);
        assert!(srv.store.lock().unwrap().contains_key("/FluxUI/Saves/psp/PSP/SAVEDATA/ULUS10000/DATA.BIN"));

        // 6. Offline/unreachable endpoint never blocks CloudLaunchHook::pre_launch
        let mut offline_cfg = cfg.clone();
        offline_cfg.endpoint = "http://127.0.0.1:1".into();
        offline_cfg.timeout_secs = 1;
        let cfg_path = root.join("cloud_sync.toml");
        offline_cfg.save(&cfg_path).unwrap();
        let hook = CloudLaunchHook::new(
            cfg_path,
            saves_root.clone(),
            PlatformCatalog { platforms: vec![gba] },
        );
        let plan = LaunchPlan {
            platform_id: "gba".into(),
            game_title: "Pokemon".into(),
            led_color: "blue".into(),
            command: flux_core::LaunchCommand {
                program: PathBuf::from("retroarch"),
                args: vec![],
                env: BTreeMap::new(),
            },
        };
        assert!(hook.pre_launch(&plan).is_ok());
        assert!(hook.take_last_notice().is_some());

        let _ = fs::remove_dir_all(&root);
    }
}
