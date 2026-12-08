//! CJK/Latin paragraph wrapping and vertical page-breaking engine.
//!
//! Uses zero-copy byte ranges inside [`LaidOutLine`] (no per-line `String`
//! allocation), reuses a single cluster scratch buffer across paragraphs, and
//! exposes both eager [`paginate`] / [`paginate_paragraphs`] helpers and an
//! incremental [`Paginator`] for O(1-page) first-screen layout on large texts.

use std::collections::VecDeque;

use crate::kinsoku::{is_cjk_breakable, is_combining_mark, is_no_line_end, is_no_line_start};
use crate::metrics::GlyphMeasurer;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutConfig {
    /// Available text-area width in logical pixels (excluding horizontal margins).
    pub width: f32,
    /// Available text-area height in logical pixels (excluding header/footer/margins).
    pub height: f32,
    /// Optional reduced text-area height for page 0 (e.g. to reserve space for a
    /// chapter heading banner on the opening page).
    pub first_page_height: Option<f32>,
    /// Body font size in logical pixels.
    pub font_size: f32,
    /// Line-height multiplier (for example `1.5`..`1.8`).
    pub line_height_multiplier: f32,
    /// Extra vertical spacing inserted after each paragraph in logical pixels.
    pub paragraph_spacing: f32,
    /// First-line indent in `em` units (for example `2.0` for Chinese novels).
    pub first_line_indent_em: f32,
    /// Whether non-final wrapped lines are eligible for full justification.
    pub justify: bool,
    /// Prevent cross-page paragraph splits from leaving a single orphan line at
    /// the top of the following page.
    pub prevent_orphans: bool,
    /// Additional uniform letter spacing in `em` units applied per character.
    pub letter_spacing_em: f32,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            width: 560.0,
            height: 700.0,
            first_page_height: None,
            font_size: 22.0,
            line_height_multiplier: 1.6,
            paragraph_spacing: 12.0,
            first_line_indent_em: 2.0,
            justify: true,
            prevent_orphans: false,
            letter_spacing_em: 0.0,
        }
    }
}

impl LayoutConfig {
    #[inline]
    pub fn page_height(&self, page_index: usize) -> f32 {
        let h = if page_index == 0 {
            self.first_page_height.unwrap_or(self.height)
        } else {
            self.height
        };
        h.max(self.line_height())
    }
    #[inline]
    pub fn line_height(&self) -> f32 {
        (self.font_size.max(1.0) * self.line_height_multiplier.max(1.0)).max(1.0)
    }

    #[inline]
    pub fn first_line_indent(&self) -> f32 {
        let indent = self.first_line_indent_em.max(0.0) * self.font_size.max(1.0);
        if self.width > self.font_size * 2.0 {
            indent.min((self.width - self.font_size).max(0.0))
        } else {
            0.0
        }
    }

    #[inline]
    fn estimated_lines_per_page(&self) -> usize {
        let line_h = self.line_height();
        let max_h = self.height.max(line_h);
        ((max_h / line_h).ceil() as usize).clamp(1, 256)
    }
}

/// Zero-copy laid-out line referencing the source document (and its containing
/// paragraph) by exact UTF-8 byte ranges.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LaidOutLine {
    /// Start UTF-8 byte offset within the document (or synthetic `\n`-joined
    /// offset for [`paginate_paragraphs`]).
    pub byte_start: usize,
    /// End UTF-8 byte offset within the document.
    pub byte_end: usize,
    /// Start UTF-8 byte offset within the raw paragraph string.
    pub para_byte_start: usize,
    /// End UTF-8 byte offset within the raw paragraph string.
    pub para_byte_end: usize,
    pub y: f32,
    pub indent: f32,
    pub width: f32,
    pub paragraph_index: usize,
    pub is_paragraph_end: bool,
    pub can_justify: bool,
}

