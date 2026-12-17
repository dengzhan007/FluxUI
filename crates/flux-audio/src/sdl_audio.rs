//! Runtime-loaded SDL2 audio backend (`libSDL2-2.0.so.0` via `libloading`, zero C headers).

#[cfg(unix)]
mod unix_impl {
    use crate::MixerState;
    use crate::sfx::SAMPLE_RATE;
    use libc::{c_char, c_int, c_void};
    use libloading::Library;
    use std::ptr;
    use std::sync::{Arc, Mutex};

    const SDL_INIT_AUDIO: u32 = 0x0000_0010;
    const AUDIO_S16LSB: u16 = 0x8010;

    type SdlAudioCallback = unsafe extern "C" fn(*mut c_void, *mut u8, c_int);

    #[repr(C)]
    struct SdlAudioSpec {
        freq: c_int,
        format: u16,
        channels: u8,
        silence: u8,
        samples: u16,
        padding: u16,
        size: u32,
        callback: Option<SdlAudioCallback>,
        userdata: *mut c_void,
    }

    pub struct SdlAudioBackend {
        sdl: Library,
        device_id: u32,
        userdata_ptr: *mut Arc<Mutex<MixerState>>,
    }

    unsafe impl Send for SdlAudioBackend {}

    impl SdlAudioBackend {
        pub fn open(mixer: Arc<Mutex<MixerState>>) -> Option<Self> {
            let sdl = unsafe {
                Library::new("libSDL2-2.0.so.0")
                    .or_else(|_| Library::new("libSDL2-2.0.so"))
                    .ok()?
            };

            unsafe {
                type InitSubFn = unsafe extern "C" fn(u32) -> c_int;
                type OpenDevFn = unsafe extern "C" fn(
                    *const c_char,
                    c_int,
                    *const SdlAudioSpec,
                    *mut SdlAudioSpec,
                    c_int,
                ) -> u32;
                type PauseDevFn = unsafe extern "C" fn(u32, c_int);
                type QuitSubFn = unsafe extern "C" fn(u32);

                let init_sub = sdl.get::<InitSubFn>(b"SDL_InitSubSystem\0").ok()?;
                if init_sub(SDL_INIT_AUDIO) != 0 {
                    return None;
                }

                let userdata_ptr = Box::into_raw(Box::new(mixer));
                let desired = SdlAudioSpec {
                    freq: SAMPLE_RATE as c_int,
                    format: AUDIO_S16LSB,
                    channels: 2,
                    silence: 0,
                    samples: 1024,
                    padding: 0,
                    size: 0,
                    callback: Some(audio_callback),
                    userdata: userdata_ptr as *mut c_void,
                };
                let mut obtained = std::mem::zeroed::<SdlAudioSpec>();

                let open_dev = match sdl.get::<OpenDevFn>(b"SDL_OpenAudioDevice\0") {
                    Ok(f) => f,
                    Err(_) => {
                        let _ = Box::from_raw(userdata_ptr);
                        if let Ok(quit_sub) = sdl.get::<QuitSubFn>(b"SDL_QuitSubSystem\0") {
                            quit_sub(SDL_INIT_AUDIO);
                        }
                        return None;
                    }
                };

                let device_id = open_dev(ptr::null(), 0, &desired, &mut obtained, 0);
                if device_id == 0 {
                    let _ = Box::from_raw(userdata_ptr);
                    if let Ok(quit_sub) = sdl.get::<QuitSubFn>(b"SDL_QuitSubSystem\0") {
                        quit_sub(SDL_INIT_AUDIO);
                    }
                    return None;
                }

                if let Ok(pause_dev) = sdl.get::<PauseDevFn>(b"SDL_PauseAudioDevice\0") {
                    pause_dev(device_id, 0);
                }

                Some(Self {
                    sdl,
                    device_id,
                    userdata_ptr,
                })
            }
        }
    }

    impl Drop for SdlAudioBackend {
        fn drop(&mut self) {
            unsafe {
                type PauseDevFn = unsafe extern "C" fn(u32, c_int);
                type CloseDevFn = unsafe extern "C" fn(u32);
                type QuitSubFn = unsafe extern "C" fn(u32);

                if let Ok(pause_dev) = self.sdl.get::<PauseDevFn>(b"SDL_PauseAudioDevice\0") {
                    pause_dev(self.device_id, 1);
                }
                if let Ok(close_dev) = self.sdl.get::<CloseDevFn>(b"SDL_CloseAudioDevice\0") {
                    close_dev(self.device_id);
                }
                if let Ok(quit_sub) = self.sdl.get::<QuitSubFn>(b"SDL_QuitSubSystem\0") {
                    quit_sub(SDL_INIT_AUDIO);
                }
                if !self.userdata_ptr.is_null() {
                    let _ = Box::from_raw(self.userdata_ptr);
                    self.userdata_ptr = ptr::null_mut();
                }
            }
        }
    }

    unsafe extern "C" fn audio_callback(userdata: *mut c_void, stream: *mut u8, len: c_int) {
        if userdata.is_null() || stream.is_null() || len <= 0 {
            return;
        }
        let byte_len = len as usize;
        let out_bytes = std::slice::from_raw_parts_mut(stream, byte_len);
        out_bytes.fill(0);

        let mixer = &*(userdata as *const Arc<Mutex<MixerState>>);
        let sample_count = byte_len / 2;
        if let Ok(mut guard) = mixer.try_lock() {
            let mut tmp = [0i16; 4096];
            let mut offset = 0usize;
            while offset < sample_count {
                let chunk = (sample_count - offset).min(tmp.len());
                guard.render_interleaved_s16(&mut tmp[..chunk]);
                for (i, &s) in tmp[..chunk].iter().enumerate() {
                    let bytes = s.to_le_bytes();
                    let idx = (offset + i) * 2;
                    out_bytes[idx] = bytes[0];
                    out_bytes[idx + 1] = bytes[1];
                }
                offset += chunk;
            }
        }
    }
}

#[cfg(unix)]
pub use unix_impl::SdlAudioBackend;

#[cfg(not(unix))]
pub struct SdlAudioBackend;

#[cfg(not(unix))]
impl SdlAudioBackend {
    pub fn open(_mixer: std::sync::Arc<std::sync::Mutex<crate::MixerState>>) -> Option<Self> {
        None
    }
}
