//! Slint platform backend for Kindles.
//!
//! # Usage
//!
//! ```ignore
//! slint::include_modules!();
//!
//! static DEFAULT_FONT: &[u8] = include_bytes!("../ui/MyFont.ttf");
//! static SERIF_FONT: &[u8] = include_bytes!("../ui/MySerif.ttf");
//!
//! fn main() {
//!     let backend = slint_backend_kindle::install(DEFAULT_FONT)
//!         .expect("failed to install Kindle backend");
//!     let app = AppWindow::new().expect("failed to create window");
//!     backend.register_font_from_memory(SERIF_FONT).expect("failed to register font");
//!     app.run().expect("event loop error");
//! }
//! ```

mod clipboard;
mod dithering;
#[cfg(feature = "startup-draw-diagnostics")]
pub mod draw_diagnostics;
mod frame_cache;
mod frame_observer;
mod framebuffer;
pub mod glyph_cache;
mod gray_target;
mod input_discovery;
mod lifecycle;
mod managed_sleep;
mod orientation;
mod platform;
mod portrait;
mod portrait_events;
mod portrait_pose;
mod portrait_runtime;
mod power;
pub mod prepared_pixels;
mod refresh;
mod render_control;
mod sleep_presentation;
mod splash;
mod startup_timing;
mod touch;
mod wakeup;

pub use dithering::{DitheringHandle, RawImageRegion};
pub use frame_cache::PrerenderedFrameCache;
pub use frame_observer::{
    NativeCheckpointPhase, NativeFrameCheckpoint, NativeFrameObservation, NativeFramePhase,
    NativeFrameUnavailable,
};
pub use framebuffer::{NativeFramebufferObservation, probe_native_framebuffer};
pub use kindle_hw;
pub use kindle_hw::epdc::{
    FrameRenderSpec, PreRenderedGrayFrame, all_binary_bytes, convert_rgb_scanline_to_gray,
    probe_native_framebuffer_checked,
};
pub use kindle_hw::epdc::night_mode::NightModeConfig;
pub use kindle_hw::orientation::{NativeOutputMode, NativePortraitCalibration};
pub use kindle_hw::refresh_policy::{
    LogicalRect, ReaderSceneMode, RefreshKind, RefreshPlan, RefreshPolicyConfig, RefreshPreset,
    RefreshReason, RefreshScheduler,
};
pub use lifecycle::{DisplayLifecycleHandle, LifecycleError, LifecycleHandle, LifecycleStatus};
pub use managed_sleep::{ManagedSleepState, SlintDisplayBridge};
pub use orientation::{NativeOrientationError, NativeOrientationHandle};
pub use portrait::NativePortraitOrientation;
pub use portrait_pose::{
    NativePortraitSensorHandle, NativePortraitSensorObservation, observe_native_portrait_sensor,
    observe_native_portrait_sensor_retained, read_native_portrait_pose,
};
pub use prepared_pixels::{
    DEFAULT_MAX_VIEWPORT_PIXELS, HandoffSample, PreparedHandoff, PreparedPixels,
    PreparedPixelsCache, PreparedPixelsError, unique_pixel_bytes,
};
pub use refresh::{
    PhysicalRect, RefreshArea, RefreshError, RefreshHandle, RefreshRequest, RefreshWaveform,
    SwipeDirection,
};
pub use render_control::{DirectGrayFrame, DirectReaderFrameHandle, RenderError, RenderHandle};
pub use splash::{
    StartupFramebuffer, StartupHandoff, StartupImage, StartupImages, StartupPortraitSensor,
    StartupSplash,
};
pub use startup_timing::{STARTUP_DRAW_TRACE_POLICY, mark as record_startup_stage};

/// Split render + accepted EPDC `SEND` timestamps and frame metadata reported
/// to [`FrameObserver`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameSubmissionEvent {
    pub sequence: u64,
    pub rendered_monotonic_ns: u64,
    pub submitted_monotonic_ns: u64,
    pub update_marker: u32,
    pub is_full_refresh: bool,
    pub is_initial_fill: bool,
    pub is_direct_gray: bool,
    pub waveform: RefreshWaveform,
    pub flashing: bool,
    pub dirty_rect: Option<PhysicalRect>,
}

/// Optional `MXCFB_WAIT_FOR_UPDATE_COMPLETE` completion timestamp reported only
/// when [`FrameObserver::wants_completion_wait`] returns `true`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameCompletionEvent {
    pub sequence: u64,
    pub update_marker: u32,
    pub completed_monotonic_ns: u64,
}

