//! Fixed-budget ring buffer and non-blocking background worker for real-time libretro
//! state rewind using byte-wise XOR delta + LZ4 (`lz4_flex`) compression with an OOM
//! circuit breaker.
//!
//! Because 95–99% of emulator RAM/VRAM stays unchanged between consecutive snapshots,
//! XOR + LZ4 typically achieves 30×–150× compression over raw frames at very high speed.
//! Offloading compression to a dedicated `"flux-rewind"` worker thread keeps the 60 Hz
//! emulation loop free of compression stalls on RK3562.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::mpsc::{self, Sender, SyncSender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

/// Maximum single serialized state size (4 MiB) allowed for rewind recording.
/// Heavy cores (PS1/N64/DC) exceeding this threshold trip the circuit breaker to prevent OOM on RK3562.
pub const MAX_REWIND_STATE_BYTES: usize = 4 * 1024 * 1024;

/// Default frame interval between rewind snapshots (~33ms at 60 FPS => 30 snapshots/sec,
/// yielding smooth 60 FPS reverse playback at ~2× speed while holding Rewind).
pub const REWIND_SAMPLE_INTERVAL_FRAMES: u32 = 2;

/// Bounded queue capacity for asynchronous rewind pushes so the emulation loop never blocks.
const REWIND_QUEUE_CAPACITY: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RewindCircuitBreak {
    pub state_bytes: usize,
}

#[derive(Debug)]
enum DeltaEntry {
    /// Byte-wise XOR delta (`prev ^ curr`) compressed with `lz4_flex::compress`.
    Lz4Xor(Vec<u8>),
    /// Fallback when a core's serialized state size changes dynamically between snapshots.
    Full(Vec<u8>),
}

impl DeltaEntry {
    fn approx_bytes(&self) -> usize {
        match self {
            Self::Lz4Xor(buf) | Self::Full(buf) => buf.len() + 16,
        }
    }
}

#[derive(Debug)]
pub struct RewindBuffer {
    current_state: Option<Vec<u8>>,
    deltas: VecDeque<DeltaEntry>,
    scratch: Vec<u8>,
    used_bytes: usize,
    max_bytes: usize,
    disabled_by_oom_guard: bool,
}

impl RewindBuffer {
    pub fn new(budget_mb: u32) -> Self {
        let clamped_mb = budget_mb.clamp(16, 128) as usize;
        Self {
            current_state: None,
            deltas: VecDeque::new(),
            scratch: Vec::new(),
            used_bytes: 0,
            max_bytes: clamped_mb * 1024 * 1024,
            disabled_by_oom_guard: false,
        }
    }

    pub fn from_max_bytes(max_bytes: usize) -> Self {
        Self {
            current_state: None,
            deltas: VecDeque::new(),
            scratch: Vec::new(),
            used_bytes: 0,
            max_bytes: max_bytes.max(1024),
            disabled_by_oom_guard: false,
        }
    }

    pub fn len(&self) -> usize {
        if self.current_state.is_some() {
            1 + self.deltas.len()
        } else {
            0
        }
    }

    pub fn is_empty(&self) -> bool {
        self.current_state.is_none()
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled_by_oom_guard
    }

    /// Estimated seconds of gameplay currently stored in the rewind ring buffer.
    pub fn buffered_seconds(&self, sample_interval_frames: u32, fps: f64) -> f32 {
        let count = self.len();
        if count == 0 || sample_interval_frames == 0 || fps <= 1.0 {
            return 0.0;
        }
        ((count as f64 * sample_interval_frames as f64) / fps) as f32
    }

    pub fn usage_pct(&self) -> u8 {
        if self.max_bytes == 0 || self.current_state.is_none() {
            return 0;
        }
        (((self.used_bytes as u64 * 100) / self.max_bytes as u64).min(100) as u8).max(1)
    }

    pub fn clear(&mut self) {
        self.current_state = None;
        self.deltas.clear();
        self.used_bytes = 0;
    }

