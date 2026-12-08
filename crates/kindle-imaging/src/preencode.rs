//! Cache-friendly native Kindle framebuffer pre-encoding (rotation 0/90/180/270
//! + `Y8`/`Y8INV` polarity encoding in a single tiled pass).
//!
//! Coordinate convention matches `kindle_eink_ui::surface::PhysicalSurface`:
//! - `0°`:   `(fx, fy) = (ux, uy)`
//! - `90°`:  `(fx, fy) = (h - 1 - uy, ux)`
//! - `180°`: `(fx, fy) = (w - 1 - ux, h - 1 - uy)`
//! - `270°`: `(fx, fy) = (uy, w - 1 - ux)`

#[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
unsafe extern "C" {
    fn kindle_neon_preencode_row_0(dst: *mut u8, src: *const u8, len: usize, invert_y8: i32);
    fn kindle_neon_preencode_row_180(dst: *mut u8, src: *const u8, len: usize, invert_y8: i32);
}

const TILE_SIDE: usize = 32;

/// Normalize an arbitrary degree angle into `{0, 90, 180, 270}` clockwise.
#[inline]
pub const fn normalize_rotation_deg(rotation_deg: u16) -> u16 {
    match (rotation_deg % 360) / 90 {
        1 => 90,
        2 => 180,
        3 => 270,
        _ => 0,
    }
}

/// Output framebuffer `(fb_width, fb_height)` produced by [`preencode_native_gray`].
#[inline]
pub const fn preencode_output_dimensions(w: u32, h: u32, rotation_deg: u16) -> (u32, u32) {
    match normalize_rotation_deg(rotation_deg) {
        90 | 270 => (h, w),
        _ => (w, h),
    }
}

#[inline]
fn preencode_row_0(dst: &mut [u8], src: &[u8], invert_y8: bool) {
    debug_assert_eq!(dst.len(), src.len());
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        if !src.is_empty() {
            // SAFETY: `dst` and `src` are disjoint slices of identical length `src.len()`.
            unsafe {
                kindle_neon_preencode_row_0(
                    dst.as_mut_ptr(),
                    src.as_ptr(),
                    src.len(),
                    i32::from(invert_y8),
                );
            }
        }
        return;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    {
        if invert_y8 {
            for (d, &s) in dst.iter_mut().zip(src.iter()) {
                *d = !s;
            }
        } else {
            dst.copy_from_slice(src);
        }
    }
}

#[inline]
fn preencode_row_180(dst: &mut [u8], src: &[u8], invert_y8: bool) {
    debug_assert_eq!(dst.len(), src.len());
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        if !src.is_empty() {
            // SAFETY: `dst` and `src` are disjoint slices of identical length `src.len()`.
            unsafe {
                kindle_neon_preencode_row_180(
                    dst.as_mut_ptr(),
                    src.as_ptr(),
                    src.len(),
                    i32::from(invert_y8),
                );
            }
        }
        return;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    {
        if invert_y8 {
            for (d, &s) in dst.iter_mut().zip(src.iter().rev()) {
                *d = !s;
            }
        } else {
            for (d, &s) in dst.iter_mut().zip(src.iter().rev()) {
                *d = s;
            }
        }
    }
}

