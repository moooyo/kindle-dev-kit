//! Unified sleep-cover presentation runtime and cooperative managed-sleep
//! cycle coordinator shared across Kindle apps (`aidokuForKindle`,
//! `bilicomics`, `weread`, and `legado-kindle`).
//!
//! Keeps all timeout, token-identity, and phase-transition invariants testable
//! without opening `/dev/fb0`, signals, or launcher pipes.

use std::time::{Duration, Instant};

pub const DEFAULT_COVER_PRESENTATION_TIMEOUT: Duration = Duration::from_secs(5);
pub const DEFAULT_SUSPEND_TIMEOUT: Duration = Duration::from_secs(7);
pub const DEFAULT_RESUME_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoverProgress {
    /// Fall back to stock screensaver (no request, cancelled, or timed out).
    Stock,
    /// Cover frame was submitted or is still waiting on EPDC completion.
    Pending,
    /// Cover frame for this exact request completed after the given elapsed time.
    Presented(Duration),
}

struct PendingCover<Request> {
    request: Request,
    token: u64,
    started: Instant,
}

/// Token-bound yield-before-checkpoint state machine for sleep-cover frames.
///
/// Only a completion for the exact current `request` authorizes checkpoint
/// acknowledgement; timeouts, absent requests, and renderer errors always
/// clear pending state and return cleanly without claiming cover success.
pub struct SleepCoverRuntime<Request> {
    pending: Option<PendingCover<Request>>,
    timeout: Duration,
}

impl<Request> Default for SleepCoverRuntime<Request> {
    fn default() -> Self {
        Self::with_timeout(DEFAULT_COVER_PRESENTATION_TIMEOUT)
    }
}

impl<Request> SleepCoverRuntime<Request> {
    pub const fn with_timeout(timeout: Duration) -> Self {
        Self {
            pending: None,
            timeout,
        }
    }

    pub fn cancel(&mut self) {
        self.pending = None;
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }
}

impl<Request: Eq> SleepCoverRuntime<Request> {
    pub fn poll<E>(
        &mut self,
        request: Option<Request>,
        now: Instant,
        present: impl FnOnce() -> Result<u64, E>,
        completed: impl FnOnce(u64) -> Result<bool, E>,
    ) -> Result<CoverProgress, E> {
        let Some(request) = request else {
            self.cancel();
            return Ok(CoverProgress::Stock);
        };
        if let Some(pending) = self.pending.as_ref().filter(|p| p.request == request) {
            let elapsed = now.saturating_duration_since(pending.started);
            if elapsed >= self.timeout {
                self.cancel();
                return Ok(CoverProgress::Stock);
            }
            match completed(pending.token) {
                Ok(false) => Ok(CoverProgress::Pending),
                Ok(true) => {
                    self.cancel();
                    Ok(CoverProgress::Presented(elapsed))
                }
                Err(err) => {
                    self.cancel();
                    Err(err)
                }
            }
        } else {
            self.cancel();
            let token = present()?;
            self.pending = Some(PendingCover {
                request,
                token,
                started: now,
            });
            Ok(CoverProgress::Pending)
        }
    }
}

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
    use std::cell::Cell;

    #[test]
    fn sleep_cover_runtime_yields_checks_token_and_rejects_stale_or_timed_out() {
        let mut rt = SleepCoverRuntime::default();
        let t0 = Instant::now();
        let checks = Cell::new(0);

        let p1 = rt
            .poll::<&str>(
                Some(4),
                t0,
                || Ok(37),
                |_| {
                    checks.set(checks.get() + 1);
                    Ok(true)
                },
            )
            .unwrap();
        assert_eq!(p1, CoverProgress::Pending);
        assert_eq!(checks.get(), 0);

        let p2 = rt
            .poll::<&str>(
                Some(4),
                t0 + Duration::from_millis(80),
                || panic!("must not re-present same request"),
                |tok| {
                    assert_eq!(tok, 37);
                    Ok(false)
                },
            )
            .unwrap();
        assert_eq!(p2, CoverProgress::Pending);

        let p3 = rt
            .poll::<&str>(
                Some(4),
                t0 + Duration::from_millis(160),
                || panic!("must not re-present"),
                |tok| {
                    assert_eq!(tok, 37);
                    Ok(true)
                },
            )
            .unwrap();
        assert_eq!(p3, CoverProgress::Presented(Duration::from_millis(160)));
        assert!(!rt.is_pending());

        // Timeout clears pending state and falls back to Stock.
        rt.poll::<&str>(Some(5), t0, || Ok(99), |_| unreachable!())
            .unwrap();
        assert_eq!(
            rt.poll::<&str>(
                Some(5),
                t0 + DEFAULT_COVER_PRESENTATION_TIMEOUT,
                || unreachable!(),
                |_| unreachable!()
            )
            .unwrap(),
            CoverProgress::Stock
        );
        assert!(!rt.is_pending());

        // Error clears pending state.
        rt.poll::<&str>(Some(6), t0, || Ok(100), |_| unreachable!())
            .unwrap();
        assert!(
            rt.poll(Some(6), t0, || unreachable!(), |_| Err("epdc fail"))
                .is_err()
        );
        assert!(!rt.is_pending());
    }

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
