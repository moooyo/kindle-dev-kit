//! End-to-end physical-glass pixel, touch (`pt_mt`), stylus (`WacomDigitizer`),
//! accelerometer (`bma4xy_feature`), and supervisor `SOCK_SEQPACKET` IPC
//! regression suite for portrait-only 0°/180° orientation handling.
//!
//! Hardware model verified against real Kindle Scribe (`hwtcon_v2`):
//! - `/dev/fb0` is rotated in hardware by `winmgr` to `scanout` (`Up` = `rotate:3`,
//!   `Down` = `rotate:1`) before the app takes ownership, and stays frozen while
//!   `winmgr` is paused.
//! - Raw `pt_mt` capacitive touch (`0..1859 x 0..2479`) and `WacomDigitizer`
//!   EMR stylus (`0..15624 x 0..20832`) are physically bonded to the glass in
//!   fixed `Up` (`0°`) coordinates — independent of `/dev/fb0/rotate`.
//! - Therefore:
//!   * Software render rotation = `holding - scanout` (`Deg0` or `Deg180`, never `90`/`270`).
//!   * Input decode rotation    = `holding.offset()` (`Up -> Deg0`, `Down -> Deg180`).
//!
//! This test verifies that across every `(scanout, holding)` pair, live 180°
//! flips, and sleep/wake orientation changes, what the user sees on the physical
//! glass is pixel-identical upright portrait AND tapping/drawing on the physical
//! glass hits the exact visual target.

use std::time::Duration;

use kindle_eink_ui::kindle_loop::{
    ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_SLOT, ABS_MT_TRACKING_ID, EV_ABS, EV_KEY, EV_SYN,
    EvdevTouchDecoder, PortraitEventDecoder, RawEvdevEvent, SYN_DROPPED, SYN_REPORT,
    TouchCalibration,
};
use kindle_eink_ui::stylus::{
    ABS_PRESSURE, ABS_X, ABS_Y, BTN_TOOL_PEN, BTN_TOUCH, EvdevStylusDecoder, StylusCalibration,
    StylusEvent,
};
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, Justify, LayoutStyle, PressStyle, RefreshIntent, TextStyle,
};
use kindle_eink_ui::{
    AppContext, DisplayBackend, EinkApp, EinkRuntime, EventLoopCore, FontRegistry, HeadlessBackend,
    Rotation, ThemeMetrics, TouchEvent, Ui,
};
use kindle_hw::orientation::NativePortraitOrientation;
use kindle_hw::profile::DeviceProfile;
use kindle_hw::supervisor_protocol::{LaunchMode, SnapshotEpdc, SnapshotPortrait};
use kindle_hw::supervisor_sock::{IpcMessage, IpcMsgType, RecvOutcome, SupervisorSockEndpoint};

const SCRIBE_W: u32 = 1860;
const SCRIBE_H: u32 = 2480;
const WACOM_MAX_X: i32 = 15624;
const WACOM_MAX_Y: i32 = 20832;

#[derive(Clone, Debug, Eq, PartialEq)]
enum CornerAction {
    TapTopLeft,
    TapBottomRight,
}

#[derive(Default)]
struct CornerApp {
    clicks: Vec<CornerAction>,
}

impl EinkApp for CornerApp {
    type Action = CornerAction;

    fn update(&mut self, action: CornerAction, ctx: &mut AppContext<CornerAction>) {
        self.clicks.push(action);
        ctx.request_refresh(RefreshIntent::UiNormal);
    }

