//! Standard `@kindle-ui`-aligned monochrome E-ink widgets built on [`Ui`],
//! including `touch_keyboard` wired directly to [`kindle_ime::ImeController`].

use kindle_hw::frontlight::FRONTLIGHT_MAX_LEVEL;
use kindle_hw::refresh_policy::RefreshPreset;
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

/// High-contrast pure-binary accent pair (`(background, foreground)`) adapting to
/// light and dark E-ink surfaces while staying strictly `0x00`/`0xFF` for fast DU updates.
#[inline]
const fn binary_accent(t: &crate::theme::ThemeMetrics) -> (Gray, Gray) {
    if t.dark_surface {
        (Gray::WHITE, Gray::BLACK)
    } else {
        (Gray::BLACK, Gray::WHITE)
    }
}

/// Bottom pagination bar with localized Previous / Page Indicator / Next controls.
pub fn page_bar<A>(
    ui: &mut Ui<'_, A>,
    current_page: usize,
    total_pages: usize,
    on_prev: Option<A>,
    on_next: Option<A>,
) -> NodeId {
    page_bar_with_labels(ui, current_page, total_pages, "上一页", "下一页", on_prev, on_next)
}

/// Bottom pagination bar with explicit Previous / Next button labels.
pub fn page_bar_with_labels<A>(
    ui: &mut Ui<'_, A>,
    current_page: usize,
    total_pages: usize,
    prev_label: &str,
    next_label: &str,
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
                    action_button(ui, prev_label, Some(IconId::Prev), false, on_prev.is_some(), on_prev);
                    ui.text(
                        &label,
                        TextStyle::new(t.body_size, t.palette.secondary)
                            .with_align(TextAlign::Center),
                    );
                    action_button(ui, next_label, Some(IconId::Next), false, on_next.is_some(), on_next);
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
    let cover_h = if t.scribe { 240 } else { 148 };
    let card_gap = if t.scribe { t.gap_sm } else { 6 };
    let card = ui.panel(
        LayoutStyle::fill_width()
            .with_padding(Edges::all(card_gap))
            .with_gap(card_gap)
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
    let (accent_bg, accent_fg) = binary_accent(&t);
    let (bg, fg, border) = if !enabled {
        (t.palette.pale, t.palette.disabled, t.palette.weak_line)
    } else if primary {
        (accent_bg, accent_fg, accent_bg)
    } else {
        (t.palette.paper, t.palette.ink, t.palette.ink)
    };

    let btn = ui.panel(
        LayoutStyle::default()
            .with_width(Size::Min(t.touch))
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
                    let (accent_bg, accent_fg) = binary_accent(&t);
                    let (bg, fg) = if selected {
                        (accent_bg, accent_fg)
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
                    let (accent_bg, accent_fg) = binary_accent(&t);
                    let (bg, fg, tag) = if checked {
                        (accent_bg, accent_fg, "ON")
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
    let (accent_bg, accent_fg) = binary_accent(&t);
    ui.panel(
        LayoutStyle::default()
            .with_padding(Edges::vh(t.gap_sm, t.gap_md * 2))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::solid(accent_bg).with_surface_class(SurfaceClass::UiGray),
        |ui| {
            ui.text(
                message,
                TextStyle::new(t.caption_size, accent_fg).with_align(TextAlign::Center),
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
        BoxStyle::solid(t.palette.paper),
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
    let (accent_bg, accent_fg) = binary_accent(&t);
    let (bg, fg) = if inverted {
        (accent_bg, accent_fg)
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

/// Discrete stepped E-ink slider with `-`/`+` steppers and quantized tap-on-track
/// zones (`Binary + FastPress` feedback on every control).
#[allow(clippy::too_many_arguments)]
pub fn slider<A>(
    ui: &mut Ui<'_, A>,
    label: &str,
    value: i32,
    min: i32,
    max: i32,
    step: i32,
    value_text: Option<&str>,
    on_change: impl Fn(i32) -> A,
) -> NodeId {
    let t = *ui.theme();
    let lo = min.min(max);
    let hi = max.max(min);
    let step = step.max(1);
    let cur = value.clamp(lo, hi);
    let fallback_text = cur.to_string();
    let display_val = value_text.unwrap_or(&fallback_text);

    // Build up to 8 evenly spaced discrete tap stops along the track so every
    // segment stays crisp and easy to tap on both KSC and KPW6.
    let span = (hi - lo).max(0);
    let total_steps = if span == 0 { 1 } else { (span / step).max(1) };
    let max_buckets = if t.scribe { 9 } else { 5 };
    let bucket_count = (total_steps as usize + 1).clamp(2, max_buckets);

    ui.vstack(
        LayoutStyle::fill_width().with_gap(t.gap_sm),
        |ui| {
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween),
                |ui| {
                    ui.text(label, TextStyle::new(t.body_size, t.palette.ink));
                    ui.text(
                        display_val,
                        TextStyle::new(t.caption_size, t.palette.secondary)
                            .with_bold(true)
                            .with_align(TextAlign::Right),
                    );
                },
            );

            ui.hstack(
                LayoutStyle::fill_width()
                    .with_height(Size::Fixed(t.touch))
                    .with_align(Align::Center)
                    .with_gap(t.gap_sm),
                |ui| {
                    let dec_enabled = cur > lo;
                    let dec_val = (cur - step).max(lo);
                    stepper_button(
                        ui,
                        "-",
                        dec_enabled,
                        dec_enabled.then(|| on_change(dec_val)),
                    );

                    // Tap-on-track segmented bar.
                    ui.panel(
                        LayoutStyle::fill()
                            .with_height(Size::Fixed(t.touch))
                            .with_padding(Edges::vh(t.gap_sm, 4)),
                        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.control_border),
                        |ui| {
                            ui.hstack(
                                LayoutStyle::fill()
                                    .with_align(Align::Stretch)
                                    .with_gap(3),
                                |ui| {
                                    for idx in 0..bucket_count {
                                        let target = if span == 0 {
                                            lo
                                        } else {
                                            let raw = lo
                                                + ((i64::from(span) * (idx as i64))
                                                    / ((bucket_count - 1) as i64))
                                                    as i32;
                                            let snapped = lo + ((raw - lo + step / 2) / step) * step;
                                            snapped.clamp(lo, hi)
                                        };
                                        let filled = if span == 0 {
                                            true
                                        } else if cur == lo {
                                            idx == 0 && lo > 0
                                        } else {
                                            target <= cur
                                        };
                                        let is_thumb = (target - cur).abs() < step
                                            || (idx == bucket_count - 1 && cur == hi);
                                        let (accent_bg, _) = binary_accent(&t);
                                        let seg_bg = if filled || is_thumb {
                                            accent_bg
                                        } else {
                                            t.palette.pale
                                        };
                                        let seg = ui.panel(
                                            LayoutStyle::fill(),
                                            BoxStyle::bordered(
                                                Some(seg_bg),
                                                if is_thumb {
                                                    accent_bg
                                                } else {
                                                    t.palette.line
                                                },
                                                t.rule_width,
                                            ),
                                            |_| {},
                                        );
                                        ui.on_touch(seg, on_change(target), PressStyle::InvertBinary);
                                    }
                                },
                            );
                        },
                    );

                    let inc_enabled = cur < hi;
                    let inc_val = (cur + step).min(hi);
                    stepper_button(
                        ui,
                        "+",
                        inc_enabled,
                        inc_enabled.then(|| on_change(inc_val)),
                    );
                },
            );
        },
    )
}

fn stepper_button<A>(ui: &mut Ui<'_, A>, glyph: &str, enabled: bool, on_tap: Option<A>) -> NodeId {
    let t = *ui.theme();
    let (bg, fg, border) = if enabled {
        (t.palette.paper, t.palette.ink, t.palette.ink)
    } else {
        (t.palette.pale, t.palette.disabled, t.palette.weak_line)
    };
    let btn = ui.panel(
        LayoutStyle::fixed(t.touch, t.touch)
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::bordered(Some(bg), border, t.control_border),
        |ui| {
            ui.text(
                glyph,
                TextStyle::new(t.heading_size, fg)
                    .with_bold(true)
                    .with_align(TextAlign::Center),
            );
        },
    );
    if enabled && let Some(action) = on_tap {
        ui.on_touch(btn, action, PressStyle::InvertBinary);
    }
    btn
}

/// 3-to-4 tab bottom navigation bar with icons, active indicator rule, and
/// `FastPress` binary feedback.
pub fn bottom_nav<A: Clone>(
    ui: &mut Ui<'_, A>,
    items: &[(IconId, &str, A)],
    active_idx: usize,
) -> NodeId {
    let t = *ui.theme();
    let nav_h = t.bottom_nav_height.max(t.touch);
    ui.panel(
        LayoutStyle::fill_width().with_height(Size::Fixed(nav_h)),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.rule_width),
        |ui| {
            ui.hstack(LayoutStyle::fill().with_align(Align::Stretch), |ui| {
                for (idx, (icon, label, action)) in items.iter().enumerate() {
                    let active = idx == active_idx;
                    let cell = ui.panel(
                        LayoutStyle::fill().with_align(Align::Stretch),
                        BoxStyle::solid(t.palette.paper),
                        |ui| {
                            // Top active indicator rule.
                            ui.panel(
                                LayoutStyle::fill_width().with_height(Size::Fixed(if active {
                                    4
                                } else {
                                    1
                                })),
                                BoxStyle::solid(if active {
                                    binary_accent(&t).0
                                } else {
                                    t.palette.weak_line
                                }),
                                |_| {},
                            );
                            ui.vstack(
                                LayoutStyle::fill()
                                    .with_align(Align::Center)
                                    .with_justify(Justify::Center)
                                    .with_gap(3),
                                |ui| {
                                    ui.icon(
                                        *icon,
                                        t.icon_size,
                                        if active {
                                            t.palette.ink
                                        } else {
                                            t.palette.muted
                                        },
                                        active,
                                    );
                                    if !label.is_empty() {
                                        ui.text(
                                            label,
                                            TextStyle::new(
                                                t.meta_size,
                                                if active {
                                                    t.palette.ink
                                                } else {
                                                    t.palette.muted
                                                },
                                            )
                                            .with_bold(active)
                                            .with_align(TextAlign::Center),
                                        );
                                    }
                                },
                            );
                        },
                    );
                    ui.on_touch(cell, action.clone(), PressStyle::InvertBinary);
                }
            });
        },
    )
}

/// Horizontal underlined tab bar with crisp active indicator rule.
pub fn tab_strip<A: Clone>(
    ui: &mut Ui<'_, A>,
    tabs: &[(&str, A)],
    active_idx: usize,
) -> NodeId {
    let t = *ui.theme();
    let strip_h = t.tab_strip_height.max(t.touch);
    ui.panel(
        LayoutStyle::fill_width().with_height(Size::Fixed(strip_h)),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.weak_line, t.rule_width),
        |ui| {
            ui.hstack(LayoutStyle::fill().with_align(Align::Stretch), |ui| {
                for (idx, (label, action)) in tabs.iter().enumerate() {
                    let active = idx == active_idx;
                    let tab = ui.panel(
                        LayoutStyle::fill().with_align(Align::Stretch),
                        BoxStyle::solid(t.palette.paper),
                        |ui| {
                            ui.vstack(
                                LayoutStyle::fill()
                                    .with_align(Align::Center)
                                    .with_justify(Justify::Center),
                                |ui| {
                                    ui.text(
                                        label,
                                        TextStyle::new(
                                            t.body_size,
                                            if active {
                                                t.palette.ink
                                            } else {
                                                t.palette.secondary
                                            },
                                        )
                                        .with_bold(active)
                                        .with_align(TextAlign::Center),
                                    );
                                },
                            );
                            ui.panel(
                                LayoutStyle::fill_width().with_height(Size::Fixed(if active {
                                    3
                                } else {
                                    1
                                })),
                                BoxStyle::solid(if active {
                                    binary_accent(&t).0
                                } else {
                                    t.palette.weak_line
                                }),
                                |_| {},
                            );
                        },
                    );
                    ui.on_touch(tab, action.clone(), PressStyle::InvertBinary);
                }
            });
        },
    )
}

/// Single action item inside [`popover_menu`].
#[derive(Clone, Copy, Debug)]
pub struct PopoverItem<'a, A> {
    pub icon: Option<IconId>,
    pub label: &'a str,
    pub checked: bool,
    pub enabled: bool,
    pub action: A,
}

impl<'a, A> PopoverItem<'a, A> {
    pub const fn new(label: &'a str, action: A) -> Self {
        Self {
            icon: None,
            label,
            checked: false,
            enabled: true,
            action,
        }
    }

    pub const fn with_icon(mut self, icon: IconId) -> Self {
        self.icon = Some(icon);
        self
    }

    pub const fn with_checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub const fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

/// Anchored crisp monochrome action menu card (zero drop shadow / blur).
pub fn popover_menu<A: Clone>(
    ui: &mut Ui<'_, A>,
    title: Option<&str>,
    items: &[PopoverItem<'_, A>],
) -> NodeId {
    let t = *ui.theme();
    let card_w = if t.scribe { 340 } else { 280 };
    let row_h = t.row_height.max(t.touch);
    ui.panel(
        LayoutStyle::default()
            .with_width(Size::Fixed(card_w))
            .with_padding(Edges::all(t.gap_sm)),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.popup_border),
        |ui| {
            if let Some(heading) = title {
                ui.panel(
                    LayoutStyle::fill_width()
                        .with_padding(Edges::vh(t.gap_sm, t.gap_md)),
                    BoxStyle::bordered(Some(t.palette.pale), t.palette.line, t.rule_width),
                    |ui| {
                        ui.text(
                            heading,
                            TextStyle::new(t.caption_size, t.palette.ink).with_bold(true),
                        );
                    },
                );
            }
            for item in items {
                let fg = if item.enabled {
                    t.palette.ink
                } else {
                    t.palette.disabled
                };
                let row = ui.panel(
                    LayoutStyle::fill_width()
                        .with_height(Size::Fixed(row_h))
                        .with_padding(Edges::vh(0, t.gap_md)),
                    BoxStyle::bordered(Some(t.palette.paper), t.palette.weak_line, t.rule_width),
                    |ui| {
                        ui.hstack(
                            LayoutStyle::fill()
                                .with_align(Align::Center)
                                .with_gap(t.gap_sm),
                            |ui| {
                                if let Some(ic) = item.icon {
                                    ui.icon(ic, t.icon_size, fg, item.checked);
                                }
                                ui.text_with_layout(
                                    item.label,
                                    TextStyle::new(t.body_size, fg)
                                        .with_bold(item.checked)
                                        .with_max_lines(1),
                                    LayoutStyle::fill_width(),
                                );
                                if item.checked {
                                    ui.icon(IconId::Check, t.icon_size, t.palette.ink, true);
                                }
                            },
                        );
                    },
                );
                if item.enabled {
                    ui.on_touch(row, item.action.clone(), PressStyle::InvertBinary);
                }
            }
        },
    )
}

/// Monochrome radio selection row with crisp square indicator box.
pub fn radio_row<A>(
    ui: &mut Ui<'_, A>,
    label: &str,
    description: Option<&str>,
    selected: bool,
    on_select: A,
) -> NodeId {
    let t = *ui.theme();
    let row_h = if description.is_some() {
        t.row_height.max(t.touch) + 20
    } else {
        t.row_height.max(t.touch)
    };
    let indicator_sz = if t.scribe { 26 } else { 22 };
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
                    ui.vstack(LayoutStyle::fill_width().with_gap(2), |ui| {
                        ui.text(
                            label,
                            TextStyle::new(t.body_size, t.palette.ink).with_bold(selected),
                        );
                        if let Some(desc) = description {
                            ui.text(desc, TextStyle::new(t.meta_size, t.palette.muted));
                        }
                    });
                    let (accent_bg, accent_fg) = binary_accent(&t);
                    ui.panel(
                        LayoutStyle::fixed(indicator_sz, indicator_sz)
                            .with_align(Align::Center)
                            .with_justify(Justify::Center),
                        BoxStyle::bordered(
                            Some(if selected {
                                accent_bg
                            } else {
                                t.palette.paper
                            }),
                            t.palette.ink,
                            t.control_border,
                        ),
                        |ui| {
                            if selected {
                                ui.icon(IconId::Check, indicator_sz.saturating_sub(8).max(10), accent_fg, true);
                            }
                        },
                    );
                },
            );
        },
    );
    ui.on_touch(row, on_select, PressStyle::InvertBinary);
    row
}

