//! Unified Kindle E-ink reader architecture shared across ALL 4 Kindle reader
//! applications (`weread`, `legado-kindle`, `bilicomics`, and `aidokuForKindle`):
//! - [`scene`]: Unified [`PageScene`] (`FullBleedRaster` zero-overhead comic
//!   scanout + `Composite` shaped text with rich spans, inline images, and
//!   reflowable EMR ink) and shared [`ImageLightboxState`] backed by
//!   `kindle_comic_kit::ZoomPanState`.
//! - [`control`]: Declarative [`ReaderControlPanel`] & [`ControlProfile`]
//!   (`Text` vs `Comic`), [`ReaderExtensionSlot`] business hooks,
//!   [`ReaderPanelTab`], and unified [`ReaderAction`].
//! - [`controller`]: Unified [`ReaderController`] state machine owning chrome
//!   visibility, active tab, progress debounce (`ProgressFlushPolicy`), reading
//!   session timer (`elapsed_secs`), bookmarks, reflowable normalized EMR ink
//!   (`ReflowableInkStore`), lightbox state, and unified gesture mapping.
//! - [`view`]: ONE single composable E-ink UI component [`render_reader_view`]
//!   adapting automatically between Kindle Scribe (KSC) and Paperwhite 6 (KPW6).

pub mod control;
pub mod controller;
pub mod engine;
pub mod scene;
pub mod view;

