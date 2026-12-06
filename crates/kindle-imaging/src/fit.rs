//! Pre-allocation pixel-space image fit and crop geometry planner.
//!
//! Computes the visible source crop window, output bitmap dimensions, and
//! centered destination offset before allocating or resampling pixels.

/// Explicit image fit strategy (never conflating aspect-preserving `Contain`
/// with center-cropping `Cover`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FitMode {
    /// Fit entirely inside the viewport while preserving aspect ratio.
    Contain,
    /// Match viewport width (height may exceed viewport height for vertical strips).
    FitWidth,
    /// Match viewport height (width may exceed viewport width for wide spreads).
    FitHeight,
    /// Fill the entire viewport by center-cropping the source to viewport aspect.
    Cover,
    /// Stretch the source to fill the entire viewport (`Page` mode).
    Stretch,
    /// Keep native source dimensions centered in the viewport.
    Original,
}

/// Additional scaling options for [`plan_image_fit`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FitOptions {
    /// Allow enlarging smaller sources to fill the target axis.
    pub allow_upscale: bool,
}

/// Unsigned pixel rectangle in source image coordinates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RectU32 {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Output of [`plan_image_fit`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FitPlan {
    /// Region of the source image to sample.
    pub src_crop: RectU32,
    /// Resampled output bitmap width (`>= 1`).
    pub dst_width: u32,
    /// Resampled output bitmap height (`>= 1`).
    pub dst_height: u32,
    /// Centered X offset inside the viewport (may be negative if wider than viewport).
    pub dst_x: i32,
    /// Centered Y offset inside the viewport (may be negative if taller than viewport).
    pub dst_y: i32,
}

fn scaled_dim(src: u32, scale: f64, clamp_max: Option<u32>) -> u32 {
    let raw = (f64::from(src) * scale).round().max(1.0) as u32;
    match clamp_max {
        Some(limit) => raw.min(limit.max(1)),
        None => raw,
    }
}

fn center_offset(viewport: u32, dst: u32) -> i32 {
    (i64::from(viewport) - i64::from(dst)).div_euclid(2) as i32
}

