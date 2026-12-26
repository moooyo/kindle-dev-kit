//! Unified Kindle Suite E-ink reader view (`06-reader.md`: `KS1-I6-ReaderText`,
//! `KS1-I7-ReaderComic`, `KPW6-I6-ReaderText`, `KPW6-I7-ReaderComic`).
//!
//! Zero hardcoded UI strings (all labels injected via [`ReaderStrings`], D1=C).
//! Enforces P12 (KPW6 chrome <= 152 text / 208 comic+strip), P13 (no double
//! chin), P18 (no tab press state), P22 (left drawer + bottom settings panels),
//! and P23 (status bar stays in every menu state, hidden in pure immersive
//! reading and lightbox).

use std::sync::Arc;

use kindle_book_kit::{FontChoice, ReaderMargins};
use kindle_comic_kit::ComicFitMode;
use kindle_eink_ui::arena::{NodeId, Ui};
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::theme::ThemeMetrics;
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, ImageFit, Justify, LayoutStyle, PressStyle, RectI32, Size,
    SurfaceClass, TextAlign, TextStyle,
};
use kindle_eink_ui::widgets::{
    BookmarkRowModel, ButtonVariant, ChapterRowModel, ChapterTrailing, JumpPageEntry, PagerModel,
    SegmentMode, StatusBoxButton, StatusBoxMode, action_button, action_button_styled,
    bar_button_fixed, bookmark_row_with_undo_padding, cell_slider, chapter_row_with_padding,
    continuous_slider, continuous_slider_bare, empty_state, icon_button, inline_switch,
    jump_list_overlay, pager, segmented_control_with_mode, status_bar, status_box,
    tab_strip_borderless, toast_overlay, vector_step_button,
};
use kindle_hw::refresh_policy::RefreshPreset;
use kindle_hw::status::SystemStatusSnapshot;
use kindle_imaging::SpatialDither;

use crate::control::{
    ChineseScript, ComicControlState, ComicDirection, ComicLayoutMode, ControlProfile, PanelRow,
    READER_FULL_REFRESH_INTERVALS, ReaderAction, ReaderAppTab, ReaderContentStatus,
    ReaderDrawerState, ReaderDrawerTab, ReaderFontEntry, ReaderFontSource, ReaderMode,
    ReaderPanelTab, TextAlignment, TextControlState, TextOrientation, TocItem,
};
use crate::controller::ReaderController;
use crate::i18n::ReaderStrings;
use crate::scene::{ImageLightboxState, PageScene};

/// Canonical rows per page in the left TOC / Bookmarks drawer (`17` KS1 / `13`
/// KPW6, 2026-12-25 handoff `06-reader.md` §6).
pub const fn reader_drawer_rows_per_page(theme: &ThemeMetrics) -> usize {
    if theme.scribe { 17 } else { 13 }
}

/// Optional contextual data passed into [`render_reader_view_mapped`].
pub struct ReaderRenderExtras<'a> {
    pub status: &'a SystemStatusSnapshot,
    /// Optional author string displayed in the left drawer subtitle.
    pub author: Option<&'a str>,
    /// Optional discovered fonts rendered when the in-panel font picker is open.
    pub discovered_fonts: &'a [ReaderFontEntry],
    /// Optional transient toast message (`40px` above bottom edge when no bar,
    /// `24px` above lowest chrome otherwise).
    pub toast_msg: Option<&'a str>,
    /// In-page content loading / failure status (`R14`, `R15`, `C9`, `C10`).
    pub content_status: ReaderContentStatus,
    /// Optional active search keyword highlighted in place with inverted black
    /// ground / white ink (`S-*-R16-Hit`, zero reflow).
    pub search_highlight: Option<&'a str>,
}

/// Render the unified reader view when the host app's `EinkApp::Action` is
/// [`ReaderAction`] directly.
pub fn render_reader_view(
    ui: &mut Ui<'_, ReaderAction>,
    controller: &ReaderController,
    scene: &PageScene,
    toc: &[TocItem],
    extras: &ReaderRenderExtras<'_>,
    strings: &ReaderStrings,
) -> NodeId {
    render_reader_view_mapped(ui, controller, scene, toc, extras, strings, |a| a)
}

/// Render the unified reader view mapping every [`ReaderAction`] into the host
/// application's `Action` type.
#[allow(clippy::too_many_arguments)]
pub fn render_reader_view_mapped<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    scene: &PageScene,
    toc: &[TocItem],
    extras: &ReaderRenderExtras<'_>,
    strings: &ReaderStrings,
    map_action: F,
) -> NodeId
where
    A: Clone + 'static,
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let is_comic = controller.mode() == ReaderMode::Comic;

    // 1. Lightbox takes over the entire viewport with NO status bar (06 §7).
    if let Some(lb) = controller.lightbox() {
        return render_lightbox_view(ui, lb, strings, map_action);
    }

    // 2. Pure immersive reading: zero-overhead direct scanout for comics,
    //    clean content + muted footer for text (no status bar, P23).
    //    In-page loading/failure status boxes (`R14/R15/C9/C10`) and toasts
    //    overlay cleanly without locking gestures.
    if !controller.is_any_menu_open() {
        let has_status = extras.content_status != ReaderContentStatus::Ready;
        if !has_status && extras.toast_msg.is_none() {
            return render_content_layer(ui, controller, scene, extras.search_highlight, true);
        }
        return ui.zstack(LayoutStyle::fill(), |ui| {
            if has_status {
                // R14/R15/C9/C10: do NOT paint stale page content behind the
                // loading/failure status box; render a clean paper canvas
                // (+ chapter header & footer for Text mode).
                render_status_paper_canvas(ui, controller, &extras.content_status, strings, map_action);
            } else {
                render_content_layer(ui, controller, scene, extras.search_highlight, true);
            }
            toast_overlay(ui, extras.toast_msg, 0);
        });
    }

    // 3. Menu / Panel / Left-Drawer state: status bar stays visible (P23).
    let drawer_open = controller.panel.drawer.is_open();
    let active_panel = controller.panel.active_tab;
    let show_comic_strip = is_comic && !drawer_open && active_panel == ReaderPanelTab::None;
    let toast_obstacle = compute_toast_obstacle_height(&t, controller, show_comic_strip);

    ui.zstack(LayoutStyle::fill(), |ui| {
        // Content layer behind chrome (or clean status canvas when loading/failed).
        if extras.content_status != ReaderContentStatus::Ready {
            render_status_paper_canvas(ui, controller, &extras.content_status, strings, map_action);
        } else {
            render_content_layer(ui, controller, scene, extras.search_highlight, false);
        }

        // Full-screen transparent backdrop behind chrome: tapping page closes
        // bars, panel, and drawer in one step without turning the page (06 §1).
        let backdrop = ui.panel(LayoutStyle::fill(), BoxStyle::default(), |_| {});
        ui.on_touch(backdrop, map_action(ReaderAction::CloseChrome), PressStyle::None);

        if drawer_open {
            // Left drawer mode: status bar stays with a crisp bottom hairline;
            // top & bottom bars are hidden (06 §6, `S-*-R3-Toc`).
            ui.vstack(LayoutStyle::fill(), |ui| {
                status_bar(ui, extras.status);
                ui.panel(
                    LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                    BoxStyle::solid(t.palette.weak_line),
                    |_| {},
                );
                match controller.panel.drawer {
                    ReaderDrawerState::Open(ReaderDrawerTab::Toc) => {
                        render_toc_bookmark_drawer(
                            ui,
                            controller,
                            toc,
                            extras.author,
                            ReaderDrawerTab::Toc,
                            strings,
                            map_action,
                        );
                    }
                    ReaderDrawerState::Open(ReaderDrawerTab::Bookmarks) => {
                        render_toc_bookmark_drawer(
                            ui,
                            controller,
                            toc,
                            extras.author,
                            ReaderDrawerTab::Bookmarks,
                            strings,
                            map_action,
                        );
                    }
                    ReaderDrawerState::Open(ReaderDrawerTab::Custom)
                    | ReaderDrawerState::Closed => {}
                }
            });
        } else {
            // Standard menu / bottom-panel state.
            ui.vstack(
                LayoutStyle::fill().with_justify(Justify::SpaceBetween),
                |ui| {
                    // Top chrome stack: Status bar + Top bar.
                    ui.vstack(LayoutStyle::fill_width(), |ui| {
                        status_bar(ui, extras.status);
                        render_top_bar(ui, controller, map_action);
                    });

                    ui.spacer(Size::Fixed(1), Size::Flex(1));

                    // Bottom chrome stack: (optional panel OR comic chapter strip) + single bottom bar.
                    ui.vstack(LayoutStyle::fill_width(), |ui| {
                        if active_panel != ReaderPanelTab::None {
                            render_bottom_panel(
                                ui,
                                controller,
                                extras.discovered_fonts,
                                strings,
                                map_action,
                            );
                        } else if show_comic_strip {
                            render_comic_chapter_strip(ui, controller, strings, map_action);
                        }
                        render_bottom_bar(ui, controller, strings, map_action);
                    });
                },
            );
        }

        // Obstacle-aware toast (`24px` above bottom bar / strip / open panel, 06 §10).
        toast_overlay(ui, extras.toast_msg, toast_obstacle);
    })
}

