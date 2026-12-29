//! Procedural UI sound effects with selectable presets and optional per-event custom WAV overrides.

use crate::decoder::decode_audio_file;
use crate::wav::decode_wav;
use std::f32::consts::PI;
use std::path::Path;

pub const SAMPLE_RATE: u32 = 44_100;
/// Cap custom UI SFX duration at 4 seconds so accidentally uploaded long tracks stay responsive.
const MAX_CUSTOM_SFX_SAMPLES: usize = (SAMPLE_RATE as usize) * 4;
const MAX_CUSTOM_SFX_FILE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SfxKind {
    Tick,
    Confirm,
    Back,
    Toggle,
    CartInsert,
    ArcadeCoin,
    DiscSpin,
}

impl SfxKind {
    pub const ALL: [SfxKind; 7] = [
        SfxKind::Tick,
        SfxKind::Confirm,
        SfxKind::Back,
        SfxKind::Toggle,
        SfxKind::CartInsert,
        SfxKind::ArcadeCoin,
        SfxKind::DiscSpin,
    ];

    pub fn key(self) -> &'static str {
        match self {
            SfxKind::Tick => "tick",
            SfxKind::Confirm => "confirm",
            SfxKind::Back => "back",
            SfxKind::Toggle => "toggle",
            SfxKind::CartInsert => "cart_insert",
            SfxKind::ArcadeCoin => "arcade_coin",
            SfxKind::DiscSpin => "disc_spin",
        }
    }

    pub fn from_key(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tick" => Some(SfxKind::Tick),
            "confirm" => Some(SfxKind::Confirm),
            "back" => Some(SfxKind::Back),
            "toggle" => Some(SfxKind::Toggle),
            "cart_insert" => Some(SfxKind::CartInsert),
            "arcade_coin" => Some(SfxKind::ArcadeCoin),
            "disc_spin" => Some(SfxKind::DiscSpin),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SfxKind::Tick => "列表移动 (Tick)",
            SfxKind::Confirm => "确认进入 (Confirm)",
            SfxKind::Back => "返回上级 (Back)",
            SfxKind::Toggle => "开关切换 (Toggle)",
            SfxKind::CartInsert => "卡带插槽 (Cart Insert)",
            SfxKind::ArcadeCoin => "街机投币 (Arcade Coin)",
            SfxKind::DiscSpin => "光盘旋转 (Disc Spin)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SfxPreset {
    #[default]
    CrispWood,
    RetroChip,
    SoftMinimal,
}

impl SfxPreset {
    pub const ALL: [SfxPreset; 3] = [
        SfxPreset::CrispWood,
        SfxPreset::RetroChip,
        SfxPreset::SoftMinimal,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            SfxPreset::CrispWood => "crisp_wood",
            SfxPreset::RetroChip => "retro_chip",
            SfxPreset::SoftMinimal => "soft_minimal",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SfxPreset::CrispWood => "木质轻击 (默认)",
            SfxPreset::RetroChip => "复古芯片 (8-bit)",
            SfxPreset::SoftMinimal => "柔和极简 (水滴)",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "retro_chip" | "retro" | "chip" | "8bit" => SfxPreset::RetroChip,
            "soft_minimal" | "soft" | "minimal" => SfxPreset::SoftMinimal,
            _ => SfxPreset::CrispWood,
        }
    }
}

/// Pre-synthesized mono `44.1 kHz` UI sound effect bank (with optional custom WAV overrides).
pub struct SfxBank {
    tick: Vec<f32>,
    confirm: Vec<f32>,
    back: Vec<f32>,
    toggle: Vec<f32>,
    cart_insert: Vec<f32>,
    arcade_coin: Vec<f32>,
    disc_spin: Vec<f32>,
}

impl SfxBank {
    pub fn new() -> Self {
        Self::with_preset(SfxPreset::CrispWood)
    }

