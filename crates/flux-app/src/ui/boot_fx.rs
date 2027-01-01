//! Seamless boot-to-UI crossfade handoff.
//!
//! Captures the final Linux `/dev/fb0` frame (whether pure black, a static bootlogo,
//! or the last frame of a boot animation) before KMSDRM takeover, holds it while
//! FluxUI finishes initializing, and crossfades smoothly into the first rendered UI frame.

use crate::canvas::{Canvas, SCREEN_H, SCREEN_W};
use crate::sdl2::SdlVideo;
use flux_mod::AnimationSpeed;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;

static PROCESS_START: OnceLock<(Instant, Option<u64>)> = OnceLock::new();

/// Decode a PNG boot-animation frame at its native resolution into `0xFFRRGGBB` ARGB pixels
/// (zero CPU upscaling; Mali-G52 GLES2 scales it to 1024×768 on the GPU).
pub(crate) fn decode_png_native_argb(png_bytes: &[u8]) -> Option<(usize, usize, Vec<u32>)> {
    let decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let sw = info.width as usize;
    let sh = info.height as usize;
    if sw == 0 || sh == 0 || sw > 2048 || sh > 2048 {
        return None;
    }
    let bytes = &buf[..info.buffer_size()];
    let bpp = match info.color_type {
        png::ColorType::Rgb => 3usize,
        png::ColorType::Rgba => 4usize,
        png::ColorType::Grayscale => 1usize,
        png::ColorType::GrayscaleAlpha => 2usize,
        _ => return None,
    };
    let count = sw.checked_mul(sh)?;
    if bytes.len() < count.checked_mul(bpp)? {
        return None;
    }

    let mut out = Vec::with_capacity(count);
    match bpp {
        3 => {
            for px in bytes[..count * 3].chunks_exact(3) {
                out.push(0xFF00_0000 | ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | px[2] as u32);
            }
        }
        4 => {
            for px in bytes[..count * 4].chunks_exact(4) {
                out.push(0xFF00_0000 | ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | px[2] as u32);
            }
        }
        1 => {
            for &v in &bytes[..count] {
                let g = v as u32;
                out.push(0xFF00_0000 | (g << 16) | (g << 8) | g);
            }
        }
        2 => {
            for px in bytes[..count * 2].chunks_exact(2) {
                let g = px[0] as u32;
                out.push(0xFF00_0000 | (g << 16) | (g << 8) | g);
            }
        }
        _ => return None,
    }
    Some((sw, sh, out))
}

/// Resolve the display aspect ratio (DAR) for a boot-animation clip.
/// Home consoles (PS1, Sega CD, Saturn, Dreamcast, SNES, NES, FDS, etc.) use CRT `4:3`
/// DAR so non-square-pixel frames like PS1 `256×240` fill `1024×768` (`4:3`) fullscreen,
/// while handhelds (GBA, GB, GBC, NDS, etc.) preserve their native square-pixel ratio.
pub(crate) fn boot_anim_display_aspect(platform_id: &str, sw: usize, sh: usize) -> f32 {
    let pid = platform_id.trim().to_ascii_lowercase();
    match pid.as_str() {
        "ps1" | "psx" | "segacd" | "md" | "genesis" | "snes" | "sfc" | "nes" | "fc" | "fds"
        | "pce" | "tg16" | "saturn" | "ss" | "dc" | "dreamcast" | "n64" | "ms" | "sms"
        | "neogeo" | "arcade" | "fbneo" | "mame" | "coleco" | "atari2600" | "atari7800"
        | "3do" => 4.0 / 3.0,
        _ => {
            if sh == 0 {
                4.0 / 3.0
            } else {
                (sw as f32) / (sh as f32)
            }
        }
    }
}

/// Sample the perimeter of an ARGB frame to detect a uniform dominant border color
/// (e.g., GBA / GB / GBC white BIOS backdrop) so native-aspect handheld animations
/// seamlessly extend their backdrop across letterbox/pillarbox margins without stretching.
/// Falls back to pure black (`0xFF00_0000`) when borders are non-uniform (< 70% agreement).
pub(crate) fn boot_anim_letterbox_fill_color(pixels: &[u32], sw: usize, sh: usize) -> u32 {
    if sw == 0 || sh == 0 || pixels.len() < sw.saturating_mul(sh) {
        return 0xFF00_0000;
    }
    let mut samples = [0u32; 128];
    let mut n = 0usize;
    let x_step = (sw / 32).max(1);
    let y_step = (sh / 32).max(1);
    let bot_row = (sh - 1) * sw;
    for x in (0..sw).step_by(x_step) {
        if n < samples.len() {
            samples[n] = pixels[x];
            n += 1;
        }
        if n < samples.len() {
            samples[n] = pixels[bot_row + x];
            n += 1;
        }
    }
    for y in (0..sh).step_by(y_step) {
        let row = y * sw;
        if n < samples.len() {
            samples[n] = pixels[row];
            n += 1;
        }
        if n < samples.len() {
            samples[n] = pixels[row + sw - 1];
            n += 1;
        }
    }
    if n == 0 {
        return 0xFF00_0000;
    }

    // Boyer-Moore majority vote on 5-bit quantized RGB buckets (O(N), zero heap allocation).
    let quant = |px: u32| -> u32 {
        (((px >> 19) & 0x1F) << 10) | (((px >> 11) & 0x1F) << 5) | ((px >> 3) & 0x1F)
    };
    let mut cand_q = 0u32;
    let mut cand_px = 0xFF00_0000u32;
    let mut votes = 0usize;
    for &px in &samples[..n] {
        let q = quant(px);
        if votes == 0 {
            cand_q = q;
            cand_px = px;
            votes = 1;
        } else if q == cand_q {
            votes += 1;
        } else {
            votes -= 1;
        }
    }

    let cr = ((cand_px >> 16) & 0xFF) as i32;
    let cg = ((cand_px >> 8) & 0xFF) as i32;
    let cb = (cand_px & 0xFF) as i32;
    let mut matched = 0usize;
    let mut sum_r = 0u64;
    let mut sum_g = 0u64;
    let mut sum_b = 0u64;
    for &px in &samples[..n] {
        let r = ((px >> 16) & 0xFF) as i32;
        let g = ((px >> 8) & 0xFF) as i32;
        let b = (px & 0xFF) as i32;
        if (r - cr).abs() <= 16 && (g - cg).abs() <= 16 && (b - cb).abs() <= 16 {
            matched += 1;
            sum_r += r as u64;
            sum_g += g as u64;
            sum_b += b as u64;
        }
    }
    if matched * 100 >= n * 70 {
        let r = (sum_r / matched as u64) as u32;
        let g = (sum_g / matched as u64) as u32;
        let b = (sum_b / matched as u64) as u32;
        0xFF00_0000 | (r << 16) | (g << 8) | b
    } else {
        0xFF00_0000
    }
}

/// Aspect-fit an ARGB pixel buffer onto the `SCREEN_W × SCREEN_H` canvas filled with
/// `bg_argb` using an explicit display aspect ratio `display_aspect` (matches
/// `present_game_frame_with_bg` geometry so the final crossfade handoff never jumps).
pub(crate) fn blit_argb_fit_to_canvas_with_aspect_and_bg(
    src: &[u32],
    sw: usize,
    sh: usize,
    display_aspect: f32,
    bg_argb: u32,
    dst: &mut [u32],
) -> bool {
    if dst.len() != SCREEN_W * SCREEN_H || sw == 0 || sh == 0 || src.len() < sw * sh {
        return false;
    }
    dst.fill(bg_argb | 0xFF00_0000);
    let (ox, oy, rw, rh) = flux_libretro::compute_dest_rect(
        sw,
        sh,
        display_aspect,
        SCREEN_W,
        SCREEN_H,
        flux_libretro::AspectMode::AspectFit,
    );
    if rw == 0 || rh == 0 || ox + rw > SCREEN_W || oy + rh > SCREEN_H {
        return false;
    }

    for iy in 0..rh {
        let sy = iy * sh / rh;
        let src_row = &src[sy * sw..(sy + 1) * sw];
        let dst_row = &mut dst[(oy + iy) * SCREEN_W + ox..(oy + iy) * SCREEN_W + ox + rw];
        for (ix, px) in dst_row.iter_mut().enumerate() {
            let sx = ix * sw / rw;
            *px = src_row[sx] | 0xFF00_0000;
        }
    }
    true
}

/// Aspect-fit an ARGB pixel buffer onto the `SCREEN_W × SCREEN_H` pure `#000000` canvas
/// using an explicit display aspect ratio `display_aspect` (matches `present_game_frame`
/// geometry so the final crossfade handoff frame never jumps).
#[allow(dead_code)]
pub(crate) fn blit_argb_fit_to_canvas_with_aspect(
    src: &[u32],
    sw: usize,
    sh: usize,
    display_aspect: f32,
    dst: &mut [u32],
) -> bool {
    blit_argb_fit_to_canvas_with_aspect_and_bg(src, sw, sh, display_aspect, 0xFF00_0000, dst)
}

/// Aspect-fit an ARGB pixel buffer onto the `SCREEN_W × SCREEN_H` pure `#000000` canvas
/// using its native pixel aspect ratio (`sw / sh`).
#[allow(dead_code)]
pub(crate) fn blit_argb_fit_to_canvas(src: &[u32], sw: usize, sh: usize, dst: &mut [u32]) -> bool {
    let aspect = if sh == 0 {
        4.0 / 3.0
    } else {
        (sw as f32) / (sh as f32)
    };
    blit_argb_fit_to_canvas_with_aspect(src, sw, sh, aspect, dst)
}

