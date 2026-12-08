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

/// Split plain text into `(title, body)` chapters by detecting Chinese
/// (`第...章/回/节/卷/部/篇`) or English (`Chapter <digits>`) headings, falling
/// back to fixed-size character chunks when no headings are found.
pub fn split_txt_chapters(text: &str) -> Vec<(String, String)> {
    let mut chapters: Vec<(String, String)> = Vec::new();
    let mut current_title: Option<String> = None;
    let mut current_body = String::new();

    for raw_line in text.lines() {
        let trimmed = raw_line.trim();
        if is_chapter_heading(trimmed) && chapters.len() < DEFAULT_MAX_CHAPTERS {
            if let Some(title) = current_title.take() {
                chapters.push((title, std::mem::take(&mut current_body)));
            } else if !current_body.trim().is_empty() {
                chapters.push(("序言".to_string(), std::mem::take(&mut current_body)));
            }
            current_title = Some(trimmed.to_string());
        } else {
            if !current_body.is_empty() {
                current_body.push('\n');
            }
            current_body.push_str(raw_line);
        }
    }

    if let Some(title) = current_title {
        chapters.push((title, current_body));
    } else if !chapters.is_empty() {
        if !current_body.trim().is_empty() {
            chapters.push(("正文".to_string(), current_body));
        }
    } else {
        // Fallback: split into fixed-size chunks on paragraph/char boundaries.
        let mut chunk = String::new();
        let mut count = 0usize;
        let mut idx = 1usize;
        for line in text.lines() {
            let line_chars = line.chars().count();
            if count > 0 && count + line_chars > DEFAULT_FALLBACK_CHUNK_CHARS {
                chapters.push((format!("第 {idx} 节"), std::mem::take(&mut chunk)));
                idx += 1;
                count = 0;
            }
            if !chunk.is_empty() {
                chunk.push('\n');
            }
            chunk.push_str(line);
            count += line_chars;
        }
        if !chunk.trim().is_empty() || chapters.is_empty() {
            chapters.push((
                if idx == 1 {
                    "正文".to_string()
                } else {
                    format!("第 {idx} 节")
                },
                chunk,
            ));
        }
    }

    chapters
}

fn is_chapter_heading(line: &str) -> bool {
    if line.is_empty() || line.chars().count() > 60 {
        return false;
    }
    if let Some(rest) = line.strip_prefix('第') {
        let mut digits = 0usize;
        for ch in rest.chars() {
            if ch.is_ascii_digit() || "零〇一二三四五六七八九十百千万两壹贰叁肆伍陆柒捌玖拾佰仟".contains(ch)
            {
                digits += 1;
            } else {
                return digits > 0 && matches!(ch, '章' | '回' | '节' | '卷' | '部' | '篇' | '集');
            }
        }
        return false;
    }
    let lower = line.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("chapter") {
        let rest = rest.trim_start();
        return rest.chars().next().is_some_and(|c| c.is_ascii_digit());
    }
    false
}

/// Returns `true` if `member_name` has a supported raster comic page extension.
pub fn is_comic_image_member(member_name: &str) -> bool {
    let lower = member_name.to_ascii_lowercase();
    lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".png")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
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
        assert_eq!(chapters[1].0, "第一章 开始");
        assert_eq!(chapters[2].0, "第二章 继续");
        assert_eq!(chapters[3].0, "Chapter 3 End");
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