    fn view(&self, ui: &mut Ui<'_, CornerAction>) {
        let t = *ui.theme();
        ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
            let mut root = LayoutStyle::fill();
            root.padding = Edges::all(24);
            root.justify = Justify::SpaceBetween;
            ui.vstack(root, |ui| {
                // Top-left asymmetric button (black fill so pixels are uniquely identifiable).
                let mut top_row = LayoutStyle::fill_width();
                top_row.justify = Justify::Start;
                ui.hstack(top_row, |ui| {
                    let mut btn = LayoutStyle::fixed(220, 120);
                    btn.align = Align::Center;
                    btn.justify = Justify::Center;
                    let node = ui.panel(btn, BoxStyle::solid(t.palette.ink), |ui| {
                        ui.text("TL", TextStyle::new(28, t.palette.paper));
                    });
                    ui.on_touch(node, CornerAction::TapTopLeft, PressStyle::InvertBinary);
                });

                // Bottom-right asymmetric button (bordered light box).
                let mut bot_row = LayoutStyle::fill_width();
                bot_row.justify = Justify::End;
                ui.hstack(bot_row, |ui| {
                    let mut btn = LayoutStyle::fixed(220, 120);
                    btn.align = Align::Center;
                    btn.justify = Justify::Center;
                    let node = ui.panel(
                        btn,
                        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, 3),
                        |ui| {
                            ui.text("BR", TextStyle::new(28, t.palette.ink));
                        },
                    );
                    ui.on_touch(node, CornerAction::TapBottomRight, PressStyle::InvertBinary);
                });
            });
        });
    }
}

/// Simulate what the user physically sees in their upright reading frame after
/// Kindle's `hwtcon_v2` applies hardware `scanout` rotation to `/dev/fb0` and
/// the user physically holds the device in `holding`.
///
/// Relative physical-to-user rotation is `(holding - scanout) mod 360`:
/// - `holding == scanout`: user sees `/dev/fb0` upright (`0°`).
/// - `holding != scanout`: user sees `/dev/fb0` rotated 180°.
fn user_visible_glass_pixels(
    fb: &[u8],
    w: usize,
    h: usize,
    scanout: NativePortraitOrientation,
    holding: NativePortraitOrientation,
) -> Vec<u8> {
    assert_eq!(fb.len(), w * h);
    if scanout == holding {
        fb.to_vec()
    } else {
        let mut out = vec![0u8; w * h];
        for y in 0..h {
            for x in 0..w {
                out[(h - 1 - y) * w + (w - 1 - x)] = fb[y * w + x];
            }
        }
        out
    }
}

/// Convert a physical touch position `(user_px_x, user_px_y)` in the user's
/// upright reading view (`0..1860 x 0..2480`) into raw fixed-glass `pt_mt`
/// hardware coordinates (bonded to physical `Up` `0°`).
fn user_px_to_raw_pt_mt(
    user_x: u32,
    user_y: u32,
    holding: NativePortraitOrientation,
) -> (i32, i32) {
    match holding {
        NativePortraitOrientation::Up => (user_x as i32, user_y as i32),
        NativePortraitOrientation::Down => (
            (SCRIBE_W - 1 - user_x) as i32,
            (SCRIBE_H - 1 - user_y) as i32,
        ),
    }
}

/// Convert a physical pen position `(user_px_x, user_px_y)` in the user's
/// upright reading view into raw fixed-glass `WacomDigitizer` coordinates.
fn user_px_to_raw_wacom(
    user_x: u32,
    user_y: u32,
    holding: NativePortraitOrientation,
) -> (i32, i32) {
    let (fx, fy) = user_px_to_raw_pt_mt(user_x, user_y, holding);
    let wx = ((i64::from(fx) * i64::from(WACOM_MAX_X)) / i64::from(SCRIBE_W - 1)) as i32;
    let wy = ((i64::from(fy) * i64::from(WACOM_MAX_Y)) / i64::from(SCRIBE_H - 1)) as i32;
    (wx, wy)
}

