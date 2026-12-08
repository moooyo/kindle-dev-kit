//! Zero-dependency CJK/Latin pure-text layout and pagination engine shared by
//! text-first Kindle readers (`weread`, `legado-kindle`, and Aidoku text views).
//!
//! Features:
//! - CJK kinsoku (禁则 / 避头尾) line-start and line-end punctuation rules.
//! - Combining-mark & variation-selector clustering so diacritics never detach.
//! - Latin word wrapping with safe overlong-word splitting.
//! - Pluggable [`GlyphMeasurer`] trait (bring your own `skrifa`/`ttf-parser`
//!   font metrics or use [`EstimateMeasurer`] for fast fallback/testing).
//! - Exact UTF-8 byte offsets per line and per page with $O(\log P)$
//!   [`DocumentPages::page_for_byte_offset`] lookup across font-size changes.

pub mod kinsoku;
pub mod metrics;
pub mod paginate;

pub use kinsoku::{is_cjk_breakable, is_combining_mark, is_no_line_end, is_no_line_start};
pub use metrics::{CachedGlyphMeasurer, EstimateMeasurer, FnMeasurer, GlyphMeasurer};
pub use paginate::{
    DocumentPages, LaidOutLine, LaidOutPage, LayoutConfig, Paginator, extra_gap_per_break,
    extra_gap_per_break_capped, paginate, paginate_paragraphs,
};
