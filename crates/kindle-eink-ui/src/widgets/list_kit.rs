//! Shared List Kit (`03-components.md` §C: C1–C9), grid-only [`cover_card`],
//! and virtualized list window helpers.
//!
//! Enforces P6 (borderless head-row pager with downward jump list & swipe
//! paging), P13 (no bottom "double chin"), P14 (selected = inverted, batch
//! square box exception only without checkmarks, search keywords bold not
//! inverted), P16 (`inverted_text_inset >= 20/16`), P17 (hide bar actions
//! without targets; disable pager arrows at bounds), and D1=C (zero hardcoded
//! copy).

use crate::arena::{NodeId, Ui};
use crate::i18n::ListKitStrings;
use crate::icons::IconId;
use crate::types::{
    Align, BoxStyle, Edges, GrayImageRef, ImageFit, Justify, LayoutStyle, PressStyle, Size,
    SurfaceClass, TextAlign, TextStyle,
};
use crate::widgets::nav::tab_strip_borderless;
use crate::widgets::overlays::modal_backdrop;
use crate::widgets::primitives::{ButtonVariant, action_button_styled, icon_button};

/// C5 · Frameless bar text button (`icon + label`, full row height hit target)
/// or single primary filled action button (`<= 1` per bar), with optional fixed
/// width (P15).
pub fn bar_button_fixed<A>(
    ui: &mut Ui<'_, A>,
    label: &str,
    icon: Option<IconId>,
    primary: bool,
    fixed_width: Option<u16>,
    on_tap: Option<A>,
) -> NodeId {
    let enabled = on_tap.is_some();
    if primary {
        return action_button_styled(
            ui,
            label,
            icon,
            ButtonVariant::Primary,
            enabled,
            fixed_width,
            on_tap,
        );
    }
    let t = *ui.theme();
    let fg = if enabled {
        t.palette.ink
    } else {
        t.palette.disabled
    };
    let mut layout = LayoutStyle::default()
        .with_height(Size::Fixed(t.touch))
        .with_padding(Edges::vh(0, if fixed_width.is_some() { 4 } else { t.gap_sm }))
        .with_align(Align::Center)
        .with_justify(Justify::Center);
    layout.width = match fixed_width {
        Some(w) => Size::Fixed(w.max(t.touch)),
        None => Size::Min(t.touch),
    };
    let id = ui.panel(
        layout,
        BoxStyle::solid(t.palette.paper).with_surface_class(SurfaceClass::Binary),
        |ui| {
            ui.hstack(
                LayoutStyle::default()
                    .with_align(Align::Center)
                    .with_justify(Justify::Center)
                    .with_gap(6),
                |ui| {
                    if let Some(ic) = icon {
                        ui.icon(ic, t.icon_size, fg, false);
                    }
                    ui.text(
                        label,
                        TextStyle::new(t.caption_size, fg)
                            .with_align(TextAlign::Center)
                            .with_max_lines(1),
                    );
                },
            );
        },
    );
    if let Some(act) = on_tap {
        ui.on_touch(id, act, PressStyle::InvertBinary);
    }
    id
}

/// C5 · Convenience frameless bar text button (or primary filled button).
pub fn bar_button<A>(
    ui: &mut Ui<'_, A>,
    label: &str,
    icon: Option<IconId>,
    primary: bool,
    on_tap: A,
) -> NodeId {
    bar_button_fixed(ui, label, icon, primary, None, Some(on_tap))
}

/// C1 · Normal list section header: title + right-aligned frameless text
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

/// Parameters for C1 batch [`selection_bar`] (L1), which replaces the **whole
/// page header** (`03-components.md` §C1).
///
/// Follows P17 strictly:
/// - `total_pages <= 1` hides `本页全选`.
/// - `全选` / `取消全选` is always shown.
/// - `deletable_count == 0` hides `删除 N`.
/// - `cacheable_count == 0` hides `缓存 N` / `下载 N`.
pub struct SelectionBarModel<A> {
    pub selected_count: usize,
    /// When `true`, uses episode copy (`已选 N 话`, `下载 N`); otherwise chapter
    /// copy (`已选 N 章`, `缓存 N`).
    pub is_comic: bool,
    pub total_pages: usize,
    pub all_on_page_selected: bool,
    pub all_in_filter_selected: bool,
    pub cacheable_count: usize,
    pub deletable_count: usize,
    pub on_close: A,
    pub on_select_page_all: A,
    pub on_select_all: A,
    pub on_delete: Option<A>,
    pub on_cache: Option<A>,
}

