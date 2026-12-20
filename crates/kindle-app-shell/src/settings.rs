//! Kindle Suite Settings Kit (`03-components.md` §F, `04-app-framework.md`,
//! `05-pages.md` §2).
//!
//! - Strictly 4 declarative row types: `Switch`, `Value`, `Slider` (24-cell),
//!   and `Segmented` (`Normal` / `Disabled` / `Fixed`).
//! - **KS1 (`Expanded`)**: Two panes — left `300px` group index (`72px` rows,
//!   selected inverted) + `1px ink` divider + right `629px` full selected group.
//! - **KPW6 (`Compact`)**: Two levels — Level 1 group list (`64px` rows with
//!   summary + `›`), Level 2 single group (`← 组名`), bottom nav persistent on
//!   both levels, zero paging across groups.
//! - Fixed 5 shared kit groups appended after App groups, with `关于本机`
//!   always last, plus the centered 5-preset tap-zone diagram dialog.

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, Justify, LayoutStyle, PressStyle, Size, SurfaceClass, TextAlign,
    TextStyle,
};
use kindle_eink_ui::widgets::{
    HeaderAction, SegmentMode, action_button, cell_slider, modal_backdrop,
    segmented_control_with_mode, switch_row,
};
use kindle_hw::gestures::TapZonePreset;
use kindle_hw::refresh_policy::RefreshPreset;
use kindle_hw::status::SystemStatusSnapshot;

use crate::chrome::{ShellHeader, ShellNavTab, render_shell_frame};
use crate::frame::AppKind;
use crate::i18n::ShellStrings;

/// Discrete full-refresh intervals supported by the Kindle Suite segmented
/// control (`0` = off, `3`, `6`, `10`, `20` pages).
pub const FULL_REFRESH_INTERVALS: [u32; 5] = [0, 3, 6, 10, 20];

/// Interaction kind for [`SettingRow::Value`] (`03-components.md` §F).
#[derive(Clone)]
pub enum ValueKind<A> {
    /// Not tappable (`ink` value text): Device, Shared Fonts, Version, Path.
    ReadOnly,
    /// Runs immediately on tap (`secondary` value, no `›`, confirms with toast).
    RunNow(A),
    /// Opens a modal dialog or sub-page (`secondary` value + `›`).
    Open(A),
    /// Dangerous action opening a confirmation dialog (same visual look as
    /// `Open`, never red or framed button).
    Danger(A),
}

/// One declarative row inside a [`SettingsGroup`] (strictly the 4 types in
/// `03-components.md` §F).
#[derive(Clone)]
pub enum SettingRow<'a, A> {
    Switch {
        title: &'a str,
        sub: Option<&'a str>,
        on: bool,
        disabled: bool,
        on_toggle: A,
    },
    Value {
        title: &'a str,
        sub: Option<&'a str>,
        value: String,
        kind: ValueKind<A>,
    },
    Slider {
        title: &'a str,
        level: u8,
        enabled: bool,
        on_change: fn(u8) -> A,
    },
    Segmented {
        title: &'a str,
        options: Vec<&'a str>,
        /// Optional per-option dynamic sub-line (or single static sub-line when
        /// `mode != SegmentMode::Normal`).
        sub: Option<&'a str>,
        selected: Option<usize>,
        mode: SegmentMode,
        on_select: fn(usize) -> A,
    },
}

impl<'a, A> SettingRow<'a, A> {
    pub fn title(&self) -> &'a str {
        match self {
            Self::Switch { title, .. }
            | Self::Value { title, .. }
            | Self::Slider { title, .. }
            | Self::Segmented { title, .. } => title,
        }
    }
}

/// One titled settings group (KS1 left-pane entry / KPW6 level-1 entry).
pub struct SettingsGroup<'a, A> {
    pub title: &'a str,
    /// Explicit index summary; when `None`, derived from the first 3 row titles
    /// joined by `" · "` (`04-app-framework.md`).
    pub summary: Option<String>,
    pub rows: Vec<SettingRow<'a, A>>,
}

impl<'a, A> SettingsGroup<'a, A> {
    /// Compute the one-line summary shown in the KS1 left pane and KPW6 level-1
    /// group list, excluding modifier-only titles in `skip_titles`.
    pub fn resolved_summary(&self, skip_titles: &[&str]) -> String {
        if let Some(custom) = &self.summary
            && !custom.is_empty()
        {
            return custom.clone();
        }
        let mut parts: Vec<&str> = Vec::with_capacity(3);
        for row in &self.rows {
            let t = row.title();
            if skip_titles.contains(&t) {
                continue;
            }
            parts.push(t);
            if parts.len() == 3 {
                break;
            }
        }
        parts.join(" · ")
    }
}

