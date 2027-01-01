//! Minimal libretro C ABI definitions (zero C headers, `libloading` runtime symbols).

#![allow(dead_code)]

use libc::{c_char, c_uint, c_void};

pub const RETRO_API_VERSION: c_uint = 1;

// Pixel formats
pub const RETRO_PIXEL_FORMAT_0RGB1555: u32 = 0;
pub const RETRO_PIXEL_FORMAT_XRGB8888: u32 = 1;
pub const RETRO_PIXEL_FORMAT_RGB565: u32 = 2;

// Hardware rendering sentinel & context types (libretro.h)
pub const RETRO_HW_FRAME_BUFFER_VALID: *const c_void = (-1isize) as *const c_void;

pub const RETRO_HW_CONTEXT_NONE: c_uint = 0;
pub const RETRO_HW_CONTEXT_OPENGL: c_uint = 1;
pub const RETRO_HW_CONTEXT_OPENGLES2: c_uint = 2;
pub const RETRO_HW_CONTEXT_OPENGL_CORE: c_uint = 3;
pub const RETRO_HW_CONTEXT_OPENGLES3: c_uint = 4;
pub const RETRO_HW_CONTEXT_OPENGLES_VERSION: c_uint = 5;
pub const RETRO_HW_CONTEXT_VULKAN: c_uint = 6;
pub const RETRO_HW_CONTEXT_D3D11: c_uint = 7;
pub const RETRO_HW_CONTEXT_D3D10: c_uint = 8;
pub const RETRO_HW_CONTEXT_D3D12: c_uint = 9;
pub const RETRO_HW_CONTEXT_D3D9: c_uint = 10;

// Device types
pub const RETRO_DEVICE_NONE: c_uint = 0;
pub const RETRO_DEVICE_JOYPAD: c_uint = 1;
pub const RETRO_DEVICE_ANALOG: c_uint = 5;
pub const RETRO_DEVICE_MASK: c_uint = 0xFF;

// Joypad button IDs
pub const RETRO_DEVICE_ID_JOYPAD_B: c_uint = 0;
pub const RETRO_DEVICE_ID_JOYPAD_Y: c_uint = 1;
pub const RETRO_DEVICE_ID_JOYPAD_SELECT: c_uint = 2;
pub const RETRO_DEVICE_ID_JOYPAD_START: c_uint = 3;
pub const RETRO_DEVICE_ID_JOYPAD_UP: c_uint = 4;
pub const RETRO_DEVICE_ID_JOYPAD_DOWN: c_uint = 5;
pub const RETRO_DEVICE_ID_JOYPAD_LEFT: c_uint = 6;
pub const RETRO_DEVICE_ID_JOYPAD_RIGHT: c_uint = 7;
pub const RETRO_DEVICE_ID_JOYPAD_A: c_uint = 8;
pub const RETRO_DEVICE_ID_JOYPAD_X: c_uint = 9;
pub const RETRO_DEVICE_ID_JOYPAD_L: c_uint = 10;
pub const RETRO_DEVICE_ID_JOYPAD_R: c_uint = 11;
pub const RETRO_DEVICE_ID_JOYPAD_L2: c_uint = 12;
pub const RETRO_DEVICE_ID_JOYPAD_R2: c_uint = 13;
pub const RETRO_DEVICE_ID_JOYPAD_L3: c_uint = 14;
pub const RETRO_DEVICE_ID_JOYPAD_R3: c_uint = 15;

// Analog stick indices and axis IDs
pub const RETRO_DEVICE_INDEX_ANALOG_LEFT: c_uint = 0;
pub const RETRO_DEVICE_INDEX_ANALOG_RIGHT: c_uint = 1;
pub const RETRO_DEVICE_INDEX_ANALOG_BUTTON: c_uint = 2;
pub const RETRO_DEVICE_ID_ANALOG_X: c_uint = 0;
pub const RETRO_DEVICE_ID_ANALOG_Y: c_uint = 1;

