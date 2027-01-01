//! Automatic discovery of TF-card installed `.fxp` / libretro `.so` cores
//! and eMMC bridge availability helpers.

use crate::{CoreModEntry, CoreRunnerPreference, DiscoveredCoreMod};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Synthetic `mod_id` assigned to `.fxp` / TF-card libretro cores discovered from
/// `/mnt/sdcard/Cores` (or `$FLUXUI_CORES_DIR`).
pub const TF_EXTENSION_CORE_MOD_ID: &str = "tf-fxp-core";

/// Built-in standalone Saturn (`yabasanshiro`) fallback ID via eMMC bridge.
pub const BUILTIN_SS_STANDALONE_CORE_ID: &str = "builtin-ss-standalone";

const EMMC_BRIDGE_CANDIDATES: &[&str] = &[
    "/usr/sbin/fluxos-emmc-bridge",
    "/usr/sbin/baseos-emmc-bridge",
];

/// Return `true` when either the FluxOS or legacy BaseOS eMMC bridge binary is present.
pub fn has_emmc_bridge() -> bool {
    EMMC_BRIDGE_CANDIDATES
        .iter()
        .any(|p| Path::new(p).exists())
}

/// Resolve the TF-card user cores directory (`$FLUXUI_CORES_DIR` or `/mnt/sdcard/Cores`).
pub fn default_tf_cores_dir() -> PathBuf {
    std::env::var_os("FLUXUI_CORES_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Cores"))
}

struct TfExtensionCoreSpec {
    id: &'static str,
    name: &'static str,
    platforms: &'static [&'static str],
    so_file: &'static str,
    runner: CoreRunnerPreference,
}

