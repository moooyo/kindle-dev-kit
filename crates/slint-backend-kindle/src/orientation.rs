//! Explicit native portrait orientation calibration handle backed by
//! [`LifecycleHandle`].

use std::fmt;

use crate::framebuffer::{NativeFramebufferObservation, probe_native_framebuffer};
use crate::lifecycle::{LifecycleError, LifecycleHandle};
use crate::portrait::NativePortraitOrientation;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeOrientationError {
    EventLoopTerminated,
    ActiveDisplayOwnership,
    InvalidRotation,
    RequestUnavailable,
}

impl fmt::Display for NativeOrientationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::EventLoopTerminated => "the Kindle event loop has terminated",
            Self::ActiveDisplayOwnership => {
                "native calibration requires startup or suspended display ownership"
            }
            Self::InvalidRotation => "native framebuffer rotation must be in 0..=3",
            Self::RequestUnavailable => "the native orientation request is unavailable",
        })
    }
}

impl std::error::Error for NativeOrientationError {}

impl From<LifecycleError> for NativeOrientationError {
    fn from(error: LifecycleError) -> Self {
        match error {
            LifecycleError::EventLoopTerminated => Self::EventLoopTerminated,
            LifecycleError::PortraitCalibrationRequiresPause
            | LifecycleError::ResourcesNotReleased => Self::ActiveDisplayOwnership,
            LifecycleError::InvalidPortraitCalibration => Self::InvalidRotation,
        }
    }
}

/// Thread-safe handle for authenticating native portrait holding and scanout
/// orientation pairs before startup I/O or while display ownership is paused.
#[derive(Clone)]
pub struct NativeOrientationHandle {
    pub(crate) lifecycle: LifecycleHandle,
}

impl NativeOrientationHandle {
    /// Authenticate a `(holding, scanout, raw_rotation)` portrait calibration
    /// pair using a fresh read-only `/dev/fb0` observation.
    pub fn set_calibrated_presentation(
        &self,
        holding: NativePortraitOrientation,
        scanout: NativePortraitOrientation,
        raw_rotation: u32,
    ) -> Result<(), NativeOrientationError> {
        if raw_rotation > 3 {
            return Err(NativeOrientationError::InvalidRotation);
        }
        let observed =
            probe_native_framebuffer().map_err(|_| NativeOrientationError::RequestUnavailable)?;
        if observed.rotation != raw_rotation {
            return Err(NativeOrientationError::InvalidRotation);
        }
        self.set_calibrated_presentation_with_observation(holding, scanout, observed)
    }

    /// Authenticate a portrait calibration pair with an already-captured
    /// [`NativeFramebufferObservation`] (zero device I/O).
    pub fn set_calibrated_presentation_with_observation(
        &self,
        holding: NativePortraitOrientation,
        scanout: NativePortraitOrientation,
        observed: NativeFramebufferObservation,
    ) -> Result<(), NativeOrientationError> {
        self.lifecycle
            .set_native_framebuffer_portrait_calibration(holding, scanout, observed)
            .map_err(NativeOrientationError::from)
    }
}
