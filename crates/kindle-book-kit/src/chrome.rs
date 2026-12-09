//! Shared reader typography preferences and chrome settings state model used by
//! `weread` and `legado-kindle`.

use kindle_eink_ui::types::FontFamily;
use kindle_hw::gestures::{ReadingDirection, TapZonePreset};
use kindle_text_layout::LayoutConfig;

pub const MIN_FONT_SIZE_PX: f32 = 14.0;
pub const MAX_FONT_SIZE_PX: f32 = 48.0;
pub const MIN_LINE_HEIGHT: f32 = 1.2;
pub const MAX_LINE_HEIGHT: f32 = 2.4;

/// Reader typeface selection decoupled from concrete font file paths.
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub enum FontChoice {
    #[default]
    Songti,
    Kaiti,
    Heiti,
    SystemSans,
    Serif,
    Custom(String),
}

impl FontChoice {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Songti => "songti",
            Self::Kaiti => "kaiti",
            Self::Heiti => "heiti",
            Self::SystemSans => "sans",
            Self::Serif => "serif",
            Self::Custom(name) => name.as_str(),
        }
    }

    pub fn from_name(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "" | "songti" | "song" => Self::Songti,
            "kaiti" | "kai" => Self::Kaiti,
            "heiti" | "hei" => Self::Heiti,
            "sans" | "system_sans" | "system" => Self::SystemSans,
            "serif" => Self::Serif,
            _ => Self::Custom(name.trim().to_owned()),
        }
    }

    /// Map into the coarse UI [`FontFamily`] selector used by `kindle-eink-ui`.
    pub const fn to_font_family(&self) -> FontFamily {
        match self {
            Self::Songti | Self::Kaiti | Self::Serif => FontFamily::Serif,
            Self::Heiti | Self::SystemSans | Self::Custom(_) => FontFamily::Sans,
        }
    }
}

/// Page margins in logical pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ReaderMargins {
    pub top: u16,
    pub right: u16,
    pub bottom: u16,
    pub left: u16,
}

impl Default for ReaderMargins {
    fn default() -> Self {
        Self::STANDARD
    }
}

impl ReaderMargins {
    pub const COMPACT: Self = Self {
        top: 36,
        right: 24,
        bottom: 36,
        left: 24,
    };

    pub const STANDARD: Self = Self {
        top: 48,
        right: 40,
        bottom: 48,
        left: 40,
    };

    pub const WIDE: Self = Self {
        top: 56,
        right: 64,
        bottom: 56,
        left: 64,
    };

    /// Choose device-aware default margins (wider on Kindle Scribe than KPW6).
    pub const fn for_logical_width(logical_width: u32) -> Self {
        if logical_width >= 760 {
            Self::WIDE
        } else {
            Self::STANDARD
        }
    }

    /// Profile-aware default margins (orientation-invariant so KPW6 landscape
    /// keeps compact margins rather than adopting Scribe wide margins).
    pub const fn for_profile(profile: kindle_hw::profile::DeviceProfile) -> Self {
        if profile.is_scribe() {
            Self::WIDE
        } else {
            Self::STANDARD
        }
    }
}

/// Shared reader typography and interaction settings state model.
#[derive(Clone, Debug, PartialEq)]
pub struct ReaderTypographyPrefs {
    pub font_choice: FontChoice,
    pub font_size_px: f32,
    pub line_height_multiplier: f32,
    pub paragraph_spacing_px: f32,
    pub first_line_indent_em: f32,
    pub letter_spacing_em: f32,
    pub margins: ReaderMargins,
    pub justify: bool,
    pub prevent_orphans: bool,
    /// Master switch controlling print-grade GB/T 15834 / CLREQ typography
    /// (`punctuation_compression`, `cjk_latin_spacing`, `hanging_punctuation`,
    /// `optimal_line_break`).
    pub print_grade_typography: bool,
    pub dark_mode: bool,
    pub tap_zone_preset: TapZonePreset,
    pub reading_direction: ReadingDirection,
}

impl Default for ReaderTypographyPrefs {
    fn default() -> Self {
        Self {
            font_choice: FontChoice::Songti,
            font_size_px: 22.0,
            line_height_multiplier: 1.6,
            paragraph_spacing_px: 12.0,
            first_line_indent_em: 2.0,
            letter_spacing_em: 0.0,
            margins: ReaderMargins::STANDARD,
            justify: true,
            prevent_orphans: true,
            print_grade_typography: true,
            dark_mode: false,
            tap_zone_preset: TapZonePreset::StandardThreeZone,
            reading_direction: ReadingDirection::LeftToRight,
        }
    }
}

impl ReaderTypographyPrefs {
    /// Device-calibrated defaults for Kindle Scribe (KSC) or Paperwhite 6 (KPW6).
    pub fn for_viewport(logical_width: u32) -> Self {
        let mut prefs = Self::default();
        prefs.margins = ReaderMargins::for_logical_width(logical_width);
        if logical_width >= 760 {
            prefs.font_size_px = 24.0;
        }
        prefs
    }

    /// Profile-calibrated defaults (orientation-invariant across portrait and landscape).
    pub fn for_profile(profile: kindle_hw::profile::DeviceProfile) -> Self {
        let mut prefs = Self::default();
        prefs.margins = ReaderMargins::for_profile(profile);
        if profile.is_scribe() {
            prefs.font_size_px = 24.0;
        }
        prefs
    }

