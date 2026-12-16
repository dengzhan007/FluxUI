//! Minimal runtime loader for `libSDL2-2.0.so.0` via libloading.
//! Compiles cleanly without target sysroot dev packages and runs on
//! Pocket AIS `usr-lib.sqfs` (KMSDRM) as well as desktop Linux.

use libc::{c_char, c_int, c_void};
use libloading::{Library, Symbol};
use std::ffi::CString;
use std::ptr;

pub const SDL_INIT_VIDEO: u32 = 0x0000_0020;
pub const SDL_INIT_JOYSTICK: u32 = 0x0000_0200;

pub const SDL_WINDOW_FULLSCREEN_DESKTOP: u32 = 0x0000_1001;
pub const SDL_WINDOW_SHOWN: u32 = 0x0000_0004;
pub const SDL_WINDOWPOS_CENTERED: c_int = 0x2FFF_0000;

pub const SDL_RENDERER_ACCELERATED: u32 = 0x0000_0002;
pub const SDL_RENDERER_PRESENTVSYNC: u32 = 0x0000_0004;

pub const SDL_PIXELFORMAT_ARGB8888: u32 = 0x1636_2004;
pub const SDL_TEXTUREACCESS_STREAMING: c_int = 1;

pub const SDL_QUIT: u32 = 0x100;
pub const SDL_KEYDOWN: u32 = 0x300;
pub const SDL_JOYAXISMOTION: u32 = 0x600;
pub const SDL_JOYHATMOTION: u32 = 0x602;
pub const SDL_JOYBUTTONDOWN: u32 = 0x603;

// SDLK_* constants (from SDL_keycode.h)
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

pub const SDL_HAT_UP: u8 = 0x01;
pub const SDL_HAT_RIGHT: u8 = 0x02;
pub const SDL_HAT_DOWN: u8 = 0x04;
pub const SDL_HAT_LEFT: u8 = 0x08;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputAction {
    Up,
    Down,
    Left,
    Right,
    Confirm, // A
    Back,    // B
    PlatformMenu, // Y / Select
    PrevCat, // L1
    NextCat, // R1
    Exit,    // Start / Esc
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
    lib: Library,
    window: *mut c_void,
    renderer: *mut c_void,
    texture: *mut c_void,
    joysticks: Vec<*mut c_void>,
    width: i32,
    height: i32,
}

