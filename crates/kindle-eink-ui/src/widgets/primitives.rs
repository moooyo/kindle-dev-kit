//! Atomic Kindle Suite primitives (`03-components.md` §A: A1–A9).
//!
//! All controls enforce sharp 0px corners (except the 24px round continuous
//! slider thumb per P4), pure binary inversion for pressed/selected states
//! (P3), fixed state-invariant widths (P15), and KS1 56 / KPW6 48 touch floors
//! (P7).

use crate::arena::{NodeId, Ui};
use crate::icons::IconId;
use crate::types::{
    Align, BoxStyle, Edges, Justify, LayoutStyle, PressStyle, Size, SurfaceClass, TextAlign,
    TextStyle,
};

/// Visual mode for [`segmented_control_with_mode`] (A3).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SegmentMode {
    /// Interactive multi-segment control (2..=5 segments).
    Normal,
    /// Whole control disabled (`paper` fill, `line` frame & dividers, `disabled`
    /// text, no segment selected).
    Disabled,
    /// Single fixed value rendered in disabled style (e.g. "每页全刷" under
    /// HighQuality refresh preset).
    Fixed,
}

/// Visual emphasis for [`action_button_styled`] (A1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ButtonVariant {
    /// Solid `accent_bg` fill with bold `accent_fg` text.
    Primary,
    /// `paper` fill with `2px ink` frame and regular `ink` text.
    Secondary,
    /// `paper` fill with `2px ink` frame and bold `ink` text (e.g. untoggled
    /// `加入书架` before changing words to regular `已在书架`, 03 §A1).
    SecondaryBold,
    /// Toggled-active button (`accent_bg` fill + `accent_fg` text, preserving
    /// fixed width per P15).
    Active,
}

/// A1 · Rectangular E-ink action button with optional fixed width (set by the
/// caller to the longest state label per P15) and variant styling.
#[allow(clippy::too_many_arguments)]
pub fn action_button_styled<A>(
    ui: &mut Ui<'_, A>,
    label: &str,
    icon: Option<IconId>,
    variant: ButtonVariant,
    enabled: bool,
    fixed_width: Option<u16>,
    on_tap: Option<A>,
) -> NodeId {
    let t = *ui.theme();
    let (bg, border, fg, bold) = if !enabled {
        (t.palette.paper, t.palette.line, t.palette.disabled, false)
    } else {
        match variant {
            ButtonVariant::Primary => (
                t.palette.accent_bg,
                t.palette.accent_bg,
                t.palette.accent_fg,
                true,
            ),
            ButtonVariant::Secondary => (t.palette.paper, t.palette.ink, t.palette.ink, false),
            ButtonVariant::SecondaryBold => (t.palette.paper, t.palette.ink, t.palette.ink, true),
            ButtonVariant::Active => (
                t.palette.accent_bg,
                t.palette.accent_bg,
                t.palette.accent_fg,
                false,
            ),
        }
    };

    let pad_x = if fixed_width.is_some() {
        t.gap_sm
    } else if t.scribe {
        24
    } else {
        18
    };
    let min_w = if t.scribe { 96 } else { 80 };
    let mut style = LayoutStyle::default()
        .with_height(Size::Fixed(t.touch))
        .with_padding(Edges::vh(0, pad_x))
        .with_align(Align::Center)
        .with_justify(Justify::Center);
    style.width = match fixed_width {
        Some(w) => Size::Fixed(w.max(t.touch)),
        None => Size::Min(min_w.max(t.touch)),
    };

    let id = ui.panel(
        style,
        BoxStyle::bordered(Some(bg), border, t.control_border)
            .with_radius(t.control_radius)
            .with_surface_class(SurfaceClass::Binary),
        |ui| {
            ui.hstack(
                LayoutStyle::default()
                    .with_align(Align::Center)
                    .with_justify(Justify::Center)
                    .with_gap(t.gap_sm),
                |ui| {
                    if let Some(ic) = icon {
                        ui.icon(
                            ic,
                            t.icon_size,
                            fg,
                            enabled && matches!(variant, ButtonVariant::Primary | ButtonVariant::Active),
                        );
                    }
                    ui.text(
                        label,
                        TextStyle::new(t.caption_size, fg)
                            .with_bold(bold)
                            .with_align(TextAlign::Center)
                            .with_max_lines(1),
                    );
                },
            );
        },
    );
    if enabled
        && let Some(action) = on_tap
    {
        ui.on_touch(id, action, PressStyle::InvertBinary);
    }
    id
}

