//! Shared Global Search page (`05-pages.md` §3: `KS1-I1-Search` /
//! `KPW6-I1-Search`, `S-*-A1..A7`, 2026-12-25 handoff).
//!
//! - Header row contains `Back` + `text_input` (`2px ink` border, reserved
//!   clear slot, no char counter, A8).
//! - Idle state: `最近搜索` + `清空` text button + `keyword_tag`s; `热门搜索`
//!   tags below.
//! - Searching state: static dashed `status_box` (`Waiting`).
//! - Results state:
//!   - **Head row** (`t.touch` high) directly below the header: left = results
//!     summary (`共 N 本 · 来自 M 个源`), right = inline `pager` (`184 / 160`).
//!     No bottom pager (P13), so the head-row pager stays usable even when the
//!     keyboard is docked!
//!   - Keyboard open: KS1 `8 x 80` rows / KPW6 `5 x 72` rows.
//!   - Keyboard closed: **KS1 `2 columns x 6` borderless cover cards (`172px`
//!     high, `col_gap = 32`)** / **KPW6 `9 x 72` rows**.
//!   - Jump list opens **downward** from the head row, right-aligned to the
//!     pager.
//! - Empty state: text-only muted message (`empty_state_text_only`, no icon).

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::text_input::{TextInputState, text_input};
use kindle_eink_ui::theme::ThemeMetrics;
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, GrayImageRef, ImageFit, Justify, LayoutStyle, PressStyle, Size,
    TextAlign, TextStyle,
};
use kindle_eink_ui::widgets::{
    JumpPageEntry, PagerModel, bar_button, empty_state_text_only, icon_button, jump_list_overlay,
    keyword_tag, pager, status_bar, waiting_indicator,
};
use kindle_hw::status::SystemStatusSnapshot;

use crate::chrome::render_toast_overlay_at;
use crate::i18n::ShellStrings;

/// Canonical results-per-page budget (`05-pages.md` §3, 2026-12-25 handoff):
/// - KS1: `8` (keyboard open) / `12` (`2 x 6` cards, keyboard closed).
/// - KPW6: `5` (keyboard open) / `9` (keyboard closed).
pub const fn search_results_per_page(theme: &ThemeMetrics, keyboard_open: bool) -> usize {
    if theme.scribe {
        if keyboard_open { 8 } else { 12 }
    } else if keyboard_open {
        5
    } else {
        9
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
/// or cover card (KS1 `2 x 6` grid when keyboard is closed).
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
        /// Optional summary text on the left of the head row (e.g.
        /// `"共 18 本 · 来自 6 个源"`).
        summary: Option<&'a str>,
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

/// Render the shared Global Search page (`KS1-I1-Search` / `KPW6-I1-Search`).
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
    let head_row_h = t.touch;

    ui.zstack(LayoutStyle::fill(), |ui| {
        ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
            status_bar(ui, model.status);

            // Header row: Back + Search text_input (`2px ink` border, reserved clear slot).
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

            // Main body
            match &model.body {
                SearchBodyState::Idle {
                    recent,
                    on_clear_recent,
                    hot,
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
                            if !hot.is_empty() {
                                ui.text(
                                    &strings.search.hot,
                                    TextStyle::new(t.caption_size, t.palette.secondary),
                                );
                                render_tag_wrap(ui, hot);
                            }
                        },
                    );
                }
                SearchBodyState::Searching { detail, on_cancel } => {
                    ui.vstack(
                        LayoutStyle::fill()
                            .with_padding(Edges::vh(t.gap_md, t.margin))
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
                    summary,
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

                    ui.vstack(LayoutStyle::fill(), |ui| {
                        // Results head row: left summary + right inline pager (P13).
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
                                        if let Some(sum) = summary
                                            && !sum.is_empty()
                                        {
                                            ui.text_with_layout(
                                                sum,
                                                TextStyle::new(t.meta_size, t.palette.muted)
                                                    .with_max_lines(1),
                                                LayoutStyle::fill_width(),
                                            );
                                        } else {
                                            ui.spacer(Size::Flex(1), Size::Fixed(1));
                                        }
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

                        if t.scribe && !model.keyboard_open {
                            // KS1 keyboard-closed: 2 columns x 6 borderless cards (172px high).
                            ui.panel(
                                LayoutStyle::fill().with_padding(Edges::vh(0, t.margin)),
                                BoxStyle::solid(t.palette.paper),
                                |ui| {
                                    ui.grid_with_gaps(
                                        2,
                                        0,
                                        32,
                                        LayoutStyle::fill_width(),
                                        |ui| {
                                            for item in visible {
                                                render_search_result_card(ui, item);
                                            }
                                        },
                                    );
                                },
                            );
                        } else {
                            // List rows: KS1 keyboard-open (`8 x 80`) / KPW6 (`5` or `9 x 72`).
                            let row_h = if t.scribe { 80 } else { 72 };
                            ui.vstack(LayoutStyle::fill(), |ui| {
                                for (idx, item) in visible.iter().enumerate() {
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
                                    render_search_result_row(ui, item, row_h);
                                }
                            });
                        }
                    });
                }
                SearchBodyState::Empty { query } => {
                    let title = strings.search.empty_title(query);
                    empty_state_text_only(ui, &title);
                }
            }

            if model.keyboard_open {
                render_keyboard(ui);
            }
        });

        // Downward jump list anchored right beneath the results head row (`03 §C4`).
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

pub(crate) fn render_tag_wrap<A: Clone>(ui: &mut Ui<'_, A>, tags: &[(&str, A)]) {
    let t = *ui.theme();
    let max_row_w = (t.logical_width as u16).saturating_sub(t.margin * 2);
    let gap = t.gap_sm;
    let est_chip_w = |s: &str| -> u16 {
        let mut units = 0u32;
        for ch in s.chars() {
            units += if ch.is_ascii() { 6 } else { 10 };
        }
        let txt_px = (units * u32::from(t.caption_size)).div_ceil(10) as u16;
        txt_px.saturating_add(36).max(t.touch)
    };
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut cur_row: Vec<usize> = Vec::new();
    let mut used = 0u16;
    for (idx, (label, _)) in tags.iter().enumerate() {
        let w = est_chip_w(label);
        let needed = if cur_row.is_empty() { w } else { gap + w };
        if !cur_row.is_empty() && used.saturating_add(needed) > max_row_w {
            rows.push(std::mem::take(&mut cur_row));
            used = 0;
        }
        cur_row.push(idx);
        used = used.saturating_add(if used == 0 { w } else { gap + w });
    }
    if !cur_row.is_empty() {
        rows.push(cur_row);
    }

    ui.vstack(LayoutStyle::fill_width().with_gap(gap), |ui| {
        for row in rows {
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_align(Align::Center)
                    .with_gap(gap),
                |ui| {
                    for idx in row {
                        let (label, act) = &tags[idx];
                        keyword_tag(ui, label, act.clone());
                    }
                },
            );
        }
    });
}

