//! Background device observations and ownership-aware reading Wi-Fi policy.
//!
//! Manages a temporary reading Wi-Fi lease on Kindle devices via LIPC
//! (`com.lab126.wifid` / `com.lab126.cmd`), tracking confirmed and attempted
//! state transitions so that:
//! - an already-disabled radio is never enabled on cleanup,
//! - manual or system changes retire ownership without fighting the user,
//! - partial setter failures restore instead of losing ownership, and
//! - explicit user network demand releases the lease and waits for a fresh
//!   connected observation taken after the request.

use std::cell::RefCell;
use std::fmt;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::dbus_powerd::{
    DbusLipcClient, LIPC_DEFAULT_PATH, LIPC_MAX_STRING_BYTES, system_bus_socket_path,
};
use crate::system::bounded_command;

pub const DEFAULT_OBSERVATION_INTERVAL: Duration = Duration::from_secs(10);
pub const DEFAULT_OBSERVATION_MAX_AGE: Duration = Duration::from_secs(45);
pub const WIFI_SERVICE: &str = "com.lab126.wifid";
pub const COMMAND_SERVICE: &str = "com.lab126.cmd";
pub const POWERD_SERVICE: &str = "com.lab126.powerd";
const NATIVE_COMMAND_TIMEOUT: Duration = Duration::from_millis(2000);
const DBUS_MAX_SASL_LINE_BYTES: usize = 512;
const DBUS_MAX_FRAME_BYTES: usize = 65_536;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevicePolicyError(String);

impl DevicePolicyError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for DevicePolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DevicePolicyError {}

impl From<io::Error> for DevicePolicyError {
    fn from(error: io::Error) -> Self {
        Self(error.to_string())
    }
}

pub type DevicePolicyResult<T> = Result<T, DevicePolicyError>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DevicePolicyCapabilities {
    pub wifi_control: bool,
    pub screensaver: bool,
    pub stylus: bool,
}

/// Unknown or expired observations are distinct from a measured false value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DevicePolicyObservation {
    pub charging: Option<bool>,
    pub wifi_connected: Option<bool>,
    pub wifi_enabled: Option<bool>,
    pub capabilities: DevicePolicyCapabilities,
    pub wifi_owned: bool,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WifiState {
    pub enabled: bool,
    pub wireless_enabled: bool,
}

/// Transport abstraction for reading and writing Kindle LIPC device properties.
pub trait DeviceServices {
    fn read(&mut self, service: &str, property: &str) -> DevicePolicyResult<String>;
    fn write(&mut self, service: &str, property: &str, value: bool) -> DevicePolicyResult<()>;
}

/// Native LIPC transport that queries/updates `com.lab126.powerd`,
/// `com.lab126.wifid`, and `com.lab126.cmd` directly over the system D-Bus Unix
/// socket first, falling back to `lipc-get-prop` / `lipc-set-prop` subprocesses
/// only when native D-Bus is unavailable.
#[derive(Debug, Default)]
pub struct NativeDeviceServices;

impl DeviceServices for NativeDeviceServices {
    fn read(&mut self, service: &str, property: &str) -> DevicePolicyResult<String> {
        if let Ok(value) = dbus_read_property_cached(service, property, NATIVE_COMMAND_TIMEOUT) {
            return Ok(value);
        }
        native_command("lipc-get-prop", &[service, property])
    }

    fn write(&mut self, service: &str, property: &str, value: bool) -> DevicePolicyResult<()> {
        let int_val = i32::from(value);
        if dbus_write_int_property_cached(service, property, int_val, NATIVE_COMMAND_TIMEOUT)
            .is_ok()
        {
            return Ok(());
        }
        native_command(
            "lipc-set-prop",
            &["-i", service, property, if value { "1" } else { "0" }],
        )
        .map(|_| ())
    }
}

/// Direct D-Bus LIPC [`DeviceServices`] backend targeting a specific Unix
/// socket path (or the resolved system bus when `None`), with persistent
/// connection reuse and transparent reconnect on EOF.
#[derive(Debug)]
pub struct DbusDeviceServices {
    socket_path: Option<PathBuf>,
    timeout: Duration,
    conn: Option<PolicyDbusConn>,
}

impl DbusDeviceServices {
    pub fn new(socket_path: Option<PathBuf>, timeout: Duration) -> Self {
        Self {
            socket_path,
            timeout,
            conn: None,
        }
    }

    fn with_conn<T>(
        &mut self,
        f: impl Fn(&mut PolicyDbusConn, Instant) -> io::Result<T>,
    ) -> DevicePolicyResult<T> {
        let deadline = Instant::now() + self.timeout;
        if let Some(conn) = self.conn.as_mut() {
            match f(conn, deadline) {
                Ok(v) => return Ok(v),
                Err(_) => self.conn = None,
            }
        }
        let mut conn = PolicyDbusConn::connect(self.socket_path.as_deref(), deadline)?;
        let res = f(&mut conn, deadline);
        if res.is_ok() {
            self.conn = Some(conn);
        }
        res.map_err(DevicePolicyError::from)
    }
}

impl DeviceServices for DbusDeviceServices {
    fn read(&mut self, service: &str, property: &str) -> DevicePolicyResult<String> {
        self.with_conn(|conn, deadline| conn.read_property(service, property, deadline))
    }

    fn write(&mut self, service: &str, property: &str, value: bool) -> DevicePolicyResult<()> {
        let int_val = i32::from(value);
        self.with_conn(|conn, deadline| conn.set_int_property(service, property, int_val, deadline))
    }
}

thread_local! {
    static POLICY_DBUS_CONN: RefCell<Option<PolicyDbusConn>> = const { RefCell::new(None) };
}

fn is_string_property(property: &str) -> bool {
    matches!(property, "cmState")
}

fn dbus_read_property_cached(
    service: &str,
    property: &str,
    timeout: Duration,
) -> io::Result<String> {
    let deadline = Instant::now() + timeout;
    // Fast-path for string properties using the shared `dbus_powerd::DbusLipcClient`
    // if no persistent policy connection is open yet, or reuse our persistent socket.
    POLICY_DBUS_CONN.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(conn) = guard.as_mut() {
            match conn.read_property(service, property, deadline) {
                Ok(val) => return Ok(val),
                Err(_) => *guard = None,
            }
        }
        if is_string_property(property) {
            if let Ok(mut client) = DbusLipcClient::connect_deadline(None, deadline) {
                if let Ok(val) = client.get_lipc_string_property(service, property, timeout) {
                    return Ok(val);
                }
            }
        }
        let mut conn = PolicyDbusConn::connect(None, deadline)?;
        let res = conn.read_property(service, property, deadline);
        if res.is_ok() {
            *guard = Some(conn);
        }
        res
    })
}