    pub fn push(&mut self, state: Vec<u8>) -> Result<(), RewindCircuitBreak> {
        if self.disabled_by_oom_guard {
            return Err(RewindCircuitBreak {
                state_bytes: state.len(),
            });
        }
        if state.len() > MAX_REWIND_STATE_BYTES || state.len() > self.max_bytes {
            self.clear();
            self.disabled_by_oom_guard = true;
            return Err(RewindCircuitBreak {
                state_bytes: state.len(),
            });
        }

        if let Some(prev) = self.current_state.replace(state) {
            let cur_ref = self.current_state.as_deref().unwrap_or(&[]);
            let delta = if prev.len() == cur_ref.len() {
                self.scratch.resize(prev.len(), 0);
                for ((dst, &p), &c) in self
                    .scratch
                    .iter_mut()
                    .zip(prev.iter())
                    .zip(cur_ref.iter())
                {
                    *dst = p ^ c;
                }
                DeltaEntry::Lz4Xor(lz4_flex::compress(&self.scratch))
            } else {
                DeltaEntry::Full(prev.clone())
            };
            let delta_bytes = delta.approx_bytes();
            let prev_len = prev.len();
            let cur_len = cur_ref.len();
            self.used_bytes = self
                .used_bytes
                .saturating_sub(prev_len)
                .saturating_add(cur_len)
                .saturating_add(delta_bytes);
            self.deltas.push_back(delta);

            while self.used_bytes > self.max_bytes {
                let Some(oldest) = self.deltas.pop_front() else {
                    break;
                };
                self.used_bytes = self.used_bytes.saturating_sub(oldest.approx_bytes());
            }
        } else {
            self.used_bytes = self.current_state.as_ref().map_or(0, Vec::len);
        }

        Ok(())
    }

    pub fn pop(&mut self) -> Option<Vec<u8>> {
        let cur = self.current_state.take()?;
        if let Some(delta) = self.deltas.pop_back() {
            let delta_bytes = delta.approx_bytes();
            let prev = match &delta {
                DeltaEntry::Full(raw) => Some(raw.clone()),
                DeltaEntry::Lz4Xor(compressed) => {
                    let mut out = vec![0u8; cur.len()];
                    if lz4_flex::decompress_into(compressed, &mut out).is_ok() {
                        for (p, &c) in out.iter_mut().zip(cur.iter()) {
                            *p ^= c;
                        }
                        Some(out)
                    } else {
                        None
                    }
                }
            };
            if let Some(prev) = prev {
                self.used_bytes = self
                    .used_bytes
                    .saturating_sub(cur.len())
                    .saturating_sub(delta_bytes)
                    .saturating_add(prev.len());
                self.current_state = Some(prev);
            } else {
                self.deltas.clear();
                self.used_bytes = 0;
            }
        } else {
            self.used_bytes = 0;
        }
        Some(cur)
    }
}

enum RewindMsg {
    Push(Vec<u8>),
    Pop(Sender<Option<Vec<u8>>>),
    Clear,
}

/// Non-blocking background rewind worker.
///
/// `push()` hands raw serialized states to a dedicated thread over a bounded channel using
/// `try_send` so normal gameplay and fast-forward never hitch on XOR+LZ4 compression.
/// `pop()` synchronously retrieves the latest snapshot when rewinding at 60 Hz.
pub struct RewindThread {
    tx: Option<SyncSender<RewindMsg>>,
    disabled: Arc<AtomicBool>,
    fill_pct: Arc<AtomicU8>,
    frame_count: Arc<AtomicU32>,
    join: Option<JoinHandle<()>>,
}

impl RewindThread {
    pub fn spawn(budget_mb: u32) -> Self {
        Self::spawn_with_buffer(RewindBuffer::new(budget_mb))
    }

    pub fn spawn_with_max_bytes(max_bytes: usize) -> Self {
        Self::spawn_with_buffer(RewindBuffer::from_max_bytes(max_bytes))
    }

