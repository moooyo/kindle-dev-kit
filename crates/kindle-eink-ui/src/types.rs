//! Core value types, styling primitives, geometry helpers, and E-ink surface
//! classification shared across the `kindle-eink-ui` crate.

use std::sync::Arc;

use kindle_hw::epdc::FrameRenderSpec;
use kindle_hw::refresh::{PhysicalRect, SwipeDirection};

/// Canonical 8-bit grayscale luma (`0 = black ink`, `255 = white paper`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Gray(pub u8);

impl Gray {
    pub const BLACK: Self = Self(0x00);
    pub const WHITE: Self = Self(0xFF);

    /// Return `true` iff this tone is strictly binary (`0x00` or `0xFF`) and
    /// therefore safe for direct monochrome `DU` waveform updates.
    #[inline]
    pub const fn is_binary(self) -> bool {
        self.0 == 0x00 || self.0 == 0xFF
    }

    #[inline]
    pub const fn luma(self) -> u8 {
        self.0
    }

    #[inline]
    pub const fn inverted(self) -> Self {
        Self(!self.0)
    }

    /// Classify this solid tone into [`SurfaceClass::Binary`] or
    /// [`SurfaceClass::UiGray`].
    #[inline]
    pub const fn surface_class(self) -> SurfaceClass {
        if self.is_binary() {
            SurfaceClass::Binary
        } else {
            SurfaceClass::UiGray
        }
    }
}

/// Hardware E-ink content class used by tile diffing and EPDC waveform
/// arbitration to prevent grayscale artifacts on binary-only waveforms.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum SurfaceClass {
    /// Strictly `0x00` / `0xFF` pixels eligible for fast `DU` updates.
    #[default]
    Binary = 0,
    /// Anti-aliased typography, monochrome icons, and UI chrome grayscale.
    UiGray = 1,
    /// Photographic or manga/book-cover raster imagery requiring `>= GC16` and
    /// 4-pixel-aligned EPDC update regions.
    PhotoRaw = 2,
}

/// Application-level refresh intent fed into the waveform arbitrator.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RefreshIntent {
    /// Automatically choose the lightest safe waveform for the dirty region.
    #[default]
    Auto,
    /// Immediate binary press feedback (routes to `DU` when strictly binary).
    FastPress,
    /// Interactive fast-burst UI update (`A2` with hardware force-monochrome
    /// thresholding on `UiGray`/`Binary`, concurrent `GL16` on `PhotoRaw`) for
    /// shelf/list/TOC pagination, touch keyboard typing, and slider/tab controls.
    /// [`crate::EventLoopCore`] automatically debounces and fires a silent
    /// non-flashing `GL16` refinement pass over all touched `UiGray` regions
    /// once interaction pauses (`FAST_UI_REFINE_DELAY_MS`).
    /// Never used for reading page turns.
    FastUi,
    /// Standard UI navigation or chrome update.
    UiNormal,
    /// Reader page turn with optional hardware swipe animation direction.
    PageTurn { swipe: Option<SwipeDirection> },
    /// Fast non-flashing 16-level grayscale reader page turn (`GL16`, never
    /// `DU`/`A2`, still 4px-aligned on `PhotoRaw`), selected automatically when
    /// `RefreshPreset::Fast` is active.
    FastPageTurn,
    /// Non-flashing per-region concurrent first screen breaking the ~365ms
    /// `GC16` CleanFlash wall on MTK EPDC hardware:
    /// - `Binary` bands submit first via `A2` (~110-125ms).
    /// - `PhotoRaw` bands submit concurrently via 4px-aligned non-flashing
    ///   `GL16` (~295-307ms, never `DU`/`A2`).
    /// - `UiGray` bands submit via `A2` with hardware force-monochrome when
    ///   `fast_text` is `true` (followed by an automatic 180ms silent `GL16`
    ///   refinement pass in `EventLoopCore`) or `GL16` when `fast_text` is `false`.
    FastFirstScreen { fast_text: bool },
    /// Explicit full-quality flashing refresh (`GC16` flashing) to clear ghosting.
    CleanFlash,
}

/// Reference-counted 8-bit grayscale image handle hashed by pointer identity
/// and monotonic `generation` rather than scanning pixel bytes.
#[derive(Clone, Debug)]
pub struct GrayImageRef {
    pub pixels: Arc<[u8]>,
    pub width: u32,
    pub height: u32,
    pub generation: u64,
    pub class: SurfaceClass,
    pub preencoded_spec: Option<FrameRenderSpec>,
}

