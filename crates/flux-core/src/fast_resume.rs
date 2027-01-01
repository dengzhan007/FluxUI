//! Fast-Resume state persistence and crash-loop fuse (`fast_resume.attempting`).
//!
//! When power is turned off or the device reboots while inside a game, FluxUI writes
//! `fast_resume.toml` (with `sync`). On next boot, if `fast_resume.attempting` is NOT
//! present, FluxUI immediately launches the recorded game with zero prompt and zero
//! delay, after writing `fast_resume.attempting`.
//!
//! Once the game runs stably (e.g. ~180 frames / 3s for direct libretro cores, or clean
//! exit), `fast_resume.attempting` is removed. If the game crashes or hangs during
//! resume and the user reboots, the leftover `fast_resume.attempting` automatically
//! trips the fuse, clearing both files and returning safely to the main menu without
//! reserving any BaseOS boot keys (`L1`/`R1`).

use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const FAST_RESUME_FILE: &str = "fast_resume.toml";
pub const FAST_RESUME_ATTEMPTING_FILE: &str = "fast_resume.attempting";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FastResumeEntry {
    pub platform_id: String,
    pub rom_path: PathBuf,
    pub game_title: String,
    /// Runner tier: `"direct"`, `"retroarch"`, `"standalone"`, or `"portmaster"`.
    #[serde(default = "default_runner_tier")]
    pub runner: String,
    #[serde(default)]
    pub saved_at: u64,
}

fn default_runner_tier() -> String {
    "direct".to_string()
}

impl FastResumeEntry {
    pub fn new(platform_id: &str, rom_path: &Path, game_title: &str, runner: &str) -> Self {
        let saved_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Self {
            platform_id: platform_id.to_string(),
            rom_path: rom_path.to_path_buf(),
            game_title: game_title.to_string(),
            runner: runner.to_string(),
            saved_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FastResumeStartup {
    /// Feature disabled in `user.toml`.
    Disabled,
    /// No pending Fast-Resume record.
    None,
    /// A previous resume attempt left `fast_resume.attempting`; fuse tripped and cleared.
    TrippedFuse,
    /// Safe to resume directly into this game with no prompt/delay.
    Resume(FastResumeEntry),
}

pub fn default_fast_resume_dir() -> PathBuf {
    std::env::var_os("FLUXUI_INSTANCE_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let primary = PathBuf::from("/mnt/sdcard/.fluxos/instances/fluxui--pocket-ais");
            let legacy = PathBuf::from("/mnt/sdcard/.baseos/instances/fluxui--pocket-ais");
            if primary.exists() || !legacy.exists() {
                primary
            } else {
                legacy
            }
        })
}

pub fn fast_resume_path(dir: &Path) -> PathBuf {
    dir.join(FAST_RESUME_FILE)
}

pub fn fast_resume_attempting_path(dir: &Path) -> PathBuf {
    dir.join(FAST_RESUME_ATTEMPTING_FILE)
}

pub fn load_fast_resume(dir: &Path) -> Option<FastResumeEntry> {
    let raw = fs::read_to_string(fast_resume_path(dir)).ok()?;
    let entry: FastResumeEntry = toml::from_str(&raw).ok()?;
    if entry.platform_id.trim().is_empty() || entry.rom_path.as_os_str().is_empty() {
        return None;
    }
    Some(entry)
}

pub fn save_fast_resume(dir: &Path, entry: &FastResumeEntry) -> Result<(), String> {
    fs::create_dir_all(dir)
        .map_err(|e| format!("failed to create fast-resume dir {}: {e}", dir.display()))?;
    let raw = toml::to_string_pretty(entry)
        .map_err(|e| format!("failed to serialize fast-resume entry: {e}"))?;
    let dst = fast_resume_path(dir);
    let tmp = dir.join(format!("{FAST_RESUME_FILE}.tmp"));
    {
        let mut f =
            File::create(&tmp).map_err(|e| format!("failed to create {}: {e}", tmp.display()))?;
        f.write_all(raw.as_bytes())
            .map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
        let _ = f.sync_all();
    }
    fs::rename(&tmp, &dst).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("failed to rename {} -> {}: {e}", tmp.display(), dst.display())
    })?;
    #[cfg(unix)]
    unsafe {
        libc::sync();
    }
    Ok(())
}

pub fn clear_fast_resume(dir: &Path) {
    let _ = fs::remove_file(fast_resume_attempting_path(dir));
    let _ = fs::remove_file(fast_resume_path(dir));
}

pub fn mark_attempting(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir)
        .map_err(|e| format!("failed to create fast-resume dir {}: {e}", dir.display()))?;
    let path = fast_resume_attempting_path(dir);
    let mut f =
        File::create(&path).map_err(|e| format!("failed to create {}: {e}", path.display()))?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let _ = writeln!(f, "{ts}");
    let _ = f.sync_all();
    #[cfg(unix)]
    unsafe {
        libc::sync();
    }
    Ok(())
}

pub fn clear_attempting(dir: &Path) {
    let _ = fs::remove_file(fast_resume_attempting_path(dir));
}

pub fn is_attempting(dir: &Path) -> bool {
    fast_resume_attempting_path(dir).exists()
}

/// Evaluate Fast-Resume state on FluxUI startup.
///
/// If `fast_resume.attempting` is present, this trips the crash fuse, removes both
/// `fast_resume.attempting` and `fast_resume.toml`, and returns `TrippedFuse`.
pub fn check_startup_fast_resume(dir: &Path, fast_resume_enabled: bool) -> FastResumeStartup {
    if is_attempting(dir) {
        clear_fast_resume(dir);
        return FastResumeStartup::TrippedFuse;
    }
    if !fast_resume_enabled {
        return FastResumeStartup::Disabled;
    }
    match load_fast_resume(dir) {
        Some(entry) => FastResumeStartup::Resume(entry),
        None => FastResumeStartup::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fluxui_fast_resume_{tag}_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn fast_resume_roundtrip_and_startup_states() {
        let dir = temp_dir("roundtrip");
        assert_eq!(check_startup_fast_resume(&dir, true), FastResumeStartup::None);

        let entry = FastResumeEntry::new("gba", Path::new("/roms/gba/test.gba"), "Test", "direct");
        save_fast_resume(&dir, &entry).expect("save");
        assert_eq!(
            check_startup_fast_resume(&dir, false),
            FastResumeStartup::Disabled
        );
        assert_eq!(
            check_startup_fast_resume(&dir, true),
            FastResumeStartup::Resume(entry.clone())
        );

        // Entering fast-resume marks attempting; if it crashes, next boot trips the fuse.
        mark_attempting(&dir).expect("mark");
        assert!(is_attempting(&dir));
        assert_eq!(
            check_startup_fast_resume(&dir, true),
            FastResumeStartup::TrippedFuse
        );
        assert!(!is_attempting(&dir));
        assert!(load_fast_resume(&dir).is_none());

        // Subsequent boot is clean.
        assert_eq!(check_startup_fast_resume(&dir, true), FastResumeStartup::None);
        let _ = fs::remove_dir_all(&dir);
    }
}
