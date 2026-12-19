//! Single-line E-ink text input state machine with atomic byte/scalar/charset
//! admission limits (replacing `i-slint-core`'s `native-edit-admission.patch`),
//! UTF-8 safe cursor editing, and direct integration with [`crate::widgets::touch_keyboard`]
//! and [`kindle_ime::ImeController`].

use kindle_ime::{Dictionary, ImeController, InputLanguage};

use crate::arena::{NodeId, Ui};
use crate::icons::IconId;
use crate::types::{
    Align, BoxStyle, Edges, Justify, LayoutStyle, PressStyle, Size, SurfaceClass, TextStyle,
};
use crate::widgets::{KeyboardAction, KeyboardOutcome, apply_keyboard_action};

/// Atomic text admission constraints enforced on every insert, replacement, or
/// IME commit so invalid text never mutates state partially.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdmissionPolicy {
    /// Optional maximum UTF-8 byte length (e.g. search query or protocol field cap).
    pub max_bytes: Option<usize>,
    /// Optional maximum Unicode scalar (`char`) count.
    pub max_scalars: Option<usize>,
    /// When `true`, only ASCII digits `'0'..='9'` are admitted (e.g. jump-page fields).
    pub numeric_only: bool,
    /// When `true`, line-break characters (`\n`, `\r`) are rejected.
    pub single_line: bool,
}

impl Default for AdmissionPolicy {
    fn default() -> Self {
        Self::unbounded()
    }
}

impl AdmissionPolicy {
    /// Unbounded single-line text admission policy.
    pub const fn unbounded() -> Self {
        Self {
            max_bytes: None,
            max_scalars: None,
            numeric_only: false,
            single_line: true,
        }
    }

    /// Preset for book/manga search boxes enforcing both byte and scalar caps.
    pub const fn search_query(max_bytes: usize, max_scalars: usize) -> Self {
        Self {
            max_bytes: Some(max_bytes),
            max_scalars: Some(max_scalars),
            numeric_only: false,
            single_line: true,
        }
    }

    /// Preset for numeric page-jump fields admitting only ASCII digits up to `max_digits`.
    pub const fn numeric_page(max_digits: usize) -> Self {
        Self {
            max_bytes: Some(max_digits),
            max_scalars: Some(max_digits),
            numeric_only: true,
            single_line: true,
        }
    }

    pub const fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = Some(max_bytes);
        self
    }

    pub const fn with_max_scalars(mut self, max_scalars: usize) -> Self {
        self.max_scalars = Some(max_scalars);
        self
    }

    pub const fn with_numeric_only(mut self, numeric_only: bool) -> Self {
        self.numeric_only = numeric_only;
        self
    }
}

/// Reason an edit or IME commit was atomically rejected by [`AdmissionPolicy`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdmissionRejectReason {
    ExceedsByteLimit {
        current: usize,
        attempted: usize,
        max: usize,
    },
    ExceedsScalarLimit {
        current: usize,
        attempted: usize,
        max: usize,
    },
    DisallowedChar(char),
}

/// Single-line text editor model with UTF-8 safe cursor tracking, atomic
/// [`AdmissionPolicy`] enforcement, and direct [`ImeController`] synchronization.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextInputState {
    text: String,
    cursor_byte: usize,
    placeholder: String,
    focused: bool,
    policy: AdmissionPolicy,
    last_reject: Option<AdmissionRejectReason>,
}

impl Default for TextInputState {
    fn default() -> Self {
        Self::new("")
    }
}

impl TextInputState {
    pub fn new(placeholder: impl Into<String>) -> Self {
        Self {
            text: String::new(),
            cursor_byte: 0,
            placeholder: placeholder.into(),
            focused: false,
            policy: AdmissionPolicy::unbounded(),
            last_reject: None,
        }
    }

    pub fn with_policy(mut self, policy: AdmissionPolicy) -> Self {
        self.policy = policy;
        self
    }

    pub fn with_text(mut self, initial: impl AsRef<str>) -> Result<Self, AdmissionRejectReason> {
        self.set_text(initial.as_ref())?;
        Ok(self)
    }