impl GrayImageRef {
    /// Create a new [`GrayImageRef`] from an `Arc<[u8]>` buffer.
    pub fn new(
        pixels: Arc<[u8]>,
        width: u32,
        height: u32,
        generation: u64,
        class: SurfaceClass,
    ) -> Self {
        Self {
            pixels,
            width,
            height,
            generation,
            class,
            preencoded_spec: None,
        }
    }

    /// Create a new [`GrayImageRef`] from an owned `Vec<u8>`.
    pub fn from_vec(
        pixels: Vec<u8>,
        width: u32,
        height: u32,
        generation: u64,
        class: SurfaceClass,
    ) -> Self {
        Self::new(Arc::from(pixels), width, height, generation, class)
    }

    /// Create a pre-encoded [`GrayImageRef`] matching a native EPDC
    /// [`FrameRenderSpec`] for zero-copy framebuffer blitting.
    pub fn from_preencoded(
        pixels: Arc<[u8]>,
        spec: FrameRenderSpec,
        generation: u64,
        class: SurfaceClass,
    ) -> Self {
        Self {
            pixels,
            width: spec.width,
            height: spec.height,
            generation,
            class,
            preencoded_spec: Some(spec),
        }
    }

    /// Return `true` iff dimensions are non-zero and match `pixels.len()`.
    #[inline]
    pub fn is_valid(&self) -> bool {
        let Some(expected) = (self.width as usize).checked_mul(self.height as usize) else {
            return false;
        };
        self.width > 0 && self.height > 0 && self.pixels.len() == expected
    }

    /// Stable buffer address used alongside `generation` for O(1) tile hashing.
    #[inline]
    pub fn identity_ptr(&self) -> usize {
        self.pixels.as_ptr() as usize
    }
}

/// Render a square boolean QR module matrix (`side * side`, `true` = black module)
/// into a strictly binary [`GrayImageRef`] (`SurfaceClass::Binary`) with a pure
/// white quiet zone suitable for crisp zero-moiré E-ink display.
pub fn render_qr_image_gray8(
    modules: &[bool],
    side: u32,
    module_px: u32,
    quiet_modules: u32,
    generation: u64,
) -> Result<GrayImageRef, kindle_imaging::ImagingError> {
    let (pixels, out_side) =
        kindle_imaging::render_qr_matrix_gray8(modules, side, module_px, quiet_modules)?;
    Ok(GrayImageRef::from_vec(
        pixels,
        out_side,
        out_side,
        generation,
        SurfaceClass::Binary,
    ))
}

/// Byte-range rich-text decoration applied atop a [`kindle_text_layout::LaidOutPage`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct TextSpanStyle {
    /// Render glyphs with bold weight (dedicated bold face or synthetic bold).
    pub bold: bool,
    /// Draw a solid monochrome underline beneath the span (e.g. links or notes).
    pub underline: bool,
    /// Draw a dashed monochrome underline beneath the span (e.g. community thoughts).
    pub dashed_underline: bool,
    /// Optional light highlight band painted behind glyphs (e.g. `Gray(0xE0)`).
    pub highlight_bg: Option<Gray>,
    /// Optional foreground ink color override for this span.
    pub fg_override: Option<Gray>,
}

/// Styled UTF-8 byte range `[byte_start, byte_end)` inside a `TextPage` source.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct RichTextSpan {
    pub byte_start: usize,
    pub byte_end: usize,
    pub style: TextSpanStyle,
}

impl RichTextSpan {
    #[inline]
    pub const fn new(byte_start: usize, byte_end: usize, style: TextSpanStyle) -> Self {
        Self {
            byte_start,
            byte_end,
            style,
        }
    }

    #[inline]
    pub const fn contains_byte(&self, byte_offset: usize) -> bool {
        byte_offset >= self.byte_start && byte_offset < self.byte_end
    }
}

/// Inline image slot anchored inside a `TextPage` in logical page coordinates.
#[derive(Clone, Debug)]
pub struct InlineImageSlot {
    pub rect: RectI32,
    pub image: GrayImageRef,
    pub fit: ImageFit,
}

/// Dimension sizing constraint in logical pixels.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Size {
    #[default]
    Fit,
    Fixed(u16),
    Flex(u16),
    Min(u16),
    Max(u16),
}

