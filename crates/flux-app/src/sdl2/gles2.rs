//! Dynamic Mali-G52 / GLES2 fullscreen & native-texture GPU pipeline.
//! Uses `libloading` at runtime so cross-compilation requires zero target `-dev` headers,
//! and caches all GLES2 function pointers in `GlFns` to eliminate per-frame `dlsym`.

use flux_libretro::{AspectMode, VideoFilter, compute_dest_rect};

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

pub const GAME_FRAGMENT_SHADER_SRC: &str = "\
#ifdef GL_FRAGMENT_PRECISION_HIGH\n\
precision highp float;\n\
#else\n\
precision mediump float;\n\
#endif\n\
uniform sampler2D u_tex;\n\
uniform int u_filter;\n\
uniform vec2 u_src_size;\n\
uniform vec2 u_dst_size;\n\
uniform vec4 u_bcsh;\n\
uniform vec4 u_color_tint;\n\
uniform int u_handheld_mode;\n\
uniform int u_gb_palette;\n\
varying vec2 v_uv;\n\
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
    c0 = vec3(0.039, 0.165, 0.176);\n\
    c1 = vec3(0.114, 0.369, 0.388);\n\
    c2 = vec3(0.314, 0.647, 0.620);\n\
    c3 = vec3(0.608, 0.898, 0.831);\n\
  } else if (pal == 4) {\n\
    c0 = vec3(0.149, 0.071, 0.016);\n\
    c1 = vec3(0.431, 0.204, 0.039);\n\
    c2 = vec3(0.788, 0.471, 0.102);\n\
    c3 = vec3(0.973, 0.800, 0.400);\n\
  } else if (pal == 5) {\n\
    c0 = vec3(0.137, 0.090, 0.063);\n\
    c1 = vec3(0.420, 0.298, 0.208);\n\
    c2 = vec3(0.722, 0.580, 0.431);\n\
    c3 = vec3(0.949, 0.894, 0.788);\n\
  }\n\
  float t = clamp(g, 0.0, 1.0) * 3.0;\n\
  if (t < 1.0) return mix(c0, c1, t);\n\
  if (t < 2.0) return mix(c1, c2, t - 1.0);\n\
  return mix(c2, c3, t - 2.0);\n\
}\n\
vec3 apply_handheld_color(vec3 rgb, int mode) {\n\
  if (mode == 1) {\n\
    vec3 lin = pow(max(clamp(rgb, 0.0, 1.0), vec3(0.00001)), vec3(2.6));\n\
    vec3 corr = vec3(\n\
      0.84 * lin.r + 0.14 * lin.g + 0.02 * lin.b,\n\
      0.08 * lin.r + 0.78 * lin.g + 0.14 * lin.b,\n\
      0.06 * lin.r + 0.16 * lin.g + 0.78 * lin.b\n\
    );\n\
    return pow(max(clamp(corr, 0.0, 1.0), vec3(0.00001)), vec3(1.0 / 2.2));\n\
  } else if (mode == 2) {\n\
    vec3 lin = pow(max(clamp(rgb, 0.0, 1.0), vec3(0.00001)), vec3(2.4));\n\
    vec3 corr = vec3(\n\
      0.82 * lin.r + 0.16 * lin.g + 0.02 * lin.b,\n\
      0.06 * lin.r + 0.76 * lin.g + 0.18 * lin.b,\n\
      0.10 * lin.r + 0.14 * lin.g + 0.76 * lin.b\n\
    );\n\
    return pow(max(clamp(corr, 0.0, 1.0), vec3(0.00001)), vec3(1.0 / 2.2));\n\
  } else if (mode == 3) {\n\
    vec3 soft = pow(max(clamp(rgb, 0.0, 1.0), vec3(0.00001)), vec3(1.12));\n\
    return mix(vec3(0.06, 0.07, 0.05), vec3(0.94, 0.96, 0.90), soft);\n\
  }\n\
  return rgb;\n\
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
  if (u_filter == 1 || u_filter == 3) {\n\
    vec2 texel = uv * u_src_size - 0.5;\n\
    vec2 f = fract(texel);\n\
    vec2 scale = max(u_dst_size / max(u_src_size, vec2(1.0)), vec2(1.0));\n\
    vec2 sharp = clamp((f - 0.5) * scale + 0.5, 0.0, 1.0);\n\
    uv = (floor(texel) + 0.5 + sharp) / u_src_size;\n\
  }\n\
  vec4 c = texture2D(u_tex, uv);\n\
  vec3 rgb = vec3(c.b, c.g, c.r);\n\
  if (u_gb_palette > 0) {\n\
    float g = dot(rgb, vec3(0.299, 0.587, 0.114));\n\
    rgb = sample_gb_palette(g, u_gb_palette);\n\
  } else if (u_handheld_mode > 0) {\n\
    rgb = apply_handheld_color(rgb, u_handheld_mode);\n\
  }\n\
  if (u_filter == 1) {\n\
    float lum = dot(rgb, vec3(0.299, 0.587, 0.114));\n\
    float fy = fract(v_uv.y * u_src_size.y) - 0.5;\n\
    float beam = cos(clamp(fy * mix(2.8, 2.1, lum), -1.5707963, 1.5707963));\n\
    beam = beam * beam;\n\
    float scan = mix(0.62, 1.04, beam);\n\
    rgb = min(rgb * scan, vec3(1.0));\n\
  } else if (u_filter == 2) {\n\
    vec2 scale = u_dst_size / max(u_src_size, vec2(1.0));\n\
    if (scale.x >= 2.0 && scale.y >= 2.0) {\n\
      vec2 f = fract(v_uv * u_src_size);\n\
      vec2 dist_px = min(f, 1.0 - f) * scale;\n\
      vec2 half_w = clamp(scale * 0.11, 0.45, 1.10);\n\
      vec2 grid_xy = smoothstep(half_w - 0.5, half_w + 0.5, dist_px);\n\
      float grid = min(grid_xy.x, grid_xy.y);\n\
      rgb *= mix(0.76, 1.0, grid);\n\
    }\n\
  }\n\
  rgb = apply_bcsh_tint(rgb);\n\
  gl_FragColor = vec4(rgb, 1.0);\n\
}\n";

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
vec3 sample_swizzled(vec2 uv) {\n\
  vec4 c = texture2D(u_tex, clamp(uv, 0.0, 1.0));\n\
  return vec3(c.b, c.g, c.r);\n\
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
  vec2 p = v_uv;\n\
  vec2 size = max(u_rect.zw - u_rect.xy, vec2(0.0001));\n\
  vec2 g = (p - u_rect.xy) / size;\n\
  vec2 edge_dist = max(vec2(0.0), max(u_rect.xy - p, p - u_rect.zw));\n\
  float dist = length(edge_dist);\n\
  vec2 refl_uv = clamp(abs(g - 2.0 * floor((g + 1.0) * 0.5)), 0.0, 1.0);\n\
  float blur_r = 0.025 + dist * 0.18;\n\
  vec3 col = sample_swizzled(refl_uv);\n\
  col += sample_swizzled(refl_uv + vec2(blur_r, blur_r));\n\
  col += sample_swizzled(refl_uv + vec2(-blur_r, blur_r));\n\
  col += sample_swizzled(refl_uv + vec2(blur_r, -blur_r));\n\
  col += sample_swizzled(refl_uv + vec2(-blur_r, -blur_r));\n\
  col *= 0.2;\n\
  float falloff = exp(-dist * 7.5);\n\
  float rim = exp(-dist * 120.0) * 0.055;\n\
  vec3 bezel_rgb = col * (0.24 * falloff) + vec3(0.015, 0.017, 0.022) + vec3(rim) * (0.35 + 0.65 * col);\n\
  bezel_rgb = apply_bcsh_tint(bezel_rgb);\n\
  gl_FragColor = vec4(bezel_rgb, 1.0);\n\
}\n";

