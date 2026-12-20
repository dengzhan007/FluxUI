//! Procedural UI sound effects (zero external asset dependencies).

use std::f32::consts::PI;

pub const SAMPLE_RATE: u32 = 44_100;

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

/// Pre-synthesized mono `44.1 kHz` UI sound effect bank.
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
        Self {
            tick: synth_tick(),
            confirm: synth_confirm(),
            back: synth_back(),
            toggle: synth_toggle(),
            cart_insert: synth_cart_insert(),
            arcade_coin: synth_arcade_coin(),
            disc_spin: synth_disc_spin(),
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

        // Short filtered tactile transient (~3.5 ms)
        let n = next_noise(&mut rng);
        lp += alpha * (n - lp);
        let click = lp * (-dt * 420.0).exp() * 0.28;

        // Clean damped woody resonance (no pitch droop, no harsh clipping)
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

/// Cartridge rail slide + two-stage ABS mechanical seating click (inspired by linkslot).
fn synth_cart_insert() -> Vec<f32> {
    let sr = SAMPLE_RATE as f32;
    let len = (sr * 0.185) as usize;
    let mut out = Vec::with_capacity(len);
    let mut rng = 0x9E37_79B9u32;

    // Chamberlin state-variable bandpass filter state for rising plastic rail slide
    let mut bp_low = 0.0f32;
    let mut bp_band = 0.0f32;

    let seat_start = (sr * 0.105) as usize;
    let latch_start = (sr * 0.128) as usize;

    for i in 0..len {
        let sec = i as f32 / sr;
        let mut sig = 0.0f32;

        // Stage 1 (0..108ms): rising bandpass plastic rail friction slide (850 Hz -> 3400 Hz)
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

        // Stage 2a (~105ms): primary cartridge contact seating snap + chassis thump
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

        // Stage 2b (~128ms): crisp secondary ABS latch lock click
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

        // Crisp microswitch transient
        if dt < 0.018 {
            let env = (-dt * 260.0).exp();
            sig += next_noise(&mut rng) * env * 0.32;
        }

        // First metallic coin ring
        let env1 = (-dt * 22.0).exp();
        sig += ((2.0 * PI * 2860.0 * dt).sin() * 0.34
            + (2.0 * PI * 4390.0 * dt).sin() * 0.22
            + (2.0 * PI * 6215.0 * dt).sin() * 0.14)
            * env1;

        // Second harmonic bounce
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
    fn procedural_sfx_are_bounded_and_non_empty() {
        let bank = SfxBank::new();
        for kind in [
            SfxKind::Tick,
            SfxKind::Confirm,
            SfxKind::Back,
            SfxKind::Toggle,
            SfxKind::CartInsert,
            SfxKind::ArcadeCoin,
            SfxKind::DiscSpin,
        ] {
            let s = bank.samples(kind);
            assert!(!s.is_empty());
            assert!(s.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
        }
    }
}
