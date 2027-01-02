//! Per-platform BIOS catalog, health validation, boot-animation core options,
//! and optional per-platform BIOS file override staging.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Static specification for one logical BIOS requirement or optional boot ROM.
#[derive(Debug, Clone, Copy)]
pub struct BiosSpec {
    pub id: &'static str,
    pub label: &'static str,
    /// Relative paths under `bios_dir` accepted for this BIOS (first is canonical).
    pub filenames: &'static [&'static str],
    /// Whether the platform generally requires this BIOS to boot games.
    pub required: bool,
    /// Whether this BIOS enables an authentic console boot animation.
    pub supports_boot_anim: bool,
    /// Exact accepted byte sizes (empty means any size >= `min_bytes`).
    pub expected_sizes: &'static [u64],
    /// Minimum non-corrupt file size in bytes.
    pub min_bytes: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct PlatformBiosDef {
    pub platform_id: &'static str,
    pub platform_name: &'static str,
    pub specs: &'static [BiosSpec],
}

pub const PLATFORM_BIOS_CATALOG: &[PlatformBiosDef] = &[
    PlatformBiosDef {
        platform_id: "ps1",
        platform_name: "PlayStation (PS1)",
        specs: &[BiosSpec {
            id: "ps1_bios",
            label: "PS1 主板 BIOS",
            filenames: &[
                "scph5501.bin",
                "scph5500.bin",
                "scph5502.bin",
                "scph1001.bin",
                "PSXONPSP660.bin",
            ],
            required: false,
            supports_boot_anim: true,
            expected_sizes: &[524_288],
            min_bytes: 524_288,
        }],
    },
    PlatformBiosDef {
        platform_id: "gba",
        platform_name: "Game Boy Advance",
        specs: &[BiosSpec {
            id: "gba_bios",
            label: "GBA 官方 BIOS",
            filenames: &["gba_bios.bin"],
            required: false,
            supports_boot_anim: true,
            expected_sizes: &[16_384],
            min_bytes: 16_384,
        }],
    },
    PlatformBiosDef {
        platform_id: "gb",
        platform_name: "Game Boy",
        specs: &[BiosSpec {
            id: "gb_bios",
            label: "GB 启动 ROM",
            filenames: &["gb_bios.bin", "dmg_boot.bin"],
            required: false,
            supports_boot_anim: true,
            expected_sizes: &[256],
            min_bytes: 256,
        }],
    },
    PlatformBiosDef {
        platform_id: "gbc",
        platform_name: "Game Boy Color",
        specs: &[BiosSpec {
            id: "gbc_bios",
            label: "GBC 启动 ROM",
            filenames: &["gbc_bios.bin", "cgb_boot.bin"],
            required: false,
            supports_boot_anim: true,
            expected_sizes: &[2_304],
            min_bytes: 2_304,
        }],
    },
    PlatformBiosDef {
        platform_id: "segacd",
        platform_name: "Sega CD",
        specs: &[BiosSpec {
            id: "segacd_bios",
            label: "Sega CD 区域 BIOS",
            filenames: &["bios_CD_U.bin", "bios_CD_E.bin", "bios_CD_J.bin"],
            required: true,
            supports_boot_anim: true,
            expected_sizes: &[131_072],
            min_bytes: 131_072,
        }],
    },
    PlatformBiosDef {
        platform_id: "pcecd",
        platform_name: "PC Engine CD",
        specs: &[BiosSpec {
            id: "pcecd_syscard",
            label: "Super CD-ROM² System Card",
            filenames: &["syscard3.pce", "syscard2.pce", "syscard1.pce", "gexpress.pce"],
            required: true,
            supports_boot_anim: false,
            expected_sizes: &[262_144, 262_656],
            min_bytes: 262_144,
        }],
    },
    PlatformBiosDef {
        platform_id: "ss",
        platform_name: "Sega Saturn",
        specs: &[BiosSpec {
            id: "saturn_bios",
            label: "Sega Saturn BIOS",
            filenames: &["saturn_bios.bin", "sega_101.bin", "mpr-17933.bin"],
            required: false,
            supports_boot_anim: true,
            expected_sizes: &[524_288],
            min_bytes: 524_288,
        }],
    },
    PlatformBiosDef {
        platform_id: "dc",
        platform_name: "Dreamcast",
        specs: &[
            BiosSpec {
                id: "dc_boot",
                label: "Dreamcast Boot BIOS",
                filenames: &["dc/dc_boot.bin", "dc_boot.bin"],
                required: false,
                supports_boot_anim: true,
                expected_sizes: &[2_097_152],
                min_bytes: 2_097_152,
            },
            BiosSpec {
                id: "dc_flash",
                label: "Dreamcast Flash ROM",
                filenames: &["dc/dc_flash.bin", "dc_flash.bin"],
                required: false,
                supports_boot_anim: false,
                expected_sizes: &[131_072],
                min_bytes: 131_072,
            },
        ],
    },
    PlatformBiosDef {
        platform_id: "naomi",
        platform_name: "Sega NAOMI",
        specs: &[BiosSpec {
            id: "naomi_bios",
            label: "NAOMI 街机基板 BIOS",
            filenames: &["dc/naomi.zip", "naomi.zip"],
            required: true,
            supports_boot_anim: false,
            expected_sizes: &[],
            min_bytes: 16_384,
        }],
    },
    PlatformBiosDef {
        platform_id: "fds",
        platform_name: "Famicom Disk System",
        specs: &[BiosSpec {
            id: "fds_bios",
            label: "FDS 磁碟机 BIOS",
            filenames: &["disksys.rom"],
            required: true,
            supports_boot_anim: true,
            expected_sizes: &[8_192],
            min_bytes: 8_192,
        }],
    },
    PlatformBiosDef {
        platform_id: "nds",
        platform_name: "Nintendo DS",
        specs: &[
            BiosSpec {
                id: "nds_bios7",
                label: "NDS ARM7 BIOS",
                filenames: &["bios7.bin"],
                required: false,
                supports_boot_anim: true,
                expected_sizes: &[16_384],
                min_bytes: 16_384,
            },
            BiosSpec {
                id: "nds_bios9",
                label: "NDS ARM9 BIOS",
                filenames: &["bios9.bin"],
                required: false,
                supports_boot_anim: false,
                expected_sizes: &[4_096],
                min_bytes: 4_096,
            },
            BiosSpec {
                id: "nds_firmware",
                label: "NDS Firmware",
                filenames: &["firmware.bin"],
                required: false,
                supports_boot_anim: false,
                expected_sizes: &[131_072, 262_144, 524_288],
                min_bytes: 131_072,
            },
        ],
    },
    PlatformBiosDef {
        platform_id: "3do",
        platform_name: "3DO",
        specs: &[BiosSpec {
            id: "3do_bios",
            label: "3DO 主机 BIOS",
            filenames: &["panafz1.bin", "panafz10.bin", "goldstar.bin"],
            required: true,
            supports_boot_anim: true,
            expected_sizes: &[1_048_576],
            min_bytes: 1_048_576,
        }],
    },
    PlatformBiosDef {
        platform_id: "pcfx",
        platform_name: "PC-FX",
        specs: &[BiosSpec {
            id: "pcfx_bios",
            label: "PC-FX 系统 BIOS",
            filenames: &["pcfx.rom"],
            required: true,
            supports_boot_anim: true,
            expected_sizes: &[1_048_576],
            min_bytes: 1_048_576,
        }],
    },
    PlatformBiosDef {
        platform_id: "lynx",
        platform_name: "Atari Lynx",
        specs: &[BiosSpec {
            id: "lynx_bios",
            label: "Atari Lynx Boot ROM",
            filenames: &["lynxboot.img"],
            required: true,
            supports_boot_anim: false,
            expected_sizes: &[512],
            min_bytes: 512,
        }],
    },
    PlatformBiosDef {
        platform_id: "neogeo",
        platform_name: "Neo Geo",
        specs: &[BiosSpec {
            id: "neogeo_bios",
            label: "Neo Geo BIOS (neogeo.zip)",
            filenames: &["neogeo.zip"],
            required: false,
            supports_boot_anim: false,
            expected_sizes: &[],
            min_bytes: 16_384,
        }],
    },
    PlatformBiosDef {
        platform_id: "neogeocd",
        platform_name: "Neo Geo CD",
        specs: &[BiosSpec {
            id: "neogeocd_bios",
            label: "Neo Geo CD BIOS (neocd/neocdz.zip)",
            filenames: &["neocd/neocdz.zip", "neocd/neocd.bin", "neocd/000-lo.lo", "neocd.zip"],
            required: true,
            supports_boot_anim: true,
            expected_sizes: &[],
            min_bytes: 16_384,
        }],
    },
    PlatformBiosDef {
        platform_id: "psp",
        platform_name: "PlayStation Portable (PSP)",
        specs: &[BiosSpec {
            id: "ppsspp_assets",
            label: "PPSSPP libretro 资源包 (PPSSPP/ppge_atlas.zim)",
            filenames: &["PPSSPP/ppge_atlas.zim"],
            required: false,
            supports_boot_anim: false,
            expected_sizes: &[],
            min_bytes: 16_384,
        }],
    },
    PlatformBiosDef {
        platform_id: "atari5200",
        platform_name: "Atari 5200",
        specs: &[BiosSpec {
            id: "atari5200_bios",
            label: "Atari 5200 BIOS",
            filenames: &["5200.rom"],
            required: true,
            supports_boot_anim: false,
            expected_sizes: &[2_048],
            min_bytes: 2_048,
        }],
    },
    PlatformBiosDef {
        platform_id: "atari7800",
        platform_name: "Atari 7800",
        specs: &[BiosSpec {
            id: "atari7800_bios",
            label: "Atari 7800 BIOS",
            filenames: &["7800 BIOS (U).rom", "7800 BIOS (E).rom"],
            required: false,
            supports_boot_anim: false,
            expected_sizes: &[4_096, 16_384],
            min_bytes: 4_096,
        }],
    },
    PlatformBiosDef {
        platform_id: "msx",
        platform_name: "MSX / MSX2",
        specs: &[BiosSpec {
            id: "msx_bios",
            label: "MSX / MSX2 系统 ROM",
            filenames: &["MSX.ROM", "MSX2.ROM", "MSX2EXT.ROM"],
            required: false,
            supports_boot_anim: false,
            expected_sizes: &[],
            min_bytes: 16_384,
        }],
    },
    PlatformBiosDef {
        platform_id: "pokemini",
        platform_name: "Pokémon Mini",
        specs: &[BiosSpec {
            id: "pokemini_bios",
            label: "Pokémon Mini BIOS",
            filenames: &["bios.min"],
            required: false,
            supports_boot_anim: false,
            expected_sizes: &[4_096],
            min_bytes: 4_096,
        }],
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BiosFileState {
    Ok,
    Missing,
    Empty,
    InvalidSize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BiosEntryStatus {
    pub id: String,
    pub label: String,
    pub required: bool,
    pub supports_boot_anim: bool,
    pub accepted_filenames: Vec<String>,
    pub state: BiosFileState,
    pub found_rel_path: Option<String>,
    pub actual_bytes: Option<u64>,
    pub expected_sizes: Vec<u64>,
    pub min_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformBiosReport {
    pub platform_id: String,
    pub platform_name: String,
    /// Aggregate health status: `"ok"`, `"missing"`, `"invalid"`, `"optional_missing"`, `"none"`.
    pub status: String,
    pub supports_boot_anim: bool,
    pub has_boot_anim_bios: bool,
    pub boot_anim_candidates: Vec<String>,
    pub entries: Vec<BiosEntryStatus>,
}

impl PlatformBiosReport {
    /// Returns `true` when launching a game on this platform should show a pre-launch BIOS alert:
    /// either a required BIOS is missing/invalid, or an optional BIOS file is present on disk
    /// but empty/corrupt (wrong byte size).
    pub fn needs_launch_alert(&self) -> bool {
        self.entries.iter().any(|e| match e.state {
            BiosFileState::Ok => false,
            BiosFileState::Missing => e.required,
            BiosFileState::Empty | BiosFileState::InvalidSize => true,
        })
    }

    /// Return human-readable problem summary lines for handheld modal or Web UI.
    pub fn problem_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for e in &self.entries {
            match e.state {
                BiosFileState::Ok => {}
                BiosFileState::Missing if e.required => {
                    let names = e.accepted_filenames.join(" / ");
                    lines.push(format!("缺失必需 BIOS：{} ({names})", e.label));
                }
                BiosFileState::Missing => {}
                BiosFileState::Empty => {
                    let found = e.found_rel_path.as_deref().unwrap_or("");
                    lines.push(format!("异常 BIOS（空文件 0 B）：{found}"));
                }
                BiosFileState::InvalidSize => {
                    let found = e.found_rel_path.as_deref().unwrap_or("");
                    let actual = e.actual_bytes.unwrap_or(0);
                    let expected = if !e.expected_sizes.is_empty() {
                        e.expected_sizes
                            .iter()
                            .map(|b| format!("{b} B"))
                            .collect::<Vec<_>>()
                            .join(" / ")
                    } else {
                        format!("≥{} B", e.min_bytes)
                    };
                    lines.push(format!(
                        "异常 BIOS（大小不符）：{found}（实际 {actual} B，期望 {expected}）"
                    ));
                }
            }
        }
        lines
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BiosFileInfo {
    pub rel_path: String,
    pub size_bytes: u64,
    pub platform_ids: Vec<String>,
    pub state: BiosFileState,
}

/// Normalize platform ID aliases into canonical BIOS catalog keys.
pub fn normalize_bios_platform_id(platform_id: &str) -> String {
    match platform_id.trim().to_ascii_lowercase().as_str() {
        "psx" | "ps1" => "ps1".to_string(),
        "saturn" | "ss" => "ss".to_string(),
        "dreamcast" | "dc" => "dc".to_string(),
        "mcd" | "megacd" | "segacd" => "segacd".to_string(),
        "pce-cd" | "pcecd" => "pcecd".to_string(),
        other => other.to_string(),
    }
}

/// Resolve a directory path case-insensitively against an existing sibling in its parent
/// directory (e.g. `/mnt/sdcard/Bios` -> `/mnt/sdcard/BIOS` on Linux vfat mounts where
/// `shortname=mixed,utf8` makes `stat("Bios")` return ENOENT while `mkdir("Bios")` returns EEXIST).
pub fn resolve_existing_dir_ci(path: &Path) -> PathBuf {
    if path.is_dir() {
        return path.to_path_buf();
    }
    if let (Some(parent), Some(target_name)) = (
        path.parent(),
        path.file_name().and_then(|n| n.to_str()),
    ) {
        if let Ok(entries) = fs::read_dir(parent) {
            for entry in entries.flatten() {
                let candidate = entry.path();
                if candidate.is_dir()
                    && candidate
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case(target_name))
                {
                    return candidate;
                }
            }
        }
    }
    path.to_path_buf()
}

/// Resolve the BIOS directory from `games_dir` (`<sd_root>/Games` or `<sd_root>/Roms`),
/// honoring `$FLUXUI_BIOS_DIR` first (resolved case-insensitively against existing parent
/// entries), then existing `<sd_root>/BIOS` / `<sd_root>/Bios` (or any case variant),
/// defaulting to `<sd_root>/Bios` (or `/mnt/sdcard/Bios`).
pub fn resolve_bios_dir_from_games(games_dir: &Path) -> PathBuf {
    if let Some(env_dir) = std::env::var_os("FLUXUI_BIOS_DIR") {
        if !env_dir.is_empty() {
            return resolve_existing_dir_ci(&PathBuf::from(env_dir));
        }
    }
    if let Some(sd_root) = games_dir.parent() {
        let upper = sd_root.join("BIOS");
        if upper.is_dir() {
            return upper;
        }
        let lower = sd_root.join("Bios");
        if lower.is_dir() {
            return lower;
        }
        return resolve_existing_dir_ci(&lower);
    }
    resolve_existing_dir_ci(Path::new("/mnt/sdcard/Bios"))
}

/// Validate a relative BIOS path (e.g. `scph5501.bin` or `dc/dc_boot.bin`),
/// rejecting absolute paths, `..` traversal, backslashes, or empty segments.
pub fn is_safe_bios_rel_path(rel: &str) -> bool {
    let trimmed = rel.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.contains('\\') {
        return false;
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.len() > 3 {
        return false;
    }
    parts
        .iter()
        .all(|p| !p.is_empty() && *p != "." && *p != ".." && !p.contains('\0'))
}

fn find_file_case_insensitive(bios_dir: &Path, rel: &str) -> Option<(String, PathBuf)> {
    let direct = bios_dir.join(rel);
    if direct.is_file() {
        return Some((rel.to_string(), direct));
    }
    let rel_path = Path::new(rel);
    let file_name = rel_path.file_name()?.to_str()?;
    let parent_rel = rel_path.parent().and_then(|p| p.to_str()).unwrap_or("");
    let search_dir = if parent_rel.is_empty() {
        bios_dir.to_path_buf()
    } else {
        // Also resolve subdir case-insensitively (e.g. `DC` vs `dc`).
        let direct_sub = bios_dir.join(parent_rel);
        if direct_sub.is_dir() {
            direct_sub
        } else if let Ok(entries) = fs::read_dir(bios_dir) {
            entries
                .flatten()
                .map(|e| e.path())
                .find(|p| {
                    p.is_dir()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.eq_ignore_ascii_case(parent_rel))
                })?
        } else {
            return None;
        }
    };
    let entries = fs::read_dir(&search_dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
            if name.eq_ignore_ascii_case(file_name) {
                let actual_rel = if parent_rel.is_empty() {
                    name.to_string()
                } else {
                    let actual_sub = search_dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(parent_rel);
                    format!("{actual_sub}/{name}")
                };
                return Some((actual_rel, p));
            }
        }
    }
    None
}

fn validate_file_size(size: u64, spec: &BiosSpec) -> BiosFileState {
    if size == 0 {
        return BiosFileState::Empty;
    }
    if !spec.expected_sizes.is_empty() {
        if spec.expected_sizes.contains(&size) {
            BiosFileState::Ok
        } else {
            BiosFileState::InvalidSize
        }
    } else if size >= spec.min_bytes {
        BiosFileState::Ok
    } else {
        BiosFileState::InvalidSize
    }
}

/// Inspect BIOS health and boot-animation candidates for a single platform.
pub fn inspect_platform_bios(bios_dir: &Path, platform_id: &str) -> PlatformBiosReport {
    let norm = normalize_bios_platform_id(platform_id);
    let Some(def) = PLATFORM_BIOS_CATALOG
        .iter()
        .find(|d| d.platform_id == norm)
    else {
        return PlatformBiosReport {
            platform_id: norm,
            platform_name: platform_id.to_string(),
            status: "none".to_string(),
            supports_boot_anim: false,
            has_boot_anim_bios: false,
            boot_anim_candidates: Vec::new(),
            entries: Vec::new(),
        };
    };

    let mut entries = Vec::with_capacity(def.specs.len());
    let mut any_invalid = false;
    let mut any_required_missing = false;
    let mut any_optional_missing = false;
    let mut supports_boot_anim = false;
    let mut has_boot_anim_bios = false;

    for spec in def.specs {
        if spec.supports_boot_anim {
            supports_boot_anim = true;
        }
        let mut matched: Option<(String, u64, BiosFileState)> = None;
        for &cand in spec.filenames {
            if let Some((rel, path)) = find_file_case_insensitive(bios_dir, cand) {
                let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                let state = validate_file_size(size, spec);
                if state == BiosFileState::Ok {
                    matched = Some((rel, size, state));
                    break;
                }
                if matched.is_none() {
                    matched = Some((rel, size, state));
                }
            }
        }
        let (state, found_rel_path, actual_bytes) = match matched {
            Some((rel, size, st)) => (st, Some(rel), Some(size)),
            None => (BiosFileState::Missing, None, None),
        };
        match state {
            BiosFileState::Ok => {
                if spec.supports_boot_anim {
                    has_boot_anim_bios = true;
                }
            }
            BiosFileState::Missing => {
                if spec.required {
                    any_required_missing = true;
                } else {
                    any_optional_missing = true;
                }
            }
            BiosFileState::Empty | BiosFileState::InvalidSize => {
                any_invalid = true;
            }
        }
        entries.push(BiosEntryStatus {
            id: spec.id.to_string(),
            label: spec.label.to_string(),
            required: spec.required,
            supports_boot_anim: spec.supports_boot_anim,
            accepted_filenames: spec.filenames.iter().map(|s| (*s).to_string()).collect(),
            state,
            found_rel_path,
            actual_bytes,
            expected_sizes: spec.expected_sizes.to_vec(),
            min_bytes: spec.min_bytes,
        });
    }

    let boot_anim_candidates = if supports_boot_anim {
        discover_boot_anim_bios_files(bios_dir, &norm)
    } else {
        Vec::new()
    };
    if !boot_anim_candidates.is_empty() {
        has_boot_anim_bios = true;
    }

    let status = if any_invalid {
        "invalid"
    } else if any_required_missing {
        "missing"
    } else if any_optional_missing {
        "optional_missing"
    } else {
        "ok"
    }
    .to_string();

    PlatformBiosReport {
        platform_id: def.platform_id.to_string(),
        platform_name: def.platform_name.to_string(),
        status,
        supports_boot_anim,
        has_boot_anim_bios,
        boot_anim_candidates,
        entries,
    }
}

/// Inspect BIOS health across every platform in `PLATFORM_BIOS_CATALOG`.
pub fn inspect_all_bios(bios_dir: &Path) -> Vec<PlatformBiosReport> {
    PLATFORM_BIOS_CATALOG
        .iter()
        .map(|d| inspect_platform_bios(bios_dir, d.platform_id))
        .collect()
}

/// Discover installed BIOS files on the TF card suitable for boot animation on `platform_id`.
/// Includes both canonical spec filenames and matching alternate/custom BIOS dumps
/// (e.g. `scph5500.bin`, `gba_bios_sp.bin`, `dc/dc_boot_jp.bin`).
pub fn discover_boot_anim_bios_files(bios_dir: &Path, platform_id: &str) -> Vec<String> {
    let norm = normalize_bios_platform_id(platform_id);
    let Some(def) = PLATFORM_BIOS_CATALOG
        .iter()
        .find(|d| d.platform_id == norm)
    else {
        return Vec::new();
    };
    let boot_specs: Vec<&BiosSpec> = def
        .specs
        .iter()
        .filter(|s| s.supports_boot_anim)
        .collect();
    if boot_specs.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    // 1. Canonical filenames first, preserving spec priority order.
    for spec in &boot_specs {
        for &cand in spec.filenames {
            if let Some((rel, path)) = find_file_case_insensitive(bios_dir, cand) {
                let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                if validate_file_size(size, spec) == BiosFileState::Ok
                    && !out.iter().any(|existing: &String| existing.eq_ignore_ascii_case(&rel))
                {
                    out.push(rel);
                }
            }
        }
    }

    // 2. Scan BIOS dir (and `dc/` subdir for Dreamcast) for custom/variant BIOS files
    //    matching expected size & platform naming prefix.
    let all_files = list_bios_dir_files(bios_dir);
    for (rel, size) in all_files {
        if out.iter().any(|existing| existing.eq_ignore_ascii_case(&rel)) {
            continue;
        }
        let lower = rel.to_ascii_lowercase();
        let name_matches = match norm.as_str() {
            "ps1" => lower.contains("scph") || lower.contains("psx") || lower.contains("ps1"),
            "gba" => lower.contains("gba") && lower.ends_with(".bin"),
            "gb" => (lower.contains("gb_bios") || lower.contains("dmg")) && lower.ends_with(".bin"),
            "gbc" => (lower.contains("gbc") || lower.contains("cgb")) && lower.ends_with(".bin"),
            "segacd" => lower.contains("bios_cd") || lower.contains("segacd"),
            "ss" => {
                lower.contains("saturn") || lower.contains("sega_101") || lower.contains("mpr-17933")
            }
            "dc" => lower.contains("dc_boot") && lower.ends_with(".bin"),
            "fds" => lower.contains("disksys"),
            "nds" => lower.contains("bios7"),
            "3do" => lower.contains("panafz") || lower.contains("goldstar") || lower.contains("3do"),
            "pcfx" => lower.contains("pcfx"),
            _ => false,
        };
        if !name_matches {
            continue;
        }
        if boot_specs
            .iter()
            .any(|spec| validate_file_size(size, spec) == BiosFileState::Ok)
        {
            out.push(rel);
        }
    }

    out
}

fn list_bios_dir_files(bios_dir: &Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(bios_dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if p.is_file() {
            let size = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            out.push((name.to_string(), size));
        } else if p.is_dir() {
            if let Ok(sub_entries) = fs::read_dir(&p) {
                for sub in sub_entries.flatten() {
                    let sp = sub.path();
                    if !sp.is_file() {
                        continue;
                    }
                    let Some(sname) = sp.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if sname.starts_with('.') {
                        continue;
                    }
                    let size = fs::metadata(&sp).map(|m| m.len()).unwrap_or(0);
                    out.push((format!("{name}/{sname}"), size));
                }
            }
        }
    }
    out.sort_by(|a, b| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()));
    out
}

/// List all files present inside `bios_dir` (top-level + 1 subdirectory level such as `dc/`)
/// annotated with matched platform IDs and size validation state.
pub fn list_installed_bios_files(bios_dir: &Path) -> Vec<BiosFileInfo> {
    list_bios_dir_files(bios_dir)
        .into_iter()
        .map(|(rel_path, size_bytes)| {
            let mut platform_ids = Vec::new();
            let mut state = if size_bytes == 0 {
                BiosFileState::Empty
            } else {
                BiosFileState::Ok
            };
            for def in PLATFORM_BIOS_CATALOG {
                for spec in def.specs {
                    if spec
                        .filenames
                        .iter()
                        .any(|&cand| cand.eq_ignore_ascii_case(&rel_path))
                    {
                        if !platform_ids.iter().any(|id| id == def.platform_id) {
                            platform_ids.push(def.platform_id.to_string());
                        }
                        state = validate_file_size(size_bytes, spec);
                    }
                }
            }
            BiosFileInfo {
                rel_path,
                size_bytes,
                platform_ids,
                state,
            }
        })
        .collect()
}

/// Return libretro core option `(key, value)` pairs to enable or skip BIOS boot animations
/// for `platform_id` and `core_name`.
pub fn bios_core_options_for_platform(
    platform_id: &str,
    core_name: &str,
    boot_anim_enabled: bool,
) -> Vec<(String, String)> {
    let pid = normalize_bios_platform_id(platform_id);
    let core = core_name.trim().to_ascii_lowercase();
    let mut opts: Vec<(String, String)> = Vec::new();
    let mut push = |k: &str, v: &str| {
        opts.push((k.to_string(), v.to_string()));
    };

    match pid.as_str() {
        "gba" => {
            if core.contains("mgba") || core.is_empty() {
                push("mgba_use_bios", "ON");
                push("mgba_skip_bios", if boot_anim_enabled { "OFF" } else { "ON" });
            }
            if core.contains("vba") {
                push(
                    "vbanext_bios",
                    if boot_anim_enabled { "enabled" } else { "disabled" },
                );
            }
            if core.contains("beetle_gba") || core.contains("mednafen_gba") {
                push(
                    "gba_hle",
                    if boot_anim_enabled { "disabled" } else { "enabled" },
                );
            }
        }
        "gb" | "gbc" => {
            if core.contains("gambatte") || core.is_empty() {
                push(
                    "gambatte_gb_bootloader",
                    if boot_anim_enabled { "enabled" } else { "disabled" },
                );
            }
            if core.contains("sameboy") {
                push(
                    "sameboy_boot_rom",
                    if boot_anim_enabled { "enabled" } else { "disabled" },
                );
            }
        }
        "ps1" => {
            if core.contains("pcsx") || core.is_empty() {
                push(
                    "pcsx_rearmed_show_bios_bootlogo",
                    if boot_anim_enabled { "enabled" } else { "disabled" },
                );
            }
            if core.contains("duckstation") {
                push(
                    "duckstation_BIOS.PatchFastBoot",
                    if boot_anim_enabled { "false" } else { "true" },
                );
            }
            if core.contains("swanstation") {
                push(
                    "swanstation_BIOS_PatchFastBoot",
                    if boot_anim_enabled { "false" } else { "true" },
                );
            }
            if core.contains("beetle_psx") || core.contains("mednafen_psx") {
                push(
                    "beetle_psx_skip_bios",
                    if boot_anim_enabled { "disabled" } else { "enabled" },
                );
            }
        }
        "dc" => {
            if boot_anim_enabled && (core.contains("flycast") || core.is_empty()) {
                push("flycast_hle_bios", "disabled");
                push("flycast_boot_to_bios", "disabled");
            }
        }
        "ss" => {
            if boot_anim_enabled && (core.contains("yabasanshiro") || core.is_empty()) {
                push("yabasanshiro_force_hle_bios", "disabled");
            }
        }
        "nds" => {
            if core.contains("melonds") || core.is_empty() {
                push(
                    "melonds_boot_directly",
                    if boot_anim_enabled { "disabled" } else { "enabled" },
                );
            }
        }
        "segacd" => {
            if core.contains("genesis_plus_gx") || core.is_empty() {
                push("genesis_plus_gx_bios", "enabled");
            }
        }
        _ => {}
    }

    opts
}

/// Prepare an effective `system_dir` for libretro when the user explicitly selected a specific
/// boot BIOS file on the TF card for `platform_id`.
///
/// - If `selected_bios` is `None`, empty, `"auto"`, or missing on disk, returns `bios_dir` unchanged.
/// - Otherwise creates a lightweight symlink overlay in `/tmp/fluxui_bios_override/<platform_id>/`
///   mapping the platform's canonical boot BIOS filename(s) to the selected file while preserving
///   all other files from `bios_dir` (never mutating the TF card).
pub fn prepare_effective_system_dir(
    bios_dir: &Path,
    platform_id: &str,
    selected_bios: Option<&str>,
) -> PathBuf {
    let Some(sel) = selected_bios
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
    else {
        return bios_dir.to_path_buf();
    };
    if !is_safe_bios_rel_path(sel) {
        return bios_dir.to_path_buf();
    }
    let selected_path = bios_dir.join(sel);
    if !selected_path.is_file() {
        return bios_dir.to_path_buf();
    }

    let norm = normalize_bios_platform_id(platform_id);
    let Some(def) = PLATFORM_BIOS_CATALOG
        .iter()
        .find(|d| d.platform_id == norm)
    else {
        return bios_dir.to_path_buf();
    };
    let Some(boot_spec) = def.specs.iter().find(|s| s.supports_boot_anim) else {
        return bios_dir.to_path_buf();
    };

    // If the user picked the exact primary canonical filename, no overlay is needed.
    if boot_spec
        .filenames
        .first()
        .is_some_and(|&primary| primary.eq_ignore_ascii_case(sel))
    {
        return bios_dir.to_path_buf();
    }

    #[cfg(unix)]
    {
        let overlay = std::env::temp_dir()
            .join("fluxui_bios_override")
            .join(&norm);
        let _ = fs::remove_dir_all(&overlay);
        if fs::create_dir_all(&overlay).is_err() {
            return bios_dir.to_path_buf();
        }
        // Symlink all existing top-level entries from `bios_dir` (except subdirs we override).
        if let Ok(entries) = fs::read_dir(bios_dir) {
            for entry in entries.flatten() {
                let src = entry.path();
                let Some(name) = src.file_name() else {
                    continue;
                };
                if norm == "dc"
                    && name
                        .to_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case("dc"))
                    && src.is_dir()
                {
                    let sub_dst = overlay.join("dc");
                    if fs::create_dir_all(&sub_dst).is_ok() {
                        if let Ok(sub_entries) = fs::read_dir(&src) {
                            for sub in sub_entries.flatten() {
                                let sp = sub.path();
                                if let Some(sn) = sp.file_name() {
                                    let _ = std::os::unix::fs::symlink(&sp, sub_dst.join(sn));
                                }
                            }
                        }
                    }
                    continue;
                }
                let _ = std::os::unix::fs::symlink(&src, overlay.join(name));
            }
        }
        // Point every canonical boot BIOS filename to `selected_path`.
        for &target_rel in boot_spec.filenames {
            let dst = overlay.join(target_rel);
            if let Some(parent) = dst.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::remove_file(&dst);
            let _ = std::os::unix::fs::symlink(&selected_path, &dst);
        }
        overlay
    }

    #[cfg(not(unix))]
    {
        bios_dir.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_bios_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("flux_bios_{tag}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn inspects_missing_required_vs_optional_and_invalid_bios() {
        let dir = make_temp_bios_dir("inspect");

        // Sega CD requires bios_CD_U/E/J.bin -> missing triggers launch alert.
        let scd = inspect_platform_bios(&dir, "segacd");
        assert_eq!(scd.status, "missing");
        assert!(scd.needs_launch_alert());
        assert!(!scd.problem_lines().is_empty());

        // GBA BIOS is optional -> missing does NOT trigger launch alert.
        let gba = inspect_platform_bios(&dir, "gba");
        assert_eq!(gba.status, "optional_missing");
        assert!(!gba.needs_launch_alert());
        assert!(gba.supports_boot_anim);
        assert!(!gba.has_boot_anim_bios);

        // Corrupt 0-byte gba_bios.bin -> triggers launch alert!
        fs::write(dir.join("gba_bios.bin"), b"").unwrap();
        let gba_empty = inspect_platform_bios(&dir, "gba");
        assert_eq!(gba_empty.status, "invalid");
        assert!(gba_empty.needs_launch_alert());
        assert_eq!(gba_empty.entries[0].state, BiosFileState::Empty);

        // Wrong-size gba_bios.bin -> triggers launch alert!
        fs::write(dir.join("gba_bios.bin"), vec![0u8; 1024]).unwrap();
        let gba_bad = inspect_platform_bios(&dir, "gba");
        assert_eq!(gba_bad.status, "invalid");
        assert!(gba_bad.needs_launch_alert());
        assert_eq!(gba_bad.entries[0].state, BiosFileState::InvalidSize);

        // Exact 16 KiB gba_bios.bin -> OK & boot anim candidate discovered.
        fs::write(dir.join("gba_bios.bin"), vec![0u8; 16_384]).unwrap();
        let gba_ok = inspect_platform_bios(&dir, "gba");
        assert_eq!(gba_ok.status, "ok");
        assert!(!gba_ok.needs_launch_alert());
        assert!(gba_ok.has_boot_anim_bios);
        assert_eq!(gba_ok.boot_anim_candidates, vec!["gba_bios.bin".to_string()]);

        // Case-insensitive match + valid 128 KiB Sega CD BIOS.
        fs::write(dir.join("BIOS_CD_U.BIN"), vec![1u8; 131_072]).unwrap();
        let scd_ok = inspect_platform_bios(&dir, "segacd");
        assert_eq!(scd_ok.status, "ok");
        assert!(!scd_ok.needs_launch_alert());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovers_multiple_ps1_bios_and_generates_boot_anim_core_options() {
        let dir = make_temp_bios_dir("ps1_opts");
        fs::write(dir.join("scph5501.bin"), vec![0u8; 524_288]).unwrap();
        fs::write(dir.join("scph5500.bin"), vec![0u8; 524_288]).unwrap();

        let report = inspect_platform_bios(&dir, "ps1");
        assert_eq!(report.status, "ok");
        assert_eq!(
            report.boot_anim_candidates,
            vec!["scph5501.bin".to_string(), "scph5500.bin".to_string()]
        );

        let opts_on = bios_core_options_for_platform("gba", "mgba_libretro.so", true);
        assert!(opts_on.contains(&("mgba_use_bios".into(), "ON".into())));
        assert!(opts_on.contains(&("mgba_skip_bios".into(), "OFF".into())));

        let opts_off = bios_core_options_for_platform("gba", "mgba_libretro.so", false);
        assert!(opts_off.contains(&("mgba_skip_bios".into(), "ON".into())));

        let ps1_on = bios_core_options_for_platform("ps1", "pcsx_rearmed_libretro.so", true);
        assert!(ps1_on.contains(&("pcsx_rearmed_show_bios_bootlogo".into(), "enabled".into())));

        let gb_on = bios_core_options_for_platform("gb", "gambatte_libretro.so", true);
        assert!(gb_on.contains(&("gambatte_gb_bootloader".into(), "enabled".into())));

        let dc_on = bios_core_options_for_platform("dc", "flycast_libretro.so", true);
        assert!(dc_on.contains(&("flycast_hle_bios".into(), "disabled".into())));

        // Safety checks on relative paths
        assert!(is_safe_bios_rel_path("scph5501.bin"));
        assert!(is_safe_bios_rel_path("dc/dc_boot.bin"));
        assert!(!is_safe_bios_rel_path("../etc/passwd"));
        assert!(!is_safe_bios_rel_path("/abs/path.bin"));
        assert!(!is_safe_bios_rel_path("dc\\dc_boot.bin"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn prepare_effective_system_dir_symlinks_selected_boot_bios_without_mutating_source() {
        let dir = make_temp_bios_dir("override");
        fs::write(dir.join("scph5501.bin"), vec![1u8; 524_288]).unwrap();
        fs::write(dir.join("scph5500.bin"), vec![2u8; 524_288]).unwrap();

        // Auto or primary returns original dir unchanged.
        assert_eq!(prepare_effective_system_dir(&dir, "ps1", None), dir);
        assert_eq!(prepare_effective_system_dir(&dir, "ps1", Some("auto")), dir);
        assert_eq!(
            prepare_effective_system_dir(&dir, "ps1", Some("scph5501.bin")),
            dir
        );

        // Selecting alternate BIOS creates symlink overlay pointing canonical name to scph5500.bin.
        let eff = prepare_effective_system_dir(&dir, "ps1", Some("scph5500.bin"));
        assert_ne!(eff, dir);
        let mapped = fs::read(eff.join("scph5501.bin")).unwrap();
        assert_eq!(mapped[0], 2u8);
        // Source dir untouched.
        assert_eq!(fs::read(dir.join("scph5501.bin")).unwrap()[0], 1u8);

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&eff);
    }

    #[test]
    fn resolve_existing_dir_ci_matches_case_variant_sibling() {
        let root = make_temp_bios_dir("ci_resolve");
        let upper = root.join("BIOS");
        fs::create_dir_all(&upper).unwrap();

        // Requesting `<root>/Bios` when `<root>/BIOS` exists returns `<root>/BIOS`.
        assert_eq!(resolve_existing_dir_ci(&root.join("Bios")), upper);
        // Requesting `<root>/bios` also resolves to `<root>/BIOS`.
        assert_eq!(resolve_existing_dir_ci(&root.join("bios")), upper);
        // Non-existent sibling without any case match returns requested path unchanged.
        let missing = root.join("OtherDir");
        assert_eq!(resolve_existing_dir_ci(&missing), missing);

        let _ = fs::remove_dir_all(&root);
    }
}
