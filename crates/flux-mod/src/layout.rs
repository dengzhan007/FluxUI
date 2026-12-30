//! Declarative free-layout theme engine (`layout.toml`) for FluxUI.
//!
//! Allows theme authors to build completely custom main UIs by declaring arbitrary
//! z-ordered elements (`wallpaper`, `rect`, `image`, `text`, `category_bar`,
//! `status_bar`, `game_list` [vertical / grid / carousel], `media_stage`,
//! `platform_icon`, `spec_plate`, `key_hints`, `suspended_pill`) with free
//! `[x, y, w, h]` coordinates, color tokens, and dynamic template variables.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Component, Path};

pub const DEFAULT_BASE_WIDTH: u32 = 1024;
pub const DEFAULT_BASE_HEIGHT: u32 = 768;

fn default_base_width() -> u32 {
    DEFAULT_BASE_WIDTH
}

fn default_base_height() -> u32 {
    DEFAULT_BASE_HEIGHT
}

fn default_true() -> bool {
    true
}

fn default_alpha() -> f32 {
    1.0
}

fn default_visible_rows() -> usize {
    6
}

fn default_grid_cols() -> usize {
    4
}

fn default_grid_rows() -> usize {
    2
}

fn default_gap() -> i32 {
    16
}

fn default_font_size() -> u16 {
    24
}

fn default_max_lines() -> usize {
    1
}

/// Top-level declarative layout document (`layout.toml` or `[layout]` inside `scheme.toml`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeLayout {
    /// Layout schema version (currently `1`).
    pub version: u32,
    /// Reference coordinate space width (defaults to `1024`).
    #[serde(default = "default_base_width")]
    pub base_width: u32,
    /// Reference coordinate space height (defaults to `768`).
    #[serde(default = "default_base_height")]
    pub base_height: u32,
    /// Whether to draw the theme's ambient radial accent glows over the base background.
    #[serde(default = "default_true")]
    pub ambient_glow: bool,
    /// Optional layout-level `[motion]` override (takes precedence over `scheme.toml` `[motion]`).
    #[serde(default)]
    pub motion: Option<ThemeMotion>,
    /// Optional layout-level `[background]` override (takes precedence over `scheme.toml` `[background]`).
    #[serde(default)]
    pub background: Option<ThemeBackground>,
    /// Ordered list of declarative UI elements; sorted stably by `z_index` at render time.
    #[serde(default)]
    pub elements: Vec<LayoutElement>,
}

impl Default for ThemeLayout {
    fn default() -> Self {
        Self {
            version: 1,
            base_width: DEFAULT_BASE_WIDTH,
            base_height: DEFAULT_BASE_HEIGHT,
            ambient_glow: true,
            motion: None,
            background: None,
            elements: Vec::new(),
        }
    }
}

fn default_bg_speed() -> f32 {
    1.0
}

fn default_bg_intensity() -> f32 {
    0.75
}

/// Built-in lightweight GLES2 dynamic background shader presets (Phase 3 Full-Element Theme).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BgShaderPreset {
    /// Disabled (zero GPU/CPU overhead; uses static gradient/wallpaper or animated image).
    #[default]
    None,
    /// Flowing multi-band northern lights curtains.
    Aurora,
    /// Retro synthwave perspective horizon grid.
    Grid,
    /// 3-layer parallax twinkling starfield.
    Starfield,
    /// Layered smooth sine-ribbon waves with accent rim highlights.
    Waves,
    /// Subtle phosphor scanline + rolling sync bar + vignette ambient glow.
    Crt,
}

impl BgShaderPreset {
    pub const fn as_uniform_id(self) -> i32 {
        match self {
            Self::None => 0,
            Self::Aurora => 1,
            Self::Grid => 2,
            Self::Starfield => 3,
            Self::Waves => 4,
            Self::Crt => 5,
        }
    }

    pub const fn is_active(self) -> bool {
        !matches!(self, Self::None)
    }

    pub const ALL: [Self; 6] = [
        Self::Aurora,
        Self::Waves,
        Self::Starfield,
        Self::Grid,
        Self::Crt,
        Self::None,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "关闭 (静态)",
            Self::Aurora => "极光 · 随平台变色",
            Self::Waves => "丝带波浪",
            Self::Starfield => "视差星空",
            Self::Grid => "合成波网格",
            Self::Crt => "复古 CRT",
        }
    }

    pub fn cycle(self, dir: i32) -> Self {
        let len = Self::ALL.len() as i32;
        let idx = Self::ALL.iter().position(|&p| p == self).unwrap_or(0) as i32;
        let next = (idx + dir).rem_euclid(len) as usize;
        Self::ALL[next]
    }
}

/// Dynamic background configuration (`[background]` in `scheme.toml` or `layout.toml`).
///
/// Supports either a lightweight GPU GLES2 shader preset (`shader = "aurora" | "grid" |
/// "starfield" | "waves" | "crt"`) or a low-FPS animated image (`animated_image = "assets/bg.gif"`
/// / APNG `"assets/bg.png"`). Both respect `AnimationSpeed::Off` (0% idle CPU).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeBackground {
    pub shader: BgShaderPreset,
    /// Animation speed multiplier in `0.1..=4.0` (default `1.0`).
    #[serde(default = "default_bg_speed")]
    pub speed: f32,
    /// Shader visual intensity in `0.0..=1.0` (default `0.75`).
    #[serde(default = "default_bg_intensity")]
    pub intensity: f32,
    /// Optional primary shader color (`#RRGGBB`, defaults to theme `bg_top`).
    pub color_a: Option<String>,
    /// Optional secondary shader color (`#RRGGBB`, defaults to theme `bg_bottom`).
    pub color_b: Option<String>,
    /// Optional target FPS cap (`1..=60`; default `60` for GLES2 shaders, `15` for GIF/APNG).
    pub fps: Option<u8>,
    /// Optional relative path to an animated GIF or APNG background inside the theme directory.
    pub animated_image: Option<String>,
    /// Optional darkening veil opacity `0.0..=0.9` applied over animated image backgrounds (default `0.35`).
    pub dim: Option<f32>,
}

impl Default for ThemeBackground {
    fn default() -> Self {
        Self {
            shader: BgShaderPreset::None,
            speed: default_bg_speed(),
            intensity: default_bg_intensity(),
            color_a: None,
            color_b: None,
            fps: None,
            animated_image: None,
            dim: None,
        }
    }
}

impl ThemeBackground {
    pub fn effective_speed(&self) -> f32 {
        self.speed.clamp(0.1, 4.0)
    }

    pub fn effective_intensity(&self) -> f32 {
        self.intensity.clamp(0.0, 1.0)
    }

    pub fn effective_shader_fps(&self) -> u8 {
        self.fps.unwrap_or(60).clamp(1, 60)
    }

    pub fn effective_anim_image_fps(&self) -> u8 {
        self.fps.unwrap_or(15).clamp(1, 30)
    }

    pub fn effective_dim(&self) -> f32 {
        self.dim.unwrap_or(0.35).clamp(0.0, 0.9)
    }

    pub fn is_dynamic(&self) -> bool {
        self.shader.is_active()
            || self
                .animated_image
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
    }
}

