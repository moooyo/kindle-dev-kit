//! Prioritized background comic prefetch pipeline (`ComicPrefetchPipeline`).
//!
//! Runs a dedicated single worker thread executing:
//! `decode_gray -> border_crop -> fit -> Q15 Triangle resize -> contrast LUT ->
//! spatial dither -> preencode_native_gray`
//! in strict priority order (`current > +1 > +2 > -1`) with generation-based
//! cancellation on rapid page turns and a byte-bounded RAM [`WeightedLru`]
//! (`24 MiB` KPW6 / `48 MiB` KSC).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use kindle_eink_ui::types::{GrayImageRef, SurfaceClass};
use kindle_hw::epdc::FrameRenderSpec;
use kindle_hw::weighted_lru::{OversizePolicy, WeightedLru};
use kindle_imaging::{
    FitMode, FitOptions, SourceRect, SpatialDither, apply_contrast_lut_inplace,
    apply_spatial_dither_with_cancel, detect_content_crop_box, normalize_rotation_deg,
    plan_image_fit, preencode_native_gray, preencode_output_dimensions,
    resize_gray_triangle_q15_into_with_cancel,
};

/// Default RAM budget for decoded/pre-encoded pages on Kindle Paperwhite 6.
pub const KPW6_RAM_BUDGET_BYTES: usize = 24 * 1024 * 1024;
/// Default RAM budget for decoded/pre-encoded pages on Kindle Scribe.
pub const SCRIBE_RAM_BUDGET_BYTES: usize = 48 * 1024 * 1024;

/// Raw decoded 8-bit grayscale page returned by [`ComicPageDecoder`].
#[derive(Clone, Debug)]
pub struct DecodedGrayPage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Pluggable source page decoder implemented by `bilicomics` / `aidokuForKindle`.
pub trait ComicPageDecoder: Send + Sync + 'static {
    fn decode_gray(
        &self,
        page_index: usize,
        cancelled: &AtomicBool,
    ) -> Result<DecodedGrayPage, String>;
}

/// Strict prefetch priority order (`Current > Next1 > Next2 > Prev1`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum PrefetchPriority {
    Current = 0,
    Next1 = 1,
    Next2 = 2,
    Prev1 = 3,
}

/// Pipeline processing and cache parameters for [`ComicPrefetchPipeline`].
#[derive(Clone, Debug, PartialEq)]
pub struct PrefetchPipelineConfig {
    pub viewport_w: u32,
    pub viewport_h: u32,
    pub rotation_deg: u16,
    /// Hardware framebuffer polarity (`true` when `/dev/fb0` is in `Y8INV` mode).
    pub invert_y8: bool,
    /// Logical reader dark mode. Combined via XOR with `invert_y8` so software
    /// dark mode pre-inverts pixels while `FrameRenderSpec.invert` always matches
    /// the hardware framebuffer polarity (`invert_y8`).
    pub dark_mode: bool,
    /// Center-pad the fitted image into a full `(viewport_w, viewport_h)` canvas
    /// prior to native pre-encoding so `PhysicalSurface::blit_image` hits its
    /// zero-copy scanout path without UI-thread re-encoding.
    pub pad_to_viewport: bool,
    /// Target physical framebuffer row stride in bytes (`0` = tightly packed).
    pub dst_stride: usize,
    pub crop_borders: bool,
    pub white_threshold: u8,
    pub crop_margin_px: u32,
    pub black_point: u8,
    pub white_point: u8,
    pub gamma: f32,
    pub dither: SpatialDither,
    pub ram_budget_bytes: usize,
    pub max_cached_pages: Option<usize>,
    /// Retain canonical (unrotated, non-inverted) Gray8 copy for zoom/panel
    /// re-rasterization without re-decoding the compressed image.
    pub retain_canonical_gray: bool,
}

impl Default for PrefetchPipelineConfig {
    fn default() -> Self {
        Self::for_kpw6()
    }
}

