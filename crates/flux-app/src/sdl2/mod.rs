//! Hardware-verified SDL2 KMSDRM + Mali-G52 GLES2 video & Linux evdev input backend.
//! Mirrors `baseos-hwtest.c` (GLES2) and `baseos-control-center-input.h` (evdev)
//! so it compiles without target sysroot `-dev` headers, flips cleanly on RK3562 KMSDRM,
//! and reads D-pad, both analog sticks, SELECT, START, and face buttons accurately.

pub mod evdev;
mod gles2;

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

#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputAction {
    Up,
    Down,
    Left,
    Right,
    Confirm,      // A
    Back,         // B / FN
    Home,         // HOME (BTN_MODE)
    PlatformMenu, // Y
    ToggleFavorite, // SELECT / F
    ToggleTheme,  // X / T
    PrevCat,      // L1
    NextCat,      // R1
    JumpPrev,     // L2 / [
    JumpNext,     // R2 / ]
    Exit,         // Start / Esc
    VolumeUp,     // Volume + / =
    VolumeDown,   // Volume - / -
    PowerButton,  // Short-press KEY_POWER (116)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SystemButtons {
    pub back: bool,
    pub home: bool,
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

pub struct SdlVideo {
    sdl: Library,
    gles: Gles2Pipeline,
    window: *mut c_void,
    gl_ctx: *mut c_void,
    swap_window: unsafe extern "C" fn(*mut c_void),
    set_swap_interval: Option<unsafe extern "C" fn(c_int) -> c_int>,
    poll_event: Option<unsafe extern "C" fn(*mut SdlEventRaw) -> c_int>,
    sdl_delay: Option<unsafe extern "C" fn(u32)>,
    joysticks: Vec<*mut c_void>,
    evdevs: Vec<EvdevDevice>,
}

