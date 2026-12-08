//! Pure-Rust, zero-`unsafe`, hard-bounded analytic scanline glyph rasterizer
//! with size-adaptive E-ink stem-darkening gamma LUT.

use std::fmt;

/// Maximum allowed glyph mask width or height in pixels.
pub const MAX_EDGE: u32 = 512;
/// Maximum flattened line segments permitted per glyph outline.
pub const MAX_SEGMENTS: usize = 16_384;
/// Maximum recursive De Casteljau subdivision depth for Bezier curves.
pub const MAX_SUBDIV_DEPTH: u8 = 8;
/// Curve flatness tolerance in pixels.
pub const FLATNESS_PX: f32 = 0.2;

/// Font-family-aware E-ink stem-darkening profile.
///
/// Songti / Serif faces carry thinner horizontal hairlines and delicate serif
/// brackets that fade disproportionately on 16-level E-ink panels at small
/// sizes, so [`StemDarkeningProfile::Serif`] applies slightly stronger gamma
/// darkening over a wider size taper than [`StemDarkeningProfile::Sans`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum StemDarkeningProfile {
    /// Default Sans/Heiti profile (`gamma = 0.76` at `<= 28px`, linear taper
    /// to `1.0` at `>= 38px`).
    #[default]
    Sans,
    /// Serif/Songti profile (`gamma = 0.68` at `<= 30px`, linear taper to
    /// `1.0` at `>= 42px`) preserving fine hairlines at small sizes.
    Serif,
    /// Identity linear coverage (`gamma = 1.0`, no stem darkening).
    None,
}

impl StemDarkeningProfile {
    #[inline]
    pub const fn from_is_serif(is_serif: bool) -> Self {
        if is_serif { Self::Serif } else { Self::Sans }
    }
}

/// Compute the font-family-aware E-ink stem-darkening lookup table mapping raw
/// linear coverage (`0..=255`) to E-ink-tuned alpha coverage (`0..=255`).
pub fn eink_gamma_lut_profile(px: f32, profile: StemDarkeningProfile) -> [u8; 256] {
    let gamma = match profile {
        StemDarkeningProfile::None => 1.0_f32,
        StemDarkeningProfile::Sans => {
            if !px.is_finite() || px <= 28.0 {
                0.76_f32
            } else if px >= 38.0 {
                1.0_f32
            } else {
                let t = (px - 28.0) / 10.0;
                0.76 + (1.0 - 0.76) * t
            }
        }
        StemDarkeningProfile::Serif => {
            if !px.is_finite() || px <= 30.0 {
                0.68_f32
            } else if px >= 42.0 {
                1.0_f32
            } else {
                let t = (px - 30.0) / 12.0;
                0.68 + (1.0 - 0.68) * t
            }
        }
    };

    let mut lut = [0u8; 256];
    lut[0] = 0;
    lut[255] = 255;
    if (gamma - 1.0).abs() < 1e-6 {
        for (i, slot) in lut.iter_mut().enumerate().take(255).skip(1) {
            *slot = i as u8;
        }
    } else {
        for (i, slot) in lut.iter_mut().enumerate().take(255).skip(1) {
            let norm = (i as f32) / 255.0;
            let mapped = (norm.powf(gamma) * 255.0).round().clamp(0.0, 255.0) as u8;
            *slot = mapped;
        }
    }
    lut
}

/// Compute the font-family-aware E-ink stem-darkening LUT (`is_serif = true`
/// selects [`StemDarkeningProfile::Serif`], `false` selects
/// [`StemDarkeningProfile::Sans`]).
#[inline]
pub fn eink_gamma_lut_for(px: f32, is_serif: bool) -> [u8; 256] {
    eink_gamma_lut_profile(px, StemDarkeningProfile::from_is_serif(is_serif))
}

/// Compute the size-adaptive E-ink stem-darkening lookup table mapping raw
/// linear coverage (`0..=255`) to E-ink-tuned alpha coverage (`0..=255`).
///
/// - `px <= 28.0`: `gamma = 0.76` (boosts mid-coverage so thin stems stay crisp)
/// - `29.0..=37.0`: linear taper from `0.76` toward `1.0`
/// - `px >= 38.0`: `gamma = 1.0` (identity)
#[inline]
pub fn eink_gamma_lut(px: f32) -> [u8; 256] {
    eink_gamma_lut_for(px, false)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RasterError {
    TooManySegments,
    OversizedGlyph { width: u32, height: u32 },
    InvalidCoordinates,
}

impl fmt::Display for RasterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManySegments => {
                write!(f, "outline exceeded maximum of {MAX_SEGMENTS} segments")
            }
            Self::OversizedGlyph { width, height } => {
                write!(
                    f,
                    "glyph bounds {width}x{height} exceed MAX_EDGE ({MAX_EDGE})"
                )
            }
            Self::InvalidCoordinates => f.write_str("outline contained non-finite coordinates"),
        }
    }
}

