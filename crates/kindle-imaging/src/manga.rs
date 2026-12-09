//! Manga and comic-specific Gray8 image processing:
//! - Fast white-margin content crop detection ([`detect_content_crop_box`],
//!   [`detect_content_crop_box_bounded`]) built on NEON-accelerated row scanners.
//! - Contrast/black-point/white-point/gamma LUT transforms
//!   ([`build_contrast_lut`], [`build_linear_contrast_lut`],
//!   [`apply_contrast_lut_inplace`]).
//! - Recursive white-gutter X-Y projection panel splitter
//!   ([`detect_manga_panels`]) for panel-by-panel reading on compact screens.

use crate::grayscale::{find_first_below, find_last_below};

/// Detect the tight bounding box `(x, y, crop_w, crop_h)` containing all pixels
/// strictly darker than `white_threshold`, expanded symmetrically by `margin_px`
/// (clamped to `(0..w, 0..h)`).
///
/// Uses the NEON-accelerated [`find_first_below`] / [`find_last_below`] edge
/// scanners and shrinks the horizontal scan window as closer content pixels are
/// found, early-exiting on full-bleed manga pages.
///
/// Returns `(0, 0, w, h)` for all-white pages or malformed short buffers (and
/// `(0, 0, 0, 0)` when `w == 0 || h == 0`).
pub fn detect_content_crop_box(
    gray: &[u8],
    w: u32,
    h: u32,
    white_threshold: u8,
    margin_px: u32,
) -> (u32, u32, u32, u32) {
    if w == 0 || h == 0 {
        return (0, 0, 0, 0);
    }
    let width = w as usize;
    let height = h as usize;
    let Some(total) = width.checked_mul(height) else {
        return (0, 0, w, h);
    };
    if gray.len() < total {
        return (0, 0, w, h);
    }
    let active = &gray[..total];

    let mut top = None;
    for y in 0..height {
        let row = &active[y * width..(y + 1) * width];
        if find_first_below(row, white_threshold) < width {
            top = Some(y);
            break;
        }
    }
    let Some(top) = top else {
        return (0, 0, w, h);
    };

    let mut bottom = top;
    for y in (top..height).rev() {
        let row = &active[y * width..(y + 1) * width];
        if find_first_below(row, white_threshold) < width {
            bottom = y;
            break;
        }
    }

    let margin = margin_px as usize;
    let mut left = width;
    let mut right_margin = width;
    for y in top..=bottom {
        let row = &active[y * width..(y + 1) * width];
        if left > margin {
            let limit = left.min(width);
            let pos = find_first_below(&row[..limit], white_threshold);
            if pos < limit {
                left = pos;
            }
        }
        if right_margin > margin {
            let tail_len = right_margin.min(width);
            let tail = &row[width - tail_len..];
            let pos = find_last_below(tail, white_threshold);
            if pos < tail_len {
                right_margin = tail_len - 1 - pos;
            }
        }
        if left <= margin && right_margin <= margin {
            break;
        }
    }

    if left >= width || right_margin >= width {
        return (0, 0, w, h);
    }

    let right = width - 1 - right_margin;
    if left > right {
        return (0, 0, w, h);
    }

    let x0 = (left as u32).saturating_sub(margin_px);
    let y0 = (top as u32).saturating_sub(margin_px);
    let x1 = (right as u32).saturating_add(margin_px).min(w - 1);
    let y1 = (bottom as u32).saturating_add(margin_px).min(h - 1);

    (x0, y0, x1 - x0 + 1, y1 - y0 + 1)
}

/// Same as [`detect_content_crop_box`], additionally capping the discarded
/// margin on any single edge to at most `max_trim_pct` percent of that axis
/// (for example `max_trim_pct = 20` matches Aidoku's 1/5-edge safeguard for
/// mostly-white minimalist artwork).
pub fn detect_content_crop_box_bounded(
    gray: &[u8],
    w: u32,
    h: u32,
    white_threshold: u8,
    margin_px: u32,
    max_trim_pct: u32,
) -> (u32, u32, u32, u32) {
    let (x, y, cw, ch) = detect_content_crop_box(gray, w, h, white_threshold, margin_px);
    if w == 0 || h == 0 || cw == 0 || ch == 0 {
        return (x, y, cw, ch);
    }
    let pct = max_trim_pct.min(49);
    let max_trim_x = (u64::from(w) * u64::from(pct) / 100) as u32;
    let max_trim_y = (u64::from(h) * u64::from(pct) / 100) as u32;

    let x0 = x.min(max_trim_x);
    let y0 = y.min(max_trim_y);
    let x1 = (x + cw - 1).max(w.saturating_sub(max_trim_x + 1)).min(w - 1);
    let y1 = (y + ch - 1).max(h.saturating_sub(max_trim_y + 1)).min(h - 1);
    (x0, y0, x1 - x0 + 1, y1 - y0 + 1)
}

