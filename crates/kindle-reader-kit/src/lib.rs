//! Unified Kindle Suite E-ink reader architecture shared across ALL 4 Kindle
//! reader applications (`weread`, `legado-kindle`, `bilicomics`, and
//! `aidokuForKindle`), aligned with `docs/design-handoff/06-reader.md`:
//! - [`scene`]: Unified [`PageScene`] (`FullBleedRaster` zero-overhead comic
//!   scanout + `Composite` shaped text with rich spans, `hit_rich_span`, inline
//!   images, and reflowable EMR ink) and shared [`ImageLightboxState`].
//! - [`control`]: Declarative [`ReaderControlPanel`], [`ControlProfile`]
//!   (`Text` vs `Comic`), [`ReaderAppConfig`] + 4 [`PanelRow`] variants,
//!   [`ReaderDrawerState`], and unified [`ReaderAction`].
//! - [`controller`]: Unified [`ReaderController`] state machine.
//! - [`i18n`]: Strict App-injected [`ReaderStrings`] (zero hardcoded copy, D1=C).
//! - [`view`]: Single composable reader UI [`render_reader_view`] + reusable
//!   [`render_reader_left_drawer`].

pub mod control;
pub mod controller;
pub mod engine;
pub mod i18n;
pub mod scene;
pub mod view;

