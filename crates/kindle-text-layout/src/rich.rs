//! Rich-text and inline-image pagination built directly on the core GB/T 15834 /
//! CLREQ CJK+Latin line breaker and Box-Glue-Penalty DP in [`crate::typography`].
//!
//! Plain-text chapters should continue using [`crate::paginate`] /
//! [`crate::paginate_paragraphs`] for zero-allocation fast-path layout. Rich
//! EPUB/HTML chapters (WeRead, Legado) with headings, inline emphasis,
//! highlights, links, blockquotes, dividers, and inline figures use
//! [`paginate_rich_blocks`].

use crate::metrics::GlyphMeasurer;
use crate::paginate::{LaidOutLine, LayoutConfig};
use crate::typography::{ParagraphScratch, wrap_paragraph_lines};

/// Semantic inline or block text style attached to a byte range.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum SpanStyle {
    #[default]
    Regular,
    Bold,
    Italic,
    Heading(u8),
    Quote,
    Code,
    Highlight,
    Footnote,
}

/// Inline styled byte range (`[start, end)`) inside a [`RichBlock::Paragraph`]'s
/// `text` string.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct StyledSpan {
    pub start: usize,
    pub end: usize,
    pub style: SpanStyle,
    pub link_id: Option<u32>,
}

/// Structured rich-document block fed into [`paginate_rich_blocks`].
#[derive(Clone, Debug, PartialEq)]
pub enum RichBlock {
    Paragraph {
        text: String,
        spans: Vec<StyledSpan>,
        indent_em: f32,
        quote_bar: bool,
    },
    Heading {
        level: u8,
        text: String,
    },
    Image {
        image_id: String,
        width_px: u32,
        height_px: u32,
        caption: Option<String>,
    },
    Divider,
}

/// An inline [`StyledSpan`] clipped into line-local UTF-8 byte offsets
/// (`0..=line_text.len()`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct LineSpan {
    /// Start UTF-8 byte offset relative to the line's text slice.
    pub start: usize,
    /// End UTF-8 byte offset relative to the line's text slice.
    pub end: usize,
    pub style: SpanStyle,
    pub link_id: Option<u32>,
}

/// Positioned visual element emitted onto a [`RichLaidOutPage`].
#[derive(Clone, Debug, PartialEq)]
pub enum RichPageItem {
    /// A wrapped text line from a [`RichBlock::Paragraph`] or [`RichBlock::Heading`].
    TextLine {
        block_index: usize,
        line: LaidOutLine,
        /// Logical font size used to wrap and render this line.
        font_size: f32,
        /// Horizontal left offset from the text column edge (e.g. blockquote bar inset).
        x_offset: f32,
        /// Effective wrapping width for this line (excluding `x_offset`).
        column_width: f32,
        /// Whether a vertical quotation accent bar should be drawn left of this line.
        quote_bar: bool,
        /// Default style for bytes not covered by an explicit [`LineSpan`].
        base_style: SpanStyle,
        /// Inline spans clipped to this line's UTF-8 slice.
        spans: Vec<LineSpan>,
    },
    /// A scaled, horizontally centered inline image block with optional wrapped caption.
    Image {
        block_index: usize,
        image_id: String,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        caption_lines: Vec<LaidOutLine>,
        caption_font_size: f32,
    },
    /// A horizontal section divider rule.
    Divider {
        block_index: usize,
        y: f32,
        width: f32,
        height: f32,
    },
}

impl RichPageItem {
    /// Source block index within the slice passed to [`paginate_rich_blocks`].
    #[inline]
    pub const fn block_index(&self) -> usize {
        match self {
            Self::TextLine { block_index, .. }
            | Self::Image { block_index, .. }
            | Self::Divider { block_index, .. } => *block_index,
        }
    }

    /// Vertical top coordinate on the page in logical pixels.
    #[inline]
    pub const fn y(&self) -> f32 {
        match self {
            Self::TextLine { line, .. } => line.y,
            Self::Image { y, .. } | Self::Divider { y, .. } => *y,
        }
    }

