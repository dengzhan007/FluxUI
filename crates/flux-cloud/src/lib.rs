//! 全平台多云 WebDAV / LinkSave CLI 云存档同步与冲突保护 (`crates/flux-cloud`)
//!
//! - 纯 Rust `ureq` (`rustls` + `webpki-roots`)，零 `openssl-sys` 依赖
//! - 支持多云端配置档 (`profiles` + `active_profile_id`)：
//!   - `webdav`：内置轻量原生 WebDAV 同步（零外部依赖，支持 ROM SHA-256 跨路径/跨文件名存档映射）
//!   - `linksave`：通过 `luguiyi/LinkSave` 官方 CLI (`--json` NDJSON `linksave/v1`) 适配，完整支持 `linksave-server` HTTP / WebDAV / S3 与 `linkSlot` 跨前端互通
//! - 双向冲突检测 + `.conflict` 自动安全备份 + `.flux_sync_conflicts.json` 持久化与可视化解决接口
//! - 增量清单 `.flux_sync_manifest.json` + 覆盖前强制备份 `.cloud_backup/`（保留最近 5 份）

pub mod crypto;
pub mod linksave;
pub mod webdav;

pub use crate::linksave::{LinkSaveProbe, probe_linksave};

use crate::crypto::{Sha256, now_backup_stamp, sha256_file};
use crate::webdav::{RemoteEntry, WebDavClient};
use flux_core::{
    LaunchHook, LaunchPlan, PlatformCatalog, PlatformDef, PlatformSaveRule, scan_platform,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const DEFAULT_SAVE_EXTENSIONS: &[&str] = &[
    "srm", "sav", "mcr", "mcd", "eep", "sra", "fla", "rtc", "dsv", "nv", "hi",
];
const MAX_BACKUPS_PER_FILE: usize = 5;
const MANIFEST_FILENAME: &str = ".flux_sync_manifest.json";
const CONFLICTS_FILENAME: &str = ".flux_sync_conflicts.json";
const ROM_IDENTITIES_FILENAME: &str = ".flux_rom_identities.json";
const BACKUP_DIR_NAME: &str = ".cloud_backup";
const BY_SHA256_DIR: &str = "by_sha256";
const FULL_HASH_MAX_BYTES: u64 = 128 * 1024 * 1024;
const PARTIAL_HASH_WINDOW: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudProfile {
    pub id: String,
    pub name: String,
    /// Supported values: `"webdav"` (native) | `"linksave"` (LinkSave CLI adapter)
    pub provider: String,
    pub endpoint: String,
    pub remote_root: String,
    pub username: String,
    pub password: String,
    pub timeout_secs: u64,
    /// LinkSave storage backend kind: `"http"` (linksave-server) | `"webdav"` | `"s3"`
    pub linksave_kind: String,
    /// Optional LinkSave `app` namespace (empty = default `"linksave"`, set `"linkSlot"` for linkSlot interop)
    pub linksave_app: String,
    pub s3_bucket: String,
    pub s3_region: String,
    pub s3_access_key: String,
    pub s3_secret_key: String,
    pub s3_path_style: String,
}

impl Default for CloudProfile {
    fn default() -> Self {
        Self {
            id: "default".to_string(),
            name: "默认 WebDAV".to_string(),
            provider: "webdav".to_string(),
            endpoint: String::new(),
            remote_root: "FluxUI/Saves".to_string(),
            username: String::new(),
            password: String::new(),
            timeout_secs: 4,
            linksave_kind: "http".to_string(),
            linksave_app: String::new(),
            s3_bucket: String::new(),
            s3_region: "auto".to_string(),
            s3_access_key: String::new(),
            s3_secret_key: String::new(),
            s3_path_style: "auto".to_string(),
        }
    }
}

/// Sanitized profile view returned by Web API (never exposes `password` or `s3_secret_key`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudProfileView {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub endpoint: String,
    pub remote_root: String,
    pub username: String,
    pub has_password: bool,
    pub timeout_secs: u64,
    pub linksave_kind: String,
    pub linksave_app: String,
    pub s3_bucket: String,
    pub s3_region: String,
    pub s3_access_key: String,
    pub has_s3_secret: bool,
    pub s3_path_style: String,
}

