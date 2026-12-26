//! Unified reader rendering intermediate (`PageScene`), reflowable normalized
//! EMR ink strokes, and shared `ImageLightboxState` backed by
//! `kindle_comic_kit::ZoomPanState` + `kindle_imaging`.

use std::sync::Arc;

use kindle_comic_kit::ZoomPanState;
use kindle_eink_ui::stylus::StylusTool;
use kindle_eink_ui::types::{
    FontFamily, Gray, GrayImageRef, InlineImageSlot, RectI32, RichTextSpan, SurfaceClass,
    TextSpanStyle,
};
use kindle_imaging::{SpatialDither, apply_spatial_dither, resize_gray_triangle_q15};
use kindle_text_layout::{LaidOutPage, LayoutConfig};

/// Normalized EMR ink coordinate in `[0..=65535]` mapping `[0.0..=1.0]` across
/// an anchored paragraph or page bounding box so annotations reflow across font
/// size, margin, and KSC/KPW6 layout changes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct NormalizedInkPoint {
    pub x_norm: u16,
    pub y_norm: u16,
    pub pressure: u16,
}

impl NormalizedInkPoint {
    /// Convert a logical page point `(x, y)` inside `bounds` into normalized
    /// `u16` `[0..=65535]` coordinates.
    pub fn from_rect_coords(x: f32, y: f32, pressure: u16, bounds: RectI32) -> Self {
        let w = (bounds.w.max(1)) as f32;
        let h = (bounds.h.max(1)) as f32;
        let nx = ((x - bounds.x as f32) / w).clamp(0.0, 1.0);
        let ny = ((y - bounds.y as f32) / h).clamp(0.0, 1.0);
        Self {
            x_norm: (nx * 65_535.0).round() as u16,
            y_norm: (ny * 65_535.0).round() as u16,
            pressure,
        }
    }

    /// Project this normalized point back into logical coordinates inside `bounds`.
    pub fn to_rect_coords(self, bounds: RectI32) -> (f32, f32) {
        let x = bounds.x as f32 + (f32::from(self.x_norm) / 65_535.0) * (bounds.w.max(1) as f32);
        let y = bounds.y as f32 + (f32::from(self.y_norm) / 65_535.0) * (bounds.h.max(1) as f32);
        (x, y)
    }
}

/// A single reflowable EMR stylus stroke stored in normalized `[0..=65535]` space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReflowableInkStroke {
    pub tool: StylusTool,
    /// Stroke width in tenths of a logical pixel (e.g. `25` = `2.5px`).
    pub width_tenths_px: u16,
    pub points: Vec<NormalizedInkPoint>,
}

impl ReflowableInkStroke {
    /// Construct a reflowable stroke by normalizing page-space points against `bounds`.
    pub fn from_page_points(
        tool: StylusTool,
        width_px: f32,
        points: &[(f32, f32, u16)],
        bounds: RectI32,
    ) -> Self {
        let width_tenths_px = (width_px.clamp(0.5, 40.0) * 10.0).round() as u16;
        let norm_points = points
            .iter()
            .map(|&(x, y, pressure)| NormalizedInkPoint::from_rect_coords(x, y, pressure, bounds))
            .collect();
        Self {
            tool,
            width_tenths_px,
            points: norm_points,
        }
    }

    /// Project every normalized point back into logical coordinates inside `bounds`.
    pub fn project_to_rect(&self, bounds: RectI32) -> Vec<(f32, f32, u16)> {
        self.points
            .iter()
            .map(|pt| {
                let (x, y) = pt.to_rect_coords(bounds);
                (x, y, pt.pressure)
            })
            .collect()
    }
}

/// Shaped text page scene carrying `Arc<LaidOutPage>`, zero-copy source string,
/// rich-text spans, inline book illustrations, and optional reflowable EMR ink.
#[derive(Clone, Debug)]
pub struct CompositePageScene {
    pub page: Arc<LaidOutPage>,
    pub source: Arc<str>,
    pub layout_config: LayoutConfig,
    pub font: FontFamily,
    pub spans: Arc<[RichTextSpan]>,
    pub inline_images: Arc<[InlineImageSlot]>,
    pub ink_strokes: Vec<ReflowableInkStroke>,
}

impl CompositePageScene {
    pub fn new(
        page: Arc<LaidOutPage>,
        source: Arc<str>,
        layout_config: LayoutConfig,
        font: FontFamily,
    ) -> Self {
        Self {
            page,
            source,
            layout_config,
            font,
            spans: Arc::from([]),
            inline_images: Arc::from([]),
            ink_strokes: Vec::new(),
        }
    }

    pub fn with_spans(mut self, spans: impl Into<Arc<[RichTextSpan]>>) -> Self {
        self.spans = spans.into();
        self
    }

    pub fn with_inline_images(mut self, inline_images: impl Into<Arc<[InlineImageSlot]>>) -> Self {
        self.inline_images = inline_images.into();
        self
    }

    pub fn with_ink_strokes(mut self, ink_strokes: Vec<ReflowableInkStroke>) -> Self {
        self.ink_strokes = ink_strokes;
        self
    }

