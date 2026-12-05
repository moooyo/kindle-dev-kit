//! CJK/Latin paragraph wrapping and vertical page-breaking engine.

use crate::kinsoku::{is_cjk_breakable, is_combining_mark, is_no_line_end, is_no_line_start};
use crate::metrics::GlyphMeasurer;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutConfig {
    /// Available text-area width in logical pixels (excluding horizontal margins).
    pub width: f32,
    /// Available text-area height in logical pixels (excluding header/footer/margins).
    pub height: f32,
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
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            width: 560.0,
            height: 700.0,
            font_size: 22.0,
            line_height_multiplier: 1.6,
            paragraph_spacing: 12.0,
            first_line_indent_em: 2.0,
            justify: true,
        }
    }
}

impl LayoutConfig {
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
}

#[derive(Clone, Debug, PartialEq)]
pub struct LaidOutLine {
    pub text: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub y: f32,
    pub indent: f32,
    pub width: f32,
    pub paragraph_index: usize,
    pub is_paragraph_end: bool,
    pub can_justify: bool,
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

#[derive(Clone, Copy)]
struct Cluster {
    byte_start: usize,
    byte_end: usize,
    first_char: char,
    width: f32,
    is_space: bool,
}

/// Group Unicode scalars into base + combining-mark clusters with measured width.
fn build_clusters(
    text: &str,
    base_offset: usize,
    font_size: f32,
    measurer: &impl GlyphMeasurer,
) -> Vec<Cluster> {
    let mut clusters: Vec<Cluster> = Vec::new();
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
            width: measurer.advance(ch, font_size).max(0.0),
            is_space: ch == ' ' || ch == '\t',
        });
    }
    clusters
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

/// Paginate a plain-text chapter (`\n`-delimited paragraphs) into responsive
/// pages with CJK kinsoku line-breaking and exact UTF-8 byte ranges.
pub fn paginate(
    text: &str,
    config: &LayoutConfig,
    measurer: &impl GlyphMeasurer,
) -> DocumentPages {
    let mut all_lines = Vec::new();
    let mut para_index = 0usize;
    let mut cursor = 0usize;
    let bytes = text.as_bytes();

    while cursor < bytes.len() {
        let line_start = cursor;
        while cursor < bytes.len() && bytes[cursor] != b'\n' {
            cursor += 1;
        }
        let mut line_end = cursor;
        if line_end > line_start && bytes[line_end - 1] == b'\r' {
            line_end -= 1;
        }
        let raw_para = &text[line_start..line_end];
        let trimmed_lead = raw_para.trim_start_matches([' ', '\t', '\u{3000}']);
        let lead_bytes = raw_para.len() - trimmed_lead.len();
        let trimmed = trimmed_lead.trim_end_matches([' ', '\t', '\u{3000}']);
        if !trimmed.is_empty() {
            wrap_paragraph(
                trimmed,
                line_start + lead_bytes,
                para_index,
                config,
                measurer,
                &mut all_lines,
            );
            para_index += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b'\n' {
            cursor += 1;
        }
    }

    pack_lines_into_pages(all_lines, text.len(), config)
}

/// Paginate an already-split slice of paragraph strings (synthesizing monotonic
/// byte offsets separated by `\n` so `page_for_byte_offset` works seamlessly).
pub fn paginate_paragraphs(
    paragraphs: &[&str],
    config: &LayoutConfig,
    measurer: &impl GlyphMeasurer,
) -> DocumentPages {
    let mut joined = String::new();
    for (idx, p) in paragraphs.iter().enumerate() {
        if idx > 0 {
            joined.push('\n');
        }
        joined.push_str(p);
    }
    paginate(&joined, config, measurer)
}

fn wrap_paragraph(
    para: &str,
    para_offset: usize,
    paragraph_index: usize,
    config: &LayoutConfig,
    measurer: &impl GlyphMeasurer,
    out: &mut Vec<LaidOutLine>,
) {
    let clusters = build_clusters(para, para_offset, config.font_size.max(1.0), measurer);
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
            end = pos + 1;
        }

        if end < clusters.len() {
            // 1. Respect Latin word boundaries if we landed inside an unbreakable run.
            if !can_break_between(&clusters[end - 1], &clusters[end]) {
                let mut candidate = end - 1;
                while candidate > pos && !can_break_between(&clusters[candidate - 1], &clusters[candidate]) {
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
            } else if end + 1 <= clusters.len() && is_no_line_start(clusters[end].first_char) && adjusted == pos + 1 {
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
        let line_width: f32 = clusters[pos..vis_end].iter().map(|c| c.width).sum();
        let rel_start = byte_start - para_offset;
        let rel_end = byte_end - para_offset;
        let is_para_end = end >= clusters.len();

        out.push(LaidOutLine {
            text: para[rel_start..rel_end].to_owned(),
            byte_start,
            byte_end,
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

fn pack_lines_into_pages(
    lines: Vec<LaidOutLine>,
    total_bytes: usize,
    config: &LayoutConfig,
) -> DocumentPages {
    if lines.is_empty() {
        return DocumentPages {
            pages: vec![LaidOutPage {
                page_index: 0,
                byte_start: 0,
                byte_end: total_bytes,
                lines: Vec::new(),
            }],
            total_bytes,
        };
    }

    let line_h = config.line_height();
    let para_gap = config.paragraph_spacing.max(0.0);
    let max_h = config.height.max(line_h);

    let mut pages = Vec::new();
    let mut current_lines: Vec<LaidOutLine> = Vec::new();
    let mut y = 0.0_f32;

    for mut line in lines {
        if !current_lines.is_empty() && y + line_h > max_h + 0.01 {
            let page_index = pages.len();
            let byte_start = current_lines.first().map_or(0, |l| l.byte_start);
            let byte_end = current_lines.last().map_or(0, |l| l.byte_end);
            pages.push(LaidOutPage {
                page_index,
                byte_start,
                byte_end,
                lines: std::mem::take(&mut current_lines),
            });
            y = 0.0;
        }
        line.y = y;
        let is_para_end = line.is_paragraph_end;
        current_lines.push(line);
        y += line_h + if is_para_end { para_gap } else { 0.0 };
    }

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
            assert!(
                !line.text.chars().next().is_some_and(is_no_line_start),
                "line started with forbidden closing punct: {:?}",
                line.text
            );
            assert!(
                !line.text.chars().last().is_some_and(is_no_line_end),
                "line ended with forbidden opening punct: {:?}",
                line.text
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
            assert!(!line.text.starts_with('\u{0301}'));
        }
        let first_line = &doc.pages[0].lines[0].text;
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
}
