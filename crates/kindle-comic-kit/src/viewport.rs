//! Multi-mode comic/manga reader viewport controller (`ComicReaderController`):
//! - [`ReadingMode`]: `RightToLeft`, `LeftToRight`, `VerticalStrip` (webtoon
//!   continuous vertical slicing with smooth overlap), `DoubleSpread` (auto-pair
//!   portrait pages on landscape KSC while keeping wide spreads single and
//!   optional cover-alone), and `PanelSplit` (stepping through
//!   [`kindle_imaging::detect_manga_panels`] boxes).
//! - [`ZoomPanState`]: `1.0x..=3.0x` zoom, quadrant & drag panning, and clean
//!   crop-and-rerasterize directly into native physical framebuffer dimensions.
//! - [`ReaderTurnIntent`]: cleanly separates `Tap` ->
//!   `RefreshIntent::PageTurn { swipe: None }` (no swipe animation) vs `Swipe`
//!   -> directional hardware animation, without mis-treating `VerticalStrip` as RTL.

use kindle_eink_ui::input::Gesture;
use kindle_eink_ui::types::RefreshIntent;
use kindle_hw::gestures::{
    ReadingDirection, TapAction, TapZonePreset, resolve_swipe_turn, resolve_tap_zone,
};
use kindle_hw::refresh::SwipeDirection;
use kindle_imaging::{
    ImagingError, SourceRect, SpatialDither, apply_spatial_dither, detect_manga_panels,
    normalize_rotation_deg, preencode_native_gray, resize_gray_triangle_q15,
};

pub const MIN_ZOOM: f32 = 1.0;
pub const MAX_ZOOM: f32 = 3.0;

/// Active comic reading layout & navigation mode.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ReadingMode {
    #[default]
    RightToLeft,
    LeftToRight,
    /// Continuous webtoon vertical strip with smooth overlap stepping.
    VerticalStrip,
    /// Two-page landscape spread (auto-pairs portrait pages, keeps wide spreads single).
    DoubleSpread,
    /// Panel-by-panel reading stepping through `detect_manga_panels` boxes.
    PanelSplit,
}

/// Distinguishes tap turns (no swipe animation) from directional swipe turns.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReaderTurnIntent {
    Tap,
    Swipe(SwipeDirection),
}

impl ReaderTurnIntent {
    #[inline]
    pub const fn to_refresh_intent(self) -> RefreshIntent {
        match self {
            Self::Tap => RefreshIntent::PageTurn { swipe: None },
            Self::Swipe(dir) => RefreshIntent::PageTurn { swipe: Some(dir) },
        }
    }
}

/// Options governing [`ReadingMode::DoubleSpread`] page pairing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpreadOptions {
    /// Keep page 0 solo as a cover page before pairing subsequent portrait pages.
    pub cover_alone: bool,
    /// Order paired pages right-to-left (Japanese manga) when `true`.
    pub rtl: bool,
    /// Minimum `width / height` ratio above which a page is treated as a wide
    /// two-page spread and kept single (default `1.15`).
    pub wide_aspect_threshold: f32,
}

impl Default for SpreadOptions {
    fn default() -> Self {
        Self {
            cover_alone: true,
            rtl: true,
            wide_aspect_threshold: 1.15,
        }
    }
}

/// A single screen entry in [`ReadingMode::DoubleSpread`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpreadPair {
    Single(usize),
    Pair {
        left: usize,
        right: usize,
        /// First page in reading order within this pair.
        primary: usize,
    },
}

impl SpreadPair {
    pub const fn primary_page(self) -> usize {
        match self {
            Self::Single(p) => p,
            Self::Pair { primary, .. } => primary,
        }
    }

    pub const fn contains(self, page_index: usize) -> bool {
        match self {
            Self::Single(p) => p == page_index,
            Self::Pair { left, right, .. } => left == page_index || right == page_index,
        }
    }
}

