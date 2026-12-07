//! Unified Kindle frontlight brightness and warmth state machine and
//! serialized coalescing worker (extracted from WeRead + Aidoku).

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub const FRONTLIGHT_MAX_LEVEL: u8 = 24;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LightKind {
    Brightness,
    Warmth,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LightCapabilities {
    pub brightness: bool,
    pub warmth: bool,
}

impl LightCapabilities {
    /// Derive frontlight and warmth hardware capabilities from a Kindle device profile.
    pub fn from_profile(profile: &str) -> Self {
        if profile == "scribe3-nofrontlight" {
            Self {
                brightness: false,
                warmth: false,
            }
        } else {
            Self {
                brightness: true,
                warmth: true,
            }
        }
    }

    pub const fn supports(self, kind: LightKind) -> bool {
        match kind {
            LightKind::Brightness => self.brightness,
            LightKind::Warmth => self.warmth,
        }
    }
}

/// Clamp brightness or warmth into Kindle's `[0, 24]` hardware range.
#[inline]
pub const fn clamp_level(level: u8) -> u8 {
    if level > FRONTLIGHT_MAX_LEVEL {
        FRONTLIGHT_MAX_LEVEL
    } else {
        level
    }
}

/// Coalesces rapid frontlight slider drags and tracks deferred startup lighting
/// so initial lighting writes never stall Frame #1.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LightState {
    pub applied_brightness: Option<u8>,
    pub applied_warmth: Option<u8>,
    pub desired_brightness: Option<u8>,
    pub desired_warmth: Option<u8>,
    pub deferred_startup: Option<(u8, u8)>,
}

impl LightState {
    pub fn set_desired(&mut self, capabilities: LightCapabilities, kind: LightKind, level: u8) {
        if !capabilities.supports(kind) {
            return;
        }
        let clamped = clamp_level(level);
        match kind {
            LightKind::Brightness => self.desired_brightness = Some(clamped),
            LightKind::Warmth => self.desired_warmth = Some(clamped),
        }
    }

    pub fn stage_startup_lighting(&mut self, brightness: u8, warmth: u8) {
        self.deferred_startup = Some((clamp_level(brightness), clamp_level(warmth)));
    }

    /// Take the next changed desired `(kind, value)` to dispatch to hardware,
    /// coalescing multiple slider drags into one write.
    pub fn take_next_pending(&mut self) -> Option<(LightKind, u8)> {
        if let Some(target) = self.desired_brightness.take()
            && self.applied_brightness != Some(target)
        {
            return Some((LightKind::Brightness, target));
        }
        if let Some(target) = self.desired_warmth.take()
            && self.applied_warmth != Some(target)
        {
            return Some((LightKind::Warmth, target));
        }
        None
    }

    pub fn record_applied(&mut self, kind: LightKind, value: u8) {
        let clamped = clamp_level(value);
        match kind {
            LightKind::Brightness => self.applied_brightness = Some(clamped),
            LightKind::Warmth => self.applied_warmth = Some(clamped),
        }
    }
}

/// Hardware I/O abstraction implemented by each app's native frontlight bridge
/// (LIPC/D-Bus/sysfs or test fixture).
pub trait LightBackend: Send + Sync + 'static {
    fn query(&self, kind: LightKind) -> io::Result<u8>;
    fn set(&self, kind: LightKind, value: u8) -> io::Result<()>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LightRequest {
    Query { brightness: bool, warmth: bool },
    Set { kind: LightKind, value: u8 },
}

#[derive(Debug)]
pub struct LightReply {
    pub id: u64,
    pub result: LightResult,
}

#[derive(Debug)]
pub enum LightResult {
    Query {
        brightness: Option<io::Result<u8>>,
        warmth: Option<io::Result<u8>>,
    },
    Set {
        kind: LightKind,
        value: u8,
        result: io::Result<()>,
    },
}

enum Command {
    Request { id: u64, request: LightRequest },
    Stop,
}

struct WorkerCompletion(Sender<()>);

