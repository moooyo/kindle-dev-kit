//! Integer Rec.709 grayscale conversion and white-paper alpha compositing.

use crate::ImagingError;

#[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
unsafe extern "C" {
    fn kindle_neon_rgb8_luma_rec709(out: *mut u8, src: *const u8, count: usize);
    fn kindle_neon_rgba8_luma_rec709_on_white(out: *mut u8, src: *const u8, count: usize);
    fn kindle_neon_lumaa8_on_white(out: *mut u8, src: *const u8, count: usize);
}

const CANCEL_CHUNK: usize = 4096;

/// Integer Rec.709 luma matching Aidoku and BiliComics reader pipelines:
/// `(54 * R + 183 * G + 19 * B + 128) >> 8`.
#[inline]
pub const fn rgb_to_luma(r: u8, g: u8, b: u8) -> u8 {
    ((54 * (r as u32) + 183 * (g as u32) + 19 * (b as u32) + 128) >> 8) as u8
}

/// Composite a straight-alpha grayscale sample onto solid white E-ink paper (`255`).
///
/// Uses the exact division-free identity `t / 255 == (t + 1 + (t >> 8)) >> 8`,
/// which holds for every integer `0 <= t <= 65534` (here `127 <= t <= 65152`).
#[inline]
pub const fn composite_on_white(luma: u8, alpha: u8) -> u8 {
    let a = alpha as u32;
    let inv = 255 - a;
    let t = luma as u32 * a + 255 * inv + 127;
    ((t + 1 + (t >> 8)) >> 8) as u8
}

#[inline]
pub fn rgb8_row_to_gray(dst: &mut [u8], src: &[u8]) {
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        let count = dst.len().min(src.len() / 3);
        if count > 0 {
            // SAFETY: `dst` has at least `count` bytes and `src` has at least `3 * count` bytes.
            unsafe {
                kindle_neon_rgb8_luma_rec709(dst.as_mut_ptr(), src.as_ptr(), count);
            }
        }
        return;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    for (pixel, out) in src.chunks_exact(3).zip(dst.iter_mut()) {
        *out = rgb_to_luma(pixel[0], pixel[1], pixel[2]);
    }
}

#[inline]
pub fn rgba8_row_to_gray(dst: &mut [u8], src: &[u8]) {
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        let count = dst.len().min(src.len() / 4);
        if count > 0 {
            // SAFETY: `dst` has at least `count` bytes and `src` has at least `4 * count` bytes.
            unsafe {
                kindle_neon_rgba8_luma_rec709_on_white(dst.as_mut_ptr(), src.as_ptr(), count);
            }
        }
        return;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    for (pixel, out) in src.chunks_exact(4).zip(dst.iter_mut()) {
        *out = composite_on_white(rgb_to_luma(pixel[0], pixel[1], pixel[2]), pixel[3]);
    }
}

#[inline]
pub fn luma_a8_row_to_gray(dst: &mut [u8], src: &[u8]) {
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        let count = dst.len().min(src.len() / 2);
        if count > 0 {
            // SAFETY: `dst` has at least `count` bytes and `src` has at least `2 * count` bytes.
            unsafe {
                kindle_neon_lumaa8_on_white(dst.as_mut_ptr(), src.as_ptr(), count);
            }
        }
        return;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    for (pixel, out) in src.chunks_exact(2).zip(dst.iter_mut()) {
        *out = composite_on_white(pixel[0], pixel[1]);
    }
}

/// Convert packed RGB8 bytes (`3 * pixel_count`) to Gray8 with periodic
/// cancellation checks.
pub fn rgb8_to_gray_with_cancel<E>(
    src: &[u8],
    pixel_count: usize,
    mut check_cancel: impl FnMut() -> Result<(), E>,
) -> Result<Vec<u8>, Result<ImagingError, E>> {
    if src.len() < pixel_count.saturating_mul(3) {
        return Err(Ok(ImagingError::InvalidBuffer));
    }
    check_cancel().map_err(Err)?;
    let mut out = vec![0u8; pixel_count];
    for (s, d) in src[..pixel_count * 3]
        .chunks(CANCEL_CHUNK * 3)
        .zip(out.chunks_mut(CANCEL_CHUNK))
    {
        check_cancel().map_err(Err)?;
        rgb8_row_to_gray(d, s);
    }
    check_cancel().map_err(Err)?;
    Ok(out)
}