pub fn filter_to_uniform(filter: VideoFilter) -> i32 {
    match filter {
        VideoFilter::None => 0,
        VideoFilter::Scanline => 1,
        VideoFilter::LcdGrid => 2,
        VideoFilter::SharpBilinear => 3,
    }
}

/// Convert a pixel destination rect `(x, y, w, h)` inside `(win_w, win_h)` into
/// 4 `TRIANGLE_STRIP` vertices `(ndc_x, ndc_y, u, v)` with top-left UV = `(0, 0)`.
pub fn dest_rect_to_ndc(rect: (usize, usize, usize, usize), win_w: usize, win_h: usize) -> [f32; 16] {
    if win_w == 0 || win_h == 0 || rect.2 == 0 || rect.3 == 0 {
        return [
            -1.0, 1.0, 0.0, 0.0, -1.0, -1.0, 0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 1.0, -1.0, 1.0, 1.0,
        ];
    }
    let (x, y, w, h) = rect;
    let left = (x as f32 / win_w as f32) * 2.0 - 1.0;
    let right = ((x + w) as f32 / win_w as f32) * 2.0 - 1.0;
    let top = 1.0 - (y as f32 / win_h as f32) * 2.0;
    let bottom = 1.0 - ((y + h) as f32 / win_h as f32) * 2.0;
    [
        left, top, 0.0, 0.0, left, bottom, 0.0, 1.0, right, top, 1.0, 0.0, right, bottom, 1.0, 1.0,
    ]
}

