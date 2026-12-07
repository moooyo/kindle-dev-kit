//! Immutable worker-prepared reader pixel storage for constant-size UI and
//! direct Kindle framebuffer attachment.
//!
//! On Kindle production runs with content-only direct Gray8 presentation,
//! primary reader frames remain as their finalized 1-byte `Arc<Vec<u8>>` luma
//! buffer (zero RGB8 expansion on the worker and zero Slint compositing on the
//! UI thread), lazily materializing an opaque `SharedPixelBuffer<Rgb8Pixel>`
//! via `kindle_imaging::gray8_to_rgb8_into` (ARMv7 NEON `vst3q_u8` when
//! `kindle-imaging/c-neon` is enabled) only if an overlay or menu needs Slint
//! to composite over the page.

use std::fmt;
use std::sync::{Arc, OnceLock};

use kindle_imaging::{PixelBufferPool, gray8_to_rgb8_into};
use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

/// Default upper bound for viewport pixel count (16 megapixels).
pub const DEFAULT_MAX_VIEWPORT_PIXELS: u64 = 16_000_000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PreparedPixelsError {
    InvalidDimensions { width: u32, height: u32 },
    LengthMismatch { expected: usize, actual: usize },
}

impl fmt::Display for PreparedPixelsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::InvalidDimensions { width, height } => {
                write!(f, "invalid prepared pixel dimensions {width}x{height}")
            }
            Self::LengthMismatch { expected, actual } => write!(
                f,
                "prepared grayscale length {actual} does not match expected {expected}"
            ),
        }
    }
}

impl std::error::Error for PreparedPixelsError {}

#[derive(Clone)]
struct RecycledLuma {
    buf: Option<Arc<Vec<u8>>>,
    pool: Option<Arc<PixelBufferPool>>,
}

impl fmt::Debug for RecycledLuma {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecycledLuma")
            .field("len", &self.buf.as_ref().map(|b| b.len()))
            .field("pooled", &self.pool.is_some())
            .finish()
    }
}

impl RecycledLuma {
    fn new(luma: Vec<u8>, pool: Option<Arc<PixelBufferPool>>) -> Self {
        Self {
            buf: Some(Arc::new(luma)),
            pool,
        }
    }

    fn as_slice(&self) -> &[u8] {
        self.buf
            .as_ref()
            .expect("RecycledLuma is populated until Drop")
            .as_slice()
    }

    fn arc_clone(&self) -> Arc<Vec<u8>> {
        self.buf
            .as_ref()
            .expect("RecycledLuma is populated until Drop")
            .clone()
    }
}

impl Drop for RecycledLuma {
    fn drop(&mut self) {
        if let Some(arc) = self.buf.take()
            && let Some(pool) = self.pool.take()
            && let Ok(buffer) = Arc::try_unwrap(arc)
        {
            pool.recycle(buffer);
        }
    }
}

#[derive(Clone, Debug)]
enum Storage {
    /// Worker-materialized opaque RGB8 buffer (desktop, spreads, thumbnails).
    Rgb(SharedPixelBuffer<Rgb8Pixel>),
    /// Zero-copy 1-byte luma buffer for Kindle direct Gray8 presentation, with
    /// lazy `OnceLock` RGB8 expansion when an overlay or Slint consumer requires it.
    DeferredLuma {
        width: u32,
        height: u32,
        luma: RecycledLuma,
        rgb: Arc<OnceLock<SharedPixelBuffer<Rgb8Pixel>>>,
    },
}

#[derive(Clone, Debug)]
pub struct PreparedPixels {
    storage: Storage,
}

