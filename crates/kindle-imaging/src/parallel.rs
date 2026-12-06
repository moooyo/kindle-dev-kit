//! Zero-dependency multi-core stripe parallelism helpers for full-page E-ink
//! imaging workloads (`>= 512x512` pixels).
//!
//! Small thumbnails, single-row cancellation tests, and single-core hosts stay
//! strictly single-threaded with zero thread-spawn overhead.

use std::sync::OnceLock;

/// Minimum total pixel count before spawning stripe workers. Real Kindle pages
/// are 1264x1680 (2.1M) or 1860x2480 (4.6M) pixels; thumbnails and unit tests
/// remain below this threshold.
pub(crate) const PARALLEL_PIXEL_THRESHOLD: usize = 512 * 512;

/// Minimum row count before splitting horizontally across stripe workers so
/// narrow/single-row wide-image cancellation tests keep exact sequential cadence.
pub(crate) const PARALLEL_MIN_ROWS: usize = 64;

/// Maximum worker stripes per imaging call (caps memory bandwidth contention
/// and per-worker scratch buffers on embedded multi-core ARMv7 SoCs).
const MAX_STRIPE_WORKERS: usize = 4;

static AVAILABLE_WORKERS: OnceLock<usize> = OnceLock::new();

#[inline]
pub(crate) fn stripe_workers(total_pixels: usize, rows: usize) -> usize {
    if total_pixels < PARALLEL_PIXEL_THRESHOLD || rows < PARALLEL_MIN_ROWS {
        return 1;
    }
    *AVAILABLE_WORKERS.get_or_init(|| {
        std::thread::available_parallelism()
            .map_or(1, usize::from)
            .clamp(1, MAX_STRIPE_WORKERS)
    })
}