#[cfg(unix)]
mod unix_gles2 {
    use super::*;
    use libc::{c_char, c_int, c_uint, c_void};
    use libloading::{Library, Symbol};
    use std::ffi::{CStr, CString};
    use std::ptr;

    const GL_VENDOR: c_uint = 0x1F00;
    const GL_RENDERER: c_uint = 0x1F01;
    const GL_COLOR_BUFFER_BIT: c_uint = 0x0000_4000;
    const GL_TRIANGLE_STRIP: c_uint = 0x0005;
    const GL_BLEND: c_uint = 0x0BE2;
    const GL_SRC_ALPHA: c_uint = 0x0302;
    const GL_ONE_MINUS_SRC_ALPHA: c_uint = 0x0303;
    const GL_UNSIGNED_BYTE: c_uint = 0x1401;
    const GL_FLOAT: c_uint = 0x1406;
    const GL_RGBA: c_uint = 0x1908;
    const GL_TEXTURE_2D: c_uint = 0x0DE1;
    const GL_TEXTURE_MAG_FILTER: c_uint = 0x2800;
    const GL_TEXTURE_MIN_FILTER: c_uint = 0x2801;
    const GL_TEXTURE_WRAP_S: c_uint = 0x2802;
    const GL_TEXTURE_WRAP_T: c_uint = 0x2803;
    const GL_NEAREST: c_int = 0x2600;
    const GL_LINEAR: c_int = 0x2601;
    const GL_CLAMP_TO_EDGE: c_int = 0x812F;
    const GL_TEXTURE0: c_uint = 0x84C0;
    const GL_FRAGMENT_SHADER: c_uint = 0x8B30;
    const GL_VERTEX_SHADER: c_uint = 0x8B31;
    const GL_COMPILE_STATUS: c_uint = 0x8B81;
    const GL_LINK_STATUS: c_uint = 0x8B82;

    static FULLSCREEN_VERTS: [f32; 16] = [
        -1.0, 1.0, 0.0, 0.0, -1.0, -1.0, 0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 1.0, -1.0, 1.0, 1.0,
    ];

    type GlViewportFn = unsafe extern "C" fn(c_int, c_int, c_int, c_int);
    type GlClearColorFn = unsafe extern "C" fn(f32, f32, f32, f32);
    type GlClearFn = unsafe extern "C" fn(c_uint);
    type GlUseProgramFn = unsafe extern "C" fn(c_uint);
    type GlActiveTextureFn = unsafe extern "C" fn(c_uint);
    type GlBindTextureFn = unsafe extern "C" fn(c_uint, c_uint);
    type GlTexImage2DFn = unsafe extern "C" fn(
        c_uint,
        c_int,
        c_int,
        c_int,
        c_int,
        c_int,
        c_uint,
        c_uint,
        *const c_void,
    );
    type GlTexSubImage2DFn = unsafe extern "C" fn(
        c_uint,
        c_int,
        c_int,
        c_int,
        c_int,
        c_int,
        c_uint,
        c_uint,
        *const c_void,
    );
    type GlTexParameteriFn = unsafe extern "C" fn(c_uint, c_uint, c_int);
    type GlUniform1iFn = unsafe extern "C" fn(c_int, c_int);
    type GlUniform2fFn = unsafe extern "C" fn(c_int, f32, f32);
    type GlUniform4fFn = unsafe extern "C" fn(c_int, f32, f32, f32, f32);
    type GlEnableAttribFn = unsafe extern "C" fn(c_uint);
    type GlAttribPtrFn = unsafe extern "C" fn(c_uint, c_int, c_uint, u8, c_int, *const c_void);
    type GlDrawArraysFn = unsafe extern "C" fn(c_uint, c_int, c_int);
    type GlEnableFn = unsafe extern "C" fn(c_uint);
    type GlDisableFn = unsafe extern "C" fn(c_uint);
    type GlBlendFuncFn = unsafe extern "C" fn(c_uint, c_uint);

    struct GlFns {
        viewport: GlViewportFn,
        clear_color: GlClearColorFn,
        clear: GlClearFn,
        use_program: GlUseProgramFn,
        active_texture: GlActiveTextureFn,
        bind_texture: GlBindTextureFn,
        tex_image_2d: GlTexImage2DFn,
        tex_sub_image_2d: GlTexSubImage2DFn,
        tex_parameteri: GlTexParameteriFn,
        uniform_1i: GlUniform1iFn,
        uniform_2f: GlUniform2fFn,
        uniform_4f: GlUniform4fFn,
        enable_vertex_attrib_array: GlEnableAttribFn,
        vertex_attrib_pointer: GlAttribPtrFn,
        draw_arrays: GlDrawArraysFn,
        enable: GlEnableFn,
        disable: GlDisableFn,
        blend_func: GlBlendFuncFn,
    }