impl ThemeLayout {
    pub fn load_file(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed to read layout {}: {e}", path.display()))?;
        toml::from_str::<Self>(&raw)
            .map_err(|e| format!("failed to parse layout {}: {e}", path.display()))
    }

    /// Return element indices sorted stably by `z_index` ascending.
    pub fn sorted_element_indices(&self) -> Vec<usize> {
        let mut indices: Vec<usize> = (0..self.elements.len()).collect();
        indices.sort_by_key(|&i| self.elements[i].z_index);
        indices
    }

    /// Return the `ListStyle` of the primary visible `GameList` element, if declared.
    pub fn primary_list_style(&self) -> Option<ListStyle> {
        self.elements.iter().find_map(|el| {
            if el.visible && el.kind == ElementKind::GameList {
                Some(el.list_style)
            } else {
                None
            }
        })
    }

    /// Find the effective `visible_rows` / cell window size from the primary `GameList` element,
    /// if declared, so scroll window helpers stay synchronized with the theme layout.
    pub fn primary_list_window_size(&self) -> Option<usize> {
        self.elements.iter().find_map(|el| {
            if !el.visible || el.kind != ElementKind::GameList {
                return None;
            }
            match el.list_style {
                ListStyle::Vertical => Some(el.visible_rows.clamp(2, 12)),
                ListStyle::Grid => {
                    let cols = el.columns.clamp(2, 6);
                    let rows = el.rows.clamp(1, 4);
                    Some(cols * rows)
                }
                ListStyle::Carousel => Some(el.visible_rows.clamp(3, 7)),
            }
        })
    }

    /// Built-in showcase free-layout theme: full-bleed CoverFlow carousel with
    /// floating top navigation and bottom editorial metadata dock — built 100%
    /// declaratively with zero hardcoded layout branches.
    pub fn cover_gallery_preset() -> Self {
        Self {
            version: 1,
            base_width: DEFAULT_BASE_WIDTH,
            base_height: DEFAULT_BASE_HEIGHT,
            ambient_glow: true,
            motion: None,
            background: None,
            elements: vec![
                // 1. Full-bleed wallpaper backdrop
                LayoutElement {
                    id: Some("bg-wallpaper".into()),
                    kind: ElementKind::Wallpaper,
                    rect: LayoutRect::new(0, 0, 1024, 768),
                    z_index: 0,
                    dim: Some(0.58),
                    ..LayoutElement::default()
                },
                // 2. Top readability scrim
                LayoutElement {
                    id: Some("top-scrim".into()),
                    kind: ElementKind::Rect,
                    rect: LayoutRect::new(0, 0, 1024, 68),
                    z_index: 10,
                    fill: Some("#080B12".into()),
                    alpha: 0.72,
                    ..LayoutElement::default()
                },
                // 3. Top category bar (left) & status cluster (right)
                LayoutElement {
                    id: Some("cat-bar".into()),
                    kind: ElementKind::CategoryBar,
                    rect: LayoutRect::new(20, 6, 700, 48),
                    z_index: 20,
                    font_size: Some(24),
                    show_brand: true,
                    category_highlight: CategoryHighlightStyle::Underline,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("status-bar".into()),
                    kind: ElementKind::StatusBar,
                    rect: LayoutRect::new(720, 6, 280, 48),
                    z_index: 20,
                    font_size: Some(21),
                    ..LayoutElement::default()
                },
                // 4. Platform icon + platform title + counter header
                LayoutElement {
                    id: Some("plat-icon".into()),
                    kind: ElementKind::PlatformIcon,
                    rect: LayoutRect::new(36, 82, 48, 48),
                    z_index: 25,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("plat-title".into()),
                    kind: ElementKind::Text,
                    rect: LayoutRect::new(98, 82, 640, 42),
                    z_index: 25,
                    text: Some("{platform_name}".into()),
                    font_size: Some(34),
                    color: Some("text".into()),
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("plat-counter".into()),
                    kind: ElementKind::Text,
                    rect: LayoutRect::new(740, 92, 248, 30),
                    z_index: 25,
                    text: Some("{game_index} / {game_count}  ·  {platform_upper}".into()),
                    font_size: Some(20),
                    align: TextAlign::Right,
                    color: Some("muted".into()),
                    ..LayoutElement::default()
                },
                // 5. Centerpiece horizontal cover carousel
                LayoutElement {
                    id: Some("cover-carousel".into()),
                    kind: ElementKind::GameList,
                    rect: LayoutRect::new(24, 146, 976, 374),
                    z_index: 30,
                    list_style: ListStyle::Carousel,
                    visible_rows: 5,
                    gap: 20,
                    radius: 16,
                    font_size: Some(20),
                    selected_font_size: Some(24),
                    selection_style: SelectionStyle::Outline,
                    show_stars: true,
                    show_badges: true,
                    ..LayoutElement::default()
                },
                // 6. Floating bottom game info dock
                LayoutElement {
                    id: Some("dock-panel".into()),
                    kind: ElementKind::Rect,
                    rect: LayoutRect::new(36, 536, 952, 152),
                    z_index: 35,
                    fill: Some("card".into()),
                    stroke: Some("hairline".into()),
                    radius: 18,
                    alpha: 0.88,
                    shadow: true,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("dock-accent".into()),
                    kind: ElementKind::Rect,
                    rect: LayoutRect::new(36, 558, 5, 108),
                    z_index: 36,
                    fill: Some("accent".into()),
                    radius: 3,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("game-title".into()),
                    kind: ElementKind::Text,
                    rect: LayoutRect::new(60, 550, 520, 44),
                    z_index: 40,
                    text: Some("{game_title}".into()),
                    font_size: Some(30),
                    color: Some("text".into()),
                    marquee: true,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("game-hw-spec".into()),
                    kind: ElementKind::Text,
                    rect: LayoutRect::new(60, 602, 520, 28),
                    z_index: 40,
                    text: Some("{platform_spec}".into()),
                    font_size: Some(18),
                    color: Some("muted".into()),
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("game-folder-hint".into()),
                    kind: ElementKind::Text,
                    rect: LayoutRect::new(60, 638, 520, 28),
                    z_index: 40,
                    text: Some("核心: {game_core}   ·   游玩: {play_time} ({play_count} 次)".into()),
                    font_size: Some(19),
                    color: Some("accent".into()),
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("spec-plate".into()),
                    kind: ElementKind::SpecPlate,
                    rect: LayoutRect::new(596, 558, 376, 114),
                    z_index: 40,
                    show_hardware_spec: false,
                    show_backdrop: false,
                    ..LayoutElement::default()
                },
                // 7. Bottom keycap bar & suspended game pill
                LayoutElement {
                    id: Some("bottom-scrim".into()),
                    kind: ElementKind::Rect,
                    rect: LayoutRect::new(0, 704, 1024, 64),
                    z_index: 45,
                    fill: Some("#080B12".into()),
                    alpha: 0.72,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("key-hints".into()),
                    kind: ElementKind::KeyHints,
                    rect: LayoutRect::new(28, 708, 700, 56),
                    z_index: 50,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("suspended-pill".into()),
                    kind: ElementKind::SuspendedPill,
                    rect: LayoutRect::new(724, 718, 272, 40),
                    z_index: 50,
                    ..LayoutElement::default()
                },
            ],
        }
    }

