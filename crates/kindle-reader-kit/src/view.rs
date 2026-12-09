//! ONE composable Kindle E-ink reader view component (`render_reader_view` /
//! `render_reader_view_mapped`) shared by all 4 Kindle reader apps (`weread`,
//! `legado-kindle`, `bilicomics`, `aidokuForKindle`) and responsive across
//! Kindle Scribe (KSC) and Kindle Paperwhite 6 (KPW6).

use std::sync::Arc;

use kindle_book_kit::{FontChoice, ReaderMargins};
use kindle_eink_ui::arena::{NodeId, Ui};
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, ImageFit, Justify, LayoutStyle, PressStyle, Size, TextAlign, TextStyle,
};
use kindle_eink_ui::widgets::{
    action_button, empty_state, filter_chip, icon_button, segmented_control, slider, toggle_row,
};
use kindle_hw::frontlight::FRONTLIGHT_MAX_LEVEL;
use kindle_hw::refresh_policy::RefreshPreset;
use kindle_imaging::SpatialDither;

use crate::control::{
    ChineseScript, ComicControlState, ComicDirection, ComicLayoutMode, ControlProfile,
    ReaderAction, ReaderExtensionSlot, ReaderMode, ReaderPanelTab, SlotPlacement, TextAlignment,
    TextControlState, TextOrientation, TocItem,
};
use crate::controller::ReaderController;
use crate::scene::{ImageLightboxState, PageScene};

/// Render the complete unified reader viewport, lightbox overlay, top/bottom
/// chrome bars, and declarative [`crate::control::ReaderControlPanel`] using one
/// shared E-ink UI component across Text and Comic modes on KSC and KPW6.
///
/// For host applications whose [`kindle_eink_ui::EinkApp::Action`] wraps
/// [`ReaderAction`] (for example `enum AppAction { Reader(ReaderAction), ... }`),
/// call [`render_reader_view_mapped`] directly with `AppAction::Reader`.
pub fn render_reader_view(
    ui: &mut Ui<'_, ReaderAction>,
    controller: &ReaderController,
    scene: &PageScene,
    toc: &[TocItem],
) -> NodeId {
    render_reader_view_mapped(ui, controller, scene, toc, |action| action)
}

/// Generic-action variant of [`render_reader_view`] allowing any host app
/// `Ui<'_, A>` to embed the single shared reader component directly by supplying
/// a lightweight `map_action: Fn(ReaderAction) -> A + Copy` mapper.
pub fn render_reader_view_mapped<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    scene: &PageScene,
    toc: &[TocItem],
    map_action: F,
) -> NodeId
where
    A: Clone + 'static,
    F: Fn(ReaderAction) -> A + Copy,
{
    ui.zstack(LayoutStyle::fill(), |ui| {
        // 1. Base PageScene viewport (FullBleedRaster or zero-copy Composite text page).
        render_page_scene(ui, controller, scene);

        // 2. Unified ImageLightbox overlay (shared by inline book illustrations and comic zoom).
        if let Some(lb) = controller.lightbox() {
            render_lightbox_overlay(ui, lb, map_action);
            return;
        }

        // 3. Unified reader chrome overlay (top bar + docked control panel + bottom bar).
        if controller.chrome_visible() {
            render_chrome_overlay(ui, controller, toc, map_action);
        }
    })
}

