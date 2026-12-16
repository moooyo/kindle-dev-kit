//! Shared Search page (`05-pages.md` §3: `KS1-I1-Search` / `KPW6-I1-Search`).
//!
//! - Header row contains `Back` + `text_input` (with reserved clear slot, A8).
//! - Idle state: `最近搜索` + `清空` text button + `keyword_tag`s; `热门搜索`
//!   tags below.
//! - Searching state: static dashed `waiting_indicator`.
//! - Results state:
//!   - Keyboard open: KS1 `7` rows / KPW6 `4` rows (pager omitted when
//!     keyboard is docked so no second bar stacks above keyboard, P13).
//!   - Keyboard closed: **KS1 `2 columns x 6` cover cards** / **KPW6 `8` rows**
//!     + borderless in-list `pager` + upward `jump_list`.
//! - Empty state: `empty_state_with_actions`.

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::text_input::{TextInputState, text_input};
use kindle_eink_ui::theme::ThemeMetrics;
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, GrayImageRef, ImageFit, Justify, LayoutStyle, PressStyle, Size,
    TextStyle,
};
use kindle_eink_ui::widgets::{
    JumpPageEntry, bar_button, jump_list, keyword_tag, modal_backdrop, pager, status_bar,
    waiting_indicator,
};
use kindle_hw::status::SystemStatusSnapshot;

use crate::chrome::{render_empty_block_with_actions, render_toast_overlay_at};
use crate::i18n::ShellStrings;

/// Canonical results-per-page budget (`05-pages.md` §3).
pub const fn search_results_per_page(theme: &ThemeMetrics, keyboard_open: bool) -> usize {
    if theme.scribe {
        if keyboard_open { 7 } else { 12 } // 2 cols x 6 cards when closed
    } else if keyboard_open {
        4
    } else {
        8
    }
}

/// Clamp a tag label to `max_chars` UTF-8 scalars with ellipsis.
pub fn clamp_chip_label(label: &str, max_chars: usize) -> String {
    let trimmed = label.trim();
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = trimmed.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

/// One search result item rendered as a compact list row (KPW6 / keyboard-open)
/// or cover card (KS1 2x6 grid when keyboard is closed).
#[derive(Clone)]
pub struct SearchResultItem<'a, A> {
    pub title: &'a str,
    pub author: &'a str,
    pub latest_chapter: Option<&'a str>,
    pub source_meta: Option<&'a str>,
    pub cover: Option<GrayImageRef>,
    pub on_tap: A,
}

/// Active body state of [`render_search_page`].
pub enum SearchBodyState<'a, A> {
    Idle {
        recent: &'a [(&'a str, A)],
        on_clear_recent: Option<A>,
        hot: &'a [(&'a str, A)],
    },
    Searching {
        detail: Option<&'a str>,
        on_cancel: Option<A>,
    },
    Results {
        items: &'a [SearchResultItem<'a, A>],
        current_page: usize,
        total_pages: usize,
        on_prev_page: Option<A>,
        on_next_page: Option<A>,
        jump_open: bool,
        on_toggle_jump: Option<A>,
        jump_entries: &'a [JumpPageEntry<'a, A>],
        jump_group_page: usize,
        on_jump_prev_group: Option<A>,
        on_jump_next_group: Option<A>,
    },
    Empty {
        query: &'a str,
        secondary_cta: Option<(&'a str, A)>,
        on_clear_query: A,
    },
}

/// Complete declarative data model for [`render_search_page`].
pub struct SearchPageModel<'a, A> {
    pub status: &'a SystemStatusSnapshot,
    pub on_back: A,
    pub input: &'a TextInputState,
    pub composition: Option<&'a str>,
    pub on_focus_input: A,
    pub on_clear_input: A,
    pub keyboard_open: bool,
    pub body: SearchBodyState<'a, A>,
    pub toast_msg: Option<&'a str>,
}

