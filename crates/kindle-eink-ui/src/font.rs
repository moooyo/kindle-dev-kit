//! Font engines (`SkrifaFace` + read-only `MmapFont`, plus zero-asset
//! `FallbackFont`) and an 8 MiB bounded LRU [`GlyphAtlas`].

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::Arc;

use kindle_hw::{OversizePolicy, WeightedLru};
use kindle_text_layout::GlyphMeasurer;

use crate::raster::StemDarkeningProfile;
use crate::types::FontFamily;

#[cfg(feature = "skrifa-font")]
use crate::raster::BoundedRasterizer;

/// Default memory budget for [`GlyphAtlas`]: 8 MiB.
pub const DEFAULT_ATLAS_BUDGET_BYTES: usize = 8 * 1024 * 1024;
/// Maximum font file size accepted by [`MmapFont`] (256 MiB).
#[cfg(feature = "skrifa-font")]
pub const MAX_FONT_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// Logical identifier for a registered font face inside [`FontRegistry`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct FontId(pub u16);

impl FontId {
    pub const SANS: Self = Self(0);
    pub const SERIF: Self = Self(1);
}

/// Vertical typographic metrics in pixels for a given font size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    /// Positive distance from baseline up to top of ascenders.
    pub ascent: f32,
    /// Positive distance from baseline down to bottom of descenders.
    pub descent: f32,
    /// Recommended baseline-to-baseline line height.
    pub line_height: f32,
}

impl FontMetrics {
    pub fn fallback_for_px(px: f32) -> Self {
        let px = px.max(1.0);
        let ascent = (px * 0.82).ceil();
        let descent = (px * 0.22).ceil();
        Self {
            ascent,
            descent,
            line_height: (ascent + descent).max(px * 1.25),
        }
    }
}

/// Rasterized 8-bit alpha coverage mask for a single glyph.
#[derive(Clone, Debug)]
pub struct GlyphBitmap {
    pub width: u16,
    pub height: u16,
    /// Horizontal offset from the pen origin to the left edge of the bitmap.
    pub bearing_x: i16,
    /// Positive upward offset from the baseline to the top edge of the bitmap.
    pub bearing_y: i16,
    /// Horizontal pen advance in pixels.
    pub advance_x: f32,
    /// Tightly packed row-major alpha coverage (`width * height` bytes).
    pub alpha: Arc<[u8]>,
}

impl GlyphBitmap {
    /// Approximate memory footprint in bytes for LRU accounting.
    #[inline]
    pub fn byte_weight(&self) -> usize {
        self.alpha.len() + std::mem::size_of::<Self>()
    }
}

/// Errors produced when loading or parsing a font file.
#[derive(Debug)]
pub enum FontError {
    Io(io::Error),
    EmptyFile,
    TooLarge(u64),
    InvalidFont(String),
}

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "font I/O error: {err}"),
            Self::EmptyFile => f.write_str("font file is empty"),
            Self::TooLarge(len) => write!(f, "font file size {len} exceeds maximum allowed"),
            Self::InvalidFont(msg) => write!(f, "invalid font data: {msg}"),
        }
    }
}

impl std::error::Error for FontError {}

impl From<io::Error> for FontError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

/// Pluggable font measurement and glyph rasterization backend.
pub trait FontFaceEngine: Send + Sync {
    fn advance(&self, ch: char, px: f32) -> f32;
    fn metrics(&self, px: f32) -> FontMetrics;
    fn rasterize(&self, ch: char, px: f32) -> Option<GlyphBitmap>;

    /// Horizontal pair kerning adjustment in pixels between `left` and `right`
    /// at size `px` (typically negative for tight Latin pairs such as `AV`).
    #[inline]
    fn kerning(&self, _left: char, _right: char, _px: f32) -> f32 {
        0.0
    }

    /// Rasterize a glyph using an explicit [`StemDarkeningProfile`] (e.g.
    /// stronger stem darkening for Serif/Songti faces at small sizes).
    #[inline]
    fn rasterize_with_profile(
        &self,
        ch: char,
        px: f32,
        _profile: StemDarkeningProfile,
    ) -> Option<GlyphBitmap> {
        self.rasterize(ch, px)
    }
}

/// Quantize a pixel size into Q12.4 fixed point (`1/16 px` resolution) for
/// stable cache keying.
#[inline]
pub fn quantize_px_q4(px: f32) -> u16 {
    if !px.is_finite() {
        return 16 * 16;
    }
    (px.clamp(1.0, 4095.0) * 16.0).round() as u16
}

/// Cache key inside [`GlyphAtlas`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct GlyphKey {
    pub font_id: FontId,
    pub px_q4: u16,
    pub ch: char,
}

/// Byte-bounded LRU cache storing rasterized [`GlyphBitmap`]s (default 8 MiB).
pub struct GlyphAtlas {
    lru: WeightedLru<GlyphKey, GlyphBitmap>,
    hits: u64,
    misses: u64,
}

impl Default for GlyphAtlas {
    fn default() -> Self {
        Self::new(DEFAULT_ATLAS_BUDGET_BYTES)
    }
}