/// Deliver a complete Type-B `pt_mt` tap at `(user_x, user_y)` in the user's
/// upright view through `EvdevTouchDecoder` (using `core.input_geometry()`)
/// into `EventLoopCore::handle_touch`.
fn tap_physical_glass(
    core: &mut EventLoopCore<CornerApp, HeadlessBackend>,
    decoder: &mut EvdevTouchDecoder,
    user_x: u32,
    user_y: u32,
    holding: NativePortraitOrientation,
    time_ms: u64,
) {
    let (raw_x, raw_y) = user_px_to_raw_pt_mt(user_x, user_y, holding);
    let geom = core.input_geometry();
    let mut events: Vec<TouchEvent> = Vec::new();
    for ev in [
        RawEvdevEvent::new(time_ms, EV_ABS, ABS_MT_SLOT, 0),
        RawEvdevEvent::new(time_ms, EV_ABS, ABS_MT_TRACKING_ID, (time_ms as i32) + 1),
        RawEvdevEvent::new(time_ms, EV_ABS, ABS_MT_POSITION_X, raw_x),
        RawEvdevEvent::new(time_ms, EV_ABS, ABS_MT_POSITION_Y, raw_y),
        RawEvdevEvent::new(time_ms, EV_SYN, SYN_REPORT, 0),
        RawEvdevEvent::new(time_ms + 40, EV_ABS, ABS_MT_TRACKING_ID, -1),
        RawEvdevEvent::new(time_ms + 40, EV_SYN, SYN_REPORT, 0),
    ] {
        decoder.feed(ev, geom, &mut events);
    }
    assert!(
        events.len() >= 2,
        "expected Down + Up from pt_mt tap, got {events:?}"
    );
    for ev in events {
        let _ = core.handle_touch(ev).unwrap();
    }
}

/// Deliver a `bma4xy_feature` accelerometer orientation frame into
/// `PortraitEventDecoder` and apply it to `EventLoopCore`.
fn emit_bma4xy_pose(
    core: &mut EventLoopCore<CornerApp, HeadlessBackend>,
    accel: &mut PortraitEventDecoder,
    pressure_code: i32,
    time_ms: u64,
) -> bool {
    assert_eq!(
        accel.feed(RawEvdevEvent::new(
            time_ms,
            EV_ABS,
            ABS_PRESSURE,
            pressure_code
        )),
        None
    );
    let dir = accel
        .feed(RawEvdevEvent::new(time_ms, EV_SYN, SYN_REPORT, 0))
        .expect("valid bma4xy_feature pose code");
    core.handle_portrait_orientation(dir).unwrap().is_some()
}

fn send_ipc_and_apply(
    sup: &SupervisorSockEndpoint,
    app: &SupervisorSockEndpoint,
    core: &mut EventLoopCore<CornerApp, HeadlessBackend>,
    msg: &IpcMessage,
) -> Option<IpcMessage> {
    sup.send(msg).unwrap();
    let RecvOutcome::Message(rx) = app.recv_timeout(Some(Duration::from_secs(1))).unwrap() else {
        panic!("expected supervisor message {:?}", msg.msg_type);
    };
    core.handle_supervisor_message(&rx).unwrap()
}

fn make_scribe_core() -> EventLoopCore<CornerApp, HeadlessBackend> {
    let backend = HeadlessBackend::new_for_profile(DeviceProfile::Scribe, Rotation::Deg0, false);
    let theme = ThemeMetrics::for_profile_oriented(DeviceProfile::Scribe, false, false);
    let rt = EinkRuntime::new(CornerApp::default(), backend, theme)
        .with_fonts(FontRegistry::new_fallback());
    EventLoopCore::new(rt).unwrap()
}