/// A1 · Convenience action button (`Primary` vs `Secondary`).
pub fn action_button<A>(
    ui: &mut Ui<'_, A>,
    label: &str,
    icon: Option<IconId>,
    primary: bool,
    enabled: bool,
    on_tap: Option<A>,
) -> NodeId {
    action_button_styled(
        ui,
        label,
        icon,
        if primary {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Secondary
        },
        enabled,
        None,
        on_tap,
    )
}

/// A2 · Square icon button meeting the KS1 `56x56` / KPW6 `48x48` touch floor.
pub fn icon_button<A>(ui: &mut Ui<'_, A>, icon: IconId, active: bool, on_tap: A) -> NodeId {
    icon_button_opt(ui, icon, active, true, Some(on_tap))
}

/// A2 · Square icon button with explicit `enabled` state (`paper` + `disabled`
/// icon when disabled, preserving identical `touch x touch` geometry).
pub fn icon_button_opt<A>(
    ui: &mut Ui<'_, A>,
    icon: IconId,
    active: bool,
    enabled: bool,
    on_tap: Option<A>,
) -> NodeId {
    let t = *ui.theme();
    let fg = if enabled {
        t.palette.ink
    } else {
        t.palette.disabled
    };
    let id = ui.panel(
        LayoutStyle::fixed(t.touch, t.touch)
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::solid(t.palette.paper).with_surface_class(SurfaceClass::Binary),
        |ui| {
            ui.icon(icon, t.icon_size, fg, active && enabled);
        },
    );
    if enabled
        && let Some(action) = on_tap
    {
        ui.on_touch(id, action, PressStyle::InvertBinary);
    }
    id
}

/// A3 · Multi-segment control (2..=5 segments, or 1 disabled segment when
/// `mode == SegmentMode::Fixed`) with optional fixed width (e.g. `344 / 300` in
/// settings rows). Selected segment inverts (`accent_bg` + bold `accent_fg`),
/// never a checkmark (P14).
pub fn segmented_control_with_mode<A: Clone>(
    ui: &mut Ui<'_, A>,
    items: &[(&str, Option<A>)],
    selected_idx: Option<usize>,
    mode: SegmentMode,
    fixed_width: Option<u16>,
) -> NodeId {
    let t = *ui.theme();
    let interactive = mode == SegmentMode::Normal;
    let frame_color = if interactive {
        t.palette.ink
    } else {
        t.palette.line
    };

    let mut outer = LayoutStyle::default().with_height(Size::Fixed(t.touch));
    outer.width = match fixed_width {
        Some(w) => Size::Fixed(w),
        None => Size::Flex(1),
    };

    ui.panel(
        outer,
        BoxStyle::bordered(Some(t.palette.paper), frame_color, t.control_border)
            .with_radius(t.control_radius)
            .with_surface_class(SurfaceClass::Binary),
        |ui| {
            ui.hstack(LayoutStyle::fill(), |ui| {
                for (idx, (label, action)) in items.iter().enumerate() {
                    if idx > 0 {
                        ui.panel(
                            LayoutStyle::default()
                                .with_width(Size::Fixed(t.rule_width))
                                .with_height(Size::Flex(1)),
                            BoxStyle::solid(frame_color),
                            |_| {},
                        );
                    }
                    let selected = interactive && selected_idx == Some(idx);
                    let (bg, fg, bold) = if !interactive {
                        (t.palette.paper, t.palette.disabled, false)
                    } else if selected {
                        (t.palette.accent_bg, t.palette.accent_fg, true)
                    } else {
                        (t.palette.paper, t.palette.ink, false)
                    };
                    let seg = ui.panel(
                        LayoutStyle::default()
                            .with_width(Size::Flex(1))
                            .with_height(Size::Flex(1))
                            .with_align(Align::Center)
                            .with_justify(Justify::Center),
                        BoxStyle::solid(bg).with_surface_class(SurfaceClass::Binary),
                        |ui| {
                            ui.text(
                                label,
                                TextStyle::new(t.caption_size, fg)
                                    .with_bold(bold)
                                    .with_align(TextAlign::Center)
                                    .with_max_lines(1),
                            );
                        },
                    );
                    if interactive
                        && let Some(act) = action
                    {
                        ui.on_touch(seg, act.clone(), PressStyle::InvertBinary);
                    }
                }
            });
        },
    )
}

