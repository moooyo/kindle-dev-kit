//! Reusable KSC / KPW6 headless Slint UI replay, RGBA8/Gray8 frame diffing,
//! synchronous `EventLoopProxy` draining, and PNG screenshot capture harness
//! with zero additional external crates.

pub mod png;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kindle_hw::profile::DeviceProfile;
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{
    EventLoopProxy, Platform, PointerEventButton, WindowAdapter, WindowEvent,
};
use slint::{LogicalPosition, PhysicalSize};

type EventCallback = Box<dyn FnOnce() + Send>;
type EventQueue = Arc<Mutex<VecDeque<EventCallback>>>;

/// Canonical headless capture viewport for dual-device Kindle UI verification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HeadlessProfile {
    pub id: &'static str,
    pub device: DeviceProfile,
    pub width: u32,
    pub height: u32,
    pub scale_factor_pct: u32,
}

impl HeadlessProfile {
    /// Kindle Scribe logical 2x baseline viewport (`930x1240`).
    pub const KSC: Self = Self {
        id: "ksc",
        device: DeviceProfile::Scribe,
        width: 930,
        height: 1240,
        scale_factor_pct: 100,
    };

    /// Kindle Paperwhite 6 logical 2x baseline viewport (`632x840`).
    pub const KPW6: Self = Self {
        id: "kpw6",
        device: DeviceProfile::Paperwhite6,
        width: 632,
        height: 840,
        scale_factor_pct: 100,
    };

    /// Kindle Paperwhite 5 logical 2x baseline viewport (`618x824`).
    pub const PW5: Self = Self {
        id: "pw5",
        device: DeviceProfile::Paperwhite5,
        width: 618,
        height: 824,
        scale_factor_pct: 100,
    };

    pub const fn dual_device_profiles() -> [Self; 2] {
        [Self::KSC, Self::KPW6]
    }

    pub const fn physical_size(self) -> PhysicalSize {
        PhysicalSize::new(self.width, self.height)
    }

    pub const fn is_scribe(self) -> bool {
        self.device.is_scribe()
    }
}

/// Captured packed RGBA8 frame (4 bytes per pixel) from the software renderer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RgbaFrame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaFrame {
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = ((y * self.width + x) as usize) * 4;
        Some([
            self.pixels[idx],
            self.pixels[idx + 1],
            self.pixels[idx + 2],
            self.pixels[idx + 3],
        ])
    }

    /// Convert to an 8-bit Rec.709 grayscale frame.
    pub fn to_gray8(&self) -> GrayFrame {
        let pixels = self
            .pixels
            .chunks_exact(4)
            .map(|px| {
                ((54 * u32::from(px[0])
                    + 183 * u32::from(px[1])
                    + 19 * u32::from(px[2])
                    + 128)
                    >> 8) as u8
            })
            .collect();
        GrayFrame {
            width: self.width,
            height: self.height,
            pixels,
        }
    }
}

/// Captured 8-bit grayscale frame from the headless software renderer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GrayFrame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RegionStats {
    pub pixel_count: usize,
    pub min: u8,
    pub max: u8,
    pub mean: u8,
    pub dark_pixels: usize,
    pub light_pixels: usize,
    pub has_contrast: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameDiff {
    pub changed_pixels: usize,
    pub max_abs_delta: u8,
    pub bounds: Option<(u32, u32, u32, u32)>,
}

impl GrayFrame {
    pub fn pixel(&self, x: u32, y: u32) -> Option<u8> {
        if x >= self.width || y >= self.height {
            return None;
        }
        self.pixels.get((y * self.width + x) as usize).copied()
    }

    pub fn stats(&self) -> RegionStats {
        self.region_stats(0, 0, self.width, self.height)
    }

