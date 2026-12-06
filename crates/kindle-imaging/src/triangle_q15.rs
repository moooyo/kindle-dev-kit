//! Fast exact-sum Q15 fixed-point separable Triangle grayscale resizer.
//!
//! Sampling coordinates and normalized Triangle weights match `image` 0.25's
//! separable filter, quantized to exact-sum Q15 (`32768`) integer weights with
//! a single-row Q7 (`u16`) vertical intermediate. Uniform gray tones map
//! bit-identically across `0..=255`, every pixel stays within 1 LSB of the
//! floating-point [`crate::ResizeFilter::Triangle`] reference, and optional
//! row-fused emission lets callers quantize or dither directly from L1 cache.

use crate::ImagingError;

const Q15_SCALE: u32 = 1 << 15;
const VERT_ROUND: u32 = 1 << 7;
const VERT_SHIFT: u32 = 8;
const HORIZ_ROUND: u32 = 1 << 21;
const HORIZ_SHIFT: u32 = 22;
const CANCEL_ROW_STRIDE: u32 = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl SourceRect {
    pub const fn full(width: u32, height: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            width,
            height,
        }
    }
}

struct Axis {
    src_len: u32,
    ratio: f32,
    scale: f32,
    support: f32,
}

impl Axis {
    fn new(src_len: u32, dst_len: u32) -> Self {
        let ratio = src_len as f32 / dst_len as f32;
        let scale = if ratio < 1.0 { 1.0 } else { ratio };
        let support = 1.0 * scale;
        Self {
            src_len,
            ratio,
            scale,
            support,
        }
    }

    fn weights(&self, out_pos: u32, out_q15: &mut Vec<u16>, scratch: &mut Vec<f32>) -> usize {
        let center = (out_pos as f32 + 0.5) * self.ratio;
        let first = ((center - self.support).floor() as i64).clamp(0, i64::from(self.src_len) - 1);
        let end = ((center + self.support).ceil() as i64).clamp(first + 1, i64::from(self.src_len));
        let center = center - 0.5;

        scratch.clear();
        let mut sum = 0.0_f32;
        for pos in first..end {
            let x = ((pos as f32 - center) / self.scale).abs();
            let w = if x < 1.0 { 1.0 - x } else { 0.0 };
            scratch.push(w);
            sum += w;
        }
        quantize_q15_weights(scratch, sum, out_q15);
        first as usize
    }
}

/// Quantize non-negative filter weights to exact-sum Q15 (`32768`) integers,
/// distributing any rounding remainder onto the largest-weight tap so constant
/// fields remain exact across all 256 gray levels.
fn quantize_q15_weights(raw: &[f32], sum: f32, out: &mut Vec<u16>) {
    out.clear();
    if raw.is_empty() {
        return;
    }
    if sum <= 0.0 {
        out.resize(raw.len(), 0);
        out[0] = Q15_SCALE as u16;
        return;
    }
    let inv = (Q15_SCALE as f32) / sum;
    let mut total: u32 = 0;
    let mut max_idx = 0usize;
    let mut max_val = 0u16;
    for (idx, &w) in raw.iter().enumerate() {
        let q = (w * inv).round().clamp(0.0, Q15_SCALE as f32) as u16;
        if q >= max_val {
            max_val = q;
            max_idx = idx;
        }
        total += u32::from(q);
        out.push(q);
    }
    if total < Q15_SCALE {
        out[max_idx] = out[max_idx].saturating_add((Q15_SCALE - total) as u16);
    } else if total > Q15_SCALE {
        let mut excess = total - Q15_SCALE;
        if u32::from(out[max_idx]) >= excess {
            out[max_idx] -= excess as u16;
        } else {
            for w in out.iter_mut() {
                let take = u32::from(*w).min(excess);
                *w -= take as u16;
                excess -= take;
                if excess == 0 {
                    break;
                }
            }
        }
    }
}

