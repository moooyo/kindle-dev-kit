//! Shared standby sleep cover, confirmation modal dialog, and anchored
//! popover menu overlays.

use kindle_eink_ui::arena::Ui;
use kindle_eink_ui::types::{Align, Edges, GrayImageRef, Justify, LayoutStyle};
use kindle_eink_ui::widgets::{
    PopoverItem, modal_backdrop, modal_dialog, popover_menu, sleep_screen,
};

/// Data model for the full-screen Kindle sleep cover screen.
pub struct SleepCoverModel<'a> {
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    pub cover: Option<GrayImageRef>,
}

/// Render the full-screen standby sleep cover (artwork or `Power` icon fallback).
pub fn render_sleep_cover<A>(ui: &mut Ui<'_, A>, model: SleepCoverModel<'_>) {
    sleep_screen(ui, model.title, model.subtitle, None, model.cover);
}

/// Data model for a centered sharp-bordered modal confirmation dialog (`560 / 460`).
pub struct ConfirmDialogModel<'a, A> {
    pub title: &'a str,
    pub body: &'a str,
    pub cancel_label: Option<&'a str>,
    pub confirm_label: &'a str,
    pub on_cancel: Option<A>,
    pub on_confirm: A,
    pub on_backdrop: A,
}

/// Render a full-viewport touch-blocking backdrop with a centered confirmation
/// dialog card on top.
pub fn render_confirm_dialog<A>(ui: &mut Ui<'_, A>, model: ConfirmDialogModel<'_, A>) {
    let cancel = model
        .cancel_label
        .zip(model.on_cancel);
    modal_backdrop(ui, Some(model.on_backdrop), |ui| {
        modal_dialog(
            ui,
            model.title,
            model.body,
            Some((model.confirm_label, model.on_confirm)),
            cancel,
        );
    });
}

/// Data model for a top-right anchored popover menu (`340 / 280`) with a
/// touch-to-dismiss backdrop.
pub struct PopoverOverlayModel<'a, A> {
    pub title: Option<&'a str>,
    pub items: &'a [PopoverItem<'a, A>],
    pub on_dismiss: A,
    /// Distance from top of screen (defaults to `header_height + gap_sm` when `None`).
    pub anchor_top: Option<u16>,
    /// Distance from right edge (defaults to `margin` when `None`).
    pub anchor_right: Option<u16>,
}

/// Render a dismissible backdrop with an anchored sharp-bordered popover menu.
pub fn render_popover_overlay<A: Clone>(ui: &mut Ui<'_, A>, model: PopoverOverlayModel<'_, A>) {
    let t = *ui.theme();
    let top = model.anchor_top.unwrap_or(t.header_height + t.gap_sm);
    let right = model.anchor_right.unwrap_or(t.margin);
    modal_backdrop(ui, Some(model.on_dismiss), |ui| {
        ui.vstack(
            LayoutStyle::fill()
                .with_padding(Edges::new(top, right, 0, t.margin))
                .with_align(Align::End)
                .with_justify(Justify::Start),
            |ui| {
                popover_menu(ui, model.title, model.items);
            },
        );
    });
}