    pub fn with_preset(preset: SfxPreset) -> Self {
        match preset {
            SfxPreset::CrispWood => Self {
                tick: synth_tick(),
                confirm: synth_confirm(),
                back: synth_back(),
                toggle: synth_toggle(),
                cart_insert: synth_cart_insert(),
                arcade_coin: synth_arcade_coin(),
                disc_spin: synth_disc_spin(),
            },
            SfxPreset::RetroChip => Self {
                tick: synth_chip_tick(),
                confirm: synth_chip_confirm(),
                back: synth_chip_back(),
                toggle: synth_chip_toggle(),
                cart_insert: synth_cart_insert(),
                arcade_coin: synth_arcade_coin(),
                disc_spin: synth_disc_spin(),
            },
            SfxPreset::SoftMinimal => Self {
                tick: synth_soft_tick(),
                confirm: synth_soft_confirm(),
                back: synth_soft_back(),
                toggle: synth_soft_toggle(),
                cart_insert: synth_cart_insert(),
                arcade_coin: synth_arcade_coin(),
                disc_spin: synth_disc_spin(),
            },
        }
    }

    /// Build a bank from `preset` and overlay any valid custom `<sounds_dir>/<kind>.(wav|ogg|mp3)` files.
    pub fn load(preset: SfxPreset, sounds_dir: Option<&Path>) -> Self {
        Self::load_layered(preset, sounds_dir, None)
    }

    /// Build a bank from `preset`, overlay global `sounds_dir`, then overlay active theme `theme_sfx_dir`
    /// (`<theme_root>/sfx/<kind>.(wav|ogg|mp3)`).
    pub fn load_layered(
        preset: SfxPreset,
        sounds_dir: Option<&Path>,
        theme_sfx_dir: Option<&Path>,
    ) -> Self {
        let mut bank = Self::with_preset(preset);
        if let Some(dir) = sounds_dir {
            bank.overlay_dir(dir);
        }
        if let Some(dir) = theme_sfx_dir {
            bank.overlay_dir(dir);
        }
        bank
    }

    /// Overlay any valid `<dir>/<kind>.(wav|ogg|mp3)` files onto this bank.
    pub fn overlay_dir(&mut self, dir: &Path) {
        if !dir.is_dir() {
            return;
        }
        for kind in SfxKind::ALL {
            if let Some(mono) = load_custom_sfx_in_dir(dir, kind) {
                self.set_samples(kind, mono);
            }
        }
    }

    fn set_samples(&mut self, kind: SfxKind, samples: Vec<f32>) {
        if samples.is_empty() {
            return;
        }
        match kind {
            SfxKind::Tick => self.tick = samples,
            SfxKind::Confirm => self.confirm = samples,
            SfxKind::Back => self.back = samples,
            SfxKind::Toggle => self.toggle = samples,
            SfxKind::CartInsert => self.cart_insert = samples,
            SfxKind::ArcadeCoin => self.arcade_coin = samples,
            SfxKind::DiscSpin => self.disc_spin = samples,
        }
    }

    pub fn samples(&self, kind: SfxKind) -> &[f32] {
        match kind {
            SfxKind::Tick => &self.tick,
            SfxKind::Confirm => &self.confirm,
            SfxKind::Back => &self.back,
            SfxKind::Toggle => &self.toggle,
            SfxKind::CartInsert => &self.cart_insert,
            SfxKind::ArcadeCoin => &self.arcade_coin,
            SfxKind::DiscSpin => &self.disc_spin,
        }
    }
}

impl Default for SfxBank {
    fn default() -> Self {
        Self::new()
    }
}

fn load_custom_sfx_in_dir(dir: &Path, kind: SfxKind) -> Option<Vec<f32>> {
    let wav_path = dir.join(format!("{}.wav", kind.key()));
    if let Some(mono) = load_custom_wav_mono(&wav_path) {
        return Some(mono);
    }
    for ext in ["ogg", "mp3"] {
        let path = dir.join(format!("{}.{ext}", kind.key()));
        if let Some(mono) = load_custom_decoded_mono(&path) {
            return Some(mono);
        }
    }
    None
}

fn downmix_track_mono(frames: &[[f32; 2]]) -> Option<Vec<f32>> {
    if frames.is_empty() {
        return None;
    }
    let len = frames.len().min(MAX_CUSTOM_SFX_SAMPLES);
    let mut out = Vec::with_capacity(len);
    for frame in &frames[..len] {
        let m = ((frame[0] + frame[1]) * 0.5).clamp(-1.0, 1.0);
        out.push(if m.is_finite() { m } else { 0.0 });
    }
    Some(out)
}

fn load_custom_wav_mono(path: &Path) -> Option<Vec<f32>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_CUSTOM_SFX_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let track = decode_wav(&bytes).ok()?;
    downmix_track_mono(&track.frames)
}

