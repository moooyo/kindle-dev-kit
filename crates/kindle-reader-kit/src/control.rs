//! Unified Kindle Suite reader configuration, declarative control state
//! (`Text` vs `Comic`), App tab slot grammar (`04-app-framework.md` /
//! `06-reader.md`), and semantic [`ReaderAction`] enum.
//!
//! Replaces legacy `ReaderExtensionSlot` / `SlotPlacement` /
//! `ReaderPanelTab::Extensions` with [`ReaderAppConfig`] (`search`, `script`,
//! `0..=2` [`ReaderAppTab`]s built strictly from the 4 [`PanelRow`] variants).

use kindle_book_kit::{
    FontChoice, MAX_FONT_SIZE_PX, MAX_LINE_HEIGHT, MIN_FONT_SIZE_PX, MIN_LINE_HEIGHT,
    ReaderMargins, ReaderTypographyPrefs,
};
use kindle_comic_kit::{ComicFitMode, MAX_ZOOM, MIN_ZOOM, ReadingMode};
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::surface::Rotation;
use kindle_hw::frontlight::FRONTLIGHT_MAX_LEVEL;
use kindle_hw::gestures::ReadingDirection;
use kindle_hw::refresh_policy::RefreshPreset;
use kindle_imaging::SpatialDither;

/// Discrete full-refresh page intervals matching Settings -> Display & Refresh.
pub const READER_FULL_REFRESH_INTERVALS: [u32; 5] = [0, 3, 6, 10, 20];

/// High-level reader modality controlling which settings profile is active.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ReaderMode {
    #[default]
    Text,
    Comic,
}

/// Text paragraph alignment option.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum TextAlignment {
    Left,
    #[default]
    Justify,
}

/// Text writing direction (horizontal or traditional vertical CJK).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum TextOrientation {
    #[default]
    Horizontal,
    Vertical,
}

/// On-device Simplified/Traditional Chinese text conversion preference
/// (rendered only when `ReaderAppConfig.script == true`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ChineseScript {
    #[default]
    Original,
    Simplified,
    Traditional,
}

/// Declarative typography and reading settings for [`ControlProfile::Text`].
#[derive(Clone, Debug, PartialEq)]
pub struct TextControlState {
    pub font_choice: FontChoice,
    pub font_size_px: f32,
    pub line_height_multiplier: f32,
    pub margins: ReaderMargins,
    pub alignment: TextAlignment,
    pub cjk_squeeze: bool,
    pub orientation: TextOrientation,
    pub script: ChineseScript,
    pub emr_ink_enabled: bool,
}

impl Default for TextControlState {
    fn default() -> Self {
        Self {
            font_choice: FontChoice::Songti,
            font_size_px: 22.0,
            line_height_multiplier: 1.6,
            margins: ReaderMargins::STANDARD,
            alignment: TextAlignment::Justify,
            cjk_squeeze: true,
            orientation: TextOrientation::Horizontal,
            script: ChineseScript::Original,
            emr_ink_enabled: false,
        }
    }
}

impl TextControlState {
    pub fn for_viewport(logical_width: u32) -> Self {
        let scribe = logical_width >= 760;
        Self {
            font_size_px: if scribe { 24.0 } else { 22.0 },
            margins: ReaderMargins::for_logical_width(logical_width),
            emr_ink_enabled: scribe,
            ..Self::default()
        }
    }

    pub fn for_profile(profile: kindle_hw::profile::DeviceProfile) -> Self {
        let scribe = profile.is_scribe();
        Self {
            font_size_px: if scribe { 24.0 } else { 22.0 },
            margins: ReaderMargins::for_profile(profile),
            emr_ink_enabled: scribe,
            ..Self::default()
        }
    }

    pub fn set_font_size(&mut self, px: f32) {
        if px.is_finite() {
            // Design handoff: 14..=48, step 2.
            self.font_size_px = px.clamp(MIN_FONT_SIZE_PX.min(14.0), MAX_FONT_SIZE_PX.max(48.0));
        }
    }

    pub fn step_font_size(&mut self, delta: f32) {
        self.set_font_size(self.font_size_px + delta);
    }

    pub fn set_line_height(&mut self, mult: f32) {
        if mult.is_finite() {
            let rounded = (mult * 10.0).round() / 10.0;
            self.line_height_multiplier =
                rounded.clamp(MIN_LINE_HEIGHT.min(1.2), MAX_LINE_HEIGHT.max(2.4));
        }
    }

