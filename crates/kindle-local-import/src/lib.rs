//! Zero-external-dependency bounded TXT, EPUB spine, and CBZ comic archive
//! import helpers built on `kindle_hw::archive_guard`.
//!
//! Designed so text and comic Kindle readers share identical safe path
//! validation, natural numeric page sorting, UTF-8/BOM decoding, Chinese &
//! English TXT chapter splitting, and lightweight EPUB `container.xml` + OPF
//! `<manifest>`/`<spine>` extraction without pulling in regex or XML crates.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;

use kindle_hw::archive_guard::{
    ArchiveGuardError, decode_text_with_bom, resolve_archive_href, validate_archive_member_name,
};

pub const DEFAULT_FALLBACK_CHUNK_CHARS: usize = 4_000;
pub const DEFAULT_MAX_CBZ_PAGES: usize = 2_000;
pub const DEFAULT_MAX_CHAPTERS: usize = 10_000;
pub const DEFAULT_MAX_MEMBER_NAME_LEN: usize = 512;
pub const DEFAULT_MAX_TXT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportError {
    Archive(ArchiveGuardError),
    TooManyEntries { limit: usize },
    InvalidEpub(&'static str),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Archive(err) => write!(f, "{err}"),
            Self::TooManyEntries { limit } => {
                write!(f, "archive exceeds maximum entry limit ({limit})")
            }
            Self::InvalidEpub(msg) => write!(f, "invalid EPUB metadata: {msg}"),
        }
    }
}

impl std::error::Error for ImportError {}

impl From<ArchiveGuardError> for ImportError {
    fn from(err: ArchiveGuardError) -> Self {
        Self::Archive(err)
    }
}

/// Decode raw TXT bytes (UTF-8 / UTF-16LE / UTF-16BE with BOM) via
/// `kindle_hw::archive_guard::decode_text_with_bom`.
pub fn decode_txt_bytes(bytes: &[u8]) -> Result<String, ImportError> {
    decode_text_with_bom(bytes, DEFAULT_MAX_TXT_BYTES, false).map_err(ImportError::from)
}

struct LineSpan {
    start: usize,
    end: usize,
}

struct LineSpans<'a> {
    text: &'a str,
    cursor: usize,
}

impl<'a> LineSpans<'a> {
    #[inline]
    fn new(text: &'a str) -> Self {
        Self { text, cursor: 0 }
    }
}

impl Iterator for LineSpans<'_> {
    type Item = LineSpan;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let len = self.text.len();
        if self.cursor >= len {
            return None;
        }
        let start = self.cursor;
        let bytes = self.text.as_bytes();
        let (end, next_cursor) = match self.text[start..].find('\n') {
            Some(rel) => {
                let nl = start + rel;
                if nl > start && bytes[nl - 1] == b'\r' {
                    (nl - 1, nl + 1)
                } else {
                    (nl, nl + 1)
                }
            }
            None => (len, len),
        };
        self.cursor = next_cursor;
        Some(LineSpan { start, end })
    }
}

#[inline]
fn extend_body_range(range: &mut Option<(usize, usize)>, span: &LineSpan) {
    if let Some((_, end)) = range {
        *end = span.end;
    } else if span.start < span.end {
        *range = Some((span.start, span.end));
    }
}

fn extract_body_from_span(text: &str, body_start: usize, body_end: usize) -> String {
    let slice = &text[body_start..body_end];
    if !slice.contains("\r\n") {
        return slice.to_string();
    }
    let mut out = String::with_capacity(slice.len());
    let mut rest = slice;
    while let Some(pos) = rest.find("\r\n") {
        out.push_str(&rest[..pos]);
        out.push('\n');
        rest = &rest[pos + 2..];
    }
    out.push_str(rest);
    out
}

/// Zero-copy chapter span indexing directly into the source TXT buffer by UTF-8
/// byte offsets, avoiding 2x RAM string duplication on large novels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxtChapterSpan {
    pub title: String,
    pub body_start: usize,
    pub body_end: usize,
}

impl TxtChapterSpan {
    /// Borrow this chapter's raw body slice directly from `source` without allocation.
    #[inline]
    pub fn body<'a>(&self, source: &'a str) -> &'a str {
        &source[self.body_start..self.body_end]
    }
}