/// Compute the source crop, output dimensions, and centered destination offset
/// for placing a `(src_w, src_h)` image into a `(viewport_w, viewport_h)`
/// surface. Returns `None` if any input dimension is zero.
pub fn plan_image_fit(
    src_w: u32,
    src_h: u32,
    viewport_w: u32,
    viewport_h: u32,
    mode: FitMode,
    options: FitOptions,
) -> Option<FitPlan> {
    if src_w == 0 || src_h == 0 || viewport_w == 0 || viewport_h == 0 {
        return None;
    }

    let full_src = RectU32 {
        x: 0,
        y: 0,
        width: src_w,
        height: src_h,
    };

    match mode {
        FitMode::Stretch => Some(FitPlan {
            src_crop: full_src,
            dst_width: viewport_w,
            dst_height: viewport_h,
            dst_x: 0,
            dst_y: 0,
        }),
        FitMode::Original => Some(FitPlan {
            src_crop: full_src,
            dst_width: src_w,
            dst_height: src_h,
            dst_x: center_offset(viewport_w, src_w),
            dst_y: center_offset(viewport_h, src_h),
        }),
        FitMode::Contain => {
            let mut scale = (f64::from(viewport_w) / f64::from(src_w))
                .min(f64::from(viewport_h) / f64::from(src_h));
            if !options.allow_upscale {
                scale = scale.min(1.0);
            }
            let dst_width = scaled_dim(src_w, scale, Some(viewport_w));
            let dst_height = scaled_dim(src_h, scale, Some(viewport_h));
            Some(FitPlan {
                src_crop: full_src,
                dst_width,
                dst_height,
                dst_x: center_offset(viewport_w, dst_width),
                dst_y: center_offset(viewport_h, dst_height),
            })
        }
        FitMode::FitWidth => {
            let mut scale = f64::from(viewport_w) / f64::from(src_w);
            if !options.allow_upscale {
                scale = scale.min(1.0);
            }
            let dst_width = scaled_dim(src_w, scale, Some(viewport_w));
            let dst_height = scaled_dim(src_h, scale, None);
            Some(FitPlan {
                src_crop: full_src,
                dst_width,
                dst_height,
                dst_x: center_offset(viewport_w, dst_width),
                dst_y: center_offset(viewport_h, dst_height),
            })
        }
        FitMode::FitHeight => {
            let mut scale = f64::from(viewport_h) / f64::from(src_h);
            if !options.allow_upscale {
                scale = scale.min(1.0);
            }
            let dst_width = scaled_dim(src_w, scale, None);
            let dst_height = scaled_dim(src_h, scale, Some(viewport_h));
            Some(FitPlan {
                src_crop: full_src,
                dst_width,
                dst_height,
                dst_x: center_offset(viewport_w, dst_width),
                dst_y: center_offset(viewport_h, dst_height),
            })
        }
        FitMode::Cover => {
            // Compare src_w / src_h vs viewport_w / viewport_h via exact u64 cross-product.
            let lhs = u64::from(src_w) * u64::from(viewport_h);
            let rhs = u64::from(viewport_w) * u64::from(src_h);
            let src_crop = if lhs > rhs {
                // Source is wider than viewport: crop left/right symmetrically.
                let crop_w = ((f64::from(src_h) * f64::from(viewport_w) / f64::from(viewport_h))
                    .round() as u32)
                    .clamp(1, src_w);
                RectU32 {
                    x: (src_w - crop_w) / 2,
                    y: 0,
                    width: crop_w,
                    height: src_h,
                }
            } else if lhs < rhs {
                // Source is taller than viewport: crop top/bottom symmetrically.
                let crop_h = ((f64::from(src_w) * f64::from(viewport_h) / f64::from(viewport_w))
                    .round() as u32)
                    .clamp(1, src_h);
                RectU32 {
                    x: 0,
                    y: (src_h - crop_h) / 2,
                    width: src_w,
                    height: crop_h,
                }
            } else {
                full_src
            };
            let mut scale = (f64::from(viewport_w) / f64::from(src_crop.width))
                .min(f64::from(viewport_h) / f64::from(src_crop.height));
            if !options.allow_upscale {
                scale = scale.min(1.0);
            }
            let dst_width = scaled_dim(src_crop.width, scale, Some(viewport_w));
            let dst_height = scaled_dim(src_crop.height, scale, Some(viewport_h));
            Some(FitPlan {
                src_crop,
                dst_width,
                dst_height,
                dst_x: center_offset(viewport_w, dst_width),
                dst_y: center_offset(viewport_h, dst_height),
            })
        }
    }
}