    pub fn step_line_height(&mut self, tenths: i8) {
        self.set_line_height(self.line_height_multiplier + f32::from(tenths) * 0.1);
    }

    pub fn to_typography_prefs(&self, dark_mode: bool) -> ReaderTypographyPrefs {
        ReaderTypographyPrefs {
            font_choice: self.font_choice.clone(),
            font_size_px: self.font_size_px,
            line_height_multiplier: self.line_height_multiplier,
            margins: self.margins,
            justify: self.alignment == TextAlignment::Justify,
            print_grade_typography: self.cjk_squeeze,
            dark_mode,
            reading_direction: match self.orientation {
                TextOrientation::Horizontal => ReadingDirection::LeftToRight,
                TextOrientation::Vertical => ReadingDirection::RightToLeft,
            },
            ..ReaderTypographyPrefs::default()
        }
    }
}

/// Portrait-only comic page presentation mode (`06-reader.md` §4.3: 单页 / 条漫 / 分格).
///
/// Double-spread layout is intentionally removed for portrait-only devices (P1);
/// wide two-page spreads are handled by [`ComicControlState::split_wide`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ComicLayoutMode {
    #[default]
    Single,
    VerticalStrip,
    PanelSplit,
}

/// Comic horizontal reading direction (`06-reader.md` §4.3: 右 → 左 / 左 → 右).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ComicDirection {
    #[default]
    Rtl,
    Ltr,
}

/// Declarative comic/manga settings for [`ControlProfile::Comic`].
#[derive(Clone, Debug, PartialEq)]
pub struct ComicControlState {
    pub layout_mode: ComicLayoutMode,
    pub direction: ComicDirection,
    pub fit_mode: ComicFitMode,
    pub smart_crop: bool,
    /// Split wide landscape spreads into two portrait halves in reading order
    /// (disabled when `layout_mode == ComicLayoutMode::VerticalStrip`).
    pub split_wide: bool,
    /// Linear contrast adjustment in `-100..=100` (`0` = neutral).
    pub contrast: i32,
    /// Gamma tone curve (`0.5..=2.0`, `1.0` = neutral).
    pub gamma: f32,
    /// Unsharp-mask sharpening amount (`0.0..=2.0`, `0.0` = off).
    pub sharpen: f32,
    pub dither: SpatialDither,
    /// Active zoom level (`1.0..=3.0`).
    pub zoom: f32,
}

impl Default for ComicControlState {
    fn default() -> Self {
        Self {
            layout_mode: ComicLayoutMode::Single,
            direction: ComicDirection::Rtl,
            fit_mode: ComicFitMode::WholePage,
            smart_crop: true,
            split_wide: false,
            contrast: 0,
            gamma: 1.0,
            sharpen: 0.4,
            dither: SpatialDither::Bayer8,
            zoom: MIN_ZOOM,
        }
    }
}

impl ComicControlState {
    #[inline]
    pub const fn is_strip_mode(&self) -> bool {
        matches!(self.layout_mode, ComicLayoutMode::VerticalStrip)
    }

    pub fn set_contrast(&mut self, value: i32) {
        self.contrast = value.clamp(-100, 100);
    }

    pub fn set_gamma(&mut self, value: f32) {
        if value.is_finite() {
            self.gamma = value.clamp(0.5, 2.0);
        }
    }

    pub fn set_sharpen(&mut self, value: f32) {
        if value.is_finite() {
            self.sharpen = value.clamp(0.0, 2.0);
        }
    }

    pub fn set_zoom(&mut self, zoom: f32) {
        if zoom.is_finite() {
            self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        }
    }

    pub const fn to_comic_reading_mode(&self) -> ReadingMode {
        match self.layout_mode {
            ComicLayoutMode::VerticalStrip => ReadingMode::VerticalStrip,
            ComicLayoutMode::PanelSplit => ReadingMode::PanelSplit,
            ComicLayoutMode::Single => match self.direction {
                ComicDirection::Rtl => ReadingMode::RightToLeft,
                ComicDirection::Ltr => ReadingMode::LeftToRight,
            },
        }
    }

    pub const fn to_hw_reading_direction(&self) -> ReadingDirection {
        if matches!(self.layout_mode, ComicLayoutMode::VerticalStrip) {
            ReadingDirection::Vertical
        } else {
            match self.direction {
                ComicDirection::Rtl => ReadingDirection::RightToLeft,
                ComicDirection::Ltr => ReadingDirection::LeftToRight,
            }
        }
    }
}