/// Index plain-text chapters into zero-copy byte-offset [`TxtChapterSpan`]s.
///
/// Recognizes Chinese chapter headings (`第...章/回/节/卷/部/篇/集`), bracketed
/// headings (`【第一章】`), standalone structural headings (`序章`/`楔子`/`番外`/`尾声`),
/// English numeric and Roman-numeral headings (`Chapter 3`, `Chapter IV`), and
/// numbered headings (`001. 标题`), falling back to fixed-size character chunks
/// when no headings are detected.
pub fn index_txt_chapters(text: &str) -> Vec<TxtChapterSpan> {
    let mut chapters: Vec<TxtChapterSpan> = Vec::new();
    let mut current_title: Option<&str> = None;
    let mut body_range: Option<(usize, usize)> = None;

    for span in LineSpans::new(text) {
        let raw_line = &text[span.start..span.end];
        let mut heading: Option<&str> = None;
        if chapters.len() < DEFAULT_MAX_CHAPTERS {
            let trimmed = raw_line.trim();
            if is_chapter_heading(trimmed) {
                heading = Some(trimmed);
            }
        }

        if let Some(trimmed) = heading {
            if let Some(title) = current_title.take() {
                let (s, e) = body_range.take().unwrap_or((span.start, span.start));
                chapters.push(TxtChapterSpan {
                    title: title.to_string(),
                    body_start: s,
                    body_end: e,
                });
            } else if let Some((s, e)) = body_range.take()
                && !text[s..e].trim().is_empty()
            {
                chapters.push(TxtChapterSpan {
                    title: "序言".to_string(),
                    body_start: s,
                    body_end: e,
                });
            }
            current_title = Some(trimmed);
        } else {
            extend_body_range(&mut body_range, &span);
        }
    }

    if let Some(title) = current_title {
        let (s, e) = body_range.unwrap_or((text.len(), text.len()));
        chapters.push(TxtChapterSpan {
            title: title.to_string(),
            body_start: s,
            body_end: e,
        });
    } else if !chapters.is_empty() {
        if let Some((s, e)) = body_range
            && !text[s..e].trim().is_empty()
        {
            chapters.push(TxtChapterSpan {
                title: "正文".to_string(),
                body_start: s,
                body_end: e,
            });
        }
    } else {
        // Fallback: split into fixed-size chunks on line boundaries.
        let mut chunk_range: Option<(usize, usize)> = None;
        let mut count = 0usize;
        let mut idx = 1usize;
        for span in LineSpans::new(text) {
            let line = &text[span.start..span.end];
            let line_chars = line.chars().count();
            if count > 0 && count + line_chars > DEFAULT_FALLBACK_CHUNK_CHARS {
                let (s, e) = chunk_range.take().unwrap_or((span.start, span.start));
                chapters.push(TxtChapterSpan {
                    title: format!("第 {idx} 节"),
                    body_start: s,
                    body_end: e,
                });
                idx += 1;
                count = 0;
            }
            extend_body_range(&mut chunk_range, &span);
            count += line_chars;
        }
        let has_non_ws = chunk_range.is_some_and(|(s, e)| !text[s..e].trim().is_empty());
        if has_non_ws || chapters.is_empty() {
            let (s, e) = chunk_range.unwrap_or((0, 0));
            chapters.push(TxtChapterSpan {
                title: if idx == 1 {
                    "正文".to_string()
                } else {
                    format!("第 {idx} 节")
                },
                body_start: s,
                body_end: e,
            });
        }
    }

    chapters
}

/// Split plain text into `(title, body)` chapters with CRLF normalization.
///
/// For zero-copy indexing without duplicating the novel text in RAM, prefer
/// [`index_txt_chapters`].
pub fn split_txt_chapters(text: &str) -> Vec<(String, String)> {
    index_txt_chapters(text)
        .into_iter()
        .map(|span| {
            let body = extract_body_from_span(text, span.body_start, span.body_end);
            (span.title, body)
        })
        .collect()
}

#[inline]
const fn is_chinese_numeral(ch: char) -> bool {
    matches!(
        ch,
        '零' | '〇' | '一' | '二' | '三' | '四' | '五' | '六' | '七' | '八' | '九'
            | '十' | '百' | '千' | '万' | '两'
            | '壹' | '贰' | '叁' | '肆' | '伍' | '陆' | '柒' | '捌' | '玖'
            | '拾' | '佰' | '仟'
    )
}

#[inline]
const fn is_roman_numeral_byte(b: u8) -> bool {
    matches!(
        b,
        b'I' | b'V' | b'X' | b'L' | b'C' | b'D' | b'M' | b'i' | b'v' | b'x' | b'l' | b'c' | b'd' | b'm'
    )
}

fn is_chinese_di_heading(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('第') else {
        return false;
    };
    let mut digits = 0usize;
    for ch in rest.chars() {
        if ch.is_ascii_digit() || is_chinese_numeral(ch) {
            digits += 1;
        } else {
            return digits > 0 && matches!(ch, '章' | '回' | '节' | '卷' | '部' | '篇' | '集');
        }
    }
    false
}

fn is_special_chinese_heading(s: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "序章", "序言", "序幕", "楔子", "引子", "前言", "番外", "尾声", "后记", "终章",
    ];
    for &prefix in PREFIXES {
        if let Some(rest) = s.strip_prefix(prefix) {
            let Some(next) = rest.chars().next() else {
                return true;
            };
            if next.is_whitespace()
                || next.is_ascii_digit()
                || is_chinese_numeral(next)
                || matches!(
                    next,
                    ':' | '：' | '·' | '-' | '—' | '(' | '（' | '[' | '【' | '、' | '.'
                )
            {
                return true;
            }
        }
    }
    false
}

fn is_numbered_heading(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut digits = 0usize;
    while digits < bytes.len() && bytes[digits].is_ascii_digit() {
        digits += 1;
    }
    if digits == 0 || digits > 5 {
        return false;
    }
    let rest = &s[digits..];
    let after_sep = if let Some(r) = rest.strip_prefix('.') {
        // Reject decimal numbers like "3.14".
        if r.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            return false;
        }
        r
    } else if let Some(r) = rest.strip_prefix('、') {
        r
    } else if let Some(r) = rest.strip_prefix('．') {
        r
    } else {
        return false;
    };
    let title = after_sep.trim_start();
    !title.is_empty()
}

