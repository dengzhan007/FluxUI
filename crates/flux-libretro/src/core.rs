//! In-process libretro core host (`dlopen` via `libloading`, zero C headers).
//!
//! Implements the 3-tier core discovery strategy:
//! 1. TF card user override (`/mnt/sdcard/Cores/<core>.so`, or `$FLUXUI_CORES_DIR`)
//! 2. Multi-path eMMC probe (`/run/emmc-sys/usr/lib/libretro`, `/run/emmc-sys/usr/lib64/libretro`,
//!    `/usr/lib/libretro`, `/usr/lib/aarch64-linux-gnu/libretro`), optionally triggering a
//!    read-only `baseos-emmc-bridge mount` once if unmounted
//! 3. Clean `LoadError` return so `flux-app` seamlessly falls back to RetroArch.

#[cfg(unix)]
use crate::audio::{LinearResampler, TARGET_AUDIO_RATE};
use crate::ffi::*;
use crate::video::{AspectMode, VideoFilter};
#[cfg(unix)]
use crate::video::{PixelFormat, blit_to_canvas_filtered, convert_raw_frame_to_argb8888, rotate_argb8888};
use libc::c_uint;
#[cfg(unix)]
use libc::{c_char, c_int, c_void};
#[cfg(unix)]
use libloading::Library;
#[cfg(unix)]
use std::cell::Cell;
#[cfg(unix)]
use std::ffi::{CStr, CString};
use std::fmt;
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::ptr;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub const TF_CORES_DIR: &str = "/mnt/sdcard/Cores";
pub const EMMC_BRIDGE_BIN: &str = "/usr/sbin/fluxos-emmc-bridge";
pub const MAX_EXTRACTED_ROM_BYTES: usize = 128 * 1024 * 1024;
pub const TEMP_ROM_CACHE_DIR: &str = "/tmp/fluxui_rom_cache";

pub fn parse_valid_extensions(raw: Option<&str>) -> Vec<String> {
    raw.unwrap_or("")
        .split('|')
        .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Resolve `(need_fullpath, persistent_data)` for `rom_ext` using core-registered
/// `RETRO_ENVIRONMENT_SET_CONTENT_INFO_OVERRIDE` entries, falling back to
/// `(default_need_fullpath, false)` when no override matches.
pub fn resolve_content_info_override(
    overrides: &[(Vec<String>, bool, bool)],
    rom_ext: &str,
    default_need_fullpath: bool,
) -> (bool, bool) {
    let ext = rom_ext.trim().trim_start_matches('.').to_ascii_lowercase();
    if !ext.is_empty() {
        for (exts, need_fullpath, persistent_data) in overrides {
            if exts.iter().any(|e| e == &ext) {
                return (*need_fullpath, *persistent_data);
            }
        }
    }
    (default_need_fullpath, false)
}

/// Extract `(dir, stem, lowercase_ext)` strings for `RetroGameInfoExt`.
pub fn extract_game_info_parts(path: &Path) -> (String, String, String) {
    let dir = path
        .parent()
        .and_then(|p| p.to_str())
        .unwrap_or("")
        .to_string();
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    (dir, name, ext)
}

pub fn is_zip_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

pub fn sanitize_rom_filename(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("rom.bin");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "rom.bin".to_string()
    } else {
        cleaned
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PreparedRom {
    DirectPath { path: PathBuf },
    ExtractedMemory { entry_name: String, bytes: Vec<u8> },
    ExtractedTempFile { path: PathBuf },
}

pub fn prepare_rom_for_core(
    rom_path: &Path,
    valid_extensions: Option<&str>,
    block_extract: bool,
    need_fullpath: bool,
    temp_cache_dir: &Path,
    max_bytes: usize,
) -> Result<PreparedRom, LoadError> {
    if block_extract || !is_zip_path(rom_path) {
        return Ok(PreparedRom::DirectPath {
            path: rom_path.to_path_buf(),
        });
    }

    let valid_exts = parse_valid_extensions(valid_extensions);
    let file = std::fs::File::open(rom_path)
        .map_err(|e| LoadError::RomReadFailed(format!("{}: {e}", rom_path.display())))?;
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(file))
        .map_err(|e| LoadError::RomReadFailed(format!("invalid zip {}: {e}", rom_path.display())))?;

    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|e| LoadError::RomReadFailed(format!("zip entry {idx}: {e}")))?;
        if entry.is_dir() {
            continue;
        }
        let entry_name = entry.name().to_string();
        let entry_ext = Path::new(&entry_name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();

        if !valid_exts.is_empty() && !valid_exts.iter().any(|ext| ext == &entry_ext) {
            continue;
        }
        if entry.size() > max_bytes as u64 {
            return Err(LoadError::RomReadFailed(format!(
                "zip entry '{entry_name}' exceeds {} MiB limit",
                max_bytes / (1024 * 1024)
            )));
        }

        use std::io::Read as _;
        let mut limited = entry.take((max_bytes as u64).saturating_add(1));
        let mut bytes = Vec::new();
        limited
            .read_to_end(&mut bytes)
            .map_err(|e| LoadError::RomReadFailed(format!("failed to decompress '{entry_name}': {e}")))?;
        if bytes.len() > max_bytes {
            return Err(LoadError::RomReadFailed(format!(
                "decompressed '{entry_name}' exceeds {} MiB limit",
                max_bytes / (1024 * 1024)
            )));
        }

        if need_fullpath {
            std::fs::create_dir_all(temp_cache_dir).map_err(|e| {
                LoadError::RomReadFailed(format!("create cache dir {}: {e}", temp_cache_dir.display()))
            })?;
            let fname = format!("{}_{}", std::process::id(), sanitize_rom_filename(&entry_name));
            let dst = temp_cache_dir.join(fname);
            std::fs::write(&dst, &bytes)
                .map_err(|e| LoadError::RomReadFailed(format!("write cache {}: {e}", dst.display())))?;
            return Ok(PreparedRom::ExtractedTempFile { path: dst });
        }

        return Ok(PreparedRom::ExtractedMemory { entry_name, bytes });
    }

    Err(LoadError::RomReadFailed(format!(
        "no matching ROM ({}) found inside {}",
        if valid_exts.is_empty() {
            "*".to_string()
        } else {
            valid_exts.join("|")
        },
        rom_path.display()
    )))
}

pub const DEFAULT_CORE_SEARCH_DIRS: &[&str] = &[
    TF_CORES_DIR,
    "/run/emmc-sys/usr/lib/libretro",
    "/run/emmc-sys/usr/lib64/libretro",
    "/usr/lib/libretro",
    "/usr/lib/aarch64-linux-gnu/libretro",
];

#[derive(Debug)]
pub enum LoadError {
    CoreNotFound(String),
    CoreBusy,
    Dlopen(String),
    MissingSymbol(&'static str),
    UnsupportedApiVersion(u32),
    HwRenderUnsupported,
    InvalidPath(String),
    RomReadFailed(String),
    LoadGameFailed,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CoreNotFound(name) => write!(f, "libretro core not found: {name}"),
            Self::CoreBusy => write!(f, "another libretro core instance is already active"),
            Self::Dlopen(e) => write!(f, "dlopen failed: {e}"),
            Self::MissingSymbol(sym) => write!(f, "missing required libretro symbol: {sym}"),
            Self::UnsupportedApiVersion(v) => write!(f, "unsupported libretro API version: {v}"),
            Self::HwRenderUnsupported => {
                write!(f, "core requested HW_RENDER (3D context), deferring to RetroArch")
            }
            Self::InvalidPath(p) => write!(f, "invalid path for C ABI: {p}"),
            Self::RomReadFailed(e) => write!(f, "failed to read ROM: {e}"),
            Self::LoadGameFailed => write!(f, "retro_load_game returned false"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Host OpenGL ES capability passed to `LibretroCore::load_with_hw` when a live EGL/GLES
/// context is current on the calling thread.
#[derive(Debug, Clone, Copy)]
pub struct HwRenderHost {
    pub active_gles_major: u32,
    pub get_proc_address: RetroHwGetProcAddressFn,
}

/// Snapshot of the offscreen color texture rendered by a `HW_RENDER` core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HwFrameInfo {
    pub tex_id: u32,
    pub fbo_w: u32,
    pub fbo_h: u32,
    pub frame_w: u32,
    pub frame_h: u32,
    pub bottom_left_origin: bool,
}

/// Pure 2-slot ring index state machine for double-buffered `HW_RENDER` offscreen FBOs.
/// Alternates `write_idx` (returned by `get_current_framebuffer()`) and `present_idx`
/// (sampled by the frontend blit pass before `eglSwapBuffers`) so CPU core rendering
/// and GPU rasterization/presentation overlap without serializing on a single FBO.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HwFboRingIndex {
    write_idx: usize,
    present_idx: Option<usize>,
}

#[cfg_attr(not(unix), allow(dead_code))]
impl HwFboRingIndex {
    pub(crate) const fn new() -> Self {
        Self {
            write_idx: 0,
            present_idx: None,
        }
    }

    pub(crate) const fn write_idx(self) -> usize {
        self.write_idx
    }

    pub(crate) const fn present_idx(self) -> Option<usize> {
        self.present_idx
    }

    pub(crate) fn commit_frame(&mut self) -> usize {
        let done = self.write_idx;
        self.present_idx = Some(done);
        self.write_idx = (done + 1) % 2;
        done
    }

    pub(crate) fn reset(&mut self) {
        self.write_idx = 0;
        self.present_idx = None;
    }
}

/// Map a core option key + resolved render scale (`1` / `2` / `3`) to the exact option value
/// expected by Pocket AIS libretro cores. Returns `None` if `key` is not a resolution option.
pub fn render_scale_core_var(key: &str, scale: u8) -> Option<&'static str> {
    let s = scale.clamp(1, 3);
    match key {
        "ppsspp_internal_resolution" => Some(match s {
            1 => "480x272",
            2 => "960x544",
            _ => "1440x816",
        }),
        "flycast_internal_resolution" => Some(match s {
            1 => "640x480",
            2 => "1280x960",
            _ => "1920x1440",
        }),
        "pcsx_rearmed_neon_enhancement_enable" => Some(if s <= 1 { "disabled" } else { "enabled" }),
        "pcsx_rearmed_neon_enhancement_no_main" => Some("disabled"),
        "duckstation_GPU.ResolutionScale" => Some(match s {
            1 => "1",
            2 => "2",
            _ => "3",
        }),
        "yabasanshiro_resolution_mode" => Some(match s {
            1 => "original",
            2 => "2x",
            _ => "4x",
        }),
        "yabasanshiro_rbg_resolution_mode" => Some(match s {
            1 => "original",
            2 => "2x",
            _ => "720p",
        }),
        "mupen64plus-43screensize" | "parallel-n64-screensize" => Some(match s {
            1 => "320x240",
            2 => "640x480",
            _ => "960x720",
        }),
        "melonds_opengl_resolution" => Some(match s {
            1 => "1x native (256 x 192)",
            2 => "2x native (512 x 384)",
            _ => "3x native (768 x 576)",
        }),
        _ => None,
    }
}

/// Return whether changing resolution scale on `core_name` requires restarting the core.
pub fn core_requires_restart_for_scale(core_name: &str) -> bool {
    let lower = core_name.to_ascii_lowercase();
    lower.contains("yabasanshiro") || lower.contains("parallel_n64") || lower.contains("parallel-n64")
}

/// Minimum offscreen FBO dimensions reserved for a given render scale so mid-game `1x -> 2x/3x`
/// switches grow the 2-FBO ring proactively without clipping or black frames.
pub fn min_fbo_dims_for_scale(scale: u8) -> (u32, u32) {
    match scale.clamp(1, 3) {
        1 => (640, 480),
        2 => (1280, 960),
        _ => (1920, 1440),
    }
}

/// Parse semicolon-separated `KEY=VALUE` core option overrides from `FLUXUI_CORE_OPTS`.
pub fn parse_core_opt_overrides(raw: &str) -> Vec<(String, String)> {
    raw.split(';')
        .filter_map(|pair| {
            let trimmed = pair.trim();
            if trimmed.is_empty() {
                return None;
            }
            let (k, v) = trimmed.split_once('=')?;
            let key = k.trim();
            let val = v.trim();
            if key.is_empty() {
                return None;
            }
            Some((key.to_string(), val.to_string()))
        })
        .collect()
}

/// Return whether a requested libretro HW context type can be served by an active GLES context.
pub fn hw_context_supported(
    context_type: c_uint,
    version_major: c_uint,
    active_gles_major: u32,
) -> bool {
    match context_type {
        RETRO_HW_CONTEXT_OPENGLES2 => active_gles_major >= 2,
        RETRO_HW_CONTEXT_OPENGLES3 => active_gles_major >= 3,
        RETRO_HW_CONTEXT_OPENGLES_VERSION => {
            version_major >= 2 && version_major <= active_gles_major
        }
        _ => false,
    }
}

/// Continuous Joypad + optional analog stick state polled by libretro cores.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JoypadState {
    pub b: bool,
    pub y: bool,
    pub select: bool,
    pub start: bool,
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub a: bool,
    pub x: bool,
    pub l: bool,
    pub r: bool,
    pub l2: bool,
    pub r2: bool,
    pub l3: bool,
    pub r3: bool,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
    pub l2_analog: i16,
    pub r2_analog: i16,
}

impl JoypadState {
    #[inline]
    pub fn button_state(&self, id: c_uint) -> i16 {
        let pressed = match id {
            RETRO_DEVICE_ID_JOYPAD_B => self.b,
            RETRO_DEVICE_ID_JOYPAD_Y => self.y,
            RETRO_DEVICE_ID_JOYPAD_SELECT => self.select,
            RETRO_DEVICE_ID_JOYPAD_START => self.start,
            RETRO_DEVICE_ID_JOYPAD_UP => self.up,
            RETRO_DEVICE_ID_JOYPAD_DOWN => self.down,
            RETRO_DEVICE_ID_JOYPAD_LEFT => self.left,
            RETRO_DEVICE_ID_JOYPAD_RIGHT => self.right,
            RETRO_DEVICE_ID_JOYPAD_A => self.a,
            RETRO_DEVICE_ID_JOYPAD_X => self.x,
            RETRO_DEVICE_ID_JOYPAD_L => self.l,
            RETRO_DEVICE_ID_JOYPAD_R => self.r,
            RETRO_DEVICE_ID_JOYPAD_L2 => self.l2,
            RETRO_DEVICE_ID_JOYPAD_R2 => self.r2,
            RETRO_DEVICE_ID_JOYPAD_L3 => self.l3,
            RETRO_DEVICE_ID_JOYPAD_R3 => self.r3,
            _ => false,
        };
        if pressed { 1 } else { 0 }
    }

    #[inline]
    pub fn analog_state(&self, index: c_uint, id: c_uint) -> i16 {
        match (index, id) {
            (RETRO_DEVICE_INDEX_ANALOG_LEFT, RETRO_DEVICE_ID_ANALOG_X) => self.lx,
            (RETRO_DEVICE_INDEX_ANALOG_LEFT, RETRO_DEVICE_ID_ANALOG_Y) => self.ly,
            (RETRO_DEVICE_INDEX_ANALOG_RIGHT, RETRO_DEVICE_ID_ANALOG_X) => self.rx,
            (RETRO_DEVICE_INDEX_ANALOG_RIGHT, RETRO_DEVICE_ID_ANALOG_Y) => self.ry,
            (RETRO_DEVICE_INDEX_ANALOG_BUTTON, RETRO_DEVICE_ID_JOYPAD_L2) => self.l2_analog,
            (RETRO_DEVICE_INDEX_ANALOG_BUTTON, RETRO_DEVICE_ID_JOYPAD_R2) => self.r2_analog,
            _ => 0,
        }
    }
}

