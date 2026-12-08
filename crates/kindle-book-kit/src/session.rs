//! Core book reader session state machine (`BookReaderController`), gesture
//! mapping, zero-clone `Arc<LaidOutPage>` storage, and debounced reading
//! position flush scheduling (`ProgressFlushPolicy`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use kindle_eink_ui::input::Gesture;
use kindle_eink_ui::types::RefreshIntent;
use kindle_hw::gestures::{
    ReadingDirection, TapAction, TapZonePreset, resolve_swipe_turn, resolve_tap_zone,
};
use kindle_hw::refresh::SwipeDirection;
use kindle_text_layout::{DocumentPages, LaidOutPage};

/// Policy governing when dirty reading positions should be flushed to disk/DB.
///
/// Never forces `fsync` on every page turn; instead batches progress writes
/// behind an idle debounce timer, a turn-count ceiling, chapter boundaries, or
/// sleep/exit transitions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProgressFlushPolicy {
    /// Wait this long after the last page turn before flushing idle progress.
    pub idle_debounce: Duration,
    /// Flush once this many consecutive turns have accumulated without a flush.
    pub max_turns_before_flush: usize,
    /// Immediately recommend a flush when switching chapters.
    pub flush_on_chapter_change: bool,
    /// Immediately recommend a flush when entering sleep or exiting the app.
    pub flush_on_sleep_or_exit: bool,
}

impl Default for ProgressFlushPolicy {
    fn default() -> Self {
        Self {
            idle_debounce: Duration::from_secs(5),
            max_turns_before_flush: 12,
            flush_on_chapter_change: true,
            flush_on_sleep_or_exit: true,
        }
    }
}

/// Reason a reading-position persistence flush is due.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FlushReason {
    IdleDebounce,
    TurnThreshold,
    ChapterBoundary,
    SleepOrExit,
    Explicit,
}

/// Snapshot of the user's current reading position for persistence or status bar.
#[derive(Clone, Debug, PartialEq)]
pub struct ReadingPosition {
    pub book_id: String,
    pub chapter_index: usize,
    pub page_index: usize,
    pub page_count: usize,
    pub byte_offset: usize,
    pub chapter_total_bytes: usize,
    pub progress_ratio: f32,
}

/// High-level reader action produced by mapping a touch [`Gesture`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ReaderGestureAction {
    None,
    PreviousPage { intent: RefreshIntent },
    NextPage { intent: RefreshIntent },
    ToggleMenu,
    LongPress { x: f32, y: f32 },
}

/// Outcome of attempting to turn or jump pages inside [`BookReaderController`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageTurnOutcome {
    Stayed,
    PageChanged {
        page_index: usize,
        page_count: usize,
        intent: RefreshIntent,
    },
    NeedPreviousChapter,
    NeedNextChapter,
}

/// Book reader session controller managing `Arc<LaidOutPage>` pages without
/// per-turn cloning, gesture-to-action mapping, and debounced progress flushes.
#[derive(Clone, Debug)]
pub struct BookReaderController {
    book_id: String,
    chapter_index: usize,
    chapter_count: usize,
    page_index: usize,
    pages: Vec<Arc<LaidOutPage>>,
    chapter_total_bytes: usize,
    tap_zone_preset: TapZonePreset,
    reading_direction: ReadingDirection,
    flush_policy: ProgressFlushPolicy,
    dirty_progress: bool,
    last_turn_at: Option<Instant>,
    turns_since_flush: usize,
}

impl BookReaderController {
    pub fn new(
        book_id: impl Into<String>,
        chapter_count: usize,
        flush_policy: ProgressFlushPolicy,
    ) -> Self {
        Self {
            book_id: book_id.into(),
            chapter_index: 0,
            chapter_count,
            page_index: 0,
            pages: Vec::new(),
            chapter_total_bytes: 0,
            tap_zone_preset: TapZonePreset::StandardThreeZone,
            reading_direction: ReadingDirection::LeftToRight,
            flush_policy,
            dirty_progress: false,
            last_turn_at: None,
            turns_since_flush: 0,
        }
    }

    pub fn book_id(&self) -> &str {
        &self.book_id
    }

    pub const fn chapter_index(&self) -> usize {
        self.chapter_index
    }

    pub const fn chapter_count(&self) -> usize {
        self.chapter_count
    }

    pub fn set_chapter_count(&mut self, chapter_count: usize) {
        self.chapter_count = chapter_count;
    }

