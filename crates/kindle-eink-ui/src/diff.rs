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

/// Arbitrated physical damage rectangles and EPDC waveform plan for one frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DamagePlan {
    pub rects: [PhysicalRect; MAX_DAMAGE_RECTS],
    pub rect_count: usize,
    pub max_class: SurfaceClass,
    pub waveform: RefreshWaveform,
    pub flashing: bool,
    pub animation: Option<SwipeDirection>,
}

impl DamagePlan {
    pub const fn empty() -> Self {
        Self {
            rects: [EMPTY_RECT; MAX_DAMAGE_RECTS],
            rect_count: 0,
            max_class: SurfaceClass::Binary,
            waveform: RefreshWaveform::Auto,
            flashing: false,
            animation: None,
        }
    }

    #[inline]
    pub fn active_rects(&self) -> &[PhysicalRect] {
        &self.rects[..self.rect_count]
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.rect_count == 0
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
    if first_frame || matches!(intent, RefreshIntent::CleanFlash) {
        return (RefreshWaveform::Gc16, true);
    }

    match max_class {
        SurfaceClass::PhotoRaw => match intent {
            RefreshIntent::FastPageTurn => (RefreshWaveform::Gl16, false),
            _ => (RefreshWaveform::Gc16, false),
        },
        SurfaceClass::UiGray => match intent {
            RefreshIntent::CleanFlash => (RefreshWaveform::Gc16, true),
            RefreshIntent::Auto
            | RefreshIntent::FastPress
            | RefreshIntent::UiNormal
            | RefreshIntent::PageTurn { .. }
            | RefreshIntent::FastPageTurn => (RefreshWaveform::Gl16, false),
        },
        SurfaceClass::Binary => match intent {
            RefreshIntent::FastPress | RefreshIntent::Auto => (RefreshWaveform::Du, false),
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
            let max_class = self
                .curr_classes
                .iter()
                .copied()
                .max()
                .unwrap_or(SurfaceClass::Binary);
            std::mem::swap(&mut self.prev_hashes, &mut self.curr_hashes);
            self.has_prev = true;

            let (waveform, flashing) = arbitrate_waveform(intent, max_class, first_frame);
            let mut rects = [EMPTY_RECT; MAX_DAMAGE_RECTS];
            rects[0] = PhysicalRect {
                x: 0,
                y: 0,
                width: self.width,
                height: self.height,
            };
            return DamagePlan {
                rects,
                rect_count: usize::from(self.width > 0 && self.height > 0),
                max_class,
                waveform,
                flashing,
                animation,
            };
        }

        let mut any_dirty = false;
        let mut max_class = SurfaceClass::Binary;
        for i in 0..self.curr_hashes.len() {
            if self.curr_hashes[i] != self.prev_hashes[i] {
                any_dirty = true;
                max_class = max_class.max(self.curr_classes[i]);
            }
        }

        if !any_dirty {
            std::mem::swap(&mut self.prev_hashes, &mut self.curr_hashes);
            return DamagePlan::empty();
        }

        let mut clusters = self.cluster_dirty_tiles();
        if max_class == SurfaceClass::PhotoRaw {
            for r in &mut clusters {
                *r = align_rect_4px(*r, self.width, self.height);
            }
            merge_overlapping(&mut clusters);
        }
        reduce_to_max_rects(&mut clusters, MAX_DAMAGE_RECTS);

        std::mem::swap(&mut self.prev_hashes, &mut self.curr_hashes);

        let (waveform, flashing) = arbitrate_waveform(intent, max_class, false);
        let mut rects = [EMPTY_RECT; MAX_DAMAGE_RECTS];
        let rect_count = clusters.len().min(MAX_DAMAGE_RECTS);
        for (slot, rect) in rects.iter_mut().zip(clusters.iter().take(rect_count)) {
            *slot = *rect;
        }
        DamagePlan {
            rects,
            rect_count,
            max_class,
            waveform,
            flashing,
            animation,
        }
    }

    fn cluster_dirty_tiles(&mut self) -> Vec<PhysicalRect> {
        self.visited.fill(false);
        let tx_count = self.tiles_x as usize;
        let ty_count = self.tiles_y as usize;
        let mut queue: VecDeque<(usize, usize)> = VecDeque::new();
        let mut boxes: Vec<PhysicalRect> = Vec::new();

        for ty in 0..ty_count {
            for tx in 0..tx_count {
                let start_idx = ty * tx_count + tx;
                if self.visited[start_idx] || self.curr_hashes[start_idx] == self.prev_hashes[start_idx]
                {
                    continue;
                }
                self.visited[start_idx] = true;
                queue.push_back((tx, ty));
                let mut min_tx = tx;
                let mut max_tx = tx;
                let mut min_ty = ty;
                let mut max_ty = ty;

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
                            {
                                self.visited[nidx] = true;
                                queue.push_back((nx, ny));
                            }
                        }
                    }
                }

                let x0 = (min_tx as u32) * TILE_SIZE;
                let y0 = (min_ty as u32) * TILE_SIZE;
                let x1 = ((max_tx as u32 + 1) * TILE_SIZE).min(self.width);
                let y1 = ((max_ty as u32 + 1) * TILE_SIZE).min(self.height);
                if x1 > x0 && y1 > y0 {
                    boxes.push(PhysicalRect {
                        x: x0 as i32,
                        y: y0 as i32,
                        width: x1 - x0,
                        height: y1 - y0,
                    });
                }
            }
        }

        merge_overlapping(&mut boxes);
        boxes
    }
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
fn rects_overlap(a: PhysicalRect, b: PhysicalRect) -> bool {
    let ax1 = i64::from(a.x) + i64::from(a.width);
    let ay1 = i64::from(a.y) + i64::from(a.height);
    let bx1 = i64::from(b.x) + i64::from(b.width);
    let by1 = i64::from(b.y) + i64::from(b.height);
    i64::from(a.x) < bx1 && i64::from(b.x) < ax1 && i64::from(a.y) < by1 && i64::from(b.y) < ay1
}

fn merge_overlapping(rects: &mut Vec<PhysicalRect>) {
    let mut changed = true;
    while changed {
        changed = false;
        'outer: for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                if rects_overlap(rects[i], rects[j]) {
                    rects[i] = rects[i].union(rects[j]);
                    rects.swap_remove(j);
                    changed = true;
                    break 'outer;
                }
            }
        }
    }
}

fn reduce_to_max_rects(rects: &mut Vec<PhysicalRect>, max_count: usize) {
    while rects.len() > max_count {
        let mut best_pair = (0usize, 1usize);
        let mut best_waste = u64::MAX;
        for i in 0..rects.len() {
            let ai = u64::from(rects[i].width) * u64::from(rects[i].height);
            for j in (i + 1)..rects.len() {
                let aj = u64::from(rects[j].width) * u64::from(rects[j].height);
                let u = rects[i].union(rects[j]);
                let au = u64::from(u.width) * u64::from(u.height);
                let waste = au.saturating_sub(ai + aj);
                if waste < best_waste {
                    best_waste = waste;
                    best_pair = (i, j);
                }
            }
        }
        let (i, j) = best_pair;
        rects[i] = rects[i].union(rects[j]);
        rects.swap_remove(j);
        merge_overlapping(rects);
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
        let r = plan.rects[0];
        assert_eq!(r.x % 4, 0);
        assert_eq!(r.y % 4, 0);
        assert_eq!(r.width % 4, 0);
        assert_eq!(r.height % 4, 0);
    }
}
