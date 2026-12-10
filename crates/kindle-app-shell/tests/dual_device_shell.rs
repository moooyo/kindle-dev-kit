//! Dual-device (KS1 & KPW6, Light & Dark) rendering and interaction tests for
//! `kindle-app-shell` Phase 1 components.

use std::sync::Arc;

use kindle_app_shell::{
    AccountSummaryCard, ConfirmDialogModel, PopoverOverlayModel, QrActionButton, QrActionCardModel,
    SettingsRow, SettingsSection, ShellHeader, ShellNavTab, ShellPageBar, SleepCoverModel,
    qr_box_side, render_account_summary_card, render_confirm_dialog, render_empty_block,
    render_popover_overlay, render_qr_action_card, render_settings_sections, render_shell_frame,
    render_sleep_cover, render_waiting_overlay,
};
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::types::{Gray, GrayImageRef, RefreshIntent, SurfaceClass};
use kindle_eink_ui::widgets::PopoverItem;
use kindle_eink_ui::{
    AppContext, EinkApp, EinkRuntime, HeadlessBackend, Rotation, ThemeMetrics, Ui,
};
use kindle_hw::profile::DeviceProfile;

#[derive(Clone, Debug, Eq, PartialEq)]
enum ShellTestAction {
    Tab(usize),
    Prev,
    Next,
    ToggleDark,
    SelectRadio(usize),
    SetStep(i32),
    Confirm,
    Cancel,
    RefreshQr,
    ClearCache,
}

#[derive(Clone, Copy)]
enum ShellScene {
    ShellWithSettings,
    QrAuth { custom_slot: bool },
    AccountCard,
    ConfirmDialog,
    Popover,
    SleepCover,
    WaitingAndEmpty,
}

struct ShellTestApp {
    scene: ShellScene,
    dark: bool,
    step_val: i32,
    qr: GrayImageRef,
}

impl ShellTestApp {
    fn new(scene: ShellScene, dark: bool) -> Self {
        // 64x64 synthetic binary QR pattern (black quiet inner square on white).
        let mut px = vec![0xFFu8; 64 * 64];
        for y in 16..48 {
            for x in 16..48 {
                px[y * 64 + x] = 0x00;
            }
        }
        Self {
            scene,
            dark,
            step_val: 12,
            qr: GrayImageRef::new(Arc::from(px), 64, 64, 1, SurfaceClass::Binary),
        }
    }
}

impl EinkApp for ShellTestApp {
    type Action = ShellTestAction;

    fn update(&mut self, action: ShellTestAction, _ctx: &mut AppContext<ShellTestAction>) {
        match action {
            ShellTestAction::ToggleDark => self.dark = !self.dark,
            ShellTestAction::SetStep(v) => self.step_val = v,
            _ => {}
        }
    }

