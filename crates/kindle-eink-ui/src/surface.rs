//! Physical E-ink framebuffer surface supporting 0/90/180/270-degree rotation,
//! `Y8`/`Y8INV` polarity encoding, clipped drawing primitives, alpha glyph
//! blitting, zero-copy pre-encoded [`GrayImageRef`] scanout, and
//! [`kindle_text_layout::LaidOutPage`] rendering.

use kindle_hw::epdc::{encode_native_gray, encode_native_gray_span};
use kindle_hw::refresh::PhysicalRect;
use kindle_imaging::{SourceRect, blend_gray8_pixel, resize_gray_triangle_q15};
use kindle_text_layout::typography::{PositionedGlyph, position_line_glyphs_with};
use kindle_text_layout::{GlyphMeasurer, LaidOutPage, LayoutConfig};

use crate::display_list::{DisplayList, PaintCmd};
use crate::font::{FontRegistry, GlyphBitmap};
use crate::icons::draw_icon;
use crate::types::{
    FontFamily, Gray, GrayImageRef, RectI32, RichTextSpan, TextAlign, TextSpanStyle, TextStyle,
};

/// Quarter-turn physical framebuffer rotation (clockwise from app canvas to
/// raw framebuffer scanout).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum Rotation {
    #[default]
    Deg0 = 0,
    Deg90 = 1,
    Deg180 = 2,
    Deg270 = 3,
}

impl Rotation {
    pub const fn from_degrees(degrees: u32) -> Self {
        match (degrees % 360) / 90 {
            1 => Self::Deg90,
            2 => Self::Deg180,
            3 => Self::Deg270,
            _ => Self::Deg0,
        }
    }

    pub const fn from_fb_rotate(rotate: u32) -> Self {
        match rotate % 4 {
            1 => Self::Deg90,
            2 => Self::Deg180,
            3 => Self::Deg270,
            _ => Self::Deg0,
        }
    }

    pub const fn degrees(self) -> u32 {
        match self {
            Self::Deg0 => 0,
            Self::Deg90 => 90,
            Self::Deg180 => 180,
            Self::Deg270 => 270,
        }
    }
}

/// Immutable geometry descriptor of a [`PhysicalSurface`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurfaceGeometry {
    pub fb_width: u32,
    pub fb_height: u32,
    pub stride: usize,
    pub rotation: Rotation,
    pub inverted_gray8: bool,
    pub scale_factor: u32,
}

impl SurfaceGeometry {
    /// Upright canvas dimensions in physical pixels before hardware rotation.
    #[inline]
    pub const fn canvas_size(self) -> (u32, u32) {
        match self.rotation {
            Rotation::Deg0 | Rotation::Deg180 => (self.fb_width, self.fb_height),
            Rotation::Deg90 | Rotation::Deg270 => (self.fb_height, self.fb_width),
        }
    }

    /// Logical UI dimensions (`canvas_size / scale_factor`).
    #[inline]
    pub const fn logical_size(self) -> (u32, u32) {
        let (cw, ch) = self.canvas_size();
        let s = if self.scale_factor == 0 {
            1
        } else {
            self.scale_factor
        };
        (cw / s, ch / s)
    }
}

/// Borrowed mutable 8-bit grayscale framebuffer surface with rotation and
/// `Y8`/`Y8INV` polarity abstraction.
pub struct PhysicalSurface<'a> {
    buf: &'a mut [u8],
    fb_width: u32,
    fb_height: u32,
    stride: usize,
    rotation: Rotation,
    inverted_gray8: bool,
}

impl<'a> PhysicalSurface<'a> {
    pub fn new(
        buf: &'a mut [u8],
        fb_width: u32,
        fb_height: u32,
        stride: usize,
        rotation: Rotation,
        inverted_gray8: bool,
    ) -> Self {
        debug_assert!(stride >= fb_width as usize);
        debug_assert!(buf.len() >= stride * (fb_height as usize));
        Self {
            buf,
            fb_width,
            fb_height,
            stride,
            rotation,
            inverted_gray8,
        }
    }

    #[inline]
    pub const fn fb_width(&self) -> u32 {
        self.fb_width
    }

    #[inline]
    pub const fn fb_height(&self) -> u32 {
        self.fb_height
    }

    #[inline]
    pub const fn stride(&self) -> usize {
        self.stride
    }

    #[inline]
    pub const fn rotation(&self) -> Rotation {
        self.rotation
    }

    #[inline]
    pub const fn inverted_gray8(&self) -> bool {
        self.inverted_gray8
    }

    /// App-oriented physical canvas width (accounting for `rotation`).
    #[inline]
    pub const fn width(&self) -> u32 {
        match self.rotation {
            Rotation::Deg0 | Rotation::Deg180 => self.fb_width,
            Rotation::Deg90 | Rotation::Deg270 => self.fb_height,
        }
    }

    /// App-oriented physical canvas height (accounting for `rotation`).
    #[inline]
    pub const fn height(&self) -> u32 {
        match self.rotation {
            Rotation::Deg0 | Rotation::Deg180 => self.fb_height,
            Rotation::Deg90 | Rotation::Deg270 => self.fb_width,
        }
    }

    #[inline]
    pub const fn bounds(&self) -> RectI32 {
        RectI32::new(0, 0, self.width() as i32, self.height() as i32)
    }

    /// Map an app-oriented canvas coordinate `(x, y)` to raw framebuffer `(fx, fy)`.
    #[inline]
    pub const fn map_point(&self, x: i32, y: i32) -> Option<(u32, u32)> {
        if x < 0 || y < 0 || x >= self.width() as i32 || y >= self.height() as i32 {
            return None;
        }
        let ux = x as u32;
        let uy = y as u32;
        let (fx, fy) = match self.rotation {
            Rotation::Deg0 => (ux, uy),
            Rotation::Deg90 => (self.fb_width - 1 - uy, ux),
            Rotation::Deg180 => (self.fb_width - 1 - ux, self.fb_height - 1 - uy),
            Rotation::Deg270 => (uy, self.fb_height - 1 - ux),
        };
        Some((fx, fy))
    }

    /// Map an app-oriented [`PhysicalRect`] into raw framebuffer coordinates
    /// suitable for `MXCFB_SEND_UPDATE`.
    pub fn map_rect_to_fb(&self, rect: PhysicalRect) -> PhysicalRect {
        let clamped = RectI32::from_physical_rect(rect).intersect(self.bounds());
        if clamped.is_empty() {
            return PhysicalRect {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            };
        }
        let x0 = clamped.x as u32;
        let y0 = clamped.y as u32;
        let w = clamped.w as u32;
        let h = clamped.h as u32;
        match self.rotation {
            Rotation::Deg0 => PhysicalRect {
                x: x0 as i32,
                y: y0 as i32,
                width: w,
                height: h,
            },
            Rotation::Deg90 => PhysicalRect {
                x: (self.fb_width - y0 - h) as i32,
                y: x0 as i32,
                width: h,
                height: w,
            },
            Rotation::Deg180 => PhysicalRect {
                x: (self.fb_width - x0 - w) as i32,
                y: (self.fb_height - y0 - h) as i32,
                width: w,
                height: h,
            },
            Rotation::Deg270 => PhysicalRect {
                x: y0 as i32,
                y: (self.fb_height - x0 - w) as i32,
                width: h,
                height: w,
            },
        }
    }

    /// Read canonical luma (`0 = black`, `255 = white`) at canvas `(x, y)`.
    #[inline]
    pub fn get_luma(&self, x: i32, y: i32) -> Option<u8> {
        let (fx, fy) = self.map_point(x, y)?;
        let raw = self.buf[(fy as usize) * self.stride + (fx as usize)];
        Some(encode_native_gray(raw, self.inverted_gray8))
    }

    /// Write canonical luma (`0 = black`, `255 = white`) at canvas `(x, y)`.
    #[inline]
    pub fn put_luma(&mut self, x: i32, y: i32, luma: u8) {
        if let Some((fx, fy)) = self.map_point(x, y) {
            let encoded = encode_native_gray(luma, self.inverted_gray8);
            self.buf[(fy as usize) * self.stride + (fx as usize)] = encoded;
        }
    }

