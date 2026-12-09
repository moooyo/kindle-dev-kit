//! Pluggable glyph-advance measurement interface, fast zero-dependency
//! fallback estimator, and single-threaded O(1) glyph-advance cache.

use std::cell::RefCell;
use std::fmt;

use crate::kinsoku::{is_cjk_breakable, is_combining_mark};

/// Typographic glyph style influencing horizontal advance measurement.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum GlyphStyle {
    #[default]
    Regular = 0,
    Bold = 1,
    Italic = 2,
    Monospace = 3,
}

impl GlyphStyle {
    /// Default horizontal width multiplier relative to [`GlyphStyle::Regular`]
    /// used by the default [`GlyphMeasurer::advance_styled`] implementation.
    #[inline]
    pub const fn width_multiplier(self) -> f32 {
        match self {
            Self::Regular => 1.0,
            Self::Bold => 1.04,
            Self::Italic => 1.02,
            Self::Monospace => 1.0,
        }
    }
}

/// Supplies horizontal advance width and optional pair kerning (in logical
/// pixels) for Unicode scalars at `font_size`. Consuming apps with
/// `skrifa`/`ttf-parser` implement this trait (or wrap a closure with
/// [`FnMeasurer`]) to drive exact font layout.
pub trait GlyphMeasurer {
    fn advance(&self, ch: char, font_size: f32) -> f32;

    /// Horizontal advance width for `ch` rendered in `style` at `font_size`.
    ///
    /// Preserves 100% compatibility for existing implementors: defaults to
    /// [`Self::advance`] scaled by [`GlyphStyle::width_multiplier`] for
    /// `Regular`/`Bold`/`Italic`, and a fixed `0.60em` (`1.0em` CJK) cell for
    /// `Monospace`.
    #[inline]
    fn advance_styled(&self, ch: char, font_size: f32, style: GlyphStyle) -> f32 {
        match style {
            GlyphStyle::Regular => self.advance(ch, font_size),
            GlyphStyle::Bold | GlyphStyle::Italic => {
                self.advance(ch, font_size) * style.width_multiplier()
            }
            GlyphStyle::Monospace => {
                if ch == '\r' || ch == '\n' || ch == '\u{00AD}' || is_combining_mark(ch) {
                    0.0
                } else if is_cjk_breakable(ch) || ch == '\u{2014}' || ch == '\u{2026}' {
                    font_size
                } else {
                    font_size * 0.60
                }
            }
        }
    }

    /// Horizontal pair kerning adjustment (in logical pixels, typically negative
    /// for tight Latin pairs such as `AV` or `To`) between `left` and `right`.
    /// Defaults to `0.0`.
    #[inline]
    fn kerning(&self, _left: char, _right: char, _font_size: f32) -> f32 {
        0.0
    }
}

impl<M: GlyphMeasurer + ?Sized> GlyphMeasurer for &M {
    #[inline]
    fn advance(&self, ch: char, font_size: f32) -> f32 {
        (**self).advance(ch, font_size)
    }

    #[inline]
    fn advance_styled(&self, ch: char, font_size: f32, style: GlyphStyle) -> f32 {
        (**self).advance_styled(ch, font_size, style)
    }

    #[inline]
    fn kerning(&self, left: char, right: char, font_size: f32) -> f32 {
        (**self).kerning(left, right, font_size)
    }
}

/// Closure adapter for [`GlyphMeasurer`].
pub struct FnMeasurer<F>(pub F);

impl<F: Fn(char, f32) -> f32> GlyphMeasurer for FnMeasurer<F> {
    #[inline]
    fn advance(&self, ch: char, font_size: f32) -> f32 {
        (self.0)(ch, font_size)
    }
}

/// Fast, zero-dependency fallback advance estimator for tests or pre-font
/// budgeting (1.0 em for CJK/fullwidth, proportional fractions for Latin).
#[derive(Clone, Copy, Debug, Default)]
pub struct EstimateMeasurer;

