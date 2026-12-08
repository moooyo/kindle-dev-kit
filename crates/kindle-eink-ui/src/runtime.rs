//! Core application trait (`EinkApp`), runtime loop (`EinkRuntime`),
//! [`DisplayBackend`] abstraction, and native Linux `KindleFbBackend` backed
//! directly by `kindle_hw::epdc`.

use std::collections::VecDeque;
use std::io;
use std::time::Instant;

use kindle_hw::refresh_policy::{
    RefreshKind, RefreshPolicyConfig, RefreshPreset, RefreshReason, RefreshScheduler,
};

use crate::arena::{FrameArena, Ui};
use crate::diff::{DamagePlan, TileDiffer};
use crate::display_list::DisplayList;
use crate::font::FontRegistry;
use crate::input::{Gesture, GestureRecognizer, TouchEvent};
use crate::layout::{compute_layout, hit_test};
use crate::surface::{PhysicalSurface, Rotation, SurfaceGeometry};
use crate::theme::ThemeMetrics;
use crate::types::{PressStyle, RefreshIntent};

/// Context passed into [`EinkApp::update`] and [`EinkApp::on_gesture`].
pub struct AppContext<A> {
    theme: ThemeMetrics,
    refresh_intent: RefreshIntent,
    should_quit: bool,
    queued_actions: VecDeque<A>,
}

impl<A> AppContext<A> {
    pub fn new(theme: ThemeMetrics) -> Self {
        Self {
            theme,
            refresh_intent: RefreshIntent::Auto,
            should_quit: false,
            queued_actions: VecDeque::new(),
        }
    }

    #[inline]
    pub fn theme(&self) -> &ThemeMetrics {
        &self.theme
    }

    /// Request a specific E-ink refresh intent for the next frame.
    pub fn request_refresh(&mut self, intent: RefreshIntent) {
        // Preserve stronger intents within a single event turn.
        self.refresh_intent = match (self.refresh_intent, intent) {
            (RefreshIntent::CleanFlash, _) | (_, RefreshIntent::CleanFlash) => {
                RefreshIntent::CleanFlash
            }
            (_, RefreshIntent::PageTurn { swipe }) => RefreshIntent::PageTurn { swipe },
            (RefreshIntent::PageTurn { swipe }, _) => RefreshIntent::PageTurn { swipe },
            (_, next) => next,
        };
    }

    #[inline]
    pub fn refresh_intent(&self) -> RefreshIntent {
        self.refresh_intent
    }

    #[inline]
    pub fn dispatch(&mut self, action: A) {
        self.queued_actions.push_back(action);
    }

    #[inline]
    pub fn quit(&mut self) {
        self.should_quit = true;
    }

    #[inline]
    pub fn should_quit(&self) -> bool {
        self.should_quit
    }

    /// Forward refresh intent and queued actions from a child [`AppContext<B>`]
    /// into this parent context, mapping each queued action with `map`.
    ///
    /// Returns `true` if the child requested `quit()`, allowing a host shell to
    /// intercept child exit (e.g. returning to a home screen) instead of
    /// terminating the entire process.
    pub fn forward_from<B>(
        &mut self,
        mut child: AppContext<B>,
        mut map: impl FnMut(B) -> A,
    ) -> bool {
        if child.refresh_intent != RefreshIntent::Auto {
            self.request_refresh(child.refresh_intent);
        }
        while let Some(act) = child.queued_actions.pop_front() {
            self.queued_actions.push_back(map(act));
        }
        child.should_quit
    }
}

/// Immediate-mode E-ink application trait (`update` -> `view`).
pub trait EinkApp {
    type Action: Clone + 'static;

