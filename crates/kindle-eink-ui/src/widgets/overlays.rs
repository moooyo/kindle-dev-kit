//! System overlay widgets (`03-components.md` §E: E1–E5) and [`sleep_screen`].
//!
//! No drop shadows, no backdrop animations, `2px accent_bg` frames, `paper`
//! separation ring on modals, inverted selection rows (no radio boxes / check
//! marks per P14), and obstacle-aware toast placement (`24px` above lowest
//! bar/pager/panel).

use crate::arena::{NodeId, Ui};
use crate::icons::IconId;
use crate::types::{
    Align, BoxStyle, Edges, GrayImageRef, ImageFit, Justify, LayoutStyle, PressStyle, Size,
    SurfaceClass, TextAlign, TextStyle,
};
use crate::widgets::primitives::{ButtonVariant, action_button, action_button_styled};

/// Full-viewport centered modal event-capture backdrop blocking taps and swipes
/// from leaking to underlying views.
pub fn modal_backdrop<A>(
    ui: &mut Ui<'_, A>,
    on_dismiss: Option<A>,
    build: impl FnOnce(&mut Ui<'_, A>),
) -> NodeId {
    ui.modal_barrier(
        LayoutStyle::fill()
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::default(),
        on_dismiss,
        build,
    )
}

/// E1 · Centered modal dialog (`560` KS1 / `596` KPW6) with a `2px accent_bg`
/// frame surrounded by an outer `12 / 8` `paper` separation ring. Buttons are
/// right-aligned with the primary button on the right.
pub fn modal_dialog<A>(
    ui: &mut Ui<'_, A>,
    title: &str,
    message: &str,
    confirm: Option<(&str, A)>,
    cancel: Option<(&str, A)>,
) -> NodeId {
    let t = *ui.theme();
    let ring = t.dialog_paper_ring;
    let total_w = t.dialog_width.saturating_add(ring.saturating_mul(2));

    ui.panel(
        LayoutStyle::default()
            .with_width(Size::Fixed(total_w))
            .with_padding(Edges::all(ring)),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            ui.panel(
                LayoutStyle::fill_width()
                    .with_padding(Edges::all(t.gap_md * 2))
                    .with_gap(t.gap_md),
                BoxStyle::bordered(Some(t.palette.paper), t.palette.accent_bg, t.popup_border),
                |ui| {
                    ui.text(
                        title,
                        TextStyle::new(t.heading_size, t.palette.ink)
                            .with_bold(true)
                            .with_max_lines(2),
                    );
                    if !message.is_empty() {
                        ui.text(
                            message,
                            TextStyle::new(t.body_size, t.palette.secondary).with_max_lines(6),
                        );
                    }
                    ui.hstack(
                        LayoutStyle::fill_width()
                            .with_justify(Justify::End)
                            .with_gap(t.gap_md),
                        |ui| {
                            if let Some((label, action)) = cancel {
                                action_button(ui, label, None, false, true, Some(action));
                            }
                            if let Some((label, action)) = confirm {
                                action_button(ui, label, None, true, true, Some(action));
                            }
                        },
                    );
                },
            );
        },
    )
}

/// One selectable option row inside [`modal_option_dialog`] (E1).
#[derive(Clone)]
pub struct ModalOptionItem<'a, A> {
    pub label: &'a str,
    pub detail: Option<&'a str>,
    pub selected: bool,
    pub enabled: bool,
    pub action: A,
}

