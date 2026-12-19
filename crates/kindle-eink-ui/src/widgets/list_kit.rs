//! Shared List Kit (`03-components.md` §C: C1–C8), grid-only [`cover_card`],
//! and virtualized list window helpers.
//!
//! Enforces P6 (borderless in-list pager with jump list), P13 (no bottom
//! "double chin"), P14 (selected = inverted, batch square box exception only),
//! P16 (`inverted_text_inset >= 20/16`), P17 (hide bar actions without targets;
//! disable pager arrows at bounds), and D1=C (zero hardcoded copy).

use crate::arena::{NodeId, Ui};
use crate::i18n::ListKitStrings;
use crate::icons::IconId;
use crate::types::{
    Align, BoxStyle, Edges, GrayImageRef, ImageFit, Justify, LayoutStyle, PressStyle, Size,
    SurfaceClass, TextAlign, TextStyle,
};
use crate::widgets::nav::tab_strip_styled;
use crate::widgets::primitives::{action_button, icon_button};

/// C5 · Frameless bar text button (`icon + label`, full row height hit target)
/// or single primary filled action button (`<= 1` per bar).
pub fn bar_button<A>(
    ui: &mut Ui<'_, A>,
    label: &str,
    icon: Option<IconId>,
    primary: bool,
    on_tap: A,
) -> NodeId {
    if primary {
        return action_button(ui, label, icon, true, true, Some(on_tap));
    }
    let t = *ui.theme();
    let id = ui.panel(
        LayoutStyle::default()
            .with_width(Size::Min(t.touch))
            .with_height(Size::Fixed(t.touch))
            .with_padding(Edges::vh(0, t.gap_sm))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::solid(t.palette.paper).with_surface_class(SurfaceClass::Binary),
        |ui| {
            ui.hstack(
                LayoutStyle::default()
                    .with_align(Align::Center)
                    .with_gap(6),
                |ui| {
                    if let Some(ic) = icon {
                        ui.icon(ic, t.icon_size, t.palette.ink, false);
                    }
                    ui.text(
                        label,
                        TextStyle::new(t.caption_size, t.palette.ink).with_max_lines(1),
                    );
                },
            );
        },
    );
    ui.on_touch(id, on_tap, PressStyle::InvertBinary);
    id
}

/// C1 · Normal list section header (L1): title + right-aligned frameless text
/// buttons.
pub fn section_header<A: Clone>(
    ui: &mut Ui<'_, A>,
    title: &str,
    actions: &[(&str, Option<IconId>, A)],
) -> NodeId {
    let t = *ui.theme();
    ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.row_height.max(t.touch)))
            .with_padding(Edges::vh(0, t.gap_sm)),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween)
                    .with_gap(t.gap_sm),
                |ui| {
                    ui.text_with_layout(
                        title,
                        TextStyle::new(t.heading_size, t.palette.ink)
                            .with_bold(true)
                            .with_max_lines(1),
                        LayoutStyle::fill_width(),
                    );
                    ui.hstack(
                        LayoutStyle::default()
                            .with_align(Align::Center)
                            .with_gap(t.gap_sm),
                        |ui| {
                            for (label, icon, act) in actions {
                                bar_button(ui, label, *icon, false, act.clone());
                            }
                        },
                    );
                },
            );
        },
    )
}

/// Parameters for C1 batch [`selection_bar`] (L1).
///
/// Follows P17 strictly: `delete_count == 0` hides the delete button;
/// `cache_count == 0` hides the primary cache button; with `selected_count == 0`,
/// only `select_page_all` renders.
pub struct SelectionBarModel<A> {
    pub selected_count: usize,
    pub cacheable_count: usize,
    pub deletable_count: usize,
    pub on_close: A,
    pub on_select_page_all: A,
    pub on_delete: Option<A>,
    pub on_cache: Option<A>,
}

