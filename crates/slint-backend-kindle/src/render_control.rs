//! Application-owned output transforms, independent of hardware inversion.

use std::fmt;
use std::ops::Range;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use slint::Rgb8Pixel;

use crate::gray_target::{Gray8Pixel, RetainedScene, ScenePixels};
use crate::refresh::PhysicalRect;

/// An immutable full-screen Gray8 reader frame presented directly into the
/// retained scene buffer without expanding to RGB8 or running Slint's renderer.
#[derive(Clone)]
pub struct DirectGrayFrame {
    pub pixels: Arc<dyn AsRef<[u8]> + Send + Sync>,
    pub width: u32,
    pub height: u32,
    pub paper: u8,
    pub generation: u64,
}

struct SharedGraySlice(Arc<[u8]>);

impl AsRef<[u8]> for SharedGraySlice {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl DirectGrayFrame {
    /// Zero-copy bridge from an offscreen [`kindle_hw::PreRenderedGrayFrame`]
    /// onto the direct EPDC grayscale fast path.
    pub fn from_prerendered(frame: &kindle_hw::PreRenderedGrayFrame, generation: u64) -> Self {
        Self {
            pixels: Arc::new(SharedGraySlice(frame.pixels.clone())),
            width: frame.spec.width,
            height: frame.spec.height,
            paper: frame.paper_gray,
            generation,
        }
    }

    /// Returns `true` iff every pixel in this direct frame is strictly `0x00`
    /// or `0xFF`, verifying it is safe for non-flashing binary DU updates.
    pub fn is_all_binary(&self) -> bool {
        kindle_hw::all_binary_bytes((*self.pixels).as_ref())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenderError {
    EventLoopTerminated,
}

impl fmt::Display for RenderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the Kindle event loop has terminated")
    }
}

impl std::error::Error for RenderError {}

/// Pre-allocated retained framebuffer scene carried from startup setup into the
/// event loop. When `prewarmed_render_rotation` is `Some((w, h, rot))`, Slint
/// has already rendered a complete off-screen baseline into `scene` at that
/// exact physical geometry and scanout rotation, allowing Frame #1 to reuse
/// unchanged static chrome via `RepaintBufferType::ReusedBuffer`.
pub(crate) struct PreallocatedScene {
    pub(crate) scene: RetainedScene,
    pub(crate) prewarmed_render_rotation: Option<(u32, u32, u32)>,
}

/// A producer for process-local rendering preferences, with no system writes.
/// Success acknowledges a request, not completion of a physical panel update.
#[derive(Clone)]
pub struct RenderHandle {
    pub(crate) dark_mode: Arc<AtomicBool>,
    pub(crate) direct_gray: Arc<Mutex<Option<DirectGrayFrame>>>,
    pub(crate) preallocated_scene: Arc<Mutex<Option<PreallocatedScene>>>,
    pub(crate) wake: Arc<OwnedFd>,
    pub(crate) quit: Arc<AtomicBool>,
    pub(crate) active_touch_fd_plus_one: Arc<AtomicI32>,
}

impl RenderHandle {
    /// Pre-allocate and prefault the retained scene buffer before entering the
    /// event loop so Frame #1 avoids 4 KiB zero-page minor faults during render.
    pub fn preallocate_scene(&self, pixel_count: usize, allow_gray8: bool) {
        if pixel_count == 0 || self.quit.load(Ordering::SeqCst) {
            return;
        }
        let mut slot = self
            .preallocated_scene
            .lock()
            .expect("preallocated scene lock poisoned");
        if slot
            .as_ref()
            .is_some_and(|entry| entry.scene.matches(pixel_count, allow_gray8))
        {
            return;
        }
        *slot = Some(PreallocatedScene {
            scene: RetainedScene::new_prefaulted(pixel_count, allow_gray8),
            prewarmed_render_rotation: None,
        });
    }

