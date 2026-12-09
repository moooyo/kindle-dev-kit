//! ONE composable Kindle E-ink reader view component (`render_reader_view`)
//! shared by all 4 Kindle reader apps (`weread`, `legado-kindle`, `bilicomics`,
//! `aidokuForKindle`) and responsive across Kindle Scribe (KSC) and Kindle
//! Paperwhite 6 (KPW6).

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
pub fn render_reader_view(
    ui: &mut Ui<'_, ReaderAction>,
    controller: &ReaderController,
    scene: &PageScene,
    toc: &[TocItem],
) -> NodeId {
    ui.zstack(LayoutStyle::fill(), |ui| {
        // 1. Base PageScene viewport (FullBleedRaster or Composite text page).
        render_page_scene(ui, controller, scene);

        // 2. Unified ImageLightbox overlay (shared by inline book illustrations and comic zoom).
        if let Some(lb) = controller.lightbox() {
            render_lightbox_overlay(ui, lb);
            return;
        }

        // 3. Unified reader chrome overlay (top bar + docked control panel + bottom bar).
        if controller.chrome_visible() {
            render_chrome_overlay(ui, controller, toc);
        }
    })
}

fn render_page_scene(
    ui: &mut Ui<'_, ReaderAction>,
    controller: &ReaderController,
    scene: &PageScene,
) {
    let t = *ui.theme();
    match scene {
        PageScene::FullBleedRaster(img) => {
            ui.panel(
                LayoutStyle::fill(),
                BoxStyle::solid(t.palette.paper),
                |ui| {
                    ui.image(img.clone(), ImageFit::Contain, LayoutStyle::fill());
                },
            );
        }
        PageScene::Composite(comp) => {
            let margins = match &controller.panel.profile {
                ControlProfile::Text(txt) => txt.margins,
                ControlProfile::Comic(_) => ReaderMargins::for_logical_width(t.logical_width),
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
                    ui.rich_text_page(
                        comp.source.clone(),
                        (*comp.page).clone(),
                        comp.layout_config,
                        comp.font,
                        t.palette.ink,
                        Some(t.palette.paper),
                        comp.spans.clone(),
                        Arc::from(comp.inline_images.as_slice()),
                        LayoutStyle::fill(),
                    );
                },
            );
        }
    }
}

fn fixed_pill_button(
    ui: &mut Ui<'_, ReaderAction>,
    label: &str,
    width: u16,
    active: bool,
    enabled: bool,
    on_tap: Option<ReaderAction>,
) -> NodeId {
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
        ui.on_touch(btn, act, PressStyle::InvertBinary);
    }
    btn
}

fn render_lightbox_overlay(ui: &mut Ui<'_, ReaderAction>, lb: &ImageLightboxState) {
    let t = *ui.theme();
    let zoom_text = format!("{:.0}%", lb.zoom_pan.zoom * 100.0);
    let caption = lb.caption.as_deref().unwrap_or("Image Viewer");
    let target_w = t.logical_width.saturating_sub(u32::from(t.margin) * 2).max(64);
    let target_h = t
        .logical_height
        .saturating_sub(u32::from(t.header_height) + u32::from(t.toolbar_height) + 32)
        .max(64);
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
                                );
                                fixed_pill_button(
                                    ui,
                                    "1:1",
                                    t.touch + 12,
                                    false,
                                    lb.is_zoomed(),
                                    Some(ReaderAction::LightboxResetZoom),
                                );
                                fixed_pill_button(
                                    ui,
                                    "+",
                                    t.touch,
                                    false,
                                    lb.zoom_pan.zoom < 2.99,
                                    Some(ReaderAction::LightboxZoomStep(1)),
                                );
                                icon_button(ui, IconId::Close, false, ReaderAction::CloseLightbox);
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

fn render_chrome_overlay(
    ui: &mut Ui<'_, ReaderAction>,
    controller: &ReaderController,
    toc: &[TocItem],
) {
    ui.vstack(LayoutStyle::fill(), |ui| {
        // Top chrome bar (fixed height).
        render_top_bar(ui, controller);

        // Middle flex ZStack: dismiss backdrop behind docked ReaderControlPanel.
        ui.zstack(LayoutStyle::fill().with_justify(Justify::End), |ui| {
            let dismiss = ui.panel(LayoutStyle::fill(), BoxStyle::default(), |_| {});
            ui.on_touch(dismiss, ReaderAction::CloseChrome, PressStyle::None);

            if controller.panel.active_tab != ReaderPanelTab::None {
                render_control_panel(ui, controller, toc);
            }
        });

        // Bottom chrome bar (fixed height so it never collapses after middle Flex(1)).
        render_bottom_bar(ui, controller);
    });
}

