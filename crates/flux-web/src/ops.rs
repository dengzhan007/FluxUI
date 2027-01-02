//! Web Ops Suite (M14.5b / M14.5c / M14.6):
//! - OTA package validation, atomic staging/swap, rollback, and GitHub release check
//! - System & emulator log discovery, tail preview, ZIP bundle export, and safe truncation
//! - Scoped online file manager with strict path-traversal & symlink-escape protection
//! - System clock (SNTP + timezone) & TF card storage health / fsck self-healing
//! - PortMaster online/offline/upload installation & GUI adaptation (1024x768 4:3, CJK, unified A/B)

#[path = "syshealth.rs"]
pub mod syshealth;

use crate::{MAX_ROM_UPLOAD_BYTES, WebServerContext, sanitize_plain_filename};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::time::UNIX_EPOCH;
use tiny_http::{Header, Method, Request, Response, StatusCode};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub const MAX_OTA_ZIP_BYTES: u64 = 512 * 1024 * 1024;
const MAX_OTA_ENTRIES: usize = 512;
const MAX_OTA_UNCOMPRESSED_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_LOG_FILE_ZIP_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_PORTMASTER_ZIP_BYTES: u64 = 128 * 1024 * 1024;
const MAX_PORTMASTER_ZIP_ENTRIES: usize = 8192;
const MAX_PORTMASTER_UNCOMPRESSED_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct PortMasterInstallResult {
    pub install_dir: String,
    pub launcher_script: String,
    pub files_extracted: usize,
    pub source_url: String,
    pub source_mode: String,
    pub online_error: Option<String>,
    pub adaptation: flux_core::PortMasterApplyReport,
}

#[derive(Debug, Clone, Serialize)]
pub struct OtaStatus {
    pub current_version: String,
    pub package_dir: Option<String>,
    pub binary_path: Option<String>,
    pub has_backup: bool,
    pub backup_size_bytes: u64,
    pub backup_mtime_unix: u64,
    pub can_restart: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct OtaApplyResult {
    pub files_updated: usize,
    pub binary_arch: String,
    pub backed_up: bool,
    pub package_dir: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub id: String,
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub mtime_unix: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClearLogsResult {
    pub cleared_files: usize,
    pub freed_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FsEntry {
    pub name: String,
    pub rel_path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub mtime_unix: u64,
}

fn file_mtime_unix(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(unix)]
fn set_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(0o755);
        let _ = fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
fn set_executable(_path: &Path) {}

/// Resolve the active BaseOS / FluxUI installation package directory.
pub fn resolve_package_dir() -> Option<PathBuf> {
    for var in ["FLUXOS_PACKAGE_DIR", "FLUXUI_PACKAGE_DIR"] {
        if let Ok(v) = std::env::var(var) {
            let p = PathBuf::from(v.trim());
            if !v.trim().is_empty() && p.is_dir() {
                return Some(p);
            }
        }
    }
    let exe = std::env::current_exe().ok()?;
    let bin_dir = exe.parent()?;
    if bin_dir.file_name().and_then(|n| n.to_str()) == Some("bin") {
        let pkg = bin_dir.parent()?;
        if pkg.join("launch.sh").is_file() || pkg.join("baseos-frontend.conf").is_file() {
            return Some(pkg.to_path_buf());
        }
    }
    None
}

pub fn ota_status(current_version: &str, pkg_dir: Option<&Path>) -> OtaStatus {
    let bin_path = pkg_dir.map(|d| d.join("bin/fluxui"));
    let bak_path = pkg_dir.map(|d| d.join("bin/fluxui.bak"));
    let (has_backup, backup_size_bytes, backup_mtime_unix) = bak_path
        .as_deref()
        .and_then(|p| fs::metadata(p).ok())
        .filter(|m| m.is_file())
        .map(|m| (true, m.len(), file_mtime_unix(&m)))
        .unwrap_or((false, 0, 0));

    OtaStatus {
        current_version: current_version.to_string(),
        package_dir: pkg_dir.map(|p| p.to_string_lossy().into_owned()),
        binary_path: bin_path.map(|p| p.to_string_lossy().into_owned()),
        has_backup,
        backup_size_bytes,
        backup_mtime_unix,
        can_restart: pkg_dir.is_some(),
    }
}

/// Validate ELF header magic and extract architecture label.
pub fn validate_elf_header(bytes: &[u8]) -> Result<&'static str, String> {
    if bytes.len() < 20 || &bytes[0..4] != b"\x7FELF" {
        return Err("bin/fluxui is not a valid ELF executable".to_string());
    }
    let e_machine = u16::from_le_bytes([bytes[18], bytes[19]]);
    let arch = match e_machine {
        183 => "aarch64",
        62 => "x86_64",
        40 => "arm",
        _ => "other",
    };
    #[cfg(target_arch = "aarch64")]
    if arch != "aarch64" {
        return Err(format!(
            "OTA binary architecture mismatch: expected aarch64, got {arch}"
        ));
    }
    Ok(arch)
}

fn is_zip_symlink(entry: &zip::read::ZipFile<'_, File>) -> bool {
    entry.is_symlink()
        || entry
            .unix_mode()
            .is_some_and(|m| (m & 0o17_0000) == 0o12_0000)
}

fn sanitize_zip_rel_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || (bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic())
    {
        return Err(format!("unsafe zip entry path: {raw}"));
    }
    let mut out = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            _ => return Err(format!("path traversal in zip entry: {raw}")),
        }
    }
    if out.as_os_str().is_empty() {
        return Err("empty zip entry path".to_string());
    }
    Ok(out)
}

fn is_allowed_ota_rel_path(rel: &Path) -> bool {
    let s = rel.to_string_lossy();
    s.starts_with("bin/")
        || s.starts_with("lib/")
        || s.starts_with("config/")
        || s.starts_with("profiles/")
        || s.starts_with("themes/")
        || s == "launch.sh"
        || s == "baseos-frontend.conf"
}

fn should_be_executable(rel: &Path) -> bool {
    let s = rel.to_string_lossy();
    s.starts_with("bin/") || s.ends_with(".so") || s == "launch.sh"
}

fn should_be_portmaster_executable(rel: &Path) -> bool {
    let fname = rel.file_name().and_then(|n| n.to_str()).unwrap_or("");
    fname.ends_with(".sh")
        || fname.ends_with(".py")
        || fname == "pugwash"
        || fname == "harbourmaster"
        || fname == "oga_controls"
        || fname == "tasksetter"
        || fname.starts_with("gptokeyb")
        || fname.starts_with("sdl2imgshow")
        || fname.starts_with("sdl_resolution")
        || fname.starts_with("xdelta3")
}

/// Safely extracts an official `PortMaster.zip` archive into `<ports_dir>/PortMaster`,
/// preserving any existing `config/config.json` and placing `<ports_dir>/PortMaster.sh`.
pub fn extract_portmaster_zip(
    zip_path: &Path,
    ports_dir: &Path,
) -> Result<(PathBuf, PathBuf, usize), String> {
    let file = File::open(zip_path).map_err(|e| format!("open PortMaster zip failed: {e}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|e| format!("invalid PortMaster zip archive: {e}"))?;

    if archive.len() == 0 {
        return Err("PortMaster zip archive is empty".to_string());
    }
    if archive.len() > MAX_PORTMASTER_ZIP_ENTRIES {
        return Err(format!(
            "PortMaster zip exceeds {MAX_PORTMASTER_ZIP_ENTRIES} entries limit"
        ));
    }

    let mut raw_paths: Vec<PathBuf> = Vec::with_capacity(archive.len());
    let mut total_uncompressed: u64 = 0;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("zip entry error: {e}"))?;
        if is_zip_symlink(&entry) {
            return Err(format!("symlink in PortMaster zip blocked: {}", entry.name()));
        }
        if entry.is_dir() {
            continue;
        }
        total_uncompressed = total_uncompressed.saturating_add(entry.size());
        if total_uncompressed > MAX_PORTMASTER_UNCOMPRESSED_BYTES {
            return Err("PortMaster zip uncompressed size exceeds 256 MiB limit".to_string());
        }
        raw_paths.push(sanitize_zip_rel_path(entry.name())?);
    }
    if raw_paths.is_empty() {
        return Err("PortMaster zip contains no files".to_string());
    }

    let strip_pm_prefix = raw_paths
        .iter()
        .all(|p| p.components().next() == Some(Component::Normal("PortMaster".as_ref())));

    let pm_dir = ports_dir.join("PortMaster");
    fs::create_dir_all(&pm_dir).map_err(|e| format!("create PortMaster dir failed: {e}"))?;

    let mut extracted = 0usize;
    let mut actual_uncompressed: u64 = 0;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("zip entry error: {e}"))?;
        if is_zip_symlink(&entry) {
            return Err(format!("symlink in PortMaster zip blocked: {}", entry.name()));
        }
        if entry.is_dir() {
            continue;
        }
        let mut rel = sanitize_zip_rel_path(entry.name())?;
        if strip_pm_prefix {
            rel = rel
                .strip_prefix("PortMaster")
                .map_err(|_| "PortMaster prefix strip failed".to_string())?
                .to_path_buf();
        }
        if rel.as_os_str().is_empty() {
            continue;
        }
        let dst = pm_dir.join(&rel);
        // Preserve existing user config/config.json on online update/repair.
        if rel == Path::new("config/config.json") && dst.is_file() {
            continue;
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create PortMaster subdir failed: {e}"))?;
        }
        let mut out_file =
            File::create(&dst).map_err(|e| format!("write {} failed: {e}", rel.display()))?;
        let remaining = MAX_PORTMASTER_UNCOMPRESSED_BYTES.saturating_sub(actual_uncompressed);
        let mut limited = entry.take(remaining.saturating_add(1));
        let copied = match std::io::copy(&mut limited, &mut out_file) {
            Ok(n) => n,
            Err(e) => {
                let _ = fs::remove_file(&dst);
                return Err(format!("extract {} failed: {e}", rel.display()));
            }
        };
        actual_uncompressed = actual_uncompressed.saturating_add(copied);
        if actual_uncompressed > MAX_PORTMASTER_UNCOMPRESSED_BYTES {
            let _ = fs::remove_file(&dst);
            return Err("PortMaster zip uncompressed size exceeds 256 MiB limit".to_string());
        }
        if should_be_portmaster_executable(&rel) {
            set_executable(&dst);
        }
        extracted += 1;
    }

    // Ensure top-level `<ports_dir>/PortMaster.sh` exists so FluxUI lists PortMaster under Ports.
    let launcher_dst = ports_dir.join("PortMaster.sh");
    let inner_launcher = pm_dir.join("PortMaster.sh");
    if inner_launcher.is_file() {
        fs::copy(&inner_launcher, &launcher_dst)
            .map_err(|e| format!("install PortMaster.sh launcher failed: {e}"))?;
        set_executable(&launcher_dst);
    } else if !launcher_dst.is_file() {
        let fallback = "#!/bin/bash\nSCRIPT_DIR=\"$(cd \"$(dirname \"$0\")\" && pwd)\"\nexec \"$SCRIPT_DIR/PortMaster/PortMaster.sh\" \"$@\"\n";
        fs::write(&launcher_dst, fallback)
            .map_err(|e| format!("write fallback PortMaster.sh failed: {e}"))?;
        set_executable(&launcher_dst);
    }

    if !flux_core::portmaster::is_valid_portmaster_dir(&pm_dir) {
        return Err("extracted archive does not look like a valid PortMaster release".to_string());
    }

    Ok((pm_dir, launcher_dst, extracted))
}

fn resolve_sd_ports_dir(games_dir: &Path) -> PathBuf {
    flux_core::detect_portmaster_dirs(Some(games_dir))
        .into_iter()
        .find(|p| !p.starts_with("/run/emmc-storage"))
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| flux_core::preferred_portmaster_ports_dir(games_dir))
}

fn install_portmaster_from_zip(
    zip_path: &Path,
    games_dir: &Path,
    user_prefs_path: &Path,
    source_url: String,
    source_mode: &str,
    online_error: Option<String>,
) -> Result<PortMasterInstallResult, String> {
    let ports_dir = resolve_sd_ports_dir(games_dir);
    let (pm_dir, launcher_script, files_extracted) =
        extract_portmaster_zip(zip_path, &ports_dir)?;
    let cfg_path = flux_core::PortMasterConfig::path_for_prefs(user_prefs_path);
    let cfg = flux_core::PortMasterConfig::load(&cfg_path);
    let adaptation = flux_core::apply_portmaster_adaptation_in(&cfg, Some(games_dir));
    Ok(PortMasterInstallResult {
        install_dir: pm_dir.to_string_lossy().into_owned(),
        launcher_script: launcher_script.to_string_lossy().into_owned(),
        files_extracted,
        source_url,
        source_mode: source_mode.to_string(),
        online_error,
        adaptation,
    })
}

