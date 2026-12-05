//! Process-resident managed suspension state derived from [`LifecycleState`].

use std::sync::atomic::Ordering;

use crate::lifecycle::LifecycleState;

/// Distinguishes a requested suspend/resume transition from the backend's
/// completed display and input handoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManagedSleepState {
    Running,
    Suspending,
    Suspended,
    Resuming,
    Terminated,
}

impl ManagedSleepState {
    pub(crate) fn from_lifecycle(state: &LifecycleState, quit: bool) -> Self {
        if quit {
            return Self::Terminated;
        }
        let requested = state.pause_requested.load(Ordering::Acquire);
        let applied = state.applied_paused.load(Ordering::Acquire);
        match (requested, applied) {
            (false, false) => Self::Running,
            (true, false) => Self::Suspending,
            (true, true) => Self::Suspended,
            (false, true) => Self::Resuming,
        }
    }
}
