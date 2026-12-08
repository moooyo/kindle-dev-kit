//! Application-owned output transforms, independent of hardware inversion.

use std::fmt;
use std::ops::Range;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use slint::Rgb8Pixel;

use crate::dithering::{DitheringHandle, RawImageRegion};
use crate::gray_target::{Gray8Pixel, RetainedScene, ScenePixels};
use crate::lifecycle::LifecycleHandle;
use crate::managed_sleep::ManagedSleepState;
use crate::refresh::PhysicalRect;
use kindle_hw::epdc::{FrameRenderSpec, PreRenderedGrayFrame};
use kindle_hw::epdc::night_mode::NightModeConfig;

/// Alias preserving BiliComics' direct-reader handle name.
pub type DirectReaderFrameHandle = RenderHandle;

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

impl DirectGrayFrame {
    /// Zero-copy bridge from an offscreen [`kindle_hw::PreRenderedGrayFrame`]
    /// onto the direct EPDC grayscale fast path.
    pub fn from_prerendered(frame: &kindle_hw::PreRenderedGrayFrame, generation: u64) -> Self {
        Self {
            pixels: frame.pixels.clone(),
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
    pub(crate) night_mode_config: Arc<Mutex<NightModeConfig>>,
    pub(crate) direct_gray: Arc<Mutex<Option<DirectGrayFrame>>>,
    pub(crate) prerendered_frame: Arc<Mutex<Option<Arc<PreRenderedGrayFrame>>>>,
    pub(crate) current_frame_spec: Arc<Mutex<Option<FrameRenderSpec>>>,
    pub(crate) preallocated_scene: Arc<Mutex<Option<PreallocatedScene>>>,
    pub(crate) dithering: DitheringHandle,
    pub(crate) lifecycle: LifecycleHandle,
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

    /// Configure hardware vs software night mode strategy (WeRead contract).
    pub fn configure_night_mode(&self, config: NightModeConfig) -> Result<(), RenderError> {
        if self.quit.load(Ordering::SeqCst) {
            return Err(RenderError::EventLoopTerminated);
        }
        if let Ok(mut slot) = self.night_mode_config.lock() {
            *slot = config;
        }
        crate::wakeup::poke(&self.wake);
        Ok(())
    }

    /// Enable or disable night mode according to the configured [`NightModeConfig`].
    pub fn set_night_mode(&self, enabled: bool) -> Result<(), RenderError> {
        self.set_dark_mode(enabled)
    }

    /// Last observed native `/dev/fb0` Y8INV polarity, if known.
    pub fn native_output_inverted(&self) -> Option<bool> {
        self.lifecycle.state.native_output_inverted()
    }

    /// Return the active framebuffer geometry & pixel-mode spec once the event
    /// loop has opened `/dev/fb0` (used by offscreen pre-renderers).
    pub fn current_frame_spec(&self) -> Option<FrameRenderSpec> {
        self.current_frame_spec.lock().ok().and_then(|slot| *slot)
    }

    /// Queue a one-shot pre-rendered grayscale frame (WeRead Route B fast turn).
    /// The event loop verifies `frame.spec == current_frame_spec()` before
    /// blitting directly to `/dev/fb0` and notifies `on_fast_frame_presented`.
    pub fn queue_prerendered_frame(
        &self,
        frame: Arc<PreRenderedGrayFrame>,
    ) -> Result<(), RenderError> {
        if self.quit.load(Ordering::SeqCst) {
            return Err(RenderError::EventLoopTerminated);
        }
        if let Ok(mut slot) = self.prerendered_frame.lock() {
            *slot = Some(frame);
        }
        crate::wakeup::poke(&self.wake);
        Ok(())
    }

    /// Convenience alias for [`Self::set_direct_gray_frame`] matching
    /// BiliComics' `DirectReaderFrameHandle::set`.
    pub fn set(&self, frame: Option<DirectGrayFrame>) {
        let _ = self.set_direct_gray_frame(frame);
    }

    pub fn hardware_y4_available(&self) -> bool {
        self.dithering.hardware_y4_available()
    }

    /// Stage explicit raw image regions for hardware Y4 dithering on the next frame.
    pub fn set_hardware_y4_for_frame(
        &self,
        regions: Vec<RawImageRegion>,
    ) -> Result<(), RenderError> {
        if self.quit.load(Ordering::SeqCst) {
            return Err(RenderError::EventLoopTerminated);
        }
        self.dithering.set_raw_regions(regions);
        Ok(())
    }

    /// Request process-resident managed suspend (`true`) or resume (`false`).
    pub fn set_managed_sleep(&self, sleeping: bool) -> Result<(), RenderError> {
        if self.quit.load(Ordering::SeqCst) {
            return Err(RenderError::EventLoopTerminated);
        }
        let result = if sleeping {
            self.lifecycle.begin_pause()
        } else {
            self.lifecycle.resume()
        };
        result.map_err(|_| RenderError::EventLoopTerminated)
    }

    /// Observe current managed sleep state derived from [`LifecycleState`].
    pub fn managed_sleep_state(&self) -> ManagedSleepState {
        ManagedSleepState::from_lifecycle(&self.lifecycle.state, self.quit.load(Ordering::SeqCst))
    }

    /// Request a checked sleep-screen frame and completion receipt via the
    /// shared lifecycle controller.
    pub fn request_sleep_presentation(&self) -> Result<u64, RenderError> {
        self.lifecycle
            .request_sleep_presentation()
            .map_err(|_| RenderError::EventLoopTerminated)
    }

    /// Check whether a previously requested sleep-screen presentation completed.
    pub fn sleep_presentation_completed(&self, token: u64) -> Result<bool, RenderError> {
        self.lifecycle
            .sleep_presentation_completed(token)
            .map_err(|_| RenderError::EventLoopTerminated)
    }

    /// Cancel any unfinished sleep-screen presentation token.
    pub fn cancel_pending_sleep_presentation(&self) -> Result<(), RenderError> {
        self.lifecycle
            .cancel_sleep_presentation()
            .map_err(|_| RenderError::EventLoopTerminated)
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

    #[cfg(test)]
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
    pub(crate) fn transform_gray_span(self, dst: &mut [u8], src: &[u8]) {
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
    pub(crate) fn transform_gray_span_in_place(self, dst: &mut [u8]) {
        match (self.dark_mode, self.black_and_white) {
            (false, false) => {}
            (true, false) => {
                for d in dst {
                    *d = !*d;
                }
            }
            (false, true) => {
                for d in dst {
                    *d = ((*d as i8) >> 7) as u8;
                }
            }
            (true, true) => {
                for d in dst {
                    *d = !(((*d as i8) >> 7) as u8);
                }
            }
        }
    }

    /// Vectorizable 16-lane Rec.601 RGB8-to-Gray8 conversion matching
    /// `GrayMode::pixel` bit-for-bit (`(77*R + 150*G + 29*B) >> 8`), with
    /// branchless hoisted `(dark_mode, black_and_white)` dispatch.
    ///
    /// Note: `77*255 + 150*255 + 29*255 = 65280 <= u16::MAX`, so 16-bit lane
    /// arithmetic is exact and enables 8-wide/16-wide SIMD auto-vectorization.
    #[inline]
    pub(crate) fn transform_rgb_span(self, dst: &mut [u8], src: &[Rgb8Pixel]) {
        debug_assert_eq!(dst.len(), src.len());
        let mut dst_chunks = dst.chunks_exact_mut(16);
        let mut src_chunks = src.chunks_exact(16);
        match (self.dark_mode, self.black_and_white) {
            (false, false) => {
                for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                    for i in 0..16 {
                        let p = sc[i];
                        dc[i] = ((77u16 * u16::from(p.r)
                            + 150u16 * u16::from(p.g)
                            + 29u16 * u16::from(p.b))
                            >> 8) as u8;
                    }
                }
                for (d, p) in dst_chunks.into_remainder().iter_mut().zip(src_chunks.remainder()) {
                    *d = ((77u16 * u16::from(p.r)
                        + 150u16 * u16::from(p.g)
                        + 29u16 * u16::from(p.b))
                        >> 8) as u8;
                }
            }
            (true, false) => {
                for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                    for i in 0..16 {
                        let p = sc[i];
                        let luma = ((77u16 * u16::from(p.r)
                            + 150u16 * u16::from(p.g)
                            + 29u16 * u16::from(p.b))
                            >> 8) as u8;
                        dc[i] = !luma;
                    }
                }
                for (d, p) in dst_chunks.into_remainder().iter_mut().zip(src_chunks.remainder()) {
                    let luma = ((77u16 * u16::from(p.r)
                        + 150u16 * u16::from(p.g)
                        + 29u16 * u16::from(p.b))
                        >> 8) as u8;
                    *d = !luma;
                }
            }
            (false, true) => {
                for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                    for i in 0..16 {
                        let p = sc[i];
                        let luma = ((77u16 * u16::from(p.r)
                            + 150u16 * u16::from(p.g)
                            + 29u16 * u16::from(p.b))
                            >> 8) as u8;
                        dc[i] = ((luma as i8) >> 7) as u8;
                    }
                }
                for (d, p) in dst_chunks.into_remainder().iter_mut().zip(src_chunks.remainder()) {
                    let luma = ((77u16 * u16::from(p.r)
                        + 150u16 * u16::from(p.g)
                        + 29u16 * u16::from(p.b))
                        >> 8) as u8;
                    *d = ((luma as i8) >> 7) as u8;
                }
            }
            (true, true) => {
                for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                    for i in 0..16 {
                        let p = sc[i];
                        let luma = ((77u16 * u16::from(p.r)
                            + 150u16 * u16::from(p.g)
                            + 29u16 * u16::from(p.b))
                            >> 8) as u8;
                        dc[i] = !(((luma as i8) >> 7) as u8);
                    }
                }
                for (d, p) in dst_chunks.into_remainder().iter_mut().zip(src_chunks.remainder()) {
                    let luma = ((77u16 * u16::from(p.r)
                        + 150u16 * u16::from(p.g)
                        + 29u16 * u16::from(p.b))
                        >> 8) as u8;
                    *d = !(((luma as i8) >> 7) as u8);
                }
            }
        }
    }

