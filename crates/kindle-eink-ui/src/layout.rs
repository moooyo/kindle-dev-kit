//! 2-pass linear Measure + Arrange layout engine over [`FrameArena<A>`] with
//! reusable zero-allocation [`LayoutScratch`] buffers, clipped [`NodeKind::Scroll`]
//! viewports, modal event-capture barriers, and automatic minimum touch-target
//! expansion (`48px` KPW6 / `56px` KSC).

use crate::arena::{FrameArena, HitBox, NodeId, NodeKind};
use crate::font::FontRegistry;
use crate::theme::ThemeMetrics;
use crate::types::{Align, Justify, PressStyle, RectI32, Size};

/// Reusable scratch buffers eliminating per-node heap `Vec` allocations during
/// [`compute_layout`] Measure and Arrange recursion.
#[derive(Clone, Debug, Default)]
pub struct LayoutScratch {
    child_stack: Vec<u32>,
    size_stack: Vec<(i32, i32)>,
    measured_avail_w: Vec<i32>,
}

impl LayoutScratch {
    pub fn new() -> Self {
        Self {
            child_stack: Vec::with_capacity(128),
            size_stack: Vec::with_capacity(64),
            measured_avail_w: Vec::with_capacity(128),
        }
    }

    pub fn clear(&mut self) {
        self.child_stack.clear();
        self.size_stack.clear();
        self.measured_avail_w.clear();
    }

    #[inline]
    pub fn child_capacity(&self) -> usize {
        self.child_stack.capacity()
    }
}

/// Compute logical bounding boxes for every node in `arena` within
/// `(viewport_w, viewport_h)` and build minimum-target-expanded [`HitBox`]es,
/// reusing the arena's internal [`LayoutScratch`] with zero per-node heap allocations.
pub fn compute_layout<A: Clone>(
    arena: &mut FrameArena<A>,
    viewport_w: i32,
    viewport_h: i32,
    theme: &ThemeMetrics,
    fonts: &FontRegistry,
) {
    let mut scratch = std::mem::take(&mut arena.layout_scratch);
    compute_layout_with_scratch(arena, viewport_w, viewport_h, theme, fonts, &mut scratch);
    arena.layout_scratch = scratch;
}

/// Variant of [`compute_layout`] taking an explicit caller-owned [`LayoutScratch`].
pub fn compute_layout_with_scratch<A: Clone>(
    arena: &mut FrameArena<A>,
    viewport_w: i32,
    viewport_h: i32,
    theme: &ThemeMetrics,
    fonts: &FontRegistry,
    scratch: &mut LayoutScratch,
) {
    let n = arena.nodes.len();
    arena.measured.clear();
    arena.measured.resize(n, (0, 0));
    arena.rects.clear();
    arena.rects.resize(n, RectI32::ZERO);
    arena.clip_rects.clear();
    arena.clip_rects.resize(n, RectI32::ZERO);
    arena.resolved_modal_barriers.clear();
    arena.hit_boxes.clear();
    arena.long_press_hit_boxes.clear();
    scratch.clear();
    scratch.measured_avail_w.resize(n, -1);

    let Some(root) = arena.root else {
        return;
    };

    let vw = viewport_w.max(0);
    let vh = viewport_h.max(0);
    let viewport = RectI32::new(0, 0, vw, vh);
    let _ = measure_node(arena, root, vw, vh, fonts, scratch);
    let root_layout = arena.nodes[root as usize].layout;
    let root_w = match root_layout.width {
        Size::Fixed(w) => (w as i32).min(vw),
        _ => vw,
    };
    let root_h = match root_layout.height {
        Size::Fixed(h) => (h as i32).min(vh),
        _ => vh,
    };
    let root_bounds = RectI32::new(0, 0, root_w, root_h);
    arrange_node(arena, root, root_bounds, viewport, fonts, scratch);

    let min_touch = theme.touch as i32;
    let has_barriers = !arena.modal_barrier_nodes.is_empty();
    let mut next_barrier = 0usize;
    let barrier_count = arena.modal_barrier_nodes.len();

    arena.hit_boxes.reserve(arena.touch_bindings.len());
    for (bi, binding) in arena.touch_bindings.iter().enumerate() {
        while next_barrier < barrier_count && arena.modal_barrier_nodes[next_barrier].1 <= bi {
            let b_node = arena.modal_barrier_nodes[next_barrier].0;
            let b_rect = arena
                .rects
                .get(b_node.0 as usize)
                .copied()
                .unwrap_or(RectI32::ZERO);
            arena
                .resolved_modal_barriers
                .push((b_rect, arena.hit_boxes.len()));
            next_barrier += 1;
        }

        let visual_rect = arena.rect(binding.node);
        let node_clip = arena
            .clip_rects
            .get(binding.node.0 as usize)
            .copied()
            .unwrap_or(viewport);
        let visible_rect = visual_rect.intersect(node_clip);
        if visible_rect.is_empty() {
            continue;
        }

        let clamp_bounds = if node_clip.w >= min_touch && node_clip.h >= min_touch {
            node_clip
        } else {
            viewport
        };
        let touch_rect = visible_rect.expand_to_min_clamped(min_touch, min_touch, clamp_bounds);

        if has_barriers {
            let occluded = arena.modal_barrier_nodes.iter().any(|&(b_node, b_watermark)| {
                if bi >= b_watermark {
                    return false;
                }
                let b_rect = arena
                    .rects
                    .get(b_node.0 as usize)
                    .copied()
                    .unwrap_or(RectI32::ZERO);
                !b_rect.is_empty() && b_rect.intersect(touch_rect) == touch_rect
            });
            if occluded {
                continue;
            }
        }

        arena.hit_boxes.push(HitBox {
            node: binding.node,
            action: binding.action.clone(),
            press_style: binding.press_style,
            visual_rect: visible_rect,
            touch_rect,
        });
    }

    while next_barrier < barrier_count {
        let b_node = arena.modal_barrier_nodes[next_barrier].0;
        let b_rect = arena
            .rects
            .get(b_node.0 as usize)
            .copied()
            .unwrap_or(RectI32::ZERO);
        arena
            .resolved_modal_barriers
            .push((b_rect, arena.hit_boxes.len()));
        next_barrier += 1;
    }

    // Resolve long-press bindings with the same modal-occlusion rules.
    arena
        .long_press_hit_boxes
        .reserve(arena.long_press_bindings.len());
    for (node, action, watermark) in &arena.long_press_bindings {
        let visual_rect = arena.rect(*node);
        let node_clip = arena
            .clip_rects
            .get(node.0 as usize)
            .copied()
            .unwrap_or(viewport);
        let visible_rect = visual_rect.intersect(node_clip);
        if visible_rect.is_empty() {
            continue;
        }
        let clamp_bounds = if node_clip.w >= min_touch && node_clip.h >= min_touch {
            node_clip
        } else {
            viewport
        };
        let touch_rect = visible_rect.expand_to_min_clamped(min_touch, min_touch, clamp_bounds);
        if has_barriers {
            let occluded = arena.modal_barrier_nodes.iter().any(|&(b_node, b_watermark)| {
                if *watermark >= b_watermark {
                    return false;
                }
                let b_rect = arena
                    .rects
                    .get(b_node.0 as usize)
                    .copied()
                    .unwrap_or(RectI32::ZERO);
                !b_rect.is_empty() && b_rect.intersect(touch_rect) == touch_rect
            });
            if occluded {
                continue;
            }
        }
        arena.long_press_hit_boxes.push(HitBox {
            node: *node,
            action: action.clone(),
            press_style: PressStyle::None,
            visual_rect: visible_rect,
            touch_rect,
        });
    }
}

