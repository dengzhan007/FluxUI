//! Dedicated shared-EGLContext async Present thread for `HW_RENDER` cores.
//!
//! On RK3562 KMSDRM + Mali-G52 (`libmali-bifrost-g52-g29p1.so`), `SDL_GL_SwapWindow`
//! (`eglSwapBuffers`) ignores `SDL_GL_SetSwapInterval(0)` and blocks for 5-15 ms waiting
//! on the DRM pageflip. By making the core context surfaceless (`EGL_KHR_surfaceless_context`)
//! and handing off rendered FBO texture IDs via `EGL_KHR_fence_sync` + `EGL_KHR_wait_sync` to
//! a dedicated Present thread owning the KMSDRM `EGLSurface`, CPU emulation overlaps completely
//! with `eglSwapBuffers` while preserving tear-free hardware VSync double buffering.

#[cfg(unix)]
mod unix_hw {
    use crate::sdl2::DisplayColorUniforms;
    use crate::sdl2::gles2::Gles2Pipeline;
    use crate::sdl2::gl_get_proc_address;
    use flux_libretro::{AspectMode, HwFrameInfo, VideoFilter};
    use libc::{c_char, c_int, c_uint, c_void};
    use libloading::Library;
    use std::ptr;
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    type EglDisplay = *mut c_void;
    type EglSurface = *mut c_void;
    type EglContext = *mut c_void;
    type EglSyncKhr = *mut c_void;
    type EglBool = c_uint;

    const EGL_TRUE: EglBool = 1;
    const EGL_DRAW: c_int = 0x3059;
    const EGL_READ: c_int = 0x305A;
    const EGL_SYNC_FENCE_KHR: c_uint = 0x30F9;
    const EGL_SYNC_FLUSH_COMMANDS_BIT_KHR: c_int = 0x0001;
    const EGL_FOREVER_KHR: u64 = 50_000_000; // 50 ms bounded wait fallback

    type EglGetCurrentDisplayFn = unsafe extern "C" fn() -> EglDisplay;
    type EglGetCurrentSurfaceFn = unsafe extern "C" fn(c_int) -> EglSurface;
    type EglGetCurrentContextFn = unsafe extern "C" fn() -> EglContext;
    type EglMakeCurrentFn =
        unsafe extern "C" fn(EglDisplay, EglSurface, EglSurface, EglContext) -> EglBool;
    type SdlSwapWindowFn = unsafe extern "C" fn(*mut c_void);
    type EglGetProcAddressFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    type EglCreateSyncKhrFn =
        unsafe extern "C" fn(EglDisplay, c_uint, *const c_int) -> EglSyncKhr;
    type EglDestroySyncKhrFn = unsafe extern "C" fn(EglDisplay, EglSyncKhr) -> EglBool;
    type EglWaitSyncKhrFn = unsafe extern "C" fn(EglDisplay, EglSyncKhr, c_int) -> c_int;
    type EglClientWaitSyncKhrFn =
        unsafe extern "C" fn(EglDisplay, EglSyncKhr, c_int, u64) -> c_int;
    type GlFlushFn = unsafe extern "C" fn();
    type GlFinishFn = unsafe extern "C" fn();
    type SdlGlMakeCurrentFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
    type SdlGlCreateContextFn = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    type SdlGlDeleteContextFn = unsafe extern "C" fn(*mut c_void);
    type SdlGlSetAttrFn = unsafe extern "C" fn(c_int, c_int) -> c_int;
    type SdlGlSetSwapIntervalFn = unsafe extern "C" fn(c_int) -> c_int;

    const SDL_GL_SHARE_WITH_CURRENT_CONTEXT: c_int = 22;

