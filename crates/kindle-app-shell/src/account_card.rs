//! Shared account / wallet summary card used by WeRead Profile and
//! BiliComics Account screens.

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::types::{Align, BoxStyle, Edges, GrayImageRef, LayoutStyle, TextStyle};
use kindle_eink_ui::widgets::action_button;

use crate::qr_card::{QrActionButton, qr_box_side, render_white_backed_qr};

/// Data model for [`render_account_summary_card`].
pub struct AccountSummaryCard<'a, A> {
    pub name: &'a str,
    pub status: &'a str,
    pub meta: Option<&'a str>,
    pub qr_image: Option<GrayImageRef>,
    pub buttons: &'a [QrActionButton<'a, A>],
}

/// Render a sharp-bordered account summary card with optional left-aligned
/// white-backed QR login artwork and responsive KS1 (horizontal) / KPW6
/// (vertical) action buttons.
pub fn render_account_summary_card<A: Clone>(
    ui: &mut Ui<'_, A>,
    card: AccountSummaryCard<'_, A>,
) {
    let t = *ui.theme();
    let qr_side = qr_box_side(&t, true);

    ui.panel(
        LayoutStyle::fill_width()
            .with_padding(Edges::all(t.gap_md))
            .with_gap(t.gap_md),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.line, t.control_border),
        |ui| {
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_align(Align::Center)
                    .with_gap(t.gap_md),
                |ui| {
                    if let Some(qr) = card.qr_image {
                        render_white_backed_qr(ui, Some(qr), qr_side, IconId::Lock);
                    }

                    ui.vstack(LayoutStyle::fill_width().with_gap(t.gap_sm), |ui| {
                        ui.text(
                            card.name,
                            TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
                        );

                        if !card.status.is_empty() {
                            ui.text_with_layout(
                                card.status,
                                TextStyle::new(t.caption_size, t.palette.secondary)
                                    .with_max_lines(2),
                                LayoutStyle::fill_width(),
                            );
                        }

                        if let Some(meta) = card.meta
                            && !meta.is_empty()
                        {
                            ui.text_with_layout(
                                meta,
                                TextStyle::new(t.meta_size, t.palette.muted).with_max_lines(2),
                                LayoutStyle::fill_width(),
                            );
                        }

                        if !card.buttons.is_empty() {
                            let render_btns = |ui: &mut Ui<'_, A>| {
                                for btn in card.buttons {
                                    action_button(
                                        ui,
                                        btn.label,
                                        btn.icon,
                                        btn.primary,
                                        btn.enabled,
                                        btn.action.clone(),
                                    );
                                }
                            };
                            if t.scribe {
                                ui.hstack(
                                    LayoutStyle::fill_width().with_gap(t.gap_sm),
                                    render_btns,
                                );
                            } else {
                                ui.vstack(
                                    LayoutStyle::fill_width().with_gap(t.gap_sm),
                                    render_btns,
                                );
                            }
                        }
                    });
                },
            );
        },
    );
}