/// Assert rendered physical-glass pixels match the upright reference frame,
/// tapping TL & BR in physical user coordinates hits the exact buttons, and
/// Wacom stylus coordinates map to the matching logical UI position.
fn assert_visual_touch_and_stylus_aligned(
    core: &mut EventLoopCore<CornerApp, HeadlessBackend>,
    touch_dec: &mut EvdevTouchDecoder,
    stylus_dec: &mut EvdevStylusDecoder,
    reference_glass: &[u8],
    scanout: NativePortraitOrientation,
    holding: NativePortraitOrientation,
    label: &str,
    time_ms: u64,
) {
    // 1. Portrait-only invariant: NEVER landscape or 90/270 degrees.
    let render_geom = core.runtime().backend().geometry();
    assert!(!core.runtime().theme().landscape, "{label}: must stay portrait");
    assert!(
        matches!(render_geom.rotation, Rotation::Deg0 | Rotation::Deg180),
        "{label}: forbidden quarter-turn rotation {:?}",
        render_geom.rotation
    );
    assert_eq!(render_geom.canvas_size(), (SCRIBE_W, SCRIBE_H), "{label}");

    // 2. Physical-glass pixel oracle: zero differing pixels vs upright reference!
    let visible = user_visible_glass_pixels(
        core.runtime().backend().pixels(),
        SCRIBE_W as usize,
        SCRIBE_H as usize,
        scanout,
        holding,
    );
    assert_eq!(
        visible, reference_glass,
        "{label}: physical-glass pixels are NOT upright (scanout={scanout:?}, holding={holding:?})"
    );

    // 3. Physical-finger touch oracle:
    //    - Top-left button center: logical (24+110, 24+60) = (134, 84) -> physical (268, 168)
    //    - Bottom-right button center: logical (930-24-110, 1240-24-60) = (796, 1156) -> physical (1592, 2312)
    core.runtime_mut().app_mut().clicks.clear();
    tap_physical_glass(core, touch_dec, 268, 168, holding, time_ms);
    assert_eq!(
        core.runtime().app().clicks,
        vec![CornerAction::TapTopLeft],
        "{label}: tapping physical top-left missed TL button (scanout={scanout:?}, holding={holding:?})"
    );

    core.runtime_mut().app_mut().clicks.clear();
    tap_physical_glass(core, touch_dec, 1592, 2312, holding, time_ms + 200);
    assert_eq!(
        core.runtime().app().clicks,
        vec![CornerAction::TapBottomRight],
        "{label}: tapping physical bottom-right missed BR button (scanout={scanout:?}, holding={holding:?})"
    );

    // 4. Physical Wacom stylus oracle at physical (268, 168) -> upright 300 DPI canvas ~(268, 168).
    let (wx, wy) = user_px_to_raw_wacom(268, 168, holding);
    let input_geom = core.input_geometry();
    let mut sev: Vec<StylusEvent> = Vec::new();
    for ev in [
        RawEvdevEvent::new(time_ms + 400, EV_KEY, BTN_TOOL_PEN, 1),
        RawEvdevEvent::new(time_ms + 400, EV_KEY, BTN_TOUCH, 1),
        RawEvdevEvent::new(time_ms + 400, EV_ABS, ABS_X, wx),
        RawEvdevEvent::new(time_ms + 400, EV_ABS, ABS_Y, wy),
        RawEvdevEvent::new(time_ms + 400, EV_ABS, ABS_PRESSURE, 2048),
        RawEvdevEvent::new(time_ms + 400, EV_SYN, SYN_REPORT, 0),
        RawEvdevEvent::new(time_ms + 420, EV_KEY, BTN_TOUCH, 0),
        RawEvdevEvent::new(time_ms + 420, EV_KEY, BTN_TOOL_PEN, 0),
        RawEvdevEvent::new(time_ms + 420, EV_SYN, SYN_REPORT, 0),
    ] {
        stylus_dec.feed(ev, input_geom, &mut sev);
    }
    let down_pt = sev
        .iter()
        .find_map(|e| match *e {
            StylusEvent::Down(sample) => Some((sample.x, sample.y)),
            _ => None,
        })
        .expect("expected Wacom StylusEvent::Down");
    assert!(
        (down_pt.0 - 268).abs() <= 2 && (down_pt.1 - 168).abs() <= 2,
        "{label}: Wacom stylus mapped to {down_pt:?}, expected ~(268, 168) (scanout={scanout:?}, holding={holding:?})"
    );
}