    /// Borrow the exact UTF-8 text slice for a [`RichPageItem::TextLine`] from
    /// the original `blocks` slice.
    pub fn text<'a>(&self, blocks: &'a [RichBlock]) -> Option<&'a str> {
        let Self::TextLine {
            block_index, line, ..
        } = self
        else {
            return None;
        };
        let raw = match blocks.get(*block_index)? {
            RichBlock::Paragraph { text, .. } | RichBlock::Heading { text, .. } => text.as_str(),
            RichBlock::Image { .. } | RichBlock::Divider => return None,
        };
        raw.get(line.para_byte_start..line.para_byte_end)
    }

    /// Borrow a caption line slice for a [`RichPageItem::Image`] from the
    /// original `blocks` slice.
    pub fn caption_line_text<'a>(
        &self,
        blocks: &'a [RichBlock],
        caption_line_index: usize,
    ) -> Option<&'a str> {
        let Self::Image {
            block_index,
            caption_lines,
            ..
        } = self
        else {
            return None;
        };
        let line = caption_lines.get(caption_line_index)?;
        let RichBlock::Image {
            caption: Some(cap), ..
        } = blocks.get(*block_index)?
        else {
            return None;
        };
        cap.get(line.para_byte_start..line.para_byte_end)
    }
}

/// A single paginated screen of [`RichPageItem`] elements.
#[derive(Clone, Debug, PartialEq)]
pub struct RichLaidOutPage {
    pub page_index: usize,
    pub block_start: usize,
    pub block_end: usize,
    pub items: Vec<RichPageItem>,
}

/// Complete paginated rich document.
#[derive(Clone, Debug, PartialEq)]
pub struct RichDocumentPages {
    pub pages: Vec<RichLaidOutPage>,
    pub total_blocks: usize,
}

impl RichDocumentPages {
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn page(&self, index: usize) -> Option<&RichLaidOutPage> {
        self.pages.get(index)
    }

    /// Map a `block_index` to the first page containing that block in $O(\log P)$.
    pub fn page_for_block(&self, block_index: usize) -> usize {
        if self.pages.is_empty() {
            return 0;
        }
        let idx = self
            .pages
            .partition_point(|page| page.block_end <= block_index);
        idx.min(self.pages.len() - 1)
    }
}

/// Compute logical heading font size from body font size and heading level (`1..=6`).
#[inline]
pub fn heading_font_size(body_font_size: f32, level: u8) -> f32 {
    let base = body_font_size.max(8.0);
    let scale = match level {
        0 | 1 => 1.45,
        2 => 1.30,
        3 => 1.18,
        _ => 1.08,
    };
    (base * scale).round()
}

#[inline]
fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

#[inline]
fn ceil_char_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

fn clip_spans_for_line(
    text: &str,
    spans: &[StyledSpan],
    line_start: usize,
    line_end: usize,
) -> Vec<LineSpan> {
    if spans.is_empty() || line_start >= line_end {
        return Vec::new();
    }
    let mut out = Vec::new();
    for span in spans {
        if span.start >= span.end || span.end <= line_start || span.start >= line_end {
            continue;
        }
        let clipped_start = floor_char_boundary(text, span.start.max(line_start));
        let clipped_end = ceil_char_boundary(text, span.end.min(line_end)).min(line_end);
        if clipped_start < clipped_end {
            out.push(LineSpan {
                start: clipped_start - line_start,
                end: clipped_end - line_start,
                style: span.style,
                link_id: span.link_id,
            });
        }
    }
    out
}

fn flush_page(pages: &mut Vec<RichLaidOutPage>, current_items: &mut Vec<RichPageItem>) {
    if current_items.is_empty() {
        return;
    }
    let page_index = pages.len();
    let block_start = current_items.first().map_or(0, RichPageItem::block_index);
    let block_end = current_items
        .last()
        .map_or(block_start, |item| item.block_index().saturating_add(1));
    let items = std::mem::take(current_items);
    pages.push(RichLaidOutPage {
        page_index,
        block_start,
        block_end,
        items,
    });
}