/// Unified zero-overhead frame-lifecycle observer trait. By default
/// `wants_completion_wait` is `false` so production frames never block on
/// `MXCFB_WAIT_FOR_UPDATE_COMPLETE`.
pub trait FrameObserver: Send {
    fn wants_completion_wait(&self) -> bool {
        false
    }
    fn on_frame_submitted(&mut self, _event: FrameSubmissionEvent) {}
    fn on_frame_completed(&mut self, _event: FrameCompletionEvent) {}
}

/// Startup frame admission state matching WeRead's deferred first-frame handshake.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StartupFrameReadiness {
    Waiting,
    Cancelled,
    Ready,
}

/// Startup frame observer contract for applications that coordinate native
/// display-ready handoffs before committing Frame #1.
pub trait StartupFrameObserver {
    fn prepare(&mut self) -> StartupFrameReadiness;
    fn confirm_draw(&self) -> bool;
    fn submitted(self: Box<Self>);
}

/// Fast sysfs-first check for whether a Kindle accelerometer is present without
/// opening `/dev/input/event0..31` on devices without one (e.g. KPW6).
pub fn native_accelerometer_available() -> std::io::Result<bool> {
    if let Some(present) = kindle_hw::orientation::accelerometer_available(31) {
        return Ok(present);
    }
    Ok(observe_native_portrait_sensor()?.is_some())
}

/// Configure a Slint window's scale factor and physical pixel size in the
/// canonical Kindle order (`ScaleFactorChanged` -> `set_size` -> `Resized`).
pub fn configure_window_geometry(
    window: &slint::Window,
    physical_width: u32,
    physical_height: u32,
    scale_factor: f32,
) {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let physical = slint::PhysicalSize::new(physical_width, physical_height);
    window.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
        scale_factor: scale,
    });
    window.set_size(physical);
    window.dispatch_event(slint::platform::WindowEvent::Resized {
        size: physical.to_logical(scale),
    });
}

/// Read-only `/dev/fb0` + sysfs portrait probe returning
/// `(accelerometer_available, rotation)`.
pub fn probe_native_portrait_framebuffer() -> std::io::Result<(bool, u32)> {
    let obs = kindle_hw::probe_native_framebuffer()?;
    let accel = native_accelerometer_available().unwrap_or(false);
    Ok((accel, obs.rotation))
}

/// Read-only sysfs-first portrait pose probe (zero `/dev/input` opens on KPW6).
pub fn probe_native_portrait_pose() -> std::io::Result<Option<NativePortraitOrientation>> {
    if kindle_hw::orientation::sysfs_accelerometer_present(31) == Some(false) {
        return Ok(None);
    }
    Ok(observe_native_portrait_sensor()?.and_then(|obs| obs.pose))
}

const MAX_OFFSCREEN_GRAY_POOL: usize = 2;

thread_local! {
    static INSTALLED_WINDOW: RefCell<Option<std::rc::Weak<MinimalSoftwareWindow>>> =
        const { RefCell::new(None) };
    static OFFSCREEN_GRAY_POOL: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
}

/// Return a previously rendered offscreen grayscale pixel buffer to the local
/// reuse pool when no other `Arc` clone retains it, preventing musl from
/// calling `munmap`/`mmap` + 1,100+ minor page faults on every reader page turn.
pub fn recycle_offscreen_gray_buffer(pixels: std::sync::Arc<Vec<u8>>) {
    if let Ok(buf) = std::sync::Arc::try_unwrap(pixels) {
        if buf.is_empty() {
            return;
        }
        OFFSCREEN_GRAY_POOL.with(|pool| {
            let mut pool = pool.borrow_mut();
            if pool.len() < MAX_OFFSCREEN_GRAY_POOL {
                pool.push(buf);
            }
        });
    }
}

fn take_offscreen_gray_buffer(total: usize, paper_gray: u8) -> Vec<u8> {
    let reused = OFFSCREEN_GRAY_POOL.with(|pool| {
        let mut pool = pool.borrow_mut();
        pool.iter()
            .position(|b| b.len() == total)
            .map(|idx| pool.swap_remove(idx))
    });
    if let Some(mut buf) = reused {
        buf.fill(paper_gray);
        buf
    } else {
        vec![paper_gray; total]
    }
}

#[cfg(test)]
mod offscreen_pool_tests {
    use super::*;