/// Four-sided padding or inset in logical pixels.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Edges {
    pub top: u16,
    pub right: u16,
    pub bottom: u16,
    pub left: u16,
}

impl Edges {
    pub const ZERO: Self = Self {
        top: 0,
        right: 0,
        bottom: 0,
        left: 0,
    };

    #[inline]
    pub const fn all(value: u16) -> Self {
        Self {
            top: value,
            right: value,
            bottom: value,
            left: value,
        }
    }

    #[inline]
    pub const fn vh(vertical: u16, horizontal: u16) -> Self {
        Self {
            top: vertical,
            right: horizontal,
            bottom: vertical,
            left: horizontal,
        }
    }

    #[inline]
    pub const fn new(top: u16, right: u16, bottom: u16, left: u16) -> Self {
        Self {
            top,
            right,
            bottom,
            left,
        }
    }

    #[inline]
    pub const fn horizontal(self) -> i32 {
        self.left as i32 + self.right as i32
    }

    #[inline]
    pub const fn vertical(self) -> i32 {
        self.top as i32 + self.bottom as i32
    }
}

/// Cross-axis alignment inside stack and panel containers.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
    Stretch,
}

/// Main-axis distribution inside stack containers.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
    SpaceBetween,
}

/// Horizontal text alignment within a text bounding box.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Image fitting mode inside an image layout box.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ImageFit {
    #[default]
    Contain,
    Cover,
    Stretch,
    Original,
}

/// Logical font family selector resolved by [`crate::font::FontRegistry`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum FontFamily {
    #[default]
    Sans,
    Serif,
}

/// Normalized reflowable EMR ink stroke overlay anchored to a [`TextPagePayload`]
/// rectangle (`x_norm`, `y_norm` in `[0..=65535]` projected onto the page bounds).
#[derive(Clone, Debug, PartialEq)]
pub struct InkStrokeOverlay {
    pub is_eraser: bool,
    pub width_px: f32,
    pub points: Arc<[(u16, u16, u16)]>,
}

/// Immediate visual feedback style applied while a touch target is pressed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PressStyle {
    #[default]
    None,
    /// Invert to strictly binary black fill / white ink (`SurfaceClass::Binary`)
    /// for instant `DU` press confirmation.
    InvertBinary,
}

/// Container and leaf layout parameters in logical pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayoutStyle {
    pub width: Size,
    pub height: Size,
    pub padding: Edges,
    pub gap: u16,
    pub align: Align,
    pub justify: Justify,
}

impl Default for LayoutStyle {
    fn default() -> Self {
        Self {
            width: Size::Fit,
            height: Size::Fit,
            padding: Edges::ZERO,
            gap: 0,
            align: Align::Start,
            justify: Justify::Start,
        }
    }
}

impl LayoutStyle {
    pub const fn fill() -> Self {
        Self {
            width: Size::Flex(1),
            height: Size::Flex(1),
            padding: Edges::ZERO,
            gap: 0,
            align: Align::Stretch,
            justify: Justify::Start,
        }
    }

    pub const fn fill_width() -> Self {
        Self {
            width: Size::Flex(1),
            height: Size::Fit,
            padding: Edges::ZERO,
            gap: 0,
            align: Align::Start,
            justify: Justify::Start,
        }
    }

    pub const fn fixed(width: u16, height: u16) -> Self {
        Self {
            width: Size::Fixed(width),
            height: Size::Fixed(height),
            padding: Edges::ZERO,
            gap: 0,
            align: Align::Start,
            justify: Justify::Start,
        }
    }

    pub const fn with_width(mut self, width: Size) -> Self {
        self.width = width;
        self
    }

    pub const fn with_height(mut self, height: Size) -> Self {
        self.height = height;
        self
    }

    pub const fn with_padding(mut self, padding: Edges) -> Self {
        self.padding = padding;
        self
    }

    pub const fn with_gap(mut self, gap: u16) -> Self {
        self.gap = gap;
        self
    }

    pub const fn with_align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    pub const fn with_justify(mut self, justify: Justify) -> Self {
        self.justify = justify;
        self
    }
}

/// Visual styling for [`crate::arena::Ui::panel`] containers, including native
/// crisp dashed borders for E-ink selection/placeholder frames.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BoxStyle {
    pub bg: Option<Gray>,
    pub border: Option<Gray>,
    pub border_width: u16,
    pub border_dashed: bool,
    pub dash_len: u16,
    pub dash_gap: u16,
    pub radius: u16,
    pub surface_class: Option<SurfaceClass>,
}