fn render_page_scene<A>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    scene: &PageScene,
) {
    let t = *ui.theme();
    match scene {
        PageScene::FullBleedRaster(img) => {
            if img.preencoded_spec.is_some() {
                // Emit a single full-screen DrawImage command without an extra
                // background FillRect so KindleFbBackend hits its zero-copy
                // direct-scanout fast path while keeping TileDiffer hashes
                // identical whether chrome is shown or hidden. Use
                // `ImageFit::Stretch` because a `preencoded_spec` image is
                // already aspect-ratio-fitted and stored in raw physical
                // framebuffer orientation (e.g. 2480x1860 rotated 90° on KSC).
                ui.image(img.clone(), ImageFit::Stretch, LayoutStyle::fill());
            } else {
                ui.panel(
                    LayoutStyle::fill(),
                    BoxStyle::solid(t.palette.paper),
                    |ui| {
                        ui.image(img.clone(), ImageFit::Contain, LayoutStyle::fill());
                    },
                );
            }
        }
        PageScene::Composite(comp) => {
            let margins = match &controller.panel.profile {
                ControlProfile::Text(txt) => txt.margins,
                ControlProfile::Comic(_) => ReaderMargins::for_profile(t.profile),
            };
            ui.panel(
                LayoutStyle::fill().with_padding(Edges::new(
                    margins.top,
                    margins.right,
                    margins.bottom,
                    margins.left,
                )),
                BoxStyle::solid(t.palette.paper),
                |ui| {
                    let ink_overlays: Arc<[kindle_eink_ui::types::InkStrokeOverlay]> =
                        if comp.ink_strokes.is_empty() {
                            Arc::from([])
                        } else {
                            let scale_f = (t.scale_factor.max(1)) as f32;
                            comp.ink_strokes
                                .iter()
                                .map(|st| kindle_eink_ui::types::InkStrokeOverlay {
                                    is_eraser: st.tool
                                        == kindle_eink_ui::stylus::StylusTool::Rubber,
                                    width_px: (f32::from(st.width_tenths_px) * 0.1) * scale_f,
                                    points: st
                                        .points
                                        .iter()
                                        .map(|p| (p.x_norm, p.y_norm, p.pressure))
                                        .collect::<Vec<_>>()
                                        .into(),
                                })
                                .collect::<Vec<_>>()
                                .into()
                        };
                    ui.rich_text_page_with_ink(
                        comp.source.clone(),
                        Arc::clone(&comp.page),
                        comp.layout_config,
                        comp.font,
                        t.palette.ink,
                        Some(t.palette.paper),
                        comp.spans.clone(),
                        Arc::clone(&comp.inline_images),
                        ink_overlays,
                        LayoutStyle::fill(),
                    );
                },
            );
        }
    }
}

fn fixed_pill_button<A, F>(
    ui: &mut Ui<'_, A>,
    label: &str,
    width: u16,
    active: bool,
    enabled: bool,
    on_tap: Option<ReaderAction>,
    map_action: F,
) -> NodeId
where
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let (accent_bg, accent_fg) = if t.dark_surface {
        (kindle_eink_ui::Gray::WHITE, kindle_eink_ui::Gray::BLACK)
    } else {
        (kindle_eink_ui::Gray::BLACK, kindle_eink_ui::Gray::WHITE)
    };
    let (bg, fg, border) = if !enabled {
        (t.palette.pale, t.palette.disabled, t.palette.weak_line)
    } else if active {
        (accent_bg, accent_fg, accent_bg)
    } else {
        (t.palette.paper, t.palette.ink, t.palette.ink)
    };
    let btn = ui.panel(
        LayoutStyle::fixed(width.max(t.touch), t.touch)
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::bordered(Some(bg), border, t.control_border),
        |ui| {
            ui.text(
                label,
                TextStyle::new(t.caption_size, fg)
                    .with_bold(active)
                    .with_align(TextAlign::Center)
                    .with_max_lines(1),
            );
        },
    );
    if enabled && let Some(act) = on_tap {
        ui.on_touch(btn, map_action(act), PressStyle::InvertBinary);
    }
    btn
}

