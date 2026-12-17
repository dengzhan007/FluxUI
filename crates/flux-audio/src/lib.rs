//! Lightweight procedural UI SFX, optional loop BGM, and 20-30 Hz LED spectrum analyzer.
//!
//! Designed for zero compile-time C dependencies (runtime `dlopen` of `libSDL2-2.0.so.0` on Unix)
//! and graceful silent fallback when `--no-audio` is passed or no audio hardware is available.

mod sdl_audio;
pub mod sfx;
pub mod spectrum;
pub mod wav;

use sdl_audio::SdlAudioBackend;
use sfx::{SAMPLE_RATE, SfxBank};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use wav::BgmTrack;

pub use sfx::SfxKind;
pub use spectrum::{LedAudioThrottler, SpectrumAnalyzer, SpectrumFrame};

const MAX_VOICES: usize = 8;
#[cfg_attr(not(unix), allow(dead_code))]
const BGM_TARGET_GAIN: f32 = 0.45;
#[cfg_attr(not(unix), allow(dead_code))]
const BGM_FADE_SAMPLES: u32 = SAMPLE_RATE * 12 / 10; // 1.2s fade-in

#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Clone, Copy)]
struct ActiveVoice {
    kind: SfxKind,
    pos: usize,
}

pub(crate) struct MixerState {
    #[cfg_attr(not(unix), allow(dead_code))]
    sfx: SfxBank,
    voices: [Option<ActiveVoice>; MAX_VOICES],
    bgm: Option<BgmTrack>,
    bgm_path: Option<PathBuf>,
    bgm_pos: usize,
    bgm_fade_pos: u32,
    muted: bool,
    spectrum: SpectrumAnalyzer,
}

impl MixerState {
    fn new() -> Self {
        Self {
            sfx: SfxBank::new(),
            voices: [None; MAX_VOICES],
            bgm: None,
            bgm_path: None,
            bgm_pos: 0,
            bgm_fade_pos: 0,
            muted: false,
            spectrum: SpectrumAnalyzer::new(SAMPLE_RATE),
        }
    }

    fn trigger_sfx(&mut self, kind: SfxKind) {
        if self.muted {
            return;
        }
        let slot = self
            .voices
            .iter()
            .position(|v| v.is_none())
            .unwrap_or(0);
        self.voices[slot] = Some(ActiveVoice { kind, pos: 0 });
    }

    fn set_bgm(&mut self, path: PathBuf, track: BgmTrack) {
        self.bgm = Some(track);
        self.bgm_path = Some(path);
        self.bgm_pos = 0;
        self.bgm_fade_pos = 0;
        self.spectrum.reset();
    }

    fn clear_bgm(&mut self) {
        self.bgm = None;
        self.bgm_path = None;
        self.bgm_pos = 0;
        self.bgm_fade_pos = 0;
        self.spectrum.reset();
    }

    fn reset_fade_and_spectrum(&mut self) {
        self.bgm_fade_pos = 0;
        self.spectrum.reset();
    }

    /// Mix active SFX + looping BGM into stereo interleaved `i16` samples and feed `SpectrumAnalyzer`.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn render_interleaved_s16(&mut self, out: &mut [i16]) {
        let frames = out.len() / 2;
        if frames == 0 || self.muted {
            out.fill(0);
            return;
        }

        let mut mono_buf = [0.0f32; 512];
        let mut frame_idx = 0usize;

        while frame_idx < frames {
            let chunk = (frames - frame_idx).min(mono_buf.len());
            let mut has_bgm_chunk = false;

            for i in 0..chunk {
                let mut l = 0.0f32;
                let mut r = 0.0f32;
                let mut bgm_mono = 0.0f32;

                if let Some(bgm) = &self.bgm {
                    if !bgm.frames.is_empty() {
                        has_bgm_chunk = true;
                        let f = bgm.frames[self.bgm_pos % bgm.frames.len()];
                        self.bgm_pos = (self.bgm_pos + 1) % bgm.frames.len();
                        let fade = (self.bgm_fade_pos as f32 / BGM_FADE_SAMPLES as f32).min(1.0);
                        if self.bgm_fade_pos < BGM_FADE_SAMPLES {
                            self.bgm_fade_pos += 1;
                        }
                        let gain = BGM_TARGET_GAIN * fade;
                        l += f[0] * gain;
                        r += f[1] * gain;
                        bgm_mono = (f[0] + f[1]) * 0.5 * fade;
                    }
                }
                mono_buf[i] = bgm_mono;

                for slot in &mut self.voices {
                    if let Some(v) = slot {
                        let data = self.sfx.samples(v.kind);
                        if v.pos < data.len() {
                            let s = data[v.pos];
                            l += s;
                            r += s;
                            v.pos += 1;
                        } else {
                            *slot = None;
                        }
                    }
                }

                let dst = (frame_idx + i) * 2;
                out[dst] = (l.clamp(-1.0, 1.0) * 32767.0) as i16;
                out[dst + 1] = (r.clamp(-1.0, 1.0) * 32767.0) as i16;
            }

            if has_bgm_chunk {
                self.spectrum.push_mono(&mono_buf[..chunk]);
            }
            frame_idx += chunk;
        }
    }
}

