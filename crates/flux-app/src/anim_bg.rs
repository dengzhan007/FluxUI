//! Bounded low-FPS animated background decoder (GIF87a/89a & APNG) for FluxUI themes.
//!
//! Designed for low-RAM embedded handhelds (RK3562 / Pocket AIS):
//! - Zero external crate additions (uses existing `png` crate for APNG + pure-Rust GIF LZW).
//! - Hard memory caps: max 60 frames, up to native 1024px longest edge with 64 MiB adaptive decoded budget, max 16 MiB source file.
//! - Static PNGs with 1 frame return `None` when `require_multi_frame == true` so existing
//!   static theme wallpapers keep using the fast static wallpaper path unchanged.

use std::fs;
use std::io::Cursor;
use std::path::Path;

pub const MAX_ANIM_BG_FRAMES: usize = 60;
pub const MAX_ANIM_BG_DIM: usize = 1024;
pub const MAX_ANIM_BG_FILE_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_ANIM_BG_DECODED_BYTES: usize = 64 * 1024 * 1024;
const MIN_FRAME_DELAY_MS: u32 = 20;
const DEFAULT_FRAME_DELAY_MS: u32 = 100;

#[derive(Debug, Clone)]
pub struct AnimatedBgFrame {
    /// Pre-scaled `0xAARRGGBB` pixels (`width * height`).
    pub pixels: Vec<u32>,
    /// Native frame delay in milliseconds (clamped to `>= 20ms`).
    pub delay_ms: u32,
}

#[derive(Debug, Clone)]
pub struct AnimatedBg {
    pub width: usize,
    pub height: usize,
    pub frames: Vec<AnimatedBgFrame>,
    pub total_duration_ms: u64,
}

