//! Process-resident managed suspension state derived from [`LifecycleState`]
//! and [`SlintDisplayBridge`] wiring [`LifecycleHandle`] into
//! [`kindle_hw::ManagedLifecycleController`].

use std::io;
use std::sync::atomic::Ordering;

use kindle_hw::orientation::NativePortraitCalibration;
use kindle_hw::supervisor_protocol::{
    ManagedDisplayBridge, SnapshotEpdc, SnapshotPortrait, WakeSnapshotRecord,
};

use crate::lifecycle::{LifecycleHandle, LifecycleState};
use crate::portrait::NativePortraitOrientation;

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

/// Adapts [`LifecycleHandle`] to [`ManagedDisplayBridge`] for use with
/// [`kindle_hw::ManagedLifecycleController`].
pub struct SlintDisplayBridge {
    lifecycle: LifecycleHandle,
    baseline_calibration: Option<NativePortraitCalibration>,
}

impl SlintDisplayBridge {
    pub fn new(
        lifecycle: LifecycleHandle,
        baseline_calibration: Option<NativePortraitCalibration>,
    ) -> Self {
        Self {
            lifecycle,
            baseline_calibration,
        }
    }

    pub fn lifecycle(&self) -> &LifecycleHandle {
        &self.lifecycle
    }

    pub fn set_baseline_calibration(&mut self, calibration: Option<NativePortraitCalibration>) {
        self.baseline_calibration = calibration;
    }
}

fn to_backend_orientation(dir: kindle_hw::orientation::NativePortraitOrientation) -> NativePortraitOrientation {
    match dir {
        kindle_hw::orientation::NativePortraitOrientation::Up => NativePortraitOrientation::Up,
        kindle_hw::orientation::NativePortraitOrientation::Down => NativePortraitOrientation::Down,
    }
}

impl ManagedDisplayBridge for SlintDisplayBridge {
    fn request_sleep_presentation(&mut self) -> io::Result<u64> {
        self.lifecycle.request_sleep_presentation()
    }

    fn sleep_presentation_completed(&mut self, token: u64) -> io::Result<bool> {
        self.lifecycle.sleep_presentation_completed(token)
    }

    fn begin_pause(&mut self) -> io::Result<()> {
        self.lifecycle
            .begin_pause()
            .map_err(|err| io::Error::other(err.to_string()))
    }

    fn is_parked(&self) -> bool {
        let st = self.lifecycle.status();
        if st.parked {
            return true;
        }
        if st.render_paused && st.input_released {
            let _ = self.lifecycle.park();
            return self.lifecycle.status().parked;
        }
        false
    }

    fn apply_wake_snapshot(&mut self, snapshot: &WakeSnapshotRecord) -> io::Result<()> {
        match snapshot.epdc {
            SnapshotEpdc::Y8 => {
                let _ = self.lifecycle.set_output_inverted(false);
            }
            SnapshotEpdc::Y8Inv => {
                let _ = self.lifecycle.set_output_inverted(true);
            }
            SnapshotEpdc::Framebuffer => {
                if let Ok(Some(inv)) = self.lifecycle.probe_output_inversion() {
                    let _ = self.lifecycle.set_output_inverted(inv);
                }
            }
            SnapshotEpdc::None => {}
        }

        if let Ok(fb) = self.lifecycle.probe_native_framebuffer() {
            let resolved = match snapshot.portrait {
                SnapshotPortrait::Calibrated => self
                    .baseline_calibration
                    .and_then(|cal| cal.resolve_direction(fb.rotation)),
                SnapshotPortrait::Direction(dir) => {
                    let cal = NativePortraitCalibration {
                        baseline_direction: Some(dir),
                        baseline_rotation: snapshot.fb_rotate,
                    };
                    self.baseline_calibration = Some(cal);
                    cal.resolve_direction(fb.rotation)
                }
                SnapshotPortrait::Fixed | SnapshotPortrait::None => None,
            };
            if let Some(dir) = resolved {
                let backend_dir = to_backend_orientation(dir);
                let _ = self
                    .lifecycle
                    .set_native_framebuffer_portrait_calibration(backend_dir, backend_dir, fb);
            }
        }
        Ok(())
    }

    fn resume(&mut self) -> io::Result<()> {
        self.lifecycle
            .resume()
            .map_err(|err| io::Error::other(err.to_string()))
    }
}