/// Convert packed RGBA8 bytes (`4 * pixel_count`) to white-composited Gray8
/// with periodic cancellation checks.
pub fn rgba8_to_gray_with_cancel<E>(
    src: &[u8],
    pixel_count: usize,
    mut check_cancel: impl FnMut() -> Result<(), E>,
) -> Result<Vec<u8>, Result<ImagingError, E>> {
    if src.len() < pixel_count.saturating_mul(4) {
        return Err(Ok(ImagingError::InvalidBuffer));
    }
    check_cancel().map_err(Err)?;
    let mut out = vec![0u8; pixel_count];
    for (s, d) in src[..pixel_count * 4]
        .chunks(CANCEL_CHUNK * 4)
        .zip(out.chunks_mut(CANCEL_CHUNK))
    {
        check_cancel().map_err(Err)?;
        rgba8_row_to_gray(d, s);
    }
    check_cancel().map_err(Err)?;
    Ok(out)
}

/// Convert packed LumaA8 bytes (`2 * pixel_count`) to white-composited Gray8
/// with periodic cancellation checks.
pub fn luma_a8_to_gray_with_cancel<E>(
    src: &[u8],
    pixel_count: usize,
    mut check_cancel: impl FnMut() -> Result<(), E>,
) -> Result<Vec<u8>, Result<ImagingError, E>> {
    if src.len() < pixel_count.saturating_mul(2) {
        return Err(Ok(ImagingError::InvalidBuffer));
    }
    check_cancel().map_err(Err)?;
    let mut out = vec![0u8; pixel_count];
    for (s, d) in src[..pixel_count * 2]
        .chunks(CANCEL_CHUNK * 2)
        .zip(out.chunks_mut(CANCEL_CHUNK))
    {
        check_cancel().map_err(Err)?;
        luma_a8_row_to_gray(d, s);
    }
    check_cancel().map_err(Err)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luma_and_white_compositing_preserve_bounds_and_neutrals() {
        for v in 0u8..=255 {
            assert_eq!(rgb_to_luma(v, v, v), v);
            assert_eq!(composite_on_white(v, 255), v);
            assert_eq!(composite_on_white(v, 0), 255);
        }
        assert_eq!(composite_on_white(0, 128), 127);
        assert_eq!(rgb_to_luma(255, 0, 0), 54);
        assert_eq!(rgb_to_luma(0, 255, 0), 182);
        assert_eq!(rgb_to_luma(0, 0, 255), 19);

        // Exhaustive 65,536-pair verification of division-free `composite_on_white`.
        for luma in 0u8..=255 {
            for alpha in 0u8..=255 {
                let a = u32::from(alpha);
                let exact = ((u32::from(luma) * a + 255 * (255 - a) + 127) / 255) as u8;
                assert_eq!(composite_on_white(luma, alpha), exact);
            }
        }
    }

    #[test]
    fn row_and_buffer_conversions_support_cancellation() {
        let rgba = [0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 128];
        let gray = rgba8_to_gray_with_cancel::<()>(&rgba, 3, || Ok(())).unwrap();
        assert_eq!(gray, vec![255, 0, 255]);

        // Multi-lane parity check (covers both NEON 8-pixel chunks and scalar tail).
        let n = 37usize;
        let rgb_src: Vec<u8> = (0..n * 3).map(|i| ((i * 53 + 11) & 0xff) as u8).collect();
        let rgba_src: Vec<u8> = (0..n * 4).map(|i| ((i * 71 + 7) & 0xff) as u8).collect();
        let ya_src: Vec<u8> = (0..n * 2).map(|i| ((i * 37 + 19) & 0xff) as u8).collect();

        let rgb_out = rgb8_to_gray_with_cancel::<()>(&rgb_src, n, || Ok(())).unwrap();
        let rgba_out = rgba8_to_gray_with_cancel::<()>(&rgba_src, n, || Ok(())).unwrap();
        let ya_out = luma_a8_to_gray_with_cancel::<()>(&ya_src, n, || Ok(())).unwrap();
        for i in 0..n {
            assert_eq!(rgb_out[i], rgb_to_luma(rgb_src[3 * i], rgb_src[3 * i + 1], rgb_src[3 * i + 2]));
            assert_eq!(
                rgba_out[i],
                composite_on_white(
                    rgb_to_luma(rgba_src[4 * i], rgba_src[4 * i + 1], rgba_src[4 * i + 2]),
                    rgba_src[4 * i + 3]
                )
            );
            assert_eq!(ya_out[i], composite_on_white(ya_src[2 * i], ya_src[2 * i + 1]));
        }

        let cancelled = rgba8_to_gray_with_cancel(&rgba, 3, || Err("stop"));
        assert_eq!(cancelled, Err(Err("stop")));
    }
}
