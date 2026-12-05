//! Unified Kindle E-ink refresh presets, scene modes, policy parameters, and
//! scheduler consolidating Aidoku, BiliComics, and WeRead refresh policies.

use std::time::Duration;

use crate::refresh::{PhysicalRect, RefreshArea, RefreshRequest, RefreshWaveform, SwipeDirection};

/// High-level user-facing display/refresh preset.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RefreshPreset {
    /// Non-flashing gray-safe reading with periodic full refreshes.
    #[default]
    Normal,
    /// Binary (DU) fast turns skipping periodic full clearing; explicit full still clears.
    Fast,
    /// Flashing GC16 on every page turn for maximum image clarity.
    HighQuality,
    /// Gray-safe reading with MTK hardware swipe page-turn animations.
    KindleSwipe,
}

impl RefreshPreset {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Normal => "normal",
            Self::HighQuality => "high_quality",
            Self::KindleSwipe => "kindle",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "fast" => Some(Self::Fast),
            "normal" => Some(Self::Normal),
            "high_quality" | "high-quality" => Some(Self::HighQuality),
            "kindle" => Some(Self::KindleSwipe),
            _ => None,
        }
    }
}

/// Active reader scene state for binary fast-mode safety (e.g. BiliComics fast reader).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum ReaderSceneMode {
    #[default]
    Normal = 0,
    /// Quiet, binary-only reader page: sustained DU without spending normal budgets.
    FastContent = 1,
    /// Overlay/menu opened atop a fast reader: downgrade Fast/A2 to gray-safe Auto.
    FastOverlay = 2,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LogicalRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl LogicalRect {
    pub const fn to_physical(self, scale: u32) -> PhysicalRect {
        let s = if scale == 0 { 1 } else { scale };
        let px = self.x.saturating_mul(s);
        let py = self.y.saturating_mul(s);
        PhysicalRect {
            x: if px > i32::MAX as u32 { i32::MAX } else { px as i32 },
            y: if py > i32::MAX as u32 { i32::MAX } else { py as i32 },
            width: self.width.saturating_mul(s),
            height: self.height.saturating_mul(s),
        }
    }
}

/// Unified 8-state refresh kind superset across Aidoku, BiliComics, and WeRead.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefreshKind {
    /// Full-screen flashing GC16 clearing ghosting.
    Full,
    /// Full-screen flashing GC16 on major navigation transitions.
    FlashUi,
    /// Standard non-flashing dirty-region UI update (`Auto`).
    Ui,
    /// Fast non-flashing binary dirty update (`Du`).
    Fast,
    /// Full-screen non-flashing binary update (`Du` + `RefreshArea::Full`).
    FastFull,
    /// Ultra-fast binary animation / keyboard feedback (`A2`).
    A2,
    /// Flashing GC16 confined to a dirty or specified region (e.g. closing an overlay).
    FlashPartial,
    /// Reader page-turn non-flashing update (uses `config.reader_partial_waveform` or `Du`).
    Partial,
}

/// Application events fed into [`RefreshScheduler`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefreshReason {
    EnterScreen,
    /// Explicit list/content navigation spending the periodic list full-refresh budget.
    Content,
    Press,
    /// Virtual keyboard press/commit feedback (`A2` on dirty pixels).
    Keyboard,
    /// Visual feedback release restoring normal pixels without spending budgets.
    FeedbackReleased,
    OverlayOpened(LogicalRect),
    OverlayClosed(LogicalRect),
    Progress,
    ReaderTurn,
    /// Reader geometry/fit change requiring a complete scene replacement.
    ReaderGeometry,
    /// Asynchronous cover thumbnails arriving without spending list/reader budgets.
    CoversLoaded,
    ImageLoaded(LogicalRect),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RefreshPlan {
    pub kind: RefreshKind,
    /// Logical coordinates; scaled by `config.logical_scale` when converted to [`RefreshRequest`].
    pub rect: Option<LogicalRect>,
}

/// Parameterized refresh policy configuration shared across Kindle apps.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RefreshPolicyConfig {
    /// Number of `Content` updates before an automatic full refresh (`0` disables).
    pub list_full_every: u32,
    /// Number of `ReaderTurn` updates before an automatic full refresh (`0` disables, `1` every turn).
    pub reader_full_every: u32,
    /// Non-flashing waveform used for normal `RefreshKind::Partial` reader turns.
    pub reader_partial_waveform: RefreshWaveform,
    /// Active user display preset (`Normal`, `Fast`, `HighQuality`, `KindleSwipe`).
    pub preset: RefreshPreset,
    /// Whether `EnterScreen` flashes (`FlashUi`) or uses quiet `Ui`.
    pub flash_on_navigation: bool,
    /// Minimum interval between `Progress` refreshes.
    pub progress_throttle: Duration,
    /// Fixed logical-to-physical scale factor for `LogicalRect` (2 on KSC/KPW6).
    pub logical_scale: u32,
}

