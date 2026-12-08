//! Zero-dependency pure-Rust direct Unix-socket D-Bus 1.0 observer and LIPC
//! client for Kindle `com.lab126.powerd` lifecycle signals and read-only LIPC
//! string properties (`std` + `libc` only).

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::powerd::PowerdEvent;

pub const DEFAULT_SYSTEM_BUS_SOCKET: &str = "/var/run/dbus/system_bus_socket";
pub const BLANKET_SERVICE: &str = "com.lab126.blanket";
pub const LIPC_DEFAULT_PATH: &str = "/default";
pub const LIPC_MAX_STRING_BYTES: usize = 128;

const MAX_SASL_LINE_BYTES: usize = 512;
const MAX_FRAME_BYTES: usize = 65_536;
const MAX_QUEUED_SIGNALS: usize = 64;

const DBUS_SERVICE: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const DBUS_INTERFACE: &str = "org.freedesktop.DBus";

const MSG_METHOD_CALL: u8 = 1;
const MSG_METHOD_RETURN: u8 = 2;
const MSG_ERROR: u8 = 3;
const MSG_SIGNAL: u8 = 4;

const FIELD_PATH: u8 = 1;
const FIELD_INTERFACE: u8 = 2;
const FIELD_MEMBER: u8 = 3;
const FIELD_ERROR_NAME: u8 = 4;
const FIELD_REPLY_SERIAL: u8 = 5;
const FIELD_DESTINATION: u8 = 6;
const FIELD_SIGNATURE: u8 = 8;

/// Parse a D-Bus `unix:path=...` address string, percent-decoding the path and
/// enforcing that it is an absolute path without NUL bytes.
pub fn parse_unix_bus_address(address: &str) -> io::Result<PathBuf> {
    let first = address.split(';').next().unwrap_or_default();
    let rest = first.strip_prefix("unix:").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "DBUS_SYSTEM_BUS_ADDRESS must use unix:path=",
        )
    })?;
    for pair in rest.split(',') {
        if let Some(raw_path) = pair.strip_prefix("path=") {
            let decoded = percent_decode(raw_path)?;
            if !decoded.starts_with('/') || decoded.bytes().any(|b| b == 0) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "D-Bus Unix socket path must be absolute without NUL bytes",
                ));
            }
            return Ok(PathBuf::from(decoded));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "DBUS_SYSTEM_BUS_ADDRESS missing path= parameter",
    ))
}

/// Resolve the system D-Bus Unix socket path from `DBUS_SYSTEM_BUS_ADDRESS` or
/// fall back to [`DEFAULT_SYSTEM_BUS_SOCKET`] when unset, returning an error if
/// `DBUS_SYSTEM_BUS_ADDRESS` is set but malformed.
pub fn system_bus_socket_path() -> io::Result<PathBuf> {
    match std::env::var("DBUS_SYSTEM_BUS_ADDRESS") {
        Ok(address) => parse_unix_bus_address(&address),
        Err(std::env::VarError::NotPresent) => Ok(PathBuf::from(DEFAULT_SYSTEM_BUS_SOCKET)),
        Err(std::env::VarError::NotUnicode(_)) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "DBUS_SYSTEM_BUS_ADDRESS is not valid UTF-8",
        )),
    }
}

/// Resolved system D-Bus Unix socket path (`DBUS_SYSTEM_BUS_ADDRESS`
/// `unix:path=...` with percent-decoding, or `/var/run/dbus/system_bus_socket`).
pub fn resolve_system_bus_socket() -> PathBuf {
    if let Ok(addr) = std::env::var("DBUS_SYSTEM_BUS_ADDRESS")
        && let Ok(path) = parse_unix_bus_address(&addr)
    {
        return path;
    }
    PathBuf::from(DEFAULT_SYSTEM_BUS_SOCKET)
}

/// Evaluate whether a `com.lab126.blanket` `load` LIPC string response
/// indicates that Kindle cover-sleep presentation is supported (i.e. non-empty,
/// bounded printable ASCII, and not an ad-supported `ad_screensaver` device).
pub fn is_cover_sleep_supported(blanket_load_value: &str) -> bool {
    let bytes = blanket_load_value.as_bytes();
    if bytes.is_empty() || bytes.len() > LIPC_MAX_STRING_BYTES {
        return false;
    }
    if !bytes.iter().all(|&b| matches!(b, 9 | 10 | 13 | 32..=126)) {
        return false;
    }
    if blanket_load_value.trim().is_empty() || blanket_load_value.contains("ad_screensaver") {
        return false;
    }
    true
}

fn percent_decode(raw: &str) -> io::Result<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "truncated percent escape in D-Bus address",
                ));
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn hex_nibble(byte: u8) -> io::Result<u8> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid hex escape in D-Bus address",
        )),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PowerdSignal {
    pub interface: String,
    pub member: String,
    pub event: Option<PowerdEvent>,
}

fn frame_to_signal(frame: &ParsedFrame) -> PowerdSignal {
    PowerdSignal {
        event: (frame.interface == "com.lab126.powerd")
            .then(|| PowerdEvent::from_signal_name(&frame.member))
            .flatten(),
        interface: frame.interface.clone(),
        member: frame.member.clone(),
    }
}

