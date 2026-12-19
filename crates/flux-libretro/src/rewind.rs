//! Fixed-budget ring buffer for real-time libretro state rewind using RetroArch-style
//! word-level XOR delta + zero-run-length (RLE) compression with an OOM circuit breaker.
//!
//! Because 95–99% of emulator RAM/VRAM stays unchanged between consecutive snapshots,
//! XOR-RLE typically achieves 20×–100× compression over raw frames, turning a 48 MiB
//! RAM budget into several minutes of continuous rewind history with sub-millisecond
//! encode/decode cost on RK3562.

use std::collections::VecDeque;

/// Maximum single serialized state size (4 MiB) allowed for rewind recording.
/// Heavy cores (PS1/N64/DC) exceeding this threshold trip the circuit breaker to prevent OOM on RK3562.
pub const MAX_REWIND_STATE_BYTES: usize = 4 * 1024 * 1024;

/// Default frame interval between rewind snapshots (~33ms at 60 FPS => 30 snapshots/sec,
/// yielding smooth 60 FPS reverse playback at ~2× speed while holding Rewind).
pub const REWIND_SAMPLE_INTERVAL_FRAMES: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RewindCircuitBreak {
    pub state_bytes: usize,
}

#[derive(Debug)]
enum DeltaEntry {
    /// Word-level XOR delta compressed with zero-run skipping.
    /// `words` encodes repeating chunks of `[zero_skip_count, nonzero_word_count, w0, w1, ...]`.
    /// `tail[0..tail_len]` stores the XOR of trailing `len % 4` bytes.
    XorRle {
        words: Vec<u32>,
        tail: [u8; 3],
        tail_len: u8,
    },
    /// Fallback when a core's serialized state size changes dynamically between snapshots.
    Full(Vec<u8>),
}

impl DeltaEntry {
    fn approx_bytes(&self) -> usize {
        match self {
            Self::XorRle { words, .. } => words.len() * std::mem::size_of::<u32>() + 16,
            Self::Full(raw) => raw.len() + 16,
        }
    }
}

fn encode_delta(prev: &[u8], curr: &[u8]) -> DeltaEntry {
    if prev.len() != curr.len() {
        return DeltaEntry::Full(prev.to_vec());
    }
    let word_count = prev.len() / 4;
    let mut words = Vec::with_capacity(64);
    let mut i = 0usize;

    while i < word_count {
        let mut zero_run = 0u32;
        while i < word_count {
            let off = i * 4;
            let pw = u32::from_ne_bytes([prev[off], prev[off + 1], prev[off + 2], prev[off + 3]]);
            let cw = u32::from_ne_bytes([curr[off], curr[off + 1], curr[off + 2], curr[off + 3]]);
            if (pw ^ cw) == 0 {
                zero_run += 1;
                i += 1;
            } else {
                break;
            }
        }
        if i >= word_count {
            break;
        }
        words.push(zero_run);
        let len_slot = words.len();
        words.push(0);
        let mut nz_run = 0u32;
        while i < word_count {
            let off = i * 4;
            let pw = u32::from_ne_bytes([prev[off], prev[off + 1], prev[off + 2], prev[off + 3]]);
            let cw = u32::from_ne_bytes([curr[off], curr[off + 1], curr[off + 2], curr[off + 3]]);
            let x = pw ^ cw;
            if x == 0 {
                break;
            }
            words.push(x);
            nz_run += 1;
            i += 1;
        }
        words[len_slot] = nz_run;
    }

    let base = word_count * 4;
    let rem = prev.len() - base;
    let mut tail = [0u8; 3];
    for k in 0..rem {
        tail[k] = prev[base + k] ^ curr[base + k];
    }

    DeltaEntry::XorRle {
        words,
        tail,
        tail_len: rem as u8,
    }
}

