//! CJK kinsoku (禁则 / 避头尾) punctuation classification and grapheme-cluster
//! helpers matching Kindle Chinese/English ebook typography.

/// Characters forbidden at the start of a wrapped line (避头点 / closing punctuation).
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
