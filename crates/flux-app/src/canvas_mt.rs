//! Lightweight persistent multi-core row-stripe worker pool for CPU Canvas rasterization.
//!
//! Designed for quad-core ARM SoCs (RK3562 4x Cortex-A53):
//! - Spawns up to `min(available_parallelism, 4) - 1` persistent background threads, while the
//!   calling thread participates as worker 0 (zero wasted core).
//! - Spins briefly before parking on a `Condvar` so consecutive big draw calls within a single
//!   16ms frame wake workers in ~1-2us without futex syscalls, while idle frames use 0% CPU.
//! - Small draw calls (`est_pixels < PARALLEL_MIN_PIXELS` or `rows < PARALLEL_MIN_ROWS`) execute
//!   inline on the calling thread with zero synchronization overhead.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

/// Minimum estimated pixel count before fanning out across worker threads.
pub(crate) const PARALLEL_MIN_PIXELS: usize = 20_000;
/// Minimum vertical row count before fanning out across worker threads.
pub(crate) const PARALLEL_MIN_ROWS: usize = 16;
/// Maximum total rasterization threads (calling thread + background workers).
const MAX_RASTER_THREADS: usize = 4;
/// Spin iterations before a worker parks on `Condvar` (~15-25us on Cortex-A53,
/// avoiding end-of-frame CPU/bus contention with `glTexSubImage2D` / Mali upload).
const SPIN_BEFORE_PARK: u32 = 512;

#[derive(Clone, Copy)]
struct Job {
    invoke: unsafe fn(*const (), usize, usize),
    ctx: *const (),
    total_rows: usize,
    num_threads: usize,
}

// SAFETY: `Job` is only executed while the calling thread is blocked inside `dispatch_rows`
// waiting for `remaining == 0`, and `ctx` points to a `Sync` closure/context on the caller stack.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

fn noop_invoke(_ctx: *const (), _r0: usize, _r1: usize) {}

struct PoolState {
    bg_workers: usize,
    epoch: AtomicUsize,
    active_workers: AtomicUsize,
    remaining: AtomicUsize,
    sleeping: AtomicUsize,
    job: UnsafeCell<Job>,
    park_mu: Mutex<usize>,
    park_cv: Condvar,
    dispatch_mu: Mutex<()>,
}

// SAFETY: Access to `job` is strictly synchronized via `dispatch_mu` + `epoch` (SeqCst/Acquire)
// and completion barrier `remaining` (Release/Acquire).
unsafe impl Sync for PoolState {}

static RASTER_POOL: OnceLock<Arc<PoolState>> = OnceLock::new();

fn pool() -> &'static Arc<PoolState> {
    RASTER_POOL.get_or_init(|| {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .clamp(1, MAX_RASTER_THREADS);
        let bg_workers = cores.saturating_sub(1);
        let state = Arc::new(PoolState {
            bg_workers,
            epoch: AtomicUsize::new(0),
            active_workers: AtomicUsize::new(0),
            remaining: AtomicUsize::new(0),
            sleeping: AtomicUsize::new(0),
            job: UnsafeCell::new(Job {
                invoke: noop_invoke,
                ctx: std::ptr::null(),
                total_rows: 0,
                num_threads: 1,
            }),
            park_mu: Mutex::new(0),
            park_cv: Condvar::new(),
            dispatch_mu: Mutex::new(()),
        });

        for worker_idx in 1..=bg_workers {
            let st = Arc::clone(&state);
            let _ = std::thread::Builder::new()
                .name(format!("fluxui-raster-{worker_idx}"))
                .spawn(move || worker_loop(st, worker_idx));
        }

        state
    })
}

/// Number of threads used for large raster operations (1..=4).
#[inline]
pub(crate) fn raster_thread_count() -> usize {
    pool().bg_workers + 1
}

#[inline]
fn stripe_bounds(total_rows: usize, num_threads: usize, tid: usize) -> (usize, usize) {
    let r0 = (total_rows * tid) / num_threads;
    let r1 = (total_rows * (tid + 1)) / num_threads;
    (r0, r1)
}