/// Bound state and callbacks for the 5 fixed shared Kit settings groups
/// (`04-app-framework.md`). Shares the exact same display/refresh values as
/// `kindle-reader-kit`.
pub struct SharedSettingsState<'a, A> {
    pub kind: AppKind,
    pub is_scribe: bool,
    pub supports_frontlight: bool,
    pub supports_warmth: bool,
    pub use_tap_zones: bool,

    // Display & Refresh
    pub dark_mode: bool,
    pub on_toggle_dark: A,
    pub brightness: u8,
    pub on_set_brightness: fn(u8) -> A,
    pub warmth: u8,
    pub on_set_warmth: fn(u8) -> A,
    pub refresh_preset: RefreshPreset,
    pub on_select_refresh: fn(usize) -> A,
    pub full_refresh_every: u32,
    pub on_select_full_refresh: fn(usize) -> A,
    pub nav_full_refresh: bool,
    pub on_toggle_nav_full_refresh: A,
    pub rotated_180: bool,
    pub on_toggle_rotate_180: A,

    // Reading & Interaction
    pub tap_zone_label: String,
    pub on_open_tap_zones: A,
    pub tap_cover_open_reader: bool,
    pub on_toggle_tap_cover_open_reader: A,
    pub font_dir_summary: Option<(String, A)>,
    pub comic_smart_crop: bool,
    pub on_toggle_comic_smart_crop: A,
    pub comic_split_spread: bool,
    pub comic_split_spread_disabled: bool,
    pub on_toggle_comic_split_spread: A,

    // Power & Sleep
    pub sleep_cover: bool,
    pub on_toggle_sleep_cover: A,
    pub keep_awake: bool,
    pub on_toggle_keep_awake: A,

    // Local Files & Storage
    pub local_import_summary: String,
    pub on_import_local: A,
    /// `Some(size_str)` renders a `Danger` row (`"已用 1.2 GB"`); `None` renders
    /// read-only `"无缓存"` with no `›` (`03-components.md` §F).
    pub cache_size_label: Option<&'a str>,
    pub on_open_clear_cache: A,

    // About Device
    pub device_label: String,
    pub shared_fonts_label: String,
    pub app_version: String,
}

/// Map `RefreshPreset` to UI segmented order: `画质(0) · 均衡(1) · 快速(2) · Kindle(3)`.
pub const fn refresh_preset_to_index(preset: RefreshPreset) -> usize {
    match preset {
        RefreshPreset::HighQuality => 0,
        RefreshPreset::Normal => 1,
        RefreshPreset::Fast => 2,
        RefreshPreset::KindleSwipe => 3,
    }
}

/// Map UI segmented index `0..=3` back to `RefreshPreset`.
pub const fn index_to_refresh_preset(idx: usize) -> RefreshPreset {
    match idx {
        0 => RefreshPreset::HighQuality,
        1 => RefreshPreset::Normal,
        2 => RefreshPreset::Fast,
        _ => RefreshPreset::KindleSwipe,
    }
}

/// Map `full_refresh_every` to index inside [`FULL_REFRESH_INTERVALS`].
pub fn full_refresh_interval_to_index(every: u32) -> usize {
    FULL_REFRESH_INTERVALS
        .iter()
        .position(|&v| v == every)
        .unwrap_or(2) // default 6 pages
}