impl GlyphAtlas {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            lru: WeightedLru::new(max_bytes, None),
            hits: 0,
            misses: 0,
        }
    }

    pub fn get_or_rasterize(
        &mut self,
        font_id: FontId,
        engine: &dyn FontFaceEngine,
        ch: char,
        px: f32,
    ) -> Option<GlyphBitmap> {
        let key = GlyphKey {
            font_id,
            px_q4: quantize_px_q4(px),
            ch,
        };
        if let Some(hit) = self.lru.get(&key) {
            self.hits = self.hits.saturating_add(1);
            return Some(hit.clone());
        }
        self.misses = self.misses.saturating_add(1);
        let profile = StemDarkeningProfile::from_is_serif(font_id == FontId::SERIF);
        let bitmap = engine.rasterize_with_profile(ch, (key.px_q4 as f32) / 16.0, profile)?;
        let weight = bitmap.byte_weight();
        self.lru
            .insert(key, bitmap.clone(), weight, OversizePolicy::RemoveExisting);
        Some(bitmap)
    }

    pub const fn hits(&self) -> u64 {
        self.hits
    }

    pub const fn misses(&self) -> u64 {
        self.misses
    }

    pub fn len(&self) -> usize {
        self.lru.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lru.is_empty()
    }

    pub const fn total_bytes(&self) -> usize {
        self.lru.total_bytes()
    }

    pub const fn max_bytes(&self) -> usize {
        self.lru.max_bytes()
    }

    pub fn clear(&mut self) {
        self.lru.clear();
        self.hits = 0;
        self.misses = 0;
    }

    /// Non-mutating advance lookup from already-cached glyphs (zero font-engine
    /// calls or mutex locks on warm glyphs).
    #[inline]
    pub fn peek_advance(&self, font_id: FontId, ch: char, px: f32) -> Option<f32> {
        let key = GlyphKey {
            font_id,
            px_q4: quantize_px_q4(px),
            ch,
        };
        self.lru.peek(&key).map(|bmp| bmp.advance_x)
    }

    /// Load a compact binary warm-glyph cache (`KGLC` v1) previously saved by
    /// [`Self::save_warm_cache`], validating `font_fingerprint` so font changes
    /// automatically invalidate stale entries. Returns the number of loaded glyphs.
    pub fn load_warm_cache(&mut self, path: &Path, font_fingerprint: u64) -> usize {
        const MAGIC: &[u8; 4] = b"KGLC";
        const VERSION: u32 = 1;
        const HEADER_LEN: usize = 20;

        let Ok(bytes) = std::fs::read(path) else {
            return 0;
        };
        if bytes.len() < HEADER_LEN || &bytes[0..4] != MAGIC {
            return 0;
        }
        let ver = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let fp = u64::from_le_bytes([
            bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
        ]);
        let count = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as usize;
        if ver != VERSION || fp != font_fingerprint {
            return 0;
        }

        let mut pos = HEADER_LEN;
        let mut loaded = 0usize;
        for _ in 0..count {
            if pos + 22 > bytes.len() {
                break;
            }
            let font_id = FontId(u16::from_le_bytes([bytes[pos], bytes[pos + 1]]));
            let px_q4 = u16::from_le_bytes([bytes[pos + 4], bytes[pos + 5]]);
            let ch_u32 = u32::from_le_bytes([
                bytes[pos + 6],
                bytes[pos + 7],
                bytes[pos + 8],
                bytes[pos + 9],
            ]);
            let width = u16::from_le_bytes([bytes[pos + 10], bytes[pos + 11]]);
            let height = u16::from_le_bytes([bytes[pos + 12], bytes[pos + 13]]);
            let bearing_x = i16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]);
            let bearing_y = i16::from_le_bytes([bytes[pos + 16], bytes[pos + 17]]);
            let advance_x = f32::from_bits(u32::from_le_bytes([
                bytes[pos + 18],
                bytes[pos + 19],
                bytes[pos + 20],
                bytes[pos + 21],
            ]));
            pos += 22;
            let Some(alpha_len) = (width as usize).checked_mul(height as usize) else {
                break;
            };
            if pos + alpha_len > bytes.len() {
                break;
            }
            let alpha_slice = &bytes[pos..pos + alpha_len];
            pos += alpha_len;
            let Some(ch) = char::from_u32(ch_u32) else {
                continue;
            };
            let bitmap = GlyphBitmap {
                width,
                height,
                bearing_x,
                bearing_y,
                advance_x,
                alpha: Arc::from(alpha_slice),
            };
            let weight = bitmap.byte_weight();
            self.lru.insert(
                GlyphKey { font_id, px_q4, ch },
                bitmap,
                weight,
                OversizePolicy::RemoveExisting,
            );
            loaded += 1;
        }
        loaded
    }

    /// Persist up to `max_entries` most-recently-used glyphs into a compact
    /// `KGLC` v1 binary warm cache atomically (write temp + rename).
    pub fn save_warm_cache(
        &self,
        path: &Path,
        font_fingerprint: u64,
        max_entries: usize,
    ) -> std::io::Result<usize> {
        const MAGIC: &[u8; 4] = b"KGLC";
        const VERSION: u32 = 1;

        let cap = self.lru.len().min(max_entries);
        let mut buf = Vec::with_capacity(20 + cap * 256);
        buf.extend_from_slice(MAGIC);
        buf.extend_from_slice(&VERSION.to_le_bytes());
        buf.extend_from_slice(&font_fingerprint.to_le_bytes());
        buf.extend_from_slice(&(cap as u32).to_le_bytes());

        let mut written = 0usize;
        for (key, bmp) in self.lru.iter().take(cap) {
            buf.extend_from_slice(&u32::from(key.font_id.0).to_le_bytes());
            buf.extend_from_slice(&key.px_q4.to_le_bytes());
            buf.extend_from_slice(&(key.ch as u32).to_le_bytes());
            buf.extend_from_slice(&bmp.width.to_le_bytes());
            buf.extend_from_slice(&bmp.height.to_le_bytes());
            buf.extend_from_slice(&bmp.bearing_x.to_le_bytes());
            buf.extend_from_slice(&bmp.bearing_y.to_le_bytes());
            buf.extend_from_slice(&bmp.advance_x.to_bits().to_le_bytes());
            buf.extend_from_slice(&bmp.alpha);
            written += 1;
        }
        // Patch exact written count in header.
        let count_bytes = (written as u32).to_le_bytes();
        buf[16..20].copy_from_slice(&count_bytes);

        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("bin.tmp");
        std::fs::write(&tmp, &buf)?;
        std::fs::rename(&tmp, path)?;
        Ok(written)
    }
}