/// C1 · Batch selection bar replacing the full header row (L1).
pub fn selection_bar<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &SelectionBarModel<A>,
    strings: &ListKitStrings,
) -> NodeId {
    let t = *ui.theme();
    let title = strings.selected_count(model.selected_count);
    let delete_lbl = strings.delete_count(model.deletable_count);
    let cache_lbl = strings.cache_count(model.cacheable_count);

    ui.vstack(
        LayoutStyle::fill_width().with_height(Size::Fixed(t.header_height)),
        |ui| {
            ui.panel(
                LayoutStyle::fill(),
                BoxStyle::solid(t.palette.paper),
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
                                    icon_button(ui, IconId::Close, false, model.on_close.clone());
                                    ui.text_with_layout(
                                        &title,
                                        TextStyle::new(t.title_size, t.palette.ink)
                                            .with_bold(true)
                                            .with_max_lines(1),
                                        LayoutStyle::fill_width(),
                                    );
                                },
                            );

                            ui.hstack(
                                LayoutStyle::default()
                                    .with_align(Align::Center)
                                    .with_gap(t.gap_sm),
                                |ui| {
                                    bar_button(
                                        ui,
                                        &strings.select_page_all,
                                        None,
                                        false,
                                        model.on_select_page_all.clone(),
                                    );
                                    if model.selected_count > 0
                                        && model.deletable_count > 0
                                        && let Some(on_del) = &model.on_delete
                                    {
                                        bar_button(ui, &delete_lbl, None, false, on_del.clone());
                                    }
                                    if model.selected_count > 0
                                        && model.cacheable_count > 0
                                        && let Some(on_cache) = &model.on_cache
                                    {
                                        bar_button(ui, &cache_lbl, None, true, on_cache.clone());
                                    }
                                },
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
    )
}

/// C2 · List toolbar (L2): left fixed-width underline filter tabs + optional
/// right sort toggle (`IconId::Sort` + `sort_asc`/`sort_desc`). Pass
/// `sort = None` to hide the sort button (e.g. under Bookmarks filter).
pub fn list_toolbar<A: Clone>(
    ui: &mut Ui<'_, A>,
    filters: &[(&str, A)],
    active_filter: usize,
    fixed_tab_width: u16,
    sort: Option<(bool /* ascending */, A)>,
    strings: &ListKitStrings,
) -> NodeId {
    let t = *ui.theme();
    let h = t.tab_strip_height.max(t.touch);

    ui.vstack(LayoutStyle::fill_width().with_height(Size::Fixed(h)), |ui| {
        ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween)
                    .with_gap(t.gap_sm),
                |ui| {
                    if !filters.is_empty() {
                        tab_strip_styled(
                            ui,
                            filters,
                            active_filter,
                            true,
                            Some(fixed_tab_width),
                        );
                    } else {
                        ui.spacer(Size::Flex(1), Size::Fixed(1));
                    }

                    if let Some((ascending, on_toggle_sort)) = sort {
                        let label = if ascending {
                            strings.sort_asc.as_str()
                        } else {
                            strings.sort_desc.as_str()
                        };
                        bar_button(ui, label, Some(IconId::Sort), false, on_toggle_sort);
                    }
                },
            );
        });
        ui.panel(
            LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
            BoxStyle::solid(t.palette.ink),
            |_| {},
        );
    })
}