    #[inline]
    pub(crate) fn transform_gray_span_rev(self, dst: &mut [u8], src: &[u8]) {
        debug_assert_eq!(dst.len(), src.len());
        let mut dst_chunks = dst.chunks_exact_mut(16);
        let mut src_chunks = src.rchunks_exact(16);
        match (self.dark_mode, self.black_and_white) {
            (false, false) => {
                for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                    for i in 0..16 {
                        dc[i] = sc[15 - i];
                    }
                }
                for (d, &s) in dst_chunks
                    .into_remainder()
                    .iter_mut()
                    .zip(src_chunks.remainder().iter().rev())
                {
                    *d = s;
                }
            }
            (true, false) => {
                for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                    for i in 0..16 {
                        dc[i] = !sc[15 - i];
                    }
                }
                for (d, &s) in dst_chunks
                    .into_remainder()
                    .iter_mut()
                    .zip(src_chunks.remainder().iter().rev())
                {
                    *d = !s;
                }
            }
            (false, true) => {
                for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                    for i in 0..16 {
                        dc[i] = ((sc[15 - i] as i8) >> 7) as u8;
                    }
                }
                for (d, &s) in dst_chunks
                    .into_remainder()
                    .iter_mut()
                    .zip(src_chunks.remainder().iter().rev())
                {
                    *d = ((s as i8) >> 7) as u8;
                }
            }
            (true, true) => {
                for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                    for i in 0..16 {
                        dc[i] = !(((sc[15 - i] as i8) >> 7) as u8);
                    }
                }
                for (d, &s) in dst_chunks
                    .into_remainder()
                    .iter_mut()
                    .zip(src_chunks.remainder().iter().rev())
                {
                    *d = !(((s as i8) >> 7) as u8);
                }
            }
        }
    }

    /// Transform `src` into `dst` while simultaneously verifying in-register
    /// that every output byte is strictly binary (`0x00` or `0xFF`), avoiding a
    /// second cold-DRAM pass over a 4.6 MiB framebuffer for non-flashing DU.
    #[inline]
    fn transform_gray_span_checked(self, dst: &mut [u8], src: &[u8]) -> bool {
        if self.black_and_white {
            self.transform_gray_span(dst, src);
            return true;
        }
        let mut acc = [0u8; 16];
        let mut dst_chunks = dst.chunks_exact_mut(16);
        let mut src_chunks = src.chunks_exact(16);
        if self.dark_mode {
            for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                for i in 0..16 {
                    let v = !sc[i];
                    dc[i] = v;
                    acc[i] |= v.wrapping_add(1) & 0xFE;
                }
            }
            let mut rem_non_bin = 0u8;
            for (d, &s) in dst_chunks
                .into_remainder()
                .iter_mut()
                .zip(src_chunks.remainder())
            {
                let v = !s;
                *d = v;
                rem_non_bin |= v.wrapping_add(1) & 0xFE;
            }
            u128::from_ne_bytes(acc) == 0 && rem_non_bin == 0
        } else {
            for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                for i in 0..16 {
                    let v = sc[i];
                    dc[i] = v;
                    acc[i] |= v.wrapping_add(1) & 0xFE;
                }
            }
            let mut rem_non_bin = 0u8;
            for (d, &s) in dst_chunks
                .into_remainder()
                .iter_mut()
                .zip(src_chunks.remainder())
            {
                *d = s;
                rem_non_bin |= s.wrapping_add(1) & 0xFE;
            }
            u128::from_ne_bytes(acc) == 0 && rem_non_bin == 0
        }
    }

    #[inline]
    fn transform_gray_span_rev_checked(self, dst: &mut [u8], src: &[u8]) -> bool {
        if self.black_and_white {
            self.transform_gray_span_rev(dst, src);
            return true;
        }
        let mut acc = [0u8; 16];
        let mut dst_chunks = dst.chunks_exact_mut(16);
        let mut src_chunks = src.rchunks_exact(16);
        if self.dark_mode {
            for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                for i in 0..16 {
                    let v = !sc[15 - i];
                    dc[i] = v;
                    acc[i] |= v.wrapping_add(1) & 0xFE;
                }
            }
            let mut rem_non_bin = 0u8;
            for (d, &s) in dst_chunks
                .into_remainder()
                .iter_mut()
                .zip(src_chunks.remainder().iter().rev())
            {
                let v = !s;
                *d = v;
                rem_non_bin |= v.wrapping_add(1) & 0xFE;
            }
            u128::from_ne_bytes(acc) == 0 && rem_non_bin == 0
        } else {
            for (dc, sc) in (&mut dst_chunks).zip(&mut src_chunks) {
                for i in 0..16 {
                    let v = sc[15 - i];
                    dc[i] = v;
                    acc[i] |= v.wrapping_add(1) & 0xFE;
                }
            }
            let mut rem_non_bin = 0u8;
            for (d, &s) in dst_chunks
                .into_remainder()
                .iter_mut()
                .zip(src_chunks.remainder().iter().rev())
            {
                *d = s;
                rem_non_bin |= s.wrapping_add(1) & 0xFE;
            }
            u128::from_ne_bytes(acc) == 0 && rem_non_bin == 0
        }
    }
}