#[inline]
fn push_children<A>(
    arena: &FrameArena<A>,
    node_idx: u32,
    scratch: &mut LayoutScratch,
) -> (usize, usize) {
    let start = scratch.child_stack.len();
    let mut cur = arena.nodes[node_idx as usize].first_child;
    while let Some(c) = cur {
        scratch.child_stack.push(c);
        cur = arena.nodes[c as usize].next_sibling;
    }
    let end = scratch.child_stack.len();
    (start, end)
}

#[inline]
fn resolve_size_constraint(size: Size, intrinsic: i32, avail: i32) -> i32 {
    match size {
        Size::Fit => intrinsic.min(avail).max(0),
        Size::Fixed(v) => (v as i32).max(0),
        Size::Flex(_) => avail.max(0),
        Size::Min(v) => intrinsic.max(v as i32).min(avail).max(v as i32),
        Size::Max(v) => intrinsic.min(v as i32).max(0),
    }
}

#[inline]
fn flex_weight(size: Size) -> u32 {
    match size {
        Size::Flex(w) => (w as u32).max(1),
        _ => 0,
    }
}

fn measure_node<A>(
    arena: &mut FrameArena<A>,
    node_idx: u32,
    avail_w: i32,
    avail_h: i32,
    fonts: &FontRegistry,
    scratch: &mut LayoutScratch,
) -> (i32, i32) {
    let layout = arena.nodes[node_idx as usize].layout;
    let pad_h = layout.padding.horizontal();
    let pad_v = layout.padding.vertical();

    let box_avail_w = match layout.width {
        Size::Fixed(v) => v as i32,
        Size::Max(v) => avail_w.min(v as i32),
        _ => avail_w,
    }
    .max(0);
    let box_avail_h = match layout.height {
        Size::Fixed(v) => v as i32,
        Size::Max(v) => avail_h.min(v as i32),
        _ => avail_h,
    }
    .max(0);

    let inner_w = (box_avail_w - pad_h).max(0);
    let inner_h = (box_avail_h - pad_v).max(0);

    if let Some(slot) = scratch.measured_avail_w.get_mut(node_idx as usize) {
        *slot = box_avail_w;
    }

    let (c_start, c_end) = push_children(arena, node_idx, scratch);
    let child_count = c_end - c_start;

    let (intrinsic_w, intrinsic_h) = match &arena.nodes[node_idx as usize].kind {
        NodeKind::VStack | NodeKind::Panel(_) => {
            let gap = layout.gap as i32;
            let total_gaps = gap * (child_count.saturating_sub(1) as i32);
            let mut max_w = 0i32;
            let mut fixed_h = 0i32;
            let mut flex_total = 0u32;

            // Pass 1: measure all non-Flex (Fixed/Fit/Min/Max) siblings first so
            // preceding Flex siblings never starve Fit footers/headers to 0px.
            for idx in c_start..c_end {
                let c = scratch.child_stack[idx];
                let w = flex_weight(arena.nodes[c as usize].layout.height);
                if w > 0 {
                    flex_total += w;
                } else {
                    let rem_h = (inner_h - fixed_h - total_gaps).max(0);
                    let (cw, ch) = measure_node(arena, c, inner_w, rem_h, fonts, scratch);
                    max_w = max_w.max(cw);
                    fixed_h = fixed_h.saturating_add(ch);
                }
            }

            // Pass 2: distribute remaining height proportionally to Flex siblings.
            let mut flex_left = (inner_h - fixed_h - total_gaps).max(0);
            let mut weight_left = flex_total;
            let mut flex_h = 0i32;
            if flex_total > 0 {
                for idx in c_start..c_end {
                    let c = scratch.child_stack[idx];
                    let w = flex_weight(arena.nodes[c as usize].layout.height);
                    if w > 0 {
                        let share = if weight_left <= w {
                            flex_left
                        } else {
                            ((i64::from(flex_left) * i64::from(w)) / i64::from(weight_left)) as i32
                        };
                        flex_left = (flex_left - share).max(0);
                        weight_left = weight_left.saturating_sub(w);
                        let (cw, ch) = measure_node(arena, c, inner_w, share, fonts, scratch);
                        max_w = max_w.max(cw);
                        flex_h = flex_h.saturating_add(ch);
                    }
                }
            }

            (max_w + pad_h, fixed_h + flex_h + total_gaps + pad_v)
        }
        NodeKind::Scroll { content_height, .. } => {
            let content_height = *content_height;
            let gap = layout.gap as i32;
            let mut max_w = 0i32;
            let mut sum_h = 0i32;
            let unbounded_h = i32::MAX / 4;
            for idx in c_start..c_end {
                if idx > c_start {
                    sum_h += gap;
                }
                let c = scratch.child_stack[idx];
                let (cw, ch) = measure_node(arena, c, inner_w, unbounded_h, fonts, scratch);
                max_w = max_w.max(cw);
                sum_h = sum_h.saturating_add(ch);
            }
            (max_w + pad_h, sum_h.max(content_height) + pad_v)
        }
        NodeKind::HStack => {
            let gap = layout.gap as i32;
            let total_gaps = gap * (child_count.saturating_sub(1) as i32);
            let mut fixed_w = 0i32;
            let mut max_h = 0i32;
            let mut flex_total = 0u32;

            // Pass 1: measure all non-Flex (Fixed/Fit/Min/Max) siblings first so
            // preceding Flex siblings never collapse trailing Fit buttons/labels.
            for idx in c_start..c_end {
                let c = scratch.child_stack[idx];
                let w = flex_weight(arena.nodes[c as usize].layout.width);
                if w > 0 {
                    flex_total += w;
                } else {
                    let rem_w = (inner_w - fixed_w - total_gaps).max(0);
                    let (cw, ch) = measure_node(arena, c, rem_w, inner_h, fonts, scratch);
                    fixed_w = fixed_w.saturating_add(cw);
                    max_h = max_h.max(ch);
                }
            }

            // Pass 2: distribute remaining width proportionally to Flex siblings so
            // wrapping text inside Flex children measures against its actual width.
            let mut flex_left = (inner_w - fixed_w - total_gaps).max(0);
            let mut weight_left = flex_total;
            let mut flex_w = 0i32;
            if flex_total > 0 {
                for idx in c_start..c_end {
                    let c = scratch.child_stack[idx];
                    let w = flex_weight(arena.nodes[c as usize].layout.width);
                    if w > 0 {
                        let share = if weight_left <= w {
                            flex_left
                        } else {
                            ((i64::from(flex_left) * i64::from(w)) / i64::from(weight_left)) as i32
                        };
                        flex_left = (flex_left - share).max(0);
                        weight_left = weight_left.saturating_sub(w);
                        let (cw, ch) = measure_node(arena, c, share, inner_h, fonts, scratch);
                        flex_w = flex_w.saturating_add(cw);
                        max_h = max_h.max(ch);
                    }
                }
            }

            (fixed_w + flex_w + total_gaps + pad_h, max_h + pad_v)
        }
        NodeKind::ZStack => {
            let mut max_w = 0i32;
            let mut max_h = 0i32;
            for idx in c_start..c_end {
                let c = scratch.child_stack[idx];
                let (cw, ch) = measure_node(arena, c, inner_w, inner_h, fonts, scratch);
                max_w = max_w.max(cw);
                max_h = max_h.max(ch);
            }
            (max_w + pad_h, max_h + pad_v)
        }
        NodeKind::Grid {
            cols,
            row_gap,
            col_gap,
        } => {
            let cols = (*cols as usize).max(1);
            let row_gap = *row_gap as i32;
            let col_gap = *col_gap as i32;
            let total_col_gaps = col_gap * (cols.saturating_sub(1) as i32);
            let cell_w = ((inner_w - total_col_gaps).max(0)) / (cols as i32);
            let rows = child_count.div_ceil(cols);
            let mut total_h = 0i32;
            for row in 0..rows {
                if row > 0 {
                    total_h += row_gap;
                }
                let mut row_h = 0i32;
                let row_start = c_start + row * cols;
                let row_end = (row_start + cols).min(c_end);
                for idx in row_start..row_end {
                    let c = scratch.child_stack[idx];
                    let (_, ch) = measure_node(arena, c, cell_w, inner_h, fonts, scratch);
                    row_h = row_h.max(ch);
                }
                total_h += row_h;
            }
            (inner_w + pad_h, total_h + pad_v)
        }
        NodeKind::Text {
            text_start,
            text_len,
            style,
        } => {
            let text_start = *text_start;
            let text_len = *text_len;
            let style = *style;
            let text = arena.text_slice(text_start, text_len);
            let px = style.size_px.max(1) as f32;
            let line_h = style.line_height_px().max(1);
            let raw_w = fonts
                .measure_text_styled(style.font, style.bold, px, text)
                .ceil() as i32;
            if style.max_lines == 1 || inner_w <= 0 || (raw_w <= inner_w && !text.contains('\n')) {
                (raw_w + pad_h, line_h + pad_v)
            } else {
                let lines = count_wrapped_lines(
                    text,
                    style.font,
                    style.bold,
                    px,
                    inner_w as f32,
                    style.max_lines,
                    fonts,
                );
                (raw_w.min(inner_w) + pad_h, line_h * lines + pad_v)
            }
        }
        NodeKind::Icon { size_px, .. } => {
            let s = *size_px as i32;
            (s + pad_h, s + pad_v)
        }
        NodeKind::Image { image_idx, .. } => {
            let img = &arena.images[*image_idx as usize];
            (
                (img.width as i32).min(inner_w.max(1)) + pad_h,
                (img.height as i32).min(inner_h.max(1)) + pad_v,
            )
        }
        NodeKind::TextPage { .. } => (inner_w + pad_h, inner_h + pad_v),
        NodeKind::ProgressBar { .. } => (inner_w + pad_h, 8 + pad_v),
        NodeKind::CornerTriangle { .. } => (pad_h, pad_v),
        NodeKind::Spacer => (pad_h, pad_v),
    };

    scratch.child_stack.truncate(c_start);

    let final_w = resolve_size_constraint(layout.width, intrinsic_w, avail_w);
    let final_h = resolve_size_constraint(layout.height, intrinsic_h, avail_h);
    arena.measured[node_idx as usize] = (final_w, final_h);
    (final_w, final_h)
}