impl Drop for WorkerCompletion {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

/// Serialized async frontlight worker that never blocks the UI thread on LIPC
/// or sysfs I/O and guarantees bounded, panic-safe shutdown.
pub struct LightWorker {
    commands: Sender<Command>,
    replies: Receiver<LightReply>,
    finished: Receiver<()>,
    stopping: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LightWorker {
    pub fn spawn<B: LightBackend>(backend: Arc<B>, thread_name: &str) -> io::Result<Self> {
        let (commands, requests) = mpsc::channel();
        let (results, replies) = mpsc::channel();
        let (completed, finished) = mpsc::channel();
        let stopping = Arc::new(AtomicBool::new(false));
        let worker_stopping = stopping.clone();
        let thread = thread::Builder::new()
            .name(thread_name.to_owned())
            .spawn(move || {
                let _done = WorkerCompletion(completed);
                run_worker(&*backend, &requests, &results, &worker_stopping);
            })?;
        Ok(Self {
            commands,
            replies,
            finished,
            stopping,
            thread: Some(thread),
        })
    }

    pub fn send(&self, id: u64, request: LightRequest) -> io::Result<()> {
        if self.stopping.load(Ordering::Acquire) {
            return Err(io::Error::other("lighting worker has stopped"));
        }
        self.commands
            .send(Command::Request { id, request })
            .map_err(|_| io::Error::other("lighting worker channel closed"))
    }

    pub fn try_recv(&self) -> Result<LightReply, TryRecvError> {
        self.replies.try_recv()
    }

    /// Non-blocking reply poll that treats channel disconnect while stopping as
    /// `Ok(None)` instead of an error.
    pub fn try_recv_nonblocking(&self) -> io::Result<Option<LightReply>> {
        match self.replies.try_recv() {
            Ok(reply) => Ok(Some(reply)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                if self.stopping.load(Ordering::Acquire) {
                    Ok(None)
                } else {
                    Err(io::Error::other("lighting worker channel closed"))
                }
            }
        }
    }

    /// Signal the worker to stop without blocking; idempotent so repeated polls
    /// enqueue at most one `Command::Stop` message.
    pub fn request_stop(&self) {
        if !self.stopping.swap(true, Ordering::AcqRel) {
            let _ = self.commands.send(Command::Stop);
        }
    }

    pub fn stop(&mut self, timeout: Duration) -> io::Result<()> {
        self.request_stop();
        let Some(handle) = self.thread.as_ref() else {
            return Ok(());
        };
        let started = Instant::now();
        if !handle.is_finished() {
            match self.finished.recv_timeout(timeout) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "lighting worker did not stop before timeout",
                    ));
                }
            }
        }
        while !handle.is_finished() {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "lighting worker join timed out",
                ));
            }
            thread::sleep(remaining.min(Duration::from_millis(1)));
        }
        self.thread
            .take()
            .expect("worker handle present")
            .join()
            .map_err(|_| io::Error::other("lighting worker panicked"))
    }
}

impl Drop for LightWorker {
    fn drop(&mut self) {
        self.request_stop();
    }
}

