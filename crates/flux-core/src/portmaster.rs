//! PortMaster GUI adaptation for Pocket AIS (1024x768 4:3, CJK/English typography, unified A/B mapping).
//!
//! Covers:
//! 1. `device_info.txt`: forces 1024x768, 4:3 aspect (`ASPECT_X=4`, `ASPECT_Y=3`), `ANALOG_STICKS=2`.
//! 2. `gamecontrollerdb.txt` & `SDL_GAMECONTROLLERCONFIG`: upserts the Pocket AIS `rk3562-joystick`
//!    mapping so physical East **A** (`b1`) confirms and physical South **B** (`b0`) cancels (or
//!    optionally swaps to Xbox layout when `swap_ab = true`).
//! 3. Built-in `fluxui_pocket_ais` PortMaster theme (`themes/fluxui_pocket_ais/theme.json`):
//!    7-screen 4:3 two-pane layout tuned for 1024x768 with `font-scale`, `line-height-scale`,
//!    Noto Sans CJK / system CJK fallback `font-override`, Night/Day schemes, and localized labels.
//! 4. Non-destructive `config/config.json` sync preserving all user-managed PortMaster settings.
//! 5. Installation detection, runtime inventory, custom mirror/URL resolution, and eMMC offline fallback.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

pub const POCKET_AIS_THEME_ID: &str = "fluxui_pocket_ais";
pub const RK3562_JOYSTICK_GUID: &str = "1900a4dd726b333536322d6a6f797300";

/// Official PortMaster GUI release archive (downloaded on-demand from Web management UI).
pub const PORTMASTER_RELEASE_ZIP_URL: &str =
    "https://github.com/PortsMaster/PortMaster-GUI/releases/latest/download/PortMaster.zip";

/// Candidate paths for the built-in BaseOS eMMC offline `PortMaster.zip` snapshot.
pub const EMMC_OFFLINE_PORTMASTER_ZIP_CANDIDATES: &[&str] = &[
    "/run/emmc-sys/usr/config/PortMaster/release/PortMaster.zip",
    "/usr/config/PortMaster/release/PortMaster.zip",
];

/// Default candidate PortMaster installation directories on Pocket AIS / BaseOS.
pub const DEFAULT_PORTMASTER_DIRS: &[&str] = &[
    "/mnt/sdcard/Roms/ports/PortMaster",
    "/mnt/sdcard/Roms/PORTS/PortMaster",
    "/mnt/sdcard/Roms/Ports/PortMaster",
    "/mnt/sdcard/Games/Ports/PortMaster",
    "/run/emmc-storage/roms/ports/PortMaster",
];

/// Default eMMC persistent PortMaster config directory.
pub const EMMC_PORTMASTER_CONFIG_DIR: &str = "/run/emmc-storage/.config/PortMaster";

/// System CJK font fallback candidates used when PortMaster's `pylibs/resources/NotoSansSC-Regular.ttf`
/// is missing on older eMMC bundles.
pub const SYSTEM_CJK_FONT_CANDIDATES: &[&str] = &[
    "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/run/emmc-sys/usr/share/fonts/boot-cjk.ttc",
    "/usr/share/fonts/boot-cjk.ttc",
    "/mnt/sdcard/Frontends/fluxui/assets/boot-cjk.ttc",
];

pub const SUPPORTED_LANGUAGES: &[(&str, &str)] = &[
    ("zh_CN", "简体中文 (zh_CN)"),
    ("zh_TW", "繁體中文 (zh_TW)"),
    ("en_US", "English (en_US)"),
    ("ja_JP", "日本語 (ja_JP)"),
    ("auto", "保持 PortMaster 原设置"),
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PortMasterConfig {
    /// Automatically apply Pocket AIS GUI & controller adaptation before launching PortMaster.
    pub enabled: bool,
    /// `false` = Unified Nintendo/FluxUI (physical A `b1` = Confirm, physical B `b0` = Back).
    /// `true`  = Xbox layout (physical B `b0` = Confirm, physical A `b1` = Back).
    pub swap_ab: bool,
    /// GUI language written to `config/config.json` (`"zh_CN"`, `"zh_TW"`, `"en_US"`, `"ja_JP"`, `"auto"`).
    pub language: String,
    /// Base font scale on 1024x768 4:3 screens (`1.0..=2.2`, default `1.5`).
    pub font_scale: f32,
    /// Line-height multiplier for CJK/English mixed typography (`1.0..=1.6`, default `1.18`).
    pub line_height_scale: f32,
    /// Install and activate the built-in `fluxui_pocket_ais` 4:3 theme.
    pub use_pocket_ais_theme: bool,
    /// Color scheme for `fluxui_pocket_ais` (`"Night"` or `"Day"`).
    pub color_scheme: String,
    /// Optional custom download source: empty = official GitHub direct URL; full `.zip` URL =
    /// download directly; otherwise treated as a mirror prefix prepended to the official URL.
    pub download_source: String,
}

impl Default for PortMasterConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            swap_ab: false,
            language: "zh_CN".to_string(),
            font_scale: 1.5,
            line_height_scale: 1.18,
            use_pocket_ais_theme: true,
            color_scheme: "Night".to_string(),
            download_source: String::new(),
        }
    }
}

impl PortMasterConfig {
    pub fn path_for_prefs(user_prefs_path: &Path) -> PathBuf {
        user_prefs_path
            .parent()
            .map(|p| p.join("portmaster.toml"))
            .unwrap_or_else(|| PathBuf::from("portmaster.toml"))
    }

    pub fn default_path() -> PathBuf {
        if let Ok(p) = std::env::var("FLUXUI_PREFS_PATH") {
            let trimmed = p.trim();
            if !trimmed.is_empty() {
                return Self::path_for_prefs(Path::new(trimmed));
            }
        }
        PathBuf::from("/mnt/sdcard/.fluxui/portmaster.toml")
    }