/// Reusable left-docked reader drawer shell (`463px` KS1 / `538px` KPW6, inner
/// margin `24 / 20`, `2px accent_bg` right border, transparent right dismiss
/// strip). Outer container is full-bleed so tab hairlines, row dividers, and
/// the `6px` current-chapter bar span edge-to-edge (`x=0..drawer_w`), while
/// header and row contents align to `pad_x`.
pub fn render_reader_left_drawer<A: Clone>(
    ui: &mut Ui<'_, A>,
    title: &str,
    subtitle: &str,
    on_close: A,
    body: impl FnOnce(&mut Ui<'_, A>),
) -> NodeId {
    let t = *ui.theme();
    let drawer_w = t.reader_drawer_width();
    let pad_x = if t.scribe { 24 } else { t.margin };

    ui.hstack(LayoutStyle::fill(), |ui| {
        ui.panel(
            LayoutStyle::default()
                .with_width(Size::Fixed(drawer_w))
                .with_height(Size::Flex(1)),
            BoxStyle::solid(t.palette.paper),
            |ui| {
                ui.hstack(LayoutStyle::fill(), |ui| {
                    ui.vstack(LayoutStyle::fill(), |ui| {
                        // Drawer header: title + subtitle + close `×` aligned to `pad_x`.
                        ui.hstack(
                            LayoutStyle::fill_width()
                                .with_padding(Edges::new(
                                    t.gap_md,
                                    pad_x.saturating_sub(10),
                                    t.gap_sm,
                                    pad_x,
                                ))
                                .with_align(Align::Center)
                                .with_justify(Justify::SpaceBetween)
                                .with_gap(t.gap_sm),
                            |ui| {
                                ui.vstack(LayoutStyle::fill_width().with_gap(4), |ui| {
                                    ui.text(
                                        title,
                                        TextStyle::new(t.title_size, t.palette.ink)
                                            .with_bold(true)
                                            .with_max_lines(1),
                                    );
                                    if !subtitle.is_empty() {
                                        ui.text(
                                            subtitle,
                                            TextStyle::new(t.caption_size, t.palette.secondary)
                                                .with_max_lines(1),
                                        );
                                    }
                                });
                                icon_button(ui, IconId::Close, false, on_close.clone());
                            },
                        );

                        body(ui);
                    });
                    // 2px `accent_bg` right edge separating drawer from visible page strip.
                    ui.panel(
                        LayoutStyle::default()
                            .with_width(Size::Fixed(t.popup_border))
                            .with_height(Size::Flex(1)),
                        BoxStyle::solid(t.palette.accent_bg),
                        |_| {},
                    );
                });
            },
        );

        // Right visible page strip: tapping closes the entire reader menu (06 §6).
        let dismiss_strip = ui.panel(LayoutStyle::fill(), BoxStyle::default(), |_| {});
        ui.on_touch(dismiss_strip, on_close, PressStyle::None);
    })
}

fn compute_toast_obstacle_height(
    t: &ThemeMetrics,
    controller: &ReaderController,
    show_comic_strip: bool,
) -> u16 {
    if controller.panel.drawer.is_open() {
        // Drawer uses head-row paging (no bottom pager), so toast floats 40px from edge.
        return 0;
    }
    match controller.panel.active_tab {
        ReaderPanelTab::None => {
            if show_comic_strip {
                t.toolbar_height + t.touch + t.gap_sm
            } else {
                t.toolbar_height
            }
        }
        ReaderPanelTab::Display => t.toolbar_height + if t.scribe { 380 } else { 320 },
        ReaderPanelTab::ModeSettings => t.toolbar_height + if t.scribe { 440 } else { 380 },
        ReaderPanelTab::App(idx) => {
            let rows = controller
                .panel
                .app_config
                .tabs
                .get(idx)
                .map_or(1, |tab| tab.rows.len()) as u16;
            t.toolbar_height + rows * (t.touch + t.gap_md) + 28
        }
    }
}

fn render_status_paper_canvas<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    status: &ReaderContentStatus,
    strings: &ReaderStrings,
    map_action: F,
) where
    A: Clone,
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let is_comic = controller.mode() == ReaderMode::Comic;
    let page_num = controller.page_index() + 1;

    let (mode, title, detail, buttons): (
        StatusBoxMode,
        String,
        Option<&str>,
        Vec<StatusBoxButton<'_, A>>,
    ) = match status {
        ReaderContentStatus::Ready => return,
        ReaderContentStatus::Loading {
            detail,
            cancellable,
        } => {
            let title = if is_comic {
                strings.loading_page(page_num)
            } else {
                strings.loading_chapter.clone()
            };
            let mut btns = Vec::new();
            if *cancellable {
                btns.push(StatusBoxButton {
                    label: &strings.cancel,
                    primary: false,
                    action: map_action(ReaderAction::CancelLoading),
                });
            }
            (StatusBoxMode::Waiting, title, detail.as_deref(), btns)
        }
        ReaderContentStatus::Failed { detail } => {
            let title = if is_comic {
                strings.failed_page(page_num)
            } else {
                strings.failed_chapter.clone()
            };
            let mut btns = Vec::new();
            if let Some(src_lbl) = controller.panel.app_config.source_label.as_deref()
                && !src_lbl.is_empty()
            {
                btns.push(StatusBoxButton {
                    label: src_lbl,
                    primary: false,
                    action: map_action(ReaderAction::SwitchSource),
                });
            }
            btns.push(StatusBoxButton {
                label: &strings.retry,
                primary: true,
                action: map_action(ReaderAction::RetryLoad),
            });
            (StatusBoxMode::Failed, title, detail.as_deref(), btns)
        }
    };

    ui.panel(
        LayoutStyle::fill(),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            if is_comic {
                // Comic `C9`/`C10`: pure paper ground + centered status box (`560 / 556` wide).
                ui.vstack(
                    LayoutStyle::fill()
                        .with_align(Align::Center)
                        .with_justify(Justify::Center),
                    |ui| {
                        status_box(
                            ui,
                            mode,
                            &title,
                            detail,
                            &buttons,
                            Some(t.status_box_comic_width),
                        );
                    },
                );
            } else {
                // Text `R14`/`R15`: pure paper ground + chapter heading at top
                // + status box at `(64, 168)` KS1 / `(40, 136)` KPW6 + quiet footer.
                let margins = match &controller.panel.profile {
                    ControlProfile::Text(txt) => txt.margins,
                    ControlProfile::Comic(_) => ReaderMargins::for_profile(t.profile),
                };
                let box_w = (t.logical_width as u16)
                    .saturating_sub(margins.left)
                    .saturating_sub(margins.right);
                let footer_pct = format!("{}%", controller.progress_percent());
                let footer_pad_bottom: u16 = if t.scribe { 14 } else { 10 };

                ui.vstack(
                    LayoutStyle::fill().with_justify(Justify::SpaceBetween),
                    |ui| {
                        ui.vstack(
                            LayoutStyle::fill_width()
                                .with_padding(Edges::new(
                                    margins.top,
                                    margins.right,
                                    0,
                                    margins.left,
                                ))
                                .with_gap(if t.scribe { 40 } else { 28 }),
                            |ui| {
                                if !controller.chapter_title().is_empty() {
                                    ui.text(
                                        controller.chapter_title(),
                                        TextStyle::new(t.title_size, t.palette.ink)
                                            .with_bold(true)
                                            .with_max_lines(1),
                                    );
                                }
                                status_box(ui, mode, &title, detail, &buttons, Some(box_w));
                            },
                        );

                        ui.hstack(
                            LayoutStyle::fill_width()
                                .with_height(Size::Fixed(24 + footer_pad_bottom))
                                .with_padding(Edges::new(
                                    0,
                                    margins.right,
                                    footer_pad_bottom,
                                    margins.left,
                                ))
                                .with_align(Align::Center)
                                .with_justify(Justify::SpaceBetween),
                            |ui| {
                                ui.text_with_layout(
                                    controller.chapter_title(),
                                    TextStyle::new(t.meta_size, t.palette.muted).with_max_lines(1),
                                    LayoutStyle::fill_width(),
                                );
                                ui.text(
                                    &footer_pct,
                                    TextStyle::new(t.meta_size, t.palette.muted)
                                        .with_align(TextAlign::Right)
                                        .with_max_lines(1),
                                );
                            },
                        );
                    },
                );
            }
        },
    );
}

fn render_content_layer<A>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    scene: &PageScene,
    search_highlight: Option<&str>,
    show_immersive_footer: bool,
) -> NodeId {
    let t = *ui.theme();
    match scene {
        PageScene::FullBleedRaster(img) => {
            ui.image(img.clone(), ImageFit::Stretch, LayoutStyle::fill())
        }
        PageScene::Composite(orig_comp) => {
            let highlighted_owned = search_highlight
                .filter(|kw| !kw.trim().is_empty())
                .map(|kw| orig_comp.with_search_highlight(kw, t.palette.accent_bg, t.palette.accent_fg));
            let comp = highlighted_owned.as_ref().unwrap_or(orig_comp);
            let margins = match &controller.panel.profile {
                ControlProfile::Text(txt) => txt.margins,
                ControlProfile::Comic(_) => ReaderMargins::for_profile(t.profile),
            };
            let page_bounds = RectI32::new(
                i32::from(margins.left),
                i32::from(margins.top),
                (t.logical_width as i32 - i32::from(margins.left) - i32::from(margins.right))
                    .max(1),
                (t.logical_height as i32 - i32::from(margins.top) - i32::from(margins.bottom))
                    .max(1),
            );
            let _ = page_bounds;
            let ink_overlays: Arc<[kindle_eink_ui::types::InkStrokeOverlay]> =
                if comp.ink_strokes.is_empty() {
                    Arc::from([])
                } else {
                    comp.ink_strokes
                        .iter()
                        .map(|st| kindle_eink_ui::types::InkStrokeOverlay {
                            is_eraser: st.tool == kindle_eink_ui::stylus::StylusTool::Rubber,
                            width_px: f32::from(st.width_tenths_px) / 10.0,
                            points: st
                                .points
                                .iter()
                                .map(|pt| (pt.x_norm, pt.y_norm, pt.pressure))
                                .collect(),
                        })
                        .collect::<Vec<_>>()
                        .into()
                };

            let footer_pct = format!("{}%", controller.progress_percent());
            // Keep the paper fill and `rich_text_page_with_ink` geometry strictly
            // invariant between immersive reading and chrome-open states so the
            // 64x64 tile differ only marks the top/bottom chrome bands (< 25%)
            // when toggling reader menus.
            ui.zstack(LayoutStyle::fill(), |ui| {
                ui.panel(
                    LayoutStyle::fill().with_padding(Edges::new(
                        margins.top,
                        margins.right,
                        margins.bottom,
                        margins.left,
                    )),
                    BoxStyle::solid(t.palette.paper),
                    |ui| {
                        ui.rich_text_page_with_ink(
                            Arc::clone(&comp.source),
                            Arc::clone(&comp.page),
                            comp.layout_config,
                            comp.font,
                            t.palette.ink,
                            Some(t.palette.paper),
                            Arc::clone(&comp.spans),
                            Arc::clone(&comp.inline_images),
                            ink_overlays,
                            LayoutStyle::fill(),
                        );
                    },
                );
                if show_immersive_footer {
                    let footer_pad_bottom: u16 = if t.scribe { 14 } else { 10 };
                    ui.vstack(
                        LayoutStyle::fill().with_justify(Justify::End),
                        |ui| {
                            ui.hstack(
                                LayoutStyle::fill_width()
                                    .with_height(Size::Fixed(24 + footer_pad_bottom))
                                    .with_padding(Edges::new(
                                        0,
                                        margins.right,
                                        footer_pad_bottom,
                                        margins.left,
                                    ))
                                    .with_align(Align::Center)
                                    .with_justify(Justify::SpaceBetween),
                                |ui| {
                                    ui.text_with_layout(
                                        controller.chapter_title(),
                                        TextStyle::new(t.meta_size, t.palette.muted)
                                            .with_max_lines(1),
                                        LayoutStyle::fill_width(),
                                    );
                                    ui.text(
                                        &footer_pct,
                                        TextStyle::new(t.meta_size, t.palette.muted)
                                            .with_align(TextAlign::Right)
                                            .with_max_lines(1),
                                    );
                                },
                            );
                        },
                    );
                }
            })
        }
    }
}

