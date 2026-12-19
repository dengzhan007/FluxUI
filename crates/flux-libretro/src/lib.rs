//! In-process libretro core host for FluxUI (zero C headers, runtime `dlopen`).

pub mod audio;
pub mod cheats;
pub mod core;
pub mod ffi;
pub mod rewind;
pub mod video;

pub use audio::{LinearResampler, TARGET_AUDIO_RATE};
pub use cheats::{CheatEntry, CheatSet, default_cheats_dir, find_cheat_file};
pub use core::{
    DEFAULT_CORE_SEARCH_DIRS, JoypadState, LibretroCore, LoadError, TF_CORES_DIR,
    resolve_core_path, resolve_core_path_in,
};
pub use rewind::{
    MAX_REWIND_STATE_BYTES, REWIND_SAMPLE_INTERVAL_FRAMES, RewindBuffer, RewindCircuitBreak,
    RewindThread,
};
pub use video::{
    AspectMode, PixelFormat, VideoFilter, blit_to_canvas, blit_to_canvas_filtered,
    compute_dest_rect, convert_slice_to_argb8888, rgb565_to_argb8888, xrgb1555_to_argb8888,
    xrgb8888_to_argb8888,
};
