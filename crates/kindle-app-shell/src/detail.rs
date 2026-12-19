//! Shared Book / Comic Detail & Catalog pages (`05-pages.md` §4:
//! `KS1-I3-BookDetail`, `KS1-I4-ComicDetail`, `KPW6-I3-BookDetail`,
//! `KPW6-I4-ComicDetail`, `KPW6-I5-Catalog`).
//!
//! - **KS1**: Detail and catalog are merged into one two-column page (left
//!   `240px` cover `240x320` + title/author/position/actions/synopsis/2..=4
//!   meta rows; gap `36px`; right `582px` toolbar or batch selection bar +
//!   `13 x 72` two-line chapter rows or comic episode grid + in-list pager).
//! - **KPW6**: Detail page (`132x176` left cover + right info/actions + 1-line
//!   synopsis + toolbar + `7 x 52` single-line rows + pager) plus a dedicated
//!   full-width [`render_catalog_page`] (`KPW6-I5-Catalog`).

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::theme::ThemeMetrics;
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, GrayImageRef, ImageFit, Justify, LayoutStyle, PressStyle, Size,
    TextAlign, TextStyle,
};
use kindle_eink_ui::widgets::{
    ButtonVariant, ChapterRowModel, EpisodeCellModel, HeaderAction, JumpPageEntry,
    SelectionBarModel, action_button, action_button_styled, bookmark_row, chapter_row, empty_state,
    episode_cell, jump_list, list_toolbar, modal_backdrop, modal_dialog, pager, page_header_multi,
    selection_bar, status_bar,
};
use kindle_hw::status::SystemStatusSnapshot;

use crate::chrome::render_toast_overlay_at;
use crate::frame::AppKind;
use crate::i18n::ShellStrings;

/// Canonical chapter rows per page on the Detail page (`13` KS1 / `7` KPW6).
pub const fn detail_chapters_per_page(theme: &ThemeMetrics) -> usize {
    if theme.scribe { 13 } else { 7 }
}

/// Canonical episode-grid columns (`4` KS1 right column / `3` KPW6).
pub const fn detail_episode_grid_cols(theme: &ThemeMetrics) -> u16 {
    if theme.scribe { 4 } else { 3 }
}

/// One bookmark row inside Detail/Catalog when the Bookmarks filter is active.
#[derive(Clone)]
pub struct DetailBookmarkItem<'a, A> {
    pub excerpt: &'a str,
    pub location_meta: &'a str,
    pub on_jump: A,
    pub on_delete: A,
}

/// Active catalog content rendered inside Detail or Catalog pages.
pub enum DetailCatalogContent<'a, A> {
    Chapters(&'a [ChapterRowModel<'a, A>]),
    Episodes(&'a [EpisodeCellModel<'a, A>]),
    Bookmarks(&'a [DetailBookmarkItem<'a, A>]),
}

/// Complete declarative data model for [`render_work_detail_page`].
pub struct WorkDetailModel<'a, A> {
    pub kind: AppKind,
    pub status: &'a SystemStatusSnapshot,
    pub on_back: A,
    pub on_open_more: Option<A>,
    pub more_open: bool,

    pub cover: Option<GrayImageRef>,
    pub title: &'a str,
    pub author: &'a str,
    /// Left reading position label (e.g. `"读到 第十章"`).
    pub position_label: Option<&'a str>,
    /// Right bold percentage label (e.g. `"39%"`).
    pub position_pct: Option<&'a str>,

    /// Primary button (`继续阅读` / `开始阅读`).
    pub primary_label: &'a str,
    pub on_primary: A,

    /// Secondary shelf toggle (`加入书架` <-> `已在书架`, fixed width per P15).
    pub in_shelf: bool,
    pub on_toggle_shelf: A,

    /// Optional batch-cache button; when `None`, the shelf button spans the
    /// full secondary area (`S-*-B2-DetailSlots`).
    pub on_enter_cache: Option<A>,

    pub synopsis_preview: &'a str,
    pub on_open_synopsis: A,
    /// Full synopsis modal text; when `Some`, renders the synopsis modal dialog.
    pub synopsis_modal_text: Option<&'a str>,
    pub on_close_synopsis: Option<A>,

    /// `2..=4` bottom key-value meta rows on KS1 (label, value).
    pub meta_rows: &'a [(&'a str, &'a str)],

    /// `0..=4` filter tabs (e.g. 全部 / 未读 / 已缓存 / 书签).
    pub filters: &'a [(&'a str, A)],
    pub active_filter: usize,
    /// `None` hides sort button (mandatory under Bookmarks filter).
    pub sort: Option<(bool, A)>,

    /// Active batch selection bar (replaces toolbar on KS1 / header on KPW6).
    pub batch_bar: Option<SelectionBarModel<A>>,
    pub catalog: DetailCatalogContent<'a, A>,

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
    pub toast_msg: Option<&'a str>,
}

