//! Fast exact-sum Q15 fixed-point separable Triangle grayscale resizer.
//!
//! Sampling coordinates and normalized Triangle weights match `image` 0.25's
//! separable filter, quantized to exact-sum Q15 (`32768`) integer weights with
//! a single-row Q7 (`u16`) vertical intermediate. Uniform gray tones map
//! bit-identically across `0..=255`, every pixel stays within 1 LSB of the
//! floating-point [`crate::ResizeFilter::Triangle`] reference, and optional
//! row-fused emission lets callers quantize or dither directly from L1 cache.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::ImagingError;
use crate::parallel::{run_stripes, stripe_workers};
use crate::pool::PixelBufferPool;

#[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
unsafe extern "C" {
    fn kindle_neon_vert_q15_to_q7_strided(
        out: *mut u16,
        src: *const u8,
        width: usize,
        stride: usize,
        weights: *const u16,
        taps: usize,
    );
    fn kindle_neon_pack4_u16(
        dst_packed4: *mut u16,
        r0: *const u16,
        r1: *const u16,
        r2: *const u16,
        r3: *const u16,
        width: usize,
    );
    fn kindle_neon_horiz_q15_4rows(
        out0: *mut u8,
        out1: *mut u8,
        out2: *mut u8,
        out3: *mut u8,
        src_packed4: *const u16,
        dst_width: usize,
        first_offsets: *const u32,
        weights: *const u16,
        fixed_taps: usize,
    );
}

/// Returns `true` when `triangle_q15` is compiled with the `c-neon` or
/// `c-neon-extern` C11/ARMv7 NEON kernel bridge enabled.
pub const fn using_c_neon_kernels() -> bool {
    cfg!(any(feature = "c-neon", feature = "c-neon-extern"))
}

const Q15_SCALE: u32 = 1 << 15;
#[cfg(any(test, not(any(feature = "c-neon", feature = "c-neon-extern"))))]
const VERT_ROUND: u32 = 1 << 7;
#[cfg(any(test, not(any(feature = "c-neon", feature = "c-neon-extern"))))]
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
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        let _ = acc;
        if weights.is_empty() {
            dst_q7.fill(0);
            return;
        }
        let needed = src_start + (weights.len() - 1) * src_stride + width;
        assert!(needed <= src.len());
        // SAFETY: `src` covers `weights.len()` strided rows of length `width`
        // starting at `src_start`, and `dst_q7` has length `width`.
        unsafe {
            kindle_neon_vert_q15_to_q7_strided(
                dst_q7.as_mut_ptr(),
                src.as_ptr().add(src_start),
                width,
                src_stride,
                weights.as_ptr(),
                weights.len(),
            );
        }
        return;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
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

struct FixedPlan {
    firsts: Vec<u32>,
    weights: Vec<u16>,
}

fn build_fixed_plan<const K: usize>(
    taps: &[HorizTap],
    weights: &[u16],
    cw: usize,
) -> FixedPlan {
    let mut firsts = Vec::with_capacity(taps.len());
    let mut flat_w = Vec::with_capacity(taps.len() * K);
    for tap in taps {
        debug_assert!(tap.len <= K);
        let mut first = tap.first;
        let mut shift = 0usize;
        if first + K > cw {
            let new_first = cw - K;
            shift = first - new_first;
            first = new_first;
        }
        let mut w = [0u16; K];
        w[shift..shift + tap.len].copy_from_slice(&weights[tap.offset..tap.offset + tap.len]);
        firsts.push(first as u32);
        flat_w.extend_from_slice(&w);
    }
    FixedPlan {
        firsts,
        weights: flat_w,
    }
}

#[inline]
fn pack4_rows(
    r0: &[u16],
    r1: &[u16],
    r2: &[u16],
    r3: &[u16],
    packed: &mut [[u16; 4]],
) {
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        let width = packed.len();
        assert!(r0.len() >= width && r1.len() >= width && r2.len() >= width && r3.len() >= width);
        // SAFETY: `packed` has layout `[u16; 4]` x `width` (`4 * width` contiguous u16s)
        // and all 4 source slices have at least `width` elements.
        unsafe {
            kindle_neon_pack4_u16(
                packed.as_mut_ptr().cast::<u16>(),
                r0.as_ptr(),
                r1.as_ptr(),
                r2.as_ptr(),
                r3.as_ptr(),
                width,
            );
        }
        return;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    for ((((dst, &a), &b), &c), &d) in packed.iter_mut().zip(r0).zip(r1).zip(r2).zip(r3) {
        *dst = [a, b, c, d];
    }
}

#[inline]
fn horiz_fixed_4rows<const K: usize>(
    packed: &[[u16; 4]],
    plan: &FixedPlan,
    o0: &mut [u8],
    o1: &mut [u8],
    o2: &mut [u8],
    o3: &mut [u8],
) {
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        let dw = plan.firsts.len();
        assert!(
            o0.len() >= dw
                && o1.len() >= dw
                && o2.len() >= dw
                && o3.len() >= dw
                && plan.weights.len() >= dw * K
        );
        debug_assert!(plan.firsts.iter().all(|&f| (f as usize) + K <= packed.len()));
        // SAFETY: `build_fixed_plan` guarantees every `first + K <= packed.len()`,
        // `plan.weights` holds `dw * K` entries, and all 4 output rows have `dw` bytes.
        unsafe {
            kindle_neon_horiz_q15_4rows(
                o0.as_mut_ptr(),
                o1.as_mut_ptr(),
                o2.as_mut_ptr(),
                o3.as_mut_ptr(),
                packed.as_ptr().cast::<u16>(),
                dw,
                plan.firsts.as_ptr(),
                plan.weights.as_ptr(),
                K,
            );
        }
        return;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    for (((((d0, d1), d2), d3), &first), w_slice) in o0
        .iter_mut()
        .zip(o1.iter_mut())
        .zip(o2.iter_mut())
        .zip(o3.iter_mut())
        .zip(&plan.firsts)
        .zip(plan.weights.chunks_exact(K))
    {
        let f = first as usize;
        let window = &packed[f..f + K];
        let mut a0 = 0u32;
        let mut a1 = 0u32;
        let mut a2 = 0u32;
        let mut a3 = 0u32;
        for t in 0..K {
            let w = u32::from(w_slice[t]);
            let s = window[t];
            a0 += u32::from(s[0]) * w;
            a1 += u32::from(s[1]) * w;
            a2 += u32::from(s[2]) * w;
            a3 += u32::from(s[3]) * w;
        }
        *d0 = finish_horizontal_u8(a0);
        *d1 = finish_horizontal_u8(a1);
        *d2 = finish_horizontal_u8(a2);
        *d3 = finish_horizontal_u8(a3);
    }
}

