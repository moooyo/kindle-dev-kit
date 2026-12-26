//! Shared Book / Comic Detail page (`05-pages.md` §4: `KS1-I3-BookDetail`,
//! `KS1-I4-ComicDetail`, `KPW6-I3-BookDetail`, `KPW6-I4-ComicDetail`,
//! `S-*-B1..B6`, 2026-12-25 handoff).
//!
//! - Separate `KPW6-I5-Catalog` has been removed: both KS1 and KPW6 perform
//!   filtering, sorting, paging, and batch caching directly on the Detail page.
//! - **Head-row paging (P13)**: inline `pager` sits inside `list_toolbar` left
//!   of the sort button; `jump_list` opens **downward** right-aligned to the
//!   pager; zero bottom pager.
//! - **Densities**:
//!   - Text chapters: KS1 `14 x 72` single-line rows, KPW6 `8 x 52`.
//!   - Comic episodes: **4 columns on both KS1 (`48/page`, `74` high) and KPW6
//!     (`24/page`, `60` high)** with solid bottom-right downloaded corner
//!     triangles.
//! - **Batch mode (`B3`)**: `selection_bar` replaces the **whole page header**
//!   on both KS1 and KPW6, disables the detail page's own buttons in place, and
//!   keeps the toolbar active (with `书签` hidden by host filter list).
//! - **Bookmarks (`B4`)**: in-place soft-delete `已删除 · 恢复` undo row (C8).

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::theme::ThemeMetrics;
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, GrayImageRef, ImageFit, Justify, LayoutStyle, PressStyle, Size,
    TextAlign, TextStyle,
};
use kindle_eink_ui::widgets::{
    BookmarkRowModel, ButtonVariant, ChapterRowModel, EpisodeCellModel, HeaderAction,
    JumpPageEntry, PagerModel, SelectionBarModel, action_button_styled,
    bookmark_row_with_undo_padding, chapter_row_with_padding, empty_state_text_only, episode_cell,
    jump_list_overlay, list_toolbar, list_toolbar_with_padding, modal_backdrop, modal_dialog,
    page_header_multi, selection_bar, status_bar,
};
use kindle_hw::status::SystemStatusSnapshot;

use crate::chrome::render_toast_overlay_at;
use crate::frame::AppKind;
use crate::i18n::ShellStrings;

/// Canonical chapter rows per page on the Detail page (`14` KS1 / `8` KPW6).
pub const fn detail_chapters_per_page(theme: &ThemeMetrics) -> usize {
    if theme.scribe { 14 } else { 8 }
}

/// Canonical episode-grid columns (`4` on both KS1 and KPW6, 2026-12-25).
pub const fn detail_episode_grid_cols(_theme: &ThemeMetrics) -> u16 {
    4
}

/// Canonical episodes per page on Comic Detail (`48` KS1 / `24` KPW6).
pub const fn detail_episodes_per_page(theme: &ThemeMetrics) -> usize {
    if theme.scribe { 48 } else { 24 }
}

/// One bookmark row inside Detail when the Bookmarks filter is active, with
/// C8 in-place soft-delete / restore undo support (`S-*-B4-CatalogBm`).
#[derive(Clone)]
pub struct DetailBookmarkItem<'a, A> {
    pub excerpt: &'a str,
    pub location_meta: &'a str,
    pub deleted: bool,
    pub on_jump: Option<A>,
    pub on_delete: Option<A>,
    pub on_restore: Option<A>,
}

