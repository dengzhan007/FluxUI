//! Clock-independent battery-save hash guard for auto-resume states.
//!
//! Prevents stale auto-saved states (`.resume.state` / RetroArch `.state.auto`) from
//! silently rolling back newer in-game battery saves (`.srm`, `.sav`, `.mcr`, etc.)
//! updated externally via LinkSave, cloud sync, SD card copy, or another emulator.
//!
//! Uses `file_size + IEEE CRC32` (never `mtime`) so offline handhelds with drifted
//! RTC clocks remain 100% deterministic. Fast-path compares file count, paths, and
//! byte sizes first before streaming CRC32 in 64 KiB chunks.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub const SAVE_GUARD_VERSION: u32 = 1;

/// Battery-save / memory-card extensions guarded alongside a ROM or platform save dir.
pub const BATTERY_SAVE_EXTENSIONS: &[&str] = &[
    "srm", "sav", "mcr", "eep", "fla", "sra", "brm", "nv", "rtc",
];

const CRC32_TABLE: [u32; 256] = build_crc32_table();

const fn build_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

/// Compute standard IEEE 802.3 CRC32 over an in-memory byte slice.
pub fn crc32_bytes(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        let idx = ((crc ^ (b as u32)) & 0xFF) as usize;
        crc = (crc >> 8) ^ CRC32_TABLE[idx];
    }
    !crc
}

/// Stream a file in 64 KiB chunks and return `(byte_len, ieee_crc32)`.
pub fn crc32_file(path: &Path) -> io::Result<(u64, u32)> {
    let mut file = fs::File::open(path)?;
    let mut buf = [0u8; 64 * 1024];
    let mut crc = 0xFFFF_FFFFu32;
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        for &b in &buf[..n] {
            let idx = ((crc ^ (b as u32)) & 0xFF) as usize;
            crc = (crc >> 8) ^ CRC32_TABLE[idx];
        }
    }
    Ok((total, !crc))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveGuardEntry {
    pub path: String,
    pub size: u64,
    pub crc32: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveGuardMeta {
    pub version: u32,
    pub entries: Vec<SaveGuardEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeGuardDecision {
    /// Recorded battery-save fingerprint matches current disk state.
    Allow,
    /// No valid sidecar guard exists yet (e.g. legacy `.resume.state` before upgrade).
    AllowNoGuard,
    /// Battery save(s) were added, removed, resized, or modified since the auto-state was written.
    SkipBatterySaveChanged { reason: String },
}

/// Sidecar guard metadata path for a given auto-resume state file (`<state_path>.guard.json`).
pub fn resume_guard_path(state_path: &Path) -> PathBuf {
    let mut os = state_path.as_os_str().to_os_string();
    os.push(".guard.json");
    PathBuf::from(os)
}

/// Host-side RetroArch auto-state path (`<saves_root>/retroarch/<platform_id>/<stem>.state.auto`).
pub fn retroarch_auto_state_path(
    saves_root: &Path,
    platform_id: &str,
    rom_path: &Path,
) -> PathBuf {
    let stem = rom_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("game");
    saves_root
        .join("retroarch")
        .join(platform_id)
        .join(format!("{stem}.state.auto"))
}

/// Collect existing battery-save files for `(platform_id, rom_path)` across both the ROM
/// directory (`savefiles_in_content_dir`) and `<saves_root>/<platform_id>`.
///
/// Uses direct `stat()` probing (O(1) regardless of ROM directory size) and avoids
/// case-insensitive duplicates on FAT32/exFAT filesystems.
pub fn collect_battery_save_paths(
    saves_root: &Path,
    platform_id: &str,
    rom_path: &Path,
) -> Vec<PathBuf> {
    let Some(stem) = rom_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
    else {
        return Vec::new();
    };

    let mut dirs: Vec<PathBuf> = Vec::with_capacity(2);
    if let Some(parent) = rom_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        dirs.push(parent.to_path_buf());
    }
    let save_dir = saves_root.join(platform_id);
    if !dirs.iter().any(|d| d == &save_dir) {
        dirs.push(save_dir);
    }

    let mut found: Vec<PathBuf> = Vec::new();
    for dir in &dirs {
        for &ext in BATTERY_SAVE_EXTENSIONS {
            let lower = dir.join(format!("{stem}.{ext}"));
            if lower.is_file() {
                found.push(lower);
                continue;
            }
            let upper = dir.join(format!("{stem}.{}", ext.to_ascii_uppercase()));
            if upper.is_file() {
                found.push(upper);
            }
        }
    }

    found.sort_by(|a, b| a.to_string_lossy().cmp(&b.to_string_lossy()));
    found.dedup();
    found
}

/// Snapshot current battery-save `(size, crc32)` entries and atomically write `<state_path>.guard.json`.
pub fn write_resume_guard(
    state_path: &Path,
    saves_root: &Path,
    platform_id: &str,
    rom_path: &Path,
) -> io::Result<SaveGuardMeta> {
    let paths = collect_battery_save_paths(saves_root, platform_id, rom_path);
    let mut entries = Vec::with_capacity(paths.len());
    for p in paths {
        let (size, crc32) = crc32_file(&p)?;
        entries.push(SaveGuardEntry {
            path: p.to_string_lossy().into_owned(),
            size,
            crc32,
        });
    }
    let meta = SaveGuardMeta {
        version: SAVE_GUARD_VERSION,
        entries,
    };

    let guard_path = resume_guard_path(state_path);
    if let Some(parent) = guard_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }

    let json = serde_json::to_vec_pretty(&meta)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut tmp_os = guard_path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp_path = PathBuf::from(tmp_os);
    fs::write(&tmp_path, &json)?;
    fs::rename(&tmp_path, &guard_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        e
    })?;
    Ok(meta)
}

