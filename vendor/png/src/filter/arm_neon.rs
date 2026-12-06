//! ARMv7 NEON PNG scanline unfiltering kernels.
//!
//! All routines are 100% bit-exact with RFC 2083 / scalar `png::filter` and
//! use only caller-saved NEON scratch registers (`q0..q3`, `q8..q15`).

#![cfg(all(target_arch = "arm", target_feature = "neon"))]

use core::arch::asm;

use super::paeth::filter_paeth;

/// `Up`: `current[i] = current[i].wrapping_add(previous[i])` using 16-byte NEON.
#[inline]
pub(super) fn unfilter_up(previous: &[u8], current: &mut [u8]) {
    let n = current.len().min(previous.len());
    let mut i = 0usize;

    let chunks16 = n / 16;
    if chunks16 > 0 {
        let mut c_ptr = current.as_mut_ptr();
        let mut p_ptr = previous.as_ptr();
        let mut count = chunks16;
        // SAFETY: `chunks16 * 16 <= n <= current.len()` and `<= previous.len()`.
        unsafe {
            asm!(
                "1:",
                "vld1.8 {{q0}}, [{c}]",
                "vld1.8 {{q1}}, [{p}]!",
                "vadd.i8 q0, q0, q1",
                "vst1.8 {{q0}}, [{c}]!",
                "subs {cnt}, {cnt}, #1",
                "bne 1b",
                c = inout(reg) c_ptr,
                p = inout(reg) p_ptr,
                cnt = inout(reg) count,
                out("q0") _,
                out("q1") _,
                options(nostack),
            );
        }
        i = chunks16 * 16;
    }

    if n - i >= 8 {
        let c_ptr = unsafe { current.as_mut_ptr().add(i) };
        let p_ptr = unsafe { previous.as_ptr().add(i) };
        // SAFETY: `i + 8 <= n`.
        unsafe {
            asm!(
                "vld1.8 {{d0}}, [{c}]",
                "vld1.8 {{d1}}, [{p}]",
                "vadd.i8 d0, d0, d1",
                "vst1.8 {{d0}}, [{c}]",
                c = in(reg) c_ptr,
                p = in(reg) p_ptr,
                out("d0") _,
                out("d1") _,
                options(nostack),
            );
        }
        i += 8;
    }

    while i < n {
        current[i] = current[i].wrapping_add(previous[i]);
        i += 1;
    }
}

/// `Sub` (1 bpp, e.g. Gray8): 16-byte Hillis-Steele prefix sum in NEON.
#[inline]
pub(super) fn unfilter_sub_1bpp(current: &mut [u8]) {
    let n = current.len();
    let chunks16 = n / 16;
    let mut prev: u8 = 0;

    if chunks16 > 0 {
        let mut c_ptr = current.as_mut_ptr();
        let mut count = chunks16;
        // SAFETY: `chunks16 * 16 <= current.len()`.
        unsafe {
            asm!(
                "veor q2, q2, q2",
                "veor q3, q3, q3",
                "1:",
                "vld1.8 {{q0}}, [{c}]",
                "vext.8 q1, q3, q0, #15",
                "vadd.i8 q0, q0, q1",
                "vext.8 q1, q3, q0, #14",
                "vadd.i8 q0, q0, q1",
                "vext.8 q1, q3, q0, #12",
                "vadd.i8 q0, q0, q1",
                "vext.8 q1, q3, q0, #8",
                "vadd.i8 q0, q0, q1",
                "vadd.i8 q0, q0, q2",
                "vst1.8 {{q0}}, [{c}]!",
                "vdup.8 q2, d1[7]",
                "subs {cnt}, {cnt}, #1",
                "bne 1b",
                c = inout(reg) c_ptr,
                cnt = inout(reg) count,
                out("q0") _,
                out("q1") _,
                out("q2") _,
                out("q3") _,
                options(nostack),
            );
        }
        prev = current[chunks16 * 16 - 1];
    }

    for byte in &mut current[chunks16 * 16..] {
        *byte = byte.wrapping_add(prev);
        prev = *byte;
    }
}

