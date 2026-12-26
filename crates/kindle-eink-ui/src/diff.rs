//! 64x64 physical tile-hashed incremental diff engine and E-ink EPDC waveform
//! arbitrator.
//!
//! Images are hashed strictly by `Arc::as_ptr` + `generation` + crop geometry
//! so full-screen manga/book pages incur O(tiles) metadata hashing and never
//! scan pixel buffers.

use std::collections::VecDeque;

use kindle_hw::refresh::{PhysicalRect, RefreshWaveform, SwipeDirection};

use crate::display_list::{DisplayList, PaintCmd};
use crate::types::{RectI32, RefreshIntent, SurfaceClass};

/// Tile edge size in physical pixels (`64x64`).
pub const TILE_SIZE: u32 = 64;
/// Maximum number of disjoint dirty rectangles emitted per frame.
pub const MAX_DAMAGE_RECTS: usize = 4;

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

const EMPTY_RECT: PhysicalRect = PhysicalRect {
    x: 0,
    y: 0,
    width: 0,
    height: 0,
};

const EMPTY_REGION: DamageRegion = DamageRegion {
    rect: EMPTY_RECT,
    class: SurfaceClass::Binary,
    waveform: RefreshWaveform::Auto,
    flashing: false,
    animation: None,
};

const MAX_SPLIT_REGIONS: usize = 16;

/// Single disjoint physical damage region paired with its own arbitrated EPDC
/// surface class, waveform, flashing mode, and optional swipe animation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DamageRegion {
    pub rect: PhysicalRect,
    pub class: SurfaceClass,
    pub waveform: RefreshWaveform,
    pub flashing: bool,
    pub animation: Option<SwipeDirection>,
}

impl DamageRegion {
    pub const fn empty() -> Self {
        EMPTY_REGION
    }

    #[inline]
    pub const fn area(&self) -> u64 {
        (self.rect.width as u64) * (self.rect.height as u64)
    }
}

/// Arbitrated physical damage regions and per-region EPDC waveform plan for one frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DamagePlan {
    pub rects: [PhysicalRect; MAX_DAMAGE_RECTS],
    pub rect_count: usize,
    pub regions: [DamageRegion; MAX_DAMAGE_RECTS],
    pub region_count: usize,
    pub max_class: SurfaceClass,
    pub waveform: RefreshWaveform,
    pub flashing: bool,
    pub animation: Option<SwipeDirection>,
    /// Bitmask (`1 << idx`) marking regions intentionally scheduled with
    /// hardware `EPDC_FLAG_FORCE_MONOCHROME` (e.g. `FastFirstScreen { fast_text: true }`
    /// or `FastUi` routing `UiGray`/`PhotoRaw` regions to fast `DU`).
    pub force_monochrome_mask: u8,
    /// Bitmask (`1 << idx`) marking non-flashing refinement regions (such as
    /// post-`DU` silent `GL16` refinement) that must pass `UPDATE_MODE_FULL` so
    /// MTK `hwtcon_v2` unconditionally re-drives unchanged framebuffer bytes
    /// into full 16-level grayscale without flashing.
    pub force_full_mask: u8,
}

impl DamagePlan {
    pub const fn empty() -> Self {
        Self {
            rects: [EMPTY_RECT; MAX_DAMAGE_RECTS],
            rect_count: 0,
            regions: [EMPTY_REGION; MAX_DAMAGE_RECTS],
            region_count: 0,
            max_class: SurfaceClass::Binary,
            waveform: RefreshWaveform::Auto,
            flashing: false,
            animation: None,
            force_monochrome_mask: 0,
            force_full_mask: 0,
        }
    }

    /// Construct a [`DamagePlan`] from up to [`MAX_DAMAGE_RECTS`] disjoint
    /// [`DamageRegion`]s, keeping summary fields synchronized as mirrors.
    pub fn from_regions(input: &[DamageRegion]) -> Self {
        Self::from_regions_with_masks(input, 0, 0)
    }

    /// Construct a [`DamagePlan`] with an explicit per-region
    /// `force_monochrome_mask` (`1 << idx` for intentional `EPDC_FLAG_FORCE_MONOCHROME`
    /// regions such as `FastFirstScreen { fast_text: true }` and `FastUi`).
    pub fn from_regions_with_force_mono(
        input: &[DamageRegion],
        force_monochrome_mask: u8,
    ) -> Self {
        Self::from_regions_with_masks(input, force_monochrome_mask, 0)
    }

    /// Construct a [`DamagePlan`] with explicit `force_monochrome_mask` and
    /// `force_full_mask` (`UPDATE_MODE_FULL` re-drive without flashing waveform).
    pub fn from_regions_with_masks(
        input: &[DamageRegion],
        force_monochrome_mask: u8,
        force_full_mask: u8,
    ) -> Self {
        let count = input.len().min(MAX_DAMAGE_RECTS);
        if count == 0 {
            return Self::empty();
        }
        let mut rects = [EMPTY_RECT; MAX_DAMAGE_RECTS];
        let mut regions = [EMPTY_REGION; MAX_DAMAGE_RECTS];
        let mut max_class = SurfaceClass::Binary;
        let mut waveform = input[0].waveform;
        let mut flashing = false;
        let mut animation = None;

        for (idx, &region) in input.iter().take(count).enumerate() {
            regions[idx] = region;
            rects[idx] = region.rect;
            max_class = max_class.max(region.class);
            if waveform_fidelity(region.waveform) > waveform_fidelity(waveform) {
                waveform = region.waveform;
            }
            flashing |= region.flashing;
            if animation.is_none() {
                animation = region.animation;
            }
        }

        let valid_bits = if count >= 8 { 0xFF } else { (1u8 << count) - 1 };
        Self {
            rects,
            rect_count: count,
            regions,
            region_count: count,
            max_class,
            waveform,
            flashing,
            animation,
            force_monochrome_mask: force_monochrome_mask & valid_bits,
            force_full_mask: force_full_mask & valid_bits,
        }
    }

    /// Return `true` iff region `idx` is explicitly marked for hardware
    /// `EPDC_FLAG_FORCE_MONOCHROME` (`FastFirstScreen { fast_text: true }` / `FastUi`).
    #[inline]
    pub const fn region_force_monochrome(&self, idx: usize) -> bool {
        idx < self.region_count && (self.force_monochrome_mask & (1u8 << idx)) != 0
    }

    /// Return `true` iff region `idx` must pass `UPDATE_MODE_FULL` to force an
    /// unconditional EPDC re-drive over unchanged framebuffer bytes (e.g. silent
    /// post-`DU` `GL16` refinement on MTK `hwtcon_v2`).
    #[inline]
    pub const fn region_force_full(&self, idx: usize) -> bool {
        idx < self.region_count && (self.force_full_mask & (1u8 << idx)) != 0
    }

    #[inline]
    pub fn active_rects(&self) -> &[PhysicalRect] {
        &self.rects[..self.rect_count]
    }

    #[inline]
    pub fn active_regions(&self) -> &[DamageRegion] {
        &self.regions[..self.region_count]
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.region_count == 0
    }

    /// Total physical pixels covered across all disjoint damage rectangles.
    pub fn dirty_area(&self) -> u64 {
        self.active_rects()
            .iter()
            .map(|r| u64::from(r.width) * u64::from(r.height))
            .sum()
    }

    /// Fraction of the full physical panel covered by this damage plan (`0.0..=1.0`).
    pub fn dirty_ratio(&self, total_w: u32, total_h: u32) -> f32 {
        let total = u64::from(total_w) * u64::from(total_h);
        if total == 0 {
            return 0.0;
        }
        (self.dirty_area() as f32) / (total as f32)
    }
}

