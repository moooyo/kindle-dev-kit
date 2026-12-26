//! Flat physical-pixel [`DisplayList`] with per-command [`SurfaceClass`]
//! tagging for tile diffing and incremental EPDC rendering.

use std::sync::Arc;

use kindle_imaging::{FitMode, FitOptions, plan_image_fit};
use kindle_text_layout::{LaidOutPage, LayoutConfig};

use crate::arena::{FrameArena, NodeKind};
use crate::icons::IconId;
use crate::types::{
    FontFamily, Gray, GrayImageRef, ImageFit, PressStyle, RectI32, RichTextSpan, SurfaceClass,
    TextStyle,
};

/// Individual clipped paint operation in physical canvas coordinates.
#[derive(Clone, Debug)]
pub enum PaintCmd {
    FillRect {
        rect: RectI32,
        color: Gray,
        radius: u16,
    },
    StrokeRect {
        rect: RectI32,
        color: Gray,
        width: u16,
        radius: u16,
        dashed: bool,
        dash_len: u16,
        dash_gap: u16,
    },
    DrawText {
        rect: RectI32,
        text_start: u32,
        text_len: u32,
        style: TextStyle,
        binary_only: bool,
    },
    DrawIcon {
        rect: RectI32,
        icon: IconId,
        color: Gray,
        active: bool,
        binary_only: bool,
    },
    DrawImage {
        dst: RectI32,
        src_crop: RectI32,
        image: GrayImageRef,
    },
    DrawTextPage {
        rect: RectI32,
        source: Arc<str>,
        page: Arc<LaidOutPage>,
        config: LayoutConfig,
        font: FontFamily,
        color: Gray,
        spans: Arc<[RichTextSpan]>,
    },
    DrawInkStrokes {
        rect: RectI32,
        strokes: Arc<[crate::types::InkStrokeOverlay]>,
        ink_luma: u8,
        paper_luma: u8,
    },
    FillCornerTriangle {
        rect: RectI32,
        color: Gray,
    },
}

/// Paint command bundled with its physical bounding rect, clip rect, and E-ink
/// [`SurfaceClass`].
#[derive(Clone, Debug)]
pub struct TaggedCmd {
    pub cmd: PaintCmd,
    pub bounds: RectI32,
    pub clip: RectI32,
    pub class: SurfaceClass,
}

/// Reusable flat list of physical-pixel paint commands for one frame.
#[derive(Default)]
pub struct DisplayList {
    commands: Vec<TaggedCmd>,
    strings: String,
}

impl DisplayList {
    pub fn new() -> Self {
        Self {
            commands: Vec::with_capacity(256),
            strings: String::with_capacity(1024),
        }
    }

    pub fn clear(&mut self) {
        self.commands.clear();
        self.strings.clear();
    }

    #[inline]
    pub fn push(&mut self, tagged: TaggedCmd) {
        self.commands.push(tagged);
    }

    #[inline]
    pub fn commands(&self) -> &[TaggedCmd] {
        &self.commands
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.commands.len()
    }

    #[inline]
    pub fn text_slice(&self, start: u32, len: u32) -> &str {
        let s = start as usize;
        let e = s.saturating_add(len as usize).min(self.strings.len());
        &self.strings[s..e]
    }

    pub fn intern_str(&mut self, s: &str) -> (u32, u32) {
        let start = self.strings.len() as u32;
        self.strings.push_str(s);
        let len = (self.strings.len() as u32) - start;
        (start, len)
    }

    /// Lower a laid-out [`FrameArena`] into physical-pixel [`TaggedCmd`]s.
    pub fn build_from_arena<A>(
        &mut self,
        arena: &FrameArena<A>,
        scale: u32,
        physical_w: u32,
        physical_h: u32,
        active_press_node: Option<u32>,
    ) {
        self.clear();
        let Some(root) = arena.root else {
            return;
        };
        let scale = scale.max(1);
        let screen = RectI32::new(0, 0, physical_w as i32, physical_h as i32);

        // Determine if the pressed node requests InvertBinary highlight.
        let invert_node = active_press_node.filter(|&node_idx| {
            arena
                .touch_bindings
                .iter()
                .any(|b| b.node.0 == node_idx && b.press_style == PressStyle::InvertBinary)
        });

        emit_node(arena, root, scale, screen, invert_node, false, self);
    }
}