/// Top bar (`72 / 60`, `2px ink` bottom border): `Back` · 2-line title/subtitle
/// · conditional `Search` (when `app_config.search`) · `Bookmark` toggle. No pills.
fn render_top_bar<A, F>(ui: &mut Ui<'_, A>, controller: &ReaderController, map_action: F)
where
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let subtitle = match controller.mode() {
        ReaderMode::Text => {
            if controller.chapter_title().is_empty() {
                format!("{}%", controller.progress_percent())
            } else {
                format!(
                    "{} · {}%",
                    controller.chapter_title(),
                    controller.progress_percent()
                )
            }
        }
        ReaderMode::Comic => {
            let page_str = format!(
                "{} / {}",
                controller.page_index() + 1,
                controller.page_count().max(1)
            );
            if controller.chapter_title().is_empty() {
                page_str
            } else {
                format!("{} · {page_str}", controller.chapter_title())
            }
        }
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
                            .with_gap(t.gap_sm),
                        |ui| {
                            ui.hstack(
                                LayoutStyle::fill_width()
                                    .with_align(Align::Center)
                                    .with_gap(t.gap_sm),
                                |ui| {
                                    icon_button(
                                        ui,
                                        IconId::Back,
                                        false,
                                        map_action(ReaderAction::Back),
                                    );
                                    ui.vstack(
                                        LayoutStyle::fill_width()
                                            .with_justify(Justify::Center)
                                            .with_gap(2),
                                        |ui| {
                                            ui.text(
                                                controller.title(),
                                                TextStyle::new(t.heading_size, t.palette.ink)
                                                    .with_bold(true)
                                                    .with_max_lines(1),
                                            );
                                            ui.text(
                                                &subtitle,
                                                TextStyle::new(t.meta_size, t.palette.secondary)
                                                    .with_max_lines(1),
                                            );
                                        },
                                    );
                                },
                            );

                            ui.hstack(
                                LayoutStyle::default()
                                    .with_align(Align::Center)
                                    .with_gap(t.gap_sm),
                                |ui| {
                                    if controller.panel.app_config.search {
                                        icon_button(
                                            ui,
                                            IconId::Search,
                                            false,
                                            map_action(ReaderAction::OpenInBookSearch),
                                        );
                                    }
                                    icon_button(
                                        ui,
                                        IconId::Bookmark,
                                        controller.is_current_bookmarked(),
                                        map_action(ReaderAction::ToggleBookmark),
                                    );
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
    );
}

/// Single reader bottom bar (`74 / 64`, `3..=5` equal tabs: `目录 · 显示 ·
/// 文字/漫画` + `0..=2` App tabs). Zero pressed state (P18).
fn render_bottom_bar<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    strings: &ReaderStrings,
    map_action: F,
) where
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let mode_label = match controller.mode() {
        ReaderMode::Text => strings.tab_text.as_str(),
        ReaderMode::Comic => strings.tab_comic.as_str(),
    };
    let active = controller.panel.active_tab;

    let mut items: Vec<(IconId, &str, bool, ReaderAction)> = Vec::with_capacity(5);
    items.push((
        IconId::Toc,
        &strings.tab_toc,
        false,
        ReaderAction::OpenDrawer(ReaderDrawerTab::Toc),
    ));
    items.push((
        IconId::Light,
        &strings.tab_display,
        active == ReaderPanelTab::Display,
        ReaderAction::SelectTab(ReaderPanelTab::Display),
    ));
    items.push((
        IconId::Sliders,
        mode_label,
        active == ReaderPanelTab::ModeSettings,
        ReaderAction::SelectTab(ReaderPanelTab::ModeSettings),
    ));
    for (idx, app_tab) in controller.panel.app_config.tabs.iter().take(2).enumerate() {
        items.push((
            app_tab.icon,
            &app_tab.label,
            active == ReaderPanelTab::App(idx),
            ReaderAction::SelectTab(ReaderPanelTab::App(idx)),
        ));
    }

    ui.panel(
        LayoutStyle::fill_width().with_height(Size::Fixed(t.toolbar_height)),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            ui.hstack(LayoutStyle::fill(), |ui| {
                for (icon, label, selected, action) in items {
                    let fg = if selected {
                        t.palette.ink
                    } else {
                        t.palette.muted
                    };
                    let tab = ui.panel(
                        LayoutStyle::default()
                            .with_width(Size::Flex(1))
                            .with_height(Size::Flex(1)),
                        BoxStyle::solid(t.palette.paper).with_surface_class(SurfaceClass::Binary),
                        |ui| {
                            ui.vstack(LayoutStyle::fill().with_align(Align::Center), |ui| {
                                ui.panel(
                                    LayoutStyle::fill_width().with_height(Size::Fixed(
                                        if selected {
                                            t.selected_bar_width
                                        } else {
                                            t.rule_width
                                        },
                                    )),
                                    BoxStyle::solid(if selected {
                                        t.palette.accent_bg
                                    } else {
                                        t.palette.weak_line
                                    }),
                                    |_| {},
                                );
                                ui.vstack(
                                    LayoutStyle::fill()
                                        .with_align(Align::Center)
                                        .with_justify(Justify::Center)
                                        .with_gap(3),
                                    |ui| {
                                        ui.icon(icon, t.icon_size, fg, selected);
                                        ui.text(
                                            label,
                                            TextStyle::new(t.meta_size, fg)
                                                .with_bold(selected)
                                                .with_align(TextAlign::Center)
                                                .with_max_lines(1),
                                        );
                                    },
                                );
                            });
                        },
                    );
                    // P18: Bottom tabs have NO pressed state.
                    ui.on_touch(tab, map_action(action), PressStyle::None);
                }
            });
        },
    );
}

/// Comic-only chapter strip rendered directly above the bottom bar ONLY when no
/// panel is open (`06-reader.md` §5, KPW6 height `56px` -> total `208 < 212`).
fn render_comic_chapter_strip<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    strings: &ReaderStrings,
    map_action: F,
) where
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let strip_h = if t.scribe { 64 } else { 56 };
    let side_btn_w: u16 = if t.scribe { 104 } else { 84 };
    let value_w: u16 = if t.scribe { 84 } else { 72 };
    let total_pages = controller.page_count().max(1);
    let cur_1based = (controller.page_index() + 1).min(total_pages);
    let page_val = format!("{cur_1based} / {total_pages}");
    let has_return = controller.panel.comic_return_page.is_some();

    ui.vstack(
        LayoutStyle::fill_width().with_height(Size::Fixed(strip_h)),
        |ui| {
            ui.panel(
                LayoutStyle::fill_width().with_height(Size::Fixed(t.control_border)),
                BoxStyle::solid(t.palette.accent_bg),
                |_| {},
            );
            ui.panel(
                LayoutStyle::fill().with_padding(Edges::vh(0, t.margin)),
                BoxStyle::solid(t.palette.paper),
                |ui| {
                    ui.hstack(
                        LayoutStyle::fill()
                            .with_align(Align::Center)
                            .with_gap(t.gap_sm),
                        |ui| {
                            // Left slot: borderless text button, fixed width for both `上一话` and `返回` (P15).
                            let left_lbl = if has_return {
                                strings.strip_return.as_str()
                            } else {
                                strings.strip_prev.as_str()
                            };
                            let left_act = if has_return {
                                Some(map_action(ReaderAction::ReturnFromComicJump))
                            } else if controller.chapter_index() > 0 {
                                Some(map_action(ReaderAction::PrevChapter))
                            } else {
                                None
                            };
                            bar_button_fixed(
                                ui,
                                left_lbl,
                                Some(IconId::Prev),
                                false,
                                Some(side_btn_w),
                                left_act,
                            );

                            // Bare continuous scrubber (no `−`/`+` step buttons, `S-*-C2-Menu`).
                            continuous_slider_bare(
                                ui,
                                cur_1based as i32,
                                1,
                                total_pages as i32,
                                1,
                                &page_val,
                                value_w,
                                true,
                                false,
                                total_pages > 1,
                                |p| {
                                    map_action(ReaderAction::ScrubComicPage(
                                        (p.max(1) as usize) - 1,
                                    ))
                                },
                            );

                            let can_next =
                                controller.chapter_index() + 1 < controller.chapter_count();
                            // Borderless `下一话 ›` button (`S-*-C2-Menu`).
                            let next_fg = if can_next {
                                t.palette.ink
                            } else {
                                t.palette.disabled
                            };
                            let next_node = ui.panel(
                                LayoutStyle::fixed(side_btn_w, t.touch)
                                    .with_align(Align::Center)
                                    .with_justify(Justify::Center),
                                BoxStyle::solid(t.palette.paper)
                                    .with_surface_class(SurfaceClass::Binary),
                                |ui| {
                                    ui.hstack(
                                        LayoutStyle::default()
                                            .with_align(Align::Center)
                                            .with_gap(4),
                                        |ui| {
                                            ui.text(
                                                &strings.strip_next,
                                                TextStyle::new(t.caption_size, next_fg)
                                                    .with_max_lines(1),
                                            );
                                            ui.icon(IconId::Next, t.icon_size, next_fg, false);
                                        },
                                    );
                                },
                            );
                            if can_next {
                                ui.on_touch(
                                    next_node,
                                    map_action(ReaderAction::NextChapter),
                                    PressStyle::InvertBinary,
                                );
                            }
                        },
                    );
                },
            );
        },
    );
}