/// E1 · Centered modal dialog with an inverted-row option list (replaces
/// `radio_row` inside source-switch / unlock / preset dialogs per P14 & P16).
pub fn modal_option_dialog<A: Clone>(
    ui: &mut Ui<'_, A>,
    title: &str,
    options: &[ModalOptionItem<'_, A>],
    confirm: Option<(&str, A)>,
    cancel: Option<(&str, A)>,
) -> NodeId {
    let t = *ui.theme();
    let ring = t.dialog_paper_ring;
    let total_w = t.dialog_width.saturating_add(ring.saturating_mul(2));

    ui.panel(
        LayoutStyle::default()
            .with_width(Size::Fixed(total_w))
            .with_padding(Edges::all(ring)),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            ui.panel(
                LayoutStyle::fill_width()
                    .with_padding(Edges::all(t.gap_md * 2))
                    .with_gap(t.gap_md),
                BoxStyle::bordered(Some(t.palette.paper), t.palette.accent_bg, t.popup_border),
                |ui| {
                    ui.text(
                        title,
                        TextStyle::new(t.heading_size, t.palette.ink)
                            .with_bold(true)
                            .with_max_lines(2),
                    );

                    ui.vstack(LayoutStyle::fill_width(), |ui| {
                        for (idx, item) in options.iter().enumerate() {
                            if idx > 0 {
                                ui.panel(
                                    LayoutStyle::fill_width()
                                        .with_height(Size::Fixed(t.rule_width)),
                                    BoxStyle::solid(t.palette.weak_line),
                                    |_| {},
                                );
                            }
                            let (bg, fg, sub_fg) = if !item.enabled {
                                (t.palette.paper, t.palette.disabled, t.palette.disabled)
                            } else if item.selected {
                                (
                                    t.palette.accent_bg,
                                    t.palette.accent_fg,
                                    t.palette.accent_fg,
                                )
                            } else {
                                (t.palette.paper, t.palette.ink, t.palette.secondary)
                            };
                            let has_detail = item.detail.is_some_and(|d| !d.is_empty());
                            let row_h = if has_detail {
                                t.row_two_line_height
                            } else {
                                t.row_height
                            }
                            .max(t.touch);
                            let row = ui.panel(
                                LayoutStyle::fill_width()
                                    .with_height(Size::Fixed(row_h))
                                    .with_padding(Edges::vh(0, t.inverted_text_inset)),
                                BoxStyle::solid(bg).with_surface_class(SurfaceClass::Binary),
                                |ui| {
                                    ui.vstack(
                                        LayoutStyle::fill()
                                            .with_justify(Justify::Center)
                                            .with_gap(2),
                                        |ui| {
                                            ui.text(
                                                item.label,
                                                TextStyle::new(t.body_size, fg)
                                                    .with_bold(item.selected)
                                                    .with_max_lines(1),
                                            );
                                            if let Some(detail) = item.detail
                                                && !detail.is_empty()
                                            {
                                                ui.text(
                                                    detail,
                                                    TextStyle::new(t.meta_size, sub_fg)
                                                        .with_max_lines(1),
                                                );
                                            }
                                        },
                                    );
                                },
                            );
                            if item.enabled {
                                ui.on_touch(row, item.action.clone(), PressStyle::InvertBinary);
                            }
                        }
                    });

                    if confirm.is_some() || cancel.is_some() {
                        ui.hstack(
                            LayoutStyle::fill_width()
                                .with_justify(Justify::End)
                                .with_gap(t.gap_md),
                            |ui| {
                                if let Some((label, action)) = cancel {
                                    action_button(ui, label, None, false, true, Some(action));
                                }
                                if let Some((label, action)) = confirm {
                                    action_button(ui, label, None, true, true, Some(action));
                                }
                            },
                        );
                    }
                },
            );
        },
    )
}

/// One row inside E2 [`popover_menu`].
///
/// Selected rows invert fully (`accent_bg` / `accent_fg`, never a checkmark per
/// P14). Optional `trailing_value` renders right-aligned metadata (e.g.
/// "2 小时前").
#[derive(Clone, Debug)]
pub struct PopoverItem<'a, A> {
    pub label: &'a str,
    pub icon: Option<IconId>,
    pub trailing_value: Option<&'a str>,
    pub selected: bool,
    pub enabled: bool,
    /// When `true`, draws a `1px ink` section rule above this item.
    pub section_break_before: bool,
    pub action: A,
}

impl<'a, A> PopoverItem<'a, A> {
    pub fn new(label: &'a str, action: A) -> Self {
        Self {
            label,
            icon: None,
            trailing_value: None,
            selected: false,
            enabled: true,
            section_break_before: false,
            action,
        }
    }

