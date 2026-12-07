//! Lock-free coalesced event-loop wake gate (`std` atomics only).
//!
//! Ensures at most one pending wake notification is queued onto the UI event
//! loop regardless of how many worker completions arrive concurrently, releases
//! the slot when dispatch begins, rolls back if posting fails, and rejects all
//! further wakeups once stopped.

use std::sync::atomic::{AtomicU8, Ordering};

const PENDING: u8 = 1 << 0;
const STOPPED: u8 = 1 << 1;

/// Coalesced event-loop wakeup gate (`request -> begin_dispatch / post_failed -> stop`).
#[derive(Debug, Default)]
pub struct WakeGate {
    state: AtomicU8,
}

impl WakeGate {
    pub const fn new() -> Self {
        Self {
            state: AtomicU8::new(0),
        }
    }

    /// Try to claim the single pending wake slot.
    ///
    /// Returns `true` iff the gate is neither stopped nor already pending,
    /// meaning the caller should post a wake callback onto the event loop.
    pub fn request(&self) -> bool {
        let mut cur = self.state.load(Ordering::Acquire);
        loop {
            if (cur & (PENDING | STOPPED)) != 0 {
                return false;
            }
            match self.state.compare_exchange_weak(
                cur,
                cur | PENDING,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(observed) => cur = observed,
            }
        }
    }

    /// Release the pending slot at the start of event-loop dispatch.
    ///
    /// Returns `true` iff the gate is still live (not stopped) so the caller
    /// should execute its drain callback.
    pub fn begin_dispatch(&self) -> bool {
        let prev = self.state.fetch_and(!PENDING, Ordering::AcqRel);
        (prev & STOPPED) == 0
    }

    /// Release the pending slot if posting to the event loop failed, allowing a
    /// subsequent completion to retry.
    pub fn post_failed(&self) {
        self.state.fetch_and(!PENDING, Ordering::AcqRel);
    }

    /// Permanently stop the gate, rejecting all future [`Self::request`] and
    /// [`Self::begin_dispatch`] calls.
    pub fn stop(&self) {
        self.state.store(STOPPED, Ordering::Release);
    }

    pub fn is_pending(&self) -> bool {
        (self.state.load(Ordering::Acquire) & PENDING) != 0
    }

    pub fn is_stopped(&self) -> bool {
        (self.state.load(Ordering::Acquire) & STOPPED) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_requests_handles_post_failure_and_stops_cleanly() {
        let gate = WakeGate::new();
        assert!(!gate.is_pending());
        assert!(!gate.is_stopped());

        assert!(gate.request());
        assert!(gate.is_pending());
        assert!(!gate.request());

        gate.post_failed();
        assert!(!gate.is_pending());
        assert!(gate.request());

        assert!(gate.begin_dispatch());
        assert!(!gate.is_pending());
        assert!(gate.request());

        gate.stop();
        assert!(gate.is_stopped());
        assert!(!gate.is_pending());
        assert!(!gate.request());
        assert!(!gate.begin_dispatch());
    }
}
