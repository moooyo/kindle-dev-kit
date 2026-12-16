//! Core application trait (`EinkApp`), runtime loop (`EinkRuntime`),
//! [`DisplayBackend`] abstraction, and native Linux `KindleFbBackend` backed
//! directly by `kindle_hw::epdc`.

use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

use kindle_hw::refresh::{PhysicalRect, RefreshWaveform};
use kindle_hw::refresh_policy::{
    RefreshKind, RefreshPolicyConfig, RefreshPreset, RefreshReason, RefreshScheduler,
};

use crate::arena::{FrameArena, Ui};
use crate::diff::{DamagePlan, DamageRegion, TileDiffer, rects_overlap};
use crate::display_list::DisplayList;
use crate::font::FontRegistry;
use crate::input::{Gesture, GestureRecognizer, TouchEvent};
use crate::layout::{compute_layout, hit_test, hit_test_long_press, is_blocked_by_modal};
use crate::surface::{PhysicalSurface, Rotation, SurfaceGeometry};
use crate::theme::ThemeMetrics;
use crate::types::{PressStyle, RefreshIntent, SurfaceClass};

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
            (RefreshIntent::UiNormal, RefreshIntent::FastUi | RefreshIntent::FastPress | RefreshIntent::Auto) => {
                RefreshIntent::UiNormal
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
    /// Present a full-bleed pre-encoded native [`crate::types::GrayImageRef`]
    /// directly to the scanout buffer without intermediate shadow compositing.
    ///
    /// Default implementation blits `image` onto [`Self::surface_mut`] and
    /// delegates to [`Self::present`] so headless and custom backends work
    /// seamlessly.
    fn present_direct_scanout(
        &mut self,
        image: &crate::types::GrayImageRef,
        plan: &DamagePlan,
    ) -> io::Result<()> {
        let (cw, ch) = self.geometry().canvas_size();
        let full = crate::types::RectI32::new(0, 0, cw as i32, ch as i32);
        let src_crop =
            crate::types::RectI32::new(0, 0, image.width as i32, image.height as i32);
        {
            let mut surface = self.surface_mut();
            surface.blit_image(full, src_crop, full, image);
        }
        self.present(plan)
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

/// Pre-laid-out and pre-rasterized frame ready for immediate hardware present
/// (used to overlap Frame 0 CPU layout/rasterization with supervisor
/// `DISPLAY_READY` handoff).
#[derive(Clone, Copy, Debug)]
pub struct PreparedFrame {
    pub plan: DamagePlan,
    pub geometry: SurfaceGeometry,
    pub intent: RefreshIntent,
    pub direct_scanout: bool,
    frame_count: u64,
}

fn detect_direct_scanout_image<'a>(
    dl: &'a DisplayList,
    geom: SurfaceGeometry,
    plan: &DamagePlan,
) -> Option<&'a crate::types::GrayImageRef> {
    let [tagged] = dl.commands() else {
        return None;
    };
    let crate::display_list::PaintCmd::DrawImage {
        dst,
        src_crop,
        image,
    } = &tagged.cmd
    else {
        return None;
    };
    if !image.is_valid() {
        return None;
    }
    let spec = image.preencoded_spec?;
    let (cw, ch) = geom.canvas_size();
    let full = crate::types::RectI32::new(0, 0, cw as i32, ch as i32);
    if spec.width != geom.fb_width
        || spec.height != geom.fb_height
        || Rotation::from_degrees(spec.rotation) != geom.rotation
        || spec.invert != geom.inverted_gray8
        || *dst != full
        || tagged.clip.intersect(full) != full
        || src_crop.x != 0
        || src_crop.y != 0
        || src_crop.w != image.width as i32
        || src_crop.h != image.height as i32
    {
        return None;
    }
    let regions = plan.active_regions();
    if regions.len() != 1 {
        return None;
    }
    let r = regions[0].rect;
    if r.x != 0 || r.y != 0 || r.width != cw || r.height != ch {
        return None;
    }
    Some(image)
}

/// Fast SWAR check returning `true` iff every byte in `bytes` is strictly
/// binary (`0x00` or `0xFF`).
///
/// For any byte `b`, `(b ^ (b >> 1)) & 0x7F == 0` holds if and only if all 8
/// bits of `b` are identical (`0x00` or `0xFF`). Processing 8 bytes per word
/// keeps each byte's 7 tested bits isolated because bit 7 is masked out.
#[inline]
pub(crate) fn is_slice_strictly_binary(bytes: &[u8]) -> bool {
    const MASK: u64 = 0x7F7F_7F7F_7F7F_7F7F;
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let word = u64::from_ne_bytes(chunk.try_into().unwrap());
        if ((word ^ (word >> 1)) & MASK) != 0 {
            return false;
        }
    }
    chunks.remainder().iter().all(|&b| b == 0x00 || b == 0xFF)
}