/// Decode a standard 16-bit PCM RIFF/WAVE file at 44.1 kHz into interleaved stereo `i16` samples.
pub(crate) fn decode_pcm_wav_44100_stereo(bytes: &[u8]) -> Option<Vec<i16>> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12usize;
    let mut channels: u16 = 0;
    let mut sample_rate: u32 = 0;
    let mut bits_per_sample: u16 = 0;
    let mut audio_format: u16 = 0;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;
        if pos.checked_add(size)? > bytes.len() {
            break;
        }
        if id == b"fmt " && size >= 16 {
            audio_format = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
            channels = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]);
            sample_rate = u32::from_le_bytes([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]);
            bits_per_sample = u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]);
        } else if id == b"data" {
            data_slice = Some(&bytes[pos..pos + size]);
        }
        pos += size + (size & 1);
    }

    if audio_format != 1 || bits_per_sample != 16 || sample_rate != 44_100 {
        return None;
    }
    let raw = data_slice?;
    match channels {
        2 => {
            let frames = raw.len() / 4;
            let mut out = Vec::with_capacity(frames * 2);
            for ch in raw[..frames * 4].chunks_exact(2) {
                out.push(i16::from_le_bytes([ch[0], ch[1]]));
            }
            Some(out)
        }
        1 => {
            let frames = raw.len() / 2;
            let mut out = Vec::with_capacity(frames * 2);
            for ch in raw[..frames * 2].chunks_exact(2) {
                let s = i16::from_le_bytes([ch[0], ch[1]]);
                out.push(s);
                out.push(s);
            }
            Some(out)
        }
        _ => None,
    }
}

/// Returns `true` when `pixels` (`0xFFRRGGBB`) is nearly solid white or nearly solid black
/// (allowing up to 0.1% outlier pixels for minor video/JPEG compression noise).
///
/// Used to trim trailing solid-white or solid-black frames at the end of any boot animation
/// (e.g., GBA's pure-white `(255, 251, 255)` end screen, or PS1/Sega CD/GBC's pure-black
/// fade-out) so the boot-to-UI crossfade begins right where the first trailing blank frame
/// would start instead of flashing solid white or black.
pub(crate) fn is_frame_nearly_solid_white_or_black(pixels: &[u32]) -> bool {
    if pixels.is_empty() {
        return true;
    }
    let max_outliers = pixels.len() / 1000;
    let mut non_white = 0usize;
    let mut non_black = 0usize;
    for &px in pixels {
        let r = (px >> 16) & 0xFF;
        let g = (px >> 8) & 0xFF;
        let b = px & 0xFF;
        if r < 232 || g < 232 || b < 232 {
            non_white += 1;
        }
        if r > 14 || g > 14 || b > 14 {
            non_black += 1;
        }
        if non_white > max_outliers && non_black > max_outliers {
            return false;
        }
    }
    true
}

/// Scan backwards from `total_frames - 1` and trim trailing solid-white / solid-black frames.
///
/// - Stops at the first frame that is not blank (or fails to decode).
/// - If every frame is blank (or `total_frames == 0`), returns `total_frames` unchanged
///   so an entire clip is never dropped.
pub(crate) fn trimmed_boot_anim_frame_count<F>(total_frames: usize, mut is_blank_frame: F) -> usize
where
    F: FnMut(usize) -> Option<bool>,
{
    if total_frames == 0 {
        return 0;
    }
    let mut effective = total_frames;
    while effective > 0 {
        match is_blank_frame(effective - 1) {
            Some(true) => effective -= 1,
            _ => break,
        }
    }
    if effective == 0 {
        total_frames
    } else {
        effective
    }
}

