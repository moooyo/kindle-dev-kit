//! ARMv7 NEON VP8 inverse transform and 16-pixel vertical loop-filter kernels.
//!
//! All routines are 100% bit-exact with RFC 6386 / scalar `image-webp` and
//! use only caller-saved NEON scratch registers (`q0..q3`, `q8..q15`).

#![cfg(all(target_arch = "arm", target_feature = "neon"))]

use core::arch::asm;

const CONST_PAIR: [i32; 4] = [35468, 35468, 20091, 20091];
const ROUND4: [i32; 4] = [4, 4, 4, 4];
const ROUND3: [i32; 4] = [3, 3, 3, 3];

/// Bit-exact 4x4 VP8 inverse DCT using 4-lane ARMv7 NEON (`vmull.s32` + `vshrn.i64 #16`).
#[inline]
pub(crate) fn idct4x4(block: &mut [i32]) {
    assert!(block.len() >= 16);
    let ptr = block.as_mut_ptr();
    let consts = CONST_PAIR.as_ptr();
    let r4 = ROUND4.as_ptr();
    // Register map (all caller-saved):
    //   q0..q3  = 4 rows (4 x i32 each)
    //   q14     = d28=[35468, 35468] (C2), d29=[20091, 20091] (C1)
    //   q15     = [4, 4, 4, 4]
    //   q8..q13 = temporaries
    // SAFETY: `block.len() >= 16`, `CONST_PAIR.len() == 4`, `ROUND4.len() == 4`.
    unsafe {
        asm!(
            "vld1.32 {{q0, q1}}, [{p}]",
            "add {p2}, {p}, #32",
            "vld1.32 {{q2, q3}}, [{p2}]",
            "vld1.32 {{q14}}, [{c}]",
            "vld1.32 {{q15}}, [{r4}]",

            // --- Pass 1 (vertical, 4 columns in parallel) ---
            "vadd.i32 q8, q0, q2",           // a1 = r0 + r2
            "vsub.i32 q9, q0, q2",           // b1 = r0 - r2

            // t1 = (r1 * C2) >> 16 -> q10
            "vmull.s32 q10, d2, d28",
            "vshrn.i64 d20, q10, #16",
            "vmull.s32 q11, d3, d28",
            "vshrn.i64 d21, q11, #16",

            // t2 = r3 + ((r3 * C1) >> 16) -> q12
            "vmull.s32 q12, d6, d29",
            "vshrn.i64 d24, q12, #16",
            "vmull.s32 q13, d7, d29",
            "vshrn.i64 d25, q13, #16",
            "vadd.i32 q12, q3, q12",
            "vsub.i32 q10, q10, q12",        // c1 = t1 - t2

            // t1b = r1 + ((r1 * C1) >> 16) -> q11
            "vmull.s32 q11, d2, d29",
            "vshrn.i64 d22, q11, #16",
            "vmull.s32 q12, d3, d29",
            "vshrn.i64 d23, q12, #16",
            "vadd.i32 q11, q1, q11",

            // t2b = (r3 * C2) >> 16 -> q12
            "vmull.s32 q12, d6, d28",
            "vshrn.i64 d24, q12, #16",
            "vmull.s32 q13, d7, d28",
            "vshrn.i64 d25, q13, #16",
            "vadd.i32 q11, q11, q12",        // d1 = t1b + t2b

            "vadd.i32 q0, q8, q11",          // out0 = a1 + d1
            "vsub.i32 q3, q8, q11",          // out3 = a1 - d1
            "vadd.i32 q1, q9, q10",          // out1 = b1 + c1
            "vsub.i32 q2, q9, q10",          // out2 = b1 - c1

            // --- 4x4 i32 transpose ---
            "vtrn.32 q0, q1",
            "vtrn.32 q2, q3",
            "vswp d1, d4",
            "vswp d3, d6",

            // --- Pass 2 (horizontal, 4 rows in parallel) ---
            "vadd.i32 q8, q0, q2",           // a1
            "vsub.i32 q9, q0, q2",           // b1

            "vmull.s32 q10, d2, d28",
            "vshrn.i64 d20, q10, #16",
            "vmull.s32 q11, d3, d28",
            "vshrn.i64 d21, q11, #16",

            "vmull.s32 q12, d6, d29",
            "vshrn.i64 d24, q12, #16",
            "vmull.s32 q13, d7, d29",
            "vshrn.i64 d25, q13, #16",
            "vadd.i32 q12, q3, q12",
            "vsub.i32 q10, q10, q12",        // c1

            "vmull.s32 q11, d2, d29",
            "vshrn.i64 d22, q11, #16",
            "vmull.s32 q12, d3, d29",
            "vshrn.i64 d23, q12, #16",
            "vadd.i32 q11, q1, q11",

            "vmull.s32 q12, d6, d28",
            "vshrn.i64 d24, q12, #16",
            "vmull.s32 q13, d7, d28",
            "vshrn.i64 d25, q13, #16",
            "vadd.i32 q11, q11, q12",        // d1

            "vadd.i32 q0, q8, q11",
            "vsub.i32 q3, q8, q11",
            "vadd.i32 q1, q9, q10",
            "vsub.i32 q2, q9, q10",

            "vadd.i32 q0, q0, q15",
            "vadd.i32 q1, q1, q15",
            "vadd.i32 q2, q2, q15",
            "vadd.i32 q3, q3, q15",
            "vshr.s32 q0, q0, #3",
            "vshr.s32 q1, q1, #3",
            "vshr.s32 q2, q2, #3",
            "vshr.s32 q3, q3, #3",

            // --- Transpose back ---
            "vtrn.32 q0, q1",
            "vtrn.32 q2, q3",
            "vswp d1, d4",
            "vswp d3, d6",

            "vst1.32 {{q0, q1}}, [{p}]",
            "vst1.32 {{q2, q3}}, [{p2}]",
            p = in(reg) ptr,
            p2 = out(reg) _,
            c = in(reg) consts,
            r4 = in(reg) r4,
            out("q0") _,
            out("q1") _,
            out("q2") _,
            out("q3") _,
            out("q8") _,
            out("q9") _,
            out("q10") _,
            out("q11") _,
            out("q12") _,
            out("q13") _,
            out("q14") _,
            out("q15") _,
            options(nostack),
        );
    }
}