    /// Built-in anti-slop architectural folio theme (`unslop`), informed by
    /// Damir Sokolovsky's `heydamir/unslop` (CC BY 4.0, https://github.com/heydamir/unslop):
    /// single warm neutral ramp, strict 4px grid, nested radii (`16 = 4 + 12`),
    /// zero ambient glow/shader noise, CJK-friendly line heights, and single ease-out curve.
    pub fn unslop_preset() -> Self {
        Self {
            version: 1,
            base_width: DEFAULT_BASE_WIDTH,
            base_height: DEFAULT_BASE_HEIGHT,
            ambient_glow: false,
            motion: Some(ThemeMotion {
                page_transition: PageTransitionKind::Fade,
                easing: EasingCurve::EaseOut,
                duration_ms: Some(180),
                cursor_glide: CursorGlideMode::Smooth,
                launch_transition: LaunchTransitionPref::Auto,
            }),
            background: Some(ThemeBackground {
                shader: BgShaderPreset::None,
                ..ThemeBackground::default()
            }),
            elements: vec![
                // 1. Top navigation plate + hairline + accent registration mark
                LayoutElement {
                    id: Some("top-plate".into()),
                    kind: ElementKind::Rect,
                    rect: LayoutRect::new(0, 0, 1024, 60),
                    z_index: 5,
                    fill: Some("#12110F".into()),
                    alpha: 0.96,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("top-rule".into()),
                    kind: ElementKind::Rect,
                    rect: LayoutRect::new(32, 60, 960, 1),
                    z_index: 6,
                    fill: Some("divider".into()),
                    alpha: 1.0,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("top-mark".into()),
                    kind: ElementKind::Rect,
                    rect: LayoutRect::new(32, 60, 32, 2),
                    z_index: 7,
                    fill: Some("accent".into()),
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("cat-bar".into()),
                    kind: ElementKind::CategoryBar,
                    rect: LayoutRect::new(32, 8, 680, 44),
                    z_index: 15,
                    font_size: Some(20),
                    show_brand: true,
                    category_highlight: CategoryHighlightStyle::Underline,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("status-bar".into()),
                    kind: ElementKind::StatusBar,
                    rect: LayoutRect::new(712, 8, 280, 44),
                    z_index: 15,
                    font_size: Some(18),
                    ..LayoutElement::default()
                },
                // 2. Central architectural spine dividing index and artwork stage
                LayoutElement {
                    id: Some("center-spine".into()),
                    kind: ElementKind::Rect,
                    rect: LayoutRect::new(512, 80, 1, 608),
                    z_index: 10,
                    fill: Some("divider".into()),
                    alpha: 0.92,
                    ..LayoutElement::default()
                },
                // 3. Left folio column: meta index + CJK title + divider + 7-row vertical list + colophon
                LayoutElement {
                    id: Some("folio-index".into()),
                    kind: ElementKind::Text,
                    rect: LayoutRect::new(32, 80, 380, 20),
                    z_index: 20,
                    text: Some("{platform_index} / {platform_count}  ·  {category}".into()),
                    font_size: Some(15),
                    color: Some("muted".into()),
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("plat-title".into()),
                    kind: ElementKind::Text,
                    rect: LayoutRect::new(32, 100, 412, 44),
                    z_index: 20,
                    text: Some("{platform_name}".into()),
                    font_size: Some(32),
                    color: Some("text".into()),
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("plat-icon".into()),
                    kind: ElementKind::PlatformIcon,
                    rect: LayoutRect::new(456, 92, 44, 44),
                    z_index: 20,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("header-rule".into()),
                    kind: ElementKind::Rect,
                    rect: LayoutRect::new(32, 156, 468, 1),
                    z_index: 12,
                    fill: Some("divider".into()),
                    alpha: 0.92,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("index-list".into()),
                    kind: ElementKind::GameList,
                    rect: LayoutRect::new(32, 168, 468, 448),
                    z_index: 25,
                    list_style: ListStyle::Vertical,
                    visible_rows: 7,
                    radius: 8,
                    font_size: Some(21),
                    selected_font_size: Some(24),
                    selection_style: SelectionStyle::Bar,
                    rapid_scroll_damping: true,
                    show_stars: true,
                    show_badges: true,
                    enter: Some(ElementEnterAnim {
                        kind: ElementEnterKind::Fade,
                        delay_ms: 0,
                        duration_ms: 160,
                        distance_px: 0,
                    }),
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("index-footer-rule".into()),
                    kind: ElementKind::Rect,
                    rect: LayoutRect::new(32, 632, 468, 1),
                    z_index: 12,
                    fill: Some("divider".into()),
                    alpha: 0.84,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("index-counter".into()),
                    kind: ElementKind::Text,
                    rect: LayoutRect::new(32, 648, 260, 24),
                    z_index: 20,
                    text: Some("{game_index} / {game_count}".into()),
                    font_size: Some(15),
                    color: Some("muted".into()),
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("theme-stamp".into()),
                    kind: ElementKind::Text,
                    rect: LayoutRect::new(300, 648, 200, 24),
                    z_index: 20,
                    text: Some("{theme_name}".into()),
                    font_size: Some(14),
                    color: Some("muted".into()),
                    align: TextAlign::Right,
                    ..LayoutElement::default()
                },
                // 4. Right artwork column: nested-radius mat (outer 16 = inner 4 + padding 12) + cover + caption + metrics
                LayoutElement {
                    id: Some("exhibit-mat".into()),
                    kind: ElementKind::Rect,
                    rect: LayoutRect::new(524, 80, 468, 408),
                    z_index: 12,
                    fill: Some("card".into()),
                    stroke: Some("hairline".into()),
                    radius: 16,
                    alpha: 1.0,
                    shadow: false,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("media-stage".into()),
                    kind: ElementKind::MediaStage,
                    rect: LayoutRect::new(536, 92, 444, 384),
                    z_index: 25,
                    radius: 4,
                    cover_mode: CoverMode::Auto,
                    show_suspended_badge: true,
                    enter: Some(ElementEnterAnim {
                        kind: ElementEnterKind::Fade,
                        delay_ms: 40,
                        duration_ms: 180,
                        distance_px: 0,
                    }),
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("caption-mark".into()),
                    kind: ElementKind::Rect,
                    rect: LayoutRect::new(524, 508, 28, 2),
                    z_index: 20,
                    fill: Some("accent".into()),
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("game-title".into()),
                    kind: ElementKind::Text,
                    rect: LayoutRect::new(524, 520, 468, 36),
                    z_index: 25,
                    text: Some("{game_title}".into()),
                    font_size: Some(24),
                    color: Some("text".into()),
                    marquee: true,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("game-hw-spec".into()),
                    kind: ElementKind::Text,
                    rect: LayoutRect::new(524, 560, 468, 24),
                    z_index: 25,
                    text: Some("{platform_spec}".into()),
                    font_size: Some(16),
                    color: Some("muted".into()),
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("spec-rule".into()),
                    kind: ElementKind::Rect,
                    rect: LayoutRect::new(524, 600, 468, 1),
                    z_index: 12,
                    fill: Some("divider".into()),
                    alpha: 0.84,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("spec-plate".into()),
                    kind: ElementKind::SpecPlate,
                    rect: LayoutRect::new(524, 612, 468, 76),
                    z_index: 25,
                    show_hardware_spec: false,
                    show_backdrop: false,
                    ..LayoutElement::default()
                },
                // 5. Bottom keycap footer plate + hairline
                LayoutElement {
                    id: Some("bottom-plate".into()),
                    kind: ElementKind::Rect,
                    rect: LayoutRect::new(0, 708, 1024, 60),
                    z_index: 30,
                    fill: Some("#12110F".into()),
                    alpha: 0.96,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("bottom-rule".into()),
                    kind: ElementKind::Rect,
                    rect: LayoutRect::new(32, 708, 960, 1),
                    z_index: 31,
                    fill: Some("divider".into()),
                    alpha: 1.0,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("key-hints".into()),
                    kind: ElementKind::KeyHints,
                    rect: LayoutRect::new(32, 712, 680, 52),
                    z_index: 35,
                    ..LayoutElement::default()
                },
                LayoutElement {
                    id: Some("suspended-pill".into()),
                    kind: ElementKind::SuspendedPill,
                    rect: LayoutRect::new(720, 716, 272, 44),
                    z_index: 35,
                    ..LayoutElement::default()
                },
            ],
        }
    }
}