/// Play the active Pocket AIS custom BIOS boot animation (if configured on TF card).
///
/// - Fast O(1) no-op (~0.1 ms stat check, zero ALSA open) when no custom boot animation is active.
/// - Decodes PNGs or `FXBA0001` frames at native resolution and presents via GLES2 hardware scaling (`present_game_frame`).
/// - Automatically trims trailing solid-white / solid-black frames so `play_boot_handoff_crossfade`
///   starts blending directly into the pre-rendered UI right where the first trailing blank frame begins.
/// - Optionally streams `audio.wav` (44.1 kHz stereo PCM) through `AudioEngine` with instant mute on skip.
/// - Pressing any button immediately skips playback and drains all queued inputs so skip presses
///   never leak into the main UI loop.
/// - Returns the last displayed `SCREEN_W × SCREEN_H` frame so `play_boot_handoff_crossfade`
///   can crossfade seamlessly into the FluxUI home screen.
pub(crate) fn play_custom_boot_animation(
    sdl: &mut SdlVideo,
    games_dir: &Path,
    axis_state: &mut (i8, i8),
    audio_slot: &mut Option<flux_audio::AudioEngine>,
    audio_enabled: bool,
) -> Option<Vec<u32>> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let (clip_dir, manifest, skippable) =
        flux_web::bios_pack::load_active_boot_anim_with_options(games_dir)?;
    let fps = manifest.fps.clamp(5, 60) as u64;
    let frame_count = manifest.frame_count.max(1) as usize;

    let audio_pcm: Option<Vec<i16>> = if audio_enabled {
        std::fs::read(clip_dir.join("audio.wav"))
            .ok()
            .and_then(|raw| decode_pcm_wav_44100_stereo(&raw))
            .filter(|pcm| !pcm.is_empty())
    } else {
        None
    };

    let bin_path = clip_dir.join(flux_web::bios_pack::BOOT_ANIM_BIN_FILENAME);
    let is_bin = bin_path.is_file();
    // 32-frame (~533ms) decoded pre-buffer + dedicated 240-frame (~4s) sequential I/O
    // pre-reader thread absorb cold-boot TF-card SDIO contention, while `recycle_tx/rx`
    // reuses frame `Vec<u32>` allocations to avoid per-frame 280+ KB `mmap`/`munmap` churn.
    let (tx, rx) = std::sync::mpsc::sync_channel::<(usize, usize, usize, Vec<u32>)>(32);
    let (recycle_tx, recycle_rx) = std::sync::mpsc::sync_channel::<Vec<u32>>(32);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop_flag);
    let effective_frames = Arc::new(AtomicUsize::new(frame_count));
    let effective_bg = Arc::clone(&effective_frames);
    let clip_dir_bg = clip_dir.clone();
    let total_bg = manifest.frame_count as usize;
    let precomputed_effective = manifest.effective_frame_count;

    let decoder_handle = std::thread::spawn(move || {
        if let Some(mut reader) = flux_web::bios_pack::BootAnimBinReader::open(&bin_path) {
            let (sw, sh) = reader.dimensions();
            let pixel_count = sw.saturating_mul(sh);
            let total_available = reader.frame_count().min(total_bg.max(1));
            let mut seed_buf: Option<Vec<u32>> = None;
            let count = if let Some(pre) = precomputed_effective.filter(|&n| n > 0) {
                (pre as usize).min(total_available)
            } else {
                let mut scratch = Vec::new();
                let mut probe_pixels = Vec::with_capacity(pixel_count);
                let c = trimmed_boot_anim_frame_count(total_available, |idx| {
                    if reader.read_frame_argb(idx, &mut scratch, &mut probe_pixels) {
                        Some(is_frame_nearly_solid_white_or_black(&probe_pixels))
                    } else {
                        None
                    }
                });
                seed_buf = Some(probe_pixels);
                c
            };
            effective_bg.store(count, Ordering::Release);

            // Dedicated sequential I/O pre-reader thread keeps up to 240 compressed frames
            // (~4s at 60 FPS) queued ahead of CPU decoding so SDIO stalls never starve `rx`.
            let (raw_tx, raw_rx) = std::sync::mpsc::sync_channel::<(usize, u8, Vec<u8>)>(240);
            let (raw_recycle_tx, raw_recycle_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(240);
            let stop_io = Arc::clone(&stop_bg);
            let io_handle = std::thread::spawn(move || {
                for idx in 0..count {
                    if stop_io.load(Ordering::Relaxed) {
                        break;
                    }
                    let mut raw_buf = raw_recycle_rx.try_recv().unwrap_or_default();
                    let Some(codec) = reader.read_frame_raw(idx, &mut raw_buf) else {
                        break;
                    };
                    if raw_tx.send((idx, codec, raw_buf)).is_err() {
                        break;
                    }
                }
            });

            while let Ok((idx, codec, raw_buf)) = raw_rx.recv() {
                if stop_bg.load(Ordering::Relaxed) {
                    break;
                }
                let mut pixels = seed_buf
                    .take()
                    .or_else(|| recycle_rx.try_recv().ok())
                    .unwrap_or_else(|| Vec::with_capacity(pixel_count));
                let ok = flux_web::bios_pack::decode_rgb565_frame_to_argb(
                    codec,
                    &raw_buf,
                    pixel_count,
                    &mut pixels,
                );
                let _ = raw_recycle_tx.try_send(raw_buf);
                if !ok {
                    break;
                }
                if tx.send((idx, sw, sh, pixels)).is_err() {
                    break;
                }
            }
            drop(raw_rx);
            let _ = io_handle.join();
            return;
        }
        let count = trimmed_boot_anim_frame_count(total_bg, |idx| {
            let frame_path = clip_dir_bg.join(format!("frame_{idx:04}.png"));
            let png_bytes = std::fs::read(&frame_path).ok()?;
            let (_, _, pixels) = decode_png_native_argb(&png_bytes)?;
            Some(is_frame_nearly_solid_white_or_black(&pixels))
        });
        effective_bg.store(count, Ordering::Release);
        for idx in 0..count {
            if stop_bg.load(Ordering::Relaxed) {
                break;
            }
            let frame_path = clip_dir_bg.join(format!("frame_{idx:04}.png"));
            let Ok(png_bytes) = std::fs::read(&frame_path) else {
                break;
            };
            let Some((sw, sh, pixels)) = decode_png_native_argb(&png_bytes) else {
                continue;
            };
            if tx.send((idx, sw, sh, pixels)).is_err() {
                break;
            }
        }
    });

    // Wait for frame 0 to be decoded before starting audio & wall-clock pacing so
    // frame 0 and audio.wav launch in sync while frames 1..4 pre-buffer in parallel.
    let first_decoded = rx.recv().ok();
    let Some(first_item) = first_decoded else {
        stop_flag.store(true, Ordering::Relaxed);
        drop(rx);
        let _ = decoder_handle.join();
        return None;
    };
    let effective_frame_count = effective_frames.load(Ordering::Acquire).max(1);
    let trimmed_frames = frame_count.saturating_sub(effective_frame_count);

    let mut audio_started = false;
    if let Some(pcm) = audio_pcm {
        let engine =
            audio_slot.get_or_insert_with(|| flux_audio::AudioEngine::open_best_effort(true));
        engine.play_pcm_clip(pcm);
        audio_started = true;
    }

    let ui_color = sdl.ui_color();
    let anim_t0 = Instant::now();
    let mut last_frame: Option<(usize, usize, Vec<u32>)> = None;
    let mut skipped = false;
    let mut shown: usize = 0;
    let mut dropped: usize = 0;
    let mut recv_us_total: u64 = 0;
    let mut present_us_total: u64 = 0;
    let mut max_present_us: u64 = 0;

    let mut next_item = Some(first_item);
    while let Some((idx, sw, sh, pixels)) = next_item {
        let actions = sdl.poll_actions(axis_state);
        if skippable && !actions.is_empty() {
            skipped = true;
            break;
        }

        let due_us = (idx as u64 * 1_000_000) / fps;
        let next_due_us = ((idx as u64 + 1) * 1_000_000) / fps;
        let elapsed_us = anim_t0.elapsed().as_micros() as u64;

        // Drop stale intermediate frames if display fell behind wall-clock so video
        // stays locked to the hardware-clocked audio stream.
        if idx > 0 && idx + 1 < effective_frame_count && elapsed_us >= next_due_us {
            dropped += 1;
            if let Some((_, _, old_pixels)) = last_frame.replace((sw, sh, pixels)) {
                let _ = recycle_tx.try_send(old_pixels);
            }
            let t_recv = Instant::now();
            next_item = rx.recv().ok();
            recv_us_total = recv_us_total.saturating_add(t_recv.elapsed().as_micros() as u64);
            continue;
        }

        // Leave a 4 ms pre-vblank submission margin so GL texture upload + draw +
        // `SDL_GL_SwapWindow` submit cleanly before the VSync edge instead of sleeping
        // past VSync and dropping the next 60 FPS frame.
        while (anim_t0.elapsed().as_micros() as u64).saturating_add(4_000) < due_us {
            let actions = sdl.poll_actions(axis_state);
            if skippable && !actions.is_empty() {
                skipped = true;
                break;
            }
            let remain_us = due_us.saturating_sub(anim_t0.elapsed().as_micros() as u64);
            if remain_us > 4_500 {
                std::thread::sleep(std::time::Duration::from_micros(
                    (remain_us - 4_000).min(4_000),
                ));
            } else {
                break;
            }
        }
        if skipped {
            break;
        }

        let aspect = boot_anim_display_aspect(&manifest.platform_id, sw, sh);
        let bg_argb = boot_anim_letterbox_fill_color(&pixels, sw, sh);
        let t_present = Instant::now();
        let _ = sdl.present_game_frame_with_bg(
            &pixels,
            sw,
            sh,
            aspect,
            flux_libretro::AspectMode::AspectFit,
            flux_libretro::VideoFilter::None,
            flux_libretro::FrameBlend::Off,
            flux_libretro::LcdResponse::Gba,
            shown == 0,
            false,
            false,
            false,
            ui_color,
            bg_argb,
        );
        let present_us = t_present.elapsed().as_micros() as u64;
        present_us_total = present_us_total.saturating_add(present_us);
        if present_us > max_present_us {
            max_present_us = present_us;
        }
        shown += 1;
        if let Some((_, _, old_pixels)) = last_frame.replace((sw, sh, pixels)) {
            let _ = recycle_tx.try_send(old_pixels);
        }
        let t_recv = Instant::now();
        next_item = rx.recv().ok();
        recv_us_total = recv_us_total.saturating_add(t_recv.elapsed().as_micros() as u64);
    }

    stop_flag.store(true, Ordering::Relaxed);
    drop(rx);
    let _ = decoder_handle.join();

    let video_elapsed_ms = anim_t0.elapsed().as_millis() as u64;
    let actual_fps = if video_elapsed_ms > 0 {
        (shown as f64 * 1000.0) / (video_elapsed_ms as f64)
    } else {
        fps as f64
    };
    eprintln!(
        "FluxUI boot_anim: id={} target={}fps frames={}/{} trimmed={} dropped={} elapsed={}ms actual_fps={:.1} recv_ms={} present_ms={} max_present_ms={} fmt={} skipped={}",
        manifest.id,
        fps,
        shown,
        frame_count,
        trimmed_frames,
        dropped,
        video_elapsed_ms,
        actual_fps,
        recv_us_total / 1000,
        present_us_total / 1000,
        max_present_us / 1000,
        if is_bin { "bin" } else { "png" },
        skipped,
    );

    // When skipped, mute boot-animation audio immediately. When played to completion,
    // keep the remaining PCM clip tail running uninterrupted across the UI crossfade;
    // `AudioEngine`'s `pcm_clip_auto_release` will smoothly fade in UI BGM the instant
    // the boot clip finishes its final sample.
    if audio_started && skipped {
        if let Some(engine) = audio_slot.as_mut() {
            engine.end_game_stream();
        }
    }

    // Drain any queued button events (and wait for A release when skipped) so presses
    // during boot-animation skip never leak into the main UI loop and auto-launch a game.
    sdl.drain_inputs(axis_state, if skipped { 400 } else { 0 });

    if let Some((sw, sh, pixels)) = last_frame {
        let mut out = vec![0xFF00_0000u32; SCREEN_W * SCREEN_H];
        let aspect = boot_anim_display_aspect(&manifest.platform_id, sw, sh);
        let bg_argb = boot_anim_letterbox_fill_color(&pixels, sw, sh);
        if blit_argb_fit_to_canvas_with_aspect_and_bg(&pixels, sw, sh, aspect, bg_argb, &mut out) {
            return Some(out);
        }
    }
    None
}

#[cfg(test)]
mod blank_trim_tests {
    use super::{
        blit_argb_fit_to_canvas_with_aspect, blit_argb_fit_to_canvas_with_aspect_and_bg,
        boot_anim_display_aspect, boot_anim_letterbox_fill_color,
        is_frame_nearly_solid_white_or_black, trimmed_boot_anim_frame_count,
    };
    use crate::canvas::{SCREEN_H, SCREEN_W};

    #[test]
    fn boot_anim_display_aspect_uses_4_3_for_home_consoles_and_sar_for_handhelds() {
        assert!((boot_anim_display_aspect("ps1", 256, 240) - 4.0 / 3.0).abs() < 1e-5);
        assert!((boot_anim_display_aspect("segacd", 320, 224) - 4.0 / 3.0).abs() < 1e-5);
        assert!((boot_anim_display_aspect("fds", 256, 240) - 4.0 / 3.0).abs() < 1e-5);
        assert!((boot_anim_display_aspect("gba", 240, 160) - 1.5).abs() < 1e-5);
        assert!((boot_anim_display_aspect("gbc", 160, 144) - (160.0 / 144.0)).abs() < 1e-5);

        // PS1 256x240 with 4:3 DAR must fill 1024x768 completely (no black sidebars).
        let src = vec![0xFF11_2233u32; 256 * 240];
        let mut dst = vec![0u32; SCREEN_W * SCREEN_H];
        let aspect = boot_anim_display_aspect("ps1", 256, 240);
        assert!(blit_argb_fit_to_canvas_with_aspect(&src, 256, 240, aspect, &mut dst));
        assert_eq!(dst[0], 0xFF11_2233);
        assert_eq!(dst[SCREEN_W - 1], 0xFF11_2233);
        assert_eq!(dst[SCREEN_W * SCREEN_H - 1], 0xFF11_2233);
    }

    #[test]
    fn letterbox_fill_color_matches_uniform_gba_white_and_falls_back_to_black_on_busy_edges() {
        // GBA 240x160 white backdrop with centered blue logo -> seamless white letterbox bars
        let mut gba = vec![0xFFFF_FBFFu32; 240 * 160];
        for y in 60..100 {
            for x in 40..200 {
                gba[y * 240 + x] = 0xFF18_38A8;
            }
        }
        let bg = boot_anim_letterbox_fill_color(&gba, 240, 160);
        assert_eq!(bg, 0xFFFF_FBFF);

        let mut dst = vec![0u32; SCREEN_W * SCREEN_H];
        let aspect = boot_anim_display_aspect("gba", 240, 160);
        assert!(blit_argb_fit_to_canvas_with_aspect_and_bg(
            &gba, 240, 160, aspect, bg, &mut dst
        ));
        // Top & bottom letterbox margins filled with GBA backdrop white; center logo preserved
        assert_eq!(dst[0], 0xFFFF_FBFF);
        assert_eq!(dst[SCREEN_W * SCREEN_H - 1], 0xFFFF_FBFF);
        assert_eq!(dst[(SCREEN_H / 2) * SCREEN_W + (SCREEN_W / 2)], 0xFF18_38A8);

        // Non-uniform multi-color edges -> safe black fallback
        let mut busy = vec![0xFF00_0000u32; 64 * 64];
        for (i, px) in busy.iter_mut().enumerate() {
            *px = match i % 4 {
                0 => 0xFFFF_0000,
                1 => 0xFF00_FF00,
                2 => 0xFF00_00FF,
                _ => 0xFFFF_FF00,
            };
        }
        assert_eq!(boot_anim_letterbox_fill_color(&busy, 64, 64), 0xFF00_0000);
    }