impl AnimatedBg {
    /// Load an animated GIF or APNG from disk with strict file size, frame count, and dimension caps.
    ///
    /// When `require_multi_frame` is `true`, single-frame files return `None` so static `.png`
    /// wallpapers fall through to the normal static background pipeline.
    pub fn load_from_file(path: &Path, require_multi_frame: bool) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_ANIM_BG_FILE_BYTES {
            return None;
        }
        let bytes = fs::read(path).ok()?;
        Self::load_from_bytes(&bytes, require_multi_frame)
    }

    pub fn load_from_bytes(bytes: &[u8], require_multi_frame: bool) -> Option<Self> {
        if bytes.len() < 8 {
            return None;
        }
        let decoded = if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            decode_gif(bytes)
        } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            decode_apng(bytes, require_multi_frame)
        } else {
            None
        }?;
        if require_multi_frame && decoded.frames.len() < 2 {
            return None;
        }
        if decoded.frames.is_empty() || decoded.width == 0 || decoded.height == 0 {
            return None;
        }
        Some(decoded)
    }

    pub fn from_frames(width: usize, height: usize, frames: Vec<AnimatedBgFrame>) -> Option<Self> {
        if width == 0 || height == 0 || frames.is_empty() {
            return None;
        }
        let total_duration_ms: u64 = frames
            .iter()
            .map(|f| f.delay_ms.max(MIN_FRAME_DELAY_MS) as u64)
            .sum::<u64>()
            .max(MIN_FRAME_DELAY_MS as u64);
        Some(Self {
            width,
            height,
            frames,
            total_duration_ms,
        })
    }

    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Resolve which frame index should be displayed at `elapsed_ms`, respecting `fps_cap`.
    ///
    /// `fps_cap` limits playback cadence (e.g. 15 FPS -> minimum 66ms per step) so animated
    /// backgrounds never saturate CPU on handheld hardware.
    pub fn frame_index_at(&self, elapsed_ms: u64, fps_cap: u8) -> usize {
        if self.frames.len() <= 1 {
            return 0;
        }
        let min_step_ms = if fps_cap == 0 {
            MIN_FRAME_DELAY_MS as u64
        } else {
            (1000u64 / (fps_cap as u64).clamp(1, 30)).max(MIN_FRAME_DELAY_MS as u64)
        };
        let total: u64 = self
            .frames
            .iter()
            .map(|f| (f.delay_ms as u64).max(min_step_ms))
            .sum::<u64>()
            .max(min_step_ms);
        let mut t = elapsed_ms % total;
        for (idx, frame) in self.frames.iter().enumerate() {
            let dur = (frame.delay_ms as u64).max(min_step_ms);
            if t < dur {
                return idx;
            }
            t -= dur;
        }
        0
    }

    /// Blit frame `frame_idx` onto `dst` (`dst_w * dst_h` ARGB8888) using cover-crop scaling
    /// and a dark dim veil (`dim` in `0.0..=0.85`). Always writes opaque `0xFF_RRGGBB` pixels.
    pub fn blit_cover(
        &self,
        frame_idx: usize,
        dst: &mut [u32],
        dst_w: usize,
        dst_h: usize,
        dim: f32,
    ) {
        if dst_w == 0 || dst_h == 0 || dst.len() < dst_w * dst_h || self.frames.is_empty() {
            return;
        }
        let frame = &self.frames[frame_idx.min(self.frames.len() - 1)];
        let sw = self.width;
        let sh = self.height;
        if sw == 0 || sh == 0 || frame.pixels.len() < sw * sh {
            return;
        }

        let keep = ((1.0 - dim.clamp(0.0, 0.85)) * 256.0).round() as u32;

        // Fast 1:1 native-resolution path (zero resampling blur for 1024x768 assets).
        if sw == dst_w && sh == dst_h {
            let n = dst_w * dst_h;
            if keep >= 255 {
                for (d, &px) in dst[..n].iter_mut().zip(frame.pixels[..n].iter()) {
                    *d = 0xFF00_0000 | (px & 0x00FF_FFFF);
                }
            } else {
                for (d, &px) in dst[..n].iter_mut().zip(frame.pixels[..n].iter()) {
                    let r = (((px >> 16) & 0xFF) * keep) >> 8;
                    let g = (((px >> 8) & 0xFF) * keep) >> 8;
                    let b = ((px & 0xFF) * keep) >> 8;
                    *d = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                }
            }
            return;
        }

        // Cover-crop source rect preserving aspect ratio.
        let src_ar = sw as f32 / sh as f32;
        let dst_ar = dst_w as f32 / dst_h as f32;
        let (crop_x, crop_y, crop_w, crop_h) = if src_ar > dst_ar {
            let cw = ((sh as f32 * dst_ar).round() as usize).clamp(1, sw);
            ((sw - cw) / 2, 0, cw, sh)
        } else {
            let ch = ((sw as f32 / dst_ar).round() as usize).clamp(1, sh);
            (0, (sh - ch) / 2, sw, ch)
        };
        let x_map: Vec<usize> = (0..dst_w)
            .map(|x| (crop_x + (x * crop_w) / dst_w).min(sw - 1))
            .collect();

        for y in 0..dst_h {
            let sy = (crop_y + (y * crop_h) / dst_h).min(sh - 1);
            let src_row = &frame.pixels[sy * sw..(sy + 1) * sw];
            let dst_row = &mut dst[y * dst_w..(y + 1) * dst_w];
            if keep >= 255 {
                for (dx, &sx) in x_map.iter().enumerate() {
                    dst_row[dx] = 0xFF00_0000 | (src_row[sx] & 0x00FF_FFFF);
                }
            } else {
                for (dx, &sx) in x_map.iter().enumerate() {
                    let px = src_row[sx];
                    let r = (((px >> 16) & 0xFF) * keep) >> 8;
                    let g = (((px >> 8) & 0xFF) * keep) >> 8;
                    let b = ((px & 0xFF) * keep) >> 8;
                    dst_row[dx] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                }
            }
        }
    }
}

/// Compute adaptive decoded frame dimensions for `(sw, sh)` across `frame_count` frames:
/// - Preserves up to native `MAX_ANIM_BG_DIM` (1024px) for short loops (<= 21 frames at 1024x768).
/// - Automatically scales down proportionally when `dw * dh * 4 * frames` would exceed
///   `MAX_ANIM_BG_DECODED_BYTES` (64 MiB), preventing OOM on 1 GB handhelds.
pub fn compute_target_dims(sw: usize, sh: usize, frame_count: usize) -> (usize, usize) {
    if sw == 0 || sh == 0 {
        return (0, 0);
    }
    let frames = frame_count.clamp(1, MAX_ANIM_BG_FRAMES);
    let mut dw = sw;
    let mut dh = sh;
    if dw > MAX_ANIM_BG_DIM || dh > MAX_ANIM_BG_DIM {
        let scale = MAX_ANIM_BG_DIM as f64 / dw.max(dh) as f64;
        dw = ((dw as f64 * scale).round() as usize).clamp(1, MAX_ANIM_BG_DIM);
        dh = ((dh as f64 * scale).round() as usize).clamp(1, MAX_ANIM_BG_DIM);
    }
    let total_bytes = (dw as u64)
        .saturating_mul(dh as u64)
        .saturating_mul(4)
        .saturating_mul(frames as u64);
    if total_bytes > MAX_ANIM_BG_DECODED_BYTES as u64 {
        let scale = (MAX_ANIM_BG_DECODED_BYTES as f64 / total_bytes as f64).sqrt();
        dw = ((dw as f64 * scale).floor() as usize).clamp(1, MAX_ANIM_BG_DIM);
        dh = ((dh as f64 * scale).floor() as usize).clamp(1, MAX_ANIM_BG_DIM);
    }
    (dw, dh)
}