#[inline]
fn horiz_fixed_1row<const K: usize>(
    v_row: &[u16],
    plan: &FixedPlan,
    out_row: &mut [u8],
) {
    for ((out_px, &first), w_slice) in out_row
        .iter_mut()
        .zip(&plan.firsts)
        .zip(plan.weights.chunks_exact(K))
    {
        let f = first as usize;
        let window = &v_row[f..f + K];
        let mut total = 0u32;
        for t in 0..K {
            total += u32::from(window[t]) * u32::from(w_slice[t]);
        }
        *out_px = finish_horizontal_u8(total);
    }
}

#[inline]
fn horiz_var_4rows(
    packed: &[[u16; 4]],
    taps: &[HorizTap],
    h_weights: &[u16],
    o0: &mut [u8],
    o1: &mut [u8],
    o2: &mut [u8],
    o3: &mut [u8],
) {
    for (x, tap) in taps.iter().enumerate() {
        let weights = &h_weights[tap.offset..tap.offset + tap.len];
        let samples = &packed[tap.first..tap.first + tap.len];
        let mut acc = [0u32; 4];
        for (s, &w) in samples.iter().zip(weights) {
            let w32 = u32::from(w);
            acc[0] += u32::from(s[0]) * w32;
            acc[1] += u32::from(s[1]) * w32;
            acc[2] += u32::from(s[2]) * w32;
            acc[3] += u32::from(s[3]) * w32;
        }
        o0[x] = finish_horizontal_u8(acc[0]);
        o1[x] = finish_horizontal_u8(acc[1]);
        o2[x] = finish_horizontal_u8(acc[2]);
        o3[x] = finish_horizontal_u8(acc[3]);
    }
}

#[inline]
fn horiz_var_1row(
    v_row: &[u16],
    taps: &[HorizTap],
    h_weights: &[u16],
    out_row: &mut [u8],
) {
    for (out_px, tap) in out_row.iter_mut().zip(taps) {
        let weights = &h_weights[tap.offset..tap.offset + tap.len];
        let samples = &v_row[tap.first..tap.first + tap.len];
        let mut sum = 0u32;
        for (&s, &w) in samples.iter().zip(weights) {
            sum += u32::from(s) * u32::from(w);
        }
        *out_px = finish_horizontal_u8(sum);
    }
}

enum HorizPlan {
    Fixed1(FixedPlan),
    Fixed2(FixedPlan),
    Fixed3(FixedPlan),
    Fixed4(FixedPlan),
    Fixed5(FixedPlan),
    Fixed6(FixedPlan),
    Fixed7(FixedPlan),
    Fixed8(FixedPlan),
    Var {
        taps: Vec<HorizTap>,
        weights: Vec<u16>,
    },
}

#[allow(clippy::too_many_arguments)]
fn build_horiz_plan<E>(
    horizontal: &Axis,
    cw: usize,
    dst_width: u32,
    check_cancel: &mut impl FnMut() -> Result<(), E>,
) -> Result<HorizPlan, Result<ImagingError, E>> {
    let dw = dst_width as usize;
    let max_h_taps = (horizontal.support.ceil() as usize)
        .saturating_mul(2)
        .saturating_add(2);
    let mut h_taps = Vec::with_capacity(dw);
    let mut h_weights = Vec::with_capacity(dw.saturating_mul(max_h_taps.min(8)));
    let mut w_tmp = Vec::with_capacity(max_h_taps);
    let mut f_scratch = Vec::with_capacity(max_h_taps);
    let mut observed_max_taps = 0usize;
    for x in 0..dst_width {
        if x % 256 == 0 {
            check_cancel().map_err(Err)?;
        }
        let first = horizontal.weights(x, &mut w_tmp, &mut f_scratch);
        observed_max_taps = observed_max_taps.max(w_tmp.len());
        let offset = h_weights.len();
        h_weights.extend_from_slice(&w_tmp);
        h_taps.push(HorizTap {
            first,
            offset,
            len: w_tmp.len(),
        });
    }

    Ok(match observed_max_taps {
        1 if cw >= 1 => HorizPlan::Fixed1(build_fixed_plan::<1>(&h_taps, &h_weights, cw)),
        2 if cw >= 2 => HorizPlan::Fixed2(build_fixed_plan::<2>(&h_taps, &h_weights, cw)),
        3 if cw >= 3 => HorizPlan::Fixed3(build_fixed_plan::<3>(&h_taps, &h_weights, cw)),
        4 if cw >= 4 => HorizPlan::Fixed4(build_fixed_plan::<4>(&h_taps, &h_weights, cw)),
        5 if cw >= 5 => HorizPlan::Fixed5(build_fixed_plan::<5>(&h_taps, &h_weights, cw)),
        6 if cw >= 6 => HorizPlan::Fixed6(build_fixed_plan::<6>(&h_taps, &h_weights, cw)),
        7 if cw >= 7 => HorizPlan::Fixed7(build_fixed_plan::<7>(&h_taps, &h_weights, cw)),
        8 if cw >= 8 => HorizPlan::Fixed8(build_fixed_plan::<8>(&h_taps, &h_weights, cw)),
        _ => HorizPlan::Var {
            taps: h_taps,
            weights: h_weights,
        },
    })
}

