//! Wave 1 automated dual-device golden-frame visual regression (KSC + KPW6 x
//! light/dark x portrait/landscape) and 500-turn / 100-sleep-wake RSS & FD
//! soak test suite.

use std::sync::{Arc, Mutex};
use std::time::Duration;

static PROCESS_RSS_LOCK: Mutex<()> = Mutex::new(());

use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::types::{
    BoxStyle, Edges, FontFamily, GrayImageRef, ImageFit, InkStrokeOverlay, InlineImageSlot,
    LayoutStyle, PressStyle, RectI32, RefreshIntent, Size, SurfaceClass, TextStyle,
};
use kindle_eink_ui::widgets::{bottom_nav, modal_dialog, page_header};
use kindle_eink_ui::{
    AppContext, EinkApp, EinkRuntime, EventLoopCore, FontRegistry, HeadlessBackend, PreviewConfig,
    PreviewSession, Rotation, ThemeMetrics, Ui,
};
use kindle_hw::profile::DeviceProfile;
use kindle_hw::supervisor_sock::{IpcMessage, IpcMsgType};
use kindle_text_layout::{BlockBoxSpec, EstimateMeasurer, LayoutConfig, paginate_with_blocks};

#[derive(Clone, Debug)]
enum SoakAction {
    TurnPage(usize),
    ToggleDark,
}

struct SoakApp {
    page: usize,
    dark: bool,
}

impl EinkApp for SoakApp {
    type Action = SoakAction;

    fn update(&mut self, action: SoakAction, ctx: &mut AppContext<SoakAction>) {
        match action {
            SoakAction::TurnPage(p) => {
                self.page = p;
                ctx.request_refresh(RefreshIntent::PageTurn { swipe: None });
            }
            SoakAction::ToggleDark => {
                self.dark = !self.dark;
                ctx.set_dark_mode(self.dark);
                ctx.request_refresh(RefreshIntent::CleanFlash);
            }
        }
    }

    fn view(&self, ui: &mut Ui<'_, SoakAction>) {
        let t = *ui.theme();
        ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
            let mut stack = LayoutStyle::fill();
            stack.padding = Edges::all(24);
            stack.gap = 16;
            ui.vstack(stack, |ui| {
                let title = format!("Golden & Soak Page #{}", self.page);
                ui.text(&title, TextStyle::new(28, t.palette.ink));
                let mut rule = LayoutStyle::fill_width();
                rule.height = Size::Fixed(4);
                ui.panel(rule, BoxStyle::solid(t.palette.ink), |_| {});
                let mut body_style = TextStyle::new(20, t.palette.secondary);
                body_style.font = FontFamily::Serif;
                ui.text(
                    "Kindle Scribe & Paperwhite 6 deterministic visual verification.",
                    body_style,
                );
                let btn = ui.panel(
                    LayoutStyle::fixed(160, t.touch),
                    BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, 2),
                    |ui| {
                        ui.text("Next", TextStyle::new(18, t.palette.ink));
                    },
                );
                ui.on_touch(btn, SoakAction::TurnPage(self.page + 1), PressStyle::default());
            });
        });
    }
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[test]
fn golden_matrix_ksc_and_kpw6_light_dark_portrait_landscape_is_deterministic() {
    let _guard = PROCESS_RSS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let cases = [
        (DeviceProfile::Scribe, false, false),
        (DeviceProfile::Scribe, true, false),
        (DeviceProfile::Scribe, false, true),
        (DeviceProfile::Scribe, true, true),
        (DeviceProfile::Paperwhite6, false, false),
        (DeviceProfile::Paperwhite6, true, false),
        (DeviceProfile::Paperwhite6, false, true),
        (DeviceProfile::Paperwhite6, true, true),
    ];

    for (profile, dark, landscape) in cases {
        let render_once = || {
            let rot = if landscape {
                Rotation::Deg90
            } else {
                Rotation::Deg0
            };
            let backend = HeadlessBackend::new_for_profile(profile, rot, false);
            let theme = ThemeMetrics::for_profile_oriented(profile, landscape, dark);
            let mut rt = EinkRuntime::new(SoakApp { page: 1, dark }, backend, theme);
            let _ = rt
                .render_frame(RefreshIntent::FastFirstScreen { fast_text: true })
                .unwrap();
            rt.backend().assert_du_updates_strictly_binary();
            let png = rt.backend().encode_png().unwrap();
            let pixels = rt.backend().pixels().to_vec();
            (png, pixels)
        };

        let (png1, px1) = render_once();
        let (png2, _px2) = render_once();
        assert!(png1.starts_with(b"\x89PNG\r\n\x1a\n"), "valid PNG signature");
        assert_eq!(
            fnv1a64(&png1),
            fnv1a64(&png2),
            "render must be byte-deterministic for {profile:?} dark={dark} landscape={landscape}"
        );

        let min_luma = *px1.iter().min().unwrap();
        let max_luma = *px1.iter().max().unwrap();
        assert!(
            max_luma.saturating_sub(min_luma) >= 180,
            "insufficient contrast ({min_luma}..{max_luma}) for {profile:?} dark={dark}"
        );
        let paper_byte = ThemeMetrics::for_profile_oriented(profile, landscape, dark)
            .palette
            .paper
            .0;
        let paper_count = px1.iter().filter(|&&b| b == paper_byte).count();
        assert!(
            paper_count * 2 > px1.len(),
            "majority of surface should match paper polarity 0x{paper_byte:02x}"
        );
    }
}