/// Shared non-blocking buffered D-Bus 1.0 Unix-socket connection.
#[derive(Debug)]
struct DbusConn {
    stream: UnixStream,
    read_buf: Vec<u8>,
    next_serial: u32,
}

impl DbusConn {
    fn connect_and_hello(
        path: &Path,
        deadline: Instant,
        mut on_signal: impl FnMut(PowerdSignal),
    ) -> io::Result<Self> {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "D-Bus connection deadline expired",
            ));
        }
        let stream = UnixStream::connect(path)?;
        stream.set_nonblocking(true)?;
        let mut conn = Self {
            stream,
            read_buf: Vec::with_capacity(4096),
            next_serial: 1,
        };
        conn.sasl_auth_external(deadline)?;
        conn.call_hello(deadline, &mut on_signal)?;
        Ok(conn)
    }

    fn raw_fd(&self) -> RawFd {
        self.stream.as_raw_fd()
    }

    fn alloc_serial(&mut self) -> io::Result<u32> {
        let s = self.next_serial;
        self.next_serial = s.checked_add(1).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "D-Bus serial overflow")
        })?;
        Ok(s)
    }

    fn alloc_serial_range(&mut self, count: usize) -> io::Result<(u32, u32)> {
        let base = self.next_serial;
        let count_u32 = u32::try_from(count).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "D-Bus batch size overflow")
        })?;
        let end = base.checked_add(count_u32).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "D-Bus serial overflow")
        })?;
        self.next_serial = end;
        Ok((base, end))
    }

    fn sasl_auth_external(&mut self, deadline: Instant) -> io::Result<()> {
        // SAFETY: `geteuid` is always safe and side-effect free.
        let uid = unsafe { libc::geteuid() };
        let uid_str = uid.to_string();
        let mut hex_uid = String::with_capacity(uid_str.len() * 2);
        for byte in uid_str.as_bytes() {
            hex_uid.push_str(&format!("{byte:02x}"));
        }
        let req = format!("\0AUTH EXTERNAL {hex_uid}\r\n");
        self.write_all_until(req.as_bytes(), deadline)?;

        let line = self.read_sasl_line_until(deadline)?;
        let Some(guid) = line.strip_prefix(b"OK ") else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "D-Bus SASL EXTERNAL rejected: {}",
                    String::from_utf8_lossy(&line)
                ),
            ));
        };
        if guid.is_empty() || !guid.iter().all(|b| b.is_ascii_hexdigit()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "D-Bus SASL OK line has invalid GUID",
            ));
        }
        self.write_all_until(b"BEGIN\r\n", deadline)?;
        Ok(())
    }

    fn call_hello(
        &mut self,
        deadline: Instant,
        on_signal: &mut impl FnMut(PowerdSignal),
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
        self.write_all_until(&msg, deadline)?;
        loop {
            let frame = self.read_frame_until(deadline)?;
            if frame.msg_type == MSG_SIGNAL {
                on_signal(frame_to_signal(&frame));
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

    fn add_match_rules(
        &mut self,
        rules: &[&str],
        deadline: Instant,
        on_signal: &mut impl FnMut(PowerdSignal),
    ) -> io::Result<()> {
        if rules.is_empty() {
            return Ok(());
        }
        let (base_serial, end_serial) = self.alloc_serial_range(rules.len())?;
        let mut batch = Vec::with_capacity(rules.len() * 128);
        for (offset, rule) in rules.iter().enumerate() {
            let serial = base_serial + offset as u32;
            batch.extend_from_slice(&build_method_call(
                serial,
                DBUS_PATH,
                DBUS_INTERFACE,
                "AddMatch",
                DBUS_SERVICE,
                Some(rule),
            ));
        }
        self.write_all_until(&batch, deadline)?;

        let mut pending = vec![true; rules.len()];
        let mut remaining = rules.len();
        while remaining > 0 {
            let frame = self.read_frame_until(deadline)?;
            match (frame.msg_type, frame.reply_serial) {
                (MSG_METHOD_RETURN, Some(s)) if s >= base_serial && s < end_serial => {
                    let idx = (s - base_serial) as usize;
                    if pending[idx] {
                        pending[idx] = false;
                        remaining -= 1;
                    }
                }
                (MSG_ERROR, Some(s)) if s >= base_serial && s < end_serial => {
                    let idx = (s - base_serial) as usize;
                    return Err(io::Error::other(format!(
                        "D-Bus AddMatch {} rejected (error={})",
                        rules[idx], frame.error_name
                    )));
                }
                (MSG_SIGNAL, _) => on_signal(frame_to_signal(&frame)),
                _ => {}
            }
        }
        self.drain_buffered_signals(on_signal)?;
        Ok(())
    }

    fn pipelined_lipc_queries(
        &mut self,
        queries: &[(&str, &str, &str)],
        deadline: Instant,
        mut on_signal: impl FnMut(PowerdSignal),
    ) -> io::Result<Vec<String>> {
        if queries.is_empty() {
            return Ok(Vec::new());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "D-Bus LIPC query timed out",
            ));
        }
        let (base_serial, end_serial) = self.alloc_serial_range(queries.len())?;
        let mut batch = Vec::with_capacity(queries.len() * 128);
        for (offset, &(service, object_path, property)) in queries.iter().enumerate() {
            let serial = base_serial + offset as u32;
            let member = format!("get{property}Str");
            batch.extend_from_slice(&build_method_call(
                serial,
                object_path,
                service,
                &member,
                service,
                None,
            ));
        }
        self.write_all_until(&batch, deadline)?;

        let mut results: Vec<Option<String>> = vec![None; queries.len()];
        let mut remaining = queries.len();
        while remaining > 0 {
            let frame = self.read_frame_until(deadline)?;
            match (frame.msg_type, frame.reply_serial) {
                (MSG_METHOD_RETURN, Some(s)) if s >= base_serial && s < end_serial => {
                    let idx = (s - base_serial) as usize;
                    if results[idx].is_none() {
                        let val = decode_lipc_string_reply(&frame, LIPC_MAX_STRING_BYTES)?;
                        results[idx] = Some(val);
                        remaining -= 1;
                    }
                }
                (MSG_ERROR, Some(s)) if s >= base_serial && s < end_serial => {
                    let idx = (s - base_serial) as usize;
                    let (service, _, property) = queries[idx];
                    self.drain_buffered_signals(&mut on_signal)?;
                    return Err(io::Error::other(format!(
                        "LIPC {service}.{property} rejected (type={}, error={})",
                        frame.msg_type, frame.error_name
                    )));
                }
                (MSG_SIGNAL, _) => on_signal(frame_to_signal(&frame)),
                _ => {}
            }
        }
        self.drain_buffered_signals(&mut on_signal)?;
        Ok(results
            .into_iter()
            .map(|v| v.expect("all pipelined replies matched"))
            .collect())
    }

    fn drain_buffered_signals(
        &mut self,
        on_signal: &mut impl FnMut(PowerdSignal),
    ) -> io::Result<()> {
        while let Some(frame) = try_decode_frame(&mut self.read_buf)? {
            if frame.msg_type == MSG_SIGNAL {
                on_signal(frame_to_signal(&frame));
            }
        }
        Ok(())
    }

    fn drain_available(
        &mut self,
        mut on_signal: impl FnMut(PowerdSignal) -> bool,
    ) -> io::Result<bool> {
        while let Some(frame) = try_decode_frame(&mut self.read_buf)? {
            if frame.msg_type == MSG_SIGNAL && !on_signal(frame_to_signal(&frame)) {
                return Ok(false);
            }
        }
        let mut chunk = [0u8; 4096];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "D-Bus peer closed connection",
                    ));
                }
                Ok(count) => {
                    if self.read_buf.len().saturating_add(count) > MAX_FRAME_BYTES * 2 {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "D-Bus receive buffer exceeded bounds",
                        ));
                    }
                    self.read_buf.extend_from_slice(&chunk[..count]);
                    while let Some(frame) = try_decode_frame(&mut self.read_buf)? {
                        if frame.msg_type == MSG_SIGNAL && !on_signal(frame_to_signal(&frame)) {
                            return Ok(false);
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    while let Some(frame) = try_decode_frame(&mut self.read_buf)? {
                        if frame.msg_type == MSG_SIGNAL && !on_signal(frame_to_signal(&frame)) {
                            return Ok(false);
                        }
                    }
                    return Ok(true);
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn write_all_until(&mut self, mut bytes: &[u8], deadline: Instant) -> io::Result<()> {
        while !bytes.is_empty() {
            match self.stream.write(bytes) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "D-Bus socket closed during write",
                    ));
                }
                Ok(written) => bytes = &bytes[written..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    poll_single(self.stream.as_raw_fd(), libc::POLLOUT, deadline)?;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn read_sasl_line_until(&mut self, deadline: Instant) -> io::Result<Vec<u8>> {
        let mut chunk = [0u8; 256];
        loop {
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
                Ok(count) => self.read_buf.extend_from_slice(&chunk[..count]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    poll_single(self.stream.as_raw_fd(), libc::POLLIN, deadline)?;
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn read_frame_until(&mut self, deadline: Instant) -> io::Result<ParsedFrame> {
        let mut chunk = [0u8; 4096];
        loop {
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
                Ok(count) => {
                    if self.read_buf.len().saturating_add(count) > MAX_FRAME_BYTES * 2 {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "D-Bus receive buffer exceeded bounds",
                        ));
                    }
                    self.read_buf.extend_from_slice(&chunk[..count]);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    poll_single(self.stream.as_raw_fd(), libc::POLLIN, deadline)?;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

fn poll_single(fd: RawFd, events: libc::c_short, deadline: Instant) -> io::Result<()> {
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "D-Bus deadline expired",
            ));
        }
        let wait_ms = (deadline - now)
            .as_millis()
            .saturating_add(1)
            .min(i32::MAX as u128) as i32;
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
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "D-Bus deadline expired",
            ));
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

/// Reusable pure-Rust D-Bus 1.0 client for synchronous and pipelined Kindle
/// LIPC string property reads.
#[derive(Debug)]
pub struct DbusLipcClient {
    conn: DbusConn,
}

impl DbusLipcClient {
    /// Connect to `socket_path` (or the resolved system bus when `None`),
    /// complete SASL `EXTERNAL` auth, and send `org.freedesktop.DBus.Hello`.
    pub fn connect(socket_path: Option<&Path>, timeout: Duration) -> io::Result<Self> {
        Self::connect_deadline(socket_path, Instant::now() + timeout)
    }

    pub fn connect_deadline(socket_path: Option<&Path>, deadline: Instant) -> io::Result<Self> {
        let path = match socket_path {
            Some(p) => p.to_path_buf(),
            None => system_bus_socket_path()?,
        };
        let conn = DbusConn::connect_and_hello(&path, deadline, |_| {})?;
        Ok(Self { conn })
    }

    pub fn raw_fd(&self) -> RawFd {
        self.conn.raw_fd()
    }

    /// Query a single read-only LIPC string property (`get<Property>Str` at `/default`).
    pub fn get_lipc_string_property(
        &mut self,
        service: &str,
        property: &str,
        timeout: Duration,
    ) -> io::Result<String> {
        let mut values = self.get_lipc_string_properties(
            service,
            LIPC_DEFAULT_PATH,
            &[property],
            timeout,
        )?;
        Ok(values.pop().expect("single LIPC query returns one value"))
    }

    /// Pipeline multiple read-only LIPC string property queries for `service`
    /// at `object_path` in a single write, matching replies out-of-order by
    /// `reply_serial`.
    pub fn get_lipc_string_properties(
        &mut self,
        service: &str,
        object_path: &str,
        properties: &[&str],
        timeout: Duration,
    ) -> io::Result<Vec<String>> {
        let queries: Vec<(&str, &str, &str)> = properties
            .iter()
            .map(|&prop| (service, object_path, prop))
            .collect();
        self.conn
            .pipelined_lipc_queries(&queries, Instant::now() + timeout, |_| {})
    }

    /// Pipeline multiple read-only LIPC string property queries across one or
    /// more `(service, property)` pairs (at `/default`) in a single write,
    /// matching replies out-of-order by `reply_serial`.
    pub fn get_lipc_string_properties_batch(
        &mut self,
        queries: &[(&str, &str)],
        timeout: Duration,
    ) -> io::Result<Vec<String>> {
        self.get_lipc_string_properties_batch_deadline(queries, Instant::now() + timeout)
    }

    pub fn get_lipc_string_properties_batch_deadline(
        &mut self,
        queries: &[(&str, &str)],
        deadline: Instant,
    ) -> io::Result<Vec<String>> {
        let expanded: Vec<(&str, &str, &str)> = queries
            .iter()
            .map(|&(svc, prop)| (svc, LIPC_DEFAULT_PATH, prop))
            .collect();
        self.conn.pipelined_lipc_queries(&expanded, deadline, |_| {})
    }

    /// Best-effort single-round-trip LIPC `com.lab126.blanket` `load` probe.
    /// Any timeout, error, or ad-screensaver response returns `false`.
    pub fn probe_blanket_cover_sleep(&mut self, timeout: Duration) -> bool {
        self.get_lipc_string_property(BLANKET_SERVICE, "load", timeout)
            .map(|value| is_cover_sleep_supported(&value))
            .unwrap_or(false)
    }
}

impl AsRawFd for DbusLipcClient {
    fn as_raw_fd(&self) -> RawFd {
        self.conn.raw_fd()
    }
}

/// Direct Unix-socket D-Bus 1.0 subscriber for `com.lab126.powerd` signals
/// with non-blocking buffered framing and interleaved LIPC property queries.
#[derive(Debug)]
pub struct PowerdObserver {
    conn: DbusConn,
    queued: VecDeque<PowerdSignal>,
}

impl PowerdObserver {
    /// Connect to `socket_path` (or the default Kindle system bus when `None`),
    /// complete SASL `EXTERNAL` auth, send `Hello`, and subscribe to
    /// `com.lab126.powerd` signals before `timeout`.
    pub fn connect(socket_path: Option<&Path>, timeout: Duration) -> io::Result<Self> {
        Self::connect_with_match_rules(
            socket_path,
            &["type='signal',interface='com.lab126.powerd'"],
            timeout,
        )
    }

    /// Connect and synchronously register an explicit list of D-Bus `AddMatch`
    /// rules (pipelined in one write, waiting for every `METHOD_RETURN`).
    pub fn connect_with_match_rules(
        socket_path: Option<&Path>,
        match_rules: &[&str],
        timeout: Duration,
    ) -> io::Result<Self> {
        let path = socket_path
            .map(Path::to_path_buf)
            .unwrap_or_else(resolve_system_bus_socket);
        let deadline = Instant::now() + timeout;
        let mut queued = VecDeque::new();
        let mut conn = DbusConn::connect_and_hello(&path, deadline, |sig| {
            if queued.len() < MAX_QUEUED_SIGNALS {
                queued.push_back(sig);
            }
        })?;
        conn.add_match_rules(match_rules, deadline, &mut |sig| {
            if queued.len() < MAX_QUEUED_SIGNALS {
                queued.push_back(sig);
            }
        })?;
        Ok(Self { conn, queued })
    }

    pub fn as_raw_fd(&self) -> i32 {
        self.conn.raw_fd()
    }

    pub fn raw_fd(&self) -> RawFd {
        self.conn.raw_fd()
    }

    pub fn pop_queued_signal(&mut self) -> Option<PowerdSignal> {
        self.queued.pop_front()
    }

    pub fn has_queued_or_partial(&self) -> bool {
        !self.queued.is_empty() || !self.conn.read_buf.is_empty()
    }

    /// Drain all immediately available bytes from the non-blocking D-Bus
    /// socket, decoding complete frames and buffering partial reads.
    ///
    /// Returns `Ok(true)` once the socket reports `WouldBlock`, `Ok(false)` if
    /// the internal signal queue reached its cap (`64`), or `Err` on EOF or
    /// protocol error.
    pub fn drain_available(&mut self) -> io::Result<bool> {
        let queued = &mut self.queued;
        self.conn.drain_available(|sig| {
            if queued.len() >= MAX_QUEUED_SIGNALS {
                return false;
            }
            queued.push_back(sig);
            queued.len() < MAX_QUEUED_SIGNALS
        })
    }

    /// Non-blocking drain of one immediately available signal, buffering any
    /// partial frame without blocking and returning `Ok(None)` when no complete
    /// signal is ready.
    pub fn poll_signal_nonblocking(&mut self) -> io::Result<Option<PowerdSignal>> {
        if let Some(sig) = self.queued.pop_front() {
            return Ok(Some(sig));
        }
        let _ = self.drain_available()?;
        Ok(self.queued.pop_front())
    }

    /// Execute a read-only LIPC `get<Property>Str` query on this same D-Bus
    /// connection, queueing any interleaved signals that arrive before the
    /// reply so zero power events are ever lost.
    pub fn lipc_get_string(
        &mut self,
        service: &str,
        property: &str,
        timeout: Duration,
    ) -> io::Result<String> {
        let mut values = self.get_lipc_string_properties(
            service,
            LIPC_DEFAULT_PATH,
            &[property],
            timeout,
        )?;
        Ok(values.pop().expect("single LIPC query returns one value"))
    }

    /// Pipeline multiple read-only LIPC string property queries for `service`
    /// at `object_path` on this connection, matching replies out-of-order by
    /// `reply_serial` while queueing interleaved signals.
    pub fn get_lipc_string_properties(
        &mut self,
        service: &str,
        object_path: &str,
        properties: &[&str],
        timeout: Duration,
    ) -> io::Result<Vec<String>> {
        let queries: Vec<(&str, &str, &str)> = properties
            .iter()
            .map(|&prop| (service, object_path, prop))
            .collect();
        let queued = &mut self.queued;
        self.conn
            .pipelined_lipc_queries(&queries, Instant::now() + timeout, |sig| {
                if queued.len() < MAX_QUEUED_SIGNALS {
                    queued.push_back(sig);
                }
            })
    }

    /// Pipeline multiple read-only LIPC string property queries across
    /// `(service, property)` pairs (at `/default`) on this connection,
    /// matching replies out-of-order by `reply_serial` while queueing
    /// interleaved signals.
    pub fn get_lipc_string_properties_batch(
        &mut self,
        queries: &[(&str, &str)],
        timeout: Duration,
    ) -> io::Result<Vec<String>> {
        self.get_lipc_string_properties_batch_deadline(queries, Instant::now() + timeout)
    }

    pub fn get_lipc_string_properties_batch_deadline(
        &mut self,
        queries: &[(&str, &str)],
        deadline: Instant,
    ) -> io::Result<Vec<String>> {
        let expanded: Vec<(&str, &str, &str)> = queries
            .iter()
            .map(|&(svc, prop)| (svc, LIPC_DEFAULT_PATH, prop))
            .collect();
        let queued = &mut self.queued;
        self.conn
            .pipelined_lipc_queries(&expanded, deadline, |sig| {
                if queued.len() < MAX_QUEUED_SIGNALS {
                    queued.push_back(sig);
                }
            })
    }

    /// Best-effort single-round-trip LIPC `com.lab126.blanket` `load` probe
    /// over this connection while preserving any interleaved power signals.
    pub fn probe_blanket_cover_sleep(&mut self, timeout: Duration) -> bool {
        self.probe_blanket_cover_sleep_deadline(Instant::now() + timeout)
    }

    pub fn probe_blanket_cover_sleep_deadline(&mut self, deadline: Instant) -> bool {
        self.get_lipc_string_properties_batch_deadline(&[(BLANKET_SERVICE, "load")], deadline)
            .ok()
            .and_then(|mut values| values.pop())
            .map(|value| is_cover_sleep_supported(&value))
            .unwrap_or(false)
    }

    /// Poll for the next signal up to `timeout`.
    /// Returns `Ok(None)` on timeout, `Ok(Some(sig))` on signal, or `Err` on EOF/error.
    pub fn poll_signal(&mut self, timeout: Duration) -> io::Result<Option<PowerdSignal>> {
        if let Some(sig) = self.queued.pop_front() {
            return Ok(Some(sig));
        }
        let deadline = Instant::now() + timeout;
        loop {
            let _ = self.drain_available()?;
            if let Some(sig) = self.queued.pop_front() {
                return Ok(Some(sig));
            }
            match poll_single(self.conn.raw_fd(), libc::POLLIN, deadline) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::TimedOut => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }
}

impl AsRawFd for PowerdObserver {
    fn as_raw_fd(&self) -> RawFd {
        self.conn.raw_fd()
    }
}

struct ParsedFrame {
    big_endian: bool,
    msg_type: u8,
    reply_serial: Option<u32>,
    interface: String,
    member: String,
    error_name: String,
    body_sig: String,
    body: Vec<u8>,
}

fn decode_lipc_string_reply(frame: &ParsedFrame, max_len: usize) -> io::Result<String> {
    if frame.body_sig == "s" {
        if frame.body.len() < 4 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated D-Bus string reply",
            ));
        }
        let slen = read_u32(&frame.body[0..4], frame.big_endian) as usize;
        if slen > max_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("LIPC property value exceeded {max_len} bytes"),
            ));
        }
        let end = 4usize.checked_add(slen).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "LIPC string length overflow")
        })?;
        if end + 1 > frame.body.len() || frame.body[end] != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "malformed LIPC string framing",
            ));
        }
        let raw = &frame.body[4..end];
        if raw.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "LIPC property value contains NUL byte",
            ));
        }
        return std::str::from_utf8(raw)
            .map(str::to_owned)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e));
    }

    if frame.body.len() < 8 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "truncated LIPC reply body",
        ));
    }
    let status = read_u32(&frame.body[0..4], frame.big_endian);
    if status != 0 {
        return Err(io::Error::other(format!(
            "LIPC property query rejected with status {status}"
        )));
    }
    let slen = read_u32(&frame.body[4..8], frame.big_endian) as usize;
    if slen > max_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("LIPC property value exceeded {max_len} bytes"),
        ));
    }
    let end = 8usize.checked_add(slen).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "LIPC string length overflow")
    })?;
    if end + 1 > frame.body.len() || frame.body[end] != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "malformed LIPC reply string framing",
        ));
    }
    let raw = &frame.body[8..end];
    if raw.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "LIPC property value contains NUL byte",
        ));
    }
    std::str::from_utf8(raw)
        .map(str::to_owned)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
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
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid D-Bus endian marker: {other:#x}"),
            ));
        }
    };
    let msg_type = buf[1];
    if !(1..=4).contains(&msg_type) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid D-Bus message type: {msg_type}"),
        ));
    }
    if buf[3] != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported D-Bus protocol version: {}", buf[3]),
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

    let mut parsed = parse_header_fields(msg_type, &buf[16..fields_end], big_endian)?;
    if msg_type == MSG_METHOD_RETURN && body_len > 0 {
        parsed.body = buf[header_total..total_len].to_vec();
    }
    buf.drain(..total_len);
    Ok(Some(parsed))
}

