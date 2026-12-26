//! Shared Bookshelf frame page (`05-pages.md` §1 & `04-app-framework.md`,
//! 2026-12-25 handoff).
//!
//! - Cover grid only (no grid/list toggle): **KS1 `5 x 3` = 15/page (`154 x 206`)**,
//!   **KPW6 `3 x 2` = 6/page (`172 x 228`, P8 even-pixel aligned)**; first and
//!   last columns sit flush on page margins; rows spread evenly over the full
//!   height down to the bottom nav with top-aligned fixed row heights (`285 / 295`).
//! - Pager (`‹ n / N ›`) sits in the **page header** left of `Search` & `More`
//!   (never below the grid, P13); jump list opens **downward** right-aligned to
//!   the pager.
//! - Single-line underline filter strip (`64 / 52`) with `更多…` opening a
//!   full-width `4 / 3`-column drop-down filter panel (no title row, no close
//!   button).
//! - Three-section `⋯` popover menu (`排序方式` / `显示` [`阅读进度`, `角标`] /
//!   App `管理`, `60 / 52` rows, `1px ink` dividers).

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::theme::ThemeMetrics;
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, GrayImageRef, Justify, LayoutStyle, Size, TextStyle,
};
use kindle_eink_ui::widgets::{
    HeaderAction, HeaderPager, JumpPageEntry, PopoverItem, cover_card, filter_dropdown_panel,
    filter_tab_strip_with_height, jump_list_overlay, modal_backdrop, square_switch,
};
use kindle_hw::status::SystemStatusSnapshot;

use crate::chrome::{ShellHeader, ShellNavTab, render_empty_block, render_shell_frame};
use crate::frame::AppKind;
use crate::i18n::ShellStrings;

/// Canonical `(columns, rows_per_page)` for the Kindle Suite bookshelf cover
/// grid (`05-pages.md` §1): KS1 `5 x 3` (15/page), KPW6 `3 x 2` (6/page).
pub const fn shelf_grid_dims(theme: &ThemeMetrics) -> (u16, usize) {
    if theme.scribe { (5, 3) } else { (3, 2) }
}

/// Items per bookshelf page (`15` on KS1, `6` on KPW6).
pub const fn shelf_items_per_page(theme: &ThemeMetrics) -> usize {
    let (cols, rows) = shelf_grid_dims(theme);
    (cols as usize) * rows
}

/// Shelf sort criteria shown in the `⋯` menu (`04-app-framework.md`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ShelfSort {
    Recent,
    Title,
    Progress,
    Updated,
}

/// One book/comic card inside [`render_cover_grid`] / [`render_shelf_page`].
#[derive(Clone)]
pub struct ShelfCardItem<'a, A> {
    pub title: &'a str,
    /// Full subtitle including progress (e.g. `"沈一舟 · 40%"`, `"哔哩漫画 · 23/42 话"`).
    pub subtitle_with_progress: Option<&'a str>,
    /// Subtitle without progress (used when `show_progress == false`).
    pub subtitle_plain: Option<&'a str>,
    /// At most one top-right square badge (hidden when `show_badge == false`).
    pub badge: Option<&'a str>,
    pub cover: Option<GrayImageRef>,
    /// Tap action (default: open detail page; when `tap_cover_open_reader` is
    /// enabled in Settings, host app routes tap to reader).
    pub on_tap: A,
    /// Optional long-press action.
    pub on_long_press: Option<A>,
}

