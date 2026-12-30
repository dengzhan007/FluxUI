//! Libretro pixel format conversion (`RGB565` / `XRGB8888` / `0RGB1555` -> `ARGB8888`),
//! bezel transparent-hole auto-alignment, viewport vertical alignment (`auto` / `center` / `top`),
//! and fast nearest-neighbor scaling onto a target `ARGB8888` canvas.

use crate::ffi::{
    RETRO_PIXEL_FORMAT_0RGB1555, RETRO_PIXEL_FORMAT_RGB565, RETRO_PIXEL_FORMAT_XRGB8888,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoFilter {
    #[default]
    None,
    SharpBilinear,
    Scanline,
    LcdGrid,
    Lcd3x,
    Halftone,
    Simpletex,
    FourPass,
}

impl VideoFilter {
    pub const ALL: [Self; 8] = [
        Self::None,
        Self::SharpBilinear,
        Self::Scanline,
        Self::LcdGrid,
        Self::Lcd3x,
        Self::Halftone,
        Self::Simpletex,
        Self::FourPass,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "无滤镜",
            Self::SharpBilinear => "锐利柔化",
            Self::Scanline => "扫描线",
            Self::LcdGrid => "LCD 点阵",
            Self::Lcd3x => "LCD 3x",
            Self::Halftone => "点阵柔光",
            Self::Simpletex => "纸纹 LCD",
            Self::FourPass => "掌机四通道 LCD",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        let all = Self::ALL;
        let idx = all.iter().position(|&f| f == self).unwrap_or(0);
        let next = if dir < 0 {
            if idx == 0 { all.len() - 1 } else { idx - 1 }
        } else {
            (idx + 1) % all.len()
        };
        all[next]
    }
}

/// GPU frame blending mode applied at native source resolution before the main shader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameBlend {
    #[default]
    Off,
    /// 50/50 temporal mix (eliminates 30 Hz shadow/transparency flicker).
    Mix,
    /// Exponential LCD pixel rise/fall response curve (authentic handheld ghosting).
    Ghosting,
}

impl FrameBlend {
    pub const ALL: [Self; 3] = [Self::Off, Self::Mix, Self::Ghosting];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "关闭",
            Self::Mix => "混合 (50/50)",
            Self::Ghosting => "液晶拖影",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        let all = Self::ALL;
        let idx = all.iter().position(|&m| m == self).unwrap_or(0);
        let next = if dir < 0 {
            if idx == 0 { all.len() - 1 } else { idx - 1 }
        } else {
            (idx + 1) % all.len()
        };
        all[next]
    }

    /// Return `[keep_rise, keep_fall]` blend weights for the GPU `GhostPass`,
    /// or `None` when frame blending is disabled.
    pub fn keep_factors(self, response: LcdResponse) -> Option<[f32; 2]> {
        match self {
            Self::Off => None,
            Self::Mix => Some([0.5, 0.5]),
            Self::Ghosting => Some(response.keep_factors()),
        }
    }
}

/// Handheld LCD pixel rise/fall response timing profile for `FrameBlend::Ghosting`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LcdResponse {
    Dmg,
    Gbc,
    #[default]
    Gba,
}

impl LcdResponse {
    /// Resolve the closest authentic handheld LCD response curve from a platform ID.
    pub fn for_platform(platform_id: &str) -> Self {
        match platform_id.trim().to_ascii_lowercase().as_str() {
            "gb" | "sgb" | "pokemini" | "ws" => Self::Dmg,
            "gbc" | "gg" | "lynx" | "ngp" | "ngpc" | "wsc" => Self::Gbc,
            _ => Self::Gba,
        }
    }

    /// `(rise_ms, fall_ms)` exponential time constants at 59.73 Hz.
    pub fn response_ms(self) -> (f32, f32) {
        match self {
            Self::Dmg => (61.0, 21.0),
            Self::Gbc => (16.0, 8.0),
            Self::Gba => (20.0, 10.0),
        }
    }