    pub fn with_icon(mut self, icon: IconId) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn with_trailing_value(mut self, value: &'a str) -> Self {
        self.trailing_value = Some(value);
        self
    }

    pub fn with_selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn with_section_break_before(mut self) -> Self {
        self.section_break_before = true;
        self
    }
}

/// E2 · Anchored popover menu (`360` KS1 / `300` KPW6, `60 / 52` rows, `2px
/// accent_bg` frame, inverted selection without checkmarks).
pub fn popover_menu<A: Clone>(
    ui: &mut Ui<'_, A>,
    title: Option<&str>,
    items: &[PopoverItem<'_, A>],
) -> NodeId {
    let t = *ui.theme();
    ui.panel(
        LayoutStyle::default().with_width(Size::Fixed(t.popover_width)),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.accent_bg, t.popup_border),
        |ui| {
            ui.vstack(LayoutStyle::fill_width(), |ui| {
                if let Some(heading) = title
                    && !heading.is_empty()
                {
                    ui.panel(
                        LayoutStyle::fill_width()
                            .with_padding(Edges::vh(t.gap_sm, t.inverted_text_inset)),
                        BoxStyle::solid(t.palette.paper),
                        |ui| {
                            ui.text(
                                heading,
                                TextStyle::new(t.meta_size, t.palette.muted)
                                    .with_bold(true)
                                    .with_max_lines(1),
                            );
                        },
                    );
                    ui.panel(
                        LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                        BoxStyle::solid(t.palette.ink),
                        |_| {},
                    );
                }

                for (idx, item) in items.iter().enumerate() {
                    if idx > 0 {
                        let sep_color = if item.section_break_before {
                            t.palette.ink
                        } else {
                            t.palette.weak_line
                        };
                        ui.panel(
                            LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                            BoxStyle::solid(sep_color),
                            |_| {},
                        );
                    }

                    let (bg, fg, val_fg) = if !item.enabled {
                        (t.palette.paper, t.palette.disabled, t.palette.disabled)
                    } else if item.selected {
                        (
                            t.palette.accent_bg,
                            t.palette.accent_fg,
                            t.palette.accent_fg,
                        )
                    } else {
                        (t.palette.paper, t.palette.ink, t.palette.muted)
                    };

                    let row = ui.panel(
                        LayoutStyle::fill_width()
                            .with_height(Size::Fixed(t.popover_row_height))
                            .with_padding(Edges::vh(0, t.inverted_text_inset)),
                        BoxStyle::solid(bg).with_surface_class(SurfaceClass::Binary),
                        |ui| {
                            ui.hstack(
                                LayoutStyle::fill()
                                    .with_align(Align::Center)
                                    .with_justify(Justify::SpaceBetween)
                                    .with_gap(t.gap_sm),
                                |ui| {
                                    ui.hstack(
                                        LayoutStyle::fill_width()
                                            .with_align(Align::Center)
                                            .with_gap(t.gap_sm),
                                        |ui| {
                                            if let Some(ic) = item.icon {
                                                ui.icon(ic, t.icon_size, fg, item.selected);
                                            }
                                            ui.text_with_layout(
                                                item.label,
                                                TextStyle::new(t.caption_size, fg)
                                                    .with_bold(item.selected)
                                                    .with_max_lines(1),
                                                LayoutStyle::fill_width(),
                                            );
                                        },
                                    );
                                    if let Some(val) = item.trailing_value
                                        && !val.is_empty()
                                    {
                                        ui.text(
                                            val,
                                            TextStyle::new(t.meta_size, val_fg)
                                                .with_align(TextAlign::Right)
                                                .with_max_lines(1),
                                        );
                                    }
                                },
                            );
                        },
                    );
                    if item.enabled {
                        ui.on_touch(row, item.action.clone(), PressStyle::InvertBinary);
                    }
                }
            });
        },
    )
}

