//! Kindle E-ink EPDC framebuffer ABI, night mode, dithering, portrait
//! orientation, device profiles, offscreen frame cache, and refresh policies.

pub mod dithering;
pub mod epdc;
pub mod frame_cache;
pub mod orientation;
pub mod profile;
pub mod refresh;
pub mod refresh_policy;

pub use dithering::{
    DitheringError, PhysicalImageRegion, RawImageRegion, read_supported_scribe, software_gray,
    software_gray_row, supported_scribe,
};
#[cfg(target_os = "linux")]
pub use epdc::night_mode::LinuxFbModeIo;
pub use epdc::night_mode::{ModeIo, ModeSnapshot, NightModeApplied, NightModeConfig, NightModeState};
pub use epdc::{
    EpdcAbi, FrameRenderSpec, FramebufferLayout, GrayMode, NativeFramebufferObservation,
    PreRenderedGrayFrame, UpdateMarkers, all_binary_bytes, convert_rgb_scanline_to_gray,
    encode_native_gray, probe_native_framebuffer, probe_native_framebuffer_checked,
    probe_native_framebuffer_fd,
};
pub use frame_cache::{
    PrerenderedFrameCache, recycle_offscreen_gray_buffer, take_offscreen_gray_buffer,
};
pub use orientation::{
    NativeOutputMode, NativePortraitCalibration, NativePortraitOrientation,
    accelerometer_available, decode_portrait_pressure, parse_proc_input_accelerometer_present,
};
pub use profile::DeviceProfile;
pub use refresh::{
    PhysicalRect, RefreshArea, RefreshError, RefreshRequest, RefreshWaveform, ResolvedRefresh,
    SwipeDirection,
};
pub use refresh_policy::{
    LogicalRect, ReaderSceneMode, RefreshKind, RefreshPlan, RefreshPolicyConfig, RefreshPreset,
    RefreshReason, RefreshScheduler,
};