#[allow(clippy::too_many_arguments)]
fn render_triangle_stripe_into(
    src: &[u8],
    stride: usize,
    crop_x: usize,
    crop_y: usize,
    cw: usize,
    dw: usize,
    vertical: &Axis,
    plan: &HorizPlan,
    y_start: u32,
    y_end: u32,
    out_stripe: &mut [u8],
    mut poll_cancel: impl FnMut() -> bool,
) -> bool {
    let mut v_rows = [
        vec![0u16; cw],
        vec![0u16; cw],
        vec![0u16; cw],
        vec![0u16; cw],
    ];
    let mut v_packed = vec![[0u16; 4]; cw];
    let mut v_acc = Vec::new();
    let max_v_taps = (vertical.support.ceil() as usize)
        .saturating_mul(2)
        .saturating_add(2);
    let mut w_tmp = Vec::with_capacity(max_v_taps);
    let mut f_scratch = Vec::with_capacity(max_v_taps);

    let mut y = y_start;
    let mut rem_out = out_stripe;
    while y + 4 <= y_end {
        if (y - y_start) % CANCEL_ROW_STRIDE == 0 && poll_cancel() {
            return false;
        }
        for r in 0..4usize {
            let first = vertical.weights(y + r as u32, &mut w_tmp, &mut f_scratch);
            let src_start = (crop_y + first) * stride + crop_x;
            if w_tmp.len() > 3 && v_acc.len() < cw {
                v_acc.resize(cw, 0);
            }
            write_vertical_row(src, stride, src_start, &w_tmp, &mut v_acc, &mut v_rows[r]);
        }
        pack4_rows(&v_rows[0], &v_rows[1], &v_rows[2], &v_rows[3], &mut v_packed);

        let (o0, rest) = rem_out.split_at_mut(dw);
        let (o1, rest) = rest.split_at_mut(dw);
        let (o2, rest) = rest.split_at_mut(dw);
        let (o3, rest) = rest.split_at_mut(dw);
        rem_out = rest;
        match plan {
            HorizPlan::Fixed1(p) => horiz_fixed_4rows::<1>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Fixed2(p) => horiz_fixed_4rows::<2>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Fixed3(p) => horiz_fixed_4rows::<3>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Fixed4(p) => horiz_fixed_4rows::<4>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Fixed5(p) => horiz_fixed_4rows::<5>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Fixed6(p) => horiz_fixed_4rows::<6>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Fixed7(p) => horiz_fixed_4rows::<7>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Fixed8(p) => horiz_fixed_4rows::<8>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Var { taps, weights } => {
                horiz_var_4rows(&v_packed, taps, weights, o0, o1, o2, o3)
            }
        }
        y += 4;
    }

    while y < y_end {
        if (y - y_start) % CANCEL_ROW_STRIDE == 0 && poll_cancel() {
            return false;
        }
        let first = vertical.weights(y, &mut w_tmp, &mut f_scratch);
        let src_start = (crop_y + first) * stride + crop_x;
        if w_tmp.len() > 3 && v_acc.len() < cw {
            v_acc.resize(cw, 0);
        }
        write_vertical_row(src, stride, src_start, &w_tmp, &mut v_acc, &mut v_rows[0]);
        let (o0, rest) = rem_out.split_at_mut(dw);
        rem_out = rest;
        match plan {
            HorizPlan::Fixed1(p) => horiz_fixed_1row::<1>(&v_rows[0], p, o0),
            HorizPlan::Fixed2(p) => horiz_fixed_1row::<2>(&v_rows[0], p, o0),
            HorizPlan::Fixed3(p) => horiz_fixed_1row::<3>(&v_rows[0], p, o0),
            HorizPlan::Fixed4(p) => horiz_fixed_1row::<4>(&v_rows[0], p, o0),
            HorizPlan::Fixed5(p) => horiz_fixed_1row::<5>(&v_rows[0], p, o0),
            HorizPlan::Fixed6(p) => horiz_fixed_1row::<6>(&v_rows[0], p, o0),
            HorizPlan::Fixed7(p) => horiz_fixed_1row::<7>(&v_rows[0], p, o0),
            HorizPlan::Fixed8(p) => horiz_fixed_1row::<8>(&v_rows[0], p, o0),
            HorizPlan::Var { taps, weights } => horiz_var_1row(&v_rows[0], taps, weights, o0),
        }
        y += 1;
    }
    true
}

/// Resize a Gray8 buffer crop using fast exact-sum Q15 Triangle filtering.
///
/// Automatically parallelizes across 4-row-aligned horizontal stripes on
/// multi-core hosts for full-page targets (`>= 512x512` pixels).
pub fn resize_gray_triangle_q15(
    src: &[u8],
    src_stride: u32,
    src_height: u32,
    crop: SourceRect,
    dst_width: u32,
    dst_height: u32,
) -> Result<Vec<u8>, ImagingError> {
    resize_gray_triangle_q15_pooled(
        src,
        src_stride,
        src_height,
        crop,
        dst_width,
        dst_height,
        None,
    )
}

/// Resize a Gray8 buffer crop using fast exact-sum Q15 Triangle filtering,
/// optionally renting the output buffer from `pool` via
/// [`PixelBufferPool::take_overwrite`].
pub fn resize_gray_triangle_q15_pooled(
    src: &[u8],
    src_stride: u32,
    src_height: u32,
    crop: SourceRect,
    dst_width: u32,
    dst_height: u32,
    pool: Option<&PixelBufferPool>,
) -> Result<Vec<u8>, ImagingError> {
    let dst_len = (dst_width as usize)
        .checked_mul(dst_height as usize)
        .ok_or(ImagingError::DimensionOverflow)?;
    let mut out = match pool {
        Some(p) => p.take_overwrite(dst_len),
        None => vec![0u8; dst_len],
    };
    if let Err(err) = resize_gray_triangle_q15_into_with_cancel(
        src,
        src_stride,
        src_height,
        crop,
        dst_width,
        dst_height,
        &mut out,
        || Ok::<(), ()>(()),
    ) {
        if let Some(p) = pool {
            p.recycle(out);
        }
        return Err(err.unwrap_or(ImagingError::Cancelled));
    }
    Ok(out)
}