/// Render the shared Book/Comic Detail page (`KS1` merged two-column or `KPW6`
/// stacked hero + list).
pub fn render_work_detail_page<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &WorkDetailModel<'_, A>,
    strings: &ShellStrings,
) {
    let t = *ui.theme();
    let page_title = match model.kind {
        AppKind::Text => strings.detail.book_title.as_str(),
        AppKind::Comic => strings.detail.comic_title.as_str(),
    };
    let shelf_label = if model.in_shelf {
        strings.detail.in_shelf.as_str()
    } else {
        strings.detail.add_shelf.as_str()
    };
    // Keep the Primary CTA (`Continue / Start Reading`) visually distinct as the
    // sole solid-black button; the shelf toggle switches label at fixed width (P15).
    let shelf_variant = ButtonVariant::Secondary;
    let mut right_actions = Vec::new();
    if let Some(on_more) = &model.on_open_more {
        right_actions.push(HeaderAction::Icon {
            icon: IconId::More,
            active: model.more_open,
            inverted: model.more_open,
            action: on_more.clone(),
        });
    }

    let filter_tab_w = if t.scribe { 88 } else { 76 };

    ui.zstack(LayoutStyle::fill(), |ui| {
        ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
            status_bar(ui, model.status);
            page_header_multi(
                ui,
                page_title,
                Some((IconId::Back, model.on_back.clone())),
                &right_actions,
            );

            if t.scribe {
                // KS1: Merged two-column detail + catalog (`240px` left + `36px` gap + `582px` right).
                ui.hstack(
                    LayoutStyle::fill()
                        .with_padding(Edges::vh(t.gap_md, t.margin))
                        .with_gap(t.margin),
                    |ui| {
                        // Left column (`240px` = cover width).
                        ui.vstack(
                            LayoutStyle::default()
                                .with_width(Size::Fixed(t.detail_cover_width))
                                .with_height(Size::Flex(1))
                                .with_gap(t.gap_sm),
                            |ui| {
                                render_detail_cover(
                                    ui,
                                    model.cover.as_ref(),
                                    t.detail_cover_width,
                                    t.detail_cover_height,
                                );
                                ui.text(
                                    model.title,
                                    TextStyle::new(t.title_size, t.palette.ink)
                                        .with_bold(true)
                                        .with_max_lines(2),
                                );
                                ui.text(
                                    model.author,
                                    TextStyle::new(t.body_size, t.palette.secondary)
                                        .with_max_lines(1),
                                );
                                if model.position_label.is_some() || model.position_pct.is_some() {
                                    ui.hstack(
                                        LayoutStyle::fill_width()
                                            .with_align(Align::Center)
                                            .with_justify(Justify::SpaceBetween),
                                        |ui| {
                                            if let Some(pos) = model.position_label {
                                                ui.text(
                                                    pos,
                                                    TextStyle::new(
                                                        t.meta_size,
                                                        t.palette.secondary,
                                                    )
                                                    .with_max_lines(1),
                                                );
                                            }
                                            if let Some(pct) = model.position_pct {
                                                ui.text(
                                                    pct,
                                                    TextStyle::new(t.meta_size, t.palette.ink)
                                                        .with_bold(true)
                                                        .with_align(TextAlign::Right)
                                                        .with_max_lines(1),
                                                );
                                            }
                                        },
                                    );
                                }

                                // Primary button spanning left column.
                                action_button_styled(
                                    ui,
                                    model.primary_label,
                                    None,
                                    ButtonVariant::Primary,
                                    true,
                                    Some(t.detail_cover_width),
                                    Some(model.on_primary.clone()),
                                );

                                // Secondary row: 2 equal buttons or 1 full-column button.
                                if let Some(on_cache) = &model.on_enter_cache {
                                    let half_w = (t.detail_cover_width - t.gap_sm) / 2;
                                    ui.hstack(
                                        LayoutStyle::fill_width().with_gap(t.gap_sm),
                                        |ui| {
                                            action_button_styled(
                                                ui,
                                                shelf_label,
                                                None,
                                                shelf_variant,
                                                true,
                                                Some(half_w),
                                                Some(model.on_toggle_shelf.clone()),
                                            );
                                            action_button_styled(
                                                ui,
                                                &strings.detail.cache,
                                                None,
                                                ButtonVariant::Secondary,
                                                true,
                                                Some(half_w),
                                                Some(on_cache.clone()),
                                            );
                                        },
                                    );
                                } else {
                                    action_button_styled(
                                        ui,
                                        shelf_label,
                                        None,
                                        shelf_variant,
                                        true,
                                        Some(t.detail_cover_width),
                                        Some(model.on_toggle_shelf.clone()),
                                    );
                                }

                                // Tappable synopsis block -> opens synopsis dialog.
                                let syn = ui.panel(
                                    LayoutStyle::fill_width()
                                        .with_padding(Edges::vh(t.gap_sm, 0))
                                        .with_gap(4),
                                    BoxStyle::solid(t.palette.paper),
                                    |ui| {
                                        ui.text(
                                            &strings.detail.synopsis,
                                            TextStyle::new(t.caption_size, t.palette.ink)
                                                .with_bold(true)
                                                .with_max_lines(1),
                                        );
                                        ui.text(
                                            model.synopsis_preview,
                                            TextStyle::new(t.meta_size, t.palette.secondary)
                                                .with_max_lines(4),
                                        );
                                    },
                                );
                                ui.on_touch(
                                    syn,
                                    model.on_open_synopsis.clone(),
                                    PressStyle::InvertBinary,
                                );

                                ui.spacer(Size::Fixed(1), Size::Flex(1));

                                // Bottom 2..=4 meta key-value table (`30px` rows).
                                if !model.meta_rows.is_empty() {
                                    ui.panel(
                                        LayoutStyle::fill_width()
                                            .with_height(Size::Fixed(t.rule_width)),
                                        BoxStyle::solid(t.palette.weak_line),
                                        |_| {},
                                    );
                                    for &(k, v) in model.meta_rows.iter().take(4) {
                                        ui.hstack(
                                            LayoutStyle::fill_width()
                                                .with_height(Size::Fixed(30))
                                                .with_align(Align::Center)
                                                .with_gap(t.gap_sm),
                                            |ui| {
                                                ui.text(
                                                    k,
                                                    TextStyle::new(t.meta_size, t.palette.muted)
                                                        .with_max_lines(1),
                                                );
                                                ui.text_with_layout(
                                                    v,
                                                    TextStyle::new(
                                                        t.meta_size,
                                                        t.palette.secondary,
                                                    )
                                                    .with_max_lines(1),
                                                    LayoutStyle::fill_width(),
                                                );
                                            },
                                        );
                                    }
                                }
                            },
                        );

                        // Right column (`582px`): toolbar / batch bar + catalog + pager.
                        ui.vstack(LayoutStyle::fill().with_gap(t.gap_sm), |ui| {
                            if let Some(batch) = &model.batch_bar {
                                selection_bar(ui, batch, &strings.ui.list);
                            } else if !model.filters.is_empty() || model.sort.is_some() {
                                list_toolbar(
                                    ui,
                                    model.filters,
                                    model.active_filter,
                                    filter_tab_w,
                                    model.sort.clone(),
                                    &strings.ui.list,
                                );
                            }
                            render_catalog_body(ui, &model.catalog, true, strings);
                            pager(
                                ui,
                                model.current_page,
                                model.total_pages,
                                model.jump_open,
                                model.on_prev_page.clone(),
                                model.on_toggle_jump.clone(),
                                model.on_next_page.clone(),
                            );
                        });
                    },
                );
            } else {
                // KPW6: Compact hero (`132x176`) + 1-line synopsis + toolbar + list + pager.
                ui.vstack(
                    LayoutStyle::fill()
                        .with_padding(Edges::vh(t.gap_md, t.margin))
                        .with_gap(t.gap_sm),
                    |ui| {
                        ui.hstack(
                            LayoutStyle::fill_width()
                                .with_height(Size::Fixed(t.detail_cover_height))
                                .with_gap(t.gap_md),
                            |ui| {
                                render_detail_cover(
                                    ui,
                                    model.cover.as_ref(),
                                    t.detail_cover_width,
                                    t.detail_cover_height,
                                );
                                ui.vstack(
                                    LayoutStyle::fill().with_justify(Justify::SpaceBetween),
                                    |ui| {
                                        ui.vstack(LayoutStyle::fill_width().with_gap(4), |ui| {
                                            ui.text(
                                                model.title,
                                                TextStyle::new(t.heading_size, t.palette.ink)
                                                    .with_bold(true)
                                                    .with_max_lines(2),
                                            );
                                            ui.text(
                                                model.author,
                                                TextStyle::new(
                                                    t.meta_size,
                                                    t.palette.secondary,
                                                )
                                                .with_max_lines(1),
                                            );
                                            if let Some(pos) = model.position_label {
                                                let line = match model.position_pct {
                                                    Some(pct) => format!("{pos} · {pct}"),
                                                    None => pos.to_owned(),
                                                };
                                                ui.text(
                                                    &line,
                                                    TextStyle::new(t.meta_size, t.palette.muted)
                                                        .with_max_lines(1),
                                                );
                                            }
                                        });
                                        ui.hstack(
                                            LayoutStyle::fill_width().with_gap(t.gap_sm),
                                            |ui| {
                                                action_button(
                                                    ui,
                                                    model.primary_label,
                                                    None,
                                                    true,
                                                    true,
                                                    Some(model.on_primary.clone()),
                                                );
                                                action_button_styled(
                                                    ui,
                                                    shelf_label,
                                                    None,
                                                    shelf_variant,
                                                    true,
                                                    Some(104),
                                                    Some(model.on_toggle_shelf.clone()),
                                                );
                                                if let Some(on_cache) = &model.on_enter_cache {
                                                    action_button(
                                                        ui,
                                                        &strings.detail.cache,
                                                        None,
                                                        false,
                                                        true,
                                                        Some(on_cache.clone()),
                                                    );
                                                }
                                            },
                                        );
                                    },
                                );
                            },
                        );

                        // Full-width 1-line tappable synopsis row.
                        let syn = ui.panel(
                            LayoutStyle::fill_width()
                                .with_height(Size::Fixed(t.touch))
                                .with_align(Align::Start)
                                .with_justify(Justify::Center),
                            BoxStyle::solid(t.palette.paper),
                            |ui| {
                                ui.text(
                                    model.synopsis_preview,
                                    TextStyle::new(t.meta_size, t.palette.secondary)
                                        .with_max_lines(1),
                                );
                            },
                        );
                        ui.on_touch(
                            syn,
                            model.on_open_synopsis.clone(),
                            PressStyle::InvertBinary,
                        );

                        if let Some(batch) = &model.batch_bar {
                            selection_bar(ui, batch, &strings.ui.list);
                        } else if !model.filters.is_empty() || model.sort.is_some() {
                            list_toolbar(
                                ui,
                                model.filters,
                                model.active_filter,
                                filter_tab_w,
                                model.sort.clone(),
                                &strings.ui.list,
                            );
                        }
                        render_catalog_body(ui, &model.catalog, false, strings);
                        pager(
                            ui,
                            model.current_page,
                            model.total_pages,
                            model.jump_open,
                            model.on_prev_page.clone(),
                            model.on_toggle_jump.clone(),
                            model.on_next_page.clone(),
                        );
                    },
                );
            }
        });

        // Full synopsis modal dialog.
        if let Some(full_syn) = model.synopsis_modal_text {
            let close_act = model.on_close_synopsis.clone();
            modal_backdrop(ui, close_act.clone(), |ui| {
                modal_dialog(
                    ui,
                    &strings.detail.synopsis,
                    full_syn,
                    close_act.map(|a| (strings.common.close.as_str(), a)),
                    None,
                );
            });
        }

        // Upward jump list above pager.
        if model.jump_open && !model.jump_entries.is_empty() {
            let bottom_pad = t.touch + t.gap_md;
            modal_backdrop(ui, model.on_toggle_jump.clone(), |ui| {
                ui.vstack(
                    LayoutStyle::fill()
                        .with_padding(Edges::new(0, t.margin, bottom_pad, t.margin))
                        .with_align(Align::Center)
                        .with_justify(Justify::End),
                    |ui| {
                        jump_list(
                            ui,
                            model.jump_entries,
                            model.current_page,
                            model.jump_group_page,
                            model.on_jump_prev_group.clone(),
                            model.on_jump_next_group.clone(),
                            &strings.ui.list,
                        );
                    },
                );
            });
        }

        // Toast floats 24px above pager.
        render_toast_overlay_at(ui, model.toast_msg, t.touch);
    });
}