    /// Convert `(rise_ms, fall_ms)` into per-frame retention weights `exp(-1000 / 59.73 / ms)`.
    pub fn keep_factors(self) -> [f32; 2] {
        let (rise_ms, fall_ms) = self.response_ms();
        let frame_ms = 1000.0_f32 / 59.73_f32;
        [(-frame_ms / rise_ms).exp(), (-frame_ms / fall_ms).exp()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PixelFormat {
    #[default]
    Xrgb1555,
    Xrgb8888,
    Rgb565,
}

impl PixelFormat {
    pub fn from_retro(raw: u32) -> Option<Self> {
        match raw {
            RETRO_PIXEL_FORMAT_0RGB1555 => Some(Self::Xrgb1555),
            RETRO_PIXEL_FORMAT_XRGB8888 => Some(Self::Xrgb8888),
            RETRO_PIXEL_FORMAT_RGB565 => Some(Self::Rgb565),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AspectMode {
    #[default]
    SmartInteger,
    Integer,
    AspectFit,
    Full,
}

impl AspectMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SmartInteger => "smart_integer",
            Self::Integer => "integer",
            Self::AspectFit => "aspect_fit",
            Self::Full => "full",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "integer" => Self::Integer,
            "aspect_fit" | "fit" => Self::AspectFit,
            "full" => Self::Full,
            _ => Self::SmartInteger,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SmartInteger => "智能点对点",
            Self::Integer => "整数缩放",
            Self::AspectFit => "保持比例",
            Self::Full => "满屏",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        let all = [
            Self::SmartInteger,
            Self::Integer,
            Self::AspectFit,
            Self::Full,
        ];
        let idx = all.iter().position(|&m| m == self).unwrap_or(0);
        let next = if dir < 0 {
            if idx == 0 { all.len() - 1 } else { idx - 1 }
        } else {
            (idx + 1) % all.len()
        };
        all[next]
    }
}

/// Detected transparent viewport hole inside an `ARGB8888` bezel image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BezelHole {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    pub canvas_w: usize,
    pub canvas_h: usize,
}

/// Vertical/positional alignment policy for non-full-screen game viewports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewportAlign {
    /// Automatically snap to the active bezel's transparent hole center when present; otherwise centered.
    #[default]
    Auto,
    /// Always center vertically and horizontally.
    Center,
    /// Shift viewport near the top edge (with `top_px` top margin, leaving a wide chin at the bottom).
    Top(usize),
}

impl ViewportAlign {
    pub fn from_str_lossy(raw: &str) -> Self {
        let s = raw.trim().to_ascii_lowercase();
        if s == "center" {
            return Self::Center;
        }
        if s == "top" {
            return Self::Top(16);
        }
        if let Some(rest) = s.strip_prefix("top:") {
            if let Ok(px) = rest.trim().parse::<usize>() {
                return Self::Top(px.min(200));
            }
            return Self::Top(16);
        }
        Self::Auto
    }
}

struct ViewportAlignState {
    bezel_hole: Option<BezelHole>,
    override_align: Option<ViewportAlign>,
    cached_file_align: ViewportAlign,
    last_checked: Option<Instant>,
}

fn viewport_align_state() -> &'static Mutex<ViewportAlignState> {
    static STATE: OnceLock<Mutex<ViewportAlignState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(ViewportAlignState {
            bezel_hole: None,
            override_align: None,
            cached_file_align: ViewportAlign::Auto,
            last_checked: None,
        })
    })
}

fn default_bezels_align_file() -> PathBuf {
    let dir = std::env::var_os("FLUXUI_BEZELS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Bezels"));
    dir.join("viewport_align.txt")
}

/// Detect the bounding box of the transparent viewport hole (`alpha < 64`) in an `ARGB8888` bezel.
pub fn detect_bezel_transparent_hole(
    bezel: &[u32],
    width: usize,
    height: usize,
) -> Option<BezelHole> {
    if width < 64 || height < 64 || bezel.len() < width * height {
        return None;
    }
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut transparent_count = 0usize;

    for y in 0..height {
        let row = &bezel[y * width..(y + 1) * width];
        for (x, &px) in row.iter().enumerate() {
            let a = (px >> 24) & 0xFF;
            if a < 64 {
                transparent_count += 1;
                if x < min_x {
                    min_x = x;
                }
                if x > max_x {
                    max_x = x;
                }
                if y < min_y {
                    min_y = y;
                }
                if y > max_y {
                    max_y = y;
                }
            }
        }
    }

    if transparent_count < 64 * 64 || min_x >= max_x || min_y >= max_y {
        return None;
    }
    let hw = max_x - min_x + 1;
    let hh = max_y - min_y + 1;
    if hw < 64 || hh < 64 || (hw == width && hh == height) {
        return None;
    }
    Some(BezelHole {
        x: min_x,
        y: min_y,
        w: hw,
        h: hh,
        canvas_w: width,
        canvas_h: height,
    })
}

/// Register the currently active bezel's transparent hole so `compute_dest_rect` can auto-snap to it.
pub fn set_active_bezel_hole(hole: Option<BezelHole>) {
    if let Ok(mut g) = viewport_align_state().lock() {
        g.bezel_hole = hole;
    }
}

/// Explicitly override viewport alignment (useful for tests or programmatic control).
pub fn set_viewport_align_override(align: Option<ViewportAlign>) {
    if let Ok(mut g) = viewport_align_state().lock() {
        g.override_align = align;
    }
}

fn current_align_and_hole() -> (ViewportAlign, Option<BezelHole>) {
    let Ok(mut g) = viewport_align_state().lock() else {
        return (ViewportAlign::Auto, None);
    };
    if let Some(ov) = g.override_align {
        return (ov, g.bezel_hole);
    }
    let should_poll = g
        .last_checked
        .map(|t| t.elapsed() >= Duration::from_secs(1))
        .unwrap_or(true);
    if should_poll {
        g.last_checked = Some(Instant::now());
        g.cached_file_align = std::fs::read_to_string(default_bezels_align_file())
            .map(|s| ViewportAlign::from_str_lossy(&s))
            .unwrap_or(ViewportAlign::Auto);
    }
    (g.cached_file_align, g.bezel_hole)
}