/// Active catalog content rendered inside [`render_work_detail_page`].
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
    /// Optional `0..=100` progress bar beneath the reading position line (`4px` high).
    pub position_progress: Option<u8>,

    /// Primary button (`继续阅读` / `开始阅读`).
    pub primary_label: &'a str,
    pub on_primary: A,

    /// Secondary shelf/follow toggle (`加入书架` / `已在书架` or `追漫` / `已追漫`,
    /// fixed width per P15; `add` is bold secondary, `in` is regular secondary).
    pub in_shelf: bool,
    pub on_toggle_shelf: A,

    /// Optional batch-cache / download button; when `None`, the shelf button
    /// spans the full secondary area (`S-*-B2-DetailSlots`).
    pub on_enter_cache: Option<A>,

    pub synopsis_preview: &'a str,
    pub on_open_synopsis: A,
    /// Full synopsis modal text; when `Some`, renders the synopsis modal dialog.
    pub synopsis_modal_text: Option<&'a str>,
    pub on_close_synopsis: Option<A>,

    /// `2..=4` bottom key-value meta rows on KS1 (label, value).
    pub meta_rows: &'a [(&'a str, &'a str)],

    /// `0..=4` filter tabs (e.g. 全部 / 未读 / 已缓存 / 书签; host omits `书签`
    /// while `batch_bar.is_some()`).
    pub filters: &'a [(&'a str, A)],
    pub active_filter: usize,
    /// `None` hides sort button (mandatory under Bookmarks filter); when `None`
    /// under Bookmarks, the sort slot width stays reserved so the pager never
    /// shifts horizontally (`05 §4`).
    pub sort: Option<(bool, A)>,

    /// Active batch selection bar — replaces the **whole page header** on both
    /// KS1 and KPW6 (`S-*-B3-CatalogSelect`).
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
/// stacked hero + list, 2026-12-25 handoff).
pub fn render_work_detail_page<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: &WorkDetailModel<'_, A>,
    strings: &ShellStrings,
) {
    let t = *ui.theme();
    let in_batch = model.batch_bar.is_some();
    let controls_enabled = !in_batch;

    let page_title = match model.kind {
        AppKind::Text => strings.detail.book_title.as_str(),
        AppKind::Comic => strings.detail.comic_title.as_str(),
    };
    let shelf_label = match (model.kind, model.in_shelf) {
        (AppKind::Text, false) => strings.detail.add_shelf.as_str(),
        (AppKind::Text, true) => strings.detail.in_shelf.as_str(),
        (AppKind::Comic, false) => strings.detail.add_follow.as_str(),
        (AppKind::Comic, true) => strings.detail.in_follow.as_str(),
    };
    // `加入书架` / `追漫` is bold secondary (`SecondaryBold`); `已在书架` /
    // `已追漫` is regular secondary (`Secondary`). Neither is inverted (P15).
    let shelf_variant = if model.in_shelf {
        ButtonVariant::Secondary
    } else {
        ButtonVariant::SecondaryBold
    };
    let cache_label = match model.kind {
        AppKind::Text => strings.detail.cache.as_str(),
        AppKind::Comic => strings.detail.download.as_str(),
    };

    let mut right_actions = Vec::new();
    if let Some(on_more) = &model.on_open_more {
        right_actions.push(HeaderAction::Icon {
            icon: IconId::More,
            active: model.more_open,
            inverted: model.more_open,
            action: on_more.clone(),
        });
    }

    let filter_tab_w = if t.scribe { 64 } else { 56 };
    let sort_slot_w = if t.scribe { 104 } else { 88 };
    let is_bookmarks = matches!(model.catalog, DetailCatalogContent::Bookmarks(_));
    let reserve_sort_slot = model.sort.is_some() || is_bookmarks;

    let toolbar_pager = (model.total_pages > 1).then(|| PagerModel {
        current_page: model.current_page,
        total_pages: model.total_pages,
        jump_open: model.jump_open,
        on_prev: model.on_prev_page.clone(),
        on_open_jump: model.on_toggle_jump.clone(),
        on_next: model.on_next_page.clone(),
    });

    ui.zstack(LayoutStyle::fill(), |ui| {
        ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
            status_bar(ui, model.status);

            // Batch `selection_bar` replaces the WHOLE page header on both KS1 & KPW6 (`B3`).
            if let Some(batch) = &model.batch_bar {
                selection_bar(ui, batch, &strings.ui.list);
            } else {
                page_header_multi(
                    ui,
                    page_title,
                    Some((IconId::Back, model.on_back.clone())),
                    &right_actions,
                );
            }

            if t.scribe {
                // KS1: Merged two-column detail + catalog (`240px` left + `36px` gap + `582px` right).
                ui.hstack(
                    LayoutStyle::fill()
                        .with_padding(Edges::new(24, t.margin, t.gap_md, t.margin))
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
                                render_position_block(
                                    ui,
                                    model.position_label,
                                    model.position_pct,
                                    model.position_progress,
                                );

                                // Primary button spanning left column (disabled in batch mode).
                                action_button_styled(
                                    ui,
                                    model.primary_label,
                                    None,
                                    ButtonVariant::Primary,
                                    controls_enabled,
                                    Some(t.detail_cover_width),
                                    controls_enabled.then(|| model.on_primary.clone()),
                                );

                                // Secondary row: 2 equal buttons (`114 + 12 + 114`) or 1 full-column button.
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
                                                controls_enabled,
                                                Some(half_w),
                                                controls_enabled
                                                    .then(|| model.on_toggle_shelf.clone()),
                                            );
                                            action_button_styled(
                                                ui,
                                                cache_label,
                                                Some(IconId::Download),
                                                ButtonVariant::Secondary,
                                                controls_enabled,
                                                Some(half_w),
                                                controls_enabled.then(|| on_cache.clone()),
                                            );
                                        },
                                    );
                                } else {
                                    action_button_styled(
                                        ui,
                                        shelf_label,
                                        None,
                                        shelf_variant,
                                        controls_enabled,
                                        Some(t.detail_cover_width),
                                        controls_enabled.then(|| model.on_toggle_shelf.clone()),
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
                                                .with_max_lines(6),
                                        );
                                    },
                                );
                                ui.on_touch(
                                    syn,
                                    model.on_open_synopsis.clone(),
                                    PressStyle::InvertBinary,
                                );

                                ui.spacer(Size::Fixed(1), Size::Flex(1));

                                // Bottom 2..=4 meta key-value table (`30px` rows with subtle hairlines).
                                if !model.meta_rows.is_empty() {
                                    for &(k, v) in model.meta_rows.iter().take(4) {
                                        ui.panel(
                                            LayoutStyle::fill_width()
                                                .with_height(Size::Fixed(t.rule_width)),
                                            BoxStyle::solid(t.palette.weak_line),
                                            |_| {},
                                        );
                                        ui.hstack(
                                            LayoutStyle::fill_width()
                                                .with_height(Size::Fixed(30))
                                                .with_align(Align::Center)
                                                .with_justify(Justify::SpaceBetween)
                                                .with_gap(t.gap_sm),
                                            |ui| {
                                                ui.text(
                                                    k,
                                                    TextStyle::new(t.meta_size, t.palette.muted)
                                                        .with_max_lines(1),
                                                );
                                                ui.text(
                                                    v,
                                                    TextStyle::new(
                                                        t.meta_size,
                                                        t.palette.secondary,
                                                    )
                                                    .with_align(TextAlign::Right)
                                                    .with_max_lines(1),
                                                );
                                            },
                                        );
                                    }
                                }
                            },
                        );

                        // Right column (`582px`): toolbar (filters + inline pager + sort) + catalog.
                        ui.vstack(LayoutStyle::fill(), |ui| {
                            if !model.filters.is_empty()
                                || model.sort.is_some()
                                || toolbar_pager.is_some()
                            {
                                list_toolbar(
                                    ui,
                                    model.filters,
                                    model.active_filter,
                                    filter_tab_w,
                                    toolbar_pager.as_ref(),
                                    model.sort.clone(),
                                    reserve_sort_slot,
                                    &strings.ui.list,
                                );
                            }
                            render_catalog_body(ui, &model.catalog, true, strings);
                        });
                    },
                );
            } else {
                // KPW6: Compact hero (`132x176`) + 2-line 48px synopsis + toolbar + list (no bottom pager).
                ui.vstack(LayoutStyle::fill(), |ui| {
                    ui.vstack(
                        LayoutStyle::fill_width()
                            .with_padding(Edges::new(16, t.margin, 0, t.margin))
                            .with_gap(16),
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
                                            ui.vstack(
                                                LayoutStyle::fill_width().with_gap(4),
                                                |ui| {
                                                    ui.text(
                                                        model.title,
                                                        TextStyle::new(
                                                            t.heading_size,
                                                            t.palette.ink,
                                                        )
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
                                                    if !model.meta_rows.is_empty() {
                                                        let compact_meta: String = model
                                                            .meta_rows
                                                            .iter()
                                                            .take(3)
                                                            .map(|&(_, v)| v)
                                                            .collect::<Vec<_>>()
                                                            .join(" · ");
                                                        if !compact_meta.is_empty() {
                                                            ui.text(
                                                                &compact_meta,
                                                                TextStyle::new(
                                                                    t.meta_size,
                                                                    t.palette.muted,
                                                                )
                                                                .with_max_lines(1),
                                                            );
                                                        }
                                                    }
                                                    render_position_block(
                                                        ui,
                                                        model.position_label,
                                                        model.position_pct,
                                                        model.position_progress,
                                                    );
                                                },
                                            );
                                            ui.hstack(
                                                LayoutStyle::fill_width().with_gap(t.gap_sm),
                                                |ui| {
                                                    // Exact KPW6 hero buttons: primary flex + shelf 88 + cache 92.
                                                    let primary_w =
                                                        if model.on_enter_cache.is_some() {
                                                            252
                                                        } else {
                                                            352
                                                        };
                                                    action_button_styled(
                                                        ui,
                                                        model.primary_label,
                                                        None,
                                                        ButtonVariant::Primary,
                                                        controls_enabled,
                                                        Some(primary_w),
                                                        controls_enabled
                                                            .then(|| model.on_primary.clone()),
                                                    );
                                                    action_button_styled(
                                                        ui,
                                                        shelf_label,
                                                        None,
                                                        shelf_variant,
                                                        controls_enabled,
                                                        Some(88),
                                                        controls_enabled
                                                            .then(|| model.on_toggle_shelf.clone()),
                                                    );
                                                    if let Some(on_cache) = &model.on_enter_cache {
                                                        action_button_styled(
                                                            ui,
                                                            cache_label,
                                                            Some(IconId::Download),
                                                            ButtonVariant::Secondary,
                                                            controls_enabled,
                                                            Some(92),
                                                            controls_enabled
                                                                .then(|| on_cache.clone()),
                                                        );
                                                    }
                                                },
                                            );
                                        },
                                    );
                                },
                            );

                            // Full-width 2-line 48px tappable synopsis row (`KPW6-I3-BookDetail`).
                            let syn = ui.panel(
                                LayoutStyle::fill_width()
                                    .with_height(Size::Fixed(48))
                                    .with_align(Align::Start)
                                    .with_justify(Justify::Center),
                                BoxStyle::solid(t.palette.paper),
                                |ui| {
                                    ui.text(
                                        model.synopsis_preview,
                                        TextStyle::new(t.meta_size, t.palette.secondary)
                                            .with_max_lines(2),
                                    );
                                },
                            );
                            ui.on_touch(
                                syn,
                                model.on_open_synopsis.clone(),
                                PressStyle::InvertBinary,
                            );
                        },
                    );

                    // Toolbar (`y = 360..408`): filters + inline pager + sort + full-bleed 1px ink rule.
                    ui.panel(
                        LayoutStyle::fill_width().with_padding(Edges::new(16, 0, 0, 0)),
                        BoxStyle::solid(t.palette.paper),
                        |ui| {
                            if !model.filters.is_empty()
                                || model.sort.is_some()
                                || toolbar_pager.is_some()
                            {
                                list_toolbar_with_padding(
                                    ui,
                                    model.filters,
                                    model.active_filter,
                                    filter_tab_w,
                                    toolbar_pager.as_ref(),
                                    model.sort.clone(),
                                    reserve_sort_slot,
                                    t.margin,
                                    &strings.ui.list,
                                );
                            }
                        },
                    );

                    render_catalog_body(ui, &model.catalog, false, strings);
                });
            }
        });

        // Full synopsis modal dialog (CTA = `知道了`, `05 §4`).
        if let Some(full_syn) = model.synopsis_modal_text {
            let close_act = model.on_close_synopsis.clone();
            modal_backdrop(ui, close_act.clone(), |ui| {
                modal_dialog(
                    ui,
                    &strings.detail.synopsis,
                    full_syn,
                    close_act.map(|a| (strings.common.got_it.as_str(), a)),
                    None,
                );
            });
        }

        // Downward jump list directly under the toolbar, right-aligned to the pager (`S-*-B6-CatalogJump`).
        if model.jump_open && !model.jump_entries.is_empty() {
            let anchor_top = if t.scribe {
                t.status_height + t.header_height + 24 + t.touch
            } else {
                // status(32) + header(56) + top(16) + cover(176) + gap(16) + syn(48) + gap(16) + toolbar(48) = 408
                t.status_height + t.header_height + 16 + t.detail_cover_height + 16 + 48 + 16 + t.touch
            };
            let right_inset = if reserve_sort_slot {
                t.margin.saturating_add(sort_slot_w)
            } else {
                t.margin
            };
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

        // No bottom pager: toast floats 40px above the screen bottom edge (`03 §E1`).
        render_toast_overlay_at(ui, model.toast_msg, 0);
    });
}

