//! Hardware-verified SDL2 KMSDRM + Mali-G52 GLES2 video & joystick backend.
//! Mirrors `baseos-hwtest.c` using `libSDL2-2.0.so.0` + `libGLESv2.so.2` via libloading
//! so it compiles without target sysroot `-dev` headers and flips cleanly on RK3562 KMSDRM.

use libc::{c_char, c_int, c_uint, c_void};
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

pub const SDL_HAT_UP: u8 = 0x01;
pub const SDL_HAT_RIGHT: u8 = 0x02;
pub const SDL_HAT_DOWN: u8 = 0x04;
pub const SDL_HAT_LEFT: u8 = 0x08;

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
    Back,         // B
    PlatformMenu, // Y / Select
    PrevCat,      // L1
    NextCat,      // R1
    Exit,         // Start / Esc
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

            let mut joysticks = Vec::new();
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

            eprintln!(
                "FluxUI GLES2 ready: {}x{} (canvas {}x{}), joysticks={}",
                win_w,
                win_h,
                width,
                height,
                joysticks.len()
            );

            Ok(Self {
                sdl,
                gles,
                window,
                gl_ctx,
                joysticks,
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

    pub fn poll_actions(&self, axis_state: &mut (i8, i8)) -> Vec<InputAction> {
        let mut actions = Vec::new();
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
                        0 => actions.push(InputAction::Back),
                        1 => actions.push(InputAction::Confirm),
                        2 | 3 | 6 => actions.push(InputAction::PlatformMenu),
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
