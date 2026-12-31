//! Dynamic Mali-G52 / GLES2 fullscreen & native-texture GPU pipeline.
//! Uses `libloading` at runtime so cross-compilation requires zero target `-dev` headers,
//! and caches all GLES2 function pointers in `GlFns` to eliminate per-frame `dlsym`.
//!
//! Pipeline stages for a game frame:
//! 1. Upload native-resolution `ARGB8888` frame to `game_tex_id` (`[B, G, R, A]` in `GL_RGBA`).
//! 2. Optional `GhostPass` (ping-pong source-resolution FBO): 50/50 Mix or exponential LCD
//!    rise/fall Ghosting, outputting in the same `[B, G, R, A]` channel layout.
//! 3. Main game shader: either single-pass `GAME_FRAGMENT_SHADER_SRC` (`None`, `SharpBilinear`,
//!    `Scanline`, analytic-AA `LcdGrid`, `Lcd3x`, `Halftone`, `Simpletex`) or the fused
//!    RetroArch handheld LCD chain (`FourPass`: fused `gba-color` + `nds-color` offscreen ->
//!    onscreen `lcd1x`, skipping the 1x no-op `zfast_lcd` pass).
//! 4. Optional bezel artwork overlay (`bezel_tex_id`), skipping verified `alpha == 0` interior holes.
//! 5. Optional `GlowPass` (4-tap bilinear blur + margin-strip bezel-masked edge-spill glow, adapted
//!    from LUCKLUCK-SLOT MIT, drawn after bezel so glow illuminates transparent bezel holes or open margins).
//! 6. Optional HUD / live shader-panel overlay (`overlay_tex_id`).

use flux_libretro::{AspectMode, FrameBlend, LcdResponse, VideoFilter, compute_dest_rect};

/// Per-substage initialization timing breakdown for `Gles2Pipeline::new` (in milliseconds).
#[derive(Debug, Clone, Copy, Default)]
pub struct GlesInitTiming {
    pub dlopen_ms: u64,
    pub ui_shader_ms: u64,
    pub ui_shader_cached: bool,
    pub ui_tex_ms: u64,
}

/// Downsampled blur FBO dimensions for `GlowPass`: half source resolution clamped to
/// `[16..=120] x [16..=90]`. Cuts box-blur texel fetches 4x-16x on Mali-G52 while
/// producing a wider, smoother edge-spill glow.
pub(crate) fn glow_blur_dimensions(src_w: i32, src_h: i32) -> (i32, i32) {
    let w = (src_w.max(1) / 2).clamp(16, 120);
    let h = (src_h.max(1) / 2).clamp(16, 90);
    (w, h)
}

/// Downsampled offscreen FBO dimensions for procedural dynamic backgrounds:
/// `256x192` for soft gradient/ambient presets (`1=Aurora`, `3=Starfield`, `4=Waves`),
/// and `512x384` for sharp line/scanline presets (`2=Grid`, `5=Crt`).
pub(crate) fn dynamic_bg_fbo_dimensions(preset: i32) -> (i32, i32) {
    match preset {
        2 | 5 => (512, 384),
        _ => (256, 192),
    }
}

/// Single-pass dynamic-bg FBO upscale + UI ARGB8888 alpha-composite shader.
/// Replaces the 2-pass `blit_program` + `GL_BLEND overlay_program` sequence on FBO 0,
/// halving Mali-G52 full-screen memory bandwidth and skipping BCSH math on transparent pixels.
pub const DYNAMIC_BG_COMPOSITE_FRAGMENT_SHADER_SRC: &str = "\
precision mediump float;\n\
uniform sampler2D u_bg_tex;\n\
uniform sampler2D u_ui_tex;\n\
uniform vec4 u_bcsh;\n\
uniform vec4 u_color_tint;\n\
varying vec2 v_uv;\n\
vec3 apply_bcsh_tint(vec3 col) {\n\
  col = (col - 0.5) * u_bcsh.y + 0.5 + u_bcsh.x;\n\
  float luma = dot(col, vec3(0.299, 0.587, 0.114));\n\
  col = mix(vec3(luma), col, u_bcsh.z);\n\
  float angle = u_bcsh.w;\n\
  if (abs(angle) > 0.001) {\n\
    float ca = cos(angle);\n\
    float sa = sin(angle);\n\
    vec3 k = vec3(0.57735027);\n\
    col = col * ca + cross(k, col) * sa + k * dot(k, col) * (1.0 - ca);\n\
  }\n\
  col *= u_color_tint.rgb;\n\
  return clamp(col, 0.0, 1.0);\n\
}\n\
void main() {\n\
  vec3 bg = texture2D(u_bg_tex, vec2(v_uv.x, 1.0 - v_uv.y)).rgb;\n\
  vec4 c = texture2D(u_ui_tex, v_uv);\n\
  if (c.a <= 0.002) {\n\
    gl_FragColor = vec4(bg, 1.0);\n\
    return;\n\
  }\n\
  vec3 rgb = apply_bcsh_tint(vec3(c.b, c.g, c.r));\n\
  gl_FragColor = vec4(mix(bg, rgb, c.a), 1.0);\n\
}\n";

/// Split `outer \ inner` into up to 4 strictly non-overlapping pixel strips
/// (top, bottom, left, right). Used to skip shaded interior pixels for both
/// `GlowPass::draw_reflect` (outside game rect) and bezel overlays (around a
/// verified `alpha == 0` interior hole).
pub(crate) fn subtract_rect_strips(
    outer: (usize, usize, usize, usize),
    inner: (usize, usize, usize, usize),
) -> [Option<(usize, usize, usize, usize)>; 4] {
    let ox0 = outer.0;
    let oy0 = outer.1;
    let ox1 = outer.0.saturating_add(outer.2);
    let oy1 = outer.1.saturating_add(outer.3);
    if ox1 <= ox0 || oy1 <= oy0 {
        return [None; 4];
    }

    let ix0 = inner.0.clamp(ox0, ox1);
    let iy0 = inner.1.clamp(oy0, oy1);
    let ix1 = inner.0.saturating_add(inner.2).clamp(ix0, ox1);
    let iy1 = inner.1.saturating_add(inner.3).clamp(iy0, oy1);

    let top = (iy0 > oy0).then_some((ox0, oy0, ox1 - ox0, iy0 - oy0));
    let bottom = (oy1 > iy1).then_some((ox0, iy1, ox1 - ox0, oy1 - iy1));
    let mid_h = iy1.saturating_sub(iy0);
    let left = (ix0 > ox0 && mid_h > 0).then_some((ox0, iy0, ix0 - ox0, mid_h));
    let right = (ox1 > ix1 && mid_h > 0).then_some((ix1, iy0, ox1 - ix1, mid_h));
    [top, bottom, left, right]
}

/// Compute up to 4 non-overlapping margin strips around `rect` within `margin_px`,
/// clamped to `[0..win_w, 0..win_h]`. Every pixel outside these strips has either
/// `outside == 0` (inside `rect`) or `fade == 0` (beyond `margin_px`).
pub(crate) fn glow_margin_rects(
    rect: (usize, usize, usize, usize),
    win_w: usize,
    win_h: usize,
    margin_px: f32,
) -> [Option<(usize, usize, usize, usize)>; 4] {
    if win_w == 0 || win_h == 0 {
        return [None; 4];
    }
    let m = margin_px.ceil().max(0.0) as usize;
    let ox0 = rect.0.saturating_sub(m).min(win_w);
    let oy0 = rect.1.saturating_sub(m).min(win_h);
    let ox1 = rect.0.saturating_add(rect.2).saturating_add(m).min(win_w);
    let oy1 = rect.1.saturating_add(rect.3).saturating_add(m).min(win_h);
    subtract_rect_strips(
        (ox0, oy0, ox1.saturating_sub(ox0), oy1.saturating_sub(oy0)),
        rect,
    )
}

/// Convert a pixel sub-rectangle `(x, y, w, h)` inside `win_w x win_h` into a
/// GLES2 triangle-strip quad whose UVs match `FULLSCREEN_VERTS` (`u = x/win_w`,
/// `v = y/win_h`).
pub(crate) fn subrect_fullscreen_quad(
    strip: (usize, usize, usize, usize),
    win_w: usize,
    win_h: usize,
) -> [f32; 16] {
    let fw = win_w.max(1) as f32;
    let fh = win_h.max(1) as f32;
    let u0 = strip.0 as f32 / fw;
    let u1 = (strip.0 + strip.2) as f32 / fw;
    let v0 = strip.1 as f32 / fh;
    let v1 = (strip.1 + strip.3) as f32 / fh;
    let left = u0 * 2.0 - 1.0;
    let right = u1 * 2.0 - 1.0;
    let top = 1.0 - v0 * 2.0;
    let bottom = 1.0 - v1 * 2.0;
    [
        left, top, u0, v0,
        left, bottom, u0, v1,
        right, top, u1, v0,
        right, bottom, u1, v1,
    ]
}

/// Compute a verified `alpha == 0` interior rectangle (inset by 1 px so `GL_LINEAR`
/// never samples across opaque bezel pixels) for skipping transparent bezel overdraw.
pub(crate) fn compute_bezel_transparent_interior(
    pixels: &[u32],
    w: usize,
    h: usize,
) -> Option<(usize, usize, usize, usize)> {
    let hole = flux_libretro::detect_bezel_transparent_hole(pixels, w, h)?;
    let ix = hole.x.saturating_add(1);
    let iy = hole.y.saturating_add(1);
    let iw = hole.w.saturating_sub(2);
    let ih = hole.h.saturating_sub(2);
    if iw < 32 || ih < 32 || ix + iw > w || iy + ih > h {
        return None;
    }
    for y in iy..(iy + ih) {
        let row = &pixels[y * w + ix..y * w + ix + iw];
        if row.iter().any(|&px| (px >> 24) != 0) {
            return None;
        }
    }
    Some((ix, iy, iw, ih))
}

/// Map a verified `alpha == 0` bezel interior from `(src_w, src_h)` into `(dst_w, dst_h)`
/// using inward-safe rounding so skipped pixels stay strictly inside the transparent hole.
pub(crate) fn scale_clear_rect_inward(
    clear: (usize, usize, usize, usize),
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
) -> Option<(usize, usize, usize, usize)> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return None;
    }
    if src_w == dst_w && src_h == dst_h {
        return Some(clear);
    }
    let sx = dst_w as f32 / src_w as f32;
    let sy = dst_h as f32 / src_h as f32;
    let x0 = ((clear.0 as f32 * sx).ceil() as usize).saturating_add(1);
    let y0 = ((clear.1 as f32 * sy).ceil() as usize).saturating_add(1);
    let x1 = (((clear.0 + clear.2) as f32 * sx).floor() as usize)
        .min(dst_w)
        .saturating_sub(1);
    let y1 = (((clear.1 + clear.3) as f32 * sy).floor() as usize)
        .min(dst_h)
        .saturating_sub(1);
    if x1 <= x0 + 16 || y1 <= y0 + 16 {
        return None;
    }
    Some((x0, y0, x1 - x0, y1 - y0))
}

const SHADER_CACHE_MAGIC: &[u8; 8] = b"FXSB0001";
const MAX_SHADER_BINARY_BYTES: usize = 4 * 1024 * 1024;

pub(crate) fn shader_cache_key_hash(
    vendor: &str,
    renderer: &str,
    version: &str,
    vert_src: &str,
    frag_src: &str,
) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;
    let mut h = FNV_OFFSET;
    for part in [vendor, renderer, version, vert_src, frag_src] {
        for &b in part.as_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(FNV_PRIME);
        }
        h ^= 0xFF;
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

pub(crate) fn encode_program_binary_cache(key_hash: u64, format: u32, binary: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(24 + binary.len());
    out.extend_from_slice(SHADER_CACHE_MAGIC);
    out.extend_from_slice(&key_hash.to_le_bytes());
    out.extend_from_slice(&format.to_le_bytes());
    out.extend_from_slice(&(binary.len() as u32).to_le_bytes());
    out.extend_from_slice(binary);
    out
}

pub(crate) fn decode_program_binary_cache(
    bytes: &[u8],
    expected_key_hash: u64,
) -> Option<(u32, Vec<u8>)> {
    if bytes.len() < 24 || &bytes[0..8] != SHADER_CACHE_MAGIC {
        return None;
    }
    let key_hash = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
    if key_hash != expected_key_hash {
        return None;
    }
    let format = u32::from_le_bytes(bytes[16..20].try_into().ok()?);
    let len = u32::from_le_bytes(bytes[20..24].try_into().ok()?) as usize;
    if len == 0 || len > MAX_SHADER_BINARY_BYTES || bytes.len() != 24 + len {
        return None;
    }
    Some((format, bytes[24..24 + len].to_vec()))
}

pub(crate) fn shader_cache_named_file_path_from(
    env_override: Option<&str>,
    sdcard_exists: bool,
    filename: &str,
) -> Option<std::path::PathBuf> {
    if let Some(raw) = env_override {
        let trimmed = raw.trim();
        if trimmed == "0" || trimmed.eq_ignore_ascii_case("off") {
            return None;
        }
        if !trimmed.is_empty() {
            return Some(std::path::PathBuf::from(trimmed).join(filename));
        }
    }
    let dir = if sdcard_exists {
        std::path::PathBuf::from("/mnt/sdcard/.fluxui/shader-cache")
    } else {
        std::env::temp_dir().join("fluxui-shader-cache")
    };
    Some(dir.join(filename))
}

#[cfg(test)]
pub(crate) fn shader_cache_file_path_from(
    env_override: Option<&str>,
    sdcard_exists: bool,
) -> Option<std::path::PathBuf> {
    shader_cache_named_file_path_from(env_override, sdcard_exists, "ui_shader_v1.bin")
}

#[cfg(unix)]
fn shader_cache_named_file_path(filename: &str) -> Option<std::path::PathBuf> {
    let env_val = std::env::var("FLUXUI_SHADER_CACHE_DIR").ok();
    let sdcard_exists = std::path::Path::new("/mnt/sdcard").is_dir();
    shader_cache_named_file_path_from(env_val.as_deref(), sdcard_exists, filename)
}

#[cfg(test)]
mod shader_cache_tests {
    use super::*;

    #[test]
    fn program_binary_cache_roundtrips_and_validates_key_and_corruption() {
        let key = shader_cache_key_hash("ARM", "Mali-G52", "OpenGL ES 3.2", "v", "f");
        let other = shader_cache_key_hash("ARM", "Mali-G52", "OpenGL ES 3.2 v2", "v", "f");
        assert_ne!(key, other);

        let payload = vec![0xDE, 0xAD, 0xBE, 0xEF, 0x42];
        let encoded = encode_program_binary_cache(key, 0x9250, &payload);
        assert_eq!(
            decode_program_binary_cache(&encoded, key),
            Some((0x9250, payload.clone()))
        );
        // Key mismatch rejected
        assert_eq!(decode_program_binary_cache(&encoded, other), None);
        // Bad magic rejected
        let mut bad_magic = encoded.clone();
        bad_magic[0] = b'X';
        assert_eq!(decode_program_binary_cache(&bad_magic, key), None);
        // Truncated rejected
        assert_eq!(decode_program_binary_cache(&encoded[..encoded.len() - 1], key), None);
        // Empty payload rejected
        let empty = encode_program_binary_cache(key, 0x9250, &[]);
        assert_eq!(decode_program_binary_cache(&empty, key), None);
    }

    #[test]
    fn shader_cache_path_respects_env_disable_and_override() {
        assert_eq!(shader_cache_file_path_from(Some("0"), true), None);
        assert_eq!(shader_cache_file_path_from(Some("OFF"), true), None);
        assert_eq!(
            shader_cache_file_path_from(Some("/tmp/custom-cache"), false),
            Some(std::path::PathBuf::from("/tmp/custom-cache/ui_shader_v1.bin"))
        );
        assert_eq!(
            shader_cache_file_path_from(None, true),
            Some(std::path::PathBuf::from("/mnt/sdcard/.fluxui/shader-cache/ui_shader_v1.bin"))
        );
        assert_eq!(
            shader_cache_named_file_path_from(None, true, "game_shader_v1.bin"),
            Some(std::path::PathBuf::from(
                "/mnt/sdcard/.fluxui/shader-cache/game_shader_v1.bin"
            ))
        );
        assert_eq!(
            shader_cache_named_file_path_from(None, true, "glow_blur_v1.bin"),
            Some(std::path::PathBuf::from(
                "/mnt/sdcard/.fluxui/shader-cache/glow_blur_v1.bin"
            ))
        );
        assert_eq!(
            shader_cache_named_file_path_from(None, true, "glow_reflect_v1.bin"),
            Some(std::path::PathBuf::from(
                "/mnt/sdcard/.fluxui/shader-cache/glow_reflect_v1.bin"
            ))
        );
    }
}

/// GPU uniform parameters for display panel BCSH, color temperature, eye-care blue-light filter,
/// handheld LCD color correction, and monochrome GB 4-shade palette.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayColorUniforms {
    /// `(brightness_offset, contrast_scale, saturation_scale, hue_rad)`
    pub bcsh: [f32; 4],
    /// `(r_gain, g_gain, b_gain, 1.0)` combining color temperature and blue-light filter
    pub tint: [f32; 4],
    /// `0=Off, 1=GBA, 2=GBC, 3=GB`
    pub handheld_mode: i32,
    /// `0=Off, 1=DMG Green, 2=Pocket Grey, 3=GB Light, 4=Amber, 5=SGB Warm`
    pub gb_palette: i32,
}

impl Default for DisplayColorUniforms {
    fn default() -> Self {
        Self {
            bcsh: [0.0, 1.0, 1.0, 0.0],
            tint: [1.0, 1.0, 1.0, 1.0],
            handheld_mode: 0,
            gb_palette: 0,
        }
    }
}

impl DisplayColorUniforms {
    pub fn from_prefs(prefs: &flux_mod::DisplayColorPrefs, platform_id: Option<&str>) -> Self {
        let pid = platform_id.unwrap_or("");
        Self {
            bcsh: prefs.bcsh_uniform(),
            tint: prefs.tint_uniform(),
            handheld_mode: prefs.effective_handheld_mode(pid),
            gb_palette: prefs.effective_gb_palette(pid),
        }
    }
}

/// Apply the same BCSH + color-temperature tint transform as `GAME_FRAGMENT_SHADER_SRC`
/// to a single `0xFFRRGGBB` background fill color so letterbox/pillarbox margins match
/// the rendered frame seamlessly even when eye-care or color calibration is active.
pub(crate) fn apply_bcsh_tint_argb(argb: u32, color: DisplayColorUniforms) -> [f32; 3] {
    let mut r = ((argb >> 16) & 0xFF) as f32 / 255.0;
    let mut g = ((argb >> 8) & 0xFF) as f32 / 255.0;
    let mut b = (argb & 0xFF) as f32 / 255.0;
    r = (r - 0.5) * color.bcsh[1] + 0.5 + color.bcsh[0];
    g = (g - 0.5) * color.bcsh[1] + 0.5 + color.bcsh[0];
    b = (b - 0.5) * color.bcsh[1] + 0.5 + color.bcsh[0];
    let luma = r * 0.299 + g * 0.587 + b * 0.114;
    let sat = color.bcsh[2];
    r = luma + (r - luma) * sat;
    g = luma + (g - luma) * sat;
    b = luma + (b - luma) * sat;
    let angle = color.bcsh[3];
    if angle.abs() > 0.001 {
        let ca = angle.cos();
        let sa = angle.sin();
        let k = 0.577_350_27f32;
        let dot = k * (r + g + b);
        let nr = r * ca + (k * b - k * g) * sa + k * dot * (1.0 - ca);
        let ng = g * ca + (k * r - k * b) * sa + k * dot * (1.0 - ca);
        let nb = b * ca + (k * g - k * r) * sa + k * dot * (1.0 - ca);
        r = nr;
        g = ng;
        b = nb;
    }
    [
        (r * color.tint[0]).clamp(0.0, 1.0),
        (g * color.tint[1]).clamp(0.0, 1.0),
        (b * color.tint[2]).clamp(0.0, 1.0),
    ]
}

pub const VERTEX_SHADER_SRC: &str = "\
attribute vec2 a_pos;\n\
attribute vec2 a_uv;\n\
varying vec2 v_uv;\n\
void main() {\n\
  gl_Position = vec4(a_pos, 0.0, 1.0);\n\
  v_uv = a_uv;\n\
}\n";

pub const UI_FRAGMENT_SHADER_SRC: &str = "\
precision mediump float;\n\
uniform sampler2D u_tex;\n\
uniform vec4 u_bcsh;\n\
uniform vec4 u_color_tint;\n\
varying vec2 v_uv;\n\
vec3 apply_bcsh_tint(vec3 col) {\n\
  col = (col - 0.5) * u_bcsh.y + 0.5 + u_bcsh.x;\n\
  float luma = dot(col, vec3(0.299, 0.587, 0.114));\n\
  col = mix(vec3(luma), col, u_bcsh.z);\n\
  float angle = u_bcsh.w;\n\
  if (abs(angle) > 0.001) {\n\
    float ca = cos(angle);\n\
    float sa = sin(angle);\n\
    vec3 k = vec3(0.57735027);\n\
    col = col * ca + cross(k, col) * sa + k * dot(k, col) * (1.0 - ca);\n\
  }\n\
  col *= u_color_tint.rgb;\n\
  return clamp(col, 0.0, 1.0);\n\
}\n\
void main() {\n\
  vec4 c = texture2D(u_tex, v_uv);\n\
  vec3 rgb = apply_bcsh_tint(vec3(c.b, c.g, c.r));\n\
  gl_FragColor = vec4(rgb, 1.0);\n\
}\n";

pub const OVERLAY_FRAGMENT_SHADER_SRC: &str = "\
precision mediump float;\n\
uniform sampler2D u_tex;\n\
uniform vec4 u_bcsh;\n\
uniform vec4 u_color_tint;\n\
varying vec2 v_uv;\n\
vec3 apply_bcsh_tint(vec3 col) {\n\
  col = (col - 0.5) * u_bcsh.y + 0.5 + u_bcsh.x;\n\
  float luma = dot(col, vec3(0.299, 0.587, 0.114));\n\
  col = mix(vec3(luma), col, u_bcsh.z);\n\
  float angle = u_bcsh.w;\n\
  if (abs(angle) > 0.001) {\n\
    float ca = cos(angle);\n\
    float sa = sin(angle);\n\
    vec3 k = vec3(0.57735027);\n\
    col = col * ca + cross(k, col) * sa + k * dot(k, col) * (1.0 - ca);\n\
  }\n\
  col *= u_color_tint.rgb;\n\
  return clamp(col, 0.0, 1.0);\n\
}\n\
void main() {\n\
  vec4 c = texture2D(u_tex, v_uv);\n\
  vec3 rgb = apply_bcsh_tint(vec3(c.b, c.g, c.r));\n\
  gl_FragColor = vec4(rgb, c.a);\n\
}\n";

