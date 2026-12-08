//! Cooperative managed-sleep cycle coordinator shared across Kindle apps
//! (`aidokuForKindle`, `bilicomics`, `weread`, and `legado-kindle`).
//!
//! Keeps all timeout, token-identity, and phase-transition invariants testable
//! without opening `/dev/fb0`, signals, or supervisor sockets.

use std::time::{Duration, Instant};

pub const DEFAULT_SUSPEND_TIMEOUT: Duration = Duration::from_secs(7);
pub const DEFAULT_RESUME_TIMEOUT: Duration = Duration::from_secs(5);

/// Cooperative launcher–app managed sleep phase.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SleepPhase {
    #[default]
    Running,
    Presenting {
        cycle: u64,
        token: u64,
        started: Instant,
    },
    Suspending {
        cycle: u64,
        started: Instant,
        cover_presented: bool,
    },
    Suspended {
        cycle: u64,
        cover_presented: bool,
    },
    Resuming {
        cycle: u64,
        started: Instant,
    },
    Failed,
}

impl SleepPhase {
    pub const fn cycle(self) -> Option<u64> {
        match self {
            Self::Presenting { cycle, .. }
            | Self::Suspending { cycle, .. }
            | Self::Suspended { cycle, .. }
            | Self::Resuming { cycle, .. } => Some(cycle),
            Self::Running | Self::Failed => None,
        }
    }

    pub const fn is_sleeping(self) -> bool {
        matches!(
            self,
            Self::Presenting { .. }
                | Self::Suspending { .. }
                | Self::Suspended { .. }
                | Self::Resuming { .. }
        )
    }
}

/// Deterministic managed-sleep coordinator tracking cycle monotonicity,
/// cover-presentation deadlines, suspend handoff deadlines, and wake resume.
#[derive(Clone, Debug)]
pub struct ManagedSleepCoordinator {
    phase: SleepPhase,
    last_cycle: u64,
    pending_wake: bool,
    suspend_timeout: Duration,
    resume_timeout: Duration,
}

impl Default for ManagedSleepCoordinator {
    fn default() -> Self {
        Self::new(DEFAULT_SUSPEND_TIMEOUT, DEFAULT_RESUME_TIMEOUT)
    }
}

impl ManagedSleepCoordinator {
    pub const fn new(suspend_timeout: Duration, resume_timeout: Duration) -> Self {
        Self {
            phase: SleepPhase::Running,
            last_cycle: 0,
            pending_wake: false,
            suspend_timeout,
            resume_timeout,
        }
    }

    pub const fn phase(&self) -> SleepPhase {
        self.phase
    }

    pub const fn last_cycle(&self) -> u64 {
        self.last_cycle
    }

    pub const fn has_pending_wake(&self) -> bool {
        self.pending_wake
    }

    /// Begin a new suspend cycle (`cycle` must strictly advance past `last_cycle`).
    /// Returns `true` if admitted into `Presenting` (when `cover_token` is `Some`)
    /// or `Suspending` (when `cover_token` is `None`).
    pub fn begin_suspend(&mut self, cycle: u64, cover_token: Option<u64>, now: Instant) -> bool {
        if cycle == 0 || cycle <= self.last_cycle || self.phase != SleepPhase::Running {
            return false;
        }
        self.last_cycle = cycle;
        self.pending_wake = false;
        self.phase = match cover_token {
            Some(token) => SleepPhase::Presenting {
                cycle,
                token,
                started: now,
            },
            None => SleepPhase::Suspending {
                cycle,
                started: now,
                cover_presented: false,
            },
        };
        true
    }

    /// Record cover-frame completion for the current `Presenting` cycle and
    /// advance into `Suspending`.
    pub fn complete_cover(&mut self, token: u64, now: Instant) -> bool {
        match self.phase {
            SleepPhase::Presenting {
                cycle,
                token: expected,
                ..
            } if expected == token => {
                self.phase = SleepPhase::Suspending {
                    cycle,
                    started: now,
                    cover_presented: true,
                };
                true
            }
            _ => false,
        }
    }