fn render_lightbox_overlay<A, F>(
    ui: &mut Ui<'_, A>,
    lb: &ImageLightboxState,
    map_action: F,
) where
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let zoom_text = format!("{:.0}%", lb.zoom_pan.zoom * 100.0);
    let caption = lb.caption.as_deref().unwrap_or("Image Viewer");
    let scale = u32::from(t.scale_factor.max(1));
    let target_w = t
        .logical_width
        .saturating_sub(u32::from(t.margin) * 2)
        .max(64)
        .saturating_mul(scale);
    let target_h = t
        .logical_height
        .saturating_sub(u32::from(t.header_height) + u32::from(t.toolbar_height) + 32)
        .max(64)
        .saturating_mul(scale);
    let view_img = lb.render_image(target_w, target_h);

    ui.modal_barrier(
        LayoutStyle::fill(),
        BoxStyle::solid(t.palette.paper),
        None,
        |ui| {
            ui.vstack(LayoutStyle::fill(), |ui| {
                // Lightbox top bar.
                ui.panel(
                    LayoutStyle::fill_width()
                        .with_height(Size::Fixed(t.header_height))
                        .with_padding(Edges::vh(0, t.gap_md)),
                    BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.control_border),
                    |ui| {
                        ui.hstack(
                            LayoutStyle::fill()
                                .with_align(Align::Center)
                                .with_gap(t.gap_sm),
                            |ui| {
                                ui.text_with_layout(
                                    caption,
                                    TextStyle::new(t.heading_size, t.palette.ink)
                                        .with_bold(true)
                                        .with_max_lines(1),
                                    LayoutStyle::fill_width(),
                                );
                                ui.text_with_layout(
                                    &zoom_text,
                                    TextStyle::new(t.caption_size, t.palette.secondary)
                                        .with_bold(true)
                                        .with_align(TextAlign::Center),
                                    LayoutStyle::fixed(64, t.touch),
                                );
                                fixed_pill_button(
                                    ui,
                                    "-",
                                    t.touch,
                                    false,
                                    lb.is_zoomed(),
                                    Some(ReaderAction::LightboxZoomStep(-1)),
                                    map_action,
                                );
                                fixed_pill_button(
                                    ui,
                                    "1:1",
                                    t.touch + 12,
                                    false,
                                    lb.is_zoomed(),
                                    Some(ReaderAction::LightboxResetZoom),
                                    map_action,
                                );
                                fixed_pill_button(
                                    ui,
                                    "+",
                                    t.touch,
                                    false,
                                    lb.zoom_pan.zoom < 2.99,
                                    Some(ReaderAction::LightboxZoomStep(1)),
                                    map_action,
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

                // Lightbox main image canvas.
                ui.panel(
                    LayoutStyle::fill().with_padding(Edges::all(t.gap_md)),
                    BoxStyle::solid(t.palette.paper),
                    |ui| {
                        ui.image(view_img, ImageFit::Contain, LayoutStyle::fill());
                    },
                );
            });
        },
    );
}

fn render_chrome_overlay<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    toc: &[TocItem],
    map_action: F,
) where
    A: Clone + 'static,
    F: Fn(ReaderAction) -> A + Copy,
{
    ui.vstack(LayoutStyle::fill(), |ui| {
        // Top chrome bar (fixed height).
        render_top_bar(ui, controller, map_action);

        // Middle flex ZStack: dismiss backdrop behind docked ReaderControlPanel.
        ui.zstack(LayoutStyle::fill().with_justify(Justify::End), |ui| {
            let dismiss = ui.panel(LayoutStyle::fill(), BoxStyle::default(), |_| {});
            ui.on_touch(dismiss, map_action(ReaderAction::CloseChrome), PressStyle::None);

            if controller.panel.active_tab != ReaderPanelTab::None {
                render_control_panel(ui, controller, toc, map_action);
            }
        });

        // Bottom chrome bar (fixed height so it never collapses after middle Flex(1)).
        render_bottom_bar(ui, controller, map_action);
    });
}

fn render_top_bar<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    map_action: F,
) where
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let max_top_slots = if t.scribe { 3 } else { 1 };
    let top_slots: Vec<&ReaderExtensionSlot> = controller
        .panel
        .extensions
        .iter()
        .filter(|s| s.placement == SlotPlacement::TopBar)
        .take(max_top_slots)
        .collect();

    ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.header_height))
            .with_padding(Edges::vh(0, t.gap_md)),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.control_border),
        |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_gap(t.gap_sm),
                |ui| {
                    icon_button(ui, IconId::Back, false, map_action(ReaderAction::Back));
                    ui.vstack(
                        LayoutStyle::fill_width().with_justify(Justify::Center),
                        |ui| {
                            ui.text(
                                controller.title(),
                                TextStyle::new(t.heading_size, t.palette.ink)
                                    .with_bold(true)
                                    .with_max_lines(1),
                            );
                            if !controller.chapter_title().is_empty() {
                                ui.text(
                                    controller.chapter_title(),
                                    TextStyle::new(t.meta_size, t.palette.muted).with_max_lines(1),
                                );
                            }
                        },
                    );
                    for slot in top_slots {
                        let chip_w = if t.scribe { 116 } else { 104 };
                        fixed_pill_button(
                            ui,
                            &slot.label,
                            chip_w,
                            slot.active,
                            true,
                            Some(ReaderAction::Extension(slot.id.clone())),
                            map_action,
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
}

fn render_bottom_bar<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    map_action: F,
) where
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let pct = controller.progress_percent();
    let page_summary = format!(
        "{}/{} ({pct}%)",
        controller.page_index() + 1,
        controller.page_count().max(1)
    );
    let mode_label = match controller.mode() {
        ReaderMode::Text => "Text",
        ReaderMode::Comic => "Comic",
    };

    let active_tab = controller.panel.active_tab;
    let tabs = [
        (IconId::Toc, "TOC", ReaderPanelTab::Toc),
        (IconId::Bookmark, "Marks", ReaderPanelTab::Bookmarks),
        (IconId::Light, "Display", ReaderPanelTab::Display),
        (IconId::Sliders, mode_label, ReaderPanelTab::ModeSettings),
        (IconId::More, "More", ReaderPanelTab::Extensions),
    ];

    // On KPW6 keep the bottom bar compact (`<= 112px` logical -> total top+bottom
    // dirty ratio strictly `< 25%` of 1696px physical height) by placing Prev,
    // compact progress summary, and Next on one `t.touch` row above the tab row.
    let compact_bar = !t.scribe;
    let nav_btn_w = if t.scribe { 104 } else { 72 };
    let pad_v = if compact_bar { 4 } else { t.gap_sm };
    let row_gap = if compact_bar { 4 } else { t.gap_sm };
    let scrub_row_h = if compact_bar {
        t.touch
    } else {
        t.touch + t.body_size + t.gap_sm + 6
    };
    let bottom_h = scrub_row_h + t.touch + pad_v * 2 + row_gap + t.control_border * 2;

    ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(bottom_h))
            .with_padding(Edges::vh(pad_v, t.gap_md))
            .with_gap(row_gap),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.control_border),
        |ui| {
            // Chapter navigation + progress scrub row.
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_height(Size::Fixed(scrub_row_h))
                    .with_align(Align::Center)
                    .with_gap(t.gap_sm),
                |ui| {
                    fixed_pill_button(
                        ui,
                        if t.scribe { "Prev Ch" } else { "Prev" },
                        nav_btn_w,
                        false,
                        controller.chapter_index() > 0,
                        Some(ReaderAction::PrevChapter),
                        map_action,
                    );
                    if compact_bar {
                        // Compact 5-step tactile scrub buckets (>= 48px each on 636px KPW6).
                        ui.panel(
                            LayoutStyle::fill()
                                .with_height(Size::Fixed(t.touch))
                                .with_padding(Edges::vh(4, 6)),
                            BoxStyle::bordered(
                                Some(t.palette.paper),
                                t.palette.line,
                                t.rule_width,
                            ),
                            |ui| {
                                ui.hstack(
                                    LayoutStyle::fill()
                                        .with_align(Align::Center)
                                        .with_justify(Justify::SpaceBetween)
                                        .with_gap(4),
                                    |ui| {
                                        let steps = [0u8, 25, 50, 75, 100];
                                        for target_pct in steps {
                                            let filled = pct >= target_pct && (target_pct > 0 || pct > 0);
                                            let seg = ui.panel(
                                                LayoutStyle::fill()
                                                    .with_align(Align::Center)
                                                    .with_justify(Justify::Center),
                                                BoxStyle::bordered(
                                                    Some(if filled {
                                                        t.palette.pale
                                                    } else {
                                                        t.palette.paper
                                                    }),
                                                    t.palette.weak_line,
                                                    t.rule_width,
                                                ),
                                                |ui| {
                                                    if target_pct == 50 {
                                                        ui.text(
                                                            &page_summary,
                                                            TextStyle::new(
                                                                t.meta_size,
                                                                t.palette.ink,
                                                            )
                                                            .with_bold(true)
                                                            .with_align(TextAlign::Center)
                                                            .with_max_lines(1),
                                                        );
                                                    }
                                                },
                                            );
                                            ui.on_touch(
                                                seg,
                                                map_action(ReaderAction::ScrubToPercent(
                                                    target_pct,
                                                )),
                                                PressStyle::InvertBinary,
                                            );
                                        }
                                    },
                                );
                            },
                        );
                    } else {
                        ui.panel(LayoutStyle::fill_width(), BoxStyle::default(), |ui| {
                            slider(
                                ui,
                                &page_summary,
                                i32::from(pct),
                                0,
                                100,
                                5,
                                Some(&format!("{pct}%")),
                                |val| {
                                    map_action(ReaderAction::ScrubToPercent(
                                        val.clamp(0, 100) as u8
                                    ))
                                },
                            );
                        });
                    }
                    fixed_pill_button(
                        ui,
                        if t.scribe { "Next Ch" } else { "Next" },
                        nav_btn_w,
                        false,
                        controller.chapter_index() + 1 < controller.chapter_count(),
                        Some(ReaderAction::NextChapter),
                        map_action,
                    );
                },
            );

            // Shared bottom tab strip.
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_height(Size::Fixed(t.touch))
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween),
                |ui| {
                    for (icon, label, tab) in tabs {
                        let active = active_tab == tab;
                        let cell = ui.panel(
                            LayoutStyle::default()
                                .with_width(Size::Flex(1))
                                .with_height(Size::Fixed(t.touch))
                                .with_align(Align::Center)
                                .with_justify(Justify::Center),
                            BoxStyle::solid(t.palette.paper),
                            |ui| {
                                ui.vstack(
                                    LayoutStyle::default()
                                        .with_align(Align::Center)
                                        .with_justify(Justify::Center)
                                        .with_gap(2),
                                    |ui| {
                                        ui.icon(
                                            icon,
                                            t.icon_size,
                                            if active {
                                                t.palette.ink
                                            } else {
                                                t.palette.secondary
                                            },
                                            active,
                                        );
                                        ui.text(
                                            label,
                                            TextStyle::new(
                                                t.meta_size,
                                                if active {
                                                    t.palette.ink
                                                } else {
                                                    t.palette.muted
                                                },
                                            )
                                            .with_bold(active)
                                            .with_align(TextAlign::Center),
                                        );
                                    },
                                );
                            },
                        );
                        ui.on_touch(
                            cell,
                            map_action(ReaderAction::SelectTab(tab)),
                            PressStyle::InvertBinary,
                        );
                    }
                },
            );
        },
    );
}