impl LaidOutLine {
    /// Borrow this line's exact UTF-8 slice from the original document passed to
    /// [`paginate`] or [`Paginator::new`].
    #[inline]
    pub fn text<'a>(&self, source: &'a str) -> &'a str {
        &source[self.byte_start..self.byte_end]
    }

    /// Borrow this line's exact UTF-8 slice from the paragraph slice passed to
    /// [`paginate_paragraphs`].
    #[inline]
    pub fn text_in_paragraphs<'a>(&self, paragraphs: &'a [&str]) -> &'a str {
        &paragraphs[self.paragraph_index][self.para_byte_start..self.para_byte_end]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LaidOutPage {
    pub page_index: usize,
    pub byte_start: usize,
    pub byte_end: usize,
    pub lines: Vec<LaidOutLine>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DocumentPages {
    pub pages: Vec<LaidOutPage>,
    pub total_bytes: usize,
}

impl DocumentPages {
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn page(&self, index: usize) -> Option<&LaidOutPage> {
        self.pages.get(index)
    }

    /// Map a UTF-8 byte offset in the source document to its containing page
    /// index in $O(\log P)$ time (clamping out-of-range offsets to the last page).
    pub fn page_for_byte_offset(&self, offset: usize) -> usize {
        if self.pages.is_empty() {
            return 0;
        }
        let idx = self
            .pages
            .partition_point(|page| page.byte_end <= offset);
        idx.min(self.pages.len() - 1)
    }
}

/// Compute extra horizontal spacing per inter-character/inter-word gap for
/// justified lines (returns `0.0` when not eligible or gaps == 0).
#[inline]
pub fn extra_gap_per_break(line_width: f32, available_width: f32, gaps: usize) -> f32 {
    if gaps == 0 || available_width <= line_width {
        return 0.0;
    }
    (available_width - line_width) / (gaps as f32)
}

/// Same as [`extra_gap_per_break`] clamped to `max_extra_px` so sparse lines do
/// not stretch excessively across wide margins.
pub fn extra_gap_per_break_capped(
    line_width: f32,
    available_width: f32,
    gaps: usize,
    max_extra_px: f32,
) -> f32 {
    extra_gap_per_break(line_width, available_width, gaps).min(max_extra_px.max(0.0))
}

#[derive(Clone, Copy)]
struct Cluster {
    byte_start: usize,
    byte_end: usize,
    first_char: char,
    width: f32,
    is_space: bool,
}

/// Group Unicode scalars into base + combining-mark clusters with measured width,
/// reusing `clusters` scratch storage across paragraphs.
fn build_clusters_into(
    text: &str,
    base_offset: usize,
    font_size: f32,
    letter_spacing_px: f32,
    measurer: &impl GlyphMeasurer,
    clusters: &mut Vec<Cluster>,
) {
    clusters.clear();
    let approx = text.len() / 2;
    if clusters.capacity() < approx {
        clusters.reserve(approx - clusters.capacity());
    }
    for (rel_idx, ch) in text.char_indices() {
        let start = base_offset + rel_idx;
        let end = start + ch.len_utf8();
        if is_combining_mark(ch)
            && let Some(prev) = clusters.last_mut()
        {
            prev.byte_end = end;
            prev.width += measurer.advance(ch, font_size);
            continue;
        }
        clusters.push(Cluster {
            byte_start: start,
            byte_end: end,
            first_char: ch,
            width: (measurer.advance(ch, font_size) + letter_spacing_px).max(0.0),
            is_space: ch == ' ' || ch == '\t',
        });
    }
}

#[inline]
fn can_break_between(prev: &Cluster, next: &Cluster) -> bool {
    if prev.is_space || next.is_space {
        return true;
    }
    if prev.first_char == '-' {
        return true;
    }
    is_cjk_breakable(prev.first_char)
        || is_cjk_breakable(next.first_char)
        || is_no_line_start(next.first_char)
        || is_no_line_end(prev.first_char)
}

fn wrap_paragraph_into(
    para: &str,
    para_doc_offset: usize,
    para_lead_bytes: usize,
    paragraph_index: usize,
    config: &LayoutConfig,
    measurer: &impl GlyphMeasurer,
    clusters: &mut Vec<Cluster>,
    mut emit: impl FnMut(LaidOutLine),
) {
    let font_size = config.font_size.max(1.0);
    let letter_spacing_px = config.letter_spacing_em.max(0.0) * font_size;
    build_clusters_into(
        para,
        para_doc_offset,
        font_size,
        letter_spacing_px,
        measurer,
        clusters,
    );
    if clusters.is_empty() {
        return;
    }
    let full_width = config.width.max(1.0);
    let first_indent = config.first_line_indent();
    let mut pos = 0usize;
    let mut is_first_line = true;

    while pos < clusters.len() {
        // Skip leading spaces on wrapped continuation lines.
        if !is_first_line {
            while pos < clusters.len() && clusters[pos].is_space {
                pos += 1;
            }
            if pos >= clusters.len() {
                break;
            }
        }

        let indent = if is_first_line { first_indent } else { 0.0 };
        let max_w = (full_width - indent).max(1.0);

        let mut end = pos;
        let mut width = 0.0_f32;
        while end < clusters.len() {
            let cw = clusters[end].width;
            if end > pos && width + cw > max_w {
                break;
            }
            width += cw;
            end += 1;
        }
        if end == pos {
            width = clusters[pos].width;
            end = pos + 1;
        }

        let initial_end = end;
        if end < clusters.len() {
            // 1. Respect Latin word boundaries if we landed inside an unbreakable run.
            if !can_break_between(&clusters[end - 1], &clusters[end]) {
                let mut candidate = end - 1;
                while candidate > pos
                    && !can_break_between(&clusters[candidate - 1], &clusters[candidate])
                {
                    candidate -= 1;
                }
                if candidate > pos {
                    end = candidate;
                }
            }

            // 2. Kinsoku: never start the next line with `is_no_line_start`,
            //    and never end the current line with `is_no_line_end`.
            let mut adjusted = end;
            let mut pullbacks = 0usize;
            while adjusted > pos + 1 && pullbacks < 4 {
                let next_ch = clusters[adjusted].first_char;
                let last_ch = clusters[adjusted - 1].first_char;
                if is_no_line_start(next_ch) || is_no_line_end(last_ch) {
                    adjusted -= 1;
                    pullbacks += 1;
                } else {
                    break;
                }
            }
            // Only commit pullback if it didn't collapse to zero progress or leave a broken opening.
            if adjusted > pos && !is_no_line_end(clusters[adjusted - 1].first_char) {
                end = adjusted;
            } else if end + 1 <= clusters.len()
                && is_no_line_start(clusters[end].first_char)
                && adjusted == pos + 1
            {
                // Single-cluster edge case on ultra-narrow viewport: hang the closing mark rather than starting next line with it.
                end += 1;
            }
        }

        // Trim trailing spaces from the visual line while keeping byte_end accurate.
        let mut vis_end = end;
        while vis_end > pos && clusters[vis_end - 1].is_space {
            vis_end -= 1;
        }
        if vis_end == pos {
            vis_end = end;
        }

        let byte_start = clusters[pos].byte_start;
        let byte_end = clusters[vis_end - 1].byte_end;
        let line_width = if vis_end == initial_end {
            width
        } else if vis_end > initial_end {
            let mut w = width;
            for c in &clusters[initial_end..vis_end] {
                w += c.width;
            }
            w
        } else {
            let dropped = initial_end - vis_end;
            if dropped <= 4 && dropped < vis_end - pos {
                let mut w = width;
                for c in &clusters[vis_end..initial_end] {
                    w -= c.width;
                }
                if w.is_finite() && w >= 0.0 {
                    w
                } else {
                    clusters[pos..vis_end].iter().map(|c| c.width).sum()
                }
            } else {
                clusters[pos..vis_end].iter().map(|c| c.width).sum()
            }
        };
        let para_byte_start = para_lead_bytes + (byte_start - para_doc_offset);
        let para_byte_end = para_lead_bytes + (byte_end - para_doc_offset);
        let is_para_end = end >= clusters.len();

        emit(LaidOutLine {
            byte_start,
            byte_end,
            para_byte_start,
            para_byte_end,
            y: 0.0,
            indent,
            width: line_width,
            paragraph_index,
            is_paragraph_end: is_para_end,
            can_justify: config.justify && !is_para_end,
        });

        pos = end;
        is_first_line = false;
    }
}

/// Incremental lazy paginator that wraps only enough paragraphs to emit the
/// next [`LaidOutPage`], allowing O(1-page) first-screen layout on arbitrarily
/// large documents.
pub struct Paginator<'a, M: GlyphMeasurer> {
    text: &'a str,
    cursor: usize,
    para_index: usize,
    config: LayoutConfig,
    measurer: &'a M,
    clusters: Vec<Cluster>,
    pending_lines: VecDeque<LaidOutLine>,
    next_page_index: usize,
    emitted_any_page: bool,
    finished: bool,
}

