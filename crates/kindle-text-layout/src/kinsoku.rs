//! CJK kinsoku (禁则 / 避头尾) punctuation classification, GB/T 15834 / CLREQ
//! character classes, and grapheme-cluster helpers for print-grade Chinese and
//! mixed CJK/Latin typography.

/// Fine-grained typographic character class following GB/T 15834 and W3C CLREQ.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CharClass {
    /// CJK ideographs, kana, hangul, and fullwidth alphanumeric characters.
    Ideograph,
    /// Opening brackets and quotation marks (`（`, `《`, `「`, `“`, `(`, etc.).
    OpeningPunct,
    /// Closing brackets and quotation marks (`）`, `》`, `」`, `”`, `)`, etc.).
    ClosingPunct,
    /// Comma, full stop, ideographic comma, colon, semicolon, exclamation, question.
    CommaStopPunct,
    /// Middle dots (`·`, `・`, `‧`, `･`).
    MiddleDot,
    /// Two-em paired inseparable marks (`—` U+2014, `…` U+2026).
    UnbreakablePair,
    /// Latin alphabetic word characters (`A-Z`, `a-z`, Latin-1/Extended letters).
    LatinWord,
    /// ASCII decimal digits (`0-9`).
    Digit,
    /// Horizontal or vertical whitespace (` `, `\t`, `\n`, `\r`, `\u{3000}`, etc.).
    Whitespace,
    /// All other symbols, emoji, and punctuation.
    Other,
}

/// Which half of a fullwidth CJK punctuation em-box holds compressible whitespace.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SqueezeSide {
    /// Not a compressible fullwidth CJK punctuation mark.
    None,
    /// Ink sits on the right half; the leading (left) half-em is whitespace
    /// (opening brackets/quotes such as `《`, `（`, `「`, `“`).
    Leading,
    /// Ink sits on the left half; the trailing (right) half-em is whitespace
    /// (closing brackets/quotes and stops such as `》`, `）`, `”`, `，`, `。`).
    Trailing,
}

/// Classify a Unicode scalar into its GB/T 15834 / CLREQ typographic [`CharClass`].
#[inline]
pub const fn classify_char(ch: char) -> CharClass {
    let cp = ch as u32;
    // Fast path for CJK Unified Ideographs (hottest range in Chinese prose).
    if cp >= 0x4E00 && cp <= 0x9FFF {
        return CharClass::Ideograph;
    }
    if cp < 0x80 {
        return match ch {
            ' ' | '\t' | '\n' | '\r' | '\x0C' => CharClass::Whitespace,
            '0'..='9' => CharClass::Digit,
            'A'..='Z' | 'a'..='z' | '_' => CharClass::LatinWord,
            '(' | '[' | '{' => CharClass::OpeningPunct,
            ')' | ']' | '}' => CharClass::ClosingPunct,
            ',' | '.' | ';' | ':' | '!' | '?' => CharClass::CommaStopPunct,
            _ => CharClass::Other,
        };
    }
    match ch {
        '\u{3000}' | '\u{00A0}' => CharClass::Whitespace,
        '\u{2014}' | '\u{2026}' => CharClass::UnbreakablePair,
        '\u{00B7}' | '\u{30FB}' | '\u{2027}' | '\u{FF65}' => CharClass::MiddleDot,
        '\u{FF08}' // （
        | '\u{3010}' // 【
        | '\u{3008}' // 〈
        | '\u{300A}' // 《
        | '\u{300C}' // 「
        | '\u{300E}' // 『
        | '\u{3014}' // 〔
        | '\u{3016}' // 〖
        | '\u{3018}' // 〘
        | '\u{301A}' // 〚
        | '\u{2018}' // ‘
        | '\u{201C}' => CharClass::OpeningPunct,
        '\u{FF09}' // ）
        | '\u{3011}' // 】
        | '\u{3009}' // 〉
        | '\u{300B}' // 》
        | '\u{300D}' // 」
        | '\u{300F}' // 』
        | '\u{3015}' // 〕
        | '\u{3017}' // 〗
        | '\u{3019}' // 〙
        | '\u{301B}' // 〛
        | '\u{2019}' // ’
        | '\u{201D}' => CharClass::ClosingPunct,
        '\u{3001}' // 、
        | '\u{3002}' // 。
        | '\u{FF0C}' // ，
        | '\u{FF0E}' // ．
        | '\u{FF01}' // ！
        | '\u{FF1F}' // ？
        | '\u{FF1B}' // ；
        | '\u{FF1A}' => CharClass::CommaStopPunct,
        _ => {
            if matches!(
                cp,
                0x00C0..=0x00D6 | 0x00D8..=0x00F6 | 0x00F8..=0x024F | 0x1E00..=0x1EFF
            ) {
                CharClass::LatinWord
            } else if matches!(
                cp,
                0x2E80..=0x2EFF
                    | 0x3040..=0x309F
                    | 0x30A0..=0x30FF
                    | 0x3100..=0x312F
                    | 0x3400..=0x4DBF
                    | 0xAC00..=0xD7AF
                    | 0xF900..=0xFAFF
                    | 0xFF10..=0xFF19
                    | 0xFF21..=0xFF3A
                    | 0xFF41..=0xFF5A
                    | 0x20000..=0x2FA1F
            ) {
                CharClass::Ideograph
            } else {
                CharClass::Other
            }
        }
    }
}