    /// Clear any pre-rendered baseline marker while retaining the allocated
    /// pixel buffer (used if direct-shelf startup falls back to a loading scene).
    pub fn invalidate_prewarmed_scene(&self) {
        let mut slot = self
            .preallocated_scene
            .lock()
            .expect("preallocated scene lock poisoned");
        if let Some(entry) = slot.as_mut() {
            entry.prewarmed_render_rotation = None;
        }
    }
    /// Invert the rendered grayscale output without changing canonical RGB pixels.
    /// The event loop rewrites and fully refreshes the panel on a mode transition.
    pub fn set_dark_mode(&self, enabled: bool) -> Result<(), RenderError> {
        if self.quit.load(Ordering::SeqCst) {
            return Err(RenderError::EventLoopTerminated);
        }
        if self.dark_mode.swap(enabled, Ordering::AcqRel) != enabled {
            crate::wakeup::poke(&self.wake);
        }
        Ok(())
    }

    /// Arm or clear a direct Gray8 reader frame. Clearing hands rendering back
    /// to Slint with a full repaint on the next turn.
    pub fn set_direct_gray_frame(
        &self,
        frame: Option<DirectGrayFrame>,
    ) -> Result<(), RenderError> {
        if self.quit.load(Ordering::SeqCst) {
            return Err(RenderError::EventLoopTerminated);
        }
        let mut slot = self.direct_gray.lock().expect("direct gray lock poisoned");
        let changed = match (&*slot, &frame) {
            (None, None) => false,
            (Some(prev), Some(next)) => prev.generation != next.generation,
            _ => true,
        };
        *slot = frame;
        drop(slot);
        if changed {
            crate::wakeup::poke(&self.wake);
        }
        Ok(())
    }