impl PrefetchPipelineConfig {
    pub fn for_kpw6() -> Self {
        Self {
            viewport_w: 1272,
            viewport_h: 1696,
            rotation_deg: 0,
            invert_y8: false,
            dark_mode: false,
            pad_to_viewport: true,
            dst_stride: 0,
            crop_borders: true,
            white_threshold: 247,
            crop_margin_px: 2,
            black_point: 0,
            white_point: 255,
            gamma: 1.0,
            dither: SpatialDither::Bayer8,
            ram_budget_bytes: KPW6_RAM_BUDGET_BYTES,
            max_cached_pages: Some(12),
            retain_canonical_gray: false,
        }
    }

    pub fn for_scribe() -> Self {
        Self {
            viewport_w: 1860,
            viewport_h: 2480,
            ram_budget_bytes: SCRIBE_RAM_BUDGET_BYTES,
            max_cached_pages: Some(16),
            ..Self::for_kpw6()
        }
    }
}

/// Pre-encoded comic page ready for zero-copy EPDC scanout.
#[derive(Clone, Debug)]
pub struct PreparedComicPage {
    pub page_index: usize,
    pub source_width: u32,
    pub source_height: u32,
    pub crop_box: (u32, u32, u32, u32),
    pub display_width: u32,
    pub display_height: u32,
    /// Always tagged [`SurfaceClass::PhotoRaw`] with native `preencoded_spec`.
    pub image: GrayImageRef,
    /// Optional canonical upright Gray8 copy for zoom/panel re-rasterization.
    pub canonical_gray: Option<Arc<[u8]>>,
}

impl PreparedComicPage {
    pub fn byte_weight(&self) -> usize {
        self.image
            .pixels
            .len()
            .saturating_add(self.canonical_gray.as_ref().map_or(0, |b| b.len()))
    }
}

#[derive(Clone, Copy, Debug)]
struct PendingRequest {
    page_index: usize,
    priority: PrefetchPriority,
    generation: u64,
}

struct ActiveJob {
    page_index: usize,
    cancel: Arc<AtomicBool>,
}

struct SharedPipeline {
    config: PrefetchPipelineConfig,
    queue: Vec<PendingRequest>,
    cache: WeightedLru<usize, Arc<PreparedComicPage>>,
    active: Option<ActiveJob>,
    next_image_gen: u64,
    shutdown: bool,
}

/// Real background worker thread decoding, cropping, contrast-stretching,
/// Triangle-resizing, dithering, and pre-encoding comic pages in strict
/// priority order (`current > +1 > +2 > -1`).
pub struct ComicPrefetchPipeline {
    generation: Arc<AtomicU64>,
    state: Arc<Mutex<SharedPipeline>>,
    wake_worker: Arc<Condvar>,
    wake_waiters: Arc<Condvar>,
    worker: Option<JoinHandle<()>>,
}

impl ComicPrefetchPipeline {
    pub fn new<D: ComicPageDecoder>(decoder: Arc<D>, config: PrefetchPipelineConfig) -> Self {
        let generation = Arc::new(AtomicU64::new(1));
        let cache = WeightedLru::new(config.ram_budget_bytes, config.max_cached_pages);
        let state = Arc::new(Mutex::new(SharedPipeline {
            config,
            queue: Vec::new(),
            cache,
            active: None,
            next_image_gen: 1,
            shutdown: false,
        }));
        let wake_worker = Arc::new(Condvar::new());
        let wake_waiters = Arc::new(Condvar::new());

        let t_gen = Arc::clone(&generation);
        let t_state = Arc::clone(&state);
        let t_wake_worker = Arc::clone(&wake_worker);
        let t_wake_waiters = Arc::clone(&wake_waiters);

        let handle = thread::Builder::new()
            .name("comic-prefetch".into())
            .spawn(move || {
                prefetch_worker_loop(decoder, t_gen, t_state, t_wake_worker, t_wake_waiters);
            })
            .expect("spawn comic-prefetch worker thread");

        Self {
            generation,
            state,
            wake_worker,
            wake_waiters,
            worker: Some(handle),
        }
    }

