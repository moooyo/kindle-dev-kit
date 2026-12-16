//! Unified text reader engine primitives shared by `weread` and `legado-kindle`.
//!
//! Consolidates the text-reader engine glue previously duplicated across book
//! reader apps:
//! - [`ArcGlyphMeasurer`]: zero-overhead `GlyphMeasurer` adapter wrapping an
//!   `Arc<dyn GlyphMeasurer + Send + Sync>` for [`ChapterPrelayoutWorker`].
//! - [`compute_page_anchor_hash`] & [`build_annotation_page_key`]: char-boundary-safe
//!   deterministic page text anchors for Scribe Wacom EMR ink bindings.
//! - [`save_ink_if_dirty`]: atomic dirty-checked persistence of [`InkAnnotationStore`].
//! - [`TextPrelayoutCache`]: font-family-aware lifecycle wrapper around
//!   [`ChapterPrelayoutWorker`] (`ensure_worker`, `take_ready`, `enqueue`, `clear`).

use std::path::Path;
use std::sync::Arc;

use kindle_eink_ui::types::FontFamily;
use kindle_text_layout::{GlyphMeasurer, LaidOutPage};

use crate::annotations::{AnnotationPageKey, InkAnnotationStore, page_anchor_hash};
use crate::prelayout::{ChapterPrelayoutWorker, PrelayoutChapter, PrelayoutJob, PrelayoutKey};

/// Adapter exposing `Arc<dyn GlyphMeasurer + Send + Sync>` as a concrete
/// [`GlyphMeasurer`] suitable for [`ChapterPrelayoutWorker::new`].
pub struct ArcGlyphMeasurer(pub Arc<dyn GlyphMeasurer + Send + Sync>);

impl GlyphMeasurer for ArcGlyphMeasurer {
    fn advance(&self, ch: char, font_size: f32) -> f32 {
        self.0.advance(ch, font_size)
    }

    fn kerning(&self, left: char, right: char, font_size: f32) -> f32 {
        self.0.kerning(left, right, font_size)
    }
}

/// Compute a deterministic 64-bit page text anchor hash from `source` and
/// `page`'s `[byte_start..byte_end]` range without allocating.
///
/// Falls back cleanly to `byte_start as u64` if the range is empty or not on
/// UTF-8 character boundaries.
#[inline]
pub fn compute_page_anchor_hash(source: &str, page: &LaidOutPage) -> u64 {
    let start = page.byte_start.min(source.len());
    let end = page.byte_end.min(source.len()).max(start);
    if start < end && source.is_char_boundary(start) && source.is_char_boundary(end) {
        page_anchor_hash(&source[start..end])
    } else {
        start as u64
    }
}

/// Deterministic layout signature tying Scribe EMR stylus strokes to the exact
/// typography layout they were drawn on (`06-reader.md` §9).
///
/// When the user changes font, size, line height, margins, or writing
/// orientation, the signature changes so old strokes hide automatically and
/// reappear untouched when the original layout is restored.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct InkLayoutSignature {
    pub font_hash: u64,
    pub font_size_px: u16,
    pub line_height_tenths: u16,
    pub margin_left: u16,
    pub margin_top: u16,
    pub vertical: bool,
    pub rotated_180: bool,
}

