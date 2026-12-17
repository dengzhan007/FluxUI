//! Fast 1024x768 ARGB8888 software canvas with fontdue CJK text, PNG decoding,
//! soft radial ambient glow, multi-ring drop shadows, 1px hairline strokes, and vector badges.

use fontdue::{Font, FontSettings};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

pub const SCREEN_W: usize = 1024;
pub const SCREEN_H: usize = 768;

pub fn parse_hex_color(hex: &str, fallback: u32) -> u32 {
    let s = hex.trim().trim_start_matches('#');
    if s.len() != 6 {
        return fallback;
    }
    u32::from_str_radix(s, 16)
        .map(|rgb| 0xFF00_0000 | rgb)
        .unwrap_or(fallback)
}

#[inline]
pub fn with_alpha(color: u32, alpha: u8) -> u32 {
    ((alpha as u32) << 24) | (color & 0x00FF_FFFF)
}

#[inline]
pub fn blend_pixel(dst: u32, src: u32) -> u32 {
    let a = (src >> 24) & 0xFF;
    if a == 0 {
        return dst;
    }
    if a == 255 {
        return src;
    }
    let inv = 255 - a;
    let r = (((src >> 16) & 0xFF) * a + ((dst >> 16) & 0xFF) * inv) / 255;
    let g = (((src >> 8) & 0xFF) * a + ((dst >> 8) & 0xFF) * inv) / 255;
    let b = ((src & 0xFF) * a + (dst & 0xFF) * inv) / 255;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

pub struct DecodedImage {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

pub fn load_png(path: &Path) -> Option<DecodedImage> {
    let file = fs::File::open(path).ok()?;
    let decoder = png::Decoder::new(file);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let bytes = &buf[..info.buffer_size()];
    let w = info.width as usize;
    let h = info.height as usize;
    let mut pixels = Vec::with_capacity(w * h);
    match info.color_type {
        png::ColorType::Rgba => {
            for c in bytes.chunks_exact(4) {
                pixels.push(
                    ((c[3] as u32) << 24)
                        | ((c[0] as u32) << 16)
                        | ((c[1] as u32) << 8)
                        | c[2] as u32,
                );
            }
        }
        png::ColorType::Rgb => {
            for c in bytes.chunks_exact(3) {
                pixels.push(
                    0xFF00_0000 | ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32,
                );
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for c in bytes.chunks_exact(2) {
                let v = c[0] as u32;
                pixels.push(((c[1] as u32) << 24) | (v << 16) | (v << 8) | v);
            }
        }
        png::ColorType::Grayscale => {
            for &v in bytes {
                let v = v as u32;
                pixels.push(0xFF00_0000 | (v << 16) | (v << 8) | v);
            }
        }
        _ => return None,
    }
    Some(DecodedImage {
        width: w,
        height: h,
        pixels,
    })
}

pub struct Canvas {
    pub pixels: Vec<u32>,
    font: Option<Font>,
    glyph_cache: HashMap<(char, u16), (fontdue::Metrics, Vec<u8>)>,
}

impl Canvas {
    pub fn new() -> Self {
        let font = load_system_font(None);
        Self {
            pixels: vec![0xFF0D_1016; SCREEN_W * SCREEN_H],
            font,
            glyph_cache: HashMap::with_capacity(512),
        }
    }

    pub fn set_custom_font(&mut self, path: Option<&Path>) {
        if let Some(f) = load_system_font(path) {
            self.font = Some(f);
            self.glyph_cache.clear();
        }
    }

    pub fn clear_gradient(&mut self, top: u32, bottom: u32) {
        let tr = ((top >> 16) & 0xFF) as i32;
        let tg = ((top >> 8) & 0xFF) as i32;
        let tb = (top & 0xFF) as i32;
        let br = ((bottom >> 16) & 0xFF) as i32;
        let bg = ((bottom >> 8) & 0xFF) as i32;
        let bb = (bottom & 0xFF) as i32;

        for y in 0..SCREEN_H {
            let t = y as i32;
            let h = SCREEN_H as i32;
            let r = (tr + (br - tr) * t / h) as u32;
            let g = (tg + (bg - tg) * t / h) as u32;
            let b = (tb + (bb - tb) * t / h) as u32;
            let row_color = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            let start = y * SCREEN_W;
            self.pixels[start..start + SCREEN_W].fill(row_color);
        }
    }

    /// Subtle quadratic falloff radial ambient glow for magazine depth.
    pub fn draw_radial_glow(&mut self, cx: i32, cy: i32, radius: i32, rgb: u32, max_alpha: f32) {
        if radius <= 0 || max_alpha <= 0.005 {
            return;
        }
        let max_a = (max_alpha.clamp(0.0, 1.0) * 255.0) as i64;
        let r2 = (radius as i64) * (radius as i64);
        let x0 = (cx - radius).max(0);
        let y0 = (cy - radius).max(0);
        let x1 = (cx + radius).min(SCREEN_W as i32);
        let y1 = (cy + radius).min(SCREEN_H as i32);
        let base_rgb = rgb & 0x00FF_FFFF;

        for py in y0..y1 {
            let dy = (py - cy) as i64;
            let dy2 = dy * dy;
            let row = py as usize * SCREEN_W;
            for px in x0..x1 {
                let dx = (px - cx) as i64;
                let d2 = dx * dx + dy2;
                if d2 >= r2 {
                    continue;
                }
                let rem = r2 - d2;
                // Smooth quadratic falloff: ((r2 - d2) / r2)^2
                let falloff = (rem * rem) / (r2 * (r2 / 256).max(1));
                let a = ((max_a * falloff) / 256).clamp(0, 255) as u32;
                if a > 0 {
                    self.pixels[row + px as usize] =
                        blend_pixel(self.pixels[row + px as usize], (a << 24) | base_rgb);
                }
            }
        }
    }

    /// Layered soft drop shadow for floating cards and covers.
    pub fn draw_drop_shadow(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        radius: i32,
        strength: f32,
    ) {
        if strength <= 0.01 {
            return;
        }
        let rings = [(14, 18, 0.18), (9, 12, 0.28), (4, 6, 0.42)];
        for (spread, y_off, weight) in rings {
            let a = (strength.clamp(0.0, 1.0) * weight * 255.0) as u8;
            if a == 0 {
                continue;
            }
            self.fill_round_rect(
                x - spread / 2,
                y + y_off - spread / 2,
                w + spread,
                h + spread,
                radius + spread / 2,
                (a as u32) << 24,
            );
        }
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let x1 = (x + w).min(SCREEN_W as i32).max(0) as usize;
        let y1 = (y + h).min(SCREEN_H as i32).max(0) as usize;
        let a = (color >> 24) & 0xFF;
        if a == 0 {
            return;
        }
        for py in y0..y1 {
            let row = py * SCREEN_W;
            if a == 255 {
                self.pixels[row + x0..row + x1].fill(color);
            } else {
                for px in x0..x1 {
                    self.pixels[row + px] = blend_pixel(self.pixels[row + px], color);
                }
            }
        }
    }

    pub fn fill_round_rect(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, color: u32) {
        if w <= 0 || h <= 0 || (color >> 24) == 0 {
            return;
        }
        let r = r.min(w / 2).min(h / 2).max(0);
        if r == 0 {
            self.fill_rect(x, y, w, h, color);
            return;
        }
        let r2 = r * r;
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(SCREEN_W as i32);
        let y1 = (y + h).min(SCREEN_H as i32);
        for py in y0..y1 {
            let dy = if py < y + r {
                (y + r) - py
            } else if py >= y + h - r {
                py - (y + h - r - 1)
            } else {
                0
            };
            let row = py as usize * SCREEN_W;
            for px in x0..x1 {
                let dx = if px < x + r {
                    (x + r) - px
                } else if px >= x + w - r {
                    px - (x + w - r - 1)
                } else {
                    0
                };
                if dx == 0 || dy == 0 || dx * dx + dy * dy <= r2 {
                    self.pixels[row + px as usize] =
                        blend_pixel(self.pixels[row + px as usize], color);
                }
            }
        }
    }

    /// Crisp 1px rounded outline stroke for subtle glass/paper edges.
    pub fn stroke_round_rect(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, color: u32) {
        if w <= 2 || h <= 2 || (color >> 24) == 0 {
            return;
        }
        let r = r.min(w / 2).min(h / 2).max(0);
        let r_out2 = r * r;
        let r_in = (r - 1).max(0);
        let r_in2 = r_in * r_in;
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(SCREEN_W as i32);
        let y1 = (y + h).min(SCREEN_H as i32);

        for py in y0..y1 {
            let on_tb = py == y || py == y + h - 1;
            let dy = if py < y + r {
                (y + r) - py
            } else if py >= y + h - r {
                py - (y + h - r - 1)
            } else {
                0
            };
            let row = py as usize * SCREEN_W;
            for px in x0..x1 {
                let on_lr = px == x || px == x + w - 1;
                let dx = if px < x + r {
                    (x + r) - px
                } else if px >= x + w - r {
                    px - (x + w - r - 1)
                } else {
                    0
                };
                let draw_px = if dx == 0 && dy == 0 {
                    on_tb || on_lr
                } else if dx == 0 {
                    on_tb
                } else if dy == 0 {
                    on_lr
                } else {
                    let d2 = dx * dx + dy * dy;
                    d2 <= r_out2 && d2 >= r_in2
                };
                if draw_px {
                    self.pixels[row + px as usize] =
                        blend_pixel(self.pixels[row + px as usize], color);
                }
            }
        }
    }

    pub fn fill_circle(&mut self, cx: i32, cy: i32, r: i32, color: u32) {
        self.fill_round_rect(cx - r, cy - r, r * 2, r * 2, r, color);
    }

    pub fn stroke_circle(&mut self, cx: i32, cy: i32, r: i32, color: u32) {
        self.stroke_round_rect(cx - r, cy - r, r * 2, r * 2, r, color);
    }

    /// Draw image fitted inside box; returns actual drawn `(ox, oy, dw, dh)` for shadow/border alignment.
    pub fn draw_image_fit(
        &mut self,
        img: &DecodedImage,
        x: i32,
        y: i32,
        max_w: i32,
        max_h: i32,
    ) -> (i32, i32, i32, i32) {
        if img.width == 0 || img.height == 0 || max_w <= 0 || max_h <= 0 {
            return (x, y, 0, 0);
        }
        let scale_w = max_w as f32 / img.width as f32;
        let scale_h = max_h as f32 / img.height as f32;
        let scale = scale_w.min(scale_h);
        let dw = ((img.width as f32 * scale) as i32).max(1);
        let dh = ((img.height as f32 * scale) as i32).max(1);
        let ox = x + (max_w - dw) / 2;
        let oy = y + (max_h - dh) / 2;

        for dy in 0..dh {
            let py = oy + dy;
            if py < 0 || py >= SCREEN_H as i32 {
                continue;
            }
            let sy = (dy as usize * img.height) / dh as usize;
            let row = py as usize * SCREEN_W;
            let src_row = sy * img.width;
            for dx in 0..dw {
                let px = ox + dx;
                if px < 0 || px >= SCREEN_W as i32 {
                    continue;
                }
                let sx = (dx as usize * img.width) / dw as usize;
                let src = img.pixels[src_row + sx];
                self.pixels[row + px as usize] = blend_pixel(self.pixels[row + px as usize], src);
            }
        }
        (ox, oy, dw, dh)
    }

    pub fn measure_text(&mut self, size: u16, text: &str) -> i32 {
        let Some(font) = self.font.as_ref() else {
            return 0;
        };
        let mut w = 0.0f32;
        for ch in text.chars() {
            if ch == '\n' {
                break;
            }
            let key = (ch, size);
            if !self.glyph_cache.contains_key(&key) {
                let (metrics, bitmap) = font.rasterize(ch, size as f32);
                self.glyph_cache.insert(key, (metrics, bitmap));
            }
            w += self.glyph_cache[&key].0.advance_width;
        }
        w.ceil() as i32
    }

    pub fn draw_text_centered(
        &mut self,
        cx: i32,
        y: i32,
        size: u16,
        color: u32,
        max_w: i32,
        text: &str,
    ) {
        let tw = self.measure_text(size, text).min(max_w);
        self.draw_text(cx - tw / 2, y, size, color, max_w, text);
    }

    pub fn draw_text(&mut self, x: i32, y: i32, size: u16, color: u32, max_w: i32, text: &str) {
        let Some(font) = self.font.as_ref() else {
            return;
        };
        let mut cursor_x = x as f32;
        let baseline = y as f32 + size as f32 * 0.85;
        let limit_x = (x + max_w) as f32;

        for ch in text.chars() {
            if ch == '\n' {
                break;
            }
            let key = (ch, size);
            if !self.glyph_cache.contains_key(&key) {
                let (metrics, bitmap) = font.rasterize(ch, size as f32);
                self.glyph_cache.insert(key, (metrics, bitmap));
            }
            let (metrics, bitmap) = &self.glyph_cache[&key];
            if cursor_x + metrics.advance_width > limit_x {
                break;
            }
            let gx = cursor_x.round() as i32 + metrics.xmin;
            let gy = baseline.round() as i32 - metrics.height as i32 - metrics.ymin;
            let cr = (color >> 16) & 0xFF;
            let cg = (color >> 8) & 0xFF;
            let cb = color & 0xFF;
            let base_a = (color >> 24) & 0xFF;

            for row_i in 0..metrics.height {
                let py = gy + row_i as i32;
                if py < 0 || py >= SCREEN_H as i32 {
                    continue;
                }
                let row_off = py as usize * SCREEN_W;
                for col_i in 0..metrics.width {
                    let px = gx + col_i as i32;
                    if px < 0 || px >= SCREEN_W as i32 {
                        continue;
                    }
                    let cov = bitmap[row_i * metrics.width + col_i] as u32;
                    if cov == 0 {
                        continue;
                    }
                    let a = (cov * base_a) / 255;
                    let src = (a << 24) | (cr << 16) | (cg << 8) | cb;
                    self.pixels[row_off + px as usize] =
                        blend_pixel(self.pixels[row_off + px as usize], src);
                }
            }
            cursor_x += metrics.advance_width;
        }
    }
}

fn load_system_font(custom: Option<&Path>) -> Option<Font> {
    if let Some(p) = custom {
        if let Ok(bytes) = fs::read(p) {
            if let Ok(font) = Font::from_bytes(bytes, FontSettings::default()) {
                return Some(font);
            }
        }
    }
    let candidates = [
        "/usr/share/baseos/boot-cjk.ttc",
        "/usr/share/baseos/boot.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = fs::read(path) {
            if let Ok(font) = Font::from_bytes(bytes, FontSettings::default()) {
                return Some(font);
            }
        }
    }
    None
}