impl BoxStyle {
    pub const fn solid(bg: Gray) -> Self {
        Self {
            bg: Some(bg),
            border: None,
            border_width: 0,
            border_dashed: false,
            dash_len: 6,
            dash_gap: 4,
            radius: 0,
            surface_class: None,
        }
    }

    pub const fn bordered(bg: Option<Gray>, border: Gray, border_width: u16) -> Self {
        Self {
            bg,
            border: Some(border),
            border_width,
            border_dashed: false,
            dash_len: 6,
            dash_gap: 4,
            radius: 0,
            surface_class: None,
        }
    }

    pub const fn dashed(bg: Option<Gray>, border: Gray, border_width: u16) -> Self {
        Self {
            bg,
            border: Some(border),
            border_width,
            border_dashed: true,
            dash_len: 8,
            dash_gap: 5,
            radius: 0,
            surface_class: None,
        }
    }

    pub const fn with_dash(mut self, dash_len: u16, dash_gap: u16) -> Self {
        self.dash_len = dash_len;
        self.dash_gap = dash_gap;
        self
    }

    pub const fn with_radius(mut self, radius: u16) -> Self {
        self.radius = radius;
        self
    }

    pub const fn with_dash_pattern(mut self, dash_len: u16, dash_gap: u16) -> Self {
        self.border_dashed = true;
        self.dash_len = dash_len;
        self.dash_gap = dash_gap;
        self
    }

    pub const fn with_surface_class(mut self, class: SurfaceClass) -> Self {
        self.surface_class = Some(class);
        self
    }
}

/// Typography styling for single-line and multi-line text nodes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextStyle {
    pub font: FontFamily,
    pub size_px: u16,
    pub color: Gray,
    pub align: TextAlign,
    pub max_lines: u16,
    pub ellipsis: bool,
    pub bold: bool,
    pub line_height_pct: u16,
    /// Optional character-index range `[start, end)` rendered in bold weight
    /// (used for C9 in-book search hit keyword emphasis per P14).
    pub bold_char_range: Option<(u16, u16)>,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            font: FontFamily::Sans,
            size_px: 18,
            color: Gray(0x11),
            align: TextAlign::Left,
            max_lines: 1,
            ellipsis: true,
            bold: false,
            line_height_pct: 135,
            bold_char_range: None,
        }
    }
}

impl TextStyle {
    pub const fn new(size_px: u16, color: Gray) -> Self {
        Self {
            font: FontFamily::Sans,
            size_px,
            color,
            align: TextAlign::Left,
            max_lines: 1,
            ellipsis: true,
            bold: false,
            line_height_pct: 135,
            bold_char_range: None,
        }
    }

    pub const fn with_bold_char_range(mut self, start: u16, end: u16) -> Self {
        self.bold_char_range = Some((start, end));
        self
    }

    pub const fn with_font(mut self, font: FontFamily) -> Self {
        self.font = font;
        self
    }

    pub const fn with_align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }

    pub const fn with_max_lines(mut self, max_lines: u16) -> Self {
        self.max_lines = max_lines;
        self
    }

    pub const fn with_bold(mut self, bold: bool) -> Self {
        self.bold = bold;
        self
    }

    pub const fn with_ellipsis(mut self, ellipsis: bool) -> Self {
        self.ellipsis = ellipsis;
        self
    }

    pub const fn with_line_height_pct(mut self, pct: u16) -> Self {
        self.line_height_pct = pct;
        self
    }

    #[inline]
    pub const fn line_height_px(self) -> i32 {
        let px = if self.size_px == 0 { 1 } else { self.size_px } as i32;
        let pct = if self.line_height_pct < 100 {
            100
        } else {
            self.line_height_pct
        } as i32;
        (px * pct + 50) / 100
    }
}

/// Signed 2D point in logical or physical pixels.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct PointI32 {
    pub x: i32,
    pub y: i32,
}

impl PointI32 {
    pub const ZERO: Self = Self { x: 0, y: 0 };

    #[inline]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// Signed integer rectangle with non-negative extents (`w >= 0`, `h >= 0`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct RectI32 {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl RectI32 {
    pub const ZERO: Self = Self {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };

