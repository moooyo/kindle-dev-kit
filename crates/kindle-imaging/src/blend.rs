//! Division-free and ARMv7 NEON premultiplied Gray8 alpha blending matching
//! Slint 1.17.1 `TargetPixel::blend` / `TargetPixel::blend_slice` rounding
//! bit-for-bit.

#[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
unsafe extern "C" {
    fn kindle_neon_blend_gray8_slice(
        dst: *mut u8,
        len: usize,
        inverse_alpha: u8,
        src_red: u8,
    );
}

/// Exact division-free equivalent of `((u16::from(dst) * u16::from(inverse_alpha)) / 255) as u8 + src_red`.
///
/// The identity `t / 255 == (t + 1 + (t >> 8)) >> 8` holds for every integer
/// `0 <= t <= 65534` (here `0 <= dst * inverse_alpha <= 65025`).
#[inline(always)]
pub const fn blend_gray8_pixel(dst: u8, inverse_alpha: u8, src_red: u8) -> u8 {
    let t = (dst as u32) * (inverse_alpha as u32);
    (((t + 1 + (t >> 8)) >> 8) as u8).wrapping_add(src_red)
}

/// Blend a premultiplied neutral color across `dst` in-place.
#[inline]
pub fn blend_gray8_slice(dst: &mut [u8], inverse_alpha: u8, src_red: u8) {
    if dst.is_empty() {
        return;
    }
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        // SAFETY: `dst` is valid for `dst.len()` mutable bytes.
        unsafe {
            kindle_neon_blend_gray8_slice(dst.as_mut_ptr(), dst.len(), inverse_alpha, src_red);
        }
        return;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    {
        let inv = u32::from(inverse_alpha);
        let mut chunks = dst.chunks_exact_mut(16);
        for chunk in &mut chunks {
            for px in chunk.iter_mut() {
                let t = u32::from(*px) * inv;
                *px = (((t + 1 + (t >> 8)) >> 8) as u8).wrapping_add(src_red);
            }
        }
        for px in chunks.into_remainder() {
            let t = u32::from(*px) * inv;
            *px = (((t + 1 + (t >> 8)) >> 8) as u8).wrapping_add(src_red);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_gray8_matches_exact_division_for_all_65536_pairs() {
        let mut buf = [0u8; 256];
        for alpha in 0u8..=255 {
            let inv = 255 - alpha;
            // Premultiplied neutral source has `src_red <= alpha`.
            let src_red = alpha / 2;
            for (i, slot) in buf.iter_mut().enumerate() {
                *slot = i as u8;
            }
            blend_gray8_slice(&mut buf, inv, src_red);
            for d in 0u8..=255 {
                let exact = ((u16::from(d) * u16::from(inv) / 255) as u8).wrapping_add(src_red);
                assert_eq!(blend_gray8_pixel(d, inv, src_red), exact);
                assert_eq!(buf[d as usize], exact);
            }
        }
    }

    #[test]
    fn blend_gray8_slice_handles_odd_lengths_and_unaligned_tails() {
        for len in [0usize, 1, 7, 8, 9, 15, 16, 17, 23, 24, 25, 31, 33, 65] {
            let mut got: Vec<u8> = (0..len).map(|i| ((i * 37 + 11) & 0xff) as u8).collect();
            let expected: Vec<u8> = got
                .iter()
                .map(|&d| ((u16::from(d) * 143 / 255) as u8).wrapping_add(52))
                .collect();
            blend_gray8_slice(&mut got, 143, 52);
            assert_eq!(got, expected, "mismatch for len={len}");
        }
    }
}