fn render_control_panel<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    toc: &[TocItem],
    map_action: F,
) where
    A: Clone + 'static,
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    ui.panel(
        LayoutStyle::fill_width()
            .with_padding(Edges::all(t.gap_md))
            .with_gap(t.gap_sm),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.popup_border),
        |ui| match controller.panel.active_tab {
            ReaderPanelTab::None => {}
            ReaderPanelTab::Toc => render_toc_tab(ui, controller, toc, map_action),
            ReaderPanelTab::Bookmarks => render_bookmarks_tab(ui, controller, map_action),
            ReaderPanelTab::Display => render_display_tab(ui, controller, map_action),
            ReaderPanelTab::ModeSettings => match &controller.panel.profile {
                ControlProfile::Text(txt) => render_text_settings_tab(ui, txt, map_action),
                ControlProfile::Comic(comic) => render_comic_settings_tab(ui, comic, map_action),
            },
            ReaderPanelTab::Extensions => render_extensions_tab(ui, controller, map_action),
        },
    );
}

fn render_toc_tab<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    toc: &[TocItem],
    map_action: F,
) where
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let per_page = if t.scribe {
        if t.landscape { 5 } else { 6 }
    } else if t.landscape {
        3
    } else {
        4
    };
    let total_pages = toc.len().div_ceil(per_page).max(1);
    let cur_page = controller.panel.toc_page.min(total_pages - 1);
    let start = cur_page * per_page;
    let end = (start + per_page).min(toc.len());

    ui.text(
        &format!("Table of Contents ({}/{})", cur_page + 1, total_pages),
        TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
    );

    if toc.is_empty() {
        empty_state::<A>(ui, IconId::Toc, "No chapters available", None, None);
        return;
    }

    for item in &toc[start..end] {
        let is_current = item.chapter_index == controller.chapter_index();
        let row = ui.panel(
            LayoutStyle::fill_width()
                .with_height(Size::Fixed(t.touch))
                .with_padding(Edges::vh(0, t.gap_md)),
            BoxStyle::bordered(Some(t.palette.paper), t.palette.weak_line, t.rule_width),
            |ui| {
                ui.hstack(
                    LayoutStyle::fill()
                        .with_align(Align::Center)
                        .with_justify(Justify::SpaceBetween)
                        .with_gap(t.gap_sm),
                    |ui| {
                        ui.text_with_layout(
                            &item.title,
                            TextStyle::new(t.body_size, t.palette.ink)
                                .with_bold(is_current)
                                .with_max_lines(1),
                            LayoutStyle::fill_width(),
                        );
                        if let Some(meta) = &item.meta {
                            ui.text_with_layout(
                                meta,
                                TextStyle::new(t.meta_size, t.palette.muted)
                                    .with_align(TextAlign::Right)
                                    .with_max_lines(1),
                                LayoutStyle::fixed(72, t.touch),
                            );
                        }
                        if is_current {
                            ui.icon(IconId::Check, t.icon_size, t.palette.ink, true);
                        }
                    },
                );
            },
        );
        ui.on_touch(
            row,
            map_action(ReaderAction::SelectChapter(item.chapter_index)),
            PressStyle::InvertBinary,
        );
    }

    if total_pages > 1 {
        ui.hstack(
            LayoutStyle::fill_width()
                .with_justify(Justify::SpaceBetween)
                .with_align(Align::Center),
            |ui| {
                action_button(
                    ui,
                    "Prev",
                    Some(IconId::Prev),
                    false,
                    cur_page > 0,
                    Some(map_action(ReaderAction::TocPageStep(-1))),
                );
                ui.text(
                    &format!("{} / {}", cur_page + 1, total_pages),
                    TextStyle::new(t.caption_size, t.palette.secondary),
                );
                action_button(
                    ui,
                    "Next",
                    Some(IconId::Next),
                    false,
                    cur_page + 1 < total_pages,
                    Some(map_action(ReaderAction::TocPageStep(1))),
                );
            },
        );
    }
}

