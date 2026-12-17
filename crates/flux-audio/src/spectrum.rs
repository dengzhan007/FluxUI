//! Pure-Rust 3-band first-order IIR + RMS `SpectrumAnalyzer` and 20-30 Hz LED throttler.

use std::time::{Duration, Instant};

/// Normalized 0..=100 audio energy frame matching `baseos-ledd` `audio <lvl> <bass> <mid> <treb>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SpectrumFrame {
    pub level: u8,
    pub bass: u8,
    pub mid: u8,
    pub treble: u8,
}

/// Lightweight 3-band first-order filter + windowed RMS envelope analyzer (zero FFT dependencies).
#[derive(Debug, Clone)]
pub struct SpectrumAnalyzer {
    alpha_bass: f32,
    alpha_mid: f32,
    lp_bass: f32,
    lp_mid: f32,

    window_size: usize,
    acc_count: usize,
    sum_total: f32,
    sum_bass: f32,
    sum_mid: f32,
    sum_treble: f32,

    env_total: f32,
    env_bass: f32,
    env_mid: f32,
    env_treble: f32,
    latest: SpectrumFrame,
}

impl SpectrumAnalyzer {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000) as f32;
        let alpha_bass = 1.0 - (-2.0 * std::f32::consts::PI * 200.0 / sr).exp();
        let alpha_mid = 1.0 - (-2.0 * std::f32::consts::PI * 2000.0 / sr).exp();
        // ~23 ms window at 44.1 kHz
        let window_size = (sr * 0.023).round().max(64.0) as usize;

        Self {
            alpha_bass,
            alpha_mid,
            lp_bass: 0.0,
            lp_mid: 0.0,
            window_size,
            acc_count: 0,
            sum_total: 0.0,
            sum_bass: 0.0,
            sum_mid: 0.0,
            sum_treble: 0.0,
            env_total: 0.0,
            env_bass: 0.0,
            env_mid: 0.0,
            env_treble: 0.0,
            latest: SpectrumFrame::default(),
        }
    }

    /// Feed mono PCM samples in `-1.0..=1.0`.
    pub fn push_mono(&mut self, samples: &[f32]) {
        for &x in samples {
            let x = if x.is_finite() { x } else { 0.0 };
            self.lp_bass += self.alpha_bass * (x - self.lp_bass);
            self.lp_mid += self.alpha_mid * (x - self.lp_mid);

            let bass = self.lp_bass;
            let mid = self.lp_mid - self.lp_bass;
            let treble = x - self.lp_mid;

            self.sum_total += x * x;
            self.sum_bass += bass * bass;
            self.sum_mid += mid * mid;
            self.sum_treble += treble * treble;
            self.acc_count += 1;

            if self.acc_count >= self.window_size {
                self.flush_window();
            }
        }
    }

    fn flush_window(&mut self) {
        let n = self.acc_count.max(1) as f32;
        let rms_total = (self.sum_total / n).sqrt();
        let rms_bass = (self.sum_bass / n).sqrt();
        let rms_mid = (self.sum_mid / n).sqrt();
        let rms_treble = (self.sum_treble / n).sqrt();

        self.env_total = smooth_env(self.env_total, rms_total);
        self.env_bass = smooth_env(self.env_bass, rms_bass);
        self.env_mid = smooth_env(self.env_mid, rms_mid);
        self.env_treble = smooth_env(self.env_treble, rms_treble);

        self.latest = SpectrumFrame {
            level: rms_to_u8(self.env_total, 2.2),
            bass: rms_to_u8(self.env_bass, 2.6),
            mid: rms_to_u8(self.env_mid, 2.8),
            treble: rms_to_u8(self.env_treble, 3.2),
        };

        self.acc_count = 0;
        self.sum_total = 0.0;
        self.sum_bass = 0.0;
        self.sum_mid = 0.0;
        self.sum_treble = 0.0;
    }

    pub fn latest(&self) -> SpectrumFrame {
        self.latest
    }

    pub fn reset(&mut self) {
        self.lp_bass = 0.0;
        self.lp_mid = 0.0;
        self.acc_count = 0;
        self.sum_total = 0.0;
        self.sum_bass = 0.0;
        self.sum_mid = 0.0;
        self.sum_treble = 0.0;
        self.env_total = 0.0;
        self.env_bass = 0.0;
        self.env_mid = 0.0;
        self.env_treble = 0.0;
        self.latest = SpectrumFrame::default();
    }
}