/// Declarative settings profile inspected by the unified reader control panel.
#[derive(Clone, Debug, PartialEq)]
pub enum ControlProfile {
    Text(TextControlState),
    Comic(ComicControlState),
}

impl ControlProfile {
    #[inline]
    pub const fn mode(&self) -> ReaderMode {
        match self {
            Self::Text(_) => ReaderMode::Text,
            Self::Comic(_) => ReaderMode::Comic,
        }
    }
}

/// Action button inside [`PanelRow::Actions`] (carries explicit `enabled` state
/// so controls with no target render disabled rather than shifting width, P15/P17).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PanelActionButton {
    pub label: String,
    pub action_id: String,
    pub enabled: bool,
}

impl PanelActionButton {
    pub fn new(label: impl Into<String>, action_id: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            action_id: action_id.into(),
            enabled: true,
        }
    }

    pub const fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

/// Strictly the 4 allowed row types inside an App reader tab panel
/// (`04-app-framework.md` & `06-reader.md` §4.4).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PanelRow {
    /// Label · flexible value text · optional fixed-min-width framed button.
    Value {
        label: String,
        value: String,
        button: Option<PanelActionButton>,
    },
    /// Label · inline text + square switch.
    Switch {
        label: String,
        text: String,
        on: bool,
        enabled: bool,
        action_id: String,
    },
    /// Label · `1..=3` equal-width framed buttons filling the row.
    Actions {
        label: String,
        buttons: Vec<PanelActionButton>,
    },
    /// Label · `2..=5` segmented options filling the row.
    Segmented {
        label: String,
        options: Vec<String>,
        selected: usize,
        action_ids: Vec<String>,
    },
}

/// One App-declared reader bottom tab (`0..=2` per app, appended after the 3
/// fixed kit tabs `目录 · 显示 · 文字/漫画` -> `3..=5` total tabs).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReaderAppTab {
    pub id: String,
    pub label: String,
    pub icon: IconId,
    pub rows: Vec<PanelRow>,
}

/// Declarative per-app reader capabilities & App tabs (`04-app-framework.md`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ReaderAppConfig {
    /// Show the in-book `Search` icon button in the reader top bar (WeRead / Legado).
    pub search: bool,
    /// Show the `简繁` row inside the Text panel (Legado only).
    pub script: bool,
    /// Optional secondary source-switch button label shown inside the in-page
    /// failure `status_box` (`"换源"` for Legado, `"换图源"` for Aidoku, `None`
    /// for single-source WeRead / BiliComics; `06-reader.md` §10 / `R15` / `C10`).
    pub source_label: Option<String>,
    /// `0..=2` App tabs appended after the 3 kit tabs (`3..=5` total).
    pub tabs: Vec<ReaderAppTab>,
}

/// In-page content loading / failure state rendered in place inside the reader
/// viewport via E4 `status_box` (`06-reader.md` §10, `R14`/`R15`/`C9`/`C10`).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ReaderContentStatus {
    #[default]
    Ready,
    Loading {
        /// Optional source/network detail (e.g. `"书海阁"`).
        detail: Option<String>,
        /// Show `取消` button (text chapter load `R14`: true; comic image load `C9`: false).
        cancellable: bool,
    },
    Failed {
        /// Optional source + reason (e.g. `"书海阁 · 网络超时"`).
        detail: Option<String>,
    },
}

impl ReaderAppConfig {
    /// Validate P21 / `04-app-framework.md` invariants on App tabs and row bounds.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.tabs.len() > 2 {
            return Err("ReaderAppConfig supports at most 2 App tabs (5 total with kit tabs)");
        }
        for tab in &self.tabs {
            if tab.label.trim().is_empty() {
                return Err("ReaderAppTab label must not be empty");
            }
            for row in &tab.rows {
                match row {
                    PanelRow::Actions { buttons, .. } if !(1..=3).contains(&buttons.len()) => {
                        return Err("PanelRow::Actions requires 1..=3 buttons");
                    }
                    PanelRow::Segmented {
                        options,
                        action_ids,
                        ..
                    } if !(2..=5).contains(&options.len()) || options.len() != action_ids.len() => {
                        return Err("PanelRow::Segmented requires 2..=5 matching options/actions");
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

/// Active bottom settings panel tab (TOC / Bookmarks moved to the left drawer,
/// `06-reader.md` §11).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ReaderPanelTab {
    #[default]
    None,
    Display,
    ModeSettings,
    /// App-declared tab index `0..=1` inside `ReaderAppConfig.tabs`.
    App(usize),
}

/// Active tab inside the left-docked reader drawer (`06-reader.md` §6).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ReaderDrawerTab {
    Toc,
    Bookmarks,
    /// Reusable custom drawer content (e.g. WeRead "本章想法" list).
    Custom,
}

/// Visibility and active tab of the left-docked reader drawer.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ReaderDrawerState {
    #[default]
    Closed,
    Open(ReaderDrawerTab),
}

impl ReaderDrawerState {
    #[inline]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Open(_))
    }

    #[inline]
    pub const fn active_tab(self) -> Option<ReaderDrawerTab> {
        match self {
            Self::Closed => None,
            Self::Open(tab) => Some(tab),
        }
    }
}