/// Bit-exact 4x4 VP8 inverse Walsh-Hadamard transform using 4-lane ARMv7 NEON.
#[inline]
pub(crate) fn iwht4x4(block: &mut [i32]) {
    assert!(block.len() >= 16);
    let ptr = block.as_mut_ptr();
    let r3 = ROUND3.as_ptr();
    // SAFETY: `block.len() >= 16`, `ROUND3.len() == 4`.
    unsafe {
        asm!(
            "vld1.32 {{q0, q1}}, [{p}]",
            "add {p2}, {p}, #32",
            "vld1.32 {{q2, q3}}, [{p2}]",
            "vld1.32 {{q15}}, [{r3}]",

            // Pass 1 (vertical)
            "vadd.i32 q8, q0, q3",           // a1 = r0 + r3
            "vadd.i32 q9, q1, q2",           // b1 = r1 + r2
            "vsub.i32 q10, q1, q2",          // c1 = r1 - r2
            "vsub.i32 q11, q0, q3",          // d1 = r0 - r3
            "vadd.i32 q0, q8, q9",           // a1 + b1
            "vadd.i32 q1, q10, q11",         // c1 + d1
            "vsub.i32 q2, q8, q9",           // a1 - b1
            "vsub.i32 q3, q11, q10",         // d1 - c1

            // 4x4 transpose
            "vtrn.32 q0, q1",
            "vtrn.32 q2, q3",
            "vswp d1, d4",
            "vswp d3, d6",

            // Pass 2 (horizontal)
            "vadd.i32 q8, q0, q3",
            "vadd.i32 q9, q1, q2",
            "vsub.i32 q10, q1, q2",
            "vsub.i32 q11, q0, q3",
            "vadd.i32 q0, q8, q9",
            "vadd.i32 q1, q10, q11",
            "vsub.i32 q2, q8, q9",
            "vsub.i32 q3, q11, q10",

            "vadd.i32 q0, q0, q15",
            "vadd.i32 q1, q1, q15",
            "vadd.i32 q2, q2, q15",
            "vadd.i32 q3, q3, q15",
            "vshr.s32 q0, q0, #3",
            "vshr.s32 q1, q1, #3",
            "vshr.s32 q2, q2, #3",
            "vshr.s32 q3, q3, #3",

            // Transpose back
            "vtrn.32 q0, q1",
            "vtrn.32 q2, q3",
            "vswp d1, d4",
            "vswp d3, d6",

            "vst1.32 {{q0, q1}}, [{p}]",
            "vst1.32 {{q2, q3}}, [{p2}]",
            p = in(reg) ptr,
            p2 = out(reg) _,
            r3 = in(reg) r3,
            out("q0") _,
            out("q1") _,
            out("q2") _,
            out("q3") _,
            out("q8") _,
            out("q9") _,
            out("q10") _,
            out("q11") _,
            out("q15") _,
            options(nostack),
        );
    }
}