/// A3 · Interactive segmented control spanning available width.
pub fn segmented_control<A: Clone>(
    ui: &mut Ui<'_, A>,
    items: &[(&str, A)],
    selected_idx: usize,
) -> NodeId {
    let wrapped: Vec<(&str, Option<A>)> = items
        .iter()
        .map(|(label, action)| (*label, Some(action.clone())))
        .collect();
    segmented_control_with_mode(
        ui,
        &wrapped,
        Some(selected_idx),
        SegmentMode::Normal,
        None,
    )
}

/// A4 · Square binary switch (`64x32` KS1 / `56x28` KPW6, `2px` frame, `24/20`
/// square knob, no ON/OFF text).
///
/// - Off: `paper` track, `ink` frame, `muted` knob on the left.
/// - On: `accent_bg` track & frame, `accent_fg` knob on the right.
/// - Disabled: `paper` track, `line` frame, `line` knob.
pub fn square_switch<A>(ui: &mut Ui<'_, A>, on: bool, enabled: bool) -> NodeId {
    let t = *ui.theme();
    let (track_bg, track_border, knob_color, justify) = if !enabled {
        let j = if on { Justify::End } else { Justify::Start };
        (t.palette.paper, t.palette.line, t.palette.line, j)
    } else if on {
        (
            t.palette.accent_bg,
            t.palette.accent_bg,
            t.palette.accent_fg,
            Justify::End,
        )
    } else {
        (
            t.palette.paper,
            t.palette.ink,
            t.palette.muted,
            Justify::Start,
        )
    };

    let inner_pad = t.control_border.saturating_add(2);
    ui.panel(
        LayoutStyle::fixed(t.switch_track_width, t.switch_track_height)
            .with_padding(Edges::all(inner_pad)),
        BoxStyle::bordered(Some(track_bg), track_border, t.control_border)
            .with_radius(0)
            .with_surface_class(SurfaceClass::Binary),
        |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_justify(justify),
                |ui| {
                    ui.panel(
                        LayoutStyle::fixed(t.switch_knob_size, t.switch_knob_size),
                        BoxStyle::solid(knob_color).with_surface_class(knob_color.surface_class()),
                        |_| {},
                    );
                },
            );
        },
    )
}

/// A4 · Full-width switch row (settings / managed lists). Whole row is the hit
/// area (`72/60` operable row height per 03 §F) with horizontal inset
/// `>= t.inverted_text_inset` (P16).
pub fn switch_row<A>(
    ui: &mut Ui<'_, A>,
    label: &str,
    sub: Option<&str>,
    on: bool,
    enabled: bool,
    on_toggle: Option<A>,
) -> NodeId {
    let pad = ui.theme().inverted_text_inset;
    switch_row_with_padding(ui, label, sub, on, enabled, pad, pad, on_toggle)
}

