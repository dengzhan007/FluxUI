//! Pure-Rust `.zip` Mod / Theme / Core / Bezel installer with Zip Slip & Zip Bomb protection.

use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use zip::ZipArchive;

pub const MAX_ZIP_UPLOAD_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_ZIP_ENTRY_COUNT: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZipPackageKind {
    Mod,
    Core,
    Bezel,
}

impl ZipPackageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mod => "mod",
            Self::Core => "core",
            Self::Bezel => "bezel",
        }
    }
}

pub fn default_user_cores_dir() -> PathBuf {
    std::env::var_os("FLUXUI_CORES_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Cores"))
}

pub fn sanitize_package_name(raw: &str) -> Option<String> {
    let base = Path::new(raw)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(raw)
        .trim();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.').trim_matches('_');
    if trimmed.is_empty() || trimmed.contains("..") {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Validate a zip entry path against Zip Slip (no `..`, no absolute paths, no drive letters, no NUL).
pub fn validate_zip_entry_path(raw_name: &str) -> Result<Vec<String>, String> {
    if raw_name.is_empty() || raw_name.contains('\0') {
        return Err("invalid empty or NUL zip entry path".into());
    }
    if raw_name.starts_with('/') || raw_name.starts_with('\\') {
        return Err(format!("Zip Slip blocked (absolute path): {raw_name}"));
    }
    // Block Windows drive prefixes like C:\ or C:foo
    let bytes = raw_name.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return Err(format!("Zip Slip blocked (drive prefix): {raw_name}"));
    }

    let normalized = raw_name.replace('\\', "/");
    let mut parts = Vec::new();
    for seg in normalized.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(format!("Zip Slip blocked (parent traversal): {raw_name}"));
        }
        parts.push(seg.to_string());
    }
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("Zip Slip blocked: {raw_name}"));
            }
        }
    }
    Ok(parts)
}

pub struct InstallResult {
    pub kind: ZipPackageKind,
    pub name: String,
    pub files_installed: usize,
    pub target_path: PathBuf,
}