fn count_wrapped_lines(
    text: &str,
    font: crate::types::FontFamily,
    bold: bool,
    px: f32,
    max_width: f32,
    max_lines: u16,
    fonts: &FontRegistry,
) -> i32 {
    if text.is_empty() {
        return 1;
    }
    let limit = if max_lines == 0 {
        i32::MAX
    } else {
        max_lines as i32
    };
    let mut lines = 1i32;
    let mut line_w = 0.0_f32;
    for ch in text.chars() {
        if ch == '\n' {
            lines += 1;
            line_w = 0.0;
            if lines >= limit {
                return limit;
            }
            continue;
        }
        let adv = fonts.advance_styled(font, bold, px, ch);
        if line_w > 0.0 && line_w + adv > max_width {
            lines += 1;
            line_w = adv;
            if lines >= limit {
                return limit;
            }
        } else {
            line_w += adv;
        }
    }
    lines
}

fn arrange_node<A>(
    arena: &mut FrameArena<A>,
    node_idx: u32,
    bounds: RectI32,
    clip: RectI32,
    fonts: &FontRegistry,
    scratch: &mut LayoutScratch,
) {
    let bounds = if matches!(arena.nodes[node_idx as usize].kind, NodeKind::Image { .. }) {
        // Principle P8: align raster image containers to even logical coordinates
        // (4px physical alignment on @2x MTK EPDC).
        RectI32::new(
            bounds.x & !1,
            bounds.y & !1,
            bounds.w & !1,
            bounds.h & !1,
        )
    } else {
        bounds
    };
    arena.rects[node_idx as usize] = bounds;
    arena.clip_rects[node_idx as usize] = clip;
    let layout = arena.nodes[node_idx as usize].layout;
    let content = RectI32::new(
        bounds.x + layout.padding.left as i32,
        bounds.y + layout.padding.top as i32,
        (bounds.w - layout.padding.horizontal()).max(0),
        (bounds.h - layout.padding.vertical()).max(0),
    );
    let (c_start, c_end) = push_children(arena, node_idx, scratch);
    let child_count = c_end - c_start;
    if child_count == 0 {
        scratch.child_stack.truncate(c_start);
        return;
    }

    let child_clip = match arena.nodes[node_idx as usize].kind {
        NodeKind::Scroll { .. } => clip.intersect(bounds),
        _ => clip,
    };

    match arena.nodes[node_idx as usize].kind {
        NodeKind::VStack | NodeKind::Panel(_) => {
            arrange_linear(
                arena,
                c_start,
                c_end,
                content,
                child_clip,
                layout.gap as i32,
                layout.align,
                layout.justify,
                true,
                fonts,
                scratch,
            );
        }
        NodeKind::Scroll { offset_y, .. } => {
            let scroll_content = RectI32::new(
                content.x,
                content.y.saturating_sub(offset_y.max(0)),
                content.w,
                i32::MAX / 4,
            );
            arrange_linear(
                arena,
                c_start,
                c_end,
                scroll_content,
                child_clip,
                layout.gap as i32,
                layout.align,
                Justify::Start,
                true,
                fonts,
                scratch,
            );
        }
        NodeKind::HStack => {
            arrange_linear(
                arena,
                c_start,
                c_end,
                content,
                child_clip,
                layout.gap as i32,
                layout.align,
                layout.justify,
                false,
                fonts,
                scratch,
            );
        }
        NodeKind::ZStack => {
            for idx in c_start..c_end {
                let c = scratch.child_stack[idx];
                let c_layout = arena.nodes[c as usize].layout;
                let (mw, mut mh) = arena.measured[c as usize];
                let w = match c_layout.width {
                    Size::Flex(_) => content.w,
                    Size::Fixed(v) => v as i32,
                    Size::Max(v) => {
                        let cap = content.w.min(v as i32);
                        if layout.align == Align::Stretch {
                            cap
                        } else {
                            mw.min(cap)
                        }
                    }
                    _ => {
                        if layout.align == Align::Stretch {
                            content.w
                        } else {
                            mw.min(content.w)
                        }
                    }
                };
                if scratch
                    .measured_avail_w
                    .get(c as usize)
                    .copied()
                    .is_some_and(|prev| prev != w)
                {
                    let (_, new_mh) = measure_node(arena, c, w, content.h, fonts, scratch);
                    mh = new_mh;
                }
                let h = match c_layout.height {
                    Size::Flex(_) => content.h,
                    Size::Fixed(v) => v as i32,
                    _ => {
                        if layout.align == Align::Stretch {
                            content.h
                        } else {
                            mh.min(content.h)
                        }
                    }
                };
                let cx = match layout.align {
                    Align::Start | Align::Stretch => content.x,
                    Align::Center => content.x + (content.w - w) / 2,
                    Align::End => content.right() - w,
                };
                let cy = match layout.justify {
                    Justify::Start | Justify::SpaceBetween => content.y,
                    Justify::Center => content.y + (content.h - h) / 2,
                    Justify::End => content.bottom() - h,
                };
                arrange_node(arena, c, RectI32::new(cx, cy, w, h), child_clip, fonts, scratch);
            }
        }
        NodeKind::Grid {
            cols,
            row_gap,
            col_gap,
        } => {
            let cols = (cols as usize).max(1);
            let row_gap = row_gap as i32;
            let col_gap = col_gap as i32;
            let total_col_gaps = col_gap * (cols.saturating_sub(1) as i32);
            let cell_w = ((content.w - total_col_gaps).max(0)) / (cols as i32);
            let rows = child_count.div_ceil(cols);
            let mut y = content.y;
            for row in 0..rows {
                let row_start = c_start + row * cols;
                let row_end = (row_start + cols).min(c_end);
                let mut row_h = 0i32;
                for idx in row_start..row_end {
                    let c = scratch.child_stack[idx];
                    if scratch
                        .measured_avail_w
                        .get(c as usize)
                        .copied()
                        .is_some_and(|prev| prev != cell_w)
                    {
                        let _ = measure_node(arena, c, cell_w, content.h, fonts, scratch);
                    }
                    row_h = row_h.max(arena.measured[c as usize].1);
                }
                if row_h == 0 && rows > 0 {
                    row_h = ((content.h - row_gap * (rows.saturating_sub(1) as i32)).max(0))
                        / (rows as i32);
                }
                row_h = (row_h + 1) & !1;
                for (col_idx, idx) in (row_start..row_end).enumerate() {
                    let c = scratch.child_stack[idx];
                    let cx = (content.x + (col_idx as i32) * (cell_w + col_gap)) & !1;
                    arrange_node(
                        arena,
                        c,
                        RectI32::new(cx, y, cell_w, row_h),
                        child_clip,
                        fonts,
                        scratch,
                    );
                }
                y += row_h + row_gap;
            }
        }
        _ => {}
    }

    scratch.child_stack.truncate(c_start);
}

