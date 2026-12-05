//! Pluggable glyph-advance measurement interface and fast zero-dependency
//! fallback estimator.

use crate::kinsoku::{is_cjk_breakable, is_combining_mark};

/// Supplies horizontal advance width (in logical pixels) for a Unicode scalar
/// at `font_size`. Consuming apps with `skrifa`/`ttf-parser` implement this
/// trait (or wrap a closure with [`FnMeasurer`]) to drive exact font layout.
pub trait GlyphMeasurer {
    fn advance(&self, ch: char, font_size: f32) -> f32;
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
        if is_combining_mark(ch) || ch == '\r' || ch == '\n' {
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
}
