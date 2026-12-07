//! Unified P0 Kindle supervisor IPC protocol, zero-thread async-signal-safe
//! [`SignalBridge`], and [`ManagedLifecycleController`] matching
//! `c/launcher/kindle_supervisor_runner.{h,c}`.
//!
//! All record files live inside the supervisor's dirfd-pinned `0700` lock
//! directory (`KINDLE_SUP_DIR`) using a single canonical space-delimited wire
//! format with no legacy fallbacks.

use std::ffi::CString;
use std::io;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use crate::orientation::{NativeOutputMode, NativePortraitOrientation};
use crate::powerd::{PrivateRecordDir, is_valid_hex_nonce, verify_launcher_ancestry};
use crate::sleep_runtime::{
    CoverProgress, DEFAULT_COVER_PRESENTATION_TIMEOUT, DEFAULT_RESUME_TIMEOUT,
    DEFAULT_SUSPEND_TIMEOUT, ManagedSleepCoordinator, SleepCoverRuntime, SleepPhase,
};
use crate::system::abort_own_outbound_tcp;

/* Canonical environment variables exported by `kindle_supervisor_run`. */
pub const ENV_SUP_DIR: &str = "KINDLE_SUP_DIR";
pub const ENV_SUP_GEN: &str = "KINDLE_SUP_GEN";
pub const ENV_SUP_NONCE: &str = "KINDLE_SUP_NONCE";
pub const ENV_SUP_MODE: &str = "KINDLE_SUP_MODE";
pub const ENV_SUP_WAIT_DISPLAY: &str = "KINDLE_SUP_WAIT_DISPLAY";

/* Canonical record file names inside `KINDLE_SUP_DIR`. */
pub const REC_PID: &str = "pid";
pub const REC_BIRTH: &str = "birth";
pub const REC_NONCE: &str = "nonce";
pub const REC_GENERATION: &str = "generation";
pub const REC_APP_PID: &str = "app-pid";
pub const REC_APP_BIRTH: &str = "app-birth";
pub const REC_NATIVE_SNAPSHOT: &str = "native-snapshot";
pub const REC_DISPLAY_READY: &str = "display-ready";
pub const REC_DISPLAY_FIFO: &str = "display-ready-signal";
pub const REC_LIFECYCLE_READY: &str = "lifecycle-ready";
pub const REC_SLEEP_REQUEST: &str = "sleep-request";
pub const REC_SLEEP_ACK: &str = "sleep-ack";
pub const REC_WAKE_SNAPSHOT: &str = "wake-snapshot";
pub const REC_WAKE_REQUEST: &str = "wake-request";
pub const REC_WAKE_ACK: &str = "wake-ack";
pub const REC_ORDINARY_EXIT: &str = "ordinary-exit";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LaunchMode {
    #[default]
    Normal,
    Resume,
    NativeReturn,
}

impl LaunchMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "normal" | "" => Some(Self::Normal),
            "resume" => Some(Self::Resume),
            "native-return" => Some(Self::NativeReturn),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Resume => "resume",
            Self::NativeReturn => "native-return",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotEpdc {
    None,
    Y8,
    Y8Inv,
    Framebuffer,
}

impl SnapshotEpdc {
    pub fn parse(token: &str) -> Option<Self> {
        match token {
            "NONE" => Some(Self::None),
            "Y8" => Some(Self::Y8),
            "Y8INV" => Some(Self::Y8Inv),
            "FRAMEBUFFER" => Some(Self::Framebuffer),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::Y8 => "Y8",
            Self::Y8Inv => "Y8INV",
            Self::Framebuffer => "FRAMEBUFFER",
        }
    }