pub fn install_zip_package(
    zip_path: &Path,
    package_hint_name: &str,
    user_mods_dir: &Path,
    user_cores_dir: &Path,
    bezels_dir: &Path,
) -> Result<InstallResult, String> {
    let file = fs::File::open(zip_path).map_err(|e| format!("failed to open zip: {e}"))?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("invalid zip archive: {e}"))?;

    if archive.len() > MAX_ZIP_ENTRY_COUNT {
        return Err(format!(
            "Zip Bomb blocked: {} entries exceeds {MAX_ZIP_ENTRY_COUNT} limit",
            archive.len()
        ));
    }

    let mut entries: Vec<(usize, Vec<String>)> = Vec::new();
    let mut declared_total: u64 = 0;

    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("failed to read zip entry {i}: {e}"))?;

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

        declared_total = declared_total.saturating_add(entry.size());
        if declared_total > MAX_ZIP_UNCOMPRESSED_BYTES {
            return Err(format!(
                "Zip Bomb blocked: uncompressed size exceeds {} MiB",
                MAX_ZIP_UNCOMPRESSED_BYTES / (1024 * 1024)
            ));
        }
        entries.push((i, parts));
    }

    if entries.is_empty() {
        return Err("zip archive contains no installable files".into());
    }

    // Strip redundant single top-level directory if every file shares it and has >= 2 components.
    let strip_top = entries.iter().all(|(_, p)| p.len() >= 2)
        && entries
            .first()
            .map(|(_, p)| &p[0])
            .is_some_and(|first| entries.iter().all(|(_, p)| &p[0] == first));

    let stripped_top_name = if strip_top {
        Some(entries[0].1[0].clone())
    } else {
        None
    };

    let rel_entries: Vec<(usize, Vec<String>)> = entries
        .into_iter()
        .map(|(idx, parts)| {
            let rel = if strip_top {
                parts[1..].to_vec()
            } else {
                parts
            };
            (idx, rel)
        })
        .collect();

    // Detect package type
    let has_manifest = rel_entries.iter().any(|(_, p)| {
        p.last().is_some_and(|f| {
            matches!(
                f.to_ascii_lowercase().as_str(),
                "theme.toml" | "scheme.toml" | "mod.toml" | "cores.toml" | "platforms.toml"
            )
        })
    });
    let all_cores = rel_entries.iter().all(|(_, p)| {
        p.last()
            .is_some_and(|f| f.to_ascii_lowercase().ends_with("_libretro.so"))
    });
    let all_pngs = rel_entries.iter().all(|(_, p)| {
        p.last()
            .is_some_and(|f| f.to_ascii_lowercase().ends_with(".png"))
    });

    let kind = if has_manifest {
        ZipPackageKind::Mod
    } else if all_cores {
        ZipPackageKind::Core
    } else if all_pngs {
        ZipPackageKind::Bezel
    } else {
        return Err(
            "无法识别的压缩包内容：需包含 mod.toml/theme.toml/scheme.toml/cores.toml/platforms.toml、*_libretro.so 或 .png 边框"
                .into(),
        );
    };

    let pkg_name = stripped_top_name
        .as_deref()
        .and_then(sanitize_package_name)
        .or_else(|| sanitize_package_name(package_hint_name))
        .unwrap_or_else(|| "installed_mod".to_string());

    let mut total_written: u64 = 0;
    let mut files_installed = 0usize;

    match kind {
        ZipPackageKind::Mod => {
            fs::create_dir_all(user_mods_dir)
                .map_err(|e| format!("failed to create mods dir: {e}"))?;
            let final_dir = user_mods_dir.join(&pkg_name);
            let staging_dir = user_mods_dir.join(format!(".{pkg_name}.staging"));
            if staging_dir.exists() {
                let _ = fs::remove_dir_all(&staging_dir);
            }
            fs::create_dir_all(&staging_dir)
                .map_err(|e| format!("failed to create staging dir: {e}"))?;

            let extract_res = (|| -> Result<(), String> {
                for (idx, rel) in &rel_entries {
                    let mut dst = staging_dir.clone();
                    for seg in rel {
                        dst.push(seg);
                    }
                    extract_entry_limited(
                        &mut archive,
                        *idx,
                        &dst,
                        &mut total_written,
                    )?;
                    files_installed += 1;
                }
                Ok(())
            })();

            if let Err(err) = extract_res {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(err);
            }
            if final_dir.exists() {
                let _ = fs::remove_dir_all(&final_dir);
            }
            fs::rename(&staging_dir, &final_dir)
                .map_err(|e| format!("failed to finalize mod dir: {e}"))?;

            Ok(InstallResult {
                kind,
                name: pkg_name,
                files_installed,
                target_path: final_dir,
            })
        }
        ZipPackageKind::Core => {
            fs::create_dir_all(user_cores_dir)
                .map_err(|e| format!("failed to create cores dir: {e}"))?;
            let mut last_name = pkg_name.clone();
            for (idx, rel) in &rel_entries {
                let fname = rel.last().ok_or("missing core filename")?;
                let dst = user_cores_dir.join(fname);
                let tmp = user_cores_dir.join(format!(".{fname}.staging"));
                if let Err(err) =
                    extract_entry_limited(&mut archive, *idx, &tmp, &mut total_written)
                {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                fs::rename(&tmp, &dst).map_err(|e| format!("failed to install core: {e}"))?;
                last_name = fname.clone();
                files_installed += 1;
            }
            Ok(InstallResult {
                kind,
                name: last_name,
                files_installed,
                target_path: user_cores_dir.to_path_buf(),
            })
        }
        ZipPackageKind::Bezel => {
            fs::create_dir_all(bezels_dir)
                .map_err(|e| format!("failed to create bezels dir: {e}"))?;
            for (idx, rel) in &rel_entries {
                let fname = rel.last().ok_or("missing bezel filename")?;
                let dst = bezels_dir.join(fname);
                let tmp = bezels_dir.join(format!(".{fname}.staging"));
                if let Err(err) =
                    extract_entry_limited(&mut archive, *idx, &tmp, &mut total_written)
                {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                fs::rename(&tmp, &dst).map_err(|e| format!("failed to install bezel: {e}"))?;
                files_installed += 1;
            }
            Ok(InstallResult {
                kind,
                name: pkg_name,
                files_installed,
                target_path: bezels_dir.to_path_buf(),
            })
        }
    }
}

fn extract_entry_limited(
    archive: &mut ZipArchive<fs::File>,
    idx: usize,
    dst: &Path,
    total_written: &mut u64,
) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
    }
    let entry = archive
        .by_index(idx)
        .map_err(|e| format!("failed to open zip entry {idx}: {e}"))?;
    let remaining = MAX_ZIP_UNCOMPRESSED_BYTES.saturating_sub(*total_written);
    let mut limited = entry.take(remaining + 1);
    let mut out = fs::File::create(dst).map_err(|e| format!("create file failed: {e}"))?;
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = limited
            .read(&mut buf)
            .map_err(|e| format!("decompress failed: {e}"))?;
        if n == 0 {
            break;
        }
        *total_written = total_written.saturating_add(n as u64);
        if *total_written > MAX_ZIP_UNCOMPRESSED_BYTES {
            return Err(format!(
                "Zip Bomb blocked: decompressed bytes exceed {} MiB",
                MAX_ZIP_UNCOMPRESSED_BYTES / (1024 * 1024)
            ));
        }
        out.write_all(&buf[..n])
            .map_err(|e| format!("write failed: {e}"))?;
    }
    Ok(())
}

