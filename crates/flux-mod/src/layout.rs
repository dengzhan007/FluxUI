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
            elements: Vec::new(),
        }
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
        }
    }
}

impl LayoutElement {
    pub fn effective_font_size(&self, fallback: u16) -> u16 {
        self.font_size.unwrap_or(fallback).max(default_font_size().min(10))
    }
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
    fn safe_theme_asset_rel_blocks_traversal_and_absolute_paths() {
        assert!(is_safe_theme_asset_rel("assets/frame.png"));
        assert!(is_safe_theme_asset_rel("bg/gba.jpg"));
        assert!(!is_safe_theme_asset_rel(""));
        assert!(!is_safe_theme_asset_rel("/etc/passwd"));
        assert!(!is_safe_theme_asset_rel("../secret.png"));
        assert!(!is_safe_theme_asset_rel("assets/../../secret.png"));
        assert!(!is_safe_theme_asset_rel(r"C:\Windows\win.ini"));
    }
}