/// Resolve a libretro core `.so` across an ordered list of directories.
/// Earlier directories take precedence (e.g. TF card `/mnt/sdcard/Cores` > eMMC paths).
pub fn resolve_core_path_in(core_name: &str, search_dirs: &[PathBuf]) -> Option<PathBuf> {
    let trimmed = core_name.trim();
    if trimmed.is_empty() {
        return None;
    }

    let raw_path = Path::new(trimmed);
    let file_name = raw_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(trimmed);

    let mut candidates = Vec::with_capacity(2);
    candidates.push(file_name.to_string());
    if !file_name.ends_with(".so") {
        candidates.push(format!("{file_name}.so"));
    }

    for dir in search_dirs {
        for cand in &candidates {
            let p = dir.join(cand);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    if raw_path.is_absolute() && raw_path.is_file() {
        return Some(raw_path.to_path_buf());
    }

    None
}

/// Default 3-tier core resolver for Pocket AIS / BaseOS:
/// 1. `$FLUXUI_CORES_DIR` (if set) and `/mnt/sdcard/Cores`
/// 2. Multi-path eMMC libretro directories
/// 3. If not found and `/usr/sbin/baseos-emmc-bridge` exists, triggers a single read-only
///    `baseos-emmc-bridge mount` and probes once more.
pub fn resolve_core_path(core_name: &str) -> Option<PathBuf> {
    let mut dirs = Vec::with_capacity(DEFAULT_CORE_SEARCH_DIRS.len() + 1);
    if let Some(custom) = std::env::var_os("FLUXUI_CORES_DIR") {
        if !custom.is_empty() {
            dirs.push(PathBuf::from(custom));
        }
    }
    for d in DEFAULT_CORE_SEARCH_DIRS {
        let pb = PathBuf::from(d);
        if !dirs.contains(&pb) {
            dirs.push(pb);
        }
    }

    if let Some(found) = resolve_core_path_in(core_name, &dirs) {
        return Some(found);
    }

    #[cfg(unix)]
    if Path::new(EMMC_BRIDGE_BIN).exists() {
        let _ = std::process::Command::new(EMMC_BRIDGE_BIN)
            .arg("mount")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        return resolve_core_path_in(core_name, &dirs);
    }

    None
}

#[cfg(unix)]
mod unix_core {
    use super::*;

    static CORE_ACTIVE: AtomicBool = AtomicBool::new(false);
    static ACTIVE_HW_FBO: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn hw_get_current_framebuffer() -> usize {
        ACTIVE_HW_FBO.load(Ordering::Acquire)
    }

    const GL_FRAMEBUFFER: c_uint = 0x8D40;
    const GL_FRAMEBUFFER_COMPLETE: c_uint = 0x8CD5;
    const GL_COLOR_ATTACHMENT0: c_uint = 0x8CE0;
    const GL_DEPTH_ATTACHMENT: c_uint = 0x8D00;
    const GL_STENCIL_ATTACHMENT: c_uint = 0x8D20;
    const GL_DEPTH_STENCIL_ATTACHMENT: c_uint = 0x821A;
    const GL_RENDERBUFFER: c_uint = 0x8D41;
    const GL_DEPTH24_STENCIL8: c_uint = 0x88F0;
    const GL_DEPTH_COMPONENT24: c_uint = 0x81A6;
    const GL_DEPTH_COMPONENT16: c_uint = 0x81A5;
    const GL_STENCIL_INDEX8: c_uint = 0x8D48;
    const GL_TEXTURE_2D: c_uint = 0x0DE1;
    const GL_TEXTURE0: c_uint = 0x84C0;
    const GL_RGBA: c_uint = 0x1908;
    const GL_UNSIGNED_BYTE: c_uint = 0x1401;
    const GL_TEXTURE_MIN_FILTER: c_uint = 0x2801;
    const GL_TEXTURE_MAG_FILTER: c_uint = 0x2800;
    const GL_TEXTURE_WRAP_S: c_uint = 0x2802;
    const GL_TEXTURE_WRAP_T: c_uint = 0x2803;
    const GL_LINEAR: c_int = 0x2601;
    const GL_CLAMP_TO_EDGE: c_int = 0x812F;
    const GL_MAX_TEXTURE_SIZE: c_uint = 0x0D33;
    const GL_COLOR_BUFFER_BIT: c_uint = 0x4000;
    const GL_DEPTH_BUFFER_BIT: c_uint = 0x0100;
    const GL_STENCIL_BUFFER_BIT: c_uint = 0x0400;
    const GL_DEPTH_TEST: c_uint = 0x0B71;
    const GL_STENCIL_TEST: c_uint = 0x0B90;
    const GL_CULL_FACE: c_uint = 0x0B44;
    const GL_SCISSOR_TEST: c_uint = 0x0C11;
    const GL_ARRAY_BUFFER: c_uint = 0x8892;
    const GL_ELEMENT_ARRAY_BUFFER: c_uint = 0x8893;

    #[derive(Clone, Copy)]
    struct HwGlFns {
        gen_framebuffers: unsafe extern "C" fn(c_int, *mut c_uint),
        delete_framebuffers: unsafe extern "C" fn(c_int, *const c_uint),
        bind_framebuffer: unsafe extern "C" fn(c_uint, c_uint),
        framebuffer_texture_2d: unsafe extern "C" fn(c_uint, c_uint, c_uint, c_uint, c_int),
        framebuffer_renderbuffer: unsafe extern "C" fn(c_uint, c_uint, c_uint, c_uint),
        check_framebuffer_status: unsafe extern "C" fn(c_uint) -> c_uint,
        gen_textures: unsafe extern "C" fn(c_int, *mut c_uint),
        delete_textures: unsafe extern "C" fn(c_int, *const c_uint),
        bind_texture: unsafe extern "C" fn(c_uint, c_uint),
        tex_image_2d: unsafe extern "C" fn(
            c_uint,
            c_int,
            c_int,
            c_int,
            c_int,
            c_int,
            c_uint,
            c_uint,
            *const c_void,
        ),
        tex_parameteri: unsafe extern "C" fn(c_uint, c_uint, c_int),
        gen_renderbuffers: unsafe extern "C" fn(c_int, *mut c_uint),
        delete_renderbuffers: unsafe extern "C" fn(c_int, *const c_uint),
        bind_renderbuffer: unsafe extern "C" fn(c_uint, c_uint),
        renderbuffer_storage: unsafe extern "C" fn(c_uint, c_uint, c_int, c_int),
        get_integerv: unsafe extern "C" fn(c_uint, *mut c_int),
        clear_color: Option<unsafe extern "C" fn(f32, f32, f32, f32)>,
        clear: Option<unsafe extern "C" fn(c_uint)>,
        disable: Option<unsafe extern "C" fn(c_uint)>,
        color_mask: Option<unsafe extern "C" fn(u8, u8, u8, u8)>,
        active_texture: Option<unsafe extern "C" fn(c_uint)>,
        bind_buffer: Option<unsafe extern "C" fn(c_uint, c_uint)>,
        bind_vertex_array: Option<unsafe extern "C" fn(c_uint)>,
        flush: Option<unsafe extern "C" fn()>,
        finish: Option<unsafe extern "C" fn()>,
        get_error: Option<unsafe extern "C" fn() -> c_uint>,
    }

    impl HwGlFns {
        unsafe fn load(gpa: RetroHwGetProcAddressFn) -> Result<Self, LoadError> {
            macro_rules! req {
                ($name:literal, $label:literal, $ty:ty) => {{
                    let p = gpa($name.as_ptr() as *const c_char);
                    if p.is_null() {
                        return Err(LoadError::Dlopen(format!(
                            "HW_RENDER missing GL symbol: {}",
                            $label
                        )));
                    }
                    std::mem::transmute::<*const c_void, $ty>(p)
                }};
            }
            macro_rules! opt {
                ($name:literal, $ty:ty) => {{
                    let p = gpa($name.as_ptr() as *const c_char);
                    if p.is_null() {
                        None
                    } else {
                        Some(std::mem::transmute::<*const c_void, $ty>(p))
                    }
                }};
            }
            Ok(Self {
                gen_framebuffers: req!(
                    b"glGenFramebuffers\0",
                    "glGenFramebuffers",
                    unsafe extern "C" fn(c_int, *mut c_uint)
                ),
                delete_framebuffers: req!(
                    b"glDeleteFramebuffers\0",
                    "glDeleteFramebuffers",
                    unsafe extern "C" fn(c_int, *const c_uint)
                ),
                bind_framebuffer: req!(
                    b"glBindFramebuffer\0",
                    "glBindFramebuffer",
                    unsafe extern "C" fn(c_uint, c_uint)
                ),
                framebuffer_texture_2d: req!(
                    b"glFramebufferTexture2D\0",
                    "glFramebufferTexture2D",
                    unsafe extern "C" fn(c_uint, c_uint, c_uint, c_uint, c_int)
                ),
                framebuffer_renderbuffer: req!(
                    b"glFramebufferRenderbuffer\0",
                    "glFramebufferRenderbuffer",
                    unsafe extern "C" fn(c_uint, c_uint, c_uint, c_uint)
                ),
                check_framebuffer_status: req!(
                    b"glCheckFramebufferStatus\0",
                    "glCheckFramebufferStatus",
                    unsafe extern "C" fn(c_uint) -> c_uint
                ),
                gen_textures: req!(
                    b"glGenTextures\0",
                    "glGenTextures",
                    unsafe extern "C" fn(c_int, *mut c_uint)
                ),
                delete_textures: req!(
                    b"glDeleteTextures\0",
                    "glDeleteTextures",
                    unsafe extern "C" fn(c_int, *const c_uint)
                ),
                bind_texture: req!(
                    b"glBindTexture\0",
                    "glBindTexture",
                    unsafe extern "C" fn(c_uint, c_uint)
                ),
                tex_image_2d: req!(
                    b"glTexImage2D\0",
                    "glTexImage2D",
                    unsafe extern "C" fn(
                        c_uint,
                        c_int,
                        c_int,
                        c_int,
                        c_int,
                        c_int,
                        c_uint,
                        c_uint,
                        *const c_void,
                    )
                ),
                tex_parameteri: req!(
                    b"glTexParameteri\0",
                    "glTexParameteri",
                    unsafe extern "C" fn(c_uint, c_uint, c_int)
                ),
                gen_renderbuffers: req!(
                    b"glGenRenderbuffers\0",
                    "glGenRenderbuffers",
                    unsafe extern "C" fn(c_int, *mut c_uint)
                ),
                delete_renderbuffers: req!(
                    b"glDeleteRenderbuffers\0",
                    "glDeleteRenderbuffers",
                    unsafe extern "C" fn(c_int, *const c_uint)
                ),
                bind_renderbuffer: req!(
                    b"glBindRenderbuffer\0",
                    "glBindRenderbuffer",
                    unsafe extern "C" fn(c_uint, c_uint)
                ),
                renderbuffer_storage: req!(
                    b"glRenderbufferStorage\0",
                    "glRenderbufferStorage",
                    unsafe extern "C" fn(c_uint, c_uint, c_int, c_int)
                ),
                get_integerv: req!(
                    b"glGetIntegerv\0",
                    "glGetIntegerv",
                    unsafe extern "C" fn(c_uint, *mut c_int)
                ),
                clear_color: opt!(
                    b"glClearColor\0",
                    unsafe extern "C" fn(f32, f32, f32, f32)
                ),
                clear: opt!(b"glClear\0", unsafe extern "C" fn(c_uint)),
                disable: opt!(b"glDisable\0", unsafe extern "C" fn(c_uint)),
                color_mask: opt!(b"glColorMask\0", unsafe extern "C" fn(u8, u8, u8, u8)),
                active_texture: opt!(b"glActiveTexture\0", unsafe extern "C" fn(c_uint)),
                bind_buffer: opt!(b"glBindBuffer\0", unsafe extern "C" fn(c_uint, c_uint)),
                bind_vertex_array: opt!(b"glBindVertexArray\0", unsafe extern "C" fn(c_uint)),
                flush: opt!(b"glFlush\0", unsafe extern "C" fn()),
                finish: opt!(b"glFinish\0", unsafe extern "C" fn()),
                get_error: opt!(b"glGetError\0", unsafe extern "C" fn() -> c_uint),
            })
        }
    }

    #[derive(Clone, Copy, Default)]
    struct HwFboSlot {
        fbo_id: c_uint,
        color_tex_id: c_uint,
        depth_rbo_id: c_uint,
        stencil_rbo_id: c_uint,
        packed_ds: bool,
    }

    pub(super) struct HwFboState {
        gl: HwGlFns,
        slots: [HwFboSlot; 2],
        ring: HwFboRingIndex,
        fbo_w: u32,
        fbo_h: u32,
        max_tex_size: u32,
        depth: bool,
        stencil: bool,
        active_gles_major: u32,
        bottom_left_origin: bool,
        frame_w: u32,
        frame_h: u32,
        frame_ready: bool,
        single_fbo_mode: bool,
        debug_err_frames: u8,
        logged_first_frame: bool,
    }

    impl HwFboState {
        unsafe fn clamp_dims(max_tex_size: u32, w: u32, h: u32) -> (u32, u32) {
            let cap = max_tex_size.clamp(640, 4096);
            (w.clamp(640, cap), h.clamp(480, cap))
        }

        unsafe fn configure_slot_attachments(
            &mut self,
            slot_idx: usize,
            w: u32,
            h: u32,
        ) -> Result<(), LoadError> {
            let iw = w as c_int;
            let ih = h as c_int;
            let fbo_id = self.slots[slot_idx].fbo_id;
            let color_tex_id = self.slots[slot_idx].color_tex_id;

            (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, fbo_id);
            (self.gl.bind_texture)(GL_TEXTURE_2D, color_tex_id);
            (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (self.gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            (self.gl.tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as c_int,
                iw,
                ih,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                ptr::null(),
            );
            (self.gl.framebuffer_texture_2d)(
                GL_FRAMEBUFFER,
                GL_COLOR_ATTACHMENT0,
                GL_TEXTURE_2D,
                color_tex_id,
                0,
            );

            if self.slots[slot_idx].depth_rbo_id != 0 {
                let d = self.slots[slot_idx].depth_rbo_id;
                (self.gl.delete_renderbuffers)(1, &d);
                self.slots[slot_idx].depth_rbo_id = 0;
            }
            if self.slots[slot_idx].stencil_rbo_id != 0 {
                let s = self.slots[slot_idx].stencil_rbo_id;
                (self.gl.delete_renderbuffers)(1, &s);
                self.slots[slot_idx].stencil_rbo_id = 0;
            }
            self.slots[slot_idx].packed_ds = false;

            if self.depth && self.stencil && self.active_gles_major >= 3 {
                let mut rbo: c_uint = 0;
                (self.gl.gen_renderbuffers)(1, &mut rbo);
                (self.gl.bind_renderbuffer)(GL_RENDERBUFFER, rbo);
                (self.gl.renderbuffer_storage)(GL_RENDERBUFFER, GL_DEPTH24_STENCIL8, iw, ih);
                (self.gl.framebuffer_renderbuffer)(
                    GL_FRAMEBUFFER,
                    GL_DEPTH_STENCIL_ATTACHMENT,
                    GL_RENDERBUFFER,
                    rbo,
                );
                if (self.gl.check_framebuffer_status)(GL_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE {
                    self.slots[slot_idx].depth_rbo_id = rbo;
                    self.slots[slot_idx].packed_ds = true;
                } else {
                    (self.gl.framebuffer_renderbuffer)(
                        GL_FRAMEBUFFER,
                        GL_DEPTH_STENCIL_ATTACHMENT,
                        GL_RENDERBUFFER,
                        0,
                    );
                    (self.gl.delete_renderbuffers)(1, &rbo);
                }
            }

            if !self.slots[slot_idx].packed_ds && self.depth {
                let mut rbo: c_uint = 0;
                (self.gl.gen_renderbuffers)(1, &mut rbo);
                (self.gl.bind_renderbuffer)(GL_RENDERBUFFER, rbo);
                let fmt = if self.active_gles_major >= 3 {
                    GL_DEPTH_COMPONENT24
                } else {
                    GL_DEPTH_COMPONENT16
                };
                (self.gl.renderbuffer_storage)(GL_RENDERBUFFER, fmt, iw, ih);
                (self.gl.framebuffer_renderbuffer)(
                    GL_FRAMEBUFFER,
                    GL_DEPTH_ATTACHMENT,
                    GL_RENDERBUFFER,
                    rbo,
                );
                if self.active_gles_major >= 3
                    && (self.gl.check_framebuffer_status)(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE
                {
                    (self.gl.renderbuffer_storage)(
                        GL_RENDERBUFFER,
                        GL_DEPTH_COMPONENT16,
                        iw,
                        ih,
                    );
                }
                self.slots[slot_idx].depth_rbo_id = rbo;
            }

            if !self.slots[slot_idx].packed_ds && self.stencil {
                let mut rbo: c_uint = 0;
                (self.gl.gen_renderbuffers)(1, &mut rbo);
                (self.gl.bind_renderbuffer)(GL_RENDERBUFFER, rbo);
                (self.gl.renderbuffer_storage)(GL_RENDERBUFFER, GL_STENCIL_INDEX8, iw, ih);
                (self.gl.framebuffer_renderbuffer)(
                    GL_FRAMEBUFFER,
                    GL_STENCIL_ATTACHMENT,
                    GL_RENDERBUFFER,
                    rbo,
                );
                self.slots[slot_idx].stencil_rbo_id = rbo;
            }

            let status = (self.gl.check_framebuffer_status)(GL_FRAMEBUFFER);
            if status != GL_FRAMEBUFFER_COMPLETE {
                (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
                return Err(LoadError::Dlopen(format!(
                    "HW_RENDER FBO slot {slot_idx} incomplete (status=0x{status:x}, {w}x{h})"
                )));
            }

            let mut clear_mask = GL_COLOR_BUFFER_BIT;
            if self.depth {
                clear_mask |= GL_DEPTH_BUFFER_BIT;
            }
            if self.stencil {
                clear_mask |= GL_STENCIL_BUFFER_BIT;
            }
            if let Some(cc) = self.gl.clear_color {
                cc(0.0, 0.0, 0.0, 1.0);
            }
            if let Some(cl) = self.gl.clear {
                cl(clear_mask);
            }
            (self.gl.bind_renderbuffer)(GL_RENDERBUFFER, 0);
            (self.gl.bind_texture)(GL_TEXTURE_2D, 0);
            (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
            Ok(())
        }

        unsafe fn configure_all_slots(&mut self, w: u32, h: u32) -> Result<(), LoadError> {
            self.configure_slot_attachments(0, w, h)?;
            self.configure_slot_attachments(1, w, h)?;
            self.fbo_w = w;
            self.fbo_h = h;
            Ok(())
        }

        unsafe fn create(
            host: HwRenderHost,
            depth: bool,
            stencil: bool,
            bottom_left_origin: bool,
            req_w: u32,
            req_h: u32,
        ) -> Result<Self, LoadError> {
            let gl = HwGlFns::load(host.get_proc_address)?;
            let mut max_tex: c_int = 2048;
            (gl.get_integerv)(GL_MAX_TEXTURE_SIZE, &mut max_tex);
            let max_tex_size = max_tex.max(640) as u32;
            let (w, h) = Self::clamp_dims(max_tex_size, req_w, req_h);

            let mut fbo_ids = [0 as c_uint; 2];
            let mut tex_ids = [0 as c_uint; 2];
            (gl.gen_framebuffers)(2, fbo_ids.as_mut_ptr());
            (gl.gen_textures)(2, tex_ids.as_mut_ptr());

            let single_fbo_mode = std::env::var("FLUXUI_HW_SINGLE_FBO").is_ok_and(|v| v == "1");
            let mut st = Self {
                gl,
                slots: [
                    HwFboSlot {
                        fbo_id: fbo_ids[0],
                        color_tex_id: tex_ids[0],
                        ..HwFboSlot::default()
                    },
                    HwFboSlot {
                        fbo_id: fbo_ids[1],
                        color_tex_id: tex_ids[1],
                        ..HwFboSlot::default()
                    },
                ],
                ring: HwFboRingIndex::new(),
                fbo_w: 0,
                fbo_h: 0,
                max_tex_size,
                depth,
                stencil,
                active_gles_major: host.active_gles_major,
                bottom_left_origin,
                frame_w: 0,
                frame_h: 0,
                frame_ready: false,
                single_fbo_mode,
                debug_err_frames: 0,
                logged_first_frame: false,
            };
            if let Err(err) = st.configure_all_slots(w, h) {
                st.destroy();
                return Err(err);
            }
            ACTIVE_HW_FBO.store(st.slots[st.ring.write_idx()].fbo_id as usize, Ordering::Release);
            eprintln!(
                "FluxUI HW_RENDER FBO ring ready: [{}/tex={}, {}/tex={}] {}x{} (depth={} stencil={} packed_ds={} bottom_left={} ES{}.0 max_tex={} flush={} single_fbo={})",
                st.slots[0].fbo_id,
                st.slots[0].color_tex_id,
                st.slots[1].fbo_id,
                st.slots[1].color_tex_id,
                st.fbo_w,
                st.fbo_h,
                st.depth,
                st.stencil,
                st.slots[0].packed_ds && st.slots[1].packed_ds,
                st.bottom_left_origin,
                st.active_gles_major,
                st.max_tex_size,
                st.gl.flush.is_some(),
                st.single_fbo_mode
            );
            Ok(st)
        }

        unsafe fn ensure_capacity(&mut self, req_w: u32, req_h: u32) {
            if req_w <= self.fbo_w && req_h <= self.fbo_h {
                return;
            }
            let target_w = req_w.max(self.fbo_w);
            let target_h = req_h.max(self.fbo_h);
            let (nw, nh) = Self::clamp_dims(self.max_tex_size, target_w, target_h);
            if nw == self.fbo_w && nh == self.fbo_h {
                return;
            }
            // Wait for any in-flight GPU work referencing the old FBO color/depth attachments
            // before reallocating both slots during a rare mid-game resolution bump.
            (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
            if let Some(finish) = self.gl.finish {
                finish();
            }
            match self.configure_all_slots(nw, nh) {
                Ok(()) => {
                    self.ring.reset();
                    self.frame_ready = false;
                    ACTIVE_HW_FBO.store(
                        self.slots[self.ring.write_idx()].fbo_id as usize,
                        Ordering::Release,
                    );
                    eprintln!(
                        "FluxUI HW_RENDER FBO ring resized: [{}, {}] -> {}x{}",
                        self.slots[0].fbo_id, self.slots[1].fbo_id, self.fbo_w, self.fbo_h
                    );
                }
                Err(err) => {
                    eprintln!("FluxUI HW_RENDER FBO ring resize failed: {err}");
                }
            }
        }

        /// Called on `RETRO_HW_FRAME_BUFFER_VALID`: latch `present_idx`, swap `ACTIVE_HW_FBO`
        /// to the alternate ring slot (unless `FLUXUI_HW_SINGLE_FBO=1`), and issue non-blocking
        /// `glFlush()` so the GPU kicks off rasterization immediately while the CPU prepares the
        /// next frame.
        unsafe fn commit_presented_frame(&mut self, w: u32, h: u32) -> usize {
            let present_idx = if self.single_fbo_mode {
                self.ring.reset();
                let done = self.ring.commit_frame();
                self.ring.reset();
                self.ring.present_idx = Some(done);
                done
            } else {
                self.ring.commit_frame()
            };
            self.frame_w = w;
            self.frame_h = h;
            self.frame_ready = true;
            ACTIVE_HW_FBO.store(
                self.slots[self.ring.write_idx()].fbo_id as usize,
                Ordering::Release,
            );
            if let Some(flush) = self.gl.flush {
                flush();
            }
            if self.debug_err_frames < 5
                && std::env::var("FLUXUI_LIBRETRO_LOG").is_ok_and(|v| v == "1")
            {
                self.debug_err_frames += 1;
                if let Some(get_err) = self.gl.get_error {
                    let err = get_err();
                    if err != 0 {
                        eprintln!(
                            "FluxUI libretro: GL error 0x{err:x} after HW frame #{} (slot={present_idx} {w}x{h})",
                            self.debug_err_frames
                        );
                    }
                }
            }
            present_idx
        }

        unsafe fn reset_gl_baseline(&self) {
            if let Some(f) = self.gl.bind_vertex_array {
                f(0);
            }
            if let Some(f) = self.gl.bind_buffer {
                f(GL_ARRAY_BUFFER, 0);
                f(GL_ELEMENT_ARRAY_BUFFER, 0);
            }
            (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
            if let Some(d) = self.gl.disable {
                d(GL_DEPTH_TEST);
                d(GL_STENCIL_TEST);
                d(GL_CULL_FACE);
                d(GL_SCISSOR_TEST);
            }
            if let Some(cm) = self.gl.color_mask {
                cm(1, 1, 1, 1);
            }
            if let Some(at) = self.gl.active_texture {
                at(GL_TEXTURE0);
            }
        }

        fn frame_info(&self) -> Option<HwFrameInfo> {
            let idx = self.ring.present_idx()?;
            let tex_id = self.slots[idx].color_tex_id;
            if !self.frame_ready || self.frame_w == 0 || self.frame_h == 0 || tex_id == 0 {
                return None;
            }
            Some(HwFrameInfo {
                tex_id,
                fbo_w: self.fbo_w,
                fbo_h: self.fbo_h,
                frame_w: self.frame_w.min(self.fbo_w),
                frame_h: self.frame_h.min(self.fbo_h),
                bottom_left_origin: self.bottom_left_origin,
            })
        }

        unsafe fn destroy(&mut self) {
            let cur = ACTIVE_HW_FBO.load(Ordering::Acquire);
            if cur == self.slots[0].fbo_id as usize || cur == self.slots[1].fbo_id as usize {
                ACTIVE_HW_FBO.store(0, Ordering::Release);
            }
            (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, 0);
            for slot in &mut self.slots {
                if slot.depth_rbo_id != 0 {
                    let d = slot.depth_rbo_id;
                    (self.gl.delete_renderbuffers)(1, &d);
                    slot.depth_rbo_id = 0;
                }
                if slot.stencil_rbo_id != 0 {
                    let s = slot.stencil_rbo_id;
                    (self.gl.delete_renderbuffers)(1, &s);
                    slot.stencil_rbo_id = 0;
                }
                if slot.color_tex_id != 0 {
                    let t = slot.color_tex_id;
                    (self.gl.delete_textures)(1, &t);
                    slot.color_tex_id = 0;
                }
                if slot.fbo_id != 0 {
                    let f = slot.fbo_id;
                    (self.gl.delete_framebuffers)(1, &f);
                    slot.fbo_id = 0;
                }
                slot.packed_ds = false;
            }
            self.ring.reset();
            self.frame_ready = false;
        }
    }

    thread_local! {
        pub(super) static ACTIVE_CTX: Cell<*mut CallbackContext> = const { Cell::new(ptr::null_mut()) };
    }

    pub(super) struct RawNetpacket {
        pub from_id: u16,
        pub to_id: u16,
        pub flags: u32,
        pub payload: Vec<u8>,
    }

    pub(super) struct GameInfoExtStorage {
        _full_path: CString,
        _dir: CString,
        _name: CString,
        _ext: CString,
        rom_buf: Option<Vec<u8>>,
        pub(super) info: RetroGameInfoExt,
    }

    impl GameInfoExtStorage {
        pub(super) fn new(
            full_path: CString,
            dir: CString,
            name: CString,
            ext: CString,
            rom_buf: Option<Vec<u8>>,
            persistent_data: bool,
        ) -> Self {
            let (data, size) = match &rom_buf {
                Some(bytes) => (bytes.as_ptr() as *const c_void, bytes.len()),
                None => (ptr::null(), 0),
            };
            let info = RetroGameInfoExt {
                full_path: full_path.as_ptr(),
                archive_path: ptr::null(),
                archive_file: ptr::null(),
                dir: dir.as_ptr(),
                name: name.as_ptr(),
                ext: ext.as_ptr(),
                meta: ptr::null(),
                data,
                size,
                file_in_archive: false,
                persistent_data: persistent_data && rom_buf.is_some(),
            };
            Self {
                _full_path: full_path,
                _dir: dir,
                _name: name,
                _ext: ext,
                rom_buf,
                info,
            }
        }

        pub(super) fn release_non_persistent_rom(&mut self) {
            if !self.info.persistent_data {
                self.info.data = ptr::null();
                self.info.size = 0;
                self.rom_buf = None;
            }
        }
    }

    pub(super) struct CallbackContext {
    system_dir: CString,
    save_dir: CString,
    core_path: CString,
    content_overrides: Vec<(Vec<String>, bool, bool)>,
    game_info_ext: Option<Box<GameInfoExtStorage>>,
    pixel_format: PixelFormat,
    hw_host: Option<HwRenderHost>,
    hw_callback: Option<RetroHwRenderCallback>,
    hw_render_requested: bool,
    hw_render_enabled: bool,
    hw_fbo: Option<HwFboState>,
    hw_resize_pending: bool,
    shutdown_requested: bool,
    av_info: RetroSystemAvInfo,
    av_info_dirty: bool,
    inputs: [JoypadState; 4],
    netpacket: Option<RetroNetpacketCallback>,
    disk_control: Option<RetroDiskControlExtCallback>,
    netpacket_protocol_version: Option<String>,
    netpacket_started: bool,
    netpacket_local_id: u16,
    netpacket_tx: Vec<RawNetpacket>,
    netpacket_rx: Vec<RawNetpacket>,
    frame_pixels: Vec<u32>,
    frame_width: usize,
    frame_height: usize,
    rotation: u32,
    extra_rotation: u32,
    rotate_scratch: Vec<u32>,
    last_raw_w: usize,
    last_raw_h: usize,
    last_raw_pitch: usize,
    raw_audio_buf: Vec<i16>,
    resampled_audio_buf: Vec<i16>,
    logged_unhandled_envs: Vec<c_uint>,
    render_scale: u8,
    core_opt_overrides: Vec<(String, CString)>,
    variables_updated: bool,
    frame_time_cb: Option<RetroFrameTimeCallback>,
    audio_cb: Option<RetroAudioCallback>,
}

impl CallbackContext {
    pub(super) fn new(
        system_dir: CString,
        save_dir: CString,
        core_path: CString,
        hw_host: Option<HwRenderHost>,
    ) -> Self {
        let mut core_opt_overrides = Vec::new();
        if let Ok(raw) = std::env::var("FLUXUI_CORE_OPTS") {
            for (k, v) in parse_core_opt_overrides(&raw) {
                if let Ok(cv) = CString::new(v.as_bytes()) {
                    core_opt_overrides.push((k, cv));
                }
            }
        }
        Self {
            system_dir,
            save_dir,
            core_path,
            content_overrides: Vec::new(),
            game_info_ext: None,
            pixel_format: PixelFormat::Xrgb1555,
            hw_host,
            hw_callback: None,
            hw_render_requested: false,
            hw_render_enabled: false,
            hw_fbo: None,
            hw_resize_pending: false,
            shutdown_requested: false,
            av_info: RetroSystemAvInfo::default(),
            av_info_dirty: false,
            inputs: [JoypadState::default(); 4],
            netpacket: None,
            disk_control: None,
            netpacket_protocol_version: None,
            netpacket_started: false,
            netpacket_local_id: 0,
            netpacket_tx: Vec::new(),
            netpacket_rx: Vec::new(),
            frame_pixels: Vec::new(),
            frame_width: 0,
            frame_height: 0,
            rotation: 0,
            extra_rotation: 0,
            rotate_scratch: Vec::new(),
            last_raw_w: 0,
            last_raw_h: 0,
            last_raw_pitch: 0,
            raw_audio_buf: Vec::with_capacity(4096),
            resampled_audio_buf: Vec::with_capacity(4096),
            logged_unhandled_envs: Vec::new(),
            render_scale: 1,
            core_opt_overrides,
            variables_updated: false,
            frame_time_cb: None,
            audio_cb: None,
        }
    }

    pub(super) fn set_core_option(&mut self, key: &str, value: &str) {
        if let Ok(cv) = CString::new(value.as_bytes()) {
            if let Some((_, existing)) = self.core_opt_overrides.iter_mut().find(|(k, _)| k == key) {
                *existing = cv;
            } else {
                self.core_opt_overrides.push((key.to_string(), cv));
            }
            self.variables_updated = true;
        }
    }

    pub(super) fn seed_core_option_default(&mut self, key: &str, default_val: &str) {
        if self.core_opt_overrides.iter().any(|(k, _)| k == key) {
            return;
        }
        if let Ok(cv) = CString::new(default_val.as_bytes()) {
            self.core_opt_overrides.push((key.to_string(), cv));
        }
    }

    pub(super) fn resolve_variable_ptr(&self, key: &str) -> Option<*const c_char> {
        if let Some((_, val)) = self.core_opt_overrides.iter().find(|(k, _)| k == key) {
            return Some(val.as_ptr());
        }
        if let Some(scaled) = render_scale_core_var(key, self.render_scale) {
            return CStr::from_bytes_with_nul(static_scale_cstr(scaled))
                .ok()
                .map(CStr::as_ptr);
        }
        default_core_variable(key).map(CStr::as_ptr)
    }

    #[cfg(test)]
    pub(super) fn content_overrides(&self) -> &[(Vec<String>, bool, bool)] {
        &self.content_overrides
    }

    #[cfg(test)]
    pub(super) fn set_game_info_ext_for_test(&mut self, storage: Box<GameInfoExtStorage>) {
        self.game_info_ext = Some(storage);
    }
}

#[inline]
unsafe fn with_active_ctx<R>(f: impl FnOnce(&mut CallbackContext) -> R, fallback: R) -> R {
    ACTIVE_CTX.with(|cell| {
        let ptr = cell.get();
        if ptr.is_null() {
            fallback
        } else {
            f(&mut *ptr)
        }
    })
}

fn static_scale_cstr(val: &'static str) -> &'static [u8] {
    match val {
        "480x272" => b"480x272\0",
        "960x544" => b"960x544\0",
        "1440x816" => b"1440x816\0",
        "640x480" => b"640x480\0",
        "1280x960" => b"1280x960\0",
        "1920x1440" => b"1920x1440\0",
        "disabled" => b"disabled\0",
        "enabled" => b"enabled\0",
        "1" => b"1\0",
        "2" => b"2\0",
        "3" => b"3\0",
        "original" => b"original\0",
        "2x" => b"2x\0",
        "4x" => b"4x\0",
        "720p" => b"720p\0",
        "320x240" => b"320x240\0",
        "960x720" => b"960x720\0",
        "1x native (256 x 192)" => b"1x native (256 x 192)\0",
        "2x native (512 x 384)" => b"2x native (512 x 384)\0",
        "3x native (768 x 576)" => b"3x native (768 x 576)\0",
        _ => b"\0",
    }
}

fn default_core_variable(key: &str) -> Option<&'static CStr> {
    match key {
        // Sega CD (genesis_plus_gx): per-bios system BRAM + disabled cart BRAM prevents
        // "RAM cartridge is not initialized" dead-end on first boot (e.g. Sonic CD).
        "genesis_plus_gx_system_bram" => Some(c"per bios"),
        "genesis_plus_gx_cart_size" => Some(c"disabled"),
        "genesis_plus_gx_cart_bram" => Some(c"per cart"),
        // Dreamcast / NAOMI (flycast): match Pocket AIS tuned Flycast.opt defaults so RK3562
        // (Cortex-A53 + Mali-G52) avoids expensive per-triangle/per-pixel sorting & DSP overhead.
        "flycast_alpha_sorting" => Some(c"per-strip (fast, least accurate)"),
        "flycast_anisotropic_filtering" => Some(c"off"),
        "flycast_auto_skip_frame" => Some(c"disabled"),
        "flycast_delay_frame_swapping" => Some(c"disabled"),
        "flycast_detect_vsync_swap_interval" => Some(c"disabled"),
        "flycast_device_port1_slot1" => Some(c"VMU"),
        "flycast_device_port1_slot2" => Some(c"Vibration Pack"),
        "flycast_digital_triggers" => Some(c"enabled"),
        "flycast_enable_dsp" => Some(c"disabled"),
        "flycast_enable_rttb" => Some(c"disabled"),
        "flycast_frame_skipping" => Some(c"disabled"),
        "flycast_gdrom_fast_loading" => Some(c"enabled"),
        "flycast_internal_resolution" => Some(c"640x480"),
        "flycast_mipmapping" => Some(c"enabled"),
        "flycast_native_depth_interpolation" => Some(c"disabled"),
        "flycast_per_content_vmus" => Some(c"VMU A1"),
        "flycast_pvr2_filtering" => Some(c"disabled"),
        "flycast_texture_filtering" => Some(c"0"),
        "flycast_texupscale" => Some(c"1"),
        "flycast_threaded_rendering" => Some(c"enabled"),
        "flycast_volume_modifier_enable" => Some(c"disabled"),
        // Nintendo 64 (mupen64plus_next / GLideN64): disable ThreadedRenderer because the
        // host runs a single non-shared EGL/GLES3 context, and avoid costly RDRAM readbacks.
        "mupen64plus-rdp-plugin" => Some(c"gliden64"),
        "mupen64plus-rsp-plugin" => Some(c"hle"),
        "mupen64plus-cpucore" => Some(c"dynamic_recompiler"),
        "mupen64plus-43screensize" => Some(c"320x240"),
        "parallel-n64-screensize" => Some(c"320x240"),
        "parallel-n64-gfxplugin" => Some(c"glide64"),
        "parallel-n64-gfxplugin-accuracy" => Some(c"low"),
        "parallel-n64-rspplugin" => Some(c"hle"),
        "parallel-n64-cpucore" => Some(c"dynamic_recompiler"),
        "parallel-n64-filtering" => Some(c"automatic"),
        "mupen64plus-EnableFBEmulation" => Some(c"True"),
        "mupen64plus-EnableCopyColorToRDRAM" => Some(c"Off"),
        "mupen64plus-EnableCopyDepthToRDRAM" => Some(c"Off"),
        "mupen64plus-EnableN64DepthCompare" => Some(c"False"),
        "mupen64plus-EnableShadersStorage" => Some(c"False"),
        "mupen64plus-ThreadedRenderer" => Some(c"False"),
        "mupen64plus-FrameDuping" => Some(c"False"),
        "mupen64plus-Framerate" => Some(c"Original"),
        // Sega Saturn (yabasanshiro): native resolution + SH2 dynarec + no compute shader stall.
        "yabasanshiro_frameskip" => Some(c"disabled"),
        "yabasanshiro_sh2coretype" => Some(c"dynarec"),
        "yabasanshiro_polygon_mode" => Some(c"perspective_correction"),
        "yabasanshiro_resolution_mode" => Some(c"original"),
        "yabasanshiro_rbg_resolution_mode" => Some(c"original"),
        "yabasanshiro_rbg_use_compute_shader" => Some(c"disabled"),
        // PlayStation Portable (ppsspp): upstream initializes iInternalResolution = 0 and relies on
        // the frontend supplying `ppsspp_internal_resolution`, otherwise av_info is 0x0 / NaN.
        "ppsspp_backend" => Some(c"auto"),
        "ppsspp_internal_resolution" => Some(c"480x272"),
        "ppsspp_software_rendering" => Some(c"disabled"),
        "ppsspp_cpu_core" => Some(c"JIT"),
        "ppsspp_locked_cpu_speed" => Some(c"disabled"),
        "ppsspp_fast_memory" => Some(c"enabled"),
        "ppsspp_ignore_bad_memory_access" => Some(c"enabled"),
        "ppsspp_io_timing_method" => Some(c"Fast"),
        "ppsspp_auto_frameskip" => Some(c"enabled"),
        "ppsspp_frameskip" => Some(c"1"),
        "ppsspp_frameskiptype" => Some(c"Number of frames"),
        "ppsspp_frame_duplication" => Some(c"disabled"),
        "ppsspp_skip_buffer_effects" => Some(c"disabled"),
        "ppsspp_skip_gpu_readbacks" => Some(c"enabled"),
        "ppsspp_inflight_frames" => Some(c"Up to 2"),
        "ppsspp_depth_raster" => Some(c"off"),
        "ppsspp_lower_resolution_for_effects" => Some(c"Balanced"),
        "ppsspp_texture_anisotropic_filtering" => Some(c"disabled"),
        "ppsspp_texture_filtering" => Some(c"Auto"),
        "ppsspp_texture_scaling_level" => Some(c"disabled"),
        "ppsspp_texture_scaling_type" => Some(c"xbrz"),
        "ppsspp_texture_deposterize" => Some(c"disabled"),
        "ppsspp_texture_shader" => Some(c"disabled"),
        "ppsspp_enable_wlan" => Some(c"disabled"),
        "ppsspp_cheats" => Some(c"disabled"),
        "ppsspp_button_preference" => Some(c"Cross"),
        "ppsspp_language" => Some(c"Automatic"),
        _ => None,
    }
}

unsafe extern "C" fn retro_log_cb(level: c_uint, fmt: *const c_char) {
    if fmt.is_null() {
        return;
    }
    if std::env::var("FLUXUI_LIBRETRO_LOG").is_ok_and(|v| v == "1") {
        let text = CStr::from_ptr(fmt).to_string_lossy();
        eprint!("FluxUI libretro [log:{level}]: {text}");
        if !text.ends_with('\n') {
            eprintln!();
        }
    }
}

pub(super) unsafe extern "C" fn environment_cb(cmd: c_uint, data: *mut c_void) -> bool {
    with_active_ctx(
        |ctx| match cmd {
            RETRO_ENVIRONMENT_SET_PIXEL_FORMAT => {
                if data.is_null() {
                    return false;
                }
                let raw = *(data as *const u32);
                if let Some(fmt) = PixelFormat::from_retro(raw) {
                    if std::env::var("FLUXUI_LIBRETRO_LOG").is_ok_and(|v| v == "1") {
                        eprintln!("FluxUI libretro: SET_PIXEL_FORMAT {fmt:?} (raw={raw})");
                    }
                    ctx.pixel_format = fmt;
                    true
                } else {
                    false
                }
            }
            RETRO_ENVIRONMENT_GET_SYSTEM_DIRECTORY
            | RETRO_ENVIRONMENT_GET_CORE_ASSETS_DIRECTORY => {
                if data.is_null() {
                    return false;
                }
                *(data as *mut *const c_char) = ctx.system_dir.as_ptr();
                true
            }
            RETRO_ENVIRONMENT_GET_SAVE_DIRECTORY => {
                if data.is_null() {
                    return false;
                }
                *(data as *mut *const c_char) = ctx.save_dir.as_ptr();
                true
            }
            RETRO_ENVIRONMENT_GET_LIBRETRO_PATH => {
                if data.is_null() {
                    return false;
                }
                *(data as *mut *const c_char) = ctx.core_path.as_ptr();
                true
            }
            RETRO_ENVIRONMENT_GET_CAN_DUPE => {
                if !data.is_null() {
                    *(data as *mut bool) = true;
                }
                true
            }
            RETRO_ENVIRONMENT_GET_OVERSCAN => {
                if !data.is_null() {
                    *(data as *mut bool) = false;
                }
                true
            }
            RETRO_ENVIRONMENT_GET_PREFERRED_HW_RENDER => {
                if data.is_null() {
                    return false;
                }
                let Some(host) = ctx.hw_host else {
                    return false;
                };
                let preferred = if host.active_gles_major >= 3 {
                    RETRO_HW_CONTEXT_OPENGLES3
                } else if host.active_gles_major >= 2 {
                    RETRO_HW_CONTEXT_OPENGLES2
                } else {
                    return false;
                };
                *(data as *mut c_uint) = preferred;
                if std::env::var("FLUXUI_LIBRETRO_LOG").is_ok_and(|v| v == "1") {
                    eprintln!("FluxUI libretro: GET_PREFERRED_HW_RENDER -> {preferred}");
                }
                true
            }
            RETRO_ENVIRONMENT_SET_HW_RENDER => {
                ctx.hw_render_requested = true;
                if data.is_null() {
                    return false;
                }
                let Some(host) = ctx.hw_host else {
                    return false;
                };
                let cb = &mut *(data as *mut RetroHwRenderCallback);
                if !hw_context_supported(
                    cb.context_type,
                    cb.version_major,
                    host.active_gles_major,
                ) {
                    eprintln!(
                        "FluxUI libretro: SET_HW_RENDER rejected (type={} ver={}.{} host=ES{}.0)",
                        cb.context_type,
                        cb.version_major,
                        cb.version_minor,
                        host.active_gles_major
                    );
                    return false;
                }
                cb.get_current_framebuffer = Some(hw_get_current_framebuffer);
                cb.get_proc_address = Some(host.get_proc_address);
                ctx.hw_callback = Some(*cb);
                ctx.hw_render_enabled = true;
                eprintln!(
                    "FluxUI libretro: SET_HW_RENDER accepted (type={} ver={}.{} depth={} stencil={} bottom_left={} host=ES{}.0)",
                    cb.context_type,
                    cb.version_major,
                    cb.version_minor,
                    cb.depth,
                    cb.stencil,
                    cb.bottom_left_origin,
                    host.active_gles_major
                );
                true
            }
            RETRO_ENVIRONMENT_SET_HW_SHARED_CONTEXT => {
                if std::env::var("FLUXUI_LIBRETRO_LOG").is_ok_and(|v| v == "1") {
                    eprintln!("FluxUI libretro: SET_HW_SHARED_CONTEXT -> false (non-shared)");
                }
                false
            }
            RETRO_ENVIRONMENT_GET_VARIABLE => {
                if !data.is_null() {
                    let var = &mut *(data as *mut RetroVariable);
                    if !var.key.is_null() {
                        if let Ok(key) = CStr::from_ptr(var.key).to_str() {
                            if let Some(val_ptr) = ctx.resolve_variable_ptr(key) {
                                var.value = val_ptr;
                                return true;
                            }
                        }
                    }
                    var.value = ptr::null();
                }
                false
            }
            RETRO_ENVIRONMENT_GET_VARIABLE_UPDATE => {
                if !data.is_null() {
                    *(data as *mut bool) = ctx.variables_updated;
                    ctx.variables_updated = false;
                }
                true
            }
            RETRO_ENVIRONMENT_GET_CORE_OPTIONS_VERSION => {
                if !data.is_null() {
                    *(data as *mut c_uint) = 0;
                }
                true
            }
            RETRO_ENVIRONMENT_SET_VARIABLES => {
                if !data.is_null() {
                    let vars = data as *const RetroVariable;
                    for i in 0..512usize {
                        let var = *vars.add(i);
                        if var.key.is_null() || var.value.is_null() {
                            break;
                        }
                        if let (Ok(key), Ok(desc)) = (
                            CStr::from_ptr(var.key).to_str(),
                            CStr::from_ptr(var.value).to_str(),
                        ) {
                            if let Some((_, rest)) = desc.split_once(';') {
                                let default_val = rest
                                    .split('|')
                                    .next()
                                    .unwrap_or("")
                                    .trim();
                                if !default_val.is_empty() {
                                    ctx.seed_core_option_default(key, default_val);
                                }
                            }
                        }
                    }
                }
                true
            }
            RETRO_ENVIRONMENT_SET_FRAME_TIME_CALLBACK => {
                if !data.is_null() {
                    ctx.frame_time_cb = Some(*(data as *const RetroFrameTimeCallback));
                } else {
                    ctx.frame_time_cb = None;
                }
                true
            }
            RETRO_ENVIRONMENT_SET_AUDIO_CALLBACK => {
                if !data.is_null() {
                    let cb = *(data as *const RetroAudioCallback);
                    if cb.callback.is_some() {
                        ctx.audio_cb = Some(cb);
                        if let Some(set_state) = cb.set_state {
                            set_state(true);
                        }
                    } else if let Some(prev) = ctx.audio_cb.take() {
                        if let Some(set_state) = prev.set_state {
                            set_state(false);
                        }
                    }
                } else if let Some(prev) = ctx.audio_cb.take() {
                    if let Some(set_state) = prev.set_state {
                        set_state(false);
                    }
                }
                true
            }
            RETRO_ENVIRONMENT_SET_INPUT_DESCRIPTORS
            | RETRO_ENVIRONMENT_SET_CONTROLLER_INFO
            | RETRO_ENVIRONMENT_SET_PERFORMANCE_LEVEL
            | RETRO_ENVIRONMENT_SET_SUPPORT_NO_GAME
            | RETRO_ENVIRONMENT_SET_SERIALIZATION_QUIRKS
            | RETRO_ENVIRONMENT_SET_CORE_OPTIONS_DISPLAY
            | RETRO_ENVIRONMENT_SET_MEMORY_MAPS
            | RETRO_ENVIRONMENT_SET_SUPPORT_ACHIEVEMENTS => true,
            RETRO_ENVIRONMENT_SET_DISK_CONTROL_INTERFACE => {
                if !data.is_null() {
                    let v0 = *(data as *const RetroDiskControlCallback);
                    ctx.disk_control = Some(RetroDiskControlExtCallback {
                        set_eject_state: v0.set_eject_state,
                        get_eject_state: v0.get_eject_state,
                        get_image_index: v0.get_image_index,
                        set_image_index: v0.set_image_index,
                        get_num_images: v0.get_num_images,
                        replace_image_index: v0.replace_image_index,
                        add_image_index: v0.add_image_index,
                        set_initial_image: None,
                        get_image_path: None,
                        get_image_label: None,
                    });
                }
                true
            }
            RETRO_ENVIRONMENT_SET_DISK_CONTROL_EXT_INTERFACE => {
                if !data.is_null() {
                    ctx.disk_control = Some(*(data as *const RetroDiskControlExtCallback));
                }
                true
            }
            RETRO_ENVIRONMENT_GET_AUDIO_VIDEO_ENABLE => {
                if !data.is_null() {
                    *(data as *mut c_uint) = 0b11; // video + audio enabled
                }
                true
            }
            RETRO_ENVIRONMENT_GET_FASTFORWARDING => {
                if !data.is_null() {
                    *(data as *mut bool) = false;
                }
                true
            }
            RETRO_ENVIRONMENT_GET_INPUT_BITMASKS
            | RETRO_ENVIRONMENT_GET_VFS_INTERFACE
            | RETRO_ENVIRONMENT_GET_USERNAME => false,
            RETRO_ENVIRONMENT_GET_INPUT_DEVICE_CAPABILITIES => {
                if !data.is_null() {
                    *(data as *mut u64) =
                        (1u64 << RETRO_DEVICE_JOYPAD) | (1u64 << RETRO_DEVICE_ANALOG);
                }
                true
            }
            RETRO_ENVIRONMENT_GET_LANGUAGE => {
                if !data.is_null() {
                    *(data as *mut c_uint) = RETRO_LANGUAGE_ENGLISH;
                }
                true
            }
            RETRO_ENVIRONMENT_SET_SYSTEM_AV_INFO => {
                if data.is_null() {
                    return false;
                }
                ctx.av_info = *(data as *const RetroSystemAvInfo);
                ctx.av_info_dirty = true;
                if ctx.hw_render_enabled {
                    let g = ctx.av_info.geometry;
                    if let Some(ref fbo) = ctx.hw_fbo {
                        if g.max_width > fbo.fbo_w
                            || g.max_height > fbo.fbo_h
                            || g.base_width > fbo.fbo_w
                            || g.base_height > fbo.fbo_h
                        {
                            ctx.hw_resize_pending = true;
                        }
                    }
                }
                if std::env::var("FLUXUI_LIBRETRO_LOG").is_ok_and(|v| v == "1") {
                    let g = ctx.av_info.geometry;
                    let t = ctx.av_info.timing;
                    eprintln!(
                        "FluxUI libretro: SET_SYSTEM_AV_INFO base={}x{} max={}x{} ar={:.4} fps={:.2} audio={:.1}",
                        g.base_width, g.base_height, g.max_width, g.max_height, g.aspect_ratio, t.fps, t.sample_rate
                    );
                }
                true
            }
            RETRO_ENVIRONMENT_SET_GEOMETRY => {
                if data.is_null() {
                    return false;
                }
                ctx.av_info.geometry = *(data as *const RetroGameGeometry);
                if ctx.hw_render_enabled {
                    let g = ctx.av_info.geometry;
                    if let Some(ref fbo) = ctx.hw_fbo {
                        if g.max_width > fbo.fbo_w
                            || g.max_height > fbo.fbo_h
                            || g.base_width > fbo.fbo_w
                            || g.base_height > fbo.fbo_h
                        {
                            ctx.hw_resize_pending = true;
                        }
                    }
                }
                if std::env::var("FLUXUI_LIBRETRO_LOG").is_ok_and(|v| v == "1") {
                    let g = ctx.av_info.geometry;
                    eprintln!(
                        "FluxUI libretro: SET_GEOMETRY base={}x{} max={}x{} ar={:.4} rot={}",
                        g.base_width, g.base_height, g.max_width, g.max_height, g.aspect_ratio, ctx.rotation
                    );
                }
                true
            }
            RETRO_ENVIRONMENT_SET_ROTATION => {
                if data.is_null() {
                    return false;
                }
                let rot = *(data as *const c_uint);
                if rot <= 3 {
                    ctx.rotation = rot;
                    if std::env::var("FLUXUI_LIBRETRO_LOG").is_ok_and(|v| v == "1") {
                        let g = ctx.av_info.geometry;
                        eprintln!(
                            "FluxUI libretro: SET_ROTATION rot={rot} (geom={}x{} ar={:.4})",
                            g.base_width, g.base_height, g.aspect_ratio
                        );
                    }
                    true
                } else {
                    false
                }
            }
            RETRO_ENVIRONMENT_SHUTDOWN => {
                ctx.shutdown_requested = true;
                true
            }
            RETRO_ENVIRONMENT_SET_NETPACKET_INTERFACE => {
                if data.is_null() {
                    return false;
                }
                let cb = *(data as *const RetroNetpacketCallback);
                ctx.netpacket_protocol_version = if !cb.protocol_version.is_null() {
                    Some(
                        CStr::from_ptr(cb.protocol_version)
                            .to_string_lossy()
                            .into_owned(),
                    )
                } else {
                    None
                };
                ctx.netpacket = Some(cb);
                true
            }
            RETRO_ENVIRONMENT_SET_CONTENT_INFO_OVERRIDE => {
                if data.is_null() {
                    return true;
                }
                ctx.content_overrides.clear();
                let mut entry_ptr = data as *const RetroSystemContentInfoOverride;
                for _ in 0..64 {
                    let entry = &*entry_ptr;
                    if entry.extensions.is_null() {
                        break;
                    }
                    let raw = CStr::from_ptr(entry.extensions).to_string_lossy();
                    let exts = parse_valid_extensions(Some(&raw));
                    if !exts.is_empty() {
                        if std::env::var("FLUXUI_LIBRETRO_LOG").is_ok_and(|v| v == "1") {
                            eprintln!(
                                "FluxUI libretro: content_info_override exts={} need_fullpath={} persistent_data={}",
                                exts.join("|"),
                                entry.need_fullpath,
                                entry.persistent_data
                            );
                        }
                        ctx.content_overrides.push((
                            exts,
                            entry.need_fullpath,
                            entry.persistent_data,
                        ));
                    }
                    entry_ptr = entry_ptr.add(1);
                }
                true
            }
            RETRO_ENVIRONMENT_GET_GAME_INFO_EXT => {
                if data.is_null() {
                    return ctx.game_info_ext.is_some();
                }
                if let Some(ref storage) = ctx.game_info_ext {
                    *(data as *mut *const RetroGameInfoExt) =
                        &storage.info as *const RetroGameInfoExt;
                    true
                } else {
                    false
                }
            }
            RETRO_ENVIRONMENT_GET_LOG_INTERFACE => {
                if data.is_null() {
                    return false;
                }
                (*(data as *mut RetroLogCallback)).log = Some(retro_log_cb);
                true
            }
            RETRO_ENVIRONMENT_SET_MESSAGE => {
                if !data.is_null() && std::env::var("FLUXUI_LIBRETRO_LOG").is_ok_and(|v| v == "1") {
                    let msg = &*(data as *const RetroMessage);
                    if !msg.msg.is_null() {
                        eprintln!(
                            "FluxUI libretro [msg]: {}",
                            CStr::from_ptr(msg.msg).to_string_lossy()
                        );
                    }
                }
                true
            }
            other => {
                if std::env::var("FLUXUI_LIBRETRO_LOG").is_ok_and(|v| v == "1")
                    && !ctx.logged_unhandled_envs.contains(&other)
                {
                    ctx.logged_unhandled_envs.push(other);
                    eprintln!("FluxUI libretro: unhandled env cmd={other} (0x{other:x})");
                }
                false
            }
        },
        false,
    )
}

unsafe extern "C" fn video_refresh_cb(
    data: *const c_void,
    width: c_uint,
    height: c_uint,
    pitch: usize,
) {
    // NULL means duplicate previous frame (`GET_CAN_DUPE = true`).
    if data.is_null() || width == 0 || height == 0 {
        return;
    }
    // `RETRO_HW_FRAME_BUFFER_VALID` (`(void*)-1`) means core rendered directly into our FBO.
    if data == RETRO_HW_FRAME_BUFFER_VALID {
        with_active_ctx(
            |ctx| {
                if !ctx.hw_render_enabled {
                    return;
                }
                let w = width;
                let h = height;
                ctx.frame_width = w as usize;
                ctx.frame_height = h as usize;
                if let Some(ref mut fbo) = ctx.hw_fbo {
                    let present_idx = fbo.commit_presented_frame(w, h);
                    if w > fbo.fbo_w || h > fbo.fbo_h {
                        ctx.hw_resize_pending = true;
                    }
                    if !fbo.logged_first_frame {
                        fbo.logged_first_frame = true;
                        eprintln!(
                            "FluxUI libretro: first HW frame {w}x{h} slot={present_idx} tex={} fbo={}x{} bottom_left={}",
                            fbo.slots[present_idx].color_tex_id,
                            fbo.fbo_w,
                            fbo.fbo_h,
                            fbo.bottom_left_origin
                        );
                    }
                }
            },
            (),
        );
        return;
    }
    with_active_ctx(
        |ctx| {
            let w = width as usize;
            let h = height as usize;
            if ctx.frame_width == 0 && ctx.frame_height == 0 {
                eprintln!(
                    "FluxUI libretro: first frame {w}x{h} pitch={pitch} fmt={:?} rot={}",
                    ctx.pixel_format, ctx.rotation
                );
            } else if (w != ctx.last_raw_w || h != ctx.last_raw_h || pitch != ctx.last_raw_pitch)
                && std::env::var("FLUXUI_LIBRETRO_LOG").is_ok_and(|v| v == "1")
            {
                eprintln!(
                    "FluxUI libretro: frame changed {w}x{h} pitch={pitch} fmt={:?} rot={}",
                    ctx.pixel_format, ctx.rotation
                );
            }
            ctx.last_raw_w = w;
            ctx.last_raw_h = h;
            ctx.last_raw_pitch = pitch;
            let eff_rot = (ctx.rotation + ctx.extra_rotation) & 3;
            if eff_rot == 0 {
                convert_raw_frame_to_argb8888(
                    data as *const u8,
                    w,
                    h,
                    pitch,
                    ctx.pixel_format,
                    &mut ctx.frame_pixels,
                );
                ctx.frame_width = w;
                ctx.frame_height = h;
            } else {
                convert_raw_frame_to_argb8888(
                    data as *const u8,
                    w,
                    h,
                    pitch,
                    ctx.pixel_format,
                    &mut ctx.rotate_scratch,
                );
                let (rw, rh) = rotate_argb8888(
                    &ctx.rotate_scratch,
                    w,
                    h,
                    eff_rot,
                    &mut ctx.frame_pixels,
                );
                ctx.frame_width = rw;
                ctx.frame_height = rh;
            }
        },
        (),
    );
}

unsafe extern "C" fn audio_sample_cb(left: i16, right: i16) {
    with_active_ctx(
        |ctx| {
            ctx.raw_audio_buf.push(left);
            ctx.raw_audio_buf.push(right);
        },
        (),
    );
}

unsafe extern "C" fn audio_sample_batch_cb(data: *const i16, frames: usize) -> usize {
    if data.is_null() || frames == 0 {
        return frames;
    }
    with_active_ctx(
        |ctx| {
            let slice = std::slice::from_raw_parts(data, frames * 2);
            ctx.raw_audio_buf.extend_from_slice(slice);
        },
        (),
    );
    frames
}

unsafe extern "C" fn input_poll_cb() {}

unsafe extern "C" fn netpacket_send_cb(
    flags: c_uint,
    buf: *const c_void,
    len: usize,
    client_id: u16,
) {
    if buf.is_null() && len > 0 {
        return;
    }
    let payload = if len == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(buf as *const u8, len).to_vec()
    };
    with_active_ctx(
        |ctx| {
            ctx.netpacket_tx.push(RawNetpacket {
                from_id: ctx.netpacket_local_id,
                to_id: client_id,
                flags,
                payload,
            });
        },
        (),
    );
}

unsafe extern "C" fn netpacket_poll_receive_cb() {
    let packets = with_active_ctx(
        |ctx| std::mem::take(&mut ctx.netpacket_rx),
        Vec::new(),
    );
    if packets.is_empty() {
        return;
    }
    let recv_fn = with_active_ctx(|ctx| ctx.netpacket.and_then(|n| n.receive), None);
    let Some(recv_fn) = recv_fn else {
        return;
    };
    for pkt in packets {
        let ptr = if pkt.payload.is_empty() {
            ptr::null()
        } else {
            pkt.payload.as_ptr() as *const c_void
        };
        recv_fn(ptr, pkt.payload.len(), pkt.from_id);
    }
}

pub(super) unsafe extern "C" fn input_state_cb(
    port: c_uint,
    device: c_uint,
    index: c_uint,
    id: c_uint,
) -> i16 {
    let idx = port as usize;
    if idx >= 4 {
        return 0;
    }
    with_active_ctx(
        |ctx| match device & RETRO_DEVICE_MASK {
            RETRO_DEVICE_JOYPAD => ctx.inputs[idx].button_state(id),
            RETRO_DEVICE_ANALOG => ctx.inputs[idx].analog_state(index, id),
            _ => 0,
        },
        0,
    )
}

fn path_to_cstring(path: &Path) -> Result<CString, LoadError> {
    let s = path.to_string_lossy();
    CString::new(s.as_bytes()).map_err(|_| LoadError::InvalidPath(s.into_owned()))
}

unsafe fn load_sym<T: Copy>(lib: &Library, name: &'static [u8], label: &'static str) -> Result<T, LoadError> {
    lib.get::<T>(name)
        .map(|s| *s)
        .map_err(|_| LoadError::MissingSymbol(label))
}

/// Active in-process libretro core instance.
///
/// Field drop order is deliberate: `Drop::drop` runs `retro_unload_game()` -> `retro_deinit()`
/// while both `_library` and `ctx` are alive, then `_library` unloads before `ctx` frees the
/// C strings exposed via `GET_SYSTEM_DIRECTORY` / `GET_SAVE_DIRECTORY`.
pub struct LibretroCore {
    fn_deinit: RetroDeinitFn,
    fn_run: RetroRunFn,
    fn_reset: RetroResetFn,
    fn_unload_game: RetroUnloadGameFn,
    fn_serialize_size: RetroSerializeSizeFn,
    fn_serialize: RetroSerializeFn,
    fn_unserialize: RetroUnserializeFn,
    fn_get_memory_data: RetroGetMemoryDataFn,
    fn_get_memory_size: RetroGetMemorySizeFn,
    fn_set_port_device: Option<RetroSetControllerPortDeviceFn>,
    fn_cheat_reset: Option<RetroCheatResetFn>,
    fn_cheat_set: Option<RetroCheatSetFn>,
    game_loaded: bool,
    temp_rom_path: Option<PathBuf>,
    core_path: PathBuf,
    library_name: String,
    resampler: LinearResampler,
    // Drop `_library` before `ctx`!
    _library: Library,
    ctx: Box<CallbackContext>,
}

// SAFETY: `LibretroCore` has exclusive ownership of its software-rendered core (HW_RENDER cores
// are rejected during `load`) and re-binds the thread-local `ACTIVE_CTX` on every method entry
// and in `Drop`. The only `!Send` field is `RetroNetpacketCallback::protocol_version: *const i8`,
// which points to immutable library-owned metadata and is never dereferenced after `environment_cb`.
unsafe impl Send for LibretroCore {}

impl LibretroCore {
    /// Load a software-rendered libretro core shared library and mount `rom_path` in-process.
    pub fn load(
        core_path: &Path,
        rom_path: &Path,
        system_dir: &Path,
        save_dir: &Path,
    ) -> Result<Self, LoadError> {
        Self::load_with_hw(core_path, rom_path, system_dir, save_dir, None)
    }

    /// Load a libretro core shared library with optional host GLES `HW_RENDER` capabilities.
    /// Must be called on the thread where the EGL/GLES context is current when `hw_host` is `Some`.
    pub fn load_with_hw(
        core_path: &Path,
        rom_path: &Path,
        system_dir: &Path,
        save_dir: &Path,
        hw_host: Option<HwRenderHost>,
    ) -> Result<Self, LoadError> {
        Self::load_with_hw_and_scale(core_path, rom_path, system_dir, save_dir, hw_host, 1)
    }

    /// Load a libretro core shared library with optional host GLES `HW_RENDER` capabilities and
    /// initial internal render scale (`1` / `2` / `3`).
    pub fn load_with_hw_and_scale(
        core_path: &Path,
        rom_path: &Path,
        system_dir: &Path,
        save_dir: &Path,
        hw_host: Option<HwRenderHost>,
        render_scale: u8,
    ) -> Result<Self, LoadError> {
        Self::load_with_hw_scale_and_opts(
            core_path,
            rom_path,
            system_dir,
            save_dir,
            hw_host,
            render_scale,
            &[],
        )
    }

    /// Load a libretro core shared library with optional host GLES `HW_RENDER` capabilities,
    /// initial internal render scale (`1` / `2` / `3`), and pre-init core option overrides.
    pub fn load_with_hw_scale_and_opts(
        core_path: &Path,
        rom_path: &Path,
        system_dir: &Path,
        save_dir: &Path,
        hw_host: Option<HwRenderHost>,
        render_scale: u8,
        extra_core_options: &[(String, String)],
    ) -> Result<Self, LoadError> {
        if CORE_ACTIVE
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(LoadError::CoreBusy);
        }

        match Self::load_inner(
            core_path,
            rom_path,
            system_dir,
            save_dir,
            hw_host,
            render_scale,
            extra_core_options,
        ) {
            Ok(core) => Ok(core),
            Err(err) => {
                ACTIVE_CTX.with(|c| c.set(ptr::null_mut()));
                CORE_ACTIVE.store(false, Ordering::SeqCst);
                Err(err)
            }
        }
    }

    fn load_inner(
        core_path: &Path,
        rom_path: &Path,
        system_dir: &Path,
        save_dir: &Path,
        hw_host: Option<HwRenderHost>,
        render_scale: u8,
        extra_core_options: &[(String, String)],
    ) -> Result<Self, LoadError> {
        let _ = fs::create_dir_all(save_dir);

        let c_sys = path_to_cstring(system_dir)?;
        let c_save = path_to_cstring(save_dir)?;
        let c_core = path_to_cstring(core_path)?;

        let library = unsafe {
            Library::new(core_path).map_err(|e| LoadError::Dlopen(format!("{}: {e}", core_path.display())))?
        };

        unsafe {
            let fn_api_version: RetroApiVersionFn =
                load_sym(&library, b"retro_api_version\0", "retro_api_version")?;
            let api = fn_api_version();
            if api != RETRO_API_VERSION {
                return Err(LoadError::UnsupportedApiVersion(api));
            }

            let fn_init: RetroInitFn = load_sym(&library, b"retro_init\0", "retro_init")?;
            let fn_deinit: RetroDeinitFn = load_sym(&library, b"retro_deinit\0", "retro_deinit")?;
            let fn_get_sys_info: RetroGetSystemInfoFn =
                load_sym(&library, b"retro_get_system_info\0", "retro_get_system_info")?;
            let fn_get_av_info: RetroGetSystemAvInfoFn = load_sym(
                &library,
                b"retro_get_system_av_info\0",
                "retro_get_system_av_info",
            )?;
            let fn_set_env: RetroSetEnvironmentFn =
                load_sym(&library, b"retro_set_environment\0", "retro_set_environment")?;
            let fn_set_video: RetroSetVideoRefreshFn =
                load_sym(&library, b"retro_set_video_refresh\0", "retro_set_video_refresh")?;
            let fn_set_audio: RetroSetAudioSampleFn =
                load_sym(&library, b"retro_set_audio_sample\0", "retro_set_audio_sample")?;
            let fn_set_audio_batch: RetroSetAudioSampleBatchFn = load_sym(
                &library,
                b"retro_set_audio_sample_batch\0",
                "retro_set_audio_sample_batch",
            )?;
            let fn_set_input_poll: RetroSetInputPollFn =
                load_sym(&library, b"retro_set_input_poll\0", "retro_set_input_poll")?;
            let fn_set_input_state: RetroSetInputStateFn =
                load_sym(&library, b"retro_set_input_state\0", "retro_set_input_state")?;
            let fn_set_port_device: Option<RetroSetControllerPortDeviceFn> = library
                .get::<RetroSetControllerPortDeviceFn>(b"retro_set_controller_port_device\0")
                .ok()
                .map(|s| *s);
            let fn_reset: RetroResetFn = load_sym(&library, b"retro_reset\0", "retro_reset")?;
            let fn_run: RetroRunFn = load_sym(&library, b"retro_run\0", "retro_run")?;
            let fn_load_game: RetroLoadGameFn =
                load_sym(&library, b"retro_load_game\0", "retro_load_game")?;
            let fn_unload_game: RetroUnloadGameFn =
                load_sym(&library, b"retro_unload_game\0", "retro_unload_game")?;
            let fn_serialize_size: RetroSerializeSizeFn =
                load_sym(&library, b"retro_serialize_size\0", "retro_serialize_size")?;
            let fn_serialize: RetroSerializeFn =
                load_sym(&library, b"retro_serialize\0", "retro_serialize")?;
            let fn_unserialize: RetroUnserializeFn =
                load_sym(&library, b"retro_unserialize\0", "retro_unserialize")?;
            let fn_get_memory_data: RetroGetMemoryDataFn =
                load_sym(&library, b"retro_get_memory_data\0", "retro_get_memory_data")?;
            let fn_get_memory_size: RetroGetMemorySizeFn =
                load_sym(&library, b"retro_get_memory_size\0", "retro_get_memory_size")?;
            let fn_cheat_reset: Option<RetroCheatResetFn> = library
                .get::<RetroCheatResetFn>(b"retro_cheat_reset\0")
                .ok()
                .map(|s| *s);
            let fn_cheat_set: Option<RetroCheatSetFn> = library
                .get::<RetroCheatSetFn>(b"retro_cheat_set\0")
                .ok()
                .map(|s| *s);

            let mut sys_info = RetroSystemInfo::default();
            fn_get_sys_info(&mut sys_info);
            let library_name = if !sys_info.library_name.is_null() {
                CStr::from_ptr(sys_info.library_name)
                    .to_string_lossy()
                    .into_owned()
            } else {
                core_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("libretro")
                    .to_string()
            };

            let valid_extensions = if !sys_info.valid_extensions.is_null() {
                Some(
                    CStr::from_ptr(sys_info.valid_extensions)
                        .to_string_lossy()
                        .into_owned(),
                )
            } else {
                None
            };

            let mut ctx = Box::new(CallbackContext::new(c_sys, c_save, c_core, hw_host));
            ctx.render_scale = render_scale.clamp(1, 3);
            for (k, v) in extra_core_options {
                if !ctx.core_opt_overrides.iter().any(|(ek, _)| ek == k) {
                    ctx.set_core_option(k, v);
                }
            }
            ctx.variables_updated = false;
            ACTIVE_CTX.with(|c| c.set(&mut *ctx as *mut CallbackContext));

            // Libretro spec & RetroArch order: `retro_set_environment()` before `retro_init()`,
            // then video/audio/input callbacks AFTER `retro_init()`. Cores like Mesen allocate
            // internal console/input managers inside `retro_init()` and dereference them directly
            // in `retro_set_video_refresh`/`retro_set_audio_sample_batch`/`retro_set_input_*`.
            fn_set_env(environment_cb);
            fn_init();
            fn_set_video(video_refresh_cb);
            fn_set_audio(audio_sample_cb);
            fn_set_audio_batch(audio_sample_batch_cb);
            fn_set_input_poll(input_poll_cb);
            fn_set_input_state(input_state_cb);

            // Construct core immediately after `retro_init()` so any failure below triggers
            // deterministic `retro_deinit()` cleanup via `Drop`.
            let mut core = Self {
                fn_deinit,
                fn_run,
                fn_reset,
                fn_unload_game,
                fn_serialize_size,
                fn_serialize,
                fn_unserialize,
                fn_get_memory_data,
                fn_get_memory_size,
                fn_set_port_device,
                fn_cheat_reset,
                fn_cheat_set,
                game_loaded: false,
                temp_rom_path: None,
                core_path: core_path.to_path_buf(),
                library_name,
                resampler: LinearResampler::new(TARGET_AUDIO_RATE as f64, TARGET_AUDIO_RATE),
                _library: library,
                ctx,
            };

            let initial_ext = rom_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("");
            let (mut effective_need_fullpath, mut effective_persistent_data) =
                resolve_content_info_override(
                    &core.ctx.content_overrides,
                    initial_ext,
                    sys_info.need_fullpath,
                );

            let prepared = prepare_rom_for_core(
                rom_path,
                valid_extensions.as_deref(),
                sys_info.block_extract,
                effective_need_fullpath,
                Path::new(TEMP_ROM_CACHE_DIR),
                MAX_EXTRACTED_ROM_BYTES,
            )?;

            let (effective_path, c_rom, rom_buf) = match prepared {
                PreparedRom::DirectPath { path } => {
                    let c = path_to_cstring(&path)?;
                    let buf = if effective_need_fullpath {
                        None
                    } else {
                        Some(
                            fs::read(&path)
                                .map_err(|e| LoadError::RomReadFailed(format!("{}: {e}", path.display())))?,
                        )
                    };
                    (path, c, buf)
                }
                PreparedRom::ExtractedMemory { entry_name, bytes } => {
                    let virt = rom_path.with_file_name(&entry_name);
                    let entry_ext = Path::new(&entry_name)
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("");
                    let (need_fp, persist) = resolve_content_info_override(
                        &core.ctx.content_overrides,
                        entry_ext,
                        sys_info.need_fullpath,
                    );
                    effective_need_fullpath = need_fp;
                    effective_persistent_data = persist;
                    if effective_need_fullpath {
                        let cache_dir = Path::new(TEMP_ROM_CACHE_DIR);
                        fs::create_dir_all(cache_dir).map_err(|e| {
                            LoadError::RomReadFailed(format!(
                                "create cache dir {}: {e}",
                                cache_dir.display()
                            ))
                        })?;
                        let fname = format!(
                            "{}_{}",
                            std::process::id(),
                            sanitize_rom_filename(&entry_name)
                        );
                        let dst = cache_dir.join(fname);
                        fs::write(&dst, &bytes).map_err(|e| {
                            LoadError::RomReadFailed(format!("write cache {}: {e}", dst.display()))
                        })?;
                        let c = path_to_cstring(&dst)?;
                        core.temp_rom_path = Some(dst.clone());
                        (dst, c, None)
                    } else {
                        let c = path_to_cstring(&virt)?;
                        (virt, c, Some(bytes))
                    }
                }
                PreparedRom::ExtractedTempFile { path } => {
                    let entry_ext = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("");
                    let (need_fp, persist) = resolve_content_info_override(
                        &core.ctx.content_overrides,
                        entry_ext,
                        sys_info.need_fullpath,
                    );
                    effective_need_fullpath = need_fp;
                    effective_persistent_data = persist;
                    let c = path_to_cstring(&path)?;
                    core.temp_rom_path = Some(path.clone());
                    (path, c, None)
                }
            };

            let (dir_str, name_str, ext_str) = extract_game_info_parts(&effective_path);
            let c_dir = CString::new(dir_str.as_bytes())
                .map_err(|_| LoadError::InvalidPath(dir_str.clone()))?;
            let c_name = CString::new(name_str.as_bytes())
                .map_err(|_| LoadError::InvalidPath(name_str.clone()))?;
            let c_ext = CString::new(ext_str.as_bytes())
                .map_err(|_| LoadError::InvalidPath(ext_str.clone()))?;

            if std::env::var("FLUXUI_LIBRETRO_LOG").is_ok_and(|v| v == "1") {
                eprintln!(
                    "FluxUI libretro: load game_info_ext path={} dir={} name={} ext={} need_fullpath={} persistent_data={} data_len={}",
                    effective_path.display(),
                    dir_str,
                    name_str,
                    ext_str,
                    effective_need_fullpath,
                    effective_persistent_data,
                    rom_buf.as_ref().map_or(0, Vec::len),
                );
            }

            let ext_storage = Box::new(GameInfoExtStorage::new(
                c_rom.clone(),
                c_dir,
                c_name,
                c_ext,
                rom_buf,
                effective_persistent_data,
            ));
            let game_info = RetroGameInfo {
                path: c_rom.as_ptr(),
                data: ext_storage.info.data,
                size: ext_storage.info.size,
                meta: ptr::null(),
            };
            core.ctx.game_info_ext = Some(ext_storage);

            let ok = fn_load_game(&game_info);
            if let Some(ref mut storage) = core.ctx.game_info_ext {
                storage.release_non_persistent_rom();
            }
            if !ok {
                return Err(LoadError::LoadGameFailed);
            }
            core.game_loaded = true;

            if core.ctx.hw_render_requested && !core.ctx.hw_render_enabled {
                return Err(LoadError::HwRenderUnsupported);
            }

            let mut av_info = RetroSystemAvInfo::default();
            fn_get_av_info(&mut av_info);
            if std::env::var("FLUXUI_LIBRETRO_LOG").is_ok_and(|v| v == "1") {
                let g = av_info.geometry;
                let t = av_info.timing;
                eprintln!(
                    "FluxUI libretro: av_info base={}x{} max={}x{} ar={:.4} fps={:.2} audio={:.1} rot={}",
                    g.base_width, g.base_height, g.max_width, g.max_height, g.aspect_ratio, t.fps, t.sample_rate, core.ctx.rotation
                );
            }
            core.ctx.av_info = av_info;
            core.ctx.av_info_dirty = false;
            core.resampler = LinearResampler::new(av_info.timing.sample_rate, TARGET_AUDIO_RATE);

            if let Some(set_dev) = fn_set_port_device {
                set_dev(0, RETRO_DEVICE_JOYPAD);
            }

            if core.ctx.hw_render_enabled {
                let cb = core.ctx.hw_callback.ok_or(LoadError::HwRenderUnsupported)?;
                let host = core.ctx.hw_host.ok_or(LoadError::HwRenderUnsupported)?;
                let (min_w, min_h) = min_fbo_dims_for_scale(core.ctx.render_scale);
                let req_w = av_info
                    .geometry
                    .max_width
                    .max(av_info.geometry.base_width)
                    .max(min_w);
                let req_h = av_info
                    .geometry
                    .max_height
                    .max(av_info.geometry.base_height)
                    .max(min_h);
                let fbo = HwFboState::create(
                    host,
                    cb.depth,
                    cb.stencil,
                    cb.bottom_left_origin,
                    req_w,
                    req_h,
                )?;
                core.ctx.hw_fbo = Some(fbo);
                if let Some(reset_fn) = cb.context_reset {
                    eprintln!("FluxUI libretro: invoking HW context_reset()");
                    reset_fn();
                }
                if let Some(ref fbo) = core.ctx.hw_fbo {
                    fbo.reset_gl_baseline();
                }
            }

            ACTIVE_CTX.with(|c| c.set(ptr::null_mut()));
            Ok(core)
        }
    }

    pub fn library_name(&self) -> &str {
        &self.library_name
    }

    pub fn core_path(&self) -> &Path {
        &self.core_path
    }

    pub fn fps(&self) -> f64 {
        let fps = self.ctx.av_info.timing.fps;
        if fps.is_finite() && (20.0..=144.0).contains(&fps) {
            fps
        } else {
            60.0
        }
    }

    pub fn sample_rate(&self) -> f64 {
        let rate = self.ctx.av_info.timing.sample_rate;
        if rate.is_finite() && rate > 1000.0 {
            rate
        } else {
            TARGET_AUDIO_RATE as f64
        }
    }

    pub fn rotation(&self) -> u32 {
        (self.ctx.rotation + self.ctx.extra_rotation) & 3
    }

    /// Set extra user-requested CCW rotation in 90° steps (`0` = none, `1` = 90° CCW TATE).
    pub fn set_extra_rotation(&mut self, rot: u32) {
        self.ctx.extra_rotation = rot & 3;
    }

    pub fn aspect_ratio(&self) -> f32 {
        let ar = self.ctx.av_info.geometry.aspect_ratio;
        let base_ar = if ar.is_finite() && ar > 0.05 {
            if self.ctx.rotation % 2 == 1 && ar > 1.0 {
                1.0 / ar
            } else {
                ar
            }
        } else if self.ctx.frame_width > 0 && self.ctx.frame_height > 0 {
            return self.ctx.frame_width as f32 / self.ctx.frame_height as f32;
        } else {
            4.0 / 3.0
        };
        if self.ctx.extra_rotation % 2 == 1 {
            1.0 / base_ar
        } else {
            base_ar
        }
    }

    /// Number of discs reported by the core's disk control interface (`0` if unsupported).
    pub fn disk_count(&self) -> usize {
        let Some(dc) = self.ctx.disk_control else {
            return 0;
        };
        let Some(get_num) = dc.get_num_images else {
            return 0;
        };
        let ctx_ptr = self.ctx.as_ref() as *const CallbackContext as *mut CallbackContext;
        ACTIVE_CTX.with(|c| c.set(ctx_ptr));
        unsafe { get_num() as usize }
    }

    /// Currently active disc index (0-based), or `None` if unsupported or ejected.
    pub fn disk_index(&self) -> Option<usize> {
        let dc = self.ctx.disk_control?;
        let get_idx = dc.get_image_index?;
        let count = self.disk_count();
        if count == 0 {
            return None;
        }
        let ctx_ptr = self.ctx.as_ref() as *const CallbackContext as *mut CallbackContext;
        ACTIVE_CTX.with(|c| c.set(ctx_ptr));
        let idx = unsafe { get_idx() as usize };
        (idx < count).then_some(idx)
    }

    /// Whether the virtual disc tray is currently ejected.
    pub fn disk_ejected(&self) -> bool {
        let Some(dc) = self.ctx.disk_control else {
            return false;
        };
        let Some(get_eject) = dc.get_eject_state else {
            return false;
        };
        let ctx_ptr = self.ctx.as_ref() as *const CallbackContext as *mut CallbackContext;
        ACTIVE_CTX.with(|c| c.set(ctx_ptr));
        unsafe { get_eject() }
    }

    /// Human-readable label for a disc slot (prefers EXT label, then path filename, then `光盘 N`).
    pub fn disk_label(&self, index: usize) -> Option<String> {
        let dc = self.ctx.disk_control?;
        let count = self.disk_count();
        if index >= count {
            return None;
        }
        let ctx_ptr = self.ctx.as_ref() as *const CallbackContext as *mut CallbackContext;
        ACTIVE_CTX.with(|c| c.set(ctx_ptr));
        if let Some(get_label) = dc.get_image_label {
            let mut buf = [0u8; 256];
            if unsafe { get_label(index as c_uint, buf.as_mut_ptr() as *mut c_char, buf.len()) } {
                if let Ok(s) = CStr::from_bytes_until_nul(&buf).map(|c| c.to_string_lossy().trim().to_string()) {
                    if !s.is_empty() {
                        return Some(s);
                    }
                }
            }
        }
        if let Some(get_path) = dc.get_image_path {
            let mut buf = [0u8; 512];
            if unsafe { get_path(index as c_uint, buf.as_mut_ptr() as *mut c_char, buf.len()) } {
                if let Ok(s) = CStr::from_bytes_until_nul(&buf).map(|c| c.to_string_lossy().trim().to_string()) {
                    if let Some(stem) = Path::new(&s).file_stem().and_then(|v| v.to_str()) {
                        if !stem.is_empty() {
                            return Some(stem.to_string());
                        }
                    }
                }
            }
        }
        Some(format!("光盘 {}", index + 1))
    }

    /// Eject virtual tray, switch to `index`, and close tray (P1-2 multi-disc swap).
    pub fn swap_disk(&mut self, index: usize) -> Result<(), String> {
        let dc = self
            .ctx
            .disk_control
            .ok_or_else(|| "当前核心不支持多盘切换".to_string())?;
        let count = self.disk_count();
        if count == 0 || index >= count {
            return Err(format!("光盘索引 {index} 超出范围 (共 {count} 张)"));
        }
        let set_eject = dc
            .set_eject_state
            .ok_or_else(|| "核心未提供光驱弹出接口".to_string())?;
        let set_idx = dc
            .set_image_index
            .ok_or_else(|| "核心未提供切盘接口".to_string())?;
        let ctx_ptr = self.ctx.as_mut() as *mut CallbackContext;
        ACTIVE_CTX.with(|c| c.set(ctx_ptr));
        unsafe {
            let already_ejected = dc.get_eject_state.map(|f| f()).unwrap_or(false);
            if !already_ejected && !set_eject(true) {
                return Err("弹出虚拟光驱失败".to_string());
            }
            if !set_idx(index as c_uint) {
                let _ = set_eject(false);
                return Err(format!("切换至光盘 {} 失败", index + 1));
            }
            if !set_eject(false) {
                return Err("关闭虚拟光驱失败".to_string());
            }
        }
        Ok(())
    }

    pub fn frame_size(&self) -> (usize, usize) {
        (self.ctx.frame_width, self.ctx.frame_height)
    }

    pub fn frame_pixels(&self) -> &[u32] {
        &self.ctx.frame_pixels
    }

    pub fn is_hw_render(&self) -> bool {
        self.ctx.hw_render_enabled
    }

    pub fn render_scale(&self) -> u8 {
        self.ctx.render_scale
    }

    /// Update internal rendering resolution scale (`1` / `2` / `3`) at runtime and flag
    /// `variables_updated = true` for `RETRO_ENVIRONMENT_GET_VARIABLE_UPDATE`.
    /// Returns `true` if the core requires a restart to apply the new scale.
    pub fn set_render_scale(&mut self, scale: u8) -> bool {
        let clamped = scale.clamp(1, 3);
        if self.ctx.render_scale != clamped {
            self.ctx.render_scale = clamped;
            self.ctx.variables_updated = true;
            if self.ctx.hw_render_enabled {
                let (min_w, min_h) = min_fbo_dims_for_scale(clamped);
                if let Some(ref mut fbo) = self.ctx.hw_fbo {
                    if min_w > fbo.fbo_w || min_h > fbo.fbo_h {
                        unsafe {
                            fbo.ensure_capacity(min_w, min_h);
                        }
                    }
                }
            }
        }
        let name = self
            .core_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&self.library_name);
        core_requires_restart_for_scale(name)
    }

    /// Set a runtime core option override and mark `variables_updated = true`.
    pub fn set_core_option(&mut self, key: &str, value: &str) {
        self.ctx.set_core_option(key, value);
    }

    pub fn hw_render_frame(&self) -> Option<HwFrameInfo> {
        self.ctx.hw_fbo.as_ref().and_then(HwFboState::frame_info)
    }

    /// Resampled 44.1 kHz stereo interleaved `i16` samples generated by the last `run_frame()`.
    pub fn audio_samples_44100(&self) -> &[i16] {
        &self.ctx.resampled_audio_buf
    }

    /// Discard any raw and resampled audio samples buffered during silent prewarm frames.
    pub fn clear_audio_buffers(&mut self) {
        self.ctx.raw_audio_buf.clear();
        self.ctx.resampled_audio_buf.clear();
    }

    pub fn shutdown_requested(&self) -> bool {
        self.ctx.shutdown_requested
    }

    /// Advance the core by one frame using single-player `input` on port 0.
    pub fn run_frame(&mut self, input: &JoypadState) {
        let seats = [*input, JoypadState::default(), JoypadState::default(), JoypadState::default()];
        self.run_frame_netplay(&seats);
    }

    /// Advance the core by one frame using synchronized multi-device seat inputs (1P-4P).
    pub fn run_frame_netplay(&mut self, seat_inputs: &[JoypadState; 4]) {
        self.ctx.inputs = *seat_inputs;
        self.ctx.raw_audio_buf.clear();
        self.ctx.resampled_audio_buf.clear();

        if self.ctx.hw_resize_pending {
            self.ctx.hw_resize_pending = false;
            let req_w = self
                .ctx
                .av_info
                .geometry
                .max_width
                .max(self.ctx.av_info.geometry.base_width)
                .max(self.ctx.frame_width as u32);
            let req_h = self
                .ctx
                .av_info
                .geometry
                .max_height
                .max(self.ctx.av_info.geometry.base_height)
                .max(self.ctx.frame_height as u32);
            if let Some(ref mut fbo) = self.ctx.hw_fbo {
                unsafe {
                    fbo.ensure_capacity(req_w, req_h);
                }
            }
        }

        let ctx_ptr = &mut *self.ctx as *mut CallbackContext;
        ACTIVE_CTX.with(|c| c.set(ctx_ptr));
        unsafe {
            if let Some(ft) = self.ctx.frame_time_cb {
                if let Some(cb) = ft.callback {
                    cb(ft.reference.max(1));
                }
            }
            (self.fn_run)();
            if let Some(ac) = self.ctx.audio_cb {
                if let Some(cb) = ac.callback {
                    cb();
                }
            }
        }

        if self.ctx.hw_render_enabled {
            if self.ctx.hw_resize_pending {
                self.ctx.hw_resize_pending = false;
                let req_w = self
                    .ctx
                    .av_info
                    .geometry
                    .max_width
                    .max(self.ctx.av_info.geometry.base_width)
                    .max(self.ctx.frame_width as u32);
                let req_h = self
                    .ctx
                    .av_info
                    .geometry
                    .max_height
                    .max(self.ctx.av_info.geometry.base_height)
                    .max(self.ctx.frame_height as u32);
                if let Some(ref mut fbo) = self.ctx.hw_fbo {
                    unsafe {
                        fbo.ensure_capacity(req_w, req_h);
                    }
                }
            }
            if let Some(ref fbo) = self.ctx.hw_fbo {
                unsafe {
                    fbo.reset_gl_baseline();
                }
            }
        }

        if self.ctx.av_info_dirty {
            self.resampler
                .set_input_rate(self.ctx.av_info.timing.sample_rate);
            self.ctx.av_info_dirty = false;
        }
        if !self.ctx.raw_audio_buf.is_empty() {
            self.resampler
                .process_interleaved(&self.ctx.raw_audio_buf, &mut self.ctx.resampled_audio_buf);
        }
    }

    /// Inform the core of the controller device type attached to `port` (e.g. `RETRO_DEVICE_JOYPAD`).
    pub fn set_controller_port_device(&mut self, port: u32, device: u32) {
        if let Some(set_dev) = self.fn_set_port_device {
            let ctx_ptr = &mut *self.ctx as *mut CallbackContext;
            ACTIVE_CTX.with(|c| c.set(ctx_ptr));
            unsafe {
                set_dev(port as c_uint, device as c_uint);
            }
        }
    }

    pub fn supports_netpacket(&self) -> bool {
        self.ctx.netpacket.is_some()
    }

    pub fn netpacket_protocol_version(&self) -> Option<&str> {
        self.ctx.netpacket_protocol_version.as_deref()
    }

    pub fn start_netpacket(&mut self, local_client_id: u16) -> bool {
        let Some(cb) = self.ctx.netpacket else {
            return false;
        };
        self.ctx.netpacket_local_id = local_client_id;
        self.ctx.netpacket_tx.clear();
        self.ctx.netpacket_rx.clear();
        let ctx_ptr = &mut *self.ctx as *mut CallbackContext;
        ACTIVE_CTX.with(|c| c.set(ctx_ptr));
        if let Some(start_fn) = cb.start {
            unsafe {
                start_fn(local_client_id, netpacket_send_cb, netpacket_poll_receive_cb);
            }
        }
        self.ctx.netpacket_started = true;
        true
    }

    pub fn poll_netpacket(&mut self) {
        let Some(cb) = self.ctx.netpacket else {
            return;
        };
        if !self.ctx.netpacket_started {
            return;
        }
        let ctx_ptr = &mut *self.ctx as *mut CallbackContext;
        ACTIVE_CTX.with(|c| c.set(ctx_ptr));
        unsafe {
            netpacket_poll_receive_cb();
            if let Some(poll_fn) = cb.poll {
                poll_fn();
            }
        }
    }

    pub fn stop_netpacket(&mut self) {
        if let Some(cb) = self.ctx.netpacket {
            if self.ctx.netpacket_started {
                let ctx_ptr = &mut *self.ctx as *mut CallbackContext;
                ACTIVE_CTX.with(|c| c.set(ctx_ptr));
                if let Some(stop_fn) = cb.stop {
                    unsafe { stop_fn() };
                }
            }
        }
        self.ctx.netpacket_started = false;
        self.ctx.netpacket_tx.clear();
        self.ctx.netpacket_rx.clear();
    }

    pub fn notify_netpacket_peer_connected(&mut self, client_id: u16) -> bool {
        let Some(cb) = self.ctx.netpacket else {
            return false;
        };
        if !self.ctx.netpacket_started {
            return false;
        }
        let ctx_ptr = &mut *self.ctx as *mut CallbackContext;
        ACTIVE_CTX.with(|c| c.set(ctx_ptr));
        if let Some(f) = cb.connected {
            unsafe { f(client_id) }
        } else {
            true
        }
    }

    pub fn notify_netpacket_peer_disconnected(&mut self, client_id: u16) {
        if let Some(cb) = self.ctx.netpacket {
            if self.ctx.netpacket_started {
                let ctx_ptr = &mut *self.ctx as *mut CallbackContext;
                ACTIVE_CTX.with(|c| c.set(ctx_ptr));
                if let Some(f) = cb.disconnected {
                    unsafe { f(client_id) };
                }
            }
        }
    }

    /// Push a received remote netpacket frame to be delivered on the next `poll_netpacket()`.
    pub fn push_netpacket_inbound(&mut self, from_id: u16, to_id: u16, flags: u32, payload: Vec<u8>) {
        self.ctx.netpacket_rx.push(RawNetpacket {
            from_id,
            to_id,
            flags,
            payload,
        });
    }

    /// Drain outbound netpacket frames emitted by the core since the previous drain.
    /// Returns `(from_id, to_id, flags, payload)`.
    pub fn drain_netpacket_outbound(&mut self) -> Vec<(u16, u16, u32, Vec<u8>)> {
        self.ctx
            .netpacket_tx
            .drain(..)
            .map(|p| (p.from_id, p.to_id, p.flags, p.payload))
            .collect()
    }

    /// Blit the latest rendered core frame onto an `ARGB8888` canvas.
    pub fn blit_to_canvas(&self, dst: &mut [u32], dst_w: usize, dst_h: usize, mode: AspectMode) {
        self.blit_to_canvas_filtered(dst, dst_w, dst_h, mode, VideoFilter::None);
    }

    /// Blit the latest rendered core frame onto an `ARGB8888` canvas with a `VideoFilter`.
    pub fn blit_to_canvas_filtered(
        &self,
        dst: &mut [u32],
        dst_w: usize,
        dst_h: usize,
        mode: AspectMode,
        filter: VideoFilter,
    ) {
        if self.ctx.frame_width == 0 || self.ctx.frame_height == 0 {
            return;
        }
        blit_to_canvas_filtered(
            &self.ctx.frame_pixels,
            self.ctx.frame_width,
            self.ctx.frame_height,
            self.aspect_ratio(),
            dst,
            dst_w,
            dst_h,
            mode,
            filter,
        );
    }

    pub fn supports_cheats(&self) -> bool {
        self.fn_cheat_reset.is_some() && self.fn_cheat_set.is_some()
    }

    pub fn reset_cheats(&mut self) {
        if let Some(f) = self.fn_cheat_reset {
            let ctx_ptr = &mut *self.ctx as *mut CallbackContext;
            ACTIVE_CTX.with(|c| c.set(ctx_ptr));
            unsafe { f() };
        }
    }

    pub fn apply_cheats(&mut self, cheats: &[crate::cheats::CheatEntry]) {
        self.reset_cheats();
        let Some(set_fn) = self.fn_cheat_set else {
            return;
        };
        let ctx_ptr = &mut *self.ctx as *mut CallbackContext;
        ACTIVE_CTX.with(|c| c.set(ctx_ptr));
        for (i, entry) in cheats.iter().enumerate() {
            if let Ok(c_code) = CString::new(entry.code.as_str()) {
                unsafe {
                    set_fn(i as c_uint, entry.enabled, c_code.as_ptr());
                }
            }
        }
    }

    pub fn reset(&mut self) {
        let ctx_ptr = &mut *self.ctx as *mut CallbackContext;
        ACTIVE_CTX.with(|c| c.set(ctx_ptr));
        unsafe {
            (self.fn_reset)();
        }
        self.resampler.reset();
    }

    /// Persist battery-backed SRAM (`RETRO_MEMORY_SAVE_RAM`) to `path`.
    /// Returns the number of bytes written (`0` if the core exposes no SRAM).
    pub fn save_sram(&self, path: &Path) -> Result<usize, String> {
        unsafe {
            let size = (self.fn_get_memory_size)(RETRO_MEMORY_SAVE_RAM);
            if size == 0 {
                return Ok(0);
            }
            let ptr = (self.fn_get_memory_data)(RETRO_MEMORY_SAVE_RAM) as *const u8;
            if ptr.is_null() {
                return Ok(0);
            }
            let data = std::slice::from_raw_parts(ptr, size);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create save dir {}: {e}", parent.display()))?;
            }
            let mut file = fs::File::create(path)
                .map_err(|e| format!("failed to create {}: {e}", path.display()))?;
            file.write_all(data)
                .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
            let _ = file.sync_all();
            Ok(size)
        }
    }

    /// Load battery-backed SRAM (`RETRO_MEMORY_SAVE_RAM`) from `path` if present.
    /// Returns the number of bytes loaded (`0` if file missing or core has no SRAM).
    pub fn load_sram(&mut self, path: &Path) -> Result<usize, String> {
        if !path.is_file() {
            return Ok(0);
        }
        let bytes = fs::read(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        if bytes.is_empty() {
            return Ok(0);
        }
        unsafe {
            let size = (self.fn_get_memory_size)(RETRO_MEMORY_SAVE_RAM);
            let ptr = (self.fn_get_memory_data)(RETRO_MEMORY_SAVE_RAM) as *mut u8;
            if size == 0 || ptr.is_null() {
                return Ok(0);
            }
            let n = bytes.len().min(size);
            ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, n);
            Ok(n)
        }
    }

    /// Capture an instant save state (`retro_serialize`).
    pub fn serialize(&self) -> Option<Vec<u8>> {
        unsafe {
            let size = (self.fn_serialize_size)();
            if size == 0 {
                return None;
            }
            let mut buf = vec![0u8; size];
            if (self.fn_serialize)(buf.as_mut_ptr() as *mut c_void, size) {
                Some(buf)
            } else {
                None
            }
        }
    }

    /// Restore an instant save state (`retro_unserialize`).
    pub fn unserialize(&mut self, data: &[u8]) -> bool {
        if data.is_empty() {
            return false;
        }
        let ctx_ptr = &mut *self.ctx as *mut CallbackContext;
        ACTIVE_CTX.with(|c| c.set(ctx_ptr));
        unsafe { (self.fn_unserialize)(data.as_ptr() as *const c_void, data.len()) }
    }
}

impl Drop for LibretroCore {
    fn drop(&mut self) {
        self.stop_netpacket();
        let ctx_ptr = &mut *self.ctx as *mut CallbackContext;
        ACTIVE_CTX.with(|c| c.set(ctx_ptr));
        unsafe {
            if self.ctx.hw_render_enabled {
                if let Some(cb) = self.ctx.hw_callback {
                    if let Some(destroy_fn) = cb.context_destroy {
                        eprintln!("FluxUI libretro: invoking HW context_destroy()");
                        destroy_fn();
                    }
                }
                if let Some(mut fbo) = self.ctx.hw_fbo.take() {
                    fbo.reset_gl_baseline();
                    fbo.destroy();
                }
            }
            if let Some(ac) = self.ctx.audio_cb.take() {
                if let Some(set_state) = ac.set_state {
                    set_state(false);
                }
            }
            if self.game_loaded {
                (self.fn_unload_game)();
                self.game_loaded = false;
            }
            (self.fn_deinit)();
        }
        ACTIVE_CTX.with(|c| c.set(ptr::null_mut()));
        CORE_ACTIVE.store(false, Ordering::SeqCst);
        if let Some(ref tmp) = self.temp_rom_path {
            let _ = fs::remove_file(tmp);
        }
    }
}
}

#[cfg(unix)]
pub use unix_core::LibretroCore;

#[cfg(not(unix))]
pub struct LibretroCore;

#[cfg(not(unix))]
impl LibretroCore {
    pub fn load(
        _core_path: &Path,
        _rom_path: &Path,
        _system_dir: &Path,
        _save_dir: &Path,
    ) -> Result<Self, LoadError> {
        Err(LoadError::Dlopen(
            "in-process libretro dlopen is only supported on Unix targets".into(),
        ))
    }

    pub fn load_with_hw(
        _core_path: &Path,
        _rom_path: &Path,
        _system_dir: &Path,
        _save_dir: &Path,
        _hw_host: Option<HwRenderHost>,
    ) -> Result<Self, LoadError> {
        Err(LoadError::Dlopen(
            "in-process libretro dlopen is only supported on Unix targets".into(),
        ))
    }

    pub fn load_with_hw_and_scale(
        _core_path: &Path,
        _rom_path: &Path,
        _system_dir: &Path,
        _save_dir: &Path,
        _hw_host: Option<HwRenderHost>,
        _render_scale: u8,
    ) -> Result<Self, LoadError> {
        Err(LoadError::Dlopen(
            "in-process libretro dlopen is only supported on Unix targets".into(),
        ))
    }

    pub fn load_with_hw_scale_and_opts(
        _core_path: &Path,
        _rom_path: &Path,
        _system_dir: &Path,
        _save_dir: &Path,
        _hw_host: Option<HwRenderHost>,
        _render_scale: u8,
        _extra_core_options: &[(String, String)],
    ) -> Result<Self, LoadError> {
        Err(LoadError::Dlopen(
            "in-process libretro dlopen is only supported on Unix targets".into(),
        ))
    }

    pub fn library_name(&self) -> &str {
        ""
    }

    pub fn core_path(&self) -> &Path {
        Path::new("")
    }

    pub fn fps(&self) -> f64 {
        60.0
    }

    pub fn sample_rate(&self) -> f64 {
        44_100.0
    }

    pub fn rotation(&self) -> u32 {
        0
    }

    pub fn set_extra_rotation(&mut self, _rot: u32) {}

    pub fn aspect_ratio(&self) -> f32 {
        4.0 / 3.0
    }

    pub fn disk_count(&self) -> usize {
        0
    }

    pub fn disk_index(&self) -> Option<usize> {
        None
    }

    pub fn disk_ejected(&self) -> bool {
        false
    }

    pub fn disk_label(&self, _index: usize) -> Option<String> {
        None
    }

    pub fn swap_disk(&mut self, _index: usize) -> Result<(), String> {
        Err("当前平台不支持多盘切换".to_string())
    }

    pub fn frame_size(&self) -> (usize, usize) {
        (0, 0)
    }

    pub fn frame_pixels(&self) -> &[u32] {
        &[]
    }

    pub fn is_hw_render(&self) -> bool {
        false
    }

    pub fn render_scale(&self) -> u8 {
        1
    }

    pub fn set_render_scale(&mut self, _scale: u8) -> bool {
        false
    }

    pub fn set_core_option(&mut self, _key: &str, _value: &str) {}

    pub fn hw_render_frame(&self) -> Option<HwFrameInfo> {
        None
    }

    pub fn audio_samples_44100(&self) -> &[i16] {
        &[]
    }

    pub fn clear_audio_buffers(&mut self) {}

    pub fn shutdown_requested(&self) -> bool {
        true
    }

    pub fn run_frame(&mut self, _input: &JoypadState) {}

    pub fn run_frame_netplay(&mut self, _seat_inputs: &[JoypadState; 4]) {}

    pub fn set_controller_port_device(&mut self, _port: u32, _device: u32) {}

    pub fn supports_netpacket(&self) -> bool {
        false
    }

    pub fn netpacket_protocol_version(&self) -> Option<&str> {
        None
    }

    pub fn start_netpacket(&mut self, _local_client_id: u16) -> bool {
        false
    }

    pub fn poll_netpacket(&mut self) {}

    pub fn stop_netpacket(&mut self) {}

    pub fn notify_netpacket_peer_connected(&mut self, _client_id: u16) -> bool {
        false
    }

    pub fn notify_netpacket_peer_disconnected(&mut self, _client_id: u16) {}

    pub fn push_netpacket_inbound(&mut self, _from_id: u16, _to_id: u16, _flags: u32, _payload: Vec<u8>) {}

    pub fn drain_netpacket_outbound(&mut self) -> Vec<(u16, u16, u32, Vec<u8>)> {
        Vec::new()
    }

    pub fn blit_to_canvas(&self, _dst: &mut [u32], _dst_w: usize, _dst_h: usize, _mode: AspectMode) {}

    pub fn blit_to_canvas_filtered(
        &self,
        _dst: &mut [u32],
        _dst_w: usize,
        _dst_h: usize,
        _mode: AspectMode,
        _filter: VideoFilter,
    ) {
    }

    pub fn supports_cheats(&self) -> bool {
        false
    }

    pub fn reset_cheats(&mut self) {}

    pub fn apply_cheats(&mut self, _cheats: &[crate::cheats::CheatEntry]) {}

    pub fn reset(&mut self) {}

    pub fn save_sram(&self, _path: &Path) -> Result<usize, String> {
        Ok(0)
    }

    pub fn load_sram(&mut self, _path: &Path) -> Result<usize, String> {
        Ok(0)
    }

    pub fn serialize(&self) -> Option<Vec<u8>> {
        None
    }

    pub fn unserialize(&mut self, _data: &[u8]) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("flux_libretro_{tag}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolves_core_path_with_tf_card_priority_over_emmc_and_none_when_missing() {
        let root = make_temp_dir("resolve");
        let tf_dir = root.join("sdcard_cores");
        let emmc_dir = root.join("emmc_libretro");
        let usr_dir = root.join("usr_libretro");
        fs::create_dir_all(&tf_dir).unwrap();
        fs::create_dir_all(&emmc_dir).unwrap();
        fs::create_dir_all(&usr_dir).unwrap();

        let tf_core = tf_dir.join("mgba_libretro.so");
        let emmc_core = emmc_dir.join("mgba_libretro.so");
        let emmc_only = emmc_dir.join("snes9x_libretro.so");
        fs::write(&tf_core, b"tf").unwrap();
        fs::write(&emmc_core, b"emmc").unwrap();
        fs::write(&emmc_only, b"emmc-snes").unwrap();

        let dirs = vec![tf_dir.clone(), emmc_dir.clone(), usr_dir.clone()];

        // 1. TF card takes precedence over eMMC when both exist.
        assert_eq!(
            resolve_core_path_in("mgba_libretro.so", &dirs),
            Some(tf_core.clone())
        );
        // Also matches without `.so` suffix.
        assert_eq!(
            resolve_core_path_in("mgba_libretro", &dirs),
            Some(tf_core)
        );
        // 2. Falls through to eMMC when TF card does not contain the core.
        assert_eq!(
            resolve_core_path_in("snes9x_libretro.so", &dirs),
            Some(emmc_only)
        );
        // 3. Returns None when missing everywhere (triggers RetroArch fallback).
        assert_eq!(resolve_core_path_in("nonexistent_libretro.so", &dirs), None);

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn environment_cb_registers_netpacket_and_input_state_routes_4_ports() {
        use std::ffi::CString;
        use std::ptr;

        unsafe extern "C" fn dummy_start(
            _client_id: u16,
            _send_fn: RetroNetpacketSendFn,
            _poll_receive_fn: RetroNetpacketPollReceiveFn,
        ) {}
        unsafe extern "C" fn dummy_receive(_buf: *const c_void, _len: usize, _client_id: u16) {}
        unsafe extern "C" fn dummy_stop() {}
        unsafe extern "C" fn dummy_poll() {}

        let proto = CString::new("1.0").unwrap();
        let cb = RetroNetpacketCallback {
            start: Some(dummy_start),
            receive: Some(dummy_receive),
            stop: Some(dummy_stop),
            poll: Some(dummy_poll),
            connected: None,
            disconnected: None,
            protocol_version: proto.as_ptr(),
        };

        let mut ctx = unix_core::CallbackContext::new(
            CString::new("/tmp").unwrap(),
            CString::new("/tmp").unwrap(),
            CString::new("/tmp/core.so").unwrap(),
            None,
        );
        unix_core::ACTIVE_CTX.with(|c| c.set(&mut ctx as *mut unix_core::CallbackContext));
        unsafe {
            assert!(unix_core::environment_cb(
                RETRO_ENVIRONMENT_SET_NETPACKET_INTERFACE,
                &cb as *const RetroNetpacketCallback as *mut c_void
            ));
            assert_eq!(
                unix_core::input_state_cb(4, RETRO_DEVICE_JOYPAD, 0, RETRO_DEVICE_ID_JOYPAD_A),
                0
            );
        }
        unix_core::ACTIVE_CTX.with(|c| c.set(ptr::null_mut()));
    }

    #[test]
    fn resolve_content_info_override_matches_extensions_and_falls_back() {
        let overrides = vec![
            (vec!["pce".into(), "sgx".into()], false, true),
            (
                vec!["cue".into(), "ccd".into(), "chd".into(), "toc".into(), "m3u".into()],
                true,
                false,
            ),
        ];

        assert_eq!(
            resolve_content_info_override(&overrides, "pce", true),
            (false, true)
        );
        assert_eq!(
            resolve_content_info_override(&overrides, ".SGX", true),
            (false, true)
        );
        assert_eq!(
            resolve_content_info_override(&overrides, "CUE", false),
            (true, false)
        );
        assert_eq!(
            resolve_content_info_override(&overrides, "chd", false),
            (true, false)
        );
        assert_eq!(
            resolve_content_info_override(&overrides, "bin", true),
            (true, false)
        );
        assert_eq!(
            resolve_content_info_override(&overrides, "bin", false),
            (false, false)
        );
        assert_eq!(
            extract_game_info_parts(Path::new("/mnt/sdcard/Roms/PCECD/Akumajou.CUE")),
            (
                "/mnt/sdcard/Roms/PCECD".to_string(),
                "Akumajou".to_string(),
                "cue".to_string()
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn environment_cb_handles_content_info_override_and_game_info_ext() {
        use std::ffi::{CStr, CString};
        use std::ptr;

        let mut ctx = unix_core::CallbackContext::new(
            CString::new("/bios").unwrap(),
            CString::new("/saves").unwrap(),
            CString::new("/cores/beetle_pce_fast_libretro.so").unwrap(),
            None,
        );
        unix_core::ACTIVE_CTX.with(|c| c.set(&mut ctx as *mut unix_core::CallbackContext));

        let ext_hucard = CString::new("pce|sgx").unwrap();
        let ext_disc = CString::new("cue|ccd|chd|toc|m3u").unwrap();
        let overrides = [
            RetroSystemContentInfoOverride {
                extensions: ext_hucard.as_ptr(),
                need_fullpath: false,
                persistent_data: true,
            },
            RetroSystemContentInfoOverride {
                extensions: ext_disc.as_ptr(),
                need_fullpath: true,
                persistent_data: false,
            },
            RetroSystemContentInfoOverride {
                extensions: ptr::null(),
                need_fullpath: false,
                persistent_data: false,
            },
        ];

        unsafe {
            assert!(unix_core::environment_cb(
                RETRO_ENVIRONMENT_SET_CONTENT_INFO_OVERRIDE,
                ptr::null_mut()
            ));
            assert!(unix_core::environment_cb(
                RETRO_ENVIRONMENT_SET_CONTENT_INFO_OVERRIDE,
                overrides.as_ptr() as *mut c_void
            ));

            // Before game_info_ext is populated, GET_GAME_INFO_EXT returns false.
            let mut out_ptr: *const RetroGameInfoExt = ptr::null();
            assert!(!unix_core::environment_cb(
                RETRO_ENVIRONMENT_GET_GAME_INFO_EXT,
                &mut out_ptr as *mut *const RetroGameInfoExt as *mut c_void
            ));
        }

        // Verify parsed overrides drive resolution accurately.
        assert_eq!(
            resolve_content_info_override(ctx.content_overrides(), "pce", true),
            (false, true)
        );
        assert_eq!(
            resolve_content_info_override(ctx.content_overrides(), "cue", false),
            (true, false)
        );

        let mut storage = Box::new(unix_core::GameInfoExtStorage::new(
            CString::new("/mnt/sdcard/Roms/PCECD/Dracula X.cue").unwrap(),
            CString::new("/mnt/sdcard/Roms/PCECD").unwrap(),
            CString::new("Dracula X").unwrap(),
            CString::new("cue").unwrap(),
            None,
            false,
        ));
        let expected_dir = "/mnt/sdcard/Roms/PCECD";
        let expected_name = "Dracula X";
        let expected_ext = "cue";
        let raw_ptr = &storage.info as *const RetroGameInfoExt;
        assert!(!storage.info.persistent_data);
        assert!(storage.info.data.is_null());
        storage.release_non_persistent_rom();
        assert_eq!(raw_ptr, &storage.info as *const RetroGameInfoExt);

        // Attach via CallbackContext helper path by creating a persistent ROM entry.
        let persist_storage = Box::new(unix_core::GameInfoExtStorage::new(
            CString::new("/mnt/sdcard/Roms/PCE/Soldier Blade.pce").unwrap(),
            CString::new("/mnt/sdcard/Roms/PCE").unwrap(),
            CString::new("Soldier Blade").unwrap(),
            CString::new("pce").unwrap(),
            Some(vec![1, 2, 3, 4]),
            true,
        ));
        assert!(persist_storage.info.persistent_data);
        assert_eq!(persist_storage.info.size, 4);
        assert!(!persist_storage.info.data.is_null());

        unsafe {
            assert_eq!(CStr::from_ptr(storage.info.dir).to_str().unwrap(), expected_dir);
            assert_eq!(CStr::from_ptr(storage.info.name).to_str().unwrap(), expected_name);
            assert_eq!(CStr::from_ptr(storage.info.ext).to_str().unwrap(), expected_ext);
            assert_eq!(CStr::from_ptr(persist_storage.info.ext).to_str().unwrap(), "pce");
        }

        // Also validate environment_cb(GET_GAME_INFO_EXT) returns the exact boxed pointer.
        ctx.set_game_info_ext_for_test(storage);
        unsafe {
            let mut out_ptr: *const RetroGameInfoExt = ptr::null();
            assert!(unix_core::environment_cb(
                RETRO_ENVIRONMENT_GET_GAME_INFO_EXT,
                &mut out_ptr as *mut *const RetroGameInfoExt as *mut c_void
            ));
            assert!(!out_ptr.is_null());
            assert_eq!(CStr::from_ptr((*out_ptr).dir).to_str().unwrap(), expected_dir);
            assert_eq!(CStr::from_ptr((*out_ptr).name).to_str().unwrap(), expected_name);
            assert_eq!(CStr::from_ptr((*out_ptr).ext).to_str().unwrap(), expected_ext);
        }

        unix_core::ACTIVE_CTX.with(|c| c.set(ptr::null_mut()));
    }

    #[cfg(unix)]
    #[test]
    fn environment_cb_handles_extended_core_queries_safely() {
        use std::ffi::CString;
        use std::ptr;
        let mut ctx = unix_core::CallbackContext::new(
            CString::new("/tmp").unwrap(),
            CString::new("/tmp").unwrap(),
            CString::new("/tmp/core.so").unwrap(),
            None,
        );
        unix_core::ACTIVE_CTX.with(|c| c.set(&mut ctx as *mut unix_core::CallbackContext));
        unsafe {
            let mut av_enable: c_uint = 0;
            assert!(unix_core::environment_cb(
                RETRO_ENVIRONMENT_GET_AUDIO_VIDEO_ENABLE,
                &mut av_enable as *mut c_uint as *mut c_void
            ));
            assert_eq!(av_enable, 0b11);
            assert!(unix_core::environment_cb(RETRO_ENVIRONMENT_SET_CONTROLLER_INFO, ptr::null_mut()));
            // Verify SET_VARIABLES populates default core options (fixes EasyRPG strcmp(NULL) SIGSEGV)
            let k_dbg = CString::new("easyrpg_debug_mode").unwrap();
            let v_dbg = CString::new("Debug menu and walk through walls; Disabled|Enabled").unwrap();
            let vars = [
                RetroVariable { key: k_dbg.as_ptr(), value: v_dbg.as_ptr() },
                RetroVariable { key: ptr::null(), value: ptr::null() },
            ];
            assert!(unix_core::environment_cb(
                RETRO_ENVIRONMENT_SET_VARIABLES,
                vars.as_ptr() as *mut c_void
            ));
            let mut query = RetroVariable { key: k_dbg.as_ptr(), value: ptr::null() };
            assert!(unix_core::environment_cb(
                RETRO_ENVIRONMENT_GET_VARIABLE,
                &mut query as *mut RetroVariable as *mut c_void
            ));
            assert!(!query.value.is_null());
            assert_eq!(std::ffi::CStr::from_ptr(query.value).to_str().unwrap(), "Disabled");
            // Verify SET_FRAME_TIME_CALLBACK and SET_AUDIO_CALLBACK are accepted cleanly
            let ft_cb = RetroFrameTimeCallback { callback: None, reference: 16667 };
            assert!(unix_core::environment_cb(
                RETRO_ENVIRONMENT_SET_FRAME_TIME_CALLBACK,
                &ft_cb as *const RetroFrameTimeCallback as *mut c_void
            ));
            let au_cb = RetroAudioCallback { callback: None, set_state: None };
            assert!(unix_core::environment_cb(
                RETRO_ENVIRONMENT_SET_AUDIO_CALLBACK,
                &au_cb as *const RetroAudioCallback as *mut c_void
            ));
            assert!(unix_core::environment_cb(RETRO_ENVIRONMENT_SET_DISK_CONTROL_INTERFACE, ptr::null_mut()));
            assert!(unix_core::environment_cb(RETRO_ENVIRONMENT_SET_MEMORY_MAPS, ptr::null_mut()));
            assert!(unix_core::environment_cb(RETRO_ENVIRONMENT_SET_SUPPORT_ACHIEVEMENTS, ptr::null_mut()));
            assert!(!unix_core::environment_cb(RETRO_ENVIRONMENT_GET_VFS_INTERFACE, ptr::null_mut()));
            assert!(!unix_core::environment_cb(RETRO_ENVIRONMENT_GET_INPUT_BITMASKS, ptr::null_mut()));
            assert!(!unix_core::environment_cb(RETRO_ENVIRONMENT_SET_HW_SHARED_CONTEXT, ptr::null_mut()));
            let mut log_cb = RetroLogCallback { log: None };
            assert!(unix_core::environment_cb(
                RETRO_ENVIRONMENT_GET_LOG_INTERFACE,
                &mut log_cb as *mut RetroLogCallback as *mut c_void
            ));
            assert!(log_cb.log.is_some());
            assert!(unix_core::environment_cb(
                RETRO_ENVIRONMENT_SET_MESSAGE,
                ptr::null_mut()
            ));
            let mut rot: c_uint = 3;
            assert!(unix_core::environment_cb(
                RETRO_ENVIRONMENT_SET_ROTATION,
                &mut rot as *mut c_uint as *mut c_void
            ));
            rot = 4;
            assert!(!unix_core::environment_cb(
                RETRO_ENVIRONMENT_SET_ROTATION,
                &mut rot as *mut c_uint as *mut c_void
            ));
        }
        unix_core::ACTIVE_CTX.with(|c| c.set(ptr::null_mut()));
    }

    #[test]
    fn hw_context_negotiation_matches_active_gles_major() {
        assert!(hw_context_supported(RETRO_HW_CONTEXT_OPENGLES3, 0, 3));
        assert!(hw_context_supported(RETRO_HW_CONTEXT_OPENGLES2, 0, 3));
        assert!(hw_context_supported(RETRO_HW_CONTEXT_OPENGLES_VERSION, 3, 3));
        assert!(hw_context_supported(RETRO_HW_CONTEXT_OPENGLES_VERSION, 2, 3));
        assert!(!hw_context_supported(RETRO_HW_CONTEXT_OPENGLES_VERSION, 4, 3));
        assert!(!hw_context_supported(RETRO_HW_CONTEXT_OPENGLES3, 0, 2));
        assert!(hw_context_supported(RETRO_HW_CONTEXT_OPENGLES2, 0, 2));
        assert!(!hw_context_supported(RETRO_HW_CONTEXT_VULKAN, 0, 3));
        assert!(!hw_context_supported(RETRO_HW_CONTEXT_OPENGL_CORE, 3, 3));
        assert!(!hw_context_supported(RETRO_HW_CONTEXT_OPENGLES2, 0, 0));
    }

    #[cfg(unix)]
    #[test]
    fn environment_cb_handles_hw_render_negotiation_with_and_without_host() {
        use std::ffi::CString;
        use std::ptr;

        unsafe extern "C" fn dummy_gpa(_sym: *const c_char) -> *const c_void {
            ptr::null()
        }

        let mut ctx_no_gl = unix_core::CallbackContext::new(
            CString::new("/tmp").unwrap(),
            CString::new("/tmp").unwrap(),
            CString::new("/tmp/core.so").unwrap(),
            None,
        );
        unix_core::ACTIVE_CTX.with(|c| c.set(&mut ctx_no_gl as *mut unix_core::CallbackContext));
        unsafe {
            let mut pref: c_uint = 0;
            assert!(!unix_core::environment_cb(
                RETRO_ENVIRONMENT_GET_PREFERRED_HW_RENDER,
                &mut pref as *mut c_uint as *mut c_void
            ));
            let mut cb = RetroHwRenderCallback {
                context_type: RETRO_HW_CONTEXT_OPENGLES3,
                ..RetroHwRenderCallback::default()
            };
            assert!(!unix_core::environment_cb(
                RETRO_ENVIRONMENT_SET_HW_RENDER,
                &mut cb as *mut RetroHwRenderCallback as *mut c_void
            ));
        }

        let mut ctx_es3 = unix_core::CallbackContext::new(
            CString::new("/tmp").unwrap(),
            CString::new("/tmp").unwrap(),
            CString::new("/tmp/flycast_libretro.so").unwrap(),
            Some(HwRenderHost {
                active_gles_major: 3,
                get_proc_address: dummy_gpa,
            }),
        );
        unix_core::ACTIVE_CTX.with(|c| c.set(&mut ctx_es3 as *mut unix_core::CallbackContext));
        unsafe {
            let mut pref: c_uint = 0;
            assert!(unix_core::environment_cb(
                RETRO_ENVIRONMENT_GET_PREFERRED_HW_RENDER,
                &mut pref as *mut c_uint as *mut c_void
            ));
            assert_eq!(pref, RETRO_HW_CONTEXT_OPENGLES3);
            assert!(!unix_core::environment_cb(
                RETRO_ENVIRONMENT_SET_HW_SHARED_CONTEXT,
                ptr::null_mut()
            ));
            let mut cb = RetroHwRenderCallback {
                context_type: RETRO_HW_CONTEXT_OPENGLES3,
                depth: true,
                stencil: true,
                bottom_left_origin: true,
                ..RetroHwRenderCallback::default()
            };
            assert!(unix_core::environment_cb(
                RETRO_ENVIRONMENT_SET_HW_RENDER,
                &mut cb as *mut RetroHwRenderCallback as *mut c_void
            ));
            assert!(cb.get_current_framebuffer.is_some());
            assert!(cb.get_proc_address.is_some());
        }
        unix_core::ACTIVE_CTX.with(|c| c.set(ptr::null_mut()));
    }

    fn write_test_zip(path: &Path, entries: &[(&str, &[u8])]) {
        use std::io::Write as _;
        let file = std::fs::File::create(path).unwrap();
        let mut zw = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for &(name, data) in entries {
            zw.start_file(name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }

    #[test]
    fn prepare_rom_extracts_zip_in_memory_and_temp_file_and_respects_block_extract() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("fluxui_zip_rom_{nanos}"));
        let cache = root.join("cache");
        std::fs::create_dir_all(&root).unwrap();

        let zip_path = root.join("Pokemon.zip");
        let rom_bytes = b"GBA-ROM-DATA-1234";
        write_test_zip(&zip_path, &[("readme.txt", b"hi"), ("Pokemon.gba", rom_bytes)]);

        // 1. !block_extract + !need_fullpath -> in-memory extraction
        let res = prepare_rom_for_core(
            &zip_path,
            Some("gba|agb|bin"),
            false,
            false,
            &cache,
            MAX_EXTRACTED_ROM_BYTES,
        )
        .unwrap();
        assert_eq!(
            res,
            PreparedRom::ExtractedMemory {
                entry_name: "Pokemon.gba".to_string(),
                bytes: rom_bytes.to_vec(),
            }
        );

        // 2. !block_extract + need_fullpath -> extracted to temp cache dir
        let res_tmp = prepare_rom_for_core(
            &zip_path,
            Some("gba"),
            false,
            true,
            &cache,
            MAX_EXTRACTED_ROM_BYTES,
        )
        .unwrap();
        match res_tmp {
            PreparedRom::ExtractedTempFile { path } => {
                assert!(path.starts_with(&cache));
                assert_eq!(std::fs::read(&path).unwrap(), rom_bytes);
            }
            other => panic!("expected ExtractedTempFile, got {other:?}"),
        }

        // 3. block_extract == true (e.g. fbneo/mame) -> passes .zip directly
        let res_arcade = prepare_rom_for_core(
            &zip_path,
            Some("zip|7z"),
            true,
            true,
            &cache,
            MAX_EXTRACTED_ROM_BYTES,
        )
        .unwrap();
        assert_eq!(res_arcade, PreparedRom::DirectPath { path: zip_path.clone() });

        // 4. No matching extension -> graceful error
        let err = prepare_rom_for_core(
            &zip_path,
            Some("nes|fds"),
            false,
            false,
            &cache,
            MAX_EXTRACTED_ROM_BYTES,
        )
        .unwrap_err();
        assert!(matches!(err, LoadError::RomReadFailed(_)));

        // 5. Size limit (Zip Bomb protection)
        let err_big = prepare_rom_for_core(&zip_path, Some("gba"), false, false, &cache, 8)
            .unwrap_err();
        assert!(matches!(err_big, LoadError::RomReadFailed(_)));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hw_fbo_ring_alternates_write_and_present_slots() {
        let mut ring = HwFboRingIndex::new();
        assert_eq!(ring.write_idx(), 0);
        assert_eq!(ring.present_idx(), None);

        assert_eq!(ring.commit_frame(), 0);
        assert_eq!(ring.present_idx(), Some(0));
        assert_eq!(ring.write_idx(), 1);

        assert_eq!(ring.commit_frame(), 1);
        assert_eq!(ring.present_idx(), Some(1));
        assert_eq!(ring.write_idx(), 0);

        assert_eq!(ring.commit_frame(), 0);
        assert_eq!(ring.present_idx(), Some(0));
        assert_eq!(ring.write_idx(), 1);

        ring.reset();
        assert_eq!(ring.write_idx(), 0);
        assert_eq!(ring.present_idx(), None);
    }

    #[test]
    fn render_scale_core_var_maps_all_3d_cores_and_parses_overrides() {
        assert_eq!(render_scale_core_var("ppsspp_internal_resolution", 1), Some("480x272"));
        assert_eq!(render_scale_core_var("ppsspp_internal_resolution", 2), Some("960x544"));
        assert_eq!(render_scale_core_var("ppsspp_internal_resolution", 3), Some("1440x816"));
        assert_eq!(render_scale_core_var("flycast_internal_resolution", 1), Some("640x480"));
        assert_eq!(render_scale_core_var("flycast_internal_resolution", 2), Some("1280x960"));
        assert_eq!(render_scale_core_var("flycast_internal_resolution", 3), Some("1920x1440"));
        assert_eq!(render_scale_core_var("pcsx_rearmed_neon_enhancement_enable", 1), Some("disabled"));
        assert_eq!(render_scale_core_var("pcsx_rearmed_neon_enhancement_enable", 2), Some("enabled"));
        assert_eq!(render_scale_core_var("pcsx_rearmed_neon_enhancement_enable", 3), Some("enabled"));
        assert_eq!(render_scale_core_var("duckstation_GPU.ResolutionScale", 2), Some("2"));
        assert_eq!(render_scale_core_var("yabasanshiro_resolution_mode", 1), Some("original"));
        assert_eq!(render_scale_core_var("yabasanshiro_resolution_mode", 2), Some("2x"));
        assert_eq!(render_scale_core_var("yabasanshiro_resolution_mode", 3), Some("4x"));
        assert_eq!(render_scale_core_var("mupen64plus-43screensize", 1), Some("320x240"));
        assert_eq!(render_scale_core_var("mupen64plus-43screensize", 2), Some("640x480"));
        assert_eq!(render_scale_core_var("parallel-n64-screensize", 3), Some("960x720"));
        assert_eq!(render_scale_core_var("melonds_opengl_resolution", 2), Some("2x native (512 x 384)"));
        assert_eq!(render_scale_core_var("unknown_opt", 2), None);
        assert!(core_requires_restart_for_scale("yabasanshiro_libretro.so"));
        assert!(!core_requires_restart_for_scale("flycast_libretro.so"));
        assert_eq!(min_fbo_dims_for_scale(1), (640, 480));
        assert_eq!(min_fbo_dims_for_scale(2), (1280, 960));
        assert_eq!(min_fbo_dims_for_scale(3), (1920, 1440));
        assert_eq!(
            parse_core_opt_overrides("flycast_alpha_sorting=per-triangle (normal); ppsspp_inflight_frames=Up to 1"),
            vec![
                ("flycast_alpha_sorting".to_string(), "per-triangle (normal)".to_string()),
                ("ppsspp_inflight_frames".to_string(), "Up to 1".to_string()),
            ]
        );
    }
}