#[test]
fn preview_session_supports_all_six_device_profiles_and_stylus() {
    let _guard = PROCESS_RSS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let cfg = PreviewConfig::default();
    let mut session = PreviewSession::new(
        SoakApp {
            page: 0,
            dark: false,
        },
        FontRegistry::new_fallback(),
        &cfg,
    )
    .unwrap();

    for dev in [
        "pw5",
        "pw6",
        "kpw6",
        "scribe",
        "ksc",
        "scribe2",
        "scribe3",
        "scribe3-nofrontlight",
    ] {
        let resp = session.handle_request("POST", &format!("/api/profile?device={dev}"));
        assert_eq!(resp.status, "200 OK", "profile {dev} must succeed");
    }

    let stylus_resp = session.handle_request(
        "POST",
        "/api/stylus?kind=down&x=120&y=240&pressure=1800&tool=pen",
    );
    assert_eq!(stylus_resp.status, "200 OK");
    let stylus_up = session.handle_request(
        "POST",
        "/api/stylus?kind=up&x=130&y=250&pressure=0&tool=pen",
    );
    assert_eq!(stylus_up.status, "200 OK");
}

#[cfg(target_os = "linux")]
fn open_fd_count() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .map(|it| it.count())
        .unwrap_or(0)
}

#[cfg(target_os = "linux")]
fn vm_rss_kb() -> u64 {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:")
            && let Some(num) = rest.split_whitespace().next()
            && let Ok(v) = num.parse::<u64>()
        {
            return v;
        }
    }
    0
}