/// Zero-external-asset crisp 8x16 monospace bitmap fallback font for unit tests
/// and headless runs where no OTF/TTF file is supplied.
#[derive(Clone, Copy, Debug, Default)]
pub struct FallbackFont;

impl FallbackFont {
    #[inline]
    fn glyph_advance(ch: char, px: f32) -> f32 {
        let px = px.max(1.0);
        if ch == '\r' || ch == '\n' {
            0.0
        } else if ch.is_ascii() {
            (px * 0.5).max(1.0)
        } else {
            px
        }
    }
}

impl GlyphMeasurer for FallbackFont {
    #[inline]
    fn advance(&self, ch: char, font_size: f32) -> f32 {
        Self::glyph_advance(ch, font_size)
    }
}

impl FontFaceEngine for FallbackFont {
    fn advance(&self, ch: char, px: f32) -> f32 {
        Self::glyph_advance(ch, px)
    }

    fn metrics(&self, px: f32) -> FontMetrics {
        FontMetrics::fallback_for_px(px)
    }

    fn rasterize(&self, ch: char, px: f32) -> Option<GlyphBitmap> {
        let px = px.clamp(4.0, 256.0);
        let advance_x = Self::glyph_advance(ch, px);
        if ch.is_whitespace() {
            return Some(GlyphBitmap {
                width: 0,
                height: 0,
                bearing_x: 0,
                bearing_y: 0,
                advance_x,
                alpha: Arc::from([]),
            });
        }

        let metrics = self.metrics(px);
        let is_ascii = ch.is_ascii();
        let target_w = if is_ascii {
            ((px * 0.45).round() as usize).clamp(4, 128)
        } else {
            ((px * 0.85).round() as usize).clamp(6, 256)
        };
        let target_h = ((px * 0.80).round() as usize).clamp(6, 256);
        let mut alpha = vec![0u8; target_w * target_h];

        if is_ascii {
            let pattern = ascii_5x7_pattern(ch);
            for y in 0..target_h {
                let sy = (y * 7) / target_h;
                let row_bits = pattern[sy];
                for x in 0..target_w {
                    let sx = (x * 5) / target_w;
                    if (row_bits >> (4 - sx)) & 1 != 0 {
                        alpha[y * target_w + x] = 255;
                    }
                }
            }
        } else {
            // Crisp deterministic geometric ideograph block for non-ASCII fallback.
            let stroke = (target_h / 9).max(1);
            let hash = (ch as u32).wrapping_mul(2_654_435_761);
            for y in 0..target_h {
                for x in 0..target_w {
                    let border = x < stroke
                        || x + stroke >= target_w
                        || y < stroke
                        || y + stroke >= target_h;
                    let mid_h = (y >= target_h / 2 - stroke / 2)
                        && (y <= target_h / 2 + stroke / 2)
                        && ((hash & 1) == 0 || x > stroke * 2);
                    let mid_v = (x >= target_w / 2 - stroke / 2)
                        && (x <= target_w / 2 + stroke / 2)
                        && ((hash & 2) == 0 || y > stroke * 2);
                    if border || mid_h || mid_v {
                        alpha[y * target_w + x] = 255;
                    }
                }
            }
        }

        let bearing_x = ((advance_x - target_w as f32) * 0.5).round().max(0.0) as i16;
        let bearing_y = (metrics.ascent * 0.92).round() as i16;
        Some(GlyphBitmap {
            width: target_w as u16,
            height: target_h as u16,
            bearing_x,
            bearing_y,
            advance_x,
            alpha: Arc::from(alpha),
        })
    }
}

