//! Zero-external-dependency bounded TXT, EPUB spine, and CBZ comic archive
//! import helpers built on `kindle_hw::archive_guard`.
//!
//! Designed so text and comic Kindle readers share identical safe path
//! validation, natural numeric page sorting, UTF-8/BOM decoding, Chinese &
//! English TXT chapter splitting, and lightweight EPUB `container.xml` + OPF
//! `<manifest>`/`<spine>` extraction without pulling in regex or XML crates.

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
    had_crlf: bool,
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
        let (end, next_cursor, had_crlf) = match self.text[start..].find('\n') {
            Some(rel) => {
                let nl = start + rel;
                if nl > start && bytes[nl - 1] == b'\r' {
                    (nl - 1, nl + 1, true)
                } else {
                    (nl, nl + 1, false)
                }
            }
            None => (len, len, false),
        };
        self.cursor = next_cursor;
        Some(LineSpan {
            start,
            end,
            had_crlf,
        })
    }
}

#[inline]
fn extend_body_range(
    range: &mut Option<(usize, usize)>,
    has_crlf: &mut bool,
    prev_crlf: bool,
    span: &LineSpan,
) {
    if let Some((_, end)) = range {
        *end = span.end;
        *has_crlf |= prev_crlf;
    } else if span.start < span.end {
        *range = Some((span.start, span.end));
        *has_crlf = false;
    }
}

