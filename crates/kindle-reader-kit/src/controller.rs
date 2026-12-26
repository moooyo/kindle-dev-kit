//! Unified `ReaderController` state machine owning chrome visibility, active
//! panel tab, progress debounce (`ProgressFlushPolicy`), reading session timer
//! (`elapsed_secs`), bookmarks, reflowable normalized EMR ink
//! (`ReflowableInkStore`), image lightbox state, and unified gesture mapping.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use kindle_book_kit::{FlushReason, ProgressFlushPolicy};
use kindle_eink_ui::input::Gesture;
use kindle_eink_ui::runtime::AppContext;
use kindle_eink_ui::types::RefreshIntent;
use kindle_hw::gestures::{
    ReadingDirection, TapAction, TapZonePreset, resolve_swipe_turn, resolve_tap_zone,
};
use kindle_hw::refresh::SwipeDirection;
use kindle_hw::refresh_policy::{RefreshPolicyConfig, RefreshPreset};

use crate::control::{
    BookmarkEntry, ControlProfile, ReaderAction, ReaderControlPanel, ReaderDrawerState, ReaderMode,
    ReaderPanelTab,
};
use crate::scene::{ImageLightboxState, PageScene, ReflowableInkStroke};

/// Stable semantic anchor for reflowable EMR ink annotations across font-size,
/// margin, and device (KSC <-> KPW6) layout changes.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct InkAnchor {
    pub book_id: String,
    pub chapter_idx: usize,
    pub paragraph_anchor: u64,
}

impl InkAnchor {
    pub fn new(book_id: impl Into<String>, chapter_idx: usize, paragraph_anchor: u64) -> Self {
        Self {
            book_id: book_id.into(),
            chapter_idx,
            paragraph_anchor,
        }
    }
}

/// In-memory store for reflowable EMR ink strokes keyed by
/// `(book_id, chapter_idx, paragraph_anchor)` with normalized `u16` `[0..=65535]`
/// coordinates.
#[derive(Clone, Debug, Default)]
pub struct ReflowableInkStore {
    strokes: HashMap<InkAnchor, Vec<ReflowableInkStroke>>,
}

impl ReflowableInkStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_stroke(&mut self, anchor: InkAnchor, stroke: ReflowableInkStroke) {
        self.strokes.entry(anchor).or_default().push(stroke);
    }

    pub fn undo_stroke(&mut self, anchor: &InkAnchor) -> Option<ReflowableInkStroke> {
        let list = self.strokes.get_mut(anchor)?;
        let popped = list.pop();
        if list.is_empty() {
            self.strokes.remove(anchor);
        }
        popped
    }

    pub fn clear_anchor(&mut self, anchor: &InkAnchor) -> bool {
        self.strokes.remove(anchor).is_some()
    }

    pub fn strokes_for(&self, anchor: &InkAnchor) -> &[ReflowableInkStroke] {
        self.strokes.get(anchor).map_or(&[], Vec::as_slice)
    }

    pub fn total_strokes(&self) -> usize {
        self.strokes.values().map(Vec::len).sum()
    }
}

/// External host-app navigation request emitted by [`ReaderController::apply_action`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NavigationRequest {
    ExitReader,
    LoadChapter {
        chapter_index: usize,
        start_at_end: bool,
    },
    JumpToBookmark(BookmarkEntry),
    ScrubToPercent(u8),
}

/// Typed diff of display/hardware preferences mutated during a single
/// [`ReaderController::apply_action`] call so host apps no longer need
/// hand-written `prev_*` snapshots or per-action hardware intercepts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplaySettingsDelta {
    pub dark_mode: Option<bool>,
    pub frontlight_brightness: Option<u8>,
    pub frontlight_warmth: Option<u8>,
    pub refresh_preset: Option<RefreshPreset>,
    pub full_refresh_every: Option<u32>,
    pub full_refresh_requested: bool,
}

impl DisplaySettingsDelta {
    pub const fn is_empty(&self) -> bool {
        self.dark_mode.is_none()
            && self.frontlight_brightness.is_none()
            && self.frontlight_warmth.is_none()
            && self.refresh_preset.is_none()
            && self.full_refresh_every.is_none()
            && !self.full_refresh_requested
    }

    pub const fn any_frontlight(&self) -> bool {
        self.frontlight_brightness.is_some() || self.frontlight_warmth.is_some()
    }

    pub const fn any_refresh_policy(&self) -> bool {
        self.refresh_preset.is_some() || self.full_refresh_every.is_some()
    }

