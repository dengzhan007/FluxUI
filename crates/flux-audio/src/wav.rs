//! Minimal pure-Rust RIFF/WAVE PCM decoder with linear resampling to 44.1 kHz stereo.

use crate::sfx::SAMPLE_RATE;
use std::fs;
use std::path::Path;

/// Decoded stereo `44.1 kHz` BGM track (`[left, right]` frames in `-1.0..=1.0`).
#[derive(Debug, Clone)]
pub struct BgmTrack {
    pub frames: Vec<[f32; 2]>,
}

impl BgmTrack {
    pub fn load_file<P: AsRef<Path>>(path: P) -> Result<Self, String> {
        let bytes = fs::read(path.as_ref())
            .map_err(|e| format!("failed to read {}: {e}", path.as_ref().display()))?;
        decode_wav(&bytes)
    }
}

pub fn decode_wav(bytes: &[u8]) -> Result<BgmTrack, String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }

    let mut pos = 12usize;
    let mut fmt_tag: Option<u16> = None;
    let mut channels: u16 = 0;
    let mut sample_rate: u32 = 0;
    let mut bits_per_sample: u16 = 0;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let payload_start = pos + 8;
        let payload_end = payload_start.saturating_add(chunk_len).min(bytes.len());

        if chunk_id == b"fmt " && payload_end - payload_start >= 16 {
            let fmt = &bytes[payload_start..payload_end];
            fmt_tag = Some(u16::from_le_bytes([fmt[0], fmt[1]]));
            channels = u16::from_le_bytes([fmt[2], fmt[3]]);
            sample_rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
            bits_per_sample = u16::from_le_bytes([fmt[14], fmt[15]]);
        } else if chunk_id == b"data" {
            data_slice = Some(&bytes[payload_start..payload_end]);
        }

        // RIFF chunks are padded to even byte boundaries.
        pos = payload_start.saturating_add(chunk_len + (chunk_len & 1));
    }

    let fmt = fmt_tag.ok_or_else(|| "missing WAV fmt chunk".to_string())?;
    let raw = data_slice.ok_or_else(|| "missing WAV data chunk".to_string())?;
    if channels == 0 || sample_rate == 0 {
        return Err("invalid WAV channel count or sample rate".into());
    }

    let bytes_per_sample = (bits_per_sample / 8) as usize;
    if bytes_per_sample == 0 {
        return Err("invalid WAV bits_per_sample".into());
    }
    let frame_bytes = bytes_per_sample * channels as usize;
    let frame_count = raw.len() / frame_bytes;
    if frame_count == 0 {
        return Err("empty WAV data chunk".into());
    }

    let mut stereo = Vec::with_capacity(frame_count);
    for f in 0..frame_count {
        let base = f * frame_bytes;
        let left = read_sample(&raw[base..base + bytes_per_sample], fmt, bits_per_sample)?;
        let right = if channels >= 2 {
            let r_off = base + bytes_per_sample;
            read_sample(&raw[r_off..r_off + bytes_per_sample], fmt, bits_per_sample)?
        } else {
            left
        };
        stereo.push([left, right]);
    }

    let frames = if sample_rate == SAMPLE_RATE {
        stereo
    } else {
        resample_linear(&stereo, sample_rate, SAMPLE_RATE)
    };

    Ok(BgmTrack { frames })
}

fn read_sample(slice: &[u8], fmt: u16, bits: u16) -> Result<f32, String> {
    match (fmt, bits) {
        (1, 8) => Ok((slice[0] as f32 - 128.0) / 128.0),
        (1, 16) => Ok(i16::from_le_bytes([slice[0], slice[1]]) as f32 / 32768.0),
        (1, 24) => {
            let sign = if slice[2] & 0x80 != 0 { 0xFF } else { 0x00 };
            let v = i32::from_le_bytes([slice[0], slice[1], slice[2], sign]);
            Ok(v as f32 / 8_388_608.0)
        }
        (1, 32) => Ok(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]) as f32
            / 2_147_483_648.0),
        (3, 32) => {
            let v = f32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]);
            Ok(if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 })
        }
        _ => Err(format!("unsupported WAV format={fmt} bits={bits}")),
    }
}

fn resample_linear(src: &[[f32; 2]], src_rate: u32, dst_rate: u32) -> Vec<[f32; 2]> {
    if src.len() <= 1 || src_rate == dst_rate {
        return src.to_vec();
    }
    let out_len = ((src.len() as u64 * dst_rate as u64) / src_rate as u64).max(1) as usize;
    let ratio = src_rate as f64 / dst_rate as f64;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = (pos as usize).min(src.len() - 1);
        let next = (idx + 1).min(src.len() - 1);
        let frac = (pos - idx as f64) as f32;
        let l = src[idx][0] + (src[next][0] - src[idx][0]) * frac;
        let r = src[idx][1] + (src[next][1] - src[idx][1]) * frac;
        out.push([l, r]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_pcm16_wav(sample_rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let riff_len = 36 + data_len;
        let byte_rate = sample_rate * channels as u32 * 2;
        let block_align = channels * 2;
        let mut buf = Vec::with_capacity(44 + data_len as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&riff_len.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&16u16.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_len.to_le_bytes());
        for &s in samples {
            buf.extend_from_slice(&s.to_le_bytes());
        }
        buf
    }

    #[test]
    fn decodes_mono_wav_and_resamples_to_44100_stereo() {
        let raw = make_pcm16_wav(22_050, 1, &[16384, -16384, 8192, -8192]);
        let track = decode_wav(&raw).expect("valid WAV");
        assert_eq!(track.frames.len(), 8);
        assert!((track.frames[0][0] - 0.5).abs() < 0.01);
        assert!((track.frames[0][0] - track.frames[0][1]).abs() < 1e-6);
    }

    #[test]
    fn rejects_invalid_wav_cleanly() {
        assert!(decode_wav(b"not a wav").is_err());
    }
}
