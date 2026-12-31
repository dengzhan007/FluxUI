//! Hardware-verified SDL2 KMSDRM + Mali-G52 GLES2 video & Linux evdev input backend.
//! Mirrors `baseos-hwtest.c` (GLES2) and `baseos-control-center-input.h` (evdev)
//! so it compiles without target sysroot `-dev` headers, flips cleanly on RK3562 KMSDRM,
//! and reads D-pad, both analog sticks, SELECT, START, and face buttons accurately.

mod dynamic_bg;
pub mod evdev;
mod gles2;
mod hw_present;

pub use dynamic_bg::DynamicBgUniforms;
pub use evdev::StickCalibration;
pub use gles2::DisplayColorUniforms;
pub use hw_present::HwAsyncPresenter;

#[cfg(unix)]
use evdev::EvdevDevice;
#[cfg(unix)]
use gles2::Gles2Pipeline;
#[cfg(unix)]
use libc::{c_char, c_int, c_void};
#[cfg(unix)]
use libloading::{Library, Symbol};
#[cfg(unix)]
use std::ffi::{CStr, CString};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const MIN_KMSDRM_FRAME_US: u64 = 16_600;

/// Skip the early `handoff_present` swap during `SdlVideo::open` by default so
/// `fbcon` stays on scanout until `present_boot_crossfade` (eliminating the
/// cold-boot black-flash gap). Set `FLUXUI_SKIP_HANDOFF_PRESENT=0` to force
/// the legacy early handoff swap for diagnostics.
pub(crate) fn should_skip_handoff_present(env_val: Option<&str>) -> bool {
    !matches!(env_val.map(str::trim), Some("0"))
}

/// Per-substage timing breakdown for `SdlVideo::open` (in milliseconds).
#[derive(Debug, Clone, Copy, Default)]
pub struct SdlOpenTiming {
    pub dlopen_ms: u64,
    pub sdl_init_ms: u64,
    pub win_ctx_ms: u64,
    pub gles_dlopen_ms: u64,
    pub ui_shader_ms: u64,
    pub ui_shader_cached: bool,
    pub ui_tex_ms: u64,
    pub evdev_ms: u64,
    pub handoff_draw_ms: u64,
    pub handoff_clear_ms: u64,
    pub handoff_prog_ms: u64,
    pub handoff_tex_ms: u64,
    pub handoff_quad_ms: u64,
    pub handoff_finish_ms: u64,
    pub handoff_swap_ms: u64,
    pub handoff_present_ms: u64,
    pub total_ms: u64,
    pub gles_major: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct GameFrameMeta {
    pub src_w: usize,
    pub src_h: usize,
    pub aspect_ratio: f32,
    pub aspect_mode: flux_libretro::AspectMode,
    pub filter: flux_libretro::VideoFilter,
    pub frame_blend: flux_libretro::FrameBlend,
    pub lcd_response: flux_libretro::LcdResponse,
    pub reset_blend: bool,
    pub draw_bezel: bool,
    pub reflective_bezel: bool,
    pub draw_overlay: bool,
    pub color: DisplayColorUniforms,
}

#[derive(Default)]
pub struct SharedFrameState {
    pub pending_pixels: Vec<u32>,
    pub pending_meta: Option<GameFrameMeta>,
    pub pending_bezel: Option<Option<(Vec<u32>, i32, i32)>>,
    pub pending_overlay: Option<(Vec<u32>, i32, i32)>,
    pub pending_canvas: Option<(Vec<u32>, DisplayColorUniforms)>,
    pub canvas_seq: u64,
    pub canvas_done_seq: u64,
    pub last_error: Option<String>,
    pub shutdown: bool,
    pub submitted_frames: u64,
    pub consumed_frames: u64,
}

pub enum RenderWork {
    Shutdown,
    GameFrame {
        bezel: Option<Option<(Vec<u32>, i32, i32)>>,
        overlay: Option<(Vec<u32>, i32, i32)>,
        meta: GameFrameMeta,
    },
    Canvas {
        bezel: Option<Option<(Vec<u32>, i32, i32)>>,
        overlay: Option<(Vec<u32>, i32, i32)>,
        pixels: Vec<u32>,
        color: DisplayColorUniforms,
        seq: u64,
    },
    UploadOnly {
        bezel: Option<Option<(Vec<u32>, i32, i32)>>,
        overlay: Option<(Vec<u32>, i32, i32)>,
    },
}

#[derive(Clone)]
pub struct SharedFrameSlot {
    inner: Arc<(Mutex<SharedFrameState>, Condvar, Condvar)>,
}

impl SharedFrameSlot {
    pub fn new() -> Self {
        Self {
            inner: Arc::new((Mutex::new(SharedFrameState::default()), Condvar::new(), Condvar::new())),
        }
    }

    pub fn submit_game_frame(
        &self,
        staging: &mut Vec<u32>,
        src_pixels: &[u32],
        meta: GameFrameMeta,
    ) {
        let needed = meta.src_w.saturating_mul(meta.src_h);
        staging.clear();
        if needed > 0 && src_pixels.len() >= needed {
            staging.extend_from_slice(&src_pixels[..needed]);
        }
        let (lock, work_cv, _) = &*self.inner;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::swap(&mut st.pending_pixels, staging);
        st.pending_meta = Some(meta);
        st.submitted_frames += 1;
        work_cv.notify_one();
    }

    #[allow(dead_code)]
    pub fn upload_bezel(&self, pixels: Vec<u32>, width: i32, height: i32) {
        let (lock, work_cv, _) = &*self.inner;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.pending_bezel = Some(Some((pixels, width, height)));
        work_cv.notify_one();
    }

    #[allow(dead_code)]
    pub fn clear_bezel(&self) {
        let (lock, work_cv, _) = &*self.inner;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.pending_bezel = Some(None);
        work_cv.notify_one();
    }

    pub fn upload_overlay(&self, pixels: Vec<u32>, width: i32, height: i32) {
        let (lock, work_cv, _) = &*self.inner;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.pending_overlay = Some((pixels, width, height));
        work_cv.notify_one();
    }

    pub fn present_canvas_sync(
        &self,
        pixels: &[u32],
        color: DisplayColorUniforms,
    ) -> Result<(), String> {
        let (lock, work_cv, done_cv) = &*self.inner;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return Ok(());
        }
        st.canvas_seq += 1;
        let seq = st.canvas_seq;
        st.pending_canvas = Some((pixels.to_vec(), color));
        work_cv.notify_one();
        while !st.shutdown && st.canvas_done_seq < seq {
            st = done_cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        if let Some(err) = st.last_error.take() {
            return Err(err);
        }
        Ok(())
    }

    pub fn mark_canvas_done(&self, seq: u64, res: Result<(), String>) {
        let (lock, _, done_cv) = &*self.inner;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.canvas_done_seq = seq;
        if let Err(err) = res {
            st.last_error = Some(err);
        }
        done_cv.notify_all();
    }

