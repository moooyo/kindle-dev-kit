//! Explicit 4-layer tile-based compositor (`Content -> InkVector -> ChromeOverlay -> Modal`).
//!
//! Each dirty `64x64` physical tile is composited in a single pass without
//! erasing retained vector ink or maintaining a full-screen 4.6 MiB
//! `ink_clean_snapshot` framebuffer copy:
//! - UI chrome updates or dismissal over inked regions simply dirty the
//!   overlapping tiles and re-composite `Content -> InkVector -> ChromeOverlay -> Modal`.
//! - Modal barriers mask lower layers cleanly (and skip lower-layer painting
//!   altogether on fully occluded tiles when opaque).
//! - Rubber erasure removes intersecting vector strokes using exact
//!   segment-to-rectangle / segment-to-circle intersection (fixing discrete
//!   vertex-only miss bugs on fast sparse strokes) and dirties only the erased
//!   strokes' bounding tiles.

use kindle_hw::refresh::PhysicalRect;

use crate::diff::TILE_SIZE;
use crate::display_list::{DisplayList, PaintCmd, TaggedCmd};
use crate::font::FontRegistry;
use crate::stylus::{StylusStroke, StylusTool, align_rect_4px, catmull_rom};
use crate::surface::PhysicalSurface;
use crate::types::{Gray, RectI32};

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Explicit compositing stack ordered back-to-front.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum LayerId {
    /// Book text, manga/comic pages, or application primary content.
    Content = 0,
    /// Retained EMR stylus vector strokes overlaid on content.
    InkVector = 1,
    /// Reader toolbars, headers, page bars, toasts, and floating chrome.
    ChromeOverlay = 2,
    /// Modal backdrops, dialogs, and popovers above all lower layers.
    Modal = 3,
}

impl LayerId {
    pub const COUNT: usize = 4;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Content,
        Self::InkVector,
        Self::ChromeOverlay,
        Self::Modal,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Masking style applied by a [`ModalBarrier`] over lower layers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModalMask {
    /// Solid opaque fill completely hiding `Content`, `InkVector`, and
    /// `ChromeOverlay` within the barrier rectangle.
    Opaque(Gray),
    /// Deterministic E-ink stipple scrim replacing pixels where
    /// `(x + y) % step == 0` with `color` (minimum `step = 2`).
    Scrim { color: Gray, step: u8 },
    /// Uniform alpha-blended tint over lower layers.
    Dim { color: Gray, alpha: u8 },
}

/// Modal layer backdrop barrier masking lower layers within `rect`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModalBarrier {
    pub rect: RectI32,
    pub mask: ModalMask,
}

impl ModalBarrier {
    #[inline]
    pub const fn opaque(rect: RectI32, color: Gray) -> Self {
        Self {
            rect,
            mask: ModalMask::Opaque(color),
        }
    }

    #[inline]
    pub const fn scrim(rect: RectI32, color: Gray, step: u8) -> Self {
        Self {
            rect,
            mask: ModalMask::Scrim {
                color,
                step: if step < 2 { 2 } else { step },
            },
        }
    }

    #[inline]
    pub const fn dim(rect: RectI32, color: Gray, alpha: u8) -> Self {
        Self {
            rect,
            mask: ModalMask::Dim { color, alpha },
        }
    }
}

/// Lightweight retained vector stroke list with per-stroke physical bounding
/// boxes and exact segment-geometry eraser intersection.
#[derive(Clone, Debug, Default)]
pub struct InkStrokeOverlay {
    strokes: Vec<StylusStroke>,
    generation: u64,
}

impl InkStrokeOverlay {
    pub fn new() -> Self {
        Self {
            strokes: Vec::new(),
            generation: 0,
        }
    }

    #[inline]
    pub fn strokes(&self) -> &[StylusStroke] {
        &self.strokes
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.strokes.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.strokes.is_empty()
    }

    #[inline]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Append a retained pen stroke and return its physical bounding rectangle.
    pub fn push_stroke(&mut self, stroke: StylusStroke) -> Option<RectI32> {
        let rect = stroke.bounds().map(RectI32::from_physical_rect);
        self.strokes.push(stroke);
        self.generation = self.generation.wrapping_add(1);
        rect
    }

    /// Remove all retained strokes, returning the union bounding box that must
    /// be re-composited (or `None` if already empty).
    pub fn clear(&mut self) -> Option<RectI32> {
        if self.strokes.is_empty() {
            return None;
        }
        let mut union = RectI32::ZERO;
        for stroke in &self.strokes {
            if let Some(b) = stroke.bounds() {
                union = union.union(RectI32::from_physical_rect(b));
            }
        }
        self.strokes.clear();
        self.generation = self.generation.wrapping_add(1);
        if union.is_empty() { None } else { Some(union) }
    }

    /// Return `true` iff at least one retained stroke has geometry intersecting `rect`.
    pub fn has_stroke_intersecting(&self, rect: RectI32) -> bool {
        if rect.is_empty() {
            return false;
        }
        self.strokes
            .iter()
            .any(|stroke| stroke_intersects_rect(stroke, rect))
    }

    /// Remove all retained strokes intersecting `eraser_rect` using exact
    /// segment-rectangle intersection (handling sparse fast strokes whose
    /// endpoints lie outside `eraser_rect`).
    ///
    /// Returns the physical bounding rectangles of every removed stroke so the
    /// compositor can mark only the affected tiles dirty.
    pub fn erase_rect(&mut self, eraser_rect: RectI32) -> Vec<RectI32> {
        if eraser_rect.is_empty() || self.strokes.is_empty() {
            return Vec::new();
        }
        let mut removed_bounds = Vec::new();
        let mut write = 0usize;
        for read in 0..self.strokes.len() {
            if stroke_intersects_rect(&self.strokes[read], eraser_rect) {
                if let Some(b) = self.strokes[read].bounds() {
                    removed_bounds.push(RectI32::from_physical_rect(b));
                }
            } else {
                if write != read {
                    self.strokes.swap(write, read);
                }
                write += 1;
            }
        }
        if write != self.strokes.len() {
            self.strokes.truncate(write);
            self.generation = self.generation.wrapping_add(1);
        }
        removed_bounds
    }

    /// Remove all retained strokes intersecting a circular rubber tip at
    /// `(cx, cy)` with `radius`, returning removed strokes' bounding rectangles.
    pub fn erase_circle(&mut self, cx: i32, cy: i32, radius: i32) -> Vec<RectI32> {
        if radius <= 0 || self.strokes.is_empty() {
            return Vec::new();
        }
        let query_aabb = RectI32::new(cx - radius, cy - radius, radius * 2 + 1, radius * 2 + 1);
        let mut removed_bounds = Vec::new();
        let mut write = 0usize;
        for read in 0..self.strokes.len() {
            if stroke_intersects_circle(&self.strokes[read], cx as f32, cy as f32, radius as f32, query_aabb) {
                if let Some(b) = self.strokes[read].bounds() {
                    removed_bounds.push(RectI32::from_physical_rect(b));
                }
            } else {
                if write != read {
                    self.strokes.swap(write, read);
                }
                write += 1;
            }
        }
        if write != self.strokes.len() {
            self.strokes.truncate(write);
            self.generation = self.generation.wrapping_add(1);
        }
        removed_bounds
    }