/// Resolve the effective [`DamageRegion`] for full-screen direct scanout.
///
/// Preserves explicit binary fast-mode (`DU` / `A2`) when either:
/// - `force_monochrome` is requested with `DU` (16->2 LUT, safe over grayscale), or
/// - the pre-encoded buffer is declared binary (`SurfaceClass::Binary` or
///   `black_and_white == true`) and verified strictly binary (`0x00`/`0xFF`).
///
/// Upgrades `DU` / `A2` to `GL16` for grayscale surfaces without
/// `force_monochrome` so MTK `hwtcon_v2` never tears grayscale pixels.
pub(crate) fn resolve_direct_scanout_region(
    image_class: SurfaceClass,
    spec_black_and_white: bool,
    base_region: DamageRegion,
    force_monochrome: bool,
    is_binary_pixels: impl FnOnce() -> bool,
) -> DamageRegion {
    let mut region = base_region;
    region.class = if spec_black_and_white {
        SurfaceClass::Binary
    } else {
        image_class
    };
    if matches!(region.waveform, RefreshWaveform::Du | RefreshWaveform::A2) {
        let allow_du_monochrome = region.waveform == RefreshWaveform::Du && force_monochrome;
        let declared_binary = spec_black_and_white || image_class == SurfaceClass::Binary;
        if !allow_du_monochrome && !(declared_binary && is_binary_pixels()) {
            region.waveform = RefreshWaveform::Gl16;
            if region.class == SurfaceClass::Binary {
                region.class = SurfaceClass::PhotoRaw;
            }
        }
    }
    region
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

    /// Stage 1 of frame rendering: run `app.view`, layout, display-list lowering,
    /// tile diffing, and CPU shadow-buffer rasterization without submitting any
    /// hardware EPDC update. Pair with [`Self::commit_prepared_frame`].
    pub fn prepare_frame(&mut self, intent: RefreshIntent) -> PreparedFrame {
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

        let direct_scanout = !plan.is_empty()
            && detect_direct_scanout_image(&self.display_list, geom, &plan).is_some();

        if !plan.is_empty() && !direct_scanout {
            let mut surface = self.backend.surface_mut();
            surface.render_display_list(
                &self.display_list,
                plan.active_rects(),
                &mut self.fonts,
                geom.scale_factor,
            );
        }

        PreparedFrame {
            plan,
            geometry: geom,
            intent,
            direct_scanout,
            frame_count: self.frame_count,
        }
    }

    /// Stage 2 of frame rendering: present a [`PreparedFrame`] to the display
    /// backend (re-laying out automatically if backend geometry changed in the
    /// interim).
    pub fn commit_prepared_frame(&mut self, prepared: PreparedFrame) -> io::Result<DamagePlan> {
        if self.backend.geometry() != prepared.geometry || self.frame_count != prepared.frame_count
        {
            self.differ.reset();
            return self.render_frame(prepared.intent);
        }
        if !prepared.plan.is_empty() {
            if prepared.direct_scanout
                && let Some(image) = detect_direct_scanout_image(
                    &self.display_list,
                    prepared.geometry,
                    &prepared.plan,
                )
            {
                self.backend
                    .present_direct_scanout(image, &prepared.plan)?;
            } else {
                self.backend.present(&prepared.plan)?;
            }
            self.frame_count = self.frame_count.saturating_add(1);
        }
        Ok(prepared.plan)
    }

    /// Build, lay out, tile-diff, rasterize dirty regions, and present one frame.
    pub fn render_frame(&mut self, intent: RefreshIntent) -> io::Result<DamagePlan> {
        let prepared = self.prepare_frame(intent);
        self.commit_prepared_frame(prepared)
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
                if let Some((_, hb)) = hit_test_long_press(&self.arena, x, y) {
                    let action = hb.action.clone();
                    self.app.update(action, &mut ctx);
                } else if !is_blocked_by_modal(&self.arena, x, y) {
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
    use std::sync::Arc;

    use kindle_hw::epdc::ffi::{
        EPDC_FLAG_FORCE_MONOCHROME, MTK_EPDC_FLAG_ENABLE_SWIPE, MTK_EPDC_FLAG_USE_DITHERING_Y4,
        MXCFB_SEND_UPDATE, MXCFB_SEND_UPDATE_MTK, MXCFB_SEND_UPDATE_REX,
        MXCFB_SEND_UPDATE_ZELDA, MXCFB_WAIT_FOR_UPDATE_COMPLETE, MXCFB_WAIT_FOR_UPDATE_SUBMISSION,
        SwipeData, TEMP_USE_AMBIENT, UPDATE_MODE_FULL, UPDATE_MODE_PARTIAL, UpdateMarkerData,
        UpdateRect, UpdateRequest, UpdateRequestMtk, UpdateRequestRex, UpdateRequestZelda,
        WAVEFORM_MODE_AUTO,
    };
    use kindle_hw::epdc::night_mode::{LinuxFbModeIo, ModeIo, NightModeConfig, NightModeState};
    use kindle_hw::epdc::{
        EpdcAbi, NativeFramebufferObservation, UpdateMarkers, all_binary_bytes, encode_native_gray,
        probe_native_framebuffer_fd,
    };
    use kindle_hw::refresh::RefreshWaveform;

    use super::*;
    use crate::types::{GrayImageRef, SurfaceClass};

    /// Native Linux `/dev/fb0` EPDC backend backed directly by `kindle_hw::epdc`.
    pub struct KindleFbBackend {
        file: File,
        ptr: *mut u8,
        map_len: usize,
        shadow: Vec<u8>,
        deferred_shadow_source: Option<Arc<[u8]>>,
        obs: NativeFramebufferObservation,
        rotation: Rotation,
        scale_factor: u32,
        abi: Option<EpdcAbi>,
        night_mode_hw: bool,
        night_mode_state: Option<NightModeState>,
        markers: UpdateMarkers,
        /// Overlapping-buffer fence tracker drained via `MXCFB_WAIT_FOR_UPDATE_SUBMISSION`.
        in_flight: InFlightTracker,
        /// Visual-completion fence tracker drained via `MXCFB_WAIT_FOR_UPDATE_COMPLETE`.
        pending_complete: InFlightTracker,
        submission_wait_supported: bool,
        collision_count: u64,
        last_collision_test: u32,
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
                deferred_shadow_source: None,
                obs,
                // Kindle's kernel framebuffer driver (`hwtcon_v2` / `mxcfb`) already
                // applies hardware scanout rotation (`fb0/rotate`) to `xres x yres`.
                // Software canvas starts upright (`Deg0`) and only flips 180° when
                // portrait orientation is upside-down (`NativePortraitOrientation::Down`).
                rotation: Rotation::Deg0,
                scale_factor: scale_factor.max(1),
                abi: None,
                night_mode_hw: false,
                night_mode_state,
                markers: UpdateMarkers::default(),
                in_flight: InFlightTracker::new(),
                pending_complete: InFlightTracker::new(),
                submission_wait_supported: true,
                collision_count: 0,
                last_collision_test: 0,
            })
        }

        pub fn observation(&self) -> NativeFramebufferObservation {
            self.obs
        }

        /// Total number of completed EPDC updates that reported a non-zero
        /// `collision_test` bitmask from `MXCFB_WAIT_FOR_UPDATE_COMPLETE`.
        #[inline]
        pub const fn collision_count(&self) -> u64 {
            self.collision_count
        }

        /// Most recent `collision_test` value returned by
        /// `MXCFB_WAIT_FOR_UPDATE_COMPLETE`.
        #[inline]
        pub const fn last_collision_test(&self) -> u32 {
            self.last_collision_test
        }

        /// Whether the running kernel supports `MXCFB_WAIT_FOR_UPDATE_SUBMISSION`.
        #[inline]
        pub const fn submission_wait_supported(&self) -> bool {
            self.submission_wait_supported
        }

        pub fn set_night_mode_hw(&mut self, enabled: bool) {
            self.night_mode_hw = enabled;
        }

        fn sync_shadow_if_stale(&mut self) {
            let Some(src) = self.deferred_shadow_source.take() else {
                return;
            };
            let fb_w = self.obs.xres as usize;
            let fb_h = self.obs.yres as usize;
            let stride = self.obs.line_length as usize;
            if src.len() != fb_w.saturating_mul(fb_h) {
                return;
            }
            if stride == fb_w && src.len() <= self.shadow.len() {
                self.shadow[..src.len()].copy_from_slice(&src);
            } else {
                for row in 0..fb_h {
                    let src_off = row * fb_w;
                    let dst_off = row * stride;
                    if dst_off + fb_w <= self.shadow.len() {
                        self.shadow[dst_off..dst_off + fb_w]
                            .copy_from_slice(&src[src_off..src_off + fb_w]);
                    }
                }
            }
        }

        /// Toggle hardware EPDC night mode using [`NightModeState`] (automatically
        /// restoring the pre-launch stock kernel grayscale mode on [`Drop`]).
        pub fn set_hardware_night_mode(&mut self, enabled: bool) -> io::Result<()> {
            if let Some(state) = self.night_mode_state.as_mut() {
                let mut mode_io = LinuxFbModeIo::new(self.file.as_raw_fd());
                let _ = state.apply(&mut mode_io, enabled)?;
                let new_inverted = state.observed_kernel_inverse();
                let hw_inv = state.hardware_inverse();
                if self.obs.inverted_gray8 != new_inverted {
                    self.sync_shadow_if_stale();
                    for b in &mut self.shadow {
                        *b = !*b;
                    }
                    self.obs.inverted_gray8 = new_inverted;
                }
                self.night_mode_hw = hw_inv;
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

        /// Buffer-ownership fence: waits only until EPDC copies `/dev/fb0` into
        /// its working buffer (~5–15 ms).
        fn wait_submission_ioctl(fd: libc::c_int, marker: u32) -> io::Result<()> {
            loop {
                let mut m = marker;
                // SAFETY: `MXCFB_WAIT_FOR_UPDATE_SUBMISSION` (`_IOW('F', 0x37, u32)`)
                // accepts a pointer to a `u32` marker.
                let rc = unsafe {
                    libc::ioctl(fd, MXCFB_WAIT_FOR_UPDATE_SUBMISSION as _, &mut m as *mut u32)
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

        /// Visual-completion fence: waits until the E-ink waveform finishes and
        /// returns the kernel-reported `collision_test` bitmask.
        fn wait_complete_ioctl(fd: libc::c_int, marker: u32) -> io::Result<u32> {
            loop {
                let mut data = UpdateMarkerData {
                    update_marker: marker,
                    collision_test: 0,
                };
                // SAFETY: Valid `UpdateMarkerData` buffer for wait-complete ioctl.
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
                return Ok(data.collision_test);
            }
        }

        /// Wait until `/dev/fb0` is safe to overwrite for `marker`: uses
        /// `MXCFB_WAIT_FOR_UPDATE_SUBMISSION` when supported, falling back
        /// transparently to `MXCFB_WAIT_FOR_UPDATE_COMPLETE` on `ENOTTY`/`EINVAL`.
        fn wait_for_buffer_reuse(
            fd: libc::c_int,
            marker: u32,
            submission_supported: &mut bool,
            pending_complete: &mut InFlightTracker,
            collision_count: &mut u64,
            last_collision_test: &mut u32,
        ) -> io::Result<()> {
            if *submission_supported {
                match Self::wait_submission_ioctl(fd, marker) {
                    Ok(()) => return Ok(()),
                    Err(err)
                        if matches!(
                            err.raw_os_error(),
                            Some(libc::ENOTTY | libc::EINVAL | libc::EOPNOTSUPP)
                        ) =>
                    {
                        *submission_supported = false;
                    }
                    Err(err) => return Err(err),
                }
            }
            let collision = Self::wait_complete_ioctl(fd, marker)?;
            *last_collision_test = collision;
            if collision != 0 {
                *collision_count = collision_count.saturating_add(1);
            }
            pending_complete.mark_completed(marker);
            Ok(())
        }

        /// Write `src` into the `MAP_SHARED` `/dev/fb0` mapping at `offset`
        /// via raw pointer copy without creating a `&mut [u8]` slice over
        /// kernel/EPDC-accessible shared memory.
        #[inline]
        fn write_fb_bytes(&mut self, offset: usize, src: &[u8]) {
            if src.is_empty() {
                return;
            }
            if let Some(end) = offset.checked_add(src.len())
                && end <= self.map_len
            {
                // SAFETY: `self.ptr` points to a valid `PROT_WRITE` `mmap`
                // region of `self.map_len` bytes, bounds are checked above,
                // `src` is a distinct Rust buffer, and overlapping EPDC
                // buffer-reuse fences have already completed.
                unsafe {
                    std::ptr::copy_nonoverlapping(src.as_ptr(), self.ptr.add(offset), src.len());
                }
            }
        }

        fn copy_shadow_rect_to_fb(&mut self, fb_rect: PhysicalRect) {
            let stride = self.obs.line_length as usize;
            let fx0 = fb_rect.x.max(0) as usize;
            let fy0 = fb_rect.y.max(0) as usize;
            let fw = fb_rect.width as usize;
            let fh = fb_rect.height as usize;
            if fx0 == 0 && fw == stride && (fy0 + fh) * stride <= self.map_len {
                let start = fy0 * stride;
                let end = (fy0 + fh) * stride;
                let src_ptr = self.shadow.as_ptr();
                // SAFETY: `start..end` is within both `self.shadow` and `self.map_len`.
                unsafe {
                    std::ptr::copy_nonoverlapping(src_ptr.add(start), self.ptr.add(start), end - start);
                }
            } else {
                let src_ptr = self.shadow.as_ptr();
                for row in fy0..(fy0 + fh) {
                    let off = row * stride + fx0;
                    let end = off + fw;
                    if end <= self.map_len && end <= self.shadow.len() {
                        // SAFETY: `off..end` is within both `self.shadow` and `self.map_len`.
                        unsafe {
                            std::ptr::copy_nonoverlapping(src_ptr.add(off), self.ptr.add(off), fw);
                        }
                    }
                }
            }
        }

        fn present_region(
            &mut self,
            region: &DamageRegion,
            force_monochrome: bool,
            force_full: bool,
            skip_binary_guard: bool,
        ) -> io::Result<()> {
            self.sync_shadow_if_stale();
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
            // Direct EMR ink (`skip_binary_guard == true`) intentionally bypasses
            // this guard so live stylus strokes over anti-aliased book text stay
            // on fast `A2`/`DU` and never silently degrade to 260 ms `GL16`.
            let mut effective = *region;
            if matches!(effective.waveform, RefreshWaveform::Du | RefreshWaveform::A2)
                && !force_monochrome
                && !skip_binary_guard
                && !self.is_fb_rect_binary(fb_rect)
            {
                effective.waveform = RefreshWaveform::Gl16;
                if effective.class == SurfaceClass::Binary {
                    effective.class = SurfaceClass::UiGray;
                }
            }

            let fd = self.file.as_raw_fd();
            if force_full {
                // Full-region re-drive (e.g. silent post-DU GL16 refinement) must wait
                // for prior overlapping waveforms to FINISH driving the panel, not just
                // copy `/dev/fb0`, or MTK hwtcon_v2 will report an LUT collision and
                // drop/corrupt the refinement pass.
                self.wait_for_complete()?;
            } else {
                // Wait ONLY for overlapping in-flight updates to copy `/dev/fb0` into
                // the EPDC working buffer before writing shadow -> fb0.
                let sub_supported = &mut self.submission_wait_supported;
                let pending_complete = &mut self.pending_complete;
                let collision_count = &mut self.collision_count;
                let last_collision_test = &mut self.last_collision_test;
                self.in_flight.wait_for_overlapping(fb_rect, |marker| {
                    Self::wait_for_buffer_reuse(
                        fd,
                        marker,
                        sub_supported,
                        pending_complete,
                        collision_count,
                        last_collision_test,
                    )
                })?;
            }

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
                    force_full,
                    marker,
                )
            })?;

            let sub_supported = &mut self.submission_wait_supported;
            let pending_complete = &mut self.pending_complete;
            let collision_count = &mut self.collision_count;
            let last_collision_test = &mut self.last_collision_test;
            self.in_flight.record(marker, fb_rect, |evicted| {
                Self::wait_for_buffer_reuse(
                    fd,
                    evicted,
                    sub_supported,
                    pending_complete,
                    collision_count,
                    last_collision_test,
                )
            })?;
            let _ = self
                .pending_complete
                .record(marker, fb_rect, |_| Ok::<(), io::Error>(()));
            Ok(())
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
            force_full: bool,
            marker: u32,
        ) -> io::Result<()> {
            let update_region = UpdateRect {
                top: fb_rect.y.max(0) as u32,
                left: fb_rect.x.max(0) as u32,
                width: fb_rect.width,
                height: fb_rect.height,
            };
            let update_mode = if region.flashing || force_full {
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
            self.sync_shadow_if_stale();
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
                self.present_region(
                    region,
                    plan.region_force_monochrome(idx),
                    plan.region_force_full(idx),
                    false,
                )?;
            }
            Ok(())
        }

        fn present_direct_region(&mut self, region: &DamageRegion) -> io::Result<()> {
            let skip_binary_guard =
                matches!(region.waveform, RefreshWaveform::A2 | RefreshWaveform::Du);
            let force_full = region.waveform == RefreshWaveform::Gl16;
            self.present_region(region, skip_binary_guard, force_full, skip_binary_guard)
        }

        fn present_direct_scanout(
            &mut self,
            image: &GrayImageRef,
            plan: &DamagePlan,
        ) -> io::Result<()> {
            let matches_native = image.is_valid()
                && image.preencoded_spec.is_some_and(|spec| {
                    spec.width == self.obs.xres
                        && spec.height == self.obs.yres
                        && Rotation::from_degrees(spec.rotation) == self.rotation
                        && spec.invert == self.obs.inverted_gray8
                });
            if !matches_native {
                let (cw, ch) = self.geometry().canvas_size();
                let full = crate::types::RectI32::new(0, 0, cw as i32, ch as i32);
                let src_crop =
                    crate::types::RectI32::new(0, 0, image.width as i32, image.height as i32);
                {
                    let mut surface = self.surface_mut();
                    surface.blit_image(full, src_crop, full, image);
                }
                return self.present(plan);
            }

            let fb_rect = PhysicalRect {
                x: 0,
                y: 0,
                width: self.obs.xres,
                height: self.obs.yres,
            };
            let fd = self.file.as_raw_fd();
            let sub_supported = &mut self.submission_wait_supported;
            let pending_complete = &mut self.pending_complete;
            let collision_count = &mut self.collision_count;
            let last_collision_test = &mut self.last_collision_test;
            self.in_flight.wait_for_overlapping(fb_rect, |marker| {
                Self::wait_for_buffer_reuse(
                    fd,
                    marker,
                    sub_supported,
                    pending_complete,
                    collision_count,
                    last_collision_test,
                )
            })?;

            // Copy directly from pre-encoded `image.pixels` into `/dev/fb0`
            // without touching `self.shadow` (synced lazily only if switching
            // back to composite UI).
            let stride = self.obs.line_length as usize;
            let fb_w = self.obs.xres as usize;
            let fb_h = self.obs.yres as usize;
            if stride == fb_w && image.pixels.len() == self.map_len {
                self.write_fb_bytes(0, &image.pixels);
            } else {
                for row in 0..fb_h {
                    let src_off = row * fb_w;
                    let dst_off = row * stride;
                    if let Some(src_end) = src_off.checked_add(fb_w)
                        && src_end <= image.pixels.len()
                    {
                        self.write_fb_bytes(dst_off, &image.pixels[src_off..src_end]);
                    }
                }
            }

            let base_region = plan
                .active_regions()
                .first()
                .copied()
                .unwrap_or(DamageRegion {
                    rect: fb_rect,
                    class: image.class,
                    waveform: plan.waveform,
                    flashing: plan.flashing,
                    animation: plan.animation,
                });
            let spec_bw = image.preencoded_spec.is_some_and(|s| s.black_and_white);
            let region = resolve_direct_scanout_region(
                image.class,
                spec_bw,
                base_region,
                plan.region_force_monochrome(0),
                || is_slice_strictly_binary(&image.pixels),
            );

            let obs = self.obs;
            let rotation = self.rotation;
            let night_mode_hw = self.night_mode_hw;
            let abi_slot = &mut self.abi;
            let force_full = plan.region_force_full(0);
            let marker = self.markers.submit_checked(|marker| {
                Self::send_update_ioctl(
                    fd,
                    abi_slot,
                    obs,
                    rotation,
                    night_mode_hw,
                    fb_rect,
                    &region,
                    force_full,
                    marker,
                )
            })?;

            let sub_supported = &mut self.submission_wait_supported;
            let pending_complete = &mut self.pending_complete;
            let collision_count = &mut self.collision_count;
            let last_collision_test = &mut self.last_collision_test;
            self.in_flight.record(marker, fb_rect, |evicted| {
                Self::wait_for_buffer_reuse(
                    fd,
                    evicted,
                    sub_supported,
                    pending_complete,
                    collision_count,
                    last_collision_test,
                )
            })?;
            let _ = self
                .pending_complete
                .record(marker, fb_rect, |_| Ok::<(), io::Error>(()));

            self.deferred_shadow_source = Some(Arc::clone(&image.pixels));
            Ok(())
        }

        fn wait_for_complete(&mut self) -> io::Result<()> {
            let fd = self.file.as_raw_fd();
            let collision_count = &mut self.collision_count;
            let last_collision_test = &mut self.last_collision_test;
            self.pending_complete.wait_all(|marker| {
                let collision = Self::wait_complete_ioctl(fd, marker)?;
                *last_collision_test = collision;
                if collision != 0 {
                    *collision_count = collision_count.saturating_add(1);
                }
                Ok::<(), io::Error>(())
            })?;
            self.in_flight.clear();
            Ok(())
        }

        fn set_rotation(&mut self, rotation: Rotation) {
            self.rotation = rotation;
        }

        fn set_inverted_gray8(&mut self, inverted: bool) {
            if self.obs.inverted_gray8 != inverted {
                self.sync_shadow_if_stale();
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

    #[test]
    fn full_bleed_preencoded_image_uses_direct_scanout_and_falls_back_on_composite() {
        use std::sync::Arc;

        use crate::headless::HeadlessBackend;
        use crate::types::{BoxStyle, Gray, GrayImageRef, ImageFit, LayoutStyle, SurfaceClass};
        use kindle_hw::epdc::FrameRenderSpec;
        use kindle_hw::profile::DeviceProfile;

        struct SpyBackend {
            inner: HeadlessBackend,
            surface_calls: usize,
            present_calls: usize,
            direct_scanout_calls: usize,
        }

        impl DisplayBackend for SpyBackend {
            fn geometry(&self) -> SurfaceGeometry {
                self.inner.geometry()
            }
            fn surface_mut(&mut self) -> PhysicalSurface<'_> {
                self.surface_calls += 1;
                self.inner.surface_mut()
            }
            fn present(&mut self, plan: &DamagePlan) -> io::Result<()> {
                self.present_calls += 1;
                self.inner.present(plan)
            }
            fn present_direct_scanout(
                &mut self,
                image: &GrayImageRef,
                plan: &DamagePlan,
            ) -> io::Result<()> {
                self.direct_scanout_calls += 1;
                let (cw, ch) = self.inner.geometry().canvas_size();
                let full = crate::types::RectI32::new(0, 0, cw as i32, ch as i32);
                let src = crate::types::RectI32::new(0, 0, image.width as i32, image.height as i32);
                self.inner.surface_mut().blit_image(full, src, full, image);
                self.inner.present(plan)
            }
        }

        #[derive(Clone, Copy)]
        enum Act {
            NextPage,
            ToggleOverlay,
        }

        struct ComicApp {
            page: GrayImageRef,
            overlay: bool,
        }

        impl EinkApp for ComicApp {
            type Action = Act;
            fn update(&mut self, action: Act, ctx: &mut AppContext<Act>) {
                match action {
                    Act::NextPage => {
                        let spec = self.page.preencoded_spec.unwrap();
                        let len = (spec.width * spec.height) as usize;
                        self.page = GrayImageRef::from_preencoded(
                            Arc::from(vec![0x7Au8; len]),
                            spec,
                            self.page.generation + 1,
                            SurfaceClass::PhotoRaw,
                        );
                        ctx.request_refresh(RefreshIntent::FastPageTurn);
                    }
                    Act::ToggleOverlay => {
                        self.overlay = !self.overlay;
                        ctx.request_refresh(RefreshIntent::UiNormal);
                    }
                }
            }
            fn view(&self, ui: &mut Ui<'_, Act>) {
                ui.zstack(LayoutStyle::fill(), |ui| {
                    ui.image(self.page.clone(), ImageFit::Stretch, LayoutStyle::fill());
                    if self.overlay {
                        ui.panel(
                            LayoutStyle::fixed(200, 60),
                            BoxStyle::solid(Gray::BLACK),
                            |_| {},
                        );
                    }
                });
            }
        }

        let inner = HeadlessBackend::new_kpw6();
        let geom = inner.geometry();
        let spec = FrameRenderSpec {
            width: geom.fb_width,
            height: geom.fb_height,
            rotation: 0,
            invert: false,
            black_and_white: false,
        };
        let init_pixels = vec![0x42u8; (geom.fb_width * geom.fb_height) as usize];
        let app = ComicApp {
            page: GrayImageRef::from_preencoded(
                Arc::from(init_pixels),
                spec,
                1,
                SurfaceClass::PhotoRaw,
            ),
            overlay: false,
        };
        let spy = SpyBackend {
            inner,
            surface_calls: 0,
            present_calls: 0,
            direct_scanout_calls: 0,
        };
        let theme = ThemeMetrics::for_profile(DeviceProfile::Paperwhite6, false);
        let mut rt = EinkRuntime::new(app, spy, theme);

        // Frame 0 & Frame 1: single full-bleed matching pre-encoded image -> direct scanout, 0 surface_mut calls!
        let _ = rt.render_frame(RefreshIntent::Auto).unwrap();
        assert_eq!(rt.backend().direct_scanout_calls, 1);
        assert_eq!(rt.backend().surface_calls, 0);
        assert_eq!(rt.backend().present_calls, 0);
        assert_eq!(rt.backend().inner.pixel_luma(100, 100), Some(0x42));

        let _ = rt.dispatch(Act::NextPage).unwrap();
        assert_eq!(rt.backend().direct_scanout_calls, 2);
        assert_eq!(rt.backend().surface_calls, 0);
        assert_eq!(rt.backend().present_calls, 0);
        assert_eq!(rt.backend().inner.pixel_luma(100, 100), Some(0x7A));

        // Frame 2: adding overlay chrome switches to composite surface_mut + present.
        let _ = rt.dispatch(Act::ToggleOverlay).unwrap();
        assert_eq!(rt.backend().direct_scanout_calls, 2);
        assert_eq!(rt.backend().surface_calls, 1);
        assert_eq!(rt.backend().present_calls, 1);

        // Verify HeadlessBackend default `present_direct_scanout` works seamlessly too.
        let mut hb_rt = EinkRuntime::new(
            ComicApp {
                page: GrayImageRef::from_preencoded(
                    Arc::from(vec![0x55u8; (geom.fb_width * geom.fb_height) as usize]),
                    spec,
                    1,
                    SurfaceClass::PhotoRaw,
                ),
                overlay: false,
            },
            HeadlessBackend::new_kpw6(),
            theme,
        );
        let _ = hb_rt.render_frame(RefreshIntent::Auto).unwrap();
        assert_eq!(hb_rt.backend().pixel_luma(10, 10), Some(0x55));
        assert_eq!(hb_rt.backend().history().len(), 1);
    }

    #[test]
    fn rotated_scribe_preencoded_image_hits_direct_scanout_for_stretch_and_contain() {
        use std::sync::Arc;

        use crate::headless::HeadlessBackend;
        use crate::surface::Rotation;
        use crate::types::{GrayImageRef, ImageFit, LayoutStyle, SurfaceClass};
        use kindle_hw::epdc::FrameRenderSpec;
        use kindle_hw::profile::DeviceProfile;

        struct RotatedSpyBackend {
            inner: HeadlessBackend,
            direct_scanout_calls: usize,
            surface_calls: usize,
        }
        impl DisplayBackend for RotatedSpyBackend {
            fn geometry(&self) -> SurfaceGeometry {
                self.inner.geometry()
            }
            fn surface_mut(&mut self) -> PhysicalSurface<'_> {
                self.surface_calls += 1;
                self.inner.surface_mut()
            }
            fn present(&mut self, plan: &DamagePlan) -> io::Result<()> {
                self.inner.present(plan)
            }
            fn present_direct_scanout(
                &mut self,
                image: &GrayImageRef,
                plan: &DamagePlan,
            ) -> io::Result<()> {
                self.direct_scanout_calls += 1;
                self.inner.present_direct_scanout(image, plan)
            }
        }

        struct RotatedApp {
            page: GrayImageRef,
            fit: ImageFit,
        }
        impl EinkApp for RotatedApp {
            type Action = ();
            fn update(&mut self, _: (), _: &mut AppContext<()>) {}
            fn view(&self, ui: &mut Ui<'_, ()>) {
                ui.zstack(LayoutStyle::fill(), |ui| {
                    ui.image(self.page.clone(), self.fit, LayoutStyle::fill());
                });
            }
        }

        // Rotated Kindle Scribe framebuffer (raw 1860x2480 rotated 90° -> canvas 2480x1860).
        let base = HeadlessBackend::new_for_profile(DeviceProfile::Scribe, Rotation::Deg90, false);
        let geom = base.geometry();
        assert_eq!((geom.fb_width, geom.fb_height), (1860, 2480));
        assert_eq!(geom.canvas_size(), (2480, 1860));
        let spec = FrameRenderSpec {
            width: geom.fb_width,
            height: geom.fb_height,
            rotation: 90,
            invert: false,
            black_and_white: false,
        };
        let page = GrayImageRef::from_preencoded(
            Arc::from(vec![0x68u8; (geom.fb_width * geom.fb_height) as usize]),
            spec,
            1,
            SurfaceClass::PhotoRaw,
        );
        let theme = ThemeMetrics::for_profile(DeviceProfile::Scribe, true);

        for fit in [ImageFit::Stretch, ImageFit::Contain] {
            let spy = RotatedSpyBackend {
                inner: HeadlessBackend::new_for_profile(
                    DeviceProfile::Scribe,
                    Rotation::Deg90,
                    false,
                ),
                direct_scanout_calls: 0,
                surface_calls: 0,
            };
            let mut rt = EinkRuntime::new(
                RotatedApp {
                    page: page.clone(),
                    fit,
                },
                spy,
                theme,
            );
            let _ = rt.render_frame(RefreshIntent::PageTurn { swipe: None }).unwrap();
            assert_eq!(
                rt.backend().direct_scanout_calls,
                1,
                "rotated Scribe preencoded image with {fit:?} must hit direct scanout"
            );
            assert_eq!(
                rt.backend().surface_calls,
                0,
                "direct scanout must bypass shadow surface rasterization for {fit:?}"
            );
        }
    }

    #[test]
    fn swar_binary_pixel_check_matches_scalar_truth() {
        assert!(is_slice_strictly_binary(&[]));
        assert!(is_slice_strictly_binary(&[0x00, 0xFF, 0x00, 0xFF]));
        let mut all_bin = vec![0xFFu8; 31];
        for i in (0..all_bin.len()).step_by(3) {
            all_bin[i] = 0x00;
        }
        assert!(is_slice_strictly_binary(&all_bin));

        for bad in 1u8..=0xFEu8 {
            for pos in [0usize, 7, 8, 15, 29, 30] {
                let mut buf = all_bin.clone();
                buf[pos] = bad;
                assert!(
                    !is_slice_strictly_binary(&buf),
                    "non-binary byte 0x{bad:02x} at pos {pos} must be rejected"
                );
            }
        }
    }

    #[test]
    fn direct_scanout_preserves_binary_du_and_protects_grayscale() {
        let base_du = DamageRegion {
            rect: PhysicalRect {
                x: 0,
                y: 0,
                width: 100,
                height: 100,
            },
            class: SurfaceClass::PhotoRaw,
            waveform: RefreshWaveform::Du,
            flashing: false,
            animation: None,
        };
        // Genuine binary pre-encoded comic page keeps fast DU waveform.
        let r_bin = resolve_direct_scanout_region(SurfaceClass::Binary, true, base_du, false, || true);
        assert_eq!(r_bin.waveform, RefreshWaveform::Du);
        assert_eq!(r_bin.class, SurfaceClass::Binary);

        // Mislabeled binary frame containing gray pixels upgrades safely to GL16.
        let r_fake_bin =
            resolve_direct_scanout_region(SurfaceClass::Binary, true, base_du, false, || false);
        assert_eq!(r_fake_bin.waveform, RefreshWaveform::Gl16);
        assert_eq!(r_fake_bin.class, SurfaceClass::PhotoRaw);

        // Grayscale PhotoRaw without force_monochrome upgrades DU -> GL16.
        let r_gray =
            resolve_direct_scanout_region(SurfaceClass::PhotoRaw, false, base_du, false, || true);
        assert_eq!(r_gray.waveform, RefreshWaveform::Gl16);
        assert_eq!(r_gray.class, SurfaceClass::PhotoRaw);

        // Explicit force_monochrome allows 16->2 DU over grayscale.
        let r_mono =
            resolve_direct_scanout_region(SurfaceClass::PhotoRaw, false, base_du, true, || false);
        assert_eq!(r_mono.waveform, RefreshWaveform::Du);

        // Explicit force_monochrome NEVER allows 2->2 A2 over grayscale.
        let base_a2 = DamageRegion {
            waveform: RefreshWaveform::A2,
            ..base_du
        };
        let r_a2_gray =
            resolve_direct_scanout_region(SurfaceClass::PhotoRaw, false, base_a2, true, || false);
        assert_eq!(r_a2_gray.waveform, RefreshWaveform::Gl16);
    }
}
