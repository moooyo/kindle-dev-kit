//! Reusable flat frame arena (`FrameArena<A>`) and ergonomic scoped builder
//! (`Ui<'a, A>`) with automatic minimum touch-target tracking.

use std::sync::Arc;

use kindle_text_layout::{LaidOutPage, LayoutConfig};

use crate::icons::IconId;
use crate::theme::ThemeMetrics;
use crate::types::{
    BoxStyle, FontFamily, Gray, GrayImageRef, ImageFit, LayoutStyle, PressStyle, RectI32, Size,
    TextStyle,
};

/// Opaque index of a node inside [`FrameArena`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct NodeId(pub u32);

/// Payload for a pre-paginated [`kindle_text_layout::LaidOutPage`] node.
#[derive(Clone, Debug)]
pub struct TextPagePayload {
    pub source: Arc<str>,
    pub page: LaidOutPage,
    pub config: LayoutConfig,
    pub font: FontFamily,
    pub color: Gray,
    pub bg: Option<Gray>,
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
    pub(crate) measured: Vec<(i32, i32)>,
    pub(crate) rects: Vec<RectI32>,
    pub hit_boxes: Vec<HitBox<A>>,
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
            measured: Vec::with_capacity(128),
            rects: Vec::with_capacity(128),
            hit_boxes: Vec::with_capacity(32),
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
        self.measured.clear();
        self.rects.clear();
        self.hit_boxes.clear();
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
        page: LaidOutPage,
        config: LayoutConfig,
        font: FontFamily,
        color: Gray,
        bg: Option<Gray>,
        layout: LayoutStyle,
    ) -> NodeId {
        let payload_idx = self.arena.text_pages.len() as u32;
        self.arena.text_pages.push(TextPagePayload {
            source,
            page,
            config,
            font,
            color,
            bg,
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

    /// Build a child subtree using an independent action type `B` and splice
    /// it directly under the current parent node, mapping every touch binding
    /// from `B` into `A`.
    ///
    /// This allows a host shell (such as a multi-app Kindle hub) to embed
    /// standalone [`crate::EinkApp`] views without duplicating layout,
    /// rendering, tile-diffing, or font atlas state.
    pub fn embed_mapped<B, F, M>(&mut self, build: F, mut map: M) -> Option<NodeId>
    where
        F: FnOnce(&mut Ui<'_, B>),
        M: FnMut(B) -> A,
    {
        let mut sub_arena = FrameArena::<B>::new();
        {
            let mut sub_ui = sub_arena.begin(self.theme);
            build(&mut sub_ui);
        }
        let sub_root = sub_arena.root?;

        let node_base = self.arena.nodes.len() as u32;
        let str_base = self.arena.strings.len() as u32;
        let img_base = self.arena.images.len() as u32;
        let tp_base = self.arena.text_pages.len() as u32;

        self.arena.strings.push_str(&sub_arena.strings);
        self.arena.images.extend(sub_arena.images);
        self.arena.text_pages.extend(sub_arena.text_pages);
        self.arena.nodes.reserve(sub_arena.nodes.len());

        for mut node in sub_arena.nodes {
            node.first_child = node.first_child.map(|i| i + node_base);
            node.last_child = node.last_child.map(|i| i + node_base);
            node.next_sibling = node.next_sibling.map(|i| i + node_base);
            match &mut node.kind {
                NodeKind::Text { text_start, .. } => {
                    *text_start += str_base;
                }
                NodeKind::Image { image_idx, .. } => {
                    *image_idx += img_base;
                }
                NodeKind::TextPage { payload_idx } => {
                    *payload_idx += tp_base;
                }
                _ => {}
            }
            self.arena.nodes.push(node);
        }

        let mapped_root = node_base + sub_root;
        if let Some(p) = self.current_parent() {
            let p_idx = p as usize;
            if let Some(last) = self.arena.nodes[p_idx].last_child {
                self.arena.nodes[last as usize].next_sibling = Some(mapped_root);
            } else {
                self.arena.nodes[p_idx].first_child = Some(mapped_root);
            }
            self.arena.nodes[p_idx].last_child = Some(mapped_root);
            self.arena.nodes[p_idx].child_count += 1;
        } else if self.arena.root.is_none() {
            self.arena.root = Some(mapped_root);
        }

        self.arena.touch_bindings.reserve(sub_arena.touch_bindings.len());
        for tb in sub_arena.touch_bindings {
            self.arena.touch_bindings.push(TouchBinding {
                node: NodeId(tb.node.0 + node_base),
                action: map(tb.action),
                press_style: tb.press_style,
            });
        }

        Some(NodeId(mapped_root))
    }
}

#[cfg(test)]
mod tests {
    use kindle_hw::profile::DeviceProfile;

    use crate::headless::HeadlessBackend;
    use crate::runtime::{AppContext, EinkApp, EinkRuntime};
    use crate::theme::ThemeMetrics;
    use crate::types::{
        BoxStyle, Gray, GrayImageRef, ImageFit, LayoutStyle, PressStyle, RefreshIntent, Size,
        SurfaceClass, TextStyle,
    };

    use super::Ui;

    #[derive(Clone, Debug, Eq, PartialEq)]
    enum ChildAct {
        Inc,
        ExitChild,
    }

    #[derive(Clone, Debug, Eq, PartialEq)]
    enum ParentAct {
        HeaderTap,
        Child(ChildAct),
    }

    struct ChildApp {
        clicks: u32,
        img: GrayImageRef,
    }

    impl EinkApp for ChildApp {
        type Action = ChildAct;

        fn update(&mut self, action: ChildAct, ctx: &mut AppContext<ChildAct>) {
            match action {
                ChildAct::Inc => {
                    self.clicks += 1;
                    ctx.request_refresh(RefreshIntent::UiNormal);
                }
                ChildAct::ExitChild => {
                    ctx.quit();
                }
            }
        }

        fn view(&self, ui: &mut Ui<'_, ChildAct>) {
            ui.vstack(LayoutStyle::fill(), |ui| {
                let btn = ui.panel(
                    LayoutStyle {
                        width: Size::Flex(1),
                        height: Size::Fixed(64),
                        ..LayoutStyle::default()
                    },
                    BoxStyle::bordered(Some(Gray::WHITE), Gray::BLACK, 1),
                    |ui| {
                        ui.text(
                            &format!("Child clicks: {}", self.clicks),
                            TextStyle::new(24, Gray::BLACK),
                        );
                    },
                );
                ui.on_touch(btn, ChildAct::Inc, PressStyle::InvertBinary);
                ui.image(
                    self.img.clone(),
                    ImageFit::Contain,
                    LayoutStyle::fixed(32, 32),
                );
            });
        }
    }

    struct HostApp {
        header_taps: u32,
        child_exited: bool,
        child: ChildApp,
    }

    impl EinkApp for HostApp {
        type Action = ParentAct;

        fn update(&mut self, action: ParentAct, ctx: &mut AppContext<ParentAct>) {
            match action {
                ParentAct::HeaderTap => self.header_taps += 1,
                ParentAct::Child(ca) => {
                    let mut child_ctx = AppContext::new(*ctx.theme());
                    self.child.update(ca, &mut child_ctx);
                    if ctx.forward_from(child_ctx, ParentAct::Child) {
                        self.child_exited = true;
                    }
                }
            }
        }

        fn view(&self, ui: &mut Ui<'_, ParentAct>) {
            ui.vstack(LayoutStyle::fill(), |ui| {
                let hdr = ui.panel(
                    LayoutStyle {
                        width: Size::Flex(1),
                        height: Size::Fixed(56),
                        ..LayoutStyle::default()
                    },
                    BoxStyle::solid(Gray::BLACK),
                    |ui| {
                        ui.text("Host Bar", TextStyle::new(20, Gray::WHITE));
                    },
                );
                ui.on_touch(hdr, ParentAct::HeaderTap, PressStyle::InvertBinary);
                ui.vstack(LayoutStyle::fill(), |ui| {
                    ui.embed_mapped(|sub_ui| self.child.view(sub_ui), ParentAct::Child);
                });
            });
        }
    }

    #[test]
    fn embed_mapped_composes_child_view_and_forwards_context() {
        let backend = HeadlessBackend::new_ksc();
        let theme = ThemeMetrics::for_profile(DeviceProfile::Scribe, false);
        let img = GrayImageRef::from_vec(vec![128u8; 64], 8, 8, 1, SurfaceClass::UiGray);
        let host = HostApp {
            header_taps: 0,
            child_exited: false,
            child: ChildApp { clicks: 0, img },
        };
        let mut rt = EinkRuntime::new(host, backend, theme);
        rt.render_frame(RefreshIntent::CleanFlash)
            .expect("initial render");
        assert!(rt.arena().hit_boxes().len() >= 2);
        // Tap header bar at (100, 20)
        let _ = rt.tap(100, 20).expect("header tap");
        assert_eq!(rt.app().header_taps, 1);
        assert_eq!(rt.app().child.clicks, 0);
        // Tap embedded child button below header bar at (100, 80)
        let _ = rt.tap(100, 80).expect("child tap");
        assert_eq!(rt.app().child.clicks, 1);
        // Child quit should be intercepted via forward_from without quitting host
        rt.dispatch(ParentAct::Child(ChildAct::ExitChild))
            .expect("dispatch child quit");
        assert!(rt.app().child_exited);
        assert!(!rt.should_quit());
    }
}
