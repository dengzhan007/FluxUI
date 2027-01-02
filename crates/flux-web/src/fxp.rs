//! `.fxp` (FluxUI Pack) extension package installer with SHA-256 verification,
//! destination whitelist, aarch64 ELF core validation, BIOS overwrite protection,
//! and safe uninstall.

use crate::modzip::{MAX_ZIP_ENTRY_COUNT, MAX_ZIP_UNCOMPRESSED_BYTES, validate_zip_entry_path};
use flux_cloud::crypto::Sha256;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use zip::ZipArchive;

pub const MAX_FXP_UPLOAD_BYTES: u64 = 256 * 1024 * 1024;
pub const FXP_MANIFEST_NAME: &str = "pack.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FxpKind {
    Core,
    Platform,
    Theme,
    Sync,
    Locale,
}

impl FxpKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Platform => "platform",
            Self::Theme => "theme",
            Self::Sync => "sync",
            Self::Locale => "locale",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FxpSyncProvider {
    pub driver: String,
    #[serde(default)]
    pub default_config_path: String,
    #[serde(default)]
    pub supports_diagnose: bool,
    #[serde(default)]
    pub supports_playtime: bool,
    #[serde(default)]
    pub platforms: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FxpFileEntry {
    pub src: String,
    pub dest: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default)]
    pub no_overwrite: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FxpCoreGuide {
    #[serde(default)]
    pub tagline: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub pros: Vec<String>,
    #[serde(default)]
    pub cons: Vec<String>,
    #[serde(default)]
    pub recommended_settings: Vec<String>,
    #[serde(default)]
    pub bios_note: String,
    #[serde(default)]
    pub recommended_perf: String,
}