fn is_chapter_heading(line: &str) -> bool {
    let bytes = line.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if bytes.len() > 60 * 4 || line.chars().count() > 60 {
        return false;
    }

    // Unwrap decorative fullwidth/ASCII brackets such as `【第一章】` or `[第一章 开始]`.
    if let Some(inner) = line.strip_prefix('【') {
        let content = inner
            .split_once('】')
            .map_or(inner, |(inside, _)| inside)
            .trim();
        return !content.is_empty()
            && (is_chinese_di_heading(content)
                || is_special_chinese_heading(content)
                || is_numbered_heading(content));
    }
    if first == b'['
        && let Some((inside, _)) = line[1..].split_once(']')
    {
        let content = inside.trim();
        if !content.is_empty()
            && (is_chinese_di_heading(content) || is_special_chinese_heading(content))
        {
            return true;
        }
    }

    if first == 0xE7 && is_chinese_di_heading(line) {
        return true;
    }
    if first >= 0x80 && is_special_chinese_heading(line) {
        return true;
    }
    if first.is_ascii_digit() && is_numbered_heading(line) {
        return true;
    }
    if first == b'c' || first == b'C' {
        if bytes.len() < 8 || !bytes[..7].eq_ignore_ascii_case(b"chapter") {
            return false;
        }
        let rest = line[7..].trim_start();
        let rb = rest.as_bytes();
        let Some(&r0) = rb.first() else {
            return false;
        };
        if r0.is_ascii_digit() {
            return true;
        }
        // Match Roman numeral chapter headings (`Chapter I`, `Chapter IV: Dawn`, `CHAPTER XII`).
        let mut rlen = 0usize;
        while rlen < rb.len() && is_roman_numeral_byte(rb[rlen]) {
            rlen += 1;
        }
        if rlen > 0 && rlen <= 12 {
            let boundary_ok = match rb.get(rlen).copied() {
                None => true,
                Some(b) => !b.is_ascii_alphabetic(),
            };
            if boundary_ok {
                return true;
            }
        }
    }
    false
}

/// Returns `true` if `member_name` has a supported raster comic page extension.
pub fn is_comic_image_member(member_name: &str) -> bool {
    let b = member_name.as_bytes();
    let len = b.len();
    if len >= 4 && b[len - 4] == b'.' {
        let ext = &b[len - 3..];
        return ext.eq_ignore_ascii_case(b"jpg")
            || ext.eq_ignore_ascii_case(b"png")
            || ext.eq_ignore_ascii_case(b"gif");
    }
    if len >= 5 && b[len - 5] == b'.' {
        let ext = &b[len - 4..];
        return ext.eq_ignore_ascii_case(b"jpeg") || ext.eq_ignore_ascii_case(b"webp");
    }
    false
}

/// Natural numeric-aware string comparator (`page2.jpg` < `page10.jpg`).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let (mut i, mut j) = (0usize, 0usize);
    while i < ab.len() && j < bb.len() {
        if ab[i].is_ascii_digit() && bb[j].is_ascii_digit() {
            let mut ai = i;
            while ai < ab.len() && ab[ai].is_ascii_digit() {
                ai += 1;
            }
            let mut bj = j;
            while bj < bb.len() && bb[bj].is_ascii_digit() {
                bj += 1;
            }
            let a_trim = &a[i..ai].trim_start_matches('0');
            let b_trim = &b[j..bj].trim_start_matches('0');
            match a_trim.len().cmp(&b_trim.len()).then_with(|| a_trim.cmp(b_trim)) {
                Ordering::Equal => {}
                ord => return ord,
            }
            i = ai;
            j = bj;
        } else {
            let ca = ab[i].to_ascii_lowercase();
            let cb = bb[j].to_ascii_lowercase();
            match ca.cmp(&cb) {
                Ordering::Equal => {
                    i += 1;
                    j += 1;
                }
                ord => return ord,
            }
        }
    }
    ab.len().cmp(&bb.len())
}

/// Validate, filter (skipping hidden files and `__MACOSX/`), and naturally sort
/// CBZ/ZIP comic image member names under `max_pages`.
pub fn filter_and_sort_cbz_entries<S: AsRef<str>>(
    raw_names: impl IntoIterator<Item = S>,
    max_pages: usize,
) -> Result<Vec<String>, ImportError> {
    let mut pages = Vec::new();
    for raw in raw_names {
        let name = raw.as_ref();
        if name.ends_with('/') {
            continue;
        }
        validate_archive_member_name(name, DEFAULT_MAX_MEMBER_NAME_LEN)?;
        if name
            .split('/')
            .any(|seg| seg.starts_with('.') || seg == "__MACOSX")
        {
            continue;
        }
        if !is_comic_image_member(name) {
            continue;
        }
        if pages.len() >= max_pages {
            return Err(ImportError::TooManyEntries { limit: max_pages });
        }
        pages.push(name.to_string());
    }
    pages.sort_by(|a, b| natural_cmp(a, b));
    Ok(pages)
}

/// Strip all XML `<!-- ... -->` comments from `xml`.
pub fn strip_xml_comments(xml: &str) -> String {
    strip_xml_comments_cow(xml).into_owned()
}

fn strip_xml_comments_cow(xml: &str) -> Cow<'_, str> {
    let Some(first) = xml.find("<!--") else {
        return Cow::Borrowed(xml);
    };
    let mut out = String::with_capacity(xml.len());
    out.push_str(&xml[..first]);
    let mut scan = first + 4;
    while scan < xml.len() {
        let Some(end_rel) = xml[scan..].find("-->") else {
            // Unclosed comment runs to EOF.
            break;
        };
        scan += end_rel + 3;
        match xml[scan..].find("<!--") {
            Some(next_rel) => {
                out.push_str(&xml[scan..scan + next_rel]);
                scan += next_rel + 4;
            }
            None => {
                out.push_str(&xml[scan..]);
                break;
            }
        }
    }
    Cow::Owned(out)
}