    #[inline]
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            x,
            y,
            w: if w < 0 { 0 } else { w },
            h: if h < 0 { 0 } else { h },
        }
    }

    #[inline]
    pub const fn from_ltrb(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self::new(left, top, right.saturating_sub(left), bottom.saturating_sub(top))
    }

    #[inline]
    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.w)
    }

    #[inline]
    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.h)
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    #[inline]
    pub const fn area(self) -> u64 {
        if self.is_empty() {
            0
        } else {
            (self.w as u64) * (self.h as u64)
        }
    }

    #[inline]
    pub const fn contains(self, px: i32, py: i32) -> bool {
        !self.is_empty() && px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    #[inline]
    pub fn intersect(self, other: Self) -> Self {
        if self.is_empty() || other.is_empty() {
            return Self::ZERO;
        }
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        if x1 <= x0 || y1 <= y0 {
            Self::ZERO
        } else {
            Self::new(x0, y0, x1 - x0, y1 - y0)
        }
    }

    #[inline]
    pub fn union(self, other: Self) -> Self {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self.right().max(other.right());
        let y1 = self.bottom().max(other.bottom());
        Self::new(x0, y0, x1 - x0, y1 - y0)
    }

    #[inline]
    pub fn overlaps(self, other: Self) -> bool {
        !self.intersect(other).is_empty()
    }

    /// Expand this rectangle symmetrically around its center so its width and
    /// height are at least `(min_w, min_h)`, then clamp within `bounds`.
    pub fn expand_to_min_clamped(self, min_w: i32, min_h: i32, bounds: Self) -> Self {
        let target_w = self.w.max(min_w).min(bounds.w);
        let target_h = self.h.max(min_h).min(bounds.h);
        let cx = self.x + self.w / 2;
        let cy = self.y + self.h / 2;
        let mut x = cx - target_w / 2;
        let mut y = cy - target_h / 2;
        if x < bounds.x {
            x = bounds.x;
        }
        if y < bounds.y {
            y = bounds.y;
        }
        if x + target_w > bounds.right() {
            x = bounds.right() - target_w;
        }
        if y + target_h > bounds.bottom() {
            y = bounds.bottom() - target_h;
        }
        Self::new(x, y, target_w, target_h)
    }

    /// Scale all coordinates and extents by an integer scale factor.
    #[inline]
    pub const fn scale(self, factor: u32) -> Self {
        let f = factor as i32;
        Self {
            x: self.x.saturating_mul(f),
            y: self.y.saturating_mul(f),
            w: self.w.saturating_mul(f),
            h: self.h.saturating_mul(f),
        }
    }

    #[inline]
    pub const fn to_physical_rect(self) -> PhysicalRect {
        PhysicalRect {
            x: self.x,
            y: self.y,
            width: if self.w <= 0 { 0 } else { self.w as u32 },
            height: if self.h <= 0 { 0 } else { self.h as u32 },
        }
    }

    #[inline]
    pub const fn from_physical_rect(rect: PhysicalRect) -> Self {
        Self::new(rect.x, rect.y, rect.width as i32, rect.height as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gray_binary_and_surface_class_ordering() {
        assert!(Gray::BLACK.is_binary());
        assert!(Gray::WHITE.is_binary());
        assert!(!Gray(0x11).is_binary());
        assert!(!Gray(0x80).is_binary());
        assert_eq!(Gray::BLACK.surface_class(), SurfaceClass::Binary);
        assert_eq!(Gray(0x66).surface_class(), SurfaceClass::UiGray);
        assert!(SurfaceClass::Binary < SurfaceClass::UiGray);
        assert!(SurfaceClass::UiGray < SurfaceClass::PhotoRaw);
    }

    #[test]
    fn rect_expand_to_min_clamped_enforces_touch_floor() {
        let viewport = RectI32::new(0, 0, 632, 840);
        let small_corner = RectI32::new(4, 6, 20, 20);
        let expanded = small_corner.expand_to_min_clamped(48, 48, viewport);
        assert_eq!(expanded.w, 48);
        assert_eq!(expanded.h, 48);
        assert_eq!(expanded.x, 0);
        assert_eq!(expanded.y, 0);

        let bottom_right = RectI32::new(620, 825, 10, 10);
        let expanded_br = bottom_right.expand_to_min_clamped(48, 48, viewport);
        assert_eq!(expanded_br, RectI32::new(584, 792, 48, 48));
    }
}