    pub fn sanitized(mut self) -> Self {
        if !self.font_scale.is_finite() {
            self.font_scale = 1.5;
        }
        self.font_scale = (self.font_scale.clamp(1.0, 2.2) * 100.0).round() / 100.0;

        if !self.line_height_scale.is_finite() {
            self.line_height_scale = 1.18;
        }
        self.line_height_scale = (self.line_height_scale.clamp(1.0, 1.6) * 100.0).round() / 100.0;

        let valid_lang = SUPPORTED_LANGUAGES
            .iter()
            .any(|(code, _)| *code == self.language.trim());
        if !valid_lang {
            self.language = "zh_CN".to_string();
        } else {
            self.language = self.language.trim().to_string();
        }

        self.color_scheme = match self.color_scheme.trim() {
            "Day" | "day" => "Day".to_string(),
            _ => "Night".to_string(),
        };

        self.download_source = self.download_source.trim().to_string();
        self
    }

    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| toml::from_str::<Self>(&s).ok())
            .map(Self::sanitized)
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let clean = self.clone().sanitized();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create portmaster config dir failed: {e}"))?;
        }
        let body = toml::to_string_pretty(&clean)
            .map_err(|e| format!("serialize portmaster.toml failed: {e}"))?;
        fs::write(path, body).map_err(|e| format!("write portmaster.toml failed: {e}"))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PortMasterDirReport {
    pub path: String,
    pub device_info_patched: bool,
    pub gamecontrollerdb_patched: bool,
    pub theme_installed: bool,
    pub config_json_patched: bool,
    pub cjk_font_source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PortMasterApplyReport {
    pub applied_dirs: Vec<PortMasterDirReport>,
    pub emmc_gcdb_patched: bool,
    pub ab_mapping: String,
    pub sdl_gamecontrollerconfig: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PortMasterStatus {
    pub installed: bool,
    pub config: PortMasterConfig,
    pub detected_dirs: Vec<String>,
    pub runtimes: Vec<String>,
    pub theme_installed: bool,
    pub ab_mapping_label: String,
    pub sdl_gamecontrollerconfig: String,
    pub release_zip_url: &'static str,
    pub offline_zip_path: Option<String>,
    pub offline_available: bool,
    pub supported_languages: Vec<(&'static str, &'static str)>,
}

/// Resolves an optional user-supplied PortMaster download source into a concrete HTTP(S) URL.
///
/// - Empty / `None` -> official GitHub release URL (`PORTMASTER_RELEASE_ZIP_URL`).
/// - Direct `.zip` URL (ends with `.zip` or contains `.zip?`) -> used verbatim.
/// - Mirror prefix (e.g. `https://mirror.example.com/` or `https://mirror.example.com`) ->
///   prepended in front of `PORTMASTER_RELEASE_ZIP_URL`.
pub fn resolve_portmaster_download_url(source: Option<&str>) -> Result<String, String> {
    let Some(trimmed) = source.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(PORTMASTER_RELEASE_ZIP_URL.to_string());
    };
    if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        return Err("下载地址或镜像前缀必须以 https:// 或 http:// 开头".to_string());
    }
    if trimmed.contains(char::is_whitespace) {
        return Err("下载地址不能包含空格".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.ends_with(".zip") || lower.contains(".zip?") {
        Ok(trimmed.to_string())
    } else {
        Ok(format!(
            "{}/{}",
            trimmed.trim_end_matches('/'),
            PORTMASTER_RELEASE_ZIP_URL
        ))
    }
}

/// Detects an offline `PortMaster.zip` from an explicit list of candidate paths.
pub fn detect_offline_portmaster_zip_in(candidates: &[&str]) -> Option<PathBuf> {
    candidates
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
}

/// Detects the built-in eMMC offline `PortMaster.zip` snapshot if currently visible on disk.
pub fn detect_offline_portmaster_zip() -> Option<PathBuf> {
    detect_offline_portmaster_zip_in(EMMC_OFFLINE_PORTMASTER_ZIP_CANDIDATES)
}

/// Returns `true` when `dir` looks like a real PortMaster installation rather than an empty folder.
pub fn is_valid_portmaster_dir(dir: &Path) -> bool {
    dir.is_dir()
        && (dir.join("control.txt").is_file()
            || dir.join("PortMaster.sh").is_file()
            || dir.join("pugwash").is_file())
}

/// Collects candidate PortMaster directories from an optional active `games_dir` and default paths.
pub fn candidate_portmaster_dirs(games_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(root) = games_dir {
        for sub in ["Ports", "ports", "PORTS"] {
            out.push(root.join(sub).join("PortMaster"));
        }
    }
    for cand in DEFAULT_PORTMASTER_DIRS {
        out.push(PathBuf::from(cand));
    }
    out
}

/// Detects valid, deduplicated PortMaster installation directories.
pub fn detect_portmaster_dirs(games_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for dir in candidate_portmaster_dirs(games_dir) {
        if !is_valid_portmaster_dir(&dir) {
            continue;
        }
        let key = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if seen.insert(key) {
            out.push(dir);
        }
    }
    out
}

/// Returns `true` if a valid PortMaster installation exists on the SD card / configured games dir.
pub fn is_portmaster_installed(games_dir: Option<&Path>) -> bool {
    !detect_portmaster_dirs(games_dir).is_empty()
}

/// Resolves the preferred `Ports` directory under `games_dir`, reusing existing casing if present.
pub fn preferred_portmaster_ports_dir(games_dir: &Path) -> PathBuf {
    for sub in ["ports", "Ports", "PORTS"] {
        let cand = games_dir.join(sub);
        if cand.is_dir() {
            return cand;
        }
    }
    games_dir.join("Ports")
}

/// Lists installed PortMaster runtimes inside `<pm_dir>/runtimes`.
pub fn list_installed_runtimes(pm_dir: &Path) -> Vec<String> {
    let rt_dir = pm_dir.join("runtimes");
    let Ok(rd) = fs::read_dir(&rt_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        out.push(name);
    }
    out.sort_by(|a, b| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()));
    out
}

/// Returns the SDL2 `gamecontrollerdb` mapping line for Pocket AIS (`rk3562-joystick`).
///
/// - `swap_ab == false` (default, unified with FluxUI & Nintendo layout):
///   physical East **A** (`b1`) -> SDL `a` (Confirm), physical South **B** (`b0`) -> SDL `b` (Back).
/// - `swap_ab == true` (Xbox layout):
///   physical South (`b0`) -> SDL `a` (Confirm), physical East (`b1`) -> SDL `b` (Back).
pub fn rk3562_gamecontroller_line(swap_ab: bool) -> &'static str {
    if swap_ab {
        "1900a4dd726b333536322d6a6f797300,rk3562-joystick,a:b0,b:b1,x:b3,y:b2,back:b8,start:b9,guide:b10,leftshoulder:b4,rightshoulder:b5,lefttrigger:b6,righttrigger:b7,leftstick:b11,rightstick:b12,dpup:b13,dpdown:b14,dpleft:b15,dpright:b16,leftx:a0,lefty:a1,rightx:a3,righty:a4,platform:Linux,"
    } else {
        "1900a4dd726b333536322d6a6f797300,rk3562-joystick,a:b1,b:b0,x:b2,y:b3,back:b8,start:b9,guide:b10,leftshoulder:b4,rightshoulder:b5,lefttrigger:b6,righttrigger:b7,leftstick:b11,rightstick:b12,dpup:b13,dpdown:b14,dpleft:b15,dpright:b16,leftx:a0,lefty:a1,rightx:a3,righty:a4,platform:Linux,"
    }
}