    #[inline]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    #[inline]
    pub fn byte_len(&self) -> usize {
        self.text.len()
    }

    #[inline]
    pub fn scalar_len(&self) -> usize {
        self.text.chars().count()
    }

    #[inline]
    pub fn cursor_byte(&self) -> usize {
        self.cursor_byte
    }

    #[inline]
    pub fn cursor_scalar(&self) -> usize {
        self.text[..self.cursor_byte].chars().count()
    }

    #[inline]
    pub fn placeholder(&self) -> &str {
        &self.placeholder
    }

    pub fn set_placeholder(&mut self, placeholder: impl Into<String>) {
        self.placeholder = placeholder.into();
    }

    #[inline]
    pub fn is_focused(&self) -> bool {
        self.focused
    }

    #[inline]
    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    #[inline]
    pub fn policy(&self) -> AdmissionPolicy {
        self.policy
    }

    pub fn set_policy(&mut self, policy: AdmissionPolicy) {
        self.policy = policy;
    }

    #[inline]
    pub fn last_reject(&self) -> Option<AdmissionRejectReason> {
        self.last_reject
    }

    /// Validate a complete candidate string against `self.policy` without mutating state.
    pub fn validate_candidate(&self, candidate: &str) -> Result<(), AdmissionRejectReason> {
        for ch in candidate.chars() {
            if self.policy.single_line && matches!(ch, '\n' | '\r') {
                return Err(AdmissionRejectReason::DisallowedChar(ch));
            }
            if self.policy.numeric_only && !ch.is_ascii_digit() {
                return Err(AdmissionRejectReason::DisallowedChar(ch));
            }
        }
        if let Some(max_bytes) = self.policy.max_bytes
            && candidate.len() > max_bytes
        {
            return Err(AdmissionRejectReason::ExceedsByteLimit {
                current: self.text.len(),
                attempted: candidate.len(),
                max: max_bytes,
            });
        }
        if let Some(max_scalars) = self.policy.max_scalars {
            let scalars = candidate.chars().count();
            if scalars > max_scalars {
                return Err(AdmissionRejectReason::ExceedsScalarLimit {
                    current: self.text.chars().count(),
                    attempted: scalars,
                    max: max_scalars,
                });
            }
        }
        Ok(())
    }

    /// Replace the entire text buffer atomically, placing the cursor at the end.
    pub fn set_text(&mut self, value: &str) -> Result<(), AdmissionRejectReason> {
        if let Err(reason) = self.validate_candidate(value) {
            self.last_reject = Some(reason);
            return Err(reason);
        }
        self.text.clear();
        self.text.push_str(value);
        self.cursor_byte = self.text.len();
        self.last_reject = None;
        Ok(())
    }

    /// Insert `s` at the current cursor byte boundary, rejecting atomically if
    /// the resulting string would violate [`AdmissionPolicy`].
    pub fn insert_str(&mut self, s: &str) -> Result<bool, AdmissionRejectReason> {
        if s.is_empty() {
            return Ok(false);
        }
        for ch in s.chars() {
            if self.policy.single_line && matches!(ch, '\n' | '\r') {
                let reason = AdmissionRejectReason::DisallowedChar(ch);
                self.last_reject = Some(reason);
                return Err(reason);
            }
            if self.policy.numeric_only && !ch.is_ascii_digit() {
                let reason = AdmissionRejectReason::DisallowedChar(ch);
                self.last_reject = Some(reason);
                return Err(reason);
            }
        }
        let next_bytes = self.text.len().saturating_add(s.len());
        if let Some(max_bytes) = self.policy.max_bytes
            && next_bytes > max_bytes
        {
            let reason = AdmissionRejectReason::ExceedsByteLimit {
                current: self.text.len(),
                attempted: next_bytes,
                max: max_bytes,
            };
            self.last_reject = Some(reason);
            return Err(reason);
        }
        if let Some(max_scalars) = self.policy.max_scalars {
            let cur_scalars = self.text.chars().count();
            let next_scalars = cur_scalars.saturating_add(s.chars().count());
            if next_scalars > max_scalars {
                let reason = AdmissionRejectReason::ExceedsScalarLimit {
                    current: cur_scalars,
                    attempted: next_scalars,
                    max: max_scalars,
                };
                self.last_reject = Some(reason);
                return Err(reason);
            }
        }

        let pos = self.cursor_byte.min(self.text.len());
        self.text.insert_str(pos, s);
        self.cursor_byte = pos + s.len();
        self.last_reject = None;
        Ok(true)
    }