impl<'a, M: GlyphMeasurer> Paginator<'a, M> {
    /// Create a lazy paginator starting at byte `0` of `text`.
    pub fn new(text: &'a str, config: LayoutConfig, measurer: &'a M) -> Self {
        Self::from_byte_offset(text, 0, config, measurer)
    }

    /// Create a lazy paginator starting at a UTF-8 char boundary `start_offset`
    /// inside `text` (useful when jumping directly to a chapter or bookmark
    /// without paginating preceding text).
    pub fn from_byte_offset(
        text: &'a str,
        start_offset: usize,
        config: LayoutConfig,
        measurer: &'a M,
    ) -> Self {
        let mut cursor = start_offset.min(text.len());
        while cursor > 0 && !text.is_char_boundary(cursor) {
            cursor -= 1;
        }
        Self {
            text,
            cursor,
            para_index: 0,
            config,
            measurer,
            clusters: Vec::new(),
            pending_lines: VecDeque::new(),
            next_page_index: 0,
            emitted_any_page: false,
            finished: false,
        }
    }

    fn fill_next_paragraph(&mut self) -> bool {
        let bytes = self.text.as_bytes();
        while self.cursor < bytes.len() {
            let line_start = self.cursor;
            while self.cursor < bytes.len() && bytes[self.cursor] != b'\n' {
                self.cursor += 1;
            }
            let mut line_end = self.cursor;
            if line_end > line_start && bytes[line_end - 1] == b'\r' {
                line_end -= 1;
            }
            if self.cursor < bytes.len() && bytes[self.cursor] == b'\n' {
                self.cursor += 1;
            }
            let raw_para = &self.text[line_start..line_end];
            let trimmed_lead = raw_para.trim_start_matches([' ', '\t', '\u{3000}']);
            let lead_bytes = raw_para.len() - trimmed_lead.len();
            let trimmed = trimmed_lead.trim_end_matches([' ', '\t', '\u{3000}']);
            if !trimmed.is_empty() {
                let para_index = self.para_index;
                self.para_index += 1;
                let pending = &mut self.pending_lines;
                wrap_paragraph_into(
                    trimmed,
                    line_start + lead_bytes,
                    lead_bytes,
                    para_index,
                    &self.config,
                    self.measurer,
                    &mut self.clusters,
                    |line| pending.push_back(line),
                );
                if !self.pending_lines.is_empty() {
                    return true;
                }
            }
        }
        false
    }
}