    pub const fn page_index(&self) -> usize {
        self.page_index
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn set_tap_zone_preset(&mut self, preset: TapZonePreset) {
        self.tap_zone_preset = preset;
    }

    pub fn set_reading_direction(&mut self, direction: ReadingDirection) {
        self.reading_direction = direction;
    }

    pub const fn flush_policy(&self) -> ProgressFlushPolicy {
        self.flush_policy
    }

    pub fn set_flush_policy(&mut self, policy: ProgressFlushPolicy) {
        self.flush_policy = policy;
    }

    /// Borrow the active page via cheap `Arc` clone (zero line-vector cloning).
    #[inline]
    pub fn current_page(&self) -> Option<Arc<LaidOutPage>> {
        self.pages.get(self.page_index).cloned()
    }

    /// Peek an adjacent page (`delta = -1` or `+1`) via cheap `Arc` clone.
    pub fn peek_page(&self, delta: isize) -> Option<Arc<LaidOutPage>> {
        let idx = self.page_index.checked_add_signed(delta)?;
        self.pages.get(idx).cloned()
    }

    /// Install a freshly paginated [`DocumentPages`] for `chapter_index`.
    /// Returns `Some(FlushReason::ChapterBoundary)` if a chapter change occurred
    /// and the policy requests immediate flushing.
    pub fn set_chapter_pages(
        &mut self,
        chapter_index: usize,
        doc: DocumentPages,
        initial_byte_offset: Option<usize>,
        start_at_end: bool,
        now: Instant,
    ) -> Option<FlushReason> {
        let arc_pages: Vec<Arc<LaidOutPage>> = doc.pages.into_iter().map(Arc::new).collect();
        self.set_chapter_arc_pages(
            chapter_index,
            arc_pages,
            doc.total_bytes,
            initial_byte_offset,
            start_at_end,
            now,
        )
    }

    /// Install pre-wrapped `Arc<LaidOutPage>` pages (e.g. directly from
    /// [`crate::prelayout::ChapterPrelayoutWorker`]) with zero page cloning.
    pub fn set_chapter_arc_pages(
        &mut self,
        chapter_index: usize,
        pages: Vec<Arc<LaidOutPage>>,
        total_bytes: usize,
        initial_byte_offset: Option<usize>,
        start_at_end: bool,
        now: Instant,
    ) -> Option<FlushReason> {
        let chapter_changed = !self.pages.is_empty() && chapter_index != self.chapter_index;
        self.chapter_index = chapter_index;
        self.chapter_total_bytes = total_bytes;
        self.pages = pages;

        self.page_index = if self.pages.is_empty() {
            0
        } else if let Some(offset) = initial_byte_offset {
            self.find_page_for_offset(offset)
        } else if start_at_end {
            self.pages.len() - 1
        } else {
            0
        };

        if chapter_changed {
            self.record_position_change(now);
            if self.flush_policy.flush_on_chapter_change {
                return Some(FlushReason::ChapterBoundary);
            }
        }
        None
    }

    /// Current UTF-8 byte offset at the start of the active page.
    pub fn current_byte_offset(&self) -> usize {
        self.pages
            .get(self.page_index)
            .map_or(0, |page| page.byte_start)
    }

    /// Compute the current [`ReadingPosition`] snapshot.
    pub fn reading_position(&self) -> ReadingPosition {
        let page_count = self.pages.len();
        let byte_offset = self.current_byte_offset();
        let chapter_ratio = if page_count <= 1 {
            1.0
        } else {
            (self.page_index as f32) / ((page_count - 1) as f32)
        };
        let progress_ratio = if self.chapter_count == 0 {
            chapter_ratio
        } else {
            ((self.chapter_index as f32) + chapter_ratio) / (self.chapter_count as f32)
        }
        .clamp(0.0, 1.0);
        ReadingPosition {
            book_id: self.book_id.clone(),
            chapter_index: self.chapter_index,
            page_index: self.page_index,
            page_count,
            byte_offset,
            chapter_total_bytes: self.chapter_total_bytes,
            progress_ratio,
        }
    }

    /// Advance one page forward, or signal [`PageTurnOutcome::NeedNextChapter`].
    pub fn turn_next(&mut self, swipe: Option<SwipeDirection>, now: Instant) -> PageTurnOutcome {
        if self.pages.is_empty() {
            return PageTurnOutcome::Stayed;
        }
        if self.page_index + 1 < self.pages.len() {
            self.page_index += 1;
            self.record_position_change(now);
            PageTurnOutcome::PageChanged {
                page_index: self.page_index,
                page_count: self.pages.len(),
                intent: RefreshIntent::PageTurn { swipe },
            }
        } else if self.chapter_index + 1 < self.chapter_count {
            PageTurnOutcome::NeedNextChapter
        } else {
            PageTurnOutcome::Stayed
        }
    }

    /// Move one page backward, or signal [`PageTurnOutcome::NeedPreviousChapter`].
    pub fn turn_prev(&mut self, swipe: Option<SwipeDirection>, now: Instant) -> PageTurnOutcome {
        if self.pages.is_empty() {
            return PageTurnOutcome::Stayed;
        }
        if self.page_index > 0 {
            self.page_index -= 1;
            self.record_position_change(now);
            PageTurnOutcome::PageChanged {
                page_index: self.page_index,
                page_count: self.pages.len(),
                intent: RefreshIntent::PageTurn { swipe },
            }
        } else if self.chapter_index > 0 {
            PageTurnOutcome::NeedPreviousChapter
        } else {
            PageTurnOutcome::Stayed
        }
    }

    /// Jump directly to a clamped page index inside the active chapter.
    pub fn jump_to_page(&mut self, page_index: usize, now: Instant) -> PageTurnOutcome {
        if self.pages.is_empty() {
            return PageTurnOutcome::Stayed;
        }
        let target = page_index.min(self.pages.len() - 1);
        if target == self.page_index {
            return PageTurnOutcome::Stayed;
        }
        self.page_index = target;
        self.record_position_change(now);
        PageTurnOutcome::PageChanged {
            page_index: self.page_index,
            page_count: self.pages.len(),
            intent: RefreshIntent::PageTurn { swipe: None },
        }
    }

    /// Jump to the page containing `byte_offset` in $O(\log P)$ (e.g. after a
    /// font-size re-layout) and return the resolved page index.
    pub fn jump_to_byte_offset(&mut self, byte_offset: usize, now: Instant) -> usize {
        if self.pages.is_empty() {
            self.page_index = 0;
            return 0;
        }
        let target = self.find_page_for_offset(byte_offset);
        if target != self.page_index {
            self.page_index = target;
            self.record_position_change(now);
        }
        self.page_index
    }

    /// Map a touch [`Gesture`] to a [`ReaderGestureAction`]:
    /// - 3-zone (or preset) `Tap` maps to `RefreshIntent::PageTurn { swipe: None }`
    ///   (no swipe animation on taps).
    /// - Horizontal `Swipe` maps to `RefreshIntent::PageTurn { swipe: Some(dir) }`
    ///   respecting `reading_direction`.
    /// - `LongPress` surfaces selection/highlight coordinates cleanly.
    pub fn map_gesture(
        &self,
        gesture: Gesture,
        viewport_w: f32,
        viewport_h: f32,
    ) -> ReaderGestureAction {
        match gesture {
            Gesture::Tap { x, y } => match resolve_tap_zone(
                x as f32,
                y as f32,
                viewport_w,
                viewport_h,
                self.reading_direction,
                self.tap_zone_preset,
            ) {
                TapAction::None => ReaderGestureAction::None,
                TapAction::PreviousPage => ReaderGestureAction::PreviousPage {
                    intent: RefreshIntent::PageTurn { swipe: None },
                },
                TapAction::NextPage => ReaderGestureAction::NextPage {
                    intent: RefreshIntent::PageTurn { swipe: None },
                },
                TapAction::ToggleMenu => ReaderGestureAction::ToggleMenu,
            },
            Gesture::LongPress { x, y } => ReaderGestureAction::LongPress {
                x: x as f32,
                y: y as f32,
            },
            Gesture::Swipe { direction, .. } => {
                let raw_turn = match direction {
                    SwipeDirection::Left => 1,
                    SwipeDirection::Right => -1,
                    SwipeDirection::Up if self.reading_direction == ReadingDirection::Vertical => 1,
                    SwipeDirection::Down if self.reading_direction == ReadingDirection::Vertical => {
                        -1
                    }
                    SwipeDirection::Up | SwipeDirection::Down => return ReaderGestureAction::None,
                };
                let resolved = resolve_swipe_turn(raw_turn, self.reading_direction);
                let intent = RefreshIntent::PageTurn {
                    swipe: Some(direction),
                };
                if resolved > 0 {
                    ReaderGestureAction::NextPage { intent }
                } else {
                    ReaderGestureAction::PreviousPage { intent }
                }
            }
            Gesture::DragStart { .. }
            | Gesture::DragMove { .. }
            | Gesture::DragEnd { .. }
            | Gesture::Pinch { .. } => ReaderGestureAction::None,
        }
    }

    /// Map and execute a touch [`Gesture`], returning both the recognized action
    /// and any resulting [`PageTurnOutcome`].
    pub fn apply_gesture(
        &mut self,
        gesture: Gesture,
        viewport_w: f32,
        viewport_h: f32,
        now: Instant,
    ) -> (ReaderGestureAction, Option<PageTurnOutcome>) {
        let action = self.map_gesture(gesture, viewport_w, viewport_h);
        let outcome = match action {
            ReaderGestureAction::NextPage { intent } => {
                let swipe = match intent {
                    RefreshIntent::PageTurn { swipe } => swipe,
                    _ => None,
                };
                Some(self.turn_next(swipe, now))
            }
            ReaderGestureAction::PreviousPage { intent } => {
                let swipe = match intent {
                    RefreshIntent::PageTurn { swipe } => swipe,
                    _ => None,
                };
                Some(self.turn_prev(swipe, now))
            }
            ReaderGestureAction::None
            | ReaderGestureAction::ToggleMenu
            | ReaderGestureAction::LongPress { .. } => None,
        };
        (action, outcome)
    }

    /// Returns `true` when reading position has unpersisted changes.
    #[inline]
    pub const fn is_dirty(&self) -> bool {
        self.dirty_progress
    }

    /// Number of position changes accumulated since the last [`Self::mark_flushed`].
    #[inline]
    pub const fn turns_since_flush(&self) -> usize {
        self.turns_since_flush
    }

    /// Check whether a debounced or threshold-triggered progress flush is now due.
    pub fn poll_flush_due(&self, now: Instant) -> Option<FlushReason> {
        if !self.dirty_progress {
            return None;
        }
        if self.flush_policy.max_turns_before_flush > 0
            && self.turns_since_flush >= self.flush_policy.max_turns_before_flush
        {
            return Some(FlushReason::TurnThreshold);
        }
        if let Some(last) = self.last_turn_at
            && now.saturating_duration_since(last) >= self.flush_policy.idle_debounce
        {
            return Some(FlushReason::IdleDebounce);
        }
        None
    }

    /// Query whether a sleep/exit lifecycle transition requires flushing now.
    pub fn request_lifecycle_flush(&self) -> Option<FlushReason> {
        if self.dirty_progress && self.flush_policy.flush_on_sleep_or_exit {
            Some(FlushReason::SleepOrExit)
        } else {
            None
        }
    }

    /// Clear dirty flag and turn counter after reading progress has been saved.
    pub fn mark_flushed(&mut self) {
        self.dirty_progress = false;
        self.turns_since_flush = 0;
        self.last_turn_at = None;
    }

    fn record_position_change(&mut self, now: Instant) {
        self.dirty_progress = true;
        self.turns_since_flush = self.turns_since_flush.saturating_add(1);
        self.last_turn_at = Some(now);
    }

    fn find_page_for_offset(&self, offset: usize) -> usize {
        let idx = self.pages.partition_point(|page| page.byte_end <= offset);
        idx.min(self.pages.len().saturating_sub(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kindle_text_layout::{EstimateMeasurer, LayoutConfig, paginate};

    fn sample_doc(repeats: usize) -> DocumentPages {
        let para = "这是一段用于测试阅读器会话状态机分页与零拷贝翻页行为的中文测试段落。";
        let text = vec![para; repeats].join("\n");
        let cfg = LayoutConfig {
            width: 320.0,
            height: 180.0,
            font_size: 20.0,
            ..LayoutConfig::default()
        };
        paginate(&text, &cfg, &EstimateMeasurer)
    }

    #[test]
    fn current_page_shares_arc_without_cloning_lines_and_respects_boundaries() {
        let t0 = Instant::now();
        let mut ctrl = BookReaderController::new("book-1", 3, ProgressFlushPolicy::default());
        let doc = sample_doc(12);
        let expected_pages = doc.page_count();
        assert!(expected_pages >= 3);

        assert_eq!(ctrl.set_chapter_pages(0, doc, None, false, t0), None);
        let p0_a = ctrl.current_page().unwrap();
        let p0_b = ctrl.current_page().unwrap();
        assert!(Arc::ptr_eq(&p0_a, &p0_b));

        // Prev at chapter 0 page 0 stays put.
        assert_eq!(ctrl.turn_prev(None, t0), PageTurnOutcome::Stayed);

        // Next advances until end of chapter, then asks for next chapter.
        for expected_idx in 1..expected_pages {
            assert_eq!(
                ctrl.turn_next(None, t0),
                PageTurnOutcome::PageChanged {
                    page_index: expected_idx,
                    page_count: expected_pages,
                    intent: RefreshIntent::PageTurn { swipe: None },
                }
            );
        }
        assert_eq!(ctrl.turn_next(None, t0), PageTurnOutcome::NeedNextChapter);

        // Chapter change triggers ChapterBoundary flush recommendation.
        let flush = ctrl.set_chapter_pages(1, sample_doc(6), None, false, t0);
        assert_eq!(flush, Some(FlushReason::ChapterBoundary));
        assert_eq!(ctrl.turn_prev(None, t0), PageTurnOutcome::NeedPreviousChapter);
    }

    #[test]
    fn gestures_separate_tap_and_swipe_refresh_intents_and_long_press() {
        let t0 = Instant::now();
        let mut ctrl = BookReaderController::new("book-2", 2, ProgressFlushPolicy::default());
        ctrl.set_chapter_pages(0, sample_doc(10), None, false, t0);

        // Right-zone tap -> NextPage with swipe: None (no swipe animation).
        let (act, out) = ctrl.apply_gesture(Gesture::Tap { x: 550, y: 400 }, 600.0, 800.0, t0);
        assert_eq!(
            act,
            ReaderGestureAction::NextPage {
                intent: RefreshIntent::PageTurn { swipe: None }
            }
        );
        assert!(matches!(
            out,
            Some(PageTurnOutcome::PageChanged {
                page_index: 1,
                intent: RefreshIntent::PageTurn { swipe: None },
                ..
            })
        ));

        // Center tap -> ToggleMenu without changing page.
        let (act, out) = ctrl.apply_gesture(Gesture::Tap { x: 300, y: 400 }, 600.0, 800.0, t0);
        assert_eq!(act, ReaderGestureAction::ToggleMenu);
        assert_eq!(out, None);

        // Swipe right -> PreviousPage with directional swipe animation.
        let (act, out) = ctrl.apply_gesture(
            Gesture::Swipe {
                direction: SwipeDirection::Right,
                start_x: 100,
                start_y: 400,
                end_x: 400,
                end_y: 400,
            },
            600.0,
            800.0,
            t0,
        );
        assert_eq!(
            act,
            ReaderGestureAction::PreviousPage {
                intent: RefreshIntent::PageTurn {
                    swipe: Some(SwipeDirection::Right)
                }
            }
        );
        assert!(matches!(
            out,
            Some(PageTurnOutcome::PageChanged { page_index: 0, .. })
        ));

        // Long press surfaces coordinates cleanly.
        let (act, out) =
            ctrl.apply_gesture(Gesture::LongPress { x: 210, y: 310 }, 600.0, 800.0, t0);
        assert_eq!(act, ReaderGestureAction::LongPress { x: 210.0, y: 310.0 });
        assert_eq!(out, None);
    }

    #[test]
    fn progress_flush_policy_debounces_turns_and_flushes_on_idle_threshold_or_sleep() {
        let policy = ProgressFlushPolicy {
            idle_debounce: Duration::from_secs(4),
            max_turns_before_flush: 3,
            flush_on_chapter_change: true,
            flush_on_sleep_or_exit: true,
        };
        let t0 = Instant::now();
        let mut ctrl = BookReaderController::new("book-3", 2, policy);
        ctrl.set_chapter_pages(0, sample_doc(16), None, false, t0);
        assert!(!ctrl.is_dirty());
        assert_eq!(ctrl.poll_flush_due(t0), None);

        // Single turn marks dirty but does NOT flush immediately.
        ctrl.turn_next(None, t0);
        assert!(ctrl.is_dirty());
        assert_eq!(ctrl.poll_flush_due(t0 + Duration::from_secs(2)), None);

        // After idle_debounce elapses, IdleDebounce flush becomes due.
        assert_eq!(
            ctrl.poll_flush_due(t0 + Duration::from_secs(4)),
            Some(FlushReason::IdleDebounce)
        );
        // Sleep/exit also requests flush while dirty.
        assert_eq!(ctrl.request_lifecycle_flush(), Some(FlushReason::SleepOrExit));

        ctrl.mark_flushed();
        assert!(!ctrl.is_dirty());
        assert_eq!(ctrl.request_lifecycle_flush(), None);

        // Reaching max_turns_before_flush triggers TurnThreshold immediately.
        ctrl.turn_next(None, t0);
        ctrl.turn_next(None, t0);
        assert_eq!(ctrl.poll_flush_due(t0), None);
        ctrl.turn_next(None, t0);
        assert_eq!(ctrl.poll_flush_due(t0), Some(FlushReason::TurnThreshold));
    }
}
