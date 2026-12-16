//! Unified comic/manga frame rendering bridge shared across `bilicomics` and
//! `aidokuForKindle`.
//!
//! Consolidates the duplicated single-page, double-spread, vertical-strip,
//! panel-split, and zoom-pan rendering glue onto one canonical pipeline with:
//! - Shared process-wide [`PixelBufferPool`] (`shared_decode_buffer_pool`)
//! - Zero-copy `Arc<[u8]>` vertical-strip tile composition
//! - XOR-folded hardware/dark-mode polarity (`fb_spec.invert ^ dark_mode`) with
//!   zero extra full-framebuffer inversion passes
//! - Zero-copy `SourceRect` cropping in `render_panel_box_to_fb` / `render_zoomed_page_to_fb`
//! - Consistent contrast LUT, unsharp mask, and [`SpatialDither`] across single
//!   pages, double spreads, vertical strips, panels, and zoom viewports

use std::sync::{Arc, OnceLock};

use kindle_eink_ui::surface::Rotation;
use kindle_eink_ui::types::{GrayImageRef, SurfaceClass};
use kindle_hw::epdc::FrameRenderSpec;
use kindle_imaging::{
    DoubleSpreadComposer, FitMode, FitOptions, PixelBufferPool, SourceRect, SpatialDither,
    SpreadOrder, VerticalStripCompositor, apply_lut_inplace, apply_spatial_dither,
    apply_unsharp_mask_gray8, build_linear_contrast_lut, plan_image_fit, preencode_native_gray,
    resize_gray_triangle_q15,
};

use crate::prefetch::PreparedComicPage;
use crate::viewport::{SpreadPair, ZoomPanState};

/// Shared [`PixelBufferPool`] (8 buffers, 32 MiB cap) preventing per-page heap
/// churn across comic image decoding and compositing.
pub fn shared_decode_buffer_pool() -> &'static PixelBufferPool {
    static POOL: OnceLock<PixelBufferPool> = OnceLock::new();
    POOL.get_or_init(|| PixelBufferPool::new(8, 32 * 1024 * 1024, 64 * 1024))
}

/// Kindle Suite comic viewport fit preset (`06-reader.md` §4.3: 整页 / 适宽 / 铺满).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum ComicFitMode {
    /// Whole page visible without cropping (`FitMode::Contain`).
    #[default]
    WholePage,
    /// Fill portrait screen width (`FitMode::FitWidth`).
    FitWidth,
    /// Fill entire viewport trimming excess margins (`FitMode::Cover`).
    Cover,
}

impl ComicFitMode {
    /// Convert to [`kindle_imaging::FitMode`].
    #[inline]
    pub const fn to_imaging_fit_mode(self) -> FitMode {
        match self {
            Self::WholePage => FitMode::Contain,
            Self::FitWidth => FitMode::FitWidth,
            Self::Cover => FitMode::Cover,
        }
    }
}

/// Visual adjustment options shared by all comic rendering modes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ComicRenderOptions {
    pub dark_mode: bool,
    pub contrast: i8,
    pub sharpen: f32,
    pub dither: SpatialDither,
    pub fit_mode: FitMode,
    pub spread_gutter_px: u32,
}

impl Default for ComicRenderOptions {
    fn default() -> Self {
        Self {
            dark_mode: false,
            contrast: 0,
            sharpen: 0.0,
            dither: SpatialDither::Off,
            fit_mode: FitMode::Contain,
            spread_gutter_px: 8,
        }
    }
}

/// Upright logical canvas size `(width, height)` for a hardware [`FrameRenderSpec`].
#[inline]
pub fn upright_canvas_size(fb_spec: FrameRenderSpec) -> (u32, u32) {
    match Rotation::from_degrees(fb_spec.rotation) {
        Rotation::Deg0 | Rotation::Deg180 => (fb_spec.width, fb_spec.height),
        Rotation::Deg90 | Rotation::Deg270 => (fb_spec.height, fb_spec.width),
    }
}