fn render_top_bar(ui: &mut Ui<'_, ReaderAction>, controller: &ReaderController) {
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
                    icon_button(ui, IconId::Back, false, ReaderAction::Back);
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
                        let chip_w = if t.scribe { 116 } else { 96 };
                        fixed_pill_button(
                            ui,
                            &slot.label,
                            chip_w,
                            slot.active,
                            true,
                            Some(ReaderAction::Extension(slot.id.clone())),
                        );
                    }
                    icon_button(
                        ui,
                        IconId::Bookmark,
                        controller.is_current_bookmarked(),
                        ReaderAction::ToggleBookmark,
                    );
                },
            );
        },
    );
}

fn render_bottom_bar(ui: &mut Ui<'_, ReaderAction>, controller: &ReaderController) {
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

    let nav_btn_w = if t.scribe { 104 } else { 78 };
    let scrub_row_h = t.touch + t.body_size + t.gap_sm + 14;
    let bottom_h = scrub_row_h + t.touch + t.gap_sm * 3 + t.control_border * 2;

    ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(bottom_h))
            .with_padding(Edges::vh(t.gap_sm, t.gap_md))
            .with_gap(t.gap_sm),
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
                    );
                    ui.panel(LayoutStyle::fill_width(), BoxStyle::default(), |ui| {
                        slider(
                            ui,
                            &page_summary,
                            i32::from(pct),
                            0,
                            100,
                            5,
                            Some(&format!("{pct}%")),
                            |val| ReaderAction::ScrubToPercent(val.clamp(0, 100) as u8),
                        );
                    });
                    fixed_pill_button(
                        ui,
                        if t.scribe { "Next Ch" } else { "Next" },
                        nav_btn_w,
                        false,
                        controller.chapter_index() + 1 < controller.chapter_count(),
                        Some(ReaderAction::NextChapter),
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
                        ui.on_touch(cell, ReaderAction::SelectTab(tab), PressStyle::InvertBinary);
                    }
                },
            );
        },
    );
}

fn render_control_panel(
    ui: &mut Ui<'_, ReaderAction>,
    controller: &ReaderController,
    toc: &[TocItem],
) {
    let t = *ui.theme();
    ui.panel(
        LayoutStyle::fill_width()
            .with_padding(Edges::all(t.gap_md))
            .with_gap(t.gap_sm),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.popup_border),
        |ui| match controller.panel.active_tab {
            ReaderPanelTab::None => {}
            ReaderPanelTab::Toc => render_toc_tab(ui, controller, toc),
            ReaderPanelTab::Bookmarks => render_bookmarks_tab(ui, controller),
            ReaderPanelTab::Display => render_display_tab(ui, controller),
            ReaderPanelTab::ModeSettings => match &controller.panel.profile {
                ControlProfile::Text(txt) => render_text_settings_tab(ui, txt),
                ControlProfile::Comic(comic) => render_comic_settings_tab(ui, comic),
            },
            ReaderPanelTab::Extensions => render_extensions_tab(ui, controller),
        },
    );
}

fn render_toc_tab(
    ui: &mut Ui<'_, ReaderAction>,
    controller: &ReaderController,
    toc: &[TocItem],
) {
    let t = *ui.theme();
    let per_page = if t.scribe { 6 } else { 4 };
    let total_pages = toc.len().div_ceil(per_page).max(1);
    let cur_page = controller.panel.toc_page.min(total_pages - 1);
    let start = cur_page * per_page;
    let end = (start + per_page).min(toc.len());

    ui.text(
        &format!("Table of Contents ({}/{})", cur_page + 1, total_pages),
        TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
    );

    if toc.is_empty() {
        empty_state(ui, IconId::Toc, "No chapters available", None, None);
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
            ReaderAction::SelectChapter(item.chapter_index),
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
                    Some(ReaderAction::TocPageStep(-1)),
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
                    Some(ReaderAction::TocPageStep(1)),
                );
            },
        );
    }
}