fn dbus_write_int_property_cached(
    service: &str,
    property: &str,
    value: i32,
    timeout: Duration,
) -> io::Result<()> {
    let deadline = Instant::now() + timeout;
    POLICY_DBUS_CONN.with(|slot| {
        let mut guard = slot.borrow_mut();
        if let Some(conn) = guard.as_mut() {
            match conn.set_int_property(service, property, value, deadline) {
                Ok(()) => return Ok(()),
                Err(_) => *guard = None,
            }
        }
        let mut conn = PolicyDbusConn::connect(None, deadline)?;
        let res = conn.set_int_property(service, property, value, deadline);
        if res.is_ok() {
            *guard = Some(conn);
        }
        res
    })
}

#[derive(Debug)]
struct PolicyDbusConn {
    stream: UnixStream,
    read_buf: Vec<u8>,
    next_serial: u32,
}

impl PolicyDbusConn {
    fn connect(socket_path: Option<&Path>, deadline: Instant) -> io::Result<Self> {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "D-Bus connection deadline expired",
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
        conn.sasl_auth_external(deadline)?;
        conn.call_hello(deadline)?;
        Ok(conn)
    }

    fn alloc_serial(&mut self) -> io::Result<u32> {
        let s = self.next_serial;
        self.next_serial = s.checked_add(1).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "D-Bus serial overflow")
        })?;
        Ok(s)
    }

    fn sasl_auth_external(&mut self, deadline: Instant) -> io::Result<()> {
        // SAFETY: `geteuid` has no preconditions.
        let uid = unsafe { libc::geteuid() };
        let uid_str = uid.to_string();
        let mut hex_uid = String::with_capacity(uid_str.len() * 2);
        for b in uid_str.as_bytes() {
            hex_uid.push_str(&format!("{b:02x}"));
        }
        let req = format!("\0AUTH EXTERNAL {hex_uid}\r\n");
        self.write_all_until(req.as_bytes(), deadline)?;
        let line = self.read_sasl_line_until(deadline)?;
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
        self.write_all_until(b"BEGIN\r\n", deadline)
    }

    fn call_hello(&mut self, deadline: Instant) -> io::Result<()> {
        let serial = self.alloc_serial()?;
        let msg = dbus_build_call(
            serial,
            DBUS_PATH,
            DBUS_INTERFACE,
            "Hello",
            DBUS_SERVICE,
            None,
        );
        self.write_all_until(&msg, deadline)?;
        let frame = self.wait_reply(serial, deadline)?;
        if frame.msg_type == MSG_METHOD_RETURN {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "D-Bus Hello rejected (error={})",
            frame.error_name
        )))
    }

    fn read_property(
        &mut self,
        service: &str,
        property: &str,
        deadline: Instant,
    ) -> io::Result<String> {
        if is_string_property(property) {
            match self.get_string_property(service, property, deadline) {
                Ok(val) => Ok(val),
                Err(first_err) => self
                    .get_int_property(service, property, deadline)
                    .map(|v| v.to_string())
                    .map_err(|_| first_err),
            }
        } else {
            match self.get_int_property(service, property, deadline) {
                Ok(val) => Ok(val.to_string()),
                Err(first_err) => self
                    .get_string_property(service, property, deadline)
                    .map_err(|_| first_err),
            }
        }
    }

    fn get_int_property(
        &mut self,
        service: &str,
        property: &str,
        deadline: Instant,
    ) -> io::Result<i32> {
        let serial = self.alloc_serial()?;
        let member = format!("get{property}Int");
        let msg = dbus_build_call(serial, LIPC_DEFAULT_PATH, service, &member, service, None);
        self.write_all_until(&msg, deadline)?;
        let frame = self.wait_reply(serial, deadline)?;
        if frame.msg_type != MSG_METHOD_RETURN {
            return Err(io::Error::other(format!(
                "LIPC {service}.{property} getInt error: {}",
                frame.error_name
            )));
        }
        if (frame.body_sig == "ui" || frame.body_sig == "ii") && frame.body.len() >= 8 {
            let status = dbus_read_u32(&frame.body[0..4], frame.big_endian);
            if status != 0 {
                return Err(io::Error::other(format!(
                    "LIPC {service}.{property} getInt status {status}"
                )));
            }
            let val = dbus_read_u32(&frame.body[4..8], frame.big_endian) as i32;
            return Ok(val);
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "malformed LIPC getInt reply",
        ))
    }

    fn get_string_property(
        &mut self,
        service: &str,
        property: &str,
        deadline: Instant,
    ) -> io::Result<String> {
        let serial = self.alloc_serial()?;
        let member = format!("get{property}Str");
        let msg = dbus_build_call(serial, LIPC_DEFAULT_PATH, service, &member, service, None);
        self.write_all_until(&msg, deadline)?;
        let frame = self.wait_reply(serial, deadline)?;
        if frame.msg_type != MSG_METHOD_RETURN {
            return Err(io::Error::other(format!(
                "LIPC {service}.{property} getStr error: {}",
                frame.error_name
            )));
        }
        dbus_decode_lipc_string_reply(&frame, LIPC_MAX_STRING_BYTES)
    }

    fn set_int_property(
        &mut self,
        service: &str,
        property: &str,
        value: i32,
        deadline: Instant,
    ) -> io::Result<()> {
        let serial = self.alloc_serial()?;
        let member = format!("set{property}Int");
        let msg = dbus_build_call(
            serial,
            LIPC_DEFAULT_PATH,
            service,
            &member,
            service,
            Some(value),
        );
        self.write_all_until(&msg, deadline)?;
        let frame = self.wait_reply(serial, deadline)?;
        if frame.msg_type != MSG_METHOD_RETURN {
            return Err(io::Error::other(format!(
                "LIPC {service}.{property} setInt error: {}",
                frame.error_name
            )));
        }
        if (frame.body_sig == "u" || frame.body_sig == "i") && frame.body.len() >= 4 {
            let status = dbus_read_u32(&frame.body[0..4], frame.big_endian);
            if status == 0 {
                return Ok(());
            }
            return Err(io::Error::other(format!(
                "LIPC {service}.{property} setInt status {status}"
            )));
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "malformed LIPC setInt reply",
        ))
    }

    fn wait_reply(&mut self, serial: u32, deadline: Instant) -> io::Result<PolicyDbusFrame> {
        loop {
            let frame = self.read_frame_until(deadline)?;
            if frame.msg_type == MSG_SIGNAL {
                continue;
            }
            if frame.reply_serial == Some(serial) {
                return Ok(frame);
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
                Ok(n) => bytes = &bytes[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    dbus_poll_single(self.stream.as_raw_fd(), libc::POLLOUT, deadline)?;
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
                if pos > DBUS_MAX_SASL_LINE_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "D-Bus SASL line exceeded bounds",
                    ));
                }
                let line = self.read_buf[..pos].to_vec();
                self.read_buf.drain(..pos + 2);
                return Ok(line);
            }
            if self.read_buf.len() > DBUS_MAX_SASL_LINE_BYTES {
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
                    dbus_poll_single(self.stream.as_raw_fd(), libc::POLLIN, deadline)?;
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn read_frame_until(&mut self, deadline: Instant) -> io::Result<PolicyDbusFrame> {
        let mut chunk = [0u8; 4096];
        loop {
            if let Some(frame) = dbus_try_decode_frame(&mut self.read_buf)? {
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
                    if self.read_buf.len().saturating_add(n) > DBUS_MAX_FRAME_BYTES * 2 {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "D-Bus receive buffer exceeded bounds",
                        ));
                    }
                    self.read_buf.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    dbus_poll_single(self.stream.as_raw_fd(), libc::POLLIN, deadline)?;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

struct PolicyDbusFrame {
    big_endian: bool,
    msg_type: u8,
    reply_serial: Option<u32>,
    error_name: String,
    body_sig: String,
    body: Vec<u8>,
}

fn dbus_poll_single(fd: RawFd, events: libc::c_short, deadline: Instant) -> io::Result<()> {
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

fn dbus_read_u32(bytes: &[u8], big_endian: bool) -> u32 {
    let arr: [u8; 4] = bytes.try_into().expect("4 bytes");
    if big_endian {
        u32::from_be_bytes(arr)
    } else {
        u32::from_le_bytes(arr)
    }
}

fn dbus_align_up(value: usize, align: usize) -> usize {
    (value + (align - 1)) & !(align - 1)
}

fn dbus_align_vec(buf: &mut Vec<u8>, align: usize) {
    let rem = buf.len() % align;
    if rem != 0 {
        buf.resize(buf.len() + (align - rem), 0);
    }
}

fn dbus_push_str(buf: &mut Vec<u8>, s: &str) {
    dbus_align_vec(buf, 4);
    buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

fn dbus_push_header_str(fields: &mut Vec<u8>, code: u8, sig: u8, value: &str) {
    dbus_align_vec(fields, 8);
    fields.push(code);
    fields.push(1);
    fields.push(sig);
    fields.push(0);
    dbus_push_str(fields, value);
}

fn dbus_push_header_sig(fields: &mut Vec<u8>, code: u8, sig_val: &str) {
    dbus_align_vec(fields, 8);
    fields.push(code);
    fields.push(1);
    fields.push(b'g');
    fields.push(0);
    fields.push(sig_val.len() as u8);
    fields.extend_from_slice(sig_val.as_bytes());
    fields.push(0);
}

fn dbus_build_call(
    serial: u32,
    path: &str,
    interface: &str,
    member: &str,
    destination: &str,
    i32_arg: Option<i32>,
) -> Vec<u8> {
    let mut fields = Vec::with_capacity(128);
    dbus_push_header_str(&mut fields, FIELD_PATH, b'o', path);
    dbus_push_header_str(&mut fields, FIELD_INTERFACE, b's', interface);
    dbus_push_header_str(&mut fields, FIELD_MEMBER, b's', member);
    dbus_push_header_str(&mut fields, FIELD_DESTINATION, b's', destination);

    let mut body = Vec::new();
    if let Some(arg) = i32_arg {
        dbus_push_header_sig(&mut fields, FIELD_SIGNATURE, "i");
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
    dbus_align_vec(&mut msg, 8);
    msg.extend_from_slice(&body);
    msg
}

fn dbus_decode_lipc_string_reply(frame: &PolicyDbusFrame, max_len: usize) -> io::Result<String> {
    let offset = if frame.body_sig == "s" {
        0usize
    } else {
        if frame.body.len() < 8 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated LIPC string reply body",
            ));
        }
        let status = dbus_read_u32(&frame.body[0..4], frame.big_endian);
        if status != 0 {
            return Err(io::Error::other(format!(
                "LIPC string query rejected with status {status}"
            )));
        }
        4usize
    };
    if offset + 4 > frame.body.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "truncated LIPC string length",
        ));
    }
    let slen = dbus_read_u32(&frame.body[offset..offset + 4], frame.big_endian) as usize;
    if slen > max_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "LIPC string value exceeded bounds",
        ));
    }
    let start = offset + 4;
    let end = start
        .checked_add(slen)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "LIPC string overflow"))?;
    if end + 1 > frame.body.len() || frame.body[end] != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "malformed LIPC string framing",
        ));
    }
    let raw = &frame.body[start..end];
    if raw.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "LIPC string contains NUL",
        ));
    }
    std::str::from_utf8(raw)
        .map(str::to_owned)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn dbus_try_decode_frame(buf: &mut Vec<u8>) -> io::Result<Option<PolicyDbusFrame>> {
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
    let body_len = dbus_read_u32(&buf[4..8], big_endian) as usize;
    let fields_len = dbus_read_u32(&buf[12..16], big_endian) as usize;
    let fields_end = 16usize
        .checked_add(fields_len)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "D-Bus header overflow"))?;
    let header_total = dbus_align_up(fields_end, 8);
    let total_len = header_total
        .checked_add(body_len)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "D-Bus length overflow"))?;
    if total_len > DBUS_MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "D-Bus frame exceeds 64 KiB cap",
        ));
    }
    if buf.len() < total_len {
        return Ok(None);
    }

    let mut out = PolicyDbusFrame {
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
                "truncated D-Bus signature",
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
                let slen = dbus_read_u32(&fields[pos..pos + 4], big_endian) as usize;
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
                let val = dbus_read_u32(&fields[pos..pos + 4], big_endian);
                pos += 4;
                if code == FIELD_REPLY_SERIAL {
                    out.reply_serial = Some(val);
                }
            }
            b"y" => {
                if pos + 1 > fields.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "truncated D-Bus byte",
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

fn native_command(program: &str, arguments: &[&str]) -> DevicePolicyResult<String> {
    #[cfg(target_os = "linux")]
    {
        bounded_command(program, arguments, NATIVE_COMMAND_TIMEOUT, || false)
            .map_err(DevicePolicyError::from)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (program, arguments, NATIVE_COMMAND_TIMEOUT, bounded_command as fn(&str, &[&str], Duration, fn() -> bool) -> io::Result<String>);
        Err(DevicePolicyError::new(
            "Native device policy services are unavailable on this platform",
        ))
    }
}

pub fn read_switch(
    services: &mut impl DeviceServices,
    service: &str,
    property: &str,
) -> DevicePolicyResult<bool> {
    match services.read(service, property)?.trim() {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(DevicePolicyError::new(
            "The device service returned an unknown switch value",
        )),
    }
}

pub fn read_wifi(services: &mut impl DeviceServices) -> DevicePolicyResult<WifiState> {
    Ok(WifiState {
        enabled: read_switch(services, WIFI_SERVICE, "enable")?,
        wireless_enabled: read_switch(services, COMMAND_SERVICE, "wirelessEnable")?,
    })
}

/// Parse `com.lab126.wifid` `cmState` strings without inventing `Some(false)`
/// for unknown firmware values.
pub fn connected_state(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "connected" => Some(true),
        "disconnected" | "notconnected" | "connecting" | "disabled" | "idle" => Some(false),
        _ => None,
    }
}