fn render_position_block<A>(
    ui: &mut Ui<'_, A>,
    label: Option<&str>,
    pct: Option<&str>,
    progress: Option<u8>,
) {
    let t = *ui.theme();
    if label.is_none() && pct.is_none() && progress.is_none() {
        return;
    }
    ui.vstack(LayoutStyle::fill_width().with_gap(6), |ui| {
        if label.is_some() || pct.is_some() {
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween)
                    .with_gap(t.gap_sm),
                |ui| {
                    if let Some(pos) = label {
                        ui.text_with_layout(
                            pos,
                            TextStyle::new(t.meta_size, t.palette.secondary).with_max_lines(1),
                            LayoutStyle::fill_width(),
                        );
                    }
                    if let Some(p) = pct {
                        ui.text(
                            p,
                            TextStyle::new(t.meta_size, t.palette.ink)
                                .with_bold(true)
                                .with_align(TextAlign::Right)
                                .with_max_lines(1),
                        );
                    }
                },
            );
        }
        if let Some(p) = progress {
            let track = if t.dark_surface {
                t.palette.line
            } else {
                t.palette.pale
            };
            ui.progress_bar(
                (p.min(100) as f32) / 100.0,
                LayoutStyle::fill_width().with_height(Size::Fixed(4)),
                t.palette.ink,
                track,
                None,
            );
        }
    });
}