    #[derive(Clone, Copy)]
    pub struct SdlGlFns {
        pub window: *mut c_void,
        pub core_ctx: *mut c_void,
        pub swap_window: SdlSwapWindowFn,
        pub make_current: SdlGlMakeCurrentFn,
        pub create_context: SdlGlCreateContextFn,
        pub delete_context: SdlGlDeleteContextFn,
        pub set_attr: SdlGlSetAttrFn,
        pub set_swap_interval: Option<SdlGlSetSwapIntervalFn>,
    }

    #[derive(Clone, Copy)]
    struct EglFns {
        get_current_display: EglGetCurrentDisplayFn,
        get_current_surface: EglGetCurrentSurfaceFn,
        get_current_context: EglGetCurrentContextFn,
        make_current: EglMakeCurrentFn,
        create_sync: EglCreateSyncKhrFn,
        destroy_sync: EglDestroySyncKhrFn,
        wait_sync: Option<EglWaitSyncKhrFn>,
        client_wait_sync: Option<EglClientWaitSyncKhrFn>,
        gl_flush: Option<GlFlushFn>,
        gl_finish: Option<GlFinishFn>,
    }

    unsafe impl Send for EglFns {}
    unsafe impl Sync for EglFns {}

    struct SendPtr(*mut c_void);
    unsafe impl Send for SendPtr {}
    unsafe impl Sync for SendPtr {}

    #[derive(Clone)]
    struct HwFramePacket {
        hw: HwFrameInfo,
        aspect_ratio: f32,
        aspect_mode: AspectMode,
        filter: VideoFilter,
        draw_bezel: bool,
        draw_overlay: bool,
        color: DisplayColorUniforms,
        sync: usize, // EglSyncKhr as usize for Send
    }

    #[derive(Default)]
    struct MailboxState {
        pending_frame: Option<HwFramePacket>,
        pending_overlay: Option<(Vec<u32>, i32, i32)>,
        pending_bezel: Option<Option<(Vec<u32>, i32, i32)>>,
        drawing_tex_id: Option<u32>,
        swapped_frames: u64,
        last_draw_us: u64,
        last_swap_us: u64,
        shutdown: bool,
        exited: bool,
    }

    pub struct HwAsyncPresenter {
        _egl_lib: Library,
        egl: EglFns,
        display: SendPtr,
        core_ctx: SendPtr,
        present_ctx: SendPtr,
        sdl_window: SendPtr,
        sdl_make_current: SdlGlMakeCurrentFn,
        sdl_delete_context: SdlGlDeleteContextFn,
        sdl_set_attr: SdlGlSetAttrFn,
        mailbox: Arc<(Mutex<MailboxState>, Condvar, Condvar)>,
        handle: Option<JoinHandle<()>>,
        submitted_frames: u64,
    }