    /// Current pipeline cancellation generation.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Re-target the prefetch window around `current` (`0..total_pages`) in
    /// strict priority order: `current > +1 > +2 > -1`.
    ///
    /// Advances the cancellation generation and cancels any stale in-flight job
    /// that is not already preparing `current`.
    pub fn set_current_page(&self, current: usize, total_pages: usize) -> u64 {
        let new_gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let Ok(mut guard) = self.state.lock() else {
            return new_gen;
        };

        // Cancel any active in-flight decode unless it is already working on `current`
        // and has not already been cancelled by an earlier `clear()` / `reconfigure()`.
        let active_matches_current = guard
            .active
            .as_ref()
            .is_some_and(|job| job.page_index == current && !job.cancel.load(Ordering::Acquire));
        if !active_matches_current
            && let Some(active) = guard.active.as_ref()
        {
            active.cancel.store(true, Ordering::Release);
        }

        guard.queue.clear();
        if current >= total_pages {
            return new_gen;
        }

        let mut targets: Vec<(usize, PrefetchPriority)> = Vec::with_capacity(4);
        targets.push((current, PrefetchPriority::Current));
        if current + 1 < total_pages {
            targets.push((current + 1, PrefetchPriority::Next1));
        }
        if current + 2 < total_pages {
            targets.push((current + 2, PrefetchPriority::Next2));
        }
        if current > 0 {
            targets.push((current - 1, PrefetchPriority::Prev1));
        }

        for (page_index, priority) in targets {
            // Promote already-cached pages without re-decoding.
            if guard.cache.get(&page_index).is_some() {
                continue;
            }
            if active_matches_current && page_index == current {
                continue;
            }
            guard.queue.push(PendingRequest {
                page_index,
                priority,
                generation: new_gen,
            });
        }
        guard.queue.sort_by_key(|req| req.priority);
        self.wake_worker.notify_one();
        new_gen
    }

    /// Non-blocking cache lookup (promotes hit to MRU).
    pub fn get_cached(&self, page_index: usize) -> Option<Arc<PreparedComicPage>> {
        let mut guard = self.state.lock().ok()?;
        guard.cache.get(&page_index).cloned()
    }

    /// Block up to `timeout` until `page_index` appears in the RAM cache.
    pub fn wait_for_page(
        &self,
        page_index: usize,
        timeout: Duration,
    ) -> Option<Arc<PreparedComicPage>> {
        let deadline = Instant::now() + timeout;
        let mut guard = self.state.lock().ok()?;
        loop {
            if let Some(page) = guard.cache.get(&page_index).cloned() {
                return Some(page);
            }
            let now = Instant::now();
            if now >= deadline || guard.shutdown {
                return None;
            }
            let rem = deadline.saturating_duration_since(now);
            let (next_guard, wait_res) = self.wake_waiters.wait_timeout(guard, rem).ok()?;
            guard = next_guard;
            if wait_res.timed_out() {
                return guard.cache.get(&page_index).cloned();
            }
        }
    }

    /// Update rendering/contrast/rotation configuration, cancelling pending work
    /// and flushing stale cached pages.
    pub fn reconfigure(&self, new_config: PrefetchPipelineConfig) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut guard) = self.state.lock() {
            if let Some(active) = guard.active.as_ref() {
                active.cancel.store(true, Ordering::Release);
            }
            guard.queue.clear();
            guard.cache = WeightedLru::new(new_config.ram_budget_bytes, new_config.max_cached_pages);
            guard.config = new_config;
        }
    }

    /// Cancel pending work and drop all cached pages (e.g. on chapter switch).
    pub fn clear(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut guard) = self.state.lock() {
            if let Some(active) = guard.active.as_ref() {
                active.cancel.store(true, Ordering::Release);
            }
            guard.queue.clear();
            guard.cache.clear();
        }
    }

    pub fn ram_bytes(&self) -> usize {
        self.state
            .lock()
            .map_or(0, |guard| guard.cache.total_bytes())
    }

    pub fn cached_page_count(&self) -> usize {
        self.state.lock().map_or(0, |guard| guard.cache.len())
    }
}