    /// Remove all retained strokes intersecting a swept rubber eraser segment
    /// `(x0, y0) -> (x1, y1)` of radius `radius`, returning removed strokes'
    /// bounding rectangles.
    pub fn erase_segment(
        &mut self,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        radius: i32,
    ) -> Vec<RectI32> {
        if radius <= 0 || self.strokes.is_empty() {
            return Vec::new();
        }
        let min_x = x0.min(x1) - radius;
        let min_y = y0.min(y1) - radius;
        let max_x = x0.max(x1) + radius + 1;
        let max_y = y0.max(y1) + radius + 1;
        let query_aabb = RectI32::from_ltrb(min_x, min_y, max_x, max_y);
        let mut removed_bounds = Vec::new();
        let mut write = 0usize;
        for read in 0..self.strokes.len() {
            if stroke_intersects_capsule(
                &self.strokes[read],
                x0 as f32,
                y0 as f32,
                x1 as f32,
                y1 as f32,
                radius as f32,
                query_aabb,
            ) {
                if let Some(b) = self.strokes[read].bounds() {
                    removed_bounds.push(RectI32::from_physical_rect(b));
                }
            } else {
                if write != read {
                    self.strokes.swap(write, read);
                }
                write += 1;
            }
        }
        if write != self.strokes.len() {
            self.strokes.truncate(write);
            self.generation = self.generation.wrapping_add(1);
        }
        removed_bounds
    }

    /// Rasterize all retained pen strokes overlapping `clip` onto `surface`,
    /// strictly clipped to `clip`. Returns `true` if at least one stroke
    /// overlapped `clip`.
    pub fn rasterize_clipped(&self, surface: &mut PhysicalSurface<'_>, clip: RectI32) -> bool {
        let clip = clip.intersect(surface.bounds());
        if clip.is_empty() || self.strokes.is_empty() {
            return false;
        }
        let mut drew_any = false;
        for stroke in &self.strokes {
            if stroke.tool != StylusTool::Pen || stroke.points.is_empty() {
                continue;
            }
            let Some(bounds) = stroke.bounds() else {
                continue;
            };
            if !RectI32::from_physical_rect(bounds).overlaps(clip) {
                continue;
            }
            rasterize_pen_stroke_clipped(surface, stroke, clip);
            drew_any = true;
        }
        drew_any
    }
}

/// Summary of a single [`LayerCompositor::composite`] pass.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CompositeReport {
    /// Total number of `64x64` tiles re-composited in this frame.
    pub dirty_tile_count: usize,
    /// Number of dirty tiles completely occluded by an opaque [`ModalBarrier`]
    /// (allowing lower layers to be skipped).
    pub tiles_occluded_by_modal: usize,
    /// Number of dirty tiles in which retained [`InkStrokeOverlay`] strokes
    /// were replayed in the single compositing pass.
    pub ink_tiles_replayed: usize,
    /// Coalesced 4px-aligned physical dirty rectangles for EPDC submission.
    pub dirty_rects: Vec<PhysicalRect>,
}

/// Explicit 4-layer dirty-tile compositor (`Content -> InkVector -> ChromeOverlay -> Modal`).
pub struct LayerCompositor {
    width: u32,
    height: u32,
    tiles_x: u32,
    tiles_y: u32,
    background: Gray,
    content: DisplayList,
    ink: InkStrokeOverlay,
    chrome: DisplayList,
    modal: DisplayList,
    modal_barrier: Option<ModalBarrier>,
    content_hashes: Vec<u64>,
    chrome_hashes: Vec<u64>,
    modal_hashes: Vec<u64>,
    scratch_hashes: Vec<u64>,
    dirty_tiles: Vec<bool>,
    layer_changed: [bool; LayerId::COUNT],
    initialized: bool,
}

impl LayerCompositor {
    /// Create a new 4-layer compositor covering a `(width, height)` physical canvas.
    pub fn new(width: u32, height: u32) -> Self {
        let tiles_x = width.div_ceil(TILE_SIZE);
        let tiles_y = height.div_ceil(TILE_SIZE);
        let tile_count = (tiles_x as usize).saturating_mul(tiles_y as usize);
        Self {
            width,
            height,
            tiles_x,
            tiles_y,
            background: Gray::WHITE,
            content: DisplayList::new(),
            ink: InkStrokeOverlay::new(),
            chrome: DisplayList::new(),
            modal: DisplayList::new(),
            modal_barrier: None,
            content_hashes: vec![FNV_OFFSET_BASIS; tile_count],
            chrome_hashes: vec![FNV_OFFSET_BASIS; tile_count],
            modal_hashes: vec![FNV_OFFSET_BASIS; tile_count],
            scratch_hashes: vec![FNV_OFFSET_BASIS; tile_count],
            dirty_tiles: vec![true; tile_count],
            layer_changed: [true; LayerId::COUNT],
            initialized: false,
        }
    }

    /// Resize the compositor tile grid, marking all tiles dirty.
    pub fn resize(&mut self, width: u32, height: u32) {
        if self.width == width && self.height == height {
            return;
        }
        self.width = width;
        self.height = height;
        self.tiles_x = width.div_ceil(TILE_SIZE);
        self.tiles_y = height.div_ceil(TILE_SIZE);
        let tile_count = (self.tiles_x as usize).saturating_mul(self.tiles_y as usize);
        self.content_hashes.clear();
        self.content_hashes.resize(tile_count, FNV_OFFSET_BASIS);
        self.chrome_hashes.clear();
        self.chrome_hashes.resize(tile_count, FNV_OFFSET_BASIS);
        self.modal_hashes.clear();
        self.modal_hashes.resize(tile_count, FNV_OFFSET_BASIS);
        self.scratch_hashes.clear();
        self.scratch_hashes.resize(tile_count, FNV_OFFSET_BASIS);
        self.dirty_tiles.clear();
        self.dirty_tiles.resize(tile_count, true);
        self.layer_changed = [true; LayerId::COUNT];
        self.initialized = false;
    }

    #[inline]
    pub const fn width(&self) -> u32 {
        self.width
    }

    #[inline]
    pub const fn height(&self) -> u32 {
        self.height
    }

    #[inline]
    pub const fn tiles_x(&self) -> u32 {
        self.tiles_x
    }

    #[inline]
    pub const fn tiles_y(&self) -> u32 {
        self.tiles_y
    }

    #[inline]
    pub fn tile_count(&self) -> usize {
        self.dirty_tiles.len()
    }

    #[inline]
    pub const fn background(&self) -> Gray {
        self.background
    }

    /// Update the fallback background luma cleared before [`LayerId::Content`]
    /// when a dirty tile is not fully covered by an opaque content command.
    pub fn set_background(&mut self, color: Gray) {
        if self.background != color {
            self.background = color;
            self.mark_all_dirty();
        }
    }

    /// Borrow the [`DisplayList`] backing `Content`, `ChromeOverlay`, or `Modal`.
    /// Returns `None` for [`LayerId::InkVector`], which uses [`Self::ink`].
    pub fn display_list(&self, layer: LayerId) -> Option<&DisplayList> {
        match layer {
            LayerId::Content => Some(&self.content),
            LayerId::InkVector => None,
            LayerId::ChromeOverlay => Some(&self.chrome),
            LayerId::Modal => Some(&self.modal),
        }
    }

    /// Mutably borrow the [`DisplayList`] for `Content`, `ChromeOverlay`, or
    /// `Modal`, flagging that layer for per-tile hash diffing on the next
    /// [`Self::composite`].
    pub fn display_list_mut(&mut self, layer: LayerId) -> Option<&mut DisplayList> {
        match layer {
            LayerId::Content => {
                self.layer_changed[LayerId::Content.index()] = true;
                Some(&mut self.content)
            }
            LayerId::InkVector => None,
            LayerId::ChromeOverlay => {
                self.layer_changed[LayerId::ChromeOverlay.index()] = true;
                Some(&mut self.chrome)
            }
            LayerId::Modal => {
                self.layer_changed[LayerId::Modal.index()] = true;
                Some(&mut self.modal)
            }
        }
    }

