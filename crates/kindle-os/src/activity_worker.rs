//! Coalesced stock idle notifications outside the rendering and input threads.
//!
//! Periodically touches `com.lab126.powerd` `touchScreenSaverTimeout` when
//! user input or an opt-in background download is active, without blocking the
//! UI/input threads and with an explicit pause acknowledgement barrier before
//! sleep handoff.
//!
//! Uses direct Unix-socket D-Bus LIPC (`settouchScreenSaverTimeoutInt(1)`)
//! resolved via [`crate::dbus_powerd`] first to avoid periodic `lipc-set-prop`
//! subprocess forks, falling back to `lipc-set-prop` only when the D-Bus system
//! socket is unavailable.

use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::dbus_powerd::{LIPC_DEFAULT_PATH, system_bus_socket_path};

pub const DEFAULT_IDLE_TOUCH_INTERVAL: Duration = Duration::from_secs(20);
const TOUCH_CHILD_TIMEOUT: Duration = Duration::from_millis(700);
const DROP_JOIN_TIMEOUT: Duration = Duration::from_millis(150);
const POWERD_SERVICE: &str = "com.lab126.powerd";
const TOUCH_SCREENSAVER_PROP: &str = "touchScreenSaverTimeout";
const MAX_SASL_LINE_BYTES: usize = 512;
const MAX_FRAME_BYTES: usize = 65_536;
const DBUS_POLL_SLICE: Duration = Duration::from_millis(25);

const DBUS_SERVICE: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const DBUS_INTERFACE: &str = "org.freedesktop.DBus";

const MSG_METHOD_CALL: u8 = 1;
const MSG_METHOD_RETURN: u8 = 2;
const MSG_SIGNAL: u8 = 4;

const FIELD_PATH: u8 = 1;
const FIELD_INTERFACE: u8 = 2;
const FIELD_MEMBER: u8 = 3;
const FIELD_ERROR_NAME: u8 = 4;
const FIELD_REPLY_SERIAL: u8 = 5;
const FIELD_DESTINATION: u8 = 6;
const FIELD_SIGNATURE: u8 = 8;

/// Shared cancellation/pause state passed into custom idle touch callbacks.
#[derive(Default)]
pub struct ActivityState {
    paused: AtomicBool,
    pause_acknowledged: AtomicBool,
    stop: AtomicBool,
    user_pending: AtomicBool,
    download_active: AtomicBool,
    keep_download_awake: AtomicBool,
}

impl ActivityState {
    /// Returns `true` when the worker has been paused or stopped and any
    /// in-flight idle notification should abort promptly.
    pub fn should_abort(&self) -> bool {
        self.paused.load(Ordering::Acquire) || self.stop.load(Ordering::Acquire)
    }
}

/// Background worker that coalesces user and download keep-awake notifications
/// into bounded-rate `touchScreenSaverTimeout` calls.
pub struct ActivityWorker {
    shared: Arc<ActivityState>,
    sender: SyncSender<()>,
    done: Mutex<Receiver<()>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl ActivityWorker {
    /// Start the worker with the default 20-second coalescing interval and
    /// native D-Bus idle touch (falling back to `lipc-set-prop` if unavailable).
    pub fn start() -> io::Result<Self> {
        Self::start_with(DEFAULT_IDLE_TOUCH_INTERVAL, touch_idle)
    }

    /// Start the worker with a custom coalescing interval and touch callback.
    pub fn start_with(
        interval: Duration,
        touch: impl Fn(&ActivityState) + Send + 'static,
    ) -> io::Result<Self> {
        let shared = Arc::new(ActivityState::default());
        let (sender, receiver) = mpsc::sync_channel(1);
        let (done_sender, done) = mpsc::channel();
        let worker_shared = shared.clone();
        let thread = thread::Builder::new()
            .name("kindle-idle-activity".into())
            .spawn(move || {
                run_loop(&worker_shared, receiver, interval, touch);
                let _ = done_sender.send(());
            })?;
        Ok(Self {
            shared,
            sender,
            done: Mutex::new(done),
            thread: Mutex::new(Some(thread)),
        })
    }

    fn notify(&self) {
        let _ = self.sender.try_send(());
    }

    pub fn note_user(&self) {
        if self.shared.paused.load(Ordering::Acquire) {
            return;
        }
        self.shared.user_pending.store(true, Ordering::Release);
        self.notify();
    }

    pub fn set_download_active(&self, active: bool) {
        let active = active && !self.shared.paused.load(Ordering::Acquire);
        if self.shared.download_active.swap(active, Ordering::AcqRel) != active {
            self.notify();
        }
    }

    pub fn set_keep_download_awake(&self, keep: bool) {
        if self.shared.keep_download_awake.swap(keep, Ordering::AcqRel) != keep {
            self.notify();
        }
    }

    pub fn pause(&self) {
        self.shared
            .pause_acknowledged
            .store(false, Ordering::Release);
        self.shared.paused.store(true, Ordering::Release);
        self.shared.user_pending.store(false, Ordering::Release);
        self.shared.download_active.store(false, Ordering::Release);
        self.notify();
    }

    pub fn resume(&self) {
        self.shared.paused.store(false, Ordering::Release);
        self.shared
            .pause_acknowledged
            .store(false, Ordering::Release);
        self.notify();
    }

    pub fn paused_ready(&self) -> bool {
        self.shared.paused.load(Ordering::Acquire)
            && self.shared.pause_acknowledged.load(Ordering::Acquire)
    }
}

impl Drop for ActivityWorker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.paused.store(true, Ordering::Release);
        self.notify();
        let completed = self
            .done
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recv_timeout(DROP_JOIN_TIMEOUT)
            .is_ok();
        if let Some(thread) = self
            .thread
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            if completed {
                let _ = thread.join();
            }
        }
    }
}

