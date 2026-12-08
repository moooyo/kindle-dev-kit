//! Event-driven Unix socketpair supervisor IPC (`SOCK_SEQPACKET` on Linux,
//! identically framed `SOCK_STREAM` on non-Linux Unix), matching
//! `c/launcher/kindle_ipc_sock.{h,c}` byte-for-byte.
//!
//! Uses only `std` and `libc` so `kindle-hw` preserves its zero-extra-dependency
//! budget while eliminating multi-file polling IPC and giving instant
//! `POLLHUP`/EOF peer-crash detection.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::time::{Duration, Instant};

use crate::orientation::NativePortraitOrientation;
use crate::supervisor_protocol::{LaunchMode, SnapshotEpdc, SnapshotPortrait};

/// Environment variable carrying the inherited child IPC socket descriptor.
pub const ENV_SUP_IPC_FD: &str = "KINDLE_SUP_IPC_FD";

/// Fixed 4-byte wire magic (`"KIPC"`).
pub const IPC_MAGIC: [u8; 4] = *b"KIPC";
/// Wire protocol version (`1`).
pub const IPC_PROTOCOL_VERSION: u8 = 1;
/// Fixed little-endian header size in bytes.
pub const IPC_HEADER_BYTES: usize = 28;
/// Maximum payload length per frame in bytes.
pub const IPC_MAX_PAYLOAD_BYTES: usize = 256;
/// Maximum total wire frame size in bytes (`28 + 256 = 284`).
pub const IPC_MAX_FRAME_BYTES: usize = IPC_HEADER_BYTES + IPC_MAX_PAYLOAD_BYTES;

/* Non-overlapping `flags: u16` bit layout matching `c/launcher/kindle_ipc_sock.h`. */
pub const FLAG_EPDC_SHIFT: u16 = 0;
pub const FLAG_EPDC_MASK: u16 = 0x0003;

pub const FLAG_PORTRAIT_SHIFT: u16 = 2;
pub const FLAG_PORTRAIT_MASK: u16 = 0x001C;

pub const FLAG_FB_ROTATE_SHIFT: u16 = 5;
pub const FLAG_FB_ROTATE_MASK: u16 = 0x0060;

pub const FLAG_LAUNCH_MODE_SHIFT: u16 = 7;
pub const FLAG_LAUNCH_MODE_MASK: u16 = 0x0180;

pub const FLAG_HAS_SNAPSHOT: u16 = 0x0200;
pub const FLAG_OK: u16 = 0x0400;
pub const FLAG_COVER_PRESENTED: u16 = 0x0800;
pub const FLAG_ALLOW_COVER: u16 = 0x1000;
pub const FLAG_FRAMEBUFFER8_CAP: u16 = 0x2000;
pub const FLAG_WAIT_DISPLAY: u16 = 0x4000;

/// Supervisor IPC message discriminator (`msg_type` byte in wire header).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IpcMsgType {
    HelloSnapshot = 1,
    DisplayReady = 2,
    LifecycleReady = 3,
    SleepReq = 4,
    SleepAck = 5,
    WakeReq = 6,
    WakeAck = 7,
    OrdinaryExit = 8,
}

impl IpcMsgType {
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::HelloSnapshot),
            2 => Some(Self::DisplayReady),
            3 => Some(Self::LifecycleReady),
            4 => Some(Self::SleepReq),
            5 => Some(Self::SleepAck),
            6 => Some(Self::WakeReq),
            7 => Some(Self::WakeAck),
            8 => Some(Self::OrdinaryExit),
            _ => None,
        }
    }
}

const fn encode_epdc(epdc: SnapshotEpdc) -> u16 {
    match epdc {
        SnapshotEpdc::None => 0,
        SnapshotEpdc::Y8 => 1,
        SnapshotEpdc::Y8Inv => 2,
        SnapshotEpdc::Framebuffer => 3,
    }
}

const fn decode_epdc(bits: u16) -> SnapshotEpdc {
    match bits & 0x3 {
        0 => SnapshotEpdc::None,
        1 => SnapshotEpdc::Y8,
        2 => SnapshotEpdc::Y8Inv,
        _ => SnapshotEpdc::Framebuffer,
    }
}

const fn encode_portrait(portrait: SnapshotPortrait) -> u16 {
    match portrait {
        SnapshotPortrait::None => 0,
        SnapshotPortrait::Fixed => 1,
        SnapshotPortrait::Calibrated => 2,
        SnapshotPortrait::Direction(NativePortraitOrientation::Up) => 3,
        SnapshotPortrait::Direction(NativePortraitOrientation::Down) => 4,
    }
}

const fn decode_portrait(bits: u16) -> Option<SnapshotPortrait> {
    match bits & 0x7 {
        0 => Some(SnapshotPortrait::None),
        1 => Some(SnapshotPortrait::Fixed),
        2 => Some(SnapshotPortrait::Calibrated),
        3 => Some(SnapshotPortrait::Direction(NativePortraitOrientation::Up)),
        4 => Some(SnapshotPortrait::Direction(NativePortraitOrientation::Down)),
        _ => None,
    }
}

const fn encode_launch_mode(mode: LaunchMode) -> u16 {
    match mode {
        LaunchMode::Normal => 0,
        LaunchMode::Resume => 1,
        LaunchMode::NativeReturn => 2,
    }
}

const fn decode_launch_mode(bits: u16) -> Option<LaunchMode> {
    match bits & 0x3 {
        0 => Some(LaunchMode::Normal),
        1 => Some(LaunchMode::Resume),
        2 => Some(LaunchMode::NativeReturn),
        _ => None,
    }
}

/// Pack display snapshot fields into the 16-bit header `flags` layout.
pub const fn pack_snapshot_flags(
    epdc: SnapshotEpdc,
    portrait: SnapshotPortrait,
    fb_rotate: u8,
    launch_mode: LaunchMode,
) -> u16 {
    (encode_epdc(epdc) << FLAG_EPDC_SHIFT)
        | (encode_portrait(portrait) << FLAG_PORTRAIT_SHIFT)
        | (((fb_rotate as u16) & 0x3) << FLAG_FB_ROTATE_SHIFT)
        | (encode_launch_mode(launch_mode) << FLAG_LAUNCH_MODE_SHIFT)
}

