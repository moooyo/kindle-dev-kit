//! Multi-image comic/webtoon composition primitives:
//! - [`VerticalStripCompositor`]: multi-image tiled vertical webtoon renderer
//!   that scales every strip image proportionally to `viewport_width` (never
//!   squishing tall strips into viewport height) and slices cleanly across
//!   adjacent strip image boundaries on demand.
//! - [`DoubleSpreadComposer`]: combines two portrait pages side-by-side in RTL
//!   or LTR order into one landscape framebuffer, OR splits a wide landscape
//!   spread into two portrait halves in reading order (e.g. for KPW6).

use std::sync::Arc;

use crate::ImagingError;
use crate::triangle_q15::{SourceRect, resize_gray_triangle_q15};

#[derive(Clone, Debug)]
struct StripTile {
    pixels: Arc<[u8]>,
    src_width: u32,
    src_height: u32,
    scaled_height: u32,
    y_start: u32,
    y_end: u32,
}

/// Multi-image tiled vertical strip renderer for webtoons and long-scroll comics.
///
/// Each pushed image is virtually scaled to `viewport_width` while strictly
/// preserving its aspect ratio (`scaled_h = round(src_h * viewport_width / src_w)`).
/// Only the visible slice intersecting `[scroll_y, scroll_y + viewport_height)`
/// is rasterized during [`Self::render_viewport`], slicing seamlessly across
/// adjacent strip image boundaries without ever allocating a full multi-screen
/// scaled strip in RAM.
#[derive(Clone, Debug)]
pub struct VerticalStripCompositor {
    viewport_width: u32,
    background: u8,
    tiles: Vec<StripTile>,
    total_height: u32,
}

impl VerticalStripCompositor {
    /// Create an empty compositor targeting `viewport_width` pixels wide.
    pub fn new(viewport_width: u32) -> Self {
        Self {
            viewport_width: viewport_width.max(1),
            background: 255,
            tiles: Vec::new(),
            total_height: 0,
        }
    }

    /// Override the background fill luma used below the end of the strip (default `255` white).
    pub const fn with_background(mut self, background: u8) -> Self {
        self.background = background;
        self
    }

    #[inline]
    pub const fn viewport_width(&self) -> u32 {
        self.viewport_width
    }

    #[inline]
    pub fn tile_count(&self) -> usize {
        self.tiles.len()
    }

    #[inline]
    pub const fn total_height(&self) -> u32 {
        self.total_height
    }

    /// Return the virtual scaled vertical `(y_start, y_end)` span for tile `index`.
    pub fn tile_vertical_range(&self, index: usize) -> Option<(u32, u32)> {
        self.tiles.get(index).map(|t| (t.y_start, t.y_end))
    }

    /// Remove all registered strip images.
    pub fn clear(&mut self) {
        self.tiles.clear();
        self.total_height = 0;
    }

    /// Append a Gray8 strip image (`width x height`), scaling its virtual height
    /// proportionally to `viewport_width` without ever squishing it to viewport height.
    pub fn push_image(
        &mut self,
        pixels: impl Into<Arc<[u8]>>,
        width: u32,
        height: u32,
    ) -> Result<usize, ImagingError> {
        let pixels: Arc<[u8]> = pixels.into();
        if width == 0 || height == 0 {
            return Err(ImagingError::InvalidBuffer);
        }
        let needed = (width as usize)
            .checked_mul(height as usize)
            .ok_or(ImagingError::DimensionOverflow)?;
        if pixels.len() < needed {
            return Err(ImagingError::InvalidBuffer);
        }

        let scaled_h_u64 = (u64::from(height) * u64::from(self.viewport_width)
            + u64::from(width) / 2)
            / u64::from(width);
        let scaled_height = u32::try_from(scaled_h_u64.max(1))
            .map_err(|_| ImagingError::DimensionOverflow)?;
        let y_start = self.total_height;
        let y_end = y_start
            .checked_add(scaled_height)
            .ok_or(ImagingError::DimensionOverflow)?;

        let idx = self.tiles.len();
        self.tiles.push(StripTile {
            pixels,
            src_width: width,
            src_height: height,
            scaled_height,
            y_start,
            y_end,
        });
        self.total_height = y_end;
        Ok(idx)
    }