fn worker_loop(state: Arc<PoolState>, worker_idx: usize) {
    let mut seen_epoch = 0usize;
    loop {
        let mut cur_epoch = state.epoch.load(Ordering::Acquire);
        if cur_epoch == seen_epoch {
            // Short spin phase so consecutive big draw calls in the same frame avoid futex overhead.
            let mut spins = 0u32;
            while spins < SPIN_BEFORE_PARK {
                std::hint::spin_loop();
                cur_epoch = state.epoch.load(Ordering::Acquire);
                if cur_epoch != seen_epoch {
                    break;
                }
                spins += 1;
            }
        }

        if cur_epoch == seen_epoch {
            // Dekker-ordered park protocol: publish sleeping state before re-checking epoch.
            state.sleeping.fetch_add(1, Ordering::SeqCst);
            cur_epoch = state.epoch.load(Ordering::SeqCst);
            if cur_epoch == seen_epoch {
                let mut guard = state.park_mu.lock().unwrap_or_else(|e| e.into_inner());
                while state.epoch.load(Ordering::Acquire) == seen_epoch {
                    guard = state.park_cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
                cur_epoch = state.epoch.load(Ordering::Acquire);
            }
            state.sleeping.fetch_sub(1, Ordering::Relaxed);
        }

        seen_epoch = cur_epoch;
        let active = state.active_workers.load(Ordering::Relaxed);
        if worker_idx <= active {
            struct RemainingGuard<'a>(&'a AtomicUsize);
            impl Drop for RemainingGuard<'_> {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::Release);
                }
            }
            let _done = RemainingGuard(&state.remaining);
            // SAFETY: Dispatcher published `job` before advancing `epoch` with SeqCst/Release,
            // and will not mutate `job` or return until `remaining` reaches 0.
            let job = unsafe { *state.job.get() };
            let (r0, r1) = stripe_bounds(job.total_rows, job.num_threads, worker_idx);
            if r0 < r1 {
                unsafe {
                    (job.invoke)(job.ctx, r0, r1);
                }
            }
        }
    }
}

