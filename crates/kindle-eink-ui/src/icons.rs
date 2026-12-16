//! Built-in crisp monochrome vector icons matching `docs/design-handoff/icons/icons.json`
//! (30 glyphs on a 24x24 grid, stroke 1.9 / active 2.2), rendered directly with
//! fast analytic distance-to-segment and circle primitives (zero SVG parsing).

use crate::surface::PhysicalSurface;
use crate::types::{Gray, RectI32};

/// Canonical 30-glyph monochrome Kindle Suite icon identifiers.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum IconId {
    Back,
    Close,
    Search,
    Check,
    Bookmark,
    Toc,
    More,
    Refresh,
    Light,
    Settings,
    Download,
    Source,
    Prev,
    Next,
    Sliders,
    Trash,
    Plus,
    Menu,
    Grid,
    List,
    Lock,
    Warning,
    Book,
    Power,
    Wifi,
    Battery,
    Shift,
    Backspace,
    Profile,
    Sort,
}

impl IconId {
    /// Complete ordered list of all 30 Kindle Suite icons.
    pub const ALL: [Self; 30] = [
        Self::Back,
        Self::Close,
        Self::Search,
        Self::Check,
        Self::Bookmark,
        Self::Toc,
        Self::More,
        Self::Refresh,
        Self::Light,
        Self::Settings,
        Self::Download,
        Self::Source,
        Self::Prev,
        Self::Next,
        Self::Sliders,
        Self::Trash,
        Self::Plus,
        Self::Menu,
        Self::Grid,
        Self::List,
        Self::Lock,
        Self::Warning,
        Self::Book,
        Self::Power,
        Self::Wifi,
        Self::Battery,
        Self::Shift,
        Self::Backspace,
        Self::Profile,
        Self::Sort,
    ];
}

