//! Shared Kindle E-ink design tokens matching `@kindle-ui/base/theme.slint`
//! across Kindle Scribe (KSC) and Kindle Paperwhite 6 (KPW6).

use kindle_hw::profile::DeviceProfile;

use crate::types::Gray;

/// High-contrast monochrome E-ink palette matching `KindleTheme` in `theme.slint`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Palette {
    pub ink: Gray,
    pub secondary: Gray,
    pub muted: Gray,
    pub disabled: Gray,
    pub line: Gray,
    pub weak_line: Gray,
    pub fill: Gray,
    pub pale: Gray,
    pub paper: Gray,
}

impl Palette {
    pub const LIGHT: Self = Self {
        ink: Gray(0x11),
        secondary: Gray(0x44),
        muted: Gray(0x66),
        disabled: Gray(0x99),
        line: Gray(0xBB),
        weak_line: Gray(0xD9),
        fill: Gray(0xDD),
        pale: Gray(0xEE),
        paper: Gray(0xFF),
    };

    pub const DARK: Self = Self {
        ink: Gray(0xEE),
        secondary: Gray(0xBB),
        muted: Gray(0x99),
        disabled: Gray(0x77),
        line: Gray(0x55),
        weak_line: Gray(0x33),
        fill: Gray(0x22),
        pale: Gray(0x1A),
        paper: Gray(0x11),
    };

    #[inline]
    pub const fn for_surface(dark_surface: bool) -> Self {
        if dark_surface {
            Self::DARK
        } else {
            Self::LIGHT
        }
    }
}

/// Complete responsive KSC / KPW6 metrics and monochrome palette tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThemeMetrics {
    pub profile: DeviceProfile,
    pub scribe: bool,
    pub dark_surface: bool,
    pub landscape: bool,
    pub scale_factor: u32,
    pub logical_width: u32,
    pub logical_height: u32,
    pub physical_width: u32,
    pub physical_height: u32,
    pub palette: Palette,

    // Responsive KSC / KPW6 layout metrics (logical pixels).
    pub margin: u16,
    pub touch: u16,
    pub status_height: u16,
    pub header_height: u16,
    pub toolbar_height: u16,
    pub bottom_nav_height: u16,
    pub tab_strip_height: u16,
    pub page_bar_height: u16,
    pub keyboard_height: u16,
    pub row_height: u16,

    // Common inner spacing & icon geometry defaults.
    pub gap_sm: u16,
    pub gap_md: u16,
    pub icon_size: u16,
    pub icon_stroke: f32,
    pub icon_stroke_active: f32,

    // Typography scale (logical pixels).
    pub title_size: u16,
    pub heading_size: u16,
    pub body_size: u16,
    pub caption_size: u16,
    pub meta_size: u16,

    // Sharp E-ink chrome geometry (logical pixels).
    pub rule_width: u16,
    pub control_border: u16,
    pub popup_border: u16,
    pub control_radius: u16,
}

impl ThemeMetrics {
    /// Construct portrait [`ThemeMetrics`] for `profile` and surface polarity.
    pub const fn for_profile(profile: DeviceProfile, dark_surface: bool) -> Self {
        Self::for_profile_oriented(profile, false, dark_surface)
    }

    /// Construct [`ThemeMetrics`] for `profile` in portrait or landscape mode.
    pub const fn for_profile_oriented(
        profile: DeviceProfile,
        landscape: bool,
        dark_surface: bool,
    ) -> Self {
        let scribe = profile.is_scribe();
        let (logical_width, logical_height) = profile.logical_size(landscape);
        let (fb_w, fb_h) = profile.native_framebuffer_size();
        let (physical_width, physical_height) = if landscape {
            (fb_h, fb_w)
        } else {
            (fb_w, fb_h)
        };

        Self {
            profile,
            scribe,
            dark_surface,
            landscape,
            scale_factor: 2,
            logical_width,
            logical_height,
            physical_width,
            physical_height,
            palette: Palette::for_surface(dark_surface),

            margin: if scribe { 36 } else { 20 },
            touch: if scribe { 56 } else { 48 },
            status_height: if scribe { 32 } else { 28 },
            header_height: if scribe { 72 } else { 60 },
            toolbar_height: if scribe { 74 } else { 64 },
            bottom_nav_height: if scribe { 76 } else { 64 },
            tab_strip_height: if scribe { 52 } else { 46 },
            page_bar_height: if scribe { 68 } else { 58 },
            keyboard_height: if scribe { 370 } else { 300 },
            row_height: if scribe { 60 } else { 52 },

            gap_sm: if scribe { 10 } else { 8 },
            gap_md: if scribe { 16 } else { 12 },
            icon_size: if scribe { 24 } else { 22 },
            icon_stroke: 1.9,
            icon_stroke_active: 2.2,

            title_size: if scribe { 28 } else { 22 },
            heading_size: if scribe { 22 } else { 18 },
            body_size: if scribe { 20 } else { 17 },
            caption_size: if scribe { 17 } else { 15 },
            meta_size: if scribe { 15 } else { 13 },

            rule_width: 1,
            control_border: 2,
            popup_border: 2,
            control_radius: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ksc_and_kpw6_tokens_match_slint_theme() {
        let ksc = ThemeMetrics::for_profile(DeviceProfile::Scribe, false);
        assert!(ksc.scribe);
        assert_eq!((ksc.logical_width, ksc.logical_height), (930, 1240));
        assert_eq!((ksc.physical_width, ksc.physical_height), (1860, 2480));
        assert_eq!(ksc.touch, 56);
        assert_eq!(ksc.margin, 36);
        assert_eq!(ksc.header_height, 72);
        assert_eq!(ksc.toolbar_height, 74);
        assert_eq!(ksc.keyboard_height, 370);
        assert_eq!(ksc.palette.ink, Gray(0x11));
        assert_eq!(ksc.palette.paper, Gray(0xFF));

        let kpw6 = ThemeMetrics::for_profile(DeviceProfile::Paperwhite6, true);
        assert!(!kpw6.scribe);
        assert_eq!((kpw6.logical_width, kpw6.logical_height), (632, 840));
        assert_eq!((kpw6.physical_width, kpw6.physical_height), (1272, 1696));
        assert_eq!(kpw6.touch, 48);
        assert_eq!(kpw6.margin, 20);
        assert_eq!(kpw6.header_height, 60);
        assert_eq!(kpw6.toolbar_height, 64);
        assert_eq!(kpw6.keyboard_height, 300);
        assert_eq!(kpw6.palette.ink, Gray(0xEE));
        assert_eq!(kpw6.palette.paper, Gray(0x11));
    }
}