#[allow(clippy::too_many_arguments)]
fn arrange_linear<A>(
    arena: &mut FrameArena<A>,
    c_start: usize,
    c_end: usize,
    content: RectI32,
    clip: RectI32,
    gap: i32,
    align: Align,
    justify: Justify,
    vertical: bool,
    fonts: &FontRegistry,
    scratch: &mut LayoutScratch,
) {
    let count = c_end - c_start;
    let main_avail = if vertical { content.h } else { content.w };
    let cross_avail = if vertical { content.w } else { content.h };
    let total_gaps = gap * (count.saturating_sub(1) as i32);

    let mut fixed_sum = 0i32;
    let mut flex_total = 0u32;
    for idx in c_start..c_end {
        let c = scratch.child_stack[idx];
        let cl = arena.nodes[c as usize].layout;
        let main_size = if vertical { cl.height } else { cl.width };
        let w = flex_weight(main_size);
        if w > 0 {
            flex_total += w;
        } else {
            if vertical {
                // Re-measure non-Flex children whenever their settled cross width
                // differs from the width used during the initial measure pass so
                // multi-line wrapping Text never clips or leaves orphan whitespace.
                let child_avail_w = match cl.width {
                    Size::Fixed(v) => v as i32,
                    Size::Max(v) => cross_avail.min(v as i32),
                    _ => cross_avail,
                };
                if scratch
                    .measured_avail_w
                    .get(c as usize)
                    .copied()
                    .is_some_and(|prev| prev != child_avail_w)
                {
                    let rem_h = (main_avail - fixed_sum - total_gaps).max(0);
                    let _ = measure_node(arena, c, child_avail_w, rem_h, fonts, scratch);
                }
            } else {
                let rem_w = (main_avail - fixed_sum - total_gaps).max(0);
                let expected_w = match cl.width {
                    Size::Fixed(v) => v as i32,
                    Size::Max(v) => rem_w.min(v as i32),
                    _ => rem_w,
                };
                if scratch
                    .measured_avail_w
                    .get(c as usize)
                    .copied()
                    .is_some_and(|prev| prev != expected_w)
                {
                    let _ = measure_node(arena, c, expected_w, cross_avail, fonts, scratch);
                }
            }
            let (mw, mh) = arena.measured[c as usize];
            fixed_sum += if vertical { mh } else { mw };
        }
    }

    let remaining = (main_avail - fixed_sum - total_gaps).max(0);
    let s_start = scratch.size_stack.len();
    let mut used_main = total_gaps;
    let mut flex_left = remaining;
    let mut weight_left = flex_total;

    for idx in c_start..c_end {
        let c = scratch.child_stack[idx];
        let cl = arena.nodes[c as usize].layout;
        let (mut mw, mut mh) = arena.measured[c as usize];
        let main_spec = if vertical { cl.height } else { cl.width };
        let cross_spec = if vertical { cl.width } else { cl.height };

        let main_len = if let Size::Flex(w) = main_spec {
            let w = (w as u32).max(1);
            let share = if weight_left <= w {
                flex_left
            } else {
                ((i64::from(flex_left) * i64::from(w)) / i64::from(weight_left)) as i32
            };
            flex_left = (flex_left - share).max(0);
            weight_left = weight_left.saturating_sub(w);
            share
        } else if vertical {
            mh
        } else {
            mw
        };

        // Once horizontal main_len settles (especially for Flex children), re-measure
        // wrapping Text / subtrees against their actual allocated width so their
        // cross height neither clips nor leaves orphan whitespace.
        if !vertical
            && scratch
                .measured_avail_w
                .get(c as usize)
                .copied()
                .is_some_and(|prev| prev != main_len)
            && (flex_weight(cl.width) > 0 || main_len < mw)
        {
            let (new_mw, new_mh) = measure_node(arena, c, main_len, cross_avail, fonts, scratch);
            mw = new_mw;
            mh = new_mh;
        }

        let cross_len = match cross_spec {
            Size::Flex(_) => cross_avail,
            Size::Fixed(v) => v as i32,
            Size::Max(v) => {
                let cap = cross_avail.min(v as i32);
                if align == Align::Stretch {
                    cap
                } else if vertical {
                    mw.min(cap)
                } else {
                    mh.min(cap)
                }
            }
            Size::Min(v) => {
                let floor = v as i32;
                if align == Align::Stretch {
                    cross_avail.max(floor)
                } else if vertical {
                    mw.max(floor).min(cross_avail).max(floor)
                } else {
                    mh.max(floor).min(cross_avail).max(floor)
                }
            }
            Size::Fit => {
                if align == Align::Stretch {
                    cross_avail
                } else if vertical {
                    mw.min(cross_avail)
                } else {
                    mh.min(cross_avail)
                }
            }
        };

        used_main += main_len;
        scratch.size_stack.push((main_len, cross_len));
    }

    let extra_space = (main_avail - used_main).max(0);
    let (mut cursor, step_extra) = match justify {
        Justify::Start => (0, 0),
        Justify::Center => (extra_space / 2, 0),
        Justify::End => (extra_space, 0),
        Justify::SpaceBetween => {
            if count > 1 {
                (0, extra_space / ((count - 1) as i32))
            } else {
                (0, 0)
            }
        }
    };

    for i in 0..count {
        let c = scratch.child_stack[c_start + i];
        let (main_len, cross_len) = scratch.size_stack[s_start + i];
        let cross_offset = match align {
            Align::Start | Align::Stretch => 0,
            Align::Center => (cross_avail - cross_len) / 2,
            Align::End => cross_avail - cross_len,
        };
        let rect = if vertical {
            RectI32::new(
                content.x + cross_offset,
                content.y + cursor,
                cross_len,
                main_len,
            )
        } else {
            RectI32::new(
                content.x + cursor,
                content.y + cross_offset,
                main_len,
                cross_len,
            )
        };
        arrange_node(arena, c, rect, clip, fonts, scratch);
        cursor += main_len + gap + step_extra;
        if justify == Justify::SpaceBetween && i == 0 && count > 1 {
            let rem = extra_space - step_extra * ((count - 1) as i32);
            cursor += rem;
        }
    }

    scratch.size_stack.truncate(s_start);
}

