//! Reusable flat frame arena (`FrameArena<A>`) and ergonomic scoped builder
//! (`Ui<'a, A>`) with automatic minimum touch-target tracking.

use std::sync::Arc;

use kindle_text_layout::{LaidOutPage, LayoutConfig};

use crate::icons::IconId;
use crate::layout::LayoutScratch;
use crate::theme::ThemeMetrics;
use crate::types::{
    BoxStyle, FontFamily, Gray, GrayImageRef, ImageFit, InlineImageSlot, LayoutStyle, PressStyle,
    RectI32, RichTextSpan, Size, TextStyle,
};

/// Opaque index of a node inside [`FrameArena`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct NodeId(pub u32);

/// Payload for a pre-paginated [`kindle_text_layout::LaidOutPage`] node,
/// optionally carrying rich-text spans and inline illustration slots.
#[derive(Clone, Debug)]
pub struct TextPagePayload {
    pub source: Arc<str>,
    pub page: Arc<LaidOutPage>,
    pub config: LayoutConfig,
    pub font: FontFamily,
    pub color: Gray,
    pub bg: Option<Gray>,
    pub spans: Arc<[RichTextSpan]>,
    pub inline_images: Arc<[InlineImageSlot]>,
    pub ink_strokes: Arc<[crate::types::InkStrokeOverlay]>,
}

/// Interactive touch target computed after the layout arrange pass.
#[derive(Clone, Debug)]
pub struct HitBox<A> {
    pub node: NodeId,
    pub action: A,
    pub press_style: PressStyle,
    /// Visual bounding box in logical pixels.
    pub visual_rect: RectI32,
    /// Minimum-size-expanded touch bounding box in logical pixels (`>= 48px`
    /// on KPW6, `>= 56px` on KSC).
    pub touch_rect: RectI32,
}

#[derive(Clone, Debug)]
pub(crate) enum NodeKind {
    VStack,
    HStack,
    ZStack,
    Grid {
        cols: u16,
        row_gap: u16,
        col_gap: u16,
    },
    Scroll {
        offset_y: i32,
        content_height: i32,
    },
    Panel(BoxStyle),
    Text {
        text_start: u32,
        text_len: u32,
        style: TextStyle,
    },
    Icon {
        icon: IconId,
        size_px: u16,
        color: Gray,
        active: bool,
    },
    Image {
        image_idx: u32,
        fit: ImageFit,
    },
    TextPage {
        payload_idx: u32,
    },
    ProgressBar {
        ratio_milli: u16,
        fg: Gray,
        bg: Gray,
        border: Option<Gray>,
    },
    /// Solid bottom-right right-triangle marker (C7 comic downloaded episode
    /// corner indicator, `18 / 14` logical px legs).
    CornerTriangle {
        color: Gray,
    },
    Spacer,
}

#[derive(Clone, Debug)]
pub(crate) struct Node {
    pub kind: NodeKind,
    pub layout: LayoutStyle,
    pub first_child: Option<u32>,
    pub last_child: Option<u32>,
    pub next_sibling: Option<u32>,
    pub child_count: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct TouchBinding<A> {
    pub node: NodeId,
    pub action: A,
    pub press_style: PressStyle,
}

/// Reusable per-frame UI tree arena. Clearing between frames retains backing
/// `Vec`/`String` capacities to avoid per-frame allocator churn on Kindle.
pub struct FrameArena<A> {
    pub(crate) nodes: Vec<Node>,
    pub(crate) root: Option<u32>,
    pub(crate) strings: String,
    pub(crate) images: Vec<GrayImageRef>,
    pub(crate) text_pages: Vec<TextPagePayload>,
    pub(crate) touch_bindings: Vec<TouchBinding<A>>,
    pub(crate) long_press_bindings: Vec<(NodeId, A, usize)>,
    pub(crate) modal_barrier_nodes: Vec<(NodeId, usize)>,
    pub(crate) resolved_modal_barriers: Vec<(RectI32, usize)>,
    pub(crate) measured: Vec<(i32, i32)>,
    pub(crate) rects: Vec<RectI32>,
    pub(crate) clip_rects: Vec<RectI32>,
    pub(crate) layout_scratch: LayoutScratch,
    pub hit_boxes: Vec<HitBox<A>>,
    pub long_press_hit_boxes: Vec<HitBox<A>>,
}

impl<A> Default for FrameArena<A> {
    fn default() -> Self {
        Self::new()
    }
}

impl<A> FrameArena<A> {
    pub fn new() -> Self {
        Self {
            nodes: Vec::with_capacity(128),
            root: None,
            strings: String::with_capacity(1024),
            images: Vec::with_capacity(16),
            text_pages: Vec::with_capacity(2),
            touch_bindings: Vec::with_capacity(32),
            long_press_bindings: Vec::with_capacity(16),
            modal_barrier_nodes: Vec::with_capacity(4),
            resolved_modal_barriers: Vec::with_capacity(4),
            measured: Vec::with_capacity(128),
            rects: Vec::with_capacity(128),
            clip_rects: Vec::with_capacity(128),
            layout_scratch: LayoutScratch::new(),
            hit_boxes: Vec::with_capacity(32),
            long_press_hit_boxes: Vec::with_capacity(16),
        }
    }