    fn view(&self, ui: &mut Ui<'_, ShellTestAction>) {
        let tabs = [
            ShellNavTab {
                icon: IconId::Book,
                label: "Shelf",
                action: ShellTestAction::Tab(0),
            },
            ShellNavTab {
                icon: IconId::Search,
                label: "Browse",
                action: ShellTestAction::Tab(1),
            },
            ShellNavTab {
                icon: IconId::Download,
                label: "Downloads",
                action: ShellTestAction::Tab(2),
            },
            ShellNavTab {
                icon: IconId::Settings,
                label: "Settings",
                action: ShellTestAction::Tab(3),
            },
        ];

        match self.scene {
            ShellScene::ShellWithSettings => {
                render_shell_frame(
                    ui,
                    Some(ShellHeader {
                        title: "Settings",
                        left: Some((IconId::Back, ShellTestAction::Cancel)),
                        right: Some((IconId::Refresh, ShellTestAction::RefreshQr)),
                    }),
                    Some((&tabs, 3)),
                    Some(ShellPageBar {
                        current_page: 0,
                        total_pages: 3,
                        prev_label: "Prev",
                        next_label: "Next",
                        on_prev: Some(ShellTestAction::Prev),
                        on_next: Some(ShellTestAction::Next),
                    }),
                    Some("Saved"),
                    |ui| {
                        let rows_display = [
                            SettingsRow::Toggle {
                                label: "Dark Mode",
                                description: Some("Invert surface polarity"),
                                checked: self.dark,
                                on_toggle: ShellTestAction::ToggleDark,
                            },
                            SettingsRow::Radio {
                                label: "Balanced Refresh",
                                description: Some("GL16 turns with periodic clean"),
                                selected: true,
                                on_select: ShellTestAction::SelectRadio(1),
                            },
                            SettingsRow::Slider {
                                label: "Frontlight",
                                value: self.step_val,
                                min: 0,
                                max: 24,
                                step: 1,
                                value_text: None,
                                on_change: ShellTestAction::SetStep,
                            },
                        ];
                        let rows_storage = [
                            SettingsRow::Action {
                                label: "Local Cache",
                                description: Some("12.4 MB used"),
                                button_label: "Clear",
                                icon: Some(IconId::Trash),
                                primary: false,
                                enabled: true,
                                on_tap: Some(ShellTestAction::ClearCache),
                            },
                            SettingsRow::Info {
                                label: "Version",
                                value: "0.2.0",
                            },
                        ];
                        let sections = [
                            SettingsSection {
                                title: Some("Display"),
                                rows: &rows_display,
                            },
                            SettingsSection {
                                title: Some("Storage"),
                                rows: &rows_storage,
                            },
                        ];
                        render_settings_sections(ui, &sections);
                    },
                );
            }
            ShellScene::QrAuth { custom_slot } => {
                render_shell_frame(
                    ui,
                    Some(ShellHeader {
                        title: "Sign In",
                        left: Some((IconId::Back, ShellTestAction::Cancel)),
                        right: Some((IconId::Refresh, ShellTestAction::RefreshQr)),
                    }),
                    None,
                    None,
                    None,
                    |ui| {
                        let btns = [QrActionButton {
                            label: "Refresh QR",
                            icon: Some(IconId::Refresh),
                            primary: true,
                            enabled: true,
                            action: Some(ShellTestAction::RefreshQr),
                        }];
                        let model = QrActionCardModel {
                            heading: "Scan QR Code",
                            qr_image: Some(self.qr.clone()),
                            placeholder_icon: IconId::Lock,
                            status: "Waiting for confirmation",
                            substatus: Some("LAN / Cloud"),
                            compact_inline: false,
                            buttons: &btns,
                        };
                        if custom_slot {
                            let mut otp_slot = |ui: &mut Ui<'_, ShellTestAction>| {
                                render_waiting_overlay(ui, "OTP Slot", Some("1234"));
                            };
                            render_qr_action_card(ui, model, Some(&mut otp_slot));
                        } else {
                            render_qr_action_card(ui, model, None);
                        }
                    },
                );
            }
            ShellScene::AccountCard => {
                render_shell_frame(
                    ui,
                    Some(ShellHeader {
                        title: "Account",
                        left: None,
                        right: None,
                    }),
                    Some((&tabs, 3)),
                    None,
                    None,
                    |ui| {
                        let btns = [
                            QrActionButton {
                                label: "Refresh QR",
                                icon: Some(IconId::Refresh),
                                primary: true,
                                enabled: true,
                                action: Some(ShellTestAction::RefreshQr),
                            },
                            QrActionButton {
                                label: "Sleep Cover",
                                icon: Some(IconId::Power),
                                primary: false,
                                enabled: true,
                                action: Some(ShellTestAction::Cancel),
                            },
                        ];
                        render_account_summary_card(
                            ui,
                            AccountSummaryCard {
                                name: "Reader Account",
                                status: "Signed in",
                                meta: Some("Scribe · 4.2 MB · 120 coins"),
                                qr_image: Some(self.qr.clone()),
                                buttons: &btns,
                            },
                        );
                    },
                );
            }
            ShellScene::ConfirmDialog => {
                render_confirm_dialog(
                    ui,
                    ConfirmDialogModel {
                        title: "Clear Cache?",
                        body: "Cached covers and chapters will be removed.",
                        cancel_label: Some("Cancel"),
                        confirm_label: "Clear",
                        on_cancel: Some(ShellTestAction::Cancel),
                        on_confirm: ShellTestAction::Confirm,
                        on_backdrop: ShellTestAction::Cancel,
                    },
                );
            }
            ShellScene::Popover => {
                let items = [
                    PopoverItem::new("Recent", ShellTestAction::Tab(0)).with_checked(true),
                    PopoverItem::new("Title", ShellTestAction::Tab(1)),
                ];
                render_popover_overlay(
                    ui,
                    PopoverOverlayModel {
                        title: Some("Sort"),
                        items: &items,
                        on_dismiss: ShellTestAction::Cancel,
                        anchor_top: None,
                        anchor_right: None,
                    },
                );
            }
            ShellScene::SleepCover => {
                render_sleep_cover(
                    ui,
                    SleepCoverModel {
                        title: "Sample Book",
                        subtitle: Some("Author · 42%"),
                        cover: None,
                    },
                );
            }
            ShellScene::WaitingAndEmpty => {
                render_shell_frame(
                    ui,
                    Some(ShellHeader {
                        title: "Empty",
                        left: None,
                        right: None,
                    }),
                    Some((&tabs, 0)),
                    None,
                    None,
                    |ui| {
                        render_empty_block(
                            ui,
                            IconId::Book,
                            "Nothing here yet",
                            Some("Import or search to get started"),
                            Some(("Browse", ShellTestAction::Tab(1))),
                        );
                    },
                );
            }
        }
    }
}

