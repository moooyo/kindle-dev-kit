//! Fast 8-bit JPEG-to-Gray8 decoding backed by vendored libjpeg-turbo 3.1.0
//! with ARMv7 NEON IDCT on Kindle, 16-scanline cooperative cancellation, and
//! optional [`PixelBufferPool`] backing.

use std::ffi::{c_int, c_void};
use std::fmt;

use crate::admission::{ImageAdmissionLimits, validate_encoded_len};
use crate::pool::PixelBufferPool;

const STATUS_OK: c_int = 0;
const STATUS_UNSUPPORTED: c_int = 1;
const STATUS_LIMIT: c_int = 2;
const STATUS_CANCELLED: c_int = 3;

unsafe extern "C" {
    fn kindle_turbo_jpeg_decode_gray(
        src: *const u8,
        src_len: usize,
        max_w: u32,
        max_h: u32,
        max_pixels: u64,
        reader_luma: c_int,
        alloc_cb: unsafe extern "C" fn(*mut c_void, u32, u32) -> *mut u8,
        alloc_ctx: *mut c_void,
        cancel_cb: unsafe extern "C" fn(*mut c_void) -> c_int,
        cancel_ctx: *mut c_void,
    ) -> c_int;
}

#[derive(Debug)]
pub enum TurboJpegError {
    Cancelled,
    Unsupported,
    LimitExceeded(String),
    Invalid(String),
}

impl fmt::Display for TurboJpegError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("turbo-jpeg decode cancelled"),
            Self::Unsupported => f.write_str("JPEG encoding requires fallback decoder"),
            Self::LimitExceeded(msg) => write!(f, "turbo-jpeg limit exceeded: {msg}"),
            Self::Invalid(msg) => write!(f, "turbo-jpeg decode error: {msg}"),
        }
    }
}

impl std::error::Error for TurboJpegError {}

struct AllocState<'a> {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    pool: Option<&'a PixelBufferPool>,
}