const GITHUB_MIRROR_FILE: &str = "github_mirror.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitHubMirrorConfig {
    #[serde(default)]
    pub mirror_prefix: String,
}

pub fn normalize_mirror_prefix(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("加速前缀不能包含空白或控制字符".to_string());
    }
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("加速前缀必须以 http:// 或 https:// 开头".to_string());
    }
    let normalized = if trimmed.ends_with('/') {
        trimmed.to_string()
    } else {
        format!("{trimmed}/")
    };
    Ok(normalized)
}

fn is_github_host(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or("");
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        host.as_str(),
        "github.com"
            | "www.github.com"
            | "raw.githubusercontent.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "codeload.github.com"
            | "api.github.com"
    )
}

pub fn apply_github_mirror(raw_url: &str, mirror_prefix: &str) -> Result<(String, bool), String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err("请输入下载地址".to_string());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("下载地址不能包含空白或控制字符".to_string());
    }
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("仅支持 http:// 或 https:// 下载地址".to_string());
    }
    let prefix = normalize_mirror_prefix(mirror_prefix)?;
    if prefix.is_empty() || !is_github_host(trimmed) || trimmed.starts_with(&prefix) {
        return Ok((trimmed.to_string(), false));
    }
    Ok((format!("{prefix}{trimmed}"), true))
}

pub fn load_github_mirror(config_dir: &Path) -> String {
    let path = config_dir.join(GITHUB_MIRROR_FILE);
    fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<GitHubMirrorConfig>(&raw).ok())
        .and_then(|cfg| normalize_mirror_prefix(&cfg.mirror_prefix).ok())
        .unwrap_or_default()
}

pub fn save_github_mirror(config_dir: &Path, raw_prefix: &str) -> Result<String, String> {
    let normalized = normalize_mirror_prefix(raw_prefix)?;
    fs::create_dir_all(config_dir).map_err(|e| format!("create config dir failed: {e}"))?;
    let path = config_dir.join(GITHUB_MIRROR_FILE);
    let cfg = GitHubMirrorConfig {
        mirror_prefix: normalized.clone(),
    };
    let text = serde_json::to_string_pretty(&cfg)
        .map_err(|e| format!("serialize github mirror config failed: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|e| format!("write github mirror config failed: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("save github mirror config failed: {e}"))?;
    Ok(normalized)
}

pub fn download_file_to_with_label(url: &str, dest: &Path, label: &str) -> Result<(), String> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("仅支持 http:// 或 https:// 下载地址".to_string());
    }
    let dest_str = dest.to_string_lossy().into_owned();
    let curl_res = Command::new("curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "15",
            "--speed-limit",
            "10240",
            "--speed-time",
            "20",
            "--max-time",
            "180",
            "-H",
            "User-Agent: FluxUI-Installer",
            "-o",
            &dest_str,
            "--",
            url,
        ])
        .output();

    match curl_res {
        Ok(out) if out.status.success() && dest.is_file() => Ok(()),
        Ok(out) => {
            let _ = fs::remove_file(dest);
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(if stderr.is_empty() {
                format!("下载 {label} 失败（curl 退出码 {}），可尝试配置 GitHub 加速镜像或改用本地上传", out.status)
            } else {
                format!("下载 {label} 失败：{stderr}")
            })
        }
        Err(curl_err) => {
            let wget_res = Command::new("wget")
                .args(["-q", "-T", "20", "--tries=2", "-O", &dest_str, "--", url])
                .output();
            match wget_res {
                Ok(wout) if wout.status.success() && dest.is_file() => Ok(()),
                Ok(wout) => {
                    let _ = fs::remove_file(dest);
                    Err(format!(
                        "下载 {label} 失败（wget 退出码 {}），可尝试配置 GitHub 加速镜像或改用本地上传",
                        wout.status
                    ))
                }
                Err(_) => Err(format!("无法调用 curl/wget 下载 {label}：{curl_err}")),
            }
        }
    }
}

fn download_file_to(url: &str, dest: &Path) -> Result<(), String> {
    download_file_to_with_label(url, dest, "PortMaster")
}

/// Installs PortMaster onto the SD card from the built-in eMMC offline `PortMaster.zip` snapshot.
pub fn install_portmaster_offline(
    games_dir: &Path,
    user_prefs_path: &Path,
    online_error: Option<String>,
) -> Result<PortMasterInstallResult, String> {
    let mut zip_opt = flux_core::detect_offline_portmaster_zip();
    if zip_opt.is_none() && Path::new(flux_core::launcher::EMMC_BRIDGE_BIN).is_file() {
        let _ = Command::new(flux_core::launcher::EMMC_BRIDGE_BIN)
            .arg("mount")
            .status();
        zip_opt = flux_core::detect_offline_portmaster_zip();
    }
    let Some(zip_path) = zip_opt else {
        return Err("未检测到 eMMC 内置 PortMaster.zip 离线包".to_string());
    };
    let mode = if online_error.is_some() {
        "offline_fallback"
    } else {
        "offline"
    };
    install_portmaster_from_zip(
        &zip_path,
        games_dir,
        user_prefs_path,
        zip_path.to_string_lossy().into_owned(),
        mode,
        online_error,
    )
}

/// Downloads `PortMaster.zip` (official or user mirror/custom URL) onto the SD card,
/// extracts it cleanly, and applies Pocket AIS adaptation. Optionally falls back to the
/// built-in eMMC offline snapshot when online download fails.
pub fn install_portmaster_online(
    games_dir: &Path,
    user_prefs_path: &Path,
    custom_source: Option<&str>,
    fallback_offline: bool,
) -> Result<PortMasterInstallResult, String> {
    let cfg_path = flux_core::PortMasterConfig::path_for_prefs(user_prefs_path);
    let mut cfg = flux_core::PortMasterConfig::load(&cfg_path);

    let config_dir = user_prefs_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let global_mirror = load_github_mirror(config_dir);
    let effective_source = match custom_source {
        Some(raw) => {
            let trimmed = raw.trim();
            let chosen = if trimmed.is_empty() && !global_mirror.is_empty() {
                global_mirror.as_str()
            } else {
                trimmed
            };
            let resolved = flux_core::resolve_portmaster_download_url(Some(chosen))?;
            if cfg.download_source != trimmed {
                cfg.download_source = trimmed.to_string();
                let _ = cfg.save(&cfg_path);
            }
            resolved
        }
        None => {
            let chosen = if cfg.download_source.trim().is_empty() && !global_mirror.is_empty() {
                global_mirror.as_str()
            } else {
                cfg.download_source.as_str()
            };
            flux_core::resolve_portmaster_download_url(Some(chosen))?
        }
    };

    let tmp_zip = std::env::temp_dir().join(format!(
        "fluxui_portmaster_{}.zip",
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));

    let online_res = (|| -> Result<PortMasterInstallResult, String> {
        download_file_to(&effective_source, &tmp_zip)?;
        install_portmaster_from_zip(
            &tmp_zip,
            games_dir,
            user_prefs_path,
            effective_source.clone(),
            "online",
            None,
        )
    })();

    let _ = fs::remove_file(&tmp_zip);

    match online_res {
        Ok(res) => Ok(res),
        Err(err) if fallback_offline => {
            match install_portmaster_offline(games_dir, user_prefs_path, Some(err.clone())) {
                Ok(res) => Ok(res),
                Err(off_err) => Err(format!("{err}；离线兜底亦不可用：{off_err}")),
            }
        }
        Err(err) => Err(err),
    }
}

/// Validate and apply an uploaded `fluxui-pocket-ais.zip` OTA package into `pkg_dir`.
pub fn apply_ota_zip(zip_path: &Path, pkg_dir: &Path) -> Result<OtaApplyResult, String> {
    let file = File::open(zip_path).map_err(|e| format!("open ota zip failed: {e}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|e| format!("invalid ota zip archive: {e}"))?;

    if archive.len() == 0 {
        return Err("ota zip archive is empty".to_string());
    }
    if archive.len() > MAX_OTA_ENTRIES {
        return Err(format!("ota zip exceeds {MAX_OTA_ENTRIES} entries limit"));
    }

    let mut raw_paths: Vec<PathBuf> = Vec::with_capacity(archive.len());
    let mut total_uncompressed: u64 = 0;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("zip entry error: {e}"))?;
        if is_zip_symlink(&entry) {
            return Err(format!("symlink in ota zip blocked: {}", entry.name()));
        }
        if entry.is_dir() {
            continue;
        }
        total_uncompressed = total_uncompressed.saturating_add(entry.size());
        if total_uncompressed > MAX_OTA_UNCOMPRESSED_BYTES {
            return Err("ota zip uncompressed size exceeds 1 GiB limit".to_string());
        }
        raw_paths.push(sanitize_zip_rel_path(entry.name())?);
    }

    let strip_fluxui_prefix = !raw_paths.is_empty()
        && raw_paths
            .iter()
            .all(|p| p.components().next() == Some(Component::Normal("fluxui".as_ref())));

    let staging_dir = pkg_dir.join(".ota_staging");
    let _ = fs::remove_dir_all(&staging_dir);
    fs::create_dir_all(&staging_dir)
        .map_err(|e| format!("create ota staging dir failed: {e}"))?;

    let mut staged_rel_paths: Vec<PathBuf> = Vec::new();
    let mut binary_arch: Option<&'static str> = None;

    let extract_res: Result<(), String> = (|| {
        let mut actual_uncompressed: u64 = 0;
        for i in 0..archive.len() {
            let entry = archive
                .by_index(i)
                .map_err(|e| format!("zip entry error: {e}"))?;
            if is_zip_symlink(&entry) {
                return Err(format!("symlink in ota zip blocked: {}", entry.name()));
            }
            if entry.is_dir() {
                continue;
            }
            let mut rel = sanitize_zip_rel_path(entry.name())?;
            if strip_fluxui_prefix {
                rel = rel
                    .strip_prefix("fluxui")
                    .map_err(|_| "prefix strip failed".to_string())?
                    .to_path_buf();
            }
            if !is_allowed_ota_rel_path(&rel) {
                continue;
            }
            let dst = staging_dir.join(&rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("mkdir staging parent failed: {e}"))?;
            }
            let remaining = MAX_OTA_UNCOMPRESSED_BYTES.saturating_sub(actual_uncompressed);
            let mut out_file =
                File::create(&dst).map_err(|e| format!("write staging file failed: {e}"))?;
            let mut limited = entry.take(remaining.saturating_add(1));
            let copied = std::io::copy(&mut limited, &mut out_file)
                .map_err(|e| format!("read zip entry failed: {e}"))?;
            out_file
                .flush()
                .map_err(|e| format!("flush staging file failed: {e}"))?;
            drop(out_file);
            actual_uncompressed = actual_uncompressed.saturating_add(copied);
            if actual_uncompressed > MAX_OTA_UNCOMPRESSED_BYTES {
                let _ = fs::remove_file(&dst);
                return Err("ota zip uncompressed size exceeds 1 GiB limit".to_string());
            }

            if rel == Path::new("bin/fluxui") {
                let mut f = File::open(&dst)
                    .map_err(|e| format!("open staged bin/fluxui failed: {e}"))?;
                let mut hdr = [0u8; 64];
                let n = f
                    .read(&mut hdr)
                    .map_err(|e| format!("read staged bin/fluxui header failed: {e}"))?;
                binary_arch = Some(validate_elf_header(&hdr[..n])?);
            }
            if should_be_executable(&rel) {
                set_executable(&dst);
            }
            staged_rel_paths.push(rel);
        }
        Ok(())
    })();

    if let Err(e) = extract_res {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(e);
    }

    let Some(arch) = binary_arch else {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err("ota zip does not contain bin/fluxui".to_string());
    };

    let current_bin = pkg_dir.join("bin/fluxui");
    let backup_bin = pkg_dir.join("bin/fluxui.bak");
    let backed_up = if current_bin.is_file() {
        let backup_tmp = pkg_dir.join("bin/.fluxui.bak.tmp");
        fs::copy(&current_bin, &backup_tmp)
            .map_err(|e| format!("backup current bin/fluxui failed: {e}"))?;
        set_executable(&backup_tmp);
        if let Err(e) = fs::rename(&backup_tmp, &backup_bin) {
            let _ = fs::remove_file(&backup_tmp);
            return Err(format!("commit bin/fluxui.bak failed: {e}"));
        }
        true
    } else {
        false
    };

    let mut updated = 0usize;
    for rel in &staged_rel_paths {
        let src = staging_dir.join(rel);
        let dst = pkg_dir.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir target parent failed: {e}"))?;
        }
        if fs::rename(&src, &dst).is_err() {
            let tmp = dst.with_extension("ota_tmp");
            fs::copy(&src, &tmp).map_err(|e| format!("copy staged file failed: {e}"))?;
            if should_be_executable(rel) {
                set_executable(&tmp);
            }
            fs::rename(&tmp, &dst).map_err(|e| format!("replace target file failed: {e}"))?;
        }
        if should_be_executable(rel) {
            set_executable(&dst);
        }
        updated += 1;
    }

    let _ = fs::remove_dir_all(&staging_dir);

    Ok(OtaApplyResult {
        files_updated: updated,
        binary_arch: arch.to_string(),
        backed_up,
        package_dir: pkg_dir.to_string_lossy().into_owned(),
    })
}