    pub fn consume_next_work(&self, render_pixels: &mut Vec<u32>) -> RenderWork {
        let (lock, work_cv, _) = &*self.inner;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !st.shutdown
            && st.pending_meta.is_none()
            && st.pending_canvas.is_none()
            && st.pending_bezel.is_none()
            && st.pending_overlay.is_none()
        {
            st = work_cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        if st.shutdown {
            return RenderWork::Shutdown;
        }
        let bezel = st.pending_bezel.take();
        let overlay = st.pending_overlay.take();
        if let Some((pixels, color)) = st.pending_canvas.take() {
            return RenderWork::Canvas {
                bezel,
                overlay,
                pixels,
                color,
                seq: st.canvas_seq,
            };
        }
        if let Some(meta) = st.pending_meta.take() {
            std::mem::swap(&mut st.pending_pixels, render_pixels);
            st.consumed_frames += 1;
            return RenderWork::GameFrame {
                bezel,
                overlay,
                meta,
            };
        }
        RenderWork::UploadOnly { bezel, overlay }
    }

    pub fn request_shutdown(&self) {
        let (lock, work_cv, done_cv) = &*self.inner;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.shutdown = true;
        work_cv.notify_all();
        done_cv.notify_all();
    }

    #[cfg(test)]
    pub fn stats(&self) -> (u64, u64) {
        let (lock, _, _) = &*self.inner;
        let st = lock.lock().unwrap_or_else(|e| e.into_inner());
        (st.submitted_frames, st.consumed_frames)
    }
}

impl Default for SharedFrameSlot {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputAction {
    Up,
    Down,
    Left,
    Right,
    Confirm,        // A
    Back,           // B (BTN_SOUTH)
    Menu,           // BACK / FN (BTN_TRIGGER_HAPPY1 | KEY_BACK, keyboard M)
    Home,           // HOME (BTN_MODE)
    PlatformMenu,   // Short-press Y (< 300ms)
    CloudSync,      // Long-press Y (>= 1500ms; 300..1500ms release cancels)
    ToggleFavorite, // SELECT / F
    ToggleTheme,    // X / T
    PrevCat,        // L1
    NextCat,        // R1
    JumpPrev,       // L2 / [
    JumpNext,       // R2 / ]
    Exit,           // Start / Esc
    Quit,           // System SDL_QUIT (SIGTERM / SIGINT / window close)
    VolumeUp,       // Volume + / =
    VolumeDown,     // Volume - / -
    BrightnessUp,   // HOME + Volume +
    BrightnessDown, // HOME + Volume -
    PowerButton,    // Short-press KEY_POWER (116, < 900ms)
    PowerLongPress, // Long-press KEY_POWER (116, >= 900ms)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SystemButtons {
    pub back: bool,
    pub home: bool,
}

#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn hotkey_button_bit(btn: flux_mod::HotkeyButton) -> u32 {
    use flux_mod::HotkeyButton as H;
    let idx = match btn {
        H::Back => 0,
        H::Home => 1,
        H::Start => 2,
        H::Select => 3,
        H::A => 4,
        H::B => 5,
        H::X => 6,
        H::Y => 7,
        H::L1 => 8,
        H::R1 => 9,
        H::L2 => 10,
        H::R2 => 11,
        H::L3 => 12,
        H::R3 => 13,
        H::Up => 14,
        H::Down => 15,
        H::Left => 16,
        H::Right => 17,
    };
    1u32 << idx
}

#[cfg_attr(not(unix), allow(dead_code))]
fn deferred_modifier_tap_action(btn: flux_mod::HotkeyButton) -> Option<InputAction> {
    use flux_mod::HotkeyButton as H;
    match btn {
        H::Home => Some(InputAction::Home),
        H::Select => Some(InputAction::ToggleFavorite),
        H::Back => Some(InputAction::Menu),
        H::Start => Some(InputAction::Exit),
        H::A => Some(InputAction::Confirm),
        H::B => Some(InputAction::Back),
        H::X => Some(InputAction::ToggleTheme),
        H::L1 => Some(InputAction::PrevCat),
        H::R1 => Some(InputAction::NextCat),
        H::L2 => Some(InputAction::JumpPrev),
        H::R2 => Some(InputAction::JumpNext),
        // Y is already emitted on short release via YButtonTracker; others have no tap action.
        H::Y | H::L3 | H::R3 | H::Up | H::Down | H::Left | H::Right => None,
    }
}

/// Resolve cross-evdev `<HotkeyModifier> + Vol+/Vol-` brightness shortcuts and guard all
/// buttons (`HOME`, `SELECT`, custom hotkey modifiers, `Y`, and `POWER`) against combo
/// or release misfires.
///
/// Returns `(cancel_power_tracker, cancel_y_tracker)` so cross-evdev combos (such as
/// `POWER + Vol-` or `Y + Vol+`) immediately cancel hold trackers on every evdev device.
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn resolve_hotkey_combos(
    actions: &mut Vec<InputAction>,
    modifiers: &[flux_mod::HotkeyButton],
    held_mask: u32,
    power_held: bool,
    prev_held_mask: &mut u32,
    combo_used_mask: &mut u32,
) -> (bool, bool) {
    use flux_mod::HotkeyButton as H;

    let mut effective_mod_mask = hotkey_button_bit(H::Home);
    for &m in modifiers {
        effective_mod_mask |= hotkey_button_bit(m);
    }
    let select_bit = hotkey_button_bit(H::Select);
    let y_bit = hotkey_button_bit(H::Y);
    let select_is_mod = (effective_mod_mask & select_bit) != 0;

    let rising = held_mask & !*prev_held_mask;
    let falling = !held_mask & *prev_held_mask;
    *combo_used_mask &= !rising;

    let held_mods = held_mask & effective_mod_mask;
    let any_mod_held = held_mods != 0;

    // When SELECT is not a configured hotkey modifier, preserve immediate press emission
    // unless another modifier is currently held.
    if !select_is_mod && (rising & select_bit) != 0 && !any_mod_held {
        actions.push(InputAction::ToggleFavorite);
    }

    let total_held = held_mask.count_ones() + u32::from(power_held);

    if any_mod_held {
        let mut had_any_action = !actions.is_empty();
        for act in actions.iter_mut() {
            match *act {
                InputAction::VolumeUp => {
                    *act = InputAction::BrightnessUp;
                    had_any_action = true;
                }
                InputAction::VolumeDown => {
                    *act = InputAction::BrightnessDown;
                    had_any_action = true;
                }
                _ => {}
            }
        }
        if had_any_action || total_held >= 2 {
            *combo_used_mask |= held_mods;
            // Suppress accidental UI face/system button triggers while a modifier is held
            // (e.g. RetroArch muscle-memory `HOME + B`, `HOME + START`, `HOME + BACK`,
            // `SELECT + X`), while keeping brightness shortcuts and single-step navigation.
            actions.retain(|act| {
                !matches!(
                    act,
                    InputAction::Confirm
                        | InputAction::Back
                        | InputAction::Menu
                        | InputAction::ToggleTheme
                        | InputAction::PrevCat
                        | InputAction::NextCat
                        | InputAction::JumpPrev
                        | InputAction::JumpNext
                        | InputAction::Exit
                        | InputAction::PlatformMenu
                        | InputAction::CloudSync
                        | InputAction::ToggleFavorite
                        | InputAction::Home
                )
            });
        }
    }

    // Cancel POWER / Y hold trackers whenever combined with any other physical button or action
    // (including cross-evdev combos like `POWER + Vol-` or `Y + Vol+`).
    let cancel_power = power_held
        && (held_mask != 0
            || actions
                .iter()
                .any(|a| !matches!(a, InputAction::PowerButton | InputAction::PowerLongPress)));
    if cancel_power {
        actions.retain(|a| !matches!(a, InputAction::PowerButton | InputAction::PowerLongPress));
    }

    let y_held = (held_mask & y_bit) != 0;
    let cancel_y = y_held
        && ((held_mask & !y_bit) != 0
            || power_held
            || actions
                .iter()
                .any(|a| !matches!(a, InputAction::PlatformMenu | InputAction::CloudSync)));
    if cancel_y {
        actions.retain(|a| !matches!(a, InputAction::PlatformMenu | InputAction::CloudSync));
    }

    // Emit deferred tap action on release for any modifier that was not part of a combo.
    if falling != 0 {
        for &btn in &H::ALL {
            let bit = hotkey_button_bit(btn);
            if (falling & bit) != 0 && (effective_mod_mask & bit) != 0 {
                if (*combo_used_mask & bit) == 0 {
                    if let Some(act) = deferred_modifier_tap_action(btn) {
                        actions.push(act);
                    }
                }
                *combo_used_mask &= !bit;
            }
        }
    }

    *prev_held_mask = held_mask;
    (cancel_power, cancel_y)
}

#[cfg(unix)]
mod unix_impl {
    use super::*;

    const SDL_INIT_VIDEO: u32 = 0x0000_0020;
    const SDL_INIT_JOYSTICK: u32 = 0x0000_0200;

    const SDL_WINDOW_OPENGL: u32 = 0x0000_0002;
    const SDL_WINDOW_SHOWN: u32 = 0x0000_0004;
    const SDL_WINDOW_FULLSCREEN_DESKTOP: u32 = 0x0000_1001;
    const SDL_WINDOWPOS_CENTERED: c_int = 0x2FFF_0000;

    const SDL_GL_DOUBLEBUFFER: c_int = 5;
    const SDL_GL_CONTEXT_MAJOR_VERSION: c_int = 17;
    const SDL_GL_CONTEXT_MINOR_VERSION: c_int = 18;
    const SDL_GL_CONTEXT_PROFILE_MASK: c_int = 21;
    const SDL_GL_CONTEXT_PROFILE_ES: c_int = 0x0004;

    const SDL_QUIT: u32 = 0x100;
    const SDL_KEYDOWN: u32 = 0x300;
    const SDL_JOYAXISMOTION: u32 = 0x600;
    const SDL_JOYHATMOTION: u32 = 0x602;
    const SDL_JOYBUTTONDOWN: u32 = 0x603;

    const SDLK_RETURN: i32 = 13;
    const SDLK_ESCAPE: i32 = 27;
    const SDLK_SPACE: i32 = 32;
    const SDLK_BACKSPACE: i32 = 8;
    const SDLK_TAB: i32 = 9;
    const SDLK_RIGHT: i32 = 0x4000_004F;
    const SDLK_LEFT: i32 = 0x4000_0050;
    const SDLK_DOWN: i32 = 0x4000_0051;
    const SDLK_UP: i32 = 0x4000_0052;
    const SDLK_M: i32 = b'm' as i32;
    const SDLK_Y: i32 = b'y' as i32;
    const SDLK_Q: i32 = b'q' as i32;
    const SDLK_T: i32 = b't' as i32;
    const SDLK_F: i32 = b'f' as i32;
    const SDLK_LBRACKET: i32 = b'[' as i32;
    const SDLK_RBRACKET: i32 = b']' as i32;
    const SDLK_MINUS: i32 = b'-' as i32;
    const SDLK_EQUALS: i32 = b'=' as i32;

    const SDL_HAT_UP: u8 = 0x01;
    const SDL_HAT_RIGHT: u8 = 0x02;
    const SDL_HAT_DOWN: u8 = 0x04;
    const SDL_HAT_LEFT: u8 = 0x08;

#[repr(C)]
pub struct SdlEventRaw {
    pub data: [u8; 64],
}

impl SdlEventRaw {
    pub fn zeroed() -> Self {
        Self { data: [0u8; 64] }
    }

    pub fn event_type(&self) -> u32 {
        u32::from_ne_bytes(self.data[0..4].try_into().unwrap())
    }

    pub fn key_sym(&self) -> i32 {
        i32::from_ne_bytes(self.data[20..24].try_into().unwrap())
    }

    pub fn joy_button(&self) -> u8 {
        self.data[12]
    }

    pub fn joy_hat_value(&self) -> u8 {
        self.data[13]
    }

    pub fn joy_axis(&self) -> (u8, i16) {
        let axis = self.data[12];
        let val = i16::from_ne_bytes(self.data[16..18].try_into().unwrap());
        (axis, val)
    }
}

pub struct GlRenderTarget {
    pub(super) gles: Gles2Pipeline,
    pub(super) window: *mut c_void,
    pub(super) gl_ctx: *mut c_void,
    pub(super) swap_window: unsafe extern "C" fn(*mut c_void),
    pub(super) gl_make_current: Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int>,
}

// Safety: GlRenderTarget is only ever owned by one thread at a time; EGL context ownership
// is explicitly unbound (`make_current_none`) before transfer and rebound (`make_current`) after.
unsafe impl Send for GlRenderTarget {}

impl GlRenderTarget {
    pub fn make_current(&self) -> Result<(), String> {
        if let Some(f) = self.gl_make_current {
            let rc = unsafe { f(self.window, self.gl_ctx) };
            if rc != 0 {
                return Err(format!("SDL_GL_MakeCurrent failed (rc={rc})"));
            }
        }
        Ok(())
    }