/// `[x, y, w, h]` rectangle in the layout's reference coordinate space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RectRepr", into = "RectRepr")]
pub struct LayoutRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(untagged)]
enum RectRepr {
    Tuple([i32; 4]),
    Struct { x: i32, y: i32, w: i32, h: i32 },
}

impl From<RectRepr> for LayoutRect {
    fn from(r: RectRepr) -> Self {
        match r {
            RectRepr::Tuple([x, y, w, h]) => Self { x, y, w, h },
            RectRepr::Struct { x, y, w, h } => Self { x, y, w, h },
        }
    }
}

impl From<LayoutRect> for RectRepr {
    fn from(r: LayoutRect) -> Self {
        RectRepr::Tuple([r.x, r.y, r.w, r.h])
    }
}

impl Default for LayoutRect {
    fn default() -> Self {
        Self::new(0, 0, 100, 40)
    }
}

impl LayoutRect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// Scale this rectangle from `(base_w, base_h)` to `(target_w, target_h)`.
    pub fn scaled_to(self, base_w: u32, base_h: u32, target_w: i32, target_h: i32) -> (i32, i32, i32, i32) {
        let bw = base_w.max(1) as f32;
        let bh = base_h.max(1) as f32;
        if bw as i32 == target_w && bh as i32 == target_h {
            return (self.x, self.y, self.w.max(0), self.h.max(0));
        }
        let sx = target_w as f32 / bw;
        let sy = target_h as f32 / bh;
        (
            (self.x as f32 * sx).round() as i32,
            (self.y as f32 * sy).round() as i32,
            (self.w as f32 * sx).round().max(0.0) as i32,
            (self.h as f32 * sy).round().max(0.0) as i32,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElementKind {
    /// Wallpaper / background layer with optional dim overlay.
    Wallpaper,
    /// Solid, translucent, or gradient rectangle / card / divider.
    #[default]
    Rect,
    /// Theme image asset (PNG/JPG, supports `{platform}` placeholder in `src`).
    Image,
    /// Dynamic text label with `{variable}` interpolation.
    Text,
    /// Platform category tab bar.
    CategoryBar,
    /// Top-right style status cluster (Wi-Fi, battery, clock).
    StatusBar,
    /// Game/folder browser (`vertical` list, `grid` cover wall, or `carousel` cover flow).
    GameList,
    /// Selected game cover art / tactile cartridge-disc-arcade showcase.
    MediaStage,
    /// Active platform console PNG icon or vector media badge.
    PlatformIcon,
    /// Compact 3-column play time / play count / core + hardware spec plate.
    SpecPlate,
    /// Physical gamepad keycap hint bar.
    KeyHints,
    /// Suspended background game pill (`HOME` quick resume).
    SuspendedPill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFit {
    #[default]
    Contain,
    Cover,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GradientDir {
    #[default]
    None,
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListStyle {
    #[default]
    Vertical,
    Grid,
    Carousel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionStyle {
    #[default]
    Ribbon,
    Pill,
    Outline,
    Bar,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverMode {
    #[default]
    Auto,
    Framed,
    Raw,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CategoryHighlightStyle {
    #[default]
    Ribbon,
    Pill,
    Underline,
    Text,
}

/// One declarative UI element inside `ThemeLayout::elements`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutElement {
    /// Optional author-defined identifier for readability or debugging.
    pub id: Option<String>,
    /// Element component type (`type = "game_list"` etc. in TOML).
    #[serde(rename = "type")]
    pub kind: ElementKind,
    /// `[x, y, w, h]` or `{ x = ..., y = ..., w = ..., h = ... }` in reference space.
    pub rect: LayoutRect,
    /// Draw order (lower renders behind higher; ties preserve declaration order).
    pub z_index: i32,
    /// Toggle element visibility without removing it from TOML.
    #[serde(default = "default_true")]
    pub visible: bool,

    // --- Shared visual styling ---
    /// Fill color token (`"accent"`, `"bg"`, `"card"`, `"surface"`, `"text"`, `"muted"`,
    /// `"divider"`, `"badge"`, `"platform"`, `"hairline"`) or `#RRGGBB` / `#AARRGGBB`.
    pub fill: Option<String>,
    /// Optional secondary gradient target color (for `rect` with `gradient_dir != none`).
    pub gradient_to: Option<String>,
    /// Optional gradient direction (`none` / `horizontal` / `vertical`).
    pub gradient_dir: GradientDir,
    /// Optional 1px border stroke color token or hex.
    pub stroke: Option<String>,
    /// Corner radius in pixels.
    pub radius: i32,
    /// Opacity multiplier `0.0..=1.0`.
    #[serde(default = "default_alpha")]
    pub alpha: f32,
    /// Whether to cast a soft drop shadow behind this element.
    pub shadow: bool,

    // --- Wallpaper ---
    /// Optional wallpaper dim override `0.0..=0.95` (when `None`, uses user preference).
    pub dim: Option<f32>,

    // --- Image ---
    /// Relative asset path inside the theme folder (supports `{platform}` substitution).
    pub src: Option<String>,
    /// Fallback relative asset path if `src` is missing on disk.
    pub fallback_src: Option<String>,
    /// Image fit mode (`contain` / `cover`).
    pub fit: ImageFit,

    // --- Text ---
    /// Template string supporting `{platform_name}`, `{game_title}`, `{time}`, etc.
    pub text: Option<String>,
    /// Base font size before `theme.font_scale` (defaults per component when `None`).
    pub font_size: Option<u16>,
    /// Selected item font size for `game_list`.
    pub selected_font_size: Option<u16>,
    /// Text color token or hex.
    pub color: Option<String>,
    /// Horizontal alignment (`left` / `center` / `right`).
    pub align: TextAlign,
    /// Maximum wrapped lines for `text` (`1` = single line with ellipsis/marquee).
    #[serde(default = "default_max_lines")]
    pub max_lines: usize,
    /// Enable horizontal marquee scrolling on overflowing single-line `text`.
    pub marquee: bool,

    // --- CategoryBar ---
    /// Show the brand dot + `Flux` wordmark on the left of `category_bar`.
    #[serde(default = "default_true")]
    pub show_brand: bool,
    /// Active tab indicator style (`ribbon` / `pill` / `underline` / `text`).
    pub category_highlight: CategoryHighlightStyle,

    // --- GameList ---
    /// Browser presentation (`vertical` / `grid` / `carousel`).
    pub list_style: ListStyle,
    /// Visible rows (for `vertical`) or visible cards (for `carousel`).
    #[serde(default = "default_visible_rows")]
    pub visible_rows: usize,
    /// Grid column count (for `grid`).
    #[serde(default = "default_grid_cols")]
    pub columns: usize,
    /// Grid row count (for `grid`).
    #[serde(default = "default_grid_rows")]
    pub rows: usize,
    /// Spacing between cards/cells in pixels.
    #[serde(default = "default_gap")]
    pub gap: i32,
    /// Selection highlight style (`ribbon` / `pill` / `outline` / `bar` / `none`).
    pub selection_style: SelectionStyle,
    /// Extend vertical `ribbon` highlight flush to `x = 0` (Scheme D left bleed).
    pub bleed_left: bool,
    /// Enable rapid-scroll typography damping on `vertical` lists.
    #[serde(default = "default_true")]
    pub rapid_scroll_damping: bool,
    /// Show favorite star indicator (`★`) on game items.
    #[serde(default = "default_true")]
    pub show_stars: bool,
    /// Show suspended (`挂起中`) badge on game items.
    #[serde(default = "default_true")]
    pub show_badges: bool,

    // --- MediaStage ---
    /// Override cover presentation (`auto` / `framed` / `raw`).
    pub cover_mode: CoverMode,
    /// Show top-right `● HOME 秒回` badge when selected game is suspended.
    #[serde(default = "default_true")]
    pub show_suspended_badge: bool,

    // --- SpecPlate ---
    /// Show hardware spec line below the 3-column play metrics.
    #[serde(default = "default_true")]
    pub show_hardware_spec: bool,
    /// Draw readability gradient backdrop behind `spec_plate` over wallpapers.
    #[serde(default = "default_true")]
    pub show_backdrop: bool,

    // --- Element-level animations (Phase 1 Full-Element Theme) ---
    /// Optional entrance animation triggered on page/platform turn (`enter = { kind = "slide_up", ... }`).
    #[serde(default)]
    pub enter: Option<ElementEnterAnim>,
    /// Optional focus accent behavior (`focus = { kind = "lift", ... }`).
    #[serde(default)]
    pub focus: Option<ElementFocusAnim>,
    /// Optional continuous idle animation (`idle = { kind = "float", ... }`).
    #[serde(default)]
    pub idle: Option<ElementIdleAnim>,

    // --- Nine-slice stretchable frame texture (Phase 2 Full-Element Theme) ---
    /// Optional 9-slice border texture (`nine_slice = { src = "assets/frames/card.png", slice = [12, 12, 12, 12] }`).
    #[serde(default)]
    pub nine_slice: Option<NineSliceSpec>,
}

impl Default for LayoutElement {
    fn default() -> Self {
        Self {
            id: None,
            kind: ElementKind::Rect,
            rect: LayoutRect::default(),
            z_index: 0,
            visible: true,
            fill: None,
            gradient_to: None,
            gradient_dir: GradientDir::None,
            stroke: None,
            radius: 0,
            alpha: 1.0,
            shadow: false,
            dim: None,
            src: None,
            fallback_src: None,
            fit: ImageFit::Contain,
            text: None,
            font_size: None,
            selected_font_size: None,
            color: None,
            align: TextAlign::Left,
            max_lines: default_max_lines(),
            marquee: false,
            show_brand: true,
            category_highlight: CategoryHighlightStyle::Ribbon,
            list_style: ListStyle::Vertical,
            visible_rows: default_visible_rows(),
            columns: default_grid_cols(),
            rows: default_grid_rows(),
            gap: default_gap(),
            selection_style: SelectionStyle::Ribbon,
            bleed_left: false,
            rapid_scroll_damping: true,
            show_stars: true,
            show_badges: true,
            cover_mode: CoverMode::Auto,
            show_suspended_badge: true,
            show_hardware_spec: true,
            show_backdrop: true,
            enter: None,
            focus: None,
            idle: None,
            nine_slice: None,
        }
    }
}

impl LayoutElement {
    pub fn effective_font_size(&self, fallback: u16) -> u16 {
        self.font_size.unwrap_or(fallback).max(default_font_size().min(10))
    }
}

fn default_enter_duration_ms() -> u32 {
    220
}

fn default_enter_distance_px() -> i32 {
    24
}

fn default_focus_intensity() -> f32 {
    0.45
}

fn default_focus_lift_px() -> i32 {
    4
}

fn default_idle_period_ms() -> u32 {
    2400
}

fn default_idle_amplitude() -> f32 {
    4.0
}

/// Global page-turn transition style under `[motion]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageTransitionKind {
    /// Directional slide with subtle parallax and accent interpolation (default).
    #[default]
    Slide,
    /// In-place crossfade without positional slide.
    Fade,
    /// Subtle focal zoom settle with fast opacity ramp.
    Zoom,
    /// Disable page-turn transitions regardless of global animation speed.
    None,
}

/// Easing curve for theme motion (`[motion].easing`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EasingCurve {
    /// Blended quad/cubic ease-out (default FluxUI curve).
    #[default]
    EaseOut,
    /// Constant velocity linear ramp.
    Linear,
    /// Smooth cubic ease-in-out.
    EaseInOut,
    /// Snappy lightly-underdamped spring settle.
    Spring,
    /// Fast quartic ease-out snap.
    Snap,
}

impl EasingCurve {
    /// Evaluate eased progress for normalized input `t` in `0.0..=1.0`.
    pub fn eval(self, t: f32) -> f32 {
        let p = t.clamp(0.0, 1.0);
        if p <= 0.0 {
            return 0.0;
        }
        if p >= 1.0 {
            return 1.0;
        }
        match self {
            Self::Linear => p,
            Self::EaseOut => {
                let inv = 1.0 - p;
                1.0 - (0.4 * inv * inv + 0.6 * inv * inv * inv)
            }
            Self::EaseInOut => {
                if p < 0.5 {
                    4.0 * p * p * p
                } else {
                    1.0 - (-2.0 * p + 2.0).powi(3) * 0.5
                }
            }
            Self::Spring => {
                // Smooth damped overshoot peaking near ~1.04 and settling cleanly to 1.0.
                let decay = (-6.0 * p).exp();
                let osc = (p * std::f32::consts::PI * 2.2).cos();
                (1.0 - decay * osc).clamp(0.0, 1.08)
            }
            Self::Snap => {
                let inv = 1.0 - p;
                1.0 - inv * inv * inv * inv
            }
        }
    }
}

/// Cursor movement feel for vertical game lists (`[motion].cursor_glide`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorGlideMode {
    /// Smooth constant-step glide (default).
    #[default]
    Smooth,
    /// Snappy exponential spring-like glide.
    Spring,
    /// Instant snap to target row with zero glide delay.
    Instant,
}

/// Game launch / exit transition style preference (`[motion].launch_transition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchTransitionPref {
    /// Follow per-platform default (CRT for consoles/arcade, LCD for handhelds).
    #[default]
    Auto,
    /// Force CRT power-on/off beam collapse transition.
    Crt,
    /// Force handheld LCD backlight fade transition.
    Lcd,
    /// Alias for clean backlight fade transition.
    Fade,
    /// Skip launch/exit transition animations.
    None,
}

/// Global theme motion configuration (`[motion]` in `scheme.toml` or `layout.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeMotion {
    pub page_transition: PageTransitionKind,
    pub easing: EasingCurve,
    /// Optional page-turn duration override in milliseconds (`0..=1200`).
    pub duration_ms: Option<u32>,
    pub cursor_glide: CursorGlideMode,
    pub launch_transition: LaunchTransitionPref,
}

impl ThemeMotion {
    /// Resolve effective page-turn duration given the baseline duration for the active speed.
    pub fn effective_page_duration_ms(self, default_ms: u32) -> u32 {
        if default_ms == 0 || self.page_transition == PageTransitionKind::None {
            return 0;
        }
        match self.duration_ms {
            Some(ms) => ms.min(1200),
            None => default_ms,
        }
    }
}

/// Element-level entrance animation kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElementEnterKind {
    #[default]
    None,
    Fade,
    SlideUp,
    SlideDown,
    SlideLeft,
    SlideRight,
    Scale,
}

/// Declarative element entrance animation (`enter = { kind = "slide_up", delay_ms = 40, duration_ms = 220 }`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ElementEnterAnim {
    pub kind: ElementEnterKind,
    pub delay_ms: u32,
    #[serde(default = "default_enter_duration_ms")]
    pub duration_ms: u32,
    #[serde(default = "default_enter_distance_px")]
    pub distance_px: i32,
}