fn render_bookmarks_tab(ui: &mut Ui<'_, ReaderAction>, controller: &ReaderController) {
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
            Some(("Add Bookmark", ReaderAction::ToggleBookmark)),
        );
        return;
    }

    let max_rows = if t.scribe { 6 } else { 4 };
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
                ui.on_touch(row, ReaderAction::JumpToBookmark(idx), PressStyle::InvertBinary);
                icon_button(ui, IconId::Trash, false, ReaderAction::RemoveBookmark(idx));
            },
        );
    }
}

fn render_display_tab(ui: &mut Ui<'_, ReaderAction>, controller: &ReaderController) {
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
        ReaderAction::ToggleDarkMode,
    );

    slider(
        ui,
        "Frontlight",
        i32::from(d.frontlight_brightness),
        0,
        i32::from(FRONTLIGHT_MAX_LEVEL),
        2,
        Some(&format!("{}/{}", d.frontlight_brightness, FRONTLIGHT_MAX_LEVEL)),
        |val| {
            ReaderAction::SetFrontlightBrightness(
                val.clamp(0, i32::from(FRONTLIGHT_MAX_LEVEL)) as u8,
            )
        },
    );

    if d.supports_warmth && t.scribe {
        slider(
            ui,
            "Warmth",
            i32::from(d.frontlight_warmth),
            0,
            i32::from(FRONTLIGHT_MAX_LEVEL),
            2,
            Some(&format!("{}/{}", d.frontlight_warmth, FRONTLIGHT_MAX_LEVEL)),
            |val| {
                ReaderAction::SetFrontlightWarmth(
                    val.clamp(0, i32::from(FRONTLIGHT_MAX_LEVEL)) as u8,
                )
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
            ("Quality", ReaderAction::SetRefreshPreset(RefreshPreset::HighQuality)),
            ("Balanced", ReaderAction::SetRefreshPreset(RefreshPreset::Normal)),
            ("Fast", ReaderAction::SetRefreshPreset(RefreshPreset::Fast)),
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
                Some(ReaderAction::RotateClockwise),
            );
            action_button(
                ui,
                "Full Refresh",
                Some(IconId::Refresh),
                false,
                true,
                Some(ReaderAction::TriggerFullRefresh),
            );
        },
    );
}