/// Font source tag displayed in the in-panel font picker grid (`06-reader.md` §4.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ReaderFontSource {
    BuiltIn,
    System,
    Downloaded,
    Imported,
}

/// One selectable font cell inside the Text panel's `更多字体` grid picker.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReaderFontEntry {
    pub id: String,
    pub display_name: String,
    pub source: ReaderFontSource,
}

/// Shared hardware display, frontlight, refresh, and portrait-flip state
/// bound to the same values as Settings -> Display & Refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplaySettings {
    pub dark_mode: bool,
    pub frontlight_brightness: u8,
    pub frontlight_warmth: u8,
    /// `false` on devices without frontlight (e.g. `Scribe3NoFrontlight`) hides
    /// both Frontlight and Warmth rows.
    pub supports_frontlight: bool,
    /// `false` on devices without warm LEDs hides the Warmth row only.
    pub supports_warmth: bool,
    pub refresh_preset: RefreshPreset,
    pub full_refresh_every: u32,
    /// Portrait-only `0° / 180°` flip state (KS1 only, P1).
    pub rotation: Rotation,
}

impl Default for DisplaySettings {
    fn default() -> Self {
        Self {
            dark_mode: false,
            frontlight_brightness: 12,
            frontlight_warmth: 4,
            supports_frontlight: true,
            supports_warmth: true,
            refresh_preset: RefreshPreset::Normal,
            full_refresh_every: 6,
            rotation: Rotation::Deg0,
        }
    }
}

impl DisplaySettings {
    pub fn set_brightness(&mut self, level: u8) {
        self.frontlight_brightness = level.min(FRONTLIGHT_MAX_LEVEL);
    }

    pub fn set_warmth(&mut self, level: u8) {
        self.frontlight_warmth = level.min(FRONTLIGHT_MAX_LEVEL);
    }

    /// Portrait-only 0° <-> 180° toggle (P1: never rotates to 90°/270°).
    pub fn toggle_portrait_180(&mut self) {
        self.rotation = match self.rotation {
            Rotation::Deg180 => Rotation::Deg0,
            _ => Rotation::Deg180,
        };
    }

    #[inline]
    pub const fn is_rotated_180(&self) -> bool {
        matches!(self.rotation, Rotation::Deg180)
    }
}

/// Single Table-of-Contents row rendered by the left drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TocItem {
    pub chapter_index: usize,
    pub title: String,
    pub meta: Option<String>,
    pub is_read: bool,
    pub has_bookmark: bool,
    pub is_locked: bool,
}

impl TocItem {
    pub fn new(chapter_index: usize, title: impl Into<String>) -> Self {
        Self {
            chapter_index,
            title: title.into(),
            meta: None,
            is_read: false,
            has_bookmark: false,
            is_locked: false,
        }
    }

    pub fn with_meta(mut self, meta: impl Into<String>) -> Self {
        self.meta = Some(meta.into());
        self
    }
}

/// Saved bookmark entry rendered by the left drawer Bookmarks tab, with C8
/// in-place soft-delete / undo support (`S-*-R4-Bm`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BookmarkEntry {
    pub chapter_index: usize,
    pub page_index: usize,
    pub byte_offset: usize,
    pub label: String,
    pub location_meta: String,
    /// Pending soft-delete awaiting undo (`已删除 · 恢复`); committed when leaving
    /// the Bookmarks tab or closing the drawer.
    pub deleted: bool,
}