fn render_bookmarks_tab<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    map_action: F,
) where
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    ui.text(
        "Bookmarks",
        TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
    );
    let bookmarks = controller.bookmarks();
    if bookmarks.is_empty() {
        empty_state(
            ui,
            IconId::Bookmark,
            "No bookmarks yet",
            Some("Tap the bookmark icon in the top bar to save this page."),
            Some(("Add Bookmark", map_action(ReaderAction::ToggleBookmark))),
        );
        return;
    }

    let max_rows = if t.scribe {
        if t.landscape { 5 } else { 6 }
    } else if t.landscape {
        3
    } else {
        4
    };
    for (idx, bm) in bookmarks.iter().take(max_rows).enumerate() {
        ui.hstack(
            LayoutStyle::fill_width()
                .with_height(Size::Fixed(t.touch))
                .with_align(Align::Center)
                .with_gap(t.gap_sm),
            |ui| {
                let row = ui.panel(
                    LayoutStyle::fill()
                        .with_padding(Edges::vh(0, t.gap_md))
                        .with_align(Align::Start)
                        .with_justify(Justify::Center),
                    BoxStyle::bordered(Some(t.palette.paper), t.palette.weak_line, t.rule_width),
                    |ui| {
                        ui.text(
                            &bm.label,
                            TextStyle::new(t.body_size, t.palette.ink).with_max_lines(1),
                        );
                    },
                );
                ui.on_touch(
                    row,
                    map_action(ReaderAction::JumpToBookmark(idx)),
                    PressStyle::InvertBinary,
                );
                icon_button(
                    ui,
                    IconId::Trash,
                    false,
                    map_action(ReaderAction::RemoveBookmark(idx)),
                );
            },
        );
    }
}