impl PreparedPixels {
    /// Expand finalized 8-bit grayscale bytes directly into an opaque Slint
    /// `SharedPixelBuffer<Rgb8Pixel>` on the worker thread, recycling `luma`
    /// into `pool` when provided.
    pub fn from_luma_owned(
        luma: Vec<u8>,
        width: u32,
        height: u32,
        max_pixels: u64,
        pool: Option<&PixelBufferPool>,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<Option<Self>, PreparedPixelsError> {
        if cancelled() {
            if let Some(p) = pool {
                p.recycle(luma);
            }
            return Ok(None);
        }
        if let Err(err) = validate_luma(&luma, width, height, max_pixels) {
            if let Some(p) = pool {
                p.recycle(luma);
            }
            return Err(err);
        }
        let pixels = build_rgb8_buffer(&luma, width, height);
        if let Some(p) = pool {
            p.recycle(luma);
        }
        if cancelled() {
            return Ok(None);
        }
        Ok(Some(Self {
            storage: Storage::Rgb(pixels),
        }))
    }

    /// Retain finalized 8-bit grayscale bytes without expanding to RGB8 until
    /// needed by Slint (e.g. when a menu or overlay opens over the page).
    pub fn from_luma_deferred(
        luma: Vec<u8>,
        width: u32,
        height: u32,
        max_pixels: u64,
        pool: Option<Arc<PixelBufferPool>>,
        mut cancelled: impl FnMut() -> bool,
    ) -> Result<Option<Self>, PreparedPixelsError> {
        if cancelled() {
            if let Some(p) = pool {
                p.recycle(luma);
            }
            return Ok(None);
        }
        if let Err(err) = validate_luma(&luma, width, height, max_pixels) {
            if let Some(p) = pool {
                p.recycle(luma);
            }
            return Err(err);
        }
        Ok(Some(Self {
            storage: Storage::DeferredLuma {
                width,
                height,
                luma: RecycledLuma::new(luma, pool),
                rgb: Arc::new(OnceLock::new()),
            },
        }))
    }

    pub fn from_rgb_buffer(pixels: SharedPixelBuffer<Rgb8Pixel>) -> Self {
        Self {
            storage: Storage::Rgb(pixels),
        }
    }

    pub fn width(&self) -> u32 {
        match &self.storage {
            Storage::Rgb(pixels) => pixels.width(),
            Storage::DeferredLuma { width, .. } => *width,
        }
    }

    pub fn height(&self) -> u32 {
        match &self.storage {
            Storage::Rgb(pixels) => pixels.height(),
            Storage::DeferredLuma { height, .. } => *height,
        }
    }

    pub fn is_deferred_luma(&self) -> bool {
        matches!(self.storage, Storage::DeferredLuma { .. })
    }

    /// Return the underlying 1-byte Gray8 buffer when stored in deferred mode.
    pub fn luma_arc(&self) -> Option<Arc<Vec<u8>>> {
        match &self.storage {
            Storage::DeferredLuma { luma, .. } => Some(luma.arc_clone()),
            Storage::Rgb(_) => None,
        }
    }

    /// Live memory footprint of the currently allocated pixel buffer(s).
    pub fn byte_len(&self) -> usize {
        match &self.storage {
            Storage::Rgb(pixels) => pixels.as_bytes().len(),
            Storage::DeferredLuma { luma, rgb, .. } => luma
                .as_slice()
                .len()
                .saturating_add(rgb.get().map_or(0, |buf| buf.as_bytes().len())),
        }
    }

    /// Return RGB8 bytes, materializing lazily if stored as deferred luma.
    pub fn as_rgb_bytes(&self) -> &[u8] {
        self.rgb_buffer().as_bytes()
    }

    /// Convert to a Slint `Image` on the UI thread, lazily expanding deferred
    /// luma if not yet materialized.
    pub fn into_image(self) -> Image {
        match self.storage {
            Storage::Rgb(pixels) => Image::from_rgb8(pixels),
            Storage::DeferredLuma {
                width,
                height,
                luma,
                rgb,
            } => {
                let buf = rgb
                    .get_or_init(|| build_rgb8_buffer(luma.as_slice(), width, height))
                    .clone();
                Image::from_rgb8(buf)
            }
        }
    }

    /// Attach another UI reference without copying the underlying pixel buffer.
    pub fn image(&self) -> Image {
        Image::from_rgb8(self.rgb_buffer().clone())
    }

    fn rgb_buffer(&self) -> &SharedPixelBuffer<Rgb8Pixel> {
        match &self.storage {
            Storage::Rgb(pixels) => pixels,
            Storage::DeferredLuma {
                width,
                height,
                luma,
                rgb,
            } => rgb.get_or_init(|| build_rgb8_buffer(luma.as_slice(), *width, *height)),
        }
    }

    pub fn same_allocation(&self, other: &Self) -> bool {
        self.allocation_key() == other.allocation_key()
    }

    fn allocation_key(&self) -> (usize, usize) {
        match &self.storage {
            Storage::Rgb(pixels) => (pixels.as_bytes().as_ptr() as usize, pixels.as_bytes().len()),
            Storage::DeferredLuma { luma, .. } => {
                (luma.as_slice().as_ptr() as usize, self.byte_len())
            }
        }
    }
}

fn validate_luma(
    luma: &[u8],
    width: u32,
    height: u32,
    max_pixels: u64,
) -> Result<(), PreparedPixelsError> {
    let count = u64::from(width).checked_mul(u64::from(height));
    let Some(total) = count.filter(|&c| width > 0 && height > 0 && c <= max_pixels) else {
        return Err(PreparedPixelsError::InvalidDimensions { width, height });
    };
    let expected =
        usize::try_from(total).map_err(|_| PreparedPixelsError::InvalidDimensions { width, height })?;
    if luma.len() != expected {
        return Err(PreparedPixelsError::LengthMismatch {
            expected,
            actual: luma.len(),
        });
    }
    Ok(())
}

fn build_rgb8_buffer(luma: &[u8], width: u32, height: u32) -> SharedPixelBuffer<Rgb8Pixel> {
    let mut pixels = SharedPixelBuffer::<Rgb8Pixel>::new(width, height);
    gray8_to_rgb8_into(pixels.make_mut_bytes(), luma);
    pixels
}

/// Sum unique live byte footprints across a small slice of prepared frames
/// without double-counting shared allocations.
pub fn unique_pixel_bytes(pixels: &[&PreparedPixels]) -> u64 {
    pixels.iter().enumerate().fold(0u64, |total, (index, payload)| {
        let identity = payload.allocation_key();
        if pixels[..index]
            .iter()
            .any(|previous| previous.allocation_key() == identity)
        {
            total
        } else {
            total.saturating_add(payload.byte_len() as u64)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferred_luma_stays_compact_expands_lazily_and_recycles_on_drop() {
        let pool = Arc::new(PixelBufferPool::new(4, 1024 * 1024, 1));
        let luma = vec![0x11, 0x55, 0xAA, 0xFF];
        let prepared = PreparedPixels::from_luma_deferred(
            luma,
            2,
            2,
            DEFAULT_MAX_VIEWPORT_PIXELS,
            Some(pool.clone()),
            || false,
        )
        .unwrap()
        .unwrap();

        assert!(prepared.is_deferred_luma());
        assert_eq!((prepared.width(), prepared.height()), (2, 2));
        assert_eq!(prepared.byte_len(), 4);
        assert_eq!(prepared.luma_arc().unwrap().as_slice(), &[0x11, 0x55, 0xAA, 0xFF]);

        // Lazy expansion materializes RGB8 on demand and caches it in OnceLock.
        let rgb = prepared.as_rgb_bytes();
        assert_eq!(
            rgb,
            &[0x11, 0x11, 0x11, 0x55, 0x55, 0x55, 0xAA, 0xAA, 0xAA, 0xFF, 0xFF, 0xFF]
        );
        assert_eq!(prepared.byte_len(), 4 + 12);

        let clone = prepared.clone();
        assert!(prepared.same_allocation(&clone));
        assert_eq!(unique_pixel_bytes(&[&prepared, &clone]), 16);
    }

    #[test]
    fn from_luma_owned_validates_bounds_and_cancellation() {
        let err = PreparedPixels::from_luma_owned(
            vec![0; 3],
            2,
            2,
            DEFAULT_MAX_VIEWPORT_PIXELS,
            None,
            || false,
        )
        .unwrap_err();
        assert_eq!(
            err,
            PreparedPixelsError::LengthMismatch {
                expected: 4,
                actual: 3
            }
        );

        let cancelled = PreparedPixels::from_luma_owned(
            vec![0; 4],
            2,
            2,
            DEFAULT_MAX_VIEWPORT_PIXELS,
            None,
            || true,
        )
        .unwrap();
        assert!(cancelled.is_none());
    }
}