    /// Replace the [`DisplayList`] for `Content`, `ChromeOverlay`, or `Modal`.
    pub fn set_display_list(&mut self, layer: LayerId, dl: DisplayList) {
        match layer {
            LayerId::Content => {
                self.content = dl;
                self.layer_changed[LayerId::Content.index()] = true;
            }
            LayerId::InkVector => {}
            LayerId::ChromeOverlay => {
                self.chrome = dl;
                self.layer_changed[LayerId::ChromeOverlay.index()] = true;
            }
            LayerId::Modal => {
                self.modal = dl;
                self.layer_changed[LayerId::Modal.index()] = true;
            }
        }
    }

    /// Borrow the retained [`InkStrokeOverlay`] for [`LayerId::InkVector`].
    #[inline]
    pub fn ink(&self) -> &InkStrokeOverlay {
        &self.ink
    }

    /// Append a retained pen stroke to [`LayerId::InkVector`] and dirty only the
    /// `64x64` tiles intersecting its bounding box.
    pub fn push_ink_stroke(&mut self, stroke: StylusStroke) {
        if let Some(bounds) = self.ink.push_stroke(stroke) {
            self.mark_dirty_rect(LayerId::InkVector, bounds);
        }
    }

    /// Erase all strokes intersecting `eraser_rect` by exact segment-rect
    /// intersection, dirtying only the erased strokes' bounding tiles.
    /// Returns the number of erased strokes.
    pub fn erase_ink_rect(&mut self, eraser_rect: RectI32) -> usize {
        let removed = self.ink.erase_rect(eraser_rect);
        let count = removed.len();
        for rect in removed {
            self.mark_dirty_rect(LayerId::InkVector, rect);
        }
        count
    }

    /// Erase all strokes intersecting the circular rubber tip `(cx, cy, radius)`,
    /// dirtying only the erased strokes' bounding tiles.
    pub fn erase_ink_circle(&mut self, cx: i32, cy: i32, radius: i32) -> usize {
        let removed = self.ink.erase_circle(cx, cy, radius);
        let count = removed.len();
        for rect in removed {
            self.mark_dirty_rect(LayerId::InkVector, rect);
        }
        count
    }

    /// Erase all strokes intersecting a dragged rubber segment
    /// `(x0, y0) -> (x1, y1)` of radius `radius`, dirtying only affected tiles.
    pub fn erase_ink_segment(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, radius: i32) -> usize {
        let removed = self.ink.erase_segment(x0, y0, x1, y1, radius);
        let count = removed.len();
        for rect in removed {
            self.mark_dirty_rect(LayerId::InkVector, rect);
        }
        count
    }

    /// Clear all retained ink strokes and dirty the previously inked region.
    pub fn clear_ink(&mut self) {
        if let Some(bounds) = self.ink.clear() {
            self.mark_dirty_rect(LayerId::InkVector, bounds);
        }
    }

    #[inline]
    pub const fn modal_barrier(&self) -> Option<ModalBarrier> {
        self.modal_barrier
    }

    /// Configure or remove the active [`ModalBarrier`], dirtying both the old
    /// and new barrier rectangles so lower layers mask or restore cleanly.
    pub fn set_modal_barrier(&mut self, barrier: Option<ModalBarrier>) {
        if self.modal_barrier == barrier {
            return;
        }
        if let Some(prev) = self.modal_barrier {
            self.mark_dirty_rect(LayerId::Modal, prev.rect);
        }
        if let Some(next) = barrier {
            self.mark_dirty_rect(LayerId::Modal, next.rect);
        }
        self.modal_barrier = barrier;
    }

    /// Explicitly mark all `64x64` tiles overlapping `rect` dirty.
    pub fn mark_dirty_rect(&mut self, layer: LayerId, rect: RectI32) {
        let _ = layer;
        let screen = RectI32::new(0, 0, self.width as i32, self.height as i32);
        let vis = rect.intersect(screen);
        if vis.is_empty() || self.tiles_x == 0 || self.tiles_y == 0 {
            return;
        }
        let tx0 = (vis.x as u32) / TILE_SIZE;
        let ty0 = (vis.y as u32) / TILE_SIZE;
        let tx1 = (((vis.right() - 1) as u32) / TILE_SIZE).min(self.tiles_x - 1);
        let ty1 = (((vis.bottom() - 1) as u32) / TILE_SIZE).min(self.tiles_y - 1);
        for ty in ty0..=ty1 {
            let row = (ty as usize) * (self.tiles_x as usize);
            for tx in tx0..=tx1 {
                self.dirty_tiles[row + (tx as usize)] = true;
            }
        }
    }

    /// Mark every tile in the canvas dirty.
    pub fn mark_all_dirty(&mut self) {
        self.dirty_tiles.fill(true);
    }

    /// Number of tiles currently queued as dirty prior to [`Self::composite`].
    pub fn dirty_tile_count(&self) -> usize {
        self.dirty_tiles.iter().filter(|&&d| d).count()
    }

    /// Diff any modified layers against their previous per-tile hashes and
    /// composite every dirty `64x64` tile in a single pass
    /// (`Content -> InkVector -> ChromeOverlay -> Modal`) into `surface`.
    pub fn composite(
        &mut self,
        surface: &mut PhysicalSurface<'_>,
        fonts: &mut FontRegistry,
        scale: u32,
    ) -> CompositeReport {
        if self.width == 0 || self.height == 0 || self.dirty_tiles.is_empty() {
            return CompositeReport::default();
        }

        if self.layer_changed[LayerId::Content.index()] {
            hash_display_list_tiles(
                &self.content,
                self.width,
                self.height,
                self.tiles_x,
                self.tiles_y,
                &mut self.scratch_hashes,
            );
            diff_hashes_into_dirty(&self.scratch_hashes, &mut self.content_hashes, &mut self.dirty_tiles);
            self.layer_changed[LayerId::Content.index()] = false;
        }
        if self.layer_changed[LayerId::ChromeOverlay.index()] {
            hash_display_list_tiles(
                &self.chrome,
                self.width,
                self.height,
                self.tiles_x,
                self.tiles_y,
                &mut self.scratch_hashes,
            );
            diff_hashes_into_dirty(&self.scratch_hashes, &mut self.chrome_hashes, &mut self.dirty_tiles);
            self.layer_changed[LayerId::ChromeOverlay.index()] = false;
        }
        if self.layer_changed[LayerId::Modal.index()] {
            hash_display_list_tiles(
                &self.modal,
                self.width,
                self.height,
                self.tiles_x,
                self.tiles_y,
                &mut self.scratch_hashes,
            );
            diff_hashes_into_dirty(&self.scratch_hashes, &mut self.modal_hashes, &mut self.dirty_tiles);
            self.layer_changed[LayerId::Modal.index()] = false;
        }

        if !self.initialized {
            self.dirty_tiles.fill(true);
            self.initialized = true;
        }

        let screen = RectI32::new(0, 0, self.width as i32, self.height as i32)
            .intersect(surface.bounds());
        let mut report = CompositeReport::default();

        for ty in 0..self.tiles_y {
            let row = (ty as usize) * (self.tiles_x as usize);
            let mut run_start: Option<u32> = None;

            for tx in 0..=self.tiles_x {
                let is_dirty = tx < self.tiles_x && self.dirty_tiles[row + (tx as usize)];
                if is_dirty {
                    if run_start.is_none() {
                        run_start = Some(tx);
                    }
                    let tile_rect = RectI32::new(
                        (tx * TILE_SIZE) as i32,
                        (ty * TILE_SIZE) as i32,
                        TILE_SIZE as i32,
                        TILE_SIZE as i32,
                    )
                    .intersect(screen);
                    if !tile_rect.is_empty() {
                        report.dirty_tile_count += 1;
                        self.composite_tile(
                            surface,
                            tile_rect,
                            fonts,
                            scale,
                            &mut report,
                        );
                    }
                } else if let Some(start_tx) = run_start.take() {
                    let run_rect = RectI32::new(
                        (start_tx * TILE_SIZE) as i32,
                        (ty * TILE_SIZE) as i32,
                        ((tx - start_tx) * TILE_SIZE) as i32,
                        TILE_SIZE as i32,
                    )
                    .intersect(screen);
                    if !run_rect.is_empty() {
                        let aligned = align_rect_4px(
                            run_rect.to_physical_rect(),
                            surface.width(),
                            surface.height(),
                        );
                        if aligned.width > 0 && aligned.height > 0 {
                            coalesce_rect(&mut report.dirty_rects, aligned);
                        }
                    }
                }
            }
        }

        self.dirty_tiles.fill(false);
        report
    }

