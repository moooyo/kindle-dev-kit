//! Shared list templates covering transfer/download queues, managed
//! toggle/install lists (sources & purify rules), and snippet/history jump lists.

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::icons::IconId;
use kindle_eink_ui::types::{
    Align, BoxStyle, Edges, Justify, LayoutStyle, PressStyle, Size, TextStyle,
};
use kindle_eink_ui::widgets::{action_button, icon_button, switch_row};

use crate::qr_card::QrActionButton;

/// One item in [`render_transfer_queue`] (BiliComics Downloads, Aidoku
/// Downloads, Legado Offline Cache).
#[derive(Clone)]
pub struct TransferQueueItem<'a, A> {
    pub title: &'a str,
    pub detail: &'a str,
    /// Optional completion percentage (`0..=100`) rendered as an 8 px monochrome bar.
    pub progress_pct: Option<u8>,
    pub primary_btn: Option<QrActionButton<'a, A>>,
    pub trailing_icon: Option<(IconId, A)>,
}

/// Render a vertical list of offline download / cache queue rows with optional
/// 8 px monochrome progress bars and pause/cancel controls.
pub fn render_transfer_queue<A: Clone>(ui: &mut Ui<'_, A>, items: &[TransferQueueItem<'_, A>]) {
    let t = *ui.theme();
    let row_h = (t.row_height + 20).max(t.touch + 14);

    ui.vstack(LayoutStyle::fill(), |ui| {
        for item in items {
            ui.panel(
                LayoutStyle::fill_width()
                    .with_height(Size::Fixed(row_h))
                    .with_padding(Edges::vh(t.gap_sm, t.margin)),
                BoxStyle::bordered(Some(t.palette.paper), t.palette.weak_line, t.rule_width),
                |ui| {
                    ui.hstack(
                        LayoutStyle::fill()
                            .with_align(Align::Center)
                            .with_justify(Justify::SpaceBetween)
                            .with_gap(t.gap_sm),
                        |ui| {
                            ui.vstack(LayoutStyle::fill_width().with_gap(4), |ui| {
                                ui.text(
                                    item.title,
                                    TextStyle::new(t.body_size, t.palette.ink)
                                        .with_bold(true)
                                        .with_max_lines(1),
                                );
                                ui.text(
                                    item.detail,
                                    TextStyle::new(t.meta_size, t.palette.muted).with_max_lines(1),
                                );
                                if let Some(pct) = item.progress_pct {
                                    let clamped = pct.min(100);
                                    let bar_w: u16 = if t.scribe { 360 } else { 220 };
                                    let fill_w =
                                        ((u32::from(bar_w) * u32::from(clamped)) / 100) as u16;
                                    ui.panel(
                                        LayoutStyle::fixed(bar_w, 8),
                                        BoxStyle::bordered(
                                            Some(t.palette.pale),
                                            t.palette.line,
                                            1,
                                        ),
                                        |ui| {
                                            if fill_w > 0 {
                                                ui.panel(
                                                    LayoutStyle::fixed(fill_w, 6),
                                                    BoxStyle::solid(t.palette.ink),
                                                    |_| {},
                                                );
                                            }
                                        },
                                    );
                                }
                            });

                            ui.hstack(
                                LayoutStyle::default()
                                    .with_align(Align::Center)
                                    .with_gap(t.gap_sm),
                                |ui| {
                                    if let Some(btn) = &item.primary_btn {
                                        action_button(
                                            ui,
                                            btn.label,
                                            btn.icon,
                                            btn.primary,
                                            btn.enabled,
                                            btn.action.clone(),
                                        );
                                    }
                                    if let Some((icon, action)) = &item.trailing_icon {
                                        icon_button(ui, *icon, false, action.clone());
                                    }
                                },
                            );
                        },
                    );
                },
            );
        }
    });
}

/// One toggleable row in [`render_managed_list`] (Legado Book Sources / Purify
/// Rules, Aidoku Source Manager).
#[derive(Clone)]
pub struct ManagedListItem<'a, A> {
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    pub enabled: bool,
    pub on_toggle: A,
}

/// Render a vertical list of toggleable managed items.
pub fn render_managed_list<A: Clone>(ui: &mut Ui<'_, A>, items: &[ManagedListItem<'_, A>]) {
    let t = *ui.theme();
    ui.vstack(LayoutStyle::fill().with_gap(t.gap_sm), |ui| {
        for item in items {
            switch_row(
                ui,
                item.title,
                item.subtitle,
                item.enabled,
                true,
                Some(item.on_toggle.clone()),
            );
        }
    });
}

/// One excerpt/context jump card in [`render_snippet_list`] (WeRead Notes &
/// Highlights, Aidoku History, Legado Change-Source / In-Book Search).
#[derive(Clone)]
pub struct SnippetJumpItem<'a, A> {
    pub heading: &'a str,
    pub meta: Option<&'a str>,
    pub excerpt: &'a str,
    pub on_tap: A,
}

/// Render a vertical list of tappable excerpt/context cards.
pub fn render_snippet_list<A: Clone>(ui: &mut Ui<'_, A>, items: &[SnippetJumpItem<'_, A>]) {
    let t = *ui.theme();
    ui.vstack(LayoutStyle::fill().with_gap(t.gap_sm), |ui| {
        for item in items {
            let card = ui.panel(
                LayoutStyle::fill_width()
                    .with_padding(Edges::vh(t.gap_sm, t.gap_md))
                    .with_gap(4),
                BoxStyle::bordered(Some(t.palette.paper), t.palette.weak_line, t.rule_width),
                |ui| {
                    ui.hstack(
                        LayoutStyle::fill_width()
                            .with_align(Align::Center)
                            .with_justify(Justify::SpaceBetween)
                            .with_gap(t.gap_sm),
                        |ui| {
                            ui.text(
                                item.heading,
                                TextStyle::new(t.body_size, t.palette.ink)
                                    .with_bold(true)
                                    .with_max_lines(1),
                            );
                            if let Some(meta) = item.meta
                                && !meta.is_empty()
                            {
                                ui.text(
                                    meta,
                                    TextStyle::new(t.meta_size, t.palette.muted).with_max_lines(1),
                                );
                            }
                        },
                    );
                    if !item.excerpt.is_empty() {
                        ui.text_with_layout(
                            item.excerpt,
                            TextStyle::new(t.caption_size, t.palette.secondary).with_max_lines(3),
                            LayoutStyle::fill_width(),
                        );
                    }
                },
            );
            ui.on_touch(card, item.on_tap.clone(), PressStyle::InvertBinary);
        }
    });
}