/// Fidelity rank for EPDC waveforms: `A2 < DU < Auto < GL16 < Reagl < GC16`.
#[inline]
pub(crate) const fn waveform_fidelity(waveform: RefreshWaveform) -> u8 {
    match waveform {
        RefreshWaveform::A2 => 0,
        RefreshWaveform::Du => 1,
        RefreshWaveform::Auto => 2,
        RefreshWaveform::Gl16 => 3,
        RefreshWaveform::Reagl => 4,
        RefreshWaveform::Gc16 => 5,
    }
}

/// Arbitrate EPDC waveform and flashing state enforcing Kindle hardware safety
/// invariants:
/// - `first_frame` or `CleanFlash` -> `GC16` flashing.
/// - `PhotoRaw` upgrades `DU`/`A2`/`Auto` -> `GC16` (never routes photos to DU/A2).
/// - `Binary + FastPress` -> non-flashing `DU`.
/// - `UiGray` never uses `DU`/`A2` (uses `GL16` unless `CleanFlash`).
pub const fn arbitrate_waveform(
    intent: RefreshIntent,
    max_class: SurfaceClass,
    first_frame: bool,
) -> (RefreshWaveform, bool) {
    if let RefreshIntent::FastFirstScreen { fast_text } = intent {
        // Use DU (16->2 LUT) rather than A2 (2->2 LUT): Frame 0 paints over
        // arbitrary 16-level grayscale Kindle Home pixels where A2 drops gray->black
        // transitions and tears strokes. Silent GL16 UPDATE_MODE_FULL refinement
        // restores crisp 16-level anti-aliasing & covers 180 ms later.
        return match max_class {
            SurfaceClass::PhotoRaw | SurfaceClass::UiGray => {
                if fast_text {
                    (RefreshWaveform::Du, false)
                } else {
                    (RefreshWaveform::Gl16, false)
                }
            }
            SurfaceClass::Binary => (RefreshWaveform::Du, false),
        };
    }

    if first_frame || matches!(intent, RefreshIntent::CleanFlash) {
        return (RefreshWaveform::Gc16, true);
    }

    match max_class {
        SurfaceClass::PhotoRaw => match intent {
            RefreshIntent::FastUi => (RefreshWaveform::Du, false),
            RefreshIntent::FastPageTurn => (RefreshWaveform::Gl16, false),
            _ => (RefreshWaveform::Gc16, false),
        },
        SurfaceClass::UiGray => match intent {
            RefreshIntent::CleanFlash => (RefreshWaveform::Gc16, true),
            RefreshIntent::FastUi => (RefreshWaveform::Du, false),
            RefreshIntent::Auto
            | RefreshIntent::FastPress
            | RefreshIntent::UiNormal
            | RefreshIntent::PageTurn { .. }
            | RefreshIntent::FastPageTurn
            | RefreshIntent::FastFirstScreen { .. } => (RefreshWaveform::Gl16, false),
        },
        SurfaceClass::Binary => match intent {
            RefreshIntent::FastUi
            | RefreshIntent::FastPress
            | RefreshIntent::Auto
            | RefreshIntent::FastFirstScreen { .. } => (RefreshWaveform::Du, false),
            RefreshIntent::UiNormal
            | RefreshIntent::PageTurn { .. }
            | RefreshIntent::FastPageTurn => (RefreshWaveform::Gl16, false),
            RefreshIntent::CleanFlash => (RefreshWaveform::Gc16, true),
        },
    }
}

/// 64x64 physical tile-hashed frame differ.
pub struct TileDiffer {
    width: u32,
    height: u32,
    tiles_x: u32,
    tiles_y: u32,
    prev_hashes: Vec<u64>,
    curr_hashes: Vec<u64>,
    curr_classes: Vec<SurfaceClass>,
    visited: Vec<bool>,
    has_prev: bool,
}

