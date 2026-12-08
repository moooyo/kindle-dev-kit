//! Integer Rec.709 grayscale conversion and white-paper alpha compositing.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::ImagingError;
use crate::parallel::{run_stripes, stripe_workers};
use crate::pool::PixelBufferPool;

#[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
unsafe extern "C" {
    fn kindle_neon_rgb8_luma_rec709(out: *mut u8, src: *const u8, count: usize);
    fn kindle_neon_rgba8_luma_rec709_on_white(out: *mut u8, src: *const u8, count: usize);
    fn kindle_neon_lumaa8_on_white(out: *mut u8, src: *const u8, count: usize);
    fn kindle_neon_rgb8_luma_exact(out: *mut u8, src: *const u8, count: usize);
    fn kindle_neon_gray8_to_rgb8(out: *mut u8, src: *const u8, count: usize);
    fn kindle_neon_find_first_below(row: *const u8, len: usize, threshold: u8) -> usize;
    fn kindle_neon_find_last_below(row: *const u8, len: usize, threshold: u8) -> usize;
}

const CANCEL_CHUNK: usize = 4096;

/// Integer Rec.709 luma matching Aidoku and BiliComics reader pipelines:
/// `(54 * R + 183 * G + 19 * B + 128) >> 8`.
#[inline]
pub const fn rgb_to_luma(r: u8, g: u8, b: u8) -> u8 {
    ((54 * (r as u32) + 183 * (g as u32) + 19 * (b as u32) + 128) >> 8) as u8
}