/// Ownership-aware Wi-Fi lease state machine.
#[derive(Debug, Default)]
pub struct WifiPolicy {
    original: Option<WifiState>,
    applied: Option<WifiState>,
    attempted: Option<WifiState>,
    yielded: bool,
}

impl WifiPolicy {
    pub fn owns_wifi(&self) -> bool {
        self.original.is_some()
    }

    pub fn owns_state(&self, state: WifiState) -> bool {
        Some(state) == self.applied || Some(state) == self.attempted
    }

    pub fn reconcile(
        &mut self,
        services: &mut impl DeviceServices,
        disable: bool,
    ) -> DevicePolicyResult<()> {
        self.reconcile_while(services, disable, || disable)
    }

    pub fn reconcile_while(
        &mut self,
        services: &mut impl DeviceServices,
        disable: bool,
        still_requested: impl Fn() -> bool,
    ) -> DevicePolicyResult<()> {
        if !disable || self.yielded {
            let result = self.restore(services);
            if !disable && result.is_ok() {
                self.yielded = false;
            }
            return result;
        }
        if self.original.is_some() {
            if !self.owns_state(read_wifi(services)?) {
                // A manual or system change retires our ownership. A subsequent
                // poll must not fight that change until the reading lease ends.
                self.original = None;
                self.applied = None;
                self.attempted = None;
                self.yielded = true;
            }
            return Ok(());
        }
        let original = read_wifi(services)?;
        if !original.enabled || !still_requested() {
            return Ok(());
        }
        self.original = Some(original);
        self.applied = Some(original);
        let result = (|| {
            if !still_requested() {
                return self.restore(services);
            }
            self.write_owned(
                services,
                WifiState {
                    enabled: false,
                    ..original
                },
                WIFI_SERVICE,
                "enable",
                false,
            )?;
            if !still_requested() {
                return self.restore(services);
            }
            self.write_owned(
                services,
                WifiState {
                    enabled: false,
                    wireless_enabled: false,
                },
                COMMAND_SERVICE,
                "wirelessEnable",
                false,
            )
        })();
        if result.is_err() {
            // Partial failures retain the exact last attempted state for a
            // compare-before-restore retry, rather than losing the original.
            self.yielded = true;
            let _ = self.restore(services);
        }
        result
    }