/// Full-width bottom settings panel (`06-reader.md` §4).
fn render_bottom_panel<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    discovered_fonts: &[ReaderFontEntry],
    strings: &ReaderStrings,
    map_action: F,
) where
    A: Clone + 'static,
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let is_comic = controller.mode() == ReaderMode::Comic;
    let pad_v = if t.scribe { 12 } else { 8 };

    ui.vstack(LayoutStyle::fill_width(), |ui| {
        // 06 §4: Comics add a 6px paper separation band above the 2px border.
        if is_comic {
            ui.panel(
                LayoutStyle::fill_width().with_height(Size::Fixed(6)),
                BoxStyle::solid(t.palette.paper),
                |_| {},
            );
        }
        ui.panel(
            LayoutStyle::fill_width().with_height(Size::Fixed(t.popup_border)),
            BoxStyle::solid(t.palette.accent_bg),
            |_| {},
        );
        ui.panel(
            LayoutStyle::fill_width()
                .with_padding(Edges::vh(pad_v, t.margin))
                .with_gap(if t.scribe { t.gap_md } else { t.gap_sm }),
            BoxStyle::solid(t.palette.paper),
            |ui| match controller.panel.active_tab {
                ReaderPanelTab::Display => {
                    render_display_panel(ui, controller, strings, map_action);
                }
                ReaderPanelTab::ModeSettings => match &controller.panel.profile {
                    ControlProfile::Text(txt) => {
                        if controller.panel.font_picker_open {
                            render_font_picker_panel(
                                ui,
                                txt,
                                discovered_fonts,
                                controller.panel.font_picker_page,
                                strings,
                                map_action,
                            );
                        } else {
                            render_text_panel(
                                ui,
                                txt,
                                controller.panel.app_config.script,
                                strings,
                                map_action,
                            );
                        }
                    }
                    ControlProfile::Comic(comic) => {
                        render_comic_panel(ui, comic, strings, map_action);
                    }
                },
                ReaderPanelTab::App(idx) => {
                    if let Some(app_tab) = controller.panel.app_config.tabs.get(idx) {
                        render_app_tab_panel(ui, app_tab, map_action);
                    }
                }
                ReaderPanelTab::None => {}
            },
        );
    });
}

fn panel_row<A>(ui: &mut Ui<'_, A>, label: &str, build_controls: impl FnOnce(&mut Ui<'_, A>)) {
    let t = *ui.theme();
    let label_w: u16 = if t.scribe { 44 } else { 48 };
    ui.hstack(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.touch))
            .with_align(Align::Center)
            .with_gap(t.gap_md),
        |ui| {
            ui.panel(
                LayoutStyle::fixed(label_w, t.touch)
                    .with_align(Align::Start)
                    .with_justify(Justify::Center),
                BoxStyle::default(),
                |ui| {
                    ui.text(
                        label,
                        TextStyle::new(t.caption_size, t.palette.secondary).with_max_lines(1),
                    );
                },
            );
            build_controls(ui);
        },
    );
}

fn panel_row_sep<A>(ui: &mut Ui<'_, A>) {
    let t = *ui.theme();
    // 06 §4: KPW6 separates panel rows with 1px weak_line; KS1 uses spacing only.
    if !t.scribe {
        ui.panel(
            LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
            BoxStyle::solid(t.palette.weak_line),
            |_| {},
        );
    }
}

/// 4.1 Shared Display panel (text & comic).
fn render_display_panel<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    strings: &ReaderStrings,
    map_action: F,
) where
    A: Clone + 'static,
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let d = controller.panel.display;

    if d.supports_frontlight {
        panel_row(ui, &strings.display_frontlight, |ui| {
            cell_slider(ui, d.frontlight_brightness, true, |v| {
                map_action(ReaderAction::SetFrontlightBrightness(v))
            });
        });
        panel_row_sep(ui);

        if d.supports_warmth {
            panel_row(ui, &strings.display_warmth, |ui| {
                cell_slider(ui, d.frontlight_warmth, true, |v| {
                    map_action(ReaderAction::SetFrontlightWarmth(v))
                });
            });
            panel_row_sep(ui);
        }
    }

    // Refresh presets (4) + Full Refresh Now button on the right.
    let refresh_idx = match d.refresh_preset {
        RefreshPreset::HighQuality => 0,
        RefreshPreset::Normal => 1,
        RefreshPreset::Fast => 2,
        RefreshPreset::KindleSwipe => 3,
    };
    let refresh_items = [
        (
            strings.refresh_hq.as_str(),
            Some(map_action(ReaderAction::SetRefreshPreset(
                RefreshPreset::HighQuality,
            ))),
        ),
        (
            strings.refresh_balanced.as_str(),
            Some(map_action(ReaderAction::SetRefreshPreset(
                RefreshPreset::Normal,
            ))),
        ),
        (
            strings.refresh_fast.as_str(),
            Some(map_action(ReaderAction::SetRefreshPreset(
                RefreshPreset::Fast,
            ))),
        ),
        (
            strings.refresh_kindle.as_str(),
            Some(map_action(ReaderAction::SetRefreshPreset(
                RefreshPreset::KindleSwipe,
            ))),
        ),
    ];
    panel_row(ui, &strings.display_refresh, |ui| {
        ui.hstack(
            LayoutStyle::fill().with_align(Align::Center).with_gap(t.gap_sm),
            |ui| {
                segmented_control_with_mode(
                    ui,
                    &refresh_items,
                    Some(refresh_idx),
                    SegmentMode::Normal,
                    None,
                );
                action_button(
                    ui,
                    &strings.display_full_refresh_now,
                    None,
                    false,
                    true,
                    Some(map_action(ReaderAction::TriggerFullRefresh)),
                );
            },
        );
    });
    panel_row_sep(ui);

    // Full-refresh interval row (`Fixed` under HighQuality, `Disabled` under Fast).
    let interval_idx = READER_FULL_REFRESH_INTERVALS
        .iter()
        .position(|&v| v == d.full_refresh_every)
        .unwrap_or(2);
    let interval_items_normal = [
        (
            strings.interval_off.as_str(),
            Some(map_action(ReaderAction::SetFullRefreshEvery(0))),
        ),
        (
            strings.interval_3.as_str(),
            Some(map_action(ReaderAction::SetFullRefreshEvery(3))),
        ),
        (
            strings.interval_6.as_str(),
            Some(map_action(ReaderAction::SetFullRefreshEvery(6))),
        ),
        (
            strings.interval_10.as_str(),
            Some(map_action(ReaderAction::SetFullRefreshEvery(10))),
        ),
        (
            strings.interval_20.as_str(),
            Some(map_action(ReaderAction::SetFullRefreshEvery(20))),
        ),
    ];
    let interval_fixed = [(strings.interval_every_page.as_str(), None)];
    panel_row(ui, &strings.display_interval, |ui| match d.refresh_preset {
        RefreshPreset::HighQuality => {
            segmented_control_with_mode(ui, &interval_fixed, None, SegmentMode::Fixed, None);
        }
        RefreshPreset::Fast => {
            segmented_control_with_mode(
                ui,
                &interval_items_normal,
                None,
                SegmentMode::Disabled,
                None,
            );
        }
        RefreshPreset::Normal | RefreshPreset::KindleSwipe => {
            segmented_control_with_mode(
                ui,
                &interval_items_normal,
                Some(interval_idx),
                SegmentMode::Normal,
                None,
            );
        }
    });
    panel_row_sep(ui);

    // Appearance row: Dark Mode + KS1-only 180° flip inline switches.
    panel_row(ui, &strings.display_appearance, |ui| {
        ui.hstack(
            LayoutStyle::fill().with_align(Align::Center).with_gap(t.gap_md),
            |ui| {
                inline_switch(
                    ui,
                    &strings.dark_mode,
                    d.dark_mode,
                    true,
                    Some(map_action(ReaderAction::ToggleDarkMode)),
                );
                if t.scribe {
                    inline_switch(
                        ui,
                        &strings.rotate_180,
                        d.is_rotated_180(),
                        true,
                        Some(map_action(ReaderAction::ToggleRotate180)),
                    );
                }
            },
        );
    });
}

