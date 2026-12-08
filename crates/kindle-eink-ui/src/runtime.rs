//! Core application trait (`EinkApp`), runtime loop (`EinkRuntime`),
//! [`DisplayBackend`] abstraction, and native Linux `KindleFbBackend` backed
//! directly by `kindle_hw::epdc`.

use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

use kindle_hw::refresh::PhysicalRect;
use kindle_hw::refresh_policy::{
    RefreshKind, RefreshPolicyConfig, RefreshPreset, RefreshReason, RefreshScheduler,
};

use crate::arena::{FrameArena, Ui};
use crate::diff::{DamagePlan, DamageRegion, TileDiffer, rects_overlap};
use crate::display_list::DisplayList;
use crate::font::FontRegistry;
use crate::input::{Gesture, GestureRecognizer, TouchEvent};
use crate::layout::{compute_layout, hit_test, is_blocked_by_modal};
use crate::surface::{PhysicalSurface, Rotation, SurfaceGeometry};
use crate::theme::ThemeMetrics;
use crate::types::{PressStyle, RefreshIntent};

/// Timer scheduling command emitted by [`AppContext`] and drained by the host
/// event loop (`EventLoopCore`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TimerCommand<A> {
    Schedule {
        id: u64,
        delay: Duration,
        action: A,
    },
    Cancel {
        id: u64,
    },
}

enum RuntimeCommand<A> {
    SetDarkMode(bool),
    SetRefreshPolicy(RefreshPolicyConfig),
    SetFonts(FontRegistry),
    SetFrontlight {
        brightness: Option<u8>,
        warmth: Option<u8>,
    },
    Timer(TimerCommand<A>),
}

/// Context passed into [`EinkApp::update`] and [`EinkApp::on_gesture`].
pub struct AppContext<A> {
    theme: ThemeMetrics,
    refresh_intent: RefreshIntent,
    should_quit: bool,
    queued_actions: VecDeque<A>,
    commands: Vec<RuntimeCommand<A>>,
}

