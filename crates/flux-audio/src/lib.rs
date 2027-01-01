//! Lightweight procedural UI SFX, optional loop BGM, and 20-30 Hz LED spectrum analyzer.
//!
//! Designed for zero compile-time C dependencies (runtime `dlopen` of `libSDL2-2.0.so.0` on Unix)
//! and graceful silent fallback when `--no-audio` is passed or no audio hardware is available.

pub mod decoder;
mod sdl_audio;
pub mod sfx;
pub mod spectrum;
pub mod wav;

use sdl_audio::SdlAudioBackend;
use sfx::{SAMPLE_RATE, SfxBank};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, UNIX_EPOCH};
use wav::BgmTrack;

pub use sfx::{SfxKind, SfxPreset, encode_mono_wav};
pub use spectrum::{LedAudioThrottler, SpectrumAnalyzer, SpectrumFrame};

/// Preloaded custom SFX bank and optional decoded BGM track built on a background thread
/// so boot-time disk I/O and OGG/MP3/WAV decoding never stall the UI event loop.
pub struct BootAudioAssets {
    sounds_dir: PathBuf,
    theme_sfx_dir: Option<PathBuf>,
    sfx_bank: SfxBank,
    sfx_fingerprint: u64,
    bgm: Option<(PathBuf, BgmTrack)>,
    bgm_volume: u8,
}

/// Load custom/theme SFX overrides and optionally resolve + decode the initial BGM track
/// off the main UI thread.
#[allow(clippy::too_many_arguments)]
pub fn load_boot_audio_assets(
    sounds_dir: PathBuf,
    theme_sfx_dir: Option<PathBuf>,
    bgm_dir: PathBuf,
    mod_root: Option<PathBuf>,
    platform_id: String,
    scheme_bgm: Option<String>,
    fallback_bgm_paths: Vec<PathBuf>,
    want_bgm: bool,
    bgm_volume: u8,
) -> BootAudioAssets {
    let preset = read_sounds_preset(&sounds_dir);
    let sfx_bank = SfxBank::load_layered(preset, Some(&sounds_dir), theme_sfx_dir.as_deref());
    let sfx_fingerprint = compute_sounds_fingerprint(&sounds_dir, theme_sfx_dir.as_deref());
    let mut bgm: Option<(PathBuf, BgmTrack)> = None;
    if want_bgm {
        let mut candidates: Vec<PathBuf> = Vec::with_capacity(1 + fallback_bgm_paths.len());
        if let Some(candidate) = resolve_platform_bgm_path(
            &bgm_dir,
            mod_root.as_deref(),
            &platform_id,
            scheme_bgm.as_deref(),
        ) {
            candidates.push(candidate);
        }
        for fb in fallback_bgm_paths {
            if fb.is_file() {
                candidates.push(fb);
            }
        }
        for path in candidates {
            if let Ok(track) = decoder::decode_audio_file(&path) {
                bgm = Some((path, track));
                break;
            }
        }
    }
    BootAudioAssets {
        sounds_dir,
        theme_sfx_dir,
        sfx_bank,
        sfx_fingerprint,
        bgm,
        bgm_volume,
    }
}

impl AudioEngine {
    /// Zero-disk-I/O fast-boot constructor: starts immediately with procedural SFX so the UI
    /// event loop can begin rendering and handling button presses right after boot crossfade,
    /// then swaps in custom SFX / decoded BGM via `apply_boot_audio_assets` once ready.
    pub fn open_fast_boot(enabled: bool) -> Self {
        let mixer = Arc::new(Mutex::new(MixerState::new_with_sfx(SfxBank::new())));
        let worker = enabled.then(|| AudioBackendWorker::spawn(Arc::clone(&mixer)));
        Self {
            enabled,
            mixer,
            worker,
            last_activity: None,
            sounds_dir: default_sounds_dir(),
            theme_sfx_dir: None,
            sfx_fingerprint: 0,
            sfx_last_check: Instant::now(),
        }
    }

    /// Install custom/theme SFX and optional decoded BGM preloaded by `load_boot_audio_assets`.
    /// When `install_bgm` is true and no newer BGM has been started yet, the track fades in
    /// immediately without blocking the main thread.
    pub fn apply_boot_audio_assets(&mut self, assets: BootAudioAssets, install_bgm: bool) {
        self.apply_async_audio_assets(assets, install_bgm, false);
    }

    /// Install custom/theme SFX and optional decoded BGM preloaded off the main UI thread.
    /// When `replace_existing_bgm` is `true`, switching platforms or themes smoothly crossfades
    /// into the newly decoded track (or stops BGM when `install_bgm` is `false` / no track exists)
    /// without running any synchronous disk I/O or audio decoding on the UI thread.
    pub fn apply_async_audio_assets(
        &mut self,
        assets: BootAudioAssets,
        install_bgm: bool,
        replace_existing_bgm: bool,
    ) {
        self.sounds_dir = assets.sounds_dir;
        self.theme_sfx_dir = assets.theme_sfx_dir;
        self.sfx_fingerprint = assets.sfx_fingerprint;
        self.sfx_last_check = Instant::now();
        let bgm_vol = (assets.bgm_volume.min(100) as f32) / 100.0;
        let mut started_bgm = false;
        if let Ok(mut guard) = self.mixer.lock() {
            let mixer = &mut *guard;
            mixer.sfx = assets.sfx_bank;
            for slot in &mut mixer.voices {
                if let Some(v) = slot {
                    if v.pos >= mixer.sfx.samples(v.kind).len() {
                        *slot = None;
                    }
                }
            }
            mixer.bgm_volume = bgm_vol;
            if install_bgm {
                if let Some((path, track)) = assets.bgm {
                    let same_active = mixer.bgm_path.as_deref() == Some(path.as_path())
                        && mixer.bgm.is_some()
                        && !mixer.pending_stop;
                    let same_pending = mixer
                        .pending_bgm
                        .as_ref()
                        .is_some_and(|(p, _)| p.as_path() == path.as_path());
                    if same_active || same_pending {
                        started_bgm = true;
                    } else if replace_existing_bgm
                        || (mixer.bgm.is_none() && mixer.pending_bgm.is_none())
                    {
                        guard.set_bgm(path, track);
                        started_bgm = true;
                    }
                } else if replace_existing_bgm {
                    guard.request_stop_bgm();
                }
            } else if replace_existing_bgm {
                guard.request_stop_bgm();
            }
        }
        if started_bgm {
            if !self.is_muted() {
                self.ensure_backend();
            }
            self.last_activity = Some(Instant::now());
        }
    }
}

