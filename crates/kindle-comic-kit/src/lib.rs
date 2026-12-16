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

pub mod engine;
pub mod prefetch;
pub mod render;
pub mod thumbs;
pub mod viewport;

pub use engine::{
    ComicViewportFrame, ComicViewportOptions, ComicViewportOutcome,
    MAX_VERTICAL_STRIP_WINDOW_TILES, compose_comic_viewport, compute_vertical_strip_height,
    pack_prepared_page_to_fb, split_wide_spread_pair_to_fb,
};

pub use prefetch::{
    ComicPageDecoder, ComicPrefetchPipeline, DecodedGrayPage, KPW6_RAM_BUDGET_BYTES,
    PrefetchPipelineConfig, PrefetchPriority, PreparedComicPage, SCRIBE_RAM_BUDGET_BYTES,
};
pub use render::{
    ComicFitMode, ComicRenderOptions, pack_prepared_page_with_adjustments,
    pack_upright_buffer_to_fb, render_double_spread_to_fb, render_panel_box_to_fb,
    render_vertical_strip_to_fb, render_zoomed_page_to_fb, shared_decode_buffer_pool,
    split_wide_spread_to_fb, upright_canvas_size,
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
