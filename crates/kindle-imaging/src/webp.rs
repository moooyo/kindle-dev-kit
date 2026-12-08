//! Direct Y-plane (luma) WebP decoding using `image-webp`.
//!
//! For lossy VP8 WebP images (the majority of manga pages and book covers
//! served in WebP), decoding directly via `WebPDecoder::read_luma_image` skips
//! chroma IDCT, chroma intra prediction, chroma loop filtering, and YUV->RGB
//! fancy upsampling while cutting output buffer memory by 3x. Lossless VP8L
//! images decode directly into Rec.709 Gray8 composited over white without an
//! intermediate RGBA->RGB copy.

use std::fmt;
use std::io::Cursor;

use image_webp::WebPDecoder;

use crate::pool::PixelBufferPool;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WebpDecodeError {
    DimensionLimit,
    AllocationLimit,
    Decode(String),
}

impl fmt::Display for WebpDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DimensionLimit => f.write_str("WebP dimensions exceed configured limit"),
            Self::AllocationLimit => f.write_str("WebP decoded buffer exceeds configured limit"),
            Self::Decode(msg) => write!(f, "WebP decode failed: {msg}"),
        }
    }
}

impl std::error::Error for WebpDecodeError {}

/// Decode a WebP image directly into a tightly packed Gray8 buffer
/// `(width, height, pixels)`, compositing any alpha channel over white (`255`).
///
/// Returns `Ok(None)` if `bytes` does not start with a RIFF/WEBP header.
pub fn decode_webp_direct_luma(
    bytes: &[u8],
    max_width: usize,
    max_height: usize,
    max_bytes: usize,
) -> Result<Option<(u32, u32, Vec<u8>)>, WebpDecodeError> {
    decode_webp_direct_luma_pooled(bytes, max_width, max_height, max_bytes, None)
}

/// Decode a WebP image directly into a tightly packed Gray8 buffer
/// `(width, height, pixels)`, optionally renting the output buffer from `pool`
/// via [`PixelBufferPool::take_overwrite`].
pub fn decode_webp_direct_luma_pooled(
    bytes: &[u8],
    max_width: usize,
    max_height: usize,
    max_bytes: usize,
    pool: Option<&PixelBufferPool>,
) -> Result<Option<(u32, u32, Vec<u8>)>, WebpDecodeError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return Ok(None);
    }

    let mut decoder =
        WebPDecoder::new(Cursor::new(bytes)).map_err(|e| WebpDecodeError::Decode(e.to_string()))?;
    let (width, height) = decoder.dimensions();
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || w > max_width || h > max_height {
        return Err(WebpDecodeError::DimensionLimit);
    }
    let pixel_count = w
        .checked_mul(h)
        .ok_or(WebpDecodeError::AllocationLimit)?;
    if pixel_count > max_bytes {
        return Err(WebpDecodeError::AllocationLimit);
    }
    decoder.set_memory_limit(max_bytes.saturating_mul(4).max(16 * 1024 * 1024));

    let mut pixels = match pool {
        Some(p) => p.take_overwrite(pixel_count),
        None => vec![0u8; pixel_count],
    };
    if let Err(e) = decoder.read_luma_image(&mut pixels) {
        if let Some(p) = pool {
            p.recycle(pixels);
        }
        return Err(WebpDecodeError::Decode(e.to_string()));
    }

    Ok(Some((width, height, pixels)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image_webp::{ColorType, WebPEncoder};

    #[test]
    fn non_webp_returns_none() {
        assert_eq!(decode_webp_direct_luma(b"\x89PNG\r\n\x1a\n1234", 1024, 1024, 1 << 20), Ok(None));
    }

    #[test]
    fn lossless_vp8l_roundtrips_to_rec709_luma() {
        let mut encoded = Vec::new();
        let rgb: [u8; 4 * 3] = [
            0, 0, 0,
            255, 255, 255,
            200, 100, 50,
            30, 180, 220,
        ];
        WebPEncoder::new(&mut encoded)
            .encode(&rgb, 2, 2, ColorType::Rgb8)
            .unwrap();
        let (w, h, luma) = decode_webp_direct_luma(&encoded, 16, 16, 1024)
            .unwrap()
            .unwrap();
        assert_eq!((w, h), (2, 2));
        for (px, &y) in rgb.chunks_exact(3).zip(&luma) {
            let expected = ((54u32 * px[0] as u32 + 183u32 * px[1] as u32 + 19u32 * px[2] as u32 + 128) >> 8) as u8;
            assert_eq!(y, expected);
        }

        let pool = PixelBufferPool::new(2, 1024, 1);
        let seed = pool.take_filled(4, 0xCC);
        let ptr = seed.as_ptr();
        pool.recycle(seed);
        let (pw, ph, pluma) = decode_webp_direct_luma_pooled(&encoded, 16, 16, 1024, Some(&pool))
            .unwrap()
            .unwrap();
        assert_eq!((pw, ph), (2, 2));
        assert_eq!(pluma.as_ptr(), ptr);
        assert_eq!(pluma, luma);
    }
}