    fn spawn_with_buffer(mut buf: RewindBuffer) -> Self {
        let (tx, rx) = mpsc::sync_channel::<RewindMsg>(REWIND_QUEUE_CAPACITY);
        let disabled = Arc::new(AtomicBool::new(false));
        let fill_pct = Arc::new(AtomicU8::new(0));
        let frame_count = Arc::new(AtomicU32::new(0));

        let w_disabled = Arc::clone(&disabled);
        let w_fill = Arc::clone(&fill_pct);
        let w_count = Arc::clone(&frame_count);

        let join = thread::Builder::new()
            .name("flux-rewind".into())
            .spawn(move || {
                while let Ok(msg) = rx.recv() {
                    match msg {
                        RewindMsg::Push(state) => {
                            if buf.push(state).is_err() {
                                w_disabled.store(true, Ordering::Release);
                            }
                            w_fill.store(buf.usage_pct(), Ordering::Relaxed);
                            w_count.store(buf.len().min(u32::MAX as usize) as u32, Ordering::Relaxed);
                        }
                        RewindMsg::Pop(reply) => {
                            let snap = buf.pop();
                            w_fill.store(buf.usage_pct(), Ordering::Relaxed);
                            w_count.store(buf.len().min(u32::MAX as usize) as u32, Ordering::Relaxed);
                            let _ = reply.send(snap);
                        }
                        RewindMsg::Clear => {
                            buf.clear();
                            w_fill.store(0, Ordering::Relaxed);
                            w_count.store(0, Ordering::Relaxed);
                        }
                    }
                }
            })
            .ok();

        if join.is_none() {
            disabled.store(true, Ordering::Release);
        }

        Self {
            tx: Some(tx),
            disabled,
            fill_pct,
            frame_count,
            join,
        }
    }

    /// Enqueue a serialized snapshot for asynchronous XOR+LZ4 compression.
    /// Drops the snapshot rather than blocking if the worker queue is temporarily full.
    pub fn push(&self, state: Vec<u8>) {
        if self.disabled.load(Ordering::Acquire) {
            return;
        }
        if state.len() > MAX_REWIND_STATE_BYTES {
            self.disabled.store(true, Ordering::Release);
            if let Some(tx) = &self.tx {
                let _ = tx.try_send(RewindMsg::Clear);
            }
            return;
        }
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(RewindMsg::Push(state));
        }
    }

    /// Synchronously pop the most recent snapshot for 60 Hz reverse playback.
    pub fn pop(&self) -> Option<Vec<u8>> {
        if self.disabled.load(Ordering::Acquire) {
            return None;
        }
        let tx = self.tx.as_ref()?;
        let (reply_tx, reply_rx) = mpsc::channel();
        if tx.send(RewindMsg::Pop(reply_tx)).is_err() {
            return None;
        }
        reply_rx.recv().ok().flatten()
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled.load(Ordering::Acquire)
    }

    pub fn fill_pct(&self) -> u8 {
        self.fill_pct.load(Ordering::Relaxed)
    }

    pub fn frame_count(&self) -> u32 {
        self.frame_count.load(Ordering::Relaxed)
    }

    pub fn buffered_seconds(&self, sample_interval_frames: u32, fps: f64) -> f32 {
        let count = self.frame_count();
        if count == 0 || sample_interval_frames == 0 || fps <= 1.0 {
            return 0.0;
        }
        ((count as f64 * sample_interval_frames as f64) / fps) as f32
    }
}

