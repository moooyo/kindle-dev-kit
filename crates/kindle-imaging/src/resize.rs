//! Memory-bounded separable row-by-row grayscale resizers (`Triangle` and
//! `Lanczos3`) matching `image` 0.25 sampling coordinates and rounding without
//! allocating a full-frame `f32` intermediate image.

use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ImagingError;
use crate::parallel::{run_stripes, stripe_workers};

#[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
unsafe extern "C" {
    fn kindle_neon_weighted_rows_init_f32(
        out: *mut f32,
        src: *const u8,
        width: usize,
        stride: usize,
        weights: *const f32,
        taps: usize,
    );
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ResizeFilter {
    #[default]
    Triangle,
    Lanczos3,
}

impl ResizeFilter {
    #[inline]
    fn support(self) -> f32 {
        match self {
            Self::Triangle => 1.0,
            Self::Lanczos3 => 3.0,
        }
    }

    #[inline]
    fn evaluate(self, value: f32) -> f32 {
        match self {
            Self::Triangle => {
                let a = value.abs();
                if a < 1.0 { 1.0 - a } else { 0.0 }
            }
            Self::Lanczos3 => {
                if value.abs() < 3.0 {
                    sinc(value) * sinc(value / 3.0)
                } else {
                    0.0
                }
            }
        }
    }
}

#[inline]
fn sinc(value: f32) -> f32 {
    if value == 0.0 {
        1.0
    } else {
        let x = value * std::f32::consts::PI;
        x.sin() / x
    }
}

struct HorizontalSample {
    first: usize,
    weights: Range<usize>,
}

/// Resize a tightly packed Gray8 buffer (`src_width * src_height`) to
/// `(dst_width, dst_height)` using a bounded single-row float scratch buffer.
pub fn resize_gray(
    src: &[u8],
    src_width: u32,
    src_height: u32,
    dst_width: u32,
    dst_height: u32,
    filter: ResizeFilter,
) -> Result<Vec<u8>, ImagingError> {
    resize_gray_with_cancel(src, src_width, src_height, dst_width, dst_height, filter, || {
        Ok::<(), ()>(())
    })
    .map_err(|err| err.unwrap_or(ImagingError::Cancelled))
}

/// Resize a Gray8 buffer with cooperative cancellation checks.
pub fn resize_gray_with_cancel<E>(
    src: &[u8],
    src_width: u32,
    src_height: u32,
    dst_width: u32,
    dst_height: u32,
    filter: ResizeFilter,
    mut check_cancel: impl FnMut() -> Result<(), E>,
) -> Result<Vec<u8>, Result<ImagingError, E>> {
    check_cancel().map_err(Err)?;
    let src_len = (src_width as usize)
        .checked_mul(src_height as usize)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
    let dst_len = (dst_width as usize)
        .checked_mul(dst_height as usize)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
    if src.len() < src_len {
        return Err(Ok(ImagingError::InvalidBuffer));
    }
    if src_len == 0 || dst_len == 0 {
        return Ok(vec![0u8; dst_len]);
    }
    if src_width == dst_width && src_height == dst_height {
        return Ok(src[..src_len].to_vec());
    }

    let mut horizontal = Vec::new();
    let mut horizontal_weights = Vec::new();
    if dst_height > 1 {
        horizontal.reserve_exact(dst_width as usize);
        for x in 0..dst_width {
            check_cancel().map_err(Err)?;
            let (first, weights) = append_weights(
                src_width,
                dst_width,
                x,
                filter,
                &mut horizontal_weights,
                &mut check_cancel,
            )?;
            horizontal.push(HorizontalSample { first, weights });
        }
    }

    let mut output = vec![0u8; dst_len];
    let sw = src_width as usize;
    let dw = dst_width as usize;
    let workers = stripe_workers(dst_len, dst_height as usize);
    if workers <= 1 || dst_height <= 1 {
        let mut scratch = vec![0.0_f32; sw];
        let mut vertical_weights = Vec::new();

        for (y, output_row) in output.chunks_exact_mut(dw).enumerate() {
            check_cancel().map_err(Err)?;
            vertical_weights.clear();
            let (first, v_range) = append_weights(
                src_height,
                dst_height,
                y as u32,
                filter,
                &mut vertical_weights,
                &mut check_cancel,
            )?;
            let v_weights = &vertical_weights[v_range];
            let source_rows = &src[first * sw..(first + v_weights.len()) * sw];
            accumulate_vertical_f32(&mut scratch, source_rows, sw, v_weights);

            if dst_height == 1 {
                for (x, out) in output_row.iter_mut().enumerate() {
                    vertical_weights.clear();
                    let (h_first, h_range) = append_weights(
                        src_width,
                        dst_width,
                        x as u32,
                        filter,
                        &mut vertical_weights,
                        &mut check_cancel,
                    )?;
                    *out = horizontal_pixel(&scratch, h_first, &vertical_weights[h_range]);
                }
            } else {
                for (sample, out) in horizontal.iter().zip(output_row.iter_mut()) {
                    *out = horizontal_pixel(
                        &scratch,
                        sample.first,
                        &horizontal_weights[sample.weights.clone()],
                    );
                }
            }
        }

        check_cancel().map_err(Err)?;
        return Ok(output);
    }

    let stripe_rows = (dst_height as usize).div_ceil(workers);
    let cancelled = AtomicBool::new(false);
    let mut first_err: Option<E> = None;

    {
        let rows0 = stripe_rows.min(dst_height as usize);
        let (out0, mut rest_out) = output.split_at_mut(rows0 * dw);
        let mut worker_stripes: Vec<(usize, &mut [u8])> = Vec::with_capacity(workers - 1);
        let mut cur_y = rows0;

        while cur_y < dst_height as usize {
            let rows_i = stripe_rows.min(dst_height as usize - cur_y);
            let y_start = cur_y;
            let (out_i, next_rest) = rest_out.split_at_mut(rows_i * dw);
            rest_out = next_rest;
            cur_y += rows_i;
            worker_stripes.push((y_start, out_i));
        }

        let horizontal_ref = &horizontal;
        let horizontal_weights_ref = &horizontal_weights;
        let cancel_flag = &cancelled;
        run_stripes(
            &mut worker_stripes,
            || {
                let mut scratch = vec![0.0_f32; sw];
                let mut vertical_weights = Vec::new();
                for (y, output_row) in out0.chunks_exact_mut(dw).enumerate() {
                    if let Err(err) = check_cancel() {
                        cancelled.store(true, Ordering::Relaxed);
                        first_err = Some(err);
                        break;
                    }
                    vertical_weights.clear();
                    let (first, v_range) = match append_weights(
                        src_height,
                        dst_height,
                        y as u32,
                        filter,
                        &mut vertical_weights,
                        &mut check_cancel,
                    ) {
                        Ok(v) => v,
                        Err(Err(err)) => {
                            cancelled.store(true, Ordering::Relaxed);
                            first_err = Some(err);
                            break;
                        }
                        Err(Ok(_)) => break,
                    };
                    let v_weights = &vertical_weights[v_range];
                    let source_rows = &src[first * sw..(first + v_weights.len()) * sw];
                    accumulate_vertical_f32(&mut scratch, source_rows, sw, v_weights);
                    for (sample, out) in horizontal.iter().zip(output_row.iter_mut()) {
                        *out = horizontal_pixel(
                            &scratch,
                            sample.first,
                            &horizontal_weights[sample.weights.clone()],
                        );
                    }
                }
            },
            |_, (y_start, out_i)| {
                let mut scratch = vec![0.0_f32; sw];
                let mut vertical_weights = Vec::new();
                for (dy, output_row) in out_i.chunks_exact_mut(dw).enumerate() {
                    if cancel_flag.load(Ordering::Relaxed) {
                        return;
                    }
                    vertical_weights.clear();
                    let Ok((first, v_range)) = append_weights(
                        src_height,
                        dst_height,
                        (*y_start + dy) as u32,
                        filter,
                        &mut vertical_weights,
                        &mut || {
                            if cancel_flag.load(Ordering::Relaxed) {
                                Err(())
                            } else {
                                Ok(())
                            }
                        },
                    ) else {
                        return;
                    };
                    let v_weights = &vertical_weights[v_range];
                    let source_rows = &src[first * sw..(first + v_weights.len()) * sw];
                    accumulate_vertical_f32(&mut scratch, source_rows, sw, v_weights);
                    for (sample, out) in horizontal_ref.iter().zip(output_row.iter_mut()) {
                        *out = horizontal_pixel(
                            &scratch,
                            sample.first,
                            &horizontal_weights_ref[sample.weights.clone()],
                        );
                    }
                }
            },
        );
    }

    if let Some(err) = first_err {
        return Err(Err(err));
    }
    check_cancel().map_err(Err)?;
    Ok(output)
}

#[inline]
fn accumulate_vertical_f32(scratch: &mut [f32], source_rows: &[u8], sw: usize, v_weights: &[f32]) {
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        if v_weights.is_empty() {
            scratch.fill(0.0);
            return;
        }
        assert!(scratch.len() >= sw && source_rows.len() >= v_weights.len() * sw);
        // SAFETY: `scratch` holds `sw` floats and `source_rows` holds `v_weights.len()` rows of width `sw`.
        unsafe {
            kindle_neon_weighted_rows_init_f32(
                scratch.as_mut_ptr(),
                source_rows.as_ptr(),
                sw,
                sw,
                v_weights.as_ptr(),
                v_weights.len(),
            );
        }
        return;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    {
        let mut row_iter = source_rows.chunks_exact(sw).zip(v_weights);
        let Some((first_row, &w0)) = row_iter.next() else {
            scratch.fill(0.0);
            return;
        };
        for (acc, &px) in scratch.iter_mut().zip(first_row) {
            *acc = f32::from(px) * w0;
        }
        for (source_row, &weight) in row_iter {
            for (acc, &px) in scratch.iter_mut().zip(source_row) {
                *acc += f32::from(px) * weight;
            }
        }
    }
}

#[inline]
fn horizontal_pixel(row: &[f32], first: usize, weights: &[f32]) -> u8 {
    let mut sum = 0.0_f32;
    for (&val, &w) in row[first..first + weights.len()].iter().zip(weights) {
        sum += val * w;
    }
    // Avoid per-pixel libm `roundf` calls on ARMv7 (clamped values are >= 0.0).
    (sum.clamp(0.0, 255.0) + 0.5) as u8
}

fn append_weights<E>(
    source_length: u32,
    output_length: u32,
    output_position: u32,
    filter: ResizeFilter,
    weights: &mut Vec<f32>,
    check_cancel: &mut impl FnMut() -> Result<(), E>,
) -> Result<(usize, Range<usize>), Result<ImagingError, E>> {
    let ratio = source_length as f32 / output_length as f32;
    let scale = if ratio < 1.0 { 1.0 } else { ratio };
    let support = filter.support() * scale;
    let center = (output_position as f32 + 0.5) * ratio;
    let first = ((center - support).floor() as i64).clamp(0, i64::from(source_length) - 1);
    let end = ((center + support).ceil() as i64).clamp(first + 1, i64::from(source_length));
    let center = center - 0.5;
    let start = weights.len();
    let mut sum = 0.0_f32;
    for position in first..end {
        if (position - first) % 1024 == 0 {
            check_cancel().map_err(Err)?;
        }
        let weight = filter.evaluate((position as f32 - center) / scale);
        weights.push(weight);
        sum += weight;
    }
    let finish = weights.len();
    if sum != 0.0 {
        for weight in &mut weights[start..finish] {
            *weight /= sum;
        }
    }
    Ok((first as usize, start..finish))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triangle_and_lanczos3_preserve_constant_fields_and_identity() {
        for filter in [ResizeFilter::Triangle, ResizeFilter::Lanczos3] {
            let flat = vec![170u8; 40 * 30];
            let down = resize_gray(&flat, 40, 30, 17, 13, filter).unwrap();
            assert_eq!(down.len(), 17 * 13);
            assert!(down.iter().all(|&p| p == 170));

            let up = resize_gray(&flat, 40, 30, 63, 45, filter).unwrap();
            assert_eq!(up.len(), 63 * 45);
            assert!(up.iter().all(|&p| p == 170));

            let same = resize_gray(&flat, 40, 30, 40, 30, filter).unwrap();
            assert_eq!(same, flat);

            let single_row = resize_gray(&flat, 40, 30, 11, 1, filter).unwrap();
            assert_eq!(single_row, vec![170u8; 11]);
        }
    }

    #[test]
    fn resize_respects_cancellation_and_validates_buffers() {
        let src = vec![200u8; 16];
        assert_eq!(
            resize_gray(&src, 8, 8, 4, 4, ResizeFilter::Triangle),
            Err(ImagingError::InvalidBuffer)
        );
        let cancelled =
            resize_gray_with_cancel(&src, 4, 4, 2, 2, ResizeFilter::Lanczos3, || Err("abort"));
        assert_eq!(cancelled, Err(Err("abort")));
    }
}