/// `Sub` (4 bpp, e.g. RGBA8): 4-pixel (16-byte) parallel prefix sum in NEON.
#[inline]
pub(super) fn unfilter_sub_4bpp(current: &mut [u8]) {
    let aligned = current.len() & !3;
    let chunks16 = aligned / 16;
    let mut prev = [0u8; 4];

    if chunks16 > 0 {
        let mut c_ptr = current.as_mut_ptr();
        let mut count = chunks16;
        // SAFETY: `chunks16 * 16 <= aligned <= current.len()`.
        unsafe {
            asm!(
                "veor q2, q2, q2",
                "veor q3, q3, q3",
                "1:",
                "vld1.8 {{q0}}, [{c}]",
                "vext.8 q1, q3, q0, #12",
                "vadd.i8 q0, q0, q1",
                "vext.8 q1, q3, q0, #8",
                "vadd.i8 q0, q0, q1",
                "vadd.i8 q0, q0, q2",
                "vst1.8 {{q0}}, [{c}]!",
                "vdup.32 q2, d1[1]",
                "subs {cnt}, {cnt}, #1",
                "bne 1b",
                c = inout(reg) c_ptr,
                cnt = inout(reg) count,
                out("q0") _,
                out("q1") _,
                out("q2") _,
                out("q3") _,
                options(nostack),
            );
        }
        prev.copy_from_slice(&current[chunks16 * 16 - 4..chunks16 * 16]);
    }

    for chunk in current[chunks16 * 16..aligned].chunks_exact_mut(4) {
        let next = [
            chunk[0].wrapping_add(prev[0]),
            chunk[1].wrapping_add(prev[1]),
            chunk[2].wrapping_add(prev[2]),
            chunk[3].wrapping_add(prev[3]),
        ];
        chunk.copy_from_slice(&next);
        prev = next;
    }
}

/// `Avg` (4 bpp, non-empty `previous`): 4-channel `vhadd.u8` + `vadd.i8`.
#[inline]
pub(super) fn unfilter_avg_4bpp(previous: &[u8], current: &mut [u8]) {
    let n_pixels = current.len().min(previous.len()) / 4;
    if n_pixels == 0 {
        return;
    }
    let mut c_ptr = current.as_mut_ptr();
    let mut p_ptr = previous.as_ptr();
    let mut count = n_pixels;
    // SAFETY: `n_pixels * 4 <= current.len()` and `<= previous.len()`.
    unsafe {
        asm!(
            "veor d2, d2, d2",
            "1:",
            "vld1.32 {{d0[0]}}, [{c}]",
            "vld1.32 {{d1[0]}}, [{p}]!",
            "vhadd.u8 d3, d2, d1",
            "vadd.i8 d2, d0, d3",
            "vst1.32 {{d2[0]}}, [{c}]!",
            "subs {cnt}, {cnt}, #1",
            "bne 1b",
            c = inout(reg) c_ptr,
            p = inout(reg) p_ptr,
            cnt = inout(reg) count,
            out("d0") _,
            out("d1") _,
            out("d2") _,
            out("d3") _,
            options(nostack),
        );
    }
}

/// `Avg` (3 bpp, non-empty `previous`): 3-channel `vhadd.u8` + `vadd.i8`.
#[inline]
pub(super) fn unfilter_avg_3bpp(previous: &[u8], current: &mut [u8]) {
    let n_pixels = current.len().min(previous.len()) / 3;
    if n_pixels == 0 {
        return;
    }
    // Leave the final pixel to scalar so 32-bit loads never read past slice end.
    let simd_pixels = n_pixels.saturating_sub(1);
    let mut lprev = [0u8; 3];
    if simd_pixels > 0 {
        let mut c_ptr = current.as_mut_ptr();
        let mut p_ptr = previous.as_ptr();
        let mut count = simd_pixels;
        // SAFETY: For each `0..simd_pixels`, `offset + 4 <= n_pixels * 3`.
        unsafe {
            asm!(
                "veor d2, d2, d2",
                "1:",
                "vld1.32 {{d0[0]}}, [{c}]",
                "vld1.32 {{d1[0]}}, [{p}]",
                "add {p}, {p}, #3",
                "vhadd.u8 d3, d2, d1",
                "vadd.i8 d2, d0, d3",
                "vst1.16 {{d2[0]}}, [{c}]!",
                "vst1.8 {{d2[2]}}, [{c}]!",
                "subs {cnt}, {cnt}, #1",
                "bne 1b",
                c = inout(reg) c_ptr,
                p = inout(reg) p_ptr,
                cnt = inout(reg) count,
                out("d0") _,
                out("d1") _,
                out("d2") _,
                out("d3") _,
                options(nostack),
            );
        }
        let off = (simd_pixels - 1) * 3;
        lprev = [current[off], current[off + 1], current[off + 2]];
    }
    let last = simd_pixels * 3;
    current[last] = current[last].wrapping_add(((previous[last] as u16 + lprev[0] as u16) / 2) as u8);
    current[last + 1] =
        current[last + 1].wrapping_add(((previous[last + 1] as u16 + lprev[1] as u16) / 2) as u8);
    current[last + 2] =
        current[last + 2].wrapping_add(((previous[last + 2] as u16 + lprev[2] as u16) / 2) as u8);
}