    impl GlFns {
        unsafe fn load(lib: &Library) -> Result<Self, String> {
            unsafe fn sym<T: Copy>(lib: &Library, name: &[u8]) -> Result<T, String> {
                let s: Symbol<T> = lib.get(name).map_err(|e| e.to_string())?;
                Ok(*s)
            }
            Ok(Self {
                viewport: sym(lib, b"glViewport\0")?,
                clear_color: sym(lib, b"glClearColor\0")?,
                clear: sym(lib, b"glClear\0")?,
                use_program: sym(lib, b"glUseProgram\0")?,
                active_texture: sym(lib, b"glActiveTexture\0")?,
                bind_texture: sym(lib, b"glBindTexture\0")?,
                tex_image_2d: sym(lib, b"glTexImage2D\0")?,
                tex_sub_image_2d: sym(lib, b"glTexSubImage2D\0")?,
                tex_parameteri: sym(lib, b"glTexParameteri\0")?,
                uniform_1i: sym(lib, b"glUniform1i\0")?,
                uniform_2f: sym(lib, b"glUniform2f\0")?,
                uniform_4f: sym(lib, b"glUniform4f\0")?,
                enable_vertex_attrib_array: sym(lib, b"glEnableVertexAttribArray\0")?,
                vertex_attrib_pointer: sym(lib, b"glVertexAttribPointer\0")?,
                draw_arrays: sym(lib, b"glDrawArrays\0")?,
                enable: sym(lib, b"glEnable\0")?,
                disable: sym(lib, b"glDisable\0")?,
                blend_func: sym(lib, b"glBlendFunc\0")?,
            })
        }
    }

    unsafe fn compile_program(lib: &Library, v_src: &str, f_src: &str) -> Result<c_uint, String> {
        type GlCreateShaderFn = unsafe extern "C" fn(c_uint) -> c_uint;
        type GlShaderSourceFn =
            unsafe extern "C" fn(c_uint, c_int, *const *const c_char, *const c_int);
        type GlCompileShaderFn = unsafe extern "C" fn(c_uint);
        type GlGetShaderivFn = unsafe extern "C" fn(c_uint, c_uint, *mut c_int);
        type GlCreateProgramFn = unsafe extern "C" fn() -> c_uint;
        type GlAttachShaderFn = unsafe extern "C" fn(c_uint, c_uint);
        type GlLinkProgramFn = unsafe extern "C" fn(c_uint);
        type GlGetProgramivFn = unsafe extern "C" fn(c_uint, c_uint, *mut c_int);

        let create_shader: Symbol<GlCreateShaderFn> =
            lib.get(b"glCreateShader\0").map_err(|e| e.to_string())?;
        let shader_src: Symbol<GlShaderSourceFn> =
            lib.get(b"glShaderSource\0").map_err(|e| e.to_string())?;
        let compile_shader: Symbol<GlCompileShaderFn> =
            lib.get(b"glCompileShader\0").map_err(|e| e.to_string())?;
        let get_shaderiv: Symbol<GlGetShaderivFn> =
            lib.get(b"glGetShaderiv\0").map_err(|e| e.to_string())?;
        let create_prog: Symbol<GlCreateProgramFn> =
            lib.get(b"glCreateProgram\0").map_err(|e| e.to_string())?;
        let attach: Symbol<GlAttachShaderFn> =
            lib.get(b"glAttachShader\0").map_err(|e| e.to_string())?;
        let link: Symbol<GlLinkProgramFn> =
            lib.get(b"glLinkProgram\0").map_err(|e| e.to_string())?;
        let get_progiv: Symbol<GlGetProgramivFn> =
            lib.get(b"glGetProgramiv\0").map_err(|e| e.to_string())?;

        let vsrc = CString::new(v_src).unwrap();
        let fsrc = CString::new(f_src).unwrap();

        let vs = create_shader(GL_VERTEX_SHADER);
        let vs_ptr = vsrc.as_ptr();
        shader_src(vs, 1, &vs_ptr, ptr::null());
        compile_shader(vs);
        let mut ok = 0;
        get_shaderiv(vs, GL_COMPILE_STATUS, &mut ok);
        if ok == 0 {
            return Err("GLES2 vertex shader compile failed".into());
        }

        let fs = create_shader(GL_FRAGMENT_SHADER);
        let fs_ptr = fsrc.as_ptr();
        shader_src(fs, 1, &fs_ptr, ptr::null());
        compile_shader(fs);
        get_shaderiv(fs, GL_COMPILE_STATUS, &mut ok);
        if ok == 0 {
            return Err("GLES2 fragment shader compile failed".into());
        }

        let program = create_prog();
        attach(program, vs);
        attach(program, fs);
        link(program);
        get_progiv(program, GL_LINK_STATUS, &mut ok);
        if ok == 0 {
            return Err("GLES2 program link failed".into());
        }
        Ok(program)
    }