    fn composite_tile(
        &self,
        surface: &mut PhysicalSurface<'_>,
        tile_rect: RectI32,
        fonts: &mut FontRegistry,
        scale: u32,
        report: &mut CompositeReport,
    ) {
        let tile_phys = [tile_rect.to_physical_rect()];

        // Fast path: if an opaque modal barrier covers the entire tile, mask
        // lower layers without wasting cycles rendering Content/Ink/Chrome.
        if let Some(barrier) = self.modal_barrier
            && let ModalMask::Opaque(color) = barrier.mask
            && barrier.rect.intersect(tile_rect) == tile_rect
        {
            surface.fill_rect(tile_rect, tile_rect, color, 0);
            if !self.modal.is_empty() {
                surface.render_display_list(&self.modal, &tile_phys, fonts, scale);
            }
            report.tiles_occluded_by_modal += 1;
            return;
        }

        // Layer 0: Content (clear to background only if Content lacks an opaque cover).
        if !display_list_opaquely_covers(&self.content, tile_rect) {
            surface.fill_rect(tile_rect, tile_rect, self.background, 0);
        }
        if !self.content.is_empty() {
            surface.render_display_list(&self.content, &tile_phys, fonts, scale);
        }

        // Layer 1: InkVector (retained strokes clipped to tile_rect).
        if self.ink.rasterize_clipped(surface, tile_rect) {
            report.ink_tiles_replayed += 1;
        }

        // Layer 2: ChromeOverlay (toolbars/headers/toasts painted over ink).
        if !self.chrome.is_empty() {
            surface.render_display_list(&self.chrome, &tile_phys, fonts, scale);
        }

        // Layer 3: Modal barrier mask + Modal display list.
        if let Some(barrier) = self.modal_barrier {
            let masked = barrier.rect.intersect(tile_rect);
            if !masked.is_empty() {
                apply_modal_mask(surface, masked, barrier.mask);
            }
        }
        if !self.modal.is_empty() {
            surface.render_display_list(&self.modal, &tile_phys, fonts, scale);
        }
    }
}

fn apply_modal_mask(surface: &mut PhysicalSurface<'_>, rect: RectI32, mask: ModalMask) {
    match mask {
        ModalMask::Opaque(color) => {
            surface.fill_rect(rect, rect, color, 0);
        }
        ModalMask::Scrim { color, step } => {
            let step = i32::from(step.max(2));
            let luma = color.luma();
            for y in rect.y..rect.bottom() {
                for x in rect.x..rect.right() {
                    if (x + y).rem_euclid(step) == 0 {
                        surface.put_luma(x, y, luma);
                    }
                }
            }
        }
        ModalMask::Dim { color, alpha } => {
            if alpha == 0 {
                return;
            }
            if alpha == 255 {
                surface.fill_rect(rect, rect, color, 0);
                return;
            }
            let luma = color.luma();
            for y in rect.y..rect.bottom() {
                for x in rect.x..rect.right() {
                    surface.blend_luma(x, y, luma, alpha);
                }
            }
        }
    }
}