fn run_worker<B: LightBackend>(
    backend: &B,
    requests: &Receiver<Command>,
    results: &Sender<LightReply>,
    stopping: &AtomicBool,
) {
    while let Ok(command) = requests.recv() {
        if stopping.load(Ordering::Acquire) {
            break;
        }
        let Command::Request { id, request } = command else {
            break;
        };
        let result = match request {
            LightRequest::Query { brightness, warmth } => {
                let b = brightness.then(|| backend.query(LightKind::Brightness));
                if stopping.load(Ordering::Acquire) {
                    break;
                }
                let w = warmth.then(|| backend.query(LightKind::Warmth));
                LightResult::Query {
                    brightness: b,
                    warmth: w,
                }
            }
            LightRequest::Set { kind, value } => {
                let clamped = clamp_level(value);
                LightResult::Set {
                    kind,
                    value: clamped,
                    result: backend.set(kind, clamped),
                }
            }
        };
        if stopping.load(Ordering::Acquire) {
            break;
        }
        if results.send(LightReply { id, result }).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeLight {
        brightness: Mutex<u8>,
        warmth: Mutex<u8>,
    }

    impl LightBackend for FakeLight {
        fn query(&self, kind: LightKind) -> io::Result<u8> {
            Ok(match kind {
                LightKind::Brightness => *self.brightness.lock().unwrap(),
                LightKind::Warmth => *self.warmth.lock().unwrap(),
            })
        }

        fn set(&self, kind: LightKind, value: u8) -> io::Result<()> {
            match kind {
                LightKind::Brightness => *self.brightness.lock().unwrap() = value,
                LightKind::Warmth => *self.warmth.lock().unwrap() = value,
            }
            Ok(())
        }
    }

    #[test]
    fn capabilities_and_slider_coalescing_clamp_and_deduplicate() {
        let no_fl = LightCapabilities::from_profile("scribe3-nofrontlight");
        assert!(!no_fl.brightness && !no_fl.warmth);

        let scribe = LightCapabilities::from_profile("scribe");
        let mut state = LightState::default();
        state.record_applied(LightKind::Brightness, 10);
        state.set_desired(scribe, LightKind::Brightness, 15);
        state.set_desired(scribe, LightKind::Brightness, 99); // clamped to 24
        assert_eq!(state.take_next_pending(), Some((LightKind::Brightness, 24)));
        assert_eq!(state.take_next_pending(), None);
    }

    #[test]
    fn light_worker_queries_sets_and_stops_cleanly() {
        let backend = Arc::new(FakeLight {
            brightness: Mutex::new(12),
            warmth: Mutex::new(6),
        });
        let mut worker = LightWorker::spawn(backend.clone(), "test-light").unwrap();
        worker.send(1, LightRequest::Set { kind: LightKind::Brightness, value: 30 }).unwrap();
        worker.send(2, LightRequest::Query { brightness: true, warmth: true }).unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut replies = Vec::new();
        while replies.len() < 2 && Instant::now() < deadline {
            match worker.try_recv() {
                Ok(r) => replies.push(r),
                Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(2)),
                Err(TryRecvError::Disconnected) => break,
            }
        }
        assert_eq!(replies.len(), 2);
        assert_eq!(*backend.brightness.lock().unwrap(), 24);
        worker.stop(Duration::from_secs(2)).unwrap();
        assert!(worker.try_recv_nonblocking().unwrap().is_none());
    }

    #[test]
    fn light_worker_request_stop_is_idempotent_and_cancels_mid_query() {
        use std::sync::atomic::AtomicUsize;

        struct BlockingLight {
            calls: AtomicUsize,
            entered: Sender<()>,
            release: Mutex<Option<Receiver<()>>>,
        }

        impl LightBackend for BlockingLight {
            fn query(&self, _kind: LightKind) -> io::Result<u8> {
                self.calls.fetch_add(1, Ordering::AcqRel);
                let _ = self.entered.send(());
                if let Some(rx) = self.release.lock().unwrap().take() {
                    let _ = rx.recv_timeout(Duration::from_secs(2));
                }
                Ok(10)
            }

            fn set(&self, _kind: LightKind, _value: u8) -> io::Result<()> {
                Ok(())
            }
        }

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let backend = Arc::new(BlockingLight {
            calls: AtomicUsize::new(0),
            entered: entered_tx,
            release: Mutex::new(Some(release_rx)),
        });

        let mut worker = LightWorker::spawn(backend.clone(), "test-light-cancel").unwrap();
        worker
            .send(1, LightRequest::Query { brightness: true, warmth: true })
            .unwrap();
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // Repeated zero-timeout stop polls must not block and must only enqueue one Stop.
        assert!(worker.stop(Duration::ZERO).is_err());
        assert!(worker.stop(Duration::ZERO).is_err());
        let _ = release_tx.send(());
        worker.stop(Duration::from_secs(2)).unwrap();
        // Warmth query should have been skipped because stopping was set mid-query.
        assert_eq!(backend.calls.load(Ordering::Acquire), 1);
    }
}