impl TileDiffer {
    pub fn new(width: u32, height: u32) -> Self {
        let tiles_x = width.div_ceil(TILE_SIZE).max(1);
        let tiles_y = height.div_ceil(TILE_SIZE).max(1);
        let count = (tiles_x as usize) * (tiles_y as usize);
        Self {
            width,
            height,
            tiles_x,
            tiles_y,
            prev_hashes: vec![FNV_OFFSET_BASIS; count],
            curr_hashes: vec![FNV_OFFSET_BASIS; count],
            curr_classes: vec![SurfaceClass::Binary; count],
            visited: vec![false; count],
            has_prev: false,
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if self.width == width && self.height == height {
            return;
        }
        *self = Self::new(width, height);
    }

    /// Force the next [`Self::diff`] call to treat the entire panel as dirty.
    pub fn reset(&mut self) {
        self.has_prev = false;
    }

    #[inline]
    pub const fn tiles_x(&self) -> u32 {
        self.tiles_x
    }

    #[inline]
    pub const fn tiles_y(&self) -> u32 {
        self.tiles_y
    }

    /// Compute the incremental [`DamagePlan`] between the previous committed
    /// frame and `dl`, then commit `dl`'s tile hashes as the new baseline.
    pub fn diff(
        &mut self,
        dl: &DisplayList,
        intent: RefreshIntent,
        first_frame: bool,
    ) -> DamagePlan {
        self.curr_hashes.fill(FNV_OFFSET_BASIS);
        self.curr_classes.fill(SurfaceClass::Binary);

        let screen = RectI32::new(0, 0, self.width as i32, self.height as i32);

        for tagged in dl.commands() {
            let vis = tagged.bounds.intersect(tagged.clip).intersect(screen);
            if vis.is_empty() {
                continue;
            }
            let cmd_hash = hash_command(dl, &tagged.cmd, tagged.clip, tagged.class);
            let is_opaque_rect = matches!(
                tagged.cmd,
                PaintCmd::FillRect { radius: 0, .. }
            );

            let tx0 = (vis.x as u32) / TILE_SIZE;
            let ty0 = (vis.y as u32) / TILE_SIZE;
            let tx1 = (((vis.right() - 1) as u32) / TILE_SIZE).min(self.tiles_x - 1);
            let ty1 = (((vis.bottom() - 1) as u32) / TILE_SIZE).min(self.tiles_y - 1);

            for ty in ty0..=ty1 {
                let tile_y0 = (ty * TILE_SIZE) as i32;
                let tile_y1 = ((ty + 1) * TILE_SIZE).min(self.height) as i32;
                let row_off = (ty * self.tiles_x) as usize;
                for tx in tx0..=tx1 {
                    let idx = row_off + (tx as usize);
                    if is_opaque_rect {
                        let tile_x0 = (tx * TILE_SIZE) as i32;
                        let tile_x1 = ((tx + 1) * TILE_SIZE).min(self.width) as i32;
                        if vis.x <= tile_x0
                            && vis.y <= tile_y0
                            && vis.right() >= tile_x1
                            && vis.bottom() >= tile_y1
                        {
                            // Fully opaque non-rounded fill occludes prior content in this tile.
                            self.curr_hashes[idx] = FNV_OFFSET_BASIS;
                            self.curr_classes[idx] = tagged.class;
                        } else {
                            self.curr_classes[idx] = self.curr_classes[idx].max(tagged.class);
                        }
                    } else {
                        self.curr_classes[idx] = self.curr_classes[idx].max(tagged.class);
                    }
                    self.curr_hashes[idx] = fnv_mix_u64(self.curr_hashes[idx], cmd_hash);
                }
            }
        }

        let animation = match intent {
            RefreshIntent::PageTurn { swipe } => swipe,
            _ => None,
        };

        let force_full = !self.has_prev || first_frame || matches!(intent, RefreshIntent::CleanFlash);
        if force_full {
            std::mem::swap(&mut self.prev_hashes, &mut self.curr_hashes);
            self.has_prev = true;
            if self.width == 0 || self.height == 0 {
                return DamagePlan::empty();
            }

            if matches!(intent, RefreshIntent::FastFirstScreen { .. }) {
                let mut bands = self.split_first_screen_bands(intent);
                resolve_non_overlapping_regions(
                    &mut bands,
                    self.width,
                    self.height,
                    MAX_DAMAGE_RECTS,
                );
                let mut force_mask = 0u8;
                if matches!(intent, RefreshIntent::FastFirstScreen { fast_text: true }) {
                    for (idx, r) in bands.iter().take(MAX_DAMAGE_RECTS).enumerate() {
                        if matches!(r.waveform, RefreshWaveform::A2 | RefreshWaveform::Du)
                            && r.class != SurfaceClass::Binary
                        {
                            force_mask |= 1u8 << idx;
                        }
                    }
                }
                return DamagePlan::from_regions_with_force_mono(&bands, force_mask);
            }

            let max_class = self
                .curr_classes
                .iter()
                .copied()
                .max()
                .unwrap_or(SurfaceClass::Binary);
            let (waveform, flashing) = arbitrate_waveform(intent, max_class, first_frame);
            let full_region = DamageRegion {
                rect: PhysicalRect {
                    x: 0,
                    y: 0,
                    width: self.width,
                    height: self.height,
                },
                class: max_class,
                waveform,
                flashing,
                animation,
            };
            return DamagePlan::from_regions(&[full_region]);
        }

        let any_dirty = self
            .curr_hashes
            .iter()
            .zip(self.prev_hashes.iter())
            .any(|(c, p)| c != p);

        if !any_dirty {
            std::mem::swap(&mut self.prev_hashes, &mut self.curr_hashes);
            return DamagePlan::empty();
        }

        let mut regions = self.cluster_dirty_tiles(intent, animation);
        resolve_non_overlapping_regions(&mut regions, self.width, self.height, MAX_DAMAGE_RECTS);

        std::mem::swap(&mut self.prev_hashes, &mut self.curr_hashes);
        let mut force_mask = 0u8;
        if matches!(intent, RefreshIntent::FastUi) {
            for (idx, r) in regions.iter().take(MAX_DAMAGE_RECTS).enumerate() {
                if matches!(r.waveform, RefreshWaveform::A2 | RefreshWaveform::Du)
                    && r.class != SurfaceClass::Binary
                {
                    force_mask |= 1u8 << idx;
                }
            }
        }
        DamagePlan::from_regions_with_force_mono(&regions, force_mask)
    }

    /// Decompose a full-panel [`RefreshIntent::FastFirstScreen`] into strictly
    /// disjoint horizontal bands grouped by arbitrated waveform (`DU` bands for
    /// text/UI vs `GL16` bands for `PhotoRaw`/grayscale) covering 100% of the
    /// panel with zero overlap so MTK EPDC executes `DU` and `GL16` concurrently.
    fn split_first_screen_bands(&self, intent: RefreshIntent) -> Vec<DamageRegion> {
        let tx_count = self.tiles_x as usize;
        let ty_count = self.tiles_y as usize;
        let mut bands: Vec<DamageRegion> = Vec::new();

        for ty in 0..ty_count {
            let row_start = ty * tx_count;
            let row_class = self.curr_classes[row_start..(row_start + tx_count)]
                .iter()
                .copied()
                .max()
                .unwrap_or(SurfaceClass::Binary);
            let (waveform, flashing) = arbitrate_waveform(intent, row_class, true);
            let y0 = (ty as u32) * TILE_SIZE;
            let y1 = ((ty as u32 + 1) * TILE_SIZE).min(self.height);
            if y1 <= y0 {
                continue;
            }
            if let Some(prev) = bands.last_mut()
                && prev.waveform == waveform
                && prev.flashing == flashing
                && (prev.rect.y as u32) + prev.rect.height == y0
            {
                prev.rect.height = y1 - (prev.rect.y as u32);
                prev.class = prev.class.max(row_class);
            } else {
                bands.push(DamageRegion {
                    rect: PhysicalRect {
                        x: 0,
                        y: y0 as i32,
                        width: self.width,
                        height: y1 - y0,
                    },
                    class: row_class,
                    waveform,
                    flashing,
                    animation: None,
                });
            }
        }
        bands
    }

    fn cluster_dirty_tiles(
        &mut self,
        intent: RefreshIntent,
        animation: Option<SwipeDirection>,
    ) -> Vec<DamageRegion> {
        self.visited.fill(false);
        let tx_count = self.tiles_x as usize;
        let ty_count = self.tiles_y as usize;
        let mut queue: VecDeque<(usize, usize)> = VecDeque::new();
        let mut regions: Vec<DamageRegion> = Vec::new();

        for ty in 0..ty_count {
            for tx in 0..tx_count {
                let start_idx = ty * tx_count + tx;
                if self.visited[start_idx] || self.curr_hashes[start_idx] == self.prev_hashes[start_idx]
                {
                    continue;
                }
                let seed_class = self.curr_classes[start_idx];
                self.visited[start_idx] = true;
                queue.push_back((tx, ty));
                let mut min_tx = tx;
                let mut max_tx = tx;
                let mut min_ty = ty;
                let mut max_ty = ty;

                // Class-homogeneous 4-neighbor BFS so distinct SurfaceClasses
                // (e.g. a Binary button press and a PhotoRaw thumbnail) form
                // independent clusters with their own optimal waveforms.
                while let Some((cx, cy)) = queue.pop_front() {
                    min_tx = min_tx.min(cx);
                    max_tx = max_tx.max(cx);
                    min_ty = min_ty.min(cy);
                    max_ty = max_ty.max(cy);

                    let neighbors = [
                        (cx.wrapping_sub(1), cy),
                        (cx + 1, cy),
                        (cx, cy.wrapping_sub(1)),
                        (cx, cy + 1),
                    ];
                    for (nx, ny) in neighbors {
                        if nx < tx_count && ny < ty_count {
                            let nidx = ny * tx_count + nx;
                            if !self.visited[nidx]
                                && self.curr_hashes[nidx] != self.prev_hashes[nidx]
                                && self.curr_classes[nidx] == seed_class
                            {
                                self.visited[nidx] = true;
                                queue.push_back((nx, ny));
                            }
                        }
                    }
                }

                // If a non-convex cluster's bounding box encloses higher-class
                // tiles (e.g., a Binary outline surrounding a PhotoRaw cover),
                // upgrade this region's class so DU never sweeps grayscale pixels.
                let mut cluster_class = seed_class;
                if cluster_class != SurfaceClass::PhotoRaw {
                    'scan: for by in min_ty..=max_ty {
                        let row_off = by * tx_count;
                        for bx in min_tx..=max_tx {
                            cluster_class = cluster_class.max(self.curr_classes[row_off + bx]);
                            if cluster_class == SurfaceClass::PhotoRaw {
                                break 'scan;
                            }
                        }
                    }
                }

                let x0 = (min_tx as u32) * TILE_SIZE;
                let y0 = (min_ty as u32) * TILE_SIZE;
                let x1 = ((max_tx as u32 + 1) * TILE_SIZE).min(self.width);
                let y1 = ((max_ty as u32 + 1) * TILE_SIZE).min(self.height);
                if x1 > x0 && y1 > y0 {
                    let mut rect = PhysicalRect {
                        x: x0 as i32,
                        y: y0 as i32,
                        width: x1 - x0,
                        height: y1 - y0,
                    };
                    if cluster_class == SurfaceClass::PhotoRaw {
                        rect = align_rect_4px(rect, self.width, self.height);
                    }
                    let (waveform, flashing) = arbitrate_waveform(intent, cluster_class, false);
                    regions.push(DamageRegion {
                        rect,
                        class: cluster_class,
                        waveform,
                        flashing,
                        animation,
                    });
                }
            }
        }

        regions
    }
}