/// Pack an upright 8-bit grayscale buffer `(src_w, src_h)` into a full-screen
/// pre-encoded [`GrayImageRef`] matching `fb_spec`, folding `dark_mode` into
/// `preencode_native_gray`'s XOR invert bit so no separate full-frame inversion
/// pass is ever needed.
#[allow(clippy::too_many_arguments)]
pub fn pack_upright_buffer_to_fb(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    canvas_w: u32,
    canvas_h: u32,
    fb_spec: FrameRenderSpec,
    dark_mode: bool,
    generation: u64,
) -> GrayImageRef {
    let cw = canvas_w as usize;
    let ch = canvas_h as usize;
    let effective_invert = fb_spec.invert ^ dark_mode;
    let sw = src_w as usize;
    let sh = src_h as usize;

    let rot_deg = (fb_spec.rotation % 360) as u16;

    if sw == cw && sh == ch && src.len() >= cw.saturating_mul(ch) {
        let fb_bytes = preencode_native_gray(
            &src[..cw * ch],
            canvas_w,
            canvas_h,
            rot_deg,
            effective_invert,
            0,
        );
        return GrayImageRef::from_preencoded(
            Arc::from(fb_bytes),
            fb_spec,
            generation,
            SurfaceClass::PhotoRaw,
        );
    }

    let mut canvas = vec![0xFFu8; cw.saturating_mul(ch)];
    if sw > 0 && sh > 0 && src.len() >= sw.saturating_mul(sh) {
        let x_off = cw.saturating_sub(sw) / 2;
        let y_off = ch.saturating_sub(sh) / 2;
        let copy_w = sw.min(cw.saturating_sub(x_off));
        let copy_h = sh.min(ch.saturating_sub(y_off));
        for y in 0..copy_h {
            let s_row = y * sw;
            let d_row = (y + y_off) * cw + x_off;
            canvas[d_row..d_row + copy_w].copy_from_slice(&src[s_row..s_row + copy_w]);
        }
    }

    let fb_bytes = preencode_native_gray(
        &canvas,
        canvas_w,
        canvas_h,
        rot_deg,
        effective_invert,
        0,
    );
    GrayImageRef::from_preencoded(
        Arc::from(fb_bytes),
        fb_spec,
        generation,
        SurfaceClass::PhotoRaw,
    )
}

#[inline]
fn apply_post_adjustments(buf: &mut [u8], w: usize, h: usize, opts: ComicRenderOptions) {
    if opts.contrast != 0 {
        let lut = build_linear_contrast_lut(i32::from(opts.contrast));
        apply_lut_inplace(buf, &lut);
    }
    if opts.sharpen.is_finite() && opts.sharpen > 0.05 {
        apply_unsharp_mask_gray8(buf, w, h, opts.sharpen);
    }
    if opts.dither != SpatialDither::Off {
        let _ = apply_spatial_dither(buf, w, h, opts.dither);
    }
}

/// Apply optional contrast/sharpen/dither/dark-mode adjustments to an already
/// prepared single page, returning the direct-scanout `prepared.image` verbatim
/// when no extra pass is required.
pub fn pack_prepared_page_with_adjustments(
    prepared: &PreparedComicPage,
    fb_spec: FrameRenderSpec,
    opts: ComicRenderOptions,
    generation: u64,
) -> GrayImageRef {
    let needs_post = opts.dark_mode
        || opts.contrast != 0
        || (opts.sharpen.is_finite() && opts.sharpen > 0.05)
        || opts.dither != SpatialDither::Off;
    if !needs_post
        && prepared.image.preencoded_spec.is_some_and(|s| {
            s.width == fb_spec.width
                && s.height == fb_spec.height
                && s.rotation == fb_spec.rotation
                && s.invert == fb_spec.invert
        })
    {
        return prepared.image.clone();
    }
    let Some(canonical) = prepared.canonical_gray.as_deref() else {
        return prepared.image.clone();
    };
    let (canvas_w, canvas_h) = upright_canvas_size(fb_spec);
    let mut upright = canonical.to_vec();
    apply_post_adjustments(
        &mut upright,
        prepared.display_width as usize,
        prepared.display_height as usize,
        opts,
    );
    pack_upright_buffer_to_fb(
        &upright,
        prepared.display_width,
        prepared.display_height,
        canvas_w,
        canvas_h,
        fb_spec,
        opts.dark_mode,
        generation,
    )
}