fn run_loop(
    shared: &ActivityState,
    receiver: Receiver<()>,
    interval: Duration,
    touch: impl Fn(&ActivityState),
) {
    let mut last_touch = Instant::now()
        .checked_sub(interval)
        .unwrap_or_else(Instant::now);
    loop {
        if shared.stop.load(Ordering::Acquire) {
            return;
        }
        if shared.paused.load(Ordering::Acquire) {
            shared.user_pending.store(false, Ordering::Release);
            shared.pause_acknowledged.store(true, Ordering::Release);
            if receiver.recv().is_err() {
                return;
            }
            continue;
        }
        shared.pause_acknowledged.store(false, Ordering::Release);
        let needed = shared.user_pending.load(Ordering::Acquire)
            || shared.download_active.load(Ordering::Acquire)
                && shared.keep_download_awake.load(Ordering::Acquire);
        if needed && last_touch.elapsed() >= interval {
            shared.user_pending.store(false, Ordering::Release);
            if !shared.should_abort() {
                touch(shared);
            }
            last_touch = Instant::now();
            continue;
        }
        if needed {
            let remaining = interval.saturating_sub(last_touch.elapsed());
            if matches!(
                receiver.recv_timeout(remaining),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ) {
                return;
            }
        } else if receiver.recv().is_err() {
            return;
        }
    }
}

struct NativeDbusIntConn {
    stream: UnixStream,
    read_buf: Vec<u8>,
    next_serial: u32,
}