/// Decoded `KIPC` v1 supervisor IPC frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IpcMessage {
    pub msg_type: IpcMsgType,
    pub flags: u16,
    pub generation: u64,
    pub cycle: u64,
    pub payload: Vec<u8>,
}

impl IpcMessage {
    pub fn hello_snapshot(
        generation: u64,
        epdc: SnapshotEpdc,
        portrait: SnapshotPortrait,
        fb_rotate: u8,
        launch_mode: LaunchMode,
        wait_display: bool,
    ) -> Self {
        let mut flags =
            pack_snapshot_flags(epdc, portrait, fb_rotate, launch_mode) | FLAG_HAS_SNAPSHOT;
        if wait_display {
            flags |= FLAG_WAIT_DISPLAY;
        }
        Self {
            msg_type: IpcMsgType::HelloSnapshot,
            flags,
            generation,
            cycle: 0,
            payload: Vec::new(),
        }
    }

    pub fn display_ready(generation: u64) -> Self {
        Self {
            msg_type: IpcMsgType::DisplayReady,
            flags: 0,
            generation,
            cycle: 0,
            payload: Vec::new(),
        }
    }

    pub fn lifecycle_ready(generation: u64, framebuffer8_cap: bool) -> Self {
        Self {
            msg_type: IpcMsgType::LifecycleReady,
            flags: if framebuffer8_cap {
                FLAG_FRAMEBUFFER8_CAP
            } else {
                0
            },
            generation,
            cycle: 0,
            payload: Vec::new(),
        }
    }

    pub fn sleep_req(generation: u64, cycle: u64, allow_cover: bool) -> Self {
        Self {
            msg_type: IpcMsgType::SleepReq,
            flags: if allow_cover { FLAG_ALLOW_COVER } else { 0 },
            generation,
            cycle,
            payload: Vec::new(),
        }
    }

    pub fn sleep_ack(generation: u64, cycle: u64, cover_presented: bool, ok: bool) -> Self {
        let mut flags = 0u16;
        if cover_presented {
            flags |= FLAG_COVER_PRESENTED;
        }
        if ok {
            flags |= FLAG_OK;
        }
        Self {
            msg_type: IpcMsgType::SleepAck,
            flags,
            generation,
            cycle,
            payload: Vec::new(),
        }
    }

    pub fn wake_req(
        generation: u64,
        cycle: u64,
        snapshot: Option<(SnapshotEpdc, SnapshotPortrait, u8)>,
    ) -> Self {
        let flags = match snapshot {
            Some((epdc, portrait, fb_rotate)) => {
                pack_snapshot_flags(epdc, portrait, fb_rotate, LaunchMode::Normal)
                    | FLAG_HAS_SNAPSHOT
            }
            None => 0,
        };
        Self {
            msg_type: IpcMsgType::WakeReq,
            flags,
            generation,
            cycle,
            payload: Vec::new(),
        }
    }

    pub fn wake_ack(generation: u64, cycle: u64, ok: bool) -> Self {
        Self {
            msg_type: IpcMsgType::WakeAck,
            flags: if ok { FLAG_OK } else { 0 },
            generation,
            cycle,
            payload: Vec::new(),
        }
    }

    pub fn ordinary_exit(generation: u64, pid: u32) -> Self {
        Self {
            msg_type: IpcMsgType::OrdinaryExit,
            flags: 0,
            generation,
            cycle: 0,
            payload: pid.to_le_bytes().to_vec(),
        }
    }

    pub const fn epdc(&self) -> SnapshotEpdc {
        decode_epdc((self.flags & FLAG_EPDC_MASK) >> FLAG_EPDC_SHIFT)
    }

    pub const fn portrait(&self) -> Option<SnapshotPortrait> {
        decode_portrait((self.flags & FLAG_PORTRAIT_MASK) >> FLAG_PORTRAIT_SHIFT)
    }

    pub const fn fb_rotate(&self) -> u8 {
        ((self.flags & FLAG_FB_ROTATE_MASK) >> FLAG_FB_ROTATE_SHIFT) as u8
    }

    pub const fn launch_mode(&self) -> Option<LaunchMode> {
        decode_launch_mode((self.flags & FLAG_LAUNCH_MODE_MASK) >> FLAG_LAUNCH_MODE_SHIFT)
    }

    pub const fn has_snapshot(&self) -> bool {
        (self.flags & FLAG_HAS_SNAPSHOT) != 0
    }

    pub const fn is_ok(&self) -> bool {
        (self.flags & FLAG_OK) != 0
    }

    pub const fn cover_presented(&self) -> bool {
        (self.flags & FLAG_COVER_PRESENTED) != 0
    }

    pub const fn allow_cover(&self) -> bool {
        (self.flags & FLAG_ALLOW_COVER) != 0
    }

    pub const fn framebuffer8_cap(&self) -> bool {
        (self.flags & FLAG_FRAMEBUFFER8_CAP) != 0
    }

    pub const fn wait_display(&self) -> bool {
        (self.flags & FLAG_WAIT_DISPLAY) != 0
    }

    pub fn exit_pid(&self) -> Option<u32> {
        if self.msg_type != IpcMsgType::OrdinaryExit || self.payload.len() != 4 {
            return None;
        }
        let bytes: [u8; 4] = self.payload[..4].try_into().ok()?;
        Some(u32::from_le_bytes(bytes))
    }