/// Zero-copy tiled vertical-strip viewport render (`Arc<[u8]>` tiles) with
/// unified contrast, unsharp mask, spatial dithering, and XOR-folded dark mode.
pub fn render_vertical_strip_to_fb(
    strip_pages: &[(Arc<[u8]>, u32, u32)],
    offset_y: u32,
    fb_spec: FrameRenderSpec,
    opts: ComicRenderOptions,
    generation: u64,
) -> Option<GrayImageRef> {
    let (canvas_w, canvas_h) = upright_canvas_size(fb_spec);
    if strip_pages.is_empty() || canvas_w == 0 || canvas_h == 0 {
        return None;
    }
    let mut compositor = VerticalStripCompositor::new(canvas_w).with_background(0xFF);
    for (pixels, w, h) in strip_pages {
        if *w > 0 && *h > 0 && pixels.len() >= (*w as usize).saturating_mul(*h as usize) {
            let _ = compositor.push_image(Arc::clone(pixels), *w, *h);
        }
    }
    if compositor.tile_count() == 0 {
        return None;
    }
    let clamped_off = offset_y.min(compositor.total_height().saturating_sub(canvas_h));
    let mut frame = compositor.render_viewport(clamped_off, canvas_h).ok()?;
    apply_post_adjustments(&mut frame, canvas_w as usize, canvas_h as usize, opts);
    Some(pack_upright_buffer_to_fb(
        &frame,
        canvas_w,
        canvas_h,
        canvas_w,
        canvas_h,
        fb_spec,
        opts.dark_mode,
        generation,
    ))
}

/// Render a [`SpreadPair`] onto the full framebuffer with unified gutter,
/// contrast, sharpen, spatial dithering, and XOR-folded dark mode.
#[allow(clippy::too_many_arguments)]
pub fn render_double_spread_to_fb(
    pair: SpreadPair,
    first: (&[u8], u32, u32),
    second: Option<(&[u8], u32, u32)>,
    rtl: bool,
    fb_spec: FrameRenderSpec,
    opts: ComicRenderOptions,
    generation: u64,
) -> Option<GrayImageRef> {
    let (canvas_w, canvas_h) = upright_canvas_size(fb_spec);
    if canvas_w == 0 || canvas_h == 0 {
        return None;
    }
    match (pair, second) {
        (SpreadPair::Pair { .. }, Some(second_page)) => {
            let order = if rtl {
                SpreadOrder::Rtl
            } else {
                SpreadOrder::Ltr
            };
            let composer = DoubleSpreadComposer::new(order)
                .with_gutter(opts.spread_gutter_px)
                .with_background(0xFF);
            let mut composed = composer
                .compose_pair(first, second_page, canvas_w, canvas_h)
                .ok()?;
            apply_post_adjustments(
                &mut composed.pixels,
                composed.width as usize,
                composed.height as usize,
                opts,
            );
            Some(pack_upright_buffer_to_fb(
                &composed.pixels,
                composed.width,
                composed.height,
                canvas_w,
                canvas_h,
                fb_spec,
                opts.dark_mode,
                generation,
            ))
        }
        _ => {
            let (p_px, p_w, p_h) = first;
            let plan = plan_image_fit(
                p_w,
                p_h,
                canvas_w,
                canvas_h,
                opts.fit_mode,
                FitOptions::default(),
            )?;
            let mut scaled = resize_gray_triangle_q15(
                p_px,
                p_w,
                p_h,
                SourceRect {
                    x: plan.src_crop.x,
                    y: plan.src_crop.y,
                    width: plan.src_crop.width,
                    height: plan.src_crop.height,
                },
                plan.dst_width,
                plan.dst_height,
            )
            .ok()?;
            apply_post_adjustments(
                &mut scaled,
                plan.dst_width as usize,
                plan.dst_height as usize,
                opts,
            );
            Some(pack_upright_buffer_to_fb(
                &scaled,
                plan.dst_width,
                plan.dst_height,
                canvas_w,
                canvas_h,
                fb_spec,
                opts.dark_mode,
                generation,
            ))
        }
    }
}

/// Crop and upscale one half of a wide two-page spread (`take_right_half = true`
/// for the first half in RTL manga).
pub fn split_wide_spread_to_fb(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    take_right_half: bool,
    fb_spec: FrameRenderSpec,
    opts: ComicRenderOptions,
    generation: u64,
) -> Option<GrayImageRef> {
    if src_w < 2 || src_h == 0 || src.len() < (src_w as usize).saturating_mul(src_h as usize) {
        return None;
    }
    let half_w = src_w / 2;
    let x0 = if take_right_half { src_w - half_w } else { 0 };
    render_panel_box_to_fb(
        src,
        src_w,
        src_h,
        (x0, 0, half_w, src_h),
        fb_spec,
        opts,
        generation,
    )
}