/// Compact 5x7 monochrome bitmap table for printable ASCII characters.
fn ascii_5x7_pattern(ch: char) -> [u8; 7] {
    match ch {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x13, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        'a' => [0x00, 0x00, 0x0E, 0x01, 0x0F, 0x11, 0x0F],
        'b' => [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x1E],
        'c' => [0x00, 0x00, 0x0E, 0x10, 0x10, 0x11, 0x0E],
        'd' => [0x01, 0x01, 0x0F, 0x11, 0x11, 0x11, 0x0F],
        'e' => [0x00, 0x00, 0x0E, 0x11, 0x1F, 0x10, 0x0E],
        'f' => [0x06, 0x08, 0x1E, 0x08, 0x08, 0x08, 0x08],
        'g' => [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'h' => [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'i' => [0x04, 0x00, 0x0C, 0x04, 0x04, 0x04, 0x0E],
        'j' => [0x02, 0x00, 0x06, 0x02, 0x02, 0x12, 0x0C],
        'k' => [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12],
        'l' => [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'm' => [0x00, 0x00, 0x1A, 0x15, 0x15, 0x15, 0x15],
        'n' => [0x00, 0x00, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'o' => [0x00, 0x00, 0x0E, 0x11, 0x11, 0x11, 0x0E],
        'p' => [0x00, 0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10],
        'q' => [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x01],
        'r' => [0x00, 0x00, 0x16, 0x19, 0x10, 0x10, 0x10],
        's' => [0x00, 0x00, 0x0F, 0x10, 0x0E, 0x01, 0x1E],
        't' => [0x08, 0x08, 0x1E, 0x08, 0x08, 0x09, 0x06],
        'u' => [0x00, 0x00, 0x11, 0x11, 0x11, 0x13, 0x0D],
        'v' => [0x00, 0x00, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'w' => [0x00, 0x00, 0x11, 0x11, 0x15, 0x15, 0x0A],
        'x' => [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11],
        'y' => [0x00, 0x11, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'z' => [0x00, 0x00, 0x1F, 0x02, 0x04, 0x08, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x0E, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        '%' => [0x19, 0x19, 0x02, 0x04, 0x08, 0x13, 0x13],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x06, 0x04, 0x00, 0x04],
        '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        '>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        _ => [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F],
    }
}

#[cfg(feature = "skrifa-font")]
mod skrifa_impl {
    use std::collections::HashMap;
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::ptr;
    use std::sync::Mutex;

    use skrifa::instance::{LocationRef, Size};
    use skrifa::outline::{
        DrawSettings, Engine, HintingInstance, HintingOptions, OutlinePen, SmoothMode, Target,
    };
    use skrifa::raw::TableProvider;
    use skrifa::raw::tables::gpos::{PairPos, PositionSubtables, ValueContext};
    use skrifa::raw::tables::kern::SubtableKind;
    use skrifa::{FontRef, GlyphId, MetadataProvider, Tag};

    use super::*;

    /// Read-only `MAP_SHARED` memory-mapped font file advised with
    /// `MADV_RANDOM` so CJK glyph lookups avoid read-ahead page bloat.
    pub struct MmapFont {
        ptr: *const u8,
        len: usize,
    }

    // SAFETY: `MmapFont` owns an immutable read-only file mapping for its lifetime.
    unsafe impl Send for MmapFont {}
    // SAFETY: Shared read-only byte slices are thread-safe to read concurrently.
    unsafe impl Sync for MmapFont {}

    impl fmt::Debug for MmapFont {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("MmapFont").field("len", &self.len).finish()
        }
    }

    impl MmapFont {
        pub fn open(path: impl AsRef<Path>) -> Result<Self, FontError> {
            let file = File::open(path)?;
            let meta = file.metadata()?;
            let file_len = meta.len();
            if file_len == 0 {
                return Err(FontError::EmptyFile);
            }
            if file_len > MAX_FONT_FILE_BYTES {
                return Err(FontError::TooLarge(file_len));
            }
            let len = usize::try_from(file_len).map_err(|_| FontError::TooLarge(file_len))?;

            // SAFETY: Valid read-only file descriptor with verified non-zero `len`.
            let mapped = unsafe {
                libc::mmap(
                    ptr::null_mut(),
                    len,
                    libc::PROT_READ,
                    libc::MAP_SHARED,
                    file.as_raw_fd(),
                    0,
                )
            };
            if mapped == libc::MAP_FAILED {
                return Err(FontError::Io(io::Error::last_os_error()));
            }
            // SAFETY: `mapped` is a valid mapping of `len` bytes.
            unsafe {
                let _ = libc::madvise(mapped, len, libc::MADV_RANDOM);
            }
            Ok(Self {
                ptr: mapped.cast::<u8>(),
                len,
            })
        }

        #[inline]
        pub fn as_bytes(&self) -> &[u8] {
            // SAFETY: Mapping stays valid and immutable until `Drop`.
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }

        #[inline]
        pub fn len(&self) -> usize {
            self.len
        }

        #[inline]
        pub fn is_empty(&self) -> bool {
            self.len == 0
        }
    }

    impl Drop for MmapFont {
        fn drop(&mut self) {
            if !self.ptr.is_null() && self.len > 0 {
                // SAFETY: Paired with `libc::mmap` in `MmapFont::open`.
                unsafe {
                    let _ = libc::munmap(self.ptr.cast_mut().cast(), self.len);
                }
            }
        }
    }

    enum FontBacking {
        Mmap(MmapFont),
        Owned(Arc<[u8]>),
    }

    impl FontBacking {
        #[inline]
        fn as_bytes(&self) -> &[u8] {
            match self {
                Self::Mmap(m) => m.as_bytes(),
                Self::Owned(b) => b,
            }
        }
    }

    struct SkrifaCache {
        ascii_glyphs: [Option<Option<GlyphId>>; 128],
        unicode_glyphs: HashMap<char, Option<GlyphId>>,
        advances: HashMap<(u16, u32), f32>,
        metrics_by_size: HashMap<u16, FontMetrics>,
        kern_pairs: HashMap<(u32, u32), i16>,
        units_per_em: u16,
        gpos_kern_lookups: Option<Vec<u16>>,
        hinter_px_q4: u16,
        hinter: Option<HintingInstance>,
        rasterizer: BoundedRasterizer,
    }

    impl SkrifaCache {
        fn new() -> Self {
            Self {
                ascii_glyphs: [None; 128],
                unicode_glyphs: HashMap::new(),
                advances: HashMap::new(),
                metrics_by_size: HashMap::new(),
                kern_pairs: HashMap::new(),
                units_per_em: 0,
                gpos_kern_lookups: None,
                hinter_px_q4: 0,
                hinter: None,
                rasterizer: BoundedRasterizer::new(),
            }
        }
    }

    struct YFlipPen<'a> {
        rasterizer: &'a mut BoundedRasterizer,
    }

    impl OutlinePen for YFlipPen<'_> {
        #[inline]
        fn move_to(&mut self, x: f32, y: f32) {
            self.rasterizer.move_to(x, -y);
        }

        #[inline]
        fn line_to(&mut self, x: f32, y: f32) {
            self.rasterizer.line_to(x, -y);
        }

        #[inline]
        fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
            self.rasterizer.quad_to(cx0, -cy0, x, -y);
        }

        #[inline]
        fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
            self.rasterizer.curve_to(cx0, -cy0, cx1, -cy1, x, -y);
        }

        #[inline]
        fn close(&mut self) {
            self.rasterizer.close();
        }
    }

    /// `skrifa`-powered OpenType/TrueType font face with cached charmap,
    /// glyph advance metrics, and interpreter hinting instance (`SmoothMode::Normal`).
    ///
    /// Implements both [`FontFaceEngine`] and [`kindle_text_layout::GlyphMeasurer`].
    pub struct SkrifaFace {
        backing: FontBacking,
        face_index: u32,
        stem_profile: StemDarkeningProfile,
        cache: Mutex<SkrifaCache>,
    }

    impl SkrifaFace {
        pub fn from_file(path: impl AsRef<Path>, face_index: u32) -> Result<Self, FontError> {
            let mmap = MmapFont::open(path)?;
            Self::from_mmap(mmap, face_index)
        }

        pub fn from_mmap(mmap: MmapFont, face_index: u32) -> Result<Self, FontError> {
            FontRef::from_index(mmap.as_bytes(), face_index)
                .map_err(|err| FontError::InvalidFont(err.to_string()))?;
            Ok(Self {
                backing: FontBacking::Mmap(mmap),
                face_index,
                stem_profile: StemDarkeningProfile::Sans,
                cache: Mutex::new(SkrifaCache::new()),
            })
        }

        pub fn from_bytes(bytes: Arc<[u8]>, face_index: u32) -> Result<Self, FontError> {
            if bytes.is_empty() {
                return Err(FontError::EmptyFile);
            }
            FontRef::from_index(&bytes, face_index)
                .map_err(|err| FontError::InvalidFont(err.to_string()))?;
            Ok(Self {
                backing: FontBacking::Owned(bytes),
                face_index,
                stem_profile: StemDarkeningProfile::Sans,
                cache: Mutex::new(SkrifaCache::new()),
            })
        }

        /// Override the default [`StemDarkeningProfile`] used when rasterizing
        /// directly through [`FontFaceEngine::rasterize`].
        pub fn with_stem_profile(mut self, profile: StemDarkeningProfile) -> Self {
            self.stem_profile = profile;
            self
        }

        #[inline]
        fn font_ref(&self) -> Option<FontRef<'_>> {
            FontRef::from_index(self.backing.as_bytes(), self.face_index).ok()
        }

        fn lookup_glyph_id(
            font: &FontRef<'_>,
            cache: &mut SkrifaCache,
            ch: char,
        ) -> Option<GlyphId> {
            let cp = ch as u32;
            if cp < 128 {
                let idx = cp as usize;
                if let Some(cached) = cache.ascii_glyphs[idx] {
                    return cached;
                }
                let mapped = font.charmap().map(cp);
                cache.ascii_glyphs[idx] = Some(mapped);
                return mapped;
            }
            if let Some(&cached) = cache.unicode_glyphs.get(&ch) {
                return cached;
            }
            let mapped = font.charmap().map(cp);
            if cache.unicode_glyphs.len() < 16_384 {
                cache.unicode_glyphs.insert(ch, mapped);
            }
            mapped
        }

        fn lookup_advance(
            font: &FontRef<'_>,
            cache: &mut SkrifaCache,
            ch: char,
            px: f32,
        ) -> f32 {
            let px_q4 = quantize_px_q4(px);
            let Some(gid) = Self::lookup_glyph_id(font, cache, ch) else {
                return FontFaceEngine::advance(&FallbackFont, ch, px);
            };
            let key = (px_q4, gid.to_u32());
            if let Some(&adv) = cache.advances.get(&key) {
                return adv;
            }
            let size = Size::new((px_q4 as f32) / 16.0);
            let gm = font.glyph_metrics(size, LocationRef::default());
            let adv = gm
                .advance_width(gid)
                .unwrap_or_else(|| FontFaceEngine::advance(&FallbackFont, ch, px));
            if cache.advances.len() < 32_768 {
                cache.advances.insert(key, adv);
            }
            adv
        }

        fn hinting_options() -> HintingOptions {
            HintingOptions {
                engine: Engine::Interpreter,
                target: Target::Smooth {
                    mode: SmoothMode::Normal,
                    symmetric_rendering: false,
                    preserve_linear_metrics: false,
                },
            }
        }

        fn ensure_units_per_em(font: &FontRef<'_>, cache: &mut SkrifaCache) -> u16 {
            if cache.units_per_em == 0 {
                cache.units_per_em = font.head().map(|h| h.units_per_em()).unwrap_or(1000).max(1);
            }
            cache.units_per_em
        }

        fn ensure_gpos_kern_lookups<'a>(
            font: &FontRef<'_>,
            cache: &'a mut SkrifaCache,
        ) -> &'a [u16] {
            if cache.gpos_kern_lookups.is_none() {
                let mut indices = Vec::new();
                if let Ok(gpos) = font.gpos()
                    && let Ok(flist) = gpos.feature_list()
                {
                    let kern_tag = Tag::new(b"kern");
                    for rec in flist.feature_records() {
                        if rec.feature_tag() != kern_tag {
                            continue;
                        }
                        if let Ok(feat) = rec.feature(flist.offset_data()) {
                            for raw_idx in feat.lookup_list_indices() {
                                let idx = raw_idx.get();
                                if !indices.contains(&idx) {
                                    indices.push(idx);
                                }
                            }
                        }
                    }
                }
                cache.gpos_kern_lookups = Some(indices);
            }
            cache.gpos_kern_lookups.as_deref().unwrap_or(&[])
        }

        fn query_gpos_kern_fu(
            font: &FontRef<'_>,
            lookups: &[u16],
            left: GlyphId,
            right: GlyphId,
        ) -> Option<i16> {
            if lookups.is_empty() {
                return None;
            }
            let gpos = font.gpos().ok()?;
            let list = gpos.lookup_list().ok()?;
            let ctx = ValueContext::default();
            for &lookup_idx in lookups {
                let Ok(lookup) = list.lookups().get(lookup_idx as usize) else {
                    continue;
                };
                let Ok(PositionSubtables::Pair(subtables)) = lookup.subtables() else {
                    continue;
                };
                for subtable in subtables.iter().flatten() {
                    match subtable {
                        PairPos::Format1(f1) => {
                            let Ok(cov) = f1.coverage() else { continue };
                            let Some(cov_idx) = cov.get(left) else { continue };
                            let Ok(pair_set) = f1.pair_sets().get(cov_idx as usize) else {
                                continue;
                            };
                            for rec in pair_set.pair_value_records().iter().flatten() {
                                if GlyphId::from(rec.second_glyph()) == right {
                                    if let Some(x_adv) = rec.value_record1().x_advance() {
                                        return Some(x_adv);
                                    }
                                    return Some(0);
                                }
                            }
                        }
                        PairPos::Format2(f2) => {
                            let Ok(cov) = f2.coverage() else { continue };
                            if cov.get(left).is_none() {
                                continue;
                            }
                            let Ok(cd1) = f2.class_def1() else { continue };
                            let Ok(cd2) = f2.class_def2() else { continue };
                            let c1 = cd1.get(left);
                            let c2 = cd2.get(right);
                            if let Ok(vals) = f2.values(c1, c2, &ctx)
                                && vals[0].x_advance != 0
                            {
                                return Some(vals[0].x_advance);
                            }
                        }
                    }
                }
            }
            None
        }

        fn query_legacy_kern_fu(font: &FontRef<'_>, left: GlyphId, right: GlyphId) -> Option<i16> {
            let kern = font.kern().ok()?;
            for sub in kern.subtables().flatten() {
                if sub.is_vertical() || sub.is_cross_stream() {
                    continue;
                }
                let val = match sub.kind() {
                    Ok(SubtableKind::Format0(s)) => s.kerning(left, right),
                    Ok(SubtableKind::Format2(s)) => s.kerning(left, right),
                    Ok(SubtableKind::Format3(s)) => s.kerning(left, right),
                    _ => None,
                };
                if let Some(fu) = val {
                    return Some(fu.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16);
                }
            }
            None
        }

        fn lookup_kerning_fu(
            font: &FontRef<'_>,
            cache: &mut SkrifaCache,
            left: char,
            right: char,
        ) -> i16 {
            let Some(lgid) = Self::lookup_glyph_id(font, cache, left) else {
                return 0;
            };
            let Some(rgid) = Self::lookup_glyph_id(font, cache, right) else {
                return 0;
            };
            let key = (lgid.to_u32(), rgid.to_u32());
            if let Some(&fu) = cache.kern_pairs.get(&key) {
                return fu;
            }
            let lookups_len = Self::ensure_gpos_kern_lookups(font, cache).len();
            let fu = if lookups_len > 0 {
                let lookups = cache.gpos_kern_lookups.as_deref().unwrap_or(&[]);
                Self::query_gpos_kern_fu(font, lookups, lgid, rgid)
                    .or_else(|| Self::query_legacy_kern_fu(font, lgid, rgid))
                    .unwrap_or(0)
            } else {
                Self::query_legacy_kern_fu(font, lgid, rgid).unwrap_or(0)
            };
            if cache.kern_pairs.len() < 4096 {
                cache.kern_pairs.insert(key, fu);
            }
            fu
        }

        fn rasterize_internal(
            &self,
            ch: char,
            px: f32,
            profile: StemDarkeningProfile,
        ) -> Option<GlyphBitmap> {
            let font = self.font_ref()?;
            let mut cache = self.cache.lock().ok()?;
            let px_q4 = quantize_px_q4(px);
            let px_f = (px_q4 as f32) / 16.0;
            let gid = Self::lookup_glyph_id(&font, &mut cache, ch)?;
            let advance_x = Self::lookup_advance(&font, &mut cache, ch, px_f);

            if ch.is_whitespace() {
                return Some(GlyphBitmap {
                    width: 0,
                    height: 0,
                    bearing_x: 0,
                    bearing_y: 0,
                    advance_x,
                    alpha: Arc::from([]),
                });
            }

            let outlines = font.outline_glyphs();
            let glyph = outlines.get(gid)?;
            let size = Size::new(px_f);
            let location = LocationRef::default();
            let options = Self::hinting_options();

            if cache.hinter_px_q4 != px_q4 || cache.hinter.is_none() {
                match cache.hinter.as_mut() {
                    Some(existing) => {
                        if existing
                            .reconfigure(&outlines, size, location, options)
                            .is_err()
                        {
                            cache.hinter = None;
                        }
                    }
                    None => {
                        cache.hinter = HintingInstance::new(&outlines, size, location, options).ok();
                    }
                }
                cache.hinter_px_q4 = px_q4;
            }

            let cache_ref = &mut *cache;
            cache_ref.rasterizer.clear();
            let draw_result = if let Some(hinter) = cache_ref.hinter.as_ref() {
                let mut pen = YFlipPen {
                    rasterizer: &mut cache_ref.rasterizer,
                };
                glyph.draw(DrawSettings::hinted(hinter, false), &mut pen)
            } else {
                let mut pen = YFlipPen {
                    rasterizer: &mut cache_ref.rasterizer,
                };
                glyph.draw(DrawSettings::unhinted(size, location), &mut pen)
            };

            let adjusted = draw_result.ok()?;
            let final_advance = adjusted.advance_width.unwrap_or(advance_x);
            let mask = cache_ref
                .rasterizer
                .rasterize_with_profile(px_f, profile)
                .ok()?;
            let width = u16::try_from(mask.width).ok()?;
            let height = u16::try_from(mask.height).ok()?;
            let bearing_x = i16::try_from(mask.left).unwrap_or(0);
            let bearing_y = i16::try_from(-mask.top).unwrap_or(0);

            Some(GlyphBitmap {
                width,
                height,
                bearing_x,
                bearing_y,
                advance_x: final_advance,
                alpha: Arc::from(mask.alpha),
            })
        }
    }

    impl GlyphMeasurer for SkrifaFace {
        #[inline]
        fn advance(&self, ch: char, font_size: f32) -> f32 {
            FontFaceEngine::advance(self, ch, font_size)
        }

        #[inline]
        fn kerning(&self, left: char, right: char, font_size: f32) -> f32 {
            FontFaceEngine::kerning(self, left, right, font_size)
        }
    }

    impl FontFaceEngine for SkrifaFace {
        fn advance(&self, ch: char, px: f32) -> f32 {
            if ch == '\r' || ch == '\n' {
                return 0.0;
            }
            let Some(font) = self.font_ref() else {
                return FontFaceEngine::advance(&FallbackFont, ch, px);
            };
            let Ok(mut cache) = self.cache.lock() else {
                return FontFaceEngine::advance(&FallbackFont, ch, px);
            };
            Self::lookup_advance(&font, &mut cache, ch, px)
        }

        fn kerning(&self, left: char, right: char, px: f32) -> f32 {
            // Fast short-circuit for CJK ideograph pairs which do not carry kerning.
            let lcp = left as u32;
            let rcp = right as u32;
            if (0x4E00..=0x9FFF).contains(&lcp) && (0x4E00..=0x9FFF).contains(&rcp) {
                return 0.0;
            }
            if !px.is_finite() || px <= 0.0 {
                return 0.0;
            }
            let Some(font) = self.font_ref() else {
                return 0.0;
            };
            let Ok(mut cache) = self.cache.lock() else {
                return 0.0;
            };
            let fu = Self::lookup_kerning_fu(&font, &mut cache, left, right);
            if fu == 0 {
                return 0.0;
            }
            let upem = Self::ensure_units_per_em(&font, &mut cache);
            (f32::from(fu)) * (px / f32::from(upem))
        }

        fn metrics(&self, px: f32) -> FontMetrics {
            let px_q4 = quantize_px_q4(px);
            let Some(font) = self.font_ref() else {
                return FontMetrics::fallback_for_px(px);
            };
            let Ok(mut cache) = self.cache.lock() else {
                return FontMetrics::fallback_for_px(px);
            };
            if let Some(&cached) = cache.metrics_by_size.get(&px_q4) {
                return cached;
            }
            let size_f = (px_q4 as f32) / 16.0;
            let m = font.metrics(Size::new(size_f), LocationRef::default());
            let ascent = m.ascent.max(size_f * 0.7);
            let descent = (-m.descent).max(0.0);
            let line_height = (ascent + descent + m.leading.max(0.0)).max(size_f * 1.2);
            let out = FontMetrics {
                ascent,
                descent,
                line_height,
            };
            if cache.metrics_by_size.len() < 128 {
                cache.metrics_by_size.insert(px_q4, out);
            }
            out
        }

        fn rasterize(&self, ch: char, px: f32) -> Option<GlyphBitmap> {
            self.rasterize_internal(ch, px, self.stem_profile)
        }

        fn rasterize_with_profile(
            &self,
            ch: char,
            px: f32,
            profile: StemDarkeningProfile,
        ) -> Option<GlyphBitmap> {
            self.rasterize_internal(ch, px, profile)
        }
    }
}