    fn update(&mut self, action: Self::Action, ctx: &mut AppContext<Self::Action>);
    fn view(&self, ui: &mut Ui<'_, Self::Action>);
    fn on_gesture(&mut self, _gesture: Gesture, _ctx: &mut AppContext<Self::Action>) {}
}

/// Framebuffer presentation backend (native Kindle EPDC or headless simulator).
pub trait DisplayBackend {
    fn geometry(&self) -> SurfaceGeometry;
    fn surface_mut(&mut self) -> PhysicalSurface<'_>;
    fn present(&mut self, plan: &DamagePlan) -> io::Result<()>;
    fn wait_for_complete(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// Update active framebuffer scanout rotation (e.g. on supervisor wake).
    fn set_rotation(&mut self, _rotation: Rotation) {}
    /// Update hardware grayscale polarity (`Y8` vs `Y8INV`) when signaled by supervisor.
    fn set_inverted_gray8(&mut self, _inverted: bool) {}
}

/// Complete single-threaded Kindle E-ink UI runtime owning the reusable frame
/// arena, display list, 64x64 tile differ, glyph atlas, gesture recognizer,
/// and ghosting-budget [`RefreshScheduler`].
pub struct EinkRuntime<App: EinkApp, B: DisplayBackend> {
    app: App,
    backend: B,
    theme: ThemeMetrics,
    fonts: FontRegistry,
    arena: FrameArena<App::Action>,
    display_list: DisplayList,
    differ: TileDiffer,
    gesture: GestureRecognizer,
    refresh_scheduler: RefreshScheduler,
    started_at: Instant,
    frame_count: u64,
    active_press_node: Option<u32>,
    should_quit: bool,
}

impl<App: EinkApp, B: DisplayBackend> EinkRuntime<App, B> {
    pub fn new(app: App, backend: B, theme: ThemeMetrics) -> Self {
        let geom = backend.geometry();
        let (cw, ch) = geom.canvas_size();
        Self {
            app,
            backend,
            theme,
            fonts: FontRegistry::new_fallback(),
            arena: FrameArena::new(),
            display_list: DisplayList::new(),
            differ: TileDiffer::new(cw, ch),
            gesture: GestureRecognizer::new(),
            refresh_scheduler: RefreshScheduler::default(),
            started_at: Instant::now(),
            frame_count: 0,
            active_press_node: None,
            should_quit: false,
        }
    }

    pub fn with_fonts(mut self, fonts: FontRegistry) -> Self {
        self.fonts = fonts;
        self
    }

    pub fn with_refresh_policy(mut self, config: RefreshPolicyConfig) -> Self {
        self.refresh_scheduler = RefreshScheduler::new(config);
        self
    }

    #[inline]
    pub fn app(&self) -> &App {
        &self.app
    }

    #[inline]
    pub fn app_mut(&mut self) -> &mut App {
        &mut self.app
    }

    #[inline]
    pub fn backend(&self) -> &B {
        &self.backend
    }

    #[inline]
    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    #[inline]
    pub fn fonts(&self) -> &FontRegistry {
        &self.fonts
    }

    #[inline]
    pub fn fonts_mut(&mut self) -> &mut FontRegistry {
        &mut self.fonts
    }

    #[inline]
    pub fn theme(&self) -> &ThemeMetrics {
        &self.theme
    }

    pub fn set_theme(&mut self, theme: ThemeMetrics) {
        self.theme = theme;
        self.differ.reset();
    }

    #[inline]
    pub fn refresh_scheduler(&self) -> &RefreshScheduler {
        &self.refresh_scheduler
    }

    #[inline]
    pub fn refresh_scheduler_mut(&mut self) -> &mut RefreshScheduler {
        &mut self.refresh_scheduler
    }

    pub fn set_refresh_policy(&mut self, config: RefreshPolicyConfig) {
        self.refresh_scheduler = RefreshScheduler::new(config);
    }

    #[inline]
    pub fn arena(&self) -> &FrameArena<App::Action> {
        &self.arena
    }

    #[inline]
    pub fn display_list(&self) -> &DisplayList {
        &self.display_list
    }

    #[inline]
    pub fn frame_count(&self) -> u64 {
        self.frame_count
    }

    #[inline]
    pub fn should_quit(&self) -> bool {
        self.should_quit
    }

    #[inline]
    pub fn request_quit(&mut self) {
        self.should_quit = true;
    }

    /// Cancel any in-progress touch sequence and clear active press highlight.
    pub fn cancel_touch(&mut self) {
        self.gesture.reset();
        self.active_press_node = None;
    }

    /// Reset tile diff history so the next frame repaints the full panel.
    pub fn reset_differ(&mut self) {
        self.differ.reset();
    }

    /// Force a clean full-panel flashing repaint (used after wake or rotation).
    pub fn force_full_repaint(&mut self) -> io::Result<DamagePlan> {
        self.differ.reset();
        self.render_frame(RefreshIntent::CleanFlash)
    }