fn load_custom_decoded_mono(path: &Path) -> Option<Vec<f32>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_CUSTOM_SFX_FILE_BYTES {
        return None;
    }
    let track = decode_audio_file(path).ok()?;
    downmix_track_mono(&track.frames)
}

/// Encode mono `44.1 kHz` float samples in `[-1.0, 1.0]` as a standard 16-bit PCM RIFF/WAVE payload.
pub fn encode_mono_wav(samples: &[f32]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let riff_len = 36u32.saturating_add(data_len);
    let byte_rate = SAMPLE_RATE * 2;
    let mut buf = Vec::with_capacity(44 + data_len as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_len.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes()); // block align
    buf.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_len.to_le_bytes());
    for &s in samples {
        let clamped = if s.is_finite() {
            s.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let q = (clamped * 32767.0) as i16;
        buf.extend_from_slice(&q.to_le_bytes());
    }
    buf
}

fn soft_loud(x: f32, drive: f32, peak: f32) -> f32 {
    (x * drive).tanh() * peak
}

/// Deterministic xorshift32 white noise in `[-1.0, 1.0]` for tactile mechanical transients.
fn next_noise(state: &mut u32) -> f32 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    (x as f32 / u32::MAX as f32) * 2.0 - 1.0
}

/// Crisp ~24 ms damped tactile wooden/mechanical click (Switch/Analogue-style navigation tick).
fn synth_tick() -> Vec<f32> {
    let sr = SAMPLE_RATE as f32;
    let len = (sr * 0.024) as usize;
    let mut out = Vec::with_capacity(len);
    let mut rng = 0x6C8E_9CF5u32;
    let mut lp = 0.0f32;
    let alpha = 0.34f32;

    for i in 0..len {
        let dt = i as f32 / sr;
        let attack = (i as f32 / 14.0).min(1.0);

        let n = next_noise(&mut rng);
        lp += alpha * (n - lp);
        let click = lp * (-dt * 420.0).exp() * 0.28;

        let body_env = attack * (-dt * 185.0).exp();
        let overtone_env = attack * (-dt * 320.0).exp();
        let body = (2.0 * PI * 1180.0 * dt).sin() * 0.62 * body_env
            + (2.0 * PI * 2360.0 * dt).sin() * 0.16 * overtone_env;

        out.push(soft_loud(click + body, 1.2, 0.68));
    }
    out
}

fn synth_confirm() -> Vec<f32> {
    let len = (SAMPLE_RATE as f32 * 0.130) as usize;
    let mut out = Vec::with_capacity(len);
    let mut p1 = 0.0f32;
    let mut p2 = 0.0f32;
    let split = len * 42 / 100;
    for i in 0..len {
        let t = i as f32 / len as f32;
        let attack = (i as f32 / 60.0).min(1.0);
        let env = attack * (1.0 - t).powf(1.2);
        p1 += 2.0 * PI * 523.25 / SAMPLE_RATE as f32; // C5
        p2 += 2.0 * PI * 659.25 / SAMPLE_RATE as f32; // E5
        let mix = if i < split {
            p1.sin() * 0.90
        } else {
            let blend = ((i - split) as f32 / 180.0).min(1.0);
            p1.sin() * (1.0 - blend) * 0.45 + p2.sin() * blend
        };
        out.push(soft_loud(mix * env, 2.4, 0.96));
    }
    out
}

/// Warm ~88 ms two-note descending marimba chime (E5 -> B4), pairing cleanly with Confirm (C5 -> E5).
fn synth_back() -> Vec<f32> {
    let sr = SAMPLE_RATE as f32;
    let len = (sr * 0.088) as usize;
    let mut out = Vec::with_capacity(len);
    let note2_start = (sr * 0.032) as usize;

    for i in 0..len {
        let dt1 = i as f32 / sr;
        let atk1 = (i as f32 / 36.0).min(1.0);
        let env1 = atk1 * (-dt1 * 52.0).exp();
        let n1 = ((2.0 * PI * 659.25 * dt1).sin() * 0.82
            + (2.0 * PI * 1318.50 * dt1).sin() * 0.12 * (-dt1 * 120.0).exp())
            * env1
            * 0.56;

        let n2 = if i >= note2_start {
            let k = i - note2_start;
            let dt2 = k as f32 / sr;
            let atk2 = (k as f32 / 40.0).min(1.0);
            let env2 = atk2 * (-dt2 * 44.0).exp();
            ((2.0 * PI * 493.88 * dt2).sin() * 0.86
                + (2.0 * PI * 987.77 * dt2).sin() * 0.10 * (-dt2 * 110.0).exp())
                * env2
                * 0.64
        } else {
            0.0
        };

        out.push(soft_loud(n1 + n2, 1.25, 0.76));
    }
    out
}