#[cfg(feature = "skrifa-font")]
pub use skrifa_impl::{MmapFont, SkrifaFace};

/// Registry owning the active Sans/Serif font faces and the shared 8 MiB
/// [`GlyphAtlas`].
pub struct FontRegistry {
    sans: Arc<dyn FontFaceEngine>,
    serif: Option<Arc<dyn FontFaceEngine>>,
    atlas: GlyphAtlas,
}

impl Default for FontRegistry {
    fn default() -> Self {
        Self::new_fallback()
    }
}

impl FontRegistry {
    pub fn new_fallback() -> Self {
        Self {
            sans: Arc::new(FallbackFont),
            serif: None,
            atlas: GlyphAtlas::default(),
        }
    }

    pub fn with_atlas_budget(mut self, max_bytes: usize) -> Self {
        self.atlas = GlyphAtlas::new(max_bytes);
        self
    }

    pub fn set_sans(&mut self, face: Arc<dyn FontFaceEngine>) {
        self.sans = face;
        self.atlas.clear();
    }

    pub fn set_serif(&mut self, face: Arc<dyn FontFaceEngine>) {
        self.serif = Some(face);
        self.atlas.clear();
    }

    #[cfg(feature = "skrifa-font")]
    pub fn load_sans_file(&mut self, path: impl AsRef<Path>) -> Result<(), FontError> {
        let face = SkrifaFace::from_file(path, 0)?;
        self.set_sans(Arc::new(face));
        Ok(())
    }