/// Crop a `(x, y, w, h)` panel box from `src` directly via [`SourceRect`]
/// (zero intermediate crop allocation) and scale-to-fit onto the full
/// framebuffer with unified contrast, sharpen, dithering, and XOR dark mode.
pub fn render_panel_box_to_fb(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    box_rect: (u32, u32, u32, u32),
    fb_spec: FrameRenderSpec,
    opts: ComicRenderOptions,
    generation: u64,
) -> Option<GrayImageRef> {
    let (canvas_w, canvas_h) = upright_canvas_size(fb_spec);
    let (bx, by, bw, bh) = box_rect;
    let rx = bx.min(src_w.saturating_sub(1));
    let ry = by.min(src_h.saturating_sub(1));
    let rw = bw.min(src_w.saturating_sub(rx));
    let rh = bh.min(src_h.saturating_sub(ry));
    if rw == 0 || rh == 0 || canvas_w == 0 || canvas_h == 0 {
        return None;
    }
    if src.len() < (src_w as usize).saturating_mul(src_h as usize) {
        return None;
    }
    let plan = plan_image_fit(
        rw,
        rh,
        canvas_w,
        canvas_h,
        FitMode::Contain,
        FitOptions::default(),
    )?;
    let mut scaled = resize_gray_triangle_q15(
        src,
        src_w,
        src_h,
        SourceRect {
            x: rx,
            y: ry,
            width: rw,
            height: rh,
        },
        plan.dst_width,
        plan.dst_height,
    )
    .ok()?;
    apply_post_adjustments(
        &mut scaled,
        plan.dst_width as usize,
        plan.dst_height as usize,
        opts,
    );
    Some(pack_upright_buffer_to_fb(
        &scaled,
        plan.dst_width,
        plan.dst_height,
        canvas_w,
        canvas_h,
        fb_spec,
        opts.dark_mode,
        generation,
    ))
}

/// Crop the visible sub-rect defined by [`ZoomPanState`] from `src` and scale
/// to the full framebuffer with unified post-adjustments and XOR dark mode.
pub fn render_zoomed_page_to_fb(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    zoom_pan: &ZoomPanState,
    fb_spec: FrameRenderSpec,
    opts: ComicRenderOptions,
    generation: u64,
) -> Option<GrayImageRef> {
    let crop = zoom_pan.visible_source_rect(src_w, src_h);
    render_panel_box_to_fb(
        src,
        src_w,
        src_h,
        (crop.x, crop.y, crop.width, crop.height),
        fb_spec,
        opts,
        generation,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xor_dark_mode_matches_explicit_pixel_inversion() {
        let spec = FrameRenderSpec {
            width: 64,
            height: 80,
            rotation: 0,
            invert: true,
            black_and_white: false,
        };
        let src: Vec<u8> = (0..(64 * 80)).map(|i| ((i * 17) & 0xFF) as u8).collect();
        let inv_src: Vec<u8> = src.iter().map(|&p| 255u8.saturating_sub(p)).collect();

        let via_xor = pack_upright_buffer_to_fb(&src, 64, 80, 64, 80, spec, true, 1);
        let via_cpu = pack_upright_buffer_to_fb(&inv_src, 64, 80, 64, 80, spec, false, 1);
        assert_eq!(via_xor.pixels.as_ref(), via_cpu.pixels.as_ref());
        assert_eq!(via_xor.preencoded_spec, Some(spec));
    }

    #[test]
    fn vertical_strip_and_double_spread_apply_dither_and_dark_mode() {
        let spec = FrameRenderSpec {
            width: 80,
            height: 60,
            rotation: 0,
            invert: false,
            black_and_white: false,
        };
        let tile: Arc<[u8]> = Arc::from(vec![128u8; 80 * 40]);
        let opts = ComicRenderOptions {
            dark_mode: true,
            dither: SpatialDither::Bayer8,
            ..ComicRenderOptions::default()
        };
        let strip = render_vertical_strip_to_fb(
            &[(Arc::clone(&tile), 80, 40), (tile, 80, 40)],
            10,
            spec,
            opts,
            2,
        )
        .unwrap();
        assert_eq!(strip.pixels.len(), 80 * 60);
        assert!(strip.pixels.iter().any(|&p| p != strip.pixels[0]));

        let left = vec![120u8; 40 * 60];
        let right = vec![140u8; 40 * 60];
        let spread = render_double_spread_to_fb(
            SpreadPair::Pair {
                left: 1,
                right: 0,
                primary: 0,
            },
            (&left, 40, 60),
            Some((&right, 40, 60)),
            true,
            spec,
            opts,
            3,
        )
        .unwrap();
        assert_eq!(spread.pixels.len(), 80 * 60);
        assert!(spread.pixels.iter().any(|&p| p != spread.pixels[0]));
    }
}