#[test]
fn soak_500_page_turns_and_100_sleep_wake_cycles_leak_zero_fds_and_bound_rss() {
    let _guard = PROCESS_RSS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let backend = HeadlessBackend::new_kpw6();
    let theme = ThemeMetrics::for_profile(DeviceProfile::Paperwhite6, false);
    let rt = EinkRuntime::new(
        SoakApp {
            page: 0,
            dark: false,
        },
        backend,
        theme,
    );
    let mut core = EventLoopCore::new(rt).unwrap();
    core.render_initial_frame().unwrap();

    // Warm up allocator before capturing baseline.
    for p in 1..=10 {
        core.dispatch_action(SoakAction::TurnPage(p)).unwrap();
    }

    #[cfg(target_os = "linux")]
    let (fd_before, rss_before) = (open_fd_count(), vm_rss_kb());

    // 500 continuous page turns + periodic dark-mode toggles.
    for p in 11..=510 {
        if p % 100 == 0 {
            core.dispatch_action(SoakAction::ToggleDark).unwrap();
        }
        core.dispatch_action(SoakAction::TurnPage(p)).unwrap();
    }

    // 100 sleep/wake supervisor handshake cycles.
    for cycle in 1..=100u64 {
        let sleep_req = IpcMessage::sleep_req(1, cycle, true);
        let sleep_ack = core
            .handle_supervisor_message(&sleep_req)
            .unwrap()
            .expect("SLEEP_ACK reply");
        assert_eq!(sleep_ack.msg_type, IpcMsgType::SleepAck);

        let wake_req = IpcMessage::wake_req(1, cycle, None);
        let wake_ack = core
            .handle_supervisor_message(&wake_req)
            .unwrap()
            .expect("WAKE_ACK reply");
        assert_eq!(wake_ack.msg_type, IpcMsgType::WakeAck);
    }

    // Verify timer + proxy queue still drains cleanly after soak.
    let proxy = core.proxy();
    proxy.send(SoakAction::TurnPage(999));
    let drained = core.drain_proxy_actions().unwrap();
    assert_eq!(drained.len(), 1);
    assert_eq!(core.runtime().app().page, 999);
    core.timers_mut()
        .schedule_after(42, Duration::from_millis(0), SoakAction::TurnPage(1000));
    let _ = core.poll_timers(std::time::Instant::now()).unwrap();
    assert_eq!(core.runtime().app().page, 1000);

    #[cfg(target_os = "linux")]
    {
        let fd_after = open_fd_count();
        let rss_after = vm_rss_kb();
        assert!(
            fd_after <= fd_before + 1,
            "FD leak detected across soak: before={fd_before} after={fd_after}"
        );
        let rss_delta_kb = rss_after.saturating_sub(rss_before);
        assert!(
            rss_delta_kb < 16 * 1024,
            "RSS growth too high across 500 turns + 100 sleep/wake cycles: +{rss_delta_kb} KiB"
        );
    }
}