impl Default for ElementEnterAnim {
    fn default() -> Self {
        Self {
            kind: ElementEnterKind::None,
            delay_ms: 0,
            duration_ms: default_enter_duration_ms(),
            distance_px: default_enter_distance_px(),
        }
    }
}

impl ElementEnterAnim {
    /// Returns `true` if this entrance animation is still in progress at `elapsed_ms`.
    pub fn is_active(&self, elapsed_ms: f32) -> bool {
        if self.kind == ElementEnterKind::None || self.duration_ms == 0 {
            return false;
        }
        elapsed_ms < (self.delay_ms.saturating_add(self.duration_ms)) as f32
    }

    /// Sample `(dx, dy, alpha_mul)` at `elapsed_ms` since page entry.
    pub fn sample(&self, elapsed_ms: f32, easing: EasingCurve) -> (i32, i32, f32) {
        if self.kind == ElementEnterKind::None || self.duration_ms == 0 {
            return (0, 0, 1.0);
        }
        let local = elapsed_ms - self.delay_ms as f32;
        if local <= 0.0 {
            let d = self.distance_px.clamp(0, 240);
            return match self.kind {
                ElementEnterKind::None => (0, 0, 1.0),
                ElementEnterKind::Fade => (0, 0, 0.0),
                ElementEnterKind::SlideUp => (0, d, 0.0),
                ElementEnterKind::SlideDown => (0, -d, 0.0),
                ElementEnterKind::SlideLeft => (d, 0, 0.0),
                ElementEnterKind::SlideRight => (-d, 0, 0.0),
                ElementEnterKind::Scale => (0, (d / 3).max(4), 0.15),
            };
        }
        let raw_t = (local / self.duration_ms as f32).clamp(0.0, 1.0);
        if raw_t >= 1.0 {
            return (0, 0, 1.0);
        }
        let eased = easing.eval(raw_t);
        let rem = 1.0 - eased;
        let d = self.distance_px.clamp(0, 240) as f32;
        let alpha = eased.clamp(0.0, 1.0);
        match self.kind {
            ElementEnterKind::None => (0, 0, 1.0),
            ElementEnterKind::Fade => (0, 0, alpha),
            ElementEnterKind::SlideUp => (0, (d * rem).round() as i32, alpha),
            ElementEnterKind::SlideDown => (0, (-d * rem).round() as i32, alpha),
            ElementEnterKind::SlideLeft => ((d * rem).round() as i32, 0, alpha),
            ElementEnterKind::SlideRight => ((-d * rem).round() as i32, 0, alpha),
            ElementEnterKind::Scale => (0, ((d * 0.35) * rem).round() as i32, 0.15 + 0.85 * alpha),
        }
    }
}

