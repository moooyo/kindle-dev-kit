//! Integer Rec.709 grayscale conversion and white-paper alpha compositing.

use crate::ImagingError;

const CANCEL_CHUNK: usize = 4096;

/// Integer Rec.709 luma matching Aidoku and BiliComics reader pipelines:
/// `(54 * R + 183 * G + 19 * B + 128) >> 8`.
#[inline]
pub const fn rgb_to_luma(r: u8, g: u8, b: u8) -> u8 {
    ((54 * (r as u32) + 183 * (g as u32) + 19 * (b as u32) + 128) >> 8) as u8
}

/// Composite a straight-alpha grayscale sample onto solid white E-ink paper (`255`).
#[inline]
pub const fn composite_on_white(luma: u8, alpha: u8) -> u8 {
    let a = alpha as u32;
    let inv = 255 - a;
    ((luma as u32 * a + 255 * inv + 127) / 255) as u8
}

#[inline]
pub fn rgb8_row_to_gray(dst: &mut [u8], src: &[u8]) {
    for (pixel, out) in src.chunks_exact(3).zip(dst.iter_mut()) {
        *out = rgb_to_luma(pixel[0], pixel[1], pixel[2]);
    }
}

#[inline]
pub fn rgba8_row_to_gray(dst: &mut [u8], src: &[u8]) {
    for (pixel, out) in src.chunks_exact(4).zip(dst.iter_mut()) {
        *out = composite_on_white(rgb_to_luma(pixel[0], pixel[1], pixel[2]), pixel[3]);
    }
}

#[inline]
pub fn luma_a8_row_to_gray(dst: &mut [u8], src: &[u8]) {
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
    }

    #[test]
    fn row_and_buffer_conversions_support_cancellation() {
        let rgba = [0, 0, 0, 0, 0, 0, 0, 255, 255, 255, 255, 128];
        let gray = rgba8_to_gray_with_cancel::<()>(&rgba, 3, || Ok(())).unwrap();
        assert_eq!(gray, vec![255, 0, 255]);

        let cancelled = rgba8_to_gray_with_cancel(&rgba, 3, || Err("stop"));
        assert_eq!(cancelled, Err(Err("stop")));
    }
}