/// 16-pixel vertical VP8 simple loop filter across a horizontal edge (`point` is row `q0`).
#[inline]
pub(crate) fn simple_segment_vertical_16(
    edge_limit: u8,
    pixels: &mut [u8],
    point: usize,
    stride: usize,
) {
    // RFC 6386 max edge_limit is (63+2)*2 + 63 = 193 < 255; guard 255 defensively.
    if edge_limit == 255 {
        for x in 0..16 {
            super::loop_filter::simple_segment_vertical(edge_limit, pixels, point + x, stride);
        }
        return;
    }
    assert!(point >= 2 * stride && point + stride + 16 <= pixels.len());
    let cur = unsafe { pixels.as_mut_ptr().add(point - 2 * stride) };
    let p0_ptr = unsafe { pixels.as_mut_ptr().add(point - stride) };
    // SAFETY: Bounds asserted above; all 4 rows [p1, p0, q0, q1] are 16 bytes inside `pixels`.
    unsafe {
        asm!(
            "vld1.8 {{q0}}, [{cur}], {st}",  // p1
            "vld1.8 {{q1}}, [{cur}], {st}",  // p0
            "vld1.8 {{q2}}, [{cur}], {st}",  // q0
            "vld1.8 {{q3}}, [{cur}]",        // q1

            // mask = (sat(2*|p0-q0| + (|p1-q1|>>1)) <= edge_limit)
            "vabd.u8 q8, q1, q2",
            "vabd.u8 q9, q0, q3",
            "vshr.u8 q9, q9, #1",
            "vqadd.u8 q8, q8, q8",
            "vqadd.u8 q8, q8, q9",
            "vdup.8 q10, {lim}",
            "vcge.u8 q10, q10, q8",          // q10 = filter mask

            // Unsigned u8 -> signed s8 via XOR 0x80
            "vmov.i8 q15, #0x80",
            "veor q0, q0, q15",              // p1s
            "veor q1, q1, q15",              // p0s
            "veor q2, q2, q15",              // q0s
            "veor q3, q3, q15",              // q1s

            // outer = c(p1s - q1s) = vqsub.s8(p1s, q1s)
            "vqsub.s8 q11, q0, q3",

            // w = c(outer + 3 * (q0s - p0s)) via s16 then vqmovn.s16
            "vsubl.s8 q12, d4, d2",          // q0s_lo - p0s_lo (s16)
            "vsubl.s8 q13, d5, d3",          // q0s_hi - p0s_hi (s16)
            "vadd.i16 q8, q12, q12",
            "vadd.i16 q12, q12, q8",         // 3 * (q0s_lo - p0s_lo)
            "vadd.i16 q9, q13, q13",
            "vadd.i16 q13, q13, q9",         // 3 * (q0s_hi - p0s_hi)
            "vmovl.s8 q8, d22",              // outer_lo (s16)
            "vmovl.s8 q9, d23",              // outer_hi (s16)
            "vadd.i16 q12, q12, q8",
            "vadd.i16 q13, q13, q9",
            "vqmovn.s16 d22, q12",
            "vqmovn.s16 d23, q13",           // q11 = w = c(outer + 3*(q0s - p0s))

            // a = (c(w + 4) >> 3) & mask, b = (c(w + 3) >> 3) & mask
            "vmov.i8 q12, #4",
            "vmov.i8 q13, #3",
            "vqadd.s8 q8, q11, q12",
            "vqadd.s8 q9, q11, q13",
            "vshr.s8 q8, q8, #3",
            "vshr.s8 q9, q9, #3",
            "vand q8, q8, q10",
            "vand q9, q9, q10",

            // q0 = s2u(q0s - a), p0 = s2u(p0s + b)
            "vqsub.s8 q2, q2, q8",
            "vqadd.s8 q1, q1, q9",
            "veor q2, q2, q15",
            "veor q1, q1, q15",
            "vst1.8 {{q1}}, [{p0}], {st}",
            "vst1.8 {{q2}}, [{p0}]",
            cur = inout(reg) cur => _,
            p0 = inout(reg) p0_ptr => _,
            st = in(reg) stride,
            lim = in(reg) edge_limit as u32,
            out("q0") _,
            out("q1") _,
            out("q2") _,
            out("q3") _,
            out("q8") _,
            out("q9") _,
            out("q10") _,
            out("q11") _,
            out("q12") _,
            out("q13") _,
            out("q15") _,
            options(nostack),
        );
    }
}