impl From<&CloudProfile> for CloudProfileView {
    fn from(p: &CloudProfile) -> Self {
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            provider: p.provider.clone(),
            endpoint: p.endpoint.clone(),
            remote_root: p.remote_root.clone(),
            username: p.username.clone(),
            has_password: !p.password.is_empty(),
            timeout_secs: p.timeout_secs,
            linksave_kind: p.linksave_kind.clone(),
            linksave_app: p.linksave_app.clone(),
            s3_bucket: p.s3_bucket.clone(),
            s3_region: p.s3_region.clone(),
            s3_access_key: p.s3_access_key.clone(),
            has_s3_secret: !p.s3_secret_key.is_empty(),
            s3_path_style: p.s3_path_style.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudProfileUpsert {
    pub id: Option<String>,
    pub name: Option<String>,
    pub provider: Option<String>,
    pub endpoint: Option<String>,
    pub remote_root: Option<String>,
    pub username: Option<String>,
    /// Empty string or `None` preserves existing password when updating.
    pub password: Option<String>,
    pub timeout_secs: Option<u64>,
    pub linksave_kind: Option<String>,
    pub linksave_app: Option<String>,
    pub s3_bucket: Option<String>,
    pub s3_region: Option<String>,
    pub s3_access_key: Option<String>,
    /// Empty string or `None` preserves existing S3 secret when updating.
    pub s3_secret_key: Option<String>,
    pub s3_path_style: Option<String>,
    pub activate: Option<bool>,
}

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
    /// Enable cross-path / cross-filename save linking via ROM SHA-256 identity.
    pub rom_sha256_identity: bool,
    /// Active profile ID in `profiles`.
    pub active_profile_id: String,
    /// Multi-cloud profile list (WebDAV / LinkSave).
    pub profiles: Vec<CloudProfile>,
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
            rom_sha256_identity: true,
            active_profile_id: String::new(),
            profiles: Vec::new(),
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
    pub rom_sha256_identity: bool,
    pub active_profile_id: String,
    pub profiles: Vec<CloudProfileView>,
}

impl From<&CloudSyncConfig> for CloudSyncConfigView {
    fn from(c: &CloudSyncConfig) -> Self {
        let mut normalized = c.clone();
        normalized.ensure_profiles();
        let active = normalized.active_profile();
        Self {
            enabled: normalized.enabled,
            provider: active.provider,
            endpoint: active.endpoint,
            remote_root: active.remote_root,
            username: active.username,
            has_password: !active.password.is_empty(),
            timeout_secs: active.timeout_secs,
            sync_states: normalized.sync_states,
            auto_sync_on_launch: normalized.auto_sync_on_launch,
            auto_sync_on_exit: normalized.auto_sync_on_exit,
            rom_sha256_identity: normalized.rom_sha256_identity,
            active_profile_id: normalized.active_profile_id,
            profiles: normalized
                .profiles
                .iter()
                .map(CloudProfileView::from)
                .collect(),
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
    pub rom_sha256_identity: Option<bool>,
    pub active_profile_id: Option<String>,
}

fn normalize_provider(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "linksave" | "link_save" => "linksave".to_string(),
        _ => "webdav".to_string(),
    }
}

fn sanitize_profile_id(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else if (ch.is_whitespace() || ch == '.') && !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

impl CloudSyncConfig {
    pub fn load(path: &Path) -> Self {
        let mut cfg = fs::read_to_string(path)
            .ok()
            .and_then(|raw| toml::from_str::<Self>(&raw).ok())
            .unwrap_or_default();
        cfg.ensure_profiles();
        cfg
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let mut to_save = self.clone();
        to_save.ensure_profiles();
        to_save.sync_top_level_from_active();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create cloud config dir {}: {e}", parent.display()))?;
        }
        let raw = toml::to_string_pretty(&to_save)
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

    /// Migrate legacy single-cloud fields into `profiles` if needed, and keep `active_profile_id` valid.
    pub fn ensure_profiles(&mut self) {
        if self.profiles.is_empty() && !self.endpoint.trim().is_empty() {
            let provider = normalize_provider(&self.provider);
            let name = if provider == "linksave" {
                "默认 LinkSave".to_string()
            } else {
                "默认 WebDAV".to_string()
            };
            self.profiles.push(CloudProfile {
                id: "default".to_string(),
                name,
                provider,
                endpoint: self.endpoint.trim().to_string(),
                remote_root: if self.remote_root.trim().is_empty() {
                    "FluxUI/Saves".to_string()
                } else {
                    self.remote_root.trim().trim_matches('/').to_string()
                },
                username: self.username.trim().to_string(),
                password: self.password.clone(),
                timeout_secs: self.timeout_secs.clamp(1, 30),
                ..CloudProfile::default()
            });
            self.active_profile_id = "default".to_string();
        }
        if !self.profiles.is_empty()
            && !self
                .profiles
                .iter()
                .any(|p| p.id == self.active_profile_id)
        {
            self.active_profile_id = self.profiles[0].id.clone();
        }
    }

    /// Mirror the active profile back into legacy top-level fields.
    pub fn sync_top_level_from_active(&mut self) {
        let active = self.active_profile();
        self.provider = active.provider;
        self.endpoint = active.endpoint;
        self.remote_root = active.remote_root;
        self.username = active.username;
        self.password = active.password;
        self.timeout_secs = active.timeout_secs;
    }

    /// Return the currently active `CloudProfile` (synthesizing from legacy top-level fields if `profiles` is empty).
    pub fn active_profile(&self) -> CloudProfile {
        if let Some(p) = self
            .profiles
            .iter()
            .find(|p| p.id == self.active_profile_id)
            .or_else(|| self.profiles.first())
        {
            return p.clone();
        }
        CloudProfile {
            id: "default".to_string(),
            name: "默认 WebDAV".to_string(),
            provider: normalize_provider(&self.provider),
            endpoint: self.endpoint.trim().to_string(),
            remote_root: if self.remote_root.trim().is_empty() {
                "FluxUI/Saves".to_string()
            } else {
                self.remote_root.trim().trim_matches('/').to_string()
            },
            username: self.username.trim().to_string(),
            password: self.password.clone(),
            timeout_secs: self.timeout_secs.clamp(1, 30),
            ..CloudProfile::default()
        }
    }

    pub fn apply_update(&mut self, upd: CloudSyncConfigUpdate) {
        self.ensure_profiles();
        if let Some(v) = upd.enabled {
            self.enabled = v;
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
        if let Some(v) = upd.rom_sha256_identity {
            self.rom_sha256_identity = v;
        }
        if let Some(ref pid) = upd.active_profile_id {
            let trimmed = pid.trim();
            if self.profiles.iter().any(|p| p.id == trimmed) {
                self.active_profile_id = trimmed.to_string();
            }
        }

        let has_conn_update = upd.provider.is_some()
            || upd.endpoint.is_some()
            || upd.remote_root.is_some()
            || upd.username.is_some()
            || upd.password.is_some()
            || upd.timeout_secs.is_some();

        if has_conn_update {
            if self.profiles.is_empty() {
                let mut p = self.active_profile();
                p.id = "default".to_string();
                self.profiles.push(p);
                self.active_profile_id = "default".to_string();
            }
            if let Some(active) = self
                .profiles
                .iter_mut()
                .find(|p| p.id == self.active_profile_id)
            {
                if let Some(v) = upd.provider {
                    active.provider = normalize_provider(&v);
                }
                if let Some(v) = upd.endpoint {
                    active.endpoint = v.trim().to_string();
                }
                if let Some(v) = upd.remote_root {
                    let t = v.trim().trim_matches('/');
                    if !t.is_empty() {
                        active.remote_root = t.to_string();
                    }
                }
                if let Some(v) = upd.username {
                    active.username = v.trim().to_string();
                }
                if let Some(v) = upd.password {
                    if !v.is_empty() {
                        active.password = v;
                    }
                }
                if let Some(v) = upd.timeout_secs {
                    active.timeout_secs = v.clamp(1, 30);
                }
            }
        }
        self.sync_top_level_from_active();
    }

    pub fn upsert_profile(&mut self, upsert: CloudProfileUpsert) -> Result<CloudProfile, String> {
        self.ensure_profiles();
        let requested_id = upsert
            .id
            .as_deref()
            .map(sanitize_profile_id)
            .filter(|s| !s.is_empty());

        if let Some(ref id) = requested_id {
            if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == *id) {
                if let Some(name) = upsert.name {
                    let t = name.trim();
                    if !t.is_empty() {
                        existing.name = t.to_string();
                    }
                }
                if let Some(prov) = upsert.provider {
                    existing.provider = normalize_provider(&prov);
                }
                if let Some(ep) = upsert.endpoint {
                    existing.endpoint = ep.trim().to_string();
                }
                if let Some(rr) = upsert.remote_root {
                    let t = rr.trim().trim_matches('/');
                    if !t.is_empty() {
                        existing.remote_root = t.to_string();
                    }
                }
                if let Some(u) = upsert.username {
                    existing.username = u.trim().to_string();
                }
                if let Some(pw) = upsert.password {
                    if !pw.is_empty() {
                        existing.password = pw;
                    }
                }
                if let Some(to) = upsert.timeout_secs {
                    existing.timeout_secs = to.clamp(1, 30);
                }
                if let Some(lk) = upsert.linksave_kind {
                    existing.linksave_kind = linksave::normalize_linksave_kind(&lk).to_string();
                }
                if let Some(la) = upsert.linksave_app {
                    existing.linksave_app = la.trim().to_string();
                }
                if let Some(b) = upsert.s3_bucket {
                    existing.s3_bucket = b.trim().to_string();
                }
                if let Some(r) = upsert.s3_region {
                    let t = r.trim();
                    if !t.is_empty() {
                        existing.s3_region = t.to_string();
                    }
                }
                if let Some(ak) = upsert.s3_access_key {
                    existing.s3_access_key = ak.trim().to_string();
                }
                if let Some(sk) = upsert.s3_secret_key {
                    if !sk.is_empty() {
                        existing.s3_secret_key = sk;
                    }
                }
                if let Some(ps) = upsert.s3_path_style {
                    let t = ps.trim().to_ascii_lowercase();
                    if matches!(t.as_str(), "auto" | "on" | "off") {
                        existing.s3_path_style = t;
                    }
                }
                let updated = existing.clone();
                if upsert.activate.unwrap_or(false) {
                    self.active_profile_id = updated.id.clone();
                }
                self.sync_top_level_from_active();
                return Ok(updated);
            }
        }

        let endpoint = upsert.endpoint.unwrap_or_default().trim().to_string();
        if endpoint.is_empty() {
            return Err("云端服务器地址 (endpoint) 不能为空".to_string());
        }
        let provider = normalize_provider(upsert.provider.as_deref().unwrap_or("webdav"));
        let name = upsert
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                if provider == "linksave" {
                    format!("LinkSave #{}", self.profiles.len() + 1)
                } else {
                    format!("WebDAV #{}", self.profiles.len() + 1)
                }
            });

        let base_id = requested_id
            .or_else(|| {
                let slug = sanitize_profile_id(&name);
                (!slug.is_empty()).then_some(slug)
            })
            .unwrap_or_else(|| format!("{provider}-{}", self.profiles.len() + 1));

        let mut final_id = base_id.clone();
        let mut suffix = 2usize;
        while self.profiles.iter().any(|p| p.id == final_id) {
            final_id = format!("{base_id}-{suffix}");
            suffix += 1;
        }

        let default_root = if provider == "linksave" {
            "linkSlot"
        } else {
            "FluxUI/Saves"
        };
        let remote_root = upsert
            .remote_root
            .as_deref()
            .map(|s| s.trim().trim_matches('/'))
            .filter(|s| !s.is_empty())
            .unwrap_or(default_root)
            .to_string();

        let linksave_kind = linksave::normalize_linksave_kind(
            upsert.linksave_kind.as_deref().unwrap_or("http"),
        )
        .to_string();
        let s3_path_style = match upsert
            .s3_path_style
            .as_deref()
            .unwrap_or("auto")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "on" => "on".to_string(),
            "off" => "off".to_string(),
            _ => "auto".to_string(),
        };