    fn resolve_policy_intent(&mut self, intent: RefreshIntent, is_first: bool) -> RefreshIntent {
        if is_first || matches!(intent, RefreshIntent::CleanFlash) {
            self.refresh_scheduler.reset_budgets();
            return intent;
        }
        match intent {
            RefreshIntent::PageTurn { swipe } => {
                let elapsed = self.started_at.elapsed();
                if let Some(plan) = self
                    .refresh_scheduler
                    .plan(RefreshReason::ReaderTurn, elapsed)
                    && plan.kind == RefreshKind::Full
                {
                    return RefreshIntent::CleanFlash;
                }
                match self.refresh_scheduler.config().preset {
                    RefreshPreset::Fast => RefreshIntent::PageTurn { swipe: None },
                    RefreshPreset::HighQuality => RefreshIntent::CleanFlash,
                    RefreshPreset::Normal | RefreshPreset::KindleSwipe => {
                        RefreshIntent::PageTurn { swipe }
                    }
                }
            }
            other => other,
        }
    }

    /// Build, lay out, tile-diff, rasterize dirty regions, and present one frame.
    pub fn render_frame(&mut self, intent: RefreshIntent) -> io::Result<DamagePlan> {
        let geom = self.backend.geometry();
        let (phys_w, phys_h) = geom.canvas_size();
        let (log_w, log_h) = geom.logical_size();
        self.differ.resize(phys_w, phys_h);

        {
            let mut ui = self.arena.begin(&self.theme);
            self.app.view(&mut ui);
        }
        compute_layout(
            &mut self.arena,
            log_w as i32,
            log_h as i32,
            &self.theme,
            &self.fonts,
        );

        self.display_list.build_from_arena(
            &self.arena,
            geom.scale_factor,
            phys_w,
            phys_h,
            self.active_press_node,
        );

        let is_first = self.frame_count == 0;
        let effective_intent = self.resolve_policy_intent(intent, is_first);
        let plan = self
            .differ
            .diff(&self.display_list, effective_intent, is_first);

        if !plan.is_empty() {
            {
                let mut surface = self.backend.surface_mut();
                surface.render_display_list(
                    &self.display_list,
                    plan.active_rects(),
                    &mut self.fonts,
                    geom.scale_factor,
                );
            }
            self.backend.present(&plan)?;
            self.frame_count = self.frame_count.saturating_add(1);
        }
        Ok(plan)
    }

    /// Dispatch a programmatic action into `app.update` and render the resulting frame.
    pub fn dispatch(&mut self, action: App::Action) -> io::Result<DamagePlan> {
        let mut ctx = AppContext::new(self.theme);
        self.app.update(action, &mut ctx);
        while let Some(queued) = ctx.queued_actions.pop_front() {
            self.app.update(queued, &mut ctx);
        }
        if ctx.should_quit {
            self.should_quit = true;
        }
        self.render_frame(ctx.refresh_intent)
    }

    /// Feed a raw logical-coordinate [`TouchEvent`] into the gesture recognizer,
    /// rendering immediate `Binary + FastPress` highlights on press and
    /// dispatching recognized gestures or button taps on release.
    pub fn handle_touch(&mut self, event: TouchEvent) -> io::Result<Option<DamagePlan>> {
        let outcome = self.gesture.process(event, &self.arena.hit_boxes);
        let new_press = outcome.pressed_node.map(|n| n.0);

        if outcome.gesture.is_none() {
            if outcome.press_changed {
                let uses_invert = new_press.or(self.active_press_node).is_some_and(|node| {
                    self.arena
                        .touch_bindings
                        .iter()
                        .any(|b| b.node.0 == node && b.press_style == PressStyle::InvertBinary)
                });
                self.active_press_node = new_press;
                if uses_invert {
                    let plan = self.render_frame(RefreshIntent::FastPress)?;
                    return Ok(Some(plan));
                }
            }
            return Ok(None);
        }

        // Release or gesture completion: clear active press state before rendering result.
        let had_press = self.active_press_node.take().is_some();
        let mut ctx = AppContext::new(self.theme);
        let gesture = outcome.gesture.unwrap();
        match gesture {
            Gesture::Tap { x, y } => {
                if let Some((_, hb)) = hit_test(&self.arena, x, y) {
                    let action = hb.action.clone();
                    self.app.update(action, &mut ctx);
                } else {
                    self.app.on_gesture(gesture, &mut ctx);
                }
            }
            Gesture::LongPress { .. } | Gesture::Swipe { .. } => {
                self.app.on_gesture(gesture, &mut ctx);
            }
        }
        while let Some(queued) = ctx.queued_actions.pop_front() {
            self.app.update(queued, &mut ctx);
        }
        if ctx.should_quit {
            self.should_quit = true;
        }

        let intent = if had_press && ctx.refresh_intent == RefreshIntent::Auto {
            RefreshIntent::UiNormal
        } else {
            ctx.refresh_intent
        };
        let plan = self.render_frame(intent)?;
        Ok(Some(plan))
    }