    /// Encode this message into the canonical 28-byte little-endian `KIPC` v1
    /// header followed by `payload`.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        if self.payload.len() > IPC_MAX_PAYLOAD_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "supervisor IPC payload exceeds 256 bytes",
            ));
        }
        let mut out = Vec::with_capacity(IPC_HEADER_BYTES + self.payload.len());
        out.extend_from_slice(&IPC_MAGIC);
        out.push(IPC_PROTOCOL_VERSION);
        out.push(self.msg_type as u8);
        out.extend_from_slice(&self.flags.to_le_bytes());
        out.extend_from_slice(&self.generation.to_le_bytes());
        out.extend_from_slice(&self.cycle.to_le_bytes());
        out.extend_from_slice(&(self.payload.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&self.payload);
        Ok(out)
    }

    /// Decode a complete wire frame (`28 + payload_len` bytes).
    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() < IPC_HEADER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated supervisor IPC header",
            ));
        }
        let hdr: [u8; IPC_HEADER_BYTES] = bytes[..IPC_HEADER_BYTES]
            .try_into()
            .expect("header slice length checked");
        let (msg_type, flags, generation, cycle, payload_len) = decode_header(&hdr)?;
        let expected_len = IPC_HEADER_BYTES + payload_len;
        if bytes.len() != expected_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "supervisor IPC frame length mismatch",
            ));
        }
        Ok(Self {
            msg_type,
            flags,
            generation,
            cycle,
            payload: bytes[IPC_HEADER_BYTES..expected_len].to_vec(),
        })
    }
}

fn decode_header(hdr: &[u8; IPC_HEADER_BYTES]) -> io::Result<(IpcMsgType, u16, u64, u64, usize)> {
    if hdr[0..4] != IPC_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid supervisor IPC magic",
        ));
    }
    if hdr[4] != IPC_PROTOCOL_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported supervisor IPC version",
        ));
    }
    let msg_type = IpcMsgType::from_u8(hdr[5]).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown supervisor IPC message type",
        )
    })?;
    let flags = u16::from_le_bytes([hdr[6], hdr[7]]);
    let generation = u64::from_le_bytes(hdr[8..16].try_into().expect("8 bytes"));
    let cycle = u64::from_le_bytes(hdr[16..24].try_into().expect("8 bytes"));
    let payload_len = u16::from_le_bytes([hdr[24], hdr[25]]) as usize;
    let reserved = u16::from_le_bytes([hdr[26], hdr[27]]);
    if payload_len > IPC_MAX_PAYLOAD_BYTES || reserved != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid supervisor IPC payload length or reserved bits",
        ));
    }
    Ok((msg_type, flags, generation, cycle, payload_len))
}

/// Parse a decimal file descriptor string from `KINDLE_SUP_IPC_FD`.
pub fn parse_fd_env_value(raw: &str) -> io::Result<RawFd> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid KINDLE_SUP_IPC_FD value",
        ));
    }
    raw.parse::<RawFd>().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "KINDLE_SUP_IPC_FD out of range",
        )
    })
}

/// Outcome of [`SupervisorSockEndpoint::recv_timeout`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecvOutcome {
    Message(IpcMessage),
    Timeout,
    PeerClosed,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum PollStatus {
    Ready,
    Timeout,
    Hangup,
}

fn poll_wait(fd: RawFd, events: libc::c_short, deadline: Option<Instant>) -> io::Result<PollStatus> {
    loop {
        let wait_ms: libc::c_int = match deadline {
            None => -1,
            Some(dl) => {
                let now = Instant::now();
                if now >= dl {
                    return Ok(PollStatus::Timeout);
                }
                let ms = (dl - now)
                    .as_millis()
                    .min(libc::c_int::MAX as u128) as libc::c_int;
                ms.max(1)
            }
        };
        let mut pfd = libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        // SAFETY: `pfd` is valid stack storage referencing an owned open fd.
        let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if rc == 0 {
            return Ok(PollStatus::Timeout);
        }
        if (pfd.revents & libc::POLLNVAL) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "supervisor IPC descriptor is invalid",
            ));
        }
        if (pfd.revents & (libc::POLLHUP | libc::POLLERR)) != 0 && (pfd.revents & events) == 0 {
            return Ok(PollStatus::Hangup);
        }
        return Ok(PollStatus::Ready);
    }
}