    /// Reset arena contents for a fresh frame while preserving capacities.
    pub fn clear(&mut self) {
        self.nodes.clear();
        self.root = None;
        self.strings.clear();
        self.images.clear();
        self.text_pages.clear();
        self.touch_bindings.clear();
        self.long_press_bindings.clear();
        self.modal_barrier_nodes.clear();
        self.resolved_modal_barriers.clear();
        self.measured.clear();
        self.rects.clear();
        self.clip_rects.clear();
        self.layout_scratch.clear();
        self.hit_boxes.clear();
        self.long_press_hit_boxes.clear();
    }

    #[inline]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    #[inline]
    pub fn root(&self) -> Option<NodeId> {
        self.root.map(NodeId)
    }

    #[inline]
    pub fn rect(&self, id: NodeId) -> RectI32 {
        self.rects.get(id.0 as usize).copied().unwrap_or(RectI32::ZERO)
    }

    #[inline]
    pub fn child_count(&self, id: NodeId) -> u32 {
        self.nodes.get(id.0 as usize).map_or(0, |n| n.child_count)
    }

    #[inline]
    pub fn text_slice(&self, start: u32, len: u32) -> &str {
        let s = start as usize;
        let e = s.saturating_add(len as usize).min(self.strings.len());
        &self.strings[s..e]
    }

    #[inline]
    pub fn hit_boxes(&self) -> &[HitBox<A>] {
        &self.hit_boxes
    }

    /// Create a scoped [`Ui`] builder targeting this arena.
    pub fn begin<'a>(&'a mut self, theme: &'a ThemeMetrics) -> Ui<'a, A> {
        self.clear();
        Ui {
            arena: self,
            theme,
            parent_stack: Vec::with_capacity(16),
        }
    }

    pub(crate) fn push_node(&mut self, parent: Option<u32>, kind: NodeKind, layout: LayoutStyle) -> NodeId {
        let idx = self.nodes.len() as u32;
        self.nodes.push(Node {
            kind,
            layout,
            first_child: None,
            last_child: None,
            next_sibling: None,
            child_count: 0,
        });
        if let Some(p) = parent {
            let p_idx = p as usize;
            if let Some(last) = self.nodes[p_idx].last_child {
                self.nodes[last as usize].next_sibling = Some(idx);
            } else {
                self.nodes[p_idx].first_child = Some(idx);
            }
            self.nodes[p_idx].last_child = Some(idx);
            self.nodes[p_idx].child_count += 1;
        } else if self.root.is_none() {
            self.root = Some(idx);
        }
        NodeId(idx)
    }

    pub(crate) fn intern_str(&mut self, s: &str) -> (u32, u32) {
        let start = self.strings.len() as u32;
        self.strings.push_str(s);
        let len = (self.strings.len() as u32) - start;
        (start, len)
    }

    pub(crate) fn iter_children(&self, parent_idx: u32) -> ChildIter<'_, A> {
        ChildIter {
            arena: self,
            next: self.nodes[parent_idx as usize].first_child,
        }
    }
}

pub(crate) struct ChildIter<'a, A> {
    arena: &'a FrameArena<A>,
    next: Option<u32>,
}

impl<A> Iterator for ChildIter<'_, A> {
    type Item = u32;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let cur = self.next?;
        self.next = self.arena.nodes[cur as usize].next_sibling;
        Some(cur)
    }
}

/// Scoped immediate-mode builder populating a [`FrameArena<A>`].
pub struct Ui<'a, A> {
    arena: &'a mut FrameArena<A>,
    theme: &'a ThemeMetrics,
    parent_stack: Vec<u32>,
}

