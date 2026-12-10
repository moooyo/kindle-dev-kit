//! Unified comic reader viewport engine shared by `bilicomics` and `aidokuForKindle`.
//!
//! Consolidates the mode-aware viewport composition previously duplicated in
//! each comic app's imaging bridge:
//! - [`pack_prepared_page_to_fb`]: zero-copy pre-encoded fast path when
//!   `PreparedComicPage.image` already matches `fb_spec` and light mode, with
//!   clean canonical-gray repacking fallback.
//! - [`compute_vertical_strip_height`]: scaled virtual height calculation for
//!   multi-tile webtoon strips.
//! - [`split_wide_spread_pair_to_fb`]: wide-spread check + RTL/LTR portrait
//!   half-frame splitting (`[GrayImageRef; 2]`).
//! - [`compose_comic_viewport`]: single mode-aware composer covering
//!   `DoubleSpread`, `VerticalStrip`, `ZoomPan`, `PanelSplit`, and `Single`
//!   (RTL/LTR) with zero-copy fast path and non-blocking `Pending` signaling.

use std::sync::Arc;

use kindle_eink_ui::types::GrayImageRef;
use kindle_hw::epdc::FrameRenderSpec;
use kindle_imaging::DoubleSpreadComposer;

use crate::prefetch::PreparedComicPage;
use crate::render::{
    ComicRenderOptions, pack_prepared_page_with_adjustments, pack_upright_buffer_to_fb,
    render_double_spread_to_fb, render_panel_box_to_fb, render_vertical_strip_to_fb,
    render_zoomed_page_to_fb, split_wide_spread_to_fb, upright_canvas_size,
};
use crate::viewport::{ComicReaderController, ReadingMode, SpreadPair};

/// Maximum adjacent webtoon tiles stitched into a single vertical-strip window.
pub const MAX_VERTICAL_STRIP_WINDOW_TILES: usize = 3;

/// Mode-independent rendering configuration for [`compose_comic_viewport`].
#[derive(Clone, Copy, Debug, Default)]
pub struct ComicViewportOptions {
    /// Post-processing & framebuffer render options (dark mode, contrast,
    /// sharpen, spatial dither, spread gutter, fit mode).
    pub render: ComicRenderOptions,
    /// True when the host's prefetch pipeline already baked contrast, sharpen,
    /// dither, and dark mode into `PreparedComicPage.image`, so single-page
    /// mode can adopt `prepared.image` directly without double-applying them.
    pub prepared_includes_adjustments: bool,
    /// When true in single-page RTL/LTR mode, wide landscape spreads are split
    /// to their first portrait half in reading order.
    pub split_wide_single: bool,
}

/// Rendered comic viewport frame returned by [`compose_comic_viewport`].
#[derive(Clone, Debug)]
pub struct ComicViewportFrame {
    /// Final framebuffer-ready raster (pre-encoded for direct scanout when possible).
    pub image: GrayImageRef,
    /// Primary prepared page backing this frame when single/panel/zoom modes used one.
    pub prepared: Option<Arc<PreparedComicPage>>,
    /// Updated virtual vertical-strip height when rendered in `ReadingMode::VerticalStrip`.
    pub vertical_strip_total_height: Option<u32>,
    /// True when the zero-copy `prepared.image` fast path was returned untouched.
    pub used_direct_prepared: bool,
}

/// Result of attempting to compose the active comic reader viewport.
#[derive(Clone, Debug)]
pub enum ComicViewportOutcome {
    Ready(ComicViewportFrame),
    Pending,
}

/// Compute the total scaled virtual height of a sequence of vertical-strip
/// tiles when scaled proportionally to `canvas_w` (clamped to at least `canvas_h`).
pub fn compute_vertical_strip_height(
    tiles: &[(Arc<[u8]>, u32, u32)],
    canvas_w: u32,
    canvas_h: u32,
) -> u32 {
    if canvas_w == 0 {
        return canvas_h;
    }
    tiles
        .iter()
        .filter(|(px, w, h)| *w > 0 && *h > 0 && px.len() >= (*w as usize).saturating_mul(*h as usize))
        .fold(0u32, |acc, (_, w, h)| {
            let scaled =
                ((u64::from(*h) * u64::from(canvas_w) + u64::from(*w) / 2) / u64::from(*w)).max(1)
                    as u32;
            acc.saturating_add(scaled)
        })
        .max(canvas_h)
}