    #[test]
    fn blank_detector_matches_solid_white_black_and_rejects_logo_frames() {
        // GBA BIOS pure-white clear frame (255, 251, 255)
        let gba_white = vec![0xFFFF_FBFFu32; 240 * 160];
        assert!(is_frame_nearly_solid_white_or_black(&gba_white));

        // GBA BIOS near-white fade frames f247..f248 (239, 235, 255) count as blank
        let gba_near_white = vec![0xFFEF_EBFFu32; 240 * 160];
        assert!(is_frame_nearly_solid_white_or_black(&gba_near_white));

        // GBA BIOS earlier fade frames f245..f246 (222, 219, 255) must NOT be trimmed
        let gba_fading = vec![0xFFDE_DBFFu32; 240 * 160];
        assert!(!is_frame_nearly_solid_white_or_black(&gba_fading));

        // PS1 / Sega CD pure-black fade-out frame
        let black = vec![0xFF00_0000u32; 320 * 240];
        assert!(is_frame_nearly_solid_white_or_black(&black));

        // Minor compression noise (0.05% outlier pixels) still counts as blank
        let mut noisy_black = vec![0xFF05_0505u32; 2000];
        noisy_black[0] = 0xFF80_8080;
        assert!(is_frame_nearly_solid_white_or_black(&noisy_black));

        // GBA-style logo on white background (2% blue logo pixels) must NOT match
        let mut gba_logo = vec![0xFFFF_FBFFu32; 1000];
        for px in gba_logo.iter_mut().take(20) {
            *px = 0xFF18_38A8;
        }
        assert!(!is_frame_nearly_solid_white_or_black(&gba_logo));

        // PS1-style logo on black background (2% orange/red logo pixels) must NOT match
        let mut ps1_logo = vec![0xFF00_0000u32; 1000];
        for px in ps1_logo.iter_mut().take(20) {
            *px = 0xFFE8_6010;
        }
        assert!(!is_frame_nearly_solid_white_or_black(&ps1_logo));
    }

    #[test]
    fn trimmed_boot_anim_frame_count_trims_trailing_blanks_only() {
        // Trailing white frames (GBA)
        let gba = [false, false, false, true, true, true];
        assert_eq!(trimmed_boot_anim_frame_count(gba.len(), |i| Some(gba[i])), 3);

        // Leading black + content + trailing black (PS1 / Sega CD)
        let ps1 = [true, true, false, false, true, true, true];
        assert_eq!(trimmed_boot_anim_frame_count(ps1.len(), |i| Some(ps1[i])), 4);

        // No trailing blank frames -> unchanged
        let none = [true, false, false];
        assert_eq!(trimmed_boot_anim_frame_count(none.len(), |i| Some(none[i])), 3);

        // All blank frames -> fallback to full count so clip is never dropped
        let all_blank = [true, true, true];
        assert_eq!(
            trimmed_boot_anim_frame_count(all_blank.len(), |i| Some(all_blank[i])),
            3
        );
    }
}

/// Parse the first floating-point seconds column from `/proc/uptime` into milliseconds.
pub(crate) fn parse_proc_uptime_ms(raw: &str) -> Option<u64> {
    let first = raw.split_whitespace().next()?;
    let secs: f64 = first.parse().ok()?;
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    Some((secs * 1000.0).round() as u64)
}

/// Read Linux kernel uptime in milliseconds from `/proc/uptime`.
pub(crate) fn read_linux_uptime_ms() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| parse_proc_uptime_ms(&s))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Record process entry time (`Instant` + `/proc/uptime`) at the start of `main()`.
pub(crate) fn mark_process_start() {
    let _ = PROCESS_START.set((Instant::now(), read_linux_uptime_ms()));
}

/// Fast stride-sampled summary of an ARGB (`0xAARRGGBB`) frame for boot-handoff diagnostics.
pub(crate) fn summarize_argb_frame(pixels: &[u32], w: usize, h: usize) -> String {
    if w == 0 || h == 0 || pixels.len() < w.saturating_mul(h) {
        return "empty".to_string();
    }
    let step_x = (w / 64).max(1);
    let step_y = (h / 48).max(1);
    let mut total: u64 = 0;
    let mut non_black: u64 = 0;
    let mut luma_sum: u64 = 0;
    for y in (0..h).step_by(step_y) {
        let row = y * w;
        for x in (0..w).step_by(step_x) {
            let px = pixels[row + x];
            let r = (px >> 16) & 0xFF;
            let g = (px >> 8) & 0xFF;
            let b = px & 0xFF;
            if r > 12 || g > 12 || b > 12 {
                non_black += 1;
            }
            luma_sum += ((r * 77 + g * 150 + b * 29) >> 8) as u64;
            total += 1;
        }
    }
    let pct = if total > 0 {
        (non_black as f64 * 100.0) / (total as f64)
    } else {
        0.0
    };
    let avg_luma = if total > 0 { luma_sum / total } else { 0 };
    let ctr = pixels[(h / 2) * w + (w / 2)] & 0x00FF_FFFF;
    let tl = pixels[0] & 0x00FF_FFFF;
    format!("non_black={pct:.1}% luma={avg_luma} ctr=#{ctr:06x} tl=#{tl:06x}")
}

/// Fast stride-sampled summary of a bottom-up `GL_RGBA` (`[R, G, B, A]`) backbuffer readback
/// (e.g. from `glReadPixels`), reporting non-black coverage, average luma, center pixel,
/// top-left pixel, and bottom-left pixel so orientation/Y-flip bugs are immediately visible.
#[cfg(test)]
pub(crate) fn summarize_rgba_bottom_up_frame(bytes: &[u8], w: usize, h: usize) -> String {
    let valid = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(4))
        .is_some_and(|n| w > 0 && h > 0 && bytes.len() >= n);
    if !valid {
        return "empty".to_string();
    }
    let step_x = (w / 64).max(1);
    let step_y = (h / 48).max(1);
    let mut total: u64 = 0;
    let mut non_black: u64 = 0;
    let mut luma_sum: u64 = 0;
    for y in (0..h).step_by(step_y) {
        let row = y * w * 4;
        for x in (0..w).step_by(step_x) {
            let off = row + x * 4;
            let r = bytes[off] as u64;
            let g = bytes[off + 1] as u64;
            let b = bytes[off + 2] as u64;
            if r > 12 || g > 12 || b > 12 {
                non_black += 1;
            }
            luma_sum += (r * 77 + g * 150 + b * 29) >> 8;
            total += 1;
        }
    }
    let pct = if total > 0 {
        (non_black as f64 * 100.0) / (total as f64)
    } else {
        0.0
    };
    let avg_luma = if total > 0 { luma_sum / total } else { 0 };
    let px_hex = |x: usize, y: usize| -> u32 {
        let off = (y * w + x) * 4;
        ((bytes[off] as u32) << 16) | ((bytes[off + 1] as u32) << 8) | (bytes[off + 2] as u32)
    };
    let ctr = px_hex(w / 2, h / 2);
    let tl = px_hex(0, h - 1);
    let bl = px_hex(0, 0);
    format!("non_black={pct:.1}% luma={avg_luma} ctr=#{ctr:06x} tl=#{tl:06x} bl=#{bl:06x}")
}

/// Parse `/sys/kernel/debug/dri/0/framebuffer` into `fb_id -> (owner, size, format)`.
pub(crate) fn parse_dri_fb_owners(
    raw: &str,
) -> std::collections::HashMap<u32, (String, String, String)> {
    let mut map = std::collections::HashMap::new();
    let mut cur_id: Option<u32> = None;
    let mut owner = String::new();
    let mut size = String::new();
    let mut fmt = String::new();

    let flush = |map: &mut std::collections::HashMap<u32, (String, String, String)>,
                 cur_id: &mut Option<u32>,
                 owner: &mut String,
                 size: &mut String,
                 fmt: &mut String| {
        if let Some(id) = cur_id.take() {
            map.insert(
                id,
                (
                    std::mem::take(owner),
                    std::mem::take(size),
                    std::mem::take(fmt),
                ),
            );
        } else {
            owner.clear();
            size.clear();
            fmt.clear();
        }
    };

    for line in raw.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("framebuffer[") {
            flush(&mut map, &mut cur_id, &mut owner, &mut size, &mut fmt);
            if let Some(id_str) = rest.split(']').next() {
                cur_id = id_str.parse::<u32>().ok();
            }
        } else if let Some(val) = t.strip_prefix("allocated by =") {
            owner = val
                .trim()
                .trim_matches(|c| c == '[' || c == ']')
                .to_string();
        } else if let Some(val) = t.strip_prefix("format=") {
            fmt = val.split_whitespace().next().unwrap_or("").to_string();
        } else if let Some(val) = t.strip_prefix("size=") {
            size = val.trim().to_string();
        }
    }
    flush(&mut map, &mut cur_id, &mut owner, &mut size, &mut fmt);
    map
}