/// Find the topmost hit box (last painted) containing logical point `(x, y)`,
/// stopping at any active modal event-capture barrier covering `(x, y)`.
pub fn hit_test<A>(arena: &FrameArena<A>, x: i32, y: i32) -> Option<(usize, &HitBox<A>)> {
    let min_idx = arena
        .resolved_modal_barriers
        .iter()
        .filter(|(rect, _)| rect.contains(x, y))
        .map(|&(_, hb_start)| hb_start)
        .max()
        .unwrap_or(0);

    arena.hit_boxes[min_idx.min(arena.hit_boxes.len())..]
        .iter()
        .enumerate()
        .rev()
        .find(|(_, hb)| hb.touch_rect.contains(x, y))
        .map(|(rel_idx, hb)| (min_idx + rel_idx, hb))
}

/// Find the topmost long-press hit box containing logical point `(x, y)`.
pub fn hit_test_long_press<A>(arena: &FrameArena<A>, x: i32, y: i32) -> Option<(usize, &HitBox<A>)> {
    arena
        .long_press_hit_boxes
        .iter()
        .enumerate()
        .rev()
        .find(|(_, hb)| hb.touch_rect.contains(x, y))
}

/// Return `true` iff logical point `(x, y)` lies within an active modal
/// event-capture barrier (preventing background gesture/swipe fallthrough).
#[inline]
pub fn is_blocked_by_modal<A>(arena: &FrameArena<A>, x: i32, y: i32) -> bool {
    arena
        .resolved_modal_barriers
        .iter()
        .any(|(rect, _)| rect.contains(x, y))
}