fn emit_node<A>(
    arena: &FrameArena<A>,
    node_idx: u32,
    scale: u32,
    clip: RectI32,
    invert_node: Option<u32>,
    in_binary_invert: bool,
    out: &mut DisplayList,
) {
    let logical_rect = arena.rects.get(node_idx as usize).copied().unwrap_or(RectI32::ZERO);
    let phys_rect = logical_rect.scale(scale);
    let node_clip = clip.intersect(phys_rect);
    if node_clip.is_empty() {
        return;
    }

    let is_invert_root = invert_node == Some(node_idx);
    let binary_invert = in_binary_invert || is_invert_root;

    if is_invert_root && !matches!(arena.nodes[node_idx as usize].kind, NodeKind::Panel(_)) {
        out.push(TaggedCmd {
            cmd: PaintCmd::FillRect {
                rect: phys_rect,
                color: Gray::BLACK,
                radius: 0,
            },
            bounds: phys_rect,
            clip,
            class: SurfaceClass::Binary,
        });
    }

    match &arena.nodes[node_idx as usize].kind {
        NodeKind::VStack
        | NodeKind::HStack
        | NodeKind::ZStack
        | NodeKind::Grid { .. }
        | NodeKind::Scroll { .. } => {
            for child in arena.iter_children(node_idx) {
                emit_node(arena, child, scale, node_clip, invert_node, binary_invert, out);
            }
        }
        NodeKind::Panel(box_style) => {
            let radius = box_style.radius.saturating_mul(scale as u16);
            if binary_invert {
                out.push(TaggedCmd {
                    cmd: PaintCmd::FillRect {
                        rect: phys_rect,
                        color: Gray::BLACK,
                        radius: 0,
                    },
                    bounds: phys_rect,
                    clip,
                    class: SurfaceClass::Binary,
                });
            } else if let Some(bg) = box_style.bg {
                let class = box_style
                    .surface_class
                    .unwrap_or_else(|| bg.surface_class());
                out.push(TaggedCmd {
                    cmd: PaintCmd::FillRect {
                        rect: phys_rect,
                        color: bg,
                        radius,
                    },
                    bounds: phys_rect,
                    clip,
                    class,
                });
            }

            for child in arena.iter_children(node_idx) {
                emit_node(arena, child, scale, node_clip, invert_node, binary_invert, out);
            }

            if !binary_invert
                && let Some(border) = box_style.border
                && box_style.border_width > 0
            {
                let bw = box_style.border_width.saturating_mul(scale as u16);
                let class = box_style
                    .surface_class
                    .unwrap_or_else(|| border.surface_class());
                out.push(TaggedCmd {
                    cmd: PaintCmd::StrokeRect {
                        rect: phys_rect,
                        color: border,
                        width: bw,
                        radius,
                        dashed: box_style.border_dashed,
                        dash_len: box_style.dash_len.saturating_mul(scale as u16).max(2),
                        dash_gap: box_style.dash_gap.saturating_mul(scale as u16).max(2),
                    },
                    bounds: phys_rect,
                    clip,
                    class,
                });
            }
        }
        NodeKind::Text {
            text_start,
            text_len,
            style,
        } => {
            let text = arena.text_slice(*text_start, *text_len);
            if !text.is_empty() {
                let (dst_start, dst_len) = out.intern_str(text);
                let mut draw_style = *style;
                if binary_invert {
                    draw_style.color = Gray::WHITE;
                }
                let class = if binary_invert {
                    SurfaceClass::Binary
                } else {
                    SurfaceClass::UiGray
                };
                out.push(TaggedCmd {
                    cmd: PaintCmd::DrawText {
                        rect: phys_rect,
                        text_start: dst_start,
                        text_len: dst_len,
                        style: draw_style,
                        binary_only: binary_invert,
                    },
                    bounds: phys_rect,
                    clip,
                    class,
                });
            }
        }
        NodeKind::Icon {
            icon,
            color,
            active,
            ..
        } => {
            let draw_color = if binary_invert { Gray::WHITE } else { *color };
            let class = if binary_invert {
                SurfaceClass::Binary
            } else {
                SurfaceClass::UiGray
            };
            out.push(TaggedCmd {
                cmd: PaintCmd::DrawIcon {
                    rect: phys_rect,
                    icon: *icon,
                    color: draw_color,
                    active: *active,
                    binary_only: binary_invert,
                },
                bounds: phys_rect,
                clip,
                class,
            });
        }
        NodeKind::Image { image_idx, fit } => {
            let image = &arena.images[*image_idx as usize];
            if image.is_valid() {
                let fit_mode = match fit {
                    ImageFit::Contain => FitMode::Contain,
                    ImageFit::Cover => FitMode::Cover,
                    ImageFit::Stretch => FitMode::Stretch,
                    ImageFit::Original => FitMode::Original,
                };
                // A `preencoded_spec` image is already stored in raw framebuffer
                // coordinates (e.g. 2480x1860 for a 90°/270°-rotated portrait
                // Scribe panel). Compute layout fit against its upright canvas
                // orientation while keeping `src_crop` in raw image dimensions
                // so `detect_direct_scanout_image` and rotated blits always
                // fill the full viewport instead of letterboxing.
                let (eff_w, eff_h, is_preencoded) = match image.preencoded_spec {
                    Some(spec) => match crate::surface::Rotation::from_degrees(spec.rotation) {
                        crate::surface::Rotation::Deg90 | crate::surface::Rotation::Deg270 => {
                            (image.height, image.width, true)
                        }
                        crate::surface::Rotation::Deg0 | crate::surface::Rotation::Deg180 => {
                            (image.width, image.height, true)
                        }
                    },
                    None => (image.width, image.height, false),
                };
                if let Some(plan) = plan_image_fit(
                    eff_w,
                    eff_h,
                    phys_rect.w as u32,
                    phys_rect.h as u32,
                    fit_mode,
                    FitOptions {
                        allow_upscale: true,
                    },
                ) {
                    let dst = RectI32::new(
                        phys_rect.x + plan.dst_x,
                        phys_rect.y + plan.dst_y,
                        plan.dst_width as i32,
                        plan.dst_height as i32,
                    );
                    let src_crop = if is_preencoded {
                        RectI32::new(0, 0, image.width as i32, image.height as i32)
                    } else {
                        RectI32::new(
                            plan.src_crop.x as i32,
                            plan.src_crop.y as i32,
                            plan.src_crop.width as i32,
                            plan.src_crop.height as i32,
                        )
                    };
                    out.push(TaggedCmd {
                        cmd: PaintCmd::DrawImage {
                            dst,
                            src_crop,
                            image: image.clone(),
                        },
                        bounds: dst.intersect(phys_rect),
                        clip: node_clip,
                        class: image.class,
                    });
                }
            }
        }
        NodeKind::TextPage { payload_idx } => {
            let payload = &arena.text_pages[*payload_idx as usize];
            if let Some(bg) = payload.bg {
                out.push(TaggedCmd {
                    cmd: PaintCmd::FillRect {
                        rect: phys_rect,
                        color: bg,
                        radius: 0,
                    },
                    bounds: phys_rect,
                    clip,
                    class: bg.surface_class(),
                });
            }
            let px = payload.config.font_size * (scale.max(1) as f32);
            let left_opt = if payload.config.punctuation_compression {
                (px * 0.55).ceil() as i32
            } else {
                0
            };
            let right_opt = if payload.config.hanging_punctuation {
                (px * 1.05).ceil() as i32
            } else {
                0
            };
            let text_bounds = RectI32::new(
                phys_rect.x - left_opt,
                phys_rect.y,
                phys_rect.w + left_opt + right_opt,
                phys_rect.h,
            )
            .intersect(clip);
            out.push(TaggedCmd {
                cmd: PaintCmd::DrawTextPage {
                    rect: phys_rect,
                    source: Arc::clone(&payload.source),
                    page: Arc::clone(&payload.page),
                    config: payload.config,
                    font: payload.font,
                    color: payload.color,
                    spans: Arc::clone(&payload.spans),
                },
                bounds: text_bounds,
                clip: text_bounds,
                class: SurfaceClass::UiGray,
            });
            for slot in payload.inline_images.iter() {
                if !slot.image.is_valid() || slot.rect.is_empty() {
                    continue;
                }
                let slot_phys = RectI32::new(
                    phys_rect.x + slot.rect.x.saturating_mul(scale as i32),
                    phys_rect.y + slot.rect.y.saturating_mul(scale as i32),
                    slot.rect.w.saturating_mul(scale as i32),
                    slot.rect.h.saturating_mul(scale as i32),
                );
                let slot_clip = node_clip.intersect(slot_phys);
                if slot_clip.is_empty() {
                    continue;
                }
                let fit_mode = match slot.fit {
                    ImageFit::Contain => FitMode::Contain,
                    ImageFit::Cover => FitMode::Cover,
                    ImageFit::Stretch => FitMode::Stretch,
                    ImageFit::Original => FitMode::Original,
                };
                if let Some(plan) = plan_image_fit(
                    slot.image.width,
                    slot.image.height,
                    slot_phys.w as u32,
                    slot_phys.h as u32,
                    fit_mode,
                    FitOptions {
                        allow_upscale: true,
                    },
                ) {
                    let dst = RectI32::new(
                        slot_phys.x + plan.dst_x,
                        slot_phys.y + plan.dst_y,
                        plan.dst_width as i32,
                        plan.dst_height as i32,
                    );
                    let src_crop = RectI32::new(
                        plan.src_crop.x as i32,
                        plan.src_crop.y as i32,
                        plan.src_crop.width as i32,
                        plan.src_crop.height as i32,
                    );
                    out.push(TaggedCmd {
                        cmd: PaintCmd::DrawImage {
                            dst,
                            src_crop,
                            image: slot.image.clone(),
                        },
                        bounds: dst.intersect(slot_phys),
                        clip: slot_clip,
                        class: slot.image.class,
                    });
                }
            }
            if !payload.ink_strokes.is_empty() {
                out.push(TaggedCmd {
                    cmd: PaintCmd::DrawInkStrokes {
                        rect: phys_rect,
                        strokes: Arc::clone(&payload.ink_strokes),
                        ink_luma: payload.color.luma(),
                        paper_luma: payload.bg.map_or(255, |g| g.luma()),
                    },
                    bounds: phys_rect,
                    clip: node_clip,
                    class: SurfaceClass::UiGray,
                });
            }
        }
        NodeKind::ProgressBar {
            ratio_milli,
            fg,
            bg,
            border,
        } => {
            out.push(TaggedCmd {
                cmd: PaintCmd::FillRect {
                    rect: phys_rect,
                    color: *bg,
                    radius: 0,
                },
                bounds: phys_rect,
                clip,
                class: bg.surface_class(),
            });
            let fill_w = ((i64::from(phys_rect.w) * i64::from(*ratio_milli)) / 1000) as i32;
            if fill_w > 0 {
                let fill_rect = RectI32::new(phys_rect.x, phys_rect.y, fill_w, phys_rect.h);
                out.push(TaggedCmd {
                    cmd: PaintCmd::FillRect {
                        rect: fill_rect,
                        color: *fg,
                        radius: 0,
                    },
                    bounds: fill_rect,
                    clip: node_clip,
                    class: fg.surface_class(),
                });
            }
            if let Some(bcolor) = border {
                out.push(TaggedCmd {
                    cmd: PaintCmd::StrokeRect {
                        rect: phys_rect,
                        color: *bcolor,
                        width: scale as u16,
                        radius: 0,
                        dashed: false,
                        dash_len: 0,
                        dash_gap: 0,
                    },
                    bounds: phys_rect,
                    clip,
                    class: bcolor.surface_class(),
                });
            }
        }
        NodeKind::CornerTriangle { color } => {
            let draw_color = if binary_invert { Gray::WHITE } else { *color };
            out.push(TaggedCmd {
                cmd: PaintCmd::FillCornerTriangle {
                    rect: phys_rect,
                    color: draw_color,
                },
                bounds: phys_rect,
                clip,
                class: SurfaceClass::Binary,
            });
        }
        NodeKind::Spacer => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::{FallbackFont, FontRegistry};
    use crate::layout::compute_layout;
    use crate::theme::ThemeMetrics;
    use crate::types::LayoutStyle;
    use kindle_hw::profile::DeviceProfile;
    use kindle_text_layout::paginate;

    #[test]
    fn text_page_arc_is_shared_zero_copy_into_display_list() {
        let cfg = LayoutConfig::default();
        let source: Arc<str> = Arc::from("Zero-copy LaidOutPage test.");
        let doc = paginate(&source, &cfg, &FallbackFont);
        let shared_page = Arc::new(doc.pages[0].clone());

        let theme = ThemeMetrics::for_profile(DeviceProfile::Paperwhite6, false);
        let fonts = FontRegistry::new_fallback();
        let mut arena: FrameArena<()> = FrameArena::new();
        {
            let mut ui = arena.begin(&theme);
            ui.text_page(
                Arc::clone(&source),
                Arc::clone(&shared_page),
                cfg,
                FontFamily::Serif,
                Gray::BLACK,
                None,
                LayoutStyle::fill(),
            );
        }
        compute_layout(&mut arena, 632, 840, &theme, &fonts);

        let mut dl = DisplayList::new();
        dl.build_from_arena(&arena, 2, 1264, 1680, None);
        let found = dl.commands().iter().find_map(|c| match &c.cmd {
            PaintCmd::DrawTextPage { page, .. } => Some(page),
            _ => None,
        });
        let emitted = found.expect("DrawTextPage command");
        assert!(
            Arc::ptr_eq(&shared_page, emitted),
            "expected DisplayList to share exact Arc<LaidOutPage> without cloning lines"
        );

        // Existing callers passing LaidOutPage by value also continue to compile and work.
        let mut arena_val: FrameArena<()> = FrameArena::new();
        {
            let mut ui = arena_val.begin(&theme);
            ui.text_page(
                Arc::clone(&source),
                doc.pages[0].clone(),
                cfg,
                FontFamily::Sans,
                Gray::BLACK,
                None,
                LayoutStyle::fill(),
            );
        }
        compute_layout(&mut arena_val, 632, 840, &theme, &fonts);
        dl.build_from_arena(&arena_val, 2, 1264, 1680, None);
        assert!(dl
            .commands()
            .iter()
            .any(|c| matches!(c.cmd, PaintCmd::DrawTextPage { .. })));
    }
}