impl GlyphMeasurer for EstimateMeasurer {
    #[inline]
    fn advance(&self, ch: char, font_size: f32) -> f32 {
        let cp = ch as u32;
        if (0x4E00..=0x9FFF).contains(&cp) {
            return font_size;
        }
        if cp < 0x80 {
            return match ch {
                '\r' | '\n' => 0.0,
                ' ' | '\t' => font_size * 0.28,
                'i' | 'l' | 'I' | '.' | ',' | '!' | ':' | ';' | '\'' | '|' => font_size * 0.30,
                'm' | 'w' | 'M' | 'W' => font_size * 0.78,
                'A'..='Z' => font_size * 0.62,
                '0'..='9' => font_size * 0.54,
                _ => font_size * 0.50,
            };
        }
        if ch == '\u{00AD}' || is_combining_mark(ch) {
            return 0.0;
        }
        if is_cjk_breakable(ch) || ch == '\u{2014}' || ch == '\u{2026}' {
            return font_size;
        }
        font_size * 0.85
    }
}

const UNICODE_SET_COUNT: usize = 2048;
const UNICODE_SET_MASK: usize = UNICODE_SET_COUNT - 1;
const KERN_CACHE_COUNT: usize = 512;
const KERN_CACHE_MASK: usize = KERN_CACHE_COUNT - 1;
const EMPTY_CHAR_SENTINEL: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct CacheEntry {
    ch: u32,
    size_bits: u32,
    style: u8,
    width: f32,
}

impl CacheEntry {
    const EMPTY: Self = Self {
        ch: EMPTY_CHAR_SENTINEL,
        size_bits: 0,
        style: 0,
        width: 0.0,
    };
}

#[derive(Clone, Copy)]
struct CacheSet {
    entries: [CacheEntry; 2],
}

impl CacheSet {
    const EMPTY: Self = Self {
        entries: [CacheEntry::EMPTY; 2],
    };
}

#[derive(Clone, Copy)]
struct KernEntry {
    left: u32,
    right: u32,
    size_bits: u32,
    kern: f32,
}

impl KernEntry {
    const EMPTY: Self = Self {
        left: EMPTY_CHAR_SENTINEL,
        right: EMPTY_CHAR_SENTINEL,
        size_bits: 0,
        kern: 0.0,
    };
}

struct GlyphCacheState {
    ascii_size_bits: u32,
    ascii_valid: [u64; 2],
    ascii: [f32; 128],
    table: Box<[CacheSet; UNICODE_SET_COUNT]>,
    kern_table: Box<[KernEntry; KERN_CACHE_COUNT]>,
}

impl GlyphCacheState {
    fn new() -> Self {
        Self {
            ascii_size_bits: u32::MAX,
            ascii_valid: [0; 2],
            ascii: [0.0; 128],
            table: vec![CacheSet::EMPTY; UNICODE_SET_COUNT]
                .into_boxed_slice()
                .try_into()
                .unwrap_or_else(|_| unreachable!()),
            kern_table: vec![KernEntry::EMPTY; KERN_CACHE_COUNT]
                .into_boxed_slice()
                .try_into()
                .unwrap_or_else(|_| unreachable!()),
        }
    }

    fn clear(&mut self) {
        self.ascii_size_bits = u32::MAX;
        self.ascii_valid = [0; 2];
        self.table.fill(CacheSet::EMPTY);
        self.kern_table.fill(KernEntry::EMPTY);
    }
}

#[inline]
const fn unicode_cache_index(cp: u32, size_bits: u32, style: u8) -> usize {
    let h_cp = cp.wrapping_mul(0x9E37_79B1) >> 21;
    let h_sz = size_bits.wrapping_mul(0x85EB_CA6B) >> 21;
    let h_st = (style as u32).wrapping_mul(0xC2B2_AE35) >> 21;
    ((h_cp ^ h_sz ^ h_st) as usize) & UNICODE_SET_MASK
}

#[inline]
const fn kern_cache_index(left: u32, right: u32, size_bits: u32) -> usize {
    let h1 = left.wrapping_mul(0x9E37_79B1) >> 23;
    let h2 = right.wrapping_mul(0x85EB_CA6B) >> 23;
    let h3 = size_bits.wrapping_mul(0xC2B2_AE35) >> 23;
    ((h1 ^ h2 ^ h3) as usize) & KERN_CACHE_MASK
}