        let profile = CloudProfile {
            id: final_id.clone(),
            name,
            provider,
            endpoint,
            remote_root,
            username: upsert.username.unwrap_or_default().trim().to_string(),
            password: upsert.password.unwrap_or_default(),
            timeout_secs: upsert.timeout_secs.unwrap_or(4).clamp(1, 30),
            linksave_kind,
            linksave_app: upsert.linksave_app.unwrap_or_default().trim().to_string(),
            s3_bucket: upsert.s3_bucket.unwrap_or_default().trim().to_string(),
            s3_region: upsert
                .s3_region
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("auto")
                .to_string(),
            s3_access_key: upsert.s3_access_key.unwrap_or_default().trim().to_string(),
            s3_secret_key: upsert.s3_secret_key.unwrap_or_default(),
            s3_path_style,
        };
        let should_activate = self.profiles.is_empty() || upsert.activate.unwrap_or(false);
        self.profiles.push(profile.clone());
        if should_activate {
            self.active_profile_id = final_id;
        }
        self.sync_top_level_from_active();
        Ok(profile)
    }

    pub fn delete_profile(&mut self, id: &str) -> Result<(), String> {
        self.ensure_profiles();
        let before = self.profiles.len();
        self.profiles.retain(|p| p.id != id);
        if self.profiles.len() == before {
            return Err(format!("未找到云配置: {id}"));
        }
        if self.active_profile_id == id {
            self.active_profile_id = self
                .profiles
                .first()
                .map(|p| p.id.clone())
                .unwrap_or_default();
        }
        if self.profiles.is_empty() {
            self.endpoint.clear();
            self.username.clear();
            self.password.clear();
        } else {
            self.sync_top_level_from_active();
        }
        Ok(())
    }

    pub fn activate_profile(&mut self, id: &str) -> Result<CloudProfile, String> {
        self.ensure_profiles();
        let Some(p) = self.profiles.iter().find(|p| p.id == id).cloned() else {
            return Err(format!("未找到云配置: {id}"));
        };
        self.active_profile_id = p.id.clone();
        self.sync_top_level_from_active();
        Ok(p)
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

fn manifest_key_for(profile_id: &str, namespace: &str, canonical_key: &str) -> String {
    if profile_id.is_empty() || profile_id == "default" {
        format!("{namespace}/{canonical_key}")
    } else {
        format!("{profile_id}::{namespace}/{canonical_key}")
    }
}

// ---------------------------------------------------------------------------
// ROM SHA-256 Identity Cache (cross-path / cross-filename save linking)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedRomHash {
    pub size: u64,
    pub mtime: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RomIdentityCache {
    pub entries: BTreeMap<String, CachedRomHash>,
}

impl RomIdentityCache {
    pub fn load(saves_root: &Path) -> Self {
        let path = saves_root.join(ROM_IDENTITIES_FILENAME);
        fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, saves_root: &Path) -> Result<(), String> {
        fs::create_dir_all(saves_root)
            .map_err(|e| format!("failed to create saves root {}: {e}", saves_root.display()))?;
        let path = saves_root.join(ROM_IDENTITIES_FILENAME);
        let tmp = saves_root.join(format!("{ROM_IDENTITIES_FILENAME}.tmp"));
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize rom identity cache: {e}"))?;
        fs::write(&tmp, json).map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, &path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("failed to rename {}: {e}", path.display())
        })
    }

    pub fn rom_sha256(&mut self, rom_path: &Path) -> Option<String> {
        let (mtime, size) = file_mtime_and_size(rom_path)?;
        let key = rom_path.to_string_lossy().into_owned();
        if let Some(hit) = self.entries.get(&key) {
            if hit.size == size && hit.mtime == mtime && !hit.sha256.is_empty() {
                return Some(hit.sha256.clone());
            }
        }
        let hash = compute_rom_identity_sha256(rom_path, size)?;
        self.entries.insert(
            key,
            CachedRomHash {
                size,
                mtime,
                sha256: hash.clone(),
            },
        );
        Some(hash)
    }
}

/// Compute a deterministic SHA-256 identity for a ROM file.
/// Files `<= 128 MiB` are hashed in full; larger disc images hash first 4 MiB + last 4 MiB + file size.
pub fn compute_rom_identity_sha256(path: &Path, size: u64) -> Option<String> {
    if size <= FULL_HASH_MAX_BYTES {
        return sha256_file(path).ok();
    }
    let mut f = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];

    let mut remaining = PARTIAL_HASH_WINDOW as u64;
    while remaining > 0 {
        let to_read = remaining.min(buf.len() as u64) as usize;
        let n = f.read(&mut buf[..to_read]).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        remaining -= n as u64;
    }

    if size > PARTIAL_HASH_WINDOW as u64 {
        let tail_start = size.saturating_sub(PARTIAL_HASH_WINDOW as u64);
        f.seek(SeekFrom::Start(tail_start)).ok()?;
        let mut tail_rem = PARTIAL_HASH_WINDOW as u64;
        while tail_rem > 0 {
            let to_read = tail_rem.min(buf.len() as u64) as usize;
            let n = f.read(&mut buf[..to_read]).ok()?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            tail_rem -= n as u64;
        }
    }
    hasher.update(&size.to_le_bytes());
    Some(hasher.finalize_hex())
}

// ---------------------------------------------------------------------------
// Bidirectional Conflict Store & `.conflict` Safety Backups
// ---------------------------------------------------------------------------