impl SdlVideo {
    pub fn open(title: &str, width: i32, height: i32) -> Result<Self, String> {
        let sdl = unsafe {
            Library::new("libSDL2-2.0.so.0")
                .or_else(|_| Library::new("libSDL2-2.0.so"))
                .map_err(|e| format!("failed to load libSDL2-2.0.so.0: {e}"))?
        };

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

            let init: Symbol<InitFn> = sdl
                .get(b"SDL_Init\0")
                .map_err(|e| format!("SDL_Init missing: {e}"))?;
            if init(SDL_INIT_VIDEO | SDL_INIT_JOYSTICK) != 0 {
                return Err(format!("SDL_Init failed: {}", Self::get_error(&sdl)));
            }

            if let Ok(show_cursor) = sdl.get::<ShowCursorFn>(b"SDL_ShowCursor\0") {
                show_cursor(0);
            }

            if let Ok(set_attr) = sdl.get::<GlSetAttrFn>(b"SDL_GL_SetAttribute\0") {
                set_attr(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_ES);
                set_attr(SDL_GL_CONTEXT_MAJOR_VERSION, 2);
                set_attr(SDL_GL_CONTEXT_MINOR_VERSION, 0);
                set_attr(SDL_GL_DOUBLEBUFFER, 1);
            }

            let c_title = CString::new(title).unwrap();
            let create_win: Symbol<CreateWindowFn> = sdl
                .get(b"SDL_CreateWindow\0")
                .map_err(|e| format!("SDL_CreateWindow missing: {e}"))?;

            let mut window = create_win(
                c_title.as_ptr(),
                0,
                0,
                width,
                height,
                SDL_WINDOW_OPENGL | SDL_WINDOW_FULLSCREEN_DESKTOP,
            );
            if window.is_null() {
                window = create_win(
                    c_title.as_ptr(),
                    SDL_WINDOWPOS_CENTERED,
                    SDL_WINDOWPOS_CENTERED,
                    width,
                    height,
                    SDL_WINDOW_OPENGL | SDL_WINDOW_SHOWN,
                );
            }
            if window.is_null() {
                return Err(format!("SDL_CreateWindow failed: {}", Self::get_error(&sdl)));
            }

            let create_ctx: Symbol<GlCreateCtxFn> = sdl
                .get(b"SDL_GL_CreateContext\0")
                .map_err(|e| format!("SDL_GL_CreateContext missing: {e}"))?;
            let gl_ctx = create_ctx(window);
            if gl_ctx.is_null() {
                return Err(format!(
                    "SDL_GL_CreateContext failed: {}",
                    Self::get_error(&sdl)
                ));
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

            let gles = Gles2Pipeline::new(width, height, win_w, win_h)?;

            let evdevs = EvdevDevice::open_all();
            let mut joysticks = Vec::new();
            if evdevs.is_empty() {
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

            type SwapWindowFn = unsafe extern "C" fn(*mut c_void);
            type PollEventFn = unsafe extern "C" fn(*mut SdlEventRaw) -> c_int;
            type DelayFn = unsafe extern "C" fn(u32);

            let swap_window = *sdl
                .get::<SwapWindowFn>(b"SDL_GL_SwapWindow\0")
                .map_err(|e| format!("SDL_GL_SwapWindow missing: {e}"))?;
            let poll_event = sdl.get::<PollEventFn>(b"SDL_PollEvent\0").ok().map(|s| *s);
            let sdl_delay = sdl.get::<DelayFn>(b"SDL_Delay\0").ok().map(|s| *s);

            eprintln!(
                "FluxUI GLES2 ready: {}x{} (canvas {}x{}), evdev={}, sdl_joy={}",
                win_w,
                win_h,
                width,
                height,
                evdevs.len(),
                joysticks.len()
            );

            Ok(Self {
                sdl,
                gles,
                window,
                gl_ctx,
                swap_window,
                set_swap_interval,
                poll_event,
                sdl_delay,
                joysticks,
                evdevs,
            })
        }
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

    pub fn present(&self, argb: &[u32]) -> Result<(), String> {
        unsafe {
            self.gles.draw_argb(argb)?;
            (self.swap_window)(self.window);
        }
        Ok(())
    }

    pub fn upload_bezel(&mut self, pixels: &[u32], width: i32, height: i32) -> Result<(), String> {
        unsafe { self.gles.upload_bezel(pixels, width, height) }
    }

    pub fn clear_bezel(&mut self) {
        self.gles.clear_bezel();
    }

    pub fn upload_overlay(
        &mut self,
        pixels: &[u32],
        width: i32,
        height: i32,
    ) -> Result<(), String> {
        unsafe { self.gles.upload_overlay(pixels, width, height) }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn present_game_frame(
        &mut self,
        src_pixels: &[u32],
        src_w: usize,
        src_h: usize,
        aspect_ratio: f32,
        aspect_mode: flux_libretro::AspectMode,
        filter: flux_libretro::VideoFilter,
        draw_bezel: bool,
        draw_overlay: bool,
    ) -> Result<(), String> {
        unsafe {
            self.gles.draw_game_frame(
                src_pixels,
                src_w,
                src_h,
                aspect_ratio,
                aspect_mode,
                filter,
                draw_bezel,
                draw_overlay,
            )?;
            (self.swap_window)(self.window);
        }
        Ok(())
    }

    pub fn poll_actions(&mut self, axis_state: &mut (i8, i8)) -> Vec<InputAction> {
        let mut actions = Vec::new();
        let use_evdev = !self.evdevs.is_empty();
        for dev in &mut self.evdevs {
            dev.poll(&mut actions);
        }

        let mut ev = SdlEventRaw::zeroed();
        unsafe {
            let Some(poll) = self.poll_event else {
                return actions;
            };
            while poll(&mut ev) != 0 {
                match ev.event_type() {
                    SDL_QUIT => actions.push(InputAction::Exit),
                    SDL_KEYDOWN => match ev.key_sym() {
                        SDLK_UP => actions.push(InputAction::Up),
                        SDLK_DOWN => actions.push(InputAction::Down),
                        SDLK_LEFT => actions.push(InputAction::Left),
                        SDLK_RIGHT => actions.push(InputAction::Right),
                        SDLK_RETURN | SDLK_SPACE => actions.push(InputAction::Confirm),
                        SDLK_BACKSPACE => actions.push(InputAction::Back),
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
            if let Ok(d_ctx) = self.sdl.get::<DestroyFn>(b"SDL_GL_DeleteContext\0") {
                d_ctx(self.gl_ctx);
            }
            if let Ok(d_win) = self.sdl.get::<DestroyFn>(b"SDL_DestroyWindow\0") {
                d_win(self.window);
            }
            if let Ok(quit) = self.sdl.get::<QuitFn>(b"SDL_Quit\0") {
                quit();
            }
        }
    }
}
}

#[cfg(unix)]
pub use unix_impl::SdlVideo;

#[cfg(not(unix))]
pub struct SdlVideo;

#[cfg(not(unix))]
impl SdlVideo {
    pub fn open(_title: &str, _width: i32, _height: i32) -> Result<Self, String> {
        Err("SDL2 KMSDRM/GLES2 display backend is only supported on Linux; use --dump-frame on Windows".into())
    }

    pub fn set_swap_interval(&self, _interval: i32) {}

    pub fn present(&self, _argb: &[u32]) -> Result<(), String> {
        Ok(())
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
        _draw_bezel: bool,
        _draw_overlay: bool,
    ) -> Result<(), String> {
        Ok(())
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
}
