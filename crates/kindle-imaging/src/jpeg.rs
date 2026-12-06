//! Direct Y-plane (luma) JPEG decoding using `zune-jpeg`.
//!
//! For single-channel grayscale and 3-channel YCbCr JPEGs (99%+ of book covers
//! and manga/illustration JPEGs), decoding directly to `ColorSpace::Luma` skips
//! chroma upsampling, YCbCr->RGB expansion, and RGB->Gray conversion while
//! cutting peak pixel buffer memory by 3x. Non-YCbCr JPEGs (RGB/CMYK/YCCK)
//! return `Ok(None)` so callers can fall back to their full color decoder.

use std::fmt;
use std::io::Cursor;

use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JpegDecodeError {
    DimensionLimit,
    AllocationLimit,
    Decode(String),
}

impl fmt::Display for JpegDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DimensionLimit => f.write_str("JPEG dimensions exceed configured limit"),
            Self::AllocationLimit => f.write_str("JPEG decoded buffer exceeds configured limit"),
            Self::Decode(msg) => write!(f, "JPEG decode failed: {msg}"),
        }
    }
}

impl std::error::Error for JpegDecodeError {}

/// Decode a YCbCr or single-channel Luma JPEG directly into a tightly packed
/// Gray8 buffer `(width, height, pixels)`.
///
/// Returns `Ok(None)` if the input is not a JPEG or uses a non-YCbCr/Luma
/// input colorspace (such as RGB, CMYK, or YCCK) so the caller can fall back
/// to a general color decoder.
pub fn decode_jpeg_direct_luma(
    bytes: &[u8],
    max_width: usize,
    max_height: usize,
    max_bytes: usize,
) -> Result<Option<(u32, u32, Vec<u8>)>, JpegDecodeError> {
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return Ok(None);
    }
    let opts = DecoderOptions::default()
        .set_max_width(max_width)
        .set_max_height(max_height)
        .jpeg_set_out_colorspace(ColorSpace::Luma);
    let mut decoder = JpegDecoder::new_with_options(Cursor::new(bytes), opts);
    decoder
        .decode_headers()
        .map_err(|e| JpegDecodeError::Decode(e.to_string()))?;

    if !matches!(
        decoder.input_colorspace(),
        Some(ColorSpace::Luma | ColorSpace::YCbCr)
    ) {
        return Ok(None);
    }
    let Some((width, height)) = decoder.dimensions() else {
        return Err(JpegDecodeError::Decode("missing JPEG dimensions".into()));
    };
    if width == 0 || height == 0 || width > max_width || height > max_height {
        return Err(JpegDecodeError::DimensionLimit);
    }
    let Some(expected_len) = width.checked_mul(height) else {
        return Err(JpegDecodeError::AllocationLimit);
    };
    if expected_len > max_bytes {
        return Err(JpegDecodeError::AllocationLimit);
    }
    let Some(buf_len) = decoder.output_buffer_size() else {
        return Err(JpegDecodeError::AllocationLimit);
    };
    if buf_len != expected_len || buf_len > max_bytes {
        return Err(JpegDecodeError::AllocationLimit);
    }

    let mut pixels = vec![0u8; expected_len];
    decoder
        .decode_into(&mut pixels)
        .map_err(|e| JpegDecodeError::Decode(e.to_string()))?;
    if decoder.output_colorspace() != Some(ColorSpace::Luma) {
        return Ok(None);
    }
    Ok(Some((width as u32, height as u32, pixels)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_jpeg_returns_none() {
        assert_eq!(
            decode_jpeg_direct_luma(b"\x89PNG\r\n\x1a\n", 4096, 4096, 16 * 1024 * 1024).unwrap(),
            None
        );
    }
}