impl<'a, A> Ui<'a, A> {
    #[inline]
    pub fn theme(&self) -> &'a ThemeMetrics {
        self.theme
    }

    #[inline]
    fn current_parent(&self) -> Option<u32> {
        self.parent_stack.last().copied()
    }

    fn container(
        &mut self,
        kind: NodeKind,
        style: LayoutStyle,
        build: impl FnOnce(&mut Ui<'_, A>),
    ) -> NodeId {
        let id = self.arena.push_node(self.current_parent(), kind, style);
        self.parent_stack.push(id.0);
        build(self);
        self.parent_stack.pop();
        id
    }

    pub fn vstack(&mut self, style: LayoutStyle, build: impl FnOnce(&mut Ui<'_, A>)) -> NodeId {
        self.container(NodeKind::VStack, style, build)
    }

    pub fn hstack(&mut self, style: LayoutStyle, build: impl FnOnce(&mut Ui<'_, A>)) -> NodeId {
        self.container(NodeKind::HStack, style, build)
    }

    pub fn zstack(&mut self, style: LayoutStyle, build: impl FnOnce(&mut Ui<'_, A>)) -> NodeId {
        self.container(NodeKind::ZStack, style, build)
    }

    pub fn grid(
        &mut self,
        cols: u16,
        style: LayoutStyle,
        build: impl FnOnce(&mut Ui<'_, A>),
    ) -> NodeId {
        let cols = cols.max(1);
        self.container(
            NodeKind::Grid {
                cols,
                row_gap: style.gap,
                col_gap: style.gap,
            },
            style,
            build,
        )
    }

    pub fn grid_with_gaps(
        &mut self,
        cols: u16,
        row_gap: u16,
        col_gap: u16,
        style: LayoutStyle,
        build: impl FnOnce(&mut Ui<'_, A>),
    ) -> NodeId {
        let cols = cols.max(1);
        self.container(
            NodeKind::Grid {
                cols,
                row_gap,
                col_gap,
            },
            style,
            build,
        )
    }

    pub fn panel(
        &mut self,
        layout: LayoutStyle,
        box_style: BoxStyle,
        build: impl FnOnce(&mut Ui<'_, A>),
    ) -> NodeId {
        self.container(NodeKind::Panel(box_style), layout, build)
    }

    /// Clipped vertical scroll viewport shifting children upward by `offset_y`.
    pub fn scroll_view(
        &mut self,
        offset_y: i32,
        content_height: i32,
        style: LayoutStyle,
        build: impl FnOnce(&mut Ui<'_, A>),
    ) -> NodeId {
        self.container(
            NodeKind::Scroll {
                offset_y: offset_y.max(0),
                content_height: content_height.max(0),
            },
            style,
            build,
        )
    }

    /// Modal event-capture barrier container: hit-testing and gesture dispatch
    /// stop at this layer so taps and swipes never leak to background widgets
    /// painted beneath it. Optionally dispatches `on_dismiss` when tapping the
    /// backdrop outside child controls.
    pub fn modal_barrier(
        &mut self,
        layout: LayoutStyle,
        box_style: BoxStyle,
        on_dismiss: Option<A>,
        build: impl FnOnce(&mut Ui<'_, A>),
    ) -> NodeId {
        let watermark = self.arena.touch_bindings.len();
        let id = self
            .arena
            .push_node(self.current_parent(), NodeKind::Panel(box_style), layout);
        self.arena.modal_barrier_nodes.push((id, watermark));
        if let Some(action) = on_dismiss {
            self.on_touch(id, action, PressStyle::None);
        }
        self.parent_stack.push(id.0);
        build(self);
        self.parent_stack.pop();
        id
    }

    pub fn text(&mut self, content: &str, style: TextStyle) -> NodeId {
        self.text_with_layout(content, style, LayoutStyle::default())
    }

    pub fn text_with_layout(
        &mut self,
        content: &str,
        style: TextStyle,
        layout: LayoutStyle,
    ) -> NodeId {
        let (text_start, text_len) = self.arena.intern_str(content);
        self.arena.push_node(
            self.current_parent(),
            NodeKind::Text {
                text_start,
                text_len,
                style,
            },
            layout,
        )
    }

    pub fn icon(&mut self, icon: IconId, size_px: u16, color: Gray, active: bool) -> NodeId {
        let size = size_px.max(8);
        self.arena.push_node(
            self.current_parent(),
            NodeKind::Icon {
                icon,
                size_px: size,
                color,
                active,
            },
            LayoutStyle::fixed(size, size),
        )
    }

    pub fn image(&mut self, image: GrayImageRef, fit: ImageFit, layout: LayoutStyle) -> NodeId {
        let image_idx = self.arena.images.len() as u32;
        self.arena.images.push(image);
        self.arena.push_node(
            self.current_parent(),
            NodeKind::Image { image_idx, fit },
            layout,
        )
    }

    pub fn text_page(
        &mut self,
        source: Arc<str>,
        page: impl Into<Arc<LaidOutPage>>,
        config: LayoutConfig,
        font: FontFamily,
        color: Gray,
        bg: Option<Gray>,
        layout: LayoutStyle,
    ) -> NodeId {
        self.rich_text_page(
            source,
            page,
            config,
            font,
            color,
            bg,
            Arc::from([]),
            Arc::from([]),
            layout,
        )
    }

    /// Pre-paginated text page with rich-text span decorations (bold, underline,
    /// dashed underline, highlight band) and inline image slots.
    #[allow(clippy::too_many_arguments)]
    pub fn rich_text_page(
        &mut self,
        source: Arc<str>,
        page: impl Into<Arc<LaidOutPage>>,
        config: LayoutConfig,
        font: FontFamily,
        color: Gray,
        bg: Option<Gray>,
        spans: Arc<[RichTextSpan]>,
        inline_images: Arc<[InlineImageSlot]>,
        layout: LayoutStyle,
    ) -> NodeId {
        self.rich_text_page_with_ink(
            source,
            page,
            config,
            font,
            color,
            bg,
            spans,
            inline_images,
            Arc::from([]),
            layout,
        )
    }

    /// Pre-paginated text page with rich-text spans, inline image slots, and
    /// reflowable EMR ink strokes composited per dirty tile.
    #[allow(clippy::too_many_arguments)]
    pub fn rich_text_page_with_ink(
        &mut self,
        source: Arc<str>,
        page: impl Into<Arc<LaidOutPage>>,
        config: LayoutConfig,
        font: FontFamily,
        color: Gray,
        bg: Option<Gray>,
        spans: Arc<[RichTextSpan]>,
        inline_images: Arc<[InlineImageSlot]>,
        ink_strokes: Arc<[crate::types::InkStrokeOverlay]>,
        layout: LayoutStyle,
    ) -> NodeId {
        let payload_idx = self.arena.text_pages.len() as u32;
        self.arena.text_pages.push(TextPagePayload {
            source,
            page: page.into(),
            config,
            font,
            color,
            bg,
            spans,
            inline_images,
            ink_strokes,
        });
        self.arena.push_node(
            self.current_parent(),
            NodeKind::TextPage { payload_idx },
            layout,
        )
    }

    pub fn progress_bar(
        &mut self,
        ratio: f32,
        layout: LayoutStyle,
        fg: Gray,
        bg: Gray,
        border: Option<Gray>,
    ) -> NodeId {
        let clamped = if ratio.is_finite() {
            ratio.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let ratio_milli = (clamped * 1000.0).round() as u16;
        self.arena.push_node(
            self.current_parent(),
            NodeKind::ProgressBar {
                ratio_milli,
                fg,
                bg,
                border,
            },
            layout,
        )
    }

    pub fn corner_triangle(&mut self, side_px: u16, color: Gray) -> NodeId {
        self.arena.push_node(
            self.current_parent(),
            NodeKind::CornerTriangle { color },
            LayoutStyle::fixed(side_px, side_px),
        )
    }

    pub fn spacer(&mut self, width: Size, height: Size) -> NodeId {
        self.arena.push_node(
            self.current_parent(),
            NodeKind::Spacer,
            LayoutStyle {
                width,
                height,
                ..LayoutStyle::default()
            },
        )
    }

    /// Attach a touch action and press highlight style to `node`.
    /// During layout, the resulting [`HitBox`] is automatically expanded to at
    /// least `theme.touch x theme.touch` (`48px` KPW6 / `56px` KSC).
    pub fn on_touch(&mut self, node: NodeId, action: A, press_style: PressStyle) {
        self.arena.touch_bindings.push(TouchBinding {
            node,
            action,
            press_style,
        });
    }

    /// Attach a long-press action to `node` (e.g. long-pressing a shelf cover
    /// card to open book/comic detail while tap opens the reader directly).
    pub fn on_long_press(&mut self, node: NodeId, action: A) {
        let watermark = self.arena.touch_bindings.len();
        self.arena
            .long_press_bindings
            .push((node, action, watermark));
    }
}
