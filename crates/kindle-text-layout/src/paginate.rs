//! CJK/Latin paragraph wrapping and vertical page-breaking engine.
//!
//! Uses zero-copy byte ranges inside [`LaidOutLine`] (no per-line `String`
//! allocation), reuses a single cluster scratch buffer across paragraphs, and
//! exposes both eager [`paginate`] / [`paginate_paragraphs`] helpers and an
//! incremental [`Paginator`] for O(1-page) first-screen layout on large texts.

use std::collections::VecDeque;

use crate::metrics::GlyphMeasurer;
use crate::typography::{ParagraphScratch, wrap_paragraph_lines};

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
    /// Compress adjacent fullwidth CJK punctuation by `0.5em` (GB/T 15834 / CLREQ)
    /// and optically trim line-start opening punctuation to align with the left margin.
    pub punctuation_compression: bool,
    /// Insert automatic optical spacing glue (`0.20em` nominal, `0.12em..0.32em`)
    /// at CJK–Latin and CJK–Digit boundaries.
    pub cjk_latin_spacing: bool,
    /// Allow line-end stop/comma punctuation (`，。、；：`) to hang optically up
    /// to `0.5em` into the right margin.
    pub hanging_punctuation: bool,
    /// Use bounded-window Box-Glue-Penalty optimal paragraph line breaking
    /// instead of greedy first-fit wrapping.
    pub optimal_line_break: bool,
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
            punctuation_compression: true,
            cjk_latin_spacing: true,
            hanging_punctuation: true,
            optimal_line_break: true,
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
    /// Optical right-margin overhang width (in logical pixels, `0.0..=0.5em`)
    /// when a line-end stop/comma (`，。、；：`) hangs into the right margin.
    pub hanging_width: f32,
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

/// Specification for a non-text block box (such as an inline illustration)
/// anchored at a UTF-8 `byte_offset` in the source document.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockBoxSpec {
    /// UTF-8 byte offset in the source document where this block belongs.
    pub byte_offset: usize,
    /// Intrinsic or preferred logical width (clamped to `config.width`).
    pub width: f32,
    /// Intrinsic or preferred logical height (clamped to page height).
    pub height: f32,
    /// Caller-defined tag (e.g. inline image index) preserved on [`PlacedBlockBox`].
    pub tag: u32,
}