/// Build the 5 fixed shared Kit settings groups in canonical order:
/// 1. Display & Refresh
/// 2. Reading & Interaction
/// 3. Power & Sleep
/// 4. Local Files & Storage
/// 5. About Device (always last)
pub fn build_shared_settings_groups<'a, A: Clone>(
    state: &SharedSettingsState<'a, A>,
    strings: &'a ShellStrings,
) -> Vec<SettingsGroup<'a, A>> {
    let s = &strings.settings;

    // 1. Display & Refresh
    let mut display_rows = Vec::new();
    display_rows.push(SettingRow::Switch {
        title: &s.dark_mode,
        sub: None,
        on: state.dark_mode,
        disabled: false,
        on_toggle: state.on_toggle_dark.clone(),
    });
    if state.supports_frontlight {
        display_rows.push(SettingRow::Slider {
            title: &s.frontlight,
            level: state.brightness,
            enabled: true,
            on_change: state.on_set_brightness,
        });
        if state.supports_warmth {
            display_rows.push(SettingRow::Slider {
                title: &s.warmth,
                level: state.warmth,
                enabled: true,
                on_change: state.on_set_warmth,
            });
        }
    }
    let refresh_idx = refresh_preset_to_index(state.refresh_preset);
    let refresh_sub = match state.refresh_preset {
        RefreshPreset::HighQuality => s.refresh_hq_sub.as_str(),
        RefreshPreset::Normal => s.refresh_balanced_sub.as_str(),
        RefreshPreset::Fast => s.refresh_fast_sub.as_str(),
        RefreshPreset::KindleSwipe => s.refresh_kindle_sub.as_str(),
    };
    display_rows.push(SettingRow::Segmented {
        title: &s.refresh_policy,
        options: vec![
            &s.refresh_hq,
            &s.refresh_balanced,
            &s.refresh_fast,
            &s.refresh_kindle,
        ],
        sub: Some(refresh_sub),
        selected: Some(refresh_idx),
        mode: SegmentMode::Normal,
        on_select: state.on_select_refresh,
    });

    let (interval_opts, interval_sub, interval_sel, interval_mode) = match state.refresh_preset {
        RefreshPreset::HighQuality => (
            vec![s.full_refresh_every_page.as_str()],
            s.full_refresh_sub_hq.as_str(),
            None,
            SegmentMode::Fixed,
        ),
        RefreshPreset::Fast => (
            vec![
                s.full_refresh_off.as_str(),
                s.full_refresh_3.as_str(),
                s.full_refresh_6.as_str(),
                s.full_refresh_10.as_str(),
                s.full_refresh_20.as_str(),
            ],
            s.full_refresh_sub_fast.as_str(),
            None,
            SegmentMode::Disabled,
        ),
        RefreshPreset::Normal | RefreshPreset::KindleSwipe => (
            vec![
                s.full_refresh_off.as_str(),
                s.full_refresh_3.as_str(),
                s.full_refresh_6.as_str(),
                s.full_refresh_10.as_str(),
                s.full_refresh_20.as_str(),
            ],
            s.full_refresh_sub_normal.as_str(),
            Some(full_refresh_interval_to_index(state.full_refresh_every)),
            SegmentMode::Normal,
        ),
    };
    display_rows.push(SettingRow::Segmented {
        title: &s.full_refresh_interval,
        options: interval_opts,
        sub: Some(interval_sub),
        selected: interval_sel,
        mode: interval_mode,
        on_select: state.on_select_full_refresh,
    });
    display_rows.push(SettingRow::Switch {
        title: &s.nav_full_refresh,
        sub: Some(&s.nav_full_refresh_sub),
        on: state.nav_full_refresh,
        disabled: false,
        on_toggle: state.on_toggle_nav_full_refresh.clone(),
    });
    if state.is_scribe {
        display_rows.push(SettingRow::Switch {
            title: &s.rotate_180,
            sub: None,
            on: state.rotated_180,
            disabled: false,
            on_toggle: state.on_toggle_rotate_180.clone(),
        });
    }

    // 2. Reading & Interaction
    let mut reading_rows = Vec::new();
    if state.use_tap_zones {
        reading_rows.push(SettingRow::Value {
            title: &s.tap_zones,
            sub: None,
            value: state.tap_zone_label.clone(),
            kind: ValueKind::Open(state.on_open_tap_zones.clone()),
        });
    }
    reading_rows.push(SettingRow::Switch {
        title: &s.tap_cover_open_reader,
        sub: Some(&s.tap_cover_open_reader_sub),
        on: state.tap_cover_open_reader,
        disabled: false,
        on_toggle: state.on_toggle_tap_cover_open_reader.clone(),
    });
    match state.kind {
        AppKind::Text => {
            if let Some((font_val, on_open)) = &state.font_dir_summary {
                reading_rows.push(SettingRow::Value {
                    title: &s.font_dir,
                    sub: None,
                    value: font_val.clone(),
                    kind: ValueKind::Open(on_open.clone()),
                });
            }
        }
        AppKind::Comic => {
            reading_rows.push(SettingRow::Switch {
                title: &s.comic_smart_crop,
                sub: Some(&s.comic_smart_crop_sub),
                on: state.comic_smart_crop,
                disabled: false,
                on_toggle: state.on_toggle_comic_smart_crop.clone(),
            });
            reading_rows.push(SettingRow::Switch {
                title: &s.comic_split_spread,
                sub: Some(&s.comic_split_spread_sub),
                on: state.comic_split_spread,
                disabled: state.comic_split_spread_disabled,
                on_toggle: state.on_toggle_comic_split_spread.clone(),
            });
        }
    }

    // 3. Power & Sleep
    let sleep_sub = match state.kind {
        AppKind::Text => s.sleep_cover_sub_text.as_str(),
        AppKind::Comic => s.sleep_cover_sub_comic.as_str(),
    };
    let power_rows = vec![
        SettingRow::Switch {
            title: &s.sleep_cover,
            sub: Some(sleep_sub),
            on: state.sleep_cover,
            disabled: false,
            on_toggle: state.on_toggle_sleep_cover.clone(),
        },
        SettingRow::Switch {
            title: &s.keep_awake,
            sub: Some(&s.keep_awake_sub),
            on: state.keep_awake,
            disabled: false,
            on_toggle: state.on_toggle_keep_awake.clone(),
        },
    ];

    // 4. Local Files & Storage
    let import_title = match state.kind {
        AppKind::Text => s.import_books.as_str(),
        AppKind::Comic => s.import_comics.as_str(),
    };
    let cache_row = match state.cache_size_label {
        Some(size) if !size.is_empty() => SettingRow::Value {
            title: &s.clear_cache,
            sub: None,
            value: s.cache_used(size),
            kind: ValueKind::Danger(state.on_open_clear_cache.clone()),
        },
        _ => SettingRow::Value {
            title: &s.clear_cache,
            sub: None,
            value: s.cache_empty.clone(),
            kind: ValueKind::ReadOnly,
        },
    };
    let storage_rows = vec![
        SettingRow::Value {
            title: import_title,
            sub: Some(&s.import_sub),
            value: state.local_import_summary.clone(),
            kind: ValueKind::RunNow(state.on_import_local.clone()),
        },
        cache_row,
    ];

    // 5. About Device (always last)
    let about_rows = vec![
        SettingRow::Value {
            title: &s.about_device,
            sub: None,
            value: state.device_label.clone(),
            kind: ValueKind::ReadOnly,
        },
        SettingRow::Value {
            title: &s.about_fonts,
            sub: None,
            value: state.shared_fonts_label.clone(),
            kind: ValueKind::ReadOnly,
        },
        SettingRow::Value {
            title: &s.about_version,
            sub: None,
            value: state.app_version.clone(),
            kind: ValueKind::ReadOnly,
        },
    ];

    vec![
        SettingsGroup {
            title: &s.group_display,
            summary: None,
            rows: display_rows,
        },
        SettingsGroup {
            title: &s.group_reading,
            summary: None,
            rows: reading_rows,
        },
        SettingsGroup {
            title: &s.group_power,
            summary: None,
            rows: power_rows,
        },
        SettingsGroup {
            title: &s.group_storage,
            summary: Some(s.group_storage_summary.clone()),
            rows: storage_rows,
        },
        SettingsGroup {
            title: &s.group_about,
            summary: Some(s.group_about_summary.clone()),
            rows: about_rows,
        },
    ]
}