fn render_display_tab<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    map_action: F,
) where
    A: Clone + 'static,
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    let d = controller.panel.display;

    ui.text(
        "Display & Hardware",
        TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
    );

    toggle_row(
        ui,
        "Dark Mode",
        None,
        d.dark_mode,
        map_action(ReaderAction::ToggleDarkMode),
    );

    slider(
        ui,
        "Frontlight",
        i32::from(d.frontlight_brightness),
        0,
        i32::from(FRONTLIGHT_MAX_LEVEL),
        2,
        Some(&format!(
            "{}/{}",
            d.frontlight_brightness, FRONTLIGHT_MAX_LEVEL
        )),
        |val| {
            map_action(ReaderAction::SetFrontlightBrightness(
                val.clamp(0, i32::from(FRONTLIGHT_MAX_LEVEL)) as u8,
            ))
        },
    );

    // KPW6 and Scribe (with frontlight) both support hardware warmth.
    if d.supports_warmth {
        slider(
            ui,
            "Warmth",
            i32::from(d.frontlight_warmth),
            0,
            i32::from(FRONTLIGHT_MAX_LEVEL),
            2,
            Some(&format!(
                "{}/{}",
                d.frontlight_warmth, FRONTLIGHT_MAX_LEVEL
            )),
            |val| {
                map_action(ReaderAction::SetFrontlightWarmth(
                    val.clamp(0, i32::from(FRONTLIGHT_MAX_LEVEL)) as u8,
                ))
            },
        );
    }

    let refresh_idx = match d.refresh_preset {
        RefreshPreset::HighQuality => 0,
        RefreshPreset::Normal | RefreshPreset::KindleSwipe => 1,
        RefreshPreset::Fast => 2,
    };
    segmented_control(
        ui,
        &[
            (
                "Quality",
                map_action(ReaderAction::SetRefreshPreset(RefreshPreset::HighQuality)),
            ),
            (
                "Balanced",
                map_action(ReaderAction::SetRefreshPreset(RefreshPreset::Normal)),
            ),
            (
                "Fast",
                map_action(ReaderAction::SetRefreshPreset(RefreshPreset::Fast)),
            ),
        ],
        refresh_idx,
    );

    ui.hstack(
        LayoutStyle::fill_width()
            .with_align(Align::Center)
            .with_justify(Justify::SpaceBetween)
            .with_gap(t.gap_sm),
        |ui| {
            action_button(
                ui,
                &format!("Rotate ({})", d.rotation_label()),
                Some(IconId::Refresh),
                false,
                true,
                Some(map_action(ReaderAction::RotateClockwise)),
            );
            action_button(
                ui,
                "Full Refresh",
                Some(IconId::Refresh),
                false,
                true,
                Some(map_action(ReaderAction::TriggerFullRefresh)),
            );
        },
    );
}