/// A4 · Full-width switch row with explicit left/right padding (used in KS1
/// Settings right pane: `28` left, `36` right, so switches end on page margin).
#[allow(clippy::too_many_arguments)]
pub fn switch_row_with_padding<A>(
    ui: &mut Ui<'_, A>,
    label: &str,
    sub: Option<&str>,
    on: bool,
    enabled: bool,
    pad_left: u16,
    pad_right: u16,
    on_toggle: Option<A>,
) -> NodeId {
    let t = *ui.theme();
    let row_h = t.row_two_line_height.max(t.touch);
    let title_color = if enabled {
        t.palette.ink
    } else {
        t.palette.disabled
    };
    let sub_color = if enabled {
        t.palette.muted
    } else {
        t.palette.disabled
    };

    let row = ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(row_h))
            .with_padding(Edges::new(0, pad_right, 0, pad_left)),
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
                            .with_gap(2),
                        |ui| {
                            ui.text(
                                label,
                                TextStyle::new(t.body_size, title_color).with_max_lines(1),
                            );
                            if let Some(sub_text) = sub
                                && !sub_text.is_empty()
                            {
                                ui.text(
                                    sub_text,
                                    TextStyle::new(t.meta_size, sub_color).with_max_lines(1),
                                );
                            }
                        },
                    );
                    square_switch(ui, on, enabled);
                },
            );
        },
    );
    if enabled
        && let Some(action) = on_toggle
    {
        ui.on_touch(row, action, PressStyle::InvertBinary);
    }
    row
}

/// A4 · Compact inline switch for reader panels (caption label + square switch
/// inside a single `touch`-tall tappable block).
pub fn inline_switch<A>(
    ui: &mut Ui<'_, A>,
    label: &str,
    on: bool,
    enabled: bool,
    on_toggle: Option<A>,
) -> NodeId {
    let t = *ui.theme();
    let fg = if enabled {
        t.palette.ink
    } else {
        t.palette.disabled
    };
    let item = ui.panel(
        LayoutStyle::default()
            .with_height(Size::Fixed(t.touch))
            .with_padding(Edges::vh(0, t.gap_sm))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            ui.hstack(
                LayoutStyle::default()
                    .with_align(Align::Center)
                    .with_gap(t.gap_sm),
                |ui| {
                    ui.text(label, TextStyle::new(t.caption_size, fg).with_max_lines(1));
                    square_switch(ui, on, enabled);
                },
            );
        },
    );
    if enabled
        && let Some(action) = on_toggle
    {
        ui.on_touch(item, action, PressStyle::InvertBinary);
    }
    item
}

/// A5 · Keyword tag (`2px ink` frame, `touch` height, `16px` horizontal padding)
/// used strictly for search history and hot searches. Has no selected state.
pub fn keyword_tag<A>(ui: &mut Ui<'_, A>, label: &str, on_tap: A) -> NodeId {
    let t = *ui.theme();
    let id = ui.panel(
        LayoutStyle::default()
            .with_width(Size::Min(t.touch))
            .with_height(Size::Fixed(t.touch))
            .with_padding(Edges::vh(0, 16))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.control_border)
            .with_radius(t.control_radius)
            .with_surface_class(SurfaceClass::Binary),
        |ui| {
            ui.text(
                label,
                TextStyle::new(t.caption_size, t.palette.ink)
                    .with_align(TextAlign::Center)
                    .with_max_lines(1),
            );
        },
    );
    ui.on_touch(id, on_tap, PressStyle::InvertBinary);
    id
}

/// A6 · Continuous slider with vector `−` / `+` step buttons, `2px` unfilled
/// rule, `4px` filled bar, circular thumb (`24 / 20`), and right-aligned bold
/// value slot (`48 / 40`).
#[allow(clippy::too_many_arguments)]
pub fn continuous_slider<A>(
    ui: &mut Ui<'_, A>,
    value: i32,
    min: i32,
    max: i32,
    step: i32,
    value_text: &str,
    dragging: bool,
    enabled: bool,
    on_change: impl Fn(i32) -> A,
) -> NodeId {
    let val_w = ui.theme().slider_value_width;
    continuous_slider_with_value_width(
        ui,
        value,
        min,
        max,
        step,
        value_text,
        val_w,
        true,
        dragging,
        enabled,
        on_change,
    )
}

/// Variant of [`continuous_slider`] accepting an explicit fixed value-slot width
/// and optional bold styling (with `−`/`+` step buttons).
#[allow(clippy::too_many_arguments)]
pub fn continuous_slider_with_value_width<A>(
    ui: &mut Ui<'_, A>,
    value: i32,
    min: i32,
    max: i32,
    step: i32,
    value_text: &str,
    value_width: u16,
    value_bold: bool,
    dragging: bool,
    enabled: bool,
    on_change: impl Fn(i32) -> A,
) -> NodeId {
    continuous_slider_impl(
        ui,
        value,
        min,
        max,
        step,
        value_text,
        value_width,
        value_bold,
        true,
        dragging,
        enabled,
        on_change,
    )
}

