//! Process-wide memory budget governor for RAM-constrained Kindle devices
//! (512 MiB Paperwhite 6 / 1 GiB Scribe).
//!
//! Coordinates independent memory consumers (WASM instance pools, image decode
//! buffers, comic/book prefetch caches, cover thumbnails, font atlases) under
//! one shared process ceiling with RAII [`MemoryLease`] accounting and pressure
//! signaling so no single subsystem can trigger the Linux OOM killer.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Default total managed RAM ceiling on 512 MiB Kindle Paperwhite devices (160 MiB).
pub const KPW6_MEMORY_BUDGET_BYTES: usize = 160 * 1024 * 1024;
/// Default total managed RAM ceiling on 1 GiB Kindle Scribe devices (320 MiB).
pub const SCRIBE_MEMORY_BUDGET_BYTES: usize = 320 * 1024 * 1024;

/// Logical consumer domain tracked by [`MemoryGovernor`].
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MemoryDomain {
    Wasm = 0,
    DecodePool = 1,
    PrefetchCache = 2,
    CoverCache = 3,
    FontCache = 4,
    Other = 5,
}

impl MemoryDomain {
    pub const COUNT: usize = 6;

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Coarsened memory pressure band derived from current reservation ratio.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum MemoryPressure {
    /// Below 75% of total budget.
    Normal,
    /// Between 75% and 90% of total budget — background prefetch should shrink.
    Elevated,
    /// At or above 90% of total budget — aggressive eviction required.
    Critical,
}

/// Point-in-time accounting snapshot from [`MemoryGovernor::snapshot`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemorySnapshot {
    pub total_budget_bytes: usize,
    pub total_used_bytes: usize,
    pub per_domain_used: [usize; MemoryDomain::COUNT],
    pub per_domain_caps: [usize; MemoryDomain::COUNT],
    pub pressure: MemoryPressure,
}

struct GovernorInner {
    total_budget_bytes: usize,
    total_used_bytes: AtomicUsize,
    domain_caps: [usize; MemoryDomain::COUNT],
    domain_used: [AtomicUsize; MemoryDomain::COUNT],
}

impl GovernorInner {
    fn release(&self, domain: MemoryDomain, bytes: usize) {
        if bytes == 0 {
            return;
        }
        self.domain_used[domain.index()].fetch_sub(bytes, Ordering::AcqRel);
        self.total_used_bytes.fetch_sub(bytes, Ordering::AcqRel);
    }
}

/// Thread-safe, lock-free process memory budget coordinator.
#[derive(Clone)]
pub struct MemoryGovernor {
    inner: Arc<GovernorInner>,
}

impl std::fmt::Debug for MemoryGovernor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryGovernor")
            .field("snapshot", &self.snapshot())
            .finish()
    }
}

impl MemoryGovernor {
    /// Build a governor with explicit total budget and per-domain caps.
    /// Any domain cap set to `0` defaults to `total_budget_bytes`.
    pub fn new(total_budget_bytes: usize, mut domain_caps: [usize; MemoryDomain::COUNT]) -> Self {
        let total = total_budget_bytes.max(1);
        for cap in &mut domain_caps {
            if *cap == 0 || *cap > total {
                *cap = total;
            }
        }
        Self {
            inner: Arc::new(GovernorInner {
                total_budget_bytes: total,
                total_used_bytes: AtomicUsize::new(0),
                domain_caps,
                domain_used: std::array::from_fn(|_| AtomicUsize::new(0)),
            }),
        }
    }