/// `Paeth` (4 bpp): branchless 4-channel parallel ARMv7 NEON Paeth predictor.
#[inline]
pub(super) fn unfilter_paeth_4bpp(previous: &[u8], current: &mut [u8]) {
    let n_pixels = current.len().min(previous.len()) / 4;
    if n_pixels == 0 {
        return;
    }
    let mut c_ptr = current.as_mut_ptr();
    let mut p_ptr = previous.as_ptr();
    let mut count = n_pixels;
    // Register map (all caller-saved):
    //   d0 = raw current pixel x
    //   d1 = above pixel b
    //   d2 = left reconstructed pixel a (starts 0)
    //   d3 = upper-left pixel c (starts 0)
    //   q8 (d16/d17) = |b - c| (u16 in d16)
    //   q9 (d18/d19) = |a - c| (u16 in d18)
    //   q10 (d20/d21) = |a + b - 2c| (u16 in d20)
    //   q11 (d22/d23) = mask pick_a
    //   q12 (d24/d25) = mask pick_b
    // SAFETY: `n_pixels * 4 <= current.len()` and `<= previous.len()`.
    unsafe {
        asm!(
            "veor d2, d2, d2",
            "veor d3, d3, d3",
            "1:",
            "vld1.32 {{d0[0]}}, [{c}]",
            "vld1.32 {{d1[0]}}, [{p}]!",
            "vsubl.u8 q8, d1, d3",
            "vsubl.u8 q9, d2, d3",
            "vadd.i16 d20, d16, d18",
            "vabs.s16 d16, d16",
            "vabs.s16 d18, d18",
            "vabs.s16 d20, d20",
            "vcge.u16 d22, d18, d16",
            "vcge.u16 d23, d20, d16",
            "vand d22, d22, d23",
            "vcge.u16 d24, d20, d18",
            "vmovn.i16 d22, q11",
            "vmovn.i16 d24, q12",
            "vbsl d24, d1, d3",
            "vbsl d22, d2, d24",
            "vadd.i8 d2, d0, d22",
            "vmov d3, d1",
            "vst1.32 {{d2[0]}}, [{c}]!",
            "subs {cnt}, {cnt}, #1",
            "bne 1b",
            c = inout(reg) c_ptr,
            p = inout(reg) p_ptr,
            cnt = inout(reg) count,
            out("q0") _,
            out("q1") _,
            out("q8") _,
            out("q9") _,
            out("q10") _,
            out("q11") _,
            out("q12") _,
            options(nostack),
        );
    }
}

/// `Paeth` (3 bpp): branchless 3-channel parallel ARMv7 NEON Paeth predictor.
#[inline]
pub(super) fn unfilter_paeth_3bpp(previous: &[u8], current: &mut [u8]) {
    let n_pixels = current.len().min(previous.len()) / 3;
    if n_pixels == 0 {
        return;
    }
    let simd_pixels = n_pixels.saturating_sub(1);
    let mut a = [0u8; 3];
    let mut c = [0u8; 3];
    if simd_pixels > 0 {
        let mut c_ptr = current.as_mut_ptr();
        let mut p_ptr = previous.as_ptr();
        let mut count = simd_pixels;
        // SAFETY: For each `0..simd_pixels`, `offset + 4 <= n_pixels * 3`.
        unsafe {
            asm!(
                "veor d2, d2, d2",
                "veor d3, d3, d3",
                "1:",
                "vld1.32 {{d0[0]}}, [{c}]",
                "vld1.32 {{d1[0]}}, [{p}]",
                "add {p}, {p}, #3",
                "vsubl.u8 q8, d1, d3",
                "vsubl.u8 q9, d2, d3",
                "vadd.i16 d20, d16, d18",
                "vabs.s16 d16, d16",
                "vabs.s16 d18, d18",
                "vabs.s16 d20, d20",
                "vcle.u16 d22, d16, d18",
                "vcle.u16 d23, d16, d20",
                "vand d22, d22, d23",
                "vcle.u16 d24, d18, d20",
                "vmovn.i16 d22, q11",
                "vmovn.i16 d24, q12",
                "vbsl d24, d1, d3",
                "vbsl d22, d2, d24",
                "vadd.i8 d2, d0, d22",
                "vmov d3, d1",
                "vst1.16 {{d2[0]}}, [{c}]!",
                "vst1.8 {{d2[2]}}, [{c}]!",
                "subs {cnt}, {cnt}, #1",
                "bne 1b",
                c = inout(reg) c_ptr,
                p = inout(reg) p_ptr,
                cnt = inout(reg) count,
                out("q0") _,
                out("q1") _,
                out("q8") _,
                out("q9") _,
                out("q10") _,
                out("q11") _,
                out("q12") _,
                options(nostack),
            );
        }
        let off = (simd_pixels - 1) * 3;
        a = [current[off], current[off + 1], current[off + 2]];
        c = [previous[off], previous[off + 1], previous[off + 2]];
    }
    let last = simd_pixels * 3;
    current[last] = current[last].wrapping_add(filter_paeth(a[0], previous[last], c[0]));
    current[last + 1] =
        current[last + 1].wrapping_add(filter_paeth(a[1], previous[last + 1], c[1]));
    current[last + 2] =
        current[last + 2].wrapping_add(filter_paeth(a[2], previous[last + 2], c[2]));
}