    /// Non-blocking `poll(0)` check for queued kernel touch events so optional
    /// background/post-frame maintenance can yield immediately to page turns.
    pub fn has_pending_touch(&self) -> bool {
        let encoded = self.active_touch_fd_plus_one.load(Ordering::Acquire);
        if encoded <= 0 {
            return false;
        }
        let mut pfd = libc::pollfd {
            fd: encoded - 1,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` points to one valid `pollfd` struct.
        let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
        rc > 0 && (pfd.revents & libc::POLLIN) != 0
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct GrayMode {
    pub(crate) dark_mode: bool,
    pub(crate) black_and_white: bool,
}

impl GrayMode {
    pub(crate) fn paper(self) -> u8 {
        self.grayscale(255)
    }

    pub(crate) fn pixel(self, pixel: Rgb8Pixel) -> u8 {
        let value = ((77 * u32::from(pixel.r) + 150 * u32::from(pixel.g) + 29 * u32::from(pixel.b))
            >> 8) as u8;
        self.grayscale(value)
    }

    #[inline]
    pub(crate) fn grayscale(self, value: u8) -> u8 {
        let mapped = if self.black_and_white {
            ((value as i8) >> 7) as u8
        } else {
            value
        };
        if self.dark_mode { !mapped } else { mapped }
    }

    #[inline]
    fn transform_gray_span(self, dst: &mut [u8], src: &[u8]) {
        match (self.dark_mode, self.black_and_white) {
            (false, false) => dst.copy_from_slice(src),
            (true, false) => {
                for (d, &v) in dst.iter_mut().zip(src) {
                    *d = !v;
                }
            }
            (false, true) => {
                for (d, &v) in dst.iter_mut().zip(src) {
                    *d = ((v as i8) >> 7) as u8;
                }
            }
            (true, true) => {
                for (d, &v) in dst.iter_mut().zip(src) {
                    *d = !(((v as i8) >> 7) as u8);
                }
            }
        }
    }

    #[inline]
    fn transform_gray_span_rev(self, dst: &mut [u8], src: &[u8]) {
        match (self.dark_mode, self.black_and_white) {
            (false, false) => {
                for (d, &v) in dst.iter_mut().zip(src.iter().rev()) {
                    *d = v;
                }
            }
            (true, false) => {
                for (d, &v) in dst.iter_mut().zip(src.iter().rev()) {
                    *d = !v;
                }
            }
            (false, true) => {
                for (d, &v) in dst.iter_mut().zip(src.iter().rev()) {
                    *d = ((v as i8) >> 7) as u8;
                }
            }
            (true, true) => {
                for (d, &v) in dst.iter_mut().zip(src.iter().rev()) {
                    *d = !(((v as i8) >> 7) as u8);
                }
            }
        }
    }
}

pub(crate) struct FrameWrite {
    pub(crate) region: Option<PhysicalRect>,
    pub(crate) mode_changed: bool,
}

/// Keeps only a scanline of transformed output. Slint retains canonical scene
/// pixels, so partial redraws and repeated full updates cannot double-invert it.
pub(crate) struct GrayRenderer {
    applied_mode: GrayMode,
    line: Vec<u8>,
}

impl GrayRenderer {
    pub(crate) fn new(width: usize, initial_mode: GrayMode) -> Self {
        Self {
            applied_mode: initial_mode,
            line: vec![0; width],
        }
    }

    pub(crate) fn mode(&self) -> GrayMode {
        self.applied_mode
    }

    #[cfg(test)]
    pub(crate) fn write_frame(
        &mut self,
        rgb: &[Rgb8Pixel],
        panel: (u32, u32),
        dirty: Option<PhysicalRect>,
        mode: GrayMode,
        write_line: impl FnMut(usize, Range<usize>, &[u8]),
    ) -> FrameWrite {
        self.write_scene_frame(ScenePixels::Rgb(rgb), panel, dirty, mode, write_line)
    }

    pub(crate) fn write_scene_frame(
        &mut self,
        scene: ScenePixels<'_>,
        panel: (u32, u32),
        dirty: Option<PhysicalRect>,
        mode: GrayMode,
        mut write_line: impl FnMut(usize, Range<usize>, &[u8]),
    ) -> FrameWrite {
        let mode_changed = mode != self.applied_mode;
        let region = if mode_changed {
            Some(PhysicalRect {
                x: 0,
                y: 0,
                width: panel.0,
                height: panel.1,
            })
        } else {
            dirty.and_then(|dirty| clip(dirty, panel))
        };
        if let Some(region) = region {
            let width = panel.0 as usize;
            let x = region.x as usize;
            let y = region.y as usize;
            let span = region.width as usize;
            let passthrough_gray = !mode.dark_mode && !mode.black_and_white;
            if !passthrough_gray || matches!(scene, ScenePixels::Rgb(_)) {
                self.line.resize(width, 0);
            }
            for row in y..y + region.height as usize {
                let start = row * width + x;
                match scene {
                    ScenePixels::Gray(gray) if passthrough_gray => {
                        write_line(
                            row,
                            x..x + span,
                            Gray8Pixel::as_u8_slice(&gray[start..start + span]),
                        );
                    }
                    ScenePixels::Gray(gray) => {
                        let output = &mut self.line[..span];
                        mode.transform_gray_span(
                            output,
                            Gray8Pixel::as_u8_slice(&gray[start..start + span]),
                        );
                        write_line(row, x..x + span, output);
                    }
                    ScenePixels::Rgb(rgb) => {
                        let output = &mut self.line[..span];
                        for (destination, source) in
                            output.iter_mut().zip(&rgb[start..start + span])
                        {
                            *destination = mode.pixel(*source);
                        }
                        write_line(row, x..x + span, output);
                    }
                }
            }
        }
        // The entire output is written before this mode can be treated as applied.
        self.applied_mode = mode;
        FrameWrite {
            region,
            mode_changed,
        }
    }

    /// Stream a centered 8-bit grayscale frame directly to `write_line` in a
    /// single pass without copying through the 4.6 MB intermediate `RetainedScene`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn write_direct_gray_frame(
        &mut self,
        src: &[u8],
        src_w: u32,
        src_h: u32,
        panel: (u32, u32),
        paper: u8,
        rotate_180: bool,
        mode: GrayMode,
        mut write_line: impl FnMut(usize, Range<usize>, &[u8]),
    ) -> Option<FrameWrite> {
        let (sw, sh, pw, ph) = (
            src_w as usize,
            src_h as usize,
            panel.0 as usize,
            panel.1 as usize,
        );
        if sw == 0 || sh == 0 || sw > pw || sh > ph || src.len() < sw * sh {
            return None;
        }
        let mode_changed = mode != self.applied_mode;
        let passthrough = !mode.dark_mode && !mode.black_and_white;
        let paper_out = mode.grayscale(paper);
        let x0 = (pw - sw) / 2;
        let y0 = (ph - sh) / 2;
        let right_margin = pw - x0 - sw;

        if passthrough && !rotate_180 {
            if y0 > 0 || y0 + sh < ph || x0 > 0 || right_margin > 0 {
                self.line.resize(pw, paper_out);
                self.line[..pw].fill(paper_out);
            }
            for row in 0..y0 {
                write_line(row, 0..pw, &self.line[..pw]);
            }
            for row in 0..sh {
                let dst_y = y0 + row;
                let src_row = &src[row * sw..(row + 1) * sw];
                if x0 > 0 {
                    write_line(dst_y, 0..x0, &self.line[..x0]);
                }
                write_line(dst_y, x0..x0 + sw, src_row);
                if right_margin > 0 {
                    write_line(dst_y, x0 + sw..pw, &self.line[..right_margin]);
                }
            }
            for row in y0 + sh..ph {
                write_line(row, 0..pw, &self.line[..pw]);
            }
        } else {
            self.line.resize(pw, paper_out);
            let paper_top_end = if !rotate_180 { y0 } else { ph - y0 - sh };
            let paper_bottom_start = if !rotate_180 { y0 + sh } else { ph - y0 };
            if paper_top_end > 0 || paper_bottom_start < ph {
                self.line[..pw].fill(paper_out);
                for row in 0..paper_top_end {
                    write_line(row, 0..pw, &self.line[..pw]);
                }
                for row in paper_bottom_start..ph {
                    write_line(row, 0..pw, &self.line[..pw]);
                }
            }
            let left_pad = if !rotate_180 { x0 } else { right_margin };
            let right_start = left_pad + sw;
            for row in 0..sh {
                let dst_y = if !rotate_180 {
                    y0 + row
                } else {
                    ph - 1 - (y0 + row)
                };
                if left_pad > 0 {
                    self.line[..left_pad].fill(paper_out);
                }
                let src_row = &src[row * sw..(row + 1) * sw];
                let dst_span = &mut self.line[left_pad..right_start];
                if !rotate_180 {
                    mode.transform_gray_span(dst_span, src_row);
                } else {
                    mode.transform_gray_span_rev(dst_span, src_row);
                }
                if right_start < pw {
                    self.line[right_start..pw].fill(paper_out);
                }
                write_line(dst_y, 0..pw, &self.line[..pw]);
            }
        }

        self.applied_mode = mode;
        Some(FrameWrite {
            region: Some(PhysicalRect {
                x: 0,
                y: 0,
                width: panel.0,
                height: panel.1,
            }),
            mode_changed,
        })
    }
}

fn clip(rect: PhysicalRect, panel: (u32, u32)) -> Option<PhysicalRect> {
    let x = i64::from(rect.x).clamp(0, i64::from(panel.0));
    let y = i64::from(rect.y).clamp(0, i64::from(panel.1));
    let right = (i64::from(rect.x) + i64::from(rect.width)).clamp(0, i64::from(panel.0));
    let bottom = (i64::from(rect.y) + i64::from(rect.height)).clamp(0, i64::from(panel.1));
    if right <= x || bottom <= y {
        return None;
    }
    Some(PhysicalRect {
        x: x as i32,
        y: y as i32,
        width: (right - x) as u32,
        height: (bottom - y) as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gray_target::Gray8Pixel;
    use slint::platform::software_renderer::TargetPixel;

    fn gray(value: u8) -> Rgb8Pixel {
        Rgb8Pixel {
            r: value,
            g: value,
            b: value,
        }
    }

    struct Panel {
        width: usize,
        height: usize,
        stride: usize,
        bytes: Vec<u8>,
    }

    impl Panel {
        fn new(width: usize, height: usize) -> Self {
            let stride = width + 3;
            Self {
                width,
                height,
                stride,
                bytes: vec![0x31; stride * height],
            }
        }

        fn draw(
            &mut self,
            renderer: &mut GrayRenderer,
            rgb: &[Rgb8Pixel],
            dirty: Option<PhysicalRect>,
            mode: GrayMode,
        ) -> FrameWrite {
            renderer.write_frame(
                rgb,
                (self.width as u32, self.height as u32),
                dirty,
                mode,
                |row, columns, pixels| {
                    let start = row * self.stride + columns.start;
                    self.bytes[start..start + pixels.len()].copy_from_slice(pixels);
                },
            )
        }

        fn visible(&self) -> Vec<u8> {
            self.bytes
                .chunks_exact(self.stride)
                .flat_map(|row| row[..self.width].iter().copied())
                .collect()
        }

        fn assert_padding_untouched(&self) {
            for row in self.bytes.chunks_exact(self.stride) {
                assert_eq!(&row[self.width..], &[0x31; 3]);
            }
        }
    }

    fn full(width: u32, height: u32) -> Option<PhysicalRect> {
        Some(PhysicalRect {
            x: 0,
            y: 0,
            width,
            height,
        })
    }

    #[test]
    fn text_antialiasing_and_color_image_pixels_invert_exactly_once() {
        let rgb = [
            gray(255),
            gray(0),
            gray(127),
            gray(128),
            Rgb8Pixel { r: 255, g: 0, b: 0 },
            Rgb8Pixel { r: 0, g: 255, b: 0 },
            Rgb8Pixel { r: 0, g: 0, b: 255 },
        ];
        let original = rgb;
        let mut panel = Panel::new(7, 1);
        let light = GrayMode::default();
        let dark = GrayMode {
            dark_mode: true,
            ..light
        };
        let mut renderer = GrayRenderer::new(7, light);
        panel.draw(&mut renderer, &rgb, full(7, 1), light);
        assert_eq!(panel.visible(), [255, 0, 127, 128, 76, 149, 28]);
        panel.draw(&mut renderer, &rgb, None, dark);
        assert_eq!(panel.visible(), [0, 255, 128, 127, 179, 106, 227]);
        panel.draw(&mut renderer, &rgb, full(7, 1), dark);
        assert_eq!(panel.visible(), [0, 255, 128, 127, 179, 106, 227]);
        assert_eq!(rgb, original, "Canonical RGB pixels must remain unchanged");
        panel.assert_padding_untouched();
    }

    #[test]
    fn transitions_rewrite_every_pixel_and_partial_pages_and_popups_keep_the_mode() {
        let light = GrayMode::default();
        let dark = GrayMode {
            dark_mode: true,
            ..light
        };
        let mut renderer = GrayRenderer::new(3, light);
        let mut panel = Panel::new(3, 2);
        let mut rgb = [
            gray(255),
            gray(0),
            gray(128),
            gray(70),
            gray(255),
            gray(200),
        ];
        panel.draw(&mut renderer, &rgb, full(3, 2), light);
        assert_eq!(panel.visible(), [255, 0, 128, 70, 255, 200]);

        let one_pixel = Some(PhysicalRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        });
        let transition = panel.draw(&mut renderer, &rgb, one_pixel, dark);
        assert_eq!(transition.region, full(3, 2));
        assert!(transition.mode_changed);
        assert_eq!(panel.visible(), [0, 255, 127, 185, 0, 55]);

        rgb[0] = gray(0);
        let popup = panel.draw(&mut renderer, &rgb, one_pixel, dark);
        assert_eq!(popup.region, one_pixel);
        assert!(!popup.mode_changed);
        assert_eq!(panel.visible(), [255, 255, 127, 185, 0, 55]);
        panel.draw(&mut renderer, &rgb, full(3, 2), dark);
        assert_eq!(panel.visible(), [255, 255, 127, 185, 0, 55]);

        rgb = [
            gray(10),
            gray(240),
            gray(90),
            gray(30),
            gray(250),
            gray(110),
        ];
        panel.draw(&mut renderer, &rgb, full(3, 2), dark);
        assert_eq!(panel.visible(), [245, 15, 165, 225, 5, 145]);
        let transition = panel.draw(&mut renderer, &rgb, None, light);
        assert_eq!(transition.region, full(3, 2));
        assert_eq!(panel.visible(), [10, 240, 90, 30, 250, 110]);
        assert!(
            panel
                .draw(&mut renderer, &rgb, None, light)
                .region
                .is_none()
        );
        panel.assert_padding_untouched();
    }

    #[test]
    fn bilevel_threshold_is_applied_before_inversion_and_round_trips_cleanly() {
        let rgb = [gray(0), gray(127), gray(128), gray(255)];
        let light = GrayMode {
            black_and_white: true,
            dark_mode: false,
        };
        let dark = GrayMode {
            dark_mode: true,
            ..light
        };
        let mut renderer = GrayRenderer::new(4, light);
        let mut panel = Panel::new(4, 1);
        panel.draw(&mut renderer, &rgb, full(4, 1), light);
        assert_eq!(panel.visible(), [0, 0, 255, 255]);
        panel.draw(&mut renderer, &rgb, None, dark);
        assert_eq!(panel.visible(), [255, 255, 0, 0]);
        panel.draw(&mut renderer, &rgb, None, light);
        assert_eq!(panel.visible(), [0, 0, 255, 255]);
    }

    #[test]
    fn gray_scene_and_rgb_wrapper_match_across_modes_and_clipped_dirty_regions() {
        let width = 17;
        let height = 19;
        let rgb: Vec<_> = (0..width * height)
            .map(|index| gray((index % 256) as u8))
            .collect();
        let gray: Vec<_> = rgb
            .iter()
            .map(|pixel| Gray8Pixel::from_rgb(pixel.r, pixel.g, pixel.b))
            .collect();
        let original_gray = gray.clone();
        let mut reference_panel = Panel::new(width, height);
        let mut candidate_panel = Panel::new(width, height);
        let mut reference_renderer = GrayRenderer::new(width, GrayMode::default());
        let mut candidate_renderer = GrayRenderer::new(width, GrayMode::default());

        let regions = [
            full(width as u32, height as u32),
            None,
            Some(PhysicalRect {
                x: -3,
                y: -2,
                width: 9,
                height: 7,
            }),
            Some(PhysicalRect {
                x: 15,
                y: 17,
                width: 8,
                height: 9,
            }),
            Some(PhysicalRect {
                x: 40,
                y: 40,
                width: 4,
                height: 4,
            }),
        ];
        for black_and_white in [false, true, false] {
            for dark_mode in [false, true, false] {
                let mode = GrayMode {
                    dark_mode,
                    black_and_white,
                };
                for dirty in regions {
                    let reference =
                        reference_panel.draw(&mut reference_renderer, &rgb, dirty, mode);
                    let candidate = candidate_renderer.write_scene_frame(
                        ScenePixels::Gray(&gray),
                        (width as u32, height as u32),
                        dirty,
                        mode,
                        |row, columns, pixels| {
                            let start = row * candidate_panel.stride + columns.start;
                            candidate_panel.bytes[start..start + pixels.len()]
                                .copy_from_slice(pixels);
                        },
                    );
                    assert_eq!(reference.region, candidate.region);
                    assert_eq!(reference.mode_changed, candidate.mode_changed);
                    assert_eq!(reference_panel.bytes, candidate_panel.bytes);
                }
            }
        }
        assert_eq!(gray, original_gray);
        candidate_panel.assert_padding_untouched();
    }

    #[test]
    fn render_requests_wake_the_loop_and_latest_state_controls_actual_pixels() {
        let wakeup = crate::wakeup::make_wakeup().unwrap();
        let handle = RenderHandle {
            dark_mode: Arc::new(AtomicBool::new(false)),
            direct_gray: Arc::new(Mutex::new(None)),
            preallocated_scene: Arc::new(Mutex::new(None)),
            wake: wakeup.write.clone(),
            quit: Arc::new(AtomicBool::new(false)),
            active_touch_fd_plus_one: Arc::new(AtomicI32::new(0)),
        };
        handle.set_dark_mode(true).unwrap();
        handle.set_dark_mode(false).unwrap();
        handle.set_dark_mode(true).unwrap();
        let mut descriptor = libc::pollfd {
            fd: std::os::fd::AsRawFd::as_raw_fd(&*wakeup.read),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: descriptor points to one valid pollfd for the call.
        assert_eq!(unsafe { libc::poll(&mut descriptor, 1, 0) }, 1);
        assert_ne!(descriptor.revents & libc::POLLIN, 0);

        let mut renderer = GrayRenderer::new(2, GrayMode::default());
        let mut panel = Panel::new(2, 1);
        let rgb = [gray(255), gray(20)];
        let mode = GrayMode {
            dark_mode: handle.dark_mode.load(Ordering::Acquire),
            black_and_white: false,
        };
        panel.draw(&mut renderer, &rgb, None, mode);
        assert_eq!(panel.visible(), [0, 235]);
        handle.quit.store(true, Ordering::SeqCst);
        assert_eq!(
            handle.set_dark_mode(false),
            Err(RenderError::EventLoopTerminated)
        );
        panel.draw(&mut renderer, &rgb, full(2, 1), mode);
        assert_eq!(panel.visible(), [0, 235]);
    }

    #[test]
    fn direct_gray_frame_matches_retained_scene_across_modes_margins_and_rotation() {
        for (sw, sh, pw, ph, paper) in [
            (6u32, 5u32, 6u32, 5u32, 0xffu8),
            (3, 4, 7, 6, 0xff),
            (4, 2, 7, 5, 0x11),
        ] {
            let src: Vec<u8> = (0..(sw * sh) as usize)
                .map(|i| ((i * 37 + 13) % 256) as u8)
                .collect();
            for rotate_180 in [false, true] {
                for dark_mode in [false, true] {
                    for black_and_white in [false, true] {
                        let mode = GrayMode {
                            dark_mode,
                            black_and_white,
                        };
                        let mut ref_scene = RetainedScene::new((pw * ph) as usize, true);
                        assert!(ref_scene.write_direct_gray(
                            &src, sw, sh, pw, ph, paper, rotate_180
                        ));
                        let mut ref_panel = Panel::new(pw as usize, ph as usize);
                        let mut ref_renderer = GrayRenderer::new(pw as usize, GrayMode::default());
                        let ref_out = ref_renderer.write_scene_frame(
                            ref_scene.pixels(),
                            (pw, ph),
                            full(pw, ph),
                            mode,
                            |row, columns, pixels| {
                                let start = row * ref_panel.stride + columns.start;
                                ref_panel.bytes[start..start + pixels.len()]
                                    .copy_from_slice(pixels);
                            },
                        );

                        let mut cand_panel = Panel::new(pw as usize, ph as usize);
                        let mut cand_renderer = GrayRenderer::new(pw as usize, GrayMode::default());
                        let cand_out = cand_renderer
                            .write_direct_gray_frame(
                                &src,
                                sw,
                                sh,
                                (pw, ph),
                                paper,
                                rotate_180,
                                mode,
                                |row, columns, pixels| {
                                    let start = row * cand_panel.stride + columns.start;
                                    cand_panel.bytes[start..start + pixels.len()]
                                        .copy_from_slice(pixels);
                                },
                            )
                            .unwrap();

                        assert_eq!(ref_out.region, cand_out.region);
                        assert_eq!(ref_out.mode_changed, cand_out.mode_changed);
                        assert_eq!(ref_panel.bytes, cand_panel.bytes);
                        cand_panel.assert_padding_untouched();
                    }
                }
            }
        }
    }

    #[test]
    fn branchless_gray_mode_transforms_match_reference_for_every_u8_value() {
        let input: Vec<u8> = (0u8..=255).collect();
        for dark_mode in [false, true] {
            for black_and_white in [false, true] {
                let mode = GrayMode {
                    dark_mode,
                    black_and_white,
                };
                let expected: Vec<u8> = input
                    .iter()
                    .map(|&v| {
                        let bw = if black_and_white {
                            if v < 128 { 0 } else { 255 }
                        } else {
                            v
                        };
                        if dark_mode { 255 - bw } else { bw }
                    })
                    .collect();
                let scalar: Vec<u8> = input.iter().map(|&v| mode.grayscale(v)).collect();
                let mut forward = vec![0u8; 256];
                mode.transform_gray_span(&mut forward, &input);
                let mut reversed = vec![0u8; 256];
                mode.transform_gray_span_rev(&mut reversed, &input);
                let expected_rev: Vec<u8> = expected.iter().copied().rev().collect();
                assert_eq!(scalar, expected);
                assert_eq!(forward, expected);
                assert_eq!(reversed, expected_rev);
            }
        }
    }
}