/// Element-level focus styling / emphasis kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElementFocusKind {
    #[default]
    None,
    Glow,
    Lift,
    Pulse,
}

/// Declarative element focus emphasis (`focus = { kind = "glow", intensity = 0.5 }`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ElementFocusAnim {
    pub kind: ElementFocusKind,
    #[serde(default = "default_focus_intensity")]
    pub intensity: f32,
    #[serde(default = "default_focus_lift_px")]
    pub lift_px: i32,
}

impl Default for ElementFocusAnim {
    fn default() -> Self {
        Self {
            kind: ElementFocusKind::None,
            intensity: default_focus_intensity(),
            lift_px: default_focus_lift_px(),
        }
    }
}

/// Element-level continuous idle motion kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElementIdleKind {
    #[default]
    None,
    Float,
    Breathe,
    Shimmer,
}

/// Declarative element idle animation (`idle = { kind = "float", period_ms = 2400, amplitude = 4.0 }`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ElementIdleAnim {
    pub kind: ElementIdleKind,
    #[serde(default = "default_idle_period_ms")]
    pub period_ms: u32,
    #[serde(default = "default_idle_amplitude")]
    pub amplitude: f32,
}

impl Default for ElementIdleAnim {
    fn default() -> Self {
        Self {
            kind: ElementIdleKind::None,
            period_ms: default_idle_period_ms(),
            amplitude: default_idle_amplitude(),
        }
    }
}

impl ElementIdleAnim {
    /// Sample `(dy, alpha_mul)` for continuous idle motion at `elapsed_secs`.
    pub fn sample(&self, elapsed_secs: f32) -> (i32, f32) {
        if self.kind == ElementIdleKind::None {
            return (0, 1.0);
        }
        let period_secs = (self.period_ms.clamp(400, 12_000) as f32) / 1000.0;
        let phase = (elapsed_secs / period_secs) * std::f32::consts::TAU;
        let wave = phase.sin();
        match self.kind {
            ElementIdleKind::None => (0, 1.0),
            ElementIdleKind::Float => {
                let amp = self.amplitude.clamp(0.0, 24.0);
                ((wave * amp).round() as i32, 1.0)
            }
            ElementIdleKind::Breathe => {
                let depth = (self.amplitude / 10.0).clamp(0.05, 0.45);
                let alpha = (1.0 - depth * 0.5 + depth * 0.5 * wave).clamp(0.35, 1.0);
                (0, alpha)
            }
            ElementIdleKind::Shimmer => {
                let depth = (self.amplitude / 16.0).clamp(0.04, 0.25);
                let alpha = (1.0 - depth * 0.5 + depth * 0.5 * wave).clamp(0.55, 1.0);
                (0, alpha)
            }
        }
    }
}