/// Toggleable monochrome filter chip enforcing `theme.touch` height.
pub fn filter_chip<A>(ui: &mut Ui<'_, A>, label: &str, selected: bool, on_toggle: A) -> NodeId {
    let t = *ui.theme();
    let (accent_bg, accent_fg) = binary_accent(&t);
    let (bg, fg, border) = if selected {
        (accent_bg, accent_fg, accent_bg)
    } else {
        (t.palette.paper, t.palette.ink, t.palette.line)
    };
    let chip = ui.panel(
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
                    .with_gap(t.gap_sm),
                |ui| {
                    if selected {
                        ui.icon(IconId::Check, t.icon_size.saturating_sub(4).max(14), fg, true);
                    }
                    ui.text(
                        label,
                        TextStyle::new(t.caption_size, fg)
                            .with_bold(selected)
                            .with_align(TextAlign::Center),
                    );
                },
            );
        },
    );
    ui.on_touch(chip, on_toggle, PressStyle::InvertBinary);
    chip
}

/// Entry descriptor for [`catalog_shell`].
#[derive(Clone, Copy, Debug)]
pub struct CatalogEntry<'a, A> {
    pub title: &'a str,
    pub meta: Option<&'a str>,
    pub current: bool,
    pub action: A,
}

/// Paged chapter / Table-of-Contents list shell with current-chapter marker
/// and bottom [`page_bar`].
#[allow(clippy::too_many_arguments)]
pub fn catalog_shell<A: Clone>(
    ui: &mut Ui<'_, A>,
    title: &str,
    entries: &[CatalogEntry<'_, A>],
    current_page: usize,
    total_pages: usize,
    on_close: A,
    on_prev_page: Option<A>,
    on_next_page: Option<A>,
) -> NodeId {
    let t = *ui.theme();
    let row_h = t.row_height.max(t.touch);
    ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
        page_header(ui, title, Some((IconId::Back, on_close)), None);
        ui.vstack(LayoutStyle::fill(), |ui| {
            if entries.is_empty() {
                empty_state(
                    ui,
                    IconId::Toc,
                    "No Chapters",
                    Some("This document has no table of contents entries."),
                    None,
                );
            } else {
                for entry in entries {
                    let row = ui.panel(
                        LayoutStyle::fill_width()
                            .with_height(Size::Fixed(row_h))
                            .with_padding(Edges::vh(0, t.margin)),
                        BoxStyle::bordered(
                            Some(if entry.current {
                                t.palette.pale
                            } else {
                                t.palette.paper
                            }),
                            t.palette.weak_line,
                            t.rule_width,
                        ),
                        |ui| {
                            ui.hstack(
                                LayoutStyle::fill()
                                    .with_align(Align::Center)
                                    .with_gap(t.gap_sm),
                                |ui| {
                                    // Crisp vertical current-chapter marker.
                                    ui.panel(
                                        LayoutStyle::fixed(
                                            if entry.current { 6 } else { 0 },
                                            row_h.saturating_sub(16).max(20),
                                        ),
                                        BoxStyle::solid(binary_accent(&t).0),
                                        |_| {},
                                    );
                                    ui.text_with_layout(
                                        entry.title,
                                        TextStyle::new(t.body_size, t.palette.ink)
                                            .with_bold(entry.current)
                                            .with_max_lines(1),
                                        LayoutStyle::fill_width(),
                                    );
                                    if let Some(meta) = entry.meta {
                                        ui.text(
                                            meta,
                                            TextStyle::new(t.meta_size, t.palette.muted)
                                                .with_align(TextAlign::Right),
                                        );
                                    }
                                    if entry.current {
                                        ui.icon(IconId::Check, t.icon_size, t.palette.ink, true);
                                    }
                                },
                            );
                        },
                    );
                    ui.on_touch(row, entry.action.clone(), PressStyle::InvertBinary);
                }
            }
        });
        page_bar(ui, current_page, total_pages, on_prev_page, on_next_page);
    })
}