    /// Alpha-blend `fg_luma` with coverage `alpha` (`0..=255`) over the existing
    /// pixel at canvas `(x, y)`.
    #[inline]
    pub fn blend_luma(&mut self, x: i32, y: i32, fg_luma: u8, alpha: u8) {
        if alpha == 0 {
            return;
        }
        if alpha == 255 {
            self.put_luma(x, y, fg_luma);
            return;
        }
        if let Some((fx, fy)) = self.map_point(x, y) {
            let idx = (fy as usize) * self.stride + (fx as usize);
            let dst = encode_native_gray(self.buf[idx], self.inverted_gray8);
            let inv = 255 - alpha;
            let src_premul = ((u16::from(fg_luma) * u16::from(alpha) + 127) / 255) as u8;
            let blended = blend_gray8_pixel(dst, inv, src_premul);
            self.buf[idx] = encode_native_gray(blended, self.inverted_gray8);
        }
    }

    /// Fill the entire framebuffer with `color`.
    pub fn clear(&mut self, color: Gray) {
        let encoded = encode_native_gray(color.luma(), self.inverted_gray8);
        let row_w = self.fb_width as usize;
        for y in 0..(self.fb_height as usize) {
            let start = y * self.stride;
            self.buf[start..start + row_w].fill(encoded);
        }
    }

    /// Fill a rectangle (optionally rounded) clipped to `clip`.
    pub fn fill_rect(&mut self, rect: RectI32, clip: RectI32, color: Gray, radius: u16) {
        let vis = rect.intersect(clip).intersect(self.bounds());
        if vis.is_empty() {
            return;
        }
        let r = (radius as i32).min(rect.w / 2).min(rect.h / 2);
        let encoded = encode_native_gray(color.luma(), self.inverted_gray8);

        if r <= 0 {
            let fb_rect = self.map_rect_to_fb(vis.to_physical_rect());
            let fx0 = fb_rect.x as usize;
            let fx1 = fx0 + fb_rect.width as usize;
            let fy0 = fb_rect.y as usize;
            let fy1 = fy0 + fb_rect.height as usize;
            if fx0 == 0 && fx1 == self.stride && fy1 > fy0 {
                let start = fy0 * self.stride;
                let end = fy1 * self.stride;
                self.buf[start..end].fill(encoded);
            } else {
                for fy in fy0..fy1 {
                    let row = fy * self.stride;
                    self.buf[row + fx0..row + fx1].fill(encoded);
                }
            }
            return;
        }

        let r_sq = (r as f32) * (r as f32);
        for y in vis.y..vis.bottom() {
            for x in vis.x..vis.right() {
                if point_in_rounded_rect(x, y, rect, r, r_sq) {
                    self.put_luma(x, y, color.luma());
                }
            }
        }
    }

    /// Fill a crisp solid bottom-right right-triangle inside `rect` clipped to
    /// `clip` (used for C7 comic downloaded episode corner markers).
    pub fn fill_corner_triangle(&mut self, rect: RectI32, clip: RectI32, color: Gray) {
        let vis = rect.intersect(clip).intersect(self.bounds());
        if vis.is_empty() || rect.w <= 0 || rect.h <= 0 {
            return;
        }
        let h = rect.h;
        let w = rect.w;
        for row in 0..h {
            let y = rect.y + row;
            if y < vis.y || y >= vis.bottom() {
                continue;
            }
            // Linearly grow horizontal span from 1px at top-right to full `w` at bottom.
            let span_w = (((row as i64 + 1) * (w as i64)) / (h as i64)).clamp(1, w as i64) as i32;
            let strip = RectI32::new(rect.right() - span_w, y, span_w, 1);
            self.fill_rect(strip, vis, color, 0);
        }
    }

    /// Draw a solid or native dashed rectangle border clipped to `clip`.
    #[allow(clippy::too_many_arguments)]
    pub fn stroke_rect(
        &mut self,
        rect: RectI32,
        clip: RectI32,
        color: Gray,
        width: u16,
        radius: u16,
        dashed: bool,
        dash_len: u16,
        dash_gap: u16,
    ) {
        let bw = (width as i32).min(rect.w / 2).min(rect.h / 2);
        if bw <= 0 || rect.is_empty() {
            return;
        }
        let vis = rect.intersect(clip).intersect(self.bounds());
        if vis.is_empty() {
            return;
        }

        if !dashed && radius == 0 {
            // Fast 4-edge solid frame.
            let top = RectI32::new(rect.x, rect.y, rect.w, bw);
            let bottom = RectI32::new(rect.x, rect.bottom() - bw, rect.w, bw);
            let left = RectI32::new(rect.x, rect.y + bw, bw, (rect.h - 2 * bw).max(0));
            let right = RectI32::new(
                rect.right() - bw,
                rect.y + bw,
                bw,
                (rect.h - 2 * bw).max(0),
            );
            self.fill_rect(top, vis, color, 0);
            self.fill_rect(bottom, vis, color, 0);
            self.fill_rect(left, vis, color, 0);
            self.fill_rect(right, vis, color, 0);
            return;
        }

        let dash_l = (dash_len.max(2)) as i32;
        let dash_period = dash_l + (dash_gap.max(2)) as i32;
        if dashed && radius == 0 {
            // Native crisp dashed stroke along all 4 sides.
            // Top & bottom horizontal edges.
            let mut x = rect.x;
            while x < rect.right() {
                let seg_w = dash_l.min(rect.right() - x);
                self.fill_rect(RectI32::new(x, rect.y, seg_w, bw), vis, color, 0);
                self.fill_rect(
                    RectI32::new(x, rect.bottom() - bw, seg_w, bw),
                    vis,
                    color,
                    0,
                );
                x += dash_period;
            }
            // Left & right vertical edges.
            let mut y = rect.y;
            while y < rect.bottom() {
                let seg_h = dash_l.min(rect.bottom() - y);
                self.fill_rect(RectI32::new(rect.x, y, bw, seg_h), vis, color, 0);
                self.fill_rect(
                    RectI32::new(rect.right() - bw, y, bw, seg_h),
                    vis,
                    color,
                    0,
                );
                y += dash_period;
            }
            return;
        }

        // Rounded solid or dashed border.
        let r_out = (radius as i32).min(rect.w / 2).min(rect.h / 2);
        let r_out_sq = (r_out as f32) * (r_out as f32);
        let inner = RectI32::new(
            rect.x + bw,
            rect.y + bw,
            (rect.w - 2 * bw).max(0),
            (rect.h - 2 * bw).max(0),
        );
        let r_in = (r_out - bw).max(0);
        let r_in_sq = (r_in as f32) * (r_in as f32);

        for y in vis.y..vis.bottom() {
            for x in vis.x..vis.right() {
                if !point_in_rounded_rect(x, y, rect, r_out, r_out_sq) {
                    continue;
                }
                if !inner.is_empty() && point_in_rounded_rect(x, y, inner, r_in, r_in_sq) {
                    continue;
                }
                if dashed {
                    let perim_pos = (x - rect.x).abs() + (y - rect.y).abs();
                    if (perim_pos % dash_period) >= dash_l {
                        continue;
                    }
                }
                self.put_luma(x, y, color.luma());
            }
        }
    }

    /// Map canvas `(x, y)` to a starting index in `self.buf` plus signed
    /// `(col_step, row_step)` strides for `+1` in canvas `x` and `y`.
    /// Caller must ensure `(x, y)` is within `self.bounds()`.
    #[inline]
    fn start_and_steps(&self, x: i32, y: i32) -> (isize, isize, isize) {
        let (fx, fy) = self.map_point(x, y).expect("in-bounds canvas coordinate");
        let start = ((fy as usize) * self.stride + (fx as usize)) as isize;
        let s = self.stride as isize;
        match self.rotation {
            Rotation::Deg0 => (start, 1, s),
            Rotation::Deg90 => (start, s, -1),
            Rotation::Deg180 => (start, -1, -s),
            Rotation::Deg270 => (start, -s, 1),
        }
    }