fn default_backend_webdav() -> String {
    "webdav".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncConflict {
    pub id: String,
    pub profile_id: String,
    pub platform_id: String,
    pub remote_namespace: String,
    pub rel_path: String,
    pub remote_path: String,
    pub local_path: String,
    pub conflict_backup_path: String,
    pub local_size: u64,
    pub local_mtime: u64,
    pub local_sha256: String,
    pub remote_size: u64,
    pub remote_mtime: Option<u64>,
    pub remote_etag: Option<String>,
    pub remote_sha256: String,
    pub rom_sha256: Option<String>,
    pub detected_at: u64,
    #[serde(default = "default_backend_webdav")]
    pub backend: String,
    #[serde(default)]
    pub game_name: Option<String>,
    #[serde(default)]
    pub rom_path: Option<String>,
    #[serde(default)]
    pub conflict_units: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConflictStore {
    pub conflicts: Vec<SyncConflict>,
}

impl ConflictStore {
    pub fn load(saves_root: &Path) -> Self {
        let path = saves_root.join(CONFLICTS_FILENAME);
        fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, saves_root: &Path) -> Result<(), String> {
        fs::create_dir_all(saves_root)
            .map_err(|e| format!("failed to create saves root {}: {e}", saves_root.display()))?;
        let path = saves_root.join(CONFLICTS_FILENAME);
        let tmp = saves_root.join(format!("{CONFLICTS_FILENAME}.tmp"));
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize conflict store: {e}"))?;
        fs::write(&tmp, json).map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, &path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("failed to rename {}: {e}", path.display())
        })
    }

    pub fn upsert(&mut self, item: SyncConflict) {
        if let Some(slot) = self
            .conflicts
            .iter_mut()
            .find(|c| c.profile_id == item.profile_id && c.local_path == item.local_path)
        {
            *slot = item;
        } else {
            self.conflicts.push(item);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictResolution {
    KeepLocal,
    KeepRemote,
    KeepBoth,
}

pub(crate) fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn make_conflict_backup_path(local_path: &Path) -> PathBuf {
    let stamp = now_backup_stamp();
    let parent = local_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = local_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("save");
    let ext = local_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("bin");
    parent.join(format!("{stem}.{stamp}.{ext}.conflict"))
}

pub fn list_conflicts(saves_root: &Path) -> Vec<SyncConflict> {
    ConflictStore::load(saves_root).conflicts
}

pub fn resolve_conflict(
    cfg: &CloudSyncConfig,
    saves_root: &Path,
    conflict_id: &str,
    resolution: ConflictResolution,
) -> Result<SyncConflict, String> {
    let mut store = ConflictStore::load(saves_root);
    let Some(pos) = store.conflicts.iter().position(|c| c.id == conflict_id) else {
        return Err(format!("未找到冲突记录: {conflict_id}"));
    };
    let conflict = store.conflicts[pos].clone();

    let mut cfg_norm = cfg.clone();
    cfg_norm.ensure_profiles();
    let profile = cfg_norm
        .profiles
        .iter()
        .find(|p| p.id == conflict.profile_id)
        .cloned()
        .unwrap_or_else(|| cfg_norm.active_profile());

    if conflict.backend == "linksave" || profile.provider == "linksave" {
        linksave::resolve_conflict_via_linksave(&profile, saves_root, &conflict, resolution)?;
        store.conflicts.remove(pos);
        store.save(saves_root)?;
        return Ok(conflict);
    }

    if profile.endpoint.trim().is_empty() {
        return Err("云端服务器地址为空，无法完成冲突解决".to_string());
    }

    let client = WebDavClient::new(
        &profile.endpoint,
        &profile.username,
        &profile.password,
        profile.timeout_secs,
    );
    let local_path = PathBuf::from(&conflict.local_path);
    let backup_conflict_path = PathBuf::from(&conflict.conflict_backup_path);
    let mut manifest = SyncManifest::load(saves_root);

    let canonical_key = if let Some(ref rom_sha) = conflict.rom_sha256 {
        let suffix = conflict
            .remote_path
            .rsplit('/')
            .next()
            .unwrap_or(&conflict.rel_path);
        format!("{BY_SHA256_DIR}/{rom_sha}/{suffix}")
    } else {
        conflict.rel_path.clone()
    };
    let mkey = manifest_key_for(&profile.id, &conflict.remote_namespace, &canonical_key);

    match resolution {
        ConflictResolution::KeepLocal => {
            if !local_path.is_file() {
                return Err(format!("本地存档不存在: {}", local_path.display()));
            }
            if let Some((parent_remote, _)) = conflict.remote_path.rsplit_once('/') {
                let _ = client.mkcol_recursive(parent_remote);
            }
            let etag = client.put_file(&conflict.remote_path, &local_path)?;
            let (mtime, size) = file_mtime_and_size(&local_path).unwrap_or((0, 0));
            let sha256 = sha256_file(&local_path).unwrap_or_default();
            manifest.entries.insert(
                mkey,
                SyncManifestEntry {
                    local_mtime: mtime,
                    local_size: size,
                    remote_etag: etag,
                    sha256,
                },
            );
            if backup_conflict_path.is_file() {
                let _ = fs::remove_file(&backup_conflict_path);
            }
        }
        ConflictResolution::KeepRemote => {
            if local_path.is_file() {
                let _ = backup_before_overwrite(saves_root, &conflict.platform_id, &local_path);
            }
            if backup_conflict_path.is_file() {
                if let Some(parent) = local_path.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                fs::copy(&backup_conflict_path, &local_path)
                    .map_err(|e| format!("恢复云端冲突副本失败: {e}"))?;
                let _ = fs::remove_file(&backup_conflict_path);
            } else {
                client.get_file_atomic(&conflict.remote_path, &local_path)?;
            }
            let (mtime, size) = file_mtime_and_size(&local_path).unwrap_or((0, conflict.remote_size));
            let sha256 = sha256_file(&local_path).unwrap_or_default();
            manifest.entries.insert(
                mkey,
                SyncManifestEntry {
                    local_mtime: mtime,
                    local_size: size,
                    remote_etag: conflict.remote_etag.clone(),
                    sha256,
                },
            );
        }
        ConflictResolution::KeepBoth => {
            // Preserve the `.conflict` file on disk alongside the local save, and upload local so sync converges cleanly.
            if local_path.is_file() {
                if let Some((parent_remote, _)) = conflict.remote_path.rsplit_once('/') {
                    let _ = client.mkcol_recursive(parent_remote);
                }
                let etag = client.put_file(&conflict.remote_path, &local_path)?;
                let (mtime, size) = file_mtime_and_size(&local_path).unwrap_or((0, 0));
                let sha256 = sha256_file(&local_path).unwrap_or_default();
                manifest.entries.insert(
                    mkey,
                    SyncManifestEntry {
                        local_mtime: mtime,
                        local_size: size,
                        remote_etag: etag,
                        sha256,
                    },
                );
            }
        }
    }

    manifest.save(saves_root)?;
    store.conflicts.remove(pos);
    store.save(saves_root)?;
    Ok(conflict)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncSummary {
    pub uploaded: usize,
    pub downloaded: usize,
    pub skipped: usize,
    pub backups: usize,
    #[serde(default)]
    pub conflicts: usize,
    #[serde(default)]
    pub sha256_matched: usize,
    pub errors: Vec<String>,
}

impl SyncSummary {
    pub fn merge(&mut self, other: SyncSummary) {
        self.uploaded += other.uploaded;
        self.downloaded += other.downloaded;
        self.skipped += other.skipped;
        self.backups += other.backups;
        self.conflicts += other.conflicts;
        self.sha256_matched += other.sha256_matched;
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
    let profile = cfg.active_profile();
    test_profile_connection_in(&profile, &std::env::temp_dir())
}

pub fn test_webdav_connection_in(cfg: &CloudSyncConfig, saves_root: &Path) -> Result<usize, String> {
    let profile = cfg.active_profile();
    test_profile_connection_in(&profile, saves_root)
}

pub fn test_profile_connection(profile: &CloudProfile) -> Result<usize, String> {
    test_profile_connection_in(profile, &std::env::temp_dir())
}

pub fn test_profile_connection_in(profile: &CloudProfile, saves_root: &Path) -> Result<usize, String> {
    if profile.provider == "linksave" {
        return linksave::test_linksave_profile(profile, saves_root);
    }
    if profile.endpoint.trim().is_empty() {
        return Err("WebDAV / LinkSave 服务器地址不能为空".to_string());
    }
    let client = WebDavClient::new(
        &profile.endpoint,
        &profile.username,
        &profile.password,
        profile.timeout_secs,
    );
    client.test_connection(&profile.remote_root)
}

pub fn is_syncable_save_file(path: &Path, rule: Option<&PlatformSaveRule>, sync_states: bool) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let lower_name = name.to_ascii_lowercase();
    // Never sync thumbnails, temp files, conflict backups, manifest, or backup artifacts
    if lower_name.ends_with(".png")
        || lower_name.ends_with(".tmp")
        || lower_name.ends_with(".uploading")
        || lower_name.ends_with(".conflict")
        || lower_name == MANIFEST_FILENAME
        || lower_name == CONFLICTS_FILENAME
        || lower_name == ROM_IDENTITIES_FILENAME
    {
        return false;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if sync_states
        && (ext == "state"
            || (ext.starts_with("state") && ext[5..].chars().all(|c| c.is_ascii_digit())))
    {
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
        if rel_prefix.is_empty() && entry.is_dir && entry.name == BY_SHA256_DIR {
            continue;
        }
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

pub(crate) fn file_mtime_and_size(path: &Path) -> Option<(u64, u64)> {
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

#[allow(clippy::too_many_arguments)]
fn sync_single_item(
    client: &WebDavClient,
    profile_id: &str,
    platform_id: &str,
    namespace: &str,
    saves_root: &Path,
    rel_path: &str,
    manifest_key: String,
    local_path: &Path,
    local_exists: bool,
    remote_path: &str,
    remote_opt: Option<&RemoteEntry>,
    rom_sha256: Option<String>,
    direction: SyncDirection,
    manifest: &mut SyncManifest,
    conflicts: &mut ConflictStore,
    summary: &mut SyncSummary,
) {
    match (local_exists, remote_opt) {
        (true, None) => {
            if direction == SyncDirection::PullOnly {
                summary.skipped += 1;
                return;
            }
            if let Some((parent_remote, _)) = remote_path.rsplit_once('/') {
                let _ = client.mkcol_recursive(parent_remote);
            }
            match client.put_file(remote_path, local_path) {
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
        (false, Some(remote)) => {
            if direction == SyncDirection::PushOnly {
                summary.skipped += 1;
                return;
            }
            match client.get_file_atomic(remote_path, local_path) {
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
        }
        (true, Some(remote)) => {
            let (local_mtime, local_size) = file_mtime_and_size(local_path).unwrap_or((0, 0));
            let local_sha = sha256_file(local_path).unwrap_or_default();
            let prev = manifest.entries.get(&manifest_key);

            let local_changed = prev.is_none_or(|p| p.sha256 != local_sha);
            let remote_changed = prev.is_none_or(|p| match (&p.remote_etag, &remote.etag) {
                (Some(a), Some(b)) => a != b,
                _ => remote.mtime_unix.is_some_and(|rm| rm > p.local_mtime),
            });

            if !local_changed && !remote_changed {
                summary.skipped += 1;
                return;
            }

            if local_changed && remote_changed {
                // Bidirectional conflict check: download remote into a `.conflict` candidate and compare SHA-256.
                let conflict_path = make_conflict_backup_path(local_path);
                match client.get_file_atomic(remote_path, &conflict_path) {
                    Ok(remote_bytes) => {
                        let remote_sha = sha256_file(&conflict_path).unwrap_or_default();
                        if !remote_sha.is_empty() && remote_sha == local_sha {
                            // Identical content on both sides -> converge manifest cleanly without conflict.
                            let _ = fs::remove_file(&conflict_path);
                            manifest.entries.insert(
                                manifest_key,
                                SyncManifestEntry {
                                    local_mtime,
                                    local_size,
                                    remote_etag: remote.etag.clone(),
                                    sha256: local_sha,
                                },
                            );
                            summary.skipped += 1;
                        } else {
                            // True conflict: keep local intact, preserve remote as `.conflict`, record for user choice.
                            let cid = format!(
                                "{}-{}-{}",
                                platform_id,
                                now_backup_stamp(),
                                &remote_sha[..remote_sha.len().min(8)]
                            );
                            conflicts.upsert(SyncConflict {
                                id: cid,
                                profile_id: profile_id.to_string(),
                                platform_id: platform_id.to_string(),
                                remote_namespace: namespace.to_string(),
                                rel_path: rel_path.to_string(),
                                remote_path: remote_path.to_string(),
                                local_path: local_path.to_string_lossy().into_owned(),
                                conflict_backup_path: conflict_path.to_string_lossy().into_owned(),
                                local_size,
                                local_mtime,
                                local_sha256: local_sha,
                                remote_size: remote_bytes,
                                remote_mtime: remote.mtime_unix,
                                remote_etag: remote.etag.clone(),
                                remote_sha256: remote_sha,
                                rom_sha256,
                                detected_at: now_unix_secs(),
                                backend: "webdav".to_string(),
                                game_name: None,
                                rom_path: None,
                                conflict_units: Vec::new(),
                            });
                            summary.conflicts += 1;
                        }
                    }
                    Err(err) => summary.errors.push(err),
                }
                return;
            }

            if remote_changed {
                if direction == SyncDirection::PushOnly {
                    summary.skipped += 1;
                    return;
                }
                if let Err(err) = backup_before_overwrite(saves_root, platform_id, local_path) {
                    summary.errors.push(err);
                    return;
                }
                summary.backups += 1;
                match client.get_file_atomic(remote_path, local_path) {
                    Ok(_) => {
                        let (mtime, size) =
                            file_mtime_and_size(local_path).unwrap_or((0, remote.size));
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
                    return;
                }
                if let Some((parent_remote, _)) = remote_path.rsplit_once('/') {
                    let _ = client.mkcol_recursive(parent_remote);
                }
                match client.put_file(remote_path, local_path) {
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
        (false, None) => {}
    }
}

pub fn sync_platform(
    cfg: &CloudSyncConfig,
    saves_root: &Path,
    platform: &PlatformDef,
    direction: SyncDirection,
) -> Result<SyncSummary, String> {
    sync_platform_with_games(cfg, saves_root, None, platform, direction)
}

pub fn sync_platform_with_games(
    cfg: &CloudSyncConfig,
    saves_root: &Path,
    games_dir: Option<&Path>,
    platform: &PlatformDef,
    direction: SyncDirection,
) -> Result<SyncSummary, String> {
    let profile = cfg.active_profile();
    if !cfg.enabled || profile.endpoint.trim().is_empty() {
        return Ok(SyncSummary::default());
    }
    if profile.provider == "linksave" {
        return linksave::sync_platform_via_linksave(
            cfg,
            &profile,
            saves_root,
            games_dir,
            platform,
            direction,
        );
    }

    let rule = platform.save_rule.as_ref();
    let recursive = rule.is_some_and(|r| r.recursive);
    let subdir = rule
        .and_then(|r| r.save_subdir.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or(&platform.id);
    let namespace = rule
        .and_then(|r| r.remote_namespace.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or(&platform.id);

    let local_dir = saves_root.join(subdir);
    let remote_base = format!("{}/{}", profile.remote_root.trim_matches('/'), namespace);

    let client = WebDavClient::new(
        &profile.endpoint,
        &profile.username,
        &profile.password,
        profile.timeout_secs,
    );
    client.mkcol_recursive(&remote_base)?;

    let mut local_files = BTreeMap::new();
    collect_local_files(&local_dir, &local_dir, rule, cfg.sync_states, &mut local_files);

    let mut manifest = SyncManifest::load(saves_root);
    let mut conflicts = ConflictStore::load(saves_root);
    let mut summary = SyncSummary::default();

    // Phase 1: ROM SHA-256 cross-path / cross-filename identity sync (non-recursive platforms when games_dir is available).
    let mut handled_local_rels: BTreeSet<String> = BTreeSet::new();
    if cfg.rom_sha256_identity && !recursive {
        if let Some(gdir) = games_dir {
            let games = scan_platform(platform, gdir);
            if !games.is_empty() {
                let mut id_cache = RomIdentityCache::load(saves_root);
                let mut stem_to_sha: BTreeMap<String, String> = BTreeMap::new();
                let mut sha_to_stem: BTreeMap<String, String> = BTreeMap::new();

                for g in &games {
                    let Some(stem) = g.rom_path.file_stem().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    if let Some(sha) = id_cache.rom_sha256(&g.rom_path) {
                        stem_to_sha.insert(stem.to_string(), sha.clone());
                        sha_to_stem.entry(sha).or_insert_with(|| stem.to_string());
                    }
                }
                let _ = id_cache.save(saves_root);

                // Group local saves matching any known ROM stem by (rom_sha256, ext)
                let mut local_by_sha: BTreeMap<(String, String), (String, PathBuf)> =
                    BTreeMap::new();
                for (rel, path) in &local_files {
                    if rel.contains('/') {
                        continue;
                    }
                    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                        continue;
                    };
                    if let Some(sha) = stem_to_sha.get(stem) {
                        let ext_norm = ext.to_ascii_lowercase();
                        local_by_sha.insert((sha.clone(), ext_norm), (rel.clone(), path.clone()));
                        handled_local_rels.insert(rel.clone());
                    }
                }

                // Probe remote `by_sha256/<sha>` only for ROMs present on this device
                for (sha, stem) in &sha_to_stem {
                    let sha_dir = format!("{remote_base}/{BY_SHA256_DIR}/{sha}");
                    let remote_entries = client.propfind_dir(&sha_dir).unwrap_or_default();
                    let mut remote_by_ext: BTreeMap<String, RemoteEntry> = BTreeMap::new();
                    for re in remote_entries {
                        if !re.is_dir && is_syncable_save_file(Path::new(&re.name), rule, cfg.sync_states) {
                            if let Some(ext) = Path::new(&re.name)
                                .extension()
                                .and_then(|e| e.to_str())
                                .map(|s| s.to_ascii_lowercase())
                            {
                                remote_by_ext.insert(ext, re);
                            }
                        }
                    }

                    let mut all_exts: BTreeSet<String> = remote_by_ext.keys().cloned().collect();
                    for (lsha, lext) in local_by_sha.keys() {
                        if lsha == sha {
                            all_exts.insert(lext.clone());
                        }
                    }

                    for ext in all_exts {
                        let local_entry = local_by_sha.get(&(sha.clone(), ext.clone()));
                        let remote_entry = remote_by_ext.get(&ext);
                        let (rel_path, local_path, local_exists) = match local_entry {
                            Some((r, p)) => (r.clone(), p.clone(), true),
                            None => {
                                let r = format!("{stem}.{ext}");
                                (r.clone(), local_dir.join(&r), false)
                            }
                        };
                        let remote_fname = remote_entry
                            .map(|e| e.name.as_str())
                            .unwrap_or("save")
                            .to_string();
                        let canonical_fname = if remote_entry.is_some() {
                            remote_fname
                        } else {
                            format!("save.{ext}")
                        };
                        let remote_path = format!("{sha_dir}/{canonical_fname}");
                        let mkey = manifest_key_for(
                            &profile.id,
                            namespace,
                            &format!("{BY_SHA256_DIR}/{sha}/{canonical_fname}"),
                        );
                        summary.sha256_matched += 1;
                        sync_single_item(
                            &client,
                            &profile.id,
                            &platform.id,
                            namespace,
                            saves_root,
                            &rel_path,
                            mkey,
                            &local_path,
                            local_exists,
                            &remote_path,
                            remote_entry,
                            Some(sha.clone()),
                            direction,
                            &mut manifest,
                            &mut conflicts,
                            &mut summary,
                        );
                    }
                }
            }
        }
    }

    // Phase 2: Standard filename-based sync for remaining local & remote files.
    let mut remote_files = BTreeMap::new();
    collect_remote_files(
        &client,
        &remote_base,
        "",
        rule,
        cfg.sync_states,
        &mut remote_files,
    )?;

    let all_keys: BTreeSet<String> = local_files
        .keys()
        .filter(|k| !handled_local_rels.contains(*k))
        .chain(remote_files.keys())
        .cloned()
        .collect();

    for rel in all_keys {
        let local_opt = local_files.get(&rel);
        let remote_opt = remote_files.get(&rel);
        let local_path = local_opt
            .cloned()
            .unwrap_or_else(|| local_dir.join(&rel));
        let remote_path = format!("{remote_base}/{rel}");
        let mkey = manifest_key_for(&profile.id, namespace, &rel);
        sync_single_item(
            &client,
            &profile.id,
            &platform.id,
            namespace,
            saves_root,
            &rel,
            mkey,
            &local_path,
            local_opt.is_some(),
            &remote_path,
            remote_opt,
            None,
            direction,
            &mut manifest,
            &mut conflicts,
            &mut summary,
        );
    }

    if let Err(err) = manifest.save(saves_root) {
        summary.errors.push(err);
    }
    if let Err(err) = conflicts.save(saves_root) {
        summary.errors.push(err);
    }
    Ok(summary)
}

pub fn sync_all_platforms(
    cfg: &CloudSyncConfig,
    saves_root: &Path,
    catalog: &PlatformCatalog,
) -> Result<SyncSummary, String> {
    sync_all_platforms_with_games(cfg, saves_root, None, catalog)
}

pub fn sync_all_platforms_with_games(
    cfg: &CloudSyncConfig,
    saves_root: &Path,
    games_dir: Option<&Path>,
    catalog: &PlatformCatalog,
) -> Result<SyncSummary, String> {
    let profile = cfg.active_profile();
    if !cfg.enabled || profile.endpoint.trim().is_empty() {
        return Err("云存档同步未启用或云端服务器地址为空".to_string());
    }
    let mut total = SyncSummary::default();
    let mut synced_ids: BTreeSet<String> = BTreeSet::new();

    for platform in &catalog.platforms {
        let has_local_save = saves_root
            .join(
                platform
                    .save_rule
                    .as_ref()
                    .and_then(|r| r.save_subdir.as_deref())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&platform.id),
            )
            .is_dir();
        let has_local_roms = games_dir
            .is_some_and(|gdir| !scan_platform(platform, gdir).is_empty());
        if !has_local_save && !has_local_roms {
            continue;
        }
        synced_ids.insert(platform.id.clone());
        match sync_platform_with_games(cfg, saves_root, games_dir, platform, SyncDirection::Both) {
            Ok(s) => total.merge(s),
            Err(err) => total.errors.push(format!("{}: {err}", platform.id)),
        }
    }

    // For native WebDAV, also pull any platform present on remote_root that wasn't already synced above
    if profile.provider != "linksave" {
        let client = WebDavClient::new(
            &profile.endpoint,
            &profile.username,
            &profile.password,
            profile.timeout_secs,
        );
        if let Ok(remote_dirs) = client.propfind_dir(&profile.remote_root) {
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
                    if !synced_ids.contains(&plat.id) {
                        match sync_platform_with_games(
                            cfg,
                            saves_root,
                            games_dir,
                            plat,
                            SyncDirection::PullOnly,
                        ) {
                            Ok(s) => total.merge(s),
                            Err(err) => total.errors.push(format!("{}: {err}", plat.id)),
                        }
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
    games_dir: Option<PathBuf>,
    catalog: PlatformCatalog,
    last_notice: Arc<Mutex<Option<String>>>,
}

impl CloudLaunchHook {
    pub fn new(config_path: PathBuf, saves_root: PathBuf, catalog: PlatformCatalog) -> Self {
        Self {
            config_path,
            saves_root,
            games_dir: None,
            catalog,
            last_notice: Arc::new(Mutex::new(None)),
        }
    }

    pub fn with_games_dir(mut self, games_dir: PathBuf) -> Self {
        self.games_dir = Some(games_dir);
        self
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
        let profile = cfg.active_profile();
        if !cfg.enabled || !cfg.auto_sync_on_launch || profile.endpoint.trim().is_empty() {
            return Ok(());
        }
        let Some(plat) = self.catalog.by_id(&plan.platform_id) else {
            return Ok(());
        };
        match sync_platform_with_games(
            &cfg,
            &self.saves_root,
            self.games_dir.as_deref(),
            plat,
            SyncDirection::Both,
        ) {
            Ok(s) => {
                if s.conflicts > 0 {
                    self.set_notice(format!(
                        "云存档发现 {} 个冲突，已保留本地（请在 Web 端选择解决）",
                        s.conflicts
                    ));
                } else if s.downloaded > 0 || s.uploaded > 0 {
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
        let profile = cfg.active_profile();
        if !cfg.enabled || !cfg.auto_sync_on_exit || profile.endpoint.trim().is_empty() {
            return Ok(());
        }
        let Some(plat) = self.catalog.by_id(&plan.platform_id) else {
            return Ok(());
        };
        match sync_platform_with_games(
            &cfg,
            &self.saves_root,
            self.games_dir.as_deref(),
            plat,
            SyncDirection::PushOnly,
        ) {
            Ok(s) => {
                if s.conflicts > 0 {
                    self.set_notice(format!(
                        "云存档存在 {} 个冲突，已保留本地（请在 Web 端选择解决）",
                        s.conflicts
                    ));
                } else if s.uploaded > 0 {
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
                            let etag = format!("etag-{}-{}", body.len(), Sha256::digest_hex(&body)[..8].to_string());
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
            perf_profile: None,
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
            ..CloudSyncConfig::default()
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

    #[test]
    fn multi_cloud_profiles_backward_compat_and_switching() {
        let root = std::env::temp_dir().join(format!("fluxui_multicloud_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let cfg_path = root.join("cloud_sync.toml");

        // Legacy single-cloud TOML loads cleanly and migrates into `profiles`
        fs::write(
            &cfg_path,
            r#"
enabled = true
provider = "webdav"
endpoint = "https://legacy.example/dav"
remote_root = "FluxUI/Saves"
username = "alice"
password = "pw1"
timeout_secs = 5
"#,
        )
        .unwrap();

        let mut cfg = CloudSyncConfig::load(&cfg_path);
        assert_eq!(cfg.profiles.len(), 1);
        assert_eq!(cfg.active_profile_id, "default");
        assert_eq!(cfg.active_profile().endpoint, "https://legacy.example/dav");

        // Add a second LinkSave profile and activate it
        let p2 = cfg
            .upsert_profile(CloudProfileUpsert {
                id: Some("linksave-home".into()),
                name: Some("家里 LinkSave Server".into()),
                provider: Some("linksave".into()),
                endpoint: Some("http://192.168.1.50:8788/v1".into()),
                remote_root: Some("linkSlot".into()),
                username: Some("bob".into()),
                password: Some("pw2".into()),
                timeout_secs: Some(6),
                linksave_kind: Some("http".into()),
                linksave_app: Some("linkSlot".into()),
                activate: Some(true),
                ..CloudProfileUpsert::default()
            })
            .unwrap();
        assert_eq!(p2.id, "linksave-home");
        assert_eq!(p2.linksave_kind, "http");
        assert_eq!(p2.linksave_app, "linkSlot");
        assert_eq!(cfg.active_profile_id, "linksave-home");
        assert_eq!(cfg.provider, "linksave");
        assert_eq!(cfg.endpoint, "http://192.168.1.50:8788/v1");
        cfg.save(&cfg_path).unwrap();

        let reloaded = CloudSyncConfig::load(&cfg_path);
        assert_eq!(reloaded.profiles.len(), 2);
        assert_eq!(reloaded.active_profile_id, "linksave-home");

        // Switch back and delete second profile
        let mut cfg2 = reloaded;
        cfg2.activate_profile("default").unwrap();
        assert_eq!(cfg2.endpoint, "https://legacy.example/dav");
        cfg2.delete_profile("linksave-home").unwrap();
        assert_eq!(cfg2.profiles.len(), 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rom_sha256_cross_filename_sync_and_conflict_resolution() {
        let srv = MockWebDav::start();
        let root = std::env::temp_dir().join(format!("fluxui_sha_conflict_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);

        // Device A: English ROM filename
        let dev_a_games = root.join("devA/Games");
        let dev_a_saves = root.join("devA/Saves");
        fs::create_dir_all(dev_a_games.join("GBA")).unwrap();
        fs::create_dir_all(dev_a_saves.join("gba")).unwrap();
        let rom_bytes = b"IDENTICAL_POKEMON_EMERALD_ROM_PAYLOAD_2026";
        fs::write(dev_a_games.join("GBA/Pokemon Emerald (USA).gba"), rom_bytes).unwrap();
        fs::write(dev_a_saves.join("gba/Pokemon Emerald (USA).srm"), b"SAVE_FROM_DEVICE_A").unwrap();

        // Device B: Chinese renamed ROM in a subfolder, same SHA-256!
        let dev_b_games = root.join("devB/Games");
        let dev_b_saves = root.join("devB/Saves");
        fs::create_dir_all(dev_b_games.join("GBA/RPG")).unwrap();
        fs::create_dir_all(dev_b_saves.join("gba")).unwrap();
        fs::write(dev_b_games.join("GBA/RPG/口袋妖怪 绿宝石.gba"), rom_bytes).unwrap();

        let cfg = CloudSyncConfig {
            enabled: true,
            provider: "webdav".into(),
            endpoint: srv.addr.clone(),
            remote_root: "FluxUI/Saves".into(),
            rom_sha256_identity: true,
            ..CloudSyncConfig::default()
        };
        let gba = sample_gba();

        // 1. Device A uploads under by_sha256/<sha>/save.srm
        let sa = sync_platform_with_games(
            &cfg,
            &dev_a_saves,
            Some(&dev_a_games),
            &gba,
            SyncDirection::Both,
        )
        .unwrap();
        assert_eq!(sa.uploaded, 1);
        assert_eq!(sa.sha256_matched, 1);

        // 2. Device B pulls the save automatically under its own Chinese filename!
        let sb = sync_platform_with_games(
            &cfg,
            &dev_b_saves,
            Some(&dev_b_games),
            &gba,
            SyncDirection::Both,
        )
        .unwrap();
        assert_eq!(sb.downloaded, 1);
        assert_eq!(sb.sha256_matched, 1);
        let dev_b_srm = dev_b_saves.join("gba/口袋妖怪 绿宝石.srm");
        assert_eq!(fs::read(&dev_b_srm).unwrap(), b"SAVE_FROM_DEVICE_A");

        // 3. Create a true bidirectional conflict
        fs::write(dev_a_saves.join("gba/Pokemon Emerald (USA).srm"), b"DEVICE_A_CONFLICT_NEW").unwrap();
        let sa2 = sync_platform_with_games(
            &cfg,
            &dev_a_saves,
            Some(&dev_a_games),
            &gba,
            SyncDirection::Both,
        )
        .unwrap();
        assert_eq!(sa2.uploaded, 1);

        fs::write(&dev_b_srm, b"DEVICE_B_LOCAL_EDIT").unwrap();
        let sb2 = sync_platform_with_games(
            &cfg,
            &dev_b_saves,
            Some(&dev_b_games),
            &gba,
            SyncDirection::Both,
        )
        .unwrap();
        assert_eq!(sb2.conflicts, 1);
        assert_eq!(sb2.downloaded, 0);
        assert_eq!(sb2.uploaded, 0);
        assert_eq!(fs::read(&dev_b_srm).unwrap(), b"DEVICE_B_LOCAL_EDIT");

        let conflicts = list_conflicts(&dev_b_saves);
        assert_eq!(conflicts.len(), 1);
        let c = &conflicts[0];
        let conflict_backup = PathBuf::from(&c.conflict_backup_path);
        assert!(conflict_backup.is_file());
        assert!(c.conflict_backup_path.ends_with(".conflict"));
        assert_eq!(fs::read(&conflict_backup).unwrap(), b"DEVICE_A_CONFLICT_NEW");

        // 4. Resolve with KeepRemote
        resolve_conflict(&cfg, &dev_b_saves, &c.id, ConflictResolution::KeepRemote).unwrap();
        assert_eq!(fs::read(&dev_b_srm).unwrap(), b"DEVICE_A_CONFLICT_NEW");
        assert!(!conflict_backup.exists());
        assert!(list_conflicts(&dev_b_saves).is_empty());

        // 5. Resolve with KeepBoth
        fs::write(dev_a_saves.join("gba/Pokemon Emerald (USA).srm"), b"DEVICE_A_V3").unwrap();
        sync_platform_with_games(&cfg, &dev_a_saves, Some(&dev_a_games), &gba, SyncDirection::Both).unwrap();
        fs::write(&dev_b_srm, b"DEVICE_B_V3").unwrap();
        let sb3 = sync_platform_with_games(&cfg, &dev_b_saves, Some(&dev_b_games), &gba, SyncDirection::Both).unwrap();
        assert_eq!(sb3.conflicts, 1);
        let c2 = list_conflicts(&dev_b_saves)[0].clone();
        resolve_conflict(&cfg, &dev_b_saves, &c2.id, ConflictResolution::KeepBoth).unwrap();
        assert_eq!(fs::read(&dev_b_srm).unwrap(), b"DEVICE_B_V3");
        assert!(Path::new(&c2.conflict_backup_path).is_file());
        assert!(list_conflicts(&dev_b_saves).is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn linksave_cli_adapter_sync_conflict_and_resolve() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!("fluxui_ls_e2e_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let games = root.join("Games");
        let saves = root.join("Saves");
        fs::create_dir_all(games.join("GBA")).unwrap();
        fs::create_dir_all(saves.join("gba")).unwrap();
        fs::write(games.join("GBA/Metroid.gba"), b"METROID_ROM_DATA").unwrap();
        fs::write(saves.join("gba/Metroid.srm"), b"LOCAL_SAV").unwrap();

        let fake_bin = root.join("fake_linksave.sh");
        let log_file = root.join("invocations.log");
        let script = format!(
            r#"#!/bin/sh
echo "$@" >> "{log}"
case "$*" in
  *version*)
    echo '{{"schema":"linksave/v1","protocol":1,"event":"result","action":"version","ok":true,"result":"ok","error":"none","detail":"0.0.9","data":{{"version":"0.0.9","features":["sync","http-backend","s3-backend"]}}}}'
    exit 0
    ;;
  *"--resolve upload"*)
    echo '{{"schema":"linksave/v1","protocol":1,"event":"stage","stage":"upload"}}'
    echo '{{"schema":"linksave/v1","protocol":1,"event":"result","action":"sync","ok":true,"result":"ok","error":"none","direction":"upload","version":5,"detail":"resolved upload"}}'
    exit 0
    ;;
  *)
    echo '{{"schema":"linksave/v1","protocol":1,"event":"stage","stage":"connect"}}'
    echo '{{"schema":"linksave/v1","protocol":1,"event":"result","action":"sync","ok":false,"result":"conflict","error":"forked","detail":"both sides modified","conflict_units":["sav"],"local":{{"version":3,"device":"pocket-ais"}},"cloud":{{"version":4,"device":"pc","updated_at":"2026-12-19T10:00:00Z"}}}}'
    exit 2
    ;;
esac
"#,
            log = log_file.display()
        );
        fs::write(&fake_bin, script).unwrap();
        fs::set_permissions(&fake_bin, fs::Permissions::from_mode(0o755)).unwrap();

        // Point FLUXUI_LINKSAVE_BIN at our mock CLI
        unsafe {
            std::env::set_var("FLUXUI_LINKSAVE_BIN", &fake_bin);
        }

        let probe = probe_linksave();
        assert!(probe.installed, "probe failed: {:?}", probe.error);
        assert_eq!(probe.version.as_deref(), Some("0.0.9"));
        assert!(probe.features.iter().any(|f| f == "s3-backend"));

        let mut cfg = CloudSyncConfig {
            enabled: true,
            ..CloudSyncConfig::default()
        };
        cfg.upsert_profile(CloudProfileUpsert {
            id: Some("ls-http".into()),
            name: Some("Home LinkSave".into()),
            provider: Some("linksave".into()),
            endpoint: Some("http://127.0.0.1:8788/v1".into()),
            remote_root: Some("linkSlot".into()),
            linksave_kind: Some("http".into()),
            activate: Some(true),
            ..CloudProfileUpsert::default()
        })
        .unwrap();

        let gba = sample_gba();
        let sum = sync_platform_with_games(&cfg, &saves, Some(&games), &gba, SyncDirection::Both)
            .unwrap();
        assert_eq!(sum.conflicts, 1);
        assert!(sum.errors.is_empty());

        let conflicts = list_conflicts(&saves);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].backend, "linksave");
        assert_eq!(conflicts[0].game_name.as_deref(), Some("Metroid"));
        assert_eq!(conflicts[0].conflict_units, vec!["sav".to_string()]);

        resolve_conflict(&cfg, &saves, &conflicts[0].id, ConflictResolution::KeepLocal).unwrap();
        assert!(list_conflicts(&saves).is_empty());

        let log_txt = fs::read_to_string(&log_file).unwrap();
        assert!(log_txt.contains("--resolve upload"));

        unsafe {
            std::env::remove_var("FLUXUI_LINKSAVE_BIN");
        }
        let _ = fs::remove_dir_all(&root);
    }
}