/// 4.2 Text settings panel (`06-reader.md` §4.2).
fn render_text_panel<A, F>(
    ui: &mut Ui<'_, A>,
    txt: &TextControlState,
    show_script: bool,
    strings: &ReaderStrings,
    map_action: F,
) where
    A: Clone + 'static,
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();

    // Font size continuous slider (14..=48, step 2).
    let size_px = txt.font_size_px.round() as i32;
    let size_lbl = format!("{size_px}");
    panel_row(ui, &strings.text_size, |ui| {
        continuous_slider(ui, size_px, 14, 48, 2, &size_lbl, false, true, |v| {
            map_action(ReaderAction::SetFontSize(v.clamp(14, 48) as u16))
        });
    });
    panel_row_sep(ui);

    // Line height continuous slider (1.2..=2.4, step 0.1 represented as 12..=24).
    let lh_tenths = (txt.line_height_multiplier * 10.0).round() as i32;
    let lh_lbl = format!("{:.1}", (lh_tenths as f32) / 10.0);
    panel_row(ui, &strings.text_line_height, |ui| {
        continuous_slider(ui, lh_tenths, 12, 24, 1, &lh_lbl, false, true, |v| {
            map_action(ReaderAction::SetLineHeightTenths(v.clamp(12, 24) as u16))
        });
    });
    panel_row_sep(ui);

    // Font row: 4 common fonts (4th replaced by active custom font if chosen) + `更多字体`.
    let (slot4_label, font_idx) = match &txt.font_choice {
        FontChoice::Songti | FontChoice::Serif => (strings.text_font_system.as_str(), 0),
        FontChoice::Kaiti => (strings.text_font_system.as_str(), 1),
        FontChoice::Heiti => (strings.text_font_system.as_str(), 2),
        FontChoice::SystemSans => (strings.text_font_system.as_str(), 3),
        FontChoice::Custom(name) => (name.as_str(), 3),
    };
    let font_items = [
        (
            strings.text_font_song.as_str(),
            Some(map_action(ReaderAction::SetFontChoice(FontChoice::Songti))),
        ),
        (
            strings.text_font_kai.as_str(),
            Some(map_action(ReaderAction::SetFontChoice(FontChoice::Kaiti))),
        ),
        (
            strings.text_font_hei.as_str(),
            Some(map_action(ReaderAction::SetFontChoice(FontChoice::Heiti))),
        ),
        (
            slot4_label,
            Some(map_action(ReaderAction::SetFontChoice(
                match &txt.font_choice {
                    FontChoice::Custom(n) => FontChoice::Custom(n.clone()),
                    _ => FontChoice::SystemSans,
                },
            ))),
        ),
        (
            strings.text_font_more.as_str(),
            Some(map_action(ReaderAction::ToggleFontPicker)),
        ),
    ];
    panel_row(ui, &strings.text_font, |ui| {
        segmented_control_with_mode(ui, &font_items, Some(font_idx), SegmentMode::Normal, None);
    });
    panel_row_sep(ui);

    // Margins + Writing direction (paired on KS1, separate rows on KPW6).
    let margin_idx = if txt.margins.left <= ReaderMargins::COMPACT.left {
        0
    } else if txt.margins.left >= ReaderMargins::WIDE.left {
        2
    } else {
        1
    };
    let margin_items = [
        (
            strings.text_margin_compact.as_str(),
            Some(map_action(ReaderAction::SetMargins(ReaderMargins::COMPACT))),
        ),
        (
            strings.text_margin_standard.as_str(),
            Some(map_action(ReaderAction::SetMargins(
                ReaderMargins::STANDARD,
            ))),
        ),
        (
            strings.text_margin_wide.as_str(),
            Some(map_action(ReaderAction::SetMargins(ReaderMargins::WIDE))),
        ),
    ];
    let orient_idx = match txt.orientation {
        TextOrientation::Horizontal => 0,
        TextOrientation::Vertical => 1,
    };
    let orient_items = [
        (
            strings.text_writing_horiz.as_str(),
            Some(map_action(ReaderAction::SetTextOrientation(
                TextOrientation::Horizontal,
            ))),
        ),
        (
            strings.text_writing_vert.as_str(),
            Some(map_action(ReaderAction::SetTextOrientation(
                TextOrientation::Vertical,
            ))),
        ),
    ];

    if t.scribe {
        ui.hstack(
            LayoutStyle::fill_width()
                .with_height(Size::Fixed(t.touch))
                .with_align(Align::Center)
                .with_gap(t.gap_md * 2),
            |ui| {
                ui.hstack(
                    LayoutStyle::default()
                        .with_width(Size::Flex(3))
                        .with_height(Size::Fixed(t.touch))
                        .with_align(Align::Center)
                        .with_gap(t.gap_md),
                    |ui| {
                        ui.panel(
                            LayoutStyle::fixed(44, t.touch)
                                .with_align(Align::Start)
                                .with_justify(Justify::Center),
                            BoxStyle::default(),
                            |ui| {
                                ui.text(
                                    &strings.text_margin,
                                    TextStyle::new(t.caption_size, t.palette.secondary)
                                        .with_max_lines(1),
                                );
                            },
                        );
                        segmented_control_with_mode(
                            ui,
                            &margin_items,
                            Some(margin_idx),
                            SegmentMode::Normal,
                            None,
                        );
                    },
                );
                ui.hstack(
                    LayoutStyle::default()
                        .with_width(Size::Flex(2))
                        .with_height(Size::Fixed(t.touch))
                        .with_align(Align::Center)
                        .with_gap(t.gap_md),
                    |ui| {
                        ui.text(
                            &strings.text_writing,
                            TextStyle::new(t.caption_size, t.palette.secondary).with_max_lines(1),
                        );
                        segmented_control_with_mode(
                            ui,
                            &orient_items,
                            Some(orient_idx),
                            SegmentMode::Normal,
                            None,
                        );
                    },
                );
            },
        );
    } else {
        panel_row(ui, &strings.text_margin, |ui| {
            segmented_control_with_mode(
                ui,
                &margin_items,
                Some(margin_idx),
                SegmentMode::Normal,
                None,
            );
        });
        panel_row_sep(ui);
        panel_row(ui, &strings.text_writing, |ui| {
            segmented_control_with_mode(
                ui,
                &orient_items,
                Some(orient_idx),
                SegmentMode::Normal,
                None,
            );
        });
    }
    panel_row_sep(ui);

    // Conditional Simplified/Traditional Chinese row (`ReaderAppConfig.script`).
    if show_script {
        let script_idx = match txt.script {
            ChineseScript::Original => 0,
            ChineseScript::Simplified => 1,
            ChineseScript::Traditional => 2,
        };
        let script_items = [
            (
                strings.text_script_orig.as_str(),
                Some(map_action(ReaderAction::SetChineseScript(
                    ChineseScript::Original,
                ))),
            ),
            (
                strings.text_script_simp.as_str(),
                Some(map_action(ReaderAction::SetChineseScript(
                    ChineseScript::Simplified,
                ))),
            ),
            (
                strings.text_script_trad.as_str(),
                Some(map_action(ReaderAction::SetChineseScript(
                    ChineseScript::Traditional,
                ))),
            ),
        ];
        panel_row(ui, &strings.text_script, |ui| {
            segmented_control_with_mode(
                ui,
                &script_items,
                Some(script_idx),
                SegmentMode::Normal,
                None,
            );
        });
        panel_row_sep(ui);
    }

    // Typesetting switches: Justify & Punctuation squeeze.
    panel_row(ui, &strings.text_typeset, |ui| {
        ui.hstack(
            LayoutStyle::fill().with_align(Align::Center).with_gap(t.gap_md),
            |ui| {
                inline_switch(
                    ui,
                    &strings.text_justify,
                    txt.alignment == TextAlignment::Justify,
                    true,
                    Some(map_action(ReaderAction::SetTextAlignment(
                        if txt.alignment == TextAlignment::Justify {
                            TextAlignment::Left
                        } else {
                            TextAlignment::Justify
                        },
                    ))),
                );
                inline_switch(
                    ui,
                    &strings.text_punct_squeeze,
                    txt.cjk_squeeze,
                    true,
                    Some(map_action(ReaderAction::ToggleCjkSqueeze)),
                );
            },
        );
    });

    // KS1-only EMR stylus row (`笔迹批注` switch + `撤销笔画`/`清除本页` disabled when off).
    if t.scribe {
        panel_row(ui, &strings.text_stylus, |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween)
                    .with_gap(t.gap_md),
                |ui| {
                    inline_switch(
                        ui,
                        &strings.text_stylus_enable,
                        txt.emr_ink_enabled,
                        true,
                        Some(map_action(ReaderAction::ToggleEmrInk)),
                    );
                    ui.hstack(
                        LayoutStyle::default()
                            .with_align(Align::Center)
                            .with_gap(t.gap_sm),
                        |ui| {
                            action_button(
                                ui,
                                &strings.text_stylus_undo,
                                None,
                                false,
                                txt.emr_ink_enabled,
                                txt.emr_ink_enabled
                                    .then(|| map_action(ReaderAction::UndoInkStroke)),
                            );
                            action_button(
                                ui,
                                &strings.text_stylus_clear,
                                None,
                                false,
                                txt.emr_ink_enabled,
                                txt.emr_ink_enabled
                                    .then(|| map_action(ReaderAction::ClearPageInk)),
                            );
                        },
                    );
                },
            );
        });
    }
}

/// In-panel font picker (`06-reader.md` §4.2, `S-*-R12-Fonts`, 2026-12-25):
/// - Head row: `← 返回` (`112 / 96`) · `选择字体 · 共 N 款` · inline `pager` ·
///   `导入字体` (`112 / 96`, text-only, no `Plus` icon).
/// - Grid: KS1 `4 x 3 = 12/page` (`206x76`, gap `12`), KPW6 `3 x 3 = 9/page`
///   (`193x64`, gap `8`), inverted selected cell, NO bottom pager (P13).
fn render_font_picker_panel<A, F>(
    ui: &mut Ui<'_, A>,
    txt: &TextControlState,
    fonts: &[ReaderFontEntry],
    page_idx: usize,
    strings: &ReaderStrings,
    map_action: F,
) where
    A: Clone + 'static,
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let (cols, per_page, gap, side_btn_w, cell_h): (u16, usize, u16, u16, u16) = if t.scribe {
        (4, 12, 12, 112, 76)
    } else {
        (3, 9, 8, 96, 64)
    };
    let total_pages = fonts.len().div_ceil(per_page).max(1);
    let page = page_idx.min(total_pages - 1);
    let start = page * per_page;
    let end = (start + per_page).min(fonts.len());
    let title_full = strings.font_picker_title(fonts.len());
    let (title_lead, title_count) = match title_full.split_once(" · ") {
        Some((a, b)) => (a, Some(format!(" · {b}"))),
        None => (title_full.as_str(), None),
    };

    ui.hstack(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.touch))
            .with_align(Align::Center)
            .with_justify(Justify::SpaceBetween)
            .with_gap(t.gap_sm),
        |ui| {
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_align(Align::Center)
                    .with_gap(t.gap_sm),
                |ui| {
                    // Flush-left `← 返回` button aligned cleanly with the font grid left edge.
                    let back_btn = ui.panel(
                        LayoutStyle::default()
                            .with_height(Size::Fixed(t.touch))
                            .with_width(Size::Min(side_btn_w.min(92)))
                            .with_align(Align::Start)
                            .with_justify(Justify::Center),
                        BoxStyle::solid(t.palette.paper)
                            .with_surface_class(SurfaceClass::Binary),
                        |ui| {
                            ui.hstack(
                                LayoutStyle::default()
                                    .with_align(Align::Center)
                                    .with_gap(4),
                                |ui| {
                                    ui.icon(IconId::Back, t.icon_size, t.palette.ink, false);
                                    ui.text(
                                        &strings.back,
                                        TextStyle::new(t.caption_size, t.palette.ink)
                                            .with_max_lines(1),
                                    );
                                },
                            );
                        },
                    );
                    ui.on_touch(
                        back_btn,
                        map_action(ReaderAction::ToggleFontPicker),
                        PressStyle::InvertBinary,
                    );

                    ui.hstack(
                        LayoutStyle::fill_width().with_align(Align::Center),
                        |ui| {
                            ui.text(
                                title_lead,
                                TextStyle::new(t.caption_size, t.palette.ink)
                                    .with_bold(true)
                                    .with_max_lines(1),
                            );
                            if let Some(cnt) = &title_count {
                                ui.text(
                                    cnt,
                                    TextStyle::new(t.meta_size, t.palette.secondary)
                                        .with_max_lines(1),
                                );
                            }
                        },
                    );
                },
            );
            ui.hstack(
                LayoutStyle::default()
                    .with_align(Align::Center)
                    .with_gap(t.gap_sm),
                |ui| {
                    pager(
                        ui,
                        &PagerModel {
                            current_page: page + 1,
                            total_pages,
                            jump_open: false,
                            on_prev: (page > 0)
                                .then(|| map_action(ReaderAction::FontPickerPageStep(-1))),
                            on_open_jump: None,
                            on_next: (page + 1 < total_pages)
                                .then(|| map_action(ReaderAction::FontPickerPageStep(1))),
                        },
                    );
                    // Flush-right `导入字体` button aligned with the font grid right edge.
                    let import_btn = ui.panel(
                        LayoutStyle::default()
                            .with_height(Size::Fixed(t.touch))
                            .with_width(Size::Min(side_btn_w.min(96)))
                            .with_align(Align::End)
                            .with_justify(Justify::Center),
                        BoxStyle::solid(t.palette.paper)
                            .with_surface_class(SurfaceClass::Binary),
                        |ui| {
                            ui.text(
                                &strings.text_font_import,
                                TextStyle::new(t.caption_size, t.palette.ink)
                                    .with_align(TextAlign::Right)
                                    .with_max_lines(1),
                            );
                        },
                    );
                    ui.on_touch(
                        import_btn,
                        map_action(ReaderAction::ImportFont),
                        PressStyle::InvertBinary,
                    );
                },
            );
        },
    );

    ui.grid_with_gaps(
        cols,
        gap,
        gap,
        LayoutStyle::fill_width(),
        |ui| {
            for entry in &fonts[start..end] {
                // Exact canonical built-in matching so `FontChoice::Songti` selects
                // ONLY the built-in Songti cell and never double-selects NotoSerif.
                let id_lc = entry.id.to_ascii_lowercase();
                let selected = match &txt.font_choice {
                    FontChoice::Custom(id) => entry.id == *id,
                    FontChoice::Songti | FontChoice::Serif => {
                        entry.source == ReaderFontSource::BuiltIn
                            && (id_lc == "song"
                                || id_lc == "songti"
                                || id_lc == "serif"
                                || entry.display_name == strings.text_font_song)
                    }
                    FontChoice::Heiti => {
                        entry.source == ReaderFontSource::BuiltIn
                            && (id_lc == "hei"
                                || id_lc == "heiti"
                                || entry.display_name == strings.text_font_hei)
                    }
                    FontChoice::SystemSans => {
                        entry.source == ReaderFontSource::System
                            || id_lc == "sys"
                            || id_lc == "system"
                    }
                    FontChoice::Kaiti => {
                        entry.source == ReaderFontSource::BuiltIn
                            && (id_lc == "kai"
                                || id_lc == "kaiti"
                                || entry.display_name == strings.text_font_kai)
                    }
                };
                let (bg, fg, sub_fg) = if selected {
                    (
                        t.palette.accent_bg,
                        t.palette.accent_fg,
                        t.palette.accent_fg,
                    )
                } else {
                    (t.palette.paper, t.palette.ink, t.palette.muted)
                };
                let src_lbl = match entry.source {
                    ReaderFontSource::BuiltIn => strings.text_font_src_builtin.as_str(),
                    ReaderFontSource::System => strings.text_font_src_system.as_str(),
                    ReaderFontSource::Downloaded => strings.text_font_src_downloaded.as_str(),
                    ReaderFontSource::Imported => strings.text_font_src_imported.as_str(),
                };
                let cell = ui.panel(
                    LayoutStyle::fill_width()
                        .with_height(Size::Fixed(cell_h))
                        .with_padding(Edges::vh(0, t.inverted_text_inset))
                        .with_align(Align::Center)
                        .with_justify(Justify::Center),
                    BoxStyle::bordered(Some(bg), t.palette.ink, t.control_border)
                        .with_surface_class(SurfaceClass::Binary),
                    |ui| {
                        ui.vstack(
                            LayoutStyle::fill_width()
                                .with_align(Align::Center)
                                .with_gap(2),
                            |ui| {
                                ui.text(
                                    &entry.display_name,
                                    TextStyle::new(t.caption_size, fg)
                                        .with_bold(selected)
                                        .with_align(TextAlign::Center)
                                        .with_max_lines(1),
                                );
                                ui.text(
                                    src_lbl,
                                    TextStyle::new(t.meta_size, sub_fg)
                                        .with_align(TextAlign::Center)
                                        .with_max_lines(1),
                                );
                            },
                        );
                    },
                );
                ui.on_touch(
                    cell,
                    map_action(ReaderAction::SelectDiscoveredFont(entry.id.clone())),
                    PressStyle::InvertBinary,
                );
            }
        },
    );
}