/// Render a list of [`SettingRow`] items with `1px weak_line` separators and
/// horizontal padding `row_pad_x` (`28` KS1 right pane / `20` KPW6 level 2).
pub fn render_setting_rows<A: Clone>(
    ui: &mut Ui<'_, A>,
    rows: &[SettingRow<'_, A>],
    row_pad_x: u16,
) {
    let t = *ui.theme();
    ui.vstack(LayoutStyle::fill_width(), |ui| {
        for (idx, row) in rows.iter().enumerate() {
            if idx > 0 {
                ui.panel(
                    LayoutStyle::fill_width()
                        .with_padding(Edges::vh(0, row_pad_x))
                        .with_height(Size::Fixed(t.rule_width)),
                    BoxStyle::solid(t.palette.paper),
                    |ui| {
                        ui.panel(
                            LayoutStyle::fill(),
                            BoxStyle::solid(t.palette.weak_line),
                            |_| {},
                        );
                    },
                );
            }

            match row {
                SettingRow::Switch {
                    title,
                    sub,
                    on,
                    disabled,
                    on_toggle,
                } => {
                    ui.panel(
                        LayoutStyle::fill_width().with_padding(Edges::vh(
                            0,
                            row_pad_x.saturating_sub(t.inverted_text_inset),
                        )),
                        BoxStyle::solid(t.palette.paper),
                        |ui| {
                            switch_row(
                                ui,
                                title,
                                *sub,
                                *on,
                                !*disabled,
                                (!*disabled).then(|| on_toggle.clone()),
                            );
                        },
                    );
                }
                SettingRow::Value {
                    title,
                    sub,
                    value,
                    kind,
                } => {
                    let has_sub = sub.is_some_and(|s| !s.is_empty());
                    let row_h = if has_sub {
                        t.row_two_line_height
                    } else {
                        t.row_height
                    }
                    .max(t.touch);
                    let (val_color, show_chevron, action) = match kind {
                        ValueKind::ReadOnly => (t.palette.ink, false, None),
                        ValueKind::RunNow(a) => (t.palette.secondary, false, Some(a.clone())),
                        ValueKind::Open(a) | ValueKind::Danger(a) => {
                            (t.palette.secondary, true, Some(a.clone()))
                        }
                    };

                    let node = ui.panel(
                        LayoutStyle::fill_width()
                            .with_height(Size::Fixed(row_h))
                            .with_padding(Edges::vh(0, row_pad_x)),
                        BoxStyle::solid(t.palette.paper),
                        |ui| {
                            ui.hstack(
                                LayoutStyle::fill()
                                    .with_align(Align::Center)
                                    .with_justify(Justify::SpaceBetween)
                                    .with_gap(t.gap_md),
                                |ui| {
                                    ui.vstack(
                                        LayoutStyle::fill_width()
                                            .with_justify(Justify::Center)
                                            .with_gap(2),
                                        |ui| {
                                            ui.text(
                                                title,
                                                TextStyle::new(t.body_size, t.palette.ink)
                                                    .with_max_lines(1),
                                            );
                                            if let Some(sub_txt) = sub
                                                && !sub_txt.is_empty()
                                            {
                                                ui.text(
                                                    sub_txt,
                                                    TextStyle::new(t.meta_size, t.palette.muted)
                                                        .with_max_lines(1),
                                                );
                                            }
                                        },
                                    );
                                    ui.hstack(
                                        LayoutStyle::default()
                                            .with_align(Align::Center)
                                            .with_gap(6),
                                        |ui| {
                                            if !value.is_empty() {
                                                ui.text(
                                                    value,
                                                    TextStyle::new(t.caption_size, val_color)
                                                        .with_align(TextAlign::Right)
                                                        .with_max_lines(1),
                                                );
                                            }
                                            if show_chevron {
                                                ui.icon(
                                                    IconId::Next,
                                                    t.icon_size,
                                                    t.palette.secondary,
                                                    false,
                                                );
                                            }
                                        },
                                    );
                                },
                            );
                        },
                    );
                    if let Some(act) = action {
                        ui.on_touch(node, act, PressStyle::InvertBinary);
                    }
                }
                SettingRow::Slider {
                    title,
                    level,
                    enabled,
                    on_change,
                } => {
                    ui.panel(
                        LayoutStyle::fill_width()
                            .with_height(Size::Fixed(t.row_two_line_height.max(t.touch)))
                            .with_padding(Edges::vh(0, row_pad_x)),
                        BoxStyle::solid(t.palette.paper),
                        |ui| {
                            ui.hstack(
                                LayoutStyle::fill()
                                    .with_align(Align::Center)
                                    .with_gap(t.gap_md),
                                |ui| {
                                    ui.panel(
                                        LayoutStyle::fixed(
                                            if t.scribe { 64 } else { 52 },
                                            t.touch,
                                        )
                                        .with_align(Align::Start)
                                        .with_justify(Justify::Center),
                                        BoxStyle::default(),
                                        |ui| {
                                            ui.text(
                                                title,
                                                TextStyle::new(
                                                    t.body_size,
                                                    if *enabled {
                                                        t.palette.ink
                                                    } else {
                                                        t.palette.disabled
                                                    },
                                                )
                                                .with_max_lines(1),
                                            );
                                        },
                                    );
                                    cell_slider(ui, *level, *enabled, *on_change);
                                },
                            );
                        },
                    );
                }
                SettingRow::Segmented {
                    title,
                    options,
                    sub,
                    selected,
                    mode,
                    on_select,
                } => {
                    let row_h = (t.row_two_line_height + 4).max(t.touch + 16);
                    let interactive = *mode == SegmentMode::Normal;
                    let title_fg = if interactive {
                        t.palette.ink
                    } else {
                        t.palette.disabled
                    };
                    let seg_items: Vec<(&str, Option<A>)> = options
                        .iter()
                        .enumerate()
                        .map(|(i, &lbl)| (lbl, interactive.then(|| on_select(i))))
                        .collect();

                    ui.panel(
                        LayoutStyle::fill_width()
                            .with_height(Size::Fixed(row_h))
                            .with_padding(Edges::vh(0, row_pad_x)),
                        BoxStyle::solid(t.palette.paper),
                        |ui| {
                            ui.hstack(
                                LayoutStyle::fill()
                                    .with_align(Align::Center)
                                    .with_justify(Justify::SpaceBetween)
                                    .with_gap(t.gap_md),
                                |ui| {
                                    ui.vstack(
                                        LayoutStyle::fill_width()
                                            .with_justify(Justify::Center)
                                            .with_gap(2),
                                        |ui| {
                                            ui.text(
                                                title,
                                                TextStyle::new(t.body_size, title_fg)
                                                    .with_max_lines(1),
                                            );
                                            if let Some(sub_txt) = sub
                                                && !sub_txt.is_empty()
                                            {
                                                ui.text(
                                                    sub_txt,
                                                    TextStyle::new(t.meta_size, t.palette.muted)
                                                        .with_max_lines(1),
                                                );
                                            }
                                        },
                                    );
                                    segmented_control_with_mode(
                                        ui,
                                        &seg_items,
                                        *selected,
                                        *mode,
                                        Some(t.segmented_settings_width),
                                    );
                                },
                            );
                        },
                    );
                }
            }
        }
    });
}

/// Complete declarative data model for [`render_settings_page`]
/// (`KS1-P2-Settings` / `KPW6-P2-Settings`).
pub struct SettingsPageModel<'a, A> {
    pub status: &'a SystemStatusSnapshot,
    pub nav_tabs: &'a [ShellNavTab<'a, A>],
    pub settings_nav_idx: usize,
    /// Ordered groups: App groups first, followed by the 5 Kit shared groups.
    pub groups: &'a [SettingsGroup<'a, A>],
    /// KS1: currently active left-pane group (`0..groups.len()`).
    /// KPW6: `None` = Level 1 group list, `Some(idx)` = Level 2 group page.
    pub active_group: Option<usize>,
    pub on_select_group: fn(usize) -> A,
    /// KPW6 Level 2 back button returning to Level 1 group list.
    pub on_back_to_index: A,
    /// Header right `power` icon action (opens exit confirmation dialog).
    pub on_request_exit: A,
    pub toast_msg: Option<&'a str>,
}

