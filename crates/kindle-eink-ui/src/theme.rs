//! Shared Kindle E-ink design tokens across Kindle Scribe (KS1) and
//! Kindle Paperwhite 6 (KPW6), aligned to `docs/design-handoff/tokens.json`
//! and `docs/design-handoff/08-spec-delta.md`.

use kindle_hw::profile::DeviceProfile;

use crate::types::Gray;

/// Responsive multi-pane layout breakpoint distinguishing compact Paperwhite
/// screens (`Paperwhite5`, `Paperwhite6`) from expanded Scribe canvases
/// (`Scribe`, `Scribe2`, `Scribe3`, `Scribe3NoFrontlight`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum LayoutBreakpoint {
    /// Compact 6.8–7" readers using single-column layouts and two-level settings.
    Compact,
    /// Expanded 10.2–11" Scribe canvases supporting multi-column and two-pane layouts.
    Expanded,
}

impl LayoutBreakpoint {
    #[inline]
    pub const fn is_compact(self) -> bool {
        matches!(self, Self::Compact)
    }

    #[inline]
    pub const fn is_expanded(self) -> bool {
        matches!(self, Self::Expanded)
    }
}

/// High-contrast monochrome E-ink palette (9 semantic grays + binary accent)
/// for Kindle Scribe and Paperwhite 6.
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
    /// Pure binary accent fill (`#000000` light / `#FFFFFF` dark) for primary
    /// actions, selected cells/rows, switch-on tracks, toasts, and press states.
    pub accent_bg: Gray,
    /// Pure binary foreground (`#FFFFFF` light / `#000000` dark) on `accent_bg`.
    pub accent_fg: Gray,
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
        accent_bg: Gray(0x00),
        accent_fg: Gray(0xFF),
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
        accent_bg: Gray(0xFF),
        accent_fg: Gray(0x00),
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