    #[cfg(feature = "skrifa-font")]
    pub fn load_serif_file(&mut self, path: impl AsRef<Path>) -> Result<(), FontError> {
        let face = SkrifaFace::from_file(path, 0)?.with_stem_profile(StemDarkeningProfile::Serif);
        self.set_serif(Arc::new(face));
        Ok(())
    }

    #[inline]
    pub fn face(&self, family: FontFamily) -> (FontId, &dyn FontFaceEngine) {
        match family {
            FontFamily::Sans => (FontId::SANS, self.sans.as_ref()),
            FontFamily::Serif => match self.serif.as_ref() {
                Some(serif) => (FontId::SERIF, serif.as_ref()),
                None => (FontId::SANS, self.sans.as_ref()),
            },
        }
    }

    #[inline]
    pub fn advance(&self, family: FontFamily, px: f32, ch: char) -> f32 {
        let (font_id, face) = self.face(family);
        if let Some(adv) = self.atlas.peek_advance(font_id, ch, px) {
            return adv;
        }
        face.advance(ch, px)
    }

    /// Horizontal pair kerning adjustment in physical pixels between `left` and
    /// `right` at pixel size `px`.
    #[inline]
    pub fn kerning(&self, family: FontFamily, px: f32, left: char, right: char) -> f32 {
        self.face(family).1.kerning(left, right, px)
    }