#[test]
fn scribe_all_four_scanout_holding_quadrants_live_flips_and_sleep_wake_stay_pixel_and_touch_aligned()
{
    let mut touch_dec =
        EvdevTouchDecoder::new(TouchCalibration::new(0, (SCRIBE_W - 1) as i32, 0, (SCRIBE_H - 1) as i32));
    let mut stylus_cal = StylusCalibration::for_framebuffer(SCRIBE_W, SCRIBE_H);
    stylus_cal.min_x = 0;
    stylus_cal.max_x = WACOM_MAX_X;
    stylus_cal.min_y = 0;
    stylus_cal.max_y = WACOM_MAX_Y;
    let mut stylus_dec = EvdevStylusDecoder::new(stylus_cal);
    let mut accel_dec = PortraitEventDecoder::new();

    // Capture canonical upright physical-glass reference frame (`scanout=Up, holding=Up`).
    let mut ref_core = make_scribe_core();
    ref_core.render_initial_frame().unwrap();
    let reference_glass = ref_core.runtime().backend().pixels().to_vec();

    // Test launching from BOTH Scribe hardware orientations:
    //   - `Up`   (`fb_rotate = 3`, `bma4xy_feature = 15`)
    //   - `Down` (`fb_rotate = 1`, `bma4xy_feature = 16`)
    for (launch_dir, fb_rotate, same_code, opp_dir, opp_code) in [
        (
            NativePortraitOrientation::Up,
            3u8,
            15i32,
            NativePortraitOrientation::Down,
            16i32,
        ),
        (
            NativePortraitOrientation::Down,
            1u8,
            16i32,
            NativePortraitOrientation::Up,
            15i32,
        ),
    ] {
        let (sup, app) = SupervisorSockEndpoint::pair().unwrap();
        let mut core = make_scribe_core();

        // 1. Launch: HelloSnapshot carries `fb_rotate` (1 or 3!) and baseline `launch_dir`.
        let hello = IpcMessage::hello_snapshot(
            1,
            SnapshotEpdc::Y8,
            SnapshotPortrait::Direction(launch_dir),
            fb_rotate,
            LaunchMode::Normal,
            false,
        );
        send_ipc_and_apply(&sup, &app, &mut core, &hello);
        core.render_initial_frame().unwrap();

        // Must be pixel-aligned AND touch/stylus-aligned right at launch!
        assert_visual_touch_and_stylus_aligned(
            &mut core,
            &mut touch_dec,
            &mut stylus_dec,
            &reference_glass,
            launch_dir,
            launch_dir,
            &format!("launch({launch_dir:?}, fb_rotate={fb_rotate})"),
            1_000,
        );

        // Duplicate same-direction sensor event must be a no-op.
        assert!(!emit_bma4xy_pose(&mut core, &mut accel_dec, same_code, 2_000));

        // 2. Live 180° flip to opposite direction (`Up -> Down` or `Down -> Up`).
        assert!(emit_bma4xy_pose(&mut core, &mut accel_dec, opp_code, 3_000));
        assert_visual_touch_and_stylus_aligned(
            &mut core,
            &mut touch_dec,
            &mut stylus_dec,
            &reference_glass,
            launch_dir,
            opp_dir,
            &format!("flipped({launch_dir:?}->{opp_dir:?})"),
            4_000,
        );

        // 3. Live 180° flip back to original direction (`Down -> Up` or `Up -> Down`).
        assert!(emit_bma4xy_pose(&mut core, &mut accel_dec, same_code, 5_000));
        assert_visual_touch_and_stylus_aligned(
            &mut core,
            &mut touch_dec,
            &mut stylus_dec,
            &reference_glass,
            launch_dir,
            launch_dir,
            &format!("flipped-back({opp_dir:?}->{launch_dir:?})"),
            6_000,
        );

        // 4. Sleep -> device flipped 180° while asleep -> WakeReq arrives with new hardware scanout!
        let sleep = IpcMessage::sleep_req(1, 1, false);
        let ack = send_ipc_and_apply(&sup, &app, &mut core, &sleep).expect("SleepAck");
        assert_eq!(ack.msg_type, IpcMsgType::SleepAck);

        // Accelerometer events during sleep must be ignored.
        assert!(!emit_bma4xy_pose(&mut core, &mut accel_dec, opp_code, 7_000));

        let wake_fb_rotate = if opp_dir == NativePortraitOrientation::Up { 3 } else { 1 };
        let wake = IpcMessage::wake_req(
            1,
            1,
            Some((
                SnapshotEpdc::Y8,
                SnapshotPortrait::Direction(opp_dir),
                wake_fb_rotate,
            )),
        );
        let wake_ack = send_ipc_and_apply(&sup, &app, &mut core, &wake).expect("WakeAck");
        assert_eq!(wake_ack.msg_type, IpcMsgType::WakeAck);

        // After wake, `scanout` AND `holding` are both `opp_dir` -> must be aligned!
        assert_visual_touch_and_stylus_aligned(
            &mut core,
            &mut touch_dec,
            &mut stylus_dec,
            &reference_glass,
            opp_dir,
            opp_dir,
            &format!("post-wake({opp_dir:?}, fb_rotate={wake_fb_rotate})"),
            8_000,
        );

        // And a live 180° flip AFTER wake relative to the new baseline also stays aligned!
        assert!(emit_bma4xy_pose(&mut core, &mut accel_dec, same_code, 9_000));
        assert_visual_touch_and_stylus_aligned(
            &mut core,
            &mut touch_dec,
            &mut stylus_dec,
            &reference_glass,
            opp_dir,
            launch_dir,
            &format!("post-wake-flip({opp_dir:?}->{launch_dir:?})"),
            10_000,
        );

        // Verify SYN_DROPPED recovery in PortraitEventDecoder leaves decoder clean.
        assert_eq!(
            accel_dec.feed(RawEvdevEvent::new(11_000, EV_SYN, SYN_DROPPED, 0)),
            None
        );
        assert_eq!(
            accel_dec.feed(RawEvdevEvent::new(11_001, EV_SYN, SYN_REPORT, 0)),
            None
        );
        assert!(accel_dec.needs_snapshot());
        accel_dec.clear_needs_snapshot();
    }
}

