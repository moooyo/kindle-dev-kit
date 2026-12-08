//! Standard `@kindle-ui`-aligned monochrome E-ink widgets built on [`Ui`],
//! including `touch_keyboard` wired directly to [`kindle_ime::ImeController`].

use kindle_ime::{Dictionary, ImeController, InputIntent, InputLanguage};

use crate::arena::{NodeId, Ui};
use crate::icons::IconId;
use crate::types::{
    Align, BoxStyle, Edges, Gray, GrayImageRef, ImageFit, Justify, LayoutStyle, PressStyle, Size,
    SurfaceClass, TextAlign, TextStyle,
};

/// Top page navigation header with optional left and right icon actions.
pub fn page_header<A>(
    ui: &mut Ui<'_, A>,
    title: &str,
    left_action: Option<(IconId, A)>,
    right_action: Option<(IconId, A)>,
) -> NodeId {
    let t = *ui.theme();
    ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.header_height))
            .with_padding(Edges::vh(0, t.margin)),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.line, t.rule_width),
        |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_gap(t.gap_md),
                |ui| {
                    if let Some((icon, action)) = left_action {
                        icon_button(ui, icon, false, action);
                    }
                    ui.text_with_layout(
                        title,
                        TextStyle::new(t.title_size, t.palette.ink)
                            .with_bold(true)
                            .with_max_lines(1),
                        LayoutStyle::fill_width(),
                    );
                    if let Some((icon, action)) = right_action {
                        icon_button(ui, icon, false, action);
                    }
                },
            );
        },
    )
}

/// Bottom pagination bar with Previous / Page Indicator / Next controls.
pub fn page_bar<A>(
    ui: &mut Ui<'_, A>,
    current_page: usize,
    total_pages: usize,
    on_prev: Option<A>,
    on_next: Option<A>,
) -> NodeId {
    let t = *ui.theme();
    let total = total_pages.max(1);
    let page = current_page.clamp(1, total);
    let label = format!("{page} / {total}");

    ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.page_bar_height))
            .with_padding(Edges::vh(0, t.margin)),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.line, t.rule_width),
        |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween),
                |ui| {
                    action_button(ui, "Prev", Some(IconId::Prev), false, on_prev.is_some(), on_prev);
                    ui.text(
                        &label,
                        TextStyle::new(t.body_size, t.palette.secondary)
                            .with_align(TextAlign::Center),
                    );
                    action_button(ui, "Next", Some(IconId::Next), false, on_next.is_some(), on_next);
                },
            );
        },
    )
}

/// Shelf book/manga cover card with cover artwork (or dashed placeholder),
/// title, optional subtitle, and optional progress meta line.
pub fn cover_card<A>(
    ui: &mut Ui<'_, A>,
    title: &str,
    subtitle: Option<&str>,
    cover: Option<GrayImageRef>,
    progress_text: Option<&str>,
    on_tap: A,
) -> NodeId {
    let t = *ui.theme();
    let cover_h = if t.scribe { 240 } else { 176 };
    let card = ui.panel(
        LayoutStyle::fill_width()
            .with_padding(Edges::all(t.gap_sm))
            .with_gap(t.gap_sm)
            .with_align(Align::Stretch),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.weak_line, t.rule_width),
        |ui| {
            if let Some(img) = cover {
                ui.panel(
                    LayoutStyle::fill_width().with_height(Size::Fixed(cover_h)),
                    BoxStyle::bordered(Some(t.palette.pale), t.palette.line, t.rule_width),
                    |ui| {
                        ui.image(img, ImageFit::Cover, LayoutStyle::fill());
                    },
                );
            } else {
                ui.panel(
                    LayoutStyle::fill_width()
                        .with_height(Size::Fixed(cover_h))
                        .with_align(Align::Center)
                        .with_justify(Justify::Center),
                    BoxStyle::dashed(Some(t.palette.pale), t.palette.line, t.control_border),
                    |ui| {
                        ui.icon(IconId::Book, t.icon_size + 8, t.palette.muted, false);
                    },
                );
            }

            ui.text_with_layout(
                title,
                TextStyle::new(t.body_size, t.palette.ink)
                    .with_bold(true)
                    .with_max_lines(2),
                LayoutStyle::fill_width(),
            );
            if let Some(sub) = subtitle {
                ui.text_with_layout(
                    sub,
                    TextStyle::new(t.caption_size, t.palette.secondary).with_max_lines(1),
                    LayoutStyle::fill_width(),
                );
            }
            if let Some(prog) = progress_text {
                ui.text_with_layout(
                    prog,
                    TextStyle::new(t.meta_size, t.palette.muted).with_max_lines(1),
                    LayoutStyle::fill_width(),
                );
            }
        },
    );
    ui.on_touch(card, on_tap, PressStyle::InvertBinary);
    card
}