    #[inline]
    pub fn metrics(&self, family: FontFamily, px: f32) -> FontMetrics {
        self.face(family).1.metrics(px)
    }

    /// Measure the total horizontal advance width of a single-line string.
    pub fn measure_text(&self, family: FontFamily, px: f32, text: &str) -> f32 {
        let (font_id, face) = self.face(family);
        let mut width = 0.0_f32;
        for ch in text.chars() {
            width += self
                .atlas
                .peek_advance(font_id, ch, px)
                .unwrap_or_else(|| face.advance(ch, px));
        }
        width
    }

    /// Fetch or rasterize a glyph into the bounded [`GlyphAtlas`].
    pub fn glyph(&mut self, family: FontFamily, px: f32, ch: char) -> Option<GlyphBitmap> {
        let (font_id, engine_arc) = match family {
            FontFamily::Sans => (FontId::SANS, Arc::clone(&self.sans)),
            FontFamily::Serif => match self.serif.as_ref() {
                Some(serif) => (FontId::SERIF, Arc::clone(serif)),
                None => (FontId::SANS, Arc::clone(&self.sans)),
            },
        };
        if let Some(bmp) = self
            .atlas
            .get_or_rasterize(font_id, engine_arc.as_ref(), ch, px)
        {
            return Some(bmp);
        }
        // Fallback when a subsetted font lacks a requested glyph.
        FallbackFont.rasterize(ch, px)
    }

