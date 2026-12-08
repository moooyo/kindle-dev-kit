//! Domain kit for Kindle E-ink comic and manga readers (`bilicomics` and
//! `aidokuForKindle`).
//!
//! Built directly on `kindle-hw`, `kindle-imaging`, and `kindle-eink-ui` with
//! zero external third-party dependencies:
//! - [`thumbs`]: `CoverThumbStore` unified `KTHM` `.g8` cover cache with
//!   bounded RAM LRU, bounded FAT32 disk LRU eviction, and strict
//!   `SurfaceClass::PhotoRaw` tagging.
//! - [`prefetch`]: `ComicPrefetchPipeline` single-thread prioritized background
//!   decode/crop/contrast/resize/dither/pre-encode worker (`current > +1 > +2 > -1`)
//!   with generation-based cancellation and byte-bounded RAM LRU.
//! - [`viewport`]: `ComicReaderController`, `ReadingMode` (`RightToLeft`,
//!   `LeftToRight`, `VerticalStrip`, `DoubleSpread`, `PanelSplit`),
//!   `ZoomPanState`, and consistent tap-vs-swipe `ReaderTurnIntent` mapping.

pub mod prefetch;
pub mod thumbs;
pub mod viewport;

pub use prefetch::{
    ComicPageDecoder, ComicPrefetchPipeline, DecodedGrayPage, KPW6_RAM_BUDGET_BYTES,
    PrefetchPipelineConfig, PrefetchPriority, PreparedComicPage, SCRIBE_RAM_BUDGET_BYTES,
};
pub use thumbs::{
    CoverThumbConfig, CoverThumbStore, DEFAULT_THUMB_DISK_BUDGET_BYTES,
    DEFAULT_THUMB_DISK_FILE_LIMIT, DEFAULT_THUMB_MAX_OBJECT_BYTES,
    DEFAULT_THUMB_RAM_BUDGET_BYTES, KTHM_MAGIC, ThumbError, decode_kthm, encode_kthm,
    thumb_cache_filename,
};
pub use viewport::{
    ComicAction, ComicReaderController, MAX_ZOOM, MIN_ZOOM, PanelSplitState, ReaderTurnIntent,
    ReadingMode, SpreadOptions, SpreadPair, VerticalStripState, ZoomPanState, plan_double_spreads,
};