    fn write_owned(
        &mut self,
        services: &mut impl DeviceServices,
        expected: WifiState,
        service: &str,
        property: &str,
        value: bool,
    ) -> DevicePolicyResult<()> {
        // A setter can fail either before or after changing the property. Both
        // the confirmed state and this attempted state remain attributable to
        // us until a read resolves the outcome; neither may be forgotten early.
        self.attempted = Some(expected);
        services.write(service, property, value)?;
        self.applied = Some(expected);
        self.attempted = None;
        Ok(())
    }

    pub fn restore(&mut self, services: &mut impl DeviceServices) -> DevicePolicyResult<()> {
        let Some(original) = self.original else {
            return Ok(());
        };
        let current = read_wifi(services)?;
        if !self.owns_state(current) {
            self.original = None;
            self.applied = None;
            self.attempted = None;
            self.yielded = true;
            return Ok(());
        }
        self.applied = Some(current);
        self.attempted = None;
        let mut current = current;
        if current.wireless_enabled != original.wireless_enabled {
            current.wireless_enabled = original.wireless_enabled;
            self.write_owned(
                services,
                current,
                COMMAND_SERVICE,
                "wirelessEnable",
                original.wireless_enabled,
            )?;
        }
        if current.enabled != original.enabled {
            current.enabled = original.enabled;
            self.write_owned(services, current, WIFI_SERVICE, "enable", original.enabled)?;
        }
        self.original = None;
        self.applied = None;
        self.attempted = None;
        Ok(())
    }
}

#[derive(Default)]
struct Shared {
    disable_wifi: AtomicBool,
    network_demand: AtomicBool,
    network_request: Mutex<Option<(Instant, bool)>>,
    paused: AtomicBool,
    stop: AtomicBool,
    restored: AtomicBool,
    observation: Mutex<Option<(Instant, DevicePolicyObservation)>>,
}

/// Background worker that reconciles the reading Wi-Fi lease and publishes
/// bounded-age device observations.
pub struct DevicePolicyWorker {
    shared: Arc<Shared>,
    sender: SyncSender<()>,
    observation_max_age: Duration,
    thread: Option<JoinHandle<()>>,
}

impl DevicePolicyWorker {
    /// Start the worker backed by [`NativeDeviceServices`].
    pub fn start() -> io::Result<Self> {
        Self::start_with(
            NativeDeviceServices,
            DEFAULT_OBSERVATION_INTERVAL,
            DEFAULT_OBSERVATION_MAX_AGE,
        )
    }

    /// Start the worker with a custom [`DeviceServices`] backend and polling
    /// intervals (useful for tests or custom transports).
    pub fn start_with<S>(
        mut services: S,
        observation_interval: Duration,
        observation_max_age: Duration,
    ) -> io::Result<Self>
    where
        S: DeviceServices + Send + 'static,
    {
        let shared = Arc::new(Shared::default());
        shared.restored.store(true, Ordering::Release);
        let (sender, receiver) = mpsc::sync_channel(1);
        let worker_shared = shared.clone();
        let thread = thread::Builder::new()
            .name("kindle-device-policy".into())
            .spawn(move || {
                run_loop(
                    &worker_shared,
                    receiver,
                    &mut services,
                    observation_interval,
                    observation_max_age,
                );
            })?;
        Ok(Self {
            shared,
            sender,
            observation_max_age,
            thread: Some(thread),
        })
    }