fn smooth_env(prev: f32, target: f32) -> f32 {
    let coeff = if target >= prev { 0.50 } else { 0.22 };
    prev + (target - prev) * coeff
}

fn rms_to_u8(rms: f32, gain: f32) -> u8 {
    let norm = (rms * gain).clamp(0.0, 1.0).powf(0.75);
    (norm * 100.0).round().clamp(0.0, 100.0) as u8
}

/// Rate-limiter keeping `/run/baseos-led.sock` `audio` updates within 20-30 Hz (33-50 ms).
#[derive(Debug, Clone)]
pub struct LedAudioThrottler {
    min_interval: Duration,
    last_sent: Option<Instant>,
}

impl LedAudioThrottler {
    /// Default 40 ms interval (25 Hz), centered in the 20-30 Hz UART1 safe band.
    pub fn default_25hz() -> Self {
        Self::new(Duration::from_millis(40))
    }

    pub fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            last_sent: None,
        }
    }

    pub fn should_send(&mut self, now: Instant) -> bool {
        match self.last_sent {
            Some(prev) if now.duration_since(prev) < self.min_interval => false,
            _ => {
                self.last_sent = Some(now);
                true
            }
        }
    }

    pub fn reset(&mut self) {
        self.last_sent = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    fn sine_wave(freq_hz: f32, sample_rate: u32, len: usize, amp: f32) -> Vec<f32> {
        (0..len)
            .map(|i| (2.0 * PI * freq_hz * i as f32 / sample_rate as f32).sin() * amp)
            .collect()
    }

    #[test]
    fn spectrum_analyzer_separates_bass_mid_and_treble() {
        let sr = 44_100;
        let len = 8_820; // 200 ms

        let mut bass_analyzer = SpectrumAnalyzer::new(sr);
        bass_analyzer.push_mono(&sine_wave(80.0, sr, len, 0.7));
        let bass_frame = bass_analyzer.latest();
        assert!(bass_frame.level > 20);
        assert!(bass_frame.bass > bass_frame.mid);
        assert!(bass_frame.bass > bass_frame.treble);

        let mut mid_analyzer = SpectrumAnalyzer::new(sr);
        mid_analyzer.push_mono(&sine_wave(800.0, sr, len, 0.7));
        let mid_frame = mid_analyzer.latest();
        assert!(mid_frame.mid > mid_frame.bass);
        assert!(mid_frame.mid > mid_frame.treble);

        let mut treble_analyzer = SpectrumAnalyzer::new(sr);
        treble_analyzer.push_mono(&sine_wave(6_000.0, sr, len, 0.7));
        let treble_frame = treble_analyzer.latest();
        assert!(treble_frame.treble > treble_frame.bass);
        assert!(treble_frame.treble > treble_frame.mid);
    }

    #[test]
    fn spectrum_analyzer_silence_returns_zero() {
        let mut analyzer = SpectrumAnalyzer::new(44_100);
        analyzer.push_mono(&vec![0.0; 4096]);
        assert_eq!(analyzer.latest(), SpectrumFrame::default());
    }

    #[test]
    fn led_throttler_enforces_20_to_30_hz_cadence() {
        let mut throttler = LedAudioThrottler::default_25hz();
        let t0 = Instant::now();
        assert!(throttler.should_send(t0));
        assert!(!throttler.should_send(t0 + Duration::from_millis(16)));
        assert!(!throttler.should_send(t0 + Duration::from_millis(33)));
        assert!(throttler.should_send(t0 + Duration::from_millis(40)));
        assert!(!throttler.should_send(t0 + Duration::from_millis(60)));
        assert!(throttler.should_send(t0 + Duration::from_millis(80)));
    }
}