/// Source-resolution ping-pong frame blending pass (`FrameBlend::Mix` / `FrameBlend::Ghosting`).
/// Operates directly in raw `[B, G, R, A]` channel order so output matches `game_tex_id`.
pub const GHOST_FRAGMENT_SHADER_SRC: &str = "\
precision mediump float;\n\
uniform sampler2D u_tex;\n\
uniform sampler2D u_prev;\n\
uniform vec2 u_keep;\n\
varying vec2 v_uv;\n\
void main() {\n\
  vec3 now = texture2D(u_tex, v_uv).rgb;\n\
  vec3 was = texture2D(u_prev, v_uv).rgb;\n\
  vec3 keep = mix(vec3(u_keep.y), vec3(u_keep.x), step(was, now));\n\
  vec3 c = mix(now, was, keep);\n\
  c = mix(c, now, step(abs(now - was), vec3(1.5 / 255.0)));\n\
  gl_FragColor = vec4(c, 1.0);\n\
}\n";

/// GlowPass stage 1: 4-tap bilinear box blur of the active game texture into the
/// downsampled glow FBO. With `GL_LINEAR` filtering each diagonal tap averages a 2x2
/// source neighborhood in hardware, cutting texture fetches from 9 to 4 per pixel.
pub const GLOW_BLUR_FRAGMENT_SHADER_SRC: &str = "\
precision mediump float;\n\
uniform sampler2D u_tex;\n\
uniform vec2 u_texel;\n\
varying vec2 v_uv;\n\
void main() {\n\
  vec2 d = u_texel * 0.5;\n\
  vec3 s = texture2D(u_tex, v_uv + vec2(-d.x, -d.y)).rgb\n\
         + texture2D(u_tex, v_uv + vec2( d.x, -d.y)).rgb\n\
         + texture2D(u_tex, v_uv + vec2(-d.x,  d.y)).rgb\n\
         + texture2D(u_tex, v_uv + vec2( d.x,  d.y)).rgb;\n\
  gl_FragColor = vec4(s * 0.25, 1.0);\n\
}\n";

/// GlowPass stage 2 (adapted from LUCKLUCK-SLOT, MIT):
/// Draws edge-color spill with squared falloff outside `u_win` (`x, y, w, h` in pixels),
/// masked by `u_mask` (`alpha < 0.5` transparent holes in bezel art, or 1x1 transparent open mask).
pub const GLOW_REFLECT_FRAGMENT_SHADER_SRC: &str = "\
#ifdef GL_FRAGMENT_PRECISION_HIGH\n\
precision highp float;\n\
#else\n\
precision mediump float;\n\
#endif\n\
uniform sampler2D u_tex;\n\
uniform sampler2D u_mask;\n\
uniform vec4 u_win;\n\
uniform vec2 u_canvas;\n\
uniform float u_margin;\n\
uniform float u_gain;\n\
uniform vec4 u_bcsh;\n\
uniform vec4 u_color_tint;\n\
varying vec2 v_uv;\n\
vec3 apply_bcsh_tint(vec3 col) {\n\
  col = (col - 0.5) * u_bcsh.y + 0.5 + u_bcsh.x;\n\
  float luma = dot(col, vec3(0.299, 0.587, 0.114));\n\
  col = mix(vec3(luma), col, u_bcsh.z);\n\
  float angle = u_bcsh.w;\n\
  if (abs(angle) > 0.001) {\n\
    float ca = cos(angle);\n\
    float sa = sin(angle);\n\
    vec3 k = vec3(0.57735027);\n\
    col = col * ca + cross(k, col) * sa + k * dot(k, col) * (1.0 - ca);\n\
  }\n\
  col *= u_color_tint.rgb;\n\
  return clamp(col, 0.0, 1.0);\n\
}\n\
void main() {\n\
  vec2 panel = v_uv * u_canvas;\n\
  vec2 t = (panel - u_win.xy) / max(u_win.zw, vec2(1.0));\n\
  vec2 m = clamp(t, 0.0, 1.0);\n\
  vec2 d = max(vec2(0.0), max(-t, t - 1.0)) * u_win.zw;\n\
  float fade = clamp(1.0 - max(d.x, d.y) / max(u_margin, 1.0), 0.0, 1.0);\n\
  fade *= fade;\n\
  float outside = step(0.0, max(max(-t.x, t.x - 1.0), max(-t.y, t.y - 1.0)));\n\
  float hole = step(texture2D(u_mask, v_uv).a, 0.5);\n\
  vec4 raw = texture2D(u_tex, m);\n\
  vec3 c = apply_bcsh_tint(vec3(raw.b, raw.g, raw.r));\n\
  gl_FragColor = vec4(c, fade * outside * hole * u_gain);\n\
}\n";

/// Fused single-pass offscreen color grade for `FourPass`, combining `gba-color`
/// (`darken_screen=1.0`, `lum=0.94`) and `nds-color` (`lum=0.89`) in one `mediump`
/// pass (collapsing intermediate `pow(pow(x, 1/2.2), 1.91)` into `pow(x, 1.91/2.2)`
/// and omitting the 1x source-resolution `zfast_lcd` pass which is an identity no-op).
/// Reads raw FluxUI `[B, G, R, A]` input and outputs linear-order `[R, G, B, 1]` for `lcd1x`.
pub const FOUR_PASS_COLOR_FRAGMENT_SHADER_SRC: &str = "\
precision mediump float;\n\
uniform sampler2D u_tex;\n\
varying vec2 v_uv;\n\
void main() {\n\
  vec3 c = texture2D(u_tex, v_uv).bgr;\n\
  vec3 s0 = clamp(pow(c, vec3(3.2)) * 0.94, 0.0, 1.0);\n\
  vec3 gba = clamp(vec3(\n\
    dot(s0, vec3(0.82, 0.24, -0.06)),\n\
    dot(s0, vec3(0.125, 0.665, 0.21)),\n\
    dot(s0, vec3(0.195, 0.075, 0.73))\n\
  ), 0.0, 1.0);\n\
  vec3 s1 = clamp(pow(gba, vec3(1.91 / 2.2)) * 0.89, 0.0, 1.0);\n\
  vec3 nds = clamp(vec3(\n\
    dot(s1, vec3(0.87, 0.255, -0.125)),\n\
    dot(s1, vec3(0.10, 0.645, 0.255)),\n\
    dot(s1, vec3(0.10, 0.17, 0.73))\n\
  ), 0.0, 1.0);\n\
  gl_FragColor = vec4(pow(nds, vec3(1.0 / 1.91)), 1.0);\n\
}\n";

pub const GAME_FRAGMENT_SHADER_SRC: &str = "\
#ifdef GL_FRAGMENT_PRECISION_HIGH\n\
precision highp float;\n\
#else\n\
precision mediump float;\n\
#endif\n\
uniform sampler2D u_tex;\n\
uniform sampler2D u_paper;\n\
uniform int u_filter;\n\
uniform vec2 u_src_size;\n\
uniform vec2 u_dst_size;\n\
uniform vec4 u_bcsh;\n\
uniform vec4 u_color_tint;\n\
uniform int u_handheld_mode;\n\
uniform int u_gb_palette;\n\
uniform int u_is_rgba;\n\
uniform vec2 u_uv_max;\n\
varying vec2 v_uv;\n\
const float PI = 3.141592654;\n\
vec3 sample_rgb(vec2 uv) {\n\
  vec4 raw = texture2D(u_tex, clamp(uv, vec2(0.0), u_uv_max));\n\
  return (u_is_rgba != 0) ? raw.rgb : vec3(raw.b, raw.g, raw.r);\n\
}\n\
vec2 grid_band(vec2 x) {\n\
  return floor(x) / 3.0 + min(fract(x), vec2(1.0 / 3.0));\n\
}\n\
vec3 sample_gb_palette(float g, int pal) {\n\
  vec3 c0 = vec3(0.059, 0.220, 0.059);\n\
  vec3 c1 = vec3(0.188, 0.384, 0.188);\n\
  vec3 c2 = vec3(0.545, 0.675, 0.059);\n\
  vec3 c3 = vec3(0.608, 0.737, 0.059);\n\
  if (pal == 2) {\n\
    c0 = vec3(0.106, 0.118, 0.106);\n\
    c1 = vec3(0.337, 0.369, 0.337);\n\
    c2 = vec3(0.604, 0.651, 0.588);\n\
    c3 = vec3(0.863, 0.894, 0.839);\n\
  } else if (pal == 3) {\n\
    c0 = vec3(0.024, 0.196, 0.251);\n\
    c1 = vec3(0.059, 0.388, 0.443);\n\
    c2 = vec3(0.165, 0.675, 0.690);\n\
    c3 = vec3(0.420, 0.878, 0.871);\n\
  } else if (pal == 4) {\n\
    c0 = vec3(0.165, 0.086, 0.016);\n\
    c1 = vec3(0.459, 0.251, 0.039);\n\
    c2 = vec3(0.784, 0.510, 0.098);\n\
    c3 = vec3(0.980, 0.816, 0.420);\n\
  } else if (pal == 5) {\n\
    c0 = vec3(0.196, 0.129, 0.086);\n\
    c1 = vec3(0.478, 0.314, 0.204);\n\
    c2 = vec3(0.769, 0.592, 0.412);\n\
    c3 = vec3(0.961, 0.902, 0.784);\n\
  }\n\
  float t = clamp(g * 3.0, 0.0, 3.0);\n\
  if (t < 1.0) return mix(c0, c1, t);\n\
  if (t < 2.0) return mix(c1, c2, t - 1.0);\n\
  return mix(c2, c3, t - 2.0);\n\
}\n\
vec3 apply_handheld_color(vec3 col, int mode) {\n\
  if (mode == 1) {\n\
    vec3 lin = pow(clamp(col, 0.0, 1.0), vec3(2.8));\n\
    vec3 cor = vec3(\n\
      dot(lin, vec3(0.84, 0.12, 0.04)),\n\
      dot(lin, vec3(0.07, 0.76, 0.17)),\n\
      dot(lin, vec3(0.04, 0.18, 0.78))\n\
    );\n\
    return pow(clamp(cor, 0.0, 1.0), vec3(1.0 / 2.2));\n\
  } else if (mode == 2) {\n\
    vec3 lin = pow(clamp(col, 0.0, 1.0), vec3(2.4));\n\
    vec3 cor = vec3(\n\
      dot(lin, vec3(0.82, 0.14, 0.04)),\n\
      dot(lin, vec3(0.06, 0.78, 0.16)),\n\
      dot(lin, vec3(0.03, 0.14, 0.83))\n\
    );\n\
    return pow(clamp(cor, 0.0, 1.0), vec3(1.0 / 2.2));\n\
  } else if (mode == 3) {\n\
    float g = dot(col, vec3(0.299, 0.587, 0.114));\n\
    return mix(vec3(0.09, 0.21, 0.07), vec3(0.62, 0.74, 0.24), g);\n\
  }\n\
  return col;\n\
}\n\
vec3 apply_bcsh_tint(vec3 col) {\n\
  col = (col - 0.5) * u_bcsh.y + 0.5 + u_bcsh.x;\n\
  float luma = dot(col, vec3(0.299, 0.587, 0.114));\n\
  col = mix(vec3(luma), col, u_bcsh.z);\n\
  float angle = u_bcsh.w;\n\
  if (abs(angle) > 0.001) {\n\
    float ca = cos(angle);\n\
    float sa = sin(angle);\n\
    vec3 k = vec3(0.57735027);\n\
    col = col * ca + cross(k, col) * sa + k * dot(k, col) * (1.0 - ca);\n\
  }\n\
  col *= u_color_tint.rgb;\n\
  return clamp(col, 0.0, 1.0);\n\
}\n\
void main() {\n\
  vec2 uv = v_uv;\n\
  if (u_filter == 3) {\n\
    vec2 texel = uv * u_src_size;\n\
    vec2 f = fract(texel - 0.5);\n\
    vec2 scale = max(floor(u_dst_size / max(u_src_size, vec2(1.0))), vec2(1.0));\n\
    vec2 region = 0.5 / scale;\n\
    vec2 w = smoothstep(vec2(0.5) - region, vec2(0.5) + region, f);\n\
    uv = (floor(texel - 0.5) + 0.5 + w) / max(u_src_size, vec2(1.0));\n\
  }\n\
  vec3 rgb = sample_rgb(uv);\n\
  if (u_filter == 1) {\n\
    float phase = fract(v_uv.y * u_src_size.y);\n\
    float wave = 0.5 - 0.5 * cos(phase * 6.2831853);\n\
    float mask = mix(0.70, 1.04, wave);\n\
    rgb = clamp(rgb * mask, 0.0, 1.0);\n\
  } else if (u_filter == 2) {\n\
    vec2 f = v_uv * u_src_size;\n\
    vec2 hp = 0.5 * u_src_size / max(u_dst_size, vec2(1.0));\n\
    vec2 edge = (grid_band(f + hp) - grid_band(f - hp)) / max(2.0 * hp, vec2(1e-5));\n\
    rgb *= 1.0 - 0.75 * max(edge.x, edge.y);\n\
  } else if (u_filter == 4) {\n\
    vec2 angle = 2.0 * PI * (v_uv * u_src_size - 0.25);\n\
    vec3 offsets = PI * vec3(0.5, 0.5 - 2.0 / 3.0, 0.5 - 4.0 / 3.0);\n\
    float yfactor = (16.0 + sin(angle.y)) / 17.0;\n\
    vec3 xfactors = (4.0 + sin(angle.x + offsets)) / 5.0;\n\
    rgb *= yfactor * xfactors;\n\
  } else if (u_filter == 5) {\n\
    vec2 inv_src = 1.0 / max(u_src_size, vec2(1.0));\n\
    vec2 f = fract(v_uv * u_src_size);\n\
    vec2 base = (floor(v_uv * u_src_size) + 0.5) * inv_src;\n\
    vec3 mid = pow(sample_rgb(base), vec3(2.4));\n\
    vec3 sum = vec3(0.0);\n\
    for (int dy = -1; dy <= 1; dy++) {\n\
      for (int dx = -1; dx <= 1; dx++) {\n\
        vec2 off = vec2(float(dx), float(dy));\n\
        vec3 sc = pow(sample_rgb(base + off * inv_src), vec3(2.4));\n\
        float lum = dot(sc, vec3(0.30, 0.59, 0.11));\n\
        float bloom = mix(1.05, 0.95, lum);\n\
        float dist = length(f - (off + 0.5));\n\
        float w = exp(-2.4 * dist * bloom);\n\
        sum += sc * w;\n\
      }\n\
    }\n\
    vec3 blended = mix(1.2 * mid, sum, 0.65) + vec3(0.05 * 0.15);\n\
    rgb = pow(clamp(blended, 0.0, 1.0), vec3(1.0 / 2.4));\n\
  } else if (u_filter == 6) {\n\
    vec3 c = pow(clamp(rgb, 0.0, 1.0), vec3(1.05));\n\
    vec2 cell = fract(v_uv * u_src_size) - 0.5;\n\
    vec2 x2 = cell * cell;\n\
    vec2 x4 = x2 * x2;\n\
    vec2 w = max(vec2(0.0), 48.0 * (x4 - (8.0 / 3.0) * x4 * x2));\n\
    float lum = dot(c, vec3(0.299, 0.587, 0.114));\n\
    float hi = clamp(0.65 * max(w.x, w.y) * (0.35 + 0.65 * lum), 0.0, 0.45);\n\
    c = mix(c, vec3(1.0), hi);\n\
    float grain = texture2D(u_paper, v_uv * (u_dst_size / 64.0)).r;\n\
    rgb = clamp(c * grain, 0.0, 1.0);\n\
  }\n\
  if (u_gb_palette > 0) {\n\
    float g = dot(rgb, vec3(0.299, 0.587, 0.114));\n\
    rgb = sample_gb_palette(g, u_gb_palette);\n\
  } else if (u_handheld_mode > 0) {\n\
    rgb = apply_handheld_color(rgb, u_handheld_mode);\n\
  }\n\
  rgb = apply_bcsh_tint(rgb);\n\
  gl_FragColor = vec4(rgb, 1.0);\n\
}\n";

/// Kept for shader compatibility checks alongside the upgraded 2-pass `GlowPass`.
#[cfg(test)]
pub const BEZEL_REFLECT_FRAGMENT_SHADER_SRC: &str = "\
#ifdef GL_FRAGMENT_PRECISION_HIGH\n\
precision highp float;\n\
#else\n\
precision mediump float;\n\
#endif\n\
uniform sampler2D u_tex;\n\
uniform vec4 u_rect;\n\
uniform vec4 u_bcsh;\n\
uniform vec4 u_color_tint;\n\
varying vec2 v_uv;\n\
vec3 apply_bcsh_tint(vec3 col) {\n\
  col = (col - 0.5) * u_bcsh.y + 0.5 + u_bcsh.x;\n\
  float luma = dot(col, vec3(0.299, 0.587, 0.114));\n\
  col = mix(vec3(luma), col, u_bcsh.z);\n\
  float angle = u_bcsh.w;\n\
  if (abs(angle) > 0.001) {\n\
    float ca = cos(angle);\n\
    float sa = sin(angle);\n\
    vec3 k = vec3(0.57735027);\n\
    col = col * ca + cross(k, col) * sa + k * dot(k, col) * (1.0 - ca);\n\
  }\n\
  col *= u_color_tint.rgb;\n\
  return clamp(col, 0.0, 1.0);\n\
}\n\
void main() {\n\
  vec2 clamped = clamp(v_uv, u_rect.xy, u_rect.zw);\n\
  vec2 span = max(u_rect.zw - u_rect.xy, vec2(0.001));\n\
  vec2 guv = clamp((clamped - u_rect.xy) / span, vec2(0.015), vec2(0.985));\n\
  vec2 delta = abs(v_uv - clamped);\n\
  float dist = length(delta);\n\
  vec2 tap = vec2(0.025, 0.032);\n\
  vec4 c = texture2D(u_tex, guv) * 0.40\n\
         + texture2D(u_tex, clamp(guv + vec2(tap.x, 0.0), vec2(0.01), vec2(0.99))) * 0.15\n\
         + texture2D(u_tex, clamp(guv - vec2(tap.x, 0.0), vec2(0.01), vec2(0.99))) * 0.15\n\
         + texture2D(u_tex, clamp(guv + vec2(0.0, tap.y), vec2(0.01), vec2(0.99))) * 0.15\n\
         + texture2D(u_tex, clamp(guv - vec2(0.0, tap.y), vec2(0.01), vec2(0.99))) * 0.15;\n\
  vec3 rgb = vec3(c.b, c.g, c.r);\n\
  float falloff = exp(-dist * 7.5);\n\
  float glow = mix(0.04, 0.34, falloff);\n\
  vec3 out_rgb = apply_bcsh_tint(rgb * glow);\n\
  gl_FragColor = vec4(out_rgb, 1.0);\n\
}\n";

pub const FOUR_PASS_SOURCES: [&str; 4] = [
    include_str!("../../assets/four-pass/gba-color.glsl"),
    include_str!("../../assets/four-pass/nds-color.glsl"),
    include_str!("../../assets/four-pass/zfast_lcd.glsl"),
    include_str!("../../assets/four-pass/lcd1x.glsl"),
];

pub const FOUR_PASS_PARAMETERS: [(&str, f32); 5] = [
    ("darken_screen", 1.0),
    ("BORDERMULT", 10.0),
    ("GBAGAMMA", 0.0),
    ("BRIGHTEN_SCANLINES", 12.0),
    ("BRIGHTEN_LCD", 5.0),
];

/// Strip RetroArch `#pragma` lines which are invalid in standard GLSL ES 1.00.
pub fn strip_pragmas(source: &str) -> std::borrow::Cow<'_, str> {
    if !source
        .lines()
        .any(|line| line.trim_start().starts_with("#pragma"))
    {
        return std::borrow::Cow::Borrowed(source);
    }
    let mut out = String::with_capacity(source.len());
    for line in source.split_inclusive('\n') {
        if line.trim_start().starts_with("#pragma") {
            continue;
        }
        out.push_str(line);
    }
    std::borrow::Cow::Owned(out)
}

/// Generate a deterministic 64x64 tileable subtle paper-grain texture (`RGBA8`, range 236..=255)
/// used by `VideoFilter::Simpletex`.
pub fn generate_paper_grain_rgba() -> Vec<u8> {
    const N: usize = 64;
    let mut out = Vec::with_capacity(N * N * 4);
    for y in 0..N {
        for x in 0..N {
            // Two-octave hash noise for soft organic paper fibers
            let h1 = hash2d(x as u32, y as u32);
            let h2 = hash2d((x / 2) as u32, (y / 2) as u32);
            let combined = (h1 as u16 * 2 + h2 as u16) / 3;
            let v = 236u8 + ((combined * 19) / 255) as u8;
            out.extend_from_slice(&[v, v, v, 255]);
        }
    }
    out
}

fn hash2d(x: u32, y: u32) -> u8 {
    let mut n = x
        .wrapping_mul(374_761_393)
        .wrapping_add(y.wrapping_mul(668_265_263));
    n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
    ((n ^ (n >> 16)) & 0xFF) as u8
}

pub fn filter_to_uniform(filter: VideoFilter) -> i32 {
    match filter {
        VideoFilter::None => 0,
        VideoFilter::Scanline => 1,
        VideoFilter::LcdGrid => 2,
        VideoFilter::SharpBilinear => 3,
        VideoFilter::Lcd3x => 4,
        VideoFilter::Halftone => 5,
        VideoFilter::Simpletex => 6,
        VideoFilter::FourPass => 7,
    }
}

/// Convert a pixel destination rectangle `(x, y, w, h)` inside a `win_w x win_h`
/// viewport into a GLES2 triangle-strip quad `[x_ndc, y_ndc, u, v; 4]`.
pub fn dest_rect_to_ndc(
    rect: (usize, usize, usize, usize),
    win_w: usize,
    win_h: usize,
) -> [f32; 16] {
    dest_rect_to_ndc_uv(rect, win_w, win_h, 1.0, 1.0, false)
}

/// Convert a pixel destination rectangle into a quad sampling `(0..u_max, 0..v_max)`.
/// When `bottom_left_origin` is true (standard OpenGL/GLES FBO), vertical UVs are flipped.
pub fn dest_rect_to_ndc_uv(
    rect: (usize, usize, usize, usize),
    win_w: usize,
    win_h: usize,
    u_max: f32,
    v_max: f32,
    bottom_left_origin: bool,
) -> [f32; 16] {
    let fw = win_w.max(1) as f32;
    let fh = win_h.max(1) as f32;
    let left = (rect.0 as f32 / fw) * 2.0 - 1.0;
    let right = ((rect.0 + rect.2) as f32 / fw) * 2.0 - 1.0;
    let top = 1.0 - (rect.1 as f32 / fh) * 2.0;
    let bottom = 1.0 - ((rect.1 + rect.3) as f32 / fh) * 2.0;
    let (v_top, v_bot) = if bottom_left_origin {
        (v_max, 0.0)
    } else {
        (0.0, v_max)
    };
    [
        left, top, 0.0, v_top,
        left, bottom, 0.0, v_bot,
        right, top, u_max, v_top,
        right, bottom, u_max, v_bot,
    ]
}

