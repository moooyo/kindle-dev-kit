//! Zero-dependency scalar admission checks for image decoding.
//!
//! Validates encoded byte lengths, non-zero dimensions, edge and pixel caps,
//! and overflow-checked decoded buffer sizes before handing untrusted image
//! payloads to a codec.

use std::fmt;

/// Caller-supplied numeric decode limits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImageAdmissionLimits {
    pub max_encoded_bytes: usize,
    pub max_width: u32,
    pub max_height: u32,
    pub max_pixels: u64,
    pub max_decoded_bytes: usize,
}

/// Scalar validation errors returned before image decoding begins.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageAdmissionError {
    EmptyEncodedData,
    EncodedTooLarge { actual: usize, limit: usize },
    ZeroDimension { width: u32, height: u32 },
    DimensionTooLarge {
        width: u32,
        height: u32,
        max_width: u32,
        max_height: u32,
    },
    PixelCountTooLarge { pixels: u64, limit: u64 },
    InvalidBytesPerPixel,
    DecodedSizeOverflow,
    DecodedBytesTooLarge { actual: usize, limit: usize },
}

impl fmt::Display for ImageAdmissionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::EmptyEncodedData => f.write_str("encoded image payload is empty"),
            Self::EncodedTooLarge { actual, limit } => {
                write!(f, "encoded image size {actual} exceeds limit {limit}")
            }
            Self::ZeroDimension { width, height } => {
                write!(f, "image dimensions {width}x{height} must be non-zero")
            }
            Self::DimensionTooLarge {
                width,
                height,
                max_width,
                max_height,
            } => write!(
                f,
                "image dimensions {width}x{height} exceed {max_width}x{max_height}"
            ),
            Self::PixelCountTooLarge { pixels, limit } => {
                write!(f, "image pixel count {pixels} exceeds limit {limit}")
            }
            Self::InvalidBytesPerPixel => f.write_str("bytes per pixel must be non-zero"),
            Self::DecodedSizeOverflow => f.write_str("decoded image byte size overflows usize"),
            Self::DecodedBytesTooLarge { actual, limit } => {
                write!(f, "decoded image size {actual} bytes exceeds limit {limit}")
            }
        }
    }
}

impl std::error::Error for ImageAdmissionError {}

/// Verify that an encoded image payload is non-empty and within `max_encoded_bytes`.
pub const fn validate_encoded_len(
    len: usize,
    max_encoded_bytes: usize,
) -> Result<(), ImageAdmissionError> {
    if len == 0 {
        return Err(ImageAdmissionError::EmptyEncodedData);
    }
    if len > max_encoded_bytes {
        return Err(ImageAdmissionError::EncodedTooLarge {
            actual: len,
            limit: max_encoded_bytes,
        });
    }
    Ok(())
}

/// Verify image dimensions and return the overflow-checked decoded byte size
/// (`width * height * bytes_per_pixel`).
pub fn validate_dimensions(
    width: u32,
    height: u32,
    bytes_per_pixel: usize,
    limits: &ImageAdmissionLimits,
) -> Result<usize, ImageAdmissionError> {
    if width == 0 || height == 0 {
        return Err(ImageAdmissionError::ZeroDimension { width, height });
    }
    if width > limits.max_width || height > limits.max_height {
        return Err(ImageAdmissionError::DimensionTooLarge {
            width,
            height,
            max_width: limits.max_width,
            max_height: limits.max_height,
        });
    }
    let pixels = u64::from(width) * u64::from(height);
    if pixels > limits.max_pixels {
        return Err(ImageAdmissionError::PixelCountTooLarge {
            pixels,
            limit: limits.max_pixels,
        });
    }
    if bytes_per_pixel == 0 {
        return Err(ImageAdmissionError::InvalidBytesPerPixel);
    }
    let pixels_usize =
        usize::try_from(pixels).map_err(|_| ImageAdmissionError::DecodedSizeOverflow)?;
    let decoded_bytes = pixels_usize
        .checked_mul(bytes_per_pixel)
        .ok_or(ImageAdmissionError::DecodedSizeOverflow)?;
    if decoded_bytes > limits.max_decoded_bytes {
        return Err(ImageAdmissionError::DecodedBytesTooLarge {
            actual: decoded_bytes,
            limit: limits.max_decoded_bytes,
        });
    }
    Ok(decoded_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: ImageAdmissionLimits = ImageAdmissionLimits {
        max_encoded_bytes: 8 * 1024 * 1024,
        max_width: 8192,
        max_height: 8192,
        max_pixels: 16_000_000,
        max_decoded_bytes: 32 * 1024 * 1024,
    };

    #[test]
    fn validates_encoded_lengths_and_dimensions() {
        assert_eq!(validate_encoded_len(0, LIMITS.max_encoded_bytes), Err(ImageAdmissionError::EmptyEncodedData));
        assert_eq!(validate_encoded_len(1024, LIMITS.max_encoded_bytes), Ok(()));
        assert_eq!(
            validate_encoded_len(LIMITS.max_encoded_bytes + 1, LIMITS.max_encoded_bytes),
            Err(ImageAdmissionError::EncodedTooLarge {
                actual: LIMITS.max_encoded_bytes + 1,
                limit: LIMITS.max_encoded_bytes,
            })
        );

        assert_eq!(validate_dimensions(1860, 2480, 1, &LIMITS), Ok(4_612_800));
        assert_eq!(
            validate_dimensions(0, 100, 4, &LIMITS),
            Err(ImageAdmissionError::ZeroDimension { width: 0, height: 100 })
        );
        assert_eq!(
            validate_dimensions(9000, 100, 1, &LIMITS),
            Err(ImageAdmissionError::DimensionTooLarge {
                width: 9000,
                height: 100,
                max_width: 8192,
                max_height: 8192,
            })
        );
        assert_eq!(
            validate_dimensions(5000, 4000, 1, &LIMITS),
            Err(ImageAdmissionError::PixelCountTooLarge {
                pixels: 20_000_000,
                limit: 16_000_000,
            })
        );
        assert_eq!(
            validate_dimensions(4000, 3000, 4, &LIMITS),
            Err(ImageAdmissionError::DecodedBytesTooLarge {
                actual: 48_000_000,
                limit: 32 * 1024 * 1024,
            })
        );
    }
}