/// Complete responsive KS1 / KPW6 metrics and monochrome palette tokens.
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

    // Responsive KS1 / KPW6 layout metrics (logical pixels).
    pub margin: u16,
    pub touch: u16,
    pub status_height: u16,
    pub header_height: u16,
    pub toolbar_height: u16,
    pub bottom_nav_height: u16,
    pub tab_strip_height: u16,
    pub keyboard_height: u16,
    pub row_height: u16,
    pub row_two_line_height: u16,
    pub detail_chapter_row_height: u16,

    // Common inner spacing & icon geometry defaults.
    pub gap_sm: u16,
    pub gap_md: u16,
    pub icon_size: u16,
    pub empty_icon_size: u16,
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
    pub inverted_text_inset: u16,
    pub selected_bar_width: u16,
    pub current_chapter_bar_width: u16,

    // Component-specific canonical metrics (logical pixels, derived from tokens.json).
    pub dialog_width: u16,
    pub dialog_paper_ring: u16,
    pub popover_width: u16,
    pub popover_row_height: u16,
    pub switch_track_width: u16,
    pub switch_track_height: u16,
    pub switch_knob_size: u16,
    pub pager_arrow_width: u16,
    pub pager_number_width: u16,
    pub jump_list_row_height: u16,
    pub jump_list_rows_per_screen: usize,
    pub slider_thumb_diameter: u16,
    pub slider_value_width: u16,
    pub cell_slider_count: u8,
    pub cell_slider_height: u16,
    pub cell_slider_gap: u16,
    pub cell_slider_gap_settings: u16,
    pub segmented_settings_width: u16,
    pub shelf_filter_strip_height: u16,
    pub shelf_cover_width: u16,
    pub shelf_cover_height: u16,
    pub shelf_row_height: u16,
    pub shelf_grid_pad_top: u16,
    pub shelf_grid_pad_bottom: u16,
    pub detail_cover_width: u16,
    pub detail_cover_height: u16,
    pub episode_cell_height: u16,
    pub episode_downloaded_corner: u16,
    pub selection_bar_select_width: u16,
    pub selection_bar_action_width: u16,
    pub status_box_height: u16,
    pub status_box_comic_width: u16,
    pub status_box_button_min_width: u16,
    pub book_search_row_height: u16,
    pub book_search_chapter_col_width: u16,
    pub toast_bottom_offset: u16,
    pub toast_edge_offset: u16,
    pub qr_container_size: u16,
    pub qr_quiet_zone: u16,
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
            bottom_nav_height: if scribe { 74 } else { 64 },
            tab_strip_height: if scribe { 56 } else { 48 },
            keyboard_height: if scribe { 406 } else { 344 },
            row_height: if scribe { 60 } else { 52 },
            row_two_line_height: if scribe { 72 } else { 60 },
            detail_chapter_row_height: if scribe { 72 } else { 52 },

            gap_sm: if scribe { 10 } else { 8 },
            gap_md: if scribe { 16 } else { 12 },
            icon_size: if scribe { 24 } else { 22 },
            empty_icon_size: if scribe { 48 } else { 44 },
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
            inverted_text_inset: if scribe { 20 } else { 16 },
            selected_bar_width: 4,
            current_chapter_bar_width: 6,

            dialog_width: if scribe { 560 } else { 596 },
            dialog_paper_ring: if scribe { 12 } else { 8 },
            popover_width: if scribe { 360 } else { 300 },
            popover_row_height: if scribe { 60 } else { 52 },
            switch_track_width: if scribe { 64 } else { 56 },
            switch_track_height: if scribe { 32 } else { 28 },
            switch_knob_size: if scribe { 24 } else { 20 },
            pager_arrow_width: if scribe { 56 } else { 48 },
            pager_number_width: if scribe { 72 } else { 64 },
            jump_list_row_height: if scribe { 56 } else { 48 },
            jump_list_rows_per_screen: if scribe { 6 } else { 5 },
            slider_thumb_diameter: if scribe { 24 } else { 20 },
            slider_value_width: if scribe { 48 } else { 40 },
            cell_slider_count: 24,
            cell_slider_height: if scribe { 24 } else { 20 },
            cell_slider_gap: if scribe { 4 } else { 3 },
            cell_slider_gap_settings: 3,
            segmented_settings_width: if scribe { 344 } else { 300 },
            shelf_filter_strip_height: if scribe { 64 } else { 52 },
            // KPW6 cover height is 228 (1px snap from 229 in tokens.json) so both
            // the image node and its 1px border frame satisfy hard Principle P8
            // (even logical x/y/w/h -> 4px physical alignment on MTK EPDC).
            shelf_cover_width: if scribe { 154 } else { 172 },
            shelf_cover_height: if scribe { 206 } else { 228 },
            shelf_row_height: if scribe { 285 } else { 295 },
            shelf_grid_pad_top: if scribe { 28 } else { 16 },
            shelf_grid_pad_bottom: if scribe { 28 } else { 14 },
            detail_cover_width: if scribe { 240 } else { 132 },
            detail_cover_height: if scribe { 320 } else { 176 },
            episode_cell_height: if scribe { 74 } else { 60 },
            episode_downloaded_corner: if scribe { 18 } else { 14 },
            selection_bar_select_width: if scribe { 120 } else { 100 },
            selection_bar_action_width: if scribe { 120 } else { 100 },
            status_box_height: if scribe { 96 } else { 80 },
            status_box_comic_width: if scribe { 560 } else { 556 },
            status_box_button_min_width: if scribe { 88 } else { 72 },
            book_search_row_height: if scribe { 88 } else { 84 },
            book_search_chapter_col_width: 176,
            toast_bottom_offset: 24,
            toast_edge_offset: 40,
            qr_container_size: if scribe { 340 } else { 250 },
            qr_quiet_zone: if scribe { 24 } else { 16 },
        }
    }

    /// Responsive layout breakpoint for this device (`Compact` on PW5/KPW6 vs
    /// `Expanded` on Scribe/Scribe2/Scribe3/Scribe3NoFrontlight).
    #[inline]
    pub const fn breakpoint(&self) -> LayoutBreakpoint {
        if self.scribe {
            LayoutBreakpoint::Expanded
        } else {
            LayoutBreakpoint::Compact
        }
    }

    /// Density- and canvas-independent logical pixel scaling (`dp`).
    ///
    /// Anchored so `48dp` maps directly to the hardware touch-target floor:
    /// - `Paperwhite5` / `Paperwhite6`: `1.0x` (`48dp -> 48px`)
    /// - `Scribe` / `Scribe2`: `7/6` (`48dp -> 56px`)
    /// - `Scribe3` / `Scribe3NoFrontlight`: `5/4` (`48dp -> 60px`)
    ///
    /// Orientation-invariant (`portrait.dp(v) == landscape.dp(v)`).
    #[inline]
    pub const fn dp(&self, value: u16) -> u16 {
        if value == 0 {
            return 0;
        }
        let (num, den): (u32, u32) = match self.profile {
            DeviceProfile::Paperwhite5 | DeviceProfile::Paperwhite6 => (1, 1),
            DeviceProfile::Scribe | DeviceProfile::Scribe2 => (7, 6),
            DeviceProfile::Scribe3 | DeviceProfile::Scribe3NoFrontlight => (5, 4),
        };
        let scaled = ((value as u32) * num + (den / 2)) / den;
        if scaled == 0 {
            1
        } else if scaled > u16::MAX as u32 {
            u16::MAX
        } else {
            scaled as u16
        }
    }

    /// Full-width logical width of the bottom-docked reader settings panels
    /// on both KS1 and KPW6 (`08-spec-delta.md`).
    #[inline]
    pub const fn reader_panel_width(&self) -> u16 {
        self.logical_width as u16
    }

    /// Logical width of the left-docked reader TOC/bookmark drawer (`06-reader.md` §6):
    /// - `Expanded` (KS1): `463` (~half screen).
    /// - `Compact` (KPW6): `538` (leaves a strip of page visible on the right).
    #[inline]
    pub const fn reader_drawer_width(&self) -> u16 {
        let target = if self.scribe { 463u32 } else { 538u32 };
        let max_w = self.logical_width.saturating_sub(64);
        if target > max_w {
            max_w as u16
        } else {
            target as u16
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ks1_and_kpw6_tokens_match_design_handoff_json() {
        let ks1 = ThemeMetrics::for_profile(DeviceProfile::Scribe, false);
        assert!(ks1.scribe);
        assert_eq!((ks1.logical_width, ks1.logical_height), (930, 1240));
        assert_eq!((ks1.physical_width, ks1.physical_height), (1860, 2480));
        assert_eq!(ks1.touch, 56);
        assert_eq!(ks1.margin, 36);
        assert_eq!(ks1.status_height, 32);
        assert_eq!(ks1.header_height, 72);
        assert_eq!(ks1.toolbar_height, 74);
        assert_eq!(ks1.bottom_nav_height, 74);
        assert_eq!(ks1.tab_strip_height, 56);
        assert_eq!(ks1.row_height, 60);
        assert_eq!(ks1.row_two_line_height, 72);
        assert_eq!(ks1.keyboard_height, 406);
        assert_eq!(ks1.dialog_width, 560);
        assert_eq!(ks1.dialog_paper_ring, 12);
        assert_eq!(ks1.popover_width, 360);
        assert_eq!(ks1.inverted_text_inset, 20);
        assert_eq!(ks1.selected_bar_width, 4);
        assert_eq!((ks1.pager_arrow_width, ks1.pager_number_width), (56, 72));
        assert_eq!((ks1.slider_thumb_diameter, ks1.slider_value_width), (24, 48));
        assert_eq!((ks1.cell_slider_height, ks1.cell_slider_gap, ks1.cell_slider_gap_settings), (24, 4, 3));
        assert_eq!((ks1.shelf_cover_width, ks1.shelf_cover_height), (154, 206));
        assert_eq!((ks1.detail_cover_width, ks1.detail_cover_height), (240, 320));
        assert_eq!((ks1.episode_cell_height, ks1.episode_downloaded_corner), (74, 18));
        assert_eq!((ks1.toast_bottom_offset, ks1.toast_edge_offset), (24, 40));
        assert_eq!(ks1.reader_drawer_width(), 463);
        assert_eq!(ks1.palette.ink, Gray(0x11));
        assert_eq!(ks1.palette.paper, Gray(0xFF));
        assert_eq!(ks1.palette.accent_bg, Gray(0x00));
        assert_eq!(ks1.palette.accent_fg, Gray(0xFF));

        let kpw6 = ThemeMetrics::for_profile(DeviceProfile::Paperwhite6, true);
        assert!(!kpw6.scribe);
        assert_eq!((kpw6.logical_width, kpw6.logical_height), (636, 848));
        assert_eq!((kpw6.physical_width, kpw6.physical_height), (1272, 1696));
        assert_eq!(kpw6.touch, 48);
        assert_eq!(kpw6.margin, 20);
        assert_eq!(kpw6.status_height, 28);
        assert_eq!(kpw6.header_height, 60);
        assert_eq!(kpw6.toolbar_height, 64);
        assert_eq!(kpw6.bottom_nav_height, 64);
        assert_eq!(kpw6.tab_strip_height, 48);
        assert_eq!(kpw6.row_height, 52);
        assert_eq!(kpw6.row_two_line_height, 60);
        assert_eq!(kpw6.keyboard_height, 344);
        assert_eq!(kpw6.dialog_width, 596);
        assert_eq!(kpw6.dialog_paper_ring, 8);
        assert_eq!(kpw6.popover_width, 300);
        assert_eq!(kpw6.inverted_text_inset, 16);
        assert_eq!((kpw6.pager_arrow_width, kpw6.pager_number_width), (48, 64));
        assert_eq!((kpw6.slider_thumb_diameter, kpw6.slider_value_width), (20, 40));
        assert_eq!((kpw6.cell_slider_height, kpw6.cell_slider_gap, kpw6.cell_slider_gap_settings), (20, 3, 3));
        assert_eq!((kpw6.shelf_cover_width, kpw6.shelf_cover_height), (172, 228));
        assert_eq!((kpw6.detail_cover_width, kpw6.detail_cover_height), (132, 176));
        assert_eq!((kpw6.episode_cell_height, kpw6.episode_downloaded_corner), (60, 14));
        assert_eq!(kpw6.reader_drawer_width(), 538);
        assert_eq!(kpw6.palette.ink, Gray(0xEE));
        assert_eq!(kpw6.palette.paper, Gray(0x11));
        assert_eq!(kpw6.palette.accent_bg, Gray(0xFF));
        assert_eq!(kpw6.palette.accent_fg, Gray(0x00));
    }

    #[test]
    fn responsive_dp_breakpoints_and_panel_widths_cover_all_six_profiles() {
        let cases = [
            (DeviceProfile::Paperwhite5, LayoutBreakpoint::Compact, 48u16),
            (DeviceProfile::Paperwhite6, LayoutBreakpoint::Compact, 48u16),
            (DeviceProfile::Scribe, LayoutBreakpoint::Expanded, 56u16),
            (DeviceProfile::Scribe2, LayoutBreakpoint::Expanded, 56u16),
            (DeviceProfile::Scribe3, LayoutBreakpoint::Expanded, 60u16),
            (DeviceProfile::Scribe3NoFrontlight, LayoutBreakpoint::Expanded, 60u16),
        ];

        for (profile, expected_bp, expected_dp48) in cases {
            let portrait = ThemeMetrics::for_profile_oriented(profile, false, false);
            let landscape = ThemeMetrics::for_profile_oriented(profile, true, true);

            for theme in [portrait, landscape] {
                assert_eq!(theme.breakpoint(), expected_bp);
                assert_eq!(theme.dp(0), 0);
                assert_eq!(theme.dp(1), 1);
                assert_eq!(theme.dp(48), expected_dp48);
                assert!(theme.dp(48) >= theme.touch);
                assert_eq!(theme.reader_panel_width(), theme.logical_width as u16);
                assert!(theme.reader_drawer_width() < theme.logical_width as u16);
            }
            assert_eq!(portrait.dp(48), landscape.dp(48));
        }
    }
}