/// Render the shared Search page (`KS1-I1-Search` / `KPW6-I1-Search`), taking a
/// `render_keyboard` closure when `model.keyboard_open` is `true` so host apps
/// can wire their typed `ImeController<T>` without extra crate dependencies.
pub fn render_search_page<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &SearchPageModel<'_, A>,
    strings: &ShellStrings,
    render_keyboard: impl FnOnce(&mut Ui<'_, A>),
) {
    let t = *ui.theme();
    let obstacle_h = if model.keyboard_open {
        t.keyboard_height
    } else {
        0
    };

    ui.zstack(LayoutStyle::fill(), |ui| {
        ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
            status_bar(ui, model.status);

            // Header row: Back + Search text_input (with reserved clear slot).
            ui.vstack(
                LayoutStyle::fill_width().with_height(Size::Fixed(t.header_height)),
                |ui| {
                    ui.panel(
                        LayoutStyle::fill().with_padding(Edges::vh(0, t.margin)),
                        BoxStyle::solid(t.palette.paper),
                        |ui| {
                            ui.hstack(
                                LayoutStyle::fill()
                                    .with_align(Align::Center)
                                    .with_gap(t.gap_sm),
                                |ui| {
                                    kindle_eink_ui::widgets::icon_button(
                                        ui,
                                        IconId::Back,
                                        false,
                                        model.on_back.clone(),
                                    );
                                    text_input(
                                        ui,
                                        model.input,
                                        model.composition,
                                        Some(IconId::Search),
                                        model.on_focus_input.clone(),
                                        Some(model.on_clear_input.clone()),
                                    );
                                },
                            );
                        },
                    );
                    ui.panel(
                        LayoutStyle::fill_width().with_height(Size::Fixed(t.control_border)),
                        BoxStyle::solid(t.palette.ink),
                        |_| {},
                    );
                },
            );

            // Main body
            ui.vstack(
                LayoutStyle::fill()
                    .with_padding(Edges::vh(t.gap_md, t.margin))
                    .with_gap(t.gap_md),
                |ui| match &model.body {
                    SearchBodyState::Idle {
                        recent,
                        on_clear_recent,
                        hot,
                    } => {
                        if !recent.is_empty() {
                            ui.hstack(
                                LayoutStyle::fill_width()
                                    .with_align(Align::Center)
                                    .with_justify(Justify::SpaceBetween),
                                |ui| {
                                    ui.text(
                                        &strings.search.recent,
                                        TextStyle::new(t.heading_size, t.palette.ink)
                                            .with_bold(true),
                                    );
                                    if let Some(clear_act) = on_clear_recent {
                                        bar_button(
                                            ui,
                                            &strings.common.clear,
                                            None,
                                            false,
                                            clear_act.clone(),
                                        );
                                    }
                                },
                            );
                            render_tag_grid(ui, recent);
                        }
                        if !hot.is_empty() {
                            ui.text(
                                &strings.search.hot,
                                TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
                            );
                            render_tag_grid(ui, hot);
                        }
                    }
                    SearchBodyState::Searching { detail, on_cancel } => {
                        ui.vstack(
                            LayoutStyle::fill()
                                .with_align(Align::Center)
                                .with_justify(Justify::Center),
                            |ui| {
                                waiting_indicator(
                                    ui,
                                    &strings.search.searching,
                                    *detail,
                                    on_cancel
                                        .clone()
                                        .map(|a| (strings.common.cancel.as_str(), a)),
                                );
                            },
                        );
                    }
                    SearchBodyState::Results {
                        items,
                        current_page,
                        total_pages,
                        on_prev_page,
                        on_next_page,
                        jump_open,
                        on_toggle_jump,
                        ..
                    } => {
                        let limit = search_results_per_page(&t, model.keyboard_open);
                        let visible = &items[..items.len().min(limit)];

                        if t.scribe && !model.keyboard_open {
                            // KS1 keyboard-closed: 2 columns x 6 cover cards.
                            ui.grid_with_gaps(
                                2,
                                t.gap_md,
                                t.gap_md,
                                LayoutStyle::fill_width(),
                                |ui| {
                                    for item in visible {
                                        render_search_result_card(ui, item);
                                    }
                                },
                            );
                        } else {
                            // List rows (KPW6 or KS1 with keyboard docked).
                            ui.vstack(LayoutStyle::fill_width(), |ui| {
                                for (idx, item) in visible.iter().enumerate() {
                                    if idx > 0 {
                                        ui.panel(
                                            LayoutStyle::fill_width()
                                                .with_height(Size::Fixed(t.rule_width)),
                                            BoxStyle::solid(t.palette.weak_line),
                                            |_| {},
                                        );
                                    }
                                    render_search_result_row(ui, item);
                                }
                            });
                        }

                        // P13: never stack pager directly on top of docked keyboard.
                        if !model.keyboard_open {
                            pager(
                                ui,
                                *current_page,
                                *total_pages,
                                *jump_open,
                                on_prev_page.clone(),
                                on_toggle_jump.clone(),
                                on_next_page.clone(),
                            );
                        }
                    }
                    SearchBodyState::Empty {
                        query,
                        secondary_cta,
                        on_clear_query,
                    } => {
                        let title = strings.search.empty_title(query);
                        render_empty_block_with_actions(
                            ui,
                            IconId::Search,
                            &title,
                            Some(&strings.search.empty_desc),
                            Some((strings.search.clear_query.as_str(), on_clear_query.clone())),
                            secondary_cta.clone(),
                        );
                    }
                },
            );

            if model.keyboard_open {
                render_keyboard(ui);
            }
        });

        // Upward jump list when results pager jump is open.
        if let SearchBodyState::Results {
            current_page,
            jump_open: true,
            on_toggle_jump,
            jump_entries,
            jump_group_page,
            on_jump_prev_group,
            on_jump_next_group,
            ..
        } = &model.body
            && !model.keyboard_open
            && !jump_entries.is_empty()
        {
            let bottom_pad = t.touch + t.gap_md;
            modal_backdrop(ui, on_toggle_jump.clone(), |ui| {
                ui.vstack(
                    LayoutStyle::fill()
                        .with_padding(Edges::new(0, t.margin, bottom_pad, t.margin))
                        .with_align(Align::Center)
                        .with_justify(Justify::End),
                    |ui| {
                        jump_list(
                            ui,
                            jump_entries,
                            *current_page,
                            *jump_group_page,
                            on_jump_prev_group.clone(),
                            on_jump_next_group.clone(),
                            &strings.ui.list,
                        );
                    },
                );
            });
        }

        render_toast_overlay_at(ui, model.toast_msg, obstacle_h);
    });
}

