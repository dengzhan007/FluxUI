//! Fast 1024x768 ARGB8888 software canvas with lazy ab_glyph CJK text, PNG decoding,
//! soft radial ambient glow, multi-ring drop shadows, 1px hairline strokes, and vector badges.

use ab_glyph::{Font as AbFont, FontArc, GlyphId, PxScale, ScaleFont};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::{Mutex, OnceLock};
#[cfg(unix)]
use std::time::SystemTime;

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

#[inline(always)]
fn div255(v: u32) -> u32 {
    (v + 1 + (v >> 8)) >> 8
}

const RECIP_U22: [u32; 256] = {
    let mut lut = [0u32; 256];
    let mut d = 1usize;
    while d < 256 {
        lut[d] = ((1u32 << 22) + (d as u32 / 2)) / d as u32;
        d += 1;
    }
    lut
};

/// Fast rounded integer division `round(num / den)` for `1 <= den <= 255` and `num <= 255 * den`,
/// avoiding slow hardware `udiv` inside per-pixel alpha-compositing loops on Cortex-A53.
#[inline(always)]
fn div_by_u8(num: u32, den: u32) -> u32 {
    ((num * RECIP_U22[den as usize] + (1 << 21)) >> 22).min(255)
}

#[inline(always)]
pub fn blend_pixel(dst: u32, src: u32) -> u32 {
    let a = (src >> 24) & 0xFF;
    if a == 0 {
        return dst;
    }
    if a == 255 {
        return src;
    }
    let da = (dst >> 24) & 0xFF;
    if da == 255 {
        let inv = 255 - a;
        let r = div255(((src >> 16) & 0xFF) * a + ((dst >> 16) & 0xFF) * inv);
        let g = div255(((src >> 8) & 0xFF) * a + ((dst >> 8) & 0xFF) * inv);
        let b = div255((src & 0xFF) * a + (dst & 0xFF) * inv);
        return 0xFF00_0000 | (r << 16) | (g << 8) | b;
    }
    if da == 0 {
        return src;
    }
    let inv = 255 - a;
    let da_inv = div255(da * inv);
    let out_a = (a + da_inv).min(255);
    if out_a == 0 {
        return 0;
    }
    let r = div_by_u8(((src >> 16) & 0xFF) * a + ((dst >> 16) & 0xFF) * da_inv, out_a);
    let g = div_by_u8(((src >> 8) & 0xFF) * a + ((dst >> 8) & 0xFF) * da_inv, out_a);
    let b = div_by_u8((src & 0xFF) * a + (dst & 0xFF) * da_inv, out_a);
    (out_a << 24) | (r << 16) | (g << 8) | b
}

#[derive(Clone)]
pub struct DecodedImage {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
    pub is_opaque: bool,
}

impl DecodedImage {
    #[cfg(test)]
    pub fn from_pixels(width: usize, height: usize, pixels: Vec<u32>) -> Self {
        let is_opaque = pixels.iter().all(|&p| (p >> 24) == 255);
        Self {
            width,
            height,
            pixels,
            is_opaque,
        }
    }

    /// Downscale proportionally so `max(width, height) <= max_dim`, preserving `is_opaque`.
    /// Uses fast integer box averaging so covers stay crisp without nearest-neighbor aliasing.
    pub fn downscale_max_dim(self, max_dim: usize) -> Self {
        if self.width == 0 || self.height == 0 || max_dim == 0 || self.width.max(self.height) <= max_dim
        {
            return self;
        }
        let (new_w, new_h) = if self.width >= self.height {
            let nw = max_dim;
            let nh = ((self.height as u64 * max_dim as u64 + self.width as u64 / 2)
                / self.width as u64)
                .max(1) as usize;
            (nw, nh)
        } else {
            let nh = max_dim;
            let nw = ((self.width as u64 * max_dim as u64 + self.height as u64 / 2)
                / self.height as u64)
                .max(1) as usize;
            (nw, nh)
        };

        let mut out = Vec::with_capacity(new_w * new_h);
        let src_w = self.width;
        let src_h = self.height;
        let opaque_in = self.is_opaque;
        let mut all_opaque = true;

        for dy in 0..new_h {
            let sy0 = (dy * src_h) / new_h;
            let sy1 = (((dy + 1) * src_h) / new_h).max(sy0 + 1).min(src_h);
            for dx in 0..new_w {
                let sx0 = (dx * src_w) / new_w;
                let sx1 = (((dx + 1) * src_w) / new_w).max(sx0 + 1).min(src_w);
                let mut sr = 0u32;
                let mut sg = 0u32;
                let mut sb = 0u32;
                let mut sa = 0u32;
                let mut cnt = 0u32;
                for sy in sy0..sy1 {
                    let row = sy * src_w;
                    for &p in &self.pixels[row + sx0..row + sx1] {
                        sa += (p >> 24) & 0xFF;
                        sr += (p >> 16) & 0xFF;
                        sg += (p >> 8) & 0xFF;
                        sb += p & 0xFF;
                        cnt += 1;
                    }
                }
                let a = if opaque_in { 255 } else { sa / cnt };
                if a != 255 {
                    all_opaque = false;
                }
                let r = sr / cnt;
                let g = sg / cnt;
                let b = sb / cnt;
                out.push((a << 24) | (r << 16) | (g << 8) | b);
            }
        }

        Self {
            width: new_w,
            height: new_h,
            pixels: out,
            is_opaque: opaque_in || all_opaque,
        }
    }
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
    let is_opaque = match info.color_type {
        png::ColorType::Rgba => {
            let mut opaque = true;
            for c in bytes.chunks_exact(4) {
                if c[3] != 255 {
                    opaque = false;
                }
                pixels.push(
                    ((c[3] as u32) << 24)
                        | ((c[0] as u32) << 16)
                        | ((c[1] as u32) << 8)
                        | c[2] as u32,
                );
            }
            opaque
        }
        png::ColorType::Rgb => {
            for c in bytes.chunks_exact(3) {
                pixels.push(
                    0xFF00_0000 | ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32,
                );
            }
            true
        }
        png::ColorType::GrayscaleAlpha => {
            let mut opaque = true;
            for c in bytes.chunks_exact(2) {
                if c[1] != 255 {
                    opaque = false;
                }
                let v = c[0] as u32;
                pixels.push(((c[1] as u32) << 24) | (v << 16) | (v << 8) | v);
            }
            opaque
        }
        png::ColorType::Grayscale => {
            for &v in bytes {
                let v = v as u32;
                pixels.push(0xFF00_0000 | (v << 16) | (v << 8) | v);
            }
            true
        }
        _ => return None,
    };
    Some(DecodedImage {
        width: w,
        height: h,
        pixels,
        is_opaque,
    })
}

pub fn decode_jpeg_bytes(bytes: &[u8]) -> Option<DecodedImage> {
    use zune_jpeg::JpegDecoder;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    let mut decoder = JpegDecoder::new(bytes);
    decoder.decode_headers().ok()?;
    let info = decoder.info()?;
    let w = info.width as usize;
    let h = info.height as usize;
    if w == 0 || h == 0 {
        return None;
    }
    let decoded = decoder.decode().ok()?;
    let cs = decoder.get_output_colorspace()?;
    let mut pixels = Vec::with_capacity(w * h);
    let is_opaque = match cs {
        ColorSpace::RGB => {
            for c in decoded.chunks_exact(3) {
                pixels.push(
                    0xFF00_0000 | ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32,
                );
            }
            true
        }
        ColorSpace::RGBA => {
            let mut opaque = true;
            for c in decoded.chunks_exact(4) {
                if c[3] != 255 {
                    opaque = false;
                }
                pixels.push(
                    ((c[3] as u32) << 24)
                        | ((c[0] as u32) << 16)
                        | ((c[1] as u32) << 8)
                        | c[2] as u32,
                );
            }
            opaque
        }
        ColorSpace::Luma => {
            for &v in &decoded {
                let v = v as u32;
                pixels.push(0xFF00_0000 | (v << 16) | (v << 8) | v);
            }
            true
        }
        ColorSpace::LumaA => {
            let mut opaque = true;
            for c in decoded.chunks_exact(2) {
                if c[1] != 255 {
                    opaque = false;
                }
                let v = c[0] as u32;
                pixels.push(((c[1] as u32) << 24) | (v << 16) | (v << 8) | v);
            }
            opaque
        }
        _ => return None,
    };
    if pixels.len() != w * h {
        return None;
    }
    Some(DecodedImage {
        width: w,
        height: h,
        pixels,
        is_opaque,
    })
}

pub fn load_image(path: &Path) -> Option<DecodedImage> {
    let head = fs::read(path).ok()?;
    if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return load_png(path);
    }
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return decode_jpeg_bytes(&head);
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png") => load_png(path),
        Some("jpg") | Some("jpeg") => decode_jpeg_bytes(&head),
        _ => None,
    }
}

pub fn extract_dominant_color(img: &DecodedImage) -> (u8, u8, u8) {
    flux_led::extract_dominant_color_argb(&img.pixels, img.width, img.height)
}

struct RasterizedGlyph {
    advance_width: f32,
    xmin: i32,
    ymin_from_baseline: i32,
    width: usize,
    height: usize,
    bitmap: Vec<u8>,
}