impl Drop for ComicPrefetchPipeline {
    fn drop(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut guard) = self.state.lock() {
            guard.shutdown = true;
            guard.queue.clear();
            if let Some(active) = guard.active.as_ref() {
                active.cancel.store(true, Ordering::Release);
            }
        }
        self.wake_worker.notify_all();
        self.wake_waiters.notify_all();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn prefetch_worker_loop<D: ComicPageDecoder>(
    decoder: Arc<D>,
    generation: Arc<AtomicU64>,
    state: Arc<Mutex<SharedPipeline>>,
    wake_worker: Arc<Condvar>,
    wake_waiters: Arc<Condvar>,
) {
    loop {
        let (req, cfg, cancel_flag) = {
            let Ok(mut guard) = state.lock() else {
                return;
            };
            while guard.queue.is_empty() && !guard.shutdown {
                let Ok(next_guard) = wake_worker.wait(guard) else {
                    return;
                };
                guard = next_guard;
            }
            if guard.shutdown {
                return;
            }
            let req = guard.queue.remove(0);
            let cancel = Arc::new(AtomicBool::new(false));
            guard.active = Some(ActiveJob {
                page_index: req.page_index,
                cancel: Arc::clone(&cancel),
            });
            (req, guard.config.clone(), cancel)
        };

        let prepared = if cancel_flag.load(Ordering::Acquire) {
            None
        } else {
            process_single_page(decoder.as_ref(), req.page_index, &cfg, &cancel_flag)
        };

        let Ok(mut guard) = state.lock() else {
            return;
        };
        guard.active = None;

        if let Some(mut page) = prepared {
            // Keep completed result unless explicitly cancelled or superseded by a
            // reconfiguration; even if generation bumped to make `req.page_index`
            // the new current page, storing it avoids duplicate decode work!
            let was_cancelled = cancel_flag.load(Ordering::Acquire);
            let still_current_gen = generation.load(Ordering::Acquire) == req.generation;
            let is_still_wanted = still_current_gen || !was_cancelled;
            if is_still_wanted && !guard.shutdown {
                let img_gen = guard.next_image_gen;
                guard.next_image_gen = guard.next_image_gen.wrapping_add(1).max(1);
                page.image.generation = img_gen;
                let weight = page.byte_weight();
                guard.cache.insert(
                    page.page_index,
                    Arc::new(page),
                    weight,
                    OversizePolicy::RemoveExisting,
                );
                wake_waiters.notify_all();
            }
        }
    }
}

fn process_single_page<D: ComicPageDecoder>(
    decoder: &D,
    page_index: usize,
    cfg: &PrefetchPipelineConfig,
    cancel: &AtomicBool,
) -> Option<PreparedComicPage> {
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    let decoded = decoder.decode_gray(page_index, cancel).ok()?;
    if cancel.load(Ordering::Acquire) || decoded.width == 0 || decoded.height == 0 {
        return None;
    }
    let expected = (decoded.width as usize).checked_mul(decoded.height as usize)?;
    if decoded.pixels.len() < expected {
        return None;
    }

    let crop_box = if cfg.crop_borders {
        detect_content_crop_box(
            &decoded.pixels,
            decoded.width,
            decoded.height,
            cfg.white_threshold,
            cfg.crop_margin_px,
        )
    } else {
        (0, 0, decoded.width, decoded.height)
    };
    if cancel.load(Ordering::Acquire) {
        return None;
    }

    let plan = plan_image_fit(
        crop_box.2,
        crop_box.3,
        cfg.viewport_w,
        cfg.viewport_h,
        FitMode::Contain,
        FitOptions {
            allow_upscale: true,
        },
    )?;

    let dst_len = (plan.dst_width as usize).checked_mul(plan.dst_height as usize)?;
    let mut resized = vec![0u8; dst_len];
    let crop = SourceRect {
        x: crop_box.0,
        y: crop_box.1,
        width: crop_box.2,
        height: crop_box.3,
    };
    resize_gray_triangle_q15_into_with_cancel(
        &decoded.pixels,
        decoded.width,
        decoded.height,
        crop,
        plan.dst_width,
        plan.dst_height,
        &mut resized,
        || {
            if cancel.load(Ordering::Acquire) {
                Err(())
            } else {
                Ok(())
            }
        },
    )
    .ok()?;

    apply_contrast_lut_inplace(&mut resized, cfg.black_point, cfg.white_point, cfg.gamma);
    if cancel.load(Ordering::Acquire) {
        return None;
    }

    apply_spatial_dither_with_cancel(
        &mut resized,
        plan.dst_width as usize,
        plan.dst_height as usize,
        cfg.dither,
        || {
            if cancel.load(Ordering::Acquire) {
                Err(())
            } else {
                Ok(())
            }
        },
    )
    .ok()?;

    let canonical_gray = if cfg.retain_canonical_gray {
        Some(Arc::from(resized.as_slice()))
    } else {
        None
    };

    let rot_deg = normalize_rotation_deg(cfg.rotation_deg);
    let pixel_invert = cfg.invert_y8 ^ cfg.dark_mode;
    let (pre_src_w, pre_src_h, pre_src_buf): (u32, u32, Vec<u8>) =
        if cfg.pad_to_viewport
            && cfg.viewport_w > 0
            && cfg.viewport_h > 0
            && (plan.dst_width != cfg.viewport_w || plan.dst_height != cfg.viewport_h)
        {
            let cw = cfg.viewport_w as usize;
            let ch = cfg.viewport_h as usize;
            let dw = plan.dst_width as usize;
            let dh = plan.dst_height as usize;
            let mut canvas = vec![0xFFu8; cw.checked_mul(ch)?];
            let ox = cw.saturating_sub(dw) / 2;
            let oy = ch.saturating_sub(dh) / 2;
            let copy_w = dw.min(cw.saturating_sub(ox));
            let copy_h = dh.min(ch.saturating_sub(oy));
            for row in 0..copy_h {
                let src_off = row * dw;
                let dst_off = (oy + row) * cw + ox;
                canvas[dst_off..dst_off + copy_w]
                    .copy_from_slice(&resized[src_off..src_off + copy_w]);
            }
            (cfg.viewport_w, cfg.viewport_h, canvas)
        } else {
            (plan.dst_width, plan.dst_height, resized)
        };

    let (fb_w, fb_h) = preencode_output_dimensions(pre_src_w, pre_src_h, rot_deg);
    let stride = cfg.dst_stride.max(fb_w as usize);
    let preencoded = preencode_native_gray(
        &pre_src_buf,
        pre_src_w,
        pre_src_h,
        rot_deg,
        pixel_invert,
        stride,
    );
    if preencoded.is_empty() || cancel.load(Ordering::Acquire) {
        return None;
    }

    let spec = FrameRenderSpec {
        width: fb_w,
        height: fb_h,
        rotation: u32::from(rot_deg),
        invert: cfg.invert_y8,
        black_and_white: false,
    };
    let image = GrayImageRef::from_preencoded(
        Arc::from(preencoded),
        spec,
        1,
        SurfaceClass::PhotoRaw,
    );

    Some(PreparedComicPage {
        page_index,
        source_width: decoded.width,
        source_height: decoded.height,
        crop_box,
        display_width: plan.dst_width,
        display_height: plan.dst_height,
        image,
        canonical_gray,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RecordingDecoder {
        order: Mutex<Vec<usize>>,
        delay: Duration,
    }

    impl ComicPageDecoder for RecordingDecoder {
        fn decode_gray(
            &self,
            page_index: usize,
            cancelled: &AtomicBool,
        ) -> Result<DecodedGrayPage, String> {
            if let Ok(mut log) = self.order.lock() {
                log.push(page_index);
            }
            if !self.delay.is_zero() {
                thread::sleep(self.delay);
            }
            if cancelled.load(Ordering::Acquire) {
                return Err("cancelled".into());
            }
            let w = 64u32;
            let h = 96u32;
            let mut pixels = vec![255u8; (w * h) as usize];
            // Centered dark panel inside white margins to exercise crop + resize + dither + preencode.
            for y in 12..84 {
                for x in 8..56 {
                    pixels[y * (w as usize) + x] = ((page_index * 23 + x + y) & 0xFF) as u8;
                }
            }
            Ok(DecodedGrayPage {
                width: w,
                height: h,
                pixels,
            })
        }
    }

    #[test]
    fn prefetch_pipeline_runs_strict_priority_order_and_preencodes_photo_raw() {
        let decoder = Arc::new(RecordingDecoder {
            order: Mutex::new(Vec::new()),
            delay: Duration::from_millis(5),
        });
        let cfg = PrefetchPipelineConfig {
            viewport_w: 48,
            viewport_h: 72,
            rotation_deg: 90,
            invert_y8: true,
            dst_stride: 0,
            crop_borders: true,
            ram_budget_bytes: 1024 * 1024,
            max_cached_pages: Some(8),
            retain_canonical_gray: true,
            ..PrefetchPipelineConfig::for_kpw6()
        };
        let pipeline = ComicPrefetchPipeline::new(Arc::clone(&decoder), cfg);
        pipeline.set_current_page(2, 10);

        // Wait for lowest priority target (`-1` == page 1) so entire window finishes.
        let p2 = pipeline
            .wait_for_page(2, Duration::from_secs(2))
            .expect("current page ready");
        let _p3 = pipeline
            .wait_for_page(3, Duration::from_secs(2))
            .expect("+1 page ready");
        let _p4 = pipeline
            .wait_for_page(4, Duration::from_secs(2))
            .expect("+2 page ready");
        let _p1 = pipeline
            .wait_for_page(1, Duration::from_secs(2))
            .expect("-1 page ready");

        assert_eq!(p2.image.class, SurfaceClass::PhotoRaw);
        assert!(p2.image.preencoded_spec.is_some());
        assert_eq!(p2.image.preencoded_spec.unwrap().rotation, 90);
        assert!(p2.image.preencoded_spec.unwrap().invert);
        assert_eq!(p2.image.preencoded_spec.unwrap().width, 72);
        assert_eq!(p2.image.preencoded_spec.unwrap().height, 48);
        assert!(p2.canonical_gray.is_some());
        // Border crop trimmed the 8px/12px white margins.
        assert!(p2.crop_box.0 > 0 && p2.crop_box.1 > 0);

        let recorded = decoder.order.lock().unwrap().clone();
        assert_eq!(recorded, vec![2, 3, 4, 1]);
    }

    #[test]
    fn kpw6_default_config_matches_native_framebuffer_and_pads_to_viewport() {
        let kpw6 = PrefetchPipelineConfig::for_kpw6();
        assert_eq!((kpw6.viewport_w, kpw6.viewport_h), (1272, 1696));
        assert!(kpw6.pad_to_viewport);
        assert!(!kpw6.dark_mode);

        let decoder = Arc::new(RecordingDecoder {
            order: Mutex::new(Vec::new()),
            delay: Duration::ZERO,
        });
        // Wide viewport forces horizontal letterboxing when fitting 64x96 source.
        let cfg = PrefetchPipelineConfig {
            viewport_w: 80,
            viewport_h: 60,
            rotation_deg: 0,
            invert_y8: false,
            dark_mode: true,
            pad_to_viewport: true,
            crop_borders: false,
            ram_budget_bytes: 1024 * 1024,
            ..PrefetchPipelineConfig::for_kpw6()
        };
        let pipeline = ComicPrefetchPipeline::new(decoder, cfg);
        pipeline.set_current_page(0, 1);
        let p0 = pipeline
            .wait_for_page(0, Duration::from_secs(2))
            .expect("page ready");
        let spec = p0.image.preencoded_spec.expect("preencoded_spec present");
        assert_eq!((spec.width, spec.height), (80, 60));
        assert_eq!(spec.rotation, 0);
        // Hardware invert stays false in software dark mode while border pixels are inverted to 0x00.
        assert!(!spec.invert);
        assert_eq!(p0.image.pixels[0], 0x00);
    }

    #[test]
    fn prefetch_ram_lru_enforces_byte_budget() {
        let decoder = Arc::new(RecordingDecoder {
            order: Mutex::new(Vec::new()),
            delay: Duration::ZERO,
        });
        // Each 48x72 page is ~3456 bytes; allow room for at most 2 pages.
        let cfg = PrefetchPipelineConfig {
            viewport_w: 48,
            viewport_h: 72,
            crop_borders: false,
            ram_budget_bytes: 2 * 48 * 72 + 64,
            max_cached_pages: None,
            retain_canonical_gray: false,
            ..PrefetchPipelineConfig::for_kpw6()
        };
        let pipeline = ComicPrefetchPipeline::new(decoder, cfg);
        pipeline.set_current_page(1, 6);
        assert!(pipeline.wait_for_page(0, Duration::from_secs(2)).is_some());
        assert!(pipeline.cached_page_count() <= 2);
        assert!(pipeline.ram_bytes() <= 2 * 48 * 72 + 64);
    }
}