/// Environment variable pairs injected when launching PortMaster via `baseos-emmc-bridge`.
pub fn portmaster_launch_env(cfg: &PortMasterConfig) -> Vec<(String, String)> {
    vec![
        (
            "SDL_GAMECONTROLLERCONFIG".to_string(),
            rk3562_gamecontroller_line(cfg.swap_ab).to_string(),
        ),
        ("CFW_NAME".to_string(), "ROCKNIX".to_string()),
        ("OS_NAME".to_string(), "ROCKNIX".to_string()),
        ("DISPLAY_WIDTH".to_string(), "1024".to_string()),
        ("DISPLAY_HEIGHT".to_string(), "768".to_string()),
        ("DISPLAY_ORIENTATION".to_string(), "0".to_string()),
        ("ASPECT_X".to_string(), "4".to_string()),
        ("ASPECT_Y".to_string(), "3".to_string()),
        ("ANALOG_STICKS".to_string(), "2".to_string()),
    ]
}

/// Upserts the Pocket AIS `rk3562-joystick` entry in `gamecontrollerdb.txt`.
pub fn upsert_gamecontrollerdb(raw: &str, swap_ab: bool) -> String {
    let target = rk3562_gamecontroller_line(swap_ab);
    let mut out = String::with_capacity(raw.len() + target.len() + 32);
    let mut replaced = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        let is_rk3562 = !trimmed.starts_with('#')
            && (trimmed.starts_with(RK3562_JOYSTICK_GUID)
                || trimmed.contains(",rk3562-joystick,"));
        if is_rk3562 {
            if !replaced {
                out.push_str(target);
                out.push('\n');
                replaced = true;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    if !replaced {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("# FluxUI Pocket AIS unified rk3562-joystick mapping\n");
        out.push_str(target);
        out.push('\n');
    }
    out
}

/// Patches PortMaster's `device_info.txt` to report Pocket AIS's exact 1024x768 4:3 geometry
/// without invoking `sdl_resolution.*` (which fails or misreports under Wayland/KMSDRM chroot).
pub fn patch_device_info(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 192);
    let mut seen_res = false;
    let mut seen_w = false;
    let mut seen_h = false;
    let mut seen_orient = false;
    let mut seen_ax = false;
    let mut seen_ay = false;
    let mut seen_sticks = false;
    let mut seen_cfw = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("CFW_NAME=") {
            out.push_str("CFW_NAME=\"ROCKNIX\"\n");
            seen_cfw = true;
            continue;
        }
        if trimmed.starts_with("RESOLUTION=") && trimmed.contains("sdl_resolution.") {
            out.push_str("RESOLUTION=\"1024x768\"\n");
            seen_res = true;
            continue;
        }
        if trimmed.starts_with("RESOLUTION=") {
            out.push_str("RESOLUTION=\"1024x768\"\n");
            seen_res = true;
            continue;
        }
        if trimmed.starts_with("DISPLAY_WIDTH=") {
            out.push_str("DISPLAY_WIDTH=1024\n");
            seen_w = true;
            continue;
        }
        if trimmed.starts_with("DISPLAY_HEIGHT=") {
            out.push_str("DISPLAY_HEIGHT=768\n");
            seen_h = true;
            continue;
        }
        if trimmed.starts_with("DISPLAY_ORIENTATION=") {
            out.push_str("DISPLAY_ORIENTATION=0\n");
            seen_orient = true;
            continue;
        }
        if trimmed.starts_with("ASPECT_X=") {
            out.push_str("ASPECT_X=4\n");
            seen_ax = true;
            continue;
        }
        if trimmed.starts_with("ASPECT_Y=") {
            out.push_str("ASPECT_Y=3\n");
            seen_ay = true;
            continue;
        }
        if trimmed.starts_with("ANALOG_STICKS=") {
            out.push_str("ANALOG_STICKS=2\n");
            seen_sticks = true;
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }

    let mut missing = Vec::new();
    if !seen_res {
        missing.push("RESOLUTION=\"1024x768\"");
    }
    if !seen_w {
        missing.push("DISPLAY_WIDTH=1024");
    }
    if !seen_h {
        missing.push("DISPLAY_HEIGHT=768");
    }
    if !seen_orient {
        missing.push("DISPLAY_ORIENTATION=0");
    }
    if !seen_ax {
        missing.push("ASPECT_X=4");
    }
    if !seen_ay {
        missing.push("ASPECT_Y=3");
    }
    if !seen_sticks {
        missing.push("ANALOG_STICKS=2");
    }
    if !seen_cfw {
        missing.push("CFW_NAME=\"ROCKNIX\"");
    }
    if !missing.is_empty() {
        out.push_str("# FluxUI Pocket AIS 1024x768 4:3 display geometry\n");
        for m in missing {
            out.push_str(m);
            out.push('\n');
        }
    }
    out
}

/// Builds a spec-compliant PortMaster `theme.json` optimized for Pocket AIS (1024x768 4:3),
/// with balanced CJK/English typography, Night & Day schemes, and unified A/B button bar hints.
pub fn build_pocket_ais_theme_json(
    cfg: &PortMasterConfig,
    cjk_font_override: Option<&str>,
) -> String {
    let clean = cfg.clone().sanitized();
    let sc_font = cjk_font_override.unwrap_or("NotoSansSC-Regular.ttf");
    let tc_font = cjk_font_override.unwrap_or("NotoSansTC-Regular.ttf");
    let hk_font = cjk_font_override.unwrap_or("NotoSansHK-Regular.ttf");
    let jp_font = cjk_font_override.unwrap_or("NotoSansJP-Regular.ttf");
    let kr_font = cjk_font_override.unwrap_or("NotoSansKR-Regular.ttf");

    let (label_a, label_b, label_x, label_y) = if clean.swap_ab {
        ("[B]", "[A]", "[Y]", "[X]")
    } else {
        ("[A]", "[B]", "[X]", "[Y]")
    };

    let theme = json!({
        "#info": {
            "name": "FluxUI Pocket AIS (4:3)",
            "creator": "FluxUI",
            "description": "1024x768 4:3 CJK & English typography with unified A/B hints for Pocket AIS",
            "version": 1,
            "default-scheme": clean.color_scheme,
            "default-layout": "List"
        },
        "#schemes": {
            "Night": {
                "#pallet": {
                    "background": "#0f131c",
                    "panel": "#171c28",
                    "card": "#1e2536",
                    "border": "#2d374d",
                    "text": "#eef2f8",
                    "text_dim": "#9aa4b8",
                    "accent": "#00d2d3",
                    "on_accent": "#0a1017",
                    "alt_row": [30, 37, 54, 150],
                    "inactive": [45, 55, 77, 210],
                    "fade": [15, 19, 28, 210]
                }
            },
            "Day": {
                "#pallet": {
                    "background": "#f1ece3",
                    "panel": "#e4ddd1",
                    "card": "#fbf8f3",
                    "border": "#cfc5b6",
                    "text": "#1f242d",
                    "text_dim": "#5f6673",
                    "accent": "#0d9488",
                    "on_accent": "#ffffff",
                    "alt_row": [228, 221, 209, 150],
                    "inactive": [207, 197, 182, 210],
                    "fade": [241, 236, 227, 215]
                }
            }
        },
        "#base": {
            "font": "DejaVuSans.ttf",
            "font-size": 15,
            "font-scale": "auto",
            "font-scale[1024x768]": clean.font_scale,
            "font-scale[4:3,hires]": clean.font_scale,
            "font-color": "text",
            "font-override[zh_CN]": sc_font,
            "font-override[zh_TW]": tc_font,
            "font-override[zh_HK]": hk_font,
            "font-override[ja_JP]": jp_font,
            "font-override[ko_KR]": kr_font,
            "line-height": 1.25,
            "line-height-scale[zh_CN|zh_TW|zh_HK|ja_JP|ko_KR]": clean.line_height_scale,
            "border-x": 6,
            "border-y": 3
        },
        "#styles": {
            "heading": {
                "font-size": 19,
                "font-color": "text"
            },
            "label": {
                "font-size": 11,
                "font-color": "text_dim"
            },
            "body": {
                "font-size": 13,
                "font-color": "text",
                "text-wrap": true,
                "autoscroll": "slide",
                "scroll-delay-start": 2500,
                "scroll-delay-end": 1800,
                "scroll-speed": 35
            }
        },
        "#override": {
            "_A": label_a,
            "_B": label_b,
            "_X": label_x,
            "_Y": label_y,
            "_CHECKED": "[✓]",
            "_UNCHECKED": "[ ]"
        },
        "#translations": {
            "zh_CN": {
                "PortMaster": "PortMaster 移植中心",
                "PORTS": "个移植游戏",
                "GENRE": "类型",
                "PORTER": "移植作者",
                "FREE SPACE": "可用空间",
                "FILTERS": "筛选条件"
            },
            "zh_TW": {
                "PortMaster": "PortMaster 移植中心",
                "PORTS": "個移植遊戲",
                "GENRE": "類型",
                "PORTER": "移植作者",
                "FREE SPACE": "可用空間",
                "FILTERS": "篩選條件"
            }
        },
        "#elements": {
            "background": {
                "area": [0.0, 0.0, 1.0, 1.0],
                "fill": "background"
            },
            "header": {
                "area": [0.0, 0.0, 1.0, 0.095],
                "fill": "panel"
            },
            "title": {
                "parent": "header",
                "area": [0.03, 0.0, 0.72, 1.0],
                "style": "heading",
                "align": "midleft",
                "text": "{scene.title}"
            },
            "clock": {
                "parent": "header",
                "area": [0.72, 0.0, 0.97, 1.0],
                "font-size": 13,
                "font-color": "text_dim",
                "align": "midright",
                "text": "{system.time_24hr}"
            },
            "footer": {
                "area": [0.0, 0.915, 1.0, 1.0],
                "fill": "panel"
            },
            "button_bar": {
                "parent": "footer",
                "area": [0.03, 0.0, 0.97, 1.0],
                "font-size": 13,
                "align": "midright",
                "bar": []
            },
            "left_pane": {
                "area": [0.025, 0.115, 0.435, 0.895]
            },
            "right_pane": {
                "area": [0.455, 0.115, 0.975, 0.895],
                "fill": "card",
                "outline": "border",
                "thickness": 1,
                "roundness": 10
            },
            "menu": {
                "parent": "left_pane",
                "area": [0.0, 0.0, 1.0, 1.0],
                "font-size": 15,
                "line-height": 1.45,
                "select-fill": "accent",
                "select-color": "on_accent",
                "alt-fill": "alt_row",
                "inactive-select-fill": "inactive",
                "autoscroll": "marquee"
            }
        },
        "main_menu": {
            "#element:background": {},
            "#element:header": {},
            "#element:title": { "text": "PortMaster" },
            "#element:clock": {},
            "#element:left_pane": {},
            "#element:menu:option_list": { "font-size": 16, "line-height": 1.55 },
            "#element:right_pane": {},
            "space_label": {
                "parent": "right_pane",
                "area": [16, 16, -16, 0.12],
                "style": "label",
                "text": "FREE SPACE"
            },
            "space_value": {
                "parent": "right_pane",
                "area": [16, 0.12, -16, 0.24],
                "font-size": 15,
                "font-color": "accent",
                "text": "{system.free_space}"
            },
            "device_info": {
                "parent": "right_pane",
                "area": [16, 0.26, -16, -16],
                "style": "body",
                "text": "Pocket AIS (1024x768 4:3)\n{system.ip_address}"
            },
            "#element:footer": {},
            "#element:button_bar": {}
        },
        "option_menu": {
            "#element:background": {},
            "#element:header": {},
            "#element:title": {},
            "#element:clock": {},
            "option_list": {
                "area": [0.04, 0.12, 0.96, 0.89],
                "font-size": 15,
                "line-height": 1.5,
                "select-fill": "accent",
                "select-color": "on_accent",
                "alt-fill": "alt_row",
                "autoscroll": "marquee"
            },
            "#element:footer": {},
            "#element:button_bar": {}
        },
        "ports_list": {
            "#element:background": {},
            "#element:header": {},
            "#element:title": {},
            "#element:clock": {},
            "#element:left_pane": {},
            "port_count": {
                "parent": "left_pane",
                "area": [0.0, 0.0, 1.0, 0.07],
                "style": "label",
                "align": "midleft",
                "text": "{ports_list.filter_ports} PORTS"
            },
            "#element:menu:ports_list": {
                "area": [0.0, 0.075, 1.0, 1.0],
                "font-size": 14,
                "line-height": 1.42
            },
            "#element:right_pane": {},
            "port_title": {
                "parent": "right_pane",
                "area": [14, 10, -14, 0.13],
                "font-size": 17,
                "align": "midleft",
                "autoscroll": "marquee",
                "text": "{port_info.title}"
            },
            "port_porter": {
                "parent": "right_pane",
                "area": [14, 0.13, -14, 0.20],
                "style": "label",
                "align": "midleft",
                "text": "{port_info.porter}"
            },
            "port_image": {
                "parent": "right_pane",
                "area": [14, 0.21, -14, 0.61],
                "image": "{port_info.image}"
            },
            "port_status": {
                "parent": "right_pane",
                "area": [14, 0.62, -14, 0.69],
                "font-size": 12,
                "font-color": "accent",
                "align": "midleft",
                "text": "{port_info.ready_to_run}"
            },
            "port_desc": {
                "parent": "right_pane",
                "area": [14, 0.70, -14, -12],
                "style": "body",
                "text": "{port_info.description}"
            },
            "#element:footer": {},
            "#element:button_bar": {}
        },
        "port_info": {
            "#element:background": {},
            "#element:header": {},
            "#element:title": { "text": "{port_info.title}" },
            "#element:clock": {},
            "#element:left_pane": {},
            "port_image": {
                "parent": "left_pane",
                "area": [0.0, 0.0, 1.0, 0.48],
                "image": "{port_info.image}"
            },
            "genre_label": {
                "parent": "left_pane",
                "area": [0.0, 0.51, 1.0, 0.58],
                "style": "label",
                "text": "GENRE"
            },
            "genre": {
                "parent": "left_pane",
                "area": [0.0, 0.58, 1.0, 0.69],
                "font-size": 13,
                "text-wrap": true,
                "text": "{port_info.genres}"
            },
            "porter_label": {
                "parent": "left_pane",
                "area": [0.0, 0.71, 1.0, 0.78],
                "style": "label",
                "text": "PORTER"
            },
            "porter": {
                "parent": "left_pane",
                "area": [0.0, 0.78, 1.0, 0.89],
                "font-size": 13,
                "text": "{port_info.porter}"
            },
            "#element:right_pane": {},
            "port_desc": {
                "parent": "right_pane",
                "area": [16, 14, -16, -14],
                "style": "body",
                "scrollable": true,
                "text": "{port_info.description}"
            },
            "#element:footer": {},
            "#element:button_bar": {}
        },
        "filter_list": {
            "#element:background": {
                "fill": "fade",
                "blend-mode": "blend"
            },
            "#element:header": {},
            "#element:title": { "text": "FILTERS" },
            "#element:clock": {},
            "#element:right_pane": {
                "area": [0.16, 0.13, 0.84, 0.88]
            },
            "#element:menu:filter_list": {
                "parent": "right_pane",
                "area": [12, 12, -12, -12],
                "font-size": 14,
                "line-height": 1.45
            },
            "#element:footer": {},
            "#element:button_bar": {}
        },
        "message_window": {
            "#element:background": {},
            "#element:header": {},
            "#element:title": {},
            "#element:clock": {},
            "message_panel": {
                "area": [0.08, 0.16, 0.92, 0.86],
                "fill": "card",
                "outline": "border",
                "thickness": 1,
                "roundness": 10
            },
            "message_text": {
                "parent": "message_panel",
                "area": [18, 16, -18, 0.74],
                "style": "body",
                "text": ""
            },
            "progress_bar": {
                "parent": "message_panel",
                "area": [18, 0.78, -18, 0.88],
                "fill": "panel",
                "progress-fill": "accent",
                "roundness": 6
            },
            "#element:footer": {},
            "#element:button_bar": {}
        },
        "message_box": {
            "#element:background": {
                "fill": "fade",
                "blend-mode": "blend"
            },
            "dialog_panel": {
                "area": [0.14, 0.24, 0.86, 0.76],
                "fill": "card",
                "outline": "accent",
                "thickness": 2,
                "roundness": 12
            },
            "message_text": {
                "parent": "dialog_panel",
                "area": [20, 18, -20, -18],
                "style": "body",
                "align": "center",
                "text": ""
            },
            "#element:footer": {},
            "#element:button_bar": {}
        }
    });

    serde_json::to_string_pretty(&theme).unwrap_or_else(|_| "{}".to_string()) + "\n"
}

/// Non-destructively updates PortMaster's `config/config.json` with theme, color scheme, and language.
pub fn patch_portmaster_config_json(raw: &str, cfg: &PortMasterConfig) -> String {
    let clean = cfg.clone().sanitized();
    let mut obj: Map<String, Value> = serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    if clean.use_pocket_ais_theme {
        obj.insert(
            "theme".to_string(),
            Value::String(POCKET_AIS_THEME_ID.to_string()),
        );
        obj.insert(
            "color_scheme".to_string(),
            Value::String(clean.color_scheme.clone()),
        );
    }
    if clean.language != "auto" {
        obj.insert("language".to_string(), Value::String(clean.language.clone()));
    }

    serde_json::to_string_pretty(&Value::Object(obj)).unwrap_or_else(|_| "{}".to_string()) + "\n"
}

fn write_if_changed(path: &Path, content: &str) -> bool {
    if fs::read_to_string(path).ok().as_deref() == Some(content) {
        return false;
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(path, content).is_ok()
}

/// Applies Pocket AIS adaptation to a single PortMaster installation directory.
pub fn apply_adaptation_to_dir(
    pm_dir: &Path,
    cfg: &PortMasterConfig,
    cjk_font_candidates: &[&Path],
) -> PortMasterDirReport {
    let clean = cfg.clone().sanitized();

    // 1. device_info.txt
    let device_info_path = pm_dir.join("device_info.txt");
    let device_info_patched = if let Ok(raw) = fs::read_to_string(&device_info_path) {
        let patched = patch_device_info(&raw);
        if patched != raw {
            fs::write(&device_info_path, patched).is_ok()
        } else {
            true
        }
    } else {
        false
    };

    // 2. gamecontrollerdb.txt
    let gcdb_path = pm_dir.join("gamecontrollerdb.txt");
    let gcdb_raw = fs::read_to_string(&gcdb_path).unwrap_or_default();
    let gcdb_patched_text = upsert_gamecontrollerdb(&gcdb_raw, clean.swap_ab);
    let gamecontrollerdb_patched = if gcdb_patched_text != gcdb_raw {
        fs::write(&gcdb_path, gcdb_patched_text).is_ok()
    } else {
        gcdb_path.is_file()
    };

    // 3. Built-in 1024x768 4:3 CJK theme + optional system CJK font fallback
    let theme_dir = pm_dir.join("themes").join(POCKET_AIS_THEME_ID);
    let builtin_noto = pm_dir
        .join("pylibs")
        .join("resources")
        .join("NotoSansSC-Regular.ttf");

    let (cjk_font_override, cjk_font_source) = if builtin_noto.is_file() {
        (None, "PortMaster NotoSansSC-Regular.ttf".to_string())
    } else if let Some(src_font) = cjk_font_candidates.iter().copied().find(|p| p.is_file()) {
        let _ = fs::create_dir_all(&theme_dir);
        let ext = src_font
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("ttc");
        let dst_name = format!("cjk-fallback.{ext}");
        let dst_font = theme_dir.join(&dst_name);
        let copied = dst_font.is_file() || fs::copy(src_font, &dst_font).is_ok();
        if copied {
            (
                Some(dst_name),
                format!("System CJK fallback ({})", src_font.display()),
            )
        } else {
            (None, "PortMaster default NotoSansSC".to_string())
        }
    } else {
        (None, "PortMaster default NotoSansSC".to_string())
    };

    let theme_json_path = theme_dir.join("theme.json");
    let theme_json = build_pocket_ais_theme_json(&clean, cjk_font_override.as_deref());
    let theme_installed = if write_if_changed(&theme_json_path, &theme_json) {
        true
    } else {
        theme_json_path.is_file()
    };

    // 4. Non-destructive config/config.json update
    let cfg_json_path = pm_dir.join("config").join("config.json");
    let cfg_raw = fs::read_to_string(&cfg_json_path).unwrap_or_else(|_| "{}".to_string());
    let cfg_patched = patch_portmaster_config_json(&cfg_raw, &clean);
    let config_json_patched = if write_if_changed(&cfg_json_path, &cfg_patched) {
        true
    } else {
        cfg_json_path.is_file()
    };

    PortMasterDirReport {
        path: pm_dir.to_string_lossy().into_owned(),
        device_info_patched,
        gamecontrollerdb_patched,
        theme_installed,
        config_json_patched,
        cjk_font_source,
    }
}

/// Applies Pocket AIS adaptation across all detected PortMaster directories (including `games_dir`)
/// and the eMMC config directory when present.
pub fn apply_portmaster_adaptation_in(
    cfg: &PortMasterConfig,
    games_dir: Option<&Path>,
) -> PortMasterApplyReport {
    let clean = cfg.clone().sanitized();
    let font_candidates: Vec<&Path> = SYSTEM_CJK_FONT_CANDIDATES.iter().map(Path::new).collect();
    let mut applied_dirs = Vec::new();

    for dir in detect_portmaster_dirs(games_dir) {
        applied_dirs.push(apply_adaptation_to_dir(&dir, &clean, &font_candidates));
    }

    let emmc_gcdb = Path::new(EMMC_PORTMASTER_CONFIG_DIR).join("gamecontrollerdb.txt");
    let emmc_gcdb_patched = if Path::new(EMMC_PORTMASTER_CONFIG_DIR).is_dir() {
        let raw = fs::read_to_string(&emmc_gcdb).unwrap_or_default();
        let patched = upsert_gamecontrollerdb(&raw, clean.swap_ab);
        if patched != raw {
            fs::write(&emmc_gcdb, patched).is_ok()
        } else {
            emmc_gcdb.is_file()
        }
    } else {
        false
    };

    PortMasterApplyReport {
        applied_dirs,
        emmc_gcdb_patched,
        ab_mapping: ab_mapping_label(clean.swap_ab).to_string(),
        sdl_gamecontrollerconfig: rk3562_gamecontroller_line(clean.swap_ab).to_string(),
    }
}

/// Applies Pocket AIS adaptation across all default PortMaster directories and eMMC config dir.
pub fn apply_portmaster_adaptation(cfg: &PortMasterConfig) -> PortMasterApplyReport {
    apply_portmaster_adaptation_in(cfg, None)
}

pub fn ab_mapping_label(swap_ab: bool) -> &'static str {
    if swap_ab {
        "Xbox 模式 (B 确认 / A 返回)"
    } else {
        "统一模式 (A 确认 / B 返回，与 FluxUI 一致)"
    }
}

pub fn inspect_portmaster_status_in(
    cfg: &PortMasterConfig,
    games_dir: Option<&Path>,
) -> PortMasterStatus {
    let clean = cfg.clone().sanitized();
    let dirs = detect_portmaster_dirs(games_dir);
    let mut detected_dirs = Vec::with_capacity(dirs.len());
    let mut theme_installed = false;
    let mut runtime_set: HashSet<String> = HashSet::new();
    let mut runtimes = Vec::new();

    for dir in dirs {
        detected_dirs.push(dir.to_string_lossy().into_owned());
        if dir
            .join("themes")
            .join(POCKET_AIS_THEME_ID)
            .join("theme.json")
            .is_file()
        {
            theme_installed = true;
        }
        for rt in list_installed_runtimes(&dir) {
            if runtime_set.insert(rt.to_ascii_lowercase()) {
                runtimes.push(rt);
            }
        }
    }
    runtimes.sort_by(|a, b| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()));

    let offline_zip = detect_offline_portmaster_zip();
    let offline_available = offline_zip.is_some()
        || Path::new(crate::launcher::EMMC_BRIDGE_BIN).is_file();

    PortMasterStatus {
        installed: !detected_dirs.is_empty(),
        ab_mapping_label: ab_mapping_label(clean.swap_ab).to_string(),
        sdl_gamecontrollerconfig: rk3562_gamecontroller_line(clean.swap_ab).to_string(),
        config: clean,
        detected_dirs,
        runtimes,
        theme_installed,
        release_zip_url: PORTMASTER_RELEASE_ZIP_URL,
        offline_zip_path: offline_zip.map(|p| p.to_string_lossy().into_owned()),
        offline_available,
        supported_languages: SUPPORTED_LANGUAGES.to_vec(),
    }
}

