//! Restyled offline Pinyin / English / Numeric touch keyboard (`03-components.md`
//! §D2) wired to [`kindle_ime::ImeController`].
//!
//! - Height `406 / 344` (`paper` base, `2px ink` top edge).
//! - Letter keys: `paper` fill + `2px secondary` frame.
//! - Function keys (`⇧`, `⌫`, `123`/`ABC`, `中`/`英`): `paper` fill + `2px ink`
//!   frame + bold labels — **no gray fill** (P3).
//! - Action key: `accent_bg` fill + bold `accent_fg` text with context label
//!   injected by the host app (e.g. "搜索" / "完成" / "确定", D1=C).

use kindle_ime::{Dictionary, ImeController, InputIntent, InputLanguage};

use crate::arena::{NodeId, Ui};
use crate::i18n::KeyboardStrings;
use crate::icons::IconId;
use crate::types::{
    Align, BoxStyle, Edges, Justify, LayoutStyle, PressStyle, Size, SurfaceClass, TextAlign,
    TextStyle,
};
use crate::widgets::primitives::{icon_button, icon_button_opt};

/// Common punctuation displayed in the candidate strip when no pinyin is being
/// composed in Chinese / Numeric mode (`03-components.md` §D2).
const COMMON_PUNCTUATION: &[char] = &['，', '。', '、', '？', '！', '…'];

/// Actions emitted by [`touch_keyboard`].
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