    pub fn set_font_size(&mut self, px: f32) {
        if px.is_finite() {
            self.font_size_px = px.clamp(MIN_FONT_SIZE_PX, MAX_FONT_SIZE_PX);
        }
    }

    pub fn step_font_size(&mut self, delta: f32) {
        self.set_font_size(self.font_size_px + delta);
    }

    pub fn set_line_height(&mut self, multiplier: f32) {
        if multiplier.is_finite() {
            self.line_height_multiplier = multiplier.clamp(MIN_LINE_HEIGHT, MAX_LINE_HEIGHT);
        }
    }

    pub fn step_line_height(&mut self, delta: f32) {
        self.set_line_height(self.line_height_multiplier + delta);
    }

    pub fn set_print_grade(&mut self, enabled: bool) {
        self.print_grade_typography = enabled;
    }

    /// Project these preferences into a [`LayoutConfig`] for the given viewport.
    pub fn to_layout_config(
        &self,
        viewport_width: f32,
        viewport_height: f32,
        first_page_header_height: Option<f32>,
    ) -> LayoutConfig {
        let horiz_margin = f32::from(self.margins.left) + f32::from(self.margins.right);
        let vert_margin = f32::from(self.margins.top) + f32::from(self.margins.bottom);
        let text_w = (viewport_width - horiz_margin).max(self.font_size_px.max(16.0));
        let text_h = (viewport_height - vert_margin).max(self.font_size_px * 2.0);
        let first_page_height =
            first_page_header_height.map(|hdr| (text_h - hdr.max(0.0)).max(self.font_size_px * 2.0));

        LayoutConfig {
            width: text_w,
            height: text_h,
            first_page_height,
            font_size: self.font_size_px.clamp(MIN_FONT_SIZE_PX, MAX_FONT_SIZE_PX),
            line_height_multiplier: self
                .line_height_multiplier
                .clamp(MIN_LINE_HEIGHT, MAX_LINE_HEIGHT),
            paragraph_spacing: self.paragraph_spacing_px.clamp(0.0, 64.0),
            first_line_indent_em: self.first_line_indent_em.clamp(0.0, 4.0),
            justify: self.justify,
            prevent_orphans: self.prevent_orphans,
            letter_spacing_em: self.letter_spacing_em.clamp(-0.05, 0.5),
            punctuation_compression: self.print_grade_typography,
            cjk_latin_spacing: self.print_grade_typography,
            hanging_punctuation: self.print_grade_typography,
            optimal_line_break: self.print_grade_typography,
        }
    }

    /// Deterministic 64-bit FNV-1a fingerprint covering all layout-affecting
    /// preferences and viewport dimensions (ignoring `dark_mode` / tap presets).
    pub fn layout_fingerprint(&self, viewport_width: u32, viewport_height: u32) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mix = |hash: &mut u64, bytes: &[u8]| {
            for &b in bytes {
                *hash ^= u64::from(b);
                *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        mix(&mut h, self.font_choice.as_str().as_bytes());
        mix(&mut h, &viewport_width.to_le_bytes());
        mix(&mut h, &viewport_height.to_le_bytes());
        mix(&mut h, &self.font_size_px.to_bits().to_le_bytes());
        mix(&mut h, &self.line_height_multiplier.to_bits().to_le_bytes());
        mix(&mut h, &self.paragraph_spacing_px.to_bits().to_le_bytes());
        mix(&mut h, &self.first_line_indent_em.to_bits().to_le_bytes());
        mix(&mut h, &self.letter_spacing_em.to_bits().to_le_bytes());
        mix(&mut h, &self.margins.top.to_le_bytes());
        mix(&mut h, &self.margins.right.to_le_bytes());
        mix(&mut h, &self.margins.bottom.to_le_bytes());
        mix(&mut h, &self.margins.left.to_le_bytes());
        let flags = u8::from(self.justify)
            | (u8::from(self.prevent_orphans) << 1)
            | (u8::from(self.print_grade_typography) << 2);
        mix(&mut h, &[flags]);
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typography_prefs_toggle_print_grade_and_clamp_bounds() {
        let mut prefs = ReaderTypographyPrefs::for_viewport(930);
        assert_eq!(prefs.margins, ReaderMargins::WIDE);
        assert_eq!(prefs.font_choice.to_font_family(), FontFamily::Serif);

        prefs.step_font_size(100.0);
        assert_eq!(prefs.font_size_px, MAX_FONT_SIZE_PX);
        prefs.step_font_size(-200.0);
        assert_eq!(prefs.font_size_px, MIN_FONT_SIZE_PX);

        let fp_print = prefs.layout_fingerprint(930, 1240);
        let cfg_on = prefs.to_layout_config(930.0, 1240.0, Some(60.0));
        assert!(cfg_on.punctuation_compression);
        assert!(cfg_on.cjk_latin_spacing);
        assert!(cfg_on.hanging_punctuation);
        assert!(cfg_on.optimal_line_break);
        assert!(cfg_on.first_page_height.unwrap() < cfg_on.height);

        prefs.set_print_grade(false);
        let fp_plain = prefs.layout_fingerprint(930, 1240);
        assert_ne!(fp_print, fp_plain);
        let cfg_off = prefs.to_layout_config(930.0, 1240.0, None);
        assert!(!cfg_off.punctuation_compression);
        assert!(!cfg_off.optimal_line_break);

        // Dark mode must not invalidate layout fingerprint.
        prefs.dark_mode = true;
        assert_eq!(prefs.layout_fingerprint(930, 1240), fp_plain);
    }
}