    /// Push all hardware-level changes (`dark_mode`, frontlight, refresh policy)
    /// to an [`AppContext`] in one unified call.
    pub fn apply_to_context<A>(
        &self,
        ctx: &mut AppContext<A>,
        build_refresh_policy: impl FnOnce() -> RefreshPolicyConfig,
    ) {
        if let Some(dark) = self.dark_mode {
            ctx.set_dark_mode(dark);
        }
        if self.any_frontlight() {
            ctx.set_frontlight(self.frontlight_brightness, self.frontlight_warmth);
        }
        if self.any_refresh_policy() {
            ctx.set_refresh_policy(build_refresh_policy());
        }
    }
}

/// Outcome returned by [`ReaderController::apply_action`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReaderEventResult {
    pub handled: bool,
    pub refresh_intent: RefreshIntent,
    pub flush_due: Option<FlushReason>,
    pub layout_invalidated: bool,
    pub navigation: Option<NavigationRequest>,
    pub extension_triggered: Option<String>,
    pub display_delta: DisplaySettingsDelta,
    pub page_changed: bool,
    pub comic_zoom_reset: bool,
    /// Soft-deleted bookmarks (`C8`) finalized when closing the drawer or
    /// switching away from the Bookmarks tab; host apps persist these deletions.
    pub committed_deleted_bookmarks: Vec<BookmarkEntry>,
}

impl Default for ReaderEventResult {
    fn default() -> Self {
        Self {
            handled: false,
            refresh_intent: RefreshIntent::Auto,
            flush_due: None,
            layout_invalidated: false,
            navigation: None,
            extension_triggered: None,
            display_delta: DisplaySettingsDelta::default(),
            page_changed: false,
            comic_zoom_reset: false,
            committed_deleted_bookmarks: Vec::new(),
        }
    }
}

/// Unified reader state machine shared across text and comic Kindle apps.
#[derive(Clone, Debug)]
pub struct ReaderController {
    book_id: String,
    title: String,
    chapter_title: String,
    chapter_index: usize,
    chapter_count: usize,
    page_index: usize,
    page_count: usize,
    byte_offset: usize,
    current_paragraph_anchor: u64,

    chrome_visible: bool,
    pub panel: ReaderControlPanel,
    tap_zone_preset: TapZonePreset,

    flush_policy: ProgressFlushPolicy,
    dirty_progress: bool,
    last_turn_at: Option<Instant>,
    turns_since_flush: usize,

    session_started_at: Instant,
    accumulated_reading: Duration,
    session_paused: bool,

    bookmarks: Vec<BookmarkEntry>,
    pub ink_store: ReflowableInkStore,
    lightbox: Option<ImageLightboxState>,
}

impl ReaderController {
    pub fn new(
        book_id: impl Into<String>,
        title: impl Into<String>,
        profile: ControlProfile,
        now: Instant,
    ) -> Self {
        Self {
            book_id: book_id.into(),
            title: title.into(),
            chapter_title: String::new(),
            chapter_index: 0,
            chapter_count: 1,
            page_index: 0,
            page_count: 1,
            byte_offset: 0,
            current_paragraph_anchor: 0,
            chrome_visible: false,
            panel: ReaderControlPanel::new(profile),
            tap_zone_preset: TapZonePreset::StandardThreeZone,
            flush_policy: ProgressFlushPolicy::default(),
            dirty_progress: false,
            last_turn_at: None,
            turns_since_flush: 0,
            session_started_at: now,
            accumulated_reading: Duration::ZERO,
            session_paused: false,
            bookmarks: Vec::new(),
            ink_store: ReflowableInkStore::new(),
            lightbox: None,
        }
    }