impl<M: GlyphMeasurer> Iterator for Paginator<'_, M> {
    type Item = LaidOutPage;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        let line_h = self.config.line_height();
        let para_gap = self.config.paragraph_spacing.max(0.0);
        let max_h = self.config.page_height(self.next_page_index);
        let cap = self.config.estimated_lines_per_page();

        let mut page_lines = Vec::with_capacity(cap);
        let mut y = 0.0_f32;

        loop {
            if self.pending_lines.is_empty() && !self.fill_next_paragraph() {
                self.finished = true;
                break;
            }
            let next_line = self.pending_lines.front().copied().unwrap();
            if !page_lines.is_empty() && y + line_h > max_h + 0.01 {
                break;
            }
            if self.config.prevent_orphans && !page_lines.is_empty() {
                let remaining_after_this = self.pending_lines.len().saturating_sub(1);
                if remaining_after_this == 1 && (y + 2.0 * line_h > max_h + 0.01) {
                    // Placing this line would leave a single-line orphan on the next page.
                    break;
                }
            }
            let mut line = self.pending_lines.pop_front().unwrap();
            line.y = y;
            let is_para_end = next_line.is_paragraph_end;
            page_lines.push(line);
            y += line_h + if is_para_end { para_gap } else { 0.0 };
        }

        if page_lines.is_empty() {
            if !self.emitted_any_page {
                self.emitted_any_page = true;
                return Some(LaidOutPage {
                    page_index: 0,
                    byte_start: 0,
                    byte_end: self.text.len(),
                    lines: Vec::new(),
                });
            }
            return None;
        }

        let page_index = self.next_page_index;
        self.next_page_index += 1;
        self.emitted_any_page = true;
        let byte_start = page_lines.first().map_or(0, |l| l.byte_start);
        let mut byte_end = page_lines.last().map_or(0, |l| l.byte_end);
        if self.finished && self.pending_lines.is_empty() {
            byte_end = byte_end.max(self.text.len());
        }
        Some(LaidOutPage {
            page_index,
            byte_start,
            byte_end,
            lines: page_lines,
        })
    }
}

/// Paginate a plain-text chapter (`\n`-delimited paragraphs) into responsive
/// pages with CJK kinsoku line-breaking and exact UTF-8 byte ranges.
pub fn paginate(
    text: &str,
    config: &LayoutConfig,
    measurer: &impl GlyphMeasurer,
) -> DocumentPages {
    let pages: Vec<LaidOutPage> = Paginator::new(text, *config, measurer).collect();
    DocumentPages {
        pages,
        total_bytes: text.len(),
    }
}