    pub struct Gles2Pipeline {
        _lib: Library,
        gl: GlFns,
        // Fullscreen UI / pause menu pipeline
        tex_id: c_uint,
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
        // Native game texture + GPU filter + handheld color/palette pipeline
        game_tex_id: c_uint,
        game_program: c_uint,
        game_loc_pos: c_int,
        game_loc_uv: c_int,
        game_loc_tex: c_int,
        game_loc_filter: c_int,
        game_loc_src_size: c_int,
        game_loc_dst_size: c_int,
        game_loc_bcsh: c_int,
        game_loc_tint: c_int,
        game_loc_handheld_mode: c_int,
        game_loc_gb_palette: c_int,
        game_w: i32,
        game_h: i32,
        game_linear: Option<bool>,
        // Single-pass reflective bezel pipeline
        bezel_reflect_program: c_uint,
        br_loc_pos: c_int,
        br_loc_uv: c_int,
        br_loc_tex: c_int,
        br_loc_rect: c_int,
        br_loc_bcsh: c_int,
        br_loc_tint: c_int,
        // Bezel & overlay alpha-blended pipeline
        overlay_program: c_uint,
        ov_loc_pos: c_int,
        ov_loc_uv: c_int,
        ov_loc_tex: c_int,
        ov_loc_bcsh: c_int,
        ov_loc_tint: c_int,
        bezel_tex_id: c_uint,
        bezel_w: i32,
        bezel_h: i32,
        has_bezel: bool,
        overlay_tex_id: c_uint,
        overlay_w: i32,
        overlay_h: i32,
        has_overlay: bool,
    }

    impl Gles2Pipeline {
        pub unsafe fn new(
            width: i32,
            height: i32,
            win_w: i32,
            win_h: i32,
        ) -> Result<Self, String> {
            let lib = Library::new("libGLESv2.so.2")
                .or_else(|_| Library::new("libGLESv2.so"))
                .map_err(|e| format!("failed to load libGLESv2.so.2: {e}"))?;

            type GlGetStringFn = unsafe extern "C" fn(c_uint) -> *const c_char;
            type GlGetAttribLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
            type GlGetUniformLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
            type GlGenTexturesFn = unsafe extern "C" fn(c_int, *mut c_uint);

            if let Ok(get_str) = lib.get::<GlGetStringFn>(b"glGetString\0") {
                let v = get_str(GL_VENDOR);
                let r = get_str(GL_RENDERER);
                if !v.is_null() && !r.is_null() {
                    eprintln!(
                        "FluxUI GPU: {} / {}",
                        CStr::from_ptr(v).to_string_lossy(),
                        CStr::from_ptr(r).to_string_lossy()
                    );
                }
            }

            let gl = GlFns::load(&lib)?;
            (gl.viewport)(0, 0, win_w, win_h);

            let get_attrib: Symbol<GlGetAttribLocFn> =
                lib.get(b"glGetAttribLocation\0").map_err(|e| e.to_string())?;
            let get_unif: Symbol<GlGetUniformLocFn> =
                lib.get(b"glGetUniformLocation\0").map_err(|e| e.to_string())?;
            let gen_tex: Symbol<GlGenTexturesFn> =
                lib.get(b"glGenTextures\0").map_err(|e| e.to_string())?;

            let program = compile_program(&lib, VERTEX_SHADER_SRC, UI_FRAGMENT_SHADER_SRC)?;
            let loc_pos = get_attrib(program, b"a_pos\0".as_ptr() as *const c_char);
            let loc_uv = get_attrib(program, b"a_uv\0".as_ptr() as *const c_char);
            let loc_tex = get_unif(program, b"u_tex\0".as_ptr() as *const c_char);
            let loc_bcsh = get_unif(program, b"u_bcsh\0".as_ptr() as *const c_char);
            let loc_tint = get_unif(program, b"u_color_tint\0".as_ptr() as *const c_char);

            let game_program = compile_program(&lib, VERTEX_SHADER_SRC, GAME_FRAGMENT_SHADER_SRC)?;
            let game_loc_pos = get_attrib(game_program, b"a_pos\0".as_ptr() as *const c_char);
            let game_loc_uv = get_attrib(game_program, b"a_uv\0".as_ptr() as *const c_char);
            let game_loc_tex = get_unif(game_program, b"u_tex\0".as_ptr() as *const c_char);
            let game_loc_filter = get_unif(game_program, b"u_filter\0".as_ptr() as *const c_char);
            let game_loc_src_size =
                get_unif(game_program, b"u_src_size\0".as_ptr() as *const c_char);
            let game_loc_dst_size =
                get_unif(game_program, b"u_dst_size\0".as_ptr() as *const c_char);
            let game_loc_bcsh = get_unif(game_program, b"u_bcsh\0".as_ptr() as *const c_char);
            let game_loc_tint = get_unif(game_program, b"u_color_tint\0".as_ptr() as *const c_char);
            let game_loc_handheld_mode =
                get_unif(game_program, b"u_handheld_mode\0".as_ptr() as *const c_char);
            let game_loc_gb_palette =
                get_unif(game_program, b"u_gb_palette\0".as_ptr() as *const c_char);

            let bezel_reflect_program =
                compile_program(&lib, VERTEX_SHADER_SRC, BEZEL_REFLECT_FRAGMENT_SHADER_SRC)?;
            let br_loc_pos = get_attrib(bezel_reflect_program, b"a_pos\0".as_ptr() as *const c_char);
            let br_loc_uv = get_attrib(bezel_reflect_program, b"a_uv\0".as_ptr() as *const c_char);
            let br_loc_tex = get_unif(bezel_reflect_program, b"u_tex\0".as_ptr() as *const c_char);
            let br_loc_rect = get_unif(bezel_reflect_program, b"u_rect\0".as_ptr() as *const c_char);
            let br_loc_bcsh =
                get_unif(bezel_reflect_program, b"u_bcsh\0".as_ptr() as *const c_char);
            let br_loc_tint =
                get_unif(bezel_reflect_program, b"u_color_tint\0".as_ptr() as *const c_char);

            let overlay_program =
                compile_program(&lib, VERTEX_SHADER_SRC, OVERLAY_FRAGMENT_SHADER_SRC)?;
            let ov_loc_pos = get_attrib(overlay_program, b"a_pos\0".as_ptr() as *const c_char);
            let ov_loc_uv = get_attrib(overlay_program, b"a_uv\0".as_ptr() as *const c_char);
            let ov_loc_tex = get_unif(overlay_program, b"u_tex\0".as_ptr() as *const c_char);
            let ov_loc_bcsh = get_unif(overlay_program, b"u_bcsh\0".as_ptr() as *const c_char);
            let ov_loc_tint =
                get_unif(overlay_program, b"u_color_tint\0".as_ptr() as *const c_char);

            let mut tex_ids = [0 as c_uint; 4];
            gen_tex(4, tex_ids.as_mut_ptr());
            let [tex_id, game_tex_id, bezel_tex_id, overlay_tex_id] = tex_ids;

            // UI texture
            (gl.bind_texture)(GL_TEXTURE_2D, tex_id);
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

            // Native game texture
            (gl.bind_texture)(GL_TEXTURE_2D, game_tex_id);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);

