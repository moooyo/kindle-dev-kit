//! White-backed scannable QR code card shared across WeRead QR/OTP auth,
//! BiliComics QR login, and Legado Wi-Fi transfer.
//!
//! Enforces the E-ink dark-mode QR scannability invariant from
//! `docs/ui-ux-design-spec.md`: the QR container always renders on solid
//! `Gray::WHITE` with a `Gray::BLACK` border and `SurfaceClass::Binary` even
//! when the surrounding UI is in Dark Mode.

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::theme::ThemeMetrics;
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, Gray, GrayImageRef, ImageFit, Justify, LayoutStyle, SurfaceClass,
    TextAlign, TextStyle,
};
use kindle_eink_ui::widgets::action_button;

/// Action button descriptor shared across [`QrActionCardModel`] and
/// [`crate::AccountSummaryCard`].
#[derive(Clone)]
pub struct QrActionButton<'a, A> {
    pub label: &'a str,
    pub icon: Option<IconId>,
    pub primary: bool,
    pub enabled: bool,
    pub action: Option<A>,
}

/// Data model for [`render_qr_action_card`].
pub struct QrActionCardModel<'a, A> {
    pub heading: &'a str,
    pub qr_image: Option<GrayImageRef>,
    pub placeholder_icon: IconId,
    pub status: &'a str,
    pub substatus: Option<&'a str>,
    pub compact_inline: bool,
    pub buttons: &'a [QrActionButton<'a, A>],
}

/// Canonical QR box side length in logical pixels for KS1 & KPW6.
///
/// - Full-screen auth / transfer (`compact_inline = false`):
///   `340` (KS1 portrait), `260` (KS1 landscape), `250` (KPW6 portrait), `180` (KPW6 landscape).
/// - Inline card (`compact_inline = true`):
///   `240` (KS1), `184` (KPW6).
pub const fn qr_box_side(theme: &ThemeMetrics, compact_inline: bool) -> u16 {
    if compact_inline {
        if theme.scribe { 240 } else { 184 }
    } else {
        theme.qr_container_size
    }
}

/// Render a guaranteed white-backed, sharp-bordered binary QR container with a
/// `24px` (KS1) / `16px` (KPW6) quiet zone (Principle P9) that never inverts in
/// Dark Mode.
pub fn render_white_backed_qr<A>(
    ui: &mut Ui<'_, A>,
    qr_image: Option<GrayImageRef>,
    side: u16,
    placeholder_icon: IconId,
) {
    let t = *ui.theme();
    ui.panel(
        LayoutStyle::fixed(side, side)
            .with_padding(Edges::all(t.qr_quiet_zone))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::bordered(Some(Gray::WHITE), Gray::BLACK, t.popup_border.max(2))
            .with_surface_class(SurfaceClass::Binary),
        |ui| {
            if let Some(qr) = qr_image {
                ui.image(qr, ImageFit::Contain, LayoutStyle::fill());
            } else {
                ui.icon(placeholder_icon, 64, Gray(0x88), false);
            }
        },
    );
}

/// Render a centered QR action card (heading + white-backed QR or optional
/// custom center widget such as WeRead's 4-digit OTP keypad + status/substatus
/// captions + action button row).
pub fn render_qr_action_card<A: Clone>(
    ui: &mut Ui<'_, A>,
    model: QrActionCardModel<'_, A>,
    custom_center_slot: Option<&mut dyn FnMut(&mut Ui<'_, A>)>,
) {
    let t = *ui.theme();
    let compact_landscape = !t.scribe && t.landscape;
    let qr_side = qr_box_side(&t, model.compact_inline);

    let container_layout = if model.compact_inline {
        LayoutStyle::fill_width()
            .with_padding(Edges::all(t.gap_md * 2))
            .with_align(Align::Center)
            .with_justify(Justify::Center)
            .with_gap(t.gap_md)
    } else {
        // Top-weighted layout matching `KS1/KPW6-P4-ScanQR` so the QR block sits
        // cleanly in the upper-middle optical zone instead of sagging toward the bottom.
        let top_pad = if compact_landscape {
            t.gap_sm
        } else if t.scribe {
            72
        } else {
            48
        };
        LayoutStyle::fill()
            .with_padding(Edges::new(top_pad, t.margin, t.margin, t.margin))
            .with_align(Align::Center)
            .with_justify(Justify::Start)
            .with_gap(if compact_landscape {
                t.gap_sm
            } else if t.scribe {
                24
            } else {
                18
            })
    };

    let render_inner = |ui: &mut Ui<'_, A>| {
        // 05 §7 (`KS1/KPW6-P4-ScanQR`): no duplicate second bold title when the
        // page header already says `扫码登录`. Show the instruction (`status`)
        // above the QR container and the expiry note (`substatus`) below it.
        if !model.heading.is_empty() {
            ui.text(
                model.heading,
                TextStyle::new(t.heading_size, t.palette.ink)
                    .with_bold(true)
                    .with_align(TextAlign::Center),
            );
        }

        if !model.status.is_empty() {
            ui.text_with_layout(
                model.status,
                TextStyle::new(t.body_size, t.palette.ink)
                    .with_align(TextAlign::Center)
                    .with_max_lines(2),
                LayoutStyle::fill_width(),
            );
        }

        if let Some(slot) = custom_center_slot {
            slot(ui);
        } else {
            render_white_backed_qr(ui, model.qr_image, qr_side, model.placeholder_icon);
        }

        if let Some(sub) = model.substatus
            && !sub.is_empty()
        {
            ui.text(
                sub,
                TextStyle::new(t.meta_size, t.palette.muted).with_align(TextAlign::Center),
            );
        }

        if !model.buttons.is_empty() {
            ui.hstack(
                LayoutStyle::default()
                    .with_align(Align::Center)
                    .with_gap(t.gap_md),
                |ui| {
                    for btn in model.buttons {
                        action_button(
                            ui,
                            btn.label,
                            btn.icon,
                            btn.primary,
                            btn.enabled,
                            btn.action.clone(),
                        );
                    }
                },
            );
        }
    };

    if model.compact_inline {
        ui.panel(
            container_layout,
            BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.control_border),
            render_inner,
        );
    } else {
        ui.vstack(container_layout, render_inner);
    }
}