/// Verify whether an auto-resume state is still consistent with current battery saves on disk.
///
/// Never consults `mtime`. Checks file count, path set, and file sizes first (O(1) `stat()`),
/// and only streams CRC32 for files whose sizes match.
pub fn verify_resume_guard(
    state_path: &Path,
    saves_root: &Path,
    platform_id: &str,
    rom_path: &Path,
) -> ResumeGuardDecision {
    let guard_path = resume_guard_path(state_path);
    if !guard_path.is_file() {
        return ResumeGuardDecision::AllowNoGuard;
    }

    let raw = match fs::read(&guard_path) {
        Ok(b) => b,
        Err(_) => return ResumeGuardDecision::AllowNoGuard,
    };
    let meta: SaveGuardMeta = match serde_json::from_slice(&raw) {
        Ok(m) => m,
        Err(_) => return ResumeGuardDecision::AllowNoGuard,
    };

    let current_paths = collect_battery_save_paths(saves_root, platform_id, rom_path);
    if current_paths.len() != meta.entries.len() {
        return ResumeGuardDecision::SkipBatterySaveChanged {
            reason: format!(
                "battery save count changed ({} -> {})",
                meta.entries.len(),
                current_paths.len()
            ),
        };
    }

    // Fast path: check exact paths and byte sizes before hashing any file.
    for (cur_path, expected) in current_paths.iter().zip(meta.entries.iter()) {
        let cur_str = cur_path.to_string_lossy();
        if cur_str != expected.path {
            return ResumeGuardDecision::SkipBatterySaveChanged {
                reason: format!("battery save path changed ({} -> {cur_str})", expected.path),
            };
        }
        let cur_size = match fs::metadata(cur_path) {
            Ok(m) => m.len(),
            Err(e) => {
                return ResumeGuardDecision::SkipBatterySaveChanged {
                    reason: format!("battery save stat failed ({cur_str}): {e}"),
                };
            }
        };
        if cur_size != expected.size {
            return ResumeGuardDecision::SkipBatterySaveChanged {
                reason: format!(
                    "battery save size changed: {cur_str} ({} -> {cur_size} bytes)",
                    expected.size
                ),
            };
        }
    }

    // Content verification: sizes match, now verify IEEE CRC32.
    for (cur_path, expected) in current_paths.iter().zip(meta.entries.iter()) {
        match crc32_file(cur_path) {
            Ok((size, crc)) => {
                if size != expected.size || crc != expected.crc32 {
                    return ResumeGuardDecision::SkipBatterySaveChanged {
                        reason: format!(
                            "battery save CRC32 changed: {} ({:08x} -> {:08x})",
                            expected.path, expected.crc32, crc
                        ),
                    };
                }
            }
            Err(e) => {
                return ResumeGuardDecision::SkipBatterySaveChanged {
                    reason: format!("battery save read failed ({}): {e}", expected.path),
                };
            }
        }
    }

    ResumeGuardDecision::Allow
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_workspace(tag: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "flux_save_guard_{tag}_{}_{}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn crc32_matches_standard_ieee_test_vector() {
        assert_eq!(crc32_bytes(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32_bytes(b""), 0x0000_0000);
    }

    #[test]
    fn guard_allows_unchanged_and_legacy_missing_or_corrupt_guard() {
        let root = temp_workspace("allow");
        let rom_dir = root.join("Roms/GBA");
        let saves_root = root.join("Saves");
        fs::create_dir_all(&rom_dir).unwrap();
        fs::create_dir_all(saves_root.join("gba")).unwrap();

        let rom = rom_dir.join("Pokemon.gba");
        let srm = rom_dir.join("Pokemon.srm");
        let state = saves_root.join("gba/Pokemon.resume.state");
        fs::write(&rom, b"ROM").unwrap();
        fs::write(&srm, vec![0xAA; 128 * 1024]).unwrap();
        fs::write(&state, b"STATE").unwrap();

        // Legacy state without guard file -> AllowNoGuard
        assert_eq!(
            verify_resume_guard(&state, &saves_root, "gba", &rom),
            ResumeGuardDecision::AllowNoGuard
        );

        // Write guard -> Allow
        let meta = write_resume_guard(&state, &saves_root, "gba", &rom).unwrap();
        assert_eq!(meta.version, SAVE_GUARD_VERSION);
        assert_eq!(meta.entries.len(), 1);
        assert_eq!(meta.entries[0].size, 128 * 1024);
        assert_eq!(
            verify_resume_guard(&state, &saves_root, "gba", &rom),
            ResumeGuardDecision::Allow
        );

        // Corrupt guard JSON -> fail-open AllowNoGuard
        fs::write(resume_guard_path(&state), b"{not valid json").unwrap();
        assert_eq!(
            verify_resume_guard(&state, &saves_root, "gba", &rom),
            ResumeGuardDecision::AllowNoGuard
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn guard_detects_same_size_one_byte_edit_size_change_add_and_delete() {
        let root = temp_workspace("detect");
        let rom_dir = root.join("Roms/GBA");
        let saves_root = root.join("Saves");
        fs::create_dir_all(&rom_dir).unwrap();
        fs::create_dir_all(saves_root.join("gba")).unwrap();

        let rom = rom_dir.join("Metroid.gba");
        let srm = rom_dir.join("Metroid.srm");
        let state = saves_root.join("gba/Metroid.resume.state");
        fs::write(&rom, b"ROM").unwrap();
        let mut data = vec![0x11u8; 64 * 1024];
        fs::write(&srm, &data).unwrap();
        fs::write(&state, b"STATE").unwrap();

        write_resume_guard(&state, &saves_root, "gba", &rom).unwrap();
        assert_eq!(
            verify_resume_guard(&state, &saves_root, "gba", &rom),
            ResumeGuardDecision::Allow
        );

        // 1. Same-size 1-byte modification (clock-independent CRC32 catches it)
        data[12345] ^= 0x01;
        fs::write(&srm, &data).unwrap();
        assert!(matches!(
            verify_resume_guard(&state, &saves_root, "gba", &rom),
            ResumeGuardDecision::SkipBatterySaveChanged { reason } if reason.contains("CRC32")
        ));

        // 2. Size change (fast-path catches it before hashing)
        write_resume_guard(&state, &saves_root, "gba", &rom).unwrap();
        data.push(0x22);
        fs::write(&srm, &data).unwrap();
        assert!(matches!(
            verify_resume_guard(&state, &saves_root, "gba", &rom),
            ResumeGuardDecision::SkipBatterySaveChanged { reason } if reason.contains("size")
        ));

        // 3. New battery save added (e.g. .rtc or .sav synced in)
        write_resume_guard(&state, &saves_root, "gba", &rom).unwrap();
        let rtc = rom_dir.join("Metroid.rtc");
        fs::write(&rtc, b"RTC_DATA").unwrap();
        assert!(matches!(
            verify_resume_guard(&state, &saves_root, "gba", &rom),
            ResumeGuardDecision::SkipBatterySaveChanged { reason } if reason.contains("count")
        ));

        // 4. Battery save deleted
        write_resume_guard(&state, &saves_root, "gba", &rom).unwrap();
        fs::remove_file(&rtc).unwrap();
        assert!(matches!(
            verify_resume_guard(&state, &saves_root, "gba", &rom),
            ResumeGuardDecision::SkipBatterySaveChanged { reason } if reason.contains("count")
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn guard_works_when_game_has_no_battery_save_yet_and_one_arrives_later() {
        let root = temp_workspace("empty_then_new");
        let rom_dir = root.join("Roms/PS1");
        let saves_root = root.join("Saves");
        fs::create_dir_all(&rom_dir).unwrap();
        fs::create_dir_all(saves_root.join("ps1")).unwrap();

        let rom = rom_dir.join("FF7.chd");
        let state = saves_root.join("ps1/FF7.resume.state");
        fs::write(&rom, b"CHD").unwrap();
        fs::write(&state, b"STATE").unwrap();

        let meta = write_resume_guard(&state, &saves_root, "ps1", &rom).unwrap();
        assert!(meta.entries.is_empty());
        assert_eq!(
            verify_resume_guard(&state, &saves_root, "ps1", &rom),
            ResumeGuardDecision::Allow
        );

        // External sync brings in FF7.mcr
        fs::write(saves_root.join("ps1/FF7.mcr"), vec![0x55; 128 * 1024]).unwrap();
        assert!(matches!(
            verify_resume_guard(&state, &saves_root, "ps1", &rom),
            ResumeGuardDecision::SkipBatterySaveChanged { .. }
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn retroarch_auto_state_path_matches_chroot_layout() {
        let p = retroarch_auto_state_path(
            Path::new("/mnt/sdcard/Saves"),
            "n64",
            Path::new("/mnt/sdcard/Roms/N64/Super Mario 64.z64"),
        );
        assert_eq!(
            p,
            PathBuf::from("/mnt/sdcard/Saves/retroarch/n64/Super Mario 64.state.auto")
        );
    }
}