#[cfg(unix)]
mod unix_gles2 {
    use super::*;
    use libloading::{Library, Symbol};
    use std::cell::Cell;
    use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
    use std::ptr;

    const GL_VERTEX_SHADER: c_uint = 0x8B31;
    const GL_FRAGMENT_SHADER: c_uint = 0x8B30;
    const GL_COMPILE_STATUS: c_uint = 0x8B81;
    const GL_LINK_STATUS: c_uint = 0x8B82;
    const GL_TEXTURE_2D: c_uint = 0x0DE1;
    const GL_TEXTURE0: c_uint = 0x84C0;
    const GL_TEXTURE1: c_uint = 0x84C1;
    const GL_RGBA: c_uint = 0x1908;
    const GL_UNSIGNED_BYTE: c_uint = 0x1401;
    const GL_FLOAT: c_uint = 0x1406;
    const GL_TRIANGLE_STRIP: c_uint = 0x0005;
    const GL_COLOR_BUFFER_BIT: c_uint = 0x0000_4000;
    const GL_TEXTURE_MIN_FILTER: c_uint = 0x2801;
    const GL_TEXTURE_MAG_FILTER: c_uint = 0x2800;
    const GL_TEXTURE_WRAP_S: c_uint = 0x2802;
    const GL_TEXTURE_WRAP_T: c_uint = 0x2803;
    const GL_NEAREST: c_int = 0x2600;
    const GL_LINEAR: c_int = 0x2601;
    const GL_REPEAT: c_int = 0x2901;
    const GL_CLAMP_TO_EDGE: c_int = 0x812F;
    const GL_VENDOR: c_uint = 0x1F00;
    const GL_RENDERER: c_uint = 0x1F01;
    const GL_VERSION: c_uint = 0x1F02;
    const GL_BLEND: c_uint = 0x0BE2;
    const GL_DEPTH_TEST: c_uint = 0x0B71;
    const GL_STENCIL_TEST: c_uint = 0x0B90;
    const GL_CULL_FACE: c_uint = 0x0B44;
    const GL_SCISSOR_TEST: c_uint = 0x0C11;
    const GL_FUNC_ADD: c_uint = 0x8006;
    const GL_ARRAY_BUFFER: c_uint = 0x8892;
    const GL_ELEMENT_ARRAY_BUFFER: c_uint = 0x8893;
    const GL_UNPACK_ALIGNMENT: c_uint = 0x0CF5;
    const GL_SRC_ALPHA: c_uint = 0x0302;
    const GL_ONE_MINUS_SRC_ALPHA: c_uint = 0x0303;
    const GL_FRAMEBUFFER: c_uint = 0x8D40;
    const GL_COLOR_ATTACHMENT0: c_uint = 0x8CE0;
    const GL_FRAMEBUFFER_COMPLETE: c_uint = 0x8CD5;
    const GL_FRAMEBUFFER_BINDING: c_uint = 0x8CA6;
    const GL_PROGRAM_BINARY_LENGTH: c_uint = 0x8741;
    const GL_NUM_PROGRAM_BINARY_FORMATS: c_uint = 0x87FE;
    const GL_PROGRAM_BINARY_RETRIEVABLE_HINT: c_uint = 0x8257;

    type GlProgramBinaryFn = unsafe extern "C" fn(c_uint, c_uint, *const c_void, c_int);
    type GlGetProgramBinaryFn =
        unsafe extern "C" fn(c_uint, c_int, *mut c_int, *mut c_uint, *mut c_void);
    type GlProgramParameteriFn = unsafe extern "C" fn(c_uint, c_uint, c_int);

    unsafe fn compile_program_with_retrievable(
        lib: &Library,
        vert_src: &str,
        frag_src: &str,
        program_parameteri: Option<GlProgramParameteriFn>,
    ) -> Result<c_uint, String> {
        type GlCreateProgramFn = unsafe extern "C" fn() -> c_uint;
        type GlAttachShaderFn = unsafe extern "C" fn(c_uint, c_uint);
        type GlLinkProgramFn = unsafe extern "C" fn(c_uint);
        type GlGetProgramivFn = unsafe extern "C" fn(c_uint, c_uint, *mut c_int);
        type GlGetProgramInfoLogFn = unsafe extern "C" fn(c_uint, c_int, *mut c_int, *mut c_char);
        type GlDeleteShaderFn = unsafe extern "C" fn(c_uint);

        let create_prog: Symbol<GlCreateProgramFn> =
            lib.get(b"glCreateProgram\0").map_err(|e| e.to_string())?;
        let attach: Symbol<GlAttachShaderFn> =
            lib.get(b"glAttachShader\0").map_err(|e| e.to_string())?;
        let link: Symbol<GlLinkProgramFn> =
            lib.get(b"glLinkProgram\0").map_err(|e| e.to_string())?;
        let get_prog_iv: Symbol<GlGetProgramivFn> =
            lib.get(b"glGetProgramiv\0").map_err(|e| e.to_string())?;
        let get_prog_log: Symbol<GlGetProgramInfoLogFn> =
            lib.get(b"glGetProgramInfoLog\0").map_err(|e| e.to_string())?;
        let del_shader: Symbol<GlDeleteShaderFn> =
            lib.get(b"glDeleteShader\0").map_err(|e| e.to_string())?;

        let vs = compile_shader(lib, GL_VERTEX_SHADER, vert_src)?;
        let fs = compile_shader(lib, GL_FRAGMENT_SHADER, frag_src)?;
        let program = create_prog();
        attach(program, vs);
        attach(program, fs);
        if let Some(prog_param) = program_parameteri {
            prog_param(program, GL_PROGRAM_BINARY_RETRIEVABLE_HINT, 1);
        }
        link(program);
        del_shader(vs);
        del_shader(fs);

        let mut linked: c_int = 0;
        get_prog_iv(program, GL_LINK_STATUS, &mut linked);
        if linked == 0 {
            let mut buf = vec![0u8; 1024];
            let mut out_len: c_int = 0;
            get_prog_log(
                program,
                buf.len() as c_int,
                &mut out_len,
                buf.as_mut_ptr() as *mut c_char,
            );
            let msg = String::from_utf8_lossy(&buf[..out_len.max(0) as usize]).into_owned();
            return Err(format!("program link error: {msg}"));
        }
        Ok(program)
    }

    /// Load a compiled shader program from persistent disk cache via `glProgramBinary`
    /// (GLES 3.0 core or `OES_get_program_binary`), falling back cleanly to source
    /// compilation on miss, driver/source mismatch, or corrupt cache file.
    #[allow(clippy::too_many_arguments)]
    unsafe fn load_or_compile_cached_program(
        lib: &Library,
        gl: &GlFns,
        proc_addr: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
        gpu_vendor: &str,
        gpu_renderer: &str,
        gpu_version: &str,
        vert_src: &str,
        frag_src: &str,
        cache_filename: &str,
    ) -> Result<(c_uint, bool), String> {
        type GlCreateProgramFn = unsafe extern "C" fn() -> c_uint;
        type GlGetProgramivFn = unsafe extern "C" fn(c_uint, c_uint, *mut c_int);

        macro_rules! resolve_gl_opt {
            ($core:literal, $oes:literal, $ty:ty) => {{
                let mut found: Option<$ty> = lib.get::<$ty>($core).ok().map(|s| *s);
                if found.is_none() {
                    if let Some(gpa) = proc_addr {
                        let p = gpa($core.as_ptr() as *const c_char);
                        if !p.is_null() {
                            found = Some(std::mem::transmute::<*const c_void, $ty>(p));
                        }
                    }
                }
                if found.is_none() && !$oes.is_empty() {
                    found = lib.get::<$ty>($oes).ok().map(|s| *s);
                    if found.is_none() {
                        if let Some(gpa) = proc_addr {
                            let p = gpa($oes.as_ptr() as *const c_char);
                            if !p.is_null() {
                                found = Some(std::mem::transmute::<*const c_void, $ty>(p));
                            }
                        }
                    }
                }
                found
            }};
        }

        let mut num_formats: c_int = 0;
        (gl.get_integerv)(GL_NUM_PROGRAM_BINARY_FORMATS, &mut num_formats);
        let gl_program_binary = resolve_gl_opt!(
            b"glProgramBinary\0",
            b"glProgramBinaryOES\0",
            GlProgramBinaryFn
        );
        let gl_get_program_binary = resolve_gl_opt!(
            b"glGetProgramBinary\0",
            b"glGetProgramBinaryOES\0",
            GlGetProgramBinaryFn
        );
        let gl_program_parameteri = resolve_gl_opt!(
            b"glProgramParameteri\0",
            b"",
            GlProgramParameteriFn
        );

        let cache_path = if num_formats > 0
            && gl_program_binary.is_some()
            && gl_get_program_binary.is_some()
        {
            shader_cache_named_file_path(cache_filename)
        } else {
            None
        };
        let key_hash = shader_cache_key_hash(
            gpu_vendor,
            gpu_renderer,
            gpu_version,
            vert_src,
            frag_src,
        );

        let create_prog: Symbol<GlCreateProgramFn> =
            lib.get(b"glCreateProgram\0").map_err(|e| e.to_string())?;
        let get_prog_iv: Symbol<GlGetProgramivFn> =
            lib.get(b"glGetProgramiv\0").map_err(|e| e.to_string())?;

        if let (Some(path), Some(prog_bin)) = (cache_path.as_ref(), gl_program_binary) {
            if let Ok(bytes) = std::fs::read(path) {
                if let Some((fmt, bin)) = decode_program_binary_cache(&bytes, key_hash) {
                    let program = create_prog();
                    if program != 0 {
                        prog_bin(
                            program,
                            fmt as c_uint,
                            bin.as_ptr() as *const c_void,
                            bin.len() as c_int,
                        );
                        let mut linked: c_int = 0;
                        get_prog_iv(program, GL_LINK_STATUS, &mut linked);
                        if linked != 0 {
                            return Ok((program, true));
                        }
                        (gl.delete_program)(program);
                    }
                }
            }
        }

        let program = compile_program_with_retrievable(
            lib,
            vert_src,
            frag_src,
            if cache_path.is_some() {
                gl_program_parameteri
            } else {
                None
            },
        )?;

        if let (Some(path), Some(get_prog_bin)) = (cache_path.as_ref(), gl_get_program_binary) {
            let mut bin_len: c_int = 0;
            get_prog_iv(program, GL_PROGRAM_BINARY_LENGTH, &mut bin_len);
            if bin_len > 0 && (bin_len as usize) <= MAX_SHADER_BINARY_BYTES {
                let mut buf = vec![0u8; bin_len as usize];
                let mut actual_len: c_int = 0;
                let mut fmt: c_uint = 0;
                get_prog_bin(
                    program,
                    bin_len,
                    &mut actual_len,
                    &mut fmt,
                    buf.as_mut_ptr() as *mut c_void,
                );
                if actual_len > 0 && (actual_len as usize) <= buf.len() {
                    buf.truncate(actual_len as usize);
                    let encoded = encode_program_binary_cache(key_hash, fmt, &buf);
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let tmp = path.with_extension("bin.tmp");
                    if std::fs::write(&tmp, &encoded).is_ok() {
                        let _ = std::fs::rename(&tmp, path);
                    }
                }
            }
        }

        Ok((program, false))
    }

    const FULLSCREEN_VERTS: [f32; 16] = [
        -1.0, 1.0, 0.0, 0.0,
        -1.0, -1.0, 0.0, 1.0,
        1.0, 1.0, 1.0, 0.0,
        1.0, -1.0, 1.0, 1.0,
    ];

    /// Identity quad for offscreen FBO passes: preserves texture row 0 -> FBO row 0.
    const FBO_COPY_VERTS: [f32; 16] = [
        -1.0, -1.0, 0.0, 0.0,
        -1.0, 1.0, 0.0, 1.0,
        1.0, -1.0, 1.0, 0.0,
        1.0, 1.0, 1.0, 1.0,
    ];

    /// Default glow margin & gain scaled for Pocket AIS 1024x768 panel.
    const GLOW_MARGIN_PX: f32 = 96.0;
    const GLOW_GAIN: f32 = 0.75;

    type GlViewportFn = unsafe extern "C" fn(c_int, c_int, c_int, c_int);
    type GlClearColorFn = unsafe extern "C" fn(f32, f32, f32, f32);
    type GlClearFn = unsafe extern "C" fn(c_uint);
    type GlUseProgramFn = unsafe extern "C" fn(c_uint);
    type GlActiveTextureFn = unsafe extern "C" fn(c_uint);
    type GlBindTextureFn = unsafe extern "C" fn(c_uint, c_uint);
    type GlTexImage2dFn =
        unsafe extern "C" fn(c_uint, c_int, c_int, c_int, c_int, c_int, c_uint, c_uint, *const c_void);
    type GlTexSubImage2dFn =
        unsafe extern "C" fn(c_uint, c_int, c_int, c_int, c_int, c_int, c_uint, c_uint, *const c_void);
    type GlTexParameteriFn = unsafe extern "C" fn(c_uint, c_uint, c_int);
    type GlUniform1iFn = unsafe extern "C" fn(c_int, c_int);
    type GlUniform1fFn = unsafe extern "C" fn(c_int, f32);
    type GlUniform2fFn = unsafe extern "C" fn(c_int, f32, f32);
    type GlUniform4fFn = unsafe extern "C" fn(c_int, f32, f32, f32, f32);
    type GlUniformMatrix4fvFn = unsafe extern "C" fn(c_int, c_int, u8, *const f32);
    type GlEnableVertexAttribArrayFn = unsafe extern "C" fn(c_uint);
    type GlDisableVertexAttribArrayFn = unsafe extern "C" fn(c_uint);
    type GlVertexAttribPointerFn =
        unsafe extern "C" fn(c_uint, c_int, c_uint, u8, c_int, *const c_void);
    type GlVertexAttrib4fFn = unsafe extern "C" fn(c_uint, f32, f32, f32, f32);
    type GlDrawArraysFn = unsafe extern "C" fn(c_uint, c_int, c_int);
    type GlEnableFn = unsafe extern "C" fn(c_uint);
    type GlDisableFn = unsafe extern "C" fn(c_uint);
    const GL_CONSTANT_ALPHA: c_uint = 0x8003;
    const GL_ONE_MINUS_CONSTANT_ALPHA: c_uint = 0x8004;

    type GlBlendFuncFn = unsafe extern "C" fn(c_uint, c_uint);
    type GlBlendColorFn = unsafe extern "C" fn(f32, f32, f32, f32);
    type GlColorMaskFn = unsafe extern "C" fn(u8, u8, u8, u8);
    type GlBlendEquationFn = unsafe extern "C" fn(c_uint);
    type GlBindBufferFn = unsafe extern "C" fn(c_uint, c_uint);
    type GlPixelStoreiFn = unsafe extern "C" fn(c_uint, c_int);
    type GlBindVertexArrayFn = unsafe extern "C" fn(c_uint);
    type GlGenTexturesFn = unsafe extern "C" fn(c_int, *mut c_uint);
    type GlDeleteTexturesFn = unsafe extern "C" fn(c_int, *const c_uint);
    type GlGenFramebuffersFn = unsafe extern "C" fn(c_int, *mut c_uint);
    type GlDeleteFramebuffersFn = unsafe extern "C" fn(c_int, *const c_uint);
    type GlBindFramebufferFn = unsafe extern "C" fn(c_uint, c_uint);
    type GlFramebufferTexture2dFn = unsafe extern "C" fn(c_uint, c_uint, c_uint, c_uint, c_int);
    type GlCheckFramebufferStatusFn = unsafe extern "C" fn(c_uint) -> c_uint;
    type GlGetIntegervFn = unsafe extern "C" fn(c_uint, *mut c_int);
    type GlDeleteProgramFn = unsafe extern "C" fn(c_uint);

    struct GlFns {
        viewport: GlViewportFn,
        clear_color: GlClearColorFn,
        clear: GlClearFn,
        use_program: GlUseProgramFn,
        active_texture: GlActiveTextureFn,
        bind_texture: GlBindTextureFn,
        tex_image_2d: GlTexImage2dFn,
        tex_sub_image_2d: GlTexSubImage2dFn,
        tex_parameteri: GlTexParameteriFn,
        uniform_1i: GlUniform1iFn,
        uniform_1f: GlUniform1fFn,
        uniform_2f: GlUniform2fFn,
        uniform_4f: GlUniform4fFn,
        uniform_matrix_4fv: GlUniformMatrix4fvFn,
        enable_vertex_attrib_array: GlEnableVertexAttribArrayFn,
        disable_vertex_attrib_array: GlDisableVertexAttribArrayFn,
        vertex_attrib_pointer: GlVertexAttribPointerFn,
        vertex_attrib_4f: GlVertexAttrib4fFn,
        draw_arrays: GlDrawArraysFn,
        enable: GlEnableFn,
        disable: GlDisableFn,
        blend_func: GlBlendFuncFn,
        blend_color: Option<GlBlendColorFn>,
        color_mask: GlColorMaskFn,
        blend_equation: Option<GlBlendEquationFn>,
        bind_buffer: Option<GlBindBufferFn>,
        pixel_storei: Option<GlPixelStoreiFn>,
        bind_vertex_array: Option<GlBindVertexArrayFn>,
        gen_textures: GlGenTexturesFn,
        delete_textures: GlDeleteTexturesFn,
        gen_framebuffers: GlGenFramebuffersFn,
        delete_framebuffers: GlDeleteFramebuffersFn,
        bind_framebuffer: GlBindFramebufferFn,
        framebuffer_texture_2d: GlFramebufferTexture2dFn,
        check_framebuffer_status: GlCheckFramebufferStatusFn,
        get_integerv: GlGetIntegervFn,
        delete_program: GlDeleteProgramFn,
    }

    impl GlFns {
        unsafe fn load(lib: &Library) -> Result<Self, String> {
            macro_rules! load_sym {
                ($name:literal, $ty:ty) => {{
                    let sym: Symbol<$ty> = lib
                        .get($name)
                        .map_err(|e| format!("missing GLES2 symbol: {e}"))?;
                    *sym
                }};
            }
            Ok(Self {
                viewport: load_sym!(b"glViewport\0", GlViewportFn),
                clear_color: load_sym!(b"glClearColor\0", GlClearColorFn),
                clear: load_sym!(b"glClear\0", GlClearFn),
                use_program: load_sym!(b"glUseProgram\0", GlUseProgramFn),
                active_texture: load_sym!(b"glActiveTexture\0", GlActiveTextureFn),
                bind_texture: load_sym!(b"glBindTexture\0", GlBindTextureFn),
                tex_image_2d: load_sym!(b"glTexImage2D\0", GlTexImage2dFn),
                tex_sub_image_2d: load_sym!(b"glTexSubImage2D\0", GlTexSubImage2dFn),
                tex_parameteri: load_sym!(b"glTexParameteri\0", GlTexParameteriFn),
                uniform_1i: load_sym!(b"glUniform1i\0", GlUniform1iFn),
                uniform_1f: load_sym!(b"glUniform1f\0", GlUniform1fFn),
                uniform_2f: load_sym!(b"glUniform2f\0", GlUniform2fFn),
                uniform_4f: load_sym!(b"glUniform4f\0", GlUniform4fFn),
                uniform_matrix_4fv: load_sym!(b"glUniformMatrix4fv\0", GlUniformMatrix4fvFn),
                enable_vertex_attrib_array: load_sym!(
                    b"glEnableVertexAttribArray\0",
                    GlEnableVertexAttribArrayFn
                ),
                disable_vertex_attrib_array: load_sym!(
                    b"glDisableVertexAttribArray\0",
                    GlDisableVertexAttribArrayFn
                ),
                vertex_attrib_pointer: load_sym!(
                    b"glVertexAttribPointer\0",
                    GlVertexAttribPointerFn
                ),
                vertex_attrib_4f: load_sym!(b"glVertexAttrib4f\0", GlVertexAttrib4fFn),
                draw_arrays: load_sym!(b"glDrawArrays\0", GlDrawArraysFn),
                enable: load_sym!(b"glEnable\0", GlEnableFn),
                disable: load_sym!(b"glDisable\0", GlDisableFn),
                blend_func: load_sym!(b"glBlendFunc\0", GlBlendFuncFn),
                blend_color: lib
                    .get::<GlBlendColorFn>(b"glBlendColor\0")
                    .ok()
                    .map(|s| *s),
                color_mask: load_sym!(b"glColorMask\0", GlColorMaskFn),
                blend_equation: lib
                    .get::<GlBlendEquationFn>(b"glBlendEquation\0")
                    .ok()
                    .map(|s| *s),
                bind_buffer: lib
                    .get::<GlBindBufferFn>(b"glBindBuffer\0")
                    .ok()
                    .map(|s| *s),
                pixel_storei: lib
                    .get::<GlPixelStoreiFn>(b"glPixelStorei\0")
                    .ok()
                    .map(|s| *s),
                bind_vertex_array: lib
                    .get::<GlBindVertexArrayFn>(b"glBindVertexArray\0")
                    .ok()
                    .map(|s| *s),
                gen_textures: load_sym!(b"glGenTextures\0", GlGenTexturesFn),
                delete_textures: load_sym!(b"glDeleteTextures\0", GlDeleteTexturesFn),
                gen_framebuffers: load_sym!(b"glGenFramebuffers\0", GlGenFramebuffersFn),
                delete_framebuffers: load_sym!(b"glDeleteFramebuffers\0", GlDeleteFramebuffersFn),
                bind_framebuffer: load_sym!(b"glBindFramebuffer\0", GlBindFramebufferFn),
                framebuffer_texture_2d: load_sym!(
                    b"glFramebufferTexture2D\0",
                    GlFramebufferTexture2dFn
                ),
                check_framebuffer_status: load_sym!(
                    b"glCheckFramebufferStatus\0",
                    GlCheckFramebufferStatusFn
                ),
                get_integerv: load_sym!(b"glGetIntegerv\0", GlGetIntegervFn),
                delete_program: load_sym!(b"glDeleteProgram\0", GlDeleteProgramFn),
            })
        }
    }

