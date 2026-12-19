//! Web Ops Suite (M14.5b):
//! - OTA package validation, atomic staging/swap, rollback, and GitHub release check
//! - System & emulator log discovery, tail preview, ZIP bundle export, and safe truncation
//! - Scoped online file manager with strict path-traversal & symlink-escape protection

use serde::Serialize;
use std::fs::{self, File, OpenOptions};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub const MAX_OTA_ZIP_BYTES: u64 = 128 * 1024 * 1024;
const MAX_OTA_ENTRIES: usize = 512;
const MAX_OTA_UNCOMPRESSED_BYTES: u64 = 256 * 1024 * 1024;
const MAX_LOG_FILE_ZIP_BYTES: u64 = 16 * 1024 * 1024;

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
    for var in ["BASEOS_PACKAGE_DIR", "FLUXUI_PACKAGE_DIR"] {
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

fn sanitize_zip_rel_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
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

/// Validate and apply an uploaded `fluxui-pocket-ais.zip` OTA package into `pkg_dir`.
pub fn apply_ota_zip(zip_path: &Path, pkg_dir: &Path) -> Result<OtaApplyResult, String> {
    let file = File::open(zip_path).map_err(|e| format!("open ota zip failed: {e}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|e| format!("invalid ota zip archive: {e}"))?;

    if archive.len() == 0 {
        return Err("ota zip archive is empty".to_string());
    }
    if archive.len() > MAX_OTA_ENTRIES {
        return Err(format!(
            "ota zip exceeds {MAX_OTA_ENTRIES} entries limit"
        ));
    }

    // First pass: validate entries, detect common `fluxui/` prefix, and inspect uncompressed size.
    let mut raw_paths: Vec<PathBuf> = Vec::with_capacity(archive.len());
    let mut total_uncompressed: u64 = 0;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("zip entry error: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        total_uncompressed = total_uncompressed.saturating_add(entry.size());
        if total_uncompressed > MAX_OTA_UNCOMPRESSED_BYTES {
            return Err("ota zip uncompressed size exceeds 256 MiB limit".to_string());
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
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| format!("zip entry error: {e}"))?;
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
            let mut buf = Vec::with_capacity(entry.size().min(16 * 1024 * 1024) as usize);
            entry
                .read_to_end(&mut buf)
                .map_err(|e| format!("read zip entry failed: {e}"))?;

            if rel == Path::new("bin/fluxui") {
                binary_arch = Some(validate_elf_header(&buf)?);
            }

            let dst = staging_dir.join(&rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("mkdir staging parent failed: {e}"))?;
            }
            fs::write(&dst, &buf).map_err(|e| format!("write staging file failed: {e}"))?;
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

    // Backup current bin/fluxui before atomic swap.
    let current_bin = pkg_dir.join("bin/fluxui");
    let backup_bin = pkg_dir.join("bin/fluxui.bak");
    let backed_up = if current_bin.is_file() {
        fs::copy(&current_bin, &backup_bin)
            .map_err(|e| format!("backup current bin/fluxui failed: {e}"))?;
        set_executable(&backup_bin);
        true
    } else {
        false
    };

    // Swap staged files into pkg_dir using atomic rename (avoids ETXTBSY on running ELF).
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
                let zip_url = v["assets"]
                    .as_array()
                    .and_then(|arr| {
                        arr.iter().find_map(|a| {
                            let name = a["name"].as_str()?;
                            if name.ends_with(".zip") {
                                a["browser_download_url"].as_str().map(|s| s.to_string())
                            } else {
                                None
                            }
                        })
                    });
                serde_json::json!({
                    "ok": true,
                    "current_version": current_version,
                    "latest_tag": tag,
                    "release_url": url,
                    "published_at": published_at,
                    "download_url": zip_url,
                })
            } else {
                serde_json::json!({
                    "ok": false,
                    "current_version": current_version,
                    "error": "invalid GitHub API JSON response"
                })
            }
        }
        Ok(res) => serde_json::json!({
            "ok": false,
            "current_version": current_version,
            "error": format!("release check returned status {}", res.status)
        }),
        Err(e) => serde_json::json!({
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
                let is_log = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| {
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
    f.read_to_end(&mut buf)
        .map_err(|e| format!("read log failed: {e}"))?;
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    Ok(lines[start..].join("\n"))
}

fn collect_system_info_text(version: &str) -> String {
    let mut info = String::new();
    info.push_str(&format!("FluxUI Version: {version}\n"));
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
            if f.read_to_end(&mut data).is_err() {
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

/// Sanitize a relative path under a file manager root (rejects `..`, backslashes, null bytes).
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

/// Resolve `(root_dir, rel_path)` and verify canonicalized ancestor stays inside `root_dir`.
pub fn resolve_fs_target(root_dir: &Path, rel: &str) -> Result<(PathBuf, PathBuf), String> {
    if !root_dir.exists() {
        fs::create_dir_all(root_dir).map_err(|e| format!("create root dir failed: {e}"))?;
    }
    let canon_root =
        fs::canonicalize(root_dir).map_err(|e| format!("canonicalize root failed: {e}"))?;
    let clean_rel = sanitize_fs_rel_path(rel)?;
    let candidate = canon_root.join(&clean_rel);

    // Check existing path or nearest existing ancestor to block symlink escapes.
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
    let safe_name = crate::sanitize_plain_filename(name)
        .ok_or_else(|| "invalid directory name".to_string())?;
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
        crate::sanitize_plain_filename(new_name).ok_or_else(|| "invalid new name".to_string())?;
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

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn ota_apply_backup_rollback_and_security() {
        let root = std::env::temp_dir().join(format!("fluxui_ops_ota_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let pkg = root.join("pkg");
        fs::create_dir_all(pkg.join("bin")).unwrap();
        let old_elf = b"\x7FELF_OLD_BIN_0000000000";
        fs::write(pkg.join("bin/fluxui"), old_elf).unwrap();

        // 1. Valid OTA zip with fluxui/ prefix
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

        // 2. Rollback restores old binary
        rollback_ota(&pkg).expect("rollback");
        assert_eq!(fs::read(pkg.join("bin/fluxui")).unwrap(), old_elf);

        // 3. Reject non-ELF binary
        let zip_bad_elf = root.join("ota_bad.zip");
        make_zip_file(&zip_bad_elf, &[("fluxui/bin/fluxui", b"not-an-elf")]);
        assert!(apply_ota_zip(&zip_bad_elf, &pkg).is_err());

        // 4. Reject Zip Slip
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

        // Path traversal blocked
        assert!(resolve_fs_target(&root, "../etc/passwd").is_err());
        assert!(delete_in_root(&root, "").is_err());

        delete_in_root(&root, "GBA").unwrap();
        assert!(!root.join("GBA").exists());

        let _ = fs::remove_dir_all(&root);
    }
}
