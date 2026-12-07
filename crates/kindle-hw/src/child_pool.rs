//! Lock-free bounded child-process capacity ledger (`active -> retired -> reaped`).
//!
//! Tracks concurrent child-process slots without releasing capacity until a
//! retired child is confirmed reaped, allowing callers to enforce strict
//! process-count ceilings and wait for quiescence before sleep/handoff while
//! retaining full control over how children are polled or signalled.

use std::sync::atomic::{AtomicU64, Ordering};

fn unpack(packed: u64) -> (u32, u32) {
    ((packed & 0xFFFF_FFFF) as u32, (packed >> 32) as u32)
}

fn pack(active: u32, retired: u32) -> u64 {
    u64::from(active) | (u64::from(retired) << 32)
}

/// Bounded child permit ledger keeping retired-but-unreaped children counted
/// against `max_in_flight`.
#[derive(Debug)]
pub struct ChildPermitPool {
    max_in_flight: u32,
    counts: AtomicU64,
}

impl ChildPermitPool {
    pub const fn new(max_in_flight: u32) -> Self {
        Self {
            max_in_flight,
            counts: AtomicU64::new(0),
        }
    }

    pub const fn max_in_flight(&self) -> u32 {
        self.max_in_flight
    }

    pub fn active_count(&self) -> u32 {
        unpack(self.counts.load(Ordering::Acquire)).0
    }

    pub fn retired_count(&self) -> u32 {
        unpack(self.counts.load(Ordering::Acquire)).1
    }

    pub fn in_flight_count(&self) -> u32 {
        let (a, r) = unpack(self.counts.load(Ordering::Acquire));
        a.saturating_add(r)
    }

    pub fn is_quiescent(&self) -> bool {
        self.counts.load(Ordering::Acquire) == 0
    }

    fn update_counts(&self, mut f: impl FnMut(u64) -> Option<u64>) -> bool {
        let mut cur = self.counts.load(Ordering::Acquire);
        loop {
            let Some(next) = f(cur) else {
                return false;
            };
            match self.counts.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(observed) => cur = observed,
            }
        }
    }

    /// Acquire one active permit if `active + retired < max_in_flight`.
    pub fn try_acquire(&self) -> bool {
        self.update_counts(|cur| {
            let (active, retired) = unpack(cur);
            if active.saturating_add(retired) >= self.max_in_flight {
                return None;
            }
            Some(pack(active + 1, retired))
        })
    }

    /// Release an active permit after the child exited and was reaped normally.
    pub fn release_active_reaped(&self) -> bool {
        self.update_counts(|cur| {
            let (active, retired) = unpack(cur);
            active.checked_sub(1).map(|a| pack(a, retired))
        })
    }

    /// Transition an active child into the retired-pending-reap state without
    /// freeing its capacity slot yet.
    pub fn mark_retired(&self) -> bool {
        self.update_counts(|cur| {
            let (active, retired) = unpack(cur);
            let a = active.checked_sub(1)?;
            let r = retired.checked_add(1)?;
            Some(pack(a, r))
        })
    }

    /// Release a retired permit once the child has been confirmed reaped.
    pub fn mark_retired_reaped(&self) -> bool {
        self.update_counts(|cur| {
            let (active, retired) = unpack(cur);
            retired.checked_sub(1).map(|r| pack(active, r))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_capacity_across_active_retired_and_reaped_transitions() {
        let pool = ChildPermitPool::new(2);
        assert!(pool.is_quiescent());
        assert!(pool.try_acquire());
        assert!(pool.try_acquire());
        assert!(!pool.try_acquire());
        assert_eq!(pool.active_count(), 2);
        assert_eq!(pool.retired_count(), 0);

        // Retiring keeps capacity occupied until confirmed reaped.
        assert!(pool.mark_retired());
        assert_eq!(pool.active_count(), 1);
        assert_eq!(pool.retired_count(), 1);
        assert_eq!(pool.in_flight_count(), 2);
        assert!(!pool.try_acquire());

        // Normal reap frees one slot.
        assert!(pool.release_active_reaped());
        assert_eq!(pool.active_count(), 0);
        assert_eq!(pool.retired_count(), 1);
        assert!(!pool.is_quiescent());
        assert!(pool.try_acquire());
        assert!(pool.release_active_reaped());

        // Reaping retired child restores quiescence.
        assert!(pool.mark_retired_reaped());
        assert!(pool.is_quiescent());
        assert!(!pool.mark_retired_reaped());
    }
}