/// Bare continuous slider without `−`/`+` step buttons (used by the Comic
/// reader chapter strip `‹ 上一话 · slider · 8 / 12 · 下一话 ›`, `S-*-C1-Menu`).
#[allow(clippy::too_many_arguments)]
pub fn continuous_slider_bare<A>(
    ui: &mut Ui<'_, A>,
    value: i32,
    min: i32,
    max: i32,
    step: i32,
    value_text: &str,
    value_width: u16,
    value_bold: bool,
    dragging: bool,
    enabled: bool,
    on_change: impl Fn(i32) -> A,
) -> NodeId {
    continuous_slider_impl(
        ui,
        value,
        min,
        max,
        step,
        value_text,
        value_width,
        value_bold,
        false,
        dragging,
        enabled,
        on_change,
    )
}

#[allow(clippy::too_many_arguments)]
fn continuous_slider_impl<A>(
    ui: &mut Ui<'_, A>,
    value: i32,
    min: i32,
    max: i32,
    step: i32,
    value_text: &str,
    value_width: u16,
    value_bold: bool,
    show_step_buttons: bool,
    dragging: bool,
    enabled: bool,
    on_change: impl Fn(i32) -> A,
) -> NodeId {
    let t = *ui.theme();
    let step = step.max(1);
    let clamped = value.clamp(min, max);
    let span = (max - min).max(1);
    let ratio = ((clamped - min) as f32 / span as f32).clamp(0.0, 1.0);

    let dec_val = (clamped - step).max(min);
    let inc_val = (clamped + step).min(max);
    let can_dec = enabled && clamped > min;
    let can_inc = enabled && clamped < max;

    let thumb_d = t.slider_thumb_diameter;
    let thumb_r = thumb_d / 2;
    let track_slots = 12usize;
    let filled_slots = ((ratio * (track_slots as f32)).round() as usize).min(track_slots);

    ui.hstack(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.touch))
            .with_align(Align::Center)
            .with_gap(t.gap_sm),
        |ui| {
            if show_step_buttons {
                slider_step_button(ui, false, can_dec, can_dec.then(|| on_change(dec_val)));
            }

            // Interactive track composed of quantized tap targets + visual rule + round thumb.
            ui.zstack(
                LayoutStyle::default()
                    .with_width(Size::Flex(1))
                    .with_height(Size::Fixed(t.touch)),
                |ui| {
                    // Underlying 2px rule + 4px filled bar + round thumb positioned via flex.
                    ui.hstack(
                        LayoutStyle::fill().with_align(Align::Center),
                        |ui| {
                            let left_flex = filled_slots as u16;
                            let right_flex = (track_slots.saturating_sub(filled_slots)) as u16;
                            if left_flex > 0 {
                                ui.panel(
                                    LayoutStyle::default()
                                        .with_width(Size::Flex(left_flex))
                                        .with_height(Size::Fixed(4)),
                                    BoxStyle::solid(if enabled {
                                        t.palette.ink
                                    } else {
                                        t.palette.line
                                    }),
                                    |_| {},
                                );
                            }
                            let thumb_bg = if !enabled {
                                t.palette.paper
                            } else if dragging {
                                t.palette.ink
                            } else {
                                t.palette.paper
                            };
                            let thumb_border = if enabled {
                                t.palette.ink
                            } else {
                                t.palette.line
                            };
                            ui.panel(
                                LayoutStyle::fixed(thumb_d, thumb_d),
                                BoxStyle::bordered(Some(thumb_bg), thumb_border, t.control_border)
                                    .with_radius(thumb_r),
                                |_| {},
                            );
                            if right_flex > 0 {
                                ui.panel(
                                    LayoutStyle::default()
                                        .with_width(Size::Flex(right_flex))
                                        .with_height(Size::Fixed(2)),
                                    BoxStyle::solid(t.palette.muted),
                                    |_| {},
                                );
                            }
                        },
                    );

                    // Transparent tap targets across the track for direct jump.
                    if enabled {
                        ui.hstack(LayoutStyle::fill(), |ui| {
                            let buckets = if t.scribe { 9usize } else { 7usize };
                            for i in 0..buckets {
                                let raw = min
                                    + (((i as i64) * (span as i64) + ((buckets - 1) as i64) / 2)
                                        / ((buckets - 1).max(1) as i64))
                                        as i32;
                                let snapped = (min + ((raw - min + step / 2) / step) * step)
                                    .clamp(min, max);
                                let hit = ui.panel(
                                    LayoutStyle::default()
                                        .with_width(Size::Flex(1))
                                        .with_height(Size::Flex(1)),
                                    BoxStyle::default(),
                                    |_| {},
                                );
                                ui.on_touch(hit, on_change(snapped), PressStyle::None);
                            }
                        });
                    }
                },
            );

            if show_step_buttons {
                slider_step_button(ui, true, can_inc, can_inc.then(|| on_change(inc_val)));
            }

            ui.panel(
                LayoutStyle::fixed(value_width, t.touch)
                    .with_align(Align::End)
                    .with_justify(Justify::Center),
                BoxStyle::default(),
                |ui| {
                    ui.text(
                        value_text,
                        TextStyle::new(
                            t.caption_size,
                            if enabled {
                                t.palette.ink
                            } else {
                                t.palette.disabled
                            },
                        )
                        .with_bold(value_bold)
                        .with_align(TextAlign::Right)
                        .with_max_lines(1),
                    );
                },
            );
        },
    )
}

