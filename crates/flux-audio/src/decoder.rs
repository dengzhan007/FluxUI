//! Pure-Rust multi-format audio decoder (`OGG` / `MP3` / `WAV` via `symphonia`)
//! outputting `44.1 kHz` stereo `[f32; 2]` (`BgmTrack`) with a 30 MiB file cap.

use crate::sfx::SAMPLE_RATE;
use crate::wav::BgmTrack;
use std::fs::File;
use std::path::Path;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub const MAX_BGM_FILE_BYTES: u64 = 30 * 1024 * 1024;

pub fn decode_audio_file<P: AsRef<Path>>(path: P) -> Result<BgmTrack, String> {
    let path = path.as_ref();
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("failed to stat {}: {e}", path.display()))?;
    if meta.len() == 0 {
        return Err(format!("audio file is empty: {}", path.display()));
    }
    if meta.len() > MAX_BGM_FILE_BYTES {
        return Err(format!(
            "audio file exceeds 30 MiB limit ({} bytes): {}",
            meta.len(),
            path.display()
        ));
    }

    match decode_with_symphonia(path) {
        Ok(track) => Ok(track),
        Err(err) => {
            let is_wav = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("wav"));
            if is_wav {
                BgmTrack::load_file(path)
            } else {
                Err(err)
            }
        }
    }
}

fn decode_with_symphonia(path: &Path) -> Result<BgmTrack, String> {
    let file = File::open(path).map_err(|e| format!("failed to open {}: {e}", path.display()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("unsupported or corrupt audio {}: {e}", path.display()))?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| format!("no supported audio track in {}", path.display()))?;
    let track_id = track.id;
    let codec_params = track.codec_params.clone();

    let mut decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|e| format!("failed to create decoder for {}: {e}", path.display()))?;

    let mut source_rate = codec_params.sample_rate.unwrap_or(SAMPLE_RATE);
    let mut stereo: Vec<[f32; 2]> = Vec::new();
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(ref e))
                if e.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(err) => {
                if !stereo.is_empty() {
                    break;
                }
                return Err(format!("audio packet read error in {}: {err}", path.display()));
            }
        };

        if packet.track_id() != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(err) => {
                if !stereo.is_empty() {
                    break;
                }
                return Err(format!("audio decode error in {}: {err}", path.display()));
            }
        };

        let spec = *decoded.spec();
        source_rate = spec.rate.max(1);
        let channels = spec.channels.count();
        if channels == 0 {
            continue;
        }

        let needed = decoded.capacity() as u64;
        let buf = sample_buf.get_or_insert_with(|| SampleBuffer::<f32>::new(needed, spec));
        if buf.capacity() < decoded.frames() * channels {
            *buf = SampleBuffer::<f32>::new(needed, spec);
        }
        buf.copy_interleaved_ref(decoded);
        let samples = buf.samples();

        for chunk in samples.chunks_exact(channels) {
            let l = chunk[0].clamp(-1.0, 1.0);
            let r = if channels >= 2 {
                chunk[1].clamp(-1.0, 1.0)
            } else {
                l
            };
            stereo.push([l, r]);
        }
    }

    if stereo.is_empty() {
        return Err(format!("decoded zero audio frames from {}", path.display()));
    }

    let frames = if source_rate == SAMPLE_RATE {
        stereo
    } else {
        resample_linear(&stereo, source_rate, SAMPLE_RATE)
    };
    Ok(BgmTrack { frames })
}

fn resample_linear(input: &[[f32; 2]], src_rate: u32, dst_rate: u32) -> Vec<[f32; 2]> {
    if input.is_empty() || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    let out_len = ((input.len() as u64 * dst_rate as u64) / src_rate as u64).max(1) as usize;
    let ratio = src_rate as f64 / dst_rate as f64;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = (pos as usize).min(input.len() - 1);
        let next = (idx + 1).min(input.len() - 1);
        let frac = (pos - idx as f64) as f32;
        let l = input[idx][0] + (input[next][0] - input[idx][0]) * frac;
        let r = input[idx][1] + (input[next][1] - input[idx][1]) * frac;
        out.push([l, r]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_tmp_file(name: &str, data: &[u8]) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("fluxui_dec_{name}_{nanos}"));
        std::fs::write(&p, data).unwrap();
        p
    }

    #[test]
    fn decodes_valid_wav_and_rejects_corrupt_audio_gracefully() {
        // Minimal valid 16-bit mono 22050Hz WAV with 4 samples -> resampled to ~8 stereo frames
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36u32 + 8).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&22050u32.to_le_bytes());
        wav.extend_from_slice(&(22050u32 * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&8u32.to_le_bytes());
        for s in [0i16, 16384, -16384, 8192] {
            wav.extend_from_slice(&s.to_le_bytes());
        }

        let wav_path = make_tmp_file("valid.wav", &wav);
        let track = decode_audio_file(&wav_path).expect("valid wav should decode");
        assert!(track.frames.len() >= 6);
        let _ = std::fs::remove_file(&wav_path);

        let bad_path = make_tmp_file("corrupt.ogg", b"not-an-ogg-file-at-all");
        assert!(decode_audio_file(&bad_path).is_err());
        let _ = std::fs::remove_file(&bad_path);
    }
}