/// Render the canonical Kindle Suite Settings page:
/// - **KS1**: Two panes (left `300px` index + `1px ink` divider + right `629px`
///   group rows).
/// - **KPW6**: Two levels (Level 1 group list -> Level 2 single group, bottom
///   nav persistent on both).
pub fn render_settings_page<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &SettingsPageModel<'_, A>,
    strings: &ShellStrings,
) {
    let t = *ui.theme();
    let skip_summary = [
        strings.settings.warmth.as_str(),
        strings.settings.full_refresh_interval.as_str(),
    ];

    if t.scribe {
        // KS1: Two-pane settings layout.
        let selected_idx = model
            .active_group
            .unwrap_or(0)
            .min(model.groups.len().saturating_sub(1));
        let header = ShellHeader {
            title: &strings.settings.title,
            left: None,
            right: vec![HeaderAction::Icon {
                icon: IconId::Power,
                active: false,
                inverted: false,
                action: model.on_request_exit.clone(),
            }],
        };

        render_shell_frame(
            ui,
            Some(model.status),
            Some(header),
            Some((model.nav_tabs, model.settings_nav_idx)),
            model.toast_msg,
            |ui| {
                ui.hstack(LayoutStyle::fill(), |ui| {
                    // Left pane: 300px group index (`72px` rows, selected inverted).
                    ui.panel(
                        LayoutStyle::default()
                            .with_width(Size::Fixed(300))
                            .with_height(Size::Flex(1)),
                        BoxStyle::solid(t.palette.paper),
                        |ui| {
                            ui.vstack(LayoutStyle::fill(), |ui| {
                                for (idx, group) in model.groups.iter().enumerate() {
                                    if idx > 0 {
                                        ui.panel(
                                            LayoutStyle::fill_width()
                                                .with_height(Size::Fixed(t.rule_width)),
                                            BoxStyle::solid(t.palette.weak_line),
                                            |_| {},
                                        );
                                    }
                                    let selected = idx == selected_idx;
                                    let (bg, fg, sub_fg) = if selected {
                                        (
                                            t.palette.accent_bg,
                                            t.palette.accent_fg,
                                            t.palette.accent_fg,
                                        )
                                    } else {
                                        (t.palette.paper, t.palette.ink, t.palette.muted)
                                    };
                                    let summary = group.resolved_summary(&skip_summary);
                                    let row = ui.panel(
                                        LayoutStyle::fill_width()
                                            .with_height(Size::Fixed(72))
                                            .with_padding(Edges::vh(0, 20)),
                                        BoxStyle::solid(bg)
                                            .with_surface_class(SurfaceClass::Binary),
                                        |ui| {
                                            ui.vstack(
                                                LayoutStyle::fill()
                                                    .with_justify(Justify::Center)
                                                    .with_gap(2),
                                                |ui| {
                                                    ui.text(
                                                        group.title,
                                                        TextStyle::new(t.body_size, fg)
                                                            .with_bold(selected)
                                                            .with_max_lines(1),
                                                    );
                                                    if !summary.is_empty() {
                                                        ui.text(
                                                            &summary,
                                                            TextStyle::new(t.meta_size, sub_fg)
                                                                .with_max_lines(1),
                                                        );
                                                    }
                                                },
                                            );
                                        },
                                    );
                                    ui.on_touch(
                                        row,
                                        (model.on_select_group)(idx),
                                        PressStyle::InvertBinary,
                                    );
                                }
                            });
                        },
                    );

                    // 1px `ink` vertical divider.
                    ui.panel(
                        LayoutStyle::default()
                            .with_width(Size::Fixed(t.rule_width))
                            .with_height(Size::Flex(1)),
                        BoxStyle::solid(t.palette.ink),
                        |_| {},
                    );

                    // Right pane: whole selected group (`28px` row padding).
                    ui.panel(
                        LayoutStyle::fill(),
                        BoxStyle::solid(t.palette.paper),
                        |ui| {
                            if let Some(group) = model.groups.get(selected_idx) {
                                render_setting_rows(ui, &group.rows, 28);
                            }
                        },
                    );
                });
            },
        );
    } else if let Some(group_idx) = model.active_group.filter(|&i| i < model.groups.len()) {
        // KPW6 Level 2: single group page (`← 组名`, no power icon, persistent bottom nav).
        let group = &model.groups[group_idx];
        let header = ShellHeader {
            title: group.title,
            left: Some((IconId::Back, model.on_back_to_index.clone())),
            right: Vec::new(),
        };
        render_shell_frame(
            ui,
            Some(model.status),
            Some(header),
            Some((model.nav_tabs, model.settings_nav_idx)),
            model.toast_msg,
            |ui| {
                render_setting_rows(ui, &group.rows, t.margin);
            },
        );
    } else {
        // KPW6 Level 1: group index (`64px` rows + `›`, `power` in header).
        let header = ShellHeader {
            title: &strings.settings.title,
            left: None,
            right: vec![HeaderAction::Icon {
                icon: IconId::Power,
                active: false,
                inverted: false,
                action: model.on_request_exit.clone(),
            }],
        };
        render_shell_frame(
            ui,
            Some(model.status),
            Some(header),
            Some((model.nav_tabs, model.settings_nav_idx)),
            model.toast_msg,
            |ui| {
                ui.vstack(LayoutStyle::fill(), |ui| {
                    for (idx, group) in model.groups.iter().enumerate() {
                        if idx > 0 {
                            ui.panel(
                                LayoutStyle::fill_width()
                                    .with_padding(Edges::vh(0, t.margin))
                                    .with_height(Size::Fixed(t.rule_width)),
                                BoxStyle::solid(t.palette.paper),
                                |ui| {
                                    ui.panel(
                                        LayoutStyle::fill(),
                                        BoxStyle::solid(t.palette.weak_line),
                                        |_| {},
                                    );
                                },
                            );
                        }
                        let summary = group.resolved_summary(&skip_summary);
                        let row = ui.panel(
                            LayoutStyle::fill_width()
                                .with_height(Size::Fixed(64))
                                .with_padding(Edges::vh(0, t.margin)),
                            BoxStyle::solid(t.palette.paper),
                            |ui| {
                                ui.hstack(
                                    LayoutStyle::fill()
                                        .with_align(Align::Center)
                                        .with_justify(Justify::SpaceBetween)
                                        .with_gap(t.gap_sm),
                                    |ui| {
                                        ui.vstack(
                                            LayoutStyle::fill_width()
                                                .with_justify(Justify::Center)
                                                .with_gap(2),
                                            |ui| {
                                                ui.text(
                                                    group.title,
                                                    TextStyle::new(t.body_size, t.palette.ink)
                                                        .with_max_lines(1),
                                                );
                                                if !summary.is_empty() {
                                                    ui.text(
                                                        &summary,
                                                        TextStyle::new(
                                                            t.meta_size,
                                                            t.palette.muted,
                                                        )
                                                        .with_max_lines(1),
                                                    );
                                                }
                                            },
                                        );
                                        ui.icon(
                                            IconId::Next,
                                            t.icon_size,
                                            t.palette.secondary,
                                            false,
                                        );
                                    },
                                );
                            },
                        );
                        ui.on_touch(
                            row,
                            (model.on_select_group)(idx),
                            PressStyle::InvertBinary,
                        );
                    }
                });
            },
        );
    }
}