/// Restore `bin/fluxui.bak` back to `bin/fluxui`.
pub fn rollback_ota(pkg_dir: &Path) -> Result<String, String> {
    let bak = pkg_dir.join("bin/fluxui.bak");
    let bin = pkg_dir.join("bin/fluxui");
    if !bak.is_file() {
        return Err("no OTA backup (bin/fluxui.bak) found".to_string());
    }
    let tmp = pkg_dir.join("bin/.fluxui.rollback_tmp");
    fs::copy(&bak, &tmp).map_err(|e| format!("copy backup failed: {e}"))?;
    set_executable(&tmp);
    fs::rename(&tmp, &bin).map_err(|e| format!("restore backup failed: {e}"))?;
    Ok(bin.to_string_lossy().into_owned())
}

/// Query GitHub Releases latest tag (degrades cleanly when offline or repo has no releases).
pub fn check_github_latest_release(current_version: &str) -> serde_json::Value {
    let out = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "6",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: FluxUI-OTA",
            "https://api.github.com/repos/dengzhan007/FluxUI/releases/latest",
        ])
        .output();

    match out {
        Ok(res) if res.status.success() => {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&res.stdout) {
                let tag = v["tag_name"].as_str().unwrap_or("").to_string();
                let url = v["html_url"].as_str().unwrap_or("").to_string();
                let published_at = v["published_at"].as_str().unwrap_or("").to_string();
                let zip_url = v["assets"].as_array().and_then(|arr| {
                    arr.iter().find_map(|a| {
                        let name = a["name"].as_str()?;
                        if name.ends_with(".zip") {
                            a["browser_download_url"].as_str().map(|s| s.to_string())
                        } else {
                            None
                        }
                    })
                });
                json!({
                    "ok": true,
                    "current_version": current_version,
                    "latest_tag": tag,
                    "release_url": url,
                    "published_at": published_at,
                    "download_url": zip_url,
                })
            } else {
                json!({
                    "ok": false,
                    "current_version": current_version,
                    "error": "invalid GitHub API JSON response"
                })
            }
        }
        Ok(res) => json!({
            "ok": false,
            "current_version": current_version,
            "error": format!("release check returned status {}", res.status)
        }),
        Err(e) => json!({
            "ok": false,
            "current_version": current_version,
            "error": format!("offline or curl unavailable: {e}")
        }),
    }
}

/// Schedule a clean process exit after 400ms so BaseOS frontend supervisor restarts FluxUI.
pub fn schedule_frontend_restart() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(400));
        std::process::exit(0);
    });
}

/// Validate that a staged `.aisupd` file is a USTAR/GNU tar archive containing a `manifest` entry.
pub fn validate_aisupd_tar(path: &Path) -> Result<(), String> {
    let mut file = File::open(path).map_err(|e| format!("open .aisupd failed: {e}"))?;
    let total_len = file
        .metadata()
        .map_err(|e| format!("stat .aisupd failed: {e}"))?
        .len();
    if total_len < 512 {
        return Err("无效的 .aisupd 系统升级包（文件过小）".to_string());
    }

    let mut hdr = [0u8; 512];
    let mut found_manifest = false;
    let mut entries = 0usize;

    loop {
        if entries >= 4096 {
            return Err("无效的 .aisupd 系统升级包（条目过多）".to_string());
        }
        let pos = file
            .stream_position()
            .map_err(|e| format!("tell .aisupd failed: {e}"))?;
        if pos >= total_len {
            break;
        }
        if total_len - pos < 512 {
            if entries == 0 {
                return Err("无效的 .aisupd 系统升级包（tar 头不完整）".to_string());
            }
            break;
        }
        file.read_exact(&mut hdr)
            .map_err(|e| format!("read .aisupd tar header failed: {e}"))?;
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        if &hdr[257..262] != b"ustar" {
            return Err("无效的 .aisupd 系统升级包（非有效 USTAR tar 归档）".to_string());
        }

        let name_end = hdr[0..100].iter().position(|&b| b == 0).unwrap_or(100);
        let name = String::from_utf8_lossy(&hdr[..name_end]);
        let prefix_end = hdr[345..500].iter().position(|&b| b == 0).unwrap_or(155);
        let prefix = String::from_utf8_lossy(&hdr[345..345 + prefix_end]);
        let full_name = if prefix.is_empty() {
            name.into_owned()
        } else {
            format!("{prefix}/{name}")
        };
        let normalized = full_name.trim_start_matches("./").trim_start_matches('/');
        if normalized == "manifest" {
            found_manifest = true;
        }

        let size: u64 = if (hdr[124] & 0x80) != 0 {
            let mut v = 0u64;
            for &b in &hdr[128..136] {
                v = (v << 8) | (b as u64);
            }
            v
        } else {
            let size_end = hdr[124..136].iter().position(|&b| b == 0).unwrap_or(12);
            let size_str = std::str::from_utf8(&hdr[124..124 + size_end])
                .unwrap_or("")
                .trim();
            if size_str.is_empty() {
                0
            } else {
                u64::from_str_radix(size_str, 8)
                    .map_err(|_| "无效的 .aisupd 系统升级包（tar 大小字段损坏）".to_string())?
            }
        };

        let padded = size.div_ceil(512).saturating_mul(512);
        let next_pos = pos.saturating_add(512).saturating_add(padded);
        if next_pos > total_len {
            return Err("无效的 .aisupd 系统升级包（文件截断）".to_string());
        }
        file.seek(SeekFrom::Start(next_pos))
            .map_err(|e| format!("seek .aisupd failed: {e}"))?;
        entries += 1;
    }

    if !found_manifest {
        return Err("无效的 .aisupd 系统升级包（缺少 manifest 清单文件）".to_string());
    }
    Ok(())
}

/// Inspect an uploaded `.zip` archive for a bundled `.aisupd` system update
/// (such as GitHub Actions `fluxos-pocket-ais-update-*.zip` artifacts). If one
/// is found, stream-extract and validate it directly onto `sd_root`.
pub fn try_extract_aisupd_from_zip(
    zip_path: &Path,
    sd_root: &Path,
    nanos: u128,
) -> Result<Option<(String, PathBuf, u64)>, String> {
    let file = File::open(zip_path).map_err(|e| format!("open ota zip failed: {e}"))?;
    let Ok(mut archive) = ZipArchive::new(file) else {
        return Ok(None);
    };

    let mut found: Option<(usize, String)> = None;
    for i in 0..archive.len().min(MAX_OTA_ENTRIES) {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("zip entry error: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let Ok(rel) = sanitize_zip_rel_path(entry.name()) else {
            continue;
        };
        if rel.components().next() == Some(Component::Normal("__MACOSX".as_ref())) {
            continue;
        }
        let Some(base) = rel.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if base.starts_with("._") || !base.to_ascii_lowercase().ends_with(".aisupd") {
            continue;
        }
        if is_zip_symlink(&entry) {
            return Err(format!("symlink in ota zip blocked: {}", entry.name()));
        }
        found = Some((i, base.to_string()));
        break;
    }

    let Some((idx, raw_base)) = found else {
        return Ok(None);
    };

    if !sd_root.is_dir() {
        return Err("未检测到可写的 TF 卡根目录".to_string());
    }

    let safe_name = sanitize_plain_filename(&raw_base)
        .filter(|n| n.to_ascii_lowercase().ends_with(".aisupd"))
        .unwrap_or_else(|| "fluxos-update.aisupd".to_string());
    let tmp_path = sd_root.join(format!(".{safe_name}.{nanos}.tmp"));
    let dest_path = sd_root.join(&safe_name);

    let extract_res = (|| -> Result<u64, String> {
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| format!("zip entry error: {e}"))?;
        if entry.size() > MAX_OTA_ZIP_BYTES {
            return Err("OTA package exceeds 512 MiB limit".to_string());
        }
        let out_file =
            File::create(&tmp_path).map_err(|e| format!("create tmp aisupd failed: {e}"))?;
        let mut writer = BufWriter::with_capacity(64 * 1024, out_file);
        let mut limited = (&mut entry).take(MAX_OTA_ZIP_BYTES + 1);
        let written = std::io::copy(&mut limited, &mut writer)
            .map_err(|e| format!("extract .aisupd from zip failed: {e}"))?;
        writer.flush().map_err(|e| format!("flush failed: {e}"))?;
        if written == 0 {
            return Err("压缩包内的 .aisupd 文件为空".to_string());
        }
        if written > MAX_OTA_ZIP_BYTES {
            return Err("OTA package exceeds 512 MiB limit".to_string());
        }
        validate_aisupd_tar(&tmp_path)?;
        fs::rename(&tmp_path, &dest_path).map_err(|e| format!("commit .aisupd failed: {e}"))?;
        Ok(written)
    })();

    match extract_res {
        Ok(written) => Ok(Some((safe_name, dest_path, written))),
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            Err(e)
        }
    }
}

/// Schedule a clean system reboot after 400ms so `baseos-update` can apply a staged `.aisupd`.
pub fn schedule_system_reboot() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(400));
        let _ = Command::new("sync").status();
        if Path::new("/usr/sbin/fluxos-reboot").is_file() {
            let _ = Command::new("/usr/sbin/fluxos-reboot").status();
        } else {
            let _ = Command::new("reboot").status();
        }
    });
}

// ---------------------------------------------------------------------------
// System & Emulator Logs
// ---------------------------------------------------------------------------

fn is_allowed_tmp_log_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let is_log_ext = lower.ends_with(".log") || lower.ends_with(".log.1");
    if !is_log_ext {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "fluxui",
        "retroarch",
        "baseos",
        "wayland",
        "weston",
        "ppsspp",
        "dolphin",
        "flycast",
        "duckstation",
        "mupen",
        "yabasanshiro",
        "vita3k",
        "portmaster",
        "emmc",
    ];
    PREFIXES.iter().any(|p| lower.starts_with(p))
}

pub fn discover_logs_in(tmp_dir: &Path, extra_dirs: &[PathBuf]) -> Vec<LogEntry> {
    let mut out: Vec<LogEntry> = Vec::new();
    let mut seen = std::collections::HashSet::new();

    let mut push_file = |path: PathBuf, id_prefix: &str| {
        let Ok(meta) = fs::metadata(&path) else {
            return;
        };
        if !meta.is_file() {
            return;
        }
        let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !seen.insert(canon) {
            return;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown.log")
            .to_string();
        out.push(LogEntry {
            id: format!("{id_prefix}:{name}"),
            name,
            path: path.to_string_lossy().into_owned(),
            size_bytes: meta.len(),
            mtime_unix: file_mtime_unix(&meta),
        });
    };

    if let Ok(entries) = fs::read_dir(tmp_dir) {
        for e in entries.flatten() {
            let p = e.path();
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if is_allowed_tmp_log_name(name) {
                    push_file(p, "tmp");
                }
            }
        }
    }

    for (idx, dir) in extra_dirs.iter().enumerate() {
        if !dir.is_dir() {
            continue;
        }
        if let Ok(entries) = fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                let is_log = p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    let l = n.to_ascii_lowercase();
                    l.ends_with(".log") || l.ends_with(".txt")
                });
                if is_log {
                    push_file(p, &format!("extra{idx}"));
                }
            }
        }
    }

    out.sort_by(|a, b| {
        b.mtime_unix
            .cmp(&a.mtime_unix)
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

pub fn read_log_tail(path: &Path, max_lines: usize, max_bytes: usize) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| format!("open log failed: {e}"))?;
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let read_len = len.min(max_bytes as u64);
    if len > read_len {
        let _ = f.seek(SeekFrom::Start(len - read_len));
    }
    let mut buf = Vec::with_capacity(read_len as usize);
    f.take(max_bytes as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("read log failed: {e}"))?;
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    Ok(lines[start..].join("\n"))
}

fn collect_system_info_text(version: &str) -> String {
    let mut info = String::new();
    info.push_str(&format!("FluxOS Version: {version}\n"));
    if let Ok(kv) = fs::read_to_string("/proc/version") {
        info.push_str(&format!("Kernel: {}\n", kv.trim()));
    }
    if let Ok(up) = fs::read_to_string("/proc/uptime") {
        info.push_str(&format!("Uptime: {}\n", up.trim()));
    }
    if let Ok(out) = Command::new("df").args(["-h"]).output() {
        if out.status.success() {
            info.push_str("\n--- Disk Usage (df -h) ---\n");
            info.push_str(&String::from_utf8_lossy(&out.stdout));
        }
    }
    info
}