fn extract_body(text: &str, range: Option<(usize, usize)>, has_crlf: bool) -> String {
    let Some((start, end)) = range else {
        return String::new();
    };
    let slice = &text[start..end];
    if !has_crlf {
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

/// Split plain text into `(title, body)` chapters by detecting Chinese
/// (`第...章/回/节/卷/部/篇`) or English (`Chapter <digits>`) headings, falling
/// back to fixed-size character chunks when no headings are found.
pub fn split_txt_chapters(text: &str) -> Vec<(String, String)> {
    let mut chapters: Vec<(String, String)> = Vec::new();
    let mut current_title: Option<&str> = None;
    let mut body_range: Option<(usize, usize)> = None;
    let mut body_has_crlf = false;
    let mut prev_crlf = false;

    for span in LineSpans::new(text) {
        let raw_line = &text[span.start..span.end];
        let mut heading: Option<&str> = None;
        if chapters.len() < DEFAULT_MAX_CHAPTERS {
            let lead_trimmed = raw_line.trim_start();
            if matches!(
                lead_trimmed.as_bytes().first().copied(),
                Some(0xE7 | b'c' | b'C')
            ) {
                let trimmed = lead_trimmed.trim_end();
                if is_chapter_heading(trimmed) {
                    heading = Some(trimmed);
                }
            }
        }

        if let Some(trimmed) = heading {
            if let Some(title) = current_title.take() {
                let body = extract_body(text, body_range.take(), body_has_crlf);
                chapters.push((title.to_string(), body));
            } else if body_range.is_some_and(|(s, e)| !text[s..e].trim().is_empty()) {
                let body = extract_body(text, body_range.take(), body_has_crlf);
                chapters.push(("序言".to_string(), body));
            } else {
                body_range = None;
            }
            body_has_crlf = false;
            prev_crlf = false;
            current_title = Some(trimmed);
        } else {
            extend_body_range(&mut body_range, &mut body_has_crlf, prev_crlf, &span);
            prev_crlf = span.had_crlf;
        }
    }

    if let Some(title) = current_title {
        let body = extract_body(text, body_range, body_has_crlf);
        chapters.push((title.to_string(), body));
    } else if !chapters.is_empty() {
        if body_range.is_some_and(|(s, e)| !text[s..e].trim().is_empty()) {
            let body = extract_body(text, body_range, body_has_crlf);
            chapters.push(("正文".to_string(), body));
        }
    } else {
        // Fallback: split into fixed-size chunks on paragraph/char boundaries.
        let mut chunk_range: Option<(usize, usize)> = None;
        let mut chunk_has_crlf = false;
        let mut chunk_prev_crlf = false;
        let mut count = 0usize;
        let mut idx = 1usize;
        for span in LineSpans::new(text) {
            let line = &text[span.start..span.end];
            let line_chars = line.chars().count();
            if count > 0 && count + line_chars > DEFAULT_FALLBACK_CHUNK_CHARS {
                let body = extract_body(text, chunk_range.take(), chunk_has_crlf);
                chapters.push((format!("第 {idx} 节"), body));
                chunk_has_crlf = false;
                chunk_prev_crlf = false;
                idx += 1;
                count = 0;
            }
            extend_body_range(&mut chunk_range, &mut chunk_has_crlf, chunk_prev_crlf, &span);
            chunk_prev_crlf = span.had_crlf;
            count += line_chars;
        }
        let has_non_ws = chunk_range.is_some_and(|(s, e)| !text[s..e].trim().is_empty());
        if has_non_ws || chapters.is_empty() {
            let body = extract_body(text, chunk_range, chunk_has_crlf);
            chapters.push((
                if idx == 1 {
                    "正文".to_string()
                } else {
                    format!("第 {idx} 节")
                },
                body,
            ));
        }
    }

    chapters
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

fn is_chapter_heading(line: &str) -> bool {
    let bytes = line.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if first == 0xE7 {
        // Potential Chinese heading starting with '第' (UTF-8: 0xE7, 0xAC, 0xAC).
        let Some(rest) = line.strip_prefix('第') else {
            return false;
        };
        if bytes.len() > 60 * 4 || line.chars().count() > 60 {
            return false;
        }
        let mut digits = 0usize;
        for ch in rest.chars() {
            if ch.is_ascii_digit() || is_chinese_numeral(ch) {
                digits += 1;
            } else {
                return digits > 0
                    && matches!(ch, '章' | '回' | '节' | '卷' | '部' | '篇' | '集');
            }
        }
        return false;
    }
    if first == b'c' || first == b'C' {
        if bytes.len() < 8 || !bytes[..7].eq_ignore_ascii_case(b"chapter") {
            return false;
        }
        if bytes.len() > 60 * 4 || line.chars().count() > 60 {
            return false;
        }
        let rest = line[7..].trim_start();
        return rest.as_bytes().first().is_some_and(u8::is_ascii_digit);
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

/// Extract the `full-path` attribute of the first `<rootfile ...>` in EPUB
/// `META-INF/container.xml` and validate it as a safe archive member path.
pub fn parse_epub_container_opf_path(container_xml: &str) -> Result<String, ImportError> {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpubSpine {
    pub title: Option<String>,
    pub creator: Option<String>,
    pub description: Option<String>,
    /// Archive-relative normalized paths in reading order.
    pub spine_paths: Vec<String>,
}

/// Parse EPUB OPF XML metadata (`dc:title`, `dc:creator`, `dc:description`) and
/// `<manifest>` / `<spine>` reading-order archive paths resolved relative to
/// `opf_path`.
pub fn parse_epub_opf_spine(opf_path: &str, opf_xml: &str) -> Result<EpubSpine, ImportError> {
    let title = extract_tag_text(opf_xml, "dc:title").or_else(|| extract_tag_text(opf_xml, "title"));
    let creator =
        extract_tag_text(opf_xml, "dc:creator").or_else(|| extract_tag_text(opf_xml, "creator"));
    let description = extract_tag_text(opf_xml, "dc:description")
        .or_else(|| extract_tag_text(opf_xml, "description"));

    let mut manifest: HashMap<String, String> = HashMap::new();
    let mut scan = 0usize;
    while let Some(off) = opf_xml[scan..].find("<item") {
        let start = scan + off;
        let after = start + 5;
        if opf_xml.as_bytes().get(after).is_some_and(|b| b.is_ascii_whitespace()) {
            let Some(end_off) = opf_xml[after..].find('>') else {
                break;
            };
            let attrs = &opf_xml[after..after + end_off];
            if let (Some(id), Some(href)) =
                (extract_xml_attr(attrs, "id"), extract_xml_attr(attrs, "href"))
            {
                manifest.insert(id, href);
            }
            scan = after + end_off + 1;
        } else {
            scan = after;
        }
    }

    let mut spine_paths = Vec::new();
    let mut scan = 0usize;
    while let Some(off) = opf_xml[scan..].find("<itemref") {
        let start = scan + off;
        let after = start + 8;
        let Some(end_off) = opf_xml[after..].find('>') else {
            break;
        };
        let attrs = &opf_xml[after..after + end_off];
        if let Some(idref) = extract_xml_attr(attrs, "idref")
            && let Some(href) = manifest.get(&idref)
        {
            let resolved = resolve_archive_href(opf_path, href, DEFAULT_MAX_MEMBER_NAME_LEN)?;
            spine_paths.push(resolved);
        }
        scan = after + end_off + 1;
    }

    Ok(EpubSpine {
        title,
        creator,
        description,
        spine_paths,
    })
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
        return Some(inner[..end].to_string());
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
        let text = xml[gt + 1..end].trim();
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
}