fn canonical_or_owned(p: &Path) -> PathBuf {
    fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

pub struct Canvas {
    pub pixels: Vec<u32>,
    font: Option<FontArc>,
    primary_font_path: Option<PathBuf>,
    default_cjk_font: Option<(PathBuf, FontArc)>,
    symbol_fallback_fonts: Vec<(PathBuf, FontArc)>,
    fallback_fonts: Vec<FontArc>,
    glyph_cache: HashMap<(char, u16), RasterizedGlyph>,
    /// Optional scoped Y-offset applied to modal/OSD draw calls (0 when inactive).
    draw_y_offset: i32,
    /// Optional scoped alpha multiplier `0..=255` applied to modal/OSD draw calls (255 when inactive).
    draw_alpha_mul: u8,
    /// `true` when the canvas was cleared transparent for GPU dynamic background shader
    /// compositing; `false` on standard opaque frames so hot pixel loops stay branchless
    /// and LLVM NEON auto-vectorizable at 60 FPS on RK3562.
    pub alpha_mode: bool,
}

impl Canvas {
    /// Set a temporary Y-offset and alpha multiplier for popup/OSD entrance/exit animations.
    /// Full-screen scrim `fill_rect(0, 0, SCREEN_W, SCREEN_H, ..)` fades alpha without shifting Y.
    #[inline]
    pub fn set_draw_transform(&mut self, dy: i32, alpha: f32) {
        self.draw_y_offset = dy;
        self.draw_alpha_mul = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    }

    #[inline]
    pub fn reset_draw_transform(&mut self) {
        self.draw_y_offset = 0;
        self.draw_alpha_mul = 255;
    }

    /// Clear canvas to fully transparent (`0x0000_0000`) so a GPU dynamic background shader
    /// can render underneath alpha-composited UI elements.
    pub fn clear_transparent(&mut self) {
        crate::canvas_mt::parallel_rows_mut(
            &mut self.pixels,
            SCREEN_W,
            0,
            SCREEN_H,
            SCREEN_W * SCREEN_H,
            |_sy0, _sy1, band| {
                band.fill(0);
            },
        );
        self.alpha_mode = true;
    }

    #[inline]
    fn scale_color_alpha(&self, color: u32) -> u32 {
        if self.draw_alpha_mul == 255 {
            return color;
        }
        let a = div255(((color >> 24) & 0xFF) * self.draw_alpha_mul as u32);
        (a << 24) | (color & 0x00FF_FFFF)
    }

    pub fn new() -> Self {
        Self::new_with_boot_text("")
    }

    pub fn new_with_boot_text(extra_boot_text: &str) -> Self {
        let (font, primary_path) = load_system_font(None);
        let canonical_primary = primary_path.as_deref().map(canonical_or_owned);
        let default_cjk_font = canonical_primary
            .clone()
            .and_then(|p| font.clone().map(|f| (p, f)));
        let symbol_fallback_fonts = load_symbol_fallback_fonts(canonical_primary.as_deref());
        let mut canvas = Self {
            pixels: vec![0xFF0D_1016; SCREEN_W * SCREEN_H],
            font,
            primary_font_path: canonical_primary,
            default_cjk_font,
            symbol_fallback_fonts,
            fallback_fonts: Vec::new(),
            glyph_cache: HashMap::with_capacity(512),
            draw_y_offset: 0,
            draw_alpha_mul: 255,
            alpha_mode: false,
        };
        canvas.rebuild_fallback_fonts();
        canvas.prewarm_boot_glyphs(extra_boot_text);
        eprintln!(
            "FluxUI fonts: primary={} fallbacks={} raster_threads={}",
            primary_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "none".to_string()),
            canvas.fallback_fonts.len(),
            crate::canvas_mt::raster_thread_count()
        );
        canvas
    }

    /// Fault in only the SFNT/CFF index tables, boot UI chrome glyphs, and the actual
    /// visible first-screen game/platform glyphs (~4.5 MB) into clean `RssFile` page cache
    /// during `handoff_present`, avoiding ~14.7 MB of cold TF-card contention from full-file
    /// pre-read while preventing cold-boot page-fault stalls in `topbar` and `list`.
    fn prewarm_boot_glyphs(&self, extra_boot_text: &str) {
        const BOOT_CHROME_EXTRA: &str =
            "全部最近收藏掌机卡带光盘街机移植启动返回搜索平台核心云菜单游玩时长次数运行重启关机休眠存储模式电源电量选项确认取消执行系统显示声音控制性能网络关于退出保存切换加载删除重置安装更新蓝牙热点风扇灯光亮度音量均衡省电满频自动关闭开启包含进续秒无暂未始戏款子目录上级入按·×…（）【】《》「」『』—–★♥●◆▶";
        let scale = PxScale::from(24.0);
        let touch = |ch: char| {
            let chosen = if let Some(primary) = self.font.as_ref() {
                if primary.glyph_id(ch) != GlyphId(0) {
                    Some(primary)
                } else {
                    self.fallback_fonts
                        .iter()
                        .find(|f| f.glyph_id(ch) != GlyphId(0))
                        .or(Some(primary))
                }
            } else {
                self.fallback_fonts
                    .iter()
                    .find(|f| f.glyph_id(ch) != GlyphId(0))
                    .or_else(|| self.fallback_fonts.first())
            };
            if let Some(font) = chosen {
                let gid = font.glyph_id(ch);
                let _ = font.as_scaled(scale).h_advance(gid);
                let _ = font.outline_glyph(gid.with_scale(scale));
            }
        };
        let mut seen = HashSet::with_capacity(256);
        for ch in ' '..='~' {
            if seen.insert(ch) {
                touch(ch);
            }
        }
        for ch in BOOT_CHROME_EXTRA.chars().chain(extra_boot_text.chars()) {
            if seen.insert(ch) {
                touch(ch);
            }
        }
    }

    /// Sequentially warm the remaining mmapped font pages into clean `RssFile` page
    /// cache on a detached background thread after the boot crossfade completes, so
    /// scrolling arbitrary CJK game titles never stalls while adding 0ms to boot time.
    pub fn spawn_background_font_preread(&self) {
        #[cfg(unix)]
        {
            let mut paths = Vec::new();
            if let Some(ref p) = self.primary_font_path {
                paths.push(p.clone());
            }
            for (p, _) in &self.symbol_fallback_fonts {
                if !paths.contains(p) {
                    paths.push(p.clone());
                }
            }
            if paths.is_empty() {
                return;
            }
            let _ = std::thread::Builder::new()
                .name("fluxui-font-warm".to_string())
                .spawn(move || {
                    use std::io::Read;
                    #[cfg(target_os = "linux")]
                    use std::os::unix::io::AsRawFd;

                    // Start sequential pre-read right after boot crossfade settles (1.5s)
                    // at ~16 MB/s so the 15.7 MB squashfs-compressed CJK OTF is fully resident
                    // in page cache by t~3s; now that stage is zero-stat and prefs is async,
                    // foreground navigation never contends with this sequential stream.
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    #[cfg(target_os = "linux")]
                    unsafe {
                        let _ = libc::setpriority(libc::PRIO_PROCESS, 0, 10);
                    }
                    let mut buf = [0u8; 64 * 1024];
                    for path in paths {
                        let Ok(mut file) = fs::File::open(&path) else {
                            continue;
                        };
                        #[cfg(target_os = "linux")]
                        unsafe {
                            let _ = libc::posix_fadvise(
                                file.as_raw_fd(),
                                0,
                                0,
                                libc::POSIX_FADV_SEQUENTIAL,
                            );
                        }
                        loop {
                            match file.read(&mut buf) {
                                Ok(0) => break,
                                Ok(_) => {
                                    // Gentle pacing (~16 MB/s ceiling) finishes 15.7 MB in ~1s
                                    // without starving foreground UI cover/icon/audio I/O.
                                    std::thread::sleep(std::time::Duration::from_millis(4));
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                                Err(_) => break,
                            }
                        }
                    }
                });
        }
    }

    fn rebuild_fallback_fonts(&mut self) {
        self.fallback_fonts.clear();
        let mut seen = HashSet::new();
        if let Some(ref primary) = self.primary_font_path {
            seen.insert(primary.clone());
        }
        // When a custom/theme primary font (e.g. Latin-only) is active, keep the
        // bundled/system CJK font at the head of the fallback chain so Chinese/CJK
        // text still renders cleanly instead of showing `.notdef` boxes.
        if let Some((ref cjk_path, ref cjk_font)) = self.default_cjk_font {
            if seen.insert(cjk_path.clone()) {
                self.fallback_fonts.push(cjk_font.clone());
            }
        }
        for (sym_path, sym_font) in &self.symbol_fallback_fonts {
            if seen.insert(sym_path.clone()) {
                self.fallback_fonts.push(sym_font.clone());
            }
        }
    }

    pub fn set_custom_font(&mut self, path: Option<&Path>) {
        let Some(target_path) = resolve_existing_font_path(path) else {
            return;
        };
        let canonical_target = canonical_or_owned(&target_path);
        if self.primary_font_path.as_ref() == Some(&canonical_target) {
            return;
        }
        if let Some((ref cjk_path, ref cjk_font)) = self.default_cjk_font {
            if cjk_path == &canonical_target {
                self.font = Some(cjk_font.clone());
                self.primary_font_path = Some(canonical_target);
                self.rebuild_fallback_fonts();
                self.glyph_cache.clear();
                eprintln!(
                    "FluxUI fonts: switched primary={} fallbacks={}",
                    target_path.display(),
                    self.fallback_fonts.len()
                );
                return;
            }
        }
        if let Some(f) = load_font_file(&target_path) {
            self.font = Some(f);
            self.primary_font_path = Some(canonical_target);
            self.rebuild_fallback_fonts();
            self.glyph_cache.clear();
            eprintln!(
                "FluxUI fonts: switched primary={} fallbacks={}",
                target_path.display(),
                self.fallback_fonts.len()
            );
        }
    }

    fn ensure_glyph(&mut self, ch: char, size: u16) -> bool {
        let key = (ch, size);
        if self.glyph_cache.contains_key(&key) {
            return true;
        }
        let chosen = if let Some(primary) = self.font.as_ref() {
            if primary.glyph_id(ch) != GlyphId(0) {
                primary
            } else if let Some(fb) = self
                .fallback_fonts
                .iter()
                .find(|f| f.glyph_id(ch) != GlyphId(0))
            {
                fb
            } else {
                primary
            }
        } else if let Some(fb) = self
            .fallback_fonts
            .iter()
            .find(|f| f.glyph_id(ch) != GlyphId(0))
            .or_else(|| self.fallback_fonts.first())
        {
            fb
        } else {
            return false;
        };

        // Match exact em-pixel scaling (`scale_factor = size / units_per_em`, identical to
        // CSS/FreeType/fontdue) without `pt_to_px_scale`'s 96/72 DPI magnification.
        let px_scale = chosen
            .units_per_em()
            .filter(|&upm| upm > 0.0)
            .map(|upm| PxScale::from((size as f32) * chosen.height_unscaled() / upm))
            .unwrap_or_else(|| PxScale::from(size as f32));
        let scaled = chosen.as_scaled(px_scale);
        let gid = chosen.glyph_id(ch);
        let advance_width = scaled.h_advance(gid);
        let glyph = gid.with_scale(px_scale);
        let (xmin, ymin_from_baseline, width, height, bitmap) =
            if let Some(outlined) = chosen.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                let w = bounds.width().ceil().max(0.0) as usize;
                let h = bounds.height().ceil().max(0.0) as usize;
                let mut bmp = vec![0u8; w * h];
                if w > 0 && h > 0 {
                    outlined.draw(|x, y, c| {
                        let xi = x as usize;
                        let yi = y as usize;
                        if xi < w && yi < h {
                            bmp[yi * w + xi] = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
                        }
                    });
                }
                (
                    bounds.min.x.floor() as i32,
                    bounds.min.y.floor() as i32,
                    w,
                    h,
                    bmp,
                )
            } else {
                (0, 0, 0, 0, Vec::new())
            };

        self.glyph_cache.insert(
            key,
            RasterizedGlyph {
                advance_width,
                xmin,
                ymin_from_baseline,
                width,
                height,
                bitmap,
            },
        );
        true
    }

    pub fn clear_gradient(&mut self, top: u32, bottom: u32) {
        self.alpha_mode = false;
        let tr = ((top >> 16) & 0xFF) as i32;
        let tg = ((top >> 8) & 0xFF) as i32;
        let tb = (top & 0xFF) as i32;
        let br = ((bottom >> 16) & 0xFF) as i32;
        let bg = ((bottom >> 8) & 0xFF) as i32;
        let bb = (bottom & 0xFF) as i32;
        let h = SCREEN_H as i32;

        crate::canvas_mt::parallel_rows_mut(
            &mut self.pixels,
            SCREEN_W,
            0,
            SCREEN_H,
            SCREEN_W * SCREEN_H,
            |sy0, sy1, band| {
                for y in sy0..sy1 {
                    let t = y as i32;
                    let r = (tr + (br - tr) * t / h) as u32;
                    let g = (tg + (bg - tg) * t / h) as u32;
                    let b = (tb + (bb - tb) * t / h) as u32;
                    let row_color = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                    let start = (y - sy0) * SCREEN_W;
                    band[start..start + SCREEN_W].fill(row_color);
                }
            },
        );
    }

    /// Fast single-pass dimmed copy of a pre-captured `base` frame into `self.pixels`.
    /// Blends each pixel toward deep obsidian `(6, 8, 13)` by `dim_alpha` (`0` = unchanged,
    /// `255` = solid obsidian), avoiding full UI re-renders during 60fps launch animations.
    pub fn dim_pixels_into(&mut self, base: &[u32], dim_alpha: u8) {
        if base.len() != self.pixels.len() {
            self.pixels.fill(0xFF06_080D);
            return;
        }
        if dim_alpha == 0 {
            crate::canvas_mt::parallel_rows_mut(
                &mut self.pixels,
                SCREEN_W,
                0,
                SCREEN_H,
                SCREEN_W * SCREEN_H,
                |sy0, sy1, band| {
                    band.copy_from_slice(&base[sy0 * SCREEN_W..sy1 * SCREEN_W]);
                },
            );
            return;
        }
        if dim_alpha == 255 {
            crate::canvas_mt::parallel_rows_mut(
                &mut self.pixels,
                SCREEN_W,
                0,
                SCREEN_H,
                SCREEN_W * SCREEN_H,
                |_sy0, _sy1, band| {
                    band.fill(0xFF06_080D);
                },
            );
            return;
        }
        let a = dim_alpha as u32;
        let inv = 255 - a;
        let base_r = 6 * a;
        let base_g = 8 * a;
        let base_b = 13 * a;
        crate::canvas_mt::parallel_rows_mut(
            &mut self.pixels,
            SCREEN_W,
            0,
            SCREEN_H,
            SCREEN_W * SCREEN_H,
            |sy0, sy1, band| {
                let src_band = &base[sy0 * SCREEN_W..sy1 * SCREEN_W];
                for (dst, &src) in band.iter_mut().zip(src_band.iter()) {
                    let r = div255(((src >> 16) & 0xFF) * inv + base_r);
                    let g = div255(((src >> 8) & 0xFF) * inv + base_g);
                    let b = div255((src & 0xFF) * inv + base_b);
                    *dst = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                }
            },
        );
    }

    /// Subtle quadratic falloff radial ambient glow for magazine depth.
    /// Uses per-row circle span clamping and reciprocal `f32` multiply (zero inner-loop integer divisions).
    pub fn draw_radial_glow(&mut self, cx: i32, cy: i32, radius: i32, rgb: u32, max_alpha: f32) {
        if radius <= 0 || max_alpha <= 0.005 {
            return;
        }
        let max_a_f = max_alpha.clamp(0.0, 1.0) * 255.0;
        let r2 = (radius as i64) * (radius as i64);
        let r2_f = r2 as f32;
        let inv_r2 = 1.0 / r2_f;
        let y0 = (cy - radius).max(0);
        let y1 = (cy + radius).min(SCREEN_H as i32);
        if y0 >= y1 {
            return;
        }
        let sr = (rgb >> 16) & 0xFF;
        let sg = (rgb >> 8) & 0xFF;
        let sb = rgb & 0xFF;
        let est_px = ((y1 - y0) as usize).saturating_mul((radius as usize * 2).min(SCREEN_W));

        crate::canvas_mt::parallel_rows_mut(
            &mut self.pixels,
            SCREEN_W,
            y0 as usize,
            y1 as usize,
            est_px,
            |sy0, sy1, band| {
                for py_u in sy0..sy1 {
                    let py = py_u as i32;
                    let dy = (py - cy) as i64;
                    let dy2 = dy * dy;
                    if dy2 >= r2 {
                        continue;
                    }
                    let max_dx = ((r2 - dy2) as f32).sqrt().floor() as i32;
                    let x0 = (cx - max_dx).max(0);
                    let x1 = (cx + max_dx + 1).min(SCREEN_W as i32);
                    if x0 >= x1 {
                        continue;
                    }
                    let row = (py_u - sy0) * SCREEN_W;
                    let rem_y = (r2 - dy2) as f32;
                    for px in x0..x1 {
                        let dx = (px - cx) as f32;
                        let rem = rem_y - dx * dx;
                        if rem <= 0.0 {
                            continue;
                        }
                        let t = rem * inv_r2;
                        let a = (max_a_f * t * t) as u32;
                        if a > 0 {
                            let dst = &mut band[row + px as usize];
                            let d = *dst;
                            let inv = 255 - a;
                            let r = div255(sr * a + ((d >> 16) & 0xFF) * inv);
                            let g = div255(sg * a + ((d >> 8) & 0xFF) * inv);
                            let b = div255(sb * a + (d & 0xFF) * inv);
                            *dst = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                        }
                    }
                }
            },
        );
    }

    /// Fast black-shadow darken blend (src RGB = 0, so only dst * inv_a).
    #[inline(always)]
    fn darken_span(slice: &mut [u32], inv: u32, alpha_mode: bool) {
        if !alpha_mode {
            for dst in slice.iter_mut() {
                let d = *dst;
                let r = div255(((d >> 16) & 0xFF) * inv);
                let g = div255(((d >> 8) & 0xFF) * inv);
                let b = div255((d & 0xFF) * inv);
                *dst = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            }
            return;
        }
        let sa = 255 - inv;
        for dst in slice.iter_mut() {
            let d = *dst;
            let da = d >> 24;
            if da == 255 {
                let r = div255(((d >> 16) & 0xFF) * inv);
                let g = div255(((d >> 8) & 0xFF) * inv);
                let b = div255((d & 0xFF) * inv);
                *dst = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            } else if da == 0 {
                *dst = sa << 24;
            } else {
                let da_inv = div255(da * inv);
                let out_a = (sa + da_inv).min(255);
                if (d & 0x00FF_FFFF) == 0 {
                    *dst = out_a << 24;
                } else if out_a == 0 {
                    *dst = 0;
                } else {
                    let r = div_by_u8(((d >> 16) & 0xFF) * da_inv, out_a);
                    let g = div_by_u8(((d >> 8) & 0xFF) * da_inv, out_a);
                    let b = div_by_u8((d & 0xFF) * da_inv, out_a);
                    *dst = (out_a << 24) | (r << 16) | (g << 8) | b;
                }
            }
        }
    }

    /// Layered soft drop shadow for floating cards and covers.
    /// Skips the opaque rounded/circular foreground interior that the card or disc overwrites.
    pub fn draw_drop_shadow(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        radius: i32,
        strength: f32,
    ) {
        let strength = if self.draw_alpha_mul == 255 {
            strength
        } else {
            strength * (self.draw_alpha_mul as f32 / 255.0)
        };
        if strength <= 0.01 || w <= 0 || h <= 0 {
            return;
        }
        let y = y + self.draw_y_offset;
        let cut_r = radius.min(w / 2).min(h / 2).max(0);
        let cut_r2 = (cut_r * cut_r) as f32;
        let alpha_mode = self.alpha_mode;

        let rings = [(12, 14, 0.24), (5, 7, 0.44)];
        for (spread, y_off, weight) in rings {
            let a = (strength.clamp(0.0, 1.0) * weight * 255.0) as u32;
            if a == 0 {
                continue;
            }
            let inv = 255 - a;
            let rx = x - spread / 2;
            let ry = y + y_off - spread / 2;
            let rw = w + spread;
            let rh = h + spread;
            let rr = (radius + spread / 2).min(rw / 2).min(rh / 2).max(0);
            let r2 = (rr * rr) as f32;
            let y0 = ry.max(0);
            let y1 = (ry + rh).min(SCREEN_H as i32);
            if y0 >= y1 {
                continue;
            }
            let est_px = ((y1 - y0) as usize).saturating_mul((rw.max(0) as usize).min(SCREEN_W));

            crate::canvas_mt::parallel_rows_mut(
                &mut self.pixels,
                SCREEN_W,
                y0 as usize,
                y1 as usize,
                est_px,
                |sy0, sy1, band| {
                    for py_u in sy0..sy1 {
                        let py = py_u as i32;
                        let inset = if rr > 0 && py < ry + rr {
                            let dy = ((ry + rr) - py) as f32;
                            let span = (r2 - dy * dy).max(0.0).sqrt().floor() as i32;
                            (rr - span).max(0)
                        } else if rr > 0 && py >= ry + rh - rr {
                            let dy = (py - (ry + rh - rr - 1)) as f32;
                            let span = (r2 - dy * dy).max(0.0).sqrt().floor() as i32;
                            (rr - span).max(0)
                        } else {
                            0
                        };
                        let sx0 = (rx + inset).max(0) as usize;
                        let sx1 = (rx + rw - inset).min(SCREEN_W as i32).max(0) as usize;
                        if sx0 >= sx1 {
                            continue;
                        }
                        let row = (py_u - sy0) * SCREEN_W;
                        if py > y && py < y + h - 1 {
                            let fg_inset = if cut_r > 0 && py < y + cut_r {
                                let dy = ((y + cut_r) - py) as f32;
                                let span = (cut_r2 - dy * dy).max(0.0).sqrt().floor() as i32;
                                (cut_r - span).max(0) + 1
                            } else if cut_r > 0 && py >= y + h - cut_r {
                                let dy = (py - (y + h - cut_r - 1)) as f32;
                                let span = (cut_r2 - dy * dy).max(0.0).sqrt().floor() as i32;
                                (cut_r - span).max(0) + 1
                            } else {
                                1
                            };
                            let fg_x0 = (x + fg_inset).max(0) as usize;
                            let fg_x1 = (x + w - fg_inset).min(SCREEN_W as i32).max(0) as usize;
                            if fg_x1 > fg_x0 {
                                if sx0 < fg_x0 {
                                    let end = sx1.min(fg_x0);
                                    Self::darken_span(
                                        &mut band[row + sx0..row + end],
                                        inv,
                                        alpha_mode,
                                    );
                                }
                                if sx1 > fg_x1 {
                                    let start = sx0.max(fg_x1);
                                    Self::darken_span(
                                        &mut band[row + start..row + sx1],
                                        inv,
                                        alpha_mode,
                                    );
                                }
                                continue;
                            }
                        }
                        Self::darken_span(&mut band[row + sx0..row + sx1], inv, alpha_mode);
                    }
                },
            );
        }
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let is_fullscreen_scrim =
            x == 0 && y == 0 && w == SCREEN_W as i32 && h == SCREEN_H as i32;
        let y = if is_fullscreen_scrim {
            y
        } else {
            y + self.draw_y_offset
        };
        let color = self.scale_color_alpha(color);
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let x1 = (x + w).min(SCREEN_W as i32).max(0) as usize;
        let y1 = (y + h).min(SCREEN_H as i32).max(0) as usize;
        let a = (color >> 24) & 0xFF;
        if a == 0 || x0 >= x1 || y0 >= y1 {
            return;
        }
        let est_px = (x1 - x0) * (y1 - y0);
        let alpha_mode = self.alpha_mode;
        if a == 255 {
            crate::canvas_mt::parallel_rows_mut(
                &mut self.pixels,
                SCREEN_W,
                y0,
                y1,
                est_px,
                |sy0, sy1, band| {
                    for py in sy0..sy1 {
                        let row = (py - sy0) * SCREEN_W;
                        band[row + x0..row + x1].fill(color);
                    }
                },
            );
        } else {
            let inv = 255 - a;
            let sr_a = ((color >> 16) & 0xFF) * a;
            let sg_a = ((color >> 8) & 0xFF) * a;
            let sb_a = (color & 0xFF) * a;
            crate::canvas_mt::parallel_rows_mut(
                &mut self.pixels,
                SCREEN_W,
                y0,
                y1,
                est_px,
                |sy0, sy1, band| {
                    if !alpha_mode {
                        for py in sy0..sy1 {
                            let row = (py - sy0) * SCREEN_W;
                            for dst in &mut band[row + x0..row + x1] {
                                let d = *dst;
                                let r = div255(sr_a + ((d >> 16) & 0xFF) * inv);
                                let g = div255(sg_a + ((d >> 8) & 0xFF) * inv);
                                let b = div255(sb_a + (d & 0xFF) * inv);
                                *dst = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                            }
                        }
                    } else {
                        for py in sy0..sy1 {
                            let row = (py - sy0) * SCREEN_W;
                            for dst in &mut band[row + x0..row + x1] {
                                let d = *dst;
                                let da = d >> 24;
                                if da == 255 {
                                    let r = div255(sr_a + ((d >> 16) & 0xFF) * inv);
                                    let g = div255(sg_a + ((d >> 8) & 0xFF) * inv);
                                    let b = div255(sb_a + (d & 0xFF) * inv);
                                    *dst = 0xFF00_0000 | (r << 16) | (g << 8) | b;
                                } else if da == 0 {
                                    *dst = color;
                                } else {
                                    let da_inv = div255(da * inv);
                                    let out_a = (a + da_inv).min(255);
                                    let r = div_by_u8(sr_a + ((d >> 16) & 0xFF) * da_inv, out_a);
                                    let g = div_by_u8(sg_a + ((d >> 8) & 0xFF) * da_inv, out_a);
                                    let b = div_by_u8(sb_a + (d & 0xFF) * da_inv, out_a);
                                    *dst = (out_a << 24) | (r << 16) | (g << 8) | b;
                                }
                            }
                        }
                    }
                },
            );
        }
    }

    pub fn fill_round_rect(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, color: u32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let r = r.min(w / 2).min(h / 2).max(0);
        if r == 0 {
            self.fill_rect(x, y, w, h, color);
            return;
        }
        let y = y + self.draw_y_offset;
        let color = self.scale_color_alpha(color);
        let a = (color >> 24) & 0xFF;
        if a == 0 {
            return;
        }
        let r2 = (r * r) as f32;
        let y0 = y.max(0);
        let y1 = (y + h).min(SCREEN_H as i32);
        if y0 >= y1 {
            return;
        }
        let opaque = a == 255;
        let inv = 255 - a;
        let sr_a = ((color >> 16) & 0xFF) * a;
        let sg_a = ((color >> 8) & 0xFF) * a;
        let sb_a = (color & 0xFF) * a;
        let alpha_mode = self.alpha_mode;
        let est_px = ((y1 - y0) as usize).saturating_mul((w as usize).min(SCREEN_W));

        crate::canvas_mt::parallel_rows_mut(
            &mut self.pixels,
            SCREEN_W,
            y0 as usize,
            y1 as usize,
            est_px,
            |sy0, sy1, band| {
                for py_u in sy0..sy1 {
                    let py = py_u as i32;
                    let inset = if py < y + r {
                        let dy = ((y + r) - py) as f32;
                        let span = (r2 - dy * dy).max(0.0).sqrt().floor() as i32;
                        (r - span).max(0)
                    } else if py >= y + h - r {
                        let dy = (py - (y + h - r - 1)) as f32;
                        let span = (r2 - dy * dy).max(0.0).sqrt().floor() as i32;
                        (r - span).max(0)
                    } else {
                        0
                    };
                    let sx0 = (x + inset).max(0) as usize;
                    let sx1 = (x + w - inset).min(SCREEN_W as i32).max(0) as usize;
                    if sx0 >= sx1 {
                        continue;
                    }
                    let row = (py_u - sy0) * SCREEN_W;
                    let slice = &mut band[row + sx0..row + sx1];
                    if opaque {
                        slice.fill(color);
                    } else if !alpha_mode {
                        for dst in slice.iter_mut() {
                            let d = *dst;
                            let cr = div255(sr_a + ((d >> 16) & 0xFF) * inv);
                            let cg = div255(sg_a + ((d >> 8) & 0xFF) * inv);
                            let cb = div255(sb_a + (d & 0xFF) * inv);
                            *dst = 0xFF00_0000 | (cr << 16) | (cg << 8) | cb;
                        }
                    } else {
                        for dst in slice.iter_mut() {
                            let d = *dst;
                            let da = d >> 24;
                            if da == 255 {
                                let cr = div255(sr_a + ((d >> 16) & 0xFF) * inv);
                                let cg = div255(sg_a + ((d >> 8) & 0xFF) * inv);
                                let cb = div255(sb_a + (d & 0xFF) * inv);
                                *dst = 0xFF00_0000 | (cr << 16) | (cg << 8) | cb;
                            } else if da == 0 {
                                *dst = color;
                            } else {
                                let da_inv = div255(da * inv);
                                let out_a = (a + da_inv).min(255);
                                let cr = div_by_u8(sr_a + ((d >> 16) & 0xFF) * da_inv, out_a);
                                let cg = div_by_u8(sg_a + ((d >> 8) & 0xFF) * da_inv, out_a);
                                let cb = div_by_u8(sb_a + (d & 0xFF) * da_inv, out_a);
                                *dst = (out_a << 24) | (cr << 16) | (cg << 8) | cb;
                            }
                        }
                    }
                }
            },
        );
    }

    #[inline(always)]
    fn isqrt_floor(n: i32) -> i32 {
        if n <= 0 {
            return 0;
        }
        let mut s = (n as f64).sqrt() as i32;
        while (s + 1) * (s + 1) <= n {
            s += 1;
        }
        while s * s > n {
            s -= 1;
        }
        s
    }

    #[inline(always)]
    fn isqrt_ceil(n: i32) -> i32 {
        if n <= 0 {
            return 0;
        }
        let s = Self::isqrt_floor(n);
        if s * s < n { s + 1 } else { s }
    }

    /// Crisp 1px rounded outline stroke for subtle glass/paper edges.
    /// Uses O(h + w) per-row perimeter span calculation instead of scanning the full bounding box,
    /// eliminating the O(r^2) bottleneck on large circular disc rings (`stroke_circle`).
    pub fn stroke_round_rect(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, color: u32) {
        let y = y + self.draw_y_offset;
        let color = self.scale_color_alpha(color);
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
        if x0 >= x1 || y0 >= y1 {
            return;
        }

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
            if dy == 0 {
                if on_tb {
                    for px in x0..x1 {
                        let idx = row + px as usize;
                        self.pixels[idx] = blend_pixel(self.pixels[idx], color);
                    }
                } else {
                    if x >= 0 && x < SCREEN_W as i32 {
                        let idx = row + x as usize;
                        self.pixels[idx] = blend_pixel(self.pixels[idx], color);
                    }
                    let rx = x + w - 1;
                    if rx >= 0 && rx < SCREEN_W as i32 {
                        let idx = row + rx as usize;
                        self.pixels[idx] = blend_pixel(self.pixels[idx], color);
                    }
                }
                continue;
            }

            if on_tb {
                let mx0 = (x + r).max(x0);
                let mx1 = (x + w - r).min(x1);
                for px in mx0..mx1 {
                    let idx = row + px as usize;
                    self.pixels[idx] = blend_pixel(self.pixels[idx], color);
                }
            }

            let dy2 = dy * dy;
            if dy2 > r_out2 {
                continue;
            }
            let dx_max = Self::isqrt_floor(r_out2 - dy2).min(r);
            let dx_min = Self::isqrt_ceil(r_in2 - dy2).max(1);
            if dx_min > dx_max {
                continue;
            }

            let lx0 = (x + r - dx_max).max(x0);
            let lx1 = (x + r - dx_min + 1).min(x1);
            for px in lx0..lx1 {
                let idx = row + px as usize;
                self.pixels[idx] = blend_pixel(self.pixels[idx], color);
            }

            let rx0 = (x + w - r - 1 + dx_min).max(x0);
            let rx1 = (x + w - r - 1 + dx_max + 1).min(x1);
            for px in rx0..rx1 {
                let idx = row + px as usize;
                self.pixels[idx] = blend_pixel(self.pixels[idx], color);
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
    /// Uses 16.16 fixed-point horizontal stepping and an opaque fast path (zero inner-loop divisions).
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
        let oy = y + (max_h - dh) / 2 + self.draw_y_offset;

        let py0 = oy.max(0);
        let py1 = (oy + dh).min(SCREEN_H as i32);
        let px0 = ox.max(0);
        let px1 = (ox + dw).min(SCREEN_W as i32);
        if py0 >= py1 || px0 >= px1 {
            return (ox, oy, dw, dh);
        }

        let step_x = (((img.width as u64) << 16) / (dw as u64)).max(1);
        let max_sx = img.width - 1;
        let start_dx = (px0 - ox) as u64;
        let init_sx = start_dx * step_x;
        let alpha_mul = self.draw_alpha_mul;
        if alpha_mul == 0 {
            return (ox, oy, dw, dh);
        }
        let est_px = ((px1 - px0) as usize) * ((py1 - py0) as usize);

        crate::canvas_mt::parallel_rows_mut(
            &mut self.pixels,
            SCREEN_W,
            py0 as usize,
            py1 as usize,
            est_px,
            |sy0, sy1, band| {
                for py_u in sy0..sy1 {
                    let py = py_u as i32;
                    let dy = (py - oy) as usize;
                    let sy = ((dy * img.height) / dh as usize).min(img.height - 1);
                    let row = (py_u - sy0) * SCREEN_W;
                    let src_row = &img.pixels[sy * img.width..(sy + 1) * img.width];
                    let dst_slice = &mut band[row + px0 as usize..row + px1 as usize];
                    let mut sx_acc = init_sx;
                    if alpha_mul == 255 && img.is_opaque {
                        for dst in dst_slice.iter_mut() {
                            let sx = ((sx_acc >> 16) as usize).min(max_sx);
                            sx_acc += step_x;
                            *dst = src_row[sx];
                        }
                    } else if alpha_mul == 255 {
                        for dst in dst_slice.iter_mut() {
                            let sx = ((sx_acc >> 16) as usize).min(max_sx);
                            sx_acc += step_x;
                            let src = src_row[sx];
                            if (src >> 24) == 255 {
                                *dst = src;
                            } else {
                                *dst = blend_pixel(*dst, src);
                            }
                        }
                    } else {
                        for dst in dst_slice.iter_mut() {
                            let sx = ((sx_acc >> 16) as usize).min(max_sx);
                            sx_acc += step_x;
                            let src = src_row[sx];
                            let sa = div255(((src >> 24) & 0xFF) * alpha_mul as u32);
                            if sa > 0 {
                                *dst = blend_pixel(*dst, (sa << 24) | (src & 0x00FF_FFFF));
                            }
                        }
                    }
                }
            },
        );
        (ox, oy, dw, dh)
    }

    /// Blit a source sub-rectangle `[sx0, sx0 + sw) x [sy0, sy0 + sh)` from `img` scaled into
    /// destination rectangle `[dx0, dx0 + dw) x [dy0, dy0 + dh)` (already offset by `draw_y_offset`).
    #[allow(clippy::too_many_arguments)]
    fn blit_subrect_scaled(
        &mut self,
        img: &DecodedImage,
        sx0: usize,
        sy0: usize,
        sw: usize,
        sh: usize,
        dx0: i32,
        dy0: i32,
        dw: i32,
        dh: i32,
        alpha_mul: u8,
    ) {
        if sw == 0 || sh == 0 || dw <= 0 || dh <= 0 || alpha_mul == 0 {
            return;
        }
        let py0 = dy0.max(0);
        let py1 = (dy0 + dh).min(SCREEN_H as i32);
        let px0 = dx0.max(0);
        let px1 = (dx0 + dw).min(SCREEN_W as i32);
        if py0 >= py1 || px0 >= px1 {
            return;
        }

        let step_x = (((sw as u64) << 16) / (dw as u64)).max(1);
        let max_sx = (sx0 + sw - 1).min(img.width - 1);
        let max_sy = (sy0 + sh - 1).min(img.height - 1);
        let init_sx = ((px0 - dx0) as u64) * step_x;

        for py in py0..py1 {
            let dy = (py - dy0) as usize;
            let sy = (sy0 + (dy * sh) / dh as usize).min(max_sy);
            let row = py as usize * SCREEN_W;
            let src_row = &img.pixels[sy * img.width..(sy + 1) * img.width];
            let dst_slice = &mut self.pixels[row + px0 as usize..row + px1 as usize];
            let mut sx_acc = init_sx;
            if alpha_mul == 255 {
                for dst in dst_slice.iter_mut() {
                    let sx = (sx0 + (sx_acc >> 16) as usize).min(max_sx);
                    sx_acc += step_x;
                    let src = src_row[sx];
                    let sa = src >> 24;
                    if sa == 255 {
                        *dst = src;
                    } else if sa > 0 {
                        *dst = blend_pixel(*dst, src);
                    }
                }
            } else {
                for dst in dst_slice.iter_mut() {
                    let sx = (sx0 + (sx_acc >> 16) as usize).min(max_sx);
                    sx_acc += step_x;
                    let src = src_row[sx];
                    let sa = div255(((src >> 24) & 0xFF) * alpha_mul as u32);
                    if sa > 0 {
                        *dst = blend_pixel(*dst, (sa << 24) | (src & 0x00FF_FFFF));
                    }
                }
            }
        }
    }

    /// Draw a 9-slice (9-patch) stretchable border texture into `[x, x + w) x [y, y + h)`.
    ///
    /// - `slice`: `[left, top, right, bottom]` insets in source image pixels.
    /// - `alpha`: opacity multiplier in `0.0..=1.0` (combined with active `draw_alpha_mul`).
    /// - `fill_center`: when `false`, skips the center patch so only the border frame is drawn.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_nine_slice(
        &mut self,
        img: &DecodedImage,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        slice: [u32; 4],
        alpha: f32,
        fill_center: bool,
    ) {
        if img.width == 0 || img.height == 0 || w <= 0 || h <= 0 || alpha <= 0.001 {
            return;
        }
        let eff_alpha = ((alpha.clamp(0.0, 1.0) * self.draw_alpha_mul as f32).round() as u32)
            .min(255) as u8;
        if eff_alpha == 0 {
            return;
        }

        let sw = img.width;
        let sh = img.height;

        // Clamp source insets proportionally if they exceed source dimensions.
        let mut sl = slice[0] as usize;
        let mut st = slice[1] as usize;
        let mut sr = slice[2] as usize;
        let mut sb = slice[3] as usize;
        if sl + sr > sw {
            let total = (sl + sr) as f32;
            sl = ((sl as f32 / total) * sw as f32).floor() as usize;
            sr = sw.saturating_sub(sl);
        }
        if st + sb > sh {
            let total = (st + sb) as f32;
            st = ((st as f32 / total) * sh as f32).floor() as usize;
            sb = sh.saturating_sub(st);
        }
        let scw = sw.saturating_sub(sl + sr);
        let sch = sh.saturating_sub(st + sb);

        // Clamp destination corner sizes proportionally if destination rect is smaller than corners.
        let mut dl = sl as i32;
        let mut dr = sr as i32;
        let mut dt = st as i32;
        let mut db = sb as i32;
        if dl + dr > w {
            let total = (dl + dr) as f32;
            dl = ((dl as f32 / total) * w as f32).floor() as i32;
            dr = (w - dl).max(0);
        }
        if dt + db > h {
            let total = (dt + db) as f32;
            dt = ((dt as f32 / total) * h as f32).floor() as i32;
            db = (h - dt).max(0);
        }
        let dcw = (w - dl - dr).max(0);
        let dch = (h - dt - db).max(0);

        let oy = y + self.draw_y_offset;
        let sx = [0, sl, sl + scw];
        let sws = [sl, scw, sr];
        let sy = [0, st, st + sch];
        let shs = [st, sch, sb];

        let dx = [x, x + dl, x + dl + dcw];
        let dws = [dl, dcw, dr];
        let dy = [oy, oy + dt, oy + dt + dch];
        let dhs = [dt, dch, db];

        for row in 0..3 {
            if shs[row] == 0 || dhs[row] <= 0 {
                continue;
            }
            for col in 0..3 {
                if row == 1 && col == 1 && !fill_center {
                    continue;
                }
                if sws[col] == 0 || dws[col] <= 0 {
                    continue;
                }
                self.blit_subrect_scaled(
                    img,
                    sx[col],
                    sy[row],
                    sws[col],
                    shs[row],
                    dx[col],
                    dy[row],
                    dws[col],
                    dhs[row],
                    eff_alpha,
                );
            }
        }
    }

    /// Draw image scaled to cover `[x, x + w) x [y, y + h)` with centered aspect-preserving crop.
    /// Uses 16.16 fixed-point horizontal stepping and an opaque fast path (zero inner-loop divisions).
    pub fn draw_image_cover(
        &mut self,
        img: &DecodedImage,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    ) {
        if img.width == 0 || img.height == 0 || w <= 0 || h <= 0 {
            return;
        }
        let scale = (w as f32 / img.width as f32).max(h as f32 / img.height as f32);
        let scaled_w = img.width as f32 * scale;
        let scaled_h = img.height as f32 * scale;
        let crop_ox = (scaled_w - w as f32) * 0.5;
        let crop_oy = (scaled_h - h as f32) * 0.5;
        let y = y + self.draw_y_offset;

        let py0 = y.max(0);
        let py1 = (y + h).min(SCREEN_H as i32);
        let px0 = x.max(0);
        let px1 = (x + w).min(SCREEN_W as i32);
        if py0 >= py1 || px0 >= px1 {
            return;
        }

        let inv_scale = 1.0 / scale;
        let step_x = ((inv_scale * 65536.0) as u64).max(1);
        let init_sx = (((px0 - x) as f32 + crop_ox) * inv_scale * 65536.0).max(0.0) as u64;
        let max_sx = img.width - 1;
        let alpha_mul = self.draw_alpha_mul;
        if alpha_mul == 0 {
            return;
        }
        let est_px = ((px1 - px0) as usize) * ((py1 - py0) as usize);

        crate::canvas_mt::parallel_rows_mut(
            &mut self.pixels,
            SCREEN_W,
            py0 as usize,
            py1 as usize,
            est_px,
            |sy0, sy1, band| {
                for py_u in sy0..sy1 {
                    let py = py_u as i32;
                    let dy = py - y;
                    let sy = (((dy as f32 + crop_oy) * inv_scale) as usize).min(img.height - 1);
                    let row = (py_u - sy0) * SCREEN_W;
                    let src_row = &img.pixels[sy * img.width..(sy + 1) * img.width];
                    let dst_slice = &mut band[row + px0 as usize..row + px1 as usize];
                    let mut sx_acc = init_sx;
                    if alpha_mul == 255 && img.is_opaque {
                        for dst in dst_slice.iter_mut() {
                            let sx = ((sx_acc >> 16) as usize).min(max_sx);
                            sx_acc += step_x;
                            *dst = src_row[sx];
                        }
                    } else if alpha_mul == 255 {
                        for dst in dst_slice.iter_mut() {
                            let sx = ((sx_acc >> 16) as usize).min(max_sx);
                            sx_acc += step_x;
                            let src = src_row[sx];
                            if (src >> 24) == 255 {
                                *dst = src;
                            } else {
                                *dst = blend_pixel(*dst, src);
                            }
                        }
                    } else {
                        for dst in dst_slice.iter_mut() {
                            let sx = ((sx_acc >> 16) as usize).min(max_sx);
                            sx_acc += step_x;
                            let src = src_row[sx];
                            let sa = div255(((src >> 24) & 0xFF) * alpha_mul as u32);
                            if sa > 0 {
                                *dst = blend_pixel(*dst, (sa << 24) | (src & 0x00FF_FFFF));
                            }
                        }
                    }
                }
            },
        );
    }

    /// Draw image scaled to cover `[x, x + w) x [y, y + h)` clipped cleanly to a rounded rect.
    /// Used for recessed cartridge labels, cover cards, and arcade CRT screens.
    pub fn draw_image_round_cover(
        &mut self,
        img: &DecodedImage,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        r: i32,
    ) {
        self.draw_image_round_cover_dimmed(img, x, y, w, h, r, 0);
    }

    /// Single-pass rounded cover draw with optional darkening toward black (`darken_alpha`: 0..=255).
    /// Eliminates redundant full-card veil blending passes on opaque cover images.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_image_round_cover_dimmed(
        &mut self,
        img: &DecodedImage,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        r: i32,
        darken_alpha: u8,
    ) {
        if img.width == 0 || img.height == 0 || w <= 0 || h <= 0 {
            return;
        }
        let r = r.min(w / 2).min(h / 2).max(0);
        if r == 0 && darken_alpha == 0 {
            self.draw_image_cover(img, x, y, w, h);
            return;
        }
        let y = y + self.draw_y_offset;
        let scale = (w as f32 / img.width as f32).max(h as f32 / img.height as f32);
        let scaled_w = img.width as f32 * scale;
        let scaled_h = img.height as f32 * scale;
        let crop_ox = (scaled_w - w as f32) * 0.5;
        let crop_oy = (scaled_h - h as f32) * 0.5;
        let r2 = (r * r) as f32;

        let inv_scale = 1.0 / scale;
        let step_x = ((inv_scale * 65536.0) as u64).max(1);
        let max_sx = img.width - 1;
        let inv_dim = 255u32 - darken_alpha as u32;
        let mid_px0 = x.max(0);
        let mid_px1 = (x + w).min(SCREEN_W as i32);
        let mid_init_sx = (((mid_px0 - x) as f32 + crop_ox) * inv_scale * 65536.0).max(0.0) as u64;
        let alpha_mul = self.draw_alpha_mul;
        if alpha_mul == 0 {
            return;
        }

        let y0 = y.max(0);
        let y1 = (y + h).min(SCREEN_H as i32);
        if y0 >= y1 {
            return;
        }
        let est_px = ((y1 - y0) as usize).saturating_mul((w as usize).min(SCREEN_W));

        crate::canvas_mt::parallel_rows_mut(
            &mut self.pixels,
            SCREEN_W,
            y0 as usize,
            y1 as usize,
            est_px,
            |sy0, sy1, band| {
                for py_u in sy0..sy1 {
                    let py = py_u as i32;
                    let dy = py - y;
                    let (px0, px1, init_sx) = if r > 0 && py < y + r {
                        let d = ((y + r) - py) as f32;
                        let span = (r2 - d * d).max(0.0).sqrt().floor() as i32;
                        let inset = (r - span).max(0);
                        let lx0 = (x + inset).max(0);
                        let lx1 = (x + w - inset).min(SCREEN_W as i32);
                        let lsx =
                            (((lx0 - x) as f32 + crop_ox) * inv_scale * 65536.0).max(0.0) as u64;
                        (lx0, lx1, lsx)
                    } else if r > 0 && py >= y + h - r {
                        let d = (py - (y + h - r - 1)) as f32;
                        let span = (r2 - d * d).max(0.0).sqrt().floor() as i32;
                        let inset = (r - span).max(0);
                        let lx0 = (x + inset).max(0);
                        let lx1 = (x + w - inset).min(SCREEN_W as i32);
                        let lsx =
                            (((lx0 - x) as f32 + crop_ox) * inv_scale * 65536.0).max(0.0) as u64;
                        (lx0, lx1, lsx)
                    } else {
                        (mid_px0, mid_px1, mid_init_sx)
                    };
                    if px0 >= px1 {
                        continue;
                    }
                    let sy = (((dy as f32 + crop_oy) * inv_scale) as usize).min(img.height - 1);
                    let row = (py_u - sy0) * SCREEN_W;
                    let src_row = &img.pixels[sy * img.width..(sy + 1) * img.width];
                    let dst_slice = &mut band[row + px0 as usize..row + px1 as usize];
                    let mut sx_acc = init_sx;
                    if alpha_mul < 255 {
                        let am = alpha_mul as u32;
                        for dst in dst_slice.iter_mut() {
                            let sx = ((sx_acc >> 16) as usize).min(max_sx);
                            sx_acc += step_x;
                            let src = src_row[sx];
                            let sa = div255(((src >> 24) & 0xFF) * am);
                            if sa > 0 {
                                let (sr, sg, sb) = if darken_alpha == 0 {
                                    ((src >> 16) & 0xFF, (src >> 8) & 0xFF, src & 0xFF)
                                } else {
                                    (
                                        div255(((src >> 16) & 0xFF) * inv_dim),
                                        div255(((src >> 8) & 0xFF) * inv_dim),
                                        div255((src & 0xFF) * inv_dim),
                                    )
                                };
                                *dst = blend_pixel(*dst, (sa << 24) | (sr << 16) | (sg << 8) | sb);
                            }
                        }
                    } else if img.is_opaque && darken_alpha == 0 {
                        for dst in dst_slice.iter_mut() {
                            let sx = ((sx_acc >> 16) as usize).min(max_sx);
                            sx_acc += step_x;
                            *dst = src_row[sx];
                        }
                    } else if img.is_opaque {
                        for dst in dst_slice.iter_mut() {
                            let sx = ((sx_acc >> 16) as usize).min(max_sx);
                            sx_acc += step_x;
                            let src = src_row[sx];
                            let cr = div255(((src >> 16) & 0xFF) * inv_dim);
                            let cg = div255(((src >> 8) & 0xFF) * inv_dim);
                            let cb = div255((src & 0xFF) * inv_dim);
                            *dst = 0xFF00_0000 | (cr << 16) | (cg << 8) | cb;
                        }
                    } else if darken_alpha == 0 {
                        for dst in dst_slice.iter_mut() {
                            let sx = ((sx_acc >> 16) as usize).min(max_sx);
                            sx_acc += step_x;
                            let src = src_row[sx];
                            if (src >> 24) == 255 {
                                *dst = src;
                            } else {
                                *dst = blend_pixel(*dst, src);
                            }
                        }
                    } else {
                        for dst in dst_slice.iter_mut() {
                            let sx = ((sx_acc >> 16) as usize).min(max_sx);
                            sx_acc += step_x;
                            let src = src_row[sx];
                            let mixed = if (src >> 24) == 255 {
                                src
                            } else {
                                blend_pixel(*dst, src)
                            };
                            let cr = div255(((mixed >> 16) & 0xFF) * inv_dim);
                            let cg = div255(((mixed >> 8) & 0xFF) * inv_dim);
                            let cb = div255((mixed & 0xFF) * inv_dim);
                            *dst = 0xFF00_0000 | (cr << 16) | (cg << 8) | cb;
                        }
                    }
                }
            },
        );
    }

    /// Draw image mapped onto a circular optical disc label centered at `(cx, cy)` with
    /// outer radius `outer_r`, skipping the central hub `< inner_hole_r`, rotated by `angle_rad`.
    pub fn draw_image_circle_rotated(
        &mut self,
        img: &DecodedImage,
        cx: i32,
        cy: i32,
        outer_r: i32,
        inner_hole_r: i32,
        angle_rad: f32,
    ) {
        let alpha_mul = self.draw_alpha_mul;
        if img.width == 0 || img.height == 0 || outer_r <= 2 || alpha_mul == 0 {
            return;
        }
        let outer_r2 = outer_r * outer_r;
        let inner_r = inner_hole_r.max(0);
        let inner_r2 = inner_r * inner_r;

        let side = img.width.min(img.height) as f32;
        let inv_scale = side / (2.0 * outer_r as f32);
        let src_cx = img.width as f32 * 0.5;
        let src_cy = img.height as f32 * 0.5;
        let cos_a = (-angle_rad).cos() * inv_scale;
        let sin_a = (-angle_rad).sin() * inv_scale;
        let max_sx = (img.width - 1) as i32;
        let max_sy = (img.height - 1) as i32;

        let cy = cy + self.draw_y_offset;
        let y0 = (cy - outer_r).max(0);
        let y1 = (cy + outer_r + 1).min(SCREEN_H as i32);
        if y0 >= y1 {
            return;
        }
        let est_px = ((y1 - y0) as usize).saturating_mul(((outer_r * 2) as usize).min(SCREEN_W));

        crate::canvas_mt::parallel_rows_mut(
            &mut self.pixels,
            SCREEN_W,
            y0 as usize,
            y1 as usize,
            est_px,
            |sy0, sy1, band| {
                for py_u in sy0..sy1 {
                    let py = py_u as i32;
                    let dy = py - cy;
                    let dy2 = dy * dy;
                    if dy2 > outer_r2 {
                        continue;
                    }
                    let max_dx = ((outer_r2 - dy2) as f32).sqrt().floor() as i32;
                    let px0 = (cx - max_dx).max(0);
                    let px1 = (cx + max_dx + 1).min(SCREEN_W as i32);
                    if px0 >= px1 {
                        continue;
                    }
                    let dy_f = dy as f32;
                    let base_u = src_cx - dy_f * sin_a;
                    let base_v = src_cy + dy_f * cos_a;
                    let row = (py_u - sy0) * SCREEN_W;
                    if alpha_mul == 255 && img.is_opaque {
                        for px in px0..px1 {
                            let dx = px - cx;
                            if inner_r2 > 0 && dx * dx + dy2 < inner_r2 {
                                continue;
                            }
                            let dx_f = dx as f32;
                            let sx = ((base_u + dx_f * cos_a) as i32).clamp(0, max_sx) as usize;
                            let sy = ((base_v + dx_f * sin_a) as i32).clamp(0, max_sy) as usize;
                            band[row + px as usize] = img.pixels[sy * img.width + sx];
                        }
                    } else if alpha_mul == 255 {
                        for px in px0..px1 {
                            let dx = px - cx;
                            if inner_r2 > 0 && dx * dx + dy2 < inner_r2 {
                                continue;
                            }
                            let dx_f = dx as f32;
                            let sx = ((base_u + dx_f * cos_a) as i32).clamp(0, max_sx) as usize;
                            let sy = ((base_v + dx_f * sin_a) as i32).clamp(0, max_sy) as usize;
                            let src = img.pixels[sy * img.width + sx];
                            let dst = &mut band[row + px as usize];
                            if (src >> 24) == 255 {
                                *dst = src;
                            } else {
                                *dst = blend_pixel(*dst, src);
                            }
                        }
                    } else {
                        let am = alpha_mul as u32;
                        for px in px0..px1 {
                            let dx = px - cx;
                            if inner_r2 > 0 && dx * dx + dy2 < inner_r2 {
                                continue;
                            }
                            let dx_f = dx as f32;
                            let sx = ((base_u + dx_f * cos_a) as i32).clamp(0, max_sx) as usize;
                            let sy = ((base_v + dx_f * sin_a) as i32).clamp(0, max_sy) as usize;
                            let src = img.pixels[sy * img.width + sx];
                            let sa = div255(((src >> 24) & 0xFF) * am);
                            if sa > 0 {
                                let dst = &mut band[row + px as usize];
                                *dst = blend_pixel(*dst, (sa << 24) | (src & 0x00FF_FFFF));
                            }
                        }
                    }
                }
            },
        );
    }

    pub fn measure_text(&mut self, size: u16, text: &str) -> i32 {
        if self.font.is_none() && self.fallback_fonts.is_empty() {
            return 0;
        }
        let mut w = 0.0f32;
        for ch in text.chars() {
            if ch == '\n' {
                break;
            }
            if !self.ensure_glyph(ch, size) {
                continue;
            }
            w += self.glyph_cache[&(ch, size)].advance_width;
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
        self.draw_text_ellipsis(cx - tw / 2, y, size, color, max_w, text);
    }

    pub fn wrap_text_lines(&mut self, size: u16, max_w: i32, max_lines: usize, text: &str) -> Vec<String> {
        if max_lines == 0 || max_w <= 0 {
            return Vec::new();
        }
        let mut lines = Vec::new();
        let mut remaining = text.trim();
        while !remaining.is_empty() && lines.len() + 1 < max_lines {
            if self.measure_text(size, remaining) <= max_w {
                lines.push(remaining.to_string());
                remaining = "";
                break;
            }
            let mut split_idx = 0usize;
            for (idx, ch) in remaining.char_indices() {
                let end = idx + ch.len_utf8();
                if self.measure_text(size, &remaining[..end]) > max_w {
                    break;
                }
                split_idx = end;
            }
            if split_idx == 0 {
                if let Some((idx, ch)) = remaining.char_indices().next() {
                    split_idx = idx + ch.len_utf8();
                }
            }
            // Avoid leaving opening brackets hanging at the end of a wrapped line
            let candidate = remaining[..split_idx].trim_end();
            if let Some((last_idx, last_ch)) = candidate.char_indices().last() {
                if last_idx > 0 && matches!(last_ch, '(' | '（' | '[' | '【' | '《' | '{' | '「' | '『') {
                    split_idx = last_idx;
                }
            }
            let chunk = remaining[..split_idx].trim_end();
            lines.push(chunk.to_string());
            remaining = remaining[split_idx..].trim_start();
        }
        if !remaining.is_empty() {
            lines.push(remaining.to_string());
        }
        lines
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_centered_wrapped(
        &mut self,
        cx: i32,
        y: i32,
        size: u16,
        line_gap: i32,
        color: u32,
        max_w: i32,
        max_lines: usize,
        text: &str,
    ) {
        let lines = self.wrap_text_lines(size, max_w, max_lines, text);
        let step = size as i32 + line_gap;
        for (i, line) in lines.iter().enumerate() {
            let ly = y + i as i32 * step;
            let tw = self.measure_text(size, line).min(max_w);
            self.draw_text_ellipsis(cx - tw / 2, ly, size, color, max_w, line);
        }
    }

    pub fn draw_text_ellipsis(
        &mut self,
        x: i32,
        y: i32,
        size: u16,
        color: u32,
        max_w: i32,
        text: &str,
    ) {
        if max_w <= 0 {
            return;
        }
        if self.measure_text(size, text) <= max_w {
            self.draw_text(x, y, size, color, max_w, text);
            return;
        }
        if self.font.is_none() && self.fallback_fonts.is_empty() {
            return;
        }
        let ell = "…";
        if !self.ensure_glyph('…', size) {
            return;
        }
        let ell_w = self.glyph_cache[&('…', size)].advance_width;
        let budget = (max_w as f32 - ell_w).max(0.0);

        let mut acc = 0.0f32;
        let mut end_byte = 0usize;
        for (idx, ch) in text.char_indices() {
            if ch == '\n' {
                break;
            }
            if !self.ensure_glyph(ch, size) {
                continue;
            }
            let adv = self.glyph_cache[&(ch, size)].advance_width;
            if acc + adv > budget {
                break;
            }
            acc += adv;
            end_byte = idx + ch.len_utf8();
        }
        let truncated = format!("{}{}", &text[..end_byte], ell);
        self.draw_text(x, y, size, color, max_w, &truncated);
    }

    pub fn draw_text_marquee(
        &mut self,
        x: i32,
        y: i32,
        size: u16,
        color: u32,
        max_w: i32,
        text: &str,
        elapsed_secs: f32,
    ) -> bool {
        if max_w <= 0 {
            return false;
        }
        if elapsed_secs < 0.0 {
            self.draw_text_ellipsis(x, y, size, color, max_w, text);
            return false;
        }
        let tw = self.measure_text(size, text);
        if tw <= max_w {
            self.draw_text(x, y, size, color, max_w, text);
            return false;
        }
        const PAUSE_SECS: f32 = 1.2;
        const SPEED_PX_PER_SEC: f32 = 44.0;
        const GAP_PX: f32 = 48.0;
        let cycle_w = tw as f32 + GAP_PX;
        let scroll_px = if elapsed_secs <= PAUSE_SECS {
            0.0
        } else {
            ((elapsed_secs - PAUSE_SECS) * SPEED_PX_PER_SEC) % cycle_w
        };
        let start_x = x as f32 - scroll_px;
        let clip_max_x = x + max_w;
        self.draw_text_clipped(start_x, y, size, color, x, clip_max_x, text);
        if start_x + cycle_w < clip_max_x as f32 {
            self.draw_text_clipped(start_x + cycle_w, y, size, color, x, clip_max_x, text);
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text_clipped(
        &mut self,
        start_x: f32,
        y: i32,
        size: u16,
        color: u32,
        clip_min_x: i32,
        clip_max_x: i32,
        text: &str,
    ) {
        if self.font.is_none() && self.fallback_fonts.is_empty() {
            return;
        }
        let vis_min_x = clip_min_x.max(0);
        let vis_max_x = clip_max_x.min(SCREEN_W as i32);
        if vis_min_x >= vis_max_x {
            return;
        }
        let y = y + self.draw_y_offset;
        let color = self.scale_color_alpha(color);
        let mut cursor_x = start_x;
        let baseline = y as f32 + size as f32 * 0.85;
        let cr = (color >> 16) & 0xFF;
        let cg = (color >> 8) & 0xFF;
        let cb = color & 0xFF;
        let base_a = (color >> 24) & 0xFF;
        let opaque_color = 0xFF00_0000 | (cr << 16) | (cg << 8) | cb;

        for ch in text.chars() {
            if ch == '\n' {
                break;
            }
            if !self.ensure_glyph(ch, size) {
                continue;
            }
            let g = &self.glyph_cache[&(ch, size)];
            let gx = cursor_x.round() as i32 + g.xmin;
            if gx >= vis_max_x {
                break;
            }
            if gx + g.width as i32 > vis_min_x {
                let gy = baseline.round() as i32 + g.ymin_from_baseline;
                let row_start = (-gy).max(0) as usize;
                let row_end = g.height.min((SCREEN_H as i32 - gy).max(0) as usize);
                let col_start = (vis_min_x - gx).max(0) as usize;
                let col_end = g.width.min((vis_max_x - gx).max(0) as usize);
                for row_i in row_start..row_end {
                    let row_off = (gy + row_i as i32) as usize * SCREEN_W;
                    let bmp_off = row_i * g.width;
                    for col_i in col_start..col_end {
                        let cov = g.bitmap[bmp_off + col_i] as u32;
                        if cov == 0 {
                            continue;
                        }
                        let a = if base_a == 255 { cov } else { div255(cov * base_a) };
                        let dst_idx = row_off + (gx + col_i as i32) as usize;
                        if a == 255 {
                            self.pixels[dst_idx] = opaque_color;
                        } else if a > 0 {
                            let d = self.pixels[dst_idx];
                            let inv = 255 - a;
                            if !self.alpha_mode {
                                let r = div255(cr * a + ((d >> 16) & 0xFF) * inv);
                                let g_ch = div255(cg * a + ((d >> 8) & 0xFF) * inv);
                                let b = div255(cb * a + (d & 0xFF) * inv);
                                self.pixels[dst_idx] = 0xFF00_0000 | (r << 16) | (g_ch << 8) | b;
                            } else {
                                let da = d >> 24;
                                if da == 255 {
                                    let r = div255(cr * a + ((d >> 16) & 0xFF) * inv);
                                    let g_ch = div255(cg * a + ((d >> 8) & 0xFF) * inv);
                                    let b = div255(cb * a + (d & 0xFF) * inv);
                                    self.pixels[dst_idx] =
                                        0xFF00_0000 | (r << 16) | (g_ch << 8) | b;
                                } else if da == 0 {
                                    self.pixels[dst_idx] = (a << 24) | (cr << 16) | (cg << 8) | cb;
                                } else {
                                    let da_inv = div255(da * inv);
                                    let out_a = (a + da_inv).min(255);
                                    let r = div_by_u8(cr * a + ((d >> 16) & 0xFF) * da_inv, out_a);
                                    let g_ch =
                                        div_by_u8(cg * a + ((d >> 8) & 0xFF) * da_inv, out_a);
                                    let b = div_by_u8(cb * a + (d & 0xFF) * da_inv, out_a);
                                    self.pixels[dst_idx] =
                                        (out_a << 24) | (r << 16) | (g_ch << 8) | b;
                                }
                            }
                        }
                    }
                }
            }
            cursor_x += g.advance_width;
        }
    }

    pub fn encode_png(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(SCREEN_W * SCREEN_H);
        {
            let mut encoder = png::Encoder::new(&mut out, SCREEN_W as u32, SCREEN_H as u32);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder
                .write_header()
                .map_err(|e| format!("png header failed: {e}"))?;

            let mut rgba = Vec::with_capacity(SCREEN_W * SCREEN_H * 4);
            for &px in &self.pixels {
                let a = ((px >> 24) & 0xFF) as u8;
                let r = ((px >> 16) & 0xFF) as u8;
                let g = ((px >> 8) & 0xFF) as u8;
                let b = (px & 0xFF) as u8;
                rgba.extend_from_slice(&[r, g, b, a]);
            }
            writer
                .write_image_data(&rgba)
                .map_err(|e| format!("png write failed: {e}"))?;
        }
        Ok(out)
    }

    pub fn save_png(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
            }
        }
        let png_bytes = self.encode_png()?;
        fs::write(path, png_bytes).map_err(|e| format!("failed to write {}: {e}", path.display()))
    }

    pub fn draw_text(&mut self, x: i32, y: i32, size: u16, color: u32, max_w: i32, text: &str) {
        if self.font.is_none() && self.fallback_fonts.is_empty() {
            return;
        }
        let y = y + self.draw_y_offset;
        let color = self.scale_color_alpha(color);
        let mut cursor_x = x as f32;
        let baseline = y as f32 + size as f32 * 0.85;
        let limit_x = (x + max_w) as f32;

        for ch in text.chars() {
            if ch == '\n' {
                break;
            }
            if !self.ensure_glyph(ch, size) {
                continue;
            }
            let g = &self.glyph_cache[&(ch, size)];
            if cursor_x + g.advance_width > limit_x {
                break;
            }
            let gx = cursor_x.round() as i32 + g.xmin;
            let gy = baseline.round() as i32 + g.ymin_from_baseline;
            let cr = (color >> 16) & 0xFF;
            let cg = (color >> 8) & 0xFF;
            let cb = color & 0xFF;
            let base_a = (color >> 24) & 0xFF;

            let opaque_color = 0xFF00_0000 | (cr << 16) | (cg << 8) | cb;
            let row_start = (-gy).max(0) as usize;
            let row_end = g.height.min((SCREEN_H as i32 - gy).max(0) as usize);
            let col_start = (-gx).max(0) as usize;
            let col_end = g.width.min((SCREEN_W as i32 - gx).max(0) as usize);
            for row_i in row_start..row_end {
                let row_off = (gy + row_i as i32) as usize * SCREEN_W;
                let bmp_off = row_i * g.width;
                for col_i in col_start..col_end {
                    let cov = g.bitmap[bmp_off + col_i] as u32;
                    if cov == 0 {
                        continue;
                    }
                    let a = if base_a == 255 { cov } else { div255(cov * base_a) };
                    let dst_idx = row_off + (gx + col_i as i32) as usize;
                    if a == 255 {
                        self.pixels[dst_idx] = opaque_color;
                    } else if a > 0 {
                        let d = self.pixels[dst_idx];
                        let inv = 255 - a;
                        if !self.alpha_mode {
                            let r = div255(cr * a + ((d >> 16) & 0xFF) * inv);
                            let g_ch = div255(cg * a + ((d >> 8) & 0xFF) * inv);
                            let b = div255(cb * a + (d & 0xFF) * inv);
                            self.pixels[dst_idx] = 0xFF00_0000 | (r << 16) | (g_ch << 8) | b;
                        } else {
                            let da = d >> 24;
                            if da == 255 {
                                let r = div255(cr * a + ((d >> 16) & 0xFF) * inv);
                                let g_ch = div255(cg * a + ((d >> 8) & 0xFF) * inv);
                                let b = div255(cb * a + (d & 0xFF) * inv);
                                self.pixels[dst_idx] = 0xFF00_0000 | (r << 16) | (g_ch << 8) | b;
                            } else if da == 0 {
                                self.pixels[dst_idx] = (a << 24) | (cr << 16) | (cg << 8) | cb;
                            } else {
                                let da_inv = div255(da * inv);
                                let out_a = (a + da_inv).min(255);
                                let r = div_by_u8(cr * a + ((d >> 16) & 0xFF) * da_inv, out_a);
                                let g_ch = div_by_u8(cg * a + ((d >> 8) & 0xFF) * da_inv, out_a);
                                let b = div_by_u8(cb * a + (d & 0xFF) * da_inv, out_a);
                                self.pixels[dst_idx] = (out_a << 24) | (r << 16) | (g_ch << 8) | b;
                            }
                        }
                    }
                }
            }
            cursor_x += g.advance_width;
        }
    }
}

fn detect_pkg_dir() -> Option<PathBuf> {
    for var in ["FLUXOS_PACKAGE_DIR", "BASEOS_PACKAGE_DIR"] {
        if let Some(dir) = std::env::var_os(var) {
            let p = PathBuf::from(dir);
            if !p.as_os_str().is_empty() {
                return Some(p);
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(bin_dir) = exe.parent() {
            if bin_dir.file_name().is_some_and(|n| n == "bin") {
                if let Some(pkg) = bin_dir.parent() {
                    return Some(pkg.to_path_buf());
                }
            }
        }
    }
    None
}

pub fn resolve_font_candidates_with_pkg(
    custom: Option<&Path>,
    env_path: Option<&Path>,
    pkg_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(p) = custom {
        if !p.as_os_str().is_empty() {
            out.push(p.to_path_buf());
        }
    }
    if let Some(p) = env_path {
        if !p.as_os_str().is_empty() {
            out.push(p.to_path_buf());
        }
    }
    if let Some(dir) = pkg_dir {
        if !dir.as_os_str().is_empty() {
            out.push(dir.join("assets/fonts/NotoSansCJKsc-Regular.otf"));
            out.push(dir.join("assets/fonts/NotoSansSC-Regular.otf"));
            out.push(dir.join("assets/fonts/SarasaUiSC-Regular.ttf"));
        }
    }
    let system_candidates = [
        // Pocket AIS / FluxOS primary CJK font (must remain first system candidate)
        "/usr/share/fluxos/boot-cjk.ttc",
        "/usr/share/fluxos/boot.ttf",
        // Desktop Linux CJK fallbacks
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        // Desktop Windows CJK fallbacks
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
        r"C:\Windows\Fonts\segoeui.ttf",
    ];
    for p in system_candidates {
        out.push(PathBuf::from(p));
    }
    out
}

#[cfg(test)]
pub fn resolve_font_candidates(custom: Option<&Path>, env_path: Option<&Path>) -> Vec<PathBuf> {
    resolve_font_candidates_with_pkg(custom, env_path, None)
}

pub fn resolve_fallback_font_candidates(pkg_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(dir) = pkg_dir {
        if !dir.as_os_str().is_empty() {
            out.push(dir.join("assets/fonts/NotoSansSymbols2-Regular.ttf"));
            out.push(dir.join("assets/fonts/NotoEmoji-Regular.ttf"));
        }
    }
    let local_and_system = [
        "assets/fonts/NotoSansSymbols2-Regular.ttf",
        "assets/fonts/NotoEmoji-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansSymbols2-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoEmoji-Regular.ttf",
        "/usr/share/fonts/truetype/ancient-scripts/Symbola_hint.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        r"C:\Windows\Fonts\seguisym.ttf",
    ];
    for p in local_and_system {
        out.push(PathBuf::from(p));
    }
    out
}

fn resolve_existing_font_path(custom: Option<&Path>) -> Option<PathBuf> {
    let env_font = std::env::var_os("FLUXUI_FONT_PATH").map(PathBuf::from);
    let pkg_dir = detect_pkg_dir().or_else(|| Some(PathBuf::from(".")));
    resolve_font_candidates_with_pkg(custom, env_font.as_deref(), pkg_dir.as_deref())
        .into_iter()
        .find(|p| p.is_file())
}

#[cfg(unix)]
fn load_font_mmap_unix(path: &Path) -> Option<FontArc> {
    use std::os::unix::io::AsRawFd;

    let file = fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let len = usize::try_from(meta.len()).ok()?;
    if len == 0 {
        return None;
    }

    let key = (canonical_or_owned(path), len, meta.modified().ok());
    static MMAP_FONT_CACHE: OnceLock<
        Mutex<HashMap<(PathBuf, usize, Option<SystemTime>), FontArc>>,
    > = OnceLock::new();
    let cache = MMAP_FONT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(existing) = guard.get(&key) {
            return Some(existing.clone());
        }
    }

    // Demand-paged read-only mapping so the kernel faults in only the glyph tables
    // actually touched at boot instead of eagerly reading ~18.8MB of CJK/emoji fonts
    // from the TF card into private heap memory.
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            file.as_raw_fd(),
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return None;
    }

    // Safety: `ptr` is a valid read-only `MAP_PRIVATE` mapping of `len` bytes.
    // On `Ok`, the mapping is kept alive for the process lifetime and deduplicated
    // in `MMAP_FONT_CACHE`; on `Err` or concurrent duplicate insert, `font` is dropped
    // before `munmap` so no dangling `'static` reference can outlive the mapping.
    let slice: &'static [u8] = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
    match FontArc::try_from_slice(slice) {
        Ok(font) => {
            if let Ok(mut guard) = cache.lock() {
                if let Some(existing) = guard.get(&key) {
                    drop(font);
                    unsafe {
                        libc::munmap(ptr, len);
                    }
                    return Some(existing.clone());
                }
                guard.insert(key, font.clone());
            }
            Some(font)
        }
        Err(_) => {
            unsafe {
                libc::munmap(ptr, len);
            }
            None
        }
    }
}

fn load_font_file(path: &Path) -> Option<FontArc> {
    #[cfg(unix)]
    {
        if let Some(font) = load_font_mmap_unix(path) {
            return Some(font);
        }
    }
    let bytes = fs::read(path).ok()?;
    FontArc::try_from_vec(bytes).ok()
}

fn load_system_font(custom: Option<&Path>) -> (Option<FontArc>, Option<PathBuf>) {
    let env_font = std::env::var_os("FLUXUI_FONT_PATH").map(PathBuf::from);
    let pkg_dir = detect_pkg_dir().or_else(|| Some(PathBuf::from(".")));
    for path in resolve_font_candidates_with_pkg(custom, env_font.as_deref(), pkg_dir.as_deref()) {
        if let Some(font) = load_font_file(&path) {
            return (Some(font), Some(path));
        }
    }
    (None, None)
}

fn load_symbol_fallback_fonts(primary_path: Option<&Path>) -> Vec<(PathBuf, FontArc)> {
    let pkg_dir = detect_pkg_dir();
    let mut seen = HashSet::new();
    if let Some(p) = primary_path {
        seen.insert(canonical_or_owned(p));
    }
    let mut out = Vec::new();
    for path in resolve_fallback_font_candidates(pkg_dir.as_deref()) {
        let canonical = canonical_or_owned(&path);
        if !seen.insert(canonical.clone()) {
            continue;
        }
        if let Some(font) = load_font_file(&path) {
            out.push((canonical, font));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_fallback_preserves_order_with_pocket_ais_first_system_candidate() {
        let custom = Path::new("themes/custom/font.ttf");
        let env_p = Path::new("/tmp/override.ttc");
        let list = resolve_font_candidates(Some(custom), Some(env_p));
        assert_eq!(list[0], custom);
        assert_eq!(list[1], env_p);
        assert_eq!(list[2], Path::new("/usr/share/fluxos/boot-cjk.ttc"));
        assert!(list.iter().any(|p| p == Path::new(r"C:\Windows\Fonts\msyh.ttc")));
    }

    #[test]
    fn bundled_noto_font_precedes_baseos_boot_font_when_pkg_dir_present() {
        let custom = Path::new("themes/custom/font.ttf");
        let env_p = Path::new("/tmp/override.ttc");
        let pkg = Path::new("/mnt/sdcard/.fluxos/frontends/fluxui");
        let list = resolve_font_candidates_with_pkg(Some(custom), Some(env_p), Some(pkg));
        assert_eq!(list[0], custom);
        assert_eq!(list[1], env_p);
        assert_eq!(
            list[2],
            pkg.join("assets/fonts/NotoSansCJKsc-Regular.otf")
        );
        let baseos_pos = list
            .iter()
            .position(|p| p == Path::new("/usr/share/fluxos/boot-cjk.ttc"))
            .expect("fluxos boot-cjk.ttc must stay in fallback chain");
        assert!(baseos_pos > 2);
    }

    #[test]
    fn fallback_font_candidates_include_bundled_symbols_and_emoji_first() {
        let pkg = Path::new("/mnt/sdcard/.fluxos/frontends/fluxui");
        let list = resolve_fallback_font_candidates(Some(pkg));
        assert_eq!(
            list[0],
            pkg.join("assets/fonts/NotoSansSymbols2-Regular.ttf")
        );
        assert_eq!(list[1], pkg.join("assets/fonts/NotoEmoji-Regular.ttf"));
    }

    #[test]
    fn custom_primary_font_retains_default_cjk_in_fallback_chain() {
        let mut canvas = Canvas::new();
        if canvas.default_cjk_font.is_some() {
            let base_fb_count = canvas.fallback_fonts.len();
            // Simulate switching to a different primary font path
            canvas.primary_font_path = Some(PathBuf::from("/tmp/simulated_latin_custom.ttf"));
            canvas.rebuild_fallback_fonts();
            assert_eq!(canvas.fallback_fonts.len(), base_fb_count + 1);

            // Switching back to the default CJK path removes duplicate from fallbacks
            canvas.primary_font_path = canvas.default_cjk_font.as_ref().map(|(p, _)| p.clone());
            canvas.rebuild_fallback_fonts();
            assert_eq!(canvas.fallback_fonts.len(), base_fb_count);
        }
    }

    #[test]
    fn encode_png_returns_valid_png_bytes() {
        let mut canvas = Canvas::new();
        canvas.fill_rect(0, 0, 32, 32, 0xFF22_C55E);
        let bytes = canvas.encode_png().expect("encode_png should succeed");
        assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));
        assert!(bytes.len() > 100);
    }

    #[test]
    fn save_png_writes_valid_1024x768_image() {
        let mut canvas = Canvas::new();
        canvas.fill_rect(10, 10, 100, 50, 0xFF38_BDF8);
        let dir = std::env::temp_dir().join("fluxui_canvas_test");
        let _ = fs::create_dir_all(&dir);
        let out = dir.join("test_frame.png");
        canvas.save_png(&out).expect("save_png should succeed");
        let decoded = load_png(&out).expect("load_png should decode written png");
        assert_eq!(decoded.width, SCREEN_W);
        assert_eq!(decoded.height, SCREEN_H);
        assert_eq!(decoded.pixels[10 * SCREEN_W + 10], 0xFF38_BDF8);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrap_text_lines_avoids_hanging_opening_bracket() {
        let mut canvas = Canvas::new();
        let lines = canvas.wrap_text_lines(22, 200, 2, "恶魔城：晓月圆舞曲 (中文典藏版)");
        assert_eq!(lines.len(), 2);
        assert!(!lines[0].ends_with('(') && !lines[0].ends_with('（'));
        let lines_cn = canvas.wrap_text_lines(22, 200, 2, "恶魔城：晓月圆舞曲（中文典藏版）");
        assert_eq!(lines_cn.len(), 2);
        assert!(!lines_cn[0].ends_with('(') && !lines_cn[0].ends_with('（'));
    }

    #[test]
    fn draw_text_marquee_clips_overflow_and_reports_active() {
        let mut canvas = Canvas::new();
        canvas.pixels.fill(0xFF00_0000);
        assert!(!canvas.draw_text_marquee(100, 100, 20, 0xFFFF_FFFF, 240, "GBA", 2.0));

        let long = "Castlevania - Aria of Sorrow (Ultimate Chinese Collector Edition 2026).gba";
        let active = canvas.draw_text_marquee(100, 140, 22, 0xFFFF_FFFF, 160, long, 2.5);
        assert!(active);
        // Verify strict horizontal clipping: pixels left of x=100 and right of x=260 stay untouched
        for y in 135..175 {
            for x in 80..100 {
                assert_eq!(canvas.pixels[y * SCREEN_W + x], 0xFF00_0000);
            }
            for x in 260..290 {
                assert_eq!(canvas.pixels[y * SCREEN_W + x], 0xFF00_0000);
            }
        }
    }

    #[test]
    fn draw_image_cover_fills_target_without_letterbox_for_wide_and_tall_images() {
        let mut canvas = Canvas::new();
        // 16:9 widescreen image
        let wide = DecodedImage {
            width: 320,
            height: 180,
            pixels: vec![0xFF22_C55E; 320 * 180],
            is_opaque: true,
        };
        canvas.pixels.fill(0xFF00_0000);
        canvas.draw_image_cover(&wide, 0, 0, SCREEN_W as i32, SCREEN_H as i32);
        assert!(canvas.pixels.iter().all(|&p| p == 0xFF22_C55E));

        // 9:16 portrait image + out-of-bounds rect safety
        let tall = DecodedImage {
            width: 180,
            height: 320,
            pixels: vec![0xFF38_BDF8; 180 * 320],
            is_opaque: true,
        };
        canvas.pixels.fill(0xFF00_0000);
        canvas.draw_image_cover(&tall, -10, -10, SCREEN_W as i32 + 20, SCREEN_H as i32 + 20);
        assert!(canvas.pixels.iter().all(|&p| p == 0xFF38_BDF8));
    }

    #[test]
    fn draw_image_round_cover_clips_corners_cleanly() {
        let mut canvas = Canvas::new();
        canvas.pixels.fill(0xFF00_0000);
        let img = DecodedImage {
            width: 64,
            height: 64,
            pixels: vec![0xFF38_BDF8; 64 * 64],
            is_opaque: true,
        };
        canvas.draw_image_round_cover(&img, 100, 100, 120, 120, 20);
        assert_eq!(canvas.pixels[100 * SCREEN_W + 100], 0xFF00_0000);
        assert_eq!(canvas.pixels[160 * SCREEN_W + 160], 0xFF38_BDF8);
    }

    #[test]
    fn draw_image_circle_rotated_skips_center_hole_and_outer_corners() {
        let mut canvas = Canvas::new();
        canvas.pixels.fill(0xFF00_0000);
        let img = DecodedImage {
            width: 64,
            height: 64,
            pixels: vec![0xFF22_C55E; 64 * 64],
            is_opaque: true,
        };
        canvas.draw_image_circle_rotated(&img, 300, 300, 100, 25, 0.75);
        // Center hub untouched
        assert_eq!(canvas.pixels[300 * SCREEN_W + 300], 0xFF00_0000);
        // Ring area filled
        assert_eq!(canvas.pixels[300 * SCREEN_W + 360], 0xFF22_C55E);
        // Outside circle untouched
        assert_eq!(canvas.pixels[200 * SCREEN_W + 200], 0xFF00_0000);
    }

    #[test]
    fn dim_pixels_into_darkens_uniformly() {
        let mut canvas = Canvas::new();
        let base = vec![0xFFFF_FFFF; SCREEN_W * SCREEN_H];
        canvas.dim_pixels_into(&base, 200);
        let px = canvas.pixels[0];
        let r = (px >> 16) & 0xFF;
        assert!(r < 70 && r > 40, "expected darkened pixel, got r={r}");
    }

    #[test]
    fn decoded_image_is_opaque_and_downscale_max_dim() {
        let opaque = DecodedImage::from_pixels(800, 600, vec![0xFF80_4020; 800 * 600]);
        assert!(opaque.is_opaque);
        let scaled = opaque.downscale_max_dim(400);
        assert_eq!((scaled.width, scaled.height), (400, 300));
        assert!(scaled.is_opaque);
        assert_eq!(scaled.pixels[0], 0xFF80_4020);

        let tall = DecodedImage::from_pixels(300, 600, vec![0x80FF_FFFF; 300 * 600]);
        assert!(!tall.is_opaque);
        let tall_scaled = tall.downscale_max_dim(400);
        assert_eq!((tall_scaled.width, tall_scaled.height), (200, 400));
        assert!(!tall_scaled.is_opaque);

        let small = DecodedImage::from_pixels(200, 150, vec![0xFF11_2233; 200 * 150]);
        let unchanged = small.downscale_max_dim(400);
        assert_eq!((unchanged.width, unchanged.height), (200, 150));
        assert!(unchanged.is_opaque);
    }

    #[test]
    fn draw_image_round_cover_dimmed_opaque_and_dimmed_paths() {
        let mut canvas = Canvas::new();
        canvas.pixels.fill(0xFF00_0000);
        let img = DecodedImage::from_pixels(64, 64, vec![0xFFFF_FFFF; 64 * 64]);
        canvas.draw_image_round_cover_dimmed(&img, 100, 100, 120, 120, 16, 128);
        // Rounded corner stays untouched
        assert_eq!(canvas.pixels[100 * SCREEN_W + 100], 0xFF00_0000);
        // Center pixel is dimmed to roughly half brightness
        let center = canvas.pixels[160 * SCREEN_W + 160];
        let r = (center >> 16) & 0xFF;
        let g = (center >> 8) & 0xFF;
        let b = center & 0xFF;
        assert!((120..=135).contains(&r), "expected dimmed r~127, got {r}");
        assert_eq!(r, g);
        assert_eq!(g, b);

        // Undimmed opaque copy matches source exactly
        canvas.pixels.fill(0xFF00_0000);
        canvas.draw_image_round_cover_dimmed(&img, 100, 100, 120, 120, 16, 0);
        assert_eq!(canvas.pixels[160 * SCREEN_W + 160], 0xFFFF_FFFF);
    }

    #[test]
    fn load_font_file_mmap_matches_vec_and_rejects_invalid_files() {
        let dir = std::env::temp_dir().join("fluxui_mmap_font_test");
        let _ = fs::create_dir_all(&dir);
        let empty = dir.join("empty.ttf");
        let garbage = dir.join("garbage.ttf");
        fs::write(&empty, b"").unwrap();
        fs::write(&garbage, b"not a valid font payload").unwrap();
        assert!(load_font_file(&empty).is_none());
        assert!(load_font_file(&garbage).is_none());
        let _ = fs::remove_dir_all(&dir);

        if let Some(path) = resolve_existing_font_path(None) {
            let f1 = load_font_file(&path).expect("mmap font load should succeed");
            let f2 = load_font_file(&path).expect("cached mmap font load should succeed");
            let raw = fs::read(&path).unwrap();
            let vec_font = FontArc::try_from_vec(raw).unwrap();
            assert_eq!(f1.units_per_em(), vec_font.units_per_em());
            assert_eq!(f1.glyph_id('A'), vec_font.glyph_id('A'));
            assert_eq!(f2.glyph_id('A'), vec_font.glyph_id('A'));
        }
    }

    #[test]
    fn draw_nine_slice_preserves_corners_stretches_edges_and_respects_fill_center() {
        // Build a 6x6 test texture with distinct corner (red), edge (green), and center (blue) colors.
        let red = 0xFFFF_0000;
        let green = 0xFF00_FF00;
        let blue = 0xFF00_00FF;
        let mut pixels = vec![blue; 36];
        for y in 0..6 {
            for x in 0..6 {
                let is_lr = x < 2 || x >= 4;
                let is_tb = y < 2 || y >= 4;
                pixels[y * 6 + x] = if is_lr && is_tb {
                    red
                } else if is_lr || is_tb {
                    green
                } else {
                    blue
                };
            }
        }
        let img = DecodedImage::from_pixels(6, 6, pixels);

        let mut canvas = Canvas::new();
        canvas.fill_rect(0, 0, SCREEN_W as i32, SCREEN_H as i32, 0xFF10_1010);
        canvas.draw_nine_slice(&img, 10, 20, 40, 30, [2, 2, 2, 2], 1.0, true);

        // Top-left and bottom-right corners remain red
        assert_eq!(canvas.pixels[20 * SCREEN_W + 10], red);
        assert_eq!(canvas.pixels[49 * SCREEN_W + 49], red);
        // Top stretched edge is green
        assert_eq!(canvas.pixels[20 * SCREEN_W + 25], green);
        // Center is blue
        assert_eq!(canvas.pixels[35 * SCREEN_W + 25], blue);

        // With fill_center = false, center pixel stays untouched background
        canvas.fill_rect(100, 20, 40, 30, 0xFF10_1010);
        canvas.draw_nine_slice(&img, 100, 20, 40, 30, [2, 2, 2, 2], 1.0, false);
        assert_eq!(canvas.pixels[20 * SCREEN_W + 100], red);
        assert_eq!(canvas.pixels[35 * SCREEN_W + 120], 0xFF10_1010);

        // Tiny target smaller than corner sum should clamp cleanly without panicking
        canvas.draw_nine_slice(&img, 200, 20, 3, 3, [2, 2, 2, 2], 0.5, true);
    }

    #[test]
    fn stroke_round_rect_and_circle_match_brute_force_reference() {
        let reference = |x: i32, y: i32, w: i32, h: i32, r: i32, color: u32| -> Vec<u32> {
            let mut pixels = vec![0xFF10_2030; SCREEN_W * SCREEN_H];
            if w <= 2 || h <= 2 || (color >> 24) == 0 {
                return pixels;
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
                        pixels[row + px as usize] = blend_pixel(pixels[row + px as usize], color);
                    }
                }
            }
            pixels
        };

        let cases = [
            (100, 100, 200, 120, 0, 0x80FF_FFFF),
            (100, 100, 200, 120, 1, 0xC038_BDF8),
            (100, 100, 201, 121, 16, 0xA022_C55E),
            (500 - 190, 380 - 190, 380, 380, 190, 0x88FF_FFFF),
            (-30, -20, 120, 120, 60, 0xFFFF_0088),
            (SCREEN_W as i32 - 50, SCREEN_H as i32 - 50, 140, 140, 70, 0x90FF_AA00),
        ];

        let mut canvas = Canvas::new();
        for (x, y, w, h, r, color) in cases {
            canvas.pixels.fill(0xFF10_2030);
            canvas.stroke_round_rect(x, y, w, h, r, color);
            let expected = reference(x, y, w, h, r, color);
            assert_eq!(
                canvas.pixels, expected,
                "mismatch for rect ({x}, {y}, {w}, {h}, r={r})"
            );
        }
    }

    #[test]
    fn draw_drop_shadow_cuts_out_circular_disc_interior_and_preserves_outer_halo() {
        let mut canvas = Canvas::new();
        let cx = 500;
        let cy = 360;
        let r = 180;

        // Opaque mode
        canvas.alpha_mode = false;
        canvas.pixels.fill(0xFF80_8080);
        canvas.draw_drop_shadow(cx - r, cy - r, r * 2, r * 2, r, 0.7);
        assert_eq!(
            canvas.pixels[cy as usize * SCREEN_W + cx as usize],
            0xFF80_8080,
            "disc center must be skipped by circular shadow cutout"
        );
        assert_ne!(
            canvas.pixels[(cy + r + 8) as usize * SCREEN_W + cx as usize],
            0xFF80_8080,
            "outer drop shadow below disc must still be darkened"
        );

        // Transparent dynamic-background alpha_mode
        canvas.clear_transparent();
        canvas.draw_drop_shadow(cx - r, cy - r, r * 2, r * 2, r, 0.7);
        assert_eq!(
            canvas.pixels[cy as usize * SCREEN_W + cx as usize],
            0,
            "disc center must stay transparent in alpha_mode"
        );
        assert_ne!(
            canvas.pixels[(cy + r + 8) as usize * SCREEN_W + cx as usize],
            0,
            "outer drop shadow below disc must produce non-zero shadow alpha in alpha_mode"
        );
    }
}