/// C3 · Borderless in-list pager (`‹  n / N  ›`) placed directly under the last
/// list row (P6 / P13).
///
/// - Automatically hidden (`Spacer(0, 0)`) when `total_pages <= 1`.
/// - First/last page disables the matching arrow without moving it (P17).
/// - Page number slot is fixed width (`96 / 80`, P15) and inverted while
///   `jump_open` is `true`.
pub fn pager<A>(
    ui: &mut Ui<'_, A>,
    current_page: usize,
    total_pages: usize,
    jump_open: bool,
    on_prev: Option<A>,
    on_open_jump: Option<A>,
    on_next: Option<A>,
) -> NodeId {
    if total_pages <= 1 {
        return ui.spacer(Size::Fixed(0), Size::Fixed(0));
    }
    let t = *ui.theme();
    let cur = current_page.clamp(1, total_pages);
    let can_prev = cur > 1 && on_prev.is_some();
    let can_next = cur < total_pages && on_next.is_some();
    let page_label = format!("{cur} / {total_pages}");

    ui.hstack(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.touch))
            .with_align(Align::Center)
            .with_justify(Justify::Center)
            .with_gap(t.gap_sm),
        |ui| {
            // Left arrow (`72x56` KS1 / `64x48` KPW6)
            let prev_btn = ui.panel(
                LayoutStyle::fixed(t.pager_arrow_width, t.touch)
                    .with_align(Align::Center)
                    .with_justify(Justify::Center),
                BoxStyle::solid(t.palette.paper).with_surface_class(SurfaceClass::Binary),
                |ui| {
                    ui.icon(
                        IconId::Prev,
                        t.icon_size,
                        if can_prev {
                            t.palette.ink
                        } else {
                            t.palette.disabled
                        },
                        false,
                    );
                },
            );
            if can_prev
                && let Some(act) = on_prev
            {
                ui.on_touch(prev_btn, act, PressStyle::InvertBinary);
            }

            // Fixed-width page number trigger (`96 / 80`)
            let (num_bg, num_fg) = if jump_open {
                (t.palette.accent_bg, t.palette.accent_fg)
            } else {
                (t.palette.paper, t.palette.secondary)
            };
            let num_btn = ui.panel(
                LayoutStyle::fixed(t.pager_number_width, t.touch)
                    .with_align(Align::Center)
                    .with_justify(Justify::Center),
                BoxStyle::solid(num_bg).with_surface_class(SurfaceClass::Binary),
                |ui| {
                    ui.text(
                        &page_label,
                        TextStyle::new(t.caption_size, num_fg)
                            .with_bold(jump_open)
                            .with_align(TextAlign::Center)
                            .with_max_lines(1),
                    );
                },
            );
            if let Some(act) = on_open_jump {
                ui.on_touch(num_btn, act, PressStyle::InvertBinary);
            }

            // Right arrow (`72x56` KS1 / `64x48` KPW6)
            let next_btn = ui.panel(
                LayoutStyle::fixed(t.pager_arrow_width, t.touch)
                    .with_align(Align::Center)
                    .with_justify(Justify::Center),
                BoxStyle::solid(t.palette.paper).with_surface_class(SurfaceClass::Binary),
                |ui| {
                    ui.icon(
                        IconId::Next,
                        t.icon_size,
                        if can_next {
                            t.palette.ink
                        } else {
                            t.palette.disabled
                        },
                        false,
                    );
                },
            );
            if can_next
                && let Some(act) = on_next
            {
                ui.on_touch(next_btn, act, PressStyle::InvertBinary);
            }
        },
    )
}

/// One row entry inside C4 [`jump_list`] (L4).
#[derive(Clone)]
pub struct JumpPageEntry<'a, A> {
    /// 1-based page number.
    pub page: usize,
    /// Actual item range shown on that page under the current sort
    /// (e.g. "第 145–168 章" or "4 条").
    pub range_label: &'a str,
    pub on_select: A,
}