fn render_tag_grid<A: Clone>(ui: &mut Ui<'_, A>, tags: &[(&str, A)]) {
    let t = *ui.theme();
    let cols = if t.scribe { 4 } else { 3 };
    ui.grid_with_gaps(
        cols,
        t.gap_sm,
        t.gap_sm,
        LayoutStyle::fill_width(),
        |ui| {
            for (label, act) in tags {
                keyword_tag(ui, label, act.clone());
            }
        },
    );
}

fn render_search_result_card<A: Clone>(ui: &mut Ui<'_, A>, item: &SearchResultItem<'_, A>) {
    let t = *ui.theme();
    let card = ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(132))
            .with_padding(Edges::all(t.gap_sm)),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.weak_line, t.rule_width),
        |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_gap(t.gap_md),
                |ui| {
                    // Even-pixel thumbnail (84x112, P8).
                    if let Some(img) = &item.cover {
                        ui.panel(
                            LayoutStyle::fixed(84, 112),
                            BoxStyle::bordered(None, t.palette.weak_line, t.rule_width),
                            |ui| {
                                ui.image(img.clone(), ImageFit::Cover, LayoutStyle::fill());
                            },
                        );
                    } else {
                        ui.panel(
                            LayoutStyle::fixed(84, 112)
                                .with_align(Align::Center)
                                .with_justify(Justify::Center),
                            BoxStyle::dashed(
                                Some(t.palette.paper),
                                t.palette.line,
                                t.rule_width,
                            ),
                            |ui| {
                                ui.icon(IconId::Book, t.icon_size, t.palette.muted, false);
                            },
                        );
                    }

                    ui.vstack(
                        LayoutStyle::fill()
                            .with_justify(Justify::Center)
                            .with_gap(4),
                        |ui| {
                            ui.text(
                                item.title,
                                TextStyle::new(t.body_size, t.palette.ink)
                                    .with_bold(true)
                                    .with_max_lines(1),
                            );
                            ui.text(
                                item.author,
                                TextStyle::new(t.meta_size, t.palette.secondary).with_max_lines(1),
                            );
                            if let Some(latest) = item.latest_chapter
                                && !latest.is_empty()
                            {
                                ui.text(
                                    latest,
                                    TextStyle::new(t.meta_size, t.palette.muted).with_max_lines(1),
                                );
                            }
                            if let Some(src) = item.source_meta
                                && !src.is_empty()
                            {
                                ui.text(
                                    src,
                                    TextStyle::new(t.meta_size, t.palette.muted).with_max_lines(1),
                                );
                            }
                        },
                    );
                },
            );
        },
    );
    ui.on_touch(card, item.on_tap.clone(), PressStyle::InvertBinary);
}

fn render_search_result_row<A: Clone>(ui: &mut Ui<'_, A>, item: &SearchResultItem<'_, A>) {
    let t = *ui.theme();
    let row = ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.row_two_line_height))
            .with_padding(Edges::vh(0, t.gap_sm)),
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
                                item.title,
                                TextStyle::new(t.body_size, t.palette.ink)
                                    .with_bold(true)
                                    .with_max_lines(1),
                            );
                            let sub = match item.latest_chapter {
                                Some(lat) if !lat.is_empty() => format!("{} · {}", item.author, lat),
                                _ => item.author.to_owned(),
                            };
                            ui.text(
                                &sub,
                                TextStyle::new(t.meta_size, t.palette.muted).with_max_lines(1),
                            );
                        },
                    );
                    if let Some(src) = item.source_meta
                        && !src.is_empty()
                    {
                        ui.text(
                            src,
                            TextStyle::new(t.meta_size, t.palette.secondary).with_max_lines(1),
                        );
                    }
                },
            );
        },
    );
    ui.on_touch(row, item.on_tap.clone(), PressStyle::InvertBinary);
}