#[test]
fn kpw6_fixed_portrait_device_ignores_fb_rotate_and_keeps_render_and_input_deg0() {
    let (sup, app) = SupervisorSockEndpoint::pair().unwrap();
    let backend =
        HeadlessBackend::new_for_profile(DeviceProfile::Paperwhite6, Rotation::Deg0, false);
    let theme = ThemeMetrics::for_profile_oriented(DeviceProfile::Paperwhite6, false, false);
    let rt = EinkRuntime::new(CornerApp::default(), backend, theme)
        .with_fonts(FontRegistry::new_fallback());
    let mut core = EventLoopCore::new(rt).unwrap();

    // Even if `/dev/fb0/rotate` reports 1 or 3 on KPW6, `SnapshotPortrait::Fixed`
    // has no accelerometer and must keep BOTH render and input at `Rotation::Deg0`.
    let hello = IpcMessage::hello_snapshot(
        1,
        SnapshotEpdc::Y8,
        SnapshotPortrait::Fixed,
        1,
        LaunchMode::Normal,
        false,
    );
    send_ipc_and_apply(&sup, &app, &mut core, &hello);
    core.render_initial_frame().unwrap();

    assert_eq!(core.runtime().backend().geometry().rotation, Rotation::Deg0);
    assert_eq!(core.input_geometry().rotation, Rotation::Deg0);
    assert!(!core.runtime().theme().landscape);
}