fn render_text_settings_tab(ui: &mut Ui<'_, ReaderAction>, txt: &TextControlState) {
    let t = *ui.theme();
    ui.text(
        "Typography",
        TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
    );

    // Font face selector.
    let font_idx = match txt.font_choice {
        FontChoice::Songti => 0,
        FontChoice::Kaiti => 1,
        FontChoice::Heiti => 2,
        FontChoice::SystemSans | FontChoice::Serif | FontChoice::Custom(_) => 3,
    };
    segmented_control(
        ui,
        &[
            ("Song", ReaderAction::SetFontChoice(FontChoice::Songti)),
            ("Kai", ReaderAction::SetFontChoice(FontChoice::Kaiti)),
            ("Hei", ReaderAction::SetFontChoice(FontChoice::Heiti)),
            ("Sans", ReaderAction::SetFontChoice(FontChoice::SystemSans)),
        ],
        font_idx,
    );

    // Font size and line height quick steppers.
    ui.hstack(
        LayoutStyle::fill_width()
            .with_align(Align::Center)
            .with_justify(Justify::SpaceBetween)
            .with_gap(t.gap_sm),
        |ui| {
            action_button(ui, "A-", None, false, true, Some(ReaderAction::StepFontSize(-2)));
            ui.text(
                &format!("{}px", txt.font_size_px.round() as u32),
                TextStyle::new(t.body_size, t.palette.ink).with_bold(true),
            );
            action_button(ui, "A+", None, false, true, Some(ReaderAction::StepFontSize(2)));
            action_button(ui, "LH-", None, false, true, Some(ReaderAction::StepLineHeight(-1)));
            ui.text(
                &format!("{:.1}x", txt.line_height_multiplier),
                TextStyle::new(t.caption_size, t.palette.secondary),
            );
            action_button(ui, "LH+", None, false, true, Some(ReaderAction::StepLineHeight(1)));
        },
    );

    // Margin presets.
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
            ("Compact", ReaderAction::SetMargins(ReaderMargins::COMPACT)),
            ("Standard", ReaderAction::SetMargins(ReaderMargins::STANDARD)),
            ("Wide", ReaderAction::SetMargins(ReaderMargins::WIDE)),
        ],
        margin_idx,
    );

    // Alignment, CJK squeeze, orientation, script, and EMR ink toggles.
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
                ReaderAction::SetTextAlignment(if txt.alignment == TextAlignment::Justify {
                    TextAlignment::Left
                } else {
                    TextAlignment::Justify
                }),
            );
            filter_chip(
                ui,
                "CJK Squeeze",
                txt.cjk_squeeze,
                ReaderAction::ToggleCjkSqueeze,
            );
            filter_chip(
                ui,
                if txt.orientation == TextOrientation::Vertical {
                    "Vertical"
                } else {
                    "Horiz"
                },
                txt.orientation == TextOrientation::Vertical,
                ReaderAction::SetTextOrientation(if txt.orientation == TextOrientation::Vertical {
                    TextOrientation::Horizontal
                } else {
                    TextOrientation::Vertical
                }),
            );
            if t.scribe {
                filter_chip(
                    ui,
                    "EMR Ink",
                    txt.emr_ink_enabled,
                    ReaderAction::ToggleEmrInk,
                );
            }
        },
    );

    // Simplified / Traditional selector.
    let script_idx = match txt.script {
        ChineseScript::Original => 0,
        ChineseScript::Simplified => 1,
        ChineseScript::Traditional => 2,
    };
    segmented_control(
        ui,
        &[
            ("Original", ReaderAction::SetChineseScript(ChineseScript::Original)),
            ("Simplified", ReaderAction::SetChineseScript(ChineseScript::Simplified)),
            ("Traditional", ReaderAction::SetChineseScript(ChineseScript::Traditional)),
        ],
        script_idx,
    );
}

fn render_comic_settings_tab(ui: &mut Ui<'_, ReaderAction>, comic: &ComicControlState) {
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
            ("Single", ReaderAction::SetComicLayout(ComicLayoutMode::Single)),
            ("Spread", ReaderAction::SetComicLayout(ComicLayoutMode::DoubleSpread)),
            ("Strip", ReaderAction::SetComicLayout(ComicLayoutMode::VerticalStrip)),
            ("Panel", ReaderAction::SetComicLayout(ComicLayoutMode::PanelSplit)),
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
            ("RTL", ReaderAction::SetComicDirection(ComicDirection::Rtl)),
            ("LTR", ReaderAction::SetComicDirection(ComicDirection::Ltr)),
            ("Vertical", ReaderAction::SetComicDirection(ComicDirection::Vertical)),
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
            ("Off", ReaderAction::SetComicDither(SpatialDither::Off)),
            ("Bayer8", ReaderAction::SetComicDither(SpatialDither::Bayer8)),
            ("BlueNoise", ReaderAction::SetComicDither(SpatialDither::BlueNoise)),
            ("Floyd", ReaderAction::SetComicDither(SpatialDither::FloydSteinberg)),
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
        ReaderAction::SetComicContrast,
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
                ReaderAction::ToggleSmartCrop,
            );
            filter_chip(
                ui,
                &format!("Sharpen {:.1}", comic.sharpen),
                comic.sharpen > 0.05,
                ReaderAction::SetComicSharpenPercent(if comic.sharpen > 0.05 { 0 } else { 80 }),
            );
            action_button(
                ui,
                "Zoom 1:1",
                None,
                false,
                true,
                Some(ReaderAction::ResetComicZoom),
            );
        },
    );
}

fn render_extensions_tab(ui: &mut Ui<'_, ReaderAction>, controller: &ReaderController) {
    let t = *ui.theme();
    ui.text(
        "More Actions",
        TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
    );
    if controller.panel.extensions.is_empty() {
        empty_state(
            ui,
            IconId::More,
            "No app extensions configured",
            None,
            None,
        );
        return;
    }

    for slot in &controller.panel.extensions {
        toggle_row(
            ui,
            &slot.label,
            None,
            slot.active,
            ReaderAction::Extension(slot.id.clone()),
        );
    }
}
