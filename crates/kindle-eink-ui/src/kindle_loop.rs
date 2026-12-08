//! Production Kindle E-ink event loop, cross-thread wake-pipe [`AppProxy`],
//! coarse [`TimerQueue`], [`FrontlightControl`], batched `evdev` touch reader,
//! and supervisor `SOCK_SEQPACKET` lifecycle integration.
//!
//! Architecture:
//! - Platform-independent core (`EventLoopCore`, `AppProxy`, `TimerQueue`,
//!   `FrontlightControl`, `TouchCalibration`, `EvdevTouchDecoder`) compiles and
//!   is 100% unit-tested on both macOS and Linux.
//! - Native Linux runner (`EvdevTouchReader`, `run_kindle_event_loop`,
//!   `run_kindle_app`) compiles cleanly for both `x86_64` and `ARMv7` musl,
//!   sleeping in `poll(2)` with zero busy-waiting when idle.

use std::collections::VecDeque;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kindle_hw::frontlight::{
    FRONTLIGHT_MAX_LEVEL, LightBackend, LightCapabilities, LightKind, LightReply, LightRequest,
    LightResult, LightState, LightWorker, clamp_level,
};
use kindle_hw::supervisor_protocol::SnapshotEpdc;
use kindle_hw::supervisor_sock::{IpcMessage, IpcMsgType};
use kindle_hw::wake_pipe::{WakePipe, poke_pipe};

use crate::diff::DamagePlan;
use crate::input::TouchEvent;
use crate::runtime::{DisplayBackend, EinkApp, EinkRuntime};
use crate::stylus::{PalmRejectionGate, StylusEvent};
use crate::surface::{Rotation, SurfaceGeometry};
use crate::theme::ThemeMetrics;
use crate::types::RefreshIntent;

/// Maximum number of Linux `input_event` records read per `read(2)` syscall
/// (matching the Scribe low-latency touch batching baseline).
pub const EVDEV_READ_BATCH: usize = 32;

// Linux `evdev` event type & code constants (defined explicitly for zero extra deps).
pub const EV_SYN: u16 = 0x00;
pub const EV_KEY: u16 = 0x01;
pub const EV_ABS: u16 = 0x03;

pub const SYN_REPORT: u16 = 0x00;
pub const SYN_DROPPED: u16 = 0x03;

pub const BTN_TOUCH: u16 = 0x14a;

pub const ABS_X: u16 = 0x00;
pub const ABS_Y: u16 = 0x01;
pub const ABS_MT_SLOT: u16 = 0x2f;
pub const ABS_MT_POSITION_X: u16 = 0x35;
pub const ABS_MT_POSITION_Y: u16 = 0x36;
pub const ABS_MT_TRACKING_ID: u16 = 0x39;

/// Application lifecycle phase coordinated with the Kindle supervisor.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LifecyclePhase {
    #[default]
    Active,
    Sleeping,
    Exiting,
}

/// Hardware or lifecycle event fed into [`EventLoopCore::handle_hardware_event`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HardwareEvent {
    Touch(TouchEvent),
    Stylus(StylusEvent),
    WakePipeSignaled,
    TimerTick,
    Supervisor(IpcMessage),
    SupervisorPeerClosed,
}

/// Thread-safe, cloneable handle allowing background workers (network, image
/// decode, pagination, SQLite) to dispatch `A` actions to the single-threaded
/// main `poll(2)` loop with zero polling via [`kindle_hw::wake_pipe::WakePipe`].
pub struct AppProxy<A: Send + 'static> {
    queue: Arc<Mutex<VecDeque<A>>>,
    wake_write: Arc<OwnedFd>,
}

impl<A: Send + 'static> Clone for AppProxy<A> {
    fn clone(&self) -> Self {
        Self {
            queue: Arc::clone(&self.queue),
            wake_write: Arc::clone(&self.wake_write),
        }
    }
}

impl<A: Send + 'static> AppProxy<A> {
    /// Push one action and immediately wake the main `poll(2)` loop.
    pub fn send(&self, action: A) {
        if let Ok(mut guard) = self.queue.lock() {
            guard.push_back(action);
        }
        poke_pipe(&self.wake_write);
    }

    /// Push a batch of actions and poke the wake pipe once if any were queued.
    pub fn send_batch(&self, actions: impl IntoIterator<Item = A>) {
        let mut pushed = false;
        if let Ok(mut guard) = self.queue.lock() {
            for action in actions {
                guard.push_back(action);
                pushed = true;
            }
        }
        if pushed {
            poke_pipe(&self.wake_write);
        }
    }

    /// Current number of queued actions awaiting main-thread dispatch.
    pub fn pending_len(&self) -> usize {
        self.queue.lock().map_or(0, |guard| guard.len())
    }
}

#[derive(Clone, Debug)]
struct TimerEntry<A> {
    id: u64,
    deadline: Instant,
    action: A,
}

/// Coarse one-shot and named timer queue designed for E-ink sleep efficiency:
/// returns `None` from [`Self::next_timeout`] when empty so `poll(2)` can pass
/// timeout `-1` and leave the CPU completely asleep.
#[derive(Clone, Debug)]
pub struct TimerQueue<A> {
    entries: Vec<TimerEntry<A>>,
}

impl<A> Default for TimerQueue<A> {
    fn default() -> Self {
        Self::new()
    }
}

impl<A> TimerQueue<A> {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Schedule a named timer firing after `duration` from now.
    /// Replacing an existing timer with the same `id` deduplicates resets
    /// (e.g. extending a toast auto-dismiss deadline).
    pub fn schedule_after(&mut self, id: u64, duration: Duration, action: A) {
        self.schedule_after_at(id, Instant::now(), duration, action);
    }

    /// Deterministic variant of [`Self::schedule_after`] anchored at `now`.
    pub fn schedule_after_at(&mut self, id: u64, now: Instant, duration: Duration, action: A) {
        let deadline = now.checked_add(duration).unwrap_or(now);
        self.schedule_at(id, deadline, action);
    }

    /// Schedule or replace a named timer at an explicit [`Instant`] deadline.
    pub fn schedule_at(&mut self, id: u64, deadline: Instant, action: A) {
        self.entries.retain(|entry| entry.id != id);
        self.entries.push(TimerEntry {
            id,
            deadline,
            action,
        });
    }

    /// Cancel a scheduled timer by `id`. Returns `true` if one was removed.
    pub fn cancel(&mut self, id: u64) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.id != id);
        self.entries.len() != before
    }

    /// Remaining duration until the earliest timer fires, or `None` when empty.
    pub fn next_timeout(&self) -> Option<Duration> {
        self.next_timeout_at(Instant::now())
    }

    /// Deterministic variant of [`Self::next_timeout`] anchored at `now`.
    pub fn next_timeout_at(&self, now: Instant) -> Option<Duration> {
        self.entries
            .iter()
            .map(|e| e.deadline)
            .min()
            .map(|earliest| earliest.saturating_duration_since(now))
    }

    /// Drain all timers whose deadline is `<= now`, ordered chronologically.
    pub fn drain_due(&mut self, now: Instant) -> Vec<A> {
        let mut due: Vec<TimerEntry<A>> = Vec::new();
        let mut pending: Vec<TimerEntry<A>> = Vec::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            if entry.deadline <= now {
                due.push(entry);
            } else {
                pending.push(entry);
            }
        }
        self.entries = pending;
        due.sort_by_key(|entry| (entry.deadline, entry.id));
        due.into_iter().map(|entry| entry.action).collect()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// High-level frontlight brightness & warmth controller wrapping
/// [`kindle_hw::frontlight::LightState`] and optional asynchronous [`LightWorker`].
pub struct FrontlightControl {
    capabilities: LightCapabilities,
    state: LightState,
    worker: Option<LightWorker>,
    next_request_id: u64,
}

impl FrontlightControl {
    /// Create a state-tracking frontlight controller without a hardware worker
    /// (ideal for headless testing or apps that drive LIPC externally).
    pub fn new(capabilities: LightCapabilities) -> Self {
        Self {
            capabilities,
            state: LightState::default(),
            worker: None,
            next_request_id: 1,
        }
    }

    /// Create a frontlight controller backed by a dedicated [`LightWorker`] thread.
    pub fn with_worker<B: LightBackend>(
        capabilities: LightCapabilities,
        backend: Arc<B>,
    ) -> io::Result<Self> {
        let worker = LightWorker::spawn(backend, "eink-frontlight")?;
        Ok(Self {
            capabilities,
            state: LightState::default(),
            worker: Some(worker),
            next_request_id: 1,
        })
    }

    #[inline]
    pub const fn capabilities(&self) -> LightCapabilities {
        self.capabilities
    }

    #[inline]
    pub const fn state(&self) -> &LightState {
        &self.state
    }

    #[inline]
    pub fn brightness(&self) -> u8 {
        self.state
            .desired_brightness
            .or(self.state.applied_brightness)
            .unwrap_or(0)
    }

    #[inline]
    pub fn warmth(&self) -> u8 {
        self.state
            .desired_warmth
            .or(self.state.applied_warmth)
            .unwrap_or(0)
    }

    /// Set desired brightness (`0..=24`), clamping to hardware bounds and
    /// flushing to the async worker if attached.
    pub fn set_brightness(&mut self, level: u8) -> u8 {
        let clamped = clamp_level(level);
        if self.capabilities.supports(LightKind::Brightness) {
            self.state
                .set_desired(self.capabilities, LightKind::Brightness, clamped);
            if self.worker.is_none() {
                self.state.record_applied(LightKind::Brightness, clamped);
            } else {
                let _ = self.flush_pending();
            }
        }
        self.brightness()
    }

    /// Set desired warmth (`0..=24`), clamping to hardware bounds and flushing
    /// to the async worker if attached.
    pub fn set_warmth(&mut self, level: u8) -> u8 {
        let clamped = clamp_level(level);
        if self.capabilities.supports(LightKind::Warmth) {
            self.state
                .set_desired(self.capabilities, LightKind::Warmth, clamped);
            if self.worker.is_none() {
                self.state.record_applied(LightKind::Warmth, clamped);
            } else {
                let _ = self.flush_pending();
            }
        }
        self.warmth()
    }