    unsafe fn compile_shader(lib: &Library, kind: c_uint, src: &str) -> Result<c_uint, String> {
        type GlCreateShaderFn = unsafe extern "C" fn(c_uint) -> c_uint;
        type GlShaderSourceFn =
            unsafe extern "C" fn(c_uint, c_int, *const *const c_char, *const c_int);
        type GlCompileShaderFn = unsafe extern "C" fn(c_uint);
        type GlGetShaderivFn = unsafe extern "C" fn(c_uint, c_uint, *mut c_int);
        type GlGetShaderInfoLogFn = unsafe extern "C" fn(c_uint, c_int, *mut c_int, *mut c_char);

        let create: Symbol<GlCreateShaderFn> =
            lib.get(b"glCreateShader\0").map_err(|e| e.to_string())?;
        let source: Symbol<GlShaderSourceFn> =
            lib.get(b"glShaderSource\0").map_err(|e| e.to_string())?;
        let compile: Symbol<GlCompileShaderFn> =
            lib.get(b"glCompileShader\0").map_err(|e| e.to_string())?;
        let get_iv: Symbol<GlGetShaderivFn> =
            lib.get(b"glGetShaderiv\0").map_err(|e| e.to_string())?;
        let get_log: Symbol<GlGetShaderInfoLogFn> =
            lib.get(b"glGetShaderInfoLog\0").map_err(|e| e.to_string())?;

        let shader = create(kind);
        let ptr = src.as_ptr() as *const c_char;
        let len = src.len() as c_int;
        source(shader, 1, &ptr, &len);
        compile(shader);

        let mut ok: c_int = 0;
        get_iv(shader, GL_COMPILE_STATUS, &mut ok);
        if ok == 0 {
            let mut buf = vec![0u8; 1024];
            let mut out_len: c_int = 0;
            get_log(
                shader,
                buf.len() as c_int,
                &mut out_len,
                buf.as_mut_ptr() as *mut c_char,
            );
            let msg = String::from_utf8_lossy(&buf[..out_len.max(0) as usize]).into_owned();
            return Err(format!("shader compile error: {msg}"));
        }
        Ok(shader)
    }

    unsafe fn compile_program(lib: &Library, vert_src: &str, frag_src: &str) -> Result<c_uint, String> {
        type GlCreateProgramFn = unsafe extern "C" fn() -> c_uint;
        type GlAttachShaderFn = unsafe extern "C" fn(c_uint, c_uint);
        type GlLinkProgramFn = unsafe extern "C" fn(c_uint);
        type GlGetProgramivFn = unsafe extern "C" fn(c_uint, c_uint, *mut c_int);
        type GlGetProgramInfoLogFn = unsafe extern "C" fn(c_uint, c_int, *mut c_int, *mut c_char);
        type GlDeleteShaderFn = unsafe extern "C" fn(c_uint);

        let create_prog: Symbol<GlCreateProgramFn> =
            lib.get(b"glCreateProgram\0").map_err(|e| e.to_string())?;
        let attach: Symbol<GlAttachShaderFn> =
            lib.get(b"glAttachShader\0").map_err(|e| e.to_string())?;
        let link: Symbol<GlLinkProgramFn> =
            lib.get(b"glLinkProgram\0").map_err(|e| e.to_string())?;
        let get_prog_iv: Symbol<GlGetProgramivFn> =
            lib.get(b"glGetProgramiv\0").map_err(|e| e.to_string())?;
        let get_prog_log: Symbol<GlGetProgramInfoLogFn> =
            lib.get(b"glGetProgramInfoLog\0").map_err(|e| e.to_string())?;
        let del_shader: Symbol<GlDeleteShaderFn> =
            lib.get(b"glDeleteShader\0").map_err(|e| e.to_string())?;

        let vs = compile_shader(lib, GL_VERTEX_SHADER, vert_src)?;
        let fs = compile_shader(lib, GL_FRAGMENT_SHADER, frag_src)?;
        let program = create_prog();
        attach(program, vs);
        attach(program, fs);
        link(program);
        del_shader(vs);
        del_shader(fs);

        let mut linked: c_int = 0;
        get_prog_iv(program, GL_LINK_STATUS, &mut linked);
        if linked == 0 {
            let mut buf = vec![0u8; 1024];
            let mut out_len: c_int = 0;
            get_prog_log(
                program,
                buf.len() as c_int,
                &mut out_len,
                buf.as_mut_ptr() as *mut c_char,
            );
            let msg = String::from_utf8_lossy(&buf[..out_len.max(0) as usize]).into_owned();
            return Err(format!("program link error: {msg}"));
        }
        Ok(program)
    }

    /// Ping-pong source-resolution FBO pass for GPU frame blending (`Mix` / `Ghosting`).
    struct GhostPass {
        program: c_uint,
        loc_pos: c_int,
        loc_uv: c_int,
        loc_tex: c_int,
        loc_prev: c_int,
        loc_keep: c_int,
        fbos: [c_uint; 2],
        texs: [c_uint; 2],
        w: i32,
        h: i32,
        read_idx: usize,
        primed: bool,
    }

    impl GhostPass {
        unsafe fn new(
            lib: &Library,
            gl: &GlFns,
            proc_addr: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
            gpu_vendor: &str,
            gpu_renderer: &str,
            gpu_version: &str,
        ) -> Result<(Self, bool), String> {
            type GlGetAttribLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
            type GlGetUniformLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
            let get_attrib: Symbol<GlGetAttribLocFn> =
                lib.get(b"glGetAttribLocation\0").map_err(|e| e.to_string())?;
            let get_unif: Symbol<GlGetUniformLocFn> =
                lib.get(b"glGetUniformLocation\0").map_err(|e| e.to_string())?;

            let (program, cached) = load_or_compile_cached_program(
                lib,
                gl,
                proc_addr,
                gpu_vendor,
                gpu_renderer,
                gpu_version,
                VERTEX_SHADER_SRC,
                GHOST_FRAGMENT_SHADER_SRC,
                "ghost_pass_v1.bin",
            )?;
            let loc_pos = get_attrib(program, b"a_pos\0".as_ptr() as *const c_char);
            let loc_uv = get_attrib(program, b"a_uv\0".as_ptr() as *const c_char);
            let loc_tex = get_unif(program, b"u_tex\0".as_ptr() as *const c_char);
            let loc_prev = get_unif(program, b"u_prev\0".as_ptr() as *const c_char);
            let loc_keep = get_unif(program, b"u_keep\0".as_ptr() as *const c_char);

            let mut fbos = [0 as c_uint; 2];
            let mut texs = [0 as c_uint; 2];
            (gl.gen_framebuffers)(2, fbos.as_mut_ptr());
            (gl.gen_textures)(2, texs.as_mut_ptr());
            for &tid in &texs {
                (gl.bind_texture)(GL_TEXTURE_2D, tid);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            }
            Ok((
                Self {
                    program,
                    loc_pos,
                    loc_uv,
                    loc_tex,
                    loc_prev,
                    loc_keep,
                    fbos,
                    texs,
                    w: 0,
                    h: 0,
                    read_idx: 0,
                    primed: false,
                },
                cached,
            ))
        }

        unsafe fn ensure_size(&mut self, gl: &GlFns, w: i32, h: i32) -> bool {
            if self.w == w && self.h == h {
                return true;
            }
            let mut prev_fb: c_int = 0;
            (gl.get_integerv)(GL_FRAMEBUFFER_BINDING, &mut prev_fb);
            let mut ok = true;
            for i in 0..2 {
                (gl.bind_texture)(GL_TEXTURE_2D, self.texs[i]);
                (gl.tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as c_int,
                    w,
                    h,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    ptr::null(),
                );
                (gl.bind_framebuffer)(GL_FRAMEBUFFER, self.fbos[i]);
                (gl.framebuffer_texture_2d)(
                    GL_FRAMEBUFFER,
                    GL_COLOR_ATTACHMENT0,
                    GL_TEXTURE_2D,
                    self.texs[i],
                    0,
                );
                if (gl.check_framebuffer_status)(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE {
                    ok = false;
                }
            }
            (gl.bind_framebuffer)(GL_FRAMEBUFFER, prev_fb as c_uint);
            if ok {
                self.w = w;
                self.h = h;
                self.primed = false;
            }
            ok
        }

        /// Blend `input_tex` against the previous frame into an off-screen ping-pong FBO
        /// before FBO 0 is bound, and return the blended texture ID. Clears the FBO before
        /// drawing so Mali-G52 TBDR skips DRAM tile-load.
        unsafe fn apply(
            &mut self,
            gl: &GlFns,
            input_tex: c_uint,
            w: i32,
            h: i32,
            keep: [f32; 2],
            reset: bool,
        ) -> Option<c_uint> {
            if !self.ensure_size(gl, w, h) {
                return None;
            }
            if reset {
                self.primed = false;
            }
            let write_idx = 1 - self.read_idx;
            let eff_keep = if self.primed { keep } else { [0.0, 0.0] };
            let prev_tex = if self.primed {
                self.texs[self.read_idx]
            } else {
                input_tex
            };

            (gl.bind_framebuffer)(GL_FRAMEBUFFER, self.fbos[write_idx]);
            (gl.viewport)(0, 0, w, h);
            (gl.disable)(GL_BLEND);
            (gl.clear_color)(0.0, 0.0, 0.0, 1.0);
            (gl.clear)(GL_COLOR_BUFFER_BIT);
            (gl.use_program)(self.program);

            (gl.active_texture)(GL_TEXTURE0);
            (gl.bind_texture)(GL_TEXTURE_2D, input_tex);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            if self.loc_tex >= 0 {
                (gl.uniform_1i)(self.loc_tex, 0);
            }

            (gl.active_texture)(GL_TEXTURE1);
            (gl.bind_texture)(GL_TEXTURE_2D, prev_tex);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            if self.loc_prev >= 0 {
                (gl.uniform_1i)(self.loc_prev, 1);
            }
            if self.loc_keep >= 0 {
                (gl.uniform_2f)(self.loc_keep, eff_keep[0], eff_keep[1]);
            }

            draw_quad_raw(gl, self.loc_pos, self.loc_uv, &FBO_COPY_VERTS);

            (gl.active_texture)(GL_TEXTURE0);

            self.read_idx = write_idx;
            self.primed = true;
            Some(self.texs[self.read_idx])
        }

        unsafe fn destroy(&self, gl: &GlFns) {
            (gl.delete_program)(self.program);
            (gl.delete_textures)(2, self.texs.as_ptr());
            (gl.delete_framebuffers)(2, self.fbos.as_ptr());
        }
    }

    /// Two-pass screen glow (4-tap bilinear blur -> margin-strip bezel-masked edge-spill reflection).
    struct GlowPass {
        blur_program: c_uint,
        blur_loc_pos: c_int,
        blur_loc_uv: c_int,
        blur_loc_tex: c_int,
        blur_loc_texel: c_int,
        reflect_program: c_uint,
        ref_loc_pos: c_int,
        ref_loc_uv: c_int,
        ref_loc_tex: c_int,
        ref_loc_mask: c_int,
        ref_loc_win: c_int,
        ref_loc_canvas: c_int,
        ref_loc_margin: c_int,
        ref_loc_gain: c_int,
        ref_loc_bcsh: c_int,
        ref_loc_tint: c_int,
        blur_fbo: c_uint,
        blur_tex: c_uint,
        open_mask_tex: c_uint,
        w: i32,
        h: i32,
    }

    impl GlowPass {
        unsafe fn new(
            lib: &Library,
            gl: &GlFns,
            proc_addr: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
            gpu_vendor: &str,
            gpu_renderer: &str,
            gpu_version: &str,
        ) -> Result<(Self, bool), String> {
            type GlGetAttribLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
            type GlGetUniformLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
            let get_attrib: Symbol<GlGetAttribLocFn> =
                lib.get(b"glGetAttribLocation\0").map_err(|e| e.to_string())?;
            let get_unif: Symbol<GlGetUniformLocFn> =
                lib.get(b"glGetUniformLocation\0").map_err(|e| e.to_string())?;

            let (blur_program, blur_cached) = load_or_compile_cached_program(
                lib,
                gl,
                proc_addr,
                gpu_vendor,
                gpu_renderer,
                gpu_version,
                VERTEX_SHADER_SRC,
                GLOW_BLUR_FRAGMENT_SHADER_SRC,
                "glow_blur_v1.bin",
            )?;
            let blur_loc_pos = get_attrib(blur_program, b"a_pos\0".as_ptr() as *const c_char);
            let blur_loc_uv = get_attrib(blur_program, b"a_uv\0".as_ptr() as *const c_char);
            let blur_loc_tex = get_unif(blur_program, b"u_tex\0".as_ptr() as *const c_char);
            let blur_loc_texel = get_unif(blur_program, b"u_texel\0".as_ptr() as *const c_char);

            let (reflect_program, reflect_cached) = match load_or_compile_cached_program(
                lib,
                gl,
                proc_addr,
                gpu_vendor,
                gpu_renderer,
                gpu_version,
                VERTEX_SHADER_SRC,
                GLOW_REFLECT_FRAGMENT_SHADER_SRC,
                "glow_reflect_v1.bin",
            ) {
                Ok(pair) => pair,
                Err(e) => {
                    (gl.delete_program)(blur_program);
                    return Err(e);
                }
            };
            let ref_loc_pos = get_attrib(reflect_program, b"a_pos\0".as_ptr() as *const c_char);
            let ref_loc_uv = get_attrib(reflect_program, b"a_uv\0".as_ptr() as *const c_char);
            let ref_loc_tex = get_unif(reflect_program, b"u_tex\0".as_ptr() as *const c_char);
            let ref_loc_mask = get_unif(reflect_program, b"u_mask\0".as_ptr() as *const c_char);
            let ref_loc_win = get_unif(reflect_program, b"u_win\0".as_ptr() as *const c_char);
            let ref_loc_canvas = get_unif(reflect_program, b"u_canvas\0".as_ptr() as *const c_char);
            let ref_loc_margin = get_unif(reflect_program, b"u_margin\0".as_ptr() as *const c_char);
            let ref_loc_gain = get_unif(reflect_program, b"u_gain\0".as_ptr() as *const c_char);
            let ref_loc_bcsh = get_unif(reflect_program, b"u_bcsh\0".as_ptr() as *const c_char);
            let ref_loc_tint =
                get_unif(reflect_program, b"u_color_tint\0".as_ptr() as *const c_char);

            let mut blur_fbo: c_uint = 0;
            let mut texs = [0 as c_uint; 2];
            (gl.gen_framebuffers)(1, &mut blur_fbo);
            (gl.gen_textures)(2, texs.as_mut_ptr());
            let [blur_tex, open_mask_tex] = texs;

            (gl.bind_texture)(GL_TEXTURE_2D, blur_tex);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);

            // 1x1 fully transparent mask (alpha = 0) when no bezel artwork is active.
            let transparent_px: [u8; 4] = [0, 0, 0, 0];
            (gl.bind_texture)(GL_TEXTURE_2D, open_mask_tex);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            (gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as c_int,
                1,
                1,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                transparent_px.as_ptr() as *const c_void,
            );

            Ok((
                Self {
                    blur_program,
                    blur_loc_pos,
                    blur_loc_uv,
                    blur_loc_tex,
                    blur_loc_texel,
                    reflect_program,
                    ref_loc_pos,
                    ref_loc_uv,
                    ref_loc_tex,
                    ref_loc_mask,
                    ref_loc_win,
                    ref_loc_canvas,
                    ref_loc_margin,
                    ref_loc_gain,
                    ref_loc_bcsh,
                    ref_loc_tint,
                    blur_fbo,
                    blur_tex,
                    open_mask_tex,
                    w: 0,
                    h: 0,
                },
                blur_cached && reflect_cached,
            ))
        }

        unsafe fn ensure_size(&mut self, gl: &GlFns, w: i32, h: i32) -> bool {
            if self.w == w && self.h == h {
                return true;
            }
            let mut prev_fb: c_int = 0;
            (gl.get_integerv)(GL_FRAMEBUFFER_BINDING, &mut prev_fb);
            (gl.bind_texture)(GL_TEXTURE_2D, self.blur_tex);
            (gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as c_int,
                w,
                h,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                ptr::null(),
            );
            (gl.bind_framebuffer)(GL_FRAMEBUFFER, self.blur_fbo);
            (gl.framebuffer_texture_2d)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                self.blur_tex,
                0,
            );
            let ok = (gl.check_framebuffer_status)(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
            (gl.bind_framebuffer)(GL_FRAMEBUFFER, prev_fb as c_uint);
            if ok {
                self.w = w;
                self.h = h;
            }
            ok
        }

        /// Pass 1 (off-screen): 4-tap bilinear box blur into a downsampled FBO (`glow_blur_dimensions`)
        /// before FBO 0 is bound. Clears the FBO so Mali-G52 TBDR skips DRAM tile-load.
        unsafe fn prepare_blur(
            &mut self,
            gl: &GlFns,
            src_tex: c_uint,
            src_w: i32,
            src_h: i32,
        ) -> bool {
            let (bw, bh) = glow_blur_dimensions(src_w, src_h);
            if !self.ensure_size(gl, bw, bh) {
                return false;
            }
            (gl.bind_framebuffer)(GL_FRAMEBUFFER, self.blur_fbo);
            (gl.viewport)(0, 0, bw, bh);
            (gl.disable)(GL_BLEND);
            (gl.clear_color)(0.0, 0.0, 0.0, 1.0);
            (gl.clear)(GL_COLOR_BUFFER_BIT);
            (gl.use_program)(self.blur_program);
            (gl.active_texture)(GL_TEXTURE0);
            (gl.bind_texture)(GL_TEXTURE_2D, src_tex);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            if self.blur_loc_tex >= 0 {
                (gl.uniform_1i)(self.blur_loc_tex, 0);
            }
            if self.blur_loc_texel >= 0 {
                (gl.uniform_2f)(self.blur_loc_texel, 1.0 / bw as f32, 1.0 / bh as f32);
            }
            draw_quad_raw(gl, self.blur_loc_pos, self.blur_loc_uv, &FBO_COPY_VERTS);
            true
        }

        /// Pass 2 (on-screen): Edge-spill reflection blended onto the already-bound FBO 0
        /// (after bezel, with zero FBO switch). Draws only the non-overlapping margin strips
        /// around `rect` within `GLOW_MARGIN_PX`, eliminating ~89% overdraw inside the game rect.
        #[allow(clippy::too_many_arguments)]
        unsafe fn draw_reflect(
            &self,
            gl: &GlFns,
            rect: (usize, usize, usize, usize),
            win_w: i32,
            win_h: i32,
            mask_tex: Option<c_uint>,
            color: DisplayColorUniforms,
        ) {
            let dst_w = win_w.max(1) as usize;
            let dst_h = win_h.max(1) as usize;
            let strips = glow_margin_rects(rect, dst_w, dst_h, GLOW_MARGIN_PX);
            if strips.iter().all(Option::is_none) {
                return;
            }

            (gl.enable)(GL_BLEND);
            (gl.blend_func)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
            (gl.use_program)(self.reflect_program);

            (gl.active_texture)(GL_TEXTURE0);
            (gl.bind_texture)(GL_TEXTURE_2D, self.blur_tex);
            if self.ref_loc_tex >= 0 {
                (gl.uniform_1i)(self.ref_loc_tex, 0);
            }
            (gl.active_texture)(GL_TEXTURE1);
            (gl.bind_texture)(GL_TEXTURE_2D, mask_tex.unwrap_or(self.open_mask_tex));
            if self.ref_loc_mask >= 0 {
                (gl.uniform_1i)(self.ref_loc_mask, 1);
            }
            if self.ref_loc_win >= 0 {
                (gl.uniform_4f)(
                    self.ref_loc_win,
                    rect.0 as f32,
                    rect.1 as f32,
                    rect.2.max(1) as f32,
                    rect.3.max(1) as f32,
                );
            }
            if self.ref_loc_canvas >= 0 {
                (gl.uniform_2f)(self.ref_loc_canvas, dst_w as f32, dst_h as f32);
            }
            if self.ref_loc_margin >= 0 {
                (gl.uniform_1f)(self.ref_loc_margin, GLOW_MARGIN_PX);
            }
            if self.ref_loc_gain >= 0 {
                (gl.uniform_1f)(self.ref_loc_gain, GLOW_GAIN);
            }
            set_bcsh_tint_raw(gl, self.ref_loc_bcsh, self.ref_loc_tint, color);
            for strip in strips.into_iter().flatten() {
                let quad = subrect_fullscreen_quad(strip, dst_w, dst_h);
                draw_quad_raw(gl, self.ref_loc_pos, self.ref_loc_uv, &quad);
            }

            (gl.active_texture)(GL_TEXTURE0);
            (gl.disable)(GL_BLEND);
        }

        unsafe fn destroy(&self, gl: &GlFns) {
            (gl.delete_program)(self.blur_program);
            (gl.delete_program)(self.reflect_program);
            let texs = [self.blur_tex, self.open_mask_tex];
            (gl.delete_textures)(2, texs.as_ptr());
            (gl.delete_framebuffers)(1, &self.blur_fbo);
        }
    }

    struct FourPassFinalProgram {
        program: c_uint,
        loc_vertex_coord: c_int,
        loc_tex_coord: c_int,
        loc_color: c_int,
        loc_mvp: c_int,
        loc_texture: c_int,
        loc_frame_dir: c_int,
        loc_frame_count: c_int,
        loc_tex_size: c_int,
        loc_input_size: c_int,
        loc_orig_input_size: c_int,
        loc_output_size: c_int,
        loc_bcsh: c_int,
        loc_tint: c_int,
        param_locs: [(c_int, f32); 5],
    }

    /// RetroArch-compatible handheld LCD shader chain (`FourPass`):
    /// - Offscreen pass 0: fused `gba-color` + `nds-color` in 1 `mediump` FBO pass
    ///   (skipping the 1x source-resolution `zfast_lcd` pass, which is a mathematical no-op).
    /// - Onscreen final pass: `lcd1x` with `mediump` BCSH/tint post-processing.
    struct FourPass {
        color_program: c_uint,
        color_loc_pos: c_int,
        color_loc_uv: c_int,
        color_loc_tex: c_int,
        final_pass: FourPassFinalProgram,
        color_fbo: c_uint,
        color_tex: c_uint,
        w: i32,
        h: i32,
    }