pub use control::{
    BookmarkEntry, ChineseScript, ComicControlState, ComicDirection, ComicLayoutMode,
    ControlProfile, DisplaySettings, ReaderAction, ReaderControlPanel, ReaderExtensionSlot,
    ReaderMode, ReaderPanelTab, SlotPlacement, TextAlignment, TextControlState, TextOrientation,
    TocItem,
};
pub use controller::{
    DisplaySettingsDelta, InkAnchor, NavigationRequest, ReaderController, ReaderEventResult,
    ReflowableInkStore,
};
pub use engine::{
    ArcGlyphMeasurer, ComicViewportFrame, ComicViewportOptions, ComicViewportOutcome,
    MAX_VERTICAL_STRIP_WINDOW_TILES, ReaderEngineViewport, TextPrelayoutCache,
    build_annotation_page_key, build_comic_page_scene, build_text_page_scene,
    compose_comic_viewport, compute_page_anchor_hash, compute_vertical_strip_height,
    empty_text_page_scene, is_toc_tab_active, pack_prepared_page_to_fb, save_ink_if_dirty,
    split_wide_spread_pair_to_fb,
};
pub use kindle_comic_kit::render::{
    ComicRenderOptions, pack_prepared_page_with_adjustments, pack_upright_buffer_to_fb,
    render_double_spread_to_fb, render_panel_box_to_fb, render_vertical_strip_to_fb,
    render_zoomed_page_to_fb, shared_decode_buffer_pool, split_wide_spread_to_fb,
    upright_canvas_size,
};
pub use kindle_eink_ui::stylus::replay_saved_strokes;
pub use scene::{
    CompositePageScene, ImageLightboxState, NormalizedInkPoint, PageScene, ReflowableInkStroke,
};
pub use view::{render_reader_view, render_reader_view_mapped};

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use kindle_book_kit::{FlushReason, ProgressFlushPolicy};
    use kindle_eink_ui::arena::Ui;
    use kindle_eink_ui::headless::HeadlessBackend;
    use kindle_eink_ui::input::Gesture;
    use kindle_eink_ui::runtime::{AppContext, EinkApp, EinkRuntime};
    use kindle_eink_ui::stylus::StylusTool;
    use kindle_eink_ui::theme::ThemeMetrics;
    use kindle_eink_ui::types::{
        FontFamily, GrayImageRef, ImageFit, InlineImageSlot, RectI32, RefreshIntent, RichTextSpan,
        SurfaceClass, TextSpanStyle,
    };
    use kindle_hw::profile::DeviceProfile;
    use kindle_imaging::SpatialDither;
    use kindle_text_layout::{EstimateMeasurer, LayoutConfig, paginate};

    use super::*;

    struct TestReaderApp {
        controller: ReaderController,
        scene: PageScene,
        toc: Vec<TocItem>,
        triggered_extensions: Vec<String>,
        now: Instant,
    }

    impl EinkApp for TestReaderApp {
        type Action = ReaderAction;

        fn update(&mut self, action: Self::Action, ctx: &mut AppContext<Self::Action>) {
            let res = self
                .controller
                .apply_action(action, Some(&self.scene), self.now);
            if let Some(ext) = res.extension_triggered {
                self.triggered_extensions.push(ext);
            }
            ctx.set_dark_mode(self.controller.panel.display.dark_mode);
            ctx.request_refresh(res.refresh_intent);
        }

        fn view(&self, ui: &mut Ui<'_, Self::Action>) {
            render_reader_view(ui, &self.controller, &self.scene, &self.toc);
        }
    }

    fn sample_illustration(w: u32, h: u32, generation: u64) -> GrayImageRef {
        let mut px = vec![255u8; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                // Checkerboard + diagonal stroke for unmistakable non-blank raster signal.
                let val = if ((x / 16) + (y / 16)) % 2 == 0 {
                    68
                } else {
                    204
                };
                px[(y * w + x) as usize] = val;
            }
        }
        GrayImageRef::from_vec(px, w, h, generation, SurfaceClass::PhotoRaw)
    }

    fn build_text_scene(logical_w: u32, logical_h: u32) -> PageScene {
        let source: Arc<str> = Arc::from(
            "第一章 统一阅读器引擎\n\n\
             在 Kindle Scribe 与 Paperwhite 6 上，文字书与漫画共享同一套 PageScene 与控制面板组件。\
             点击书内插图即可进入与漫画缩放完全一致的 ImageLightboxState，同时手写批注按归一化坐标自动重排。"
                .repeat(4),
        );
        let cfg = LayoutConfig {
            width: (logical_w as f32 - 96.0).max(200.0),
            height: (logical_h as f32 - 120.0).max(200.0),
            font_size: 22.0,
            ..LayoutConfig::default()
        };
        let doc = paginate(&source, &cfg, &EstimateMeasurer);
        let page = Arc::new(doc.pages.into_iter().next().expect("at least one page"));

        let spans = vec![RichTextSpan::new(
            0,
            24.min(source.len()),
            TextSpanStyle {
                bold: true,
                underline: true,
                ..TextSpanStyle::default()
            },
        )];
        let inline_img = InlineImageSlot {
            rect: RectI32::new(60, 260, 220, 140),
            image: sample_illustration(220, 140, 11),
            fit: ImageFit::Contain,
        };
        let stroke = ReflowableInkStroke::from_page_points(
            StylusTool::Pen,
            2.5,
            &[(80.0, 120.0, 2000), (240.0, 125.0, 2100)],
            RectI32::new(0, 0, logical_w as i32, logical_h as i32),
        );

        PageScene::Composite(
            CompositePageScene::new(page, source, cfg, FontFamily::Serif)
                .with_spans(spans)
                .with_inline_images(vec![inline_img])
                .with_ink_strokes(vec![stroke]),
        )
    }

    fn build_comic_scene() -> PageScene {
        PageScene::FullBleedRaster(sample_illustration(360, 520, 42))
    }

    fn sample_toc() -> Vec<TocItem> {
        (0..10)
            .map(|i| TocItem::new(i, format!("Chapter {}", i + 1)).with_meta(format!("P{}", i * 12 + 1)))
            .collect()
    }

    fn count_non_white_pixels(backend: &HeadlessBackend) -> usize {
        let (luma, _, _) = backend.snapshot_upright_luma();
        luma.iter().filter(|&&p| p < 245).count()
    }

    #[test]
    fn unified_render_reader_view_renders_text_and_comic_on_both_ksc_and_kpw6() {
        let now = Instant::now();

        for profile in [DeviceProfile::Scribe, DeviceProfile::Paperwhite6] {
            let (lw, lh) = profile.logical_size(false);

            // --- Mode 1: Text reader with inline image + lightbox + reflowable ink + extensions ---
            let mut text_ctrl = ReaderController::new(
                "book-1",
                "Three-Body Problem",
                ControlProfile::Text(TextControlState::for_viewport(lw)),
                now,
            );
            text_ctrl.set_chapter_info(0, 10, "Ch 1: Silent Spring", 0, 8);
            text_ctrl.panel.extensions = vec![
                ReaderExtensionSlot::new("thoughts", "Thoughts")
                    .with_placement(SlotPlacement::TopBar),
                ReaderExtensionSlot::new("change_source", "Change Source"),
                ReaderExtensionSlot::new("purify", "Purify"),
            ];

            let text_app = TestReaderApp {
                controller: text_ctrl,
                scene: build_text_scene(lw, lh),
                toc: sample_toc(),
                triggered_extensions: Vec::new(),
                now,
            };
            let backend = HeadlessBackend::new_for_profile(profile, kindle_eink_ui::Rotation::Deg0, false);
            let theme = ThemeMetrics::for_profile(profile, false);
            let mut rt = EinkRuntime::new(text_app, backend, theme);

            // Render clean text page (chrome hidden).
            rt.render_frame(RefreshIntent::CleanFlash).unwrap();
            assert!(
                count_non_white_pixels(rt.backend()) > 500,
                "Text page render on {profile:?} must not be blank"
            );

            // Open chrome & iterate every shared tab (TOC, Bookmarks, Display, Text Settings, Extensions).
            for tab in [
                ReaderPanelTab::Toc,
                ReaderPanelTab::Bookmarks,
                ReaderPanelTab::Display,
                ReaderPanelTab::ModeSettings,
                ReaderPanelTab::Extensions,
            ] {
                rt.app_mut()
                    .controller
                    .apply_action(ReaderAction::SelectTab(tab), None, now);
                rt.render_frame(RefreshIntent::UiNormal).unwrap();
                rt.backend().assert_min_touch_targets(rt.arena());
            }

            // Verify extension slot hit box exists and dispatches `ReaderAction::Extension("thoughts")`.
            let ext_action = rt
                .arena()
                .hit_boxes()
                .iter()
                .find_map(|hb| match &hb.action {
                    ReaderAction::Extension(id) if id == "thoughts" => Some(hb.action.clone()),
                    _ => None,
                })
                .expect("thoughts extension slot must be present in hit boxes");
            let mut ctx = AppContext::new(theme);
            rt.app_mut().update(ext_action, &mut ctx);
            assert_eq!(rt.app().triggered_extensions, vec!["thoughts".to_string()]);

            // Close chrome and tap inline illustration to open shared ImageLightbox, zoom in, and render!
            rt.app_mut().controller.set_chrome_visible(false);
            let tap_inline = rt.app().controller.map_gesture(
                Gesture::Tap { x: 100, y: 300 },
                lw as f32,
                lh as f32,
                Some(&rt.app().scene),
            );
            assert_eq!(tap_inline, Some(ReaderAction::OpenInlineImage(0)));
            let scene_clone = rt.app().scene.clone();
            rt.app_mut()
                .controller
                .apply_action(ReaderAction::OpenInlineImage(0), Some(&scene_clone), now);
            rt.app_mut()
                .controller
                .apply_action(ReaderAction::LightboxZoomStep(2), Some(&scene_clone), now);
            assert!(rt.app().controller.lightbox().unwrap().is_zoomed());
            rt.render_frame(RefreshIntent::UiNormal).unwrap();
            rt.backend().assert_min_touch_targets(rt.arena());
            rt.backend().assert_du_updates_strictly_binary();

            // --- Mode 2: Comic reader with FullBleedRaster + Comic settings + extensions ---
            let mut comic_ctrl = ReaderController::new(
                "manga-1",
                "Akira Vol. 1",
                ControlProfile::Comic(ComicControlState::default()),
                now,
            );
            comic_ctrl.set_chapter_info(2, 12, "Episode 3", 4, 24);
            comic_ctrl.panel.extensions = vec![
                ReaderExtensionSlot::new("download", "Download")
                    .with_placement(SlotPlacement::TopBar),
                ReaderExtensionSlot::new("unlock", "Unlock"),
                ReaderExtensionSlot::new("source_settings", "Source Settings"),
            ];

            let comic_app = TestReaderApp {
                controller: comic_ctrl,
                scene: build_comic_scene(),
                toc: sample_toc(),
                triggered_extensions: Vec::new(),
                now,
            };
            let comic_backend =
                HeadlessBackend::new_for_profile(profile, kindle_eink_ui::Rotation::Deg0, false);
            let mut comic_rt = EinkRuntime::new(comic_app, comic_backend, theme);

            // Render clean full-bleed comic page.
            comic_rt.render_frame(RefreshIntent::CleanFlash).unwrap();
            assert!(
                count_non_white_pixels(comic_rt.backend()) > 1000,
                "Comic page render on {profile:?} must not be blank"
            );

            // Render Comic ModeSettings, Display, and Extensions tabs + switch dither to BlueNoise.
            comic_rt.app_mut().controller.apply_action(
                ReaderAction::SelectTab(ReaderPanelTab::ModeSettings),
                None,
                now,
            );
            comic_rt.app_mut().controller.apply_action(
                ReaderAction::SetComicDither(SpatialDither::BlueNoise),
                None,
                now,
            );
            comic_rt.render_frame(RefreshIntent::UiNormal).unwrap();
            comic_rt.backend().assert_min_touch_targets(comic_rt.arena());

            comic_rt.app_mut().controller.apply_action(
                ReaderAction::SelectTab(ReaderPanelTab::Extensions),
                None,
                now,
            );
            comic_rt.render_frame(RefreshIntent::UiNormal).unwrap();
            comic_rt.backend().assert_min_touch_targets(comic_rt.arena());

            let unlock_act = comic_rt
                .arena()
                .hit_boxes()
                .iter()
                .find_map(|hb| match &hb.action {
                    ReaderAction::Extension(id) if id == "unlock" => Some(hb.action.clone()),
                    _ => None,
                })
                .expect("unlock extension slot must be present in comic hit boxes");
            let mut comic_ctx = AppContext::new(theme);
            comic_rt.app_mut().update(unlock_act, &mut comic_ctx);
            assert_eq!(
                comic_rt.app().triggered_extensions,
                vec!["unlock".to_string()]
            );

            comic_rt.backend().assert_du_updates_strictly_binary();
        }
    }

    #[test]
    fn composite_page_scene_renders_reflowable_ink_strokes_and_survives_chrome_toggle() {
        let now = Instant::now();
        let profile = DeviceProfile::Scribe;
        let (lw, lh) = profile.logical_size(false);
        let theme = ThemeMetrics::for_profile(profile, false);

        let make_scene = |with_ink: bool| -> PageScene {
            let source: Arc<str> = Arc::from("Minimal text at top.");
            let cfg = LayoutConfig {
                width: (lw as f32 - 80.0).max(200.0),
                height: (lh as f32 - 120.0).max(200.0),
                font_size: 20.0,
                ..LayoutConfig::default()
            };
            let doc = paginate(&source, &cfg, &EstimateMeasurer);
            let page = Arc::new(doc.pages.into_iter().next().unwrap());
            let mut scene = CompositePageScene::new(page, source, cfg, FontFamily::Serif);
            if with_ink {
                let stroke = ReflowableInkStroke::from_page_points(
                    StylusTool::Pen,
                    5.0,
                    &[
                        (100.0, 500.0, 3200),
                        (250.0, 520.0, 3200),
                        (400.0, 540.0, 3200),
                    ],
                    RectI32::new(0, 0, lw as i32, lh as i32),
                );
                scene = scene.with_ink_strokes(vec![stroke]);
            }
            PageScene::Composite(scene)
        };

        let render_dark_count = |with_ink: bool, toggle_chrome: bool| -> usize {
            let ctrl = ReaderController::new(
                "ink-book",
                "Ink Test",
                ControlProfile::Text(TextControlState::for_viewport(lw)),
                now,
            );
            let app = TestReaderApp {
                controller: ctrl,
                scene: make_scene(with_ink),
                toc: Vec::new(),
                triggered_extensions: Vec::new(),
                now,
            };
            let backend = HeadlessBackend::new_for_profile(
                profile,
                kindle_eink_ui::surface::Rotation::Deg0,
                false,
            );
            let mut rt = EinkRuntime::new(app, backend, theme);
            rt.render_frame(RefreshIntent::PageTurn { swipe: None }).unwrap();
            if toggle_chrome {
                rt.app_mut().controller.apply_action(ReaderAction::ToggleChrome, None, now);
                rt.render_frame(RefreshIntent::UiNormal).unwrap();
                rt.app_mut().controller.apply_action(ReaderAction::ToggleChrome, None, now);
                rt.render_frame(RefreshIntent::UiNormal).unwrap();
            }
            count_non_white_pixels(rt.backend())
        };

        let base_pixels = render_dark_count(false, false);
        let inked_pixels = render_dark_count(true, false);
        let after_chrome_pixels = render_dark_count(true, true);
        assert!(
            inked_pixels > base_pixels + 200,
            "reflowable ink strokes must visibly rasterize onto CompositePageScene (base={base_pixels}, inked={inked_pixels})"
        );
        assert_eq!(
            after_chrome_pixels, inked_pixels,
            "ink strokes must survive chrome open/close without erasure"
        );
    }

    #[test]
    fn controller_tracks_progress_debounce_session_timer_and_reflowable_ink() {
        let t0 = Instant::now();
        let mut ctrl = ReaderController::new(
            "book-42",
            "Reflow Test",
            ControlProfile::Text(TextControlState::default()),
            t0,
        );
        ctrl.set_chapter_info(0, 3, "Ch 1", 0, 5);
        ctrl.set_flush_policy(ProgressFlushPolicy {
            idle_debounce: Duration::from_secs(5),
            max_turns_before_flush: 3,
            flush_on_chapter_change: true,
            flush_on_sleep_or_exit: true,
        });

        // Turn 1: dirty but below threshold and before debounce.
        let r1 = ctrl.apply_action(ReaderAction::NextPage, None, t0 + Duration::from_secs(1));
        assert_eq!(ctrl.page_index(), 1);
        assert_eq!(r1.flush_due, None);
        assert_eq!(ctrl.check_progress_flush(t0 + Duration::from_secs(4)), None);
        assert_eq!(
            ctrl.check_progress_flush(t0 + Duration::from_secs(6)),
            Some(FlushReason::IdleDebounce)
        );

        // Turn 2 and Turn 3 hit TurnThreshold.
        let _ = ctrl.apply_action(ReaderAction::NextPage, None, t0 + Duration::from_secs(2));
        let r3 = ctrl.apply_action(ReaderAction::NextPage, None, t0 + Duration::from_secs(3));
        assert_eq!(r3.flush_due, Some(FlushReason::TurnThreshold));
        ctrl.mark_progress_flushed();
        assert_eq!(ctrl.check_progress_flush(t0 + Duration::from_secs(30)), None);

        // Reading session timer accumulates active time and excludes paused intervals.
        assert_eq!(ctrl.elapsed_secs(t0 + Duration::from_secs(10)), 10);
        ctrl.pause_session(t0 + Duration::from_secs(10));
        assert_eq!(ctrl.elapsed_secs(t0 + Duration::from_secs(60)), 10);
        ctrl.resume_session(t0 + Duration::from_secs(60));
        assert_eq!(ctrl.elapsed_secs(t0 + Duration::from_secs(65)), 15);

        // Reflowable EMR ink normalizes on KSC and projects faithfully onto KPW6 bounds.
        let ksc_box = RectI32::new(64, 56, 800, 1000);
        let kpw6_box = RectI32::new(40, 48, 550, 700);
        let stroke = ReflowableInkStroke::from_page_points(
            StylusTool::Pen,
            3.0,
            &[(464.0, 556.0, 1024)], // exact center of ksc_box
            ksc_box,
        );
        let anchor = ctrl.current_ink_anchor();
        ctrl.ink_store.add_stroke(anchor.clone(), stroke);
        assert_eq!(ctrl.ink_store.total_strokes(), 1);

        let projected = ctrl.ink_store.strokes_for(&anchor)[0].project_to_rect(kpw6_box);
        let (px, py, pressure) = projected[0];
        assert!((px - (40.0 + 275.0)).abs() < 0.2, "expected KPW6 center x, got {px}");
        assert!((py - (48.0 + 350.0)).abs() < 0.2, "expected KPW6 center y, got {py}");
        assert_eq!(pressure, 1024);

        // Undo removes the stroke cleanly.
        ctrl.apply_action(ReaderAction::UndoInkStroke, None, t0 + Duration::from_secs(70));
        assert_eq!(ctrl.ink_store.total_strokes(), 0);

        // Toggle bookmark and verify state.
        assert!(!ctrl.is_current_bookmarked());
        ctrl.apply_action(ReaderAction::ToggleBookmark, None, t0 + Duration::from_secs(71));
        assert!(ctrl.is_current_bookmarked());
        assert_eq!(ctrl.bookmarks().len(), 1);
    }

    #[derive(Clone, Debug, PartialEq)]
    enum HostAction {
        Reader(ReaderAction),
    }

    struct HostMappedApp {
        controller: ReaderController,
        scene: PageScene,
        toc: Vec<TocItem>,
        last_ext: Option<String>,
        now: Instant,
    }

    impl EinkApp for HostMappedApp {
        type Action = HostAction;

        fn update(&mut self, action: HostAction, ctx: &mut AppContext<HostAction>) {
            let HostAction::Reader(ra) = action;
            let res = self.controller.apply_action(ra, None, self.now);
            if let Some(id) = res.extension_triggered {
                self.last_ext = Some(id);
            }
            ctx.request_refresh(res.refresh_intent);
        }

        fn view(&self, ui: &mut Ui<'_, HostAction>) {
            render_reader_view_mapped(
                ui,
                &self.controller,
                &self.scene,
                &self.toc,
                HostAction::Reader,
            );
        }
    }

    #[test]
    fn render_reader_view_mapped_and_kpw6_chrome_dirty_ratio_under_25_percent() {
        let kpw6_text = TextControlState::for_profile(DeviceProfile::Paperwhite6);
        assert!(!kpw6_text.emr_ink_enabled);
        assert_eq!(kpw6_text.margins, kindle_book_kit::ReaderMargins::STANDARD);

        let now = Instant::now();
        let mut ctrl = ReaderController::new(
            "b1",
            "Demo Comic",
            ControlProfile::Comic(ComicControlState::default()),
            now,
        );
        ctrl.set_chapter_info(0, 3, "Ch 1", 0, 10);
        ctrl.panel.display.supports_warmth = true;
        ctrl.panel.extensions = vec![
            ReaderExtensionSlot::new("source_settings", "Source")
                .with_placement(SlotPlacement::TopBar),
        ];
        let img = GrayImageRef::new(Arc::from(vec![0xE8u8; 64 * 96]), 64, 96, 1, SurfaceClass::PhotoRaw);
        let app = HostMappedApp {
            controller: ctrl,
            scene: PageScene::FullBleedRaster(img),
            toc: vec![TocItem::new(0, "Ch 1")],
            last_ext: None,
            now,
        };
        let backend = HeadlessBackend::new_kpw6();
        let theme = ThemeMetrics::for_profile(DeviceProfile::Paperwhite6, false);
        assert_eq!((theme.logical_width, theme.logical_height), (636, 848));
        assert_eq!((theme.physical_width, theme.physical_height), (1272, 1696));

        let mut rt = EinkRuntime::new(app, backend, theme);
        let _ = rt.render_frame(RefreshIntent::Auto).unwrap();
        let _ = rt.dispatch(HostAction::Reader(ReaderAction::ToggleChrome)).unwrap();
        let toggle_dirty = rt.backend().last_frame().unwrap().dirty_ratio;
        assert!(
            toggle_dirty < 0.25,
            "KPW6 unified reader chrome toggle dirty ratio must be < 0.25, got {toggle_dirty:.4}"
        );
        rt.backend().assert_min_touch_targets(rt.arena());
        rt.backend().assert_du_updates_strictly_binary();

        let _ = rt
            .dispatch(HostAction::Reader(ReaderAction::Extension(
                "source_settings".into(),
            )))
            .unwrap();
        assert_eq!(rt.app().last_ext.as_deref(), Some("source_settings"));
    }

    #[test]
    fn render_reader_view_mapped_hits_direct_scanout_on_rotated_scribe_framebuffer() {
        use kindle_eink_ui::runtime::DisplayBackend;
        use kindle_eink_ui::surface::{PhysicalSurface, Rotation, SurfaceGeometry};
        use kindle_hw::epdc::FrameRenderSpec;

        struct ScanoutSpyBackend {
            inner: HeadlessBackend,
            direct_scanout_calls: usize,
        }
        impl DisplayBackend for ScanoutSpyBackend {
            fn geometry(&self) -> SurfaceGeometry {
                self.inner.geometry()
            }
            fn surface_mut(&mut self) -> PhysicalSurface<'_> {
                self.inner.surface_mut()
            }
            fn present(&mut self, plan: &kindle_eink_ui::diff::DamagePlan) -> std::io::Result<()> {
                self.inner.present(plan)
            }
            fn present_direct_scanout(
                &mut self,
                image: &GrayImageRef,
                plan: &kindle_eink_ui::diff::DamagePlan,
            ) -> std::io::Result<()> {
                self.direct_scanout_calls += 1;
                self.inner.present_direct_scanout(image, plan)
            }
        }

        let now = Instant::now();
        let mut ctrl = ReaderController::new(
            "b-ksc",
            "Scribe Comic",
            ControlProfile::Comic(ComicControlState::default()),
            now,
        );
        ctrl.set_chapter_info(0, 2, "Ch 1", 0, 8);
        let inner =
            HeadlessBackend::new_for_profile(DeviceProfile::Scribe, Rotation::Deg90, false);
        let geom = inner.geometry();
        let spec = FrameRenderSpec {
            width: geom.fb_width,
            height: geom.fb_height,
            rotation: 90,
            invert: false,
            black_and_white: false,
        };
        let img = GrayImageRef::from_preencoded(
            Arc::from(vec![0xD0u8; (geom.fb_width * geom.fb_height) as usize]),
            spec,
            1,
            SurfaceClass::PhotoRaw,
        );
        let app = HostMappedApp {
            controller: ctrl,
            scene: PageScene::FullBleedRaster(img),
            toc: vec![TocItem::new(0, "Ch 1")],
            last_ext: None,
            now,
        };
        let spy = ScanoutSpyBackend {
            inner,
            direct_scanout_calls: 0,
        };
        let theme = ThemeMetrics::for_profile(DeviceProfile::Scribe, true);
        let mut rt = EinkRuntime::new(app, spy, theme);
        let _ = rt
            .render_frame(RefreshIntent::PageTurn { swipe: None })
            .unwrap();
        assert_eq!(
            rt.backend().direct_scanout_calls,
            1,
            "render_reader_view_mapped must hit direct scanout on 90°-rotated Scribe framebuffer"
        );
        let chrome_plan = rt
            .dispatch(HostAction::Reader(ReaderAction::ToggleChrome))
            .unwrap();
        let (pw, ph) = geom.canvas_size();
        let dirty = chrome_plan.dirty_ratio(pw, ph);
        // Landscape logical height is 930 dp vs 1240 dp portrait, so top + bottom
        // chrome bars + 64 px tile rounding span ~31% of the shorter vertical axis
        // (while portrait stays strictly < 25%).
        assert!(
            dirty < 0.35,
            "rotated landscape Scribe chrome toggle dirty ratio must stay compact, got {dirty:.4}"
        );
    }

    #[test]
    fn apply_action_populates_display_delta_page_changed_and_zoom_reset() {
        let now = Instant::now();
        let mut ctrl = ReaderController::new(
            "book-delta",
            "Delta Book",
            ControlProfile::Comic(ComicControlState::default()),
            now,
        );
        ctrl.set_chapter_info(0, 2, "Ch 1", 0, 5);

        let r_dark = ctrl.apply_action(ReaderAction::ToggleDarkMode, None, now);
        assert_eq!(r_dark.display_delta.dark_mode, Some(true));
        assert!(!r_dark.display_delta.is_empty());
        assert!(!r_dark.page_changed);

        let r_fl = ctrl.apply_action(ReaderAction::SetFrontlightPreset(18, 9), None, now);
        assert_eq!(r_fl.display_delta.frontlight_brightness, Some(18));
        assert_eq!(r_fl.display_delta.frontlight_warmth, Some(9));
        assert!(r_fl.display_delta.any_frontlight());
        assert!(!r_fl.display_delta.any_refresh_policy());

        let r_ref = ctrl.apply_action(
            ReaderAction::SetRefreshPreset(kindle_hw::refresh_policy::RefreshPreset::HighQuality),
            None,
            now,
        );
        assert_eq!(
            r_ref.display_delta.refresh_preset,
            Some(kindle_hw::refresh_policy::RefreshPreset::HighQuality)
        );
        assert!(r_ref.display_delta.any_refresh_policy());

        let r_every = ctrl.apply_action(ReaderAction::SetFullRefreshEvery(12), None, now);
        assert_eq!(r_every.display_delta.full_refresh_every, Some(12));

        let r_flash = ctrl.apply_action(ReaderAction::TriggerFullRefresh, None, now);
        assert!(r_flash.display_delta.full_refresh_requested);

        let r_turn = ctrl.apply_action(ReaderAction::NextPage, None, now);
        assert!(r_turn.page_changed);
        assert!(r_turn.display_delta.is_empty());

        let r_zoom = ctrl.apply_action(ReaderAction::ResetComicZoom, None, now);
        assert!(r_zoom.comic_zoom_reset);
    }

    #[test]
    fn unified_engine_helpers_preserve_zero_copy_arc_and_toc_guard() {
        let now = Instant::now();
        let mut ctrl = ReaderController::new(
            "book-eng",
            "Engine Book",
            ControlProfile::Text(TextControlState::default()),
            now,
        );
        assert!(!is_toc_tab_active(&ctrl));
        let _ = ctrl.apply_action(ReaderAction::SelectTab(ReaderPanelTab::Toc), None, now);
        assert!(is_toc_tab_active(&ctrl));

        let page = Arc::new(kindle_text_layout::LaidOutPage {
            page_index: 0,
            lines: Vec::new(),
            byte_start: 0,
            byte_end: 0,
            block_boxes: Vec::new(),
        });
        let source: Arc<str> = Arc::from("hello");
        let scene = build_text_page_scene(
            Arc::clone(&page),
            Arc::clone(&source),
            kindle_text_layout::LayoutConfig::default(),
            FontFamily::Serif,
            None,
            None,
        );
        let PageScene::Composite(comp) = scene else {
            panic!("expected composite scene");
        };
        assert!(Arc::ptr_eq(&comp.page, &page));
        assert!(Arc::ptr_eq(&comp.source, &source));

        let empty = empty_text_page_scene(FontFamily::Sans);
        assert!(matches!(empty, PageScene::Composite(_)));
    }
}