impl Drop for RewindThread {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prng_bytes(mut seed: u32, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            out.push((seed >> 16) as u8);
        }
        out
    }

    #[test]
    fn xor_lz4_roundtrips_losslessly_including_unaligned_tail_bytes() {
        let mut rb = RewindBuffer::from_max_bytes(256 * 1024);
        let mut states = Vec::new();
        let mut s = vec![0xA5u8; 1027]; // non-4-byte-aligned length
        for step in 0..25usize {
            s[step * 17 % 1027] = (step as u8).wrapping_mul(37);
            s[1025] = step as u8;
            s[1026] = (step as u8) ^ 0xFF;
            states.push(s.clone());
            rb.push(s.clone()).unwrap();
        }
        assert_eq!(rb.len(), 25);
        // 25 * 1027 raw = 25,675 bytes; XOR+LZ4 should keep total well under 3,500 bytes
        assert!(
            rb.used_bytes() < 3500,
            "expected strong XOR+LZ4 compression, got {} bytes",
            rb.used_bytes()
        );

        for expected in states.into_iter().rev() {
            let popped = rb.pop().expect("state present");
            assert_eq!(popped, expected);
        }
        assert!(rb.pop().is_none());
        assert_eq!(rb.used_bytes(), 0);
        assert_eq!(rb.len(), 0);
    }

    #[test]
    fn xor_lz4_achieves_high_compression_and_long_history_within_budget() {
        // Simulate 64 KiB GBA-like snapshots where ~128 bytes change per frame, inside a 512 KiB budget.
        // Uncompressed would hold only 8 frames; XOR+LZ4 should hold 150 frames easily.
        let mut rb = RewindBuffer::from_max_bytes(512 * 1024);
        let mut frame = vec![0x11u8; 64 * 1024];
        for i in 0..150usize {
            let base = (i * 128) % (64 * 1024 - 128);
            for b in &mut frame[base..base + 128] {
                *b = b.wrapping_add((i as u8).wrapping_add(1));
            }
            rb.push(frame.clone()).unwrap();
        }
        assert!(
            rb.len() >= 140,
            "expected >=140 compressed frames in 512 KiB, got {}",
            rb.len()
        );
        assert!(rb.used_bytes() <= rb.max_bytes());
        assert!(rb.buffered_seconds(REWIND_SAMPLE_INTERVAL_FRAMES, 60.0) >= 4.5);
    }

    #[test]
    fn ring_eviction_strictly_respects_memory_budget() {
        let mut rb = RewindBuffer::from_max_bytes(1024);
        // High-entropy 400-byte states so each incompressible LZ4 delta is ~420 bytes
        let s1 = prng_bytes(0x1234_5678, 400);
        let s2 = prng_bytes(0x9ABC_DEF1, 400);
        let s3 = prng_bytes(0xCAFE_BABE, 400);

        rb.push(s1).unwrap();
        rb.push(s2.clone()).unwrap();
        assert_eq!(rb.len(), 2);
        assert!(rb.used_bytes() <= 1024);

        rb.push(s3.clone()).unwrap();
        assert!(rb.used_bytes() <= 1024);
        assert_eq!(rb.len(), 2);

        assert_eq!(rb.pop().unwrap(), s3);
        assert_eq!(rb.pop().unwrap(), s2);
        assert!(rb.pop().is_none());
        assert_eq!(rb.used_bytes(), 0);
    }

    #[test]
    fn circuit_breaker_disables_rewind_for_oversized_states() {
        let mut rb = RewindBuffer::new(32);
        rb.push(vec![9u8; 1024]).unwrap();
        assert_eq!(rb.len(), 1);

        let err = rb.push(vec![0u8; MAX_REWIND_STATE_BYTES + 1]).unwrap_err();
        assert_eq!(err.state_bytes, MAX_REWIND_STATE_BYTES + 1);
        assert!(rb.is_disabled());
        assert_eq!(rb.len(), 0);
        assert_eq!(rb.used_bytes(), 0);
    }

    #[test]
    fn rewind_thread_roundtrips_and_tracks_frame_count() {
        let rt = RewindThread::spawn_with_max_bytes(256 * 1024);
        let mut s1 = vec![0x22u8; 4096];
        let mut s2 = s1.clone();
        s2[100] = 0x99;
        let mut s3 = s2.clone();
        s3[200] = 0x77;

        // Push synchronously-paced states and verify LIFO pop order
        rt.push(s1.clone());
        std::thread::sleep(std::time::Duration::from_millis(5));
        rt.push(s2.clone());
        std::thread::sleep(std::time::Duration::from_millis(5));
        rt.push(s3.clone());

        assert_eq!(rt.pop().as_deref(), Some(s3.as_slice()));
        assert_eq!(rt.frame_count(), 2);
        assert!(rt.fill_pct() >= 1);
        assert_eq!(rt.pop().as_deref(), Some(s2.as_slice()));
        assert_eq!(rt.pop().as_deref(), Some(s1.as_slice()));
        assert_eq!(rt.pop(), None);
        assert_eq!(rt.frame_count(), 0);
        assert_eq!(rt.fill_pct(), 0);

        s1[0] = 0;
        let _ = s1;
    }
}
