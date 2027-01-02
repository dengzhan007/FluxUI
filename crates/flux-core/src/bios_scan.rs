//! Core-aware BIOS missing scanner (covering both built-in eMMC cores and
//! extension-installed `.fxp` / TF-card / Mod cores) and automatic BIOS
//! subdirectory routing for unified uploads.

use crate::bios::{
    BiosFileState, PLATFORM_BIOS_CATALOG, inspect_platform_bios, normalize_bios_platform_id,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// A single installed/active core discovered from built-in eMMC or extension storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreBiosProbe {
    pub core_so: String,
    pub core_name: String,
    /// `"builtin"` or `"extension"`
    pub source: String,
    /// Display label such as `"内置核心"` or `"扩展核心 (.fxp)"`
    pub source_label: String,
    /// Optional explicit platform IDs associated with this core.
    #[serde(default)]
    pub platforms: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingBiosCoreRef {
    pub core_so: String,
    pub core_name: String,
    pub source: String,
    pub source_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingBiosItem {
    pub platform_id: String,
    pub platform_name: String,
    pub entry_id: String,
    pub label: String,
    pub required: bool,
    pub state: BiosFileState,
    pub accepted_filenames: Vec<String>,
    pub canonical_rel_path: String,
    pub found_rel_path: Option<String>,
    pub actual_bytes: Option<u64>,
    pub expected_sizes: Vec<u64>,
    pub min_bytes: u64,
    pub cores: Vec<MissingBiosCoreRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BiosScanReport {
    pub bios_dir: String,
    pub scanned_cores_total: usize,
    pub builtin_cores_count: usize,
    pub extension_cores_count: usize,
    pub required_missing_count: usize,
    pub optional_missing_count: usize,
    pub invalid_count: usize,
    pub missing_items: Vec<MissingBiosItem>,
}

fn normalize_core_stem(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    let basename = Path::new(&lower)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&lower);
    basename
        .strip_suffix("_libretro.so")
        .or_else(|| basename.strip_suffix(".so"))
        .unwrap_or(basename)
        .replace('-', "_")
}

/// Map a libretro core `.so` filename (or stem) to the BIOS-relevant platform IDs
/// that it emulates.
pub fn platforms_for_core_filename(core_filename: &str) -> &'static [&'static str] {
    let stem = normalize_core_stem(core_filename);
    match stem.as_str() {
        "pcsx_rearmed" | "swanstation" | "duckstation" | "beetle_psx" | "beetle_psx_hw"
        | "mednafen_psx" => &["ps1"],
        "mgba" | "arq_gba" | "gpsp" | "vba_next" | "vbam" | "beetle_gba" | "mednafen_gba" => {
            &["gba"]
        }
        "gambatte" | "sameboy" | "gearboy" | "tgbdual" => &["gb", "gbc"],
        "genesis_plus_gx" | "genesis_plus_gx_wide" | "picodrive" => &["segacd"],
        "beetle_pce_fast" | "beetle_pce" | "mednafen_pce_fast" | "mednafen_pce" => &["pcecd"],
        "yabasanshiro" | "yabause" | "beetle_saturn" | "kronos" => &["ss"],
        "flycast" | "flycast_xtreme" => &["dc", "naomi"],
        "fceumm" | "nestopia" | "mesen" => &["fds"],
        "melonds" | "melondsds" | "desmume" => &["nds"],
        "opera" | "4do" => &["3do"],
        "beetle_pcfx" | "mednafen_pcfx" => &["pcfx"],
        "handy" => &["lynx"],
        "fbneo" | "fbalpha2012" | "fbalpha2012_neogeo" => &["neogeo"],
        "neocd" => &["neogeocd"],
        "ppsspp" => &["psp"],
        "a5200" | "atari800" => &["atari5200"],
        "prosystem" => &["atari7800"],
        "bluemsx" | "fmsx" => &["msx"],
        "pokemini" => &["pokemini"],
        _ => &[],
    }
}

/// Automatically resolve the canonical relative BIOS path for a plain filename
/// uploaded via the unified BIOS upload entry (e.g. `dc_boot.bin` -> `dc/dc_boot.bin`,
/// `ppge_atlas.zim` -> `PPSSPP/ppge_atlas.zim`, `neocdz.zip` -> `neocd/neocdz.zip`).
///
/// Returns `(rel_path, auto_routed)` where `auto_routed` is `true` if a subdirectory
/// prefix was automatically inferred.
pub fn resolve_auto_bios_rel_path(filename: &str) -> (String, bool) {
    let trimmed = filename.trim();
    if trimmed.is_empty() || trimmed.contains('/') {
        return (trimmed.to_string(), false);
    }
    for def in PLATFORM_BIOS_CATALOG {
        for spec in def.specs {
            for &cand in spec.filenames {
                let cand_path = Path::new(cand);
                let Some(cand_base) = cand_path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if cand_base.eq_ignore_ascii_case(trimmed) {
                    if let Some(parent) = cand_path.parent().and_then(|p| p.to_str()) {
                        if !parent.is_empty() {
                            return (format!("{parent}/{trimmed}"), true);
                        }
                    }
                    return (trimmed.to_string(), false);
                }
            }
        }
    }
    (trimmed.to_string(), false)
}

/// Inspect missing or invalid BIOS files across all provided cores (both built-in and
/// extension-installed cores), deduplicated by `(platform_id, entry_id)`.
pub fn inspect_missing_bios_for_cores(
    bios_dir: &Path,
    cores: &[CoreBiosProbe],
) -> BiosScanReport {
    // Deduplicate cores by (normalized_so, source) so counts are clean.
    let mut unique_cores: BTreeMap<(String, String), CoreBiosProbe> = BTreeMap::new();
    for probe in cores {
        let so_key = probe.core_so.trim().to_ascii_lowercase();
        if so_key.is_empty() {
            continue;
        }
        let src_key = probe.source.trim().to_ascii_lowercase();
        unique_cores
            .entry((so_key, src_key))
            .and_modify(|existing| {
                for p in &probe.platforms {
                    if !existing
                        .platforms
                        .iter()
                        .any(|ep| ep.eq_ignore_ascii_case(p))
                    {
                        existing.platforms.push(p.clone());
                    }
                }
            })
            .or_insert_with(|| probe.clone());
    }

    let mut builtin_cores_count = 0usize;
    let mut extension_cores_count = 0usize;
    let mut platform_to_cores: BTreeMap<String, Vec<MissingBiosCoreRef>> = BTreeMap::new();

    for probe in unique_cores.values() {
        if probe.source == "extension" {
            extension_cores_count += 1;
        } else {
            builtin_cores_count += 1;
        }

        let mut pids: BTreeSet<String> = BTreeSet::new();
        for &pid in platforms_for_core_filename(&probe.core_so) {
            pids.insert(normalize_bios_platform_id(pid));
        }
        for pid in &probe.platforms {
            let norm = normalize_bios_platform_id(pid);
            if !norm.is_empty() {
                pids.insert(norm);
            }
        }

        let core_ref = MissingBiosCoreRef {
            core_so: probe.core_so.clone(),
            core_name: probe.core_name.clone(),
            source: probe.source.clone(),
            source_label: probe.source_label.clone(),
        };

        for pid in pids {
            let list = platform_to_cores.entry(pid).or_default();
            if !list
                .iter()
                .any(|c| c.core_so.eq_ignore_ascii_case(&core_ref.core_so) && c.source == core_ref.source)
            {
                list.push(core_ref.clone());
            }
        }
    }

    let mut missing_items: Vec<MissingBiosItem> = Vec::new();
    let mut required_missing_count = 0usize;
    let mut optional_missing_count = 0usize;
    let mut invalid_count = 0usize;

    for (pid, core_refs) in platform_to_cores {
        let report = inspect_platform_bios(bios_dir, &pid);
        if report.entries.is_empty() {
            continue;
        }
        for entry in report.entries {
            if entry.state == BiosFileState::Ok {
                continue;
            }
            match entry.state {
                BiosFileState::Missing => {
                    if entry.required {
                        required_missing_count += 1;
                    } else {
                        optional_missing_count += 1;
                    }
                }
                BiosFileState::Empty | BiosFileState::InvalidSize => {
                    invalid_count += 1;
                }
                BiosFileState::Ok => unreachable!(),
            }
            let canonical_rel_path = entry
                .accepted_filenames
                .first()
                .cloned()
                .unwrap_or_default();
            missing_items.push(MissingBiosItem {
                platform_id: report.platform_id.clone(),
                platform_name: report.platform_name.clone(),
                entry_id: entry.id,
                label: entry.label,
                required: entry.required,
                state: entry.state,
                accepted_filenames: entry.accepted_filenames,
                canonical_rel_path,
                found_rel_path: entry.found_rel_path,
                actual_bytes: entry.actual_bytes,
                expected_sizes: entry.expected_sizes,
                min_bytes: entry.min_bytes,
                cores: core_refs.clone(),
            });
        }
    }

    // Sort: invalid first, then required missing, then optional missing; then platform_id + entry_id.
    missing_items.sort_by(|a, b| {
        let rank = |item: &MissingBiosItem| -> u8 {
            match item.state {
                BiosFileState::Empty | BiosFileState::InvalidSize => 0,
                BiosFileState::Missing if item.required => 1,
                BiosFileState::Missing => 2,
                BiosFileState::Ok => 3,
            }
        };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.platform_id.cmp(&b.platform_id))
            .then_with(|| a.entry_id.cmp(&b.entry_id))
    });

    BiosScanReport {
        bios_dir: bios_dir.to_string_lossy().to_string(),
        scanned_cores_total: builtin_cores_count + extension_cores_count,
        builtin_cores_count,
        extension_cores_count,
        required_missing_count,
        optional_missing_count,
        invalid_count,
        missing_items,
    }
}