/// Tactile E-ink button obeying `theme.touch` height and `PressStyle::InvertBinary`.
pub fn action_button<A>(
    ui: &mut Ui<'_, A>,
    label: &str,
    icon: Option<IconId>,
    primary: bool,
    enabled: bool,
    on_tap: Option<A>,
) -> NodeId {
    let t = *ui.theme();
    let (bg, fg, border) = if !enabled {
        (t.palette.pale, t.palette.disabled, t.palette.weak_line)
    } else if primary {
        (Gray::BLACK, Gray::WHITE, Gray::BLACK)
    } else {
        (t.palette.paper, t.palette.ink, t.palette.ink)
    };

    let btn = ui.panel(
        LayoutStyle::default()
            .with_height(Size::Fixed(t.touch))
            .with_padding(Edges::vh(0, t.gap_md))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::bordered(Some(bg), border, t.control_border).with_radius(t.control_radius),
        |ui| {
            ui.hstack(
                LayoutStyle::default()
                    .with_align(Align::Center)
                    .with_justify(Justify::Center)
                    .with_gap(t.gap_sm),
                |ui| {
                    if let Some(ic) = icon {
                        ui.icon(ic, t.icon_size, fg, primary);
                    }
                    if !label.is_empty() {
                        ui.text(
                            label,
                            TextStyle::new(t.body_size, fg)
                                .with_bold(primary)
                                .with_align(TextAlign::Center),
                        );
                    }
                },
            );
        },
    );

    if enabled && let Some(action) = on_tap {
        ui.on_touch(btn, action, PressStyle::InvertBinary);
    }
    btn
}

/// Square icon-only touch button enforcing `theme.touch x theme.touch`.
pub fn icon_button<A>(ui: &mut Ui<'_, A>, icon: IconId, active: bool, on_tap: A) -> NodeId {
    let t = *ui.theme();
    let btn = ui.panel(
        LayoutStyle::fixed(t.touch, t.touch)
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            ui.icon(icon, t.icon_size, t.palette.ink, active);
        },
    );
    ui.on_touch(btn, on_tap, PressStyle::InvertBinary);
    btn
}

/// Horizontal segmented selector with high-contrast inverted active segment.
pub fn segmented_control<A: Clone>(
    ui: &mut Ui<'_, A>,
    items: &[(&str, A)],
    selected_idx: usize,
) -> NodeId {
    let t = *ui.theme();
    ui.panel(
        LayoutStyle::fill_width().with_height(Size::Fixed(t.touch)),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.control_border),
        |ui| {
            ui.hstack(LayoutStyle::fill(), |ui| {
                for (idx, (label, action)) in items.iter().enumerate() {
                    let selected = idx == selected_idx;
                    let (bg, fg) = if selected {
                        (Gray::BLACK, Gray::WHITE)
                    } else {
                        (t.palette.paper, t.palette.ink)
                    };
                    let seg = ui.panel(
                        LayoutStyle::fill()
                            .with_align(Align::Center)
                            .with_justify(Justify::Center),
                        BoxStyle::bordered(Some(bg), t.palette.line, t.rule_width),
                        |ui| {
                            ui.text(
                                label,
                                TextStyle::new(t.caption_size, fg)
                                    .with_bold(selected)
                                    .with_align(TextAlign::Center),
                            );
                        },
                    );
                    ui.on_touch(seg, action.clone(), PressStyle::InvertBinary);
                }
            });
        },
    )
}

