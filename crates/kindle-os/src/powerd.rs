//! Shared Kindle `powerd` D-Bus/LIPC lifecycle events, with re-exports of
//! launcher ancestry verification and pinned private record directory helpers.

pub use kindle_ipc::supervisor_protocol::{
    is_valid_hex_nonce, read_proc_parent, read_proc_parent_at, verify_launcher_ancestry,
    verify_launcher_ancestry_at,
};
pub use kindle_storage::storage_io::{MAX_RECORD_BYTES, PrivateRecordDir};

/// Canonical Kindle `com.lab126.powerd` lifecycle signals observed via D-Bus.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PowerdEvent {
    GoingToScreenSaver,
    ExitingScreenSaver,
    OutOfScreenSaver,
    ReadyToSuspend,
    Suspending,
    WakeupFromSuspend,
    Resumed,
    T1TimerReset,
    UserShutdown,
    UsbConfigured,
}

impl PowerdEvent {
    /// Parse a `com.lab126.powerd` D-Bus signal member name.
    pub fn from_signal_name(name: &str) -> Option<Self> {
        match name {
            "goingToScreenSaver" => Some(Self::GoingToScreenSaver),
            "exitingScreenSaver" => Some(Self::ExitingScreenSaver),
            "outOfScreenSaver" => Some(Self::OutOfScreenSaver),
            "readyToSuspend" => Some(Self::ReadyToSuspend),
            "suspending" => Some(Self::Suspending),
            "wakeupFromSuspend" => Some(Self::WakeupFromSuspend),
            "resuming" | "resumed" => Some(Self::Resumed),
            "t1TimerReset" => Some(Self::T1TimerReset),
            "userShutdown" => Some(Self::UserShutdown),
            "usbConfigured" => Some(Self::UsbConfigured),
            _ => None,
        }
    }

    pub const fn is_sleep_entry(self) -> bool {
        matches!(
            self,
            Self::GoingToScreenSaver | Self::ReadyToSuspend | Self::Suspending
        )
    }

    pub const fn is_wake_exit(self) -> bool {
        matches!(
            self,
            Self::ExitingScreenSaver
                | Self::OutOfScreenSaver
                | Self::WakeupFromSuspend
                | Self::Resumed
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powerd_signal_classification() {
        assert!(PowerdEvent::from_signal_name("goingToScreenSaver").unwrap().is_sleep_entry());
        assert!(PowerdEvent::from_signal_name("readyToSuspend").unwrap().is_sleep_entry());
        assert!(PowerdEvent::from_signal_name("outOfScreenSaver").unwrap().is_wake_exit());
        assert!(PowerdEvent::from_signal_name("wakeupFromSuspend").unwrap().is_wake_exit());
        assert_eq!(PowerdEvent::from_signal_name("unrelated"), None);
    }
}