/// Known Pocket AIS aarch64 `.fxp` / TF-card cores automatically registered when their `.so`
/// exists under `/mnt/sdcard/Cores`. Priority is `0` so installing a differently-named core
/// makes it immediately selectable in Web UI and handheld START menus without silently
/// hijacking a platform's default core.
const TF_EXTENSION_CORES: &[TfExtensionCoreSpec] = &[
    TfExtensionCoreSpec {
        id: "tf-gba-arq",
        name: "arQ GBA (TF 扩展) · 高精度直启",
        platforms: &["gba"],
        so_file: "arq_gba_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    TfExtensionCoreSpec {
        id: "tf-gba-gpsp",
        name: "gpSP (TF 扩展) · 极速省电",
        platforms: &["gba"],
        so_file: "gpsp_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    TfExtensionCoreSpec {
        id: "tf-gba-mgba",
        name: "mGBA (TF 扩展) · 全能推荐",
        platforms: &["gba"],
        so_file: "mgba_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    TfExtensionCoreSpec {
        id: "tf-nds-melondsds",
        name: "melonDS DS (TF 扩展) · 高精度直启",
        platforms: &["nds"],
        so_file: "melondsds_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    TfExtensionCoreSpec {
        id: "tf-psp-ppsspp",
        name: "PPSSPP (TF 扩展) · 直启渲染",
        platforms: &["psp"],
        so_file: "ppsspp_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    TfExtensionCoreSpec {
        id: "tf-ss-yabasanshiro",
        name: "YabaSanshiro (TF 扩展) · 土星直启",
        platforms: &["ss"],
        so_file: "yabasanshiro_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    TfExtensionCoreSpec {
        id: "tf-n64-mupen64plus-next",
        name: "Mupen64Plus-Next (TF 扩展) · N64",
        platforms: &["n64"],
        so_file: "mupen64plus_next_libretro.so",
        runner: CoreRunnerPreference::Retroarch,
    },
    TfExtensionCoreSpec {
        id: "tf-n64-parallel",
        name: "ParaLLEl N64 (TF 扩展) · N64 备选",
        platforms: &["n64"],
        so_file: "parallel_n64_libretro.so",
        runner: CoreRunnerPreference::Retroarch,
    },
    TfExtensionCoreSpec {
        id: "tf-arcade-fbneo",
        name: "FBNeo (TF 扩展) · 街机推荐",
        platforms: &["fbneo", "cps1", "cps2", "cps3", "neogeo", "arcade", "pgm"],
        so_file: "fbneo_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    TfExtensionCoreSpec {
        id: "tf-ps1-pcsx-rearmed",
        name: "PCSX ReARMed (TF 扩展) · PS1",
        platforms: &["ps1"],
        so_file: "pcsx_rearmed_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    TfExtensionCoreSpec {
        id: "tf-dc-flycast",
        name: "Flycast (TF 扩展) · DC / 街机",
        platforms: &["dc", "naomi", "atomiswave"],
        so_file: "flycast_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    TfExtensionCoreSpec {
        id: "tf-dos-dosbox-pure",
        name: "DOSBox Pure (TF 扩展) · DOS 整合",
        platforms: &["dos"],
        so_file: "dosbox_pure_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    TfExtensionCoreSpec {
        id: "tf-pico8-fake08",
        name: "FAKE-08 (TF 扩展) · PICO-8 直启",
        platforms: &["pico8"],
        so_file: "fake08_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    TfExtensionCoreSpec {
        id: "tf-scummvm",
        name: "ScummVM (TF 扩展) · 经典冒险",
        platforms: &["scummvm"],
        so_file: "scummvm_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
    TfExtensionCoreSpec {
        id: "tf-easyrpg",
        name: "EasyRPG (TF 扩展) · RPG Maker",
        platforms: &["easyrpg"],
        so_file: "easyrpg_libretro.so",
        runner: CoreRunnerPreference::Direct,
    },
];

/// Discover installed TF-card `.fxp` / libretro `.so` cores in `cores_dir`.
pub fn discover_tf_extension_cores_in(cores_dir: &Path) -> Vec<DiscoveredCoreMod> {
    if !cores_dir.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for spec in TF_EXTENSION_CORES {
        let so_path = cores_dir.join(spec.so_file);
        if !so_path.is_file() {
            continue;
        }
        out.push(DiscoveredCoreMod {
            mod_id: TF_EXTENSION_CORE_MOD_ID.to_string(),
            mod_root: cores_dir.to_path_buf(),
            entry: CoreModEntry {
                id: spec.id.to_string(),
                name: spec.name.to_string(),
                platforms: spec.platforms.iter().map(|s| (*s).to_string()).collect(),
                core_so: spec.so_file.to_string(),
                runner: spec.runner,
                priority: 0,
                args: Vec::new(),
                env: BTreeMap::new(),
                wayland: false,
            },
            so_path,
        });
    }
    out
}

/// Discover installed TF-card `.fxp` / libretro `.so` cores from `default_tf_cores_dir()`.
pub fn discover_tf_extension_cores() -> Vec<DiscoveredCoreMod> {
    discover_tf_extension_cores_in(&default_tf_cores_dir())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn discovers_installed_tf_fxp_cores_with_zero_priority() {
        let dir = std::env::temp_dir().join(format!(
            "fluxui_tf_cores_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for f in [
            "arq_gba_libretro.so",
            "gpsp_libretro.so",
            "melondsds_libretro.so",
            "yabasanshiro_libretro.so",
            "ppsspp_libretro.so",
            "mupen64plus_next_libretro.so",
            "unknown_random_libretro.so",
        ] {
            fs::write(dir.join(f), b"elf64").unwrap();
        }

        let found = discover_tf_extension_cores_in(&dir);
        assert_eq!(found.len(), 6);
        assert!(found.iter().all(|m| m.mod_id == TF_EXTENSION_CORE_MOD_ID));
        assert!(found.iter().all(|m| m.entry.priority == 0));

        let arq = found.iter().find(|m| m.entry.id == "tf-gba-arq").unwrap();
        assert_eq!(arq.entry.platforms, vec!["gba"]);
        assert_eq!(arq.entry.runner, CoreRunnerPreference::Direct);
        assert_eq!(arq.so_path, dir.join("arq_gba_libretro.so"));

        let nds = found.iter().find(|m| m.entry.id == "tf-nds-melondsds").unwrap();
        assert_eq!(nds.entry.platforms, vec!["nds"]);

        let n64 = found
            .iter()
            .find(|m| m.entry.id == "tf-n64-mupen64plus-next")
            .unwrap();
        assert_eq!(n64.entry.runner, CoreRunnerPreference::Retroarch);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn returns_empty_when_tf_cores_dir_missing() {
        let missing = std::env::temp_dir().join("fluxui_nonexistent_tf_cores_dir_99999");
        let _ = fs::remove_dir_all(&missing);
        assert!(discover_tf_extension_cores_in(&missing).is_empty());
    }
}
