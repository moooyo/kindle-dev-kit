//! Bounded large-buffer reuse pool for page-sized pixel allocations.
//!
//! Static musl allocates multi-megabyte buffers via `mmap`/`munmap`; recycling
//! recent page-sized `Vec<u8>` buffers eliminates ~1,100+ minor page faults per
//! reader page turn while capping resident pooled memory.

use std::sync::Mutex;

/// Thread-safe bounded pool of reusable `Vec<u8>` pixel buffers.
pub struct PixelBufferPool {
    max_buffers: usize,
    max_total_bytes: usize,
    min_reuse_bytes: usize,
    buffers: Mutex<Vec<Vec<u8>>>,
}

impl PixelBufferPool {
    /// Create a bounded pixel buffer pool.
    ///
    /// - `max_buffers`: maximum number of pooled buffers retained simultaneously.
    /// - `max_total_bytes`: hard ceiling on total pooled capacity in bytes.
    /// - `min_reuse_bytes`: smaller buffers are dropped immediately instead of pooled.
    pub const fn new(max_buffers: usize, max_total_bytes: usize, min_reuse_bytes: usize) -> Self {
        Self {
            max_buffers,
            max_total_bytes,
            min_reuse_bytes,
            buffers: Mutex::new(Vec::new()),
        }
    }

    /// Take a reusable buffer of `len` bytes filled with `fill`, preferring the
    /// tightest pooled capacity within 12.5% slack to avoid retaining oversized
    /// buffers for small requests.
    pub fn take_filled(&self, len: usize, fill: u8) -> Vec<u8> {
        if len >= self.min_reuse_bytes {
            let max_cap = len.saturating_add(len / 8);
            let mut guard = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
            let best = guard
                .iter()
                .enumerate()
                .filter(|(_, buf)| buf.capacity() >= len && buf.capacity() <= max_cap)
                .min_by_key(|(_, buf)| buf.capacity())
                .map(|(idx, _)| idx);
            if let Some(idx) = best {
                let mut buf = guard.swap_remove(idx);
                drop(guard);
                buf.clear();
                buf.resize(len, fill);
                return buf;
            }
        }
        vec![fill; len]
    }

    /// Take a reusable buffer of `len` bytes whose contents will be completely
    /// overwritten by the caller.
    ///
    /// Pooled buffers retain their initialized length across [`Self::recycle`],
    /// so every hit with `buf.len() >= len` avoids a full-frame `memset(0)` via
    /// `Vec::truncate` with zero `unsafe` code. Any newly exposed suffix beyond
    /// the previously initialized length (or a fresh allocation) is zero-filled.
    pub fn take_overwrite(&self, len: usize) -> Vec<u8> {
        if len >= self.min_reuse_bytes {
            let max_cap = len.saturating_add(len / 8);
            let mut guard = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
            let best = guard
                .iter()
                .enumerate()
                .filter(|(_, buf)| buf.capacity() >= len && buf.capacity() <= max_cap)
                .min_by_key(|(_, buf)| (buf.len() < len, buf.capacity()))
                .map(|(idx, _)| idx);
            if let Some(idx) = best {
                let mut buf = guard.swap_remove(idx);
                drop(guard);
                if buf.len() < len {
                    buf.resize(len, 0);
                } else {
                    buf.truncate(len);
                }
                return buf;
            }
        }
        vec![0u8; len]
    }

    /// Take a zero-initialized buffer of `len` bytes, reusing a pooled buffer
    /// when a suitably sized allocation is available.
    pub fn take_zeroed(&self, len: usize) -> Vec<u8> {
        self.take_filled(len, 0)
    }