    /// Render the visible viewport slice `[scroll_y .. scroll_y + viewport_height)`
    /// into a tightly packed `viewport_width * viewport_height` Gray8 buffer.
    pub fn render_viewport(
        &self,
        scroll_y: u32,
        viewport_height: u32,
    ) -> Result<Vec<u8>, ImagingError> {
        if viewport_height == 0 {
            return Err(ImagingError::InvalidBuffer);
        }
        let vw = self.viewport_width as usize;
        let vh = viewport_height as usize;
        let total = vw.checked_mul(vh).ok_or(ImagingError::DimensionOverflow)?;
        let mut out = vec![self.background; total];
        if self.tiles.is_empty() {
            return Ok(out);
        }

        let view_start = scroll_y;
        let view_end = scroll_y.saturating_add(viewport_height);
        // Binary search for the first tile whose `y_end > view_start`.
        let first_idx = self.tiles.partition_point(|t| t.y_end <= view_start);

        for tile in &self.tiles[first_idx..] {
            if tile.y_start >= view_end {
                break;
            }
            let overlap_start = tile.y_start.max(view_start);
            let overlap_end = tile.y_end.min(view_end);
            if overlap_end <= overlap_start {
                continue;
            }

            let dst_y0 = (overlap_start - view_start) as usize;
            let slice_h = overlap_end - overlap_start;
            let local_y0 = overlap_start - tile.y_start;
            let local_y1 = overlap_end - tile.y_start;

            // Map scaled local row range `[local_y0, local_y1)` back to source rows.
            let src_y0 = ((u64::from(local_y0) * u64::from(tile.src_height))
                / u64::from(tile.scaled_height))
                .min(u64::from(tile.src_height - 1)) as u32;
            let src_y1 = ((u64::from(local_y1) * u64::from(tile.src_height)
                + u64::from(tile.scaled_height) - 1)
                / u64::from(tile.scaled_height))
                .clamp(u64::from(src_y0 + 1), u64::from(tile.src_height))
                as u32;

            let crop = SourceRect {
                x: 0,
                y: src_y0,
                width: tile.src_width,
                height: (src_y1 - src_y0).max(1),
            };
            let resized = resize_gray_triangle_q15(
                &tile.pixels,
                tile.src_width,
                tile.src_height,
                crop,
                self.viewport_width,
                slice_h,
            )?;

            let dst_off = dst_y0 * vw;
            let copy_len = (slice_h as usize) * vw;
            out[dst_off..dst_off + copy_len].copy_from_slice(&resized[..copy_len]);
        }

        Ok(out)
    }
}

/// Reading progression order for two-page spreads and wide-spread splitting.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum SpreadOrder {
    /// Japanese manga order: first page on right, second page on left.
    #[default]
    Rtl,
    /// Western comic/book order: first page on left, second page on right.
    Ltr,
}

/// Tightly packed Gray8 output image produced by [`DoubleSpreadComposer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposedGrayImage {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Landscape double-spread composer and portrait half-spread splitter.
///
/// - [`Self::compose_pair`]: places two pages side-by-side in RTL or LTR order
///   into a single landscape framebuffer (`target_w x target_h`), flush toward
///   the center spine gutter while preserving each page's aspect ratio.
/// - [`Self::split_wide_spread`]: splits a wide landscape two-page spread into
///   two portrait halves (`target_w x target_h`) ordered in RTL or LTR reading
///   order for compact screens such as Kindle Paperwhite 6.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoubleSpreadComposer {
    pub order: SpreadOrder,
    /// Center spine gutter in pixels between paired pages (default `0`).
    pub gutter_px: u32,
    /// Background fill luma for gutter and letterbox areas (default `255` white).
    pub background: u8,
}