fn check_immediate_hangup(fd: RawFd) -> bool {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: `pfd` is valid stack storage referencing an owned open fd.
    let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
    rc > 0
        && (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0
        && (pfd.revents & libc::POLLIN) == 0
}

fn set_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: `fcntl(F_GETFD/F_SETFD)` on an open descriptor.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: `fcntl(F_GETFL/F_SETFL)` on an open descriptor.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn configure_fd(fd: RawFd) -> io::Result<()> {
    set_cloexec(fd)?;
    set_nonblocking(fd)?;
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    {
        let one: libc::c_int = 1;
        // SAFETY: `one` is valid stack storage with exact `socklen_t` size.
        let _ = unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_NOSIGPIPE,
                (&one as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
enum StreamReadStatus {
    Complete,
    Timeout,
    PeerClosed,
}

#[cfg(not(target_os = "linux"))]
fn stream_recv_exact(
    fd: RawFd,
    buf: &mut [u8],
    allow_zero_timeout: bool,
    timeout: Option<Duration>,
    deadline: Option<Instant>,
) -> io::Result<StreamReadStatus> {
    let mut got = 0usize;
    while got < buf.len() {
        // SAFETY: `buf[got..]` is valid writable memory of length `buf.len() - got`.
        let n = unsafe {
            libc::recv(
                fd,
                buf[got..].as_mut_ptr().cast(),
                buf.len() - got,
                libc::MSG_DONTWAIT,
            )
        };
        if n > 0 {
            got += n as usize;
            continue;
        }
        if n == 0 {
            return Ok(StreamReadStatus::PeerClosed);
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        if err.kind() == io::ErrorKind::WouldBlock {
            if timeout == Some(Duration::ZERO) && got == 0 && allow_zero_timeout {
                if check_immediate_hangup(fd) {
                    return Ok(StreamReadStatus::PeerClosed);
                }
                return Ok(StreamReadStatus::Timeout);
            }
            let eff_deadline = if timeout == Some(Duration::ZERO) {
                Some(Instant::now() + Duration::from_millis(50))
            } else {
                deadline
            };
            match poll_wait(fd, libc::POLLIN, eff_deadline)? {
                PollStatus::Ready => continue,
                PollStatus::Timeout => {
                    if got == 0 && allow_zero_timeout {
                        return Ok(StreamReadStatus::Timeout);
                    }
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "timed out mid-frame on supervisor IPC stream",
                    ));
                }
                PollStatus::Hangup => return Ok(StreamReadStatus::PeerClosed),
            }
        }
        if matches!(
            err.kind(),
            io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe
        ) {
            return Ok(StreamReadStatus::PeerClosed);
        }
        return Err(err);
    }
    Ok(StreamReadStatus::Complete)
}

/// Owned endpoint of the supervisor/app IPC socketpair.
///
/// Dropping this handle closes the underlying file descriptor, immediately
/// delivering `POLLHUP`/EOF to the remote peer.
#[derive(Debug)]
pub struct SupervisorSockEndpoint {
    fd: OwnedFd,
}

impl SupervisorSockEndpoint {
    /// Create a connected `(supervisor, app)` socketpair.
    ///
    /// Uses `SOCK_SEQPACKET` on Linux and `SOCK_STREAM` on non-Linux Unix,
    /// with `FD_CLOEXEC` and `O_NONBLOCK` enabled on both descriptors.
    pub fn pair() -> io::Result<(Self, Self)> {
        let mut fds: [libc::c_int; 2] = [-1, -1];
        #[cfg(target_os = "linux")]
        {
            // SAFETY: `fds` is valid 2-element stack storage.
            let rc = unsafe {
                libc::socketpair(
                    libc::AF_UNIX,
                    libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
                    0,
                    fds.as_mut_ptr(),
                )
            };
            if rc != 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `socketpair` succeeded and returned two newly owned descriptors.
            let a = unsafe { OwnedFd::from_raw_fd(fds[0]) };
            let b = unsafe { OwnedFd::from_raw_fd(fds[1]) };
            Ok((Self { fd: a }, Self { fd: b }))
        }
        #[cfg(not(target_os = "linux"))]
        {
            // SAFETY: `fds` is valid 2-element stack storage.
            let rc = unsafe {
                libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr())
            };
            if rc != 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: `socketpair` succeeded and returned two newly owned descriptors.
            let a = unsafe { OwnedFd::from_raw_fd(fds[0]) };
            let b = unsafe { OwnedFd::from_raw_fd(fds[1]) };
            configure_fd(a.as_raw_fd())?;
            configure_fd(b.as_raw_fd())?;
            Ok((Self { fd: a }, Self { fd: b }))
        }
    }

    /// Attach to the inherited file descriptor advertised in `KINDLE_SUP_IPC_FD`.
    ///
    /// Returns `Ok(None)` when `KINDLE_SUP_IPC_FD` is unset or empty.
    /// Takes ownership of the inherited descriptor and sets `FD_CLOEXEC` + `O_NONBLOCK`.
    pub fn from_env() -> io::Result<Option<Self>> {
        let raw = match std::env::var(ENV_SUP_IPC_FD) {
            Ok(v) if !v.is_empty() => v,
            Ok(_) | Err(std::env::VarError::NotPresent) => return Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "KINDLE_SUP_IPC_FD is not valid UTF-8",
                ));
            }
        };
        let fd = parse_fd_env_value(&raw)?;
        // SAFETY: `KINDLE_SUP_IPC_FD` is explicitly handed to this child process
        // by the supervisor before `execv` and is claimed once on startup.
        unsafe { Self::from_raw_fd(fd) }.map(Some)
    }

    /// Take ownership of an already-open IPC socket descriptor, validating it
    /// and enabling `FD_CLOEXEC` and `O_NONBLOCK`.
    ///
    /// # Safety
    /// `fd` must be a valid, uniquely owned open Unix socket descriptor.
    pub unsafe fn from_raw_fd(fd: RawFd) -> io::Result<Self> {
        if fd < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative supervisor IPC descriptor",
            ));
        }
        configure_fd(fd)?;
        // SAFETY: caller guarantees `fd` is uniquely owned and `configure_fd`
        // confirmed it is open.
        let owned = unsafe { OwnedFd::from_raw_fd(fd) };
        Ok(Self { fd: owned })
    }

    pub fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    /// Send one framed message, blocking until the socket accepts it or the
    /// peer closes.
    pub fn send(&self, msg: &IpcMessage) -> io::Result<()> {
        self.send_timeout(msg, None)
    }

    /// Send one framed message bounded by `timeout` (`None` blocks until ready,
    /// `Some(Duration::ZERO)` returns `WouldBlock` immediately if full).
    pub fn send_timeout(&self, msg: &IpcMessage, timeout: Option<Duration>) -> io::Result<()> {
        let wire = msg.encode()?;
        let fd = self.fd.as_raw_fd();
        let deadline = timeout.map(|d| Instant::now() + d);

        #[cfg(target_os = "linux")]
        {
            let flags = libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT;
            loop {
                // SAFETY: `wire` is valid readable memory for `wire.len()` bytes.
                let n = unsafe { libc::send(fd, wire.as_ptr().cast(), wire.len(), flags) };
                if n >= 0 {
                    if (n as usize) == wire.len() {
                        return Ok(());
                    }
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "short SEQPACKET write on supervisor IPC socket",
                    ));
                }
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if err.kind() == io::ErrorKind::WouldBlock {
                    if timeout == Some(Duration::ZERO) {
                        return Err(err);
                    }
                    match poll_wait(fd, libc::POLLOUT, deadline)? {
                        PollStatus::Ready => continue,
                        PollStatus::Timeout => {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "supervisor IPC send timed out",
                            ));
                        }
                        PollStatus::Hangup => {
                            return Err(io::Error::new(
                                io::ErrorKind::BrokenPipe,
                                "supervisor IPC peer closed during send",
                            ));
                        }
                    }
                }
                return Err(err);
            }
        }

        #[cfg(not(target_os = "linux"))]
        {
            let mut sent = 0usize;
            while sent < wire.len() {
                // SAFETY: `wire[sent..]` is valid readable memory of length `wire.len() - sent`.
                let n = unsafe {
                    libc::send(
                        fd,
                        wire[sent..].as_ptr().cast(),
                        wire.len() - sent,
                        libc::MSG_DONTWAIT,
                    )
                };
                if n > 0 {
                    sent += n as usize;
                    continue;
                }
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "supervisor IPC peer closed during send",
                    ));
                }
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if err.kind() == io::ErrorKind::WouldBlock {
                    if timeout == Some(Duration::ZERO) && sent == 0 {
                        return Err(err);
                    }
                    let eff_deadline = if timeout == Some(Duration::ZERO) {
                        Some(Instant::now() + Duration::from_millis(50))
                    } else {
                        deadline
                    };
                    match poll_wait(fd, libc::POLLOUT, eff_deadline)? {
                        PollStatus::Ready => continue,
                        PollStatus::Timeout => {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "supervisor IPC send timed out",
                            ));
                        }
                        PollStatus::Hangup => {
                            return Err(io::Error::new(
                                io::ErrorKind::BrokenPipe,
                                "supervisor IPC peer closed during send",
                            ));
                        }
                    }
                }
                return Err(err);
            }
            Ok(())
        }
    }

    /// Receive one framed message, waiting up to `timeout` (`None` blocks
    /// indefinitely, `Some(Duration::ZERO)` polls non-blockingly).
    pub fn recv_timeout(&self, timeout: Option<Duration>) -> io::Result<RecvOutcome> {
        let fd = self.fd.as_raw_fd();
        let deadline = timeout.map(|d| Instant::now() + d);

        #[cfg(target_os = "linux")]
        {
            let mut wire = [0u8; IPC_MAX_FRAME_BYTES];
            loop {
                // SAFETY: `wire` is valid writable stack storage of length `wire.len()`.
                let n = unsafe {
                    libc::recv(fd, wire.as_mut_ptr().cast(), wire.len(), libc::MSG_DONTWAIT)
                };
                if n == 0 {
                    return Ok(RecvOutcome::PeerClosed);
                }
                if n > 0 {
                    return IpcMessage::decode(&wire[..n as usize]).map(RecvOutcome::Message);
                }
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if err.kind() == io::ErrorKind::WouldBlock {
                    if timeout == Some(Duration::ZERO) {
                        if check_immediate_hangup(fd) {
                            return Ok(RecvOutcome::PeerClosed);
                        }
                        return Ok(RecvOutcome::Timeout);
                    }
                    match poll_wait(fd, libc::POLLIN, deadline)? {
                        PollStatus::Ready => continue,
                        PollStatus::Timeout => return Ok(RecvOutcome::Timeout),
                        PollStatus::Hangup => return Ok(RecvOutcome::PeerClosed),
                    }
                }
                if matches!(
                    err.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe
                ) {
                    return Ok(RecvOutcome::PeerClosed);
                }
                return Err(err);
            }
        }

        #[cfg(not(target_os = "linux"))]
        {
            let mut hdr = [0u8; IPC_HEADER_BYTES];
            match stream_recv_exact(fd, &mut hdr, true, timeout, deadline)? {
                StreamReadStatus::Complete => {}
                StreamReadStatus::Timeout => return Ok(RecvOutcome::Timeout),
                StreamReadStatus::PeerClosed => return Ok(RecvOutcome::PeerClosed),
            }
            let (msg_type, flags, generation, cycle, payload_len) = decode_header(&hdr)?;
            let mut payload = vec![0u8; payload_len];
            if payload_len > 0 {
                match stream_recv_exact(fd, &mut payload, false, timeout, deadline)? {
                    StreamReadStatus::Complete => {}
                    StreamReadStatus::Timeout | StreamReadStatus::PeerClosed => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "peer closed mid-frame on supervisor IPC stream",
                        ));
                    }
                }
            }
            Ok(RecvOutcome::Message(IpcMessage {
                msg_type,
                flags,
                generation,
                cycle,
                payload,
            }))
        }
    }
}