/// Decode standard XML predefined entities (`&amp;`, `&lt;`, `&gt;`, `&quot;`,
/// `&apos;`) and decimal/hexadecimal numeric character references (`&#...;`,
/// `&#x...;`) in a single non-recursive pass.
pub fn decode_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut scan = 0usize;
    while let Some(amp_rel) = input[scan..].find('&') {
        let amp = scan + amp_rel;
        out.push_str(&input[scan..amp]);
        let after_amp = amp + 1;
        let Some(semi_rel) = input[after_amp..].find(';') else {
            out.push_str(&input[amp..]);
            return out;
        };
        // Limit entity length so a stray '&' without a close ';' doesn't swallow text.
        if semi_rel == 0 || semi_rel > 16 {
            out.push('&');
            scan = after_amp;
            continue;
        }
        let entity = &input[after_amp..after_amp + semi_rel];
        let decoded: Option<char> = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if entity.starts_with('#') => {
                let num = &entity[1..];
                let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X'))
                {
                    u32::from_str_radix(hex, 16).ok()
                } else {
                    num.parse::<u32>().ok()
                };
                code.and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(ch) = decoded {
            out.push(ch);
            scan = after_amp + semi_rel + 1;
        } else {
            out.push('&');
            scan = after_amp;
        }
    }
    out.push_str(&input[scan..]);
    out
}

/// Extract the `full-path` attribute of the first `<rootfile ...>` in EPUB
/// `META-INF/container.xml` and validate it as a safe archive member path.
pub fn parse_epub_container_opf_path(container_xml: &str) -> Result<String, ImportError> {
    let cleaned = strip_xml_comments_cow(container_xml);
    let container_xml = cleaned.as_ref();
    let mut scan = 0usize;
    let pos = loop {
        let off = container_xml[scan..]
            .find("<rootfile")
            .ok_or(ImportError::InvalidEpub("missing rootfile element"))?;
        let candidate = scan + off;
        let after = candidate + "<rootfile".len();
        if container_xml
            .as_bytes()
            .get(after)
            .is_some_and(|b| b.is_ascii_whitespace())
        {
            break candidate;
        }
        scan = after;
    };
    let tag_end = container_xml[pos..]
        .find('>')
        .map(|off| pos + off)
        .ok_or(ImportError::InvalidEpub("unterminated rootfile element"))?;
    let tag = &container_xml[pos..tag_end];
    let raw_path = extract_xml_attr(tag, "full-path")
        .ok_or(ImportError::InvalidEpub("missing full-path attribute"))?;
    validate_archive_member_name(&raw_path, DEFAULT_MAX_MEMBER_NAME_LEN)?;
    Ok(raw_path)
}

/// Reading progression direction declared on an EPUB `<spine>`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EpubReadingDirection {
    #[default]
    Default,
    Ltr,
    Rtl,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpubSpine {
    pub title: Option<String>,
    pub creator: Option<String>,
    pub description: Option<String>,
    /// Archive-relative normalized paths in linear reading order (`linear="no"` excluded).
    pub spine_paths: Vec<String>,
    /// Archive-relative normalized paths for spine entries marked `linear="no"`.
    pub non_linear_paths: Vec<String>,
    /// Archive-relative normalized path to the cover image, if discovered via
    /// EPUB 3 `properties="... cover-image ..."` or EPUB 2 `<meta name="cover" ...>`.
    pub cover_path: Option<String>,
    /// Reading progression direction from `<spine page-progression-direction="...">`.
    pub reading_direction: EpubReadingDirection,
}