/// Declarative state model for the unified reader chrome, panels, and drawer.
#[derive(Clone, Debug, PartialEq)]
pub struct ReaderControlPanel {
    pub active_tab: ReaderPanelTab,
    pub drawer: ReaderDrawerState,
    pub profile: ControlProfile,
    pub display: DisplaySettings,
    pub app_config: ReaderAppConfig,
    pub toc_ascending: bool,
    pub toc_page: usize,
    pub bookmarks_page: usize,
    pub drawer_jump_open: bool,
    pub drawer_jump_group_page: usize,
    pub font_picker_open: bool,
    pub font_picker_page: usize,
    /// Stored pre-jump page index so the comic chapter strip turns `上一话`
    /// into `返回` after scrubbing (`06-reader.md` §5).
    pub comic_return_page: Option<usize>,
}

impl ReaderControlPanel {
    pub fn new(profile: ControlProfile) -> Self {
        Self {
            active_tab: ReaderPanelTab::None,
            drawer: ReaderDrawerState::Closed,
            profile,
            display: DisplaySettings::default(),
            app_config: ReaderAppConfig::default(),
            toc_ascending: true,
            toc_page: 0,
            bookmarks_page: 0,
            drawer_jump_open: false,
            drawer_jump_group_page: 1,
            font_picker_open: false,
            font_picker_page: 0,
            comic_return_page: None,
        }
    }

    pub fn with_app_config(mut self, app_config: ReaderAppConfig) -> Self {
        self.app_config = app_config;
        self
    }

    #[inline]
    pub const fn mode(&self) -> ReaderMode {
        self.profile.mode()
    }
}

/// Unified semantic action enum emitted by [`crate::view::render_reader_view`]
/// and processed by [`crate::controller::ReaderController::apply_action`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReaderAction {
    // Navigation & progress scrubbing
    Back,
    OpenInBookSearch,
    PrevPage,
    NextPage,
    PrevChapter,
    NextChapter,
    ScrubToPercent(u8),
    ScrubComicPage(usize),
    ReturnFromComicJump,
    SelectChapter(usize),

    // Chrome, bottom tabs & left drawer
    ToggleChrome,
    CloseChrome,
    SelectTab(ReaderPanelTab),
    OpenDrawer(ReaderDrawerTab),
    CloseDrawer,
    ToggleTocSort,
    TocPageStep(i32),
    TocJumpToPage(usize),
    BookmarksPageStep(i32),
    BookmarksJumpToPage(usize),
    ToggleDrawerJump,
    DrawerJumpGroupStep(i32),

    // Bookmarks
    ToggleBookmark,
    JumpToBookmark(usize),
    RemoveBookmark(usize),
    RestoreBookmark(usize),

    // In-page loading / failure status-box actions (`R14`/`R15`/`C9`/`C10`)
    CancelLoading,
    RetryLoad,
    SwitchSource,

    // Shared display / hardware controls
    ToggleDarkMode,
    SetFrontlightBrightness(u8),
    SetFrontlightWarmth(u8),
    SetRefreshPreset(RefreshPreset),
    SetFullRefreshEvery(u32),
    TriggerFullRefresh,
    ToggleRotate180,
    SetRotation(Rotation),

    // Text ControlProfile mutations & font picker
    SetFontChoice(FontChoice),
    ToggleFontPicker,
    FontPickerPageStep(i32),
    SelectDiscoveredFont(String),
    ImportFont,
    StepFontSize(i8),
    SetFontSize(u16),
    StepLineHeight(i8),
    SetLineHeightTenths(u16),
    SetMargins(ReaderMargins),
    SetTextAlignment(TextAlignment),
    ToggleCjkSqueeze,
    SetTextOrientation(TextOrientation),
    SetChineseScript(ChineseScript),
    ToggleEmrInk,

    // Comic ControlProfile mutations
    SetComicLayout(ComicLayoutMode),
    SetComicDirection(ComicDirection),
    SetComicFit(ComicFitMode),
    ToggleSmartCrop,
    ToggleComicSplitWide,
    SetComicContrast(i32),
    SetComicGammaPercent(u16),
    SetComicSharpenPercent(u16),
    SetComicDither(SpatialDither),
    ResetComicZoom,

    // Unified ImageLightbox actions (inline book images + comic zoom)
    OpenInlineImage(usize),
    OpenLightbox,
    LightboxZoomStep(i8),
    LightboxPan(i16, i16),
    LightboxResetZoom,
    CloseLightbox,

    // EMR ink actions
    UndoInkStroke,
    ClearPageInk,

    // App-specific tab row action dispatch
    AppAction(String),
}
