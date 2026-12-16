//! Domain kit for Kindle E-ink book readers (`weread` and `legado-kindle`).
//!
//! Built directly on `kindle-hw`, `kindle-text-layout`, and `kindle-eink-ui`
//! with zero external third-party dependencies:
//! - [`session`]: `BookReaderController` with `Arc<LaidOutPage>` zero-clone
//!   page turns, gesture mapping, and debounced `ProgressFlushPolicy`.
//! - [`prelayout`]: `ChapterPrelayoutWorker` single-thread background chapter
//!   pre-layout queue with generation-based cancellation.
//! - [`annotations`]: `InkAnnotationStore` EMR vector stroke persistence in a
//!   compact checksummed `KINK0001` binary format.
//! - [`chrome`]: shared `ReaderTypographyPrefs` and `FontChoice` state model.

pub mod annotations;
pub mod chrome;
pub mod engine;
pub mod prelayout;
pub mod search;
pub mod session;

pub use annotations::{
    AnnotationIoError, AnnotationPageKey, InkAnnotationStore, KINK_MAGIC, page_anchor_hash,
};
pub use chrome::{
    FontChoice, MAX_FONT_SIZE_PX, MAX_LINE_HEIGHT, MIN_FONT_SIZE_PX, MIN_LINE_HEIGHT,
    ReaderMargins, ReaderTypographyPrefs,
};
pub use engine::{
    ArcGlyphMeasurer, InkLayoutSignature, TextPrelayoutCache, build_annotation_page_key,
    build_layout_bound_annotation_key, compute_page_anchor_hash, save_ink_if_dirty,
};
pub use prelayout::{
    ChapterPrelayoutWorker, PrelayoutChapter, PrelayoutJob, PrelayoutKey, PrelayoutPriority,
};
pub use search::{InBookSearchHit, search_chapter_text, search_chapters};
pub use session::{
    BookReaderController, FlushReason, PageTurnOutcome, ProgressFlushPolicy, ReaderGestureAction,
    ReadingPosition,
};
