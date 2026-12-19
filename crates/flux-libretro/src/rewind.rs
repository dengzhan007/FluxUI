//! Fixed-budget ring buffer for real-time libretro state rewind with OOM circuit breaker.

use std::collections::VecDeque;

/// Maximum single serialized state size (4 MiB) allowed for rewind recording.
/// Heavy cores (PS1/N64/DC) exceeding this threshold trip the circuit breaker to prevent OOM on RK3562.
pub const MAX_REWIND_STATE_BYTES: usize = 4 * 1024 * 1024;

/// Default frame interval between rewind snapshots (~166ms at 60 FPS).
pub const REWIND_SAMPLE_INTERVAL_FRAMES: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RewindCircuitBreak {
    pub state_bytes: usize,
}

#[derive(Debug)]
pub struct RewindBuffer {
    frames: VecDeque<Vec<u8>>,
    used_bytes: usize,
    max_bytes: usize,
    disabled_by_oom_guard: bool,
}

impl RewindBuffer {
    pub fn new(budget_mb: u32) -> Self {
        let clamped_mb = budget_mb.clamp(16, 64) as usize;
        Self {
            frames: VecDeque::new(),
            used_bytes: 0,
            max_bytes: clamped_mb * 1024 * 1024,
            disabled_by_oom_guard: false,
        }
    }

    pub fn from_max_bytes(max_bytes: usize) -> Self {
        Self {
            frames: VecDeque::new(),
            used_bytes: 0,
            max_bytes: max_bytes.max(1024),
            disabled_by_oom_guard: false,
        }
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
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
        if self.frames.is_empty() || sample_interval_frames == 0 || fps <= 1.0 {
            return 0.0;
        }
        ((self.frames.len() as f64 * sample_interval_frames as f64) / fps) as f32
    }

    pub fn usage_pct(&self) -> u8 {
        if self.max_bytes == 0 {
            return 0;
        }
        ((self.used_bytes as u64 * 100) / self.max_bytes as u64).min(100) as u8
    }

    pub fn clear(&mut self) {
        self.frames.clear();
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
        while self.used_bytes + state.len() > self.max_bytes {
            let Some(old) = self.frames.pop_front() else {
                break;
            };
            self.used_bytes = self.used_bytes.saturating_sub(old.len());
        }
        self.used_bytes += state.len();
        self.frames.push_back(state);
        Ok(())
    }

    pub fn pop(&mut self) -> Option<Vec<u8>> {
        let state = self.frames.pop_back()?;
        self.used_bytes = self.used_bytes.saturating_sub(state.len());
        Some(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_eviction_strictly_respects_memory_budget() {
        let mut rb = RewindBuffer::from_max_bytes(1024);
        rb.push(vec![1u8; 400]).unwrap();
        rb.push(vec![2u8; 400]).unwrap();
        assert_eq!(rb.len(), 2);
        assert_eq!(rb.used_bytes(), 800);
        assert_eq!(rb.usage_pct(), 78);

        // Pushing 400 more evicts frame 1 so total stays <= 1024
        rb.push(vec![3u8; 400]).unwrap();
        assert_eq!(rb.len(), 2);
        assert_eq!(rb.used_bytes(), 800);

        let secs = rb.buffered_seconds(REWIND_SAMPLE_INTERVAL_FRAMES, 60.0);
        assert!((secs - (20.0 / 60.0)).abs() < 0.01);

        assert_eq!(rb.pop().unwrap()[0], 3);
        assert_eq!(rb.pop().unwrap()[0], 2);
        assert!(rb.pop().is_none());
        assert_eq!(rb.used_bytes(), 0);
        assert_eq!(rb.buffered_seconds(REWIND_SAMPLE_INTERVAL_FRAMES, 60.0), 0.0);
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