fn synth_toggle() -> Vec<f32> {
    let len = (SAMPLE_RATE as f32 * 0.090) as usize;
    let mut out = Vec::with_capacity(len);
    let mut p1 = 0.0f32;
    let mut p2 = 0.0f32;
    for i in 0..len {
        let t = i as f32 / len as f32;
        p1 += 2.0 * PI * 587.33 / SAMPLE_RATE as f32; // D5
        p2 += 2.0 * PI * 1174.66 / SAMPLE_RATE as f32;
        let attack = (i as f32 / 50.0).min(1.0);
        let env = attack * (1.0 - t).powf(1.3);
        out.push(soft_loud((p1.sin() * 0.78 + p2.sin() * 0.22) * env, 2.4, 0.96));
    }
    out
}

/// Band-limited soft square wave (odd harmonics 1, 3, 5) for warm 8-bit chiptune preset.
fn chip_square(phase: f32) -> f32 {
    phase.sin() * 0.72 + (phase * 3.0).sin() * 0.22 + (phase * 5.0).sin() * 0.08
}

fn synth_chip_tick() -> Vec<f32> {
    let sr = SAMPLE_RATE as f32;
    let len = (sr * 0.028) as usize;
    let mut out = Vec::with_capacity(len);
    let mut phase = 0.0f32;
    for i in 0..len {
        let dt = i as f32 / sr;
        let freq = if i < len / 2 { 1318.5 } else { 1568.0 }; // E6 -> G6 blip
        phase += 2.0 * PI * freq / sr;
        let env = (i as f32 / 16.0).min(1.0) * (-dt * 120.0).exp();
        out.push(soft_loud(chip_square(phase) * env * 0.55, 1.3, 0.64));
    }
    out
}

fn synth_chip_confirm() -> Vec<f32> {
    let sr = SAMPLE_RATE as f32;
    let len = (sr * 0.135) as usize;
    let mut out = Vec::with_capacity(len);
    let mut phase = 0.0f32;
    let s1 = len / 3;
    let s2 = (len * 2) / 3;
    for i in 0..len {
        let t = i as f32 / len as f32;
        let freq = if i < s1 {
            523.25 // C5
        } else if i < s2 {
            659.25 // E5
        } else {
            783.99 // G5
        };
        phase += 2.0 * PI * freq / sr;
        let env = (i as f32 / 24.0).min(1.0) * (1.0 - t).powf(0.9);
        out.push(soft_loud(chip_square(phase) * env * 0.62, 1.4, 0.76));
    }
    out
}

fn synth_chip_back() -> Vec<f32> {
    let sr = SAMPLE_RATE as f32;
    let len = (sr * 0.096) as usize;
    let mut out = Vec::with_capacity(len);
    let mut phase = 0.0f32;
    let half = len / 2;
    for i in 0..len {
        let t = i as f32 / len as f32;
        let freq = if i < half { 587.33 } else { 392.00 }; // D5 -> G4
        phase += 2.0 * PI * freq / sr;
        let env = (i as f32 / 24.0).min(1.0) * (1.0 - t).powf(1.1);
        out.push(soft_loud(chip_square(phase) * env * 0.58, 1.35, 0.72));
    }
    out
}

fn synth_chip_toggle() -> Vec<f32> {
    let sr = SAMPLE_RATE as f32;
    let len = (sr * 0.064) as usize;
    let mut out = Vec::with_capacity(len);
    let mut phase = 0.0f32;
    for i in 0..len {
        let t = i as f32 / len as f32;
        let freq = 660.0 + 330.0 * t;
        phase += 2.0 * PI * freq / sr;
        let env = (i as f32 / 20.0).min(1.0) * (1.0 - t).powf(1.2);
        out.push(soft_loud(chip_square(phase) * env * 0.56, 1.3, 0.70));
    }
    out
}