/// Quick brightness/warmth preset displayed in [`frontlight_panel`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrontlightPreset {
    pub label: &'static str,
    pub brightness: u8,
    pub warmth: u8,
}

/// Built-in monochrome frontlight presets for Kindle Scribe and Paperwhite 6.
pub const DEFAULT_FRONTLIGHT_PRESETS: &[FrontlightPreset] = &[
    FrontlightPreset {
        label: "Off",
        brightness: 0,
        warmth: 0,
    },
    FrontlightPreset {
        label: "Day",
        brightness: 12,
        warmth: 4,
    },
    FrontlightPreset {
        label: "Warm",
        brightness: 10,
        warmth: 16,
    },
    FrontlightPreset {
        label: "Night",
        brightness: 4,
        warmth: 20,
    },
];

/// Frontlight control panel with brightness + warmth discrete sliders and
/// one-tap quick presets.
#[allow(clippy::too_many_arguments)]
pub fn frontlight_panel<A: Clone>(
    ui: &mut Ui<'_, A>,
    brightness: u8,
    warmth: u8,
    supports_warmth: bool,
    on_brightness: impl Fn(u8) -> A,
    on_warmth: impl Fn(u8) -> A,
    on_preset: impl Fn(u8, u8) -> A,
    on_close: Option<A>,
) -> NodeId {
    let t = *ui.theme();
    let b = brightness.min(FRONTLIGHT_MAX_LEVEL);
    let w = warmth.min(FRONTLIGHT_MAX_LEVEL);
    let b_text = format!("{b} / {FRONTLIGHT_MAX_LEVEL}");
    let w_text = format!("{w} / {FRONTLIGHT_MAX_LEVEL}");

    ui.panel(
        LayoutStyle::fill_width()
            .with_padding(Edges::all(t.margin))
            .with_gap(t.gap_md),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.popup_border),
        |ui| {
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween),
                |ui| {
                    ui.hstack(
                        LayoutStyle::default()
                            .with_align(Align::Center)
                            .with_gap(t.gap_sm),
                        |ui| {
                            ui.icon(IconId::Light, t.icon_size, t.palette.ink, true);
                            ui.text(
                                "Frontlight",
                                TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
                            );
                        },
                    );
                    if let Some(close_act) = on_close {
                        icon_button(ui, IconId::Close, false, close_act);
                    }
                },
            );

            slider(
                ui,
                "Brightness",
                i32::from(b),
                0,
                i32::from(FRONTLIGHT_MAX_LEVEL),
                1,
                Some(&b_text),
                |val| on_brightness(val.clamp(0, i32::from(FRONTLIGHT_MAX_LEVEL)) as u8),
            );

            if supports_warmth {
                slider(
                    ui,
                    "Warmth",
                    i32::from(w),
                    0,
                    i32::from(FRONTLIGHT_MAX_LEVEL),
                    1,
                    Some(&w_text),
                    |val| on_warmth(val.clamp(0, i32::from(FRONTLIGHT_MAX_LEVEL)) as u8),
                );
            }

            ui.hstack(
                LayoutStyle::fill_width()
                    .with_align(Align::Center)
                    .with_gap(t.gap_sm),
                |ui| {
                    for preset in DEFAULT_FRONTLIGHT_PRESETS {
                        let active = b == preset.brightness
                            && (!supports_warmth || w == preset.warmth);
                        filter_chip(
                            ui,
                            preset.label,
                            active,
                            on_preset(preset.brightness, preset.warmth),
                        );
                    }
                },
            );
        },
    )
}