/// 16-pixel vertical VP8 normal filter mask (`point` is row `q0`).
/// Returns 0 if all 16 lanes fail `should_filter_vertical` (fast skip on flat/sharp edges).
#[inline]
pub(crate) fn vertical_filter_mask_16(
    interior_limit: u8,
    edge_limit: u8,
    pixels: &[u8],
    point: usize,
    stride: usize,
) -> u32 {
    if edge_limit == 255 {
        return 1;
    }
    assert!(point >= 4 * stride && point + 3 * stride + 16 <= pixels.len());
    let cur = unsafe { pixels.as_ptr().add(point - 4 * stride) };
    let mut mask_out: u32;
    // SAFETY: Bounds asserted above; all 8 rows p3..q3 are 16 bytes inside `pixels`.
    unsafe {
        asm!(
            "vld1.8 {{q0}}, [{cur}], {st}",  // p3
            "vld1.8 {{q1}}, [{cur}], {st}",  // p2
            "vabd.u8 q8, q0, q1",            // |p3-p2|
            "vld1.8 {{q0}}, [{cur}], {st}",  // p1
            "vabd.u8 q9, q1, q0",            // |p2-p1|
            "vmax.u8 q8, q8, q9",
            "vld1.8 {{q1}}, [{cur}], {st}",  // p0
            "vabd.u8 q9, q0, q1",            // |p1-p0|
            "vmax.u8 q8, q8, q9",

            "vld1.8 {{q2}}, [{cur}], {st}",  // q0
            "vld1.8 {{q3}}, [{cur}], {st}",  // q1
            "vabd.u8 q9, q3, q2",            // |q1-q0|
            "vmax.u8 q8, q8, q9",

            // Simple threshold + zero-delta check while p1(q0), p0(q1), q0(q2), q1(q3) are live:
            "vabd.u8 q10, q1, q2",           // |p0-q0|
            "vabd.u8 q11, q0, q3",           // |p1-q1|
            "vorr q12, q10, q11",            // non-zero iff p0!=q0 or p1!=q1 (else filter is a no-op)
            "vtst.8 q12, q12, q12",
            "vshr.u8 q11, q11, #1",
            "vqadd.u8 q10, q10, q10",
            "vqadd.u8 q10, q10, q11",
            "vdup.8 q11, {elim}",
            "vcge.u8 q10, q11, q10",         // q10 = edge threshold mask
            "vand q10, q10, q12",

            "vld1.8 {{q0}}, [{cur}], {st}",  // q2
            "vabd.u8 q9, q0, q3",            // |q2-q1|
            "vmax.u8 q8, q8, q9",
            "vld1.8 {{q1}}, [{cur}]",        // q3
            "vabd.u8 q9, q1, q0",            // |q3-q2|
            "vmax.u8 q8, q8, q9",

            "vdup.8 q11, {ilim}",
            "vcge.u8 q9, q11, q8",           // max_interior_diff <= ilim
            "vand q10, q10, q9",

            // Reduce 16-byte mask to non-zero u32
            "vpmax.u8 d20, d20, d21",
            "vpmax.u8 d20, d20, d20",
            "vmov.32 {out}, d20[0]",
            cur = inout(reg) cur => _,
            st = in(reg) stride,
            elim = in(reg) edge_limit as u32,
            ilim = in(reg) interior_limit as u32,
            out = out(reg) mask_out,
            out("q0") _,
            out("q1") _,
            out("q2") _,
            out("q3") _,
            out("q8") _,
            out("q9") _,
            out("q10") _,
            out("q11") _,
            out("q12") _,
            options(nostack),
        );
    }
    mask_out
}
