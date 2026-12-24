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
    type EglConfig = *mut c_void;
    type EglSyncKhr = *mut c_void;
    type EglBool = c_uint;

    const EGL_TRUE: EglBool = 1;
    const EGL_DRAW: c_int = 0x3059;
    const EGL_READ: c_int = 0x305A;
    const EGL_CONFIG_ID: c_int = 0x3028;
    const EGL_NONE: c_int = 0x3038;
    const EGL_CONTEXT_CLIENT_VERSION: c_int = 0x3098;
    const EGL_SYNC_FENCE_KHR: c_uint = 0x30F9;
    const EGL_SYNC_FLUSH_COMMANDS_BIT_KHR: c_int = 0x0001;
    const EGL_FOREVER_KHR: u64 = 50_000_000; // 50 ms bounded wait fallback

    type EglGetCurrentDisplayFn = unsafe extern "C" fn() -> EglDisplay;
    type EglGetCurrentSurfaceFn = unsafe extern "C" fn(c_int) -> EglSurface;
    type EglGetCurrentContextFn = unsafe extern "C" fn() -> EglContext;
    type EglQueryContextFn =
        unsafe extern "C" fn(EglDisplay, EglContext, c_int, *mut c_int) -> EglBool;
    type EglChooseConfigFn =
        unsafe extern "C" fn(EglDisplay, *const c_int, *mut EglConfig, c_int, *mut c_int) -> EglBool;
    type EglCreateContextFn =
        unsafe extern "C" fn(EglDisplay, EglConfig, EglContext, *const c_int) -> EglContext;
    type EglDestroyContextFn = unsafe extern "C" fn(EglDisplay, EglContext) -> EglBool;
    type EglMakeCurrentFn =
        unsafe extern "C" fn(EglDisplay, EglSurface, EglSurface, EglContext) -> EglBool;
    type EglSwapBuffersFn = unsafe extern "C" fn(EglDisplay, EglSurface) -> EglBool;
    type EglSwapIntervalFn = unsafe extern "C" fn(EglDisplay, c_int) -> EglBool;
    type EglGetProcAddressFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    type EglCreateSyncKhrFn =
        unsafe extern "C" fn(EglDisplay, c_uint, *const c_int) -> EglSyncKhr;
    type EglDestroySyncKhrFn = unsafe extern "C" fn(EglDisplay, EglSyncKhr) -> EglBool;
    type EglWaitSyncKhrFn = unsafe extern "C" fn(EglDisplay, EglSyncKhr, c_int) -> c_int;
    type EglClientWaitSyncKhrFn =
        unsafe extern "C" fn(EglDisplay, EglSyncKhr, c_int, u64) -> c_int;
    type GlFlushFn = unsafe extern "C" fn();

    #[derive(Clone, Copy)]
    struct EglFns {
        get_current_display: EglGetCurrentDisplayFn,
        get_current_surface: EglGetCurrentSurfaceFn,
        get_current_context: EglGetCurrentContextFn,
        query_context: EglQueryContextFn,
        choose_config: EglChooseConfigFn,
        create_context: EglCreateContextFn,
        destroy_context: EglDestroyContextFn,
        make_current: EglMakeCurrentFn,
        swap_buffers: EglSwapBuffersFn,
        swap_interval: Option<EglSwapIntervalFn>,
        create_sync: EglCreateSyncKhrFn,
        destroy_sync: EglDestroySyncKhrFn,
        wait_sync: Option<EglWaitSyncKhrFn>,
        client_wait_sync: Option<EglClientWaitSyncKhrFn>,
        gl_flush: Option<GlFlushFn>,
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
        draw_surf: SendPtr,
        read_surf: SendPtr,
        core_ctx: SendPtr,
        present_ctx: SendPtr,
        mailbox: Arc<(Mutex<MailboxState>, Condvar, Condvar)>,
        handle: Option<JoinHandle<()>>,
        submitted_frames: u64,
    }

    impl HwAsyncPresenter {
        /// Attempt to initialize a shared EGLContext async Present thread.
        /// Returns `None` cleanly (leaving the main EGL context intact) if disabled via
        /// `FLUXUI_HW_ASYNC_PRESENT=0` or if the platform EGL driver lacks surfaceless/sync support.
        pub fn try_start(
            win_w: i32,
            win_h: i32,
            active_gles_major: u32,
        ) -> Option<Self> {
            if std::env::var("FLUXUI_HW_ASYNC_PRESENT").as_deref() == Ok("0") {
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
                EglFns {
                    get_current_display: req!(b"eglGetCurrentDisplay\0", EglGetCurrentDisplayFn),
                    get_current_surface: req!(b"eglGetCurrentSurface\0", EglGetCurrentSurfaceFn),
                    get_current_context: req!(b"eglGetCurrentContext\0", EglGetCurrentContextFn),
                    query_context: req!(b"eglQueryContext\0", EglQueryContextFn),
                    choose_config: req!(b"eglChooseConfig\0", EglChooseConfigFn),
                    create_context: req!(b"eglCreateContext\0", EglCreateContextFn),
                    destroy_context: req!(b"eglDestroyContext\0", EglDestroyContextFn),
                    make_current: req!(b"eglMakeCurrent\0", EglMakeCurrentFn),
                    swap_buffers: req!(b"eglSwapBuffers\0", EglSwapBuffersFn),
                    swap_interval: egl_lib
                        .get::<EglSwapIntervalFn>(b"eglSwapInterval\0")
                        .ok()
                        .map(|s| *s),
                    create_sync,
                    destroy_sync,
                    wait_sync,
                    client_wait_sync,
                    gl_flush,
                }
            };

            let (display, draw_surf, read_surf, core_ctx, present_ctx) = unsafe {
                let dpy = (egl.get_current_display)();
                let draw = (egl.get_current_surface)(EGL_DRAW);
                let read = (egl.get_current_surface)(EGL_READ);
                let ctx = (egl.get_current_context)();
                if dpy.is_null() || draw.is_null() || ctx.is_null() {
                    eprintln!("FluxUI hw-present: missing active EGL display/surface/context");
                    return None;
                }
                let mut cfg_id: c_int = 0;
                if (egl.query_context)(dpy, ctx, EGL_CONFIG_ID, &mut cfg_id) != EGL_TRUE {
                    eprintln!("FluxUI hw-present: eglQueryContext(EGL_CONFIG_ID) failed");
                    return None;
                }
                let cfg_attrs = [EGL_CONFIG_ID, cfg_id, EGL_NONE];
                let mut cfg: EglConfig = ptr::null_mut();
                let mut num_cfg: c_int = 0;
                if (egl.choose_config)(dpy, cfg_attrs.as_ptr(), &mut cfg, 1, &mut num_cfg)
                    != EGL_TRUE
                    || num_cfg < 1
                {
                    eprintln!("FluxUI hw-present: eglChooseConfig failed for cfg_id={cfg_id}");
                    return None;
                }
                let ctx_attrs = [
                    EGL_CONTEXT_CLIENT_VERSION,
                    active_gles_major.max(2) as c_int,
                    EGL_NONE,
                ];
                let pctx = (egl.create_context)(dpy, cfg, ctx, ctx_attrs.as_ptr());
                if pctx.is_null() {
                    eprintln!("FluxUI hw-present: shared eglCreateContext failed");
                    return None;
                }
                // Release the window surface from the core context via EGL_KHR_surfaceless_context.
                if (egl.make_current)(dpy, ptr::null_mut(), ptr::null_mut(), ctx) != EGL_TRUE {
                    eprintln!("FluxUI hw-present: surfaceless eglMakeCurrent failed, using sync swap");
                    (egl.destroy_context)(dpy, pctx);
                    let _ = (egl.make_current)(dpy, draw, read, ctx);
                    return None;
                }
                (dpy, draw, read, ctx, pctx)
            };

            let mailbox = Arc::new((Mutex::new(MailboxState::default()), Condvar::new(), Condvar::new()));
            let thread_mb = mailbox.clone();
            let dpy_s = SendPtr(display);
            let draw_s = SendPtr(draw_surf);
            let read_s = SendPtr(read_surf);
            let pctx_s = SendPtr(present_ctx);

            let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
            let handle = std::thread::Builder::new()
                .name("flux-hw-present".into())
                .spawn(move || {
                    let (dpy_s, draw_s, read_s, pctx_s) = (dpy_s, draw_s, read_s, pctx_s);
                    let dpy = dpy_s.0;
                    let draw = draw_s.0;
                    let read = read_s.0;
                    let pctx = pctx_s.0;
                    let ok = unsafe { (egl.make_current)(dpy, draw, read, pctx) == EGL_TRUE };
                    if !ok {
                        let _ = ready_tx.send(Err("present thread eglMakeCurrent failed".into()));
                        return;
                    }
                    if let Some(si) = egl.swap_interval {
                        unsafe {
                            let _ = si(dpy, swap_interval);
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
                            unsafe {
                                let _ = (egl.swap_buffers)(dpy, draw);
                            }
                            let t2 = Instant::now();
                            {
                                let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                                st.last_swap_us = t2.duration_since(t1).as_micros() as u64;
                                st.swapped_frames += 1;
                            }
                        }
                    }

                    drop(gles);
                    unsafe {
                        let _ = (egl.make_current)(
                            dpy,
                            ptr::null_mut(),
                            ptr::null_mut(),
                            ptr::null_mut(),
                        );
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
                        "FluxUI hw-present: shared EGLContext async thread active (ES{active_gles_major}.0 swap_interval={swap_interval})"
                    );
                    Some(Self {
                        _egl_lib: egl_lib,
                        egl,
                        display: SendPtr(display),
                        draw_surf: SendPtr(draw_surf),
                        read_surf: SendPtr(read_surf),
                        core_ctx: SendPtr(core_ctx),
                        present_ctx: SendPtr(present_ctx),
                        mailbox,
                        handle: Some(handle),
                        submitted_frames: 0,
                    })
                }
                Ok(Err(err)) => {
                    eprintln!("FluxUI hw-present init failed ({err}), falling back to sync swap");
                    let _ = handle.join();
                    unsafe {
                        (egl.destroy_context)(display, present_ctx);
                        let _ = (egl.make_current)(display, draw_surf, read_surf, core_ctx);
                    }
                    None
                }
                Err(_) => {
                    eprintln!("FluxUI hw-present init timed out, falling back to sync swap");
                    let _ = handle.join();
                    unsafe {
                        (egl.destroy_context)(display, present_ctx);
                        let _ = (egl.make_current)(display, draw_surf, read_surf, core_ctx);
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
                    (self.egl.destroy_context)(self.display.0, self.present_ctx.0);
                    let _ = (self.egl.make_current)(
                        self.display.0,
                        self.draw_surf.0,
                        self.read_surf.0,
                        self.core_ctx.0,
                    );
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
pub use unix_hw::HwAsyncPresenter;

#[cfg(not(unix))]
pub struct HwAsyncPresenter;

#[cfg(not(unix))]
impl HwAsyncPresenter {
    pub fn try_start(_win_w: i32, _win_h: i32, _active_gles_major: u32) -> Option<Self> {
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