    fn notify(&self) {
        let _ = self.sender.try_send(());
    }

    pub fn request_wifi_disabled(&self, disabled: bool) {
        let disabled = disabled
            && !self.shared.paused.load(Ordering::Acquire)
            && !self.shared.network_demand.load(Ordering::Acquire);
        if self.shared.disable_wifi.swap(disabled, Ordering::AcqRel) != disabled {
            self.shared.restored.store(false, Ordering::Release);
            self.notify();
        }
    }

    pub fn request_network_for_user(&self) {
        if !self.shared.network_demand.swap(true, Ordering::AcqRel) {
            let wait_for_connection = self.network_policy_blocked();
            *self
                .shared
                .network_request
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some((Instant::now(), wait_for_connection));
        }
        self.request_wifi_disabled(false);
        self.notify();
    }

    pub fn user_network_ready(&self) -> bool {
        user_network_ready(&self.shared, self.observation_max_age)
    }

    pub fn finish_user_network_request(&self) {
        self.shared.network_demand.store(false, Ordering::Release);
        *self
            .shared
            .network_request
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.notify();
    }

    pub fn network_policy_blocked(&self) -> bool {
        self.shared.disable_wifi.load(Ordering::Acquire)
            || !self.shared.restored.load(Ordering::Acquire)
            || self.shared.network_demand.load(Ordering::Acquire) && !self.user_network_ready()
    }

    pub fn pause(&self) {
        self.shared.paused.store(true, Ordering::Release);
        self.finish_user_network_request();
        self.shared.disable_wifi.store(false, Ordering::Release);
        self.shared.restored.store(false, Ordering::Release);
        self.notify();
    }

    pub fn resume(&self) {
        self.shared.paused.store(false, Ordering::Release);
        self.notify();
    }

    pub fn restored(&self) -> bool {
        self.shared.restored.load(Ordering::Acquire)
    }

    pub fn observation(&self) -> DevicePolicyObservation {
        let observation = self
            .shared
            .observation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((observed_at, observation)) = observation.as_ref() else {
            return DevicePolicyObservation::default();
        };
        let mut result = observation.clone();
        if observed_at.elapsed() > self.observation_max_age {
            result.charging = None;
            result.wifi_connected = None;
            result.wifi_enabled = None;
            result.capabilities.wifi_control = false;
        }
        result
    }
}

fn user_network_ready(shared: &Shared, observation_max_age: Duration) -> bool {
    if !shared.restored.load(Ordering::Acquire) {
        return false;
    }
    let request = *shared
        .network_request
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some((requested_at, true)) = request else {
        // A manually disabled or otherwise unavailable network is not ours to
        // enable. The caller may attempt its ordinary connection/error path.
        return true;
    };
    shared
        .observation
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|(observed_at, observation)| {
            *observed_at >= requested_at
                && observed_at.elapsed() <= observation_max_age
                && observation.wifi_connected == Some(true)
                && observation.wifi_enabled == Some(true)
                && !observation.wifi_owned
        })
}

impl Drop for DevicePolicyWorker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.disable_wifi.store(false, Ordering::Release);
        self.notify();
        if let Some(thread) = self.thread.take() {
            // Individual LIPC commands already have a bounded deadline. Normal
            // exit waits for ownership restoration rather than abandoning it.
            let _ = thread.join();
        }
    }
}

