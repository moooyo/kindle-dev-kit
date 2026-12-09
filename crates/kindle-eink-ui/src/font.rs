//! Font engines (`SkrifaFace` + single-mmap `MmapSharedAsset` / `MmapFont`,
//! ordered multi-font fallback chains, zero-asset `FallbackFont`), an 8 MiB
//! bounded LRU [`GlyphAtlas`] with scoped invalidation & atomic `KGLC` warm
//! cache, and the unified [`SharedFontBundle`] loader.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(feature = "skrifa-font")]
use kindle_fonts::MmapSharedAsset;
use kindle_fonts::{FONTS_SUBDIR, SharedAssetStore};
use kindle_hw::storage_io::write_file_atomic;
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

/// Logical identifier for a registered font slot inside [`FontRegistry`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct FontId(pub u16);

impl FontId {
    pub const SANS: Self = Self(0);
    pub const SERIF: Self = Self(1);
    pub const SANS_BOLD: Self = Self(2);
    pub const SERIF_BOLD: Self = Self(3);
    pub const MONO: Self = Self(4);

    #[inline]
    pub const fn is_serif(self) -> bool {
        matches!(self.0, 1 | 3)
    }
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

    /// Return `true` iff this face defines a glyph for `ch` (used by
    /// [`FontRegistry`] to cascade through ordered multi-font fallback chains).
    #[inline]
    fn has_glyph(&self, _ch: char) -> bool {
        true
    }

    /// Single-lock lookup returning `Some(advance)` iff this face defines a
    /// glyph for `ch`, avoiding separate `has_glyph` + `advance` lock acquisitions.
    #[inline]
    fn advance_if_present(&self, ch: char, px: f32) -> Option<f32> {
        self.has_glyph(ch).then(|| self.advance(ch, px))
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
        let profile = StemDarkeningProfile::from_is_serif(font_id.is_serif());
        let bitmap = engine.rasterize_with_profile(ch, (key.px_q4 as f32) / 16.0, profile)?;
        let weight = bitmap.byte_weight();
        self.lru
            .insert(key, bitmap.clone(), weight, OversizePolicy::RemoveExisting);
        Some(bitmap)
    }

