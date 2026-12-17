//! Dynamic Mali-G52 / GLES2 fullscreen texture upload path.
//! Uses `libloading` at runtime so cross-compilation requires zero target `-dev` headers.

use libc::{c_char, c_int, c_uint, c_void};
use libloading::{Library, Symbol};
use std::ffi::{CStr, CString};
use std::ptr;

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

pub struct Gles2Pipeline {
    lib: Library,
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

impl Gles2Pipeline {
    pub unsafe fn new(width: i32, height: i32, win_w: i32, win_h: i32) -> Result<Self, String> {
        let lib = Library::new("libGLESv2.so.2")
            .or_else(|_| Library::new("libGLESv2.so"))
            .map_err(|e| format!("failed to load libGLESv2.so.2: {e}"))?;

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

        let viewport: Symbol<GlViewportFn> = lib.get(b"glViewport\0").map_err(|e| e.to_string())?;
        viewport(0, 0, win_w, win_h);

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
        let get_attrib: Symbol<GlGetAttribLocFn> =
            lib.get(b"glGetAttribLocation\0").map_err(|e| e.to_string())?;
        let get_unif: Symbol<GlGetUniformLocFn> = lib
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

        let program = create_prog();
        attach(program, vs);
        attach(program, fs);
        link(program);
        get_progiv(program, GL_LINK_STATUS, &mut ok);
        if ok == 0 {
            return Err("GLES2 program link failed".into());
        }

        let loc_pos = get_attrib(program, b"a_pos\0".as_ptr() as *const c_char);
        let loc_uv = get_attrib(program, b"a_uv\0".as_ptr() as *const c_char);
        let loc_tex = get_unif(program, b"u_tex\0".as_ptr() as *const c_char);

        let gen_tex: Symbol<GlGenTexturesFn> =
            lib.get(b"glGenTextures\0").map_err(|e| e.to_string())?;
        let bind_tex: Symbol<GlBindTextureFn> =
            lib.get(b"glBindTexture\0").map_err(|e| e.to_string())?;
        let tex_param: Symbol<GlTexParameteriFn> =
            lib.get(b"glTexParameteri\0").map_err(|e| e.to_string())?;
        let tex_img: Symbol<GlTexImage2DFn> =
            lib.get(b"glTexImage2D\0").map_err(|e| e.to_string())?;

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

        Ok(Self {
            lib,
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

    pub unsafe fn draw_argb(&self, argb: &[u32]) -> Result<(), String> {
        if argb.len() < (self.width * self.height) as usize {
            return Err("framebuffer smaller than texture dimensions".into());
        }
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

        let viewport: Symbol<GlViewportFn> = self.lib.get(b"glViewport\0").unwrap();
        let clear_col: Symbol<GlClearColorFn> = self.lib.get(b"glClearColor\0").unwrap();
        let clear: Symbol<GlClearFn> = self.lib.get(b"glClear\0").unwrap();
        let use_prog: Symbol<GlUseProgramFn> = self.lib.get(b"glUseProgram\0").unwrap();
        let active_tex: Symbol<GlActiveTextureFn> = self.lib.get(b"glActiveTexture\0").unwrap();
        let bind_tex: Symbol<GlBindTextureFn> = self.lib.get(b"glBindTexture\0").unwrap();
        let tex_sub: Symbol<GlTexSubImage2DFn> = self.lib.get(b"glTexSubImage2D\0").unwrap();
        let unif1i: Symbol<GlUniform1iFn> = self.lib.get(b"glUniform1i\0").unwrap();
        let enable_attr: Symbol<GlEnableAttribFn> =
            self.lib.get(b"glEnableVertexAttribArray\0").unwrap();
        let attr_ptr: Symbol<GlAttribPtrFn> =
            self.lib.get(b"glVertexAttribPointer\0").unwrap();
        let draw: Symbol<GlDrawArraysFn> = self.lib.get(b"glDrawArrays\0").unwrap();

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
        Ok(())
    }
}