fn render_detail_cover<A>(ui: &mut Ui<'_, A>, cover: Option<&GrayImageRef>, w: u16, h: u16) {
    let t = *ui.theme();
    if let Some(img) = cover {
        ui.panel(
            LayoutStyle::fixed(w, h),
            BoxStyle::bordered(None, t.palette.ink, t.rule_width),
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
    scribe_right_col: bool,
    strings: &ShellStrings,
) {
    let t = *ui.theme();
    let pad_x = if scribe_right_col { 0 } else { t.margin };
    match catalog {
        DetailCatalogContent::Chapters(rows) => {
            if rows.is_empty() {
                empty_state_text_only(ui, &strings.detail.empty_chapters);
            } else {
                // On KPW6, render full-bleed rows with inner `pad_x = t.margin` so
                // hairlines span edge-to-edge and `6px` current-chapter bar sits
                // at `x=0` while index/checkbox aligns flush with `全部` (`x=t.margin`).
                ui.vstack(LayoutStyle::fill(), |ui| {
                    for row in *rows {
                        chapter_row_with_padding(ui, row, pad_x);
                    }
                });
            }
        }
        DetailCatalogContent::Episodes(cells) => {
            if cells.is_empty() {
                empty_state_text_only(ui, &strings.detail.empty_episodes);
            } else {
                let cols = detail_episode_grid_cols(&t);
                let (top_pad, gap) = if t.scribe { (22, 10) } else { (16, 8) };
                ui.panel(
                    LayoutStyle::fill().with_padding(Edges::new(top_pad, pad_x, 0, pad_x)),
                    BoxStyle::solid(t.palette.paper),
                    |ui| {
                        ui.grid_with_gaps(cols, gap, gap, LayoutStyle::fill_width(), |ui| {
                            for cell in *cells {
                                episode_cell(ui, cell);
                            }
                        });
                    },
                );
            }
        }
        DetailCatalogContent::Bookmarks(items) => {
            if items.is_empty() {
                empty_state_text_only(ui, &strings.detail.empty_bookmarks);
            } else {
                ui.vstack(LayoutStyle::fill(), |ui| {
                    for bm in *items {
                        bookmark_row_with_undo_padding(
                            ui,
                            &BookmarkRowModel {
                                excerpt: bm.excerpt,
                                location_meta: bm.location_meta,
                                deleted: bm.deleted,
                                row_height: Some(t.detail_chapter_row_height),
                                on_jump: bm.on_jump.clone(),
                                on_delete: bm.on_delete.clone(),
                                on_restore: bm.on_restore.clone(),
                            },
                            pad_x,
                            &strings.ui.list,
                        );
                    }
                });
            }
        }
    }
}