/// A7 · 24-cell discrete slider (`0..=24`, step `1`) for frontlight brightness
/// and warmth in the reader Display panel (`gap = 4 / 3`).
pub fn cell_slider<A>(
    ui: &mut Ui<'_, A>,
    level: u8,
    enabled: bool,
    on_change: impl Fn(u8) -> A,
) -> NodeId {
    let gap = ui.theme().cell_slider_gap;
    cell_slider_with_gap(ui, level, enabled, gap, on_change)
}

/// A7 · 24-cell discrete slider with explicit inter-cell gap (e.g. `3px` in
/// Settings so KS1 slider cells widen to align with the page margin).
pub fn cell_slider_with_gap<A>(
    ui: &mut Ui<'_, A>,
    level: u8,
    enabled: bool,
    cell_gap: u16,
    on_change: impl Fn(u8) -> A,
) -> NodeId {
    let t = *ui.theme();
    let count = t.cell_slider_count.max(1);
    let clamped = level.min(count);
    let can_dec = enabled && clamped > 0;
    let can_inc = enabled && clamped < count;
    let value_str = clamped.to_string();

    ui.hstack(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.touch))
            .with_align(Align::Center)
            .with_gap(4),
        |ui| {
            slider_step_button(
                ui,
                false,
                can_dec,
                can_dec.then(|| on_change(clamped - 1)),
            );

            ui.hstack(
                LayoutStyle::default()
                    .with_width(Size::Flex(1))
                    .with_height(Size::Fixed(t.touch))
                    .with_align(Align::Center)
                    .with_gap(cell_gap),
                |ui| {
                    for cell_idx in 1..=count {
                        let lit = cell_idx <= clamped;
                        let (bg, border) = if !enabled {
                            (t.palette.paper, t.palette.line)
                        } else if lit {
                            (t.palette.ink, t.palette.ink)
                        } else {
                            (t.palette.paper, t.palette.ink)
                        };
                        let slot = ui.panel(
                            LayoutStyle::default()
                                .with_width(Size::Flex(1))
                                .with_height(Size::Fixed(t.touch))
                                .with_align(Align::Center)
                                .with_justify(Justify::Center),
                            BoxStyle::default(),
                            |ui| {
                                ui.panel(
                                    LayoutStyle::default()
                                        .with_width(Size::Flex(1))
                                        .with_height(Size::Fixed(t.cell_slider_height)),
                                    BoxStyle::bordered(Some(bg), border, t.rule_width)
                                        .with_surface_class(SurfaceClass::Binary),
                                    |_| {},
                                );
                            },
                        );
                        if enabled {
                            ui.on_touch(slot, on_change(cell_idx), PressStyle::None);
                        }
                    }
                },
            );

            slider_step_button(
                ui,
                true,
                can_inc,
                can_inc.then(|| on_change(clamped + 1)),
            );

            ui.panel(
                LayoutStyle::fixed(t.slider_value_width, t.touch)
                    .with_align(Align::End)
                    .with_justify(Justify::Center),
                BoxStyle::default(),
                |ui| {
                    ui.text(
                        &value_str,
                        TextStyle::new(
                            t.caption_size,
                            if enabled {
                                t.palette.ink
                            } else {
                                t.palette.disabled
                            },
                        )
                        .with_bold(true)
                        .with_align(TextAlign::Right)
                        .with_max_lines(1),
                    );
                },
            );
        },
    )
}