fn downscale_argb_to(
    src: &[u32],
    sw: usize,
    sh: usize,
    dw: usize,
    dh: usize,
) -> (usize, usize, Vec<u32>) {
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return (0, 0, Vec::new());
    }
    if sw == dw && sh == dh {
        return (sw, sh, src.to_vec());
    }
    let mut out = vec![0xFF00_0000u32; dw * dh];
    for y in 0..dh {
        let sy = (y * sh / dh).min(sh - 1);
        let srow = &src[sy * sw..(sy + 1) * sw];
        let drow = &mut out[y * dw..(y + 1) * dw];
        for x in 0..dw {
            let sx = (x * sw / dw).min(sw - 1);
            drow[x] = srow[sx];
        }
    }
    (dw, dh, out)
}

/// Fast single-pass count of GIF image descriptors starting at `pos` (capped at `MAX_ANIM_BG_FRAMES`).
fn count_gif_frames(bytes: &[u8], mut pos: usize) -> usize {
    let mut count = 0usize;
    while pos < bytes.len() && count < MAX_ANIM_BG_FRAMES {
        let marker = bytes[pos];
        pos += 1;
        match marker {
            0x3B => break,
            0x21 => {
                if pos >= bytes.len() {
                    break;
                }
                pos += 1; // extension label
                pos = skip_gif_sub_blocks(bytes, pos);
            }
            0x2C => {
                if pos + 9 > bytes.len() {
                    break;
                }
                let img_packed = bytes[pos + 8];
                pos += 9;
                if (img_packed & 0x80) != 0 {
                    let lct_len = 1usize << ((img_packed & 0x07) + 1);
                    pos = pos.saturating_add(lct_len * 3);
                }
                if pos >= bytes.len() {
                    break;
                }
                pos += 1; // min_code_size
                pos = skip_gif_sub_blocks(bytes, pos);
                count += 1;
            }
            0x00 => continue,
            _ => break,
        }
    }
    count.max(1)
}