impl Default for DoubleSpreadComposer {
    fn default() -> Self {
        Self::new(SpreadOrder::Rtl)
    }
}

impl DoubleSpreadComposer {
    pub const fn new(order: SpreadOrder) -> Self {
        Self {
            order,
            gutter_px: 0,
            background: 255,
        }
    }

    pub const fn with_gutter(mut self, gutter_px: u32) -> Self {
        self.gutter_px = gutter_px;
        self
    }

    pub const fn with_background(mut self, background: u8) -> Self {
        self.background = background;
        self
    }

    /// Returns `true` when `(width, height)` has a landscape spread aspect ratio
    /// (`width / height >= 1.15`).
    #[inline]
    pub const fn is_wide_spread(width: u32, height: u32) -> bool {
        width > 0 && height > 0 && (width as u64) * 100 >= (height as u64) * 115
    }

    /// Combine two Gray8 pages `(first, second)` in reading order (`Rtl` puts
    /// `first` on the right and `second` on the left; `Ltr` puts `first` on the
    /// left and `second` on the right) into a single `target_w x target_h` frame.
    pub fn compose_pair(
        &self,
        first: (&[u8], u32, u32),
        second: (&[u8], u32, u32),
        target_w: u32,
        target_h: u32,
    ) -> Result<ComposedGrayImage, ImagingError> {
        if target_w < 2 || target_h == 0 {
            return Err(ImagingError::InvalidBuffer);
        }
        validate_gray_slice(first.0, first.1, first.2)?;
        validate_gray_slice(second.0, second.1, second.2)?;

        let total = (target_w as usize)
            .checked_mul(target_h as usize)
            .ok_or(ImagingError::DimensionOverflow)?;
        let mut canvas = vec![self.background; total];

        let max_gutter = target_w.saturating_sub(2);
        let gutter = self.gutter_px.min(max_gutter);
        let left_slot_w = (target_w - gutter) / 2;
        let right_slot_w = target_w - gutter - left_slot_w;
        let right_slot_x = left_slot_w + gutter;

        let (left_page, right_page) = match self.order {
            SpreadOrder::Rtl => (second, first),
            SpreadOrder::Ltr => (first, second),
        };

        // Left page aligns flush against the center spine (right edge of left slot).
        let (lw, lh) = fit_dimensions(left_page.1, left_page.2, left_slot_w, target_h);
        let left_resized = resize_gray_triangle_q15(
            left_page.0,
            left_page.1,
            left_page.2,
            SourceRect::full(left_page.1, left_page.2),
            lw,
            lh,
        )?;
        let lx = left_slot_w - lw;
        let ly = (target_h - lh) / 2;
        blit_rect(&mut canvas, target_w, &left_resized, lw, lh, lx, ly);

        // Right page aligns flush against the center spine (left edge of right slot).
        let (rw, rh) = fit_dimensions(right_page.1, right_page.2, right_slot_w, target_h);
        let right_resized = resize_gray_triangle_q15(
            right_page.0,
            right_page.1,
            right_page.2,
            SourceRect::full(right_page.1, right_page.2),
            rw,
            rh,
        )?;
        let rx = right_slot_x;
        let ry = (target_h - rh) / 2;
        blit_rect(&mut canvas, target_w, &right_resized, rw, rh, rx, ry);

        Ok(ComposedGrayImage {
            pixels: canvas,
            width: target_w,
            height: target_h,
        })
    }

