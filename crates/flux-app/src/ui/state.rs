//! UI application state, category tabs, non-blocking LED pulse state machine,
//! and deterministic snapshot library builder.

use crate::canvas::{Canvas, DecodedImage, load_png};
use flux_core::{GameEntry, PlatformCatalog, PlatformCategory, PlatformDef, PlatformLibrary, scan_library};
use flux_led::LedClient;
use flux_mod::{LoadedTheme, ThemeScheme, discover_themes};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CategoryTab {
    All,
    Handheld,
    CartConsole,
    DiscConsole,
    ArcadePorts,
}

impl CategoryTab {
    pub const ALL: [CategoryTab; 5] = [
        CategoryTab::All,
        CategoryTab::Handheld,
        CategoryTab::CartConsole,
        CategoryTab::DiscConsole,
        CategoryTab::ArcadePorts,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Handheld => "掌机",
            Self::CartConsole => "卡带",
            Self::DiscConsole => "光盘",
            Self::ArcadePorts => "街机与移植",
        }
    }

    pub fn matches(self, cat: PlatformCategory) -> bool {
        match self {
            Self::All => true,
            Self::Handheld => cat == PlatformCategory::Handheld,
            Self::CartConsole => cat == PlatformCategory::CartConsole,
            Self::DiscConsole => cat == PlatformCategory::DiscConsole,
            Self::ArcadePorts => cat == PlatformCategory::ArcadePorts,
        }
    }
}

/// Non-blocking 70ms brightness pulse when switching between platforms sharing an LED color.
pub struct LedPulseState {
    last_led: String,
    pulse_until: Option<Instant>,
}

impl LedPulseState {
    pub fn new(led: &LedClient, initial_color: &str) -> Self {
        led.mode(initial_color);
        Self {
            last_led: initial_color.to_string(),
            pulse_until: None,
        }
    }

    pub fn set_color(&mut self, led: &LedClient, color: &str) {
        if color == self.last_led.as_str() {
            led.brightness(1);
            self.pulse_until = Some(Instant::now() + Duration::from_millis(70));
        } else {
            if self.pulse_until.take().is_some() {
                led.brightness(4);
            }
            led.mode(color);
            self.last_led.clear();
            self.last_led.push_str(color);
        }
    }

    pub fn tick(&mut self, led: &LedClient) {
        if let Some(deadline) = self.pulse_until {
            if Instant::now() >= deadline {
                led.brightness(4);
                self.pulse_until = None;
            }
        }
    }
}

pub struct AppState {
    pub catalog: PlatformCatalog,
    pub libraries: Vec<PlatformLibrary>,
    pub games_dir: PathBuf,
    pub themes: Vec<LoadedTheme>,
    pub theme_idx: usize,
    pub cat_idx: usize,
    pub platform_idx: usize,
    pub game_idx: usize,
    pub show_grid: bool,
    pub grid_idx: usize,
    pub cover_cache: HashMap<PathBuf, Option<DecodedImage>>,
    pub bg_image: Option<DecodedImage>,
    pub status_msg: Option<(String, Instant)>,
    pub cursor_y_anim: f32,
    pub cover_fade: f32,
}