    /// Blit a rasterized [`GlyphBitmap`] at `(pen_x, baseline_y)`.
    pub fn blit_glyph(
        &mut self,
        pen_x: i32,
        baseline_y: i32,
        clip: RectI32,
        glyph: &GlyphBitmap,
        color: Gray,
        binary_only: bool,
    ) {
        if glyph.width == 0 || glyph.height == 0 {
            return;
        }
        let gx0 = pen_x + i32::from(glyph.bearing_x);
        let gy0 = baseline_y - i32::from(glyph.bearing_y);
        let gw = i32::from(glyph.width);
        let gh = i32::from(glyph.height);
        let glyph_rect = RectI32::new(gx0, gy0, gw, gh);
        let vis = glyph_rect.intersect(clip).intersect(self.bounds());
        if vis.is_empty() {
            return;
        }

        let fg_luma = if binary_only {
            if color.luma() < 128 { 0 } else { 255 }
        } else {
            color.luma()
        };
        let fg_enc = encode_native_gray(fg_luma, self.inverted_gray8);
        let src_w = glyph.width as usize;
        let vis_w = vis.w as usize;
        let vis_h = vis.h as usize;
        let sx_start = (vis.x - gx0) as usize;
        let sy_start = (vis.y - gy0) as usize;

        let (mut row_idx, col_step, row_step) = self.start_and_steps(vis.x, vis.y);

        if binary_only {
            for dy in 0..vis_h {
                let row = &glyph.alpha[(sy_start + dy) * src_w + sx_start..][..vis_w];
                let mut dst_idx = row_idx;
                for &a in row {
                    if a >= 128 {
                        self.buf[dst_idx as usize] = fg_enc;
                    }
                    dst_idx += col_step;
                }
                row_idx += row_step;
            }
            return;
        }

        // Alpha-blending commutes with Y8INV (`255 - x`), so blend directly in
        // native encoded framebuffer space using exact zero-division `/ 255`.
        let fg_u32 = u32::from(fg_enc);
        if fg_u32 == 0 {
            for dy in 0..vis_h {
                let row = &glyph.alpha[(sy_start + dy) * src_w + sx_start..][..vis_w];
                let mut dst_idx = row_idx;
                for &a in row {
                    if a != 0 {
                        if a == 255 {
                            self.buf[dst_idx as usize] = 0;
                        } else {
                            let inv = u32::from(255 - a);
                            let prod = u32::from(self.buf[dst_idx as usize]) * inv;
                            let t = prod + 128;
                            self.buf[dst_idx as usize] = ((t + (t >> 8)) >> 8) as u8;
                        }
                    }
                    dst_idx += col_step;
                }
                row_idx += row_step;
            }
        } else {
            for dy in 0..vis_h {
                let row = &glyph.alpha[(sy_start + dy) * src_w + sx_start..][..vis_w];
                let mut dst_idx = row_idx;
                for &a in row {
                    if a != 0 {
                        if a == 255 {
                            self.buf[dst_idx as usize] = fg_enc;
                        } else {
                            let a32 = u32::from(a);
                            let inv = 255 - a32;
                            let sum = u32::from(self.buf[dst_idx as usize]) * inv + fg_u32 * a32;
                            let t = sum + 128;
                            self.buf[dst_idx as usize] = ((t + (t >> 8)) >> 8) as u8;
                        }
                    }
                    dst_idx += col_step;
                }
                row_idx += row_step;
            }
        }
    }