fn parse_header_fields(
    msg_type: u8,
    fields: &[u8],
    big_endian: bool,
) -> io::Result<ParsedFrame> {
    let mut out = ParsedFrame {
        big_endian,
        msg_type,
        reply_serial: None,
        interface: String::new(),
        member: String::new(),
        error_name: String::new(),
        body_sig: String::new(),
        body: Vec::new(),
    };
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
        if pos + sig_len + 1 > fields.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated D-Bus signature",
            ));
        }
        let sig = &fields[pos..pos + sig_len];
        if fields[pos + sig_len] != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unterminated D-Bus field signature",
            ));
        }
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
                let text = std::str::from_utf8(&fields[pos..pos + slen])
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
                    .to_owned();
                pos += slen + 1;
                match code {
                    FIELD_INTERFACE => out.interface = text,
                    FIELD_MEMBER => out.member = text,
                    FIELD_ERROR_NAME => out.error_name = text,
                    _ => {}
                }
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
    Ok(out)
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
    string_arg: Option<&str>,
) -> Vec<u8> {
    let mut fields = Vec::with_capacity(128);
    push_header_str(&mut fields, FIELD_PATH, b'o', path);
    push_header_str(&mut fields, FIELD_INTERFACE, b's', interface);
    push_header_str(&mut fields, FIELD_MEMBER, b's', member);
    push_header_str(&mut fields, FIELD_DESTINATION, b's', destination);

    let mut body = Vec::new();
    if let Some(arg) = string_arg {
        push_header_sig(&mut fields, FIELD_SIGNATURE, "s");
        push_dbus_str(&mut body, arg);
    }

    let mut msg = Vec::with_capacity(16 + fields.len() + 8 + body.len());
    msg.push(b'l'); // little-endian
    msg.push(MSG_METHOD_CALL);
    msg.push(0); // flags
    msg.push(1); // protocol version 1
    msg.extend_from_slice(&(body.len() as u32).to_le_bytes());
    msg.extend_from_slice(&serial.to_le_bytes());
    msg.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    msg.extend_from_slice(&fields);
    align_vec(&mut msg, 8);
    msg.extend_from_slice(&body);
    msg
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::thread;

    fn build_reply(serial: u32, reply_serial: u32) -> Vec<u8> {
        let mut fields = Vec::new();
        align_vec(&mut fields, 8);
        fields.extend_from_slice(&[FIELD_REPLY_SERIAL, 1, b'u', 0]);
        align_vec(&mut fields, 4);
        fields.extend_from_slice(&reply_serial.to_le_bytes());
        let mut msg = Vec::new();
        msg.extend_from_slice(&[b'l', MSG_METHOD_RETURN, 0, 1]);
        msg.extend_from_slice(&0u32.to_le_bytes());
        msg.extend_from_slice(&serial.to_le_bytes());
        msg.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        msg.extend_from_slice(&fields);
        align_vec(&mut msg, 8);
        msg
    }

    fn build_lipc_reply(
        serial: u32,
        reply_serial: u32,
        status: u32,
        value: Option<&str>,
        big_endian: bool,
    ) -> Vec<u8> {
        let mut body = Vec::new();
        let u32_bytes = |v: u32| {
            if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        body.extend_from_slice(&u32_bytes(status));
        if let Some(text) = value {
            body.extend_from_slice(&u32_bytes(text.len() as u32));
            body.extend_from_slice(text.as_bytes());
            body.push(0);
        }
        let mut fields = Vec::new();
        align_vec(&mut fields, 8);
        fields.extend_from_slice(&[FIELD_REPLY_SERIAL, 1, b'u', 0]);
        fields.extend_from_slice(&u32_bytes(reply_serial));
        let sig = if value.is_some() { "us" } else { "u" };
        push_header_sig(&mut fields, FIELD_SIGNATURE, sig);

        let mut msg = Vec::new();
        msg.extend_from_slice(&[if big_endian { b'B' } else { b'l' }, MSG_METHOD_RETURN, 0, 1]);
        msg.extend_from_slice(&u32_bytes(body.len() as u32));
        msg.extend_from_slice(&u32_bytes(serial));
        msg.extend_from_slice(&u32_bytes(fields.len() as u32));
        msg.extend_from_slice(&fields);
        align_vec(&mut msg, 8);
        msg.extend_from_slice(&body);
        msg
    }

    fn build_signal(serial: u32, interface: &str, member: &str) -> Vec<u8> {
        let mut fields = Vec::new();
        push_header_str(&mut fields, FIELD_INTERFACE, b's', interface);
        push_header_str(&mut fields, FIELD_MEMBER, b's', member);
        let mut msg = Vec::new();
        msg.extend_from_slice(&[b'l', MSG_SIGNAL, 0, 1]);
        msg.extend_from_slice(&0u32.to_le_bytes());
        msg.extend_from_slice(&serial.to_le_bytes());
        msg.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        msg.extend_from_slice(&fields);
        align_vec(&mut msg, 8);
        msg
    }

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

    fn read_one_request_serial(conn: &mut UnixStream) -> u32 {
        let mut fixed = [0u8; 16];
        conn.read_exact(&mut fixed).unwrap();
        let body_len = u32::from_le_bytes(fixed[4..8].try_into().unwrap()) as usize;
        let serial = u32::from_le_bytes(fixed[8..12].try_into().unwrap());
        let flen = u32::from_le_bytes(fixed[12..16].try_into().unwrap()) as usize;
        let pad = (8 - (flen % 8)) % 8;
        let mut rest = vec![0u8; flen + pad + body_len];
        conn.read_exact(&mut rest).unwrap();
        serial
    }

    #[test]
    fn percent_decode_and_unix_bus_address_parsing() {
        assert_eq!(
            parse_unix_bus_address("unix:path=/tmp/test%20bus.sock,guid=1234").unwrap(),
            PathBuf::from("/tmp/test bus.sock")
        );
        assert_eq!(
            parse_unix_bus_address("unix:guid=abc,path=/var/run/dbus/system%2Dbus;tcp:host=127.0.0.1")
                .unwrap(),
            PathBuf::from("/var/run/dbus/system-bus")
        );
        assert!(parse_unix_bus_address("tcp:host=127.0.0.1,port=1234").is_err());
        assert!(parse_unix_bus_address("unix:abstract=/tmp/foo").is_err());
        assert!(parse_unix_bus_address("unix:path=/tmp/bad%2").is_err());
        assert!(parse_unix_bus_address("unix:path=/tmp/bad%ZZ").is_err());
        assert!(parse_unix_bus_address("unix:path=relative/socket").is_err());
        assert!(parse_unix_bus_address("unix:path=/tmp/nul%00sock").is_err());
    }

    #[test]
    fn blanket_cover_sleep_value_validation() {
        assert!(is_cover_sleep_supported("screensaver langpicker"));
        assert!(!is_cover_sleep_supported("screensaver ad_screensaver"));
        assert!(!is_cover_sleep_supported("   \n"));
        assert!(!is_cover_sleep_supported(""));
        assert!(!is_cover_sleep_supported(&"x".repeat(LIPC_MAX_STRING_BYTES + 1)));
        assert!(!is_cover_sleep_supported("bad\x01char"));
    }

    #[test]
    fn powerd_observer_authenticates_subscribes_and_receives_interleaved_signals() {
        let sock_path = std::env::temp_dir().join(format!(
            "kindle-hw-powerd-test-{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).expect("bind mock D-Bus socket");

        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            server_sasl_handshake(&mut conn);

            let hello_serial = read_one_request_serial(&mut conn);
            conn.write_all(&build_reply(10, hello_serial)).unwrap();

            let match_serial = read_one_request_serial(&mut conn);
            // Send an interleaved signal BEFORE the AddMatch reply to verify queuing!
            conn.write_all(&build_signal(11, "com.lab126.powerd", "goingToScreenSaver"))
                .unwrap();
            conn.write_all(&build_reply(12, match_serial)).unwrap();

            // Answer an interleaved LIPC string property query while delivering a signal first.
            let lipc_serial = read_one_request_serial(&mut conn);
            conn.write_all(&build_signal(13, "com.lab126.powerd", "exitingScreenSaver"))
                .unwrap();
            conn.write_all(&build_lipc_reply(14, lipc_serial, 0, Some("Active"), false))
                .unwrap();
            let _ = done_rx.recv_timeout(Duration::from_secs(2));
        });

        let mut obs =
            PowerdObserver::connect(Some(&sock_path), Duration::from_secs(2)).expect("connect");
        let state = obs
            .lipc_get_string("com.lab126.powerd", "state", Duration::from_secs(2))
            .expect("lipc_get_string");
        assert_eq!(state, "Active");

        let first = obs
            .poll_signal_nonblocking()
            .expect("poll first")
            .expect("first signal");
        assert_eq!(first.event, Some(PowerdEvent::GoingToScreenSaver));

        let second = obs
            .poll_signal_nonblocking()
            .expect("poll second")
            .expect("second signal");
        assert_eq!(second.event, Some(PowerdEvent::ExitingScreenSaver));
        assert!(obs.poll_signal_nonblocking().unwrap().is_none());

        let _ = done_tx.send(());
        server.join().unwrap();
        let _ = std::fs::remove_file(&sock_path);
    }

    #[test]
    fn dbus_lipc_client_pipelines_out_of_order_replies_and_probes_blanket() {
        let sock_path = std::env::temp_dir().join(format!(
            "kindle-hw-lipc-pipeline-{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).expect("bind mock D-Bus socket");

        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            server_sasl_handshake(&mut conn);

            let hello_serial = read_one_request_serial(&mut conn);
            conn.write_all(&build_reply(10, hello_serial)).unwrap();

            // Receive 3 pipelined requests and reply out-of-order (s3 -> s1 -> s2 big-endian).
            let s1 = read_one_request_serial(&mut conn);
            let s2 = read_one_request_serial(&mut conn);
            let s3 = read_one_request_serial(&mut conn);
            conn.write_all(&build_lipc_reply(11, s3, 0, Some("U"), false))
                .unwrap();
            conn.write_all(&build_lipc_reply(12, s1, 0, Some("active"), false))
                .unwrap();
            conn.write_all(&build_lipc_reply(13, s2, 0, Some("Y8INV"), true))
                .unwrap();

            // Blanket cover-sleep probe (supported)
            let s4 = read_one_request_serial(&mut conn);
            conn.write_all(&build_lipc_reply(
                14,
                s4,
                0,
                Some("screensaver langpicker"),
                false,
            ))
            .unwrap();

            // Blanket cover-sleep probe (ad_screensaver -> false)
            let s5 = read_one_request_serial(&mut conn);
            conn.write_all(&build_lipc_reply(
                15,
                s5,
                0,
                Some("screensaver ad_screensaver"),
                false,
            ))
            .unwrap();
        });

        let mut client =
            DbusLipcClient::connect(Some(&sock_path), Duration::from_secs(2)).unwrap();
        let values = client
            .get_lipc_string_properties(
                "com.lab126.winmgr",
                LIPC_DEFAULT_PATH,
                &["state", "epdcMode", "accelerometer"],
                Duration::from_secs(2),
            )
            .unwrap();
        assert_eq!(values, vec!["active", "Y8INV", "U"]);
        assert!(client.probe_blanket_cover_sleep(Duration::from_secs(2)));
        assert!(!client.probe_blanket_cover_sleep(Duration::from_secs(2)));

        server.join().unwrap();
        let _ = std::fs::remove_file(&sock_path);
    }

    #[test]
    fn nonblocking_observer_buffers_partial_frames_across_reads() {
        let sock_path = std::env::temp_dir().join(format!(
            "kindle-hw-partial-frame-{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).expect("bind mock D-Bus socket");

        let (half_tx, half_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            server_sasl_handshake(&mut conn);

            let hello_serial = read_one_request_serial(&mut conn);
            conn.write_all(&build_reply(10, hello_serial)).unwrap();

            let match_serial = read_one_request_serial(&mut conn);
            conn.write_all(&build_reply(11, match_serial)).unwrap();

            let sig = build_signal(12, "com.lab126.powerd", "wakeupFromSuspend");
            let split = sig.len() / 2;
            conn.write_all(&sig[..split]).unwrap();
            conn.flush().unwrap();
            half_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            conn.write_all(&sig[split..]).unwrap();
            conn.flush().unwrap();
            let _ = done_rx.recv_timeout(Duration::from_secs(2));
        });

        let mut obs =
            PowerdObserver::connect(Some(&sock_path), Duration::from_secs(2)).unwrap();
        // Wait until first half arrives (it may already have been buffered during handshake).
        if !obs.has_queued_or_partial() {
            poll_single(
                obs.raw_fd(),
                libc::POLLIN,
                Instant::now() + Duration::from_secs(2),
            )
            .unwrap();
        }
        assert!(obs.poll_signal_nonblocking().unwrap().is_none());
        assert!(obs.has_queued_or_partial());

        // Release second half and verify the complete signal decodes cleanly.
        half_tx.send(()).unwrap();
        let sig = obs
            .poll_signal(Duration::from_secs(2))
            .unwrap()
            .expect("decoded signal after second half");
        assert_eq!(sig.event, Some(PowerdEvent::WakeupFromSuspend));
        assert!(!obs.has_queued_or_partial());

        let _ = done_tx.send(());
        server.join().unwrap();
        let _ = std::fs::remove_file(&sock_path);
    }
}