/// Model for KPW6 full-width Catalog page (`KPW6-I5-Catalog`).
pub struct CatalogPageModel<'a, A> {
    pub status: &'a SystemStatusSnapshot,
    pub book_title: &'a str,
    pub on_back: A,
    pub on_enter_select: Option<A>,
    pub filters: &'a [(&'a str, A)],
    pub active_filter: usize,
    pub sort: Option<(bool, A)>,
    pub batch_bar: Option<SelectionBarModel<A>>,
    pub catalog: DetailCatalogContent<'a, A>,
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
    pub toast_msg: Option<&'a str>,
}

/// Render the KPW6 full-width Catalog page (`KPW6-I5-Catalog`).
pub fn render_catalog_page<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &CatalogPageModel<'_, A>,
    strings: &ShellStrings,
) {
    let t = *ui.theme();
    let header_title = format!("{} · {}", strings.detail.catalog_title, model.book_title);
    let mut right = Vec::new();
    if let Some((asc, on_sort)) = &model.sort {
        let lbl = if *asc {
            strings.ui.list.sort_asc.as_str()
        } else {
            strings.ui.list.sort_desc.as_str()
        };
        right.push(HeaderAction::Text {
            label: lbl,
            icon: Some(IconId::Sort),
            action: on_sort.clone(),
        });
    }
    if let Some(on_sel) = &model.on_enter_select {
        right.push(HeaderAction::Text {
            label: &strings.ui.list.select,
            icon: None,
            action: on_sel.clone(),
        });
    }

    ui.zstack(LayoutStyle::fill(), |ui| {
        ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
            status_bar(ui, model.status);
            if let Some(batch) = &model.batch_bar {
                selection_bar(ui, batch, &strings.ui.list);
            } else {
                page_header_multi(
                    ui,
                    &header_title,
                    Some((IconId::Back, model.on_back.clone())),
                    &right,
                );
            }

            ui.vstack(
                LayoutStyle::fill()
                    .with_padding(Edges::vh(t.gap_sm, t.margin))
                    .with_gap(t.gap_sm),
                |ui| {
                    if !model.filters.is_empty() {
                        list_toolbar(
                            ui,
                            model.filters,
                            model.active_filter,
                            if t.scribe { 88 } else { 76 },
                            None,
                            &strings.ui.list,
                        );
                    }
                    render_catalog_body(ui, &model.catalog, false, strings);
                    pager(
                        ui,
                        model.current_page,
                        model.total_pages,
                        model.jump_open,
                        model.on_prev_page.clone(),
                        model.on_toggle_jump.clone(),
                        model.on_next_page.clone(),
                    );
                },
            );
        });

        if model.jump_open && !model.jump_entries.is_empty() {
            let bottom_pad = t.touch + t.gap_md;
            modal_backdrop(ui, model.on_toggle_jump.clone(), |ui| {
                ui.vstack(
                    LayoutStyle::fill()
                        .with_padding(Edges::new(0, t.margin, bottom_pad, t.margin))
                        .with_align(Align::Center)
                        .with_justify(Justify::End),
                    |ui| {
                        jump_list(
                            ui,
                            model.jump_entries,
                            model.current_page,
                            model.jump_group_page,
                            model.on_jump_prev_group.clone(),
                            model.on_jump_next_group.clone(),
                            &strings.ui.list,
                        );
                    },
                );
            });
        }

        render_toast_overlay_at(ui, model.toast_msg, t.touch);
    });
}