fn default_nine_slice_insets() -> [u32; 4] {
    [12, 12, 12, 12]
}

fn deserialize_nine_slice_insets<'de, D>(deserializer: D) -> Result<[u32; 4], D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum InsetInput {
        Uniform(u32),
        List(Vec<u32>),
    }
    match InsetInput::deserialize(deserializer)? {
        InsetInput::Uniform(v) => Ok([v, v, v, v]),
        InsetInput::List(v) => match v.as_slice() {
            [] => Ok(default_nine_slice_insets()),
            [a] => Ok([*a, *a, *a, *a]),
            [h, vt] => Ok([*h, *vt, *h, *vt]),
            [l, t, r, b, ..] => Ok([*l, *t, *r, *b]),
            [l, t, r] => Ok([*l, *t, *r, *t]),
        },
    }
}

/// Nine-slice (9-patch) stretchable border texture specification (Phase 2 Full-Element Theme).
///
/// - `src`: relative asset path under the theme directory (supports `{platform}` in layouts).
/// - `slice`: `[left, top, right, bottom]` insets in source pixels (also accepts `u32`, `[all]`, or `[horiz, vert]`).
/// - `alpha`: opacity multiplier in `0.0..=1.0` (default `1.0`).
/// - `fill_center`: whether to draw the stretched center patch (default `true`; `false` for border-only frames).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NineSliceSpec {
    pub src: String,
    #[serde(
        default = "default_nine_slice_insets",
        deserialize_with = "deserialize_nine_slice_insets"
    )]
    pub slice: [u32; 4],
    #[serde(default = "default_alpha")]
    pub alpha: f32,
    #[serde(default = "default_true")]
    pub fill_center: bool,
}

/// Global 9-slice frame overrides (`[frames]` in `scheme.toml`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeFrames {
    /// Optional 9-slice frame for cover/platform cards.
    pub card: Option<NineSliceSpec>,
    /// Optional 9-slice frame for game list selection highlight row.
    pub selection: Option<NineSliceSpec>,
    /// Optional fallback 9-slice frame for modal/dialog panels (overridden by `[dialog].frame`).
    pub panel: Option<NineSliceSpec>,
    /// Optional fallback 9-slice frame for OSD pills (overridden by `[osd].frame`).
    pub osd: Option<NineSliceSpec>,
    /// Optional fallback 9-slice frame for toast banners (overridden by `[overlay].toast_frame`).
    pub toast: Option<NineSliceSpec>,
}

/// Overlay / scrim & toast theming (`[overlay]` in `scheme.toml`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlayTheme {
    pub scrim_color: Option<String>,
    pub scrim_alpha: Option<f32>,
    pub toast_bg: Option<String>,
    pub toast_border: Option<String>,
    pub toast_text: Option<String>,
    pub toast_radius: Option<i32>,
    pub toast_y: Option<i32>,
    /// Optional 9-slice border texture for toast banners.
    pub toast_frame: Option<NineSliceSpec>,
}

/// Screen anchor position for volume/brightness OSD bars (`[osd].position`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OsdPosition {
    #[default]
    Top,
    Bottom,
    TopLeft,
    TopRight,
}

/// OSD pill theming (`[osd]` in `scheme.toml`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OsdTheme {
    pub position: OsdPosition,
    pub bg: Option<String>,
    pub track: Option<String>,
    pub fill: Option<String>,
    pub border: Option<String>,
    pub text: Option<String>,
    pub radius: Option<i32>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    /// Optional 9-slice border texture for volume/brightness OSD pills.
    pub frame: Option<NineSliceSpec>,
}

/// Modal / dialog card theming (`[dialog]` in `scheme.toml`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DialogTheme {
    pub bg: Option<String>,
    pub surface: Option<String>,
    pub border: Option<String>,
    pub divider: Option<String>,
    pub title_color: Option<String>,
    pub text_color: Option<String>,
    pub radius: Option<i32>,
    pub shadow: Option<f32>,
    /// Optional 9-slice border texture for modal/dialog cards.
    pub frame: Option<NineSliceSpec>,
}