/// Parse EPUB OPF XML metadata (`dc:title`, `dc:creator`, `dc:description`),
/// cover image href, `page-progression-direction`, and `<manifest>` / `<spine>`
/// reading-order archive paths resolved relative to `opf_path`.
pub fn parse_epub_opf_spine(opf_path: &str, opf_xml: &str) -> Result<EpubSpine, ImportError> {
    let cleaned = strip_xml_comments_cow(opf_xml);
    let opf_xml = cleaned.as_ref();

    let title = extract_tag_text(opf_xml, "dc:title").or_else(|| extract_tag_text(opf_xml, "title"));
    let creator =
        extract_tag_text(opf_xml, "dc:creator").or_else(|| extract_tag_text(opf_xml, "creator"));
    let description = extract_tag_text(opf_xml, "dc:description")
        .or_else(|| extract_tag_text(opf_xml, "description"));

    let mut manifest: HashMap<String, String> = HashMap::new();
    let mut cover_href_from_props: Option<String> = None;
    let mut scan = 0usize;
    while let Some(off) = opf_xml[scan..].find("<item") {
        let start = scan + off;
        let after = start + 5;
        if opf_xml
            .as_bytes()
            .get(after)
            .is_some_and(|b| b.is_ascii_whitespace())
        {
            let Some(end_off) = opf_xml[after..].find('>') else {
                break;
            };
            let attrs = &opf_xml[after..after + end_off];
            if let (Some(id), Some(href)) =
                (extract_xml_attr(attrs, "id"), extract_xml_attr(attrs, "href"))
            {
                if cover_href_from_props.is_none()
                    && let Some(props) = extract_xml_attr(attrs, "properties")
                    && props.split_ascii_whitespace().any(|tok| tok == "cover-image")
                {
                    cover_href_from_props = Some(href.clone());
                }
                manifest.insert(id, href);
            }
            scan = after + end_off + 1;
        } else {
            scan = after;
        }
    }

    // EPUB 2 cover fallback: `<meta name="cover" content="<manifest-id>"/>`.
    let mut cover_id_from_meta: Option<String> = None;
    if cover_href_from_props.is_none() {
        let mut meta_scan = 0usize;
        while let Some(off) = opf_xml[meta_scan..].find("<meta") {
            let start = meta_scan + off;
            let after = start + 5;
            if opf_xml
                .as_bytes()
                .get(after)
                .is_some_and(|b| b.is_ascii_whitespace())
            {
                let Some(end_off) = opf_xml[after..].find('>') else {
                    break;
                };
                let attrs = &opf_xml[after..after + end_off];
                if let Some(name) = extract_xml_attr(attrs, "name")
                    && name.eq_ignore_ascii_case("cover")
                    && let Some(content) = extract_xml_attr(attrs, "content")
                    && !content.is_empty()
                {
                    cover_id_from_meta = Some(content);
                    break;
                }
                meta_scan = after + end_off + 1;
            } else {
                meta_scan = after;
            }
        }
    }

    let cover_path = if let Some(href) = cover_href_from_props {
        Some(resolve_archive_href(
            opf_path,
            &href,
            DEFAULT_MAX_MEMBER_NAME_LEN,
        )?)
    } else if let Some(cover_id) = cover_id_from_meta
        && let Some(href) = manifest.get(&cover_id)
    {
        Some(resolve_archive_href(
            opf_path,
            href,
            DEFAULT_MAX_MEMBER_NAME_LEN,
        )?)
    } else {
        None
    };

    // Detect `<spine page-progression-direction="rtl|ltr">`.
    let mut reading_direction = EpubReadingDirection::Default;
    let mut spine_scan = 0usize;
    while let Some(off) = opf_xml[spine_scan..].find("<spine") {
        let start = spine_scan + off;
        let after = start + 6;
        let boundary = opf_xml.as_bytes().get(after).copied();
        if matches!(boundary, Some(b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n')) {
            if let Some(end_off) = opf_xml[after..].find('>') {
                let attrs = &opf_xml[after..after + end_off];
                if let Some(dir) = extract_xml_attr(attrs, "page-progression-direction") {
                    if dir.eq_ignore_ascii_case("rtl") {
                        reading_direction = EpubReadingDirection::Rtl;
                    } else if dir.eq_ignore_ascii_case("ltr") {
                        reading_direction = EpubReadingDirection::Ltr;
                    }
                }
            }
            break;
        }
        spine_scan = after;
    }

    let mut spine_paths = Vec::new();
    let mut non_linear_paths = Vec::new();
    let mut scan = 0usize;
    while let Some(off) = opf_xml[scan..].find("<itemref") {
        let start = scan + off;
        let after = start + 8;
        if !opf_xml
            .as_bytes()
            .get(after)
            .is_some_and(|b| b.is_ascii_whitespace())
        {
            scan = after;
            continue;
        }
        let Some(end_off) = opf_xml[after..].find('>') else {
            break;
        };
        let attrs = &opf_xml[after..after + end_off];
        if let Some(idref) = extract_xml_attr(attrs, "idref")
            && let Some(href) = manifest.get(&idref)
        {
            let resolved = resolve_archive_href(opf_path, href, DEFAULT_MAX_MEMBER_NAME_LEN)?;
            let is_non_linear = extract_xml_attr(attrs, "linear")
                .is_some_and(|val| val.eq_ignore_ascii_case("no"));
            if is_non_linear {
                non_linear_paths.push(resolved);
            } else {
                spine_paths.push(resolved);
            }
        }
        scan = after + end_off + 1;
    }

    Ok(EpubSpine {
        title,
        creator,
        description,
        spine_paths,
        non_linear_paths,
        cover_path,
        reading_direction,
    })
}

/// Entry extracted from an EPUB 2 NCX (`toc.ncx`) navigation map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpubTocEntry {
    pub label: String,
    /// Archive-relative normalized path (with any `#fragment` preserved).
    pub href: String,
    pub play_order: Option<u32>,
}