/// Enforce strict pairwise non-overlapping geometry across `regions`, reduce to
/// at most `max_regions` via minimal-waste merges, and priority-sort so fast
/// interactive waveforms (`A2`, `DU`) are submitted before heavier grayscale
/// waveforms (`GL16`, `GC16`), breaking ties by smaller area first.
pub fn resolve_non_overlapping_regions(
    regions: &mut Vec<DamageRegion>,
    max_w: u32,
    max_h: u32,
    max_regions: usize,
) {
    for r in regions.iter_mut() {
        if r.class == SurfaceClass::PhotoRaw && r.rect.width > 0 && r.rect.height > 0 {
            r.rect = align_rect_4px(r.rect, max_w, max_h);
        }
    }
    resolve_overlaps(regions, max_w, max_h, true);
    if max_regions > 0 {
        reduce_to_max_regions(regions, max_regions, max_w, max_h);
    } else {
        regions.clear();
    }
    regions.sort_by_key(|r| {
        (
            waveform_fidelity(r.waveform),
            r.flashing,
            rect_area(r.rect),
            r.rect.y,
            r.rect.x,
        )
    });
}

#[inline]
fn align_rect_4px(rect: PhysicalRect, max_w: u32, max_h: u32) -> PhysicalRect {
    let x0 = (rect.x.max(0) as u32) & !3;
    let y0 = (rect.y.max(0) as u32) & !3;
    let raw_x1 = (rect.x.max(0) as u32).saturating_add(rect.width).min(max_w);
    let raw_y1 = (rect.y.max(0) as u32).saturating_add(rect.height).min(max_h);
    let x1 = ((raw_x1 + 3) & !3).min(max_w);
    let y1 = ((raw_y1 + 3) & !3).min(max_h);
    PhysicalRect {
        x: x0 as i32,
        y: y0 as i32,
        width: x1.saturating_sub(x0),
        height: y1.saturating_sub(y0),
    }
}

#[inline]
pub(crate) fn rects_overlap(a: PhysicalRect, b: PhysicalRect) -> bool {
    if a.width == 0 || a.height == 0 || b.width == 0 || b.height == 0 {
        return false;
    }
    let ax1 = i64::from(a.x) + i64::from(a.width);
    let ay1 = i64::from(a.y) + i64::from(a.height);
    let bx1 = i64::from(b.x) + i64::from(b.width);
    let by1 = i64::from(b.y) + i64::from(b.height);
    i64::from(a.x) < bx1 && i64::from(b.x) < ax1 && i64::from(a.y) < by1 && i64::from(b.y) < ay1
}

#[inline]
fn rect_area(r: PhysicalRect) -> u64 {
    u64::from(r.width) * u64::from(r.height)
}

#[inline]
fn rect_intersect(a: PhysicalRect, b: PhysicalRect) -> PhysicalRect {
    if a.width == 0 || a.height == 0 || b.width == 0 || b.height == 0 {
        return EMPTY_RECT;
    }
    let x0 = i64::from(a.x).max(i64::from(b.x));
    let y0 = i64::from(a.y).max(i64::from(b.y));
    let x1 = (i64::from(a.x) + i64::from(a.width)).min(i64::from(b.x) + i64::from(b.width));
    let y1 = (i64::from(a.y) + i64::from(a.height)).min(i64::from(b.y) + i64::from(b.height));
    if x1 <= x0 || y1 <= y0 {
        EMPTY_RECT
    } else {
        PhysicalRect {
            x: x0 as i32,
            y: y0 as i32,
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
        }
    }
}

#[inline]
fn region_fidelity_key(r: DamageRegion) -> (u8, bool, u8) {
    (waveform_fidelity(r.waveform), r.flashing, r.class as u8)
}

fn merge_regions(a: DamageRegion, b: DamageRegion, max_w: u32, max_h: u32) -> DamageRegion {
    let class = a.class.max(b.class);
    let waveform = if waveform_fidelity(a.waveform) >= waveform_fidelity(b.waveform) {
        a.waveform
    } else {
        b.waveform
    };
    let flashing = a.flashing || b.flashing;
    let animation = a.animation.or(b.animation);
    let mut rect = a.rect.union(b.rect);
    if class == SurfaceClass::PhotoRaw {
        rect = align_rect_4px(rect, max_w, max_h);
    }
    DamageRegion {
        rect,
        class,
        waveform,
        flashing,
        animation,
    }
}

/// Subtract `cut` from `subject`, yielding 0..=4 pairwise-disjoint rectangles
/// whose union is exactly `subject \ cut`.
fn subtract_rect(subject: PhysicalRect, cut: PhysicalRect) -> ([PhysicalRect; 4], usize) {
    let mut out = [EMPTY_RECT; 4];
    let inter = rect_intersect(subject, cut);
    if inter.width == 0 || inter.height == 0 {
        if subject.width > 0 && subject.height > 0 {
            out[0] = subject;
            return (out, 1);
        }
        return (out, 0);
    }

    let sx0 = i64::from(subject.x);
    let sy0 = i64::from(subject.y);
    let sx1 = sx0 + i64::from(subject.width);
    let sy1 = sy0 + i64::from(subject.height);

    let ix0 = i64::from(inter.x);
    let iy0 = i64::from(inter.y);
    let ix1 = ix0 + i64::from(inter.width);
    let iy1 = iy0 + i64::from(inter.height);

    let mut count = 0usize;
    // Top strip (full width of subject, above intersection).
    if iy0 > sy0 {
        out[count] = PhysicalRect {
            x: sx0 as i32,
            y: sy0 as i32,
            width: (sx1 - sx0) as u32,
            height: (iy0 - sy0) as u32,
        };
        count += 1;
    }
    // Bottom strip (full width of subject, below intersection).
    if sy1 > iy1 {
        out[count] = PhysicalRect {
            x: sx0 as i32,
            y: iy1 as i32,
            width: (sx1 - sx0) as u32,
            height: (sy1 - iy1) as u32,
        };
        count += 1;
    }
    // Left strip (between iy0 and iy1, left of intersection).
    if ix0 > sx0 {
        out[count] = PhysicalRect {
            x: sx0 as i32,
            y: iy0 as i32,
            width: (ix0 - sx0) as u32,
            height: (iy1 - iy0) as u32,
        };
        count += 1;
    }
    // Right strip (between iy0 and iy1, right of intersection).
    if sx1 > ix1 {
        out[count] = PhysicalRect {
            x: ix1 as i32,
            y: iy0 as i32,
            width: (sx1 - ix1) as u32,
            height: (iy1 - iy0) as u32,
        };
        count += 1;
    }
    (out, count)
}