    #[test]
    fn recycled_offscreen_buffer_reuses_exact_allocation_and_fills_paper() {
        let first = take_offscreen_gray_buffer(4096, 0xFF);
        let ptr = first.as_ptr();
        let arc = Arc::new(first);
        // Shared clone prevents premature recycling.
        let shared = Arc::clone(&arc);
        recycle_offscreen_gray_buffer(arc);
        drop(shared);
        let fresh = take_offscreen_gray_buffer(4096, 0x11);
        let fresh_ptr = fresh.as_ptr();
        recycle_offscreen_gray_buffer(Arc::new(fresh));
        let reused = take_offscreen_gray_buffer(4096, 0xAA);
        assert_eq!(reused.as_ptr(), fresh_ptr);
        assert_ne!(ptr, std::ptr::null());
        assert!(reused.iter().all(|&b| b == 0xAA));
    }
}

/// Render the currently installed Slint [`MinimalSoftwareWindow`] offscreen
/// into an immutable [`PreRenderedGrayFrame`] matching `spec` (WeRead Route B
/// pre-rendered page contract).
pub fn render_offscreen_window_to_gray(
    spec: FrameRenderSpec,
    scale_factor: f32,
) -> Option<PreRenderedGrayFrame> {
    let window = INSTALLED_WINDOW.with(|slot| slot.borrow().as_ref().and_then(|w| w.upgrade()))?;
    render_window_to_gray(&window, spec, scale_factor)
}

/// Render an explicit Slint [`MinimalSoftwareWindow`] offscreen into an
/// immutable [`PreRenderedGrayFrame`] matching `spec`.
pub fn render_window_to_gray(
    window: &MinimalSoftwareWindow,
    spec: FrameRenderSpec,
    scale_factor: f32,
) -> Option<PreRenderedGrayFrame> {
    use slint::platform::WindowEvent;
    use slint::platform::software_renderer::{LineBufferProvider, RenderingRotation};

    let width = spec.width as usize;
    let height = spec.height as usize;
    let total = width.checked_mul(height)?;
    if total == 0 {
        return None;
    }
    let rotation = match spec.rotation % 360 {
        90 => RenderingRotation::Rotate90,
        180 => RenderingRotation::Rotate180,
        270 => RenderingRotation::Rotate270,
        _ => RenderingRotation::NoRotation,
    };
    let logical_size = if matches!(spec.rotation % 360, 90 | 270) {
        slint::PhysicalSize::new(spec.height, spec.width)
    } else {
        slint::PhysicalSize::new(spec.width, spec.height)
    };
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
    window.set_size(logical_size);
    window.request_redraw();

    let mode = kindle_hw::GrayMode {
        dark_mode: spec.invert,
        black_and_white: spec.black_and_white,
    };
    let paper_gray = mode.paper();
    let mut pixels = take_offscreen_gray_buffer(total, paper_gray);

    struct DirectGrayLineSink<'a> {
        pixels: &'a mut [u8],
        width: usize,
        mode: kindle_hw::GrayMode,
    }

    impl LineBufferProvider for DirectGrayLineSink<'_> {
        type TargetPixel = gray_target::Gray8Pixel;

        fn process_line(
            &mut self,
            line: usize,
            range: std::ops::Range<usize>,
            render_fn: impl FnOnce(&mut [Self::TargetPixel]),
        ) {
            let dst =
                &mut self.pixels[line * self.width + range.start..line * self.width + range.end];
            render_fn(gray_target::Gray8Pixel::from_u8_slice_mut(dst));
            if self.mode.dark_mode || self.mode.black_and_white {
                for px in dst {
                    *px = self.mode.grayscale(*px);
                }
            }
        }
    }

    struct RgbLineSink<'a> {
        pixels: &'a mut [u8],
        line_rgb: &'a mut [slint::Rgb8Pixel],
        width: usize,
        mode: kindle_hw::GrayMode,
    }

    impl LineBufferProvider for RgbLineSink<'_> {
        type TargetPixel = slint::Rgb8Pixel;

        fn process_line(
            &mut self,
            line: usize,
            range: std::ops::Range<usize>,
            render_fn: impl FnOnce(&mut [Self::TargetPixel]),
        ) {
            let slice = &mut self.line_rgb[range.clone()];
            render_fn(slice);
            let dst =
                &mut self.pixels[line * self.width + range.start..line * self.width + range.end];
            for (out, px) in dst.iter_mut().zip(slice.iter()) {
                let luma = ((77 * u32::from(px.r)
                    + 150 * u32::from(px.g)
                    + 29 * u32::from(px.b))
                    >> 8) as u8;
                *out = self.mode.grayscale(luma);
            }
        }
    }

    window.draw_if_needed(|renderer| {
        let prev_rotation = renderer.rendering_rotation();
        renderer.set_rendering_rotation(rotation);
        let saw_color = {
            let obs = gray_target::ColorObservation::begin();
            renderer.render_by_line(DirectGrayLineSink {
                pixels: &mut pixels,
                width,
                mode,
            });
            obs.saw_color()
        };
        if saw_color {
            let mut line_rgb = vec![slint::Rgb8Pixel::new(255, 255, 255); width];
            renderer.render_by_line(RgbLineSink {
                pixels: &mut pixels,
                line_rgb: &mut line_rgb,
                width,
                mode,
            });
        }
        renderer.set_rendering_rotation(prev_rotation);
    });
    Some(PreRenderedGrayFrame {
        pixels: Arc::new(pixels),
        spec,
        paper_gray,
    })
}

