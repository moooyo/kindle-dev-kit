//! Zero-dependency Kindle E-ink imaging primitives shared across
//! `aidokuForKindle`, `weread`, and `bilicomics`:
//! - [`grayscale`]: integer Rec.709 RGB/RGBA/LumaA to Gray8 conversion with
//!   white-paper alpha compositing and periodic cancellation checks.
//! - [`resize`]: memory-bounded separable row-by-row `Triangle` and `Lanczos3`
//!   grayscale resizers matching `image` 0.25 sampling without allocating a
//!   full-frame float buffer.
//! - [`triangle_q15`]: fast exact-sum Q15 fixed-point separable Triangle
//!   grayscale resizer with optional crop and row-fused L1-cache streaming.
//! - [`spatial_dither`]: versioned 16-level E-ink quantization (`Off`,
//!   `Bayer8`, serpentine Q8 `FloydSteinberg`) plus ARMv7 NEON-vectorizable
//!   16-lane row quantization.

pub mod admission;
pub mod blend;
pub mod compositor;
pub mod decode_scheduler;
pub mod fit;
pub mod grayscale;
pub mod integrity;
#[cfg(feature = "jpeg-luma")]
pub mod jpeg;
pub mod manga;
mod parallel;
#[cfg(feature = "png-luma")]
pub mod png_luma;
pub mod pool;
pub mod preencode;
pub mod qr;
pub mod resize;
pub mod spatial_dither;
pub mod triangle_q15;
#[cfg(feature = "turbo-jpeg")]
pub mod turbo_jpeg;
#[cfg(feature = "webp-luma")]
pub mod webp;

use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImagingError {
    Cancelled,
    DimensionOverflow,
    InvalidBuffer,
}

impl fmt::Display for ImagingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Cancelled => "imaging operation cancelled",
            Self::DimensionOverflow => "image dimensions overflow addressable buffer size",
            Self::InvalidBuffer => "image buffer length does not match declared dimensions",
        })
    }
}

impl std::error::Error for ImagingError {}

pub use admission::{
    ImageAdmissionError, ImageAdmissionLimits, validate_dimensions, validate_encoded_len,
};
pub use blend::{blend_gray8_pixel, blend_gray8_slice};
pub use compositor::{
    ComposedGrayImage, DoubleSpreadComposer, SpreadOrder, VerticalStripCompositor,
};
pub use fit::{FitMode, FitOptions, FitPlan, RectU32, plan_image_fit, plan_reader_fit};
pub use grayscale::{
    composite_on_white, find_first_below, find_last_below, gray8_to_rgb8, gray8_to_rgb8_into,
    gray8_to_rgb8_pooled, luma_a8_row_to_gray, luma_a8_to_gray_with_cancel,
    luma_a8_to_gray_with_cancel_pooled, rgb_to_luma, rgb_to_luma_exact, rgb8_row_to_gray,
    rgb8_row_to_gray_exact, rgb8_to_gray_with_cancel, rgb8_to_gray_with_cancel_pooled,
    rgba8_row_to_gray, rgba8_to_gray_with_cancel, rgba8_to_gray_with_cancel_pooled,
};
#[cfg(feature = "jpeg-luma")]
pub use jpeg::{JpegDecodeError, decode_jpeg_direct_luma, decode_jpeg_direct_luma_pooled};
#[cfg(feature = "png-luma")]
pub use png_luma::{
    PngDecodeError, decode_png_any_luma_with_cancel, decode_png_direct_luma_with_cancel,
};
pub use integrity::{probe_dimensions_fast, probe_image_dimensions_file};
#[cfg(feature = "turbo-jpeg")]
pub use turbo_jpeg::{
    TurboJpegError, decode_jpeg_turbo_gray_scaled, decode_jpeg_turbo_gray_scaled_into,
    decode_turbo_jpeg_gray_with_cancel,
};
#[cfg(feature = "webp-luma")]
pub use webp::{WebpDecodeError, decode_webp_direct_luma, decode_webp_direct_luma_pooled};
pub use manga::{
    apply_contrast_lut_inplace, apply_lut_inplace, apply_unsharp_mask_gray8, build_contrast_lut,
    build_linear_contrast_lut, detect_content_crop_box, detect_content_crop_box_bounded,
    detect_manga_panels,
};
pub use pool::PixelBufferPool;
pub use preencode::{
    normalize_rotation_deg, preencode_native_gray, preencode_output_dimensions,
};
pub use qr::render_qr_matrix_gray8;
pub use resize::{ResizeFilter, resize_gray, resize_gray_with_cancel};
pub use spatial_dither::{
    BAYER4_BINARY_THRESHOLDS, BAYER4_TONE_TABLES, BAYER8_TABLES, BAYER8_THRESHOLDS,
    BLUE_NOISE16_RANKS, BLUE_NOISE16_THRESHOLDS, OFF_TABLE, SpatialDither, apply_spatial_dither,
    apply_spatial_dither_with_cancel, bayer4_threshold_gray8, bayer4_threshold_gray8_custom,
    bayer4_threshold_rgb8, bayer4_threshold_rgb8_custom, quantize_row_with_thresholds,
};
pub use triangle_q15::{
    SourceRect, resize_gray_triangle_q15, resize_gray_triangle_q15_fused,
    resize_gray_triangle_q15_fused_into_canvas, resize_gray_triangle_q15_fused_parallel,
    resize_gray_triangle_q15_into_with_cancel, resize_gray_triangle_q15_pooled,
    using_c_neon_kernels,
};