#[cfg(test)]
mod boot_audio_tests {
    use super::*;

    #[test]
    fn fast_boot_audio_applies_background_sfx_and_bgm_assets() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("fluxui_fast_boot_audio_{nanos}"));
        let sounds_dir = root.join("Sounds");
        let bgm_dir = root.join("Bgm");
        std::fs::create_dir_all(&sounds_dir).unwrap();
        std::fs::create_dir_all(&bgm_dir).unwrap();

        let wav = encode_mono_wav(&[0.25, -0.25, 0.5, -0.5]);
        std::fs::write(sounds_dir.join("tick.wav"), &wav).unwrap();
        std::fs::write(bgm_dir.join("default.wav"), &wav).unwrap();

        let mut engine = AudioEngine::open_fast_boot(false);
        assert!(!engine.has_bgm());

        let assets = load_boot_audio_assets(
            sounds_dir,
            None,
            bgm_dir,
            None,
            "gba".to_string(),
            None,
            Vec::new(),
            true,
            75,
        );
        engine.apply_boot_audio_assets(assets, true);

        let tick_len = engine.mixer.lock().unwrap().sfx.samples(SfxKind::Tick).len();
        assert_eq!(tick_len, 4);
        assert!(engine.has_bgm());
        assert!(!engine.check_sfx_hot_reload(true));

        let _ = std::fs::remove_dir_all(&root);
    }
}

const MAX_VOICES: usize = 8;
#[cfg_attr(not(unix), allow(dead_code))]
const BGM_MAX_GAIN: f32 = 0.80;
/// 350ms smooth fade-in / fade-out (15,435 samples at 44.1 kHz).
#[cfg_attr(not(unix), allow(dead_code))]
const BGM_FADE_SAMPLES: u32 = SAMPLE_RATE * 350 / 1000;
/// Auto-close ALSA/SDL audio stream after 1.2s of silence so RK817 speaker amp powers down cleanly.
const IDLE_SUSPEND_DELAY: Duration = Duration::from_millis(1200);
/// Warm-up silence (~45ms) after waking ALSA so RK817 DAPM speaker amp unmutes before SFX starts.
#[cfg_attr(not(unix), allow(dead_code))]
const AMP_WAKE_SILENCE_SAMPLES: usize = (SAMPLE_RATE as usize) * 45 / 1000;
/// Fixed stereo ring buffer capacity (~185ms at 44.1 kHz, zero allocation in audio callback).
const PCM_RING_CAP: usize = 16_384;
/// Low-latency ceiling for queued in-game PCM (~93ms = 4096 stereo frames).
const MAX_GAME_PCM_LATENCY_SAMPLES: usize = 8_192;
/// Gentle gain boost (~+3.2 dB) with soft knee so libretro core PCM matches UI SFX loudness.
#[cfg_attr(not(unix), allow(dead_code))]
const GAME_PCM_GAIN: f32 = 1.45;
/// Disable periodic synchronous `stat()` polling on `/mnt/sdcard/Sounds` from `play_sfx()` and
/// `tick_idle()` on the main UI thread (22–44 TF-card stats every 900ms caused post-boot keypress
/// hitches on single-queue `mmcblk1`). Explicit reloads (`check_sfx_hot_reload(true)` and Web
/// `reload_seq` async audio reload) still apply SFX edits immediately.
const SFX_WATCH_INTERVAL: Duration = Duration::MAX;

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
    bgm_fade: f32,
    bgm_fade_dir: i8,
    bgm_volume: f32,
    pending_bgm: Option<(PathBuf, BgmTrack)>,
    pending_stop: bool,
    muted: bool,
    warmup_samples: usize,
    spectrum: SpectrumAnalyzer,
    pcm_ring: Vec<i16>,
    pcm_read: usize,
    pcm_write: usize,
    pcm_len: usize,
    pcm_clip: Option<Vec<i16>>,
    pcm_clip_pos: usize,
    #[cfg_attr(not(unix), allow(dead_code))]
    pcm_clip_auto_release: bool,
    pcm_active: bool,
    #[cfg_attr(not(unix), allow(dead_code))]
    pcm_last_l: f32,
    #[cfg_attr(not(unix), allow(dead_code))]
    pcm_last_r: f32,
}

impl MixerState {
    fn new_with_sfx(sfx: SfxBank) -> Self {
        Self {
            sfx,
            voices: [None; MAX_VOICES],
            bgm: None,
            bgm_path: None,
            bgm_pos: 0,
            bgm_fade: 0.0,
            bgm_fade_dir: 0,
            bgm_volume: 0.55,
            pending_bgm: None,
            pending_stop: false,
            muted: false,
            warmup_samples: 0,
            spectrum: SpectrumAnalyzer::new(SAMPLE_RATE),
            pcm_ring: vec![0i16; PCM_RING_CAP],
            pcm_read: 0,
            pcm_write: 0,
            pcm_len: 0,
            pcm_clip: None,
            pcm_clip_pos: 0,
            pcm_clip_auto_release: false,
            pcm_active: false,
            pcm_last_l: 0.0,
            pcm_last_r: 0.0,
        }
    }

    #[cfg(test)]
    fn new() -> Self {
        Self::new_with_sfx(SfxBank::new())
    }

    fn clear_pcm(&mut self) {
        self.pcm_read = 0;
        self.pcm_write = 0;
        self.pcm_len = 0;
        self.pcm_clip = None;
        self.pcm_clip_pos = 0;
        self.pcm_clip_auto_release = false;
        self.pcm_last_l = 0.0;
        self.pcm_last_r = 0.0;
    }

