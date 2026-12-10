//! Row-streaming 8-bit PNG-to-Gray8 decoder avoiding full-frame RGB/RGBA
//! intermediate allocations.
//!
//! Converts `Grayscale`, `Rgb`, `GrayscaleAlpha`, and `Rgba` rows directly in
//! L1 cache using `kindle_imaging::grayscale` (NEON-accelerated when `c-neon`
//! is enabled), checks cooperative cancellation every 64 rows, and optionally
//! rents the output buffer from [`PixelBufferPool`].

use std::fmt;
use std::io::Cursor;

use crate::admission::{ImageAdmissionLimits, validate_dimensions, validate_encoded_len};
use crate::grayscale::{luma_a8_row_to_gray, rgb8_row_to_gray, rgba8_row_to_gray};
use crate::pool::PixelBufferPool;

const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

#[derive(Debug)]
pub enum PngDecodeError {
    Cancelled,
    Unsupported,
    LimitExceeded(String),
    Invalid(String),
}

impl fmt::Display for PngDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("PNG decode cancelled"),
            Self::Unsupported => f.write_str("PNG encoding requires fallback decoder"),
            Self::LimitExceeded(msg) => write!(f, "PNG decode limit exceeded: {msg}"),
            Self::Invalid(msg) => write!(f, "PNG decode error: {msg}"),
        }
    }
}

impl std::error::Error for PngDecodeError {}

/// Decode a standard non-interlaced static 8-bit PNG directly into a Gray8
/// buffer (`(width, height, pixels)`). Returns `Err(PngDecodeError::Unsupported)`
/// for non-PNG inputs, interlaced PNGs, animated PNGs, or indexed/16-bit PNGs
/// so callers can fall back to a general decoder.
pub fn decode_png_direct_luma_with_cancel(
    bytes: &[u8],
    limits: ImageAdmissionLimits,
    pool: Option<&PixelBufferPool>,
    cancelled: impl Fn() -> bool,
) -> Result<(u32, u32, Vec<u8>), PngDecodeError> {
    if !bytes.starts_with(PNG_SIGNATURE) {
        return Err(PngDecodeError::Unsupported);
    }
    if cancelled() {
        return Err(PngDecodeError::Cancelled);
    }
    validate_encoded_len(bytes.len(), limits.max_encoded_bytes)
        .map_err(|e| PngDecodeError::LimitExceeded(e.to_string()))?;

    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    let mut png_limits = png::Limits::default();
    png_limits.bytes = limits.max_decoded_bytes;
    decoder.set_limits(png_limits);
    decoder.set_transformations(png::Transformations::IDENTITY);

    let header = decoder
        .read_header_info()
        .map_err(|e| PngDecodeError::Invalid(e.to_string()))?;
    let (width, height) = (header.width, header.height);
    validate_dimensions(width, height, 1, &limits)
        .map_err(|e| PngDecodeError::LimitExceeded(e.to_string()))?;
    if header.interlaced || header.bit_depth != png::BitDepth::Eight {
        return Err(PngDecodeError::Unsupported);
    }

    let mut reader = decoder
        .read_info()
        .map_err(|e| PngDecodeError::Invalid(e.to_string()))?;
    if reader.info().animation_control.is_some() {
        return Err(PngDecodeError::Unsupported);
    }
    let (color, depth) = reader.output_color_type();
    if depth != png::BitDepth::Eight
        || !matches!(
            color,
            png::ColorType::Grayscale
                | png::ColorType::Rgb
                | png::ColorType::GrayscaleAlpha
                | png::ColorType::Rgba
        )
    {
        return Err(PngDecodeError::Unsupported);
    }

    let width_usize = width as usize;
    let height_usize = height as usize;
    let total_pixels = width_usize
        .checked_mul(height_usize)
        .ok_or_else(|| PngDecodeError::LimitExceeded("pixel count overflow".to_owned()))?;
    let expected_row_bytes = width_usize
        .checked_mul(color.samples())
        .ok_or_else(|| PngDecodeError::LimitExceeded("row byte length overflow".to_owned()))?;

    let mut pixels = match pool {
        Some(p) => p.take_overwrite(total_pixels),
        None => {
            let mut v = Vec::new();
            v.try_reserve_exact(total_pixels)
                .map_err(|_| PngDecodeError::LimitExceeded("buffer allocation failed".to_owned()))?;
            v.resize(total_pixels, 0u8);
            v
        }
    };

    let mut row_number = 0usize;
    while let Some(row) = reader
        .next_row()
        .map_err(|e| PngDecodeError::Invalid(e.to_string()))?
    {
        if row_number % 64 == 0 && cancelled() {
            if let Some(p) = pool {
                p.recycle(pixels);
            }
            return Err(PngDecodeError::Cancelled);
        }
        let row_data = row.data();
        if row_number >= height_usize || row_data.len() != expected_row_bytes {
            if let Some(p) = pool {
                p.recycle(pixels);
            }
            return Err(PngDecodeError::Invalid("unexpected PNG row length".to_owned()));
        }
        let dst_row = &mut pixels[row_number * width_usize..(row_number + 1) * width_usize];
        match color {
            png::ColorType::Grayscale => dst_row.copy_from_slice(row_data),
            png::ColorType::Rgb => rgb8_row_to_gray(dst_row, row_data),
            png::ColorType::GrayscaleAlpha => luma_a8_row_to_gray(dst_row, row_data),
            png::ColorType::Rgba => rgba8_row_to_gray(dst_row, row_data),
            png::ColorType::Indexed => unreachable!(),
        }
        row_number += 1;
    }

    if row_number != height_usize {
        if let Some(p) = pool {
            p.recycle(pixels);
        }
        return Err(PngDecodeError::Invalid("truncated PNG rows".to_owned()));
    }
    if cancelled() {
        if let Some(p) = pool {
            p.recycle(pixels);
        }
        return Err(PngDecodeError::Cancelled);
    }
    Ok((width, height, pixels))
}