/// Non-blocking audio engine with graceful silent fallback and emulator handoff release/resume.
pub struct AudioEngine {
    enabled: bool,
    mixer: Arc<Mutex<MixerState>>,
    backend: Option<SdlAudioBackend>,
}

impl AudioEngine {
    /// Open audio output on a best-effort basis; falls back to silent no-op if unavailable.
    pub fn open_best_effort(enabled: bool) -> Self {
        let mixer = Arc::new(Mutex::new(MixerState::new()));
        let backend = if enabled {
            SdlAudioBackend::open(Arc::clone(&mixer))
        } else {
            None
        };
        Self {
            enabled,
            mixer,
            backend,
        }
    }

    pub fn is_active(&self) -> bool {
        self.enabled && self.backend.is_some()
    }

    pub fn play_sfx(&self, kind: SfxKind) {
        if !self.is_active() {
            return;
        }
        if let Ok(mut guard) = self.mixer.lock() {
            guard.trigger_sfx(kind);
        }
    }

    /// Load and loop a WAV BGM file with smooth fade-in. Missing/invalid files stay silent.
    pub fn start_bgm<P: AsRef<Path>>(&self, path: P) -> bool {
        let path_ref = path.as_ref();
        if let Ok(guard) = self.mixer.lock() {
            if guard.bgm_path.as_deref() == Some(path_ref) && guard.bgm.is_some() {
                return true;
            }
        }
        let Ok(track) = BgmTrack::load_file(path_ref) else {
            return false;
        };
        if let Ok(mut guard) = self.mixer.lock() {
            guard.set_bgm(path_ref.to_path_buf(), track);
            return true;
        }
        false
    }

    pub fn stop_bgm(&self) {
        if let Ok(mut guard) = self.mixer.lock() {
            guard.clear_bgm();
        }
    }

    pub fn has_bgm(&self) -> bool {
        self.mixer
            .lock()
            .map(|g| g.bgm.is_some())
            .unwrap_or(false)
    }

    pub fn is_muted(&self) -> bool {
        self.mixer.lock().map(|g| g.muted).unwrap_or(false)
    }

    pub fn set_muted(&self, muted: bool) {
        if let Ok(mut guard) = self.mixer.lock() {
            guard.muted = muted;
            if muted {
                guard.reset_fade_and_spectrum();
            }
        }
    }

    /// Release ALSA / SDL audio device before handing off to an external emulator.
    pub fn pause_and_release(&mut self) {
        self.backend = None;
        if let Ok(mut guard) = self.mixer.lock() {
            guard.reset_fade_and_spectrum();
        }
    }

    /// Re-open SDL audio device after returning from an external emulator.
    pub fn resume(&mut self) {
        if self.enabled && self.backend.is_none() {
            self.backend = SdlAudioBackend::open(Arc::clone(&self.mixer));
        }
    }

    /// Latest 3-band spectrum frame when audio is active, unmuted, and BGM is playing.
    pub fn latest_spectrum(&self) -> Option<SpectrumFrame> {
        if !self.is_active() {
            return None;
        }
        let guard = self.mixer.lock().ok()?;
        if guard.muted || guard.bgm.is_none() {
            return None;
        }
        Some(guard.spectrum.latest())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_audio_engine_is_noop_and_returns_no_spectrum() {
        let mut engine = AudioEngine::open_best_effort(false);
        assert!(!engine.is_active());
        engine.play_sfx(SfxKind::Tick);
        assert!(engine.latest_spectrum().is_none());
        engine.pause_and_release();
        engine.resume();
        assert!(!engine.is_active());
    }

    #[test]
    fn missing_bgm_file_degrades_gracefully() {
        let engine = AudioEngine::open_best_effort(true);
        assert!(!engine.start_bgm("/tmp/nonexistent-fluxui-bgm.wav"));
        assert!(!engine.has_bgm());
        assert!(engine.latest_spectrum().is_none());
    }

    #[test]
    fn mixer_renders_sfx_and_bgm_without_panicking() {
        let mut mixer = MixerState::new();
        mixer.trigger_sfx(SfxKind::Confirm);
        let frames = vec![[0.6f32, 0.6f32]; 8192];
        mixer.set_bgm(PathBuf::from("test.wav"), BgmTrack { frames });

        let mut out = vec![0i16; 8192];
        mixer.render_interleaved_s16(&mut out);
        assert!(out.iter().any(|&s| s != 0));
        assert!(mixer.spectrum.latest().level > 0);
    }
}