    fn push_pcm_i16(&mut self, samples: &[i16]) {
        let valid = samples.len() & !1; // enforce stereo pairs
        if valid == 0 {
            return;
        }
        let slice = if valid > MAX_GAME_PCM_LATENCY_SAMPLES {
            &samples[valid - MAX_GAME_PCM_LATENCY_SAMPLES..valid]
        } else {
            &samples[..valid]
        };
        let overflow = (self.pcm_len + slice.len()).saturating_sub(MAX_GAME_PCM_LATENCY_SAMPLES);
        if overflow > 0 {
            let drop_n = ((overflow + 1) & !1).min(self.pcm_len);
            self.pcm_read = (self.pcm_read + drop_n) % PCM_RING_CAP;
            self.pcm_len -= drop_n;
        }
        for &s in slice {
            self.pcm_ring[self.pcm_write] = s;
            self.pcm_write = (self.pcm_write + 1) % PCM_RING_CAP;
        }
        self.pcm_len += slice.len();
    }

    #[cfg_attr(not(unix), allow(dead_code))]
    #[inline]
    fn pop_pcm_frame(&mut self) -> Option<(i16, i16)> {
        if let Some(clip) = self.pcm_clip.as_ref() {
            if self.pcm_clip_pos + 2 <= clip.len() {
                let l = clip[self.pcm_clip_pos];
                let r = clip[self.pcm_clip_pos + 1];
                self.pcm_clip_pos += 2;
                return Some((l, r));
            }
            self.pcm_clip = None;
            self.pcm_clip_pos = 0;
        }
        if self.pcm_len < 2 {
            return None;
        }
        let l = self.pcm_ring[self.pcm_read];
        self.pcm_read = (self.pcm_read + 1) % PCM_RING_CAP;
        let r = self.pcm_ring[self.pcm_read];
        self.pcm_read = (self.pcm_read + 1) % PCM_RING_CAP;
        self.pcm_len -= 2;
        Some((l, r))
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
        if self.bgm.is_some() && self.bgm_fade > 0.001 && !self.pcm_active {
            self.pending_bgm = Some((path, track));
            self.pending_stop = false;
            self.bgm_fade_dir = -1;
        } else {
            self.bgm = Some(track);
            self.bgm_path = Some(path);
            self.bgm_pos = 0;
            self.bgm_fade = 0.0;
            self.bgm_fade_dir = 1;
            self.pending_bgm = None;
            self.pending_stop = false;
            self.spectrum.reset();
        }
    }

    fn request_stop_bgm(&mut self) {
        if self.bgm.is_some() && self.bgm_fade > 0.001 && !self.pcm_active {
            self.pending_bgm = None;
            self.pending_stop = true;
            self.bgm_fade_dir = -1;
        } else {
            self.clear_bgm();
        }
    }

    fn clear_bgm(&mut self) {
        self.bgm = None;
        self.bgm_path = None;
        self.bgm_pos = 0;
        self.bgm_fade = 0.0;
        self.bgm_fade_dir = 0;
        self.pending_bgm = None;
        self.pending_stop = false;
        self.spectrum.reset();
    }