fn synth_soft_tick() -> Vec<f32> {
    let sr = SAMPLE_RATE as f32;
    let len = (sr * 0.032) as usize;
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let dt = i as f32 / sr;
        let env = (i as f32 / 32.0).min(1.0) * (-dt * 140.0).exp();
        let s = (2.0 * PI * 740.0 * dt).sin() * 0.80 + (2.0 * PI * 1480.0 * dt).sin() * 0.14;
        out.push(soft_loud(s * env, 1.1, 0.56));
    }
    out
}

fn synth_soft_confirm() -> Vec<f32> {
    let sr = SAMPLE_RATE as f32;
    let len = (sr * 0.140) as usize;
    let mut out = Vec::with_capacity(len);
    let n2 = (sr * 0.042) as usize;
    for i in 0..len {
        let dt1 = i as f32 / sr;
        let s1 = (2.0 * PI * 440.0 * dt1).sin() * (i as f32 / 55.0).min(1.0) * (-dt1 * 34.0).exp();
        let s2 = if i >= n2 {
            let k = i - n2;
            let dt2 = k as f32 / sr;
            (2.0 * PI * 659.25 * dt2).sin() * (k as f32 / 55.0).min(1.0) * (-dt2 * 28.0).exp()
        } else {
            0.0
        };
        out.push(soft_loud(s1 * 0.55 + s2 * 0.65, 1.15, 0.72));
    }
    out
}

fn synth_soft_back() -> Vec<f32> {
    let sr = SAMPLE_RATE as f32;
    let len = (sr * 0.100) as usize;
    let mut out = Vec::with_capacity(len);
    let n2 = (sr * 0.036) as usize;
    for i in 0..len {
        let dt1 = i as f32 / sr;
        let s1 = (2.0 * PI * 523.25 * dt1).sin() * (i as f32 / 48.0).min(1.0) * (-dt1 * 48.0).exp();
        let s2 = if i >= n2 {
            let k = i - n2;
            let dt2 = k as f32 / sr;
            (2.0 * PI * 392.0 * dt2).sin() * (k as f32 / 48.0).min(1.0) * (-dt2 * 40.0).exp()
        } else {
            0.0
        };
        out.push(soft_loud(s1 * 0.52 + s2 * 0.60, 1.15, 0.68));
    }
    out
}

fn synth_soft_toggle() -> Vec<f32> {
    let sr = SAMPLE_RATE as f32;
    let len = (sr * 0.080) as usize;
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let dt = i as f32 / sr;
        let env = (i as f32 / 40.0).min(1.0) * (-dt * 45.0).exp();
        let s = (2.0 * PI * 523.25 * dt).sin() * 0.78 + (2.0 * PI * 1046.5 * dt).sin() * 0.12;
        out.push(soft_loud(s * env, 1.15, 0.66));
    }
    out
}

/// Cartridge rail slide + two-stage ABS mechanical seating click (inspired by linkslot).
fn synth_cart_insert() -> Vec<f32> {
    let sr = SAMPLE_RATE as f32;
    let len = (sr * 0.185) as usize;
    let mut out = Vec::with_capacity(len);
    let mut rng = 0x9E37_79B9u32;

    let mut bp_low = 0.0f32;
    let mut bp_band = 0.0f32;

    let seat_start = (sr * 0.105) as usize;
    let latch_start = (sr * 0.128) as usize;

    for i in 0..len {
        let sec = i as f32 / sr;
        let mut sig = 0.0f32;

        if sec < 0.108 {
            let u = (sec / 0.108).clamp(0.0, 1.0);
            let fc = 850.0 + 2550.0 * u * u;
            let f = (2.0 * (PI * fc / sr).sin()).clamp(0.02, 0.85);
            let q = 0.45;
            let n = next_noise(&mut rng);
            bp_low += f * bp_band;
            let high = n - bp_low - q * bp_band;
            bp_band += f * high;
            let env = (u / 0.12).min(1.0) * (1.0 - ((u - 0.75).max(0.0) / 0.25));
            sig += bp_band * env * 0.34;
        }

        if i >= seat_start {
            let dt = (i - seat_start) as f32 / sr;
            let noise_env = (-dt * 140.0).exp();
            let thump_env = (-dt * 42.0).exp();
            let modal_env = (-dt * 75.0).exp();
            let thump = (2.0 * PI * 175.0 * dt).sin() * 0.46
                + (2.0 * PI * 620.0 * dt).sin() * 0.24;
            let modal = (2.0 * PI * 1550.0 * dt).sin() * 0.28
                + (2.0 * PI * 3050.0 * dt).sin() * 0.18;
            sig += next_noise(&mut rng) * noise_env * 0.32 + thump * thump_env + modal * modal_env;
        }

        if i >= latch_start {
            let dt = (i - latch_start) as f32 / sr;
            let click_env = (-dt * 190.0).exp();
            let ring_env = (-dt * 95.0).exp();
            let ring = (2.0 * PI * 2050.0 * dt).sin() * 0.26
                + (2.0 * PI * 3250.0 * dt).sin() * 0.20
                + (2.0 * PI * 4150.0 * dt).sin() * 0.12;
            sig += next_noise(&mut rng) * click_env * 0.26 + ring * ring_env;
        }

        out.push(soft_loud(sig, 2.2, 0.96));
    }
    out
}