/// Resize a Gray8 crop directly into `out` (`>= dst_width * dst_height` bytes)
/// using fast exact-sum Q15 Triangle filtering with cooperative cancellation
/// and automatic multi-core stripe parallelism for full-page targets.
#[allow(clippy::too_many_arguments)]
pub fn resize_gray_triangle_q15_into_with_cancel<E>(
    src: &[u8],
    src_stride: u32,
    src_height: u32,
    crop: SourceRect,
    dst_width: u32,
    dst_height: u32,
    out: &mut [u8],
    mut check_cancel: impl FnMut() -> Result<(), E>,
) -> Result<(), Result<ImagingError, E>> {
    check_cancel().map_err(Err)?;
    let stride = src_stride as usize;
    let src_len = stride
        .checked_mul(src_height as usize)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
    if src.len() < src_len {
        return Err(Ok(ImagingError::InvalidBuffer));
    }
    let dst_len = (dst_width as usize)
        .checked_mul(dst_height as usize)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
    if out.len() < dst_len {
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
    let out_active = &mut out[..dst_len];
    if crop.width == 0 || crop.height == 0 || dst_width == 0 || dst_height == 0 {
        out_active.fill(0);
        return Ok(());
    }

    let crop_x = crop.x as usize;
    let crop_y = crop.y as usize;
    let cw = crop.width as usize;
    let dw = dst_width as usize;

    if crop.width == dst_width && crop.height == dst_height {
        for (y, dst_row) in out_active.chunks_exact_mut(dw).enumerate() {
            if (y as u32) % CANCEL_ROW_STRIDE == 0 {
                check_cancel().map_err(Err)?;
            }
            let start = (crop_y + y) * stride + crop_x;
            dst_row.copy_from_slice(&src[start..start + dw]);
        }
        return check_cancel().map_err(Err);
    }

    let vertical = Axis::new(crop.height, dst_height);
    let horizontal = Axis::new(crop.width, dst_width);
    let plan = build_horiz_plan(&horizontal, cw, dst_width, &mut check_cancel)?;

    let workers = stripe_workers(dst_len, dst_height as usize);
    if workers <= 1 {
        let mut first_err: Option<E> = None;
        render_triangle_stripe_into(
            src,
            stride,
            crop_x,
            crop_y,
            cw,
            dw,
            &vertical,
            &plan,
            0,
            dst_height,
            out_active,
            || match check_cancel() {
                Ok(()) => false,
                Err(err) => {
                    first_err = Some(err);
                    true
                }
            },
        );
        if let Some(err) = first_err {
            return Err(Err(err));
        }
        return check_cancel().map_err(Err);
    }

    // Align non-final stripe heights to multiples of 4 so every worker stays on
    // the 4-row parallel NEON horizontal filter path.
    let stripe_rows = ((dst_height as usize).div_ceil(workers)).div_ceil(4) * 4;
    let cancelled = AtomicBool::new(false);
    let mut first_err: Option<E> = None;

    let rows0 = (stripe_rows as u32).min(dst_height);
    let (out0, mut rest_out) = out_active.split_at_mut(rows0 as usize * dw);
    let mut worker_stripes: Vec<(u32, u32, &mut [u8])> = Vec::with_capacity(workers - 1);
    let mut cur_y = rows0;

    while cur_y < dst_height {
        let rows_i = (stripe_rows as u32).min(dst_height - cur_y);
        let y_start = cur_y;
        let y_end = cur_y + rows_i;
        let (out_i, next_rest) = rest_out.split_at_mut(rows_i as usize * dw);
        rest_out = next_rest;
        cur_y = y_end;
        worker_stripes.push((y_start, y_end, out_i));
    }

    let vertical_ref = &vertical;
    let plan_ref = &plan;
    let cancel_flag = &cancelled;
    run_stripes(
        &mut worker_stripes,
        || {
            render_triangle_stripe_into(
                src,
                stride,
                crop_x,
                crop_y,
                cw,
                dw,
                &vertical,
                &plan,
                0,
                rows0,
                out0,
                || match check_cancel() {
                    Ok(()) => false,
                    Err(err) => {
                        cancelled.store(true, Ordering::Relaxed);
                        first_err = Some(err);
                        true
                    }
                },
            );
        },
        |_, (y_start, y_end, out_i)| {
            render_triangle_stripe_into(
                src,
                stride,
                crop_x,
                crop_y,
                cw,
                dw,
                vertical_ref,
                plan_ref,
                *y_start,
                *y_end,
                out_i,
                || cancel_flag.load(Ordering::Relaxed),
            );
        },
    );

    if let Some(err) = first_err {
        return Err(Err(err));
    }
    check_cancel().map_err(Err)
}

/// Resize a Gray8 crop using Q15 fixed-point Triangle filtering and stream each
/// completed output row straight from L1 cache to `on_row(y, row_pixels)`.
#[allow(clippy::too_many_arguments)]
fn render_triangle_stripe_fused(
    src: &[u8],
    stride: usize,
    crop_x: usize,
    crop_y: usize,
    cw: usize,
    dw: usize,
    vertical: &Axis,
    plan: &HorizPlan,
    y_start: u32,
    y_end: u32,
    mut poll_cancel: impl FnMut() -> bool,
    mut on_row: impl FnMut(usize, &[u8]),
) -> bool {
    let mut v_rows = [
        vec![0u16; cw],
        vec![0u16; cw],
        vec![0u16; cw],
        vec![0u16; cw],
    ];
    let mut v_packed = vec![[0u16; 4]; cw];
    let mut v_acc = Vec::new();
    let max_v_taps = (vertical.support.ceil() as usize)
        .saturating_mul(2)
        .saturating_add(2);
    let mut w_tmp = Vec::with_capacity(max_v_taps);
    let mut f_scratch = Vec::with_capacity(max_v_taps);
    let mut out_rows = [
        vec![0u8; dw],
        vec![0u8; dw],
        vec![0u8; dw],
        vec![0u8; dw],
    ];

    let mut y = y_start;
    while y + 4 <= y_end {
        if (y - y_start) % CANCEL_ROW_STRIDE == 0 && poll_cancel() {
            return false;
        }
        for r in 0..4usize {
            let first = vertical.weights(y + r as u32, &mut w_tmp, &mut f_scratch);
            let src_start = (crop_y + first) * stride + crop_x;
            if w_tmp.len() > 3 && v_acc.len() < cw {
                v_acc.resize(cw, 0);
            }
            write_vertical_row(src, stride, src_start, &w_tmp, &mut v_acc, &mut v_rows[r]);
        }
        pack4_rows(&v_rows[0], &v_rows[1], &v_rows[2], &v_rows[3], &mut v_packed);

        let [o0, o1, o2, o3] = &mut out_rows;
        match plan {
            HorizPlan::Fixed1(p) => horiz_fixed_4rows::<1>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Fixed2(p) => horiz_fixed_4rows::<2>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Fixed3(p) => horiz_fixed_4rows::<3>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Fixed4(p) => horiz_fixed_4rows::<4>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Fixed5(p) => horiz_fixed_4rows::<5>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Fixed6(p) => horiz_fixed_4rows::<6>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Fixed7(p) => horiz_fixed_4rows::<7>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Fixed8(p) => horiz_fixed_4rows::<8>(&v_packed, p, o0, o1, o2, o3),
            HorizPlan::Var { taps, weights } => {
                horiz_var_4rows(&v_packed, taps, weights, o0, o1, o2, o3)
            }
        }
        for r in 0..4usize {
            on_row(y as usize + r, &out_rows[r]);
        }
        y += 4;
    }

    while y < y_end {
        if (y - y_start) % CANCEL_ROW_STRIDE == 0 && poll_cancel() {
            return false;
        }
        let first = vertical.weights(y, &mut w_tmp, &mut f_scratch);
        let src_start = (crop_y + first) * stride + crop_x;
        if w_tmp.len() > 3 && v_acc.len() < cw {
            v_acc.resize(cw, 0);
        }
        write_vertical_row(src, stride, src_start, &w_tmp, &mut v_acc, &mut v_rows[0]);
        match plan {
            HorizPlan::Fixed1(p) => horiz_fixed_1row::<1>(&v_rows[0], p, &mut out_rows[0]),
            HorizPlan::Fixed2(p) => horiz_fixed_1row::<2>(&v_rows[0], p, &mut out_rows[0]),
            HorizPlan::Fixed3(p) => horiz_fixed_1row::<3>(&v_rows[0], p, &mut out_rows[0]),
            HorizPlan::Fixed4(p) => horiz_fixed_1row::<4>(&v_rows[0], p, &mut out_rows[0]),
            HorizPlan::Fixed5(p) => horiz_fixed_1row::<5>(&v_rows[0], p, &mut out_rows[0]),
            HorizPlan::Fixed6(p) => horiz_fixed_1row::<6>(&v_rows[0], p, &mut out_rows[0]),
            HorizPlan::Fixed7(p) => horiz_fixed_1row::<7>(&v_rows[0], p, &mut out_rows[0]),
            HorizPlan::Fixed8(p) => horiz_fixed_1row::<8>(&v_rows[0], p, &mut out_rows[0]),
            HorizPlan::Var { taps, weights } => {
                horiz_var_1row(&v_rows[0], taps, weights, &mut out_rows[0])
            }
        }
        on_row(y as usize, &out_rows[0]);
        y += 1;
    }
    true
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
    let plan = build_horiz_plan(&horizontal, cw, dst_width, &mut check_cancel)?;

    let mut first_err: Option<E> = None;
    render_triangle_stripe_fused(
        src,
        stride,
        crop_x,
        crop_y,
        cw,
        dw,
        &vertical,
        &plan,
        0,
        dst_height,
        || match check_cancel() {
            Ok(()) => false,
            Err(err) => {
                first_err = Some(err);
                true
            }
        },
        &mut on_row,
    );
    if let Some(err) = first_err {
        return Err(Err(err));
    }
    check_cancel().map_err(Err)
}

/// Parallel row-fused Q15 Triangle resizer streaming each 4-row-aligned stripe
/// straight from L1 cache into a caller-supplied `Sync` row sink (e.g.
/// quantization + strided canvas blit without allocating an intermediate full
/// resized frame).
#[allow(clippy::too_many_arguments)]
pub fn resize_gray_triangle_q15_fused_parallel<E>(
    src: &[u8],
    src_stride: u32,
    src_height: u32,
    crop: SourceRect,
    dst_width: u32,
    dst_height: u32,
    mut check_cancel: impl FnMut() -> Result<(), E>,
    on_row: &(impl Fn(usize, &[u8]) + Sync),
) -> Result<(), Result<ImagingError, E>> {
    check_cancel().map_err(Err)?;
    let stride = src_stride as usize;
    let src_len = stride
        .checked_mul(src_height as usize)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
    if src.len() < src_len {
        return Err(Ok(ImagingError::InvalidBuffer));
    }
    let dst_len = (dst_width as usize)
        .checked_mul(dst_height as usize)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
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
    let plan = build_horiz_plan(&horizontal, cw, dst_width, &mut check_cancel)?;

    let workers = stripe_workers(dst_len, dst_height as usize);
    if workers <= 1 {
        let mut first_err: Option<E> = None;
        render_triangle_stripe_fused(
            src,
            stride,
            crop_x,
            crop_y,
            cw,
            dw,
            &vertical,
            &plan,
            0,
            dst_height,
            || match check_cancel() {
                Ok(()) => false,
                Err(err) => {
                    first_err = Some(err);
                    true
                }
            },
            |y, row| on_row(y, row),
        );
        if let Some(err) = first_err {
            return Err(Err(err));
        }
        return check_cancel().map_err(Err);
    }

    let stripe_rows = ((dst_height as usize).div_ceil(workers)).div_ceil(4) * 4;
    let cancelled = AtomicBool::new(false);
    let mut first_err: Option<E> = None;

    let rows0 = (stripe_rows as u32).min(dst_height);
    let mut worker_stripes: Vec<(u32, u32)> = Vec::with_capacity(workers - 1);
    let mut cur_y = rows0;

    while cur_y < dst_height {
        let rows_i = (stripe_rows as u32).min(dst_height - cur_y);
        let y_start = cur_y;
        let y_end = cur_y + rows_i;
        cur_y = y_end;
        worker_stripes.push((y_start, y_end));
    }

    let vertical_ref = &vertical;
    let plan_ref = &plan;
    let cancel_flag = &cancelled;
    run_stripes(
        &mut worker_stripes,
        || {
            render_triangle_stripe_fused(
                src,
                stride,
                crop_x,
                crop_y,
                cw,
                dw,
                &vertical,
                &plan,
                0,
                rows0,
                || match check_cancel() {
                    Ok(()) => false,
                    Err(err) => {
                        cancelled.store(true, Ordering::Relaxed);
                        first_err = Some(err);
                        true
                    }
                },
                |y, row| on_row(y, row),
            );
        },
        |_, (y_start, y_end)| {
            render_triangle_stripe_fused(
                src,
                stride,
                crop_x,
                crop_y,
                cw,
                dw,
                vertical_ref,
                plan_ref,
                *y_start,
                *y_end,
                || cancel_flag.load(Ordering::Relaxed),
                |y, row| on_row(y, row),
            );
        },
    );

    if let Some(err) = first_err {
        return Err(Err(err));
    }
    check_cancel().map_err(Err)
}

/// Parallel row-fused Q15 Triangle resizer painting directly into disjoint
/// strided stripes of `canvas` (`dst_x..dst_x+dst_width`, `dst_y..dst_y+dst_height`),
/// optionally copying the unquantized resized rows into `keep_resized`, and
/// summing the `u64` value returned per row by `paint_row` (for example dark-pixel
/// counting) across all worker stripes without locks or unsafe code.
#[allow(clippy::too_many_arguments)]
pub fn resize_gray_triangle_q15_fused_into_canvas<E>(
    src: &[u8],
    src_stride: u32,
    src_height: u32,
    crop: SourceRect,
    dst_width: u32,
    dst_height: u32,
    canvas: &mut [u8],
    canvas_stride: usize,
    dst_x: usize,
    dst_y: usize,
    mut keep_resized: Option<&mut [u8]>,
    mut check_cancel: impl FnMut() -> Result<(), E>,
    paint_row: &(impl Fn(usize, &[u8], &mut [u8]) -> u64 + Sync),
) -> Result<u64, Result<ImagingError, E>> {
    check_cancel().map_err(Err)?;
    let stride = src_stride as usize;
    let src_len = stride
        .checked_mul(src_height as usize)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
    if src.len() < src_len {
        return Err(Ok(ImagingError::InvalidBuffer));
    }
    let dw = dst_width as usize;
    let dh = dst_height as usize;
    let dst_len = dw
        .checked_mul(dh)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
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
    let canvas_end_x = dst_x
        .checked_add(dw)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
    let canvas_end_y = dst_y
        .checked_add(dh)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
    let required_canvas = canvas_end_y
        .checked_mul(canvas_stride)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
    if canvas_end_x > canvas_stride || canvas.len() < required_canvas {
        return Err(Ok(ImagingError::InvalidBuffer));
    }
    if let Some(keep) = keep_resized.as_deref() {
        if keep.len() < dst_len {
            return Err(Ok(ImagingError::InvalidBuffer));
        }
    }
    if crop.width == 0 || crop.height == 0 || dst_width == 0 || dst_height == 0 {
        return Ok(0);
    }

    let crop_x = crop.x as usize;
    let crop_y = crop.y as usize;
    let cw = crop.width as usize;

    let canvas_region = &mut canvas[dst_y * canvas_stride..canvas_end_y * canvas_stride];

    if crop.width == dst_width && crop.height == dst_height {
        let workers = stripe_workers(dst_len, dh);
        if workers <= 1 {
            let mut total = 0u64;
            for y in 0..dh {
                if (y as u32) % CANCEL_ROW_STRIDE == 0 {
                    check_cancel().map_err(Err)?;
                }
                let src_start = (crop_y + y) * stride + crop_x;
                let src_row = &src[src_start..src_start + dw];
                if let Some(keep) = keep_resized.as_deref_mut() {
                    keep[y * dw..(y + 1) * dw].copy_from_slice(src_row);
                }
                let dst_row =
                    &mut canvas_region[y * canvas_stride + dst_x..y * canvas_stride + dst_x + dw];
                total = total.saturating_add(paint_row(y, src_row, dst_row));
            }
            check_cancel().map_err(Err)?;
            return Ok(total);
        }

        let stripe_rows = (dh.div_ceil(workers)).div_ceil(8) * 8;
        let cancelled = AtomicBool::new(false);
        let mut first_err: Option<E> = None;
        let mut total_acc = 0u64;

        let rows0 = stripe_rows.min(dh);
        let (canvas0, mut canvas_rest) = canvas_region.split_at_mut(rows0 * canvas_stride);
        let (mut keep0, mut keep_rest) = match keep_resized.as_deref_mut() {
            Some(keep) => {
                let (a, b) = keep.split_at_mut(rows0 * dw);
                (Some(a), Some(b))
            }
            None => (None, None),
        };

        let mut worker_stripes: Vec<(usize, usize, &mut [u8], Option<&mut [u8]>, u64)> =
            Vec::with_capacity(workers - 1);
        let mut cur_y = rows0;
        while cur_y < dh {
            let rows_i = stripe_rows.min(dh - cur_y);
            let y_start = cur_y;
            let y_end = cur_y + rows_i;
            cur_y = y_end;

            let (c_stripe, c_next) = canvas_rest.split_at_mut(rows_i * canvas_stride);
            canvas_rest = c_next;
            let k_stripe = match keep_rest.take() {
                Some(kr) => {
                    let (a, b) = kr.split_at_mut(rows_i * dw);
                    keep_rest = Some(b);
                    Some(a)
                }
                None => None,
            };
            worker_stripes.push((y_start, y_end, c_stripe, k_stripe, 0u64));
        }

        let cancel_flag = &cancelled;
        let mut local0 = 0u64;
        run_stripes(
            &mut worker_stripes,
            || {
                for y in 0..rows0 {
                    if (y as u32) % CANCEL_ROW_STRIDE == 0
                        && let Err(err) = check_cancel()
                    {
                        cancelled.store(true, Ordering::Relaxed);
                        first_err = Some(err);
                        break;
                    }
                    let src_start = (crop_y + y) * stride + crop_x;
                    let src_row = &src[src_start..src_start + dw];
                    if let Some(keep) = keep0.as_deref_mut() {
                        keep[y * dw..(y + 1) * dw].copy_from_slice(src_row);
                    }
                    let dst_row =
                        &mut canvas0[y * canvas_stride + dst_x..y * canvas_stride + dst_x + dw];
                    local0 = local0.saturating_add(paint_row(y, src_row, dst_row));
                }
            },
            |_, (y_start, y_end, c_stripe, k_stripe, local_total)| {
                let mut sum = 0u64;
                for y in *y_start..*y_end {
                    let rel_y = y - *y_start;
                    if (rel_y as u32) % CANCEL_ROW_STRIDE == 0
                        && cancel_flag.load(Ordering::Relaxed)
                    {
                        break;
                    }
                    let src_start = (crop_y + y) * stride + crop_x;
                    let src_row = &src[src_start..src_start + dw];
                    if let Some(keep) = k_stripe.as_deref_mut() {
                        keep[rel_y * dw..(rel_y + 1) * dw].copy_from_slice(src_row);
                    }
                    let dst_row = &mut c_stripe
                        [rel_y * canvas_stride + dst_x..rel_y * canvas_stride + dst_x + dw];
                    sum = sum.saturating_add(paint_row(y, src_row, dst_row));
                }
                *local_total = sum;
            },
        );
        total_acc = total_acc.saturating_add(local0);
        for item in &worker_stripes {
            total_acc = total_acc.saturating_add(item.4);
        }

        if let Some(err) = first_err {
            return Err(Err(err));
        }
        check_cancel().map_err(Err)?;
        return Ok(total_acc);
    }

    let vertical = Axis::new(crop.height, dst_height);
    let horizontal = Axis::new(crop.width, dst_width);
    let plan = build_horiz_plan(&horizontal, cw, dst_width, &mut check_cancel)?;

    let workers = stripe_workers(dst_len, dh);
    if workers <= 1 {
        let mut first_err: Option<E> = None;
        let mut total = 0u64;
        render_triangle_stripe_fused(
            src,
            stride,
            crop_x,
            crop_y,
            cw,
            dw,
            &vertical,
            &plan,
            0,
            dst_height,
            || match check_cancel() {
                Ok(()) => false,
                Err(err) => {
                    first_err = Some(err);
                    true
                }
            },
            |y, row| {
                if let Some(keep) = keep_resized.as_deref_mut() {
                    keep[y * dw..(y + 1) * dw].copy_from_slice(row);
                }
                let dst_row =
                    &mut canvas_region[y * canvas_stride + dst_x..y * canvas_stride + dst_x + dw];
                total = total.saturating_add(paint_row(y, row, dst_row));
            },
        );
        if let Some(err) = first_err {
            return Err(Err(err));
        }
        check_cancel().map_err(Err)?;
        return Ok(total);
    }

    let stripe_rows = (dh.div_ceil(workers)).div_ceil(4) * 4;
    let cancelled = AtomicBool::new(false);
    let mut first_err: Option<E> = None;
    let mut total_acc = 0u64;

    let rows0 = (stripe_rows as u32).min(dst_height);
    let (canvas0, mut canvas_rest) = canvas_region.split_at_mut(rows0 as usize * canvas_stride);
    let (mut keep0, mut keep_rest) = match keep_resized.as_deref_mut() {
        Some(keep) => {
            let (a, b) = keep.split_at_mut(rows0 as usize * dw);
            (Some(a), Some(b))
        }
        None => (None, None),
    };

    let mut worker_stripes: Vec<(u32, u32, &mut [u8], Option<&mut [u8]>, u64)> =
        Vec::with_capacity(workers - 1);
    let mut cur_y = rows0;
    while cur_y < dst_height {
        let rows_i = (stripe_rows as u32).min(dst_height - cur_y);
        let y_start = cur_y;
        let y_end = cur_y + rows_i;
        cur_y = y_end;

        let (c_stripe, c_next) = canvas_rest.split_at_mut(rows_i as usize * canvas_stride);
        canvas_rest = c_next;
        let k_stripe = match keep_rest.take() {
            Some(kr) => {
                let (a, b) = kr.split_at_mut(rows_i as usize * dw);
                keep_rest = Some(b);
                Some(a)
            }
            None => None,
        };
        worker_stripes.push((y_start, y_end, c_stripe, k_stripe, 0u64));
    }

    let vertical_ref = &vertical;
    let plan_ref = &plan;
    let cancel_flag = &cancelled;
    let mut local0 = 0u64;
    run_stripes(
        &mut worker_stripes,
        || {
            render_triangle_stripe_fused(
                src,
                stride,
                crop_x,
                crop_y,
                cw,
                dw,
                &vertical,
                &plan,
                0,
                rows0,
                || match check_cancel() {
                    Ok(()) => false,
                    Err(err) => {
                        cancelled.store(true, Ordering::Relaxed);
                        first_err = Some(err);
                        true
                    }
                },
                |y, row| {
                    if let Some(keep) = keep0.as_deref_mut() {
                        keep[y * dw..(y + 1) * dw].copy_from_slice(row);
                    }
                    let dst_row =
                        &mut canvas0[y * canvas_stride + dst_x..y * canvas_stride + dst_x + dw];
                    local0 = local0.saturating_add(paint_row(y, row, dst_row));
                },
            );
        },
        |_, (y_start, y_end, c_stripe, k_stripe, local_total)| {
            let mut sum = 0u64;
            let y0 = *y_start as usize;
            render_triangle_stripe_fused(
                src,
                stride,
                crop_x,
                crop_y,
                cw,
                dw,
                vertical_ref,
                plan_ref,
                *y_start,
                *y_end,
                || cancel_flag.load(Ordering::Relaxed),
                |y, row| {
                    let rel_y = y - y0;
                    if let Some(keep) = k_stripe.as_deref_mut() {
                        keep[rel_y * dw..(rel_y + 1) * dw].copy_from_slice(row);
                    }
                    let dst_row = &mut c_stripe
                        [rel_y * canvas_stride + dst_x..rel_y * canvas_stride + dst_x + dw];
                    sum = sum.saturating_add(paint_row(y, row, dst_row));
                },
            );
            *local_total = sum;
        },
    );
    total_acc = total_acc.saturating_add(local0);
    for item in &worker_stripes {
        total_acc = total_acc.saturating_add(item.4);
    }

    if let Some(err) = first_err {
        return Err(Err(err));
    }
    check_cancel().map_err(Err)?;
    Ok(total_acc)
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

    #[test]
    fn q15_triangle_4row_fixed_and_variable_taps_match_scalar_reference() {
        assert_eq!(
            using_c_neon_kernels(),
            cfg!(any(feature = "c-neon", feature = "c-neon-extern"))
        );
        let (sw, sh) = (97u32, 61u32);
        let src: Vec<u8> = (0..(sw * sh) as usize)
            .map(|i| ((i * 53 + 11) & 0xff) as u8)
            .collect();
        // Cover upscaling (K=2), mild downscale (K=3), 1.6x (K=4), heavy 4x (Var K>4),
        // and odd heights (1, 3, 5, 19) to exercise both 4-row batches and tail rows.
        for (dw, dh) in [(131, 19), (81, 51), (59, 37), (23, 13), (81, 1), (81, 3), (81, 5)] {
            let out = resize_gray_triangle_q15(&src, sw, sh, SourceRect::full(sw, sh), dw, dh)
                .unwrap();
            let v_axis = Axis::new(sh, dh);
            let h_axis = Axis::new(sw, dw);
            let mut w_tmp = Vec::new();
            let mut f_tmp = Vec::new();
            for y in 0..dh {
                let vf = v_axis.weights(y, &mut w_tmp, &mut f_tmp);
                let mut vrow = vec![0u16; sw as usize];
                for x in 0..sw as usize {
                    let mut sum = 0u32;
                    for (t, &w) in w_tmp.iter().enumerate() {
                        sum += u32::from(src[(vf + t) * sw as usize + x]) * u32::from(w);
                    }
                    vrow[x] = ((sum + VERT_ROUND) >> VERT_SHIFT) as u16;
                }
                for x in 0..dw {
                    let hf = h_axis.weights(x, &mut w_tmp, &mut f_tmp);
                    let mut total = 0u32;
                    for (t, &w) in w_tmp.iter().enumerate() {
                        total += u32::from(vrow[hf + t]) * u32::from(w);
                    }
                    let expected = finish_horizontal_u8(total);
                    assert_eq!(
                        out[(y * dw + x) as usize],
                        expected,
                        "mismatch at ({x},{y}) for {dw}x{dh}"
                    );
                }
            }
        }
    }

    #[test]
    fn parallel_stripe_resize_matches_sequential_fused_bit_for_bit() {
        // Above PARALLEL_PIXEL_THRESHOLD (512 * 512) with non-multiple-of-4 height
        // to exercise multi-core 4-row stripes + tail rows simultaneously.
        let (sw, sh) = (640u32, 720u32);
        let (dw, dh) = (540u32, 533u32);
        let src: Vec<u8> = (0..(sw * sh) as usize)
            .map(|i| ((i * 73 + 19) & 0xff) as u8)
            .collect();
        let parallel_out =
            resize_gray_triangle_q15(&src, sw, sh, SourceRect::full(sw, sh), dw, dh).unwrap();
        let mut sequential_out = vec![0u8; (dw * dh) as usize];
        resize_gray_triangle_q15_fused::<()>(
            &src,
            sw,
            sh,
            SourceRect::full(sw, sh),
            dw,
            dh,
            || Ok(()),
            |y, row| {
                sequential_out[y * dw as usize..(y + 1) * dw as usize].copy_from_slice(row);
            },
        )
        .unwrap();
        assert_eq!(parallel_out, sequential_out);

        let parallel_fused = std::sync::Mutex::new(vec![0u8; (dw * dh) as usize]);
        resize_gray_triangle_q15_fused_parallel::<()>(
            &src,
            sw,
            sh,
            SourceRect::full(sw, sh),
            dw,
            dh,
            || Ok(()),
            &|y, row| {
                let mut guard = parallel_fused.lock().unwrap();
                guard[y * dw as usize..(y + 1) * dw as usize].copy_from_slice(row);
            },
        )
        .unwrap();
        assert_eq!(*parallel_fused.lock().unwrap(), sequential_out);
    }

    #[test]
    fn parallel_1to1_fused_into_canvas_matches_sequential_and_keeps_resized() {
        // Above PARALLEL_PIXEL_THRESHOLD (512 * 512) with non-multiple-of-8 height
        // and non-zero crop + canvas offsets to exercise the parallel 1:1 canvas path.
        let (sw, sh) = (640u32, 600u32);
        let crop = SourceRect {
            x: 17,
            y: 13,
            width: 560,
            height: 533,
        };
        let src: Vec<u8> = (0..(sw * sh) as usize)
            .map(|i| ((i * 41 + 9) & 0xff) as u8)
            .collect();

        let canvas_stride = 600usize;
        let canvas_height = 560usize;
        let dst_x = 19usize;
        let dst_y = 11usize;
        let mut canvas = vec![0xEEu8; canvas_stride * canvas_height];
        let mut keep = vec![0xAAu8; (crop.width * crop.height) as usize];

        let total = resize_gray_triangle_q15_fused_into_canvas::<()>(
            &src,
            sw,
            sh,
            crop,
            crop.width,
            crop.height,
            &mut canvas,
            canvas_stride,
            dst_x,
            dst_y,
            Some(&mut keep),
            || Ok(()),
            &|y, row, dst| {
                let mut dark = 0u64;
                for (x, (&s, d)) in row.iter().zip(dst.iter_mut()).enumerate() {
                    let q = s.wrapping_add((y as u8) ^ (x as u8));
                    *d = q;
                    if q < 64 {
                        dark += 1;
                    }
                }
                dark
            },
        )
        .unwrap();

        let mut expected_canvas = vec![0xEEu8; canvas_stride * canvas_height];
        let mut expected_keep = vec![0u8; (crop.width * crop.height) as usize];
        let mut expected_total = 0u64;
        for y in 0..crop.height as usize {
            let src_start = (crop.y as usize + y) * sw as usize + crop.x as usize;
            let row = &src[src_start..src_start + crop.width as usize];
            expected_keep[y * crop.width as usize..(y + 1) * crop.width as usize]
                .copy_from_slice(row);
            let dst = &mut expected_canvas
                [(dst_y + y) * canvas_stride + dst_x..(dst_y + y) * canvas_stride + dst_x + crop.width as usize];
            for (x, (&s, d)) in row.iter().zip(dst.iter_mut()).enumerate() {
                let q = s.wrapping_add((y as u8) ^ (x as u8));
                *d = q;
                if q < 64 {
                    expected_total += 1;
                }
            }
        }
        assert_eq!(total, expected_total);
        assert_eq!(canvas, expected_canvas);
        assert_eq!(keep, expected_keep);

        // Also test pooled resize helper reusing a dirty buffer.
        let pool = PixelBufferPool::new(2, 1024 * 1024, 64);
        let seed = pool.take_filled(200 * 150, 0xCC);
        let ptr = seed.as_ptr();
        pool.recycle(seed);
        let pooled_out = resize_gray_triangle_q15_pooled(
            &src,
            sw,
            sh,
            SourceRect::full(sw, sh),
            200,
            150,
            Some(&pool),
        )
        .unwrap();
        assert_eq!(pooled_out.as_ptr(), ptr);
        let unpooled_out =
            resize_gray_triangle_q15(&src, sw, sh, SourceRect::full(sw, sh), 200, 150).unwrap();
        assert_eq!(pooled_out, unpooled_out);
    }
}