fn render_text_settings_tab<A, F>(
    ui: &mut Ui<'_, A>,
    txt: &TextControlState,
    map_action: F,
) where
    A: Clone + 'static,
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    ui.text(
        "Typography",
        TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
    );

    let font_idx = match txt.font_choice {
        FontChoice::Songti => 0,
        FontChoice::Kaiti => 1,
        FontChoice::Heiti => 2,
        FontChoice::SystemSans | FontChoice::Serif | FontChoice::Custom(_) => 3,
    };
    segmented_control(
        ui,
        &[
            ("Song", map_action(ReaderAction::SetFontChoice(FontChoice::Songti))),
            ("Kai", map_action(ReaderAction::SetFontChoice(FontChoice::Kaiti))),
            ("Hei", map_action(ReaderAction::SetFontChoice(FontChoice::Heiti))),
            (
                "Sans",
                map_action(ReaderAction::SetFontChoice(FontChoice::SystemSans)),
            ),
        ],
        font_idx,
    );

    ui.hstack(
        LayoutStyle::fill_width()
            .with_align(Align::Center)
            .with_justify(Justify::SpaceBetween)
            .with_gap(t.gap_sm),
        |ui| {
            action_button(
                ui,
                "A-",
                None,
                false,
                true,
                Some(map_action(ReaderAction::StepFontSize(-2))),
            );
            ui.text(
                &format!("{}px", txt.font_size_px.round() as u32),
                TextStyle::new(t.body_size, t.palette.ink).with_bold(true),
            );
            action_button(
                ui,
                "A+",
                None,
                false,
                true,
                Some(map_action(ReaderAction::StepFontSize(2))),
            );
            action_button(
                ui,
                "LH-",
                None,
                false,
                true,
                Some(map_action(ReaderAction::StepLineHeight(-1))),
            );
            ui.text(
                &format!("{:.1}x", txt.line_height_multiplier),
                TextStyle::new(t.caption_size, t.palette.secondary),
            );
            action_button(
                ui,
                "LH+",
                None,
                false,
                true,
                Some(map_action(ReaderAction::StepLineHeight(1))),
            );
        },
    );

    let margin_idx = if txt.margins == ReaderMargins::COMPACT {
        0
    } else if txt.margins == ReaderMargins::WIDE {
        2
    } else {
        1
    };
    segmented_control(
        ui,
        &[
            (
                "Compact",
                map_action(ReaderAction::SetMargins(ReaderMargins::COMPACT)),
            ),
            (
                "Standard",
                map_action(ReaderAction::SetMargins(ReaderMargins::STANDARD)),
            ),
            (
                "Wide",
                map_action(ReaderAction::SetMargins(ReaderMargins::WIDE)),
            ),
        ],
        margin_idx,
    );

    ui.hstack(
        LayoutStyle::fill_width()
            .with_align(Align::Center)
            .with_justify(Justify::SpaceBetween)
            .with_gap(t.gap_sm),
        |ui| {
            filter_chip(
                ui,
                "Justify",
                txt.alignment == TextAlignment::Justify,
                map_action(ReaderAction::SetTextAlignment(
                    if txt.alignment == TextAlignment::Justify {
                        TextAlignment::Left
                    } else {
                        TextAlignment::Justify
                    },
                )),
            );
            filter_chip(
                ui,
                "CJK Squeeze",
                txt.cjk_squeeze,
                map_action(ReaderAction::ToggleCjkSqueeze),
            );
            filter_chip(
                ui,
                if txt.orientation == TextOrientation::Vertical {
                    "Vertical"
                } else {
                    "Horiz"
                },
                txt.orientation == TextOrientation::Vertical,
                map_action(ReaderAction::SetTextOrientation(
                    if txt.orientation == TextOrientation::Vertical {
                        TextOrientation::Horizontal
                    } else {
                        TextOrientation::Vertical
                    },
                )),
            );
            if t.scribe {
                filter_chip(
                    ui,
                    "EMR Ink",
                    txt.emr_ink_enabled,
                    map_action(ReaderAction::ToggleEmrInk),
                );
            }
        },
    );

    let script_idx = match txt.script {
        ChineseScript::Original => 0,
        ChineseScript::Simplified => 1,
        ChineseScript::Traditional => 2,
    };
    segmented_control(
        ui,
        &[
            (
                "Original",
                map_action(ReaderAction::SetChineseScript(ChineseScript::Original)),
            ),
            (
                "Simplified",
                map_action(ReaderAction::SetChineseScript(ChineseScript::Simplified)),
            ),
            (
                "Traditional",
                map_action(ReaderAction::SetChineseScript(ChineseScript::Traditional)),
            ),
        ],
        script_idx,
    );
}