/// Look up the [`NodeId`] associated with a hit-box index.
#[inline]
pub fn hit_node_id<A>(arena: &FrameArena<A>, hit_idx: usize) -> Option<NodeId> {
    arena.hit_boxes.get(hit_idx).map(|h| h.node)
}

#[cfg(test)]
mod tests {
    use kindle_hw::profile::DeviceProfile;

    use super::*;
    use crate::types::{Edges, LayoutStyle, PressStyle, TextStyle};

    #[test]
    fn dual_device_layout_enforces_ksc_and_kpw6_touch_targets() {
        let fonts = FontRegistry::new_fallback();
        for (profile, expected_w, expected_h, min_touch) in [
            (DeviceProfile::Scribe, 930, 1240, 56),
            (DeviceProfile::Paperwhite6, 636, 848, 48),
        ] {
            let theme = ThemeMetrics::for_profile(profile, false);
            let mut arena: FrameArena<u32> = FrameArena::new();
            let mut small_btn = NodeId(0);
            {
                let mut ui = arena.begin(&theme);
                ui.vstack(
                    LayoutStyle::fill().with_padding(Edges::all(theme.margin)),
                    |ui| {
                        small_btn = ui.text("Tap", TextStyle::new(theme.meta_size, theme.palette.ink));
                        ui.on_touch(small_btn, 42, PressStyle::InvertBinary);
                        ui.spacer(Size::Fixed(1), Size::Flex(1));
                    },
                );
            }
            compute_layout(
                &mut arena,
                theme.logical_width as i32,
                theme.logical_height as i32,
                &theme,
                &fonts,
            );
            let root_rect = arena.rect(arena.root().unwrap());
            assert_eq!((root_rect.w, root_rect.h), (expected_w, expected_h));
            assert_eq!(arena.hit_boxes.len(), 1);
            let hb = &arena.hit_boxes[0];
            assert!(hb.touch_rect.w >= min_touch, "touch width {} < {}", hb.touch_rect.w, min_touch);
            assert!(hb.touch_rect.h >= min_touch, "touch height {} < {}", hb.touch_rect.h, min_touch);
            assert_eq!(hb.action, 42);
        }
    }

