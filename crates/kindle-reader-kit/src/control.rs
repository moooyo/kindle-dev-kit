//! Unified declarative reader control panel (`ReaderControlPanel`),
//! `ControlProfile` (`Text` vs `Comic`), extension slots, and unified
//! `ReaderAction` command enum shared by all 4 Kindle reader apps.

use kindle_book_kit::{
    FontChoice, MAX_FONT_SIZE_PX, MAX_LINE_HEIGHT, MIN_FONT_SIZE_PX, MIN_LINE_HEIGHT,
    ReaderMargins, ReaderTypographyPrefs,
};
use kindle_comic_kit::{MAX_ZOOM, MIN_ZOOM, ReadingMode};
use kindle_eink_ui::surface::Rotation;
use kindle_hw::frontlight::FRONTLIGHT_MAX_LEVEL;
use kindle_hw::gestures::ReadingDirection;
use kindle_hw::refresh_policy::RefreshPreset;
use kindle_imaging::SpatialDither;

/// High-level reader modality controlling which declarative settings profile is
/// active inside [`ReaderControlPanel`].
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

/// On-device Simplified/Traditional Chinese text conversion preference.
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
    /// Device-calibrated defaults for KSC (`>= 760px` logical width) or KPW6.
    pub fn for_viewport(logical_width: u32) -> Self {
        let scribe = logical_width >= 760;
        Self {
            font_size_px: if scribe { 24.0 } else { 22.0 },
            margins: ReaderMargins::for_logical_width(logical_width),
            emr_ink_enabled: scribe,
            ..Self::default()
        }
    }

    /// Profile-calibrated defaults (orientation-invariant so KPW6 landscape
    /// never enables Scribe EMR ink or wide margins).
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
            self.font_size_px = px.clamp(MIN_FONT_SIZE_PX, MAX_FONT_SIZE_PX);
        }
    }

    pub fn step_font_size(&mut self, delta: f32) {
        self.set_font_size(self.font_size_px + delta);
    }

    pub fn set_line_height(&mut self, mult: f32) {
        if mult.is_finite() {
            self.line_height_multiplier =
                (mult * 10.0).round() / 10.0;
            self.line_height_multiplier = self
                .line_height_multiplier
                .clamp(MIN_LINE_HEIGHT, MAX_LINE_HEIGHT);
        }
    }

    pub fn step_line_height(&mut self, tenths: i8) {
        self.set_line_height(self.line_height_multiplier + f32::from(tenths) * 0.1);
    }

    /// Project into [`kindle_book_kit::ReaderTypographyPrefs`] for layout & pre-layout.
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

/// Comic page presentation mode for [`ControlProfile::Comic`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ComicLayoutMode {
    #[default]
    Single,
    DoubleSpread,
    VerticalStrip,
    PanelSplit,
}

/// Comic reading direction.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ComicDirection {
    #[default]
    Rtl,
    Ltr,
    Vertical,
}

/// Declarative comic/manga settings for [`ControlProfile::Comic`].
#[derive(Clone, Debug, PartialEq)]
pub struct ComicControlState {
    pub layout_mode: ComicLayoutMode,
    pub direction: ComicDirection,
    pub smart_crop: bool,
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
            smart_crop: true,
            contrast: 0,
            gamma: 1.0,
            sharpen: 0.4,
            dither: SpatialDither::BlueNoise,
            zoom: MIN_ZOOM,
        }
    }
}

impl ComicControlState {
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

    /// Map into [`kindle_comic_kit::ReadingMode`].
    pub const fn to_comic_reading_mode(&self) -> ReadingMode {
        match self.layout_mode {
            ComicLayoutMode::DoubleSpread => ReadingMode::DoubleSpread,
            ComicLayoutMode::VerticalStrip => ReadingMode::VerticalStrip,
            ComicLayoutMode::PanelSplit => ReadingMode::PanelSplit,
            ComicLayoutMode::Single => match self.direction {
                ComicDirection::Rtl => ReadingMode::RightToLeft,
                ComicDirection::Ltr => ReadingMode::LeftToRight,
                ComicDirection::Vertical => ReadingMode::VerticalStrip,
            },
        }
    }

    /// Map into [`kindle_hw::gestures::ReadingDirection`] for unified tap/swipe routing.
    pub const fn to_hw_reading_direction(&self) -> ReadingDirection {
        if matches!(self.layout_mode, ComicLayoutMode::VerticalStrip)
            || matches!(self.direction, ComicDirection::Vertical)
        {
            ReadingDirection::Vertical
        } else {
            match self.direction {
                ComicDirection::Rtl => ReadingDirection::RightToLeft,
                ComicDirection::Ltr => ReadingDirection::LeftToRight,
                ComicDirection::Vertical => ReadingDirection::Vertical,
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

/// Where an app-specific [`ReaderExtensionSlot`] should appear in reader chrome.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum SlotPlacement {
    /// Compact quick-action pill inside the top chrome bar (and also listed in Extensions).
    TopBar,
    /// Action entry inside the Extensions panel tab.
    #[default]
    Panel,
}

/// App-specific business hook injected declaratively into the shared reader
/// chrome (e.g. `ChangeSource`, `Purify`, `Thoughts`, `Unlock`, `SourceSettings`,
/// `Download`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReaderExtensionSlot {
    pub id: String,
    pub label: String,
    pub active: bool,
    pub placement: SlotPlacement,
}

impl ReaderExtensionSlot {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            active: false,
            placement: SlotPlacement::Panel,
        }
    }