/// Split a wide landscape two-page spread into `[first_half, second_half]` in
/// reading order (`rtl = true` yields right-half first, then left-half).
///
/// Returns `None` if `(src_w, src_h)` does not qualify as a wide spread.
pub fn split_wide_spread_pair_to_fb(
    canonical_gray: &[u8],
    src_w: u32,
    src_h: u32,
    rtl: bool,
    fb_spec: FrameRenderSpec,
    options: ComicRenderOptions,
    generation: u64,
) -> Option<[GrayImageRef; 2]> {
    if !DoubleSpreadComposer::is_wide_spread(src_w, src_h) {
        return None;
    }
    let first = split_wide_spread_to_fb(
        canonical_gray,
        src_w,
        src_h,
        rtl,
        fb_spec,
        options,
        generation,
    )?;
    let second = split_wide_spread_to_fb(
        canonical_gray,
        src_w,
        src_h,
        !rtl,
        fb_spec,
        options,
        generation.wrapping_add(1),
    )?;
    Some([first, second])
}

/// Pack a [`PreparedComicPage`] into a framebuffer-ready [`GrayImageRef`],
/// returning `prepared.image` verbatim (zero-copy direct scanout) when its
/// pre-encoded spec already matches `fb_spec` (`ComicPrefetchPipeline` bakes
/// `dark_mode` and `dither` during prefetch).
pub fn pack_prepared_page_to_fb(
    prepared: &PreparedComicPage,
    fb_spec: FrameRenderSpec,
    dark_mode: bool,
    generation: u64,
) -> GrayImageRef {
    let matches_spec = prepared.image.preencoded_spec.is_some_and(|s| {
        s.width == fb_spec.width
            && s.height == fb_spec.height
            && s.rotation == fb_spec.rotation
            && s.invert == fb_spec.invert
    }) && prepared.image.width == fb_spec.width
        && prepared.image.height == fb_spec.height;
    if matches_spec {
        let mut img = prepared.image.clone();
        img.generation = generation;
        return img;
    }
    if let Some(canonical) = prepared.canonical_gray.as_deref() {
        let (canvas_w, canvas_h) = upright_canvas_size(fb_spec);
        return pack_upright_buffer_to_fb(
            canonical,
            prepared.display_width,
            prepared.display_height,
            canvas_w,
            canvas_h,
            fb_spec,
            dark_mode,
            generation,
        );
    }
    let mut img = prepared.image.clone();
    img.generation = generation;
    if img.width == fb_spec.width && img.height == fb_spec.height {
        img.preencoded_spec = Some(fb_spec);
    }
    img
}