    pub fn book_id(&self) -> &str {
        &self.book_id
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn chapter_title(&self) -> &str {
        &self.chapter_title
    }

    pub fn set_chapter_info(
        &mut self,
        chapter_index: usize,
        chapter_count: usize,
        chapter_title: impl Into<String>,
        page_index: usize,
        page_count: usize,
    ) {
        self.chapter_index = chapter_index;
        self.chapter_count = chapter_count.max(1);
        self.chapter_title = chapter_title.into();
        self.page_count = page_count.max(1);
        self.page_index = page_index.min(self.page_count - 1);
    }

    pub fn set_position_anchors(&mut self, byte_offset: usize, paragraph_anchor: u64) {
        self.byte_offset = byte_offset;
        self.current_paragraph_anchor = paragraph_anchor;
    }

    pub const fn chapter_index(&self) -> usize {
        self.chapter_index
    }

    pub const fn chapter_count(&self) -> usize {
        self.chapter_count
    }

    pub const fn page_index(&self) -> usize {
        self.page_index
    }

    pub const fn page_count(&self) -> usize {
        self.page_count
    }

    pub const fn mode(&self) -> ReaderMode {
        self.panel.mode()
    }

    pub const fn chrome_visible(&self) -> bool {
        self.chrome_visible
    }

    pub fn set_chrome_visible(&mut self, visible: bool) {
        self.chrome_visible = visible;
        if !visible {
            self.commit_deleted_bookmarks();
            self.panel.active_tab = ReaderPanelTab::None;
            self.panel.drawer = ReaderDrawerState::Closed;
            self.panel.drawer_jump_open = false;
            self.panel.font_picker_open = false;
            self.panel.comic_return_page = None;
        }
    }

    /// True when any reader menu chrome (bars, bottom panel, or left drawer) is open.
    #[inline]
    pub const fn is_any_menu_open(&self) -> bool {
        self.chrome_visible || self.panel.drawer.is_open()
    }

    pub const fn tap_zone_preset(&self) -> TapZonePreset {
        self.tap_zone_preset
    }

    pub fn set_tap_zone_preset(&mut self, preset: TapZonePreset) {
        self.tap_zone_preset = preset;
    }

    pub const fn flush_policy(&self) -> ProgressFlushPolicy {
        self.flush_policy
    }

    pub fn set_flush_policy(&mut self, policy: ProgressFlushPolicy) {
        self.flush_policy = policy;
    }

    pub fn lightbox(&self) -> Option<&ImageLightboxState> {
        self.lightbox.as_ref()
    }

    pub fn lightbox_mut(&mut self) -> Option<&mut ImageLightboxState> {
        self.lightbox.as_mut()
    }

    pub fn bookmarks(&self) -> &[BookmarkEntry] {
        &self.bookmarks
    }

    /// Replace the controller's in-memory bookmark list with persisted entries
    /// from the host application store so the top-bar indicator and left drawer
    /// stay synchronized with storage.
    pub fn set_bookmarks(&mut self, bookmarks: Vec<BookmarkEntry>) {
        self.bookmarks = bookmarks;
    }

    pub fn is_current_bookmarked(&self) -> bool {
        self.bookmarks.iter().any(|b| {
            !b.deleted && b.chapter_index == self.chapter_index && b.page_index == self.page_index
        })
    }

    /// Permanently drop any soft-deleted bookmarks (`C8` undo window expires
    /// when leaving the Bookmarks list or closing the drawer; not when paging).
    /// Returns the removed entries so the host app can sync persisted storage.
    pub fn commit_deleted_bookmarks(&mut self) -> Vec<BookmarkEntry> {
        let mut removed = Vec::new();
        let mut i = 0;
        while i < self.bookmarks.len() {
            if self.bookmarks[i].deleted {
                removed.push(self.bookmarks.remove(i));
            } else {
                i += 1;
            }
        }
        removed
    }

    /// Current normalized progress ratio in `0.0..=1.0`.
    pub fn progress_ratio(&self) -> f32 {
        let total_ch = self.chapter_count.max(1) as f32;
        let ch_frac = if self.page_count <= 1 {
            1.0
        } else {
            (self.page_index as f32) / ((self.page_count - 1) as f32)
        };
        (((self.chapter_index as f32) + ch_frac) / total_ch).clamp(0.0, 1.0)
    }

    /// Current progress percentage (`0..=100`).
    pub fn progress_percent(&self) -> u8 {
        (self.progress_ratio() * 100.0).round().clamp(0.0, 100.0) as u8
    }

    /// Active [`InkAnchor`] for the current chapter and paragraph.
    pub fn current_ink_anchor(&self) -> InkAnchor {
        InkAnchor::new(
            self.book_id.clone(),
            self.chapter_index,
            self.current_paragraph_anchor,
        )
    }

    /// Total elapsed active reading duration in seconds.
    pub fn elapsed_secs(&self, now: Instant) -> u64 {
        let live = if self.session_paused {
            Duration::ZERO
        } else {
            now.saturating_duration_since(self.session_started_at)
        };
        (self.accumulated_reading + live).as_secs()
    }

    /// Pause the reading session timer (e.g. when entering sleep or background).
    pub fn pause_session(&mut self, now: Instant) {
        if !self.session_paused {
            self.accumulated_reading += now.saturating_duration_since(self.session_started_at);
            self.session_paused = true;
        }
    }

    /// Resume the reading session timer.
    pub fn resume_session(&mut self, now: Instant) {
        if self.session_paused {
            self.session_started_at = now;
            self.session_paused = false;
        }
    }

    /// Check whether debounced progress should be flushed at `now`.
    pub fn check_progress_flush(&self, now: Instant) -> Option<FlushReason> {
        if !self.dirty_progress {
            return None;
        }
        if self.turns_since_flush >= self.flush_policy.max_turns_before_flush.max(1) {
            return Some(FlushReason::TurnThreshold);
        }
        if let Some(last) = self.last_turn_at
            && now.saturating_duration_since(last) >= self.flush_policy.idle_debounce
        {
            return Some(FlushReason::IdleDebounce);
        }
        None
    }

    /// Check whether exiting or sleeping requires flushing dirty progress.
    pub fn check_sleep_or_exit_flush(&self) -> Option<FlushReason> {
        if self.dirty_progress && self.flush_policy.flush_on_sleep_or_exit {
            Some(FlushReason::SleepOrExit)
        } else {
            None
        }
    }

    /// Mark pending progress as persisted.
    pub fn mark_progress_flushed(&mut self) {
        self.dirty_progress = false;
        self.turns_since_flush = 0;
        self.last_turn_at = None;
    }

    fn record_turn(&mut self, now: Instant) -> Option<FlushReason> {
        self.dirty_progress = true;
        self.last_turn_at = Some(now);
        self.turns_since_flush = self.turns_since_flush.saturating_add(1);
        if self.turns_since_flush >= self.flush_policy.max_turns_before_flush.max(1) {
            Some(FlushReason::TurnThreshold)
        } else {
            None
        }
    }

    fn active_reading_direction(&self) -> ReadingDirection {
        match &self.panel.profile {
            ControlProfile::Text(txt) => match txt.orientation {
                crate::control::TextOrientation::Horizontal => ReadingDirection::LeftToRight,
                crate::control::TextOrientation::Vertical => ReadingDirection::RightToLeft,
            },
            ControlProfile::Comic(comic) => comic.to_hw_reading_direction(),
        }
    }

    /// Unified gesture-to-[`ReaderAction`] mapper handling lightbox pan/close,
    /// inline book illustration taps, chrome dismissal, and RTL/LTR/Vertical
    /// tap-zone & swipe turns.
    pub fn map_gesture(
        &self,
        gesture: Gesture,
        viewport_w: f32,
        viewport_h: f32,
        scene: Option<&PageScene>,
    ) -> Option<ReaderAction> {
        if let Some(lb) = &self.lightbox {
            return match gesture {
                Gesture::Swipe {
                    start_x,
                    start_y,
                    end_x,
                    end_y,
                    ..
                } if lb.is_zoomed() => {
                    let dx = (start_x - end_x).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                    let dy = (start_y - end_y).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                    Some(ReaderAction::LightboxPan(dx, dy))
                }
                Gesture::Tap { .. } if !lb.is_zoomed() => Some(ReaderAction::CloseLightbox),
                _ => None,
            };
        }

        match gesture {
            Gesture::Tap { x, y } => {
                // Tapping directly inside an inline illustration opens the shared lightbox.
                if !self.chrome_visible
                    && let Some(PageScene::Composite(comp)) = scene
                    && let Some(img_idx) = comp.hit_inline_image(x, y)
                {
                    return Some(ReaderAction::OpenInlineImage(img_idx));
                }

                let action = resolve_tap_zone(
                    x as f32,
                    y as f32,
                    viewport_w.max(1.0),
                    viewport_h.max(1.0),
                    self.active_reading_direction(),
                    self.tap_zone_preset,
                );
                match action {
                    TapAction::None => None,
                    TapAction::PreviousPage => Some(ReaderAction::PrevPage),
                    TapAction::NextPage => Some(ReaderAction::NextPage),
                    TapAction::ToggleMenu => Some(ReaderAction::ToggleChrome),
                }
            }
            Gesture::Swipe { direction, .. } => {
                let raw_turn = match direction {
                    SwipeDirection::Left | SwipeDirection::Up => 1,
                    SwipeDirection::Right | SwipeDirection::Down => -1,
                };
                let resolved = resolve_swipe_turn(raw_turn, self.active_reading_direction());
                if resolved > 0 {
                    Some(ReaderAction::NextPage)
                } else if resolved < 0 {
                    Some(ReaderAction::PrevPage)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Execute a [`ReaderAction`], updating controller state and returning any
    /// refresh intent, flush triggers, layout invalidation, navigation requests,
    /// or extension hooks for the hosting app.
    pub fn apply_action(
        &mut self,
        action: ReaderAction,
        scene: Option<&PageScene>,
        now: Instant,
    ) -> ReaderEventResult {
        let before_display = self.panel.display;
        let before_page = self.page_index;
        let before_deleted: Vec<BookmarkEntry> = self
            .bookmarks
            .iter()
            .filter(|b| b.deleted)
            .cloned()
            .collect();
        let is_full_refresh = matches!(action, ReaderAction::TriggerFullRefresh);
        let is_zoom_reset = matches!(
            action,
            ReaderAction::ResetComicZoom | ReaderAction::LightboxResetZoom
        );
        let mut res = ReaderEventResult {
            handled: true,
            ..ReaderEventResult::default()
        };

        match action {
            ReaderAction::Back => {
                res.flush_due = self.check_sleep_or_exit_flush();
                res.navigation = Some(NavigationRequest::ExitReader);
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::OpenInBookSearch => {
                self.set_chrome_visible(false);
                res.extension_triggered = Some("in_book_search".to_owned());
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::PrevPage => {
                self.set_chrome_visible(false);
                if self.page_index > 0 {
                    self.page_index -= 1;
                    res.flush_due = self.record_turn(now);
                    res.refresh_intent = RefreshIntent::PageTurn { swipe: None };
                } else if self.chapter_index > 0 {
                    res.flush_due = if self.flush_policy.flush_on_chapter_change {
                        Some(FlushReason::ChapterBoundary)
                    } else {
                        self.record_turn(now)
                    };
                    res.navigation = Some(NavigationRequest::LoadChapter {
                        chapter_index: self.chapter_index - 1,
                        start_at_end: true,
                    });
                    res.refresh_intent = RefreshIntent::PageTurn { swipe: None };
                }
            }
            ReaderAction::NextPage => {
                self.set_chrome_visible(false);
                if self.page_index + 1 < self.page_count {
                    self.page_index += 1;
                    res.flush_due = self.record_turn(now);
                    res.refresh_intent = RefreshIntent::PageTurn { swipe: None };
                } else if self.chapter_index + 1 < self.chapter_count {
                    res.flush_due = if self.flush_policy.flush_on_chapter_change {
                        Some(FlushReason::ChapterBoundary)
                    } else {
                        self.record_turn(now)
                    };
                    res.navigation = Some(NavigationRequest::LoadChapter {
                        chapter_index: self.chapter_index + 1,
                        start_at_end: false,
                    });
                    res.refresh_intent = RefreshIntent::PageTurn { swipe: None };
                }
            }
            ReaderAction::PrevChapter => {
                if self.chapter_index > 0 {
                    self.set_chrome_visible(false);
                    res.flush_due = self
                        .flush_policy
                        .flush_on_chapter_change
                        .then_some(FlushReason::ChapterBoundary);
                    res.navigation = Some(NavigationRequest::LoadChapter {
                        chapter_index: self.chapter_index - 1,
                        start_at_end: false,
                    });
                    res.refresh_intent = RefreshIntent::PageTurn { swipe: None };
                }
            }
            ReaderAction::NextChapter => {
                if self.chapter_index + 1 < self.chapter_count {
                    self.set_chrome_visible(false);
                    res.flush_due = self
                        .flush_policy
                        .flush_on_chapter_change
                        .then_some(FlushReason::ChapterBoundary);
                    res.navigation = Some(NavigationRequest::LoadChapter {
                        chapter_index: self.chapter_index + 1,
                        start_at_end: false,
                    });
                    res.refresh_intent = RefreshIntent::PageTurn { swipe: None };
                }
            }
            ReaderAction::ScrubToPercent(pct) => {
                let clamped = pct.min(100);
                if self.page_count > 1 {
                    let target = ((usize::from(clamped) * (self.page_count - 1) + 50) / 100)
                        .min(self.page_count - 1);
                    self.page_index = target;
                    res.flush_due = self.record_turn(now);
                }
                res.navigation = Some(NavigationRequest::ScrubToPercent(clamped));
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::ScrubComicPage(target_page) => {
                let target = target_page.min(self.page_count.saturating_sub(1));
                if target != self.page_index {
                    if self.panel.comic_return_page.is_none() {
                        self.panel.comic_return_page = Some(self.page_index);
                    }
                    self.page_index = target;
                    res.flush_due = self.record_turn(now);
                }
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::ReturnFromComicJump => {
                if let Some(prev) = self.panel.comic_return_page.take() {
                    self.page_index = prev.min(self.page_count.saturating_sub(1));
                    res.flush_due = self.record_turn(now);
                }
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::SelectChapter(idx) => {
                self.set_chrome_visible(false);
                res.flush_due = self
                    .flush_policy
                    .flush_on_chapter_change
                    .then_some(FlushReason::ChapterBoundary);
                res.navigation = Some(NavigationRequest::LoadChapter {
                    chapter_index: idx.min(self.chapter_count.saturating_sub(1)),
                    start_at_end: false,
                });
                res.refresh_intent = RefreshIntent::PageTurn { swipe: None };
            }
            ReaderAction::OpenDrawer(tab) => {
                if self.panel.drawer.active_tab() == Some(crate::control::ReaderDrawerTab::Bookmarks)
                    && tab != crate::control::ReaderDrawerTab::Bookmarks
                {
                    self.commit_deleted_bookmarks();
                }
                self.chrome_visible = true;
                self.panel.active_tab = ReaderPanelTab::None;
                self.panel.font_picker_open = false;
                self.panel.drawer_jump_open = false;
                self.panel.drawer = ReaderDrawerState::Open(tab);
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::CloseDrawer => {
                self.commit_deleted_bookmarks();
                self.panel.drawer = ReaderDrawerState::Closed;
                self.panel.drawer_jump_open = false;
                self.chrome_visible = false;
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::ToggleTocSort => {
                self.panel.toc_ascending = !self.panel.toc_ascending;
                self.panel.toc_page = 0;
                self.panel.drawer_jump_open = false;
                res.refresh_intent = RefreshIntent::FastUi;
            }
            ReaderAction::TocPageStep(delta) => {
                if delta < 0 {
                    self.panel.toc_page = self.panel.toc_page.saturating_sub((-delta) as usize);
                } else {
                    self.panel.toc_page = self.panel.toc_page.saturating_add(delta as usize);
                }
                self.panel.drawer_jump_open = false;
                res.refresh_intent = RefreshIntent::FastUi;
            }
            ReaderAction::TocJumpToPage(page_1based) => {
                self.panel.toc_page = page_1based.saturating_sub(1);
                self.panel.drawer_jump_open = false;
                res.refresh_intent = RefreshIntent::FastUi;
            }
            ReaderAction::BookmarksPageStep(delta) => {
                if delta < 0 {
                    self.panel.bookmarks_page =
                        self.panel.bookmarks_page.saturating_sub((-delta) as usize);
                } else {
                    self.panel.bookmarks_page =
                        self.panel.bookmarks_page.saturating_add(delta as usize);
                }
                self.panel.drawer_jump_open = false;
                res.refresh_intent = RefreshIntent::FastUi;
            }
            ReaderAction::BookmarksJumpToPage(page_1based) => {
                self.panel.bookmarks_page = page_1based.saturating_sub(1);
                self.panel.drawer_jump_open = false;
                res.refresh_intent = RefreshIntent::FastUi;
            }
            ReaderAction::ToggleDrawerJump => {
                self.panel.drawer_jump_open = !self.panel.drawer_jump_open;
                self.panel.drawer_jump_group_page = 1;
                res.refresh_intent = RefreshIntent::FastUi;
            }
            ReaderAction::DrawerJumpGroupStep(delta) => {
                if delta < 0 {
                    self.panel.drawer_jump_group_page = self
                        .panel
                        .drawer_jump_group_page
                        .saturating_sub((-delta) as usize)
                        .max(1);
                } else {
                    self.panel.drawer_jump_group_page = self
                        .panel
                        .drawer_jump_group_page
                        .saturating_add(delta as usize);
                }
                res.refresh_intent = RefreshIntent::FastUi;
            }
            ReaderAction::ToggleChrome => {
                self.set_chrome_visible(!self.is_any_menu_open());
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::CloseChrome => {
                self.set_chrome_visible(false);
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::SelectTab(tab) => {
                self.chrome_visible = true;
                self.panel.drawer = ReaderDrawerState::Closed;
                self.panel.font_picker_open = false;
                self.panel.active_tab = if self.panel.active_tab == tab {
                    ReaderPanelTab::None
                } else {
                    tab
                };
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::ToggleBookmark => {
                if let Some(pos) = self.bookmarks.iter().position(|b| {
                    !b.deleted
                        && b.chapter_index == self.chapter_index
                        && b.page_index == self.page_index
                }) {
                    self.bookmarks.remove(pos);
                } else {
                    let loc = format!("{} · {}", self.chapter_title, self.page_index + 1);
                    self.bookmarks.push(BookmarkEntry {
                        chapter_index: self.chapter_index,
                        page_index: self.page_index,
                        byte_offset: self.byte_offset,
                        label: self.chapter_title.clone(),
                        location_meta: loc,
                        deleted: false,
                    });
                }
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::JumpToBookmark(idx) => {
                if let Some(bm) = self.bookmarks.get(idx).filter(|b| !b.deleted).cloned() {
                    self.set_chrome_visible(false);
                    res.navigation = Some(NavigationRequest::JumpToBookmark(bm));
                    res.refresh_intent = RefreshIntent::PageTurn { swipe: None };
                }
            }
            ReaderAction::RemoveBookmark(idx) => {
                // C8: soft-delete in place (`已删除 · 恢复`) until drawer closes or tab switches.
                if let Some(bm) = self.bookmarks.get_mut(idx) {
                    bm.deleted = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::RestoreBookmark(idx) => {
                if let Some(bm) = self.bookmarks.get_mut(idx) {
                    bm.deleted = false;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::CancelLoading => {
                res.extension_triggered = Some("cancel_load".to_owned());
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::RetryLoad => {
                res.extension_triggered = Some("retry_load".to_owned());
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::SwitchSource => {
                res.extension_triggered = Some("switch_source".to_owned());
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::ToggleDarkMode => {
                self.panel.display.dark_mode = !self.panel.display.dark_mode;
                res.refresh_intent = RefreshIntent::CleanFlash;
            }
            ReaderAction::SetFrontlightBrightness(level) => {
                self.panel.display.set_brightness(level);
                res.refresh_intent = RefreshIntent::FastUi;
            }
            ReaderAction::SetFrontlightWarmth(level) => {
                self.panel.display.set_warmth(level);
                res.refresh_intent = RefreshIntent::FastUi;
            }
            ReaderAction::SetRefreshPreset(preset) => {
                self.panel.display.refresh_preset = preset;
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::SetFullRefreshEvery(n) => {
                self.panel.display.full_refresh_every = n.min(20);
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::TriggerFullRefresh => {
                self.set_chrome_visible(false);
                res.refresh_intent = RefreshIntent::CleanFlash;
            }
            ReaderAction::ToggleRotate180 => {
                self.panel.display.toggle_portrait_180();
                res.layout_invalidated = true;
                res.refresh_intent = RefreshIntent::CleanFlash;
            }
            ReaderAction::SetRotation(rot) => {
                self.panel.display.rotation = rot;
                res.layout_invalidated = true;
                res.refresh_intent = RefreshIntent::CleanFlash;
            }
            ReaderAction::SetFontChoice(choice) => {
                if let ControlProfile::Text(txt) = &mut self.panel.profile {
                    txt.font_choice = choice;
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::ToggleFontPicker => {
                self.panel.font_picker_open = !self.panel.font_picker_open;
                self.panel.font_picker_page = 0;
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::FontPickerPageStep(delta) => {
                if delta < 0 {
                    self.panel.font_picker_page = self
                        .panel
                        .font_picker_page
                        .saturating_sub((-delta) as usize);
                } else {
                    self.panel.font_picker_page = self
                        .panel
                        .font_picker_page
                        .saturating_add(delta as usize);
                }
                res.refresh_intent = RefreshIntent::FastUi;
            }
            ReaderAction::SelectDiscoveredFont(font_id) => {
                if let ControlProfile::Text(txt) = &mut self.panel.profile {
                    txt.font_choice = kindle_book_kit::FontChoice::Custom(font_id);
                    self.panel.font_picker_open = false;
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::ImportFont => {
                res.extension_triggered = Some("import_font".to_owned());
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::StepFontSize(delta) => {
                if let ControlProfile::Text(txt) = &mut self.panel.profile {
                    txt.step_font_size(f32::from(delta));
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::SetFontSize(px) => {
                if let ControlProfile::Text(txt) = &mut self.panel.profile {
                    txt.set_font_size(f32::from(px));
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::StepLineHeight(tenths) => {
                if let ControlProfile::Text(txt) = &mut self.panel.profile {
                    txt.step_line_height(tenths);
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::SetLineHeightTenths(tenths) => {
                if let ControlProfile::Text(txt) = &mut self.panel.profile {
                    txt.set_line_height(f32::from(tenths) / 10.0);
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::SetMargins(margins) => {
                if let ControlProfile::Text(txt) = &mut self.panel.profile {
                    txt.margins = margins;
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::SetTextAlignment(align) => {
                if let ControlProfile::Text(txt) = &mut self.panel.profile {
                    txt.alignment = align;
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::ToggleCjkSqueeze => {
                if let ControlProfile::Text(txt) = &mut self.panel.profile {
                    txt.cjk_squeeze = !txt.cjk_squeeze;
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::SetTextOrientation(orientation) => {
                if let ControlProfile::Text(txt) = &mut self.panel.profile {
                    txt.orientation = orientation;
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::SetChineseScript(script) => {
                if let ControlProfile::Text(txt) = &mut self.panel.profile {
                    txt.script = script;
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::ToggleEmrInk => {
                if let ControlProfile::Text(txt) = &mut self.panel.profile {
                    txt.emr_ink_enabled = !txt.emr_ink_enabled;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::SetComicLayout(layout_mode) => {
                if let ControlProfile::Comic(comic) = &mut self.panel.profile {
                    comic.layout_mode = layout_mode;
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::SetComicDirection(direction) => {
                if let ControlProfile::Comic(comic) = &mut self.panel.profile {
                    comic.direction = direction;
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::SetComicFit(fit_mode) => {
                if let ControlProfile::Comic(comic) = &mut self.panel.profile {
                    comic.fit_mode = fit_mode;
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::ToggleSmartCrop => {
                if let ControlProfile::Comic(comic) = &mut self.panel.profile {
                    comic.smart_crop = !comic.smart_crop;
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::ToggleComicSplitWide => {
                if let ControlProfile::Comic(comic) = &mut self.panel.profile {
                    comic.split_wide = !comic.split_wide;
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::SetComicContrast(val) => {
                if let ControlProfile::Comic(comic) = &mut self.panel.profile {
                    comic.set_contrast(val);
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::SetComicGammaPercent(pct) => {
                if let ControlProfile::Comic(comic) = &mut self.panel.profile {
                    comic.set_gamma(f32::from(pct) / 100.0);
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::SetComicSharpenPercent(pct) => {
                if let ControlProfile::Comic(comic) = &mut self.panel.profile {
                    comic.set_sharpen(f32::from(pct) / 100.0);
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::SetComicDither(dither) => {
                if let ControlProfile::Comic(comic) = &mut self.panel.profile {
                    comic.dither = dither;
                    res.layout_invalidated = true;
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::ResetComicZoom => {
                if let ControlProfile::Comic(comic) = &mut self.panel.profile {
                    comic.set_zoom(1.0);
                }
                if let Some(lb) = &mut self.lightbox {
                    lb.reset_zoom();
                }
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::OpenInlineImage(idx) => {
                if let Some(img) = scene.and_then(|s| s.image_for_lightbox(Some(idx))) {
                    self.set_chrome_visible(false);
                    self.lightbox = Some(ImageLightboxState::open(img, Some(self.title.clone())));
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::OpenLightbox => {
                if let Some(img) = scene.and_then(|s| s.image_for_lightbox(None)) {
                    let dither = match &self.panel.profile {
                        ControlProfile::Comic(c) => c.dither,
                        ControlProfile::Text(_) => kindle_imaging::SpatialDither::BlueNoise,
                    };
                    self.set_chrome_visible(false);
                    self.lightbox = Some(
                        ImageLightboxState::open(img, Some(self.title.clone())).with_dither(dither),
                    );
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::LightboxZoomStep(tenths) => {
                if let Some(lb) = &mut self.lightbox {
                    lb.step_zoom(f32::from(tenths) * 0.25);
                    if let ControlProfile::Comic(comic) = &mut self.panel.profile {
                        comic.set_zoom(lb.zoom_pan.zoom);
                    }
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::LightboxPan(dx, dy) => {
                if let Some(lb) = &mut self.lightbox {
                    lb.pan_by(f32::from(dx), f32::from(dy));
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::LightboxResetZoom => {
                if let Some(lb) = &mut self.lightbox {
                    lb.reset_zoom();
                    if let ControlProfile::Comic(comic) = &mut self.panel.profile {
                        comic.set_zoom(1.0);
                    }
                    res.refresh_intent = RefreshIntent::UiNormal;
                }
            }
            ReaderAction::CloseLightbox => {
                self.lightbox = None;
                if let ControlProfile::Comic(comic) = &mut self.panel.profile {
                    comic.set_zoom(1.0);
                }
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::UndoInkStroke => {
                let anchor = self.current_ink_anchor();
                self.ink_store.undo_stroke(&anchor);
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::ClearPageInk => {
                let anchor = self.current_ink_anchor();
                self.ink_store.clear_anchor(&anchor);
                res.refresh_intent = RefreshIntent::UiNormal;
            }
            ReaderAction::AppAction(id) => {
                res.extension_triggered = Some(id);
                res.refresh_intent = RefreshIntent::UiNormal;
            }
        }

        let after_display = self.panel.display;
        res.display_delta = DisplaySettingsDelta {
            dark_mode: (after_display.dark_mode != before_display.dark_mode)
                .then_some(after_display.dark_mode),
            frontlight_brightness: (after_display.frontlight_brightness
                != before_display.frontlight_brightness)
                .then_some(after_display.frontlight_brightness),
            frontlight_warmth: (after_display.frontlight_warmth
                != before_display.frontlight_warmth)
                .then_some(after_display.frontlight_warmth),
            refresh_preset: (after_display.refresh_preset != before_display.refresh_preset)
                .then_some(after_display.refresh_preset),
            full_refresh_every: (after_display.full_refresh_every
                != before_display.full_refresh_every)
                .then_some(after_display.full_refresh_every),
            full_refresh_requested: is_full_refresh,
        };
        res.page_changed = self.page_index != before_page;
        res.comic_zoom_reset = is_zoom_reset;
        // Any previously soft-deleted bookmark no longer present in `self.bookmarks`
        // was committed by closing the drawer / leaving the Bookmarks tab.
        if !before_deleted.is_empty() {
            res.committed_deleted_bookmarks = before_deleted
                .into_iter()
                .filter(|old| {
                    !self.bookmarks.iter().any(|cur| {
                        cur.chapter_index == old.chapter_index
                            && cur.page_index == old.page_index
                            && cur.byte_offset == old.byte_offset
                    })
                })
                .collect();
        }

        res
    }
}