/// Build a 256-entry Gray8 contrast + gamma LUT mapping `<= black_point` to `0`,
/// `>= white_point` to `255`, and intermediate values via `(norm).powf(gamma)`.
pub fn build_contrast_lut(black_point: u8, white_point: u8, gamma: f32) -> [u8; 256] {
    let g = if gamma.is_finite() && gamma > 0.0 {
        gamma.clamp(0.1, 10.0)
    } else {
        1.0
    };
    if black_point == 0 && white_point == 255 && (g - 1.0).abs() < 1e-5 {
        return std::array::from_fn(|v| v as u8);
    }
    if white_point <= black_point {
        return std::array::from_fn(|v| if v <= usize::from(black_point) { 0 } else { 255 });
    }
    let bp = f32::from(black_point);
    let inv_span = 1.0_f32 / f32::from(white_point - black_point);
    std::array::from_fn(|v| {
        let vf = v as f32;
        if vf <= bp {
            0
        } else if v >= usize::from(white_point) {
            255
        } else {
            let norm = ((vf - bp) * inv_span).clamp(0.0, 1.0);
            let curved = if (g - 1.0).abs() < 1e-5 {
                norm
            } else {
                norm.powf(g)
            };
            (curved * 255.0).round().clamp(0.0, 255.0) as u8
        }
    })
}

/// Build a 256-entry linear contrast LUT matching Aidoku/BiliComics
/// `contrast in -100..=100` (`0` = identity).
pub fn build_linear_contrast_lut(contrast: i32) -> [u8; 256] {
    let contrast = contrast.clamp(-100, 100);
    if contrast == 0 {
        return std::array::from_fn(|v| v as u8);
    }
    let factor = (259.0 * (f64::from(contrast) + 255.0)) / (255.0 * (259.0 - f64::from(contrast)));
    std::array::from_fn(|v| (factor * (v as f64 - 128.0) + 128.0).round().clamp(0.0, 255.0) as u8)
}

/// Apply an arbitrary 256-entry Gray8 lookup table in place.
#[inline]
pub fn apply_lut_inplace(gray: &mut [u8], lut: &[u8; 256]) {
    for p in gray.iter_mut() {
        *p = lut[usize::from(*p)];
    }
}

/// Apply a black-point / white-point / gamma stretch LUT to `gray` in place.
///
/// Fast-paths to a no-op when `black_point == 0`, `white_point == 255`, and
/// `gamma ~= 1.0`.
pub fn apply_contrast_lut_inplace(gray: &mut [u8], black_point: u8, white_point: u8, gamma: f32) {
    let g = if gamma.is_finite() && gamma > 0.0 {
        gamma.clamp(0.1, 10.0)
    } else {
        1.0
    };
    if black_point == 0 && white_point == 255 && (g - 1.0).abs() < 1e-5 {
        return;
    }
    let lut = build_contrast_lut(black_point, white_point, g);
    apply_lut_inplace(gray, &lut);
}