impl FxpCoreGuide {
    pub fn is_empty(&self) -> bool {
        self.tagline.trim().is_empty()
            && self.summary.trim().is_empty()
            && self.pros.is_empty()
            && self.cons.is_empty()
            && self.recommended_settings.is_empty()
            && self.bios_note.trim().is_empty()
            && self.recommended_perf.trim().is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FxpManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: FxpKind,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide: Option<FxpCoreGuide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_provider: Option<FxpSyncProvider>,
    pub files: Vec<FxpFileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledFxpRecord {
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: FxpKind,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide: Option<FxpCoreGuide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_provider: Option<FxpSyncProvider>,
    pub installed_at_unix: u64,
    pub files_installed: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InstalledFxpStore {
    #[serde(default)]
    pub packages: Vec<InstalledFxpRecord>,
}

impl InstalledFxpStore {
    pub fn load(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create fxp store dir failed: {e}"))?;
        }
        let encoded =
            serde_json::to_string_pretty(self).map_err(|e| format!("serialize fxp store failed: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, encoded).map_err(|e| format!("write fxp store tmp failed: {e}"))?;
        fs::rename(&tmp, path).map_err(|e| format!("commit fxp store failed: {e}"))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FxpInstallReport {
    pub ok: bool,
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: String,
    pub files_installed: usize,
    pub installed_files: Vec<String>,
    pub skipped_bios: Vec<String>,
    pub skipped_existing: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct FxpTargetRoots {
    /// Root for `platforms.d/` (typically `<config_dir>/platforms.d`)
    pub platforms_overlay_dir: PathBuf,
    /// Root for `Cores/`
    pub cores_dir: PathBuf,
    /// Root for `BIOS/`
    pub bios_dir: PathBuf,
    /// Root for `DAT/`
    pub dat_dir: PathBuf,
    /// Root for `Mods/`
    pub mods_dir: PathBuf,
    /// Root for `Themes/`
    pub themes_dir: PathBuf,
    /// Path to `<config_dir>/fxp/installed.json`
    pub installed_json_path: PathBuf,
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

fn is_valid_pack_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn is_forbidden_dest(parts: &[String]) -> bool {
    let Some(first) = parts.first().map(|s| s.as_str()) else {
        return true;
    };
    let lower_first = first.to_ascii_lowercase();
    if matches!(
        lower_first.as_str(),
        "games" | "roms" | "saves" | "user.toml" | "cloud_sync.toml" | "play_stats.toml" | "mod_permissions.toml"
    ) {
        return true;
    }
    if let Some(last) = parts.last().map(|s| s.to_ascii_lowercase()) {
        if matches!(
            last.as_str(),
            "user.toml" | "cloud_sync.toml" | "play_stats.toml" | "mod_permissions.toml"
        ) {
            return true;
        }
    }
    false
}

/// Verify that a staged libretro core `.so` is a valid 64-bit little-endian ARM64 ELF
/// (`\x7FELF`, `ELFCLASS64`, `EM_AARCH64 == 183`).
fn validate_aarch64_elf(path: &Path, label: &str) -> Result<(), String> {
    let mut f = File::open(path).map_err(|e| format!("open staged core {label} failed: {e}"))?;
    let mut hdr = [0u8; 20];
    f.read_exact(&mut hdr)
        .map_err(|_| format!("invalid core binary {label}: file smaller than ELF header"))?;
    if &hdr[0..4] != b"\x7FELF" {
        return Err(format!("invalid core binary {label}: not an ELF file"));
    }
    if hdr[4] != 2 {
        return Err(format!(
            "invalid core binary {label}: expected 64-bit ELF (ELFCLASS64), got class={}",
            hdr[4]
        ));
    }
    let e_machine = u16::from_le_bytes([hdr[18], hdr[19]]);
    if e_machine != 183 {
        return Err(format!(
            "architecture mismatch for {label}: expected aarch64 (EM_AARCH64=183), got e_machine={e_machine}"
        ));
    }
    Ok(())
}

/// Map a validated destination relative path to an absolute target path on disk,
/// enforcing per-`kind` whitelists and forbidden path rules.
fn resolve_fxp_dest(
    kind: FxpKind,
    pack_id: &str,
    raw_dest: &str,
    roots: &FxpTargetRoots,
) -> Result<(PathBuf, String, bool), String> {
    let parts = validate_zip_entry_path(raw_dest)?;
    if parts.len() < 2 {
        return Err(format!("fxp dest must be inside an allowed folder: {raw_dest}"));
    }
    if is_forbidden_dest(&parts) {
        return Err(format!("fxp dest is forbidden: {raw_dest}"));
    }
    let norm = parts.join("/");
    let head = parts[0].as_str();
    let tail = parts[1..].join("/");

    let (base, is_bios) = match (kind, head) {
        (FxpKind::Core, "Cores") => (&roots.cores_dir, false),
        (FxpKind::Core, "platforms.d") => (&roots.platforms_overlay_dir, false),
        (FxpKind::Core, "Mods") if parts.len() >= 3 && parts[1] == pack_id => (&roots.mods_dir, false),
        (FxpKind::Platform, "platforms.d") => (&roots.platforms_overlay_dir, false),
        (FxpKind::Platform, "BIOS") => (&roots.bios_dir, true),
        (FxpKind::Platform, "DAT") => (&roots.dat_dir, false),
        (FxpKind::Platform, "Mods") if parts.len() >= 3 && parts[1] == pack_id => (&roots.mods_dir, false),
        (FxpKind::Theme, "Mods") if parts.len() >= 3 && parts[1] == pack_id => (&roots.mods_dir, false),
        (FxpKind::Theme, "Themes") if parts.len() >= 3 && parts[1] == pack_id => (&roots.themes_dir, false),
        (FxpKind::Sync, "Mods") if parts.len() >= 3 && parts[1] == pack_id => (&roots.mods_dir, false),
        (FxpKind::Locale, "Mods")
            if parts.len() >= 3 && (parts[1] == "i18n" || parts[1] == pack_id) =>
        {
            (&roots.mods_dir, false)
        }
        _ => {
            return Err(format!(
                "fxp dest '{raw_dest}' is not permitted for kind '{}'",
                kind.as_str()
            ));
        }
    };

    Ok((base.join(tail), norm, is_bios))
}

fn resolve_installed_rel_to_path(norm_rel: &str, roots: &FxpTargetRoots) -> Option<PathBuf> {
    let parts = validate_zip_entry_path(norm_rel).ok()?;
    if parts.len() < 2 || is_forbidden_dest(&parts) {
        return None;
    }
    let head = parts[0].as_str();
    let tail = parts[1..].join("/");
    let base = match head {
        "Cores" => &roots.cores_dir,
        "platforms.d" => &roots.platforms_overlay_dir,
        "BIOS" => &roots.bios_dir,
        "DAT" => &roots.dat_dir,
        "Mods" => &roots.mods_dir,
        "Themes" => &roots.themes_dir,
        _ => return None,
    };
    Some(base.join(tail))
}

/// Validate and install a `.fxp` archive. On any hash/size/whitelist/ELF error, staging is
/// rolled back with zero changes written to target directories.
pub fn install_fxp_package(
    fxp_path: &Path,
    roots: &FxpTargetRoots,
) -> Result<FxpInstallReport, String> {
    install_fxp_package_with_opts(fxp_path, roots, cfg!(target_arch = "aarch64"))
}

/// Validate and install a `.fxp` archive with explicit `strict_arch` control for `Cores/*.so`
/// ELF64/aarch64 enforcement.
pub fn install_fxp_package_with_opts(
    fxp_path: &Path,
    roots: &FxpTargetRoots,
    strict_arch: bool,
) -> Result<FxpInstallReport, String> {
    let file = File::open(fxp_path).map_err(|e| format!("open fxp failed: {e}"))?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("invalid fxp zip: {e}"))?;

    if archive.len() > MAX_ZIP_ENTRY_COUNT {
        return Err("Zip Bomb blocked: too many entries in .fxp".into());
    }

    let mut entry_map: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_declared: u64 = 0;

    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("read fxp entry {i} failed: {e}"))?;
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
        total_declared = total_declared.saturating_add(entry.size());
        if total_declared > MAX_ZIP_UNCOMPRESSED_BYTES {
            return Err("Zip Bomb blocked: uncompressed size exceeds limit".into());
        }
        entry_map.insert(parts.join("/"), i);
    }

    let manifest_idx = *entry_map
        .get(FXP_MANIFEST_NAME)
        .ok_or("missing pack.json at root of .fxp")?;
    let manifest: FxpManifest = {
        let mf = archive
            .by_index(manifest_idx)
            .map_err(|e| format!("read pack.json failed: {e}"))?;
        let mut raw = Vec::new();
        mf.take(2 * 1024 * 1024 + 1)
            .read_to_end(&mut raw)
            .map_err(|e| format!("read pack.json bytes failed: {e}"))?;
        if raw.len() > 2 * 1024 * 1024 {
            return Err("pack.json exceeds 2 MiB limit".into());
        }
        serde_json::from_slice(&raw).map_err(|e| format!("invalid pack.json: {e}"))?
    };

    if manifest.schema_version != 1 {
        return Err(format!(
            "unsupported pack.json schema_version: {}",
            manifest.schema_version
        ));
    }
    if !is_valid_pack_id(&manifest.id) {
        return Err("invalid pack id".into());
    }
    if manifest.files.is_empty() {
        return Err("pack.json contains no files".into());
    }

    // Phase 1: Validate all destinations & extract into staging dir with strict size+SHA-256 checks.
    let staging_root = roots
        .installed_json_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".staging_{}_{}", manifest.id, now_nanos()));
    fs::create_dir_all(&staging_root).map_err(|e| format!("create staging dir failed: {e}"))?;

    struct StagedItem {
        staged_path: PathBuf,
        dest_path: PathBuf,
        norm_rel: String,
        is_bios: bool,
        no_overwrite: bool,
    }

    let stage_res = (|| -> Result<Vec<StagedItem>, String> {
        let mut items = Vec::with_capacity(manifest.files.len());
        let mut total_written = 0u64;

        for (i, fdef) in manifest.files.iter().enumerate() {
            let src_parts = validate_zip_entry_path(&fdef.src)?;
            let src_norm = src_parts.join("/");
            let Some(&entry_idx) = entry_map.get(&src_norm) else {
                return Err(format!("missing payload file in .fxp: {}", fdef.src));
            };
            let (dest_path, norm_rel, is_bios) =
                resolve_fxp_dest(manifest.kind, &manifest.id, &fdef.dest, roots)?;

            let staged_path = staging_root.join(format!("item_{i}.bin"));
            let mut entry = archive
                .by_index(entry_idx)
                .map_err(|e| format!("open payload {} failed: {e}", fdef.src))?;
            let mut out =
                File::create(&staged_path).map_err(|e| format!("create staged file failed: {e}"))?;
            let mut hasher = Sha256::new();
            let mut buf = [0u8; 32 * 1024];
            let mut actual_size = 0u64;

            loop {
                let n = entry
                    .read(&mut buf)
                    .map_err(|e| format!("decompress {} failed: {e}", fdef.src))?;
                if n == 0 {
                    break;
                }
                actual_size = actual_size.saturating_add(n as u64);
                total_written = total_written.saturating_add(n as u64);
                if total_written > MAX_ZIP_UNCOMPRESSED_BYTES {
                    return Err("Zip Bomb blocked: decompressed bytes exceed limit".into());
                }
                hasher.update(&buf[..n]);
                out.write_all(&buf[..n])
                    .map_err(|e| format!("write staged file failed: {e}"))?;
            }
            drop(out);

            if actual_size != fdef.size {
                return Err(format!(
                    "size mismatch for {}: expected {}, got {}",
                    fdef.src, fdef.size, actual_size
                ));
            }
            let actual_sha = hasher.finalize_hex();
            if !actual_sha.eq_ignore_ascii_case(fdef.sha256.trim()) {
                return Err(format!(
                    "sha256 mismatch for {}: expected {}, got {}",
                    fdef.src, fdef.sha256, actual_sha
                ));
            }

            if strict_arch
                && norm_rel.starts_with("Cores/")
                && norm_rel.to_ascii_lowercase().ends_with(".so")
            {
                validate_aarch64_elf(&staged_path, &norm_rel)?;
            }

            items.push(StagedItem {
                staged_path,
                dest_path,
                norm_rel,
                is_bios,
                no_overwrite: fdef.no_overwrite,
            });
        }
        Ok(items)
    })();

    let staged_items = match stage_res {
        Ok(v) => v,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging_root);
            return Err(e);
        }
    };

    // Phase 2: Commit staged files into target destinations.
    let mut installed_rels = Vec::new();
    let mut skipped_bios = Vec::new();
    let mut skipped_existing = Vec::new();

    for item in &staged_items {
        if item.dest_path.exists() {
            if item.is_bios {
                skipped_bios.push(item.norm_rel.clone());
                continue;
            }
            if item.no_overwrite {
                skipped_existing.push(item.norm_rel.clone());
                continue;
            }
        }
        if let Some(parent) = item.dest_path.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                let _ = fs::remove_dir_all(&staging_root);
                return Err(format!("create dest dir failed: {e}"));
            }
        }
        let tmp_dst = item.dest_path.with_extension("fxptmp");
        if let Err(e) = fs::copy(&item.staged_path, &tmp_dst) {
            let _ = fs::remove_file(&tmp_dst);
            let _ = fs::remove_dir_all(&staging_root);
            return Err(format!("copy to dest failed: {e}"));
        }
        if let Err(e) = fs::rename(&tmp_dst, &item.dest_path) {
            let _ = fs::remove_file(&tmp_dst);
            let _ = fs::remove_dir_all(&staging_root);
            return Err(format!("commit dest failed: {e}"));
        }
        installed_rels.push(item.norm_rel.clone());
    }

    let _ = fs::remove_dir_all(&staging_root);

    let mut store = InstalledFxpStore::load(&roots.installed_json_path);
    store.packages.retain(|p| p.id != manifest.id);
    store.packages.push(InstalledFxpRecord {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        kind: manifest.kind,
        description: manifest.description.clone(),
        guide: manifest.guide.clone().filter(|g| !g.is_empty()),
        sync_provider: manifest.sync_provider.clone(),
        installed_at_unix: now_unix(),
        files_installed: installed_rels.clone(),
    });
    store.save(&roots.installed_json_path)?;

    Ok(FxpInstallReport {
        ok: true,
        id: manifest.id,
        name: manifest.name,
        version: manifest.version,
        kind: manifest.kind.as_str().to_string(),
        files_installed: installed_rels.len(),
        installed_files: installed_rels,
        skipped_bios,
        skipped_existing,
    })
}