fn trim_paragraph_bounds(raw: &str) -> (&str, usize) {
    let no_cr = raw.strip_suffix('\r').unwrap_or(raw);
    let trimmed_lead = no_cr.trim_start_matches([' ', '\t', '\u{3000}']);
    let lead_bytes = no_cr.len() - trimmed_lead.len();
    let trimmed = trimmed_lead.trim_end_matches([' ', '\t', '\u{3000}']);
    (trimmed, lead_bytes)
}

fn fit_image_dimensions(width_px: u32, height_px: u32, max_w: f32, max_h: f32) -> (f32, f32) {
    let max_w = max_w.max(1.0);
    let max_h = max_h.max(1.0);
    if width_px == 0 || height_px == 0 {
        let side = max_w.min(max_h).clamp(1.0, 128.0);
        return (side, side);
    }
    let w = width_px as f32;
    let h = height_px as f32;
    let scale = (max_w / w).min(max_h / h).min(1.0);
    ((w * scale).max(1.0), (h * scale).max(1.0))
}

/// Paginate a slice of [`RichBlock`] elements into [`RichDocumentPages`],
/// reusing the exact GB/T 15834 / CLREQ CJK+Latin line breaker and
/// Box-Glue-Penalty DP used by [`crate::paginate`].
pub fn paginate_rich_blocks(
    blocks: &[RichBlock],
    config: &LayoutConfig,
    measurer: &impl GlyphMeasurer,
) -> RichDocumentPages {
    let body_line_h = config.line_height();
    let para_gap = config.paragraph_spacing.max(0.0);
    let col_width = config.width.max(1.0);

    let mut pages: Vec<RichLaidOutPage> = Vec::new();
    let mut current_items: Vec<RichPageItem> = Vec::new();
    let mut y = 0.0_f32;
    let mut scratch = ParagraphScratch::new();
    let mut wrapped_lines: Vec<LaidOutLine> = Vec::new();
    let mut synthetic_doc_offset = 0usize;

    for (block_index, block) in blocks.iter().enumerate() {
        match block {
            RichBlock::Paragraph {
                text,
                spans,
                indent_em,
                quote_bar,
            } => {
                let (trimmed, lead_bytes) = trim_paragraph_bounds(text);
                if trimmed.is_empty() {
                    synthetic_doc_offset += text.len().saturating_add(1);
                    continue;
                }
                let x_offset = if *quote_bar && col_width > config.font_size * 2.5 {
                    (config.font_size * 0.85).round()
                } else {
                    0.0
                };
                let effective_width = (col_width - x_offset).max(config.font_size.max(1.0));
                let para_cfg = LayoutConfig {
                    width: effective_width,
                    first_line_indent_em: indent_em.max(0.0),
                    ..*config
                };
                let base_style = if *quote_bar {
                    SpanStyle::Quote
                } else {
                    SpanStyle::Regular
                };

                wrapped_lines.clear();
                wrap_paragraph_lines(
                    trimmed,
                    synthetic_doc_offset + lead_bytes,
                    lead_bytes,
                    block_index,
                    &para_cfg,
                    measurer,
                    &mut scratch,
                    |line| wrapped_lines.push(line),
                );
                let total_in_para = wrapped_lines.len();
                for (li, mut line) in wrapped_lines.iter().copied().enumerate() {
                    let max_h = config.page_height(pages.len());
                    let overflows = !current_items.is_empty() && y + body_line_h > max_h + 0.01;
                    let orphan_next = config.prevent_orphans
                        && !current_items.is_empty()
                        && total_in_para.saturating_sub(li + 1) == 1
                        && (y + 2.0 * body_line_h > max_h + 0.01);
                    if overflows || orphan_next {
                        flush_page(&mut pages, &mut current_items);
                        y = 0.0;
                    }
                    line.y = y;
                    let is_para_end = line.is_paragraph_end;
                    let line_spans =
                        clip_spans_for_line(text, spans, line.para_byte_start, line.para_byte_end);
                    current_items.push(RichPageItem::TextLine {
                        block_index,
                        line,
                        font_size: config.font_size,
                        x_offset,
                        column_width: effective_width,
                        quote_bar: *quote_bar,
                        base_style,
                        spans: line_spans,
                    });
                    y += body_line_h + if is_para_end { para_gap } else { 0.0 };
                }
                synthetic_doc_offset += text.len().saturating_add(1);
            }

            RichBlock::Heading { level, text } => {
                let (trimmed, lead_bytes) = trim_paragraph_bounds(text);
                if trimmed.is_empty() {
                    synthetic_doc_offset += text.len().saturating_add(1);
                    continue;
                }
                let norm_level = (*level).clamp(1, 6);
                let h_font_size = heading_font_size(config.font_size, norm_level);
                let h_cfg = LayoutConfig {
                    width: col_width,
                    font_size: h_font_size,
                    line_height_multiplier: config.line_height_multiplier.clamp(1.2, 1.45),
                    first_line_indent_em: 0.0,
                    justify: false,
                    ..*config
                };
                let h_line_h = h_cfg.line_height();
                let top_space = if y > 0.0 {
                    (para_gap * 0.75).max(h_font_size * 0.35)
                } else {
                    0.0
                };
                let bottom_space = (para_gap * 1.1).max(h_font_size * 0.45);

                wrapped_lines.clear();
                wrap_paragraph_lines(
                    trimmed,
                    synthetic_doc_offset + lead_bytes,
                    lead_bytes,
                    block_index,
                    &h_cfg,
                    measurer,
                    &mut scratch,
                    |line| wrapped_lines.push(line),
                );
                let heading_height = (wrapped_lines.len() as f32) * h_line_h;
                let max_h = config.page_height(pages.len());

                // Keep heading together with at least one following body line when
                // moving to a fresh page avoids stranding it at the page bottom.
                let needed_with_next = top_space + heading_height + bottom_space + body_line_h;
                let fits_on_fresh_page =
                    heading_height + bottom_space + body_line_h <= config.page_height(pages.len() + 1) + 0.01;
                if !current_items.is_empty()
                    && (y + top_space + heading_height > max_h + 0.01
                        || (y + needed_with_next > max_h + 0.01 && fits_on_fresh_page))
                {
                    flush_page(&mut pages, &mut current_items);
                    y = 0.0;
                } else {
                    y += top_space;
                }

                for mut line in wrapped_lines.iter().copied() {
                    let cur_max_h = config.page_height(pages.len());
                    if !current_items.is_empty() && y + h_line_h > cur_max_h + 0.01 {
                        flush_page(&mut pages, &mut current_items);
                        y = 0.0;
                    }
                    line.y = y;
                    let is_end = line.is_paragraph_end;
                    current_items.push(RichPageItem::TextLine {
                        block_index,
                        line,
                        font_size: h_font_size,
                        x_offset: 0.0,
                        column_width: col_width,
                        quote_bar: false,
                        base_style: SpanStyle::Heading(norm_level),
                        spans: Vec::new(),
                    });
                    y += h_line_h + if is_end { bottom_space } else { 0.0 };
                }
                synthetic_doc_offset += text.len().saturating_add(1);
            }

            RichBlock::Image {
                image_id,
                width_px,
                height_px,
                caption,
            } => {
                let caption_font_size = (config.font_size * 0.82).max(10.0);
                let caption_cfg = LayoutConfig {
                    width: col_width,
                    font_size: caption_font_size,
                    line_height_multiplier: 1.35,
                    first_line_indent_em: 0.0,
                    justify: false,
                    ..*config
                };
                let caption_line_h = caption_cfg.line_height();
                let mut caption_lines: Vec<LaidOutLine> = Vec::new();
                if let Some(cap_text) = caption.as_deref() {
                    let (trimmed, lead_bytes) = trim_paragraph_bounds(cap_text);
                    if !trimmed.is_empty() {
                        wrap_paragraph_lines(
                            trimmed,
                            synthetic_doc_offset + lead_bytes,
                            lead_bytes,
                            block_index,
                            &caption_cfg,
                            measurer,
                            &mut scratch,
                            |line| caption_lines.push(line),
                        );
                    }
                }
                let caption_gap = if caption_lines.is_empty() {
                    0.0
                } else {
                    (caption_font_size * 0.4).max(4.0)
                };
                let caption_total_h = if caption_lines.is_empty() {
                    0.0
                } else {
                    caption_gap + (caption_lines.len() as f32) * caption_line_h
                };

                let cur_page_h = config.page_height(pages.len());
                let full_img_budget_h = (cur_page_h - caption_total_h).max(body_line_h);
                let (mut draw_w, mut draw_h) =
                    fit_image_dimensions(*width_px, *height_px, col_width, full_img_budget_h);
                let mut total_h = draw_h + caption_total_h;

                // Break to a fresh page when the image block cannot fit in the
                // remaining space on a non-empty page.
                if !current_items.is_empty() && y + total_h > cur_page_h + 0.01 {
                    flush_page(&mut pages, &mut current_items);
                    y = 0.0;
                    let next_page_h = config.page_height(pages.len());
                    let next_img_budget_h = (next_page_h - caption_total_h).max(body_line_h);
                    (draw_w, draw_h) =
                        fit_image_dimensions(*width_px, *height_px, col_width, next_img_budget_h);
                    total_h = draw_h + caption_total_h;
                }

                // If even on a fresh page the image + caption exceeds page_height,
                // scale the image down so the block fits cleanly without clipping.
                let active_page_h = config.page_height(pages.len());
                if total_h > active_page_h && draw_h > 1.0 {
                    let avail_img_h = (active_page_h - caption_total_h).max(1.0);
                    (draw_w, draw_h) =
                        fit_image_dimensions(*width_px, *height_px, col_width, avail_img_h);
                    total_h = draw_h + caption_total_h;
                }

                let img_x = ((col_width - draw_w) * 0.5).max(0.0);
                let img_y = y;
                for (ci, cap_line) in caption_lines.iter_mut().enumerate() {
                    cap_line.y = img_y + draw_h + caption_gap + (ci as f32) * caption_line_h;
                }

                current_items.push(RichPageItem::Image {
                    block_index,
                    image_id: image_id.clone(),
                    x: img_x,
                    y: img_y,
                    width: draw_w,
                    height: draw_h,
                    caption_lines,
                    caption_font_size,
                });
                y += total_h + para_gap;
                synthetic_doc_offset += caption.as_ref().map_or(1, |c| c.len().saturating_add(1));
            }

            RichBlock::Divider => {
                let divider_block_h = (body_line_h * 0.8).max(8.0);
                let max_h = config.page_height(pages.len());
                if !current_items.is_empty() && y + divider_block_h > max_h + 0.01 {
                    flush_page(&mut pages, &mut current_items);
                    y = 0.0;
                }
                current_items.push(RichPageItem::Divider {
                    block_index,
                    y: y + divider_block_h * 0.5,
                    width: col_width,
                    height: 1.0,
                });
                y += divider_block_h + para_gap;
                synthetic_doc_offset += 1;
            }
        }
    }

    if !current_items.is_empty() {
        flush_page(&mut pages, &mut current_items);
    } else if pages.is_empty() {
        pages.push(RichLaidOutPage {
            page_index: 0,
            block_start: 0,
            block_end: blocks.len(),
            items: Vec::new(),
        });
    }

    RichDocumentPages {
        pages,
        total_blocks: blocks.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EstimateMeasurer;

    fn test_config() -> LayoutConfig {
        LayoutConfig {
            width: 320.0,
            height: 260.0,
            font_size: 20.0,
            line_height_multiplier: 1.5,
            paragraph_spacing: 10.0,
            first_line_indent_em: 2.0,
            justify: true,
            ..LayoutConfig::default()
        }
    }

    #[test]
    fn headings_scale_by_level_and_avoid_page_bottom_orphans() {
        assert!(heading_font_size(20.0, 1) > heading_font_size(20.0, 2));
        assert!(heading_font_size(20.0, 2) > heading_font_size(20.0, 3));
        assert!(heading_font_size(20.0, 3) > heading_font_size(20.0, 4));

        // Fill most of page 0 with body lines, then place a heading + paragraph.
        let blocks = vec![
            RichBlock::Paragraph {
                text: "这是一段用来填满第一页大部分高度的中文正文内容，用于测试标题不会被孤立地留在页面底部，而是会跟随下一段一起进入下一页。".into(),
                spans: Vec::new(),
                indent_em: 2.0,
                quote_bar: false,
            },
            RichBlock::Heading {
                level: 2,
                text: "第二章 新的旅程".into(),
            },
            RichBlock::Paragraph {
                text: "紧跟在标题后面的第一段正文内容。".into(),
                spans: Vec::new(),
                indent_em: 2.0,
                quote_bar: false,
            },
        ];
        let cfg = LayoutConfig {
            height: 200.0,
            ..test_config()
        };
        let doc = paginate_rich_blocks(&blocks, &cfg, &EstimateMeasurer);
        assert!(doc.page_count() >= 2);
        // Heading (block 1) and its following paragraph (block 2) should start on the same page.
        let heading_page = doc.page_for_block(1);
        let para_after_page = doc.page_for_block(2);
        assert_eq!(heading_page, para_after_page);

        let heading_item = doc.pages[heading_page]
            .items
            .iter()
            .find(|item| item.block_index() == 1)
            .expect("heading item present");
        match heading_item {
            RichPageItem::TextLine {
                font_size,
                base_style,
                ..
            } => {
                assert_eq!(*base_style, SpanStyle::Heading(2));
                assert!(*font_size > cfg.font_size);
            }
            _ => panic!("expected TextLine for heading"),
        }
        assert_eq!(heading_item.text(&blocks), Some("第二章 新的旅程"));
    }

    #[test]
    fn inline_spans_and_highlights_clip_cleanly_across_wrapped_lines() {
        let text = "前半段普通文字，中间是一段很长的重点高亮与粗体标注内容，后半段还有链接与脚注。".to_string();
        let hl_start = text.find("中间").unwrap();
        let hl_end = text.find("，后半段").unwrap();
        let link_start = text.find("链接").unwrap();
        let link_end = link_start + "链接".len();

        let blocks = vec![RichBlock::Paragraph {
            text: text.clone(),
            spans: vec![
                StyledSpan {
                    start: hl_start,
                    end: hl_end,
                    style: SpanStyle::Highlight,
                    link_id: None,
                },
                StyledSpan {
                    start: link_start,
                    end: link_end,
                    style: SpanStyle::Bold,
                    link_id: Some(42),
                },
                // Deliberately malformed non-char-boundary and out-of-range span to test clamping.
                StyledSpan {
                    start: 1,
                    end: text.len() + 50,
                    style: SpanStyle::Italic,
                    link_id: None,
                },
            ],
            indent_em: 0.0,
            quote_bar: false,
        }];
        let cfg = LayoutConfig {
            width: 180.0,
            height: 400.0,
            ..test_config()
        };
        let doc = paginate_rich_blocks(&blocks, &cfg, &EstimateMeasurer);
        assert_eq!(doc.page_count(), 1);
        assert!(doc.pages[0].items.len() >= 3, "text must wrap across multiple lines");

        let mut reconstructed_highlight = String::new();
        let mut saw_link = false;
        for item in &doc.pages[0].items {
            if let RichPageItem::TextLine { spans, .. } = item {
                let line_str = item.text(&blocks).expect("valid line slice");
                for span in spans {
                    assert!(span.start < span.end && span.end <= line_str.len());
                    assert!(line_str.is_char_boundary(span.start));
                    assert!(line_str.is_char_boundary(span.end));
                    if span.style == SpanStyle::Highlight {
                        reconstructed_highlight.push_str(&line_str[span.start..span.end]);
                    }
                    if span.link_id == Some(42) {
                        assert_eq!(&line_str[span.start..span.end], "链接");
                        saw_link = true;
                    }
                }
            }
        }
        assert_eq!(reconstructed_highlight, &text[hl_start..hl_end]);
        assert!(saw_link);
    }

    #[test]
    fn inline_image_block_breaks_to_next_page_and_scales_oversized_figures() {
        let blocks = vec![
            RichBlock::Paragraph {
                text: "第一段文字占据上方空间，随后插入一张较高的插图，确认剩余空间不足时整张图片与图注会整体移到下一页。".into(),
                spans: Vec::new(),
                indent_em: 2.0,
                quote_bar: false,
            },
            RichBlock::Image {
                image_id: "fig-1".into(),
                width_px: 400,
                height_px: 200,
                caption: Some("图 1：墨水屏排版示意图".into()),
            },
            RichBlock::Divider,
            RichBlock::Image {
                image_id: "fig-tall".into(),
                width_px: 800,
                height_px: 2400,
                caption: Some("图 2：超长插图等比缩放".into()),
            },
        ];
        let cfg = test_config(); // 320x260
        let doc = paginate_rich_blocks(&blocks, &cfg, &EstimateMeasurer);
        assert!(doc.page_count() >= 3);

        // fig-1 must break to page 1 because page 0 already has 4 lines (~130px)
        // and fig-1 (160px) + caption (~29px) > remaining 130px.
        let fig1_page = doc.page_for_block(1);
        assert_eq!(fig1_page, 1);
        let fig1 = doc.pages[fig1_page]
            .items
            .iter()
            .find(|it| it.block_index() == 1)
            .expect("fig-1 present");
        match fig1 {
            RichPageItem::Image {
                image_id,
                x,
                y,
                width,
                height,
                caption_lines,
                ..
            } => {
                assert_eq!(image_id, "fig-1");
                assert_eq!(*y, 0.0);
                assert!((*width - 320.0).abs() < 0.5);
                assert!((*height - 160.0).abs() < 0.5);
                assert!(*x >= 0.0);
                assert_eq!(caption_lines.len(), 1);
                assert!(caption_lines[0].y > *y + *height);
                assert_eq!(
                    fig1.caption_line_text(&blocks, 0),
                    Some("图 1：墨水屏排版示意图")
                );
            }
            _ => panic!("expected Image item"),
        }

        // fig-tall must scale down so image + caption fits inside page height (260px).
        let fig2_page = doc.page_for_block(3);
        let fig2 = doc.pages[fig2_page]
            .items
            .iter()
            .find(|it| it.block_index() == 3)
            .expect("fig-tall present");
        match fig2 {
            RichPageItem::Image {
                width,
                height,
                caption_lines,
                caption_font_size,
                ..
            } => {
                let cap_h = (caption_lines.len() as f32) * (caption_font_size * 1.35);
                assert!(*height + cap_h <= cfg.height + 1.0);
                // Aspect ratio 1:3 preserved.
                assert!((*width / *height - (1.0 / 3.0)).abs() < 0.05);
            }
            _ => panic!("expected Image item"),
        }
    }

    #[test]
    fn quote_bar_narrows_column_and_empty_blocks_remain_navigable() {
        let empty = paginate_rich_blocks(&[], &test_config(), &EstimateMeasurer);
        assert_eq!(empty.page_count(), 1);
        assert!(empty.pages[0].items.is_empty());
        assert_eq!(empty.page_for_block(0), 0);

        let blocks = vec![RichBlock::Paragraph {
            text: "这是一段引用文字，应该保留左侧竖线缩进。".into(),
            spans: Vec::new(),
            indent_em: 0.0,
            quote_bar: true,
        }];
        let doc = paginate_rich_blocks(&blocks, &test_config(), &EstimateMeasurer);
        let first = &doc.pages[0].items[0];
        match first {
            RichPageItem::TextLine {
                x_offset,
                column_width,
                quote_bar,
                base_style,
                ..
            } => {
                assert!(*quote_bar);
                assert!(*x_offset > 0.0);
                assert!(*column_width < test_config().width);
                assert_eq!(*base_style, SpanStyle::Quote);
            }
            _ => panic!("expected quote TextLine"),
        }
    }
}