/// E3 · Inverted binary toast pill (`accent_bg` + `accent_fg` `caption` text).
pub fn toast<A>(ui: &mut Ui<'_, A>, message: &str) -> NodeId {
    let t = *ui.theme();
    ui.panel(
        LayoutStyle::default()
            .with_padding(Edges::vh(t.gap_sm, t.gap_md * 2))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::solid(t.palette.accent_bg).with_surface_class(SurfaceClass::UiGray),
        |ui| {
            ui.text(
                message,
                TextStyle::new(t.caption_size, t.palette.accent_fg)
                    .with_align(TextAlign::Center)
                    .with_max_lines(1),
            );
        },
    )
}

/// E3 · Horizontally centered non-tappable toast positioned `24px`
/// (`t.toast_bottom_offset`) above `lowest_obstacle_height` (bottom nav, reader
/// bottom bar, comic chapter strip, or open reader panel), or `40px`
/// (`t.toast_edge_offset`) above the screen edge when `lowest_obstacle_height == 0`
/// (`03-components.md` §E3).
pub fn toast_overlay<A>(
    ui: &mut Ui<'_, A>,
    message: Option<&str>,
    lowest_obstacle_height: u16,
) -> Option<NodeId> {
    let msg = message.filter(|m| !m.is_empty())?;
    let t = *ui.theme();
    let bottom_pad = if lowest_obstacle_height == 0 {
        t.toast_edge_offset
    } else {
        lowest_obstacle_height.saturating_add(t.toast_bottom_offset)
    };
    Some(ui.vstack(
        LayoutStyle::fill()
            .with_padding(Edges::new(0, t.margin, bottom_pad, t.margin))
            .with_align(Align::Center)
            .with_justify(Justify::End),
        |ui| {
            toast(ui, msg);
        },
    ))
}

/// Visual state for E4 [`status_box`]: identical size and placement so waiting
/// <-> failed switches in one local refresh (`03-components.md` §E4).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusBoxMode {
    /// Static `2px` dashed `ink` frame + static `Refresh` icon (no animation, no
    /// elapsed seconds).
    Waiting,
    /// `2px` solid `ink` frame + `Warning` icon.
    Failed,
}

/// Action button inside E4 [`status_box`]. Primary button (e.g. `重试`) is
/// placed last on the right.
#[derive(Clone)]
pub struct StatusBoxButton<'a, A> {
    pub label: &'a str,
    pub primary: bool,
    pub action: A,
}

/// E4 · Unified static waiting / failed status box (`03-components.md` §E4,
/// `06-reader.md` §11): `96 / 80` high (configurable), `28 / 24` static icon,
/// bold title, optional `meta` detail line, and right-aligned touch-high
/// buttons (min-width `88 / 72`).
pub fn status_box<A: Clone>(
    ui: &mut Ui<'_, A>,
    mode: StatusBoxMode,
    title: &str,
    detail: Option<&str>,
    buttons: &[StatusBoxButton<'_, A>],
    fixed_width: Option<u16>,
) -> NodeId {
    let t = *ui.theme();
    let icon = match mode {
        StatusBoxMode::Waiting => IconId::Refresh,
        StatusBoxMode::Failed => IconId::Warning,
    };
    let box_style = match mode {
        StatusBoxMode::Waiting => {
            BoxStyle::dashed(Some(t.palette.paper), t.palette.ink, t.control_border)
        }
        StatusBoxMode::Failed => {
            BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.control_border)
        }
    };
    let icon_px = if t.scribe { 28 } else { 24 };
    let mut layout = LayoutStyle::default()
        .with_height(Size::Fixed(t.status_box_height))
        .with_padding(Edges::vh(0, t.inverted_text_inset));
    layout.width = match fixed_width {
        Some(w) => Size::Fixed(w),
        None => Size::Flex(1),
    };

    ui.panel(layout, box_style, |ui| {
        ui.hstack(
            LayoutStyle::fill()
                .with_align(Align::Center)
                .with_justify(Justify::SpaceBetween)
                .with_gap(t.gap_md),
            |ui| {
                ui.hstack(
                    LayoutStyle::fill_width()
                        .with_align(Align::Center)
                        .with_gap(t.gap_md),
                    |ui| {
                        ui.icon(icon, icon_px, t.palette.ink, false);
                        ui.vstack(
                            LayoutStyle::fill_width()
                                .with_justify(Justify::Center)
                                .with_gap(4),
                            |ui| {
                                ui.text(
                                    title,
                                    TextStyle::new(t.body_size, t.palette.ink)
                                        .with_bold(true)
                                        .with_max_lines(1),
                                );
                                if let Some(d) = detail
                                    && !d.is_empty()
                                {
                                    ui.text(
                                        d,
                                        TextStyle::new(t.meta_size, t.palette.muted)
                                            .with_max_lines(1),
                                    );
                                }
                            },
                        );
                    },
                );
                if !buttons.is_empty() {
                    ui.hstack(
                        LayoutStyle::default()
                            .with_align(Align::Center)
                            .with_gap(t.gap_md),
                        |ui| {
                            for btn in buttons {
                                action_button_styled(
                                    ui,
                                    btn.label,
                                    None,
                                    if btn.primary {
                                        ButtonVariant::Primary
                                    } else {
                                        ButtonVariant::Secondary
                                    },
                                    true,
                                    Some(t.status_box_button_min_width),
                                    Some(btn.action.clone()),
                                );
                            }
                        },
                    );
                }
            },
        );
    })
}