fn cleanup_empty_parents(mut dir: &Path, stop_at: &Path) {
    while dir != stop_at && dir.starts_with(stop_at) {
        if fs::remove_dir(dir).is_err() {
            break;
        }
        match dir.parent() {
            Some(p) => dir = p,
            None => break,
        }
    }
}

/// Safely uninstall a `.fxp` package: only removes files explicitly recorded in
/// `installed.json` and never touches ROMs, saves, existing user BIOS, or `user.toml`.
pub fn uninstall_fxp_package(pack_id: &str, roots: &FxpTargetRoots) -> Result<usize, String> {
    if !is_valid_pack_id(pack_id) {
        return Err("invalid pack id".into());
    }
    let mut store = InstalledFxpStore::load(&roots.installed_json_path);
    let Some(pos) = store.packages.iter().position(|p| p.id == pack_id) else {
        return Err(format!("fxp package not found: {pack_id}"));
    };
    let rec = store.packages.remove(pos);
    let mut removed = 0usize;

    let stop_roots = [
        &roots.cores_dir,
        &roots.platforms_overlay_dir,
        &roots.bios_dir,
        &roots.dat_dir,
        &roots.mods_dir,
        &roots.themes_dir,
    ];

    for rel in &rec.files_installed {
        if let Some(target) = resolve_installed_rel_to_path(rel, roots) {
            if target.is_file() {
                let _ = fs::remove_file(&target);
                removed += 1;
                if let Some(parent) = target.parent() {
                    for sr in &stop_roots {
                        if parent.starts_with(sr) {
                            cleanup_empty_parents(parent, sr);
                            break;
                        }
                    }
                }
            }
        }
    }

    store.save(&roots.installed_json_path)?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flux_fxp_{tag}_{}", now_nanos()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_roots(root: &Path) -> FxpTargetRoots {
        FxpTargetRoots {
            platforms_overlay_dir: root.join("config/platforms.d"),
            cores_dir: root.join("Cores"),
            bios_dir: root.join("BIOS"),
            dat_dir: root.join("DAT"),
            mods_dir: root.join("Mods"),
            themes_dir: root.join("Themes"),
            installed_json_path: root.join("config/fxp/installed.json"),
        }
    }

    fn build_fxp(path: &Path, manifest: &FxpManifest, payloads: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut zip = ZipWriter::new(file);
        zip.start_file(FXP_MANIFEST_NAME, SimpleFileOptions::default()).unwrap();
        zip.write_all(&serde_json::to_vec_pretty(manifest).unwrap()).unwrap();
        for (name, data) in payloads {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    fn make_fake_elf64(e_machine: u16) -> Vec<u8> {
        let mut buf = vec![0u8; 64];
        buf[0..4].copy_from_slice(b"\x7FELF");
        buf[4] = 2; // ELFCLASS64
        buf[5] = 1; // ELFDATA2LSB
        buf[6] = 1; // EV_CURRENT
        buf[16..18].copy_from_slice(&3u16.to_le_bytes()); // ET_DYN
        buf[18..20].copy_from_slice(&e_machine.to_le_bytes());
        buf
    }

    #[test]
    fn install_verify_bios_protect_and_uninstall() {
        let root = temp_dir("lifecycle");
        let roots = make_roots(&root);

        // Pre-existing user BIOS must never be overwritten or deleted on uninstall.
        fs::create_dir_all(&roots.bios_dir).unwrap();
        let user_bios = roots.bios_dir.join("scph1001.bin");
        fs::write(&user_bios, b"ORIGINAL_USER_BIOS").unwrap();

        let toml_bytes = b"id = \"psx-extra\"\n";
        let bios_bytes = b"PACK_BIOS_DATA";
        let dat_bytes = b"DAT_CONTENT";
        let manifest = FxpManifest {
            schema_version: 1,
            id: "psx-extras".into(),
            name: "PS1 Extras".into(),
            version: "1.0.0".into(),
            kind: FxpKind::Platform,
            description: "test".into(),
            guide: None,
            sync_provider: None,
            files: vec![
                FxpFileEntry {
                    src: "payload/psx.toml".into(),
                    dest: "platforms.d/psx.toml".into(),
                    size: toml_bytes.len() as u64,
                    sha256: Sha256::digest_hex(toml_bytes),
                    no_overwrite: false,
                },
                FxpFileEntry {
                    src: "payload/scph1001.bin".into(),
                    dest: "BIOS/scph1001.bin".into(),
                    size: bios_bytes.len() as u64,
                    sha256: Sha256::digest_hex(bios_bytes),
                    no_overwrite: false, // Even false must still protect BIOS!
                },
                FxpFileEntry {
                    src: "payload/psx.dat".into(),
                    dest: "DAT/psx.dat".into(),
                    size: dat_bytes.len() as u64,
                    sha256: Sha256::digest_hex(dat_bytes),
                    no_overwrite: false,
                },
            ],
        };
        let fxp_path = root.join("fluxui-pack-psx-extras-v1.0.0.fxp");
        build_fxp(
            &fxp_path,
            &manifest,
            &[
                ("payload/psx.toml", toml_bytes),
                ("payload/scph1001.bin", bios_bytes),
                ("payload/psx.dat", dat_bytes),
            ],
        );

        let report = install_fxp_package(&fxp_path, &roots).unwrap();
        assert!(report.ok);
        assert_eq!(report.files_installed, 2);
        assert_eq!(report.skipped_bios, vec!["BIOS/scph1001.bin"]);
        assert_eq!(fs::read(&user_bios).unwrap(), b"ORIGINAL_USER_BIOS");
        assert!(roots.platforms_overlay_dir.join("psx.toml").is_file());
        assert!(roots.dat_dir.join("psx.dat").is_file());

        let removed = uninstall_fxp_package("psx-extras", &roots).unwrap();
        assert_eq!(removed, 2);
        assert!(!roots.platforms_overlay_dir.join("psx.toml").exists());
        assert!(!roots.dat_dir.join("psx.dat").exists());
        // Original user BIOS preserved!
        assert_eq!(fs::read(&user_bios).unwrap(), b"ORIGINAL_USER_BIOS");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn core_pack_allows_cores_and_platforms_overlay_with_strict_aarch64_elf() {
        let root = temp_dir("core_with_platform");
        let roots = make_roots(&root);
        let core_bytes = make_fake_elf64(183);
        let toml_bytes = b"[[platforms]]\nid = \"easyrpg\"\n";
        let manifest = FxpManifest {
            schema_version: 1,
            id: "core-easyrpg".into(),
            name: "EasyRPG Core".into(),
            version: "1.0.0".into(),
            kind: FxpKind::Core,
            description: "RPG Maker 2000/2003".into(),
            guide: None,
            sync_provider: None,
            files: vec![
                FxpFileEntry {
                    src: "payload/easyrpg_libretro.so".into(),
                    dest: "Cores/easyrpg_libretro.so".into(),
                    size: core_bytes.len() as u64,
                    sha256: Sha256::digest_hex(&core_bytes),
                    no_overwrite: false,
                },
                FxpFileEntry {
                    src: "payload/easyrpg.toml".into(),
                    dest: "platforms.d/easyrpg.toml".into(),
                    size: toml_bytes.len() as u64,
                    sha256: Sha256::digest_hex(toml_bytes),
                    no_overwrite: false,
                },
            ],
        };
        let fxp_path = root.join("fluxos-core-easyrpg.fxp");
        build_fxp(
            &fxp_path,
            &manifest,
            &[
                ("payload/easyrpg_libretro.so", &core_bytes),
                ("payload/easyrpg.toml", toml_bytes),
            ],
        );

        let report = install_fxp_package_with_opts(&fxp_path, &roots, true).unwrap();
        assert!(report.ok);
        assert_eq!(report.files_installed, 2);
        assert!(roots.cores_dir.join("easyrpg_libretro.so").is_file());
        assert!(roots.platforms_overlay_dir.join("easyrpg.toml").is_file());

        let removed = uninstall_fxp_package("core-easyrpg", &roots).unwrap();
        assert_eq!(removed, 2);
        assert!(!roots.cores_dir.join("easyrpg_libretro.so").exists());
        assert!(!roots.platforms_overlay_dir.join("easyrpg.toml").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn strict_arch_rejects_wrong_elf_core_with_zero_residue() {
        let root = temp_dir("wrong_arch");
        let roots = make_roots(&root);
        let x86_elf = make_fake_elf64(62); // EM_X86_64
        let manifest = FxpManifest {
            schema_version: 1,
            id: "bad-arch-core".into(),
            name: "Wrong Arch".into(),
            version: "1.0.0".into(),
            kind: FxpKind::Core,
            description: "".into(),
            guide: None,
            sync_provider: None,
            files: vec![FxpFileEntry {
                src: "payload/x86_libretro.so".into(),
                dest: "Cores/x86_libretro.so".into(),
                size: x86_elf.len() as u64,
                sha256: Sha256::digest_hex(&x86_elf),
                no_overwrite: false,
            }],
        };
        let fxp_path = root.join("wrong_arch.fxp");
        build_fxp(&fxp_path, &manifest, &[("payload/x86_libretro.so", &x86_elf)]);

        let err = install_fxp_package_with_opts(&fxp_path, &roots, true).unwrap_err();
        assert!(err.contains("architecture mismatch"), "unexpected err: {err}");
        assert!(!roots.cores_dir.join("x86_libretro.so").exists());
        assert!(!roots.installed_json_path.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn tampered_sha256_rolls_back_with_zero_residue() {
        let root = temp_dir("tamper");
        let roots = make_roots(&root);
        let good = b"GOOD_CORE";
        let bad = b"BAD__CORE";
        let manifest = FxpManifest {
            schema_version: 1,
            id: "test-core".into(),
            name: "Test Core".into(),
            version: "1.0.0".into(),
            kind: FxpKind::Core,
            description: "".into(),
            guide: None,
            sync_provider: None,
            files: vec![FxpFileEntry {
                src: "payload/test_libretro.so".into(),
                dest: "Cores/test_libretro.so".into(),
                size: good.len() as u64,
                sha256: Sha256::digest_hex(good),
                no_overwrite: false,
            }],
        };
        let fxp_path = root.join("tampered.fxp");
        build_fxp(&fxp_path, &manifest, &[("payload/test_libretro.so", bad)]);
        let err = install_fxp_package(&fxp_path, &roots).unwrap_err();
        assert!(err.contains("sha256 mismatch"));
        assert!(!roots.cores_dir.join("test_libretro.so").exists());
        assert!(!roots.installed_json_path.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn forbidden_paths_rejected() {
        let root = temp_dir("forbidden");
        let roots = make_roots(&root);
        let data = b"evil";
        for bad_dest in [
            "Games/GBA/evil.gba",
            "Saves/GBA/evil.srm",
            "config/user.toml",
            "Themes/other/theme.toml",
        ] {
            let manifest = FxpManifest {
                schema_version: 1,
                id: "my-theme".into(),
                name: "Bad".into(),
                version: "1.0.0".into(),
                kind: FxpKind::Theme,
                description: "".into(),
                guide: None,
                sync_provider: None,
                files: vec![FxpFileEntry {
                    src: "payload/f".into(),
                    dest: bad_dest.into(),
                    size: data.len() as u64,
                    sha256: Sha256::digest_hex(data),
                    no_overwrite: false,
                }],
            };
            let fxp_path = root.join("bad.fxp");
            build_fxp(&fxp_path, &manifest, &[("payload/f", data)]);
            assert!(install_fxp_package(&fxp_path, &roots).is_err(), "should reject {bad_dest}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sync_pack_install_preserves_user_config_and_uninstalls() {
        let root = temp_dir("sync_pack");
        let roots = make_roots(&root);
        let cfg_bytes = br#"{"mode":"diagnose"}"#;
        let readme_bytes = b"# SaveDeck Sync";

        let manifest = FxpManifest {
            schema_version: 1,
            id: "sync-savedeck-bridge".into(),
            name: "SaveDeck 电池存档桥".into(),
            version: "1.5.0".into(),
            kind: FxpKind::Sync,
            description: "WebDAV SaveDeck bridge".into(),
            guide: None,
            sync_provider: Some(FxpSyncProvider {
                driver: "savedeck_webdav".into(),
                default_config_path: "Mods/sync-savedeck-bridge/config.json".into(),
                supports_diagnose: true,
                supports_playtime: false,
                platforms: vec!["GBA".into(), "GB".into(), "GBC".into()],
            }),
            files: vec![
                FxpFileEntry {
                    src: "payload/config.json".into(),
                    dest: "Mods/sync-savedeck-bridge/config.json".into(),
                    size: cfg_bytes.len() as u64,
                    sha256: Sha256::digest_hex(cfg_bytes),
                    no_overwrite: true,
                },
                FxpFileEntry {
                    src: "payload/README.md".into(),
                    dest: "Mods/sync-savedeck-bridge/README.md".into(),
                    size: readme_bytes.len() as u64,
                    sha256: Sha256::digest_hex(readme_bytes),
                    no_overwrite: false,
                },
            ],
        };
        let fxp_path = root.join("fluxos-sync-savedeck-bridge-v1.5.0.fxp");
        build_fxp(
            &fxp_path,
            &manifest,
            &[
                ("payload/config.json", cfg_bytes),
                ("payload/README.md", readme_bytes),
            ],
        );

        let report = install_fxp_package(&fxp_path, &roots).unwrap();
        assert!(report.ok);
        assert_eq!(report.kind, "sync");
        assert_eq!(report.files_installed, 2);

        // User edits config.json; re-installing must not overwrite it.
        let cfg_dest = roots.mods_dir.join("sync-savedeck-bridge/config.json");
        fs::write(&cfg_dest, br#"{"mode":"two-way"}"#).unwrap();
        let report2 = install_fxp_package(&fxp_path, &roots).unwrap();
        assert_eq!(
            report2.skipped_existing,
            vec!["Mods/sync-savedeck-bridge/config.json"]
        );
        assert_eq!(fs::read_to_string(&cfg_dest).unwrap(), r#"{"mode":"two-way"}"#);

        let store = InstalledFxpStore::load(&roots.installed_json_path);
        assert_eq!(store.packages.len(), 1);
        assert_eq!(
            store.packages[0]
                .sync_provider
                .as_ref()
                .map(|s| s.driver.as_str()),
            Some("savedeck_webdav")
        );

        let removed = uninstall_fxp_package("sync-savedeck-bridge", &roots).unwrap();
        assert_eq!(removed, 1); // README removed, user-edited config preserved
        assert!(cfg_dest.is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_and_uninstall_locale_fxp_pack() {
        let root = std::env::temp_dir().join(format!(
            "fluxui_fxp_locale_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let roots = make_roots(&root);

        let locale_json = r#"{"code":"ja-JP","name":"Japanese","native_name":"日本語","strings":{"nav.overview":"概要"}}"#.as_bytes();
        let manifest = FxpManifest {
            format: "fluxos-pack".to_string(),
            schema_version: 1,
            id: "locale-ja-jp".to_string(),
            name: "Japanese Locale Pack".to_string(),
            version: "1.0.0".to_string(),
            kind: FxpKind::Locale,
            arch: "any".to_string(),
            description: "Japanese UI translation".to_string(),
            author: "Community".to_string(),
            platforms: vec![],
            min_fluxos_version: String::new(),
            sync_provider: None,
            core_guide: None,
            files: vec![FxpFileEntry {
                src: "i18n/ja-JP.json".to_string(),
                dest: "Mods/i18n/ja-JP.json".to_string(),
                sha256: sha256_hex(locale_json),
                executable: false,
                overwrite: true,
            }],
        };

        let fxp_path = root.join("fluxos-locale-ja-jp-v1.0.0.fxp");
        build_test_fxp(&fxp_path, &manifest, &[("i18n/ja-JP.json", locale_json)]);

        let report = install_fxp_package(&fxp_path, &roots).unwrap();
        assert_eq!(report.kind, "locale");
        assert_eq!(report.files_installed, 1);
        let installed_file = roots.mods_dir.join("i18n/ja-JP.json");
        assert!(installed_file.is_file());

        let removed = uninstall_fxp_package("locale-ja-jp", &roots).unwrap();
        assert_eq!(removed, 1);
        assert!(!installed_file.exists());

        let _ = fs::remove_dir_all(&root);
    }
}