pub fn inspect_portmaster_status(cfg: &PortMasterConfig) -> PortMasterStatus {
    inspect_portmaster_status_in(cfg, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_device_info_to_1024x768_4_3_geometry() {
        let raw = "\
# get current resolution
RESOLUTION=$(\"$SCRIPT_DIR/sdl_resolution.$DEVICE_ARCH\" 2> /dev/null | grep -a 'Current' | awk -F ': ' '{print $2}')
DISPLAY_WIDTH=640
DISPLAY_HEIGHT=480
ASPECT_X=16
ASPECT_Y=9
unset SCRIPT_DIR
";
        let patched = patch_device_info(raw);
        assert!(patched.contains("RESOLUTION=\"1024x768\""));
        assert!(!patched.contains("sdl_resolution."));
        assert!(patched.contains("DISPLAY_WIDTH=1024"));
        assert!(patched.contains("DISPLAY_HEIGHT=768"));
        assert!(patched.contains("ASPECT_X=4"));
        assert!(patched.contains("ASPECT_Y=3"));
        assert!(patched.contains("ANALOG_STICKS=2"));
        assert!(patched.contains("unset SCRIPT_DIR"));
    }

    #[test]
    fn upserts_rk3562_gamecontrollerdb_with_unified_or_swapped_ab() {
        let raw = "# GameControllerDB\n1900a4dd726b333536322d6a6f797300,rk3562-joystick,a:b0,b:b1,platform:Linux,\n";
        let unified = upsert_gamecontrollerdb(raw, false);
        assert!(unified.contains("a:b1,b:b0,x:b2,y:b3"));
        assert!(!unified.contains("a:b0,b:b1"));

        let swapped = upsert_gamecontrollerdb(&unified, true);
        assert!(swapped.contains("a:b0,b:b1,x:b3,y:b2"));
        assert!(!swapped.contains("a:b1,b:b0"));

        // Appends cleanly when missing
        let appended = upsert_gamecontrollerdb("# Empty DB\n", false);
        assert!(appended.contains(RK3562_JOYSTICK_GUID));
        assert!(appended.contains("a:b1,b:b0"));
    }

    #[test]
    fn generates_valid_seven_screen_pocket_ais_theme_json() {
        let cfg = PortMasterConfig {
            font_scale: 1.6,
            line_height_scale: 1.22,
            color_scheme: "Day".to_string(),
            swap_ab: false,
            ..Default::default()
        };
        let raw = build_pocket_ais_theme_json(&cfg, None);
        let v: Value = serde_json::from_str(&raw).expect("valid theme.json");

        for screen in [
            "main_menu",
            "option_menu",
            "ports_list",
            "port_info",
            "filter_list",
            "message_window",
            "message_box",
        ] {
            assert!(v.get(screen).is_some(), "missing required screen {screen}");
        }
        assert_eq!(v["#info"]["default-scheme"], "Day");
        assert_eq!(v["#base"]["font-override[zh_CN]"], "NotoSansSC-Regular.ttf");
        assert_eq!(v["#override"]["_A"], "[A]");
        assert_eq!(v["#override"]["_B"], "[B]");
        let scale = v["#base"]["font-scale[1024x768]"].as_f64().unwrap();
        assert!((scale - 1.6).abs() < 0.01);
    }

    #[test]
    fn patches_portmaster_config_json_nondestructively() {
        let existing = r#"{
  "sound": false,
  "sources": ["official", "custom"]
}"#;
        let cfg = PortMasterConfig {
            language: "zh_CN".to_string(),
            color_scheme: "Night".to_string(),
            use_pocket_ais_theme: true,
            ..Default::default()
        };
        let patched = patch_portmaster_config_json(existing, &cfg);
        let v: Value = serde_json::from_str(&patched).unwrap();
        assert_eq!(v["sound"], false);
        assert_eq!(v["sources"][1], "custom");
        assert_eq!(v["theme"], POCKET_AIS_THEME_ID);
        assert_eq!(v["color_scheme"], "Night");
        assert_eq!(v["language"], "zh_CN");
    }

    #[test]
    fn applies_full_adaptation_with_cjk_fallback_font_to_temp_dir() {
        let root = std::env::temp_dir().join(format!("fluxui_pm_adapt_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let pm_dir = root.join("PortMaster");
        fs::create_dir_all(&pm_dir).unwrap();
        fs::write(
            pm_dir.join("device_info.txt"),
            "RESOLUTION=$(sdl_resolution.aarch64)\n",
        )
        .unwrap();
        fs::write(pm_dir.join("gamecontrollerdb.txt"), "# db\n").unwrap();

        let fake_font = root.join("boot-cjk.ttc");
        fs::write(&fake_font, b"FAKE_TTC_FONT_DATA").unwrap();

        let cfg = PortMasterConfig::default();
        let report = apply_adaptation_to_dir(&pm_dir, &cfg, &[fake_font.as_path()]);
        assert!(report.device_info_patched);
        assert!(report.gamecontrollerdb_patched);
        assert!(report.theme_installed);
        assert!(report.config_json_patched);
        assert!(pm_dir
            .join("themes")
            .join(POCKET_AIS_THEME_ID)
            .join("cjk-fallback.ttc")
            .is_file());

        let theme_raw = fs::read_to_string(
            pm_dir
                .join("themes")
                .join(POCKET_AIS_THEME_ID)
                .join("theme.json"),
        )
        .unwrap();
        assert!(theme_raw.contains("cjk-fallback.ttc"));

        let cfg_raw = fs::read_to_string(pm_dir.join("config/config.json")).unwrap();
        assert!(cfg_raw.contains(POCKET_AIS_THEME_ID));
        assert!(cfg_raw.contains("zh_CN"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolves_official_direct_zip_and_mirror_prefix_urls() {
        assert_eq!(
            resolve_portmaster_download_url(None).unwrap(),
            PORTMASTER_RELEASE_ZIP_URL
        );
        assert_eq!(
            resolve_portmaster_download_url(Some("   ")).unwrap(),
            PORTMASTER_RELEASE_ZIP_URL
        );
        assert_eq!(
            resolve_portmaster_download_url(Some("http://192.168.1.10/PortMaster.zip")).unwrap(),
            "http://192.168.1.10/PortMaster.zip"
        );
        assert_eq!(
            resolve_portmaster_download_url(Some("https://mirror.example.com/")).unwrap(),
            format!("https://mirror.example.com/{PORTMASTER_RELEASE_ZIP_URL}")
        );
        assert_eq!(
            resolve_portmaster_download_url(Some("https://mirror.example.com")).unwrap(),
            format!("https://mirror.example.com/{PORTMASTER_RELEASE_ZIP_URL}")
        );
        assert!(resolve_portmaster_download_url(Some("ftp://bad.host/PortMaster.zip")).is_err());
        assert!(resolve_portmaster_download_url(Some("https://bad host/PortMaster.zip")).is_err());
    }

    #[test]
    fn detects_portmaster_installation_and_runtimes_under_games_dir() {
        let root = std::env::temp_dir().join(format!("fluxui_pm_detect_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let games = root.join("Games");
        fs::create_dir_all(&games).unwrap();

        assert_eq!(preferred_portmaster_ports_dir(&games), games.join("Ports"));

        // Empty PortMaster folder is NOT considered valid.
        let pm_dir = games.join("ports").join("PortMaster");
        fs::create_dir_all(&pm_dir).unwrap();
        assert_eq!(preferred_portmaster_ports_dir(&games), games.join("ports"));
        assert!(!is_valid_portmaster_dir(&pm_dir));

        // Adding control.txt + a runtime marks it installed.
        fs::write(pm_dir.join("control.txt"), "# control\n").unwrap();
        fs::create_dir_all(pm_dir.join("runtimes").join("love_11.5")).unwrap();
        fs::write(pm_dir.join("runtimes").join(".gitkeep"), "").unwrap();

        assert!(is_valid_portmaster_dir(&pm_dir));
        assert!(is_portmaster_installed(Some(&games)));

        let st = inspect_portmaster_status_in(&PortMasterConfig::default(), Some(&games));
        assert!(st.installed);
        assert!(st.detected_dirs.iter().any(|d| d.ends_with("PortMaster")));
        assert_eq!(st.runtimes, vec!["love_11.5".to_string()]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn config_roundtrip_and_sanitization() {
        let root = std::env::temp_dir().join(format!("fluxui_pm_cfg_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let path = root.join("portmaster.toml");
        let cfg = PortMasterConfig {
            enabled: true,
            swap_ab: true,
            language: "invalid_lang".to_string(),
            font_scale: 9.9,
            line_height_scale: 0.2,
            use_pocket_ais_theme: true,
            color_scheme: "unknown".to_string(),
            download_source: "  https://mirror.example.com/  ".to_string(),
        };
        cfg.save(&path).unwrap();
        let loaded = PortMasterConfig::load(&path);
        assert!(loaded.swap_ab);
        assert_eq!(loaded.language, "zh_CN");
        assert!((loaded.font_scale - 2.2).abs() < 0.01);
        assert!((loaded.line_height_scale - 1.0).abs() < 0.01);
        assert_eq!(loaded.color_scheme, "Night");
        assert_eq!(loaded.download_source, "https://mirror.example.com/");

        let _ = fs::remove_dir_all(&root);
    }
}