    /// Render styled single-line or wrapped text inside physical `rect`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        &mut self,
        rect: RectI32,
        clip: RectI32,
        text: &str,
        style: TextStyle,
        fonts: &mut FontRegistry,
        scale: u32,
        binary_only: bool,
    ) {
        let vis = rect.intersect(clip).intersect(self.bounds());
        if vis.is_empty() || text.is_empty() {
            return;
        }
        let px = (style.size_px.max(1) as u32 * scale.max(1)) as f32;
        let metrics = fonts.metrics(style.font, px);
        let line_h = ((style.line_height_px() as u32) * scale.max(1)) as i32;
        let max_w = rect.w as f32;

        let has_bold_face = fonts.has_bold_face(style.font);
        let synthetic_bold = style.bold && !has_bold_face;

        // Split into visual lines respecting `max_lines`.
        let lines = wrap_display_lines(
            text,
            style.font,
            style.bold,
            px,
            max_w,
            style.max_lines,
            style.ellipsis,
            fonts,
        );
        let total_text_h = (lines.len() as i32) * line_h;
        let start_y = if lines.len() == 1 && rect.h > total_text_h {
            rect.y + (rect.h - total_text_h) / 2
        } else {
            rect.y
        };

        let mut char_cursor = 0usize;
        for (line_idx, line) in lines.iter().enumerate() {
            let line_top = start_y + (line_idx as i32) * line_h;
            let baseline_y = line_top + metrics.ascent.round() as i32;
            let mut pen_x = match style.align {
                TextAlign::Left => rect.x as f32,
                TextAlign::Center => {
                    let line_w = fonts.measure_text_styled(style.font, style.bold, px, line);
                    rect.x as f32 + ((max_w - line_w) * 0.5).max(0.0)
                }
                TextAlign::Right => {
                    let line_w = fonts.measure_text_styled(style.font, style.bold, px, line);
                    rect.x as f32 + (max_w - line_w).max(0.0)
                }
            };

            for ch in line.chars() {
                let ch_bold = style.bold
                    || style
                        .bold_char_range
                        .is_some_and(|(bs, be)| char_cursor >= usize::from(bs) && char_cursor < usize::from(be));
                let ch_synth_bold = ch_bold && !has_bold_face;
                if let Some(glyph) = fonts.glyph_styled(style.font, ch_bold, px, ch) {
                    let ix = pen_x.round() as i32;
                    self.blit_glyph(ix, baseline_y, vis, &glyph, style.color, binary_only);
                    if ch_synth_bold || synthetic_bold {
                        self.blit_glyph(ix + 1, baseline_y, vis, &glyph, style.color, binary_only);
                    }
                    pen_x += glyph.advance_x;
                }
                char_cursor += 1;
            }
        }
    }

    /// Blit a [`GrayImageRef`] into `dst` clipped to `clip`.
    ///
    /// Uses a zero-copy scanline fast path whenever `image.preencoded_spec`
    /// matches this surface's exact native framebuffer geometry, rotation, and
    /// `Y8`/`Y8INV` polarity.
    pub fn blit_image(
        &mut self,
        dst: RectI32,
        src_crop: RectI32,
        clip: RectI32,
        image: &GrayImageRef,
    ) {
        if !image.is_valid() || dst.is_empty() || src_crop.is_empty() {
            return;
        }
        let vis = dst.intersect(clip).intersect(self.bounds());
        if vis.is_empty() {
            return;
        }

        // Direct zero-copy fast path for pre-encoded native frames.
        if let Some(spec) = image.preencoded_spec {
            let matches_native = spec.width == self.fb_width
                && spec.height == self.fb_height
                && Rotation::from_degrees(spec.rotation) == self.rotation
                && spec.invert == self.inverted_gray8
                && dst.x == 0
                && dst.y == 0
                && dst.w == self.width() as i32
                && dst.h == self.height() as i32
                && src_crop.x == 0
                && src_crop.y == 0
                && src_crop.w == image.width as i32
                && src_crop.h == image.height as i32;

            if matches_native {
                let fb_clip = self.map_rect_to_fb(vis.to_physical_rect());
                let x0 = fb_clip.x as usize;
                let w = fb_clip.width as usize;
                let fy0 = fb_clip.y as usize;
                let fy1 = fy0 + fb_clip.height as usize;
                let src_stride = self.fb_width as usize;
                if x0 == 0 && w == self.stride && src_stride == self.stride && fy1 > fy0 {
                    let start = fy0 * self.stride;
                    let end = fy1 * self.stride;
                    self.buf[start..end].copy_from_slice(&image.pixels[start..end]);
                } else {
                    for fy in fy0..fy1 {
                        let src_off = fy * src_stride + x0;
                        let dst_off = fy * self.stride + x0;
                        self.buf[dst_off..dst_off + w]
                            .copy_from_slice(&image.pixels[src_off..src_off + w]);
                    }
                }
                return;
            }
        }

        // Fast 1:1 unrotated row span copy with polarity encoding.
        if self.rotation == Rotation::Deg0
            && dst.w == src_crop.w
            && dst.h == src_crop.h
            && image.preencoded_spec.is_none()
        {
            let img_w = image.width as usize;
            let sx0 = (src_crop.x + (vis.x - dst.x)) as usize;
            let span_w = vis.w as usize;
            let dx0 = vis.x as usize;
            for py in vis.y..vis.bottom() {
                let sy = (src_crop.y + (py - dst.y)) as usize;
                if sy >= image.height as usize || sx0 + span_w > img_w {
                    continue;
                }
                let src_row = &image.pixels[sy * img_w + sx0..sy * img_w + sx0 + span_w];
                let dst_off = (py as usize) * self.stride + dx0;
                encode_native_gray_span(
                    &mut self.buf[dst_off..dst_off + span_w],
                    src_row,
                    self.inverted_gray8,
                );
            }
            return;
        }

        // Antialiased Q15 Triangle downscale fast path for covers/thumbnails
        // (avoids nearest-neighbor E-ink moire when images are not pre-scaled).
        let is_downscale = dst.w < src_crop.w || dst.h < src_crop.h;
        if is_downscale
            && image.preencoded_spec.is_none()
            && src_crop.x >= 0
            && src_crop.y >= 0
            && src_crop.x.saturating_add(src_crop.w) <= image.width as i32
            && src_crop.y.saturating_add(src_crop.h) <= image.height as i32
            && (dst.w as u64).saturating_mul(dst.h as u64) <= 512 * 512
        {
            let crop = SourceRect {
                x: src_crop.x as u32,
                y: src_crop.y as u32,
                width: src_crop.w as u32,
                height: src_crop.h as u32,
            };
            if let Ok(resized) = resize_gray_triangle_q15(
                &image.pixels,
                image.width,
                image.height,
                crop,
                dst.w as u32,
                dst.h as u32,
            ) {
                let rw = dst.w as usize;
                let rx0 = (vis.x - dst.x) as usize;
                let ry0 = (vis.y - dst.y) as usize;
                let vis_w = vis.w as usize;
                let vis_h = vis.h as usize;
                if self.rotation == Rotation::Deg0 {
                    let dx0 = vis.x as usize;
                    for dy in 0..vis_h {
                        let src_off = (ry0 + dy) * rw + rx0;
                        let dst_off = ((vis.y as usize) + dy) * self.stride + dx0;
                        encode_native_gray_span(
                            &mut self.buf[dst_off..dst_off + vis_w],
                            &resized[src_off..src_off + vis_w],
                            self.inverted_gray8,
                        );
                    }
                } else {
                    let (mut row_idx, col_step, row_step) = self.start_and_steps(vis.x, vis.y);
                    for dy in 0..vis_h {
                        let src_row = &resized[(ry0 + dy) * rw + rx0..][..vis_w];
                        let mut dst_idx = row_idx;
                        if !self.inverted_gray8 {
                            for &px in src_row {
                                self.buf[dst_idx as usize] = px;
                                dst_idx += col_step;
                            }
                        } else {
                            for &px in src_row {
                                self.buf[dst_idx as usize] = !px;
                                dst_idx += col_step;
                            }
                        }
                        row_idx += row_step;
                    }
                }
                return;
            }
        }

        // General rotated and/or scaled blit using 16.16 fixed-point stepping
        // and rotation-hoisted strides. Uses bilinear filtering when scaling
        // non-preencoded images and exact 1:1 sampling when unscaled.
        let img_w_max = (image.width as i32 - 1).max(0);
        let img_h_max = (image.height as i32 - 1).max(0);
        let img_stride = image.width as usize;
        let xor_mask: u8 = if self.inverted_gray8 ^ image.preencoded_spec.is_some_and(|s| s.invert)
        {
            0xFF
        } else {
            0x00
        };

        let is_scaled = dst.w != src_crop.w || dst.h != src_crop.h;
        let step_x_fp = ((i64::from(src_crop.w) << 16) / i64::from(dst.w.max(1))) as i64;
        let step_y_fp = ((i64::from(src_crop.h) << 16) / i64::from(dst.h.max(1))) as i64;
        let mut sy_fp = (i64::from(src_crop.y) << 16) + i64::from(vis.y - dst.y) * step_y_fp;
        let sx_fp_start = (i64::from(src_crop.x) << 16) + i64::from(vis.x - dst.x) * step_x_fp;

        let (mut row_idx, col_step, row_step) = self.start_and_steps(vis.x, vis.y);
        let vis_w = vis.w as usize;
        let vis_h = vis.h as usize;

        if is_scaled && image.preencoded_spec.is_none() {
            for _ in 0..vis_h {
                let sy0 = ((sy_fp >> 16) as i32).clamp(0, img_h_max) as usize;
                let sy1 = (sy0 + 1).min(img_h_max as usize);
                let fy = ((sy_fp >> 8) & 0xFF) as u32;
                let ify = 256 - fy;
                let row0 = &image.pixels[sy0 * img_stride..][..img_stride];
                let row1 = &image.pixels[sy1 * img_stride..][..img_stride];
                let mut sx_fp = sx_fp_start;
                let mut dst_idx = row_idx;
                for _ in 0..vis_w {
                    let sx0 = ((sx_fp >> 16) as i32).clamp(0, img_w_max) as usize;
                    let sx1 = (sx0 + 1).min(img_w_max as usize);
                    let fx = ((sx_fp >> 8) & 0xFF) as u32;
                    let ifx = 256 - fx;
                    let top = u32::from(row0[sx0]) * ifx + u32::from(row0[sx1]) * fx;
                    let bot = u32::from(row1[sx0]) * ifx + u32::from(row1[sx1]) * fx;
                    let luma = ((top * ify + bot * fy + (1 << 15)) >> 16) as u8;
                    self.buf[dst_idx as usize] = luma ^ xor_mask;
                    sx_fp += step_x_fp;
                    dst_idx += col_step;
                }
                sy_fp += step_y_fp;
                row_idx += row_step;
            }
            return;
        }

        for _ in 0..vis_h {
            let sy = ((sy_fp >> 16) as i32).clamp(0, img_h_max) as usize;
            let src_row = &image.pixels[sy * img_stride..][..img_stride];
            let mut sx_fp = sx_fp_start;
            let mut dst_idx = row_idx;
            if xor_mask == 0 {
                for _ in 0..vis_w {
                    let sx = ((sx_fp >> 16) as i32).clamp(0, img_w_max) as usize;
                    self.buf[dst_idx as usize] = src_row[sx];
                    sx_fp += step_x_fp;
                    dst_idx += col_step;
                }
            } else {
                for _ in 0..vis_w {
                    let sx = ((sx_fp >> 16) as i32).clamp(0, img_w_max) as usize;
                    self.buf[dst_idx as usize] = !src_row[sx];
                    sx_fp += step_x_fp;
                    dst_idx += col_step;
                }
            }
            sy_fp += step_y_fp;
            row_idx += row_step;
        }
    }

    /// Render a [`kindle_text_layout::LaidOutPage`] directly into physical
    /// `rect` clipped to `clip`, using the shared print-grade CJK/Latin
    /// typography positioning engine (`kindle_text_layout::typography`).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_page(
        &mut self,
        rect: RectI32,
        clip: RectI32,
        source: &str,
        page: &LaidOutPage,
        config: &LayoutConfig,
        font: FontFamily,
        color: Gray,
        fonts: &mut FontRegistry,
        scale: u32,
    ) {
        self.draw_text_page_styled(
            rect,
            clip,
            source,
            page,
            config,
            font,
            color,
            &[],
            fonts,
            scale,
        );
    }

    /// Render a [`kindle_text_layout::LaidOutPage`] with optional rich-text
    /// [`RichTextSpan`] decorations (bold weight or synthetic bold, highlight
    /// background bands, solid/dashed underlines, and foreground ink overrides).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_page_styled(
        &mut self,
        rect: RectI32,
        clip: RectI32,
        source: &str,
        page: &LaidOutPage,
        config: &LayoutConfig,
        font: FontFamily,
        color: Gray,
        spans: &[RichTextSpan],
        fonts: &mut FontRegistry,
        scale: u32,
    ) {
        let vis = rect.intersect(clip).intersect(self.bounds());
        if vis.is_empty() {
            return;
        }
        let s = scale.max(1) as f32;
        let px = (config.font_size.max(1.0) * s).max(1.0);
        let metrics = fonts.metrics(font, px);

        // Allow optical line-start opening trim and right-margin hanging
        // punctuation to extend slightly beyond `rect` while remaining strictly
        // inside `clip` and the framebuffer bounds.
        let left_optical_pad = if config.punctuation_compression {
            (px * 0.55).ceil() as i32
        } else {
            0
        };
        let right_optical_pad = if config.hanging_punctuation {
            (px * 1.05).ceil() as i32
        } else {
            0
        };
        let glyph_clip = RectI32::new(
            rect.x - left_optical_pad,
            rect.y,
            rect.w + left_optical_pad + right_optical_pad,
            rect.h,
        )
        .intersect(clip)
        .intersect(self.bounds());

        let mut line_glyphs: Vec<PositionedGlyph> = Vec::with_capacity(64);
        let descent_px = metrics.descent.ceil() as i32;
        let ascent_px = metrics.ascent.ceil() as i32;
        let has_bold_face = fonts.has_bold_face(font);
        let underline_h = scale.max(1) as i32;
        let dash_l = (4 * scale.max(1)) as i32;
        let dash_period = dash_l + (3 * scale.max(1)) as i32;

        for line in &page.lines {
            let line_text = line.text(source);
            if line_text.is_empty() {
                continue;
            }
            let baseline_y = rect.y + (line.y * s).round() as i32 + metrics.ascent.round() as i32;
            if baseline_y + descent_px < vis.y || baseline_y - ascent_px >= vis.bottom() {
                continue;
            }

            line_glyphs.clear();
            {
                let measurer = FontRegistryMeasurer {
                    fonts,
                    family: font,
                    scale: s,
                };
                position_line_glyphs_with(
                    line_text,
                    line.indent,
                    line.can_justify,
                    config,
                    &measurer,
                    |g| line_glyphs.push(g),
                );
            }

            let origin_x = rect.x as f32;
            let line_has_spans = !spans.is_empty()
                && spans
                    .iter()
                    .any(|sp| sp.byte_start < line.byte_end && sp.byte_end > line.byte_start);

            if !line_has_spans {
                for g in &line_glyphs {
                    if let Some(glyph) = fonts.glyph(font, px, g.ch) {
                        let pen_x = (origin_x + g.x * s).round() as i32;
                        self.blit_glyph(pen_x, baseline_y, glyph_clip, &glyph, color, false);
                    }
                }
                continue;
            }

            // Pass 1: paint merged highlight background bands behind consecutive
            // highlighted glyphs so justified word spacing never splits a keyword
            // with 1–2px white vertical slits (`S-*-R16-Hit`), centered vertically
            // around the CJK ink box.
            let band_y = baseline_y - ascent_px + (ascent_px / 6);
            let band_h = (ascent_px + descent_px + (descent_px / 3) - (ascent_px / 6)).max(1);
            let mut active_band: Option<(i32, i32, Gray)> = None;
            for g in &line_glyphs {
                let st = resolve_span_style(spans, line.byte_start + g.byte_index);
                if let Some(hl_bg) = st.highlight_bg {
                    let pen_x = (origin_x + g.x * s).round() as i32;
                    let adv_px = (g.advance * s).ceil().max(1.0) as i32;
                    let end_x = pen_x + adv_px;
                    match &mut active_band {
                        Some((_, cur_end, cur_bg)) if *cur_bg == hl_bg => {
                            *cur_end = (*cur_end).max(end_x);
                        }
                        Some((start_x, cur_end, cur_bg)) => {
                            self.fill_rect(
                                RectI32::new(*start_x, band_y, (*cur_end - *start_x).max(1), band_h),
                                glyph_clip,
                                *cur_bg,
                                0,
                            );
                            active_band = Some((pen_x, end_x, hl_bg));
                        }
                        None => {
                            active_band = Some((pen_x, end_x, hl_bg));
                        }
                    }
                } else if let Some((start_x, cur_end, cur_bg)) = active_band.take() {
                    self.fill_rect(
                        RectI32::new(start_x, band_y, (cur_end - start_x).max(1), band_h),
                        glyph_clip,
                        cur_bg,
                        0,
                    );
                }
            }
            if let Some((start_x, cur_end, cur_bg)) = active_band {
                self.fill_rect(
                    RectI32::new(start_x, band_y, (cur_end - start_x).max(1), band_h),
                    glyph_clip,
                    cur_bg,
                    0,
                );
            }

            // Pass 2: render styled glyphs and underlines.
            let underline_y = baseline_y + (descent_px / 2).max(underline_h);
            for g in &line_glyphs {
                let st = resolve_span_style(spans, line.byte_start + g.byte_index);
                let fg = st.fg_override.unwrap_or(color);
                let pen_x = (origin_x + g.x * s).round() as i32;
                let adv_px = (g.advance * s).ceil().max(1.0) as i32;

                if let Some(glyph) = fonts.glyph_styled(font, st.bold, px, g.ch) {
                    self.blit_glyph(pen_x, baseline_y, glyph_clip, &glyph, fg, false);
                    if st.bold && !has_bold_face {
                        self.blit_glyph(pen_x + 1, baseline_y, glyph_clip, &glyph, fg, false);
                    }
                }

                if st.underline {
                    self.fill_rect(
                        RectI32::new(pen_x, underline_y, adv_px, underline_h),
                        glyph_clip,
                        fg,
                        0,
                    );
                } else if st.dashed_underline {
                    let mut x = pen_x;
                    let end_x = pen_x + adv_px;
                    while x < end_x {
                        let phase = (x - rect.x).rem_euclid(dash_period);
                        if phase < dash_l {
                            let seg_w = (dash_l - phase).min(end_x - x);
                            self.fill_rect(
                                RectI32::new(x, underline_y, seg_w, underline_h),
                                glyph_clip,
                                fg,
                                0,
                            );
                            x += seg_w;
                        } else {
                            x += dash_period - phase;
                        }
                    }
                }
            }
        }
    }

    /// Render `dl` strictly restricted to `dirty_rects`.
    pub fn render_display_list(
        &mut self,
        dl: &DisplayList,
        dirty_rects: &[PhysicalRect],
        fonts: &mut FontRegistry,
        scale: u32,
    ) {
        let cmds = dl.commands();
        for dirty in dirty_rects {
            let dirty_clip = RectI32::from_physical_rect(*dirty).intersect(self.bounds());
            if dirty_clip.is_empty() {
                continue;
            }
            // Skip commands completely occluded by a later opaque full-coverage
            // `FillRect` (radius=0) or `DrawImage` (saves a redundant 4.6 MB
            // background clear on full-screen manga page turns).
            let mut start_idx = 0usize;
            for (idx, tagged) in cmds.iter().enumerate().rev() {
                let cmd_clip = tagged.clip.intersect(dirty_clip);
                if cmd_clip != dirty_clip {
                    continue;
                }
                let covers_all = match &tagged.cmd {
                    PaintCmd::FillRect {
                        rect, radius: 0, ..
                    } => rect.intersect(dirty_clip) == dirty_clip,
                    PaintCmd::DrawImage { dst, image, .. } => {
                        image.is_valid() && dst.intersect(dirty_clip) == dirty_clip
                    }
                    _ => false,
                };
                if covers_all {
                    start_idx = idx;
                    break;
                }
            }
            for tagged in &cmds[start_idx..] {
                let cmd_clip = tagged.clip.intersect(dirty_clip);
                if cmd_clip.is_empty() || tagged.bounds.intersect(cmd_clip).is_empty() {
                    continue;
                }
                match &tagged.cmd {
                    PaintCmd::FillRect {
                        rect,
                        color,
                        radius,
                    } => {
                        self.fill_rect(*rect, cmd_clip, *color, *radius);
                    }
                    PaintCmd::StrokeRect {
                        rect,
                        color,
                        width,
                        radius,
                        dashed,
                        dash_len,
                        dash_gap,
                    } => {
                        self.stroke_rect(
                            *rect, cmd_clip, *color, *width, *radius, *dashed, *dash_len, *dash_gap,
                        );
                    }
                    PaintCmd::DrawText {
                        rect,
                        text_start,
                        text_len,
                        style,
                        binary_only,
                    } => {
                        let text = dl.text_slice(*text_start, *text_len);
                        self.draw_text(*rect, cmd_clip, text, *style, fonts, scale, *binary_only);
                    }
                    PaintCmd::DrawIcon {
                        rect,
                        icon,
                        color,
                        active,
                        binary_only,
                    } => {
                        draw_icon(self, *rect, cmd_clip, *icon, *color, *active, *binary_only);
                    }
                    PaintCmd::DrawImage {
                        dst,
                        src_crop,
                        image,
                    } => {
                        self.blit_image(*dst, *src_crop, cmd_clip, image);
                    }
                    PaintCmd::DrawTextPage {
                        rect,
                        source,
                        page,
                        config,
                        font,
                        color,
                        spans,
                    } => {
                        self.draw_text_page_styled(
                            *rect, cmd_clip, source, page, config, *font, *color, spans, fonts,
                            scale,
                        );
                    }
                    PaintCmd::DrawInkStrokes {
                        rect,
                        strokes,
                        ink_luma,
                        paper_luma,
                    } => {
                        crate::stylus::rasterize_overlay_strokes(
                            self,
                            *rect,
                            cmd_clip,
                            strokes,
                            *ink_luma,
                            *paper_luma,
                        );
                    }
                    PaintCmd::FillCornerTriangle { rect, color } => {
                        self.fill_corner_triangle(*rect, cmd_clip, *color);
                    }
                }
            }
        }
    }
}