/// Compute a viewport-clamped reader fit plan with optional zoom (`zoom_pct`,
/// clamped to `>= 100`) and normalized focus point `(focus_x, focus_y)` in
/// `[0.0, 1.0]` (defaulting to centered `0.5, 0.5`).
///
/// Unlike [`plan_image_fit`], when the scaled image exceeds the viewport on an
/// axis (e.g., `FitWidth`, `FitHeight`, `Original`, or `zoom_pct > 100`), this
/// helper computes the exact visible `src_crop` sub-window so `dst_width <=
/// viewport_w` and `dst_height <= viewport_h` always hold, avoiding allocating
/// off-screen pixels.
#[allow(clippy::too_many_arguments)]
pub fn plan_reader_fit(
    src_w: u32,
    src_h: u32,
    viewport_w: u32,
    viewport_h: u32,
    mode: FitMode,
    options: FitOptions,
    zoom_pct: u16,
    focus_x: f64,
    focus_y: f64,
) -> Option<FitPlan> {
    let base = plan_image_fit(src_w, src_h, viewport_w, viewport_h, mode, options)?;
    let zoom = f64::from(zoom_pct.max(100)) / 100.0;
    let virtual_w = ((f64::from(base.dst_width) * zoom).round().max(1.0)) as u32;
    let virtual_h = ((f64::from(base.dst_height) * zoom).round().max(1.0)) as u32;

    let fx = if focus_x.is_finite() {
        focus_x.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let fy = if focus_y.is_finite() {
        focus_y.clamp(0.0, 1.0)
    } else {
        0.5
    };

    let (crop_x, crop_w, dst_width, dst_x) = if virtual_w > viewport_w {
        let visible_src_w = ((f64::from(base.src_crop.width) * f64::from(viewport_w)
            / f64::from(virtual_w))
            .round() as u32)
            .clamp(1, base.src_crop.width);
        let max_off = base.src_crop.width - visible_src_w;
        let off = ((f64::from(max_off) * fx).round() as u32).min(max_off);
        (base.src_crop.x + off, visible_src_w, viewport_w, 0)
    } else {
        (
            base.src_crop.x,
            base.src_crop.width,
            virtual_w,
            center_offset(viewport_w, virtual_w),
        )
    };

    let (crop_y, crop_h, dst_height, dst_y) = if virtual_h > viewport_h {
        let visible_src_h = ((f64::from(base.src_crop.height) * f64::from(viewport_h)
            / f64::from(virtual_h))
            .round() as u32)
            .clamp(1, base.src_crop.height);
        let max_off = base.src_crop.height - visible_src_h;
        let off = ((f64::from(max_off) * fy).round() as u32).min(max_off);
        (base.src_crop.y + off, visible_src_h, viewport_h, 0)
    } else {
        (
            base.src_crop.y,
            base.src_crop.height,
            virtual_h,
            center_offset(viewport_h, virtual_h),
        )
    };

    Some(FitPlan {
        src_crop: RectU32 {
            x: crop_x,
            y: crop_y,
            width: crop_w,
            height: crop_h,
        },
        dst_width,
        dst_height,
        dst_x,
        dst_y,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_contain_fit_width_height_original_and_cover() {
        assert_eq!(plan_image_fit(0, 100, 930, 1240, FitMode::Contain, FitOptions::default()), None);

        // Contain scales down preserving aspect and centers vertically.
        let contain = plan_image_fit(2000, 1000, 1000, 1000, FitMode::Contain, FitOptions::default()).unwrap();
        assert_eq!(contain.dst_width, 1000);
        assert_eq!(contain.dst_height, 500);
        assert_eq!((contain.dst_x, contain.dst_y), (0, 250));

        // No-upscale keeps small image at native size.
        let small = plan_image_fit(200, 100, 1000, 1000, FitMode::Contain, FitOptions { allow_upscale: false }).unwrap();
        assert_eq!((small.dst_width, small.dst_height), (200, 100));
        assert_eq!((small.dst_x, small.dst_y), (400, 450));

        // Allow-upscale enlarges to viewport.
        let up = plan_image_fit(200, 100, 1000, 1000, FitMode::Contain, FitOptions { allow_upscale: true }).unwrap();
        assert_eq!((up.dst_width, up.dst_height), (1000, 500));

        // Stretch fills viewport regardless of aspect ratio.
        let stretch = plan_image_fit(200, 100, 930, 1240, FitMode::Stretch, FitOptions::default()).unwrap();
        assert_eq!((stretch.dst_width, stretch.dst_height, stretch.dst_x, stretch.dst_y), (930, 1240, 0, 0));

        // Cover crops wide source symmetrically before scaling to fill viewport.
        let cover = plan_image_fit(2000, 1000, 500, 500, FitMode::Cover, FitOptions::default()).unwrap();
        assert_eq!(cover.src_crop, RectU32 { x: 500, y: 0, width: 1000, height: 1000 });
        assert_eq!((cover.dst_width, cover.dst_height), (500, 500));
        assert_eq!((cover.dst_x, cover.dst_y), (0, 0));

        // FitWidth lets tall strip exceed viewport height.
        let strip = plan_image_fit(1000, 4000, 500, 800, FitMode::FitWidth, FitOptions::default()).unwrap();
        assert_eq!((strip.dst_width, strip.dst_height), (500, 2000));

        // plan_reader_fit clamps output to viewport and crops source around focus.
        let reader_strip = plan_reader_fit(
            1000, 4000, 500, 800, FitMode::FitWidth, FitOptions { allow_upscale: true }, 100, 0.5, 0.5,
        ).unwrap();
        assert_eq!((reader_strip.dst_width, reader_strip.dst_height), (500, 800));
        assert_eq!(reader_strip.src_crop, RectU32 { x: 0, y: 1200, width: 1000, height: 1600 });
        assert_eq!((reader_strip.dst_x, reader_strip.dst_y), (0, 0));

        // 200% zoom at top-left focus keeps crop anchored at (0, 0).
        let zoomed = plan_reader_fit(
            1000, 1000, 500, 500, FitMode::Contain, FitOptions { allow_upscale: true }, 200, 0.0, 0.0,
        ).unwrap();
        assert_eq!((zoomed.dst_width, zoomed.dst_height), (500, 500));
        assert_eq!(zoomed.src_crop, RectU32 { x: 0, y: 0, width: 500, height: 500 });
    }
}
