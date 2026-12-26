//! Shared In-Book Search page (`05-pages.md` §3b: `KS1-I8-BookSearch` /
//! `KPW6-I8-BookSearch`, `S-*-A8-BookResults`, 2026-12-25 handoff, L9).
//!
//! Entered exclusively from the Text Reader top bar (`Search` icon) and never
//! from the Comic Reader (`06-reader.md`).
//!
//! - Header row: `Back` + `text_input` (`搜索这本书`, `2px ink` border,
//!   reserved clear slot).
//! - Idle: recent in-book search terms + `清空` (no hot searches).
//! - Searching: static dashed `status_box` (`正在搜索这本书`, optional scan
//!   progress `已扫 M / T 章`, `取消`).
//! - Results: head row (`共 N 处 · 分布于 M 章` + inline `pager`) +
//!   `book_search_hit_row` (`12 x 88` KS1 / `8 x 84` KPW6; `7` / `4` with
//!   keyboard docked) + downward `jump_list_overlay`.
//! - Empty: text-only muted message (`本书没有找到「…」`).

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::text_input::{TextInputState, text_input};
use kindle_eink_ui::theme::ThemeMetrics;
use kindle_eink_ui::types::{Align, BoxStyle, Edges, Justify, LayoutStyle, Size, TextStyle};
use kindle_eink_ui::widgets::{
    BookSearchHitRowModel, JumpPageEntry, PagerModel, bar_button, book_search_hit_row,
    empty_state_text_only, icon_button, jump_list_overlay, pager, status_bar, waiting_indicator,
};
use kindle_hw::status::SystemStatusSnapshot;

use crate::chrome::render_toast_overlay_at;
use crate::i18n::ShellStrings;
use crate::search::render_tag_wrap;

/// Canonical hit rows per page for In-Book Search (`05-pages.md` §3b):
/// - KS1: `7` (keyboard open) / `12` (keyboard closed).
/// - KPW6: `4` (keyboard open) / `8` (keyboard closed).
pub const fn book_search_results_per_page(theme: &ThemeMetrics, keyboard_open: bool) -> usize {
    if theme.scribe {
        if keyboard_open { 7 } else { 12 }
    } else if keyboard_open {
        4
    } else {
        8
    }
}

/// Active body state of [`render_in_book_search_page`].
pub enum BookSearchBodyState<'a, A> {
    Idle {
        recent: &'a [(&'a str, A)],
        on_clear_recent: Option<A>,
    },
    Searching {
        /// Optional scan progress text (e.g. `"已扫 12 / 24 章"`).
        progress_detail: Option<&'a str>,
        on_cancel: Option<A>,
    },
    Results {
        /// Summary shown on the left of the head row (e.g. `"共 18 处 · 分布于 6 章"`).
        summary: &'a str,
        hits: &'a [BookSearchHitRowModel<'a, A>],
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
    },
}

/// Complete declarative data model for [`render_in_book_search_page`].
pub struct BookSearchPageModel<'a, A> {
    pub status: &'a SystemStatusSnapshot,
    pub on_back: A,
    pub input: &'a TextInputState,
    pub composition: Option<&'a str>,
    pub on_focus_input: A,
    pub on_clear_input: A,
    pub keyboard_open: bool,
    pub body: BookSearchBodyState<'a, A>,
    pub toast_msg: Option<&'a str>,
}