impl NativeDbusIntConn {
    fn connect(
        socket_path: Option<&Path>,
        deadline: Instant,
        should_abort: &dyn Fn() -> bool,
    ) -> io::Result<Self> {
        if should_abort() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "D-Bus idle touch aborted",
            ));
        }
        let path = match socket_path {
            Some(p) => p.to_path_buf(),
            None => system_bus_socket_path()?,
        };
        let stream = UnixStream::connect(&path)?;
        stream.set_nonblocking(true)?;
        let mut conn = Self {
            stream,
            read_buf: Vec::with_capacity(1024),
            next_serial: 1,
        };
        conn.sasl_auth_external(deadline, should_abort)?;
        conn.call_hello(deadline, should_abort)?;
        Ok(conn)
    }

    fn alloc_serial(&mut self) -> io::Result<u32> {
        let s = self.next_serial;
        self.next_serial = s.checked_add(1).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "D-Bus serial overflow")
        })?;
        Ok(s)
    }

    fn sasl_auth_external(
        &mut self,
        deadline: Instant,
        should_abort: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        // SAFETY: `geteuid` has no preconditions.
        let uid = unsafe { libc::geteuid() };
        let uid_str = uid.to_string();
        let mut hex_uid = String::with_capacity(uid_str.len() * 2);
        for b in uid_str.as_bytes() {
            hex_uid.push_str(&format!("{b:02x}"));
        }
        let req = format!("\0AUTH EXTERNAL {hex_uid}\r\n");
        self.write_all_until(req.as_bytes(), deadline, should_abort)?;
        let line = self.read_sasl_line_until(deadline, should_abort)?;
        let Some(guid) = line.strip_prefix(b"OK ") else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "D-Bus SASL EXTERNAL rejected",
            ));
        };
        if guid.is_empty() || !guid.iter().all(|b| b.is_ascii_hexdigit()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "D-Bus SASL OK line has invalid GUID",
            ));
        }
        self.write_all_until(b"BEGIN\r\n", deadline, should_abort)
    }

    fn call_hello(
        &mut self,
        deadline: Instant,
        should_abort: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        let serial = self.alloc_serial()?;
        let msg = build_method_call(
            serial,
            DBUS_PATH,
            DBUS_INTERFACE,
            "Hello",
            DBUS_SERVICE,
            None,
        );
        self.write_all_until(&msg, deadline, should_abort)?;
        loop {
            let frame = self.read_frame_until(deadline, should_abort)?;
            if frame.msg_type == MSG_SIGNAL {
                continue;
            }
            if frame.reply_serial == Some(serial) {
                if frame.msg_type == MSG_METHOD_RETURN {
                    return Ok(());
                }
                return Err(io::Error::other(format!(
                    "D-Bus Hello rejected (type={}, error={})",
                    frame.msg_type, frame.error_name
                )));
            }
        }
    }

    fn set_int_property(
        &mut self,
        service: &str,
        property: &str,
        value: i32,
        deadline: Instant,
        should_abort: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        let serial = self.alloc_serial()?;
        let member = format!("set{property}Int");
        let msg = build_method_call(
            serial,
            LIPC_DEFAULT_PATH,
            service,
            &member,
            service,
            Some(value),
        );
        self.write_all_until(&msg, deadline, should_abort)?;
        loop {
            let frame = self.read_frame_until(deadline, should_abort)?;
            if frame.msg_type == MSG_SIGNAL {
                continue;
            }
            if frame.reply_serial == Some(serial) {
                if frame.msg_type != MSG_METHOD_RETURN {
                    return Err(io::Error::other(format!(
                        "LIPC {service}.{property} set rejected (type={}, error={})",
                        frame.msg_type, frame.error_name
                    )));
                }
                if (frame.body_sig == "u" || frame.body_sig == "i") && frame.body.len() >= 4 {
                    let status = read_u32(&frame.body[0..4], frame.big_endian);
                    if status == 0 {
                        return Ok(());
                    }
                    return Err(io::Error::other(format!(
                        "LIPC {service}.{property} set returned status {status}"
                    )));
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "malformed LIPC setInt reply",
                ));
            }
        }
    }

    fn write_all_until(
        &mut self,
        mut bytes: &[u8],
        deadline: Instant,
        should_abort: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        while !bytes.is_empty() {
            if should_abort() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "D-Bus idle touch aborted",
                ));
            }
            match self.stream.write(bytes) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "D-Bus socket closed during write",
                    ));
                }
                Ok(n) => bytes = &bytes[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    poll_single(self.stream.as_raw_fd(), libc::POLLOUT, deadline, should_abort)?;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn read_sasl_line_until(
        &mut self,
        deadline: Instant,
        should_abort: &dyn Fn() -> bool,
    ) -> io::Result<Vec<u8>> {
        let mut chunk = [0u8; 256];
        loop {
            if should_abort() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "D-Bus idle touch aborted",
                ));
            }
            if let Some(pos) = self.read_buf.windows(2).position(|w| w == b"\r\n") {
                if pos > MAX_SASL_LINE_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "D-Bus SASL line exceeded bounds",
                    ));
                }
                let line = self.read_buf[..pos].to_vec();
                self.read_buf.drain(..pos + 2);
                return Ok(line);
            }
            if self.read_buf.len() > MAX_SASL_LINE_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "D-Bus SASL line exceeded bounds",
                ));
            }
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "D-Bus peer closed during SASL auth",
                    ));
                }
                Ok(n) => self.read_buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    poll_single(self.stream.as_raw_fd(), libc::POLLIN, deadline, should_abort)?;
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn read_frame_until(
        &mut self,
        deadline: Instant,
        should_abort: &dyn Fn() -> bool,
    ) -> io::Result<ParsedFrame> {
        let mut chunk = [0u8; 4096];
        loop {
            if should_abort() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "D-Bus idle touch aborted",
                ));
            }
            if let Some(frame) = try_decode_frame(&mut self.read_buf)? {
                return Ok(frame);
            }
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "D-Bus peer closed connection",
                    ));
                }
                Ok(n) => {
                    if self.read_buf.len().saturating_add(n) > MAX_FRAME_BYTES * 2 {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "D-Bus receive buffer exceeded bounds",
                        ));
                    }
                    self.read_buf.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    poll_single(self.stream.as_raw_fd(), libc::POLLIN, deadline, should_abort)?;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