/// Render a responsive monochrome cover grid (`154x206` KS1 / `172x228` KPW6)
/// flush with the left and right page margins (`col_gap = 22 / 40`), with
/// top-aligned fixed row heights spread evenly over the content area.
pub fn render_cover_grid<A: Clone>(
    ui: &mut Ui<'_, A>,
    cols: u16,
    items: &[ShelfCardItem<'_, A>],
    show_progress: bool,
    show_badge: bool,
) {
    render_cover_grid_with_row_gap(ui, cols, items, show_progress, show_badge, None);
}

fn render_cover_grid_with_row_gap<A: Clone>(
    ui: &mut Ui<'_, A>,
    cols: u16,
    items: &[ShelfCardItem<'_, A>],
    show_progress: bool,
    show_badge: bool,
    explicit_row_gap: Option<u16>,
) {
    let t = *ui.theme();
    let cols = cols.max(1);
    let col_gap = if t.scribe && cols == 5 {
        // 858 avail: 5*154 + 4*22 = 858 -> covers at x = 36, 212, 388, 564, 740 (all even, P8).
        22u16
    } else if !t.scribe && cols == 3 {
        // 596 avail: 3*172 + 2*40 = 596 -> covers at x = 20, 232, 444 (all even, P8).
        40u16
    } else {
        t.gap_md
    };
    let row_gap = explicit_row_gap.unwrap_or(t.gap_md);

    ui.grid_with_gaps(cols, row_gap, col_gap, LayoutStyle::fill_width(), |ui| {
        for item in items {
            let subtitle = if show_progress {
                item.subtitle_with_progress.or(item.subtitle_plain)
            } else {
                item.subtitle_plain
            };
            let badge = if show_badge { item.badge } else { None };
            cover_card(
                ui,
                item.title,
                subtitle,
                item.cover.clone(),
                badge,
                item.on_tap.clone(),
                item.on_long_press.clone(),
            );
        }
    });
}

/// Model for the three-section Shelf `⋯` menu popover (`04-app-framework.md`).
pub struct ShelfMoreMenuModel<'a, A> {
    pub active_sort: ShelfSort,
    pub on_select_sort: fn(ShelfSort) -> A,
    pub show_progress: bool,
    pub on_toggle_progress: A,
    pub show_badge: bool,
    pub on_toggle_badge: A,
    /// App-provided items under the "管理" section (import / refresh; no batch
    /// shelf management).
    pub manage_actions: &'a [PopoverItem<'a, A>],
    pub on_dismiss: A,
}

/// Render the three-section Shelf `⋯` popover anchored beneath the top-right
/// `More` button (`360 / 300`, `60 / 52` rows, `1px ink` dividers between Sort /
/// Display / Manage).
pub fn render_shelf_more_menu<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &ShelfMoreMenuModel<'_, A>,
    strings: &ShellStrings,
) {
    let t = *ui.theme();
    // Overlap the header bottom border by `popup_border` so no white seam splits
    // the active inverted `⋯` button from the popover frame (`S-*-F2-ShelfMenu`).
    let top = (t.status_height + t.header_height).saturating_sub(t.popup_border);
    let sort_items = [
        PopoverItem::new(
            &strings.shelf.sort_recent,
            (model.on_select_sort)(ShelfSort::Recent),
        )
        .with_selected(model.active_sort == ShelfSort::Recent),
        PopoverItem::new(
            &strings.shelf.sort_title,
            (model.on_select_sort)(ShelfSort::Title),
        )
        .with_selected(model.active_sort == ShelfSort::Title),
        PopoverItem::new(
            &strings.shelf.sort_progress,
            (model.on_select_sort)(ShelfSort::Progress),
        )
        .with_selected(model.active_sort == ShelfSort::Progress),
        PopoverItem::new(
            &strings.shelf.sort_updated,
            (model.on_select_sort)(ShelfSort::Updated),
        )
        .with_selected(model.active_sort == ShelfSort::Updated),
    ];

    modal_backdrop(ui, Some(model.on_dismiss.clone()), |ui| {
        ui.vstack(
            LayoutStyle::fill()
                .with_padding(Edges::new(top, t.margin, 0, t.margin))
                .with_align(Align::End)
                .with_justify(Justify::Start),
            |ui| {
                ui.panel(
                    LayoutStyle::default().with_width(Size::Fixed(t.popover_width)),
                    BoxStyle::bordered(
                        Some(t.palette.paper),
                        t.palette.accent_bg,
                        t.popup_border,
                    ),
                    |ui| {
                        ui.vstack(LayoutStyle::fill_width(), |ui| {
                            // 1. Sort section (single-select inverted rows).
                            popover_section_label(ui, &strings.shelf.menu_sort_section);
                            for item in &sort_items {
                                popover_item_row(ui, item);
                            }

                            // 2. Display section (1px ink rule + two 60/52 switch rows).
                            ui.panel(
                                LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                                BoxStyle::solid(t.palette.ink),
                                |_| {},
                            );
                            popover_section_label(ui, &strings.shelf.menu_display_section);
                            popover_switch_row(
                                ui,
                                &strings.shelf.show_progress,
                                model.show_progress,
                                model.on_toggle_progress.clone(),
                            );
                            popover_switch_row(
                                ui,
                                &strings.shelf.show_badge,
                                model.show_badge,
                                model.on_toggle_badge.clone(),
                            );

                            // 3. App-provided Manage section.
                            if !model.manage_actions.is_empty() {
                                ui.panel(
                                    LayoutStyle::fill_width()
                                        .with_height(Size::Fixed(t.rule_width)),
                                    BoxStyle::solid(t.palette.ink),
                                    |_| {},
                                );
                                popover_section_label(ui, &strings.shelf.menu_manage_section);
                                for item in model.manage_actions {
                                    popover_item_row(ui, item);
                                }
                            }
                            ui.spacer(Size::Fixed(1), Size::Fixed(if t.scribe { 8 } else { 4 }));
                        });
                    },
                );
            },
        );
    });
}

