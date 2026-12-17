//! Hardware-verified SDL2 KMSDRM + Mali-G52 GLES2 video & Linux evdev input backend.
//! Mirrors `baseos-hwtest.c` (GLES2) and `baseos-control-center-input.h` (evdev)
//! so it compiles without target sysroot `-dev` headers, flips cleanly on RK3562 KMSDRM,
//! and reads D-pad, both analog sticks, SELECT, START, and face buttons accurately.

use libc::{c_char, c_int, c_long, c_uint, c_void};
use libloading::{Library, Symbol};
use std::ffi::{CStr, CString};
use std::ptr;

pub const SDL_INIT_VIDEO: u32 = 0x0000_0020;
pub const SDL_INIT_JOYSTICK: u32 = 0x0000_0200;

pub const SDL_WINDOW_OPENGL: u32 = 0x0000_0002;
pub const SDL_WINDOW_SHOWN: u32 = 0x0000_0004;
pub const SDL_WINDOW_FULLSCREEN_DESKTOP: u32 = 0x0000_1001;
pub const SDL_WINDOWPOS_CENTERED: c_int = 0x2FFF_0000;

pub const SDL_GL_DOUBLEBUFFER: c_int = 5;
pub const SDL_GL_CONTEXT_MAJOR_VERSION: c_int = 17;
pub const SDL_GL_CONTEXT_MINOR_VERSION: c_int = 18;
pub const SDL_GL_CONTEXT_PROFILE_MASK: c_int = 21;
pub const SDL_GL_CONTEXT_PROFILE_ES: c_int = 0x0004;

pub const SDL_QUIT: u32 = 0x100;
pub const SDL_KEYDOWN: u32 = 0x300;
pub const SDL_JOYAXISMOTION: u32 = 0x600;
pub const SDL_JOYHATMOTION: u32 = 0x602;
pub const SDL_JOYBUTTONDOWN: u32 = 0x603;

pub const SDLK_RETURN: i32 = 13;
pub const SDLK_ESCAPE: i32 = 27;
pub const SDLK_SPACE: i32 = 32;
pub const SDLK_BACKSPACE: i32 = 8;
pub const SDLK_TAB: i32 = 9;
pub const SDLK_RIGHT: i32 = 0x4000_004F;
pub const SDLK_LEFT: i32 = 0x4000_0050;
pub const SDLK_DOWN: i32 = 0x4000_0051;
pub const SDLK_UP: i32 = 0x4000_0052;
pub const SDLK_Y: i32 = b'y' as i32;
pub const SDLK_Q: i32 = b'q' as i32;
pub const SDLK_T: i32 = b't' as i32;

pub const SDL_HAT_UP: u8 = 0x01;
pub const SDL_HAT_RIGHT: u8 = 0x02;
pub const SDL_HAT_DOWN: u8 = 0x04;
pub const SDL_HAT_LEFT: u8 = 0x08;

// Linux evdev constants (verified on 64-bit Linux / RK3562 Pocket AIS)
const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;

const KEY_UP: u16 = 103;
const KEY_LEFT: u16 = 105;
const KEY_RIGHT: u16 = 106;
const KEY_DOWN: u16 = 108;
const KEY_BACK: u16 = 158;

const BTN_SOUTH: u16 = 0x130; // B
const BTN_EAST: u16 = 0x131;  // A
const BTN_NORTH: u16 = 0x133; // X
const BTN_WEST: u16 = 0x134;  // Y
const BTN_TL: u16 = 0x136;    // L1
const BTN_TR: u16 = 0x137;    // R1
const BTN_SELECT: u16 = 0x13a;
const BTN_START: u16 = 0x13b;
const BTN_MODE: u16 = 0x13c;  // HOME
const BTN_DPAD_UP: u16 = 0x220;
const BTN_DPAD_DOWN: u16 = 0x221;
const BTN_DPAD_LEFT: u16 = 0x222;
const BTN_DPAD_RIGHT: u16 = 0x223;
const BTN_TRIGGER_HAPPY1: u16 = 0x2c0; // Pocket AIS FN/BACK

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_RX: u16 = 0x03;
const ABS_RY: u16 = 0x04;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;

const EVIOCGBIT_KEY_96: libc::c_ulong = 0x8060_4521;
const EVIOCGBIT_ABS_16: libc::c_ulong = 0x8010_4523;
const EVIOCGABS_BASE: libc::c_ulong = 0x8018_4540;

