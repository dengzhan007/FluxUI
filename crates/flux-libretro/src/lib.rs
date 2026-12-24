//! In-process libretro core host for FluxUI (zero C headers, runtime `dlopen`).

pub mod audio;
pub mod cheats;
pub mod core;
pub mod ffi;
pub mod netplay;
pub mod rewind;
pub mod video;

pub use audio::{LinearResampler, TARGET_AUDIO_RATE};
pub use cheats::{
    CheatEntry, CheatSet, STOCK_CHEAT_DB_ROOT, default_cheats_dir, default_stock_cheats_dir,
    find_cheat_file, find_stock_cheat_file, load_merged_cheats, stock_cheat_subdirs,
    user_cheat_save_path,
};
pub use core::{
    DEFAULT_CORE_SEARCH_DIRS, HwFrameInfo, HwRenderHost, JoypadState, LibretroCore, LoadError,
    TF_CORES_DIR, hw_context_supported, resolve_core_path, resolve_core_path_in,
};
pub use netplay::{
    BEACON_INTERVAL, BEACON_TIMEOUT, DEFAULT_DISCOVERY_PORT, DEFAULT_GRACE_WINDOW,
    DEFAULT_INPUT_DELAY, DEFAULT_TCP_PORT, DiscoveredRoom, HostConfig, JoinConfig, JoypadWire,
    MAX_NETPLAY_FRAME_BYTES, MAX_PLAYERS, NETPLAY_PROTOCOL_VERSION, NetplayClient,
    NetplayGuardrails, NetplayHost, NetplayManager, NetplayMode, NetplayState, NetplayStatus,
    RoomBeacon, RoomDiscovery, SeatInfo, WireMessage, compress_state_lz4, decompress_state_lz4,
    fnv1a_64, normalize_core_name, normalize_sha256,
};
pub use rewind::{
    MAX_REWIND_STATE_BYTES, REWIND_SAMPLE_INTERVAL_FRAMES, RewindBuffer, RewindCircuitBreak,
    RewindThread,
};
pub use video::{
    AspectMode, BezelHole, FrameBlend, LcdResponse, PixelFormat, VideoFilter, ViewportAlign, blit_to_canvas,
    blit_to_canvas_filtered, compute_dest_rect, compute_dest_rect_with_align,
    convert_slice_to_argb8888, detect_bezel_transparent_hole, rgb565_to_argb8888,
    set_active_bezel_hole, set_viewport_align_override, xrgb1555_to_argb8888,
    xrgb8888_to_argb8888,
};