/// Draw `icon` inside physical `rect` clipped to `clip`, scaled from a 24x24
/// canonical viewBox straight into `surface`.
pub fn draw_icon(
    surface: &mut PhysicalSurface<'_>,
    rect: RectI32,
    clip: RectI32,
    icon: IconId,
    color: Gray,
    active: bool,
    binary_only: bool,
) {
    let visible = rect.intersect(clip);
    if visible.is_empty() || rect.w <= 0 || rect.h <= 0 {
        return;
    }

    let side = rect.w.min(rect.h) as f32;
    let ox = rect.x as f32 + (rect.w as f32 - side) * 0.5;
    let oy = rect.y as f32 + (rect.h as f32 - side) * 0.5;
    let scale = side / 24.0;
    let stroke = ((if active { 2.2 } else { 1.9 }) * scale).max(1.25);

    let mut ctx = IconPainter {
        surface,
        clip: visible,
        ox,
        oy,
        scale,
        stroke,
        color,
        binary_only,
    };

    match icon {
        IconId::Back => {
            ctx.line(20.0, 12.0, 5.0, 12.0);
            ctx.polyline(&[(11.0, 5.0), (4.0, 12.0), (11.0, 19.0)]);
        }
        IconId::Close => {
            ctx.line(6.0, 6.0, 18.0, 18.0);
            ctx.line(18.0, 6.0, 6.0, 18.0);
        }
        IconId::Search => {
            ctx.circle_stroke(10.5, 10.5, 6.5);
            ctx.line(15.5, 15.5, 20.5, 20.5);
        }
        IconId::Check => {
            ctx.polyline(&[(4.5, 12.5), (9.5, 17.5), (19.5, 7.0)]);
        }
        IconId::Bookmark => {
            if active {
                ctx.fill_bookmark();
            }
            ctx.polyline(&[
                (6.0, 3.0),
                (18.0, 3.0),
                (18.0, 21.0),
                (12.0, 16.0),
                (6.0, 21.0),
                (6.0, 3.0),
            ]);
        }
        IconId::Toc => {
            ctx.line(4.0, 6.0, 6.0, 6.0);
            ctx.line(9.0, 6.0, 20.0, 6.0);
            ctx.line(4.0, 12.0, 6.0, 12.0);
            ctx.line(9.0, 12.0, 20.0, 12.0);
            ctx.line(4.0, 18.0, 6.0, 18.0);
            ctx.line(9.0, 18.0, 20.0, 18.0);
        }
        IconId::More => {
            ctx.dot(5.0, 12.0, 1.8);
            ctx.dot(12.0, 12.0, 1.8);
            ctx.dot(19.0, 12.0, 1.8);
        }
        IconId::Refresh => {
            ctx.arc_stroke(12.0, 12.0, 7.5, 0.0, 270.0);
            ctx.polyline(&[(9.5, 2.0), (12.0, 4.5), (9.5, 7.0)]);
        }
        IconId::Light => {
            ctx.circle_stroke(12.0, 12.0, 4.0);
            ctx.line(12.0, 2.0, 12.0, 4.5);
            ctx.line(12.0, 19.5, 12.0, 22.0);
            ctx.line(2.0, 12.0, 4.5, 12.0);
            ctx.line(19.5, 12.0, 22.0, 12.0);
            ctx.line(4.9, 4.9, 6.7, 6.7);
            ctx.line(17.3, 17.3, 19.1, 19.1);
            ctx.line(4.9, 19.1, 6.7, 17.3);
            ctx.line(17.3, 6.7, 19.1, 4.9);
        }
        IconId::Settings => {
            // 8-tooth gear matching docs/design-handoff/icons/icons.json.
            ctx.polyline(&[
                (19.12, 13.06),
                (21.29, 14.40),
                (20.27, 16.87),
                (17.79, 16.28),
                (16.28, 17.79),
                (16.87, 20.27),
                (14.40, 21.29),
                (13.06, 19.12),
                (10.94, 19.12),
                (9.60, 21.29),
                (7.13, 20.27),
                (7.72, 17.79),
                (6.21, 16.28),
                (3.73, 16.87),
                (2.71, 14.40),
                (4.88, 13.06),
                (4.88, 10.94),
                (2.71, 9.60),
                (3.73, 7.13),
                (6.21, 7.72),
                (7.72, 6.21),
                (7.13, 3.73),
                (9.60, 2.71),
                (10.94, 4.88),
                (13.06, 4.88),
                (14.40, 2.71),
                (16.87, 3.73),
                (16.28, 6.21),
                (17.79, 7.72),
                (20.27, 7.13),
                (21.29, 9.60),
                (19.12, 10.94),
                (19.12, 13.06),
            ]);
            ctx.circle_stroke(12.0, 12.0, 3.1);
        }
        IconId::Download => {
            ctx.line(12.0, 3.5, 12.0, 14.5);
            ctx.polyline(&[(7.0, 10.0), (12.0, 15.0), (17.0, 10.0)]);
            ctx.line(4.5, 20.0, 19.5, 20.0);
        }
        IconId::Source => {
            // Globe with equator and left/right meridians.
            ctx.circle_stroke(12.0, 12.0, 8.5);
            ctx.line(3.5, 12.0, 20.5, 12.0);
            ctx.cubic_curve((12.0, 3.5), (9.4, 5.8), (8.1, 8.7), (8.1, 12.0));
            ctx.cubic_curve((8.1, 12.0), (8.1, 15.3), (9.4, 18.2), (12.0, 20.5));
            ctx.cubic_curve((12.0, 3.5), (14.6, 5.8), (15.9, 8.7), (15.9, 12.0));
            ctx.cubic_curve((15.9, 12.0), (15.9, 15.3), (14.6, 18.2), (12.0, 20.5));
        }
        IconId::Prev => {
            ctx.polyline(&[(14.5, 5.5), (8.0, 12.0), (14.5, 18.5)]);
        }
        IconId::Next => {
            ctx.polyline(&[(9.5, 5.5), (16.0, 12.0), (9.5, 18.5)]);
        }
        IconId::Sliders => {
            ctx.line(4.0, 7.0, 8.0, 7.0);
            ctx.line(12.0, 7.0, 20.0, 7.0);
            ctx.rect_stroke(8.0, 5.0, 4.0, 4.0);
            ctx.line(4.0, 17.0, 14.0, 17.0);
            ctx.line(18.0, 17.0, 20.0, 17.0);
            ctx.rect_stroke(14.0, 15.0, 4.0, 4.0);
        }
        IconId::Trash => {
            ctx.line(4.0, 7.0, 20.0, 7.0);
            ctx.polyline(&[(9.5, 7.0), (9.5, 4.0), (14.5, 4.0), (14.5, 7.0)]);
            ctx.polyline(&[(6.5, 7.0), (7.5, 20.0), (16.5, 20.0), (17.5, 7.0)]);
            ctx.line(10.0, 11.0, 10.0, 16.5);
            ctx.line(14.0, 11.0, 14.0, 16.5);
        }
        IconId::Plus => {
            ctx.line(12.0, 5.0, 12.0, 19.0);
            ctx.line(5.0, 12.0, 19.0, 12.0);
        }
        IconId::Menu => {
            ctx.line(4.0, 6.0, 20.0, 6.0);
            ctx.line(4.0, 12.0, 20.0, 12.0);
            ctx.line(4.0, 18.0, 20.0, 18.0);
        }
        IconId::Grid => {
            ctx.rect_stroke(4.0, 4.0, 6.5, 6.5);
            ctx.rect_stroke(13.5, 4.0, 6.5, 6.5);
            ctx.rect_stroke(4.0, 13.5, 6.5, 6.5);
            ctx.rect_stroke(13.5, 13.5, 6.5, 6.5);
        }
        IconId::List => {
            ctx.rect_stroke(4.0, 4.5, 5.0, 5.0);
            ctx.rect_stroke(4.0, 14.5, 5.0, 5.0);
            ctx.line(12.5, 7.0, 20.0, 7.0);
            ctx.line(12.5, 17.0, 20.0, 17.0);
        }
        IconId::Lock => {
            ctx.rect_stroke(5.0, 11.0, 14.0, 9.5);
            ctx.line(8.0, 11.0, 8.0, 8.0);
            ctx.line(16.0, 11.0, 16.0, 8.0);
            ctx.arc_stroke(12.0, 8.0, 4.0, -180.0, 0.0);
            ctx.line(12.0, 14.5, 12.0, 17.0);
        }
        IconId::Warning => {
            ctx.polyline(&[(12.0, 3.5), (21.5, 20.0), (2.5, 20.0), (12.0, 3.5)]);
            ctx.line(12.0, 9.5, 12.0, 14.5);
            ctx.dot(12.0, 17.3, 1.2);
        }
        IconId::Book => {
            // Open book matching docs/design-handoff/icons/icons.json.
            ctx.polyline(&[
                (3.0, 5.0),
                (9.0, 5.0),
                (11.1, 5.9),
                (12.0, 8.0),
                (12.0, 20.0),
                (9.8, 17.8),
                (3.0, 17.8),
                (3.0, 5.0),
            ]);
            ctx.polyline(&[
                (21.0, 5.0),
                (15.0, 5.0),
                (12.9, 5.9),
                (12.0, 8.0),
                (12.0, 20.0),
                (14.2, 17.8),
                (21.0, 17.8),
                (21.0, 5.0),
            ]);
        }
        IconId::Power => {
            ctx.line(12.0, 3.0, 12.0, 11.5);
            ctx.arc_stroke(12.0, 12.5, 7.5, -52.0, 232.0);
        }
        IconId::Wifi => {
            ctx.arc_stroke(12.0, 19.6, 13.5, -137.0, -43.0);
            ctx.arc_stroke(12.0, 19.6, 9.2, -135.0, -45.0);
            ctx.arc_stroke(12.0, 19.6, 4.6, -132.0, -48.0);
            ctx.dot(12.0, 19.6, 1.3);
        }
        IconId::Battery => {
            ctx.rect_stroke(2.5, 7.0, 17.0, 10.0);
            ctx.fill_rect_vb(20.0, 10.0, 1.8, 4.0);
            ctx.fill_rect_vb(4.5, 9.0, 10.0, 6.0);
        }
        IconId::Shift => {
            ctx.polyline(&[
                (12.0, 4.0),
                (20.0, 12.0),
                (15.5, 12.0),
                (15.5, 19.5),
                (8.5, 19.5),
                (8.5, 12.0),
                (4.0, 12.0),
                (12.0, 4.0),
            ]);
        }
        IconId::Backspace => {
            ctx.polyline(&[
                (9.0, 5.0),
                (21.0, 5.0),
                (21.0, 19.0),
                (9.0, 19.0),
                (2.5, 12.0),
                (9.0, 5.0),
            ]);
            ctx.line(12.5, 9.5, 17.5, 14.5);
            ctx.line(17.5, 9.5, 12.5, 14.5);
        }
        IconId::Profile => {
            ctx.circle_stroke(12.0, 8.0, 3.8);
            ctx.line(4.5, 20.5, 19.5, 20.5);
            ctx.line(4.5, 20.5, 4.5, 19.7);
            ctx.line(19.5, 20.5, 19.5, 19.7);
            ctx.arc_stroke(10.5, 19.7, 6.0, -180.0, -90.0);
            ctx.line(10.5, 13.7, 13.5, 13.7);
            ctx.arc_stroke(13.5, 19.7, 6.0, -90.0, 0.0);
        }
        IconId::Sort => {
            ctx.line(8.0, 4.0, 8.0, 19.0);
            ctx.polyline(&[(4.5, 15.5), (8.0, 19.0), (11.5, 15.5)]);
            ctx.line(16.0, 20.0, 16.0, 5.0);
            ctx.polyline(&[(12.5, 8.5), (16.0, 5.0), (19.5, 8.5)]);
        }
    }
}