    pub fn step_brightness(&mut self, delta: i8) -> u8 {
        let next = (i16::from(self.brightness()) + i16::from(delta))
            .clamp(0, i16::from(FRONTLIGHT_MAX_LEVEL)) as u8;
        self.set_brightness(next)
    }

    pub fn step_warmth(&mut self, delta: i8) -> u8 {
        let next = (i16::from(self.warmth()) + i16::from(delta))
            .clamp(0, i16::from(FRONTLIGHT_MAX_LEVEL)) as u8;
        self.set_warmth(next)
    }

    /// Enqueue an asynchronous hardware brightness/warmth query when a worker is attached.
    pub fn request_query(&mut self) -> io::Result<()> {
        if let Some(worker) = &self.worker {
            let id = self.next_request_id;
            self.next_request_id = self.next_request_id.wrapping_add(1);
            worker.send(
                id,
                LightRequest::Query {
                    brightness: self.capabilities.brightness,
                    warmth: self.capabilities.warmth,
                },
            )?;
        }
        Ok(())
    }

    /// Dispatch the next coalesced pending hardware write to the worker.
    pub fn flush_pending(&mut self) -> io::Result<bool> {
        let Some(worker) = &self.worker else {
            return Ok(false);
        };
        let Some((kind, value)) = self.state.take_next_pending() else {
            return Ok(false);
        };
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1);
        worker.send(id, LightRequest::Set { kind, value })?;
        Ok(true)
    }

    /// Non-blockingly drain replies from the worker and record applied values.
    pub fn poll_replies(&mut self) -> io::Result<Vec<LightReply>> {
        let Some(worker) = &self.worker else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        while let Some(reply) = worker.try_recv_nonblocking()? {
            match &reply.result {
                LightResult::Query { brightness, warmth } => {
                    if let Some(Ok(v)) = brightness {
                        self.state.record_applied(LightKind::Brightness, *v);
                    }
                    if let Some(Ok(v)) = warmth {
                        self.state.record_applied(LightKind::Warmth, *v);
                    }
                }
                LightResult::Set {
                    kind,
                    value,
                    result,
                } => {
                    if result.is_ok() {
                        self.state.record_applied(*kind, *value);
                    }
                }
            }
            out.push(reply);
        }
        Ok(out)
    }

    /// Gracefully stop the background lighting worker if present.
    pub fn stop(&mut self, timeout: Duration) -> io::Result<()> {
        if let Some(worker) = &mut self.worker {
            worker.stop(timeout)?;
        }
        Ok(())
    }
}

/// Raw sensor axis bounds for mapping touch coordinates onto framebuffer space.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TouchCalibration {
    pub min_x: i32,
    pub max_x: i32,
    pub min_y: i32,
    pub max_y: i32,
}

impl TouchCalibration {
    pub const fn new(min_x: i32, max_x: i32, min_y: i32, max_y: i32) -> Self {
        Self {
            min_x,
            max_x,
            min_y,
            max_y,
        }
    }

    pub const fn for_framebuffer(fb_width: u32, fb_height: u32) -> Self {
        Self {
            min_x: 0,
            max_x: fb_width.saturating_sub(1) as i32,
            min_y: 0,
            max_y: fb_height.saturating_sub(1) as i32,
        }
    }

    /// Map a raw touch sensor coordinate `(raw_x, raw_y)` into upright logical
    /// UI coordinates respecting `geom.rotation` (`0/90/180/270`) and `scale_factor`.
    pub fn map_to_logical(self, raw_x: i32, raw_y: i32, geom: SurfaceGeometry) -> (i32, i32) {
        let fb_w = geom.fb_width.max(1);
        let fb_h = geom.fb_height.max(1);
        let fx = scale_axis(raw_x, self.min_x, self.max_x, fb_w);
        let fy = scale_axis(raw_y, self.min_y, self.max_y, fb_h);

        // Exact inverse of `PhysicalSurface::map_point(cx, cy) -> (fx, fy)`.
        let (cx, cy) = match geom.rotation {
            Rotation::Deg0 => (fx, fy),
            Rotation::Deg90 => (fy, fb_w - 1 - fx),
            Rotation::Deg180 => (fb_w - 1 - fx, fb_h - 1 - fy),
            Rotation::Deg270 => (fb_h - 1 - fy, fx),
        };
        let scale = geom.scale_factor.max(1);
        ((cx / scale) as i32, (cy / scale) as i32)
    }
}

#[inline]
fn scale_axis(raw: i32, min: i32, max: i32, extent: u32) -> u32 {
    let span = i64::from(max) - i64::from(min);
    if span <= 0 || extent <= 1 {
        return 0;
    }
    let clamped = (i64::from(raw) - i64::from(min)).clamp(0, span);
    ((clamped * i64::from(extent - 1) + span / 2) / span) as u32
}

/// Platform-independent representation of a Linux `input_event` record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RawEvdevEvent {
    pub time_ms: u64,
    pub event_type: u16,
    pub code: u16,
    pub value: i32,
}

impl RawEvdevEvent {
    pub const fn new(time_ms: u64, event_type: u16, code: u16, value: i32) -> Self {
        Self {
            time_ms,
            event_type,
            code,
            value,
        }
    }
}

/// Stateful Linux `evdev` touch protocol decoder handling both Type-B multi-touch
/// (`ABS_MT_SLOT`, `ABS_MT_TRACKING_ID`, `ABS_MT_POSITION_X/Y`) and single-touch
/// (`ABS_X`, `ABS_Y`, `BTN_TOUCH`) streams.
#[derive(Clone, Debug)]
pub struct EvdevTouchDecoder {
    calibration: TouchCalibration,
    // Type-B multi-touch state (tracking slot 0).
    mt_protocol_seen: bool,
    mt_current_slot: i32,
    mt_active: bool,
    mt_x: i32,
    mt_y: i32,
    mt_just_down: bool,
    mt_just_up: bool,
    mt_dirty: bool,
    // Single-touch fallback state.
    st_active: bool,
    st_x: i32,
    st_y: i32,
    st_just_down: bool,
    st_just_up: bool,
    st_dirty: bool,
}

impl EvdevTouchDecoder {
    pub const fn new(calibration: TouchCalibration) -> Self {
        Self {
            calibration,
            mt_protocol_seen: false,
            mt_current_slot: 0,
            mt_active: false,
            mt_x: calibration.min_x,
            mt_y: calibration.min_y,
            mt_just_down: false,
            mt_just_up: false,
            mt_dirty: false,
            st_active: false,
            st_x: calibration.min_x,
            st_y: calibration.min_y,
            st_just_down: false,
            st_just_up: false,
            st_dirty: false,
        }
    }

    #[inline]
    pub const fn calibration(&self) -> TouchCalibration {
        self.calibration
    }

    pub fn set_calibration(&mut self, calibration: TouchCalibration) {
        self.calibration = calibration;
    }

    pub fn reset(&mut self) {
        self.mt_current_slot = 0;
        self.mt_active = false;
        self.mt_just_down = false;
        self.mt_just_up = false;
        self.mt_dirty = false;
        self.st_active = false;
        self.st_just_down = false;
        self.st_just_up = false;
        self.st_dirty = false;
    }