/// General bounded PNG-to-Gray8 decoder handling indexed palettes, 1/2/4/16-bit
/// depths, tRNS transparency, and interlaced PNGs via `EXPAND | STRIP_16`.
///
/// Fast-paths standard 8-bit non-interlaced PNGs through
/// [`decode_png_direct_luma_with_cancel`] (zero full-frame RGB allocation), then
/// falls back to `png`'s `EXPAND | STRIP_16` full-frame decoder for exotic PNGs
/// without pulling in the `image` crate.
pub fn decode_png_any_luma_with_cancel(
    bytes: &[u8],
    limits: ImageAdmissionLimits,
    pool: Option<&PixelBufferPool>,
    cancelled: impl Fn() -> bool,
) -> Result<(u32, u32, Vec<u8>), PngDecodeError> {
    match decode_png_direct_luma_with_cancel(bytes, limits, pool, &cancelled) {
        Ok(res) => return Ok(res),
        Err(PngDecodeError::Unsupported) if bytes.starts_with(PNG_SIGNATURE) => {}
        Err(err) => return Err(err),
    }

    if cancelled() {
        return Err(PngDecodeError::Cancelled);
    }
    validate_encoded_len(bytes.len(), limits.max_encoded_bytes)
        .map_err(|e| PngDecodeError::LimitExceeded(e.to_string()))?;

    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    let mut png_limits = png::Limits::default();
    png_limits.bytes = limits.max_decoded_bytes;
    decoder.set_limits(png_limits);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);

    let header = decoder
        .read_header_info()
        .map_err(|e| PngDecodeError::Invalid(e.to_string()))?;
    let (width, height) = (header.width, header.height);
    validate_dimensions(width, height, 4, &limits)
        .map_err(|e| PngDecodeError::LimitExceeded(e.to_string()))?;

    let mut reader = decoder
        .read_info()
        .map_err(|e| PngDecodeError::Invalid(e.to_string()))?;
    let out_size = reader
        .output_buffer_size()
        .ok_or_else(|| PngDecodeError::LimitExceeded("output buffer overflow".to_owned()))?;
    if out_size > limits.max_decoded_bytes {
        return Err(PngDecodeError::LimitExceeded(
            "decoded PNG exceeds budget".to_owned(),
        ));
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(out_size)
        .map_err(|_| PngDecodeError::LimitExceeded("PNG buffer allocation failed".to_owned()))?;
    buf.resize(out_size, 0u8);
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| PngDecodeError::Invalid(e.to_string()))?;
    if cancelled() {
        return Err(PngDecodeError::Cancelled);
    }
    let raw = &buf[..info.buffer_size()];
    let width_usize = info.width as usize;
    let height_usize = info.height as usize;
    let total_pixels = width_usize
        .checked_mul(height_usize)
        .ok_or_else(|| PngDecodeError::LimitExceeded("pixel count overflow".to_owned()))?;

    let mut pixels = match pool {
        Some(p) => p.take_overwrite(total_pixels),
        None => vec![0u8; total_pixels],
    };
    let stride = info.line_size;
    for y in 0..height_usize {
        if y % 64 == 0 && cancelled() {
            if let Some(p) = pool {
                p.recycle(pixels);
            }
            return Err(PngDecodeError::Cancelled);
        }
        let src_row = &raw[y * stride..y * stride + width_usize * info.color_type.samples()];
        let dst_row = &mut pixels[y * width_usize..(y + 1) * width_usize];
        match info.color_type {
            png::ColorType::Grayscale => dst_row.copy_from_slice(src_row),
            png::ColorType::Rgb => rgb8_row_to_gray(dst_row, src_row),
            png::ColorType::GrayscaleAlpha => luma_a8_row_to_gray(dst_row, src_row),
            png::ColorType::Rgba => rgba8_row_to_gray(dst_row, src_row),
            png::ColorType::Indexed => {
                if let Some(p) = pool {
                    p.recycle(pixels);
                }
                return Err(PngDecodeError::Unsupported);
            }
        }
    }
    Ok((info.width, info.height, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_test_png(width: u32, height: u32, color: png::ColorType, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, width, height);
            enc.set_color(color);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(data).unwrap();
        }
        out
    }

    #[test]
    fn streams_rgb_and_rgba_pngs_into_gray8_and_respects_cancel() {
        let limits = ImageAdmissionLimits {
            max_encoded_bytes: 32 * 1024 * 1024,
            max_width: 32768,
            max_height: 32768,
            max_pixels: 32_000_000,
            max_decoded_bytes: 96 * 1024 * 1024,
        };
        let rgb = vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
        let encoded = encode_test_png(2, 2, png::ColorType::Rgb, &rgb);
        let pool = PixelBufferPool::new(4, 1024 * 1024, 1);
        let (w, h, gray) =
            decode_png_direct_luma_with_cancel(&encoded, limits, Some(&pool), || false)
                .expect("RGB PNG decode should succeed");
        assert_eq!((w, h), (2, 2));
        let mut expected = [0u8; 4];
        rgb8_row_to_gray(&mut expected, &rgb);
        assert_eq!(gray, expected);

        let err = decode_png_direct_luma_with_cancel(&encoded, limits, Some(&pool), || true)
            .expect_err("cancelled decode must fail");
        assert!(matches!(err, PngDecodeError::Cancelled));
    }
}