/// E-ink refresh policy configuration panel with Quality / Balanced / Fast
/// mode selector, full-refresh cadence stepper, and optional manual clean-flash trigger.
#[allow(clippy::too_many_arguments)]
pub fn refresh_policy_panel<A: Clone>(
    ui: &mut Ui<'_, A>,
    preset: RefreshPreset,
    full_refresh_every: u32,
    on_preset: impl Fn(RefreshPreset) -> A,
    on_full_every: impl Fn(u32) -> A,
    on_manual_refresh: Option<A>,
    on_close: Option<A>,
) -> NodeId {
    let t = *ui.theme();
    let selected_idx = match preset {
        RefreshPreset::HighQuality => 0,
        RefreshPreset::Normal | RefreshPreset::KindleSwipe => 1,
        RefreshPreset::Fast => 2,
    };
    let cadence = full_refresh_every.min(20) as i32;
    let cadence_label = if cadence == 0 {
        "Off".to_owned()
    } else if cadence == 1 {
        "Every page".to_owned()
    } else {
        format!("Every {cadence} pages")
    };

    ui.panel(
        LayoutStyle::fill_width()
            .with_padding(Edges::all(t.margin))
            .with_gap(t.gap_md),
        BoxStyle::bordered(Some(t.palette.paper), t.palette.ink, t.popup_border),
        |ui| {
            ui.hstack(
                LayoutStyle::fill_width()
                    .with_align(Align::Center)
                    .with_justify(Justify::SpaceBetween),
                |ui| {
                    ui.hstack(
                        LayoutStyle::default()
                            .with_align(Align::Center)
                            .with_gap(t.gap_sm),
                        |ui| {
                            ui.icon(IconId::Refresh, t.icon_size, t.palette.ink, true);
                            ui.text(
                                "E-Ink Refresh",
                                TextStyle::new(t.heading_size, t.palette.ink).with_bold(true),
                            );
                        },
                    );
                    if let Some(close_act) = on_close {
                        icon_button(ui, IconId::Close, false, close_act);
                    }
                },
            );

            segmented_control(
                ui,
                &[
                    ("Quality", on_preset(RefreshPreset::HighQuality)),
                    ("Balanced", on_preset(RefreshPreset::Normal)),
                    ("Fast", on_preset(RefreshPreset::Fast)),
                ],
                selected_idx,
            );

            slider(
                ui,
                "Full Refresh Cadence",
                cadence,
                0,
                20,
                1,
                Some(&cadence_label),
                |val| on_full_every(val.clamp(0, 20) as u32),
            );

            if let Some(refresh_now) = on_manual_refresh {
                ui.hstack(
                    LayoutStyle::fill_width().with_justify(Justify::End),
                    |ui| {
                        action_button(
                            ui,
                            "Full Refresh Now",
                            Some(IconId::Refresh),
                            false,
                            true,
                            Some(refresh_now),
                        );
                    },
                );
            }
        },
    )
}