fn render_source_tag<A>(ui: &mut Ui<'_, A>, src: &str) {
    let t = *ui.theme();
    let tag_h = if t.scribe { 32 } else { 28 };
    // Optical +6dp top bias compensates for CJK font 135% em-box descender
    // room so glyph ink sits symmetrically centered inside the 32/28dp frame.
    ui.panel(
        LayoutStyle::default()
            .with_height(Size::Fixed(tag_h))
            .with_padding(Edges::new(6, 10, 0, 10))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.rule_width),
        |ui| {
            ui.text(
                src,
                TextStyle::new(t.meta_size, t.palette.ink)
                    .with_align(TextAlign::Center)
                    .with_max_lines(1),
            );
        },
    );
}

fn render_search_result_card<A: Clone>(ui: &mut Ui<'_, A>, item: &SearchResultItem<'_, A>) {
    let t = *ui.theme();
    let card = ui.panel(
        LayoutStyle::fill_width().with_height(Size::Fixed(172)),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            ui.vstack(LayoutStyle::fill(), |ui| {
                ui.hstack(
                    LayoutStyle::fill()
                        .with_padding(Edges::vh(20, 0))
                        .with_align(Align::Start)
                        .with_gap(16),
                    |ui| {
                        // Even-pixel thumbnail (`90 x 120`, 3:4, P8) matching `KS1-A7-Results`.
                        if let Some(img) = &item.cover {
                            ui.panel(
                                LayoutStyle::fixed(90, 120),
                                BoxStyle::bordered(None, t.palette.ink, t.rule_width),
                                |ui| {
                                    ui.image(img.clone(), ImageFit::Cover, LayoutStyle::fill());
                                },
                            );
                        } else {
                            ui.panel(
                                LayoutStyle::fixed(90, 120)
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
                                .with_align(Align::Start)
                                .with_justify(Justify::Start)
                                .with_gap(6),
                            |ui| {
                                ui.text(
                                    item.title,
                                    TextStyle::new(t.body_size, t.palette.ink)
                                        .with_bold(true)
                                        .with_max_lines(2),
                                );
                                ui.text(
                                    item.author,
                                    TextStyle::new(t.meta_size, t.palette.secondary)
                                        .with_max_lines(1),
                                );
                                if let Some(latest) = item.latest_chapter
                                    && !latest.is_empty()
                                {
                                    ui.text(
                                        latest,
                                        TextStyle::new(t.meta_size, t.palette.muted)
                                            .with_max_lines(1),
                                    );
                                }
                                if let Some(src) = item.source_meta
                                    && !src.is_empty()
                                {
                                    render_source_tag(ui, src);
                                }
                            },
                        );
                    },
                );
                ui.panel(
                    LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                    BoxStyle::solid(t.palette.weak_line),
                    |_| {},
                );
            });
        },
    );
    ui.on_touch(card, item.on_tap.clone(), PressStyle::InvertBinary);
}

fn render_search_result_row<A: Clone>(
    ui: &mut Ui<'_, A>,
    item: &SearchResultItem<'_, A>,
    row_h: u16,
) {
    let t = *ui.theme();
    let row = ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(row_h))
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
                            .with_gap(4),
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
                        render_source_tag(ui, src);
                    }
                },
            );
        },
    );
    ui.on_touch(row, item.on_tap.clone(), PressStyle::InvertBinary);
}