/// C1 · Batch selection bar replacing the full page header (`72 / 60`, `2px ink`
/// bottom rule, L1).
pub fn selection_bar<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &SelectionBarModel<A>,
    strings: &ListKitStrings,
) -> NodeId {
    let t = *ui.theme();
    let title = if model.is_comic {
        strings.selected_episodes(model.selected_count)
    } else {
        strings.selected_count(model.selected_count)
    };
    let page_all_lbl = if model.all_on_page_selected {
        strings.deselect_page_all.as_str()
    } else {
        strings.select_page_all.as_str()
    };
    let all_lbl = if model.all_in_filter_selected {
        strings.deselect_all.as_str()
    } else {
        strings.select_all.as_str()
    };
    let delete_lbl = strings.delete_count(model.deletable_count);
    let cache_lbl = if model.is_comic {
        strings.download_count(model.cacheable_count)
    } else {
        strings.cache_count(model.cacheable_count)
    };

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
                            .with_justify(Justify::SpaceBetween)
                            .with_gap(4),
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
                                    .with_gap(4),
                                |ui| {
                                    if model.total_pages > 1 {
                                        bar_button_fixed(
                                            ui,
                                            page_all_lbl,
                                            None,
                                            false,
                                            Some(t.selection_bar_select_width),
                                            Some(model.on_select_page_all.clone()),
                                        );
                                    }
                                    bar_button_fixed(
                                        ui,
                                        all_lbl,
                                        None,
                                        false,
                                        Some(t.selection_bar_select_width),
                                        Some(model.on_select_all.clone()),
                                    );
                                    if model.selected_count > 0
                                        && model.deletable_count > 0
                                        && let Some(on_del) = &model.on_delete
                                    {
                                        bar_button_fixed(
                                            ui,
                                            &delete_lbl,
                                            None,
                                            false,
                                            Some(t.selection_bar_action_width),
                                            Some(on_del.clone()),
                                        );
                                    }
                                    if model.selected_count > 0
                                        && model.cacheable_count > 0
                                        && let Some(on_cache) = &model.on_cache
                                    {
                                        // Primary filled commit CTA (`S-*-B3-CatalogSelect`).
                                        bar_button_fixed(
                                            ui,
                                            &cache_lbl,
                                            None,
                                            true,
                                            Some(t.selection_bar_action_width),
                                            Some(on_cache.clone()),
                                        );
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

/// Parameters for the inline head-row [`pager`] (C3 / L3).
#[derive(Clone)]
pub struct PagerModel<A> {
    pub current_page: usize,
    pub total_pages: usize,
    pub jump_open: bool,
    pub on_prev: Option<A>,
    pub on_open_jump: Option<A>,
    pub on_next: Option<A>,
}

/// C2 · List toolbar (L2): left fixed-width underline filter tabs + right
/// inline head-row [`pager`] + right sort toggle (`IconId::Sort` +
/// `sort_asc`/`sort_desc`).
///
/// When `sort` is `None` and `sort_slot_reserved` is `true` (e.g. under the
/// `书签` filter), the sort button is hidden while reserving its exact slot
/// width so the pager does not shift (`03-components.md` §C2).
#[allow(clippy::too_many_arguments)]
pub fn list_toolbar<A: Clone>(
    ui: &mut Ui<'_, A>,
    filters: &[(&str, A)],
    active_filter: usize,
    fixed_tab_width: u16,
    pager_slot: Option<&PagerModel<A>>,
    sort: Option<(bool /* ascending */, A)>,
    sort_slot_reserved: bool,
    strings: &ListKitStrings,
) -> NodeId {
    list_toolbar_with_padding(
        ui,
        filters,
        active_filter,
        fixed_tab_width,
        pager_slot,
        sort,
        sort_slot_reserved,
        0,
        strings,
    )
}

/// Variant of [`list_toolbar`] with inner horizontal padding `pad_x` so the
/// bottom `1px ink` divider extends edge-to-edge across the full viewport while
/// aligning tabs and controls to `pad_x`.
#[allow(clippy::too_many_arguments)]
pub fn list_toolbar_with_padding<A: Clone>(
    ui: &mut Ui<'_, A>,
    filters: &[(&str, A)],
    active_filter: usize,
    fixed_tab_width: u16,
    pager_slot: Option<&PagerModel<A>>,
    sort: Option<(bool /* ascending */, A)>,
    sort_slot_reserved: bool,
    pad_x: u16,
    strings: &ListKitStrings,
) -> NodeId {
    let t = *ui.theme();
    let h = t.tab_strip_height.max(t.touch);
    let sort_w: u16 = if t.scribe { 104 } else { 88 };

    ui.vstack(LayoutStyle::fill_width().with_height(Size::Fixed(h)), |ui| {
        ui.panel(
            LayoutStyle::fill().with_padding(Edges::vh(0, pad_x)),
            BoxStyle::solid(t.palette.paper),
            |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween)
                    .with_gap(0),
                |ui| {
                    if !filters.is_empty() {
                        tab_strip_borderless(ui, filters, active_filter, Some(fixed_tab_width));
                    } else {
                        ui.spacer(Size::Flex(1), Size::Fixed(1));
                    }

                    ui.hstack(
                        LayoutStyle::default()
                            .with_align(Align::Center)
                            .with_gap(0),
                        |ui| {
                            if let Some(p) = pager_slot {
                                pager(ui, p);
                            }
                            if let Some((ascending, on_toggle_sort)) = sort {
                                let label = if ascending {
                                    strings.sort_asc.as_str()
                                } else {
                                    strings.sort_desc.as_str()
                                };
                                bar_button_fixed(
                                    ui,
                                    label,
                                    Some(IconId::Sort),
                                    false,
                                    Some(sort_w),
                                    Some(on_toggle_sort),
                                );
                            } else if sort_slot_reserved {
                                ui.spacer(Size::Fixed(sort_w), Size::Fixed(t.touch));
                            }
                        },
                    );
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

/// C3 · Borderless inline head-row pager (`‹ n / N ›`, fixed total width
/// `184` KS1 / `160` KPW6: arrows `56x56 / 48x48`, number `72 / 64`).
///
/// - Placed in the list's head row directly left of action buttons; **never
///   under the list** (P6 / P13).
/// - Automatically hidden (`Spacer(0, 0)`) when `total_pages <= 1`.
/// - First/last page disables the matching arrow without moving it (P17).
/// - Current page digit renders bold `ink`, `/ N` regular `secondary`, and the
///   whole number slot inverts (`accent_bg` / `accent_fg`) while `jump_open`.
pub fn pager<A: Clone>(ui: &mut Ui<'_, A>, model: &PagerModel<A>) -> NodeId {
    let total_pages = model.total_pages;
    if total_pages <= 1 {
        return ui.spacer(Size::Fixed(0), Size::Fixed(0));
    }
    let current_page = model.current_page;
    let jump_open = model.jump_open;
    let on_prev = model.on_prev.clone();
    let on_open_jump = model.on_open_jump.clone();
    let on_next = model.on_next.clone();
    let t = *ui.theme();
    let cur = current_page.clamp(1, total_pages);
    let can_prev = cur > 1 && on_prev.is_some();
    let can_next = cur < total_pages && on_next.is_some();
    let cur_str = cur.to_string();
    let total_str = format!("/ {total_pages}");
    let total_w = t
        .pager_arrow_width
        .saturating_mul(2)
        .saturating_add(t.pager_number_width);

    ui.hstack(
        LayoutStyle::fixed(total_w, t.touch)
            .with_align(Align::Center)
            .with_justify(Justify::Center)
            .with_gap(0),
        |ui| {
            // Left arrow (`56x56` KS1 / `48x48` KPW6)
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

            // Fixed-width page number trigger (`72 / 64`)
            let (num_bg, cur_fg, tot_fg) = if jump_open {
                (
                    t.palette.accent_bg,
                    t.palette.accent_fg,
                    t.palette.accent_fg,
                )
            } else {
                (t.palette.paper, t.palette.ink, t.palette.secondary)
            };
            let num_btn = ui.panel(
                LayoutStyle::fixed(t.pager_number_width, t.touch)
                    .with_align(Align::Center)
                    .with_justify(Justify::Center),
                BoxStyle::solid(num_bg).with_surface_class(SurfaceClass::Binary),
                |ui| {
                    ui.hstack(
                        LayoutStyle::default()
                            .with_align(Align::Center)
                            .with_justify(Justify::Center)
                            .with_gap(4),
                        |ui| {
                            ui.text(
                                &cur_str,
                                TextStyle::new(t.caption_size, cur_fg)
                                    .with_bold(true)
                                    .with_max_lines(1),
                            );
                            ui.text(
                                &total_str,
                                TextStyle::new(t.caption_size, tot_fg)
                                    .with_bold(jump_open)
                                    .with_max_lines(1),
                            );
                        },
                    );
                },
            );
            if let Some(act) = on_open_jump {
                ui.on_touch(num_btn, act, PressStyle::InvertBinary);
            }

            // Right arrow (`56x56` KS1 / `48x48` KPW6)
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

/// Centered full-width wrapper around [`pager`] used strictly for internal
/// group paging (`‹ g / G ›`) inside the C4 [`jump_list`] popup.
pub fn pager_centered<A: Clone>(
    ui: &mut Ui<'_, A>,
    current_page: usize,
    total_pages: usize,
    on_prev: Option<A>,
    on_next: Option<A>,
) -> NodeId {
    if total_pages <= 1 {
        return ui.spacer(Size::Fixed(0), Size::Fixed(0));
    }
    let t = *ui.theme();
    ui.hstack(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.touch))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        |ui| {
            pager(
                ui,
                &PagerModel {
                    current_page,
                    total_pages,
                    jump_open: false,
                    on_prev,
                    on_open_jump: None,
                    on_next,
                },
            );
        },
    )
}

/// One row entry inside C4 [`jump_list`] (L4).
#[derive(Clone)]
pub struct JumpPageEntry<'a, A> {
    /// 1-based page number.
    pub page: usize,
    /// Actual item range shown on that page under the current sort
    /// (e.g. "第 1–14 章" or "4 条").
    pub range_label: &'a str,
    pub on_select: A,
}

/// C4 · Downward-opening page jump list (L4): `360 / 300` wide, `6 / 5` rows
/// per group screen (`56 / 48` high), current page inverted with
/// `>= inverted_text_inset` (P16), and internal group pager `‹ g / G ›` at the
/// bottom when more pages exist (no scrolling, P5/P6).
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
                    pager_centered(ui, g, total_groups, on_prev_group, on_next_group);
                }
            });
        },
    )
}

/// C4 · Modal backdrop anchoring [`jump_list`] **downward** from `anchor_top`,
/// with its right edge aligned at `right_inset` from the screen's right edge
/// (matching the head-row pager's right edge per `03-components.md` §C4).
#[allow(clippy::too_many_arguments)]
pub fn jump_list_overlay<A: Clone>(
    ui: &mut Ui<'_, A>,
    anchor_top: u16,
    right_inset: u16,
    entries: &[JumpPageEntry<'_, A>],
    current_page: usize,
    group_page: usize,
    on_prev_group: Option<A>,
    on_next_group: Option<A>,
    on_dismiss: Option<A>,
    strings: &ListKitStrings,
) -> NodeId {
    let t = *ui.theme();
    modal_backdrop(ui, on_dismiss, |ui| {
        ui.vstack(
            LayoutStyle::fill()
                .with_padding(Edges::new(anchor_top, right_inset, 0, t.margin))
                .with_align(Align::End)
                .with_justify(Justify::Start),
            |ui| {
                jump_list(
                    ui,
                    entries,
                    current_page,
                    group_page,
                    on_prev_group,
                    on_next_group,
                    strings,
                );
            },
        );
    })
}

/// Trailing status column for C6 [`chapter_row`] (L6).
#[derive(Clone, Debug)]
pub enum ChapterTrailing<'a, A = ()> {
    None,
    Text(&'a str),
    DownloadIcon,
    /// Interactive touch-sized download icon button (on Detail rows outside
    /// batch mode).
    DownloadButton(A),
    /// Lock icon alone (e.g. comic/book drawer without price).
    LockOnly,
    /// Lock icon + price label (e.g. `30 币`).
    LockWithPrice(&'a str),
}

/// Data model for C6 [`chapter_row`] (L6, always single-line everywhere per
/// `03-components.md` §C6).
pub struct ChapterRowModel<'a, A> {
    pub index_label: &'a str,
    pub title: &'a str,
    /// Optional inline current-chapter reading position (e.g. `"读到 60%"`),
    /// rendered on the same line immediately before the trailing status.
    pub progress_label: Option<&'a str>,
    pub is_current: bool,
    pub is_read: bool,
    pub has_bookmark: bool,
    pub trailing: ChapterTrailing<'a, A>,
    /// Batch-selection mode (`Some(selected)` replaces index with a square box:
    /// outline = unselected, solid = selected, no checkmark per P14).
    pub batch_selected: Option<bool>,
    pub enabled: bool,
    /// Explicit row height (`72 / 52` on Detail, `60 / 52` in Reader drawer).
    /// When `None`, defaults to `theme.row_height` (`60 / 52`).
    pub row_height: Option<u16>,
    pub on_tap: Option<A>,
}

/// C6 · Single-line chapter list row (L6): current chapter uses a `6px
/// accent_bg` left bar + bold title (no checkmark, P14); read rows use
/// `secondary` text; batch mode replaces the index with a square box (outline =
/// unselected, solid = selected) and suppresses per-row download triggers.
pub fn chapter_row<A: Clone>(ui: &mut Ui<'_, A>, model: &ChapterRowModel<'_, A>) -> NodeId {
    chapter_row_with_padding(ui, model, 0)
}

/// Variant of [`chapter_row`] with horizontal inner padding `pad_x` so full-
/// bleed containers (e.g. Reader TOC drawer) keep the `6px` current-chapter bar
/// and bottom hairline flush edge-to-edge while aligning text to `pad_x`.
pub fn chapter_row_with_padding<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &ChapterRowModel<'_, A>,
    pad_x: u16,
) -> NodeId {
    let t = *ui.theme();
    let row_h = model.row_height.unwrap_or(t.row_height).max(t.touch);
    let in_batch = model.batch_selected.is_some();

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

    // Suppress per-row download triggers during batch-selection mode (`S-*-B3`).
    let download_btn_action = match &model.trailing {
        ChapterTrailing::DownloadButton(act) if model.enabled && !in_batch => Some(act.clone()),
        _ => None,
    };

    let bar_w = t.current_chapter_bar_width;
    // Always preserve a clear white gap between the `6px` current-chapter bar
    // and the chapter index / batch checkbox (`S-*-B3-CatalogSelect`, `I3-BookDetail`).
    let content_left_pad = if pad_x > 0 {
        pad_x.saturating_sub(bar_w).max(10)
    } else {
        12
    };
    let content_right_pad = if download_btn_action.is_some() {
        0
    } else {
        pad_x
    };

    ui.vstack(LayoutStyle::fill_width().with_height(Size::Fixed(row_h)), |ui| {
        ui.hstack(
            LayoutStyle::fill()
                .with_align(Align::Center)
                .with_gap(0),
            |ui| {
                let main_row = ui.panel(
                    LayoutStyle::fill(),
                    BoxStyle::solid(t.palette.paper),
                    |ui| {
                        ui.hstack(
                            LayoutStyle::fill().with_align(Align::Center).with_gap(0),
                            |ui| {
                                // Left 6px current-chapter indicator bar flush at `x=0`.
                                ui.panel(
                                    LayoutStyle::default()
                                        .with_width(Size::Fixed(bar_w))
                                        .with_height(Size::Flex(1)),
                                    if model.is_current {
                                        BoxStyle::solid(t.palette.accent_bg)
                                    } else {
                                        BoxStyle::default()
                                    },
                                    |_| {},
                                );

                                ui.hstack(
                                    LayoutStyle::fill()
                                        .with_padding(Edges::new(
                                            0,
                                            content_right_pad,
                                            0,
                                            content_left_pad,
                                        ))
                                        .with_align(Align::Center)
                                        .with_gap(t.gap_sm),
                                    |ui| {
                                        // Index (left-aligned) or batch square box (no checkmark).
                                        if let Some(checked) = model.batch_selected {
                                            let (bg, border) = if !model.enabled {
                                                (t.palette.paper, t.palette.line)
                                            } else if checked {
                                                (t.palette.accent_bg, t.palette.accent_bg)
                                            } else {
                                                (t.palette.paper, t.palette.ink)
                                            };
                                            ui.panel(
                                                LayoutStyle::fixed(22, 22),
                                                BoxStyle::bordered(
                                                    Some(bg),
                                                    border,
                                                    t.control_border,
                                                )
                                                .with_surface_class(SurfaceClass::Binary),
                                                |_| {},
                                            );
                                        } else if !model.index_label.is_empty() {
                                            ui.panel(
                                                LayoutStyle::fixed(
                                                    32,
                                                    row_h.saturating_sub(t.rule_width),
                                                )
                                                .with_align(Align::Start)
                                                .with_justify(Justify::Center),
                                                BoxStyle::default(),
                                                |ui| {
                                                    ui.text(
                                                        model.index_label,
                                                        TextStyle::new(t.meta_size, meta_color)
                                                            .with_align(TextAlign::Left)
                                                            .with_max_lines(1),
                                                    );
                                                },
                                            );
                                        }

                                        // Single-line title + inline trailing bookmark mark (right beside title!).
                                        let long_title = model.title.chars().count() > 14;
                                        ui.hstack(
                                            LayoutStyle::fill_width()
                                                .with_align(Align::Center)
                                                .with_gap(6),
                                            |ui| {
                                                if model.has_bookmark && !long_title {
                                                    ui.text(
                                                        model.title,
                                                        TextStyle::new(t.body_size, title_color)
                                                            .with_bold(model.is_current)
                                                            .with_max_lines(1),
                                                    );
                                                    ui.icon(
                                                        IconId::Bookmark,
                                                        t.meta_size + 2,
                                                        title_color,
                                                        true,
                                                    );
                                                    ui.spacer(Size::Flex(1), Size::Fixed(1));
                                                } else {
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
                                                }
                                            },
                                        );

                                        // Inline current-chapter progress + trailing status.
                                        let prog = model.progress_label.filter(|s| !s.is_empty());
                                        match &model.trailing {
                                            ChapterTrailing::None
                                            | ChapterTrailing::DownloadButton(_) => {
                                                if let Some(p) = prog {
                                                    ui.text(
                                                        p,
                                                        TextStyle::new(t.meta_size, meta_color)
                                                            .with_align(TextAlign::Right)
                                                            .with_max_lines(1),
                                                    );
                                                }
                                            }
                                            ChapterTrailing::Text(txt) => {
                                                let combined = match prog {
                                                    Some(p) if !txt.is_empty() => {
                                                        format!("{p} · {txt}")
                                                    }
                                                    Some(p) => p.to_owned(),
                                                    None => (*txt).to_owned(),
                                                };
                                                if !combined.is_empty() {
                                                    ui.text(
                                                        &combined,
                                                        TextStyle::new(t.meta_size, meta_color)
                                                            .with_align(TextAlign::Right)
                                                            .with_max_lines(1),
                                                    );
                                                }
                                            }
                                            ChapterTrailing::DownloadIcon => {
                                                if let Some(p) = prog {
                                                    ui.text(
                                                        p,
                                                        TextStyle::new(t.meta_size, meta_color)
                                                            .with_align(TextAlign::Right)
                                                            .with_max_lines(1),
                                                    );
                                                }
                                                if !in_batch {
                                                    ui.icon(
                                                        IconId::Download,
                                                        t.icon_size,
                                                        meta_color,
                                                        false,
                                                    );
                                                }
                                            }
                                            ChapterTrailing::LockOnly => {
                                                ui.icon(
                                                    IconId::Lock,
                                                    t.meta_size + 3,
                                                    meta_color,
                                                    false,
                                                );
                                            }
                                            ChapterTrailing::LockWithPrice(price) => {
                                                ui.hstack(
                                                    LayoutStyle::default()
                                                        .with_align(Align::Center)
                                                        .with_gap(4),
                                                    |ui| {
                                                        ui.icon(
                                                            IconId::Lock,
                                                            t.meta_size + 3,
                                                            meta_color,
                                                            false,
                                                        );
                                                        if !price.is_empty() {
                                                            ui.text(
                                                                price,
                                                                TextStyle::new(
                                                                    t.meta_size,
                                                                    meta_color,
                                                                )
                                                                .with_max_lines(1),
                                                            );
                                                        }
                                                    },
                                                );
                                            }
                                        }
                                    },
                                );
                            },
                        );
                    },
                );

                if model.enabled
                    && let Some(act) = &model.on_tap
                {
                    ui.on_touch(main_row, act.clone(), PressStyle::InvertBinary);
                }

                if let Some(dl_act) = download_btn_action {
                    if pad_x > 0 {
                        ui.panel(
                            LayoutStyle::default().with_padding(Edges::new(0, pad_x, 0, 0)),
                            BoxStyle::solid(t.palette.paper),
                            |ui| {
                                icon_button(ui, IconId::Download, false, dl_act);
                            },
                        );
                    } else {
                        icon_button(ui, IconId::Download, false, dl_act);
                    }
                }
            },
        );
        ui.panel(
            LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
            BoxStyle::solid(t.palette.weak_line),
            |_| {},
        );
    })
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

/// C7 · Comic episode grid cell (L7, `74 / 60` high, `2px` frame): single-line
/// episode label, top-right lock or bookmark mark, bottom-right **solid corner
/// triangle** (`18 / 14` legs, flush inside frame) when downloaded, optional
/// `4px` bottom progress bar, current `6px` left bar + bold, batch-selected full
/// inversion.
pub fn episode_cell<A: Clone>(ui: &mut Ui<'_, A>, model: &EpisodeCellModel<'_, A>) -> NodeId {
    let t = *ui.theme();
    let (bg, border, fg) = if !model.enabled {
        (t.palette.paper, t.palette.line, t.palette.disabled)
    } else if model.batch_selected {
        (t.palette.accent_bg, t.palette.accent_bg, t.palette.accent_fg)
    } else if model.is_locked {
        (t.palette.paper, t.palette.line, t.palette.secondary)
    } else if model.is_current {
        (t.palette.paper, t.palette.ink, t.palette.ink)
    } else if model.is_read {
        (t.palette.paper, t.palette.ink, t.palette.secondary)
    } else {
        (t.palette.paper, t.palette.ink, t.palette.ink)
    };

    let cell = ui.panel(
        LayoutStyle::fill_width().with_height(Size::Fixed(t.episode_cell_height)),
        BoxStyle::bordered(Some(bg), border, t.control_border)
            .with_surface_class(SurfaceClass::Binary),
        |ui| {
            ui.zstack(LayoutStyle::fill(), |ui| {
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
                                .with_justify(Justify::Center),
                            |ui| {
                                ui.text(
                                    model.label,
                                    TextStyle::new(t.caption_size, fg)
                                        .with_bold(model.is_current || model.batch_selected)
                                        .with_align(TextAlign::Center)
                                        .with_max_lines(1),
                                );
                            },
                        );
                    });

                    if let Some(ratio) = model.download_progress {
                        ui.progress_bar(
                            ratio.clamp(0.0, 1.0),
                            LayoutStyle::fill_width().with_height(Size::Fixed(4)),
                            fg,
                            t.palette.pale,
                            None,
                        );
                    }
                });

                // Top-right corner mark: Lock (locked) or filled Bookmark.
                if model.is_locked || model.has_bookmark {
                    ui.vstack(
                        LayoutStyle::fill()
                            .with_padding(Edges::all(4))
                            .with_align(Align::End)
                            .with_justify(Justify::Start),
                        |ui| {
                            if model.is_locked {
                                ui.icon(IconId::Lock, 14, fg, false);
                            } else if model.has_bookmark {
                                ui.icon(IconId::Bookmark, 14, fg, true);
                            }
                        },
                    );
                }

                // Bottom-right solid corner triangle for downloaded episodes (03 §C7).
                if model.is_downloaded && model.download_progress.is_none() {
                    let tri_color = if !model.enabled {
                        t.palette.line
                    } else if model.batch_selected {
                        t.palette.accent_fg
                    } else {
                        t.palette.ink
                    };
                    ui.vstack(
                        LayoutStyle::fill()
                            .with_align(Align::End)
                            .with_justify(Justify::End),
                        |ui| {
                            ui.corner_triangle(t.episode_downloaded_corner, tri_color);
                        },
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

/// Data model for C8 [`bookmark_row_with_undo`] (L8) supporting in-place
/// `已删除 · 恢复` undo (`03-components.md` §C8).
pub struct BookmarkRowModel<'a, A> {
    pub excerpt: &'a str,
    pub location_meta: &'a str,
    /// When `true`, renders outline bookmark + disabled excerpt + `已删除` +
    /// `恢复` text button, with row navigation turned off.
    pub deleted: bool,
    /// Optional explicit row height (`72 / 52` on Detail, `60 / 52` in Drawer).
    pub row_height: Option<u16>,
    pub on_jump: Option<A>,
    pub on_delete: Option<A>,
    pub on_restore: Option<A>,
}

/// C8 · Single-line bookmark row (L8) with in-place undo delete (`已删除 · 恢复`).
pub fn bookmark_row_with_undo<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &BookmarkRowModel<'_, A>,
    strings: &ListKitStrings,
) -> NodeId {
    bookmark_row_with_undo_padding(ui, model, 0, strings)
}

/// Variant of [`bookmark_row_with_undo`] with horizontal inner padding `pad_x`
/// so full-bleed drawers keep row dividers edge-to-edge while aligning text.
pub fn bookmark_row_with_undo_padding<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &BookmarkRowModel<'_, A>,
    pad_x: u16,
    strings: &ListKitStrings,
) -> NodeId {
    let t = *ui.theme();
    let row_h = model.row_height.unwrap_or(t.row_height).max(t.touch);
    let icon_color = if model.deleted {
        t.palette.disabled
    } else {
        t.palette.ink
    };
    let excerpt_color = if model.deleted {
        t.palette.disabled
    } else {
        t.palette.ink
    };
    let meta_color = if model.deleted {
        t.palette.disabled
    } else {
        t.palette.muted
    };
    let meta_text = if model.deleted {
        strings.bookmark_deleted.as_str()
    } else {
        model.location_meta
    };

    ui.vstack(LayoutStyle::fill_width().with_height(Size::Fixed(row_h)), |ui| {
        ui.hstack(
            LayoutStyle::fill()
                .with_padding(Edges::new(0, pad_x.saturating_sub(8), 0, pad_x))
                .with_align(Align::Center)
                .with_gap(t.gap_sm),
            |ui| {
                let jump_area = ui.panel(
                    LayoutStyle::fill(),
                    BoxStyle::solid(t.palette.paper),
                    |ui| {
                        ui.hstack(
                            LayoutStyle::fill()
                                .with_align(Align::Center)
                                .with_gap(t.gap_sm),
                            |ui| {
                                ui.icon(
                                    IconId::Bookmark,
                                    t.meta_size + 3,
                                    icon_color,
                                    !model.deleted,
                                );
                                ui.text_with_layout(
                                    model.excerpt,
                                    TextStyle::new(t.body_size, excerpt_color).with_max_lines(1),
                                    LayoutStyle::fill_width(),
                                );
                                if !meta_text.is_empty() {
                                    ui.text(
                                        meta_text,
                                        TextStyle::new(t.meta_size, meta_color)
                                            .with_align(TextAlign::Right)
                                            .with_max_lines(1),
                                    );
                                }
                            },
                        );
                    },
                );
                if !model.deleted {
                    if let Some(jump_act) = &model.on_jump {
                        ui.on_touch(jump_area, jump_act.clone(), PressStyle::InvertBinary);
                    }
                    if let Some(del_act) = &model.on_delete {
                        icon_button(ui, IconId::Trash, false, del_act.clone());
                    }
                } else if let Some(restore_act) = &model.on_restore {
                    let restore_btn = ui.panel(
                        LayoutStyle::default()
                            .with_width(Size::Min(if t.scribe { 66 } else { 56 }))
                            .with_height(Size::Fixed(t.touch))
                            .with_padding(Edges::new(0, 0, 0, t.gap_sm))
                            .with_align(Align::End)
                            .with_justify(Justify::Center),
                        BoxStyle::solid(t.palette.paper).with_surface_class(SurfaceClass::Binary),
                        |ui| {
                            ui.text(
                                &strings.bookmark_restore,
                                TextStyle::new(t.caption_size, t.palette.ink)
                                    .with_align(TextAlign::Right)
                                    .with_max_lines(1),
                            );
                        },
                    );
                    ui.on_touch(restore_btn, restore_act.clone(), PressStyle::InvertBinary);
                }
            },
        );
        ui.panel(
            LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
            BoxStyle::solid(t.palette.weak_line),
            |_| {},
        );
    })
}

/// C8 · Convenience single-line bookmark row without undo state.
#[allow(clippy::too_many_arguments)]
pub fn bookmark_row<A: Clone>(
    ui: &mut Ui<'_, A>,
    excerpt: &str,
    location_meta: &str,
    row_height: Option<u16>,
    on_jump: A,
    on_delete: A,
) -> NodeId {
    let t = *ui.theme();
    let row_h = row_height.unwrap_or(t.row_height).max(t.touch);
    ui.vstack(LayoutStyle::fill_width().with_height(Size::Fixed(row_h)), |ui| {
        ui.hstack(
            LayoutStyle::fill()
                .with_align(Align::Center)
                .with_gap(t.gap_sm),
            |ui| {
                let jump_area = ui.panel(
                    LayoutStyle::fill(),
                    BoxStyle::solid(t.palette.paper),
                    |ui| {
                        ui.hstack(
                            LayoutStyle::fill()
                                .with_align(Align::Center)
                                .with_gap(t.gap_sm),
                            |ui| {
                                ui.icon(IconId::Bookmark, t.meta_size + 3, t.palette.ink, true);
                                ui.text_with_layout(
                                    excerpt,
                                    TextStyle::new(t.body_size, t.palette.ink).with_max_lines(1),
                                    LayoutStyle::fill_width(),
                                );
                                if !location_meta.is_empty() {
                                    ui.text_with_layout(
                                        location_meta,
                                        TextStyle::new(t.meta_size, t.palette.muted)
                                            .with_align(TextAlign::Right)
                                            .with_max_lines(1),
                                        LayoutStyle::default()
                                            .with_width(Size::Max(if t.scribe { 180 } else { 156 })),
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

/// Data model for C9 [`book_search_hit_row`] (L9, `03-components.md` §C9).
pub struct BookSearchHitRowModel<'a, A> {
    pub chapter: &'a str,
    pub page_label: &'a str,
    pub prefix: &'a str,
    pub matched: &'a str,
    pub suffix: &'a str,
    pub on_tap: A,
}

/// C9 · In-book search result row (L9):
/// - **KS1**: `88px` high, left column `176px` (`chapter` 17px `ink` +
///   `page_label` 15px `muted`), gap `24px`, right 2-line excerpt (`20px`, line
///   height 1.5) with **bold** keyword (never inverted in lists per P14).
/// - **KPW6**: `84px` high, top 2-line excerpt (`17px`, line height 1.4) with
///   **bold** keyword, bottom `"{chapter} · {page_label}"` (`13px muted`).
pub fn book_search_hit_row<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &BookSearchHitRowModel<'_, A>,
) -> NodeId {
    let t = *ui.theme();
    let max_lead_chars: usize = if t.scribe { 18 } else { 14 };
    let trimmed_prefix = trim_lead_chars(model.prefix, max_lead_chars);
    let prefix_chars = trimmed_prefix.chars().count();
    let match_chars = model.matched.chars().count();
    let excerpt = format!("{trimmed_prefix}{}{}", model.matched, model.suffix);
    let bold_start = prefix_chars.min(u16::MAX as usize) as u16;
    let bold_end = prefix_chars
        .saturating_add(match_chars)
        .min(u16::MAX as usize) as u16;

    let mut excerpt_style = TextStyle::new(t.body_size, t.palette.ink)
        .with_max_lines(2)
        .with_line_height_pct(if t.scribe { 150 } else { 140 });
    if bold_end > bold_start {
        excerpt_style = excerpt_style.with_bold_char_range(bold_start, bold_end);
    }

    ui.vstack(
        LayoutStyle::fill_width().with_height(Size::Fixed(t.book_search_row_height)),
        |ui| {
            let row = ui.panel(
                LayoutStyle::fill().with_padding(Edges::vh(0, t.margin)),
                BoxStyle::solid(t.palette.paper),
                |ui| {
                    if t.scribe {
                        ui.hstack(
                            LayoutStyle::fill()
                                .with_align(Align::Center)
                                .with_gap(24),
                            |ui| {
                                ui.vstack(
                                    LayoutStyle::default()
                                        .with_width(Size::Fixed(t.book_search_chapter_col_width))
                                        .with_justify(Justify::Center)
                                        .with_gap(4),
                                    |ui| {
                                        ui.text(
                                            model.chapter,
                                            TextStyle::new(t.caption_size, t.palette.ink)
                                                .with_max_lines(1),
                                        );
                                        if !model.page_label.is_empty() {
                                            ui.text(
                                                model.page_label,
                                                TextStyle::new(t.meta_size, t.palette.muted)
                                                    .with_max_lines(1),
                                            );
                                        }
                                    },
                                );
                                ui.text_with_layout(
                                    &excerpt,
                                    excerpt_style,
                                    LayoutStyle::fill_width(),
                                );
                            },
                        );
                    } else {
                        let loc = if model.page_label.is_empty() {
                            model.chapter.to_owned()
                        } else {
                            format!("{} · {}", model.chapter, model.page_label)
                        };
                        ui.vstack(
                            LayoutStyle::fill()
                                .with_justify(Justify::Center)
                                .with_gap(4),
                            |ui| {
                                ui.text_with_layout(
                                    &excerpt,
                                    excerpt_style,
                                    LayoutStyle::fill_width(),
                                );
                                ui.text(
                                    &loc,
                                    TextStyle::new(t.meta_size, t.palette.muted).with_max_lines(1),
                                );
                            },
                        );
                    }
                },
            );
            ui.on_touch(row, model.on_tap.clone(), PressStyle::InvertBinary);
            ui.panel(
                LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                BoxStyle::solid(t.palette.weak_line),
                |_| {},
            );
        },
    )
}

fn trim_lead_chars(prefix: &str, max_chars: usize) -> String {
    let count = prefix.chars().count();
    if count <= max_chars {
        return prefix.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let tail: String = prefix.chars().skip(count - keep).collect();
    format!("…{tail}")
}

/// Grid-only shelf cover card (`154x206` KS1 / `172x228` KPW6, fixed row height
/// `285 / 295` so covers in a row always share their top edge, dashed
/// placeholder when cover is absent, at most one top-right square badge,
/// `<= 2`-line title, single subtitle line that ellipsizes author/source first
/// and never truncates progress per `05-pages.md` §1).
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
        LayoutStyle::fixed(cover_w, t.shelf_row_height)
            .with_align(Align::Start)
            .with_justify(Justify::Start)
            .with_gap(6),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            // Even-pixel cover box (P8) with optional single top-right badge.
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
                        BoxStyle::dashed(Some(t.palette.paper), t.palette.line, t.control_border),
                        |ui| {
                            ui.icon(IconId::Book, t.icon_size + 8, t.palette.muted, false);
                        },
                    );
                }

                if let Some(badge_text) = badge
                    && !badge_text.is_empty()
                {
                    // Flush top-right corner badge (`top=0, right=0` inside frame,
                    // crisp black ground + white text + 1px white separator so it
                    // stays high-contrast against dark covers & `#111` dark mode too).
                    let badge_bg = crate::types::Gray::BLACK;
                    let badge_fg = crate::types::Gray::WHITE;
                    ui.vstack(
                        LayoutStyle::fill()
                            .with_padding(Edges::all(t.rule_width))
                            .with_align(Align::End)
                            .with_justify(Justify::Start),
                        |ui| {
                            ui.panel(
                                LayoutStyle::default()
                                    .with_padding(Edges::vh(3, 6))
                                    .with_align(Align::Center)
                                    .with_justify(Justify::Center),
                                BoxStyle::bordered(
                                    Some(badge_bg),
                                    crate::types::Gray::WHITE,
                                    t.rule_width,
                                )
                                .with_surface_class(SurfaceClass::Binary),
                                |ui| {
                                    ui.text(
                                        badge_text,
                                        TextStyle::new(t.meta_size, badge_fg)
                                            .with_bold(true)
                                            .with_max_lines(1),
                                    );
                                },
                            );
                        },
                    );
                }
            });

            ui.text_with_layout(
                title,
                TextStyle::new(t.caption_size, t.palette.ink)
                    .with_bold(true)
                    .with_max_lines(2),
                LayoutStyle::fill_width(),
            );
            if let Some(sub) = subtitle
                && !sub.is_empty()
            {
                // 05 §1: Single compact left-aligned line; ellipsize author/source
                // first ONLY when it would overflow `cover_w`, never cutting progress.
                let display_sub = fit_shelf_subtitle(sub, cover_w, t.meta_size);
                ui.text_with_layout(
                    &display_sub,
                    TextStyle::new(t.meta_size, t.palette.muted).with_max_lines(1),
                    LayoutStyle::fill_width(),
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

fn estimate_sub_px(s: &str, font_px: u16) -> u16 {
    let mut units = 0u32;
    for ch in s.chars() {
        units += if ch.is_ascii() { 6 } else { 10 };
    }
    (units * u32::from(font_px)).div_ceil(10) as u16
}

fn fit_shelf_subtitle(sub: &str, max_w: u16, font_px: u16) -> String {
    if estimate_sub_px(sub, font_px) <= max_w {
        return sub.to_owned();
    }
    let Some((lead, progress)) = sub.rsplit_once(" · ") else {
        return sub.to_owned();
    };
    let tail = format!("… · {progress}");
    let tail_w = estimate_sub_px(&tail, font_px);
    if tail_w >= max_w {
        return progress.to_owned();
    }
    let lead_budget = max_w - tail_w;
    let mut kept = String::new();
    let mut used = 0u16;
    for ch in lead.chars() {
        let cw = if ch.is_ascii() {
            (u32::from(font_px) * 6).div_ceil(10) as u16
        } else {
            font_px
        };
        if used.saturating_add(cw) > lead_budget {
            break;
        }
        kept.push(ch);
        used = used.saturating_add(cw);
    }
    if kept.is_empty() {
        progress.to_owned()
    } else {
        format!("{kept}{tail}")
    }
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