/// E4 · Convenience static waiting box (`2px` dashed border + static `Refresh`
/// icon + title + optional detail + optional cancel button).
pub fn waiting_indicator<A: Clone>(
    ui: &mut Ui<'_, A>,
    title: &str,
    detail: Option<&str>,
    cancel: Option<(&str, A)>,
) -> NodeId {
    let buttons: Vec<StatusBoxButton<'_, A>> = cancel
        .into_iter()
        .map(|(label, action)| StatusBoxButton {
            label,
            primary: false,
            action,
        })
        .collect();
    status_box(ui, StatusBoxMode::Waiting, title, detail, &buttons, None)
}

/// E5 · Text-only muted empty placeholder (no icon, no button) used for empty
/// detail chapter / episode / bookmark lists (`03-components.md` §E5).
pub fn empty_state_text_only<A>(ui: &mut Ui<'_, A>, message: &str) -> NodeId {
    let t = *ui.theme();
    ui.vstack(
        LayoutStyle::fill()
            .with_padding(Edges::all(t.margin))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        |ui| {
            ui.text(
                message,
                TextStyle::new(t.body_size, t.palette.muted)
                    .with_align(TextAlign::Center)
                    .with_max_lines(2),
            );
        },
    )
}

/// E5 · Centered empty-state placeholder (`48 / 44` `muted` icon + bold title +
/// `<= 4`-line description + up to 2 action buttons).
pub fn empty_state_with_actions<A>(
    ui: &mut Ui<'_, A>,
    icon: IconId,
    title: &str,
    description: Option<&str>,
    primary_cta: Option<(&str, A)>,
    secondary_cta: Option<(&str, A)>,
) -> NodeId {
    let t = *ui.theme();
    ui.vstack(
        LayoutStyle::fill()
            .with_padding(Edges::all(t.margin))
            .with_align(Align::Center)
            .with_justify(Justify::Center)
            .with_gap(t.gap_md),
        |ui| {
            ui.icon(icon, t.empty_icon_size, t.palette.muted, false);
            ui.text(
                title,
                TextStyle::new(t.heading_size, t.palette.ink)
                    .with_bold(true)
                    .with_align(TextAlign::Center)
                    .with_max_lines(2),
            );
            if let Some(desc) = description
                && !desc.is_empty()
            {
                ui.text(
                    desc,
                    TextStyle::new(t.body_size, t.palette.secondary)
                        .with_align(TextAlign::Center)
                        .with_max_lines(4),
                );
            }
            if primary_cta.is_some() || secondary_cta.is_some() {
                ui.hstack(
                    LayoutStyle::default()
                        .with_align(Align::Center)
                        .with_justify(Justify::Center)
                        .with_gap(t.gap_md),
                    |ui| {
                        if let Some((label, act)) = secondary_cta {
                            action_button(ui, label, None, false, true, Some(act));
                        }
                        if let Some((label, act)) = primary_cta {
                            action_button(ui, label, None, true, true, Some(act));
                        }
                    },
                );
            }
        },
    )
}