#[inline(always)]
pub fn rgb565_to_argb8888(p: u16) -> u32 {
    let r5 = ((p >> 11) & 0x1F) as u32;
    let g6 = ((p >> 5) & 0x3F) as u32;
    let b5 = (p & 0x1F) as u32;
    let r = (r5 << 3) | (r5 >> 2);
    let g = (g6 << 2) | (g6 >> 4);
    let b = (b5 << 3) | (b5 >> 2);
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

#[inline(always)]
pub fn xrgb1555_to_argb8888(p: u16) -> u32 {
    let r5 = ((p >> 10) & 0x1F) as u32;
    let g5 = ((p >> 5) & 0x1F) as u32;
    let b5 = (p & 0x1F) as u32;
    let r = (r5 << 3) | (r5 >> 2);
    let g = (g5 << 3) | (g5 >> 2);
    let b = (b5 << 3) | (b5 >> 2);
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

#[inline(always)]
pub fn xrgb8888_to_argb8888(p: u32) -> u32 {
    0xFF00_0000 | (p & 0x00FF_FFFF)
}

/// Convert a strided source frame buffer into tightly-packed `ARGB8888` pixels (`width * height`).
///
/// # Safety
/// `data` must be valid for reading `height` rows of `width` pixels with byte stride `pitch`.
pub unsafe fn convert_raw_frame_to_argb8888(
    data: *const u8,
    width: usize,
    height: usize,
    pitch: usize,
    fmt: PixelFormat,
    out: &mut Vec<u32>,
) {
    let total = width.saturating_mul(height);
    out.resize(total, 0xFF00_0000);
    if data.is_null() || total == 0 {
        return;
    }

    match fmt {
        PixelFormat::Rgb565 => {
            for y in 0..height {
                let src_row = data.add(y * pitch);
                let dst_row = &mut out[y * width..(y + 1) * width];
                for (x, dst_px) in dst_row.iter_mut().enumerate() {
                    let raw = std::ptr::read_unaligned(src_row.add(x * 2) as *const u16);
                    *dst_px = rgb565_to_argb8888(raw);
                }
            }
        }
        PixelFormat::Xrgb1555 => {
            for y in 0..height {
                let src_row = data.add(y * pitch);
                let dst_row = &mut out[y * width..(y + 1) * width];
                for (x, dst_px) in dst_row.iter_mut().enumerate() {
                    let raw = std::ptr::read_unaligned(src_row.add(x * 2) as *const u16);
                    *dst_px = xrgb1555_to_argb8888(raw);
                }
            }
        }
        PixelFormat::Xrgb8888 => {
            for y in 0..height {
                let src_row = data.add(y * pitch);
                let dst_row = &mut out[y * width..(y + 1) * width];
                for (x, dst_px) in dst_row.iter_mut().enumerate() {
                    let raw = std::ptr::read_unaligned(src_row.add(x * 4) as *const u32);
                    *dst_px = xrgb8888_to_argb8888(raw);
                }
            }
        }
    }
}

/// Rotate a tightly-packed `ARGB8888` frame buffer counter-clockwise according to libretro
/// `RETRO_ENVIRONMENT_SET_ROTATION` values:
/// - `0`: 0° (identity) -> `(width, height)`
/// - `1`: 90° CCW -> `(height, width)`, `(x, y) -> (y, width - 1 - x)`
/// - `2`: 180° -> `(width, height)`, `(x, y) -> (width - 1 - x, height - 1 - y)`
/// - `3`: 270° CCW (90° CW) -> `(height, width)`, `(x, y) -> (height - 1 - y, x)`
pub fn rotate_argb8888(
    src: &[u32],
    width: usize,
    height: usize,
    rotation: u32,
    out: &mut Vec<u32>,
) -> (usize, usize) {
    let total = width.saturating_mul(height);
    if total == 0 || src.len() < total {
        out.clear();
        return (0, 0);
    }
    match rotation & 3 {
        0 => {
            out.clear();
            out.extend_from_slice(&src[..total]);
            (width, height)
        }
        1 => {
            let dst_w = height;
            let dst_h = width;
            out.resize(total, 0xFF00_0000);
            for y in 0..height {
                let row = &src[y * width..(y + 1) * width];
                for (x, &px) in row.iter().enumerate() {
                    let dx = y;
                    let dy = width - 1 - x;
                    out[dy * dst_w + dx] = px;
                }
            }
            (dst_w, dst_h)
        }
        2 => {
            out.resize(total, 0xFF00_0000);
            for i in 0..total {
                out[total - 1 - i] = src[i];
            }
            (width, height)
        }
        _ => {
            let dst_w = height;
            let dst_h = width;
            out.resize(total, 0xFF00_0000);
            for y in 0..height {
                let row = &src[y * width..(y + 1) * width];
                let dx = height - 1 - y;
                for (x, &px) in row.iter().enumerate() {
                    let dy = x;
                    out[dy * dst_w + dx] = px;
                }
            }
            (dst_w, dst_h)
        }
    }
}

/// Safe slice wrapper around `convert_raw_frame_to_argb8888` for tests and host tooling.
pub fn convert_slice_to_argb8888(
    data: &[u8],
    width: usize,
    height: usize,
    pitch: usize,
    fmt: PixelFormat,
    out: &mut Vec<u32>,
) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    let bpp = match fmt {
        PixelFormat::Xrgb8888 => 4,
        PixelFormat::Rgb565 | PixelFormat::Xrgb1555 => 2,
    };
    let row_bytes = width.saturating_mul(bpp);
    let stride = pitch.max(row_bytes);
    let needed = (height - 1).saturating_mul(stride).saturating_add(row_bytes);
    if data.len() < needed {
        return false;
    }
    unsafe {
        convert_raw_frame_to_argb8888(data.as_ptr(), width, height, stride, fmt, out);
    }
    true
}

fn compute_integer_rect(src_w: usize, src_h: usize, dst_w: usize, dst_h: usize) -> (usize, usize, usize, usize) {
    let scale = (dst_w / src_w).min(dst_h / src_h).max(1);
    let w = (src_w * scale).min(dst_w);
    let h = (src_h * scale).min(dst_h);
    let x = (dst_w - w) / 2;
    let y = (dst_h - h) / 2;
    (x, y, w, h)
}

fn compute_aspect_fit_rect(
    src_w: usize,
    src_h: usize,
    aspect_ratio: f32,
    dst_w: usize,
    dst_h: usize,
) -> (usize, usize, usize, usize) {
    let dar = if aspect_ratio.is_finite() && aspect_ratio > 0.05 {
        aspect_ratio
    } else {
        src_w as f32 / src_h as f32
    };
    let dst_ar = dst_w as f32 / dst_h as f32;
    let (w, h) = if dar >= dst_ar {
        let w = dst_w;
        let h = ((dst_w as f32 / dar).round() as usize).clamp(1, dst_h);
        (w, h)
    } else {
        let h = dst_h;
        let w = ((dst_h as f32 * dar).round() as usize).clamp(1, dst_w);
        (w, h)
    };
    let x = (dst_w - w) / 2;
    let y = (dst_h - h) / 2;
    (x, y, w, h)
}

/// Compute destination rectangle `(x, y, w, h)` with explicit `align` and optional `bezel_hole`.
pub fn compute_dest_rect_with_align(
    src_w: usize,
    src_h: usize,
    aspect_ratio: f32,
    dst_w: usize,
    dst_h: usize,
    mode: AspectMode,
    align: ViewportAlign,
    bezel_hole: Option<BezelHole>,
) -> (usize, usize, usize, usize) {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return (0, 0, 0, 0);
    }
    let auto_hole = match (align, bezel_hole) {
        (ViewportAlign::Auto, Some(hole)) if hole.canvas_w == dst_w && hole.canvas_h == dst_h => {
            Some(hole)
        }
        _ => None,
    };

    let (mut x, mut y, w, h) = match mode {
        AspectMode::Full => return (0, 0, dst_w, dst_h),
        AspectMode::Integer => compute_integer_rect(src_w, src_h, dst_w, dst_h),
        AspectMode::AspectFit => {
            if let Some(hole) = auto_hole {
                let (hx, hy, hw, hh) =
                    compute_aspect_fit_rect(src_w, src_h, aspect_ratio, hole.w, hole.h);
                return (hole.x + hx, hole.y + hy, hw, hh);
            }
            compute_aspect_fit_rect(src_w, src_h, aspect_ratio, dst_w, dst_h)
        }
        AspectMode::SmartInteger => {
            let scale = (dst_w / src_w).min(dst_h / src_h);
            if scale >= 2 && (src_w * scale * 4 >= dst_w * 3 || src_h * scale * 4 >= dst_h * 3) {
                compute_integer_rect(src_w, src_h, dst_w, dst_h)
            } else if let Some(hole) = auto_hole {
                let (hx, hy, hw, hh) =
                    compute_aspect_fit_rect(src_w, src_h, aspect_ratio, hole.w, hole.h);
                return (hole.x + hx, hole.y + hy, hw, hh);
            } else {
                compute_aspect_fit_rect(src_w, src_h, aspect_ratio, dst_w, dst_h)
            }
        }
    };

    let max_x = dst_w.saturating_sub(w);
    let max_y = dst_h.saturating_sub(h);
    match align {
        ViewportAlign::Center => {}
        ViewportAlign::Top(top_px) => {
            y = top_px.min(max_y);
        }
        ViewportAlign::Auto => {
            if let Some(hole) = bezel_hole {
                if hole.canvas_w == dst_w && hole.canvas_h == dst_h {
                    let cx = hole.x + hole.w / 2;
                    let cy = hole.y + hole.h / 2;
                    x = cx.saturating_sub(w / 2).min(max_x);
                    y = cy.saturating_sub(h / 2).min(max_y);
                }
            }
        }
    }
    (x, y, w, h)
}