impl InkLayoutSignature {
    /// Compute a stable 64-bit FNV-1a layout hash.
    pub fn hash64(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mix = |h: &mut u64, bytes: &[u8]| {
            for &b in bytes {
                *h ^= u64::from(b);
                *h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        mix(&mut h, &self.font_hash.to_le_bytes());
        mix(&mut h, &self.font_size_px.to_le_bytes());
        mix(&mut h, &self.line_height_tenths.to_le_bytes());
        mix(&mut h, &self.margin_left.to_le_bytes());
        mix(&mut h, &self.margin_top.to_le_bytes());
        mix(&mut h, &[u8::from(self.vertical), u8::from(self.rotated_180)]);
        h
    }
}

/// Build a layout-bound [`AnnotationPageKey`] that isolates EMR strokes per
/// `(book_id, chapter_index, page_text_anchor, InkLayoutSignature)` (`06-reader.md` §9).
pub fn build_layout_bound_annotation_key(
    book_id: &str,
    chapter_index: usize,
    source: &str,
    page: &LaidOutPage,
    layout: InkLayoutSignature,
) -> Option<AnnotationPageKey> {
    if book_id.is_empty() {
        return None;
    }
    let text_anchor = compute_page_anchor_hash(source, page);
    let combined = text_anchor ^ layout.hash64().rotate_left(17);
    Some(AnnotationPageKey::new(
        book_id.to_owned(),
        chapter_index,
        combined,
    ))
}

/// Build a deterministic [`AnnotationPageKey`] binding Scribe EMR ink strokes
/// to `(book_id, chapter_index, page_anchor_hash)`.
///
/// Returns `None` when `book_id` is empty.
pub fn build_annotation_page_key(
    book_id: &str,
    chapter_index: usize,
    source: &str,
    page: &LaidOutPage,
) -> Option<AnnotationPageKey> {
    if book_id.is_empty() {
        return None;
    }
    let anchor = compute_page_anchor_hash(source, page);
    Some(AnnotationPageKey::new(
        book_id.to_owned(),
        chapter_index,
        anchor,
    ))
}

/// Persist `store` atomically to `path` only when it contains unsaved strokes.
///
/// Returns `true` if an atomic write succeeded, `false` if clean or on I/O error.
pub fn save_ink_if_dirty(store: &mut InkAnnotationStore, path: &Path, fsync: bool) -> bool {
    if !store.is_dirty() {
        return false;
    }
    store.save_atomic(path, fsync).is_ok()
}

/// Font-family-aware lifecycle wrapper around [`ChapterPrelayoutWorker`].
///
/// Automatically respawns the worker whenever the active [`FontFamily`] changes
/// and exposes zero-boilerplate `take_ready`, `enqueue`, `clear`, and
/// `invalidate` operations shared by `weread` and `legado-kindle`.
pub struct TextPrelayoutCache {
    worker: Option<ChapterPrelayoutWorker>,
    active_family: Option<FontFamily>,
    max_cached: usize,
}

impl std::fmt::Debug for TextPrelayoutCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextPrelayoutCache")
            .field("running", &self.worker.is_some())
            .field("active_family", &self.active_family)
            .field("max_cached", &self.max_cached)
            .finish()
    }
}

impl TextPrelayoutCache {
    /// Create a lazily initialized pre-layout cache retaining up to `max_cached`
    /// pre-paginated chapters in RAM.
    pub fn new(max_cached: usize) -> Self {
        Self {
            worker: None,
            active_family: None,
            max_cached: max_cached.max(1),
        }
    }

    /// Ensure the background [`ChapterPrelayoutWorker`] is running for `family`,
    /// respawning it if `family` changed since the previous call.
    pub fn ensure_worker(
        &mut self,
        family: FontFamily,
        measurer: Arc<dyn GlyphMeasurer + Send + Sync>,
    ) -> &ChapterPrelayoutWorker {
        let needs_spawn = self.worker.is_none() || self.active_family != Some(family);
        if needs_spawn {
            self.worker = Some(ChapterPrelayoutWorker::new(
                Arc::new(ArcGlyphMeasurer(measurer)),
                self.max_cached,
            ));
            self.active_family = Some(family);
        }
        self.worker.as_ref().expect("worker just initialized")
    }

    /// Ensure the background worker is running using a concrete [`GlyphMeasurer`].
    pub fn ensure_worker_concrete<M>(
        &mut self,
        family: FontFamily,
        build_measurer: impl FnOnce() -> M,
    ) -> &ChapterPrelayoutWorker
    where
        M: GlyphMeasurer + Send + Sync + 'static,
    {
        let needs_spawn = self.worker.is_none() || self.active_family != Some(family);
        if needs_spawn {
            self.worker = Some(ChapterPrelayoutWorker::new(
                Arc::new(build_measurer()),
                self.max_cached,
            ));
            self.active_family = Some(family);
        }
        self.worker.as_ref().expect("worker just initialized")
    }