impl AsRawFd for SupervisorSockEndpoint {
    fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

/// Initial startup snapshot received from the supervisor during
/// [`ManagedSocketLifecycle::wait_initial_handshake`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InitialHandshake {
    pub generation: u64,
    pub launch_mode: LaunchMode,
    pub epdc: SnapshotEpdc,
    pub portrait: SnapshotPortrait,
    pub fb_rotate: u8,
    pub wait_display_ready: bool,
}

/// High-level lifecycle event yielded by [`ManagedSocketLifecycle::poll_event`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SocketLifecycleEvent {
    /// No message arrived before the requested timeout elapsed.
    None,
    /// Supervisor signaled that display takeover is complete.
    DisplayReady,
    /// Supervisor requested cooperative sleep entry.
    SleepRequest {
        cycle: u64,
        allow_cover: bool,
    },
    /// Supervisor requested cooperative wake/resume.
    WakeRequest {
        cycle: u64,
        epdc: SnapshotEpdc,
        portrait: SnapshotPortrait,
        fb_rotate: u8,
    },
    /// Supervisor closed the socketpair (hangup / crash / shutdown).
    PeerClosed,
}

/// High-level event-driven supervisor lifecycle client built on
/// [`SupervisorSockEndpoint`].
#[derive(Debug)]
pub struct ManagedSocketLifecycle {
    endpoint: SupervisorSockEndpoint,
    generation: u64,
    display_ready: bool,
}

impl ManagedSocketLifecycle {
    /// Attach to the inherited supervisor IPC socket advertised in
    /// `KINDLE_SUP_IPC_FD`. Returns `Ok(None)` when running outside the
    /// upgraded socket-IPC supervisor.
    pub fn from_env() -> io::Result<Option<Self>> {
        Ok(SupervisorSockEndpoint::from_env()?.map(Self::from_endpoint))
    }

    /// Wrap an already-constructed [`SupervisorSockEndpoint`].
    pub fn from_endpoint(endpoint: SupervisorSockEndpoint) -> Self {
        Self {
            endpoint,
            generation: 0,
            display_ready: false,
        }
    }

    /// Borrow the underlying socket descriptor for direct registration into an
    /// application's main `poll(2)` loop.
    pub fn as_raw_fd(&self) -> RawFd {
        self.endpoint.as_raw_fd()
    }

    /// Return the supervisor generation learned during the initial handshake
    /// (`0` before [`Self::wait_initial_handshake`]).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Return whether display ownership has been signaled ready.
    pub fn is_display_ready(&self) -> bool {
        self.display_ready
    }