pub(crate) struct FrameWrite {
    pub(crate) region: Option<PhysicalRect>,
    pub(crate) mode_changed: bool,
    /// When `Some`, records whether every written output pixel was strictly
    /// binary (`0x00` or `0xFF`) during the fused framebuffer write pass.
    pub(crate) output_all_binary: Option<bool>,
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
                        mode.transform_rgb_span(output, &rgb[start..start + span]);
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
            output_all_binary: mode.black_and_white.then_some(true),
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
            if paper_top_end > 0 {
                self.line[..pw].fill(paper_out);
                for row in 0..paper_top_end {
                    write_line(row, 0..pw, &self.line[..pw]);
                }
            }
            let left_pad = if !rotate_180 { x0 } else { right_margin };
            let right_start = left_pad + sw;
            if left_pad > 0 {
                self.line[..left_pad].fill(paper_out);
            }
            if right_start < pw {
                self.line[right_start..pw].fill(paper_out);
            }
            for row_offset in 0..sh {
                let dst_y = paper_top_end + row_offset;
                let src_row_idx = if !rotate_180 {
                    row_offset
                } else {
                    sh - 1 - row_offset
                };
                let src_row = &src[src_row_idx * sw..(src_row_idx + 1) * sw];
                let dst_span = &mut self.line[left_pad..right_start];
                if !rotate_180 {
                    mode.transform_gray_span(dst_span, src_row);
                } else {
                    mode.transform_gray_span_rev(dst_span, src_row);
                }
                write_line(dst_y, 0..pw, &self.line[..pw]);
            }
            if paper_bottom_start < ph {
                self.line[..pw].fill(paper_out);
                for row in paper_bottom_start..ph {
                    write_line(row, 0..pw, &self.line[..pw]);
                }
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
            output_all_binary: mode.black_and_white.then_some(true),
        })
    }

    /// Single-pass fused direct write into a native 8-bit framebuffer mapping,
    /// combining `mode.dark_mode` with hardware `Y8INV` polarity so `dark_mode`
    /// on an inverted panel copies directly without double inversion or an
    /// intermediate scanline buffer. When `check_binary` is `true`, also
    /// verifies in-register whether every written pixel is strictly `0x00` or
    /// `0xFF`, eliminating a second cold-DRAM pass before non-flashing DU.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn write_direct_gray_frame_native(
        &mut self,
        src: &[u8],
        src_w: u32,
        src_h: u32,
        panel: (u32, u32),
        paper: u8,
        rotate_180: bool,
        mode: GrayMode,
        fb: &mut [u8],
        stride: usize,
        fb_inverted_gray8: bool,
        check_binary: bool,
    ) -> Option<FrameWrite> {
        let (sw, sh, pw, ph) = (
            src_w as usize,
            src_h as usize,
            panel.0 as usize,
            panel.1 as usize,
        );
        if sw == 0
            || sh == 0
            || sw > pw
            || sh > ph
            || stride < pw
            || src.len() < sw * sh
            || fb.len() < stride * ph
        {
            return None;
        }
        let mode_changed = mode != self.applied_mode;
        let effective = GrayMode {
            dark_mode: mode.dark_mode ^ fb_inverted_gray8,
            black_and_white: mode.black_and_white,
        };
        let paper_native = effective.grayscale(paper);
        let x0 = (pw - sw) / 2;
        let y0 = (ph - sh) / 2;
        let right_margin = pw - x0 - sw;

        let top_end = if !rotate_180 { y0 } else { ph - y0 - sh };
        let bottom_start = if !rotate_180 { y0 + sh } else { ph - y0 };
        let left_pad = if !rotate_180 { x0 } else { right_margin };
        let right_start = left_pad + sw;
        let has_margins = top_end > 0 || bottom_start < ph || left_pad > 0 || right_start < pw;
        let mut tracked_binary = if effective.black_and_white {
            Some(true)
        } else if check_binary {
            Some(!has_margins || (paper_native.wrapping_add(1) & 0xFE) == 0)
        } else {
            None
        };
        // Emit rows in strictly ascending destination order (`0..ph`) so ARM
        // write-combining buffers coalesce contiguous forward writes to /dev/fb0.
        for row in 0..top_end {
            let off = row * stride;
            fb[off..off + pw].fill(paper_native);
        }
        for row_offset in 0..sh {
            let dst_y = top_end + row_offset;
            let src_row_idx = if !rotate_180 {
                row_offset
            } else {
                sh - 1 - row_offset
            };
            let dst_row = &mut fb[dst_y * stride..dst_y * stride + pw];
            let src_row = &src[src_row_idx * sw..(src_row_idx + 1) * sw];
            if left_pad > 0 {
                dst_row[..left_pad].fill(paper_native);
            }
            if !effective.black_and_white && tracked_binary == Some(true) {
                let row_bin = if !rotate_180 {
                    effective.transform_gray_span_checked(&mut dst_row[left_pad..right_start], src_row)
                } else {
                    effective
                        .transform_gray_span_rev_checked(&mut dst_row[left_pad..right_start], src_row)
                };
                if !row_bin {
                    tracked_binary = Some(false);
                }
            } else if !rotate_180 {
                effective.transform_gray_span(&mut dst_row[left_pad..right_start], src_row);
            } else {
                effective.transform_gray_span_rev(&mut dst_row[left_pad..right_start], src_row);
            }
            if right_start < pw {
                dst_row[right_start..pw].fill(paper_native);
            }
        }
        for row in bottom_start..ph {
            let off = row * stride;
            fb[off..off + pw].fill(paper_native);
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
            output_all_binary: tracked_binary,
        })
    }

    /// Single-pass fused write from a retained `ScenePixels` into a native
    /// 8-bit framebuffer mapping, composing `mode.dark_mode` with `Y8INV`
    /// polarity directly into the mapped rows without bouncing through `self.line`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn write_scene_frame_native(
        &mut self,
        scene: ScenePixels<'_>,
        panel: (u32, u32),
        dirty: Option<PhysicalRect>,
        mode: GrayMode,
        fb: &mut [u8],
        stride: usize,
        fb_inverted_gray8: bool,
        check_binary: bool,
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
        let is_full_frame = region.is_some_and(|r| {
            r.x == 0 && r.y == 0 && r.width == panel.0 && r.height == panel.1
        });
        let mut tracked_binary = if mode.black_and_white {
            Some(true)
        } else if check_binary && is_full_frame && matches!(scene, ScenePixels::Gray(_)) {
            Some(true)
        } else {
            None
        };
        if let Some(region) = region {
            let width = panel.0 as usize;
            let x = region.x as usize;
            let y = region.y as usize;
            let span = region.width as usize;
            let effective = GrayMode {
                dark_mode: mode.dark_mode ^ fb_inverted_gray8,
                black_and_white: mode.black_and_white,
            };
            if matches!(scene, ScenePixels::Rgb(_)) && self.line.len() < span {
                self.line.resize(span, 0);
            }
            for row in y..y + region.height as usize {
                let start = row * width + x;
                let dst_off = row * stride + x;
                let dst = &mut fb[dst_off..dst_off + span];
                match scene {
                    ScenePixels::Gray(gray) => {
                        let src_span = Gray8Pixel::as_u8_slice(&gray[start..start + span]);
                        if !effective.black_and_white && tracked_binary == Some(true) {
                            if !effective.transform_gray_span_checked(dst, src_span) {
                                tracked_binary = Some(false);
                            }
                        } else {
                            effective.transform_gray_span(dst, src_span);
                        }
                    }
                    ScenePixels::Rgb(rgb) => {
                        let output = &mut self.line[..span];
                        effective.transform_rgb_span(output, &rgb[start..start + span]);
                        dst.copy_from_slice(output);
                    }
                }
            }
        }
        self.applied_mode = mode;
        FrameWrite {
            region,
            mode_changed,
            output_all_binary: tracked_binary,
        }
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
        let quit = Arc::new(AtomicBool::new(false));
        let lifecycle = LifecycleHandle {
            state: Arc::new(crate::lifecycle::LifecycleState::new()),
            wake: wakeup.write.clone(),
            quit: quit.clone(),
        };
        let handle = RenderHandle {
            dark_mode: Arc::new(AtomicBool::new(false)),
            night_mode_config: Arc::new(Mutex::new(NightModeConfig::SoftwareOnly)),
            direct_gray: Arc::new(Mutex::new(None)),
            prerendered_frame: Arc::new(Mutex::new(None)),
            current_frame_spec: Arc::new(Mutex::new(None)),
            preallocated_scene: Arc::new(Mutex::new(None)),
            dithering: DitheringHandle::for_test(true),
            lifecycle: lifecycle.clone(),
            wake: wakeup.write.clone(),
            quit,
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
    fn t2e_render_and_lifecycle_hooks_track_sleep_night_mode_prerender_and_du() {
        let wakeup = crate::wakeup::make_wakeup().unwrap();
        let quit = Arc::new(AtomicBool::new(false));
        let state = Arc::new(crate::lifecycle::LifecycleState::new());
        let lifecycle = LifecycleHandle {
            state: state.clone(),
            wake: wakeup.write.clone(),
            quit: quit.clone(),
        };
        let handle = RenderHandle {
            dark_mode: Arc::new(AtomicBool::new(false)),
            night_mode_config: Arc::new(Mutex::new(NightModeConfig::SoftwareOnly)),
            direct_gray: Arc::new(Mutex::new(None)),
            prerendered_frame: Arc::new(Mutex::new(None)),
            current_frame_spec: Arc::new(Mutex::new(None)),
            preallocated_scene: Arc::new(Mutex::new(None)),
            dithering: DitheringHandle::for_test(true),
            lifecycle: lifecycle.clone(),
            wake: wakeup.write.clone(),
            quit: quit.clone(),
            active_touch_fd_plus_one: Arc::new(AtomicI32::new(0)),
        };

        // Managed sleep transitions derive cleanly from LifecycleState.
        assert_eq!(handle.managed_sleep_state(), ManagedSleepState::Running);
        assert!(!lifecycle.is_suspended());
        handle.set_managed_sleep(true).unwrap();
        assert_eq!(handle.managed_sleep_state(), ManagedSleepState::Suspending);
        assert!(lifecycle.is_suspended());
        state.applied_paused.store(true, Ordering::Release);
        assert_eq!(handle.managed_sleep_state(), ManagedSleepState::Suspended);
        handle.set_managed_sleep(false).unwrap();
        assert_eq!(handle.managed_sleep_state(), ManagedSleepState::Resuming);
        state.applied_paused.store(false, Ordering::Release);
        assert_eq!(handle.managed_sleep_state(), ManagedSleepState::Running);

        // Night mode, hardware Y4 raw regions, output inversion, and DU startup gate.
        handle
            .configure_night_mode(NightModeConfig::HardwareIfSupported)
            .unwrap();
        handle.set_night_mode(true).unwrap();
        assert!(handle.hardware_y4_available());
        handle
            .set_hardware_y4_for_frame(vec![RawImageRegion {
                x: 0,
                y: 0,
                width: 100,
                height: 200,
            }])
            .unwrap();
        assert_eq!(handle.dithering.raw_regions().len(), 1);
        assert_eq!(handle.native_output_inverted(), None);
        lifecycle.set_output_inverted(true).unwrap();
        assert_eq!(handle.native_output_inverted(), Some(true));
        lifecycle.enable_fast_initial_startup_du();
        assert!(state.fast_initial_startup_du.load(Ordering::Acquire));

        // Pre-rendered frame queuing & orientation calibration handle.
        let spec = FrameRenderSpec {
            width: 8,
            height: 4,
            rotation: 0,
            invert: false,
            black_and_white: false,
        };
        *handle.current_frame_spec.lock().unwrap() = Some(spec);
        assert_eq!(handle.current_frame_spec(), Some(spec));
        let frame = Arc::new(PreRenderedGrayFrame {
            pixels: Arc::new(vec![0xFFu8; 32]),
            spec,
            paper_gray: 0xFF,
        });
        handle.queue_prerendered_frame(frame).unwrap();
        assert!(handle.prerendered_frame.lock().unwrap().is_some());

        let orientation = crate::NativeOrientationHandle {
            lifecycle: lifecycle.clone(),
        };
        let obs = crate::framebuffer::NativeFramebufferObservation::for_test_rotation(3);
        orientation
            .set_calibrated_presentation_with_observation(
                crate::NativePortraitOrientation::Up,
                crate::NativePortraitOrientation::Up,
                obs,
            )
            .unwrap();

        quit.store(true, Ordering::SeqCst);
        assert_eq!(handle.managed_sleep_state(), ManagedSleepState::Terminated);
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

    #[test]
    fn fused_native_gray8_writes_match_canonical_plus_polarity_across_all_modes() {
        for (sw, sh, pw, ph, paper) in [
            (21u32, 7u32, 21u32, 7u32, 0xffu8),
            (19, 4, 25, 6, 0xee),
            (4, 2, 7, 5, 0x11),
        ] {
            let src: Vec<u8> = (0..(sw * sh) as usize)
                .map(|i| ((i * 53 + 19) % 256) as u8)
                .collect();
            for rotate_180 in [false, true] {
                for dark_mode in [false, true] {
                    for black_and_white in [false, true] {
                        for fb_inverted in [false, true] {
                            let mode = GrayMode {
                                dark_mode,
                                black_and_white,
                            };
                            let mut ref_panel = Panel::new(pw as usize, ph as usize);
                            let mut ref_renderer =
                                GrayRenderer::new(pw as usize, GrayMode::default());
                            let ref_out = ref_renderer
                                .write_direct_gray_frame(
                                    &src,
                                    sw,
                                    sh,
                                    (pw, ph),
                                    paper,
                                    rotate_180,
                                    mode,
                                    |row, columns, pixels| {
                                        let start = row * ref_panel.stride + columns.start;
                                        for (d, &v) in ref_panel.bytes
                                            [start..start + pixels.len()]
                                            .iter_mut()
                                            .zip(pixels)
                                        {
                                            *d = if fb_inverted { !v } else { v };
                                        }
                                    },
                                )
                                .unwrap();

                            let mut native_panel = Panel::new(pw as usize, ph as usize);
                            let mut native_renderer =
                                GrayRenderer::new(pw as usize, GrayMode::default());
                            let native_out = native_renderer
                                .write_direct_gray_frame_native(
                                    &src,
                                    sw,
                                    sh,
                                    (pw, ph),
                                    paper,
                                    rotate_180,
                                    mode,
                                    &mut native_panel.bytes,
                                    native_panel.stride,
                                    fb_inverted,
                                    true,
                                )
                                .unwrap();
                            assert_eq!(ref_out.region, native_out.region);
                            assert_eq!(ref_out.mode_changed, native_out.mode_changed);
                            assert_eq!(ref_panel.bytes, native_panel.bytes);
                            let expected_binary = kindle_hw::all_binary_bytes(&native_panel.visible());
                            assert_eq!(native_out.output_all_binary, Some(expected_binary));
                            native_panel.assert_padding_untouched();

                            // Verify write_scene_frame_native matches RetainedScene + polarity.
                            let mut scene = RetainedScene::new((pw * ph) as usize, true);
                            assert!(scene.write_direct_gray(
                                &src, sw, sh, pw, ph, paper, rotate_180
                            ));
                            let mut scene_panel = Panel::new(pw as usize, ph as usize);
                            let mut scene_renderer =
                                GrayRenderer::new(pw as usize, GrayMode::default());
                            let scene_out = scene_renderer.write_scene_frame_native(
                                scene.pixels(),
                                (pw, ph),
                                full(pw, ph),
                                mode,
                                &mut scene_panel.bytes,
                                scene_panel.stride,
                                fb_inverted,
                                true,
                            );
                            assert_eq!(ref_panel.bytes, scene_panel.bytes);
                            assert_eq!(scene_out.output_all_binary, Some(expected_binary));
                            scene_panel.assert_padding_untouched();
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn transform_rgb_span_and_native_rgb_scene_match_scalar_pixel_exactly() {
        let width = 37usize;
        let height = 5usize;
        let rgb: Vec<Rgb8Pixel> = (0..width * height)
            .map(|i| Rgb8Pixel {
                r: ((i * 73 + 11) % 256) as u8,
                g: ((i * 151 + 29) % 256) as u8,
                b: ((i * 197 + 53) % 256) as u8,
            })
            .collect();
        let dirty = Some(PhysicalRect {
            x: 3,
            y: 1,
            width: 31,
            height: 3,
        });
        for dark_mode in [false, true] {
            for black_and_white in [false, true] {
                for fb_inverted in [false, true] {
                    let mode = GrayMode {
                        dark_mode,
                        black_and_white,
                    };
                    let effective = GrayMode {
                        dark_mode: dark_mode ^ fb_inverted,
                        black_and_white,
                    };
                    let mut fast = vec![0u8; rgb.len()];
                    effective.transform_rgb_span(&mut fast, &rgb);
                    let scalar: Vec<u8> = rgb.iter().map(|&px| effective.pixel(px)).collect();
                    assert_eq!(fast, scalar);

                    let mut ref_panel = Panel::new(width, height);
                    let mut ref_renderer = GrayRenderer::new(width, mode);
                    ref_renderer.write_scene_frame(
                        ScenePixels::Rgb(&rgb),
                        (width as u32, height as u32),
                        dirty,
                        mode,
                        |row, columns, pixels| {
                            let start = row * ref_panel.stride + columns.start;
                            for (d, &v) in ref_panel.bytes[start..start + pixels.len()]
                                .iter_mut()
                                .zip(pixels)
                            {
                                *d = if fb_inverted { !v } else { v };
                            }
                        },
                    );

                    let mut native_panel = Panel::new(width, height);
                    let mut native_renderer = GrayRenderer::new(width, mode);
                    native_renderer.write_scene_frame_native(
                        ScenePixels::Rgb(&rgb),
                        (width as u32, height as u32),
                        dirty,
                        mode,
                        &mut native_panel.bytes,
                        native_panel.stride,
                        fb_inverted,
                        true,
                    );
                    assert_eq!(native_panel.bytes, ref_panel.bytes);
                    native_panel.assert_padding_untouched();
                }
            }
        }
    }
}