fn render_detail_cover<A>(ui: &mut Ui<'_, A>, cover: Option<&GrayImageRef>, w: u16, h: u16) {
    let t = *ui.theme();
    if let Some(img) = cover {
        ui.panel(
            LayoutStyle::fixed(w, h),
            BoxStyle::bordered(None, t.palette.weak_line, t.rule_width),
            |ui| {
                ui.image(img.clone(), ImageFit::Cover, LayoutStyle::fill());
            },
        );
    } else {
        ui.panel(
            LayoutStyle::fixed(w, h)
                .with_align(Align::Center)
                .with_justify(Justify::Center),
            BoxStyle::dashed(Some(t.palette.paper), t.palette.line, t.rule_width),
            |ui| {
                ui.icon(IconId::Book, t.empty_icon_size, t.palette.muted, false);
            },
        );
    }
}

fn render_catalog_body<A: Clone>(
    ui: &mut Ui<'_, A>,
    catalog: &DetailCatalogContent<'_, A>,
    two_line_bookmarks: bool,
    strings: &ShellStrings,
) {
    let t = *ui.theme();
    match catalog {
        DetailCatalogContent::Chapters(rows) => {
            ui.vstack(LayoutStyle::fill(), |ui| {
                for row in *rows {
                    chapter_row(ui, row);
                }
            });
        }
        DetailCatalogContent::Episodes(cells) => {
            let cols = detail_episode_grid_cols(&t);
            ui.grid_with_gaps(
                cols,
                t.gap_sm,
                t.gap_sm,
                LayoutStyle::fill(),
                |ui| {
                    for cell in *cells {
                        episode_cell(ui, cell);
                    }
                },
            );
        }
        DetailCatalogContent::Bookmarks(items) => {
            if items.is_empty() {
                empty_state(
                    ui,
                    IconId::Bookmark,
                    &strings.detail.bookmarks_empty_title,
                    Some(&strings.detail.bookmarks_empty_desc),
                    None,
                );
            } else {
                ui.vstack(LayoutStyle::fill(), |ui| {
                    for bm in *items {
                        bookmark_row(
                            ui,
                            bm.excerpt,
                            bm.location_meta,
                            two_line_bookmarks,
                            bm.on_jump.clone(),
                            bm.on_delete.clone(),
                        );
                    }
                });
            }
        }
    }
}