#[inline]
fn alpha_over_argb(dst: u32, src: u32) -> u32 {
    let sa = (src >> 24) & 0xFF;
    if sa == 0 {
        return dst;
    }
    if sa == 255 {
        return src;
    }
    let inv = 255 - sa;
    let sr = (src >> 16) & 0xFF;
    let sg = (src >> 8) & 0xFF;
    let sb = src & 0xFF;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;
    let r = (sr * sa + dr * inv) / 255;
    let g = (sg * sa + dg * inv) / 255;
    let b = (sb * sa + db * inv) / 255;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

// ---------------------------------------------------------------------------
// APNG decoder (powered by existing `png = "0.17"` crate)
// ---------------------------------------------------------------------------

fn decode_apng(bytes: &[u8], require_multi_frame: bool) -> Option<AnimatedBg> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;

    let (canvas_w, canvas_h, num_frames) = {
        let info = reader.info();
        let w = info.width as usize;
        let h = info.height as usize;
        let n = info
            .animation_control()
            .map(|ac| ac.num_frames as usize)
            .unwrap_or(1);
        (w, h, n)
    };
    if canvas_w == 0 || canvas_h == 0 || canvas_w > 4096 || canvas_h > 4096 {
        return None;
    }
    if require_multi_frame && num_frames < 2 {
        return None;
    }

    let max_frames = num_frames.clamp(1, MAX_ANIM_BG_FRAMES);
    let (target_w, target_h) = compute_target_dims(canvas_w, canvas_h, max_frames);
    let mut canvas = vec![0xFF00_0000u32; canvas_w * canvas_h];
    let mut buf = vec![0u8; reader.output_buffer_size().max(canvas_w * canvas_h * 4)];
    let mut frames = Vec::with_capacity(max_frames);
    let mut out_w = 0usize;
    let mut out_h = 0usize;

    for _ in 0..max_frames {
        let out_info = match reader.next_frame(&mut buf) {
            Ok(info) => info,
            Err(_) => break,
        };
        let fc = reader.info().frame_control().copied();
        let fw = out_info.width as usize;
        let fh = out_info.height as usize;
        let x_off = fc.map(|f| f.x_offset as usize).unwrap_or(0);
        let y_off = fc.map(|f| f.y_offset as usize).unwrap_or(0);
        let delay_ms = fc
            .map(|f| {
                let den = if f.delay_den == 0 {
                    100u32
                } else {
                    f.delay_den as u32
                };
                ((f.delay_num as u32).saturating_mul(1000) / den).max(MIN_FRAME_DELAY_MS)
            })
            .unwrap_or(DEFAULT_FRAME_DELAY_MS);
        let blend_over = fc
            .map(|f| f.blend_op == png::BlendOp::Over)
            .unwrap_or(false);
        let dispose = fc.map(|f| f.dispose_op).unwrap_or(png::DisposeOp::None);

        let prev_canvas = if dispose == png::DisposeOp::Previous {
            Some(canvas.clone())
        } else {
            None
        };

        let raw = &buf[..out_info.buffer_size()];
        let stride = out_info.line_size;
        for py in 0..fh {
            let dy = y_off + py;
            if dy >= canvas_h {
                break;
            }
            let row = &raw[py * stride..((py + 1) * stride).min(raw.len())];
            for px in 0..fw {
                let dx = x_off + px;
                if dx >= canvas_w {
                    break;
                }
                let src = match out_info.color_type {
                    png::ColorType::Rgba => {
                        let o = px * 4;
                        if o + 3 >= row.len() {
                            continue;
                        }
                        ((row[o + 3] as u32) << 24)
                            | ((row[o] as u32) << 16)
                            | ((row[o + 1] as u32) << 8)
                            | (row[o + 2] as u32)
                    }
                    png::ColorType::Rgb => {
                        let o = px * 3;
                        if o + 2 >= row.len() {
                            continue;
                        }
                        0xFF00_0000
                            | ((row[o] as u32) << 16)
                            | ((row[o + 1] as u32) << 8)
                            | (row[o + 2] as u32)
                    }
                    png::ColorType::GrayscaleAlpha => {
                        let o = px * 2;
                        if o + 1 >= row.len() {
                            continue;
                        }
                        let g = row[o] as u32;
                        ((row[o + 1] as u32) << 24) | (g << 16) | (g << 8) | g
                    }
                    png::ColorType::Grayscale => {
                        if px >= row.len() {
                            continue;
                        }
                        let g = row[px] as u32;
                        0xFF00_0000 | (g << 16) | (g << 8) | g
                    }
                    png::ColorType::Indexed => continue,
                };
                let dst_idx = dy * canvas_w + dx;
                canvas[dst_idx] = if blend_over {
                    alpha_over_argb(canvas[dst_idx], src)
                } else {
                    0xFF00_0000 | (src & 0x00FF_FFFF)
                };
            }
        }

        let (dw, dh, scaled) = downscale_argb_to(&canvas, canvas_w, canvas_h, target_w, target_h);
        out_w = dw;
        out_h = dh;
        frames.push(AnimatedBgFrame {
            pixels: scaled,
            delay_ms,
        });

        match dispose {
            png::DisposeOp::Background => {
                for py in 0..fh {
                    let dy = y_off + py;
                    if dy >= canvas_h {
                        break;
                    }
                    for px in 0..fw {
                        let dx = x_off + px;
                        if dx >= canvas_w {
                            break;
                        }
                        canvas[dy * canvas_w + dx] = 0xFF00_0000;
                    }
                }
            }
            png::DisposeOp::Previous => {
                if let Some(prev) = prev_canvas {
                    canvas = prev;
                }
            }
            png::DisposeOp::None => {}
        }
    }

    AnimatedBg::from_frames(out_w, out_h, frames)
}