#[inline]
fn write_vertical_row(
    src: &[u8],
    src_stride: usize,
    src_start: usize,
    weights: &[u16],
    acc: &mut [u32],
    dst_q7: &mut [u16],
) {
    let width = dst_q7.len();
    match weights {
        [w0] => {
            let row = &src[src_start..src_start + width];
            let w0 = u32::from(*w0);
            if w0 == Q15_SCALE {
                for (d, &p) in dst_q7.iter_mut().zip(row) {
                    *d = u16::from(p) << 7;
                }
            } else {
                for (d, &p) in dst_q7.iter_mut().zip(row) {
                    *d = ((u32::from(p) * w0 + VERT_ROUND) >> VERT_SHIFT) as u16;
                }
            }
        }
        [w0, w1] => {
            let r0 = &src[src_start..src_start + width];
            let r1 = &src[src_start + src_stride..src_start + src_stride + width];
            let (w0, w1) = (u32::from(*w0), u32::from(*w1));
            for ((d, &p0), &p1) in dst_q7.iter_mut().zip(r0).zip(r1) {
                *d = ((u32::from(p0) * w0 + u32::from(p1) * w1 + VERT_ROUND) >> VERT_SHIFT) as u16;
            }
        }
        [w0, w1, w2] => {
            let r0 = &src[src_start..src_start + width];
            let r1 = &src[src_start + src_stride..src_start + src_stride + width];
            let r2 = &src[src_start + 2 * src_stride..src_start + 2 * src_stride + width];
            let (w0, w1, w2) = (u32::from(*w0), u32::from(*w1), u32::from(*w2));
            for (((d, &p0), &p1), &p2) in dst_q7.iter_mut().zip(r0).zip(r1).zip(r2) {
                *d = ((u32::from(p0) * w0
                    + u32::from(p1) * w1
                    + u32::from(p2) * w2
                    + VERT_ROUND)
                    >> VERT_SHIFT) as u16;
            }
        }
        _ => {
            let mut initialized = false;
            for (tap, &w) in weights.iter().enumerate() {
                if w == 0 {
                    continue;
                }
                let w32 = u32::from(w);
                let row =
                    &src[src_start + tap * src_stride..src_start + tap * src_stride + width];
                if !initialized {
                    for (a, &p) in acc.iter_mut().zip(row) {
                        *a = u32::from(p) * w32;
                    }
                    initialized = true;
                } else {
                    for (a, &p) in acc.iter_mut().zip(row) {
                        *a += u32::from(p) * w32;
                    }
                }
            }
            if !initialized {
                dst_q7.fill(0);
            } else {
                for (d, &a) in dst_q7.iter_mut().zip(acc.iter()) {
                    *d = ((a + VERT_ROUND) >> VERT_SHIFT) as u16;
                }
            }
        }
    }
}

#[inline]
fn finish_horizontal_u8(total: u32) -> u8 {
    ((total + HORIZ_ROUND) >> HORIZ_SHIFT).min(255) as u8
}

struct HorizTap {
    first: usize,
    offset: usize,
    len: usize,
}

/// Resize a Gray8 buffer crop using fast exact-sum Q15 Triangle filtering.
pub fn resize_gray_triangle_q15(
    src: &[u8],
    src_stride: u32,
    src_height: u32,
    crop: SourceRect,
    dst_width: u32,
    dst_height: u32,
) -> Result<Vec<u8>, ImagingError> {
    let dst_len = (dst_width as usize)
        .checked_mul(dst_height as usize)
        .ok_or(ImagingError::DimensionOverflow)?;
    let mut out = vec![0u8; dst_len];
    let dw = dst_width as usize;
    resize_gray_triangle_q15_fused(
        src,
        src_stride,
        src_height,
        crop,
        dst_width,
        dst_height,
        || Ok::<(), ()>(()),
        |y, row| {
            out[y * dw..(y + 1) * dw].copy_from_slice(row);
        },
    )
    .map_err(|err| err.unwrap_or(ImagingError::Cancelled))?;
    Ok(out)
}