struct FontRegistryMeasurer<'a> {
    fonts: &'a FontRegistry,
    family: FontFamily,
    scale: f32,
}

impl GlyphMeasurer for FontRegistryMeasurer<'_> {
    #[inline]
    fn advance(&self, ch: char, font_size: f32) -> f32 {
        let px = (font_size * self.scale).max(1.0);
        self.fonts.advance(self.family, px, ch) / self.scale
    }

    #[inline]
    fn kerning(&self, left: char, right: char, font_size: f32) -> f32 {
        let px = (font_size * self.scale).max(1.0);
        self.fonts.kerning(self.family, px, left, right) / self.scale
    }
}

#[inline]
fn point_in_rounded_rect(x: i32, y: i32, rect: RectI32, r: i32, r_sq: f32) -> bool {
    if x < rect.x || x >= rect.right() || y < rect.y || y >= rect.bottom() {
        return false;
    }
    if r <= 0 {
        return true;
    }
    let lx = rect.x + r;
    let rx = rect.right() - r;
    let ty = rect.y + r;
    let by = rect.bottom() - r;

    let dx = if x < lx {
        (lx - x) as f32 - 0.5
    } else if x >= rx {
        (x - rx) as f32 + 0.5
    } else {
        return true;
    };
    let dy = if y < ty {
        (ty - y) as f32 - 0.5
    } else if y >= by {
        (y - by) as f32 + 0.5
    } else {
        return true;
    };
    dx * dx + dy * dy <= r_sq
}