/// 4.3 Portrait-only Comic settings panel (`06-reader.md` §4.3).
fn render_comic_panel<A, F>(
    ui: &mut Ui<'_, A>,
    comic: &ComicControlState,
    strings: &ReaderStrings,
    map_action: F,
) where
    A: Clone + 'static,
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let is_strip = comic.is_strip_mode();

    let layout_idx = match comic.layout_mode {
        ComicLayoutMode::Single => 0,
        ComicLayoutMode::VerticalStrip => 1,
        ComicLayoutMode::PanelSplit => 2,
    };
    let layout_items = [
        (
            strings.comic_layout_single.as_str(),
            Some(map_action(ReaderAction::SetComicLayout(
                ComicLayoutMode::Single,
            ))),
        ),
        (
            strings.comic_layout_strip.as_str(),
            Some(map_action(ReaderAction::SetComicLayout(
                ComicLayoutMode::VerticalStrip,
            ))),
        ),
        (
            strings.comic_layout_panel.as_str(),
            Some(map_action(ReaderAction::SetComicLayout(
                ComicLayoutMode::PanelSplit,
            ))),
        ),
    ];

    let dir_idx = match comic.direction {
        ComicDirection::Rtl => 0,
        ComicDirection::Ltr => 1,
    };
    let dir_items = [
        (
            strings.comic_dir_rtl.as_str(),
            (!is_strip).then(|| map_action(ReaderAction::SetComicDirection(ComicDirection::Rtl))),
        ),
        (
            strings.comic_dir_ltr.as_str(),
            (!is_strip).then(|| map_action(ReaderAction::SetComicDirection(ComicDirection::Ltr))),
        ),
    ];
    let dir_mode = if is_strip {
        SegmentMode::Disabled
    } else {
        SegmentMode::Normal
    };

    let fit_idx = match comic.fit_mode {
        ComicFitMode::WholePage => 0,
        ComicFitMode::FitWidth => 1,
        ComicFitMode::Cover => 2,
    };
    let fit_items = [
        (
            strings.comic_fit_page.as_str(),
            Some(map_action(ReaderAction::SetComicFit(
                ComicFitMode::WholePage,
            ))),
        ),
        (
            strings.comic_fit_width.as_str(),
            Some(map_action(ReaderAction::SetComicFit(
                ComicFitMode::FitWidth,
            ))),
        ),
        (
            strings.comic_fit_cover.as_str(),
            Some(map_action(ReaderAction::SetComicFit(ComicFitMode::Cover))),
        ),
    ];

    let dither_idx = match comic.dither {
        SpatialDither::Off => 0,
        SpatialDither::Bayer8 => 1,
        SpatialDither::BlueNoise => 2,
        SpatialDither::FloydSteinberg => 3,
    };
    let dither_items = [
        (
            strings.comic_dither_off.as_str(),
            Some(map_action(ReaderAction::SetComicDither(SpatialDither::Off))),
        ),
        (
            strings.comic_dither_bayer8.as_str(),
            Some(map_action(ReaderAction::SetComicDither(
                SpatialDither::Bayer8,
            ))),
        ),
        (
            strings.comic_dither_blue.as_str(),
            Some(map_action(ReaderAction::SetComicDither(
                SpatialDither::BlueNoise,
            ))),
        ),
        (
            strings.comic_dither_floyd.as_str(),
            Some(map_action(ReaderAction::SetComicDither(
                SpatialDither::FloydSteinberg,
            ))),
        ),
    ];

    if t.scribe {
        // KS1 paired short rows: equal 1:1 column splits + fixed 44px labels
        // so `方向` and `抖动` align vertically down to the pixel (`KS1-C4-ComicPanel`).
        ui.hstack(
            LayoutStyle::fill_width()
                .with_height(Size::Fixed(t.touch))
                .with_align(Align::Center)
                .with_gap(t.gap_md * 2),
            |ui| {
                ui.hstack(
                    LayoutStyle::default()
                        .with_width(Size::Flex(1))
                        .with_height(Size::Fixed(t.touch))
                        .with_align(Align::Center)
                        .with_gap(t.gap_md),
                    |ui| {
                        ui.panel(
                            LayoutStyle::fixed(44, t.touch)
                                .with_align(Align::Start)
                                .with_justify(Justify::Center),
                            BoxStyle::default(),
                            |ui| {
                                ui.text(
                                    &strings.comic_layout,
                                    TextStyle::new(t.caption_size, t.palette.secondary)
                                        .with_max_lines(1),
                                );
                            },
                        );
                        segmented_control_with_mode(
                            ui,
                            &layout_items,
                            Some(layout_idx),
                            SegmentMode::Normal,
                            None,
                        );
                    },
                );
                ui.hstack(
                    LayoutStyle::default()
                        .with_width(Size::Flex(1))
                        .with_height(Size::Fixed(t.touch))
                        .with_align(Align::Center)
                        .with_gap(t.gap_md),
                    |ui| {
                        ui.panel(
                            LayoutStyle::fixed(44, t.touch)
                                .with_align(Align::Start)
                                .with_justify(Justify::Center),
                            BoxStyle::default(),
                            |ui| {
                                ui.text(
                                    &strings.comic_direction,
                                    TextStyle::new(
                                        t.caption_size,
                                        if is_strip {
                                            t.palette.disabled
                                        } else {
                                            t.palette.secondary
                                        },
                                    )
                                    .with_max_lines(1),
                                );
                            },
                        );
                        segmented_control_with_mode(
                            ui,
                            &dir_items,
                            (!is_strip).then_some(dir_idx),
                            dir_mode,
                            None,
                        );
                    },
                );
            },
        );
        panel_row_sep(ui);
        ui.hstack(
            LayoutStyle::fill_width()
                .with_height(Size::Fixed(t.touch))
                .with_align(Align::Center)
                .with_gap(t.gap_md * 2),
            |ui| {
                ui.hstack(
                    LayoutStyle::default()
                        .with_width(Size::Flex(1))
                        .with_height(Size::Fixed(t.touch))
                        .with_align(Align::Center)
                        .with_gap(t.gap_md),
                    |ui| {
                        ui.panel(
                            LayoutStyle::fixed(44, t.touch)
                                .with_align(Align::Start)
                                .with_justify(Justify::Center),
                            BoxStyle::default(),
                            |ui| {
                                ui.text(
                                    &strings.comic_fit,
                                    TextStyle::new(t.caption_size, t.palette.secondary)
                                        .with_max_lines(1),
                                );
                            },
                        );
                        segmented_control_with_mode(
                            ui,
                            &fit_items,
                            Some(fit_idx),
                            SegmentMode::Normal,
                            None,
                        );
                    },
                );
                ui.hstack(
                    LayoutStyle::default()
                        .with_width(Size::Flex(1))
                        .with_height(Size::Fixed(t.touch))
                        .with_align(Align::Center)
                        .with_gap(t.gap_md),
                    |ui| {
                        ui.panel(
                            LayoutStyle::fixed(44, t.touch)
                                .with_align(Align::Start)
                                .with_justify(Justify::Center),
                            BoxStyle::default(),
                            |ui| {
                                ui.text(
                                    &strings.comic_dither,
                                    TextStyle::new(t.caption_size, t.palette.secondary)
                                        .with_max_lines(1),
                                );
                            },
                        );
                        segmented_control_with_mode(
                            ui,
                            &dither_items,
                            Some(dither_idx),
                            SegmentMode::Normal,
                            None,
                        );
                    },
                );
            },
        );
    } else {
        panel_row(ui, &strings.comic_layout, |ui| {
            segmented_control_with_mode(
                ui,
                &layout_items,
                Some(layout_idx),
                SegmentMode::Normal,
                None,
            );
        });
        panel_row_sep(ui);
        panel_row(ui, &strings.comic_direction, |ui| {
            segmented_control_with_mode(
                ui,
                &dir_items,
                (!is_strip).then_some(dir_idx),
                dir_mode,
                None,
            );
        });
        panel_row_sep(ui);
        panel_row(ui, &strings.comic_fit, |ui| {
            segmented_control_with_mode(ui, &fit_items, Some(fit_idx), SegmentMode::Normal, None);
        });
        panel_row_sep(ui);
        panel_row(ui, &strings.comic_dither, |ui| {
            segmented_control_with_mode(
                ui,
                &dither_items,
                Some(dither_idx),
                SegmentMode::Normal,
                None,
            );
        });
    }
    panel_row_sep(ui);

    // Contrast continuous slider.
    let contrast_lbl = if comic.contrast == 0 {
        strings.comic_contrast_standard.clone()
    } else {
        format!("{:+}", comic.contrast)
    };
    panel_row(ui, &strings.comic_contrast, |ui| {
        continuous_slider(
            ui,
            comic.contrast,
            -60,
            60,
            10,
            &contrast_lbl,
            false,
            true,
            |v| map_action(ReaderAction::SetComicContrast(v)),
        );
    });
    panel_row_sep(ui);

    // Image row: Smart Crop · Split Spread (disabled in strip) · Sharpen + [放大查看]/[重置 1:1].
    let zoomed = comic.zoom > 1.05;
    let zoom_lbl = if zoomed {
        strings.comic_zoom_reset.as_str()
    } else {
        strings.comic_zoom_open.as_str()
    };
    let zoom_act = if zoomed {
        ReaderAction::ResetComicZoom
    } else {
        ReaderAction::OpenLightbox
    };
    let zoom_btn_w: u16 = if t.scribe { 120 } else { 104 };

    panel_row(ui, &strings.comic_image, |ui| {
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
                        inline_switch(
                            ui,
                            &strings.comic_smart_crop,
                            comic.smart_crop,
                            true,
                            Some(map_action(ReaderAction::ToggleSmartCrop)),
                        );
                        inline_switch(
                            ui,
                            &strings.comic_split_spread,
                            comic.split_wide,
                            !is_strip,
                            (!is_strip).then(|| map_action(ReaderAction::ToggleComicSplitWide)),
                        );
                        inline_switch(
                            ui,
                            &strings.comic_sharpen,
                            comic.sharpen > 0.05,
                            true,
                            Some(map_action(ReaderAction::SetComicSharpenPercent(
                                if comic.sharpen > 0.05 { 0 } else { 80 },
                            ))),
                        );
                    },
                );
                action_button_styled(
                    ui,
                    zoom_lbl,
                    None,
                    ButtonVariant::Secondary,
                    true,
                    Some(zoom_btn_w),
                    Some(map_action(zoom_act)),
                );
            },
        );
    });
}