// ---------------------------------------------------------------------------
// Pure-Rust bounded GIF87a/89a decoder (LZW + GCE disposal + interlace)
// ---------------------------------------------------------------------------

fn read_u16_le(bytes: &[u8], pos: usize) -> Option<u16> {
    let slice = bytes.get(pos..pos + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn skip_gif_sub_blocks(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() {
        let len = bytes[pos] as usize;
        pos += 1;
        if len == 0 {
            break;
        }
        pos = (pos + len).min(bytes.len());
    }
    pos
}

fn read_gif_sub_blocks(bytes: &[u8], mut pos: usize, out: &mut Vec<u8>) -> usize {
    out.clear();
    while pos < bytes.len() {
        let len = bytes[pos] as usize;
        pos += 1;
        if len == 0 {
            break;
        }
        let end = (pos + len).min(bytes.len());
        out.extend_from_slice(&bytes[pos..end]);
        pos = end;
    }
    pos
}

fn decode_gif_lzw(data: &[u8], min_code_size: u8, max_pixels: usize) -> Option<Vec<u8>> {
    if !(2..=8).contains(&min_code_size) {
        return None;
    }
    let clear_code: u16 = 1u16 << min_code_size;
    let eoi_code: u16 = clear_code + 1;

    let mut prefix = [0u16; 4096];
    let mut suffix = [0u8; 4096];
    let mut stack = [0u8; 4096];

    let mut code_size = min_code_size + 1;
    let mut next_code = eoi_code + 1;
    let mut prev_code: Option<u16> = None;
    let mut first_char: u8 = 0;

    let mut bit_buf: u32 = 0;
    let mut bits_in_buf: u8 = 0;
    let mut byte_pos: usize = 0;

    let mut out = Vec::with_capacity(max_pixels.min(65536));

    loop {
        while bits_in_buf < code_size {
            if byte_pos >= data.len() {
                return Some(out);
            }
            bit_buf |= (data[byte_pos] as u32) << bits_in_buf;
            bits_in_buf += 8;
            byte_pos += 1;
        }
        let mask = (1u32 << code_size) - 1;
        let code = (bit_buf & mask) as u16;
        bit_buf >>= code_size;
        bits_in_buf -= code_size;

        if code == clear_code {
            code_size = min_code_size + 1;
            next_code = eoi_code + 1;
            prev_code = None;
            continue;
        }
        if code == eoi_code {
            break;
        }

        let Some(prev) = prev_code else {
            if code >= clear_code {
                return None;
            }
            let c = code as u8;
            if out.len() < max_pixels {
                out.push(c);
            }
            first_char = c;
            prev_code = Some(code);
            continue;
        };

        let mut stack_len = 0usize;
        let mut cur = if code < next_code {
            code
        } else if code == next_code {
            if stack_len < stack.len() {
                stack[stack_len] = first_char;
                stack_len += 1;
            }
            prev
        } else {
            return None;
        };

        let mut steps = 0usize;
        while cur >= clear_code {
            if (cur as usize) >= 4096 || steps >= 4096 {
                return None;
            }
            if stack_len < stack.len() {
                stack[stack_len] = suffix[cur as usize];
                stack_len += 1;
            }
            cur = prefix[cur as usize];
            steps += 1;
        }
        first_char = cur as u8;
        if stack_len < stack.len() {
            stack[stack_len] = first_char;
            stack_len += 1;
        }

        while stack_len > 0 {
            stack_len -= 1;
            if out.len() < max_pixels {
                out.push(stack[stack_len]);
            }
        }

        if (next_code as usize) < 4096 {
            prefix[next_code as usize] = prev;
            suffix[next_code as usize] = first_char;
            next_code += 1;
            if next_code == (1u16 << code_size) && code_size < 12 {
                code_size += 1;
            }
        }
        prev_code = Some(code);
        if out.len() >= max_pixels {
            break;
        }
    }

    Some(out)
}

fn decode_gif(bytes: &[u8]) -> Option<AnimatedBg> {
    if bytes.len() < 13 {
        return None;
    }
    let canvas_w = read_u16_le(bytes, 6)? as usize;
    let canvas_h = read_u16_le(bytes, 8)? as usize;
    if canvas_w == 0 || canvas_h == 0 || canvas_w > 4096 || canvas_h > 4096 {
        return None;
    }
    let packed = bytes[10];
    let has_gct = (packed & 0x80) != 0;
    let gct_len = if has_gct {
        1usize << ((packed & 0x07) + 1)
    } else {
        0
    };
    let bg_index = bytes[11] as usize;

    let mut pos = 13usize;
    let gct = if has_gct {
        let end = pos + gct_len * 3;
        if end > bytes.len() {
            return None;
        }
        let slice = &bytes[pos..end];
        pos = end;
        Some(slice)
    } else {
        None
    };

    let bg_color = gct
        .and_then(|t| {
            let o = bg_index * 3;
            if o + 2 < t.len() {
                Some(0xFF00_0000 | ((t[o] as u32) << 16) | ((t[o + 1] as u32) << 8) | (t[o + 2] as u32))
            } else {
                None
            }
        })
        .unwrap_or(0xFF00_0000);

    let est_frames = count_gif_frames(bytes, pos);
    let (target_w, target_h) = compute_target_dims(canvas_w, canvas_h, est_frames);
    let mut canvas = vec![bg_color; canvas_w * canvas_h];
    let mut frames = Vec::new();
    let mut lzw_buf = Vec::new();
    let mut out_w = 0usize;
    let mut out_h = 0usize;

    // Pending Graphic Control Extension state for the next image descriptor.
    let mut gce_disposal: u8 = 0;
    let mut gce_trans_idx: Option<u8> = None;
    let mut gce_delay_ms: u32 = DEFAULT_FRAME_DELAY_MS;

    while pos < bytes.len() && frames.len() < MAX_ANIM_BG_FRAMES {
        let marker = bytes[pos];
        pos += 1;
        match marker {
            0x3B => break, // Trailer
            0x21 => {
                // Extension
                if pos >= bytes.len() {
                    break;
                }
                let label = bytes[pos];
                pos += 1;
                if label == 0xF9 && pos + 5 <= bytes.len() && bytes[pos] == 4 {
                    let gce_packed = bytes[pos + 1];
                    gce_disposal = (gce_packed >> 2) & 0x07;
                    let has_trans = (gce_packed & 0x01) != 0;
                    let delay_cs = read_u16_le(bytes, pos + 2).unwrap_or(10) as u32;
                    gce_delay_ms = if delay_cs == 0 {
                        DEFAULT_FRAME_DELAY_MS
                    } else {
                        (delay_cs * 10).max(MIN_FRAME_DELAY_MS)
                    };
                    gce_trans_idx = if has_trans { Some(bytes[pos + 4]) } else { None };
                }
                pos = skip_gif_sub_blocks(bytes, pos);
            }
            0x2C => {
                // Image Descriptor
                if pos + 9 > bytes.len() {
                    break;
                }
                let left = read_u16_le(bytes, pos)? as usize;
                let top = read_u16_le(bytes, pos + 2)? as usize;
                let fw = read_u16_le(bytes, pos + 4)? as usize;
                let fh = read_u16_le(bytes, pos + 6)? as usize;
                let img_packed = bytes[pos + 8];
                pos += 9;

                let has_lct = (img_packed & 0x80) != 0;
                let interlaced = (img_packed & 0x40) != 0;
                let lct_len = if has_lct {
                    1usize << ((img_packed & 0x07) + 1)
                } else {
                    0
                };
                let palette = if has_lct {
                    let end = pos + lct_len * 3;
                    if end > bytes.len() {
                        break;
                    }
                    let slice = &bytes[pos..end];
                    pos = end;
                    slice
                } else if let Some(g) = gct {
                    g
                } else {
                    break;
                };

                if pos >= bytes.len() {
                    break;
                }
                let min_code_size = bytes[pos];
                pos += 1;
                pos = read_gif_sub_blocks(bytes, pos, &mut lzw_buf);

                let expected_px = fw.saturating_mul(fh);
                if expected_px == 0 || expected_px > 4096 * 4096 {
                    gce_disposal = 0;
                    gce_trans_idx = None;
                    gce_delay_ms = DEFAULT_FRAME_DELAY_MS;
                    continue;
                }
                let Some(indices) = decode_gif_lzw(&lzw_buf, min_code_size, expected_px) else {
                    break;
                };

                let prev_canvas = if gce_disposal == 3 {
                    Some(canvas.clone())
                } else {
                    None
                };

                let blit_row = |src_row_idx: usize, dst_y_rel: usize, canvas: &mut [u32]| {
                    let dy = top + dst_y_rel;
                    if dy >= canvas_h {
                        return;
                    }
                    let row_start = src_row_idx * fw;
                    for px in 0..fw {
                        let dx = left + px;
                        if dx >= canvas_w {
                            break;
                        }
                        let Some(&idx) = indices.get(row_start + px) else {
                            break;
                        };
                        if gce_trans_idx == Some(idx) {
                            continue;
                        }
                        let o = (idx as usize) * 3;
                        if o + 2 < palette.len() {
                            canvas[dy * canvas_w + dx] = 0xFF00_0000
                                | ((palette[o] as u32) << 16)
                                | ((palette[o + 1] as u32) << 8)
                                | (palette[o + 2] as u32);
                        }
                    }
                };

                if interlaced {
                    let mut src_row = 0usize;
                    for (start, step) in [(0usize, 8usize), (4, 8), (2, 4), (1, 2)] {
                        let mut y = start;
                        while y < fh {
                            blit_row(src_row, y, &mut canvas);
                            src_row += 1;
                            y += step;
                        }
                    }
                } else {
                    for y in 0..fh {
                        blit_row(y, y, &mut canvas);
                    }
                }

                let (dw, dh, scaled) = downscale_argb_to(&canvas, canvas_w, canvas_h, target_w, target_h);
                out_w = dw;
                out_h = dh;
                frames.push(AnimatedBgFrame {
                    pixels: scaled,
                    delay_ms: gce_delay_ms,
                });

                match gce_disposal {
                    2 => {
                        for y in 0..fh {
                            let dy = top + y;
                            if dy >= canvas_h {
                                break;
                            }
                            for x in 0..fw {
                                let dx = left + x;
                                if dx >= canvas_w {
                                    break;
                                }
                                canvas[dy * canvas_w + dx] = bg_color;
                            }
                        }
                    }
                    3 => {
                        if let Some(prev) = prev_canvas {
                            canvas = prev;
                        }
                    }
                    _ => {}
                }

                gce_disposal = 0;
                gce_trans_idx = None;
                gce_delay_ms = DEFAULT_FRAME_DELAY_MS;
            }
            0x00 => continue,
            _ => break,
        }
    }

    AnimatedBg::from_frames(out_w, out_h, frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal valid 2x2 2-frame GIF89a:
    /// - Frame 0: solid red (`#FF0000`), delay 100ms
    /// - Frame 1: solid blue (`#0000FF`), delay 200ms
    fn sample_two_frame_gif() -> Vec<u8> {
        // With min_code_size = 2 (clear=4, eoi=5), 3-bit codes:
        // Frame 0 pixels [0, 0, 0, 0]: clear(4), 0, 0, 0, 0, eoi(5) -> bits:
        // 100 | 000 | 000 | 000 | 000 | 101 => LSB packed:
        // byte0: 0b00_000_100 = 0x04
        // byte1: 0b1_000_000_0 = 0x80
        // byte2: 0b000000_10 = 0x02
        // Frame 1 pixels [1, 1, 1, 1]: clear(4), 1, 1, 1, 1, eoi(5):
        // 100 | 001 | 001 | 001 | 001 | 101 => LSB packed:
        // bits 0..8:  100 (0..3), 001 (3..6), 01 (6..8) -> 0x4C? Let's pack programmatically!
        fn pack_4bit(codes: &[u16]) -> Vec<u8> {
            let mut out = Vec::new();
            let mut buf: u32 = 0;
            let mut bits: u8 = 0;
            for &c in codes {
                buf |= (c as u32) << bits;
                bits += 4;
                while bits >= 8 {
                    out.push((buf & 0xFF) as u8);
                    buf >>= 8;
                    bits -= 8;
                }
            }
            if bits > 0 {
                out.push((buf & 0xFF) as u8);
            }
            out
        }

        let mut gif = Vec::new();
        gif.extend_from_slice(b"GIF89a");
        // Logical Screen Descriptor: 2x2, GCT flag (0x80) + 4 colors (size=1 -> 0x01)
        gif.extend_from_slice(&[2, 0, 2, 0, 0x81, 0, 0]);
        // GCT (4 colors): 0=red, 1=blue, 2=green, 3=black
        gif.extend_from_slice(&[
            0xFF, 0x00, 0x00, // 0: red
            0x00, 0x00, 0xFF, // 1: blue
            0x00, 0xFF, 0x00, // 2: green
            0x00, 0x00, 0x00, // 3: black
        ]);

        // Frame 0 GCE (delay = 10cs = 100ms)
        gif.extend_from_slice(&[0x21, 0xF9, 0x04, 0x00, 10, 0, 0, 0]);
        // Frame 0 Image Descriptor (0,0, 2x2)
        gif.extend_from_slice(&[0x2C, 0, 0, 0, 0, 2, 0, 2, 0, 0]);
        let lzw0 = pack_4bit(&[8, 0, 0, 0, 0, 9]);
        gif.push(3); // min code size (4-bit codes, clear=8, eoi=9)
        gif.push(lzw0.len() as u8);
        gif.extend_from_slice(&lzw0);
        gif.push(0); // block terminator

        // Frame 1 GCE (delay = 20cs = 200ms)
        gif.extend_from_slice(&[0x21, 0xF9, 0x04, 0x00, 20, 0, 0, 0]);
        // Frame 1 Image Descriptor (0,0, 2x2)
        gif.extend_from_slice(&[0x2C, 0, 0, 0, 0, 2, 0, 2, 0, 0]);
        let lzw1 = pack_4bit(&[8, 1, 1, 1, 1, 9]);
        gif.push(3);
        gif.push(lzw1.len() as u8);
        gif.extend_from_slice(&lzw1);
        gif.push(0);

        gif.push(0x3B); // Trailer
        gif
    }

    #[test]
    fn decodes_two_frame_gif_and_paces_frames() {
        let bytes = sample_two_frame_gif();
        let anim = AnimatedBg::load_from_bytes(&bytes, true).expect("valid 2-frame GIF");
        assert_eq!(anim.width, 2);
        assert_eq!(anim.height, 2);
        assert_eq!(anim.frame_count(), 2);
        assert_eq!(anim.frames[0].delay_ms, 100);
        assert_eq!(anim.frames[1].delay_ms, 200);
        assert_eq!(anim.frames[0].pixels, vec![0xFFFF_0000; 4]);
        assert_eq!(anim.frames[1].pixels, vec![0xFF00_00FF; 4]);

        assert_eq!(anim.frame_index_at(0, 15), 0);
        assert_eq!(anim.frame_index_at(99, 15), 0);
        assert_eq!(anim.frame_index_at(100, 15), 1);
        assert_eq!(anim.frame_index_at(299, 15), 1);
        assert_eq!(anim.frame_index_at(300, 15), 0);

        // Cover-blit with 50% dim onto 4x4 target
        let mut dst = vec![0u32; 16];
        anim.blit_cover(0, &mut dst, 4, 4, 0.5);
        assert_eq!(dst[0] >> 24, 0xFF);
        let r = (dst[0] >> 16) & 0xFF;
        assert!((126..=129).contains(&r), "dimmed red channel={r}");
        assert_eq!(dst[0] & 0x0000_FFFF, 0);
    }

    #[test]
    fn static_single_frame_png_is_skipped_when_multi_frame_required() {
        let mut png_bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png_bytes, 2, 2);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(&[255u8; 16]).unwrap();
        }
        assert!(AnimatedBg::load_from_bytes(&png_bytes, true).is_none());
        let single = AnimatedBg::load_from_bytes(&png_bytes, false).expect("single-frame allowed");
        assert_eq!(single.frame_count(), 1);
    }

    #[test]
    fn adaptive_budget_preserves_native_1024_for_short_loops_and_caps_long_loops() {
        // Short 20-frame 1024x768 loop fits inside 64 MiB -> stays native 1024x768!
        assert_eq!(compute_target_dims(1024, 768, 20), (1024, 768));

        // 4K source caps longest edge to 1024 first, preserving 4:3 aspect.
        assert_eq!(compute_target_dims(2048, 1536, 10), (1024, 768));

        // 60-frame 1024x768 loop scales proportionally to stay within 64 MiB budget.
        let (w60, h60) = compute_target_dims(1024, 768, 60);
        assert!(w60 >= 580 && w60 < 1024, "w60={w60}");
        assert!(h60 >= 430 && h60 < 768, "h60={h60}");
        assert!(w60 * h60 * 4 * 60 <= MAX_ANIM_BG_DECODED_BYTES);
    }
}