/// Verify that a theme asset relative path cannot escape the theme directory.
pub fn is_safe_theme_asset_rel(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return false;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return false;
    }
    let norm = trimmed.replace('\\', "/");
    for seg in norm.split('/') {
        if seg == ".." {
            return false;
        }
    }
    for comp in Path::new(&norm).components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_declarative_layout_toml_with_tuple_and_struct_rects() {
        let raw = r##"
version = 1
base_width = 1280
base_height = 720

[[elements]]
id = "bg"
type = "wallpaper"
rect = [0, 0, 1280, 720]
z_index = -10
dim = 0.5

[[elements]]
id = "grid"
type = "game_list"
rect = { x = 40, y = 100, w = 1200, h = 520 }
z_index = 20
list_style = "grid"
columns = 4
rows = 2
gap = 18

[[elements]]
id = "title"
type = "text"
rect = [40, 24, 600, 44]
z_index = 10
text = "{platform_name} ({game_count})"
align = "center"
"##;
        let layout: ThemeLayout = toml::from_str(raw).expect("layout toml should parse");
        assert_eq!(layout.base_width, 1280);
        assert_eq!(layout.base_height, 720);
        assert_eq!(layout.elements.len(), 3);
        assert_eq!(layout.sorted_element_indices(), vec![0, 2, 1]);
        assert_eq!(layout.primary_list_window_size(), Some(8));
        assert_eq!(layout.primary_list_style(), Some(ListStyle::Grid));

        let scaled = layout.elements[1].rect.scaled_to(1280, 720, 1024, 768);
        assert_eq!(scaled, (32, 107, 960, 555));
    }

    #[test]
    fn cover_gallery_preset_has_valid_sorted_elements_and_carousel_window() {
        let preset = ThemeLayout::cover_gallery_preset();
        assert_eq!(preset.base_width, 1024);
        assert_eq!(preset.base_height, 768);
        assert!(preset.elements.len() >= 10);
        assert_eq!(preset.primary_list_window_size(), Some(5));
        assert_eq!(preset.primary_list_style(), Some(ListStyle::Carousel));
        let order = preset.sorted_element_indices();
        assert_eq!(order.len(), preset.elements.len());
        assert_eq!(preset.elements[order[0]].kind, ElementKind::Wallpaper);
    }

    #[test]
    fn unslop_preset_has_valid_bounds_and_vertical_index() {
        let preset = ThemeLayout::unslop_preset();
        assert_eq!(preset.base_width, 1024);
        assert_eq!(preset.base_height, 768);
        assert!(!preset.ambient_glow);
        assert_eq!(
            preset.background.as_ref().map(|b| b.shader),
            Some(BgShaderPreset::None)
        );
        assert_eq!(preset.primary_list_style(), Some(ListStyle::Vertical));
        assert_eq!(preset.primary_list_window_size(), Some(7));
        let motion = preset.motion.expect("unslop defines motion");
        assert_eq!(motion.page_transition, PageTransitionKind::Fade);
        assert_eq!(motion.easing, EasingCurve::EaseOut);
        assert_eq!(motion.duration_ms, Some(180));
        for el in &preset.elements {
            assert!(el.rect.w > 0 && el.rect.h > 0, "element {:?} has non-positive size", el.id);
            assert!(
                el.rect.x >= 0
                    && el.rect.y >= 0
                    && el.rect.x + el.rect.w <= preset.base_width as i32
                    && el.rect.y + el.rect.h <= preset.base_height as i32,
                "element {:?} out of 1024x768 bounds: {:?}",
                el.id,
                el.rect
            );
            assert!(
                el.idle.is_none() && el.focus.is_none(),
                "element {:?} must not carry looping idle/focus motion",
                el.id
            );
            assert!(
                el.radius == 0 || el.radius >= 4,
                "element {:?} radius {} violates nested-radius minimum (>= 4)",
                el.id,
                el.radius
            );
            let is_hairline_or_mark = el.rect.w <= 2 || el.rect.h <= 2;
            assert!(el.rect.x % 4 == 0 && el.rect.y % 4 == 0, "element {:?} origin not on 4px grid: {:?}", el.id, el.rect);
            if !is_hairline_or_mark {
                assert!(
                    el.rect.w % 4 == 0 && el.rect.h % 4 == 0,
                    "element {:?} size not on 4px grid: {:?}",
                    el.id,
                    el.rect
                );
            }
        }
        // Verify nested radius math: outer exhibit-mat (16) = inner media-stage (4) + padding (12)
        let mat = preset.elements.iter().find(|e| e.id.as_deref() == Some("exhibit-mat")).unwrap();
        let stage = preset.elements.iter().find(|e| e.id.as_deref() == Some("media-stage")).unwrap();
        let pad_x = stage.rect.x - mat.rect.x;
        let pad_y = stage.rect.y - mat.rect.y;
        assert_eq!(pad_x, 12);
        assert_eq!(pad_y, 12);
        assert_eq!((mat.rect.x + mat.rect.w) - (stage.rect.x + stage.rect.w), 12);
        assert_eq!((mat.rect.y + mat.rect.h) - (stage.rect.y + stage.rect.h), 12);
        assert_eq!(mat.radius, stage.radius + pad_x);
    }

    #[test]
    fn safe_theme_asset_rel_blocks_traversal_and_absolute_paths() {
        assert!(is_safe_theme_asset_rel("assets/frame.png"));
        assert!(is_safe_theme_asset_rel("bg/gba.jpg"));
        assert!(!is_safe_theme_asset_rel(""));
        assert!(!is_safe_theme_asset_rel("/etc/passwd"));
        assert!(!is_safe_theme_asset_rel("../secret.png"));
        assert!(!is_safe_theme_asset_rel("assets/../../secret.png"));
        assert!(!is_safe_theme_asset_rel(r"C:\Windows\win.ini"));
    }

    #[test]
    fn parses_motion_element_animations_and_overlay_themes() {
        let raw = r##"
version = 1

[motion]
page_transition = "fade"
easing = "spring"
duration_ms = 280
cursor_glide = "spring"
launch_transition = "crt"

[[elements]]
id = "hero"
type = "media_stage"
rect = [520, 96, 460, 520]
enter = { kind = "slide_up", delay_ms = 40, duration_ms = 200, distance_px = 30 }
focus = { kind = "glow", intensity = 0.6, lift_px = 6 }
idle = { kind = "float", period_ms = 2000, amplitude = 5.0 }
"##;
        let layout: ThemeLayout = toml::from_str(raw).expect("motion layout should parse");
        let motion = layout.motion.expect("motion block should be present");
        assert_eq!(motion.page_transition, PageTransitionKind::Fade);
        assert_eq!(motion.easing, EasingCurve::Spring);
        assert_eq!(motion.effective_page_duration_ms(360), 280);
        assert_eq!(motion.cursor_glide, CursorGlideMode::Spring);
        assert_eq!(motion.launch_transition, LaunchTransitionPref::Crt);

        let el = &layout.elements[0];
        let enter = el.enter.expect("enter anim");
        assert!(enter.is_active(100.0));
        assert!(!enter.is_active(260.0));
        let (_, dy0, a0) = enter.sample(10.0, EasingCurve::EaseOut);
        assert_eq!(dy0, 30);
        assert_eq!(a0, 0.0);
        let (_, dy1, a1) = enter.sample(300.0, EasingCurve::EaseOut);
        assert_eq!((dy1, a1), (0, 1.0));

        let idle = el.idle.expect("idle anim");
        let (idy, ialpha) = idle.sample(0.5);
        assert_eq!(idy, 5);
        assert!((ialpha - 1.0).abs() < 0.001);

        assert!((EasingCurve::Linear.eval(0.5) - 0.5).abs() < 0.001);
        assert!(EasingCurve::Snap.eval(0.5) > 0.9);
        assert_eq!(EasingCurve::EaseInOut.eval(0.0), 0.0);
        assert_eq!(EasingCurve::EaseInOut.eval(1.0), 1.0);
    }

    #[test]
    fn nine_slice_spec_parses_uniform_pair_and_quad_insets() {
        let a: NineSliceSpec = toml::from_str(
            r#"
src = "assets/frames/panel.png"
slice = 16
"#,
        )
        .expect("uniform slice");
        assert_eq!(a.slice, [16, 16, 16, 16]);
        assert!((a.alpha - 1.0).abs() < 0.001);
        assert!(a.fill_center);

        let b: NineSliceSpec = toml::from_str(
            r#"
src = "assets/frames/pill.png"
slice = [14, 8]
alpha = 0.85
fill_center = false
"#,
        )
        .expect("pair slice");
        assert_eq!(b.slice, [14, 8, 14, 8]);
        assert!((b.alpha - 0.85).abs() < 0.001);
        assert!(!b.fill_center);

        let c: NineSliceSpec = toml::from_str(
            r#"
src = "assets/frames/box.png"
slice = [4, 6, 8, 10]
"#,
        )
        .expect("quad slice");
        assert_eq!(c.slice, [4, 6, 8, 10]);

        let layout: ThemeLayout = toml::from_str(
            r#"
[[elements]]
type = "rect"
rect = [10, 20, 300, 180]
nine_slice = { src = "assets/frames/card.png", slice = [12, 12, 12, 12] }
"#,
        )
        .expect("layout element nine_slice");
        let ns = layout.elements[0]
            .nine_slice
            .as_ref()
            .expect("nine_slice present");
        assert_eq!(ns.src, "assets/frames/card.png");
        assert_eq!(ns.slice, [12, 12, 12, 12]);
    }
}