    impl FourPass {
        unsafe fn new(lib: &Library, gl: &GlFns) -> Result<Self, String> {
            type GlGetAttribLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
            type GlGetUniformLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
            let get_attrib: Symbol<GlGetAttribLocFn> =
                lib.get(b"glGetAttribLocation\0").map_err(|e| e.to_string())?;
            let get_unif: Symbol<GlGetUniformLocFn> =
                lib.get(b"glGetUniformLocation\0").map_err(|e| e.to_string())?;

            let color_program =
                compile_program(lib, VERTEX_SHADER_SRC, FOUR_PASS_COLOR_FRAGMENT_SHADER_SRC)?;
            let color_loc_pos = get_attrib(color_program, b"a_pos\0".as_ptr() as *const c_char);
            let color_loc_uv = get_attrib(color_program, b"a_uv\0".as_ptr() as *const c_char);
            let color_loc_tex = get_unif(color_program, b"u_tex\0".as_ptr() as *const c_char);

            let cleaned = strip_pragmas(FOUR_PASS_SOURCES[3]);
            let src = cleaned.replace(
                "varying COMPAT_PRECISION vec2 invSize;",
                "COMPAT_VARYING COMPAT_PRECISION vec2 invSize;",
            );
            let vert = format!("#version 100\n#define VERTEX\n#define PARAMETER_UNIFORM\n{src}");
            let frag = format!(
                "#version 100\n#define FRAGMENT\n#define PARAMETER_UNIFORM\n#define main retro_main\n{src}\n#undef main\n\
uniform mediump vec4 u_bcsh;\n\
uniform mediump vec4 u_color_tint;\n\
mediump vec3 flux_apply_bcsh(mediump vec3 col) {{\n\
  col = (col - 0.5) * u_bcsh.y + 0.5 + u_bcsh.x;\n\
  mediump float luma = dot(col, vec3(0.299, 0.587, 0.114));\n\
  col = mix(vec3(luma), col, u_bcsh.z);\n\
  mediump float angle = u_bcsh.w;\n\
  if (abs(angle) > 0.001) {{\n\
    mediump float ca = cos(angle); mediump float sa = sin(angle);\n\
    mediump vec3 k = vec3(0.57735027);\n\
    col = col * ca + cross(k, col) * sa + k * dot(k, col) * (1.0 - ca);\n\
  }}\n\
  col *= u_color_tint.rgb;\n\
  return clamp(col, 0.0, 1.0);\n\
}}\n\
void main() {{ retro_main(); FragColor = vec4(flux_apply_bcsh(FragColor.rgb), 1.0); }}\n"
            );

            let program = match compile_program(lib, &vert, &frag) {
                Ok(p) => p,
                Err(e) => {
                    (gl.delete_program)(color_program);
                    return Err(e);
                }
            };
            let loc_vertex_coord =
                get_attrib(program, b"VertexCoord\0".as_ptr() as *const c_char);
            let loc_tex_coord = get_attrib(program, b"TexCoord\0".as_ptr() as *const c_char);
            let loc_color = get_attrib(program, b"COLOR\0".as_ptr() as *const c_char);
            let loc_mvp = get_unif(program, b"MVPMatrix\0".as_ptr() as *const c_char);
            let loc_texture = get_unif(program, b"Texture\0".as_ptr() as *const c_char);
            let loc_frame_dir =
                get_unif(program, b"FrameDirection\0".as_ptr() as *const c_char);
            let loc_frame_count =
                get_unif(program, b"FrameCount\0".as_ptr() as *const c_char);
            let loc_tex_size = get_unif(program, b"TextureSize\0".as_ptr() as *const c_char);
            let loc_input_size = get_unif(program, b"InputSize\0".as_ptr() as *const c_char);
            let loc_orig_input_size =
                get_unif(program, b"OrigInputSize\0".as_ptr() as *const c_char);
            let loc_output_size = get_unif(program, b"OutputSize\0".as_ptr() as *const c_char);
            let loc_bcsh = get_unif(program, b"u_bcsh\0".as_ptr() as *const c_char);
            let loc_tint = get_unif(program, b"u_color_tint\0".as_ptr() as *const c_char);

            let mut param_locs = [(-1 as c_int, 0.0f32); 5];
            for (pi, (name, val)) in FOUR_PASS_PARAMETERS.iter().enumerate() {
                let cname = std::ffi::CString::new(*name).unwrap();
                param_locs[pi] = (get_unif(program, cname.as_ptr()), *val);
            }

            let final_pass = FourPassFinalProgram {
                program,
                loc_vertex_coord,
                loc_tex_coord,
                loc_color,
                loc_mvp,
                loc_texture,
                loc_frame_dir,
                loc_frame_count,
                loc_tex_size,
                loc_input_size,
                loc_orig_input_size,
                loc_output_size,
                loc_bcsh,
                loc_tint,
                param_locs,
            };

            let mut color_fbo: c_uint = 0;
            let mut color_tex: c_uint = 0;
            (gl.gen_framebuffers)(1, &mut color_fbo);
            (gl.gen_textures)(1, &mut color_tex);
            (gl.bind_texture)(GL_TEXTURE_2D, color_tex);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);

            Ok(Self {
                color_program,
                color_loc_pos,
                color_loc_uv,
                color_loc_tex,
                final_pass,
                color_fbo,
                color_tex,
                w: 0,
                h: 0,
            })
        }

        unsafe fn ensure_size(&mut self, gl: &GlFns, w: i32, h: i32) -> bool {
            if self.w == w && self.h == h {
                return true;
            }
            let mut prev_fb: c_int = 0;
            (gl.get_integerv)(GL_FRAMEBUFFER_BINDING, &mut prev_fb);
            (gl.bind_texture)(GL_TEXTURE_2D, self.color_tex);
            (gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as c_int,
                w,
                h,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                ptr::null(),
            );
            (gl.bind_framebuffer)(GL_FRAMEBUFFER, self.color_fbo);
            (gl.framebuffer_texture_2d)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                self.color_tex,
                0,
            );
            let ok = (gl.check_framebuffer_status)(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
            (gl.bind_framebuffer)(GL_FRAMEBUFFER, prev_fb as c_uint);
            if ok {
                self.w = w;
                self.h = h;
            }
            ok
        }

        /// Run the fused `gba-color + nds-color` off-screen pass into `color_fbo`
        /// before FBO 0 is bound. Clears the FBO so Mali-G52 TBDR skips DRAM tile-load.
        unsafe fn prepare_offscreen(
            &mut self,
            gl: &GlFns,
            input_tex: c_uint,
            src_w: i32,
            src_h: i32,
        ) -> Option<c_uint> {
            if !self.ensure_size(gl, src_w, src_h) {
                return None;
            }
            (gl.bind_framebuffer)(GL_FRAMEBUFFER, self.color_fbo);
            (gl.viewport)(0, 0, src_w, src_h);
            (gl.disable)(GL_BLEND);
            (gl.clear_color)(0.0, 0.0, 0.0, 1.0);
            (gl.clear)(GL_COLOR_BUFFER_BIT);
            (gl.use_program)(self.color_program);
            (gl.active_texture)(GL_TEXTURE0);
            (gl.bind_texture)(GL_TEXTURE_2D, input_tex);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            if self.color_loc_tex >= 0 {
                (gl.uniform_1i)(self.color_loc_tex, 0);
            }
            draw_quad_raw(gl, self.color_loc_pos, self.color_loc_uv, &FBO_COPY_VERTS);
            Some(self.color_tex)
        }

        /// Draw final pass (`lcd1x`) onto the already-bound FBO 0.
        #[allow(clippy::too_many_arguments)]
        unsafe fn draw_final(
            &self,
            gl: &GlFns,
            input_tex: c_uint,
            src_w: i32,
            src_h: i32,
            rect: (usize, usize, usize, usize),
            win_w: i32,
            win_h: i32,
            color: DisplayColorUniforms,
        ) {
            const VERTS: [f32; 16] = [
                0.0, 0.0, 0.0, 0.0,
                1.0, 0.0, 1.0, 0.0,
                0.0, 1.0, 0.0, 1.0,
                1.0, 1.0, 1.0, 1.0,
            ];

            let pass = &self.final_pass;
            let sw = src_w.max(1) as f32;
            let sh = src_h.max(1) as f32;
            let fw = win_w.max(1) as f32;
            let fh = win_h.max(1) as f32;
            let rx = rect.0 as f32;
            let ry = rect.1 as f32;
            let rw = rect.2.max(1) as f32;
            let rh = rect.3.max(1) as f32;
            // Maps (0,0) -> (left, top) and (1,1) -> (right, bottom) in screen NDC
            let mvp = [
                2.0 * rw / fw, 0.0, 0.0, 0.0,
                0.0, -2.0 * rh / fh, 0.0, 0.0,
                0.0, 0.0, 1.0, 0.0,
                2.0 * rx / fw - 1.0, 1.0 - 2.0 * ry / fh, 0.0, 1.0,
            ];

            (gl.use_program)(pass.program);
            (gl.active_texture)(GL_TEXTURE0);
            (gl.bind_texture)(GL_TEXTURE_2D, input_tex);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);

            if pass.loc_texture >= 0 {
                (gl.uniform_1i)(pass.loc_texture, 0);
            }
            if pass.loc_frame_dir >= 0 {
                (gl.uniform_1i)(pass.loc_frame_dir, 1);
            }
            if pass.loc_frame_count >= 0 {
                (gl.uniform_1i)(pass.loc_frame_count, 0);
            }
            if pass.loc_tex_size >= 0 {
                (gl.uniform_2f)(pass.loc_tex_size, sw, sh);
            }
            if pass.loc_input_size >= 0 {
                (gl.uniform_2f)(pass.loc_input_size, sw, sh);
            }
            if pass.loc_orig_input_size >= 0 {
                (gl.uniform_2f)(pass.loc_orig_input_size, sw, sh);
            }
            if pass.loc_output_size >= 0 {
                (gl.uniform_2f)(pass.loc_output_size, rw, rh);
            }
            for &(loc, val) in &pass.param_locs {
                if loc >= 0 {
                    (gl.uniform_1f)(loc, val);
                }
            }
            if pass.loc_mvp >= 0 {
                (gl.uniform_matrix_4fv)(pass.loc_mvp, 1, 0, mvp.as_ptr());
            }
            set_bcsh_tint_raw(gl, pass.loc_bcsh, pass.loc_tint, color);

            let stride = (4 * std::mem::size_of::<f32>()) as c_int;
            if pass.loc_vertex_coord >= 0 {
                (gl.enable_vertex_attrib_array)(pass.loc_vertex_coord as c_uint);
                (gl.vertex_attrib_pointer)(
                    pass.loc_vertex_coord as c_uint,
                    2,
                    GL_FLOAT,
                    0,
                    stride,
                    VERTS.as_ptr() as *const c_void,
                );
            }
            if pass.loc_tex_coord >= 0 {
                (gl.enable_vertex_attrib_array)(pass.loc_tex_coord as c_uint);
                (gl.vertex_attrib_pointer)(
                    pass.loc_tex_coord as c_uint,
                    2,
                    GL_FLOAT,
                    0,
                    stride,
                    VERTS.as_ptr().add(2) as *const c_void,
                );
            }
            if pass.loc_color >= 0 {
                (gl.disable_vertex_attrib_array)(pass.loc_color as c_uint);
                (gl.vertex_attrib_4f)(pass.loc_color as c_uint, 1.0, 1.0, 1.0, 1.0);
            }
            (gl.draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
            if pass.loc_vertex_coord >= 0 {
                (gl.disable_vertex_attrib_array)(pass.loc_vertex_coord as c_uint);
            }
            if pass.loc_tex_coord >= 0 {
                (gl.disable_vertex_attrib_array)(pass.loc_tex_coord as c_uint);
            }
        }