fn run_loop(
    shared: &Shared,
    receiver: Receiver<()>,
    services: &mut impl DeviceServices,
    observation_interval: Duration,
    observation_max_age: Duration,
) {
    let mut policy = WifiPolicy::default();
    loop {
        let stopping = shared.stop.load(Ordering::Acquire);
        let paused = shared.paused.load(Ordering::Acquire);
        let requested = || {
            shared.disable_wifi.load(Ordering::Acquire)
                && !shared.network_demand.load(Ordering::Acquire)
                && !shared.paused.load(Ordering::Acquire)
                && !shared.stop.load(Ordering::Acquire)
        };
        let disabled = requested() && !paused && !stopping;
        let mut policy_error = policy.reconcile_while(services, disabled, requested).err();
        if !requested() && policy.owns_wifi() {
            if let Err(error) = policy.restore(services) {
                policy_error = Some(error);
            }
        }
        let retry_policy = policy_error.is_some();
        shared
            .restored
            .store(!policy.owns_wifi(), Ordering::Release);
        if shared.stop.load(Ordering::Acquire) {
            if let Some(error) = policy_error {
                log::warn!("kindle-hw: restore reading Wi-Fi ownership: {error}");
            }
            return;
        }
        let paused = shared.paused.load(Ordering::Acquire);
        if !paused {
            // Timestamp the beginning of the sample. A request arriving while
            // LIPC is being read must not accept that in-progress old sample.
            let observed_at = Instant::now();
            let wifi = read_wifi(services).ok();
            let observation = DevicePolicyObservation {
                charging: read_switch(services, POWERD_SERVICE, "isCharging").ok(),
                wifi_connected: services
                    .read(WIFI_SERVICE, "cmState")
                    .ok()
                    .and_then(|value| connected_state(&value)),
                wifi_enabled: wifi.map(|state| state.enabled),
                capabilities: DevicePolicyCapabilities {
                    wifi_control: wifi.is_some(),
                    screensaver: false,
                    stylus: false,
                },
                wifi_owned: policy.owns_wifi(),
                error: policy_error.map(|error| error.to_string()),
            };
            *shared
                .observation
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some((observed_at, observation));
        }
        if paused && !policy.owns_wifi() {
            if receiver.recv().is_err() {
                return;
            }
        } else if matches!(
            receiver.recv_timeout(
                if retry_policy
                    || shared.network_demand.load(Ordering::Acquire)
                        && !user_network_ready(shared, observation_max_age)
                {
                    Duration::from_secs(1).min(observation_interval)
                } else {
                    observation_interval
                }
            ),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ) {
            let _ = policy.restore(services);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeServices {
        state: WifiState,
        writes: Vec<(String, String, bool)>,
        fail_once: Option<(&'static str, bool)>,
        fail_before_write: bool,
        unreadable: bool,
        revoke_on_read: Option<Arc<AtomicBool>>,
        revoke_on_write: Option<Arc<AtomicBool>>,
    }

    impl FakeServices {
        fn enabled() -> Self {
            Self {
                state: WifiState {
                    enabled: true,
                    wireless_enabled: true,
                },
                writes: Vec::new(),
                fail_once: None,
                fail_before_write: false,
                unreadable: false,
                revoke_on_read: None,
                revoke_on_write: None,
            }
        }
    }

    impl DeviceServices for FakeServices {
        fn read(&mut self, _service: &str, property: &str) -> DevicePolicyResult<String> {
            if self.unreadable {
                return Err(DevicePolicyError::new(
                    "The service is temporarily unavailable",
                ));
            }
            let enabled = match property {
                "enable" => self.state.enabled,
                "wirelessEnable" => self.state.wireless_enabled,
                "isCharging" => false,
                "cmState" => {
                    return Ok(String::from(if self.state.enabled {
                        "connected"
                    } else {
                        "disconnected"
                    }));
                }
                _ => return Err(DevicePolicyError::new("Unexpected property")),
            };
            if property == "wirelessEnable" {
                if let Some(requested) = &self.revoke_on_read {
                    requested.store(false, Ordering::Release);
                }
            }
            Ok(String::from(if enabled { "1" } else { "0" }))
        }

        fn write(
            &mut self,
            service: &str,
            property: &str,
            value: bool,
        ) -> DevicePolicyResult<()> {
            self.writes.push((service.into(), property.into(), value));
            if self.fail_before_write && self.fail_once == Some((property, value)) {
                self.fail_once = None;
                return Err(DevicePolicyError::new(
                    "The setter failed before changing its property",
                ));
            }
            match property {
                "enable" => self.state.enabled = value,
                "wirelessEnable" => self.state.wireless_enabled = value,
                _ => return Err(DevicePolicyError::new("Unexpected property")),
            }
            if property == "enable" && !value {
                if let Some(requested) = &self.revoke_on_write {
                    requested.store(false, Ordering::Release);
                }
            }
            if self.fail_once == Some((property, value)) {
                self.fail_once = None;
                return Err(DevicePolicyError::new(
                    "The setter failed after changing its property",
                ));
            }
            Ok(())
        }
    }

    #[test]
    fn reading_lease_restores_the_original_pair_in_the_correct_order() {
        let mut services = FakeServices::enabled();
        let original = services.state;
        let mut policy = WifiPolicy::default();
        policy.reconcile(&mut services, true).unwrap();
        assert!(policy.owns_wifi());
        assert!(!services.state.enabled);
        assert!(!services.state.wireless_enabled);
        policy.reconcile(&mut services, true).unwrap();
        assert_eq!(services.writes.len(), 2);
        policy.reconcile(&mut services, false).unwrap();
        assert_eq!(services.state, original);
        assert!(!policy.owns_wifi());
        assert_eq!(services.writes[2].1, "wirelessEnable");
        assert_eq!(services.writes[3].1, "enable");
    }

    #[test]
    fn an_already_disabled_radio_is_never_enabled_by_cleanup() {
        let mut services = FakeServices::enabled();
        services.state.enabled = false;
        let original = services.state;
        let mut policy = WifiPolicy::default();
        policy.reconcile(&mut services, true).unwrap();
        policy.reconcile(&mut services, false).unwrap();
        assert_eq!(services.state, original);
        assert!(services.writes.is_empty());
    }

    #[test]
    fn a_manual_change_retires_ownership_without_fighting_the_user() {
        let mut services = FakeServices::enabled();
        let mut policy = WifiPolicy::default();
        policy.reconcile(&mut services, true).unwrap();
        services.state.wireless_enabled = true;
        policy.reconcile(&mut services, true).unwrap();
        assert!(!policy.owns_wifi());
        policy.reconcile(&mut services, true).unwrap();
        policy.reconcile(&mut services, false).unwrap();
        assert_eq!(services.writes.len(), 2);
        assert!(services.state.wireless_enabled);
        assert!(!services.state.enabled);
    }

    #[test]
    fn a_partial_setter_failure_restores_instead_of_losing_ownership() {
        let mut services = FakeServices::enabled();
        let original = services.state;
        services.fail_once = Some(("wirelessEnable", false));
        let mut policy = WifiPolicy::default();
        assert!(policy.reconcile(&mut services, true).is_err());
        assert_eq!(services.state, original);
        assert!(!policy.owns_wifi());
        let writes = services.writes.len();
        policy.reconcile(&mut services, true).unwrap();
        assert_eq!(services.writes.len(), writes);
    }

    #[test]
    fn unavailable_cleanup_keeps_ownership_for_a_later_retry() {
        let mut services = FakeServices::enabled();
        let original = services.state;
        let mut policy = WifiPolicy::default();
        policy.reconcile(&mut services, true).unwrap();
        services.unreadable = true;
        assert!(policy.reconcile(&mut services, false).is_err());
        assert!(policy.owns_wifi());
        services.unreadable = false;
        policy.reconcile(&mut services, false).unwrap();
        assert_eq!(services.state, original);
    }

    #[test]
    fn a_setter_failure_before_the_second_write_restores_the_first_write() {
        let mut services = FakeServices::enabled();
        let original = services.state;
        services.fail_once = Some(("wirelessEnable", false));
        services.fail_before_write = true;
        let mut policy = WifiPolicy::default();
        assert!(policy.reconcile(&mut services, true).is_err());
        assert_eq!(services.state, original);
        assert!(!policy.owns_wifi());
    }

    #[test]
    fn a_restore_failure_before_a_write_keeps_the_confirmed_owned_state() {
        let mut services = FakeServices::enabled();
        let original = services.state;
        let mut policy = WifiPolicy::default();
        policy.reconcile(&mut services, true).unwrap();
        services.fail_once = Some(("wirelessEnable", true));
        services.fail_before_write = true;
        assert!(policy.reconcile(&mut services, false).is_err());
        assert!(policy.owns_wifi());
        policy.reconcile(&mut services, false).unwrap();
        assert_eq!(services.state, original);
        assert!(!policy.owns_wifi());
    }

    #[test]
    fn connection_observations_do_not_invent_a_false_value_for_unknown_states() {
        assert_eq!(connected_state("CONNECTED\n"), Some(true));
        assert_eq!(connected_state("connecting"), Some(false));
        assert_eq!(connected_state(""), None);
        assert_eq!(connected_state("unexpected-firmware-state"), None);
    }

    #[test]
    fn a_request_revoked_during_observation_never_disables_wifi() {
        let requested = Arc::new(AtomicBool::new(true));
        let mut services = FakeServices::enabled();
        let original = services.state;
        services.revoke_on_read = Some(requested.clone());
        let mut policy = WifiPolicy::default();
        policy
            .reconcile_while(&mut services, true, || requested.load(Ordering::Acquire))
            .unwrap();
        assert_eq!(services.state, original);
        assert!(services.writes.is_empty());
        assert!(!policy.owns_wifi());
    }

    #[test]
    fn a_request_revoked_between_setters_restores_before_returning() {
        let requested = Arc::new(AtomicBool::new(true));
        let mut services = FakeServices::enabled();
        let original = services.state;
        services.revoke_on_write = Some(requested.clone());
        let mut policy = WifiPolicy::default();
        policy
            .reconcile_while(&mut services, true, || requested.load(Ordering::Acquire))
            .unwrap();
        assert_eq!(services.state, original);
        assert!(!policy.owns_wifi());
        assert_eq!(services.writes.len(), 2);
        assert!(
            services
                .writes
                .iter()
                .all(|(_, property, _)| property == "enable")
        );
    }

    #[test]
    fn user_network_demand_releases_policy_and_requires_a_fresh_connected_observation() {
        let shared = Arc::new(Shared::default());
        shared.disable_wifi.store(true, Ordering::Release);
        let (sender, _receiver) = mpsc::sync_channel(1);
        let worker = DevicePolicyWorker {
            shared: shared.clone(),
            sender,
            observation_max_age: DEFAULT_OBSERVATION_MAX_AGE,
            thread: None,
        };
        *shared.observation.lock().unwrap() = Some((
            Instant::now() - Duration::from_secs(1),
            DevicePolicyObservation {
                wifi_connected: Some(true),
                wifi_enabled: Some(true),
                ..DevicePolicyObservation::default()
            },
        ));
        worker.request_network_for_user();
        assert!(!shared.disable_wifi.load(Ordering::Acquire));
        worker.request_wifi_disabled(true);
        assert!(!shared.disable_wifi.load(Ordering::Acquire));
        assert!(!worker.user_network_ready());
        assert!(worker.network_policy_blocked());
        shared.restored.store(true, Ordering::Release);
        assert!(!worker.user_network_ready());
        *shared.observation.lock().unwrap() = Some((
            Instant::now(),
            DevicePolicyObservation {
                wifi_connected: Some(true),
                wifi_enabled: Some(true),
                ..DevicePolicyObservation::default()
            },
        ));
        assert!(worker.user_network_ready());
        assert!(!worker.network_policy_blocked());
        worker.finish_user_network_request();
        worker.request_wifi_disabled(true);
        assert!(shared.disable_wifi.load(Ordering::Acquire));
    }

    #[test]
    fn a_user_network_request_does_not_enable_a_radio_that_the_policy_did_not_disable() {
        let shared = Arc::new(Shared::default());
        shared.restored.store(true, Ordering::Release);
        let (sender, _receiver) = mpsc::sync_channel(1);
        let worker = DevicePolicyWorker {
            shared: shared.clone(),
            sender,
            observation_max_age: DEFAULT_OBSERVATION_MAX_AGE,
            thread: None,
        };
        worker.request_network_for_user();
        assert!(worker.user_network_ready());
        assert!(!worker.network_policy_blocked());
        assert!(!shared.disable_wifi.load(Ordering::Acquire));
    }

    #[test]
    fn reconnect_readiness_rejects_an_old_sample_published_after_the_request() {
        let shared = Arc::new(Shared::default());
        shared.disable_wifi.store(true, Ordering::Release);
        let (sender, _receiver) = mpsc::sync_channel(1);
        let worker = DevicePolicyWorker {
            shared: shared.clone(),
            sender,
            observation_max_age: DEFAULT_OBSERVATION_MAX_AGE,
            thread: None,
        };
        let old_sample_started = Instant::now() - Duration::from_secs(1);
        worker.request_network_for_user();
        shared.restored.store(true, Ordering::Release);
        let mut observation = DevicePolicyObservation {
            wifi_connected: Some(true),
            wifi_enabled: Some(true),
            ..DevicePolicyObservation::default()
        };
        *shared.observation.lock().unwrap() = Some((old_sample_started, observation.clone()));
        assert!(!worker.user_network_ready());
        observation.wifi_enabled = Some(false);
        *shared.observation.lock().unwrap() = Some((Instant::now(), observation.clone()));
        assert!(!worker.user_network_ready());
        observation.wifi_enabled = Some(true);
        observation.wifi_owned = true;
        *shared.observation.lock().unwrap() = Some((Instant::now(), observation.clone()));
        assert!(!worker.user_network_ready());
        observation.wifi_owned = false;
        *shared.observation.lock().unwrap() = Some((Instant::now(), observation));
        assert!(worker.user_network_ready());
    }

    #[test]
    fn worker_loop_reconciles_and_restores_with_fake_services() {
        let worker = DevicePolicyWorker::start_with(
            FakeServices::enabled(),
            Duration::from_millis(20),
            Duration::from_secs(5),
        )
        .unwrap();
        worker.request_wifi_disabled(true);
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let obs = worker.observation();
            if obs.wifi_owned && obs.wifi_enabled == Some(false) {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let obs = worker.observation();
        assert!(obs.wifi_owned);
        assert_eq!(obs.wifi_enabled, Some(false));
        assert!(obs.capabilities.wifi_control);

        worker.request_wifi_disabled(false);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !worker.restored() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(worker.restored());
    }

    #[test]
    fn dbus_device_services_reads_and_writes_powerd_and_wifid_without_subprocesses() {
        use std::os::unix::net::UnixListener;

        fn server_sasl(conn: &mut UnixStream) {
            let mut b = [0u8; 1];
            conn.read_exact(&mut b).unwrap();
            assert_eq!(b[0], 0);
            let mut line = Vec::new();
            while !line.ends_with(b"\r\n") {
                conn.read_exact(&mut b).unwrap();
                line.push(b[0]);
            }
            assert!(line.starts_with(b"AUTH EXTERNAL "));
            conn.write_all(b"OK cafebabe\r\n").unwrap();
            line.clear();
            while !line.ends_with(b"\r\n") {
                conn.read_exact(&mut b).unwrap();
                line.push(b[0]);
            }
            assert_eq!(line, b"BEGIN\r\n");
        }

        fn read_call(conn: &mut UnixStream) -> Option<(u32, String, Vec<u8>)> {
            let mut fixed = [0u8; 16];
            if conn.read_exact(&mut fixed).is_err() {
                return None;
            }
            let body_len = u32::from_le_bytes(fixed[4..8].try_into().unwrap()) as usize;
            let serial = u32::from_le_bytes(fixed[8..12].try_into().unwrap());
            let flen = u32::from_le_bytes(fixed[12..16].try_into().unwrap()) as usize;
            let pad = (8 - (flen % 8)) % 8;
            let mut rest = vec![0u8; flen + pad + body_len];
            conn.read_exact(&mut rest).ok()?;
            let fields = &rest[..flen];
            let mut pos = 0usize;
            let mut member = String::new();
            while pos < fields.len() {
                pos = (pos + 7) & !7;
                if pos + 2 > fields.len() {
                    break;
                }
                let code = fields[pos];
                let slen = fields[pos + 1] as usize;
                let sig = &fields[pos + 2..pos + 2 + slen];
                pos += 2 + slen + 1;
                match sig {
                    b"s" | b"o" => {
                        pos = (pos + 3) & !3;
                        let n = u32::from_le_bytes(fields[pos..pos + 4].try_into().unwrap()) as usize;
                        pos += 4;
                        if code == FIELD_MEMBER {
                            member = String::from_utf8(fields[pos..pos + n].to_vec()).unwrap();
                        }
                        pos += n + 1;
                    }
                    b"g" => {
                        let n = fields[pos] as usize;
                        pos += 1 + n + 1;
                    }
                    b"u" | b"i" | b"b" => {
                        pos = (pos + 3) & !3;
                        pos += 4;
                    }
                    _ => break,
                }
            }
            Some((serial, member, rest[flen + pad..].to_vec()))
        }

        fn build_reply(serial: u32, reply_serial: u32, sig: Option<&str>, body: &[u8]) -> Vec<u8> {
            let mut fields = Vec::new();
            dbus_align_vec(&mut fields, 8);
            fields.extend_from_slice(&[FIELD_REPLY_SERIAL, 1, b'u', 0]);
            fields.extend_from_slice(&reply_serial.to_le_bytes());
            if let Some(s) = sig {
                dbus_push_header_sig(&mut fields, FIELD_SIGNATURE, s);
            }
            let mut msg = Vec::new();
            msg.extend_from_slice(&[b'l', MSG_METHOD_RETURN, 0, 1]);
            msg.extend_from_slice(&(body.len() as u32).to_le_bytes());
            msg.extend_from_slice(&serial.to_le_bytes());
            msg.extend_from_slice(&(fields.len() as u32).to_le_bytes());
            msg.extend_from_slice(&fields);
            dbus_align_vec(&mut msg, 8);
            msg.extend_from_slice(body);
            msg
        }

        let sock_path = std::env::temp_dir().join(format!(
            "kindle-os-policy-dbus-{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            server_sasl(&mut conn);
            let mut wifi_en = 1i32;
            let mut wireless_en = 1i32;
            let mut next_ser = 100u32;
            while let Some((serial, member, body)) = read_call(&mut conn) {
                next_ser += 1;
                match member.as_str() {
                    "Hello" => {
                        conn.write_all(&build_reply(next_ser, serial, None, &[]))
                            .unwrap();
                    }
                    "getisChargingInt" => {
                        let mut b = Vec::new();
                        b.extend_from_slice(&0u32.to_le_bytes());
                        b.extend_from_slice(&1i32.to_le_bytes());
                        conn.write_all(&build_reply(next_ser, serial, Some("ui"), &b))
                            .unwrap();
                    }
                    "getenableInt" => {
                        let mut b = Vec::new();
                        b.extend_from_slice(&0u32.to_le_bytes());
                        b.extend_from_slice(&wifi_en.to_le_bytes());
                        conn.write_all(&build_reply(next_ser, serial, Some("ui"), &b))
                            .unwrap();
                    }
                    "getwirelessEnableInt" => {
                        let mut b = Vec::new();
                        b.extend_from_slice(&0u32.to_le_bytes());
                        b.extend_from_slice(&wireless_en.to_le_bytes());
                        conn.write_all(&build_reply(next_ser, serial, Some("ui"), &b))
                            .unwrap();
                    }
                    "getcmStateStr" => {
                        let state = if wifi_en != 0 { "connected" } else { "disconnected" };
                        let mut b = Vec::new();
                        b.extend_from_slice(&0u32.to_le_bytes());
                        b.extend_from_slice(&(state.len() as u32).to_le_bytes());
                        b.extend_from_slice(state.as_bytes());
                        b.push(0);
                        conn.write_all(&build_reply(next_ser, serial, Some("us"), &b))
                            .unwrap();
                    }
                    "setenableInt" => {
                        wifi_en = i32::from_le_bytes(body[0..4].try_into().unwrap());
                        conn.write_all(&build_reply(
                            next_ser,
                            serial,
                            Some("u"),
                            &0u32.to_le_bytes(),
                        ))
                        .unwrap();
                    }
                    "setwirelessEnableInt" => {
                        wireless_en = i32::from_le_bytes(body[0..4].try_into().unwrap());
                        conn.write_all(&build_reply(
                            next_ser,
                            serial,
                            Some("u"),
                            &0u32.to_le_bytes(),
                        ))
                        .unwrap();
                    }
                    other => panic!("unexpected D-Bus member: {other}"),
                }
            }
        });

        let mut services = DbusDeviceServices::new(Some(sock_path.clone()), Duration::from_secs(2));
        assert!(read_switch(&mut services, POWERD_SERVICE, "isCharging").unwrap());
        assert_eq!(
            connected_state(&services.read(WIFI_SERVICE, "cmState").unwrap()),
            Some(true)
        );
        let mut policy = WifiPolicy::default();
        policy.reconcile(&mut services, true).unwrap();
        assert!(policy.owns_wifi());
        assert_eq!(
            read_wifi(&mut services).unwrap(),
            WifiState {
                enabled: false,
                wireless_enabled: false,
            }
        );
        assert_eq!(
            connected_state(&services.read(WIFI_SERVICE, "cmState").unwrap()),
            Some(false)
        );
        policy.reconcile(&mut services, false).unwrap();
        assert!(!policy.owns_wifi());
        assert_eq!(
            read_wifi(&mut services).unwrap(),
            WifiState {
                enabled: true,
                wireless_enabled: true,
            }
        );

        drop(services);
        server.join().unwrap();
        let _ = std::fs::remove_file(&sock_path);
    }
}