/// C4 · Upward-opening page jump list (L4): `6 / 5` rows per group screen,
/// current page inverted with `>= inverted_text_inset` (P16), and group pager
/// `‹ g / G ›` at the bottom when more pages exist (no scrolling, P5/P6).
pub fn jump_list<A: Clone>(
    ui: &mut Ui<'_, A>,
    entries: &[JumpPageEntry<'_, A>],
    current_page: usize,
    group_page: usize,
    on_prev_group: Option<A>,
    on_next_group: Option<A>,
    strings: &ListKitStrings,
) -> NodeId {
    let t = *ui.theme();
    let per_group = t.jump_list_rows_per_screen.max(1);
    let total_groups = entries.len().div_ceil(per_group).max(1);
    let g = group_page.clamp(1, total_groups);
    let start = (g - 1) * per_group;
    let end = (start + per_group).min(entries.len());

    ui.panel(
        LayoutStyle::default().with_width(Size::Fixed(t.popover_width)),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.accent_bg, t.popup_border)
            .with_surface_class(SurfaceClass::Binary),
        |ui| {
            ui.vstack(LayoutStyle::fill_width(), |ui| {
                for (i, entry) in entries[start..end].iter().enumerate() {
                    if i > 0 {
                        ui.panel(
                            LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                            BoxStyle::solid(t.palette.weak_line),
                            |_| {},
                        );
                    }
                    let selected = entry.page == current_page;
                    let (bg, fg, sub_fg) = if selected {
                        (
                            t.palette.accent_bg,
                            t.palette.accent_fg,
                            t.palette.accent_fg,
                        )
                    } else {
                        (t.palette.paper, t.palette.ink, t.palette.secondary)
                    };
                    let page_text = strings.jump_page(entry.page);
                    let row = ui.panel(
                        LayoutStyle::fill_width()
                            .with_height(Size::Fixed(t.jump_list_row_height))
                            .with_padding(Edges::vh(0, t.inverted_text_inset)),
                        BoxStyle::solid(bg).with_surface_class(SurfaceClass::Binary),
                        |ui| {
                            ui.hstack(
                                LayoutStyle::fill()
                                    .with_align(Align::Center)
                                    .with_justify(Justify::SpaceBetween)
                                    .with_gap(t.gap_sm),
                                |ui| {
                                    ui.text(
                                        &page_text,
                                        TextStyle::new(t.caption_size, fg)
                                            .with_bold(selected)
                                            .with_max_lines(1),
                                    );
                                    ui.text(
                                        entry.range_label,
                                        TextStyle::new(t.meta_size, sub_fg)
                                            .with_align(TextAlign::Right)
                                            .with_max_lines(1),
                                    );
                                },
                            );
                        },
                    );
                    ui.on_touch(row, entry.on_select.clone(), PressStyle::InvertBinary);
                }

                if total_groups > 1 {
                    ui.panel(
                        LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                        BoxStyle::solid(t.palette.ink),
                        |_| {},
                    );
                    pager(
                        ui,
                        g,
                        total_groups,
                        false,
                        on_prev_group,
                        None,
                        on_next_group,
                    );
                }
            });
        },
    )
}

/// Trailing status column for C6 [`chapter_row`] (L6).
#[derive(Clone, Debug)]
pub enum ChapterTrailing<'a> {
    None,
    Text(&'a str),
    DownloadIcon,
    LockWithPrice(&'a str),
}

/// Data model for C6 [`chapter_row`] (L6).
pub struct ChapterRowModel<'a, A> {
    pub index_label: &'a str,
    pub title: &'a str,
    /// Optional reading-state sub-line (two-line on KS1 detail/catalog, `None`
    /// on KPW6 and reader drawer).
    pub sub_line: Option<&'a str>,
    pub is_current: bool,
    pub is_read: bool,
    pub has_bookmark: bool,
    pub trailing: ChapterTrailing<'a>,
    /// Batch-selection mode (`Some(selected)` replaces index with a square box,
    /// the sole permitted box exception under P14).
    pub batch_selected: Option<bool>,
    pub enabled: bool,
    pub on_tap: Option<A>,
}

