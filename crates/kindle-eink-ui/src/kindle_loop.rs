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
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use kindle_hw::frontlight::{
    FRONTLIGHT_MAX_LEVEL, LightBackend, LightCapabilities, LightKind, LightReply, LightRequest,
    LightResult, LightState, LightWorker, clamp_level,
};
use kindle_hw::orientation::{NativePortraitOrientation, decode_portrait_pressure};
use kindle_hw::refresh::RefreshWaveform;
use kindle_hw::supervisor_protocol::{SnapshotEpdc, SnapshotPortrait};
use kindle_hw::supervisor_sock::{IpcMessage, IpcMsgType};
use kindle_hw::wake_pipe::{WakePipe, poke_pipe};

use crate::diff::{DamagePlan, DamageRegion};
use crate::input::{DRAG_SLOP_PX, LONG_PRESS_MS, PinchPhase, TouchEvent};
use crate::runtime::{DisplayBackend, EinkApp, EinkRuntime, PreparedFrame, TimerCommand};
use crate::stylus::{InkFastPath, InkFastPathConfig, PalmRejectionGate, StylusEvent};
use crate::surface::{Rotation, SurfaceGeometry};
use crate::theme::ThemeMetrics;
use crate::types::RefreshIntent;

/// Maximum number of Linux `input_event` records read per `read(2)` syscall
/// (matching the Scribe low-latency touch batching baseline).
pub const EVDEV_READ_BATCH: usize = 32;

/// Maximum number of concurrent Linux Type-B multi-touch slots tracked by
/// [`EvdevTouchDecoder`].
pub const MAX_MT_SLOTS: usize = 4;

/// Delay in milliseconds after a `RefreshIntent::FastFirstScreen { fast_text: true }`
/// Frame #0 `DU` flush before automatically firing a silent non-flashing `GL16`
/// refinement pass to restore anti-aliased text crispness. Set above Scribe's
/// ~212 ms hardware `DU` completion time so the refinement never collides with
/// the in-flight `DU` waveform.
pub const FAST_FIRST_SCREEN_REFINE_DELAY_MS: u64 = 260;

/// Debounce delay in milliseconds after the last `RefreshIntent::FastUi` (`DU`
/// fast burst on lists, shelf pagination, touch keyboards, or sliders) before
/// automatically firing ONE merged silent non-flashing `GL16` refinement pass.
pub const FAST_UI_REFINE_DELAY_MS: u64 = 260;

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
#[derive(Clone, Debug, PartialEq)]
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

#[derive(Clone, Debug)]
struct SysfsBacklightChannel {
    brightness_path: PathBuf,
    max_raw: u32,
}

impl SysfsBacklightChannel {
    fn from_dir(dir: &Path) -> Option<Self> {
        let brightness_path = dir.join("brightness");
        if !brightness_path.is_file() {
            return None;
        }
        let max_raw = std::fs::read_to_string(dir.join("max_brightness"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(u32::from(FRONTLIGHT_MAX_LEVEL));
        Some(Self {
            brightness_path,
            max_raw,
        })
    }

    fn read_level(&self) -> io::Result<u8> {
        let raw_str = std::fs::read_to_string(&self.brightness_path)?;
        let raw = raw_str.trim().parse::<u32>().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid sysfs backlight brightness value",
            )
        })?;
        let max_f = u32::from(FRONTLIGHT_MAX_LEVEL);
        let clamped_raw = raw.min(self.max_raw);
        let level = (clamped_raw.saturating_mul(max_f) + self.max_raw / 2) / self.max_raw;
        Ok(clamp_level(level.min(max_f) as u8))
    }

    fn write_level(&self, level: u8) -> io::Result<()> {
        let max_f = u32::from(FRONTLIGHT_MAX_LEVEL);
        let clamped = u32::from(clamp_level(level));
        let raw = (clamped.saturating_mul(self.max_raw) + max_f / 2) / max_f;
        std::fs::write(&self.brightness_path, format!("{raw}\n"))
    }
}

/// Zero-subprocess sysfs frontlight backend reading and writing
/// `/sys/class/backlight/*` directly (scaling linearly between hardware
/// `0..=max_brightness` and Kindle's canonical `0..=24` levels).
#[derive(Clone, Debug)]
pub struct SysfsFrontlightBackend {
    brightness: Option<SysfsBacklightChannel>,
    warmth: Option<SysfsBacklightChannel>,
}

impl SysfsFrontlightBackend {
    /// Discover frontlight brightness and warmth nodes under `/sys/class/backlight`.
    /// Returns `None` if no usable backlight nodes exist.
    pub fn discover() -> Option<Self> {
        Self::discover_in(Path::new("/sys/class/backlight"))
    }

    /// Discover frontlight brightness and warmth nodes under an explicit root
    /// directory (useful for host unit tests).
    pub fn discover_in(backlight_root: &Path) -> Option<Self> {
        let entries = std::fs::read_dir(backlight_root).ok()?;
        let mut dirs: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if let Ok(name) = entry.file_name().into_string() {
                dirs.push((name, path));
            }
        }
        dirs.sort_by(|a, b| a.0.cmp(&b.0));

        let mut brightness: Option<SysfsBacklightChannel> = None;
        let mut brightness_priority: u8 = 0;
        let mut warmth: Option<SysfsBacklightChannel> = None;

        for (name, path) in dirs {
            let Some(channel) = SysfsBacklightChannel::from_dir(&path) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if lower.contains("warm") || lower.contains("amber") {
                if warmth.is_none() {
                    warmth = Some(channel);
                }
            } else {
                let prio = if lower == "bl" || lower.contains("frontlight") || lower.contains("white") {
                    2
                } else {
                    1
                };
                if prio > brightness_priority {
                    brightness = Some(channel);
                    brightness_priority = prio;
                }
            }
        }

        if brightness.is_none() && warmth.is_none() {
            return None;
        }
        Some(Self { brightness, warmth })
    }

    #[inline]
    pub const fn capabilities(&self) -> LightCapabilities {
        LightCapabilities {
            brightness: self.brightness.is_some(),
            warmth: self.warmth.is_some(),
        }
    }
}

impl LightBackend for SysfsFrontlightBackend {
    fn query(&self, kind: LightKind) -> io::Result<u8> {
        let ch = match kind {
            LightKind::Brightness => self.brightness.as_ref(),
            LightKind::Warmth => self.warmth.as_ref(),
        };
        match ch {
            Some(c) => c.read_level(),
            None => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "frontlight channel unavailable in sysfs",
            )),
        }
    }

    fn set(&self, kind: LightKind, value: u8) -> io::Result<()> {
        let ch = match kind {
            LightKind::Brightness => self.brightness.as_ref(),
            LightKind::Warmth => self.warmth.as_ref(),
        };
        match ch {
            Some(c) => c.write_level(value),
            None => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "frontlight channel unavailable in sysfs",
            )),
        }
    }
}

/// Generation-based cancellation token checked by [`BackgroundWorker`] jobs.
#[derive(Clone, Debug)]
pub struct CancellationToken {
    current_gen: Arc<AtomicU64>,
    job_gen: u64,
}

impl CancellationToken {
    /// Return `true` if [`BackgroundWorker::cancel_pending`] (or shutdown) has
    /// advanced the worker generation past this job's generation.
    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.current_gen.load(Ordering::Acquire) != self.job_gen
    }

    /// Generation number assigned when this job was submitted.
    #[inline]
    pub const fn generation(&self) -> u64 {
        self.job_gen
    }
}

type WorkerTask<A> = Box<dyn FnOnce(CancellationToken) -> Option<A> + Send + 'static>;
type WorkerJob<A> = (CancellationToken, WorkerTask<A>);

/// Bounded 1–2 thread background worker pool with a FIFO `sync_channel` job
/// queue and generation-based cancellation, waking [`EventLoopCore`] via
/// [`AppProxy`] whenever a non-cancelled job completes.
pub struct BackgroundWorker<A: Send + 'static> {
    sender: Option<mpsc::SyncSender<WorkerJob<A>>>,
    generation: Arc<AtomicU64>,
    threads: Vec<JoinHandle<()>>,
}

impl<A: Send + 'static> BackgroundWorker<A> {
    /// Spawn a bounded background worker pool (`num_threads` clamped to `1..=2`,
    /// `queue_capacity` clamped to `>= 1`).
    pub fn new(
        proxy: AppProxy<A>,
        num_threads: usize,
        queue_capacity: usize,
    ) -> io::Result<Self> {
        let count = num_threads.clamp(1, 2);
        let cap = queue_capacity.max(1);
        let (tx, rx) = mpsc::sync_channel::<WorkerJob<A>>(cap);
        let shared_rx = Arc::new(Mutex::new(rx));
        let generation = Arc::new(AtomicU64::new(1));
        let mut threads = Vec::with_capacity(count);

        for idx in 0..count {
            let worker_rx = Arc::clone(&shared_rx);
            let worker_proxy = proxy.clone();
            let handle = thread::Builder::new()
                .name(format!("eink-bg-{idx}"))
                .spawn(move || {
                    loop {
                        let next_job = {
                            let Ok(guard) = worker_rx.lock() else {
                                break;
                            };
                            guard.recv()
                        };
                        let Ok((token, task)) = next_job else {
                            break;
                        };
                        if token.is_cancelled() {
                            continue;
                        }
                        if let Some(action) = task(token.clone())
                            && !token.is_cancelled()
                        {
                            worker_proxy.send(action);
                        }
                    }
                })?;
            threads.push(handle);
        }

        Ok(Self {
            sender: Some(tx),
            generation,
            threads,
        })
    }

    /// Spawn a default 2-thread worker pool with a 64-slot bounded FIFO queue.
    pub fn spawn_default(proxy: AppProxy<A>) -> io::Result<Self> {
        Self::new(proxy, 2, 64)
    }

    /// Current worker generation counter.
    #[inline]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Advance the generation counter, cancelling all queued and in-flight jobs
    /// from previous generations. Returns the new generation.
    pub fn cancel_pending(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Submit a job under the current generation, blocking if the bounded queue
    /// is temporarily full.
    pub fn submit<F>(&self, task: F) -> io::Result<CancellationToken>
    where
        F: FnOnce(CancellationToken) -> Option<A> + Send + 'static,
    {
        let sender = self
            .sender
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "worker shut down"))?;
        let token = CancellationToken {
            current_gen: Arc::clone(&self.generation),
            job_gen: self.generation(),
        };
        sender
            .send((token.clone(), Box::new(task)))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "worker pool disconnected"))?;
        Ok(token)
    }

    /// Non-blockingly submit a job under the current generation, returning
    /// `ErrorKind::WouldBlock` if the bounded queue is full.
    pub fn try_submit<F>(&self, task: F) -> io::Result<CancellationToken>
    where
        F: FnOnce(CancellationToken) -> Option<A> + Send + 'static,
    {
        let sender = self
            .sender
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "worker shut down"))?;
        let token = CancellationToken {
            current_gen: Arc::clone(&self.generation),
            job_gen: self.generation(),
        };
        match sender.try_send((token.clone(), Box::new(task))) {
            Ok(()) => Ok(token),
            Err(mpsc::TrySendError::Full(_)) => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "worker queue is full",
            )),
            Err(mpsc::TrySendError::Disconnected(_)) => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "worker pool disconnected",
            )),
        }
    }

    /// Cancel all prior generations and immediately submit a replacement job
    /// under the newly incremented generation.
    pub fn submit_cancelling_previous<F>(&self, task: F) -> io::Result<CancellationToken>
    where
        F: FnOnce(CancellationToken) -> Option<A> + Send + 'static,
    {
        self.cancel_pending();
        self.submit(task)
    }

    /// Cancel pending work, close the job queue, and join all worker threads.
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        self.cancel_pending();
        self.sender.take();
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

