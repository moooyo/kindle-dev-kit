//! Zero-dependency CJK/Latin print-grade typography, layout, and pagination
//! engine shared by text-first Kindle readers (`weread`, `legado-kindle`, and
//! Aidoku text views).
//!
//! Features:
//! - CJK kinsoku (禁则 / 避头尾) line-start and line-end punctuation rules plus
//!   unbreakable `——`/`……` pairs and fine-grained GB/T 15834 / CLREQ classes.
//! - Fullwidth punctuation half-em compression and line-start optical trim.
//! - Automatic CJK–Latin / CJK–Digit optical spacing glue participating first
//!   in line justification.
//! - Optical right-margin hanging punctuation (`，。、；：`).
//! - Bounded-window Box-Glue-Penalty optimal paragraph line breaking.
//! - Combining-mark & variation-selector clustering so diacritics never detach.
//! - Pluggable [`GlyphMeasurer`] trait with optional pair kerning.
//! - Exact UTF-8 byte offsets per line and per page with $O(\log P)$
//!   [`DocumentPages::page_for_byte_offset`] lookup across font-size changes.

pub mod kinsoku;
pub mod metrics;
pub mod paginate;
pub mod rich;
pub mod typography;

pub use kinsoku::{
    CharClass, SqueezeSide, classify_char, is_cjk_breakable, is_cjk_latin_boundary,
    is_combining_mark, is_fullwidth_closing_or_stop_punct, is_fullwidth_opening_punct,
    is_hangable_line_end, is_no_line_end, is_no_line_start, is_unbreakable_pair,
    punct_squeeze_side,
};
pub use metrics::{CachedGlyphMeasurer, EstimateMeasurer, FnMeasurer, GlyphMeasurer, GlyphStyle};
pub use paginate::{
    BlockBoxSpec, DocumentPages, LaidOutLine, LaidOutPage, LayoutConfig, Paginator, PlacedBlockBox,
    extra_gap_per_break, extra_gap_per_break_capped, paginate, paginate_paragraphs,
    paginate_with_blocks,
};
pub use rich::{
    LineSpan, RichBlock, RichDocumentPages, RichLaidOutPage, RichPageItem, SpanStyle, StyledSpan,
    heading_font_size, paginate_rich_blocks,
};
pub use typography::{
    CJK_LATIN_MAX_EM, CJK_LATIN_MIN_EM, CJK_LATIN_NOMINAL_EM, MAX_HANGING_EM, PositionedGlyph,
    layout_line_positions, line_start_opening_trim, pair_punct_squeeze, paragraph_demerits,
    position_line_glyphs_with,
};