// Memory regions
pub const RETRO_MEMORY_SAVE_RAM: c_uint = 0;
pub const RETRO_MEMORY_RTC: c_uint = 1;

// Environment command flags & common IDs
pub const RETRO_ENVIRONMENT_EXPERIMENTAL: c_uint = 0x10000;
pub const RETRO_ENVIRONMENT_SET_ROTATION: c_uint = 1;
pub const RETRO_ENVIRONMENT_GET_OVERSCAN: c_uint = 2;
pub const RETRO_ENVIRONMENT_GET_CAN_DUPE: c_uint = 3;
pub const RETRO_ENVIRONMENT_SET_MESSAGE: c_uint = 6;
pub const RETRO_ENVIRONMENT_SHUTDOWN: c_uint = 7;
pub const RETRO_ENVIRONMENT_SET_PERFORMANCE_LEVEL: c_uint = 8;
pub const RETRO_ENVIRONMENT_GET_SYSTEM_DIRECTORY: c_uint = 9;
pub const RETRO_ENVIRONMENT_SET_PIXEL_FORMAT: c_uint = 10;
pub const RETRO_ENVIRONMENT_SET_INPUT_DESCRIPTORS: c_uint = 11;
pub const RETRO_ENVIRONMENT_SET_KEYBOARD_CALLBACK: c_uint = 12;
pub const RETRO_ENVIRONMENT_SET_DISK_CONTROL_INTERFACE: c_uint = 13;
pub const RETRO_ENVIRONMENT_SET_HW_RENDER: c_uint = 14;
pub const RETRO_ENVIRONMENT_GET_VARIABLE: c_uint = 15;
pub const RETRO_ENVIRONMENT_SET_VARIABLES: c_uint = 16;
pub const RETRO_ENVIRONMENT_GET_VARIABLE_UPDATE: c_uint = 17;
pub const RETRO_ENVIRONMENT_SET_SUPPORT_NO_GAME: c_uint = 18;
pub const RETRO_ENVIRONMENT_GET_LIBRETRO_PATH: c_uint = 19;
pub const RETRO_ENVIRONMENT_SET_FRAME_TIME_CALLBACK: c_uint = 21;
pub const RETRO_ENVIRONMENT_SET_AUDIO_CALLBACK: c_uint = 22;
pub const RETRO_ENVIRONMENT_GET_RUMBLE_INTERFACE: c_uint = 23;
pub const RETRO_ENVIRONMENT_GET_INPUT_DEVICE_CAPABILITIES: c_uint = 24;
pub const RETRO_ENVIRONMENT_GET_LOG_INTERFACE: c_uint = 27;
pub const RETRO_ENVIRONMENT_GET_PERF_INTERFACE: c_uint = 28;
pub const RETRO_ENVIRONMENT_GET_CORE_ASSETS_DIRECTORY: c_uint = 30;
pub const RETRO_ENVIRONMENT_GET_SAVE_DIRECTORY: c_uint = 31;
pub const RETRO_ENVIRONMENT_SET_SYSTEM_AV_INFO: c_uint = 32;
pub const RETRO_ENVIRONMENT_SET_CONTROLLER_INFO: c_uint = 35;
pub const RETRO_ENVIRONMENT_SET_GEOMETRY: c_uint = 37;
pub const RETRO_ENVIRONMENT_GET_LANGUAGE: c_uint = 39;
pub const RETRO_ENVIRONMENT_SET_SERIALIZATION_QUIRKS: c_uint = 44;
pub const RETRO_ENVIRONMENT_GET_INPUT_BITMASKS: c_uint = 51;
pub const RETRO_ENVIRONMENT_GET_CORE_OPTIONS_VERSION: c_uint = 52;
pub const RETRO_ENVIRONMENT_SET_CORE_OPTIONS: c_uint = 53;
pub const RETRO_ENVIRONMENT_SET_CORE_OPTIONS_INTL: c_uint = 54;
pub const RETRO_ENVIRONMENT_SET_CORE_OPTIONS_DISPLAY: c_uint = 55;
pub const RETRO_ENVIRONMENT_GET_PREFERRED_HW_RENDER: c_uint = 56;
pub const RETRO_ENVIRONMENT_SET_DISK_CONTROL_EXT_INTERFACE: c_uint = 58;
pub const RETRO_ENVIRONMENT_SET_AUDIO_BUFFER_STATUS_CALLBACK: c_uint = 62;
pub const RETRO_ENVIRONMENT_SET_MINIMUM_AUDIO_LATENCY: c_uint = 63;
pub const RETRO_ENVIRONMENT_SET_CONTENT_INFO_OVERRIDE: c_uint = 65;
pub const RETRO_ENVIRONMENT_GET_GAME_INFO_EXT: c_uint = 66;
pub const RETRO_ENVIRONMENT_SET_CORE_OPTIONS_V2: c_uint = 67;
pub const RETRO_ENVIRONMENT_SET_CORE_OPTIONS_V2_INTL: c_uint = 68;
pub const RETRO_ENVIRONMENT_SET_NETPACKET_INTERFACE: c_uint = 78;
pub const RETRO_ENVIRONMENT_SET_MEMORY_MAPS: c_uint = RETRO_ENVIRONMENT_EXPERIMENTAL | 36;
pub const RETRO_ENVIRONMENT_GET_USERNAME: c_uint = 38;
pub const RETRO_ENVIRONMENT_SET_SUPPORT_ACHIEVEMENTS: c_uint = RETRO_ENVIRONMENT_EXPERIMENTAL | 42;
pub const RETRO_ENVIRONMENT_SET_HW_SHARED_CONTEXT: c_uint = RETRO_ENVIRONMENT_EXPERIMENTAL | 44;
pub const RETRO_ENVIRONMENT_GET_VFS_INTERFACE: c_uint = RETRO_ENVIRONMENT_EXPERIMENTAL | 45;
pub const RETRO_ENVIRONMENT_GET_AUDIO_VIDEO_ENABLE: c_uint = RETRO_ENVIRONMENT_EXPERIMENTAL | 47;
pub const RETRO_ENVIRONMENT_GET_FASTFORWARDING: c_uint = RETRO_ENVIRONMENT_EXPERIMENTAL | 49;