impl<A: Send + 'static> Drop for BackgroundWorker<A> {
    fn drop(&mut self) {
        self.shutdown_inner();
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

#[derive(Clone, Copy, Debug)]
struct MtSlotState {
    active: bool,
    x: i32,
    y: i32,
    just_down: bool,
    just_up: bool,
    dirty: bool,
}

impl MtSlotState {
    const fn new(x: i32, y: i32) -> Self {
        Self {
            active: false,
            x,
            y,
            just_down: false,
            just_up: false,
            dirty: false,
        }
    }

    fn reset(&mut self) {
        self.active = false;
        self.just_down = false;
        self.just_up = false;
        self.dirty = false;
    }
}

/// Stateful Linux `evdev` touch protocol decoder handling both Type-B multi-touch
/// (`ABS_MT_SLOT` across slots `0..4`, `ABS_MT_TRACKING_ID`, `ABS_MT_POSITION_X/Y`)
/// with two-finger pinch synthesis and single-touch (`ABS_X`, `ABS_Y`, `BTN_TOUCH`)
/// fallback streams.
#[derive(Clone, Debug)]
pub struct EvdevTouchDecoder {
    calibration: TouchCalibration,
    // Type-B multi-touch state across slots 0..MAX_MT_SLOTS.
    mt_protocol_seen: bool,
    mt_current_slot: i32,
    slots: [MtSlotState; MAX_MT_SLOTS],
    pinch_active: bool,
    pinch_slots: (usize, usize),
    pinch_initial_dist: f32,
    pinch_last_scale: f32,
    pinch_last_center: (i32, i32),
    multi_touch_suppress_single: bool,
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
        let slot = MtSlotState::new(calibration.min_x, calibration.min_y);
        Self {
            calibration,
            mt_protocol_seen: false,
            mt_current_slot: 0,
            slots: [slot; MAX_MT_SLOTS],
            pinch_active: false,
            pinch_slots: (0, 1),
            pinch_initial_dist: 1.0,
            pinch_last_scale: 1.0,
            pinch_last_center: (0, 0),
            multi_touch_suppress_single: false,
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

    /// Number of currently active touch contact slots (`0..=MAX_MT_SLOTS`).
    pub fn active_slot_count(&self) -> usize {
        if self.mt_protocol_seen {
            self.slots.iter().filter(|s| s.active).count()
        } else {
            usize::from(self.st_active)
        }
    }

    /// Snapshot of currently active contact `(slot, logical_x, logical_y)` positions.
    pub fn active_contacts(&self, geom: SurfaceGeometry) -> Vec<(usize, i32, i32)> {
        if self.mt_protocol_seen {
            self.slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.active)
                .map(|(idx, s)| {
                    let (x, y) = self.calibration.map_to_logical(s.x, s.y, geom);
                    (idx, x, y)
                })
                .collect()
        } else if self.st_active {
            let (x, y) = self.calibration.map_to_logical(self.st_x, self.st_y, geom);
            vec![(0, x, y)]
        } else {
            Vec::new()
        }
    }

    pub fn reset(&mut self) {
        self.mt_current_slot = 0;
        for slot in &mut self.slots {
            slot.reset();
        }
        self.pinch_active = false;
        self.pinch_slots = (0, 1);
        self.pinch_initial_dist = 1.0;
        self.pinch_last_scale = 1.0;
        self.pinch_last_center = (0, 0);
        self.multi_touch_suppress_single = false;
        self.st_active = false;
        self.st_just_down = false;
        self.st_just_up = false;
        self.st_dirty = false;
    }

    #[inline]
    fn current_slot_mut(&mut self) -> Option<&mut MtSlotState> {
        if self.mt_current_slot >= 0 && (self.mt_current_slot as usize) < MAX_MT_SLOTS {
            Some(&mut self.slots[self.mt_current_slot as usize])
        } else {
            None
        }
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
                    if let Some(slot) = self.current_slot_mut() {
                        if ev.value >= 0 {
                            if !slot.active {
                                slot.active = true;
                                slot.just_down = true;
                            }
                            slot.dirty = true;
                        } else {
                            if slot.active {
                                slot.active = false;
                                slot.just_up = true;
                            }
                            slot.dirty = true;
                        }
                    }
                }
                ABS_MT_POSITION_X => {
                    self.mt_protocol_seen = true;
                    if let Some(slot) = self.current_slot_mut() {
                        slot.x = ev.value;
                        slot.dirty = true;
                    }
                }
                ABS_MT_POSITION_Y => {
                    self.mt_protocol_seen = true;
                    if let Some(slot) = self.current_slot_mut() {
                        slot.y = ev.value;
                        slot.dirty = true;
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
                        let mut active_indices = [0usize; MAX_MT_SLOTS];
                        let mut active_count = 0usize;
                        let mut any_dirty = false;
                        for (idx, slot) in self.slots.iter().enumerate() {
                            if slot.active {
                                active_indices[active_count] = idx;
                                active_count += 1;
                            }
                            if slot.dirty || slot.just_down || slot.just_up {
                                any_dirty = true;
                            }
                        }

                        if active_count >= 2 {
                            let s0 = active_indices[0];
                            let s1 = active_indices[1];
                            let (x0, y0) = self.calibration.map_to_logical(
                                self.slots[s0].x,
                                self.slots[s0].y,
                                geom,
                            );
                            let (x1, y1) = self.calibration.map_to_logical(
                                self.slots[s1].x,
                                self.slots[s1].y,
                                geom,
                            );
                            let center = ((x0 + x1) / 2, (y0 + y1) / 2);
                            let dist = ((x1 - x0) as f32).hypot((y1 - y0) as f32).max(1.0);
                            if !self.pinch_active {
                                self.pinch_active = true;
                                self.multi_touch_suppress_single = true;
                                self.pinch_slots = (s0, s1);
                                self.pinch_initial_dist = dist;
                                self.pinch_last_scale = 1.0;
                                self.pinch_last_center = center;
                                out.push(TouchEvent::Pinch {
                                    scale: 1.0,
                                    center_x: center.0,
                                    center_y: center.1,
                                    phase: PinchPhase::Start,
                                    time_ms,
                                });
                            } else if any_dirty {
                                if self.pinch_slots != (s0, s1) {
                                    self.pinch_slots = (s0, s1);
                                    self.pinch_initial_dist =
                                        (dist / self.pinch_last_scale.max(0.05)).max(1.0);
                                }
                                let scale = (dist / self.pinch_initial_dist).clamp(0.05, 20.0);
                                self.pinch_last_scale = scale;
                                self.pinch_last_center = center;
                                out.push(TouchEvent::Pinch {
                                    scale,
                                    center_x: center.0,
                                    center_y: center.1,
                                    phase: PinchPhase::Update,
                                    time_ms,
                                });
                            }
                        } else if self.pinch_active {
                            self.pinch_active = false;
                            out.push(TouchEvent::Pinch {
                                scale: self.pinch_last_scale,
                                center_x: self.pinch_last_center.0,
                                center_y: self.pinch_last_center.1,
                                phase: PinchPhase::End,
                                time_ms,
                            });
                            if active_count == 0 {
                                self.multi_touch_suppress_single = false;
                            }
                        } else if self.multi_touch_suppress_single {
                            if active_count == 0 {
                                self.multi_touch_suppress_single = false;
                            }
                        } else {
                            let primary = if self.slots[0].active
                                || self.slots[0].just_down
                                || self.slots[0].just_up
                            {
                                Some(0)
                            } else {
                                self.slots
                                    .iter()
                                    .position(|s| s.active || s.just_down || s.just_up)
                            };
                            if let Some(idx) = primary {
                                let slot = self.slots[idx];
                                let (x, y) =
                                    self.calibration.map_to_logical(slot.x, slot.y, geom);
                                if slot.just_down && slot.just_up {
                                    out.push(TouchEvent::Down { x, y, time_ms });
                                    out.push(TouchEvent::Up { x, y, time_ms });
                                } else if slot.just_down {
                                    out.push(TouchEvent::Down { x, y, time_ms });
                                } else if slot.just_up {
                                    out.push(TouchEvent::Up { x, y, time_ms });
                                } else if slot.active && slot.dirty {
                                    out.push(TouchEvent::Move { x, y, time_ms });
                                }
                            }
                        }

                        for slot in &mut self.slots {
                            slot.just_down = false;
                            slot.just_up = false;
                            slot.dirty = false;
                        }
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
type InkOverlayHook<App, B> =
    Box<dyn FnMut(&mut EinkRuntime<App, B>, &mut InkFastPath, &DamagePlan) -> io::Result<()>>;
type InkEnabledGate<App> = Box<dyn Fn(&App) -> bool>;

#[derive(Clone, Copy, Debug)]
struct PendingLongPress {
    deadline: Instant,
    start_x: i32,
    start_y: i32,
    last_x: i32,
    last_y: i32,
    start_time_ms: u64,
}

#[derive(Clone, Copy, Debug)]
struct PendingFirstScreenRefine {
    deadline: Instant,
    plan: DamagePlan,
}

/// Platform-independent decoder for Kindle portrait accelerometer evdev frames
/// (`bma4xy_feature` / `kx132`, emitting `EV_ABS / ABS_PRESSURE` with Scribe
/// codes `15|17 -> Up` and `16|18 -> Down`).
#[derive(Clone, Copy, Debug, Default)]
pub struct PortraitEventDecoder {
    pending: Option<NativePortraitOrientation>,
    dropped: bool,
    needs_snapshot: bool,
}

impl PortraitEventDecoder {
    pub const fn new() -> Self {
        Self {
            pending: None,
            dropped: false,
            needs_snapshot: false,
        }
    }

    pub fn reset(&mut self) {
        self.pending = None;
        self.dropped = false;
        self.needs_snapshot = false;
    }

    /// Whether a `SYN_DROPPED` queue loss occurred and the caller should query
    /// `EVIOCGABS(ABS_PRESSURE)` after draining to obtain the authoritative pose.
    #[inline]
    pub const fn needs_snapshot(&self) -> bool {
        self.needs_snapshot
    }

    pub fn clear_needs_snapshot(&mut self) {
        self.needs_snapshot = false;
    }

    /// Feed one raw evdev event; returns `Some(dir)` when a complete `SYN_REPORT`
    /// frame commits a valid portrait orientation.
    pub fn feed(&mut self, ev: RawEvdevEvent) -> Option<NativePortraitOrientation> {
        if ev.event_type == EV_SYN && ev.code == SYN_DROPPED {
            self.pending = None;
            self.dropped = true;
            self.needs_snapshot = false;
            return None;
        }
        if self.dropped {
            if ev.event_type == EV_SYN && ev.code == SYN_REPORT {
                self.dropped = false;
                self.needs_snapshot = true;
            }
            return None;
        }
        if self.needs_snapshot {
            return None;
        }
        if ev.event_type == EV_ABS && ev.code == crate::stylus::ABS_PRESSURE {
            self.pending = decode_portrait_pressure(ev.value);
            return None;
        }
        if ev.event_type == EV_SYN && ev.code == SYN_REPORT {
            return self.pending.take();
        }
        None
    }
}

/// Platform-independent event-loop state machine combining [`EinkRuntime`],
/// cross-thread [`AppProxy`] wake pipe, [`TimerQueue`], [`FrontlightControl`],
/// [`PalmRejectionGate`], [`InkFastPath`], and supervisor sleep/wake lifecycle
/// handling.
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
    ink_fast_path: Option<InkFastPath>,
    ink_refine_at: Option<(Instant, u64)>,
    ink_clean_snapshot: Option<Vec<u8>>,
    first_screen_refine: Option<PendingFirstScreenRefine>,
    last_stylus_event: Option<StylusEvent>,
    pending_long_press: Option<PendingLongPress>,
    long_press_fired: bool,
    phase: LifecyclePhase,
    initial_refresh_intent: RefreshIntent,
    baseline_portrait: Option<NativePortraitOrientation>,
    current_portrait: Option<NativePortraitOrientation>,
    supervisor_generation: u64,
    wait_display_ready: bool,
    display_ready_received: bool,
    sleep_cover_hook: Option<SleepCoverHook<App, B>>,
    stylus_hook: Option<StylusHook<App, B>>,
    ink_overlay_hook: Option<InkOverlayHook<App, B>>,
    ink_enabled_gate: Option<InkEnabledGate<App>>,
}

impl<App: EinkApp, B: DisplayBackend> EventLoopCore<App, B>
where
    App::Action: Send + 'static,
{
    pub fn new(runtime: EinkRuntime<App, B>) -> io::Result<Self> {
        let wake_pipe = WakePipe::new()?;
        let caps = LightCapabilities::from_profile(runtime.theme().profile.id());
        Ok(Self {
            runtime,
            wake_pipe,
            proxy_queue: Arc::new(Mutex::new(VecDeque::new())),
            timers: TimerQueue::new(),
            frontlight: FrontlightControl::new(caps),
            palm_rejection: PalmRejectionGate::default(),
            ink_fast_path: None,
            ink_refine_at: None,
            ink_clean_snapshot: None,
            first_screen_refine: None,
            last_stylus_event: None,
            pending_long_press: None,
            long_press_fired: false,
            phase: LifecyclePhase::Active,
            initial_refresh_intent: RefreshIntent::Auto,
            baseline_portrait: None,
            current_portrait: None,
            supervisor_generation: 0,
            wait_display_ready: false,
            display_ready_received: false,
            sleep_cover_hook: None,
            stylus_hook: None,
            ink_overlay_hook: None,
            ink_enabled_gate: None,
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

    /// Install an optional callback invoked whenever a non-empty UI repaint
    /// completes while [`InkFastPath`] is enabled, allowing apps to replay or
    /// reconcile ink strokes over re-rendered UI tiles.
    pub fn with_ink_overlay_hook<F>(mut self, hook: F) -> Self
    where
        F: FnMut(&mut EinkRuntime<App, B>, &mut InkFastPath, &DamagePlan) -> io::Result<()>
            + 'static,
    {
        self.ink_overlay_hook = Some(Box::new(hook));
        self
    }

    /// Replace or install the ink overlay coherence hook after construction.
    pub fn set_ink_overlay_hook<F>(&mut self, hook: F)
    where
        F: FnMut(&mut EinkRuntime<App, B>, &mut InkFastPath, &DamagePlan) -> io::Result<()>
            + 'static,
    {
        self.ink_overlay_hook = Some(Box::new(hook));
    }

    /// Install a predicate deciding whether direct [`InkFastPath`] drawing is
    /// currently permitted (e.g. only on the Reader screen with menus hidden
    /// and the user's EMR ink toggle enabled). When the gate returns `false`,
    /// stylus events still update palm rejection and run `stylus_hook` without
    /// scribbling onto shelf/menu pixels.
    pub fn with_ink_enabled_gate<F>(mut self, gate: F) -> Self
    where
        F: Fn(&App) -> bool + 'static,
    {
        self.ink_enabled_gate = Some(Box::new(gate));
        self
    }

    /// Enable the direct-to-framebuffer [`InkFastPath`] with `config`.
    pub fn enable_ink_fast_path(&mut self, config: InkFastPathConfig) {
        self.ink_fast_path = Some(InkFastPath::new(config));
        self.ink_refine_at = None;
    }

    /// Disable the direct-to-framebuffer [`InkFastPath`] and cancel any pending
    /// post-lift `GL16` refine deadline.
    pub fn disable_ink_fast_path(&mut self) {
        self.ink_fast_path = None;
        self.ink_refine_at = None;
    }

    #[inline]
    pub fn ink_fast_path(&self) -> Option<&InkFastPath> {
        self.ink_fast_path.as_ref()
    }

    #[inline]
    pub fn ink_fast_path_mut(&mut self) -> Option<&mut InkFastPath> {
        self.ink_fast_path.as_mut()
    }

    /// Supply or clear the clean page framebuffer snapshot used by
    /// [`InkFastPath`] for rubber erasure and `GL16` anti-aliased refine passes.
    pub fn set_ink_clean_snapshot(&mut self, snapshot: Option<Vec<u8>>) {
        self.ink_clean_snapshot = snapshot;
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

    /// Whether the supervisor's `HelloSnapshot` asked the app to wait for
    /// `DISPLAY_READY` before its first framebuffer flush.
    #[inline]
    pub const fn wait_display_ready(&self) -> bool {
        self.wait_display_ready
    }

    /// Whether display ownership has been confirmed ready (either because
    /// `wait_display_ready` was `false` or `DISPLAY_READY` was received from
    /// the supervisor).
    #[inline]
    pub const fn is_display_ready(&self) -> bool {
        self.display_ready_received
    }

    #[inline]
    pub fn should_quit(&self) -> bool {
        self.phase == LifecyclePhase::Exiting || self.runtime.should_quit()
    }

    pub fn request_quit(&mut self) {
        self.phase = LifecyclePhase::Exiting;
        self.runtime.request_quit();
    }

    /// Earliest pending timeout across app timers, `InkFastPath` post-lift
    /// `GL16` refine, and live `LongPress` detection (`None` lets `poll(2)`
    /// sleep indefinitely).
    pub fn next_timeout(&self) -> Option<Duration> {
        self.next_timeout_at(Instant::now())
    }

    pub fn next_timeout_at(&self, now: Instant) -> Option<Duration> {
        let mut earliest = self.timers.next_timeout_at(now);
        if let Some(refine) = self.first_screen_refine {
            let rem = refine.deadline.saturating_duration_since(now);
            earliest = Some(match earliest {
                Some(cur) => cur.min(rem),
                None => rem,
            });
        }
        if let Some((deadline, _)) = self.ink_refine_at {
            let rem = deadline.saturating_duration_since(now);
            earliest = Some(match earliest {
                Some(cur) => cur.min(rem),
                None => rem,
            });
        }
        if let Some(lp) = self.pending_long_press {
            let rem = lp.deadline.saturating_duration_since(now);
            earliest = Some(match earliest {
                Some(cur) => cur.min(rem),
                None => rem,
            });
        }
        earliest
    }

    /// Schedule or debounce a silent non-flashing `GL16` refinement pass whenever
    /// `plan` emitted any `force_monochrome` (`A2`/`DU` over `UiGray`) regions,
    /// merging dirty rects across rapid interactive bursts (`FastUi`) and
    /// cancelling any pending refinement if superseded by a full-screen `GL16`/`GC16`.
    fn track_silent_refine(&mut self, plan: &DamagePlan, now: Instant, delay_ms: u64) {
        if plan.is_empty() {
            return;
        }
        let (cw, ch) = self.runtime.backend().geometry().canvas_size();
        if plan.force_monochrome_mask != 0 {
            let mut refine_regions: Vec<DamageRegion> = Vec::new();
            if let Some(existing) = self.first_screen_refine {
                refine_regions.extend_from_slice(existing.plan.active_regions());
            }
            for (idx, region) in plan.active_regions().iter().enumerate() {
                if plan.region_force_monochrome(idx) {
                    refine_regions.push(DamageRegion {
                        rect: region.rect,
                        class: region.class,
                        waveform: RefreshWaveform::Gl16,
                        flashing: false,
                        animation: None,
                    });
                }
            }
            if !refine_regions.is_empty() {
                crate::diff::resolve_non_overlapping_regions(
                    &mut refine_regions,
                    cw,
                    ch,
                    crate::diff::MAX_DAMAGE_RECTS,
                );
                let count = refine_regions.len().min(crate::diff::MAX_DAMAGE_RECTS);
                let full_mask = if count >= 8 { 0xFF } else { (1u8 << count) - 1 };
                self.first_screen_refine = Some(PendingFirstScreenRefine {
                    deadline: now + Duration::from_millis(delay_ms),
                    plan: DamagePlan::from_regions_with_masks(&refine_regions, 0, full_mask),
                });
            }
            return;
        }

        if self.first_screen_refine.is_some()
            && plan.dirty_ratio(cw, ch) >= 0.99
            && !matches!(plan.waveform, RefreshWaveform::Du | RefreshWaveform::A2)
        {
            self.first_screen_refine = None;
        }
    }

    fn sync_runtime_side_effects(&mut self, now: Instant) {
        for (brightness, warmth) in self.runtime.take_frontlight_requests() {
            if let Some(b) = brightness {
                self.frontlight.set_brightness(b);
            }
            if let Some(w) = warmth {
                self.frontlight.set_warmth(w);
            }
        }
        for cmd in self.runtime.take_timer_commands() {
            match cmd {
                TimerCommand::Schedule { id, delay, action } => {
                    self.timers.schedule_after_at(id, now, delay, action);
                }
                TimerCommand::Cancel { id } => {
                    self.timers.cancel(id);
                }
            }
        }
    }

    fn notify_ui_rendered_over_ink(&mut self, plan: &DamagePlan) -> io::Result<()> {
        if plan.is_empty() || self.ink_fast_path.is_none() {
            return Ok(());
        }
        if let Some(mut hook) = self.ink_overlay_hook.take() {
            let res = if let Some(ink) = self.ink_fast_path.as_mut() {
                hook(&mut self.runtime, ink, plan)
            } else {
                Ok(())
            };
            self.ink_overlay_hook = Some(hook);
            res?;
        }
        Ok(())
    }

    /// Dispatch a single action into `EinkRuntime`, draining any queued
    /// frontlight requests, timer commands, and ink overlay coherence hooks.
    pub fn dispatch_action(&mut self, action: App::Action) -> io::Result<DamagePlan> {
        self.dispatch_action_at(action, Instant::now())
    }

    /// Deterministic variant of [`Self::dispatch_action`] anchored at `now`.
    pub fn dispatch_action_at(
        &mut self,
        action: App::Action,
        now: Instant,
    ) -> io::Result<DamagePlan> {
        let plan = self.runtime.dispatch(action)?;
        self.track_silent_refine(&plan, now, FAST_UI_REFINE_DELAY_MS);
        self.sync_runtime_side_effects(now);
        self.notify_ui_rendered_over_ink(&plan)?;
        if self.runtime.should_quit() {
            self.phase = LifecyclePhase::Exiting;
        }
        Ok(plan)
    }

    /// Pre-build layout, display list, and CPU shadow rasterization for the
    /// initial frame without touching `/dev/fb0` or submitting an EPDC update.
    pub fn prepare_initial_frame(&mut self) -> PreparedFrame {
        self.runtime.prepare_frame(self.initial_refresh_intent)
    }

    /// Commit a pre-built initial frame to the hardware display backend,
    /// scheduling silent post-Frame-0 `GL16` refinement when configured with
    /// `RefreshIntent::FastFirstScreen { fast_text: true }`.
    pub fn commit_initial_frame(&mut self, prepared: PreparedFrame) -> io::Result<DamagePlan> {
        self.commit_initial_frame_at(prepared, Instant::now())
    }

    /// Deterministic variant of [`Self::commit_initial_frame`] anchored at `now`.
    pub fn commit_initial_frame_at(
        &mut self,
        prepared: PreparedFrame,
        now: Instant,
    ) -> io::Result<DamagePlan> {
        let plan = self.runtime.commit_prepared_frame(prepared)?;
        self.first_screen_refine = None;
        self.track_silent_refine(&plan, now, FAST_FIRST_SCREEN_REFINE_DELAY_MS);
        self.notify_ui_rendered_over_ink(&plan)?;
        Ok(plan)
    }

    /// Render the first screen using the configured initial refresh intent
    /// (defaults to `RefreshIntent::Auto`, which flashes cleanly on frame 0).
    pub fn render_initial_frame(&mut self) -> io::Result<DamagePlan> {
        self.render_initial_frame_at(Instant::now())
    }

    /// Deterministic variant of [`Self::render_initial_frame`] anchored at `now`.
    pub fn render_initial_frame_at(&mut self, now: Instant) -> io::Result<DamagePlan> {
        let prepared = self.prepare_initial_frame();
        self.commit_initial_frame_at(prepared, now)
    }

    /// Feed a logical [`TouchEvent`] into the runtime when [`LifecyclePhase::Active`].
    /// Touch input is silenced automatically while [`LifecyclePhase::Sleeping`]
    /// or while [`PalmRejectionGate`] is suppressing capacitive palm contact.
    pub fn handle_touch(&mut self, event: TouchEvent) -> io::Result<Option<DamagePlan>> {
        self.handle_touch_at(event, Instant::now())
    }

    /// Deterministic variant of [`Self::handle_touch`] anchored at `now` for
    /// timer-driven live `LongPress` deadlines and `TimerCommand` scheduling.
    pub fn handle_touch_at(
        &mut self,
        event: TouchEvent,
        now: Instant,
    ) -> io::Result<Option<DamagePlan>> {
        if self.phase != LifecyclePhase::Active {
            return Ok(None);
        }
        match event {
            TouchEvent::Down { time_ms, .. }
            | TouchEvent::Move { time_ms, .. }
            | TouchEvent::Up { time_ms, .. }
            | TouchEvent::Pinch { time_ms, .. } => {
                if !self.palm_rejection.allow_touch(time_ms) {
                    self.pending_long_press = None;
                    self.long_press_fired = false;
                    self.runtime.cancel_touch();
                    return Ok(None);
                }
            }
            TouchEvent::Cancel => {}
        }

        // Maintain monotonic live long-press deadline and suppress duplicate Up/Move
        // once a timer-driven LongPress has already fired while held.
        match event {
            TouchEvent::Down { x, y, time_ms } => {
                self.long_press_fired = false;
                self.pending_long_press = Some(PendingLongPress {
                    deadline: now + Duration::from_millis(LONG_PRESS_MS),
                    start_x: x,
                    start_y: y,
                    last_x: x,
                    last_y: y,
                    start_time_ms: time_ms,
                });
            }
            TouchEvent::Move { x, y, .. } => {
                if self.long_press_fired {
                    return Ok(None);
                }
                if let Some(lp) = self.pending_long_press.as_mut() {
                    lp.last_x = x;
                    lp.last_y = y;
                    if (x - lp.start_x).abs() >= DRAG_SLOP_PX
                        || (y - lp.start_y).abs() >= DRAG_SLOP_PX
                    {
                        self.pending_long_press = None;
                    }
                }
            }
            TouchEvent::Up { .. } => {
                self.pending_long_press = None;
                if self.long_press_fired {
                    self.long_press_fired = false;
                    return Ok(None);
                }
            }
            TouchEvent::Pinch { .. } | TouchEvent::Cancel => {
                self.pending_long_press = None;
                self.long_press_fired = false;
            }
        }

        let plan = self.runtime.handle_touch(event)?;
        self.sync_runtime_side_effects(now);
        if let Some(ref p) = plan {
            self.track_silent_refine(p, now, FAST_UI_REFINE_DELAY_MS);
            self.notify_ui_rendered_over_ink(p)?;
        }
        if self.runtime.should_quit() {
            self.phase = LifecyclePhase::Exiting;
        }
        Ok(plan)
    }

    /// Process a Wacom EMR [`StylusEvent`]: updates [`PalmRejectionGate`],
    /// aborts any in-flight capacitive touch gesture while the stylus is active,
    /// drives [`InkFastPath`] (flushing directly through
    /// [`DisplayBackend::present_direct_region`] and bridging its post-lift
    /// `GL16` refine deadline onto monotonic [`Instant`]), and forwards the
    /// event to the optional stylus hook when [`LifecyclePhase::Active`].
    pub fn handle_stylus(&mut self, event: StylusEvent) -> io::Result<()> {
        self.handle_stylus_at(event, Instant::now())
    }

    /// Deterministic variant of [`Self::handle_stylus`] anchored at monotonic `now`.
    pub fn handle_stylus_at(&mut self, event: StylusEvent, now: Instant) -> io::Result<()> {
        self.palm_rejection.on_stylus_event(&event);
        self.last_stylus_event = Some(event);
        if self.phase != LifecyclePhase::Active {
            return Ok(());
        }
        if self.palm_rejection.is_touch_suppressed(event.time_ms()) {
            self.pending_long_press = None;
            self.long_press_fired = false;
            self.runtime.cancel_touch();
        }
        let ink_allowed = self
            .ink_enabled_gate
            .as_ref()
            .is_none_or(|gate| gate(self.runtime.app()));
        if !ink_allowed {
            self.ink_refine_at = None;
        }
        if ink_allowed && let Some(ink) = self.ink_fast_path.as_mut() {
            let flush_req = {
                let mut surface = self.runtime.backend_mut().surface_mut();
                ink.handle_stylus_event(&event, &mut surface, self.ink_clean_snapshot.as_deref())
            };
            if let Some(req) = flush_req {
                let region = req.to_damage_region();
                self.runtime.backend_mut().present_direct_region(&region)?;
            }
            // Bridge evdev-epoch refine deadline onto monotonic `Instant` using
            // the relative delay in the evdev clock domain.
            if let Some(due_ms) = ink.next_refine_deadline_ms() {
                let delay_ms = ink.next_refine_delay_ms(event.time_ms()).unwrap_or(0);
                self.ink_refine_at = Some((now + Duration::from_millis(delay_ms), due_ms));
            } else {
                self.ink_refine_at = None;
            }
        }
        if let Some(mut hook) = self.stylus_hook.take() {
            let res = hook(&mut self.runtime, event);
            self.stylus_hook = Some(hook);
            res?;
            self.sync_runtime_side_effects(now);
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
        let now = Instant::now();
        let mut plans = Vec::with_capacity(actions.len());
        for action in actions {
            if self.phase == LifecyclePhase::Exiting {
                break;
            }
            let plan = self.runtime.dispatch(action)?;
            self.sync_runtime_side_effects(now);
            if !plan.is_empty() {
                self.track_silent_refine(&plan, now, FAST_UI_REFINE_DELAY_MS);
                self.notify_ui_rendered_over_ink(&plan)?;
                plans.push(plan);
            }
            if self.runtime.should_quit() {
                self.phase = LifecyclePhase::Exiting;
                break;
            }
        }
        Ok(plans)
    }

    /// Fire due `FastFirstScreen` post-Frame-0 `GL16` refinement, `InkFastPath`
    /// post-lift `GL16` refine passes, due live `LongPress` gestures, and all
    /// user timers due at or before `now`.
    pub fn poll_timers(&mut self, now: Instant) -> io::Result<Vec<DamagePlan>> {
        let mut plans = Vec::new();

        // 0. Due silent post-DU GL16 refinement (`FastFirstScreen` / `FastUi`).
        // Always drain active waveform completion BEFORE submitting the full-region
        // GL16 refine so MTK hwtcon_v2 never collides with an in-flight DU waveform.
        // Interruptible: if a finger touch gesture is actively down, defer the
        // blocking refine pass so interactive taps/swipes are never stalled.
        if self.phase == LifecyclePhase::Active
            && self.pending_long_press.is_none()
            && let Some(refine) = self.first_screen_refine
            && now >= refine.deadline
        {
            self.first_screen_refine = None;
            self.runtime.backend_mut().wait_for_complete()?;
            self.runtime.backend_mut().present(&refine.plan)?;
            self.notify_ui_rendered_over_ink(&refine.plan)?;
            plans.push(refine.plan);
        }

        // 1. Due InkFastPath GL16 refine pass (bridged onto monotonic `Instant`).
        if self.phase == LifecyclePhase::Active
            && let Some((deadline, due_ms)) = self.ink_refine_at
            && now >= deadline
        {
            self.ink_refine_at = None;
            let ink_allowed = self
                .ink_enabled_gate
                .as_ref()
                .is_none_or(|gate| gate(self.runtime.app()));
            if ink_allowed && let Some(ink) = self.ink_fast_path.as_mut() {
                let refine_req = {
                    let mut surface = self.runtime.backend_mut().surface_mut();
                    ink.poll_refine(due_ms, &mut surface, self.ink_clean_snapshot.as_deref())
                };
                if let Some(req) = refine_req {
                    let region = req.to_damage_region();
                    self.runtime.backend_mut().present_direct_region(&region)?;
                }
            }
        }

        // 2. Due live timer-driven LongPress while finger is still held stationary.
        if self.phase == LifecyclePhase::Active
            && let Some(lp) = self.pending_long_press
            && now >= lp.deadline
        {
            self.pending_long_press = None;
            self.long_press_fired = true;
            if let Some(plan) = self.runtime.handle_touch(TouchEvent::Up {
                x: lp.last_x,
                y: lp.last_y,
                time_ms: lp.start_time_ms.saturating_add(LONG_PRESS_MS),
            })? {
                self.sync_runtime_side_effects(now);
                if !plan.is_empty() {
                    self.notify_ui_rendered_over_ink(&plan)?;
                    plans.push(plan);
                }
            }
            if self.runtime.should_quit() {
                self.phase = LifecyclePhase::Exiting;
                return Ok(plans);
            }
        }

        // 3. Due application timers.
        let due = self.timers.drain_due(now);
        plans.reserve(due.len());
        for action in due {
            if self.phase != LifecyclePhase::Active {
                break;
            }
            let plan = self.runtime.dispatch(action)?;
            self.sync_runtime_side_effects(now);
            if !plan.is_empty() {
                self.track_silent_refine(&plan, now, FAST_UI_REFINE_DELAY_MS);
                self.notify_ui_rendered_over_ink(&plan)?;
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
                self.wait_display_ready = msg.wait_display();
                if !self.wait_display_ready {
                    self.display_ready_received = true;
                }
                if msg.has_snapshot() {
                    self.apply_snapshot_geometry(msg);
                }
                Ok(None)
            }
            IpcMsgType::DisplayReady => {
                self.display_ready_received = true;
                Ok(None)
            }
            IpcMsgType::SleepReq => {
                self.phase = LifecyclePhase::Sleeping;
                self.palm_rejection.reset();
                self.pending_long_press = None;
                self.long_press_fired = false;
                self.ink_refine_at = None;
                self.first_screen_refine = None;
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
                self.pending_long_press = None;
                self.long_press_fired = false;
                self.ink_refine_at = None;
                self.first_screen_refine = None;
                self.runtime.cancel_touch();
                let plan = self.runtime.force_full_repaint()?;
                self.notify_ui_rendered_over_ink(&plan)?;
                Ok(Some(IpcMessage::wake_ack(msg.generation, msg.cycle, true)))
            }
            IpcMsgType::LifecycleReady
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
                let _ = self.handle_touch_at(te, now)?;
                Ok(None)
            }
            HardwareEvent::Stylus(se) => {
                self.handle_stylus_at(se, now)?;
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

    /// Baseline portrait direction at the moment `/dev/fb0` ownership began
    /// (launch or post-wake), where `Rotation::Deg0` is upright for the user.
    #[inline]
    pub const fn baseline_portrait(&self) -> Option<NativePortraitOrientation> {
        self.baseline_portrait
    }

    /// Current physical holding portrait orientation (`Up` / `Down`), if known.
    #[inline]
    pub const fn current_portrait(&self) -> Option<NativePortraitOrientation> {
        self.current_portrait
    }

    /// Rotation applied when mapping raw evdev touch and stylus coordinates
    /// into upright logical UI coordinates.
    ///
    /// On Kindle hardware with an accelerometer (e.g. Scribe), the raw touch
    /// (`pt_mt`) and EMR stylus (`WacomDigitizer`) digitizers are physically
    /// fixed to the panel's `Up` (`0°`) orientation and do NOT rotate with
    /// `/dev/fb0/rotate` (`scanout`). Therefore input mapping depends strictly
    /// on the current physical holding orientation (`Up -> Deg0`,
    /// `Down -> Deg180`), independent of the framebuffer's `scanout` baseline.
    /// Fixed-orientation devices without a portrait sensor (`current_portrait
    /// == None`, e.g. KPW6) fall back to the display backend rotation.
    #[inline]
    pub fn input_rotation(&self) -> Rotation {
        match self.current_portrait {
            Some(NativePortraitOrientation::Up) => Rotation::Deg0,
            Some(NativePortraitOrientation::Down) => Rotation::Deg180,
            None => self.runtime.backend().geometry().rotation,
        }
    }

    /// Surface geometry with `rotation` set to [`Self::input_rotation`] for
    /// decoding raw touch and stylus coordinates into upright logical UI space.
    #[inline]
    pub fn input_geometry(&self) -> SurfaceGeometry {
        let mut geom = self.runtime.backend().geometry();
        geom.rotation = self.input_rotation();
        geom
    }

    /// Seed the baseline portrait orientation if `HelloSnapshot` / `WakeReq`
    /// did not supply one (e.g. standalone launch without supervisor IPC).
    pub fn seed_baseline_portrait(&mut self, dir: NativePortraitOrientation) {
        if self.baseline_portrait.is_none() {
            self.baseline_portrait = Some(dir);
            self.current_portrait = Some(dir);
        }
    }

    /// Apply a live portrait orientation change reported by the device's
    /// accelerometer while the app owns `/dev/fb0`.
    ///
    /// Strictly portrait-only: flips between `Rotation::Deg0` (matching the
    /// hardware-rotated `/dev/fb0` baseline) and `Rotation::Deg180` (upside-down
    /// relative to the baseline), triggering a clean full-panel repaint when
    /// the rotation actually changes.
    pub fn handle_portrait_orientation(
        &mut self,
        dir: NativePortraitOrientation,
    ) -> io::Result<Option<DamagePlan>> {
        if self.phase != LifecyclePhase::Active {
            return Ok(None);
        }
        let base = match self.baseline_portrait {
            Some(base) => base,
            None => {
                self.baseline_portrait = Some(dir);
                self.current_portrait = Some(dir);
                return Ok(None);
            }
        };
        self.current_portrait = Some(dir);
        let target = if dir == base {
            Rotation::Deg0
        } else {
            Rotation::Deg180
        };
        if self.runtime.backend().geometry().rotation == target {
            return Ok(None);
        }
        self.first_screen_refine = None;
        self.ink_refine_at = None;
        self.runtime.backend_mut().set_rotation(target);
        let plan = self.runtime.force_full_repaint()?;
        self.notify_ui_rendered_over_ink(&plan)?;
        Ok(Some(plan))
    }

    fn apply_snapshot_geometry(&mut self, msg: &IpcMessage) {
        // Portrait-only UI contract: Kindle's `winmgr` / EPDC driver already
        // applies hardware scanout rotation (`fb0/rotate`) for both upright
        // (`U`) and upside-down (`D`) portrait before handing `/dev/fb0` over.
        // Software renders upright (`Deg0`) at launch/wake and records the
        // baseline direction so live 180-degree flips relative to it toggle
        // between `Deg0` and `Deg180`.
        if let Some(SnapshotPortrait::Direction(dir)) = msg.portrait() {
            self.baseline_portrait = Some(dir);
            self.current_portrait = Some(dir);
        }
        let backend = self.runtime.backend_mut();
        backend.set_rotation(Rotation::Deg0);
        match msg.epdc() {
            SnapshotEpdc::Y8 => backend.set_inverted_gray8(false),
            SnapshotEpdc::Y8Inv => backend.set_inverted_gray8(true),
            SnapshotEpdc::None | SnapshotEpdc::Framebuffer => {}
        }
        let cur_theme = *self.runtime.theme();
        if cur_theme.landscape {
            self.runtime.set_theme(ThemeMetrics::for_profile_oriented(
                cur_theme.profile,
                false,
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
    use kindle_hw::supervisor_sock::{
        IpcMessage, ReceivedFds, RecvFdsOutcome, SupervisorSockEndpoint,
    };
    use kindle_hw::wake_pipe::TouchPreemptGuard;

    use super::*;
    use crate::font::FontRegistry;
    use crate::runtime::KindleFbBackend;
    use crate::stylus::{
        ABS_DISTANCE, ABS_PRESSURE, ABS_TILT_X, ABS_TILT_Y, EvdevStylusDecoder, StylusCalibration,
        StylusEvent,
    };

    const DISPLAY_READY_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
    const INITIAL_HELLO_RECV_TIMEOUT: Duration = Duration::from_millis(500);

    /// `_IOW('E', 0x90, int)` — exclusive evdev grab so Xorg cannot steal touch input.
    const EVIOCGRAB: libc::c_ulong = 0x4004_4590;

    fn try_grab_evdev(fd: RawFd, grab: bool) {
        let val: libc::c_int = i32::from(grab);
        // SAFETY: Best-effort EVIOCGRAB ioctl on an open evdev file descriptor.
        let _ = unsafe { libc::ioctl(fd, EVIOCGRAB as _, val) };
    }

    fn configure_evdev_fd(fd: RawFd) -> io::Result<()> {
        // SAFETY: `fcntl(F_GETFL/F_SETFL)` and `F_GETFD/F_SETFD` on an open fd.
        let fl = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if fl < 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let fdfl = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if fdfl < 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { libc::fcntl(fd, libc::F_SETFD, fdfl | libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn resolve_fd_path(fd: RawFd, fallback: &str) -> PathBuf {
        std::fs::read_link(format!("/proc/self/fd/{fd}")).unwrap_or_else(|_| PathBuf::from(fallback))
    }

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
                        try_grab_evdev(file.as_raw_fd(), true);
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
            try_grab_evdev(file.as_raw_fd(), true);
            let cal = probe_calibration(file.as_raw_fd(), fallback_fb_w, fallback_fb_h);
            Ok(Self {
                file,
                device_path: path.to_path_buf(),
                decoder: EvdevTouchDecoder::new(cal),
            })
        }

        /// Adopt a pre-opened touchscreen descriptor received via `KIPC` v2 `SCM_RIGHTS`.
        pub fn from_fd(fd: OwnedFd, screen_w: u32, screen_h: u32) -> io::Result<Self> {
            configure_evdev_fd(fd.as_raw_fd())?;
            let device_path = resolve_fd_path(fd.as_raw_fd(), "<scm-rights-touch>");
            let file = File::from(fd);
            try_grab_evdev(file.as_raw_fd(), true);
            let cal = probe_calibration(file.as_raw_fd(), screen_w, screen_h);
            Ok(Self {
                file,
                device_path,
                decoder: EvdevTouchDecoder::new(cal),
            })
        }

        /// Replace the underlying descriptor with a freshly re-probed `SCM_RIGHTS`
        /// descriptor (e.g. delivered alongside `WakeReq`) and reset decoder state.
        pub fn replace_fd(&mut self, fd: OwnedFd, screen_w: u32, screen_h: u32) -> io::Result<()> {
            try_grab_evdev(self.file.as_raw_fd(), false);
            configure_evdev_fd(fd.as_raw_fd())?;
            let device_path = resolve_fd_path(fd.as_raw_fd(), "<scm-rights-touch>");
            let file = File::from(fd);
            try_grab_evdev(file.as_raw_fd(), true);
            let cal = probe_calibration(file.as_raw_fd(), screen_w, screen_h);
            self.file = file;
            self.device_path = device_path;
            self.decoder.set_calibration(cal);
            self.decoder.reset();
            Ok(())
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

    impl Drop for EvdevTouchReader {
        fn drop(&mut self) {
            try_grab_evdev(self.file.as_raw_fd(), false);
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

        /// Adopt a pre-opened EMR stylus descriptor received via `KIPC` v2
        /// `SCM_RIGHTS`, probing its `EVIOCGABS` bounds with fallback screen dimensions.
        pub fn from_fd(fd: OwnedFd, fallback_fb_w: u32, fallback_fb_h: u32) -> io::Result<Self> {
            configure_evdev_fd(fd.as_raw_fd())?;
            let device_path = resolve_fd_path(fd.as_raw_fd(), "<scm-rights-stylus>");
            let file = File::from(fd);
            let cal = probe_stylus_calibration(file.as_raw_fd(), fallback_fb_w, fallback_fb_h);
            Ok(Self {
                file,
                device_path,
                decoder: EvdevStylusDecoder::new(cal),
            })
        }

        /// Adopt a pre-opened EMR stylus descriptor with an explicit [`StylusCalibration`].
        pub fn from_fd_with_calibration(
            fd: OwnedFd,
            calibration: StylusCalibration,
        ) -> io::Result<Self> {
            configure_evdev_fd(fd.as_raw_fd())?;
            let device_path = resolve_fd_path(fd.as_raw_fd(), "<scm-rights-stylus>");
            let file = File::from(fd);
            Ok(Self {
                file,
                device_path,
                decoder: EvdevStylusDecoder::new(calibration),
            })
        }

        /// Replace the underlying stylus descriptor with a freshly re-probed
        /// `SCM_RIGHTS` descriptor and reset decoder state.
        pub fn replace_fd(
            &mut self,
            fd: OwnedFd,
            fallback_fb_w: u32,
            fallback_fb_h: u32,
        ) -> io::Result<()> {
            configure_evdev_fd(fd.as_raw_fd())?;
            let device_path = resolve_fd_path(fd.as_raw_fd(), "<scm-rights-stylus>");
            let file = File::from(fd);
            let cal = probe_stylus_calibration(file.as_raw_fd(), fallback_fb_w, fallback_fb_h);
            self.file = file;
            self.device_path = device_path;
            self.decoder.set_calibration(cal);
            self.decoder.reset();
            Ok(())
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

    /// Raw kernel `struct input_event` layout using native `c_ulong` timestamps
    /// (16 bytes on ARM32, 24 bytes on x86_64, independent of musl 1.2 `time_t`).
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct KernelInputEvent {
        sec: libc::c_ulong,
        usec: libc::c_ulong,
        type_: u16,
        code: u16,
        value: i32,
    }

    /// Non-grabbing Linux `evdev` portrait accelerometer reader (`bma4xy_feature`
    /// on Kindle Scribe / `kx132`). Discovers only pressure-only (`ABS_PRESSURE`
    /// without `ABS_X` / `ABS_MT_POSITION_X`) nodes via sysfs, incurring zero
    /// device opens on devices without an accelerometer (e.g. KPW6).
    pub struct EvdevPortraitAccelReader {
        file: File,
        decoder: PortraitEventDecoder,
    }

    impl EvdevPortraitAccelReader {
        /// Discover the Kindle portrait accelerometer via sysfs `capabilities/abs`.
        pub fn discover() -> io::Result<Option<Self>> {
            let Some(snapshot) = EventSnapshot::capture(MetadataKind::AbsoluteAxes, 31) else {
                return Ok(None);
            };
            let pressure_only_mask: u64 = 1u64 << ABS_PRESSURE;
            for candidate in snapshot.entries() {
                let Some(axes) = candidate.axes() else {
                    continue;
                };
                if axes != pressure_only_mask {
                    continue;
                }
                if let Some(file) = candidate.open_checked()? {
                    return Ok(Some(Self {
                        file,
                        decoder: PortraitEventDecoder::new(),
                    }));
                }
            }
            Ok(None)
        }

        /// Query the current kernel `ABS_PRESSURE` state via `EVIOCGABS` without
        /// consuming queued events.
        pub fn query_current_pose(&self) -> Option<NativePortraitOrientation> {
            let info = ioctl_absinfo(self.file.as_raw_fd(), ABS_PRESSURE)?;
            decode_portrait_pressure(info.value)
        }

        /// Drain any buffered events (e.g. accrued during sleep) and reset decoder state.
        pub fn drain_stale(&mut self) {
            let mut raw_buf = [MaybeUninit::<KernelInputEvent>::uninit(); EVDEV_READ_BATCH];
            let byte_cap = EVDEV_READ_BATCH * size_of::<KernelInputEvent>();
            let fd = self.file.as_raw_fd();
            for _ in 0..16 {
                // SAFETY: `raw_buf` provides `byte_cap` writable bytes aligned for `KernelInputEvent`.
                let rc = unsafe { libc::read(fd, raw_buf.as_mut_ptr().cast(), byte_cap) };
                if rc <= 0 {
                    break;
                }
            }
            self.decoder.reset();
        }

        /// Non-blockingly drain queued accelerometer events and return the newest
        /// committed portrait orientation (recovering via `EVIOCGABS` after `SYN_DROPPED`).
        pub fn read_latest_pose(&mut self) -> io::Result<Option<NativePortraitOrientation>> {
            let mut raw_buf = [MaybeUninit::<KernelInputEvent>::uninit(); EVDEV_READ_BATCH];
            let byte_cap = EVDEV_READ_BATCH * size_of::<KernelInputEvent>();
            let fd = self.file.as_raw_fd();
            let mut latest: Option<NativePortraitOrientation> = None;

            for _ in 0..16 {
                // SAFETY: `raw_buf` provides `byte_cap` writable bytes aligned for `KernelInputEvent`.
                let rc = unsafe { libc::read(fd, raw_buf.as_mut_ptr().cast(), byte_cap) };
                if rc < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    if err.kind() == io::ErrorKind::WouldBlock {
                        break;
                    }
                    return Err(err);
                }
                if rc == 0 {
                    break;
                }
                let count = (rc as usize) / size_of::<KernelInputEvent>();
                for slot in &raw_buf[..count] {
                    // SAFETY: Kernel initialized the first `count` `KernelInputEvent` structs.
                    let ev = unsafe { slot.assume_init() };
                    let raw = RawEvdevEvent {
                        time_ms: (ev.sec as u64)
                            .saturating_mul(1000)
                            .saturating_add((ev.usec as u64) / 1000),
                        event_type: ev.type_,
                        code: ev.code,
                        value: ev.value,
                    };
                    if let Some(pose) = self.decoder.feed(raw) {
                        latest = Some(pose);
                    }
                }
                if count < EVDEV_READ_BATCH {
                    break;
                }
            }

            if self.decoder.needs_snapshot() {
                self.decoder.clear_needs_snapshot();
                if let Some(pose) = self.query_current_pose() {
                    latest = Some(pose);
                }
            }
            Ok(latest)
        }
    }

    impl AsRawFd for EvdevPortraitAccelReader {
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

    /// Pre-opened hardware handles initialized via [`open_hardware_with_supervisor`].
    pub struct KindleHardware {
        pub backend: KindleFbBackend,
        pub profile: DeviceProfile,
        pub touch: Option<EvdevTouchReader>,
        pub stylus: Option<EvdevStylusReader>,
        pub supervisor: Option<SupervisorSockEndpoint>,
        pub initial_hello: Option<IpcMessage>,
    }

    /// Connect to the supervisor `KIPC` v2 socket first, receive any initial
    /// `HelloSnapshot` with `SCM_RIGHTS` pre-opened device FDs (`fb0`, `touch`,
    /// `stylus`), adopt passed FDs via `from_fd` (falling back cleanly to
    /// `open`/`discover` only for FDs not passed), and resolve the canonical
    /// [`DeviceProfile`] via [`DeviceProfile::from_native_framebuffer`].
    pub fn open_hardware_with_supervisor(config: &KindleRunConfig) -> io::Result<KindleHardware> {
        let supervisor = SupervisorSockEndpoint::from_env()?;
        let mut initial_hello: Option<IpcMessage> = None;
        let mut received_fds = ReceivedFds::new();

        if let Some(sup) = &supervisor
            && let RecvFdsOutcome::Message { msg, fds } =
                sup.recv_fds_timeout(Some(INITIAL_HELLO_RECV_TIMEOUT))?
        {
            if msg.has_fds()
                && let Ok(typed) = ReceivedFds::from_slot_mask(msg.fd_mask(), fds)
            {
                received_fds = typed;
            }
            initial_hello = Some(msg);
        }

        let backend = match received_fds.take_fb0() {
            Some(fb_fd) => KindleFbBackend::from_fd(fb_fd, config.scale_factor)
                .or_else(|_| KindleFbBackend::open(config.scale_factor))?,
            None => KindleFbBackend::open(config.scale_factor)?,
        };
        let obs = backend.observation();
        let profile =
            DeviceProfile::from_native_framebuffer(obs.xres, obs.yres).unwrap_or_else(|| {
                if obs.xres.max(obs.yres) >= 2000 {
                    DeviceProfile::Scribe
                } else {
                    DeviceProfile::Paperwhite6
                }
            });

        // Fast path: when standalone startup (without supervisor-passed input FDs)
        // has a resident `kindled` daemon running on `/tmp/kindled.sock` (or
        // `KINDLED_SOCKET`), query its cached `HW_SNAPSHOT` in < 0.2 ms to skip
        // scanning `/sys/class/input/event*` on every cold launch.
        let need_touch_disc =
            config.touch_device_override.is_none() && received_fds.touch.is_none();
        let need_stylus_disc =
            config.stylus_device_override.is_none() && received_fds.stylus.is_none();
        let kindled_snap = if need_touch_disc || need_stylus_disc {
            query_kindled_hw_snapshot()
        } else {
            None
        };

        let touch = match &config.touch_device_override {
            Some(path) => Some(EvdevTouchReader::open_path(path, obs.xres, obs.yres)?),
            None => match received_fds.take_touch() {
                Some(fd) => Some(EvdevTouchReader::from_fd(fd, obs.xres, obs.yres)?),
                None => match kindled_snap.as_ref().and_then(|s| s.touch_path.as_deref()) {
                    Some(path) => match EvdevTouchReader::open_path(path, obs.xres, obs.yres) {
                        Ok(r) => Some(r),
                        Err(_) => EvdevTouchReader::discover(obs.xres, obs.yres)?,
                    },
                    None => EvdevTouchReader::discover(obs.xres, obs.yres)?,
                },
            },
        };

        let stylus = match &config.stylus_device_override {
            Some(path) => Some(EvdevStylusReader::open_path(path, obs.xres, obs.yres)?),
            None => match received_fds.take_stylus() {
                Some(fd) => Some(EvdevStylusReader::from_fd(fd, obs.xres, obs.yres)?),
                None => match kindled_snap.as_ref().and_then(|s| s.stylus_path.as_deref()) {
                    Some(path) => match EvdevStylusReader::open_path(path, obs.xres, obs.yres) {
                        Ok(r) => Some(r),
                        Err(_) => EvdevStylusReader::discover(obs.xres, obs.yres)?,
                    },
                    None => {
                        // When `kindled` answered `stylus=none`, we already know
                        // the device has no EMR stylus (e.g. KPW6) and can skip
                        // scanning `/sys/class/input`.
                        if kindled_snap.is_some() {
                            None
                        } else {
                            EvdevStylusReader::discover(obs.xres, obs.yres)?
                        }
                    }
                },
            },
        };

        Ok(KindleHardware {
            backend,
            profile,
            touch,
            stylus,
            supervisor,
            initial_hello,
        })
    }

    /// Cached hardware topology returned by the resident `kindled` daemon (`HW_SNAPSHOT`).
    #[derive(Clone, Debug, Eq, PartialEq)]
    pub struct KindledHwSnapshot {
        pub touch_path: Option<String>,
        pub stylus_path: Option<String>,
        pub fb_saved: bool,
        pub fb_grayscale: u32,
        pub fb_rotate: u32,
    }

    fn kindled_socket_path() -> String {
        std::env::var("KINDLED_SOCKET")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/tmp/kindled.sock".to_owned())
    }

    fn kindled_roundtrip(socket_path: &str, cmd: &str) -> Option<String> {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;

        let mut stream = UnixStream::connect(socket_path).ok()?;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(30)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(30)));
        stream.write_all(cmd.as_bytes()).ok()?;
        stream.write_all(b"\n").ok()?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let n = reader.read_line(&mut line).ok()?;
        if n == 0 {
            return None;
        }
        Some(line.trim_end_matches(['\r', '\n']).to_owned())
    }

    /// Parse a single `HW_SNAPSHOT` response line from `kindled`.
    pub fn parse_kindled_hw_snapshot(resp: &str) -> Option<KindledHwSnapshot> {
        let rest = resp.strip_prefix("OK ")?;
        let mut snap = KindledHwSnapshot {
            touch_path: None,
            stylus_path: None,
            fb_saved: false,
            fb_grayscale: 0,
            fb_rotate: 0,
        };
        for token in rest.split_whitespace() {
            let Some((k, v)) = token.split_once('=') else {
                continue;
            };
            match k {
                "touch" if v != "none" && !v.is_empty() => snap.touch_path = Some(v.to_owned()),
                "stylus" if v != "none" && !v.is_empty() => snap.stylus_path = Some(v.to_owned()),
                "fb_saved" => snap.fb_saved = v == "1",
                "grayscale" => snap.fb_grayscale = v.parse().unwrap_or(0),
                "rotate" => snap.fb_rotate = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        Some(snap)
    }

    /// Query `HW_SNAPSHOT` from `kindled` at `socket_path` (returns `None` if unavailable).
    pub fn query_kindled_hw_snapshot_from(socket_path: &str) -> Option<KindledHwSnapshot> {
        let line = kindled_roundtrip(socket_path, "HW_SNAPSHOT")?;
        parse_kindled_hw_snapshot(&line)
    }

    /// Query `HW_SNAPSHOT` from the active `kindled` socket (`KINDLED_SOCKET` or `/tmp/kindled.sock`).
    pub fn query_kindled_hw_snapshot() -> Option<KindledHwSnapshot> {
        let sock = kindled_socket_path();
        query_kindled_hw_snapshot_from(&sock)
    }

    /// Send zero-subprocess `TOUCH_IDLE` keep-awake to resident `kindled`.
    pub fn kindled_touch_idle() -> bool {
        let sock = kindled_socket_path();
        kindled_roundtrip(&sock, "TOUCH_IDLE").is_some_and(|r| r.starts_with("OK"))
    }

    fn adopt_passed_input_fds(
        msg: &IpcMessage,
        raw_fds: Vec<OwnedFd>,
        obs_w: u32,
        obs_h: u32,
        touch: &mut Option<&mut EvdevTouchReader>,
        stylus: &mut Option<&mut EvdevStylusReader>,
        preempt: &TouchPreemptGuard,
    ) {
        if !msg.has_fds() || raw_fds.is_empty() {
            return;
        }
        let Ok(mut typed) = ReceivedFds::from_slot_mask(msg.fd_mask(), raw_fds) else {
            return;
        };
        if let (Some(fd), Some(reader)) = (typed.take_touch(), touch.as_deref_mut())
            && reader.replace_fd(fd, obs_w, obs_h).is_ok()
        {
            preempt.set_active_fd(Some(reader.as_raw_fd()));
        }
        if let (Some(fd), Some(reader)) = (typed.take_stylus(), stylus.as_deref_mut()) {
            let _ = reader.replace_fd(fd, obs_w, obs_h);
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
        let obs = core.runtime().backend().observation();
        let preempt = TouchPreemptGuard::new();
        preempt.set_active_fd(touch.as_deref().map(AsRawFd::as_raw_fd));
        let mut prepared_initial: Option<PreparedFrame> = None;

        if let Some(sup) = supervisor {
            // Drain any initial queued supervisor frames (`HelloSnapshot` / `DisplayReady`)
            // while adopting any `SCM_RIGHTS` input FDs cleanly.
            loop {
                match sup.recv_fds_timeout(Some(Duration::ZERO))? {
                    RecvFdsOutcome::Message { msg, fds } => {
                        adopt_passed_input_fds(
                            &msg,
                            fds,
                            obs.xres,
                            obs.yres,
                            &mut touch,
                            &mut stylus,
                            &preempt,
                        );
                        if let Some(reply) = core.handle_supervisor_message(&msg)? {
                            sup.send(&reply)?;
                        }
                    }
                    RecvFdsOutcome::PeerClosed => {
                        core.request_quit();
                        break;
                    }
                    RecvFdsOutcome::Timeout => break,
                }
            }

            if !core.should_quit() {
                // Announce lifecycle readiness to supervisor (app never sends DISPLAY_READY).
                sup.send(&IpcMessage::lifecycle_ready(
                    core.supervisor_generation(),
                    true,
                ))?;

                // When `wait_display_ready` was signaled in `HelloSnapshot`, pre-build
                // layout and CPU shadow rasterization before `DISPLAY_READY` arrives so
                // only the final hardware present waits on `DISPLAY_READY`.
                if core.wait_display_ready() && !core.is_display_ready() {
                    prepared_initial = Some(core.prepare_initial_frame());
                    let deadline = Instant::now() + DISPLAY_READY_WAIT_TIMEOUT;
                    while !core.is_display_ready() && !core.should_quit() {
                        let rem = deadline.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            break;
                        }
                        match sup.recv_fds_timeout(Some(rem))? {
                            RecvFdsOutcome::Message { msg, fds } => {
                                adopt_passed_input_fds(
                                    &msg,
                                    fds,
                                    obs.xres,
                                    obs.yres,
                                    &mut touch,
                                    &mut stylus,
                                    &preempt,
                                );
                                if let Some(reply) = core.handle_supervisor_message(&msg)? {
                                    sup.send(&reply)?;
                                }
                            }
                            RecvFdsOutcome::PeerClosed => {
                                core.request_quit();
                                break;
                            }
                            RecvFdsOutcome::Timeout => break,
                        }
                    }
                }
            }
        }

        if !core.should_quit() {
            let _ = match prepared_initial {
                Some(prepared) => core.commit_initial_frame(prepared)?,
                None => core.render_initial_frame()?,
            };
        }

        // Discover the optional portrait accelerometer AFTER first-screen commit
        // so cold launch latency is untouched (zero opens on KPW6).
        let mut portrait_accel = if !core.should_quit() {
            EvdevPortraitAccelReader::discover().ok().flatten()
        } else {
            None
        };
        if core.baseline_portrait().is_none()
            && let Some(accel) = portrait_accel.as_ref()
        {
            let fallback_base = accel.query_current_pose().or(match obs.rotation {
                3 => Some(NativePortraitOrientation::Up),
                1 => Some(NativePortraitOrientation::Down),
                _ => None,
            });
            if let Some(dir) = fallback_base {
                core.seed_baseline_portrait(dir);
            }
        }

        let mut touch_events: Vec<TouchEvent> = Vec::with_capacity(EVDEV_READ_BATCH);
        let mut stylus_events: Vec<StylusEvent> = Vec::with_capacity(EVDEV_READ_BATCH);

        while !core.should_quit() {
            let mut pfds = [libc::pollfd {
                fd: -1,
                events: 0,
                revents: 0,
            }; 5];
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

            let accel_slot = if core.phase() == LifecyclePhase::Active
                && let Some(reader) = portrait_accel.as_ref()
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
                    match sup.recv_fds_timeout(Some(Duration::ZERO))? {
                        RecvFdsOutcome::Message { msg, fds } => {
                            let is_wake = msg.msg_type == IpcMsgType::WakeReq;
                            adopt_passed_input_fds(
                                &msg,
                                fds,
                                obs.xres,
                                obs.yres,
                                &mut touch,
                                &mut stylus,
                                &preempt,
                            );
                            if let Some(reply) = core.handle_supervisor_message(&msg)? {
                                sup.send(&reply)?;
                            }
                            if is_wake && let Some(accel) = portrait_accel.as_mut() {
                                accel.drain_stale();
                                if core.baseline_portrait().is_none()
                                    && let Some(dir) = accel.query_current_pose()
                                {
                                    core.seed_baseline_portrait(dir);
                                }
                            }
                        }
                        RecvFdsOutcome::PeerClosed => {
                            core.request_quit();
                            break;
                        }
                        RecvFdsOutcome::Timeout => break,
                    }
                }
            }

            if (pfds[wake_slot].revents & libc::POLLIN) != 0 {
                let _ = core.drain_proxy_actions()?;
            }

            if let (Some(accel), Some(slot)) = (portrait_accel.as_mut(), accel_slot)
                && (pfds[slot].revents & libc::POLLIN) != 0
                && let Ok(Some(dir)) = accel.read_latest_pose()
                && core.handle_portrait_orientation(dir)?.is_some()
            {
                // Drop any in-flight bezel contact from gripping the device
                // during the 180-degree rotation so it cannot fire a stray tap.
                if let Some(reader) = touch.as_deref_mut() {
                    reader.reset();
                }
                if let Some(reader) = stylus.as_deref_mut() {
                    reader.reset();
                }
            }

            // Drain EMR stylus BEFORE capacitive touch so palm rejection updates
            // immediately when pen hover and palm contact arrive in the same wakeup.
            // Both digitizers use `core.input_geometry()` (`holding` orientation),
            // which stays aligned even when `/dev/fb0` scanout started in `Down`.
            if let (Some(reader), Some(slot)) = (stylus.as_deref_mut(), stylus_slot)
                && (pfds[slot].revents & libc::POLLIN) != 0
            {
                stylus_events.clear();
                let geom = core.input_geometry();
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
                let geom = core.input_geometry();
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
                let _ = core.frontlight_mut().poll_replies();
                let _ = core.frontlight_mut().flush_pending();
            }
        }

        preempt.set_active_fd(None);
        let _ = core.frontlight_mut().stop(Duration::from_millis(500));
        if let Some(sup) = supervisor {
            let _ = sup.send(&core.build_ordinary_exit());
        }
        Ok(())
    }

    /// Convenience entrypoint connecting to `KINDLE_SUP_IPC_FD` first to adopt
    /// `SCM_RIGHTS` pre-opened `/dev/fb0`, touch, and stylus FDs (falling back
    /// cleanly to direct open/discovery), attaching [`SysfsFrontlightBackend`]
    /// when available, handing an [`AppProxy`] to `on_start`, and running the
    /// native event loop.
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
        let mut hw = open_hardware_with_supervisor(&config)?;
        let theme = ThemeMetrics::for_profile_oriented(hw.profile, false, config.dark_surface);
        let runtime = EinkRuntime::new(app, hw.backend, theme)
            .with_fonts(fonts)
            .with_refresh_policy(config.refresh_policy);

        let mut core = EventLoopCore::new(runtime)?;
        if hw.profile.has_frontlight()
            && let Some(sysfs_fl) = SysfsFrontlightBackend::discover()
        {
            let sys_caps = sysfs_fl.capabilities();
            let caps = LightCapabilities {
                brightness: hw.profile.has_frontlight() && sys_caps.brightness,
                warmth: hw.profile.has_warmth() && sys_caps.warmth,
            };
            if let Ok(mut fl) = FrontlightControl::with_worker(caps, Arc::new(sysfs_fl)) {
                let _ = fl.request_query();
                core = core.with_frontlight(fl);
            }
        }
        if let Some(hello) = &hw.initial_hello {
            let _ = core.handle_supervisor_message(hello)?;
        }
        on_start(core.proxy());

        run_kindle_event_loop_with_stylus(
            &mut core,
            hw.touch.as_mut(),
            hw.stylus.as_mut(),
            hw.supervisor.as_ref(),
        )
    }
}

#[cfg(target_os = "linux")]
pub use linux_runner::{
    EvdevStylusReader, EvdevTouchReader, KindleHardware, KindleRunConfig, KindledHwSnapshot,
    kindled_touch_idle, libc_event_to_raw, open_hardware_with_supervisor,
    parse_kindled_hw_snapshot, query_kindled_hw_snapshot, query_kindled_hw_snapshot_from,
    run_kindle_app, run_kindle_event_loop, run_kindle_event_loop_with_stylus,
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
        SetLight(Option<u8>, Option<u8>),
        ScheduleDelayed(u64, u64),
        CancelDelayed(u64),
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
                TestAction::SetLight(b, w) => {
                    ctx.set_frontlight(b, w);
                }
                TestAction::ScheduleDelayed(id, delay_ms) => {
                    ctx.schedule_timer(
                        id,
                        Duration::from_millis(delay_ms),
                        TestAction::SetText(format!("Timer-{id}")),
                    );
                }
                TestAction::CancelDelayed(id) => {
                    ctx.cancel_timer(id);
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

        // 3. WakeReq updates portrait orientation (180 deg upside-down) + polarity (Y8Inv),
        // forces full repaint, keeps portrait-only UI (never landscape), and re-enables touch.
        let wake = IpcMessage::wake_req(
            9,
            3,
            Some((
                SnapshotEpdc::Y8Inv,
                SnapshotPortrait::Direction(NativePortraitOrientation::Down),
                3,
            )),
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
        assert_eq!(core.runtime().backend().geometry().rotation, Rotation::Deg0);
        assert!(core.runtime().backend().geometry().inverted_gray8);
        assert!(!core.runtime().theme().landscape);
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
    fn portrait_event_decoder_and_live_180_degree_flip_follow_baseline() {
        let mut dec = PortraitEventDecoder::new();
        assert_eq!(dec.feed(RawEvdevEvent::new(1, EV_ABS, crate::stylus::ABS_PRESSURE, 16)), None);
        assert_eq!(
            dec.feed(RawEvdevEvent::new(1, EV_SYN, SYN_REPORT, 0)),
            Some(NativePortraitOrientation::Down)
        );
        // Non-pose codes do not emit a direction.
        assert_eq!(dec.feed(RawEvdevEvent::new(2, EV_ABS, crate::stylus::ABS_PRESSURE, 99)), None);
        assert_eq!(dec.feed(RawEvdevEvent::new(2, EV_SYN, SYN_REPORT, 0)), None);
        // SYN_DROPPED flags needs_snapshot after next SYN_REPORT.
        assert_eq!(dec.feed(RawEvdevEvent::new(3, EV_SYN, SYN_DROPPED, 0)), None);
        assert_eq!(dec.feed(RawEvdevEvent::new(3, EV_SYN, SYN_REPORT, 0)), None);
        assert!(dec.needs_snapshot());
        dec.clear_needs_snapshot();
        assert_eq!(dec.feed(RawEvdevEvent::new(4, EV_ABS, crate::stylus::ABS_PRESSURE, 15)), None);
        assert_eq!(
            dec.feed(RawEvdevEvent::new(4, EV_SYN, SYN_REPORT, 0)),
            Some(NativePortraitOrientation::Up)
        );

        // Live 0 <-> 180 degree flips relative to `Up` baseline (scanout=Up).
        let mut core = make_core(RefreshPolicyConfig::default());
        core.seed_baseline_portrait(NativePortraitOrientation::Up);
        assert_eq!(core.runtime().backend().geometry().rotation, Rotation::Deg0);
        assert_eq!(core.input_geometry().rotation, Rotation::Deg0);

        // Same direction -> no-op.
        assert!(core.handle_portrait_orientation(NativePortraitOrientation::Up).unwrap().is_none());
        assert_eq!(core.runtime().backend().geometry().rotation, Rotation::Deg0);
        assert_eq!(core.input_geometry().rotation, Rotation::Deg0);

        // Flip to Down -> render=Deg180, input=Deg180, CleanFlash full repaint, stays portrait.
        let plan = core
            .handle_portrait_orientation(NativePortraitOrientation::Down)
            .unwrap()
            .expect("flip to Deg180 should repaint");
        assert!(plan.flashing);
        assert_eq!(core.runtime().backend().geometry().rotation, Rotation::Deg180);
        assert_eq!(core.input_geometry().rotation, Rotation::Deg180);
        assert!(!core.runtime().theme().landscape);

        // Flip back to Up -> render=Deg0, input=Deg0, CleanFlash full repaint.
        let plan_back = core
            .handle_portrait_orientation(NativePortraitOrientation::Up)
            .unwrap()
            .expect("flip back to Deg0 should repaint");
        assert!(plan_back.flashing);
        assert_eq!(core.runtime().backend().geometry().rotation, Rotation::Deg0);
        assert_eq!(core.input_geometry().rotation, Rotation::Deg0);

        // Starting from `Down` baseline (scanout=Down, fb0/rotate=1):
        // - holding=Down: render=Deg0 (fb0 already hardware-flipped), input=Deg180 (raw touch fixed to Up).
        // - holding=Up:   render=Deg180 (software-cancels fb0 flip), input=Deg0 (raw touch fixed to Up).
        let mut core_down = make_core(RefreshPolicyConfig::default());
        core_down.seed_baseline_portrait(NativePortraitOrientation::Down);
        assert_eq!(core_down.runtime().backend().geometry().rotation, Rotation::Deg0);
        assert_eq!(core_down.input_geometry().rotation, Rotation::Deg180);
        assert!(core_down.handle_portrait_orientation(NativePortraitOrientation::Down).unwrap().is_none());
        assert_eq!(core_down.runtime().backend().geometry().rotation, Rotation::Deg0);
        assert_eq!(core_down.input_geometry().rotation, Rotation::Deg180);
        assert!(core_down.handle_portrait_orientation(NativePortraitOrientation::Up).unwrap().is_some());
        assert_eq!(core_down.runtime().backend().geometry().rotation, Rotation::Deg180);
        assert_eq!(core_down.input_geometry().rotation, Rotation::Deg0);
        assert!(core_down.handle_portrait_orientation(NativePortraitOrientation::Down).unwrap().is_some());
        assert_eq!(core_down.runtime().backend().geometry().rotation, Rotation::Deg0);
        assert_eq!(core_down.input_geometry().rotation, Rotation::Deg180);
    }

    #[test]
    fn ink_enabled_gate_blocks_drawing_outside_reader_and_allows_when_enabled() {
        use std::sync::atomic::AtomicBool;
        use crate::stylus::{StylusSample, StylusTool};

        let gate_flag = Arc::new(AtomicBool::new(false));
        let gate_flag_clone = Arc::clone(&gate_flag);
        let mut core = make_core(RefreshPolicyConfig::default())
            .with_ink_enabled_gate(move |_| gate_flag_clone.load(Ordering::Relaxed));
        core.enable_ink_fast_path(InkFastPathConfig::default());
        core.render_initial_frame().unwrap();

        let mk = |x, y, t| StylusSample {
            x,
            y,
            pressure: 2048,
            max_pressure: 4096,
            tilt_x: 0,
            tilt_y: 0,
            distance: 0,
            tool: StylusTool::Pen,
            side_button: false,
            time_ms: t,
        };

        // Gate disabled (e.g. Shelf / Menu / EMR ink off): strokes MUST NOT draw.
        core.handle_stylus(StylusEvent::Down(mk(200, 200, 10))).unwrap();
        core.handle_stylus(StylusEvent::Move(mk(260, 260, 20))).unwrap();
        core.handle_stylus(StylusEvent::Up(mk(300, 300, 30))).unwrap();
        assert!(core.ink_fast_path().unwrap().strokes().is_empty());

        // Gate enabled (Reader with chrome hidden & EMR ink on): stroke records & draws.
        gate_flag.store(true, Ordering::Relaxed);
        core.handle_stylus(StylusEvent::Down(mk(200, 200, 100))).unwrap();
        core.handle_stylus(StylusEvent::Move(mk(260, 260, 110))).unwrap();
        core.handle_stylus(StylusEvent::Up(mk(300, 300, 120))).unwrap();
        assert_eq!(core.ink_fast_path().unwrap().strokes().len(), 1);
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

        // Type-B multi-touch stream: single-finger slot 0 Down -> Move -> Up.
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
        let single_mt_packets = [
            RawEvdevEvent::new(10, EV_ABS, ABS_MT_SLOT, 0),
            RawEvdevEvent::new(10, EV_ABS, ABS_MT_TRACKING_ID, 42),
            RawEvdevEvent::new(10, EV_ABS, ABS_MT_POSITION_X, 200),
            RawEvdevEvent::new(10, EV_ABS, ABS_MT_POSITION_Y, 400),
            RawEvdevEvent::new(10, EV_SYN, SYN_REPORT, 0),
            RawEvdevEvent::new(30, EV_ABS, ABS_MT_POSITION_X, 260),
            RawEvdevEvent::new(30, EV_ABS, ABS_MT_POSITION_Y, 420),
            RawEvdevEvent::new(30, EV_SYN, SYN_REPORT, 0),
            RawEvdevEvent::new(60, EV_ABS, ABS_MT_TRACKING_ID, -1),
            RawEvdevEvent::new(60, EV_SYN, SYN_REPORT, 0),
        ];
        for ev in single_mt_packets {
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

        // Two-finger Type-B multi-touch stream across slots 0 and 1 synthesizes
        // Pinch Start -> Update (2.0x) -> End and suppresses residual single-finger Up.
        out.clear();
        let pinch_packets = [
            // Finger 0 at logical (200, 400) -> raw (400, 800)
            RawEvdevEvent::new(100, EV_ABS, ABS_MT_SLOT, 0),
            RawEvdevEvent::new(100, EV_ABS, ABS_MT_TRACKING_ID, 10),
            RawEvdevEvent::new(100, EV_ABS, ABS_MT_POSITION_X, 400),
            RawEvdevEvent::new(100, EV_ABS, ABS_MT_POSITION_Y, 800),
            RawEvdevEvent::new(100, EV_SYN, SYN_REPORT, 0),
            // Finger 1 at logical (400, 400) -> raw (800, 800): initial dist = 200, center = (300, 400)
            RawEvdevEvent::new(110, EV_ABS, ABS_MT_SLOT, 1),
            RawEvdevEvent::new(110, EV_ABS, ABS_MT_TRACKING_ID, 11),
            RawEvdevEvent::new(110, EV_ABS, ABS_MT_POSITION_X, 800),
            RawEvdevEvent::new(110, EV_ABS, ABS_MT_POSITION_Y, 800),
            RawEvdevEvent::new(110, EV_SYN, SYN_REPORT, 0),
            // Spread fingers apart to logical (100, 400) and (500, 400): dist = 400 -> scale 2.0
            RawEvdevEvent::new(130, EV_ABS, ABS_MT_SLOT, 0),
            RawEvdevEvent::new(130, EV_ABS, ABS_MT_POSITION_X, 200),
            RawEvdevEvent::new(130, EV_ABS, ABS_MT_SLOT, 1),
            RawEvdevEvent::new(130, EV_ABS, ABS_MT_POSITION_X, 1000),
            RawEvdevEvent::new(130, EV_SYN, SYN_REPORT, 0),
            // Lift finger 1 -> Pinch End
            RawEvdevEvent::new(150, EV_ABS, ABS_MT_SLOT, 1),
            RawEvdevEvent::new(150, EV_ABS, ABS_MT_TRACKING_ID, -1),
            RawEvdevEvent::new(150, EV_SYN, SYN_REPORT, 0),
            // Lift finger 0 -> suppressed (no spurious single-finger Up)
            RawEvdevEvent::new(170, EV_ABS, ABS_MT_SLOT, 0),
            RawEvdevEvent::new(170, EV_ABS, ABS_MT_TRACKING_ID, -1),
            RawEvdevEvent::new(170, EV_SYN, SYN_REPORT, 0),
        ];
        for ev in pinch_packets {
            dec.feed(ev, geom0, &mut out);
        }
        assert_eq!(out.len(), 4);
        assert_eq!(
            out[0],
            TouchEvent::Down {
                x: 200,
                y: 400,
                time_ms: 100
            }
        );
        match out[1] {
            TouchEvent::Pinch {
                scale,
                center_x,
                center_y,
                phase,
                time_ms,
            } => {
                assert!((scale - 1.0).abs() < 1e-3);
                assert_eq!((center_x, center_y, phase, time_ms), (300, 400, PinchPhase::Start, 110));
            }
            other => panic!("expected Pinch Start, got {other:?}"),
        }
        match out[2] {
            TouchEvent::Pinch {
                scale,
                center_x,
                center_y,
                phase,
                time_ms,
            } => {
                assert!((scale - 2.0).abs() < 0.02, "expected scale ~2.0, got {scale}");
                assert_eq!((center_x, center_y, phase, time_ms), (300, 400, PinchPhase::Update, 130));
            }
            other => panic!("expected Pinch Update, got {other:?}"),
        }
        match out[3] {
            TouchEvent::Pinch {
                scale,
                phase,
                time_ms,
                ..
            } => {
                assert!((scale - 2.0).abs() < 0.02);
                assert_eq!((phase, time_ms), (PinchPhase::End, 150));
            }
            other => panic!("expected Pinch End, got {other:?}"),
        }
        assert_eq!(dec.active_slot_count(), 0);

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

    #[test]
    fn sysfs_frontlight_backend_discovers_scales_and_writes_channels() {
        let root = std::env::temp_dir().join(format!(
            "kindle-sysfs-fl-test-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let bl = root.join("bl");
        let warm = root.join("warm");
        std::fs::create_dir_all(&bl).unwrap();
        std::fs::create_dir_all(&warm).unwrap();
        std::fs::write(bl.join("brightness"), "128\n").unwrap();
        std::fs::write(bl.join("max_brightness"), "255\n").unwrap();
        std::fs::write(warm.join("brightness"), "6\n").unwrap();
        std::fs::write(warm.join("max_brightness"), "24\n").unwrap();

        let backend = SysfsFrontlightBackend::discover_in(&root).expect("discover sysfs fl");
        assert!(backend.capabilities().brightness);
        assert!(backend.capabilities().warmth);
        assert_eq!(backend.query(LightKind::Brightness).unwrap(), 12);
        assert_eq!(backend.query(LightKind::Warmth).unwrap(), 6);

        backend.set(LightKind::Brightness, 24).unwrap();
        backend.set(LightKind::Warmth, 18).unwrap();
        assert_eq!(std::fs::read_to_string(bl.join("brightness")).unwrap().trim(), "255");
        assert_eq!(std::fs::read_to_string(warm.join("brightness")).unwrap().trim(), "18");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn background_worker_fifo_wakes_proxy_and_cancels_previous_generation() {
        use std::sync::Barrier;

        let mut core = make_core(RefreshPolicyConfig::default());
        core.render_initial_frame().unwrap();

        let worker = BackgroundWorker::new(core.proxy(), 1, 8).unwrap();
        let entered = Arc::new(Barrier::new(2));
        let entered_worker = Arc::clone(&entered);
        let gate = Arc::new(Barrier::new(2));
        let gate_worker = Arc::clone(&gate);

        // Job 1 holds the single worker thread until released, then gets cancelled before completing.
        let tok1 = worker
            .submit(move |tok| {
                entered_worker.wait();
                gate_worker.wait();
                if tok.is_cancelled() {
                    return None;
                }
                Some(TestAction::SetText("Stale1".to_owned()))
            })
            .unwrap();

        // Wait until Job 1 is actively executing on the worker thread so it cannot be skipped
        // before `gate.wait()`.
        entered.wait();

        // Job 2 is queued behind Job 1 under the same stale generation.
        let tok2 = worker
            .submit(move |_tok| Some(TestAction::SetText("Stale2".to_owned())))
            .unwrap();

        // Advance generation and submit replacement Job 3.
        let tok3 = worker
            .submit_cancelling_previous(move |_tok| Some(TestAction::SetText("Fresh3".to_owned())))
            .unwrap();
        assert!(tok1.is_cancelled());
        assert!(tok2.is_cancelled());
        assert!(!tok3.is_cancelled());
        assert_eq!(tok3.generation(), 2);

        // Unblock worker thread so Job 1 sees cancellation, Job 2 is skipped, Job 3 completes.
        gate.wait();

        let mut pfd = libc::pollfd {
            fd: core.wake_read_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, 2000) };
        assert!(rc > 0);
        let plans = core.drain_proxy_actions().unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(core.runtime().app().label, "Fresh3");

        worker.shutdown();
    }

    #[test]
    fn event_loop_core_display_ready_and_ink_fast_path_monotonic_refine_bridge() {
        use std::cell::Cell;
        use std::rc::Rc;

        use crate::stylus::{StylusSample, StylusTool};

        let overlay_hits = Rc::new(Cell::new(0usize));
        let overlay_hits_cb = Rc::clone(&overlay_hits);

        let mut core = make_core(RefreshPolicyConfig::default()).with_ink_overlay_hook(
            move |_rt, ink, plan| {
                if !plan.is_empty() && !ink.strokes().is_empty() {
                    overlay_hits_cb.set(overlay_hits_cb.get() + 1);
                }
                Ok(())
            },
        );
        core.enable_ink_fast_path(InkFastPathConfig::default());

        // HelloSnapshot with wait_display = true keeps display_ready false until DisplayReady arrives.
        let hello = IpcMessage::hello_snapshot(
            3,
            SnapshotEpdc::Y8,
            SnapshotPortrait::Fixed,
            0,
            LaunchMode::Normal,
            true,
        );
        core.handle_supervisor_message(&hello).unwrap();
        assert!(core.wait_display_ready());
        assert!(!core.is_display_ready());

        core.handle_supervisor_message(&IpcMessage::display_ready(3))
            .unwrap();
        assert!(core.is_display_ready());
        core.render_initial_frame().unwrap();

        // Feed stylus stroke using realistic Linux Unix-epoch ms timestamps (far from Instant::now()).
        let epoch_ms: u64 = 1_796_800_000_000;
        let now = Instant::now();
        let pt = |x, y, pressure, dt| StylusSample {
            x,
            y,
            pressure,
            max_pressure: 4095,
            tool: StylusTool::Pen,
            time_ms: epoch_ms + dt,
            ..StylusSample::default()
        };

        core.handle_stylus_at(StylusEvent::Down(pt(120, 140, 2000, 0)), now)
            .unwrap();
        core.handle_stylus_at(StylusEvent::Move(pt(180, 160, 3000, 20)), now)
            .unwrap();
        core.handle_stylus_at(StylusEvent::Up(pt(220, 190, 0, 40)), now)
            .unwrap();

        // Refine deadline must be bridged cleanly to monotonic `now + 300ms`.
        assert_eq!(core.next_timeout_at(now), Some(Duration::from_millis(300)));
        core.poll_timers(now + Duration::from_millis(299)).unwrap();
        assert_eq!(
            core.next_timeout_at(now + Duration::from_millis(299)),
            Some(Duration::from_millis(1))
        );
        core.poll_timers(now + Duration::from_millis(300)).unwrap();
        assert_eq!(core.next_timeout_at(now + Duration::from_millis(300)), None);

        // UI re-render over ink triggers the ink overlay coherence hook.
        core.dispatch_action(TestAction::SetText("OverlayCheck".to_owned()))
            .unwrap();
        assert_eq!(overlay_hits.get(), 1);
    }

    #[test]
    fn event_loop_core_live_timer_driven_long_press_suppresses_duplicate_up() {
        let mut core = make_core(RefreshPolicyConfig::default());
        core.render_initial_frame().unwrap();

        let now = Instant::now();
        core.handle_touch_at(
            TouchEvent::Down {
                x: 200,
                y: 200,
                time_ms: 1000,
            },
            now,
        )
        .unwrap();
        assert_eq!(
            core.next_timeout_at(now),
            Some(Duration::from_millis(LONG_PRESS_MS))
        );
        assert_eq!(core.runtime().app().touch_count, 0);

        // Holding past LONG_PRESS_MS fires LongPress via poll_timers while finger is still down.
        let plans = core
            .poll_timers(now + Duration::from_millis(LONG_PRESS_MS))
            .unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(core.runtime().app().touch_count, 1);

        // Releasing finger later must NOT trigger a second gesture.
        let up = core
            .handle_touch_at(
                TouchEvent::Up {
                    x: 200,
                    y: 200,
                    time_ms: 1700,
                },
                now + Duration::from_millis(700),
            )
            .unwrap();
        assert!(up.is_none());
        assert_eq!(core.runtime().app().touch_count, 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn kindled_hw_snapshot_roundtrip_parses_cached_evdev_and_fb_paths() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;

        let sock_path = format!(
            "/tmp/kdk-kindled-rust-test-{}.sock",
            std::process::id()
        );
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).expect("bind test kindled sock");
        let srv = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept");
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut line = String::new();
            let _ = reader.read_line(&mut line);
            assert_eq!(line.trim(), "HW_SNAPSHOT");
            let _ = conn.write_all(
                b"OK touch=/dev/input/event2 stylus=/dev/input/event3 fb_saved=1 grayscale=1 rotate=1 xres=1860 yres=2480\n",
            );
        });

        let snap = query_kindled_hw_snapshot_from(&sock_path)
            .expect("query kindled HW_SNAPSHOT");
        assert_eq!(snap.touch_path.as_deref(), Some("/dev/input/event2"));
        assert_eq!(snap.stylus_path.as_deref(), Some("/dev/input/event3"));
        assert!(snap.fb_saved);
        assert_eq!(snap.fb_grayscale, 1);
        assert_eq!(snap.fb_rotate, 1);

        let _ = srv.join();
        let _ = std::fs::remove_file(&sock_path);
    }

    #[test]
    fn event_loop_core_drains_frontlight_and_timer_commands_from_app_context() {
        let mut core = make_core(RefreshPolicyConfig::default());
        core.render_initial_frame().unwrap();

        core.dispatch_action(TestAction::SetLight(Some(14), Some(9)))
            .unwrap();
        assert_eq!(core.frontlight().brightness(), 14);
        assert_eq!(core.frontlight().warmth(), 9);

        core.dispatch_action(TestAction::ScheduleDelayed(7, 50))
            .unwrap();
        core.dispatch_action(TestAction::ScheduleDelayed(8, 25))
            .unwrap();
        core.dispatch_action(TestAction::CancelDelayed(8)).unwrap();
        assert_eq!(core.timers().len(), 1);

        let plans = core
            .poll_timers(Instant::now() + Duration::from_millis(60))
            .unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(core.runtime().app().label, "Timer-7");
    }

    #[test]
    fn event_loop_core_disables_frontlight_for_scribe3_no_frontlight() {
        let profile = DeviceProfile::Scribe3NoFrontlight;
        let theme = ThemeMetrics::for_profile(profile, false);
        let backend = HeadlessBackend::new_for_profile(profile, Rotation::Deg0, false);
        let app = LoopTestApp {
            label: "Init".to_owned(),
            turns: 0,
            touch_count: 0,
        };
        let runtime = EinkRuntime::new(app, backend, theme);
        let core = EventLoopCore::new(runtime).unwrap();
        assert!(!core.frontlight().capabilities().brightness);
        assert!(!core.frontlight().capabilities().warmth);
    }

    #[test]
    fn fast_first_screen_auto_refines_text_in_gl16_after_180ms_and_prelayout_waits_for_commit() {
        let mut core = make_core(RefreshPolicyConfig::default())
            .with_initial_refresh_intent(RefreshIntent::FastFirstScreen { fast_text: true });
        let now = Instant::now();

        // Pre-building layout before DISPLAY_READY must NOT call backend.present().
        let prepared = core.prepare_initial_frame();
        assert!(core.runtime().backend().history().is_empty());
        assert_eq!(core.runtime().frame_count(), 0);
        assert!(!prepared.plan.is_empty());

        // Committing after DISPLAY_READY presents Frame #0 in fast DU with force_monochrome.
        let frame0 = core.commit_initial_frame_at(prepared, now).unwrap();
        assert_eq!(core.runtime().backend().history().len(), 1);
        assert_eq!(core.runtime().frame_count(), 1);
        assert_eq!(frame0.waveform, RefreshWaveform::Du);
        assert!(!frame0.flashing);
        assert_ne!(frame0.force_monochrome_mask, 0);

        // Silent GL16 refinement must be scheduled exactly 180 ms later.
        assert_eq!(
            core.next_timeout_at(now),
            Some(Duration::from_millis(FAST_FIRST_SCREEN_REFINE_DELAY_MS))
        );
        assert!(
            core.poll_timers(now + Duration::from_millis(FAST_FIRST_SCREEN_REFINE_DELAY_MS - 1))
                .unwrap()
                .is_empty()
        );
        let refine_plans = core
            .poll_timers(now + Duration::from_millis(FAST_FIRST_SCREEN_REFINE_DELAY_MS))
            .unwrap();
        assert_eq!(refine_plans.len(), 1);
        assert_eq!(refine_plans[0].waveform, RefreshWaveform::Gl16);
        assert!(!refine_plans[0].flashing);
        assert_eq!(core.runtime().backend().history().len(), 2);
        assert_eq!(
            core.next_timeout_at(now + Duration::from_millis(FAST_FIRST_SCREEN_REFINE_DELAY_MS)),
            None
        );
        core.runtime().backend().assert_du_updates_strictly_binary();
    }

    #[test]
    fn fast_ui_burst_debounces_and_merges_silent_gl16_refinement() {
        struct BurstApp {
            text: String,
        }
        #[derive(Clone)]
        enum BurstAct {
            Type(String),
        }
        impl EinkApp for BurstApp {
            type Action = BurstAct;
            fn update(&mut self, action: BurstAct, ctx: &mut AppContext<BurstAct>) {
                let BurstAct::Type(s) = action;
                self.text = s;
                ctx.request_refresh(RefreshIntent::FastUi);
            }
            fn view(&self, ui: &mut Ui<'_, BurstAct>) {
                let t = *ui.theme();
                ui.panel(
                    crate::types::LayoutStyle::fill(),
                    crate::types::BoxStyle::solid(t.palette.paper),
                    |ui| {
                        ui.text(
                            &self.text,
                            crate::types::TextStyle::new(t.title_size, t.palette.ink),
                        );
                    },
                );
            }
        }

        let backend = HeadlessBackend::new_kpw6();
        let theme = ThemeMetrics::for_profile(DeviceProfile::Paperwhite6, false);
        let rt = EinkRuntime::new(BurstApp { text: "A".into() }, backend, theme);
        let mut core = EventLoopCore::new(rt).unwrap();
        let t0 = Instant::now();
        let _ = core.render_initial_frame_at(t0).unwrap();

        // Rapid burst: 2 fast typing updates 80 ms apart stay on instant DU + debounce deadline.
        let p1 = core
            .dispatch_action_at(BurstAct::Type("AB".into()), t0 + Duration::from_millis(10))
            .unwrap();
        assert_eq!(p1.waveform, RefreshWaveform::Du);
        assert_ne!(p1.force_monochrome_mask, 0);

        let p2 = core
            .dispatch_action_at(BurstAct::Type("ABC".into()), t0 + Duration::from_millis(90))
            .unwrap();
        assert_eq!(p2.waveform, RefreshWaveform::Du);
        assert_ne!(p2.force_monochrome_mask, 0);

        // At t0 + 90 + (FAST_UI_REFINE_DELAY_MS - 1): must NOT fire yet!
        assert!(
            core.poll_timers(t0 + Duration::from_millis(90 + FAST_UI_REFINE_DELAY_MS - 1))
                .unwrap()
                .is_empty()
        );
        // At t0 + 90 + FAST_UI_REFINE_DELAY_MS: fires ONE silent non-flashing GL16 refine pass
        // with `force_full_mask` set so MTK hwtcon_v2 unconditionally re-drives unchanged pixels!
        let refined = core
            .poll_timers(t0 + Duration::from_millis(90 + FAST_UI_REFINE_DELAY_MS))
            .unwrap();
        assert_eq!(refined.len(), 1);
        assert_eq!(refined[0].waveform, RefreshWaveform::Gl16);
        assert!(!refined[0].flashing);
        assert!(refined[0].region_force_full(0));
        core.runtime().backend().assert_du_updates_strictly_binary();
    }
}