/// Settings list row with monochrome toggle switch indicator.
pub fn toggle_row<A>(
    ui: &mut Ui<'_, A>,
    label: &str,
    description: Option<&str>,
    checked: bool,
    on_toggle: A,
) -> NodeId {
    let t = *ui.theme();
    let row_h = if description.is_some() {
        t.row_height + 20
    } else {
        t.row_height
    };
    let row = ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(row_h))
            .with_padding(Edges::vh(t.gap_sm, t.margin)),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.weak_line, t.rule_width),
        |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween)
                    .with_gap(t.gap_md),
                |ui| {
                    ui.vstack(
                        LayoutStyle::fill_width().with_gap(2),
                        |ui| {
                            ui.text(label, TextStyle::new(t.body_size, t.palette.ink));
                            if let Some(desc) = description {
                                ui.text(desc, TextStyle::new(t.meta_size, t.palette.muted));
                            }
                        },
                    );
                    let pill_w = if t.scribe { 68 } else { 58 };
                    let pill_h = if t.scribe { 34 } else { 30 };
                    let (bg, fg, tag) = if checked {
                        (Gray::BLACK, Gray::WHITE, "ON")
                    } else {
                        (t.palette.paper, t.palette.ink, "OFF")
                    };
                    ui.panel(
                        LayoutStyle::fixed(pill_w, pill_h)
                            .with_align(Align::Center)
                            .with_justify(Justify::Center),
                        BoxStyle::bordered(Some(bg), t.palette.ink, t.control_border),
                        |ui| {
                            ui.text(
                                tag,
                                TextStyle::new(t.meta_size, fg)
                                    .with_bold(true)
                                    .with_align(TextAlign::Center),
                            );
                        },
                    );
                },
            );
        },
    );
    ui.on_touch(row, on_toggle, PressStyle::InvertBinary);
    row
}

/// Overlay reader header bar placed at the top of the reader viewport.
pub fn reader_header<A>(
    ui: &mut Ui<'_, A>,
    title: &str,
    subtitle: Option<&str>,
    on_back: A,
    bookmark: Option<(bool, A)>,
    on_more: Option<A>,
) -> NodeId {
    let t = *ui.theme();
    ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.header_height))
            .with_padding(Edges::vh(0, t.gap_md)),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.control_border),
        |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_gap(t.gap_sm),
                |ui| {
                    icon_button(ui, IconId::Back, false, on_back);
                    ui.vstack(
                        LayoutStyle::fill_width().with_justify(Justify::Center),
                        |ui| {
                            ui.text(
                                title,
                                TextStyle::new(t.heading_size, t.palette.ink)
                                    .with_bold(true)
                                    .with_max_lines(1),
                            );
                            if let Some(sub) = subtitle {
                                ui.text(
                                    sub,
                                    TextStyle::new(t.meta_size, t.palette.muted).with_max_lines(1),
                                );
                            }
                        },
                    );
                    if let Some((bookmarked, act)) = bookmark {
                        icon_button(ui, IconId::Bookmark, bookmarked, act);
                    }
                    if let Some(more_act) = on_more {
                        icon_button(ui, IconId::More, false, more_act);
                    }
                },
            );
        },
    )
}