/// Render the centered 5-preset tap-zone selection modal (`S-*-F11-Zones`) with
/// monochrome mini-diagrams, inverted selection (P14), legend, and Done button.
pub fn render_tap_zone_dialog<A: Clone>(
    ui: &mut Ui<'_, A>,
    selected: TapZonePreset,
    on_select: fn(TapZonePreset) -> A,
    on_done: A,
    strings: &ShellStrings,
) {
    let t = *ui.theme();
    let tz = &strings.tap_zone;
    let presets = [
        (
            TapZonePreset::StandardThreeZone,
            tz.std_three.as_str(),
            tz.std_three_desc.as_str(),
        ),
        (
            TapZonePreset::AsymmetricRightHanded,
            tz.right_asym.as_str(),
            tz.right_asym_desc.as_str(),
        ),
        (
            TapZonePreset::FullScreenAdvance,
            tz.full_next.as_str(),
            tz.full_next_desc.as_str(),
        ),
        (
            TapZonePreset::LShaped,
            tz.l_shaped.as_str(),
            tz.l_shaped_desc.as_str(),
        ),
        (
            TapZonePreset::SwipeOnly,
            tz.swipe_only.as_str(),
            tz.swipe_only_desc.as_str(),
        ),
    ];

    let ring = t.dialog_paper_ring;
    let total_w = t.dialog_width.saturating_add(ring * 2);

    modal_backdrop(ui, Some(on_done.clone()), |ui| {
        ui.panel(
            LayoutStyle::default()
                .with_width(Size::Fixed(total_w))
                .with_padding(Edges::all(ring)),
            BoxStyle::solid(t.palette.paper),
            |ui| {
                ui.panel(
                    LayoutStyle::fill_width()
                        .with_padding(Edges::all(t.gap_md * 2))
                        .with_gap(t.gap_md),
                    BoxStyle::bordered(
                        Some(t.palette.paper),
                        t.palette.accent_bg,
                        t.popup_border,
                    ),
                    |ui| {
                        ui.text(
                            &tz.title,
                            TextStyle::new(t.heading_size, t.palette.ink)
                                .with_bold(true)
                                .with_max_lines(1),
                        );

                        ui.vstack(LayoutStyle::fill_width(), |ui| {
                            for (idx, (preset, name, desc)) in presets.iter().enumerate() {
                                if idx > 0 {
                                    ui.panel(
                                        LayoutStyle::fill_width()
                                            .with_height(Size::Fixed(t.rule_width)),
                                        BoxStyle::solid(t.palette.weak_line),
                                        |_| {},
                                    );
                                }
                                let is_sel = *preset == selected;
                                let (bg, fg, sub_fg) = if is_sel {
                                    (
                                        t.palette.accent_bg,
                                        t.palette.accent_fg,
                                        t.palette.accent_fg,
                                    )
                                } else {
                                    (t.palette.paper, t.palette.ink, t.palette.muted)
                                };
                                let row = ui.panel(
                                    LayoutStyle::fill_width()
                                        .with_height(Size::Fixed(t.row_two_line_height))
                                        .with_padding(Edges::vh(0, t.inverted_text_inset)),
                                    BoxStyle::solid(bg).with_surface_class(SurfaceClass::Binary),
                                    |ui| {
                                        ui.hstack(
                                            LayoutStyle::fill()
                                                .with_align(Align::Center)
                                                .with_gap(t.gap_md),
                                            |ui| {
                                                render_tap_zone_mini_diagram(ui, *preset, is_sel);
                                                ui.vstack(
                                                    LayoutStyle::fill_width()
                                                        .with_justify(Justify::Center)
                                                        .with_gap(2),
                                                    |ui| {
                                                        ui.text(
                                                            name,
                                                            TextStyle::new(t.body_size, fg)
                                                                .with_bold(is_sel)
                                                                .with_max_lines(1),
                                                        );
                                                        ui.text(
                                                            desc,
                                                            TextStyle::new(t.meta_size, sub_fg)
                                                                .with_max_lines(1),
                                                        );
                                                    },
                                                );
                                            },
                                        );
                                    },
                                );
                                ui.on_touch(row, on_select(*preset), PressStyle::InvertBinary);
                            }
                        });

                        // Legend row (`■ 上一页  □ 下一页  ⬚ 菜单`) + Done button.
                        ui.hstack(
                            LayoutStyle::fill_width()
                                .with_align(Align::Center)
                                .with_justify(Justify::SpaceBetween)
                                .with_gap(t.gap_sm),
                            |ui| {
                                ui.hstack(
                                    LayoutStyle::default()
                                        .with_align(Align::Center)
                                        .with_gap(t.gap_md),
                                    |ui| {
                                        legend_swatch(ui, t.palette.ink, false, &tz.legend_prev);
                                        legend_swatch(ui, t.palette.paper, false, &tz.legend_next);
                                        legend_swatch(ui, t.palette.paper, true, &tz.legend_menu);
                                    },
                                );
                                action_button(
                                    ui,
                                    &strings.common.done,
                                    None,
                                    true,
                                    true,
                                    Some(on_done.clone()),
                                );
                            },
                        );
                    },
                );
            },
        );
    });
}