use platform::KindlePlatform;
use slint::platform::WindowAdapter;
use slint::platform::software_renderer::MinimalSoftwareWindow;
use std::cell::RefCell;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub(crate) type OnWakeCallback = Rc<RefCell<Option<Box<dyn FnMut()>>>>;
pub(crate) type InputObserver =
    Rc<RefCell<Option<Box<dyn FnMut(&slint::platform::WindowEvent) -> bool>>>>;
pub(crate) type ControlCallback = Rc<RefCell<Option<Box<dyn FnMut()>>>>;

#[derive(Default)]
pub(crate) struct UiCallbacks {
    pub(crate) startup_frame: Option<Box<dyn StartupFrameObserver>>,
    pub(crate) first_frame_completed: Option<Box<dyn FnOnce()>>,
    pub(crate) fast_frame_presented: Option<Box<dyn FnMut(bool)>>,
    pub(crate) frame_presented: Option<Box<dyn FnMut()>>,
}

/// How often to wake from suspend-to-RAM and how long to stay awake afterwards.
///
/// Pass to [`KindleBackend::set_wake_schedule`] to opt in. Without it, the
/// backend never suspends the SoC — the event loop just blocks in `poll(2)`,
/// which is fine for plugged-in use but burns battery.
///
/// Touch activity during the awake window resets `stay_awake`, exactly like
/// the device's normal idle timer.
#[derive(Debug, Clone, Copy)]
pub struct WakeSchedule {
    /// Time between scheduled wakes from suspend.
    pub wake_interval: Duration,
    /// How long to stay awake after a wake or the last touch.
    pub stay_awake: Duration,
}

/// Typestate markers
pub struct NoSchedule;
pub struct Scheduled;

/// Returned by [`install`]. Use it to add more fonts and configure power.
///
/// A new backend is [`NoSchedule`]. Calling
/// [`set_wake_schedule`](KindleBackend::set_wake_schedule) turns it into a
/// [`Scheduled`] one, and only that form has
/// [`on_wake`](KindleBackend::on_wake) — so you can't set a wake callback
/// without first setting up a wake schedule.
pub struct KindleBackend<State = NoSchedule> {
    window: Rc<MinimalSoftwareWindow>,
    wake_schedule: Arc<Mutex<Option<WakeSchedule>>>,
    on_wake: OnWakeCallback,
    ui_callbacks: Rc<RefCell<UiCallbacks>>,
    unified_frame_observer: Arc<Mutex<Option<Box<dyn FrameObserver>>>>,
    startup_framebuffer: Arc<Mutex<Option<framebuffer::Framebuffer>>>,
    startup_portrait_sensor: Arc<Mutex<Option<portrait_pose::NativePortraitSensorHandle>>>,
    input_observer: InputObserver,
    control_callback: ControlCallback,
    frame_observer: Rc<frame_observer::FrameObserverState>,
    black_and_white: Arc<AtomicBool>,
    rotation: Arc<AtomicU32>,
    refresh_handle: RefreshHandle,
    render_handle: RenderHandle,
    dithering_handle: DitheringHandle,
    lifecycle_handle: LifecycleHandle,
    _state: PhantomData<State>,
}