    fn reset_fade_and_spectrum(&mut self) {
        self.bgm_fade = 0.0;
        self.bgm_fade_dir = if self.bgm.is_some() { 1 } else { 0 };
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
            if self.warmup_samples > 0 {
                let skip = (frames - frame_idx).min(self.warmup_samples);
                let start = frame_idx * 2;
                let end = (frame_idx + skip) * 2;
                out[start..end].fill(0);
                self.warmup_samples -= skip;
                frame_idx += skip;
                continue;
            }
            let chunk = (frames - frame_idx).min(mono_buf.len());
            let mut has_bgm_chunk = false;

            for i in 0..chunk {
                let mut l = 0.0f32;
                let mut r = 0.0f32;
                let mut bgm_mono = 0.0f32;

                if self.pcm_active {
                    if let Some((pl, pr)) = self.pop_pcm_frame() {
                        l = soft_limit_game(pl as f32 / 32768.0);
                        r = soft_limit_game(pr as f32 / 32768.0);
                        self.pcm_last_l = l;
                        self.pcm_last_r = r;
                    } else {
                        self.pcm_last_l *= 0.92;
                        self.pcm_last_r *= 0.92;
                        if self.pcm_last_l.abs() < 1e-4 {
                            self.pcm_last_l = 0.0;
                        }
                        if self.pcm_last_r.abs() < 1e-4 {
                            self.pcm_last_r = 0.0;
                        }
                        l = self.pcm_last_l;
                        r = self.pcm_last_r;
                        if self.pcm_clip_auto_release
                            && self.pcm_last_l == 0.0
                            && self.pcm_last_r == 0.0
                        {
                            self.pcm_active = false;
                            self.pcm_clip_auto_release = false;
                            self.reset_fade_and_spectrum();
                        }
                    }
                } else if self.bgm.as_ref().is_some_and(|b| !b.frames.is_empty()) {
                    let mut should_clear = false;
                    let mut swap_next: Option<(PathBuf, BgmTrack)> = None;
                    if let Some(bgm) = &self.bgm {
                        has_bgm_chunk = true;
                        let f = bgm.frames[self.bgm_pos % bgm.frames.len()];
                        self.bgm_pos = (self.bgm_pos + 1) % bgm.frames.len();
                        let step = 1.0f32 / (BGM_FADE_SAMPLES as f32).max(1.0);
                        if self.bgm_fade_dir > 0 {
                            self.bgm_fade = (self.bgm_fade + step).min(1.0);
                            if self.bgm_fade >= 1.0 {
                                self.bgm_fade_dir = 0;
                            }
                        } else if self.bgm_fade_dir < 0 {
                            self.bgm_fade = (self.bgm_fade - step).max(0.0);
                            if self.bgm_fade <= 0.0 {
                                if let Some(next) = self.pending_bgm.take() {
                                    swap_next = Some(next);
                                } else if self.pending_stop {
                                    should_clear = true;
                                } else {
                                    self.bgm_fade_dir = 0;
                                }
                            }
                        }
                        let gain = BGM_MAX_GAIN * self.bgm_volume * self.bgm_fade;
                        l += f[0] * gain;
                        r += f[1] * gain;
                        bgm_mono = (f[0] + f[1]) * 0.5 * self.bgm_fade * self.bgm_volume;
                    }
                    if let Some((next_path, next_track)) = swap_next {
                        self.bgm = Some(next_track);
                        self.bgm_path = Some(next_path);
                        self.bgm_pos = 0;
                        self.bgm_fade = 0.0;
                        self.bgm_fade_dir = 1;
                        self.pending_stop = false;
                        self.spectrum.reset();
                    } else if should_clear {
                        self.clear_bgm();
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

/// Read selected UI SFX preset from `<sounds_dir>/preset.txt` (defaults to `SfxPreset::CrispWood`).
pub fn read_sounds_preset(sounds_dir: &Path) -> SfxPreset {
    let p = sounds_dir.join("preset.txt");
    match std::fs::read_to_string(&p) {
        Ok(raw) => SfxPreset::from_str_lossy(&raw),
        Err(_) => SfxPreset::CrispWood,
    }
}

/// Fast FNV-1a fingerprint over `<sounds_dir>/preset.txt` and custom SFX metadata
/// in both global `sounds_dir` and optional active theme `theme_sfx_dir`.
fn compute_sounds_fingerprint(sounds_dir: &Path, theme_sfx_dir: Option<&Path>) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mix = |h: &mut u64, v: u64| {
        *h ^= v;
        *h = h.wrapping_mul(0x0100_0000_01b3);
    };

    let stat_file = |h: &mut u64, path: PathBuf, tag: u64| {
        mix(h, tag);
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.is_file() {
                mix(h, 1);
                mix(h, meta.len());
                let mtime_ns = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(0);
                mix(h, mtime_ns);
                return;
            }
        }
        mix(h, 0);
    };

    if sounds_dir.is_dir() {
        mix(&mut hash, 0x101);
        stat_file(&mut hash, sounds_dir.join("preset.txt"), 0x100);
        for (idx, kind) in SfxKind::ALL.iter().enumerate() {
            for (ext_idx, ext) in ["wav", "ogg", "mp3"].iter().enumerate() {
                stat_file(
                    &mut hash,
                    sounds_dir.join(format!("{}.{ext}", kind.key())),
                    ((idx as u64 + 1) << 4) | ext_idx as u64,
                );
            }
        }
    } else {
        mix(&mut hash, 0x100);
    }
    if let Some(tdir) = theme_sfx_dir {
        mix(&mut hash, 0x200);
        for b in tdir.to_string_lossy().as_bytes() {
            mix(&mut hash, *b as u64);
        }
        if tdir.is_dir() {
            mix(&mut hash, 0x201);
            for (idx, kind) in SfxKind::ALL.iter().enumerate() {
                for (ext_idx, ext) in ["wav", "ogg", "mp3"].iter().enumerate() {
                    stat_file(
                        &mut hash,
                        tdir.join(format!("{}.{ext}", kind.key())),
                        0x200 | ((idx as u64 + 1) << 4) | ext_idx as u64,
                    );
                }
            }
        } else {
            mix(&mut hash, 0x202);
        }
    } else {
        mix(&mut hash, 0x2FF);
    }
    hash
}

/// Non-blocking audio engine with lazy open, idle auto-suspend (prevents RK817 amp hiss),
/// live custom SFX hot-reload from `/mnt/sdcard/Sounds/` and active theme `sfx/`,
/// graceful silent fallback, and emulator handoff release/resume.
enum BackendCmd {
    EnsureOpen,
    Close,
    CloseSync(mpsc::Sender<()>),
    Shutdown,
}

/// Dedicated background worker that serializes all `SdlAudioBackend` open/close calls off the UI
/// thread so blocking ALSA/RK817 DAPM power-down (~200ms) never stalls rendering.
struct AudioBackendWorker {
    tx: mpsc::Sender<BackendCmd>,
    open: Arc<AtomicBool>,
    desired_open: Arc<AtomicBool>,
    open_queued: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl AudioBackendWorker {
    fn spawn(mixer: Arc<Mutex<MixerState>>) -> Self {
        let (tx, rx) = mpsc::channel::<BackendCmd>();
        let open = Arc::new(AtomicBool::new(false));
        let desired_open = Arc::new(AtomicBool::new(false));
        let open_queued = Arc::new(AtomicBool::new(false));
        let open_bg = Arc::clone(&open);
        let desired_open_bg = Arc::clone(&desired_open);
        let open_queued_bg = Arc::clone(&open_queued);

        let handle = thread::Builder::new()
            .name("fluxui-audio-ctl".to_string())
            .spawn(move || {
                let mut backend: Option<SdlAudioBackend> = None;
                while let Ok(cmd) = rx.recv() {
                    let mut latest = cmd;
                    let mut acks: Vec<mpsc::Sender<()>> = Vec::new();
                    let mut shutdown = matches!(latest, BackendCmd::Shutdown);
                    if let BackendCmd::CloseSync(ack) = latest {
                        acks.push(ack);
                        latest = BackendCmd::Close;
                    }
                    while !shutdown {
                        match rx.try_recv() {
                            Ok(BackendCmd::Shutdown) => {
                                shutdown = true;
                                latest = BackendCmd::Shutdown;
                            }
                            Ok(BackendCmd::CloseSync(ack)) => {
                                acks.push(ack);
                                latest = BackendCmd::Close;
                            }
                            Ok(other) => {
                                latest = other;
                            }
                            Err(_) => break,
                        }
                    }

                    if shutdown {
                        backend = None;
                        open_bg.store(false, Ordering::Release);
                        open_queued_bg.store(false, Ordering::Release);
                        for ack in acks {
                            let _ = ack.send(());
                        }
                        break;
                    }

                    match latest {
                        BackendCmd::EnsureOpen => {
                            open_queued_bg.store(false, Ordering::Release);
                            if desired_open_bg.load(Ordering::Acquire) && backend.is_none() {
                                if let Ok(mut guard) = mixer.lock() {
                                    guard.warmup_samples = AMP_WAKE_SILENCE_SAMPLES;
                                }
                                backend = SdlAudioBackend::open(Arc::clone(&mixer));
                            }
                            open_bg.store(backend.is_some(), Ordering::Release);
                            for ack in acks {
                                let _ = ack.send(());
                            }
                        }
                        BackendCmd::Close => {
                            backend = None;
                            open_bg.store(false, Ordering::Release);
                            for ack in acks {
                                let _ = ack.send(());
                            }
                        }
                        BackendCmd::CloseSync(_) | BackendCmd::Shutdown => unreachable!(),
                    }
                }
                drop(backend);
                open_bg.store(false, Ordering::Release);
                open_queued_bg.store(false, Ordering::Release);
            })
            .ok();

        Self {
            tx,
            open,
            desired_open,
            open_queued,
            handle,
        }
    }

    fn ensure_open_async(&self) {
        let was_desired = self.desired_open.swap(true, Ordering::AcqRel);
        if self.open.load(Ordering::Acquire) && was_desired {
            return;
        }
        if !self.open_queued.swap(true, Ordering::AcqRel)
            && self.tx.send(BackendCmd::EnsureOpen).is_err()
        {
            self.open_queued.store(false, Ordering::Release);
        }
    }

    fn close_async(&self) {
        if !self.desired_open.swap(false, Ordering::AcqRel) {
            return;
        }
        let _ = self.tx.send(BackendCmd::Close);
    }

    fn close_sync(&self) {
        self.desired_open.store(false, Ordering::Release);
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.tx.send(BackendCmd::CloseSync(ack_tx)).is_ok() {
            let _ = ack_rx.recv();
        }
    }

    fn is_open(&self) -> bool {
        self.open.load(Ordering::Acquire)
    }

    fn is_desired_open(&self) -> bool {
        self.desired_open.load(Ordering::Acquire)
    }
}

impl Drop for AudioBackendWorker {
    fn drop(&mut self) {
        let _ = self.tx.send(BackendCmd::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub struct AudioEngine {
    enabled: bool,
    mixer: Arc<Mutex<MixerState>>,
    worker: Option<AudioBackendWorker>,
    last_activity: Option<Instant>,
    sounds_dir: PathBuf,
    theme_sfx_dir: Option<PathBuf>,
    sfx_fingerprint: u64,
    sfx_last_check: Instant,
}

impl AudioEngine {
    /// Prepare audio engine on a best-effort basis; the ALSA/SDL device opens lazily on first
    /// sound or BGM and auto-suspends after idle silence to avoid speaker amp noise floor.
    pub fn open_best_effort(enabled: bool) -> Self {
        Self::open_with_sounds_dir(enabled, default_sounds_dir())
    }

    pub fn open_with_sounds_dir(enabled: bool, sounds_dir: PathBuf) -> Self {
        let preset = read_sounds_preset(&sounds_dir);
        let bank = SfxBank::load_layered(preset, Some(&sounds_dir), None);
        let fp = compute_sounds_fingerprint(&sounds_dir, None);
        let mixer = Arc::new(Mutex::new(MixerState::new_with_sfx(bank)));
        let worker = enabled.then(|| AudioBackendWorker::spawn(Arc::clone(&mixer)));
        Self {
            enabled,
            mixer,
            worker,
            last_activity: None,
            sounds_dir,
            theme_sfx_dir: None,
            sfx_fingerprint: fp,
            sfx_last_check: Instant::now(),
        }
    }

    fn ensure_backend(&mut self) {
        if self.enabled {
            if let Some(worker) = self.worker.as_ref() {
                worker.ensure_open_async();
            }
        }
    }

    pub fn is_active(&self) -> bool {
        self.enabled && self.worker.as_ref().is_some_and(|w| w.is_open())
    }

    /// Hot-reload the UI SFX bank from a procedural preset, global `sounds_dir`, and active `theme_sfx_dir`.
    pub fn reload_sfx(&mut self, preset: SfxPreset, sounds_dir: &Path) {
        let bank = SfxBank::load_layered(preset, Some(sounds_dir), self.theme_sfx_dir.as_deref());
        if let Ok(mut guard) = self.mixer.lock() {
            guard.sfx = bank;
            guard.voices = [None; MAX_VOICES];
        }
    }

    /// Switch the active theme SFX override directory (e.g., `<theme_root>/sfx/`).
    /// Reloads the SFX bank immediately when the path changes.
    pub fn set_theme_sfx_dir(&mut self, dir: Option<PathBuf>) {
        if self.theme_sfx_dir == dir {
            return;
        }
        self.theme_sfx_dir = dir;
        self.sfx_fingerprint =
            compute_sounds_fingerprint(&self.sounds_dir, self.theme_sfx_dir.as_deref());
        self.sfx_last_check = Instant::now();
        let preset = read_sounds_preset(&self.sounds_dir);
        let sdir = self.sounds_dir.clone();
        self.reload_sfx(preset, &sdir);
    }

    /// Lightweight throttled check on `sounds_dir` and `theme_sfx_dir` so edits take effect live.
    pub fn check_sfx_hot_reload(&mut self, force: bool) -> bool {
        if !force && self.sfx_last_check.elapsed() < SFX_WATCH_INTERVAL {
            return false;
        }
        self.sfx_last_check = Instant::now();
        let fp = compute_sounds_fingerprint(&self.sounds_dir, self.theme_sfx_dir.as_deref());
        if fp == self.sfx_fingerprint {
            return false;
        }
        self.sfx_fingerprint = fp;
        let preset = read_sounds_preset(&self.sounds_dir);
        let dir = self.sounds_dir.clone();
        self.reload_sfx(preset, &dir);
        true
    }

    pub fn play_sfx(&mut self, kind: SfxKind) {
        self.check_sfx_hot_reload(false);
        if !self.enabled || self.is_muted() {
            return;
        }
        self.ensure_backend();
        if let Ok(mut guard) = self.mixer.lock() {
            guard.trigger_sfx(kind);
            self.last_activity = Some(Instant::now());
        }
    }

    pub fn set_bgm_volume(&mut self, vol_pct: u8) {
        let v = (vol_pct.min(100) as f32) / 100.0;
        if let Ok(mut guard) = self.mixer.lock() {
            guard.bgm_volume = v;
        }
    }

    /// Load and loop an OGG/MP3/WAV BGM file with 350ms smooth fade-in/fade-out.
    pub fn start_bgm<P: AsRef<Path>>(&mut self, path: P) -> bool {
        let path_ref = path.as_ref();
        let already_loaded = self
            .mixer
            .lock()
            .map(|g| {
                (g.bgm_path.as_deref() == Some(path_ref) && g.bgm.is_some() && !g.pending_stop)
                    || g.pending_bgm
                        .as_ref()
                        .is_some_and(|(p, _)| p.as_path() == path_ref)
            })
            .unwrap_or(false);
        if already_loaded {
            if !self.is_muted() {
                self.ensure_backend();
            }
            return true;
        }
        let Ok(track) = decoder::decode_audio_file(path_ref) else {
            return false;
        };
        let installed = if let Ok(mut guard) = self.mixer.lock() {
            guard.set_bgm(path_ref.to_path_buf(), track);
            true
        } else {
            false
        };
        if installed {
            if !self.is_muted() {
                self.ensure_backend();
            }
            self.last_activity = Some(Instant::now());
            return true;
        }
        false
    }

    pub fn stop_bgm(&mut self) {
        if let Ok(mut guard) = self.mixer.lock() {
            guard.request_stop_bgm();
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

    pub fn set_muted(&mut self, muted: bool) {
        if let Ok(mut guard) = self.mixer.lock() {
            guard.muted = muted;
            if muted {
                guard.reset_fade_and_spectrum();
            }
        }
        if muted {
            if let Some(worker) = self.worker.as_ref() {
                worker.close_async();
            }
            self.last_activity = None;
        } else if self.has_bgm() {
            self.ensure_backend();
        }
    }

    /// Close the ALSA/SDL audio stream when idle (no BGM, no active game stream, and no active SFX
    /// for `IDLE_SUSPEND_DELAY`) so hardware codecs like RK817 power down the speaker amp instead
    /// of outputting hiss.
    pub fn tick_idle(&mut self) {
        self.check_sfx_hot_reload(false);
        let Some(worker) = self.worker.as_ref() else {
            return;
        };
        if !worker.is_desired_open() {
            return;
        }
        let is_silent = self
            .mixer
            .lock()
            .map(|g| {
                g.muted
                    || (!g.pcm_active
                        && g.bgm.is_none()
                        && g.voices.iter().all(|v| v.is_none()))
            })
            .unwrap_or(true);
        if is_silent {
            let expired = self
                .last_activity
                .map(|t| t.elapsed() >= IDLE_SUSPEND_DELAY)
                .unwrap_or(true);
            if expired {
                worker.close_async();
                self.last_activity = None;
            }
        }
    }

    /// Enter in-process game audio passthrough mode (suppresses UI BGM while reusing the same
    /// SDL2/ALSA audio stream and RK817 volume curve).
    pub fn begin_game_stream(&mut self) {
        if let Ok(mut guard) = self.mixer.lock() {
            guard.pcm_active = true;
            guard.clear_pcm();
        }
        if self.enabled && !self.is_muted() {
            self.ensure_backend();
            self.last_activity = Some(Instant::now());
        }
    }

    /// Push interleaved 44.1 kHz stereo `i16` PCM samples from an in-process libretro core.
    pub fn push_pcm_i16(&mut self, samples: &[i16]) {
        if !self.enabled || self.is_muted() || samples.len() < 2 {
            return;
        }
        self.ensure_backend();
        if let Ok(mut guard) = self.mixer.lock() {
            guard.pcm_active = true;
            guard.push_pcm_i16(samples);
            self.last_activity = Some(Instant::now());
        }
    }

    /// Number of queued stereo PCM samples still waiting in the game-stream ring buffer.
    pub fn pending_pcm_samples(&self) -> usize {
        self.mixer.lock().map(|g| g.pcm_len).unwrap_or(0)
    }

    /// Flush queued game PCM samples immediately (e.g. upon opening the in-game pause menu).
    pub fn clear_game_stream(&mut self) {
        if let Ok(mut guard) = self.mixer.lock() {
            guard.clear_pcm();
        }
    }

    /// Leave in-process game audio passthrough mode and resume UI BGM fade-in if configured.
    pub fn end_game_stream(&mut self) {
        if let Ok(mut guard) = self.mixer.lock() {
            guard.pcm_active = false;
            guard.clear_pcm();
            guard.reset_fade_and_spectrum();
        }
        self.last_activity = Some(Instant::now());
    }

    /// Release ALSA / SDL audio device synchronously before handing off to an external emulator
    /// or entering system suspend.
    pub fn pause_and_release(&mut self) {
        if let Some(worker) = self.worker.as_ref() {
            worker.close_sync();
        }
        self.last_activity = None;
        if let Ok(mut guard) = self.mixer.lock() {
            guard.reset_fade_and_spectrum();
        }
    }

    /// Re-open SDL audio device after returning from an external emulator only if BGM is active.
    pub fn resume(&mut self) {
        if self.enabled && self.has_bgm() && !self.is_muted() {
            self.ensure_backend();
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

#[cfg_attr(not(unix), allow(dead_code))]
#[inline]
fn soft_limit_game(x: f32) -> f32 {
    let y = x * GAME_PCM_GAIN;
    let ay = y.abs();
    if ay <= 0.85 {
        y
    } else {
        y.signum() * (0.85 + 0.14 * ((ay - 0.85) / 0.14).tanh())
    }
}

pub fn default_bgm_dir() -> PathBuf {
    std::env::var_os("FLUXUI_BGM_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Bgm"))
}

pub fn default_sounds_dir() -> PathBuf {
    std::env::var_os("FLUXUI_SOUNDS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/mnt/sdcard/Sounds"))
}

fn find_audio_stem_case_insensitive(dir: &Path, stem: &str) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    const EXTS: [&str; 3] = ["ogg", "mp3", "wav"];
    for ext in EXTS {
        let p = dir.join(format!("{stem}.{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    let mut matches: Vec<(usize, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(fstem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !fstem.eq_ignore_ascii_case(stem) {
            continue;
        }
        let Some(ext) = p.extension().and_then(|s| s.to_str()) else {
            continue;
        };
        if let Some(pri) = EXTS.iter().position(|&e| e.eq_ignore_ascii_case(ext)) {
            matches.push((pri, p));
        }
    }
    matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    matches.into_iter().next().map(|(_, p)| p)
}

/// Resolve BGM path with priority:
/// 1. `<bgm_dir>/<platform_id>.{ogg,mp3,wav}` (case-insensitive)
/// 2. `<mod_root>/bgm/<platform_id>.{ogg,mp3,wav}`
/// 3. `<bgm_dir>/default.{ogg,mp3,wav}` or `<mod_root>/<scheme_bgm_file>`
pub fn resolve_platform_bgm_path(
    bgm_dir: &Path,
    mod_root: Option<&Path>,
    platform_id: &str,
    scheme_bgm_file: Option<&str>,
) -> Option<PathBuf> {
    if !platform_id.is_empty() {
        if let Some(p) = find_audio_stem_case_insensitive(bgm_dir, platform_id) {
            return Some(p);
        }
        if let Some(mroot) = mod_root {
            if let Some(p) = find_audio_stem_case_insensitive(&mroot.join("bgm"), platform_id) {
                return Some(p);
            }
        }
    }
    if let Some(p) = find_audio_stem_case_insensitive(bgm_dir, "default") {
        return Some(p);
    }
    if let Some(rel) = scheme_bgm_file {
        let base = mod_root.unwrap_or_else(|| Path::new("."));
        let candidate = base.join(rel);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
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
        assert_eq!(engine.pending_pcm_samples(), 0);
        engine.pause_and_release();
        engine.resume();
        assert!(!engine.is_active());
    }

    #[test]
    fn pending_pcm_samples_tracks_queue_and_resets_on_end() {
        let mut engine = AudioEngine::open_best_effort(true);
        engine.begin_game_stream();
        engine.push_pcm_i16(&[1000, -1000, 2000, -2000]);
        assert_eq!(engine.pending_pcm_samples(), 4);
        engine.end_game_stream();
        assert_eq!(engine.pending_pcm_samples(), 0);
    }

    #[test]
    fn sounds_dir_hot_reload_detects_preset_and_custom_wav() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("fluxui_sounds_watch_{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();

        let mut engine = AudioEngine::open_with_sounds_dir(false, dir.clone());
        assert!(!engine.check_sfx_hot_reload(true));

        std::fs::write(dir.join("preset.txt"), "retro_chip\n").unwrap();
        assert!(engine.check_sfx_hot_reload(true));
        assert!(!engine.check_sfx_hot_reload(true));

        let wav = encode_mono_wav(&[0.2, -0.2, 0.4, -0.4]);
        std::fs::write(dir.join("tick.wav"), &wav).unwrap();
        assert!(engine.check_sfx_hot_reload(true));
        let tick_len = engine.mixer.lock().unwrap().sfx.samples(SfxKind::Tick).len();
        assert_eq!(tick_len, 4);

        let theme_sfx = dir.join("theme_sfx");
        std::fs::create_dir_all(&theme_sfx).unwrap();
        let theme_tick = encode_mono_wav(&[0.5, -0.5, 0.5, -0.5, 0.25, -0.25]);
        std::fs::write(theme_sfx.join("tick.wav"), &theme_tick).unwrap();
        engine.set_theme_sfx_dir(Some(theme_sfx.clone()));
        let tick_len_theme = engine.mixer.lock().unwrap().sfx.samples(SfxKind::Tick).len();
        assert_eq!(tick_len_theme, 6);

        engine.set_theme_sfx_dir(None);
        let tick_len_reverted = engine.mixer.lock().unwrap().sfx.samples(SfxKind::Tick).len();
        assert_eq!(tick_len_reverted, 4);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_bgm_file_degrades_gracefully() {
        let mut engine = AudioEngine::open_best_effort(true);
        assert!(!engine.is_active());
        assert!(!engine.start_bgm("/tmp/nonexistent-fluxui-bgm.wav"));
        assert!(!engine.has_bgm());
        assert!(engine.latest_spectrum().is_none());
        engine.tick_idle();
        assert!(!engine.is_active());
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

    #[test]
    fn game_pcm_passthrough_streams_caps_latency_and_suppresses_bgm() {
        let mut mixer = MixerState::new();
        let bgm_frames = vec![[0.8f32, 0.8f32]; 1024];
        mixer.set_bgm(PathBuf::from("bgm.wav"), BgmTrack { frames: bgm_frames });
        mixer.pcm_active = true;

        let mut big = Vec::with_capacity(MAX_GAME_PCM_LATENCY_SAMPLES + 2048);
        for i in 0..((MAX_GAME_PCM_LATENCY_SAMPLES + 2048) / 2) {
            let v = if i < 1024 { 500i16 } else { 10_000i16 };
            big.push(v);
            big.push(-v);
        }
        mixer.push_pcm_i16(&big);
        assert_eq!(mixer.pcm_len, MAX_GAME_PCM_LATENCY_SAMPLES);

        let mut out = vec![0i16; 512];
        mixer.render_interleaved_s16(&mut out);
        assert!(out[0] > 12_000 && out[1] < -12_000, "out=({}, {})", out[0], out[1]);

        mixer.clear_pcm();
        let mut silence = vec![0i16; 512];
        mixer.render_interleaved_s16(&mut silence);
        assert!(silence.iter().all(|&s| s == 0));
    }

    #[test]
    fn bgm_fade_in_and_fade_out_ramp_smoothly_and_swap_track() {
        let mut mixer = MixerState::new();
        mixer.bgm_volume = 1.0;
        let track_a = BgmTrack {
            frames: vec![[0.5f32, 0.5f32]; 64],
        };
        let track_b = BgmTrack {
            frames: vec![[0.8f32, 0.8f32]; 64],
        };

        mixer.set_bgm(PathBuf::from("a.ogg"), track_a);
        assert_eq!(mixer.bgm_fade_dir, 1);

        let mut buf = vec![0i16; (SAMPLE_RATE as usize * 400 / 1000) * 2];
        mixer.render_interleaved_s16(&mut buf);
        assert!((mixer.bgm_fade - 1.0).abs() < 1e-4);
        assert!(buf[0].abs() < 20);
        assert!(buf[buf.len() - 2] > 10_000);

        mixer.set_bgm(PathBuf::from("b.mp3"), track_b);
        assert_eq!(mixer.bgm_fade_dir, -1);
        assert!(mixer.pending_bgm.is_some());

        mixer.render_interleaved_s16(&mut buf);
        assert_eq!(mixer.bgm_path.as_deref(), Some(Path::new("b.mp3")));
        assert_eq!(mixer.bgm_fade_dir, 1);

        mixer.render_interleaved_s16(&mut buf);
        assert!((mixer.bgm_fade - 1.0).abs() < 1e-4);
        mixer.request_stop_bgm();
        mixer.render_interleaved_s16(&mut buf);
        assert!(mixer.bgm.is_none());
    }

    #[test]
    fn platform_bgm_priority_resolves_sdcard_then_mod_then_default() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("fluxui_bgm_prio_{nanos}"));
        let bgm_dir = root.join("Bgm");
        let mod_dir = root.join("Mod");
        std::fs::create_dir_all(mod_dir.join("bgm")).unwrap();
        std::fs::create_dir_all(&bgm_dir).unwrap();

        let def_file = bgm_dir.join("default.wav");
        let mod_gba = mod_dir.join("bgm").join("gba.mp3");
        let sd_gba = bgm_dir.join("GBA.ogg");
        std::fs::write(&def_file, b"d").unwrap();
        std::fs::write(&mod_gba, b"m").unwrap();
        std::fs::write(&sd_gba, b"s").unwrap();

        assert_eq!(
            resolve_platform_bgm_path(&bgm_dir, Some(&mod_dir), "gba", None),
            Some(sd_gba)
        );
        assert_eq!(
            resolve_platform_bgm_path(&root.join("empty"), Some(&mod_dir), "gba", None),
            Some(mod_gba)
        );
        assert_eq!(
            resolve_platform_bgm_path(&bgm_dir, Some(&mod_dir), "nes", None),
            Some(def_file)
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pcm_clip_streams_full_buffer_without_ring_truncation() {
        let mut mixer = MixerState::new();
        let clip_samples = MAX_GAME_PCM_LATENCY_SAMPLES + 4096;
        let clip: Vec<i16> = (0..clip_samples)
            .map(|i| if i % 2 == 0 { 8000 } else { -8000 })
            .collect();
        mixer.pcm_active = true;
        mixer.pcm_clip = Some(clip);
        mixer.pcm_clip_pos = 0;

        let mut total_nonzero = 0usize;
        let mut out = vec![0i16; 2048];
        for _ in 0..8 {
            mixer.render_interleaved_s16(&mut out);
            total_nonzero += out.iter().filter(|&&s| s.abs() > 1000).count();
        }
        assert!(total_nonzero >= clip_samples);
        assert!(mixer.pcm_clip.is_none());
    }

    #[test]
    fn pcm_clip_auto_releases_and_fades_in_bgm_after_completion() {
        let mut mixer = MixerState::new();
        mixer.bgm_volume = 1.0;
        // Start a short PCM boot clip with auto-release enabled.
        let clip: Vec<i16> = (0..512)
            .map(|i| if i % 2 == 0 { 10_000 } else { -10_000 })
            .collect();
        mixer.pcm_active = true;
        mixer.pcm_clip_auto_release = true;
        mixer.pcm_clip = Some(clip);
        mixer.pcm_clip_pos = 0;

        // Pre-load BGM while boot clip is still playing (simulates sync_theme_bgm right after crossfade).
        let bgm_frames = vec![[0.6f32, 0.6f32]; 128];
        mixer.set_bgm(PathBuf::from("theme.ogg"), BgmTrack { frames: bgm_frames });
        assert!(mixer.pcm_active);
        assert_eq!(mixer.bgm_fade, 0.0);
        assert_eq!(mixer.bgm_fade_dir, 1);

        // First buffer: still inside clip (256 frames = 512 samples) -> BGM stays suppressed.
        let mut out1 = vec![0i16; 256];
        mixer.render_interleaved_s16(&mut out1);
        assert!(mixer.pcm_active);
        assert_eq!(mixer.bgm_fade, 0.0);
        assert!(out1[0] > 12_000 && out1[1] < -12_000);

        // Drain rest of clip + tail decay + 400ms of BGM fade-in.
        let mut out2 = vec![0i16; (SAMPLE_RATE as usize * 420 / 1000) * 2];
        mixer.render_interleaved_s16(&mut out2);
        assert!(!mixer.pcm_active);
        assert!(!mixer.pcm_clip_auto_release);
        assert!((mixer.bgm_fade - 1.0).abs() < 1e-3);
        assert!(out2[out2.len() - 2] > 10_000);
        assert!(out2[out2.len() - 1] > 10_000);
    }
    #[test]
    fn async_backend_worker_handles_idle_suspend_and_sync_release() {
        let mut engine = AudioEngine::open_best_effort(true);
        engine.play_sfx(SfxKind::Tick);
        engine.last_activity =
            Some(Instant::now() - IDLE_SUSPEND_DELAY - Duration::from_millis(50));
        if let Ok(mut g) = engine.mixer.lock() {
            g.voices = [None; MAX_VOICES];
        }
        let start = Instant::now();
        engine.tick_idle();
        assert!(start.elapsed() < Duration::from_millis(100));
        assert!(engine.last_activity.is_none());
        engine.pause_and_release();
        assert!(!engine.is_active());
    }
}

impl AudioEngine {
    /// Play a full in-memory 44.1 kHz stereo `i16` PCM clip directly from the audio callback
    /// without ring-buffer throttling (eliminates underrun during boot animation playback).
    pub fn play_pcm_clip(&mut self, mut samples: Vec<i16>) {
        let valid = samples.len() & !1;
        if !self.enabled || self.is_muted() || valid == 0 {
            return;
        }
        samples.truncate(valid);
        self.ensure_backend();
        if let Ok(mut guard) = self.mixer.lock() {
            guard.clear_pcm();
            guard.pcm_active = true;
            guard.pcm_clip_auto_release = true;
            guard.pcm_clip = Some(samples);
            guard.pcm_clip_pos = 0;
            self.last_activity = Some(Instant::now());
        }
    }

    /// Returns `true` while an in-memory PCM clip started via `play_pcm_clip` still has
    /// unconsumed samples waiting for the audio callback.
    pub fn is_pcm_clip_playing(&self) -> bool {
        self.mixer
            .lock()
            .map(|g| {
                g.pcm_clip
                    .as_ref()
                    .is_some_and(|c| g.pcm_clip_pos + 2 <= c.len())
            })
            .unwrap_or(false)
    }
}