// Netpacket flags & broadcast sentinel (libretro.h)
pub const RETRO_NETPACKET_UNRELIABLE: c_uint = 0;
pub const RETRO_NETPACKET_RELIABLE: c_uint = 1 << 0;
pub const RETRO_NETPACKET_UNSEQUENCED: c_uint = 1 << 1;
pub const RETRO_NETPACKET_FLUSH_HINT: c_uint = 1 << 2;
pub const RETRO_NETPACKET_BROADCAST: u16 = 0xFFFF;

pub const RETRO_LANGUAGE_ENGLISH: c_uint = 0;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RetroSystemInfo {
    pub library_name: *const c_char,
    pub library_version: *const c_char,
    pub valid_extensions: *const c_char,
    pub need_fullpath: bool,
    pub block_extract: bool,
}

impl Default for RetroSystemInfo {
    fn default() -> Self {
        Self {
            library_name: std::ptr::null(),
            library_version: std::ptr::null(),
            valid_extensions: std::ptr::null(),
            need_fullpath: false,
            block_extract: false,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RetroSystemContentInfoOverride {
    pub extensions: *const c_char,
    pub need_fullpath: bool,
    pub persistent_data: bool,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RetroGameInfoExt {
    pub full_path: *const c_char,
    pub archive_path: *const c_char,
    pub archive_file: *const c_char,
    pub dir: *const c_char,
    pub name: *const c_char,
    pub ext: *const c_char,
    pub meta: *const c_char,
    pub data: *const c_void,
    pub size: usize,
    pub file_in_archive: bool,
    pub persistent_data: bool,
}

impl Default for RetroGameInfoExt {
    fn default() -> Self {
        Self {
            full_path: std::ptr::null(),
            archive_path: std::ptr::null(),
            archive_file: std::ptr::null(),
            dir: std::ptr::null(),
            name: std::ptr::null(),
            ext: std::ptr::null(),
            meta: std::ptr::null(),
            data: std::ptr::null(),
            size: 0,
            file_in_archive: false,
            persistent_data: false,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct RetroGameGeometry {
    pub base_width: c_uint,
    pub base_height: c_uint,
    pub max_width: c_uint,
    pub max_height: c_uint,
    pub aspect_ratio: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct RetroSystemTiming {
    pub fps: f64,
    pub sample_rate: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct RetroSystemAvInfo {
    pub geometry: RetroGameGeometry,
    pub timing: RetroSystemTiming,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RetroGameInfo {
    pub path: *const c_char,
    pub data: *const c_void,
    pub size: usize,
    pub meta: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RetroVariable {
    pub key: *const c_char,
    pub value: *const c_char,
}

pub type RetroLogPrintfFn = unsafe extern "C" fn(level: c_uint, fmt: *const c_char);

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RetroLogCallback {
    pub log: Option<RetroLogPrintfFn>,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RetroMessage {
    pub msg: *const c_char,
    pub frames: c_uint,
}

pub type RetroFrameTimeCallbackFn = unsafe extern "C" fn(usec: i64);

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RetroFrameTimeCallback {
    pub callback: Option<RetroFrameTimeCallbackFn>,
    pub reference: i64,
}

pub type RetroAudioCallbackFn = unsafe extern "C" fn();
pub type RetroAudioSetStateCallbackFn = unsafe extern "C" fn(enabled: bool);

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RetroAudioCallback {
    pub callback: Option<RetroAudioCallbackFn>,
    pub set_state: Option<RetroAudioSetStateCallbackFn>,
}

// Hardware rendering callbacks (`RETRO_ENVIRONMENT_SET_HW_RENDER`)
pub type RetroHwContextResetFn = unsafe extern "C" fn();
pub type RetroHwGetCurrentFramebufferFn = unsafe extern "C" fn() -> usize;
pub type RetroHwGetProcAddressFn = unsafe extern "C" fn(sym: *const c_char) -> *const c_void;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RetroHwRenderCallback {
    pub context_type: c_uint,
    pub context_reset: Option<RetroHwContextResetFn>,
    pub get_current_framebuffer: Option<RetroHwGetCurrentFramebufferFn>,
    pub get_proc_address: Option<RetroHwGetProcAddressFn>,
    pub depth: bool,
    pub stencil: bool,
    pub bottom_left_origin: bool,
    pub version_major: c_uint,
    pub version_minor: c_uint,
    pub cache_context: bool,
    pub context_destroy: Option<RetroHwContextResetFn>,
    pub debug_context: bool,
}

impl Default for RetroHwRenderCallback {
    fn default() -> Self {
        Self {
            context_type: RETRO_HW_CONTEXT_NONE,
            context_reset: None,
            get_current_framebuffer: None,
            get_proc_address: None,
            depth: false,
            stencil: false,
            bottom_left_origin: false,
            version_major: 0,
            version_minor: 0,
            cache_context: false,
            context_destroy: None,
            debug_context: false,
        }
    }
}

// Host callbacks registered with the core
pub type RetroEnvironmentFn = unsafe extern "C" fn(cmd: c_uint, data: *mut c_void) -> bool;
pub type RetroVideoRefreshFn =
    unsafe extern "C" fn(data: *const c_void, width: c_uint, height: c_uint, pitch: usize);
pub type RetroAudioSampleFn = unsafe extern "C" fn(left: i16, right: i16);
pub type RetroAudioSampleBatchFn = unsafe extern "C" fn(data: *const i16, frames: usize) -> usize;
pub type RetroInputPollFn = unsafe extern "C" fn();
pub type RetroInputStateFn =
    unsafe extern "C" fn(port: c_uint, device: c_uint, index: c_uint, id: c_uint) -> i16;

// Core exported functions
pub type RetroInitFn = unsafe extern "C" fn();
pub type RetroDeinitFn = unsafe extern "C" fn();
pub type RetroApiVersionFn = unsafe extern "C" fn() -> c_uint;
pub type RetroGetSystemInfoFn = unsafe extern "C" fn(info: *mut RetroSystemInfo);
pub type RetroGetSystemAvInfoFn = unsafe extern "C" fn(info: *mut RetroSystemAvInfo);
pub type RetroSetEnvironmentFn = unsafe extern "C" fn(cb: RetroEnvironmentFn);
pub type RetroSetVideoRefreshFn = unsafe extern "C" fn(cb: RetroVideoRefreshFn);
pub type RetroSetAudioSampleFn = unsafe extern "C" fn(cb: RetroAudioSampleFn);
pub type RetroSetAudioSampleBatchFn = unsafe extern "C" fn(cb: RetroAudioSampleBatchFn);
pub type RetroSetInputPollFn = unsafe extern "C" fn(cb: RetroInputPollFn);
pub type RetroSetInputStateFn = unsafe extern "C" fn(cb: RetroInputStateFn);
pub type RetroSetControllerPortDeviceFn = unsafe extern "C" fn(port: c_uint, device: c_uint);
pub type RetroResetFn = unsafe extern "C" fn();
pub type RetroRunFn = unsafe extern "C" fn();
pub type RetroSerializeSizeFn = unsafe extern "C" fn() -> usize;
pub type RetroSerializeFn = unsafe extern "C" fn(data: *mut c_void, size: usize) -> bool;
pub type RetroUnserializeFn = unsafe extern "C" fn(data: *const c_void, size: usize) -> bool;
pub type RetroLoadGameFn = unsafe extern "C" fn(game: *const RetroGameInfo) -> bool;
pub type RetroUnloadGameFn = unsafe extern "C" fn();
pub type RetroGetMemoryDataFn = unsafe extern "C" fn(id: c_uint) -> *mut c_void;
pub type RetroGetMemorySizeFn = unsafe extern "C" fn(id: c_uint) -> usize;
pub type RetroCheatResetFn = unsafe extern "C" fn();
pub type RetroCheatSetFn = unsafe extern "C" fn(index: c_uint, enabled: bool, code: *const c_char);

// Netpacket interface (GBA link cable / gpSP / mGBA)
pub type RetroNetpacketSendFn =
    unsafe extern "C" fn(flags: c_uint, buf: *const c_void, len: usize, client_id: u16);
pub type RetroNetpacketPollReceiveFn = unsafe extern "C" fn();

pub type RetroNetpacketStartFn = unsafe extern "C" fn(
    client_id: u16,
    send_fn: RetroNetpacketSendFn,
    poll_receive_fn: RetroNetpacketPollReceiveFn,
);
pub type RetroNetpacketReceiveFn =
    unsafe extern "C" fn(buf: *const c_void, len: usize, client_id: u16);
pub type RetroNetpacketStopFn = unsafe extern "C" fn();
pub type RetroNetpacketPollFn = unsafe extern "C" fn();
pub type RetroNetpacketConnectedFn = unsafe extern "C" fn(client_id: u16) -> bool;
pub type RetroNetpacketDisconnectedFn = unsafe extern "C" fn(client_id: u16);

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RetroNetpacketCallback {
    pub start: Option<RetroNetpacketStartFn>,
    pub receive: Option<RetroNetpacketReceiveFn>,
    pub stop: Option<RetroNetpacketStopFn>,
    pub poll: Option<RetroNetpacketPollFn>,
    pub connected: Option<RetroNetpacketConnectedFn>,
    pub disconnected: Option<RetroNetpacketDisconnectedFn>,
    pub protocol_version: *const c_char,
}

impl Default for RetroNetpacketCallback {
    fn default() -> Self {
        Self {
            start: None,
            receive: None,
            stop: None,
            poll: None,
            connected: None,
            disconnected: None,
            protocol_version: std::ptr::null(),
        }
    }
}

pub type RetroSetEjectStateT = unsafe extern "C" fn(ejected: bool) -> bool;
pub type RetroGetEjectStateT = unsafe extern "C" fn() -> bool;
pub type RetroGetImageIndexT = unsafe extern "C" fn() -> c_uint;
pub type RetroSetImageIndexT = unsafe extern "C" fn(index: c_uint) -> bool;
pub type RetroGetNumImagesT = unsafe extern "C" fn() -> c_uint;
pub type RetroReplaceImageIndexT =
    unsafe extern "C" fn(index: c_uint, info: *const RetroGameInfo) -> bool;
pub type RetroAddImageIndexT = unsafe extern "C" fn() -> bool;
pub type RetroSetInitialImageT = unsafe extern "C" fn(index: c_uint, path: *const c_char) -> bool;
pub type RetroGetImagePathT =
    unsafe extern "C" fn(index: c_uint, path: *mut c_char, len: usize) -> bool;
pub type RetroGetImageLabelT =
    unsafe extern "C" fn(index: c_uint, label: *mut c_char, len: usize) -> bool;

/// `struct retro_disk_control_callback` (v0, env 13).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RetroDiskControlCallback {
    pub set_eject_state: Option<RetroSetEjectStateT>,
    pub get_eject_state: Option<RetroGetEjectStateT>,
    pub get_image_index: Option<RetroGetImageIndexT>,
    pub set_image_index: Option<RetroSetImageIndexT>,
    pub get_num_images: Option<RetroGetNumImagesT>,
    pub replace_image_index: Option<RetroReplaceImageIndexT>,
    pub add_image_index: Option<RetroAddImageIndexT>,
}

/// `struct retro_disk_control_ext_callback` (v1, env 58).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RetroDiskControlExtCallback {
    pub set_eject_state: Option<RetroSetEjectStateT>,
    pub get_eject_state: Option<RetroGetEjectStateT>,
    pub get_image_index: Option<RetroGetImageIndexT>,
    pub set_image_index: Option<RetroSetImageIndexT>,
    pub get_num_images: Option<RetroGetNumImagesT>,
    pub replace_image_index: Option<RetroReplaceImageIndexT>,
    pub add_image_index: Option<RetroAddImageIndexT>,
    pub set_initial_image: Option<RetroSetInitialImageT>,
    pub get_image_path: Option<RetroGetImagePathT>,
    pub get_image_label: Option<RetroGetImageLabelT>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hw_render_callback_abi_defaults_and_sentinel() {
        let cb = RetroHwRenderCallback::default();
        assert_eq!(cb.context_type, RETRO_HW_CONTEXT_NONE);
        assert!(cb.context_reset.is_none());
        assert!(cb.get_current_framebuffer.is_none());
        assert!(cb.get_proc_address.is_none());
        assert!(!cb.depth);
        assert!(!cb.stencil);
        assert!(!cb.bottom_left_origin);
        assert_eq!(cb.version_major, 0);
        assert_eq!(cb.version_minor, 0);
        assert!(!cb.cache_context);
        assert!(cb.context_destroy.is_none());
        assert!(!cb.debug_context);

        assert!(!RETRO_HW_FRAME_BUFFER_VALID.is_null());
        assert_eq!(RETRO_HW_FRAME_BUFFER_VALID as isize, -1);
        assert_eq!(RETRO_HW_CONTEXT_OPENGLES2, 2);
        assert_eq!(RETRO_HW_CONTEXT_OPENGLES3, 4);
        assert_eq!(RETRO_HW_CONTEXT_OPENGLES_VERSION, 5);
    }
}