fn popover_switch_row<A: Clone>(ui: &mut Ui<'_, A>, label: &str, on: bool, on_toggle: A) {
    let t = *ui.theme();
    let row = ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.popover_row_height))
            .with_padding(Edges::vh(0, t.inverted_text_inset)),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween)
                    .with_gap(t.gap_sm),
                |ui| {
                    ui.text_with_layout(
                        label,
                        TextStyle::new(t.caption_size, t.palette.ink).with_max_lines(1),
                        LayoutStyle::fill_width(),
                    );
                    square_switch(ui, on, true);
                },
            );
        },
    );
    ui.on_touch(
        row,
        on_toggle,
        kindle_eink_ui::types::PressStyle::InvertBinary,
    );
}

fn popover_section_label<A>(ui: &mut Ui<'_, A>, label: &str) {
    let t = *ui.theme();
    let (pad_top, pad_bot) = if t.scribe { (14, 6) } else { (10, 4) };
    ui.panel(
        LayoutStyle::fill_width().with_padding(Edges::new(
            pad_top,
            t.inverted_text_inset,
            pad_bot,
            t.inverted_text_inset,
        )),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            ui.text(
                label,
                TextStyle::new(t.meta_size, t.palette.muted)
                    .with_bold(true)
                    .with_max_lines(1),
            );
        },
    );
}

fn popover_item_row<A: Clone>(ui: &mut Ui<'_, A>, item: &PopoverItem<'_, A>) {
    let t = *ui.theme();
    let (bg, fg, val_fg) = if !item.enabled {
        (t.palette.paper, t.palette.disabled, t.palette.disabled)
    } else if item.selected {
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
            .with_height(Size::Fixed(t.popover_row_height))
            .with_padding(Edges::vh(0, t.inverted_text_inset)),
        BoxStyle::solid(bg),
        |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween)
                    .with_gap(t.gap_sm),
                |ui| {
                    ui.hstack(
                        LayoutStyle::fill_width()
                            .with_align(Align::Center)
                            .with_gap(t.gap_sm),
                        |ui| {
                            if let Some(ic) = item.icon {
                                ui.icon(ic, t.icon_size, fg, item.selected);
                            }
                            ui.text_with_layout(
                                item.label,
                                TextStyle::new(t.caption_size, fg)
                                    .with_bold(item.selected)
                                    .with_max_lines(1),
                                LayoutStyle::fill_width(),
                            );
                        },
                    );
                    if let Some(val) = item.trailing_value
                        && !val.is_empty()
                    {
                        ui.text(
                            val,
                            TextStyle::new(t.meta_size, val_fg).with_max_lines(1),
                        );
                    }
                },
            );
        },
    );
    if item.enabled {
        ui.on_touch(
            row,
            item.action.clone(),
            kindle_eink_ui::types::PressStyle::InvertBinary,
        );
    }
}