/// Compute destination rectangle `(x, y, w, h)` inside `(dst_w, dst_h)` for the chosen aspect mode,
/// respecting active bezel transparent-hole auto-alignment and user viewport alignment settings.
pub fn compute_dest_rect(
    src_w: usize,
    src_h: usize,
    aspect_ratio: f32,
    dst_w: usize,
    dst_h: usize,
    mode: AspectMode,
) -> (usize, usize, usize, usize) {
    let (align, hole) = current_align_and_hole();
    compute_dest_rect_with_align(src_w, src_h, aspect_ratio, dst_w, dst_h, mode, align, hole)
}

#[inline(always)]
fn scale_rgb_256(px: u32, factor_256: u32) -> u32 {
    let r = (((px >> 16) & 0xFF) * factor_256) >> 8;
    let g = (((px >> 8) & 0xFF) * factor_256) >> 8;
    let b = ((px & 0xFF) * factor_256) >> 8;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

#[inline(always)]
fn lerp_rgb_256(a: u32, b: u32, t: u32) -> u32 {
    if t == 0 {
        return a;
    }
    if t >= 256 || a == b {
        return b;
    }
    let inv = 256 - t;
    let r = ((((a >> 16) & 0xFF) * inv) + (((b >> 16) & 0xFF) * t)) >> 8;
    let g = ((((a >> 8) & 0xFF) * inv) + (((b >> 8) & 0xFF) * t)) >> 8;
    let bl = (((a & 0xFF) * inv) + ((b & 0xFF) * t)) >> 8;
    0xFF00_0000 | (r << 16) | (g << 8) | bl
}

/// Nearest-neighbor blit of an `ARGB8888` core frame into a `dst_w × dst_h` `ARGB8888` canvas.
/// Clears letterbox/pillarbox margins to opaque black (`0xFF00_0000`).
#[allow(clippy::too_many_arguments)]
pub fn blit_to_canvas(
    src: &[u32],
    src_w: usize,
    src_h: usize,
    aspect_ratio: f32,
    dst: &mut [u32],
    dst_w: usize,
    dst_h: usize,
    mode: AspectMode,
) {
    blit_to_canvas_filtered(
        src,
        src_w,
        src_h,
        aspect_ratio,
        dst,
        dst_w,
        dst_h,
        mode,
        VideoFilter::None,
    );
}

/// Blit an `ARGB8888` core frame into `dst_w × dst_h` `ARGB8888` canvas with a zero-alloc integer `VideoFilter`.
#[allow(clippy::too_many_arguments)]
pub fn blit_to_canvas_filtered(
    src: &[u32],
    src_w: usize,
    src_h: usize,
    aspect_ratio: f32,
    dst: &mut [u32],
    dst_w: usize,
    dst_h: usize,
    mode: AspectMode,
    filter: VideoFilter,
) {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return;
    }
    if src.len() < src_w * src_h || dst.len() < dst_w * dst_h {
        return;
    }

    let (dx, dy, dw, dh) = compute_dest_rect(src_w, src_h, aspect_ratio, dst_w, dst_h, mode);
    if dw == 0 || dh == 0 {
        return;
    }

    const BLACK: u32 = 0xFF00_0000;

    if dy > 0 {
        dst[..dy * dst_w].fill(BLACK);
    }
    let bot_y = dy + dh;
    if bot_y < dst_h {
        dst[bot_y * dst_w..dst_h * dst_w].fill(BLACK);
    }

    let mut x_map = [0usize; 2048];
    let x_lut: &[usize] = if dw <= x_map.len() {
        for (i, slot) in x_map[..dw].iter_mut().enumerate() {
            *slot = (i * src_w) / dw;
        }
        &x_map[..dw]
    } else {
        &[]
    };

    let right_start = dx + dw;
    let has_left = dx > 0;
    let has_right = right_start < dst_w;

    let lcd_scale_x = dw / src_w;
    let lcd_scale_y = dh / src_h;
    let lcd_active = matches!(filter, VideoFilter::LcdGrid | VideoFilter::Lcd3x | VideoFilter::Halftone | VideoFilter::Simpletex | VideoFilter::FourPass) && lcd_scale_x >= 2 && lcd_scale_y >= 2;

    let mut sb_x_idx = [0usize; 2048];
    let mut sb_x_frac = [0u16; 2048];
    let sharp_active = filter == VideoFilter::SharpBilinear && dw <= sb_x_idx.len();
    if sharp_active {
        for col in 0..dw {
            let fp = (col * src_w * 256) / dw;
            let idx = (fp >> 8).min(src_w - 1);
            let frac = (fp & 0xFF) as u16;
            let sharp_t = if frac > 192 { (frac - 192) * 4 } else { 0 };
            sb_x_idx[col] = idx;
            sb_x_frac[col] = sharp_t.min(256);
        }
    }

    for row in 0..dh {
        let sy = (row * src_h) / dh;
        let src_row = &src[sy * src_w..(sy + 1) * src_w];
        let dst_row_off = (dy + row) * dst_w;
        let dst_row = &mut dst[dst_row_off..dst_row_off + dst_w];

        if has_left {
            dst_row[..dx].fill(BLACK);
        }
        let target = &mut dst_row[dx..right_start];

        match filter {
            VideoFilter::None => {
                if !x_lut.is_empty() {
                    for (dst_px, &sx) in target.iter_mut().zip(x_lut.iter()) {
                        *dst_px = src_row[sx];
                    }
                } else {
                    for col in 0..dw {
                        target[col] = src_row[(col * src_w) / dw];
                    }
                }
            }
            VideoFilter::Scanline => {
                let odd = (row & 1) == 1;
                if !x_lut.is_empty() {
                    if odd {
                        for (dst_px, &sx) in target.iter_mut().zip(x_lut.iter()) {
                            *dst_px = scale_rgb_256(src_row[sx], 184);
                        }
                    } else {
                        for (dst_px, &sx) in target.iter_mut().zip(x_lut.iter()) {
                            *dst_px = src_row[sx];
                        }
                    }
                } else {
                    for col in 0..dw {
                        let px = src_row[(col * src_w) / dw];
                        target[col] = if odd { scale_rgb_256(px, 184) } else { px };
                    }
                }
            }
            VideoFilter::LcdGrid | VideoFilter::Lcd3x | VideoFilter::Halftone | VideoFilter::Simpletex | VideoFilter::FourPass => {
                if lcd_active {
                    let y_border = (row % lcd_scale_y) == (lcd_scale_y - 1);
                    if y_border {
                        if !x_lut.is_empty() {
                            for (dst_px, &sx) in target.iter_mut().zip(x_lut.iter()) {
                                *dst_px = scale_rgb_256(src_row[sx], 204);
                            }
                        } else {
                            for col in 0..dw {
                                target[col] = scale_rgb_256(src_row[(col * src_w) / dw], 204);
                            }
                        }
                    } else if !x_lut.is_empty() {
                        for (col, (dst_px, &sx)) in target.iter_mut().zip(x_lut.iter()).enumerate() {
                            let px = src_row[sx];
                            *dst_px = if (col % lcd_scale_x) == (lcd_scale_x - 1) {
                                scale_rgb_256(px, 212)
                            } else {
                                px
                            };
                        }
                    } else {
                        for col in 0..dw {
                            let px = src_row[(col * src_w) / dw];
                            target[col] = if (col % lcd_scale_x) == (lcd_scale_x - 1) {
                                scale_rgb_256(px, 212)
                            } else {
                                px
                            };
                        }
                    }
                } else if !x_lut.is_empty() {
                    for (dst_px, &sx) in target.iter_mut().zip(x_lut.iter()) {
                        *dst_px = src_row[sx];
                    }
                } else {
                    for col in 0..dw {
                        target[col] = src_row[(col * src_w) / dw];
                    }
                }
            }
            VideoFilter::SharpBilinear => {
                if sharp_active {
                    let fp_y = (row * src_h * 256) / dh;
                    let sy0 = (fp_y >> 8).min(src_h - 1);
                    let sy1 = (sy0 + 1).min(src_h - 1);
                    let frac_y = fp_y & 0xFF;
                    let ty = if frac_y > 192 { ((frac_y - 192) * 4).min(256) as u32 } else { 0 };
                    let r0 = &src[sy0 * src_w..(sy0 + 1) * src_w];
                    let r1 = &src[sy1 * src_w..(sy1 + 1) * src_w];
                    for col in 0..dw {
                        let sx0 = sb_x_idx[col];
                        let sx1 = (sx0 + 1).min(src_w - 1);
                        let tx = sb_x_frac[col] as u32;
                        let top = lerp_rgb_256(r0[sx0], r0[sx1], tx);
                        target[col] = if ty == 0 || sy0 == sy1 {
                            top
                        } else {
                            let bot = lerp_rgb_256(r1[sx0], r1[sx1], tx);
                            lerp_rgb_256(top, bot, ty)
                        };
                    }
                } else {
                    for col in 0..dw {
                        target[col] = src_row[(col * src_w) / dw];
                    }
                }
            }
        }

        if has_right {
            dst_row[right_start..].fill(BLACK);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_rgb565_xrgb8888_and_0rgb1555_accurately() {
        assert_eq!(rgb565_to_argb8888(0xF800), 0xFFFF_0000);
        assert_eq!(rgb565_to_argb8888(0x07E0), 0xFF00_FF00);
        assert_eq!(rgb565_to_argb8888(0x001F), 0xFF00_00FF);
        assert_eq!(rgb565_to_argb8888(0xFFFF), 0xFFFF_FFFF);
        assert_eq!(rgb565_to_argb8888(0x0000), 0xFF00_0000);

        assert_eq!(xrgb1555_to_argb8888(0x7C00), 0xFFFF_0000);
        assert_eq!(xrgb1555_to_argb8888(0x03E0), 0xFF00_FF00);
        assert_eq!(xrgb1555_to_argb8888(0x001F), 0xFF00_00FF);
        assert_eq!(xrgb1555_to_argb8888(0x7FFF), 0xFFFF_FFFF);

        assert_eq!(xrgb8888_to_argb8888(0x0012_3456), 0xFF12_3456);
    }

    #[test]
    fn converts_strided_frames_for_all_pixel_formats() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&0xF800u16.to_ne_bytes());
        raw.extend_from_slice(&0x07E0u16.to_ne_bytes());
        raw.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]);
        raw.extend_from_slice(&0x001Fu16.to_ne_bytes());
        raw.extend_from_slice(&0xFFFFu16.to_ne_bytes());
        raw.extend_from_slice(&[0x11, 0x22, 0x33, 0x44]);

        let mut out = Vec::new();
        assert!(convert_slice_to_argb8888(&raw, 2, 2, 8, PixelFormat::Rgb565, &mut out));
        assert_eq!(out, vec![0xFFFF_0000, 0xFF00_FF00, 0xFF00_00FF, 0xFFFF_FFFF]);

        let mut raw32 = Vec::new();
        raw32.extend_from_slice(&0x00AB_CDEFu32.to_ne_bytes());
        raw32.extend_from_slice(&0x0001_0203u32.to_ne_bytes());
        assert!(convert_slice_to_argb8888(&raw32, 2, 1, 8, PixelFormat::Xrgb8888, &mut out));
        assert_eq!(out, vec![0xFFAB_CDEF, 0xFF01_0203]);

        let raw15 = 0x7C00u16.to_ne_bytes();
        assert!(convert_slice_to_argb8888(&raw15, 1, 1, 2, PixelFormat::Xrgb1555, &mut out));
        assert_eq!(out, vec![0xFFFF_0000]);
    }

    #[test]
    fn computes_aspect_fit_integer_and_full_rects_for_gba_on_1024x768() {
        let fit = compute_dest_rect_with_align(240, 160, 1.5, 1024, 768, AspectMode::AspectFit, ViewportAlign::Center, None);
        assert_eq!(fit, (0, 42, 1024, 683));

        let int = compute_dest_rect_with_align(240, 160, 1.5, 1024, 768, AspectMode::Integer, ViewportAlign::Center, None);
        assert_eq!(int, (32, 64, 960, 640));

        let full = compute_dest_rect_with_align(240, 160, 1.5, 1024, 768, AspectMode::Full, ViewportAlign::Center, None);
        assert_eq!(full, (0, 0, 1024, 768));
    }

    #[test]
    fn bezel_transparent_hole_detection_and_top_alignment_snap_accurately() {
        // Synthesize a 1024x768 bezel with a top-shifted GBA 4x transparent hole at (32, 20, 960, 640)
        let mut bezel = vec![0xFF10_1820u32; 1024 * 768];
        for y in 20..660 {
            for x in 32..992 {
                bezel[y * 1024 + x] = 0x0000_0000;
            }
        }
        let hole = detect_bezel_transparent_hole(&bezel, 1024, 768).expect("hole detected");
        assert_eq!(hole.x, 32);
        assert_eq!(hole.y, 20);
        assert_eq!(hole.w, 960);
        assert_eq!(hole.h, 640);

        // Auto mode snaps GBA 4x directly into y=20 (leaving 108px chin at bottom)
        let snapped = compute_dest_rect_with_align(
            240, 160, 1.5, 1024, 768, AspectMode::Integer, ViewportAlign::Auto, Some(hole),
        );
        assert_eq!(snapped, (32, 20, 960, 640));

        // AspectFit + Auto fits inside the bezel hole without overflowing/clipping
        let fit_in_hole = compute_dest_rect_with_align(
            240, 160, 1.5, 1024, 768, AspectMode::AspectFit, ViewportAlign::Auto, Some(hole),
        );
        assert_eq!(fit_in_hole, (32, 20, 960, 640));

        // Top(16) mode shifts GBA AspectFit to y=16 (leaving 69px chin at bottom)
        let top_fit = compute_dest_rect_with_align(
            240, 160, 1.5, 1024, 768, AspectMode::AspectFit, ViewportAlign::Top(16), None,
        );
        assert_eq!(top_fit, (0, 16, 1024, 683));

        // Center mode ignores the off-center hole
        let centered = compute_dest_rect_with_align(
            240, 160, 1.5, 1024, 768, AspectMode::Integer, ViewportAlign::Center, Some(hole),
        );
        assert_eq!(centered, (32, 64, 960, 640));
    }

    #[test]
    fn smart_integer_uses_integer_when_coverage_sufficient_and_falls_back_to_aspect_fit() {
        assert_eq!(
            compute_dest_rect_with_align(240, 160, 1.5, 1024, 768, AspectMode::SmartInteger, ViewportAlign::Center, None),
            (32, 64, 960, 640)
        );
        assert_eq!(
            compute_dest_rect_with_align(160, 144, 160.0 / 144.0, 1024, 768, AspectMode::SmartInteger, ViewportAlign::Center, None),
            (112, 24, 800, 720)
        );
        assert_eq!(
            compute_dest_rect_with_align(256, 224, 256.0 / 224.0, 1024, 768, AspectMode::SmartInteger, ViewportAlign::Center, None),
            (128, 48, 768, 672)
        );
        assert_eq!(
            compute_dest_rect_with_align(640, 480, 4.0 / 3.0, 1024, 768, AspectMode::SmartInteger, ViewportAlign::Center, None),
            (0, 0, 1024, 768)
        );
        assert_eq!(
            compute_dest_rect_with_align(320, 400, 4.0 / 3.0, 1024, 768, AspectMode::SmartInteger, ViewportAlign::Center, None),
            (0, 0, 1024, 768)
        );
    }

    #[test]
    fn blits_with_black_letterbox_and_crisp_nearest_pixels() {
        let src = vec![0xFFFF_0000, 0xFF00_FF00, 0xFF00_00FF, 0xFFFF_FFFF];
        let mut dst = vec![0xFF12_3456; 16 * 12];

        blit_to_canvas(&src, 2, 2, 1.0, &mut dst, 16, 12, AspectMode::Integer);
        assert_eq!(dst[0], 0xFF00_0000);
        assert_eq!(dst[1], 0xFF00_0000);
        assert_eq!(dst[14], 0xFF00_0000);
        assert_eq!(dst[15], 0xFF00_0000);
        assert_eq!(dst[2], 0xFFFF_0000);
        assert_eq!(dst[8], 0xFF00_FF00);
        assert_eq!(dst[11 * 16 + 2], 0xFF00_00FF);
        assert_eq!(dst[11 * 16 + 13], 0xFFFF_FFFF);
    }

    #[test]
    fn video_filters_produce_expected_pixels_and_handle_bounds() {
        let src = vec![0xFFFF_FFFF; 2 * 2];
        let mut dst = vec![0xFF00_0000; 8 * 8];

        blit_to_canvas_filtered(&src, 2, 2, 1.0, &mut dst, 8, 8, AspectMode::Full, VideoFilter::Scanline);
        assert_eq!(dst[0], 0xFFFF_FFFF);
        assert!(dst[8] != 0xFFFF_FFFF && dst[8] > 0xFF00_0000);

        blit_to_canvas_filtered(&src, 2, 2, 1.0, &mut dst, 8, 8, AspectMode::Full, VideoFilter::LcdGrid);
        assert_eq!(dst[0], 0xFFFF_FFFF);
        assert!(dst[3] < 0xFFFF_FFFF);
        assert!(dst[3 * 8] < 0xFFFF_FFFF);

        let mixed = vec![0xFFFF_0000, 0xFF00_00FF, 0xFF00_FF00, 0xFFFF_FFFF];
        blit_to_canvas_filtered(&mixed, 2, 2, 1.0, &mut dst, 8, 8, AspectMode::Full, VideoFilter::SharpBilinear);
        assert_eq!(dst[0], 0xFFFF_0000);

        let mut tiny = vec![0u32; 2];
        blit_to_canvas_filtered(&[], 0, 0, 1.0, &mut tiny, 2, 1, AspectMode::Full, VideoFilter::SharpBilinear);
    }

    #[test]
    fn rotates_argb8888_for_all_four_orientations() {
        // 3x2 source:
        // A B C
        // D E F
        let src = vec![1, 2, 3, 4, 5, 6];
        let mut out = Vec::new();

        assert_eq!(rotate_argb8888(&src, 3, 2, 0, &mut out), (3, 2));
        assert_eq!(out, vec![1, 2, 3, 4, 5, 6]);

        // 90° CCW: (x, y) -> (y, w - 1 - x)
        // C F
        // B E
        // A D
        assert_eq!(rotate_argb8888(&src, 3, 2, 1, &mut out), (2, 3));
        assert_eq!(out, vec![3, 6, 2, 5, 1, 4]);

        // 180°: (x, y) -> (w - 1 - x, h - 1 - y)
        // F E D
        // C B A
        assert_eq!(rotate_argb8888(&src, 3, 2, 2, &mut out), (3, 2));
        assert_eq!(out, vec![6, 5, 4, 3, 2, 1]);

        // 270° CCW (90° CW): (x, y) -> (h - 1 - y, x)
        // D A
        // E B
        // F C
        assert_eq!(rotate_argb8888(&src, 3, 2, 3, &mut out), (2, 3));
        assert_eq!(out, vec![4, 1, 5, 2, 6, 3]);

        // Empty / short buffer safety
        assert_eq!(rotate_argb8888(&[1], 3, 2, 1, &mut out), (0, 0));
        assert!(out.is_empty());
    }
}