/// Auto-pair portrait pages for landscape double-spread reading while keeping
/// wide spreads (`w / h >= wide_aspect_threshold`) and optional cover page 0
/// single.
pub fn plan_double_spreads(page_dims: &[(u32, u32)], options: SpreadOptions) -> Vec<SpreadPair> {
    let mut spreads = Vec::new();
    let threshold = if options.wide_aspect_threshold.is_finite() && options.wide_aspect_threshold > 0.5
    {
        options.wide_aspect_threshold
    } else {
        1.15
    };
    let is_wide = |idx: usize| -> bool {
        let (w, h) = page_dims[idx];
        w > 0 && h > 0 && (w as f32) >= (h as f32) * threshold
    };

    let mut i = 0usize;
    if !page_dims.is_empty() && options.cover_alone {
        spreads.push(SpreadPair::Single(0));
        i = 1;
    }

    while i < page_dims.len() {
        if is_wide(i) || i + 1 >= page_dims.len() || is_wide(i + 1) {
            spreads.push(SpreadPair::Single(i));
            i += 1;
        } else {
            let (left, right) = if options.rtl { (i + 1, i) } else { (i, i + 1) };
            spreads.push(SpreadPair::Pair {
                left,
                right,
                primary: i,
            });
            i += 2;
        }
    }
    spreads
}

/// Vertical strip viewport slicing state with configurable smooth step overlap.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VerticalStripState {
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub total_scaled_height: u32,
    pub offset_y: u32,
    /// Vertical overlap retained between consecutive viewport steps so speech
    /// bubbles near page edges remain readable.
    pub overlap_px: u32,
}

impl VerticalStripState {
    pub fn new(viewport_width: u32, viewport_height: u32, total_scaled_height: u32) -> Self {
        let overlap_px = (viewport_height / 10).min(viewport_height.saturating_sub(1));
        Self {
            viewport_width,
            viewport_height,
            total_scaled_height: total_scaled_height.max(1),
            offset_y: 0,
            overlap_px,
        }
    }

    pub fn reset_for_strip(&mut self, total_scaled_height: u32, start_at_bottom: bool) {
        self.total_scaled_height = total_scaled_height.max(1);
        self.offset_y = if start_at_bottom {
            self.max_offset()
        } else {
            0
        };
    }

    #[inline]
    pub const fn max_offset(&self) -> u32 {
        self.total_scaled_height.saturating_sub(self.viewport_height)
    }

    #[inline]
    pub fn step_stride(&self) -> u32 {
        let overlap = self.overlap_px.min(self.viewport_height.saturating_sub(1));
        self.viewport_height.saturating_sub(overlap).max(1)
    }

    /// Advance down the current vertical strip. Returns `false` if already at
    /// the bottom (signaling the caller to advance to the next page/strip).
    pub fn step_forward(&mut self) -> bool {
        let max_off = self.max_offset();
        if self.offset_y >= max_off {
            return false;
        }
        self.offset_y = self.offset_y.saturating_add(self.step_stride()).min(max_off);
        true
    }

    /// Scroll upward in the current vertical strip. Returns `false` if already
    /// at the top (signaling the caller to move to the previous page/strip).
    pub fn step_backward(&mut self) -> bool {
        if self.offset_y == 0 {
            return false;
        }
        self.offset_y = self.offset_y.saturating_sub(self.step_stride());
        true
    }

    /// Scroll by a signed pixel delta, returning the new clamped `offset_y`.
    pub fn scroll_by(&mut self, delta_y: i32) -> u32 {
        let max_off = self.max_offset();
        let next = (i64::from(self.offset_y) + i64::from(delta_y)).clamp(0, i64::from(max_off));
        self.offset_y = next as u32;
        self.offset_y
    }

    /// Visible `(offset_y, height)` slice inside the scaled strip.
    #[inline]
    pub const fn visible_window(&self) -> (u32, u32) {
        let rem = self.total_scaled_height.saturating_sub(self.offset_y);
        let h = if rem < self.viewport_height {
            rem
        } else {
            self.viewport_height
        };
        (self.offset_y, h)
    }
}

/// Panel-by-panel reading state backed by [`kindle_imaging::detect_manga_panels`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PanelSplitState {
    panels: Vec<(u32, u32, u32, u32)>,
    active_panel: usize,
}

impl PanelSplitState {
    pub fn load_from_gray(
        &mut self,
        gray: &[u8],
        width: u32,
        height: u32,
        rtl: bool,
        start_at_last: bool,
    ) {
        self.panels = detect_manga_panels(gray, width, height, rtl);
        self.active_panel = if start_at_last && !self.panels.is_empty() {
            self.panels.len() - 1
        } else {
            0
        };
    }

    pub fn set_panels(&mut self, panels: Vec<(u32, u32, u32, u32)>, start_at_last: bool) {
        self.panels = panels;
        self.active_panel = if start_at_last && !self.panels.is_empty() {
            self.panels.len() - 1
        } else {
            0
        };
    }

    pub fn panels(&self) -> &[(u32, u32, u32, u32)] {
        &self.panels
    }

    pub const fn active_index(&self) -> usize {
        self.active_panel
    }