struct ParsedFrame {
    big_endian: bool,
    msg_type: u8,
    reply_serial: Option<u32>,
    error_name: String,
    body_sig: String,
    body: Vec<u8>,
}

fn poll_single(
    fd: RawFd,
    events: libc::c_short,
    deadline: Instant,
    should_abort: &dyn Fn() -> bool,
) -> io::Result<()> {
    loop {
        if should_abort() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "D-Bus idle touch aborted",
            ));
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "D-Bus deadline expired",
            ));
        }
        let slice = (deadline - now).min(DBUS_POLL_SLICE);
        let wait_ms = slice.as_millis().saturating_add(1).min(i32::MAX as u128) as i32;
        let mut pfd = libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        // SAFETY: `pfd` is valid stack storage for a live file descriptor.
        let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if rc == 0 {
            continue;
        }
        if pfd.revents & libc::POLLNVAL != 0 {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "D-Bus file descriptor became invalid",
            ));
        }
        return Ok(());
    }
}

fn read_u32(bytes: &[u8], big_endian: bool) -> u32 {
    let arr: [u8; 4] = bytes.try_into().expect("4 bytes");
    if big_endian {
        u32::from_be_bytes(arr)
    } else {
        u32::from_le_bytes(arr)
    }
}

fn align_up(value: usize, align: usize) -> usize {
    (value + (align - 1)) & !(align - 1)
}

fn try_decode_frame(buf: &mut Vec<u8>) -> io::Result<Option<ParsedFrame>> {
    if buf.len() < 16 {
        return Ok(None);
    }
    let big_endian = match buf[0] {
        b'l' => false,
        b'B' => true,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid D-Bus endian marker",
            ));
        }
    };
    let msg_type = buf[1];
    if !(1..=4).contains(&msg_type) || buf[3] != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid D-Bus frame header",
        ));
    }
    let body_len = read_u32(&buf[4..8], big_endian) as usize;
    let fields_len = read_u32(&buf[12..16], big_endian) as usize;
    let fields_end = 16usize
        .checked_add(fields_len)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "D-Bus header overflow"))?;
    let header_total = align_up(fields_end, 8);
    let total_len = header_total
        .checked_add(body_len)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "D-Bus length overflow"))?;
    if total_len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "D-Bus frame exceeds 64 KiB cap",
        ));
    }
    if buf.len() < total_len {
        return Ok(None);
    }

    let mut out = ParsedFrame {
        big_endian,
        msg_type,
        reply_serial: None,
        error_name: String::new(),
        body_sig: String::new(),
        body: Vec::new(),
    };
    let fields = &buf[16..fields_end];
    let mut pos = 0usize;
    while pos < fields.len() {
        pos = (pos + 7) & !7;
        if pos >= fields.len() {
            break;
        }
        if pos + 2 > fields.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated D-Bus field",
            ));
        }
        let code = fields[pos];
        let sig_len = fields[pos + 1] as usize;
        pos += 2;
        if pos + sig_len + 1 > fields.len() || fields[pos + sig_len] != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated D-Bus field signature",
            ));
        }
        let sig = &fields[pos..pos + sig_len];
        pos += sig_len + 1;
        match sig {
            b"s" | b"o" => {
                pos = (pos + 3) & !3;
                if pos + 4 > fields.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "truncated D-Bus string len",
                    ));
                }
                let slen = read_u32(&fields[pos..pos + 4], big_endian) as usize;
                pos += 4;
                if pos + slen + 1 > fields.len() || fields[pos + slen] != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "truncated D-Bus string",
                    ));
                }
                if code == FIELD_ERROR_NAME {
                    out.error_name = String::from_utf8_lossy(&fields[pos..pos + slen]).into_owned();
                }
                pos += slen + 1;
            }
            b"g" => {
                if pos >= fields.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "truncated D-Bus g len",
                    ));
                }
                let slen = fields[pos] as usize;
                if pos + 1 + slen + 1 > fields.len() || fields[pos + 1 + slen] != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "truncated D-Bus g",
                    ));
                }
                if code == FIELD_SIGNATURE {
                    out.body_sig =
                        String::from_utf8_lossy(&fields[pos + 1..pos + 1 + slen]).into_owned();
                }
                pos += 1 + slen + 1;
            }
            b"u" => {
                pos = (pos + 3) & !3;
                if pos + 4 > fields.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "truncated D-Bus u32",
                    ));
                }
                let val = read_u32(&fields[pos..pos + 4], big_endian);
                pos += 4;
                if code == FIELD_REPLY_SERIAL {
                    out.reply_serial = Some(val);
                }
            }
            b"y" => {
                if pos + 1 > fields.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "truncated D-Bus byte field",
                    ));
                }
                pos += 1;
            }
            b"b" | b"i" | b"h" => {
                pos = (pos + 3) & !3;
                if pos + 4 > fields.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "truncated D-Bus 32-bit field",
                    ));
                }
                pos += 4;
            }
            b"n" | b"q" => {
                pos = (pos + 1) & !1;
                if pos + 2 > fields.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "truncated D-Bus 16-bit field",
                    ));
                }
                pos += 2;
            }
            b"x" | b"t" | b"d" => {
                pos = (pos + 7) & !7;
                if pos + 8 > fields.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "truncated D-Bus 64-bit field",
                    ));
                }
                pos += 8;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unsupported D-Bus header field signature",
                ));
            }
        }
    }
    if msg_type == MSG_METHOD_RETURN && body_len > 0 {
        out.body = buf[header_total..total_len].to_vec();
    }
    buf.drain(..total_len);
    Ok(Some(out))
}