/// Single-threaded O(1) caching adapter for any [`GlyphMeasurer`].
///
/// Uses a direct 128-entry ASCII lookup table for the active `font_size` plus a
/// 4096-entry (2048x2-way) table keyed by `(char, font_size.to_bits())` for CJK
/// and other non-ASCII Unicode scalars.
pub struct CachedGlyphMeasurer<M: GlyphMeasurer> {
    inner: M,
    cache: RefCell<GlyphCacheState>,
}

impl<M: GlyphMeasurer> CachedGlyphMeasurer<M> {
    /// Wrap `inner` with an empty glyph-advance cache.
    pub fn new(inner: M) -> Self {
        Self {
            inner,
            cache: RefCell::new(GlyphCacheState::new()),
        }
    }

    /// Borrow the underlying [`GlyphMeasurer`].
    #[inline]
    pub fn inner(&self) -> &M {
        &self.inner
    }

    /// Consume the cache adapter and return the underlying [`GlyphMeasurer`].
    #[inline]
    pub fn into_inner(self) -> M {
        self.inner
    }

    /// Clear all cached glyph widths (for example, after switching font faces).
    pub fn clear_cache(&self) {
        self.cache.borrow_mut().clear();
    }
}

impl<M: GlyphMeasurer + fmt::Debug> fmt::Debug for CachedGlyphMeasurer<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedGlyphMeasurer")
            .field("inner", &self.inner)
            .finish_non_exhaustive()
    }
}

impl<M: GlyphMeasurer> GlyphMeasurer for CachedGlyphMeasurer<M> {
    #[inline]
    fn advance(&self, ch: char, font_size: f32) -> f32 {
        let cp = ch as u32;
        let size_bits = font_size.to_bits();
        let mut state = self.cache.borrow_mut();

        if cp < 128 {
            if state.ascii_size_bits != size_bits {
                state.ascii_size_bits = size_bits;
                state.ascii_valid = [0; 2];
            }
            let idx = cp as usize;
            let word = idx >> 6;
            let bit = 1u64 << (idx & 63);
            if (state.ascii_valid[word] & bit) != 0 {
                return state.ascii[idx];
            }
            let width = self.inner.advance(ch, font_size);
            state.ascii[idx] = width;
            state.ascii_valid[word] |= bit;
            return width;
        }

        let set = &mut state.table[unicode_cache_index(cp, size_bits, GlyphStyle::Regular as u8)];
        if set.entries[0].ch == cp
            && set.entries[0].size_bits == size_bits
            && set.entries[0].style == GlyphStyle::Regular as u8
        {
            return set.entries[0].width;
        }
        if set.entries[1].ch == cp
            && set.entries[1].size_bits == size_bits
            && set.entries[1].style == GlyphStyle::Regular as u8
        {
            set.entries.swap(0, 1);
            return set.entries[0].width;
        }
        let width = self.inner.advance(ch, font_size);
        set.entries[1] = set.entries[0];
        set.entries[0] = CacheEntry {
            ch: cp,
            size_bits,
            style: GlyphStyle::Regular as u8,
            width,
        };
        width
    }

    #[inline]
    fn advance_styled(&self, ch: char, font_size: f32, style: GlyphStyle) -> f32 {
        if style == GlyphStyle::Regular {
            return self.advance(ch, font_size);
        }
        let cp = ch as u32;
        let size_bits = font_size.to_bits();
        let st = style as u8;
        let mut state = self.cache.borrow_mut();
        let set = &mut state.table[unicode_cache_index(cp, size_bits, st)];
        if set.entries[0].ch == cp
            && set.entries[0].size_bits == size_bits
            && set.entries[0].style == st
        {
            return set.entries[0].width;
        }
        if set.entries[1].ch == cp
            && set.entries[1].size_bits == size_bits
            && set.entries[1].style == st
        {
            set.entries.swap(0, 1);
            return set.entries[0].width;
        }
        let width = self.inner.advance_styled(ch, font_size, style);
        set.entries[1] = set.entries[0];
        set.entries[0] = CacheEntry {
            ch: cp,
            size_bits,
            style: st,
            width,
        };
        width
    }