pub fn build_logs_zip(
    version: &str,
    tmp_dir: &Path,
    extra_dirs: &[PathBuf],
) -> Result<Vec<u8>, String> {
    let logs = discover_logs_in(tmp_dir, extra_dirs);
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        zw.start_file("system_info.txt", opts)
            .map_err(|e| format!("zip write error: {e}"))?;
        zw.write_all(collect_system_info_text(version).as_bytes())
            .map_err(|e| format!("zip write error: {e}"))?;

        for entry in &logs {
            let p = Path::new(&entry.path);
            let Ok(mut f) = File::open(p) else {
                continue;
            };
            let len = f.metadata().map(|m| m.len()).unwrap_or(0);
            if len > MAX_LOG_FILE_ZIP_BYTES {
                let _ = f.seek(SeekFrom::Start(len - MAX_LOG_FILE_ZIP_BYTES));
            }
            let mut data = Vec::with_capacity(len.min(MAX_LOG_FILE_ZIP_BYTES) as usize);
            if f.take(MAX_LOG_FILE_ZIP_BYTES).read_to_end(&mut data).is_err() {
                continue;
            }
            let arc_name = format!("logs/{}", entry.id.replace(':', "_"));
            if zw.start_file(&arc_name, opts).is_ok() {
                let _ = zw.write_all(&data);
            }
        }
        zw.finish().map_err(|e| format!("zip finish error: {e}"))?;
    }
    Ok(cursor.into_inner())
}

/// Safely truncate discovered log files in place so active open fds keep logging.
pub fn clear_logs_in(tmp_dir: &Path, extra_dirs: &[PathBuf]) -> ClearLogsResult {
    let logs = discover_logs_in(tmp_dir, extra_dirs);
    let mut cleared_files = 0usize;
    let mut freed_bytes = 0u64;
    for entry in &logs {
        let p = Path::new(&entry.path);
        if OpenOptions::new().write(true).truncate(true).open(p).is_ok() {
            cleared_files += 1;
            freed_bytes = freed_bytes.saturating_add(entry.size_bytes);
        }
    }
    ClearLogsResult {
        cleared_files,
        freed_bytes,
    }
}

// ---------------------------------------------------------------------------
// Scoped Online File Manager
// ---------------------------------------------------------------------------

pub fn sanitize_fs_rel_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim().trim_start_matches('/');
    if trimmed.is_empty() {
        return Ok(PathBuf::new());
    }
    if trimmed.contains('\\') || trimmed.contains('\0') {
        return Err("invalid characters in path".to_string());
    }
    let mut out = PathBuf::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err("path traversal is not allowed".to_string());
        }
        out.push(seg);
    }
    Ok(out)
}

pub fn resolve_fs_target(root_dir: &Path, rel: &str) -> Result<(PathBuf, PathBuf), String> {
    if !root_dir.exists() {
        fs::create_dir_all(root_dir).map_err(|e| format!("create root dir failed: {e}"))?;
    }
    let canon_root =
        fs::canonicalize(root_dir).map_err(|e| format!("canonicalize root failed: {e}"))?;
    let clean_rel = sanitize_fs_rel_path(rel)?;
    let candidate = canon_root.join(&clean_rel);

    let mut check = candidate.as_path();
    while !check.exists() {
        match check.parent() {
            Some(p) => check = p,
            None => break,
        }
    }
    let canon_check =
        fs::canonicalize(check).map_err(|e| format!("canonicalize target failed: {e}"))?;
    if !canon_check.starts_with(&canon_root) {
        return Err("access outside root directory is forbidden".to_string());
    }
    Ok((candidate, clean_rel))
}

pub fn list_fs_dir(root_dir: &Path, rel: &str) -> Result<(String, Vec<FsEntry>), String> {
    let (target, clean_rel) = resolve_fs_target(root_dir, rel)?;
    if !target.is_dir() {
        return Err("target path is not a directory".to_string());
    }
    let mut entries: Vec<FsEntry> = Vec::new();
    let rd = fs::read_dir(&target).map_err(|e| format!("read_dir failed: {e}"))?;
    for item in rd.flatten() {
        let p = item.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let is_dir = meta.is_dir();
        let size_bytes = if is_dir { 0 } else { meta.len() };
        let child_rel = if clean_rel.as_os_str().is_empty() {
            name.to_string()
        } else {
            format!("{}/{name}", clean_rel.to_string_lossy())
        };
        entries.push(FsEntry {
            name: name.to_string(),
            rel_path: child_rel,
            is_dir,
            size_bytes,
            mtime_unix: file_mtime_unix(&meta),
        });
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    Ok((clean_rel.to_string_lossy().into_owned(), entries))
}

pub fn mkdir_in_root(root_dir: &Path, rel_dir: &str, name: &str) -> Result<String, String> {
    let safe_name =
        sanitize_plain_filename(name).ok_or_else(|| "invalid directory name".to_string())?;
    let (parent, clean_parent) = resolve_fs_target(root_dir, rel_dir)?;
    if !parent.is_dir() {
        return Err("parent directory does not exist".to_string());
    }
    let dest = parent.join(&safe_name);
    if dest.exists() {
        return Err("target already exists".to_string());
    }
    fs::create_dir(&dest).map_err(|e| format!("mkdir failed: {e}"))?;
    let rel = if clean_parent.as_os_str().is_empty() {
        safe_name
    } else {
        format!("{}/{safe_name}", clean_parent.to_string_lossy())
    };
    Ok(rel)
}

pub fn rename_in_root(root_dir: &Path, rel_path: &str, new_name: &str) -> Result<String, String> {
    let safe_name =
        sanitize_plain_filename(new_name).ok_or_else(|| "invalid new name".to_string())?;
    let (src, clean_rel) = resolve_fs_target(root_dir, rel_path)?;
    if clean_rel.as_os_str().is_empty() {
        return Err("cannot rename root directory".to_string());
    }
    if !src.exists() {
        return Err("source path not found".to_string());
    }
    let parent = src.parent().ok_or_else(|| "invalid parent".to_string())?;
    let dst = parent.join(&safe_name);
    if dst.exists() {
        return Err("target name already exists".to_string());
    }
    fs::rename(&src, &dst).map_err(|e| format!("rename failed: {e}"))?;
    let new_rel = match clean_rel.parent() {
        Some(p) if !p.as_os_str().is_empty() => format!("{}/{safe_name}", p.to_string_lossy()),
        _ => safe_name,
    };
    Ok(new_rel)
}

pub fn delete_in_root(root_dir: &Path, rel_path: &str) -> Result<(), String> {
    let (target, clean_rel) = resolve_fs_target(root_dir, rel_path)?;
    if clean_rel.as_os_str().is_empty() {
        return Err("cannot delete root directory".to_string());
    }
    if !target.exists() {
        return Err("target not found".to_string());
    }
    if target.is_dir() {
        fs::remove_dir_all(&target).map_err(|e| format!("remove_dir_all failed: {e}"))
    } else {
        fs::remove_file(&target).map_err(|e| format!("remove_file failed: {e}"))
    }
}

// ---------------------------------------------------------------------------
// HTTP Route Dispatcher (`/api/ops/*`)
// ---------------------------------------------------------------------------

fn json_resp(status: u16, value: serde_json::Value) -> Response<Cursor<Vec<u8>>> {
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp = Response::from_data(body).with_status_code(StatusCode(status));
    if let Ok(h) = Header::from_bytes("Content-Type", "application/json; charset=utf-8") {
        resp.add_header(h);
    }
    resp
}

fn err_resp(status: u16, msg: &str) -> Response<Cursor<Vec<u8>>> {
    json_resp(status, json!({ "error": msg }))
}

fn url_decode_ops(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_val(raw_url: &str, key: &str) -> Option<String> {
    let query = raw_url.split_once('?')?.1;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(url_decode_ops(&v.replace('+', " ")));
            }
        }
    }
    None
}

fn header_val_ops(req: &Request, name: &'static str) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| url_decode_ops(h.value.as_str()))
}

fn read_json_body<T: for<'de> Deserialize<'de>>(req: &mut Request) -> Result<T, String> {
    let mut buf = Vec::new();
    let mut limited = req.as_reader().take(64 * 1024 + 1);
    limited
        .read_to_end(&mut buf)
        .map_err(|_| "failed to read request body".to_string())?;
    if buf.len() > 64 * 1024 {
        return Err("request body too large".to_string());
    }
    serde_json::from_slice(&buf).map_err(|e| format!("invalid json: {e}"))
}

fn resolve_named_fs_root(ctx: &WebServerContext, key: &str) -> Option<(&'static str, PathBuf)> {
    match key {
        "" | "sdcard" => {
            let p = if Path::new("/mnt/sdcard").is_dir() {
                PathBuf::from("/mnt/sdcard")
            } else {
                ctx.games_dir
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| ctx.games_dir.clone())
            };
            Some(("sdcard", p))
        }
        "games" => Some(("games", ctx.games_dir.clone())),
        "saves" => Some(("saves", ctx.saves_dir.clone())),
        "mods" => Some((
            "mods",
            ctx.mods_roots
                .last()
                .cloned()
                .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Mods")),
        )),
        "wallpapers" => Some(("wallpapers", ctx.wallpapers_dir.clone())),
        "bezels" => Some(("bezels", ctx.bezels_dir.clone())),
        "cheats" => Some(("cheats", ctx.cheats_dir.clone())),
        _ => None,
    }
}

fn resolve_storage_target_dir(ctx: &WebServerContext) -> PathBuf {
    if Path::new("/mnt/sdcard").is_dir() {
        PathBuf::from("/mnt/sdcard")
    } else {
        ctx.games_dir
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| ctx.games_dir.clone())
    }
}

fn extra_log_dirs(ctx: &WebServerContext) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(parent) = ctx.user_prefs_path.parent() {
        let log_dir = parent.join("logs");
        if log_dir.is_dir() {
            dirs.push(log_dir);
        }
    }
    dirs
}

fn emmc_hook_status_json() -> serde_json::Value {
    const BIN: &str = "/usr/sbin/fluxos-emmc-roms-hook";
    const PROMPT_MARKER: &str = "/run/fluxos-emmc-roms-prompt-pending";
    let pending_prompt = Path::new(PROMPT_MARKER).exists();
    if !Path::new(BIN).exists() {
        return json!({
            "available": false,
            "status": "unavailable",
            "pending_prompt": pending_prompt,
        });
    }
    let status = match Command::new(BIN).arg("status").output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let raw = if stdout.trim().is_empty() {
                stderr.trim()
            } else {
                stdout.trim()
            };
            let lower = raw.to_ascii_lowercase();
            if lower.contains("not_installed") || lower.contains("not-installed") || lower == "absent"
            {
                "not_installed"
            } else if lower.contains("installed") {
                "installed"
            } else if lower.contains("unsupported") {
                "unsupported_emmc"
            } else if lower.contains("storage") && lower.contains("unavail") {
                "storage_unavailable"
            } else if raw.is_empty() {
                "unavailable"
            } else {
                raw
            }
            .to_string()
        }
        Err(_) => "unavailable".to_string(),
    };
    json!({
        "available": true,
        "status": status,
        "pending_prompt": pending_prompt,
    })
}