impl<State> KindleBackend<State> {
    /// Register a unified [`FrameObserver`] receiving split render, EPDC
    /// `SEND`, and optional completion timestamps.
    pub fn set_unified_frame_observer(&self, observer: impl FrameObserver + 'static) {
        if let Ok(mut slot) = self.unified_frame_observer.lock() {
            *slot = Some(Box::new(observer));
        }
    }

    /// Gate Frame #1 admission through a [`StartupFrameObserver`] (WeRead contract).
    pub fn observe_startup_frame(&self, observer: impl StartupFrameObserver + 'static) {
        self.ui_callbacks.borrow_mut().startup_frame = Some(Box::new(observer));
    }

    /// Run a one-shot callback immediately after the initial application frame
    /// has been rendered and submitted to the EPDC.
    pub fn on_first_frame_completed(&self, callback: impl FnOnce() + 'static) {
        self.ui_callbacks.borrow_mut().first_frame_completed = Some(Box::new(callback));
    }

    /// Run a callback after a queued pre-rendered grayscale frame is presented
    /// (`true`) or rejected due to a concurrent mode/geometry change (`false`).
    pub fn on_fast_frame_presented(&self, callback: impl FnMut(bool) + 'static) {
        self.ui_callbacks.borrow_mut().fast_frame_presented = Some(Box::new(callback));
    }

    /// Run a callback immediately after each normal Slint-rendered frame
    /// submits its refresh update to the EPDC.
    pub fn on_frame_presented(&self, callback: impl FnMut() + 'static) {
        self.ui_callbacks.borrow_mut().frame_presented = Some(Box::new(callback));
    }

    /// Hand off startup resources (opened framebuffer and verified portrait
    /// sensor descriptor) for one-shot reuse when the event loop starts.
    pub fn attach_startup_handoff(&self, handoff: StartupHandoff) {
        if let Some(framebuffer) = handoff.framebuffer
            && let Ok(mut slot) = self.startup_framebuffer.lock()
        {
            *slot = Some(framebuffer.0);
        }
        if let Some(sensor) = handoff.portrait_sensor
            && let Ok(mut slot) = self.startup_portrait_sensor.lock()
        {
            *slot = Some(sensor.0);
        }
    }

    /// Handle for authenticating portrait holding/scanout calibration pairs.
    pub fn native_orientation_handle(&self) -> NativeOrientationHandle {
        NativeOrientationHandle {
            lifecycle: self.lifecycle_handle.clone(),
        }
    }

    /// Publish unobstructed content-only Gray8 pages directly to `/dev/fb0`
    /// (alias for [`Self::render_handle`] matching BiliComics).
    pub fn direct_reader_frame_handle(&self) -> DirectReaderFrameHandle {
        self.render_handle.clone()
    }
    /// Observe accepted startup output without altering completion or input gates.
    /// The UI-thread callback must not change UI models or render recursively.
    pub fn set_checkpoint_observer(
        &self,
        observer: impl Fn(NativeFrameCheckpoint) + 'static,
        timing: bool,
    ) {
        self.frame_observer
            .set_checkpoint_observer(observer, timing);
    }

    /// Observe one armed Reader output without changing rendering or refreshes.
    /// The callback runs on the UI thread after a write or accepted SEND. It
    /// must not mutate UI models or render recursively. No callback borrow or
    /// mutex remains held during invocation; observation performs no file I/O.
    pub fn set_frame_observer(&self, observer: impl Fn(NativeFrameObservation) + 'static) {
        self.frame_observer.set_observer(observer);
    }

    /// Arm the next output for an accepted Reader image. Returns an unconsumed
    /// replaced token. The application must cancel on navigation or overlays.
    pub fn arm_reader_frame(&self, token: u64) -> Option<u64> {
        self.frame_observer.arm(token)
    }

    /// Retire an unconsumed token and invalidate any active observation attempt.
    pub fn cancel_reader_frame(&self) -> Option<u64> {
        self.frame_observer.cancel()
    }

    /// Receive signal-pipe/control notifications even while the normal UI is parked.
    pub fn set_control_callback(&self, callback: impl FnMut() + 'static) {
        *self.control_callback.borrow_mut() = Some(Box::new(callback));
    }

    pub fn lifecycle_handle(&self) -> LifecycleHandle {
        self.lifecycle_handle.clone()
    }

    /// Observe native logical pointer events before Slint dispatches to children.
    /// Return true to consume an event. The callback runs on the UI thread;
    /// direct Window::try_dispatch_event calls do not pass through this hook.
    pub fn set_input_observer(
        &self,
        observer: impl FnMut(&slint::platform::WindowEvent) -> bool + 'static,
    ) {
        *self.input_observer.borrow_mut() = Some(Box::new(observer));
    }