/// 4.4 App tab panel built strictly from the 4 [`PanelRow`] variants.
fn render_app_tab_panel<A, F>(ui: &mut Ui<'_, A>, tab: &ReaderAppTab, map_action: F)
where
    A: Clone + 'static,
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let val_btn_w: u16 = if t.scribe { 120 } else { 104 };

    for (idx, row) in tab.rows.iter().enumerate() {
        if idx > 0 {
            panel_row_sep(ui);
        }
        match row {
            PanelRow::Value {
                label,
                value,
                button,
            } => {
                panel_row(ui, label, |ui| {
                    ui.hstack(
                        LayoutStyle::fill()
                            .with_align(Align::Center)
                            .with_justify(Justify::SpaceBetween)
                            .with_gap(t.gap_sm),
                        |ui| {
                            ui.text_with_layout(
                                value,
                                TextStyle::new(t.caption_size, t.palette.ink).with_max_lines(1),
                                LayoutStyle::fill_width(),
                            );
                            if let Some(btn) = button {
                                action_button_styled(
                                    ui,
                                    &btn.label,
                                    None,
                                    ButtonVariant::Secondary,
                                    btn.enabled,
                                    Some(val_btn_w),
                                    btn.enabled
                                        .then(|| map_action(ReaderAction::AppAction(btn.action_id.clone()))),
                                );
                            }
                        },
                    );
                });
            }
            PanelRow::Switch {
                label,
                text,
                on,
                enabled,
                action_id,
            } => {
                panel_row(ui, label, |ui| {
                    inline_switch(
                        ui,
                        text,
                        *on,
                        *enabled,
                        (*enabled).then(|| map_action(ReaderAction::AppAction(action_id.clone()))),
                    );
                });
            }
            PanelRow::Actions { label, buttons } => {
                panel_row(ui, label, |ui| {
                    ui.hstack(
                        LayoutStyle::fill()
                            .with_align(Align::Center)
                            .with_gap(t.gap_sm),
                        |ui| {
                            for btn in buttons.iter().take(3) {
                                let (border, fg) = if btn.enabled {
                                    (t.palette.ink, t.palette.ink)
                                } else {
                                    (t.palette.line, t.palette.disabled)
                                };
                                let node = ui.panel(
                                    LayoutStyle::default()
                                        .with_width(Size::Flex(1))
                                        .with_height(Size::Fixed(t.touch))
                                        .with_align(Align::Center)
                                        .with_justify(Justify::Center),
                                    BoxStyle::bordered(
                                        Some(t.palette.paper),
                                        border,
                                        t.control_border,
                                    )
                                    .with_surface_class(SurfaceClass::Binary),
                                    |ui| {
                                        ui.text(
                                            &btn.label,
                                            TextStyle::new(t.caption_size, fg)
                                                .with_align(TextAlign::Center)
                                                .with_max_lines(1),
                                        );
                                    },
                                );
                                if btn.enabled {
                                    ui.on_touch(
                                        node,
                                        map_action(ReaderAction::AppAction(btn.action_id.clone())),
                                        PressStyle::InvertBinary,
                                    );
                                }
                            }
                        },
                    );
                });
            }
            PanelRow::Segmented {
                label,
                options,
                selected,
                action_ids,
            } => {
                let items: Vec<(&str, Option<A>)> = options
                    .iter()
                    .zip(action_ids.iter())
                    .map(|(opt, id)| {
                        (
                            opt.as_str(),
                            Some(map_action(ReaderAction::AppAction(id.clone()))),
                        )
                    })
                    .collect();
                panel_row(ui, label, |ui| {
                    segmented_control_with_mode(
                        ui,
                        &items,
                        Some(*selected),
                        SegmentMode::Normal,
                        None,
                    );
                });
            }
        }
    }
}