/// Parse EPUB NCX `<navPoint>` entries with comment stripping and XML entity
/// decoding, resolving `content/@src` safely relative to `ncx_path`.
pub fn parse_epub_ncx_toc(ncx_path: &str, ncx_xml: &str) -> Result<Vec<EpubTocEntry>, ImportError> {
    let cleaned = strip_xml_comments_cow(ncx_xml);
    let xml = cleaned.as_ref();
    let mut entries = Vec::new();
    let mut scan = 0usize;

    while let Some(off) = xml[scan..].find("<navPoint") {
        if entries.len() >= DEFAULT_MAX_CHAPTERS {
            return Err(ImportError::TooManyEntries {
                limit: DEFAULT_MAX_CHAPTERS,
            });
        }
        let start = scan + off;
        let after = start + 9;
        let boundary = xml.as_bytes().get(after).copied();
        if !matches!(boundary, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n')) {
            scan = after;
            continue;
        }
        let Some(gt_rel) = xml[after..].find('>') else {
            break;
        };
        let open_attrs = &xml[after..after + gt_rel];
        let play_order = extract_xml_attr(open_attrs, "playOrder").and_then(|v| v.parse::<u32>().ok());
        let body_start = after + gt_rel + 1;

        // Scope this navPoint up to the next nested `<navPoint` or closing `</navPoint>`.
        let next_open = xml[body_start..].find("<navPoint");
        let next_close = xml[body_start..].find("</navPoint>");
        let section_len = match (next_open, next_close) {
            (Some(o), Some(c)) => o.min(c),
            (Some(o), None) => o,
            (None, Some(c)) => c,
            (None, None) => xml.len() - body_start,
        };
        let section = &xml[body_start..body_start + section_len];

        let label = extract_tag_text(section, "text").unwrap_or_default();
        if let Some(content_off) = section.find("<content") {
            let cafter = content_off + 8;
            if let Some(cend) = section[cafter..].find('>') {
                let cattrs = &section[cafter..cafter + cend];
                if let Some(raw_src) = extract_xml_attr(cattrs, "src") {
                    let (path_part, frag) = match raw_src.split_once('#') {
                        Some((p, f)) => (p, Some(f)),
                        None => (raw_src.as_str(), None),
                    };
                    let mut resolved =
                        resolve_archive_href(ncx_path, path_part, DEFAULT_MAX_MEMBER_NAME_LEN)?;
                    if let Some(f) = frag
                        && !f.is_empty()
                    {
                        resolved.push('#');
                        resolved.push_str(f);
                    }
                    if !label.is_empty() {
                        entries.push(EpubTocEntry {
                            label,
                            href: resolved,
                            play_order,
                        });
                    }
                }
            }
        }
        scan = body_start + section_len;
    }

    Ok(entries)
}

fn extract_xml_attr(attrs: &str, name: &str) -> Option<String> {
    let mut search = 0usize;
    while let Some(off) = attrs[search..].find(name) {
        let pos = search + off;
        let left_ok = pos == 0 || attrs.as_bytes()[pos - 1].is_ascii_whitespace();
        let after = pos + name.len();
        search = after;
        if !left_ok {
            continue;
        }
        let rest = attrs[after..].trim_start();
        let Some(after_eq) = rest.strip_prefix('=') else {
            continue;
        };
        let val = after_eq.trim_start();
        let quote = val.as_bytes().first().copied()?;
        if quote != b'"' && quote != b'\'' {
            continue;
        }
        let inner = &val[1..];
        let end = inner.find(quote as char)?;
        return Some(decode_xml_entities(&inner[..end]));
    }
    None
}

