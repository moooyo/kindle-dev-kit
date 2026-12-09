//! Print-grade CJK/Latin typography engine (GB/T 15834 / W3C CLREQ).
//!
//! Provides a single source of truth shared between paragraph pagination
//! ([`crate::paginate`]) and E-ink glyph rendering (`kindle-eink-ui`):
//! - Fullwidth CJK punctuation half-em compression (`”，“`, `》。”`, `《“`) and
//!   line-start opening punctuation left-margin optical alignment.
//! - Automatic CJK–Latin and CJK–Digit optical spacing glue (`0.20em` nominal,
//!   shrinkable to `0.12em`, stretchable to `0.32em`) participating first in
//!   line justification.
//! - Optical right-margin hanging punctuation (`，。、；：`, up to `0.50em`).
//! - Bounded-window Box-Glue-Penalty (simplified Knuth-Plass) paragraph line
//!   breaking with O(N) time and O(1-page) streaming compatibility.
//! - Zero-allocation deterministic line glyph positioning
//!   ([`position_line_glyphs_with`]).

use crate::kinsoku::{
    CharClass, SqueezeSide, classify_char, is_cjk_breakable, is_cjk_latin_boundary,
    is_combining_mark, is_fullwidth_closing_or_stop_punct, is_fullwidth_opening_punct,
    is_hangable_line_end, is_no_line_end, is_no_line_start, is_unbreakable_pair,
    punct_squeeze_side,
};
use crate::metrics::GlyphMeasurer;
use crate::paginate::{LaidOutLine, LayoutConfig};

/// Nominal automatic optical spacing inserted at CJK–Latin / CJK–Digit boundaries.
pub const CJK_LATIN_NOMINAL_EM: f32 = 0.20;
/// Minimum compressed CJK–Latin / CJK–Digit spacing on tight lines.
pub const CJK_LATIN_MIN_EM: f32 = 0.12;
/// Maximum stretched CJK–Latin / CJK–Digit spacing during justification.
pub const CJK_LATIN_MAX_EM: f32 = 0.32;
/// Minimum advance (in `em`) required for a punctuation glyph to be treated as
/// fullwidth CJK punctuation eligible for half-em compression or hanging.
pub const FULLWIDTH_THRESHOLD_EM: f32 = 0.75;
/// Maximum optical ink overhang (in `em`) for hangable line-end punctuation.
pub const MAX_HANGING_EM: f32 = 0.50;
/// Preferred Tier-1b justification stretch (in `em`) absorbed at unsqueezed
/// fullwidth punctuation boundaries (after closing/stop marks or before opening
/// marks) before stretching solid ideograph pairs.
pub const PUNCT_BREATH_STRETCH_EM: f32 = 0.25;
/// Standard Tier-2 justification stretch (in `em`) added per inter-cluster gap.
pub const MAX_JUSTIFY_GAP_EM: f32 = 0.45;
/// Tier-3 fallback justification stretch cap (in `em`) used only when a
/// justified line immediately preceding a long unbreakable token (e.g. a long
/// English identifier) still has slack after Tier-1 and Tier-2 absorption.
pub const MAX_JUSTIFY_FALLBACK_GAP_EM: f32 = 0.85;
/// Maximum space shrink (in `em`) allowed on tight lines.
pub const SPACE_SHRINK_EM: f32 = 0.08;
/// Sub-pixel fit tolerance (`0.05` logical px) absorbing font-engine Q26.6
/// advance rounding (e.g. `skrifa` `19.000053px` vs `19.0px` across 18+ glyphs).
const FIT_EPSILON_PX: f32 = 0.05;

/// Maximum clusters solved in a single DP window so pathological newline-free
/// documents stay strictly O(N) time and O(1) working memory.
const DP_WINDOW_CLUSTERS: usize = 1024;
const DP_COMMIT_FRACTION_NUM: usize = 3;
const DP_COMMIT_FRACTION_DEN: usize = 4;

/// A positioned Unicode scalar emitted by [`position_line_glyphs_with`] /
/// [`layout_line_positions`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PositionedGlyph {
    /// UTF-8 byte index of this scalar inside the line text slice.
    pub byte_index: usize,
    /// Unicode scalar to render.
    pub ch: char,
    /// Logical horizontal pen X coordinate relative to the text column's left edge
    /// (already includes `indent`, punctuation squeeze, line-start opening trim,
    /// CJK–Latin spacing glue, kerning, and justification).
    pub x: f32,
    /// Base glyph advance width in logical pixels.
    pub advance: f32,
}

/// Positive left-side trim (in logical pixels) applied to a fullwidth opening
/// punctuation glyph at the start of a line so its ink aligns optically with
/// the left text margin.
#[inline]
pub fn line_start_opening_trim(ch: char, raw_advance: f32, font_size: f32) -> f32 {
    if punct_squeeze_side(ch) != SqueezeSide::Leading {
        return 0.0;
    }
    if raw_advance < font_size * FULLWIDTH_THRESHOLD_EM {
        return 0.0;
    }
    (0.5 * font_size).min((raw_advance - 0.35 * font_size).max(0.0))
}

/// Negative horizontal compression (in logical pixels, `<= 0.0`) between two
/// adjacent fullwidth CJK punctuation glyphs per GB/T 15834 / CLREQ:
/// - Closing/Stop + Opening (`”，“`, `。”“`, `：《`) -> `-0.5em`
/// - Closing/Stop + Closing/Stop (`》。”`, `）。`, `”，`) -> `-0.5em`
/// - Opening + Opening (`《“`, `（《`, `「『`) -> `-0.5em`
#[inline]
pub fn pair_punct_squeeze(
    left: char,
    left_adv: f32,
    right: char,
    right_adv: f32,
    font_size: f32,
) -> f32 {
    let threshold = font_size * FULLWIDTH_THRESHOLD_EM;
    if left_adv < threshold || right_adv < threshold {
        return 0.0;
    }
    let squeeze_pair = matches!(
        (punct_squeeze_side(left), punct_squeeze_side(right)),
        (SqueezeSide::Trailing, SqueezeSide::Leading)
            | (SqueezeSide::Trailing, SqueezeSide::Trailing)
            | (SqueezeSide::Leading, SqueezeSide::Leading)
    );
    if !squeeze_pair {
        return 0.0;
    }
    let max_safe = (left_adv + right_adv - font_size).max(0.0);
    -(0.5 * font_size).min(max_safe)
}

/// Returns `(trailing_blank_px, hangable_ink_px)` for the final cluster on a
/// line when optical hanging punctuation is enabled.
///
/// For a fullwidth `1.0em` stop/comma (`，。、；：`), ink occupies the left
/// `0.5em` and trailing whitespace occupies the right `0.5em`, allowing up to
/// `0.5em` of ink overhang into the right margin.
#[inline]
pub fn hanging_metrics(
    last_ch: char,
    last_adv: f32,
    font_size: f32,
    enabled: bool,
) -> (f32, f32) {
    if !enabled || !is_hangable_line_end(last_ch) || last_adv < font_size * FULLWIDTH_THRESHOLD_EM {
        return (0.0, 0.0);
    }
    let trailing_blank = (0.5 * font_size).min(last_adv * 0.5);
    let hangable_ink = (last_adv - trailing_blank).clamp(0.0, MAX_HANGING_EM * font_size);
    (trailing_blank, hangable_ink)
}

/// Returns `true` when the inter-cluster gap `(left, right)` may absorb Tier-2
/// justification stretch (after CJK–Latin glue has been used first).
///
/// Never stretches inside an unbreakable Latin/Digit word, inside a squeezed
/// punctuation pair, or inside an unbreakable `——`/`……` pair.
#[inline]
pub fn is_tier2_flex_gap(left: char, right: char, squeezed: bool) -> bool {
    if squeezed || is_unbreakable_pair(left, right) {
        return false;
    }
    if left == ' ' || left == '\t' || right == ' ' || right == '\t' {
        return true;
    }
    is_cjk_breakable(left)
        || is_cjk_breakable(right)
        || is_fullwidth_closing_or_stop_punct(left)
        || is_fullwidth_opening_punct(right)
}

/// Returns `true` when the inter-cluster gap `(left, right)` sits at an
/// unsqueezed fullwidth punctuation whitespace boundary (after closing/stop
/// punctuation or before opening punctuation), making it eligible for Tier-1b
/// breathing stretch before solid ideographs are stretched.
#[inline]
pub fn is_punct_breath_gap(left: char, right: char, squeezed: bool) -> bool {
    if squeezed || is_unbreakable_pair(left, right) {
        return false;
    }
    punct_squeeze_side(left) == SqueezeSide::Trailing
        || punct_squeeze_side(right) == SqueezeSide::Leading
}