/// Overlay reader bottom toolbar with progress strip and icon action buttons.
pub fn reader_toolbar<A: Clone>(
    ui: &mut Ui<'_, A>,
    items: &[(IconId, &str, bool, A)],
    progress_ratio: f32,
    page_label: &str,
) -> NodeId {
    let t = *ui.theme();
    let total_h = t.toolbar_height + 34;
    ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(total_h))
            .with_padding(Edges::vh(t.gap_sm, t.margin))
            .with_gap(t.gap_sm),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.control_border),
        |ui| {
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_height(Size::Fixed(22))
                    .with_align(Align::Center)
                    .with_gap(t.gap_md),
                |ui| {
                    ui.progress_bar(
                        progress_ratio,
                        LayoutStyle::fill_width().with_height(Size::Fixed(8)),
                        t.palette.ink,
                        t.palette.pale,
                        Some(t.palette.line),
                    );
                    ui.text(page_label, TextStyle::new(t.meta_size, t.palette.secondary));
                },
            );
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_height(Size::Fixed(t.touch))
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween),
                |ui| {
                    for (icon, label, active, action) in items {
                        let cell = ui.panel(
                            LayoutStyle::default()
                                .with_width(Size::Min(t.touch))
                                .with_height(Size::Fixed(t.touch))
                                .with_padding(Edges::vh(2, t.gap_sm))
                                .with_align(Align::Center)
                                .with_justify(Justify::Center),
                            BoxStyle::solid(t.palette.paper),
                            |ui| {
                                ui.vstack(
                                    LayoutStyle::default()
                                        .with_align(Align::Center)
                                        .with_justify(Justify::Center)
                                        .with_gap(2),
                                    |ui| {
                                        ui.icon(*icon, t.icon_size, t.palette.ink, *active);
                                        if !label.is_empty() {
                                            ui.text(
                                                label,
                                                TextStyle::new(t.meta_size, t.palette.secondary)
                                                    .with_align(TextAlign::Center),
                                            );
                                        }
                                    },
                                );
                            },
                        );
                        ui.on_touch(cell, action.clone(), PressStyle::InvertBinary);
                    }
                },
            );
        },
    )
}

/// Sharp high-contrast modal dialog (zero blur/shadow) centered in parent.
pub fn modal_dialog<A>(
    ui: &mut Ui<'_, A>,
    title: &str,
    message: &str,
    confirm: (&str, A),
    cancel: Option<(&str, A)>,
) -> NodeId {
    let t = *ui.theme();
    let dialog_w = if t.scribe { 560 } else { 460 };
    ui.panel(
        LayoutStyle::default()
            .with_width(Size::Fixed(dialog_w))
            .with_padding(Edges::all(t.gap_md * 2))
            .with_gap(t.gap_md),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.popup_border),
        |ui| {
            ui.text_with_layout(
                title,
                TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
                LayoutStyle::fill_width(),
            );
            ui.text_with_layout(
                message,
                TextStyle::new(t.body_size, t.palette.secondary).with_max_lines(6),
                LayoutStyle::fill_width(),
            );
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_justify(Justify::End)
                    .with_gap(t.gap_md),
                |ui| {
                    if let Some((cancel_label, cancel_action)) = cancel {
                        action_button(ui, cancel_label, None, false, true, Some(cancel_action));
                    }
                    action_button(ui, confirm.0, None, true, true, Some(confirm.1));
                },
            );
        },
    )
}

/// High-contrast inverted E-ink toast banner.
pub fn toast<A>(ui: &mut Ui<'_, A>, message: &str) -> NodeId {
    let t = *ui.theme();
    ui.panel(
        LayoutStyle::default()
            .with_padding(Edges::vh(t.gap_sm, t.gap_md * 2))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::solid(Gray::BLACK).with_surface_class(SurfaceClass::UiGray),
        |ui| {
            ui.text(
                message,
                TextStyle::new(t.caption_size, Gray::WHITE).with_align(TextAlign::Center),
            );
        },
    )
}