fn align_vec(buf: &mut Vec<u8>, align: usize) {
    let rem = buf.len() % align;
    if rem != 0 {
        buf.resize(buf.len() + (align - rem), 0);
    }
}

fn push_dbus_str(buf: &mut Vec<u8>, s: &str) {
    align_vec(buf, 4);
    buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

fn push_header_str(fields: &mut Vec<u8>, code: u8, sig: u8, value: &str) {
    align_vec(fields, 8);
    fields.push(code);
    fields.push(1);
    fields.push(sig);
    fields.push(0);
    push_dbus_str(fields, value);
}

fn push_header_sig(fields: &mut Vec<u8>, code: u8, sig_val: &str) {
    align_vec(fields, 8);
    fields.push(code);
    fields.push(1);
    fields.push(b'g');
    fields.push(0);
    fields.push(sig_val.len() as u8);
    fields.extend_from_slice(sig_val.as_bytes());
    fields.push(0);
}

fn build_method_call(
    serial: u32,
    path: &str,
    interface: &str,
    member: &str,
    destination: &str,
    i32_arg: Option<i32>,
) -> Vec<u8> {
    let mut fields = Vec::with_capacity(128);
    push_header_str(&mut fields, FIELD_PATH, b'o', path);
    push_header_str(&mut fields, FIELD_INTERFACE, b's', interface);
    push_header_str(&mut fields, FIELD_MEMBER, b's', member);
    push_header_str(&mut fields, FIELD_DESTINATION, b's', destination);

    let mut body = Vec::new();
    if let Some(arg) = i32_arg {
        push_header_sig(&mut fields, FIELD_SIGNATURE, "i");
        body.extend_from_slice(&arg.to_le_bytes());
    }

    let mut msg = Vec::with_capacity(16 + fields.len() + 8 + body.len());
    msg.push(b'l');
    msg.push(MSG_METHOD_CALL);
    msg.push(0);
    msg.push(1);
    msg.extend_from_slice(&(body.len() as u32).to_le_bytes());
    msg.extend_from_slice(&serial.to_le_bytes());
    msg.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    msg.extend_from_slice(&fields);
    align_vec(&mut msg, 8);
    msg.extend_from_slice(&body);
    msg
}

thread_local! {
    static THREAD_DBUS_CONN: RefCell<Option<NativeDbusIntConn>> = const { RefCell::new(None) };
}

/// Set an integer LIPC property directly over the system D-Bus Unix socket
/// (`set<Property>Int(i)` at `/default`), reusing a thread-local connection
/// across calls.
pub fn set_int_property(
    socket_path: Option<&Path>,
    service: &str,
    property: &str,
    value: i32,
    timeout: Duration,
) -> io::Result<()> {
    set_int_property_with_abort(socket_path, service, property, value, timeout, &|| false)
}

fn set_int_property_with_abort(
    socket_path: Option<&Path>,
    service: &str,
    property: &str,
    value: i32,
    timeout: Duration,
    should_abort: &dyn Fn() -> bool,
) -> io::Result<()> {
    let deadline = Instant::now() + timeout;
    if socket_path.is_some() {
        let mut conn = NativeDbusIntConn::connect(socket_path, deadline, should_abort)?;
        return conn.set_int_property(service, property, value, deadline, should_abort);
    }

    THREAD_DBUS_CONN.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(conn) = guard.as_mut() {
            match conn.set_int_property(service, property, value, deadline, should_abort) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
                Err(_) => {
                    *guard = None;
                }
            }
        }
        let mut conn = NativeDbusIntConn::connect(None, deadline, should_abort)?;
        let res = conn.set_int_property(service, property, value, deadline, should_abort);
        if res.is_ok() {
            *guard = Some(conn);
        }
        res
    })
}

