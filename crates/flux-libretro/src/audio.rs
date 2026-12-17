//! Stateful stereo `i16` linear audio resampler (`core_hz -> 44100 Hz`).

pub const TARGET_AUDIO_RATE: u32 = 44_100;

/// Continuous-phase linear resampler for interleaved stereo `i16` PCM streams.
///
/// Preserves the last input sample and fractional phase across `audio_sample` /
/// `audio_sample_batch` callbacks so there are no clicks at chunk boundaries.
pub struct LinearResampler {
    in_rate: f64,
    out_rate: f64,
    step: f64,
    pos: f64,
    prev: [i16; 2],
    has_prev: bool,
}

impl LinearResampler {
    pub fn new(in_rate: f64, out_rate: u32) -> Self {
        let safe_in = if in_rate.is_finite() && in_rate > 1000.0 {
            in_rate
        } else {
            TARGET_AUDIO_RATE as f64
        };
        let safe_out = out_rate.max(8000) as f64;
        Self {
            in_rate: safe_in,
            out_rate: safe_out,
            step: safe_in / safe_out,
            pos: 0.0,
            prev: [0, 0],
            has_prev: false,
        }
    }

    pub fn set_input_rate(&mut self, in_rate: f64) {
        if in_rate.is_finite() && in_rate > 1000.0 && (in_rate - self.in_rate).abs() > 0.5 {
            self.in_rate = in_rate;
            self.step = self.in_rate / self.out_rate;
        }
    }

    pub fn reset(&mut self) {
        self.pos = 0.0;
        self.prev = [0, 0];
        self.has_prev = false;
    }

    /// Resample interleaved stereo `i16` frames `[L0, R0, L1, R1, ...]` and append to `out`.
    pub fn process_interleaved(&mut self, input: &[i16], out: &mut Vec<i16>) {
        let in_frames = input.len() / 2;
        if in_frames == 0 {
            return;
        }

        // Fast exact-rate passthrough when core already matches target sample rate.
        if (self.in_rate - self.out_rate).abs() < 1.0 {
            let valid = in_frames * 2;
            out.extend_from_slice(&input[..valid]);
            self.prev = [input[valid - 2], input[valid - 1]];
            self.has_prev = true;
            self.pos = 0.0;
            return;
        }

        if !self.has_prev {
            self.prev = [input[0], input[1]];
            self.pos = 0.0;
            self.has_prev = true;
        }

        let est_frames = ((in_frames as f64) / self.step).ceil() as usize + 2;
        out.reserve(est_frames * 2);

        let limit = (in_frames as f64) - 1.0;
        while self.pos < limit {
            let i0 = self.pos.floor() as isize;
            let frac = (self.pos - i0 as f64) as f32;
            let s0 = if i0 < 0 {
                self.prev
            } else {
                let idx = (i0 as usize) * 2;
                [input[idx], input[idx + 1]]
            };
            let i1 = (i0 + 1) as usize;
            let s1 = [input[i1 * 2], input[i1 * 2 + 1]];

            let l = s0[0] as f32 + (s1[0] as f32 - s0[0] as f32) * frac;
            let r = s0[1] as f32 + (s1[1] as f32 - s0[1] as f32) * frac;
            out.push(l.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16);
            out.push(r.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16);
            self.pos += self.step;
        }

        let last_off = (in_frames - 1) * 2;
        self.prev = [input[last_off], input[last_off + 1]];
        self.pos -= in_frames as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_gba_32768hz_to_44100hz_with_expected_length_and_bounds() {
        let mut resampler = LinearResampler::new(32_768.0, TARGET_AUDIO_RATE);
        let in_frames = 32_768usize;
        let mut input = Vec::with_capacity(in_frames * 2);
        for i in 0..in_frames {
            let t = i as f32 / 32_768.0;
            let l = ((t * 440.0 * std::f32::consts::TAU).sin() * 20_000.0) as i16;
            let r = ((t * 880.0 * std::f32::consts::TAU).sin() * 15_000.0) as i16;
            input.push(l);
            input.push(r);
        }

        // Feed in realistic ~548-frame chunks (1 GBA frame at ~59.73 fps) to test continuity.
        let mut out = Vec::new();
        for chunk in input.chunks(548 * 2) {
            resampler.process_interleaved(chunk, &mut out);
        }

        let out_frames = out.len() / 2;
        assert!(
            (out_frames as isize - 44_100).abs() <= 4,
            "expected ~44100 frames, got {out_frames}"
        );
        // Peak amplitude must never overshoot input bounds.
        let max_l = out.iter().step_by(2).map(|&v| v.unsigned_abs()).max().unwrap();
        let max_r = out
            .iter()
            .skip(1)
            .step_by(2)
            .map(|&v| v.unsigned_abs())
            .max()
            .unwrap();
        assert!(max_l <= 20_000 && max_l > 19_000, "max_l={max_l}");
        assert!(max_r <= 15_000 && max_r > 14_000, "max_r={max_r}");
    }

    #[test]
    fn exact_44100hz_is_bit_exact_passthrough() {
        let mut resampler = LinearResampler::new(44_100.0, TARGET_AUDIO_RATE);
        let input = vec![100i16, -200, 32767, -32768, 0, 42];
        let mut out = Vec::new();
        resampler.process_interleaved(&input, &mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn single_frame_audio_sample_streaming_works() {
        let mut resampler = LinearResampler::new(32_040.0, TARGET_AUDIO_RATE);
        let mut out = Vec::new();
        for i in 0..3204 {
            let s = ((i as f32 * 0.05).sin() * 12_000.0) as i16;
            resampler.process_interleaved(&[s, -s], &mut out);
        }
        let out_frames = out.len() / 2;
        assert!(
            (out_frames as isize - 4_410).abs() <= 4,
            "expected ~4410 frames, got {out_frames}"
        );
    }
}