impl<A> AppContext<A> {
    pub fn new(theme: ThemeMetrics) -> Self {
        Self {
            theme,
            refresh_intent: RefreshIntent::Auto,
            should_quit: false,
            queued_actions: VecDeque::new(),
            commands: Vec::new(),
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
            (_, RefreshIntent::FastPageTurn) | (RefreshIntent::FastPageTurn, _) => {
                RefreshIntent::FastPageTurn
            }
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

    /// Toggle dark surface mode and hardware EPDC night mode (applied before
    /// the frame rendered for this turn).
    pub fn set_dark_mode(&mut self, enabled: bool) {
        self.theme =
            ThemeMetrics::for_profile_oriented(self.theme.profile, self.theme.landscape, enabled);
        self.commands.push(RuntimeCommand::SetDarkMode(enabled));
    }

    /// Update the runtime's E-ink [`RefreshPolicyConfig`].
    pub fn set_refresh_policy(&mut self, policy: RefreshPolicyConfig) {
        self.commands.push(RuntimeCommand::SetRefreshPolicy(policy));
    }

    /// Swap the runtime's active [`FontRegistry`].
    pub fn set_fonts(&mut self, fonts: FontRegistry) {
        self.commands.push(RuntimeCommand::SetFonts(fonts));
    }

    /// Request a frontlight brightness (`0..=24`) and/or warmth (`0..=24`) update
    /// for the host event loop to forward asynchronously to `FrontlightControl`.
    pub fn set_frontlight(&mut self, brightness: Option<u8>, warmth: Option<u8>) {
        self.commands.push(RuntimeCommand::SetFrontlight {
            brightness,
            warmth,
        });
    }

    /// Schedule (or reschedule) a named one-shot timer firing `action` after `delay`.
    pub fn schedule_timer(&mut self, id: u64, delay: Duration, action: A) {
        self.commands
            .push(RuntimeCommand::Timer(TimerCommand::Schedule {
                id,
                delay,
                action,
            }));
    }

    /// Cancel a previously scheduled named timer by `id`.
    pub fn cancel_timer(&mut self, id: u64) {
        self.commands
            .push(RuntimeCommand::Timer(TimerCommand::Cancel { id }));
    }

    #[inline]
    pub fn quit(&mut self) {
        self.should_quit = true;
    }

    #[inline]
    pub fn should_quit(&self) -> bool {
        self.should_quit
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
    /// Submit a single pre-rasterized physical region directly to the EPDC
    /// (used by low-latency overlays such as the Scribe EMR ink fast path).
    fn present_direct_region(&mut self, _region: &crate::diff::DamageRegion) -> io::Result<()> {
        Ok(())
    }
    fn wait_for_complete(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// Update active framebuffer scanout rotation (e.g. on supervisor wake).
    fn set_rotation(&mut self, _rotation: Rotation) {}
    /// Update hardware grayscale polarity (`Y8` vs `Y8INV`) when signaled by supervisor.
    fn set_inverted_gray8(&mut self, _inverted: bool) {}
    /// Toggle hardware EPDC night mode (`Y8` <-> `Y8INV` + night-mode waveforms).
    fn set_hardware_night_mode(&mut self, _enabled: bool) -> io::Result<()> {
        Ok(())
    }
}

/// Fixed capacity of concurrent in-flight EPDC updates tracked by [`InFlightTracker`].
pub const MAX_IN_FLIGHT_UPDATES: usize = 8;

/// Single submitted EPDC framebuffer update awaiting completion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InFlightUpdate {
    pub marker: u32,
    pub rect: PhysicalRect,
}

/// Spatial collision tracker for concurrent EPDC framebuffer updates.
///
/// Tracks up to [`MAX_IN_FLIGHT_UPDATES`] active `(marker, fb_rect)` pairs in
/// FIFO submission order so `present()` waits only on markers whose framebuffer
/// rectangles overlap an incoming update, allowing disjoint regions (e.g., a
/// fast `DU` button press and a `GC16` thumbnail) to execute concurrently.
#[derive(Clone, Debug, Default)]
pub struct InFlightTracker {
    slots: [Option<InFlightUpdate>; MAX_IN_FLIGHT_UPDATES],
    len: usize,
}

impl InFlightTracker {
    pub const fn new() -> Self {
        Self {
            slots: [None; MAX_IN_FLIGHT_UPDATES],
            len: 0,
        }
    }

    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub const fn is_full(&self) -> bool {
        self.len == MAX_IN_FLIGHT_UPDATES
    }

    /// Iterate over all currently tracked in-flight updates in submission order.
    pub fn active(&self) -> impl Iterator<Item = InFlightUpdate> + '_ {
        self.slots[..self.len].iter().flatten().copied()
    }

    /// Iterate over markers of in-flight updates whose rectangle overlaps `rect`.
    pub fn overlapping_markers(&self, rect: PhysicalRect) -> impl Iterator<Item = u32> + '_ {
        self.slots[..self.len]
            .iter()
            .flatten()
            .filter(move |entry| rects_overlap(entry.rect, rect))
            .map(|entry| entry.marker)
    }

    /// Snapshot overlapping markers into a fixed stack buffer (zero allocation).
    pub fn collect_overlapping(&self, rect: PhysicalRect) -> ([u32; MAX_IN_FLIGHT_UPDATES], usize) {
        let mut out = [0u32; MAX_IN_FLIGHT_UPDATES];
        let mut count = 0usize;
        for marker in self.overlapping_markers(rect) {
            out[count] = marker;
            count += 1;
        }
        (out, count)
    }

    /// Wait for every in-flight update whose rectangle overlaps `rect`, marking
    /// each waited marker completed on success.
    pub fn wait_for_overlapping<E>(
        &mut self,
        rect: PhysicalRect,
        mut wait: impl FnMut(u32) -> Result<(), E>,
    ) -> Result<(), E> {
        let (markers, count) = self.collect_overlapping(rect);
        for &marker in &markers[..count] {
            wait(marker)?;
            self.mark_completed(marker);
        }
        Ok(())
    }

    /// Wait for all currently tracked in-flight updates in FIFO order.
    pub fn wait_all<E>(&mut self, mut wait: impl FnMut(u32) -> Result<(), E>) -> Result<(), E> {
        while self.len > 0 {
            let marker = self.slots[0].expect("active in-flight slot").marker;
            wait(marker)?;
            self.remove_at(0);
        }
        Ok(())
    }

    /// Record a newly submitted `(marker, rect)` update. If all
    /// [`MAX_IN_FLIGHT_UPDATES`] slots are occupied, the oldest slot is evicted
    /// via `on_evict(oldest_marker)` before inserting the new entry.
    pub fn record<E>(
        &mut self,
        marker: u32,
        rect: PhysicalRect,
        on_evict: impl FnOnce(u32) -> Result<(), E>,
    ) -> Result<(), E> {
        if self.len == MAX_IN_FLIGHT_UPDATES {
            if let Some(oldest) = self.slots[0] {
                on_evict(oldest.marker)?;
            }
            self.remove_at(0);
        }
        self.slots[self.len] = Some(InFlightUpdate { marker, rect });
        self.len += 1;
        Ok(())
    }

    /// Remove `marker` from the active set once confirmed completed.
    pub fn mark_completed(&mut self, marker: u32) -> bool {
        for idx in 0..self.len {
            if self.slots[idx].is_some_and(|entry| entry.marker == marker) {
                self.remove_at(idx);
                return true;
            }
        }
        false
    }

    /// Clear all tracked in-flight entries.
    pub fn clear(&mut self) {
        self.slots = [None; MAX_IN_FLIGHT_UPDATES];
        self.len = 0;
    }

    fn remove_at(&mut self, idx: usize) {
        debug_assert!(idx < self.len);
        for i in idx..(self.len - 1) {
            self.slots[i] = self.slots[i + 1];
        }
        self.len -= 1;
        self.slots[self.len] = None;
    }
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
    pending_frontlight: Vec<(Option<u8>, Option<u8>)>,
    pending_timers: Vec<TimerCommand<App::Action>>,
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
            pending_frontlight: Vec::new(),
            pending_timers: Vec::new(),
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

    /// Toggle dark mode while preserving active device profile and orientation,
    /// forwarding hardware night-mode transition to the backend and invalidating
    /// the tile diff baseline.
    pub fn set_dark_mode(&mut self, dark: bool) {
        self.theme =
            ThemeMetrics::for_profile_oriented(self.theme.profile, self.theme.landscape, dark);
        let _ = self.backend.set_hardware_night_mode(dark);
        self.differ.reset();
    }

    /// Replace the active [`FontRegistry`] and invalidate the tile cache so
    /// subsequent frames repaint with the new faces.
    pub fn set_fonts(&mut self, fonts: FontRegistry) {
        self.fonts = fonts;
        self.differ.reset();
    }

    /// Drain buffered frontlight `(brightness, warmth)` requests emitted by
    /// [`AppContext::set_frontlight`].
    pub fn take_frontlight_requests(&mut self) -> Vec<(Option<u8>, Option<u8>)> {
        std::mem::take(&mut self.pending_frontlight)
    }

    /// Drain buffered [`TimerCommand`]s emitted by [`AppContext::schedule_timer`]
    /// and [`AppContext::cancel_timer`].
    pub fn take_timer_commands(&mut self) -> Vec<TimerCommand<App::Action>> {
        std::mem::take(&mut self.pending_timers)
    }

    #[inline]
    pub fn refresh_scheduler(&self) -> &RefreshScheduler {
        &self.refresh_scheduler
    }

    #[inline]
    pub fn refresh_scheduler_mut(&mut self) -> &mut RefreshScheduler {
        &mut self.refresh_scheduler
    }

    pub fn set_refresh_policy(&mut self, policy: RefreshPolicyConfig) {
        self.refresh_scheduler = RefreshScheduler::new(policy);
    }

    fn apply_context_commands(&mut self, ctx: &mut AppContext<App::Action>) {
        for cmd in ctx.commands.drain(..) {
            match cmd {
                RuntimeCommand::SetDarkMode(dark) => self.set_dark_mode(dark),
                RuntimeCommand::SetRefreshPolicy(policy) => self.set_refresh_policy(policy),
                RuntimeCommand::SetFonts(fonts) => self.set_fonts(fonts),
                RuntimeCommand::SetFrontlight { brightness, warmth } => {
                    self.pending_frontlight.push((brightness, warmth));
                }
                RuntimeCommand::Timer(tc) => {
                    self.pending_timers.push(tc);
                }
            }
        }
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
                    RefreshPreset::Fast => RefreshIntent::FastPageTurn,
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
        self.apply_context_commands(&mut ctx);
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
                } else if !is_blocked_by_modal(&self.arena, x, y) {
                    self.app.on_gesture(gesture, &mut ctx);
                }
            }
            Gesture::LongPress { x, y } => {
                if !is_blocked_by_modal(&self.arena, x, y) {
                    self.app.on_gesture(gesture, &mut ctx);
                }
            }
            Gesture::Swipe {
                start_x, start_y, ..
            } => {
                if !is_blocked_by_modal(&self.arena, start_x, start_y) {
                    self.app.on_gesture(gesture, &mut ctx);
                }
            }
            Gesture::DragStart { x, y } => {
                if !is_blocked_by_modal(&self.arena, x, y) {
                    self.app.on_gesture(gesture, &mut ctx);
                }
            }
            Gesture::DragMove {
                start: (start_x, start_y),
                ..
            }
            | Gesture::DragEnd {
                start: (start_x, start_y),
                ..
            } => {
                if !is_blocked_by_modal(&self.arena, start_x, start_y) {
                    self.app.on_gesture(gesture, &mut ctx);
                }
            }
            Gesture::Pinch {
                center: (center_x, center_y),
                ..
            } => {
                if !is_blocked_by_modal(&self.arena, center_x, center_y) {
                    self.app.on_gesture(gesture, &mut ctx);
                }
            }
        }
        while let Some(queued) = ctx.queued_actions.pop_front() {
            self.app.update(queued, &mut ctx);
        }
        self.apply_context_commands(&mut ctx);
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
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::os::unix::fs::OpenOptionsExt;
    use std::ptr;

    use kindle_hw::epdc::ffi::{
        EPDC_FLAG_FORCE_MONOCHROME, MTK_EPDC_FLAG_ENABLE_SWIPE, MTK_EPDC_FLAG_USE_DITHERING_Y4,
        MXCFB_SEND_UPDATE, MXCFB_SEND_UPDATE_MTK, MXCFB_SEND_UPDATE_REX,
        MXCFB_SEND_UPDATE_ZELDA, MXCFB_WAIT_FOR_UPDATE_COMPLETE, SwipeData, TEMP_USE_AMBIENT,
        UPDATE_MODE_FULL, UPDATE_MODE_PARTIAL, UpdateMarkerData, UpdateRect, UpdateRequest,
        UpdateRequestMtk, UpdateRequestRex, UpdateRequestZelda, WAVEFORM_MODE_AUTO,
    };
    use kindle_hw::epdc::night_mode::{LinuxFbModeIo, ModeIo, NightModeConfig, NightModeState};
    use kindle_hw::epdc::{
        EpdcAbi, NativeFramebufferObservation, UpdateMarkers, all_binary_bytes, encode_native_gray,
        probe_native_framebuffer_fd,
    };
    use kindle_hw::refresh::RefreshWaveform;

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
        night_mode_state: Option<NightModeState>,
        markers: UpdateMarkers,
        in_flight: InFlightTracker,
    }

    impl KindleFbBackend {
        /// Open `/dev/fb0`, verify framebuffer layout stability, and mmap the
        /// visible scanout buffer.
        pub fn open(scale_factor: u32) -> io::Result<Self> {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
                .open("/dev/fb0")?;
            Self::init_from_file(file, scale_factor)
        }

        /// Adopt a pre-opened `/dev/fb0` descriptor (e.g. passed via `SCM_RIGHTS`
        /// over `KIPC` v2), verify framebuffer layout stability, and mmap the
        /// visible scanout buffer.
        pub fn from_fd(fd: OwnedFd, scale_factor: u32) -> io::Result<Self> {
            let file = File::from(fd);
            Self::init_from_file(file, scale_factor)
        }

        fn init_from_file(file: File, scale_factor: u32) -> io::Result<Self> {
            let fd = file.as_raw_fd();
            let obs = probe_native_framebuffer_fd(fd)?;
            if obs.bits_per_pixel != 8 {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "KindleFbBackend requires an 8-bit grayscale framebuffer",
                ));
            }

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
                    fd,
                    0,
                )
            };
            if mapped == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }

            // Initialize shadow buffer to white paper (`0xFF` on Y8, `0x00` on Y8INV)
            // so partial frame-0 renders never leak black bars onto the panel.
            let white_byte = encode_native_gray(0xFF, obs.inverted_gray8);
            let night_mode_state = LinuxFbModeIo::new(fd)
                .read()
                .ok()
                .map(|snap| NightModeState::new(snap, NightModeConfig::HardwareIfSupported));

            Ok(Self {
                file,
                ptr: mapped.cast::<u8>(),
                map_len,
                shadow: vec![white_byte; map_len],
                obs,
                rotation: Rotation::from_fb_rotate(obs.rotation),
                scale_factor: scale_factor.max(1),
                abi: None,
                night_mode_hw: false,
                night_mode_state,
                markers: UpdateMarkers::default(),
                in_flight: InFlightTracker::new(),
            })
        }

        pub fn observation(&self) -> NativeFramebufferObservation {
            self.obs
        }

        pub fn set_night_mode_hw(&mut self, enabled: bool) {
            self.night_mode_hw = enabled;
        }

        /// Toggle hardware EPDC night mode using [`NightModeState`] (automatically
        /// restoring the pre-launch stock kernel grayscale mode on [`Drop`]).
        pub fn set_hardware_night_mode(&mut self, enabled: bool) -> io::Result<()> {
            if let Some(state) = self.night_mode_state.as_mut() {
                let mut mode_io = LinuxFbModeIo::new(self.file.as_raw_fd());
                let _ = state.apply(&mut mode_io, enabled)?;
                let new_inverted = state.observed_kernel_inverse();
                if self.obs.inverted_gray8 != new_inverted {
                    for b in &mut self.shadow {
                        *b = !*b;
                    }
                    self.obs.inverted_gray8 = new_inverted;
                }
                self.night_mode_hw = state.hardware_inverse();
            } else {
                self.night_mode_hw = enabled;
            }
            Ok(())
        }

        pub fn set_rotation(&mut self, rotation: Rotation) {
            self.rotation = rotation;
        }

        fn is_fb_rect_binary(&self, fb_rect: PhysicalRect) -> bool {
            let stride = self.obs.line_length as usize;
            let fx0 = fb_rect.x.max(0) as usize;
            let fy0 = fb_rect.y.max(0) as usize;
            let fw = fb_rect.width as usize;
            let fh = fb_rect.height as usize;
            if fx0 == 0 && fw == stride && (fy0 + fh) * stride <= self.map_len {
                return all_binary_bytes(&self.shadow[fy0 * stride..(fy0 + fh) * stride]);
            }
            for row in fy0..(fy0 + fh) {
                let off = row * stride + fx0;
                let end = off + fw;
                if end <= self.map_len && !all_binary_bytes(&self.shadow[off..end]) {
                    return false;
                }
            }
            true
        }

        fn wait_marker_ioctl(fd: libc::c_int, marker: u32) -> io::Result<()> {
            loop {
                let mut data = UpdateMarkerData {
                    update_marker: marker,
                    collision_test: 0,
                };
                // SAFETY: Valid `UpdateMarkerData` buffer for wait ioctl.
                let rc = unsafe {
                    libc::ioctl(fd, MXCFB_WAIT_FOR_UPDATE_COMPLETE as _, &mut data as *mut _)
                };
                if rc < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(err);
                }
                return Ok(());
            }
        }

        fn copy_shadow_rect_to_fb(&mut self, fb_rect: PhysicalRect) {
            let stride = self.obs.line_length as usize;
            // SAFETY: Mutable borrow of `self` grants exclusive access to the mapped `/dev/fb0` slice.
            let fb_slice = unsafe { std::slice::from_raw_parts_mut(self.ptr, self.map_len) };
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

        fn present_region(
            &mut self,
            region: &DamageRegion,
            force_monochrome: bool,
        ) -> io::Result<()> {
            let fb_rect = {
                let surface = self.surface_mut();
                surface.map_rect_to_fb(region.rect)
            };
            if fb_rect.width == 0 || fb_rect.height == 0 {
                return Ok(());
            }

            // Hardware binary-DU safety guard: non-`force_monochrome` `DU`
            // updates containing grayscale pixels are upgraded to `GL16` so
            // anti-aliased UI/covers never suffer binary thresholding artifacts.
            let mut effective = *region;
            if effective.waveform == RefreshWaveform::Du
                && !force_monochrome
                && !self.is_fb_rect_binary(fb_rect)
            {
                effective.waveform = RefreshWaveform::Gl16;
                if effective.class == SurfaceClass::Binary {
                    effective.class = SurfaceClass::UiGray;
                }
            }

            let fd = self.file.as_raw_fd();
            // Wait ONLY for overlapping in-flight updates before copying shadow -> fb0.
            self.in_flight
                .wait_for_overlapping(fb_rect, |marker| Self::wait_marker_ioctl(fd, marker))?;

            self.copy_shadow_rect_to_fb(fb_rect);

            let obs = self.obs;
            let rotation = self.rotation;
            let night_mode_hw = self.night_mode_hw;
            let abi_slot = &mut self.abi;
            let marker = self.markers.submit_checked(|marker| {
                Self::send_update_ioctl(
                    fd,
                    abi_slot,
                    obs,
                    rotation,
                    night_mode_hw,
                    fb_rect,
                    &effective,
                    marker,
                )
            })?;

            self.in_flight
                .record(marker, fb_rect, |evicted| Self::wait_marker_ioctl(fd, evicted))
        }

        #[allow(clippy::too_many_arguments)]
        fn send_update_ioctl(
            fd: libc::c_int,
            abi_slot: &mut Option<EpdcAbi>,
            obs: NativeFramebufferObservation,
            rotation: Rotation,
            night_mode_hw: bool,
            fb_rect: PhysicalRect,
            region: &DamageRegion,
            marker: u32,
        ) -> io::Result<()> {
            let update_region = UpdateRect {
                top: fb_rect.y.max(0) as u32,
                left: fb_rect.x.max(0) as u32,
                width: fb_rect.width,
                height: fb_rect.height,
            };
            let update_mode = if region.flashing {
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
                    region,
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
                    region,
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
            region: &DamageRegion,
            marker: u32,
        ) -> io::Result<()> {
            let waveform_mode = abi.resolve_waveform(region.waveform, night_mode_hw);
            let mut flags = 0u32;
            if matches!(region.waveform, RefreshWaveform::Du | RefreshWaveform::A2) {
                flags |= EPDC_FLAG_FORCE_MONOCHROME;
            } else if abi == EpdcAbi::Mtk
                && region.class != SurfaceClass::Binary
                && obs.supports_hardware_y4()
            {
                flags |= MTK_EPDC_FLAG_USE_DITHERING_Y4;
            }

            let rc = match abi {
                EpdcAbi::Mtk => {
                    let mut swipe_data = SwipeData::default();
                    if let Some(dir) = region.animation {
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
            if let Some(state) = self.night_mode_state.as_mut() {
                let mut mode_io = LinuxFbModeIo::new(self.file.as_raw_fd());
                let _ = state.restore_original(&mut mode_io);
            }
            if !self.ptr.is_null() && self.map_len > 0 {
                // SAFETY: Paired with `libc::mmap` in `KindleFbBackend::init_from_file`.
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
            for (idx, region) in plan.active_regions().iter().enumerate() {
                self.present_region(region, plan.region_force_monochrome(idx))?;
            }
            Ok(())
        }

        fn present_direct_region(&mut self, region: &DamageRegion) -> io::Result<()> {
            self.present_region(region, false)
        }

        fn wait_for_complete(&mut self) -> io::Result<()> {
            let fd = self.file.as_raw_fd();
            self.in_flight
                .wait_all(|marker| Self::wait_marker_ioctl(fd, marker))
        }

        fn set_rotation(&mut self, rotation: Rotation) {
            self.rotation = rotation;
        }

        fn set_inverted_gray8(&mut self, inverted: bool) {
            if self.obs.inverted_gray8 != inverted {
                for b in &mut self.shadow {
                    *b = !*b;
                }
                self.obs.inverted_gray8 = inverted;
            }
        }

        fn set_hardware_night_mode(&mut self, enabled: bool) -> io::Result<()> {
            KindleFbBackend::set_hardware_night_mode(self, enabled)
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux_fb::KindleFbBackend;

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, width: u32, height: u32) -> PhysicalRect {
        PhysicalRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn in_flight_tracker_allows_disjoint_concurrent_submits_with_zero_waits() {
        let mut tracker = InFlightTracker::new();
        assert!(tracker.is_empty());

        let r1 = rect(0, 0, 200, 100);
        let r2 = rect(400, 400, 300, 300);
        let r3 = rect(900, 0, 200, 200);
        let adjacent_to_r3 = rect(1100, 0, 100, 200);

        let mut waits: Vec<u32> = Vec::new();
        tracker
            .record(1, r1, |_| -> Result<(), ()> { panic!("unexpected evict") })
            .unwrap();
        tracker
            .wait_for_overlapping(r2, |m| -> Result<(), ()> {
                waits.push(m);
                Ok(())
            })
            .unwrap();
        assert!(waits.is_empty(), "disjoint r2 must not wait on r1");
        tracker
            .record(2, r2, |_| -> Result<(), ()> { panic!("unexpected evict") })
            .unwrap();

        tracker
            .wait_for_overlapping(r3, |m| -> Result<(), ()> {
                waits.push(m);
                Ok(())
            })
            .unwrap();
        assert!(waits.is_empty(), "disjoint r3 must not wait on r1/r2");
        tracker
            .record(3, r3, |_| -> Result<(), ()> { panic!("unexpected evict") })
            .unwrap();
        assert_eq!(tracker.len(), 3);

        // Edge-touching rectangle must NOT be treated as overlapping.
        tracker
            .wait_for_overlapping(adjacent_to_r3, |m| -> Result<(), ()> {
                waits.push(m);
                Ok(())
            })
            .unwrap();
        assert!(waits.is_empty(), "edge-touching rect must not wait");

        // Incoming rect overlapping r1 and r2 (but NOT r3) waits ONLY on [1, 2].
        let overlaps_1_2 = rect(150, 50, 300, 400);
        let preview: Vec<u32> = tracker.overlapping_markers(overlaps_1_2).collect();
        assert_eq!(preview, vec![1, 2]);

        tracker
            .wait_for_overlapping(overlaps_1_2, |m| -> Result<(), ()> {
                waits.push(m);
                Ok(())
            })
            .unwrap();
        assert_eq!(waits, vec![1, 2]);
        assert_eq!(tracker.len(), 1);
        assert_eq!(
            tracker.active().collect::<Vec<_>>(),
            vec![InFlightUpdate {
                marker: 3,
                rect: r3,
            }]
        );
    }

    #[test]
    fn in_flight_tracker_evicts_oldest_when_full_and_wait_all_drains_fifo() {
        let mut tracker = InFlightTracker::new();
        let mut evicted: Vec<u32> = Vec::new();

        for i in 1..=(MAX_IN_FLIGHT_UPDATES as u32) {
            let r = rect((i as i32) * 100, 0, 64, 64);
            tracker
                .record(i, r, |old| -> Result<(), ()> {
                    evicted.push(old);
                    Ok(())
                })
                .unwrap();
        }
        assert!(tracker.is_full());
        assert!(evicted.is_empty());

        // 9th and 10th inserts evict markers 1 and 2 in FIFO order.
        tracker
            .record(9, rect(1200, 0, 64, 64), |old| -> Result<(), ()> {
                evicted.push(old);
                Ok(())
            })
            .unwrap();
        tracker
            .record(10, rect(1300, 0, 64, 64), |old| -> Result<(), ()> {
                evicted.push(old);
                Ok(())
            })
            .unwrap();
        assert_eq!(evicted, vec![1, 2]);
        assert_eq!(tracker.len(), MAX_IN_FLIGHT_UPDATES);

        // Explicitly completing marker 5 removes it cleanly.
        assert!(tracker.mark_completed(5));
        assert!(!tracker.mark_completed(5));
        assert_eq!(tracker.len(), MAX_IN_FLIGHT_UPDATES - 1);

        // wait_all drains remaining markers in FIFO submission order.
        let mut drained = Vec::new();
        tracker
            .wait_all(|m| -> Result<(), ()> {
                drained.push(m);
                Ok(())
            })
            .unwrap();
        assert_eq!(drained, vec![3, 4, 6, 7, 8, 9, 10]);
        assert!(tracker.is_empty());
    }

    #[test]
    fn in_flight_tracker_preserves_failed_marker_and_clear_resets() {
        let mut tracker = InFlightTracker::new();
        tracker
            .record(10, rect(0, 0, 100, 100), |_| -> Result<(), ()> { Ok(()) })
            .unwrap();
        tracker
            .record(20, rect(50, 0, 100, 100), |_| -> Result<(), ()> { Ok(()) })
            .unwrap();

        let err = tracker.wait_for_overlapping(rect(25, 0, 80, 80), |m| {
            if m == 20 { Err("wait failed") } else { Ok(()) }
        });
        assert_eq!(err, Err("wait failed"));
        // Marker 10 completed and was removed; marker 20 stays tracked after failure.
        assert_eq!(tracker.len(), 1);
        assert_eq!(tracker.active().next().unwrap().marker, 20);

        tracker.clear();
        assert!(tracker.is_empty());
    }

    #[test]
    fn app_context_runtime_commands_apply_dark_mode_policy_fonts_and_buffer_loop_cmds() {
        use crate::headless::HeadlessBackend;
        use crate::types::{BoxStyle, LayoutStyle};
        use kindle_hw::profile::DeviceProfile;

        #[derive(Clone, Debug, Eq, PartialEq)]
        enum Act {
            ApplyAll,
            TimerFired,
        }

        struct CmdApp {
            gestures: usize,
        }

        impl EinkApp for CmdApp {
            type Action = Act;
            fn update(&mut self, action: Act, ctx: &mut AppContext<Act>) {
                if action == Act::ApplyAll {
                    ctx.set_dark_mode(true);
                    assert!(ctx.theme().dark_surface);
                    let mut policy = RefreshPolicyConfig::default();
                    policy.preset = RefreshPreset::Fast;
                    ctx.set_refresh_policy(policy);
                    ctx.set_fonts(FontRegistry::new_fallback());
                    ctx.set_frontlight(Some(14), Some(8));
                    ctx.schedule_timer(7, Duration::from_secs(3), Act::TimerFired);
                    ctx.cancel_timer(99);
                }
            }
            fn view(&self, ui: &mut Ui<'_, Act>) {
                let t = *ui.theme();
                ui.modal_barrier(LayoutStyle::fill(), BoxStyle::solid(t.palette.paper), None, |_| {});
            }
            fn on_gesture(&mut self, _gesture: Gesture, _ctx: &mut AppContext<Act>) {
                self.gestures += 1;
            }
        }

        let backend = HeadlessBackend::new_kpw6();
        let theme = ThemeMetrics::for_profile(DeviceProfile::Paperwhite6, false);
        let mut rt = EinkRuntime::new(CmdApp { gestures: 0 }, backend, theme);
        let _ = rt.render_frame(RefreshIntent::Auto).unwrap();
        assert!(!rt.theme().dark_surface);

        let _ = rt.dispatch(Act::ApplyAll).unwrap();
        assert!(rt.theme().dark_surface);
        assert_eq!(rt.refresh_scheduler().config().preset, RefreshPreset::Fast);
        assert_eq!(rt.take_frontlight_requests(), vec![(Some(14), Some(8))]);
        assert!(rt.take_frontlight_requests().is_empty());
        assert_eq!(
            rt.take_timer_commands(),
            vec![
                TimerCommand::Schedule {
                    id: 7,
                    delay: Duration::from_secs(3),
                    action: Act::TimerFired,
                },
                TimerCommand::Cancel { id: 99 },
            ]
        );
        assert!(rt.take_timer_commands().is_empty());

        // Modal barrier swallows background tap gesture (must not invoke `on_gesture`).
        let _ = rt.tap(100, 100).unwrap();
        assert_eq!(rt.app().gestures, 0);
    }
}