/// Final non-overlapping placement of a [`BlockBoxSpec`] within a [`LaidOutPage`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedBlockBox {
    pub tag: u32,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LaidOutPage {
    pub page_index: usize,
    pub byte_start: usize,
    pub byte_end: usize,
    pub lines: Vec<LaidOutLine>,
    /// Non-overlapping block boxes (e.g. inline illustrations) placed during
    /// [`paginate_with_blocks`], empty for pure-text [`paginate`] calls.
    pub block_boxes: Vec<PlacedBlockBox>,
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

/// Incremental lazy paginator that wraps only enough paragraphs to emit the
/// next [`LaidOutPage`], allowing O(1-page) first-screen layout on arbitrarily
/// large documents.
pub struct Paginator<'a, M: GlyphMeasurer> {
    text: &'a str,
    cursor: usize,
    para_index: usize,
    config: LayoutConfig,
    measurer: &'a M,
    scratch: ParagraphScratch,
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
            scratch: ParagraphScratch::new(),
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
                wrap_paragraph_lines(
                    trimmed,
                    line_start + lead_bytes,
                    lead_bytes,
                    para_index,
                    &self.config,
                    self.measurer,
                    &mut self.scratch,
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
                    block_boxes: Vec::new(),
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
            block_boxes: Vec::new(),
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

/// Paginate a plain-text chapter interleaved with vertical block boxes (e.g.
/// inline EPUB/HTML illustrations), reserving exact vertical space for each box
/// so illustrations never overlap body text and automatically overflow to the
/// next page when remaining space is insufficient.
pub fn paginate_with_blocks(
    text: &str,
    config: &LayoutConfig,
    measurer: &impl GlyphMeasurer,
    blocks: &[BlockBoxSpec],
) -> DocumentPages {
    if blocks.is_empty() {
        return paginate(text, config, measurer);
    }

    let mut sorted_blocks = blocks.to_vec();
    sorted_blocks.sort_by_key(|b| (b.byte_offset, b.tag));

    let line_h = config.line_height();
    let para_gap = config.paragraph_spacing.max(0.0);
    let cap = config.estimated_lines_per_page();
    let content_w = config.width.max(1.0);

    // Pre-wrap all paragraphs into a stream of lines with exact document byte offsets.
    let mut all_lines: Vec<LaidOutLine> = Vec::new();
    let mut scratch = ParagraphScratch::new();
    let bytes = text.as_bytes();
    let mut cursor = 0usize;
    let mut para_index = 0usize;
    while cursor < bytes.len() {
        let line_start = cursor;
        while cursor < bytes.len() && bytes[cursor] != b'\n' {
            cursor += 1;
        }
        let mut line_end = cursor;
        if line_end > line_start && bytes[line_end - 1] == b'\r' {
            line_end -= 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b'\n' {
            cursor += 1;
        }
        let raw_para = &text[line_start..line_end];
        let trimmed_lead = raw_para.trim_start_matches([' ', '\t', '\u{3000}']);
        let lead_bytes = raw_para.len() - trimmed_lead.len();
        let trimmed = trimmed_lead.trim_end_matches([' ', '\t', '\u{3000}']);
        if !trimmed.is_empty() {
            wrap_paragraph_lines(
                trimmed,
                line_start + lead_bytes,
                lead_bytes,
                para_index,
                config,
                measurer,
                &mut scratch,
                |line| all_lines.push(line),
            );
            para_index += 1;
        }
    }

    let mut pages: Vec<LaidOutPage> = Vec::new();
    let mut cur_lines: Vec<LaidOutLine> = Vec::with_capacity(cap);
    let mut cur_boxes: Vec<PlacedBlockBox> = Vec::new();
    let mut cur_byte_start: Option<usize> = None;
    let mut cur_byte_end: usize = 0;
    let mut y = 0.0_f32;

    let flush_page = |pages: &mut Vec<LaidOutPage>,
                      cur_lines: &mut Vec<LaidOutLine>,
                      cur_boxes: &mut Vec<PlacedBlockBox>,
                      cur_byte_start: &mut Option<usize>,
                      cur_byte_end: &mut usize,
                      y: &mut f32| {
        if cur_lines.is_empty() && cur_boxes.is_empty() {
            return;
        }
        let page_index = pages.len();
        let bs = cur_byte_start.take().unwrap_or(0);
        let be = (*cur_byte_end).max(bs);
        pages.push(LaidOutPage {
            page_index,
            byte_start: bs,
            byte_end: be,
            lines: std::mem::replace(cur_lines, Vec::with_capacity(cap)),
            block_boxes: std::mem::take(cur_boxes),
        });
        *y = 0.0;
    };

    let place_block = |blk: BlockBoxSpec,
                       pages: &mut Vec<LaidOutPage>,
                       cur_lines: &mut Vec<LaidOutLine>,
                       cur_boxes: &mut Vec<PlacedBlockBox>,
                       cur_byte_start: &mut Option<usize>,
                       cur_byte_end: &mut usize,
                       y: &mut f32| {
        let mut max_h = config.page_height(pages.len());
        let raw_w = blk.width.max(1.0);
        let raw_h = blk.height.max(1.0);
        let fit_h_limit = max_h.max(1.0);
        let scale = (content_w / raw_w).min(fit_h_limit / raw_h).min(1.0);
        let mut bw = (raw_w * scale).max(1.0);
        let mut bh = (raw_h * scale).max(1.0);

        if (!cur_lines.is_empty() || !cur_boxes.is_empty()) && (*y + bh > max_h + 0.01) {
            flush_page(pages, cur_lines, cur_boxes, cur_byte_start, cur_byte_end, y);
            max_h = config.page_height(pages.len());
            let next_scale = (content_w / raw_w).min(max_h.max(1.0) / raw_h).min(1.0);
            bw = (raw_w * next_scale).max(1.0);
            bh = (raw_h * next_scale).max(1.0);
        }

        let bx = ((content_w - bw) * 0.5).max(0.0);
        if cur_byte_start.is_none() {
            *cur_byte_start = Some(blk.byte_offset.min(text.len()));
        }
        *cur_byte_end = (*cur_byte_end).max(blk.byte_offset.min(text.len()));
        cur_boxes.push(PlacedBlockBox {
            tag: blk.tag,
            x: bx,
            y: *y,
            width: bw,
            height: bh,
        });
        *y += bh + para_gap;
    };

    let mut blk_idx = 0usize;
    for mut line in all_lines {
        while blk_idx < sorted_blocks.len() && sorted_blocks[blk_idx].byte_offset <= line.byte_start {
            place_block(
                sorted_blocks[blk_idx],
                &mut pages,
                &mut cur_lines,
                &mut cur_boxes,
                &mut cur_byte_start,
                &mut cur_byte_end,
                &mut y,
            );
            blk_idx += 1;
        }

        let max_h = config.page_height(pages.len());
        if (!cur_lines.is_empty() || !cur_boxes.is_empty()) && (y + line_h > max_h + 0.01) {
            flush_page(
                &mut pages,
                &mut cur_lines,
                &mut cur_boxes,
                &mut cur_byte_start,
                &mut cur_byte_end,
                &mut y,
            );
        }
        line.y = y;
        if cur_byte_start.is_none() {
            cur_byte_start = Some(line.byte_start);
        }
        cur_byte_end = cur_byte_end.max(line.byte_end);
        let is_para_end = line.is_paragraph_end;
        cur_lines.push(line);
        y += line_h + if is_para_end { para_gap } else { 0.0 };
    }

    while blk_idx < sorted_blocks.len() {
        place_block(
            sorted_blocks[blk_idx],
            &mut pages,
            &mut cur_lines,
            &mut cur_boxes,
            &mut cur_byte_start,
            &mut cur_byte_end,
            &mut y,
        );
        blk_idx += 1;
    }

    if !cur_lines.is_empty() || !cur_boxes.is_empty() {
        cur_byte_end = cur_byte_end.max(text.len());
        flush_page(
            &mut pages,
            &mut cur_lines,
            &mut cur_boxes,
            &mut cur_byte_start,
            &mut cur_byte_end,
            &mut y,
        );
    } else if pages.is_empty() {
        pages.push(LaidOutPage {
            page_index: 0,
            byte_start: 0,
            byte_end: text.len(),
            lines: Vec::new(),
            block_boxes: Vec::new(),
        });
    }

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
    let mut scratch = ParagraphScratch::new();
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
            wrap_paragraph_lines(
                trimmed,
                doc_offset + lead_bytes,
                lead_bytes,
                idx,
                config,
                measurer,
                &mut scratch,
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
                        block_boxes: Vec::new(),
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
            block_boxes: Vec::new(),
        });
    } else if pages.is_empty() {
        pages.push(LaidOutPage {
            page_index: 0,
            byte_start: 0,
            byte_end: total_bytes,
            lines: Vec::new(),
            block_boxes: Vec::new(),
        });
    }

    DocumentPages { pages, total_bytes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EstimateMeasurer;
    use crate::kinsoku::{is_no_line_end, is_no_line_start};

    #[test]
    fn paginate_with_blocks_reserves_non_overlapping_vertical_boxes() {
        let p1 = "第一段正文内容在这里。";
        let p2 = "第二段正文紧跟在插图之后。";
        let text = format!("{p1}\n{p2}");
        let cfg = LayoutConfig {
            width: 400.0,
            height: 300.0,
            font_size: 20.0,
            line_height_multiplier: 1.5,
            paragraph_spacing: 12.0,
            ..LayoutConfig::default()
        };
        let blocks = [BlockBoxSpec {
            byte_offset: p1.len() + 1,
            width: 240.0,
            height: 120.0,
            tag: 7,
        }];
        let doc = paginate_with_blocks(&text, &cfg, &EstimateMeasurer, &blocks);
        assert_eq!(doc.pages.len(), 1);
        let page = &doc.pages[0];
        assert_eq!(page.block_boxes.len(), 1);
        let bx = page.block_boxes[0];
        assert_eq!(bx.tag, 7);
        assert!((bx.x - 80.0).abs() < 0.5, "box should be horizontally centered");
        assert!(bx.y >= page.lines[0].y + cfg.line_height() - 0.1);
        assert!(
            page.lines[1].y >= bx.y + bx.height + cfg.paragraph_spacing - 0.1,
            "second paragraph must sit strictly below the inline image box without overlap"
        );

        let tall_blocks = [BlockBoxSpec {
            byte_offset: p1.len() + 1,
            width: 300.0,
            height: 280.0,
            tag: 9,
        }];
        let doc2 = paginate_with_blocks(&text, &cfg, &EstimateMeasurer, &tall_blocks);
        assert_eq!(doc2.pages.len(), 3);
        assert!(doc2.pages[0].block_boxes.is_empty());
        assert_eq!(doc2.pages[1].block_boxes.len(), 1);
        assert_eq!(doc2.pages[1].block_boxes[0].tag, 9);
        assert!(doc2.pages[1].block_boxes[0].width <= cfg.width + 0.01);
        assert!(doc2.pages[1].block_boxes[0].height <= cfg.height + 0.01);
        assert_eq!(doc2.pages[2].lines.len(), 1);
    }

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