    pub fn make_current_none(&self) -> Result<(), String> {
        if let Some(f) = self.gl_make_current {
            let rc = unsafe { f(self.window, std::ptr::null_mut()) };
            if rc != 0 {
                return Err(format!("SDL_GL_MakeCurrent(NULL) failed (rc={rc})"));
            }
        }
        Ok(())
    }
}

static SDL_GL_GET_PROC_ADDR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Synchronously wait for queued GLES2 commands to finish rasterizing into the active
/// GBM backbuffer before KMSDRM commits an initial modeset or first crossfade flip.

unsafe fn call_gl_finish() {
    type GlFinishFn = unsafe extern "C" fn();
    let sym = gl_get_proc_address(b"glFinish\0".as_ptr() as *const c_char);
    if !sym.is_null() {
        let finish: GlFinishFn = std::mem::transmute(sym);
        finish();
    }
}

/// Runtime `SDL_GL_GetProcAddress` trampoline passed to libretro `HW_RENDER` cores.
#[cfg(unix)]
pub unsafe extern "C" fn gl_get_proc_address(sym: *const libc::c_char) -> *const libc::c_void {
    if sym.is_null() {
        return std::ptr::null();
    }
    let ptr = SDL_GL_GET_PROC_ADDR.load(Ordering::Acquire);
    if ptr.is_null() {
        return std::ptr::null();
    }
    let f: unsafe extern "C" fn(*const libc::c_char) -> *mut libc::c_void =
        std::mem::transmute(ptr);
    f(sym) as *const libc::c_void
}

#[cfg(not(unix))]
pub unsafe extern "C" fn gl_get_proc_address(_sym: *const libc::c_char) -> *const libc::c_void {
    std::ptr::null()
}

pub struct SdlVideo {
    sdl: Library,
    gl_target: Option<GlRenderTarget>,
    active_gles_major: u32,
    ui_color: DisplayColorUniforms,
    set_swap_interval: Option<unsafe extern "C" fn(c_int) -> c_int>,
    poll_event: Option<unsafe extern "C" fn(*mut SdlEventRaw) -> c_int>,
    sdl_delay: Option<unsafe extern "C" fn(u32)>,
    joysticks: Vec<*mut c_void>,
    evdevs: Vec<EvdevDevice>,
    hotkey_modifiers: Vec<flux_mod::HotkeyButton>,
    prev_held_mask: u32,
    combo_used_mask: u32,
    open_timing: SdlOpenTiming,
}

impl SdlVideo {
    pub fn open(title: &str, width: i32, height: i32) -> Result<Self, String> {
        Self::open_with_post_dlopen_hook(title, width, height, || {})
    }

    /// Open SDL2 KMSDRM/GLES video and invoke `on_after_dlopen` right after `libSDL2`
    /// (+ `libmali`) finishes loading, so callers can defer TF-card-heavy init until
    /// `dlopen` has finished monopolizing SD read bandwidth.
    pub fn open_with_post_dlopen_hook<F: FnOnce()>(
        title: &str,
        width: i32,
        height: i32,
        on_after_dlopen: F,
    ) -> Result<Self, String> {
        Self::open_with_post_dlopen_hook_and_handoff(title, width, height, None, on_after_dlopen)
    }

    /// Open SDL2 KMSDRM/GLES video, invoke `on_after_dlopen` right after `libSDL2` loads,
    /// and immediately present `initial_handoff` on the first KMSDRM flip right after GLES
    /// initializes (before joining `evdev` probing) to eliminate any cold-boot black-frame gap.
    pub fn open_with_post_dlopen_hook_and_handoff<F: FnOnce()>(
        title: &str,
        width: i32,
        height: i32,
        initial_handoff: Option<&[u32]>,
        on_after_dlopen: F,
    ) -> Result<Self, String> {
        let open_t0 = Instant::now();
        // Overlap /dev/input/event* probing (~75-94ms) with libSDL2 dlopen + KMSDRM/GLES init.
        // /dev/input + /sys/class/input live on devtmpfs/sysfs (zero TF-card I/O contention).
        let evdev_handle = std::thread::spawn(EvdevDevice::open_all);
        let sdl = unsafe {
            Library::new("libSDL2-2.0.so.0")
                .or_else(|_| Library::new("libSDL2-2.0.so"))
                .map_err(|e| format!("failed to load libSDL2-2.0.so.0: {e}"))?
        };
        let dlopen_ms = open_t0.elapsed().as_millis() as u64;
        on_after_dlopen();

        unsafe {
            type SetHintFn = unsafe extern "C" fn(*const c_char, *const c_char) -> c_int;
            type InitFn = unsafe extern "C" fn(u32) -> c_int;
            type GlSetAttrFn = unsafe extern "C" fn(c_int, c_int) -> c_int;
            type CreateWindowFn =
                unsafe extern "C" fn(*const c_char, c_int, c_int, c_int, c_int, u32) -> *mut c_void;
            type GlCreateCtxFn = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
            type GlSetSwapIntervalFn = unsafe extern "C" fn(c_int) -> c_int;
            type GetWinSizeFn = unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int);
            type ShowCursorFn = unsafe extern "C" fn(c_int) -> c_int;
            type NumJoysticksFn = unsafe extern "C" fn() -> c_int;
            type JoystickOpenFn = unsafe extern "C" fn(c_int) -> *mut c_void;

            if let Ok(set_hint) = sdl.get::<SetHintFn>(b"SDL_SetHint\0") {
                if std::env::var_os("SDL_VIDEODRIVER").is_none()
                    && std::env::var_os("DISPLAY").is_none()
                    && std::env::var_os("WAYLAND_DISPLAY").is_none()
                {
                    let k = CString::new("SDL_VIDEODRIVER").unwrap();
                    let v = CString::new("kmsdrm").unwrap();
                    set_hint(k.as_ptr(), v.as_ptr());
                }
            }

            let sdl_init_t0 = Instant::now();
            let init: Symbol<InitFn> = sdl
                .get(b"SDL_Init\0")
                .map_err(|e| format!("SDL_Init missing: {e}"))?;
            crate::ui::boot_fx::trace_display_state("before_sdl_init", "");
            // Defer SDL_INIT_JOYSTICK until evdev fallback is actually needed:
            // on handheld hardware evdev handles all input directly, avoiding
            // SDL joystick udev/sysfs probing during boot.
            if init(SDL_INIT_VIDEO) != 0 {
                return Err(format!("SDL_Init failed: {}", Self::get_error(&sdl)));
            }
            let sdl_init_ms = sdl_init_t0.elapsed().as_millis() as u64;
            crate::ui::boot_fx::trace_display_state(
                "after_sdl_init",
                &format!("sdl_init_ms={sdl_init_ms}"),
            );

            let win_ctx_t0 = Instant::now();
            if let Ok(show_cursor) = sdl.get::<ShowCursorFn>(b"SDL_ShowCursor\0") {
                show_cursor(0);
            }

            let create_win: Symbol<CreateWindowFn> = sdl
                .get(b"SDL_CreateWindow\0")
                .map_err(|e| format!("SDL_CreateWindow missing: {e}"))?;
            let create_ctx: Symbol<GlCreateCtxFn> = sdl
                .get(b"SDL_GL_CreateContext\0")
                .map_err(|e| format!("SDL_GL_CreateContext missing: {e}"))?;
            type DestroyFn = unsafe extern "C" fn(*mut c_void);
            let destroy_win = sdl.get::<DestroyFn>(b"SDL_DestroyWindow\0").ok();
            let set_attr = sdl.get::<GlSetAttrFn>(b"SDL_GL_SetAttribute\0").ok();

            let c_title = CString::new(title).unwrap();
            let mut window: *mut c_void = std::ptr::null_mut();
            let mut gl_ctx: *mut c_void = std::ptr::null_mut();
            let mut active_gles_major: u32 = 2;

            for try_major in [3i32, 2i32] {
                if let Some(ref sa) = set_attr {
                    sa(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_ES);
                    sa(SDL_GL_CONTEXT_MAJOR_VERSION, try_major);
                    sa(SDL_GL_CONTEXT_MINOR_VERSION, 0);
                    sa(SDL_GL_DOUBLEBUFFER, 1);
                }
                let mut w = create_win(
                    c_title.as_ptr(),
                    0,
                    0,
                    width,
                    height,
                    SDL_WINDOW_OPENGL | SDL_WINDOW_FULLSCREEN_DESKTOP,
                );
                if w.is_null() {
                    w = create_win(
                        c_title.as_ptr(),
                        SDL_WINDOWPOS_CENTERED,
                        SDL_WINDOWPOS_CENTERED,
                        width,
                        height,
                        SDL_WINDOW_OPENGL | SDL_WINDOW_SHOWN,
                    );
                }
                if w.is_null() {
                    continue;
                }
                crate::ui::boot_fx::trace_display_state(
                    "after_create_window",
                    &format!("try_gles={try_major}"),
                );
                let ctx = create_ctx(w);
                if !ctx.is_null() {
                    window = w;
                    gl_ctx = ctx;
                    active_gles_major = try_major as u32;
                    crate::ui::boot_fx::trace_display_state(
                        "after_gl_context",
                        &format!("gles={try_major}"),
                    );
                    break;
                }
                eprintln!(
                    "FluxUI GLES {try_major}.0 context creation failed ({}), falling back...",
                    Self::get_error(&sdl)
                );
                if let Some(ref dw) = destroy_win {
                    dw(w);
                }
            }

            if window.is_null() || gl_ctx.is_null() {
                return Err(format!(
                    "SDL_GL_CreateContext failed: {}",
                    Self::get_error(&sdl)
                ));
            }

            type GlGetProcAddrFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
            if let Ok(gpa) = sdl.get::<GlGetProcAddrFn>(b"SDL_GL_GetProcAddress\0") {
                SDL_GL_GET_PROC_ADDR.store(*gpa as *mut c_void, Ordering::Release);
            } else {
                SDL_GL_GET_PROC_ADDR.store(std::ptr::null_mut(), Ordering::Release);
            }

            let set_swap_interval = sdl
                .get::<GlSetSwapIntervalFn>(b"SDL_GL_SetSwapInterval\0")
                .ok()
                .map(|s| *s);
            if let Some(set_swap) = set_swap_interval {
                set_swap(1);
            }

            let mut win_w = width;
            let mut win_h = height;
            if let Ok(get_size) = sdl.get::<GetWinSizeFn>(b"SDL_GetWindowSize\0") {
                get_size(window, &mut win_w, &mut win_h);
            }

            let win_ctx_ms = win_ctx_t0.elapsed().as_millis() as u64;

            let gles = Gles2Pipeline::new(
                width,
                height,
                win_w,
                win_h,
                active_gles_major,
                Some(gl_get_proc_address),
            )?;
            let gles_timing = gles.init_timing();
            crate::ui::boot_fx::trace_display_state(
                "after_gles_init",
                &format!("win={win_w}x{win_h}"),
            );

            type SwapWindowFn = unsafe extern "C" fn(*mut c_void);
            let swap_window = *sdl
                .get::<SwapWindowFn>(b"SDL_GL_SwapWindow\0")
                .map_err(|e| format!("SDL_GL_SwapWindow missing: {e}"))?;
            let (
                handoff_draw_ms,
                handoff_clear_ms,
                handoff_prog_ms,
                handoff_tex_ms,
                handoff_quad_ms,
                handoff_finish_ms,
                handoff_swap_ms,
                handoff_present_ms,
            ) = if let Some(handoff) = initial_handoff {
                let skip_env = std::env::var("FLUXUI_SKIP_HANDOFF_PRESENT").ok();
                if should_skip_handoff_present(skip_env.as_deref()) {
                    crate::ui::boot_fx::trace_display_state(
                        "handoff_skipped",
                        "default=keep_fbcon_until_crossfade",
                    );
                    (0, 0, 0, 0, 0, 0, 0, 0)
                } else {
                    let handoff_t0 = Instant::now();
                    let (clr_ms, prog_ms, tex_ms, quad_ms, tex_bind_us, tex_upload_us) = gles
                        .draw_argb_timed(handoff, DisplayColorUniforms::default())
                        .unwrap_or((0, 0, 0, 0, 0, 0));
                    let handoff_t1 = Instant::now();
                    call_gl_finish();
                    let handoff_t2 = Instant::now();
                    let draw_ms = handoff_t1.duration_since(handoff_t0).as_millis() as u64;
                    let finish_ms = handoff_t2.duration_since(handoff_t1).as_millis() as u64;
                    crate::ui::boot_fx::trace_display_state(
                        "before_handoff_swap",
                        &format!(
                            "draw_ms={draw_ms} tex_ms={tex_ms} (bind={tex_bind_us}us upload={tex_upload_us}us) finish_ms={finish_ms}"
                        ),
                    );
                    let swap_t0 = Instant::now();
                    (swap_window)(window);
                    let swap_t1 = Instant::now();
                    let swap_ms = swap_t1.duration_since(swap_t0).as_millis() as u64;
                    crate::ui::boot_fx::trace_display_state(
                        "after_handoff_swap",
                        &format!("swap_ms={swap_ms}"),
                    );
                    (
                        draw_ms,
                        clr_ms,
                        prog_ms,
                        tex_ms,
                        quad_ms,
                        finish_ms,
                        swap_ms,
                        draw_ms + finish_ms + swap_ms,
                    )
                }
            } else {
                (0, 0, 0, 0, 0, 0, 0, 0)
            };

            let evdev_t0 = Instant::now();
            let evdevs = evdev_handle
                .join()
                .unwrap_or_else(|_| EvdevDevice::open_all());
            let mut joysticks = Vec::new();
            if evdevs.is_empty() {
                if let Ok(init_sub) = sdl.get::<InitFn>(b"SDL_InitSubSystem\0") {
                    let _ = init_sub(SDL_INIT_JOYSTICK);
                }
                if let (Ok(num_joy), Ok(open_joy)) = (
                    sdl.get::<NumJoysticksFn>(b"SDL_NumJoysticks\0"),
                    sdl.get::<JoystickOpenFn>(b"SDL_JoystickOpen\0"),
                ) {
                    let count = num_joy();
                    for idx in 0..count {
                        let j = open_joy(idx);
                        if !j.is_null() {
                            joysticks.push(j);
                        }
                    }
                }
            }
            let evdev_ms = evdev_t0.elapsed().as_millis() as u64;

            type GlMakeCurrentFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
            type PollEventFn = unsafe extern "C" fn(*mut SdlEventRaw) -> c_int;
            type DelayFn = unsafe extern "C" fn(u32);

            let gl_make_current = sdl
                .get::<GlMakeCurrentFn>(b"SDL_GL_MakeCurrent\0")
                .ok()
                .map(|s| *s);
            let poll_event = sdl.get::<PollEventFn>(b"SDL_PollEvent\0").ok().map(|s| *s);
            let sdl_delay = sdl.get::<DelayFn>(b"SDL_Delay\0").ok().map(|s| *s);

            eprintln!(
                "FluxUI GLES{active_gles_major} ready: {}x{} (canvas {}x{}), evdev={}, sdl_joy={}",
                win_w,
                win_h,
                width,
                height,
                evdevs.len(),
                joysticks.len()
            );

            Ok(Self {
                sdl,
                gl_target: Some(GlRenderTarget {
                    gles,
                    window,
                    gl_ctx,
                    swap_window,
                    gl_make_current,
                }),
                active_gles_major,
                ui_color: DisplayColorUniforms::default(),
                set_swap_interval,
                poll_event,
                sdl_delay,
                joysticks,
                evdevs,
                hotkey_modifiers: flux_mod::HotkeyConfig::default().modifiers,
                prev_held_mask: 0,
                combo_used_mask: 0,
                open_timing: SdlOpenTiming {
                    dlopen_ms,
                    sdl_init_ms,
                    win_ctx_ms,
                    gles_dlopen_ms: gles_timing.dlopen_ms,
                    ui_shader_ms: gles_timing.ui_shader_ms,
                    ui_shader_cached: gles_timing.ui_shader_cached,
                    ui_tex_ms: gles_timing.ui_tex_ms,
                    handoff_draw_ms,
                    handoff_clear_ms,
                    handoff_prog_ms,
                    handoff_tex_ms,
                    handoff_quad_ms,
                    handoff_finish_ms,
                    handoff_swap_ms,
                    handoff_present_ms,
                    evdev_ms,
                    total_ms: open_t0.elapsed().as_millis() as u64,
                    gles_major: active_gles_major,
                },
            })
        }
    }