/// Static crisp E-ink empty state placeholder with icon, title, optional body,
/// and optional call-to-action button.
pub fn empty_state<A>(
    ui: &mut Ui<'_, A>,
    icon: IconId,
    title: &str,
    message: Option<&str>,
    cta: Option<(&str, A)>,
) -> NodeId {
    let t = *ui.theme();
    ui.panel(
        LayoutStyle::fill()
            .with_padding(Edges::all(t.margin))
            .with_align(Align::Center)
            .with_justify(Justify::Center)
            .with_gap(t.gap_md),
        BoxStyle::solid(t.palette.paper),
        |ui| {
            ui.icon(icon, t.icon_size * 2, t.palette.muted, false);
            ui.text_with_layout(
                title,
                TextStyle::new(t.heading_size, t.palette.ink)
                    .with_bold(true)
                    .with_align(TextAlign::Center),
                LayoutStyle::fill_width(),
            );
            if let Some(msg) = message {
                ui.text_with_layout(
                    msg,
                    TextStyle::new(t.body_size, t.palette.secondary)
                        .with_align(TextAlign::Center)
                        .with_max_lines(4),
                    LayoutStyle::fill_width(),
                );
            }
            if let Some((btn_label, action)) = cta {
                action_button(ui, btn_label, None, true, true, Some(action));
            }
        },
    )
}