    /// Enqueue a [`PrelayoutJob`] if the worker is active.
    pub fn enqueue(&self, job: PrelayoutJob) {
        if let Some(worker) = self.worker.as_ref() {
            worker.enqueue(job);
        }
    }

    /// Consume a pre-laid-out chapter matching `(chapter_index, layout_fingerprint)`.
    pub fn take_ready(
        &self,
        chapter_index: usize,
        layout_fingerprint: u64,
    ) -> Option<PrelayoutChapter> {
        let worker = self.worker.as_ref()?;
        worker.take_ready(PrelayoutKey {
            chapter_index,
            layout_fingerprint,
        })
    }

    /// Cancel pending jobs and clear cached pre-laid-out chapters while keeping
    /// the worker thread alive.
    pub fn clear(&self) {
        if let Some(worker) = self.worker.as_ref() {
            worker.cancel_pending();
            worker.clear_ready();
        }
    }

    /// Drop the worker thread and reset active font family (e.g. after font reload).
    pub fn shutdown(&mut self) {
        self.worker = None;
        self.active_family = None;
    }

    /// Access the underlying worker if running.
    pub fn worker(&self) -> Option<&ChapterPrelayoutWorker> {
        self.worker.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kindle_text_layout::FnMeasurer;

    fn sample_page(byte_start: usize, byte_end: usize) -> LaidOutPage {
        LaidOutPage {
            page_index: 0,
            lines: Vec::new(),
            byte_start,
            byte_end,
            block_boxes: Vec::new(),
        }
    }

    #[test]
    fn anchor_hash_and_annotation_key_handle_utf8_and_invalid_bounds() {
        let src = "第一章 统一阅读器引擎\n正文开始。";
        let valid_page = sample_page(0, "第一章".len());
        let h1 = compute_page_anchor_hash(src, &valid_page);
        let h2 = page_anchor_hash("第一章");
        assert_eq!(h1, h2);

        // Non-char-boundary falls back cleanly to byte_start without panicking.
        let mid_char = sample_page(1, 5);
        assert_eq!(compute_page_anchor_hash(src, &mid_char), 1);

        assert!(build_annotation_page_key("", 0, src, &valid_page).is_none());
        let key = build_annotation_page_key("book-1", 3, src, &valid_page).unwrap();
        assert_eq!(key.book_id, "book-1");
        assert_eq!(key.chapter_idx, 3);
        assert_eq!(key.page_anchor, h2);
    }

    #[test]
    fn arc_glyph_measurer_and_prelayout_cache_switch_families_cleanly() {
        let measurer: Arc<dyn GlyphMeasurer + Send + Sync> =
            Arc::new(FnMeasurer(|_ch, sz| sz * 0.5));
        let adapter = ArcGlyphMeasurer(Arc::clone(&measurer));
        assert!((adapter.advance('A', 20.0) - 10.0).abs() < 1e-4);

        let mut cache = TextPrelayoutCache::new(2);
        let _ = cache.ensure_worker(FontFamily::Serif, Arc::clone(&measurer));
        assert_eq!(cache.active_family, Some(FontFamily::Serif));
        assert!(cache.worker().is_some());

        // Switching font family respawns the worker cleanly.
        let _ = cache.ensure_worker(FontFamily::Sans, Arc::clone(&measurer));
        assert_eq!(cache.active_family, Some(FontFamily::Sans));

        cache.clear();
        cache.shutdown();
        assert!(cache.worker().is_none());
        assert_eq!(cache.active_family, None);
    }

    #[test]
    fn save_ink_if_dirty_skips_clean_store() {
        let mut store = InkAnnotationStore::new();
        let path = std::env::temp_dir().join("kdk-engine-clean-ink-test.kink");
        assert!(!save_ink_if_dirty(&mut store, &path, false));
    }
}