/// Returns `true` when `(left, right)` is an indivisible paired Chinese
/// typographic symbol (`——` U+2014+U+2014 or `……` U+2026+U+2026) that must
/// never be split across a line break.
#[inline]
pub const fn is_unbreakable_pair(left: char, right: char) -> bool {
    (left == '\u{2014}' && right == '\u{2014}') || (left == '\u{2026}' && right == '\u{2026}')
}

/// Returns `true` for fullwidth CJK opening punctuation whose left half-em is
/// compressible blank space (`（【〈《「『〔〖〘〚‘“`).
#[inline]
pub const fn is_fullwidth_opening_punct(ch: char) -> bool {
    matches!(
        ch,
        '\u{FF08}' // （
            | '\u{3010}' // 【
            | '\u{3008}' // 〈
            | '\u{300A}' // 《
            | '\u{300C}' // 「
            | '\u{300E}' // 『
            | '\u{3014}' // 〔
            | '\u{3016}' // 〖
            | '\u{3018}' // 〘
            | '\u{301A}' // 〚
            | '\u{2018}' // ‘
            | '\u{201C}' // “
    )
}

/// Returns `true` for fullwidth CJK closing or stop punctuation whose right
/// half-em is compressible blank space (`）】〉》」』〕〗〙〛’”，。、；：！？．`).
#[inline]
pub const fn is_fullwidth_closing_or_stop_punct(ch: char) -> bool {
    matches!(
        ch,
        '\u{FF09}' // ）
            | '\u{3011}' // 】
            | '\u{3009}' // 〉
            | '\u{300B}' // 》
            | '\u{300D}' // 」
            | '\u{300F}' // 』
            | '\u{3015}' // 〕
            | '\u{3017}' // 〗
            | '\u{3019}' // 〙
            | '\u{301B}' // 〛
            | '\u{2019}' // ’
            | '\u{201D}' // ”
            | '\u{3001}' // 、
            | '\u{3002}' // 。
            | '\u{FF0C}' // ，
            | '\u{FF0E}' // ．
            | '\u{FF01}' // ！
            | '\u{FF1F}' // ？
            | '\u{FF1B}' // ；
            | '\u{FF1A}' // ：
    )
}

/// Returns which side of `ch`'s em-box contains compressible half-em whitespace.
#[inline]
pub const fn punct_squeeze_side(ch: char) -> SqueezeSide {
    if is_fullwidth_opening_punct(ch) {
        SqueezeSide::Leading
    } else if is_fullwidth_closing_or_stop_punct(ch) {
        SqueezeSide::Trailing
    } else {
        SqueezeSide::None
    }
}

/// Punctuation eligible for optical right-margin hanging at line end
/// (`，。、；：` per CLREQ / GB/T 15834).
#[inline]
pub const fn is_hangable_line_end(ch: char) -> bool {
    matches!(
        ch,
        '\u{FF0C}' // ，
            | '\u{3002}' // 。
            | '\u{3001}' // 、
            | '\u{FF1B}' // ；
            | '\u{FF1A}' // ：
    )
}