/// Compose the active comic reader viewport across all 5 reading modes
/// (`DoubleSpread`, `VerticalStrip`, `ZoomPan`, `PanelSplit`, and `Single`
/// RTL/LTR).
///
/// - `load_prepared(page_index)` returns the prepared page (from cache or
///   bounded wait) or `None` when still decoding/downloading.
/// - `load_strip_tile(page_index)` returns raw canonical Gray8 `(pixels, w, h)`
///   for `ReadingMode::VerticalStrip` seam stitching (callers may supply native
///   strip tiles or fall back to `PreparedComicPage.canonical_gray`).
#[allow(clippy::too_many_arguments)]
pub fn compose_comic_viewport<FP, FS>(
    ctrl: &mut ComicReaderController,
    page_index: usize,
    total_pages: usize,
    rtl: bool,
    fb_spec: FrameRenderSpec,
    viewport_opts: ComicViewportOptions,
    generation: u64,
    mut load_prepared: FP,
    mut load_strip_tile: FS,
) -> ComicViewportOutcome
where
    FP: FnMut(usize) -> Option<Arc<PreparedComicPage>>,
    FS: FnMut(usize) -> Option<(Arc<[u8]>, u32, u32)>,
{
    if total_pages == 0 || page_index >= total_pages {
        return ComicViewportOutcome::Pending;
    }
    let options = viewport_opts.render;

    // 1. Zoomed viewport takes precedence when zoom > 1.0.
    if ctrl.zoom_pan.is_zoomed() {
        let Some(prepared) = load_prepared(page_index) else {
            return ComicViewportOutcome::Pending;
        };
        if let Some(gray) = prepared.canonical_gray.as_deref()
            && let Some(zoomed) = render_zoomed_page_to_fb(
                gray,
                prepared.display_width,
                prepared.display_height,
                &ctrl.zoom_pan,
                fb_spec,
                options,
                generation,
            )
        {
            return ComicViewportOutcome::Ready(ComicViewportFrame {
                image: zoomed,
                prepared: Some(prepared),
                vertical_strip_total_height: None,
                used_direct_prepared: false,
            });
        }
        return finish_single_prepared(prepared, fb_spec, viewport_opts, generation);
    }

    // 2. Mode-specific composition.
    match ctrl.mode() {
        ReadingMode::DoubleSpread => {
            if let Some(spread) = ctrl.current_spread() {
                match spread {
                    SpreadPair::Single(single_idx) => {
                        let Some(prepared) = load_prepared(single_idx) else {
                            return ComicViewportOutcome::Pending;
                        };
                        return finish_single_prepared(prepared, fb_spec, viewport_opts, generation);
                    }
                    SpreadPair::Pair {
                        left,
                        right,
                        primary,
                    } => {
                        let partner = if primary == right { left } else { right };
                        let Some(p1) = load_prepared(primary) else {
                            return ComicViewportOutcome::Pending;
                        };
                        let Some(p2) = load_prepared(partner) else {
                            return ComicViewportOutcome::Pending;
                        };
                        let pair_is_rtl = primary == right && left != right;
                        if let (Some(g1), Some(g2)) =
                            (p1.canonical_gray.as_deref(), p2.canonical_gray.as_deref())
                            && let Some(img) = render_double_spread_to_fb(
                                spread,
                                (g1, p1.display_width, p1.display_height),
                                Some((g2, p2.display_width, p2.display_height)),
                                pair_is_rtl,
                                fb_spec,
                                options,
                                generation,
                            )
                        {
                            return ComicViewportOutcome::Ready(ComicViewportFrame {
                                image: img,
                                prepared: None,
                                vertical_strip_total_height: None,
                                used_direct_prepared: false,
                            });
                        }
                        return finish_single_prepared(p1, fb_spec, viewport_opts, generation);
                    }
                }
            }
            let Some(prepared) = load_prepared(page_index) else {
                return ComicViewportOutcome::Pending;
            };
            finish_single_prepared(prepared, fb_spec, viewport_opts, generation)
        }
        ReadingMode::VerticalStrip => {
            let (cw, ch) = upright_canvas_size(fb_spec);
            let end = (page_index + MAX_VERTICAL_STRIP_WINDOW_TILES).min(total_pages);
            let mut tiles = Vec::with_capacity(end - page_index);
            for idx in page_index..end {
                if let Some(tile) = load_strip_tile(idx) {
                    tiles.push(tile);
                } else {
                    break;
                }
            }
            if !tiles.is_empty() {
                let total_h = compute_vertical_strip_height(&tiles, cw, ch);
                if ctrl.vertical.total_scaled_height != total_h {
                    ctrl.vertical.reset_for_strip(total_h, false);
                }
                let (off_y, _) = ctrl.vertical.visible_window();
                if let Some(sliced) =
                    render_vertical_strip_to_fb(&tiles, off_y, fb_spec, options, generation)
                {
                    return ComicViewportOutcome::Ready(ComicViewportFrame {
                        image: sliced,
                        prepared: None,
                        vertical_strip_total_height: Some(total_h),
                        used_direct_prepared: false,
                    });
                }
            }
            let Some(prepared) = load_prepared(page_index) else {
                return ComicViewportOutcome::Pending;
            };
            finish_single_prepared(prepared, fb_spec, viewport_opts, generation)
        }
        ReadingMode::PanelSplit => {
            let Some(prepared) = load_prepared(page_index) else {
                return ComicViewportOutcome::Pending;
            };
            if let Some(gray) = prepared.canonical_gray.as_deref() {
                ctrl.panels.load_from_gray(
                    gray,
                    prepared.display_width,
                    prepared.display_height,
                    rtl,
                    false,
                );
                if let Some(panel_box) = ctrl.current_panel()
                    && let Some(panel_img) = render_panel_box_to_fb(
                        gray,
                        prepared.display_width,
                        prepared.display_height,
                        panel_box,
                        fb_spec,
                        options,
                        generation,
                    )
                {
                    return ComicViewportOutcome::Ready(ComicViewportFrame {
                        image: panel_img,
                        prepared: Some(prepared),
                        vertical_strip_total_height: None,
                        used_direct_prepared: false,
                    });
                }
            }
            finish_single_prepared(prepared, fb_spec, viewport_opts, generation)
        }
        ReadingMode::RightToLeft | ReadingMode::LeftToRight => {
            let Some(prepared) = load_prepared(page_index) else {
                return ComicViewportOutcome::Pending;
            };
            if viewport_opts.split_wide_single
                && let Some(gray) = prepared.canonical_gray.as_deref()
                && let Some([first_half, _]) = split_wide_spread_pair_to_fb(
                    gray,
                    prepared.display_width,
                    prepared.display_height,
                    rtl,
                    fb_spec,
                    options,
                    generation,
                )
            {
                return ComicViewportOutcome::Ready(ComicViewportFrame {
                    image: first_half,
                    prepared: Some(prepared),
                    vertical_strip_total_height: None,
                    used_direct_prepared: false,
                });
            }
            finish_single_prepared(prepared, fb_spec, viewport_opts, generation)
        }
    }
}