/// Exact `image` 0.25 Rec.709 luma: `(2126 * R + 7152 * G + 722 * B) / 10000`.
#[inline]
pub const fn rgb_to_luma_exact(r: u8, g: u8, b: u8) -> u8 {
    ((2126 * (r as u32) + 7152 * (g as u32) + 722 * (b as u32)) / 10000) as u8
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

fn convert_packed_with_cancel<const BPP: usize, E>(
    src: &[u8],
    pixel_count: usize,
    pool: Option<&PixelBufferPool>,
    mut check_cancel: impl FnMut() -> Result<(), E>,
    convert_chunk: fn(&mut [u8], &[u8]),
) -> Result<Vec<u8>, Result<ImagingError, E>> {
    let needed = pixel_count
        .checked_mul(BPP)
        .ok_or(Ok(ImagingError::DimensionOverflow))?;
    if src.len() < needed {
        return Err(Ok(ImagingError::InvalidBuffer));
    }
    check_cancel().map_err(Err)?;
    let mut out = match pool {
        Some(p) => p.take_overwrite(pixel_count),
        None => vec![0u8; pixel_count],
    };
    let src_active = &src[..needed];
    let chunks_total = pixel_count.div_ceil(CANCEL_CHUNK);
    let workers = stripe_workers(pixel_count, chunks_total);
    if workers <= 1 {
        for (s, d) in src_active
            .chunks(CANCEL_CHUNK * BPP)
            .zip(out.chunks_mut(CANCEL_CHUNK))
        {
            if let Err(err) = check_cancel() {
                if let Some(p) = pool {
                    p.recycle(out);
                }
                return Err(Err(err));
            }
            convert_chunk(d, s);
        }
        if let Err(err) = check_cancel() {
            if let Some(p) = pool {
                p.recycle(out);
            }
            return Err(Err(err));
        }
        return Ok(out);
    }

    // Align stripe boundaries to `CANCEL_CHUNK` pixels.
    let stripe_pixels = (pixel_count.div_ceil(workers)).div_ceil(CANCEL_CHUNK) * CANCEL_CHUNK;
    let cancelled = AtomicBool::new(false);
    let mut first_err: Option<E> = None;

    {
        let mut rem_src = src_active;
        let mut rem_out = out.as_mut_slice();
        let take0 = stripe_pixels.min(rem_out.len());
        let (s0, rest_s) = rem_src.split_at(take0 * BPP);
        let (d0, rest_d) = rem_out.split_at_mut(take0);
        rem_src = rest_s;
        rem_out = rest_d;

        let mut worker_stripes: Vec<(&[u8], &mut [u8])> = Vec::with_capacity(workers - 1);
        while !rem_out.is_empty() {
            let take = stripe_pixels.min(rem_out.len());
            let (si, next_s) = rem_src.split_at(take * BPP);
            let (di, next_d) = rem_out.split_at_mut(take);
            rem_src = next_s;
            rem_out = next_d;
            worker_stripes.push((si, di));
        }

        let cancel_flag = &cancelled;
        run_stripes(
            &mut worker_stripes,
            || {
                for (s, d) in s0
                    .chunks(CANCEL_CHUNK * BPP)
                    .zip(d0.chunks_mut(CANCEL_CHUNK))
                {
                    if let Err(err) = check_cancel() {
                        cancelled.store(true, Ordering::Relaxed);
                        first_err = Some(err);
                        break;
                    }
                    convert_chunk(d, s);
                }
            },
            |_, (si, di)| {
                for (s, d) in si
                    .chunks(CANCEL_CHUNK * BPP)
                    .zip(di.chunks_mut(CANCEL_CHUNK))
                {
                    if cancel_flag.load(Ordering::Relaxed) {
                        return;
                    }
                    convert_chunk(d, s);
                }
            },
        );
    }

    if let Some(err) = first_err {
        if let Some(p) = pool {
            p.recycle(out);
        }
        return Err(Err(err));
    }
    if let Err(err) = check_cancel() {
        if let Some(p) = pool {
            p.recycle(out);
        }
        return Err(Err(err));
    }
    Ok(out)
}

/// Convert packed RGB8 bytes (`3 * pixel_count`) to Gray8 with periodic
/// cancellation checks.
pub fn rgb8_to_gray_with_cancel<E>(
    src: &[u8],
    pixel_count: usize,
    check_cancel: impl FnMut() -> Result<(), E>,
) -> Result<Vec<u8>, Result<ImagingError, E>> {
    convert_packed_with_cancel::<3, E>(src, pixel_count, None, check_cancel, rgb8_row_to_gray)
}

/// Convert packed RGB8 bytes (`3 * pixel_count`) to Gray8, renting the output
/// buffer from `pool` via [`PixelBufferPool::take_overwrite`].
pub fn rgb8_to_gray_with_cancel_pooled<E>(
    src: &[u8],
    pixel_count: usize,
    pool: Option<&PixelBufferPool>,
    check_cancel: impl FnMut() -> Result<(), E>,
) -> Result<Vec<u8>, Result<ImagingError, E>> {
    convert_packed_with_cancel::<3, E>(src, pixel_count, pool, check_cancel, rgb8_row_to_gray)
}

/// Convert packed RGBA8 bytes (`4 * pixel_count`) to white-composited Gray8
/// with periodic cancellation checks.
pub fn rgba8_to_gray_with_cancel<E>(
    src: &[u8],
    pixel_count: usize,
    check_cancel: impl FnMut() -> Result<(), E>,
) -> Result<Vec<u8>, Result<ImagingError, E>> {
    convert_packed_with_cancel::<4, E>(src, pixel_count, None, check_cancel, rgba8_row_to_gray)
}

/// Convert packed RGBA8 bytes (`4 * pixel_count`) to white-composited Gray8,
/// renting the output buffer from `pool` via [`PixelBufferPool::take_overwrite`].
pub fn rgba8_to_gray_with_cancel_pooled<E>(
    src: &[u8],
    pixel_count: usize,
    pool: Option<&PixelBufferPool>,
    check_cancel: impl FnMut() -> Result<(), E>,
) -> Result<Vec<u8>, Result<ImagingError, E>> {
    convert_packed_with_cancel::<4, E>(src, pixel_count, pool, check_cancel, rgba8_row_to_gray)
}

/// Convert packed LumaA8 bytes (`2 * pixel_count`) to white-composited Gray8
/// with periodic cancellation checks.
pub fn luma_a8_to_gray_with_cancel<E>(
    src: &[u8],
    pixel_count: usize,
    check_cancel: impl FnMut() -> Result<(), E>,
) -> Result<Vec<u8>, Result<ImagingError, E>> {
    convert_packed_with_cancel::<2, E>(src, pixel_count, None, check_cancel, luma_a8_row_to_gray)
}

/// Convert packed LumaA8 bytes (`2 * pixel_count`) to white-composited Gray8,
/// renting the output buffer from `pool` via [`PixelBufferPool::take_overwrite`].
pub fn luma_a8_to_gray_with_cancel_pooled<E>(
    src: &[u8],
    pixel_count: usize,
    pool: Option<&PixelBufferPool>,
    check_cancel: impl FnMut() -> Result<(), E>,
) -> Result<Vec<u8>, Result<ImagingError, E>> {
    convert_packed_with_cancel::<2, E>(src, pixel_count, pool, check_cancel, luma_a8_row_to_gray)
}

/// Convert packed RGB8 pixels to Gray8 using the exact `image` 0.25 formula
/// `(2126 * R + 7152 * G + 722 * B) / 10000` (NEON-accelerated under `c-neon`).
#[inline]
pub fn rgb8_row_to_gray_exact(dst: &mut [u8], src: &[u8]) {
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        let count = dst.len().min(src.len() / 3);
        if count > 0 {
            // SAFETY: `dst` has at least `count` bytes and `src` has at least `3 * count` bytes.
            unsafe {
                kindle_neon_rgb8_luma_exact(dst.as_mut_ptr(), src.as_ptr(), count);
            }
        }
        return;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    for (pixel, out) in src.chunks_exact(3).zip(dst.iter_mut()) {
        *out = rgb_to_luma_exact(pixel[0], pixel[1], pixel[2]);
    }
}

/// Expand Gray8 samples into packed RGB8 (`3 * count` bytes, NEON-accelerated
/// under `c-neon`). Processes `min(src.len(), dst.len() / 3)` pixels.
#[inline]
pub fn gray8_to_rgb8_into(dst: &mut [u8], src: &[u8]) {
    let count = src.len().min(dst.len() / 3);
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        if count > 0 {
            // SAFETY: `dst` has at least `3 * count` bytes and `src` has at least `count` bytes.
            unsafe {
                kindle_neon_gray8_to_rgb8(dst.as_mut_ptr(), src.as_ptr(), count);
            }
        }
        return;
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    for (&v, out) in src[..count].iter().zip(dst.chunks_exact_mut(3)) {
        out[0] = v;
        out[1] = v;
        out[2] = v;
    }
}

/// Allocate and expand a Gray8 buffer into packed RGB8 (`3 * src.len()` bytes).
pub fn gray8_to_rgb8(src: &[u8]) -> Vec<u8> {
    gray8_to_rgb8_pooled(src, None)
}

/// Expand a Gray8 buffer into packed RGB8 (`3 * src.len()` bytes), optionally
/// renting the output buffer from `pool` via [`PixelBufferPool::take_overwrite`].
pub fn gray8_to_rgb8_pooled(src: &[u8], pool: Option<&PixelBufferPool>) -> Vec<u8> {
    let total = src
        .len()
        .checked_mul(3)
        .expect("gray8_to_rgb8 output length overflow");
    let mut out = match pool {
        Some(p) => p.take_overwrite(total),
        None => vec![0u8; total],
    };
    gray8_to_rgb8_into(&mut out, src);
    out
}

/// Return the first index in `0..row.len()` where `row[i] < threshold`, or
/// `row.len()` if no sample is strictly below `threshold`.
#[inline]
pub fn find_first_below(row: &[u8], threshold: u8) -> usize {
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        // SAFETY: `row` is valid for `row.len()` readable bytes.
        return unsafe { kindle_neon_find_first_below(row.as_ptr(), row.len(), threshold) };
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    row.iter()
        .position(|&v| v < threshold)
        .unwrap_or(row.len())
}

/// Return the last index in `0..row.len()` where `row[i] < threshold`, or
/// `row.len()` if no sample is strictly below `threshold`.
#[inline]
pub fn find_last_below(row: &[u8], threshold: u8) -> usize {
    #[cfg(any(feature = "c-neon", feature = "c-neon-extern"))]
    {
        // SAFETY: `row` is valid for `row.len()` readable bytes.
        return unsafe { kindle_neon_find_last_below(row.as_ptr(), row.len(), threshold) };
    }
    #[cfg(not(any(feature = "c-neon", feature = "c-neon-extern")))]
    row.iter()
        .rposition(|&v| v < threshold)
        .unwrap_or(row.len())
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

    #[test]
    fn exact_luma_gray8_expansion_and_below_scans_match_scalar() {
        let n = 45usize;
        let rgb_src: Vec<u8> = (0..n * 3).map(|i| ((i * 67 + 23) & 0xff) as u8).collect();
        let mut exact_out = vec![0u8; n];
        rgb8_row_to_gray_exact(&mut exact_out, &rgb_src);
        for i in 0..n {
            assert_eq!(
                exact_out[i],
                rgb_to_luma_exact(rgb_src[3 * i], rgb_src[3 * i + 1], rgb_src[3 * i + 2])
            );
        }

        let gray: Vec<u8> = (0..n).map(|i| ((i * 19 + 5) & 0xff) as u8).collect();
        let rgb = gray8_to_rgb8(&gray);
        assert_eq!(rgb.len(), n * 3);
        for (i, &g) in gray.iter().enumerate() {
            assert_eq!(&rgb[3 * i..3 * i + 3], &[g, g, g]);
        }

        let mut row = vec![240u8; 53];
        assert_eq!(find_first_below(&row, 200), 53);
        assert_eq!(find_last_below(&row, 200), 53);
        assert_eq!(find_first_below(&[], 200), 0);
        assert_eq!(find_last_below(&[], 200), 0);

        row[17] = 199;
        row[39] = 120;
        assert_eq!(find_first_below(&row, 200), 17);
        assert_eq!(find_last_below(&row, 200), 39);
        assert_eq!(find_first_below(&row, 150), 39);
        assert_eq!(find_last_below(&row, 150), 39);

        // Pooled overwrite reuse for rgb8_to_gray and gray8_to_rgb8.
        let pool = PixelBufferPool::new(4, 1024 * 1024, 1);
        let seed = pool.take_filled(n, 0xCC);
        let ptr = seed.as_ptr();
        pool.recycle(seed);
        let pooled_gray =
            rgb8_to_gray_with_cancel_pooled::<()>(&rgb_src, n, Some(&pool), || Ok(())).unwrap();
        assert_eq!(pooled_gray.as_ptr(), ptr);
        assert_eq!(
            pooled_gray,
            rgb8_to_gray_with_cancel::<()>(&rgb_src, n, || Ok(())).unwrap()
        );

        let seed_rgb = pool.take_filled(n * 3, 0xAA);
        let rgb_ptr = seed_rgb.as_ptr();
        pool.recycle(seed_rgb);
        let pooled_rgb = gray8_to_rgb8_pooled(&gray, Some(&pool));
        assert_eq!(pooled_rgb.as_ptr(), rgb_ptr);
        assert_eq!(pooled_rgb, rgb);
    }
}