/// Rotate (`0`/`90`/`180`/`270` deg clockwise) and polarity-encode (`Y8` vs
/// `Y8INV`) a tightly packed canonical Gray8 image (`w * h`) into a strided
/// native framebuffer scanout buffer in a single cache-friendly pass.
///
/// - `dst_stride` is clamped to at least the rotated row width `fb_w` (passing
///   `0` produces a tightly packed buffer).
/// - Padding columns (`fb_w..stride`) are initialized to native white paper
///   (`0x00` for `Y8INV`, `0xFF` for `Y8`).
/// - Returns an empty `Vec` if `w == 0`, `h == 0`, dimensions overflow, or
///   `src.len() < w * h`.
pub fn preencode_native_gray(
    src: &[u8],
    w: u32,
    h: u32,
    rotation_deg: u16,
    invert_y8: bool,
    dst_stride: usize,
) -> Vec<u8> {
    let width = w as usize;
    let height = h as usize;
    let Some(src_len) = width.checked_mul(height) else {
        return Vec::new();
    };
    if src_len == 0 || src.len() < src_len {
        return Vec::new();
    }

    let rot = normalize_rotation_deg(rotation_deg);
    let (fb_w_u32, fb_h_u32) = preencode_output_dimensions(w, h, rot);
    let fb_w = fb_w_u32 as usize;
    let fb_h = fb_h_u32 as usize;
    let stride = dst_stride.max(fb_w);
    let Some(out_len) = stride.checked_mul(fb_h) else {
        return Vec::new();
    };

    let paper_byte = if invert_y8 { 0x00u8 } else { 0xFFu8 };
    let mut dst = vec![paper_byte; out_len];
    let xor_mask = if invert_y8 { 0xFFu8 } else { 0x00u8 };

    match rot {
        0 => {
            for y in 0..height {
                let s_row = &src[y * width..(y + 1) * width];
                let d_row = &mut dst[y * stride..y * stride + width];
                preencode_row_0(d_row, s_row, invert_y8);
            }
        }
        180 => {
            for y in 0..height {
                let s_row = &src[y * width..(y + 1) * width];
                let fy = height - 1 - y;
                let d_row = &mut dst[fy * stride..fy * stride + width];
                preencode_row_180(d_row, s_row, invert_y8);
            }
        }
        90 => {
            // (ux, uy) -> (fx = h - 1 - uy, fy = ux)
            let mut ty = 0usize;
            while ty < height {
                let y_end = (ty + TILE_SIDE).min(height);
                let mut tx = 0usize;
                while tx < width {
                    let x_end = (tx + TILE_SIDE).min(width);
                    for y in ty..y_end {
                        let fx = height - 1 - y;
                        let s_base = y * width;
                        for x in tx..x_end {
                            dst[x * stride + fx] = src[s_base + x] ^ xor_mask;
                        }
                    }
                    tx += TILE_SIDE;
                }
                ty += TILE_SIDE;
            }
        }
        270 => {
            // (ux, uy) -> (fx = uy, fy = w - 1 - ux)
            let mut ty = 0usize;
            while ty < height {
                let y_end = (ty + TILE_SIDE).min(height);
                let mut tx = 0usize;
                while tx < width {
                    let x_end = (tx + TILE_SIDE).min(width);
                    for y in ty..y_end {
                        let s_base = y * width;
                        for x in tx..x_end {
                            let fy = width - 1 - x;
                            dst[fy * stride + y] = src[s_base + x] ^ xor_mask;
                        }
                    }
                    tx += TILE_SIDE;
                }
                ty += TILE_SIDE;
            }
        }
        _ => unreachable!(),
    }

    dst
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference_preencode(
        src: &[u8],
        w: u32,
        h: u32,
        rotation_deg: u16,
        invert_y8: bool,
        dst_stride: usize,
    ) -> Vec<u8> {
        let rot = normalize_rotation_deg(rotation_deg);
        let (fb_w, fb_h) = preencode_output_dimensions(w, h, rot);
        let stride = dst_stride.max(fb_w as usize);
        let paper = if invert_y8 { 0x00u8 } else { 0xFFu8 };
        let mut out = vec![paper; stride * (fb_h as usize)];
        for uy in 0..h {
            for ux in 0..w {
                let v = src[(uy as usize) * (w as usize) + (ux as usize)];
                let enc = if invert_y8 { !v } else { v };
                let (fx, fy) = match rot {
                    0 => (ux, uy),
                    90 => (h - 1 - uy, ux),
                    180 => (w - 1 - ux, h - 1 - uy),
                    270 => (uy, w - 1 - ux),
                    _ => unreachable!(),
                };
                out[(fy as usize) * stride + (fx as usize)] = enc;
            }
        }
        out
    }

    #[test]
    fn preencode_matches_scalar_reference_for_all_rotations_polarities_and_strides() {
        for &(w, h) in &[(1, 1), (7, 5), (17, 33), (65, 41), (96, 37)] {
            let src: Vec<u8> = (0..(w as usize * h as usize))
                .map(|i| ((i * 53 + 11) & 0xFF) as u8)
                .collect();
            for &rot in &[0u16, 90, 180, 270, 450] {
                let (fb_w, _) = preencode_output_dimensions(w, h, rot);
                for &inv in &[false, true] {
                    for &stride in &[0usize, fb_w as usize, (fb_w as usize) + 13] {
                        let actual = preencode_native_gray(&src, w, h, rot, inv, stride);
                        let expected = reference_preencode(&src, w, h, rot, inv, stride);
                        assert_eq!(
                            actual, expected,
                            "mismatch for {w}x{h} rot={rot} inv={inv} stride={stride}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn preencode_handles_empty_or_short_buffers_safely() {
        assert!(preencode_native_gray(&[], 0, 10, 0, false, 0).is_empty());
        assert!(preencode_native_gray(&[], 10, 0, 90, true, 0).is_empty());
        assert!(preencode_native_gray(&[1, 2, 3], 4, 4, 180, false, 0).is_empty());
    }
}