/// E5 · Convenience empty state with a single optional primary CTA.
pub fn empty_state<A>(
    ui: &mut Ui<'_, A>,
    icon: IconId,
    title: &str,
    description: Option<&str>,
    cta: Option<(&str, A)>,
) -> NodeId {
    empty_state_with_actions(ui, icon, title, description, cta, None)
}

/// Non-interactive sleep-cover screen (`05-pages.md` §5, `KS1/KPW6-P3-Sleep`):
/// full cover image (or `64px` power icon when absent) separated by a full-width
/// `2px ink` horizontal rule from a two-column bottom info bar (left: bold title
/// + subtitle left-aligned; right: `Power` icon + wake hint right-aligned).
pub fn sleep_screen<A>(
    ui: &mut Ui<'_, A>,
    title: &str,
    subtitle: Option<&str>,
    wake_hint: Option<&str>,
    cover: Option<GrayImageRef>,
) -> NodeId {
    let t = *ui.theme();
    let bar_h: u16 = if t.scribe { 132 } else { 104 };
    ui.panel(
        LayoutStyle::fill(),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            ui.vstack(LayoutStyle::fill(), |ui| {
                // Top artwork area aligned to page margins.
                ui.panel(
                    LayoutStyle::fill().with_padding(Edges::all(t.margin)),
                    BoxStyle::solid(t.palette.paper),
                    |ui| {
                        if let Some(img) = cover {
                            ui.image(img, ImageFit::Contain, LayoutStyle::fill());
                        } else {
                            ui.vstack(
                                LayoutStyle::fill()
                                    .with_align(Align::Center)
                                    .with_justify(Justify::Center),
                                |ui| {
                                    ui.icon(IconId::Power, 64, t.palette.ink, false);
                                },
                            );
                        }
                    },
                );

                // Full-width 2px horizontal rule separating cover from bottom info bar.
                ui.panel(
                    LayoutStyle::fill_width().with_height(Size::Fixed(t.control_border)),
                    BoxStyle::solid(t.palette.ink),
                    |_| {},
                );

                // Two-column bottom bar: left title + subtitle, right Power icon + wake hint.
                ui.panel(
                    LayoutStyle::fill_width()
                        .with_height(Size::Fixed(bar_h))
                        .with_padding(Edges::vh(t.gap_md, t.margin)),
                    BoxStyle::solid(t.palette.paper),
                    |ui| {
                        ui.hstack(
                            LayoutStyle::fill()
                                .with_align(Align::Center)
                                .with_justify(Justify::SpaceBetween)
                                .with_gap(t.gap_md),
                            |ui| {
                                ui.vstack(
                                    LayoutStyle::fill_width()
                                        .with_justify(Justify::Center)
                                        .with_gap(6),
                                    |ui| {
                                        ui.text(
                                            title,
                                            TextStyle::new(t.title_size, t.palette.ink)
                                                .with_bold(true)
                                                .with_max_lines(1),
                                        );
                                        if let Some(sub) = subtitle
                                            && !sub.is_empty()
                                        {
                                            ui.text(
                                                sub,
                                                TextStyle::new(t.body_size, t.palette.secondary)
                                                    .with_max_lines(1),
                                            );
                                        }
                                    },
                                );
                                ui.vstack(
                                    LayoutStyle::default()
                                        .with_align(Align::End)
                                        .with_justify(Justify::Center)
                                        .with_gap(6),
                                    |ui| {
                                        ui.icon(IconId::Power, t.icon_size + 4, t.palette.muted, false);
                                        if let Some(hint) = wake_hint
                                            && !hint.is_empty()
                                        {
                                            ui.text(
                                                hint,
                                                TextStyle::new(t.meta_size, t.palette.muted)
                                                    .with_align(TextAlign::Right)
                                                    .with_max_lines(1),
                                            );
                                        }
                                    },
                                );
                            },
                        );
                    },
                );
            });
        },
    )
}