    pub fn region_stats(&self, x: u32, y: u32, w: u32, h: u32) -> RegionStats {
        let x1 = x.saturating_add(w).min(self.width);
        let y1 = y.saturating_add(h).min(self.height);
        if x >= x1 || y >= y1 {
            return RegionStats {
                pixel_count: 0,
                min: 0,
                max: 0,
                mean: 0,
                dark_pixels: 0,
                light_pixels: 0,
                has_contrast: false,
            };
        }
        let mut min = 255u8;
        let mut max = 0u8;
        let mut sum = 0u64;
        let mut dark = 0usize;
        let mut light = 0usize;
        let mut count = 0usize;
        for row in y..y1 {
            let row_start = (row * self.width) as usize;
            for &px in &self.pixels[row_start + x as usize..row_start + x1 as usize] {
                min = min.min(px);
                max = max.max(px);
                sum += u64::from(px);
                if px <= 85 {
                    dark += 1;
                } else if px >= 170 {
                    light += 1;
                }
                count += 1;
            }
        }
        RegionStats {
            pixel_count: count,
            min,
            max,
            mean: (sum / count as u64) as u8,
            dark_pixels: dark,
            light_pixels: light,
            has_contrast: max > min,
        }
    }

    pub fn diff(&self, other: &Self) -> Option<FrameDiff> {
        if self.width != other.width || self.height != other.height {
            return None;
        }
        let mut changed = 0usize;
        let mut max_delta = 0u8;
        let mut min_x = u32::MAX;
        let mut min_y = u32::MAX;
        let mut max_x = 0u32;
        let mut max_y = 0u32;

        for y in 0..self.height {
            let row_off = (y * self.width) as usize;
            for x in 0..self.width {
                let idx = row_off + x as usize;
                let delta = self.pixels[idx].abs_diff(other.pixels[idx]);
                if delta > 0 {
                    changed += 1;
                    max_delta = max_delta.max(delta);
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        let bounds = (changed > 0).then_some((min_x, min_y, max_x - min_x + 1, max_y - min_y + 1));
        Some(FrameDiff {
            changed_pixels: changed,
            max_abs_delta: max_delta,
            bounds,
        })
    }

    pub fn encode_png(&self) -> io::Result<Vec<u8>> {
        png::encode_gray8_png(&self.pixels, self.width, self.height)
    }

    pub fn save_png(&self, path: impl AsRef<Path>) -> io::Result<()> {
        png::write_gray8_png(path, &self.pixels, self.width, self.height)
    }
}

struct HarnessProxy(EventQueue);

impl EventLoopProxy for HarnessProxy {
    fn quit_event_loop(&self) -> Result<(), slint::EventLoopError> {
        Ok(())
    }

    fn invoke_from_event_loop(&self, event: EventCallback) -> Result<(), slint::EventLoopError> {
        self.0
            .lock()
            .map_err(|_| slint::EventLoopError::EventLoopTerminated)?
            .push_back(event);
        Ok(())
    }
}

struct HarnessPlatform {
    last_window: Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>,
    events: Option<EventQueue>,
    started: Instant,
    buffer_type: RepaintBufferType,
}

impl Platform for HarnessPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        let win = MinimalSoftwareWindow::new(self.buffer_type);
        *self.last_window.borrow_mut() = Some(win.clone());
        Ok(win)
    }

    fn duration_since_start(&self) -> Duration {
        self.started.elapsed()
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        self.events
            .as_ref()
            .map(|q| Box::new(HarnessProxy(q.clone())) as Box<dyn EventLoopProxy>)
    }
}

/// Process-local or thread-local headless Slint platform driver for screenshot,
/// event-loop draining, and pointer replay.
pub struct HeadlessHarness {
    last_window: Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>>,
    events: Option<EventQueue>,
}

impl HeadlessHarness {
    /// Install the software headless platform with `RepaintBufferType::NewBuffer`
    /// and a synchronous `EventLoopProxy` queue (`drain_events()`).
    ///
    /// Note: Because Slint registers platforms with an `EventLoopProxy` globally,
    /// call this in single-platform integration test binaries; use
    /// [`Self::install_thread_local`] inside parallel `--lib` unit test threads.
    pub fn install() -> Result<Self, slint::platform::SetPlatformError> {
        Self::install_with_buffer_type(RepaintBufferType::NewBuffer)
    }

