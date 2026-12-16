//! Shared UTF-8-safe in-book chapter text search primitives (`D3=A`) used by
//! both `legado-kindle` and `weread` (`ReaderAppConfig.search == true`).

/// One matched occurrence inside a chapter, pre-sliced into `(prefix, matched,
/// suffix)` on valid UTF-8 scalar boundaries for direct E-ink snippet display.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InBookSearchHit {
    pub chapter_index: usize,
    /// UTF-8 byte offset of the match start within the chapter text.
    pub byte_offset: usize,
    /// Unicode scalar (character) offset of the match start within the chapter.
    pub char_offset: usize,
    pub prefix: String,
    pub matched: String,
    pub suffix: String,
}

fn slice_context(text: &str, byte_start: usize, byte_end: usize, context_chars: usize) -> (String, String) {
    let before = &text[..byte_start];
    let prefix_rev: Vec<char> = before.chars().rev().take(context_chars).collect();
    let prefix: String = prefix_rev
        .into_iter()
        .rev()
        .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
        .collect();

    let after = &text[byte_end..];
    let suffix: String = after
        .chars()
        .take(context_chars)
        .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
        .collect();

    (prefix, suffix)
}

/// Search a single chapter's plain text for `query` (ASCII case-insensitive,
/// exact UTF-8 match for CJK/non-ASCII), returning up to `max_hits` snippets
/// with `context_chars` surrounding characters on each side.
pub fn search_chapter_text(
    chapter_index: usize,
    text: &str,
    query: &str,
    context_chars: usize,
    max_hits: usize,
) -> Vec<InBookSearchHit> {
    let needle = query.trim();
    if needle.is_empty() || text.is_empty() || max_hits == 0 {
        return Vec::new();
    }

    let haystack_lower = text.to_ascii_lowercase();
    let needle_lower = needle.to_ascii_lowercase();
    let mut hits = Vec::new();
    let mut search_from = 0usize;
    let mut running_byte = 0usize;
    let mut running_char = 0usize;

    while hits.len() < max_hits && search_from < haystack_lower.len() {
        let Some(rel) = haystack_lower[search_from..].find(&needle_lower) else {
            break;
        };
        let byte_start = search_from + rel;
        let byte_end = (byte_start + needle_lower.len()).min(text.len());
        if !text.is_char_boundary(byte_start) || !text.is_char_boundary(byte_end) {
            search_from = byte_start.saturating_add(1);
            continue;
        }
        running_char += text[running_byte..byte_start].chars().count();
        running_byte = byte_start;

        let (prefix, suffix) = slice_context(text, byte_start, byte_end, context_chars);
        hits.push(InBookSearchHit {
            chapter_index,
            byte_offset: byte_start,
            char_offset: running_char,
            prefix,
            matched: text[byte_start..byte_end].to_owned(),
            suffix,
        });

        search_from = byte_end.max(byte_start + 1);
    }
    hits
}

/// Search an iterator of `(chapter_index, chapter_text)` pairs, capping total
/// hits at `max_total_hits`.
pub fn search_chapters<'a, I>(
    chapters: I,
    query: &str,
    context_chars: usize,
    max_total_hits: usize,
) -> Vec<InBookSearchHit>
where
    I: IntoIterator<Item = (usize, &'a str)>,
{
    let needle = query.trim();
    if needle.is_empty() || max_total_hits == 0 {
        return Vec::new();
    }
    let mut all = Vec::new();
    for (ch_idx, text) in chapters {
        if all.len() >= max_total_hits {
            break;
        }
        let remaining = max_total_hits - all.len();
        all.extend(search_chapter_text(
            ch_idx,
            text,
            needle,
            context_chars,
            remaining,
        ));
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_cjk_and_ascii_case_insensitive_hits_with_utf8_safe_offsets() {
        let ch0 = "城南的雨夜旧书店开着灯。\nKindle E-ink 让雨夜更安静。";
        let ch1 = "第二天清晨，雨夜过去，阳光洒在书架上。";

        let hits = search_chapters([(0, ch0), (1, ch1)], "雨夜", 6, 10);
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].chapter_index, 0);
        assert_eq!(hits[0].matched, "雨夜");
        assert_eq!(hits[0].char_offset, 3);
        assert_eq!(hits[1].chapter_index, 0);
        assert_eq!(hits[2].chapter_index, 1);

        let ascii_hits = search_chapter_text(0, ch0, "kindle", 4, 5);
        assert_eq!(ascii_hits.len(), 1);
        assert_eq!(ascii_hits[0].matched, "Kindle");
        assert!(!ascii_hits[0].prefix.contains('\n'));
    }

    #[test]
    fn enforces_max_hits_and_empty_query_guard() {
        assert!(search_chapter_text(0, "abc", "   ", 4, 10).is_empty());
        let capped = search_chapter_text(0, "a a a a a", "a", 2, 2);
        assert_eq!(capped.len(), 2);
    }
}