fn resolve_overlaps(
    regions: &mut Vec<DamageRegion>,
    max_w: u32,
    max_h: u32,
    allow_split: bool,
) {
    regions.retain(|r| r.rect.width > 0 && r.rect.height > 0);
    let mut changed = true;
    while changed {
        changed = false;

        // Pass 1: merge all overlapping regions sharing identical (waveform, flashing).
        'same: for i in 0..regions.len() {
            for j in (i + 1)..regions.len() {
                if regions[i].waveform == regions[j].waveform
                    && regions[i].flashing == regions[j].flashing
                    && rects_overlap(regions[i].rect, regions[j].rect)
                {
                    regions[i] = merge_regions(regions[i], regions[j], max_w, max_h);
                    regions.swap_remove(j);
                    changed = true;
                    break 'same;
                }
            }
        }
        if changed {
            continue;
        }

        // Pass 2: resolve overlapping regions with different (waveform, flashing).
        'diff: for i in 0..regions.len() {
            for j in (i + 1)..regions.len() {
                if !rects_overlap(regions[i].rect, regions[j].rect) {
                    continue;
                }
                let inter = rect_intersect(regions[i].rect, regions[j].rect);
                let inter_area = rect_area(inter);
                let min_area = rect_area(regions[i].rect).min(rect_area(regions[j].rect));

                // Higher-fidelity region keeps the overlapping pixels so grayscale
                // pixels are never downgraded onto a faster binary waveform.
                let (hi_idx, lo_idx) =
                    if region_fidelity_key(regions[i]) >= region_fidelity_key(regions[j]) {
                        (i, j)
                    } else {
                        (j, i)
                    };

                let high_overlap =
                    min_area == 0 || inter_area.saturating_mul(100) > min_area.saturating_mul(30);
                let lo_is_photo = regions[lo_idx].class == SurfaceClass::PhotoRaw;

                if high_overlap || lo_is_photo {
                    regions[i] = merge_regions(regions[i], regions[j], max_w, max_h);
                    regions.swap_remove(j);
                    changed = true;
                    break 'diff;
                }

                let (pieces, piece_count) =
                    subtract_rect(regions[lo_idx].rect, regions[hi_idx].rect);
                let can_emit = piece_count <= 1
                    || (allow_split && regions.len() + piece_count - 1 <= MAX_SPLIT_REGIONS);

                if !can_emit {
                    regions[i] = merge_regions(regions[i], regions[j], max_w, max_h);
                    regions.swap_remove(j);
                    changed = true;
                    break 'diff;
                }

                let lo_template = regions[lo_idx];
                if piece_count == 0 {
                    regions.swap_remove(lo_idx);
                } else {
                    regions[lo_idx].rect = pieces[0];
                    for &piece in &pieces[1..piece_count] {
                        regions.push(DamageRegion {
                            rect: piece,
                            ..lo_template
                        });
                    }
                }
                changed = true;
                break 'diff;
            }
        }
    }
}

fn reduce_to_max_regions(
    regions: &mut Vec<DamageRegion>,
    max_count: usize,
    max_w: u32,
    max_h: u32,
) {
    while regions.len() > max_count {
        let mut best_pair = (0usize, 1usize);
        let mut best_key = (u64::MAX, u8::MAX);
        for i in 0..regions.len() {
            let ai = rect_area(regions[i].rect);
            for j in (i + 1)..regions.len() {
                let aj = rect_area(regions[j].rect);
                let mut u = regions[i].rect.union(regions[j].rect);
                if regions[i].class.max(regions[j].class) == SurfaceClass::PhotoRaw {
                    u = align_rect_4px(u, max_w, max_h);
                }
                let au = rect_area(u);
                let waste = au.saturating_sub(ai + aj);
                let diff_wf = u8::from(
                    regions[i].waveform != regions[j].waveform
                        || regions[i].flashing != regions[j].flashing,
                );
                let key = (waste, diff_wf);
                if key < best_key {
                    best_key = key;
                    best_pair = (i, j);
                }
            }
        }
        let (i, j) = best_pair;
        regions[i] = merge_regions(regions[i], regions[j], max_w, max_h);
        regions.swap_remove(j);
        resolve_overlaps(regions, max_w, max_h, false);
    }
}

#[inline]
fn fnv_mix_u64(mut h: u64, val: u64) -> u64 {
    h ^= val;
    h.wrapping_mul(FNV_PRIME)
}

#[inline]
fn fnv_mix_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

#[inline]
fn fnv_mix_rect(mut h: u64, r: RectI32) -> u64 {
    h = fnv_mix_u64(h, r.x as u32 as u64);
    h = fnv_mix_u64(h, r.y as u32 as u64);
    h = fnv_mix_u64(h, r.w as u32 as u64);
    fnv_mix_u64(h, r.h as u32 as u64)
}