/// C6 · Chapter list row (L6): current chapter uses a `6px accent_bg` left bar
/// + bold title (no checkmark, P14); read rows use `secondary` text; batch mode
/// replaces the index with a square box.
pub fn chapter_row<A: Clone>(ui: &mut Ui<'_, A>, model: &ChapterRowModel<'_, A>) -> NodeId {
    let t = *ui.theme();
    let two_line = model.sub_line.is_some_and(|s| !s.is_empty());
    let row_h = if two_line {
        t.detail_chapter_row_height
    } else {
        t.row_height
    }
    .max(t.touch);

    let title_color = if !model.enabled {
        t.palette.disabled
    } else if model.is_current {
        t.palette.ink
    } else if model.is_read {
        t.palette.secondary
    } else {
        t.palette.ink
    };
    let meta_color = if !model.enabled {
        t.palette.disabled
    } else {
        t.palette.muted
    };

    let row = ui.panel(
        LayoutStyle::fill_width().with_height(Size::Fixed(row_h)),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            ui.vstack(LayoutStyle::fill(), |ui| {
                ui.hstack(
                    LayoutStyle::fill()
                        .with_align(Align::Center)
                        .with_gap(t.gap_sm),
                    |ui| {
                        // Left 6px current-chapter indicator bar (reserved width for P15).
                        ui.panel(
                            LayoutStyle::default()
                                .with_width(Size::Fixed(t.current_chapter_bar_width))
                                .with_height(Size::Flex(1)),
                            if model.is_current {
                                BoxStyle::solid(t.palette.accent_bg)
                            } else {
                                BoxStyle::default()
                            },
                            |_| {},
                        );

                        // Index or batch square box.
                        if let Some(checked) = model.batch_selected {
                            let (bg, border) = if !model.enabled {
                                (t.palette.paper, t.palette.line)
                            } else if checked {
                                (t.palette.accent_bg, t.palette.accent_bg)
                            } else {
                                (t.palette.paper, t.palette.ink)
                            };
                            ui.panel(
                                LayoutStyle::fixed(24, 24)
                                    .with_align(Align::Center)
                                    .with_justify(Justify::Center),
                                BoxStyle::bordered(Some(bg), border, t.control_border)
                                    .with_surface_class(SurfaceClass::Binary),
                                |ui| {
                                    if checked && model.enabled {
                                        ui.icon(IconId::Check, 16, t.palette.accent_fg, true);
                                    }
                                },
                            );
                        } else if !model.index_label.is_empty() {
                            ui.panel(
                                LayoutStyle::fixed(40, row_h.saturating_sub(t.rule_width))
                                    .with_align(Align::Center)
                                    .with_justify(Justify::Center),
                                BoxStyle::default(),
                                |ui| {
                                    ui.text(
                                        model.index_label,
                                        TextStyle::new(t.meta_size, meta_color).with_max_lines(1),
                                    );
                                },
                            );
                        }

                        // Title + optional bookmark icon + optional reading-state sub-line.
                        ui.vstack(
                            LayoutStyle::fill_width()
                                .with_justify(Justify::Center)
                                .with_gap(2),
                            |ui| {
                                ui.hstack(
                                    LayoutStyle::fill_width()
                                        .with_align(Align::Center)
                                        .with_gap(6),
                                    |ui| {
                                        ui.text_with_layout(
                                            model.title,
                                            TextStyle::new(t.body_size, title_color)
                                                .with_bold(model.is_current)
                                                .with_max_lines(1),
                                            LayoutStyle::fill_width(),
                                        );
                                        if model.has_bookmark {
                                            ui.icon(
                                                IconId::Bookmark,
                                                t.meta_size + 2,
                                                title_color,
                                                true,
                                            );
                                        }
                                    },
                                );
                                if let Some(sub) = model.sub_line
                                    && !sub.is_empty()
                                {
                                    ui.text(
                                        sub,
                                        TextStyle::new(t.meta_size, meta_color).with_max_lines(1),
                                    );
                                }
                            },
                        );

                        // Right-aligned trailing status column.
                        match model.trailing {
                            ChapterTrailing::None => {}
                            ChapterTrailing::Text(txt) => {
                                ui.text(
                                    txt,
                                    TextStyle::new(t.meta_size, meta_color)
                                        .with_align(TextAlign::Right)
                                        .with_max_lines(1),
                                );
                            }
                            ChapterTrailing::DownloadIcon => {
                                ui.icon(IconId::Download, t.icon_size, meta_color, false);
                            }
                            ChapterTrailing::LockWithPrice(price) => {
                                ui.hstack(
                                    LayoutStyle::default()
                                        .with_align(Align::Center)
                                        .with_gap(4),
                                    |ui| {
                                        ui.icon(IconId::Lock, t.meta_size + 3, meta_color, false);
                                        ui.text(
                                            price,
                                            TextStyle::new(t.meta_size, meta_color)
                                                .with_max_lines(1),
                                        );
                                    },
                                );
                            }
                        }

                        ui.spacer(Size::Fixed(t.gap_sm), Size::Fixed(1));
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

    if model.enabled
        && let Some(act) = &model.on_tap
    {
        ui.on_touch(row, act.clone(), PressStyle::InvertBinary);
    }
    row
}

/// Data model for C7 comic [`episode_cell`] (L7).
pub struct EpisodeCellModel<'a, A> {
    pub label: &'a str,
    pub is_current: bool,
    pub is_read: bool,
    pub is_locked: bool,
    pub has_bookmark: bool,
    pub is_downloaded: bool,
    /// Optional `0.0..=1.0` active download progress (draws a `4px` bar along
    /// the bottom edge).
    pub download_progress: Option<f32>,
    pub batch_selected: bool,
    pub enabled: bool,
    pub on_tap: Option<A>,
}

/// C7 · Comic episode grid cell (L7): single-line episode label, top-right lock
/// or bookmark mark, bottom-right download mark, optional `4px` bottom progress
/// bar, current `6px` left bar + bold, batch-selected full inversion.
pub fn episode_cell<A: Clone>(ui: &mut Ui<'_, A>, model: &EpisodeCellModel<'_, A>) -> NodeId {
    let t = *ui.theme();
    let (bg, border, fg) = if !model.enabled {
        (t.palette.paper, t.palette.line, t.palette.disabled)
    } else if model.batch_selected {
        (t.palette.accent_bg, t.palette.accent_bg, t.palette.accent_fg)
    } else if model.is_current {
        (t.palette.paper, t.palette.ink, t.palette.ink)
    } else if model.is_read {
        (t.palette.paper, t.palette.line, t.palette.secondary)
    } else {
        (t.palette.paper, t.palette.ink, t.palette.ink)
    };

    let cell = ui.panel(
        LayoutStyle::fill_width().with_height(Size::Fixed(t.touch.max(60))),
        BoxStyle::bordered(Some(bg), border, t.control_border)
            .with_surface_class(SurfaceClass::Binary),
        |ui| {
            ui.vstack(LayoutStyle::fill(), |ui| {
                ui.hstack(LayoutStyle::fill().with_align(Align::Center), |ui| {
                    if model.is_current && !model.batch_selected {
                        ui.panel(
                            LayoutStyle::default()
                                .with_width(Size::Fixed(t.current_chapter_bar_width))
                                .with_height(Size::Flex(1)),
                            BoxStyle::solid(t.palette.accent_bg),
                            |_| {},
                        );
                    }
                    ui.hstack(
                        LayoutStyle::fill()
                            .with_padding(Edges::vh(4, t.gap_sm))
                            .with_align(Align::Center)
                            .with_justify(Justify::SpaceBetween)
                            .with_gap(4),
                        |ui| {
                            ui.text_with_layout(
                                model.label,
                                TextStyle::new(t.caption_size, fg)
                                    .with_bold(model.is_current || model.batch_selected)
                                    .with_max_lines(1),
                                LayoutStyle::fill_width(),
                            );
                            ui.vstack(
                                LayoutStyle::default()
                                    .with_align(Align::End)
                                    .with_justify(Justify::SpaceBetween)
                                    .with_gap(2),
                                |ui| {
                                    if model.is_locked {
                                        ui.icon(IconId::Lock, 14, fg, false);
                                    } else if model.has_bookmark {
                                        ui.icon(IconId::Bookmark, 14, fg, true);
                                    }
                                    if model.is_downloaded {
                                        ui.icon(IconId::Download, 14, fg, false);
                                    }
                                },
                            );
                        },
                    );
                });

                if let Some(ratio) = model.download_progress {
                    ui.progress_bar(
                        ratio.clamp(0.0, 1.0),
                        LayoutStyle::fill_width().with_height(Size::Fixed(4)),
                        t.palette.pale,
                        fg,
                        None,
                    );
                }
            });
        },
    );

    if model.enabled
        && let Some(act) = &model.on_tap
    {
        ui.on_touch(cell, act.clone(), PressStyle::InvertBinary);
    }
    cell
}

/// C8 · Bookmark row (L8): filled bookmark icon · 1-line excerpt · chapter+page
/// metadata · trailing `Trash` delete button.
#[allow(clippy::too_many_arguments)]
pub fn bookmark_row<A: Clone>(
    ui: &mut Ui<'_, A>,
    excerpt: &str,
    location_meta: &str,
    two_line: bool,
    on_jump: A,
    on_delete: A,
) -> NodeId {
    let t = *ui.theme();
    let row_h = if two_line {
        t.row_two_line_height
    } else {
        t.row_height
    }
    .max(t.touch);

    ui.vstack(LayoutStyle::fill_width().with_height(Size::Fixed(row_h)), |ui| {
        ui.hstack(
            LayoutStyle::fill()
                .with_align(Align::Center)
                .with_gap(t.gap_sm),
            |ui| {
                let jump_area = ui.panel(
                    LayoutStyle::fill()
                        .with_padding(Edges::vh(0, t.gap_sm)),
                    BoxStyle::solid(t.palette.paper),
                    |ui| {
                        ui.hstack(
                            LayoutStyle::fill()
                                .with_align(Align::Center)
                                .with_gap(t.gap_sm),
                            |ui| {
                                ui.icon(IconId::Bookmark, t.meta_size + 3, t.palette.ink, true);
                                if two_line {
                                    ui.vstack(
                                        LayoutStyle::fill_width()
                                            .with_justify(Justify::Center)
                                            .with_gap(2),
                                        |ui| {
                                            ui.text(
                                                excerpt,
                                                TextStyle::new(t.body_size, t.palette.ink)
                                                    .with_max_lines(1),
                                            );
                                            if let Some((prefix, suffix)) =
                                                location_meta.rsplit_once(" · ")
                                            {
                                                let suffix_text = format!(" · {suffix}");
                                                ui.hstack(
                                                    LayoutStyle::fill_width()
                                                        .with_align(Align::Center),
                                                    |ui| {
                                                        ui.text_with_layout(
                                                            prefix,
                                                            TextStyle::new(
                                                                t.meta_size,
                                                                t.palette.muted,
                                                            )
                                                            .with_max_lines(1),
                                                            LayoutStyle::fill_width(),
                                                        );
                                                        ui.text(
                                                            &suffix_text,
                                                            TextStyle::new(
                                                                t.meta_size,
                                                                t.palette.muted,
                                                            )
                                                            .with_max_lines(1),
                                                        );
                                                    },
                                                );
                                            } else {
                                                ui.text(
                                                    location_meta,
                                                    TextStyle::new(t.meta_size, t.palette.muted)
                                                        .with_max_lines(1),
                                                );
                                            }
                                        },
                                    );
                                } else {
                                    ui.text_with_layout(
                                        excerpt,
                                        TextStyle::new(t.body_size, t.palette.ink)
                                            .with_max_lines(1),
                                        LayoutStyle::fill_width(),
                                    );
                                    ui.text_with_layout(
                                        location_meta,
                                        TextStyle::new(t.meta_size, t.palette.muted)
                                            .with_align(TextAlign::Right)
                                            .with_max_lines(1),
                                        LayoutStyle::default()
                                            .with_width(Size::Max(if t.scribe { 168 } else { 156 })),
                                    );
                                }
                            },
                        );
                    },
                );
                ui.on_touch(jump_area, on_jump, PressStyle::InvertBinary);
                icon_button(ui, IconId::Trash, false, on_delete);
            },
        );
        ui.panel(
            LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
            BoxStyle::solid(t.palette.weak_line),
            |_| {},
        );
    })
}

/// Grid-only shelf cover card (`150x200` on both KS1 and KPW6, dashed placeholder
/// when cover is absent, at most one top-right square badge, `<= 2`-line title,
/// single subtitle line carrying progress).
///
/// Supports both tap (`on_tap`, opens reader directly per D3=A) and optional
/// long-press (`on_long_press`, opens detail page).
#[allow(clippy::too_many_arguments)]
pub fn cover_card<A>(
    ui: &mut Ui<'_, A>,
    title: &str,
    subtitle: Option<&str>,
    cover: Option<GrayImageRef>,
    badge: Option<&str>,
    on_tap: A,
    on_long_press: Option<A>,
) -> NodeId {
    let t = *ui.theme();
    let cover_w = t.shelf_cover_width;
    let cover_h = t.shelf_cover_height;

    let card = ui.panel(
        LayoutStyle::default()
            .with_width(Size::Fixed(cover_w))
            .with_gap(6),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            // Even-pixel cover box (150x200, P8) with optional single top-right badge.
            ui.zstack(LayoutStyle::fixed(cover_w, cover_h), |ui| {
                if let Some(img) = cover {
                    ui.image(img, ImageFit::Cover, LayoutStyle::fixed(cover_w, cover_h));
                    ui.panel(
                        LayoutStyle::fixed(cover_w, cover_h),
                        BoxStyle::bordered(None, t.palette.weak_line, t.rule_width),
                        |_| {},
                    );
                } else {
                    ui.panel(
                        LayoutStyle::fixed(cover_w, cover_h)
                            .with_align(Align::Center)
                            .with_justify(Justify::Center),
                        BoxStyle::dashed(Some(t.palette.paper), t.palette.line, t.rule_width),
                        |ui| {
                            ui.icon(IconId::Book, t.icon_size + 8, t.palette.muted, false);
                        },
                    );
                }

                if let Some(badge_text) = badge
                    && !badge_text.is_empty()
                {
                    ui.vstack(
                        LayoutStyle::fill()
                            .with_padding(Edges::all(6))
                            .with_align(Align::End)
                            .with_justify(Justify::Start),
                        |ui| {
                            ui.panel(
                                LayoutStyle::default()
                                    .with_padding(Edges::vh(2, 6))
                                    .with_align(Align::Center)
                                    .with_justify(Justify::Center),
                                BoxStyle::bordered(
                                    Some(t.palette.accent_bg),
                                    t.palette.paper,
                                    t.rule_width,
                                )
                                .with_surface_class(SurfaceClass::Binary),
                                |ui| {
                                    ui.text(
                                        badge_text,
                                        TextStyle::new(t.meta_size, t.palette.accent_fg)
                                            .with_bold(true)
                                            .with_max_lines(1),
                                    );
                                },
                            );
                        },
                    );
                }
            });

            ui.text(
                title,
                TextStyle::new(t.body_size, t.palette.ink)
                    .with_bold(true)
                    .with_max_lines(2),
            );
            if let Some(sub) = subtitle
                && !sub.is_empty()
            {
                ui.text(
                    sub,
                    TextStyle::new(t.meta_size, t.palette.muted).with_max_lines(1),
                );
            }
        },
    );
    ui.on_touch(card, on_tap, PressStyle::InvertBinary);
    if let Some(lp) = on_long_press {
        ui.on_long_press(card, lp);
    }
    card
}

/// Computed visible item slice for [`virtual_list`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VirtualListWindow {
    pub first: usize,
    pub end: usize,
    pub local_offset_y: i32,
    pub total_content_height: i32,
}

/// Compute the visible item window for a fixed-height virtualized list.
pub fn virtual_list_range(
    total_items: usize,
    item_height: u16,
    gap: u16,
    scroll_offset_y: i32,
    viewport_height: i32,
    overscan: usize,
) -> VirtualListWindow {
    if total_items == 0 || item_height == 0 {
        return VirtualListWindow {
            first: 0,
            end: 0,
            local_offset_y: 0,
            total_content_height: 0,
        };
    }
    let ih = i64::from(item_height);
    let g = i64::from(gap);
    let stride = ih + g;
    let total_h = (total_items as i64) * ih + (total_items.saturating_sub(1) as i64) * g;
    let total_content_height = total_h.clamp(0, i64::from(i32::MAX)) as i32;

    let vh = i64::from(viewport_height.max(0));
    let max_scroll = (total_h - vh).max(0);
    let clamped_scroll = i64::from(scroll_offset_y.max(0)).min(max_scroll);

    let raw_first = (clamped_scroll / stride) as usize;
    let first = raw_first.saturating_sub(overscan).min(total_items);
    let bottom = clamped_scroll + vh;
    let raw_end = ((bottom + stride - 1) / stride) as usize;
    let end = raw_end.saturating_add(overscan).min(total_items);

    let first_y = (first as i64) * stride;
    let local_offset_y = (clamped_scroll - first_y).clamp(0, i64::from(i32::MAX)) as i32;

    VirtualListWindow {
        first,
        end,
        local_offset_y,
        total_content_height,
    }
}

/// Virtualized fixed-height scrolling list building only visible rows.
#[allow(clippy::too_many_arguments)]
pub fn virtual_list<A>(
    ui: &mut Ui<'_, A>,
    total_items: usize,
    item_height: u16,
    gap: u16,
    scroll_offset_y: i32,
    viewport_height: i32,
    layout: LayoutStyle,
    mut build_item: impl FnMut(&mut Ui<'_, A>, usize),
) -> NodeId {
    let win = virtual_list_range(
        total_items,
        item_height,
        gap,
        scroll_offset_y,
        viewport_height,
        1,
    );
    ui.scroll_view(
        win.local_offset_y,
        win.total_content_height,
        layout.with_gap(gap),
        |ui| {
            for idx in win.first..win.end {
                build_item(ui, idx);
            }
        },
    )
}