    /// Look up `(font_id, px, ch)` in the atlas, promoting it on hit; if
    /// absent, invoke `rasterize(px_f, profile)` and insert the resulting bitmap.
    pub fn get_or_insert_with(
        &mut self,
        font_id: FontId,
        ch: char,
        px: f32,
        rasterize: impl FnOnce(f32, StemDarkeningProfile) -> Option<GlyphBitmap>,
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
        let profile = StemDarkeningProfile::from_is_serif(font_id.is_serif());
        let bitmap = rasterize((key.px_q4 as f32) / 16.0, profile)?;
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

    /// Evict only cached glyphs belonging to `font_id`, keeping all other font
    /// families hot in the 8 MiB atlas (e.g. when a Stage-2 deferred serif face
    /// loads while Stage-1 sans UI glyphs remain cached).
    pub fn clear_font(&mut self, font_id: FontId) {
        let stale: Vec<GlyphKey> = self
            .lru
            .iter()
            .filter(|(k, _)| k.font_id == font_id)
            .map(|(k, _)| *k)
            .collect();
        for key in stale {
            self.lru.remove(&key);
        }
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
        write_file_atomic(path, &buf, 0o644, false)?;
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

    const UNICODE_GLYPH_CAP: usize = 16_384;
    const ADVANCE_CAP: usize = 32_768;
    const METRICS_CAP: usize = 128;
    const KERN_CAP: usize = 4_096;
    const HINTER_CACHE_SLOTS: usize = 8;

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
        SharedAsset(MmapSharedAsset),
        Owned(Arc<[u8]>),
    }

    impl FontBacking {
        #[inline]
        fn as_bytes(&self) -> &[u8] {
            match self {
                Self::Mmap(m) => m.as_bytes(),
                Self::SharedAsset(a) => a.as_bytes(),
                Self::Owned(b) => b,
            }
        }
    }

    struct SkrifaCache {
        ascii_glyphs: [Option<Option<GlyphId>>; 128],
        unicode_glyphs: WeightedLru<char, Option<GlyphId>>,
        advances: WeightedLru<(u16, u32), f32>,
        metrics_by_size: WeightedLru<u16, FontMetrics>,
        kern_pairs: WeightedLru<(u32, u32), i16>,
        units_per_em: u16,
        gpos_kern_lookups: Option<Vec<u16>>,
        /// MRU-ordered multi-size hinting instance cache (up to 8 sizes) to
        /// prevent per-frame hinter thrashing between title/body/footer sizes.
        hinters: Vec<(u16, HintingInstance)>,
        rasterizer: BoundedRasterizer,
    }

    impl SkrifaCache {
        fn new() -> Self {
            Self {
                ascii_glyphs: [None; 128],
                unicode_glyphs: WeightedLru::new(UNICODE_GLYPH_CAP, Some(UNICODE_GLYPH_CAP)),
                advances: WeightedLru::new(ADVANCE_CAP, Some(ADVANCE_CAP)),
                metrics_by_size: WeightedLru::new(METRICS_CAP, Some(METRICS_CAP)),
                kern_pairs: WeightedLru::new(KERN_CAP, Some(KERN_CAP)),
                units_per_em: 0,
                gpos_kern_lookups: None,
                hinters: Vec::with_capacity(HINTER_CACHE_SLOTS),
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

        /// Construct a [`SkrifaFace`] backed directly by an already-mapped
        /// [`kindle_fonts::MmapSharedAsset`] without double-`mmap`ing the font.
        pub fn from_mapped_asset(
            asset: MmapSharedAsset,
            face_index: u32,
        ) -> io::Result<Self> {
            if asset.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "shared font asset is empty",
                ));
            }
            FontRef::from_index(asset.as_bytes(), face_index)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?;
            Ok(Self {
                backing: FontBacking::SharedAsset(asset),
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
            cache
                .unicode_glyphs
                .insert(ch, mapped, 1, OversizePolicy::RemoveExisting);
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
            cache
                .advances
                .insert(key, adv, 1, OversizePolicy::RemoveExisting);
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
            cache
                .kern_pairs
                .insert(key, fu, 1, OversizePolicy::RemoveExisting);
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

            let has_hinter = if let Some(pos) = cache.hinters.iter().position(|(k, _)| *k == px_q4)
            {
                if pos > 0 {
                    cache.hinters[..=pos].rotate_right(1);
                }
                true
            } else if cache.hinters.len() < HINTER_CACHE_SLOTS {
                if let Ok(inst) = HintingInstance::new(&outlines, size, location, options) {
                    cache.hinters.insert(0, (px_q4, inst));
                    true
                } else {
                    false
                }
            } else if let Some((_, mut recycled)) = cache.hinters.pop() {
                if recycled
                    .reconfigure(&outlines, size, location, options)
                    .is_ok()
                {
                    cache.hinters.insert(0, (px_q4, recycled));
                    true
                } else {
                    false
                }
            } else {
                false
            };

            let cache_ref = &mut *cache;
            cache_ref.rasterizer.clear();
            let draw_result = if has_hinter
                && let Some((_, hinter)) = cache_ref.hinters.first()
            {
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

        fn advance_if_present(&self, ch: char, px: f32) -> Option<f32> {
            if ch == '\r' || ch == '\n' {
                return Some(0.0);
            }
            let font = self.font_ref()?;
            let mut cache = self.cache.lock().ok()?;
            Self::lookup_glyph_id(&font, &mut cache, ch)?;
            Some(Self::lookup_advance(&font, &mut cache, ch, px))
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
            cache
                .metrics_by_size
                .insert(px_q4, out, 1, OversizePolicy::RemoveExisting);
            out
        }

        fn has_glyph(&self, ch: char) -> bool {
            if ch == '\r' || ch == '\n' {
                return true;
            }
            let Some(font) = self.font_ref() else {
                return false;
            };
            let Ok(mut cache) = self.cache.lock() else {
                return false;
            };
            Self::lookup_glyph_id(&font, &mut cache, ch).is_some()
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

/// Registry owning ordered multi-font fallback chains for Sans, Serif,
/// optional Bold/Mono slots, global fallbacks, and the shared 8 MiB
/// [`GlyphAtlas`].
pub struct FontRegistry {
    sans: Vec<Arc<dyn FontFaceEngine>>,
    serif: Vec<Arc<dyn FontFaceEngine>>,
    sans_bold: Vec<Arc<dyn FontFaceEngine>>,
    serif_bold: Vec<Arc<dyn FontFaceEngine>>,
    mono: Vec<Arc<dyn FontFaceEngine>>,
    fallbacks: Vec<Arc<dyn FontFaceEngine>>,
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
            sans: vec![Arc::new(FallbackFont)],
            serif: Vec::new(),
            sans_bold: Vec::new(),
            serif_bold: Vec::new(),
            mono: Vec::new(),
            fallbacks: Vec::new(),
            atlas: GlyphAtlas::default(),
        }
    }

    pub fn with_atlas_budget(mut self, max_bytes: usize) -> Self {
        self.atlas = GlyphAtlas::new(max_bytes);
        self
    }

    pub fn with_sans(mut self, face: Arc<dyn FontFaceEngine>) -> Self {
        self.set_sans(face);
        self
    }

    pub fn with_serif(mut self, face: Arc<dyn FontFaceEngine>) -> Self {
        self.set_serif(face);
        self
    }

    pub fn with_sans_bold(mut self, face: Arc<dyn FontFaceEngine>) -> Self {
        self.set_sans_bold(face);
        self
    }

    pub fn with_serif_bold(mut self, face: Arc<dyn FontFaceEngine>) -> Self {
        self.set_serif_bold(face);
        self
    }

    pub fn with_mono(mut self, face: Arc<dyn FontFaceEngine>) -> Self {
        self.set_mono(face);
        self
    }

    /// Replace the primary Sans face, evicting only `FontId::SANS` glyphs from
    /// the atlas so cached Serif/Bold/Mono glyphs stay warm.
    pub fn set_sans(&mut self, face: Arc<dyn FontFaceEngine>) {
        self.sans.clear();
        self.sans.push(face);
        self.atlas.clear_font(FontId::SANS);
    }

    /// Replace the primary Serif face, evicting only `FontId::SERIF` glyphs
    /// from the atlas so Stage-1 Sans UI glyphs remain hot.
    pub fn set_serif(&mut self, face: Arc<dyn FontFaceEngine>) {
        self.serif.clear();
        self.serif.push(face);
        self.atlas.clear_font(FontId::SERIF);
    }

    /// Register a dedicated Sans Bold face (avoids synthetic double-strike bold).
    pub fn set_sans_bold(&mut self, face: Arc<dyn FontFaceEngine>) {
        self.sans_bold.clear();
        self.sans_bold.push(face);
        self.atlas.clear_font(FontId::SANS_BOLD);
    }

    /// Register a dedicated Serif Bold face (avoids synthetic double-strike bold).
    pub fn set_serif_bold(&mut self, face: Arc<dyn FontFaceEngine>) {
        self.serif_bold.clear();
        self.serif_bold.push(face);
        self.atlas.clear_font(FontId::SERIF_BOLD);
    }

    /// Register a dedicated Monospace face.
    pub fn set_mono(&mut self, face: Arc<dyn FontFaceEngine>) {
        self.mono.clear();
        self.mono.push(face);
        self.atlas.clear_font(FontId::MONO);
    }

    /// Replace the entire ordered fallback chain for `family`, evicting only
    /// that family's cached glyphs.
    pub fn set_chain(&mut self, family: FontFamily, faces: Vec<Arc<dyn FontFaceEngine>>) {
        match family {
            FontFamily::Sans => {
                self.sans = if faces.is_empty() {
                    vec![Arc::new(FallbackFont)]
                } else {
                    faces
                };
                self.atlas.clear_font(FontId::SANS);
            }
            FontFamily::Serif => {
                self.serif = faces;
                self.atlas.clear_font(FontId::SERIF);
            }
        }
    }

    /// Append a fallback face to the ordered chain for `family` (e.g. a CJK or
    /// symbol supplemental font behind a Latin/subsetted primary face).
    pub fn add_fallback(&mut self, family: FontFamily, face: Arc<dyn FontFaceEngine>) {
        match family {
            FontFamily::Sans => {
                self.sans.push(face);
                self.atlas.clear_font(FontId::SANS);
            }
            FontFamily::Serif => {
                if self.serif.is_empty() {
                    self.serif.extend(self.sans.iter().cloned());
                }
                self.serif.push(face);
                self.atlas.clear_font(FontId::SERIF);
            }
        }
    }

    /// Append a global fallback face consulted after every family chain before
    /// falling back to geometric [`FallbackFont`].
    pub fn add_global_fallback(&mut self, face: Arc<dyn FontFaceEngine>) {
        self.fallbacks.push(face);
        self.atlas.clear();
    }

    /// Return `true` iff a dedicated bold face chain is registered for `family`.
    #[inline]
    pub fn has_bold_face(&self, family: FontFamily) -> bool {
        match family {
            FontFamily::Sans => !self.sans_bold.is_empty(),
            FontFamily::Serif => !self.serif_bold.is_empty(),
        }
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
    fn resolve_chain(&self, family: FontFamily, bold: bool) -> (FontId, &[Arc<dyn FontFaceEngine>]) {
        if bold {
            match family {
                FontFamily::Sans if !self.sans_bold.is_empty() => {
                    return (FontId::SANS_BOLD, &self.sans_bold);
                }
                FontFamily::Serif if !self.serif_bold.is_empty() => {
                    return (FontId::SERIF_BOLD, &self.serif_bold);
                }
                _ => {}
            }
        }
        match family {
            FontFamily::Sans => (FontId::SANS, &self.sans),
            FontFamily::Serif => {
                if !self.serif.is_empty() {
                    (FontId::SERIF, &self.serif)
                } else {
                    (FontId::SANS, &self.sans)
                }
            }
        }
    }

    #[inline]
    fn pick_face_for_char<'a>(
        primary: &'a [Arc<dyn FontFaceEngine>],
        fallbacks: &'a [Arc<dyn FontFaceEngine>],
        ch: char,
    ) -> Option<&'a dyn FontFaceEngine> {
        for face in primary.iter().chain(fallbacks.iter()) {
            if face.has_glyph(ch) {
                return Some(face.as_ref());
            }
        }
        None
    }

    #[inline]
    pub fn face(&self, family: FontFamily) -> (FontId, &dyn FontFaceEngine) {
        let (id, chain) = self.resolve_chain(family, false);
        let primary = chain
            .first()
            .map(Arc::as_ref)
            .unwrap_or(&FallbackFont as &dyn FontFaceEngine);
        (id, primary)
    }

    #[inline]
    pub fn advance(&self, family: FontFamily, px: f32, ch: char) -> f32 {
        self.advance_styled(family, false, px, ch)
    }

    #[inline]
    pub fn advance_styled(&self, family: FontFamily, bold: bool, px: f32, ch: char) -> f32 {
        let (font_id, chain) = self.resolve_chain(family, bold);
        if let Some(adv) = self.atlas.peek_advance(font_id, ch, px) {
            return adv;
        }
        match Self::pick_face_for_char(chain, &self.fallbacks, ch) {
            Some(face) => face.advance(ch, px),
            None => FontFaceEngine::advance(&FallbackFont, ch, px),
        }
    }

    /// Horizontal pair kerning adjustment in physical pixels between `left` and
    /// `right` at pixel size `px`.
    #[inline]
    pub fn kerning(&self, family: FontFamily, px: f32, left: char, right: char) -> f32 {
        self.kerning_styled(family, false, left, right, px)
    }

    /// Horizontal pair kerning adjustment for a styled `(family, bold)` run.
    #[inline]
    pub fn kerning_styled(
        &self,
        family: FontFamily,
        bold: bool,
        left: char,
        right: char,
        px: f32,
    ) -> f32 {
        let (_, chain) = self.resolve_chain(family, bold);
        for face in chain.iter().chain(self.fallbacks.iter()) {
            if face.has_glyph(left) && face.has_glyph(right) {
                return face.kerning(left, right, px);
            }
        }
        0.0
    }

    #[inline]
    pub fn metrics(&self, family: FontFamily, px: f32) -> FontMetrics {
        self.face(family).1.metrics(px)
    }

    /// Measure the total horizontal advance width of a single-line string.
    pub fn measure_text(&self, family: FontFamily, px: f32, text: &str) -> f32 {
        self.measure_text_styled(family, false, px, text)
    }

    /// Measure the total horizontal advance width of a styled single-line string,
    /// including kerning adjustments so measured width matches rendered output.
    pub fn measure_text_styled(
        &self,
        family: FontFamily,
        bold: bool,
        px: f32,
        text: &str,
    ) -> f32 {
        let (font_id, chain) = self.resolve_chain(family, bold);
        let mut width = 0.0_f32;
        let mut prev: Option<char> = None;
        for ch in text.chars() {
            if let Some(p) = prev {
                width += self.kerning_styled(family, bold, p, ch, px);
            }
            width += self.atlas.peek_advance(font_id, ch, px).unwrap_or_else(|| {
                for face in chain.iter().chain(self.fallbacks.iter()) {
                    if let Some(adv) = face.advance_if_present(ch, px) {
                        return adv;
                    }
                }
                FontFaceEngine::advance(&FallbackFont, ch, px)
            });
            prev = Some(ch);
        }
        width
    }

    /// Fetch or rasterize a glyph into the bounded [`GlyphAtlas`], cascading
    /// through the ordered fallback chain for `family` before falling back to
    /// [`FallbackFont`].
    pub fn glyph(&mut self, family: FontFamily, px: f32, ch: char) -> Option<GlyphBitmap> {
        self.glyph_styled(family, false, px, ch)
    }

    /// Fetch or rasterize a glyph for `(family, bold)`, preferring any
    /// registered bold face chain when `bold == true`.
    pub fn glyph_styled(
        &mut self,
        family: FontFamily,
        bold: bool,
        px: f32,
        ch: char,
    ) -> Option<GlyphBitmap> {
        let font_id = if bold {
            match family {
                FontFamily::Sans if !self.sans_bold.is_empty() => FontId::SANS_BOLD,
                FontFamily::Serif if !self.serif_bold.is_empty() => FontId::SERIF_BOLD,
                FontFamily::Serif if !self.serif.is_empty() => FontId::SERIF,
                _ => FontId::SANS,
            }
        } else {
            match family {
                FontFamily::Sans => FontId::SANS,
                FontFamily::Serif if !self.serif.is_empty() => FontId::SERIF,
                FontFamily::Serif => FontId::SANS,
            }
        };

        let chain: &[Arc<dyn FontFaceEngine>] = match font_id {
            FontId::SANS_BOLD => &self.sans_bold,
            FontId::SERIF_BOLD => &self.serif_bold,
            FontId::SERIF => &self.serif,
            _ => &self.sans,
        };
        let fallbacks = &self.fallbacks;

        self.atlas.get_or_insert_with(font_id, ch, px, |px_f, profile| {
            for face in chain.iter().chain(fallbacks.iter()) {
                if !face.has_glyph(ch) {
                    continue;
                }
                if let Some(bmp) = face.rasterize_with_profile(ch, px_f, profile) {
                    return Some(bmp);
                }
            }
            FallbackFont.rasterize(ch, px_f)
        })
    }

    /// Fetch or rasterize a glyph from the registered Monospace chain (falling
    /// back to Sans when no monospace face is configured).
    pub fn glyph_mono(&mut self, px: f32, ch: char) -> Option<GlyphBitmap> {
        if self.mono.is_empty() {
            return self.glyph(FontFamily::Sans, px, ch);
        }
        let chain = &self.mono;
        let fallbacks = &self.fallbacks;
        self.atlas
            .get_or_insert_with(FontId::MONO, ch, px, |px_f, profile| {
                for face in chain.iter().chain(fallbacks.iter()) {
                    if !face.has_glyph(ch) {
                        continue;
                    }
                    if let Some(bmp) = face.rasterize_with_profile(ch, px_f, profile) {
                        return Some(bmp);
                    }
                }
                FallbackFont.rasterize(ch, px_f)
            })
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

/// Compute a deterministic 64-bit FNV-1a fingerprint from font file paths and
/// byte lengths (zero file-content reads) for `KGLC` warm-cache validation.
pub fn compute_font_fingerprint(paths: &[Option<&Path>]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    for opt in paths {
        match opt {
            Some(p) => {
                feed(p.to_string_lossy().as_bytes());
                let len = fs::metadata(p).map_or(0u64, |m| m.len());
                feed(&len.to_le_bytes());
            }
            None => feed(&[0u8]),
        }
    }
    h
}

const TLS_ADVANCE_SLOTS: usize = 4096;
const TLS_KERN_SLOTS: usize = 1024;

static NEXT_MEASURER_FACE_ID: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(1);

#[inline]
fn next_measurer_face_id() -> u32 {
    loop {
        let id = NEXT_MEASURER_FACE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TlsAdvanceEntry {
    face_id: u32,
    ch: u32,
    advance: f32,
    px_q4: u16,
    _pad: u16,
}

impl TlsAdvanceEntry {
    const EMPTY: Self = Self {
        face_id: 0,
        ch: 0,
        advance: 0.0,
        px_q4: 0,
        _pad: 0,
    };
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TlsKernEntry {
    face_id: u32,
    left: u32,
    right: u32,
    kern: f32,
    px_q4: u16,
    _pad: u16,
}

impl TlsKernEntry {
    const EMPTY: Self = Self {
        face_id: 0,
        left: 0,
        right: 0,
        kern: 0.0,
        px_q4: 0,
        _pad: 0,
    };
}

struct GlyphMetricsTlsCache {
    advances: Box<[TlsAdvanceEntry]>,
    kerns: Box<[TlsKernEntry]>,
}

impl GlyphMetricsTlsCache {
    fn new() -> Self {
        Self {
            advances: vec![TlsAdvanceEntry::EMPTY; TLS_ADVANCE_SLOTS].into_boxed_slice(),
            kerns: vec![TlsKernEntry::EMPTY; TLS_KERN_SLOTS].into_boxed_slice(),
        }
    }
}

thread_local! {
    static GLYPH_METRICS_TLS: std::cell::RefCell<GlyphMetricsTlsCache> =
        std::cell::RefCell::new(GlyphMetricsTlsCache::new());
}

#[inline]
fn tls_advance_slot(face_id: u32, px_q4: u16, ch: u32) -> usize {
    let mut h = u64::from(face_id).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (u64::from(px_q4) << 21)
        ^ u64::from(ch).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 27;
    (h as usize) & (TLS_ADVANCE_SLOTS - 1)
}

#[inline]
fn tls_kern_slot(face_id: u32, px_q4: u16, left: u32, right: u32) -> usize {
    let mut h = u64::from(face_id).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (u64::from(px_q4) << 21)
        ^ (u64::from(left) << 11)
        ^ u64::from(right).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 27;
    (h as usize) & (TLS_KERN_SLOTS - 1)
}

/// Shared [`kindle_text_layout::GlyphMeasurer`] backed by the exact same
/// `Arc<dyn FontFaceEngine>` faces registered in [`FontRegistry`], keeping UI
/// rendering and book pagination metrics bit-identical.
///
/// Uses a lock-free thread-local direct-mapped cache keyed by
/// `(face_id, px_q4, char)` / `(face_id, px_q4, left, right)` so chapter
/// pagination avoids acquiring `Mutex<SkrifaCache>` and re-parsing
/// `FontRef::from_index` on every character while remaining `Send + Sync`.
#[derive(Clone)]
pub struct SharedGlyphMeasurer {
    sans: Arc<dyn FontFaceEngine>,
    serif: Arc<dyn FontFaceEngine>,
    sans_id: u32,
    serif_id: u32,
    active_family: FontFamily,
}

impl Default for SharedGlyphMeasurer {
    fn default() -> Self {
        let fb: Arc<dyn FontFaceEngine> = Arc::new(FallbackFont);
        let id = next_measurer_face_id();
        Self {
            sans: Arc::clone(&fb),
            serif: fb,
            sans_id: id,
            serif_id: id,
            active_family: FontFamily::Serif,
        }
    }
}

impl SharedGlyphMeasurer {
    pub fn new(sans: Arc<dyn FontFaceEngine>, serif: Arc<dyn FontFaceEngine>) -> Self {
        Self {
            sans,
            serif,
            sans_id: next_measurer_face_id(),
            serif_id: next_measurer_face_id(),
            active_family: FontFamily::Serif,
        }
    }

    pub fn for_family(&self, family: FontFamily) -> Self {
        Self {
            sans: Arc::clone(&self.sans),
            serif: Arc::clone(&self.serif),
            sans_id: self.sans_id,
            serif_id: self.serif_id,
            active_family: family,
        }
    }

    pub fn set_sans(&mut self, face: Arc<dyn FontFaceEngine>) {
        self.sans = face;
        self.sans_id = next_measurer_face_id();
    }

    pub fn set_serif(&mut self, face: Arc<dyn FontFaceEngine>) {
        self.serif = face;
        self.serif_id = next_measurer_face_id();
    }

    pub fn sans_face(&self) -> Arc<dyn FontFaceEngine> {
        Arc::clone(&self.sans)
    }

    pub fn serif_face(&self) -> Arc<dyn FontFaceEngine> {
        Arc::clone(&self.serif)
    }

    #[inline]
    fn active_face(&self) -> (&dyn FontFaceEngine, u32) {
        match self.active_family {
            FontFamily::Sans => (self.sans.as_ref(), self.sans_id),
            FontFamily::Serif => (self.serif.as_ref(), self.serif_id),
        }
    }
}

impl GlyphMeasurer for SharedGlyphMeasurer {
    #[inline]
    fn advance(&self, ch: char, font_size: f32) -> f32 {
        if ch == '\r' || ch == '\n' {
            return 0.0;
        }
        let (face, face_id) = self.active_face();
        if !font_size.is_finite() || !(1.0..=4095.0).contains(&font_size) {
            return face.advance(ch, font_size);
        }
        let px_q4 = quantize_px_q4(font_size);
        let ch_u32 = ch as u32;
        let slot = tls_advance_slot(face_id, px_q4, ch_u32);
        let hit = GLYPH_METRICS_TLS
            .try_with(|cell| {
                let cache = cell.try_borrow().ok()?;
                let entry = cache.advances[slot];
                if entry.face_id == face_id && entry.px_q4 == px_q4 && entry.ch == ch_u32 {
                    Some(entry.advance)
                } else {
                    None
                }
            })
            .ok()
            .flatten();
        if let Some(adv) = hit {
            return adv;
        }
        let adv = face.advance(ch, font_size);
        let _ = GLYPH_METRICS_TLS.try_with(|cell| {
            if let Ok(mut cache) = cell.try_borrow_mut() {
                cache.advances[slot] = TlsAdvanceEntry {
                    face_id,
                    ch: ch_u32,
                    advance: adv,
                    px_q4,
                    _pad: 0,
                };
            }
        });
        adv
    }

    #[inline]
    fn kerning(&self, left: char, right: char, font_size: f32) -> f32 {
        let lcp = left as u32;
        let rcp = right as u32;
        if (0x4E00..=0x9FFF).contains(&lcp) && (0x4E00..=0x9FFF).contains(&rcp) {
            return 0.0;
        }
        let (face, face_id) = self.active_face();
        if !font_size.is_finite() || !(1.0..=4095.0).contains(&font_size) {
            return face.kerning(left, right, font_size);
        }
        let px_q4 = quantize_px_q4(font_size);
        let slot = tls_kern_slot(face_id, px_q4, lcp, rcp);
        let hit = GLYPH_METRICS_TLS
            .try_with(|cell| {
                let cache = cell.try_borrow().ok()?;
                let entry = cache.kerns[slot];
                if entry.face_id == face_id
                    && entry.px_q4 == px_q4
                    && entry.left == lcp
                    && entry.right == rcp
                {
                    Some(entry.kern)
                } else {
                    None
                }
            })
            .ok()
            .flatten();
        if let Some(kern) = hit {
            return kern;
        }
        let kern = face.kerning(left, right, font_size);
        let _ = GLYPH_METRICS_TLS.try_with(|cell| {
            if let Ok(mut cache) = cell.try_borrow_mut() {
                cache.kerns[slot] = TlsKernEntry {
                    face_id,
                    left: lcp,
                    right: rcp,
                    kern,
                    px_q4,
                    _pad: 0,
                };
            }
        });
        kern
    }
}

/// Unified single-`mmap` shared font bundle for Kindle applications.
///
/// Opens fonts directly from `/var/local/kindle-shared` (or a per-app fallback
/// directory) via [`kindle_fonts::SharedAssetStore`] + single-mapping
/// [`SkrifaFace::from_mapped_asset`], avoiding redundant OTF repacking/writes
/// on normal boots and providing persistent `KGLC` warm-cache helpers.
pub struct SharedFontBundle {
    pub store_root: PathBuf,
    pub data_dir: PathBuf,
    pub sans_path: Option<PathBuf>,
    pub serif_path: Option<PathBuf>,
    pub font_fingerprint: u64,
    pub sans_face: Arc<dyn FontFaceEngine>,
    pub serif_face: Arc<dyn FontFaceEngine>,
    pub default_serif_face: Arc<dyn FontFaceEngine>,
    pub measurer: SharedGlyphMeasurer,
}

impl SharedFontBundle {
    /// Open a font file via a single `MAP_SHARED` + `MADV_RANDOM` mapping
    /// (`MmapSharedAsset` -> `SkrifaFace::from_mapped_asset`).
    pub fn open_face(
        path: &Path,
        stem_profile: StemDarkeningProfile,
    ) -> Option<Arc<dyn FontFaceEngine>> {
        #[cfg(feature = "skrifa-font")]
        {
            let asset = MmapSharedAsset::open(path, true).ok()?;
            let face = SkrifaFace::from_mapped_asset(asset, 0)
                .ok()?
                .with_stem_profile(stem_profile);
            Some(Arc::new(face))
        }
        #[cfg(not(feature = "skrifa-font"))]
        {
            let _ = (path, stem_profile);
            None
        }
    }

    /// Construct a bundle directly from already-resolved font paths without
    /// touching or repacking any files on disk.
    pub fn from_paths(
        data_dir: &Path,
        store_root: PathBuf,
        sans_path: Option<PathBuf>,
        serif_path: Option<PathBuf>,
    ) -> Self {
        let sans_face: Arc<dyn FontFaceEngine> = sans_path
            .as_deref()
            .and_then(|p| Self::open_face(p, StemDarkeningProfile::Sans))
            .unwrap_or_else(|| Arc::new(FallbackFont));

        let serif_face: Arc<dyn FontFaceEngine> = serif_path
            .as_deref()
            .and_then(|p| Self::open_face(p, StemDarkeningProfile::Serif))
            .unwrap_or_else(|| Arc::clone(&sans_face));

        let font_fingerprint =
            compute_font_fingerprint(&[sans_path.as_deref(), serif_path.as_deref()]);
        let measurer = SharedGlyphMeasurer::new(Arc::clone(&sans_face), Arc::clone(&serif_face));

        Self {
            store_root,
            data_dir: data_dir.to_path_buf(),
            sans_path,
            serif_path,
            font_fingerprint,
            sans_face,
            default_serif_face: Arc::clone(&serif_face),
            serif_face,
            measurer,
        }
    }

    /// Resolve Sans and Serif fonts from `/var/local/kindle-shared` (falling
    /// back to `<data_dir>/shared-fonts`), reusing already-installed versioned
    /// files on disk with ZERO OTF repacking or disk writes on normal boots.
    ///
    /// Small embedded startup subsets (`< MIN_FULL_CJK_FONT_BYTES`) passed for
    /// full CJK stems (`Noto*`) are NEVER written under the full stem in
    /// `/var/local/kindle-shared`; they are stored privately under
    /// `<data_dir>/shared-fonts/fonts/StartupSansSC-Regular.<hash>.otf` so they
    /// cannot poison other apps' full-font lookups.
    pub fn load_from_shared_store(
        data_dir: &Path,
        sans_stem: &str,
        serif_stem: &str,
        sans_embedded: Option<&[u8]>,
        serif_embedded: Option<&[u8]>,
    ) -> Self {
        Self::load_from_stores(
            &SharedAssetStore::default(),
            data_dir,
            sans_stem,
            serif_stem,
            sans_embedded,
            serif_embedded,
        )
    }

    /// Resolve full Sans and Serif fonts from `/var/local/kindle-shared` (or
    /// `<data_dir>/shared-fonts`), falling back to an embedded startup-subset
    /// Sans font stored strictly under `StartupSansSC-Regular` in the per-app
    /// fallback store when the full shared font pack is not installed yet.
    pub fn load_from_shared_store_with_startup_fallback(
        data_dir: &Path,
        sans_stem: &str,
        serif_stem: &str,
        startup_subset_sans: Option<&[u8]>,
    ) -> Self {
        Self::load_from_stores(
            &SharedAssetStore::default(),
            data_dir,
            sans_stem,
            serif_stem,
            startup_subset_sans,
            None,
        )
    }

    fn load_from_stores(
        primary: &SharedAssetStore,
        data_dir: &Path,
        sans_stem: &str,
        serif_stem: &str,
        sans_embedded: Option<&[u8]>,
        serif_embedded: Option<&[u8]>,
    ) -> Self {
        use kindle_fonts::{MIN_FULL_CJK_FONT_BYTES, STARTUP_SUBSET_SANS_STEM};

        let fallback_root = data_dir.join("shared-fonts");
        let fallback = SharedAssetStore::with_min_free_bytes(&fallback_root, 0);

        let resolve_one = |stem: &str, embedded: Option<&[u8]>| -> (PathBuf, Option<PathBuf>) {
            let expects_full_cjk = stem.starts_with("Noto");
            let min_full = if expects_full_cjk {
                MIN_FULL_CJK_FONT_BYTES
            } else {
                1
            };

            // 1. Prefer full-size installed font in `/var/local/kindle-shared`.
            if let Ok(Some(existing)) =
                primary.find_existing_with_min_bytes(FONTS_SUBDIR, stem, "otf", min_full)
            {
                return (primary.root().to_path_buf(), Some(existing));
            }
            // 2. Prefer full-size installed font in per-app fallback store.
            if let Ok(Some(existing)) =
                fallback.find_existing_with_min_bytes(FONTS_SUBDIR, stem, "otf", min_full)
            {
                return (fallback_root.clone(), Some(existing));
            }
            // 3. First-time install when missing and embedded bytes provided.
            if let Some(raw) = embedded {
                let is_startup_subset =
                    expects_full_cjk && (raw.len() as u64) < MIN_FULL_CJK_FONT_BYTES;
                if is_startup_subset {
                    // Never pollute `/var/local/kindle-shared` or the full Noto stem with a small subset.
                    if let Ok(entry) =
                        fallback.ensure_repacked_otf(STARTUP_SUBSET_SANS_STEM, raw)
                    {
                        return (fallback_root.clone(), Some(entry.path));
                    }
                } else {
                    if let Ok(entry) = primary.ensure_repacked_otf(stem, raw) {
                        return (primary.root().to_path_buf(), Some(entry.path));
                    }
                    if let Ok(entry) = fallback.ensure_repacked_otf(stem, raw) {
                        return (fallback_root.clone(), Some(entry.path));
                    }
                }
            }
            // 4. Last-resort read-only lookup for any existing subset in fallback/primary.
            if expects_full_cjk {
                if let Ok(Some(existing)) =
                    fallback.find_existing(FONTS_SUBDIR, STARTUP_SUBSET_SANS_STEM, "otf")
                {
                    return (fallback_root.clone(), Some(existing));
                }
                if let Ok(Some(existing)) = primary.find_existing(FONTS_SUBDIR, stem, "otf") {
                    return (primary.root().to_path_buf(), Some(existing));
                }
                if let Ok(Some(existing)) = fallback.find_existing(FONTS_SUBDIR, stem, "otf") {
                    return (fallback_root.clone(), Some(existing));
                }
            }
            (fallback_root.clone(), None)
        };

        let (root_sans, sans_path) = resolve_one(sans_stem, sans_embedded);
        let (root_serif, serif_path) = resolve_one(serif_stem, serif_embedded);
        let store_root = if sans_path.is_some() {
            root_sans
        } else {
            root_serif
        };

        Self::from_paths(data_dir, store_root, sans_path, serif_path)
    }

    /// Default persistent `KGLC` warm-glyph cache path under `data_dir`.
    pub fn warm_cache_path(&self) -> PathBuf {
        self.data_dir.join("eink-glyph-cache.bin")
    }

    /// Build a [`FontRegistry`] populated with this bundle's Sans and Serif
    /// faces (or an optional user-selected `custom_serif_path`), preloading the
    /// persistent `KGLC` warm glyph cache when using the bundled faces.
    pub fn build_registry(&self, custom_serif_path: Option<&Path>) -> FontRegistry {
        let mut reg = FontRegistry::new_fallback();
        reg.set_sans(Arc::clone(&self.sans_face));
        let custom = custom_serif_path
            .and_then(|p| Self::open_face(p, StemDarkeningProfile::Serif));
        let uses_custom = custom.is_some();
        let serif = custom.unwrap_or_else(|| Arc::clone(&self.serif_face));
        reg.set_serif(serif);
        if !uses_custom && self.font_fingerprint != 0 {
            let _ = reg.load_warm_cache(&self.warm_cache_path(), self.font_fingerprint);
        }
        reg
    }

    /// Swap the active reader Serif face to `custom_serif_path` (or restore
    /// `default_serif_face` when `None`), updating both `measurer` and `registry`
    /// with scoped Serif-only atlas invalidation.
    pub fn set_reader_serif_path(
        &mut self,
        registry: &mut FontRegistry,
        custom_serif_path: Option<&Path>,
    ) {
        let next_serif = custom_serif_path
            .and_then(|p| Self::open_face(p, StemDarkeningProfile::Serif))
            .unwrap_or_else(|| Arc::clone(&self.default_serif_face));
        self.serif_face = Arc::clone(&next_serif);
        self.measurer.set_serif(Arc::clone(&next_serif));
        registry.set_serif(next_serif);
    }

    /// Persist up to `max_entries` MRU glyphs from `registry` atomically into
    /// [`Self::warm_cache_path`].
    pub fn save_warm_cache(
        &self,
        registry: &FontRegistry,
        max_entries: usize,
    ) -> io::Result<usize> {
        registry.save_warm_cache(&self.warm_cache_path(), self.font_fingerprint, max_entries)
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

        // Exercise single-mmap `SkrifaFace::from_mapped_asset` and multi-size hinter LRU.
        let canonical_font_path = std::fs::canonicalize(&font_path).expect("canonicalize font");
        let shared_asset = MmapSharedAsset::open(&canonical_font_path, true).expect("shared mmap");
        let mapped_face = SkrifaFace::from_mapped_asset(shared_asset, 0).expect("from_mapped_asset");
        for sz in [14.0_f32, 16.0, 18.0, 20.0, 24.0, 28.0, 32.0, 36.0, 44.0] {
            let bmp = mapped_face.rasterize('中', sz).expect("multi-size rasterize");
            assert!(bmp.width > 0 && bmp.height > 0);
        }
        assert!(mapped_face.has_glyph('中'));
        assert!(!mapped_face.has_glyph('\u{1F600}'));
    }

    #[test]
    fn fallback_chain_cascades_and_scoped_invalidation_preserves_other_families() {
        struct SubsetFace {
            only_ascii: bool,
            advance_scale: f32,
        }
        impl FontFaceEngine for SubsetFace {
            fn has_glyph(&self, ch: char) -> bool {
                if self.only_ascii { ch.is_ascii() } else { !ch.is_ascii() }
            }
            fn advance(&self, _ch: char, px: f32) -> f32 {
                px * self.advance_scale
            }
            fn metrics(&self, px: f32) -> FontMetrics {
                FontMetrics::fallback_for_px(px)
            }
            fn rasterize(&self, ch: char, px: f32) -> Option<GlyphBitmap> {
                if !self.has_glyph(ch) {
                    return None;
                }
                Some(GlyphBitmap {
                    width: 4,
                    height: 4,
                    bearing_x: 0,
                    bearing_y: 4,
                    advance_x: px * self.advance_scale,
                    alpha: Arc::from([255u8; 16]),
                })
            }
        }

        let mut reg = FontRegistry::new_fallback();
        reg.set_chain(
            FontFamily::Sans,
            vec![
                Arc::new(SubsetFace { only_ascii: true, advance_scale: 0.6 }),
                Arc::new(SubsetFace { only_ascii: false, advance_scale: 1.1 }),
            ],
        );
        let a = reg.glyph(FontFamily::Sans, 20.0, 'A').expect("ascii from face 0");
        let cjk = reg.glyph(FontFamily::Sans, 20.0, '中').expect("cjk from face 1");
        assert!((a.advance_x - 12.0).abs() < 0.01);
        assert!((cjk.advance_x - 22.0).abs() < 0.01);
        assert_eq!(reg.atlas().len(), 2);

        // Installing Stage-2 Serif must NOT evict already-warm Stage-1 Sans glyphs!
        reg.set_serif(Arc::new(FallbackFont));
        assert_eq!(reg.atlas().len(), 2);
        let hits_before = reg.atlas().hits();
        let _ = reg.glyph(FontFamily::Sans, 20.0, 'A').expect("still cached");
        assert_eq!(reg.atlas().hits(), hits_before + 1);
    }

    #[test]
    fn startup_subset_never_poisons_shared_noto_stem_and_full_font_wins() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "kdk-font-poison-{}-{nonce}",
            std::process::id()
        ));
        let primary_dir = root.join("shared");
        let data_dir = root.join("app-data");
        std::fs::create_dir_all(&primary_dir).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();

        let primary = SharedAssetStore::with_min_free_bytes(&primary_dir, 0);
        let tiny_subset = vec![0x00u8; 22 * 1024]; // 22 KiB subset (non-OTTO dummy bytes)
        let bundle = SharedFontBundle::load_from_stores(
            &primary,
            &data_dir,
            "NotoSansSC-Regular",
            "NotoSerifSC-Regular",
            Some(&tiny_subset),
            None,
        );
        // Primary shared store must remain completely untouched under NotoSansSC-Regular.
        assert!(
            primary
                .find_existing(FONTS_SUBDIR, "NotoSansSC-Regular", "otf")
                .unwrap()
                .is_none()
        );
        let sans_path = bundle.sans_path.expect("subset stored privately");
        assert!(sans_path.starts_with(data_dir.join("shared-fonts")));
        assert!(
            sans_path
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("StartupSansSC-Regular.")
        );

        // Now install both a tiny subset impostor AND a full 300 KiB font in primary.
        let full_font = vec![0x42u8; 300 * 1024];
        let full_entry = primary
            .ensure_repacked_otf("NotoSansSC-Regular", &full_font)
            .unwrap();
        let _impostor = primary
            .ensure_repacked_otf("NotoSansSC-Regular", &tiny_subset)
            .unwrap();

        // Lookup must pick the full 300 KiB font over the newer 22 KiB impostor.
        let bundle2 = SharedFontBundle::load_from_stores(
            &primary,
            &data_dir,
            "NotoSansSC-Regular",
            "NotoSerifSC-Regular",
            Some(&tiny_subset),
            None,
        );
        assert_eq!(bundle2.sans_path.as_deref(), Some(full_entry.path.as_path()));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shared_glyph_measurer_caches_advances_and_kerning_in_tls_and_invalidates_on_swap() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        fn assert_send_sync<T: Send + Sync + 'static>() {}
        assert_send_sync::<SharedGlyphMeasurer>();

        struct CountingFace {
            scale: f32,
            kern_val: f32,
            adv_calls: Arc<AtomicUsize>,
            kern_calls: Arc<AtomicUsize>,
        }
        impl FontFaceEngine for CountingFace {
            fn advance(&self, ch: char, px: f32) -> f32 {
                self.adv_calls.fetch_add(1, Ordering::Relaxed);
                if ch.is_ascii() { px * 0.5 * self.scale } else { px * self.scale }
            }
            fn kerning(&self, left: char, right: char, px: f32) -> f32 {
                self.kern_calls.fetch_add(1, Ordering::Relaxed);
                if left == 'A' && right == 'V' {
                    self.kern_val * px
                } else {
                    0.0
                }
            }
            fn metrics(&self, px: f32) -> FontMetrics {
                FontMetrics::fallback_for_px(px)
            }
            fn rasterize(&self, ch: char, px: f32) -> Option<GlyphBitmap> {
                FallbackFont.rasterize(ch, px)
            }
        }

        let adv_calls = Arc::new(AtomicUsize::new(0));
        let kern_calls = Arc::new(AtomicUsize::new(0));
        let face_a = Arc::new(CountingFace {
            scale: 1.0,
            kern_val: -0.1,
            adv_calls: Arc::clone(&adv_calls),
            kern_calls: Arc::clone(&kern_calls),
        });
        let face_b = Arc::new(CountingFace {
            scale: 1.5,
            kern_val: -0.2,
            adv_calls: Arc::clone(&adv_calls),
            kern_calls: Arc::clone(&kern_calls),
        });

        let mut measurer = SharedGlyphMeasurer::new(Arc::clone(&face_a) as _, Arc::clone(&face_a) as _);

        // Repeated calls for same (family, px_q4, char) hit TLS without invoking FontFaceEngine again.
        for _ in 0..100 {
            assert!((measurer.advance('中', 24.0) - 24.0).abs() < 1e-4);
            assert!((measurer.advance('A', 24.0) - 12.0).abs() < 1e-4);
            assert!((measurer.kerning('A', 'V', 24.0) - (-2.4)).abs() < 1e-4);
            // CJK pairs short-circuit without hitting FontFaceEngine.
            assert_eq!(measurer.kerning('中', '文', 24.0), 0.0);
        }
        assert_eq!(adv_calls.load(Ordering::Relaxed), 2);
        assert_eq!(kern_calls.load(Ordering::Relaxed), 1);

        // Swapping Serif face immediately invalidates Serif TLS cache entries without touching Sans.
        measurer.set_serif(face_b);
        assert!((measurer.advance('中', 24.0) - 36.0).abs() < 1e-4);
        assert!((measurer.kerning('A', 'V', 24.0) - (-4.8)).abs() < 1e-4);
        assert_eq!(adv_calls.load(Ordering::Relaxed), 3);
        assert_eq!(kern_calls.load(Ordering::Relaxed), 2);

        // Sans family retains its own distinct face_id and metrics.
        let sans_m = measurer.for_family(FontFamily::Sans);
        assert!((sans_m.advance('中', 24.0) - 24.0).abs() < 1e-4);
        assert_eq!(adv_calls.load(Ordering::Relaxed), 4);
        assert!((sans_m.advance('中', 24.0) - 24.0).abs() < 1e-4);
        assert_eq!(adv_calls.load(Ordering::Relaxed), 4);
    }
}
