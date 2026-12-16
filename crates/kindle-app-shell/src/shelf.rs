//! Shared Bookshelf / Browse cover grid, compact list rows, and filter chip bar.

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::theme::ThemeMetrics;
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, GrayImageRef, Justify, LayoutStyle, PressStyle, Size, TextStyle,
};
use kindle_eink_ui::widgets::{ButtonVariant, action_button_styled, cover_card};

/// One book/comic card inside [`render_cover_grid`].
#[derive(Clone)]
pub struct ShelfCardItem<'a, A> {
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    pub meta: Option<&'a str>,
    pub cover: Option<GrayImageRef>,
    pub action: A,
}

/// One compact row inside [`render_shelf_list`].
#[derive(Clone)]
pub struct ShelfListItem<'a, A> {
    pub title: &'a str,
    pub subtitle: &'a str,
    pub badge: Option<&'a str>,
    pub action: A,
}

/// Canonical `(columns, rows_per_page)` for bookshelf/browse cover grids across
/// KS1 (`4x2`) and KPW6 (`3x2`) portrait and landscape (`4x1`).
pub const fn shelf_grid_dims(theme: &ThemeMetrics) -> (u16, usize) {
    if theme.landscape {
        (4, 1)
    } else if theme.scribe {
        (4, 2)
    } else {
        (3, 2)
    }
}

/// Render a responsive monochrome cover grid with uniform gaps.
pub fn render_cover_grid<A: Clone>(
    ui: &mut Ui<'_, A>,
    cols: u16,
    items: &[ShelfCardItem<'_, A>],
) {
    let t = *ui.theme();
    ui.grid_with_gaps(
        cols.max(1),
        t.gap_md,
        t.gap_md,
        LayoutStyle::fill(),
        |ui| {
            for item in items {
                cover_card(
                    ui,
                    item.title,
                    item.subtitle,
                    item.cover.clone(),
                    item.meta,
                    item.action.clone(),
                    None,
                );
            }
        },
    );
}

/// Render a vertical list of compact bookshelf/catalog rows with optional
/// right-aligned monochrome status badges.
pub fn render_shelf_list<A: Clone>(ui: &mut Ui<'_, A>, items: &[ShelfListItem<'_, A>]) {
    let t = *ui.theme();
    let row_h = (t.row_height + 16).max(t.touch);
    ui.vstack(LayoutStyle::fill().with_gap(t.gap_sm), |ui| {
        for item in items {
            let row = ui.panel(
                LayoutStyle::fill_width()
                    .with_height(Size::Fixed(row_h))
                    .with_padding(Edges::vh(t.gap_sm, t.gap_md)),
                BoxStyle::bordered(Some(t.palette.paper), t.palette.weak_line, t.rule_width),
                |ui| {
                    ui.hstack(
                        LayoutStyle::fill()
                            .with_align(Align::Center)
                            .with_justify(Justify::SpaceBetween)
                            .with_gap(t.gap_md),
                        |ui| {
                            ui.vstack(LayoutStyle::fill_width().with_gap(4), |ui| {
                                ui.text(
                                    item.title,
                                    TextStyle::new(t.body_size, t.palette.ink)
                                        .with_bold(true)
                                        .with_max_lines(1),
                                );
                                if !item.subtitle.is_empty() {
                                    ui.text(
                                        item.subtitle,
                                        TextStyle::new(t.meta_size, t.palette.muted)
                                            .with_max_lines(1),
                                    );
                                }
                            });

                            if let Some(badge) = item.badge
                                && !badge.is_empty()
                            {
                                ui.panel(
                                    LayoutStyle::default()
                                        .with_padding(Edges::vh(4, 10))
                                        .with_align(Align::Center)
                                        .with_justify(Justify::Center),
                                    BoxStyle::bordered(
                                        Some(t.palette.pale),
                                        t.palette.ink,
                                        t.rule_width,
                                    ),
                                    |ui| {
                                        ui.text(
                                            badge,
                                            TextStyle::new(t.meta_size, t.palette.ink)
                                                .with_bold(true)
                                                .with_max_lines(1),
                                        );
                                    },
                                );
                            }
                        },
                    );
                },
            );
            ui.on_touch(row, item.action.clone(), PressStyle::InvertBinary);
        }
    });
}

/// Render a bordered filter chip strip with an optional right-aligned sort/status
/// pill.
pub fn render_filter_chip_bar<A: Clone>(
    ui: &mut Ui<'_, A>,
    chips: &[(&str, bool, A)],
    trailing_status: Option<(&str, Option<A>)>,
) {
    let t = *ui.theme();
    ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.touch + t.gap_sm * 2))
            .with_padding(Edges::vh(t.gap_sm, t.margin)),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.weak_line, t.rule_width),
        |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween)
                    .with_gap(t.gap_sm),
                |ui| {
                    ui.hstack(
                        LayoutStyle::default()
                            .with_align(Align::Center)
                            .with_gap(t.gap_sm),
                        |ui| {
                            for (label, selected, action) in chips {
                                action_button_styled(
                                    ui,
                                    label,
                                    None,
                                    if *selected {
                                        ButtonVariant::Active
                                    } else {
                                        ButtonVariant::Secondary
                                    },
                                    true,
                                    None,
                                    Some(action.clone()),
                                );
                            }
                        },
                    );

                    if let Some((label, action)) = trailing_status {
                        let pill = ui.panel(
                            LayoutStyle::default()
                                .with_height(Size::Fixed(t.touch))
                                .with_padding(Edges::vh(0, t.gap_md))
                                .with_align(Align::Center)
                                .with_justify(Justify::Center),
                            BoxStyle::bordered(
                                Some(t.palette.pale),
                                t.palette.line,
                                t.rule_width,
                            ),
                            |ui| {
                                ui.text(
                                    label,
                                    TextStyle::new(t.caption_size, t.palette.ink).with_max_lines(1),
                                );
                            },
                        );
                        if let Some(act) = action {
                            ui.on_touch(pill, act, PressStyle::InvertBinary);
                        }
                    }
                },
            );
        },
    );
}
