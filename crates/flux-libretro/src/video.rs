//! Libretro pixel format conversion (`RGB565` / `XRGB8888` / `0RGB1555` -> `ARGB8888`)
//! and fast nearest-neighbor scaling onto a target `ARGB8888` canvas.

use crate::ffi::{
    RETRO_PIXEL_FORMAT_0RGB1555, RETRO_PIXEL_FORMAT_RGB565, RETRO_PIXEL_FORMAT_XRGB8888,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoFilter {
    #[default]
    None,
    Scanline,
    LcdGrid,
    SharpBilinear,
}

impl VideoFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "无滤镜",
            Self::Scanline => "扫描线",
            Self::LcdGrid => "LCD 点阵",
            Self::SharpBilinear => "锐利柔化",
        }
    }

    pub fn cycle(self, dir: i8) -> Self {
        let all = [Self::None, Self::Scanline, Self::LcdGrid, Self::SharpBilinear];
        let idx = all.iter().position(|&f| f == self).unwrap_or(0);
        let next = if dir < 0 {
            if idx == 0 { all.len() - 1 } else { idx - 1 }
        } else {
            (idx + 1) % all.len()
        };
        all[next]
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
/// `data` must be valid for reading `height` rows of `pitch` bytes (or at least `width * bpp` bytes
/// per row starting at `row * pitch`).
pub unsafe fn convert_raw_frame_to_argb8888(
    data: *const u8,
    width: usize,
    height: usize,
    pitch: usize,
    fmt: PixelFormat,
    out: &mut Vec<u32>,
) {
    if data.is_null() || width == 0 || height == 0 {
        return;
    }
    let bpp = match fmt {
        PixelFormat::Xrgb8888 => 4,
        PixelFormat::Rgb565 | PixelFormat::Xrgb1555 => 2,
    };
    let row_bytes = width.saturating_mul(bpp);
    let stride = pitch.max(row_bytes);
    out.resize(width * height, 0xFF00_0000);

    match fmt {
        PixelFormat::Rgb565 => {
            for y in 0..height {
                let src_row = data.add(y * stride);
                let dst_row = &mut out[y * width..(y + 1) * width];
                for (x, dst_px) in dst_row.iter_mut().enumerate() {
                    let raw = std::ptr::read_unaligned(src_row.add(x * 2) as *const u16);
                    *dst_px = rgb565_to_argb8888(raw);
                }
            }
        }
        PixelFormat::Xrgb1555 => {
            for y in 0..height {
                let src_row = data.add(y * stride);
                let dst_row = &mut out[y * width..(y + 1) * width];
                for (x, dst_px) in dst_row.iter_mut().enumerate() {
                    let raw = std::ptr::read_unaligned(src_row.add(x * 2) as *const u16);
                    *dst_px = xrgb1555_to_argb8888(raw);
                }
            }
        }
        PixelFormat::Xrgb8888 => {
            for y in 0..height {
                let src_row = data.add(y * stride);
                let dst_row = &mut out[y * width..(y + 1) * width];
                for (x, dst_px) in dst_row.iter_mut().enumerate() {
                    let raw = std::ptr::read_unaligned(src_row.add(x * 4) as *const u32);
                    *dst_px = xrgb8888_to_argb8888(raw);
                }
            }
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

/// Compute destination rectangle `(x, y, w, h)` inside `(dst_w, dst_h)` for the chosen aspect mode.
pub fn compute_dest_rect(
    src_w: usize,
    src_h: usize,
    aspect_ratio: f32,
    dst_w: usize,
    dst_h: usize,
    mode: AspectMode,
) -> (usize, usize, usize, usize) {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return (0, 0, 0, 0);
    }
    match mode {
        AspectMode::Full => (0, 0, dst_w, dst_h),
        AspectMode::Integer => compute_integer_rect(src_w, src_h, dst_w, dst_h),
        AspectMode::AspectFit => compute_aspect_fit_rect(src_w, src_h, aspect_ratio, dst_w, dst_h),
        AspectMode::SmartInteger => {
            let scale = (dst_w / src_w).min(dst_h / src_h);
            if scale >= 2 && (src_w * scale * 4 >= dst_w * 3 || src_h * scale * 4 >= dst_h * 3) {
                compute_integer_rect(src_w, src_h, dst_w, dst_h)
            } else {
                compute_aspect_fit_rect(src_w, src_h, aspect_ratio, dst_w, dst_h)
            }
        }
    }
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

    // Clear top and bottom letterbox bands only (avoid touching the destination rect twice).
    if dy > 0 {
        dst[..dy * dst_w].fill(BLACK);
    }
    let bot_y = dy + dh;
    if bot_y < dst_h {
        dst[bot_y * dst_w..dst_h * dst_w].fill(BLACK);
    }

    // Precompute source X lookup table in stack memory (zero heap allocation).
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
    let lcd_active = filter == VideoFilter::LcdGrid && lcd_scale_x >= 2 && lcd_scale_y >= 2;

    // Precompute sharp-bilinear X blend LUT when active.
    let mut sb_x_idx = [0usize; 2048];
    let mut sb_x_frac = [0u16; 2048];
    let sharp_active = filter == VideoFilter::SharpBilinear && dw <= sb_x_idx.len();
    if sharp_active {
        for col in 0..dw {
            // Fixed-point 8-bit fractional coordinate
            let fp = (col * src_w * 256) / dw;
            let idx = (fp >> 8).min(src_w - 1);
            let frac = (fp & 0xFF) as u16;
            // Sharpen: only blend in the outer 25% transition zone to preserve crisp pixel centers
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
            VideoFilter::LcdGrid => {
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
        // Pure red, pure green, pure blue, white, black in RGB565
        assert_eq!(rgb565_to_argb8888(0xF800), 0xFFFF_0000);
        assert_eq!(rgb565_to_argb8888(0x07E0), 0xFF00_FF00);
        assert_eq!(rgb565_to_argb8888(0x001F), 0xFF00_00FF);
        assert_eq!(rgb565_to_argb8888(0xFFFF), 0xFFFF_FFFF);
        assert_eq!(rgb565_to_argb8888(0x0000), 0xFF00_0000);

        // 0RGB1555
        assert_eq!(xrgb1555_to_argb8888(0x7C00), 0xFFFF_0000);
        assert_eq!(xrgb1555_to_argb8888(0x03E0), 0xFF00_FF00);
        assert_eq!(xrgb1555_to_argb8888(0x001F), 0xFF00_00FF);
        assert_eq!(xrgb1555_to_argb8888(0x7FFF), 0xFFFF_FFFF);

        // XRGB8888 forces alpha = 0xFF
        assert_eq!(xrgb8888_to_argb8888(0x0012_3456), 0xFF12_3456);
    }

    #[test]
    fn converts_strided_frames_for_all_pixel_formats() {
        // 2x2 RGB565 with padded pitch = 8 bytes (2 bytes unused per row)
        let mut raw = Vec::new();
        raw.extend_from_slice(&0xF800u16.to_ne_bytes());
        raw.extend_from_slice(&0x07E0u16.to_ne_bytes());
        raw.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]);
        raw.extend_from_slice(&0x001Fu16.to_ne_bytes());
        raw.extend_from_slice(&0xFFFFu16.to_ne_bytes());
        raw.extend_from_slice(&[0x11, 0x22, 0x33, 0x44]);

        let mut out = Vec::new();
        assert!(convert_slice_to_argb8888(
            &raw,
            2,
            2,
            8,
            PixelFormat::Rgb565,
            &mut out
        ));
        assert_eq!(out, vec![0xFFFF_0000, 0xFF00_FF00, 0xFF00_00FF, 0xFFFF_FFFF]);

        // 2x1 XRGB8888
        let mut raw32 = Vec::new();
        raw32.extend_from_slice(&0x00AB_CDEFu32.to_ne_bytes());
        raw32.extend_from_slice(&0x0001_0203u32.to_ne_bytes());
        assert!(convert_slice_to_argb8888(
            &raw32,
            2,
            1,
            8,
            PixelFormat::Xrgb8888,
            &mut out
        ));
        assert_eq!(out, vec![0xFFAB_CDEF, 0xFF01_0203]);

        // 1x1 0RGB1555
        let raw15 = 0x7C00u16.to_ne_bytes();
        assert!(convert_slice_to_argb8888(
            &raw15,
            1,
            1,
            2,
            PixelFormat::Xrgb1555,
            &mut out
        ));
        assert_eq!(out, vec![0xFFFF_0000]);
    }

    #[test]
    fn computes_aspect_fit_integer_and_full_rects_for_gba_on_1024x768() {
        // GBA is 240x160 (3:2 = 1.5)
        let fit = compute_dest_rect(240, 160, 1.5, 1024, 768, AspectMode::AspectFit);
        assert_eq!(fit, (0, 42, 1024, 683));

        let int = compute_dest_rect(240, 160, 1.5, 1024, 768, AspectMode::Integer);
        assert_eq!(int, (32, 64, 960, 640));

        let full = compute_dest_rect(240, 160, 1.5, 1024, 768, AspectMode::Full);
        assert_eq!(full, (0, 0, 1024, 768));
    }

    #[test]
    fn smart_integer_uses_integer_when_coverage_sufficient_and_falls_back_to_aspect_fit() {
        // GBA 240x160 -> 4x = 960x640 (>= 75% of 1024x768) -> Integer
        assert_eq!(
            compute_dest_rect(240, 160, 1.5, 1024, 768, AspectMode::SmartInteger),
            (32, 64, 960, 640)
        );
        // GB 160x144 -> 5x = 800x720 (>= 75% height) -> Integer
        assert_eq!(
            compute_dest_rect(160, 144, 160.0 / 144.0, 1024, 768, AspectMode::SmartInteger),
            (112, 24, 800, 720)
        );
        // SFC 256x224 -> 3x = 768x672 (>= 75% width and height) -> Integer
        assert_eq!(
            compute_dest_rect(256, 224, 256.0 / 224.0, 1024, 768, AspectMode::SmartInteger),
            (128, 48, 768, 672)
        );
        // CPS3 384x224 -> 2x = 768x448 (height 448 < 576 = 75% of 768, width 768 == 75% of 1024 -> wait: 384*2*4 = 3072 == 1024*3!)
        // Use 400x224 or 640x480 (scale=1 < 2) to test AspectFit fallback!
        assert_eq!(
            compute_dest_rect(640, 480, 4.0 / 3.0, 1024, 768, AspectMode::SmartInteger),
            (0, 0, 1024, 768)
        );
        assert_eq!(
            compute_dest_rect(320, 400, 4.0 / 3.0, 1024, 768, AspectMode::SmartInteger),
            (0, 0, 1024, 768)
        );
    }

    #[test]
    fn blits_with_black_letterbox_and_crisp_nearest_pixels() {
        let src = vec![0xFFFF_0000, 0xFF00_FF00, 0xFF00_00FF, 0xFFFF_FFFF]; // 2x2
        let mut dst = vec![0xFF12_3456; 16 * 12]; // 16x12 canvas

        // Integer mode on 16x12 with 2x2 source -> scale 6 -> 12x12 centered at x=2, y=0
        blit_to_canvas(&src, 2, 2, 1.0, &mut dst, 16, 12, AspectMode::Integer);
        // Left & right pillarbox bars are black
        assert_eq!(dst[0], 0xFF00_0000);
        assert_eq!(dst[1], 0xFF00_0000);
        assert_eq!(dst[14], 0xFF00_0000);
        assert_eq!(dst[15], 0xFF00_0000);
        // Top-left quadrant of active area is red, top-right is green
        assert_eq!(dst[2], 0xFFFF_0000);
        assert_eq!(dst[8], 0xFF00_FF00);
        // Bottom-left is blue, bottom-right is white
        assert_eq!(dst[11 * 16 + 2], 0xFF00_00FF);
        assert_eq!(dst[11 * 16 + 13], 0xFFFF_FFFF);
    }

    #[test]
    fn video_filters_produce_expected_pixels_and_handle_bounds() {
        let src = vec![0xFFFF_FFFF; 2 * 2];
        let mut dst = vec![0xFF00_0000; 8 * 8];

        // Scanline darkens odd rows
        blit_to_canvas_filtered(&src, 2, 2, 1.0, &mut dst, 8, 8, AspectMode::Full, VideoFilter::Scanline);
        assert_eq!(dst[0], 0xFFFF_FFFF);
        assert!(dst[8] != 0xFFFF_FFFF && dst[8] > 0xFF00_0000);

        // LcdGrid darkens 4x4 cell borders
        blit_to_canvas_filtered(&src, 2, 2, 1.0, &mut dst, 8, 8, AspectMode::Full, VideoFilter::LcdGrid);
        assert_eq!(dst[0], 0xFFFF_FFFF);
        assert!(dst[3] < 0xFFFF_FFFF);
        assert!(dst[3 * 8] < 0xFFFF_FFFF);

        // SharpBilinear with mixed colors
        let mixed = vec![0xFFFF_0000, 0xFF00_00FF, 0xFF00_FF00, 0xFFFF_FFFF];
        blit_to_canvas_filtered(&mixed, 2, 2, 1.0, &mut dst, 8, 8, AspectMode::Full, VideoFilter::SharpBilinear);
        assert_eq!(dst[0], 0xFFFF_0000);

        // Empty/undersized bounds never panic
        let mut tiny = vec![0u32; 2];
        blit_to_canvas_filtered(&[], 0, 0, 1.0, &mut tiny, 2, 1, AspectMode::Full, VideoFilter::SharpBilinear);
    }
}