/// A9 · Compact download progress bar (`8px` track, `1px line` frame, `pale`
/// unfilled track, `ink` fill) with right-aligned status label. Used strictly
/// inside download queues (never as a standalone reading-progress row).
pub fn download_progress_bar<A>(ui: &mut Ui<'_, A>, ratio: f32, label: &str) -> NodeId {
    let t = *ui.theme();
    ui.hstack(
        LayoutStyle::fill_width()
            .with_align(Align::Center)
            .with_gap(t.gap_sm),
        |ui| {
            ui.progress_bar(
                ratio.clamp(0.0, 1.0),
                LayoutStyle::default()
                    .with_width(Size::Flex(1))
                    .with_height(Size::Fixed(8)),
                t.palette.ink,
                t.palette.pale,
                Some(t.palette.line),
            );
            ui.text(
                label,
                TextStyle::new(t.meta_size, t.palette.secondary)
                    .with_align(TextAlign::Right)
                    .with_max_lines(1),
            );
        },
    )
}

/// Borderless geometric vector `−` / `+` step button (drawn with crisp `2px`
/// solid bars so it never depends on font coverage of `U+2212`).
pub fn vector_step_button<A>(
    ui: &mut Ui<'_, A>,
    is_plus: bool,
    enabled: bool,
    action: Option<A>,
) -> NodeId {
    slider_step_button(ui, is_plus, enabled, action)
}

fn slider_step_button<A>(
    ui: &mut Ui<'_, A>,
    is_plus: bool,
    enabled: bool,
    action: Option<A>,
) -> NodeId {
    let t = *ui.theme();
    let fg = if enabled {
        t.palette.ink
    } else {
        t.palette.disabled
    };
    let bar_len = if t.scribe { 16 } else { 14 };
    let bar_thick = 2u16;
    let btn = ui.panel(
        LayoutStyle::fixed(t.touch, t.touch)
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::solid(t.palette.paper).with_surface_class(SurfaceClass::Binary),
        |ui| {
            ui.zstack(
                LayoutStyle::fixed(bar_len, bar_len)
                    .with_align(Align::Center)
                    .with_justify(Justify::Center),
                |ui| {
                    ui.vstack(
                        LayoutStyle::fill()
                            .with_align(Align::Center)
                            .with_justify(Justify::Center),
                        |ui| {
                            ui.panel(
                                LayoutStyle::fixed(bar_len, bar_thick),
                                BoxStyle::solid(fg),
                                |_| {},
                            );
                        },
                    );
                    if is_plus {
                        ui.hstack(
                            LayoutStyle::fill()
                                .with_align(Align::Center)
                                .with_justify(Justify::Center),
                            |ui| {
                                ui.panel(
                                    LayoutStyle::fixed(bar_thick, bar_len),
                                    BoxStyle::solid(fg),
                                    |_| {},
                                );
                            },
                        );
                    }
                },
            );
        },
    );
    if enabled
        && let Some(act) = action
    {
        ui.on_touch(btn, act, PressStyle::InvertBinary);
    }
    btn
}
