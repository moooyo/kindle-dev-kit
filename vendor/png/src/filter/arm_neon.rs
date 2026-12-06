//! ARMv7 NEON PNG scanline unfiltering kernels tuned for in-order Cortex-A53/A55.
//!
//! Only filters with sufficient intra-vector parallelism to beat ARMv7 1-cycle
//! scalar ALU (measured on physical Kindle Scribe) are dispatched here:
//! - `Up`: 16-byte / 8-byte parallel `vadd.i8` (zero loop-carried dependency, -23 ms on 1600x2400 RGBA)
//! - `Paeth` (4 bpp): 4-channel parallel branchless Paeth predictor (-48 ms on 1600x2400 RGBA)
//!
//! Serial carry chains (`Sub`, `Avg`, unaligned 3 bpp `Paeth`) stay on scalar where
//! in-order Cortex-A53 avoids 3-6 cycle NEON forwarding stalls.

#![cfg(all(target_arch = "arm", target_feature = "neon"))]

use core::arch::asm;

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