    /// Queue display requests for execution after the current frame is drawn.
    pub fn refresh_handle(&self) -> RefreshHandle {
        self.refresh_handle.clone()
    }

    /// Control application rendering without changing system display preferences.
    pub fn render_handle(&self) -> RenderHandle {
        self.render_handle.clone()
    }

    /// Bind hardware processing to the Gray8 image already in the scene.
    pub fn dithering_handle(&self) -> DitheringHandle {
        self.dithering_handle.clone()
    }

    /// Add an extra font (TTF/OTF) from bytes.
    ///
    /// Call this **after** you've created your window (e.g. `AppWindow::new()`).
    /// Fonts can't be added before then because Slint hasn't set up its font
    /// system yet.
    pub fn register_font_from_memory(
        &self,
        data: &'static [u8],
    ) -> Result<(), slint::PlatformError> {
        self.window
            .renderer()
            .register_font_from_memory(data)
            .map_err(|e| slint::PlatformError::Other(format!("{e}")))
    }

    /// Non-blocking `poll(0)` check on the active touch evdev descriptor so
    /// post-frame background maintenance and prefetch can yield immediately
    /// when a rapid follow-up tap is already queued.
    pub fn has_pending_touch_input(&self) -> bool {
        let encoded = self
            .lifecycle_handle
            .state
            .active_touch_fd_plus_one
            .load(Ordering::Acquire);
        if encoded <= 0 {
            return false;
        }
        let mut pfd = libc::pollfd {
            fd: encoded - 1,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` points to one initialized `pollfd` with zero timeout.
        unsafe { libc::poll(&mut pfd, 1, 0) > 0 && (pfd.revents & libc::POLLIN) != 0 }
    }

    /// Render in **pure black and white** (bilevel) mode: force every pixel to
    /// pure black or white, with no grey levels at all. Useful on devices where
    /// greyscale rendering causes a flicker through black to be displayed.
    ///
    /// Off by default. A change takes effect on the next render, so set it
    /// before your first window draw, toggling it later only affects pixels
    /// redrawn after that.
    pub fn set_black_and_white(&self, enabled: bool) {
        self.black_and_white.store(enabled, Ordering::Relaxed);
    }

    /// Rotate the UI by 0, 90, 180 or 270 degrees relative to the starting orientation.
    pub fn set_rotation(&self, degrees: u32) {
        assert!(
            degrees.is_multiple_of(90),
            "rotation must be a multiple of 90 degrees, got {degrees}"
        );
        self.rotation.store(degrees % 360, Ordering::Relaxed);
        crate::wakeup::poke(&self.lifecycle_handle.wake);
    }

    /// Render one off-screen baseline frame into the preallocated retained scene
    /// buffer before entering the event loop (no `/dev/fb0` or EPDC writes).
    /// Faults in Slint's software renderer and glyph shaping pipeline while
    /// background preparation runs, and lets Frame #1 reuse unchanged static
    /// chrome when physical geometry and scanout rotation match.
    pub fn prewarm_startup_scene(
        &self,
        panel_width: u32,
        panel_height: u32,
        allow_gray8: bool,
    ) -> bool {
        let pixel_count = (panel_width as usize).saturating_mul(panel_height as usize);
        if pixel_count == 0 || self.render_handle.quit.load(Ordering::SeqCst) {
            return false;
        }
        let app_rotation = self.rotation.load(Ordering::Relaxed);
        let portrait_offset = self
            .lifecycle_handle
            .state
            .portrait_calibration
            .lock()
            .expect("portrait calibration poisoned")
            .map_or(0, |binding| {
                (binding.calibration.holding.offset() + 360 - binding.calibration.scanout.offset())
                    % 360
            });
        let render_rotation = (app_rotation + portrait_offset) % 360;

        let mut scene = self
            .render_handle
            .preallocated_scene
            .lock()
            .expect("preallocated scene lock poisoned")
            .take()
            .map(|entry| entry.scene)
            .filter(|scene| scene.matches(pixel_count, allow_gray8))
            .unwrap_or_else(|| gray_target::RetainedScene::new_prefaulted(pixel_count, allow_gray8));

        let mut did_draw = false;
        self.window.request_redraw();
        self.window.draw_if_needed(|renderer| {
            use slint::platform::software_renderer::{RenderingRotation, RepaintBufferType};
            did_draw = true;
            let previous = renderer.rendering_rotation();
            renderer.set_rendering_rotation(match render_rotation {
                90 => RenderingRotation::Rotate90,
                180 => RenderingRotation::Rotate180,
                270 => RenderingRotation::Rotate270,
                _ => RenderingRotation::NoRotation,
            });
            renderer.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
            let _ = scene.render(renderer, panel_width as usize);
            renderer.set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
            renderer.set_rendering_rotation(previous);
        });

        *self
            .render_handle
            .preallocated_scene
            .lock()
            .expect("preallocated scene lock poisoned") = Some(render_control::PreallocatedScene {
            scene,
            prewarmed_render_rotation: did_draw.then_some((
                panel_width,
                panel_height,
                render_rotation,
            )),
        });
        did_draw
    }

    /// Switch state, keeping the same internals.
    fn into_state<Next>(self) -> KindleBackend<Next> {
        KindleBackend {
            window: self.window,
            wake_schedule: self.wake_schedule,
            on_wake: self.on_wake,
            ui_callbacks: self.ui_callbacks,
            unified_frame_observer: self.unified_frame_observer,
            startup_framebuffer: self.startup_framebuffer,
            startup_portrait_sensor: self.startup_portrait_sensor,
            input_observer: self.input_observer,
            control_callback: self.control_callback,
            frame_observer: self.frame_observer,
            black_and_white: self.black_and_white,
            rotation: self.rotation,
            refresh_handle: self.refresh_handle,
            render_handle: self.render_handle,
            dithering_handle: self.dithering_handle,
            lifecycle_handle: self.lifecycle_handle,
            _state: PhantomData,
        }
    }
}

impl KindleBackend<NoSchedule> {
    /// Turn on the wake-from-suspend cycle.
    ///
    /// The device sleeps once your app has been idle for `stay_awake`, then
    /// wakes every `wake_interval` (or earlier, e.g. on a button press) so it
    /// can refresh.
    ///
    /// Returns a [`Scheduled`] backend that lets you set
    /// [`on_wake`](KindleBackend::on_wake).
    pub fn set_wake_schedule(self, schedule: WakeSchedule) -> KindleBackend<Scheduled> {
        *self.wake_schedule.lock().expect("wake schedule poisoned") = Some(schedule);
        self.into_state()
    }
}

impl KindleBackend<Scheduled> {
    /// Change the wake schedule.
    ///
    /// The new schedule takes effect the next time the device is awake (it
    /// can't be reached while asleep).
    pub fn set_wake_schedule(&self, schedule: WakeSchedule) {
        *self.wake_schedule.lock().expect("wake schedule poisoned") = Some(schedule);
    }

    /// Turn the wake cycle back off.
    ///
    /// Forgets the [`on_wake`](KindleBackend::on_wake) callback, since it can't
    /// fire anymore. Takes effect the next time the device is awake.
    pub fn clear_wake_schedule(self) -> KindleBackend<NoSchedule> {
        *self.wake_schedule.lock().expect("wake schedule poisoned") = None;
        *self.on_wake.borrow_mut() = None;
        self.into_state()
    }

    /// Run `callback` once each time the device wakes from a scheduled suspend.
    ///
    /// Fires on the event-loop (UI) thread, after resume but before the next
    /// render. The right place to refresh state that should be current when
    /// the screen redraws after waking up, like polling an HTTP API, reading a sensor, etc.
    /// Don't rely on a `slint::Timer` to align with `wake_interval`; Slint timers
    /// run on their own schedule and may fire before or after the wake.
    ///
    /// Replaces any previously-set callback. Not invoked on the initial start of the app.
    pub fn on_wake<F: FnMut() + 'static>(&self, callback: F) {
        *self.on_wake.borrow_mut() = Some(Box::new(callback));
    }
}

/// Set up the Kindle backend and use `font_data` as the default font.
///
/// You **must** pass a font. The Kindle doesn't ship any usable system fonts,
/// so without one Slint will crash the first time it tries to draw text.
/// We write the font to a temp file and point Slint at it through an
/// environment variable so it gets used everywhere a font is needed.
///
/// Call this once at startup, before creating any windows. Use the returned
/// [`KindleBackend`] to add more fonts later.
///
/// # Errors
///
/// Fails if the temp file can't be written, or if Slint already has a
/// platform set up.
/// Stage the fallback default font file and configure `SLINT_DEFAULT_FONT`
/// while the process is still single-threaded. Call [`install_with_staged_font`]
/// afterward once any background startup workers have been launched.
pub fn stage_default_font(font_data: &[u8]) -> Result<(), slint::PlatformError> {
    let path = std::env::temp_dir().join("slint-kindle-default.ttf");
    let exe_modified = std::fs::metadata("/proc/self/exe")
        .ok()
        .and_then(|meta| meta.modified().ok());
    let already_staged = std::fs::metadata(&path).ok().is_some_and(|meta| {
        meta.is_file()
            && meta.len() == font_data.len() as u64
            && match (exe_modified, meta.modified().ok()) {
                (Some(exe_t), Some(font_t)) => font_t >= exe_t,
                _ => true,
            }
    });
    if !already_staged {
        std::fs::write(&path, font_data).map_err(|e| {
            slint::PlatformError::Other(format!("failed to stage default font: {e}"))
        })?;
    }

    // SAFETY: stage_default_font() runs once at startup while no other threads
    // are alive, so nothing else can read this environment variable concurrently.
    unsafe {
        std::env::set_var("SLINT_DEFAULT_FONT", &path);
    }
    Ok(())
}

fn install_inner(
    #[cfg(feature = "static-default-font")] static_font: Option<&'static [u8]>,
) -> Result<KindleBackend, slint::PlatformError> {
    let wake_schedule = Arc::new(Mutex::new(None));
    let on_wake: OnWakeCallback = Rc::new(RefCell::new(None));
    let input_observer: InputObserver = Rc::new(RefCell::new(None));
    let control_callback: ControlCallback = Rc::new(RefCell::new(None));
    let frame_observer = Rc::new(frame_observer::FrameObserverState::default());
    let black_and_white = Arc::new(AtomicBool::new(false));
    let rotation = Arc::new(AtomicU32::new(0));
    #[allow(unused_mut)]
    let mut platform = KindlePlatform::new(
        wake_schedule.clone(),
        on_wake.clone(),
        black_and_white.clone(),
        rotation.clone(),
        input_observer.clone(),
        control_callback.clone(),
        frame_observer.clone(),
    )
    .map_err(|e| slint::PlatformError::Other(format!("failed to init Kindle platform: {e}")))?;
    #[cfg(feature = "static-default-font")]
    if let Some(font_data) = static_font {
        platform = platform.with_default_font(font_data);
    }
    let window = platform.window.clone();
    INSTALLED_WINDOW.with(|slot| *slot.borrow_mut() = Some(Rc::downgrade(&window)));
    let ui_callbacks = platform.ui_callbacks.clone();
    let unified_frame_observer = platform.unified_frame_observer.clone();
    let startup_framebuffer = platform.startup_framebuffer.clone();
    let startup_portrait_sensor = platform.startup_portrait_sensor.clone();
    let refresh_handle = platform.refresh_handle();
    let render_handle = platform.render_handle();
    let dithering_handle = platform.dithering_handle();
    let lifecycle_handle = platform.lifecycle_handle();
    slint::platform::set_platform(Box::new(platform))
        .map_err(|e| slint::PlatformError::Other(format!("{e}")))?;
    Ok(KindleBackend {
        window,
        wake_schedule,
        on_wake,
        ui_callbacks,
        unified_frame_observer,
        startup_framebuffer,
        startup_portrait_sensor,
        input_observer,
        control_callback,
        frame_observer,
        black_and_white,
        rotation,
        refresh_handle,
        render_handle,
        dithering_handle,
        lifecycle_handle,
        _state: PhantomData,
    })
}

/// Install the Kindle Slint backend after [`stage_default_font`] has already
/// configured `SLINT_DEFAULT_FONT`.
pub fn install_with_staged_font() -> Result<KindleBackend, slint::PlatformError> {
    install_inner(
        #[cfg(feature = "static-default-font")]
        None,
    )
}

pub fn install(font_data: &[u8]) -> Result<KindleBackend, slint::PlatformError> {
    stage_default_font(font_data)?;
    install_with_staged_font()
}

/// Install the Kindle Slint backend with an embedded `&'static [u8]` default
/// font for consumers using Slint's patched `Platform::default_font_data()`,
/// skipping `/tmp/slint-kindle-default.ttf` disk staging and fontconfig scans.
#[cfg(feature = "static-default-font")]
pub fn install_static(font_data: &'static [u8]) -> Result<KindleBackend, slint::PlatformError> {
    install_inner(Some(font_data))
}