    impl HwAsyncPresenter {
        /// Attempt to initialize a shared-context async Present thread using native SDL2 GL
        /// context APIs so KMSDRM `SDL_GL_SwapWindow` performs real `drmModePageFlip()` calls.
        /// Defaults to OFF until verified tear-free & crash-free on target; set
        /// `FLUXUI_HW_ASYNC_PRESENT=1` to enable.
        pub fn try_start(
            sdl: SdlGlFns,
            win_w: i32,
            win_h: i32,
            active_gles_major: u32,
        ) -> Option<Self> {
            if sdl.window.is_null() || sdl.core_ctx.is_null() {
                return None;
            }
            if std::env::var("FLUXUI_HW_ASYNC_PRESENT").as_deref() != Ok("1") {
                return None;
            }
            let swap_interval: c_int = std::env::var("FLUXUI_SWAP_INTERVAL")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(1);

            let egl_lib = unsafe {
                Library::new("libEGL.so.1")
                    .or_else(|_| Library::new("libEGL.so"))
                    .ok()?
            };

            let egl = unsafe {
                macro_rules! req {
                    ($name:literal, $ty:ty) => {{
                        *egl_lib.get::<$ty>($name).ok()?
                    }};
                }
                let gpa = req!(b"eglGetProcAddress\0", EglGetProcAddressFn);
                macro_rules! ext {
                    ($name:literal, $ty:ty) => {{
                        let p = gpa($name.as_ptr() as *const c_char);
                        if p.is_null() {
                            None
                        } else {
                            Some(std::mem::transmute::<*mut c_void, $ty>(p))
                        }
                    }};
                }
                let create_sync = ext!(b"eglCreateSyncKHR\0", EglCreateSyncKhrFn)?;
                let destroy_sync = ext!(b"eglDestroySyncKHR\0", EglDestroySyncKhrFn)?;
                let wait_sync = ext!(b"eglWaitSyncKHR\0", EglWaitSyncKhrFn);
                let client_wait_sync = ext!(b"eglClientWaitSyncKHR\0", EglClientWaitSyncKhrFn);
                if wait_sync.is_none() && client_wait_sync.is_none() {
                    return None;
                }
                let flush_p = gl_get_proc_address(b"glFlush\0".as_ptr() as *const c_char);
                let gl_flush = if flush_p.is_null() {
                    None
                } else {
                    Some(std::mem::transmute::<*const c_void, GlFlushFn>(flush_p))
                };
                let finish_p = gl_get_proc_address(b"glFinish\0".as_ptr() as *const c_char);
                let gl_finish = if finish_p.is_null() {
                    None
                } else {
                    Some(std::mem::transmute::<*const c_void, GlFinishFn>(finish_p))
                };
                EglFns {
                    get_current_display: req!(b"eglGetCurrentDisplay\0", EglGetCurrentDisplayFn),
                    get_current_surface: req!(b"eglGetCurrentSurface\0", EglGetCurrentSurfaceFn),
                    get_current_context: req!(b"eglGetCurrentContext\0", EglGetCurrentContextFn),
                    make_current: req!(b"eglMakeCurrent\0", EglMakeCurrentFn),
                    create_sync,
                    destroy_sync,
                    wait_sync,
                    client_wait_sync,
                    gl_flush,
                    gl_finish,
                }
            };

            let (display, present_ctx) = unsafe {
                let dpy = (egl.get_current_display)();
                let draw = (egl.get_current_surface)(EGL_DRAW);
                let read = (egl.get_current_surface)(EGL_READ);
                let egl_ctx = (egl.get_current_context)();
                if dpy.is_null() || draw.is_null() || egl_ctx.is_null() {
                    eprintln!("FluxUI hw-present: missing active EGL display/surface/context");
                    return None;
                }
                // Create a shared SDL2 GL context so SDL_GL_SwapWindow tracks it in TLS and
                // executes KMSDRM gbm_surface_lock_front_buffer + drmModePageFlip!
                (sdl.set_attr)(SDL_GL_SHARE_WITH_CURRENT_CONTEXT, 1);
                let pctx = (sdl.create_context)(sdl.window);
                (sdl.set_attr)(SDL_GL_SHARE_WITH_CURRENT_CONTEXT, 0);
                if pctx.is_null() {
                    eprintln!("FluxUI hw-present: shared SDL_GL_CreateContext failed");
                    let _ = (sdl.make_current)(sdl.window, sdl.core_ctx);
                    return None;
                }
                // Detach window surface from main thread in SDL2 before making core_ctx surfaceless.
                let _ = (sdl.make_current)(sdl.window, ptr::null_mut());
                if (egl.make_current)(dpy, ptr::null_mut(), ptr::null_mut(), egl_ctx) != EGL_TRUE {
                    eprintln!("FluxUI hw-present: surfaceless eglMakeCurrent failed, using sync swap");
                    (sdl.delete_context)(pctx);
                    let _ = (sdl.make_current)(sdl.window, sdl.core_ctx);
                    let _ = (egl.make_current)(dpy, draw, read, egl_ctx);
                    return None;
                }
                (dpy, pctx)
            };

            let mailbox = Arc::new((Mutex::new(MailboxState::default()), Condvar::new(), Condvar::new()));
            let thread_mb = mailbox.clone();
            let dpy_s = SendPtr(display);
            let pctx_s = SendPtr(present_ctx);
            let win_s = SendPtr(sdl.window);
            let sdl_make_current = sdl.make_current;
            let sdl_swap_window = sdl.swap_window;
            let sdl_set_swap = sdl.set_swap_interval;

            let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
            let handle = std::thread::Builder::new()
                .name("flux-hw-present".into())
                .spawn(move || {
                    let (dpy_s, pctx_s, win_s) = (dpy_s, pctx_s, win_s);
                    let dpy = dpy_s.0;
                    let pctx = pctx_s.0;
                    let win = win_s.0;
                    let ok = unsafe { sdl_make_current(win, pctx) == 0 };
                    if !ok {
                        let _ = ready_tx.send(Err("present thread SDL_GL_MakeCurrent failed".into()));
                        return;
                    }
                    if let Some(si) = sdl_set_swap {
                        unsafe {
                            let _ = si(swap_interval);
                        }
                    }
                    let gles_res = unsafe {
                        Gles2Pipeline::new(
                            win_w,
                            win_h,
                            win_w,
                            win_h,
                            active_gles_major,
                            Some(gl_get_proc_address),
                        )
                    };
                    let mut gles = match gles_res {
                        Ok(g) => g,
                        Err(err) => {
                            unsafe {
                                let _ = (egl.make_current)(
                                    dpy,
                                    ptr::null_mut(),
                                    ptr::null_mut(),
                                    ptr::null_mut(),
                                );
                            }
                            let _ = ready_tx.send(Err(err));
                            return;
                        }
                    };
                    let _ = ready_tx.send(Ok(()));

                    let (lock, work_cv, done_cv) = &*thread_mb;
                    loop {
                        let (frame_opt, ov_opt, bez_opt) = {
                            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                            while !st.shutdown
                                && st.pending_frame.is_none()
                                && st.pending_overlay.is_none()
                                && st.pending_bezel.is_none()
                            {
                                st = work_cv.wait(st).unwrap_or_else(|e| e.into_inner());
                            }
                            if st.shutdown {
                                break;
                            }
                            let frame = st.pending_frame.take();
                            if let Some(ref f) = frame {
                                st.drawing_tex_id = Some(f.hw.tex_id);
                            }
                            (frame, st.pending_overlay.take(), st.pending_bezel.take())
                        };

                        if let Some(b) = bez_opt {
                            match b {
                                Some((px, w, h)) => {
                                    let _ = unsafe { gles.upload_bezel(&px, w, h) };
                                }
                                None => gles.clear_bezel(),
                            }
                        }
                        if let Some((px, w, h)) = ov_opt {
                            let _ = unsafe { gles.upload_overlay(&px, w, h) };
                        }

                        if let Some(f) = frame_opt {
                            let t0 = Instant::now();
                            unsafe {
                                if f.sync != 0 {
                                    let sync = f.sync as EglSyncKhr;
                                    if let Some(ws) = egl.wait_sync {
                                        ws(dpy, sync, 0);
                                    } else if let Some(cws) = egl.client_wait_sync {
                                        cws(dpy, sync, EGL_SYNC_FLUSH_COMMANDS_BIT_KHR, EGL_FOREVER_KHR);
                                    }
                                    (egl.destroy_sync)(dpy, sync);
                                }
                                if let Err(err) = gles.draw_external_game_frame(
                                    f.hw,
                                    f.aspect_ratio,
                                    f.aspect_mode,
                                    f.filter,
                                    f.draw_bezel,
                                    f.draw_overlay,
                                    f.color,
                                ) {
                                    eprintln!("FluxUI hw-present draw error: {err}");
                                }
                                if let Some(flush) = egl.gl_flush {
                                    flush();
                                }
                            }
                            let t1 = Instant::now();
                            // Release texture slot right after blit draw+flush so the CPU core
                            // overlaps its next frame's dynarec with eglSwapBuffers!
                            {
                                let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                                st.drawing_tex_id = None;
                                st.last_draw_us = t1.duration_since(t0).as_micros() as u64;
                                done_cv.notify_all();
                            }
                            // CRITICAL for SDL2 KMSDRM: call SDL_GL_SwapWindow (not raw eglSwapBuffers!)
                            // so SDL2 locks the GBM front buffer and queues drmModePageFlip()!
                            unsafe {
                                sdl_swap_window(win);
                            }
                            let t2 = Instant::now();
                            {
                                let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                                st.last_swap_us = t2.duration_since(t1).as_micros() as u64;
                                st.swapped_frames += 1;
                            }
                        }
                    }

                    if let Some(finish) = egl.gl_finish {
                        unsafe { finish() };
                    }
                    drop(gles);
                    unsafe {
                        let _ = sdl_make_current(win, ptr::null_mut());
                    }
                    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                    st.drawing_tex_id = None;
                    st.exited = true;
                    done_cv.notify_all();
                })
                .ok()?;

            match ready_rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(())) => {
                    eprintln!(
                        "FluxUI hw-present: shared SDL2 GL context async thread active (ES{active_gles_major}.0 swap_interval={swap_interval})"
                    );
                    Some(Self {
                        _egl_lib: egl_lib,
                        egl,
                        display: SendPtr(display),
                        core_ctx: SendPtr(sdl.core_ctx),
                        present_ctx: SendPtr(present_ctx),
                        sdl_window: SendPtr(sdl.window),
                        sdl_make_current: sdl.make_current,
                        sdl_delete_context: sdl.delete_context,
                        sdl_set_attr: sdl.set_attr,
                        mailbox,
                        handle: Some(handle),
                        submitted_frames: 0,
                    })
                }
                Ok(Err(err)) => {
                    eprintln!("FluxUI hw-present init failed ({err}), falling back to sync swap");
                    let _ = handle.join();
                    unsafe {
                        (sdl.delete_context)(present_ctx);
                        let _ = (sdl.make_current)(sdl.window, sdl.core_ctx);
                    }
                    None
                }
                Err(_) => {
                    eprintln!("FluxUI hw-present init timed out, falling back to sync swap");
                    let _ = handle.join();
                    unsafe {
                        (sdl.delete_context)(present_ctx);
                        let _ = (sdl.make_current)(sdl.window, sdl.core_ctx);
                    }
                    None
                }
            }
        }

        pub fn upload_overlay(&self, pixels: Vec<u32>, width: i32, height: i32) {
            let (lock, work_cv, _) = &*self.mailbox;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.pending_overlay = Some((pixels, width, height));
            work_cv.notify_one();
        }

        pub fn upload_bezel(&self, pixels: Vec<u32>, width: i32, height: i32) {
            let (lock, work_cv, _) = &*self.mailbox;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.pending_bezel = Some(Some((pixels, width, height)));
            work_cv.notify_one();
        }

        pub fn clear_bezel(&self) {
            let (lock, work_cv, _) = &*self.mailbox;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.pending_bezel = Some(None);
            work_cv.notify_one();
        }

        /// Wait briefly only if the Present thread is currently issuing the draw quad for
        /// `next_tex_id` (0.2 ms window), never blocking on `eglSwapBuffers` (5-15 ms).
        #[allow(clippy::too_many_arguments)]
        pub fn submit_frame(
            &mut self,
            hw: HwFrameInfo,
            aspect_ratio: f32,
            aspect_mode: AspectMode,
            filter: VideoFilter,
            draw_bezel: bool,
            draw_overlay: bool,
            color: DisplayColorUniforms,
        ) -> u64 {
            let t0 = Instant::now();
            let sync = unsafe {
                let s = (self.egl.create_sync)(self.display.0, EGL_SYNC_FENCE_KHR, ptr::null());
                if let Some(flush) = self.egl.gl_flush {
                    flush();
                }
                s as usize
            };
            let pkt = HwFramePacket {
                hw,
                aspect_ratio,
                aspect_mode,
                filter,
                draw_bezel,
                draw_overlay,
                color,
                sync,
            };
            let (lock, work_cv, done_cv) = &*self.mailbox;
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            // Ensure the present thread isn't actively issuing draw commands on this exact texture.
            while !st.exited && st.drawing_tex_id == Some(hw.tex_id) {
                st = done_cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            if let Some(old) = st.pending_frame.replace(pkt) {
                if old.sync != 0 {
                    unsafe {
                        (self.egl.destroy_sync)(self.display.0, old.sync as EglSyncKhr);
                    }
                }
            }
            self.submitted_frames += 1;
            work_cv.notify_one();
            t0.elapsed().as_micros() as u64
        }

        pub fn stats(&self) -> (u64, u64, u64) {
            let (lock, _, _) = &*self.mailbox;
            let st = lock.lock().unwrap_or_else(|e| e.into_inner());
            (st.swapped_frames, st.last_draw_us, st.last_swap_us)
        }

        pub fn finish(mut self) {
            self.stop_and_restore();
        }

        fn stop_and_restore(&mut self) {
            if let Some(handle) = self.handle.take() {
                {
                    let (lock, work_cv, _) = &*self.mailbox;
                    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                    st.shutdown = true;
                    if let Some(old) = st.pending_frame.take() {
                        if old.sync != 0 {
                            unsafe {
                                (self.egl.destroy_sync)(self.display.0, old.sync as EglSyncKhr);
                            }
                        }
                    }
                    work_cv.notify_all();
                }
                let _ = handle.join();
                unsafe {
                    if let Some(finish) = self.egl.gl_finish {
                        finish();
                    }
                    let _ = (self.sdl_make_current)(self.sdl_window.0, ptr::null_mut());
                    (self.sdl_delete_context)(self.present_ctx.0);
                    (self.sdl_set_attr)(SDL_GL_SHARE_WITH_CURRENT_CONTEXT, 0);
                    let _ = (self.sdl_make_current)(self.sdl_window.0, self.core_ctx.0);
                }
            }
        }
    }

    impl Drop for HwAsyncPresenter {
        fn drop(&mut self) {
            self.stop_and_restore();
        }
    }
}