impl SdlVideo {
    pub fn open(title: &str, width: i32, height: i32) -> Result<Self, String> {
        let lib = unsafe {
            Library::new("libSDL2-2.0.so.0")
                .or_else(|_| Library::new("libSDL2-2.0.so"))
                .map_err(|e| format!("failed to load libSDL2-2.0.so.0: {e}"))?
        };

        unsafe {
            type SetHintFn = unsafe extern "C" fn(*const c_char, *const c_char) -> c_int;
            type InitFn = unsafe extern "C" fn(u32) -> c_int;
            type CreateWindowFn =
                unsafe extern "C" fn(*const c_char, c_int, c_int, c_int, c_int, u32) -> *mut c_void;
            type CreateRendererFn = unsafe extern "C" fn(*mut c_void, c_int, u32) -> *mut c_void;
            type CreateTextureFn =
                unsafe extern "C" fn(*mut c_void, u32, c_int, c_int, c_int) -> *mut c_void;
            type ShowCursorFn = unsafe extern "C" fn(c_int) -> c_int;
            type NumJoysticksFn = unsafe extern "C" fn() -> c_int;
            type JoystickOpenFn = unsafe extern "C" fn(c_int) -> *mut c_void;

            if let Ok(set_hint) = lib.get::<SetHintFn>(b"SDL_SetHint\0") {
                if std::env::var_os("SDL_VIDEODRIVER").is_none()
                    && std::env::var_os("DISPLAY").is_none()
                    && std::env::var_os("WAYLAND_DISPLAY").is_none()
                {
                    let k = CString::new("SDL_VIDEODRIVER").unwrap();
                    let v = CString::new("kmsdrm").unwrap();
                    set_hint(k.as_ptr(), v.as_ptr());
                }
            }

            let init: Symbol<InitFn> = lib
                .get(b"SDL_Init\0")
                .map_err(|e| format!("SDL_Init missing: {e}"))?;
            if init(SDL_INIT_VIDEO | SDL_INIT_JOYSTICK) != 0 {
                return Err(format!("SDL_Init failed: {}", Self::get_error(&lib)));
            }

            if let Ok(show_cursor) = lib.get::<ShowCursorFn>(b"SDL_ShowCursor\0") {
                show_cursor(0);
            }

            let c_title = CString::new(title).unwrap();
            let create_win: Symbol<CreateWindowFn> = lib
                .get(b"SDL_CreateWindow\0")
                .map_err(|e| format!("SDL_CreateWindow missing: {e}"))?;

            let mut window = create_win(
                c_title.as_ptr(),
                SDL_WINDOWPOS_CENTERED,
                SDL_WINDOWPOS_CENTERED,
                width,
                height,
                SDL_WINDOW_SHOWN | SDL_WINDOW_FULLSCREEN_DESKTOP,
            );
            if window.is_null() {
                window = create_win(
                    c_title.as_ptr(),
                    SDL_WINDOWPOS_CENTERED,
                    SDL_WINDOWPOS_CENTERED,
                    width,
                    height,
                    SDL_WINDOW_SHOWN,
                );
            }
            if window.is_null() {
                return Err(format!("SDL_CreateWindow failed: {}", Self::get_error(&lib)));
            }

            let create_ren: Symbol<CreateRendererFn> = lib
                .get(b"SDL_CreateRenderer\0")
                .map_err(|e| format!("SDL_CreateRenderer missing: {e}"))?;
            let mut renderer =
                create_ren(window, -1, SDL_RENDERER_ACCELERATED | SDL_RENDERER_PRESENTVSYNC);
            if renderer.is_null() {
                renderer = create_ren(window, -1, 0);
            }
            if renderer.is_null() {
                return Err(format!(
                    "SDL_CreateRenderer failed: {}",
                    Self::get_error(&lib)
                ));
            }

            let create_tex: Symbol<CreateTextureFn> = lib
                .get(b"SDL_CreateTexture\0")
                .map_err(|e| format!("SDL_CreateTexture missing: {e}"))?;
            let texture = create_tex(
                renderer,
                SDL_PIXELFORMAT_ARGB8888,
                SDL_TEXTUREACCESS_STREAMING,
                width,
                height,
            );
            if texture.is_null() {
                return Err(format!(
                    "SDL_CreateTexture failed: {}",
                    Self::get_error(&lib)
                ));
            }

            let mut joysticks = Vec::new();
            if let (Ok(num_joy), Ok(open_joy)) = (
                lib.get::<NumJoysticksFn>(b"SDL_NumJoysticks\0"),
                lib.get::<JoystickOpenFn>(b"SDL_JoystickOpen\0"),
            ) {
                let count = num_joy();
                for idx in 0..count {
                    let j = open_joy(idx);
                    if !j.is_null() {
                        joysticks.push(j);
                    }
                }
            }

            Ok(Self {
                lib,
                window,
                renderer,
                texture,
                joysticks,
                width,
                height,
            })
        }
    }

    unsafe fn get_error(lib: &Library) -> String {
        type GetErrorFn = unsafe extern "C" fn() -> *const c_char;
        if let Ok(f) = lib.get::<GetErrorFn>(b"SDL_GetError\0") {
            let p = f();
            if !p.is_null() {
                return std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
            }
        }
        "unknown SDL error".to_string()
    }