    pub const fn to_output_mode(self) -> Option<NativeOutputMode> {
        match self {
            Self::Y8 => Some(NativeOutputMode::Y8),
            Self::Y8Inv => Some(NativeOutputMode::Y8Inv),
            Self::Framebuffer | Self::None => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SnapshotPortrait {
    None,
    Fixed,
    Calibrated,
    Direction(NativePortraitOrientation),
}

impl SnapshotPortrait {
    pub fn parse(token: &str) -> Option<Self> {
        match token {
            "NONE" => Some(Self::None),
            "FIXED" => Some(Self::Fixed),
            "CALIBRATED" => Some(Self::Calibrated),
            "U" => Some(Self::Direction(NativePortraitOrientation::Up)),
            "D" => Some(Self::Direction(NativePortraitOrientation::Down)),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::Fixed => "FIXED",
            Self::Calibrated => "CALIBRATED",
            Self::Direction(NativePortraitOrientation::Up) => "U",
            Self::Direction(NativePortraitOrientation::Down) => "D",
        }
    }
}

fn single_line(raw: &str) -> Option<&str> {
    let trimmed = raw.strip_suffix('\n').unwrap_or(raw);
    (!trimmed.is_empty() && !trimmed.contains(['\n', '\r'])).then_some(trimmed)
}

fn parse_pos_u64(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok().filter(|&v| v > 0)
}

fn parse_rot(s: &str) -> Option<u32> {
    if s.len() != 1 || !matches!(s.as_bytes()[0], b'0'..=b'3') {
        return None;
    }
    Some(u32::from(s.as_bytes()[0] - b'0'))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeSnapshotRecord {
    pub generation: u64,
    pub nonce: String,
    pub epdc: SnapshotEpdc,
    pub portrait: SnapshotPortrait,
    pub fb_rotate: u32,
}

impl NativeSnapshotRecord {
    pub fn parse(raw: &str) -> Option<Self> {
        let fields: Vec<&str> = single_line(raw)?.split(' ').collect();
        if fields.len() != 5 || !is_valid_hex_nonce(fields[1]) {
            return None;
        }
        Some(Self {
            generation: parse_pos_u64(fields[0])?,
            nonce: fields[1].to_owned(),
            epdc: SnapshotEpdc::parse(fields[2])?,
            portrait: SnapshotPortrait::parse(fields[3])?,
            fb_rotate: parse_rot(fields[4])?,
        })
    }

    pub fn format_line(&self) -> String {
        format!(
            "{} {} {} {} {}\n",
            self.generation,
            self.nonce,
            self.epdc.as_str(),
            self.portrait.as_str(),
            self.fb_rotate
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WakeSnapshotRecord {
    pub generation: u64,
    pub nonce: String,
    pub cycle: u64,
    pub epdc: SnapshotEpdc,
    pub portrait: SnapshotPortrait,
    pub fb_rotate: u32,
}

impl WakeSnapshotRecord {
    pub fn parse(raw: &str) -> Option<Self> {
        let fields: Vec<&str> = single_line(raw)?.split(' ').collect();
        if fields.len() != 6 || !is_valid_hex_nonce(fields[1]) {
            return None;
        }
        Some(Self {
            generation: parse_pos_u64(fields[0])?,
            nonce: fields[1].to_owned(),
            cycle: parse_pos_u64(fields[2])?,
            epdc: SnapshotEpdc::parse(fields[3])?,
            portrait: SnapshotPortrait::parse(fields[4])?,
            fb_rotate: parse_rot(fields[5])?,
        })
    }

    pub fn format_line(&self) -> String {
        format!(
            "{} {} {} {} {} {}\n",
            self.generation,
            self.nonce,
            self.cycle,
            self.epdc.as_str(),
            self.portrait.as_str(),
            self.fb_rotate
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SleepRequestRecord {
    pub generation: u64,
    pub nonce: String,
    pub cycle: u64,
    pub allow_cover: bool,
}

impl SleepRequestRecord {
    pub fn parse(raw: &str) -> Option<Self> {
        let fields: Vec<&str> = single_line(raw)?.split(' ').collect();
        if fields.len() != 4 || !is_valid_hex_nonce(fields[1]) {
            return None;
        }
        let allow_cover = match fields[3] {
            "0" => false,
            "1" => true,
            _ => return None,
        };
        Some(Self {
            generation: parse_pos_u64(fields[0])?,
            nonce: fields[1].to_owned(),
            cycle: parse_pos_u64(fields[2])?,
            allow_cover,
        })
    }

    pub fn format_line(&self) -> String {
        format!(
            "{} {} {} {}\n",
            self.generation,
            self.nonce,
            self.cycle,
            u8::from(self.allow_cover)
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SleepAckRecord {
    pub generation: u64,
    pub nonce: String,
    pub cycle: u64,
    pub cover_presented: bool,
    pub ok: bool,
}

impl SleepAckRecord {
    pub fn parse(raw: &str) -> Option<Self> {
        let fields: Vec<&str> = single_line(raw)?.split(' ').collect();
        if fields.len() != 5 || !is_valid_hex_nonce(fields[1]) {
            return None;
        }
        let cover_presented = match fields[3] {
            "0" => false,
            "1" => true,
            _ => return None,
        };
        let ok = match fields[4] {
            "ok" => true,
            "err" => false,
            _ => return None,
        };
        Some(Self {
            generation: parse_pos_u64(fields[0])?,
            nonce: fields[1].to_owned(),
            cycle: parse_pos_u64(fields[2])?,
            cover_presented,
            ok,
        })
    }

    pub fn format_line(&self) -> String {
        format!(
            "{} {} {} {} {}\n",
            self.generation,
            self.nonce,
            self.cycle,
            u8::from(self.cover_presented),
            if self.ok { "ok" } else { "err" }
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WakeRequestRecord {
    pub generation: u64,
    pub nonce: String,
    pub cycle: u64,
}

impl WakeRequestRecord {
    pub fn parse(raw: &str) -> Option<Self> {
        let fields: Vec<&str> = single_line(raw)?.split(' ').collect();
        if fields.len() != 3 || !is_valid_hex_nonce(fields[1]) {
            return None;
        }
        Some(Self {
            generation: parse_pos_u64(fields[0])?,
            nonce: fields[1].to_owned(),
            cycle: parse_pos_u64(fields[2])?,
        })
    }

    pub fn format_line(&self) -> String {
        format!("{} {} {}\n", self.generation, self.nonce, self.cycle)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WakeAckRecord {
    pub generation: u64,
    pub nonce: String,
    pub cycle: u64,
    pub ok: bool,
}

impl WakeAckRecord {
    pub fn parse(raw: &str) -> Option<Self> {
        let fields: Vec<&str> = single_line(raw)?.split(' ').collect();
        if fields.len() != 4 || !is_valid_hex_nonce(fields[1]) {
            return None;
        }
        let ok = match fields[3] {
            "ok" => true,
            "err" => false,
            _ => return None,
        };
        Some(Self {
            generation: parse_pos_u64(fields[0])?,
            nonce: fields[1].to_owned(),
            cycle: parse_pos_u64(fields[2])?,
            ok,
        })
    }

    pub fn format_line(&self) -> String {
        format!(
            "{} {} {} {}\n",
            self.generation,
            self.nonce,
            self.cycle,
            if self.ok { "ok" } else { "err" }
        )
    }
}

/// Authenticated handle to the supervisor's pinned `0700` lock directory.
pub struct SupervisorContext {
    dir_path: PathBuf,
    records: PrivateRecordDir,
    generation: u64,
    nonce: String,
    mode: LaunchMode,
    wait_display_ready: bool,
    supervisor_pid: u32,
}

impl SupervisorContext {
    /// Attach to an active `kindle_supervisor_run` session from environment
    /// variables (`KINDLE_SUP_DIR`, `KINDLE_SUP_GEN`, `KINDLE_SUP_NONCE`).
    /// Returns `Ok(None)` when `KINDLE_SUP_DIR` is unset (standalone run).
    pub fn from_env() -> io::Result<Option<Self>> {
        let Ok(dir_str) = std::env::var(ENV_SUP_DIR) else {
            return Ok(None);
        };
        if dir_str.is_empty() {
            return Ok(None);
        }
        let gen_str = std::env::var(ENV_SUP_GEN).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "missing KINDLE_SUP_GEN")
        })?;
        let nonce = std::env::var(ENV_SUP_NONCE).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "missing KINDLE_SUP_NONCE")
        })?;
        let mode = std::env::var(ENV_SUP_MODE)
            .ok()
            .and_then(|v| LaunchMode::parse(&v))
            .unwrap_or(LaunchMode::Normal);
        let wait_display_ready = std::env::var(ENV_SUP_WAIT_DISPLAY)
            .ok()
            .map(|v| v == "1")
            .unwrap_or(false);
        let generation = parse_pos_u64(&gen_str).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid KINDLE_SUP_GEN")
        })?;
        Self::open(
            Path::new(&dir_str),
            generation,
            &nonce,
            mode,
            wait_display_ready,
            true,
        )
        .map(Some)
    }

    /// Open and verify a supervisor lock directory explicitly (useful in tests
    /// with `verify_ancestry = false`).
    pub fn open(
        dir_path: &Path,
        generation: u64,
        nonce: &str,
        mode: LaunchMode,
        wait_display_ready: bool,
        verify_ancestry: bool,
    ) -> io::Result<Self> {
        if generation == 0 || !is_valid_hex_nonce(nonce) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid supervisor generation or nonce",
            ));
        }
        let records = PrivateRecordDir::open(dir_path)?;
        let stored_nonce = records
            .read_bounded_fd(REC_NONCE)?
            .and_then(|s| single_line(&s).map(str::to_owned))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "missing supervisor nonce")
            })?;
        if stored_nonce != nonce {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "supervisor nonce mismatch",
            ));
        }
        let pid_text = records
            .read_bounded_fd(REC_PID)?
            .and_then(|s| single_line(&s).map(str::to_owned))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing supervisor pid"))?;
        let supervisor_pid = pid_text
            .parse::<u32>()
            .ok()
            .filter(|&p| p > 1)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid supervisor pid")
            })?;

        if verify_ancestry && Path::new("/proc").is_dir() {
            let ok = verify_launcher_ancestry(std::process::id(), supervisor_pid);
            if !ok {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "process is not a descendant of the recorded supervisor pid",
                ));
            }
        }

        Ok(Self {
            dir_path: dir_path.to_path_buf(),
            records,
            generation,
            nonce: nonce.to_owned(),
            mode,
            wait_display_ready,
            supervisor_pid,
        })
    }

    pub fn dir_path(&self) -> &Path {
        &self.dir_path
    }

    pub const fn generation(&self) -> u64 {
        self.generation
    }

    pub fn nonce(&self) -> &str {
        &self.nonce
    }

    pub const fn mode(&self) -> LaunchMode {
        self.mode
    }

    pub const fn wait_display_ready_enabled(&self) -> bool {
        self.wait_display_ready
    }

    pub const fn supervisor_pid(&self) -> u32 {
        self.supervisor_pid
    }

    fn is_display_ready(&self) -> io::Result<bool> {
        let Some(raw) = self.records.read_bounded_fd(REC_DISPLAY_READY)? else {
            return Ok(false);
        };
        let expected = format!("{} {}", self.generation, self.nonce);
        Ok(single_line(&raw) == Some(expected.as_str()))
    }

    /// Block until `display-ready` is published or `display-ready-signal` FIFO
    /// becomes readable, bounded by `timeout`.
    pub fn wait_for_display_ready(&self, timeout: Duration) -> io::Result<bool> {
        if self.is_display_ready()? {
            return Ok(true);
        }
        let deadline = Instant::now() + timeout;
        let fifo_path = self.dir_path.join(REC_DISPLAY_FIFO);
        let c_fifo = CString::new(fifo_path.as_os_str().as_encoded_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid fifo path"))?;
        // SAFETY: `c_fifo` is NUL-terminated; nonblocking open avoids stalling if
        // the supervisor already finished before opening the write side.
        let fd = unsafe {
            libc::open(
                c_fifo.as_ptr(),
                libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd >= 0 {
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            while Instant::now() < deadline {
                if self.is_display_ready()? {
                    unsafe { libc::close(fd) };
                    return Ok(true);
                }
                let rem = deadline.saturating_duration_since(Instant::now());
                let wait_ms = rem.as_millis().min(50) as libc::c_int;
                let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms.max(1)) };
                if rc > 0 {
                    let mut byte = [0u8; 8];
                    let _ = unsafe { libc::read(fd, byte.as_mut_ptr().cast(), byte.len()) };
                    if self.is_display_ready()? {
                        unsafe { libc::close(fd) };
                        return Ok(true);
                    }
                }
            }
            unsafe { libc::close(fd) };
            return self.is_display_ready();
        }

        while Instant::now() < deadline {
            if self.is_display_ready()? {
                return Ok(true);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.is_display_ready()
    }

    pub fn read_native_snapshot(&self) -> io::Result<Option<NativeSnapshotRecord>> {
        let Some(raw) = self.records.read_bounded_fd(REC_NATIVE_SNAPSHOT)? else {
            return Ok(None);
        };
        Ok(NativeSnapshotRecord::parse(&raw)
            .filter(|r| r.generation == self.generation && r.nonce == self.nonce))
    }

    pub fn publish_lifecycle_ready(&self, framebuffer8_cap: bool) -> io::Result<()> {
        let cap = if framebuffer8_cap {
            "framebuffer8"
        } else {
            "none"
        };
        let line = format!("{} {} {}\n", self.generation, self.nonce, cap);
        self.records.write_atomic(REC_LIFECYCLE_READY, &line)
    }

    pub fn read_sleep_request(&self) -> io::Result<Option<SleepRequestRecord>> {
        let Some(raw) = self.records.read_bounded_fd(REC_SLEEP_REQUEST)? else {
            return Ok(None);
        };
        Ok(SleepRequestRecord::parse(&raw)
            .filter(|r| r.generation == self.generation && r.nonce == self.nonce))
    }

    pub fn write_sleep_ack(&self, cycle: u64, cover_presented: bool, ok: bool) -> io::Result<()> {
        let rec = SleepAckRecord {
            generation: self.generation,
            nonce: self.nonce.clone(),
            cycle,
            cover_presented,
            ok,
        };
        self.records.write_atomic(REC_SLEEP_ACK, &rec.format_line())
    }

    pub fn read_wake_snapshot(&self, cycle: u64) -> io::Result<Option<WakeSnapshotRecord>> {
        let Some(raw) = self.records.read_bounded_fd(REC_WAKE_SNAPSHOT)? else {
            return Ok(None);
        };
        Ok(WakeSnapshotRecord::parse(&raw).filter(|r| {
            r.generation == self.generation && r.nonce == self.nonce && r.cycle == cycle
        }))
    }

    pub fn read_wake_request(&self) -> io::Result<Option<WakeRequestRecord>> {
        let Some(raw) = self.records.read_bounded_fd(REC_WAKE_REQUEST)? else {
            return Ok(None);
        };
        Ok(WakeRequestRecord::parse(&raw)
            .filter(|r| r.generation == self.generation && r.nonce == self.nonce))
    }

    pub fn write_wake_ack(&self, cycle: u64, ok: bool) -> io::Result<()> {
        let rec = WakeAckRecord {
            generation: self.generation,
            nonce: self.nonce.clone(),
            cycle,
            ok,
        };
        self.records.write_atomic(REC_WAKE_ACK, &rec.format_line())
    }

    pub fn write_ordinary_exit(&self) -> io::Result<()> {
        let line = format!(
            "{} {} {}\n",
            self.generation,
            self.nonce,
            std::process::id()
        );
        self.records.write_atomic(REC_ORDINARY_EXIT, &line)
    }
}

/* -------------------------------------------------------------------------
 * Zero-thread async-signal-safe SignalBridge
 * ---------------------------------------------------------------------- */

const SIG_BIT_SUSPEND: u8 = 1 << 0;
const SIG_BIT_RESUME: u8 = 1 << 1;
const SIG_BIT_TERMINATE: u8 = 1 << 2;

static PENDING_SIGNAL_MASK: AtomicU8 = AtomicU8::new(0);
static SIGNAL_WAKEUP_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn signal_bridge_handler(sig: libc::c_int) {
    let bit = match sig {
        libc::SIGUSR1 => SIG_BIT_SUSPEND,
        libc::SIGUSR2 => SIG_BIT_RESUME,
        libc::SIGTERM | libc::SIGINT | libc::SIGHUP => SIG_BIT_TERMINATE,
        _ => return,
    };
    PENDING_SIGNAL_MASK.fetch_or(bit, Ordering::Release);
    let fd = SIGNAL_WAKEUP_FD.load(Ordering::Acquire);
    if fd >= 0 {
        let byte: u8 = bit;
        // SAFETY: `write(2)` is async-signal-safe and `fd` is expected to be non-blocking.
        let _ = unsafe { libc::write(fd, (&byte as *const u8).cast(), 1) };
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PendingSignals {
    pub suspend: bool,
    pub resume: bool,
    pub terminate: bool,
}

impl PendingSignals {
    pub const fn any(self) -> bool {
        self.suspend || self.resume || self.terminate
    }
}

/// Zero-thread async-signal-safe bridge for `SIGUSR1` (suspend), `SIGUSR2`
/// (resume), and `SIGTERM`/`SIGINT` (terminate) that wakes an event loop fd
/// directly (e.g. `LifecycleHandle::signal_wakeup_fd()`).
pub struct SignalBridge;

impl SignalBridge {
    /// Install process signal handlers and optionally bind a non-blocking
    /// wakeup descriptor (cleared when `None`).
    pub fn install(wakeup_fd: Option<RawFd>) -> io::Result<()> {
        SIGNAL_WAKEUP_FD.store(wakeup_fd.unwrap_or(-1), Ordering::Release);
        PENDING_SIGNAL_MASK.store(0, Ordering::Release);

        // SAFETY: `signal_bridge_handler` only uses lock-free atomics and `write(2)`.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = signal_bridge_handler as *const () as usize;
            sa.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut sa.sa_mask);

            for sig in [
                libc::SIGUSR1,
                libc::SIGUSR2,
                libc::SIGTERM,
                libc::SIGINT,
                libc::SIGHUP,
            ] {
                if libc::sigaction(sig, &sa, std::ptr::null_mut()) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
        }
        Ok(())
    }

    /// Update the wakeup descriptor after installation (pass `None` on teardown).
    pub fn set_wakeup_fd(wakeup_fd: Option<RawFd>) {
        SIGNAL_WAKEUP_FD.store(wakeup_fd.unwrap_or(-1), Ordering::Release);
    }

    /// Non-destructively inspect currently pending signals without clearing them.
    pub fn peek_pending() -> PendingSignals {
        let bits = PENDING_SIGNAL_MASK.load(Ordering::Acquire);
        PendingSignals {
            suspend: (bits & SIG_BIT_SUSPEND) != 0,
            resume: (bits & SIG_BIT_RESUME) != 0,
            terminate: (bits & SIG_BIT_TERMINATE) != 0,
        }
    }

    /// Atomically take and clear all pending signals observed since the last call.
    pub fn take_pending() -> PendingSignals {
        let bits = PENDING_SIGNAL_MASK.swap(0, Ordering::AcqRel);
        PendingSignals {
            suspend: (bits & SIG_BIT_SUSPEND) != 0,
            resume: (bits & SIG_BIT_RESUME) != 0,
            terminate: (bits & SIG_BIT_TERMINATE) != 0,
        }
    }
}

/* -------------------------------------------------------------------------
 * ManagedLifecycleController
 * ---------------------------------------------------------------------- */

/// Display/backend operations required by [`ManagedLifecycleController`].
pub trait ManagedDisplayBridge {
    fn request_sleep_presentation(&mut self) -> io::Result<u64>;
    fn sleep_presentation_completed(&mut self, token: u64) -> io::Result<bool>;
    fn begin_pause(&mut self) -> io::Result<()>;
    fn is_parked(&self) -> bool;
    fn apply_wake_snapshot(&mut self, snapshot: &WakeSnapshotRecord) -> io::Result<()>;
    fn resume(&mut self) -> io::Result<()>;
}

/// Application-level hooks called during cooperative suspend and resume.
pub trait ManagedSleepHooks {
    /// Show the sleep-cover UI when `allow_cover` is true; return `true` if a
    /// cover was actually staged and should be awaited via EPDC completion.
    fn present_cover(&mut self) -> bool {
        false
    }
    /// Hide the sleep-cover UI on wake or cover timeout.
    fn hide_cover(&mut self) {}
    /// Flush SQLite checkpoints, pause background workers, and quiesce I/O.
    fn prepare_sleep(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// Restart background workers and restore UI state after wake.
    fn resume_after_sleep(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ManagedLifecycleConfig {
    pub cover_timeout: Duration,
    pub suspend_timeout: Duration,
    pub resume_timeout: Duration,
    pub park_with_sigstop: bool,
    pub abort_outbound_tcp_on_sleep: bool,
}

impl Default for ManagedLifecycleConfig {
    fn default() -> Self {
        Self {
            cover_timeout: DEFAULT_COVER_PRESENTATION_TIMEOUT,
            suspend_timeout: DEFAULT_SUSPEND_TIMEOUT,
            resume_timeout: DEFAULT_RESUME_TIMEOUT,
            park_with_sigstop: true,
            abort_outbound_tcp_on_sleep: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LifecycleTick {
    Idle,
    ActiveTransition,
    Suspended { cover_presented: bool },
    Resumed,
    TerminateRequested,
}

/// Unified Rust-side cooperative managed-sleep controller driving
/// [`SupervisorContext`], [`ManagedSleepCoordinator`], and [`SleepCoverRuntime`].
pub struct ManagedLifecycleController {
    ctx: SupervisorContext,
    cfg: ManagedLifecycleConfig,
    coordinator: ManagedSleepCoordinator,
    cover_runtime: SleepCoverRuntime<u64>,
    active_cover_cycle: Option<u64>,
}

impl ManagedLifecycleController {
    pub fn new(ctx: SupervisorContext, cfg: ManagedLifecycleConfig) -> Self {
        Self {
            ctx,
            coordinator: ManagedSleepCoordinator::new(cfg.suspend_timeout, cfg.resume_timeout),
            cover_runtime: SleepCoverRuntime::with_timeout(cfg.cover_timeout),
            cfg,
            active_cover_cycle: None,
        }
    }

    pub const fn context(&self) -> &SupervisorContext {
        &self.ctx
    }

    pub const fn phase(&self) -> SleepPhase {
        self.coordinator.phase()
    }

    /// Advance the managed-sleep state machine on each event-loop tick or wakeup.
    pub fn tick<D: ManagedDisplayBridge, H: ManagedSleepHooks>(
        &mut self,
        signals: PendingSignals,
        now: Instant,
        display: &mut D,
        hooks: &mut H,
    ) -> io::Result<LifecycleTick> {
        if signals.terminate {
            return Ok(LifecycleTick::TerminateRequested);
        }

        /* 1. Admit new suspend request when running. */
        if signals.suspend && self.coordinator.phase() == SleepPhase::Running {
            if let Some(req) = self.ctx.read_sleep_request()? {
                if req.cycle > self.coordinator.last_cycle() {
                    let cover_staged = req.allow_cover && hooks.present_cover();
                    if cover_staged {
                        match display.request_sleep_presentation() {
                            Ok(token) => {
                                self.coordinator
                                    .begin_suspend(req.cycle, Some(token), now);
                                self.active_cover_cycle = Some(req.cycle);
                                let _ = self.cover_runtime.poll(
                                    Some(req.cycle),
                                    now,
                                    || Ok::<u64, io::Error>(token),
                                    |_| Ok(false),
                                );
                                return Ok(LifecycleTick::ActiveTransition);
                            }
                            Err(_) => {
                                hooks.hide_cover();
                                self.coordinator.begin_suspend(req.cycle, None, now);
                                self.enter_suspending_handoff(display, hooks)?;
                                return Ok(LifecycleTick::ActiveTransition);
                            }
                        }
                    } else {
                        self.coordinator.begin_suspend(req.cycle, None, now);
                        self.enter_suspending_handoff(display, hooks)?;
                        return Ok(LifecycleTick::ActiveTransition);
                    }
                }
            }
        }

        /* 2. Progress cover presentation when Presenting. */
        if let SleepPhase::Presenting { cycle: _, token, .. } = self.coordinator.phase() {
            if signals.resume {
                self.coordinator.request_wake(now);
            }
            let progress = self.cover_runtime.poll(
                self.active_cover_cycle,
                now,
                || Ok(token),
                |t| display.sleep_presentation_completed(t),
            );
            match progress {
                Ok(CoverProgress::Pending) => return Ok(LifecycleTick::ActiveTransition),
                Ok(CoverProgress::Presented(_)) => {
                    self.active_cover_cycle = None;
                    self.coordinator.complete_cover(token, now);
                    self.enter_suspending_handoff(display, hooks)?;
                    return Ok(LifecycleTick::ActiveTransition);
                }
                Ok(CoverProgress::Stock) | Err(_) => {
                    self.active_cover_cycle = None;
                    hooks.hide_cover();
                    self.coordinator.fallback_cover_to_stock(now);
                    self.enter_suspending_handoff(display, hooks)?;
                    return Ok(LifecycleTick::ActiveTransition);
                }
            }
        }

        /* 3. Confirm backend park when Suspending. */
        if let SleepPhase::Suspending {
            cycle,
            cover_presented,
            ..
        } = self.coordinator.phase()
        {
            if signals.resume {
                self.coordinator.request_wake(now);
            }
            if display.is_parked() {
                self.coordinator.confirm_suspended();
                self.ctx.write_sleep_ack(cycle, cover_presented, true)?;
                if self.cfg.park_with_sigstop && !self.coordinator.has_pending_wake() {
                    // SAFETY: freezes all app threads until supervisor sends SIGCONT.
                    unsafe {
                        libc::raise(libc::SIGSTOP);
                    }
                }
                return Ok(LifecycleTick::Suspended { cover_presented });
            }
            if self.coordinator.check_timeout(now) {
                let _ = self.ctx.write_sleep_ack(cycle, false, false);
                return Ok(LifecycleTick::TerminateRequested);
            }
            return Ok(LifecycleTick::ActiveTransition);
        }

        /* 4. Handle wake signal (or queued wake) when Suspended. */
        if let SleepPhase::Suspended { cycle, .. } = self.coordinator.phase() {
            let wake_requested = signals.resume || self.coordinator.has_pending_wake();
            if wake_requested {
                let matching_req = self
                    .ctx
                    .read_wake_request()?
                    .is_some_and(|r| r.cycle == cycle);
                if matching_req || self.coordinator.has_pending_wake() {
                    self.coordinator.request_wake(now);
                    if let Some(snap) = self.ctx.read_wake_snapshot(cycle)? {
                        display.apply_wake_snapshot(&snap)?;
                    }
                    hooks.hide_cover();
                    display.resume()?;
                    hooks.resume_after_sleep()?;
                    self.coordinator.confirm_resumed();
                    self.ctx.write_wake_ack(cycle, true)?;
                    return Ok(LifecycleTick::Resumed);
                }
            }
        }

        Ok(LifecycleTick::Idle)
    }

    fn enter_suspending_handoff<D: ManagedDisplayBridge, H: ManagedSleepHooks>(
        &self,
        display: &mut D,
        hooks: &mut H,
    ) -> io::Result<()> {
        hooks.prepare_sleep()?;
        if self.cfg.abort_outbound_tcp_on_sleep {
            let _ = abort_own_outbound_tcp();
        }
        display.begin_pause()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    const NONCE: &str = "0123456789abcdef0123456789abcdef";

    fn make_temp_lock_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kindle-sup-proto-{name}-{}-{}",
            std::process::id(),
            crate::system::monotonic_nanos().unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(dir.join(REC_PID), format!("{}\n", std::process::id())).unwrap();
        fs::write(dir.join(REC_NONCE), format!("{NONCE}\n")).unwrap();
        fs::set_permissions(dir.join(REC_PID), fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(dir.join(REC_NONCE), fs::Permissions::from_mode(0o600)).unwrap();
        dir
    }

    #[derive(Default)]
    struct MockDisplay {
        next_token: u64,
        cover_done: bool,
        parked: bool,
        resumed: bool,
        last_wake_snapshot: Option<WakeSnapshotRecord>,
    }

    impl ManagedDisplayBridge for MockDisplay {
        fn request_sleep_presentation(&mut self) -> io::Result<u64> {
            self.next_token += 1;
            Ok(self.next_token)
        }

        fn sleep_presentation_completed(&mut self, _token: u64) -> io::Result<bool> {
            Ok(self.cover_done)
        }

        fn begin_pause(&mut self) -> io::Result<()> {
            self.parked = true;
            Ok(())
        }

        fn is_parked(&self) -> bool {
            self.parked
        }

        fn apply_wake_snapshot(&mut self, snapshot: &WakeSnapshotRecord) -> io::Result<()> {
            self.last_wake_snapshot = Some(snapshot.clone());
            Ok(())
        }

        fn resume(&mut self) -> io::Result<()> {
            self.parked = false;
            self.resumed = true;
            Ok(())
        }
    }

    #[derive(Default)]
    struct MockHooks {
        allow_stage_cover: bool,
        cover_visible: bool,
        sleep_prepared: usize,
        resumed_count: usize,
    }

    impl ManagedSleepHooks for MockHooks {
        fn present_cover(&mut self) -> bool {
            if self.allow_stage_cover {
                self.cover_visible = true;
                true
            } else {
                false
            }
        }

        fn hide_cover(&mut self) {
            self.cover_visible = false;
        }

        fn prepare_sleep(&mut self) -> io::Result<()> {
            self.sleep_prepared += 1;
            Ok(())
        }

        fn resume_after_sleep(&mut self) -> io::Result<()> {
            self.resumed_count += 1;
            Ok(())
        }
    }

    #[test]
    fn record_roundtrips_and_strict_rejections() {
        let ns = NativeSnapshotRecord {
            generation: 1,
            nonce: NONCE.to_owned(),
            epdc: SnapshotEpdc::Y8Inv,
            portrait: SnapshotPortrait::Direction(NativePortraitOrientation::Down),
            fb_rotate: 3,
        };
        assert_eq!(NativeSnapshotRecord::parse(&ns.format_line()), Some(ns));
        assert!(NativeSnapshotRecord::parse("1 badnonce Y8 U 0\n").is_none());
        assert!(NativeSnapshotRecord::parse(&format!("1 {NONCE} Y8 U 4\n")).is_none());

        let ws = WakeSnapshotRecord {
            generation: 1,
            nonce: NONCE.to_owned(),
            cycle: 2,
            epdc: SnapshotEpdc::Framebuffer,
            portrait: SnapshotPortrait::Calibrated,
            fb_rotate: 0,
        };
        assert_eq!(WakeSnapshotRecord::parse(&ws.format_line()), Some(ws));

        let sr = SleepRequestRecord {
            generation: 1,
            nonce: NONCE.to_owned(),
            cycle: 3,
            allow_cover: true,
        };
        assert_eq!(SleepRequestRecord::parse(&sr.format_line()), Some(sr));
        assert!(SleepRequestRecord::parse(&format!("1 {NONCE} 3 2\n")).is_none());

        let sa = SleepAckRecord {
            generation: 1,
            nonce: NONCE.to_owned(),
            cycle: 3,
            cover_presented: true,
            ok: true,
        };
        assert_eq!(SleepAckRecord::parse(&sa.format_line()), Some(sa));

        let wr = WakeRequestRecord {
            generation: 1,
            nonce: NONCE.to_owned(),
            cycle: 3,
        };
        assert_eq!(WakeRequestRecord::parse(&wr.format_line()), Some(wr));

        let wa = WakeAckRecord {
            generation: 1,
            nonce: NONCE.to_owned(),
            cycle: 3,
            ok: true,
        };
        assert_eq!(WakeAckRecord::parse(&wa.format_line()), Some(wa));
    }

    #[test]
    fn managed_lifecycle_cover_suspend_and_wake_roundtrip() {
        let dir = make_temp_lock_dir("cover-roundtrip");
        let ctx = SupervisorContext::open(&dir, 1, NONCE, LaunchMode::Normal, false, false)
            .expect("open context");
        ctx.publish_lifecycle_ready(true).unwrap();

        let cfg = ManagedLifecycleConfig {
            park_with_sigstop: false,
            abort_outbound_tcp_on_sleep: false,
            ..ManagedLifecycleConfig::default()
        };
        let mut ctrl = ManagedLifecycleController::new(ctx, cfg);
        let mut display = MockDisplay::default();
        let mut hooks = MockHooks {
            allow_stage_cover: true,
            ..MockHooks::default()
        };

        let sleep_req = SleepRequestRecord {
            generation: 1,
            nonce: NONCE.to_owned(),
            cycle: 1,
            allow_cover: true,
        };
        let req_path = dir.join(REC_SLEEP_REQUEST);
        fs::write(&req_path, sleep_req.format_line()).unwrap();
        fs::set_permissions(&req_path, fs::Permissions::from_mode(0o600)).unwrap();

        let t0 = Instant::now();
        let tick1 = ctrl
            .tick(
                PendingSignals {
                    suspend: true,
                    ..PendingSignals::default()
                },
                t0,
                &mut display,
                &mut hooks,
            )
            .unwrap();
        assert_eq!(tick1, LifecycleTick::ActiveTransition);
        assert!(hooks.cover_visible);

        // Cover completes -> transitions to Suspending and invokes prepare_sleep.
        display.cover_done = true;
        let tick2 = ctrl
            .tick(
                PendingSignals::default(),
                t0 + Duration::from_millis(50),
                &mut display,
                &mut hooks,
            )
            .unwrap();
        assert_eq!(tick2, LifecycleTick::ActiveTransition);
        assert_eq!(hooks.sleep_prepared, 1);

        // Backend parked -> writes sleep-ack(cover_presented=1, ok).
        let tick3 = ctrl
            .tick(
                PendingSignals::default(),
                t0 + Duration::from_millis(80),
                &mut display,
                &mut hooks,
            )
            .unwrap();
        assert_eq!(
            tick3,
            LifecycleTick::Suspended {
                cover_presented: true
            }
        );
        let ack_raw = fs::read_to_string(dir.join(REC_SLEEP_ACK)).unwrap();
        let ack = SleepAckRecord::parse(&ack_raw).unwrap();
        assert!(ack.cover_presented && ack.ok && ack.cycle == 1);

        // Supervisor publishes wake-snapshot + wake-request.
        let wake_snap = WakeSnapshotRecord {
            generation: 1,
            nonce: NONCE.to_owned(),
            cycle: 1,
            epdc: SnapshotEpdc::Framebuffer,
            portrait: SnapshotPortrait::Calibrated,
            fb_rotate: 0,
        };
        let ws_path = dir.join(REC_WAKE_SNAPSHOT);
        fs::write(&ws_path, wake_snap.format_line()).unwrap();
        fs::set_permissions(&ws_path, fs::Permissions::from_mode(0o600)).unwrap();

        let wake_req = WakeRequestRecord {
            generation: 1,
            nonce: NONCE.to_owned(),
            cycle: 1,
        };
        let wr_path = dir.join(REC_WAKE_REQUEST);
        fs::write(&wr_path, wake_req.format_line()).unwrap();
        fs::set_permissions(&wr_path, fs::Permissions::from_mode(0o600)).unwrap();

        let tick4 = ctrl
            .tick(
                PendingSignals {
                    resume: true,
                    ..PendingSignals::default()
                },
                t0 + Duration::from_secs(1),
                &mut display,
                &mut hooks,
            )
            .unwrap();
        assert_eq!(tick4, LifecycleTick::Resumed);
        assert!(!hooks.cover_visible);
        assert!(display.resumed);
        assert_eq!(hooks.resumed_count, 1);
        assert_eq!(display.last_wake_snapshot, Some(wake_snap));

        let wack_raw = fs::read_to_string(dir.join(REC_WAKE_ACK)).unwrap();
        let wack = WakeAckRecord::parse(&wack_raw).unwrap();
        assert!(wack.ok && wack.cycle == 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