        unsafe fn destroy(&self, gl: &GlFns) {
            (gl.delete_program)(self.color_program);
            (gl.delete_program)(self.final_pass.program);
            (gl.delete_textures)(1, &self.color_tex);
            (gl.delete_framebuffers)(1, &self.color_fbo);
        }
    }

    unsafe fn set_bcsh_tint_raw(
        gl: &GlFns,
        loc_bcsh: c_int,
        loc_tint: c_int,
        color: DisplayColorUniforms,
    ) {
        if loc_bcsh >= 0 {
            (gl.uniform_4f)(
                loc_bcsh,
                color.bcsh[0],
                color.bcsh[1],
                color.bcsh[2],
                color.bcsh[3],
            );
        }
        if loc_tint >= 0 {
            (gl.uniform_4f)(
                loc_tint,
                color.tint[0],
                color.tint[1],
                color.tint[2],
                color.tint[3],
            );
        }
    }

    unsafe fn draw_quad_raw(gl: &GlFns, loc_pos: c_int, loc_uv: c_int, verts: &[f32; 16]) {
        let stride = (4 * std::mem::size_of::<f32>()) as c_int;
        if loc_pos >= 0 {
            (gl.enable_vertex_attrib_array)(loc_pos as c_uint);
            (gl.vertex_attrib_pointer)(
                loc_pos as c_uint,
                2,
                GL_FLOAT,
                0,
                stride,
                verts.as_ptr() as *const c_void,
            );
        }
        if loc_uv >= 0 {
            (gl.enable_vertex_attrib_array)(loc_uv as c_uint);
            (gl.vertex_attrib_pointer)(
                loc_uv as c_uint,
                2,
                GL_FLOAT,
                0,
                stride,
                verts.as_ptr().add(2) as *const c_void,
            );
        }
        (gl.draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
        if loc_pos >= 0 {
            (gl.disable_vertex_attrib_array)(loc_pos as c_uint);
        }
        if loc_uv >= 0 {
            (gl.disable_vertex_attrib_array)(loc_uv as c_uint);
        }
    }

    /// Lazily compiled single-pass game shader (`GAME_FRAGMENT_SHADER_SRC`) +
    /// procedural 64x64 paper-grain texture for `VideoFilter::Simpletex`.
    struct GameShader {
        program: c_uint,
        loc_pos: c_int,
        loc_uv: c_int,
        loc_tex: c_int,
        loc_paper: c_int,
        loc_filter: c_int,
        loc_src_size: c_int,
        loc_dst_size: c_int,
        loc_bcsh: c_int,
        loc_tint: c_int,
        loc_handheld_mode: c_int,
        loc_gb_palette: c_int,
        loc_is_rgba: c_int,
        loc_uv_max: c_int,
        paper_tex_id: c_uint,
    }

    impl GameShader {
        unsafe fn new(
            lib: &Library,
            gl: &GlFns,
            proc_addr: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
            gpu_vendor: &str,
            gpu_renderer: &str,
            gpu_version: &str,
        ) -> Result<(Self, bool), String> {
            type GlGetAttribLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
            type GlGetUniformLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
            let get_attrib: Symbol<GlGetAttribLocFn> =
                lib.get(b"glGetAttribLocation\0").map_err(|e| e.to_string())?;
            let get_unif: Symbol<GlGetUniformLocFn> =
                lib.get(b"glGetUniformLocation\0").map_err(|e| e.to_string())?;

            let (program, cached) = load_or_compile_cached_program(
                lib,
                gl,
                proc_addr,
                gpu_vendor,
                gpu_renderer,
                gpu_version,
                VERTEX_SHADER_SRC,
                GAME_FRAGMENT_SHADER_SRC,
                "game_shader_v1.bin",
            )?;
            let loc_pos = get_attrib(program, b"a_pos\0".as_ptr() as *const c_char);
            let loc_uv = get_attrib(program, b"a_uv\0".as_ptr() as *const c_char);
            let loc_tex = get_unif(program, b"u_tex\0".as_ptr() as *const c_char);
            let loc_paper = get_unif(program, b"u_paper\0".as_ptr() as *const c_char);
            let loc_filter = get_unif(program, b"u_filter\0".as_ptr() as *const c_char);
            let loc_src_size = get_unif(program, b"u_src_size\0".as_ptr() as *const c_char);
            let loc_dst_size = get_unif(program, b"u_dst_size\0".as_ptr() as *const c_char);
            let loc_bcsh = get_unif(program, b"u_bcsh\0".as_ptr() as *const c_char);
            let loc_tint = get_unif(program, b"u_color_tint\0".as_ptr() as *const c_char);
            let loc_handheld_mode =
                get_unif(program, b"u_handheld_mode\0".as_ptr() as *const c_char);
            let loc_gb_palette = get_unif(program, b"u_gb_palette\0".as_ptr() as *const c_char);
            let loc_is_rgba = get_unif(program, b"u_is_rgba\0".as_ptr() as *const c_char);
            let loc_uv_max = get_unif(program, b"u_uv_max\0".as_ptr() as *const c_char);

            let mut paper_tex_id: c_uint = 0;
            (gl.gen_textures)(1, &mut paper_tex_id);
            let paper_rgba = generate_paper_grain_rgba();
            (gl.bind_texture)(GL_TEXTURE_2D, paper_tex_id);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_REPEAT);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_REPEAT);
            (gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as c_int,
                64,
                64,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                paper_rgba.as_ptr() as *const c_void,
            );

            Ok((
                Self {
                    program,
                    loc_pos,
                    loc_uv,
                    loc_tex,
                    loc_paper,
                    loc_filter,
                    loc_src_size,
                    loc_dst_size,
                    loc_bcsh,
                    loc_tint,
                    loc_handheld_mode,
                    loc_gb_palette,
                    loc_is_rgba,
                    loc_uv_max,
                    paper_tex_id,
                },
                cached,
            ))
        }

        unsafe fn destroy(&self, gl: &GlFns) {
            (gl.delete_program)(self.program);
            (gl.delete_textures)(1, &self.paper_tex_id);
        }
    }

    /// Lazily compiled alpha-blended overlay shader (`OVERLAY_FRAGMENT_SHADER_SRC`)
    /// used for bezel artwork and HUD / live shader-panel overlays.
    struct OverlayShader {
        program: c_uint,
        loc_pos: c_int,
        loc_uv: c_int,
        loc_tex: c_int,
        loc_bcsh: c_int,
        loc_tint: c_int,
    }

    impl OverlayShader {
        unsafe fn new(
            lib: &Library,
            gl: &GlFns,
            proc_addr: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
            gpu_vendor: &str,
            gpu_renderer: &str,
            gpu_version: &str,
        ) -> Result<(Self, bool), String> {
            type GlGetAttribLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
            type GlGetUniformLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
            let get_attrib: Symbol<GlGetAttribLocFn> =
                lib.get(b"glGetAttribLocation\0").map_err(|e| e.to_string())?;
            let get_unif: Symbol<GlGetUniformLocFn> =
                lib.get(b"glGetUniformLocation\0").map_err(|e| e.to_string())?;

            let (program, cached) = load_or_compile_cached_program(
                lib,
                gl,
                proc_addr,
                gpu_vendor,
                gpu_renderer,
                gpu_version,
                VERTEX_SHADER_SRC,
                OVERLAY_FRAGMENT_SHADER_SRC,
                "overlay_shader_v1.bin",
            )?;
            let loc_pos = get_attrib(program, b"a_pos\0".as_ptr() as *const c_char);
            let loc_uv = get_attrib(program, b"a_uv\0".as_ptr() as *const c_char);
            let loc_tex = get_unif(program, b"u_tex\0".as_ptr() as *const c_char);
            let loc_bcsh = get_unif(program, b"u_bcsh\0".as_ptr() as *const c_char);
            let loc_tint = get_unif(program, b"u_color_tint\0".as_ptr() as *const c_char);

            Ok((
                Self {
                    program,
                    loc_pos,
                    loc_uv,
                    loc_tex,
                    loc_bcsh,
                    loc_tint,
                },
                cached,
            ))
        }

        unsafe fn destroy(&self, gl: &GlFns) {
            (gl.delete_program)(self.program);
        }
    }

    /// Lazily compiled procedural dynamic background shader (`DYNAMIC_BG_FRAGMENT_SHADER_SRC`,
    /// cached separately in `dynamic_bg_v1.bin` so default themes pay zero boot cost).
    struct DynamicBgShader {
        program: c_uint,
        loc_pos: c_int,
        loc_uv: c_int,
        loc_preset: c_int,
        loc_time: c_int,
        loc_intensity: c_int,
        loc_color_a: c_int,
        loc_color_b: c_int,
        loc_accent: c_int,
        loc_bcsh: c_int,
        loc_tint: c_int,
        comp_program: c_uint,
        comp_loc_pos: c_int,
        comp_loc_uv: c_int,
        comp_loc_bg_tex: c_int,
        comp_loc_ui_tex: c_int,
        comp_loc_bcsh: c_int,
        comp_loc_tint: c_int,
        fbo: c_uint,
        fbo_tex: c_uint,
        fbo_w: i32,
        fbo_h: i32,
    }

    impl DynamicBgShader {
        unsafe fn new(
            lib: &Library,
            gl: &GlFns,
            proc_addr: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
            gpu_vendor: &str,
            gpu_renderer: &str,
            gpu_version: &str,
        ) -> Result<(Self, bool), String> {
            type GlGetAttribLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
            type GlGetUniformLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
            let get_attrib: Symbol<GlGetAttribLocFn> =
                lib.get(b"glGetAttribLocation\0").map_err(|e| e.to_string())?;
            let get_unif: Symbol<GlGetUniformLocFn> =
                lib.get(b"glGetUniformLocation\0").map_err(|e| e.to_string())?;

            let (program, cached) = load_or_compile_cached_program(
                lib,
                gl,
                proc_addr,
                gpu_vendor,
                gpu_renderer,
                gpu_version,
                VERTEX_SHADER_SRC,
                crate::sdl2::dynamic_bg::DYNAMIC_BG_FRAGMENT_SHADER_SRC,
                crate::sdl2::dynamic_bg::DYNAMIC_BG_SHADER_CACHE_NAME,
            )?;
            let loc_pos = get_attrib(program, b"a_pos\0".as_ptr() as *const c_char);
            let loc_uv = get_attrib(program, b"a_uv\0".as_ptr() as *const c_char);
            let loc_preset = get_unif(program, b"u_preset\0".as_ptr() as *const c_char);
            let loc_time = get_unif(program, b"u_time\0".as_ptr() as *const c_char);
            let loc_intensity = get_unif(program, b"u_intensity\0".as_ptr() as *const c_char);
            let loc_color_a = get_unif(program, b"u_color_a\0".as_ptr() as *const c_char);
            let loc_color_b = get_unif(program, b"u_color_b\0".as_ptr() as *const c_char);
            let loc_accent = get_unif(program, b"u_accent\0".as_ptr() as *const c_char);
            let loc_bcsh = get_unif(program, b"u_bcsh\0".as_ptr() as *const c_char);
            let loc_tint = get_unif(program, b"u_color_tint\0".as_ptr() as *const c_char);

            let (comp_program, comp_cached) = match load_or_compile_cached_program(
                lib,
                gl,
                proc_addr,
                gpu_vendor,
                gpu_renderer,
                gpu_version,
                VERTEX_SHADER_SRC,
                DYNAMIC_BG_COMPOSITE_FRAGMENT_SHADER_SRC,
                "dynamic_bg_composite_v1.bin",
            ) {
                Ok(pair) => pair,
                Err(e) => {
                    (gl.delete_program)(program);
                    return Err(e);
                }
            };
            let comp_loc_pos = get_attrib(comp_program, b"a_pos\0".as_ptr() as *const c_char);
            let comp_loc_uv = get_attrib(comp_program, b"a_uv\0".as_ptr() as *const c_char);
            let comp_loc_bg_tex = get_unif(comp_program, b"u_bg_tex\0".as_ptr() as *const c_char);
            let comp_loc_ui_tex = get_unif(comp_program, b"u_ui_tex\0".as_ptr() as *const c_char);
            let comp_loc_bcsh = get_unif(comp_program, b"u_bcsh\0".as_ptr() as *const c_char);
            let comp_loc_tint = get_unif(comp_program, b"u_color_tint\0".as_ptr() as *const c_char);

            let mut fbo: c_uint = 0;
            let mut fbo_tex: c_uint = 0;
            (gl.gen_framebuffers)(1, &mut fbo);
            (gl.gen_textures)(1, &mut fbo_tex);
            (gl.bind_texture)(GL_TEXTURE_2D, fbo_tex);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);

            Ok((
                Self {
                    program,
                    loc_pos,
                    loc_uv,
                    loc_preset,
                    loc_time,
                    loc_intensity,
                    loc_color_a,
                    loc_color_b,
                    loc_accent,
                    loc_bcsh,
                    loc_tint,
                    comp_program,
                    comp_loc_pos,
                    comp_loc_uv,
                    comp_loc_bg_tex,
                    comp_loc_ui_tex,
                    comp_loc_bcsh,
                    comp_loc_tint,
                    fbo,
                    fbo_tex,
                    fbo_w: 0,
                    fbo_h: 0,
                },
                cached && comp_cached,
            ))
        }

        unsafe fn ensure_fbo_size(&mut self, gl: &GlFns, w: i32, h: i32) -> bool {
            if self.fbo_w == w && self.fbo_h == h {
                return true;
            }
            let mut prev_fb: c_int = 0;
            (gl.get_integerv)(GL_FRAMEBUFFER_BINDING, &mut prev_fb);
            (gl.bind_texture)(GL_TEXTURE_2D, self.fbo_tex);
            (gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as c_int,
                w,
                h,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                ptr::null(),
            );
            (gl.bind_framebuffer)(GL_FRAMEBUFFER, self.fbo);
            (gl.framebuffer_texture_2d)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                self.fbo_tex,
                0,
            );
            let ok = (gl.check_framebuffer_status)(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
            (gl.bind_framebuffer)(GL_FRAMEBUFFER, prev_fb as c_uint);
            if ok {
                self.fbo_w = w;
                self.fbo_h = h;
            }
            ok
        }

        unsafe fn destroy(&self, gl: &GlFns) {
            (gl.delete_program)(self.program);
            (gl.delete_program)(self.comp_program);
            (gl.delete_textures)(1, &self.fbo_tex);
            (gl.delete_framebuffers)(1, &self.fbo);
        }
    }

    pub struct Gles2Pipeline {
        lib: Library,
        gl: GlFns,
        proc_addr: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
        gpu_vendor: String,
        gpu_renderer: String,
        gpu_version: String,
        init_timing: GlesInitTiming,
        // UI full-canvas pipeline (3-slot texture ring matches triple-buffered KMSDRM/Mali-G52)
        tex_ids: [c_uint; 3],
        tex_idx: Cell<usize>,
        last_ui_idx: Cell<usize>,
        program: c_uint,
        loc_pos: c_int,
        loc_uv: c_int,
        loc_tex: c_int,
        loc_bcsh: c_int,
        loc_tint: c_int,
        width: i32,
        height: i32,
        win_w: i32,
        win_h: i32,
        // Ping-pong native game textures (avoids Mali-G52 single-texture upload stalls)
        // + lazily compiled GPU shader pipeline
        game_tex_ids: [c_uint; 2],
        game_tex_idx: usize,
        game_tex_dims: [(i32, i32); 2],
        game_shader: Option<GameShader>,
        // Alpha-blended bezel & overlay pipeline (lazily compiled)
        overlay_shader: Option<OverlayShader>,
        dynamic_bg_shader: Option<DynamicBgShader>,
        /// Tracks whether the most recently uploaded UI canvas texture (`tex_ids[tex_idx ^ 1]`)
        /// contains valid ARGB pixels that can be recomposited over an advancing dynamic bg
        /// shader without re-running CPU `render_frame` or re-uploading 3 MB via `tex_sub_image_2d`.
        ui_tex_valid: Cell<bool>,
        bezel_tex_id: c_uint,
        bezel_w: i32,
        bezel_h: i32,
        bezel_clear_rect: Option<(usize, usize, usize, usize)>,
        has_bezel: bool,
        overlay_tex_id: c_uint,
        overlay_w: i32,
        overlay_h: i32,
        has_overlay: bool,
        // Optional FBO passes (lazily initialized on first in-game use)
        ghost_pass: Option<GhostPass>,
        ghost_attempted: bool,
        glow_pass: Option<GlowPass>,
        glow_attempted: bool,
        four_pass: Option<FourPass>,
        four_pass_attempted: bool,
    }

    impl Gles2Pipeline {
        pub unsafe fn new(
            width: i32,
            height: i32,
            win_w: i32,
            win_h: i32,
            active_gles_major: u32,
            proc_addr: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
        ) -> Result<Self, String> {
            let t_total = std::time::Instant::now();
            let t_dl = std::time::Instant::now();
            let lib = Library::new("libGLESv2.so.2")
                .or_else(|_| Library::new("libGLESv2.so"))
                .map_err(|e| format!("failed to load libGLESv2.so.2: {e}"))?;

            type GlGetStringFn = unsafe extern "C" fn(c_uint) -> *const c_char;
            type GlGetAttribLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
            type GlGetUniformLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;

            let mut gpu_vendor = String::from("?");
            let mut gpu_renderer = String::from("?");
            let mut gpu_version = String::from("?");
            if let Ok(get_str) = lib.get::<GlGetStringFn>(b"glGetString\0") {
                let v = get_str(GL_VENDOR);
                let r = get_str(GL_RENDERER);
                let ver = get_str(GL_VERSION);
                if !v.is_null() {
                    gpu_vendor = CStr::from_ptr(v).to_string_lossy().into_owned();
                }
                if !r.is_null() {
                    gpu_renderer = CStr::from_ptr(r).to_string_lossy().into_owned();
                }
                if !ver.is_null() {
                    gpu_version = CStr::from_ptr(ver).to_string_lossy().into_owned();
                }
                eprintln!(
                    "FluxUI GPU: {gpu_vendor} / {gpu_renderer} | GL_VERSION={gpu_version} (requested ES {active_gles_major}.0)"
                );
            }

            let mut gl = GlFns::load(&lib)?;
            if active_gles_major >= 3 && gl.bind_vertex_array.is_none() {
                if let Some(gpa) = proc_addr {
                    let p = gpa(b"glBindVertexArray\0".as_ptr() as *const c_char);
                    if !p.is_null() {
                        gl.bind_vertex_array = Some(std::mem::transmute::<
                            *const c_void,
                            GlBindVertexArrayFn,
                        >(p));
                    }
                }
            }
            (gl.viewport)(0, 0, win_w, win_h);
            let dlopen_ms = t_dl.elapsed().as_millis() as u64;

            // Boot-critical path: compile ONLY the UI fullscreen shader; all in-game
            // shader programs (GameShader, OverlayShader, GhostPass, GlowPass, FourPass)
            // and the procedural paper-grain texture are lazily initialized on first use.
            let t_ui_shader = std::time::Instant::now();
            let get_attrib: Symbol<GlGetAttribLocFn> =
                lib.get(b"glGetAttribLocation\0").map_err(|e| e.to_string())?;
            let get_unif: Symbol<GlGetUniformLocFn> =
                lib.get(b"glGetUniformLocation\0").map_err(|e| e.to_string())?;

            let (program, ui_shader_cached) = load_or_compile_cached_program(
                &lib,
                &gl,
                proc_addr,
                &gpu_vendor,
                &gpu_renderer,
                &gpu_version,
                VERTEX_SHADER_SRC,
                UI_FRAGMENT_SHADER_SRC,
                "ui_shader_v1.bin",
            )?;
            let loc_pos = get_attrib(program, b"a_pos\0".as_ptr() as *const c_char);
            let loc_uv = get_attrib(program, b"a_uv\0".as_ptr() as *const c_char);
            let loc_tex = get_unif(program, b"u_tex\0".as_ptr() as *const c_char);
            let loc_bcsh = get_unif(program, b"u_bcsh\0".as_ptr() as *const c_char);
            let loc_tint = get_unif(program, b"u_color_tint\0".as_ptr() as *const c_char);
            let ui_shader_ms = t_ui_shader.elapsed().as_millis() as u64;

            let t_ui_tex = std::time::Instant::now();
            let mut tex_ids = [0 as c_uint; 7];
            (gl.gen_textures)(7, tex_ids.as_mut_ptr());
            let [
                ui_tex_0,
                ui_tex_1,
                ui_tex_2,
                game_tex_0,
                game_tex_1,
                bezel_tex_id,
                overlay_tex_id,
            ] = tex_ids;

            // 3-slot UI texture ring (avoids Mali-G52 triple-buffer upload stalls)
            for &tid in &[ui_tex_0, ui_tex_1, ui_tex_2] {
                (gl.bind_texture)(GL_TEXTURE_2D, tid);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
                (gl.tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as c_int,
                    width,
                    height,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    ptr::null(),
                );
            }

            // Ping-pong native game textures
            for &tid in &[game_tex_0, game_tex_1] {
                (gl.bind_texture)(GL_TEXTURE_2D, tid);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            }

            // Bezel & overlay textures
            for &tid in &[bezel_tex_id, overlay_tex_id] {
                (gl.bind_texture)(GL_TEXTURE_2D, tid);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            }
            let ui_tex_ms = t_ui_tex.elapsed().as_millis() as u64;
            let _ = t_total;

            Ok(Self {
                lib,
                gl,
                proc_addr,
                gpu_vendor,
                gpu_renderer,
                gpu_version,
                init_timing: GlesInitTiming {
                    dlopen_ms,
                    ui_shader_ms,
                    ui_shader_cached,
                    ui_tex_ms,
                },
                tex_ids: [ui_tex_0, ui_tex_1, ui_tex_2],
                tex_idx: Cell::new(0),
                last_ui_idx: Cell::new(0),
                program,
                loc_pos,
                loc_uv,
                loc_tex,
                loc_bcsh,
                loc_tint,
                width,
                height,
                win_w,
                win_h,
                game_tex_ids: [game_tex_0, game_tex_1],
                game_tex_idx: 0,
                game_tex_dims: [(0, 0), (0, 0)],
                game_shader: None,
                overlay_shader: None,
                dynamic_bg_shader: None,
                ui_tex_valid: Cell::new(false),
                bezel_tex_id,
                bezel_w: 0,
                bezel_h: 0,
                bezel_clear_rect: None,
                has_bezel: false,
                overlay_tex_id,
                overlay_w: 0,
                overlay_h: 0,
                has_overlay: false,
                ghost_pass: None,
                ghost_attempted: false,
                glow_pass: None,
                glow_attempted: false,
                four_pass: None,
                four_pass_attempted: false,
            })
        }

        pub fn init_timing(&self) -> GlesInitTiming {
            self.init_timing
        }

        unsafe fn ensure_game_shader(&mut self) -> Result<(), String> {
            if self.game_shader.is_none() {
                let t0 = std::time::Instant::now();
                let (shader, cached) = GameShader::new(
                    &self.lib,
                    &self.gl,
                    self.proc_addr,
                    &self.gpu_vendor,
                    &self.gpu_renderer,
                    &self.gpu_version,
                )?;
                eprintln!(
                    "FluxUI GPU: lazy GameShader loaded in {}ms (cache={})",
                    t0.elapsed().as_millis(),
                    if cached { "hit" } else { "miss" }
                );
                self.game_shader = Some(shader);
            }
            Ok(())
        }

        unsafe fn ensure_overlay_shader(&mut self) -> Result<(), String> {
            if self.overlay_shader.is_none() {
                let t0 = std::time::Instant::now();
                let (shader, cached) = OverlayShader::new(
                    &self.lib,
                    &self.gl,
                    self.proc_addr,
                    &self.gpu_vendor,
                    &self.gpu_renderer,
                    &self.gpu_version,
                )?;
                eprintln!(
                    "FluxUI GPU: lazy OverlayShader loaded in {}ms (cache={})",
                    t0.elapsed().as_millis(),
                    if cached { "hit" } else { "miss" }
                );
                self.overlay_shader = Some(shader);
            }
            Ok(())
        }

        unsafe fn ensure_dynamic_bg_shader(&mut self) -> Result<(), String> {
            if self.dynamic_bg_shader.is_none() {
                let t0 = std::time::Instant::now();
                let (shader, cached) = DynamicBgShader::new(
                    &self.lib,
                    &self.gl,
                    self.proc_addr,
                    &self.gpu_vendor,
                    &self.gpu_renderer,
                    &self.gpu_version,
                )?;
                eprintln!(
                    "FluxUI GPU: lazy DynamicBgShader loaded in {}ms (cache={})",
                    t0.elapsed().as_millis(),
                    if cached { "hit" } else { "miss" }
                );
                self.dynamic_bg_shader = Some(shader);
            }
            Ok(())
        }

        unsafe fn ensure_ghost_pass(&mut self) {
            if self.ghost_attempted {
                return;
            }
            self.ghost_attempted = true;
            let t0 = std::time::Instant::now();
            match GhostPass::new(
                &self.lib,
                &self.gl,
                self.proc_addr,
                &self.gpu_vendor,
                &self.gpu_renderer,
                &self.gpu_version,
            ) {
                Ok((p, cached)) => {
                    eprintln!(
                        "FluxUI GPU: lazy GhostPass loaded in {}ms (cache={})",
                        t0.elapsed().as_millis(),
                        if cached { "hit" } else { "miss" }
                    );
                    self.ghost_pass = Some(p);
                }
                Err(e) => {
                    eprintln!("FluxUI GPU: GhostPass init disabled ({e})");
                }
            }
        }

        unsafe fn ensure_glow_pass(&mut self) {
            if self.glow_attempted {
                return;
            }
            self.glow_attempted = true;
            let t0 = std::time::Instant::now();
            match GlowPass::new(
                &self.lib,
                &self.gl,
                self.proc_addr,
                &self.gpu_vendor,
                &self.gpu_renderer,
                &self.gpu_version,
            ) {
                Ok((p, cached)) => {
                    eprintln!(
                        "FluxUI GPU: lazy GlowPass loaded in {}ms (cache={})",
                        t0.elapsed().as_millis(),
                        if cached { "hit" } else { "miss" }
                    );
                    self.glow_pass = Some(p);
                }
                Err(e) => {
                    eprintln!("FluxUI GPU: GlowPass init disabled ({e})");
                }
            }
        }

        unsafe fn ensure_four_pass(&mut self) {
            if self.four_pass_attempted {
                return;
            }
            self.four_pass_attempted = true;
            let t0 = std::time::Instant::now();
            match FourPass::new(&self.lib, &self.gl) {
                Ok(p) => {
                    eprintln!(
                        "FluxUI GPU: lazy FourPass compiled in {}ms",
                        t0.elapsed().as_millis()
                    );
                    self.four_pass = Some(p);
                }
                Err(e) => {
                    eprintln!("FluxUI GPU: FourPass init disabled ({e})");
                }
            }
        }

        /// Restore a clean GLES baseline after a `HW_RENDER` core's `retro_run()` or
        /// `context_reset()` so host shaders, textures, and vertex attributes are never poisoned.
        pub unsafe fn reset_gl_state(&self) {
            if let Some(f) = self.gl.bind_vertex_array {
                f(0);
            }
            if let Some(f) = self.gl.bind_buffer {
                f(GL_ARRAY_BUFFER, 0);
                f(GL_ELEMENT_ARRAY_BUFFER, 0);
            }
            (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
            (self.gl.disable)(GL_DEPTH_TEST);
            (self.gl.disable)(GL_STENCIL_TEST);
            (self.gl.disable)(GL_CULL_FACE);
            (self.gl.disable)(GL_SCISSOR_TEST);
            (self.gl.disable)(GL_BLEND);
            (self.gl.color_mask)(1, 1, 1, 1);
            if let Some(f) = self.gl.blend_equation {
                f(GL_FUNC_ADD);
            }
            if let Some(f) = self.gl.pixel_storei {
                f(GL_UNPACK_ALIGNMENT, 4);
            }
            (self.gl.active_texture)(GL_TEXTURE0);
        }

        /// Same as `draw_argb`, returning `(clear_ms, prog_ms, tex_ms, quad_ms)` for cold-boot
        /// handoff profiling and using direct `glTexImage2D` upload on the first UI texture
        /// to bypass Mali-G52 `NULL`-allocated `glTexSubImage2D` first-upload stalls.
        pub unsafe fn draw_argb_timed(
            &self,
            argb: &[u32],
            color: DisplayColorUniforms,
        ) -> Result<(u64, u64, u64, u64, u64, u64), String> {
            if argb.len() < (self.width * self.height) as usize {
                return Err("framebuffer smaller than texture dimensions".into());
            }

            let t0 = std::time::Instant::now();
            self.reset_gl_state();
            (self.gl.viewport)(0, 0, self.win_w, self.win_h);
            (self.gl.clear_color)(0.05, 0.07, 0.10, 1.0);
            (self.gl.clear)(GL_COLOR_BUFFER_BIT);
            let t1 = std::time::Instant::now();

            (self.gl.use_program)(self.program);
            let t2 = std::time::Instant::now();

            (self.gl.active_texture)(GL_TEXTURE0);
            let idx = self.tex_idx.get();
            self.tex_idx.set((idx + 1) % 3);
            self.last_ui_idx.set(idx);
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.tex_ids[idx]);
            let t_bind = std::time::Instant::now();

            (self.gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as c_int,
                self.width,
                self.height,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                argb.as_ptr() as *const c_void,
            );
            let t3 = std::time::Instant::now();

            if self.loc_tex >= 0 {
                (self.gl.uniform_1i)(self.loc_tex, 0);
            }
            set_bcsh_tint_raw(&self.gl, self.loc_bcsh, self.loc_tint, color);
            draw_quad_raw(&self.gl, self.loc_pos, self.loc_uv, &FULLSCREEN_VERTS);
            let t4 = std::time::Instant::now();

            Ok((
                t1.duration_since(t0).as_millis() as u64,
                t2.duration_since(t1).as_millis() as u64,
                t3.duration_since(t2).as_millis() as u64,
                t4.duration_since(t3).as_millis() as u64,
                t_bind.duration_since(t2).as_micros() as u64,
                t3.duration_since(t_bind).as_micros() as u64,
            ))
        }

        pub unsafe fn draw_argb(
            &self,
            argb: &[u32],
            color: DisplayColorUniforms,
        ) -> Result<(), String> {
            if argb.len() < (self.width * self.height) as usize {
                return Err("framebuffer smaller than texture dimensions".into());
            }

            self.reset_gl_state();
            (self.gl.viewport)(0, 0, self.win_w, self.win_h);
            (self.gl.clear_color)(0.05, 0.07, 0.10, 1.0);
            (self.gl.clear)(GL_COLOR_BUFFER_BIT);

            (self.gl.use_program)(self.program);
            (self.gl.active_texture)(GL_TEXTURE0);
            let idx = self.tex_idx.get();
            self.tex_idx.set((idx + 1) % 3);
            self.last_ui_idx.set(idx);
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.tex_ids[idx]);
            (self.gl.tex_sub_image_2d)(
                GL_TEXTURE_2D,
                0,
                0,
                0,
                self.width,
                self.height,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                argb.as_ptr() as *const c_void,
            );
            self.ui_tex_valid.set(true);
            if self.loc_tex >= 0 {
                (self.gl.uniform_1i)(self.loc_tex, 0);
            }
            set_bcsh_tint_raw(&self.gl, self.loc_bcsh, self.loc_tint, color);
            draw_quad_raw(&self.gl, self.loc_pos, self.loc_uv, &FULLSCREEN_VERTS);
            Ok(())
        }

        /// Draw a procedural dynamic background shader quad followed by the UI ARGB canvas
        /// alpha-composited on top via `OverlayShader`. Delegates to `draw_argb` when inactive.
        /// When `reupload_ui` is `false` and a valid UI texture is already in VRAM, skips
        /// `glTexSubImage2D` and recomposites the cached UI texture over the updated shader.
        pub unsafe fn draw_argb_with_dynamic_bg(
            &mut self,
            argb: &[u32],
            color: DisplayColorUniforms,
            bg: crate::sdl2::dynamic_bg::DynamicBgUniforms,
            reupload_ui: bool,
        ) -> Result<(), String> {
            if !bg.is_active() {
                return self.draw_argb(argb, color);
            }
            let need_upload = reupload_ui || !self.ui_tex_valid.get();
            if need_upload && argb.len() < (self.width * self.height) as usize {
                return Err("framebuffer smaller than texture dimensions".into());
            }

            self.ensure_dynamic_bg_shader()?;
            self.ensure_overlay_shader()?;

            self.reset_gl_state();

            // Pass 1: Render procedural dynamic background into downsampled offscreen FBO
            // (`256x192` for soft presets, `512x384` for grid/CRT) to cut Mali-G52 fragment
            // load 4x-16x, then upscale onto FBO 0 via `GL_LINEAR`.
            let (fbo_w, fbo_h) = dynamic_bg_fbo_dimensions(bg.preset);
            let dbg = self
                .dynamic_bg_shader
                .as_mut()
                .expect("dynamic bg shader initialized");
            let use_fbo = dbg.ensure_fbo_size(&self.gl, fbo_w, fbo_h);
            if use_fbo {
                (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, dbg.fbo);
                (self.gl.viewport)(0, 0, fbo_w, fbo_h);
                (self.gl.clear_color)(0.0, 0.0, 0.0, 1.0);
                (self.gl.clear)(GL_COLOR_BUFFER_BIT);
            } else {
                (self.gl.viewport)(0, 0, self.win_w, self.win_h);
            }

            (self.gl.use_program)(dbg.program);
            if dbg.loc_preset >= 0 {
                (self.gl.uniform_1i)(dbg.loc_preset, bg.preset);
            }
            if dbg.loc_time >= 0 {
                (self.gl.uniform_1f)(dbg.loc_time, bg.time_secs);
            }
            if dbg.loc_intensity >= 0 {
                (self.gl.uniform_1f)(dbg.loc_intensity, bg.intensity);
            }
            if dbg.loc_color_a >= 0 {
                let dim_keep = (1.0 - bg.dim).clamp(0.05, 1.0);
                (self.gl.uniform_4f)(
                    dbg.loc_color_a,
                    bg.color_a[0],
                    bg.color_a[1],
                    bg.color_a[2],
                    dim_keep,
                );
            }
            if dbg.loc_color_b >= 0 {
                (self.gl.uniform_4f)(
                    dbg.loc_color_b,
                    bg.color_b[0],
                    bg.color_b[1],
                    bg.color_b[2],
                    1.0,
                );
            }
            if dbg.loc_accent >= 0 {
                (self.gl.uniform_4f)(
                    dbg.loc_accent,
                    bg.accent[0],
                    bg.accent[1],
                    bg.accent[2],
                    1.0,
                );
            }
            set_bcsh_tint_raw(&self.gl, dbg.loc_bcsh, dbg.loc_tint, color);
            draw_quad_raw(&self.gl, dbg.loc_pos, dbg.loc_uv, &FULLSCREEN_VERTS);

            // Upload (when dirty) into the next slot of the 3-texture UI ring.
            let active_ui_tex = if need_upload {
                let idx = self.tex_idx.get();
                self.tex_idx.set((idx + 1) % 3);
                self.last_ui_idx.set(idx);
                let tid = self.tex_ids[idx];
                (self.gl.active_texture)(GL_TEXTURE1);
                (self.gl.bind_texture)(GL_TEXTURE_2D, tid);
                (self.gl.tex_sub_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    0,
                    0,
                    self.width,
                    self.height,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    argb.as_ptr() as *const c_void,
                );
                self.ui_tex_valid.set(true);
                tid
            } else {
                let tid = self.tex_ids[self.last_ui_idx.get()];
                (self.gl.active_texture)(GL_TEXTURE1);
                (self.gl.bind_texture)(GL_TEXTURE_2D, tid);
                tid
            };

            if use_fbo {
                // Single opaque full-screen composite pass on FBO 0 (no GL_BLEND read-modify-write).
                (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
                (self.gl.viewport)(0, 0, self.win_w, self.win_h);
                (self.gl.clear_color)(0.0, 0.0, 0.0, 1.0);
                (self.gl.clear)(GL_COLOR_BUFFER_BIT);
                (self.gl.disable)(GL_BLEND);
                (self.gl.active_texture)(GL_TEXTURE0);
                (self.gl.bind_texture)(GL_TEXTURE_2D, dbg.fbo_tex);
                (self.gl.active_texture)(GL_TEXTURE1);
                (self.gl.bind_texture)(GL_TEXTURE_2D, active_ui_tex);
                (self.gl.use_program)(dbg.comp_program);
                if dbg.comp_loc_bg_tex >= 0 {
                    (self.gl.uniform_1i)(dbg.comp_loc_bg_tex, 0);
                }
                if dbg.comp_loc_ui_tex >= 0 {
                    (self.gl.uniform_1i)(dbg.comp_loc_ui_tex, 1);
                }
                set_bcsh_tint_raw(&self.gl, dbg.comp_loc_bcsh, dbg.comp_loc_tint, color);
                draw_quad_raw(&self.gl, dbg.comp_loc_pos, dbg.comp_loc_uv, &FULLSCREEN_VERTS);
                (self.gl.active_texture)(GL_TEXTURE0);
            } else {
                // Fallback when offscreen FBO is unavailable: blend UI overlay over FBO 0.
                (self.gl.active_texture)(GL_TEXTURE0);
                (self.gl.bind_texture)(GL_TEXTURE_2D, active_ui_tex);
                let ov = self
                    .overlay_shader
                    .as_ref()
                    .expect("overlay shader initialized");
                (self.gl.enable)(GL_BLEND);
                (self.gl.blend_func)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
                (self.gl.use_program)(ov.program);
                if ov.loc_tex >= 0 {
                    (self.gl.uniform_1i)(ov.loc_tex, 0);
                }
                set_bcsh_tint_raw(&self.gl, ov.loc_bcsh, ov.loc_tint, color);
                draw_quad_raw(&self.gl, ov.loc_pos, ov.loc_uv, &FULLSCREEN_VERTS);
                (self.gl.disable)(GL_BLEND);
            }
            Ok(())
        }

        /// Returns `true` when GLES2 `glBlendColor` is available so boot handoff crossfade
        /// can blend two pre-uploaded textures on the GPU without per-frame CPU pixel blending
        /// or per-frame 3 MB texture uploads.
        pub fn supports_gpu_crossfade(&self) -> bool {
            self.gl.blend_color.is_some()
        }

        /// Pre-upload the static `from` (boot splash) ARGB8888 texture into `tex_ids[0]`
        /// right after SDL/GLES opens, overlapping Mali-G52's ~90ms first-upload cost with
        /// background canvas/state initialization before the first UI frame is ready.
        pub unsafe fn upload_crossfade_from(&self, from: &[u32]) -> Result<(), String> {
            let min_len = (self.width * self.height) as usize;
            if from.len() < min_len {
                return Err("crossfade from framebuffer smaller than texture dimensions".into());
            }
            self.reset_gl_state();
            (self.gl.active_texture)(GL_TEXTURE0);
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.tex_ids[0]);
            (self.gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as c_int,
                self.width,
                self.height,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                from.as_ptr() as *const c_void,
            );
            Ok(())
        }

        /// Upload the static `from` (boot splash) and `to` (first FluxUI frame) ARGB8888
        /// textures into the existing ping-pong UI textures (`tex_ids[0]` and `tex_ids[1]`).
        /// When `skip_from` is true, `tex_ids[0]` is already populated by `upload_crossfade_from`.
        /// Returns `(from_ms, to_ms)` upload durations.
        pub unsafe fn upload_crossfade_textures_timed(
            &self,
            from: &[u32],
            to: &[u32],
            skip_from: bool,
        ) -> Result<(u64, u64), String> {
            let min_len = (self.width * self.height) as usize;
            if from.len() < min_len || to.len() < min_len {
                return Err("crossfade framebuffer smaller than texture dimensions".into());
            }
            self.reset_gl_state();
            (self.gl.active_texture)(GL_TEXTURE0);
            let from_ms = if skip_from {
                0
            } else {
                let t0 = std::time::Instant::now();
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.tex_ids[0]);
                (self.gl.tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as c_int,
                    self.width,
                    self.height,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    from.as_ptr() as *const c_void,
                );
                t0.elapsed().as_millis() as u64
            };
            let t1 = std::time::Instant::now();
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.tex_ids[1]);
            (self.gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as c_int,
                self.width,
                self.height,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                to.as_ptr() as *const c_void,
            );
            let to_ms = t1.elapsed().as_millis() as u64;
            self.tex_idx.set(2);
            self.last_ui_idx.set(1);
            self.ui_tex_valid.set(true);
            Ok((from_ms, to_ms))
        }

        /// Render one GPU crossfade step between `tex_ids[0]` (`from`) and `tex_ids[1]` (`to`)
        /// at blend factor `alpha` in `[0.0, 1.0]`, reusing the already-cached UI shader program
        /// (`UI_FRAGMENT_SHADER_SRC`) plus GLES2 `glBlendColor(0, 0, 0, alpha)` with
        /// `GL_CONSTANT_ALPHA` / `GL_ONE_MINUS_CONSTANT_ALPHA`.
        pub unsafe fn draw_crossfade_step(&self, alpha: f32, color: DisplayColorUniforms) {
            let a = alpha.clamp(0.0, 1.0);
            self.reset_gl_state();
            (self.gl.viewport)(0, 0, self.win_w, self.win_h);
            (self.gl.clear_color)(0.0, 0.0, 0.0, 1.0);
            (self.gl.clear)(GL_COLOR_BUFFER_BIT);

            (self.gl.use_program)(self.program);
            (self.gl.active_texture)(GL_TEXTURE0);
            if self.loc_tex >= 0 {
                (self.gl.uniform_1i)(self.loc_tex, 0);
            }
            set_bcsh_tint_raw(&self.gl, self.loc_bcsh, self.loc_tint, color);

            if a < 0.999 {
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.tex_ids[0]);
                draw_quad_raw(&self.gl, self.loc_pos, self.loc_uv, &FULLSCREEN_VERTS);
            }
            if a > 0.001 {
                let blending = a < 0.999;
                if blending {
                    if let Some(blend_color) = self.gl.blend_color {
                        (self.gl.enable)(GL_BLEND);
                        blend_color(0.0, 0.0, 0.0, a);
                        (self.gl.blend_func)(GL_CONSTANT_ALPHA, GL_ONE_MINUS_CONSTANT_ALPHA);
                    }
                }
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.tex_ids[1]);
                draw_quad_raw(&self.gl, self.loc_pos, self.loc_uv, &FULLSCREEN_VERTS);
                if blending {
                    (self.gl.disable)(GL_BLEND);
                    (self.gl.blend_func)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
                }
            }
        }

        /// Render one GPU crossfade step between `tex_ids[0]` (`from`, opaque bootlogo/bootanim)
        /// and `tex_ids[1]` (`to`, UI canvas composited over the live procedural dynamic bg shader)
        /// at blend factor `alpha` in `[0.0, 1.0]`. Delegates to `draw_crossfade_step` when the
        /// dynamic bg is inactive or `alpha <= 0.001`.
        pub unsafe fn draw_crossfade_step_with_dynamic_bg(
            &mut self,
            alpha: f32,
            color: DisplayColorUniforms,
            bg: crate::sdl2::dynamic_bg::DynamicBgUniforms,
        ) -> Result<(), String> {
            let a = alpha.clamp(0.0, 1.0);
            if !bg.is_active() || a <= 0.001 {
                self.draw_crossfade_step(a, color);
                return Ok(());
            }

            self.ensure_dynamic_bg_shader()?;
            let (fbo_w, fbo_h) = dynamic_bg_fbo_dimensions(bg.preset);
            let use_fbo = self
                .dynamic_bg_shader
                .as_mut()
                .expect("dynamic bg shader initialized")
                .ensure_fbo_size(&self.gl, fbo_w, fbo_h);
            if !use_fbo {
                self.draw_crossfade_step(a, color);
                return Ok(());
            }

            self.reset_gl_state();
            let dbg = self
                .dynamic_bg_shader
                .as_ref()
                .expect("dynamic bg shader initialized");

            // Pass 1: Render live procedural dynamic background into its offscreen FBO.
            (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, dbg.fbo);
            (self.gl.viewport)(0, 0, fbo_w, fbo_h);
            (self.gl.clear_color)(0.0, 0.0, 0.0, 1.0);
            (self.gl.clear)(GL_COLOR_BUFFER_BIT);
            (self.gl.use_program)(dbg.program);
            if dbg.loc_preset >= 0 {
                (self.gl.uniform_1i)(dbg.loc_preset, bg.preset);
            }
            if dbg.loc_time >= 0 {
                (self.gl.uniform_1f)(dbg.loc_time, bg.time_secs);
            }
            if dbg.loc_intensity >= 0 {
                (self.gl.uniform_1f)(dbg.loc_intensity, bg.intensity);
            }
            if dbg.loc_color_a >= 0 {
                let dim_keep = (1.0 - bg.dim).clamp(0.05, 1.0);
                (self.gl.uniform_4f)(
                    dbg.loc_color_a,
                    bg.color_a[0],
                    bg.color_a[1],
                    bg.color_a[2],
                    dim_keep,
                );
            }
            if dbg.loc_color_b >= 0 {
                (self.gl.uniform_4f)(
                    dbg.loc_color_b,
                    bg.color_b[0],
                    bg.color_b[1],
                    bg.color_b[2],
                    1.0,
                );
            }
            if dbg.loc_accent >= 0 {
                (self.gl.uniform_4f)(
                    dbg.loc_accent,
                    bg.accent[0],
                    bg.accent[1],
                    bg.accent[2],
                    1.0,
                );
            }
            set_bcsh_tint_raw(&self.gl, dbg.loc_bcsh, dbg.loc_tint, color);
            draw_quad_raw(&self.gl, dbg.loc_pos, dbg.loc_uv, &FULLSCREEN_VERTS);

            // Pass 2: Composite onto FBO 0: draw `from` (bootlogo) opaque when `a < 0.999`,
            // then blend the composited (dynamic bg + UI `tex_ids[1]`) quad on top via
            // `GL_CONSTANT_ALPHA`.
            (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
            (self.gl.viewport)(0, 0, self.win_w, self.win_h);
            (self.gl.clear_color)(0.0, 0.0, 0.0, 1.0);
            (self.gl.clear)(GL_COLOR_BUFFER_BIT);

            let blending = a < 0.999;
            if blending {
                (self.gl.disable)(GL_BLEND);
                (self.gl.use_program)(self.program);
                (self.gl.active_texture)(GL_TEXTURE0);
                if self.loc_tex >= 0 {
                    (self.gl.uniform_1i)(self.loc_tex, 0);
                }
                set_bcsh_tint_raw(&self.gl, self.loc_bcsh, self.loc_tint, color);
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.tex_ids[0]);
                draw_quad_raw(&self.gl, self.loc_pos, self.loc_uv, &FULLSCREEN_VERTS);

                if let Some(blend_color) = self.gl.blend_color {
                    (self.gl.enable)(GL_BLEND);
                    blend_color(0.0, 0.0, 0.0, a);
                    (self.gl.blend_func)(GL_CONSTANT_ALPHA, GL_ONE_MINUS_CONSTANT_ALPHA);
                }
            } else {
                (self.gl.disable)(GL_BLEND);
            }

            (self.gl.active_texture)(GL_TEXTURE0);
            (self.gl.bind_texture)(GL_TEXTURE_2D, dbg.fbo_tex);
            (self.gl.active_texture)(GL_TEXTURE1);
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.tex_ids[1]);
            (self.gl.use_program)(dbg.comp_program);
            if dbg.comp_loc_bg_tex >= 0 {
                (self.gl.uniform_1i)(dbg.comp_loc_bg_tex, 0);
            }
            if dbg.comp_loc_ui_tex >= 0 {
                (self.gl.uniform_1i)(dbg.comp_loc_ui_tex, 1);
            }
            set_bcsh_tint_raw(&self.gl, dbg.comp_loc_bcsh, dbg.comp_loc_tint, color);
            draw_quad_raw(&self.gl, dbg.comp_loc_pos, dbg.comp_loc_uv, &FULLSCREEN_VERTS);

            if blending {
                (self.gl.disable)(GL_BLEND);
                (self.gl.blend_func)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
            }
            (self.gl.active_texture)(GL_TEXTURE0);
            Ok(())
        }

        pub unsafe fn upload_bezel(
            &mut self,
            pixels: &[u32],
            w: i32,
            h: i32,
        ) -> Result<(), String> {
            if w <= 0 || h <= 0 || pixels.len() < (w * h) as usize {
                self.has_bezel = false;
                self.bezel_clear_rect = None;
                flux_libretro::set_active_bezel_hole(None);
                return Ok(());
            }
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.bezel_tex_id);
            if self.bezel_w != w || self.bezel_h != h {
                (self.gl.tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as c_int,
                    w,
                    h,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    pixels.as_ptr() as *const c_void,
                );
                self.bezel_w = w;
                self.bezel_h = h;
            } else {
                (self.gl.tex_sub_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    0,
                    0,
                    w,
                    h,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    pixels.as_ptr() as *const c_void,
                );
            }
            let hole =
                flux_libretro::detect_bezel_transparent_hole(pixels, w as usize, h as usize);
            flux_libretro::set_active_bezel_hole(hole);
            self.bezel_clear_rect =
                compute_bezel_transparent_interior(pixels, w as usize, h as usize);
            self.has_bezel = true;
            Ok(())
        }

        pub fn clear_bezel(&mut self) {
            self.has_bezel = false;
            self.bezel_clear_rect = None;
            flux_libretro::set_active_bezel_hole(None);
        }

        unsafe fn draw_bezel_quads(&self, ov: &OverlayShader, dst_w: usize, dst_h: usize) {
            if let Some(clear) = self.bezel_clear_rect.and_then(|c| {
                scale_clear_rect_inward(
                    c,
                    self.bezel_w.max(0) as usize,
                    self.bezel_h.max(0) as usize,
                    dst_w,
                    dst_h,
                )
            }) {
                for strip in subtract_rect_strips((0, 0, dst_w, dst_h), clear)
                    .into_iter()
                    .flatten()
                {
                    let quad = subrect_fullscreen_quad(strip, dst_w, dst_h);
                    draw_quad_raw(&self.gl, ov.loc_pos, ov.loc_uv, &quad);
                }
            } else {
                draw_quad_raw(&self.gl, ov.loc_pos, ov.loc_uv, &FULLSCREEN_VERTS);
            }
        }

        pub unsafe fn upload_overlay(
            &mut self,
            pixels: &[u32],
            w: i32,
            h: i32,
        ) -> Result<(), String> {
            if w <= 0 || h <= 0 || pixels.len() < (w * h) as usize {
                self.has_overlay = false;
                return Ok(());
            }
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.overlay_tex_id);
            if self.overlay_w != w || self.overlay_h != h {
                (self.gl.tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as c_int,
                    w,
                    h,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    pixels.as_ptr() as *const c_void,
                );
                self.overlay_w = w;
                self.overlay_h = h;
            } else {
                (self.gl.tex_sub_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    0,
                    0,
                    w,
                    h,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    pixels.as_ptr() as *const c_void,
                );
            }
            self.has_overlay = true;
            Ok(())
        }

        #[allow(clippy::too_many_arguments)]
        pub unsafe fn draw_game_frame(
            &mut self,
            src_pixels: &[u32],
            src_w: usize,
            src_h: usize,
            aspect_ratio: f32,
            aspect_mode: AspectMode,
            filter: VideoFilter,
            frame_blend: FrameBlend,
            lcd_response: LcdResponse,
            reset_blend: bool,
            draw_bezel: bool,
            reflective_bezel: bool,
            draw_overlay: bool,
            color: DisplayColorUniforms,
        ) -> Result<(), String> {
            self.draw_game_frame_with_bg(
                src_pixels,
                src_w,
                src_h,
                aspect_ratio,
                aspect_mode,
                filter,
                frame_blend,
                lcd_response,
                reset_blend,
                draw_bezel,
                reflective_bezel,
                draw_overlay,
                color,
                0xFF00_0000,
            )
        }

        #[allow(clippy::too_many_arguments)]
        pub unsafe fn draw_game_frame_with_bg(
            &mut self,
            src_pixels: &[u32],
            src_w: usize,
            src_h: usize,
            aspect_ratio: f32,
            aspect_mode: AspectMode,
            filter: VideoFilter,
            frame_blend: FrameBlend,
            lcd_response: LcdResponse,
            reset_blend: bool,
            draw_bezel: bool,
            reflective_bezel: bool,
            draw_overlay: bool,
            color: DisplayColorUniforms,
            bg_argb: u32,
        ) -> Result<(), String> {
            let dst_w = self.win_w.max(1) as usize;
            let dst_h = self.win_h.max(1) as usize;
            let mut active_tex: Option<c_uint> = None;
            let mut active_rect: Option<(usize, usize, usize, usize)> = None;
            let mut sw_i32: i32 = 0;
            let mut sh_i32: i32 = 0;
            let mut glow_ready = false;
            let mut four_pass_tex: Option<c_uint> = None;

            // Phase A: Execute ALL off-screen FBO passes (GhostPass, GlowPass blur,
            // FourPass fused color pass) BEFORE binding/clearing FBO 0. On Mali-G52 TBDR
            // this guarantees FBO 0 is resolved in a single uninterrupted render pass
            // with zero mid-frame tile-store/tile-load round-trips to DRAM.
            if src_w > 0 && src_h > 0 && src_pixels.len() >= src_w * src_h {
                let sw = src_w as i32;
                let sh = src_h as i32;
                sw_i32 = sw;
                sh_i32 = sh;

                let gidx = self.game_tex_idx;
                self.game_tex_idx = gidx ^ 1;
                let game_tex_id = self.game_tex_ids[gidx];

                (self.gl.active_texture)(GL_TEXTURE0);
                (self.gl.bind_texture)(GL_TEXTURE_2D, game_tex_id);
                if let Some(f) = self.gl.pixel_storei {
                    f(GL_UNPACK_ALIGNMENT, 4);
                }

                if self.game_tex_dims[gidx] != (sw, sh) {
                    (self.gl.tex_image_2d)(
                        GL_TEXTURE_2D,
                        0,
                        GL_RGBA as c_int,
                        sw,
                        sh,
                        0,
                        GL_RGBA,
                        GL_UNSIGNED_BYTE,
                        src_pixels.as_ptr() as *const c_void,
                    );
                    self.game_tex_dims[gidx] = (sw, sh);
                } else {
                    (self.gl.tex_sub_image_2d)(
                        GL_TEXTURE_2D,
                        0,
                        0,
                        0,
                        sw,
                        sh,
                        GL_RGBA,
                        GL_UNSIGNED_BYTE,
                        src_pixels.as_ptr() as *const c_void,
                    );
                }

                // Stage 1: Optional source-resolution GPU frame blending (Mix / Ghosting).
                let blended_tex = if let Some(keep) = frame_blend.keep_factors(lcd_response) {
                    self.ensure_ghost_pass();
                    if let Some(ghost) = self.ghost_pass.as_mut() {
                        ghost
                            .apply(&self.gl, game_tex_id, sw, sh, keep, reset_blend)
                            .unwrap_or(game_tex_id)
                    } else {
                        game_tex_id
                    }
                } else {
                    if let Some(ghost) = self.ghost_pass.as_mut() {
                        ghost.primed = false;
                    }
                    game_tex_id
                };

                let rect = compute_dest_rect(src_w, src_h, aspect_ratio, dst_w, dst_h, aspect_mode);
                active_tex = Some(blended_tex);
                active_rect = Some(rect);

                // Stage 2: Optional downsampled 4-tap bilinear glow blur FBO (prepared off-screen).
                let has_margins =
                    rect.0 > 0 || rect.1 > 0 || rect.2 < dst_w || rect.3 < dst_h;
                if reflective_bezel && has_margins {
                    self.ensure_glow_pass();
                    if let Some(glow) = self.glow_pass.as_mut() {
                        glow_ready = glow.prepare_blur(&self.gl, blended_tex, sw, sh);
                    }
                }

                // Stage 3: Optional FourPass fused off-screen color pass (gba-color + nds-color).
                if filter == VideoFilter::FourPass {
                    self.ensure_four_pass();
                    if let Some(fp) = self.four_pass.as_mut() {
                        four_pass_tex = fp.prepare_offscreen(&self.gl, blended_tex, sw, sh);
                    }
                }
            }

            // Phase B: Bind and clear FBO 0 ONCE, then draw game -> bezel -> glow -> overlay
            // in a single uninterrupted TBDR render pass.
            (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
            (self.gl.viewport)(0, 0, self.win_w, self.win_h);
            (self.gl.disable)(GL_BLEND);
            let bg = apply_bcsh_tint_argb(bg_argb, color);
            (self.gl.clear_color)(bg[0], bg[1], bg[2], 1.0);
            (self.gl.clear)(GL_COLOR_BUFFER_BIT);

            if let (Some(blended_tex), Some(rect)) = (active_tex, active_rect) {
                if let (Some(fp_tex), Some(fp)) = (four_pass_tex, self.four_pass.as_ref()) {
                    fp.draw_final(
                        &self.gl,
                        fp_tex,
                        sw_i32,
                        sh_i32,
                        rect,
                        self.win_w,
                        self.win_h,
                        color,
                    );
                } else {
                    // Ensure GameShader BEFORE binding blended_tex to GL_TEXTURE0 because
                    // GameShader::new binds paper_tex_id during initial upload.
                    self.ensure_game_shader()?;
                    let gs = self.game_shader.as_ref().expect("game shader initialized");

                    let eff_filter = if filter == VideoFilter::FourPass {
                        VideoFilter::Lcd3x
                    } else {
                        filter
                    };
                    let want_linear =
                        matches!(eff_filter, VideoFilter::SharpBilinear | VideoFilter::Scanline);
                    let mode = if want_linear { GL_LINEAR } else { GL_NEAREST };
                    (self.gl.active_texture)(GL_TEXTURE0);
                    (self.gl.bind_texture)(GL_TEXTURE_2D, blended_tex);
                    (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, mode);
                    (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, mode);

                    if eff_filter == VideoFilter::Simpletex {
                        (self.gl.active_texture)(GL_TEXTURE1);
                        (self.gl.bind_texture)(GL_TEXTURE_2D, gs.paper_tex_id);
                    }
                    (self.gl.active_texture)(GL_TEXTURE0);

                    (self.gl.use_program)(gs.program);
                    let verts = dest_rect_to_ndc(rect, dst_w, dst_h);

                    if gs.loc_tex >= 0 {
                        (self.gl.uniform_1i)(gs.loc_tex, 0);
                    }
                    if gs.loc_paper >= 0 {
                        (self.gl.uniform_1i)(gs.loc_paper, 1);
                    }
                    if gs.loc_filter >= 0 {
                        (self.gl.uniform_1i)(gs.loc_filter, filter_to_uniform(eff_filter));
                    }
                    if gs.loc_src_size >= 0 {
                        (self.gl.uniform_2f)(gs.loc_src_size, src_w as f32, src_h as f32);
                    }
                    if gs.loc_dst_size >= 0 {
                        (self.gl.uniform_2f)(
                            gs.loc_dst_size,
                            rect.2.max(1) as f32,
                            rect.3.max(1) as f32,
                        );
                    }
                    set_bcsh_tint_raw(&self.gl, gs.loc_bcsh, gs.loc_tint, color);
                    if gs.loc_handheld_mode >= 0 {
                        (self.gl.uniform_1i)(gs.loc_handheld_mode, color.handheld_mode);
                    }
                    if gs.loc_gb_palette >= 0 {
                        (self.gl.uniform_1i)(gs.loc_gb_palette, color.gb_palette);
                    }
                    if gs.loc_is_rgba >= 0 {
                        (self.gl.uniform_1i)(gs.loc_is_rgba, 0);
                    }
                    if gs.loc_uv_max >= 0 {
                        (self.gl.uniform_2f)(gs.loc_uv_max, 1.0, 1.0);
                    }
                    draw_quad_raw(&self.gl, gs.loc_pos, gs.loc_uv, &verts);
                }
            }

            // Stage 4: Optional bezel artwork overlay (skipping verified transparent hole).
            let show_bezel = draw_bezel && self.has_bezel && aspect_mode != AspectMode::Full;
            if show_bezel {
                self.ensure_overlay_shader()?;
                let ov = self.overlay_shader.as_ref().expect("overlay shader initialized");
                (self.gl.enable)(GL_BLEND);
                (self.gl.blend_func)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
                (self.gl.use_program)(ov.program);
                (self.gl.active_texture)(GL_TEXTURE0);
                if ov.loc_tex >= 0 {
                    (self.gl.uniform_1i)(ov.loc_tex, 0);
                }
                set_bcsh_tint_raw(&self.gl, ov.loc_bcsh, ov.loc_tint, color);
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.bezel_tex_id);
                self.draw_bezel_quads(ov, dst_w, dst_h);
                (self.gl.disable)(GL_BLEND);
            }

            // Stage 5: Optional screen glow reflection (uses pre-blurred FBO from Phase A,
            // drawn AFTER bezel with zero FBO switch, restricted to margin strips).
            if glow_ready {
                if let (Some(rect), Some(glow)) = (active_rect, self.glow_pass.as_ref()) {
                    let mask = if show_bezel {
                        Some(self.bezel_tex_id)
                    } else {
                        None
                    };
                    glow.draw_reflect(&self.gl, rect, self.win_w, self.win_h, mask, color);
                }
            }

            // Stage 6: Optional HUD / live shader-panel overlay.
            let show_overlay = draw_overlay && self.has_overlay;
            if show_overlay {
                self.ensure_overlay_shader()?;
                let ov = self.overlay_shader.as_ref().expect("overlay shader initialized");
                (self.gl.enable)(GL_BLEND);
                (self.gl.blend_func)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
                (self.gl.use_program)(ov.program);
                (self.gl.active_texture)(GL_TEXTURE0);
                if ov.loc_tex >= 0 {
                    (self.gl.uniform_1i)(ov.loc_tex, 0);
                }
                set_bcsh_tint_raw(&self.gl, ov.loc_bcsh, ov.loc_tint, color);
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.overlay_tex_id);
                draw_quad_raw(&self.gl, ov.loc_pos, ov.loc_uv, &FULLSCREEN_VERTS);
                (self.gl.disable)(GL_BLEND);
            }

            Ok(())
        }

        /// Draw an external `GL_RGBA` offscreen FBO texture produced by a libretro `HW_RENDER`
        /// core, applying GL state isolation, optional Y-flip (`bottom_left_origin`), valid
        /// sub-rect UV scaling (`frame_w/fbo_w`, `frame_h/fbo_h`), aspect ratio, filter shader,
        /// bezel, and UI/HUD overlay without any `glReadPixels` roundtrip.
        #[allow(clippy::too_many_arguments)]
        pub unsafe fn draw_external_game_frame(
            &mut self,
            hw: flux_libretro::HwFrameInfo,
            aspect_ratio: f32,
            aspect_mode: AspectMode,
            filter: VideoFilter,
            draw_bezel: bool,
            draw_overlay: bool,
            color: DisplayColorUniforms,
        ) -> Result<(), String> {
            self.reset_gl_state();
            (self.gl.viewport)(0, 0, self.win_w, self.win_h);
            (self.gl.clear_color)(0.0, 0.0, 0.0, 1.0);
            (self.gl.clear)(GL_COLOR_BUFFER_BIT);

            let dst_w = self.win_w.max(1) as usize;
            let dst_h = self.win_h.max(1) as usize;

            if hw.tex_id != 0 && hw.frame_w > 0 && hw.frame_h > 0 && hw.fbo_w > 0 && hw.fbo_h > 0 {
                let fw = hw.frame_w as usize;
                let fh = hw.frame_h as usize;
                let fbo_w = hw.fbo_w as f32;
                let fbo_h = hw.fbo_h as f32;
                let u_max = (hw.frame_w as f32 / fbo_w).clamp(0.0, 1.0);
                let v_max = (hw.frame_h as f32 / fbo_h).clamp(0.0, 1.0);
                let u_clamp = ((hw.frame_w as f32 - 0.5).max(0.5) / fbo_w).clamp(0.0, u_max);
                let v_clamp = ((hw.frame_h as f32 - 0.5).max(0.5) / fbo_h).clamp(0.0, v_max);

                let eff_filter = if filter == VideoFilter::FourPass {
                    VideoFilter::Lcd3x
                } else {
                    filter
                };
                let want_linear = matches!(
                    eff_filter,
                    VideoFilter::None | VideoFilter::SharpBilinear | VideoFilter::Scanline
                );
                let mode = if want_linear { GL_LINEAR } else { GL_NEAREST };

                // Ensure GameShader BEFORE binding hw.tex_id to GL_TEXTURE0 because
                // GameShader::new binds paper_tex_id during initial upload.
                self.ensure_game_shader()?;
                let gs = self.game_shader.as_ref().expect("game shader initialized");

                (self.gl.active_texture)(GL_TEXTURE0);
                (self.gl.bind_texture)(GL_TEXTURE_2D, hw.tex_id);
                (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, mode);
                (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, mode);
                (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);

                if eff_filter == VideoFilter::Simpletex {
                    (self.gl.active_texture)(GL_TEXTURE1);
                    (self.gl.bind_texture)(GL_TEXTURE_2D, gs.paper_tex_id);
                }
                (self.gl.active_texture)(GL_TEXTURE0);

                let rect = compute_dest_rect(fw, fh, aspect_ratio, dst_w, dst_h, aspect_mode);
                let verts =
                    dest_rect_to_ndc_uv(rect, dst_w, dst_h, u_max, v_max, hw.bottom_left_origin);

                (self.gl.use_program)(gs.program);
                if gs.loc_tex >= 0 {
                    (self.gl.uniform_1i)(gs.loc_tex, 0);
                }
                if gs.loc_paper >= 0 {
                    (self.gl.uniform_1i)(gs.loc_paper, 1);
                }
                if gs.loc_filter >= 0 {
                    (self.gl.uniform_1i)(gs.loc_filter, filter_to_uniform(eff_filter));
                }
                if gs.loc_src_size >= 0 {
                    (self.gl.uniform_2f)(gs.loc_src_size, fbo_w, fbo_h);
                }
                if gs.loc_dst_size >= 0 {
                    (self.gl.uniform_2f)(
                        gs.loc_dst_size,
                        rect.2.max(1) as f32,
                        rect.3.max(1) as f32,
                    );
                }
                set_bcsh_tint_raw(&self.gl, gs.loc_bcsh, gs.loc_tint, color);
                if gs.loc_handheld_mode >= 0 {
                    (self.gl.uniform_1i)(gs.loc_handheld_mode, color.handheld_mode);
                }
                if gs.loc_gb_palette >= 0 {
                    (self.gl.uniform_1i)(gs.loc_gb_palette, color.gb_palette);
                }
                if gs.loc_is_rgba >= 0 {
                    (self.gl.uniform_1i)(gs.loc_is_rgba, 1);
                }
                if gs.loc_uv_max >= 0 {
                    (self.gl.uniform_2f)(gs.loc_uv_max, u_clamp, v_clamp);
                }
                draw_quad_raw(&self.gl, gs.loc_pos, gs.loc_uv, &verts);
            }

            // Optional bezel artwork overlay (skipping verified transparent hole).
            if draw_bezel && self.has_bezel && aspect_mode != AspectMode::Full {
                self.ensure_overlay_shader()?;
                let ov = self.overlay_shader.as_ref().expect("overlay shader initialized");
                (self.gl.enable)(GL_BLEND);
                (self.gl.blend_func)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
                (self.gl.use_program)(ov.program);
                (self.gl.active_texture)(GL_TEXTURE0);
                if ov.loc_tex >= 0 {
                    (self.gl.uniform_1i)(ov.loc_tex, 0);
                }
                set_bcsh_tint_raw(&self.gl, ov.loc_bcsh, ov.loc_tint, color);
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.bezel_tex_id);
                self.draw_bezel_quads(ov, dst_w, dst_h);
                (self.gl.disable)(GL_BLEND);
            }

            // Optional HUD / live shader panel / pause menu overlay.
            if draw_overlay && self.has_overlay {
                self.ensure_overlay_shader()?;
                let ov = self.overlay_shader.as_ref().expect("overlay shader initialized");
                (self.gl.enable)(GL_BLEND);
                (self.gl.blend_func)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
                (self.gl.use_program)(ov.program);
                (self.gl.active_texture)(GL_TEXTURE0);
                if ov.loc_tex >= 0 {
                    (self.gl.uniform_1i)(ov.loc_tex, 0);
                }
                set_bcsh_tint_raw(&self.gl, ov.loc_bcsh, ov.loc_tint, color);
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.overlay_tex_id);
                draw_quad_raw(&self.gl, ov.loc_pos, ov.loc_uv, &FULLSCREEN_VERTS);
                (self.gl.disable)(GL_BLEND);
            }

            Ok(())
        }
    }

    impl Drop for Gles2Pipeline {
        fn drop(&mut self) {
            unsafe {
                if let Some(g) = self.ghost_pass.take() {
                    g.destroy(&self.gl);
                }
                if let Some(glw) = self.glow_pass.take() {
                    glw.destroy(&self.gl);
                }
                if let Some(fp) = self.four_pass.take() {
                    fp.destroy(&self.gl);
                }
                if let Some(gs) = self.game_shader.take() {
                    gs.destroy(&self.gl);
                }
                if let Some(ov) = self.overlay_shader.take() {
                    ov.destroy(&self.gl);
                }
                if let Some(dbg) = self.dynamic_bg_shader.take() {
                    dbg.destroy(&self.gl);
                }
                (self.gl.delete_program)(self.program);
                let texs = [
                    self.tex_ids[0],
                    self.tex_ids[1],
                    self.tex_ids[2],
                    self.game_tex_ids[0],
                    self.game_tex_ids[1],
                    self.bezel_tex_id,
                    self.overlay_tex_id,
                ];
                (self.gl.delete_textures)(7, texs.as_ptr());
            }
        }
    }
}