// GLES2 constants
const GL_VENDOR: c_uint = 0x1F00;
const GL_RENDERER: c_uint = 0x1F01;
const GL_COLOR_BUFFER_BIT: c_uint = 0x0000_4000;
const GL_TRIANGLE_STRIP: c_uint = 0x0005;
const GL_UNSIGNED_BYTE: c_uint = 0x1401;
const GL_FLOAT: c_uint = 0x1406;
const GL_RGBA: c_uint = 0x1908;
const GL_TEXTURE_2D: c_uint = 0x0DE1;
const GL_TEXTURE_MAG_FILTER: c_uint = 0x2800;
const GL_TEXTURE_MIN_FILTER: c_uint = 0x2801;
const GL_TEXTURE_WRAP_S: c_uint = 0x2802;
const GL_TEXTURE_WRAP_T: c_uint = 0x2803;
const GL_LINEAR: c_int = 0x2601;
const GL_CLAMP_TO_EDGE: c_int = 0x812F;
const GL_TEXTURE0: c_uint = 0x84C0;
const GL_FRAGMENT_SHADER: c_uint = 0x8B30;
const GL_VERTEX_SHADER: c_uint = 0x8B31;
const GL_COMPILE_STATUS: c_uint = 0x8B81;
const GL_LINK_STATUS: c_uint = 0x8B82;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputAction {
    Up,
    Down,
    Left,
    Right,
    Confirm,      // A
    Back,         // B / FN
    PlatformMenu, // Y / Select
    ToggleTheme,  // X / T
    PrevCat,      // L1
    NextCat,      // R1
    Exit,         // Start / Esc
}

#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxInputEvent {
    tv_sec: c_long,
    tv_usec: c_long,
    ev_type: u16,
    code: u16,
    value: i32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct InputAbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

struct EvdevDevice {
    fd: c_int,
    abs_lx: Option<InputAbsInfo>,
    abs_ly: Option<InputAbsInfo>,
    abs_rx: Option<InputAbsInfo>,
    abs_ry: Option<InputAbsInfo>,
    lx_dir: i8,
    ly_dir: i8,
    rx_dir: i8,
    ry_dir: i8,
    hat_x: i8,
    hat_y: i8,
}