/// Render the shared In-Book Search page (`KS1-I8-BookSearch` /
/// `KPW6-I8-BookSearch` / `S-*-A8-BookResults`).
pub fn render_in_book_search_page<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &BookSearchPageModel<'_, A>,
    strings: &ShellStrings,
    render_keyboard: impl FnOnce(&mut Ui<'_, A>),
) {
    let t = *ui.theme();
    let obstacle_h = if model.keyboard_open {
        t.keyboard_height
    } else {
        0
    };
    let head_row_h = t.touch;

    ui.zstack(LayoutStyle::fill(), |ui| {
        ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
            status_bar(ui, model.status);

            // Header row: Back + Search text_input (`搜索这本书`).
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
                                    icon_button(ui, IconId::Back, false, model.on_back.clone());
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

            match &model.body {
                BookSearchBodyState::Idle {
                    recent,
                    on_clear_recent,
                } => {
                    ui.vstack(
                        LayoutStyle::fill()
                            .with_padding(Edges::vh(t.gap_md, t.margin))
                            .with_gap(t.gap_md),
                        |ui| {
                            if !recent.is_empty() {
                                ui.hstack(
                                    LayoutStyle::fill_width()
                                        .with_align(Align::Center)
                                        .with_justify(Justify::SpaceBetween),
                                    |ui| {
                                        ui.text(
                                            &strings.search.recent,
                                            TextStyle::new(t.caption_size, t.palette.secondary),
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
                                render_tag_wrap(ui, recent);
                            }
                        },
                    );
                }
                BookSearchBodyState::Searching {
                    progress_detail,
                    on_cancel,
                } => {
                    ui.vstack(
                        LayoutStyle::fill()
                            .with_padding(Edges::vh(t.gap_md, t.margin))
                            .with_align(Align::Center)
                            .with_justify(Justify::Center),
                        |ui| {
                            waiting_indicator(
                                ui,
                                &strings.search.searching_book,
                                *progress_detail,
                                on_cancel
                                    .clone()
                                    .map(|a| (strings.common.cancel.as_str(), a)),
                            );
                        },
                    );
                }
                BookSearchBodyState::Results {
                    summary,
                    hits,
                    current_page,
                    total_pages,
                    on_prev_page,
                    on_next_page,
                    jump_open,
                    on_toggle_jump,
                    ..
                } => {
                    let limit = book_search_results_per_page(&t, model.keyboard_open);
                    let visible = &hits[..hits.len().min(limit)];

                    ui.vstack(LayoutStyle::fill(), |ui| {
                        // Results head row: left summary + right inline pager.
                        ui.panel(
                            LayoutStyle::fill_width()
                                .with_height(Size::Fixed(head_row_h))
                                .with_padding(Edges::vh(0, t.margin)),
                            BoxStyle::solid(t.palette.paper),
                            |ui| {
                                ui.hstack(
                                    LayoutStyle::fill()
                                        .with_align(Align::Center)
                                        .with_justify(Justify::SpaceBetween)
                                        .with_gap(t.gap_sm),
                                    |ui| {
                                        ui.text_with_layout(
                                            summary,
                                            TextStyle::new(t.meta_size, t.palette.muted)
                                                .with_max_lines(1),
                                            LayoutStyle::fill_width(),
                                        );
                                        pager(
                                            ui,
                                            &PagerModel {
                                                current_page: *current_page,
                                                total_pages: *total_pages,
                                                jump_open: *jump_open,
                                                on_prev: on_prev_page.clone(),
                                                on_open_jump: on_toggle_jump.clone(),
                                                on_next: on_next_page.clone(),
                                            },
                                        );
                                    },
                                );
                            },
                        );
                        ui.panel(
                            LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                            BoxStyle::solid(t.palette.ink),
                            |_| {},
                        );

                        ui.vstack(LayoutStyle::fill(), |ui| {
                            for hit in visible {
                                book_search_hit_row(ui, hit);
                            }
                        });
                    });
                }
                BookSearchBodyState::Empty { query } => {
                    let title = strings.search.empty_title(query);
                    empty_state_text_only(ui, &title);
                }
            }

            if model.keyboard_open {
                render_keyboard(ui);
            }
        });

        // Downward jump list anchored right beneath the results head row.
        if let BookSearchBodyState::Results {
            current_page,
            jump_open: true,
            on_toggle_jump,
            jump_entries,
            jump_group_page,
            on_jump_prev_group,
            on_jump_next_group,
            ..
        } = &model.body
            && !jump_entries.is_empty()
        {
            let anchor_top = t.status_height + t.header_height + head_row_h;
            jump_list_overlay(
                ui,
                anchor_top,
                t.margin,
                jump_entries,
                *current_page,
                *jump_group_page,
                on_jump_prev_group.clone(),
                on_jump_next_group.clone(),
                on_toggle_jump.clone(),
                &strings.ui.list,
            );
        }

        render_toast_overlay_at(ui, model.toast_msg, obstacle_h);
    });
}