    /// Insert a single Unicode scalar at the cursor.
    pub fn insert_char(&mut self, ch: char) -> Result<bool, AdmissionRejectReason> {
        let mut buf = [0u8; 4];
        self.insert_str(ch.encode_utf8(&mut buf))
    }

    /// UTF-8 safe backward delete of the scalar immediately preceding the cursor.
    pub fn backspace(&mut self) -> bool {
        if self.cursor_byte == 0 || self.text.is_empty() {
            return false;
        }
        let prev = prev_char_boundary(&self.text, self.cursor_byte);
        self.text.drain(prev..self.cursor_byte);
        self.cursor_byte = prev;
        self.last_reject = None;
        true
    }

    /// UTF-8 safe forward delete of the scalar immediately following the cursor.
    pub fn delete_forward(&mut self) -> bool {
        if self.cursor_byte >= self.text.len() {
            return false;
        }
        let next = next_char_boundary(&self.text, self.cursor_byte);
        self.text.drain(self.cursor_byte..next);
        self.last_reject = None;
        true
    }

    /// Clear all text and reset the cursor to index 0.
    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor_byte = 0;
        self.last_reject = None;
    }

    /// Move cursor one Unicode scalar to the left.
    pub fn move_cursor_left(&mut self) -> bool {
        if self.cursor_byte == 0 {
            return false;
        }
        self.cursor_byte = prev_char_boundary(&self.text, self.cursor_byte);
        true
    }

    /// Move cursor one Unicode scalar to the right.
    pub fn move_cursor_right(&mut self) -> bool {
        if self.cursor_byte >= self.text.len() {
            return false;
        }
        self.cursor_byte = next_char_boundary(&self.text, self.cursor_byte);
        true
    }

    #[inline]
    pub fn move_cursor_start(&mut self) {
        self.cursor_byte = 0;
    }

    #[inline]
    pub fn move_cursor_end(&mut self) {
        self.cursor_byte = self.text.len();
    }

    /// Open `ime` bound to this text input, mirroring its initial text,
    /// scalar cap, and numeric mode if configured.
    pub fn open_ime<T>(
        &mut self,
        ime: &mut ImeController<T>,
        target: T,
        title: impl Into<String>,
        english_default: bool,
    ) {
        ime.open(target, title, &self.text, english_default);
        if self.policy.numeric_only {
            ime.input.language = InputLanguage::Numeric;
        }
        if let Some(max_scalars) = self.policy.max_scalars {
            let _ = ime.input.set_scalar_limit(Some(max_scalars));
        }
        self.focused = true;
        self.cursor_byte = self.text.len();
        self.last_reject = None;
    }

    /// Forward a [`KeyboardAction`] to `ime` and synchronize the committed text
    /// back into `self` while atomically enforcing [`AdmissionPolicy`] (including
    /// byte caps and numeric-only filters that go beyond scalar counts).
    pub fn apply_ime_action<T>(
        &mut self,
        ime: &mut ImeController<T>,
        dict: &Dictionary,
        action: &KeyboardAction,
    ) -> KeyboardOutcome<T> {
        let prev_input = ime.input.clone();
        let outcome = apply_keyboard_action(ime, dict, action);
        match outcome {
            KeyboardOutcome::Changed => {
                if self.set_text(&ime.input.query).is_err() {
                    // Roll back IME input atomically (preserving query + composition).
                    ime.input = prev_input;
                    return KeyboardOutcome::Rejected;
                }
                KeyboardOutcome::Changed
            }
            KeyboardOutcome::Submitted(target, committed) => {
                if self.set_text(&committed).is_err() {
                    ime.input = prev_input;
                    ime.active_target = Some(target);
                    return KeyboardOutcome::Rejected;
                }
                self.focused = false;
                KeyboardOutcome::Submitted(target, committed)
            }
            KeyboardOutcome::Closed => {
                self.focused = false;
                KeyboardOutcome::Closed
            }
            KeyboardOutcome::Rejected => KeyboardOutcome::Rejected,
            KeyboardOutcome::Ignored => KeyboardOutcome::Ignored,
        }
    }

    /// Format the visible display text with an explicit crisp vertical cursor
    /// marker when focused and optional inline IME composition.
    pub fn display_text(&self, composition: Option<&str>) -> String {
        let comp = composition.unwrap_or("");
        if !self.focused && comp.is_empty() {
            return self.text.clone();
        }
        let pos = self.cursor_byte.min(self.text.len());
        let (before, after) = self.text.split_at(pos);
        let mut out = String::with_capacity(self.text.len() + comp.len() + 4);
        out.push_str(before);
        if !comp.is_empty() {
            out.push('[');
            out.push_str(comp);
            out.push(']');
        }
        if self.focused {
            out.push('|');
        }
        out.push_str(after);
        out
    }
}