/// Inspect missing BIOS files for one or more newly installed core `.so` files
/// (e.g. from `.fxp` installation or direct `*_libretro.so` upload).
pub fn inspect_missing_bios_for_core_files(
    bios_dir: &Path,
    core_files: &[String],
    source: &str,
    source_label: &str,
) -> Vec<MissingBiosItem> {
    let probes: Vec<CoreBiosProbe> = core_files
        .iter()
        .filter_map(|rel| {
            let basename = Path::new(rel).file_name()?.to_str()?;
            if !basename.to_ascii_lowercase().ends_with(".so") {
                return None;
            }
            let stem = normalize_core_stem(basename);
            Some(CoreBiosProbe {
                core_so: basename.to_string(),
                core_name: stem,
                source: source.to_string(),
                source_label: source_label.to_string(),
                platforms: Vec::new(),
            })
        })
        .collect();
    if probes.is_empty() {
        return Vec::new();
    }
    inspect_missing_bios_for_cores(bios_dir, &probes).missing_items
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("flux_bios_scan_{tag}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn scans_both_builtin_and_extension_cores_and_clears_when_bios_present() {
        let dir = make_temp_dir("both");
        let probes = vec![
            CoreBiosProbe {
                core_so: "pcsx_rearmed_libretro.so".into(),
                core_name: "PCSX ReARMed".into(),
                source: "builtin".into(),
                source_label: "内置核心".into(),
                platforms: vec!["ps1".into()],
            },
            CoreBiosProbe {
                core_so: "opera_libretro.so".into(),
                core_name: "Opera (3DO)".into(),
                source: "extension".into(),
                source_label: "扩展核心 (.fxp)".into(),
                platforms: vec!["3do".into()],
            },
            CoreBiosProbe {
                core_so: "neocd_libretro.so".into(),
                core_name: "NeoCD".into(),
                source: "extension".into(),
                source_label: "扩展核心 (.fxp)".into(),
                platforms: vec![],
            },
        ];

        let report = inspect_missing_bios_for_cores(&dir, &probes);
        assert_eq!(report.scanned_cores_total, 3);
        assert_eq!(report.builtin_cores_count, 1);
        assert_eq!(report.extension_cores_count, 2);
        assert_eq!(report.required_missing_count, 2); // 3do + neogeocd
        assert_eq!(report.optional_missing_count, 1); // ps1
        assert!(report.missing_items.iter().any(|i| i.platform_id == "3do" && i.required));
        assert!(report.missing_items.iter().any(|i| i.platform_id == "neogeocd" && i.required));
        assert!(report.missing_items.iter().any(|i| i.platform_id == "ps1" && !i.required));

        // Add valid 3DO BIOS -> should disappear from missing_items.
        fs::write(dir.join("panafz1.bin"), vec![0u8; 1_048_576]).unwrap();
        let report2 = inspect_missing_bios_for_cores(&dir, &probes);
        assert_eq!(report2.required_missing_count, 1);
        assert!(!report2.missing_items.iter().any(|i| i.platform_id == "3do"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_routes_known_bios_subdirectories() {
        assert_eq!(
            resolve_auto_bios_rel_path("dc_boot.bin"),
            ("dc/dc_boot.bin".into(), true)
        );
        assert_eq!(
            resolve_auto_bios_rel_path("naomi.zip"),
            ("dc/naomi.zip".into(), true)
        );
        assert_eq!(
            resolve_auto_bios_rel_path("ppge_atlas.zim"),
            ("PPSSPP/ppge_atlas.zim".into(), true)
        );
        assert_eq!(
            resolve_auto_bios_rel_path("neocdz.zip"),
            ("neocd/neocdz.zip".into(), true)
        );
        assert_eq!(
            resolve_auto_bios_rel_path("scph5501.bin"),
            ("scph5501.bin".into(), false)
        );
    }

    #[test]
    fn inspect_missing_bios_for_core_files_detects_extension_core_requirements() {
        let dir = make_temp_dir("core_files");
        let missing = inspect_missing_bios_for_core_files(
            &dir,
            &["Cores/beetle_pcfx_libretro.so".into()],
            "extension",
            "扩展核心 (.fxp)",
        );
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].platform_id, "pcfx");
        assert!(missing[0].required);
        assert_eq!(missing[0].canonical_rel_path, "pcfx.rom");

        let _ = fs::remove_dir_all(&dir);
    }
}