unsafe extern "C" fn alloc_gray_cb(ctx: *mut c_void, width: u32, height: u32) -> *mut u8 {
    // SAFETY: `ctx` points to `AllocState` owned by `decode_turbo_jpeg_gray_with_cancel`.
    let state = unsafe { &mut *(ctx as *mut AllocState<'_>) };
    let Some(length) = (width as usize).checked_mul(height as usize) else {
        return std::ptr::null_mut();
    };
    state.width = width;
    state.height = height;
    state.pixels = match state.pool {
        Some(pool) => pool.take_zeroed(length),
        None => {
            let mut v = Vec::new();
            if v.try_reserve_exact(length).is_err() {
                return std::ptr::null_mut();
            }
            v.resize(length, 0u8);
            v
        }
    };
    state.pixels.as_mut_ptr()
}

unsafe extern "C" fn cancel_cb_trampoline<F: Fn() -> bool>(ctx: *mut c_void) -> c_int {
    // SAFETY: `ctx` points to the caller's `F` closure for the duration of the FFI call.
    let f = unsafe { &*(ctx as *const F) };
    c_int::from(f())
}

/// Decode an 8-bit JPEG directly into a Gray8 buffer (`(width, height, pixels)`)
/// using vendored libjpeg-turbo 3.1.0.
///
/// When `reader_luma` is `true`, YCbCr JPEGs decode straight to `JCS_GRAYSCALE`
/// (skipping Cb/Cr IDCT, chroma upsampling, YCbCr->RGB, and RGB->luma).
pub fn decode_turbo_jpeg_gray_with_cancel<F: Fn() -> bool>(
    bytes: &[u8],
    limits: ImageAdmissionLimits,
    reader_luma: bool,
    pool: Option<&PixelBufferPool>,
    cancelled: F,
) -> Result<(u32, u32, Vec<u8>), TurboJpegError> {
    if bytes.len() < 2 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return Err(TurboJpegError::Unsupported);
    }
    if cancelled() {
        return Err(TurboJpegError::Cancelled);
    }
    validate_encoded_len(bytes.len(), limits.max_encoded_bytes)
        .map_err(|e| TurboJpegError::LimitExceeded(e.to_string()))?;

    let mut alloc_state = AllocState {
        width: 0,
        height: 0,
        pixels: Vec::new(),
        pool,
    };

    // SAFETY: `bytes` is valid for `bytes.len()`, callbacks only touch stack-pinned
    // `alloc_state` and `cancelled`, and `kindle_turbo_jpeg_decode_gray` does not
    // retain any pointers after returning.
    let status = unsafe {
        kindle_turbo_jpeg_decode_gray(
            bytes.as_ptr(),
            bytes.len(),
            limits.max_width,
            limits.max_height,
            limits.max_pixels,
            c_int::from(reader_luma),
            alloc_gray_cb,
            (&mut alloc_state as *mut AllocState<'_>).cast(),
            cancel_cb_trampoline::<F>,
            (&cancelled as *const F).cast_mut().cast(),
        )
    };

    match status {
        STATUS_OK => {
            if cancelled() {
                if let Some(p) = pool {
                    p.recycle(alloc_state.pixels);
                }
                return Err(TurboJpegError::Cancelled);
            }
            Ok((alloc_state.width, alloc_state.height, alloc_state.pixels))
        }
        STATUS_CANCELLED => {
            if let Some(p) = pool {
                p.recycle(alloc_state.pixels);
            }
            Err(TurboJpegError::Cancelled)
        }
        STATUS_LIMIT => {
            if let Some(p) = pool {
                p.recycle(alloc_state.pixels);
            }
            Err(TurboJpegError::LimitExceeded(
                "JPEG dimensions or pixel count exceed limits".to_owned(),
            ))
        }
        STATUS_UNSUPPORTED => {
            if let Some(p) = pool {
                p.recycle(alloc_state.pixels);
            }
            Err(TurboJpegError::Unsupported)
        }
        _ => {
            if let Some(p) = pool {
                p.recycle(alloc_state.pixels);
            }
            Err(TurboJpegError::Invalid("malformed JPEG stream".to_owned()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Minimal valid 1x1 grayscale baseline JPEG (value ~128).
    const TINY_GRAY_JPEG: &[u8] = &[
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0xFF,
        0xC0, 0x00, 0x0B, 0x08, 0x00, 0x01, 0x00, 0x01, 0x01, 0x01, 0x11, 0x00, 0xFF, 0xC4, 0x00,
        0x14, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0xFF, 0xC4, 0x00, 0x14, 0x10, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xDA, 0x00, 0x08,
        0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0x37, 0xFF, 0xD9,
    ];

    #[test]
    fn turbo_jpeg_decodes_gray_jpeg_and_respects_cancel_and_limits() {
        let limits = ImageAdmissionLimits {
            max_encoded_bytes: 32 * 1024 * 1024,
            max_width: 32768,
            max_height: 32768,
            max_pixels: 32_000_000,
            max_decoded_bytes: 96 * 1024 * 1024,
        };
        let pool = PixelBufferPool::new(4, 1024 * 1024, 1);
        let (w, h, px) =
            decode_turbo_jpeg_gray_with_cancel(TINY_GRAY_JPEG, limits, true, Some(&pool), || false)
                .expect("tiny gray JPEG should decode");
        assert_eq!((w, h), (1, 1));
        assert_eq!(px.len(), 1);

        let err =
            decode_turbo_jpeg_gray_with_cancel(TINY_GRAY_JPEG, limits, true, Some(&pool), || true)
                .expect_err("cancelled decode should fail");
        assert!(matches!(err, TurboJpegError::Cancelled));

        let non_jpeg =
            decode_turbo_jpeg_gray_with_cancel(b"not a jpeg", limits, true, None, || false)
                .expect_err("non-JPEG should return Unsupported");
        assert!(matches!(non_jpeg, TurboJpegError::Unsupported));
    }
}