/// Returns `true` when `left` and `right` cross a CJK-Ideograph / Latin-or-Digit
/// boundary that warrants automatic optical spacing glue (no existing whitespace).
#[inline]
pub const fn is_cjk_latin_boundary(left: char, right: char) -> bool {
    let lc = classify_char(left);
    let rc = classify_char(right);
    matches!(
        (lc, rc),
        (CharClass::Ideograph, CharClass::LatinWord | CharClass::Digit)
            | (CharClass::LatinWord | CharClass::Digit, CharClass::Ideograph)
    )
}

/// Characters forbidden at the start of a wrapped line (避头点 / closing punctuation
/// and Japanese small kana / prolonged sound mark per JLREQ/CLREQ).
#[inline]
pub const fn is_no_line_start(ch: char) -> bool {
    matches!(
        ch,
        '\u{3001}' // 、
            | '\u{3002}' // 。
            | '\u{ff0c}' // ，
            | '\u{ff0e}' // ．
            | '\u{ff01}' // ！
            | '\u{ff1f}' // ？
            | '\u{ff1b}' // ；
            | '\u{ff1a}' // ：
            | '\u{ff09}' // ）
            | '\u{3011}' // 】
            | '\u{3009}' // 〉
            | '\u{300b}' // 》
            | '\u{300d}' // 」
            | '\u{300f}' // 』
            | '\u{3015}' // 〕
            | '\u{3017}' // 〗
            | '\u{3019}' // 〙
            | '\u{301b}' // 〛
            | '\u{2019}' // ’
            | '\u{201d}' // ”
            | '\u{2014}' // —
            | '\u{2026}' // …
            | '\u{2030}' // ‰
            | '\u{ff05}' // ％
            | '\u{00b7}' // ·
            // Japanese small hiragana (小書き平仮名)
            | '\u{3041}' // ぁ
            | '\u{3043}' // ぃ
            | '\u{3045}' // ぅ
            | '\u{3047}' // ぇ
            | '\u{3049}' // ぉ
            | '\u{3063}' // っ
            | '\u{3083}' // ゃ
            | '\u{3085}' // ゅ
            | '\u{3087}' // ょ
            | '\u{308e}' // ゎ
            // Japanese small katakana & prolonged sound mark (小書き片仮名・長音符)
            | '\u{30a1}' // ァ
            | '\u{30a3}' // ィ
            | '\u{30a5}' // ゥ
            | '\u{30a7}' // ェ
            | '\u{30a9}' // ォ
            | '\u{30c3}' // ッ
            | '\u{30e3}' // ャ
            | '\u{30e5}' // ュ
            | '\u{30e7}' // ョ
            | '\u{30ee}' // ヮ
            | '\u{30f5}' // ヵ
            | '\u{30f6}' // ヶ
            | '\u{30fc}' // ー
            | ')'
            | ']'
            | '}'
            | ','
            | '.'
            | '!'
            | '?'
            | ';'
            | ':'
            | '%'
    )
}

/// Characters forbidden at the end of a wrapped line (避尾点 / opening punctuation).
#[inline]
pub const fn is_no_line_end(ch: char) -> bool {
    matches!(
        ch,
        '\u{ff08}' // （
            | '\u{3010}' // 【
            | '\u{3008}' // 〈
            | '\u{300a}' // 《
            | '\u{300c}' // 「
            | '\u{300e}' // 『
            | '\u{3014}' // 〔
            | '\u{3016}' // 〖
            | '\u{3018}' // 〘
            | '\u{301a}' // 〚
            | '\u{2018}' // ‘
            | '\u{201c}' // “
            | '('
            | '['
            | '{'
    )
}

/// Unicode combining marks and variation selectors that must stay attached to
/// their preceding base character.
#[inline]
pub const fn is_combining_mark(ch: char) -> bool {
    let cp = ch as u32;
    // Fast short-circuit for ASCII/Latin (< 0x0300) and CJK Unified Ideographs.
    if cp < 0x0300 || (cp >= 0x4E00 && cp <= 0x9FFF) {
        return false;
    }
    matches!(
        cp,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
    )
}