fn dir_size_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            total = total.saturating_add(dir_size_bytes(&p));
        } else if let Ok(m) = e.metadata() {
            total = total.saturating_add(m.len());
        }
    }
    total
}

pub fn list_installed_packages(user_mods_dir: &Path, user_cores_dir: &Path) -> Vec<Value> {
    let mut items = Vec::new();
    if let Ok(entries) = fs::read_dir(user_mods_dir) {
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir()
                    && !p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with('.'))
            })
            .collect();
        dirs.sort();
        for d in dirs {
            let name = d
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_string();
            let size = dir_size_bytes(&d);
            items.push(json!({
                "name": name,
                "kind": "mod",
                "size_bytes": size,
                "path": d.to_string_lossy(),
            }));
        }
    }
    if let Ok(entries) = fs::read_dir(user_cores_dir) {
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| !n.starts_with('.') && n.ends_with("_libretro.so"))
            })
            .collect();
        files.sort();
        for f in files {
            let name = f
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_string();
            let size = f.metadata().map(|m| m.len()).unwrap_or(0);
            items.push(json!({
                "name": name,
                "kind": "core",
                "size_bytes": size,
                "path": f.to_string_lossy(),
            }));
        }
    }
    items
}

pub fn delete_installed_package(
    kind: &str,
    name: &str,
    user_mods_dir: &Path,
    user_cores_dir: &Path,
) -> Result<(), String> {
    if name.is_empty()
        || name.starts_with('.')
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains('\0')
    {
        return Err("invalid package name".into());
    }
    match kind {
        "mod" => {
            let target = user_mods_dir.join(name);
            if !target.is_dir() {
                return Err(format!("installed mod not found: {name}"));
            }
            fs::remove_dir_all(&target).map_err(|e| format!("failed to remove mod: {e}"))
        }
        "core" => {
            if !name.ends_with("_libretro.so") {
                return Err("only *_libretro.so cores can be removed".into());
            }
            let target = user_cores_dir.join(name);
            if !target.is_file() {
                return Err(format!("installed core not found: {name}"));
            }
            fs::remove_file(&target).map_err(|e| format!("failed to remove core: {e}"))
        }
        _ => Err("invalid kind: expected 'mod' or 'core'".into()),
    }
}