/// Arcade coin-drop microswitch + dual-hit metallic chime (inspired by linkslot).
fn synth_arcade_coin() -> Vec<f32> {
    let sr = SAMPLE_RATE as f32;
    let len = (sr * 0.195) as usize;
    let mut out = Vec::with_capacity(len);
    let mut rng = 0x51F2_A3D7u32;
    let hit2_start = (sr * 0.036) as usize;

    for i in 0..len {
        let dt = i as f32 / sr;
        let mut sig = 0.0f32;

        if dt < 0.018 {
            let env = (-dt * 260.0).exp();
            sig += next_noise(&mut rng) * env * 0.32;
        }

        let env1 = (-dt * 22.0).exp();
        sig += ((2.0 * PI * 2860.0 * dt).sin() * 0.34
            + (2.0 * PI * 4390.0 * dt).sin() * 0.22
            + (2.0 * PI * 6215.0 * dt).sin() * 0.14)
            * env1;

        if i >= hit2_start {
            let dt2 = (i - hit2_start) as f32 / sr;
            let env2 = (-dt2 * 18.0).exp();
            sig += ((2.0 * PI * 3120.0 * dt2).sin() * 0.30
                + (2.0 * PI * 4760.0 * dt2).sin() * 0.20
                + (2.0 * PI * 7840.0 * dt2).sin() * 0.10)
                * env2;
        }

        out.push(soft_loud(sig, 2.0, 0.94));
    }
    out
}

/// Subtle optical disc drive spin-up hum + laser focus chirp.
fn synth_disc_spin() -> Vec<f32> {
    let sr = SAMPLE_RATE as f32;
    let len = (sr * 0.220) as usize;
    let mut out = Vec::with_capacity(len);
    let mut motor_phase = 0.0f32;
    let mut chirp_phase = 0.0f32;

    for i in 0..len {
        let t = i as f32 / len as f32;
        let motor_freq = 135.0 + 210.0 * t * t;
        motor_phase += 2.0 * PI * motor_freq / sr;
        let motor_env = (t / 0.18).min(1.0) * (1.0 - t).powf(0.85);
        let motor = (motor_phase.sin() * 0.65 + (motor_phase * 2.0).sin() * 0.25) * motor_env * 0.38;

        let mut chirp = 0.0f32;
        if (0.28..0.68).contains(&t) {
            let u = (t - 0.28) / 0.40;
            let cf = 980.0 + 520.0 * (u * PI).sin();
            chirp_phase += 2.0 * PI * cf / sr;
            let cenv = (u * PI).sin().powf(1.4);
            chirp = chirp_phase.sin() * cenv * 0.22;
        }

        out.push(soft_loud(motor + chirp, 2.1, 0.90));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn procedural_sfx_presets_are_bounded_and_non_empty() {
        for preset in SfxPreset::ALL {
            let bank = SfxBank::with_preset(preset);
            for kind in SfxKind::ALL {
                let s = bank.samples(kind);
                assert!(!s.is_empty());
                assert!(s.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
            }
        }
    }

    #[test]
    fn custom_wav_override_and_encoder_roundtrip() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("fluxui_sfx_test_{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();

        let custom_samples = vec![0.25f32, -0.25, 0.5, -0.5, 0.125, -0.125];
        let wav_bytes = encode_mono_wav(&custom_samples);
        std::fs::write(dir.join("tick.wav"), &wav_bytes).unwrap();

        let bank = SfxBank::load(SfxPreset::RetroChip, Some(&dir));
        assert_eq!(bank.samples(SfxKind::Tick).len(), custom_samples.len());
        assert!((bank.samples(SfxKind::Tick)[2] - 0.5).abs() < 0.01);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
