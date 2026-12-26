//! Kindle Suite Settings Kit (`03-components.md` §F, `04-app-framework.md`,
//! `05-pages.md` §2, 2026-12-25 handoff).
//!
//! - Strictly 4 declarative row types: `Switch`, `Value`, `Slider` (24-cell),
//!   and `Segmented` (`Normal` / `Disabled` / `Fixed`).
//! - Operable rows (`Switch`, `Value::{RunNow,Open,Danger}`, `Slider`,
//!   `Segmented`) are uniformly `72 / 60` high; only `Value::ReadOnly` without
//!   a sub-line uses `60 / 52`.
//! - **KS1 (`Expanded`)**: Two panes — left `300px` group index (`72px` rows,
//!   left pad `36` aligned to title, right pad `20`, selected inverted) + `1px
//!   ink` divider + right `629px` pane (left pad `28`, right pad `36` so right-
//!   side controls sit flush on the page margin).
//! - **KPW6 (`Compact`)**: Two levels — Level 1 group list (`64px` rows with
//!   summary + `›`), Level 2 single group (`← 组名`, optional header pager when
//!   a single group overflows vertically), bottom nav persistent on both levels.
//! - Centered `3 + 2` tile grid Tap-Zone dialog (`S-*-F11-Zones`, no legend).

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, Justify, LayoutStyle, PressStyle, Size, SurfaceClass, TextAlign,
    TextStyle,
};
use kindle_eink_ui::widgets::{
    HeaderAction, HeaderPager, SegmentMode, action_button, cell_slider_with_gap, modal_backdrop,
    segmented_control_with_mode, switch_row_with_padding,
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
    let reading_summary = match state.kind {
        AppKind::Text => {
            if let Some((font_val, on_open)) = &state.font_dir_summary {
                reading_rows.push(SettingRow::Value {
                    title: &s.font_dir,
                    sub: None,
                    value: font_val.clone(),
                    kind: ValueKind::Open(on_open.clone()),
                });
            }
            None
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
            Some(s.group_reading_comic_summary.clone())
        }
    };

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
            summary: reading_summary,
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

/// Render a list of [`SettingRow`] items with symmetric horizontal padding
/// (`row_pad_x`).
pub fn render_setting_rows<A: Clone>(
    ui: &mut Ui<'_, A>,
    rows: &[SettingRow<'_, A>],
    row_pad_x: u16,
) {
    render_setting_rows_with_padding(ui, rows, row_pad_x, row_pad_x);
}

/// Render a list of [`SettingRow`] items with explicit left/right padding
/// (`28 / 36` on KS1 right pane, `20 / 20` on KPW6 level 2) so right-side
/// controls sit flush on the page margin (`05-pages.md` §2).
pub fn render_setting_rows_with_padding<A: Clone>(
    ui: &mut Ui<'_, A>,
    rows: &[SettingRow<'_, A>],
    pad_left: u16,
    pad_right: u16,
) {
    let t = *ui.theme();
    let row_edges = Edges::new(0, pad_right, 0, pad_left);
    let operable_h = t.row_two_line_height.max(t.touch);

    ui.vstack(LayoutStyle::fill_width(), |ui| {
        for (idx, row) in rows.iter().enumerate() {
            if idx > 0 {
                ui.panel(
                    LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                    BoxStyle::solid(t.palette.weak_line),
                    |_| {},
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
                    switch_row_with_padding(
                        ui,
                        title,
                        *sub,
                        *on,
                        !*disabled,
                        pad_left,
                        pad_right,
                        (!*disabled).then(|| on_toggle.clone()),
                    );
                }
                SettingRow::Value {
                    title,
                    sub,
                    value,
                    kind,
                } => {
                    let has_sub = sub.is_some_and(|s| !s.is_empty());
                    // Operable rows (`RunNow`/`Open`/`Danger`) are uniformly `72 / 60`;
                    // only `ReadOnly` without sub-line uses `60 / 52` (`03 §F`).
                    let row_h = match kind {
                        ValueKind::ReadOnly if !has_sub => t.row_height,
                        _ => operable_h,
                    };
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
                            .with_padding(row_edges),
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
                                            ui.text_with_layout(
                                                title,
                                                TextStyle::new(t.body_size, t.palette.ink)
                                                    .with_max_lines(1),
                                                LayoutStyle::fill_width(),
                                            );
                                            if let Some(sub_txt) = sub
                                                && !sub_txt.is_empty()
                                            {
                                                ui.text_with_layout(
                                                    sub_txt,
                                                    TextStyle::new(t.meta_size, t.palette.muted)
                                                        .with_max_lines(1),
                                                    LayoutStyle::fill_width(),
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
                            .with_height(Size::Fixed(operable_h))
                            .with_padding(row_edges),
                        BoxStyle::solid(t.palette.paper),
                        |ui| {
                            ui.hstack(
                                LayoutStyle::fill()
                                    .with_align(Align::Center)
                                    .with_justify(Justify::SpaceBetween)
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
                                    cell_slider_with_gap(
                                        ui,
                                        *level,
                                        *enabled,
                                        t.cell_slider_gap_settings,
                                        *on_change,
                                    );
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
                    let row_h = operable_h;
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
                            .with_padding(row_edges),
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
        if !rows.is_empty() {
            ui.panel(
                LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                BoxStyle::solid(t.palette.weak_line),
                |_| {},
            );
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
/// - **KS1**: Two panes (left `300px` index with `36/20` padding + `1px ink`
///   divider + right `629px` group rows with `28/36` padding).
/// - **KPW6**: Two levels (Level 1 group list -> Level 2 single group, bottom
///   nav persistent on both).
pub fn render_settings_page<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &SettingsPageModel<'_, A>,
    strings: &ShellStrings,
) {
    render_settings_page_with_pager(ui, model, None, strings);
}

/// Variant of [`render_settings_page`] accepting an optional KPW6 Level-2
/// header pager when an individual settings group overflows a single screen
/// (`04-app-framework.md`).
pub fn render_settings_page_with_pager<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &SettingsPageModel<'_, A>,
    level2_pager: Option<HeaderPager<A>>,
    strings: &ShellStrings,
) {
    let t = *ui.theme();
    let skip_summary = [
        strings.settings.warmth.as_str(),
        strings.settings.full_refresh_interval.as_str(),
        strings.settings.tap_cover_open_reader.as_str(),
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
            pager: None,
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
                    // Left pane: 300px group index (`72px` rows, left pad `36`
                    // aligned with page title, right pad `20`, selected inverted).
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
                                            .with_padding(Edges::new(0, 20, 0, t.margin)),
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
                                if !model.groups.is_empty() {
                                    ui.panel(
                                        LayoutStyle::fill_width()
                                            .with_height(Size::Fixed(t.rule_width)),
                                        BoxStyle::solid(t.palette.weak_line),
                                        |_| {},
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

                    // Right pane: whole selected group (`28px` left, `36px` right).
                    ui.panel(
                        LayoutStyle::fill(),
                        BoxStyle::solid(t.palette.paper),
                        |ui| {
                            if let Some(group) = model.groups.get(selected_idx) {
                                render_setting_rows_with_padding(ui, &group.rows, 28, t.margin);
                            }
                        },
                    );
                });
            },
        );
    } else if let Some(group_idx) = model.active_group.filter(|&i| i < model.groups.len()) {
        // KPW6 Level 2: single group page (`← 组名`, optional header pager, persistent bottom nav).
        let group = &model.groups[group_idx];
        let header = ShellHeader {
            title: group.title,
            left: Some((IconId::Back, model.on_back_to_index.clone())),
            pager: level2_pager,
            right: Vec::new(),
        };
        render_shell_frame(
            ui,
            Some(model.status),
            Some(header),
            Some((model.nav_tabs, model.settings_nav_idx)),
            model.toast_msg,
            |ui| {
                render_setting_rows_with_padding(ui, &group.rows, t.margin, t.margin);
            },
        );
    } else {
        // KPW6 Level 1: group index (`64px` rows + `›`, `power` in header).
        let header = ShellHeader {
            title: &strings.settings.title,
            left: None,
            pager: None,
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
                                LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                                BoxStyle::solid(t.palette.weak_line),
                                |_| {},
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
                    if !model.groups.is_empty() {
                        ui.panel(
                            LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                            BoxStyle::solid(t.palette.weak_line),
                            |_| {},
                        );
                    }
                });
            },
        );
    }
}

/// Render the centered `3 + 2` grid tap-zone selection modal (`S-*-F11-Zones`,
/// 2026-12-25 handoff):
/// - 5 tiles in a 3-column grid (`161x202` KS1 / `180x188` KPW6), whole
///   selected tile inverted without resizing (P14/P15).
/// - Inner page diagram always keeps crisp white paper ground with direct zone
///   labels (`上` / `下` / `菜单` / `滑动`); no separate legend.
/// - Single description line of the currently selected preset + primary `完成`
///   button at bottom.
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

    let active_desc = presets
        .iter()
        .find(|(p, _, _)| *p == selected)
        .map(|(_, _, d)| *d)
        .unwrap_or(tz.std_three_desc.as_str());

    let (dialog_w, pad, grid_gap, tile_h, diag_w, diag_h) = if t.scribe {
        (560u16, 24u16, 12u16, 202u16, 120u16, 146u16)
    } else {
        (596u16, 16u16, 10u16, 188u16, 118u16, 134u16)
    };
    let ring = if t.scribe { t.dialog_paper_ring } else { 10 };
    let total_w = dialog_w.saturating_add(ring * 2);

    modal_backdrop(ui, Some(on_done.clone()), |ui| {
        ui.panel(
            LayoutStyle::default()
                .with_width(Size::Fixed(total_w))
                .with_padding(Edges::all(ring)),
            BoxStyle::solid(t.palette.paper),
            |ui| {
                ui.panel(
                    LayoutStyle::fill_width()
                        .with_padding(Edges::all(pad))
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

                        // 3 + 2 tile grid.
                        ui.grid_with_gaps(
                            3,
                            grid_gap,
                            grid_gap,
                            LayoutStyle::fill_width(),
                            |ui| {
                                for (preset, name, _) in presets {
                                    let is_sel = preset == selected;
                                    let (bg, fg, border) = if is_sel {
                                        (t.palette.accent_bg, t.palette.accent_fg, t.palette.accent_bg)
                                    } else {
                                        (t.palette.paper, t.palette.ink, t.palette.ink)
                                    };
                                    let tile = ui.panel(
                                        LayoutStyle::fill_width()
                                            .with_height(Size::Fixed(tile_h))
                                            .with_padding(Edges::vh(10, 8))
                                            .with_align(Align::Center)
                                            .with_justify(Justify::SpaceBetween),
                                        BoxStyle::bordered(Some(bg), border, t.control_border)
                                            .with_surface_class(SurfaceClass::Binary),
                                        |ui| {
                                            render_tap_zone_tile_diagram(
                                                ui,
                                                preset,
                                                diag_w,
                                                diag_h,
                                                is_sel,
                                                strings,
                                            );
                                            ui.text(
                                                name,
                                                TextStyle::new(t.caption_size, fg)
                                                    .with_bold(is_sel)
                                                    .with_align(TextAlign::Center)
                                                    .with_max_lines(1),
                                            );
                                        },
                                    );
                                    ui.on_touch(
                                        tile,
                                        on_select(preset),
                                        PressStyle::InvertBinary,
                                    );
                                }
                            },
                        );

                        // Full-width description line above right-aligned Done button (`S-*-F11-Zones`).
                        ui.vstack(LayoutStyle::fill_width().with_gap(t.gap_md), |ui| {
                            ui.text_with_layout(
                                active_desc,
                                TextStyle::new(t.caption_size, t.palette.secondary)
                                    .with_max_lines(2),
                                LayoutStyle::fill_width(),
                            );
                            ui.hstack(
                                LayoutStyle::fill_width().with_justify(Justify::End),
                                |ui| {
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
                        });
                    },
                );
            },
        );
    });
}

fn stack_vertical_if_narrow(label: &str) -> String {
    let mut chars = label.chars();
    let Some(a) = chars.next() else {
        return String::new();
    };
    let Some(b) = chars.next() else {
        return label.to_owned();
    };
    if chars.next().is_none() {
        format!("{a}\n{b}")
    } else {
        label.to_owned()
    }
}

fn zone_box<A>(
    ui: &mut Ui<'_, A>,
    layout: LayoutStyle,
    label: &str,
    dashed: bool,
    solid_dark: bool,
    stack_narrow: bool,
) {
    let t = *ui.theme();
    let (bg, fg, border_w) = if solid_dark {
        (t.palette.accent_bg, t.palette.accent_fg, 1u16)
    } else if dashed {
        (t.palette.paper, t.palette.ink, 2u16)
    } else {
        (t.palette.paper, t.palette.ink, 1u16)
    };
    let style = if dashed {
        BoxStyle::dashed(Some(bg), t.palette.ink, border_w).with_dash(4, 3)
    } else {
        BoxStyle::bordered(Some(bg), t.palette.ink, border_w)
    };
    let font_px = if t.scribe { 14 } else { 13 };
    let display = if stack_narrow {
        stack_vertical_if_narrow(label)
    } else {
        label.to_owned()
    };
    ui.panel(
        layout
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        style,
        |ui| {
            ui.text(
                &display,
                TextStyle::new(font_px, fg)
                    .with_bold(solid_dark)
                    .with_align(TextAlign::Center)
                    .with_max_lines(2),
            );
        },
    );
}

fn render_tap_zone_tile_diagram<A>(
    ui: &mut Ui<'_, A>,
    preset: TapZonePreset,
    w: u16,
    h: u16,
    tile_inverted: bool,
    strings: &ShellStrings,
) {
    let t = *ui.theme();
    let tz = &strings.tap_zone;
    let prev = tz.diag_prev.as_str();
    let next = tz.diag_next.as_str();
    let menu = tz.diag_menu.as_str();
    let swipe = tz.diag_swipe.as_str();

    // Inner diagram always sits on crisp white paper ground with a clean 2px
    // frame (paper halo on inverted selected tile so black `上` zone never
    // blends into the black tile background, `S-*-F11-Zones`).
    let outer_border = if tile_inverted {
        t.palette.paper
    } else {
        t.palette.ink
    };
    ui.panel(
        LayoutStyle::fixed(w, h),
        BoxStyle::bordered(Some(t.palette.paper), outer_border, 2),
        |ui| match preset {
            TapZonePreset::StandardThreeZone => {
                // Left 30% prev (solid dark), center 40% menu (dashed), right 30% next (white).
                let side_w = (w * 30) / 100;
                let mid_w = w.saturating_sub(side_w * 2);
                ui.hstack(LayoutStyle::fill(), |ui| {
                    zone_box(
                        ui,
                        LayoutStyle::default()
                            .with_width(Size::Fixed(side_w))
                            .with_height(Size::Flex(1)),
                        prev,
                        false,
                        true,
                        false,
                    );
                    zone_box(
                        ui,
                        LayoutStyle::default()
                            .with_width(Size::Fixed(mid_w))
                            .with_height(Size::Flex(1)),
                        menu,
                        true,
                        false,
                        true,
                    );
                    zone_box(ui, LayoutStyle::fill(), next, false, false, false);
                });
            }
            TapZonePreset::AsymmetricRightHanded => {
                // Left 24% prev (solid dark), right 76% next with centered portrait 3:5 menu box.
                let left_w = (w * 24) / 100;
                ui.hstack(LayoutStyle::fill(), |ui| {
                    zone_box(
                        ui,
                        LayoutStyle::default()
                            .with_width(Size::Fixed(left_w))
                            .with_height(Size::Flex(1)),
                        prev,
                        false,
                        true,
                        false,
                    );
                    ui.zstack(LayoutStyle::fill(), |ui| {
                        zone_box(ui, LayoutStyle::fill(), next, false, false, false);
                        ui.vstack(
                            LayoutStyle::fill()
                                .with_align(Align::Center)
                                .with_justify(Justify::Center),
                            |ui| {
                                zone_box(
                                    ui,
                                    LayoutStyle::fixed((w * 28) / 100, (h * 46) / 100),
                                    menu,
                                    true,
                                    false,
                                    true,
                                );
                            },
                        );
                    });
                });
            }
            TapZonePreset::FullScreenAdvance => {
                // Full screen next with top-center dashed menu box.
                ui.zstack(LayoutStyle::fill(), |ui| {
                    zone_box(ui, LayoutStyle::fill(), next, false, false, false);
                    ui.vstack(
                        LayoutStyle::fill()
                            .with_padding(Edges::new(4, 0, 0, 0))
                            .with_align(Align::Center)
                            .with_justify(Justify::Start),
                        |ui| {
                            zone_box(
                                ui,
                                LayoutStyle::fixed((w * 54) / 100, (h * 26) / 100),
                                menu,
                                true,
                                false,
                                false,
                            );
                        },
                    );
                });
            }
            TapZonePreset::LShaped => {
                // Top 62%: left prev (solid dark) + center menu (dashed) + right next; Bottom 38%: next.
                let top_h = (h * 62) / 100;
                let side_w = (w * 30) / 100;
                let mid_w = w.saturating_sub(side_w * 2);
                ui.vstack(LayoutStyle::fill(), |ui| {
                    ui.hstack(
                        LayoutStyle::fill_width().with_height(Size::Fixed(top_h)),
                        |ui| {
                            zone_box(
                                ui,
                                LayoutStyle::default()
                                    .with_width(Size::Fixed(side_w))
                                    .with_height(Size::Flex(1)),
                                prev,
                                false,
                                true,
                                false,
                            );
                            zone_box(
                                ui,
                                LayoutStyle::default()
                                    .with_width(Size::Fixed(mid_w))
                                    .with_height(Size::Flex(1)),
                                menu,
                                true,
                                false,
                                true,
                            );
                            zone_box(ui, LayoutStyle::fill(), next, false, false, false);
                        },
                    );
                    zone_box(ui, LayoutStyle::fill(), next, false, false, false);
                });
            }
            TapZonePreset::SwipeOnly => {
                // Left swipe + center dashed menu + right swipe (narrow columns stacked vertically).
                let side_w = (w * 30) / 100;
                let mid_w = w.saturating_sub(side_w * 2);
                ui.hstack(LayoutStyle::fill(), |ui| {
                    zone_box(
                        ui,
                        LayoutStyle::default()
                            .with_width(Size::Fixed(side_w))
                            .with_height(Size::Flex(1)),
                        swipe,
                        false,
                        false,
                        true,
                    );
                    zone_box(
                        ui,
                        LayoutStyle::default()
                            .with_width(Size::Fixed(mid_w))
                            .with_height(Size::Flex(1)),
                        menu,
                        true,
                        false,
                        true,
                    );
                    zone_box(ui, LayoutStyle::fill(), swipe, false, false, true);
                });
            }
        },
    );
}