    /// Construct a device-tuned governor for Kindle Scribe (1 GiB) vs Paperwhite 6 (512 MiB).
    pub fn for_device(is_scribe: bool) -> Self {
        if is_scribe {
            // 320 MiB total ceiling on 1 GiB Scribe
            Self::new(
                SCRIBE_MEMORY_BUDGET_BYTES,
                [
                    128 * 1024 * 1024, // Wasm (up to ~4 pooled sources)
                    48 * 1024 * 1024,  // DecodePool
                    96 * 1024 * 1024,  // PrefetchCache
                    32 * 1024 * 1024,  // CoverCache
                    24 * 1024 * 1024,  // FontCache
                    64 * 1024 * 1024,  // Other
                ],
            )
        } else {
            // 160 MiB total ceiling on 512 MiB Paperwhite
            Self::new(
                KPW6_MEMORY_BUDGET_BYTES,
                [
                    64 * 1024 * 1024, // Wasm (up to ~2 pooled sources)
                    24 * 1024 * 1024, // DecodePool
                    48 * 1024 * 1024, // PrefetchCache
                    16 * 1024 * 1024, // CoverCache
                    16 * 1024 * 1024, // FontCache
                    32 * 1024 * 1024, // Other
                ],
            )
        }
    }

    /// Total process ceiling in bytes.
    #[inline]
    pub fn total_budget_bytes(&self) -> usize {
        self.inner.total_budget_bytes
    }

    /// Per-domain ceiling in bytes.
    #[inline]
    pub fn domain_cap_bytes(&self, domain: MemoryDomain) -> usize {
        self.inner.domain_caps[domain.index()]
    }

    /// Currently reserved bytes across all domains.
    #[inline]
    pub fn total_used_bytes(&self) -> usize {
        self.inner.total_used_bytes.load(Ordering::Acquire)
    }

    /// Currently reserved bytes in `domain`.
    #[inline]
    pub fn domain_used_bytes(&self, domain: MemoryDomain) -> usize {
        self.inner.domain_used[domain.index()].load(Ordering::Acquire)
    }

    /// Recommended maximum active WASM instances under this governor's `Wasm` cap
    /// assuming `per_instance_bytes` worst-case linear memory per instance.
    pub fn recommended_wasm_pool_limit(&self, per_instance_bytes: usize) -> usize {
        let per = per_instance_bytes.max(1);
        (self.domain_cap_bytes(MemoryDomain::Wasm) / per).max(1)
    }

    /// Current memory pressure level.
    pub fn pressure(&self) -> MemoryPressure {
        let used = self.total_used_bytes();
        let total = self.inner.total_budget_bytes;
        if used.saturating_mul(10) >= total.saturating_mul(9) {
            MemoryPressure::Critical
        } else if used.saturating_mul(4) >= total.saturating_mul(3) {
            MemoryPressure::Elevated
        } else {
            MemoryPressure::Normal
        }
    }

    /// How many bytes must be evicted to bring usage back down to 70% of total budget.
    pub fn eviction_target_bytes(&self) -> usize {
        let target = (self.inner.total_budget_bytes / 10) * 7;
        self.total_used_bytes().saturating_sub(target)
    }

    /// Capture an atomic point-in-time accounting snapshot.
    pub fn snapshot(&self) -> MemorySnapshot {
        let mut per_domain_used = [0usize; MemoryDomain::COUNT];
        for (i, slot) in self.inner.domain_used.iter().enumerate() {
            per_domain_used[i] = slot.load(Ordering::Acquire);
        }
        MemorySnapshot {
            total_budget_bytes: self.inner.total_budget_bytes,
            total_used_bytes: self.total_used_bytes(),
            per_domain_used,
            per_domain_caps: self.inner.domain_caps,
            pressure: self.pressure(),
        }
    }