fn display_list_opaquely_covers(dl: &DisplayList, rect: RectI32) -> bool {
    for tagged in dl.commands() {
        if tagged.clip.intersect(rect) != rect {
            continue;
        }
        match &tagged.cmd {
            PaintCmd::FillRect {
                rect: r, radius: 0, ..
            } if r.intersect(rect) == rect => return true,
            PaintCmd::DrawImage { dst, image, .. }
                if image.is_valid() && dst.intersect(rect) == rect =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn coalesce_rect(rects: &mut Vec<PhysicalRect>, next: PhysicalRect) {
    // Merge vertically adjacent runs with identical horizontal spans for compact EPDC rects.
    if let Some(last) = rects.iter_mut().rev().find(|r| {
        r.x == next.x && r.width == next.width && (r.y + r.height as i32) == next.y
    }) {
        last.height = last.height.saturating_add(next.height);
        return;
    }
    rects.push(next);
}

#[inline]
fn fnv_mix_u64(mut hash: u64, val: u64) -> u64 {
    hash ^= val;
    hash.wrapping_mul(FNV_PRIME)
}

#[inline]
fn fnv_mix_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

fn hash_tagged_cmd(dl: &DisplayList, tagged: &TaggedCmd) -> u64 {
    let mut h = FNV_OFFSET_BASIS;
    h = fnv_mix_u64(h, tagged.class as u64);
    h = fnv_mix_u64(h, (tagged.bounds.x as u32 as u64) | ((tagged.bounds.y as u32 as u64) << 32));
    h = fnv_mix_u64(h, (tagged.bounds.w as u32 as u64) | ((tagged.bounds.h as u32 as u64) << 32));
    h = fnv_mix_u64(h, (tagged.clip.x as u32 as u64) | ((tagged.clip.y as u32 as u64) << 32));
    h = fnv_mix_u64(h, (tagged.clip.w as u32 as u64) | ((tagged.clip.h as u32 as u64) << 32));
    match &tagged.cmd {
        PaintCmd::FillRect {
            rect,
            color,
            radius,
        } => {
            h = fnv_mix_u64(h, 1);
            h = fnv_mix_u64(h, (rect.x as u32 as u64) | ((rect.y as u32 as u64) << 32));
            h = fnv_mix_u64(h, (rect.w as u32 as u64) | ((rect.h as u32 as u64) << 32));
            h = fnv_mix_u64(h, u64::from(color.luma()) | (u64::from(*radius) << 8));
        }
        PaintCmd::StrokeRect {
            rect,
            color,
            width,
            radius,
            dashed,
            dash_len,
            dash_gap,
        } => {
            h = fnv_mix_u64(h, 2);
            h = fnv_mix_u64(h, (rect.x as u32 as u64) | ((rect.y as u32 as u64) << 32));
            h = fnv_mix_u64(h, (rect.w as u32 as u64) | ((rect.h as u32 as u64) << 32));
            h = fnv_mix_u64(
                h,
                u64::from(color.luma())
                    | (u64::from(*width) << 8)
                    | (u64::from(*radius) << 24)
                    | (u64::from(*dashed) << 40),
            );
            h = fnv_mix_u64(h, u64::from(*dash_len) | (u64::from(*dash_gap) << 16));
        }
        PaintCmd::DrawText {
            rect,
            text_start,
            text_len,
            style,
            binary_only,
        } => {
            h = fnv_mix_u64(h, 3);
            h = fnv_mix_u64(h, (rect.x as u32 as u64) | ((rect.y as u32 as u64) << 32));
            h = fnv_mix_u64(h, (rect.w as u32 as u64) | ((rect.h as u32 as u64) << 32));
            h = fnv_mix_u64(
                h,
                u64::from(style.size_px)
                    | (u64::from(style.color.luma()) << 16)
                    | (u64::from(style.bold) << 24)
                    | (u64::from(*binary_only) << 25)
                    | ((style.font as u64) << 26)
                    | ((style.align as u64) << 28)
                    | (u64::from(style.max_lines) << 32),
            );
            h = fnv_mix_bytes(h, dl.text_slice(*text_start, *text_len).as_bytes());
        }
        PaintCmd::DrawIcon {
            rect,
            icon,
            color,
            active,
            binary_only,
        } => {
            h = fnv_mix_u64(h, 4);
            h = fnv_mix_u64(h, (rect.x as u32 as u64) | ((rect.y as u32 as u64) << 32));
            h = fnv_mix_u64(h, (rect.w as u32 as u64) | ((rect.h as u32 as u64) << 32));
            h = fnv_mix_u64(
                h,
                (*icon as u64)
                    | (u64::from(color.luma()) << 16)
                    | (u64::from(*active) << 24)
                    | (u64::from(*binary_only) << 25),
            );
        }
        PaintCmd::DrawImage {
            dst,
            src_crop,
            image,
        } => {
            h = fnv_mix_u64(h, 5);
            h = fnv_mix_u64(h, (dst.x as u32 as u64) | ((dst.y as u32 as u64) << 32));
            h = fnv_mix_u64(h, (dst.w as u32 as u64) | ((dst.h as u32 as u64) << 32));
            h = fnv_mix_u64(h, (src_crop.x as u32 as u64) | ((src_crop.y as u32 as u64) << 32));
            h = fnv_mix_u64(h, (src_crop.w as u32 as u64) | ((src_crop.h as u32 as u64) << 32));
            h = fnv_mix_u64(h, image.identity_ptr() as u64);
            h = fnv_mix_u64(h, image.generation);
            h = fnv_mix_u64(h, u64::from(image.width) | (u64::from(image.height) << 32));
        }
        PaintCmd::DrawTextPage {
            rect,
            source,
            page,
            config,
            font,
            color,
            spans,
        } => {
            h = fnv_mix_u64(h, 6);
            h = fnv_mix_u64(h, (rect.x as u32 as u64) | ((rect.y as u32 as u64) << 32));
            h = fnv_mix_u64(h, (rect.w as u32 as u64) | ((rect.h as u32 as u64) << 32));
            h = fnv_mix_u64(h, source.as_ptr() as usize as u64);
            h = fnv_mix_u64(h, source.len() as u64);
            h = fnv_mix_u64(h, page.lines.len() as u64);
            h = fnv_mix_u64(h, u64::from(config.font_size.to_bits()));
            h = fnv_mix_u64(h, (*font as u64) | (u64::from(color.luma()) << 8));
            h = fnv_mix_u64(h, spans.len() as u64);
        }
        PaintCmd::DrawInkStrokes {
            rect,
            strokes,
            ink_luma,
            paper_luma,
        } => {
            h = fnv_mix_u64(h, 7);
            h = fnv_mix_u64(h, (rect.x as u32 as u64) | ((rect.y as u32 as u64) << 32));
            h = fnv_mix_u64(h, (rect.w as u32 as u64) | ((rect.h as u32 as u64) << 32));
            h = fnv_mix_u64(h, u64::from(*ink_luma) | (u64::from(*paper_luma) << 8));
            h = fnv_mix_u64(h, strokes.len() as u64);
        }
    }
    h
}

fn hash_display_list_tiles(
    dl: &DisplayList,
    width: u32,
    height: u32,
    tiles_x: u32,
    tiles_y: u32,
    out_hashes: &mut [u64],
) {
    out_hashes.fill(FNV_OFFSET_BASIS);
    if tiles_x == 0 || tiles_y == 0 || dl.is_empty() {
        return;
    }
    let screen = RectI32::new(0, 0, width as i32, height as i32);
    for (cmd_idx, tagged) in dl.commands().iter().enumerate() {
        let vis = tagged.bounds.intersect(tagged.clip).intersect(screen);
        if vis.is_empty() {
            continue;
        }
        let cmd_hash = fnv_mix_u64(hash_tagged_cmd(dl, tagged), cmd_idx as u64);
        let tx0 = (vis.x as u32) / TILE_SIZE;
        let ty0 = (vis.y as u32) / TILE_SIZE;
        let tx1 = (((vis.right() - 1) as u32) / TILE_SIZE).min(tiles_x - 1);
        let ty1 = (((vis.bottom() - 1) as u32) / TILE_SIZE).min(tiles_y - 1);
        for ty in ty0..=ty1 {
            let row = (ty as usize) * (tiles_x as usize);
            for tx in tx0..=tx1 {
                let slot = &mut out_hashes[row + (tx as usize)];
                *slot = fnv_mix_u64(*slot, cmd_hash);
            }
        }
    }
}

fn diff_hashes_into_dirty(new_hashes: &[u64], prev_hashes: &mut [u64], dirty_tiles: &mut [bool]) {
    for ((&new_h, prev_h), dirty) in new_hashes
        .iter()
        .zip(prev_hashes.iter_mut())
        .zip(dirty_tiles.iter_mut())
    {
        if new_h != *prev_h {
            *prev_h = new_h;
            *dirty = true;
        }
    }
}

#[inline]
fn stroke_point_radius_px(stroke: &StylusStroke, pressure: u16) -> f32 {
    match stroke.tool {
        StylusTool::Rubber => f32::from(stroke.eraser_radius_q2) * 0.25,
        StylusTool::Pen => {
            let min_d = f32::from(stroke.min_width_q2) * 0.25;
            let max_d = f32::from(stroke.max_width_q2).max(f32::from(stroke.min_width_q2)) * 0.25;
            let t = if stroke.max_pressure == 0 {
                0.5
            } else {
                (f32::from(pressure) / f32::from(stroke.max_pressure)).clamp(0.0, 1.0)
            };
            ((min_d + (max_d - min_d) * t) * 0.5).max(0.5)
        }
    }
}

/// Exact Liang-Barsky slab test returning `true` iff the closed line segment
/// `(ax, ay) -> (bx, by)` intersects the axis-aligned rectangle `rect`.
pub fn segment_intersects_rect(ax: f32, ay: f32, bx: f32, by: f32, rect: RectI32) -> bool {
    if rect.is_empty() {
        return false;
    }
    let min_x = rect.x as f32;
    let max_x = rect.right() as f32;
    let min_y = rect.y as f32;
    let max_y = rect.bottom() as f32;

    let mut t_min = 0.0_f32;
    let mut t_max = 1.0_f32;

    let dx = bx - ax;
    if dx.abs() < 1e-6 {
        if ax < min_x || ax > max_x {
            return false;
        }
    } else {
        let inv = 1.0 / dx;
        let mut t1 = (min_x - ax) * inv;
        let mut t2 = (max_x - ax) * inv;
        if t1 > t2 {
            std::mem::swap(&mut t1, &mut t2);
        }
        t_min = t_min.max(t1);
        t_max = t_max.min(t2);
        if t_min > t_max {
            return false;
        }
    }

    let dy = by - ay;
    if dy.abs() < 1e-6 {
        if ay < min_y || ay > max_y {
            return false;
        }
    } else {
        let inv = 1.0 / dy;
        let mut t1 = (min_y - ay) * inv;
        let mut t2 = (max_y - ay) * inv;
        if t1 > t2 {
            std::mem::swap(&mut t1, &mut t2);
        }
        t_min = t_min.max(t1);
        t_max = t_max.min(t2);
        if t_min > t_max {
            return false;
        }
    }

    t_min <= t_max
}

/// Squared Euclidean distance from point `(px, py)` to closed segment `(ax, ay)-(bx, by)`.
pub fn point_segment_distance_sq(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let abx = bx - ax;
    let aby = by - ay;
    let len_sq = abx * abx + aby * aby;
    if len_sq <= 1e-6 {
        let dx = px - ax;
        let dy = py - ay;
        return dx * dx + dy * dy;
    }
    let t = (((px - ax) * abx + (py - ay) * aby) / len_sq).clamp(0.0, 1.0);
    let qx = ax + abx * t;
    let qy = ay + aby * t;
    let dx = px - qx;
    let dy = py - qy;
    dx * dx + dy * dy
}

/// Squared Euclidean distance between two closed 2D segments `A(a0, a1)` and `B(b0, b1)`.
pub fn segment_segment_distance_sq(
    a0x: f32,
    a0y: f32,
    a1x: f32,
    a1y: f32,
    b0x: f32,
    b0y: f32,
    b1x: f32,
    b1y: f32,
) -> f32 {
    if segments_cross(a0x, a0y, a1x, a1y, b0x, b0y, b1x, b1y) {
        return 0.0;
    }
    point_segment_distance_sq(a0x, a0y, b0x, b0y, b1x, b1y)
        .min(point_segment_distance_sq(a1x, a1y, b0x, b0y, b1x, b1y))
        .min(point_segment_distance_sq(b0x, b0y, a0x, a0y, a1x, a1y))
        .min(point_segment_distance_sq(b1x, b1y, a0x, a0y, a1x, a1y))
}

#[inline]
fn cross2d(ox: f32, oy: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    (ax - ox) * (by - oy) - (ay - oy) * (bx - ox)
}

#[inline]
fn on_segment_bbox(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> bool {
    px >= ax.min(bx) - 1e-5
        && px <= ax.max(bx) + 1e-5
        && py >= ay.min(by) - 1e-5
        && py <= ay.max(by) + 1e-5
}

fn segments_cross(
    a0x: f32,
    a0y: f32,
    a1x: f32,
    a1y: f32,
    b0x: f32,
    b0y: f32,
    b1x: f32,
    b1y: f32,
) -> bool {
    let d1 = cross2d(b0x, b0y, b1x, b1y, a0x, a0y);
    let d2 = cross2d(b0x, b0y, b1x, b1y, a1x, a1y);
    let d3 = cross2d(a0x, a0y, a1x, a1y, b0x, b0y);
    let d4 = cross2d(a0x, a0y, a1x, a1y, b1x, b1y);

    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
    {
        return true;
    }
    if d1.abs() <= 1e-5 && on_segment_bbox(a0x, a0y, b0x, b0y, b1x, b1y) {
        return true;
    }
    if d2.abs() <= 1e-5 && on_segment_bbox(a1x, a1y, b0x, b0y, b1x, b1y) {
        return true;
    }
    if d3.abs() <= 1e-5 && on_segment_bbox(b0x, b0y, a0x, a0y, a1x, a1y) {
        return true;
    }
    if d4.abs() <= 1e-5 && on_segment_bbox(b1x, b1y, a0x, a0y, a1x, a1y) {
        return true;
    }
    false
}

/// Test whether any segment (or single point) of `stroke`, expanded by its
/// pressure-mapped brush radius, intersects `rect`.
pub fn stroke_intersects_rect(stroke: &StylusStroke, rect: RectI32) -> bool {
    if rect.is_empty() || stroke.points.is_empty() {
        return false;
    }
    if let Some(bounds) = stroke.bounds()
        && !RectI32::from_physical_rect(bounds).overlaps(rect)
    {
        return false;
    }
    if stroke.points.len() == 1 {
        let p = stroke.points[0];
        let pad = stroke_point_radius_px(stroke, p.pressure).ceil() as i32;
        let expanded = RectI32::new(
            rect.x.saturating_sub(pad),
            rect.y.saturating_sub(pad),
            rect.w.saturating_add(pad * 2),
            rect.h.saturating_add(pad * 2),
        );
        return expanded.contains(p.x, p.y);
    }
    for pair in stroke.points.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let seg_r = stroke_point_radius_px(stroke, a.pressure)
            .max(stroke_point_radius_px(stroke, b.pressure));
        let pad = seg_r.ceil() as i32;
        let expanded = RectI32::new(
            rect.x.saturating_sub(pad),
            rect.y.saturating_sub(pad),
            rect.w.saturating_add(pad * 2),
            rect.h.saturating_add(pad * 2),
        );
        if segment_intersects_rect(a.x as f32, a.y as f32, b.x as f32, b.y as f32, expanded) {
            return true;
        }
    }
    false
}

fn stroke_intersects_circle(
    stroke: &StylusStroke,
    cx: f32,
    cy: f32,
    radius: f32,
    query_aabb: RectI32,
) -> bool {
    if stroke.points.is_empty() {
        return false;
    }
    if let Some(bounds) = stroke.bounds()
        && !RectI32::from_physical_rect(bounds).overlaps(query_aabb)
    {
        return false;
    }
    if stroke.points.len() == 1 {
        let p = stroke.points[0];
        let r = radius + stroke_point_radius_px(stroke, p.pressure);
        let dx = p.x as f32 - cx;
        let dy = p.y as f32 - cy;
        return dx * dx + dy * dy <= r * r;
    }
    for pair in stroke.points.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let r = radius
            + stroke_point_radius_px(stroke, a.pressure)
                .max(stroke_point_radius_px(stroke, b.pressure));
        if point_segment_distance_sq(cx, cy, a.x as f32, a.y as f32, b.x as f32, b.y as f32)
            <= r * r
        {
            return true;
        }
    }
    false
}

fn stroke_intersects_capsule(
    stroke: &StylusStroke,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
    query_aabb: RectI32,
) -> bool {
    if stroke.points.is_empty() {
        return false;
    }
    if let Some(bounds) = stroke.bounds()
        && !RectI32::from_physical_rect(bounds).overlaps(query_aabb)
    {
        return false;
    }
    if stroke.points.len() == 1 {
        let p = stroke.points[0];
        let r = radius + stroke_point_radius_px(stroke, p.pressure);
        return point_segment_distance_sq(p.x as f32, p.y as f32, x0, y0, x1, y1) <= r * r;
    }
    for pair in stroke.points.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let r = radius
            + stroke_point_radius_px(stroke, a.pressure)
                .max(stroke_point_radius_px(stroke, b.pressure));
        if segment_segment_distance_sq(
            a.x as f32,
            a.y as f32,
            b.x as f32,
            b.y as f32,
            x0,
            y0,
            x1,
            y1,
        ) <= r * r
        {
            return true;
        }
    }
    false
}

fn rasterize_pen_stroke_clipped(
    surface: &mut PhysicalSurface<'_>,
    stroke: &StylusStroke,
    clip: RectI32,
) {
    let n = stroke.points.len();
    if n == 0 {
        return;
    }
    if n == 1 {
        let p = stroke.points[0];
        let r = stroke_point_radius_px(stroke, p.pressure);
        stamp_aa_pen_disc(surface, p.x as f32, p.y as f32, r, stroke.ink_luma, clip);
        return;
    }
    for i in 0..(n - 1) {
        let p0 = stroke.points[i.saturating_sub(1)];
        let p1 = stroke.points[i];
        let p2 = stroke.points[i + 1];
        let p3 = stroke.points[(i + 2).min(n - 1)];
        let r0 = stroke_point_radius_px(stroke, p0.pressure);
        let r1 = stroke_point_radius_px(stroke, p1.pressure);
        let r2 = stroke_point_radius_px(stroke, p2.pressure);
        let r3 = stroke_point_radius_px(stroke, p3.pressure);
        let seg_r = r0.max(r1).max(r2).max(r3);
        let pad = seg_r.ceil() as i32 + 2;
        let seg_box = RectI32::from_ltrb(
            p1.x.min(p2.x) - pad,
            p1.y.min(p2.y) - pad,
            p1.x.max(p2.x) + pad + 1,
            p1.y.max(p2.y) + pad + 1,
        );
        if !seg_box.overlaps(clip) {
            continue;
        }
        let dx = (p2.x - p1.x) as f32;
        let dy = (p2.y - p1.y) as f32;
        let dist = (dx * dx + dy * dy).sqrt();
        let steps = (dist / 0.75).ceil().clamp(1.0, 256.0) as usize;
        let start_step = if i == 0 { 0 } else { 1 };
        for step in start_step..=steps {
            let u = (step as f32) / (steps as f32);
            let x = catmull_rom(p0.x as f32, p1.x as f32, p2.x as f32, p3.x as f32, u);
            let y = catmull_rom(p0.y as f32, p1.y as f32, p2.y as f32, p3.y as f32, u);
            let r = catmull_rom(r0, r1, r2, r3, u).max(0.5);
            stamp_aa_pen_disc(surface, x, y, r, stroke.ink_luma, clip);
        }
    }
}

fn stamp_aa_pen_disc(
    surface: &mut PhysicalSurface<'_>,
    cx: f32,
    cy: f32,
    radius: f32,
    ink_luma: u8,
    clip: RectI32,
) {
    let r = radius.max(0.5);
    let outer = r + 0.75;
    let x0 = ((cx - outer).floor() as i32).max(clip.x);
    let y0 = ((cy - outer).floor() as i32).max(clip.y);
    let x1 = ((cx + outer).ceil() as i32).min(clip.right() - 1);
    let y1 = ((cy + outer).ceil() as i32).min(clip.bottom() - 1);
    if x1 < x0 || y1 < y0 {
        return;
    }
    let inner = (r - 0.5).max(0.0);
    let inner_sq = inner * inner;
    let outer_sq = outer * outer;
    let aa_span = (outer - inner).max(0.001);
    for y in y0..=y1 {
        let dy = (y as f32) - cy;
        let dy_sq = dy * dy;
        for x in x0..=x1 {
            let dx = (x as f32) - cx;
            let dist_sq = dx * dx + dy_sq;
            if dist_sq <= inner_sq {
                surface.put_luma(x, y, ink_luma);
            } else if dist_sq < outer_sq {
                let dist = dist_sq.sqrt();
                let cov = ((outer - dist) / aa_span).clamp(0.0, 1.0);
                let alpha = (cov * 255.0).round() as u8;
                surface.blend_luma(x, y, ink_luma, alpha);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stylus::StylusPoint;
    use crate::surface::Rotation;

    fn make_pen_stroke(points: &[(i32, i32)], width_px: f32, luma: u8) -> StylusStroke {
        let mut stroke = StylusStroke::new(StylusTool::Pen, 4095, width_px, width_px, 14.0, luma);
        for (idx, &(x, y)) in points.iter().enumerate() {
            stroke.push(StylusPoint {
                x,
                y,
                pressure: 2048,
                tilt_x: 0,
                tilt_y: 0,
                time_ms: (idx as u64) * 10,
            });
        }
        stroke
    }

    fn fill_cmd(rect: RectI32, color: Gray) -> TaggedCmd {
        TaggedCmd {
            cmd: PaintCmd::FillRect {
                rect,
                color,
                radius: 0,
            },
            bounds: rect,
            clip: rect,
            class: color.surface_class(),
        }
    }

    #[test]
    fn chrome_repaint_over_inked_tiles_preserves_ink_in_single_pass() {
        let (w, h) = (256u32, 256u32);
        let mut fb = vec![0xFFu8; (w * h) as usize];
        let mut surface = PhysicalSurface::new(&mut fb, w, h, w as usize, Rotation::Deg0, false);
        let mut fonts = FontRegistry::new_fallback();
        let mut comp = LayerCompositor::new(w, h);

        // Layer 0 (Content): warm paper gray background with a dark book block.
        let mut content = DisplayList::new();
        content.push(fill_cmd(RectI32::new(0, 0, 256, 256), Gray(0xEE)));
        content.push(fill_cmd(RectI32::new(20, 80, 200, 100), Gray(0xCC)));
        comp.set_display_list(LayerId::Content, content);

        // Layer 1 (InkVector): black horizontal stroke crossing y=100 from x=16..200.
        comp.push_ink_stroke(make_pen_stroke(&[(16, 100), (200, 100)], 6.0, 0x00));

        // Initial composite paints all 16 tiles (4x4).
        let r1 = comp.composite(&mut surface, &mut fonts, 2);
        assert_eq!(r1.dirty_tile_count, 16);
        assert!(r1.ink_tiles_replayed >= 3);
        assert_eq!(surface.get_luma(40, 100), Some(0x00));
        assert_eq!(surface.get_luma(120, 100), Some(0x00));

        // Layer 2 (ChromeOverlay): show a floating toolbar covering y=0..90 over the same tiles!
        // Note: tile row ty=1 covers y=64..128, which contains BOTH chrome (y=64..90) and ink (y=100)!
        let mut chrome_on = DisplayList::new();
        chrome_on.push(fill_cmd(RectI32::new(0, 0, 256, 90), Gray(0x44)));
        comp.set_display_list(LayerId::ChromeOverlay, chrome_on);

        let r2 = comp.composite(&mut surface, &mut fonts, 2);
        // Only the top 2 tile rows (y=0..128 -> 8 tiles) should be dirty; bottom 8 stay untouched.
        assert_eq!(r2.dirty_tile_count, 8);
        assert!(r2.ink_tiles_replayed > 0);
        // Chrome painted over y=70, while ink at y=100 inside the SAME dirty tile row is preserved!
        assert_eq!(surface.get_luma(120, 70), Some(0x44));
        assert_eq!(surface.get_luma(120, 100), Some(0x00));

        // Now paint chrome directly over the ink (y=80..120), then dismiss chrome:
        // ink must survive chrome appearance AND dismissal in a single pass with zero snapshot!
        let mut chrome_cover = DisplayList::new();
        chrome_cover.push(fill_cmd(RectI32::new(0, 80, 256, 40), Gray(0x66)));
        comp.set_display_list(LayerId::ChromeOverlay, chrome_cover);
        let _ = comp.composite(&mut surface, &mut fonts, 2);
        assert_eq!(surface.get_luma(120, 100), Some(0x66));

        // Dismiss chrome completely.
        comp.set_display_list(LayerId::ChromeOverlay, DisplayList::new());
        let r4 = comp.composite(&mut surface, &mut fonts, 2);
        assert!(r4.dirty_tile_count > 0);
        assert!(r4.ink_tiles_replayed >= 3);
        // Both underlying content (0xCC) and ink stroke (0x00) are restored in one pass!
        assert_eq!(surface.get_luma(120, 100), Some(0x00));
        assert_eq!(surface.get_luma(120, 120), Some(0xCC));
        assert_eq!(surface.get_luma(10, 10), Some(0xEE));
    }

    #[test]
    fn modal_barrier_masks_lower_layers_cleanly_and_restores_on_dismiss() {
        let (w, h) = (256u32, 256u32);
        let mut fb = vec![0xFFu8; (w * h) as usize];
        let mut surface = PhysicalSurface::new(&mut fb, w, h, w as usize, Rotation::Deg0, false);
        let mut fonts = FontRegistry::new_fallback();
        let mut comp = LayerCompositor::new(w, h);

        // Lower layers: Content + Ink + Chrome all active in the center.
        let mut content = DisplayList::new();
        content.push(fill_cmd(RectI32::new(0, 0, 256, 256), Gray(0xDD)));
        comp.set_display_list(LayerId::Content, content);
        comp.push_ink_stroke(make_pen_stroke(&[(40, 100), (220, 100)], 8.0, 0x00));
        let mut chrome = DisplayList::new();
        chrome.push(fill_cmd(RectI32::new(0, 0, 256, 40), Gray(0x33)));
        comp.set_display_list(LayerId::ChromeOverlay, chrome);

        let _ = comp.composite(&mut surface, &mut fonts, 2);
        assert_eq!(surface.get_luma(128, 100), Some(0x00)); // ink visible
        assert_eq!(surface.get_luma(100, 20), Some(0x33)); // chrome visible

        // Present an opaque modal barrier over [64..192, 64..192] with a bright modal dialog inside.
        let barrier_rect = RectI32::new(64, 64, 128, 128);
        comp.set_modal_barrier(Some(ModalBarrier::opaque(barrier_rect, Gray(0x88))));
        let mut modal_dl = DisplayList::new();
        modal_dl.push(fill_cmd(RectI32::new(96, 96, 64, 64), Gray(0xFF)));
        comp.set_display_list(LayerId::Modal, modal_dl);

        let r_modal = comp.composite(&mut surface, &mut fonts, 2);
        // Exactly the 2x2 tiles covered by [64..192, 64..192] are occluded by the opaque barrier!
        assert_eq!(r_modal.dirty_tile_count, 4);
        assert_eq!(r_modal.tiles_occluded_by_modal, 4);
        // Inside barrier outside dialog: opaque barrier color 0x88, ink completely masked!
        assert_eq!(surface.get_luma(72, 100), Some(0x88));
        // Inside dialog: dialog color 0xFF, ink completely masked!
        assert_eq!(surface.get_luma(128, 100), Some(0xFF));
        // Outside barrier: lower ink & chrome remain completely intact!
        assert_eq!(surface.get_luma(50, 100), Some(0x00));
        assert_eq!(surface.get_luma(100, 20), Some(0x33));

        // Dismiss modal barrier + modal display list -> lower ink & content cleanly restored.
        comp.set_modal_barrier(None);
        comp.set_display_list(LayerId::Modal, DisplayList::new());
        let r_restore = comp.composite(&mut surface, &mut fonts, 2);
        assert_eq!(r_restore.dirty_tile_count, 4);
        assert_eq!(r_restore.tiles_occluded_by_modal, 0);
        assert_eq!(surface.get_luma(128, 100), Some(0x00)); // ink restored!
        assert_eq!(surface.get_luma(128, 150), Some(0xDD)); // content restored!
    }

    #[test]
    fn rubber_eraser_removes_sparse_strokes_via_segment_rect_intersection() {
        let (w, h) = (320u32, 256u32);
        let mut fb = vec![0xFFu8; (w * h) as usize];
        let mut surface = PhysicalSurface::new(&mut fb, w, h, w as usize, Rotation::Deg0, false);
        let mut fonts = FontRegistry::new_fallback();
        let mut comp = LayerCompositor::new(w, h);

        let mut content = DisplayList::new();
        content.push(fill_cmd(RectI32::new(0, 0, 320, 256), Gray(0xFA)));
        comp.set_display_list(LayerId::Content, content);

        // Sparse fast stroke with ONLY TWO endpoints far apart: (10, 100) -> (300, 100).
        // A discrete-point-only eraser at the midpoint (150, 100) would completely miss this!
        let long_stroke = make_pen_stroke(&[(10, 100), (300, 100)], 6.0, 0x00);
        // Untouched stroke well below at y=200.
        let untouched_stroke = make_pen_stroke(&[(10, 200), (300, 200)], 6.0, 0x00);
        // Diagonal stroke passing through the eraser box (140..170, 85..115).
        let diag_stroke = make_pen_stroke(&[(100, 40), (210, 160)], 4.0, 0x00);

        comp.push_ink_stroke(long_stroke);
        comp.push_ink_stroke(untouched_stroke);
        comp.push_ink_stroke(diag_stroke);
        let _ = comp.composite(&mut surface, &mut fonts, 2);

        assert_eq!(comp.ink().len(), 3);
        assert_eq!(surface.get_luma(155, 100), Some(0x00));
        assert_eq!(surface.get_luma(155, 200), Some(0x00));

        // Rubber erase strictly at the midpoint (145..165, 90..110), nowhere near any endpoint!
        let erased = comp.erase_ink_rect(RectI32::new(145, 90, 20, 20));
        assert_eq!(erased, 2, "both long horizontal and diagonal strokes must be erased");
        assert_eq!(comp.ink().len(), 1, "untouched bottom stroke must remain");

        // Re-composite: erased stroke region restores underlying content (0xFA) with zero snapshot!
        let r = comp.composite(&mut surface, &mut fonts, 2);
        assert!(r.dirty_tile_count > 0);
        assert_eq!(surface.get_luma(155, 100), Some(0xFA));
        assert_eq!(surface.get_luma(30, 100), Some(0xFA));
        // Untouched stroke at y=200 remains black ink!
        assert_eq!(surface.get_luma(155, 200), Some(0x00));
    }

    #[test]
    fn segment_rect_and_swept_capsule_eraser_edge_cases() {
        // Direct segment-rect checks.
        let r = RectI32::new(100, 100, 20, 20);
        assert!(segment_intersects_rect(0.0, 110.0, 250.0, 110.0, r));
        assert!(segment_intersects_rect(110.0, 0.0, 110.0, 250.0, r));
        assert!(segment_intersects_rect(90.0, 115.0, 115.0, 90.0, r));
        assert!(!segment_intersects_rect(0.0, 0.0, 90.0, 90.0, r));
        assert!(!segment_intersects_rect(100.0, 50.0, 120.0, 50.0, r));

        // Swept rubber drag crossing a vertical 2-point stroke.
        let mut overlay = InkStrokeOverlay::new();
        overlay.push_stroke(make_pen_stroke(&[(100, 10), (100, 200)], 4.0, 0x00));
        overlay.push_stroke(make_pen_stroke(&[(250, 10), (250, 200)], 4.0, 0x00));
        let removed = overlay.erase_segment(50, 100, 150, 100, 8);
        assert_eq!(removed.len(), 1);
        assert_eq!(overlay.len(), 1);

        // Circle eraser misses distant stroke and hits nearby segment.
        let miss = overlay.erase_circle(100, 100, 10);
        assert!(miss.is_empty());
        let hit = overlay.erase_circle(254, 105, 8);
        assert_eq!(hit.len(), 1);
        assert!(overlay.is_empty());
    }
}