    pub fn current_panel(&self) -> Option<(u32, u32, u32, u32)> {
        self.panels.get(self.active_panel).copied()
    }

    pub fn step_next(&mut self) -> bool {
        if self.active_panel + 1 < self.panels.len() {
            self.active_panel += 1;
            true
        } else {
            false
        }
    }

    pub fn step_prev(&mut self) -> bool {
        if self.active_panel > 0 {
            self.active_panel -= 1;
            true
        } else {
            false
        }
    }
}

/// Interactive `1.0x..=3.0x` zoom & pan state with quadrant jumps and clean
/// crop-and-rerasterize directly into physical framebuffer coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomPanState {
    /// Zoom factor strictly clamped to `1.0..=3.0`.
    pub zoom: f32,
    /// Horizontal pan origin in source pixels.
    pub pan_x: f32,
    /// Vertical pan origin in source pixels.
    pub pan_y: f32,
}

impl Default for ZoomPanState {
    fn default() -> Self {
        Self {
            zoom: MIN_ZOOM,
            pan_x: 0.0,
            pan_y: 0.0,
        }
    }
}

impl ZoomPanState {
    #[inline]
    pub fn is_zoomed(&self) -> bool {
        self.zoom > 1.001
    }

    pub fn reset(&mut self) {
        self.zoom = MIN_ZOOM;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
    }

    /// Set zoom factor clamped to `1.0..=3.0`, keeping the current center point
    /// stable inside `(src_w, src_h)`.
    pub fn set_zoom(&mut self, zoom: f32, src_w: u32, src_h: u32) {
        let clamped = if zoom.is_finite() {
            zoom.clamp(MIN_ZOOM, MAX_ZOOM)
        } else {
            MIN_ZOOM
        };
        if src_w == 0 || src_h == 0 || clamped <= 1.001 {
            self.reset();
            return;
        }
        let old_rect = self.visible_source_rect(src_w, src_h);
        let cx = old_rect.x as f32 + (old_rect.width as f32) * 0.5;
        let cy = old_rect.y as f32 + (old_rect.height as f32) * 0.5;
        self.zoom = clamped;
        let new_w = (src_w as f32) / self.zoom;
        let new_h = (src_h as f32) / self.zoom;
        self.pan_x = cx - new_w * 0.5;
        self.pan_y = cy - new_h * 0.5;
        self.clamp_pan(src_w, src_h);
    }

    pub fn step_zoom(&mut self, delta: f32, src_w: u32, src_h: u32) {
        self.set_zoom(self.zoom + delta, src_w, src_h);
    }

    /// Pan by `(dx_src, dy_src)` source pixels, clamped to image boundaries.
    pub fn pan_by(&mut self, dx_src: f32, dy_src: f32, src_w: u32, src_h: u32) {
        if !self.is_zoomed() {
            return;
        }
        if dx_src.is_finite() {
            self.pan_x += dx_src;
        }
        if dy_src.is_finite() {
            self.pan_y += dy_src;
        }
        self.clamp_pan(src_w, src_h);
    }

    /// Jump cleanly to one of 4 quadrants (`qx in 0..=1`, `qy in 0..=1`) —
    /// `qx = 0` left, `1` right; `qy = 0` top, `1` bottom.
    pub fn jump_to_quadrant(&mut self, qx: u8, qy: u8, src_w: u32, src_h: u32) {
        if !self.is_zoomed() || src_w == 0 || src_h == 0 {
            return;
        }
        let vis_w = (src_w as f32) / self.zoom;
        let vis_h = (src_h as f32) / self.zoom;
        self.pan_x = if qx == 0 { 0.0 } else { (src_w as f32 - vis_w).max(0.0) };
        self.pan_y = if qy == 0 { 0.0 } else { (src_h as f32 - vis_h).max(0.0) };
        self.clamp_pan(src_w, src_h);
    }

    /// Compute the exact visible [`SourceRect`] in source image pixels.
    pub fn visible_source_rect(&self, src_w: u32, src_h: u32) -> SourceRect {
        if src_w == 0 || src_h == 0 {
            return SourceRect::full(src_w, src_h);
        }
        let z = self.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let vis_w = ((src_w as f32) / z).round().clamp(1.0, src_w as f32) as u32;
        let vis_h = ((src_h as f32) / z).round().clamp(1.0, src_h as f32) as u32;
        let max_x = src_w.saturating_sub(vis_w);
        let max_y = src_h.saturating_sub(vis_h);
        let x = self.pan_x.round().clamp(0.0, max_x as f32) as u32;
        let y = self.pan_y.round().clamp(0.0, max_y as f32) as u32;
        SourceRect {
            x,
            y,
            width: vis_w,
            height: vis_h,
        }
    }