impl AppState {
    pub fn new(catalog: PlatformCatalog, games_dir: PathBuf) -> Self {
        let libraries = scan_library(&catalog, &games_dir);
        let pkg_dir = std::env::var("BASEOS_PACKAGE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        let themes = discover_themes(&pkg_dir.join("themes"), &pkg_dir.join("mods"));
        Self {
            catalog,
            libraries,
            games_dir,
            themes,
            theme_idx: 0,
            cat_idx: 0,
            platform_idx: 0,
            game_idx: 0,
            show_grid: false,
            grid_idx: 0,
            cover_cache: HashMap::new(),
            bg_image: None,
            status_msg: None,
            cursor_y_anim: 0.0,
            cover_fade: 1.0,
        }
    }

    /// Build deterministic mock libraries for `--dump-frame` when no SD card ROMs exist.
    pub fn new_for_snapshot(catalog: PlatformCatalog) -> Self {
        let themes = vec![
            LoadedTheme::builtin(ThemeScheme::editorial_dark()),
            LoadedTheme::builtin(ThemeScheme::editorial_paper()),
        ];

        let pick = |id: &str| -> Option<PlatformDef> {
            catalog.platforms.iter().find(|p| p.id == id).cloned()
        };

        let mut libraries = Vec::new();
        if let Some(p) = pick("gba") {
            libraries.push(PlatformLibrary {
                platform: p,
                games: vec![
                    GameEntry {
                        id: "gba-aria".into(),
                        title: "恶魔城：晓月圆舞曲 (中文典藏版)".into(),
                        rom_path: PathBuf::from("/mnt/sdcard/Games/GBA/Castlevania - Aria of Sorrow (CN).gba"),
                        cover_path: None,
                        disc_paths: vec![],
                    },
                    GameEntry {
                        id: "gba-emerald".into(),
                        title: "精灵宝可梦 绿宝石 · 究极红宝石特别复刻合集版".into(),
                        rom_path: PathBuf::from("/mnt/sdcard/Games/GBA/Pokemon Emerald.gba"),
                        cover_path: None,
                        disc_paths: vec![],
                    },
                    GameEntry {
                        id: "gba-aw2".into(),
                        title: "高级战争 2：黑洞的崛起".into(),
                        rom_path: PathBuf::from("/mnt/sdcard/Games/GBA/Advance Wars 2.gba"),
                        cover_path: None,
                        disc_paths: vec![],
                    },
                    GameEntry {
                        id: "gba-metroid".into(),
                        title: "银河战士：零点任务".into(),
                        rom_path: PathBuf::from("/mnt/sdcard/Games/GBA/Metroid Zero Mission.gba"),
                        cover_path: None,
                        disc_paths: vec![],
                    },
                    GameEntry {
                        id: "gba-goldensun".into(),
                        title: "黄金太阳：开启的封印".into(),
                        rom_path: PathBuf::from("/mnt/sdcard/Games/GBA/Golden Sun.gba"),
                        cover_path: None,
                        disc_paths: vec![],
                    },
                ],
            });
        }
        if let Some(p) = pick("ps1") {
            libraries.push(PlatformLibrary {
                platform: p,
                games: vec![GameEntry {
                    id: "ps-ff7".into(),
                    title: "最终幻想 VII 国际版".into(),
                    rom_path: PathBuf::from("/mnt/sdcard/Games/PS/Final Fantasy VII.m3u"),
                    cover_path: None,
                    disc_paths: vec![
                        PathBuf::from("/mnt/sdcard/Games/PS/FF7_Disc1.chd"),
                        PathBuf::from("/mnt/sdcard/Games/PS/FF7_Disc2.chd"),
                        PathBuf::from("/mnt/sdcard/Games/PS/FF7_Disc3.chd"),
                    ],
                }],
            });
        }
        if let Some(p) = pick("neogeo") {
            libraries.push(PlatformLibrary {
                platform: p,
                games: vec![GameEntry {
                    id: "neogeo-mslug3".into(),
                    title: "合金弹头 3 (Metal Slug 3)".into(),
                    rom_path: PathBuf::from("/mnt/sdcard/Games/NEOGEO/mslug3.zip"),
                    cover_path: None,
                    disc_paths: vec![],
                }],
            });
        }

        Self {
            catalog,
            libraries,
            games_dir: PathBuf::from("/mnt/sdcard/Games"),
            themes,
            theme_idx: 0,
            cat_idx: 0,
            platform_idx: 0,
            game_idx: 0,
            show_grid: false,
            grid_idx: 0,
            cover_cache: HashMap::new(),
            bg_image: None,
            status_msg: None,
            cursor_y_anim: 0.0,
            cover_fade: 1.0,
        }
    }

    pub fn theme(&self) -> &ThemeScheme {
        &self.themes[self.theme_idx].scheme
    }

    pub fn apply_theme_assets(&mut self, canvas: &mut Canvas) {
        let loaded = &self.themes[self.theme_idx];
        let font_path = loaded.resolved_font_path();
        canvas.set_custom_font(font_path.as_deref());
        self.bg_image = loaded
            .resolved_background_path()
            .and_then(|p| load_png(&p));
    }

    pub fn set_toast(&mut self, msg: impl Into<String>) {
        self.status_msg = Some((msg.into(), Instant::now() + Duration::from_millis(1800)));
    }

    pub fn current_category(&self) -> CategoryTab {
        CategoryTab::ALL[self.cat_idx]
    }

    pub fn filtered_libraries(&self) -> Vec<&PlatformLibrary> {
        let cat = self.current_category();
        self.libraries
            .iter()
            .filter(|lib| cat.matches(lib.platform.category))
            .collect()
    }

    pub fn grid_platforms(&self) -> Vec<&PlatformDef> {
        if self.libraries.is_empty() {
            self.catalog.platforms.iter().collect()
        } else {
            self.libraries.iter().map(|l| &l.platform).collect()
        }
    }

    pub fn active_library(&self) -> Option<&PlatformLibrary> {
        let list = self.filtered_libraries();
        list.get(self.platform_idx).copied()
    }

    pub fn active_platform_color(&self) -> (&str, &str) {
        if let Some(lib) = self.active_library() {
            (&lib.platform.theme_color, &lib.platform.led_color)
        } else {
            (&self.theme().accent_color, "cyan")
        }
    }

    pub fn get_cover(&mut self, path: &Path) -> Option<&DecodedImage> {
        if !self.cover_cache.contains_key(path) {
            self.cover_cache.insert(path.to_path_buf(), load_png(path));
        }
        self.cover_cache.get(path).and_then(|o| o.as_ref())
    }
}

pub fn visible_window(total: usize, selected: usize, visible: usize) -> (usize, usize) {
    if total == 0 || visible == 0 {
        return (0, 0);
    }
    let half = visible / 2;
    let mut start = selected.saturating_sub(half);
    if start + visible > total {
        start = total.saturating_sub(visible);
    }
    let end = (start + visible).min(total);
    (start, end)
}

pub fn visible_selected_row(state: &AppState) -> usize {
    let visible = state.theme().visible_rows.clamp(5, 12);
    if let Some(lib) = state.active_library() {
        let (start, _) = visible_window(lib.games.len(), state.game_idx, visible);
        state.game_idx.saturating_sub(start)
    } else {
        0
    }
}