    /// Convenience helper simulating a clean tap (`Down` + `Up`) at logical `(x, y)`.
    pub fn tap(&mut self, x: i32, y: i32) -> io::Result<Option<DamagePlan>> {
        let _ = self.handle_touch(TouchEvent::Down { x, y, time_ms: 0 })?;
        self.handle_touch(TouchEvent::Up {
            x,
            y,
            time_ms: 60,
        })
    }
}

#[cfg(target_os = "linux")]
mod linux_fb {
    use std::fs::{File, OpenOptions};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    use std::ptr;

    use kindle_hw::epdc::ffi::{
        EPDC_FLAG_FORCE_MONOCHROME, MTK_EPDC_FLAG_ENABLE_SWIPE, MTK_EPDC_FLAG_USE_DITHERING_Y4,
        MXCFB_SEND_UPDATE, MXCFB_SEND_UPDATE_MTK, MXCFB_SEND_UPDATE_REX,
        MXCFB_SEND_UPDATE_ZELDA, MXCFB_WAIT_FOR_UPDATE_COMPLETE, SwipeData, TEMP_USE_AMBIENT,
        UPDATE_MODE_FULL, UPDATE_MODE_PARTIAL, UpdateMarkerData, UpdateRect, UpdateRequest,
        UpdateRequestMtk, UpdateRequestRex, UpdateRequestZelda, WAVEFORM_MODE_AUTO,
    };
    use kindle_hw::epdc::{
        EpdcAbi, NativeFramebufferObservation, UpdateMarkers, probe_native_framebuffer,
    };
    use kindle_hw::refresh::{PhysicalRect, RefreshWaveform};

    use super::*;
    use crate::types::SurfaceClass;

    /// Native Linux `/dev/fb0` EPDC backend backed directly by `kindle_hw::epdc`.
    pub struct KindleFbBackend {
        file: File,
        ptr: *mut u8,
        map_len: usize,
        shadow: Vec<u8>,
        obs: NativeFramebufferObservation,
        rotation: Rotation,
        scale_factor: u32,
        abi: Option<EpdcAbi>,
        night_mode_hw: bool,
        markers: UpdateMarkers,
    }

    impl KindleFbBackend {
        /// Open `/dev/fb0`, verify framebuffer layout stability, and mmap the
        /// visible scanout buffer.
        pub fn open(scale_factor: u32) -> io::Result<Self> {
            let obs = probe_native_framebuffer()?;
            if obs.bits_per_pixel != 8 {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "KindleFbBackend requires an 8-bit grayscale framebuffer",
                ));
            }
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
                .open("/dev/fb0")?;

            let map_len = (obs.line_length as usize)
                .checked_mul(obs.yres as usize)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "fb mapping overflow"))?;