/// Full-screen sleep / cover presentation screen.
pub fn sleep_screen<A>(
    ui: &mut Ui<'_, A>,
    title: &str,
    subtitle: Option<&str>,
    cover: Option<GrayImageRef>,
) -> NodeId {
    let t = *ui.theme();
    ui.panel(
        LayoutStyle::fill()
            .with_padding(Edges::all(t.margin))
            .with_align(Align::Center)
            .with_justify(Justify::Center)
            .with_gap(t.gap_md),
        BoxStyle::solid(Gray::WHITE),
        |ui| {
            if let Some(img) = cover {
                ui.image(img, ImageFit::Contain, LayoutStyle::fill());
            } else {
                ui.icon(IconId::Power, 64, t.palette.ink, false);
            }
            ui.text(
                title,
                TextStyle::new(t.title_size, t.palette.ink)
                    .with_bold(true)
                    .with_align(TextAlign::Center),
            );
            if let Some(sub) = subtitle {
                ui.text(
                    sub,
                    TextStyle::new(t.body_size, t.palette.secondary)
                        .with_align(TextAlign::Center),
                );
            }
        },
    )
}

/// Semantic actions emitted by [`touch_keyboard`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyboardAction {
    Char(char),
    PickCandidate(String),
    PageStep(i32),
    SwitchMode(&'static str),
    Shift,
    Backspace,
    Space,
    Submit,
    Close,
}

/// Outcome returned by [`apply_keyboard_action`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyboardOutcome<T> {
    Changed,
    Submitted(T, String),
    Closed,
    Rejected,
    Ignored,
}

/// Apply a [`KeyboardAction`] directly to a [`kindle_ime::ImeController`].
pub fn apply_keyboard_action<T>(
    ime: &mut ImeController<T>,
    dict: &Dictionary,
    action: &KeyboardAction,
) -> KeyboardOutcome<T> {
    match action {
        KeyboardAction::Char(ch) => {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            match ime.press_key(s, dict) {
                InputIntent::Changed => KeyboardOutcome::Changed,
                InputIntent::Submit => match ime.submit_text(dict) {
                    Some((target, text)) => KeyboardOutcome::Submitted(target, text),
                    None => KeyboardOutcome::Ignored,
                },
                InputIntent::Rejected => KeyboardOutcome::Rejected,
                InputIntent::None => KeyboardOutcome::Ignored,
            }
        }
        KeyboardAction::PickCandidate(cand) => {
            if ime.pick_candidate(cand, dict) {
                KeyboardOutcome::Changed
            } else {
                KeyboardOutcome::Ignored
            }
        }
        KeyboardAction::PageStep(delta) => {
            ime.page_step(*delta, dict);
            KeyboardOutcome::Changed
        }
        KeyboardAction::SwitchMode(mode) => {
            if ime.switch_mode(mode, dict) {
                KeyboardOutcome::Changed
            } else {
                KeyboardOutcome::Rejected
            }
        }
        KeyboardAction::Shift => match ime.press_key("shift", dict) {
            InputIntent::Changed => KeyboardOutcome::Changed,
            _ => KeyboardOutcome::Ignored,
        },
        KeyboardAction::Backspace => match ime.backspace(dict) {
            InputIntent::Changed => KeyboardOutcome::Changed,
            InputIntent::Rejected => KeyboardOutcome::Rejected,
            _ => KeyboardOutcome::Ignored,
        },
        KeyboardAction::Space => match ime.space(dict) {
            InputIntent::Changed => KeyboardOutcome::Changed,
            InputIntent::Rejected => KeyboardOutcome::Rejected,
            _ => KeyboardOutcome::Ignored,
        },
        KeyboardAction::Submit => match ime.submit_text(dict) {
            Some((target, text)) => KeyboardOutcome::Submitted(target, text),
            None => KeyboardOutcome::Ignored,
        },
        KeyboardAction::Close => {
            ime.close();
            KeyboardOutcome::Closed
        }
    }
}