    pub fn open_timing(&self) -> SdlOpenTiming {
        self.open_timing
    }

    unsafe fn get_error(sdl: &Library) -> String {
        type GetErrorFn = unsafe extern "C" fn() -> *const c_char;
        if let Ok(f) = sdl.get::<GetErrorFn>(b"SDL_GetError\0") {
            let p = f();
            if !p.is_null() {
                return CStr::from_ptr(p).to_string_lossy().into_owned();
            }
        }
        "unknown SDL error".to_string()
    }

    pub fn set_swap_interval(&self, interval: i32) {
        if let Some(f) = self.set_swap_interval {
            unsafe {
                f(interval);
            }
        }
    }

    #[allow(dead_code)]
    pub fn active_gles_major(&self) -> u32 {
        self.active_gles_major
    }

    pub fn hw_render_host(&self) -> flux_libretro::HwRenderHost {
        flux_libretro::HwRenderHost {
            active_gles_major: self.active_gles_major,
            get_proc_address: gl_get_proc_address,
        }
    }

    pub fn start_hw_async_presenter(&self, win_w: i32, win_h: i32) -> Option<HwAsyncPresenter> {
        let target = self.gl_target.as_ref()?;
        let make_current = target.gl_make_current?;
        let create_context = unsafe {
            *self
                .sdl
                .get::<unsafe extern "C" fn(*mut c_void) -> *mut c_void>(
                    b"SDL_GL_CreateContext\0",
                )
                .ok()?
        };
        let delete_context = unsafe {
            *self
                .sdl
                .get::<unsafe extern "C" fn(*mut c_void)>(b"SDL_GL_DeleteContext\0")
                .ok()?
        };
        let set_attr = unsafe {
            *self
                .sdl
                .get::<unsafe extern "C" fn(c_int, c_int) -> c_int>(b"SDL_GL_SetAttribute\0")
                .ok()?
        };
        HwAsyncPresenter::try_start(
            hw_present::SdlGlFns {
                window: target.window,
                core_ctx: target.gl_ctx,
                swap_window: target.swap_window,
                make_current,
                create_context,
                delete_context,
                set_attr,
                set_swap_interval: self.set_swap_interval,
            },
            win_w,
            win_h,
            self.active_gles_major,
        )
    }