    /// Feed one raw `evdev` event, pushing any completed logical [`TouchEvent`]s
    /// into `out` upon `EV_SYN / SYN_REPORT` or `SYN_DROPPED`.
    pub fn feed(
        &mut self,
        ev: RawEvdevEvent,
        geom: SurfaceGeometry,
        out: &mut Vec<TouchEvent>,
    ) {
        match ev.event_type {
            EV_ABS => match ev.code {
                ABS_MT_SLOT => {
                    self.mt_protocol_seen = true;
                    self.mt_current_slot = ev.value;
                }
                ABS_MT_TRACKING_ID => {
                    self.mt_protocol_seen = true;
                    if self.mt_current_slot == 0 {
                        if ev.value >= 0 {
                            if !self.mt_active {
                                self.mt_active = true;
                                self.mt_just_down = true;
                            }
                            self.mt_dirty = true;
                        } else {
                            if self.mt_active {
                                self.mt_active = false;
                                self.mt_just_up = true;
                            }
                            self.mt_dirty = true;
                        }
                    }
                }
                ABS_MT_POSITION_X => {
                    self.mt_protocol_seen = true;
                    if self.mt_current_slot == 0 {
                        self.mt_x = ev.value;
                        self.mt_dirty = true;
                    }
                }
                ABS_MT_POSITION_Y => {
                    self.mt_protocol_seen = true;
                    if self.mt_current_slot == 0 {
                        self.mt_y = ev.value;
                        self.mt_dirty = true;
                    }
                }
                ABS_X => {
                    self.st_x = ev.value;
                    self.st_dirty = true;
                }
                ABS_Y => {
                    self.st_y = ev.value;
                    self.st_dirty = true;
                }
                _ => {}
            },
            EV_KEY if ev.code == BTN_TOUCH => {
                if ev.value != 0 {
                    if !self.st_active {
                        self.st_active = true;
                        self.st_just_down = true;
                    }
                    self.st_dirty = true;
                } else {
                    if self.st_active {
                        self.st_active = false;
                        self.st_just_up = true;
                    }
                    self.st_dirty = true;
                }
            }
            EV_SYN => match ev.code {
                SYN_DROPPED => {
                    self.reset();
                    out.push(TouchEvent::Cancel);
                }
                SYN_REPORT => {
                    let time_ms = ev.time_ms;
                    if self.mt_protocol_seen {
                        let (x, y) = self.calibration.map_to_logical(self.mt_x, self.mt_y, geom);
                        if self.mt_just_down && self.mt_just_up {
                            out.push(TouchEvent::Down { x, y, time_ms });
                            out.push(TouchEvent::Up { x, y, time_ms });
                        } else if self.mt_just_down {
                            out.push(TouchEvent::Down { x, y, time_ms });
                        } else if self.mt_just_up {
                            out.push(TouchEvent::Up { x, y, time_ms });
                        } else if self.mt_active && self.mt_dirty {
                            out.push(TouchEvent::Move { x, y, time_ms });
                        }
                        self.mt_just_down = false;
                        self.mt_just_up = false;
                        self.mt_dirty = false;
                    } else {
                        let (x, y) = self.calibration.map_to_logical(self.st_x, self.st_y, geom);
                        if self.st_just_down && self.st_just_up {
                            out.push(TouchEvent::Down { x, y, time_ms });
                            out.push(TouchEvent::Up { x, y, time_ms });
                        } else if self.st_just_down {
                            out.push(TouchEvent::Down { x, y, time_ms });
                        } else if self.st_just_up {
                            out.push(TouchEvent::Up { x, y, time_ms });
                        } else if self.st_active && self.st_dirty {
                            out.push(TouchEvent::Move { x, y, time_ms });
                        }
                        self.st_just_down = false;
                        self.st_just_up = false;
                        self.st_dirty = false;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
}

type SleepCoverHook<App, B> = Box<dyn FnMut(&mut EinkRuntime<App, B>, bool) -> io::Result<bool>>;
type StylusHook<App, B> = Box<dyn FnMut(&mut EinkRuntime<App, B>, StylusEvent) -> io::Result<()>>;

/// Platform-independent event-loop state machine combining [`EinkRuntime`],
/// cross-thread [`AppProxy`] wake pipe, [`TimerQueue`], [`FrontlightControl`],
/// [`PalmRejectionGate`], and supervisor sleep/wake lifecycle handling.
pub struct EventLoopCore<App: EinkApp, B: DisplayBackend>
where
    App::Action: Send + 'static,
{
    runtime: EinkRuntime<App, B>,
    wake_pipe: WakePipe,
    proxy_queue: Arc<Mutex<VecDeque<App::Action>>>,
    timers: TimerQueue<App::Action>,
    frontlight: FrontlightControl,
    palm_rejection: PalmRejectionGate,
    last_stylus_event: Option<StylusEvent>,
    phase: LifecyclePhase,
    initial_refresh_intent: RefreshIntent,
    supervisor_generation: u64,
    sleep_cover_hook: Option<SleepCoverHook<App, B>>,
    stylus_hook: Option<StylusHook<App, B>>,
}

impl<App: EinkApp, B: DisplayBackend> EventLoopCore<App, B>
where
    App::Action: Send + 'static,
{
    pub fn new(runtime: EinkRuntime<App, B>) -> io::Result<Self> {
        let wake_pipe = WakePipe::new()?;
        let caps = LightCapabilities::from_profile(runtime.theme().profile.name());
        Ok(Self {
            runtime,
            wake_pipe,
            proxy_queue: Arc::new(Mutex::new(VecDeque::new())),
            timers: TimerQueue::new(),
            frontlight: FrontlightControl::new(caps),
            palm_rejection: PalmRejectionGate::default(),
            last_stylus_event: None,
            phase: LifecyclePhase::Active,
            initial_refresh_intent: RefreshIntent::Auto,
            supervisor_generation: 0,
            sleep_cover_hook: None,
            stylus_hook: None,
        })
    }

    pub fn with_frontlight(mut self, frontlight: FrontlightControl) -> Self {
        self.frontlight = frontlight;
        self
    }

    pub fn with_palm_rejection(mut self, palm_rejection: PalmRejectionGate) -> Self {
        self.palm_rejection = palm_rejection;
        self
    }

    /// Configure the [`RefreshIntent`] used by [`Self::render_initial_frame`]
    /// (for example `RefreshIntent::FastFirstScreen { fast_text: true }` for
    /// split-waveform concurrent `DU + GL16` first screens).
    pub fn with_initial_refresh_intent(mut self, intent: RefreshIntent) -> Self {
        self.initial_refresh_intent = intent;
        self
    }

    /// Install an optional callback invoked on each active [`StylusEvent`].
    pub fn with_stylus_hook<F>(mut self, hook: F) -> Self
    where
        F: FnMut(&mut EinkRuntime<App, B>, StylusEvent) -> io::Result<()> + 'static,
    {
        self.stylus_hook = Some(Box::new(hook));
        self
    }

    /// Install an optional callback invoked on `SleepReq` when `allow_cover` is set.
    /// Returns `Ok(true)` if a sleep cover was rendered to the framebuffer.
    pub fn with_sleep_cover_hook<F>(mut self, hook: F) -> Self
    where
        F: FnMut(&mut EinkRuntime<App, B>, bool) -> io::Result<bool> + 'static,
    {
        self.sleep_cover_hook = Some(Box::new(hook));
        self
    }

    /// Clone a thread-safe [`AppProxy`] for background workers.
    pub fn proxy(&self) -> AppProxy<App::Action> {
        AppProxy {
            queue: Arc::clone(&self.proxy_queue),
            wake_write: Arc::clone(&self.wake_pipe.write),
        }
    }

    /// File descriptor monitored in `poll(2)` for background worker wakeups.
    #[inline]
    pub fn wake_read_fd(&self) -> RawFd {
        self.wake_pipe.read.as_raw_fd()
    }

    #[inline]
    pub fn runtime(&self) -> &EinkRuntime<App, B> {
        &self.runtime
    }

    #[inline]
    pub fn runtime_mut(&mut self) -> &mut EinkRuntime<App, B> {
        &mut self.runtime
    }

    #[inline]
    pub fn timers(&self) -> &TimerQueue<App::Action> {
        &self.timers
    }

    #[inline]
    pub fn timers_mut(&mut self) -> &mut TimerQueue<App::Action> {
        &mut self.timers
    }

    #[inline]
    pub fn frontlight(&self) -> &FrontlightControl {
        &self.frontlight
    }

    #[inline]
    pub fn frontlight_mut(&mut self) -> &mut FrontlightControl {
        &mut self.frontlight
    }

    #[inline]
    pub const fn palm_rejection(&self) -> &PalmRejectionGate {
        &self.palm_rejection
    }

    #[inline]
    pub fn palm_rejection_mut(&mut self) -> &mut PalmRejectionGate {
        &mut self.palm_rejection
    }

    #[inline]
    pub const fn last_stylus_event(&self) -> Option<StylusEvent> {
        self.last_stylus_event
    }

    #[inline]
    pub const fn phase(&self) -> LifecyclePhase {
        self.phase
    }

    #[inline]
    pub const fn supervisor_generation(&self) -> u64 {
        self.supervisor_generation
    }

    pub fn set_supervisor_generation(&mut self, generation: u64) {
        self.supervisor_generation = generation;
    }

    #[inline]
    pub fn should_quit(&self) -> bool {
        self.phase == LifecyclePhase::Exiting || self.runtime.should_quit()
    }

    pub fn request_quit(&mut self) {
        self.phase = LifecyclePhase::Exiting;
        self.runtime.request_quit();
    }

    /// Earliest pending timer timeout (`None` allows `poll(2)` to sleep indefinitely).
    pub fn next_timeout(&self) -> Option<Duration> {
        self.timers.next_timeout()
    }

    pub fn next_timeout_at(&self, now: Instant) -> Option<Duration> {
        self.timers.next_timeout_at(now)
    }

    /// Render the first screen using the configured initial refresh intent
    /// (defaults to `RefreshIntent::Auto`, which flashes cleanly on frame 0).
    pub fn render_initial_frame(&mut self) -> io::Result<DamagePlan> {
        self.runtime.render_frame(self.initial_refresh_intent)
    }

    /// Feed a logical [`TouchEvent`] into the runtime when [`LifecyclePhase::Active`].
    /// Touch input is silenced automatically while [`LifecyclePhase::Sleeping`]
    /// or while [`PalmRejectionGate`] is suppressing capacitive palm contact.
    pub fn handle_touch(&mut self, event: TouchEvent) -> io::Result<Option<DamagePlan>> {
        if self.phase != LifecyclePhase::Active {
            return Ok(None);
        }
        match event {
            TouchEvent::Down { time_ms, .. }
            | TouchEvent::Move { time_ms, .. }
            | TouchEvent::Up { time_ms, .. } => {
                if !self.palm_rejection.allow_touch(time_ms) {
                    self.runtime.cancel_touch();
                    return Ok(None);
                }
            }
            TouchEvent::Cancel => {}
        }
        let plan = self.runtime.handle_touch(event)?;
        if self.runtime.should_quit() {
            self.phase = LifecyclePhase::Exiting;
        }
        Ok(plan)
    }

    /// Process a Wacom EMR [`StylusEvent`]: updates [`PalmRejectionGate`],
    /// aborts any in-flight capacitive touch gesture while the stylus is active,
    /// and forwards the event to the optional stylus hook when [`LifecyclePhase::Active`].
    pub fn handle_stylus(&mut self, event: StylusEvent) -> io::Result<()> {
        self.palm_rejection.on_stylus_event(&event);
        self.last_stylus_event = Some(event);
        if self.phase != LifecyclePhase::Active {
            return Ok(());
        }
        if self.palm_rejection.is_touch_suppressed(event.time_ms()) {
            self.runtime.cancel_touch();
        }
        if let Some(mut hook) = self.stylus_hook.take() {
            let res = hook(&mut self.runtime, event);
            self.stylus_hook = Some(hook);
            res?;
            if self.runtime.should_quit() {
                self.phase = LifecyclePhase::Exiting;
            }
        }
        Ok(())
    }

    /// Drain the self-pipe and dispatch all queued [`AppProxy`] actions.
    pub fn drain_proxy_actions(&mut self) -> io::Result<Vec<DamagePlan>> {
        self.wake_pipe.drain();
        let actions: Vec<App::Action> = {
            let mut guard = self
                .proxy_queue
                .lock()
                .map_err(|_| io::Error::other("AppProxy queue mutex poisoned"))?;
            guard.drain(..).collect()
        };
        let mut plans = Vec::with_capacity(actions.len());
        for action in actions {
            if self.phase == LifecyclePhase::Exiting {
                break;
            }
            let plan = self.runtime.dispatch(action)?;
            if !plan.is_empty() {
                plans.push(plan);
            }
            if self.runtime.should_quit() {
                self.phase = LifecyclePhase::Exiting;
                break;
            }
        }
        Ok(plans)
    }

    /// Fire all timers due at or before `now`.
    pub fn poll_timers(&mut self, now: Instant) -> io::Result<Vec<DamagePlan>> {
        let due = self.timers.drain_due(now);
        let mut plans = Vec::with_capacity(due.len());
        for action in due {
            if self.phase != LifecyclePhase::Active {
                break;
            }
            let plan = self.runtime.dispatch(action)?;
            if !plan.is_empty() {
                plans.push(plan);
            }
            if self.runtime.should_quit() {
                self.phase = LifecyclePhase::Exiting;
                break;
            }
        }
        Ok(plans)
    }

    /// Process a decoded supervisor IPC frame and return any protocol reply
    /// (`SleepAck`, `WakeAck`) that should be transmitted back to the supervisor.
    pub fn handle_supervisor_message(&mut self, msg: &IpcMessage) -> io::Result<Option<IpcMessage>> {
        if msg.generation != 0 {
            self.supervisor_generation = msg.generation;
        }
        match msg.msg_type {
            IpcMsgType::HelloSnapshot => {
                if msg.has_snapshot() {
                    self.apply_snapshot_geometry(msg);
                }
                Ok(None)
            }
            IpcMsgType::SleepReq => {
                self.phase = LifecyclePhase::Sleeping;
                self.palm_rejection.reset();
                self.runtime.cancel_touch();
                self.runtime.backend_mut().wait_for_complete()?;
                let cover_presented = if msg.allow_cover()
                    && let Some(mut hook) = self.sleep_cover_hook.take()
                {
                    let res = hook(&mut self.runtime, true);
                    self.sleep_cover_hook = Some(hook);
                    let presented = res?;
                    if presented {
                        self.runtime.backend_mut().wait_for_complete()?;
                    }
                    presented
                } else {
                    false
                };
                Ok(Some(IpcMessage::sleep_ack(
                    msg.generation,
                    msg.cycle,
                    cover_presented,
                    true,
                )))
            }
            IpcMsgType::WakeReq => {
                if msg.has_snapshot() {
                    self.apply_snapshot_geometry(msg);
                }
                self.phase = LifecyclePhase::Active;
                self.palm_rejection.reset();
                self.runtime.cancel_touch();
                let _ = self.runtime.force_full_repaint()?;
                Ok(Some(IpcMessage::wake_ack(msg.generation, msg.cycle, true)))
            }
            IpcMsgType::DisplayReady
            | IpcMsgType::LifecycleReady
            | IpcMsgType::SleepAck
            | IpcMsgType::WakeAck
            | IpcMsgType::OrdinaryExit => Ok(None),
        }
    }

    /// Dispatch a unified [`HardwareEvent`], returning an optional supervisor reply.
    pub fn handle_hardware_event(
        &mut self,
        event: HardwareEvent,
        now: Instant,
    ) -> io::Result<Option<IpcMessage>> {
        match event {
            HardwareEvent::Touch(te) => {
                let _ = self.handle_touch(te)?;
                Ok(None)
            }
            HardwareEvent::Stylus(se) => {
                self.handle_stylus(se)?;
                Ok(None)
            }
            HardwareEvent::WakePipeSignaled => {
                let _ = self.drain_proxy_actions()?;
                Ok(None)
            }
            HardwareEvent::TimerTick => {
                let _ = self.poll_timers(now)?;
                Ok(None)
            }
            HardwareEvent::Supervisor(msg) => self.handle_supervisor_message(&msg),
            HardwareEvent::SupervisorPeerClosed => {
                self.request_quit();
                Ok(None)
            }
        }
    }

    /// Build the canonical `OrdinaryExit` IPC notification for clean shutdown.
    pub fn build_ordinary_exit(&self) -> IpcMessage {
        IpcMessage::ordinary_exit(self.supervisor_generation, std::process::id())
    }

    fn apply_snapshot_geometry(&mut self, msg: &IpcMessage) {
        let rotation = Rotation::from_fb_rotate(u32::from(msg.fb_rotate()));
        let landscape = matches!(rotation, Rotation::Deg90 | Rotation::Deg270);
        let backend = self.runtime.backend_mut();
        backend.set_rotation(rotation);
        match msg.epdc() {
            SnapshotEpdc::Y8 => backend.set_inverted_gray8(false),
            SnapshotEpdc::Y8Inv => backend.set_inverted_gray8(true),
            SnapshotEpdc::None | SnapshotEpdc::Framebuffer => {}
        }
        let cur_theme = *self.runtime.theme();
        if cur_theme.landscape != landscape {
            self.runtime.set_theme(ThemeMetrics::for_profile_oriented(
                cur_theme.profile,
                landscape,
                cur_theme.dark_surface,
            ));
        } else {
            self.runtime.reset_differ();
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_runner {
    use std::fs::{File, OpenOptions};
    use std::mem::{MaybeUninit, size_of};
    use std::os::fd::{AsRawFd, RawFd};
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use kindle_hw::input_discovery::{EventSnapshot, MetadataKind};
    use kindle_hw::profile::DeviceProfile;
    use kindle_hw::refresh_policy::RefreshPolicyConfig;
    use kindle_hw::supervisor_sock::{IpcMessage, RecvOutcome, SupervisorSockEndpoint};
    use kindle_hw::wake_pipe::TouchPreemptGuard;

    use super::*;
    use crate::font::FontRegistry;
    use crate::runtime::KindleFbBackend;
    use crate::stylus::{
        ABS_DISTANCE, ABS_PRESSURE, ABS_TILT_X, ABS_TILT_Y, EvdevStylusDecoder, StylusCalibration,
        StylusEvent,
    };

    /// Linux `struct input_absinfo` returned by `EVIOCGABS(abs)`.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct InputAbsInfo {
        value: i32,
        minimum: i32,
        maximum: i32,
        fuzz: i32,
        flat: i32,
        resolution: i32,
    }

    #[inline]
    const fn eviocgabs(abs: u16) -> libc::c_ulong {
        // `_IOR('E', 0x40 + abs, struct input_absinfo)` (24 bytes on ARMv7 & x86_64).
        (0x8018_4540u32 + abs as u32) as libc::c_ulong
    }

    /// Convert a raw Linux `libc::input_event` into [`RawEvdevEvent`].
    #[inline]
    pub fn libc_event_to_raw(ev: &libc::input_event) -> RawEvdevEvent {
        let sec = (ev.time.tv_sec as i64).max(0) as u64;
        let usec = (ev.time.tv_usec as i64).max(0) as u64;
        RawEvdevEvent {
            time_ms: sec.saturating_mul(1000).saturating_add(usec / 1000),
            event_type: ev.type_,
            code: ev.code,
            value: ev.value,
        }
    }

    /// Batched Linux `evdev` touch reader reading up to [`EVDEV_READ_BATCH`] (32)
    /// `input_event` records per `read(2)` syscall.
    pub struct EvdevTouchReader {
        file: File,
        device_path: PathBuf,
        decoder: EvdevTouchDecoder,
    }

    impl EvdevTouchReader {
        /// Discover the active Kindle touchscreen via `kindle_hw::input_discovery`
        /// without opening unrelated `/dev/input/event*` nodes.
        pub fn discover(fallback_fb_w: u32, fallback_fb_h: u32) -> io::Result<Option<Self>> {
            let Some(snapshot) = EventSnapshot::capture(MetadataKind::AbsoluteAxes, 31) else {
                return Ok(None);
            };
            let mt_mask: u64 = (1u64 << ABS_MT_POSITION_X) | (1u64 << ABS_MT_POSITION_Y);
            let st_mask: u64 = (1u64 << ABS_X) | (1u64 << ABS_Y);

            // Prefer multi-touch candidates first, then single-touch fallback.
            for required_mask in [mt_mask, st_mask] {
                for candidate in snapshot.entries() {
                    let Some(axes) = candidate.axes() else {
                        continue;
                    };
                    if (axes & required_mask) != required_mask {
                        continue;
                    }
                    if let Some(file) = candidate.open_checked()? {
                        let cal = probe_calibration(file.as_raw_fd(), fallback_fb_w, fallback_fb_h);
                        return Ok(Some(Self {
                            file,
                            device_path: candidate.path().to_path_buf(),
                            decoder: EvdevTouchDecoder::new(cal),
                        }));
                    }
                }
            }
            Ok(None)
        }

        /// Open an explicit `/dev/input/eventN` path (override for tests or custom hardware).
        pub fn open_path(
            path: impl AsRef<Path>,
            fallback_fb_w: u32,
            fallback_fb_h: u32,
        ) -> io::Result<Self> {
            let path = path.as_ref();
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOFOLLOW)
                .open(path)?;
            let cal = probe_calibration(file.as_raw_fd(), fallback_fb_w, fallback_fb_h);
            Ok(Self {
                file,
                device_path: path.to_path_buf(),
                decoder: EvdevTouchDecoder::new(cal),
            })
        }

        #[inline]
        pub fn device_path(&self) -> &Path {
            &self.device_path
        }

        #[inline]
        pub const fn calibration(&self) -> TouchCalibration {
            self.decoder.calibration()
        }

        pub fn reset(&mut self) {
            self.decoder.reset();
        }

        /// Decode a slice of raw `libc::input_event` structs into logical [`TouchEvent`]s.
        pub fn decode_libc_events(
            decoder: &mut EvdevTouchDecoder,
            events: &[libc::input_event],
            geom: SurfaceGeometry,
            out: &mut Vec<TouchEvent>,
        ) {
            for ev in events {
                decoder.feed(libc_event_to_raw(ev), geom, out);
            }
        }

        /// Non-blockingly read up to 32 `libc::input_event` structs in one `read(2)`
        /// syscall and decode them into logical [`TouchEvent`]s.
        pub fn read_batch(
            &mut self,
            geom: SurfaceGeometry,
            out: &mut Vec<TouchEvent>,
        ) -> io::Result<usize> {
            let mut raw_buf = [MaybeUninit::<libc::input_event>::uninit(); EVDEV_READ_BATCH];
            let byte_cap = EVDEV_READ_BATCH * size_of::<libc::input_event>();
            let fd = self.file.as_raw_fd();
            let n = loop {
                // SAFETY: `raw_buf` provides `byte_cap` writable bytes aligned for `input_event`.
                let rc = unsafe { libc::read(fd, raw_buf.as_mut_ptr().cast(), byte_cap) };
                if rc < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    if err.kind() == io::ErrorKind::WouldBlock {
                        return Ok(0);
                    }
                    return Err(err);
                }
                break rc as usize;
            };
            let count = n / size_of::<libc::input_event>();
            for slot in &raw_buf[..count] {
                // SAFETY: Kernel initialized the first `count` complete `input_event` structs.
                let ev = unsafe { slot.assume_init() };
                self.decoder.feed(libc_event_to_raw(&ev), geom, out);
            }
            Ok(count)
        }
    }

    impl AsRawFd for EvdevTouchReader {
        fn as_raw_fd(&self) -> RawFd {
            self.file.as_raw_fd()
        }
    }

    fn probe_calibration(fd: RawFd, fallback_fb_w: u32, fallback_fb_h: u32) -> TouchCalibration {
        let x_info = ioctl_absinfo(fd, ABS_MT_POSITION_X).or_else(|| ioctl_absinfo(fd, ABS_X));
        let y_info = ioctl_absinfo(fd, ABS_MT_POSITION_Y).or_else(|| ioctl_absinfo(fd, ABS_Y));
        match (x_info, y_info) {
            (Some(x), Some(y)) if x.maximum > x.minimum && y.maximum > y.minimum => {
                TouchCalibration::new(x.minimum, x.maximum, y.minimum, y.maximum)
            }
            _ => TouchCalibration::for_framebuffer(fallback_fb_w, fallback_fb_h),
        }
    }

    fn ioctl_absinfo(fd: RawFd, axis: u16) -> Option<InputAbsInfo> {
        let mut info = InputAbsInfo::default();
        // SAFETY: `info` matches Linux `struct input_absinfo` expected by `EVIOCGABS`.
        let rc = unsafe { libc::ioctl(fd, eviocgabs(axis) as _, &mut info as *mut InputAbsInfo) };
        (rc >= 0).then_some(info)
    }

    fn probe_stylus_calibration(
        fd: RawFd,
        fallback_fb_w: u32,
        fallback_fb_h: u32,
    ) -> StylusCalibration {
        let mut cal = StylusCalibration::for_framebuffer(fallback_fb_w, fallback_fb_h);
        if let (Some(x), Some(y)) = (ioctl_absinfo(fd, ABS_X), ioctl_absinfo(fd, ABS_Y))
            && x.maximum > x.minimum
            && y.maximum > y.minimum
        {
            cal.min_x = x.minimum;
            cal.max_x = x.maximum;
            cal.min_y = y.minimum;
            cal.max_y = y.maximum;
        }
        if let Some(p) = ioctl_absinfo(fd, ABS_PRESSURE)
            && p.maximum > p.minimum
        {
            cal.min_pressure = p.minimum;
            cal.max_pressure = p.maximum;
        }
        if let Some(d) = ioctl_absinfo(fd, ABS_DISTANCE)
            && d.maximum > d.minimum
        {
            cal.min_distance = d.minimum;
            cal.max_distance = d.maximum;
        }
        if let Some(tx) = ioctl_absinfo(fd, ABS_TILT_X)
            && tx.maximum > tx.minimum
        {
            cal.min_tilt_x = tx.minimum;
            cal.max_tilt_x = tx.maximum;
        }
        if let Some(ty) = ioctl_absinfo(fd, ABS_TILT_Y)
            && ty.maximum > ty.minimum
        {
            cal.min_tilt_y = ty.minimum;
            cal.max_tilt_y = ty.maximum;
        }
        cal
    }

    /// Batched Linux `evdev` Wacom EMR stylus reader for Kindle Scribe.
    ///
    /// Discovers candidates purely via sysfs `capabilities/key` (`BTN_TOOL_PEN`),
    /// guaranteeing zero `/dev/input/event*` `open()` calls on non-stylus models
    /// such as Kindle Paperwhite 6 (KPW6).
    pub struct EvdevStylusReader {
        file: File,
        device_path: PathBuf,
        decoder: EvdevStylusDecoder,
    }

    impl EvdevStylusReader {
        /// Discover the Kindle Scribe EMR stylus via `MetadataKind::KeyCaps`
        /// (`event0..=16`). Returns `Ok(None)` with zero `open()` calls on devices
        /// without `BTN_TOOL_PEN` (e.g. KPW6).
        pub fn discover(fallback_fb_w: u32, fallback_fb_h: u32) -> io::Result<Option<Self>> {
            let Some(snapshot) = EventSnapshot::capture(MetadataKind::KeyCaps, 16) else {
                return Ok(None);
            };
            for candidate in snapshot.entries() {
                if !candidate.is_emr_stylus() {
                    continue;
                }
                if let Some(file) = candidate.open_checked()? {
                    let cal =
                        probe_stylus_calibration(file.as_raw_fd(), fallback_fb_w, fallback_fb_h);
                    return Ok(Some(Self {
                        file,
                        device_path: candidate.path().to_path_buf(),
                        decoder: EvdevStylusDecoder::new(cal),
                    }));
                }
            }
            Ok(None)
        }

        /// Open an explicit `/dev/input/eventN` path for EMR stylus input.
        pub fn open_path(
            path: impl AsRef<Path>,
            fallback_fb_w: u32,
            fallback_fb_h: u32,
        ) -> io::Result<Self> {
            let path = path.as_ref();
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOFOLLOW)
                .open(path)?;
            let cal = probe_stylus_calibration(file.as_raw_fd(), fallback_fb_w, fallback_fb_h);
            Ok(Self {
                file,
                device_path: path.to_path_buf(),
                decoder: EvdevStylusDecoder::new(cal),
            })
        }

        #[inline]
        pub fn device_path(&self) -> &Path {
            &self.device_path
        }

        #[inline]
        pub const fn calibration(&self) -> StylusCalibration {
            self.decoder.calibration()
        }

        pub fn set_calibration(&mut self, cal: StylusCalibration) {
            self.decoder.set_calibration(cal);
        }

        pub fn reset(&mut self) {
            self.decoder.reset();
        }

        /// Decode a slice of raw `libc::input_event` structs into [`StylusEvent`]s.
        pub fn decode_libc_events(
            decoder: &mut EvdevStylusDecoder,
            events: &[libc::input_event],
            geom: SurfaceGeometry,
            out: &mut Vec<StylusEvent>,
        ) {
            for ev in events {
                decoder.feed(libc_event_to_raw(ev), geom, out);
            }
        }

        /// Non-blockingly read up to [`EVDEV_READ_BATCH`] `libc::input_event`
        /// records in one `read(2)` syscall and decode them into [`StylusEvent`]s.
        pub fn read_batch(
            &mut self,
            geom: SurfaceGeometry,
            out: &mut Vec<StylusEvent>,
        ) -> io::Result<usize> {
            let mut raw_buf = [MaybeUninit::<libc::input_event>::uninit(); EVDEV_READ_BATCH];
            let byte_cap = EVDEV_READ_BATCH * size_of::<libc::input_event>();
            let fd = self.file.as_raw_fd();
            let n = loop {
                // SAFETY: `raw_buf` provides `byte_cap` writable bytes aligned for `input_event`.
                let rc = unsafe { libc::read(fd, raw_buf.as_mut_ptr().cast(), byte_cap) };
                if rc < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    if err.kind() == io::ErrorKind::WouldBlock {
                        return Ok(0);
                    }
                    return Err(err);
                }
                break rc as usize;
            };
            let count = n / size_of::<libc::input_event>();
            for slot in &raw_buf[..count] {
                // SAFETY: Kernel initialized the first `count` complete `input_event` structs.
                let ev = unsafe { slot.assume_init() };
                self.decoder.feed(libc_event_to_raw(&ev), geom, out);
            }
            Ok(count)
        }
    }

    impl AsRawFd for EvdevStylusReader {
        fn as_raw_fd(&self) -> RawFd {
            self.file.as_raw_fd()
        }
    }

    /// Configuration for launching a real-device Kindle application via [`run_kindle_app`].
    #[derive(Clone, Debug)]
    pub struct KindleRunConfig {
        pub scale_factor: u32,
        pub dark_surface: bool,
        pub touch_device_override: Option<PathBuf>,
        pub stylus_device_override: Option<PathBuf>,
        pub refresh_policy: RefreshPolicyConfig,
    }

    impl Default for KindleRunConfig {
        fn default() -> Self {
            Self {
                scale_factor: 2,
                dark_surface: false,
                touch_device_override: None,
                stylus_device_override: None,
                refresh_policy: RefreshPolicyConfig::default(),
            }
        }
    }

    /// Drive an initialized [`EventLoopCore`] on native Kindle hardware using
    /// a single `poll(2)` loop over `WakePipe`, `evdev` touch, optional EMR
    /// stylus (auto-discovered via sysfs `capabilities/key` with zero opens on
    /// KPW6), and optional supervisor `SOCK_SEQPACKET` IPC.
    pub fn run_kindle_event_loop<App>(
        core: &mut EventLoopCore<App, KindleFbBackend>,
        touch: Option<&mut EvdevTouchReader>,
        supervisor: Option<&SupervisorSockEndpoint>,
    ) -> io::Result<()>
    where
        App: EinkApp,
        App::Action: Send + 'static,
    {
        let obs = core.runtime().backend().observation();
        let mut stylus = EvdevStylusReader::discover(obs.xres, obs.yres)?;
        run_kindle_event_loop_with_stylus(core, touch, stylus.as_mut(), supervisor)
    }

    /// Variant of [`run_kindle_event_loop`] accepting an explicitly supplied
    /// [`EvdevStylusReader`] alongside touch, wake pipe, and supervisor IPC.
    pub fn run_kindle_event_loop_with_stylus<App>(
        core: &mut EventLoopCore<App, KindleFbBackend>,
        mut touch: Option<&mut EvdevTouchReader>,
        mut stylus: Option<&mut EvdevStylusReader>,
        supervisor: Option<&SupervisorSockEndpoint>,
    ) -> io::Result<()>
    where
        App: EinkApp,
        App::Action: Send + 'static,
    {
        let preempt = TouchPreemptGuard::new();
        preempt.set_active_fd(touch.as_deref().map(AsRawFd::as_raw_fd));

        if let Some(sup) = supervisor {
            // Drain any initial `HelloSnapshot` before announcing lifecycle readiness.
            if let RecvOutcome::Message(msg) = sup.recv_timeout(Some(Duration::ZERO))?
                && let Some(reply) = core.handle_supervisor_message(&msg)?
            {
                sup.send(&reply)?;
            }
            sup.send(&IpcMessage::lifecycle_ready(
                core.supervisor_generation(),
                true,
            ))?;
        }

        let _ = core.render_initial_frame()?;

        if let Some(sup) = supervisor {
            sup.send(&IpcMessage::display_ready(core.supervisor_generation()))?;
        }

        let mut touch_events: Vec<TouchEvent> = Vec::with_capacity(EVDEV_READ_BATCH);
        let mut stylus_events: Vec<StylusEvent> = Vec::with_capacity(EVDEV_READ_BATCH);

        while !core.should_quit() {
            let mut pfds = [libc::pollfd {
                fd: -1,
                events: 0,
                revents: 0,
            }; 4];
            let mut nfds: usize = 0;

            let wake_slot = nfds;
            pfds[nfds] = libc::pollfd {
                fd: core.wake_read_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            nfds += 1;

            let stylus_slot = if core.phase() == LifecyclePhase::Active
                && let Some(reader) = stylus.as_deref()
            {
                let slot = nfds;
                pfds[nfds] = libc::pollfd {
                    fd: reader.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                nfds += 1;
                Some(slot)
            } else {
                None
            };

            let touch_slot = if core.phase() == LifecyclePhase::Active
                && let Some(reader) = touch.as_deref()
            {
                let slot = nfds;
                pfds[nfds] = libc::pollfd {
                    fd: reader.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                nfds += 1;
                Some(slot)
            } else {
                None
            };

            let sup_slot = if let Some(sup) = supervisor {
                let slot = nfds;
                pfds[nfds] = libc::pollfd {
                    fd: sup.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                nfds += 1;
                Some(slot)
            } else {
                None
            };

            let timeout_ms: libc::c_int = match core.next_timeout() {
                None => -1,
                Some(dur) => dur.as_millis().min(libc::c_int::MAX as u128) as libc::c_int,
            };

            // SAFETY: `pfds[..nfds]` contains valid open file descriptors.
            let rc = unsafe { libc::poll(pfds.as_mut_ptr(), nfds as libc::nfds_t, timeout_ms) };
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }

            if let (Some(sup), Some(slot)) = (supervisor, sup_slot)
                && pfds[slot].revents != 0
            {
                loop {
                    match sup.recv_timeout(Some(Duration::ZERO))? {
                        RecvOutcome::Message(msg) => {
                            if let Some(reply) = core.handle_supervisor_message(&msg)? {
                                sup.send(&reply)?;
                            }
                        }
                        RecvOutcome::PeerClosed => {
                            core.request_quit();
                            break;
                        }
                        RecvOutcome::Timeout => break,
                    }
                }
            }

            if (pfds[wake_slot].revents & libc::POLLIN) != 0 {
                let _ = core.drain_proxy_actions()?;
            }

            // Drain EMR stylus BEFORE capacitive touch so palm rejection updates
            // immediately when pen hover and palm contact arrive in the same wakeup.
            if let (Some(reader), Some(slot)) = (stylus.as_deref_mut(), stylus_slot)
                && (pfds[slot].revents & libc::POLLIN) != 0
            {
                stylus_events.clear();
                let geom = core.runtime().backend().geometry();
                let _ = reader.read_batch(geom, &mut stylus_events)?;
                for ev in stylus_events.drain(..) {
                    core.handle_stylus(ev)?;
                    if core.should_quit() {
                        break;
                    }
                }
            }

            if let (Some(reader), Some(slot)) = (touch.as_deref_mut(), touch_slot)
                && (pfds[slot].revents & libc::POLLIN) != 0
            {
                touch_events.clear();
                let geom = core.runtime().backend().geometry();
                let _ = reader.read_batch(geom, &mut touch_events)?;
                for ev in touch_events.drain(..) {
                    let _ = core.handle_touch(ev)?;
                    if core.should_quit() {
                        break;
                    }
                }
            }

            if !core.should_quit() {
                let _ = core.poll_timers(Instant::now())?;
            }
        }

        preempt.set_active_fd(None);
        if let Some(sup) = supervisor {
            let _ = sup.send(&core.build_ordinary_exit());
        }
        Ok(())
    }

    /// Convenience entrypoint opening `/dev/fb0`, discovering the touch and optional
    /// EMR stylus devices, attaching to `KINDLE_SUP_IPC_FD` if launched under
    /// `kindle_supervisor`, handing an [`AppProxy`] to `on_start`, and running
    /// the native event loop.
    pub fn run_kindle_app<App>(
        app: App,
        config: KindleRunConfig,
        fonts: FontRegistry,
        on_start: impl FnOnce(AppProxy<App::Action>),
    ) -> io::Result<()>
    where
        App: EinkApp,
        App::Action: Send + 'static,
    {
        let backend = KindleFbBackend::open(config.scale_factor)?;
        let obs = backend.observation();
        let profile = if obs.xres.max(obs.yres) >= 2000 {
            DeviceProfile::Scribe
        } else {
            DeviceProfile::Paperwhite6
        };
        let landscape = matches!(
            Rotation::from_fb_rotate(obs.rotation),
            Rotation::Deg90 | Rotation::Deg270
        );
        let theme = ThemeMetrics::for_profile_oriented(profile, landscape, config.dark_surface);
        let runtime = EinkRuntime::new(app, backend, theme)
            .with_fonts(fonts)
            .with_refresh_policy(config.refresh_policy);

        let mut core = EventLoopCore::new(runtime)?;
        on_start(core.proxy());

        let mut touch = match config.touch_device_override {
            Some(path) => Some(EvdevTouchReader::open_path(path, obs.xres, obs.yres)?),
            None => EvdevTouchReader::discover(obs.xres, obs.yres)?,
        };
        let mut stylus = match config.stylus_device_override {
            Some(path) => Some(EvdevStylusReader::open_path(path, obs.xres, obs.yres)?),
            None => EvdevStylusReader::discover(obs.xres, obs.yres)?,
        };
        let supervisor = SupervisorSockEndpoint::from_env()?;

        run_kindle_event_loop_with_stylus(
            &mut core,
            touch.as_mut(),
            stylus.as_mut(),
            supervisor.as_ref(),
        )
    }
}

#[cfg(target_os = "linux")]
pub use linux_runner::{
    EvdevStylusReader, EvdevTouchReader, KindleRunConfig, libc_event_to_raw, run_kindle_app,
    run_kindle_event_loop, run_kindle_event_loop_with_stylus,
};

#[cfg(test)]
mod tests {
    use std::thread;

    use kindle_hw::orientation::NativePortraitOrientation;
    use kindle_hw::profile::DeviceProfile;
    use kindle_hw::refresh::{RefreshWaveform, SwipeDirection};
    use kindle_hw::refresh_policy::{RefreshPolicyConfig, RefreshPreset};
    use kindle_hw::supervisor_protocol::{LaunchMode, SnapshotEpdc, SnapshotPortrait};
    use kindle_hw::supervisor_sock::{RecvOutcome, SupervisorSockEndpoint};

    use super::*;
    use crate::arena::Ui;
    use crate::headless::HeadlessBackend;
    use crate::runtime::{AppContext, EinkApp, EinkRuntime};
    use crate::types::{BoxStyle, Gray, LayoutStyle, TextStyle};

    #[derive(Clone, Debug, Eq, PartialEq)]
    enum TestAction {
        SetText(String),
        PageTurn,
        Quit,
    }

    struct LoopTestApp {
        label: String,
        turns: usize,
        touch_count: usize,
    }

    impl EinkApp for LoopTestApp {
        type Action = TestAction;

        fn update(&mut self, action: TestAction, ctx: &mut AppContext<TestAction>) {
            match action {
                TestAction::SetText(s) => {
                    self.label = s;
                    ctx.request_refresh(RefreshIntent::UiNormal);
                }
                TestAction::PageTurn => {
                    self.turns += 1;
                    self.label = format!("Page {}", self.turns);
                    ctx.request_refresh(RefreshIntent::PageTurn {
                        swipe: Some(SwipeDirection::Left),
                    });
                }
                TestAction::Quit => {
                    ctx.quit();
                }
            }
        }

        fn view(&self, ui: &mut Ui<'_, TestAction>) {
            let t = *ui.theme();
            ui.panel(LayoutStyle::fill(), BoxStyle::solid(Gray::WHITE), |ui| {
                ui.text(&self.label, TextStyle::new(t.title_size, t.palette.ink));
            });
        }

        fn on_gesture(&mut self, _gesture: crate::input::Gesture, ctx: &mut AppContext<TestAction>) {
            self.touch_count += 1;
            self.label = format!("Touch {}", self.touch_count);
            ctx.request_refresh(RefreshIntent::UiNormal);
        }
    }

    fn make_core(policy: RefreshPolicyConfig) -> EventLoopCore<LoopTestApp, HeadlessBackend> {
        let backend = HeadlessBackend::new_ksc();
        let theme = ThemeMetrics::for_profile(DeviceProfile::Scribe, false);
        let app = LoopTestApp {
            label: "Init".to_owned(),
            turns: 0,
            touch_count: 0,
        };
        let rt = EinkRuntime::new(app, backend, theme).with_refresh_policy(policy);
        EventLoopCore::new(rt).unwrap()
    }

    #[test]
    fn app_proxy_wakes_poll_from_background_thread_and_dispatches_actions() {
        let mut core = make_core(RefreshPolicyConfig::default());
        core.render_initial_frame().unwrap();

        let proxy = core.proxy();
        let wake_fd = core.wake_read_fd();

        let worker = thread::spawn(move || {
            thread::sleep(Duration::from_millis(15));
            proxy.send(TestAction::SetText("FromWorker".to_owned()));
        });

        let mut pfd = libc::pollfd {
            fd: wake_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: Valid single-element pollfd referencing open wake pipe read fd.
        let rc = unsafe { libc::poll(&mut pfd, 1, 2000) };
        worker.join().unwrap();

        assert!(rc > 0, "expected poll to wake on proxy.send");
        assert_ne!(pfd.revents & libc::POLLIN, 0);

        let plans = core.drain_proxy_actions().unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(core.runtime().app().label, "FromWorker");

        // Pipe must now be completely drained so poll(0) returns 0.
        pfd.revents = 0;
        let rc_after = unsafe { libc::poll(&mut pfd, 1, 0) };
        assert_eq!(rc_after, 0);
    }

    #[test]
    fn timer_queue_deduplicates_cancels_sleeps_when_empty_and_drains_in_order() {
        let base = Instant::now();
        let mut q: TimerQueue<&'static str> = TimerQueue::new();
        assert!(q.is_empty());
        assert_eq!(q.next_timeout_at(base), None);

        q.schedule_after_at(1, base, Duration::from_millis(200), "toast");
        q.schedule_after_at(2, base, Duration::from_millis(50), "long_press");
        // Rescheduling id=1 replaces the earlier deadline.
        q.schedule_after_at(1, base, Duration::from_millis(300), "toast_reset");
        q.schedule_after_at(3, base, Duration::from_millis(100), "cancel_me");
        assert!(q.cancel(3));
        assert!(!q.cancel(99));
        assert_eq!(q.len(), 2);
        assert_eq!(q.next_timeout_at(base), Some(Duration::from_millis(50)));

        assert!(q.drain_due(base + Duration::from_millis(49)).is_empty());
        assert_eq!(q.drain_due(base + Duration::from_millis(50)), vec!["long_press"]);
        assert_eq!(
            q.next_timeout_at(base + Duration::from_millis(50)),
            Some(Duration::from_millis(250))
        );
        assert_eq!(q.drain_due(base + Duration::from_millis(400)), vec!["toast_reset"]);
        assert_eq!(q.next_timeout_at(base + Duration::from_millis(400)), None);
    }

    #[test]
    fn refresh_policy_upgrades_page_turn_to_clean_flash_when_budget_expires() {
        let policy = RefreshPolicyConfig {
            reader_full_every: 4,
            preset: RefreshPreset::Normal,
            ..RefreshPolicyConfig::default()
        };
        let mut core = make_core(policy);
        let init = core.render_initial_frame().unwrap();
        assert!(init.flashing);
        assert_eq!(init.waveform, RefreshWaveform::Gc16);

        // Turns 1..=3 stay non-flashing; turn 4 upgrades to CleanFlash (GC16 flashing)!
        for turn in 1..=4 {
            let plan = core.runtime_mut().dispatch(TestAction::PageTurn).unwrap();
            if turn < 4 {
                assert!(!plan.flashing, "turn {turn} should be non-flashing");
            } else {
                assert!(plan.flashing, "turn 4 should auto-upgrade to CleanFlash");
                assert_eq!(plan.waveform, RefreshWaveform::Gc16);
            }
        }

        // HighQuality flashes on every turn.
        core.runtime_mut()
            .refresh_scheduler_mut()
            .set_preset(RefreshPreset::HighQuality);
        let hq = core.runtime_mut().dispatch(TestAction::PageTurn).unwrap();
        assert!(hq.flashing);
        assert_eq!(hq.waveform, RefreshWaveform::Gc16);

        // Fast preset never auto-flashes.
        core.runtime_mut()
            .refresh_scheduler_mut()
            .set_preset(RefreshPreset::Fast);
        for _ in 0..6 {
            let fast = core.runtime_mut().dispatch(TestAction::PageTurn).unwrap();
            assert!(!fast.flashing);
            assert_eq!(fast.animation, None);
        }
    }

    #[test]
    fn supervisor_socket_sleep_wake_cover_rotation_and_ordinary_exit() {
        let (sup, app_sock) = SupervisorSockEndpoint::pair().unwrap();
        let mut core = make_core(RefreshPolicyConfig::default()).with_sleep_cover_hook(
            |rt, allow_cover| {
                if allow_cover {
                    rt.app_mut().label = "Sleep Cover".to_owned();
                    let _ = rt.render_frame(RefreshIntent::CleanFlash)?;
                    Ok(true)
                } else {
                    Ok(false)
                }
            },
        );
        core.render_initial_frame().unwrap();

        // 1. HelloSnapshot sets generation and rotation.
        let hello = IpcMessage::hello_snapshot(
            9,
            SnapshotEpdc::Y8,
            SnapshotPortrait::Direction(NativePortraitOrientation::Up),
            0,
            LaunchMode::Normal,
            false,
        );
        sup.send(&hello).unwrap();
        let RecvOutcome::Message(rx_hello) = app_sock.recv_timeout(Some(Duration::from_secs(1))).unwrap() else {
            panic!("expected HelloSnapshot");
        };
        assert!(core.handle_supervisor_message(&rx_hello).unwrap().is_none());
        assert_eq!(core.supervisor_generation(), 9);

        // 2. SleepReq silences touch, renders sleep cover, and emits SleepAck.
        sup.send(&IpcMessage::sleep_req(9, 3, true)).unwrap();
        let RecvOutcome::Message(rx_sleep) = app_sock.recv_timeout(Some(Duration::from_secs(1))).unwrap() else {
            panic!("expected SleepReq");
        };
        let ack = core
            .handle_supervisor_message(&rx_sleep)
            .unwrap()
            .expect("SleepAck");
        assert_eq!(ack.msg_type, IpcMsgType::SleepAck);
        assert!(ack.cover_presented() && ack.is_ok());
        assert_eq!(ack.cycle, 3);
        assert_eq!(core.phase(), LifecyclePhase::Sleeping);
        app_sock.send(&ack).unwrap();
        assert_eq!(
            sup.recv_timeout(Some(Duration::from_secs(1))).unwrap(),
            RecvOutcome::Message(ack)
        );

        // Touch events during Sleeping MUST be ignored!
        let ignored = core
            .handle_touch(TouchEvent::Down {
                x: 100,
                y: 100,
                time_ms: 10,
            })
            .unwrap();
        assert!(ignored.is_none());
        let ignored_up = core
            .handle_touch(TouchEvent::Up {
                x: 100,
                y: 100,
                time_ms: 40,
            })
            .unwrap();
        assert!(ignored_up.is_none());
        assert_eq!(core.runtime().app().touch_count, 0);

        // 3. WakeReq updates rotation (90 deg) + polarity (Y8Inv), forces full repaint, re-enables touch.
        let wake = IpcMessage::wake_req(
            9,
            3,
            Some((SnapshotEpdc::Y8Inv, SnapshotPortrait::Calibrated, 1)),
        );
        sup.send(&wake).unwrap();
        let RecvOutcome::Message(rx_wake) = app_sock.recv_timeout(Some(Duration::from_secs(1))).unwrap() else {
            panic!("expected WakeReq");
        };
        let wake_ack = core
            .handle_supervisor_message(&rx_wake)
            .unwrap()
            .expect("WakeAck");
        assert_eq!(wake_ack.msg_type, IpcMsgType::WakeAck);
        assert!(wake_ack.is_ok());
        assert_eq!(core.phase(), LifecyclePhase::Active);
        assert_eq!(core.runtime().backend().geometry().rotation, Rotation::Deg90);
        assert!(core.runtime().backend().geometry().inverted_gray8);
        assert!(core.runtime().theme().landscape);
        assert!(core.runtime().backend().last_frame().unwrap().plan.flashing);

        // Touch works again after wake!
        core.handle_touch(TouchEvent::Down {
            x: 100,
            y: 100,
            time_ms: 100,
        })
        .unwrap();
        core.handle_touch(TouchEvent::Up {
            x: 100,
            y: 100,
            time_ms: 140,
        })
        .unwrap();
        assert_eq!(core.runtime().app().touch_count, 1);

        // 4. Clean quit builds OrdinaryExit with matching generation & pid.
        core.runtime_mut().dispatch(TestAction::Quit).unwrap();
        assert!(core.should_quit());
        let exit_msg = core.build_ordinary_exit();
        assert_eq!(exit_msg.msg_type, IpcMsgType::OrdinaryExit);
        assert_eq!(exit_msg.generation, 9);
        assert_eq!(exit_msg.exit_pid(), Some(std::process::id()));
    }

    #[test]
    fn evdev_multitouch_singletouch_and_all_four_rotations_decode_accurately() {
        // Scribe physical 1860x2480, scale=2 -> logical 930x1240 (portrait) / 1240x930 (landscape).
        let cal = TouchCalibration::new(0, 1859, 0, 2479);

        // Verify exact 0/90/180/270 coordinate round-trip against PhysicalSurface::map_point.
        for rotation in [
            Rotation::Deg0,
            Rotation::Deg90,
            Rotation::Deg180,
            Rotation::Deg270,
        ] {
            let geom = SurfaceGeometry {
                fb_width: 1860,
                fb_height: 2480,
                stride: 1860,
                rotation,
                inverted_gray8: false,
                scale_factor: 2,
            };
            let mut dummy = vec![0u8; 1860 * 2480];
            let surf = crate::surface::PhysicalSurface::new(
                &mut dummy, 1860, 2480, 1860, rotation, false,
            );
            let test_logical = (120, 340);
            let (fx, fy) = surf
                .map_point(test_logical.0 * 2, test_logical.1 * 2)
                .unwrap();
            let (lx, ly) = cal.map_to_logical(fx as i32, fy as i32, geom);
            assert_eq!((lx, ly), test_logical, "rotation mismatch for {rotation:?}");
        }

        // Type-B multi-touch stream: slot 0 Down -> Move -> slot 1 ignored -> slot 0 Up.
        let geom0 = SurfaceGeometry {
            fb_width: 1860,
            fb_height: 2480,
            stride: 1860,
            rotation: Rotation::Deg0,
            inverted_gray8: false,
            scale_factor: 2,
        };
        let mut dec = EvdevTouchDecoder::new(cal);
        let mut out = Vec::new();
        let mt_packets = [
            RawEvdevEvent::new(10, EV_ABS, ABS_MT_SLOT, 0),
            RawEvdevEvent::new(10, EV_ABS, ABS_MT_TRACKING_ID, 42),
            RawEvdevEvent::new(10, EV_ABS, ABS_MT_POSITION_X, 200),
            RawEvdevEvent::new(10, EV_ABS, ABS_MT_POSITION_Y, 400),
            RawEvdevEvent::new(10, EV_SYN, SYN_REPORT, 0),
            // Slot 1 touch should NOT disturb slot 0 coordinates.
            RawEvdevEvent::new(20, EV_ABS, ABS_MT_SLOT, 1),
            RawEvdevEvent::new(20, EV_ABS, ABS_MT_TRACKING_ID, 43),
            RawEvdevEvent::new(20, EV_ABS, ABS_MT_POSITION_X, 1500),
            RawEvdevEvent::new(20, EV_ABS, ABS_MT_POSITION_Y, 2000),
            RawEvdevEvent::new(20, EV_SYN, SYN_REPORT, 0),
            // Slot 0 moves then lifts.
            RawEvdevEvent::new(30, EV_ABS, ABS_MT_SLOT, 0),
            RawEvdevEvent::new(30, EV_ABS, ABS_MT_POSITION_X, 260),
            RawEvdevEvent::new(30, EV_ABS, ABS_MT_POSITION_Y, 420),
            RawEvdevEvent::new(30, EV_SYN, SYN_REPORT, 0),
            RawEvdevEvent::new(60, EV_ABS, ABS_MT_TRACKING_ID, -1),
            RawEvdevEvent::new(60, EV_SYN, SYN_REPORT, 0),
        ];
        for ev in mt_packets {
            dec.feed(ev, geom0, &mut out);
        }
        assert_eq!(
            out,
            vec![
                TouchEvent::Down {
                    x: 100,
                    y: 200,
                    time_ms: 10
                },
                TouchEvent::Move {
                    x: 130,
                    y: 210,
                    time_ms: 30
                },
                TouchEvent::Up {
                    x: 130,
                    y: 210,
                    time_ms: 60
                },
            ]
        );

        // Single-touch protocol fallback (`ABS_X`, `ABS_Y`, `BTN_TOUCH`) + `SYN_DROPPED`.
        let mut st_dec = EvdevTouchDecoder::new(TouchCalibration::new(0, 4095, 0, 4095));
        let mut st_out = Vec::new();
        let st_packets = [
            RawEvdevEvent::new(100, EV_ABS, ABS_X, 2048),
            RawEvdevEvent::new(100, EV_ABS, ABS_Y, 2048),
            RawEvdevEvent::new(100, EV_KEY, BTN_TOUCH, 1),
            RawEvdevEvent::new(100, EV_SYN, SYN_REPORT, 0),
            RawEvdevEvent::new(120, EV_SYN, SYN_DROPPED, 0),
        ];
        for ev in st_packets {
            st_dec.feed(ev, geom0, &mut st_out);
        }
        assert_eq!(st_out.len(), 2);
        assert!(matches!(st_out[0], TouchEvent::Down { x: 465, y: 620, time_ms: 100 }));
        assert_eq!(st_out[1], TouchEvent::Cancel);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_libc_input_event_batch_decoding_and_rotation() {
        let make_ev = |ms: i64, type_: u16, code: u16, value: i32| libc::input_event {
            time: libc::timeval {
                tv_sec: (ms / 1000) as _,
                tv_usec: ((ms % 1000) * 1000) as _,
            },
            type_,
            code,
            value,
        };

        let cal = TouchCalibration::new(0, 1271, 0, 1695);
        let geom = SurfaceGeometry {
            fb_width: 1272,
            fb_height: 1696,
            stride: 1272,
            rotation: Rotation::Deg270,
            inverted_gray8: false,
            scale_factor: 2,
        };
        let mut decoder = EvdevTouchDecoder::new(cal);
        let events = [
            make_ev(500, EV_ABS, ABS_MT_SLOT, 0),
            make_ev(500, EV_ABS, ABS_MT_TRACKING_ID, 1),
            make_ev(500, EV_ABS, ABS_MT_POSITION_X, 400),
            make_ev(500, EV_ABS, ABS_MT_POSITION_Y, 600),
            make_ev(500, EV_SYN, SYN_REPORT, 0),
            make_ev(550, EV_ABS, ABS_MT_TRACKING_ID, -1),
            make_ev(550, EV_SYN, SYN_REPORT, 0),
        ];
        let mut decoded = Vec::new();
        EvdevTouchReader::decode_libc_events(&mut decoder, &events, geom, &mut decoded);
        // Under Deg270: cx = fb_h - 1 - fy = 1695 - 600 = 1095 -> lx = 547; cy = fx = 400 -> ly = 200.
        assert_eq!(
            decoded,
            vec![
                TouchEvent::Down {
                    x: 547,
                    y: 200,
                    time_ms: 500
                },
                TouchEvent::Up {
                    x: 547,
                    y: 200,
                    time_ms: 550
                },
            ]
        );
    }

    #[test]
    fn event_loop_core_palm_rejection_blocks_accidental_touch_during_stylus_and_cooldown() {
        use std::cell::RefCell;
        use std::rc::Rc;

        use crate::stylus::{StylusSample, StylusTool};

        let received = Rc::new(RefCell::new(Vec::<StylusEvent>::new()));
        let received_cb = Rc::clone(&received);
        let mut core = make_core(RefreshPolicyConfig::default()).with_stylus_hook(move |_rt, ev| {
            received_cb.borrow_mut().push(ev);
            Ok(())
        });
        core.render_initial_frame().unwrap();

        let now = Instant::now();
        let sample = |t: u64, pressure: u16| StylusSample {
            x: 400,
            y: 600,
            pressure,
            max_pressure: 4095,
            tool: StylusTool::Pen,
            time_ms: t,
            ..StylusSample::default()
        };

        // Stylus enters hover -> palm touch arriving immediately must be suppressed.
        core.handle_hardware_event(
            HardwareEvent::Stylus(StylusEvent::Hover(sample(100, 0))),
            now,
        )
        .unwrap();
        core.handle_hardware_event(
            HardwareEvent::Touch(TouchEvent::Down {
                x: 200,
                y: 200,
                time_ms: 110,
            }),
            now,
        )
        .unwrap();
        core.handle_hardware_event(
            HardwareEvent::Touch(TouchEvent::Up {
                x: 200,
                y: 200,
                time_ms: 140,
            }),
            now,
        )
        .unwrap();
        assert_eq!(core.runtime().app().touch_count, 0);
        assert_eq!(core.palm_rejection().suppressed_touch_count(), 2);

        // Stylus lifts and exits hover at 200ms -> touch at 320ms (< 350ms cooldown) still dropped.
        core.handle_hardware_event(
            HardwareEvent::Stylus(StylusEvent::Down(sample(150, 2000))),
            now,
        )
        .unwrap();
        core.handle_hardware_event(
            HardwareEvent::Stylus(StylusEvent::Up(sample(180, 0))),
            now,
        )
        .unwrap();
        core.handle_hardware_event(
            HardwareEvent::Stylus(StylusEvent::HoverEnd { time_ms: 200 }),
            now,
        )
        .unwrap();

        core.handle_hardware_event(
            HardwareEvent::Touch(TouchEvent::Down {
                x: 200,
                y: 200,
                time_ms: 300,
            }),
            now,
        )
        .unwrap();
        core.handle_hardware_event(
            HardwareEvent::Touch(TouchEvent::Up {
                x: 200,
                y: 200,
                time_ms: 340,
            }),
            now,
        )
        .unwrap();
        assert_eq!(core.runtime().app().touch_count, 0);
        assert_eq!(received.borrow().len(), 4);
        assert_eq!(
            core.last_stylus_event(),
            Some(StylusEvent::HoverEnd { time_ms: 200 })
        );

        // Once 150ms cooldown expires (>= 350ms), normal capacitive touch works again!
        core.handle_hardware_event(
            HardwareEvent::Touch(TouchEvent::Down {
                x: 200,
                y: 200,
                time_ms: 360,
            }),
            now,
        )
        .unwrap();
        core.handle_hardware_event(
            HardwareEvent::Touch(TouchEvent::Up {
                x: 200,
                y: 200,
                time_ms: 390,
            }),
            now,
        )
        .unwrap();
        assert_eq!(core.runtime().app().touch_count, 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_evdev_stylus_reader_decodes_libc_input_events() {
        use crate::stylus::{
            ABS_PRESSURE, BTN_TOOL_PEN, EvdevStylusDecoder, StylusCalibration, StylusTool,
        };

        let make_ev = |ms: i64, type_: u16, code: u16, value: i32| libc::input_event {
            time: libc::timeval {
                tv_sec: (ms / 1000) as _,
                tv_usec: ((ms % 1000) * 1000) as _,
            },
            type_,
            code,
            value,
        };

        let cal = StylusCalibration::new(0, 1859, 0, 2479, 4095);
        let geom = SurfaceGeometry {
            fb_width: 1860,
            fb_height: 2480,
            stride: 1860,
            rotation: Rotation::Deg0,
            inverted_gray8: false,
            scale_factor: 2,
        };
        let mut decoder = EvdevStylusDecoder::new(cal);
        let events = [
            make_ev(100, EV_KEY, BTN_TOOL_PEN, 1),
            make_ev(100, EV_KEY, BTN_TOUCH, 1),
            make_ev(100, EV_ABS, ABS_X, 500),
            make_ev(100, EV_ABS, ABS_Y, 700),
            make_ev(100, EV_ABS, ABS_PRESSURE, 2048),
            make_ev(100, EV_SYN, SYN_REPORT, 0),
            make_ev(120, EV_KEY, BTN_TOUCH, 0),
            make_ev(120, EV_ABS, ABS_PRESSURE, 0),
            make_ev(120, EV_SYN, SYN_REPORT, 0),
            make_ev(130, EV_KEY, BTN_TOOL_PEN, 0),
            make_ev(130, EV_SYN, SYN_REPORT, 0),
        ];
        let mut decoded = Vec::new();
        EvdevStylusReader::decode_libc_events(&mut decoder, &events, geom, &mut decoded);
        assert_eq!(decoded.len(), 3);
        assert!(matches!(
            decoded[0],
            StylusEvent::Down(s) if s.x == 500 && s.y == 700 && s.pressure == 2048 && s.tool == StylusTool::Pen
        ));
        assert!(matches!(decoded[1], StylusEvent::Up(s) if s.pressure == 0));
        assert_eq!(decoded[2], StylusEvent::HoverEnd { time_ms: 130 });
    }
}