    /// Return a cloned scene with inverted search-hit [`RichTextSpan`]s overlaid
    /// on every case-insensitive occurrence of `keyword` inside this page's
    /// visible byte range (`S-*-R16-Hit`, zero reflow).
    pub fn with_search_highlight(
        &self,
        keyword: &str,
        highlight_bg: Gray,
        highlight_fg: Gray,
    ) -> Self {
        let kw = keyword.trim();
        if kw.is_empty() || self.page.lines.is_empty() {
            return self.clone();
        }
        let page_start = self
            .page
            .lines
            .first()
            .map_or(0, |l| l.byte_start)
            .min(self.source.len());
        let page_end = self
            .page
            .lines
            .last()
            .map_or(0, |l| l.byte_end)
            .min(self.source.len());
        if page_start >= page_end {
            return self.clone();
        }
        let slice = &self.source[page_start..page_end];
        let mut extra = Vec::new();
        let style = TextSpanStyle {
            highlight_bg: Some(highlight_bg),
            fg_override: Some(highlight_fg),
            ..TextSpanStyle::default()
        };

        // Fast exact UTF-8 search (handles CJK & case-sensitive ASCII directly),
        // with ASCII case-insensitive fallback when keyword contains ASCII letters.
        if kw.bytes().any(|b| b.is_ascii_alphabetic()) {
            let kw_lc: Vec<char> = kw.chars().map(|c| c.to_ascii_lowercase()).collect();
            let char_offsets: Vec<(usize, char)> = slice
                .char_indices()
                .map(|(i, c)| (i, c.to_ascii_lowercase()))
                .collect();
            let mut idx = 0;
            while idx + kw_lc.len() <= char_offsets.len() {
                if (0..kw_lc.len()).all(|j| char_offsets[idx + j].1 == kw_lc[j]) {
                    let s = page_start + char_offsets[idx].0;
                    let e = if idx + kw_lc.len() < char_offsets.len() {
                        page_start + char_offsets[idx + kw_lc.len()].0
                    } else {
                        page_end
                    };
                    extra.push(RichTextSpan::new(s, e, style));
                    idx += kw_lc.len();
                } else {
                    idx += 1;
                }
            }
        } else {
            let mut pos = 0;
            while let Some(found) = slice[pos..].find(kw) {
                let s = page_start + pos + found;
                let e = s + kw.len();
                extra.push(RichTextSpan::new(s, e, style));
                pos += found + kw.len();
            }
        }

        if extra.is_empty() {
            return self.clone();
        }
        let mut merged = Vec::with_capacity(self.spans.len() + extra.len());
        merged.extend_from_slice(&self.spans);
        merged.extend(extra);
        let mut out = self.clone();
        out.spans = Arc::from(merged);
        out
    }

    /// Hit-test a logical page coordinate `(x, y)` against [`Self::inline_images`].
    pub fn hit_inline_image(&self, x: i32, y: i32) -> Option<usize> {
        self.inline_images.iter().position(|slot| {
            x >= slot.rect.x
                && x < slot.rect.x + slot.rect.w
                && y >= slot.rect.y
                && y < slot.rect.y + slot.rect.h
        })
    }

    /// Hit-test a logical tap `(x, y)` against [`Self::spans`] rendered on this
    /// page (e.g. tapping a `dashed_underline` WeRead community thought sentence
    /// during immersive reading to open its detail modal).
    ///
    /// `content_origin_x` / `content_origin_y` are the logical top-left margins
    /// where `page.lines` begin. When `only_dashed_underline` is `true`, only
    /// spans with `style.dashed_underline == true` are considered.
    pub fn hit_rich_span(
        &self,
        x: i32,
        y: i32,
        content_origin_x: i32,
        content_origin_y: i32,
        only_dashed_underline: bool,
    ) -> Option<(usize, &RichTextSpan)> {
        if self.spans.is_empty() || self.page.lines.is_empty() {
            return None;
        }
        let local_x = (x - content_origin_x) as f32;
        let local_y = (y - content_origin_y) as f32;
        if local_x < 0.0 || local_y < 0.0 {
            return None;
        }
        let line_h = (self.layout_config.font_size * self.layout_config.line_height_multiplier)
            .max(self.layout_config.font_size);

        let hit_line = self.page.lines.iter().find(|line| {
            local_y >= line.y - 2.0
                && local_y <= line.y + line_h + 2.0
                && local_x >= line.indent - 4.0
                && local_x <= line.indent + line.width + line.hanging_width + 4.0
        })?;

        let line_bytes = hit_line.byte_end.saturating_sub(hit_line.byte_start);
        if line_bytes == 0 || hit_line.width <= 0.0 {
            return None;
        }
        let frac = ((local_x - hit_line.indent) / hit_line.width).clamp(0.0, 1.0);
        let approx_byte =
            hit_line.byte_start + ((line_bytes as f32) * frac).round() as usize;

        self.spans.iter().enumerate().find(|(_, span)| {
            if only_dashed_underline && !span.style.dashed_underline {
                return false;
            }
            let overlaps_line =
                span.byte_start < hit_line.byte_end && span.byte_end > hit_line.byte_start;
            overlaps_line && approx_byte >= span.byte_start && approx_byte <= span.byte_end
        })
    }
}