fn finish_single_prepared(
    prepared: Arc<PreparedComicPage>,
    fb_spec: FrameRenderSpec,
    viewport_opts: ComicViewportOptions,
    generation: u64,
) -> ComicViewportOutcome {
    let options = viewport_opts.render;
    let needs_post = !viewport_opts.prepared_includes_adjustments
        && (options.contrast != 0 || (options.sharpen.is_finite() && options.sharpen > 0.05));
    let matches_spec = prepared.image.preencoded_spec.is_some_and(|s| {
        s.width == fb_spec.width
            && s.height == fb_spec.height
            && s.rotation == fb_spec.rotation
            && s.invert == fb_spec.invert
    }) && prepared.image.width == fb_spec.width
        && prepared.image.height == fb_spec.height;
    if !needs_post && matches_spec {
        let mut img = prepared.image.clone();
        img.generation = generation;
        return ComicViewportOutcome::Ready(ComicViewportFrame {
            image: img,
            prepared: Some(prepared),
            vertical_strip_total_height: None,
            used_direct_prepared: true,
        });
    }
    let img = if !needs_post {
        pack_prepared_page_to_fb(&prepared, fb_spec, options.dark_mode, generation)
    } else {
        let mut adjusted =
            pack_prepared_page_with_adjustments(&prepared, fb_spec, options, generation);
        adjusted.generation = generation;
        adjusted
    };
    ComicViewportOutcome::Ready(ComicViewportFrame {
        image: img,
        prepared: Some(prepared),
        vertical_strip_total_height: None,
        used_direct_prepared: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewport::SpreadOptions;
    use kindle_eink_ui::types::SurfaceClass;
    use kindle_imaging::SpatialDither;

    fn test_spec() -> FrameRenderSpec {
        FrameRenderSpec {
            width: 120,
            height: 160,
            rotation: 0,
            invert: false,
            black_and_white: false,
        }
    }

    fn make_prepared(
        page_index: usize,
        w: u32,
        h: u32,
        fill: u8,
        spec: FrameRenderSpec,
    ) -> Arc<PreparedComicPage> {
        let gray = vec![fill; (w * h) as usize];
        let image = pack_upright_buffer_to_fb(
            &gray,
            w,
            h,
            spec.width,
            spec.height,
            spec,
            false,
            page_index as u64 + 1,
        );
        Arc::new(PreparedComicPage {
            page_index,
            image,
            source_width: w,
            source_height: h,
            display_width: w,
            display_height: h,
            crop_box: (0, 0, w, h),
            canonical_gray: Some(Arc::from(gray)),
        })
    }

    #[test]
    fn single_mode_hits_zero_copy_direct_prepared_fast_path() {
        let spec = test_spec();
        let p0 = make_prepared(0, 120, 160, 0xCC, spec);
        let mut ctrl = ComicReaderController::new(ReadingMode::RightToLeft, 120, 160);
        let out = compose_comic_viewport(
            &mut ctrl,
            0,
            3,
            true,
            spec,
            ComicViewportOptions::default(),
            42,
            |idx| (idx == 0).then(|| Arc::clone(&p0)),
            |_| None,
        );
        let ComicViewportOutcome::Ready(frame) = out else {
            panic!("expected Ready frame");
        };
        assert!(frame.used_direct_prepared);
        assert_eq!(frame.image.generation, 42);
        assert_eq!(frame.image.class, SurfaceClass::PhotoRaw);
        assert!(frame.image.preencoded_spec.is_some());
    }

    #[test]
    fn double_spread_returns_pending_when_partner_missing_and_ready_when_both_present() {
        let spec = test_spec();
        let p1 = make_prepared(1, 80, 140, 0x40, spec);
        let p2 = make_prepared(2, 80, 140, 0xC0, spec);
        let mut ctrl = ComicReaderController::new(ReadingMode::DoubleSpread, 120, 160);
        ctrl.set_spread_options(
            SpreadOptions {
                cover_alone: true,
                rtl: true,
                wide_aspect_threshold: 1.15,
            },
            &[(80, 140), (80, 140), (80, 140)],
        );
        ctrl.set_page_index(1);

        // Partner (page 2) missing -> Pending.
        let pending = compose_comic_viewport(
            &mut ctrl,
            1,
            3,
            true,
            spec,
            ComicViewportOptions::default(),
            10,
            |idx| (idx == 1).then(|| Arc::clone(&p1)),
            |_| None,
        );
        assert!(matches!(pending, ComicViewportOutcome::Pending));

        // Both present -> Ready composite spread.
        let ready = compose_comic_viewport(
            &mut ctrl,
            1,
            3,
            true,
            spec,
            ComicViewportOptions {
                render: ComicRenderOptions {
                    spread_gutter_px: 6,
                    ..ComicRenderOptions::default()
                },
                ..ComicViewportOptions::default()
            },
            11,
            |idx| match idx {
                1 => Some(Arc::clone(&p1)),
                2 => Some(Arc::clone(&p2)),
                _ => None,
            },
            |_| None,
        );
        let ComicViewportOutcome::Ready(frame) = ready else {
            panic!("expected Ready double spread");
        };
        assert!(!frame.used_direct_prepared);
        assert_eq!(frame.image.width, spec.width);
        assert_eq!(frame.image.height, spec.height);
    }

    #[test]
    fn vertical_strip_stitches_adjacent_tiles_and_updates_strip_height() {
        let spec = test_spec();
        let t0: (Arc<[u8]>, u32, u32) = (Arc::from(vec![0x30u8; 60 * 100]), 60, 100);
        let t1: (Arc<[u8]>, u32, u32) = (Arc::from(vec![0xD0u8; 60 * 100]), 60, 100);
        let mut ctrl = ComicReaderController::new(ReadingMode::VerticalStrip, 120, 160);
        let out = compose_comic_viewport(
            &mut ctrl,
            0,
            2,
            false,
            spec,
            ComicViewportOptions::default(),
            20,
            |_| None,
            |idx| match idx {
                0 => Some(t0.clone()),
                1 => Some(t1.clone()),
                _ => None,
            },
        );
        let ComicViewportOutcome::Ready(frame) = out else {
            panic!("expected Ready vertical strip");
        };
        assert_eq!(frame.vertical_strip_total_height, Some(400));
        assert_eq!(ctrl.vertical.total_scaled_height, 400);
    }

    #[test]
    fn split_wide_spread_pair_rejects_portrait_and_splits_landscape_in_order() {
        let spec = test_spec();
        let portrait = vec![0x80u8; 80 * 120];
        assert!(
            split_wide_spread_pair_to_fb(
                &portrait,
                80,
                120,
                true,
                spec,
                ComicRenderOptions::default(),
                1,
            )
            .is_none()
        );

        // Landscape spread: left half dark (0x20), right half light (0xE0).
        let (sw, sh) = (240u32, 160u32);
        let mut wide = vec![0xE0u8; (sw * sh) as usize];
        for y in 0..sh {
            for x in 0..(sw / 2) {
                wide[(y * sw + x) as usize] = 0x20;
            }
        }
        let [first, second] = split_wide_spread_pair_to_fb(
            &wide,
            sw,
            sh,
            true,
            spec,
            ComicRenderOptions {
                dither: SpatialDither::Off,
                ..ComicRenderOptions::default()
            },
            7,
        )
        .expect("wide spread must split into 2 halves");
        assert_eq!(first.generation, 7);
        assert_eq!(second.generation, 8);
        let avg = |img: &GrayImageRef| -> u32 {
            let sum: u64 = img.pixels.iter().map(|&b| u64::from(b)).sum();
            (sum / img.pixels.len().max(1) as u64) as u32
        };
        // RTL: right (light) half comes first, left (dark) half comes second.
        assert!(avg(&first) > avg(&second) + 80);
    }
}