/// Computed visible item slice for [`virtual_list`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VirtualListWindow {
    /// First item index to build (inclusive).
    pub first: usize,
    /// Last item index to build (exclusive).
    pub end: usize,
    /// Local scroll offset in logical pixels relative to `first`'s top edge.
    pub local_offset_y: i32,
    /// Total logical height of all `total_items` rows plus inter-row gaps.
    pub total_content_height: i32,
}

/// Compute the visible item window for a fixed-height virtualized list so only
/// on-screen (plus `overscan`) rows are built into [`crate::arena::FrameArena`].
pub fn virtual_list_range(
    total_items: usize,
    item_height: u16,
    gap: u16,
    scroll_offset_y: i32,
    viewport_height: i32,
    overscan: usize,
) -> VirtualListWindow {
    if total_items == 0 || item_height == 0 {
        return VirtualListWindow {
            first: 0,
            end: 0,
            local_offset_y: 0,
            total_content_height: 0,
        };
    }
    let ih = i64::from(item_height);
    let g = i64::from(gap);
    let stride = ih + g;
    let total_h = (total_items as i64) * ih + (total_items.saturating_sub(1) as i64) * g;
    let total_content_height = total_h.clamp(0, i64::from(i32::MAX)) as i32;

    let vh = i64::from(viewport_height.max(0));
    let max_scroll = (total_h - vh).max(0);
    let clamped_scroll = i64::from(scroll_offset_y.max(0)).min(max_scroll);

    let raw_first = (clamped_scroll / stride) as usize;
    let first = raw_first.saturating_sub(overscan).min(total_items);
    let bottom = clamped_scroll + vh;
    let raw_end = ((bottom + stride - 1) / stride) as usize;
    let end = raw_end.saturating_add(overscan).min(total_items);

    let first_y = (first as i64) * stride;
    let local_offset_y = (clamped_scroll - first_y).clamp(0, i64::from(i32::MAX)) as i32;

    VirtualListWindow {
        first,
        end,
        local_offset_y,
        total_content_height,
    }
}