    /// Return a buffer to the pool if its capacity falls within the pool's
    /// reuse bounds; oversized or excess buffers are evicted oldest-first.
    ///
    /// Retains the buffer's initialized `len` so subsequent [`Self::take_overwrite`]
    /// calls skip redundant `memset(0)` on already-initialized memory.
    pub fn recycle(&self, buf: Vec<u8>) {
        let cap = buf.capacity();
        if self.max_buffers == 0
            || cap < self.min_reuse_bytes
            || cap > self.max_total_bytes
        {
            return;
        }
        let mut guard = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
        while guard.len() >= self.max_buffers {
            guard.remove(0);
        }
        let mut total: usize = guard.iter().map(Vec::capacity).sum();
        while total.saturating_add(cap) > self.max_total_bytes && !guard.is_empty() {
            let evicted = guard.remove(0);
            total = total.saturating_sub(evicted.capacity());
        }
        if total.saturating_add(cap) <= self.max_total_bytes {
            guard.push(buf);
        }
    }

    /// Drop all pooled buffers immediately (e.g. on memory pressure or sleep).
    pub fn clear(&self) {
        self.buffers.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// Number of buffers currently held in the pool.
    pub fn pooled_count(&self) -> usize {
        self.buffers.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Total capacity in bytes currently held in the pool.
    pub fn pooled_bytes(&self) -> usize {
        self.buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(Vec::capacity)
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recycles_matching_buffer_and_enforces_caps_and_slack() {
        let pool = PixelBufferPool::new(2, 1024, 64);

        let buf = pool.take_filled(256, 0xaa);
        assert_eq!(buf.len(), 256);
        assert!(buf.iter().all(|&b| b == 0xaa));
        let ptr = buf.as_ptr();
        pool.recycle(buf);
        assert_eq!(pool.pooled_count(), 1);
        assert!(pool.pooled_bytes() >= 256);

        // Exact or slightly smaller request within 12.5% slack reuses the same allocation.
        let reused = pool.take_filled(240, 0x55);
        assert_eq!(reused.as_ptr(), ptr);
        assert_eq!(reused.len(), 240);
        assert!(reused.iter().all(|&b| b == 0x55));
        assert_eq!(pool.pooled_count(), 0);

        // Request much smaller than pooled buffer does not waste the big allocation.
        pool.recycle(reused);
        let small = pool.take_zeroed(100);
        assert_ne!(small.as_ptr(), ptr);
        assert_eq!(pool.pooled_count(), 1);

        // Buffers below min_reuse_bytes are ignored.
        pool.recycle(vec![0u8; 16]);
        assert_eq!(pool.pooled_count(), 1);

        // Exceeding max_total_bytes evicts oldest entries.
        pool.recycle(vec![0u8; 600]);
        pool.recycle(vec![0u8; 600]);
        assert_eq!(pool.pooled_count(), 1);
        assert!(pool.pooled_bytes() <= 1024);

        pool.clear();
        assert_eq!(pool.pooled_count(), 0);
        assert_eq!(pool.pooled_bytes(), 0);
    }

    #[test]
    fn take_overwrite_skips_memset_when_initialized_len_covers_request() {
        let pool = PixelBufferPool::new(2, 2048, 64);

        let buf = pool.take_filled(256, 0x7b);
        let ptr = buf.as_ptr();
        pool.recycle(buf);

        // Request <= previous len reuses same allocation and leaves existing bytes untouched (no memset).
        let dirty = pool.take_overwrite(240);
        assert_eq!(dirty.as_ptr(), ptr);
        assert_eq!(dirty.len(), 240);
        assert!(dirty.iter().all(|&b| b == 0x7b));

        // Recycling the shorter buffer and requesting up to its original capacity
        // keeps the initialized prefix and zeroes only the grown tail.
        pool.recycle(dirty);
        let grown = pool.take_overwrite(256);
        assert_eq!(grown.as_ptr(), ptr);
        assert_eq!(grown.len(), 256);
        assert!(grown[..240].iter().all(|&b| b == 0x7b));
        assert!(grown[240..].iter().all(|&b| b == 0));

        // `take_zeroed` still guarantees all zeros on a dirty recycled buffer.
        pool.recycle(grown);
        let zeroed = pool.take_zeroed(256);
        assert_eq!(zeroed.as_ptr(), ptr);
        assert!(zeroed.iter().all(|&b| b == 0));
    }
}