    /// Atomically reserve `bytes` under `domain`, enforcing both the domain cap
    /// and the global process ceiling. Returns an RAII [`MemoryLease`] that
    /// automatically releases its reservation when dropped.
    pub fn try_reserve(&self, domain: MemoryDomain, bytes: usize) -> Option<MemoryLease> {
        if bytes == 0 {
            return Some(MemoryLease {
                inner: Arc::clone(&self.inner),
                domain,
                bytes: 0,
            });
        }
        let d_idx = domain.index();
        let d_cap = self.inner.domain_caps[d_idx];
        let total_cap = self.inner.total_budget_bytes;

        // 1. Reserve domain slot via CAS.
        let mut cur_d = self.inner.domain_used[d_idx].load(Ordering::Acquire);
        loop {
            let next_d = cur_d.checked_add(bytes)?;
            if next_d > d_cap {
                return None;
            }
            match self.inner.domain_used[d_idx].compare_exchange_weak(
                cur_d,
                next_d,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => cur_d = actual,
            }
        }

        // 2. Reserve global ceiling via CAS; roll back domain slot on failure.
        let mut cur_t = self.inner.total_used_bytes.load(Ordering::Acquire);
        loop {
            let Some(next_t) = cur_t.checked_add(bytes) else {
                self.inner.domain_used[d_idx].fetch_sub(bytes, Ordering::AcqRel);
                return None;
            };
            if next_t > total_cap {
                self.inner.domain_used[d_idx].fetch_sub(bytes, Ordering::AcqRel);
                return None;
            }
            match self.inner.total_used_bytes.compare_exchange_weak(
                cur_t,
                next_t,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(MemoryLease {
                        inner: Arc::clone(&self.inner),
                        domain,
                        bytes,
                    });
                }
                Err(actual) => cur_t = actual,
            }
        }
    }
}

/// RAII memory reservation handle returned by [`MemoryGovernor::try_reserve`].
pub struct MemoryLease {
    inner: Arc<GovernorInner>,
    domain: MemoryDomain,
    bytes: usize,
}

impl std::fmt::Debug for MemoryLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryLease")
            .field("domain", &self.domain)
            .field("bytes", &self.bytes)
            .finish()
    }
}

impl MemoryLease {
    #[inline]
    pub const fn domain(&self) -> MemoryDomain {
        self.domain
    }

    #[inline]
    pub const fn bytes(&self) -> usize {
        self.bytes
    }

    /// Shrink this lease after freeing part of the underlying buffer.
    pub fn shrink_to(&mut self, new_bytes: usize) {
        if new_bytes < self.bytes {
            let freed = self.bytes - new_bytes;
            self.bytes = new_bytes;
            self.inner.release(self.domain, freed);
        }
    }
}

impl Drop for MemoryLease {
    fn drop(&mut self) {
        self.inner.release(self.domain, self.bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_domain_and_global_caps_with_raii_release() {
        let gov = MemoryGovernor::new(100, [60, 60, 40, 40, 20, 20]);
        let l1 = gov.try_reserve(MemoryDomain::Wasm, 50).unwrap();
        assert!(gov.try_reserve(MemoryDomain::Wasm, 15).is_none()); // exceeds domain cap 60
        let mut l2 = gov.try_reserve(MemoryDomain::DecodePool, 45).unwrap();
        assert_eq!(gov.total_used_bytes(), 95);
        assert_eq!(gov.pressure(), MemoryPressure::Critical);
        assert!(gov.try_reserve(MemoryDomain::CoverCache, 10).is_none()); // exceeds global 100
        assert_eq!(gov.domain_used_bytes(MemoryDomain::CoverCache), 0); // rolled back cleanly

        l2.shrink_to(25);
        assert_eq!(gov.total_used_bytes(), 75);
        assert_eq!(gov.pressure(), MemoryPressure::Elevated);

        drop(l1);
        drop(l2);
        assert_eq!(gov.total_used_bytes(), 0);
        assert_eq!(gov.domain_used_bytes(MemoryDomain::Wasm), 0);
        assert_eq!(gov.domain_used_bytes(MemoryDomain::DecodePool), 0);
        assert_eq!(gov.pressure(), MemoryPressure::Normal);
    }

    #[test]
    fn device_profiles_scale_wasm_pool_and_budgets() {
        let kpw = MemoryGovernor::for_device(false);
        let ksc = MemoryGovernor::for_device(true);
        assert_eq!(kpw.total_budget_bytes(), KPW6_MEMORY_BUDGET_BYTES);
        assert_eq!(ksc.total_budget_bytes(), SCRIBE_MEMORY_BUDGET_BYTES);
        assert_eq!(kpw.recommended_wasm_pool_limit(32 * 1024 * 1024), 2);
        assert_eq!(ksc.recommended_wasm_pool_limit(32 * 1024 * 1024), 4);
    }
}