fn extract_tag_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut scan = 0usize;
    while let Some(off) = xml[scan..].find(&open) {
        let pos = scan + off;
        let after = pos + open.len();
        let boundary = xml.as_bytes().get(after).copied();
        if !matches!(boundary, Some(b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n')) {
            scan = after;
            continue;
        }
        let gt = xml[after..].find('>')? + after;
        if xml.as_bytes()[gt - 1] == b'/' {
            scan = gt + 1;
            continue;
        }
        let end = xml[gt + 1..].find(&close)? + gt + 1;
        let decoded = decode_xml_entities(&xml[gt + 1..end]);
        let text = decoded.trim();
        return (!text.is_empty()).then(|| text.to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn txt_splitter_detects_chinese_and_english_chapters() {
        let txt = "简介文字\n第一章 开始\n第一段\n第二章 继续\n第二段\nChapter 3 End\n结尾";
        let chapters = split_txt_chapters(txt);
        assert_eq!(chapters.len(), 4);
        assert_eq!(chapters[0].0, "序言");
        assert_eq!(chapters[0].1, "简介文字");
        assert_eq!(chapters[1].0, "第一章 开始");
        assert_eq!(chapters[1].1, "第一段");
        assert_eq!(chapters[2].0, "第二章 继续");
        assert_eq!(chapters[2].1, "第二段");
        assert_eq!(chapters[3].0, "Chapter 3 End");
        assert_eq!(chapters[3].1, "结尾");
    }

    #[test]
    fn txt_splitter_handles_crlf_empty_lines_and_fallback_chunks() {
        // CRLF normalization must match LF output identically, preserving lone '\r'.
        let lf = "序言首行\n\n第一章 启程\n\n  第一段\n\n  第二段\r行尾\n\nCHAPTER 2  Next\n结尾\n";
        let crlf =
            "序言首行\r\n\r\n第一章 启程\r\n\r\n  第一段\r\n\r\n  第二段\r行尾\r\n\r\nCHAPTER 2  Next\r\n结尾\r\n";
        let ch_lf = split_txt_chapters(lf);
        let ch_crlf = split_txt_chapters(crlf);
        assert_eq!(ch_lf, ch_crlf);
        assert_eq!(ch_lf.len(), 3);
        assert_eq!(ch_lf[0], ("序言".to_string(), "序言首行\n".to_string()));
        assert_eq!(
            ch_lf[1],
            ("第一章 启程".to_string(), "  第一段\n\n  第二段\r行尾\n".to_string())
        );
        assert_eq!(ch_lf[2], ("CHAPTER 2  Next".to_string(), "结尾".to_string()));

        // Empty input produces a single empty "正文" chapter.
        assert_eq!(split_txt_chapters(""), vec![("正文".to_string(), String::new())]);

        // Fallback chunking when no chapter headings exist (both LF and CRLF).
        let para = "秋风起时，庭院里的老槐树落下一地枯黄的叶子。";
        let no_headings_lf = vec![para; 300].join("\n");
        let no_headings_crlf = vec![para; 300].join("\r\n");
        let chunks_lf = split_txt_chapters(&no_headings_lf);
        let chunks_crlf = split_txt_chapters(&no_headings_crlf);
        assert!(chunks_lf.len() >= 2);
        assert_eq!(chunks_lf, chunks_crlf);
        assert_eq!(chunks_lf[0].0, "第 1 节");
        assert_eq!(chunks_lf[1].0, "第 2 节");
    }

    #[test]
    fn heading_and_comic_extension_fast_paths_handle_edge_cases() {
        assert!(is_chapter_heading("第一章 开始"));
        assert!(is_chapter_heading("第拾贰回 风雪山神庙"));
        assert!(is_chapter_heading("Chapter 12: End"));
        assert!(is_chapter_heading("CHAPTER1"));
        assert!(!is_chapter_heading(""));
        assert!(!is_chapter_heading("第章"));
        assert!(!is_chapter_heading("第一个人走进房间"));
        assert!(!is_chapter_heading("Chapter One"));
        assert!(!is_chapter_heading("chapter"));
        // Over 60 chars must be rejected even if prefixed properly.
        let long_cn = format!("第一章 {}", "甲".repeat(60));
        assert!(!is_chapter_heading(&long_cn));
        let long_en = format!("Chapter 1 {}", "a".repeat(60));
        assert!(!is_chapter_heading(&long_en));

        assert!(is_comic_image_member("page1.JPG"));
        assert!(is_comic_image_member("dir/page2.Jpeg"));
        assert!(is_comic_image_member("001.pNg"));
        assert!(is_comic_image_member("a.WeBp"));
        assert!(is_comic_image_member(".gif"));
        assert!(!is_comic_image_member("jpg"));
        assert!(!is_comic_image_member("a.jpeg.txt"));
        assert!(!is_comic_image_member(""));
    }

    #[test]
    fn cbz_filter_skips_macos_junk_and_sorts_naturally() {
        let pages = filter_and_sort_cbz_entries(
            [
                "__MACOSX/._page1.jpg",
                "ch1/page10.jpg",
                "ch1/page2.jpg",
                "ch1/page1.png",
                "ch1/.hidden.jpg",
                "ch1/notes.txt",
            ],
            DEFAULT_MAX_CBZ_PAGES,
        )
        .unwrap();
        assert_eq!(pages, vec!["ch1/page1.png", "ch1/page2.jpg", "ch1/page10.jpg"]);
    }

    #[test]
    fn epub_container_and_opf_spine_resolve_safe_relative_paths() {
        let container = r#"<?xml version="1.0"?>
        <container><rootfiles>
          <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
        </rootfiles></container>"#;
        let opf_path = parse_epub_container_opf_path(container).unwrap();
        assert_eq!(opf_path, "OEBPS/content.opf");

        let opf = r#"<package>
          <metadata>
            <dc:title>三体</dc:title>
            <dc:creator>刘慈欣</dc:creator>
            <dc:description>  地球往事三部曲第一部  </dc:description>
          </metadata>
          <manifest>
            <item id="c1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>
            <item id="c2" href="text/ch2.xhtml" media-type="application/xhtml+xml"/>
          </manifest>
          <spine><itemref idref="c1"/><itemref idref="c2"/></spine>
        </package>"#;
        let spine = parse_epub_opf_spine(&opf_path, opf).unwrap();
        assert_eq!(spine.title.as_deref(), Some("三体"));
        assert_eq!(spine.creator.as_deref(), Some("刘慈欣"));
        assert_eq!(spine.description.as_deref(), Some("地球往事三部曲第一部"));
        assert_eq!(
            spine.spine_paths,
            vec!["OEBPS/text/ch1.xhtml", "OEBPS/text/ch2.xhtml"]
        );
    }

    #[test]
    fn epub_opf_description_handles_unprefixed_empty_and_self_closing_tags() {
        let unprefixed = r#"<package>
          <metadata>
            <title>Demo</title>
            <description>  Plain summary  </description>
          </metadata>
          <manifest/><spine/>
        </package>"#;
        let spine = parse_epub_opf_spine("content.opf", unprefixed).unwrap();
        assert_eq!(spine.title.as_deref(), Some("Demo"));
        assert_eq!(spine.creator, None);
        assert_eq!(spine.description.as_deref(), Some("Plain summary"));

        let empty = r#"<package>
          <metadata>
            <dc:description/>
            <dc:description>   </dc:description>
          </metadata>
          <manifest/><spine/>
        </package>"#;
        let empty_spine = parse_epub_opf_spine("content.opf", empty).unwrap();
        assert_eq!(empty_spine.description, None);
    }

    #[test]
    fn xml_entity_decoding_and_comment_stripping_in_opf_and_ncx() {
        assert_eq!(
            decode_xml_entities("A &amp; B &lt;C&gt; &quot;D&quot; &apos;E&apos; &#65; &#x42; &#x4E2D;"),
            "A & B <C> \"D\" 'E' A B 中"
        );
        // Non-recursive: `&amp;lt;` becomes `&lt;`, never `<`.
        assert_eq!(decode_xml_entities("&amp;lt;"), "&lt;");

        let opf = r#"<package>
          <!-- <dc:title>Commented Out Fake Title</dc:title> -->
          <metadata>
            <dc:title>Tom &amp; Jerry &#x2014; &quot;Vol. 1&quot;</dc:title>
            <dc:creator>Author &apos;A&apos;</dc:creator>
            <meta content="cover-img" name="cover"/>
          </metadata>
          <manifest>
            <!-- <item id="fake" href="fake.xhtml"/> -->
            <item id="cover-img" href="images/cover.jpg" media-type="image/jpeg"/>
            <item id="c1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>
            <item id="notes" href="text/notes.xhtml" media-type="application/xhtml+xml"/>
            <item id="c2" href="text/ch2.xhtml" media-type="application/xhtml+xml"/>
          </manifest>
          <spine page-progression-direction="rtl">
            <itemref idref="c1"/>
            <itemref idref="notes" linear="no"/>
            <!-- <itemref idref="fake"/> -->
            <itemref idref="c2" linear="yes"/>
          </spine>
        </package>"#;

        let spine = parse_epub_opf_spine("OEBPS/content.opf", opf).unwrap();
        assert_eq!(spine.title.as_deref(), Some("Tom & Jerry \u{2014} \"Vol. 1\""));
        assert_eq!(spine.creator.as_deref(), Some("Author 'A'"));
        assert_eq!(spine.reading_direction, EpubReadingDirection::Rtl);
        assert_eq!(spine.cover_path.as_deref(), Some("OEBPS/images/cover.jpg"));
        assert_eq!(
            spine.spine_paths,
            vec!["OEBPS/text/ch1.xhtml", "OEBPS/text/ch2.xhtml"]
        );
        assert_eq!(spine.non_linear_paths, vec!["OEBPS/text/notes.xhtml"]);

        // EPUB 3 `properties="cover-image"` takes precedence over EPUB 2 meta.
        let opf3 = r#"<package>
          <metadata><meta name="cover" content="old-cover"/></metadata>
          <manifest>
            <item id="old-cover" href="img/old.jpg"/>
            <item id="new-cover" href="img/epub3_cover.png" properties="svg cover-image"/>
          </manifest>
          <spine page-progression-direction="ltr"/>
        </package>"#;
        let spine3 = parse_epub_opf_spine("book/package.opf", opf3).unwrap();
        assert_eq!(spine3.cover_path.as_deref(), Some("book/img/epub3_cover.png"));
        assert_eq!(spine3.reading_direction, EpubReadingDirection::Ltr);

        // NCX parsing strips comments and decodes XML entities.
        let ncx = r#"<ncx><navMap>
          <!-- <navPoint><navLabel><text>Ignored</text></navLabel><content src="x.xhtml"/></navPoint> -->
          <navPoint id="np-1" playOrder="1">
            <navLabel><text>Ch 1: Fire &amp; Ice</text></navLabel>
            <content src="text/ch1.xhtml#sec1"/>
          </navPoint>
          <navPoint id="np-2" playOrder="2">
            <navLabel><text>&#x7B2C;2&#x7AE0;</text></navLabel>
            <content src="text/ch2.xhtml"/>
          </navPoint>
        </navMap></ncx>"#;
        let toc = parse_epub_ncx_toc("OEBPS/toc.ncx", ncx).unwrap();
        assert_eq!(toc.len(), 2);
        assert_eq!(toc[0].label, "Ch 1: Fire & Ice");
        assert_eq!(toc[0].href, "OEBPS/text/ch1.xhtml#sec1");
        assert_eq!(toc[0].play_order, Some(1));
        assert_eq!(toc[1].label, "第2章");
        assert_eq!(toc[1].href, "OEBPS/text/ch2.xhtml");
    }

    #[test]
    fn zero_copy_txt_chapter_indexing_supports_expanded_patterns() {
        let novel = concat!(
            "序章 启程\n序章正文。\n",
            "楔子\n楔子内容。\n",
            "【第一章】\n正文一。\n",
            "001. 标题一\n数字章节正文。\n",
            "Chapter IV: The Crossing\nRoman numeral chapter.\n",
            "番外一 夏日\n番外正文。\n",
            "尾声\n全文完。"
        );
        let spans = index_txt_chapters(novel);
        assert_eq!(spans.len(), 7);
        assert_eq!(spans[0].title, "序章 启程");
        assert_eq!(spans[0].body(novel), "序章正文。");
        assert_eq!(spans[1].title, "楔子");
        assert_eq!(spans[1].body(novel), "楔子内容。");
        assert_eq!(spans[2].title, "【第一章】");
        assert_eq!(spans[2].body(novel), "正文一。");
        assert_eq!(spans[3].title, "001. 标题一");
        assert_eq!(spans[3].body(novel), "数字章节正文。");
        assert_eq!(spans[4].title, "Chapter IV: The Crossing");
        assert_eq!(spans[4].body(novel), "Roman numeral chapter.");
        assert_eq!(spans[5].title, "番外一 夏日");
        assert_eq!(spans[5].body(novel), "番外正文。");
        assert_eq!(spans[6].title, "尾声");
        assert_eq!(spans[6].body(novel), "全文完。");

        // Ensure decimal numbers and prose lines are NOT misclassified as headings.
        assert!(!is_chapter_heading("3.1415926 是圆周率"));
        assert!(!is_chapter_heading("楔子打进了木头里"));
        assert!(!is_chapter_heading("Chapter One"));
        assert!(is_chapter_heading("Chapter I"));
        assert!(is_chapter_heading("Chapter III - Dawn"));
        assert!(is_chapter_heading("【第一章 初遇】"));
        assert!(is_chapter_heading("001. 标题"));
    }
}
