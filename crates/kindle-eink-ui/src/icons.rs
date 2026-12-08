//! Built-in crisp monochrome vector icons matching `@kindle-ui/base/glyphs.slint`
//! rendered directly with fast analytic distance-to-segment and circle primitives
//! (zero SVG parsing).

use crate::surface::PhysicalSurface;
use crate::types::{Gray, RectI32};

/// Core monochrome Kindle UI icon identifiers.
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
            ctx.polyline(&[(11.0, 6.0), (5.0, 12.0), (11.0, 18.0)]);
        }
        IconId::Close => {
            ctx.line(6.0, 6.0, 18.0, 18.0);
            ctx.line(18.0, 6.0, 6.0, 18.0);
        }
        IconId::Search => {
            ctx.circle_stroke(10.5, 10.5, 6.5);
            ctx.line(15.5, 15.5, 21.0, 21.0);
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
                (12.0, 16.5),
                (6.0, 21.0),
                (6.0, 3.0),
            ]);
        }
        IconId::Toc => {
            ctx.line(9.0, 6.0, 20.0, 6.0);
            ctx.line(9.0, 12.0, 20.0, 12.0);
            ctx.line(9.0, 18.0, 20.0, 18.0);
            ctx.dot(4.5, 6.0, 1.3);
            ctx.dot(4.5, 12.0, 1.3);
            ctx.dot(4.5, 18.0, 1.3);
        }
        IconId::More => {
            ctx.dot(5.0, 12.0, 1.6);
            ctx.dot(12.0, 12.0, 1.6);
            ctx.dot(19.0, 12.0, 1.6);
        }
        IconId::Refresh => {
            ctx.arc_stroke(12.0, 12.0, 7.5, -145.0, -15.0);
            ctx.polyline(&[(4.5, 3.5), (4.5, 7.5), (8.5, 7.5)]);
            ctx.arc_stroke(12.0, 12.0, 7.5, 35.0, 165.0);
            ctx.polyline(&[(19.5, 20.5), (19.5, 16.5), (15.5, 16.5)]);
        }
        IconId::Light => {
            ctx.circle_stroke(12.0, 12.0, 4.0);
            ctx.line(12.0, 2.5, 12.0, 4.5);
            ctx.line(12.0, 19.5, 12.0, 21.5);
            ctx.line(2.5, 12.0, 4.5, 12.0);
            ctx.line(19.5, 12.0, 21.5, 12.0);
            ctx.line(5.3, 5.3, 6.7, 6.7);
            ctx.line(17.3, 17.3, 18.7, 18.7);
            ctx.line(5.3, 18.7, 6.7, 17.3);
            ctx.line(17.3, 6.7, 18.7, 5.3);
        }
        IconId::Settings => {
            // Open-book / reader settings icon matching glyphs.slint.
            ctx.polyline(&[
                (3.0, 5.0),
                (9.5, 5.0),
                (12.0, 7.5),
                (12.0, 19.5),
                (9.5, 17.5),
                (3.0, 17.5),
                (3.0, 5.0),
            ]);
            ctx.polyline(&[
                (21.0, 5.0),
                (14.5, 5.0),
                (12.0, 7.5),
                (12.0, 19.5),
                (14.5, 17.5),
                (21.0, 17.5),
                (21.0, 5.0),
            ]);
        }
        IconId::Download => {
            ctx.line(12.0, 4.0, 12.0, 15.0);
            ctx.polyline(&[(7.0, 11.0), (12.0, 16.0), (17.0, 11.0)]);
            ctx.line(5.0, 20.0, 19.0, 20.0);
        }
        IconId::Prev => {
            ctx.polyline(&[(15.0, 6.0), (9.0, 12.0), (15.0, 18.0)]);
        }
        IconId::Next => {
            ctx.polyline(&[(9.0, 6.0), (15.0, 12.0), (9.0, 18.0)]);
        }
        IconId::Sliders => {
            ctx.line(4.0, 6.0, 20.0, 6.0);
            ctx.line(4.0, 12.0, 20.0, 12.0);
            ctx.line(4.0, 18.0, 20.0, 18.0);
            ctx.line(9.0, 3.5, 9.0, 8.5);
            ctx.line(15.0, 9.5, 15.0, 14.5);
            ctx.line(10.0, 15.5, 10.0, 20.5);
        }
        IconId::Trash => {
            ctx.line(4.0, 7.0, 20.0, 7.0);
            ctx.line(9.5, 4.0, 14.5, 4.0);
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
            ctx.rect_stroke(4.0, 4.0, 7.0, 7.0);
            ctx.rect_stroke(13.0, 4.0, 7.0, 7.0);
            ctx.rect_stroke(4.0, 13.0, 7.0, 7.0);
            ctx.rect_stroke(13.0, 13.0, 7.0, 7.0);
        }
        IconId::List => {
            ctx.line(8.0, 6.0, 20.0, 6.0);
            ctx.line(8.0, 12.0, 20.0, 12.0);
            ctx.line(8.0, 18.0, 20.0, 18.0);
            ctx.dot(4.0, 6.0, 1.3);
            ctx.dot(4.0, 12.0, 1.3);
            ctx.dot(4.0, 18.0, 1.3);
        }
        IconId::Lock => {
            ctx.rect_stroke(6.0, 11.0, 12.0, 9.0);
            ctx.line(8.5, 11.0, 8.5, 8.0);
            ctx.line(15.5, 11.0, 15.5, 8.0);
            ctx.arc_stroke(12.0, 8.0, 3.5, -180.0, 0.0);
        }
        IconId::Warning => {
            ctx.polyline(&[(12.0, 3.5), (21.0, 19.5), (3.0, 19.5), (12.0, 3.5)]);
            ctx.line(12.0, 9.5, 12.0, 14.0);
            ctx.dot(12.0, 16.8, 1.2);
        }
        IconId::Book => {
            ctx.polyline(&[
                (5.0, 19.0),
                (5.0, 4.0),
                (17.0, 4.0),
                (19.0, 6.0),
                (19.0, 20.0),
                (7.0, 20.0),
            ]);
            ctx.polyline(&[(5.0, 19.0), (7.0, 17.0), (19.0, 17.0)]);
        }
        IconId::Power => {
            ctx.line(12.0, 3.5, 12.0, 11.5);
            ctx.arc_stroke(12.0, 12.5, 7.2, -55.0, 235.0);
        }
        IconId::Wifi => {
            ctx.arc_stroke(12.0, 19.5, 13.0, -138.0, -42.0);
            ctx.arc_stroke(12.0, 19.5, 9.0, -135.0, -45.0);
            ctx.arc_stroke(12.0, 19.5, 5.0, -132.0, -48.0);
            ctx.dot(12.0, 19.5, 1.4);
        }
        IconId::Battery => {
            ctx.rect_stroke(3.0, 7.0, 15.0, 10.0);
            ctx.rect_stroke(18.0, 10.0, 2.5, 4.0);
        }
        IconId::Shift => {
            ctx.polyline(&[
                (12.0, 4.0),
                (20.0, 13.0),
                (15.5, 13.0),
                (15.5, 20.0),
                (8.5, 20.0),
                (8.5, 13.0),
                (4.0, 13.0),
                (12.0, 4.0),
            ]);
        }
        IconId::Backspace => {
            ctx.polyline(&[
                (8.5, 6.0),
                (20.5, 6.0),
                (20.5, 18.0),
                (8.5, 18.0),
                (3.5, 12.0),
                (8.5, 6.0),
            ]);
            ctx.line(11.5, 9.5, 16.5, 14.5);
            ctx.line(16.5, 9.5, 11.5, 14.5);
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

    fn fill_bookmark(&mut self) {
        let x0 = self.tx(6.0).floor() as i32;
        let x1 = self.tx(18.0).ceil() as i32;
        let y0 = self.ty(3.0).floor() as i32;
        let y1 = self.ty(21.0).ceil() as i32;
        let mid_x = self.tx(12.0);
        let notch_y = self.ty(16.5);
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