    /// Borrow the underlying low-level [`SupervisorSockEndpoint`].
    pub fn endpoint(&self) -> &SupervisorSockEndpoint {
        &self.endpoint
    }

    /// Wait for the supervisor's initial `HELLO_SNAPSHOT` frame and, when
    /// `wait_display_ready` is set in its flags, also block until
    /// `DISPLAY_READY` arrives before `timeout` expires.
    pub fn wait_initial_handshake(&mut self, timeout: Duration) -> io::Result<InitialHandshake> {
        let deadline = Instant::now() + timeout;

        let hello = match self.endpoint.recv_timeout(Some(timeout))? {
            RecvOutcome::Message(msg) => msg,
            RecvOutcome::Timeout => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for supervisor HELLO_SNAPSHOT",
                ));
            }
            RecvOutcome::PeerClosed => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "supervisor closed IPC socket before HELLO_SNAPSHOT",
                ));
            }
        };

        if hello.msg_type != IpcMsgType::HelloSnapshot {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected HELLO_SNAPSHOT as first supervisor IPC frame",
            ));
        }

        let launch_mode = hello.launch_mode().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid launch_mode in HELLO_SNAPSHOT",
            )
        })?;
        let portrait = hello.portrait().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid portrait in HELLO_SNAPSHOT",
            )
        })?;
        let epdc = hello.epdc();
        let fb_rotate = hello.fb_rotate();
        let wait_display_ready = hello.wait_display();
        let generation = hello.generation;

        self.generation = generation;

        if wait_display_ready {
            loop {
                let rem = deadline.saturating_duration_since(Instant::now());
                match self.endpoint.recv_timeout(Some(rem))? {
                    RecvOutcome::Message(msg) => {
                        if msg.msg_type == IpcMsgType::DisplayReady && msg.generation == generation
                        {
                            self.display_ready = true;
                            break;
                        }
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "unexpected supervisor IPC frame while waiting for DISPLAY_READY",
                        ));
                    }
                    RecvOutcome::Timeout => {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "timed out waiting for supervisor DISPLAY_READY",
                        ));
                    }
                    RecvOutcome::PeerClosed => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "supervisor closed IPC socket before DISPLAY_READY",
                        ));
                    }
                }
            }
        } else {
            self.display_ready = true;
        }

        Ok(InitialHandshake {
            generation,
            launch_mode,
            epdc,
            portrait,
            fb_rotate,
            wait_display_ready,
        })
    }

    /// Advertise that the application's lifecycle loop is ready for sleep/wake
    /// requests over the socketpair.
    pub fn send_lifecycle_ready(&self, framebuffer8_cap: bool) -> io::Result<()> {
        let msg = IpcMessage::lifecycle_ready(self.generation, framebuffer8_cap);
        self.endpoint.send(&msg)
    }

    /// Poll for the next supervisor lifecycle event, waiting up to `timeout`
    /// (`None` blocks indefinitely, `Some(Duration::ZERO)` checks without
    /// blocking).
    pub fn poll_event(&mut self, timeout: Option<Duration>) -> io::Result<SocketLifecycleEvent> {
        let deadline = timeout.map(|d| Instant::now() + d);
        loop {
            let rem = match (timeout, deadline) {
                (None, _) => None,
                (Some(Duration::ZERO), _) => Some(Duration::ZERO),
                (Some(_), Some(dl)) => Some(dl.saturating_duration_since(Instant::now())),
                (Some(_), None) => Some(Duration::ZERO),
            };
            match self.endpoint.recv_timeout(rem)? {
                RecvOutcome::Timeout => return Ok(SocketLifecycleEvent::None),
                RecvOutcome::PeerClosed => return Ok(SocketLifecycleEvent::PeerClosed),
                RecvOutcome::Message(msg) => {
                    if self.generation != 0 && msg.generation != self.generation {
                        if timeout == Some(Duration::ZERO)
                            || deadline.is_some_and(|dl| Instant::now() >= dl)
                        {
                            return Ok(SocketLifecycleEvent::None);
                        }
                        continue;
                    }
                    match msg.msg_type {
                        IpcMsgType::DisplayReady => {
                            self.display_ready = true;
                            return Ok(SocketLifecycleEvent::DisplayReady);
                        }
                        IpcMsgType::SleepReq => {
                            return Ok(SocketLifecycleEvent::SleepRequest {
                                cycle: msg.cycle,
                                allow_cover: msg.allow_cover(),
                            });
                        }
                        IpcMsgType::WakeReq => {
                            let (epdc, portrait, fb_rotate) = if msg.has_snapshot() {
                                (
                                    msg.epdc(),
                                    msg.portrait().unwrap_or(SnapshotPortrait::None),
                                    msg.fb_rotate(),
                                )
                            } else {
                                (SnapshotEpdc::None, SnapshotPortrait::None, 0)
                            };
                            return Ok(SocketLifecycleEvent::WakeRequest {
                                cycle: msg.cycle,
                                epdc,
                                portrait,
                                fb_rotate,
                            });
                        }
                        IpcMsgType::HelloSnapshot => {
                            if self.generation == 0 {
                                self.generation = msg.generation;
                            }
                            if timeout == Some(Duration::ZERO)
                                || deadline.is_some_and(|dl| Instant::now() >= dl)
                            {
                                return Ok(SocketLifecycleEvent::None);
                            }
                        }
                        IpcMsgType::LifecycleReady
                        | IpcMsgType::SleepAck
                        | IpcMsgType::WakeAck
                        | IpcMsgType::OrdinaryExit => {
                            if timeout == Some(Duration::ZERO)
                                || deadline.is_some_and(|dl| Instant::now() >= dl)
                            {
                                return Ok(SocketLifecycleEvent::None);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Acknowledge a [`SocketLifecycleEvent::SleepRequest`].
    pub fn ack_sleep(&self, cycle: u64, cover_presented: bool, ok: bool) -> io::Result<()> {
        let msg = IpcMessage::sleep_ack(self.generation, cycle, cover_presented, ok);
        self.endpoint.send(&msg)
    }

    /// Acknowledge a [`SocketLifecycleEvent::WakeRequest`].
    pub fn ack_wake(&self, cycle: u64, ok: bool) -> io::Result<()> {
        let msg = IpcMessage::wake_ack(self.generation, cycle, ok);
        self.endpoint.send(&msg)
    }

    /// Inform the supervisor that this process is performing a clean ordinary
    /// exit so the supervisor exits 0 instead of treating termination as a crash.
    pub fn send_ordinary_exit(&self) -> io::Result<()> {
        let msg = IpcMessage::ordinary_exit(self.generation, std::process::id());
        self.endpoint.send(&msg)
    }
}

impl AsRawFd for ManagedSocketLifecycle {
    fn as_raw_fd(&self) -> RawFd {
        self.endpoint.as_raw_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn golden_wire_bytes_match_c_header() {
        let msg = IpcMessage::hello_snapshot(
            0x0102_0304_0506_0708,
            SnapshotEpdc::Y8Inv,
            SnapshotPortrait::Direction(NativePortraitOrientation::Down),
            3,
            LaunchMode::Resume,
            true,
        );
        assert_eq!(msg.flags, 0x42F2);
        let wire = msg.encode().expect("encode hello snapshot");
        let expected: [u8; IPC_HEADER_BYTES] = [
            b'K', b'I', b'P', b'C',
            0x01, 0x01,
            0xF2, 0x42,
            0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00,
            0x00, 0x00,
        ];
        assert_eq!(wire.as_slice(), &expected);

        let decoded = IpcMessage::decode(&wire).expect("decode golden wire");
        assert_eq!(decoded, msg);
        assert_eq!(decoded.epdc(), SnapshotEpdc::Y8Inv);
        assert_eq!(
            decoded.portrait(),
            Some(SnapshotPortrait::Direction(NativePortraitOrientation::Down))
        );
        assert_eq!(decoded.fb_rotate(), 3);
        assert_eq!(decoded.launch_mode(), Some(LaunchMode::Resume));
        assert!(decoded.has_snapshot());
        assert!(decoded.wait_display());
    }

    #[test]
    fn decode_rejects_corrupt_frames() {
        let valid = IpcMessage::display_ready(1).encode().unwrap();

        let mut bad_magic = valid.clone();
        bad_magic[0] = b'X';
        assert!(IpcMessage::decode(&bad_magic).is_err());

        let mut bad_ver = valid.clone();
        bad_ver[4] = 2;
        assert!(IpcMessage::decode(&bad_ver).is_err());

        let mut bad_type = valid.clone();
        bad_type[5] = 9;
        assert!(IpcMessage::decode(&bad_type).is_err());

        let mut bad_reserved = valid.clone();
        bad_reserved[26] = 1;
        assert!(IpcMessage::decode(&bad_reserved).is_err());

        let mut bad_len = valid.clone();
        bad_len[24] = 4;
        assert!(IpcMessage::decode(&bad_len).is_err());

        assert!(IpcMessage::decode(&valid[..10]).is_err());
    }

    #[test]
    fn roundtrip_all_eight_message_types_over_socketpair() {
        let (sup, app) = SupervisorSockEndpoint::pair().expect("create socketpair");

        assert_eq!(
            sup.recv_timeout(Some(Duration::ZERO)).unwrap(),
            RecvOutcome::Timeout
        );

        let messages = [
            IpcMessage::hello_snapshot(
                42,
                SnapshotEpdc::Y8,
                SnapshotPortrait::Direction(NativePortraitOrientation::Up),
                1,
                LaunchMode::Normal,
                true,
            ),
            IpcMessage::display_ready(42),
            IpcMessage::lifecycle_ready(42, true),
            IpcMessage::sleep_req(42, 7, true),
            IpcMessage::sleep_ack(42, 7, true, true),
            IpcMessage::wake_req(
                42,
                7,
                Some((SnapshotEpdc::Framebuffer, SnapshotPortrait::Calibrated, 2)),
            ),
            IpcMessage::wake_ack(42, 7, true),
            IpcMessage::ordinary_exit(42, 12345),
        ];

        for msg in &messages {
            sup.send(msg).expect("send from supervisor");
            let outcome = app
                .recv_timeout(Some(Duration::from_secs(2)))
                .expect("recv in app");
            assert_eq!(outcome, RecvOutcome::Message(msg.clone()));
        }

        // Verify typed field accessors across message kinds.
        assert!(messages[2].framebuffer8_cap());
        assert!(messages[3].allow_cover());
        assert!(messages[4].cover_presented() && messages[4].is_ok());
        assert!(messages[5].has_snapshot());
        assert_eq!(messages[5].epdc(), SnapshotEpdc::Framebuffer);
        assert_eq!(messages[5].portrait(), Some(SnapshotPortrait::Calibrated));
        assert_eq!(messages[5].fb_rotate(), 2);
        assert!(messages[6].is_ok());
        assert_eq!(messages[7].exit_pid(), Some(12345));
    }

    #[test]
    fn peer_drop_triggers_instant_peer_closed_detection() {
        let (sup, app) = SupervisorSockEndpoint::pair().expect("create socketpair");

        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(25));
            drop(app);
        });

        let t0 = Instant::now();
        let outcome = sup
            .recv_timeout(Some(Duration::from_secs(5)))
            .expect("recv after peer drop");
        let elapsed = t0.elapsed();
        handle.join().unwrap();

        assert_eq!(outcome, RecvOutcome::PeerClosed);
        assert!(
            elapsed < Duration::from_secs(1),
            "expected instant EOF wake, took {elapsed:?}"
        );
    }

    #[test]
    fn parse_fd_env_value_validates_strictly() {
        assert_eq!(parse_fd_env_value("0").unwrap(), 0);
        assert_eq!(parse_fd_env_value("42").unwrap(), 42);
        assert!(parse_fd_env_value("").is_err());
        assert!(parse_fd_env_value("-1").is_err());
        assert!(parse_fd_env_value("12abc").is_err());
        assert!(parse_fd_env_value(" 5").is_err());
    }

    #[test]
    fn managed_lifecycle_full_handshake_sleep_wake_and_exit() {
        let (sup, app_ep) = SupervisorSockEndpoint::pair().expect("create socketpair");
        let mut lifecycle = ManagedSocketLifecycle::from_endpoint(app_ep);
        assert!(lifecycle.as_raw_fd() >= 0);

        let sup_thread = thread::spawn(move || {
            sup.send(&IpcMessage::hello_snapshot(
                9,
                SnapshotEpdc::Y8,
                SnapshotPortrait::Direction(NativePortraitOrientation::Up),
                2,
                LaunchMode::Normal,
                true,
            ))
            .expect("send hello");
            thread::sleep(Duration::from_millis(10));
            sup.send(&IpcMessage::display_ready(9))
                .expect("send display_ready");

            let ready = sup
                .recv_timeout(Some(Duration::from_secs(2)))
                .expect("recv lifecycle_ready");
            assert_eq!(
                ready,
                RecvOutcome::Message(IpcMessage::lifecycle_ready(9, true))
            );

            sup.send(&IpcMessage::sleep_req(9, 1, true))
                .expect("send sleep_req");
            let sack = sup
                .recv_timeout(Some(Duration::from_secs(2)))
                .expect("recv sleep_ack");
            assert_eq!(
                sack,
                RecvOutcome::Message(IpcMessage::sleep_ack(9, 1, true, true))
            );

            sup.send(&IpcMessage::wake_req(
                9,
                1,
                Some((SnapshotEpdc::Framebuffer, SnapshotPortrait::Calibrated, 0)),
            ))
            .expect("send wake_req");
            let wack = sup
                .recv_timeout(Some(Duration::from_secs(2)))
                .expect("recv wake_ack");
            assert_eq!(
                wack,
                RecvOutcome::Message(IpcMessage::wake_ack(9, 1, true))
            );

            let exit_msg = sup
                .recv_timeout(Some(Duration::from_secs(2)))
                .expect("recv ordinary_exit");
            match exit_msg {
                RecvOutcome::Message(m) => {
                    assert_eq!(m.msg_type, IpcMsgType::OrdinaryExit);
                    assert_eq!(m.generation, 9);
                    assert_eq!(m.exit_pid(), Some(std::process::id()));
                }
                other => panic!("expected OrdinaryExit message, got {other:?}"),
            }
        });

        let hs = lifecycle
            .wait_initial_handshake(Duration::from_secs(2))
            .expect("initial handshake");
        assert_eq!(
            hs,
            InitialHandshake {
                generation: 9,
                launch_mode: LaunchMode::Normal,
                epdc: SnapshotEpdc::Y8,
                portrait: SnapshotPortrait::Direction(NativePortraitOrientation::Up),
                fb_rotate: 2,
                wait_display_ready: true,
            }
        );
        assert!(lifecycle.is_display_ready());
        assert_eq!(lifecycle.generation(), 9);

        lifecycle
            .send_lifecycle_ready(true)
            .expect("send lifecycle ready");

        let ev1 = lifecycle
            .poll_event(Some(Duration::from_secs(2)))
            .expect("poll sleep req");
        assert_eq!(
            ev1,
            SocketLifecycleEvent::SleepRequest {
                cycle: 1,
                allow_cover: true,
            }
        );
        lifecycle
            .ack_sleep(1, true, true)
            .expect("send sleep ack");

        let ev2 = lifecycle
            .poll_event(Some(Duration::from_secs(2)))
            .expect("poll wake req");
        assert_eq!(
            ev2,
            SocketLifecycleEvent::WakeRequest {
                cycle: 1,
                epdc: SnapshotEpdc::Framebuffer,
                portrait: SnapshotPortrait::Calibrated,
                fb_rotate: 0,
            }
        );
        lifecycle.ack_wake(1, true).expect("send wake ack");
        lifecycle
            .send_ordinary_exit()
            .expect("send ordinary exit");

        sup_thread.join().unwrap();
    }

    #[test]
    fn managed_lifecycle_immediate_handshake_without_wait_display() {
        let (sup, app_ep) = SupervisorSockEndpoint::pair().expect("create socketpair");
        let mut lifecycle = ManagedSocketLifecycle::from_endpoint(app_ep);

        sup.send(&IpcMessage::hello_snapshot(
            3,
            SnapshotEpdc::Y8Inv,
            SnapshotPortrait::Fixed,
            0,
            LaunchMode::Resume,
            false,
        ))
        .expect("send hello");

        let hs = lifecycle
            .wait_initial_handshake(Duration::from_secs(1))
            .expect("handshake without display wait");
        assert_eq!(hs.generation, 3);
        assert_eq!(hs.launch_mode, LaunchMode::Resume);
        assert_eq!(hs.epdc, SnapshotEpdc::Y8Inv);
        assert_eq!(hs.portrait, SnapshotPortrait::Fixed);
        assert!(!hs.wait_display_ready);
        assert!(lifecycle.is_display_ready());

        assert_eq!(
            lifecycle.poll_event(Some(Duration::ZERO)).unwrap(),
            SocketLifecycleEvent::None
        );

        sup.send(&IpcMessage::display_ready(3))
            .expect("send late display_ready");
        assert_eq!(
            lifecycle.poll_event(Some(Duration::from_secs(1))).unwrap(),
            SocketLifecycleEvent::DisplayReady
        );
    }

    #[test]
    fn managed_lifecycle_peer_drop_yields_peer_closed() {
        let (sup, app_ep) = SupervisorSockEndpoint::pair().expect("create socketpair");
        let mut lifecycle = ManagedSocketLifecycle::from_endpoint(app_ep);

        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            drop(sup);
        });

        let t0 = Instant::now();
        let ev = lifecycle
            .poll_event(Some(Duration::from_secs(5)))
            .expect("poll after peer drop");
        let elapsed = t0.elapsed();
        handle.join().unwrap();

        assert_eq!(ev, SocketLifecycleEvent::PeerClosed);
        assert!(
            elapsed < Duration::from_secs(1),
            "expected instant PeerClosed wake, took {elapsed:?}"
        );
    }
}