    #[inline]
    fn kerning(&self, left: char, right: char, font_size: f32) -> f32 {
        let lcp = left as u32;
        let rcp = right as u32;
        let size_bits = font_size.to_bits();
        let idx = kern_cache_index(lcp, rcp, size_bits);
        let mut state = self.cache.borrow_mut();
        let entry = &mut state.kern_table[idx];
        if entry.left == lcp && entry.right == rcp && entry.size_bits == size_bits {
            return entry.kern;
        }
        let kern = self.inner.kerning(left, right, font_size);
        *entry = KernEntry {
            left: lcp,
            right: rcp,
            size_bits,
            kern,
        };
        kern
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    struct CountingMeasurer {
        calls: Cell<usize>,
    }

    impl CountingMeasurer {
        fn new() -> Self {
            Self {
                calls: Cell::new(0),
            }
        }

        fn calls(&self) -> usize {
            self.calls.get()
        }
    }

    impl GlyphMeasurer for CountingMeasurer {
        fn advance(&self, ch: char, font_size: f32) -> f32 {
            self.calls.set(self.calls.get() + 1);
            // Vary width deterministically by both scalar and font_size to catch collisions.
            let base = EstimateMeasurer.advance(ch, font_size);
            base + ((ch as u32) % 17) as f32 * 0.01 * font_size
        }

        fn kerning(&self, left: char, right: char, font_size: f32) -> f32 {
            self.calls.set(self.calls.get() + 1);
            if left == 'A' && right == 'V' {
                -0.08 * font_size
            } else {
                0.0
            }
        }
    }

    #[test]
    fn cached_measurer_forwards_and_caches_kerning() {
        let cached = CachedGlyphMeasurer::new(CountingMeasurer::new());
        let k1 = cached.kerning('A', 'V', 20.0);
        assert!((k1 - (-1.6)).abs() < 1e-5);
        assert_eq!(cached.inner().calls(), 1);

        let k2 = cached.kerning('A', 'V', 20.0);
        assert_eq!(k1.to_bits(), k2.to_bits());
        assert_eq!(cached.inner().calls(), 1);

        // Reference forwarding also delegates kerning.
        let r = &cached;
        assert_eq!(r.kerning('A', 'V', 20.0).to_bits(), k1.to_bits());
        assert_eq!(cached.inner().calls(), 1);

        // Different font size triggers a fresh lookup.
        let k3 = cached.kerning('A', 'V', 30.0);
        assert!((k3 - (-2.4)).abs() < 1e-5);
        assert_eq!(cached.inner().calls(), 2);

        cached.clear_cache();
        let _ = cached.kerning('A', 'V', 20.0);
        assert_eq!(cached.inner().calls(), 3);
    }

    #[test]
    fn cached_measurer_matches_underlying_and_hits_cache() {
        let sample = "秋风起时，庭院里的老槐树落下一地枯黄的叶子。Chapter 12: Hello, world! e\u{0301} — … 😀";
        let counting = CountingMeasurer::new();
        let cached = CachedGlyphMeasurer::new(counting);
        let oracle = CountingMeasurer::new();

        // First pass populates cache and matches oracle bit-for-bit.
        for ch in sample.chars() {
            let got = cached.advance(ch, 24.0);
            let want = oracle.advance(ch, 24.0);
            assert_eq!(got.to_bits(), want.to_bits(), "mismatch for {ch:?}");
        }
        let calls_after_first = cached.inner().calls();
        assert!(calls_after_first > 0);
        assert!(calls_after_first < sample.chars().count());

        // Second pass on the exact same text must incur zero additional underlying calls.
        for ch in sample.chars() {
            let got = cached.advance(ch, 24.0);
            let want = oracle.advance(ch, 24.0);
            assert_eq!(got.to_bits(), want.to_bits(), "second pass mismatch for {ch:?}");
        }
        assert_eq!(cached.inner().calls(), calls_after_first);

        // Clearing cache forces fresh measurements on subsequent lookups.
        cached.clear_cache();
        let _ = cached.advance('A', 24.0);
        let _ = cached.advance('秋', 24.0);
        assert_eq!(cached.inner().calls(), calls_after_first + 2);
    }

    #[test]
    fn cached_measurer_handles_font_size_switching() {
        let cached = CachedGlyphMeasurer::new(CountingMeasurer::new());
        let oracle = CountingMeasurer::new();
        let chars = ['A', 'm', ' ', '中', '文', '，', '\u{0301}', '\u{2014}'];

        for &sz in &[18.0_f32, 24.0, 32.5, 24.0, 18.0] {
            for &ch in &chars {
                let got = cached.advance(ch, sz);
                let want = oracle.advance(ch, sz);
                assert_eq!(got.to_bits(), want.to_bits(), "size={sz} ch={ch:?}");
            }
        }

        // Switching back to 18.0 should still hit the non-ASCII entries cached earlier.
        let before = cached.inner().calls();
        for &ch in &['中', '文', '，', '\u{0301}', '\u{2014}'] {
            let got = cached.advance(ch, 24.0);
            let want = oracle.advance(ch, 24.0);
            assert_eq!(got.to_bits(), want.to_bits());
        }
        assert_eq!(cached.inner().calls(), before);

        // ASCII entries at the active size 18.0 hit after re-warming once.
        let before_ascii = cached.inner().calls();
        let _ = cached.advance('A', 18.0);
        let after_first = cached.inner().calls();
        assert_eq!(after_first, before_ascii);
        let _ = cached.advance('A', 32.5);
        assert_eq!(cached.inner().calls(), after_first + 1);
        let _ = cached.advance('A', 32.5);
        assert_eq!(cached.inner().calls(), after_first + 1);
    }

    #[test]
    fn estimate_measurer_fast_paths_match_reference() {
        fn reference_advance(ch: char, font_size: f32) -> f32 {
            if is_combining_mark(ch) || ch == '\r' || ch == '\n' || ch == '\u{00AD}' {
                return 0.0;
            }
            if is_cjk_breakable(ch) || ch == '\u{2014}' || ch == '\u{2026}' {
                return font_size;
            }
            match ch {
                ' ' | '\t' => font_size * 0.28,
                'i' | 'l' | 'I' | '.' | ',' | '!' | ':' | ';' | '\'' | '|' => font_size * 0.30,
                'm' | 'w' | 'M' | 'W' => font_size * 0.78,
                'A'..='Z' => font_size * 0.62,
                '0'..='9' => font_size * 0.54,
                _ if ch.is_ascii() => font_size * 0.50,
                _ => font_size * 0.85,
            }
        }

        for cp in 0u32..=0x30000 {
            if let Some(ch) = char::from_u32(cp) {
                let got = EstimateMeasurer.advance(ch, 24.0);
                let want = reference_advance(ch, 24.0);
                assert_eq!(got.to_bits(), want.to_bits(), "mismatch at U+{cp:04X}");
            }
        }
    }

    #[test]
    fn glyph_style_multipliers_and_cached_styled_measurement() {
        let m = EstimateMeasurer;
        let reg = m.advance_styled('A', 20.0, GlyphStyle::Regular);
        let bold = m.advance_styled('A', 20.0, GlyphStyle::Bold);
        let italic = m.advance_styled('A', 20.0, GlyphStyle::Italic);
        let mono_i = m.advance_styled('i', 20.0, GlyphStyle::Monospace);
        let mono_m = m.advance_styled('M', 20.0, GlyphStyle::Monospace);
        let mono_cjk = m.advance_styled('中', 20.0, GlyphStyle::Monospace);

        assert!((bold - reg * GlyphStyle::Bold.width_multiplier()).abs() < 1e-5);
        assert!((italic - reg * GlyphStyle::Italic.width_multiplier()).abs() < 1e-5);
        assert_eq!(mono_i, mono_m);
        assert!((mono_i - 12.0).abs() < 1e-5);
        assert!((mono_cjk - 20.0).abs() < 1e-5);

        // CachedGlyphMeasurer caches styled measurements separately from regular.
        let cached = CachedGlyphMeasurer::new(CountingMeasurer::new());
        let r1 = cached.advance_styled('A', 20.0, GlyphStyle::Regular);
        let b1 = cached.advance_styled('A', 20.0, GlyphStyle::Bold);
        assert!(b1 > r1);
        let calls = cached.inner().calls();
        assert_eq!(cached.advance_styled('A', 20.0, GlyphStyle::Bold).to_bits(), b1.to_bits());
        assert_eq!(cached.inner().calls(), calls);
    }
}