fn render_scene(profile: DeviceProfile, dark: bool, scene: ShellScene) -> Vec<u8> {
    let theme = ThemeMetrics::for_profile(profile, dark);
    let backend = HeadlessBackend::new_for_profile(profile, Rotation::Deg0, false);
    let mut rt = EinkRuntime::new(ShellTestApp::new(scene, dark), backend, theme);
    let plan = rt
        .render_frame(RefreshIntent::CleanFlash)
        .expect("render shell scene");
    assert!(!plan.is_empty(), "initial shell frame must draw pixels");
    rt.backend().pixels().to_vec()
}

#[test]
fn all_phase1_shell_scenes_render_cleanly_on_ks1_and_kpw6_light_and_dark() {
    let profiles = [DeviceProfile::Scribe, DeviceProfile::Paperwhite6];
    let scenes = [
        ShellScene::ShellWithSettings,
        ShellScene::QrAuth { custom_slot: false },
        ShellScene::QrAuth { custom_slot: true },
        ShellScene::AccountCard,
        ShellScene::ConfirmDialog,
        ShellScene::Popover,
        ShellScene::SleepCover,
        ShellScene::WaitingAndEmpty,
    ];

    for profile in profiles {
        for dark in [false, true] {
            for scene in scenes {
                let pixels = render_scene(profile, dark, scene);
                let has_ink = pixels.iter().any(|&p| p != pixels[0]);
                assert!(
                    has_ink,
                    "scene must render visible contrast on {profile:?} dark={dark}"
                );
            }
        }
    }
}

#[test]
fn qr_action_card_keeps_white_background_in_dark_mode_for_scannability() {
    for profile in [DeviceProfile::Scribe, DeviceProfile::Paperwhite6] {
        let theme = ThemeMetrics::for_profile(profile, true);
        assert_eq!(
            qr_box_side(&theme, false),
            if theme.scribe { 340 } else { 250 }
        );
        assert_eq!(
            qr_box_side(&theme, true),
            if theme.scribe { 240 } else { 184 }
        );

        // Even in Dark Mode (paper is dark), the white-backed QR container must
        // emit substantial pure-white (Gray::WHITE = 0xFF) quiet-zone pixels.
        let pixels = render_scene(profile, true, ShellScene::QrAuth { custom_slot: false });
        let white_count = pixels.iter().filter(|&&p| p == Gray::WHITE.0).count();
        assert!(
            white_count >= 10_000,
            "dark mode QR screen on {profile:?} must preserve white quiet zone (got {white_count})"
        );
    }
}