/// Offline Pinyin / English / Numeric soft keyboard wired directly to
/// [`kindle_ime::ImeController`].
pub fn touch_keyboard<T, A>(
    ui: &mut Ui<'_, A>,
    ime: &ImeController<T>,
    dict: &Dictionary,
    map_action: impl Fn(KeyboardAction) -> A,
) -> NodeId {
    let t = *ui.theme();
    let candidates = ime.candidates(dict);
    let (page, total_pages) = ime.pagination(dict);
    let key_h = t.touch;
    let strip_h = t.touch;
    let total_h = t.keyboard_height.max(strip_h * 2 + key_h * 4 + t.gap_sm * 7);

    let input_preview = if ime.input.composition.is_empty() {
        ime.input.query.clone()
    } else {
        format!("{} [{}]", ime.input.query, ime.input.composition)
    };

    ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(total_h))
            .with_padding(Edges::all(t.gap_sm))
            .with_gap(t.gap_sm),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.popup_border),
        |ui| {
            // 1. Input preview & close bar.
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_height(Size::Fixed(strip_h))
                    .with_align(Align::Center)
                    .with_gap(t.gap_sm),
                |ui| {
                    ui.panel(
                        LayoutStyle::fill()
                            .with_padding(Edges::vh(0, t.gap_md))
                            .with_align(Align::Start)
                            .with_justify(Justify::Center),
                        BoxStyle::bordered(Some(t.palette.pale), t.palette.line, t.rule_width),
                        |ui| {
                            let shown = if input_preview.is_empty() {
                                ime.title.as_str()
                            } else {
                                input_preview.as_str()
                            };
                            let color = if input_preview.is_empty() {
                                t.palette.muted
                            } else {
                                t.palette.ink
                            };
                            ui.text(shown, TextStyle::new(t.body_size, color));
                        },
                    );
                    icon_button(ui, IconId::Close, false, map_action(KeyboardAction::Close));
                },
            );

            // 2. Pinyin candidate bar (visible with candidates + pagination).
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_height(Size::Fixed(strip_h))
                    .with_align(Align::Center)
                    .with_gap(t.gap_sm),
                |ui| {
                    if candidates.is_empty() {
                        ui.text_with_layout(
                            ime.mode_str(),
                            TextStyle::new(t.caption_size, t.palette.muted),
                            LayoutStyle::fill_width(),
                        );
                    } else {
                        for cand in candidates.iter().take(6) {
                            let pill = ui.panel(
                                LayoutStyle::default()
                                    .with_width(Size::Flex(1))
                                    .with_height(Size::Fixed(strip_h))
                                    .with_align(Align::Center)
                                    .with_justify(Justify::Center),
                                BoxStyle::bordered(
                                    Some(t.palette.paper),
                                    t.palette.line,
                                    t.rule_width,
                                ),
                                |ui| {
                                    ui.text(
                                        cand,
                                        TextStyle::new(t.body_size, t.palette.ink)
                                            .with_align(TextAlign::Center),
                                    );
                                },
                            );
                            ui.on_touch(
                                pill,
                                map_action(KeyboardAction::PickCandidate(cand.clone())),
                                PressStyle::InvertBinary,
                            );
                        }
                        if total_pages > 1 {
                            if page > 1 {
                                icon_button(
                                    ui,
                                    IconId::Prev,
                                    false,
                                    map_action(KeyboardAction::PageStep(-1)),
                                );
                            }
                            if page < total_pages {
                                icon_button(
                                    ui,
                                    IconId::Next,
                                    false,
                                    map_action(KeyboardAction::PageStep(1)),
                                );
                            }
                        }
                    }
                },
            );

            // 3. Key rows (QWERTY or Numeric).
            let (row1, row2, row3): (&[char], &[char], &[char]) = match ime.input.language {
                InputLanguage::Numeric => (
                    &['1', '2', '3', '4', '5', '6', '7', '8', '9', '0'],
                    &['-', '/', ':', ';', '(', ')', '@', '&', '"', '.'],
                    &['?', '!', ',', '\'', '_', '+', '='],
                ),
                InputLanguage::Chinese | InputLanguage::English => (
                    &['q', 'w', 'e', 'r', 't', 'y', 'u', 'i', 'o', 'p'],
                    &['a', 's', 'd', 'f', 'g', 'h', 'j', 'k', 'l'],
                    &['z', 'x', 'c', 'v', 'b', 'n', 'm'],
                ),
            };

            let caps = ime.input.caps && ime.input.language != InputLanguage::Numeric;

            key_row(ui, row1, caps, key_h, &map_action);
            key_row(ui, row2, caps, key_h, &map_action);

            // Row 3 with Shift + letters + Backspace.
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_height(Size::Fixed(key_h))
                    .with_gap(4),
                |ui| {
                    special_key(
                        ui,
                        None,
                        Some(IconId::Shift),
                        caps,
                        2,
                        key_h,
                        map_action(KeyboardAction::Shift),
                    );
                    for &ch in row3 {
                        char_key(ui, ch, caps, key_h, &map_action);
                    }
                    special_key(
                        ui,
                        None,
                        Some(IconId::Backspace),
                        false,
                        2,
                        key_h,
                        map_action(KeyboardAction::Backspace),
                    );
                },
            );

            // Row 4: Mode switches, Space, Submit.
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_height(Size::Fixed(key_h))
                    .with_gap(4),
                |ui| {
                    let (lang_label, lang_target) = match ime.input.language {
                        InputLanguage::Chinese => ("EN", "english"),
                        InputLanguage::English | InputLanguage::Numeric => ("中", "pinyin"),
                    };
                    special_key(
                        ui,
                        Some(lang_label),
                        None,
                        false,
                        2,
                        key_h,
                        map_action(KeyboardAction::SwitchMode(lang_target)),
                    );
                    let (num_label, num_target) = if ime.input.language == InputLanguage::Numeric {
                        ("ABC", "english")
                    } else {
                        ("123", "numbers")
                    };
                    special_key(
                        ui,
                        Some(num_label),
                        None,
                        false,
                        2,
                        key_h,
                        map_action(KeyboardAction::SwitchMode(num_target)),
                    );
                    special_key(
                        ui,
                        Some("Space"),
                        None,
                        false,
                        5,
                        key_h,
                        map_action(KeyboardAction::Space),
                    );
                    special_key(
                        ui,
                        Some("Done"),
                        None,
                        true,
                        3,
                        key_h,
                        map_action(KeyboardAction::Submit),
                    );
                },
            );
        },
    )
}