    /// Install the software headless platform with an explicit [`RepaintBufferType`]
    /// and a synchronous `EventLoopProxy` queue.
    pub fn install_with_buffer_type(
        buffer_type: RepaintBufferType,
    ) -> Result<Self, slint::platform::SetPlatformError> {
        let last_window: Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>> =
            Rc::new(RefCell::new(None));
        let events: EventQueue = Arc::new(Mutex::new(VecDeque::new()));
        slint::platform::set_platform(Box::new(HarnessPlatform {
            last_window: last_window.clone(),
            events: Some(events.clone()),
            started: Instant::now(),
            buffer_type,
        }))?;
        Ok(Self {
            last_window,
            events: Some(events),
        })
    }

    /// Install a strictly thread-local software headless platform (without a
    /// global `EventLoopProxy`), safe to call independently from parallel
    /// `#[test]` threads within the same test binary.
    pub fn install_thread_local(
        buffer_type: RepaintBufferType,
    ) -> Result<Self, slint::platform::SetPlatformError> {
        let last_window: Rc<RefCell<Option<Rc<MinimalSoftwareWindow>>>> =
            Rc::new(RefCell::new(None));
        slint::platform::set_platform(Box::new(HarnessPlatform {
            last_window: last_window.clone(),
            events: None,
            started: Instant::now(),
            buffer_type,
        }))?;
        Ok(Self {
            last_window,
            events: None,
        })
    }

    /// Synchronously run all queued `slint::invoke_from_event_loop` callbacks
    /// (up to `max_events`, returning how many ran).
    pub fn drain_events(&self, max_events: usize) -> usize {
        let Some(events) = self.events.as_ref() else {
            return 0;
        };
        let mut ran = 0usize;
        while ran < max_events {
            let next = events.lock().expect("harness queue poisoned").pop_front();
            let Some(callback) = next else {
                break;
            };
            callback();
            ran += 1;
        }
        ran
    }

    /// Return the most recently instantiated Slint window wrapped for replay
    /// and RGBA8/Gray8 frame capture.
    pub fn active_window(&self) -> Option<HeadlessWindow> {
        self.last_window
            .borrow()
            .clone()
            .map(|window| HeadlessWindow { window })
    }
}

/// Handle to a headless Slint software window supporting profile resizing,
/// synthetic pointer replay, and RGBA8/Gray8 screenshot capture.
pub struct HeadlessWindow {
    window: Rc<MinimalSoftwareWindow>,
}

impl HeadlessWindow {
    pub fn raw_window(&self) -> &Rc<MinimalSoftwareWindow> {
        &self.window
    }

    pub fn set_profile(&self, profile: HeadlessProfile) {
        self.window.set_size(profile.physical_size());
    }

    pub fn set_size(&self, width: u32, height: u32) {
        self.window.set_size(PhysicalSize::new(width, height));
    }

    pub fn tap(&self, x: f32, y: f32) {
        let pos = LogicalPosition::new(x, y);
        self.window.dispatch_event(WindowEvent::PointerPressed {
            position: pos,
            button: PointerEventButton::Left,
        });
        slint::platform::update_timers_and_animations();
        self.window.dispatch_event(WindowEvent::PointerReleased {
            position: pos,
            button: PointerEventButton::Left,
        });
        slint::platform::update_timers_and_animations();
    }

    pub fn swipe(&self, x0: f32, y0: f32, x1: f32, y1: f32, steps: u32) {
        let steps = steps.max(1);
        self.window.dispatch_event(WindowEvent::PointerPressed {
            position: LogicalPosition::new(x0, y0),
            button: PointerEventButton::Left,
        });
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            let pos = LogicalPosition::new(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t);
            self.window
                .dispatch_event(WindowEvent::PointerMoved { position: pos });
        }
        self.window.dispatch_event(WindowEvent::PointerReleased {
            position: LogicalPosition::new(x1, y1),
            button: PointerEventButton::Left,
        });
        slint::platform::update_timers_and_animations();
    }