/// Apply an in-place 3x3 separable Gaussian unsharp mask (`amount` clamped to
/// `0.0..=4.0`) to sharpen manga linework after downscaling.
///
/// Uses only three `width`-element `u16` row buffers (L1-cache friendly, zero
/// full-frame allocation). Flat regions remain unchanged and `amount <= 0.0` is
/// an immediate no-op.
pub fn apply_unsharp_mask_gray8(pixels: &mut [u8], width: usize, height: usize, amount: f32) {
    if !amount.is_finite() || amount <= 0.0 || width < 3 || height < 3 {
        return;
    }
    let Some(total) = width.checked_mul(height) else {
        return;
    };
    if pixels.len() < total {
        return;
    }
    let active = &mut pixels[..total];
    let amt_q8 = (amount.clamp(0.0, 4.0) * 256.0).round() as i32;
    if amt_q8 <= 0 {
        return;
    }

    #[inline]
    fn horiz_blur_row(src: &[u8], dst: &mut [u16]) {
        let w = src.len();
        dst[0] = u16::from(src[0]) * 3 + u16::from(src[1]);
        for x in 1..(w - 1) {
            dst[x] = u16::from(src[x - 1]) + u16::from(src[x]) * 2 + u16::from(src[x + 1]);
        }
        dst[w - 1] = u16::from(src[w - 2]) + u16::from(src[w - 1]) * 3;
    }

    let mut h_prev = vec![0u16; width];
    let mut h_curr = vec![0u16; width];
    let mut h_next = vec![0u16; width];

    horiz_blur_row(&active[..width], &mut h_curr);
    h_prev.copy_from_slice(&h_curr);

    for y in 0..height {
        if y + 1 < height {
            let next_start = (y + 1) * width;
            horiz_blur_row(&active[next_start..next_start + width], &mut h_next);
        } else {
            h_next.copy_from_slice(&h_curr);
        }

        let row = &mut active[y * width..(y + 1) * width];
        for x in 0..width {
            let blur = (i32::from(h_prev[x]) + i32::from(h_curr[x]) * 2 + i32::from(h_next[x]) + 8) >> 4;
            let orig = i32::from(row[x]);
            let detail = orig - blur;
            let sharpened = orig + ((detail * amt_q8 + if detail >= 0 { 128 } else { -128 }) >> 8);
            row[x] = sharpened.clamp(0, 255) as u8;
        }

        std::mem::swap(&mut h_prev, &mut h_curr);
        std::mem::swap(&mut h_curr, &mut h_next);
    }
}