fn key_row<A>(
    ui: &mut Ui<'_, A>,
    chars: &[char],
    caps: bool,
    key_h: u16,
    map_action: &impl Fn(KeyboardAction) -> A,
) {
    ui.hstack(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(key_h))
            .with_gap(4),
        |ui| {
            for &ch in chars {
                char_key(ui, ch, caps, key_h, map_action);
            }
        },
    );
}

fn char_key<A>(
    ui: &mut Ui<'_, A>,
    ch: char,
    caps: bool,
    key_h: u16,
    map_action: &impl Fn(KeyboardAction) -> A,
) {
    let t = *ui.theme();
    let display_ch = if caps { ch.to_ascii_uppercase() } else { ch };
    let mut buf = [0u8; 4];
    let label = display_ch.encode_utf8(&mut buf);
    let key = ui.panel(
        LayoutStyle::default()
            .with_width(Size::Flex(1))
            .with_height(Size::Fixed(key_h))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.line, t.rule_width),
        |ui| {
            ui.text(
                label,
                TextStyle::new(t.body_size, t.palette.ink).with_align(TextAlign::Center),
            );
        },
    );
    ui.on_touch(key, map_action(KeyboardAction::Char(ch)), PressStyle::InvertBinary);
}

fn special_key<A>(
    ui: &mut Ui<'_, A>,
    label: Option<&str>,
    icon: Option<IconId>,
    inverted: bool,
    flex: u16,
    key_h: u16,
    action: A,
) {
    let t = *ui.theme();
    let (bg, fg) = if inverted {
        (Gray::BLACK, Gray::WHITE)
    } else {
        (t.palette.pale, t.palette.ink)
    };
    let key = ui.panel(
        LayoutStyle::default()
            .with_width(Size::Flex(flex))
            .with_height(Size::Fixed(key_h))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::bordered(Some(bg), t.palette.ink, t.rule_width),
        |ui| {
            if let Some(ic) = icon {
                ui.icon(ic, t.icon_size, fg, inverted);
            } else if let Some(lbl) = label {
                ui.text(
                    lbl,
                    TextStyle::new(t.caption_size, fg)
                        .with_bold(inverted)
                        .with_align(TextAlign::Center),
                );
            }
        },
    );
    ui.on_touch(key, action, PressStyle::InvertBinary);
}

