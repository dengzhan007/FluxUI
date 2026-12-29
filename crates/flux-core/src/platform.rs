use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformCategory {
    Handheld,
    CartConsole,
    DiscConsole,
    #[serde(alias = "arcade_ports")]
    Arcade,
    Ports,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaType {
    Cart,
    Disc,
    Arcade,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunnerKind {
    Retroarch,
    EmmcBridge,
    Direct,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlatformSaveRule {
    /// 相对 `/mnt/sdcard/Saves` 的子目录（默认 `<platform.id>`）
    pub save_subdir: Option<String>,
    /// 参与同步的后缀白名单（默认 srm/sav/mcr/mcd/eep/sra/fla/rtc/dsv/nv/hi）
    pub extensions: Vec<String>,
    /// 是否递归同步子目录（如 PPSSPP `PSP/SAVEDATA`、独立模拟器内存卡目录）
    pub recursive: bool,
    /// 远端命名空间（默认与 `platform.id` 一致，便于与 LinkSave 目录对齐）
    pub remote_namespace: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformDef {
    pub id: String,
    pub name: String,
    pub category: PlatformCategory,
    pub media_type: MediaType,
    pub theme_color: String,
    #[serde(default = "default_led_color")]
    pub led_color: String,
    pub rom_dir: String,
    pub extensions: Vec<String>,
    pub runner: RunnerKind,
    pub core: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub wayland: bool,
    #[serde(default)]
    pub save_rule: Option<PlatformSaveRule>,
    /// Optional Mod/custom-platform recommended performance profile
    /// (`"power_save"` / `"balanced"` / `"performance"` / `"max"`).
    /// Takes precedence over built-in `default_platform_perf` when global perf is `Balanced`,
    /// while remaining overridable by user `user.toml` `platform_perf[id]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perf_profile: Option<String>,
}

fn default_led_color() -> String {
    "cyan".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlatformCatalog {
    pub platforms: Vec<PlatformDef>,
}

impl PlatformCatalog {
    pub fn from_toml_str(src: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(src)
    }

    pub fn load_file(path: &Path) -> Result<Self, String> {
        let content = fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        Self::from_toml_str(&content)
            .map_err(|e| format!("failed to parse {}: {e}", path.display()))
    }

    pub fn by_id(&self, id: &str) -> Option<&PlatformDef> {
        self.platforms.iter().find(|p| p.id == id)
    }

    pub fn by_category(&self, cat: PlatformCategory) -> Vec<&PlatformDef> {
        self.platforms.iter().filter(|p| p.category == cat).collect()
    }

    pub fn merge_overlay(&mut self, overlay: PlatformCatalog) {
        for item in overlay.platforms {
            if let Some(existing) = self.platforms.iter_mut().find(|p| p.id == item.id) {
                *existing = item;
            } else {
                self.platforms.push(item);
            }
        }
    }

    pub fn load_with_overlays(base_path: &Path, overlay_dirs: &[PathBuf]) -> Result<Self, String> {
        let mut catalog = Self::load_file(base_path)?;
        for dir in overlay_dirs {
            if dir.is_file() {
                match Self::load_file(dir) {
                    Ok(ov) => catalog.merge_overlay(ov),
                    Err(err) => eprintln!("FluxUI platform overlay warning: {err}"),
                }
                continue;
            }
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            let mut toml_files = Vec::new();
            let mut mod_platform_files = Vec::new();
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("toml") {
                    toml_files.push(p);
                } else if p.is_dir() {
                    let mod_plat = p.join("platforms.toml");
                    if mod_plat.is_file() {
                        mod_platform_files.push(mod_plat);
                    }
                }
            }
            toml_files.sort();
            mod_platform_files.sort();
            for file in toml_files.into_iter().chain(mod_platform_files) {
                match Self::load_file(&file) {
                    Ok(ov) => catalog.merge_overlay(ov),
                    Err(err) => eprintln!("FluxUI platform overlay warning: {err}"),
                }
            }
        }
        Ok(catalog)
    }
}

pub fn default_platforms_overlay_dir() -> PathBuf {
    std::env::var_os("FLUXUI_PLATFORMS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Config/platforms.d"))
}

/// Read-only probe of available `.so` libretro cores across eMMC and TF card directories.
pub fn discover_emmc_cores(extra_dirs: &[PathBuf]) -> Vec<String> {
    let mut found = BTreeSet::new();
    let default_dirs = [
        PathBuf::from("/usr/lib/libretro"),
        PathBuf::from("/run/emmc-sys/usr/lib/libretro"),
        PathBuf::from("/mnt/emmc/usr/lib/libretro"),
        PathBuf::from("/mnt/sdcard/Cores"),
    ];
    for dir in default_dirs.iter().chain(extra_dirs.iter()) {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("so") {
                found.insert(p.to_string_lossy().into_owned());
            } else if p.is_dir() {
                for sub_dir in [p.clone(), p.join("cores")] {
                    if let Ok(sub_entries) = fs::read_dir(&sub_dir) {
                        for sub in sub_entries.flatten() {
                            let sp = sub.path();
                            if sp.is_file() && sp.extension().and_then(|e| e.to_str()) == Some("so")
                            {
                                found.insert(sp.to_string_lossy().into_owned());
                            }
                        }
                    }
                }
            }
        }
    }
    found.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_platforms_toml() {
        let src = include_str!("../../../config/platforms.toml");
        let catalog = PlatformCatalog::from_toml_str(src).expect("valid platforms.toml");
        assert!(catalog.platforms.len() >= 20);
        let ps1 = catalog.by_id("ps1").expect("ps1 present");
        assert_eq!(ps1.media_type, MediaType::Disc);
        assert_eq!(ps1.runner, RunnerKind::Retroarch);
        assert_eq!(ps1.core, "pcsx_rearmed_libretro.so");
        let n64 = catalog.by_id("n64").expect("n64 present");
        assert_eq!(n64.runner, RunnerKind::Retroarch);
        assert_eq!(n64.core, "mupen64plus_next_libretro.so");
        let ss = catalog.by_id("ss").expect("ss present");
        assert_eq!(ss.runner, RunnerKind::EmmcBridge);
        assert!(ss.wayland);
        assert_eq!(ss.core, "/usr/bin/yabasanshiro");
        assert_eq!(ss.args, vec!["-r", "2", "-i", "{chroot_rom}"]);
        let dc = catalog.by_id("dc").expect("dc present");
        assert_eq!(dc.runner, RunnerKind::Retroarch);
        assert_eq!(dc.core, "flycast_libretro.so");
        let nds = catalog.by_id("nds").expect("nds present");
        assert_eq!(nds.runner, RunnerKind::EmmcBridge);
        assert!(nds.wayland);
        assert_eq!(nds.core, "/storage/.config/drastic/flux-launch.sh");
        let psp = catalog.by_id("psp").expect("psp present");
        assert_eq!(psp.category, PlatformCategory::Handheld);
        assert_eq!(psp.media_type, MediaType::Disc);
        assert_eq!(psp.runner, RunnerKind::EmmcBridge);
        assert!(psp.wayland);

        // M13 extended eMMC platforms
        for id in [
            "ws", "wsc", "lynx", "vb", "pokemini", "pico8", "sms", "sg1000", "fds", "sega32x",
            "atari2600", "atari5200", "atari7800", "msx", "dos", "scummvm", "supergrafx", "3do",
            "neogeocd", "pcfx", "cps1", "cps2", "cps3", "naomi",
        ] {
            let plat = catalog.by_id(id).unwrap_or_else(|| panic!("{id} present"));
            assert_eq!(plat.runner, RunnerKind::Retroarch, "{id}");
            assert!(plat.core.ends_with("_libretro.so"), "{id}: {}", plat.core);
        }
        assert_eq!(psp.args, vec!["--pause-menu-exit", "{chroot_rom}"]);
        let ports = catalog.by_id("ports").expect("ports present");
        assert_eq!(ports.category, PlatformCategory::Ports);
        assert_eq!(ports.runner, RunnerKind::EmmcBridge);
        assert!(ports.wayland);
        assert_eq!(ports.core, "/bin/bash");
        assert_eq!(ports.args, vec!["{chroot_rom}"]);

        // Scheme A split: pure arcade vs ports/computers/fantasy consoles
        for id in ["fbneo", "mame", "neogeo", "cps1", "cps2", "cps3", "naomi"] {
            let plat = catalog.by_id(id).unwrap_or_else(|| panic!("{id} present"));
            assert_eq!(plat.category, PlatformCategory::Arcade, "{id}");
        }
        for id in ["ports", "flash", "pico8", "msx", "dos", "scummvm"] {
            let plat = catalog.by_id(id).unwrap_or_else(|| panic!("{id} present"));
            assert_eq!(plat.category, PlatformCategory::Ports, "{id}");
        }

        let gba = catalog.by_id("gba").expect("gba present");
        assert_eq!(gba.media_type, MediaType::Cart);
    }

    #[test]
    fn default_platforms_use_only_seven_presets_and_no_adjacent_duplicates() {
        const PRESETS: [(&str, &str); 7] = [
            ("red", "#FF0000"),
            ("yellow", "#FFE814"),
            ("green", "#1DFF35"),
            ("cyan", "#00D2D2"),
            ("blue", "#007AFF"),
            ("magenta", "#FF40B9"),
            ("white", "#F0F3FF"),
        ];
        let src = include_str!("../../../config/platforms.toml");
        let catalog = PlatformCatalog::from_toml_str(src).expect("valid platforms.toml");
        assert!(!catalog.platforms.is_empty());

        for p in &catalog.platforms {
            if p.id == "ports" {
                assert_eq!(p.led_color, "rainbow");
                assert_eq!(p.theme_color, "#F0F3FF");
                continue;
            }
            let expected_hex = PRESETS
                .iter()
                .find(|(name, _)| *name == p.led_color)
                .map(|(_, hex)| *hex)
                .unwrap_or_else(|| {
                    panic!(
                        "platform {} has non-preset led_color '{}'",
                        p.id, p.led_color
                    )
                });
            assert_eq!(
                p.theme_color, expected_hex,
                "platform {} theme_color '{}' does not match preset '{}' ('{}')",
                p.id, p.theme_color, p.led_color, expected_hex
            );
        }

        let check_no_adjacent = |label: &str, list: &[&PlatformDef]| {
            for w in list.windows(2) {
                assert_ne!(
                    w[0].led_color, w[1].led_color,
                    "{label}: adjacent platforms '{}' and '{}' share color '{}'",
                    w[0].id, w[1].id, w[0].led_color
                );
            }
            if list.len() > 1 {
                let first = list[0];
                let last = list[list.len() - 1];
                assert_ne!(
                    first.led_color, last.led_color,
                    "{label}: wrap-around platforms '{}' and '{}' share color '{}'",
                    last.id, first.id, first.led_color
                );
            }
        };

        let all_refs: Vec<&PlatformDef> = catalog.platforms.iter().collect();
        check_no_adjacent("all", &all_refs);
        for cat in [
            PlatformCategory::Handheld,
            PlatformCategory::CartConsole,
            PlatformCategory::DiscConsole,
            PlatformCategory::Arcade,
            PlatformCategory::Ports,
        ] {
            let sub = catalog.by_category(cat);
            check_no_adjacent(&format!("{cat:?}"), &sub);
        }
    }

    #[test]
    fn deserializes_legacy_arcade_ports_category_as_arcade() {
        let legacy = r##"
[[platforms]]
id = "custom_arcade"
name = "Custom Arcade"
category = "arcade_ports"
media_type = "arcade"
theme_color = "#F39C12"
rom_dir = "ARCADE"
extensions = ["zip"]
runner = "retroarch"
core = "fbneo_libretro.so"
"##;
        let catalog = PlatformCatalog::from_toml_str(legacy).expect("legacy arcade_ports alias");
        assert_eq!(
            catalog.by_id("custom_arcade").unwrap().category,
            PlatformCategory::Arcade
        );
    }

    #[test]
    fn discover_emmc_cores_finds_so_files_in_extra_dirs() {
        let root = std::env::temp_dir().join(format!("fluxui_cores_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("emmc-sys/usr/lib/libretro");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("mgba_libretro.so"), b"ELF").unwrap();
        fs::write(dir.join("readme.txt"), b"ignore").unwrap();

        let cores = discover_emmc_cores(&[dir.clone()]);
        assert!(cores.iter().any(|c| c.ends_with("mgba_libretro.so")));
        assert!(!cores.iter().any(|c| c.ends_with("readme.txt")));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn load_with_overlays_overrides_same_id_and_appends_new_platforms() {
        let root = std::env::temp_dir().join(format!("fluxui_overlay_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let overlay_dir = root.join("platforms.d");
        let mods_dir = root.join("Mods").join("custom-emu");
        fs::create_dir_all(&overlay_dir).unwrap();
        fs::create_dir_all(&mods_dir).unwrap();

        let base_path = root.join("base.toml");
        fs::write(
            &base_path,
            r##"
[[platforms]]
id = "gba"
name = "Game Boy Advance"
category = "handheld"
media_type = "cart"
theme_color = "#6C5CE7"
led_color = "blue"
rom_dir = "GBA"
extensions = ["gba"]
runner = "retroarch"
core = "mgba_libretro.so"
"##,
        )
        .unwrap();

        fs::write(
            overlay_dir.join("custom.toml"),
            r##"
[[platforms]]
id = "gba"
name = "GBA Custom"
category = "handheld"
media_type = "cart"
theme_color = "#38BDF8"
led_color = "cyan"
rom_dir = "GBA"
extensions = ["gba"]
runner = "direct"
core = "/usr/bin/custom-gba"
args = ["--fullscreen", "{rom}"]

[platforms.env]
SDL_VIDEODRIVER = "kmsdrm"
"##,
        )
        .unwrap();

        fs::write(
            mods_dir.join("platforms.toml"),
            r##"
[[platforms]]
id = "pico8"
name = "PICO-8"
category = "ports"
media_type = "cart"
theme_color = "#EF4444"
led_color = "red"
rom_dir = "PICO8"
extensions = ["p8", "png"]
runner = "emmc_bridge"
core = "/usr/bin/pico8"
perf_profile = "power_save"
"##,
        )
        .unwrap();

        let catalog = PlatformCatalog::load_with_overlays(
            &base_path,
            &[overlay_dir, root.join("Mods")],
        )
        .expect("load_with_overlays");
        assert_eq!(catalog.platforms.len(), 2);
        let gba = catalog.by_id("gba").unwrap();
        assert_eq!(gba.name, "GBA Custom");
        assert_eq!(gba.runner, RunnerKind::Direct);
        assert_eq!(gba.args, vec!["--fullscreen", "{rom}"]);
        assert_eq!(gba.env.get("SDL_VIDEODRIVER").map(String::as_str), Some("kmsdrm"));
        assert_eq!(gba.perf_profile, None);
        let pico8 = catalog.by_id("pico8").unwrap();
        assert_eq!(pico8.category, PlatformCategory::Ports);
        assert_eq!(pico8.perf_profile.as_deref(), Some("power_save"));

        let _ = fs::remove_dir_all(&root);
    }
}