    /// Force a redraw and capture the current window contents as packed RGBA8.
    pub fn capture_rgba8(&self) -> RgbaFrame {
        let size = self.window.size();
        let width = size.width;
        let height = size.height;
        let len = (width as usize).saturating_mul(height as usize);
        let mut rgba = vec![PremultipliedRgbaColor::default(); len];
        self.window.request_redraw();
        slint::platform::update_timers_and_animations();
        self.window.draw_if_needed(|renderer| {
            renderer.render(&mut rgba, width as usize);
        });
        let mut pixels = Vec::with_capacity(len * 4);
        for px in rgba {
            pixels.extend_from_slice(&[px.red, px.green, px.blue, px.alpha]);
        }
        RgbaFrame {
            width,
            height,
            pixels,
        }
    }

    /// Force a redraw and capture the current window contents as an 8-bit
    /// Rec.709 grayscale frame.
    pub fn capture_gray8(&self) -> GrayFrame {
        self.capture_rgba8().to_gray8()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn png_encoder_writes_valid_signature_chunks_and_crc() {
        let frame = GrayFrame {
            width: 4,
            height: 3,
            pixels: vec![0, 85, 170, 255, 17, 34, 51, 68, 200, 210, 220, 230],
        };
        let bytes = frame.encode_png().unwrap();
        assert_eq!(&bytes[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(&bytes[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes(bytes[16..20].try_into().unwrap()), 4);
        assert_eq!(u32::from_be_bytes(bytes[20..24].try_into().unwrap()), 3);
        assert_eq!(bytes[24], 8);
        assert_eq!(bytes[25], 0);
        assert!(bytes.windows(4).any(|w| w == b"IDAT"));
        assert_eq!(&bytes[bytes.len() - 8..bytes.len() - 4], b"IEND");
    }

    #[test]
    fn rgba_frame_converts_to_rec709_gray_and_exposes_sentinel_colors() {
        let rgba = RgbaFrame {
            width: 2,
            height: 1,
            pixels: vec![255, 0, 255, 255, 0, 255, 0, 255],
        };
        assert_eq!(rgba.pixel(0, 0), Some([255, 0, 255, 255]));
        assert_eq!(rgba.pixel(1, 0), Some([0, 255, 0, 255]));
        assert_eq!(rgba.pixel(2, 0), None);
        let gray = rgba.to_gray8();
        assert_eq!(gray.pixels, vec![73, 182]);
    }

    #[test]
    fn frame_stats_and_diff_detect_exact_changed_bounds() {
        let a = GrayFrame {
            width: 8,
            height: 8,
            pixels: vec![255; 64],
        };
        let mut b = a.clone();
        b.pixels[2 * 8 + 3] = 0;
        b.pixels[4 * 8 + 5] = 17;

        let stats = b.stats();
        assert_eq!(stats.min, 0);
        assert_eq!(stats.max, 255);
        assert_eq!(stats.dark_pixels, 2);
        assert!(stats.has_contrast);

        let diff = a.diff(&b).unwrap();
        assert_eq!(diff.changed_pixels, 2);
        assert_eq!(diff.max_abs_delta, 255);
        assert_eq!(diff.bounds, Some((3, 2, 3, 3)));
    }

    #[test]
    fn dual_device_profiles_cover_ksc_and_kpw6() {
        let profiles = HeadlessProfile::dual_device_profiles();
        assert_eq!(profiles[0].id, "ksc");
        assert!(profiles[0].is_scribe());
        assert_eq!((profiles[0].width, profiles[0].height), (930, 1240));
        assert_eq!(profiles[1].id, "kpw6");
        assert!(!profiles[1].is_scribe());
        assert_eq!((profiles[1].width, profiles[1].height), (632, 840));
    }

    #[test]
    fn harness_drains_event_loop_proxy_callbacks() {
        let harness = HeadlessHarness::install().expect("install harness");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = hits.clone();
        slint::invoke_from_event_loop(move || {
            hits_clone.fetch_add(1, Ordering::SeqCst);
        })
        .expect("enqueue callback");
        assert_eq!(harness.drain_events(16), 1);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }
}