impl EvdevDevice {
    fn open_all() -> Vec<Self> {
        let mut devs = Vec::new();
        let Ok(entries) = std::fs::read_dir("/dev/input") else {
            return devs;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.starts_with("event") {
                continue;
            }
            let path = format!("/dev/input/{name_str}");
            let Ok(c_path) = CString::new(path) else {
                continue;
            };
            let fd = unsafe {
                libc::open(
                    c_path.as_ptr(),
                    libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                continue;
            }

            let mut keybits = [0u8; 96];
            let mut absbits = [0u8; 16];
            let has_keys = unsafe {
                libc::ioctl(fd, EVIOCGBIT_KEY_96 as _, keybits.as_mut_ptr()) >= 0
            };
            let has_abs = unsafe {
                libc::ioctl(fd, EVIOCGBIT_ABS_16 as _, absbits.as_mut_ptr()) >= 0
            };

            let interested_key = has_keys
                && [
                    BTN_SOUTH,
                    BTN_EAST,
                    BTN_NORTH,
                    BTN_WEST,
                    BTN_TL,
                    BTN_TR,
                    BTN_SELECT,
                    BTN_START,
                    BTN_MODE,
                    BTN_DPAD_UP,
                    BTN_DPAD_DOWN,
                    BTN_DPAD_LEFT,
                    BTN_DPAD_RIGHT,
                    BTN_TRIGGER_HAPPY1,
                    KEY_UP,
                    KEY_DOWN,
                    KEY_LEFT,
                    KEY_RIGHT,
                ]
                .iter()
                .any(|&k| bit_is_set(&keybits, k as usize));

            let interested_abs = has_abs
                && [ABS_X, ABS_Y, ABS_RX, ABS_RY, ABS_HAT0X, ABS_HAT0Y]
                    .iter()
                    .any(|&a| bit_is_set(&absbits, a as usize));

            if !interested_key && !interested_abs {
                unsafe {
                    libc::close(fd);
                }
                continue;
            }

            let get_abs = |code: u16| -> Option<InputAbsInfo> {
                if !has_abs || !bit_is_set(&absbits, code as usize) {
                    return None;
                }
                let mut info = InputAbsInfo::default();
                let rc = unsafe {
                    libc::ioctl(
                        fd,
                        (EVIOCGABS_BASE + code as libc::c_ulong) as _,
                        &mut info as *mut InputAbsInfo,
                    )
                };
                if rc == 0 {
                    Some(info)
                } else {
                    None
                }
            };

            devs.push(Self {
                fd,
                abs_lx: get_abs(ABS_X),
                abs_ly: get_abs(ABS_Y),
                abs_rx: get_abs(ABS_RX),
                abs_ry: get_abs(ABS_RY),
                lx_dir: 0,
                ly_dir: 0,
                rx_dir: 0,
                ry_dir: 0,
                hat_x: 0,
                hat_y: 0,
            });
        }
        devs
    }

    fn poll(&mut self, out: &mut Vec<InputAction>) {
        let mut ev = LinuxInputEvent {
            tv_sec: 0,
            tv_usec: 0,
            ev_type: 0,
            code: 0,
            value: 0,
        };
        let sz = std::mem::size_of::<LinuxInputEvent>();
        loop {
            let n = unsafe { libc::read(self.fd, &mut ev as *mut _ as *mut c_void, sz) };
            if n != sz as isize {
                break;
            }
            match ev.ev_type {
                EV_KEY if ev.value == 1 || ev.value == 2 => match ev.code {
                    KEY_UP | BTN_DPAD_UP => out.push(InputAction::Up),
                    KEY_DOWN | BTN_DPAD_DOWN => out.push(InputAction::Down),
                    KEY_LEFT | BTN_DPAD_LEFT => out.push(InputAction::Left),
                    KEY_RIGHT | BTN_DPAD_RIGHT => out.push(InputAction::Right),
                    BTN_EAST if ev.value == 1 => out.push(InputAction::Confirm),
                    BTN_SOUTH | BTN_TRIGGER_HAPPY1 | KEY_BACK if ev.value == 1 => {
                        out.push(InputAction::Back)
                    }
                    BTN_NORTH if ev.value == 1 => out.push(InputAction::ToggleTheme),
                    BTN_WEST | BTN_SELECT if ev.value == 1 => out.push(InputAction::PlatformMenu),
                    BTN_TL if ev.value == 1 => out.push(InputAction::PrevCat),
                    BTN_TR if ev.value == 1 => out.push(InputAction::NextCat),
                    BTN_START if ev.value == 1 => out.push(InputAction::Exit),
                    _ => {}
                },
                EV_ABS => match ev.code {
                    ABS_HAT0X => {
                        let dir = ev.value.signum() as i8;
                        if dir != 0 && dir != self.hat_x {
                            out.push(if dir < 0 {
                                InputAction::Left
                            } else {
                                InputAction::Right
                            });
                        }
                        self.hat_x = dir;
                    }
                    ABS_HAT0Y => {
                        let dir = ev.value.signum() as i8;
                        if dir != 0 && dir != self.hat_y {
                            out.push(if dir < 0 {
                                InputAction::Up
                            } else {
                                InputAction::Down
                            });
                        }
                        self.hat_y = dir;
                    }
                    ABS_X => {
                        if let Some(info) = self.abs_lx {
                            let dir = axis_dir(ev.value, info);
                            if dir != 0 && dir != self.lx_dir {
                                out.push(if dir < 0 {
                                    InputAction::Left
                                } else {
                                    InputAction::Right
                                });
                            }
                            self.lx_dir = dir;
                        }
                    }
                    ABS_Y => {
                        if let Some(info) = self.abs_ly {
                            let dir = axis_dir(ev.value, info);
                            if dir != 0 && dir != self.ly_dir {
                                out.push(if dir < 0 {
                                    InputAction::Up
                                } else {
                                    InputAction::Down
                                });
                            }
                            self.ly_dir = dir;
                        }
                    }
                    ABS_RX => {
                        if let Some(info) = self.abs_rx {
                            let dir = axis_dir(ev.value, info);
                            if dir != 0 && dir != self.rx_dir {
                                out.push(if dir < 0 {
                                    InputAction::Left
                                } else {
                                    InputAction::Right
                                });
                            }
                            self.rx_dir = dir;
                        }
                    }
                    ABS_RY => {
                        if let Some(info) = self.abs_ry {
                            let dir = axis_dir(ev.value, info);
                            if dir != 0 && dir != self.ry_dir {
                                out.push(if dir < 0 {
                                    InputAction::Up
                                } else {
                                    InputAction::Down
                                });
                            }
                            self.ry_dir = dir;
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
}

impl Drop for EvdevDevice {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe {
                libc::close(self.fd);
            }
        }
    }
}

fn bit_is_set(bits: &[u8], idx: usize) -> bool {
    let byte = idx / 8;
    let bit = idx % 8;
    byte < bits.len() && (bits[byte] & (1u8 << bit)) != 0
}

fn axis_dir(value: i32, info: InputAbsInfo) -> i8 {
    let span = (info.maximum as i64 - info.minimum as i64).max(2);
    let center = (info.minimum as i64 + info.maximum as i64) / 2;
    let deadzone = (span * 22) / 100; // ~44% of half-range deflection
    let delta = value as i64 - center;
    if delta < -deadzone {
        -1
    } else if delta > deadzone {
        1
    } else {
        0
    }
}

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
    gles: Library,
    window: *mut c_void,
    gl_ctx: *mut c_void,
    joysticks: Vec<*mut c_void>,
    evdevs: Vec<EvdevDevice>,
    tex_id: c_uint,
    program: c_uint,
    loc_pos: c_int,
    loc_uv: c_int,
    loc_tex: c_int,
    width: i32,
    height: i32,
    win_w: i32,
    win_h: i32,
}

impl SdlVideo {
    pub fn open(title: &str, width: i32, height: i32) -> Result<Self, String> {
        let sdl = unsafe {
            Library::new("libSDL2-2.0.so.0")
                .or_else(|_| Library::new("libSDL2-2.0.so"))
                .map_err(|e| format!("failed to load libSDL2-2.0.so.0: {e}"))?
        };
        let gles = unsafe {
            Library::new("libGLESv2.so.2")
                .or_else(|_| Library::new("libGLESv2.so"))
                .map_err(|e| format!("failed to load libGLESv2.so.2: {e}"))?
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

            if let Ok(set_swap) = sdl.get::<GlSetSwapIntervalFn>(b"SDL_GL_SetSwapInterval\0") {
                set_swap(1);
            }

            let mut win_w = width;
            let mut win_h = height;
            if let Ok(get_size) = sdl.get::<GetWinSizeFn>(b"SDL_GetWindowSize\0") {
                get_size(window, &mut win_w, &mut win_h);
            }

            let (program, loc_pos, loc_uv, loc_tex, tex_id) =
                Self::init_gles(&gles, width, height, win_w, win_h)?;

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
                joysticks,
                evdevs,
                tex_id,
                program,
                loc_pos,
                loc_uv,
                loc_tex,
                width,
                height,
                win_w,
                win_h,
            })
        }
    }

    unsafe fn init_gles(
        gles: &Library,
        width: i32,
        height: i32,
        win_w: i32,
        win_h: i32,
    ) -> Result<(c_uint, c_int, c_int, c_int, c_uint), String> {
        type GlGetStringFn = unsafe extern "C" fn(c_uint) -> *const c_char;
        type GlViewportFn = unsafe extern "C" fn(c_int, c_int, c_int, c_int);
        type GlCreateShaderFn = unsafe extern "C" fn(c_uint) -> c_uint;
        type GlShaderSourceFn =
            unsafe extern "C" fn(c_uint, c_int, *const *const c_char, *const c_int);
        type GlCompileShaderFn = unsafe extern "C" fn(c_uint);
        type GlGetShaderivFn = unsafe extern "C" fn(c_uint, c_uint, *mut c_int);
        type GlCreateProgramFn = unsafe extern "C" fn() -> c_uint;
        type GlAttachShaderFn = unsafe extern "C" fn(c_uint, c_uint);
        type GlLinkProgramFn = unsafe extern "C" fn(c_uint);
        type GlGetProgramivFn = unsafe extern "C" fn(c_uint, c_uint, *mut c_int);
        type GlGetAttribLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
        type GlGetUniformLocFn = unsafe extern "C" fn(c_uint, *const c_char) -> c_int;
        type GlGenTexturesFn = unsafe extern "C" fn(c_int, *mut c_uint);
        type GlBindTextureFn = unsafe extern "C" fn(c_uint, c_uint);
        type GlTexParameteriFn = unsafe extern "C" fn(c_uint, c_uint, c_int);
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

        if let Ok(get_str) = gles.get::<GlGetStringFn>(b"glGetString\0") {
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

        let viewport: Symbol<GlViewportFn> = gles.get(b"glViewport\0").map_err(|e| e.to_string())?;
        viewport(0, 0, win_w, win_h);

        let create_shader: Symbol<GlCreateShaderFn> =
            gles.get(b"glCreateShader\0").map_err(|e| e.to_string())?;
        let shader_src: Symbol<GlShaderSourceFn> =
            gles.get(b"glShaderSource\0").map_err(|e| e.to_string())?;
        let compile_shader: Symbol<GlCompileShaderFn> =
            gles.get(b"glCompileShader\0").map_err(|e| e.to_string())?;
        let get_shaderiv: Symbol<GlGetShaderivFn> =
            gles.get(b"glGetShaderiv\0").map_err(|e| e.to_string())?;
        let create_prog: Symbol<GlCreateProgramFn> =
            gles.get(b"glCreateProgram\0").map_err(|e| e.to_string())?;
        let attach: Symbol<GlAttachShaderFn> =
            gles.get(b"glAttachShader\0").map_err(|e| e.to_string())?;
        let link: Symbol<GlLinkProgramFn> =
            gles.get(b"glLinkProgram\0").map_err(|e| e.to_string())?;
        let get_progiv: Symbol<GlGetProgramivFn> =
            gles.get(b"glGetProgramiv\0").map_err(|e| e.to_string())?;
        let get_attrib: Symbol<GlGetAttribLocFn> =
            gles.get(b"glGetAttribLocation\0").map_err(|e| e.to_string())?;
        let get_unif: Symbol<GlGetUniformLocFn> = gles
            .get(b"glGetUniformLocation\0")
            .map_err(|e| e.to_string())?;

        // Canvas stores little-endian 0xAARRGGBB ([B, G, R, A]); swizzle c.bgr -> RGB in shader.
        let vsrc = CString::new(
            "attribute vec2 a_pos;\n\
             attribute vec2 a_uv;\n\
             varying vec2 v_uv;\n\
             void main() {\n\
               gl_Position = vec4(a_pos, 0.0, 1.0);\n\
               v_uv = a_uv;\n\
             }\n",
        )
        .unwrap();
        let fsrc = CString::new(
            "precision mediump float;\n\
             uniform sampler2D u_tex;\n\
             varying vec2 v_uv;\n\
             void main() {\n\
               vec4 c = texture2D(u_tex, v_uv);\n\
               gl_FragColor = vec4(c.b, c.g, c.r, 1.0);\n\
             }\n",
        )
        .unwrap();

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

        let prog = create_prog();
        attach(prog, vs);
        attach(prog, fs);
        link(prog);
        get_progiv(prog, GL_LINK_STATUS, &mut ok);
        if ok == 0 {
            return Err("GLES2 program link failed".into());
        }

        let loc_pos = get_attrib(prog, b"a_pos\0".as_ptr() as *const c_char);
        let loc_uv = get_attrib(prog, b"a_uv\0".as_ptr() as *const c_char);
        let loc_tex = get_unif(prog, b"u_tex\0".as_ptr() as *const c_char);

        let gen_tex: Symbol<GlGenTexturesFn> =
            gles.get(b"glGenTextures\0").map_err(|e| e.to_string())?;
        let bind_tex: Symbol<GlBindTextureFn> =
            gles.get(b"glBindTexture\0").map_err(|e| e.to_string())?;
        let tex_param: Symbol<GlTexParameteriFn> =
            gles.get(b"glTexParameteri\0").map_err(|e| e.to_string())?;
        let tex_img: Symbol<GlTexImage2DFn> =
            gles.get(b"glTexImage2D\0").map_err(|e| e.to_string())?;

        let mut tex_id: c_uint = 0;
        gen_tex(1, &mut tex_id);
        bind_tex(GL_TEXTURE_2D, tex_id);
        tex_param(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        tex_param(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        tex_param(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        tex_param(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        tex_img(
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

        Ok((prog, loc_pos, loc_uv, loc_tex, tex_id))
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

    pub fn present(&self, argb: &[u32]) -> Result<(), String> {
        if argb.len() < (self.width * self.height) as usize {
            return Err("framebuffer smaller than texture dimensions".into());
        }
        unsafe {
            type GlViewportFn = unsafe extern "C" fn(c_int, c_int, c_int, c_int);
            type GlClearColorFn = unsafe extern "C" fn(f32, f32, f32, f32);
            type GlClearFn = unsafe extern "C" fn(c_uint);
            type GlUseProgramFn = unsafe extern "C" fn(c_uint);
            type GlActiveTextureFn = unsafe extern "C" fn(c_uint);
            type GlBindTextureFn = unsafe extern "C" fn(c_uint, c_uint);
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
            type GlUniform1iFn = unsafe extern "C" fn(c_int, c_int);
            type GlEnableAttribFn = unsafe extern "C" fn(c_uint);
            type GlAttribPtrFn =
                unsafe extern "C" fn(c_uint, c_int, c_uint, u8, c_int, *const c_void);
            type GlDrawArraysFn = unsafe extern "C" fn(c_uint, c_int, c_int);
            type SwapWindowFn = unsafe extern "C" fn(*mut c_void);

            let viewport: Symbol<GlViewportFn> = self.gles.get(b"glViewport\0").unwrap();
            let clear_col: Symbol<GlClearColorFn> = self.gles.get(b"glClearColor\0").unwrap();
            let clear: Symbol<GlClearFn> = self.gles.get(b"glClear\0").unwrap();
            let use_prog: Symbol<GlUseProgramFn> = self.gles.get(b"glUseProgram\0").unwrap();
            let active_tex: Symbol<GlActiveTextureFn> =
                self.gles.get(b"glActiveTexture\0").unwrap();
            let bind_tex: Symbol<GlBindTextureFn> = self.gles.get(b"glBindTexture\0").unwrap();
            let tex_sub: Symbol<GlTexSubImage2DFn> = self.gles.get(b"glTexSubImage2D\0").unwrap();
            let unif1i: Symbol<GlUniform1iFn> = self.gles.get(b"glUniform1i\0").unwrap();
            let enable_attr: Symbol<GlEnableAttribFn> =
                self.gles.get(b"glEnableVertexAttribArray\0").unwrap();
            let attr_ptr: Symbol<GlAttribPtrFn> =
                self.gles.get(b"glVertexAttribPointer\0").unwrap();
            let draw: Symbol<GlDrawArraysFn> = self.gles.get(b"glDrawArrays\0").unwrap();
            let swap: Symbol<SwapWindowFn> = self.sdl.get(b"SDL_GL_SwapWindow\0").unwrap();

            // Fullscreen quad (x, y, u, v) with top-left UV = (0, 0).
            static VERTS: [f32; 16] = [
                -1.0,  1.0, 0.0, 0.0,
                -1.0, -1.0, 0.0, 1.0,
                 1.0,  1.0, 1.0, 0.0,
                 1.0, -1.0, 1.0, 1.0,
            ];

            viewport(0, 0, self.win_w, self.win_h);
            clear_col(0.05, 0.07, 0.10, 1.0);
            clear(GL_COLOR_BUFFER_BIT);

            use_prog(self.program);
            active_tex(GL_TEXTURE0);
            bind_tex(GL_TEXTURE_2D, self.tex_id);
            tex_sub(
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
                unif1i(self.loc_tex, 0);
            }
            let stride = (4 * std::mem::size_of::<f32>()) as c_int;
            if self.loc_pos >= 0 {
                enable_attr(self.loc_pos as c_uint);
                attr_ptr(
                    self.loc_pos as c_uint,
                    2,
                    GL_FLOAT,
                    0,
                    stride,
                    VERTS.as_ptr() as *const c_void,
                );
            }
            if self.loc_uv >= 0 {
                enable_attr(self.loc_uv as c_uint);
                attr_ptr(
                    self.loc_uv as c_uint,
                    2,
                    GL_FLOAT,
                    0,
                    stride,
                    VERTS.as_ptr().add(2) as *const c_void,
                );
            }
            draw(GL_TRIANGLE_STRIP, 0, 4);
            swap(self.window);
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
            type PollEventFn = unsafe extern "C" fn(*mut SdlEventRaw) -> c_int;
            let Ok(poll) = self.sdl.get::<PollEventFn>(b"SDL_PollEvent\0") else {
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
                        SDLK_Y | SDLK_TAB => actions.push(InputAction::PlatformMenu),
                        SDLK_ESCAPE | SDLK_Q => actions.push(InputAction::Exit),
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
                        3 | 6 => actions.push(InputAction::PlatformMenu),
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

    pub fn delay(&self, ms: u32) {
        unsafe {
            type DelayFn = unsafe extern "C" fn(u32);
            if let Ok(delay) = self.sdl.get::<DelayFn>(b"SDL_Delay\0") {
                delay(ms);
            }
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