/// Characters that may break between adjacent ideographs/kana/hangul/fullwidth
/// glyphs without requiring an intervening ASCII space.
#[inline]
pub const fn is_cjk_breakable(ch: char) -> bool {
    let cp = ch as u32;
    // Check CJK Unified Ideographs first (hottest range in Chinese ebooks).
    if cp >= 0x4E00 && cp <= 0x9FFF {
        return true;
    }
    if cp < 0x2E80 {
        return false;
    }
    matches!(
        cp,
        0x2E80..=0x2EFF
            | 0x3000..=0x303F
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x3400..=0x4DBF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFFEF
            | 0x20000..=0x2FA1F
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn char_classification_covers_cjk_latin_digits_and_punctuation() {
        assert_eq!(classify_char('中'), CharClass::Ideograph);
        assert_eq!(classify_char('あ'), CharClass::Ideograph);
        assert_eq!(classify_char('《'), CharClass::OpeningPunct);
        assert_eq!(classify_char('“'), CharClass::OpeningPunct);
        assert_eq!(classify_char('》'), CharClass::ClosingPunct);
        assert_eq!(classify_char('”'), CharClass::ClosingPunct);
        assert_eq!(classify_char('，'), CharClass::CommaStopPunct);
        assert_eq!(classify_char('。'), CharClass::CommaStopPunct);
        assert_eq!(classify_char('·'), CharClass::MiddleDot);
        assert_eq!(classify_char('—'), CharClass::UnbreakablePair);
        assert_eq!(classify_char('…'), CharClass::UnbreakablePair);
        assert_eq!(classify_char('A'), CharClass::LatinWord);
        assert_eq!(classify_char('é'), CharClass::LatinWord);
        assert_eq!(classify_char('7'), CharClass::Digit);
        assert_eq!(classify_char(' '), CharClass::Whitespace);
        assert_eq!(classify_char('\u{3000}'), CharClass::Whitespace);
        assert_eq!(classify_char('#'), CharClass::Other);
    }

    #[test]
    fn unbreakable_pairs_and_squeeze_sides_and_boundaries() {
        assert!(is_unbreakable_pair('\u{2014}', '\u{2014}'));
        assert!(is_unbreakable_pair('\u{2026}', '\u{2026}'));
        assert!(!is_unbreakable_pair('\u{2014}', '\u{2026}'));
        assert!(!is_unbreakable_pair('-', '-'));

        assert_eq!(punct_squeeze_side('《'), SqueezeSide::Leading);
        assert_eq!(punct_squeeze_side('“'), SqueezeSide::Leading);
        assert_eq!(punct_squeeze_side('》'), SqueezeSide::Trailing);
        assert_eq!(punct_squeeze_side('”'), SqueezeSide::Trailing);
        assert_eq!(punct_squeeze_side('，'), SqueezeSide::Trailing);
        assert_eq!(punct_squeeze_side('('), SqueezeSide::None);
        assert_eq!(punct_squeeze_side('中'), SqueezeSide::None);

        assert!(is_hangable_line_end('，'));
        assert!(is_hangable_line_end('。'));
        assert!(is_hangable_line_end('、'));
        assert!(is_hangable_line_end('；'));
        assert!(is_hangable_line_end('：'));
        assert!(!is_hangable_line_end('？'));
        assert!(!is_hangable_line_end('》'));

        assert!(is_cjk_latin_boundary('中', 'A'));
        assert!(is_cjk_latin_boundary('A', '中'));
        assert!(is_cjk_latin_boundary('第', '3'));
        assert!(is_cjk_latin_boundary('9', '章'));
        assert!(!is_cjk_latin_boundary('中', '文'));
        assert!(!is_cjk_latin_boundary('A', '3'));
        assert!(!is_cjk_latin_boundary('，', 'A'));
        assert!(!is_cjk_latin_boundary(' ', '中'));
    }

    #[test]
    fn japanese_small_kana_and_prolonged_mark_are_no_line_start() {
        let forbidden = "ぁぃぅぇぉっゃゅょゎァィゥェォッャュョヮヶヵー";
        for ch in forbidden.chars() {
            assert!(
                is_no_line_start(ch),
                "expected Japanese small kana {ch:?} (U+{:04X}) to be forbidden at line start",
                ch as u32
            );
        }
        // Regular kana remain allowed at line start.
        for ch in "あいうえおつやゆよわアイウエオツヤユヨワ".chars() {
            assert!(
                !is_no_line_start(ch),
                "regular kana {ch:?} should be allowed at line start"
            );
        }
    }
}