    /// Crop the zoomed source window, Q15-Triangle-resize to `(target_w, target_h)`,
    /// spatially dither, and pre-encode directly into native physical framebuffer
    /// dimensions `(rotation_deg, invert_y8, dst_stride)`.
    #[allow(clippy::too_many_arguments)]
    pub fn rerasterize_for_framebuffer(
        &self,
        src_gray: &[u8],
        src_w: u32,
        src_h: u32,
        target_w: u32,
        target_h: u32,
        dither: SpatialDither,
        rotation_deg: u16,
        invert_y8: bool,
        dst_stride: usize,
    ) -> Result<Vec<u8>, ImagingError> {
        let crop = self.visible_source_rect(src_w, src_h);
        let mut resized =
            resize_gray_triangle_q15(src_gray, src_w, src_h, crop, target_w, target_h)?;
        apply_spatial_dither(&mut resized, target_w as usize, target_h as usize, dither)?;
        let rot = normalize_rotation_deg(rotation_deg);
        Ok(preencode_native_gray(
            &resized, target_w, target_h, rot, invert_y8, dst_stride,
        ))
    }

    fn clamp_pan(&mut self, src_w: u32, src_h: u32) {
        let vis_w = (src_w as f32) / self.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let vis_h = (src_h as f32) / self.zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let max_x = (src_w as f32 - vis_w).max(0.0);
        let max_y = (src_h as f32 - vis_h).max(0.0);
        self.pan_x = self.pan_x.clamp(0.0, max_x);
        self.pan_y = self.pan_y.clamp(0.0, max_y);
    }
}

/// High-level state transition emitted by [`ComicReaderController`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComicAction {
    None,
    ToggleMenu,
    PageChanged {
        page_index: usize,
        intent: RefreshIntent,
    },
    SpreadChanged {
        spread_index: usize,
        spread: SpreadPair,
        intent: RefreshIntent,
    },
    VerticalScrolled {
        page_index: usize,
        offset_y: u32,
        intent: RefreshIntent,
    },
    PanelChanged {
        page_index: usize,
        panel_index: usize,
        panel_box: (u32, u32, u32, u32),
        intent: RefreshIntent,
    },
    Panned {
        intent: RefreshIntent,
    },
    NeedPreviousChapter,
    NeedNextChapter,
}

/// Multi-mode comic/manga reader controller coordinating reading mode, spreads,
/// vertical strip scrolling, panel-by-panel stepping, zoom/pan, and consistent
/// E-ink gesture-to-refresh mapping.
#[derive(Clone, Debug)]
pub struct ComicReaderController {
    mode: ReadingMode,
    page_index: usize,
    total_pages: usize,
    spread_options: SpreadOptions,
    spreads: Vec<SpreadPair>,
    spread_index: usize,
    pub vertical: VerticalStripState,
    pub panels: PanelSplitState,
    pub zoom_pan: ZoomPanState,
    tap_zone_preset: TapZonePreset,
}

impl ComicReaderController {
    pub fn new(mode: ReadingMode, viewport_w: u32, viewport_h: u32) -> Self {
        Self {
            mode,
            page_index: 0,
            total_pages: 0,
            spread_options: SpreadOptions::default(),
            spreads: Vec::new(),
            spread_index: 0,
            vertical: VerticalStripState::new(viewport_w, viewport_h, viewport_h.max(1)),
            panels: PanelSplitState::default(),
            zoom_pan: ZoomPanState::default(),
            tap_zone_preset: TapZonePreset::StandardThreeZone,
        }
    }