/// Unified rendering intermediate shared across all Kindle text and comic apps.
#[derive(Clone, Debug)]
pub enum PageScene {
    /// Zero-overhead direct scanout path for full-bleed comic/manga pages.
    FullBleedRaster(GrayImageRef),
    /// Shaped text page with rich spans, inline illustrations, and reflowable EMR ink.
    Composite(CompositePageScene),
}

impl PageScene {
    #[inline]
    pub const fn is_full_bleed_raster(&self) -> bool {
        matches!(self, Self::FullBleedRaster(_))
    }

    #[inline]
    pub const fn is_composite(&self) -> bool {
        matches!(self, Self::Composite(_))
    }

    /// Return the underlying [`GrayImageRef`] for a comic raster page, or an
    /// inline illustration slot by index on a composite book page.
    pub fn image_for_lightbox(&self, inline_index: Option<usize>) -> Option<GrayImageRef> {
        match self {
            Self::FullBleedRaster(img) => Some(img.clone()),
            Self::Composite(comp) => {
                let idx = inline_index.unwrap_or(0);
                comp.inline_images.get(idx).map(|slot| slot.image.clone())
            }
        }
    }
}

/// Unified image lightbox wrapping [`kindle_comic_kit::ZoomPanState`] so tapping
/// any inline book illustration OR zooming a full-bleed comic page executes the
/// exact same zoom/pan/rerasterize pipeline.
#[derive(Clone, Debug)]
pub struct ImageLightboxState {
    pub image: GrayImageRef,
    pub caption: Option<String>,
    pub zoom_pan: ZoomPanState,
    pub dither: SpatialDither,
    pub view_generation: u64,
}

impl ImageLightboxState {
    pub fn open(image: GrayImageRef, caption: Option<String>) -> Self {
        let generation = image.generation.wrapping_add(1);
        Self {
            image,
            caption,
            zoom_pan: ZoomPanState::default(),
            dither: SpatialDither::BlueNoise,
            view_generation: generation,
        }
    }

    pub fn with_dither(mut self, dither: SpatialDither) -> Self {
        self.dither = dither;
        self
    }

    #[inline]
    pub fn is_zoomed(&self) -> bool {
        self.zoom_pan.is_zoomed()
    }

    pub fn set_zoom(&mut self, zoom: f32) {
        self.zoom_pan.set_zoom(zoom, self.image.width, self.image.height);
        self.view_generation = self.view_generation.wrapping_add(1);
    }

    pub fn step_zoom(&mut self, delta: f32) {
        self.zoom_pan.step_zoom(delta, self.image.width, self.image.height);
        self.view_generation = self.view_generation.wrapping_add(1);
    }

    pub fn reset_zoom(&mut self) {
        self.zoom_pan.reset();
        self.view_generation = self.view_generation.wrapping_add(1);
    }

    pub fn pan_by(&mut self, dx_src: f32, dy_src: f32) {
        self.zoom_pan
            .pan_by(dx_src, dy_src, self.image.width, self.image.height);
        self.view_generation = self.view_generation.wrapping_add(1);
    }

    pub fn jump_to_quadrant(&mut self, qx: u8, qy: u8) {
        self.zoom_pan
            .jump_to_quadrant(qx, qy, self.image.width, self.image.height);
        self.view_generation = self.view_generation.wrapping_add(1);
    }

    /// Produce a display-ready [`GrayImageRef`] for `(target_w, target_h)`.
    ///
    /// At `1.0x` zoom this returns the original [`GrayImageRef`] with zero pixel
    /// copying. When zoomed (`> 1.0x`), it crops `zoom_pan.visible_source_rect`,
    /// resizes cleanly with Q15 Triangle filtering, and applies [`Self::dither`].
    pub fn render_image(&self, target_w: u32, target_h: u32) -> GrayImageRef {
        if !self.is_zoomed() || !self.image.is_valid() || target_w == 0 || target_h == 0 {
            return self.image.clone();
        }
        let crop = self
            .zoom_pan
            .visible_source_rect(self.image.width, self.image.height);
        let sw = u64::from(crop.width.max(1));
        let sh = u64::from(crop.height.max(1));
        let tw = u64::from(target_w);
        let th = u64::from(target_h);
        let (out_w, out_h) = if sw * th >= sh * tw {
            let h = ((sh * tw + sw / 2) / sw).clamp(1, th) as u32;
            (target_w, h)
        } else {
            let w = ((sw * th + sh / 2) / sh).clamp(1, tw) as u32;
            (w, target_h)
        };
        let Ok(mut pixels) = resize_gray_triangle_q15(
            &self.image.pixels,
            self.image.width,
            self.image.height,
            crop,
            out_w,
            out_h,
        ) else {
            return self.image.clone();
        };
        let _ = apply_spatial_dither(&mut pixels, out_w as usize, out_h as usize, self.dither);
        GrayImageRef::from_vec(
            pixels,
            out_w,
            out_h,
            self.view_generation,
            SurfaceClass::PhotoRaw,
        )
    }
}