    /// Split a wide landscape two-page spread (`width x height`) into two
    /// portrait `target_w x target_h` halves ordered in [`Self::order`]:
    /// - `Rtl`: `[right_half, left_half]` (Japanese manga order for KPW6)
    /// - `Ltr`: `[left_half, right_half]` (Western comic order for KPW6)
    pub fn split_wide_spread(
        &self,
        spread: &[u8],
        width: u32,
        height: u32,
        target_w: u32,
        target_h: u32,
    ) -> Result<[ComposedGrayImage; 2], ImagingError> {
        if width < 2 || height == 0 || target_w == 0 || target_h == 0 {
            return Err(ImagingError::InvalidBuffer);
        }
        validate_gray_slice(spread, width, height)?;

        let mid = width / 2;
        let left_crop = SourceRect {
            x: 0,
            y: 0,
            width: mid,
            height,
        };
        let right_crop = SourceRect {
            x: mid,
            y: 0,
            width: width - mid,
            height,
        };

        let (first_crop, second_crop) = match self.order {
            SpreadOrder::Rtl => (right_crop, left_crop),
            SpreadOrder::Ltr => (left_crop, right_crop),
        };

        let first = render_cropped_half(
            spread,
            width,
            height,
            first_crop,
            target_w,
            target_h,
            self.background,
        )?;
        let second = render_cropped_half(
            spread,
            width,
            height,
            second_crop,
            target_w,
            target_h,
            self.background,
        )?;
        Ok([first, second])
    }
}

fn validate_gray_slice(pixels: &[u8], width: u32, height: u32) -> Result<(), ImagingError> {
    if width == 0 || height == 0 {
        return Err(ImagingError::InvalidBuffer);
    }
    let needed = (width as usize)
        .checked_mul(height as usize)
        .ok_or(ImagingError::DimensionOverflow)?;
    if pixels.len() < needed {
        return Err(ImagingError::InvalidBuffer);
    }
    Ok(())
}

#[inline]
fn fit_dimensions(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let sw = u64::from(src_w.max(1));
    let sh = u64::from(src_h.max(1));
    let mw = u64::from(max_w.max(1));
    let mh = u64::from(max_h.max(1));
    if sw * mh >= sh * mw {
        let out_h = ((sh * mw + sw / 2) / sw).clamp(1, mh) as u32;
        (max_w.max(1), out_h)
    } else {
        let out_w = ((sw * mh + sh / 2) / sh).clamp(1, mw) as u32;
        (out_w, max_h.max(1))
    }
}

fn blit_rect(
    dst: &mut [u8],
    dst_w: u32,
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_x: u32,
    dst_y: u32,
) {
    let dw = dst_w as usize;
    let sw = src_w as usize;
    let dx = dst_x as usize;
    let dy = dst_y as usize;
    for row in 0..(src_h as usize) {
        let s_off = row * sw;
        let d_off = (dy + row) * dw + dx;
        dst[d_off..d_off + sw].copy_from_slice(&src[s_off..s_off + sw]);
    }
}