pub use control::{
    BookmarkEntry, ChineseScript, ComicControlState, ComicDirection, ComicLayoutMode,
    ControlProfile, DisplaySettings, PanelActionButton, PanelRow, READER_FULL_REFRESH_INTERVALS,
    ReaderAction, ReaderAppConfig, ReaderAppTab, ReaderContentStatus, ReaderControlPanel,
    ReaderDrawerState, ReaderDrawerTab, ReaderFontEntry, ReaderFontSource, ReaderMode,
    ReaderPanelTab, TextAlignment, TextControlState, TextOrientation, TocItem,
};
pub use controller::{
    DisplaySettingsDelta, InkAnchor, NavigationRequest, ReaderController, ReaderEventResult,
    ReflowableInkStore,
};
pub use engine::{
    ArcGlyphMeasurer, ComicViewportFrame, ComicViewportOptions, ComicViewportOutcome,
    InBookSearchHit, InkLayoutSignature, MAX_VERTICAL_STRIP_WINDOW_TILES, ReaderEngineViewport,
    TextPrelayoutCache, build_annotation_page_key, build_comic_page_scene,
    build_layout_bound_annotation_key, build_text_page_scene, compose_comic_viewport,
    compute_page_anchor_hash, compute_vertical_strip_height, empty_text_page_scene,
    is_toc_tab_active, pack_prepared_page_to_fb, save_ink_if_dirty, search_chapter_text,
    search_chapters, split_wide_spread_pair_to_fb,
};
pub use i18n::ReaderStrings;
pub use kindle_comic_kit::render::{
    ComicFitMode, ComicRenderOptions, pack_prepared_page_with_adjustments,
    pack_upright_buffer_to_fb, render_double_spread_to_fb, render_panel_box_to_fb,
    render_vertical_strip_to_fb, render_zoomed_page_to_fb, shared_decode_buffer_pool,
    split_wide_spread_to_fb, upright_canvas_size,
};
pub use kindle_eink_ui::stylus::replay_saved_strokes;
pub use scene::{
    CompositePageScene, ImageLightboxState, NormalizedInkPoint, PageScene, ReflowableInkStroke,
};
pub use view::{
    ReaderRenderExtras, reader_drawer_rows_per_page, render_reader_left_drawer, render_reader_view,
    render_reader_view_mapped,
};

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use kindle_book_kit::{FontChoice, InkLayoutSignature, build_layout_bound_annotation_key};
    use kindle_eink_ui::arena::Ui;
    use kindle_eink_ui::font::FontRegistry;
    use kindle_eink_ui::headless::HeadlessBackend;
    use kindle_eink_ui::icons::IconId;
    use kindle_eink_ui::runtime::{AppContext, EinkApp, EinkRuntime};
    use kindle_eink_ui::surface::Rotation;
    use kindle_eink_ui::theme::ThemeMetrics;
    use kindle_eink_ui::types::{
        FontFamily, GrayImageRef, RefreshIntent, RichTextSpan, SurfaceClass, TextSpanStyle,
    };
    use kindle_hw::profile::DeviceProfile;
    use kindle_hw::refresh_policy::RefreshPreset;
    use kindle_hw::status::SystemStatusSnapshot;
    use kindle_text_layout::{EstimateMeasurer, LayoutConfig, paginate};

    use super::*;
    use crate::i18n::zh_cn_reader_strings_fixture;

    fn sample_status() -> SystemStatusSnapshot {
        SystemStatusSnapshot {
            time_hhmm: "14:20".to_owned(),
            battery_percent: Some(82),
            charging: false,
            wifi_connected: true,
        }
    }

    fn sample_text_scene() -> PageScene {
        let source: Arc<str> = Arc::from(
            "城南的雨夜旧书店开着灯，屋檐下的水滴敲在石阶上。柜台后那本旧书的气味让人想起十年前的秋天。",
        );
        let cfg = LayoutConfig {
            width: 520.0,
            height: 680.0,
            font_size: 24.0,
            line_height_multiplier: 1.6,
            ..LayoutConfig::default()
        };
        let pages = paginate(&source, &cfg, &EstimateMeasurer);
        let page = Arc::new(pages.pages.into_iter().next().expect("at least one page"));
        let thought_span = RichTextSpan::new(
            0,
            "城南的雨夜旧书店".len(),
            TextSpanStyle {
                underline: true,
                dashed_underline: true,
                ..TextSpanStyle::default()
            },
        );
        build_text_page_scene(
            page,
            source,
            cfg,
            FontFamily::Serif,
            Some(Arc::from([thought_span])),
            None,
        )
    }

    fn sample_comic_scene() -> PageScene {
        let w = 600u32;
        let h = 800u32;
        let pixels: Arc<[u8]> = Arc::from(vec![0xDDu8; (w * h) as usize]);
        PageScene::FullBleedRaster(GrayImageRef::new(pixels, w, h, 1, SurfaceClass::PhotoRaw))
    }

    fn sample_toc() -> Vec<TocItem> {
        (0..24)
            .map(|i| {
                let mut item = TocItem::new(i, format!("第 {} 章 旧书的气味", i + 1));
                item.is_read = i < 3;
                item.has_bookmark = i == 3;
                item.meta = Some(if i < 5 { "已缓存".to_owned() } else { String::new() });
                item
            })
            .collect()
    }

    struct ReaderHarness {
        controller: ReaderController,
        scene: PageScene,
        toc: Vec<TocItem>,
        status: SystemStatusSnapshot,
        fonts: Vec<ReaderFontEntry>,
        strings: ReaderStrings,
        content_status: ReaderContentStatus,
        search_highlight: Option<String>,
    }

    impl EinkApp for ReaderHarness {
        type Action = ReaderAction;

        fn update(&mut self, action: ReaderAction, _ctx: &mut AppContext<ReaderAction>) {
            self.controller
                .apply_action(action, Some(&self.scene), Instant::now());
        }

        fn view(&self, ui: &mut Ui<'_, ReaderAction>) {
            let extras = ReaderRenderExtras {
                status: &self.status,
                author: Some("沈一舟"),
                discovered_fonts: &self.fonts,
                toast_msg: Some("已缓存后续 10 章"),
                content_status: self.content_status.clone(),
                search_highlight: self.search_highlight.as_deref(),
            };
            render_reader_view(
                ui,
                &self.controller,
                &self.scene,
                &self.toc,
                &extras,
                &self.strings,
            );
        }
    }

    #[test]
    fn kpw6_reader_chrome_budget_stays_under_212px_p12() {
        let kpw6 = ThemeMetrics::for_profile(DeviceProfile::Paperwhite6, false);
        let text_chrome = kpw6.status_height + kpw6.header_height + kpw6.toolbar_height;
        assert_eq!(text_chrome, 152);
        assert!(text_chrome < 212);

        let comic_chrome_with_strip = text_chrome + 56;
        assert_eq!(comic_chrome_with_strip, 208);
        assert!(comic_chrome_with_strip < 212);
    }

    #[test]
    fn app_config_validates_all_four_app_profiles_including_weread_thoughts_tab() {
        // WeRead (D2=C): search=true, script=false, 1 App Tab "想法" (4 total tabs).
        let weread = ReaderAppConfig {
            search: true,
            script: false,
            source_label: None,
            tabs: vec![ReaderAppTab {
                id: "thoughts".to_owned(),
                label: "想法".to_owned(),
                icon: IconId::List,
                rows: vec![
                    PanelRow::Value {
                        label: "本章".to_owned(),
                        value: "8 条想法 · 14 条划线".to_owned(),
                        button: Some(PanelActionButton::new("同步", "sync_social")),
                    },
                    PanelRow::Switch {
                        label: "显示".to_owned(),
                        text: "热门想法与划线".to_owned(),
                        on: true,
                        enabled: true,
                        action_id: "toggle_popular".to_owned(),
                    },
                    PanelRow::Actions {
                        label: "查看".to_owned(),
                        buttons: vec![
                            PanelActionButton::new("本章全部", "open_chapter_thoughts"),
                            PanelActionButton::new("整书笔记", "open_book_notes"),
                        ],
                    },
                ],
            }],
        };
        assert!(weread.validate().is_ok());

        // Aidoku: 2 App tabs (5 total, max allowed).
        let aidoku = ReaderAppConfig {
            search: false,
            script: false,
            source_label: Some("换图源".to_owned()),
            tabs: vec![
                ReaderAppTab {
                    id: "download".to_owned(),
                    label: "下载".to_owned(),
                    icon: IconId::Download,
                    rows: vec![PanelRow::Actions {
                        label: "下载".to_owned(),
                        buttons: vec![
                            PanelActionButton::new("本话", "dl_cur"),
                            PanelActionButton::new("后续 10 话", "dl_10"),
                            PanelActionButton::new("后续 50 话", "dl_50"),
                        ],
                    }],
                },
                ReaderAppTab {
                    id: "source".to_owned(),
                    label: "图源".to_owned(),
                    icon: IconId::Source,
                    rows: vec![PanelRow::Value {
                        label: "图源".to_owned(),
                        value: "MangaDex · 中文".to_owned(),
                        button: Some(PanelActionButton::new("换源", "change_src")),
                    }],
                },
            ],
        };
        assert!(aidoku.validate().is_ok());

        // 3 App tabs exceeds ceiling -> rejected.
        let mut too_many = aidoku;
        too_many.tabs.push(ReaderAppTab {
            id: "extra".to_owned(),
            label: "更多".to_owned(),
            icon: IconId::More,
            rows: Vec::new(),
        });
        assert!(too_many.validate().is_err());
    }

    #[test]
    fn text_and_comic_reader_states_pass_touch_floor_on_ks1_and_kpw6_light_and_dark() {
        let strings = zh_cn_reader_strings_fixture();
        let fonts = vec![
            ReaderFontEntry {
                id: "NotoSerifSC".to_owned(),
                display_name: "思源宋体".to_owned(),
                source: ReaderFontSource::BuiltIn,
            },
            ReaderFontEntry {
                id: "LXGWWenKai".to_owned(),
                display_name: "霞鹜文楷".to_owned(),
                source: ReaderFontSource::Imported,
            },
        ];

        for profile in [DeviceProfile::Scribe, DeviceProfile::Paperwhite6] {
            for dark in [false, true] {
                // Text states: Immersive, Menu, Display(HQ), Text, FontPicker, AppTab, Drawer(Toc), Drawer(Bookmarks).
                let mut text_ctrl = ReaderController::new(
                    "book-1",
                    "雨夜书摊",
                    ControlProfile::Text(TextControlState::for_profile(profile)),
                    Instant::now(),
                );
                text_ctrl.set_chapter_info(3, 24, "第十章 旧书的气味", 2, 10);
                text_ctrl.panel.display.dark_mode = dark;
                text_ctrl.panel.app_config = ReaderAppConfig {
                    search: true,
                    script: true,
                    source_label: Some("换源".to_owned()),
                    tabs: vec![ReaderAppTab {
                        id: "source".to_owned(),
                        label: "书源".to_owned(),
                        icon: IconId::Source,
                        rows: vec![
                            PanelRow::Value {
                                label: "书源".to_owned(),
                                value: "书海阁 · 共 18 个可用".to_owned(),
                                button: Some(PanelActionButton::new("换源", "change_source")),
                            },
                            PanelRow::Switch {
                                label: "净化".to_owned(),
                                text: "净化正文（12 条规则）".to_owned(),
                                on: true,
                                enabled: true,
                                action_id: "toggle_purify".to_owned(),
                            },
                            PanelRow::Actions {
                                label: "缓存".to_owned(),
                                buttons: vec![
                                    PanelActionButton::new("后续 10 章", "cache_10"),
                                    PanelActionButton::new("后续 50 章", "cache_50"),
                                    PanelActionButton::new("全本", "cache_all"),
                                ],
                            },
                        ],
                    }],
                };

                let text_actions = [
                    None,
                    Some(ReaderAction::ToggleChrome),
                    Some(ReaderAction::SelectTab(ReaderPanelTab::Display)),
                    Some(ReaderAction::SetRefreshPreset(RefreshPreset::HighQuality)),
                    Some(ReaderAction::SelectTab(ReaderPanelTab::ModeSettings)),
                    Some(ReaderAction::ToggleFontPicker),
                    Some(ReaderAction::SelectTab(ReaderPanelTab::App(0))),
                    Some(ReaderAction::OpenDrawer(ReaderDrawerTab::Toc)),
                    Some(ReaderAction::ToggleDrawerJump),
                    Some(ReaderAction::OpenDrawer(ReaderDrawerTab::Bookmarks)),
                ];

                let theme = ThemeMetrics::for_profile(profile, dark);
                let backend = HeadlessBackend::new_for_profile(profile, Rotation::Deg0, false);
                let mut rt = EinkRuntime::new(
                    ReaderHarness {
                        controller: text_ctrl,
                        scene: sample_text_scene(),
                        toc: sample_toc(),
                        status: sample_status(),
                        fonts: fonts.clone(),
                        strings: strings.clone(),
                        content_status: ReaderContentStatus::Ready,
                        search_highlight: Some("旧书".to_owned()),
                    },
                    backend,
                    theme,
                )
                .with_fonts(FontRegistry::new_fallback());

                for act in text_actions {
                    if let Some(a) = act {
                        let mut ctx = AppContext::new(theme);
                        rt.app_mut().update(a, &mut ctx);
                    }
                    let _ = rt.render_frame(RefreshIntent::UiNormal).unwrap();
                    rt.backend().assert_min_touch_targets(rt.arena());
                }

                // Also verify R14/R15 loading and failure status boxes + C8 bookmark undo.
                rt.app_mut().controller.set_chrome_visible(false);
                rt.app_mut().content_status = ReaderContentStatus::Loading {
                    detail: Some("书海阁".to_owned()),
                    cancellable: true,
                };
                let _ = rt.render_frame(RefreshIntent::UiNormal).unwrap();
                rt.backend().assert_min_touch_targets(rt.arena());

                rt.app_mut().content_status = ReaderContentStatus::Failed {
                    detail: Some("书海阁 · 网络超时".to_owned()),
                };
                let _ = rt.render_frame(RefreshIntent::UiNormal).unwrap();
                rt.backend().assert_min_touch_targets(rt.arena());

                // Comic states: Immersive, Menu+ChapterStrip, Scrub->Return, Display(Fast), Comic(Strip), AppTab, Lightbox, C9/C10.
                let mut comic_ctrl = ReaderController::new(
                    "comic-1",
                    "归航日志",
                    ControlProfile::Comic(ComicControlState::default()),
                    Instant::now(),
                );
                comic_ctrl.set_chapter_info(2, 42, "第 23 话 归航", 7, 12);
                comic_ctrl.panel.display.dark_mode = dark;
                comic_ctrl.panel.app_config = ReaderAppConfig {
                    search: false,
                    script: false,
                    source_label: Some("换图源".to_owned()),
                    tabs: vec![ReaderAppTab {
                        id: "download".to_owned(),
                        label: "下载".to_owned(),
                        icon: IconId::Download,
                        rows: vec![
                            PanelRow::Actions {
                                label: "下载".to_owned(),
                                buttons: vec![
                                    PanelActionButton::new("本话", "dl_cur"),
                                    PanelActionButton::new("后续 10 话", "dl_10"),
                                    PanelActionButton::new("后续 50 话", "dl_50"),
                                ],
                            },
                            PanelRow::Segmented {
                                label: "画质".to_owned(),
                                options: vec!["原图".into(), "高清".into(), "标清".into()],
                                selected: 1,
                                action_ids: vec!["q0".into(), "q1".into(), "q2".into()],
                            },
                        ],
                    }],
                };

                let comic_actions = [
                    None,
                    Some(ReaderAction::ToggleChrome),
                    Some(ReaderAction::ScrubComicPage(3)),
                    Some(ReaderAction::ReturnFromComicJump),
                    Some(ReaderAction::SelectTab(ReaderPanelTab::Display)),
                    Some(ReaderAction::SetRefreshPreset(RefreshPreset::Fast)),
                    Some(ReaderAction::SelectTab(ReaderPanelTab::ModeSettings)),
                    Some(ReaderAction::SetComicLayout(ComicLayoutMode::VerticalStrip)),
                    Some(ReaderAction::SelectTab(ReaderPanelTab::App(0))),
                    Some(ReaderAction::OpenLightbox),
                ];

                let backend2 = HeadlessBackend::new_for_profile(profile, Rotation::Deg0, false);
                let mut rt2 = EinkRuntime::new(
                    ReaderHarness {
                        controller: comic_ctrl,
                        scene: sample_comic_scene(),
                        toc: sample_toc(),
                        status: sample_status(),
                        fonts: fonts.clone(),
                        strings: strings.clone(),
                        content_status: ReaderContentStatus::Ready,
                        search_highlight: None,
                    },
                    backend2,
                    theme,
                )
                .with_fonts(FontRegistry::new_fallback());

                for act in comic_actions {
                    if let Some(a) = act {
                        let mut ctx = AppContext::new(theme);
                        rt2.app_mut().update(a, &mut ctx);
                    }
                    let _ = rt2.render_frame(RefreshIntent::UiNormal).unwrap();
                    rt2.backend().assert_min_touch_targets(rt2.arena());
                }

                rt2.app_mut().controller.apply_action(
                    ReaderAction::CloseLightbox,
                    None,
                    Instant::now(),
                );
                rt2.app_mut().content_status = ReaderContentStatus::Failed {
                    detail: Some("MangaDex · 网络超时".to_owned()),
                };
                let _ = rt2.render_frame(RefreshIntent::UiNormal).unwrap();
                rt2.backend().assert_min_touch_targets(rt2.arena());
            }
        }
    }

    #[test]
    fn composite_scene_hit_rich_span_hits_dashed_underline_thought_sentence() {
        let PageScene::Composite(comp) = sample_text_scene() else {
            panic!("expected composite scene");
        };
        let first_line = &comp.page.lines[0];
        let tap_x = 64 + first_line.indent as i32 + 24;
        let tap_y = 56 + first_line.y as i32 + 10;
        let hit = comp.hit_rich_span(tap_x, tap_y, 64, 56, true);
        assert!(hit.is_some(), "expected hit on dashed-underline thought span");
        assert_eq!(hit.unwrap().0, 0);

        // Tapping outside content returns None.
        assert!(comp.hit_rich_span(5, 5, 64, 56, true).is_none());
    }

    #[test]
    fn layout_bound_emr_ink_key_isolates_different_typography_and_restores_on_return() {
        let PageScene::Composite(comp) = sample_text_scene() else {
            panic!("expected composite scene");
        };
        let sig_a = InkLayoutSignature {
            font_hash: 1,
            font_size_px: 24,
            line_height_tenths: 16,
            margin_left: 64,
            margin_top: 56,
            vertical: false,
            rotated_180: false,
        };
        let sig_b = InkLayoutSignature {
            font_size_px: 28,
            ..sig_a
        };
        let k_a1 = build_layout_bound_annotation_key("book-1", 0, &comp.source, &comp.page, sig_a)
            .unwrap();
        let k_b = build_layout_bound_annotation_key("book-1", 0, &comp.source, &comp.page, sig_b)
            .unwrap();
        let k_a2 = build_layout_bound_annotation_key("book-1", 0, &comp.source, &comp.page, sig_a)
            .unwrap();
        assert_ne!(k_a1, k_b, "layout change must hide previous strokes");
        assert_eq!(k_a1, k_a2, "restoring original layout must recover strokes");
        let _ = FontChoice::Songti;
    }
}
