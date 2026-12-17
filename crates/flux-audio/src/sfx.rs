//! Procedural UI sound effects (zero external asset dependencies).

use std::f32::consts::PI;

pub const SAMPLE_RATE: u32 = 44_100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SfxKind {
    Tick,
    Confirm,
    Back,
    Toggle,
}

/// Pre-synthesized mono `44.1 kHz` UI sound effect bank.
pub struct SfxBank {
    tick: Vec<f32>,
    confirm: Vec<f32>,
    back: Vec<f32>,
    toggle: Vec<f32>,
}

impl SfxBank {
    pub fn new() -> Self {
        Self {
            tick: synth_tick(),
            confirm: synth_confirm(),
            back: synth_back(),
            toggle: synth_toggle(),
        }
    }

    pub fn samples(&self, kind: SfxKind) -> &[f32] {
        match kind {
            SfxKind::Tick => &self.tick,
            SfxKind::Confirm => &self.confirm,
            SfxKind::Back => &self.back,
            SfxKind::Toggle => &self.toggle,
        }
    }
}

impl Default for SfxBank {
    fn default() -> Self {
        Self::new()
    }
}

fn synth_tick() -> Vec<f32> {
    let len = (SAMPLE_RATE as f32 * 0.024) as usize;
    let mut out = Vec::with_capacity(len);
    let mut phase = 0.0f32;
    for i in 0..len {
        let t = i as f32 / len as f32;
        let freq = 660.0 - 240.0 * t;
        phase += 2.0 * PI * freq / SAMPLE_RATE as f32;
        let env = (1.0 - t).powf(2.4) * (i as f32 / 36.0).min(1.0);
        out.push(phase.sin() * env * 0.11);
    }
    out
}

fn synth_confirm() -> Vec<f32> {
    let len = (SAMPLE_RATE as f32 * 0.115) as usize;
    let mut out = Vec::with_capacity(len);
    let mut p1 = 0.0f32;
    let mut p2 = 0.0f32;
    let split = len * 42 / 100;
    for i in 0..len {
        let t = i as f32 / len as f32;
        let attack = (i as f32 / 110.0).min(1.0);
        let env = attack * (1.0 - t).powf(1.8);
        p1 += 2.0 * PI * 523.25 / SAMPLE_RATE as f32; // C5
        p2 += 2.0 * PI * 659.25 / SAMPLE_RATE as f32; // E5
        let mix = if i < split {
            p1.sin() * 0.85
        } else {
            let blend = ((i - split) as f32 / 240.0).min(1.0);
            p1.sin() * (1.0 - blend) * 0.45 + p2.sin() * blend
        };
        out.push(mix * env * 0.14);
    }
    out
}

fn synth_back() -> Vec<f32> {
    let len = (SAMPLE_RATE as f32 * 0.085) as usize;
    let mut out = Vec::with_capacity(len);
    let mut phase = 0.0f32;
    for i in 0..len {
        let t = i as f32 / len as f32;
        let freq = 440.0 - 110.0 * t;
        phase += 2.0 * PI * freq / SAMPLE_RATE as f32;
        let attack = (i as f32 / 90.0).min(1.0);
        let env = attack * (1.0 - t).powf(2.0);
        out.push(phase.sin() * env * 0.11);
    }
    out
}

fn synth_toggle() -> Vec<f32> {
    let len = (SAMPLE_RATE as f32 * 0.075) as usize;
    let mut out = Vec::with_capacity(len);
    let mut p1 = 0.0f32;
    let mut p2 = 0.0f32;
    for i in 0..len {
        let t = i as f32 / len as f32;
        p1 += 2.0 * PI * 587.33 / SAMPLE_RATE as f32; // D5
        p2 += 2.0 * PI * 1174.66 / SAMPLE_RATE as f32;
        let attack = (i as f32 / 80.0).min(1.0);
        let env = attack * (1.0 - t).powf(2.2);
        out.push((p1.sin() * 0.8 + p2.sin() * 0.2) * env * 0.11);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn procedural_sfx_are_bounded_and_non_empty() {
        let bank = SfxBank::new();
        for kind in [SfxKind::Tick, SfxKind::Confirm, SfxKind::Back, SfxKind::Toggle] {
            let s = bank.samples(kind);
            assert!(!s.is_empty());
            assert!(s.iter().all(|v| v.is_finite() && v.abs() <= 0.3));
        }
    }
}