fn render_cropped_half(
    spread: &[u8],
    src_w: u32,
    src_h: u32,
    crop: SourceRect,
    target_w: u32,
    target_h: u32,
    background: u8,
) -> Result<ComposedGrayImage, ImagingError> {
    let total = (target_w as usize)
        .checked_mul(target_h as usize)
        .ok_or(ImagingError::DimensionOverflow)?;
    let mut canvas = vec![background; total];
    let (fw, fh) = fit_dimensions(crop.width, crop.height, target_w, target_h);
    let resized = resize_gray_triangle_q15(spread, src_w, src_h, crop, fw, fh)?;
    let ox = (target_w - fw) / 2;
    let oy = (target_h - fh) / 2;
    blit_rect(&mut canvas, target_w, &resized, fw, fh, ox, oy);
    Ok(ComposedGrayImage {
        pixels: canvas,
        width: target_w,
        height: target_h,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertical_strip_compositor_preserves_aspect_and_slices_across_tile_seams() {
        // Two tall webtoon strips: 100x300 (value 40) and 200x400 (value 180).
        // Scaled to viewport_width=200:
        //   tile 0 -> height 600 (y in 0..600)
        //   tile 1 -> height 400 (y in 600..1000)
        let mut comp = VerticalStripCompositor::new(200).with_background(255);
        comp.push_image(vec![40u8; 100 * 300], 100, 300).unwrap();
        comp.push_image(vec![180u8; 200 * 400], 200, 400).unwrap();

        assert_eq!(comp.tile_count(), 2);
        assert_eq!(comp.tile_vertical_range(0), Some((0, 600)));
        assert_eq!(comp.tile_vertical_range(1), Some((600, 1000)));
        assert_eq!(comp.total_height(), 1000);

        // Render a 200x200 viewport spanning the exact seam [500..700):
        // rows 0..100 come from tile 0 (luma 40), rows 100..200 from tile 1 (luma 180).
        let frame = comp.render_viewport(500, 200).unwrap();
        assert_eq!(frame.len(), 200 * 200);
        for y in 0..100 {
            assert!(
                frame[y * 200..(y + 1) * 200].iter().all(|&p| p == 40),
                "top half row {y} should come from tile 0"
            );
        }
        for y in 100..200 {
            assert!(
                frame[y * 200..(y + 1) * 200].iter().all(|&p| p == 180),
                "bottom half row {y} should come from tile 1"
            );
        }

        // Viewport extending past end of strip fills remainder cleanly with background.
        let tail = comp.render_viewport(950, 100).unwrap();
        assert!(tail[..50 * 200].iter().all(|&p| p == 180));
        assert!(tail[50 * 200..].iter().all(|&p| p == 255));
    }

    #[test]
    fn double_spread_composer_composes_rtl_ltr_and_splits_wide_spread_for_kpw6() {
        let p1 = vec![34u8; 60 * 90]; // page 1 (dark)
        let p2 = vec![170u8; 60 * 90]; // page 2 (mid-light)

        // RTL: page 1 on right half, page 2 on left half, with 4px white gutter.
        let rtl = DoubleSpreadComposer::new(SpreadOrder::Rtl)
            .with_gutter(4)
            .with_background(255);
        let spread_rtl = rtl.compose_pair((&p1, 60, 90), (&p2, 60, 90), 124, 90).unwrap();
        assert_eq!((spread_rtl.width, spread_rtl.height), (124, 90));
        // Left half (x=10) is page 2 (170), gutter (x=61) is 255, right half (x=100) is page 1 (34).
        assert_eq!(spread_rtl.pixels[45 * 124 + 10], 170);
        assert_eq!(spread_rtl.pixels[45 * 124 + 61], 255);
        assert_eq!(spread_rtl.pixels[45 * 124 + 100], 34);

        // LTR: page 1 on left half, page 2 on right half.
        let ltr = DoubleSpreadComposer::new(SpreadOrder::Ltr).with_gutter(4);
        let spread_ltr = ltr.compose_pair((&p1, 60, 90), (&p2, 60, 90), 124, 90).unwrap();
        assert_eq!(spread_ltr.pixels[45 * 124 + 10], 34);
        assert_eq!(spread_ltr.pixels[45 * 124 + 100], 170);

        // Split wide landscape spread into two portrait halves for KPW6.
        assert!(DoubleSpreadComposer::is_wide_spread(200, 120));
        assert!(!DoubleSpreadComposer::is_wide_spread(100, 140));
        let mut wide = vec![0u8; 200 * 120];
        for y in 0..120 {
            for x in 0..100 {
                wide[y * 200 + x] = 51; // left half
            }
            for x in 100..200 {
                wide[y * 200 + x] = 204; // right half
            }
        }
        let rtl_halves = rtl.split_wide_spread(&wide, 200, 120, 100, 120).unwrap();
        // RTL returns right half (204) first, then left half (51).
        assert!(rtl_halves[0].pixels.iter().all(|&p| p == 204));
        assert!(rtl_halves[1].pixels.iter().all(|&p| p == 51));

        let ltr_halves = ltr.split_wide_spread(&wide, 200, 120, 100, 120).unwrap();
        // LTR returns left half (51) first, then right half (204).
        assert!(ltr_halves[0].pixels.iter().all(|&p| p == 51));
        assert!(ltr_halves[1].pixels.iter().all(|&p| p == 204));
    }
}