#[derive(Clone, Copy)]
struct LineAdjustment {
    cjk_latin_glue_px: f32,
    punct_breath_extra_px: f32,
    tier2_extra_gap_px: f32,
    space_shrink_px: f32,
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn compute_line_adjustment(
    raw_width: f32,
    avail_width: f32,
    can_justify: bool,
    cjk_latin_count: usize,
    punct_breath_count: usize,
    flex_gap_count: usize,
    space_count: usize,
    trailing_blank: f32,
    hangable_ink: f32,
    font_size: f32,
) -> LineAdjustment {
    let nominal = CJK_LATIN_NOMINAL_EM * font_size;
    let visual_w = raw_width - trailing_blank;
    let max_allowed_w = avail_width + hangable_ink;
    let effective_w = visual_w.min(avail_width);

    // Case 1: Tight line chosen using shrinkable glue -> compress glues to fit.
    if visual_w > max_allowed_w + FIT_EPSILON_PX {
        let over = visual_w - max_allowed_w;
        let max_cjk_shrink = (cjk_latin_count as f32) * (CJK_LATIN_NOMINAL_EM - CJK_LATIN_MIN_EM) * font_size;
        let cjk_shrunk = over.min(max_cjk_shrink);
        let cjk_latin_glue_px = if cjk_latin_count > 0 {
            nominal - cjk_shrunk / (cjk_latin_count as f32)
        } else {
            nominal
        };
        let rem_over = over - cjk_shrunk;
        let space_shrink_px = if rem_over > 0.0 && space_count > 0 {
            -(rem_over / (space_count as f32)).min(SPACE_SHRINK_EM * font_size)
        } else {
            0.0
        };
        return LineAdjustment {
            cjk_latin_glue_px,
            punct_breath_extra_px: 0.0,
            tier2_extra_gap_px: 0.0,
            space_shrink_px,
        };
    }

    // Case 2: Justified line with positive slack ->
    //   Tier 1a: stretch CJK-Latin / CJK-Digit optical glue first;
    //   Tier 1b: stretch unsqueezed fullwidth punctuation boundaries;
    //   Tier 2/3: distribute remaining slack across Tier-2 flex gaps up to the
    //             fallback cap so lines preceding long unbreakable English words
    //             still flush cleanly to the right column margin.
    if can_justify && effective_w < avail_width {
        let delta = avail_width - effective_w;
        let max_cjk_stretch =
            (cjk_latin_count as f32) * (CJK_LATIN_MAX_EM - CJK_LATIN_NOMINAL_EM) * font_size;
        let cjk_used = delta.min(max_cjk_stretch);
        let cjk_latin_glue_px = if cjk_latin_count > 0 {
            nominal + cjk_used / (cjk_latin_count as f32)
        } else {
            nominal
        };

        let rem_after_cjk = delta - cjk_used;
        let max_punct_stretch = (punct_breath_count as f32) * PUNCT_BREATH_STRETCH_EM * font_size;
        let punct_used = rem_after_cjk.min(max_punct_stretch);
        let punct_breath_extra_px = if punct_breath_count > 0 {
            punct_used / (punct_breath_count as f32)
        } else {
            0.0
        };

        let rem = rem_after_cjk - punct_used;
        let tier2_extra_gap_px = if rem > 0.0 && flex_gap_count > 0 {
            let per_gap = rem / (flex_gap_count as f32);
            let standard_cap = MAX_JUSTIFY_GAP_EM * font_size;
            if per_gap <= standard_cap {
                per_gap
            } else {
                per_gap.min(MAX_JUSTIFY_FALLBACK_GAP_EM * font_size)
            }
        } else {
            0.0
        };
        return LineAdjustment {
            cjk_latin_glue_px,
            punct_breath_extra_px,
            tier2_extra_gap_px,
            space_shrink_px: 0.0,
        };
    }

    LineAdjustment {
        cjk_latin_glue_px: nominal,
        punct_breath_extra_px: 0.0,
        tier2_extra_gap_px: 0.0,
        space_shrink_px: 0.0,
    }
}

/// Zero-allocation deterministic glyph positioning for a single laid-out line.
///
/// Shares the exact same GB/T 15834 / CLREQ rules as paragraph pagination:
/// punctuation compression, line-start opening trim, CJK–Latin / CJK–Digit
/// automatic glue (stretched/shrunk first), pair kerning, hanging punctuation,
/// and Tier-2 justification.
pub fn position_line_glyphs_with(
    line_text: &str,
    indent: f32,
    can_justify: bool,
    config: &LayoutConfig,
    measurer: &impl GlyphMeasurer,
    mut emit: impl FnMut(PositionedGlyph),
) {
    if line_text.is_empty() {
        return;
    }
    let font_size = config.font_size.max(1.0);
    let letter_spacing = config.letter_spacing_em.max(0.0) * font_size;
    let nominal_cjk_latin = CJK_LATIN_NOMINAL_EM * font_size;
    let avail_width = (config.width.max(1.0) - indent).max(0.0);

    // Pass 1: Measure natural line width, CJK-Latin glue count, Tier-1b
    // punctuation breath count, Tier-2 flex gaps, spaces, and trailing hangable
    // punctuation using stack scalars only.
    let mut raw_width = 0.0_f32;
    let mut cjk_latin_count = 0usize;
    let mut punct_breath_count = 0usize;
    let mut flex_gap_count = 0usize;
    let mut space_count = 0usize;
    let mut prev_base: Option<(char, f32)> = None;
    let mut first_trim = 0.0_f32;
    let line_len = line_text.len();

    for (byte_index, raw_ch) in line_text.char_indices() {
        let is_last_char = byte_index + raw_ch.len_utf8() == line_len;
        if raw_ch == '\u{00AD}' && !is_last_char {
            // Soft hyphen is invisible mid-line.
            continue;
        }
        let ch = if raw_ch == '\u{00AD}' { '-' } else { raw_ch };
        if is_combining_mark(ch) && prev_base.is_some() {
            // Combining marks overlay their base cluster without advancing horizontally.
            continue;
        }
        let adv = (measurer.advance(ch, font_size) + letter_spacing).max(0.0);
        if let Some((prev_ch, prev_adv)) = prev_base {
            let kern = measurer.kerning(prev_ch, ch, font_size);
            let squeeze = if config.punctuation_compression {
                pair_punct_squeeze(prev_ch, prev_adv, ch, adv, font_size)
            } else {
                0.0
            };
            let is_cjk_latin = config.cjk_latin_spacing && is_cjk_latin_boundary(prev_ch, ch);
            raw_width += kern + squeeze;
            if is_cjk_latin {
                raw_width += nominal_cjk_latin;
                cjk_latin_count += 1;
            } else {
                if config.punctuation_compression
                    && is_punct_breath_gap(prev_ch, ch, squeeze < 0.0)
                {
                    punct_breath_count += 1;
                }
                if is_tier2_flex_gap(prev_ch, ch, squeeze < 0.0) {
                    flex_gap_count += 1;
                }
            }
        } else if config.punctuation_compression {
            first_trim = line_start_opening_trim(ch, adv, font_size);
            raw_width -= first_trim;
        }
        if ch == ' ' || ch == '\t' {
            space_count += 1;
        }
        raw_width += adv;
        prev_base = Some((ch, adv));
    }

    let (last_ch, last_adv) = match prev_base {
        Some(pair) => pair,
        None => return,
    };
    let (trailing_blank, hangable_ink) =
        hanging_metrics(last_ch, last_adv, font_size, config.hanging_punctuation);

    let adj = compute_line_adjustment(
        raw_width,
        avail_width,
        can_justify,
        cjk_latin_count,
        punct_breath_count,
        flex_gap_count,
        space_count,
        trailing_blank,
        hangable_ink,
        font_size,
    );

    // Pass 2: Emit positioned glyphs in logical order.
    let mut pen_x = indent;
    let mut last_base_x = indent;
    let mut prev_base: Option<(char, f32)> = None;

    for (byte_index, raw_ch) in line_text.char_indices() {
        let is_last_char = byte_index + raw_ch.len_utf8() == line_len;
        if raw_ch == '\u{00AD}' && !is_last_char {
            // Soft hyphen is hidden mid-line.
            continue;
        }
        let ch = if raw_ch == '\u{00AD}' { '-' } else { raw_ch };
        if is_combining_mark(ch) && prev_base.is_some() {
            // Anchor combining mark directly over its base glyph without advancing pen_x.
            emit(PositionedGlyph {
                byte_index,
                ch,
                x: last_base_x,
                advance: 0.0,
            });
            continue;
        }
        let raw_adv = measurer.advance(ch, font_size).max(0.0);
        let cluster_adv = (raw_adv + letter_spacing).max(0.0);
        if let Some((prev_ch, prev_adv)) = prev_base {
            let kern = measurer.kerning(prev_ch, ch, font_size);
            let squeeze = if config.punctuation_compression {
                pair_punct_squeeze(prev_ch, prev_adv, ch, cluster_adv, font_size)
            } else {
                0.0
            };
            let is_cjk_latin = config.cjk_latin_spacing && is_cjk_latin_boundary(prev_ch, ch);
            pen_x += kern + squeeze;
            if is_cjk_latin {
                pen_x += adj.cjk_latin_glue_px;
            } else {
                if config.punctuation_compression
                    && is_punct_breath_gap(prev_ch, ch, squeeze < 0.0)
                {
                    pen_x += adj.punct_breath_extra_px;
                }
                if is_tier2_flex_gap(prev_ch, ch, squeeze < 0.0) {
                    pen_x += adj.tier2_extra_gap_px;
                }
            }
            if (prev_ch == ' ' || prev_ch == '\t') && adj.space_shrink_px < 0.0 {
                pen_x += adj.space_shrink_px;
            }
        } else {
            pen_x -= first_trim;
        }
        last_base_x = pen_x;
        emit(PositionedGlyph {
            byte_index,
            ch,
            x: pen_x,
            advance: raw_adv,
        });
        pen_x += cluster_adv;
        prev_base = Some((ch, cluster_adv));
    }
}

/// Convenience wrapper around [`position_line_glyphs_with`] returning a `Vec`.
pub fn layout_line_positions(
    line_text: &str,
    indent: f32,
    can_justify: bool,
    config: &LayoutConfig,
    measurer: &impl GlyphMeasurer,
) -> Vec<PositionedGlyph> {
    let mut out = Vec::with_capacity(line_text.len().min(128));
    position_line_glyphs_with(line_text, indent, can_justify, config, measurer, |g| {
        out.push(g);
    });
    out
}

/// Internal grapheme cluster with precomputed typographic metrics.
#[derive(Clone, Copy)]
pub(crate) struct Cluster {
    pub byte_start: usize,
    pub byte_end: usize,
    pub first_char: char,
    pub raw_advance: f32,
    pub is_space: bool,
    pub kerning_before: f32,
    pub punct_squeeze_before: f32,
    pub cjk_latin_before: bool,
    pub punct_breath_before: bool,
    pub line_start_trim: f32,
    pub flex_gap_before: bool,
    /// Break opportunity between `i - 1` and `i` (`0` = forbidden, `1` = clean,
    /// `2` = soft-discouraged such as starting a line with `——`/`……`,
    /// `3` = soft-hyphen `U+00AD` break).
    pub break_kind_before: u8,
}

const BREAK_FORBIDDEN: u8 = 0;
const BREAK_CLEAN: u8 = 1;
const BREAK_SOFT_PENALTY: u8 = 2;
const BREAK_SOFT_HYPHEN: u8 = 3;

/// Reusable scratch storage for zero-steady-state-allocation paragraph breaking.
#[derive(Default)]
pub(crate) struct ParagraphScratch {
    clusters: Vec<Cluster>,
    hyphen_width: f32,
    prefix_w: Vec<f32>,
    prefix_cjk_latin: Vec<u32>,
    prefix_punct_breath: Vec<u32>,
    prefix_flex_gaps: Vec<u32>,
    prefix_spaces: Vec<u32>,
    dp_cost: Vec<f64>,
    dp_prev: Vec<usize>,
    dp_vis_end: Vec<usize>,
    dp_line_w: Vec<f32>,
    dp_hang_w: Vec<f32>,
    path: Vec<(usize, usize, f32, f32)>,
}

impl ParagraphScratch {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Classify whether a line break between `prev` and `curr` is forbidden, clean,
/// soft-hyphen, or soft-penalized.
#[inline]
fn classify_break_opportunity(prev: char, curr: char) -> u8 {
    // Hard-forbid splitting indivisible paired marks `——` and `……`.
    if is_unbreakable_pair(prev, curr) {
        return BREAK_FORBIDDEN;
    }
    // Hard-forbid ending a line with opening punctuation (`《`, `（`, `“`, `(`).
    if is_no_line_end(prev) {
        return BREAK_FORBIDDEN;
    }
    // Forbid starting a line with closing/stop punctuation (`，`, `。`, `”`, `)`)
    // or Japanese small kana, except allow paired `——` / `……` at line start with
    // a soft penalty so narrow viewports never split the pair.
    if is_no_line_start(curr) {
        if curr == '\u{2014}' || curr == '\u{2026}' {
            return BREAK_SOFT_PENALTY;
        }
        return BREAK_FORBIDDEN;
    }
    // Soft hyphen (U+00AD) introduces a legal break right after the soft hyphen.
    if prev == '\u{00AD}' {
        return BREAK_SOFT_HYPHEN;
    }
    if prev == ' ' || prev == '\t' || curr == ' ' || curr == '\t' {
        return BREAK_CLEAN;
    }
    if prev == '-' {
        return BREAK_CLEAN;
    }
    if is_cjk_breakable(prev) || is_cjk_breakable(curr) {
        return BREAK_CLEAN;
    }
    if classify_char(prev) == CharClass::UnbreakablePair {
        return BREAK_CLEAN;
    }
    BREAK_FORBIDDEN
}

fn build_clusters_and_prefixes(
    text: &str,
    base_offset: usize,
    config: &LayoutConfig,
    measurer: &impl GlyphMeasurer,
    scratch: &mut ParagraphScratch,
) {
    let font_size = config.font_size.max(1.0);
    let letter_spacing = config.letter_spacing_em.max(0.0) * font_size;
    let nominal_cjk_latin = CJK_LATIN_NOMINAL_EM * font_size;
    scratch.hyphen_width = (measurer.advance('-', font_size) + letter_spacing).max(0.0);

    scratch.clusters.clear();
    let approx = text.len() / 2;
    if scratch.clusters.capacity() < approx {
        scratch.clusters.reserve(approx - scratch.clusters.capacity());
    }

    for (rel_idx, ch) in text.char_indices() {
        let start = base_offset + rel_idx;
        let end = start + ch.len_utf8();
        if is_combining_mark(ch)
            && let Some(prev) = scratch.clusters.last_mut()
        {
            // Combining marks stay attached to their base cluster without adding width.
            prev.byte_end = end;
            continue;
        }
        let raw_advance = if ch == '\u{00AD}' {
            // Soft hyphen has zero advance mid-line; hyphen_width is added only when
            // a line actually breaks right after it.
            0.0
        } else {
            (measurer.advance(ch, font_size) + letter_spacing).max(0.0)
        };
        let line_start_trim = if config.punctuation_compression {
            line_start_opening_trim(ch, raw_advance, font_size)
        } else {
            0.0
        };
        let (
            kerning_before,
            punct_squeeze_before,
            cjk_latin_before,
            punct_breath_before,
            flex_gap_before,
            break_kind_before,
        ) = if let Some(prev) = scratch.clusters.last() {
            let kern = if prev.first_char == '\u{00AD}' || ch == '\u{00AD}' {
                0.0
            } else {
                measurer.kerning(prev.first_char, ch, font_size)
            };
            let squeeze = if config.punctuation_compression {
                pair_punct_squeeze(
                    prev.first_char,
                    prev.raw_advance,
                    ch,
                    raw_advance,
                    font_size,
                )
            } else {
                0.0
            };
            let cjk_latin =
                config.cjk_latin_spacing && is_cjk_latin_boundary(prev.first_char, ch);
            let punct_breath = !cjk_latin
                && config.punctuation_compression
                && is_punct_breath_gap(prev.first_char, ch, squeeze < 0.0);
            let flex = !cjk_latin && is_tier2_flex_gap(prev.first_char, ch, squeeze < 0.0);
            let brk = classify_break_opportunity(prev.first_char, ch);
            (kern, squeeze, cjk_latin, punct_breath, flex, brk)
        } else {
            (0.0, 0.0, false, false, false, BREAK_CLEAN)
        };

        scratch.clusters.push(Cluster {
            byte_start: start,
            byte_end: end,
            first_char: ch,
            raw_advance,
            is_space: ch == ' ' || ch == '\t',
            kerning_before,
            punct_squeeze_before,
            cjk_latin_before,
            punct_breath_before,
            line_start_trim,
            flex_gap_before,
            break_kind_before,
        });
    }

    let n = scratch.clusters.len();
    scratch.prefix_w.clear();
    scratch.prefix_cjk_latin.clear();
    scratch.prefix_punct_breath.clear();
    scratch.prefix_flex_gaps.clear();
    scratch.prefix_spaces.clear();

    scratch.prefix_w.reserve(n + 1);
    scratch.prefix_cjk_latin.reserve(n + 1);
    scratch.prefix_punct_breath.reserve(n + 1);
    scratch.prefix_flex_gaps.reserve(n + 1);
    scratch.prefix_spaces.reserve(n + 1);

    scratch.prefix_w.push(0.0);
    scratch.prefix_cjk_latin.push(0);
    scratch.prefix_punct_breath.push(0);
    scratch.prefix_flex_gaps.push(0);
    scratch.prefix_spaces.push(0);

    let mut acc_w = 0.0_f32;
    let mut acc_cjk = 0u32;
    let mut acc_pb = 0u32;
    let mut acc_flex = 0u32;
    let mut acc_sp = 0u32;

    for (idx, c) in scratch.clusters.iter().enumerate() {
        let pair_delta = if idx > 0 {
            c.kerning_before
                + c.punct_squeeze_before
                + if c.cjk_latin_before {
                    nominal_cjk_latin
                } else {
                    0.0
                }
        } else {
            0.0
        };
        acc_w += c.raw_advance + pair_delta;
        if idx > 0 && c.cjk_latin_before {
            acc_cjk += 1;
        }
        if idx > 0 && c.punct_breath_before {
            acc_pb += 1;
        }
        if idx > 0 && c.flex_gap_before {
            acc_flex += 1;
        }
        if c.is_space {
            acc_sp += 1;
        }
        scratch.prefix_w.push(acc_w);
        scratch.prefix_cjk_latin.push(acc_cjk);
        scratch.prefix_punct_breath.push(acc_pb);
        scratch.prefix_flex_gaps.push(acc_flex);
        scratch.prefix_spaces.push(acc_sp);
    }
}

#[derive(Clone, Copy)]
struct LineMetrics {
    raw_width: f32,
    visual_width: f32,
    effective_width: f32,
    hanging_width: f32,
    max_allowed_width: f32,
    cjk_latin_stretch: f32,
    punct_breath_count: usize,
    punct_breath_stretch: f32,
    total_shrink: f32,
    flex_gaps: usize,
}

#[inline]
fn evaluate_line(
    scratch: &ParagraphScratch,
    start: usize,
    vis_end: usize,
    max_w: f32,
    config: &LayoutConfig,
) -> LineMetrics {
    let font_size = config.font_size.max(1.0);
    let nominal_cjk_latin = CJK_LATIN_NOMINAL_EM * font_size;

    let mut raw_width = scratch.prefix_w[vis_end] - scratch.prefix_w[start];
    if start > 0 {
        let first = &scratch.clusters[start];
        raw_width -= first.kerning_before
            + first.punct_squeeze_before
            + if first.cjk_latin_before {
                nominal_cjk_latin
            } else {
                0.0
            };
    }
    raw_width -= scratch.clusters[start].line_start_trim;
    let last = &scratch.clusters[vis_end - 1];
    if last.first_char == '\u{00AD}' {
        // Breaking at a soft hyphen displays a visible hyphen at line end.
        raw_width += scratch.hyphen_width;
    }
    if raw_width < 0.0 {
        raw_width = 0.0;
    }

    let cjk_count = if vis_end > start + 1 {
        (scratch.prefix_cjk_latin[vis_end] - scratch.prefix_cjk_latin[start + 1]) as usize
    } else {
        0
    };
    let punct_breath_count = if vis_end > start + 1 {
        (scratch.prefix_punct_breath[vis_end] - scratch.prefix_punct_breath[start + 1]) as usize
    } else {
        0
    };
    let flex_gaps = if vis_end > start + 1 {
        (scratch.prefix_flex_gaps[vis_end] - scratch.prefix_flex_gaps[start + 1]) as usize
    } else {
        0
    };
    let spaces = (scratch.prefix_spaces[vis_end] - scratch.prefix_spaces[start]) as usize;

    let cjk_latin_stretch =
        (cjk_count as f32) * (CJK_LATIN_MAX_EM - CJK_LATIN_NOMINAL_EM) * font_size;
    let punct_breath_stretch =
        (punct_breath_count as f32) * PUNCT_BREATH_STRETCH_EM * font_size;
    let cjk_latin_shrink =
        (cjk_count as f32) * (CJK_LATIN_NOMINAL_EM - CJK_LATIN_MIN_EM) * font_size;
    let space_shrink = (spaces as f32) * SPACE_SHRINK_EM * font_size;
    let total_shrink = cjk_latin_shrink + space_shrink;

    let (trailing_blank, hangable_ink) = hanging_metrics(
        last.first_char,
        last.raw_advance,
        font_size,
        config.hanging_punctuation,
    );
    let visual_width = (raw_width - trailing_blank).max(0.0);
    let max_allowed_width = max_w + hangable_ink;
    let hanging_width = (visual_width - max_w).clamp(0.0, hangable_ink);
    let effective_width = visual_width.min(max_w);

    LineMetrics {
        raw_width,
        visual_width,
        effective_width,
        hanging_width,
        max_allowed_width,
        cjk_latin_stretch,
        punct_breath_count,
        punct_breath_stretch,
        total_shrink,
        flex_gaps,
    }
}

/// Compute the Knuth-Plass style badness/demerits for a single line segment.
#[inline]
fn line_demerits(
    m: &LineMetrics,
    max_w: f32,
    font_size: f32,
    is_final: bool,
    has_start: bool,
    break_kind: u8,
) -> f64 {
    let mut extra_penalty = 0.0_f64;
    if break_kind == BREAK_SOFT_PENALTY {
        extra_penalty += 500.0;
    } else if break_kind == BREAK_SOFT_HYPHEN {
        extra_penalty += 50.0;
    }
    if m.hanging_width > 0.01 {
        // Tiny tie-breaker against unnecessary hanging when an exact zero-stretch
        // fit exists, while strongly preferring optical hanging over pulling an
        // ideograph down and stretching the entire line.
        extra_penalty += 0.5;
    }

    if is_final {
        // Final paragraph line is ragged-right: penalize only over-compression
        // or a lonely 1–2 character widow line when the paragraph has > 1 line.
        let mut badness = 0.0_f64;
        if m.visual_width > m.max_allowed_width + FIT_EPSILON_PX {
            let ratio = ((m.visual_width - m.max_allowed_width) / m.total_shrink.max(1e-3)) as f64;
            badness = 125.0 * ratio * ratio * ratio;
        }
        if has_start && m.visual_width < 2.2 * font_size && max_w > 4.0 * font_size {
            extra_penalty += 250.0;
        }
        let d = 1.0 + badness + extra_penalty;
        return d * d + 50.0;
    }

    let badness = if m.visual_width > m.max_allowed_width + FIT_EPSILON_PX {
        let ratio = ((m.visual_width - m.max_allowed_width) / m.total_shrink.max(1e-3)) as f64;
        (125.0 * ratio * ratio * ratio).min(10_000.0)
    } else {
        let need = (max_w - m.effective_width).max(0.0);
        if need <= 0.5 {
            0.0
        } else {
            // Agree with 3-tier justification in `compute_line_adjustment`:
            // Tier-1a (CJK-Latin glue) + Tier-1b (punctuation breath) + Tier-2 flex gaps.
            let _ = m.punct_breath_count;
            let comfortable = m.cjk_latin_stretch
                + m.punct_breath_stretch
                + (m.flex_gaps as f32) * (0.15 * font_size);
            let mut b = if comfortable > 1e-3 {
                let ratio = (need / comfortable) as f64;
                (100.0 * ratio * ratio * ratio).min(10_000.0)
            } else {
                10_000.0
            };
            if max_w > 1.0 && need > max_w * 0.40 {
                b += ((need / max_w) as f64) * 2000.0;
            }
            b
        }
    };

    let d = 1.0 + badness + extra_penalty;
    d * d + 50.0
}

#[inline]
fn trim_trailing_spaces(clusters: &[Cluster], start: usize, end: usize) -> usize {
    let mut vis = end;
    while vis > start && clusters[vis - 1].is_space {
        vis -= 1;
    }
    if vis == start { end } else { vis }
}

#[inline]
fn skip_spaces(clusters: &[Cluster], mut idx: usize, limit: usize) -> usize {
    while idx < limit && clusters[idx].is_space {
        idx += 1;
    }
    idx
}

/// Find the longest forced line prefix starting at `start` when no legal break
/// opportunity fits within `max_w`, while still protecting unbreakable `——`/`……`
/// pairs whenever possible.
fn forced_break_end(
    scratch: &ParagraphScratch,
    start: usize,
    limit: usize,
    max_w: f32,
    config: &LayoutConfig,
) -> usize {
    let mut best = start + 1;
    let mut end = start + 1;
    while end <= limit {
        let vis_end = trim_trailing_spaces(&scratch.clusters, start, end);
        let m = evaluate_line(scratch, start, vis_end, max_w, config);
        if end > start + 1 && m.visual_width > m.max_allowed_width + m.total_shrink + FIT_EPSILON_PX {
            break;
        }
        best = end;
        end += 1;
    }
    // Avoid splitting an unbreakable pair (`——` or `……`) if pulling back 1 keeps progress.
    if best < limit
        && best > start + 1
        && is_unbreakable_pair(
            scratch.clusters[best - 1].first_char,
            scratch.clusters[best].first_char,
        )
    {
        best -= 1;
    }
    best
}

fn solve_window_dp(
    scratch: &mut ParagraphScratch,
    win_start: usize,
    win_end: usize,
    is_para_tail: bool,
    full_width: f32,
    first_indent: f32,
    config: &LayoutConfig,
) {
    let len = win_end - win_start;
    let font_size = config.font_size.max(1.0);

    scratch.dp_cost.clear();
    scratch.dp_cost.resize(len + 1, f64::INFINITY);
    scratch.dp_prev.clear();
    scratch.dp_prev.resize(len + 1, usize::MAX);
    scratch.dp_vis_end.clear();
    scratch.dp_vis_end.resize(len + 1, 0);
    scratch.dp_line_w.clear();
    scratch.dp_line_w.resize(len + 1, 0.0);
    scratch.dp_hang_w.clear();
    scratch.dp_hang_w.resize(len + 1, 0.0);

    scratch.dp_cost[0] = 0.0;

    for rel_start in 0..len {
        let base_cost = scratch.dp_cost[rel_start];
        if !base_cost.is_finite() {
            continue;
        }
        let start = win_start + rel_start;
        // Continuation lines should not start with skipped whitespace.
        if start > 0 && scratch.clusters[start].is_space {
            continue;
        }

        let indent = if start == 0 { first_indent } else { 0.0 };
        let max_w = (full_width - indent).max(1.0);
        let hard_stop_w = max_w + 1.5 * font_size;

        let mut found_feasible = false;
        for end in (start + 1)..=win_end {
            let is_end_of_window = end == win_end;
            let brk_kind = if is_end_of_window {
                BREAK_CLEAN
            } else {
                scratch.clusters[end].break_kind_before
            };

            let vis_end = trim_trailing_spaces(&scratch.clusters, start, end);
            let m = evaluate_line(scratch, start, vis_end, max_w, config);

            if brk_kind != BREAK_FORBIDDEN {
                let fits = m.visual_width <= m.max_allowed_width + m.total_shrink + FIT_EPSILON_PX;
                if fits {
                    found_feasible = true;
                    let next_start = skip_spaces(&scratch.clusters, end, win_end);
                    let rel_next = next_start - win_start;
                    let is_final = is_para_tail && next_start == win_end;
                    let cost = base_cost
                        + line_demerits(&m, max_w, font_size, is_final, start > 0, brk_kind);
                    if cost < scratch.dp_cost[rel_next] {
                        scratch.dp_cost[rel_next] = cost;
                        scratch.dp_prev[rel_next] = rel_start;
                        scratch.dp_vis_end[rel_next] = vis_end;
                        scratch.dp_line_w[rel_next] = m.effective_width;
                        scratch.dp_hang_w[rel_next] = m.hanging_width;
                    }
                }
            }

            // Monotonic early exit once the candidate line exceeds max_w + overhang/shrink margin.
            if m.raw_width > hard_stop_w + m.total_shrink {
                break;
            }
        }

        if !found_feasible {
            let end = forced_break_end(scratch, start, win_end, max_w, config);
            let vis_end = trim_trailing_spaces(&scratch.clusters, start, end);
            let m = evaluate_line(scratch, start, vis_end, max_w, config);
            let next_start = skip_spaces(&scratch.clusters, end, win_end);
            let rel_next = next_start - win_start;
            let cost = base_cost + 1e9;
            if cost < scratch.dp_cost[rel_next] {
                scratch.dp_cost[rel_next] = cost;
                scratch.dp_prev[rel_next] = rel_start;
                scratch.dp_vis_end[rel_next] = vis_end;
                scratch.dp_line_w[rel_next] = m.effective_width;
                scratch.dp_hang_w[rel_next] = m.hanging_width;
            }
        }
    }

    // Reconstruct optimal break path into `scratch.path`.
    scratch.path.clear();
    let mut cur = len;
    while cur > 0 {
        let prev = scratch.dp_prev[cur];
        if prev == usize::MAX || prev >= cur {
            break;
        }
        scratch.path.push((
            win_start + prev,
            scratch.dp_vis_end[cur],
            scratch.dp_line_w[cur],
            scratch.dp_hang_w[cur],
        ));
        cur = prev;
    }
    scratch.path.reverse();
}

/// Wrap a single trimmed paragraph using either bounded-window optimal
/// Box-Glue-Penalty breaking (`config.optimal_line_break == true`) or greedy
/// wrapping (`config.optimal_line_break == false`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn wrap_paragraph_lines(
    para: &str,
    para_doc_offset: usize,
    para_lead_bytes: usize,
    paragraph_index: usize,
    config: &LayoutConfig,
    measurer: &impl GlyphMeasurer,
    scratch: &mut ParagraphScratch,
    mut emit: impl FnMut(LaidOutLine),
) {
    build_clusters_and_prefixes(para, para_doc_offset, config, measurer, scratch);
    let n = scratch.clusters.len();
    if n == 0 {
        return;
    }

    let full_width = config.width.max(1.0);
    let first_indent = config.first_line_indent();

    if !config.optimal_line_break {
        wrap_paragraph_greedy(
            scratch,
            para_doc_offset,
            para_lead_bytes,
            paragraph_index,
            full_width,
            first_indent,
            config,
            emit,
        );
        return;
    }

    let mut win_start = 0usize;
    while win_start < n {
        if win_start > 0 {
            win_start = skip_spaces(&scratch.clusters, win_start, n);
            if win_start >= n {
                break;
            }
        }
        let win_end = (win_start + DP_WINDOW_CLUSTERS).min(n);
        let is_para_tail = win_end == n;
        solve_window_dp(
            scratch,
            win_start,
            win_end,
            is_para_tail,
            full_width,
            first_indent,
            config,
        );

        let commit_limit = if is_para_tail || scratch.path.len() <= 2 {
            scratch.path.len()
        } else {
            ((scratch.path.len() * DP_COMMIT_FRACTION_NUM) / DP_COMMIT_FRACTION_DEN).max(1)
        };

        let mut next_win_start = win_end;
        for idx in 0..commit_limit {
            let (start, vis_end, line_width, hanging_width) = scratch.path[idx];
            let byte_start = scratch.clusters[start].byte_start;
            let byte_end = scratch.clusters[vis_end - 1].byte_end;
            let para_byte_start = para_lead_bytes + (byte_start - para_doc_offset);
            let para_byte_end = para_lead_bytes + (byte_end - para_doc_offset);
            let indent = if start == 0 { first_indent } else { 0.0 };
            let after_vis = skip_spaces(&scratch.clusters, vis_end, n);
            let is_para_end = is_para_tail && after_vis >= n;

            emit(LaidOutLine {
                byte_start,
                byte_end,
                para_byte_start,
                para_byte_end,
                y: 0.0,
                indent,
                width: line_width,
                hanging_width,
                paragraph_index,
                is_paragraph_end: is_para_end,
                can_justify: config.justify && !is_para_end,
            });
            next_win_start = after_vis;
        }

        if next_win_start <= win_start {
            break;
        }
        win_start = next_win_start;
    }
}

#[allow(clippy::too_many_arguments)]
fn wrap_paragraph_greedy(
    scratch: &ParagraphScratch,
    para_doc_offset: usize,
    para_lead_bytes: usize,
    paragraph_index: usize,
    full_width: f32,
    first_indent: f32,
    config: &LayoutConfig,
    mut emit: impl FnMut(LaidOutLine),
) {
    let n = scratch.clusters.len();
    let font_size = config.font_size.max(1.0);
    let mut pos = 0usize;

    while pos < n {
        if pos > 0 {
            pos = skip_spaces(&scratch.clusters, pos, n);
            if pos >= n {
                break;
            }
        }
        let indent = if pos == 0 { first_indent } else { 0.0 };
        let max_w = (full_width - indent).max(1.0);
        let hard_stop_w = max_w + 1.5 * font_size;

        let mut best_clean: Option<(usize, usize, LineMetrics)> = None;
        let mut best_soft: Option<(usize, usize, LineMetrics)> = None;

        for end in (pos + 1)..=n {
            let brk_kind = if end == n {
                BREAK_CLEAN
            } else {
                scratch.clusters[end].break_kind_before
            };
            let vis_end = trim_trailing_spaces(&scratch.clusters, pos, end);
            let m = evaluate_line(scratch, pos, vis_end, max_w, config);
            let fits = m.visual_width <= m.max_allowed_width + m.total_shrink + FIT_EPSILON_PX;
            if fits {
                if brk_kind == BREAK_CLEAN || brk_kind == BREAK_SOFT_HYPHEN {
                    best_clean = Some((end, vis_end, m));
                } else if brk_kind == BREAK_SOFT_PENALTY {
                    best_soft = Some((end, vis_end, m));
                }
            }
            if m.raw_width > hard_stop_w + m.total_shrink {
                break;
            }
        }

        let (end, vis_end, m) = if let Some(hit) = best_clean {
            hit
        } else if let Some(hit) = best_soft {
            hit
        } else {
            let end = forced_break_end(scratch, pos, n, max_w, config);
            let vis_end = trim_trailing_spaces(&scratch.clusters, pos, end);
            let m = evaluate_line(scratch, pos, vis_end, max_w, config);
            (end, vis_end, m)
        };

        let byte_start = scratch.clusters[pos].byte_start;
        let byte_end = scratch.clusters[vis_end - 1].byte_end;
        let para_byte_start = para_lead_bytes + (byte_start - para_doc_offset);
        let para_byte_end = para_lead_bytes + (byte_end - para_doc_offset);
        let next_pos = skip_spaces(&scratch.clusters, end, n);
        let is_para_end = next_pos >= n;

        emit(LaidOutLine {
            byte_start,
            byte_end,
            para_byte_start,
            para_byte_end,
            y: 0.0,
            indent,
            width: m.effective_width,
            hanging_width: m.hanging_width,
            paragraph_index,
            is_paragraph_end: is_para_end,
            can_justify: config.justify && !is_para_end,
        });

        pos = next_pos;
    }
}

/// Compute the total Box-Glue-Penalty demerits score for a sequence of laid-out
/// lines belonging to a paragraph, useful for comparing optimal vs greedy
/// line-breaking quality in benchmarks and tests.
pub fn paragraph_demerits(
    lines: &[LaidOutLine],
    source: &str,
    config: &LayoutConfig,
    measurer: &impl GlyphMeasurer,
) -> f64 {
    let font_size = config.font_size.max(1.0);
    let full_width = config.width.max(1.0);
    let mut scratch = ParagraphScratch::new();
    let mut total = 0.0_f64;

    for (idx, line) in lines.iter().enumerate() {
        let s = line.text(source);
        if s.is_empty() {
            continue;
        }
        build_clusters_and_prefixes(s, line.byte_start, config, measurer, &mut scratch);
        let n = scratch.clusters.len();
        if n == 0 {
            continue;
        }
        let max_w = (full_width - line.indent).max(1.0);
        let m = evaluate_line(&scratch, 0, n, max_w, config);
        total += line_demerits(
            &m,
            max_w,
            font_size,
            line.is_paragraph_end,
            idx > 0,
            BREAK_CLEAN,
        );
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::EstimateMeasurer;
    use crate::paginate::paginate;

    #[test]
    fn adjacent_punctuation_compression_and_line_start_trim() {
        let cfg = LayoutConfig {
            width: 400.0,
            height: 400.0,
            font_size: 20.0,
            first_line_indent_em: 0.0,
            justify: false,
            punctuation_compression: true,
            cjk_latin_spacing: true,
            hanging_punctuation: true,
            optimal_line_break: true,
            ..LayoutConfig::default()
        };

        // 1. Closing + Opening: `”，“` -> two adjacent fullwidth punctuation squeeze by 0.5em each.
        let pos1 = layout_line_positions("甲”，“乙", 0.0, false, &cfg, &EstimateMeasurer);
        assert_eq!(pos1.len(), 5);
        // `甲` at 0 (adv 20), `”` at 20 (adv 17), `，` squeezed -10 -> x = 27 (adv 20),
        // `“` squeezed -10 -> x = 37 (adv 17), `乙` at 54.
        assert!((pos1[0].x - 0.0).abs() < 1e-4);
        assert!((pos1[1].x - 20.0).abs() < 1e-4);
        assert!((pos1[2].x - 27.0).abs() < 1e-4, "expected 0.5em squeeze on ”， got {}", pos1[2].x);
        assert!((pos1[3].x - 37.0).abs() < 1e-4, "expected 0.5em squeeze on ，“, got {}", pos1[3].x);

        // 2. Closing + Closing + Closing: `》。”`
        let pos2 = layout_line_positions("书》。”", 0.0, false, &cfg, &EstimateMeasurer);
        assert_eq!(pos2.len(), 4);
        // `书` 0..20, `》` 20..40, `。` squeezed -10 -> 30..50, `”` squeezed -10 -> 40.
        assert!((pos2[1].x - 20.0).abs() < 1e-4);
        assert!((pos2[2].x - 30.0).abs() < 1e-4);
        assert!((pos2[3].x - 40.0).abs() < 1e-4);

        // 3. Line-start opening trim + Opening + Opening: `《“甲`
        let pos3 = layout_line_positions("《“甲", 0.0, false, &cfg, &EstimateMeasurer);
        assert_eq!(pos3.len(), 3);
        // `《` trimmed left by 0.5em (-10.0), `“` squeezed by -10.0 -> x = 0.0, `甲` at 17.0.
        assert!((pos3[0].x - (-10.0)).abs() < 1e-4, "expected -0.5em trim, got {}", pos3[0].x);
        assert!((pos3[1].x - 0.0).abs() < 1e-4, "expected 0.5em squeeze on 《“, got {}", pos3[1].x);

        // Compare against compression disabled: positions are uncompressed.
        let cfg_off = LayoutConfig {
            punctuation_compression: false,
            ..cfg
        };
        let pos3_off = layout_line_positions("《“甲", 0.0, false, &cfg_off, &EstimateMeasurer);
        assert!((pos3_off[0].x - 0.0).abs() < 1e-4);
        assert!((pos3_off[1].x - 20.0).abs() < 1e-4);
        assert!(pos3[2].x < pos3_off[2].x - 19.0);
    }

    #[test]
    fn unbreakable_em_dash_and_ellipsis_pairs_never_split_across_lines() {
        let samples = [
            "甲乙丙丁戊己庚辛壬——癸子丑寅卯辰巳午未申",
            "甲乙丙丁戊己庚辛壬……癸子丑寅卯辰巳午未申",
            "甲——乙……丙——丁……戊",
        ];
        for optimal in [false, true] {
            for width in [44.0_f32, 66.0, 176.0, 198.0, 220.0] {
                let cfg = LayoutConfig {
                    width,
                    height: 800.0,
                    font_size: 22.0,
                    first_line_indent_em: 0.0,
                    optimal_line_break: optimal,
                    ..LayoutConfig::default()
                };
                for text in &samples {
                    let doc = paginate(text, &cfg, &EstimateMeasurer);
                    let lines: Vec<&str> = doc
                        .pages
                        .iter()
                        .flat_map(|p| &p.lines)
                        .map(|l| l.text(text))
                        .collect();
                    for w in lines.windows(2) {
                        let ends_dash = w[0].ends_with('\u{2014}') && !w[0].ends_with("\u{2014}\u{2014}");
                        let starts_dash = w[1].starts_with('\u{2014}') && !w[1].starts_with("\u{2014}\u{2014}");
                        assert!(
                            !(ends_dash && starts_dash),
                            "split —— across lines {w:?} (width={width}, optimal={optimal})"
                        );
                        let ends_ell = w[0].ends_with('\u{2026}') && !w[0].ends_with("\u{2026}\u{2026}");
                        let starts_ell = w[1].starts_with('\u{2026}') && !w[1].starts_with("\u{2026}\u{2026}");
                        assert!(
                            !(ends_ell && starts_ell),
                            "split …… across lines {w:?} (width={width}, optimal={optimal})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn cjk_latin_and_cjk_digit_auto_spacing_glue_and_priority_justification() {
        let cfg = LayoutConfig {
            width: 300.0,
            height: 400.0,
            font_size: 20.0,
            first_line_indent_em: 0.0,
            justify: true,
            cjk_latin_spacing: true,
            ..LayoutConfig::default()
        };

        // Unjustified line: nominal 0.20em (4.0px) at each CJK-Latin / CJK-Digit boundary.
        let pos = layout_line_positions("第3章Kindle阅读", 0.0, false, &cfg, &EstimateMeasurer);
        // Boundaries: 第|3, 3|章, 章|K, e|阅
        let adv_di = EstimateMeasurer.advance('第', 20.0);
        let adv_3 = EstimateMeasurer.advance('3', 20.0);
        let adv_zhang = EstimateMeasurer.advance('章', 20.0);
        assert!(
            ((pos[1].x - pos[0].x) - (adv_di + 4.0)).abs() < 1e-4,
            "expected +0.2em glue between 第 and 3, got {}",
            pos[1].x - pos[0].x
        );
        assert!(
            ((pos[2].x - pos[1].x) - (adv_3 + 4.0)).abs() < 1e-4,
            "expected +0.2em glue between 3 and 章, got {}",
            pos[2].x - pos[1].x
        );
        assert!(
            ((pos[3].x - pos[2].x) - (adv_zhang + 4.0)).abs() < 1e-4,
            "expected +0.2em glue between 章 and K, got {}",
            pos[3].x - pos[2].x
        );

        // Justified line with small slack (6px across 4 CJK-Latin boundaries = +1.5px each,
        // within 0.12em = 2.4px stretch capacity): CJK-Latin glues absorb ALL slack first,
        // leaving CJK-CJK gap (`阅` -> `读`) untouched!
        let natural_end = pos.last().unwrap().x + pos.last().unwrap().advance;
        let cfg_tight_just = LayoutConfig {
            width: natural_end + 6.0,
            ..cfg
        };
        let jpos = layout_line_positions("第3章Kindle阅读", 0.0, true, &cfg_tight_just, &EstimateMeasurer);
        let cjk_gap = jpos[10].x - jpos[9].x; // 阅 -> 读
        assert!(
            (cjk_gap - 20.0).abs() < 1e-4,
            "CJK-CJK gap should stay untouched while CJK-Latin glue absorbs slack, got {cjk_gap}"
        );
        let glued_gap = jpos[1].x - jpos[0].x; // 第 -> 3
        assert!(
            (glued_gap - (adv_di + 4.0 + 1.5)).abs() < 1e-3,
            "CJK-Latin glue should stretch by 1.5px, got {glued_gap}"
        );
    }

    #[test]
    fn hanging_punctuation_allows_line_end_stop_to_overhang_optically() {
        // 10 ideographs = 220px = exact width; with hanging enabled, `，` hangs by 0.5em (11px).
        let text = "甲乙丙丁戊己庚辛壬癸，子丑寅卯";
        let cfg_hang = LayoutConfig {
            width: 220.0,
            height: 400.0,
            font_size: 22.0,
            first_line_indent_em: 0.0,
            hanging_punctuation: true,
            optimal_line_break: false,
            ..LayoutConfig::default()
        };
        let doc_hang = paginate(text, &cfg_hang, &EstimateMeasurer);
        let line0 = &doc_hang.pages[0].lines[0];
        assert_eq!(line0.text(text), "甲乙丙丁戊己庚辛壬癸，");
        assert!(
            (line0.hanging_width - 11.0).abs() < 1e-3,
            "expected 0.5em (11px) hanging_width, got {}",
            line0.hanging_width
        );
        assert_eq!(doc_hang.pages[0].lines[1].text(text), "子丑寅卯");

        // With hanging disabled, kinsoku must pull `癸，` onto line 2.
        let cfg_no_hang = LayoutConfig {
            hanging_punctuation: false,
            ..cfg_hang
        };
        let doc_no_hang = paginate(text, &cfg_no_hang, &EstimateMeasurer);
        assert_eq!(doc_no_hang.pages[0].lines[0].text(text), "甲乙丙丁戊己庚辛壬");
        assert_eq!(doc_no_hang.pages[0].lines[0].hanging_width, 0.0);
        assert_eq!(doc_no_hang.pages[0].lines[1].text(text), "癸，子丑寅卯");
    }

    #[test]
    fn optimal_line_break_produces_lower_badness_than_greedy_wrapping() {
        // Mixed CJK/English prose with long English tokens that cause ugly sparse lines
        // under greedy first-fit wrapping.
        let text = "在现代电子纸排版中，TypographyEngine 与 ProportionalKerningTable \
                    以及 InternationalizationSupport 共同决定了长段落的视觉灰度平衡，\
                    合理的断行策略能够避免某一行出现过大的字间距拉伸，同时防止段末出现孤字。";
        let base_cfg = LayoutConfig {
            width: 260.0,
            height: 800.0,
            font_size: 20.0,
            first_line_indent_em: 2.0,
            justify: true,
            punctuation_compression: true,
            cjk_latin_spacing: true,
            hanging_punctuation: true,
            optimal_line_break: false,
            ..LayoutConfig::default()
        };
        let opt_cfg = LayoutConfig {
            optimal_line_break: true,
            ..base_cfg
        };

        let greedy_doc = paginate(text, &base_cfg, &EstimateMeasurer);
        let optimal_doc = paginate(text, &opt_cfg, &EstimateMeasurer);

        let greedy_lines: Vec<LaidOutLine> = greedy_doc.pages.iter().flat_map(|p| p.lines.iter().copied()).collect();
        let optimal_lines: Vec<LaidOutLine> = optimal_doc.pages.iter().flat_map(|p| p.lines.iter().copied()).collect();

        let greedy_score = paragraph_demerits(&greedy_lines, text, &base_cfg, &EstimateMeasurer);
        let optimal_score = paragraph_demerits(&optimal_lines, text, &opt_cfg, &EstimateMeasurer);

        assert!(
            optimal_score < greedy_score,
            "expected optimal line breaking ({optimal_score:.1}) to beat greedy ({greedy_score:.1})"
        );
    }

    #[test]
    fn bounded_window_dp_handles_mega_paragraph_and_position_parity() {
        // 2200+ clusters (> 2 * DP_WINDOW_CLUSTERS) without any newline.
        let unit = "《红楼梦》第3回：“好了，Kindle阅读——真是太棒了……”";
        let mega = unit.repeat(90);
        let cfg = LayoutConfig {
            width: 360.0,
            height: 600.0,
            font_size: 20.0,
            first_line_indent_em: 2.0,
            justify: true,
            punctuation_compression: true,
            cjk_latin_spacing: true,
            hanging_punctuation: true,
            optimal_line_break: true,
            ..LayoutConfig::default()
        };

        let doc = paginate(&mega, &cfg, &EstimateMeasurer);
        assert!(doc.page_count() >= 3);

        // Verify contiguous full coverage with zero lost/duplicated text and zero split pairs.
        let mut reconstructed = String::with_capacity(mega.len());
        let mut prev_end = 0usize;
        for line in doc.pages.iter().flat_map(|p| &p.lines) {
            assert!(line.byte_start >= prev_end);
            assert!(line.byte_end > line.byte_start);
            let s = line.text(&mega);
            reconstructed.push_str(s);
            prev_end = line.byte_end;

            // Verify position_line_glyphs emits every scalar in exact order and
            // justified non-hanging lines stay aligned to config.width.
            let positions = layout_line_positions(s, line.indent, line.can_justify, &cfg, &EstimateMeasurer);
            assert_eq!(positions.len(), s.chars().count());
            if line.can_justify && line.hanging_width == 0.0 && let Some(last) = positions.last() {
                let (trailing_blank, _) = hanging_metrics(last.ch, last.advance, cfg.font_size, cfg.hanging_punctuation);
                let right_edge = last.x + last.advance - trailing_blank;
                assert!(
                    right_edge <= cfg.width + 0.5,
                    "justified line overflowed width ({right_edge} > {}) on {:?}",
                    cfg.width,
                    s
                );
            }
        }
        assert_eq!(reconstructed, mega);
    }

    #[test]
    fn tiered_justification_flushes_line_before_long_english_word_via_punct_breath_first() {
        let cfg = LayoutConfig {
            width: 392.0,
            height: 600.0,
            font_size: 19.0,
            first_line_indent_em: 2.0,
            justify: true,
            punctuation_compression: true,
            cjk_latin_spacing: true,
            hanging_punctuation: true,
            optimal_line_break: true,
            ..LayoutConfig::default()
        };
        let line = "“你看《三体》了吗？”林声把";
        let positions = layout_line_positions(
            line,
            cfg.first_line_indent(),
            true,
            &cfg,
            &EstimateMeasurer,
        );
        let last = positions.last().unwrap();
        let right_edge = last.x + last.advance;
        assert!(
            (right_edge - cfg.width).abs() < 0.25,
            "justified line before long English word should flush cleanly to right margin ({right_edge:.2} vs {:.2})",
            cfg.width
        );

        // Verify punctuation boundary (`”` -> `林`) absorbed more stretch than a plain ideograph pair (`林` -> `声`).
        let idx_close_quote = positions.iter().position(|g| g.ch == '”').unwrap();
        let idx_lin = idx_close_quote + 1;
        let idx_sheng = idx_lin + 1;
        let punct_gap = positions[idx_lin].x - (positions[idx_close_quote].x + positions[idx_close_quote].advance);
        let cjk_gap = positions[idx_sheng].x - (positions[idx_lin].x + positions[idx_lin].advance);
        assert!(
            punct_gap > cjk_gap + 2.0,
            "expected punctuation boundary gap ({punct_gap:.2}) to absorb Tier-1b stretch ahead of ideograph gap ({cjk_gap:.2})"
        );
    }

    #[test]
    fn optimal_dp_prefers_hanging_punctuation_over_stretching_17_ideographs() {
        let cfg = LayoutConfig {
            width: 342.0, // exact 18.0em at 19px
            height: 600.0,
            font_size: 19.0,
            first_line_indent_em: 0.0,
            justify: true,
            punctuation_compression: true,
            cjk_latin_spacing: true,
            hanging_punctuation: true,
            optimal_line_break: true,
            ..LayoutConfig::default()
        };
        let text = "精装纸书排版规范专门强调行尾标点悬挂，倘若一行排满十八个汉字后恰好紧接句号。普通算法只能把末字连同标点硬挤到下一行，让整行变得松散难看。";
        let doc = paginate(text, &cfg, &EstimateMeasurer);
        let page = doc.page(0).unwrap();
        assert!(
            page.lines[0].text(text).ends_with('，') && page.lines[0].hanging_width > 0.1,
            "line 0 should hang trailing comma instead of pulling ideograph down: {:?} (hang={})",
            page.lines[0].text(text),
            page.lines[0].hanging_width
        );
        // Also verify real skrifa Q26.6 advance rounding (19.000053px per em) still fits
        // 18 fullwidth ideographs + hanging punctuation cleanly in a 342.0px column.
        struct SkrifaRoundedMeasurer;
        impl GlyphMeasurer for SkrifaRoundedMeasurer {
            fn advance(&self, ch: char, font_size: f32) -> f32 {
                EstimateMeasurer.advance(ch, font_size) * (19.000053 / 19.0)
            }
        }
        let doc_rounded = paginate(text, &cfg, &SkrifaRoundedMeasurer);
        let page_r = doc_rounded.page(0).unwrap();
        assert!(
            page_r.lines[0].text(text).ends_with('，') && page_r.lines[0].hanging_width > 0.1,
            "rounded skrifa advance should still hang trailing comma: {:?} (hang={})",
            page_r.lines[0].text(text),
            page_r.lines[0].hanging_width
        );
        assert!(
            page_r.lines[1].text(text).ends_with('。') && page_r.lines[1].hanging_width > 0.1,
            "rounded skrifa advance should still hang trailing period: {:?} (hang={})",
            page_r.lines[1].text(text),
            page_r.lines[1].hanging_width
        );
    }

    #[test]
    fn japanese_small_kana_never_starts_wrapped_line() {
        let text = "きょうはカフェーでコーヒーをちょっとゆっくり飲んだ。";
        for optimal in [false, true] {
            for width in [100.0_f32, 120.0, 140.0, 160.0] {
                let cfg = LayoutConfig {
                    width,
                    height: 600.0,
                    font_size: 20.0,
                    first_line_indent_em: 0.0,
                    optimal_line_break: optimal,
                    ..LayoutConfig::default()
                };
                let doc = paginate(text, &cfg, &EstimateMeasurer);
                for line in doc.pages.iter().flat_map(|p| &p.lines) {
                    let s = line.text(text);
                    let first = s.chars().next().unwrap();
                    assert!(
                        !is_no_line_start(first),
                        "line started with forbidden Japanese small kana {first:?} in {s:?} (width={width}, optimal={optimal})"
                    );
                }
            }
        }
    }

    #[test]
    fn combining_marks_anchor_over_base_cluster_without_advancing() {
        // Even with a font reporting a non-zero advance for combining marks,
        // combining diacritics must anchor over their base glyph (`x == base_x`).
        struct NonZeroCombiningMeasurer;
        impl GlyphMeasurer for NonZeroCombiningMeasurer {
            fn advance(&self, ch: char, font_size: f32) -> f32 {
                if is_combining_mark(ch) {
                    font_size * 0.40
                } else {
                    EstimateMeasurer.advance(ch, font_size)
                }
            }
        }

        let cfg = LayoutConfig {
            width: 300.0,
            height: 400.0,
            font_size: 20.0,
            first_line_indent_em: 0.0,
            justify: false,
            ..LayoutConfig::default()
        };
        let glyphs = layout_line_positions("cafe\u{0301}s", 0.0, false, &cfg, &NonZeroCombiningMeasurer);
        assert_eq!(glyphs.len(), 6);
        let g_e = glyphs[3];
        let g_acute = glyphs[4];
        let g_s = glyphs[5];
        assert_eq!(g_e.ch, 'e');
        assert_eq!(g_acute.ch, '\u{0301}');
        assert_eq!(g_s.ch, 's');
        assert!(
            (g_acute.x - g_e.x).abs() < 1e-4,
            "combining mark x ({}) must equal base glyph x ({})",
            g_acute.x,
            g_e.x
        );
        assert_eq!(g_acute.advance, 0.0);
        assert!(
            (g_s.x - (g_e.x + g_e.advance)).abs() < 1e-4,
            "following glyph 's' x ({}) must immediately follow 'e' ({})",
            g_s.x,
            g_e.x + g_e.advance
        );
    }

    #[test]
    fn soft_hyphen_breaks_cleanly_with_visible_hyphen_and_hides_midline() {
        let word = "inter\u{00AD}national\u{00AD}ization";
        // Wide line: no break needed; soft hyphens are invisible and omitted from glyphs.
        let wide_cfg = LayoutConfig {
            width: 400.0,
            height: 400.0,
            font_size: 20.0,
            first_line_indent_em: 0.0,
            justify: false,
            ..LayoutConfig::default()
        };
        let wide_doc = paginate(word, &wide_cfg, &EstimateMeasurer);
        assert_eq!(wide_doc.pages[0].lines.len(), 1);
        let wide_glyphs = layout_line_positions(
            wide_doc.pages[0].lines[0].text(word),
            0.0,
            false,
            &wide_cfg,
            &EstimateMeasurer,
        );
        assert!(wide_glyphs.iter().all(|g| g.ch != '\u{00AD}' && g.ch != '-'));
        let rendered: String = wide_glyphs.iter().map(|g| g.ch).collect();
        assert_eq!(rendered, "internationalization");

        // Narrow line: breaks right after a soft hyphen and emits a visible '-' at line end.
        for optimal in [false, true] {
            let narrow_cfg = LayoutConfig {
                width: 95.0,
                height: 400.0,
                font_size: 20.0,
                first_line_indent_em: 0.0,
                justify: false,
                optimal_line_break: optimal,
                ..LayoutConfig::default()
            };
            let doc = paginate(word, &narrow_cfg, &EstimateMeasurer);
            let lines: Vec<&str> = doc.pages[0].lines.iter().map(|l| l.text(word)).collect();
            assert!(
                lines.len() >= 2,
                "expected soft-hyphen break on narrow width (optimal={optimal}), got {lines:?}"
            );
            assert!(
                lines[0].ends_with('\u{00AD}'),
                "expected first line to break at soft hyphen (optimal={optimal}), got {lines:?}"
            );
            let line0_glyphs = layout_line_positions(lines[0], 0.0, false, &narrow_cfg, &EstimateMeasurer);
            assert_eq!(line0_glyphs.last().unwrap().ch, '-');
            assert!(line0_glyphs.iter().all(|g| g.ch != '\u{00AD}'));
        }
    }

    #[test]
    fn punct_breath_count_agrees_with_dp_demerits() {
        let cfg = LayoutConfig {
            width: 240.0,
            height: 400.0,
            font_size: 20.0,
            first_line_indent_em: 0.0,
            justify: true,
            punctuation_compression: true,
            ..LayoutConfig::default()
        };
        // Two non-final lines of identical natural width (10em = 200px in a 240px column,
        // 40px slack), one with fullwidth punctuation breath boundaries and one pure ideographs.
        let with_punct = "甲乙，丙丁。戊己，庚";
        let plain_cjk = "甲乙丙丁戊己庚辛壬癸";
        let mut s_punct = ParagraphScratch::new();
        let mut s_plain = ParagraphScratch::new();
        build_clusters_and_prefixes(with_punct, 0, &cfg, &EstimateMeasurer, &mut s_punct);
        build_clusters_and_prefixes(plain_cjk, 0, &cfg, &EstimateMeasurer, &mut s_plain);
        let m_punct = evaluate_line(&s_punct, 0, s_punct.clusters.len(), cfg.width, &cfg);
        let m_plain = evaluate_line(&s_plain, 0, s_plain.clusters.len(), cfg.width, &cfg);
        assert!(m_punct.punct_breath_count >= 3);
        assert_eq!(m_plain.punct_breath_count, 0);
        assert!(m_punct.punct_breath_stretch > 0.0);

        let d_punct = line_demerits(&m_punct, cfg.width, cfg.font_size, false, false, BREAK_CLEAN);
        let d_plain = line_demerits(&m_plain, cfg.width, cfg.font_size, false, false, BREAK_CLEAN);
        assert!(
            d_punct < d_plain,
            "line with punctuation breath capacity ({d_punct:.1}) must have lower DP demerits than plain ideograph line ({d_plain:.1})"
        );
    }
}