    #[test]
    fn flex_distribution_and_grid_layout_fill_viewport() {
        let theme = ThemeMetrics::for_profile(DeviceProfile::Scribe, false);
        let fonts = FontRegistry::new_fallback();
        let mut arena: FrameArena<()> = FrameArena::new();
        let mut header = NodeId(0);
        let mut body = NodeId(0);
        let mut footer = NodeId(0);
        {
            let mut ui = arena.begin(&theme);
            ui.vstack(LayoutStyle::fill(), |ui| {
                header = ui.spacer(Size::Flex(1), Size::Fixed(theme.header_height));
                body = ui.grid(3, LayoutStyle::fill().with_gap(12), |ui| {
                    for _ in 0..6 {
                        ui.spacer(Size::Flex(1), Size::Fixed(200));
                    }
                });
                footer = ui.spacer(Size::Flex(1), Size::Fixed(theme.toolbar_height));
            });
        }
        compute_layout(&mut arena, 930, 1240, &theme, &fonts);
        assert_eq!(arena.rect(header), RectI32::new(0, 0, 930, 72));
        assert_eq!(arena.rect(body), RectI32::new(0, 72, 930, 1240 - 72 - 74));
        assert_eq!(arena.rect(footer), RectI32::new(0, 1240 - 74, 930, 74));
    }

    #[test]
    fn scroll_view_offsets_children_clips_offscreen_hitboxes_and_reuses_scratch() {
        let theme = ThemeMetrics::for_profile(DeviceProfile::Scribe, false);
        let fonts = FontRegistry::new_fallback();
        let mut arena: FrameArena<usize> = FrameArena::new();

        for frame in 0..2 {
            let mut ui = arena.begin(&theme);
            ui.scroll_view(200, 1000, LayoutStyle::fixed(400, 200), |ui| {
                for idx in 0..10 {
                    let row = ui.spacer(Size::Flex(1), Size::Fixed(100));
                    ui.on_touch(row, idx, PressStyle::InvertBinary);
                }
            });
            drop(ui);
            compute_layout(&mut arena, 930, 1240, &theme, &fonts);
            // Rows 0 and 1 (y=-200..-100, -100..0) and rows 4..9 (y>=200) are outside [0..200).
            // Only rows 2 and 3 are visible inside the scroll viewport!
            let visible_actions: Vec<usize> = arena.hit_boxes.iter().map(|h| h.action).collect();
            assert_eq!(visible_actions, vec![2, 3], "frame {frame}");
        }
        assert!(arena.layout_scratch.child_capacity() >= 10);
    }

    #[test]
    fn modal_barrier_blocks_background_hit_testing_and_preserves_modal_buttons() {
        let theme = ThemeMetrics::for_profile(DeviceProfile::Scribe, false);
        let fonts = FontRegistry::new_fallback();
        let mut arena: FrameArena<&'static str> = FrameArena::new();
        {
            let mut ui = arena.begin(&theme);
            ui.zstack(LayoutStyle::fill(), |ui| {
                // Background button at (0, 0, 300, 100).
                let bg_btn = ui.spacer(Size::Fixed(300), Size::Fixed(100));
                ui.on_touch(bg_btn, "background", PressStyle::InvertBinary);

                // Full-screen modal barrier with an interior confirm button.
                ui.modal_barrier(
                    LayoutStyle::fill()
                        .with_align(Align::Center)
                        .with_justify(Justify::Center),
                    crate::types::BoxStyle::default(),
                    None,
                    |ui| {
                        let ok_btn = ui.spacer(Size::Fixed(200), Size::Fixed(80));
                        ui.on_touch(ok_btn, "modal_ok", PressStyle::InvertBinary);
                    },
                );
            });
        }
        compute_layout(&mut arena, 930, 1240, &theme, &fonts);

        // Background button coordinates are blocked by the modal barrier!
        assert!(hit_test(&arena, 50, 50).is_none());
        assert!(is_blocked_by_modal(&arena, 50, 50));

        // Modal button centered at (465, 620) receives hits cleanly.
        let (_, hb) = hit_test(&arena, 465, 620).expect("modal button hit");
        assert_eq!(hb.action, "modal_ok");
    }