    /// Abandon cover presentation for the current `Presenting` cycle and advance
    /// into `Suspending` with `cover_presented = false` (stock screensaver fallback).
    pub fn fallback_cover_to_stock(&mut self, now: Instant) -> bool {
        match self.phase {
            SleepPhase::Presenting { cycle, .. } => {
                self.phase = SleepPhase::Suspending {
                    cycle,
                    started: now,
                    cover_presented: false,
                };
                true
            }
            _ => false,
        }
    }

    /// Record that the backend has released display/input ownership (`parked`).
    pub fn confirm_suspended(&mut self) -> bool {
        match self.phase {
            SleepPhase::Suspending {
                cycle,
                cover_presented,
                ..
            } => {
                self.phase = SleepPhase::Suspended {
                    cycle,
                    cover_presented,
                };
                true
            }
            _ => false,
        }
    }

    /// Request wake for the active sleep cycle. If still `Presenting` or
    /// `Suspending`, queues `pending_wake` so wake executes as soon as handoff
    /// settles; if already `Suspended`, transitions immediately into `Resuming`.
    pub fn request_wake(&mut self, now: Instant) -> bool {
        match self.phase {
            SleepPhase::Suspended { cycle, .. } => {
                self.pending_wake = false;
                self.phase = SleepPhase::Resuming {
                    cycle,
                    started: now,
                };
                true
            }
            SleepPhase::Presenting { .. } | SleepPhase::Suspending { .. } => {
                self.pending_wake = true;
                true
            }
            _ => false,
        }
    }

    /// Record that the first post-wake frame completed and native input is active.
    pub fn confirm_resumed(&mut self) -> bool {
        if matches!(self.phase, SleepPhase::Resuming { .. }) {
            self.phase = SleepPhase::Running;
            self.pending_wake = false;
            true
        } else {
            false
        }
    }

    /// Check phase deadlines at `now`. Returns `true` if a timeout forced the
    /// coordinator into `SleepPhase::Failed`.
    pub fn check_timeout(&mut self, now: Instant) -> bool {
        let expired = match self.phase {
            SleepPhase::Presenting { started, .. } | SleepPhase::Suspending { started, .. } => {
                now.saturating_duration_since(started) >= self.suspend_timeout
            }
            SleepPhase::Resuming { started, .. } => {
                now.saturating_duration_since(started) >= self.resume_timeout
            }
            SleepPhase::Running | SleepPhase::Suspended { .. } | SleepPhase::Failed => false,
        };
        if expired {
            self.phase = SleepPhase::Failed;
            self.pending_wake = false;
        }
        expired
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_sleep_coordinator_enforces_monotonic_cycles_wake_and_timeouts() {
        let mut coord = ManagedSleepCoordinator::default();
        let t0 = Instant::now();

        assert!(!coord.begin_suspend(0, None, t0));
        assert!(coord.begin_suspend(1, Some(42), t0));
        assert!(!coord.begin_suspend(1, None, t0));
        assert!(!coord.complete_cover(99, t0));
        assert!(coord.complete_cover(42, t0 + Duration::from_millis(120)));
        assert!(coord.request_wake(t0 + Duration::from_millis(150)));
        assert!(coord.has_pending_wake());
        assert!(coord.confirm_suspended());
        assert!(coord.request_wake(t0 + Duration::from_millis(200)));
        assert!(matches!(coord.phase(), SleepPhase::Resuming { cycle: 1, .. }));
        assert!(coord.confirm_resumed());
        assert_eq!(coord.phase(), SleepPhase::Running);

        // Stale cycle cannot restart suspend.
        assert!(!coord.begin_suspend(1, None, t0));
        assert!(coord.begin_suspend(2, None, t0));
        assert!(coord.check_timeout(t0 + DEFAULT_SUSPEND_TIMEOUT));
        assert_eq!(coord.phase(), SleepPhase::Failed);
    }
}