impl Default for RefreshPolicyConfig {
    fn default() -> Self {
        Self {
            list_full_every: 6,
            reader_full_every: 6,
            reader_partial_waveform: RefreshWaveform::Auto,
            preset: RefreshPreset::Normal,
            flash_on_navigation: true,
            progress_throttle: Duration::from_secs(1),
            logical_scale: 2,
        }
    }
}

impl RefreshPolicyConfig {
    /// Preset tailored for manga readers (Reagl/GLR16 partial turns, 6-page clearing).
    pub const fn manga_default() -> Self {
        Self {
            list_full_every: 6,
            reader_full_every: 6,
            reader_partial_waveform: RefreshWaveform::Reagl,
            preset: RefreshPreset::Normal,
            flash_on_navigation: true,
            progress_throttle: Duration::from_secs(1),
            logical_scale: 2,
        }
    }

    /// Preset tailored for text/EPUB readers (Auto partial turns, 6-page clearing).
    pub const fn text_default() -> Self {
        Self {
            list_full_every: 6,
            reader_full_every: 6,
            reader_partial_waveform: RefreshWaveform::Auto,
            preset: RefreshPreset::Normal,
            flash_on_navigation: true,
            progress_throttle: Duration::from_secs(1),
            logical_scale: 2,
        }
    }
}

impl RefreshPlan {
    /// Adapt a normal refresh plan for the active [`ReaderSceneMode`].
    pub fn for_reader_scene(self, scene: ReaderSceneMode) -> Self {
        let kind = match (scene, self.kind) {
            (_, RefreshKind::Full) => RefreshKind::Full,
            (ReaderSceneMode::FastContent, RefreshKind::FastFull) => RefreshKind::FastFull,
            (ReaderSceneMode::FastContent, RefreshKind::FlashUi) if self.rect.is_none() => {
                RefreshKind::FastFull
            }
            (ReaderSceneMode::FastContent, _) => RefreshKind::Fast,
            (_, RefreshKind::FastFull) => RefreshKind::Full,
            (ReaderSceneMode::FastOverlay, RefreshKind::Fast | RefreshKind::A2) => RefreshKind::Ui,
            _ => self.kind,
        };
        let rect = if scene == ReaderSceneMode::FastContent && kind != RefreshKind::Full {
            None
        } else {
            self.rect
        };
        Self { kind, rect }
    }

    /// Lower a policy-level [`RefreshPlan`] into a backend [`RefreshRequest`].
    pub fn to_request(
        self,
        config: &RefreshPolicyConfig,
        swipe_direction: Option<SwipeDirection>,
    ) -> RefreshRequest {
        let (waveform, flashing) = match self.kind {
            RefreshKind::Full | RefreshKind::FlashUi | RefreshKind::FlashPartial => {
                (RefreshWaveform::Gc16, true)
            }
            RefreshKind::Fast | RefreshKind::FastFull => (RefreshWaveform::Du, false),
            RefreshKind::A2 => (RefreshWaveform::A2, false),
            RefreshKind::Partial => {
                if config.preset == RefreshPreset::Fast {
                    (RefreshWaveform::Du, false)
                } else {
                    (config.reader_partial_waveform, false)
                }
            }
            RefreshKind::Ui => (RefreshWaveform::Auto, false),
        };
        let area = if self.kind == RefreshKind::FastFull {
            RefreshArea::Full
        } else if let Some(rect) = self.rect {
            RefreshArea::Rect(rect.to_physical(config.logical_scale))
        } else if matches!(self.kind, RefreshKind::Full | RefreshKind::FlashUi) {
            RefreshArea::Full
        } else {
            RefreshArea::Dirty
        };
        let animation = if config.preset == RefreshPreset::KindleSwipe
            && matches!(self.kind, RefreshKind::Partial)
        {
            swipe_direction
        } else {
            None
        };
        RefreshRequest {
            waveform,
            flashing,
            animation,
            area,
        }
    }
}

/// Stateful scheduler tracking list & reader full-refresh budgets and progress throttling.
#[derive(Clone, Debug)]
pub struct RefreshScheduler {
    config: RefreshPolicyConfig,
    content_partials: u32,
    reader_partials: u32,
    last_progress: Option<Duration>,
}