struct IconPainter<'a, 'b> {
    surface: &'a mut PhysicalSurface<'b>,
    clip: RectI32,
    ox: f32,
    oy: f32,
    scale: f32,
    stroke: f32,
    color: Gray,
    binary_only: bool,
}

impl IconPainter<'_, '_> {
    #[inline]
    fn tx(&self, x: f32) -> f32 {
        self.ox + x * self.scale
    }

    #[inline]
    fn ty(&self, y: f32) -> f32 {
        self.oy + y * self.scale
    }

    #[inline]
    fn put_cov(&mut self, x: i32, y: i32, cov: f32) {
        if !self.clip.contains(x, y) || cov <= 0.0 {
            return;
        }
        let alpha = if self.binary_only {
            if cov >= 0.5 { 255 } else { 0 }
        } else {
            (cov.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
        };
        if alpha == 0 {
            return;
        }
        let luma = if self.binary_only {
            if self.color.luma() < 128 { 0 } else { 255 }
        } else {
            self.color.luma()
        };
        if alpha == 255 {
            self.surface.put_luma(x, y, luma);
        } else {
            self.surface.blend_luma(x, y, luma, alpha);
        }
    }

    /// Anti-aliased capsule line segment in 24x24 viewBox space.
    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        let ax = self.tx(x0);
        let ay = self.ty(y0);
        let bx = self.tx(x1);
        let by = self.ty(y1);
        let r = self.stroke * 0.5;
        let pad = r + 1.5;

        let min_x = ((ax.min(bx) - pad).floor() as i32).max(self.clip.x);
        let max_x = ((ax.max(bx) + pad).ceil() as i32).min(self.clip.right() - 1);
        let min_y = ((ay.min(by) - pad).floor() as i32).max(self.clip.y);
        let max_y = ((ay.max(by) + pad).ceil() as i32).min(self.clip.bottom() - 1);

        let dx = bx - ax;
        let dy = by - ay;
        let len_sq = dx * dx + dy * dy;

        for py in min_y..=max_y {
            let cy = py as f32 + 0.5;
            for px in min_x..=max_x {
                let cx = px as f32 + 0.5;
                let t = if len_sq > 1e-6 {
                    (((cx - ax) * dx + (cy - ay) * dy) / len_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let proj_x = ax + t * dx;
                let proj_y = ay + t * dy;
                let dist = ((cx - proj_x).powi(2) + (cy - proj_y).powi(2)).sqrt();
                let cov = (r + 0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.put_cov(px, py, cov);
                }
            }
        }
    }

    fn polyline(&mut self, pts: &[(f32, f32)]) {
        for w in pts.windows(2) {
            self.line(w[0].0, w[0].1, w[1].0, w[1].1);
        }
    }

    fn rect_stroke(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.polyline(&[
            (x, y),
            (x + w, y),
            (x + w, y + h),
            (x, y + h),
            (x, y),
        ]);
    }

    fn fill_rect_vb(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let x0 = (self.tx(x).floor() as i32).max(self.clip.x);
        let x1 = (self.tx(x + w).ceil() as i32).min(self.clip.right());
        let y0 = (self.ty(y).floor() as i32).max(self.clip.y);
        let y1 = (self.ty(y + h).ceil() as i32).min(self.clip.bottom());
        for py in y0..y1 {
            for px in x0..x1 {
                self.put_cov(px, py, 1.0);
            }
        }
    }

    fn dot(&mut self, cx: f32, cy: f32, radius_vb: f32) {
        let sx = self.tx(cx);
        let sy = self.ty(cy);
        let r = (radius_vb * self.scale).max(1.0);
        let pad = r + 1.5;
        let min_x = ((sx - pad).floor() as i32).max(self.clip.x);
        let max_x = ((sx + pad).ceil() as i32).min(self.clip.right() - 1);
        let min_y = ((sy - pad).floor() as i32).max(self.clip.y);
        let max_y = ((sy + pad).ceil() as i32).min(self.clip.bottom() - 1);

        for py in min_y..=max_y {
            let fy = py as f32 + 0.5 - sy;
            for px in min_x..=max_x {
                let fx = px as f32 + 0.5 - sx;
                let dist = (fx * fx + fy * fy).sqrt();
                let cov = (r + 0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.put_cov(px, py, cov);
                }
            }
        }
    }

    fn circle_stroke(&mut self, cx: f32, cy: f32, radius_vb: f32) {
        let sx = self.tx(cx);
        let sy = self.ty(cy);
        let rad = radius_vb * self.scale;
        let half = self.stroke * 0.5;
        let pad = rad + half + 1.5;

        let min_x = ((sx - pad).floor() as i32).max(self.clip.x);
        let max_x = ((sx + pad).ceil() as i32).min(self.clip.right() - 1);
        let min_y = ((sy - pad).floor() as i32).max(self.clip.y);
        let max_y = ((sy + pad).ceil() as i32).min(self.clip.bottom() - 1);

        for py in min_y..=max_y {
            let fy = py as f32 + 0.5 - sy;
            for px in min_x..=max_x {
                let fx = px as f32 + 0.5 - sx;
                let ring_dist = ((fx * fx + fy * fy).sqrt() - rad).abs();
                let cov = (half + 0.5 - ring_dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.put_cov(px, py, cov);
                }
            }
        }
    }

    fn arc_stroke(&mut self, cx: f32, cy: f32, radius_vb: f32, start_deg: f32, end_deg: f32) {
        let steps = 16usize;
        let start = start_deg.to_radians();
        let end = end_deg.to_radians();
        let mut prev = (cx + radius_vb * start.cos(), cy + radius_vb * start.sin());
        for i in 1..=steps {
            let t = (i as f32) / (steps as f32);
            let ang = start + (end - start) * t;
            let next = (cx + radius_vb * ang.cos(), cy + radius_vb * ang.sin());
            self.line(prev.0, prev.1, next.0, next.1);
            prev = next;
        }
    }

    fn cubic_curve(
        &mut self,
        p0: (f32, f32),
        p1: (f32, f32),
        p2: (f32, f32),
        p3: (f32, f32),
    ) {
        let steps = 12usize;
        let mut prev = p0;
        for i in 1..=steps {
            let t = (i as f32) / (steps as f32);
            let mt = 1.0 - t;
            let x = mt * mt * mt * p0.0
                + 3.0 * mt * mt * t * p1.0
                + 3.0 * mt * t * t * p2.0
                + t * t * t * p3.0;
            let y = mt * mt * mt * p0.1
                + 3.0 * mt * mt * t * p1.1
                + 3.0 * mt * t * t * p2.1
                + t * t * t * p3.1;
            let next = (x, y);
            self.line(prev.0, prev.1, next.0, next.1);
            prev = next;
        }
    }

    fn fill_bookmark(&mut self) {
        let x0 = self.tx(6.0).floor() as i32;
        let x1 = self.tx(18.0).ceil() as i32;
        let y0 = self.ty(3.0).floor() as i32;
        let y1 = self.ty(21.0).ceil() as i32;
        let mid_x = self.tx(12.0);
        let notch_y = self.ty(16.0);
        let bottom_y = self.ty(21.0);
        let half_w = (self.tx(18.0) - mid_x).max(1.0);

        for py in y0.max(self.clip.y)..y1.min(self.clip.bottom()) {
            let fy = py as f32 + 0.5;
            for px in x0.max(self.clip.x)..x1.min(self.clip.right()) {
                let fx = px as f32 + 0.5;
                let notch_limit = notch_y + ((fx - mid_x).abs() / half_w) * (bottom_y - notch_y);
                if fy <= notch_limit {
                    self.put_cov(px, py, 1.0);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::Rotation;

    #[test]
    fn all_30_icons_render_visible_pixels_in_light_and_binary_modes() {
        let mut buf = vec![0xFFu8; 64 * 64];
        let rect = RectI32::new(8, 8, 48, 48);
        let clip = RectI32::new(0, 0, 64, 64);

        for icon in IconId::ALL {
            buf.fill(0xFF);
            let mut surf = PhysicalSurface::new(&mut buf, 64, 64, 64, Rotation::Deg0, false);
            draw_icon(&mut surf, rect, clip, icon, Gray(0x11), false, false);
            let dark_pixels = buf.iter().filter(|&&b| b < 0xFF).count();
            assert!(dark_pixels > 20, "icon {icon:?} drew only {dark_pixels} pixels");

            buf.fill(0xFF);
            let mut surf_bin = PhysicalSurface::new(&mut buf, 64, 64, 64, Rotation::Deg0, false);
            draw_icon(&mut surf_bin, rect, clip, icon, Gray::BLACK, true, true);
            assert!(
                buf.iter().all(|&b| b == 0x00 || b == 0xFF),
                "icon {icon:?} leaked gray in binary_only mode"
            );
            assert!(buf.iter().any(|&b| b == 0x00), "icon {icon:?} blank in binary mode");
        }
    }
}