#[cfg(unix)]
pub use unix_hw::{HwAsyncPresenter, SdlGlFns};

#[cfg(not(unix))]
pub struct HwAsyncPresenter;

#[cfg(not(unix))]
impl HwAsyncPresenter {
    pub fn try_start(
        _sdl_window: *mut std::ffi::c_void,
        _sdl_swap_window: unsafe extern "C" fn(*mut std::ffi::c_void),
        _win_w: i32,
        _win_h: i32,
        _active_gles_major: u32,
    ) -> Option<Self> {
        None
    }
    pub fn upload_overlay(&self, _pixels: Vec<u32>, _width: i32, _height: i32) {}
    pub fn upload_bezel(&self, _pixels: Vec<u32>, _width: i32, _height: i32) {}
    pub fn clear_bezel(&self) {}
    #[allow(clippy::too_many_arguments)]
    pub fn submit_frame(
        &mut self,
        _hw: flux_libretro::HwFrameInfo,
        _aspect_ratio: f32,
        _aspect_mode: flux_libretro::AspectMode,
        _filter: flux_libretro::VideoFilter,
        _draw_bezel: bool,
        _draw_overlay: bool,
        _color: crate::sdl2::DisplayColorUniforms,
    ) -> u64 {
        0
    }
    pub fn stats(&self) -> (u64, u64, u64) {
        (0, 0, 0)
    }
    pub fn finish(self) {}
}