impl Default for RefreshScheduler {
    fn default() -> Self {
        Self::new(RefreshPolicyConfig::default())
    }
}

impl RefreshScheduler {
    pub const fn new(config: RefreshPolicyConfig) -> Self {
        Self {
            config,
            content_partials: 0,
            reader_partials: 0,
            last_progress: None,
        }
    }

    pub const fn config(&self) -> &RefreshPolicyConfig {
        &self.config
    }

    pub fn config_mut(&mut self) -> &mut RefreshPolicyConfig {
        &mut self.config
    }

    pub fn set_reader_full_every(&mut self, pages: u32) {
        self.config.reader_full_every = pages;
        self.reader_partials = 0;
    }

    pub fn set_preset(&mut self, preset: RefreshPreset) {
        self.config.preset = preset;
    }

    pub fn set_flash_on_navigation(&mut self, enabled: bool) {
        self.config.flash_on_navigation = enabled;
    }

    pub fn reset_budgets(&mut self) {
        self.content_partials = 0;
        self.reader_partials = 0;
    }

    pub fn plan(&mut self, reason: RefreshReason, now: Duration) -> Option<RefreshPlan> {
        self.plan_with_scene(reason, now, ReaderSceneMode::Normal)
    }

    pub fn plan_with_scene(
        &mut self,
        reason: RefreshReason,
        now: Duration,
        scene: ReaderSceneMode,
    ) -> Option<RefreshPlan> {
        if scene == ReaderSceneMode::FastContent {
            if matches!(reason, RefreshReason::Progress) && !self.allow_progress(now) {
                return None;
            }
            let kind = match reason {
                RefreshReason::ReaderGeometry | RefreshReason::EnterScreen => RefreshKind::FastFull,
                _ => RefreshKind::Fast,
            };
            return Some(RefreshPlan { kind, rect: None });
        }
        self.plan_normal(reason, now)
            .map(|plan| plan.for_reader_scene(scene))
    }

    fn allow_progress(&mut self, now: Duration) -> bool {
        if self
            .last_progress
            .is_some_and(|last| now.saturating_sub(last) < self.config.progress_throttle)
        {
            return false;
        }
        self.last_progress = Some(now);
        true
    }