#[cfg(test)]
mod tests {
    use kindle_hw::profile::DeviceProfile;

    use super::*;
    use crate::arena::FrameArena;
    use crate::font::FontRegistry;
    use crate::layout::compute_layout;
    use crate::theme::ThemeMetrics;

    const TEST_DICT_TSV: &str = "\
ni\t你\t1
hao\t好\t2
nihao\t你好\t1
shu\t书\t1
";

    #[test]
    fn touch_keyboard_integrates_with_kindle_ime_controller() {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        enum Target {
            Search,
        }

        let dict = Dictionary::from_tsv(TEST_DICT_TSV);
        let mut ime = ImeController::new();
        ime.open(Target::Search, "Search books", "", false);

        assert_eq!(
            apply_keyboard_action(&mut ime, &dict, &KeyboardAction::Char('n')),
            KeyboardOutcome::Changed
        );
        assert_eq!(
            apply_keyboard_action(&mut ime, &dict, &KeyboardAction::Char('i')),
            KeyboardOutcome::Changed
        );
        assert_eq!(ime.input.composition, "ni");
        assert!(ime.candidates(&dict).iter().any(|c| c == "你"));

        // Render keyboard into FrameArena and verify all hit boxes and candidate tap action.
        let theme = ThemeMetrics::for_profile(DeviceProfile::Scribe, false);
        let fonts = FontRegistry::new_fallback();
        let mut arena: FrameArena<KeyboardAction> = FrameArena::new();
        {
            let mut ui = arena.begin(&theme);
            ui.vstack(LayoutStyle::fill().with_justify(Justify::End), |ui| {
                touch_keyboard(ui, &ime, &dict, |act| act);
            });
        }
        compute_layout(&mut arena, 930, 1240, &theme, &fonts);

        // Find the candidate button for "你" and simulate tapping it.
        let pick_hb = arena
            .hit_boxes
            .iter()
            .find(|hb| hb.action == KeyboardAction::PickCandidate("你".to_string()))
            .expect("candidate hit box for '你'");
        assert!(pick_hb.touch_rect.w >= theme.touch as i32);
        assert!(pick_hb.touch_rect.h >= theme.touch as i32);

        let action = pick_hb.action.clone();
        assert_eq!(
            apply_keyboard_action(&mut ime, &dict, &action),
            KeyboardOutcome::Changed
        );
        assert_eq!(ime.input.query, "你");
        assert!(ime.input.composition.is_empty());

        assert_eq!(
            apply_keyboard_action(&mut ime, &dict, &KeyboardAction::Submit),
            KeyboardOutcome::Submitted(Target::Search, "你".to_string())
        );
        assert!(!ime.is_open());
    }
}