/// Parse `/sys/kernel/debug/dri/0/state` (plus optional `framebuffer` table) into a compact
/// single-line summary showing active CRTCs and every active plane's `fb_id` and owner.
pub(crate) fn parse_dri_state_summary(state_raw: &str, fb_raw: Option<&str>) -> String {
    let fb_map = fb_raw.map(parse_dri_fb_owners).unwrap_or_default();

    enum Section {
        None,
        Plane {
            name: String,
            crtc: String,
            fb_id: Option<u32>,
            owner: String,
            size: String,
            fmt: String,
        },
        Crtc {
            name: String,
            enable: Option<u8>,
            active: Option<u8>,
            mode: String,
        },
    }

    let mut crtcs: Vec<String> = Vec::new();
    let mut planes: Vec<String> = Vec::new();
    let mut cur = Section::None;

    let flush = |cur: &mut Section,
                 crtcs: &mut Vec<String>,
                 planes: &mut Vec<String>,
                 fb_map: &std::collections::HashMap<u32, (String, String, String)>| {
        match std::mem::replace(cur, Section::None) {
            Section::None => {}
            Section::Plane {
                name,
                crtc,
                fb_id,
                mut owner,
                mut size,
                mut fmt,
            } => {
                if let Some(id) = fb_id.filter(|&id| id != 0) {
                    if let Some((fo, fs, ff)) = fb_map.get(&id) {
                        if owner.is_empty() {
                            owner = fo.clone();
                        }
                        if size.is_empty() {
                            size = fs.clone();
                        }
                        if fmt.is_empty() {
                            fmt = ff.clone();
                        }
                    }
                    let o = if owner.is_empty() { "?" } else { owner.as_str() };
                    let s = if size.is_empty() { "?" } else { size.as_str() };
                    let f = if fmt.is_empty() { "?" } else { fmt.as_str() };
                    let c = if crtc.is_empty() { "?" } else { crtc.as_str() };
                    planes.push(format!("{name}({c}):fb={id}[owner={o},{s},{f}]"));
                }
            }
            Section::Crtc {
                name,
                enable,
                active,
                mode,
            } => {
                if enable == Some(1) || active == Some(1) {
                    let en = enable.map(|v| v.to_string()).unwrap_or_else(|| "?".into());
                    let act = active.map(|v| v.to_string()).unwrap_or_else(|| "?".into());
                    let m = if mode.is_empty() { "?" } else { mode.as_str() };
                    crtcs.push(format!("{name}:en={en},act={act},mode={m}"));
                }
            }
        }
    };

    for line in state_raw.lines() {
        let is_top = !line.starts_with('\t') && !line.starts_with(' ');
        let t = line.trim();
        if is_top {
            flush(&mut cur, &mut crtcs, &mut planes, &fb_map);
            if t.starts_with("plane[") {
                let name = t
                    .split_once("]:")
                    .map(|(_, r)| r.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(t)
                    .to_string();
                cur = Section::Plane {
                    name,
                    crtc: String::new(),
                    fb_id: None,
                    owner: String::new(),
                    size: String::new(),
                    fmt: String::new(),
                };
            } else if t.starts_with("crtc[") {
                let name = t
                    .split_once("]:")
                    .map(|(_, r)| r.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(t)
                    .to_string();
                cur = Section::Crtc {
                    name,
                    enable: None,
                    active: None,
                    mode: String::new(),
                };
            }
            continue;
        }
        match &mut cur {
            Section::Plane {
                crtc,
                fb_id,
                owner,
                size,
                fmt,
                ..
            } => {
                if let Some(v) = t.strip_prefix("crtc=") {
                    *crtc = v.trim().to_string();
                } else if let Some(v) = t.strip_prefix("fb=") {
                    *fb_id = v.trim().parse::<u32>().ok();
                } else if let Some(v) = t.strip_prefix("allocated by =") {
                    *owner = v
                        .trim()
                        .trim_matches(|c| c == '[' || c == ']')
                        .to_string();
                } else if let Some(v) = t.strip_prefix("size=") {
                    *size = v.trim().to_string();
                } else if let Some(v) = t.strip_prefix("format=") {
                    *fmt = v.split_whitespace().next().unwrap_or("").to_string();
                }
            }
            Section::Crtc {
                enable,
                active,
                mode,
                ..
            } => {
                if let Some(v) = t.strip_prefix("enable=") {
                    *enable = v.trim().parse::<u8>().ok();
                } else if let Some(v) = t.strip_prefix("active=") {
                    *active = v.trim().parse::<u8>().ok();
                } else if let Some(v) = t.strip_prefix("mode:") {
                    if let Some(start) = v.find('"') {
                        if let Some(end) = v[start + 1..].find('"') {
                            *mode = v[start + 1..start + 1 + end].to_string();
                        }
                    }
                }
            }
            Section::None => {}
        }
    }
    flush(&mut cur, &mut crtcs, &mut planes, &fb_map);

    let crtc_str = if crtcs.is_empty() {
        "NONE".to_string()
    } else {
        crtcs.join(";")
    };
    let plane_str = if planes.is_empty() {
        "NONE".to_string()
    } else {
        planes.join(";")
    };
    format!("crtc=[{crtc_str}] planes=[{plane_str}]")
}

fn read_monotonic_secs() -> f64 {
    #[cfg(target_os = "linux")]
    {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        if rc == 0 {
            return ts.tv_sec as f64 + (ts.tv_nsec as f64 / 1_000_000_000.0);
        }
    }
    0.0
}

fn read_display_hw_snapshot() -> String {
    #[cfg(target_os = "linux")]
    {
        let mut dri = "dri=unmounted".to_string();
        for dir in ["/sys/kernel/debug/dri/0", "/sys/kernel/debug/dri/1"] {
            let state_path = format!("{dir}/state");
            if let Ok(state_raw) = std::fs::read_to_string(&state_path) {
                let fb_raw = std::fs::read_to_string(format!("{dir}/framebuffer")).ok();
                dri = parse_dri_state_summary(&state_raw, fb_raw.as_deref());
                break;
            }
        }

        let fb0_blank = std::fs::read_to_string("/sys/class/graphics/fb0/blank")
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "n/a".to_string());

        let mut bl = "n/a".to_string();
        if let Ok(entries) = std::fs::read_dir("/sys/class/backlight") {
            for ent in entries.flatten() {
                let p = ent.path();
                let bri = std::fs::read_to_string(p.join("brightness"))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_else(|_| "?".into());
                let pwr = std::fs::read_to_string(p.join("bl_power"))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_else(|_| "?".into());
                bl = format!("{bri}/pwr={pwr}");
                break;
            }
        }

        let mut conns: Vec<String> = Vec::new();
        if let Ok(entries) = std::fs::read_dir("/sys/class/drm") {
            for ent in entries.flatten() {
                let name = ent.file_name().to_string_lossy().into_owned();
                if !name.starts_with("card0-") {
                    continue;
                }
                let p = ent.path();
                let status = std::fs::read_to_string(p.join("status"))
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if status == "connected" {
                    let en = std::fs::read_to_string(p.join("enabled"))
                        .map(|s| s.trim().to_string())
                        .unwrap_or_else(|_| "?".into());
                    let dpms = std::fs::read_to_string(p.join("dpms"))
                        .map(|s| s.trim().to_string())
                        .unwrap_or_else(|_| "?".into());
                    let short = name.strip_prefix("card0-").unwrap_or(&name);
                    conns.push(format!("{short}:en={en},dpms={dpms}"));
                }
            }
        }
        let conn_str = if conns.is_empty() {
            "none".to_string()
        } else {
            conns.join(";")
        };

        format!("{dri} fb0_blank={fb0_blank} bl={bl} conn=[{conn_str}]")
    }
    #[cfg(not(target_os = "linux"))]
    {
        "non-linux".to_string()
    }
}

/// Emit a monotonic-timestamped display pipeline checkpoint to both `stderr` and `/dev/kmsg`
/// (interleaved directly with kernel `dmesg` timestamps) showing the active CRTC, plane `FB_ID`,
/// framebuffer owner, backlight, and connector DPMS state.
pub(crate) fn trace_display_state(stage: &str, detail: &str) {
    if std::env::var("FLUXUI_DISPLAY_TRACE").is_ok_and(|v| v == "0") {
        return;
    }
    let t = read_monotonic_secs();
    let pid = std::process::id();
    let hw = read_display_hw_snapshot();
    let line = if detail.is_empty() {
        format!("FluxUI disp_trace [t={t:.3}s pid={pid} stage={stage}] {hw}")
    } else {
        format!("FluxUI disp_trace [t={t:.3}s pid={pid} stage={stage}] {detail} | {hw}")
    };
    eprintln!("{line}");
    #[cfg(target_os = "linux")]
    {
        use std::io::Write;
        if let Ok(mut kmsg) = std::fs::OpenOptions::new().write(true).open("/dev/kmsg") {
            let _ = writeln!(kmsg, "<6>{line}");
        }
    }
}

/// Lightweight per-stage startup timing breakdown from `main()` entry to first visible UI frame.
pub(crate) struct BootTiming {
    proc_t0: Instant,
    proc_uptime_ms: Option<u64>,
    stage_t0: Instant,
    pre_ui_ms: u64,
    fb0_ms: u64,
    sdl_ms: u64,
    canvas_ms: u64,
    state_ms: u64,
    assets_ms: u64,
    audio_ms: u64,
    sys_web_ms: u64,
    first_render_ms: u64,
    crossfade_ms: u64,
    first_present_ms: u64,
    emitted: bool,
}

impl BootTiming {
    pub(crate) fn start_run_ui() -> Self {
        let (proc_t0, proc_uptime_ms) = PROCESS_START
            .get()
            .copied()
            .unwrap_or_else(|| (Instant::now(), read_linux_uptime_ms()));
        let now = Instant::now();
        Self {
            proc_t0,
            proc_uptime_ms,
            stage_t0: now,
            pre_ui_ms: now.saturating_duration_since(proc_t0).as_millis() as u64,
            fb0_ms: 0,
            sdl_ms: 0,
            canvas_ms: 0,
            state_ms: 0,
            assets_ms: 0,
            audio_ms: 0,
            sys_web_ms: 0,
            first_render_ms: 0,
            crossfade_ms: 0,
            first_present_ms: 0,
            emitted: false,
        }
    }

    fn take_stage_ms(&mut self) -> u64 {
        let now = Instant::now();
        let ms = now.saturating_duration_since(self.stage_t0).as_millis() as u64;
        self.stage_t0 = now;
        ms
    }

    pub(crate) fn mark_fb0(&mut self) {
        self.fb0_ms = self.take_stage_ms();
    }

    pub(crate) fn mark_sdl(&mut self) {
        self.sdl_ms = self.take_stage_ms();
    }

    pub(crate) fn mark_canvas(&mut self) {
        self.canvas_ms = self.take_stage_ms();
    }

    pub(crate) fn mark_state(&mut self) {
        self.state_ms = self.take_stage_ms();
    }

    pub(crate) fn mark_assets(&mut self) {
        self.assets_ms = self.take_stage_ms();
    }

    pub(crate) fn mark_audio(&mut self) {
        self.audio_ms = self.take_stage_ms();
    }

    pub(crate) fn mark_sys_web(&mut self) {
        self.sys_web_ms = self.take_stage_ms();
    }

    pub(crate) fn mark_first_render(&mut self) {
        self.first_render_ms = self.take_stage_ms();
    }

    pub(crate) fn mark_crossfade(&mut self) {
        self.crossfade_ms = self.take_stage_ms();
    }

    pub(crate) fn mark_first_present(&mut self) {
        self.first_present_ms = self.take_stage_ms();
    }


    pub(crate) fn emit_once(&mut self) {
        if self.emitted {
            return;
        }
        self.emitted = true;
        let uptime_ui = read_linux_uptime_ms();
        mark_boot_first_frame(uptime_ui);
        let total_ms = self.proc_t0.elapsed().as_millis() as u64;
        let fmt_opt = |v: Option<u64>| {
            v.map(|ms| format!("{ms}ms"))
                .unwrap_or_else(|| "n/a".to_string())
        };
        eprintln!(
            "FluxUI boot_timing: uptime_start={} uptime_ui={} total={}ms (pre_ui={}ms fb0={}ms sdl={}ms canvas={}ms state={}ms assets={}ms audio={}ms sys_web={}ms first_render={}ms crossfade={}ms first_present={}ms)",
            fmt_opt(self.proc_uptime_ms),
            fmt_opt(uptime_ui),
            total_ms,
            self.pre_ui_ms,
            self.fb0_ms,
            self.sdl_ms,
            self.canvas_ms,
            self.state_ms,
            self.assets_ms,
            self.audio_ms,
            self.sys_web_ms,
            self.first_render_ms,
            self.crossfade_ms,
            self.first_present_ms,
        );
    }
}

/// Per-substage timing breakdown of the initial UI frame (`first_render`).
#[derive(Debug, Clone, Default)]
pub(crate) struct FirstRenderBreakdown {
    pub theme_id: String,
    pub declarative: bool,
    pub bg_ms: u64,
    pub topbar_ms: u64,
    pub list_ms: u64,
    pub stage_ms: u64,
    pub stage_media_ms: u64,
    pub stage_resume_ms: u64,
    pub stage_spec_ms: u64,
    pub cover_ms: u64,
    pub cover_count: u32,
    pub rest_ms: u64,
    pub decl_img_ms: u64,
    pub decl_icon_ms: u64,
    pub decl_text_ms: u64,
    pub decl_keys_ms: u64,
    pub decl_rect_ms: u64,
    pub decl_pill_ms: u64,
    pub overlays_ms: u64,
    pub total_ms: u64,
}

/// Emit a companion `FluxUI boot_timing_detail:` line with sub-stage timings for `sdl` and `first_render`.
pub(crate) fn emit_boot_timing_detail(
    sdl_timing: crate::sdl2::SdlOpenTiming,
    handoff_present_ms: u64,
    preupload_ms: u64,
    state_timing: &crate::ui::state::AppStateBootTiming,
    fr: &FirstRenderBreakdown,
    cpu_pre: &(String, Option<u32>),
    cpu_post: &(String, Option<u32>),
) {
    let fmt_cpu = |(gov, mhz): &(String, Option<u32>)| match mhz {
        Some(m) => format!("{gov}@{m}MHz"),
        None => format!("{gov}@n/a"),
    };
    let mode = if fr.declarative { "decl" } else { "classic" };
    let theme = if fr.theme_id.is_empty() {
        "none"
    } else {
        fr.theme_id.as_str()
    };
    let ui_shader_tag = if sdl_timing.ui_shader_cached {
        "hit"
    } else {
        "miss"
    };
    let decl_suffix = if fr.declarative {
        format!(
            " decl=(img={}ms icon={}ms text={}ms keys={}ms rect={}ms pill={}ms ov={}ms)",
            fr.decl_img_ms,
            fr.decl_icon_ms,
            fr.decl_text_ms,
            fr.decl_keys_ms,
            fr.decl_rect_ms,
            fr.decl_pill_ms,
            fr.overlays_ms,
        )
    } else {
        String::new()
    };
    eprintln!(
        "FluxUI boot_timing_detail: sdl_open={}ms (dlopen={}ms sdl_init={}ms win_ctx={}ms gles_dlopen={}ms ui_shader={}ms({}) ui_tex={}ms evdev={}ms gles={}) handoff_present={}ms(draw={}ms[clr={}ms prog={}ms tex={}ms quad={}ms] finish={}ms swap={}ms) preupload={}ms state_detail=(scan={}ms themes={}ms prefs={}ms stats={}ms fonts={}ms wp={}ms total={}ms) first_render={}ms (theme={} mode={} bg={}ms topbar={}ms list={}ms stage={}ms cover={}ms/{} rest={}ms{decl_suffix} cpu_pre={} cpu_post={})",
        sdl_timing.total_ms,
        sdl_timing.dlopen_ms,
        sdl_timing.sdl_init_ms,
        sdl_timing.win_ctx_ms,
        sdl_timing.gles_dlopen_ms,
        sdl_timing.ui_shader_ms,
        ui_shader_tag,
        sdl_timing.ui_tex_ms,
        sdl_timing.evdev_ms,
        sdl_timing.gles_major,
        handoff_present_ms,
        sdl_timing.handoff_draw_ms,
        sdl_timing.handoff_clear_ms,
        sdl_timing.handoff_prog_ms,
        sdl_timing.handoff_tex_ms,
        sdl_timing.handoff_quad_ms,
        sdl_timing.handoff_finish_ms,
        sdl_timing.handoff_swap_ms,
        preupload_ms,
        state_timing.scan_ms,
        state_timing.themes_ms,
        state_timing.prefs_ms,
        state_timing.stats_ms,
        state_timing.fonts_ms,
        state_timing.wp_ms,
        state_timing.total_ms,
        fr.total_ms,
        theme,
        mode,
        fr.bg_ms,
        fr.topbar_ms,
        fr.list_ms,
        fr.stage_ms,
        fr.cover_ms,
        fr.cover_count,
        fr.rest_ms,
        fmt_cpu(cpu_pre),
        fmt_cpu(cpu_post),
    );
}

const DEFAULT_BOOT_FIRST_FRAME_PATH: &str = "/run/boot-first-frame";

/// Atomically write `/run/boot-first-frame` once per boot so `baseos-init`
/// (`spawn_deferred_services`) and `frontend-session` (`start_post_first_frame_tasks`)
/// release deferred background services and boot-log writes right after frame 1.
pub(crate) fn write_boot_first_frame_marker_to(path: &Path, uptime_ms: Option<u64>) {
    if path.exists() {
        return;
    }
    let content = match uptime_ms {
        Some(ms) => format!("{:.2}\n", ms as f64 / 1000.0),
        None => "1\n".to_string(),
    };
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, content.as_bytes()).is_ok() {
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

pub(crate) fn mark_boot_first_frame(uptime_ms: Option<u64>) {
    #[cfg(target_os = "linux")]
    {
        write_boot_first_frame_marker_to(Path::new(DEFAULT_BOOT_FIRST_FRAME_PATH), uptime_ms);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = uptime_ms;
    }
}

#[cfg(test)]
mod timing_tests {
    use super::{parse_proc_uptime_ms, write_boot_first_frame_marker_to};

    #[test]
    fn parse_proc_uptime_ms_handles_valid_and_invalid_inputs() {
        assert_eq!(parse_proc_uptime_ms("2.34 8.91\n"), Some(2340));
        assert_eq!(parse_proc_uptime_ms("0.00 0.00"), Some(0));
        assert_eq!(parse_proc_uptime_ms("12.345 40.00"), Some(12345));
        assert_eq!(parse_proc_uptime_ms(""), None);
        assert_eq!(parse_proc_uptime_ms("-1.0 0.0"), None);
        assert_eq!(parse_proc_uptime_ms("NaN 0.0"), None);
    }

    #[test]
    fn write_boot_first_frame_marker_writes_once_and_formats_seconds() {
        let dir = std::env::temp_dir().join(format!(
            "fluxui-boot-ff-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let p1 = dir.join("boot-first-frame");
        write_boot_first_frame_marker_to(&p1, Some(2340));
        assert_eq!(std::fs::read_to_string(&p1).unwrap(), "2.34\n");
        // Idempotent across respawns: must not overwrite an existing cold-boot marker.
        write_boot_first_frame_marker_to(&p1, Some(9990));
        assert_eq!(std::fs::read_to_string(&p1).unwrap(), "2.34\n");

        let p2 = dir.join("boot-first-frame-fallback");
        write_boot_first_frame_marker_to(&p2, None);
        assert_eq!(std::fs::read_to_string(&p2).unwrap(), "1\n");

        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Duration (in ms) of the cold-boot `fb0`-to-UI crossfade transition for each `AnimationSpeed`.
pub(crate) fn boot_crossfade_duration_ms(anim_speed: AnimationSpeed) -> u32 {
    match anim_speed {
        AnimationSpeed::Off => 0,
        AnimationSpeed::Fast => 100,
        AnimationSpeed::Full => 160,
    }
}

/// Duration (in ms) of the custom boot-animation-to-UI crossfade transition for each `AnimationSpeed`.
/// Longer than the cold-boot `fb0` handoff so the final animation frame dissolves gently into the UI.
pub(crate) fn boot_anim_crossfade_duration_ms(anim_speed: AnimationSpeed) -> u32 {
    match anim_speed {
        AnimationSpeed::Off => 0,
        AnimationSpeed::Fast => 240,
        AnimationSpeed::Full => 420,
    }
}

/// Fast exact division by 255 for `v` in `0..=65025` (matches `Canvas::div255`).
#[inline(always)]
fn div255(v: u32) -> u32 {
    (v + 1 + (v >> 8)) >> 8
}

/// Decode little-endian 32bpp XRGB8888 (`[B, G, R, X]`) `/dev/fb0` bytes into
/// FluxUI's `0xFFRRGGBB` pixel buffer (`SCREEN_W × SCREEN_H`).
///
/// Handles arbitrary row stride and resamples with nearest-neighbor if the fb0
/// resolution differs from `SCREEN_W × SCREEN_H`.
pub(crate) fn decode_fb0_xrgb8888_bytes(
    bytes: &[u8],
    fb_w: usize,
    fb_h: usize,
    stride_bytes: usize,
) -> Option<Vec<u32>> {
    if fb_w == 0 || fb_h == 0 || stride_bytes < fb_w.checked_mul(4)? {
        return None;
    }
    let needed = stride_bytes.checked_mul(fb_h)?;
    if bytes.len() < needed {
        return None;
    }

    // Fast path on little-endian targets: native 32bpp XRGB8888 ([B, G, R, X])
    // already matches `0xXXRRGGBB` as `u32`; bulk `memcpy` + alpha mask avoids
    // 3 MB pre-zeroing and per-byte shifts on write-combined framebuffer reads.
    #[cfg(target_endian = "little")]
    if fb_w == SCREEN_W && fb_h == SCREEN_H && stride_bytes == SCREEN_W * 4 {
        let count = SCREEN_W * SCREEN_H;
        let mut out = Vec::<u32>::with_capacity(count);
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.as_mut_ptr() as *mut u8, needed);
            out.set_len(count);
        }
        for px in &mut out {
            *px |= 0xFF00_0000;
        }
        return Some(out);
    }

    let mut out = vec![0xFF00_0000u32; SCREEN_W * SCREEN_H];
    if fb_w == SCREEN_W && fb_h == SCREEN_H {
        for y in 0..SCREEN_H {
            let row_off = y * stride_bytes;
            let dst_row = &mut out[y * SCREEN_W..(y + 1) * SCREEN_W];
            for (x, px) in dst_row.iter_mut().enumerate() {
                let off = row_off + x * 4;
                let b = bytes[off] as u32;
                let g = bytes[off + 1] as u32;
                let r = bytes[off + 2] as u32;
                *px = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            }
        }
    } else {
        for y in 0..SCREEN_H {
            let sy = y * fb_h / SCREEN_H;
            let row_off = sy * stride_bytes;
            let dst_row = &mut out[y * SCREEN_W..(y + 1) * SCREEN_W];
            for (x, px) in dst_row.iter_mut().enumerate() {
                let sx = x * fb_w / SCREEN_W;
                let off = row_off + sx * 4;
                let b = bytes[off] as u32;
                let g = bytes[off + 1] as u32;
                let r = bytes[off + 2] as u32;
                *px = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            }
        }
    }
    Some(out)
}

/// Snapshot `/dev/fb0` on Linux before clearing fb0 and opening KMSDRM.
/// Returns `None` on non-Linux hosts or if `/dev/fb0` is unavailable / non-32bpp.
pub(crate) fn capture_linux_fb0() -> Option<Vec<u32>> {
    #[cfg(target_os = "linux")]
    {
        use std::io::Read;
        use std::os::unix::io::AsRawFd;

        if let Ok(bpp_str) = std::fs::read_to_string("/sys/class/graphics/fb0/bits_per_pixel") {
            if bpp_str.trim().parse::<u32>().ok() != Some(32) {
                return None;
            }
        }

        let (fb_w, fb_h) = std::fs::read_to_string("/sys/class/graphics/fb0/virtual_size")
            .ok()
            .and_then(|s| {
                let mut parts = s.trim().split(',');
                let w = parts.next()?.parse::<usize>().ok()?;
                let h = parts.next()?.parse::<usize>().ok()?;
                Some((w, h))
            })
            .unwrap_or((SCREEN_W, SCREEN_H));

        let stride_bytes = std::fs::read_to_string("/sys/class/graphics/fb0/stride")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(fb_w.saturating_mul(4));

        if fb_w == 0
            || fb_h == 0
            || fb_w > 4096
            || fb_h > 4096
            || stride_bytes < fb_w.saturating_mul(4)
            || stride_bytes > 16384
        {
            return None;
        }

        let total = stride_bytes.checked_mul(fb_h)?;
        let mut f = std::fs::File::open("/dev/fb0").ok()?;

        // Prefer read-only `mmap` over `read()` so we skip the intermediate 3 MB
        // kernel `fb_read` buffer and let libc `memcpy` use wide NEON loads on ARM64.
        let mapped = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                total,
                libc::PROT_READ,
                libc::MAP_SHARED,
                f.as_raw_fd(),
                0,
            )
        };
        if mapped != libc::MAP_FAILED {
            let slice = unsafe { std::slice::from_raw_parts(mapped as *const u8, total) };
            let decoded = decode_fb0_xrgb8888_bytes(slice, fb_w, fb_h, stride_bytes);
            unsafe {
                let _ = libc::munmap(mapped, total);
            }
            return decoded;
        }

        let mut buf = vec![0u8; total];
        f.read_exact(&mut buf).ok()?;
        decode_fb0_xrgb8888_bytes(&buf, fb_w, fb_h, stride_bytes)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Linearly blend `from` -> `to` into `dst` with integer `alpha` in `0..=255`.
pub(crate) fn blend_boot_crossfade_pixels(dst: &mut [u32], from: &[u32], to: &[u32], alpha: u32) {
    let a = alpha.min(255);
    if a == 0 {
        dst.copy_from_slice(from);
        return;
    }
    if a == 255 {
        dst.copy_from_slice(to);
        return;
    }
    let inv = 255 - a;
    for (d, (&f, &t)) in dst.iter_mut().zip(from.iter().zip(to.iter())) {
        let fr = (f >> 16) & 0xFF;
        let fg = (f >> 8) & 0xFF;
        let fb = f & 0xFF;
        let tr = (t >> 16) & 0xFF;
        let tg = (t >> 8) & 0xFF;
        let tb = t & 0xFF;
        let r = div255(fr * inv + tr * a);
        let g = div255(fg * inv + tg * a);
        let b = div255(fb * inv + tb * a);
        *d = 0xFF00_0000 | (r << 16) | (g << 8) | b;
    }
}

/// Play a 60 FPS crossfade from `from_pixels` (or pure black if `None`)
/// into the currently rendered `canvas.pixels`.
///
/// When `from_boot_anim` is `true`, uses `boot_anim_crossfade_duration_ms` with
/// `smoothstep` easing for a gentle dissolve from the final boot-animation frame;
/// otherwise uses the snappier `boot_crossfade_duration_ms` with ease-out cubic.
pub(crate) fn play_boot_handoff_crossfade(
    sdl: &mut SdlVideo,
    canvas: &mut Canvas,
    from_pixels: Option<&[u32]>,
    anim_speed: AnimationSpeed,
    from_boot_anim: bool,
    from_preuploaded: bool,
    bg_fn: impl Fn(Instant) -> crate::sdl2::DynamicBgUniforms,
) {
    let duration_ms = if from_boot_anim {
        boot_anim_crossfade_duration_ms(anim_speed)
    } else {
        boot_crossfade_duration_ms(anim_speed)
    };
    if duration_ms == 0 {
        return;
    }
    let target = canvas.pixels.clone();
    let black_fallback: Vec<u32>;
    let from_matches = matches!(from_pixels, Some(buf) if buf.len() == target.len());
    let from: &[u32] = match from_pixels {
        Some(buf) if buf.len() == target.len() => buf,
        _ => {
            black_fallback = vec![0xFF00_0000u32; target.len()];
            &black_fallback
        }
    };
    let skip_from_upload = from_preuploaded && !from_boot_anim && from_matches;

    if matches!(
        sdl.present_boot_crossfade_with_bg(
            from,
            &target,
            duration_ms,
            true,
            skip_from_upload,
            bg_fn,
        ),
        Ok(true)
    ) {
        canvas.pixels.copy_from_slice(&target);
        return;
    }

    let mut elapsed_ms = 16.6f32;
    let mut last_frame = Instant::now();
    loop {
        let frame_t0 = Instant::now();
        let dt_ms = frame_t0
            .duration_since(last_frame)
            .as_secs_f32()
            .mul_add(1000.0, 0.0)
            .clamp(0.0, 33.4);
        last_frame = frame_t0;
        elapsed_ms += dt_ms;
        let progress = (elapsed_ms / duration_ms as f32).clamp(0.0, 1.0);
        let eased = progress * progress * (3.0 - 2.0 * progress);
        let alpha = (eased * 255.0).round() as u32;
        blend_boot_crossfade_pixels(&mut canvas.pixels, from, &target, alpha);
        let _ = sdl.present(&canvas.pixels);
        if progress >= 1.0 {
            break;
        }
        let elapsed_us = frame_t0.elapsed().as_micros() as u64;
        if elapsed_us < 16_600 {
            std::thread::sleep(std::time::Duration::from_micros(16_600 - elapsed_us));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        blend_boot_crossfade_pixels, boot_anim_crossfade_duration_ms, boot_crossfade_duration_ms,
        decode_fb0_xrgb8888_bytes,
    };
    use crate::canvas::{SCREEN_H, SCREEN_W};
    use flux_mod::AnimationSpeed;

    #[test]
    fn boot_crossfade_duration_tracks_animation_speed() {
        assert_eq!(boot_crossfade_duration_ms(AnimationSpeed::Off), 0);
        assert_eq!(boot_crossfade_duration_ms(AnimationSpeed::Fast), 100);
        assert_eq!(boot_crossfade_duration_ms(AnimationSpeed::Full), 160);
        assert_eq!(boot_anim_crossfade_duration_ms(AnimationSpeed::Off), 0);
        assert_eq!(boot_anim_crossfade_duration_ms(AnimationSpeed::Fast), 240);
        assert_eq!(boot_anim_crossfade_duration_ms(AnimationSpeed::Full), 420);
    }

    #[test]
    fn blend_boot_crossfade_pixels_interpolates_endpoints_and_midpoint() {
        let from = [0xFF00_0000, 0xFF10_2030];
        let to = [0xFFFF_FFFF, 0xFF90_A0B0];
        let mut dst = [0u32; 2];

        blend_boot_crossfade_pixels(&mut dst, &from, &to, 0);
        assert_eq!(dst, from);

        blend_boot_crossfade_pixels(&mut dst, &from, &to, 255);
        assert_eq!(dst, to);

        blend_boot_crossfade_pixels(&mut dst, &from, &to, 128);
        assert_eq!(dst[0], 0xFF80_8080);
        assert_eq!(dst[1], 0xFF50_6070);
    }

    #[test]
    fn decode_fb0_xrgb8888_bytes_converts_bgrx_and_rejects_short_buffers() {
        // 2x2 BGRX buffer with 4-byte extra padding per row (stride = 12)
        let mut raw = vec![0u8; 24];
        // Top-left (0, 0): R=0x12, G=0x34, B=0x56
        raw[0] = 0x56;
        raw[1] = 0x34;
        raw[2] = 0x12;
        raw[3] = 0x00;
        // Bottom-right (1, 1): R=0xAA, G=0xBB, B=0xCC
        raw[12 + 4] = 0xCC;
        raw[12 + 5] = 0xBB;
        raw[12 + 6] = 0xAA;
        raw[12 + 7] = 0x77;

        let decoded = decode_fb0_xrgb8888_bytes(&raw, 2, 2, 12).expect("valid 2x2 fb0");
        assert_eq!(decoded.len(), SCREEN_W * SCREEN_H);
        assert_eq!(decoded[0], 0xFF12_3456);
        assert_eq!(decoded[SCREEN_W * SCREEN_H - 1], 0xFFAA_BBCC);

        assert!(decode_fb0_xrgb8888_bytes(&raw[..10], 2, 2, 12).is_none());
        assert!(decode_fb0_xrgb8888_bytes(&raw, 0, 2, 12).is_none());
        assert!(decode_fb0_xrgb8888_bytes(&raw, 2, 2, 4).is_none());
    }

    #[test]
    fn decode_fb0_xrgb8888_bytes_fast_path_matches_full_canvas() {
        let stride = SCREEN_W * 4;
        let mut raw = vec![0u8; stride * SCREEN_H];
        // First pixel: B=0x56, G=0x34, R=0x12, X=0x00 -> 0xFF12_3456
        raw[0] = 0x56;
        raw[1] = 0x34;
        raw[2] = 0x12;
        raw[3] = 0x00;
        // Last pixel: B=0xCC, G=0xBB, R=0xAA, X=0x77 -> 0xFFAA_BBCC
        let last = (SCREEN_W * SCREEN_H - 1) * 4;
        raw[last] = 0xCC;
        raw[last + 1] = 0xBB;
        raw[last + 2] = 0xAA;
        raw[last + 3] = 0x77;

        let decoded =
            decode_fb0_xrgb8888_bytes(&raw, SCREEN_W, SCREEN_H, stride).expect("valid full fb0");
        assert_eq!(decoded.len(), SCREEN_W * SCREEN_H);
        assert_eq!(decoded[0], 0xFF12_3456);
        assert_eq!(decoded[SCREEN_W * SCREEN_H - 1], 0xFFAA_BBCC);
    }

    #[test]
    fn decode_pcm_wav_44100_stereo_parses_stereo_and_mono() {
        let mut wav = Vec::new();
        let samples: [i16; 4] = [1000, -1000, 2000, -2000];
        let data_len = (samples.len() * 2) as u32;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&44_100u32.to_le_bytes());
        wav.extend_from_slice(&(44_100u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            wav.extend_from_slice(&s.to_le_bytes());
        }
        assert_eq!(
            super::decode_pcm_wav_44100_stereo(&wav).as_deref(),
            Some(&samples[..])
        );
        assert!(super::decode_pcm_wav_44100_stereo(b"not a wav").is_none());
    }
}

#[cfg(test)]
mod display_trace_tests {
    use super::{parse_dri_fb_owners, parse_dri_state_summary, summarize_argb_frame};

    #[test]
    fn summarize_argb_frame_distinguishes_black_and_visible_content() {
        let black = vec![0xFF00_0000u32; 64 * 48];
        let s_black = summarize_argb_frame(&black, 64, 48);
        assert!(s_black.contains("non_black=0.0%"));
        assert!(s_black.contains("luma=0"));
        assert!(s_black.contains("ctr=#000000"));

        let mut bright = vec![0xFF10_2030u32; 64 * 48];
        bright[24 * 64 + 32] = 0xFFFF_8040;
        let s_bright = summarize_argb_frame(&bright, 64, 48);
        assert!(s_bright.contains("non_black=100.0%"));
        assert!(s_bright.contains("ctr=#ff8040"));
        assert!(s_bright.contains("tl=#102030"));
    }

    #[test]
    fn parse_dri_state_extracts_active_crtc_plane_and_fb_owner() {
        let state = "\
plane[57]: Smart0-win0
\tcrtc=video_port0
\tfb=123
\t\tallocated by = [fbcon]
\t\tformat=XR24 little-endian (0x34325258)
\t\tsize=1024x768
plane[60]: Esmart0-win0
\tcrtc=(null)
\tfb=0
crtc[74]: video_port0
\tenable=1
\tactive=1
\tmode: \"1024x768\": 60 65000 1024
";
        let summary = parse_dri_state_summary(state, None);
        assert_eq!(
            summary,
            "crtc=[video_port0:en=1,act=1,mode=1024x768] planes=[Smart0-win0(video_port0):fb=123[owner=fbcon,1024x768,XR24]]"
        );
    }

    #[test]
    fn parse_dri_state_falls_back_to_framebuffer_table_and_detects_empty_planes() {
        let fb_table = "\
framebuffer[140]:
\tallocated by = [fluxui]
\tformat=AR24 little-endian (0x34325241)
\tsize=1024x768
";
        let owners = parse_dri_fb_owners(fb_table);
        assert_eq!(
            owners.get(&140),
            Some(&("fluxui".to_string(), "1024x768".to_string(), "AR24".to_string()))
        );

        let state_fb_lookup = "\
plane[57]: Smart0-win0
\tcrtc=video_port0
\tfb=140
crtc[74]: video_port0
\tenable=1
\tactive=1
\tmode: \"1024x768\": 60 65000 1024
";
        assert_eq!(
            parse_dri_state_summary(state_fb_lookup, Some(fb_table)),
            "crtc=[video_port0:en=1,act=1,mode=1024x768] planes=[Smart0-win0(video_port0):fb=140[owner=fluxui,1024x768,AR24]]"
        );

        let state_blank = "\
plane[57]: Smart0-win0
\tcrtc=(null)
\tfb=0
crtc[74]: video_port0
\tenable=1
\tactive=0
";
        assert_eq!(
            parse_dri_state_summary(state_blank, None),
            "crtc=[video_port0:en=1,act=0,mode=?] planes=[NONE]"
        );
    }

    #[test]
    fn summarize_rgba_bottom_up_frame_reports_orientation_and_coverage() {
        let mut buf = vec![0u8; 4 * 4 * 4];
        // Bottom-left (0, 0): #112233
        buf[0..4].copy_from_slice(&[0x11, 0x22, 0x33, 0xFF]);
        // Top-left (0, 3): #AABBCC
        let tl_off = (3 * 4) * 4;
        buf[tl_off..tl_off + 4].copy_from_slice(&[0xAA, 0xBB, 0xCC, 0xFF]);
        // Center (2, 2): #ECF2F8
        let ctr_off = (2 * 4 + 2) * 4;
        buf[ctr_off..ctr_off + 4].copy_from_slice(&[0xEC, 0xF2, 0xF8, 0xFF]);

        let s = super::summarize_rgba_bottom_up_frame(&buf, 4, 4);
        assert!(s.contains("ctr=#ecf2f8"), "got {s}");
        assert!(s.contains("tl=#aabbcc"), "got {s}");
        assert!(s.contains("bl=#112233"), "got {s}");
        assert!(s.contains("non_black=18.8%"), "got {s}");
        assert_eq!(super::summarize_rgba_bottom_up_frame(&buf[..8], 4, 4), "empty");
    }
}