/// Complete declarative data model for [`render_shelf_page`] (`05-pages.md` §1).
pub struct ShelfPageModel<'a, A> {
    pub kind: AppKind,
    pub status: &'a SystemStatusSnapshot,
    pub nav_tabs: &'a [ShellNavTab<'a, A>],
    pub on_open_search: A,
    pub on_toggle_more_menu: A,
    pub filters: &'a [(&'a str, A)],
    pub active_filter: usize,
    pub filter_overflow_open: bool,
    pub on_toggle_filter_overflow: Option<A>,
    pub cards: &'a [ShelfCardItem<'a, A>],
    pub show_progress: bool,
    pub show_badge: bool,
    pub current_page: usize,
    pub total_pages: usize,
    pub on_prev_page: Option<A>,
    pub on_next_page: Option<A>,
    pub jump_open: bool,
    pub on_toggle_jump: Option<A>,
    pub jump_entries: &'a [JumpPageEntry<'a, A>],
    pub jump_group_page: usize,
    pub on_jump_prev_group: Option<A>,
    pub on_jump_next_group: Option<A>,
    pub on_empty_cta: Option<A>,
    pub more_menu: Option<ShelfMoreMenuModel<'a, A>>,
    pub toast_msg: Option<&'a str>,
}

/// Render the canonical Kindle Suite Bookshelf page (`KS1-P1-Shelf` /
/// `KPW6-P1-Shelf`, 2026-12-25 handoff).
pub fn render_shelf_page<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &ShelfPageModel<'_, A>,
    strings: &ShellStrings,
) {
    let t = *ui.theme();
    let (cols, max_rows) = shelf_grid_dims(&t);
    let more_open = model.more_menu.is_some();
    // Hide the filter strip on empty bookshelf (`S-*-F5-ShelfEmpty`).
    let show_filters = !model.filters.is_empty() && !model.cards.is_empty();
    let filter_h = if show_filters {
        t.shelf_filter_strip_height
    } else {
        0
    };

    let header = ShellHeader {
        title: &strings.shelf.title,
        left: None,
        pager: (!model.cards.is_empty() && model.total_pages > 1).then(|| HeaderPager {
            current_page: model.current_page,
            total_pages: model.total_pages,
            jump_open: model.jump_open,
            on_prev: model.on_prev_page.clone(),
            on_open_jump: model.on_toggle_jump.clone(),
            on_next: model.on_next_page.clone(),
        }),
        right: vec![
            HeaderAction::Icon {
                icon: IconId::Search,
                active: false,
                inverted: false,
                action: model.on_open_search.clone(),
            },
            HeaderAction::Icon {
                icon: IconId::More,
                active: more_open,
                inverted: more_open,
                action: model.on_toggle_more_menu.clone(),
            },
        ],
    };

    // Spread shelf rows evenly over the full grid area between filter strip and bottom nav.
    let grid_avail_h = (t.logical_height as u16)
        .saturating_sub(t.status_height)
        .saturating_sub(t.header_height)
        .saturating_sub(filter_h)
        .saturating_sub(t.bottom_nav_height)
        .saturating_sub(t.shelf_grid_pad_top)
        .saturating_sub(t.shelf_grid_pad_bottom);
    let rows_total_h = t.shelf_row_height.saturating_mul(max_rows as u16);
    let row_gap = if max_rows > 1 {
        grid_avail_h.saturating_sub(rows_total_h) / ((max_rows - 1) as u16)
    } else {
        0
    };

    let mut has_overflow = false;

    ui.zstack(LayoutStyle::fill(), |ui| {
        render_shell_frame(
            ui,
            Some(model.status),
            Some(header),
            Some((model.nav_tabs, 0)),
            model.toast_msg,
            |ui| {
                // Optional single-line underline filter strip (hidden when 0 filters).
                if show_filters {
                    let avail_w = (t.logical_width as u16).saturating_sub(t.margin * 2);
                    ui.panel(
                        LayoutStyle::fill_width().with_padding(Edges::vh(0, t.margin)),
                        BoxStyle::solid(t.palette.paper),
                        |ui| {
                            let (_, plan) = filter_tab_strip_with_height(
                                ui,
                                model.filters,
                                model.active_filter,
                                avail_w,
                                t.shelf_filter_strip_height,
                                true,
                                &strings.ui.list.more_overflow,
                                model.filter_overflow_open,
                                model.on_toggle_filter_overflow.clone(),
                            );
                            has_overflow = !plan.overflow_indices.is_empty();
                        },
                    );
                }

                if model.cards.is_empty() {
                    let (desc, cta_lbl) = match model.kind {
                        AppKind::Text => (
                            strings.shelf.empty_text_desc.as_str(),
                            strings.shelf.empty_text_cta.as_str(),
                        ),
                        AppKind::Comic => (
                            strings.shelf.empty_comic_desc.as_str(),
                            strings.shelf.empty_comic_cta.as_str(),
                        ),
                    };
                    render_empty_block(
                        ui,
                        IconId::Book,
                        &strings.shelf.empty_title,
                        Some(desc),
                        model.on_empty_cta.clone().map(|a| (cta_lbl, a)),
                    );
                } else {
                    // Grid owns the entire height down to the bottom nav (P13).
                    ui.vstack(
                        LayoutStyle::fill().with_padding(Edges::new(
                            t.shelf_grid_pad_top,
                            t.margin,
                            t.shelf_grid_pad_bottom,
                            t.margin,
                        )),
                        |ui| {
                            render_cover_grid_with_row_gap(
                                ui,
                                cols,
                                model.cards,
                                model.show_progress,
                                model.show_badge,
                                Some(row_gap),
                            );
                        },
                    );
                }
            },
        );

        // Full-width drop-down filter panel (`03 §B4`, `S-*-F3-ShelfChips`):
        // align its top border directly onto the filter strip's bottom rule so
        // no white seam appears between the strip and the dropdown.
        if model.filter_overflow_open && has_overflow && !model.filters.is_empty() {
            let top = (t.status_height + t.header_height + t.shelf_filter_strip_height)
                .saturating_sub(t.popup_border);
            modal_backdrop(ui, model.on_toggle_filter_overflow.clone(), |ui| {
                ui.vstack(
                    LayoutStyle::fill()
                        .with_padding(Edges::new(top, 0, 0, 0))
                        .with_justify(Justify::Start),
                    |ui| {
                        filter_dropdown_panel(ui, model.filters, model.active_filter);
                    },
                );
            });
        }

        // Downward jump list aligned to the header pager's right edge (`03 §C4`).
        if model.jump_open && !model.jump_entries.is_empty() {
            let anchor_top = t.status_height + t.header_height;
            // Right of pager: margin + Search(touch) + gap(6) + More(touch) + gap(6).
            let right_inset = t
                .margin
                .saturating_add(t.touch.saturating_mul(2))
                .saturating_add(12);
            jump_list_overlay(
                ui,
                anchor_top,
                right_inset,
                model.jump_entries,
                model.current_page,
                model.jump_group_page,
                model.on_jump_prev_group.clone(),
                model.on_jump_next_group.clone(),
                model.on_toggle_jump.clone(),
                &strings.ui.list,
            );
        }

        // Three-section `⋯` menu popover.
        if let Some(menu) = &model.more_menu {
            render_shelf_more_menu(ui, menu, strings);
        }
    });
}