    pub fn atlas(&self) -> &GlyphAtlas {
        &self.atlas
    }

    pub fn atlas_mut(&mut self) -> &mut GlyphAtlas {
        &mut self.atlas
    }

    /// Preload warm UI glyphs into the atlas from `path` if `font_fingerprint` matches.
    pub fn load_warm_cache(&mut self, path: &Path, font_fingerprint: u64) -> usize {
        self.atlas.load_warm_cache(path, font_fingerprint)
    }

    /// Persist up to `max_entries` MRU glyphs from the atlas to `path`.
    pub fn save_warm_cache(
        &self,
        path: &Path,
        font_fingerprint: u64,
        max_entries: usize,
    ) -> std::io::Result<usize> {
        self.atlas.save_warm_cache(path, font_fingerprint, max_entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_atlas_warm_cache_roundtrip_and_fingerprint_invalidation() {
        let mut reg = FontRegistry::new_fallback();
        for ch in ['A', 'B', '中', '文'] {
            let _ = reg.glyph(FontFamily::Sans, 24.0, ch).expect("glyph");
        }
        let path = std::env::temp_dir().join(format!(
            "kindle-eink-glyph-cache-test-{}.bin",
            std::process::id()
        ));
        let saved = reg
            .save_warm_cache(&path, 0x1234_5678_9abc_def0, 64)
            .expect("save warm cache");
        assert_eq!(saved, 4);

        let mut cold = FontRegistry::new_fallback();
        // Wrong fingerprint must load 0 glyphs.
        assert_eq!(cold.load_warm_cache(&path, 0xdead_beef), 0);
        // Matching fingerprint loads all 4 glyphs and hits without rasterizing.
        assert_eq!(cold.load_warm_cache(&path, 0x1234_5678_9abc_def0), 4);
        let _ = cold.glyph(FontFamily::Sans, 24.0, '中').expect("cached hit");
        assert_eq!(cold.atlas().hits(), 1);
        assert_eq!(cold.atlas().misses(), 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn glyph_atlas_caches_hits_and_enforces_budget() {
        let mut atlas = GlyphAtlas::new(4096);
        let g1 = atlas
            .get_or_rasterize(FontId::SANS, &FallbackFont, 'A', 24.0)
            .expect("glyph A");
        assert!(g1.width > 0 && g1.height > 0);
        assert_eq!(atlas.misses(), 1);
        assert_eq!(atlas.hits(), 0);

        let _ = atlas
            .get_or_rasterize(FontId::SANS, &FallbackFont, 'A', 24.0)
            .expect("cached A");
        assert_eq!(atlas.hits(), 1);

        for ch in '!'..='~' {
            let _ = atlas.get_or_rasterize(FontId::SANS, &FallbackFont, ch, 32.0);
        }
        assert!(atlas.total_bytes() <= atlas.max_bytes());
    }

    #[cfg(feature = "skrifa-font")]
    #[test]
    fn skrifa_face_rasterizes_cjk_glyphs_from_startup_font() {
        let font_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/fonts/StartupSansSC.otf");
        let face = SkrifaFace::from_file(&font_path, 0).expect("load StartupSansSC.otf");

        // Verify GlyphMeasurer direct implementation and crisp CJK rasterization.
        for ch in ['中', '读', '正', '在', '加', '载', 'A', '0'] {
            let adv = GlyphMeasurer::advance(&face, ch, 24.0);
            assert!(adv > 0.0, "zero advance for {ch:?}");

            let bmp = face.rasterize(ch, 24.0).expect("rasterize glyph");
            assert!(bmp.width > 0 && bmp.height > 0, "empty bitmap for {ch:?}");
            let ink_pixels = bmp.alpha.iter().filter(|&&a| a >= 128).count();
            assert!(ink_pixels > 4, "expected crisp ink pixels for {ch:?}");
        }

        // Verify size-adaptive stem darkening affects smaller sizes vs >=38px.
        let small = face.rasterize('中', 20.0).expect("20px");
        let large = face.rasterize('中', 44.0).expect("44px");
        assert!(large.height > small.height);

        // Verify kerning query is finite & safe (even on subsetted CJK fonts).
        assert!(FontFaceEngine::kerning(&face, 'A', 'V', 24.0).is_finite());
        assert_eq!(FontFaceEngine::kerning(&face, '中', '文', 24.0), 0.0);

        // Verify Serif stem darkening produces >= total alpha coverage than Sans at small sizes.
        let sans_bmp = face
            .rasterize_with_profile('中', 20.0, StemDarkeningProfile::Sans)
            .expect("sans 20px");
        let serif_bmp = face
            .rasterize_with_profile('中', 20.0, StemDarkeningProfile::Serif)
            .expect("serif 20px");
        let sans_sum: u64 = sans_bmp.alpha.iter().map(|&a| u64::from(a)).sum();
        let serif_sum: u64 = serif_bmp.alpha.iter().map(|&a| u64::from(a)).sum();
        assert!(
            serif_sum >= sans_sum,
            "expected Serif stem darkening sum ({serif_sum}) >= Sans ({sans_sum})"
        );
    }
}