/// D2 · Offline Pinyin / English / Numeric soft keyboard (`406 / 344` high,
/// zero hardcoded labels — every mode/space/action string comes from `strings`
/// and `action_label` per D1=C).
pub fn touch_keyboard<T, A>(
    ui: &mut Ui<'_, A>,
    ime: &ImeController<T>,
    dict: &Dictionary,
    strings: &KeyboardStrings,
    action_label: &str,
    map_action: impl Fn(KeyboardAction) -> A,
) -> NodeId {
    let t = *ui.theme();
    let candidates = ime.candidates(dict);
    let (page, total_pages) = ime.pagination(dict);
    let has_comp = !ime.input.composition.is_empty();
    let pinyin_h = if t.scribe { 32 } else { 28 };
    let cand_h = t.touch;
    // Compute exact key height from `t.keyboard_height` so the bottom key row
    // always sits flush at `~18/14dp` above the bottom edge (zero dead strip).
    let chrome_h = t.control_border + cand_h + t.rule_width + if has_comp { pinyin_h } else { 0 };
    let avail_h = t.keyboard_height.saturating_sub(chrome_h);
    let (key_gap, key_pad_top, key_pad_bot) = if has_comp {
        (6u16, 6u16, 6u16)
    } else if t.scribe {
        (10u16, 14u16, 18u16)
    } else {
        (10u16, 10u16, 14u16)
    };
    let key_h = avail_h
        .saturating_sub(key_pad_top + key_pad_bot + key_gap * 3)
        .checked_div(4)
        .unwrap_or(t.touch)
        .max(t.touch);

    ui.vstack(
        LayoutStyle::fill_width().with_height(Size::Fixed(t.keyboard_height)),
        |ui| {
            // 2px `ink` top edge separating keyboard from page content.
            ui.panel(
                LayoutStyle::fill_width().with_height(Size::Fixed(t.control_border)),
                BoxStyle::solid(t.palette.ink),
                |_| {},
            );

            // Row 1 (optional): Raw pinyin composition line (`yu'ye`), shown only while composing.
            if has_comp {
                ui.panel(
                    LayoutStyle::fill_width()
                        .with_height(Size::Fixed(pinyin_h))
                        .with_padding(Edges::vh(0, t.gap_sm * 2)),
                    BoxStyle::solid(t.palette.paper),
                    |ui| {
                        ui.hstack(
                            LayoutStyle::fill().with_align(Align::Center),
                            |ui| {
                                ui.text(
                                    ime.input.composition.as_str(),
                                    TextStyle::new(t.caption_size, t.palette.ink)
                                        .with_bold(true)
                                        .with_max_lines(1),
                                );
                            },
                        );
                    },
                );
            }

            // Row 2: Full-bleed candidate bar + `‹ › ×`, followed by a full-width
            // crisp `1px ink` separator (`KS1/KPW6-I1-Search`).
            ui.panel(
                LayoutStyle::fill_width()
                    .with_height(Size::Fixed(cand_h))
                    .with_padding(Edges::vh(0, t.gap_sm)),
                BoxStyle::solid(t.palette.paper),
                |ui| {
                    ui.hstack(
                        LayoutStyle::fill()
                            .with_align(Align::Center)
                            .with_gap(4),
                        |ui| {
                            ui.hstack(
                                LayoutStyle::default()
                                    .with_width(Size::Flex(1))
                                    .with_height(Size::Flex(1))
                                    .with_align(Align::Center)
                                    .with_gap(4),
                                |ui| {
                                    if candidates.is_empty() {
                                        for &punc in COMMON_PUNCTUATION {
                                            let mut buf = [0u8; 4];
                                            let s = punc.encode_utf8(&mut buf);
                                            let chip = ui.panel(
                                                LayoutStyle::fixed(
                                                    if t.scribe { 56 } else { 48 },
                                                    cand_h,
                                                )
                                                .with_align(Align::Center)
                                                .with_justify(Justify::Center),
                                                BoxStyle::solid(t.palette.paper)
                                                    .with_surface_class(SurfaceClass::UiGray),
                                                |ui| {
                                                    ui.text(
                                                        s,
                                                        TextStyle::new(t.body_size, t.palette.ink)
                                                            .with_align(TextAlign::Center),
                                                    );
                                                },
                                            );
                                            ui.on_touch(
                                                chip,
                                                map_action(KeyboardAction::Char(punc)),
                                                PressStyle::InvertBinary,
                                            );
                                        }
                                        ui.spacer(Size::Flex(1), Size::Fixed(1));
                                    } else {
                                        for cand in candidates.iter().take(6) {
                                            let pill = ui.panel(
                                                LayoutStyle::default()
                                                    .with_width(Size::Flex(1))
                                                    .with_height(Size::Flex(1))
                                                    .with_align(Align::Center)
                                                    .with_justify(Justify::Center),
                                                BoxStyle::solid(t.palette.paper)
                                                    .with_surface_class(SurfaceClass::UiGray),
                                                |ui| {
                                                    ui.text(
                                                        cand,
                                                        TextStyle::new(t.body_size, t.palette.ink)
                                                            .with_align(TextAlign::Center)
                                                            .with_max_lines(1),
                                                    );
                                                },
                                            );
                                            ui.on_touch(
                                                pill,
                                                map_action(KeyboardAction::PickCandidate(
                                                    cand.clone(),
                                                )),
                                                PressStyle::InvertBinary,
                                            );
                                        }
                                    }
                                },
                            );

                            let can_prev = total_pages > 1 && page > 1;
                            let can_next = total_pages > 1 && page < total_pages;
                            icon_button_opt(
                                ui,
                                IconId::Prev,
                                false,
                                can_prev,
                                can_prev.then(|| map_action(KeyboardAction::PageStep(-1))),
                            );
                            icon_button_opt(
                                ui,
                                IconId::Next,
                                false,
                                can_next,
                                can_next.then(|| map_action(KeyboardAction::PageStep(1))),
                            );
                            icon_button(
                                ui,
                                IconId::Close,
                                false,
                                map_action(KeyboardAction::Close),
                            );
                        },
                    );
                },
            );
            ui.panel(
                LayoutStyle::fill_width().with_height(Size::Fixed(t.rule_width)),
                BoxStyle::solid(t.palette.ink),
                |_| {},
            );

            // Key grid anchored cleanly down to the bottom margin.
            ui.panel(
                LayoutStyle::fill()
                    .with_padding(Edges::new(key_pad_top, t.gap_sm, key_pad_bot, t.gap_sm))
                    .with_gap(key_gap),
                BoxStyle::solid(t.palette.paper),
                |ui| {

                    // Key rows (QWERTY or 123 symbols per 03-components.md §D2).
                    let is_num = ime.input.language == InputLanguage::Numeric;
                    let (row1, row2, row3): (&[char], &[char], &[char]) = if is_num {
                        (
                            &['1', '2', '3', '4', '5', '6', '7', '8', '9', '0'],
                            &['-', '/', ':', ';', '(', ')', '¥', '@', '"', '"'],
                            &['。', '，', '、', '？', '！', '…'],
                        )
                    } else {
                        (
                            &['q', 'w', 'e', 'r', 't', 'y', 'u', 'i', 'o', 'p'],
                            &['a', 's', 'd', 'f', 'g', 'h', 'j', 'k', 'l'],
                            &['z', 'x', 'c', 'v', 'b', 'n', 'm'],
                        )
                    };
                    let caps = ime.input.caps && !is_num;

                    key_row(ui, row1, caps, key_h, 0, &map_action);
                    let row2_inset = if is_num {
                        0
                    } else if t.scribe {
                        44
                    } else {
                        30
                    };
                    key_row(ui, row2, caps, key_h, row2_inset, &map_action);

                    // Row 3: Shift (hidden in 123) + keys + Backspace.
                    ui.hstack(
                        LayoutStyle::fill_width()
                            .with_height(Size::Fixed(key_h))
                            .with_gap(4),
                        |ui| {
                            if !is_num {
                                function_key(
                                    ui,
                                    None,
                                    Some(IconId::Shift),
                                    caps,
                                    2,
                                    key_h,
                                    map_action(KeyboardAction::Shift),
                                );
                            }
                            for &ch in row3 {
                                char_key(ui, ch, caps, key_h, &map_action);
                            }
                            function_key(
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

                    // Row 4: 123/ABC · 中/英 · Space · Context Action (`accent_bg`).
                    ui.hstack(
                        LayoutStyle::fill_width()
                            .with_height(Size::Fixed(key_h))
                            .with_gap(4),
                        |ui| {
                            let (num_label, num_target) = if is_num {
                                (strings.mode_abc.as_str(), "english")
                            } else {
                                (strings.mode_num.as_str(), "numbers")
                            };
                            function_key(
                                ui,
                                Some(num_label),
                                None,
                                false,
                                2,
                                key_h,
                                map_action(KeyboardAction::SwitchMode(num_target)),
                            );

                            let (lang_label, lang_target) = match ime.input.language {
                                InputLanguage::Chinese => (
                                    format!("{}/{}", strings.mode_zh, strings.mode_en),
                                    "english",
                                ),
                                InputLanguage::English | InputLanguage::Numeric => (
                                    format!("{}/{}", strings.mode_zh, strings.mode_en),
                                    "pinyin",
                                ),
                            };
                            function_key(
                                ui,
                                Some(lang_label.as_str()),
                                None,
                                false,
                                2,
                                key_h,
                                map_action(KeyboardAction::SwitchMode(lang_target)),
                            );

                            let space_label = match ime.input.language {
                                InputLanguage::Chinese => strings.space_pinyin.as_str(),
                                InputLanguage::English | InputLanguage::Numeric => {
                                    strings.space_en.as_str()
                                }
                            };
                            function_key(
                                ui,
                                Some(space_label),
                                None,
                                false,
                                5,
                                key_h,
                                map_action(KeyboardAction::Space),
                            );

                            // Primary action key (`accent_bg` + bold `accent_fg`).
                            function_key(
                                ui,
                                Some(action_label),
                                None,
                                true,
                                3,
                                key_h,
                                map_action(KeyboardAction::Submit),
                            );
                        },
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
    inset_x: u16,
    map_action: &impl Fn(KeyboardAction) -> A,
) {
    ui.hstack(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(key_h))
            .with_padding(Edges::vh(0, inset_x))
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
        // D2: Letter keys have `paper` fill + 2px dark-gray (`secondary`) frame.
        BoxStyle::bordered(Some(t.palette.paper), t.palette.secondary, t.control_border)
            .with_surface_class(SurfaceClass::Binary),
        |ui| {
            ui.text(
                label,
                TextStyle::new(t.body_size, t.palette.ink).with_align(TextAlign::Center),
            );
        },
    );
    ui.on_touch(
        key,
        map_action(KeyboardAction::Char(ch)),
        PressStyle::InvertBinary,
    );
}

fn function_key<A>(
    ui: &mut Ui<'_, A>,
    label: Option<&str>,
    icon: Option<IconId>,
    inverted: bool,
    flex: u16,
    key_h: u16,
    action: A,
) {
    let t = *ui.theme();
    // D2 / P3: Function keys have `paper` fill + 2px `ink` frame + bold label
    // (NO gray fill). Inverted keys (Shift active / Submit) use `accent_bg`.
    let (bg, border, fg) = if inverted {
        (
            t.palette.accent_bg,
            t.palette.accent_bg,
            t.palette.accent_fg,
        )
    } else {
        (t.palette.paper, t.palette.ink, t.palette.ink)
    };
    let key = ui.panel(
        LayoutStyle::default()
            .with_width(Size::Flex(flex))
            .with_height(Size::Fixed(key_h))
            .with_align(Align::Center)
            .with_justify(Justify::Center),
        BoxStyle::bordered(Some(bg), border, t.control_border)
            .with_surface_class(SurfaceClass::Binary),
        |ui| {
            if let Some(ic) = icon {
                ui.icon(ic, t.icon_size, fg, inverted);
            } else if let Some(lbl) = label {
                ui.text(
                    lbl,
                    TextStyle::new(t.caption_size, fg)
                        .with_bold(true)
                        .with_align(TextAlign::Center)
                        .with_max_lines(1),
                );
            }
        },
    );
    ui.on_touch(key, action, PressStyle::InvertBinary);
}