/// Resize a Gray8 crop using Q15 fixed-point Triangle filtering and stream each
/// completed output row straight from L1 cache to `on_row(y, row_pixels)`.
#[allow(clippy::too_many_arguments)]
pub fn resize_gray_triangle_q15_fused<E>(
    src: &[u8],
    src_stride: u32,
    src_height: u32,
    crop: SourceRect,
    dst_width: u32,
    dst_height: u32,
    mut check_cancel: impl FnMut() -> Result<(), E>,
    mut on_row: impl FnMut(usize, &[u8]),
) -> Result<(), Result<ImagingError, E>> {
    check_cancel().map_err(Err)?;
    let stride = src_stride as usize;
    let src_len = stride
        .checked_mul(src_height as usize)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
    if src.len() < src_len {
        return Err(Ok(ImagingError::InvalidBuffer));
    }
    let end_x = crop
        .x
        .checked_add(crop.width)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
    let end_y = crop
        .y
        .checked_add(crop.height)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
    if end_x > src_stride || end_y > src_height {
        return Err(Ok(ImagingError::InvalidBuffer));
    }
    if crop.width == 0 || crop.height == 0 || dst_width == 0 || dst_height == 0 {
        let zero_row = vec![0u8; dst_width as usize];
        for y in 0..dst_height as usize {
            on_row(y, &zero_row);
        }
        return Ok(());
    }

    let crop_x = crop.x as usize;
    let crop_y = crop.y as usize;
    let cw = crop.width as usize;
    let dw = dst_width as usize;

    if crop.width == dst_width && crop.height == dst_height {
        for y in 0..dst_height as usize {
            if (y as u32) % CANCEL_ROW_STRIDE == 0 {
                check_cancel().map_err(Err)?;
            }
            let start = (crop_y + y) * stride + crop_x;
            on_row(y, &src[start..start + dw]);
        }
        return check_cancel().map_err(Err);
    }

    let vertical = Axis::new(crop.height, dst_height);
    let horizontal = Axis::new(crop.width, dst_width);

    let max_h_taps = (horizontal.support.ceil() as usize)
        .saturating_mul(2)
        .saturating_add(2);
    let mut h_taps = Vec::with_capacity(dw);
    let mut h_weights = Vec::with_capacity(dw.saturating_mul(max_h_taps.min(8)));
    let mut w_tmp = Vec::with_capacity(max_h_taps);
    let mut f_scratch = Vec::with_capacity(max_h_taps);
    for x in 0..dst_width {
        if x % 256 == 0 {
            check_cancel().map_err(Err)?;
        }
        let first = horizontal.weights(x, &mut w_tmp, &mut f_scratch);
        let offset = h_weights.len();
        h_weights.extend_from_slice(&w_tmp);
        h_taps.push(HorizTap {
            first,
            offset,
            len: w_tmp.len(),
        });
    }

    let mut v_row = vec![0u16; cw];
    let mut v_acc = Vec::new();
    let mut out_row = vec![0u8; dw];
    for y in 0..dst_height {
        if y % CANCEL_ROW_STRIDE == 0 {
            check_cancel().map_err(Err)?;
        }
        let first = vertical.weights(y, &mut w_tmp, &mut f_scratch);
        let src_start = (crop_y + first) * stride + crop_x;
        if w_tmp.len() > 3 && v_acc.len() < cw {
            v_acc.resize(cw, 0);
        }
        write_vertical_row(src, stride, src_start, &w_tmp, &mut v_acc, &mut v_row);

        for (out_px, tap) in out_row.iter_mut().zip(&h_taps) {
            let weights = &h_weights[tap.offset..tap.offset + tap.len];
            let samples = &v_row[tap.first..tap.first + tap.len];
            let total = match (samples, weights) {
                ([s0], [w0]) => u32::from(*s0) * u32::from(*w0),
                ([s0, s1], [w0, w1]) => {
                    u32::from(*s0) * u32::from(*w0) + u32::from(*s1) * u32::from(*w1)
                }
                ([s0, s1, s2], [w0, w1, w2]) => {
                    u32::from(*s0) * u32::from(*w0)
                        + u32::from(*s1) * u32::from(*w1)
                        + u32::from(*s2) * u32::from(*w2)
                }
                _ => {
                    let mut sum = 0u32;
                    for (&s, &w) in samples.iter().zip(weights) {
                        sum += u32::from(s) * u32::from(w);
                    }
                    sum
                }
            };
            *out_px = finish_horizontal_u8(total);
        }
        on_row(y as usize, &out_row);
    }

    check_cancel().map_err(Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ResizeFilter, resize_gray};

    #[test]
    fn q15_triangle_preserves_every_uniform_level_and_stays_within_1_lsb_of_f32() {
        for tone in [0u8, 1, 17, 64, 127, 128, 170, 254, 255] {
            let flat = vec![tone; 41 * 29];
            let resized = resize_gray_triangle_q15(
                &flat,
                41,
                29,
                SourceRect::full(41, 29),
                19,
                13,
            )
            .unwrap();
            assert!(
                resized.iter().all(|&p| p == tone),
                "uniform tone {tone} drifted"
            );
        }

        // Gradient + checkerboard pattern compared against f32 Triangle reference.
        let (sw, sh) = (127u32, 97u32);
        let mut img = vec![0u8; (sw * sh) as usize];
        for y in 0..sh {
            for x in 0..sw {
                img[(y * sw + x) as usize] =
                    ((x.wrapping_mul(13) ^ y.wrapping_mul(29)) & 0xff) as u8;
            }
        }
        for (dw, dh) in [(63, 49), (211, 157), (31, 97), (127, 97)] {
            let q15 =
                resize_gray_triangle_q15(&img, sw, sh, SourceRect::full(sw, sh), dw, dh).unwrap();
            let f32_ref = resize_gray(&img, sw, sh, dw, dh, ResizeFilter::Triangle).unwrap();
            assert_eq!(q15.len(), f32_ref.len());
            let max_err = q15
                .iter()
                .zip(&f32_ref)
                .map(|(&a, &b)| a.abs_diff(b))
                .max()
                .unwrap_or(0);
            assert!(max_err <= 1, "({dw}x{dh}) max_err={max_err} > 1 LSB");
        }
    }

    #[test]
    fn q15_triangle_supports_crop_fused_rows_and_cancellation() {
        let mut src = vec![255u8; 40 * 40];
        for y in 10..30 {
            for x in 10..30 {
                src[y * 40 + x] = 85;
            }
        }
        let mut rows_seen = 0usize;
        resize_gray_triangle_q15_fused::<()>(
            &src,
            40,
            40,
            SourceRect {
                x: 10,
                y: 10,
                width: 20,
                height: 20,
            },
            10,
            10,
            || Ok(()),
            |_y, row| {
                rows_seen += 1;
                assert!(row.iter().all(|&p| p == 85));
            },
        )
        .unwrap();
        assert_eq!(rows_seen, 10);

        let cancelled = resize_gray_triangle_q15_fused(
            &src,
            40,
            40,
            SourceRect::full(40, 40),
            20,
            20,
            || Err("stop"),
            |_, _| {},
        );
        assert_eq!(cancelled, Err(Err("stop")));
    }
}