    pub fn reset_gl_state(&self) {
        if let Some(ref target) = self.gl_target {
            unsafe {
                target.gles.reset_gl_state();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn present_hw_game_frame(
        &mut self,
        hw: flux_libretro::HwFrameInfo,
        aspect_ratio: f32,
        aspect_mode: flux_libretro::AspectMode,
        filter: flux_libretro::VideoFilter,
        draw_bezel: bool,
        draw_overlay: bool,
        color: DisplayColorUniforms,
    ) -> Result<(), String> {
        let _ = self.present_hw_game_frame_timed(
            hw,
            aspect_ratio,
            aspect_mode,
            filter,
            draw_bezel,
            draw_overlay,
            color,
            true,
        )?;
        Ok(())
    }

    /// Draw (and optionally swap) a `HW_RENDER` game frame, returning `(draw_us, swap_us)`.
    #[allow(clippy::too_many_arguments)]
    pub fn present_hw_game_frame_timed(
        &mut self,
        hw: flux_libretro::HwFrameInfo,
        aspect_ratio: f32,
        aspect_mode: flux_libretro::AspectMode,
        filter: flux_libretro::VideoFilter,
        draw_bezel: bool,
        draw_overlay: bool,
        color: DisplayColorUniforms,
        do_swap: bool,
    ) -> Result<(u64, u64), String> {
        let target = self
            .gl_target
            .as_mut()
            .ok_or_else(|| "GL render target is currently detached".to_string())?;
        let t0 = Instant::now();
        unsafe {
            target.gles.draw_external_game_frame(
                hw,
                aspect_ratio,
                aspect_mode,
                filter,
                draw_bezel,
                draw_overlay,
                color,
            )?;
        }
        let t1 = Instant::now();
        if do_swap {
            unsafe {
                (target.swap_window)(target.window);
            }
        }
        let t2 = Instant::now();
        Ok((
            t1.duration_since(t0).as_micros() as u64,
            t2.duration_since(t1).as_micros() as u64,
        ))
    }

    /// Read back a small `32x32` sample from the backbuffer via `glReadPixels` (debug/bench only)
    /// to verify non-black real output without per-frame overhead.
    pub fn probe_backbuffer_stats(&self) -> Option<(usize, usize)> {
        unsafe {
            type ReadPixelsFn = unsafe extern "C" fn(
                c_int,
                c_int,
                c_int,
                c_int,
                libc::c_uint,
                libc::c_uint,
                *mut c_void,
            );
            let sym = gl_get_proc_address(b"glReadPixels\0".as_ptr() as *const c_char);
            if sym.is_null() {
                return None;
            }
            let read_pixels: ReadPixelsFn = std::mem::transmute(sym);
            let mut buf = vec![0u8; 64 * 64 * 4];
            read_pixels(
                480,
                352,
                64,
                64,
                0x1908, // GL_RGBA
                0x1401, // GL_UNSIGNED_BYTE
                buf.as_mut_ptr() as *mut c_void,
            );
            let mut non_black = 0usize;
            let mut uniq = std::collections::HashSet::new();
            for chunk in buf.chunks_exact(4) {
                let rgb = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
                if rgb != 0 {
                    non_black += 1;
                }
                uniq.insert(rgb);
            }
            Some((non_black, uniq.len()))
        }
    }

    pub fn set_display_color(&mut self, color: DisplayColorUniforms) {
        self.ui_color = color;
    }

    pub fn ui_color(&self) -> DisplayColorUniforms {
        self.ui_color
    }

    pub fn present(&self, argb: &[u32]) -> Result<(), String> {
        let target = self
            .gl_target
            .as_ref()
            .ok_or_else(|| "GL render target is currently detached".to_string())?;
        unsafe {
            target.gles.draw_argb(argb, self.ui_color)?;
            (target.swap_window)(target.window);
        }
        Ok(())
    }

    /// Present the UI canvas composited over an optional GPU dynamic background
    /// shader (`bg`). When `!bg.is_active()`, delegates directly to `present()`.
    pub fn present_with_dynamic_bg(
        &mut self,
        argb: &[u32],
        bg: DynamicBgUniforms,
    ) -> Result<(), String> {
        if !bg.is_active() {
            return self.present(argb);
        }
        let ui_color = self.ui_color;
        let target = self
            .gl_target
            .as_mut()
            .ok_or_else(|| "GL render target is currently detached".to_string())?;
        unsafe {
            target
                .gles
                .draw_argb_with_dynamic_bg(argb, ui_color, bg, true)?;
            (target.swap_window)(target.window);
        }
        Ok(())
    }

    /// Re-render only the GPU dynamic background shader and alpha-composite the
    /// already-uploaded VRAM UI texture on top (zero CPU `render_frame`, zero 3 MB
    /// `glTexSubImage2D` upload). Falls back to uploading `argb` if no UI texture
    /// has been uploaded yet.
    pub fn present_dynamic_bg_cached(
        &mut self,
        argb: &[u32],
        bg: DynamicBgUniforms,
    ) -> Result<(), String> {
        if !bg.is_active() {
            return Ok(());
        }
        let ui_color = self.ui_color;
        let target = self
            .gl_target
            .as_mut()
            .ok_or_else(|| "GL render target is currently detached".to_string())?;
        unsafe {
            target
                .gles
                .draw_argb_with_dynamic_bg(argb, ui_color, bg, false)?;
            (target.swap_window)(target.window);
        }
        Ok(())
    }

    /// GPU-blended boot-to-UI crossfade using the already-cached UI shader and
    /// GLES2 `glBlendColor(GL_CONSTANT_ALPHA)`: uploads `from` and `to` once into
    /// the ping-pong UI textures and blends them in VRAM with zero CPU pixel blend
    /// or per-frame texture upload. Returns `Ok(false)` if `glBlendColor` is unavailable.
    /// Pre-upload the bootlogo `from` buffer into `tex_ids[0]` right after SDL/GLES opens,
    /// overlapping the ~90ms `glTexImage2D` upload with background canvas/state init.
    pub fn preupload_boot_handoff(&self, from: &[u32]) -> Result<u64, String> {
        let target = self
            .gl_target
            .as_ref()
            .ok_or_else(|| "GL render target is currently detached".to_string())?;
        if !target.gles.supports_gpu_crossfade() {
            return Err("gpu crossfade unsupported".into());
        }
        let t0 = Instant::now();
        unsafe {
            target.gles.upload_crossfade_from(from)?;
        }
        Ok(t0.elapsed().as_millis() as u64)
    }

    pub fn present_boot_crossfade_with_bg<F: Fn(Instant) -> DynamicBgUniforms>(
        &mut self,
        from: &[u32],
        to: &[u32],
        duration_ms: u32,
        smoothstep: bool,
        from_preuploaded: bool,
        bg_fn: F,
    ) -> Result<bool, String> {
        if duration_ms == 0 {
            return Ok(true);
        }
        let ui_color = self.ui_color;
        let target = self
            .gl_target
            .as_mut()
            .ok_or_else(|| "GL render target is currently detached".to_string())?;
        if !target.gles.supports_gpu_crossfade() {
            return Ok(false);
        }
        let upload_t0 = Instant::now();
        let (from_ms, to_ms) = unsafe {
            target
                .gles
                .upload_crossfade_textures_timed(from, to, from_preuploaded)?
        };
        let upload_ms = upload_t0.elapsed().as_millis() as u64;
        // Present an alpha=0.0 pure-`from` anchor frame first to absorb the initial
        // KMSDRM `fbcon -> fluxui` modeset flip with pixel-identical bootlogo content
        // before starting the smooth UI fade-in.
        unsafe {
            target.gles.draw_crossfade_step(0.0, ui_color);
            call_gl_finish();
            crate::ui::boot_fx::trace_display_state(
                "before_crossfade_first_swap",
                &format!(
                    "upload_ms={upload_ms} (from={from_ms} to={to_ms} pre={from_preuploaded}) alpha=0.0"
                ),
            );
            let swap_t0 = Instant::now();
            (target.swap_window)(target.window);
            let anchor_swap_ms = swap_t0.elapsed().as_millis() as u64;
            crate::ui::boot_fx::trace_display_state(
                "after_crossfade_first_swap",
                &format!("swap_ms={anchor_swap_ms}"),
            );
        }
        let mut elapsed_ms = 16.6f32;
        let mut last_frame = Instant::now();
        loop {
            let frame_t0 = Instant::now();
            let dt_ms = frame_t0
                .duration_since(last_frame)
                .as_secs_f32()
                .mul_add(1000.0, 0.0)
                .clamp(0.0, 33.4);
            last_frame = frame_t0;
            elapsed_ms += dt_ms;
            let progress = (elapsed_ms / duration_ms as f32).clamp(0.0, 1.0);
            let eased = if smoothstep {
                progress * progress * (3.0 - 2.0 * progress)
            } else {
                1.0 - (1.0 - progress).powi(3)
            };
            let bg = bg_fn(frame_t0);
            unsafe {
                target
                    .gles
                    .draw_crossfade_step_with_dynamic_bg(eased, ui_color, bg)?;
                (target.swap_window)(target.window);
            }
            if progress >= 1.0 {
                break;
            }
            let elapsed_us = frame_t0.elapsed().as_micros() as u64;
            if elapsed_us < 16_600 {
                std::thread::sleep(Duration::from_micros(16_600 - elapsed_us));
            }
        }
        Ok(true)
    }

    pub fn make_current(&self) -> Result<(), String> {
        if let Some(ref target) = self.gl_target {
            target.make_current()?;
        }
        Ok(())
    }

    pub fn make_current_none(&self) -> Result<(), String> {
        if let Some(ref target) = self.gl_target {
            target.make_current_none()?;
        }
        Ok(())
    }

    pub fn take_gl_target(&mut self) -> Result<GlRenderTarget, String> {
        self.gl_target
            .take()
            .ok_or_else(|| "GL render target already detached".to_string())
    }

    pub fn restore_gl_target(&mut self, target: GlRenderTarget) {
        self.gl_target = Some(target);
    }

    pub fn upload_bezel(&mut self, pixels: &[u32], width: i32, height: i32) -> Result<(), String> {
        let target = self
            .gl_target
            .as_mut()
            .ok_or_else(|| "GL render target is currently detached".to_string())?;
        unsafe { target.gles.upload_bezel(pixels, width, height) }
    }

    pub fn clear_bezel(&mut self) {
        if let Some(ref mut target) = self.gl_target {
            target.gles.clear_bezel();
        }
    }

    #[allow(dead_code)]
    pub fn upload_overlay(
        &mut self,
        pixels: &[u32],
        width: i32,
        height: i32,
    ) -> Result<(), String> {
        let target = self
            .gl_target
            .as_mut()
            .ok_or_else(|| "GL render target is currently detached".to_string())?;
        unsafe { target.gles.upload_overlay(pixels, width, height) }
    }

    #[allow(dead_code, clippy::too_many_arguments)]
    pub fn present_game_frame(
        &mut self,
        src_pixels: &[u32],
        src_w: usize,
        src_h: usize,
        aspect_ratio: f32,
        aspect_mode: flux_libretro::AspectMode,
        filter: flux_libretro::VideoFilter,
        frame_blend: flux_libretro::FrameBlend,
        lcd_response: flux_libretro::LcdResponse,
        reset_blend: bool,
        draw_bezel: bool,
        reflective_bezel: bool,
        draw_overlay: bool,
        color: DisplayColorUniforms,
    ) -> Result<(), String> {
        self.present_game_frame_with_bg(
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

    #[allow(dead_code, clippy::too_many_arguments)]
    pub fn present_game_frame_with_bg(
        &mut self,
        src_pixels: &[u32],
        src_w: usize,
        src_h: usize,
        aspect_ratio: f32,
        aspect_mode: flux_libretro::AspectMode,
        filter: flux_libretro::VideoFilter,
        frame_blend: flux_libretro::FrameBlend,
        lcd_response: flux_libretro::LcdResponse,
        reset_blend: bool,
        draw_bezel: bool,
        reflective_bezel: bool,
        draw_overlay: bool,
        color: DisplayColorUniforms,
        bg_argb: u32,
    ) -> Result<(), String> {
        let target = self
            .gl_target
            .as_mut()
            .ok_or_else(|| "GL render target is currently detached".to_string())?;
        unsafe {
            target.gles.draw_game_frame_with_bg(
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
                bg_argb,
            )?;
            (target.swap_window)(target.window);
        }
        Ok(())
    }

    pub fn is_a_held(&self) -> bool {
        self.evdevs.iter().any(EvdevDevice::a_held)
    }

    /// Drain all pending evdev / SDL input events and optionally wait (up to
    /// `wait_release_ms`) for the confirm button (`A`) to be released so presses
    /// queued during boot-animation skip or game-exit transitions never leak into
    /// the main UI loop.
    pub fn drain_inputs(&mut self, axis_state: &mut (i8, i8), wait_release_ms: u64) {
        for _ in 0..8 {
            if self.poll_actions(axis_state).is_empty() {
                break;
            }
        }
        if wait_release_ms > 0 && self.is_a_held() {
            let deadline = Instant::now() + Duration::from_millis(wait_release_ms);
            while self.is_a_held() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(16));
                let _ = self.poll_actions(axis_state);
            }
        }
        let _ = self.poll_actions(axis_state);
    }

    pub fn y_hold_progress(&self) -> f32 {
        self.evdevs
            .iter()
            .map(EvdevDevice::y_hold_progress)
            .fold(0.0f32, f32::max)
    }

    pub fn poll_actions(&mut self, axis_state: &mut (i8, i8)) -> Vec<InputAction> {
        let mut actions = Vec::new();
        let use_evdev = !self.evdevs.is_empty();
        for dev in &mut self.evdevs {
            dev.poll(&mut actions);
        }
        let mut held_mask = 0u32;
        for &btn in &flux_mod::HotkeyButton::ALL {
            if self.evdevs.iter().any(|dev| dev.hotkey_button_held(btn)) {
                held_mask |= hotkey_button_bit(btn);
            }
        }
        let power_held = self.evdevs.iter().any(EvdevDevice::power_held);
        let (cancel_power, cancel_y) = resolve_hotkey_combos(
            &mut actions,
            &self.hotkey_modifiers,
            held_mask,
            power_held,
            &mut self.prev_held_mask,
            &mut self.combo_used_mask,
        );
        if cancel_power {
            for dev in &mut self.evdevs {
                dev.cancel_power_tracker();
            }
        }
        if cancel_y {
            for dev in &mut self.evdevs {
                dev.cancel_y_tracker();
            }
        }

        let mut ev = SdlEventRaw::zeroed();
        unsafe {
            let Some(poll) = self.poll_event else {
                return actions;
            };
            while poll(&mut ev) != 0 {
                match ev.event_type() {
                    SDL_QUIT => actions.push(InputAction::Quit),
                    SDL_KEYDOWN => match ev.key_sym() {
                        SDLK_UP => actions.push(InputAction::Up),
                        SDLK_DOWN => actions.push(InputAction::Down),
                        SDLK_LEFT => actions.push(InputAction::Left),
                        SDLK_RIGHT => actions.push(InputAction::Right),
                        SDLK_RETURN | SDLK_SPACE => actions.push(InputAction::Confirm),
                        SDLK_BACKSPACE => actions.push(InputAction::Back),
                        SDLK_M => actions.push(InputAction::Menu),
                        SDLK_T => actions.push(InputAction::ToggleTheme),
                        SDLK_F => actions.push(InputAction::ToggleFavorite),
                        SDLK_LBRACKET => actions.push(InputAction::JumpPrev),
                        SDLK_RBRACKET => actions.push(InputAction::JumpNext),
                        SDLK_Y | SDLK_TAB => actions.push(InputAction::PlatformMenu),
                        SDLK_ESCAPE | SDLK_Q => actions.push(InputAction::Exit),
                        SDLK_MINUS => actions.push(InputAction::VolumeDown),
                        SDLK_EQUALS => actions.push(InputAction::VolumeUp),
                        _ => {}
                    },
                    SDL_JOYHATMOTION if !use_evdev => {
                        let v = ev.joy_hat_value();
                        if v & SDL_HAT_UP != 0 {
                            actions.push(InputAction::Up);
                        } else if v & SDL_HAT_DOWN != 0 {
                            actions.push(InputAction::Down);
                        } else if v & SDL_HAT_LEFT != 0 {
                            actions.push(InputAction::Left);
                        } else if v & SDL_HAT_RIGHT != 0 {
                            actions.push(InputAction::Right);
                        }
                    }
                    SDL_JOYAXISMOTION if !use_evdev => {
                        let (axis, val) = ev.joy_axis();
                        if axis == 0 {
                            let dir = if val < -16000 {
                                -1
                            } else if val > 16000 {
                                1
                            } else {
                                0
                            };
                            if dir != 0 && dir != axis_state.0 {
                                actions.push(if dir < 0 {
                                    InputAction::Left
                                } else {
                                    InputAction::Right
                                });
                            }
                            axis_state.0 = dir;
                        } else if axis == 1 {
                            let dir = if val < -16000 {
                                -1
                            } else if val > 16000 {
                                1
                            } else {
                                0
                            };
                            if dir != 0 && dir != axis_state.1 {
                                actions.push(if dir < 0 {
                                    InputAction::Up
                                } else {
                                    InputAction::Down
                                });
                            }
                            axis_state.1 = dir;
                        }
                    }
                    SDL_JOYBUTTONDOWN if !use_evdev => match ev.joy_button() {
                        0 => actions.push(InputAction::Back),
                        1 => actions.push(InputAction::Confirm),
                        2 => actions.push(InputAction::ToggleTheme),
                        3 => actions.push(InputAction::PlatformMenu),
                        6 => actions.push(InputAction::ToggleFavorite),
                        4 => actions.push(InputAction::PrevCat),
                        5 => actions.push(InputAction::NextCat),
                        7 => actions.push(InputAction::Exit),
                        _ => {}
                    },
                    _ => {}
                }
            }
        }
        actions
    }

    pub fn poll_ingame(
        &mut self,
        axis_state: &mut (i8, i8),
    ) -> (flux_libretro::JoypadState, Vec<InputAction>, SystemButtons) {
        let actions = self.poll_actions(axis_state);
        let mut joy = flux_libretro::JoypadState::default();
        let mut sys = SystemButtons::default();
        for dev in &self.evdevs {
            dev.merge_joypad_state(&mut joy);
            dev.merge_system_buttons(&mut sys);
        }
        (joy, actions, sys)
    }

    pub fn delay(&self, ms: u32) {
        if let Some(delay) = self.sdl_delay {
            unsafe {
                delay(ms);
            }
        }
    }

    pub fn set_dpad_debounce(&mut self, tier: flux_mod::DpadDebounceTier) {
        for dev in &mut self.evdevs {
            dev.set_dpad_debounce(tier);
        }
    }

    pub fn set_trigger_digital(&mut self, digital: bool) {
        for dev in &mut self.evdevs {
            dev.set_trigger_digital(digital);
        }
    }

    pub fn set_stick_calibration(&mut self, cal: evdev::StickCalibration) {
        for dev in &mut self.evdevs {
            dev.set_stick_calibration(cal);
        }
    }

    pub fn set_hotkey_modifiers(&mut self, modifiers: &[flux_mod::HotkeyButton]) {
        self.hotkey_modifiers = if modifiers.is_empty() {
            vec![flux_mod::HotkeyButton::Home]
        } else {
            modifiers.to_vec()
        };
        for dev in &mut self.evdevs {
            dev.set_deferred_modifiers(&self.hotkey_modifiers);
        }
    }

    pub fn trigger_telemetry(&self) -> evdev::TriggerTelemetry {
        let mut out = evdev::TriggerTelemetry::default();
        for dev in &self.evdevs {
            dev.merge_trigger_telemetry(&mut out);
        }
        out
    }
}

impl Drop for SdlVideo {
    fn drop(&mut self) {
        self.evdevs.clear();
        unsafe {
            type JoystickCloseFn = unsafe extern "C" fn(*mut c_void);
            type DestroyFn = unsafe extern "C" fn(*mut c_void);
            type QuitFn = unsafe extern "C" fn();

            if let Ok(close_joy) = self.sdl.get::<JoystickCloseFn>(b"SDL_JoystickClose\0") {
                for j in &self.joysticks {
                    close_joy(*j);
                }
            }
            if let Some(target) = self.gl_target.take() {
                let GlRenderTarget {
                    gles,
                    window,
                    gl_ctx,
                    ..
                } = target;
                drop(gles);
                if let Ok(d_ctx) = self.sdl.get::<DestroyFn>(b"SDL_GL_DeleteContext\0") {
                    d_ctx(gl_ctx);
                }
                if let Ok(d_win) = self.sdl.get::<DestroyFn>(b"SDL_DestroyWindow\0") {
                    d_win(window);
                }
            }
            if let Ok(quit) = self.sdl.get::<QuitFn>(b"SDL_Quit\0") {
                SDL_GL_GET_PROC_ADDR.store(std::ptr::null_mut(), Ordering::Release);
                quit();
            }
        }
    }
}
}

#[cfg(unix)]
pub use unix_impl::{SdlVideo, gl_get_proc_address};

#[cfg(unix)]
pub struct AsyncGamePresenter {
    slot: SharedFrameSlot,
    staging_pixels: Vec<u32>,
    handle: Option<std::thread::JoinHandle<unix_impl::GlRenderTarget>>,
}

#[cfg(unix)]
impl AsyncGamePresenter {
    pub fn start(sdl: &mut SdlVideo) -> Result<Self, String> {
        sdl.make_current_none()?;
        let mut target = sdl.take_gl_target()?;
        let slot = SharedFrameSlot::new();
        let thread_slot = slot.clone();
        let handle = std::thread::Builder::new()
            .name("flux-gles2-render".into())
            .spawn(move || {
                if let Err(err) = target.make_current() {
                    eprintln!("FluxUI render thread make_current warning: {err}");
                }
                let mut render_pixels = Vec::with_capacity(240 * 160);
                let mut last_flip_start: Option<Instant> = None;

                let pace_kmsdrm = |last: &mut Option<Instant>| {
                    if let Some(prev) = *last {
                        let min_next = prev + Duration::from_micros(MIN_KMSDRM_FRAME_US);
                        let now = Instant::now();
                        if min_next > now {
                            std::thread::sleep(min_next - now);
                        }
                    }
                    *last = Some(Instant::now());
                };

                let apply_uploads = |t: &mut unix_impl::GlRenderTarget,
                                     bezel: Option<Option<(Vec<u32>, i32, i32)>>,
                                     overlay: Option<(Vec<u32>, i32, i32)>| {
                    if let Some(b) = bezel {
                        match b {
                            Some((px, w, h)) => {
                                let _ = unsafe { t.gles.upload_bezel(&px, w, h) };
                            }
                            None => t.gles.clear_bezel(),
                        }
                    }
                    if let Some((px, w, h)) = overlay {
                        let _ = unsafe { t.gles.upload_overlay(&px, w, h) };
                    }
                };

                loop {
                    match thread_slot.consume_next_work(&mut render_pixels) {
                        RenderWork::Shutdown => break,
                        RenderWork::UploadOnly { bezel, overlay } => {
                            apply_uploads(&mut target, bezel, overlay);
                        }
                        RenderWork::Canvas {
                            bezel,
                            overlay,
                            pixels,
                            color,
                            seq,
                        } => {
                            apply_uploads(&mut target, bezel, overlay);
                            pace_kmsdrm(&mut last_flip_start);
                            let res = unsafe {
                                target.gles.draw_argb(&pixels, color).map(|()| {
                                    (target.swap_window)(target.window);
                                })
                            };
                            thread_slot.mark_canvas_done(seq, res);
                        }
                        RenderWork::GameFrame {
                            bezel,
                            overlay,
                            meta,
                        } => {
                            apply_uploads(&mut target, bezel, overlay);
                            pace_kmsdrm(&mut last_flip_start);
                            unsafe {
                                if let Err(err) = target.gles.draw_game_frame(
                                    &render_pixels,
                                    meta.src_w,
                                    meta.src_h,
                                    meta.aspect_ratio,
                                    meta.aspect_mode,
                                    meta.filter,
                                    meta.frame_blend,
                                    meta.lcd_response,
                                    meta.reset_blend,
                                    meta.draw_bezel,
                                    meta.reflective_bezel,
                                    meta.draw_overlay,
                                    meta.color,
                                ) {
                                    eprintln!("FluxUI render thread draw_game_frame error: {err}");
                                } else {
                                    (target.swap_window)(target.window);
                                }
                            }
                        }
                    }
                }

                let _ = target.make_current_none();
                target
            })
            .map_err(|e| format!("failed to spawn render thread: {e}"))?;

        Ok(Self {
            slot,
            staging_pixels: Vec::with_capacity(240 * 160),
            handle: Some(handle),
        })
    }

    pub fn submit_game_frame(&mut self, src_pixels: &[u32], meta: GameFrameMeta) {
        self.slot
            .submit_game_frame(&mut self.staging_pixels, src_pixels, meta);
    }

    #[allow(dead_code)]
    pub fn upload_bezel(&self, pixels: Vec<u32>, width: i32, height: i32) {
        self.slot.upload_bezel(pixels, width, height);
    }

    #[allow(dead_code)]
    pub fn clear_bezel(&self) {
        self.slot.clear_bezel();
    }

    pub fn upload_overlay(&self, pixels: Vec<u32>, width: i32, height: i32) {
        self.slot.upload_overlay(pixels, width, height);
    }

    pub fn present_canvas_sync(
        &self,
        pixels: &[u32],
        color: DisplayColorUniforms,
    ) -> Result<(), String> {
        self.slot.present_canvas_sync(pixels, color)
    }

    pub fn finish(mut self, sdl: &mut SdlVideo) {
        self.slot.request_shutdown();
        if let Some(handle) = self.handle.take() {
            if let Ok(target) = handle.join() {
                sdl.restore_gl_target(target);
                if let Err(err) = sdl.make_current() {
                    eprintln!("FluxUI main thread make_current warning: {err}");
                }
            }
        }
    }
}

#[cfg(unix)]
impl Drop for AsyncGamePresenter {
    fn drop(&mut self) {
        self.slot.request_shutdown();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(not(unix))]
pub struct SdlVideo;

#[cfg(not(unix))]
impl SdlVideo {
    pub fn open(title: &str, width: i32, height: i32) -> Result<Self, String> {
        Self::open_with_post_dlopen_hook(title, width, height, || {})
    }

    pub fn open_with_post_dlopen_hook<F: FnOnce()>(
        title: &str,
        width: i32,
        height: i32,
        on_after_dlopen: F,
    ) -> Result<Self, String> {
        Self::open_with_post_dlopen_hook_and_handoff(title, width, height, None, on_after_dlopen)
    }

    pub fn open_with_post_dlopen_hook_and_handoff<F: FnOnce()>(
        _title: &str,
        _width: i32,
        _height: i32,
        _initial_handoff: Option<&[u32]>,
        _on_after_dlopen: F,
    ) -> Result<Self, String> {
        Err("SDL2 KMSDRM/GLES2 display backend is only supported on Linux; use --dump-frame on Windows".into())
    }

    pub fn set_swap_interval(&self, _interval: i32) {}

    pub fn active_gles_major(&self) -> u32 {
        0
    }

    pub fn open_timing(&self) -> SdlOpenTiming {
        SdlOpenTiming::default()
    }

    pub fn hw_render_host(&self) -> flux_libretro::HwRenderHost {
        flux_libretro::HwRenderHost {
            active_gles_major: 0,
            get_proc_address: gl_get_proc_address,
        }
    }

    pub fn start_hw_async_presenter(&self, _win_w: i32, _win_h: i32) -> Option<HwAsyncPresenter> {
        None
    }

    pub fn reset_gl_state(&self) {}

    #[allow(clippy::too_many_arguments)]
    pub fn present_hw_game_frame(
        &mut self,
        _hw: flux_libretro::HwFrameInfo,
        _aspect_ratio: f32,
        _aspect_mode: flux_libretro::AspectMode,
        _filter: flux_libretro::VideoFilter,
        _draw_bezel: bool,
        _draw_overlay: bool,
        _color: DisplayColorUniforms,
    ) -> Result<(), String> {
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn present_hw_game_frame_timed(
        &mut self,
        _hw: flux_libretro::HwFrameInfo,
        _aspect_ratio: f32,
        _aspect_mode: flux_libretro::AspectMode,
        _filter: flux_libretro::VideoFilter,
        _draw_bezel: bool,
        _draw_overlay: bool,
        _color: DisplayColorUniforms,
        _do_swap: bool,
    ) -> Result<(u64, u64), String> {
        Ok((0, 0))
    }

    pub fn probe_backbuffer_stats(&self) -> Option<(usize, usize)> {
        None
    }

    pub fn set_display_color(&mut self, _color: DisplayColorUniforms) {}

    pub fn ui_color(&self) -> DisplayColorUniforms {
        DisplayColorUniforms::default()
    }

    pub fn present(&self, _argb: &[u32]) -> Result<(), String> {
        Ok(())
    }

    pub fn present_with_dynamic_bg(
        &mut self,
        _argb: &[u32],
        _bg: DynamicBgUniforms,
    ) -> Result<(), String> {
        Ok(())
    }

    pub fn present_dynamic_bg_cached(
        &mut self,
        _argb: &[u32],
        _bg: DynamicBgUniforms,
    ) -> Result<(), String> {
        Ok(())
    }

    pub fn preupload_boot_handoff(&self, _from: &[u32]) -> Result<u64, String> {
        Ok(0)
    }

    pub fn present_boot_crossfade_with_bg<F: Fn(Instant) -> DynamicBgUniforms>(
        &mut self,
        _from: &[u32],
        _to: &[u32],
        _duration_ms: u32,
        _smoothstep: bool,
        _from_preuploaded: bool,
        _bg_fn: F,
    ) -> Result<bool, String> {
        Ok(false)
    }

    pub fn upload_bezel(&mut self, _pixels: &[u32], _width: i32, _height: i32) -> Result<(), String> {
        Ok(())
    }

    pub fn clear_bezel(&mut self) {}

    pub fn upload_overlay(
        &mut self,
        _pixels: &[u32],
        _width: i32,
        _height: i32,
    ) -> Result<(), String> {
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn present_game_frame(
        &mut self,
        _src_pixels: &[u32],
        _src_w: usize,
        _src_h: usize,
        _aspect_ratio: f32,
        _aspect_mode: flux_libretro::AspectMode,
        _filter: flux_libretro::VideoFilter,
        _frame_blend: flux_libretro::FrameBlend,
        _lcd_response: flux_libretro::LcdResponse,
        _reset_blend: bool,
        _draw_bezel: bool,
        _reflective_bezel: bool,
        _draw_overlay: bool,
        _color: DisplayColorUniforms,
    ) -> Result<(), String> {
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn present_game_frame_with_bg(
        &mut self,
        _src_pixels: &[u32],
        _src_w: usize,
        _src_h: usize,
        _aspect_ratio: f32,
        _aspect_mode: flux_libretro::AspectMode,
        _filter: flux_libretro::VideoFilter,
        _frame_blend: flux_libretro::FrameBlend,
        _lcd_response: flux_libretro::LcdResponse,
        _reset_blend: bool,
        _draw_bezel: bool,
        _reflective_bezel: bool,
        _draw_overlay: bool,
        _color: DisplayColorUniforms,
        _bg_argb: u32,
    ) -> Result<(), String> {
        Ok(())
    }

    pub fn is_a_held(&self) -> bool {
        false
    }

    pub fn drain_inputs(&mut self, _axis_state: &mut (i8, i8), _wait_release_ms: u64) {}

    pub fn y_hold_progress(&self) -> f32 {
        0.0
    }

    pub fn poll_actions(&mut self, _axis_state: &mut (i8, i8)) -> Vec<InputAction> {
        Vec::new()
    }

    pub fn poll_ingame(
        &mut self,
        _axis_state: &mut (i8, i8),
    ) -> (flux_libretro::JoypadState, Vec<InputAction>, SystemButtons) {
        (
            flux_libretro::JoypadState::default(),
            Vec::new(),
            SystemButtons::default(),
        )
    }

    pub fn delay(&self, ms: u32) {
        std::thread::sleep(std::time::Duration::from_millis(ms as u64));
    }

    pub fn set_dpad_debounce(&mut self, _tier: flux_mod::DpadDebounceTier) {}

    pub fn set_trigger_digital(&mut self, _digital: bool) {}

    pub fn set_stick_calibration(&mut self, _cal: evdev::StickCalibration) {}

    pub fn set_hotkey_modifiers(&mut self, _modifiers: &[flux_mod::HotkeyButton]) {}

    pub fn trigger_telemetry(&self) -> evdev::TriggerTelemetry {
        evdev::TriggerTelemetry::default()
    }
}

#[cfg(not(unix))]
pub struct AsyncGamePresenter {
    slot: SharedFrameSlot,
    staging_pixels: Vec<u32>,
}

#[cfg(not(unix))]
impl AsyncGamePresenter {
    pub fn start(_sdl: &mut SdlVideo) -> Result<Self, String> {
        Ok(Self {
            slot: SharedFrameSlot::new(),
            staging_pixels: Vec::new(),
        })
    }

    pub fn submit_game_frame(&mut self, src_pixels: &[u32], meta: GameFrameMeta) {
        self.slot
            .submit_game_frame(&mut self.staging_pixels, src_pixels, meta);
    }

    #[allow(dead_code)]
    pub fn upload_bezel(&self, pixels: Vec<u32>, width: i32, height: i32) {
        self.slot.upload_bezel(pixels, width, height);
    }

    #[allow(dead_code)]
    pub fn clear_bezel(&self) {
        self.slot.clear_bezel();
    }

    pub fn upload_overlay(&self, pixels: Vec<u32>, width: i32, height: i32) {
        self.slot.upload_overlay(pixels, width, height);
    }

    pub fn present_canvas_sync(
        &self,
        _pixels: &[u32],
        _color: DisplayColorUniforms,
    ) -> Result<(), String> {
        Ok(())
    }

    pub fn finish(self, _sdl: &mut SdlVideo) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_frame_slot_swaps_buffers_drops_stale_frames_and_shuts_down_cleanly() {
        let slot = SharedFrameSlot::new();
        let mut staging = Vec::with_capacity(4);
        let mut render_buf = Vec::with_capacity(4);

        let meta1 = GameFrameMeta {
            src_w: 2,
            src_h: 2,
            aspect_ratio: 1.0,
            aspect_mode: flux_libretro::AspectMode::AspectFit,
            filter: flux_libretro::VideoFilter::None,
            frame_blend: flux_libretro::FrameBlend::Off,
            lcd_response: flux_libretro::LcdResponse::Gba,
            reset_blend: false,
            draw_bezel: false,
            reflective_bezel: true,
            draw_overlay: false,
            color: DisplayColorUniforms::default(),
        };
        let meta2 = GameFrameMeta {
            src_w: 2,
            src_h: 2,
            aspect_ratio: 1.5,
            aspect_mode: flux_libretro::AspectMode::Full,
            filter: flux_libretro::VideoFilter::SharpBilinear,
            frame_blend: flux_libretro::FrameBlend::Ghosting,
            lcd_response: flux_libretro::LcdResponse::Dmg,
            reset_blend: true,
            draw_bezel: true,
            reflective_bezel: false,
            draw_overlay: true,
            color: DisplayColorUniforms::default(),
        };

        // Submit two frames before consumer wakes up -> old frame is overwritten (Zero-Backpressure)
        slot.submit_game_frame(&mut staging, &[1, 2, 3, 4], meta1);
        slot.submit_game_frame(&mut staging, &[5, 6, 7, 8], meta2);
        assert_eq!(slot.stats(), (2, 0));

        match slot.consume_next_work(&mut render_buf) {
            RenderWork::GameFrame { meta, .. } => {
                assert_eq!(render_buf, vec![5, 6, 7, 8]);
                assert_eq!(meta.filter, flux_libretro::VideoFilter::SharpBilinear);
            }
            _ => panic!("expected GameFrame"),
        }
        assert_eq!(slot.stats(), (2, 1));

        // Shutdown wakes a blocked consumer thread without deadlock
        let slot_bg = slot.clone();
        let jh = std::thread::spawn(move || {
            let mut buf = Vec::new();
            matches!(slot_bg.consume_next_work(&mut buf), RenderWork::Shutdown)
        });
        std::thread::sleep(Duration::from_millis(15));
        slot.request_shutdown();
        assert!(jh.join().unwrap());
    }

    #[test]
    fn should_skip_handoff_present_defaults_true_and_allows_explicit_zero_override() {
        assert!(should_skip_handoff_present(None));
        assert!(should_skip_handoff_present(Some("")));
        assert!(should_skip_handoff_present(Some("1")));
        assert!(!should_skip_handoff_present(Some("0")));
        assert!(!should_skip_handoff_present(Some(" 0 ")));
    }

    #[test]
    fn hotkey_combos_guard_all_buttons_against_misfire() {
        use flux_mod::HotkeyButton as H;
        let default_mods = [H::Home, H::Select];
        let mut prev_held = 0u32;
        let mut combo_used = 0u32;

        // 1. Plain HOME press + release emits InputAction::Home on release.
        let mut a = Vec::new();
        assert_eq!(
            resolve_hotkey_combos(&mut a, &default_mods, hotkey_button_bit(H::Home), false, &mut prev_held, &mut combo_used),
            (false, false)
        );
        assert!(a.is_empty());
        resolve_hotkey_combos(&mut a, &default_mods, 0, false, &mut prev_held, &mut combo_used);
        assert_eq!(a, vec![InputAction::Home]);

        // 2. HOME held + Vol+ rewrites to BrightnessUp and suppresses Home on release.
        let mut a = vec![InputAction::VolumeUp];
        resolve_hotkey_combos(&mut a, &default_mods, hotkey_button_bit(H::Home), false, &mut prev_held, &mut combo_used);
        assert_eq!(a, vec![InputAction::BrightnessUp]);
        a.clear();
        resolve_hotkey_combos(&mut a, &default_mods, 0, false, &mut prev_held, &mut combo_used);
        assert!(a.is_empty());

        // 3. SELECT + D-Pad Down steps once and releasing SELECT does NOT misfire ToggleFavorite.
        let mut a = vec![InputAction::Down];
        resolve_hotkey_combos(
            &mut a,
            &default_mods,
            hotkey_button_bit(H::Select) | hotkey_button_bit(H::Down),
            false,
            &mut prev_held,
            &mut combo_used,
        );
        assert_eq!(a, vec![InputAction::Down]);
        a.clear();
        resolve_hotkey_combos(&mut a, &default_mods, 0, false, &mut prev_held, &mut combo_used);
        assert!(a.is_empty());

        // 4. HOME + B suppresses Back AND suppresses Home on release.
        let mut a = vec![InputAction::Back];
        resolve_hotkey_combos(
            &mut a,
            &default_mods,
            hotkey_button_bit(H::Home) | hotkey_button_bit(H::B),
            false,
            &mut prev_held,
            &mut combo_used,
        );
        assert!(a.is_empty());
        resolve_hotkey_combos(&mut a, &default_mods, 0, false, &mut prev_held, &mut combo_used);
        assert!(a.is_empty());

        // 5. Bare SELECT tap (when modifier) emits ToggleFavorite on release.
        let mut a = Vec::new();
        resolve_hotkey_combos(&mut a, &default_mods, hotkey_button_bit(H::Select), false, &mut prev_held, &mut combo_used);
        assert!(a.is_empty());
        resolve_hotkey_combos(&mut a, &default_mods, 0, false, &mut prev_held, &mut combo_used);
        assert_eq!(a, vec![InputAction::ToggleFavorite]);

        // 6. Custom modifier BACK + Vol- adjusts brightness without firing Menu on release.
        let custom_mods = [H::Back];
        let mut a = vec![InputAction::VolumeDown];
        resolve_hotkey_combos(&mut a, &custom_mods, hotkey_button_bit(H::Back), false, &mut prev_held, &mut combo_used);
        assert_eq!(a, vec![InputAction::BrightnessDown]);
        a.clear();
        resolve_hotkey_combos(&mut a, &custom_mods, 0, false, &mut prev_held, &mut combo_used);
        assert!(a.is_empty());

        // 7. Bare custom modifier BACK tap emits Menu on release.
        let mut a = Vec::new();
        resolve_hotkey_combos(&mut a, &custom_mods, hotkey_button_bit(H::Back), false, &mut prev_held, &mut combo_used);
        assert!(a.is_empty());
        resolve_hotkey_combos(&mut a, &custom_mods, 0, false, &mut prev_held, &mut combo_used);
        assert_eq!(a, vec![InputAction::Menu]);

        // 8. POWER + Vol- cancels power tracker so releasing POWER never sleeps.
        let mut a = vec![InputAction::VolumeDown];
        let (cancel_power, cancel_y) =
            resolve_hotkey_combos(&mut a, &default_mods, 0, true, &mut prev_held, &mut combo_used);
        assert!(cancel_power);
        assert!(!cancel_y);
        assert_eq!(a, vec![InputAction::VolumeDown]);

        // 9. Y + Vol+ cancels Y tracker so releasing Y never opens PlatformMenu / CloudSync.
        let mut a = vec![InputAction::VolumeUp];
        let (cancel_power, cancel_y) = resolve_hotkey_combos(
            &mut a,
            &default_mods,
            hotkey_button_bit(H::Y),
            false,
            &mut prev_held,
            &mut combo_used,
        );
        assert!(!cancel_power);
        assert!(cancel_y);

        // 10. SELECT when NOT a modifier emits ToggleFavorite immediately on press.
        let home_only = [H::Home];
        let mut a = Vec::new();
        resolve_hotkey_combos(&mut a, &home_only, hotkey_button_bit(H::Select), false, &mut prev_held, &mut combo_used);
        assert_eq!(a, vec![InputAction::ToggleFavorite]);
        a.clear();
        resolve_hotkey_combos(&mut a, &home_only, 0, false, &mut prev_held, &mut combo_used);
        assert!(a.is_empty());
    }
}