pub(crate) fn handle_ops_request(
    mut req: Request,
    ctx: &WebServerContext,
    raw_url: &str,
    path: &str,
) {
    let method = req.method().clone();
    let resp = match (method, path) {
        // ---- eMMC Stock ROMs Hook (`baseos-emmc-roms-hook`) ----
        (Method::Get, "/api/ops/emmc-hook") => {
            let st = emmc_hook_status_json();
            json_resp(200, st)
        }
        (Method::Post, "/api/ops/emmc-hook") => {
            #[derive(Deserialize)]
            struct EmmcHookReq {
                action: String,
            }
            match read_json_body::<EmmcHookReq>(&mut req) {
                Ok(body) => {
                    let args: &[&str] = match body.action.trim() {
                        "install" => &["install"],
                        "uninstall" => &["uninstall"],
                        "skip" => &["prompt-first-boot", "--choice", "no"],
                        other => {
                            let _ = req.respond(err_resp(
                                400,
                                &format!("unsupported action: {other}"),
                            ));
                            return;
                        }
                    };
                    let bin = "/usr/sbin/fluxos-emmc-roms-hook";
                    if !Path::new(bin).exists() {
                        err_resp(400, "fluxos-emmc-roms-hook not available on this host")
                    } else {
                        match Command::new(bin).args(args).output() {
                            Ok(out) => {
                                let stdout =
                                    String::from_utf8_lossy(&out.stdout).trim().to_string();
                                let stderr =
                                    String::from_utf8_lossy(&out.stderr).trim().to_string();
                                let mut st = emmc_hook_status_json();
                                if let Some(obj) = st.as_object_mut() {
                                    obj.insert("ok".into(), json!(out.status.success()));
                                    obj.insert("action".into(), json!(body.action));
                                    obj.insert(
                                        "output".into(),
                                        json!(if stdout.is_empty() { stderr } else { stdout }),
                                    );
                                }
                                let code = if out.status.success() { 200 } else { 400 };
                                json_resp(code, st)
                            }
                            Err(e) => err_resp(500, &format!("exec hook failed: {e}")),
                        }
                    }
                }
                Err(e) => err_resp(400, &e),
            }
        }

        // ---- Combined System Health Summary (Clock + Storage) ----
        (Method::Get, "/api/ops/health") => {
            let cfg_path = syshealth::ClockConfig::path_for_prefs(&ctx.user_prefs_path);
            let cfg = syshealth::ClockConfig::load(&cfg_path);
            let clock = syshealth::clock_status(&cfg);
            let target = resolve_storage_target_dir(ctx);
            let storage = syshealth::inspect_storage_health(&target);
            let storage_val = serde_json::to_value(&storage).unwrap_or_else(|_| json!({}));
            let healthy = storage_val["status"]
                .as_str()
                .is_some_and(|s| s == "healthy" || s == "ok");
            json_resp(
                200,
                json!({
                    "ok": true,
                    "healthy": healthy,
                    "version": ctx.version,
                    "clock": clock,
                    "storage": storage_val,
                }),
            )
        }

        // ---- OTA ----
        (Method::Get, "/api/ops/ota/status") => {
            let pkg = resolve_package_dir();
            let st = ota_status(&ctx.version, pkg.as_deref());
            json_resp(200, serde_json::to_value(st).unwrap_or_else(|_| json!({})))
        }
        (Method::Get, "/api/ops/ota/check") => {
            json_resp(200, check_github_latest_release(&ctx.version))
        }
        (Method::Post, "/api/ops/ota/upload") => {
            let raw_name = header_val_ops(&req, "X-Filename")
                .or_else(|| query_val(raw_url, "filename"))
                .unwrap_or_default();
            let is_aisupd = raw_name.trim().to_ascii_lowercase().ends_with(".aisupd");
            let nanos = std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);

            if is_aisupd {
                let safe_name = sanitize_plain_filename(&raw_name)
                    .filter(|n| n.to_ascii_lowercase().ends_with(".aisupd"))
                    .unwrap_or_else(|| "fluxos-update.aisupd".to_string());
                let sd_root = resolve_storage_target_dir(ctx);
                if !sd_root.is_dir() {
                    let _ = req.respond(err_resp(400, "未检测到可写的 TF 卡根目录"));
                    return;
                }
                let tmp_path = sd_root.join(format!(".{safe_name}.{nanos}.tmp"));
                let dest_path = sd_root.join(&safe_name);
                let write_res = (|| -> Result<u64, String> {
                    let file = File::create(&tmp_path)
                        .map_err(|e| format!("create tmp aisupd failed: {e}"))?;
                    let mut writer = BufWriter::with_capacity(64 * 1024, file);
                    let mut limited = req.as_reader().take(MAX_OTA_ZIP_BYTES + 1);
                    let written = std::io::copy(&mut limited, &mut writer)
                        .map_err(|e| format!("stream copy failed: {e}"))?;
                    writer.flush().map_err(|e| format!("flush failed: {e}"))?;
                    if written == 0 {
                        return Err("上传的 .aisupd 文件为空".to_string());
                    }
                    if written > MAX_OTA_ZIP_BYTES {
                        return Err("OTA package exceeds 512 MiB limit".to_string());
                    }
                    Ok(written)
                })();
                let out = match write_res {
                    Ok(written) => match validate_aisupd_tar(&tmp_path) {
                        Ok(()) => match fs::rename(&tmp_path, &dest_path) {
                            Ok(()) => json_resp(
                                200,
                                json!({
                                    "ok": true,
                                    "kind": "aisupd",
                                    "filename": safe_name,
                                    "dest_path": dest_path.to_string_lossy(),
                                    "size_bytes": written,
                                }),
                            ),
                            Err(e) => err_resp(500, &format!("commit .aisupd failed: {e}")),
                        },
                        Err(e) => err_resp(400, &e),
                    },
                    Err(e) => err_resp(400, &e),
                };
                let _ = fs::remove_file(&tmp_path);
                out
            } else {
                let sd_root = resolve_storage_target_dir(ctx);
                let pkg_dir = resolve_package_dir();
                // Stage uploaded ZIP on the TF card storage partition (`/mnt/sdcard`)
                // instead of `pkg_dir` (`/opt/fluxui` on the 256 MiB rootfs) or `/tmp`
                // tmpfs so 130+ MiB GitHub Actions `.zip` archives never hit ENOSPC.
                let stage_dir = if sd_root.is_dir() {
                    sd_root.clone()
                } else if let Some(ref pkg) = pkg_dir {
                    pkg.clone()
                } else {
                    let _ = req.respond(err_resp(
                        400,
                        "未检测到可写的 TF 卡根目录或 FluxOS 安装目录",
                    ));
                    return;
                };
                let tmp_zip = stage_dir.join(format!(".ota_upload_{nanos}.zip"));
                let write_res = (|| -> Result<u64, String> {
                    let file = File::create(&tmp_zip)
                        .map_err(|e| format!("create tmp ota zip failed: {e}"))?;
                    let mut writer = BufWriter::with_capacity(64 * 1024, file);
                    let mut limited = req.as_reader().take(MAX_OTA_ZIP_BYTES + 1);
                    let written = std::io::copy(&mut limited, &mut writer)
                        .map_err(|e| format!("stream copy failed: {e}"))?;
                    writer.flush().map_err(|e| format!("flush failed: {e}"))?;
                    if written > MAX_OTA_ZIP_BYTES {
                        return Err("OTA package exceeds 512 MiB limit".to_string());
                    }
                    Ok(written)
                })();
                let out = match write_res {
                    Ok(_) => match try_extract_aisupd_from_zip(&tmp_zip, &sd_root, nanos) {
                        Ok(Some((safe_name, dest_path, written))) => json_resp(
                            200,
                            json!({
                                "ok": true,
                                "kind": "aisupd",
                                "filename": safe_name,
                                "dest_path": dest_path.to_string_lossy(),
                                "size_bytes": written,
                            }),
                        ),
                        Ok(None) => match pkg_dir {
                            Some(pkg_dir) => match apply_ota_zip(&tmp_zip, &pkg_dir) {
                                Ok(res) => json_resp(
                                    200,
                                    json!({
                                        "ok": true,
                                        "kind": "fluxui_zip",
                                        "files_updated": res.files_updated,
                                        "binary_arch": res.binary_arch,
                                        "backed_up": res.backed_up,
                                        "package_dir": res.package_dir,
                                    }),
                                ),
                                Err(e) => err_resp(400, &e),
                            },
                            None => err_resp(
                                400,
                                "未检测到可写的 FluxOS 安装目录（FLUXOS_PACKAGE_DIR / bin/fluxui）",
                            ),
                        },
                        Err(e) => err_resp(400, &e),
                    },
                    Err(e) => err_resp(400, &e),
                };
                let _ = fs::remove_file(&tmp_zip);
                out
            }
        }
        (Method::Post, "/api/ops/ota/rollback") => {
            let Some(pkg_dir) = resolve_package_dir() else {
                let _ = req.respond(err_resp(400, "未检测到安装目录"));
                return;
            };
            match rollback_ota(&pkg_dir) {
                Ok(restored) => json_resp(200, json!({ "ok": true, "restored": restored })),
                Err(e) => err_resp(400, &e),
            }
        }
        (Method::Post, "/api/ops/ota/restart") => {
            if resolve_package_dir().is_none() {
                err_resp(400, "当前运行环境不支持自动重启前端")
            } else {
                schedule_frontend_restart();
                json_resp(
                    200,
                    json!({ "ok": true, "message": "FluxOS 正在重启以应用新版本..." }),
                )
            }
        }
        (Method::Post, "/api/ops/ota/reboot") => {
            schedule_system_reboot();
            json_resp(
                200,
                json!({ "ok": true, "message": "设备正在重启以进入系统升级..." }),
            )
        }

        // ---- PortMaster Online/Offline/Upload Install & GUI Adaptation ----
        (Method::Get, "/api/ops/portmaster") => {
            let cfg_path = flux_core::PortMasterConfig::path_for_prefs(&ctx.user_prefs_path);
            let cfg = flux_core::PortMasterConfig::load(&cfg_path);
            let st = flux_core::inspect_portmaster_status_in(&cfg, Some(&ctx.games_dir));
            json_resp(200, serde_json::to_value(st).unwrap_or_else(|_| json!({})))
        }
        (Method::Post, "/api/ops/portmaster/config") => {
            #[derive(Deserialize)]
            struct PmPatch {
                enabled: Option<bool>,
                swap_ab: Option<bool>,
                language: Option<String>,
                font_scale: Option<f32>,
                line_height_scale: Option<f32>,
                use_pocket_ais_theme: Option<bool>,
                color_scheme: Option<String>,
                download_source: Option<String>,
            }
            match read_json_body::<PmPatch>(&mut req) {
                Ok(p) => {
                    if let Some(ref src) = p.download_source {
                        if let Err(e) = flux_core::resolve_portmaster_download_url(Some(src)) {
                            let _ = req.respond(err_resp(400, &e));
                            return;
                        }
                    }
                    let cfg_path =
                        flux_core::PortMasterConfig::path_for_prefs(&ctx.user_prefs_path);
                    let mut cfg = flux_core::PortMasterConfig::load(&cfg_path);
                    if let Some(v) = p.enabled {
                        cfg.enabled = v;
                    }
                    if let Some(v) = p.swap_ab {
                        cfg.swap_ab = v;
                    }
                    if let Some(v) = p.language {
                        cfg.language = v;
                    }
                    if let Some(v) = p.font_scale {
                        cfg.font_scale = v;
                    }
                    if let Some(v) = p.line_height_scale {
                        cfg.line_height_scale = v;
                    }
                    if let Some(v) = p.use_pocket_ais_theme {
                        cfg.use_pocket_ais_theme = v;
                    }
                    if let Some(v) = p.color_scheme {
                        cfg.color_scheme = v;
                    }
                    if let Some(v) = p.download_source {
                        cfg.download_source = v;
                    }
                    let cfg = cfg.sanitized();
                    if let Err(e) = cfg.save(&cfg_path) {
                        err_resp(500, &e)
                    } else {
                        let report = if cfg.enabled {
                            Some(flux_core::apply_portmaster_adaptation_in(
                                &cfg,
                                Some(&ctx.games_dir),
                            ))
                        } else {
                            None
                        };
                        let st =
                            flux_core::inspect_portmaster_status_in(&cfg, Some(&ctx.games_dir));
                        json_resp(
                            200,
                            json!({
                                "ok": true,
                                "status": st,
                                "report": report,
                            }),
                        )
                    }
                }
                Err(e) => err_resp(400, &e),
            }
        }
        (Method::Post, "/api/ops/portmaster/apply") => {
            let cfg_path = flux_core::PortMasterConfig::path_for_prefs(&ctx.user_prefs_path);
            let cfg = flux_core::PortMasterConfig::load(&cfg_path);
            let report = flux_core::apply_portmaster_adaptation_in(&cfg, Some(&ctx.games_dir));
            let st = flux_core::inspect_portmaster_status_in(&cfg, Some(&ctx.games_dir));
            json_resp(
                200,
                json!({
                    "ok": true,
                    "status": st,
                    "report": report,
                }),
            )
        }
        (Method::Post, "/api/ops/portmaster/install") => {
            #[derive(Default, Deserialize)]
            struct InstallReq {
                url: Option<String>,
                source: Option<String>,
                mode: Option<String>,
                #[serde(default)]
                fallback_offline: bool,
            }
            let body_req = read_json_body::<InstallReq>(&mut req).unwrap_or_default();
            let is_offline = body_req
                .mode
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case("offline"));
            let custom_src = body_req.source.as_deref().or(body_req.url.as_deref());
            let res = if is_offline {
                install_portmaster_offline(&ctx.games_dir, &ctx.user_prefs_path, None)
            } else {
                install_portmaster_online(
                    &ctx.games_dir,
                    &ctx.user_prefs_path,
                    custom_src,
                    body_req.fallback_offline,
                )
            };
            let cfg_path = flux_core::PortMasterConfig::path_for_prefs(&ctx.user_prefs_path);
            let cfg = flux_core::PortMasterConfig::load(&cfg_path);
            match res {
                Ok(install) => {
                    ctx.reload_seq.fetch_add(1, Ordering::Release);
                    let st = flux_core::inspect_portmaster_status_in(&cfg, Some(&ctx.games_dir));
                    json_resp(
                        200,
                        json!({
                            "ok": true,
                            "install": install,
                            "status": st,
                        }),
                    )
                }
                Err(e) => {
                    let st = flux_core::inspect_portmaster_status_in(&cfg, Some(&ctx.games_dir));
                    json_resp(
                        502,
                        json!({
                            "ok": false,
                            "error": e,
                            "offline_available": st.offline_available,
                        }),
                    )
                }
            }
        }
        (Method::Post, "/api/ops/portmaster/upload") => {
            let raw_name = header_val_ops(&req, "X-Filename")
                .unwrap_or_else(|| "PortMaster.zip".to_string());
            let tmp_zip = std::env::temp_dir().join(format!(
                "fluxui_pm_upload_{}.zip",
                std::time::SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0)
            ));
            let write_res = (|| -> Result<u64, String> {
                let file = File::create(&tmp_zip)
                    .map_err(|e| format!("create tmp PortMaster zip failed: {e}"))?;
                let mut writer = BufWriter::with_capacity(64 * 1024, file);
                let mut limited = req.as_reader().take(MAX_PORTMASTER_ZIP_BYTES + 1);
                let written = std::io::copy(&mut limited, &mut writer)
                    .map_err(|e| format!("stream copy failed: {e}"))?;
                writer.flush().map_err(|e| format!("flush failed: {e}"))?;
                if written == 0 {
                    return Err("上传的文件为空".to_string());
                }
                if written > MAX_PORTMASTER_ZIP_BYTES {
                    return Err("PortMaster.zip 超过 128 MiB 限制".to_string());
                }
                Ok(written)
            })();
            let out = match write_res {
                Ok(_) => match install_portmaster_from_zip(
                    &tmp_zip,
                    &ctx.games_dir,
                    &ctx.user_prefs_path,
                    raw_name,
                    "upload",
                    None,
                ) {
                    Ok(install) => {
                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                        let cfg_path =
                            flux_core::PortMasterConfig::path_for_prefs(&ctx.user_prefs_path);
                        let cfg = flux_core::PortMasterConfig::load(&cfg_path);
                        let st =
                            flux_core::inspect_portmaster_status_in(&cfg, Some(&ctx.games_dir));
                        json_resp(
                            200,
                            json!({
                                "ok": true,
                                "install": install,
                                "status": st,
                            }),
                        )
                    }
                    Err(e) => err_resp(400, &e),
                },
                Err(e) => err_resp(400, &e),
            };
            let _ = fs::remove_file(&tmp_zip);
            out
        }

        // ---- System Clock (SNTP + Timezone) ----
        (Method::Get, "/api/ops/clock") => {
            let cfg_path = syshealth::ClockConfig::path_for_prefs(&ctx.user_prefs_path);
            let cfg = syshealth::ClockConfig::load(&cfg_path);
            let st = syshealth::clock_status(&cfg);
            json_resp(200, serde_json::to_value(st).unwrap_or_else(|_| json!({})))
        }
        (Method::Post, "/api/ops/clock/config") => {
            #[derive(Deserialize)]
            struct ClockPatch {
                timezone: Option<String>,
                ntp_enabled: Option<bool>,
                ntp_server: Option<String>,
            }
            match read_json_body::<ClockPatch>(&mut req) {
                Ok(p) => {
                    let cfg_path = syshealth::ClockConfig::path_for_prefs(&ctx.user_prefs_path);
                    let mut cfg = syshealth::ClockConfig::load(&cfg_path);
                    let mut tz_msg = String::new();
                    if let Some(ref tz) = p.timezone {
                        match syshealth::apply_timezone(tz) {
                            Ok(res) => {
                                cfg.timezone = res.timezone;
                                tz_msg = res.message;
                            }
                            Err(e) => {
                                let _ = req.respond(err_resp(400, &e));
                                return;
                            }
                        }
                    }
                    if let Some(en) = p.ntp_enabled {
                        cfg.ntp_enabled = en;
                    }
                    if let Some(srv) = p.ntp_server {
                        let s = srv.trim();
                        if !s.is_empty() {
                            cfg.ntp_server = s.to_string();
                        }
                    }
                    if let Err(e) = cfg.save(&cfg_path) {
                        err_resp(500, &e)
                    } else {
                        let st = syshealth::clock_status(&cfg);
                        json_resp(
                            200,
                            json!({
                                "ok": true,
                                "message": if tz_msg.is_empty() { "时钟配置已保存".to_string() } else { tz_msg },
                                "status": st,
                            }),
                        )
                    }
                }
                Err(e) => err_resp(400, &e),
            }
        }
        (Method::Post, "/api/ops/clock/sync") => {
            #[derive(Default, Deserialize)]
            struct SyncReq {
                server: Option<String>,
            }
            let body_req = read_json_body::<SyncReq>(&mut req).unwrap_or_default();
            let cfg_path = syshealth::ClockConfig::path_for_prefs(&ctx.user_prefs_path);
            let mut cfg = syshealth::ClockConfig::load(&cfg_path);
            let target_srv = body_req
                .server
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&cfg.ntp_server)
                .to_string();
            match syshealth::sync_clock_sntp(Some(&target_srv), true) {
                Ok(res) => {
                    cfg.last_sync_unix = res.unix_secs;
                    cfg.last_sync_server = res.server.clone();
                    let _ = cfg.save(&cfg_path);
                    json_resp(200, serde_json::to_value(res).unwrap_or_else(|_| json!({})))
                }
                Err(e) => err_resp(502, &e),
            }
        }

        // ---- Storage Health & fsck Self-Healing ----
        (Method::Get, "/api/ops/storage") => {
            let target = resolve_storage_target_dir(ctx);
            let health = syshealth::inspect_storage_health(&target);
            json_resp(
                200,
                serde_json::to_value(health).unwrap_or_else(|_| json!({})),
            )
        }
        (Method::Post, "/api/ops/storage/repair") => {
            #[derive(Deserialize)]
            struct RepairReq {
                mode: syshealth::StorageRepairMode,
            }
            match read_json_body::<RepairReq>(&mut req) {
                Ok(r) => {
                    let target = resolve_storage_target_dir(ctx);
                    match syshealth::repair_storage(&target, r.mode) {
                        Ok(res) => json_resp(
                            200,
                            serde_json::to_value(res).unwrap_or_else(|_| json!({})),
                        ),
                        Err(e) => err_resp(400, &e),
                    }
                }
                Err(e) => err_resp(400, &e),
            }
        }

        // ---- Logs ----
        (Method::Get, "/api/ops/logs") => {
            let extra = extra_log_dirs(ctx);
            let logs = discover_logs_in(Path::new("/tmp"), &extra);
            json_resp(200, json!({ "logs": logs }))
        }
        (Method::Get, "/api/ops/logs/tail") => {
            let id = query_val(raw_url, "id").unwrap_or_default();
            let lines = query_val(raw_url, "lines")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(120)
                .clamp(10, 500);
            let extra = extra_log_dirs(ctx);
            let logs = discover_logs_in(Path::new("/tmp"), &extra);
            if let Some(entry) = logs.into_iter().find(|l| l.id == id) {
                match read_log_tail(Path::new(&entry.path), lines, 64 * 1024) {
                    Ok(content) => json_resp(
                        200,
                        json!({
                            "id": entry.id,
                            "name": entry.name,
                            "size_bytes": entry.size_bytes,
                            "content": content,
                        }),
                    ),
                    Err(e) => err_resp(500, &e),
                }
            } else {
                err_resp(404, "log file not found")
            }
        }
        (Method::Get, "/api/ops/logs/export") => {
            let extra = extra_log_dirs(ctx);
            match build_logs_zip(&ctx.version, Path::new("/tmp"), &extra) {
                Ok(bytes) => {
                    let mut resp = Response::from_data(bytes).with_status_code(StatusCode(200));
                    if let Ok(h) = Header::from_bytes("Content-Type", "application/zip") {
                        resp.add_header(h);
                    }
                    if let Ok(h) = Header::from_bytes(
                        "Content-Disposition",
                        "attachment; filename=\"fluxui-logs.zip\"",
                    ) {
                        resp.add_header(h);
                    }
                    resp
                }
                Err(e) => err_resp(500, &e),
            }
        }
        (Method::Post, "/api/ops/logs/clear") => {
            let extra = extra_log_dirs(ctx);
            let res = clear_logs_in(Path::new("/tmp"), &extra);
            json_resp(
                200,
                json!({
                    "ok": true,
                    "cleared_files": res.cleared_files,
                    "freed_bytes": res.freed_bytes,
                }),
            )
        }

        // ---- File Manager ----
        (Method::Get, "/api/ops/fs/list") => {
            let root_key = query_val(raw_url, "root").unwrap_or_else(|| "sdcard".to_string());
            let rel = query_val(raw_url, "path").unwrap_or_default();
            let optional = matches!(
                query_val(raw_url, "optional").as_deref(),
                Some("1" | "true")
            );
            let Some((canonical_key, root_dir)) = resolve_named_fs_root(ctx, &root_key) else {
                let _ = req.respond(err_resp(400, "unknown fs root"));
                return;
            };
            if optional {
                match resolve_fs_target(&root_dir, &rel) {
                    Ok((target, clean_rel)) if !target.exists() => {
                        let _ = req.respond(json_resp(
                            200,
                            json!({
                                "root": canonical_key,
                                "path": clean_rel.to_string_lossy().replace('\\', "/"),
                                "entries": [],
                                "exists": false,
                            }),
                        ));
                        return;
                    }
                    Err(e) => {
                        let _ = req.respond(err_resp(403, &e));
                        return;
                    }
                    Ok(_) => {}
                }
            }
            match list_fs_dir(&root_dir, &rel) {
                Ok((clean_path, entries)) => json_resp(
                    200,
                    json!({
                        "root": canonical_key,
                        "path": clean_path,
                        "entries": entries,
                        "exists": true,
                    }),
                ),
                Err(e) => err_resp(400, &e),
            }
        }
        (Method::Get, "/api/ops/fs/download") => {
            let optional = matches!(
                query_val(raw_url, "optional").as_deref(),
                Some("1" | "true")
            );
            let root_key = query_val(raw_url, "root").unwrap_or_else(|| "sdcard".to_string());
            let rel = query_val(raw_url, "path").unwrap_or_default();
            let Some((_, root_dir)) = resolve_named_fs_root(ctx, &root_key) else {
                let _ = req.respond(err_resp(400, "unknown fs root"));
                return;
            };
            match resolve_fs_target(&root_dir, &rel) {
                Ok((target, clean_rel)) if target.is_file() && !clean_rel.as_os_str().is_empty() => {
                    match File::open(&target) {
                        Ok(file) => {
                            let fname = target
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("download.bin")
                                .replace('"', "_");
                            let mut resp = Response::from_file(file).with_status_code(StatusCode(200));
                            if let Ok(h) = Header::from_bytes(
                                "Content-Type",
                                "application/octet-stream",
                            ) {
                                resp.add_header(h);
                            }
                            if let Ok(h) = Header::from_bytes(
                                "Content-Disposition",
                                format!("attachment; filename=\"{fname}\""),
                            ) {
                                resp.add_header(h);
                            }
                            let _ = req.respond(resp);
                            return;
                        }
                        Err(e) => err_resp(500, &format!("open file failed: {e}")),
                    }
                }
                Ok((target, _)) if optional && !target.exists() => {
                    Response::from_data(Vec::new()).with_status_code(StatusCode(204))
                }
                Ok(_) => err_resp(404, "file not found"),
                Err(e) => err_resp(403, &e),
            }
        }
        (Method::Post, "/api/ops/fs/upload") => {
            let root_key = header_val_ops(&req, "X-Fs-Root").unwrap_or_else(|| "sdcard".into());
            let rel_dir = header_val_ops(&req, "X-Fs-Dir").unwrap_or_default();
            let raw_name = header_val_ops(&req, "X-Filename").unwrap_or_default();
            let Some((_, root_dir)) = resolve_named_fs_root(ctx, &root_key) else {
                let _ = req.respond(err_resp(400, "unknown fs root"));
                return;
            };
            let Some(filename) = sanitize_plain_filename(&raw_name) else {
                let _ = req.respond(err_resp(400, "invalid filename"));
                return;
            };
            let (target_dir, clean_dir) = match resolve_fs_target(&root_dir, &rel_dir) {
                Ok(v) if v.0.is_dir() => v,
                Ok(_) => {
                    let _ = req.respond(err_resp(404, "target directory not found"));
                    return;
                }
                Err(e) => {
                    let _ = req.respond(err_resp(403, &e));
                    return;
                }
            };
            let dest = target_dir.join(&filename);
            let tmp = target_dir.join(format!(".{filename}.uploading"));
            let written_res = (|| -> Result<u64, String> {
                let f = File::create(&tmp).map_err(|e| format!("create tmp failed: {e}"))?;
                let mut writer = BufWriter::with_capacity(64 * 1024, f);
                let mut limited = req.as_reader().take(MAX_ROM_UPLOAD_BYTES + 1);
                let written = std::io::copy(&mut limited, &mut writer)
                    .map_err(|e| format!("stream copy failed: {e}"))?;
                writer.flush().map_err(|e| format!("flush failed: {e}"))?;
                if written > MAX_ROM_UPLOAD_BYTES {
                    return Err("file exceeds 2GB limit".to_string());
                }
                Ok(written)
            })();
            match written_res {
                Ok(written) => {
                    if let Err(e) = fs::rename(&tmp, &dest) {
                        let _ = fs::remove_file(&tmp);
                        err_resp(500, &format!("rename failed: {e}"))
                    } else {
                        ctx.reload_seq.fetch_add(1, Ordering::Release);
                        let rel = if clean_dir.as_os_str().is_empty() {
                            filename.clone()
                        } else {
                            format!("{}/{filename}", clean_dir.to_string_lossy())
                        };
                        json_resp(200, json!({ "ok": true, "rel_path": rel, "size_bytes": written }))
                    }
                }
                Err(e) => {
                    let _ = fs::remove_file(&tmp);
                    err_resp(400, &e)
                }
            }
        }
        (Method::Post, "/api/ops/fs/mkdir") => {
            #[derive(Deserialize)]
            struct MkdirReq {
                #[serde(default)]
                root: String,
                #[serde(default)]
                path: String,
                name: String,
            }
            match read_json_body::<MkdirReq>(&mut req) {
                Ok(r) => match resolve_named_fs_root(ctx, &r.root) {
                    Some((_, root_dir)) => match mkdir_in_root(&root_dir, &r.path, &r.name) {
                        Ok(rel) => {
                            ctx.reload_seq.fetch_add(1, Ordering::Release);
                            json_resp(200, json!({ "ok": true, "rel_path": rel }))
                        }
                        Err(e) => err_resp(400, &e),
                    },
                    None => err_resp(400, "unknown fs root"),
                },
                Err(e) => err_resp(400, &e),
            }
        }
        (Method::Post, "/api/ops/fs/rename") => {
            #[derive(Deserialize)]
            struct RenameReq {
                #[serde(default)]
                root: String,
                path: String,
                new_name: String,
            }
            match read_json_body::<RenameReq>(&mut req) {
                Ok(r) => match resolve_named_fs_root(ctx, &r.root) {
                    Some((_, root_dir)) => match rename_in_root(&root_dir, &r.path, &r.new_name) {
                        Ok(rel) => {
                            ctx.reload_seq.fetch_add(1, Ordering::Release);
                            json_resp(200, json!({ "ok": true, "rel_path": rel }))
                        }
                        Err(e) => err_resp(400, &e),
                    },
                    None => err_resp(400, "unknown fs root"),
                },
                Err(e) => err_resp(400, &e),
            }
        }
        (Method::Delete, "/api/ops/fs") => {
            #[derive(Deserialize)]
            struct DeleteReq {
                #[serde(default)]
                root: String,
                path: String,
            }
            match read_json_body::<DeleteReq>(&mut req) {
                Ok(r) => match resolve_named_fs_root(ctx, &r.root) {
                    Some((_, root_dir)) => match delete_in_root(&root_dir, &r.path) {
                        Ok(()) => {
                            ctx.reload_seq.fetch_add(1, Ordering::Release);
                            json_resp(200, json!({ "ok": true }))
                        }
                        Err(e) => err_resp(400, &e),
                    },
                    None => err_resp(400, "unknown fs root"),
                },
                Err(e) => err_resp(400, &e),
            }
        }
        _ => err_resp(404, "unknown ops endpoint"),
    };
    let _ = req.respond(resp);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spawn_server_bind;
    use std::io::{BufRead, BufReader};
    use std::net::TcpStream;
    use std::sync::atomic::AtomicU64;
    use std::sync::{Arc, Mutex};

    fn make_fake_elf_aarch64() -> Vec<u8> {
        let mut b = vec![0u8; 64];
        b[0..4].copy_from_slice(b"\x7FELF");
        b[18..20].copy_from_slice(&183u16.to_le_bytes()); // EM_AARCH64
        b
    }

    fn make_zip_file(path: &Path, files: &[(&str, &[u8])]) {
        let f = File::create(path).unwrap();
        let mut zw = ZipWriter::new(f);
        let opts = SimpleFileOptions::default();
        for (name, data) in files {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }

    fn make_zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cur = Cursor::new(Vec::new());
        {
            let mut zw = ZipWriter::new(&mut cur);
            let opts = SimpleFileOptions::default();
            for (name, data) in files {
                zw.start_file(*name, opts).unwrap();
                zw.write_all(data).unwrap();
            }
            zw.finish().unwrap();
        }
        cur.into_inner()
    }

    fn http_call_raw(
        port: u16,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> (u16, Vec<u8>) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect test server");
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n",
            body.len()
        );
        for (k, v) in headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        stream.flush().unwrap();

        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).unwrap();
        let code: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).unwrap();
            if n == 0 || line == "\r\n" || line == "\n" {
                break;
            }
        }
        let mut raw_body = Vec::new();
        reader.read_to_end(&mut raw_body).unwrap();
        (code, raw_body)
    }

    #[test]
    fn portmaster_zip_extract_preserves_config_and_blocks_traversal() {
        let root = std::env::temp_dir().join(format!("fluxui_ops_pm_zip_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let ports_dir = root.join("Ports");
        fs::create_dir_all(ports_dir.join("PortMaster/config")).unwrap();
        fs::write(
            ports_dir.join("PortMaster/config/config.json"),
            r#"{"custom_user_flag":true}"#,
        )
        .unwrap();

        let zip_ok = root.join("PortMaster.zip");
        make_zip_file(
            &zip_ok,
            &[
                ("PortMaster/control.txt", b"# control\n"),
                ("PortMaster/PortMaster.sh", b"#!/bin/bash\necho pm\n"),
                ("PortMaster/device_info.txt", b"RESOLUTION=$(sdl_resolution.aarch64)\n"),
                ("PortMaster/config/config.json", b"{\"custom_user_flag\":false}"),
            ],
        );
        let (pm_dir, launcher, count) =
            extract_portmaster_zip(&zip_ok, &ports_dir).expect("extract valid PortMaster.zip");
        assert_eq!(pm_dir, ports_dir.join("PortMaster"));
        assert!(launcher.is_file());
        assert_eq!(count, 3);
        let kept_cfg = fs::read_to_string(pm_dir.join("config/config.json")).unwrap();
        assert!(kept_cfg.contains("\"custom_user_flag\":true"));

        let zip_slip = root.join("bad_pm.zip");
        make_zip_file(&zip_slip, &[("../evil.sh", b"bad"), ("PortMaster/control.txt", b"ok")]);
        assert!(extract_portmaster_zip(&zip_slip, &ports_dir).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ota_apply_backup_rollback_and_security() {
        let root = std::env::temp_dir().join(format!("fluxui_ops_ota_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let pkg = root.join("pkg");
        fs::create_dir_all(pkg.join("bin")).unwrap();
        let old_elf = b"\x7FELF_OLD_BIN_0000000000";
        fs::write(pkg.join("bin/fluxui"), old_elf).unwrap();

        let new_elf = make_fake_elf_aarch64();
        let zip_ok = root.join("ota_ok.zip");
        make_zip_file(
            &zip_ok,
            &[
                ("fluxui/bin/fluxui", &new_elf),
                ("fluxui/launch.sh", b"#!/bin/sh\necho ok\n"),
                ("fluxui/config/platforms.toml", b"platforms = []\n"),
            ],
        );
        let res = apply_ota_zip(&zip_ok, &pkg).expect("apply valid ota");
        assert_eq!(res.binary_arch, "aarch64");
        assert!(res.backed_up);
        assert_eq!(res.files_updated, 3);
        assert_eq!(fs::read(pkg.join("bin/fluxui")).unwrap(), new_elf);
        assert_eq!(fs::read(pkg.join("bin/fluxui.bak")).unwrap(), old_elf);

        let st = ota_status("0.1.0", Some(&pkg));
        assert!(st.has_backup);

        rollback_ota(&pkg).expect("rollback");
        assert_eq!(fs::read(pkg.join("bin/fluxui")).unwrap(), old_elf);

        let zip_bad_elf = root.join("ota_bad.zip");
        make_zip_file(&zip_bad_elf, &[("fluxui/bin/fluxui", b"not-an-elf")]);
        assert!(apply_ota_zip(&zip_bad_elf, &pkg).is_err());

        let zip_slip = root.join("ota_slip.zip");
        make_zip_file(&zip_slip, &[("../evil", b"x"), ("bin/fluxui", &new_elf)]);
        assert!(apply_ota_zip(&zip_slip, &pkg).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn logs_discover_tail_zip_and_clear() {
        let root = std::env::temp_dir().join(format!("fluxui_ops_logs_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let tmp = root.join("tmp");
        fs::create_dir_all(&tmp).unwrap();
        fs::write(tmp.join("fluxui.log"), "line1\nline2\nline3\n").unwrap();
        fs::write(tmp.join("retroarch.log"), "ra-ok\n").unwrap();
        fs::write(tmp.join("unrelated.log"), "ignored\n").unwrap();

        let list = discover_logs_in(&tmp, &[]);
        assert_eq!(list.len(), 2);

        let tail = read_log_tail(&tmp.join("fluxui.log"), 2, 4096).unwrap();
        assert_eq!(tail, "line2\nline3");

        let zip_bytes = build_logs_zip("0.1.0-test", &tmp, &[]).unwrap();
        let mut zr = ZipArchive::new(Cursor::new(zip_bytes)).unwrap();
        assert!(zr.by_name("system_info.txt").is_ok());
        assert!(zr.len() >= 3);

        let cleared = clear_logs_in(&tmp, &[]);
        assert_eq!(cleared.cleared_files, 2);
        assert!(cleared.freed_bytes > 0);
        assert_eq!(fs::read_to_string(tmp.join("fluxui.log")).unwrap(), "");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fs_manager_crud_and_traversal_block() {
        let root = std::env::temp_dir().join(format!("fluxui_ops_fs_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let created = mkdir_in_root(&root, "", "GBA").unwrap();
        assert_eq!(created, "GBA");
        fs::write(root.join("GBA/test.txt"), b"hello").unwrap();

        let (_, items) = list_fs_dir(&root, "GBA").unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "test.txt");

        let renamed = rename_in_root(&root, "GBA/test.txt", "hello.txt").unwrap();
        assert_eq!(renamed, "GBA/hello.txt");
        assert!(root.join("GBA/hello.txt").is_file());

        assert!(resolve_fs_target(&root, "../etc/passwd").is_err());
        assert!(delete_in_root(&root, "").is_err());

        delete_in_root(&root, "GBA").unwrap();
        assert!(!root.join("GBA").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn web_ops_http_api_roundtrip() {
        let root = std::env::temp_dir().join(format!("fluxui_ops_http_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("logs")).unwrap();
        fs::write(root.join("logs/session.log"), "boot ok\nready\n").unwrap();
        let base_plat = root.join("platforms.toml");
        fs::write(&base_plat, "platforms = []\n").unwrap();

        let ctx = WebServerContext {
            version: "0.9.9-ops".into(),
            reload_seq: Arc::new(AtomicU64::new(0)),
            user_prefs_path: root.join("user.toml"),
            play_stats_path: root.join("play_stats.toml"),
            wallpapers_dir: root.join("Wallpapers"),
            fonts_dir: root.join("Fonts"),
            platforms_overlay_dir: root.join("platforms.d"),
            base_platforms_path: base_plat,
            themes_root: root.join("themes"),
            mods_roots: vec![root.join("Mods")],
            games_dir: root.join("Games"),
            cloud_config_path: root.join("cloud_sync.toml"),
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

        let handle = spawn_server_bind(ctx, "127.0.0.1:0").expect("spawn server");
        let port = handle.port;

        // 0. Combined health endpoint
        let (code, raw) = http_call_raw(port, "GET", "/api/ops/health", &[], &[]);
        assert_eq!(code, 200);
        let hv: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(hv["ok"], true);
        assert_eq!(hv["version"], "0.9.9-ops");
        assert!(hv["clock"].is_object());
        assert!(hv["storage"].is_object());

        // 1. OTA status
        let (code, raw) = http_call_raw(port, "GET", "/api/ops/ota/status", &[], &[]);
        assert_eq!(code, 200);
        let body = String::from_utf8_lossy(&raw);
        assert!(body.contains("0.9.9-ops"));

        // 1b. PortMaster GUI adaptation status, config update, apply & local zip upload
        let (code, raw) = http_call_raw(port, "GET", "/api/ops/portmaster", &[], &[]);
        assert_eq!(code, 200);
        let pm: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(pm["config"]["language"], "zh_CN");
        assert_eq!(pm["config"]["swap_ab"], false);
        assert!(pm["sdl_gamecontrollerconfig"].as_str().unwrap().contains("a:b1,b:b0"));

        let (code, raw) = http_call_raw(
            port,
            "POST",
            "/api/ops/portmaster/config",
            &[("Content-Type", "application/json")],
            br#"{"swap_ab":true,"font_scale":1.65,"color_scheme":"Day","language":"en_US","download_source":"https://mirror.example.com/"}"#,
        );
        assert_eq!(code, 200);
        let pm2: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(pm2["status"]["config"]["swap_ab"], true);
        assert_eq!(pm2["status"]["config"]["color_scheme"], "Day");
        assert_eq!(pm2["status"]["config"]["language"], "en_US");
        assert_eq!(
            pm2["status"]["config"]["download_source"],
            "https://mirror.example.com/"
        );
        assert!(pm2["status"]["sdl_gamecontrollerconfig"]
            .as_str()
            .unwrap()
            .contains("a:b0,b:b1"));

        let (code, _) = http_call_raw(port, "POST", "/api/ops/portmaster/apply", &[], &[]);
        assert_eq!(code, 200);

        let pm_zip = make_zip_bytes(&[
            ("PortMaster/control.txt", b"# control\n"),
            ("PortMaster/PortMaster.sh", b"#!/bin/bash\necho pm\n"),
            ("PortMaster/device_info.txt", b"RESOLUTION=$(sdl_resolution.aarch64)\n"),
        ]);
        let (code, raw) = http_call_raw(
            port,
            "POST",
            "/api/ops/portmaster/upload",
            &[("X-Filename", "PortMaster.zip")],
            &pm_zip,
        );
        assert_eq!(code, 200);
        let pm_up: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(pm_up["ok"], true);
        assert_eq!(pm_up["install"]["source_mode"], "upload");
        assert_eq!(pm_up["status"]["installed"], true);

        let (code, _) = http_call_raw(
            port,
            "POST",
            "/api/ops/portmaster/upload",
            &[("X-Filename", "broken.zip")],
            b"not-a-zip",
        );
        assert_eq!(code, 400);

        // 2. Clock status & config update
        let (code, raw) = http_call_raw(port, "GET", "/api/ops/clock", &[], &[]);
        assert_eq!(code, 200);
        let cv: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(cv["timezone"], "Asia/Shanghai");
        assert!(cv["common_timezones"].as_array().unwrap().len() >= 8);

        let (code, raw) = http_call_raw(
            port,
            "POST",
            "/api/ops/clock/config",
            &[("Content-Type", "application/json")],
            br#"{"timezone":"Asia/Tokyo","ntp_enabled":true,"ntp_server":"time.cloudflare.com"}"#,
        );
        assert_eq!(code, 200);
        let cv2: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(cv2["status"]["timezone"], "Asia/Tokyo");
        assert_eq!(cv2["status"]["ntp_server"], "time.cloudflare.com");

        // Invalid timezone rejected
        let (code, _) = http_call_raw(
            port,
            "POST",
            "/api/ops/clock/config",
            &[("Content-Type", "application/json")],
            br#"{"timezone":"../etc/passwd"}"#,
        );
        assert_eq!(code, 400);

        // 3. Storage health inspection
        let (code, raw) = http_call_raw(port, "GET", "/api/ops/storage", &[], &[]);
        assert_eq!(code, 200);
        let sv: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert!(sv["status"].is_string());
        assert!(sv["target_path"].is_string());

        // 3b. eMMC stock ROMs hook status probe
        let (code, raw) = http_call_raw(port, "GET", "/api/ops/emmc-hook", &[], &[]);
        assert_eq!(code, 200);
        let ev: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert!(ev["available"].is_boolean());
        assert!(ev["status"].is_string());
        assert!(ev["pending_prompt"].is_boolean());

        // 4. Logs list, tail, export zip
        let (code, raw) = http_call_raw(port, "GET", "/api/ops/logs", &[], &[]);
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert!(v["logs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["name"] == "session.log"));

        let (code, zip_raw) = http_call_raw(port, "GET", "/api/ops/logs/export", &[], &[]);
        assert_eq!(code, 200);
        let mut zr = ZipArchive::new(Cursor::new(zip_raw)).unwrap();
        assert!(zr.by_name("system_info.txt").is_ok());

        // 5. File manager mkdir, upload, list, download, rename, delete + traversal rejection
        let (code, _) = http_call_raw(
            port,
            "POST",
            "/api/ops/fs/mkdir",
            &[("Content-Type", "application/json")],
            br#"{"root":"saves","path":"","name":"gba"}"#,
        );
        assert_eq!(code, 200);

        let (code, _) = http_call_raw(
            port,
            "POST",
            "/api/ops/fs/upload",
            &[
                ("X-Fs-Root", "saves"),
                ("X-Fs-Dir", "gba"),
                ("X-Filename", "zelda.srm"),
            ],
            b"SAVE_DATA_123",
        );
        assert_eq!(code, 200);

        let (code, dl) = http_call_raw(
            port,
            "GET",
            "/api/ops/fs/download?root=saves&path=gba/zelda.srm",
            &[],
            &[],
        );
        assert_eq!(code, 200);
        assert_eq!(dl, b"SAVE_DATA_123");

        let (code, _) = http_call_raw(
            port,
            "POST",
            "/api/ops/fs/rename",
            &[("Content-Type", "application/json")],
            br#"{"root":"saves","path":"gba/zelda.srm","new_name":"zelda_v2.srm"}"#,
        );
        assert_eq!(code, 200);
        assert!(root.join("Saves/gba/zelda_v2.srm").is_file());

        // Path traversal rejected
        let (code, _) = http_call_raw(
            port,
            "GET",
            "/api/ops/fs/download?root=saves&path=../../etc/passwd",
            &[],
            &[],
        );
        assert_eq!(code, 403);

        let (code, _) = http_call_raw(
            port,
            "DELETE",
            "/api/ops/fs",
            &[("Content-Type", "application/json")],
            br#"{"root":"saves","path":"gba"}"#,
        );
        assert_eq!(code, 200);
        assert!(!root.join("Saves/gba").exists());

        // Optional probes for missing paths avoid 400/404 browser console noise,
        // while path traversal still returns 403 even with optional=1.
        let (code, body) = http_call_raw(
            port,
            "GET",
            "/api/ops/fs/list?root=sdcard&path=Sounds&optional=1",
            &[],
            &[],
        );
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["exists"], serde_json::Value::Bool(false));
        assert_eq!(v["entries"].as_array().unwrap().len(), 0);

        let (code, body) = http_call_raw(
            port,
            "GET",
            "/api/ops/fs/download?root=sdcard&path=Sounds/preset.txt&optional=1",
            &[],
            &[],
        );
        assert_eq!(code, 204);
        assert!(body.is_empty());

        let (code, _) = http_call_raw(
            port,
            "GET",
            "/api/ops/fs/list?root=sdcard&path=../../etc&optional=1",
            &[],
            &[],
        );
        assert_eq!(code, 403);

        let (code, _) = http_call_raw(
            port,
            "GET",
            "/api/ops/fs/download?root=sdcard&path=../../etc/passwd&optional=1",
            &[],
            &[],
        );
        assert_eq!(code, 403);

        let (code, fav) = http_call_raw(port, "GET", "/favicon.ico", &[], &[]);
        assert_eq!(code, 200);
        assert!(std::str::from_utf8(&fav).unwrap_or("").contains("<svg"));

        drop(handle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn github_mirror_prefix_normalizes_applies_and_persists() {
        assert_eq!(normalize_mirror_prefix("  ").unwrap(), "");
        assert_eq!(
            normalize_mirror_prefix("https://ghfast.top").unwrap(),
            "https://ghfast.top/"
        );
        assert!(normalize_mirror_prefix("ftp://mirror.example.com").is_err());
        assert!(normalize_mirror_prefix("https://bad mirror.example.com").is_err());

        let gh = "https://github.com/dengzhan007/FluxUI/releases/download/v1.0/core.fxp";
        let (eff, used) = apply_github_mirror(gh, "https://ghfast.top").unwrap();
        assert!(used);
        assert_eq!(eff, format!("https://ghfast.top/{gh}"));

        let (already, used_again) = apply_github_mirror(&eff, "https://ghfast.top/").unwrap();
        assert!(!used_again);
        assert_eq!(already, eff);

        let lan = "http://192.168.1.10/core.fxp";
        let (direct, used_lan) = apply_github_mirror(lan, "https://ghfast.top/").unwrap();
        assert!(!used_lan);
        assert_eq!(direct, lan);

        let dir = std::env::temp_dir().join(format!(
            "fluxui_gh_mirror_cfg_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        assert_eq!(load_github_mirror(&dir), "");
        assert_eq!(
            save_github_mirror(&dir, "https://ghfast.top").unwrap(),
            "https://ghfast.top/"
        );
        assert_eq!(load_github_mirror(&dir), "https://ghfast.top/");
        assert_eq!(save_github_mirror(&dir, "").unwrap(), "");
        assert_eq!(load_github_mirror(&dir), "");
        let _ = fs::remove_dir_all(&dir);
    }

    fn make_ustar_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, data) in entries {
            let mut hdr = [0u8; 512];
            let nb = name.as_bytes();
            hdr[..nb.len().min(100)].copy_from_slice(&nb[..nb.len().min(100)]);
            hdr[100..107].copy_from_slice(b"0000644");
            let size_oct = format!("{:011o}", data.len());
            hdr[124..135].copy_from_slice(size_oct.as_bytes());
            hdr[156] = b'0';
            hdr[257..263].copy_from_slice(b"ustar\0");
            hdr[263..265].copy_from_slice(b"00");
            out.extend_from_slice(&hdr);
            out.extend_from_slice(data);
            let rem = data.len() % 512;
            if rem != 0 {
                out.resize(out.len() + (512 - rem), 0);
            }
        }
        out.resize(out.len() + 1024, 0);
        out
    }

    #[test]
    fn aisupd_tar_validation_accepts_manifest_and_rejects_invalid() {
        let root = std::env::temp_dir().join(format!("fluxui_ops_aisupd_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let valid = root.join("valid.aisupd");
        fs::write(
            &valid,
            make_ustar_bytes(&[
                ("manifest", b"version=2027.01\n"),
                ("rootfs.squashfs", b"payload"),
            ]),
        )
        .unwrap();
        assert!(validate_aisupd_tar(&valid).is_ok());

        let no_manifest = root.join("no_manifest.aisupd");
        fs::write(
            &no_manifest,
            make_ustar_bytes(&[("rootfs.squashfs", b"payload")]),
        )
        .unwrap();
        assert!(validate_aisupd_tar(&no_manifest).is_err());

        let not_tar = root.join("garbage.aisupd");
        fs::write(&not_tar, vec![0x42u8; 1024]).unwrap();
        assert!(validate_aisupd_tar(&not_tar).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn zip_wrapped_aisupd_auto_extracts_and_validates() {
        let root = std::env::temp_dir().join(format!(
            "fluxui_ops_zip_aisupd_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let sd_root = root.join("sdcard");
        fs::create_dir_all(&sd_root).unwrap();

        let valid_tar = make_ustar_bytes(&[
            ("manifest", b"version=0.1.0\n"),
            ("rootfs.ext4", b"payload"),
        ]);
        let good_zip = root.join("fluxos-pocket-ais-update-789.zip");
        {
            let f = File::create(&good_zip).unwrap();
            let mut zw = ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            zw.start_file("SHA256SUMS", opts).unwrap();
            zw.write_all(b"deadbeef  fluxos-pocket-ais.aisupd\n")
                .unwrap();
            zw.start_file("fluxos-pocket-ais.aisupd", opts).unwrap();
            zw.write_all(&valid_tar).unwrap();
            zw.finish().unwrap();
        }
        let extracted = try_extract_aisupd_from_zip(&good_zip, &sd_root, 12345)
            .unwrap()
            .expect("should detect bundled .aisupd");
        assert_eq!(extracted.0, "fluxos-pocket-ais.aisupd");
        assert_eq!(extracted.1, sd_root.join("fluxos-pocket-ais.aisupd"));
        assert_eq!(extracted.2, valid_tar.len() as u64);
        assert!(validate_aisupd_tar(&extracted.1).is_ok());

        let fluxui_zip = root.join("fluxui-pocket-ais.zip");
        {
            let f = File::create(&fluxui_zip).unwrap();
            let mut zw = ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            zw.start_file("fluxui/bin/fluxui", opts).unwrap();
            zw.write_all(b"\x7FELF").unwrap();
            zw.finish().unwrap();
        }
        assert!(try_extract_aisupd_from_zip(&fluxui_zip, &sd_root, 12346)
            .unwrap()
            .is_none());

        let bad_zip = root.join("bad-aisupd.zip");
        {
            let f = File::create(&bad_zip).unwrap();
            let mut zw = ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            zw.start_file("broken.aisupd", opts).unwrap();
            zw.write_all(&make_ustar_bytes(&[("rootfs.ext4", b"no-manifest")]))
                .unwrap();
            zw.finish().unwrap();
        }
        assert!(try_extract_aisupd_from_zip(&bad_zip, &sd_root, 12347).is_err());
        assert!(!sd_root.join("broken.aisupd").exists());

        let _ = fs::remove_dir_all(&root);
    }
}