#[test]
fn golden_production_scenes_ksc_and_kpw6_light_dark_0_180_invariants() {
    let _guard = PROCESS_RSS_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    #[derive(Clone, Copy)]
    enum SceneKind {
        IllustratedReader,
        ShelfWithNav,
        ModalOverlay,
    }

    struct ProdSceneApp {
        kind: SceneKind,
        profile: DeviceProfile,
    }

    impl EinkApp for ProdSceneApp {
        type Action = u8;

        fn update(&mut self, _: u8, _: &mut AppContext<u8>) {}

        fn view(&self, ui: &mut Ui<'_, u8>) {
            let t = *ui.theme();
            let (lw, lh) = self.profile.logical_size(false);
            match self.kind {
                SceneKind::IllustratedReader => {
                    let p1 = "Chapter 1: Silent Spring on E-ink displays.";
                    let p2 = "Paragraph strictly below the reserved illustration box.";
                    let source: Arc<str> = Arc::from(format!("{p1}\n{p2}"));
                    let cfg = LayoutConfig {
                        width: (lw as f32 - 80.0).max(200.0),
                        height: (lh as f32 - 120.0).max(200.0),
                        font_size: 20.0,
                        ..LayoutConfig::default()
                    };
                    let doc = paginate_with_blocks(
                        &source,
                        &cfg,
                        &EstimateMeasurer,
                        &[BlockBoxSpec {
                            byte_offset: p1.len() + 1,
                            width: 240.0,
                            height: 140.0,
                            tag: 1,
                        }],
                    );
                    let page = Arc::new(doc.pages.into_iter().next().unwrap());
                    assert_eq!(page.block_boxes.len(), 1);
                    let bx = page.block_boxes[0];
                    // Assert zero vertical overlap between illustration box and text lines.
                    for line in &page.lines {
                        let line_end = line.y + cfg.line_height();
                        let box_end = bx.y + bx.height;
                        assert!(
                            line_end <= bx.y + 0.5 || line.y >= box_end - 0.5,
                            "text line y={}..{} overlapped illustration y={}..{}",
                            line.y,
                            line_end,
                            bx.y,
                            box_end
                        );
                    }
                    let img_px: Vec<u8> = (0..(120 * 70))
                        .map(|i| if (i / 120 + i % 120) % 4 == 0 { 40 } else { 190 })
                        .collect();
                    let slot = InlineImageSlot {
                        rect: RectI32::new(
                            bx.x.round() as i32,
                            bx.y.round() as i32,
                            bx.width.round() as i32,
                            bx.height.round() as i32,
                        ),
                        image: GrayImageRef::from_vec(img_px, 120, 70, 1, SurfaceClass::PhotoRaw),
                        fit: ImageFit::Contain,
                    };
                    let ink = Arc::from([InkStrokeOverlay {
                        is_eraser: false,
                        width_px: 4.0,
                        points: Arc::from([(6_000, 45_000, 2800), (35_000, 47_000, 2800)]),
                    }]);
                    ui.panel(
                        LayoutStyle::fill().with_padding(Edges::all(40)),
                        BoxStyle::solid(t.palette.paper),
                        |ui| {
                            ui.rich_text_page_with_ink(
                                source,
                                page,
                                cfg,
                                FontFamily::Serif,
                                t.palette.ink,
                                Some(t.palette.paper),
                                Arc::from([]),
                                Arc::from([slot]),
                                ink,
                                LayoutStyle::fill(),
                            );
                        },
                    );
                }
                SceneKind::ShelfWithNav => {
                    ui.vstack(LayoutStyle::fill(), |ui| {
                        page_header(ui, "Library", None, Some((IconId::Settings, 4u8)));
                        ui.panel(
                            LayoutStyle::fill_width().with_height(Size::Flex(1)),
                            BoxStyle::solid(t.palette.paper),
                            |ui| {
                                ui.text("Featured Shelf Item", TextStyle::new(22, t.palette.ink));
                            },
                        );
                        bottom_nav(
                            ui,
                            &[
                                (IconId::Book, "Shelf", 1u8),
                                (IconId::Search, "Search", 2u8),
                                (IconId::Settings, "Settings", 3u8),
                            ],
                            0,
                        );
                    });
                }
                SceneKind::ModalOverlay => {
                    ui.zstack(LayoutStyle::fill(), |ui| {
                        ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
                            ui.text("Underlying Page", TextStyle::new(20, t.palette.ink));
                        });
                        modal_dialog(
                            ui,
                            "Confirm Action",
                            "Delete cached chapter data? User highlights are preserved.",
                            Some(("Delete", 2u8)),
                            Some(("Cancel", 1u8)),
                        );
                    });
                }
            }
        }
    }

    for profile in [DeviceProfile::Scribe, DeviceProfile::Paperwhite6] {
        for dark in [false, true] {
            for kind in [
                SceneKind::IllustratedReader,
                SceneKind::ShelfWithNav,
                SceneKind::ModalOverlay,
            ] {
                let render_rot = |rot: Rotation| {
                    let backend = HeadlessBackend::new_for_profile(profile, rot, false);
                    let theme = ThemeMetrics::for_profile(profile, dark);
                    let mut rt = EinkRuntime::new(ProdSceneApp { kind, profile }, backend, theme);
                    let _ = rt
                        .render_frame(RefreshIntent::FastFirstScreen { fast_text: true })
                        .unwrap();
                    rt.backend().assert_du_updates_strictly_binary();
                    rt.backend().assert_min_touch_targets(rt.arena());
                    let (upright, _, _) = rt.backend().snapshot_upright_luma();
                    let png = rt.backend().encode_png().unwrap();
                    (upright, png)
                };

                let (up0, png0) = render_rot(Rotation::Deg0);
                let (up180, _png180) = render_rot(Rotation::Deg180);
                let (_up0_b, png0_b) = render_rot(Rotation::Deg0);

                // Determinism & 0° / 180° upright visual equivalence.
                assert_eq!(fnv1a64(&png0), fnv1a64(&png0_b));
                assert_eq!(
                    fnv1a64(&up0),
                    fnv1a64(&up180),
                    "0° and 180° upright snapshots must match pixel-for-pixel ({profile:?} dark={dark})"
                );

                // Contrast & visible ink assertions.
                let min_l = *up0.iter().min().unwrap();
                let max_l = *up0.iter().max().unwrap();
                assert!(
                    max_l.saturating_sub(min_l) >= 180,
                    "insufficient contrast ({min_l}..{max_l}) for {profile:?} dark={dark}"
                );
            }
        }
    }
}