fn apply_delta_to_prev(curr: &[u8], delta: &DeltaEntry) -> Vec<u8> {
    match delta {
        DeltaEntry::Full(raw) => raw.clone(),
        DeltaEntry::XorRle {
            words,
            tail,
            tail_len,
        } => {
            let mut prev = curr.to_vec();
            let word_count = prev.len() / 4;
            let mut word_idx = 0usize;
            let mut pos = 0usize;
            while pos + 1 < words.len() {
                let zero_skip = words[pos] as usize;
                let nz_count = words[pos + 1] as usize;
                pos += 2;
                word_idx = word_idx.saturating_add(zero_skip);
                for _ in 0..nz_count {
                    if pos >= words.len() || word_idx >= word_count {
                        break;
                    }
                    let off = word_idx * 4;
                    let cw = u32::from_ne_bytes([
                        prev[off],
                        prev[off + 1],
                        prev[off + 2],
                        prev[off + 3],
                    ]);
                    let pw = (cw ^ words[pos]).to_ne_bytes();
                    prev[off..off + 4].copy_from_slice(&pw);
                    word_idx += 1;
                    pos += 1;
                }
            }
            let base = word_count * 4;
            let rem = (*tail_len as usize).min(prev.len().saturating_sub(base));
            for k in 0..rem {
                prev[base + k] ^= tail[k];
            }
            prev
        }
    }
}

#[derive(Debug)]
pub struct RewindBuffer {
    current_state: Option<Vec<u8>>,
    deltas: VecDeque<DeltaEntry>,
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
            used_bytes: 0,
            max_bytes: clamped_mb * 1024 * 1024,
            disabled_by_oom_guard: false,
        }
    }

    pub fn from_max_bytes(max_bytes: usize) -> Self {
        Self {
            current_state: None,
            deltas: VecDeque::new(),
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
        if self.max_bytes == 0 {
            return 0;
        }
        ((self.used_bytes as u64 * 100) / self.max_bytes as u64).min(100) as u8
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
            let delta = encode_delta(&prev, cur_ref);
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
            let prev = apply_delta_to_prev(&cur, &delta);
            self.used_bytes = self
                .used_bytes
                .saturating_sub(cur.len())
                .saturating_sub(delta_bytes)
                .saturating_add(prev.len());
            self.current_state = Some(prev);
        } else {
            self.used_bytes = 0;
        }
        Some(cur)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xor_rle_roundtrips_losslessly_including_unaligned_tail_bytes() {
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
        // 25 * 1027 raw = 25,675 bytes; XOR-RLE should keep total well under 3,500 bytes
        assert!(
            rb.used_bytes() < 3500,
            "expected strong XOR-RLE compression, got {} bytes",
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
    fn xor_rle_achieves_high_compression_and_long_history_within_budget() {
        // Simulate 64 KiB GBA-like snapshots where ~128 bytes change per frame, inside a 512 KiB budget.
        // Uncompressed would hold only 8 frames; XOR-RLE should hold 120+ frames easily.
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
            rb.len() >= 120,
            "expected >=120 compressed frames in 512 KiB, got {}",
            rb.len()
        );
        assert!(rb.used_bytes() <= rb.max_bytes());
        assert!(rb.buffered_seconds(REWIND_SAMPLE_INTERVAL_FRAMES, 60.0) >= 4.0);
    }

    #[test]
    fn ring_eviction_strictly_respects_memory_budget() {
        let mut rb = RewindBuffer::from_max_bytes(1024);
        // Distinct fully-mutated 400-byte states so each delta is ~408 bytes
        rb.push(vec![1u8; 400]).unwrap();
        rb.push(vec![2u8; 400]).unwrap();
        assert_eq!(rb.len(), 2);
        assert!(rb.used_bytes() <= 1024);

        rb.push(vec![3u8; 400]).unwrap();
        assert!(rb.used_bytes() <= 1024);
        assert_eq!(rb.len(), 2);

        assert_eq!(rb.pop().unwrap()[0], 3);
        assert_eq!(rb.pop().unwrap()[0], 2);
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
}
