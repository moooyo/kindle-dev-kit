//! Unified `ReaderEngine` facade in `kindle-reader-kit` combining both Text
//! (`kindle-book-kit::engine`) and Comic (`kindle-comic-kit::engine`) reader
//! engines behind one consistent API for all 4 Kindle reader applications.

use std::sync::Arc;

use kindle_eink_ui::types::{FontFamily, GrayImageRef, InlineImageSlot, RichTextSpan};
use kindle_text_layout::{LaidOutPage, LayoutConfig};

pub use kindle_book_kit::engine::{
    ArcGlyphMeasurer, InkLayoutSignature, TextPrelayoutCache, build_annotation_page_key,
    build_layout_bound_annotation_key, compute_page_anchor_hash, save_ink_if_dirty,
};
pub use kindle_book_kit::search::{InBookSearchHit, search_chapter_text, search_chapters};
pub use kindle_comic_kit::engine::{
    ComicViewportFrame, ComicViewportOptions, ComicViewportOutcome,
    MAX_VERTICAL_STRIP_WINDOW_TILES, compose_comic_viewport, compute_vertical_strip_height,
    pack_prepared_page_to_fb, split_wide_spread_pair_to_fb,
};

use crate::control::ReaderDrawerTab;
use crate::controller::ReaderController;
use crate::scene::{CompositePageScene, PageScene};

/// Unified viewport output across Text (`PageScene::Composite`) and Comic
/// (`ComicViewportOutcome`) reader modes.
#[derive(Clone, Debug)]
pub enum ReaderEngineViewport {
    /// Text/illustrated-book page scene ready for `render_reader_view_mapped`.
    Text(PageScene),
    /// Comic viewport outcome (`Ready` with full-bleed raster or `Pending`).
    Comic(ComicViewportOutcome),
}

/// Returns `true` only when the left TOC drawer is actively open, allowing host
/// apps to skip O(chapters) `Vec<TocItem>` allocations on every clean page turn.
#[inline]
pub fn is_toc_tab_active(controller: &ReaderController) -> bool {
    controller.panel.drawer.active_tab() == Some(ReaderDrawerTab::Toc)
}

/// Build a zero-copy [`PageScene::Composite`] sharing `Arc<LaidOutPage>` and
/// `Arc<str>` with optional rich spans and inline illustration slots.
pub fn build_text_page_scene(
    page: Arc<LaidOutPage>,
    source: Arc<str>,
    layout_config: LayoutConfig,
    font_family: FontFamily,
    rich_spans: Option<Arc<[RichTextSpan]>>,
    inline_images: Option<Arc<[InlineImageSlot]>>,
) -> PageScene {
    let mut comp = CompositePageScene::new(page, source, layout_config, font_family);
    if let Some(spans) = rich_spans {
        comp = comp.with_spans(spans);
    }
    if let Some(images) = inline_images {
        comp = comp.with_inline_images(images);
    }
    PageScene::Composite(comp)
}

/// Build an empty fallback [`PageScene::Composite`] for loading/uncached book
/// screens when chrome needs to remain interactive without chapter text.
pub fn empty_text_page_scene(font_family: FontFamily) -> PageScene {
    PageScene::Composite(CompositePageScene::new(
        Arc::new(LaidOutPage {
            page_index: 0,
            lines: Vec::new(),
            byte_start: 0,
            byte_end: 0,
            block_boxes: Vec::new(),
        }),
        Arc::from(""),
        LayoutConfig::default(),
        font_family,
    ))
}

/// Wrap a framebuffer-ready comic raster in [`PageScene::FullBleedRaster`] for
/// zero-overhead direct scanout.
#[inline]
pub fn build_comic_page_scene(image: GrayImageRef) -> PageScene {
    PageScene::FullBleedRaster(image)
}