            // Bezel & overlay textures
            for &tid in &[bezel_tex_id, overlay_tex_id] {
                (gl.bind_texture)(GL_TEXTURE_2D, tid);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            }

            Ok(Self {
                _lib: lib,
                gl,
                tex_id,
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
                game_tex_id,
                game_program,
                game_loc_pos,
                game_loc_uv,
                game_loc_tex,
                game_loc_filter,
                game_loc_src_size,
                game_loc_dst_size,
                game_loc_bcsh,
                game_loc_tint,
                game_loc_handheld_mode,
                game_loc_gb_palette,
                game_w: 0,
                game_h: 0,
                game_linear: Some(false),
                bezel_reflect_program,
                br_loc_pos,
                br_loc_uv,
                br_loc_tex,
                br_loc_rect,
                br_loc_bcsh,
                br_loc_tint,
                overlay_program,
                ov_loc_pos,
                ov_loc_uv,
                ov_loc_tex,
                ov_loc_bcsh,
                ov_loc_tint,
                bezel_tex_id,
                bezel_w: 0,
                bezel_h: 0,
                has_bezel: false,
                overlay_tex_id,
                overlay_w: 0,
                overlay_h: 0,
                has_overlay: false,
            })
        }

        unsafe fn set_bcsh_tint(
            &self,
            loc_bcsh: c_int,
            loc_tint: c_int,
            color: DisplayColorUniforms,
        ) {
            if loc_bcsh >= 0 {
                (self.gl.uniform_4f)(
                    loc_bcsh,
                    color.bcsh[0],
                    color.bcsh[1],
                    color.bcsh[2],
                    color.bcsh[3],
                );
            }
            if loc_tint >= 0 {
                (self.gl.uniform_4f)(
                    loc_tint,
                    color.tint[0],
                    color.tint[1],
                    color.tint[2],
                    color.tint[3],
                );
            }
        }