fn touch_idle(shared: &ActivityState) {
    if shared.should_abort() {
        return;
    }
    // Try native D-Bus first so steady-state idle touches never fork `lipc-set-prop`.
    match set_int_property_with_abort(
        None,
        POWERD_SERVICE,
        TOUCH_SCREENSAVER_PROP,
        1,
        TOUCH_CHILD_TIMEOUT,
        &|| shared.should_abort(),
    ) {
        Ok(()) => return,
        Err(e) if e.kind() == io::ErrorKind::Interrupted => return,
        Err(_) => {}
    }

    if shared.should_abort() {
        return;
    }
    touch_idle_lipc_subprocess(shared);
}

fn touch_idle_lipc_subprocess(shared: &ActivityState) {
    let mut child = match Command::new("lipc-set-prop")
        .args(["-i", POWERD_SERVICE, TOUCH_SCREENSAVER_PROP, "1"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return,
    };
    let started = Instant::now();
    let mut killed = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            Ok(None) => {}
        }
        if !killed && (shared.should_abort() || started.elapsed() > TOUCH_CHILD_TIMEOUT) {
            let _ = child.kill();
            killed = true;
        }
        // A pause ACK is published only after this child has actually exited.
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn server_sasl_handshake(conn: &mut UnixStream) {
        let mut b = [0u8; 1];
        conn.read_exact(&mut b).unwrap();
        assert_eq!(b[0], 0);
        let mut line = Vec::new();
        while !line.ends_with(b"\r\n") {
            conn.read_exact(&mut b).unwrap();
            line.push(b[0]);
        }
        assert!(line.starts_with(b"AUTH EXTERNAL "));
        conn.write_all(b"OK deadbeef\r\n").unwrap();
        line.clear();
        while !line.ends_with(b"\r\n") {
            conn.read_exact(&mut b).unwrap();
            line.push(b[0]);
        }
        assert_eq!(line, b"BEGIN\r\n");
    }

    fn read_request(conn: &mut UnixStream) -> (u32, Vec<u8>) {
        let mut fixed = [0u8; 16];
        conn.read_exact(&mut fixed).unwrap();
        let body_len = u32::from_le_bytes(fixed[4..8].try_into().unwrap()) as usize;
        let serial = u32::from_le_bytes(fixed[8..12].try_into().unwrap());
        let flen = u32::from_le_bytes(fixed[12..16].try_into().unwrap()) as usize;
        let pad = (8 - (flen % 8)) % 8;
        let mut rest = vec![0u8; flen + pad + body_len];
        conn.read_exact(&mut rest).unwrap();
        let body = rest[flen + pad..].to_vec();
        (serial, body)
    }

    fn build_u32_reply(serial: u32, reply_serial: u32, status: Option<u32>) -> Vec<u8> {
        let mut fields = Vec::new();
        align_vec(&mut fields, 8);
        fields.extend_from_slice(&[FIELD_REPLY_SERIAL, 1, b'u', 0]);
        fields.extend_from_slice(&reply_serial.to_le_bytes());
        let mut body = Vec::new();
        if let Some(st) = status {
            push_header_sig(&mut fields, FIELD_SIGNATURE, "u");
            body.extend_from_slice(&st.to_le_bytes());
        }
        let mut msg = Vec::new();
        msg.extend_from_slice(&[b'l', MSG_METHOD_RETURN, 0, 1]);
        msg.extend_from_slice(&(body.len() as u32).to_le_bytes());
        msg.extend_from_slice(&serial.to_le_bytes());
        msg.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        msg.extend_from_slice(&fields);
        align_vec(&mut msg, 8);
        msg.extend_from_slice(&body);
        msg
    }

    #[test]
    fn user_events_coalesce_and_idle_observation_does_not_keep_awake() {
        let (events, receiver) = mpsc::channel();
        let worker = ActivityWorker::start_with(Duration::from_millis(60), move |_| {
            let _ = events.send(Instant::now());
        })
        .unwrap();
        worker.set_keep_download_awake(true);
        assert!(receiver.recv_timeout(Duration::from_millis(30)).is_err());
        worker.note_user();
        let first = receiver.recv_timeout(Duration::from_secs(2)).unwrap();
        for _ in 0..100 {
            worker.note_user();
        }
        let second = receiver.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(second.duration_since(first) >= Duration::from_millis(60));
        assert!(receiver.recv_timeout(Duration::from_millis(100)).is_err());
    }

    #[test]
    fn pause_ack_stops_activity_and_resume_does_not_replay_stale_download_flags() {
        let (events, receiver) = mpsc::channel();
        let worker = ActivityWorker::start_with(Duration::from_millis(30), move |_| {
            let _ = events.send(());
        })
        .unwrap();
        worker.set_keep_download_awake(true);
        worker.set_download_active(true);
        receiver.recv_timeout(Duration::from_secs(2)).unwrap();
        worker.pause();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !worker.paused_ready() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        assert!(worker.paused_ready());
        while receiver.try_recv().is_ok() {}
        worker.note_user();
        worker.set_download_active(true);
        assert!(receiver.recv_timeout(Duration::from_millis(80)).is_err());
        worker.resume();
        assert!(receiver.recv_timeout(Duration::from_millis(80)).is_err());
        worker.set_download_active(true);
        receiver.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn download_activity_needs_the_explicit_keep_awake_preference() {
        let (events, receiver) = mpsc::channel();
        let worker = ActivityWorker::start_with(Duration::from_millis(30), move |_| {
            let _ = events.send(());
        })
        .unwrap();
        worker.set_download_active(true);
        assert!(receiver.recv_timeout(Duration::from_millis(60)).is_err());
        worker.set_keep_download_awake(true);
        receiver.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn native_dbus_set_int_property_sends_touch_screensaver_timeout() {
        let sock_path = std::env::temp_dir().join(format!(
            "kindle-os-activity-dbus-{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            server_sasl_handshake(&mut conn);
            let (hello_serial, _) = read_request(&mut conn);
            conn.write_all(&build_u32_reply(10, hello_serial, None))
                .unwrap();

            let (set_serial, body) = read_request(&mut conn);
            assert_eq!(body, 1i32.to_le_bytes());
            conn.write_all(&build_u32_reply(11, set_serial, Some(0)))
                .unwrap();
        });

        set_int_property(
            Some(&sock_path),
            POWERD_SERVICE,
            TOUCH_SCREENSAVER_PROP,
            1,
            Duration::from_secs(2),
        )
        .unwrap();

        server.join().unwrap();
        let _ = std::fs::remove_file(&sock_path);
    }

    #[test]
    fn native_dbus_set_int_property_rejects_nonzero_lipc_status() {
        let sock_path = std::env::temp_dir().join(format!(
            "kindle-os-activity-dbus-err-{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            server_sasl_handshake(&mut conn);
            let (hello_serial, _) = read_request(&mut conn);
            conn.write_all(&build_u32_reply(10, hello_serial, None))
                .unwrap();

            let (set_serial, _) = read_request(&mut conn);
            conn.write_all(&build_u32_reply(11, set_serial, Some(5)))
                .unwrap();
        });

        let err = set_int_property(
            Some(&sock_path),
            POWERD_SERVICE,
            TOUCH_SCREENSAVER_PROP,
            1,
            Duration::from_secs(2),
        )
        .unwrap_err();
        assert!(err.to_string().contains("status 5"));

        server.join().unwrap();
        let _ = std::fs::remove_file(&sock_path);
    }
}
