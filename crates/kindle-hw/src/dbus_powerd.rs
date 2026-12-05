//! Zero-dependency pure-Rust direct Unix-socket D-Bus 1.0 observer for
//! `com.lab126.powerd` lifecycle signals (`std` + `libc` only).

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::powerd::PowerdEvent;

pub const DEFAULT_SYSTEM_BUS_SOCKET: &str = "/var/run/dbus/system_bus_socket";
const MAX_FRAME_BYTES: usize = 65_536;

/// Resolved system D-Bus Unix socket path (`DBUS_SYSTEM_BUS_ADDRESS` `unix:path=...`
/// or `/var/run/dbus/system_bus_socket`).
pub fn resolve_system_bus_socket() -> PathBuf {
    if let Ok(addr) = std::env::var("DBUS_SYSTEM_BUS_ADDRESS")
        && let Some(rest) = addr.strip_prefix("unix:path=")
    {
        let path = rest.split(',').next().unwrap_or("");
        if !path.is_empty() {
            return PathBuf::from(path);
        }
    }
    PathBuf::from(DEFAULT_SYSTEM_BUS_SOCKET)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PowerdSignal {
    pub interface: String,
    pub member: String,
    pub event: Option<PowerdEvent>,
}

/// Direct Unix-socket D-Bus 1.0 subscriber for `com.lab126.powerd` signals.
pub struct PowerdObserver {
    stream: UnixStream,
    next_serial: u32,
    queued: VecDeque<PowerdSignal>,
}

impl PowerdObserver {
    /// Connect to `socket_path` (or the default Kindle system bus when `None`),
    /// complete SASL `EXTERNAL` auth, send `Hello`, and subscribe to
    /// `com.lab126.powerd` signals before `timeout`.
    pub fn connect(socket_path: Option<&Path>, timeout: Duration) -> io::Result<Self> {
        let path = socket_path
            .map(Path::to_path_buf)
            .unwrap_or_else(resolve_system_bus_socket);
        let deadline = Instant::now() + timeout;
        let stream = UnixStream::connect(&path)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;

        let mut observer = Self {
            stream,
            next_serial: 1,
            queued: VecDeque::new(),
        };
        observer.sasl_auth_external(deadline)?;
        observer.call_hello(deadline)?;
        observer.add_match("type='signal',interface='com.lab126.powerd'", deadline)?;
        Ok(observer)
    }

    pub fn as_raw_fd(&self) -> i32 {
        self.stream.as_raw_fd()
    }

    /// Non-blocking drain of one immediately available `com.lab126.powerd`
    /// signal (`poll(0)`), returning `Ok(None)` if no frame is readable.
    pub fn poll_signal_nonblocking(&mut self) -> io::Result<Option<PowerdSignal>> {
        if let Some(sig) = self.queued.pop_front() {
            return Ok(Some(sig));
        }
        let mut pfd = libc::pollfd {
            fd: self.stream.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` is valid stack storage.
        let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                return Ok(None);
            }
            return Err(err);
        }
        if rc == 0 {
            return Ok(None);
        }
        let frame = self.read_frame(Instant::now() + Duration::from_secs(1))?;
        if frame.msg_type == 4 {
            return Ok(Some(PowerdSignal {
                event: (frame.interface == "com.lab126.powerd")
                    .then(|| PowerdEvent::from_signal_name(&frame.member))
                    .flatten(),
                interface: frame.interface,
                member: frame.member,
            }));
        }
        Ok(None)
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
        let deadline = Instant::now() + timeout;
        let serial = self.alloc_serial();
        let member = format!("get{property}Str");
        let msg = build_method_call(serial, "/default", service, &member, service, None);
        self.stream.write_all(&msg)?;
        loop {
            let frame = self.read_frame(deadline)?;
            if frame.msg_type == 4 {
                self.queued.push_back(PowerdSignal {
                    event: (frame.interface == "com.lab126.powerd")
                        .then(|| PowerdEvent::from_signal_name(&frame.member))
                        .flatten(),
                    interface: frame.interface,
                    member: frame.member,
                });
                continue;
            }
            if frame.reply_serial == Some(serial) {
                if frame.msg_type == 2 {
                    return frame.lipc_string.ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("LIPC reply for {service}.{property} lacked string payload"),
                        )
                    });
                }
                return Err(io::Error::other(format!(
                    "LIPC {service}.{property} rejected (type={}, error={})",
                    frame.msg_type, frame.error_name
                )));
            }
        }
    }

    /// Poll for the next `com.lab126.powerd` signal up to `timeout`.
    /// Returns `Ok(None)` on timeout, `Ok(Some(sig))` on signal, or `Err` on EOF/error.
    pub fn poll_signal(&mut self, timeout: Duration) -> io::Result<Option<PowerdSignal>> {
        if let Some(sig) = self.queued.pop_front() {
            return Ok(Some(sig));
        }
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            let remaining_ms = (deadline - now)
                .as_millis()
                .clamp(1, i32::MAX as u128) as i32;
            let mut pfd = libc::pollfd {
                fd: self.stream.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` is valid stack storage.
            let rc = unsafe { libc::poll(&mut pfd, 1, remaining_ms) };
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            if rc == 0 {
                return Ok(None);
            }
            let frame = self.read_frame(deadline)?;
            if frame.msg_type == 4 {
                return Ok(Some(PowerdSignal {
                    event: (frame.interface == "com.lab126.powerd")
                        .then(|| PowerdEvent::from_signal_name(&frame.member))
                        .flatten(),
                    interface: frame.interface,
                    member: frame.member,
                }));
            }
        }
    }

    fn alloc_serial(&mut self) -> u32 {
        let s = self.next_serial;
        self.next_serial = self.next_serial.wrapping_add(1).max(1);
        s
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
        self.stream.write_all(req.as_bytes())?;

        let line = self.read_crlf_line(deadline)?;
        if !line.starts_with("OK ") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("D-Bus SASL EXTERNAL rejected: {line}"),
            ));
        }
        self.stream.write_all(b"BEGIN\r\n")?;
        Ok(())
    }

    fn read_crlf_line(&mut self, deadline: Instant) -> io::Result<String> {
        let mut buf = Vec::with_capacity(64);
        let mut byte = [0u8; 1];
        loop {
            self.wait_readable(deadline)?;
            self.stream.read_exact(&mut byte)?;
            buf.push(byte[0]);
            if buf.len() > 512 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "D-Bus SASL line exceeded 512 bytes",
                ));
            }
            if buf.ends_with(b"\r\n") {
                buf.truncate(buf.len() - 2);
                return String::from_utf8(buf)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e));
            }
        }
    }

    fn call_hello(&mut self, deadline: Instant) -> io::Result<()> {
        let serial = self.alloc_serial();
        let msg = build_method_call(
            serial,
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "Hello",
            "org.freedesktop.DBus",
            None,
        );
        self.stream.write_all(&msg)?;
        self.wait_reply(serial, deadline)
    }

    fn add_match(&mut self, rule: &str, deadline: Instant) -> io::Result<()> {
        let serial = self.alloc_serial();
        let msg = build_method_call(
            serial,
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "AddMatch",
            "org.freedesktop.DBus",
            Some(rule),
        );
        self.stream.write_all(&msg)?;
        self.wait_reply(serial, deadline)
    }

    fn wait_reply(&mut self, expected_serial: u32, deadline: Instant) -> io::Result<()> {
        loop {
            let frame = self.read_frame(deadline)?;
            if frame.msg_type == 4 {
                self.queued.push_back(PowerdSignal {
                    event: (frame.interface == "com.lab126.powerd")
                        .then(|| PowerdEvent::from_signal_name(&frame.member))
                        .flatten(),
                    interface: frame.interface,
                    member: frame.member,
                });
                continue;
            }
            if frame.reply_serial == Some(expected_serial) {
                if frame.msg_type == 2 {
                    return Ok(());
                }
                return Err(io::Error::other(format!(
                    "D-Bus method call rejected (type={}, error={})",
                    frame.msg_type, frame.error_name
                )));
            }
        }
    }

    fn wait_readable(&self, deadline: Instant) -> io::Result<()> {
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "D-Bus deadline expired"));
            }
            let wait_ms = (deadline - now)
                .as_millis()
                .clamp(1, i32::MAX as u128) as i32;
            let mut pfd = libc::pollfd {
                fd: self.stream.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` is valid stack storage.
            let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            if rc == 0 {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "D-Bus deadline expired"));
            }
            return Ok(());
        }
    }

    fn read_exact_deadline(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<()> {
        let mut off = 0usize;
        while off < buf.len() {
            self.wait_readable(deadline)?;
            match self.stream.read(&mut buf[off..]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "D-Bus peer closed connection",
                    ));
                }
                Ok(n) => off += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn read_frame(&mut self, deadline: Instant) -> io::Result<ParsedFrame> {
        let mut fixed = [0u8; 16];
        self.read_exact_deadline(&mut fixed, deadline)?;
        let big_endian = match fixed[0] {
            b'l' => false,
            b'B' => true,
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid D-Bus endian marker: {other:#x}"),
                ));
            }
        };
        let msg_type = fixed[1];
        let body_len = read_u32(&fixed[4..8], big_endian) as usize;
        let fields_len = read_u32(&fixed[12..16], big_endian) as usize;
        let pad = (8 - (fields_len % 8)) % 8;
        let total = 16usize
            .saturating_add(fields_len)
            .saturating_add(pad)
            .saturating_add(body_len);
        if total > MAX_FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "D-Bus frame exceeds 64 KiB cap",
            ));
        }
        let mut fields = vec![0u8; fields_len + pad];
        if !fields.is_empty() {
            self.read_exact_deadline(&mut fields, deadline)?;
        }
        let mut body = vec![0u8; body_len];
        if body_len > 0 {
            self.read_exact_deadline(&mut body, deadline)?;
        }
        let mut parsed = parse_header_fields(msg_type, &fields[..fields_len], big_endian)?;
        if parsed.body_sig == "us" && body.len() >= 8 {
            let status = read_u32(&body[0..4], big_endian);
            let slen = read_u32(&body[4..8], big_endian) as usize;
            if status == 0 && 8 + slen <= body.len() {
                parsed.lipc_string =
                    Some(String::from_utf8_lossy(&body[8..8 + slen]).into_owned());
            }
        } else if parsed.body_sig == "s" && body.len() >= 4 {
            let slen = read_u32(&body[0..4], big_endian) as usize;
            if 4 + slen <= body.len() {
                parsed.lipc_string =
                    Some(String::from_utf8_lossy(&body[4..4 + slen]).into_owned());
            }
        }
        Ok(parsed)
    }
}

struct ParsedFrame {
    msg_type: u8,
    reply_serial: Option<u32>,
    interface: String,
    member: String,
    error_name: String,
    body_sig: String,
    lipc_string: Option<String>,
}

fn read_u32(bytes: &[u8], big_endian: bool) -> u32 {
    let arr: [u8; 4] = bytes.try_into().expect("4 bytes");
    if big_endian {
        u32::from_be_bytes(arr)
    } else {
        u32::from_le_bytes(arr)
    }
}

fn parse_header_fields(
    msg_type: u8,
    fields: &[u8],
    big_endian: bool,
) -> io::Result<ParsedFrame> {
    let mut out = ParsedFrame {
        msg_type,
        reply_serial: None,
        interface: String::new(),
        member: String::new(),
        error_name: String::new(),
        body_sig: String::new(),
        lipc_string: None,
    };
    let mut pos = 0usize;
    while pos < fields.len() {
        pos = (pos + 7) & !7;
        if pos >= fields.len() {
            break;
        }
        if pos + 2 > fields.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated D-Bus field"));
        }
        let code = fields[pos];
        let sig_len = fields[pos + 1] as usize;
        pos += 2;
        if pos + sig_len + 1 > fields.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated D-Bus signature"));
        }
        let sig = &fields[pos..pos + sig_len];
        pos += sig_len + 1;

        match sig {
            b"s" | b"o" => {
                pos = (pos + 3) & !3;
                if pos + 4 > fields.len() {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated D-Bus string len"));
                }
                let slen = read_u32(&fields[pos..pos + 4], big_endian) as usize;
                pos += 4;
                if pos + slen + 1 > fields.len() {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated D-Bus string"));
                }
                let text = String::from_utf8_lossy(&fields[pos..pos + slen]).into_owned();
                pos += slen + 1;
                match code {
                    2 => out.interface = text,
                    3 => out.member = text,
                    4 => out.error_name = text,
                    _ => {}
                }
            }
            b"g" => {
                if pos >= fields.len() {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated D-Bus g len"));
                }
                let slen = fields[pos] as usize;
                if pos + 1 + slen + 1 > fields.len() {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated D-Bus g"));
                }
                if code == 8 {
                    out.body_sig =
                        String::from_utf8_lossy(&fields[pos + 1..pos + 1 + slen]).into_owned();
                }
                pos += 1 + slen + 1;
            }
            b"u" => {
                pos = (pos + 3) & !3;
                if pos + 4 > fields.len() {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated D-Bus u32"));
                }
                let val = read_u32(&fields[pos..pos + 4], big_endian);
                pos += 4;
                if code == 5 {
                    out.reply_serial = Some(val);
                }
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
    push_header_str(&mut fields, 1, b'o', path);
    push_header_str(&mut fields, 2, b's', interface);
    push_header_str(&mut fields, 3, b's', member);
    push_header_str(&mut fields, 6, b's', destination);

    let mut body = Vec::new();
    if let Some(arg) = string_arg {
        push_header_sig(&mut fields, 8, "s");
        push_dbus_str(&mut body, arg);
    }

    let mut msg = Vec::with_capacity(16 + fields.len() + 8 + body.len());
    msg.push(b'l'); // little-endian
    msg.push(1);    // METHOD_CALL
    msg.push(0);    // flags
    msg.push(1);    // protocol version 1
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
        fields.extend_from_slice(&[5, 1, b'u', 0]);
        align_vec(&mut fields, 4);
        fields.extend_from_slice(&reply_serial.to_le_bytes());
        let mut msg = Vec::new();
        msg.extend_from_slice(&[b'l', 2, 0, 1]);
        msg.extend_from_slice(&0u32.to_le_bytes());
        msg.extend_from_slice(&serial.to_le_bytes());
        msg.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        msg.extend_from_slice(&fields);
        align_vec(&mut msg, 8);
        msg
    }

    fn build_signal(serial: u32, interface: &str, member: &str) -> Vec<u8> {
        let mut fields = Vec::new();
        push_header_str(&mut fields, 2, b's', interface);
        push_header_str(&mut fields, 3, b's', member);
        let mut msg = Vec::new();
        msg.extend_from_slice(&[b'l', 4, 0, 1]);
        msg.extend_from_slice(&0u32.to_le_bytes());
        msg.extend_from_slice(&serial.to_le_bytes());
        msg.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        msg.extend_from_slice(&fields);
        align_vec(&mut msg, 8);
        msg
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
            let mut fields = Vec::new();
            align_vec(&mut fields, 8);
            fields.extend_from_slice(&[5, 1, b'u', 0]);
            align_vec(&mut fields, 4);
            fields.extend_from_slice(&lipc_serial.to_le_bytes());
            push_header_sig(&mut fields, 8, "us");
            let mut body = Vec::new();
            body.extend_from_slice(&0u32.to_le_bytes());
            push_dbus_str(&mut body, "Active");
            let mut reply = Vec::new();
            reply.extend_from_slice(&[b'l', 2, 0, 1]);
            reply.extend_from_slice(&(body.len() as u32).to_le_bytes());
            reply.extend_from_slice(&14u32.to_le_bytes());
            reply.extend_from_slice(&(fields.len() as u32).to_le_bytes());
            reply.extend_from_slice(&fields);
            align_vec(&mut reply, 8);
            reply.extend_from_slice(&body);
            conn.write_all(&reply).unwrap();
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
}