        unsafe fn draw_quad(&self, loc_pos: c_int, loc_uv: c_int, verts: &[f32; 16]) {
            let stride = (4 * std::mem::size_of::<f32>()) as c_int;
            if loc_pos >= 0 {
                (self.gl.enable_vertex_attrib_array)(loc_pos as c_uint);
                (self.gl.vertex_attrib_pointer)(
                    loc_pos as c_uint,
                    2,
                    GL_FLOAT,
                    0,
                    stride,
                    verts.as_ptr() as *const c_void,
                );
            }
            if loc_uv >= 0 {
                (self.gl.enable_vertex_attrib_array)(loc_uv as c_uint);
                (self.gl.vertex_attrib_pointer)(
                    loc_uv as c_uint,
                    2,
                    GL_FLOAT,
                    0,
                    stride,
                    verts.as_ptr().add(2) as *const c_void,
                );
            }
            (self.gl.draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
        }

        pub unsafe fn draw_argb(
            &self,
            argb: &[u32],
            color: DisplayColorUniforms,
        ) -> Result<(), String> {
            if argb.len() < (self.width * self.height) as usize {
                return Err("framebuffer smaller than texture dimensions".into());
            }

            (self.gl.viewport)(0, 0, self.win_w, self.win_h);
            (self.gl.disable)(GL_BLEND);
            (self.gl.clear_color)(0.05, 0.07, 0.10, 1.0);
            (self.gl.clear)(GL_COLOR_BUFFER_BIT);

            (self.gl.use_program)(self.program);
            (self.gl.active_texture)(GL_TEXTURE0);
            (self.gl.bind_texture)(GL_TEXTURE_2D, self.tex_id);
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
            if self.loc_tex >= 0 {
                (self.gl.uniform_1i)(self.loc_tex, 0);
            }
            self.set_bcsh_tint(self.loc_bcsh, self.loc_tint, color);
            self.draw_quad(self.loc_pos, self.loc_uv, &FULLSCREEN_VERTS);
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
            self.has_bezel = true;
            Ok(())
        }

        pub fn clear_bezel(&mut self) {
            self.has_bezel = false;
            flux_libretro::set_active_bezel_hole(None);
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
            draw_bezel: bool,
            reflective_bezel: bool,
            draw_overlay: bool,
            color: DisplayColorUniforms,
        ) -> Result<(), String> {
            (self.gl.viewport)(0, 0, self.win_w, self.win_h);
            (self.gl.disable)(GL_BLEND);
            (self.gl.clear_color)(0.0, 0.0, 0.0, 1.0);
            (self.gl.clear)(GL_COLOR_BUFFER_BIT);

            if src_w > 0 && src_h > 0 && src_pixels.len() >= src_w * src_h {
                let sw = src_w as i32;
                let sh = src_h as i32;
                (self.gl.active_texture)(GL_TEXTURE0);
                (self.gl.bind_texture)(GL_TEXTURE_2D, self.game_tex_id);

                if self.game_w != sw || self.game_h != sh {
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
                    self.game_w = sw;
                    self.game_h = sh;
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

                let dst_w = self.win_w.max(1) as usize;
                let dst_h = self.win_h.max(1) as usize;
                let rect = compute_dest_rect(src_w, src_h, aspect_ratio, dst_w, dst_h, aspect_mode);
                let has_margins =
                    rect.0 > 0 || rect.1 > 0 || rect.2 < dst_w || rect.3 < dst_h;

                if reflective_bezel && has_margins {
                    if self.game_linear != Some(true) {
                        (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                        (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                        self.game_linear = Some(true);
                    }
                    (self.gl.use_program)(self.bezel_reflect_program);
                    if self.br_loc_tex >= 0 {
                        (self.gl.uniform_1i)(self.br_loc_tex, 0);
                    }
                    if self.br_loc_rect >= 0 {
                        (self.gl.uniform_4f)(
                            self.br_loc_rect,
                            rect.0 as f32 / dst_w as f32,
                            rect.1 as f32 / dst_h as f32,
                            (rect.0 + rect.2) as f32 / dst_w as f32,
                            (rect.1 + rect.3) as f32 / dst_h as f32,
                        );
                    }
                    self.set_bcsh_tint(self.br_loc_bcsh, self.br_loc_tint, color);
                    self.draw_quad(self.br_loc_pos, self.br_loc_uv, &FULLSCREEN_VERTS);
                }

                let want_linear =
                    matches!(filter, VideoFilter::SharpBilinear | VideoFilter::Scanline);
                if self.game_linear != Some(want_linear) {
                    let mode = if want_linear { GL_LINEAR } else { GL_NEAREST };
                    (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, mode);
                    (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, mode);
                    self.game_linear = Some(want_linear);
                }

                (self.gl.use_program)(self.game_program);
                let verts = dest_rect_to_ndc(rect, dst_w, dst_h);

                if self.game_loc_tex >= 0 {
                    (self.gl.uniform_1i)(self.game_loc_tex, 0);
                }
                if self.game_loc_filter >= 0 {
                    (self.gl.uniform_1i)(self.game_loc_filter, filter_to_uniform(filter));
                }
                if self.game_loc_src_size >= 0 {
                    (self.gl.uniform_2f)(self.game_loc_src_size, src_w as f32, src_h as f32);
                }
                if self.game_loc_dst_size >= 0 {
                    (self.gl.uniform_2f)(
                        self.game_loc_dst_size,
                        rect.2.max(1) as f32,
                        rect.3.max(1) as f32,
                    );
                }
                self.set_bcsh_tint(self.game_loc_bcsh, self.game_loc_tint, color);
                if self.game_loc_handheld_mode >= 0 {
                    (self.gl.uniform_1i)(self.game_loc_handheld_mode, color.handheld_mode);
                }
                if self.game_loc_gb_palette >= 0 {
                    (self.gl.uniform_1i)(self.game_loc_gb_palette, color.gb_palette);
                }
                self.draw_quad(self.game_loc_pos, self.game_loc_uv, &verts);
            }

            let show_bezel = draw_bezel && self.has_bezel && aspect_mode != AspectMode::Full;
            let show_overlay = draw_overlay && self.has_overlay;
            if show_bezel || show_overlay {
                (self.gl.enable)(GL_BLEND);
                (self.gl.blend_func)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
                (self.gl.use_program)(self.overlay_program);
                (self.gl.active_texture)(GL_TEXTURE0);
                if self.ov_loc_tex >= 0 {
                    (self.gl.uniform_1i)(self.ov_loc_tex, 0);
                }
                self.set_bcsh_tint(self.ov_loc_bcsh, self.ov_loc_tint, color);
                if show_bezel {
                    (self.gl.bind_texture)(GL_TEXTURE_2D, self.bezel_tex_id);
                    self.draw_quad(self.ov_loc_pos, self.ov_loc_uv, &FULLSCREEN_VERTS);
                }
                if show_overlay {
                    (self.gl.bind_texture)(GL_TEXTURE_2D, self.overlay_tex_id);
                    self.draw_quad(self.ov_loc_pos, self.ov_loc_uv, &FULLSCREEN_VERTS);
                }
                (self.gl.disable)(GL_BLEND);
            }

            Ok(())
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
    }

    #[test]
    fn filter_uniform_and_shader_sources_are_valid() {
        assert_eq!(filter_to_uniform(VideoFilter::None), 0);
        assert_eq!(filter_to_uniform(VideoFilter::Scanline), 1);
        assert_eq!(filter_to_uniform(VideoFilter::LcdGrid), 2);
        assert_eq!(filter_to_uniform(VideoFilter::SharpBilinear), 3);

        assert!(VERTEX_SHADER_SRC.contains("a_pos"));
        assert!(VERTEX_SHADER_SRC.contains("a_uv"));
        assert!(UI_FRAGMENT_SHADER_SRC.contains("u_bcsh"));
        assert!(UI_FRAGMENT_SHADER_SRC.contains("u_color_tint"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("GL_FRAGMENT_PRECISION_HIGH"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("precision highp float;"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_filter"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_src_size"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_dst_size"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_bcsh"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_color_tint"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_handheld_mode"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("u_gb_palette"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("smoothstep"));
        assert!(GAME_FRAGMENT_SHADER_SRC.contains("c.b, c.g, c.r"));
        assert!(BEZEL_REFLECT_FRAGMENT_SHADER_SRC.contains("GL_FRAGMENT_PRECISION_HIGH"));
        assert!(BEZEL_REFLECT_FRAGMENT_SHADER_SRC.contains("u_rect"));
        assert!(BEZEL_REFLECT_FRAGMENT_SHADER_SRC.contains("u_tex"));
        assert!(BEZEL_REFLECT_FRAGMENT_SHADER_SRC.contains("u_bcsh"));
        assert!(BEZEL_REFLECT_FRAGMENT_SHADER_SRC.contains("u_color_tint"));
        assert!(BEZEL_REFLECT_FRAGMENT_SHADER_SRC.contains("c.b, c.g, c.r"));
        assert!(OVERLAY_FRAGMENT_SHADER_SRC.contains("u_bcsh"));
        assert!(OVERLAY_FRAGMENT_SHADER_SRC.contains("u_color_tint"));
        assert!(OVERLAY_FRAGMENT_SHADER_SRC.contains("c.b, c.g, c.r"));

        let u = DisplayColorUniforms::from_prefs(&flux_mod::DisplayColorPrefs::default(), Some("gba"));
        assert_eq!(u.handheld_mode, 1);
        assert_eq!(u.gb_palette, 0);
        assert_eq!(u.bcsh, [0.0, 1.0, 1.0, 0.0]);
        assert_eq!(u.tint, [1.0, 1.0, 1.0, 1.0]);
    }
}