    pub fn present(&self, argb: &[u32]) -> Result<(), String> {
        if argb.len() < (self.width * self.height) as usize {
            return Err("framebuffer smaller than texture dimensions".into());
        }
        unsafe {
            type UpdateTexFn =
                unsafe extern "C" fn(*mut c_void, *const c_void, *const c_void, c_int) -> c_int;
            type RenderClearFn = unsafe extern "C" fn(*mut c_void) -> c_int;
            type RenderCopyFn =
                unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void, *const c_void) -> c_int;
            type RenderPresentFn = unsafe extern "C" fn(*mut c_void);

            let update: Symbol<UpdateTexFn> = self.lib.get(b"SDL_UpdateTexture\0").unwrap();
            let clear: Symbol<RenderClearFn> = self.lib.get(b"SDL_RenderClear\0").unwrap();
            let copy: Symbol<RenderCopyFn> = self.lib.get(b"SDL_RenderCopy\0").unwrap();
            let present: Symbol<RenderPresentFn> = self.lib.get(b"SDL_RenderPresent\0").unwrap();

            let pitch = self.width * 4;
            update(
                self.texture,
                ptr::null(),
                argb.as_ptr() as *const c_void,
                pitch,
            );
            clear(self.renderer);
            copy(self.renderer, self.texture, ptr::null(), ptr::null());
            present(self.renderer);
        }
        Ok(())
    }

    pub fn poll_actions(&self, axis_state: &mut (i8, i8)) -> Vec<InputAction> {
        let mut actions = Vec::new();
        let mut ev = SdlEventRaw::zeroed();
        unsafe {
            type PollEventFn = unsafe extern "C" fn(*mut SdlEventRaw) -> c_int;
            let Ok(poll) = self.lib.get::<PollEventFn>(b"SDL_PollEvent\0") else {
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
                        SDLK_Y | SDLK_TAB => actions.push(InputAction::PlatformMenu),
                        SDLK_ESCAPE | SDLK_Q => actions.push(InputAction::Exit),
                        _ => {}
                    },
                    SDL_JOYHATMOTION => {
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
                    SDL_JOYAXISMOTION => {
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
                    SDL_JOYBUTTONDOWN => match ev.joy_button() {
                        // Pocket AIS play_joystick button order:
                        // 0=B(SOUTH), 1=A(EAST), 2=X(NORTH), 3=Y(WEST), 4=L1, 5=R1, 6=SELECT, 7=START
                        0 => actions.push(InputAction::Back),
                        1 => actions.push(InputAction::Confirm),
                        2 => actions.push(InputAction::PlatformMenu),
                        3 => actions.push(InputAction::PlatformMenu),
                        4 => actions.push(InputAction::PrevCat),
                        5 => actions.push(InputAction::NextCat),
                        6 => actions.push(InputAction::PlatformMenu),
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
            if let Ok(delay) = self.lib.get::<DelayFn>(b"SDL_Delay\0") {
                delay(ms);
            }
        }
    }
}

impl Drop for SdlVideo {
    fn drop(&mut self) {
        unsafe {
            type JoystickCloseFn = unsafe extern "C" fn(*mut c_void);
            type DestroyFn = unsafe extern "C" fn(*mut c_void);
            type QuitFn = unsafe extern "C" fn();

            if let Ok(close_joy) = self.lib.get::<JoystickCloseFn>(b"SDL_JoystickClose\0") {
                for j in &self.joysticks {
                    close_joy(*j);
                }
            }
            if let Ok(d_tex) = self.lib.get::<DestroyFn>(b"SDL_DestroyTexture\0") {
                d_tex(self.texture);
            }
            if let Ok(d_ren) = self.lib.get::<DestroyFn>(b"SDL_DestroyRenderer\0") {
                d_ren(self.renderer);
            }
            if let Ok(d_win) = self.lib.get::<DestroyFn>(b"SDL_DestroyWindow\0") {
                d_win(self.window);
            }
            if let Ok(quit) = self.lib.get::<QuitFn>(b"SDL_Quit\0") {
                quit();
            }
        }
    }
}