/// Built-in left TOC / Bookmarks drawer (`06-reader.md` §6, `S-*-R3-Toc`,
/// `S-*-R4-Bm`, `S-*-R5-BmEmpty`, 2026-12-25):
/// - `17` KS1 (`60px` rows) / `13` KPW6 (`52px` rows) per page; KS1 inner
///   margin `24px`, KPW6 `20px`.
/// - Head row carries `目录 | 书签` + inline `pager` + `sort` (hidden under
///   Bookmarks); NO bottom pager (P13); downward `jump_list_overlay` right-
///   aligned to the pager.
/// - Bookmarks empty state (`R5`) has primary `添加书签` CTA and NO desc line.
/// - Bookmark rows support C8 in-place soft-delete `已删除 · 恢复` undo.
fn render_toc_bookmark_drawer<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    toc: &[TocItem],
    author: Option<&str>,
    active_tab: ReaderDrawerTab,
    strings: &ReaderStrings,
    map_action: F,
) where
    A: Clone + 'static,
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let per_page = reader_drawer_rows_per_page(&t);
    let subtitle = match author {
        Some(a) if !a.is_empty() => format!(
            "{a} · {} · {}%",
            controller.chapter_title(),
            controller.progress_percent()
        ),
        _ => format!(
            "{} · {}%",
            controller.chapter_title(),
            controller.progress_percent()
        ),
    };
    let is_toc = active_tab == ReaderDrawerTab::Toc;
    let tab_w = if t.scribe { 72 } else { 64 };
    let sort_w = if t.scribe { 74 } else { 66 };
    let pad_x = if t.scribe { 24 } else { t.margin };

    let mut ordered: Vec<&TocItem> = toc.iter().collect();
    if !controller.panel.toc_ascending {
        ordered.reverse();
    }
    let bms = controller.bookmarks();
    let (cur_page_0, total_pages) = if is_toc {
        let total = ordered.len().div_ceil(per_page).max(1);
        (controller.panel.toc_page.min(total - 1), total)
    } else {
        let total = bms.len().div_ceil(per_page).max(1);
        (controller.panel.bookmarks_page.min(total - 1), total)
    };

    ui.zstack(LayoutStyle::fill(), |ui| {
        render_reader_left_drawer(
            ui,
            controller.title(),
            &subtitle,
            map_action(ReaderAction::CloseDrawer),
            |ui| {
                // Full-bleed head row (`目录 | 书签` + inline `pager` + `sort`)
                // with inner horizontal padding `pad_x` and edge-to-edge bottom rule.
                ui.vstack(LayoutStyle::fill_width(), |ui| {
                    ui.hstack(
                        LayoutStyle::fill_width()
                            .with_height(Size::Fixed(t.touch))
                            .with_padding(Edges::vh(0, pad_x))
                            .with_align(Align::Center)
                            .with_justify(Justify::SpaceBetween),
                        |ui| {
                            tab_strip_borderless(
                                ui,
                                &[
                                    (
                                        &strings.drawer_toc,
                                        map_action(ReaderAction::OpenDrawer(ReaderDrawerTab::Toc)),
                                    ),
                                    (
                                        &strings.drawer_bookmarks,
                                        map_action(ReaderAction::OpenDrawer(
                                            ReaderDrawerTab::Bookmarks,
                                        )),
                                    ),
                                ],
                                if is_toc { 0 } else { 1 },
                                Some(tab_w),
                            );
                            ui.hstack(
                                LayoutStyle::default().with_align(Align::Center),
                                |ui| {
                                    if total_pages > 1 {
                                        let (on_prev, on_next) = if is_toc {
                                            (
                                                (cur_page_0 > 0)
                                                    .then(|| map_action(ReaderAction::TocPageStep(-1))),
                                                (cur_page_0 + 1 < total_pages)
                                                    .then(|| map_action(ReaderAction::TocPageStep(1))),
                                            )
                                        } else {
                                            (
                                                (cur_page_0 > 0).then(|| {
                                                    map_action(ReaderAction::BookmarksPageStep(-1))
                                                }),
                                                (cur_page_0 + 1 < total_pages).then(|| {
                                                    map_action(ReaderAction::BookmarksPageStep(1))
                                                }),
                                            )
                                        };
                                        pager(
                                            ui,
                                            &PagerModel {
                                                current_page: cur_page_0 + 1,
                                                total_pages,
                                                jump_open: controller.panel.drawer_jump_open,
                                                on_prev,
                                                on_open_jump: Some(map_action(
                                                    ReaderAction::ToggleDrawerJump,
                                                )),
                                                on_next,
                                            },
                                        );
                                    }
                                    if is_toc {
                                        let sort_lbl = if controller.panel.toc_ascending {
                                            strings.list.sort_asc.as_str()
                                        } else {
                                            strings.list.sort_desc.as_str()
                                        };
                                        bar_button_fixed(
                                            ui,
                                            sort_lbl,
                                            Some(IconId::Sort),
                                            false,
                                            Some(sort_w),
                                            Some(map_action(ReaderAction::ToggleTocSort)),
                                        );
                                    }
                                },
                            );
                        },
                    );
                    ui.panel(
                        LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                        BoxStyle::solid(t.palette.ink),
                        |_| {},
                    );
                });

                if is_toc {
                    let start = cur_page_0 * per_page;
                    let end = (start + per_page).min(ordered.len());

                    ui.vstack(LayoutStyle::fill(), |ui| {
                        for item in &ordered[start..end] {
                            let idx_str = (item.chapter_index + 1).to_string();
                            let trailing = if item.is_locked {
                                ChapterTrailing::LockWithPrice(item.meta.as_deref().unwrap_or(""))
                            } else if let Some(m) = item.meta.as_deref()
                                && !m.is_empty()
                            {
                                ChapterTrailing::Text(m)
                            } else {
                                ChapterTrailing::None
                            };
                            chapter_row_with_padding(
                                ui,
                                &ChapterRowModel {
                                    index_label: &idx_str,
                                    title: &item.title,
                                    progress_label: None,
                                    is_current: item.chapter_index == controller.chapter_index(),
                                    is_read: item.is_read,
                                    has_bookmark: item.has_bookmark,
                                    trailing,
                                    batch_selected: None,
                                    enabled: true,
                                    row_height: None,
                                    on_tap: Some(map_action(ReaderAction::SelectChapter(
                                        item.chapter_index,
                                    ))),
                                },
                                pad_x,
                            );
                        }
                    });
                } else if bms.is_empty() {
                    // `R5-BmEmpty`: icon + title + primary `添加书签` button, no description line.
                    empty_state(
                        ui,
                        IconId::Bookmark,
                        &strings.drawer_bookmarks_empty_title,
                        None,
                        Some((
                            strings.drawer_add_bookmark.as_str(),
                            map_action(ReaderAction::ToggleBookmark),
                        )),
                    );
                } else {
                    let start = cur_page_0 * per_page;
                    let end = (start + per_page).min(bms.len());

                    ui.vstack(LayoutStyle::fill(), |ui| {
                        for (idx, bm) in bms[start..end].iter().enumerate() {
                            let global_idx = start + idx;
                            bookmark_row_with_undo_padding(
                                ui,
                                &BookmarkRowModel {
                                    excerpt: &bm.label,
                                    location_meta: &bm.location_meta,
                                    deleted: bm.deleted,
                                    row_height: None,
                                    on_jump: (!bm.deleted).then(|| {
                                        map_action(ReaderAction::JumpToBookmark(global_idx))
                                    }),
                                    on_delete: (!bm.deleted).then(|| {
                                        map_action(ReaderAction::RemoveBookmark(global_idx))
                                    }),
                                    on_restore: bm.deleted.then(|| {
                                        map_action(ReaderAction::RestoreBookmark(global_idx))
                                    }),
                                },
                                pad_x,
                                &strings.list,
                            );
                        }
                    });
                }
            },
        );

        // Downward jump list aligned to the drawer head-row pager (`S-*-R3-Toc`).
        if controller.panel.drawer_jump_open && total_pages > 1 {
            let ranges: Vec<String> = if is_toc {
                (0..total_pages)
                    .map(|p| {
                        let s = p * per_page;
                        let e = ((p + 1) * per_page).min(ordered.len()).saturating_sub(1);
                        format!(
                            "{}–{}",
                            ordered[s].chapter_index + 1,
                            ordered[e].chapter_index + 1
                        )
                    })
                    .collect()
            } else {
                (0..total_pages)
                    .map(|p| {
                        let s = p * per_page + 1;
                        let e = ((p + 1) * per_page).min(bms.len());
                        format!("{s}–{e}")
                    })
                    .collect()
            };
            let entries: Vec<JumpPageEntry<'_, A>> = ranges
                .iter()
                .enumerate()
                .map(|(p, r)| JumpPageEntry {
                    page: p + 1,
                    range_label: r.as_str(),
                    on_select: map_action(if is_toc {
                        ReaderAction::TocJumpToPage(p + 1)
                    } else {
                        ReaderAction::BookmarksJumpToPage(p + 1)
                    }),
                })
                .collect();
            let drawer_w = t.reader_drawer_width();
            let right_strip = (t.logical_width as u16).saturating_sub(drawer_w);
            let right_inset = right_strip
                .saturating_add(pad_x)
                .saturating_add(if is_toc { sort_w } else { 0 });
            // Below drawer header + tab/pager head row (`~161 / 121` below status bar).
            let anchor_top = if t.scribe { 161 } else { 121 };
            jump_list_overlay(
                ui,
                anchor_top,
                right_inset,
                &entries,
                cur_page_0 + 1,
                controller.panel.drawer_jump_group_page,
                (controller.panel.drawer_jump_group_page > 1)
                    .then(|| map_action(ReaderAction::DrawerJumpGroupStep(-1))),
                Some(map_action(ReaderAction::DrawerJumpGroupStep(1))),
                Some(map_action(ReaderAction::ToggleDrawerJump)),
                &strings.list,
            );
        }
    });
}

/// 7. Unified Image Lightbox (illustrations & comic zoom, NO status bar,
/// `pale` backdrop, borderless `− / 1:1 / +` controls, `06-reader.md` §7).
fn render_lightbox_view<A, F>(
    ui: &mut Ui<'_, A>,
    lb: &ImageLightboxState,
    strings: &ReaderStrings,
    map_action: F,
) -> NodeId
where
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let zoom_pct = format!("{}%", (lb.zoom_pan.zoom * 100.0).round() as u32);
    let caption = lb.caption.as_deref().unwrap_or("");
    let top_bar_total_logical = u32::from(t.header_height) + u32::from(t.control_border);
    let avail_phys_h = t
        .physical_height
        .saturating_sub(top_bar_total_logical * u32::from(t.scale_factor))
        .max(64);
    let rendered = lb.render_image(t.physical_width, avail_phys_h);
    let reset_w = if t.scribe { 64 } else { 56 };

    ui.vstack(LayoutStyle::fill(), |ui| {
        // Top bar at y=0 (no status bar): caption · fixed zoom% · borderless `−` · `1:1` · `+` · `×`.
        ui.vstack(LayoutStyle::fill_width(), |ui| {
            ui.panel(
                LayoutStyle::fill_width()
                    .with_height(Size::Fixed(t.header_height))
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
                                caption,
                                TextStyle::new(t.heading_size, t.palette.ink)
                                    .with_bold(true)
                                    .with_max_lines(1),
                                LayoutStyle::fill_width(),
                            );
                            ui.hstack(
                                LayoutStyle::default()
                                    .with_align(Align::Center)
                                    .with_gap(4),
                                |ui| {
                                    ui.panel(
                                        LayoutStyle::fixed(64, t.touch)
                                            .with_align(Align::Center)
                                            .with_justify(Justify::Center),
                                        BoxStyle::default(),
                                        |ui| {
                                            ui.text(
                                                &zoom_pct,
                                                TextStyle::new(t.caption_size, t.palette.secondary)
                                                    .with_bold(true)
                                                    .with_max_lines(1),
                                            );
                                        },
                                    );
                                    vector_step_button(
                                        ui,
                                        false,
                                        true,
                                        Some(map_action(ReaderAction::LightboxZoomStep(-1))),
                                    );
                                    let reset_btn = ui.panel(
                                        LayoutStyle::fixed(reset_w, t.touch)
                                            .with_align(Align::Center)
                                            .with_justify(Justify::Center),
                                        BoxStyle::solid(t.palette.paper)
                                            .with_surface_class(SurfaceClass::Binary),
                                        |ui| {
                                            ui.text(
                                                &strings.lightbox_reset,
                                                TextStyle::new(t.caption_size, t.palette.ink)
                                                    .with_bold(true)
                                                    .with_align(TextAlign::Center)
                                                    .with_max_lines(1),
                                            );
                                        },
                                    );
                                    ui.on_touch(
                                        reset_btn,
                                        map_action(ReaderAction::LightboxResetZoom),
                                        PressStyle::InvertBinary,
                                    );
                                    vector_step_button(
                                        ui,
                                        true,
                                        true,
                                        Some(map_action(ReaderAction::LightboxZoomStep(1))),
                                    );
                                    icon_button(
                                        ui,
                                        IconId::Close,
                                        false,
                                        map_action(ReaderAction::CloseLightbox),
                                    );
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
        });

        // `06 §7`: Lightbox image backdrop uses `t.palette.pale` so the image
        // frame boundary stays clear in both Light and Dark mode.
        ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.pale), |ui| {
            ui.image(rendered, ImageFit::Contain, LayoutStyle::fill());
        });
    })
}