/// Paginate an already-split slice of paragraph strings directly without
/// concatenating them into an intermediate `String` (synthesizing monotonic
/// `\n`-delimited byte offsets so `page_for_byte_offset` works seamlessly).
pub fn paginate_paragraphs(
    paragraphs: &[&str],
    config: &LayoutConfig,
    measurer: &impl GlyphMeasurer,
) -> DocumentPages {
    let line_h = config.line_height();
    let para_gap = config.paragraph_spacing.max(0.0);
    let cap = config.estimated_lines_per_page();

    let mut pages = Vec::new();
    let mut current_lines: Vec<LaidOutLine> = Vec::with_capacity(cap);
    let mut y = 0.0_f32;
    let mut clusters = Vec::new();
    let mut para_lines = Vec::new();

    let mut doc_offset = 0usize;
    let mut non_empty_idx = 0usize;
    for (idx, &raw) in paragraphs.iter().enumerate() {
        if idx > 0 {
            doc_offset += 1; // synthetic '\n' separator
        }
        let raw_no_cr = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed_lead = raw_no_cr.trim_start_matches([' ', '\t', '\u{3000}']);
        let lead_bytes = raw_no_cr.len() - trimmed_lead.len();
        let trimmed = trimmed_lead.trim_end_matches([' ', '\t', '\u{3000}']);
        if !trimmed.is_empty() {
            para_lines.clear();
            wrap_paragraph_into(
                trimmed,
                doc_offset + lead_bytes,
                lead_bytes,
                idx,
                config,
                measurer,
                &mut clusters,
                |line| para_lines.push(line),
            );
            let total_in_para = para_lines.len();
            for (li, mut line) in para_lines.iter().copied().enumerate() {
                let max_h = config.page_height(pages.len());
                let overflows = !current_lines.is_empty() && y + line_h > max_h + 0.01;
                let orphan_next = config.prevent_orphans
                    && !current_lines.is_empty()
                    && total_in_para.saturating_sub(li + 1) == 1
                    && (y + 2.0 * line_h > max_h + 0.01);
                if overflows || orphan_next {
                    let page_index = pages.len();
                    let byte_start = current_lines.first().map_or(0, |l| l.byte_start);
                    let byte_end = current_lines.last().map_or(0, |l| l.byte_end);
                    pages.push(LaidOutPage {
                        page_index,
                        byte_start,
                        byte_end,
                        lines: std::mem::replace(&mut current_lines, Vec::with_capacity(cap)),
                    });
                    y = 0.0;
                }
                line.y = y;
                let is_para_end = line.is_paragraph_end;
                current_lines.push(line);
                y += line_h + if is_para_end { para_gap } else { 0.0 };
            }
            non_empty_idx += 1;
        }
        doc_offset += raw.len();
    }
    let _ = non_empty_idx;
    let total_bytes = doc_offset;

    if !current_lines.is_empty() {
        let page_index = pages.len();
        let byte_start = current_lines.first().map_or(0, |l| l.byte_start);
        let byte_end = total_bytes.max(current_lines.last().map_or(0, |l| l.byte_end));
        pages.push(LaidOutPage {
            page_index,
            byte_start,
            byte_end,
            lines: current_lines,
        });
    } else if pages.is_empty() {
        pages.push(LaidOutPage {
            page_index: 0,
            byte_start: 0,
            byte_end: total_bytes,
            lines: Vec::new(),
        });
    }

    DocumentPages { pages, total_bytes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EstimateMeasurer;

    #[test]
    fn cjk_kinsoku_forbids_closing_at_line_start_and_opening_at_line_end() {
        let text = "甲乙丙丁戊己庚辛壬癸。甲乙丙《丁戊》己，庚辛壬癸！甲乙（丙丁）戊己。";
        let cfg = LayoutConfig {
            width: 220.0, // ~10 CJK glyphs at 22px
            height: 600.0,
            font_size: 22.0,
            first_line_indent_em: 0.0,
            ..LayoutConfig::default()
        };
        let doc = paginate(text, &cfg, &EstimateMeasurer);
        assert!(doc.page_count() >= 1);
        for line in doc.pages.iter().flat_map(|p| &p.lines) {
            let s = line.text(text);
            assert!(
                !s.chars().next().is_some_and(is_no_line_start),
                "line started with forbidden closing punct: {:?}",
                s
            );
            assert!(
                !s.chars().last().is_some_and(is_no_line_end),
                "line ended with forbidden opening punct: {:?}",
                s
            );
        }
    }

    #[test]
    fn combining_marks_stay_attached_and_latin_words_wrap_cleanly() {
        let text = "hello world aaaaaaaaaaaaaae\u{0301}bbbbbbbbbbb nextword";
        let cfg = LayoutConfig {
            width: 160.0,
            height: 500.0,
            font_size: 20.0,
            first_line_indent_em: 0.0,
            ..LayoutConfig::default()
        };
        let doc = paginate(text, &cfg, &EstimateMeasurer);
        for line in doc.pages.iter().flat_map(|p| &p.lines) {
            assert!(!line.text(text).starts_with('\u{0301}'));
        }
        let first_line = doc.pages[0].lines[0].text(text);
        assert_eq!(first_line, "hello world");
    }

    #[test]
    fn multi_page_byte_offsets_and_first_line_indent_work_across_viewports() {
        let para = "这是一段用于测试墨水屏电子书自动分页与首行缩进的中文长段落。";
        let full = vec![para; 20].join("\n");
        let cfg = LayoutConfig {
            width: 400.0,
            height: 220.0,
            font_size: 22.0,
            line_height_multiplier: 1.5,
            paragraph_spacing: 10.0,
            first_line_indent_em: 2.0,
            justify: true,
            ..LayoutConfig::default()
        };
        let doc = paginate(&full, &cfg, &EstimateMeasurer);
        assert!(doc.page_count() >= 3);
        assert_eq!(doc.pages[0].lines[0].indent, 44.0);
        assert_eq!(doc.pages[0].lines[1].indent, 0.0);
        assert!(doc.pages[0].lines[0].can_justify);

        for (idx, page) in doc.pages.iter().enumerate() {
            assert_eq!(doc.page_for_byte_offset(page.byte_start), idx);
        }
        assert_eq!(doc.page_for_byte_offset(usize::MAX), doc.page_count() - 1);
    }

    #[test]
    fn empty_and_zero_size_viewports_remain_safe_and_navigable() {
        let tiny = LayoutConfig {
            width: 0.0,
            height: 0.0,
            font_size: 20.0,
            ..LayoutConfig::default()
        };
        let empty = paginate("", &tiny, &EstimateMeasurer);
        assert_eq!(empty.page_count(), 1);
        assert!(empty.pages[0].lines.is_empty());

        let narrow = paginate("abc", &tiny, &EstimateMeasurer);
        assert!(!narrow.pages.is_empty());
        assert_eq!(narrow.pages.last().unwrap().byte_end, 3);
    }

    #[test]
    fn lazy_paginator_and_zero_copy_paragraphs_match_eager_paginate() {
        let paras = [
            "  第一段：这是一段用于校验零拷贝段落切片的中文文本。",
            "",
            "\u{3000}第二段：包含 English words 与标点符号（测试）。",
            "第三段：用于验证跨页时流式分页与全量分页完全一致，包括偏移量和缩进。",
        ];
        let joined = paras.join("\n");
        let cfg = LayoutConfig {
            width: 260.0,
            height: 110.0,
            font_size: 20.0,
            line_height_multiplier: 1.5,
            paragraph_spacing: 8.0,
            first_line_indent_em: 2.0,
            justify: true,
            ..LayoutConfig::default()
        };

        let eager = paginate(&joined, &cfg, &EstimateMeasurer);
        let from_paras = paginate_paragraphs(&paras, &cfg, &EstimateMeasurer);
        assert_eq!(eager.total_bytes, from_paras.total_bytes);
        assert_eq!(eager.page_count(), from_paras.page_count());

        for (ep, pp) in eager.pages.iter().zip(&from_paras.pages) {
            assert_eq!(ep.byte_start, pp.byte_start);
            assert_eq!(ep.byte_end, pp.byte_end);
            assert_eq!(ep.lines.len(), pp.lines.len());
            for (el, pl) in ep.lines.iter().zip(&pp.lines) {
                assert_eq!(el.text(&joined), pl.text_in_paragraphs(&paras));
                assert_eq!(el.byte_start, pl.byte_start);
                assert_eq!(el.byte_end, pl.byte_end);
                assert_eq!(el.y, pl.y);
                assert_eq!(el.indent, pl.indent);
                assert_eq!(el.width, pl.width);
            }
        }

        // First page via lazy Paginator matches page 0 without processing the whole text.
        let first_lazy = Paginator::new(&joined, cfg, &EstimateMeasurer).next().unwrap();
        assert_eq!(first_lazy, eager.pages[0]);
    }
}