    fn plan_normal(&mut self, reason: RefreshReason, now: Duration) -> Option<RefreshPlan> {
        use RefreshKind as K;
        let (kind, rect) = match reason {
            RefreshReason::EnterScreen => {
                self.content_partials = 0;
                self.reader_partials = 0;
                (
                    if self.config.flash_on_navigation {
                        K::FlashUi
                    } else {
                        K::Ui
                    },
                    None,
                )
            }
            RefreshReason::Content => {
                if self.config.list_full_every > 0
                    && self.content_partials.saturating_add(1) >= self.config.list_full_every
                {
                    self.content_partials = 0;
                    (K::Full, None)
                } else {
                    self.content_partials = self.content_partials.saturating_add(1);
                    (K::Ui, None)
                }
            }
            RefreshReason::Press => (K::Fast, None),
            RefreshReason::Keyboard => (K::A2, None),
            RefreshReason::FeedbackReleased | RefreshReason::CoversLoaded => (K::Ui, None),
            RefreshReason::OverlayOpened(rect) => (K::Ui, Some(rect)),
            RefreshReason::OverlayClosed(rect) => (K::FlashPartial, Some(rect)),
            RefreshReason::Progress => {
                if !self.allow_progress(now) {
                    return None;
                }
                (K::Fast, None)
            }
            RefreshReason::ReaderGeometry => {
                self.reader_partials = 0;
                (K::Full, None)
            }
            RefreshReason::ReaderTurn => match self.config.preset {
                RefreshPreset::HighQuality => {
                    self.reader_partials = 0;
                    (K::Full, None)
                }
                RefreshPreset::Fast => (K::Partial, None),
                RefreshPreset::Normal | RefreshPreset::KindleSwipe => {
                    if self.config.reader_full_every > 0
                        && self.reader_partials.saturating_add(1) >= self.config.reader_full_every
                    {
                        self.reader_partials = 0;
                        (K::Full, None)
                    } else {
                        self.reader_partials = self.reader_partials.saturating_add(1);
                        (K::Partial, None)
                    }
                }
            },
            RefreshReason::ImageLoaded(rect) => (K::Full, Some(rect)),
        };
        Some(RefreshPlan { kind, rect })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_and_reader_periodic_full_refresh_budgets() {
        let mut sched = RefreshScheduler::new(RefreshPolicyConfig::text_default());
        for i in 0..6 {
            let plan = sched.plan(RefreshReason::Content, Duration::ZERO).unwrap();
            assert_eq!(plan.kind, if i == 5 { RefreshKind::Full } else { RefreshKind::Ui });
        }
        // CoversLoaded and FeedbackReleased never spend budgets.
        assert_eq!(
            sched.plan(RefreshReason::CoversLoaded, Duration::ZERO).unwrap().kind,
            RefreshKind::Ui
        );
        assert_eq!(
            sched.plan(RefreshReason::FeedbackReleased, Duration::ZERO).unwrap().kind,
            RefreshKind::Ui
        );
        for i in 0..6 {
            let plan = sched.plan(RefreshReason::ReaderTurn, Duration::ZERO).unwrap();
            assert_eq!(plan.kind, if i == 5 { RefreshKind::Full } else { RefreshKind::Partial });
        }
    }

    #[test]
    fn fast_scene_and_overlay_downgrade_match_bilicomics_contract() {
        let mut sched = RefreshScheduler::new(RefreshPolicyConfig::manga_default());
        let turn = sched
            .plan_with_scene(RefreshReason::ReaderTurn, Duration::ZERO, ReaderSceneMode::FastContent)
            .unwrap();
        let req = turn.to_request(sched.config(), None);
        assert_eq!((req.waveform, req.flashing, req.area), (RefreshWaveform::Du, false, RefreshArea::Dirty));

        let geom = sched
            .plan_with_scene(RefreshReason::ReaderGeometry, Duration::ZERO, ReaderSceneMode::FastContent)
            .unwrap();
        let geom_req = geom.to_request(sched.config(), None);
        assert_eq!((geom_req.waveform, geom_req.flashing, geom_req.area), (RefreshWaveform::Du, false, RefreshArea::Full));

        let overlay_press = sched
            .plan_with_scene(RefreshReason::Press, Duration::ZERO, ReaderSceneMode::FastOverlay)
            .unwrap();
        assert_eq!(overlay_press.to_request(sched.config(), None).waveform, RefreshWaveform::Auto);
    }

    #[test]
    fn manga_presets_high_quality_fast_and_kindle_swipe() {
        let mut sched = RefreshScheduler::new(RefreshPolicyConfig::manga_default());
        sched.set_preset(RefreshPreset::HighQuality);
        let hq = sched.plan(RefreshReason::ReaderTurn, Duration::ZERO).unwrap();
        assert_eq!(hq.kind, RefreshKind::Full);

        sched.set_preset(RefreshPreset::Fast);
        for _ in 0..10 {
            let fast = sched.plan(RefreshReason::ReaderTurn, Duration::ZERO).unwrap();
            let req = fast.to_request(sched.config(), Some(SwipeDirection::Left));
            assert_eq!(req.waveform, RefreshWaveform::Du);
            assert_eq!(req.animation, None);
        }

        sched.set_preset(RefreshPreset::KindleSwipe);
        let swipe = sched.plan(RefreshReason::ReaderTurn, Duration::ZERO).unwrap();
        let req = swipe.to_request(sched.config(), Some(SwipeDirection::Left));
        assert_eq!(req.waveform, RefreshWaveform::Reagl);
        assert_eq!(req.animation, Some(SwipeDirection::Left));
    }

    #[test]
    fn keyboard_overlay_progress_throttle_and_rect_scaling() {
        let mut sched = RefreshScheduler::default();
        let kb = sched.plan(RefreshReason::Keyboard, Duration::ZERO).unwrap();
        assert_eq!(kb.to_request(sched.config(), None).waveform, RefreshWaveform::A2);

        let rect = LogicalRect { x: 10, y: 20, width: 100, height: 50 };
        let closed = sched.plan(RefreshReason::OverlayClosed(rect), Duration::ZERO).unwrap();
        let req = closed.to_request(sched.config(), None);
        assert_eq!(req.waveform, RefreshWaveform::Gc16);
        assert!(req.flashing);
        assert_eq!(
            req.area,
            RefreshArea::Rect(PhysicalRect { x: 20, y: 40, width: 200, height: 100 })
        );

        assert!(sched.plan(RefreshReason::Progress, Duration::from_millis(100)).is_some());
        assert!(sched.plan(RefreshReason::Progress, Duration::from_millis(500)).is_none());
        assert!(sched.plan(RefreshReason::Progress, Duration::from_millis(1100)).is_some());
    }
}