#[cfg(unix)]
pub use unix_gles2::Gles2Pipeline;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dest_rect_to_ndc_maps_fullscreen_and_aspect_fit() {
        let full = dest_rect_to_ndc((0, 0, 1024, 768), 1024, 768);
        assert!((full[0] - (-1.0)).abs() < 1e-5);
        assert!((full[1] - 1.0).abs() < 1e-5);
        assert!((full[12] - 1.0).abs() < 1e-5);
        assert!((full[13] - (-1.0)).abs() < 1e-5);

        // GBA 240x160 (3:2) aspect-fit on 1024x768 -> width=1024, height=683, y=42
        let rect = compute_dest_rect(240, 160, 1.5, 1024, 768, AspectMode::AspectFit);
        assert_eq!(rect.0, 0);
        assert_eq!(rect.2, 1024);
        assert!((rect.3 as i32 - 683).abs() <= 1);
        let ndc = dest_rect_to_ndc(rect, 1024, 768);
        assert!((ndc[0] - (-1.0)).abs() < 1e-5);
        assert!((ndc[12] - 1.0).abs() < 1e-5);
        assert!(ndc[1] < 1.0 && ndc[1] > 0.8);
        assert!(ndc[5] > -1.0 && ndc[5] < -0.8);

        // HW_RENDER FBO sub-region (640x480 inside 1024x1024) with bottom_left_origin = true
        let hw_ndc = dest_rect_to_ndc_uv((0, 0, 1024, 768), 1024, 768, 0.625, 0.46875, true);
        assert!((hw_ndc[3] - 0.46875).abs() < 1e-5, "top vertex should sample v_max");
        assert!((hw_ndc[7] - 0.0).abs() < 1e-5, "bottom vertex should sample v=0");
        assert!((hw_ndc[10] - 0.625).abs() < 1e-5, "right vertex should sample u_max");
        assert!((hw_ndc[15] - 0.0).abs() < 1e-5);

        let hw_top_origin =
            dest_rect_to_ndc_uv((0, 0, 1024, 768), 1024, 768, 0.625, 0.46875, false);
        assert!((hw_top_origin[3] - 0.0).abs() < 1e-5);
        assert!((hw_top_origin[7] - 0.46875).abs() < 1e-5);
    }

    #[test]
    fn filter_uniform_and_shader_sources_are_valid() {
        assert_eq!(filter_to_uniform(VideoFilter::None), 0);
        assert_eq!(filter_to_uniform(VideoFilter::Scanline), 1);
        assert_eq!(filter_to_uniform(VideoFilter::LcdGrid), 2);
        assert_eq!(filter_to_uniform(VideoFilter::SharpBilinear), 3);
        assert_eq!(filter_to_uniform(VideoFilter::Lcd3x), 4);
        assert_eq!(filter_to_uniform(VideoFilter::Halftone), 5);
        assert_eq!(filter_to_uniform(VideoFilter::Simpletex), 6);
        assert_eq!(filter_to_uniform(VideoFilter::FourPass), 7);

        assert!(VERTEX_SHADER_SRC.contains("a_pos"));
        assert!(VERTEX_SHADER_SRC.contains("a_uv"));
        assert!(UI_FRAGMENT_SHADER_SRC.contains("u_bcsh"));
        assert!(UI_FRAGMENT_SHADER_SRC.contains("u_color_tint"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("GL_FRAGMENT_PRECISION_HIGH"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("precision highp float;"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_filter"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_paper"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("grid_band"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_src_size"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_dst_size"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_bcsh"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_color_tint"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_handheld_mode"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_gb_palette"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_is_rgba"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_uv_max"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("smoothstep"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("raw.b, raw.g, raw.r"));
        assert!(GHOST_FRAGMENT_SHADER_SRC.contains("u_prev"));
        assert!(GHOST_FRAGMENT_SHADER_SRC.contains("u_keep"));
        assert!(GLOW_BLUR_FRAGMENT_SHADER_SRC.contains("u_texel"));
        assert!(GLOW_REFLECT_FRAGMENT_SHADER_SRC.contains("u_mask"));
        assert!(GLOW_REFLECT_FRAGMENT_SHADER_SRC.contains("u_margin"));
        assert!(GLOW_REFLECT_FRAGMENT_SHADER_SRC.contains("u_gain"));
        assert!(FOUR_PASS_COLOR_FRAGMENT_SHADER_SRC.contains("1.91 / 2.2"));
        assert!(FOUR_PASS_COLOR_FRAGMENT_SHADER_SRC.contains("0.82, 0.24, -0.06"));
        assert!(FOUR_PASS_COLOR_FRAGMENT_SHADER_SRC.contains("0.87, 0.255, -0.125"));
        assert!(BEZEL_REFLECT_FRAGMENT_SHADER_SRC.contains("GL_FRAGMENT_PRECISION_HIGH"));
        assert!(OVERLAY_FRAGMENT_SHADER_SRC.contains("u_bcsh"));

        let u = DisplayColorUniforms::from_prefs(&flux_mod::DisplayColorPrefs::default(), Some("gba"));
        assert_eq!(u.handheld_mode, 1);
        assert_eq!(u.gb_palette, 0);
        assert_eq!(u.bcsh, [0.0, 1.0, 1.0, 0.0]);
        assert_eq!(u.tint, [1.0, 1.0, 1.0, 1.0]);
    }

    #[test]
    fn four_pass_pragmas_stripped_and_paper_grain_valid() {
        let mut stripped_any = false;
        for src in FOUR_PASS_SOURCES {
            let cleaned = strip_pragmas(src);
            assert!(
                !cleaned
                    .lines()
                    .any(|line| line.trim_start().starts_with("#pragma")),
                "a #pragma line survived stripping"
            );
            if cleaned.len() != src.len() {
                stripped_any = true;
            }
        }
        assert!(stripped_any, "expected at least one four-pass shader to have #pragma lines");

        let grain = generate_paper_grain_rgba();
        assert_eq!(grain.len(), 64 * 64 * 4);
        for px in grain.chunks_exact(4) {
            assert!(px[0] >= 236);
            assert_eq!(px[0], px[1]);
            assert_eq!(px[1], px[2]);
            assert_eq!(px[3], 255);
        }
    }

    #[test]
    fn frame_blend_keep_factors_match_lcd_response_curves() {
        assert_eq!(FrameBlend::Off.keep_factors(LcdResponse::Gba), None);
        assert_eq!(FrameBlend::Mix.keep_factors(LcdResponse::Gba), Some([0.5, 0.5]));
        let dmg = FrameBlend::Ghosting.keep_factors(LcdResponse::Dmg).unwrap();
        let gbc = FrameBlend::Ghosting.keep_factors(LcdResponse::Gbc).unwrap();
        let gba = FrameBlend::Ghosting.keep_factors(LcdResponse::Gba).unwrap();
        assert!(dmg[0] > gba[0] && gba[0] > gbc[0]);
        assert!(dmg[0] > dmg[1] && gba[0] > gba[1] && gbc[0] > gbc[1]);
        assert_eq!(LcdResponse::for_platform("gb"), LcdResponse::Dmg);
        assert_eq!(LcdResponse::for_platform("gbc"), LcdResponse::Gbc);
        assert_eq!(LcdResponse::for_platform("gba"), LcdResponse::Gba);
    }

    #[test]
    fn glow_blur_dimensions_downsamples_and_clamps() {
        assert_eq!(glow_blur_dimensions(240, 160), (120, 80));
        assert_eq!(glow_blur_dimensions(640, 480), (120, 90));
        assert_eq!(glow_blur_dimensions(160, 144), (80, 72));
        assert_eq!(glow_blur_dimensions(16, 16), (16, 16));
        assert_eq!(glow_blur_dimensions(0, 0), (16, 16));
    }

    #[test]
    fn dynamic_bg_fbo_dimensions_scales_by_preset() {
        assert_eq!(dynamic_bg_fbo_dimensions(1), (256, 192));
        assert_eq!(dynamic_bg_fbo_dimensions(3), (256, 192));
        assert_eq!(dynamic_bg_fbo_dimensions(4), (256, 192));
        assert_eq!(dynamic_bg_fbo_dimensions(2), (512, 384));
        assert_eq!(dynamic_bg_fbo_dimensions(5), (512, 384));
        assert_eq!(dynamic_bg_fbo_dimensions(0), (256, 192));
    }

    #[test]
    fn glow_margin_rects_and_subrect_quad_skip_game_interior() {
        // GBA 240x160 on 1024x768 -> rect = (0, 42, 1024, 683), only top & bottom strips
        let gba_strips = glow_margin_rects((0, 42, 1024, 683), 1024, 768, 96.0);
        assert_eq!(gba_strips[0], Some((0, 0, 1024, 42)));
        assert_eq!(gba_strips[1], Some((0, 725, 1024, 43)));
        assert_eq!(gba_strips[2], None);
        assert_eq!(gba_strips[3], None);
        let gba_area: usize = gba_strips.into_iter().flatten().map(|r| r.2 * r.3).sum();
        assert_eq!(gba_area, 1024 * (42 + 43));

        // GBC 160x144 on 1024x768 -> rect = (85, 0, 853, 768), only left & right strips
        let gbc_strips = glow_margin_rects((85, 0, 853, 768), 1024, 768, 96.0);
        assert_eq!(gbc_strips[0], None);
        assert_eq!(gbc_strips[1], None);
        assert_eq!(gbc_strips[2], Some((0, 0, 85, 768)));
        assert_eq!(gbc_strips[3], Some((938, 0, 86, 768)));

        // Fullscreen rect has zero margin strips
        let full_strips = glow_margin_rects((0, 0, 1024, 768), 1024, 768, 96.0);
        assert!(full_strips.iter().all(Option::is_none));

        // Subrect quad matches FULLSCREEN_VERTS when covering full viewport
        let q = subrect_fullscreen_quad((0, 0, 1024, 768), 1024, 768);
        assert!((q[0] - (-1.0)).abs() < 1e-5 && (q[1] - 1.0).abs() < 1e-5);
        assert!((q[2] - 0.0).abs() < 1e-5 && (q[3] - 0.0).abs() < 1e-5);
        assert!((q[12] - 1.0).abs() < 1e-5 && (q[13] - (-1.0)).abs() < 1e-5);
        assert!((q[14] - 1.0).abs() < 1e-5 && (q[15] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn compute_bezel_transparent_interior_verifies_zero_alpha_and_insets() {
        let w = 128usize;
        let h = 96usize;
        let mut pixels = vec![0xFF00_0000u32; w * h];
        // Carve a transparent hole at (16, 12, 96, 72)
        for y in 12..84 {
            for x in 16..112 {
                pixels[y * w + x] = 0x0000_0000;
            }
        }
        let clear = compute_bezel_transparent_interior(&pixels, w, h)
            .expect("clean hole should produce inset transparent interior");
        assert_eq!(clear, (17, 13, 94, 70));

        // Any non-zero alpha pixel inside the inset hole disables stripping safely
        pixels[48 * w + 64] = 0x10FF_FFFF;
        assert_eq!(compute_bezel_transparent_interior(&pixels, w, h), None);
    }
}