/// Execute `f(sy0, sy1, band_pixels)` over disjoint horizontal row bands covering `y0..y1`.
///
/// Inside `f`, row `py` (`sy0 <= py < sy1`) starts at offset `(py - sy0) * stride` in `band_pixels`.
#[inline]
pub(crate) fn parallel_rows_mut<F>(
    pixels: &mut [u32],
    stride: usize,
    y0: usize,
    y1: usize,
    est_pixels: usize,
    f: F,
) where
    F: Fn(usize, usize, &mut [u32]) + Sync,
{
    if y0 >= y1 || stride == 0 {
        return;
    }
    let total_rows = y1 - y0;
    debug_assert!(y1 * stride <= pixels.len());

    let p = pool();
    if p.bg_workers == 0 || est_pixels < PARALLEL_MIN_PIXELS || total_rows < PARALLEL_MIN_ROWS {
        f(y0, y1, &mut pixels[y0 * stride..y1 * stride]);
        return;
    }

    let num_threads = (p.bg_workers + 1).min(total_rows / 4).max(1);
    if num_threads <= 1 {
        f(y0, y1, &mut pixels[y0 * stride..y1 * stride]);
        return;
    }

    struct Ctx<'a, F> {
        base_ptr: *mut u32,
        stride: usize,
        y0: usize,
        f: &'a F,
    }
    // SAFETY: Each thread operates on a strictly disjoint `[r0..r1)` row slice of `pixels`,
    // and `F: Sync`.
    unsafe impl<F: Sync> Sync for Ctx<'_, F> {}

    unsafe fn invoke_ctx<F: Fn(usize, usize, &mut [u32]) + Sync>(
        raw: *const (),
        r0: usize,
        r1: usize,
    ) {
        let ctx = &*(raw as *const Ctx<'_, F>);
        let sy0 = ctx.y0 + r0;
        let sy1 = ctx.y0 + r1;
        let len = (r1 - r0) * ctx.stride;
        let band = std::slice::from_raw_parts_mut(ctx.base_ptr.add(sy0 * ctx.stride), len);
        (ctx.f)(sy0, sy1, band);
    }

    let ctx = Ctx {
        base_ptr: pixels.as_mut_ptr(),
        stride,
        y0,
        f: &f,
    };

    let _dispatch_guard = p.dispatch_mu.lock().unwrap_or_else(|e| e.into_inner());
    let bg_count = num_threads - 1;
    // SAFETY: Holding `dispatch_mu` and previous `remaining == 0` guarantees no worker reads `job`.
    unsafe {
        *p.job.get() = Job {
            invoke: invoke_ctx::<F>,
            ctx: &ctx as *const Ctx<'_, F> as *const (),
            total_rows,
            num_threads,
        };
    }
    p.active_workers.store(bg_count, Ordering::Relaxed);
    p.remaining.store(bg_count, Ordering::Relaxed);

    let next_epoch = p.epoch.load(Ordering::Relaxed).wrapping_add(1);
    p.epoch.store(next_epoch, Ordering::SeqCst);
    if p.sleeping.load(Ordering::SeqCst) > 0 {
        let mut guard = p.park_mu.lock().unwrap_or_else(|e| e.into_inner());
        *guard = next_epoch;
        p.park_cv.notify_all();
    }

    // Calling thread executes stripe 0 concurrently with background workers.
    let (r0, r1) = stripe_bounds(total_rows, num_threads, 0);
    if r0 < r1 {
        unsafe {
            invoke_ctx::<F>(&ctx as *const Ctx<'_, F> as *const (), r0, r1);
        }
    }

    // Wait for all background workers to complete their stripes before returning.
    let mut wait_spins = 0u32;
    while p.remaining.load(Ordering::Acquire) != 0 {
        std::hint::spin_loop();
        wait_spins = wait_spins.wrapping_add(1);
        if wait_spins & 0x3FF == 0 {
            std::thread::yield_now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_rows_matches_sequential_across_full_and_partial_ranges() {
        const W: usize = 1024;
        const H: usize = 768;
        let mut par = vec![0u32; W * H];
        let mut seq = vec![0u32; W * H];

        // Full-screen fill (triggers multi-core path when >1 core available)
        parallel_rows_mut(&mut par, W, 0, H, W * H, |sy0, sy1, band| {
            for py in sy0..sy1 {
                let row = (py - sy0) * W;
                for x in 0..W {
                    band[row + x] = ((py as u32) << 16) ^ (x as u32);
                }
            }
        });
        for py in 0..H {
            let row = py * W;
            for x in 0..W {
                seq[row + x] = ((py as u32) << 16) ^ (x as u32);
            }
        }
        assert_eq!(par, seq);

        // Odd partial row range
        parallel_rows_mut(&mut par, W, 13, 217, (217 - 13) * W, |sy0, sy1, band| {
            for py in sy0..sy1 {
                let row = (py - sy0) * W;
                for px in 17..991 {
                    band[row + px] = band[row + px].wrapping_add(0x0102_0304);
                }
            }
        });
        for py in 13..217 {
            let row = py * W;
            for px in 17..991 {
                seq[row + px] = seq[row + px].wrapping_add(0x0102_0304);
            }
        }
        assert_eq!(par, seq);
    }

    #[test]
    fn parallel_rows_survives_sleep_and_burst_re_wake() {
        const W: usize = 512;
        const H: usize = 128;
        let mut buf = vec![0u32; W * H];

        for iter in 0u32..5 {
            if iter == 2 {
                // Allow workers to finish spinning and park on Condvar, then re-wake cleanly.
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            parallel_rows_mut(&mut buf, W, 0, H, W * H, |sy0, sy1, band| {
                for py in sy0..sy1 {
                    let row = (py - sy0) * W;
                    band[row..row + W].fill(iter + py as u32);
                }
            });
            for py in 0..H {
                assert_eq!(buf[py * W], iter + py as u32);
                assert_eq!(buf[py * W + W - 1], iter + py as u32);
            }
        }
    }
}
