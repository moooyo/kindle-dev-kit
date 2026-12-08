//! Fast 8-bit JPEG-to-Gray8 decoding backed by vendored libjpeg-turbo 3.1.0
//! with ARMv7 NEON IDCT on Kindle, optional DCT-domain prescaling, 16-scanline
//! cooperative cancellation, and optional [`PixelBufferPool`] backing.

use std::ffi::{c_int, c_void};
use std::fmt;

use crate::admission::{ImageAdmissionLimits, validate_encoded_len};
use crate::pool::PixelBufferPool;

const STATUS_OK: c_int = 0;
const STATUS_UNSUPPORTED: c_int = 1;
const STATUS_LIMIT: c_int = 2;
const STATUS_CANCELLED: c_int = 3;

unsafe extern "C" {
    fn kindle_turbo_jpeg_decode_gray_scaled(
        src: *const u8,
        src_len: usize,
        max_w: u32,
        max_h: u32,
        max_pixels: u64,
        target_w: u32,
        target_h: u32,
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

enum AllocTarget<'a> {
    Pooled {
        pool: Option<&'a PixelBufferPool>,
        pixels: Vec<u8>,
    },
    IntoVec(&'a mut Vec<u8>),
}

struct AllocState<'a> {
    width: u32,
    height: u32,
    target: AllocTarget<'a>,
}

unsafe extern "C" fn alloc_gray_cb(ctx: *mut c_void, width: u32, height: u32) -> *mut u8 {
    // SAFETY: `ctx` points to `AllocState` owned by `decode_scaled_internal`.
    let state = unsafe { &mut *(ctx as *mut AllocState<'_>) };
    let Some(length) = (width as usize).checked_mul(height as usize) else {
        return std::ptr::null_mut();
    };
    state.width = width;
    state.height = height;
    match &mut state.target {
        AllocTarget::Pooled { pool, pixels } => {
            *pixels = match *pool {
                Some(pool) => pool.take_overwrite(length),
                None => {
                    let mut v = Vec::new();
                    if v.try_reserve_exact(length).is_err() {
                        return std::ptr::null_mut();
                    }
                    v.resize(length, 0u8);
                    v
                }
            };
            pixels.as_mut_ptr()
        }
        AllocTarget::IntoVec(dst) => {
            if dst.len() < length {
                if dst.try_reserve(length - dst.len()).is_err() {
                    return std::ptr::null_mut();
                }
                dst.resize(length, 0u8);
            } else {
                dst.truncate(length);
            }
            dst.as_mut_ptr()
        }
    }
}

unsafe extern "C" fn cancel_cb_trampoline<F: Fn() -> bool>(ctx: *mut c_void) -> c_int {
    // SAFETY: `ctx` points to the caller's `F` closure for the duration of the FFI call.
    let f = unsafe { &*(ctx as *const F) };
    c_int::from(f())
}

fn decode_scaled_internal<'a, F: Fn() -> bool>(
    bytes: &[u8],
    limits: ImageAdmissionLimits,
    target_w: u32,
    target_h: u32,
    reader_luma: bool,
    target: AllocTarget<'a>,
    cancelled: F,
) -> Result<(u32, u32, AllocTarget<'a>), TurboJpegError> {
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
        target,
    };

    // SAFETY: `bytes` is valid for `bytes.len()`, callbacks only touch stack-pinned
    // `alloc_state` and `cancelled`, and `kindle_turbo_jpeg_decode_gray_scaled` does
    // not retain any pointers after returning.
    let status = unsafe {
        kindle_turbo_jpeg_decode_gray_scaled(
            bytes.as_ptr(),
            bytes.len(),
            limits.max_width,
            limits.max_height,
            limits.max_pixels,
            target_w,
            target_h,
            c_int::from(reader_luma),
            alloc_gray_cb,
            (&mut alloc_state as *mut AllocState<'_>).cast(),
            cancel_cb_trampoline::<F>,
            (&cancelled as *const F).cast_mut().cast(),
        )
    };

    let cleanup = |target: AllocTarget<'_>| match target {
        AllocTarget::Pooled {
            pool: Some(p),
            pixels,
        } => p.recycle(pixels),
        AllocTarget::Pooled { pool: None, .. } => {}
        AllocTarget::IntoVec(dst) => dst.clear(),
    };

    match status {
        STATUS_OK => {
            if cancelled() {
                cleanup(alloc_state.target);
                return Err(TurboJpegError::Cancelled);
            }
            Ok((alloc_state.width, alloc_state.height, alloc_state.target))
        }
        STATUS_CANCELLED => {
            cleanup(alloc_state.target);
            Err(TurboJpegError::Cancelled)
        }
        STATUS_LIMIT => {
            cleanup(alloc_state.target);
            Err(TurboJpegError::LimitExceeded(
                "JPEG dimensions or pixel count exceed limits".to_owned(),
            ))
        }
        STATUS_UNSUPPORTED => {
            cleanup(alloc_state.target);
            Err(TurboJpegError::Unsupported)
        }
        _ => {
            cleanup(alloc_state.target);
            Err(TurboJpegError::Invalid("malformed JPEG stream".to_owned()))
        }
    }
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
    decode_jpeg_turbo_gray_scaled(bytes, limits, 0, 0, reader_luma, pool, cancelled)
}

/// Decode an 8-bit JPEG into a Gray8 buffer (`(width, height, pixels)`) with
/// optional DCT-domain prescaling.
///
/// When `target_w > 0 && target_h > 0`, libjpeg-turbo chooses the smallest
/// `scale_num / 8` fraction (`1/8..=8/8`) whose decoded dimensions still cover
/// `(target_w, target_h)` (never upscaling past `8/8`), reducing IDCT work and
/// downstream resize cost while preserving exact admission checks on the header
/// dimensions.
pub fn decode_jpeg_turbo_gray_scaled<F: Fn() -> bool>(
    bytes: &[u8],
    limits: ImageAdmissionLimits,
    target_w: u32,
    target_h: u32,
    reader_luma: bool,
    pool: Option<&PixelBufferPool>,
    cancelled: F,
) -> Result<(u32, u32, Vec<u8>), TurboJpegError> {
    let (w, h, target) = decode_scaled_internal(
        bytes,
        limits,
        target_w,
        target_h,
        reader_luma,
        AllocTarget::Pooled {
            pool,
            pixels: Vec::new(),
        },
        cancelled,
    )?;
    let AllocTarget::Pooled { pixels, .. } = target else {
        unreachable!()
    };
    Ok((w, h, pixels))
}

/// Decode an 8-bit JPEG into a caller-provided reusable `Vec<u8>` with optional
/// DCT-domain prescaling, returning the decoded `(width, height)`.
///
/// Reuses `dst`'s existing allocation and initialized prefix without zeroing
/// when `dst.len() >= width * height`.
pub fn decode_jpeg_turbo_gray_scaled_into<F: Fn() -> bool>(
    bytes: &[u8],
    limits: ImageAdmissionLimits,
    target_w: u32,
    target_h: u32,
    reader_luma: bool,
    dst: &mut Vec<u8>,
    cancelled: F,
) -> Result<(u32, u32), TurboJpegError> {
    let (w, h, _) = decode_scaled_internal(
        bytes,
        limits,
        target_w,
        target_h,
        reader_luma,
        AllocTarget::IntoVec(dst),
        cancelled,
    )?;
    Ok((w, h))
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

    // Valid 64x64 baseline YCbCr 4:2:0 JPEG with four uniform quadrants:
    // top-left=32, top-right=96, bottom-left=176, bottom-right=240.
    const QUADRANTS_64X64_JPEG: &[u8] = &[
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00,
        0x48, 0x00, 0x48, 0x00, 0x00, 0xFF, 0xE1, 0x00, 0x80, 0x45, 0x78, 0x69, 0x66, 0x00, 0x00,
        0x4D, 0x4D, 0x00, 0x2A, 0x00, 0x00, 0x00, 0x08, 0x00, 0x04, 0x01, 0x1A, 0x00, 0x05, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x3E, 0x01, 0x1B, 0x00, 0x05, 0x00, 0x00, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x46, 0x01, 0x28, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00, 0x02, 0x00,
        0x00, 0x87, 0x69, 0x00, 0x04, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x4E, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x48, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x48, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x03, 0xA0, 0x01, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01,
        0x00, 0x00, 0xA0, 0x02, 0x00, 0x04, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x40, 0xA0,
        0x03, 0x00, 0x04, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x00, 0x00,
        0xFF, 0xED, 0x00, 0x38, 0x50, 0x68, 0x6F, 0x74, 0x6F, 0x73, 0x68, 0x6F, 0x70, 0x20, 0x33,
        0x2E, 0x30, 0x00, 0x38, 0x42, 0x49, 0x4D, 0x04, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x38, 0x42, 0x49, 0x4D, 0x04, 0x25, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0xD4, 0x1D, 0x8C,
        0xD9, 0x8F, 0x00, 0xB2, 0x04, 0xE9, 0x80, 0x09, 0x98, 0xEC, 0xF8, 0x42, 0x7E, 0xFF, 0xC0,
        0x00, 0x11, 0x08, 0x00, 0x40, 0x00, 0x40, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03,
        0x11, 0x01, 0xFF, 0xC4, 0x00, 0x1F, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01,
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06,
        0x07, 0x08, 0x09, 0x0A, 0x0B, 0xFF, 0xC4, 0x00, 0xB5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03,
        0x02, 0x04, 0x03, 0x05, 0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7D, 0x01, 0x02, 0x03, 0x00,
        0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14,
        0x32, 0x81, 0x91, 0xA1, 0x08, 0x23, 0x42, 0xB1, 0xC1, 0x15, 0x52, 0xD1, 0xF0, 0x24, 0x33,
        0x62, 0x72, 0x82, 0x09, 0x0A, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x25, 0x26, 0x27, 0x28, 0x29,
        0x2A, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
        0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
        0x69, 0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x83, 0x84, 0x85, 0x86, 0x87,
        0x88, 0x89, 0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4,
        0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA,
        0xC2, 0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7,
        0xD8, 0xD9, 0xDA, 0xE1, 0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF1, 0xF2,
        0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9, 0xFA, 0xFF, 0xC4, 0x00, 0x1F, 0x01, 0x00, 0x03,
        0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0xFF, 0xC4, 0x00, 0xB5,
        0x11, 0x00, 0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01,
        0x02, 0x77, 0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51,
        0x07, 0x61, 0x71, 0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xA1, 0xB1, 0xC1, 0x09,
        0x23, 0x33, 0x52, 0xF0, 0x15, 0x62, 0x72, 0xD1, 0x0A, 0x16, 0x24, 0x34, 0xE1, 0x25, 0xF1,
        0x17, 0x18, 0x19, 0x1A, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A,
        0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59,
        0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78,
        0x79, 0x7A, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x92, 0x93, 0x94, 0x95,
        0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xB2,
        0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xC8,
        0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE2, 0xE3, 0xE4, 0xE5,
        0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9, 0xFA, 0xFF,
        0xDB, 0x00, 0x43, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x02, 0x01, 0x01, 0x02, 0x03,
        0x02, 0x02, 0x02, 0x03, 0x04, 0x03, 0x03, 0x03, 0x03, 0x04, 0x05, 0x04, 0x04, 0x04, 0x04,
        0x04, 0x05, 0x06, 0x05, 0x05, 0x05, 0x05, 0x05, 0x05, 0x06, 0x06, 0x06, 0x06, 0x06, 0x06,
        0x06, 0x06, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x08, 0x08, 0x08, 0x08, 0x08, 0x09, 0x09,
        0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0xFF, 0xDB, 0x00, 0x43, 0x01, 0x01, 0x01,
        0x01, 0x02, 0x02, 0x02, 0x04, 0x02, 0x02, 0x04, 0x09, 0x06, 0x05, 0x06, 0x09, 0x09, 0x09,
        0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09,
        0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09,
        0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09, 0x09,
        0x09, 0x09, 0xFF, 0xDD, 0x00, 0x04, 0x00, 0x04, 0xFF, 0xDA, 0x00, 0x0C, 0x03, 0x01, 0x00,
        0x02, 0x11, 0x03, 0x11, 0x00, 0x3F, 0x00, 0xFE, 0x3F, 0xE8, 0xA2, 0x8A, 0x00, 0x28, 0xA2,
        0x8A, 0x00, 0xFE, 0x80, 0x28, 0xA2, 0x8A, 0x00, 0x28, 0xA2, 0x8A, 0x00, 0xFF, 0xD0, 0xFE,
        0x3F, 0xE8, 0xA2, 0x8A, 0x00, 0x28, 0xA2, 0x8A, 0x00, 0xFE, 0x80, 0x28, 0xA2, 0x8A, 0x00,
        0x28, 0xA2, 0x8A, 0x00, 0xFF, 0xD1, 0xFD, 0x80, 0xA2, 0x8A, 0x28, 0x00, 0xA2, 0x8A, 0x28,
        0x03, 0xFA, 0x00, 0xA2, 0x8A, 0x28, 0x00, 0xA2, 0x8A, 0x28, 0x03, 0xFF, 0xD2, 0xFD, 0x80,
        0xA2, 0x8A, 0x28, 0x00, 0xA2, 0x8A, 0x28, 0x03, 0xFA, 0x00, 0xA2, 0x8A, 0x28, 0x00, 0xA2,
        0x8A, 0x28, 0x03, 0xFF, 0xD9,
    ];

    fn default_limits() -> ImageAdmissionLimits {
        ImageAdmissionLimits {
            max_encoded_bytes: 32 * 1024 * 1024,
            max_width: 32768,
            max_height: 32768,
            max_pixels: 32_000_000,
            max_decoded_bytes: 96 * 1024 * 1024,
        }
    }

    #[test]
    fn turbo_jpeg_decodes_gray_jpeg_and_respects_cancel_and_limits() {
        let limits = default_limits();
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

    #[test]
    fn turbo_jpeg_dct_prescaling_covers_all_scale_fractions_and_preserves_quadrants() {
        let limits = default_limits();
        let pool = PixelBufferPool::new(4, 1024 * 1024, 1);

        let (fw, fh, full_reader) =
            decode_turbo_jpeg_gray_with_cancel(QUADRANTS_64X64_JPEG, limits, true, Some(&pool), || {
                false
            })
            .expect("full 64x64 decode should succeed");
        assert_eq!((fw, fh), (64, 64));
        assert_eq!(full_reader.len(), 64 * 64);

        let full_tl = full_reader[16 * 64 + 16];
        let full_tr = full_reader[16 * 64 + 48];
        let full_bl = full_reader[48 * 64 + 16];
        let full_br = full_reader[48 * 64 + 48];
        assert!(
            full_tl < full_tr && full_tr < full_bl && full_bl < full_br,
            "quadrants should be strictly ordered: ({full_tl}, {full_tr}, {full_bl}, {full_br})"
        );

        for reader_luma in [true, false] {
            for num in 1u32..=8 {
                let target = num * 8;
                let (w, h, px) = decode_jpeg_turbo_gray_scaled(
                    QUADRANTS_64X64_JPEG,
                    limits,
                    target,
                    target,
                    reader_luma,
                    Some(&pool),
                    || false,
                )
                .expect("scaled decode should succeed");
                assert_eq!((w, h), (target, target), "scale {num}/8 dims");
                assert_eq!(px.len(), (target * target) as usize);

                // Verify each quadrant's interior pixel matches full-resolution decode closely.
                let wu = w as usize;
                let q1 = (wu / 4).min(wu - 1);
                let q3 = ((wu * 3) / 4).min(wu - 1);
                assert!(
                    px[q1 * wu + q1].abs_diff(full_tl) <= 2,
                    "TL mismatch at {num}/8: got {} vs full {full_tl}",
                    px[q1 * wu + q1]
                );
                assert!(
                    px[q1 * wu + q3].abs_diff(full_tr) <= 2,
                    "TR mismatch at {num}/8: got {} vs full {full_tr}",
                    px[q1 * wu + q3]
                );
                assert!(
                    px[q3 * wu + q1].abs_diff(full_bl) <= 2,
                    "BL mismatch at {num}/8: got {} vs full {full_bl}",
                    px[q3 * wu + q1]
                );
                assert!(
                    px[q3 * wu + q3].abs_diff(full_br) <= 2,
                    "BR mismatch at {num}/8: got {} vs full {full_br}",
                    px[q3 * wu + q3]
                );

                if reader_luma && num == 8 {
                    assert_eq!(px, full_reader, "8/8 scaled decode must match full decode");
                }
                pool.recycle(px);
            }
        }

        // Request larger than source never upscales beyond 8/8 (64x64).
        let (w, h, px) = decode_jpeg_turbo_gray_scaled(
            QUADRANTS_64X64_JPEG,
            limits,
            128,
            128,
            true,
            None,
            || false,
        )
        .unwrap();
        assert_eq!((w, h), (64, 64));
        assert_eq!(px, full_reader);

        // Asymmetric target picks smallest scale covering BOTH target_w and target_h.
        let (w, h, px) = decode_jpeg_turbo_gray_scaled(
            QUADRANTS_64X64_JPEG,
            limits,
            10,
            30,
            true,
            None,
            || false,
        )
        .unwrap();
        assert_eq!((w, h), (32, 32));
        assert_eq!(px.len(), 32 * 32);
        assert!(px.len() < full_reader.len());

        // `decode_jpeg_turbo_gray_scaled_into` reuses the caller's Vec capacity in-place.
        let mut reusable = vec![0x5Au8; 64 * 64];
        let orig_ptr = reusable.as_ptr();
        let (w1, h1) = decode_jpeg_turbo_gray_scaled_into(
            QUADRANTS_64X64_JPEG,
            limits,
            16,
            16,
            true,
            &mut reusable,
            || false,
        )
        .unwrap();
        assert_eq!((w1, h1), (16, 16));
        assert_eq!(reusable.len(), 16 * 16);
        assert_eq!(reusable.as_ptr(), orig_ptr);

        let (w2, h2) = decode_jpeg_turbo_gray_scaled_into(
            QUADRANTS_64X64_JPEG,
            limits,
            64,
            64,
            true,
            &mut reusable,
            || false,
        )
        .unwrap();
        assert_eq!((w2, h2), (64, 64));
        assert_eq!(reusable.as_ptr(), orig_ptr);
        assert_eq!(reusable, full_reader);
    }
}