fn prev_char_boundary(s: &str, byte_idx: usize) -> usize {
    let clamped = byte_idx.min(s.len());
    s[..clamped]
        .char_indices()
        .next_back()
        .map_or(0, |(idx, _)| idx)
}

fn next_char_boundary(s: &str, byte_idx: usize) -> usize {
    let clamped = byte_idx.min(s.len());
    if clamped >= s.len() {
        return s.len();
    }
    let ch = s[clamped..].chars().next().expect("non-empty tail");
    clamped + ch.len_utf8()
}

/// Crisp single-line monochrome E-ink text input widget (A8) with focus ring,
/// cursor indicator, placeholder, optional leading icon, focused character
/// counter (`len/max`), and a fixed reserved clear-button slot (P15).
pub fn text_input<A>(
    ui: &mut Ui<'_, A>,
    state: &TextInputState,
    composition: Option<&str>,
    leading_icon: Option<IconId>,
    on_focus: A,
    on_clear: Option<A>,
) -> NodeId {
    let t = *ui.theme();
    let (border_color, border_w) = if state.is_focused() {
        (t.palette.ink, t.control_border)
    } else {
        (t.palette.line, t.rule_width)
    };
    let comp = composition.unwrap_or("");
    let show_placeholder = state.is_empty() && comp.is_empty() && !state.is_focused();
    let display = if show_placeholder {
        state.placeholder().to_owned()
    } else if state.is_empty() && comp.is_empty() && state.is_focused() {
        if state.placeholder().is_empty() {
            "|".to_owned()
        } else {
            format!("| {}", state.placeholder())
        }
    } else {
        state.display_text(composition)
    };
    let text_color = if show_placeholder || (state.is_empty() && comp.is_empty()) {
        t.palette.muted
    } else {
        t.palette.ink
    };
    let counter_label = if state.is_focused() {
        state.policy().max_scalars.map(|max_s| {
            let cur_chars = state.scalar_len() + comp.chars().count();
            format!("{cur_chars}/{max_s}")
        })
    } else {
        None
    };

    ui.panel(
        LayoutStyle::fill_width()
            .with_height(Size::Fixed(t.touch))
            .with_padding(Edges::new(0, 0, 0, t.gap_md)),
        BoxStyle::bordered(Some(t.palette.paper), border_color, border_w)
            .with_radius(t.control_radius)
            .with_surface_class(SurfaceClass::UiGray),
        |ui| {
            ui.hstack(
                LayoutStyle::fill()
                    .with_align(Align::Center)
                    .with_gap(t.gap_sm),
                |ui| {
                    let focus_area = ui.panel(
                        LayoutStyle::fill()
                            .with_padding(Edges::new(
                                0,
                                if on_clear.is_some() { 0 } else { t.gap_md },
                                0,
                                0,
                            )),
                        BoxStyle::default(),
                        |ui| {
                            ui.hstack(
                                LayoutStyle::fill()
                                    .with_align(Align::Center)
                                    .with_gap(t.gap_sm),
                                |ui| {
                                    if let Some(icon) = leading_icon {
                                        ui.icon(
                                            icon,
                                            t.icon_size,
                                            t.palette.secondary,
                                            state.is_focused(),
                                        );
                                    }
                                    ui.text_with_layout(
                                        &display,
                                        TextStyle::new(t.body_size, text_color).with_max_lines(1),
                                        LayoutStyle::fill_width(),
                                    );
                                    if let Some(counter) = counter_label.as_deref() {
                                        ui.text(
                                            counter,
                                            TextStyle::new(t.meta_size, t.palette.muted)
                                                .with_max_lines(1),
                                        );
                                    }
                                },
                            );
                        },
                    );
                    ui.on_touch(focus_area, on_focus, PressStyle::InvertBinary);

                    // Always reserve the clear button slot inside the bordered frame
                    // when `on_clear` is wired so typing never shifts or resizes (P15 / A8).
                    if let Some(clear_action) = on_clear {
                        let inner_h = t.touch.saturating_sub(border_w.saturating_mul(2));
                        if !state.is_empty() || !comp.is_empty() {
                            let btn = ui.panel(
                                LayoutStyle::fixed(t.touch, inner_h)
                                    .with_align(Align::Center)
                                    .with_justify(Justify::Center),
                                BoxStyle::default(),
                                |ui| {
                                    ui.icon(IconId::Close, t.icon_size, t.palette.ink, false);
                                },
                            );
                            ui.on_touch(btn, clear_action, PressStyle::InvertBinary);
                        } else {
                            ui.panel(
                                LayoutStyle::fixed(t.touch, inner_h),
                                BoxStyle::default(),
                                |_| {},
                            );
                        }
                    }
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
    use crate::theme::ThemeMetrics;
    use crate::types::Justify;
    use crate::widgets::touch_keyboard;

    const TEST_DICT_TSV: &str = "\
ni\t你\t1
hao\t好\t2
nihao\t你好\t1
shu\t书\t1
shujia\t书架\t1
";

    #[test]
    fn admission_enforces_byte_cap_scalar_cap_numeric_and_single_line() {
        // Multi-byte UTF-8 byte cap: each CJK char is 3 bytes.
        let mut s = TextInputState::new("Search")
            .with_policy(AdmissionPolicy::search_query(6, 10));
        assert_eq!(s.insert_str("你好"), Ok(true));
        assert_eq!(s.byte_len(), 6);
        assert_eq!(s.scalar_len(), 2);
        // Adding 1 more byte exceeds 6-byte cap atomically.
        assert_eq!(
            s.insert_char('a'),
            Err(AdmissionRejectReason::ExceedsByteLimit {
                current: 6,
                attempted: 7,
                max: 6,
            })
        );
        assert_eq!(s.text(), "你好");
        assert!(s.last_reject().is_some());

        // Scalar cap.
        let mut sc = TextInputState::new("Tag").with_policy(AdmissionPolicy::unbounded().with_max_scalars(3));
        assert_eq!(sc.insert_str("abc"), Ok(true));
        assert_eq!(
            sc.insert_char('d'),
            Err(AdmissionRejectReason::ExceedsScalarLimit {
                current: 3,
                attempted: 4,
                max: 3,
            })
        );
        assert_eq!(sc.text(), "abc");

        // Numeric-only page jump policy.
        let mut page = TextInputState::new("Page").with_policy(AdmissionPolicy::numeric_page(4));
        assert_eq!(page.insert_str("123"), Ok(true));
        assert_eq!(
            page.insert_char('x'),
            Err(AdmissionRejectReason::DisallowedChar('x'))
        );
        assert_eq!(
            page.insert_str("45"),
            Err(AdmissionRejectReason::ExceedsByteLimit {
                current: 3,
                attempted: 5,
                max: 4,
            })
        );
        assert_eq!(page.insert_char('4'), Ok(true));
        assert_eq!(page.text(), "1234");

        // Single-line rejects newlines.
        let mut line = TextInputState::new("Line");
        assert_eq!(
            line.insert_str("hi\nthere"),
            Err(AdmissionRejectReason::DisallowedChar('\n'))
        );
        assert!(line.is_empty());
    }

    #[test]
    fn utf8_safe_cursor_movement_insertion_and_backspace() {
        let mut s = TextInputState::new("Title");
        s.insert_str("书架A").unwrap();
        assert_eq!(s.cursor_scalar(), 3);
        assert!(s.move_cursor_left());
        assert_eq!(s.cursor_scalar(), 2);
        s.insert_str("好").unwrap();
        assert_eq!(s.text(), "书架好A");
        assert_eq!(s.cursor_scalar(), 3);

        // Backspace deletes '好' (3 UTF-8 bytes) cleanly without panicking.
        assert!(s.backspace());
        assert_eq!(s.text(), "书架A");
        assert!(s.delete_forward());
        assert_eq!(s.text(), "书架");
        assert!(!s.delete_forward());
        assert!(s.backspace());
        assert_eq!(s.text(), "书");
        s.clear();
        assert!(s.is_empty());
        assert_eq!(s.cursor_byte(), 0);
        assert!(!s.backspace());
    }

    #[test]
    fn ime_keyboard_end_to_end_commit_and_atomic_byte_rejection() {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        enum Field {
            Search,
        }

        let dict = Dictionary::from_tsv(TEST_DICT_TSV);
        let mut ime = ImeController::new();
        // Allow up to 6 UTF-8 bytes (two 3-byte CJK scalars) and 10 scalars.
        let mut input = TextInputState::new("Search library")
            .with_policy(AdmissionPolicy::search_query(6, 10));
        input.open_ime(&mut ime, Field::Search, "Search", false);
        assert!(input.is_focused());

        // Type "nihao" and commit candidate "你好" (6 bytes -> admitted!).
        for ch in "nihao".chars() {
            assert_eq!(
                input.apply_ime_action(&mut ime, &dict, &KeyboardAction::Char(ch)),
                KeyboardOutcome::Changed
            );
        }
        assert_eq!(
            input.apply_ime_action(
                &mut ime,
                &dict,
                &KeyboardAction::PickCandidate("你好".to_string())
            ),
            KeyboardOutcome::Changed
        );
        assert_eq!(input.text(), "你好");

        // Trying to commit another 3-byte CJK character "书" would exceed 6 bytes -> Rejected atomically!
        for ch in "shu".chars() {
            let _ = input.apply_ime_action(&mut ime, &dict, &KeyboardAction::Char(ch));
        }
        assert_eq!(
            input.apply_ime_action(
                &mut ime,
                &dict,
                &KeyboardAction::PickCandidate("书".to_string())
            ),
            KeyboardOutcome::Rejected
        );
        assert_eq!(input.text(), "你好");
        assert_eq!(ime.input.query, "你好");

        // Clear composition with backspaces then submit.
        for _ in 0..3 {
            let _ = input.apply_ime_action(&mut ime, &dict, &KeyboardAction::Backspace);
        }
        assert_eq!(
            input.apply_ime_action(&mut ime, &dict, &KeyboardAction::Submit),
            KeyboardOutcome::Submitted(Field::Search, "你好".to_string())
        );
        assert!(!input.is_focused());

        // Render text_input + touch_keyboard together and audit touch targets.
        let backend = HeadlessBackend::new_ksc();
        let theme = ThemeMetrics::for_profile(DeviceProfile::Scribe, false);
        let fonts = FontRegistry::new_fallback();
        let mut arena: FrameArena<u8> = FrameArena::new();
        {
            let mut ui = arena.begin(&theme);
            ui.vstack(
                LayoutStyle::fill()
                    .with_padding(Edges::all(theme.margin))
                    .with_justify(Justify::SpaceBetween),
                |ui| {
                    text_input(
                        ui,
                        &input,
                        Some(&ime.input.composition),
                        Some(IconId::Search),
                        1,
                        Some(2),
                    );
                    let kb_strings = crate::i18n::UiStrings::zh_cn_test_fixture().keyboard;
                    touch_keyboard(ui, &ime, &dict, &kb_strings, "搜索", |_| 3);
                },
            );
        }
        compute_layout(&mut arena, 930, 1240, &theme, &fonts);
        backend.assert_min_touch_targets(&arena);
    }
}