fn hash_command(dl: &DisplayList, cmd: &PaintCmd, clip: RectI32, class: SurfaceClass) -> u64 {
    let mut h = FNV_OFFSET_BASIS;
    h = fnv_mix_u64(h, class as u64);
    h = fnv_mix_rect(h, clip);

    match cmd {
        PaintCmd::FillRect {
            rect,
            color,
            radius,
        } => {
            h = fnv_mix_u64(h, 1);
            h = fnv_mix_rect(h, *rect);
            h = fnv_mix_u64(h, u64::from(color.luma()));
            fnv_mix_u64(h, u64::from(*radius))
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
            h = fnv_mix_rect(h, *rect);
            h = fnv_mix_u64(h, u64::from(color.luma()));
            h = fnv_mix_u64(h, u64::from(*width));
            h = fnv_mix_u64(h, u64::from(*radius));
            h = fnv_mix_u64(h, u64::from(*dashed));
            h = fnv_mix_u64(h, u64::from(*dash_len));
            fnv_mix_u64(h, u64::from(*dash_gap))
        }
        PaintCmd::DrawText {
            rect,
            text_start,
            text_len,
            style,
            binary_only,
        } => {
            h = fnv_mix_u64(h, 3);
            h = fnv_mix_rect(h, *rect);
            h = fnv_mix_u64(h, style.font as u64);
            h = fnv_mix_u64(h, u64::from(style.size_px));
            h = fnv_mix_u64(h, u64::from(style.color.luma()));
            h = fnv_mix_u64(h, style.align as u64);
            h = fnv_mix_u64(h, u64::from(style.max_lines));
            h = fnv_mix_u64(h, u64::from(style.bold));
            if let Some((bs, be)) = style.bold_char_range {
                h = fnv_mix_u64(h, 0x1_0000_0000 | (u64::from(bs) << 16) | u64::from(be));
            }
            h = fnv_mix_u64(h, u64::from(*binary_only));
            fnv_mix_bytes(h, dl.text_slice(*text_start, *text_len).as_bytes())
        }
        PaintCmd::DrawIcon {
            rect,
            icon,
            color,
            active,
            binary_only,
        } => {
            h = fnv_mix_u64(h, 4);
            h = fnv_mix_rect(h, *rect);
            h = fnv_mix_u64(h, *icon as u64);
            h = fnv_mix_u64(h, u64::from(color.luma()));
            h = fnv_mix_u64(h, u64::from(*active));
            fnv_mix_u64(h, u64::from(*binary_only))
        }
        PaintCmd::DrawImage {
            dst,
            src_crop,
            image,
        } => {
            // O(1) identity hash by Arc pointer + generation + crop rect (never scans pixels).
            h = fnv_mix_u64(h, 5);
            h = fnv_mix_rect(h, *dst);
            h = fnv_mix_rect(h, *src_crop);
            h = fnv_mix_u64(h, image.identity_ptr() as u64);
            h = fnv_mix_u64(h, image.generation);
            h = fnv_mix_u64(h, u64::from(image.width));
            h = fnv_mix_u64(h, u64::from(image.height));
            fnv_mix_u64(h, image.class as u64)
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
            h = fnv_mix_rect(h, *rect);
            h = fnv_mix_u64(h, source.as_ptr() as usize as u64);
            h = fnv_mix_u64(h, page.page_index as u64);
            h = fnv_mix_u64(h, page.byte_start as u64);
            h = fnv_mix_u64(h, page.byte_end as u64);
            h = fnv_mix_u64(h, page.lines.len() as u64);
            h = fnv_mix_u64(h, u64::from(config.font_size.to_bits()));
            h = fnv_mix_u64(h, *font as u64);
            h = fnv_mix_u64(h, u64::from(color.luma()));
            h = fnv_mix_u64(h, spans.len() as u64);
            for sp in spans.iter() {
                h = fnv_mix_u64(h, sp.byte_start as u64);
                h = fnv_mix_u64(h, sp.byte_end as u64);
                let style_bits = u64::from(sp.style.bold)
                    | (u64::from(sp.style.underline) << 1)
                    | (u64::from(sp.style.dashed_underline) << 2)
                    | (u64::from(sp.style.highlight_bg.map_or(0x100u16, |g| u16::from(g.luma())))
                        << 8)
                    | (u64::from(sp.style.fg_override.map_or(0x100u16, |g| u16::from(g.luma())))
                        << 20);
                h = fnv_mix_u64(h, style_bits);
            }
            h
        }
        PaintCmd::DrawInkStrokes {
            rect,
            strokes,
            ink_luma,
            paper_luma,
        } => {
            h = fnv_mix_u64(h, 7);
            h = fnv_mix_rect(h, *rect);
            h = fnv_mix_u64(h, u64::from(*ink_luma) | (u64::from(*paper_luma) << 8));
            h = fnv_mix_u64(h, strokes.len() as u64);
            for s in strokes.iter() {
                h = fnv_mix_u64(
                    h,
                    u64::from(s.is_eraser)
                        | (u64::from(s.width_px.to_bits()) << 1)
                        | ((s.points.len() as u64) << 33),
                );
                if let Some(&first) = s.points.first() {
                    h = fnv_mix_u64(
                        h,
                        u64::from(first.0) | (u64::from(first.1) << 16) | (u64::from(first.2) << 32),
                    );
                }
                if let Some(&last) = s.points.last() {
                    h = fnv_mix_u64(
                        h,
                        u64::from(last.0) | (u64::from(last.1) << 16) | (u64::from(last.2) << 32),
                    );
                }
            }
            h
        }
        PaintCmd::FillCornerTriangle { rect, color } => {
            h = fnv_mix_u64(h, 8);
            h = fnv_mix_rect(h, *rect);
            fnv_mix_u64(h, u64::from(color.luma()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display_list::TaggedCmd;
    use crate::types::{Gray, GrayImageRef};

    #[test]
    fn waveform_arbitration_enforces_hardware_invariants() {
        assert_eq!(
            arbitrate_waveform(RefreshIntent::FastPress, SurfaceClass::Binary, false),
            (RefreshWaveform::Du, false)
        );
        // Grayscale or photo must NEVER route to DU even under FastPress.
        assert_eq!(
            arbitrate_waveform(RefreshIntent::FastPress, SurfaceClass::UiGray, false),
            (RefreshWaveform::Gl16, false)
        );
        assert_eq!(
            arbitrate_waveform(RefreshIntent::FastPress, SurfaceClass::PhotoRaw, false),
            (RefreshWaveform::Gc16, false)
        );
        assert_eq!(
            arbitrate_waveform(RefreshIntent::Auto, SurfaceClass::PhotoRaw, false),
            (RefreshWaveform::Gc16, false)
        );
        // FastPageTurn uses 16-level GL16 (never DU/A2) for fast manga turning.
        assert_eq!(
            arbitrate_waveform(RefreshIntent::FastPageTurn, SurfaceClass::PhotoRaw, false),
            (RefreshWaveform::Gl16, false)
        );
        assert_eq!(
            arbitrate_waveform(RefreshIntent::CleanFlash, SurfaceClass::Binary, false),
            (RefreshWaveform::Gc16, true)
        );
        assert_eq!(
            arbitrate_waveform(RefreshIntent::Auto, SurfaceClass::Binary, true),
            (RefreshWaveform::Gc16, true)
        );
    }

    #[test]
    fn photo_raw_damage_rects_are_4px_aligned_and_gc16() {
        let mut differ = TileDiffer::new(1860, 2480);
        let mut dl = DisplayList::new();
        let screen = RectI32::new(0, 0, 1860, 2480);

        dl.push(TaggedCmd {
            cmd: PaintCmd::FillRect {
                rect: screen,
                color: Gray::WHITE,
                radius: 0,
            },
            bounds: screen,
            clip: screen,
            class: SurfaceClass::Binary,
        });
        let _ = differ.diff(&dl, RefreshIntent::Auto, true);

        // Add a PhotoRaw image at odd coordinates.
        let img = GrayImageRef::from_vec(vec![128u8; 200 * 200], 200, 200, 1, SurfaceClass::PhotoRaw);
        let dst = RectI32::new(131, 259, 200, 200);
        dl.push(TaggedCmd {
            cmd: PaintCmd::DrawImage {
                dst,
                src_crop: RectI32::new(0, 0, 200, 200),
                image: img,
            },
            bounds: dst,
            clip: screen,
            class: SurfaceClass::PhotoRaw,
        });

        let plan = differ.diff(&dl, RefreshIntent::FastPress, false);
        assert_eq!(plan.waveform, RefreshWaveform::Gc16);
        assert_eq!(plan.max_class, SurfaceClass::PhotoRaw);
        assert_eq!(plan.rect_count, 1);
        assert_eq!(plan.region_count, 1);
        let r = plan.rects[0];
        assert_eq!(r, plan.active_regions()[0].rect);
        assert_eq!(r.x % 4, 0);
        assert_eq!(r.y % 4, 0);
        assert_eq!(r.width % 4, 0);
        assert_eq!(r.height % 4, 0);
    }

    #[test]
    fn mixed_binary_press_and_photo_produces_two_disjoint_priority_ordered_regions() {
        for intent in [RefreshIntent::FastPress, RefreshIntent::Auto] {
            let mut differ = TileDiffer::new(1860, 2480);
            let mut dl = DisplayList::new();
            let screen = RectI32::new(0, 0, 1860, 2480);

            // Baseline white Binary frame.
            dl.push(TaggedCmd {
                cmd: PaintCmd::FillRect {
                    rect: screen,
                    color: Gray::WHITE,
                    radius: 0,
                },
                bounds: screen,
                clip: screen,
                class: SurfaceClass::Binary,
            });
            let _ = differ.diff(&dl, RefreshIntent::Auto, true);

            // Frame 1: Binary button press + PhotoRaw thumbnail on the same frame.
            let btn_rect = RectI32::new(64, 64, 192, 128);
            dl.push(TaggedCmd {
                cmd: PaintCmd::FillRect {
                    rect: btn_rect,
                    color: Gray::BLACK,
                    radius: 0,
                },
                bounds: btn_rect,
                clip: screen,
                class: SurfaceClass::Binary,
            });
            let img = GrayImageRef::from_vec(vec![120u8; 256 * 256], 256, 256, 1, SurfaceClass::PhotoRaw);
            let photo_rect = RectI32::new(640, 896, 256, 256);
            dl.push(TaggedCmd {
                cmd: PaintCmd::DrawImage {
                    dst: photo_rect,
                    src_crop: RectI32::new(0, 0, 256, 256),
                    image: img,
                },
                bounds: photo_rect,
                clip: screen,
                class: SurfaceClass::PhotoRaw,
            });

            let plan = differ.diff(&dl, intent, false);
            assert_eq!(plan.region_count, 2, "intent={intent:?}");
            assert_eq!(plan.rect_count, 2, "intent={intent:?}");

            let regions = plan.active_regions();
            // Priority order: Binary -> DU first, PhotoRaw -> GC16 second.
            assert_eq!(regions[0].class, SurfaceClass::Binary);
            assert_eq!(regions[0].waveform, RefreshWaveform::Du);
            assert!(!regions[0].flashing);
            assert_eq!(regions[0].rect, btn_rect.to_physical_rect());

            assert_eq!(regions[1].class, SurfaceClass::PhotoRaw);
            assert_eq!(regions[1].waveform, RefreshWaveform::Gc16);
            assert!(!regions[1].flashing);
            assert_eq!(regions[1].rect, photo_rect.to_physical_rect());
            assert_eq!(regions[1].rect.x % 4, 0);
            assert_eq!(regions[1].rect.y % 4, 0);
            assert_eq!(regions[1].rect.width % 4, 0);
            assert_eq!(regions[1].rect.height % 4, 0);

            assert!(!rects_overlap(regions[0].rect, regions[1].rect));
            // Legacy summary mirrors stay consistent.
            assert_eq!(plan.active_rects(), &[regions[0].rect, regions[1].rect]);
            assert_eq!(plan.max_class, SurfaceClass::PhotoRaw);
            assert_eq!(plan.waveform, RefreshWaveform::Gc16);
            assert!(!plan.flashing);
        }
    }

    #[test]
    fn non_overlapping_resolver_trims_small_overlap_and_upgrades_large_overlap() {
        // Case 1: 10% overlap (<= 30%) trims lower-fidelity Binary strip away from PhotoRaw.
        let mut small = vec![
            DamageRegion {
                rect: PhysicalRect {
                    x: 0,
                    y: 128,
                    width: 640,
                    height: 64,
                },
                class: SurfaceClass::Binary,
                waveform: RefreshWaveform::Du,
                flashing: false,
                animation: None,
            },
            DamageRegion {
                rect: PhysicalRect {
                    x: 576,
                    y: 128,
                    width: 256,
                    height: 256,
                },
                class: SurfaceClass::PhotoRaw,
                waveform: RefreshWaveform::Gc16,
                flashing: false,
                animation: None,
            },
        ];
        resolve_non_overlapping_regions(&mut small, 1860, 2480, MAX_DAMAGE_RECTS);
        assert_eq!(small.len(), 2);
        assert_eq!(small[0].waveform, RefreshWaveform::Du);
        assert_eq!(
            small[0].rect,
            PhysicalRect {
                x: 0,
                y: 128,
                width: 576,
                height: 64,
            }
        );
        assert_eq!(small[1].waveform, RefreshWaveform::Gc16);
        assert_eq!(
            small[1].rect,
            PhysicalRect {
                x: 576,
                y: 128,
                width: 256,
                height: 256,
            }
        );
        assert!(!rects_overlap(small[0].rect, small[1].rect));

        // Case 2: 75% overlap (> 30%) merges and upgrades to higher-fidelity PhotoRaw GC16.
        let mut large = vec![
            DamageRegion {
                rect: PhysicalRect {
                    x: 100,
                    y: 100,
                    width: 128,
                    height: 128,
                },
                class: SurfaceClass::Binary,
                waveform: RefreshWaveform::Du,
                flashing: false,
                animation: None,
            },
            DamageRegion {
                rect: PhysicalRect {
                    x: 132,
                    y: 100,
                    width: 256,
                    height: 256,
                },
                class: SurfaceClass::PhotoRaw,
                waveform: RefreshWaveform::Gc16,
                flashing: false,
                animation: None,
            },
        ];
        resolve_non_overlapping_regions(&mut large, 1860, 2480, MAX_DAMAGE_RECTS);
        assert_eq!(large.len(), 1);
        assert_eq!(large[0].class, SurfaceClass::PhotoRaw);
        assert_eq!(large[0].waveform, RefreshWaveform::Gc16);
        assert_eq!(large[0].rect.x % 4, 0);
        assert_eq!(large[0].rect.y % 4, 0);
        assert_eq!(large[0].rect.width % 4, 0);
        assert_eq!(large[0].rect.height % 4, 0);
    }

    #[test]
    fn non_overlapping_invariant_holds_under_arbitrary_multi_class_inputs() {
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next_u32 = || -> u32 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 32) as u32
        };

        let classes = [SurfaceClass::Binary, SurfaceClass::UiGray, SurfaceClass::PhotoRaw];
        let waveforms = [
            RefreshWaveform::A2,
            RefreshWaveform::Du,
            RefreshWaveform::Gl16,
            RefreshWaveform::Gc16,
        ];

        for case in 0..64 {
            let count = 2 + (next_u32() as usize % 10);
            let mut input = Vec::with_capacity(count);
            for _ in 0..count {
                let x = (next_u32() % 1600) as i32;
                let y = (next_u32() % 2200) as i32;
                let w = 16 + (next_u32() % 240);
                let h = 16 + (next_u32() % 240);
                let cls = classes[(next_u32() as usize) % classes.len()];
                let wf = match cls {
                    SurfaceClass::PhotoRaw => RefreshWaveform::Gc16,
                    SurfaceClass::UiGray => RefreshWaveform::Gl16,
                    SurfaceClass::Binary => waveforms[(next_u32() as usize) % waveforms.len()],
                };
                let flashing = wf == RefreshWaveform::Gc16 && (next_u32() % 5 == 0);
                input.push(DamageRegion {
                    rect: PhysicalRect {
                        x,
                        y,
                        width: w,
                        height: h,
                    },
                    class: cls,
                    waveform: wf,
                    flashing,
                    animation: None,
                });
            }

            let mut resolved = input.clone();
            resolve_non_overlapping_regions(&mut resolved, 1860, 2480, MAX_DAMAGE_RECTS);

            assert!(
                resolved.len() <= MAX_DAMAGE_RECTS,
                "case {case}: len {} > MAX_DAMAGE_RECTS",
                resolved.len()
            );

            // 1. Strict pairwise non-overlap and 4px PhotoRaw alignment.
            for i in 0..resolved.len() {
                assert!(resolved[i].rect.width > 0 && resolved[i].rect.height > 0);
                if resolved[i].class == SurfaceClass::PhotoRaw {
                    assert_eq!(resolved[i].rect.x % 4, 0);
                    assert_eq!(resolved[i].rect.y % 4, 0);
                    assert_eq!(resolved[i].rect.width % 4, 0);
                    assert_eq!(resolved[i].rect.height % 4, 0);
                }
                for j in (i + 1)..resolved.len() {
                    assert!(
                        !rects_overlap(resolved[i].rect, resolved[j].rect),
                        "case {case}: overlap between {:?} and {:?}",
                        resolved[i],
                        resolved[j]
                    );
                }
            }

            // 2. Priority ordering: fast waveforms before heavier, smaller area first on ties.
            for pair in resolved.windows(2) {
                let k0 = (waveform_fidelity(pair[0].waveform), pair[0].flashing, pair[0].area());
                let k1 = (waveform_fidelity(pair[1].waveform), pair[1].flashing, pair[1].area());
                assert!(k0 <= k1, "case {case}: unsorted pair {pair:?}");
            }

            // 3. Every input corner/center pixel remains covered at >= original fidelity & class.
            for orig in &input {
                let samples = [
                    (orig.rect.x, orig.rect.y),
                    (
                        orig.rect.x + (orig.rect.width as i32) - 1,
                        orig.rect.y + (orig.rect.height as i32) - 1,
                    ),
                    (
                        orig.rect.x + (orig.rect.width as i32) / 2,
                        orig.rect.y + (orig.rect.height as i32) / 2,
                    ),
                ];
                for (px, py) in samples {
                    let cover = resolved.iter().find(|r| {
                        px >= r.rect.x
                            && py >= r.rect.y
                            && px < r.rect.x + r.rect.width as i32
                            && py < r.rect.y + r.rect.height as i32
                    });
                    let cov = cover.unwrap_or_else(|| {
                        panic!("case {case}: pixel ({px},{py}) from {orig:?} lost in {resolved:?}")
                    });
                    assert!(
                        waveform_fidelity(cov.waveform) >= waveform_fidelity(orig.waveform),
                        "case {case}: pixel ({px},{py}) downgraded waveform from {:?} to {:?}",
                        orig.waveform,
                        cov.waveform
                    );
                    assert!(
                        cov.class >= orig.class,
                        "case {case}: pixel ({px},{py}) downgraded class from {:?} to {:?}",
                        orig.class,
                        cov.class
                    );
                }
            }
        }
    }

    #[test]
    fn hollow_binary_outline_enclosing_photo_upgrades_to_photo_gc16() {
        let mut differ = TileDiffer::new(512, 512);
        let mut dl = DisplayList::new();
        let screen = RectI32::new(0, 0, 512, 512);
        dl.push(TaggedCmd {
            cmd: PaintCmd::FillRect {
                rect: screen,
                color: Gray::WHITE,
                radius: 0,
            },
            bounds: screen,
            clip: screen,
            class: SurfaceClass::Binary,
        });
        let img = GrayImageRef::from_vec(vec![128u8; 64 * 64], 64, 64, 1, SurfaceClass::PhotoRaw);
        let inner_photo = RectI32::new(128, 128, 64, 64);
        dl.push(TaggedCmd {
            cmd: PaintCmd::DrawImage {
                dst: inner_photo,
                src_crop: RectI32::new(0, 0, 64, 64),
                image: img,
            },
            bounds: inner_photo,
            clip: screen,
            class: SurfaceClass::PhotoRaw,
        });
        let _ = differ.diff(&dl, RefreshIntent::Auto, true);

        // Draw a Binary border wrapping around the static PhotoRaw tile without touching it.
        let frame = RectI32::new(64, 64, 192, 192);
        dl.push(TaggedCmd {
            cmd: PaintCmd::StrokeRect {
                rect: frame,
                color: Gray::BLACK,
                width: 4,
                radius: 0,
                dashed: false,
                dash_len: 0,
                dash_gap: 0,
            },
            bounds: frame,
            clip: screen,
            class: SurfaceClass::Binary,
        });

        let plan = differ.diff(&dl, RefreshIntent::FastPress, false);
        assert_eq!(plan.region_count, 1);
        assert_eq!(plan.active_regions()[0].class, SurfaceClass::PhotoRaw);
        assert_eq!(plan.active_regions()[0].waveform, RefreshWaveform::Gc16);
    }

    #[test]
    fn fast_first_screen_splits_du_text_and_gl16_photo_bands_disjointly_with_full_coverage() {
        let mut differ = TileDiffer::new(1860, 2480);
        let mut dl = DisplayList::new();
        let screen = RectI32::new(0, 0, 1860, 2480);

        // White paper background + top text header (`UiGray`) + middle cover (`PhotoRaw`) + bottom bar (`UiGray`).
        dl.push(TaggedCmd {
            cmd: PaintCmd::FillRect {
                rect: screen,
                color: Gray::WHITE,
                radius: 0,
            },
            bounds: screen,
            clip: screen,
            class: SurfaceClass::Binary,
        });
        dl.push(TaggedCmd {
            cmd: PaintCmd::FillRect {
                rect: RectI32::new(0, 0, 1860, 128),
                color: Gray(120),
                radius: 0,
            },
            bounds: RectI32::new(0, 0, 1860, 128),
            clip: screen,
            class: SurfaceClass::UiGray,
        });
        let cover_rect = RectI32::new(120, 640, 400, 512);
        dl.push(TaggedCmd {
            cmd: PaintCmd::DrawImage {
                dst: cover_rect,
                src_crop: RectI32::new(0, 0, 400, 512),
                image: GrayImageRef::new(
                    std::sync::Arc::from(vec![128u8; 4]),
                    2,
                    2,
                    1,
                    SurfaceClass::PhotoRaw,
                ),
            },
            bounds: cover_rect,
            clip: screen,
            class: SurfaceClass::PhotoRaw,
        });

        // `fast_text: false` splits binary bands (DU) from grayscale/PhotoRaw bands (GL16):
        // top UiGray (GL16), upper Binary gap (DU), middle PhotoRaw cover (GL16), bottom Binary (DU).
        let plan = differ.diff(&dl, RefreshIntent::FastFirstScreen { fast_text: false }, true);
        let regions = plan.active_regions();
        assert_eq!(regions.len(), 4, "expected 2 DU binary bands and 2 GL16 gray/photo bands");
        // DU bands must be priority-sorted BEFORE GL16 bands!
        assert_eq!(regions[0].waveform, RefreshWaveform::Du);
        assert_eq!(regions[1].waveform, RefreshWaveform::Du);
        assert_eq!(regions[2].waveform, RefreshWaveform::Gl16);
        assert_eq!(regions[3].waveform, RefreshWaveform::Gl16);
        assert!(regions[2..].iter().any(|r| r.class == SurfaceClass::PhotoRaw));
        assert!(!plan.flashing);
        assert_eq!(
            plan.dirty_area(),
            1860 * 2480,
            "split first-screen bands must cover 100% of the physical panel"
        );
        for i in 0..regions.len() {
            for j in (i + 1)..regions.len() {
                assert!(!rects_overlap(regions[i].rect, regions[j].rect));
            }
        }
        // PhotoRaw band must be 4px-aligned.
        let pr = regions
            .iter()
            .find(|r| r.class == SurfaceClass::PhotoRaw)
            .expect("PhotoRaw band")
            .rect;
        assert_eq!(pr.x % 4, 0);
        assert_eq!(pr.y % 4, 0);
        assert_eq!(pr.width % 4, 0);
        assert_eq!(pr.height % 4, 0);

        // `fast_text: true` bursts the entire shelf (including PhotoRaw covers) in a single
        // full-panel DU + force_monochrome region, relying on the 180ms silent GL16 refine.
        let mut differ_fast = TileDiffer::new(1860, 2480);
        let fast_cover_plan =
            differ_fast.diff(&dl, RefreshIntent::FastFirstScreen { fast_text: true }, true);
        assert_eq!(fast_cover_plan.region_count, 1);
        assert_eq!(fast_cover_plan.active_regions()[0].waveform, RefreshWaveform::Du);
        assert_eq!(fast_cover_plan.active_regions()[0].class, SurfaceClass::PhotoRaw);
        assert!(fast_cover_plan.region_force_monochrome(0));
        assert!(!fast_cover_plan.flashing);
        assert_eq!(fast_cover_plan.dirty_area(), 1860 * 2480);

        // Pure text/UI first screen with `fast_text: true` produces a single full-screen DU region.
        let mut differ2 = TileDiffer::new(1860, 2480);
        let mut dl_text = DisplayList::new();
        dl_text.push(TaggedCmd {
            cmd: PaintCmd::FillRect {
                rect: screen,
                color: Gray::WHITE,
                radius: 0,
            },
            bounds: screen,
            clip: screen,
            class: SurfaceClass::UiGray,
        });
        let text_plan =
            differ2.diff(&dl_text, RefreshIntent::FastFirstScreen { fast_text: true }, true);
        assert_eq!(text_plan.region_count, 1);
        assert_eq!(text_plan.active_regions()[0].waveform, RefreshWaveform::Du);
        assert!(!text_plan.flashing);
        assert_eq!(text_plan.dirty_area(), 1860 * 2480);
        assert!(text_plan.region_force_monochrome(0));

        // Incremental RefreshIntent::FastUi on UiGray routes to DU + force_monochrome.
        let mut dl_next = DisplayList::new();
        dl_next.push(TaggedCmd {
            cmd: PaintCmd::FillRect {
                rect: RectI32::new(64, 64, 300, 120),
                color: Gray(0x40),
                radius: 0,
            },
            bounds: RectI32::new(64, 64, 300, 120),
            clip: RectI32::new(0, 0, 1860, 2480),
            class: SurfaceClass::UiGray,
        });
        let fast_ui_plan = differ2.diff(&dl_next, RefreshIntent::FastUi, false);
        assert!(!fast_ui_plan.is_empty());
        assert_eq!(fast_ui_plan.waveform, RefreshWaveform::Du);
        assert!(!fast_ui_plan.flashing);
        assert!(fast_ui_plan.region_force_monochrome(0));
    }
}