#[derive(Clone, Copy, Debug)]
struct PanelBox {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

const PANEL_WHITE_THRESHOLD: u8 = 235;
const PANEL_MAX_DEPTH: u8 = 6;

fn tighten_box(gray: &[u8], img_w: usize, bx: PanelBox) -> Option<PanelBox> {
    let mut top = None;
    for y in bx.y..bx.y + bx.h {
        let row = &gray[(y as usize) * img_w + (bx.x as usize)
            ..(y as usize) * img_w + (bx.x as usize) + (bx.w as usize)];
        if find_first_below(row, PANEL_WHITE_THRESHOLD) < row.len() {
            top = Some(y);
            break;
        }
    }
    let top = top?;

    let mut bottom = top;
    for y in (top..bx.y + bx.h).rev() {
        let row = &gray[(y as usize) * img_w + (bx.x as usize)
            ..(y as usize) * img_w + (bx.x as usize) + (bx.w as usize)];
        if find_first_below(row, PANEL_WHITE_THRESHOLD) < row.len() {
            bottom = y;
            break;
        }
    }

    let w_usize = bx.w as usize;
    let mut left = w_usize;
    let mut right_margin = w_usize;
    for y in top..=bottom {
        let row = &gray[(y as usize) * img_w + (bx.x as usize)
            ..(y as usize) * img_w + (bx.x as usize) + w_usize];
        if left > 0 {
            let pos = find_first_below(&row[..left], PANEL_WHITE_THRESHOLD);
            if pos < left {
                left = pos;
            }
        }
        if right_margin > 0 {
            let tail = &row[w_usize - right_margin..];
            let pos = find_last_below(tail, PANEL_WHITE_THRESHOLD);
            if pos < tail.len() {
                right_margin = tail.len() - 1 - pos;
            }
        }
        if left == 0 && right_margin == 0 {
            break;
        }
    }
    if left >= w_usize || right_margin >= w_usize {
        return None;
    }
    let right = w_usize - 1 - right_margin;
    if left > right {
        return None;
    }
    let x0 = bx.x + (left as u32);
    let x1 = bx.x + (right as u32);
    Some(PanelBox {
        x: x0,
        y: top,
        w: x1 - x0 + 1,
        h: bottom - top + 1,
    })
}

/// Partition an interval `0..len` at contiguous runs where `is_gutter[i]` is
/// true and run length >= `min_gutter`, returning non-empty content spans
/// `(start, end)` whose length >= `min_part`.
fn split_by_gutters(
    is_gutter: &[bool],
    min_gutter: usize,
    min_part: usize,
) -> Vec<(usize, usize)> {
    let len = is_gutter.len();
    let mut parts = Vec::new();
    let mut seg_start = 0usize;
    let mut i = 0usize;

    while i < len {
        if is_gutter[i] {
            let run_start = i;
            while i < len && is_gutter[i] {
                i += 1;
            }
            let run_len = i - run_start;
            if run_len >= min_gutter && run_start > seg_start {
                parts.push((seg_start, run_start));
                seg_start = i;
            }
        } else {
            i += 1;
        }
    }
    if seg_start < len {
        parts.push((seg_start, len));
    }

    // Reject splits that produce fewer than 2 valid content segments.
    let valid_count = parts.iter().filter(|&&(s, e)| e - s >= min_part).count();
    if valid_count < 2 {
        return Vec::new();
    }
    parts.retain(|&(s, e)| e - s >= min_part);
    parts
}

#[allow(clippy::too_many_arguments)]
fn split_panels_recursive(
    gray: &[u8],
    img_w: u32,
    img_h: u32,
    bx: PanelBox,
    rtl: bool,
    depth: u8,
    min_panel_w: u32,
    min_panel_h: u32,
    min_gutter_w: usize,
    min_gutter_h: usize,
    out: &mut Vec<(u32, u32, u32, u32)>,
) {
    let Some(tight) = tighten_box(gray, img_w as usize, bx) else {
        return;
    };
    if depth >= PANEL_MAX_DEPTH || (tight.w < min_panel_w * 2 && tight.h < min_panel_h * 2) {
        out.push(pad_panel(tight, img_w, img_h, 2));
        return;
    }

    let img_w_usize = img_w as usize;

    // 1. Horizontal white-gutter projection (splits manga tiers top-to-bottom).
    if tight.h >= min_panel_h * 2 {
        let row_noise_cap = (tight.w as usize) / 100;
        let mut row_is_gutter = vec![false; tight.h as usize];
        for dy in 0..tight.h as usize {
            let y = (tight.y as usize) + dy;
            let row = &gray[y * img_w_usize + (tight.x as usize)
                ..y * img_w_usize + (tight.x as usize) + (tight.w as usize)];
            let mut dark = 0usize;
            for &px in row {
                if px < PANEL_WHITE_THRESHOLD {
                    dark += 1;
                    if dark > row_noise_cap {
                        break;
                    }
                }
            }
            row_is_gutter[dy] = dark <= row_noise_cap;
        }
        let h_parts = split_by_gutters(&row_is_gutter, min_gutter_h, min_panel_h as usize);
        if h_parts.len() >= 2 {
            let before = out.len();
            for (s, e) in h_parts {
                let sub = PanelBox {
                    x: tight.x,
                    y: tight.y + (s as u32),
                    w: tight.w,
                    h: (e - s) as u32,
                };
                split_panels_recursive(
                    gray,
                    img_w,
                    img_h,
                    sub,
                    rtl,
                    depth + 1,
                    min_panel_w,
                    min_panel_h,
                    min_gutter_w,
                    min_gutter_h,
                    out,
                );
            }
            if out.len() > before {
                return;
            }
        }
    }

    // 2. Vertical white-gutter projection (splits columns RTL or LTR).
    if tight.w >= min_panel_w * 2 {
        let col_noise_cap = (tight.h as usize) / 100;
        let mut col_dark = vec![0usize; tight.w as usize];
        for dy in 0..tight.h as usize {
            let y = (tight.y as usize) + dy;
            let row = &gray[y * img_w_usize + (tight.x as usize)
                ..y * img_w_usize + (tight.x as usize) + (tight.w as usize)];
            for (dx, &px) in row.iter().enumerate() {
                if px < PANEL_WHITE_THRESHOLD {
                    col_dark[dx] += 1;
                }
            }
        }
        let col_is_gutter: Vec<bool> = col_dark.into_iter().map(|d| d <= col_noise_cap).collect();
        let mut v_parts = split_by_gutters(&col_is_gutter, min_gutter_w, min_panel_w as usize);
        if v_parts.len() >= 2 {
            if rtl {
                v_parts.reverse();
            }
            let before = out.len();
            for (s, e) in v_parts {
                let sub = PanelBox {
                    x: tight.x + (s as u32),
                    y: tight.y,
                    w: (e - s) as u32,
                    h: tight.h,
                };
                split_panels_recursive(
                    gray,
                    img_w,
                    img_h,
                    sub,
                    rtl,
                    depth + 1,
                    min_panel_w,
                    min_panel_h,
                    min_gutter_w,
                    min_gutter_h,
                    out,
                );
            }
            if out.len() > before {
                return;
            }
        }
    }

    // Leaf panel.
    out.push(pad_panel(tight, img_w, img_h, 2));
}

#[inline]
fn pad_panel(bx: PanelBox, img_w: u32, img_h: u32, pad: u32) -> (u32, u32, u32, u32) {
    let x0 = bx.x.saturating_sub(pad);
    let y0 = bx.y.saturating_sub(pad);
    let x1 = bx.x.saturating_add(bx.w - 1).saturating_add(pad).min(img_w - 1);
    let y1 = bx.y.saturating_add(bx.h - 1).saturating_add(pad).min(img_h - 1);
    (x0, y0, x1 - x0 + 1, y1 - y0 + 1)
}

/// Detect manga panels via recursive white-gutter X-Y projection cuts and return
/// their bounding boxes `(x, y, width, height)` in reading order:
/// - Top-to-bottom across horizontal tiers.
/// - Right-to-left within each tier when `rtl == true` (Japanese manga), or
///   left-to-right when `rtl == false` (Western comics).
///
/// Always returns at least one full-page box for non-empty valid images (or an
/// empty `Vec` if `w == 0`, `h == 0`, or `gray.len() < w * h`).
pub fn detect_manga_panels(gray: &[u8], w: u32, h: u32, rtl: bool) -> Vec<(u32, u32, u32, u32)> {
    let Some(total) = (w as usize).checked_mul(h as usize) else {
        return Vec::new();
    };
    if total == 0 || gray.len() < total {
        return Vec::new();
    }
    let active = &gray[..total];
    let (cx, cy, cw, ch) = detect_content_crop_box(active, w, h, PANEL_WHITE_THRESHOLD, 2);
    let min_panel_w = (w / 6).max(16);
    let min_panel_h = (h / 6).max(16);
    let min_gutter_w = ((w / 120) as usize).max(4);
    let min_gutter_h = ((h / 120) as usize).max(4);

    let mut panels = Vec::new();
    split_panels_recursive(
        active,
        w,
        h,
        PanelBox {
            x: cx,
            y: cy,
            w: cw,
            h: ch,
        },
        rtl,
        0,
        min_panel_w,
        min_panel_h,
        min_gutter_w,
        min_gutter_h,
        &mut panels,
    );
    if panels.is_empty() {
        panels.push((0, 0, w, h));
    }
    panels
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill_rect(buf: &mut [u8], w: u32, x: u32, y: u32, rw: u32, rh: u32, val: u8) {
        for py in y..y + rh {
            let row = (py as usize) * (w as usize);
            for px in x..x + rw {
                buf[row + (px as usize)] = val;
            }
        }
    }

    #[test]
    fn detect_content_crop_box_trims_white_margins_and_preserves_blank_pages() {
        let w = 120u32;
        let h = 160u32;
        let mut page = vec![255u8; (w * h) as usize];
        // Blank page stays intact.
        assert_eq!(detect_content_crop_box(&page, w, h, 247, 2), (0, 0, w, h));

        // Draw artwork in [20..100, 30..130].
        fill_rect(&mut page, w, 20, 30, 80, 100, 40);
        assert_eq!(detect_content_crop_box(&page, w, h, 247, 2), (18, 28, 84, 104));
        assert_eq!(detect_content_crop_box(&page, w, h, 247, 0), (20, 30, 80, 100));

        // Bounded crop caps discard at 10% per edge (12px x, 16px y).
        let (bx, by, bw, bh) = detect_content_crop_box_bounded(&page, w, h, 247, 2, 10);
        assert_eq!((bx, by), (12, 16));
        assert_eq!(bx + bw, w - 12);
        assert_eq!(by + bh, h - 16);
    }

    #[test]
    fn contrast_lut_endpoints_gamma_and_identity_fast_path() {
        let mut identity = vec![0u8, 17, 128, 240, 255];
        let orig = identity.clone();
        apply_contrast_lut_inplace(&mut identity, 0, 255, 1.0);
        assert_eq!(identity, orig);

        let mut stretched = vec![10u8, 20, 128, 235, 250];
        apply_contrast_lut_inplace(&mut stretched, 20, 235, 1.0);
        assert_eq!(stretched[0], 0);
        assert_eq!(stretched[1], 0);
        assert_eq!(stretched[3], 255);
        assert_eq!(stretched[4], 255);
        assert!((i32::from(stretched[2]) - 128).abs() <= 2);

        // Gamma > 1 darkens midtones; gamma < 1 brightens midtones.
        let mut darker = vec![128u8];
        let mut brighter = vec![128u8];
        apply_contrast_lut_inplace(&mut darker, 0, 255, 1.8);
        apply_contrast_lut_inplace(&mut brighter, 0, 255, 0.6);
        assert!(darker[0] < 128);
        assert!(brighter[0] > 128);

        // Degenerate black_point >= white_point does not panic or divide by zero.
        let mut bin = vec![50u8, 100, 150];
        apply_contrast_lut_inplace(&mut bin, 100, 100, 1.0);
        assert_eq!(bin, vec![0, 0, 255]);
    }

    #[test]
    fn detect_manga_panels_splits_2x2_and_asymmetric_layouts_in_rtl_and_ltr_order() {
        let w = 240u32;
        let h = 320u32;
        let mut page = vec![255u8; (w * h) as usize];

        // 2x2 grid with 20px white gutters:
        // TL: (10, 10, 100, 140), TR: (130, 10, 100, 140)
        // BL: (10, 170, 100, 140), BR: (130, 170, 100, 140)
        fill_rect(&mut page, w, 10, 10, 100, 140, 20);
        fill_rect(&mut page, w, 130, 10, 100, 140, 20);
        fill_rect(&mut page, w, 10, 170, 100, 140, 20);
        fill_rect(&mut page, w, 130, 170, 100, 140, 20);

        let rtl_panels = detect_manga_panels(&page, w, h, true);
        assert_eq!(rtl_panels.len(), 4);
        // Order: TR -> TL -> BR -> BL
        assert!(rtl_panels[0].0 > rtl_panels[1].0 && rtl_panels[0].1 == rtl_panels[1].1);
        assert!(rtl_panels[2].1 > rtl_panels[0].1);
        assert!(rtl_panels[2].0 > rtl_panels[3].0);

        let ltr_panels = detect_manga_panels(&page, w, h, false);
        assert_eq!(ltr_panels.len(), 4);
        // Order: TL -> TR -> BL -> BR
        assert!(ltr_panels[0].0 < ltr_panels[1].0 && ltr_panels[0].1 == ltr_panels[1].1);
        assert!(ltr_panels[2].0 < ltr_panels[3].0);

        // Asymmetric L-layout: tall right column + two stacked left panels (no full-width H gutter).
        let mut asym = vec![255u8; (w * h) as usize];
        fill_rect(&mut asym, w, 130, 10, 100, 300, 30); // Right full height
        fill_rect(&mut asym, w, 10, 10, 100, 140, 30); // Left top
        fill_rect(&mut asym, w, 10, 170, 100, 140, 30); // Left bottom
        let asym_rtl = detect_manga_panels(&asym, w, h, true);
        assert_eq!(asym_rtl.len(), 3);
        // RTL reads full-height Right panel first, then Left-Top, then Left-Bottom.
        assert!(asym_rtl[0].0 >= 125);
        assert!(asym_rtl[1].0 <= 12 && asym_rtl[1].1 < asym_rtl[2].1);
    }

    #[test]
    fn unsharp_mask_sharpens_edges_and_preserves_flat_regions() {
        // Flat image stays bit-identical.
        let mut flat = vec![140u8; 32 * 32];
        apply_unsharp_mask_gray8(&mut flat, 32, 32, 1.5);
        assert!(flat.iter().all(|&p| p == 140));

        // Zero or negative amount is a no-op.
        let mut step = vec![200u8; 16 * 16];
        for y in 0..16 {
            for x in 8..16 {
                step[y * 16 + x] = 60;
            }
        }
        let orig = step.clone();
        apply_unsharp_mask_gray8(&mut step, 16, 16, 0.0);
        assert_eq!(step, orig);

        // Positive amount increases edge contrast across the vertical stroke boundary (x=7 vs x=8).
        apply_unsharp_mask_gray8(&mut step, 16, 16, 1.2);
        let light_edge = step[8 * 16 + 7];
        let dark_edge = step[8 * 16 + 8];
        assert!(light_edge > 200, "light side of edge should brighten: {light_edge}");
        assert!(dark_edge < 60, "dark side of edge should darken: {dark_edge}");
        // Interior away from the edge remains untouched.
        assert_eq!(step[8 * 16 + 2], 200);
        assert_eq!(step[8 * 16 + 13], 60);
    }
}