    pub const fn mode(&self) -> ReadingMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: ReadingMode) {
        self.mode = mode;
        self.zoom_pan.reset();
        if mode == ReadingMode::DoubleSpread && !self.spreads.is_empty() {
            self.sync_spread_index_from_page();
        }
    }

    pub const fn page_index(&self) -> usize {
        self.page_index
    }

    pub const fn total_pages(&self) -> usize {
        self.total_pages
    }

    pub fn set_tap_zone_preset(&mut self, preset: TapZonePreset) {
        self.tap_zone_preset = preset;
    }

    pub const fn spread_options(&self) -> SpreadOptions {
        self.spread_options
    }

    pub fn set_spread_options(&mut self, options: SpreadOptions, page_dims: &[(u32, u32)]) {
        self.spread_options = options;
        self.set_pages(page_dims);
    }

    /// Initialize chapter page metadata and rebuild double-spread pairing table.
    pub fn set_pages(&mut self, page_dims: &[(u32, u32)]) {
        self.total_pages = page_dims.len();
        self.page_index = self.page_index.min(self.total_pages.saturating_sub(1));
        self.spreads = plan_double_spreads(page_dims, self.spread_options);
        self.sync_spread_index_from_page();
        self.zoom_pan.reset();
    }

    pub fn set_page_index(&mut self, page_index: usize) {
        self.page_index = page_index.min(self.total_pages.saturating_sub(1));
        self.sync_spread_index_from_page();
        self.zoom_pan.reset();
    }

    pub fn current_spread(&self) -> Option<SpreadPair> {
        self.spreads.get(self.spread_index).copied()
    }

    pub fn spreads(&self) -> &[SpreadPair] {
        &self.spreads
    }

    pub fn current_panel(&self) -> Option<(u32, u32, u32, u32)> {
        self.panels.current_panel()
    }

    /// Effective reading direction for tap-zone and swipe resolution.
    /// Guarantees `VerticalStrip` NEVER gets mis-treated as RTL!
    pub const fn reading_direction(&self) -> ReadingDirection {
        match self.mode {
            ReadingMode::RightToLeft => ReadingDirection::RightToLeft,
            ReadingMode::LeftToRight => ReadingDirection::LeftToRight,
            ReadingMode::VerticalStrip => ReadingDirection::Vertical,
            ReadingMode::DoubleSpread | ReadingMode::PanelSplit => {
                if self.spread_options.rtl {
                    ReadingDirection::RightToLeft
                } else {
                    ReadingDirection::LeftToRight
                }
            }
        }
    }

    /// Handle a touch [`Gesture`], cleanly distinguishing tap (no swipe
    /// animation) vs swipe (directional animation), zoomed pan gestures, and
    /// `VerticalStrip` orientation.
    pub fn handle_gesture(
        &mut self,
        gesture: Gesture,
        viewport_w: f32,
        viewport_h: f32,
    ) -> ComicAction {
        match gesture {
            Gesture::Tap { x, y } => {
                let action = resolve_tap_zone(
                    x as f32,
                    y as f32,
                    viewport_w,
                    viewport_h,
                    self.reading_direction(),
                    self.tap_zone_preset,
                );
                match action {
                    TapAction::None => ComicAction::None,
                    TapAction::ToggleMenu => ComicAction::ToggleMenu,
                    TapAction::NextPage => self.step_next(ReaderTurnIntent::Tap),
                    TapAction::PreviousPage => self.step_prev(ReaderTurnIntent::Tap),
                }
            }
            Gesture::LongPress { .. } => ComicAction::ToggleMenu,
            Gesture::Swipe {
                direction,
                start_x,
                start_y,
                end_x,
                end_y,
            } => {
                if self.zoom_pan.is_zoomed() {
                    let dx = (start_x - end_x) as f32 / self.zoom_pan.zoom;
                    let dy = (start_y - end_y) as f32 / self.zoom_pan.zoom;
                    self.zoom_pan
                        .pan_by(dx, dy, viewport_w.max(1.0) as u32, viewport_h.max(1.0) as u32);
                    return ComicAction::Panned {
                        intent: RefreshIntent::FastPageTurn,
                    };
                }

                let turn_intent = ReaderTurnIntent::Swipe(direction);
                let dir = self.reading_direction();
                match dir {
                    ReadingDirection::Vertical => match direction {
                        // VerticalStrip: SwipeUp = scroll forward/down, SwipeDown = backward/up.
                        // Horizontal swipes do NOT invert as RTL.
                        SwipeDirection::Up | SwipeDirection::Left => self.step_next(turn_intent),
                        SwipeDirection::Down | SwipeDirection::Right => self.step_prev(turn_intent),
                    },
                    ReadingDirection::LeftToRight | ReadingDirection::RightToLeft => {
                        let raw_turn = match direction {
                            SwipeDirection::Left => 1,
                            SwipeDirection::Right => -1,
                            SwipeDirection::Up | SwipeDirection::Down => return ComicAction::None,
                        };
                        if resolve_swipe_turn(raw_turn, dir) > 0 {
                            self.step_next(turn_intent)
                        } else {
                            self.step_prev(turn_intent)
                        }
                    }
                }
            }
            Gesture::DragMove { delta: (dx, dy), .. } => {
                if self.zoom_pan.is_zoomed() {
                    let pan_dx = -(dx as f32) / self.zoom_pan.zoom;
                    let pan_dy = -(dy as f32) / self.zoom_pan.zoom;
                    self.zoom_pan.pan_by(
                        pan_dx,
                        pan_dy,
                        viewport_w.max(1.0) as u32,
                        viewport_h.max(1.0) as u32,
                    );
                    ComicAction::Panned {
                        intent: RefreshIntent::FastPageTurn,
                    }
                } else if self.mode == ReadingMode::VerticalStrip && dy != 0 {
                    let offset_y = self.vertical.scroll_by(-dy);
                    ComicAction::VerticalScrolled {
                        page_index: self.page_index,
                        offset_y,
                        intent: RefreshIntent::FastPageTurn,
                    }
                } else {
                    ComicAction::None
                }
            }
            Gesture::Pinch { scale, .. } => {
                if scale.is_finite() && scale > 0.0 {
                    self.zoom_pan.set_zoom(
                        self.zoom_pan.zoom * scale,
                        viewport_w.max(1.0) as u32,
                        viewport_h.max(1.0) as u32,
                    );
                    ComicAction::Panned {
                        intent: RefreshIntent::FastPageTurn,
                    }
                } else {
                    ComicAction::None
                }
            }
            Gesture::DragStart { .. } | Gesture::DragEnd { .. } => ComicAction::None,
        }
    }

    /// Advance forward according to the active [`ReadingMode`].
    pub fn step_next(&mut self, turn_intent: ReaderTurnIntent) -> ComicAction {
        if self.total_pages == 0 {
            return ComicAction::None;
        }
        let intent = turn_intent.to_refresh_intent();
        match self.mode {
            ReadingMode::RightToLeft | ReadingMode::LeftToRight => {
                if self.page_index + 1 < self.total_pages {
                    self.page_index += 1;
                    self.zoom_pan.reset();
                    ComicAction::PageChanged {
                        page_index: self.page_index,
                        intent,
                    }
                } else {
                    ComicAction::NeedNextChapter
                }
            }
            ReadingMode::VerticalStrip => {
                if self.vertical.step_forward() {
                    ComicAction::VerticalScrolled {
                        page_index: self.page_index,
                        offset_y: self.vertical.offset_y,
                        intent,
                    }
                } else if self.page_index + 1 < self.total_pages {
                    self.page_index += 1;
                    self.vertical.offset_y = 0;
                    self.zoom_pan.reset();
                    ComicAction::PageChanged {
                        page_index: self.page_index,
                        intent,
                    }
                } else {
                    ComicAction::NeedNextChapter
                }
            }
            ReadingMode::DoubleSpread => {
                if self.spread_index + 1 < self.spreads.len() {
                    self.spread_index += 1;
                    let spread = self.spreads[self.spread_index];
                    self.page_index = spread.primary_page();
                    self.zoom_pan.reset();
                    ComicAction::SpreadChanged {
                        spread_index: self.spread_index,
                        spread,
                        intent,
                    }
                } else {
                    ComicAction::NeedNextChapter
                }
            }
            ReadingMode::PanelSplit => {
                if self.panels.step_next()
                    && let Some(panel_box) = self.panels.current_panel()
                {
                    return ComicAction::PanelChanged {
                        page_index: self.page_index,
                        panel_index: self.panels.active_index(),
                        panel_box,
                        intent,
                    };
                }
                if self.page_index + 1 < self.total_pages {
                    self.page_index += 1;
                    self.zoom_pan.reset();
                    ComicAction::PageChanged {
                        page_index: self.page_index,
                        intent,
                    }
                } else {
                    ComicAction::NeedNextChapter
                }
            }
        }
    }

    /// Move backward according to the active [`ReadingMode`].
    pub fn step_prev(&mut self, turn_intent: ReaderTurnIntent) -> ComicAction {
        if self.total_pages == 0 {
            return ComicAction::None;
        }
        let intent = turn_intent.to_refresh_intent();
        match self.mode {
            ReadingMode::RightToLeft | ReadingMode::LeftToRight => {
                if self.page_index > 0 {
                    self.page_index -= 1;
                    self.zoom_pan.reset();
                    ComicAction::PageChanged {
                        page_index: self.page_index,
                        intent,
                    }
                } else {
                    ComicAction::NeedPreviousChapter
                }
            }
            ReadingMode::VerticalStrip => {
                if self.vertical.step_backward() {
                    ComicAction::VerticalScrolled {
                        page_index: self.page_index,
                        offset_y: self.vertical.offset_y,
                        intent,
                    }
                } else if self.page_index > 0 {
                    self.page_index -= 1;
                    self.zoom_pan.reset();
                    ComicAction::PageChanged {
                        page_index: self.page_index,
                        intent,
                    }
                } else {
                    ComicAction::NeedPreviousChapter
                }
            }
            ReadingMode::DoubleSpread => {
                if self.spread_index > 0 {
                    self.spread_index -= 1;
                    let spread = self.spreads[self.spread_index];
                    self.page_index = spread.primary_page();
                    self.zoom_pan.reset();
                    ComicAction::SpreadChanged {
                        spread_index: self.spread_index,
                        spread,
                        intent,
                    }
                } else {
                    ComicAction::NeedPreviousChapter
                }
            }
            ReadingMode::PanelSplit => {
                if self.panels.step_prev()
                    && let Some(panel_box) = self.panels.current_panel()
                {
                    return ComicAction::PanelChanged {
                        page_index: self.page_index,
                        panel_index: self.panels.active_index(),
                        panel_box,
                        intent,
                    };
                }
                if self.page_index > 0 {
                    self.page_index -= 1;
                    self.zoom_pan.reset();
                    ComicAction::PageChanged {
                        page_index: self.page_index,
                        intent,
                    }
                } else {
                    ComicAction::NeedPreviousChapter
                }
            }
        }
    }

    fn sync_spread_index_from_page(&mut self) {
        if let Some(pos) = self.spreads.iter().position(|s| s.contains(self.page_index)) {
            self.spread_index = pos;
        } else {
            self.spread_index = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_spread_pairs_portraits_keeps_wide_single_and_respects_cover_alone() {
        // Page 0: cover portrait
        // Page 1, 2: portrait pair
        // Page 3: wide two-page spread -> solo!
        // Page 4, 5: portrait pair
        // Page 6: trailing solo portrait
        let dims = [
            (800, 1200),
            (800, 1200),
            (800, 1200),
            (1800, 1200),
            (800, 1200),
            (800, 1200),
            (800, 1200),
        ];
        let rtl = plan_double_spreads(&dims, SpreadOptions::default());
        assert_eq!(
            rtl,
            vec![
                SpreadPair::Single(0),
                SpreadPair::Pair {
                    left: 2,
                    right: 1,
                    primary: 1,
                },
                SpreadPair::Single(3),
                SpreadPair::Pair {
                    left: 5,
                    right: 4,
                    primary: 4,
                },
                SpreadPair::Single(6),
            ]
        );

        let ltr_no_cover = plan_double_spreads(
            &dims[..4],
            SpreadOptions {
                cover_alone: false,
                rtl: false,
                wide_aspect_threshold: 1.15,
            },
        );
        assert_eq!(
            ltr_no_cover,
            vec![
                SpreadPair::Pair {
                    left: 0,
                    right: 1,
                    primary: 0,
                },
                SpreadPair::Single(2),
                SpreadPair::Single(3),
            ]
        );
    }

    #[test]
    fn vertical_strip_steps_with_overlap_and_never_inverts_as_rtl() {
        let mut ctrl = ComicReaderController::new(ReadingMode::VerticalStrip, 600, 800);
        ctrl.set_pages(&[(600, 2000), (600, 1600)]);
        ctrl.vertical.reset_for_strip(2000, false);
        assert_eq!(ctrl.reading_direction(), ReadingDirection::Vertical);
        assert_eq!(ctrl.vertical.overlap_px, 80); // 10% overlap

        // Bottom tap -> scrolls forward with NO swipe animation (`swipe: None`).
        let act = ctrl.handle_gesture(Gesture::Tap { x: 300, y: 720 }, 600.0, 800.0);
        assert_eq!(
            act,
            ComicAction::VerticalScrolled {
                page_index: 0,
                offset_y: 720,
                intent: RefreshIntent::PageTurn { swipe: None },
            }
        );

        // SwipeUp -> scrolls forward with directional swipe animation.
        let act = ctrl.handle_gesture(
            Gesture::Swipe {
                direction: SwipeDirection::Up,
                start_x: 300,
                start_y: 600,
                end_x: 300,
                end_y: 200,
            },
            600.0,
            800.0,
        );
        assert_eq!(
            act,
            ComicAction::VerticalScrolled {
                page_index: 0,
                offset_y: 1200, // clamped to 2000 - 800
                intent: RefreshIntent::PageTurn {
                    swipe: Some(SwipeDirection::Up)
                },
            }
        );

        // Already at bottom of strip 0 -> next step advances to strip 1!
        let act = ctrl.handle_gesture(Gesture::Tap { x: 300, y: 720 }, 600.0, 800.0);
        assert_eq!(
            act,
            ComicAction::PageChanged {
                page_index: 1,
                intent: RefreshIntent::PageTurn { swipe: None },
            }
        );

        // Horizontal SwipeLeft in VerticalStrip does NOT get inverted as RTL (goes forward).
        ctrl.vertical.reset_for_strip(1600, false);
        let act = ctrl.handle_gesture(
            Gesture::Swipe {
                direction: SwipeDirection::Left,
                start_x: 500,
                start_y: 400,
                end_x: 100,
                end_y: 400,
            },
            600.0,
            800.0,
        );
        assert!(matches!(
            act,
            ComicAction::VerticalScrolled {
                page_index: 1,
                offset_y: 720,
                ..
            }
        ));
    }

    #[test]
    fn rtl_tap_vs_swipe_and_panel_split_stepping_work() {
        let mut ctrl = ComicReaderController::new(ReadingMode::RightToLeft, 600, 800);
        ctrl.set_pages(&[(600, 800), (600, 800)]);

        // Left tap in RTL -> NextPage with swipe: None.
        let act = ctrl.handle_gesture(Gesture::Tap { x: 60, y: 400 }, 600.0, 800.0);
        assert_eq!(
            act,
            ComicAction::PageChanged {
                page_index: 1,
                intent: RefreshIntent::PageTurn { swipe: None },
            }
        );

        // SwipeLeft in RTL -> PreviousPage with Some(SwipeDirection::Left).
        let act = ctrl.handle_gesture(
            Gesture::Swipe {
                direction: SwipeDirection::Left,
                start_x: 500,
                start_y: 400,
                end_x: 100,
                end_y: 400,
            },
            600.0,
            800.0,
        );
        assert_eq!(
            act,
            ComicAction::PageChanged {
                page_index: 0,
                intent: RefreshIntent::PageTurn {
                    swipe: Some(SwipeDirection::Left)
                },
            }
        );

        // PanelSplit mode steps through panels before advancing page.
        ctrl.set_mode(ReadingMode::PanelSplit);
        let mut page = vec![255u8; 240 * 320];
        for y in 10..150 {
            for x in 10..110 {
                page[y * 240 + x] = 20;
            }
            for x in 130..230 {
                page[y * 240 + x] = 20;
            }
        }
        ctrl.panels.load_from_gray(&page, 240, 320, true, false);
        assert_eq!(ctrl.panels.panels().len(), 2);

        let first_step = ctrl.step_next(ReaderTurnIntent::Tap);
        assert!(matches!(
            first_step,
            ComicAction::PanelChanged {
                page_index: 0,
                panel_index: 1,
                ..
            }
        ));
        let second_step = ctrl.step_next(ReaderTurnIntent::Tap);
        assert_eq!(
            second_step,
            ComicAction::PageChanged {
                page_index: 1,
                intent: RefreshIntent::PageTurn { swipe: None },
            }
        );
    }

    #[test]
    fn zoom_pan_quadrants_and_framebuffer_rerasterize_work() {
        let mut zp = ZoomPanState::default();
        zp.set_zoom(2.0, 200, 300);
        assert_eq!(zp.zoom, 2.0);
        assert_eq!(zp.visible_source_rect(200, 300), SourceRect {
            x: 50,
            y: 75,
            width: 100,
            height: 150,
        });

        zp.jump_to_quadrant(1, 1, 200, 300);
        assert_eq!(zp.visible_source_rect(200, 300), SourceRect {
            x: 100,
            y: 150,
            width: 100,
            height: 150,
        });

        // Clamps above 3.0x.
        zp.set_zoom(9.0, 200, 300);
        assert_eq!(zp.zoom, MAX_ZOOM);

        let src: Vec<u8> = (0..(200 * 300)).map(|i| (i & 0xFF) as u8).collect();
        let fb = zp
            .rerasterize_for_framebuffer(
                &src,
                200,
                300,
                100,
                150,
                SpatialDither::Bayer8,
                90,
                true,
                160,
            )
            .expect("rerasterize");
        // Rotated 90 deg -> fb_w = 150, fb_h = 100, stride = 160 -> 160 * 100 bytes.
        assert_eq!(fb.len(), 160 * 100);
    }
}