            // SAFETY: Valid `/dev/fb0` descriptor with checked `map_len <= smem_len`.
            let mapped = unsafe {
                libc::mmap(
                    ptr::null_mut(),
                    map_len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    file.as_raw_fd(),
                    0,
                )
            };
            if mapped == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }

            Ok(Self {
                file,
                ptr: mapped.cast::<u8>(),
                map_len,
                shadow: vec![0u8; map_len],
                obs,
                rotation: Rotation::from_fb_rotate(obs.rotation),
                scale_factor: scale_factor.max(1),
                abi: None,
                night_mode_hw: false,
                markers: UpdateMarkers::default(),
            })
        }

        pub fn observation(&self) -> NativeFramebufferObservation {
            self.obs
        }

        pub fn set_night_mode_hw(&mut self, enabled: bool) {
            self.night_mode_hw = enabled;
        }

        pub fn set_rotation(&mut self, rotation: Rotation) {
            self.rotation = rotation;
        }

        #[allow(clippy::too_many_arguments)]
        fn send_update_ioctl(
            fd: libc::c_int,
            abi_slot: &mut Option<EpdcAbi>,
            obs: NativeFramebufferObservation,
            rotation: Rotation,
            night_mode_hw: bool,
            fb_rect: PhysicalRect,
            plan: &DamagePlan,
            marker: u32,
        ) -> io::Result<()> {
            let update_region = UpdateRect {
                top: fb_rect.y.max(0) as u32,
                left: fb_rect.x.max(0) as u32,
                width: fb_rect.width,
                height: fb_rect.height,
            };
            let update_mode = if plan.flashing {
                UPDATE_MODE_FULL
            } else {
                UPDATE_MODE_PARTIAL
            };

            if let Some(abi) = *abi_slot {
                return Self::invoke_abi(
                    fd,
                    abi,
                    obs,
                    rotation,
                    night_mode_hw,
                    update_region,
                    update_mode,
                    plan,
                    marker,
                );
            }

            // Probe newest Kindle ABI first (MTK -> Zelda -> Rex -> Legacy).
            for abi in [EpdcAbi::Mtk, EpdcAbi::Zelda, EpdcAbi::Rex, EpdcAbi::Legacy] {
                match Self::invoke_abi(
                    fd,
                    abi,
                    obs,
                    rotation,
                    night_mode_hw,
                    update_region,
                    update_mode,
                    plan,
                    marker,
                ) {
                    Ok(()) => {
                        *abi_slot = Some(abi);
                        return Ok(());
                    }
                    Err(err)
                        if matches!(
                            err.raw_os_error(),
                            Some(libc::ENOTTY | libc::EINVAL | libc::EOPNOTSUPP)
                        ) =>
                    {
                        continue;
                    }
                    Err(err) => return Err(err),
                }
            }
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "no supported Kindle MXCFB_SEND_UPDATE ioctl ABI accepted by kernel",
            ))
        }

        #[allow(clippy::too_many_arguments)]
        fn invoke_abi(
            fd: libc::c_int,
            abi: EpdcAbi,
            obs: NativeFramebufferObservation,
            rotation: Rotation,
            night_mode_hw: bool,
            update_region: UpdateRect,
            update_mode: u32,
            plan: &DamagePlan,
            marker: u32,
        ) -> io::Result<()> {
            let waveform_mode = abi.resolve_waveform(plan.waveform, night_mode_hw);
            let mut flags = 0u32;
            if plan.max_class == SurfaceClass::Binary && plan.waveform == RefreshWaveform::Du {
                flags |= EPDC_FLAG_FORCE_MONOCHROME;
            }
            if abi == EpdcAbi::Mtk
                && plan.max_class != SurfaceClass::Binary
                && obs.supports_hardware_y4()
            {
                flags |= MTK_EPDC_FLAG_USE_DITHERING_Y4;
            }

            let rc = match abi {
                EpdcAbi::Mtk => {
                    let mut swipe_data = SwipeData::default();
                    if let Some(dir) = plan.animation {
                        let rot_dir = dir.rotated(rotation.degrees());
                        flags |= MTK_EPDC_FLAG_ENABLE_SWIPE;
                        swipe_data = SwipeData {
                            direction: rot_dir.native_value(),
                            steps: 1,
                        };
                    }
                    let req = UpdateRequestMtk {
                        update_region,
                        waveform_mode,
                        update_mode,
                        update_marker: marker,
                        temperature: TEMP_USE_AMBIENT,
                        flags,
                        swipe_data,
                        hist_bw_waveform_mode: WAVEFORM_MODE_AUTO,
                        hist_gray_waveform_mode: WAVEFORM_MODE_AUTO,
                        ..Default::default()
                    };
                    // SAFETY: Properly initialized 96-byte MTK EPDC request struct.
                    unsafe { libc::ioctl(fd, MXCFB_SEND_UPDATE_MTK as _, &req as *const _) }
                }
                EpdcAbi::Zelda => {
                    let req = UpdateRequestZelda {
                        update_region,
                        waveform_mode,
                        update_mode,
                        update_marker: marker,
                        temperature: TEMP_USE_AMBIENT,
                        flags,
                        hist_bw_waveform_mode: WAVEFORM_MODE_AUTO,
                        hist_gray_waveform_mode: WAVEFORM_MODE_AUTO,
                        ..Default::default()
                    };
                    // SAFETY: Properly initialized 88-byte Zelda EPDC request struct.
                    unsafe { libc::ioctl(fd, MXCFB_SEND_UPDATE_ZELDA as _, &req as *const _) }
                }
                EpdcAbi::Rex => {
                    let req = UpdateRequestRex {
                        update_region,
                        waveform_mode,
                        update_mode,
                        update_marker: marker,
                        temperature: TEMP_USE_AMBIENT,
                        flags,
                        hist_bw_waveform_mode: WAVEFORM_MODE_AUTO,
                        hist_gray_waveform_mode: WAVEFORM_MODE_AUTO,
                        ..Default::default()
                    };
                    // SAFETY: Properly initialized 80-byte Rex EPDC request struct.
                    unsafe { libc::ioctl(fd, MXCFB_SEND_UPDATE_REX as _, &req as *const _) }
                }
                EpdcAbi::Legacy => {
                    let req = UpdateRequest {
                        update_region,
                        waveform_mode,
                        update_mode,
                        update_marker: marker,
                        previous_bw_waveform_mode: WAVEFORM_MODE_AUTO,
                        previous_gray_waveform_mode: WAVEFORM_MODE_AUTO,
                        temperature: TEMP_USE_AMBIENT,
                        flags,
                        ..Default::default()
                    };
                    // SAFETY: Properly initialized 72-byte legacy EPDC request struct.
                    unsafe { libc::ioctl(fd, MXCFB_SEND_UPDATE as _, &req as *const _) }
                }
            };

            if rc < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
    }

    impl Drop for KindleFbBackend {
        fn drop(&mut self) {
            if !self.ptr.is_null() && self.map_len > 0 {
                // SAFETY: Paired with `libc::mmap` in `KindleFbBackend::open`.
                unsafe {
                    let _ = libc::munmap(self.ptr.cast(), self.map_len);
                }
            }
        }
    }

    impl DisplayBackend for KindleFbBackend {
        fn geometry(&self) -> SurfaceGeometry {
            SurfaceGeometry {
                fb_width: self.obs.xres,
                fb_height: self.obs.yres,
                stride: self.obs.line_length as usize,
                rotation: self.rotation,
                inverted_gray8: self.obs.inverted_gray8,
                scale_factor: self.scale_factor,
            }
        }

        fn surface_mut(&mut self) -> PhysicalSurface<'_> {
            PhysicalSurface::new(
                &mut self.shadow,
                self.obs.xres,
                self.obs.yres,
                self.obs.line_length as usize,
                self.rotation,
                self.obs.inverted_gray8,
            )
        }

        fn present(&mut self, plan: &DamagePlan) -> io::Result<()> {
            let rects: Vec<PhysicalRect> = {
                let surface = self.surface_mut();
                plan.active_rects()
                    .iter()
                    .map(|r| surface.map_rect_to_fb(*r))
                    .filter(|r| r.width > 0 && r.height > 0)
                    .collect()
            };
            let stride = self.obs.line_length as usize;
            // SAFETY: Mutable borrow of `self` grants exclusive access to the mapped `/dev/fb0` slice.
            let fb_slice = unsafe { std::slice::from_raw_parts_mut(self.ptr, self.map_len) };
            for fb_rect in &rects {
                let fx0 = fb_rect.x.max(0) as usize;
                let fy0 = fb_rect.y.max(0) as usize;
                let fw = fb_rect.width as usize;
                let fh = fb_rect.height as usize;
                if fx0 == 0 && fw == stride && (fy0 + fh) * stride <= self.map_len {
                    let start = fy0 * stride;
                    let end = (fy0 + fh) * stride;
                    fb_slice[start..end].copy_from_slice(&self.shadow[start..end]);
                } else {
                    for row in fy0..(fy0 + fh) {
                        let off = row * stride + fx0;
                        let end = off + fw;
                        if end <= self.map_len {
                            fb_slice[off..end].copy_from_slice(&self.shadow[off..end]);
                        }
                    }
                }
            }
            let fd = self.file.as_raw_fd();
            let obs = self.obs;
            let rotation = self.rotation;
            let night_mode_hw = self.night_mode_hw;
            let abi_slot = &mut self.abi;
            for fb_rect in rects {
                self.markers.submit(|marker| {
                    Self::send_update_ioctl(
                        fd,
                        abi_slot,
                        obs,
                        rotation,
                        night_mode_hw,
                        fb_rect,
                        plan,
                        marker,
                    )
                })?;
            }
            Ok(())
        }

        fn wait_for_complete(&mut self) -> io::Result<()> {
            let fd = self.file.as_raw_fd();
            self.markers.wait_for_last_submitted(|marker| {
                let mut data = UpdateMarkerData {
                    update_marker: marker,
                    collision_test: 0,
                };
                // SAFETY: Valid `UpdateMarkerData` buffer for wait ioctl.
                let rc = unsafe {
                    libc::ioctl(fd, MXCFB_WAIT_FOR_UPDATE_COMPLETE as _, &mut data as *mut _)
                };
                if rc < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            })
        }

        fn set_rotation(&mut self, rotation: Rotation) {
            self.rotation = rotation;
        }

        fn set_inverted_gray8(&mut self, inverted: bool) {
            self.obs.inverted_gray8 = inverted;
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux_fb::KindleFbBackend;