impl std::error::Error for RasterError {}

/// Tightly bounded analytic alpha mask produced by [`BoundedRasterizer`].
///
/// Coordinates use a Y-down pixel grid relative to the glyph origin `(0, 0)`:
/// `left` is the horizontal offset of the left bitmap edge, and `top` is the
/// vertical offset of the top bitmap edge (typically negative above the baseline).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RasterizedMask {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub alpha: Vec<u8>,
}

#[derive(Clone, Copy, Debug)]
struct Segment {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

/// Hard-bounded pure-Rust analytic scanline rasterizer (zero `unsafe`).
///
/// Operates in Y-down pixel coordinates. Callers feeding Y-up font outlines
/// (such as OpenType / `skrifa`) should negate `y` before calling the pen
/// methods.
#[derive(Clone, Debug, Default)]
pub struct BoundedRasterizer {
    segments: Vec<Segment>,
    contour_start: Option<(f32, f32)>,
    current: Option<(f32, f32)>,
    error: Option<RasterError>,
}

impl BoundedRasterizer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.segments.clear();
        self.contour_start = None;
        self.current = None;
        self.error = None;
    }

    pub fn segment_count(&self) -> usize {
        self.segments.len()
    }

    pub fn error(&self) -> Option<RasterError> {
        self.error
    }

    #[inline]
    fn check_point(&mut self, x: f32, y: f32) -> bool {
        if self.error.is_some() {
            return false;
        }
        if !x.is_finite() || !y.is_finite() {
            self.error = Some(RasterError::InvalidCoordinates);
            return false;
        }
        true
    }

    #[inline]
    fn push_segment(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        if self.error.is_some() {
            return;
        }
        if (x0 - x1).abs() < 1e-6 && (y0 - y1).abs() < 1e-6 {
            return;
        }
        if self.segments.len() >= MAX_SEGMENTS {
            self.error = Some(RasterError::TooManySegments);
            return;
        }
        self.segments.push(Segment { x0, y0, x1, y1 });
    }

    pub fn move_to(&mut self, x: f32, y: f32) {
        if !self.check_point(x, y) {
            return;
        }
        if let (Some((cx, cy)), Some((sx, sy))) = (self.current, self.contour_start) {
            self.push_segment(cx, cy, sx, sy);
        }
        self.contour_start = Some((x, y));
        self.current = Some((x, y));
    }

    pub fn line_to(&mut self, x: f32, y: f32) {
        if !self.check_point(x, y) {
            return;
        }
        if let Some((cx, cy)) = self.current {
            self.push_segment(cx, cy, x, y);
            self.current = Some((x, y));
        } else {
            self.contour_start = Some((x, y));
            self.current = Some((x, y));
        }
    }

    pub fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        if !self.check_point(cx, cy) || !self.check_point(x, y) {
            return;
        }
        let Some((x0, y0)) = self.current else {
            self.move_to(x, y);
            return;
        };
        self.flatten_quad(x0, y0, cx, cy, x, y, 0);
        self.current = Some((x, y));
    }

    pub fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        if !self.check_point(cx0, cy0) || !self.check_point(cx1, cy1) || !self.check_point(x, y) {
            return;
        }
        let Some((x0, y0)) = self.current else {
            self.move_to(x, y);
            return;
        };
        self.flatten_cubic(x0, y0, cx0, cy0, cx1, cy1, x, y, 0);
        self.current = Some((x, y));
    }

    pub fn close(&mut self) {
        if self.error.is_some() {
            return;
        }
        if let (Some((cx, cy)), Some((sx, sy))) = (self.current, self.contour_start) {
            self.push_segment(cx, cy, sx, sy);
            self.current = Some((sx, sy));
        }
        self.contour_start = None;
        self.current = None;
    }

    #[allow(clippy::too_many_arguments)]
    fn flatten_quad(
        &mut self,
        x0: f32,
        y0: f32,
        cx: f32,
        cy: f32,
        x1: f32,
        y1: f32,
        depth: u8,
    ) {
        if self.error.is_some() {
            return;
        }
        // Wang / midpoint flatness bound for quadratic Bezier:
        // max deviation from chord <= 0.5 * |0.5*(P0 + P1) - C|
        let dx = 0.5 * (x0 + x1) - cx;
        let dy = 0.5 * (y0 + y1) - cy;
        let err_sq = 0.25 * (dx * dx + dy * dy);
        if depth >= MAX_SUBDIV_DEPTH || err_sq <= FLATNESS_PX * FLATNESS_PX {
            self.push_segment(x0, y0, x1, y1);
            return;
        }
        let m0x = 0.5 * (x0 + cx);
        let m0y = 0.5 * (y0 + cy);
        let m1x = 0.5 * (cx + x1);
        let m1y = 0.5 * (cy + y1);
        let mx = 0.5 * (m0x + m1x);
        let my = 0.5 * (m0y + m1y);
        self.flatten_quad(x0, y0, m0x, m0y, mx, my, depth + 1);
        self.flatten_quad(mx, my, m1x, m1y, x1, y1, depth + 1);
    }

    #[allow(clippy::too_many_arguments)]
    fn flatten_cubic(
        &mut self,
        x0: f32,
        y0: f32,
        cx0: f32,
        cy0: f32,
        cx1: f32,
        cy1: f32,
        x1: f32,
        y1: f32,
        depth: u8,
    ) {
        if self.error.is_some() {
            return;
        }
        // Cubic deviation bound against chord P0->P1 using standard 3/4 control-point metric.
        let ux = 3.0 * cx0 - 2.0 * x0 - x1;
        let uy = 3.0 * cy0 - 2.0 * y0 - y1;
        let vx = 3.0 * cx1 - 2.0 * x1 - x0;
        let vy = 3.0 * cy1 - 2.0 * y1 - y0;
        let err_sq = (ux * ux).max(vx * vx) + (uy * uy).max(vy * vy);
        let tol = 4.0 * FLATNESS_PX;
        if depth >= MAX_SUBDIV_DEPTH || err_sq <= tol * tol {
            self.push_segment(x0, y0, x1, y1);
            return;
        }
        let m01x = 0.5 * (x0 + cx0);
        let m01y = 0.5 * (y0 + cy0);
        let m12x = 0.5 * (cx0 + cx1);
        let m12y = 0.5 * (cy0 + cy1);
        let m23x = 0.5 * (cx1 + x1);
        let m23y = 0.5 * (cy1 + y1);
        let m012x = 0.5 * (m01x + m12x);
        let m012y = 0.5 * (m01y + m12y);
        let m123x = 0.5 * (m12x + m23x);
        let m123y = 0.5 * (m12y + m23y);
        let mx = 0.5 * (m012x + m123x);
        let my = 0.5 * (m012y + m123y);
        self.flatten_cubic(x0, y0, m01x, m01y, m012x, m012y, mx, my, depth + 1);
        self.flatten_cubic(mx, my, m123x, m123y, m23x, m23y, x1, y1, depth + 1);
    }

    /// Rasterize all accumulated contours into a tightly bounded alpha mask
    /// using exact analytic scanline area coverage and [`eink_gamma_lut`].
    pub fn rasterize(&mut self, px_size: f32) -> Result<RasterizedMask, RasterError> {
        self.rasterize_with_profile(px_size, StemDarkeningProfile::Sans)
    }

    /// Rasterize all accumulated contours using the specified font-family
    /// [`StemDarkeningProfile`].
    pub fn rasterize_with_profile(
        &mut self,
        px_size: f32,
        profile: StemDarkeningProfile,
    ) -> Result<RasterizedMask, RasterError> {
        if let Some(err) = self.error {
            return Err(err);
        }
        // Implicitly close any unclosed trailing contour.
        self.close();
        if let Some(err) = self.error {
            return Err(err);
        }
        if self.segments.is_empty() {
            return Ok(RasterizedMask {
                left: 0,
                top: 0,
                width: 0,
                height: 0,
                alpha: Vec::new(),
            });
        }

        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for seg in &self.segments {
            min_x = min_x.min(seg.x0).min(seg.x1);
            min_y = min_y.min(seg.y0).min(seg.y1);
            max_x = max_x.max(seg.x0).max(seg.x1);
            max_y = max_y.max(seg.y0).max(seg.y1);
        }

        if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
            return Err(RasterError::InvalidCoordinates);
        }

        let x0_f = min_x.floor();
        let y0_f = min_y.floor();
        let x1_f = max_x.ceil();
        let y1_f = max_y.ceil();
        let w_f = x1_f - x0_f;
        let h_f = y1_f - y0_f;

        if w_f <= 0.0 || h_f <= 0.0 {
            return Ok(RasterizedMask {
                left: 0,
                top: 0,
                width: 0,
                height: 0,
                alpha: Vec::new(),
            });
        }
        if w_f > MAX_EDGE as f32 || h_f > MAX_EDGE as f32 {
            return Err(RasterError::OversizedGlyph {
                width: w_f.min(u32::MAX as f32) as u32,
                height: h_f.min(u32::MAX as f32) as u32,
            });
        }

        let width = w_f as u32;
        let height = h_f as u32;
        let left = x0_f as i32;
        let top = y0_f as i32;

        let stride = (width as usize) + 1;
        let mut accum = vec![0.0_f32; (height as usize) * stride];

        for seg in &self.segments {
            let mut ax = seg.x0 - x0_f;
            let mut ay = seg.y0 - y0_f;
            let mut bx = seg.x1 - x0_f;
            let mut by = seg.y1 - y0_f;

            let dy_total = by - ay;
            if dy_total.abs() < 1e-7 {
                continue;
            }
            let dir = if dy_total > 0.0 {
                1.0_f32
            } else {
                std::mem::swap(&mut ax, &mut bx);
                std::mem::swap(&mut ay, &mut by);
                -1.0_f32
            };

            let dx_dy = (bx - ax) / (by - ay);
            let row_start = (ay.floor() as i32).max(0) as usize;
            let row_end = ((by.ceil() as i32).min(height as i32)).max(0) as usize;

            for row in row_start..row_end {
                let ry0 = row as f32;
                let ry1 = (row + 1) as f32;
                let sy0 = ay.max(ry0);
                let sy1 = by.min(ry1);
                let h = sy1 - sy0;
                if h <= 1e-7 {
                    continue;
                }
                let sx0 = ax + (sy0 - ay) * dx_dy;
                let sx1 = ax + (sy1 - ay) * dx_dy;
                let row_off = row * stride;

                let (lx, rx) = if sx0 <= sx1 { (sx0, sx1) } else { (sx1, sx0) };
                let ix0 = (lx.floor() as i32).clamp(0, width as i32) as usize;
                let ix1 = (rx.floor() as i32).clamp(0, width as i32) as usize;

                if ix0 == ix1 {
                    let mid_x = 0.5 * (lx + rx);
                    let area = dir * h * ((ix0 as f32 + 1.0) - mid_x).clamp(0.0, 1.0);
                    if ix0 < width as usize {
                        accum[row_off + ix0] += area;
                        accum[row_off + ix0 + 1] += dir * h - area;
                    }
                } else {
                    // Segment spans multiple pixel columns on this scanline.
                    let span_x = rx - lx;
                    let inv_span = 1.0 / span_x;
                    let mut prev_x = lx;
                    let mut prev_y_frac = 0.0_f32;
                    for col in ix0..=ix1 {
                        let next_x = rx.min((col + 1) as f32);
                        let next_y_frac = ((next_x - lx) * inv_span).clamp(0.0, 1.0);
                        let sub_h = h * (next_y_frac - prev_y_frac);
                        if sub_h > 0.0 && col < width as usize {
                            let mid_x = 0.5 * (prev_x + next_x);
                            let area = dir * sub_h * ((col as f32 + 1.0) - mid_x).clamp(0.0, 1.0);
                            accum[row_off + col] += area;
                            accum[row_off + col + 1] += dir * sub_h - area;
                        }
                        prev_x = next_x;
                        prev_y_frac = next_y_frac;
                    }
                }
            }
        }

        let lut = eink_gamma_lut_profile(px_size, profile);
        let mut alpha = vec![0u8; (width as usize) * (height as usize)];
        for row in 0..(height as usize) {
            let row_off = row * stride;
            let dst_off = row * (width as usize);
            let mut running = 0.0_f32;
            for col in 0..(width as usize) {
                running += accum[row_off + col];
                let cov = running.abs().min(1.0);
                let raw = (cov * 255.0 + 0.5) as usize;
                alpha[dst_off + col] = lut[raw.min(255)];
            }
        }

        Ok(RasterizedMask {
            left,
            top,
            width,
            height,
            alpha,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eink_gamma_lut_darkens_small_sizes_and_tapers_to_identity() {
        let small = eink_gamma_lut(20.0);
        let border = eink_gamma_lut(28.0);
        let mid = eink_gamma_lut(33.0);
        let large = eink_gamma_lut(38.0);
        let huge = eink_gamma_lut(64.0);

        assert_eq!(small[0], 0);
        assert_eq!(small[255], 255);
        assert_eq!(small, border);
        // Mid-tone coverage is boosted (darkened) at <=28px.
        assert!(small[128] > 145, "expected stem darkening, got {}", small[128]);
        assert!(small[128] > mid[128]);
        assert!(mid[128] > large[128]);
        assert_eq!(large[128], 128);
        assert_eq!(large, huge);
    }

    #[test]
    fn serif_stem_darkening_is_stronger_than_sans_at_small_sizes_and_tapers_cleanly() {
        let sans_small = eink_gamma_lut_for(22.0, false);
        let serif_small = eink_gamma_lut_for(22.0, true);
        let sans_mid = eink_gamma_lut_for(34.0, false);
        let serif_mid = eink_gamma_lut_for(34.0, true);
        let serif_large = eink_gamma_lut_for(42.0, true);
        let identity = eink_gamma_lut_profile(22.0, StemDarkeningProfile::None);

        assert_eq!(sans_small, eink_gamma_lut(22.0));
        assert_eq!(serif_small[0], 0);
        assert_eq!(serif_small[255], 255);
        assert_eq!(identity[128], 128);
        assert!(
            serif_small[128] > sans_small[128],
            "expected stronger Serif darkening ({}) > Sans ({})",
            serif_small[128],
            sans_small[128]
        );
        assert!(
            serif_mid[128] > sans_mid[128],
            "expected Serif mid-size darkening ({}) > Sans ({})",
            serif_mid[128],
            sans_mid[128]
        );
        assert_eq!(serif_large[128], 128);

        // Verify a thin sub-pixel horizontal hairline renders darker with Serif profile.
        let mut r_sans = BoundedRasterizer::new();
        r_sans.move_to(0.0, 0.25);
        r_sans.line_to(8.0, 0.25);
        r_sans.line_to(8.0, 0.75);
        r_sans.line_to(0.0, 0.75);
        r_sans.close();
        let mask_sans = r_sans
            .rasterize_with_profile(22.0, StemDarkeningProfile::Sans)
            .expect("sans hairline");

        let mut r_serif = BoundedRasterizer::new();
        r_serif.move_to(0.0, 0.25);
        r_serif.line_to(8.0, 0.25);
        r_serif.line_to(8.0, 0.75);
        r_serif.line_to(0.0, 0.75);
        r_serif.close();
        let mask_serif = r_serif
            .rasterize_with_profile(22.0, StemDarkeningProfile::Serif)
            .expect("serif hairline");

        assert!(mask_serif.alpha[0] > mask_sans.alpha[0]);
    }

    #[test]
    fn rasterizer_fills_unit_square_accurately() {
        let mut r = BoundedRasterizer::new();
        r.move_to(2.0, 3.0);
        r.line_to(12.0, 3.0);
        r.line_to(12.0, 13.0);
        r.line_to(2.0, 13.0);
        r.close();

        let mask = r.rasterize(40.0).expect("valid square");
        assert_eq!((mask.left, mask.top, mask.width, mask.height), (2, 3, 10, 10));
        assert!(mask.alpha.iter().all(|&a| a == 255));
    }

    #[test]
    fn rasterizer_rejects_oversized_degenerate_and_segment_overflow_inputs() {
        let mut oversized = BoundedRasterizer::new();
        oversized.move_to(0.0, 0.0);
        oversized.line_to(600.0, 0.0);
        oversized.line_to(600.0, 10.0);
        oversized.close();
        assert!(matches!(
            oversized.rasterize(24.0),
            Err(RasterError::OversizedGlyph { .. })
        ));

        let mut nan_outline = BoundedRasterizer::new();
        nan_outline.move_to(f32::NAN, 0.0);
        assert_eq!(nan_outline.rasterize(24.0), Err(RasterError::InvalidCoordinates));

        let mut too_many = BoundedRasterizer::new();
        too_many.move_to(0.0, 0.0);
        for i in 0..=MAX_SEGMENTS {
            too_many.line_to((i % 10) as f32 + 1.0, ((i / 10) % 10) as f32 + 1.0);
        }
        assert_eq!(too_many.rasterize(24.0), Err(RasterError::TooManySegments));
    }
}