fn render_comic_settings_tab<A, F>(
    ui: &mut Ui<'_, A>,
    comic: &ComicControlState,
    map_action: F,
) where
    A: Clone + 'static,
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    ui.text(
        "Comic Reader Settings",
        TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
    );

    let layout_idx = match comic.layout_mode {
        ComicLayoutMode::Single => 0,
        ComicLayoutMode::DoubleSpread => 1,
        ComicLayoutMode::VerticalStrip => 2,
        ComicLayoutMode::PanelSplit => 3,
    };
    segmented_control(
        ui,
        &[
            (
                "Single",
                map_action(ReaderAction::SetComicLayout(ComicLayoutMode::Single)),
            ),
            (
                "Spread",
                map_action(ReaderAction::SetComicLayout(ComicLayoutMode::DoubleSpread)),
            ),
            (
                "Strip",
                map_action(ReaderAction::SetComicLayout(ComicLayoutMode::VerticalStrip)),
            ),
            (
                "Panel",
                map_action(ReaderAction::SetComicLayout(ComicLayoutMode::PanelSplit)),
            ),
        ],
        layout_idx,
    );

    let dir_idx = match comic.direction {
        ComicDirection::Rtl => 0,
        ComicDirection::Ltr => 1,
        ComicDirection::Vertical => 2,
    };
    segmented_control(
        ui,
        &[
            (
                "RTL",
                map_action(ReaderAction::SetComicDirection(ComicDirection::Rtl)),
            ),
            (
                "LTR",
                map_action(ReaderAction::SetComicDirection(ComicDirection::Ltr)),
            ),
            (
                "Vertical",
                map_action(ReaderAction::SetComicDirection(ComicDirection::Vertical)),
            ),
        ],
        dir_idx,
    );

    let dither_idx = match comic.dither {
        SpatialDither::Off => 0,
        SpatialDither::Bayer8 => 1,
        SpatialDither::BlueNoise => 2,
        SpatialDither::FloydSteinberg => 3,
    };
    segmented_control(
        ui,
        &[
            (
                "Off",
                map_action(ReaderAction::SetComicDither(SpatialDither::Off)),
            ),
            (
                "Bayer8",
                map_action(ReaderAction::SetComicDither(SpatialDither::Bayer8)),
            ),
            (
                "BlueNoise",
                map_action(ReaderAction::SetComicDither(SpatialDither::BlueNoise)),
            ),
            (
                "Floyd",
                map_action(ReaderAction::SetComicDither(SpatialDither::FloydSteinberg)),
            ),
        ],
        dither_idx,
    );

    slider(
        ui,
        "Contrast",
        comic.contrast,
        -60,
        60,
        10,
        Some(&format!("{:+}", comic.contrast)),
        |val| map_action(ReaderAction::SetComicContrast(val)),
    );

    ui.hstack(
        LayoutStyle::fill_width()
            .with_align(Align::Center)
            .with_justify(Justify::SpaceBetween)
            .with_gap(t.gap_sm),
        |ui| {
            filter_chip(
                ui,
                "Smart Crop",
                comic.smart_crop,
                map_action(ReaderAction::ToggleSmartCrop),
            );
            filter_chip(
                ui,
                &format!("Sharpen {:.1}", comic.sharpen),
                comic.sharpen > 0.05,
                map_action(ReaderAction::SetComicSharpenPercent(
                    if comic.sharpen > 0.05 { 0 } else { 80 },
                )),
            );
            action_button(
                ui,
                "Zoom 1:1",
                None,
                false,
                true,
                Some(map_action(ReaderAction::ResetComicZoom)),
            );
        },
    );
}

fn render_extensions_tab<A, F>(
    ui: &mut Ui<'_, A>,
    controller: &ReaderController,
    map_action: F,
) where
    F: Fn(ReaderAction) -> A + Copy,
{
    let t = *ui.theme();
    ui.text(
        "More Actions",
        TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
    );
    if controller.panel.extensions.is_empty() {
        empty_state::<A>(
            ui,
            IconId::More,
            "No app extensions configured",
            None,
            None,
        );
        return;
    }

    let max_rows = if t.scribe { 6 } else if t.landscape { 3 } else { 4 };
    for slot in controller.panel.extensions.iter().take(max_rows) {
        toggle_row(
            ui,
            &slot.label,
            None,
            slot.active,
            map_action(ReaderAction::Extension(slot.id.clone())),
        );
    }
}