#[inline]
fn resolve_span_style(spans: &[RichTextSpan], byte_offset: usize) -> TextSpanStyle {
    let mut acc = TextSpanStyle::default();
    for sp in spans {
        if sp.contains_byte(byte_offset) {
            acc.bold |= sp.style.bold;
            acc.underline |= sp.style.underline;
            acc.dashed_underline |= sp.style.dashed_underline;
            if sp.style.highlight_bg.is_some() {
                acc.highlight_bg = sp.style.highlight_bg;
            }
            if sp.style.fg_override.is_some() {
                acc.fg_override = sp.style.fg_override;
            }
        }
    }
    acc
}

#[inline]
fn is_cjk_line_start_forbidden(ch: char) -> bool {
    matches!(
        ch,
        '。' | '，' | '、' | '；' | '：' | '？' | '！' | '）' | '》' | '」' | '』' | '】' | '”' | '’'
            | '…' | '—' | '·' | ',' | '.' | ';' | ':' | '?' | '!' | ')' | ']'
    )
}

#[allow(clippy::too_many_arguments)]
fn wrap_display_lines(
    text: &str,
    font: FontFamily,
    bold: bool,
    px: f32,
    max_w: f32,
    max_lines: u16,
    ellipsis: bool,
    fonts: &FontRegistry,
) -> Vec<String> {
    let limit = if max_lines == 0 {
        usize::MAX
    } else {
        max_lines as usize
    };
    if limit == 1 && !text.contains('\n') && max_w > 0.0 {
        // Fast exact-fit check matching `measure_text_styled` (including kerning)
        // so `Size::Fit` single-line labels never suffer phantom `...` truncation.
        if fonts.measure_text_styled(font, bold, px, text) <= max_w + 1.0 {
            return vec![text.to_owned()];
        }
    }
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0.0_f32;
    let mut prev: Option<char> = None;
    let mut truncated = false;

    for ch in text.chars() {
        if ch == '\n' {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0.0;
            prev = None;
            if lines.len() >= limit {
                truncated = true;
                break;
            }
            continue;
        }
        let kern = prev.map_or(0.0, |p| fonts.kerning_styled(font, bold, p, ch, px));
        let adv = fonts.advance_styled(font, bold, px, ch);
        let step = adv + kern;
        // Allow 1.0 physical px tolerance so sub-pixel rounding/hinting delta
        // between logical `layout` measurement and physical `px * scale` draw
        // never triggers phantom single-line `...` truncation on `Size::Fit`.
        if !cur.is_empty() && max_w > 0.0 && cur_w + step > max_w + 1.0 {
            if lines.len() + 1 >= limit {
                truncated = true;
                break;
            }
            // CJK kinsoku: pull the last character onto the next line when `ch`
            // is line-start-forbidden punctuation so an orphan `。`/`，` never
            // opens a new wrapped line.
            if is_cjk_line_start_forbidden(ch) && cur.chars().count() > 1 {
                let mut prev_line = std::mem::take(&mut cur);
                if let Some(carried) = prev_line.pop() {
                    lines.push(prev_line);
                    cur.push(carried);
                    cur.push(ch);
                    cur_w = fonts.measure_text_styled(font, bold, px, &cur);
                    prev = Some(ch);
                    continue;
                }
            }
            lines.push(std::mem::take(&mut cur));
            cur.push(ch);
            cur_w = adv;
            prev = Some(ch);
        } else {
            cur.push(ch);
            cur_w += step;
            prev = Some(ch);
        }
    }
    if !cur.is_empty() && lines.len() < limit {
        lines.push(cur);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    if truncated && ellipsis && let Some(last) = lines.last_mut() {
        let ell = "…";
        let ell_w = fonts.measure_text_styled(font, bold, px, ell);
        while !last.is_empty() && fonts.measure_text_styled(font, bold, px, last) + ell_w > max_w {
            last.pop();
        }
        last.push_str(ell);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::SurfaceClass;

    #[test]
    fn wrap_display_lines_tolerates_subpixel_rounding_on_exact_auto_width() {
        let fonts = FontRegistry::new_fallback();
        let text = "暂无笔记";
        let px = 40.0_f32;
        let exact_w = fonts.measure_text_styled(FontFamily::Sans, true, px, text);
        // Simulate a 0.25 physical-px shortfall from logical->physical scale rounding.
        let lines = wrap_display_lines(
            text,
            FontFamily::Sans,
            true,
            px,
            exact_w - 0.25,
            1,
            true,
            &fonts,
        );
        assert_eq!(lines, vec!["暂无笔记".to_owned()]);
    }

    #[test]
    fn wrap_display_lines_avoids_orphan_cjk_line_start_punctuation() {
        let fonts = FontRegistry::new_fallback();
        let text = "灯塔建在云上，守塔人点一盏灯。";
        let px = 30.0_f32;
        let without_period = "灯塔建在云上，守塔人点一盏灯";
        let w = fonts.measure_text_styled(FontFamily::Sans, false, px, without_period);
        let lines = wrap_display_lines(text, FontFamily::Sans, false, px, w, 3, true, &fonts);
        assert!(lines.len() >= 2);
        assert!(
            !lines[1].starts_with('。'),
            "wrapped line should not open with forbidden CJK period: {lines:?}"
        );
    }

    #[test]
    fn rotation_0_90_180_270_and_y8inv_polarity_roundtrip() {
        for rotation in [
            Rotation::Deg0,
            Rotation::Deg90,
            Rotation::Deg180,
            Rotation::Deg270,
        ] {
            for inverted in [false, true] {
                let fb_w = 32u32;
                let fb_h = 20u32;
                let stride = 36usize; // padded stride > fb_width
                let mut buf = vec![0u8; stride * (fb_h as usize)];
                let mut surf = PhysicalSurface::new(&mut buf, fb_w, fb_h, stride, rotation, inverted);
                surf.clear(Gray::WHITE);

                let cw = surf.width() as i32;
                let ch = surf.height() as i32;
                // Mark 3 asymmetric corners to verify exact orientation & polarity.
                surf.put_luma(0, 0, 0x10);
                surf.put_luma(cw - 1, 0, 0x50);
                surf.put_luma(0, ch - 1, 0xA0);

                assert_eq!(surf.get_luma(0, 0), Some(0x10));
                assert_eq!(surf.get_luma(cw - 1, 0), Some(0x50));
                assert_eq!(surf.get_luma(0, ch - 1), Some(0xA0));
                assert_eq!(surf.get_luma(cw / 2, ch / 2), Some(0xFF));

                // Verify raw framebuffer byte reflects Y8 vs Y8INV polarity.
                let (fx, fy) = surf.map_point(0, 0).unwrap();
                let raw = buf[(fy as usize) * stride + (fx as usize)];
                let expected_raw = if inverted { !0x10 } else { 0x10 };
                assert_eq!(raw, expected_raw);
            }
        }
    }

    #[test]
    fn preencoded_image_uses_zero_copy_fast_path_for_matching_spec() {
        let fb_w = 16u32;
        let fb_h = 16u32;
        let mut raw_preencoded = vec![0u8; (fb_w * fb_h) as usize];
        for (i, b) in raw_preencoded.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(7);
        }
        let spec = kindle_hw::epdc::FrameRenderSpec {
            width: fb_w,
            height: fb_h,
            rotation: 90,
            invert: true,
            black_and_white: false,
        };
        let img = GrayImageRef::from_preencoded(
            std::sync::Arc::from(raw_preencoded.clone()),
            spec,
            1,
            SurfaceClass::PhotoRaw,
        );

        let mut fb = vec![0u8; (fb_w * fb_h) as usize];
        let mut surf = PhysicalSurface::new(&mut fb, fb_w, fb_h, fb_w as usize, Rotation::Deg90, true);
        let full = RectI32::new(0, 0, 16, 16);
        surf.blit_image(full, full, full, &img);
        assert_eq!(fb, raw_preencoded);
    }

    #[test]
    fn dashed_border_draws_alternating_ink_and_paper_segments() {
        let mut fb = vec![0u8; 64 * 64];
        let mut surf = PhysicalSurface::new(&mut fb, 64, 64, 64, Rotation::Deg0, false);
        surf.clear(Gray::WHITE);
        let rect = RectI32::new(4, 4, 50, 40);
        surf.stroke_rect(rect, surf.bounds(), Gray::BLACK, 2, 0, true, 6, 4);

        // Top edge alternates black (6px) and white (4px).
        assert_eq!(surf.get_luma(4, 4), Some(0));
        assert_eq!(surf.get_luma(9, 4), Some(0));
        assert_eq!(surf.get_luma(10, 4), Some(255));
        assert_eq!(surf.get_luma(13, 4), Some(255));
        assert_eq!(surf.get_luma(14, 4), Some(0));
    }

    #[test]
    fn fast_blit_glyph_and_image_match_reference_across_rotations_and_polarity() {
        let glyph = GlyphBitmap {
            width: 5,
            height: 4,
            bearing_x: 1,
            bearing_y: 3,
            advance_x: 6.0,
            alpha: std::sync::Arc::from(vec![
                0, 64, 128, 192, 255, //
                32, 96, 160, 224, 255, //
                255, 200, 100, 50, 0, //
                17, 85, 170, 238, 255,
            ]),
        };
        for rotation in [
            Rotation::Deg0,
            Rotation::Deg90,
            Rotation::Deg180,
            Rotation::Deg270,
        ] {
            for inverted in [false, true] {
                for color in [Gray::BLACK, Gray(0x44), Gray(0xC0)] {
                    let fb_w = 24u32;
                    let fb_h = 20u32;
                    let stride = 28usize;
                    let mut fast_buf = vec![0u8; stride * (fb_h as usize)];
                    let mut ref_buf = vec![0u8; stride * (fb_h as usize)];

                    let mut fast =
                        PhysicalSurface::new(&mut fast_buf, fb_w, fb_h, stride, rotation, inverted);
                    let mut reference =
                        PhysicalSurface::new(&mut ref_buf, fb_w, fb_h, stride, rotation, inverted);
                    fast.clear(Gray(0xE0));
                    reference.clear(Gray(0xE0));

                    let clip = RectI32::new(2, 2, 14, 14);
                    fast.blit_glyph(3, 7, clip, &glyph, color, false);
                    for sy in 0..glyph.height as i32 {
                        for sx in 0..glyph.width as i32 {
                            let px = 3 + i32::from(glyph.bearing_x) + sx;
                            let py = 7 - i32::from(glyph.bearing_y) + sy;
                            if clip.contains(px, py) {
                                let a = glyph.alpha[(sy as usize) * (glyph.width as usize) + (sx as usize)];
                                reference.blend_luma(px, py, color.luma(), a);
                            }
                        }
                    }

                    for i in 0..fast_buf.len() {
                        let diff = (fast_buf[i] as i16 - ref_buf[i] as i16).abs();
                        assert!(
                            diff <= 1,
                            "rotation={rotation:?} inv={inverted} color={color:?} idx={i}: fast={} ref={}",
                            fast_buf[i],
                            ref_buf[i]
                        );
                    }
                }
            }
        }
    }

    fn rightmost_ink_x(surf: &PhysicalSurface<'_>, y0: i32, y1: i32) -> Option<i32> {
        let mut max_x = None;
        for y in y0..y1 {
            for x in 0..surf.width() as i32 {
                if surf.get_luma(x, y).is_some_and(|l| l < 250) {
                    max_x = Some(max_x.map_or(x, |m: i32| m.max(x)));
                }
            }
        }
        max_x
    }

    #[test]
    fn draw_text_page_matches_typography_compression_spacing_and_hanging() {
        use crate::font::{FallbackFont, FontFaceEngine, FontMetrics};
        use kindle_text_layout::paginate;

        let mut fonts = FontRegistry::new_fallback();
        let rect = RectI32::new(20, 10, 200, 120);
        let full_clip = RectI32::new(0, 0, 260, 140);

        // 1. Punctuation compression narrows rendered ink span on `书》。”` vs disabled.
        let text_punct = "书》。”";
        let cfg_comp = LayoutConfig {
            width: 200.0,
            height: 120.0,
            font_size: 20.0,
            first_line_indent_em: 0.0,
            justify: false,
            punctuation_compression: true,
            ..LayoutConfig::default()
        };
        let cfg_uncomp = LayoutConfig {
            punctuation_compression: false,
            ..cfg_comp
        };
        let page_comp = paginate(text_punct, &cfg_comp, &FallbackFont);
        let page_uncomp = paginate(text_punct, &cfg_uncomp, &FallbackFont);

        let mut buf_comp = vec![0u8; 260 * 140];
        let mut buf_uncomp = vec![0u8; 260 * 140];
        let mut s_comp = PhysicalSurface::new(&mut buf_comp, 260, 140, 260, Rotation::Deg0, false);
        let mut s_uncomp =
            PhysicalSurface::new(&mut buf_uncomp, 260, 140, 260, Rotation::Deg0, false);
        s_comp.clear(Gray::WHITE);
        s_uncomp.clear(Gray::WHITE);

        s_comp.draw_text_page(
            rect,
            full_clip,
            text_punct,
            &page_comp.pages[0],
            &cfg_comp,
            FontFamily::Sans,
            Gray::BLACK,
            &mut fonts,
            1,
        );
        s_uncomp.draw_text_page(
            rect,
            full_clip,
            text_punct,
            &page_uncomp.pages[0],
            &cfg_uncomp,
            FontFamily::Sans,
            Gray::BLACK,
            &mut fonts,
            1,
        );
        let rx_comp = rightmost_ink_x(&s_comp, 10, 50).expect("compressed ink");
        let rx_uncomp = rightmost_ink_x(&s_uncomp, 10, 50).expect("uncompressed ink");
        assert!(
            rx_comp < rx_uncomp - 15,
            "expected punctuation compression to pull right edge left: comp={rx_comp} uncomp={rx_uncomp}"
        );

        // 2. CJK-Latin spacing widens rendered ink span on `第3章Kindle阅读` vs disabled.
        let text_mix = "第3章Kindle阅读";
        let cfg_sp = LayoutConfig {
            cjk_latin_spacing: true,
            ..cfg_comp
        };
        let cfg_nosp = LayoutConfig {
            cjk_latin_spacing: false,
            ..cfg_comp
        };
        let page_sp = paginate(text_mix, &cfg_sp, &FallbackFont);
        let page_nosp = paginate(text_mix, &cfg_nosp, &FallbackFont);
        s_comp.clear(Gray::WHITE);
        s_uncomp.clear(Gray::WHITE);
        s_comp.draw_text_page(
            rect,
            full_clip,
            text_mix,
            &page_sp.pages[0],
            &cfg_sp,
            FontFamily::Sans,
            Gray::BLACK,
            &mut fonts,
            1,
        );
        s_uncomp.draw_text_page(
            rect,
            full_clip,
            text_mix,
            &page_nosp.pages[0],
            &cfg_nosp,
            FontFamily::Sans,
            Gray::BLACK,
            &mut fonts,
            1,
        );
        let rx_sp = rightmost_ink_x(&s_comp, 10, 50).expect("spaced ink");
        let rx_nosp = rightmost_ink_x(&s_uncomp, 10, 50).expect("unspaced ink");
        assert!(
            rx_sp >= rx_nosp + 12,
            "expected CJK-Latin glue to widen span (~16px for 4 boundaries): sp={rx_sp} nosp={rx_nosp}"
        );

        // 3. Hanging punctuation ink extends past rect.right() into the page margin.
        let text_hang = "甲乙丙丁戊己庚辛壬癸，子丑";
        let cfg_hang = LayoutConfig {
            width: 200.0, // exact 10 glyphs at 20px
            height: 120.0,
            font_size: 20.0,
            first_line_indent_em: 0.0,
            justify: false,
            hanging_punctuation: true,
            optimal_line_break: false,
            ..LayoutConfig::default()
        };
        let page_hang = paginate(text_hang, &cfg_hang, &FallbackFont);
        s_comp.clear(Gray::WHITE);
        s_comp.draw_text_page(
            rect,
            full_clip,
            text_hang,
            &page_hang.pages[0],
            &cfg_hang,
            FontFamily::Sans,
            Gray::BLACK,
            &mut fonts,
            1,
        );
        let rx_hang = rightmost_ink_x(&s_comp, 10, 38).expect("hanging line 0 ink");
        assert!(
            rx_hang >= rect.right(),
            "expected hanging `，` ink past rect.right() ({}): got {rx_hang}",
            rect.right()
        );

        // 4. Kerning from FontFaceEngine shifts `AV` closer than unkerned FallbackFont.
        struct KernFace;
        impl FontFaceEngine for KernFace {
            fn advance(&self, ch: char, px: f32) -> f32 {
                FontFaceEngine::advance(&FallbackFont, ch, px)
            }
            fn metrics(&self, px: f32) -> FontMetrics {
                FontFaceEngine::metrics(&FallbackFont, px)
            }
            fn rasterize(&self, ch: char, px: f32) -> Option<GlyphBitmap> {
                FontFaceEngine::rasterize(&FallbackFont, ch, px)
            }
            fn kerning(&self, left: char, right: char, px: f32) -> f32 {
                if left == 'A' && right == 'V' {
                    -0.25 * px
                } else {
                    0.0
                }
            }
        }
        impl GlyphMeasurer for KernFace {
            fn advance(&self, ch: char, font_size: f32) -> f32 {
                FontFaceEngine::advance(self, ch, font_size)
            }
            fn kerning(&self, left: char, right: char, font_size: f32) -> f32 {
                FontFaceEngine::kerning(self, left, right, font_size)
            }
        }

        let mut kern_fonts = FontRegistry::new_fallback();
        kern_fonts.set_sans(std::sync::Arc::new(KernFace));
        let page_kern = paginate("AV", &cfg_comp, &KernFace);
        let page_nokern = paginate("AV", &cfg_comp, &FallbackFont);
        s_comp.clear(Gray::WHITE);
        s_uncomp.clear(Gray::WHITE);
        s_comp.draw_text_page(
            rect,
            full_clip,
            "AV",
            &page_kern.pages[0],
            &cfg_comp,
            FontFamily::Sans,
            Gray::BLACK,
            &mut kern_fonts,
            1,
        );
        s_uncomp.draw_text_page(
            rect,
            full_clip,
            "AV",
            &page_nokern.pages[0],
            &cfg_comp,
            FontFamily::Sans,
            Gray::BLACK,
            &mut fonts,
            1,
        );
        let rx_kern = rightmost_ink_x(&s_comp, 10, 50).expect("kerned AV");
        let rx_nokern = rightmost_ink_x(&s_uncomp, 10, 50).expect("unkerned AV");
        assert!(
            rx_kern < rx_nokern - 3,
            "expected kerning to tighten AV: kern={rx_kern} nokern={rx_nokern}"
        );
    }

    #[test]
    fn downscale_blit_uses_triangle_filter_instead_of_nearest_neighbor_aliasing() {
        // 1px black/white checkerboard downscaled 2x should average to ~128 gray,
        // NOT drop all black or all white rows like nearest-neighbor sampling.
        let src_w = 64u32;
        let src_h = 64u32;
        let mut pixels = vec![0u8; (src_w * src_h) as usize];
        for y in 0..src_h {
            for x in 0..src_w {
                pixels[(y * src_w + x) as usize] = if (x + y) % 2 == 0 { 0 } else { 255 };
            }
        }
        let img = GrayImageRef::from_vec(pixels, src_w, src_h, 1, SurfaceClass::PhotoRaw);

        let mut fb = vec![255u8; 32 * 32];
        let mut surf = PhysicalSurface::new(&mut fb, 32, 32, 32, Rotation::Deg0, false);
        let dst = RectI32::new(0, 0, 32, 32);
        let crop = RectI32::new(0, 0, 64, 64);
        surf.blit_image(dst, crop, dst, &img);

        let center = surf.get_luma(16, 16).unwrap();
        assert!(
            (96..=160).contains(&center),
            "expected filtered mid-gray (~128) on 2x checkerboard downscale, got {center}"
        );
    }

    #[test]
    fn rich_text_page_renders_highlight_band_and_underline_decorations() {
        use crate::font::FallbackFont;
        use kindle_text_layout::paginate;

        let mut fonts = FontRegistry::new_fallback();
        let text = "Hello World";
        let cfg = LayoutConfig {
            width: 240.0,
            height: 80.0,
            font_size: 20.0,
            first_line_indent_em: 0.0,
            justify: false,
            ..LayoutConfig::default()
        };
        let doc = paginate(text, &cfg, &FallbackFont);
        let spans = [RichTextSpan::new(
            0,
            5,
            TextSpanStyle {
                bold: true,
                underline: true,
                dashed_underline: false,
                highlight_bg: Some(Gray(0xD0)),
                fg_override: None,
            },
        )];

        let mut fb = vec![0u8; 260 * 100];
        let mut surf = PhysicalSurface::new(&mut fb, 260, 100, 260, Rotation::Deg0, false);
        surf.clear(Gray::WHITE);
        let rect = RectI32::new(10, 10, 240, 80);
        surf.draw_text_page_styled(
            rect,
            surf.bounds(),
            text,
            &doc.pages[0],
            &cfg,
            FontFamily::Sans,
            Gray::BLACK,
            &spans,
            &mut fonts,
            1,
        );

        // Highlight background (`0xD0`) must appear inside "Hello" band (x=10..60).
        let mut has_highlight = false;
        let mut has_underline = false;
        let metrics = fonts.metrics(FontFamily::Sans, 20.0);
        let baseline_y = rect.y + (doc.pages[0].lines[0].y).round() as i32 + metrics.ascent.round() as i32;
        let underline_y = baseline_y + (metrics.descent.ceil() as i32 / 2).max(1);

        for y in rect.y..(rect.y + 30) {
            for x in rect.x..(rect.x + 50) {
                if surf.get_luma(x, y) == Some(0xD0) {
                    has_highlight = true;
                }
            }
        }
        for x in rect.x..(rect.x + 40) {
            if surf.get_luma(x, underline_y) == Some(0x00) {
                has_underline = true;
            }
        }
        assert!(has_highlight, "expected highlight band behind styled span");
        assert!(has_underline, "expected solid underline beneath styled span");
    }
}