/// Virtualized fixed-height scrolling list building only visible rows (plus 1
/// overscan row on each side) inside a clipped [`Ui::scroll_view`].
#[allow(clippy::too_many_arguments)]
pub fn virtual_list<A>(
    ui: &mut Ui<'_, A>,
    total_items: usize,
    item_height: u16,
    gap: u16,
    scroll_offset_y: i32,
    viewport_height: i32,
    layout: LayoutStyle,
    mut build_item: impl FnMut(&mut Ui<'_, A>, usize),
) -> NodeId {
    let win = virtual_list_range(
        total_items,
        item_height,
        gap,
        scroll_offset_y,
        viewport_height,
        1,
    );
    ui.scroll_view(
        win.local_offset_y,
        win.total_content_height,
        layout.with_gap(gap),
        |ui| {
            for idx in win.first..win.end {
                build_item(ui, idx);
            }
        },
    )
}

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

/// Static non-animated E-ink waiting badge (strictly zero spinner animation).
pub fn waiting_indicator<A>(
    ui: &mut Ui<'_, A>,
    label: &str,
    detail: Option<&str>,
) -> NodeId {
    let t = *ui.theme();
    ui.panel(
        LayoutStyle::default()
            .with_padding(Edges::vh(t.gap_md, t.margin))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::dashed(Some(t.palette.paper), t.palette.ink, t.control_border),
        |ui| {
            ui.hstack(
                LayoutStyle::default()
                    .with_align(Align::Center)
                    .with_gap(t.gap_md),
                |ui| {
                    ui.icon(IconId::Refresh, t.icon_size, t.palette.ink, false);
                    ui.vstack(LayoutStyle::default().with_gap(2), |ui| {
                        ui.text(
                            label,
                            TextStyle::new(t.body_size, t.palette.ink).with_bold(true),
                        );
                        if let Some(sub) = detail {
                            ui.text(sub, TextStyle::new(t.meta_size, t.palette.muted));
                        }
                    });
                },
            );
        },
    )
}

#[cfg(test)]
mod tests {
    use kindle_hw::profile::DeviceProfile;

    use super::*;
    use crate::arena::FrameArena;
    use crate::font::FontRegistry;
    use crate::headless::HeadlessBackend;
    use crate::layout::compute_layout;
    use crate::runtime::{AppContext, EinkApp, EinkRuntime};
    use crate::theme::ThemeMetrics;
    use crate::types::RefreshIntent;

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

    #[test]
    fn full_production_widget_suite_renders_cleanly_on_ksc_and_kpw6() {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        enum Page {
            ShelfAndTabs,
            FrontlightAndRefresh,
            Catalog,
            PopoverAndStates,
        }

        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        enum Act {
            Page(Page),
            Brightness(u8),
            Warmth(u8),
            Preset(u8, u8),
            RefreshMode(RefreshPreset),
            FullEvery(u32),
            Noop,
        }

        struct SuiteApp {
            page: Page,
            brightness: u8,
            warmth: u8,
            preset: RefreshPreset,
            full_every: u32,
        }

        impl EinkApp for SuiteApp {
            type Action = Act;
            fn update(&mut self, action: Act, ctx: &mut AppContext<Act>) {
                match action {
                    Act::Page(p) => {
                        self.page = p;
                        ctx.request_refresh(RefreshIntent::UiNormal);
                    }
                    Act::Brightness(b) => {
                        self.brightness = b;
                        ctx.request_refresh(RefreshIntent::UiNormal);
                    }
                    Act::Warmth(w) => {
                        self.warmth = w;
                        ctx.request_refresh(RefreshIntent::UiNormal);
                    }
                    Act::Preset(b, w) => {
                        self.brightness = b;
                        self.warmth = w;
                        ctx.request_refresh(RefreshIntent::UiNormal);
                    }
                    Act::RefreshMode(p) => {
                        self.preset = p;
                        ctx.request_refresh(RefreshIntent::UiNormal);
                    }
                    Act::FullEvery(n) => {
                        self.full_every = n;
                        ctx.request_refresh(RefreshIntent::UiNormal);
                    }
                    Act::Noop => {}
                }
            }

            fn view(&self, ui: &mut Ui<'_, Act>) {
                let t = *ui.theme();
                match self.page {
                    Page::ShelfAndTabs => {
                        ui.panel(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), |ui| {
                            page_header(ui, "Library", None, Some((IconId::Search, Act::Noop)));
                            tab_strip(
                                ui,
                                &[
                                    ("Books", Act::Noop),
                                    ("Manga", Act::Noop),
                                    ("Local", Act::Noop),
                                ],
                                0,
                            );
                            ui.hstack(
                                LayoutStyle::fill_width()
                                    .with_padding(Edges::vh(t.gap_sm, t.margin))
                                    .with_gap(t.gap_sm),
                                |ui| {
                                    filter_chip(ui, "Unread", true, Act::Noop);
                                    filter_chip(ui, "Downloaded", false, Act::Noop);
                                },
                            );
                            radio_row(ui, "Sort by Recent", Some("Last opened first"), true, Act::Noop);
                            radio_row(ui, "Sort by Title", None, false, Act::Noop);
                            ui.spacer(Size::Fixed(1), Size::Flex(1));
                            bottom_nav(
                                ui,
                                &[
                                    (IconId::Book, "Shelf", Act::Noop),
                                    (IconId::Search, "Search", Act::Noop),
                                    (IconId::Download, "Queue", Act::Noop),
                                    (IconId::Settings, "More", Act::Noop),
                                ],
                                0,
                            );
                        });
                    }
                    Page::FrontlightAndRefresh => {
                        ui.panel(
                            LayoutStyle::fill()
                                .with_padding(Edges::all(t.gap_md))
                                .with_gap(t.gap_md),
                            BoxStyle::solid(t.palette.paper),
                            |ui| {
                                frontlight_panel(
                                    ui,
                                    self.brightness,
                                    self.warmth,
                                    true,
                                    Act::Brightness,
                                    Act::Warmth,
                                    Act::Preset,
                                    Some(Act::Noop),
                                );
                                refresh_policy_panel(
                                    ui,
                                    self.preset,
                                    self.full_every,
                                    Act::RefreshMode,
                                    Act::FullEvery,
                                    Some(Act::Noop),
                                    Some(Act::Noop),
                                );
                            },
                        );
                    }
                    Page::Catalog => {
                        catalog_shell(
                            ui,
                            "Table of Contents",
                            &[
                                CatalogEntry {
                                    title: "Chapter 1: Awakening",
                                    meta: Some("p. 1"),
                                    current: false,
                                    action: Act::Noop,
                                },
                                CatalogEntry {
                                    title: "Chapter 2: The Dark Forest",
                                    meta: Some("p. 24"),
                                    current: true,
                                    action: Act::Noop,
                                },
                                CatalogEntry {
                                    title: "Chapter 3: Wallfacer",
                                    meta: Some("p. 68"),
                                    current: false,
                                    action: Act::Noop,
                                },
                            ],
                            1,
                            5,
                            Act::Noop,
                            None,
                            Some(Act::Noop),
                        );
                    }
                    Page::PopoverAndStates => {
                        ui.panel(
                            LayoutStyle::fill()
                                .with_padding(Edges::all(t.margin))
                                .with_gap(t.gap_md),
                            BoxStyle::solid(t.palette.paper),
                            |ui| {
                                popover_menu(
                                    ui,
                                    Some("Reader Actions"),
                                    &[
                                        PopoverItem::new("Jump to Page", Act::Noop)
                                            .with_icon(IconId::Toc),
                                        PopoverItem::new("Night Mode", Act::Noop)
                                            .with_icon(IconId::Light)
                                            .with_checked(true),
                                        PopoverItem::new("Clear Cache", Act::Noop)
                                            .with_icon(IconId::Trash)
                                            .with_enabled(false),
                                    ],
                                );
                                waiting_indicator(ui, "Syncing Library", Some("Checking shelf metadata..."));
                                empty_state(
                                    ui,
                                    IconId::Book,
                                    "No Downloads",
                                    Some("Tap below to browse offline titles."),
                                    Some(("Browse Catalog", Act::Noop)),
                                );
                            },
                        );
                    }
                }
            }
        }

        for profile in [DeviceProfile::Scribe, DeviceProfile::Paperwhite6] {
            let backend = match profile {
                DeviceProfile::Scribe => HeadlessBackend::new_ksc(),
                _ => HeadlessBackend::new_kpw6(),
            };
            let theme = ThemeMetrics::for_profile(profile, false);
            let app = SuiteApp {
                page: Page::ShelfAndTabs,
                brightness: 12,
                warmth: 8,
                preset: RefreshPreset::Normal,
                full_every: 6,
            };
            let mut rt = EinkRuntime::new(app, backend, theme);
            let _ = rt.render_frame(RefreshIntent::Auto).unwrap();
            rt.backend().assert_min_touch_targets(rt.arena());

            for next in [
                Page::FrontlightAndRefresh,
                Page::Catalog,
                Page::PopoverAndStates,
            ] {
                let _ = rt.dispatch(Act::Page(next)).unwrap();
                rt.backend().assert_min_touch_targets(rt.arena());
            }
            rt.backend().assert_du_updates_strictly_binary();
        }
    }

    #[test]
    fn virtual_list_builds_only_visible_window_for_ten_thousand_items() {
        let theme = ThemeMetrics::for_profile(DeviceProfile::Scribe, false);
        let mut arena: FrameArena<usize> = FrameArena::new();
        let mut built: Vec<usize> = Vec::new();
        {
            let mut ui = arena.begin(&theme);
            virtual_list(
                &mut ui,
                10_000,
                60,
                4,
                640 * 5, // scrolled to item 50
                640,     // 10 items visible
                LayoutStyle::fixed(900, 640),
                |ui, idx| {
                    built.push(idx);
                    let row = ui.spacer(Size::Flex(1), Size::Fixed(60));
                    ui.on_touch(row, idx, PressStyle::InvertBinary);
                },
            );
        }
        assert!(built.len() <= 14, "expected only visible + overscan items, got {}", built.len());
        assert_eq!(built.first().copied(), Some(49));
        assert!(built.contains(&50));
        assert!(built.contains(&59));
    }
}
