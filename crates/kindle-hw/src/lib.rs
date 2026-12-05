//! Slint-independent Kindle E-ink hardware primitives shared across
//! `aidokuForKindle`, `weread`, and `bilicomics`.
//!
//! This crate intentionally carries zero UI framework dependencies (only `libc`
//! and `log`) so it compiles identically under every consuming app's offline
//! Cargo lockfile and can be shared by both the unified `slint-backend-kindle`
//! layer and standalone Kindle probes/utilities.

pub mod clipboard;
pub mod dithering;
pub mod epdc;
pub mod input_discovery;
pub mod orientation;
pub mod power;
pub mod refresh;
pub mod sleep_presentation;
pub mod wake_pipe;

pub use clipboard::{ClipboardKind, ClipboardStore};
pub use dithering::{
    DitheringError, PhysicalImageRegion, RawImageRegion, read_supported_scribe, software_gray,
    supported_scribe,
};
pub use epdc::{
    EpdcAbi, FramebufferLayout, GrayMode, NativeFramebufferObservation, UpdateMarkers,
    encode_native_gray, probe_native_framebuffer,
};
pub use input_discovery::{EventCandidate, EventSnapshot, MetadataKind, open_event};
pub use orientation::{NativePortraitOrientation, decode_portrait_pressure};
pub use refresh::{
    PendingRefresh, PhysicalRect, RefreshArea, RefreshError, RefreshRequest, RefreshWaveform,
    ResolvedRefresh, SwipeDirection,
};
pub use sleep_presentation::SleepPresentationControl;
pub use wake_pipe::{TouchPreemptGuard, WakePipe, drain_pipe, poke_pipe};