fn legend_swatch<A>(ui: &mut Ui<'_, A>, fill: kindle_eink_ui::Gray, dashed: bool, label: &str) {
    let t = *ui.theme();
    ui.hstack(
        LayoutStyle::default()
            .with_align(Align::Center)
            .with_gap(6),
        |ui| {
            let box_style = if dashed {
                BoxStyle::dashed(Some(fill), t.palette.ink, 1).with_dash(3, 2)
            } else {
                BoxStyle::bordered(Some(fill), t.palette.ink, 1)
            };
            ui.panel(LayoutStyle::fixed(14, 14), box_style, |_| {});
            ui.text(
                label,
                TextStyle::new(t.meta_size, t.palette.secondary).with_max_lines(1),
            );
        },
    );
}

fn render_tap_zone_mini_diagram<A>(ui: &mut Ui<'_, A>, preset: TapZonePreset, inverted: bool) {
    let t = *ui.theme();
    // Always preserve legend polarity (`■ prev`, `□ next`, `⬚ menu`) even inside
    // an inverted selected row by framing the diagram with a crisp paper halo.
    let (prev_fill, next_fill, border) = (t.palette.ink, t.palette.paper, t.palette.ink);
    let draw_inner = |ui: &mut Ui<'_, A>| {
        ui.panel(
            LayoutStyle::fixed(36, 48),
            BoxStyle::bordered(Some(next_fill), border, 1),
            |ui| match preset {
                TapZonePreset::StandardThreeZone => {
                    ui.hstack(LayoutStyle::fill(), |ui| {
                        ui.panel(
                            LayoutStyle::default()
                                .with_width(Size::Fixed(10))
                                .with_height(Size::Flex(1)),
                            BoxStyle::solid(prev_fill),
                            |_| {},
                        );
                        ui.panel(
                            LayoutStyle::default()
                                .with_width(Size::Fixed(14))
                                .with_height(Size::Flex(1)),
                            BoxStyle::dashed(Some(next_fill), border, 1).with_dash(3, 2),
                            |_| {},
                        );
                        ui.spacer(Size::Flex(1), Size::Flex(1));
                    });
                }
                TapZonePreset::AsymmetricRightHanded => {
                    ui.hstack(LayoutStyle::fill(), |ui| {
                        ui.panel(
                            LayoutStyle::default()
                                .with_width(Size::Fixed(8))
                                .with_height(Size::Flex(1)),
                            BoxStyle::solid(prev_fill),
                            |_| {},
                        );
                        ui.vstack(
                            LayoutStyle::fill()
                                .with_align(Align::Center)
                                .with_justify(Justify::Center),
                            |ui| {
                                ui.panel(
                                    LayoutStyle::fixed(14, 22),
                                    BoxStyle::dashed(Some(next_fill), border, 1).with_dash(3, 2),
                                    |_| {},
                                );
                            },
                        );
                    });
                }
                TapZonePreset::FullScreenAdvance => {
                    ui.vstack(LayoutStyle::fill().with_align(Align::Center), |ui| {
                        ui.panel(
                            LayoutStyle::fixed(18, 14),
                            BoxStyle::dashed(Some(next_fill), border, 1).with_dash(3, 2),
                            |_| {},
                        );
                    });
                }
                TapZonePreset::LShaped => {
                    ui.vstack(LayoutStyle::fill(), |ui| {
                        ui.hstack(
                            LayoutStyle::fill_width().with_height(Size::Fixed(30)),
                            |ui| {
                                ui.panel(
                                    LayoutStyle::default()
                                        .with_width(Size::Fixed(10))
                                        .with_height(Size::Flex(1)),
                                    BoxStyle::solid(prev_fill),
                                    |_| {},
                                );
                                ui.panel(
                                    LayoutStyle::default()
                                        .with_width(Size::Fixed(14))
                                        .with_height(Size::Flex(1)),
                                    BoxStyle::dashed(Some(next_fill), border, 1).with_dash(3, 2),
                                    |_| {},
                                );
                            },
                        );
                        ui.spacer(Size::Flex(1), Size::Flex(1));
                    });
                }
                TapZonePreset::SwipeOnly => {
                    ui.hstack(
                        LayoutStyle::fill()
                            .with_align(Align::Center)
                            .with_justify(Justify::Center),
                        |ui| {
                            ui.panel(
                                LayoutStyle::fixed(14, 44),
                                BoxStyle::dashed(Some(next_fill), border, 1).with_dash(3, 2),
                                |_| {},
                            );
                        },
                    );
                }
            },
        );
    };
    if inverted {
        ui.panel(
            LayoutStyle::fixed(40, 52)
                .with_align(Align::Center)
                .with_justify(Justify::Center),
            BoxStyle::solid(t.palette.paper),
            draw_inner,
        );
    } else {
        draw_inner(ui);
    }
}