    #[test]
    fn vstack_flex_and_fit_footer_preserves_full_footer_height() {
        let theme = ThemeMetrics::for_profile(DeviceProfile::Scribe, false);
        let fonts = FontRegistry::new_fallback();
        let text_style = TextStyle::new(20, theme.palette.ink);
        let expected_line_h = text_style.line_height_px();
        let footer_pad = 14u16;
        let expected_footer_h = expected_line_h + (footer_pad as i32) * 2;

        let mut arena: FrameArena<()> = FrameArena::new();
        let mut body = NodeId(0);
        let mut footer = NodeId(0);
        {
            let mut ui = arena.begin(&theme);
            ui.vstack(LayoutStyle::fill().with_gap(10), |ui| {
                body = ui.spacer(Size::Flex(1), Size::Flex(1));
                footer = ui.panel(
                    LayoutStyle::fill_width().with_padding(Edges::all(footer_pad)),
                    crate::types::BoxStyle::default(),
                    |ui| {
                        ui.text("Page 12 / 120", text_style);
                    },
                );
            });
        }
        compute_layout(&mut arena, 930, 1240, &theme, &fonts);

        let body_rect = arena.rect(body);
        let footer_rect = arena.rect(footer);
        assert_eq!(
            footer_rect.h, expected_footer_h,
            "Fit footer following Flex(1) sibling must preserve its full height"
        );
        assert_eq!(body_rect.h, 1240 - 10 - expected_footer_h);
        assert_eq!(footer_rect.y, body_rect.bottom() + 10);
        assert_eq!(footer_rect.bottom(), 1240);
    }

    #[test]
    fn hstack_flex_and_fit_button_preserves_full_button_width() {
        let theme = ThemeMetrics::for_profile(DeviceProfile::Paperwhite6, false);
        let fonts = FontRegistry::new_fallback();
        let label = "Confirm";
        let text_style = TextStyle::new(18, theme.palette.ink);
        let label_w = fonts
            .measure_text_styled(text_style.font, text_style.bold, 18.0, label)
            .ceil() as i32;
        let pad_x = 16u16;
        let expected_btn_w = label_w + (pad_x as i32) * 2;

        let mut arena: FrameArena<()> = FrameArena::new();
        let mut flex_field = NodeId(0);
        let mut fit_button = NodeId(0);
        {
            let mut ui = arena.begin(&theme);
            ui.hstack(
                LayoutStyle::fixed(600, 64)
                    .with_gap(12)
                    .with_align(Align::Center),
                |ui| {
                    flex_field = ui.spacer(Size::Flex(1), Size::Fixed(48));
                    fit_button = ui.panel(
                        LayoutStyle::default().with_padding(Edges::vh(10, pad_x)),
                        crate::types::BoxStyle::default(),
                        |ui| {
                            ui.text(label, text_style);
                        },
                    );
                },
            );
        }
        compute_layout(&mut arena, 632, 840, &theme, &fonts);

        let field_rect = arena.rect(flex_field);
        let btn_rect = arena.rect(fit_button);
        assert_eq!(
            btn_rect.w, expected_btn_w,
            "Fit button following Flex(1) sibling in HStack must preserve its full width"
        );
        assert_eq!(field_rect.w, 600 - 12 - expected_btn_w);
        assert_eq!(btn_rect.x, field_rect.right() + 12);
        assert_eq!(btn_rect.right(), 600);
    }

    #[test]
    fn wrapping_text_remeasures_against_post_flex_allocated_width() {
        let theme = ThemeMetrics::for_profile(DeviceProfile::Scribe, false);
        let fonts = FontRegistry::new_fallback();
        let paragraph = "Kindle E-ink layout engine wraps multi-line text cleanly after flex allocation";
        let style = TextStyle::new(20, theme.palette.ink).with_max_lines(0);
        let line_h = style.line_height_px();

        // HStack(600) -> [VStack(Flex(1)) { wrapping Text, sibling }, Fixed(360)]
        // Flex column receives exactly 600 - 360 = 240px width.
        let expected_lines_240 = count_wrapped_lines(
            paragraph,
            style.font,
            style.bold,
            20.0,
            240.0,
            0,
            &fonts,
        );
        assert!(
            expected_lines_240 >= 3,
            "test paragraph should wrap to >=3 lines at 240px, got {expected_lines_240}"
        );

        let mut arena: FrameArena<()> = FrameArena::new();
        let mut text_node = NodeId(0);
        let mut after_node = NodeId(0);
        {
            let mut ui = arena.begin(&theme);
            ui.hstack(LayoutStyle::fixed(600, 500), |ui| {
                ui.vstack(LayoutStyle::fill(), |ui| {
                    text_node = ui.text_with_layout(
                        paragraph,
                        style,
                        LayoutStyle::fill_width(),
                    );
                    after_node = ui.spacer(Size::Flex(1), Size::Fixed(40));
                });
                ui.spacer(Size::Fixed(360), Size::Fixed(500));
            });
        }
        compute_layout(&mut arena, 930, 1240, &theme, &fonts);

        let text_rect = arena.rect(text_node);
        let after_rect = arena.rect(after_node);
        assert_eq!(text_rect.w, 240);
        assert_eq!(
            text_rect.h,
            expected_lines_240 * line_h,
            "wrapping text height must match exact wrapped line count at settled 240px width"
        );
        assert_eq!(
            after_rect.y,
            text_rect.bottom(),
            "following sibling must sit flush below wrapped text with no clip or orphan gap"
        );
    }
}