    pub const fn with_active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub const fn with_placement(mut self, placement: SlotPlacement) -> Self {
        self.placement = placement;
        self
    }
}

/// Active tab docked inside the unified [`ReaderControlPanel`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ReaderPanelTab {
    #[default]
    None,
    Toc,
    Bookmarks,
    Display,
    ModeSettings,
    Extensions,
}

/// Shared hardware display, frontlight, refresh, and rotation state across all
/// Kindle readers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplaySettings {
    pub dark_mode: bool,
    pub frontlight_brightness: u8,
    pub frontlight_warmth: u8,
    pub supports_warmth: bool,
    pub refresh_preset: RefreshPreset,
    pub full_refresh_every: u32,
    pub rotation: Rotation,
}

impl Default for DisplaySettings {
    fn default() -> Self {
        Self {
            dark_mode: false,
            frontlight_brightness: 10,
            frontlight_warmth: 4,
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

    pub fn rotate_clockwise(&mut self) {
        self.rotation = match self.rotation {
            Rotation::Deg0 => Rotation::Deg90,
            Rotation::Deg90 => Rotation::Deg180,
            Rotation::Deg180 => Rotation::Deg270,
            Rotation::Deg270 => Rotation::Deg0,
        };
    }

    pub const fn rotation_label(&self) -> &'static str {
        match self.rotation {
            Rotation::Deg0 => "0 deg",
            Rotation::Deg90 => "90 deg",
            Rotation::Deg180 => "180 deg",
            Rotation::Deg270 => "270 deg",
        }
    }
}

/// Single Table-of-Contents row rendered by the shared TOC tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TocItem {
    pub chapter_index: usize,
    pub title: String,
    pub meta: Option<String>,
}

impl TocItem {
    pub fn new(chapter_index: usize, title: impl Into<String>) -> Self {
        Self {
            chapter_index,
            title: title.into(),
            meta: None,
        }
    }

    pub fn with_meta(mut self, meta: impl Into<String>) -> Self {
        self.meta = Some(meta.into());
        self
    }
}

/// Saved bookmark entry rendered by the shared Bookmarks tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BookmarkEntry {
    pub chapter_index: usize,
    pub page_index: usize,
    pub byte_offset: usize,
    pub label: String,
}

/// Declarative state model for the unified reader control panel.
#[derive(Clone, Debug, PartialEq)]
pub struct ReaderControlPanel {
    pub active_tab: ReaderPanelTab,
    pub profile: ControlProfile,
    pub display: DisplaySettings,
    pub extensions: Vec<ReaderExtensionSlot>,
    pub toc_page: usize,
}

impl ReaderControlPanel {
    pub fn new(profile: ControlProfile) -> Self {
        Self {
            active_tab: ReaderPanelTab::None,
            profile,
            display: DisplaySettings::default(),
            extensions: Vec::new(),
            toc_page: 0,
        }
    }

    pub fn with_extensions(mut self, extensions: Vec<ReaderExtensionSlot>) -> Self {
        self.extensions = extensions;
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
    PrevPage,
    NextPage,
    PrevChapter,
    NextChapter,
    ScrubToPercent(u8),
    SelectChapter(usize),
    TocPageStep(i32),

    // Chrome & tabs
    ToggleChrome,
    CloseChrome,
    SelectTab(ReaderPanelTab),

    // Bookmarks
    ToggleBookmark,
    JumpToBookmark(usize),
    RemoveBookmark(usize),

    // Shared display / hardware controls
    ToggleDarkMode,
    SetFrontlightBrightness(u8),
    SetFrontlightWarmth(u8),
    SetFrontlightPreset(u8, u8),
    SetRefreshPreset(RefreshPreset),
    SetFullRefreshEvery(u32),
    TriggerFullRefresh,
    RotateClockwise,
    SetRotation(Rotation),

    // Text ControlProfile mutations
    SetFontChoice(FontChoice),
    StepFontSize(i8),
    SetFontSize(u16),
    StepLineHeight(i8),
    SetMargins(ReaderMargins),
    SetTextAlignment(TextAlignment),
    ToggleCjkSqueeze,
    SetTextOrientation(TextOrientation),
    SetChineseScript(ChineseScript),
    ToggleEmrInk,

    // Comic ControlProfile mutations
    SetComicLayout(ComicLayoutMode),
    SetComicDirection(ComicDirection),
    ToggleSmartCrop,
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

    // Reflowable EMR ink actions
    UndoInkStroke,
    ClearPageInk,

    // App-specific extension slot dispatch
    Extension(String),
}
