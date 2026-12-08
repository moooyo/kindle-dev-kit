//! Event-driven Unix socketpair supervisor IPC (`SOCK_SEQPACKET` on Linux,
//! identically framed `SOCK_STREAM` on non-Linux Unix), matching
//! `c/launcher/kindle_ipc_sock.{h,c}` byte-for-byte via the schema-generated
//! `KIPC` v2 constants in [`crate::kipc_wire`].
//!
//! Supports `SCM_RIGHTS` ancillary file-descriptor passing (up to 3 descriptors:
//! `fb0`, `touch`, `stylus`) and instant `POLLHUP`/EOF peer-crash detection
//! using only `std` and `libc`.

use std::io;
use std::mem::{size_of, zeroed};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::time::{Duration, Instant};

use kindle_epdc::orientation::NativePortraitOrientation;
use crate::supervisor_protocol::{LaunchMode, SnapshotEpdc, SnapshotPortrait};

pub use crate::kipc_wire::{
    ENV_SUP_IPC_FD, EPDC_FRAMEBUFFER, EPDC_NONE, EPDC_Y8, EPDC_Y8INV, FD_MASK_ALL, FD_MASK_FB0,
    FD_MASK_STYLUS, FD_MASK_TOUCH, FD_SLOT_FB0, FD_SLOT_STYLUS, FD_SLOT_TOUCH, FLAG_ALLOW_COVER,
    FLAG_COVER_PRESENTED, FLAG_EPDC_MASK, FLAG_EPDC_SHIFT, FLAG_FB_ROTATE_MASK,
    FLAG_FB_ROTATE_SHIFT, FLAG_FRAMEBUFFER8_CAP, FLAG_HAS_FDS, FLAG_HAS_SNAPSHOT,
    FLAG_LAUNCH_MODE_MASK, FLAG_LAUNCH_MODE_SHIFT, FLAG_OK, FLAG_PORTRAIT_MASK,
    FLAG_PORTRAIT_SHIFT, FLAG_WAIT_DISPLAY, IPC_HEADER_BYTES, IPC_MAGIC, IPC_MAX_FDS,
    IPC_MAX_FRAME_BYTES, IPC_MAX_PAYLOAD_BYTES, IPC_PROTOCOL_VERSION, IpcMsgType,
    LAUNCH_MODE_NATIVE_RETURN, LAUNCH_MODE_NORMAL, LAUNCH_MODE_RESUME, OFF_CYCLE, OFF_FLAGS,
    OFF_GENERATION, OFF_MAGIC, OFF_MSG_TYPE, OFF_PAYLOAD_LEN, OFF_RESERVED, OFF_VERSION,
    PORTRAIT_CALIBRATED, PORTRAIT_DOWN, PORTRAIT_FIXED, PORTRAIT_NONE, PORTRAIT_UP,
};

const fn encode_epdc(epdc: SnapshotEpdc) -> u16 {
    match epdc {
        SnapshotEpdc::None => EPDC_NONE,
        SnapshotEpdc::Y8 => EPDC_Y8,
        SnapshotEpdc::Y8Inv => EPDC_Y8INV,
        SnapshotEpdc::Framebuffer => EPDC_FRAMEBUFFER,
    }
}

const fn decode_epdc(bits: u16) -> SnapshotEpdc {
    match bits & 0x3 {
        EPDC_NONE => SnapshotEpdc::None,
        EPDC_Y8 => SnapshotEpdc::Y8,
        EPDC_Y8INV => SnapshotEpdc::Y8Inv,
        _ => SnapshotEpdc::Framebuffer,
    }
}

const fn encode_portrait(portrait: SnapshotPortrait) -> u16 {
    match portrait {
        SnapshotPortrait::None => PORTRAIT_NONE,
        SnapshotPortrait::Fixed => PORTRAIT_FIXED,
        SnapshotPortrait::Calibrated => PORTRAIT_CALIBRATED,
        SnapshotPortrait::Direction(NativePortraitOrientation::Up) => PORTRAIT_UP,
        SnapshotPortrait::Direction(NativePortraitOrientation::Down) => PORTRAIT_DOWN,
    }
}

const fn decode_portrait(bits: u16) -> Option<SnapshotPortrait> {
    match bits & 0x7 {
        PORTRAIT_NONE => Some(SnapshotPortrait::None),
        PORTRAIT_FIXED => Some(SnapshotPortrait::Fixed),
        PORTRAIT_CALIBRATED => Some(SnapshotPortrait::Calibrated),
        PORTRAIT_UP => Some(SnapshotPortrait::Direction(NativePortraitOrientation::Up)),
        PORTRAIT_DOWN => Some(SnapshotPortrait::Direction(NativePortraitOrientation::Down)),
        _ => None,
    }
}

const fn encode_launch_mode(mode: LaunchMode) -> u16 {
    match mode {
        LaunchMode::Normal => LAUNCH_MODE_NORMAL,
        LaunchMode::Resume => LAUNCH_MODE_RESUME,
        LaunchMode::NativeReturn => LAUNCH_MODE_NATIVE_RETURN,
    }
}

const fn decode_launch_mode(bits: u16) -> Option<LaunchMode> {
    match bits & 0x3 {
        LAUNCH_MODE_NORMAL => Some(LaunchMode::Normal),
        LAUNCH_MODE_RESUME => Some(LaunchMode::Resume),
        LAUNCH_MODE_NATIVE_RETURN => Some(LaunchMode::NativeReturn),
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

fn validate_fd_mask_payload(flags: u16, payload: &[u8]) -> io::Result<()> {
    if (flags & FLAG_HAS_FDS) == 0 {
        return Ok(());
    }
    let Some(&mask) = payload.first() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "KIPC v2 FLAG_HAS_FDS set without fd_mask payload byte",
        ));
    };
    if mask == 0 || (mask & !FD_MASK_ALL) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid KIPC v2 fd_mask byte",
        ));
    }
    Ok(())
}

/// Owned device file descriptors passed via `KIPC` v2 `SCM_RIGHTS`.
///
/// Descriptors are mapped to typed slots (`fb0`, `touch`, `stylus`) according
/// to the 3-bit `fd_mask` in `payload[0]`. Dropping this struct automatically
/// closes any remaining owned descriptors.
#[derive(Debug, Default)]
pub struct ReceivedFds {
    pub fb0: Option<OwnedFd>,
    pub touch: Option<OwnedFd>,
    pub stylus: Option<OwnedFd>,
}

impl ReceivedFds {
    pub const fn new() -> Self {
        Self {
            fb0: None,
            touch: None,
            stylus: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.fb0.is_none() && self.touch.is_none() && self.stylus.is_none()
    }

    pub fn len(&self) -> usize {
        usize::from(self.fb0.is_some())
            + usize::from(self.touch.is_some())
            + usize::from(self.stylus.is_some())
    }

    pub fn fd_mask(&self) -> u8 {
        let mut mask = 0u8;
        if self.fb0.is_some() {
            mask |= FD_MASK_FB0;
        }
        if self.touch.is_some() {
            mask |= FD_MASK_TOUCH;
        }
        if self.stylus.is_some() {
            mask |= FD_MASK_STYLUS;
        }
        mask
    }

    /// Borrow raw descriptors in canonical ascending slot order (`FB0`, `TOUCH`, `STYLUS`)
    /// paired with their corresponding `fd_mask`.
    pub fn as_raw_fds(&self) -> (u8, Vec<RawFd>) {
        let mut mask = 0u8;
        let mut raw = Vec::with_capacity(IPC_MAX_FDS);
        if let Some(fd) = &self.fb0 {
            mask |= FD_MASK_FB0;
            raw.push(fd.as_raw_fd());
        }
        if let Some(fd) = &self.touch {
            mask |= FD_MASK_TOUCH;
            raw.push(fd.as_raw_fd());
        }
        if let Some(fd) = &self.stylus {
            mask |= FD_MASK_STYLUS;
            raw.push(fd.as_raw_fd());
        }
        (mask, raw)
    }

    /// Map a flat list of `SCM_RIGHTS` descriptors into typed slots according to `fd_mask`.
    pub fn from_slot_mask(fd_mask: u8, fds: Vec<OwnedFd>) -> io::Result<Self> {
        if (fd_mask & !FD_MASK_ALL) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unknown bits set in KIPC v2 fd_mask",
            ));
        }
        let expected = fd_mask.count_ones() as usize;
        if fds.len() != expected {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "SCM_RIGHTS descriptor count mismatch: fd_mask 0x{fd_mask:02x} expects {expected}, got {}",
                    fds.len()
                ),
            ));
        }
        let mut iter = fds.into_iter();
        let fb0 = if (fd_mask & FD_MASK_FB0) != 0 {
            iter.next()
        } else {
            None
        };
        let touch = if (fd_mask & FD_MASK_TOUCH) != 0 {
            iter.next()
        } else {
            None
        };
        let stylus = if (fd_mask & FD_MASK_STYLUS) != 0 {
            iter.next()
        } else {
            None
        };
        Ok(Self { fb0, touch, stylus })
    }

    pub fn take_fb0(&mut self) -> Option<OwnedFd> {
        self.fb0.take()
    }

    pub fn take_touch(&mut self) -> Option<OwnedFd> {
        self.touch.take()
    }

    pub fn take_stylus(&mut self) -> Option<OwnedFd> {
        self.stylus.take()
    }
}

/// Decoded `KIPC` v2 supervisor IPC frame.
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

    /// Attach or clear the `KIPC` v2 `FLAG_HAS_FDS` flag and `payload[0]` slot mask.
    pub fn with_fd_mask(mut self, fd_mask: u8) -> io::Result<Self> {
        if (fd_mask & !FD_MASK_ALL) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unknown bits set in KIPC v2 fd_mask",
            ));
        }
        if fd_mask == 0 {
            self.flags &= !FLAG_HAS_FDS;
            if self.payload.len() == 1
                && matches!(
                    self.msg_type,
                    IpcMsgType::HelloSnapshot | IpcMsgType::WakeReq
                )
            {
                self.payload.clear();
            }
        } else {
            self.flags |= FLAG_HAS_FDS;
            if self.payload.is_empty() {
                self.payload.push(fd_mask);
            } else {
                self.payload[0] = fd_mask;
            }
        }
        Ok(self)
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

    pub const fn has_fds(&self) -> bool {
        (self.flags & FLAG_HAS_FDS) != 0
    }

    pub fn fd_mask(&self) -> u8 {
        if !self.has_fds() {
            return 0;
        }
        self.payload.first().copied().unwrap_or(0) & FD_MASK_ALL
    }

    pub fn exit_pid(&self) -> Option<u32> {
        if self.msg_type != IpcMsgType::OrdinaryExit || self.payload.len() != 4 {
            return None;
        }
        let bytes: [u8; 4] = self.payload[..4].try_into().ok()?;
        Some(u32::from_le_bytes(bytes))
    }

    /// Encode this message into the canonical 28-byte little-endian `KIPC` v2
    /// header followed by `payload`.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        if self.payload.len() > IPC_MAX_PAYLOAD_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "supervisor IPC payload exceeds 256 bytes",
            ));
        }
        validate_fd_mask_payload(self.flags, &self.payload)?;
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
        let payload = bytes[IPC_HEADER_BYTES..expected_len].to_vec();
        validate_fd_mask_payload(flags, &payload)?;
        Ok(Self {
            msg_type,
            flags,
            generation,
            cycle,
            payload,
        })
    }
}

fn decode_header(hdr: &[u8; IPC_HEADER_BYTES]) -> io::Result<(IpcMsgType, u16, u64, u64, usize)> {
    if hdr[OFF_MAGIC..OFF_MAGIC + 4] != IPC_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid supervisor IPC magic",
        ));
    }
    if hdr[OFF_VERSION] != IPC_PROTOCOL_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported supervisor IPC version",
        ));
    }
    let msg_type = IpcMsgType::from_u8(hdr[OFF_MSG_TYPE]).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown supervisor IPC message type",
        )
    })?;
    let flags = u16::from_le_bytes([hdr[OFF_FLAGS], hdr[OFF_FLAGS + 1]]);
    let generation = u64::from_le_bytes(
        hdr[OFF_GENERATION..OFF_GENERATION + 8]
            .try_into()
            .expect("8 bytes"),
    );
    let cycle = u64::from_le_bytes(hdr[OFF_CYCLE..OFF_CYCLE + 8].try_into().expect("8 bytes"));
    let payload_len = u16::from_le_bytes([hdr[OFF_PAYLOAD_LEN], hdr[OFF_PAYLOAD_LEN + 1]]) as usize;
    let reserved = u16::from_le_bytes([hdr[OFF_RESERVED], hdr[OFF_RESERVED + 1]]);
    if payload_len > IPC_MAX_PAYLOAD_BYTES || reserved != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid supervisor IPC payload length or reserved bits",
        ));
    }
    if (flags & FLAG_HAS_FDS) != 0 && payload_len < 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "KIPC v2 FLAG_HAS_FDS requires at least 1 payload byte",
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

/// Outcome of [`SupervisorSockEndpoint::recv_with_fds`].
#[derive(Debug)]
pub enum RecvFdsOutcome {
    Message { msg: IpcMessage, fds: Vec<OwnedFd> },
    Timeout,
    PeerClosed,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum PollStatus {
    Ready,
    Timeout,
    Hangup,
}

/// Properly aligned stack buffer for `SCM_RIGHTS` control messages.
#[repr(C)]
struct CmsgBuf {
    _align: [libc::cmsghdr; 0],
    bytes: [u8; 128],
}

impl CmsgBuf {
    fn zeroed() -> Self {
        Self {
            _align: [],
            bytes: [0u8; 128],
        }
    }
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
                let ms = (dl - now).as_millis().min(libc::c_int::MAX as u128) as libc::c_int;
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
                size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
    }
    Ok(())
}

/// Extract `SCM_RIGHTS` descriptors from `msgh` after a successful `recvmsg`.
///
/// Every received descriptor is immediately wrapped in an `OwnedFd` (with
/// `FD_CLOEXEC` enforced on non-Linux Unix where `MSG_CMSG_CLOEXEC` is absent).
/// If `keep_fds` is `false`, descriptors are dropped/closed immediately without
/// error. If `keep_fds` is `true` and more than `IPC_MAX_FDS` arrive or
/// `MSG_CTRUNC` is set, returns `InvalidData` while dropping all received FDs.
fn extract_cmsg_fds(
    msgh: &libc::msghdr,
    keep_fds: bool,
    out: &mut Vec<OwnedFd>,
) -> io::Result<()> {
    let mut overflow = keep_fds && (msgh.msg_flags & libc::MSG_CTRUNC) != 0;

    // SAFETY: `msgh` was populated by a successful `recvmsg` call whose control
    // buffer remains alive for the duration of this loop.
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(msgh);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let data_ptr = libc::CMSG_DATA(cmsg);
                let hdr_len = data_ptr.offset_from(cmsg.cast::<u8>()) as usize;
                let cmsg_len = (*cmsg).cmsg_len as usize;
                if cmsg_len >= hdr_len {
                    let count = (cmsg_len - hdr_len) / size_of::<RawFd>();
                    for i in 0..count {
                        let mut raw_fd: RawFd = -1;
                        std::ptr::copy_nonoverlapping(
                            data_ptr.add(i * size_of::<RawFd>()),
                            (&mut raw_fd as *mut RawFd).cast::<u8>(),
                            size_of::<RawFd>(),
                        );
                        if raw_fd < 0 {
                            continue;
                        }
                        #[cfg(not(target_os = "linux"))]
                        let _ = set_cloexec(raw_fd);
                        let owned = OwnedFd::from_raw_fd(raw_fd);
                        if !keep_fds {
                            drop(owned);
                        } else if out.len() < IPC_MAX_FDS {
                            out.push(owned);
                        } else {
                            drop(owned);
                            overflow = true;
                        }
                    }
                }
            }
            cmsg = libc::CMSG_NXTHDR(msgh, cmsg);
        }
    }

    if overflow {
        out.clear();
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "received excess or truncated SCM_RIGHTS descriptors",
        ));
    }
    Ok(())
}

fn populate_send_cmsg(msgh: &mut libc::msghdr, ctrl: &mut CmsgBuf, fds: &[RawFd]) -> io::Result<()> {
    if fds.is_empty() {
        return Ok(());
    }
    let payload_bytes = size_of::<RawFd>() * fds.len();
    // SAFETY: `CMSG_SPACE` and `CMSG_LEN` compute kernel ancillary buffer sizes.
    let space = unsafe { libc::CMSG_SPACE(payload_bytes as libc::c_uint) as usize };
    if space > ctrl.bytes.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "SCM_RIGHTS control buffer overflow",
        ));
    }
    msgh.msg_control = ctrl.bytes.as_mut_ptr().cast();
    msgh.msg_controllen = space as _;
    // SAFETY: `ctrl` is aligned for `cmsghdr` and has at least `space` bytes.
    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(msgh);
        if cmsg.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "failed to initialize SCM_RIGHTS cmsghdr",
            ));
        }
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(payload_bytes as libc::c_uint) as _;
        std::ptr::copy_nonoverlapping(
            fds.as_ptr().cast::<u8>(),
            libc::CMSG_DATA(cmsg),
            payload_bytes,
        );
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
fn stream_recv_exact_fds(
    fd: RawFd,
    buf: &mut [u8],
    allow_zero_timeout: bool,
    keep_fds: bool,
    fds_out: &mut Vec<OwnedFd>,
    timeout: Option<Duration>,
    deadline: Option<Instant>,
) -> io::Result<StreamReadStatus> {
    let mut got = 0usize;
    while got < buf.len() {
        let mut ctrl = CmsgBuf::zeroed();
        let mut iov = libc::iovec {
            iov_base: buf[got..].as_mut_ptr().cast(),
            iov_len: buf.len() - got,
        };
        // SAFETY: `msghdr` is zero-initialized and borrows valid stack buffers.
        let mut msgh: libc::msghdr = unsafe { zeroed() };
        msgh.msg_iov = &mut iov;
        msgh.msg_iovlen = 1 as _;
        msgh.msg_control = ctrl.bytes.as_mut_ptr().cast();
        msgh.msg_controllen = ctrl.bytes.len() as _;

        // SAFETY: `fd` is open and `msgh` pointers remain valid for the syscall.
        let n = unsafe { libc::recvmsg(fd, &mut msgh, libc::MSG_DONTWAIT) };
        if n > 0 {
            extract_cmsg_fds(&msgh, keep_fds, fds_out)?;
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

    /// Send one framed message without ancillary descriptors, blocking until
    /// accepted or the peer closes.
    pub fn send(&self, msg: &IpcMessage) -> io::Result<()> {
        self.send_with_fds(msg, &[], None)
    }

    /// Send one framed message without ancillary descriptors, bounded by `timeout`.
    pub fn send_timeout(&self, msg: &IpcMessage, timeout: Option<Duration>) -> io::Result<()> {
        self.send_with_fds(msg, &[], timeout)
    }

    /// Send one framed `KIPC` v2 message with up to [`IPC_MAX_FDS`] `SCM_RIGHTS`
    /// ancillary file descriptors, bounded by `timeout`.
    pub fn send_with_fds(
        &self,
        msg: &IpcMessage,
        fds: &[RawFd],
        timeout: Option<Duration>,
    ) -> io::Result<()> {
        if fds.len() > IPC_MAX_FDS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "too many SCM_RIGHTS file descriptors for KIPC v2 frame",
            ));
        }
        if fds.iter().any(|&f| f < 0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative file descriptor in SCM_RIGHTS list",
            ));
        }
        let wire = msg.encode()?;
        let fd = self.fd.as_raw_fd();
        let deadline = timeout.map(|d| Instant::now() + d);

        #[cfg(target_os = "linux")]
        {
            let mut ctrl = CmsgBuf::zeroed();
            let mut iov = libc::iovec {
                iov_base: wire.as_ptr() as *mut libc::c_void,
                iov_len: wire.len(),
            };
            // SAFETY: `msghdr` is zero-initialized and populated with valid pointers.
            let mut msgh: libc::msghdr = unsafe { zeroed() };
            msgh.msg_iov = &mut iov;
            msgh.msg_iovlen = 1 as _;
            populate_send_cmsg(&mut msgh, &mut ctrl, fds)?;

            let flags = libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT;
            loop {
                // SAFETY: `fd` is open and `msgh` buffers stay valid for the syscall.
                let n = unsafe { libc::sendmsg(fd, &msgh, flags) };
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
                let mut ctrl = CmsgBuf::zeroed();
                let mut iov = libc::iovec {
                    iov_base: wire[sent..].as_ptr() as *mut libc::c_void,
                    iov_len: wire.len() - sent,
                };
                // SAFETY: `msghdr` is zero-initialized and populated with valid pointers.
                let mut msgh: libc::msghdr = unsafe { zeroed() };
                msgh.msg_iov = &mut iov;
                msgh.msg_iovlen = 1 as _;
                if sent == 0 {
                    populate_send_cmsg(&mut msgh, &mut ctrl, fds)?;
                }

                // SAFETY: `fd` is open and `msgh` buffers stay valid for the syscall.
                let n = unsafe { libc::sendmsg(fd, &msgh, libc::MSG_DONTWAIT) };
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

    /// Receive one framed message, discarding any attached `SCM_RIGHTS`
    /// descriptors cleanly without leaking them.
    pub fn recv_timeout(&self, timeout: Option<Duration>) -> io::Result<RecvOutcome> {
        match self.recv_inner(timeout, false)? {
            RecvFdsOutcome::Message { msg, .. } => Ok(RecvOutcome::Message(msg)),
            RecvFdsOutcome::Timeout => Ok(RecvOutcome::Timeout),
            RecvFdsOutcome::PeerClosed => Ok(RecvOutcome::PeerClosed),
        }
    }

    /// Receive one framed `KIPC` v2 message along with any attached `SCM_RIGHTS`
    /// descriptors (all marked `FD_CLOEXEC` and owned via [`OwnedFd`]).
    pub fn recv_with_fds(&self, timeout: Option<Duration>) -> io::Result<RecvFdsOutcome> {
        self.recv_inner(timeout, true)
    }

    /// Alias for [`Self::recv_with_fds`] matching [`Self::recv_timeout`] naming.
    pub fn recv_fds_timeout(&self, timeout: Option<Duration>) -> io::Result<RecvFdsOutcome> {
        self.recv_with_fds(timeout)
    }

    fn recv_inner(&self, timeout: Option<Duration>, keep_fds: bool) -> io::Result<RecvFdsOutcome> {
        let fd = self.fd.as_raw_fd();
        let deadline = timeout.map(|d| Instant::now() + d);

        #[cfg(target_os = "linux")]
        {
            let mut wire = [0u8; IPC_MAX_FRAME_BYTES];
            let recv_flags = libc::MSG_DONTWAIT | libc::MSG_CMSG_CLOEXEC;
            loop {
                let mut ctrl = CmsgBuf::zeroed();
                let mut iov = libc::iovec {
                    iov_base: wire.as_mut_ptr().cast(),
                    iov_len: wire.len(),
                };
                // SAFETY: `msghdr` is zero-initialized and references valid stack buffers.
                let mut msgh: libc::msghdr = unsafe { zeroed() };
                msgh.msg_iov = &mut iov;
                msgh.msg_iovlen = 1 as _;
                msgh.msg_control = ctrl.bytes.as_mut_ptr().cast();
                msgh.msg_controllen = ctrl.bytes.len() as _;

                // SAFETY: `fd` is open and `msgh` buffers stay valid for the syscall.
                let n = unsafe { libc::recvmsg(fd, &mut msgh, recv_flags) };
                if n == 0 {
                    return Ok(RecvFdsOutcome::PeerClosed);
                }
                if n > 0 {
                    let mut fds = Vec::new();
                    extract_cmsg_fds(&msgh, keep_fds, &mut fds)?;
                    let msg = IpcMessage::decode(&wire[..n as usize])?;
                    return Ok(RecvFdsOutcome::Message { msg, fds });
                }
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if err.kind() == io::ErrorKind::WouldBlock {
                    if timeout == Some(Duration::ZERO) {
                        if check_immediate_hangup(fd) {
                            return Ok(RecvFdsOutcome::PeerClosed);
                        }
                        return Ok(RecvFdsOutcome::Timeout);
                    }
                    match poll_wait(fd, libc::POLLIN, deadline)? {
                        PollStatus::Ready => continue,
                        PollStatus::Timeout => return Ok(RecvFdsOutcome::Timeout),
                        PollStatus::Hangup => return Ok(RecvFdsOutcome::PeerClosed),
                    }
                }
                if matches!(
                    err.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe
                ) {
                    return Ok(RecvFdsOutcome::PeerClosed);
                }
                return Err(err);
            }
        }

        #[cfg(not(target_os = "linux"))]
        {
            let mut fds = Vec::new();
            let mut hdr = [0u8; IPC_HEADER_BYTES];
            match stream_recv_exact_fds(fd, &mut hdr, true, keep_fds, &mut fds, timeout, deadline)?
            {
                StreamReadStatus::Complete => {}
                StreamReadStatus::Timeout => return Ok(RecvFdsOutcome::Timeout),
                StreamReadStatus::PeerClosed => return Ok(RecvFdsOutcome::PeerClosed),
            }
            let (msg_type, flags, generation, cycle, payload_len) = decode_header(&hdr)?;
            let mut payload = vec![0u8; payload_len];
            if payload_len > 0 {
                match stream_recv_exact_fds(
                    fd,
                    &mut payload,
                    false,
                    keep_fds,
                    &mut fds,
                    timeout,
                    deadline,
                )? {
                    StreamReadStatus::Complete => {}
                    StreamReadStatus::Timeout | StreamReadStatus::PeerClosed => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "peer closed mid-frame on supervisor IPC stream",
                        ));
                    }
                }
            }
            validate_fd_mask_payload(flags, &payload)?;
            Ok(RecvFdsOutcome::Message {
                msg: IpcMessage {
                    msg_type,
                    flags,
                    generation,
                    cycle,
                    payload,
                },
                fds,
            })
        }
    }
}

impl AsRawFd for SupervisorSockEndpoint {
    fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

/// Initial startup snapshot and optional pre-opened device FDs received from
/// the supervisor during [`ManagedSocketLifecycle::wait_initial_handshake`].
#[derive(Debug)]
pub struct InitialHandshake {
    pub generation: u64,
    pub launch_mode: LaunchMode,
    pub epdc: SnapshotEpdc,
    pub portrait: SnapshotPortrait,
    pub fb_rotate: u8,
    pub wait_display_ready: bool,
    pub fds: ReceivedFds,
}

/// High-level lifecycle event yielded by [`ManagedSocketLifecycle::poll_event`].
#[derive(Debug)]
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
    /// Supervisor requested cooperative wake/resume (with optional re-probed device FDs).
    WakeRequest {
        cycle: u64,
        epdc: SnapshotEpdc,
        portrait: SnapshotPortrait,
        fb_rotate: u8,
        fds: ReceivedFds,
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
    /// supervisor.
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

    /// Wait for the supervisor's initial `HELLO_SNAPSHOT` frame (including any
    /// `SCM_RIGHTS` pre-opened device FDs) and, when `wait_display_ready` is
    /// set in its flags, also block until `DISPLAY_READY` arrives before
    /// `timeout` expires.
    pub fn wait_initial_handshake(&mut self, timeout: Duration) -> io::Result<InitialHandshake> {
        let deadline = Instant::now() + timeout;

        let (hello, raw_fds) = match self.endpoint.recv_with_fds(Some(timeout))? {
            RecvFdsOutcome::Message { msg, fds } => (msg, fds),
            RecvFdsOutcome::Timeout => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out waiting for supervisor HELLO_SNAPSHOT",
                ));
            }
            RecvFdsOutcome::PeerClosed => {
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
        let fds = ReceivedFds::from_slot_mask(hello.fd_mask(), raw_fds)?;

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
            fds,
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
            match self.endpoint.recv_with_fds(rem)? {
                RecvFdsOutcome::Timeout => return Ok(SocketLifecycleEvent::None),
                RecvFdsOutcome::PeerClosed => return Ok(SocketLifecycleEvent::PeerClosed),
                RecvFdsOutcome::Message { msg, fds: raw_fds } => {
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
                            let fds = ReceivedFds::from_slot_mask(msg.fd_mask(), raw_fds)?;
                            return Ok(SocketLifecycleEvent::WakeRequest {
                                cycle: msg.cycle,
                                epdc,
                                portrait,
                                fb_rotate,
                                fds,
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
    use std::io::Read;
    use std::thread;

    fn make_pipe_with_bytes(data: &[u8]) -> OwnedFd {
        let mut fds: [libc::c_int; 2] = [-1, -1];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let written = unsafe { libc::write(fds[1], data.as_ptr().cast(), data.len()) };
        assert_eq!(written as usize, data.len());
        unsafe { libc::close(fds[1]) };
        unsafe { OwnedFd::from_raw_fd(fds[0]) }
    }

    fn read_fd_to_string(fd: OwnedFd) -> String {
        let mut file = std::fs::File::from(fd);
        let mut s = String::new();
        file.read_to_string(&mut s).expect("read from received fd");
        s
    }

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
            0x02, 0x01,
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
        assert!(!decoded.has_fds());
        assert_eq!(decoded.fd_mask(), 0);

        let msg_fds = msg
            .with_fd_mask(FD_MASK_FB0 | FD_MASK_STYLUS)
            .expect("attach fd mask");
        assert!(msg_fds.has_fds());
        assert_eq!(msg_fds.flags, 0xC2F2);
        assert_eq!(msg_fds.fd_mask(), 0x05);
        let wire_fds = msg_fds.encode().expect("encode with fd mask");
        assert_eq!(wire_fds.len(), 29);
        assert_eq!(wire_fds[28], 0x05);
        assert_eq!(IpcMessage::decode(&wire_fds).unwrap(), msg_fds);
    }

    #[test]
    fn decode_rejects_corrupt_and_legacy_v1_frames() {
        let valid = IpcMessage::display_ready(1).encode().unwrap();

        let mut bad_magic = valid.clone();
        bad_magic[0] = b'X';
        assert!(IpcMessage::decode(&bad_magic).is_err());

        let mut legacy_v1 = valid.clone();
        legacy_v1[4] = 1;
        assert!(IpcMessage::decode(&legacy_v1).is_err());

        let mut bad_type = valid.clone();
        bad_type[5] = 9;
        assert!(IpcMessage::decode(&bad_type).is_err());

        let mut bad_reserved = valid.clone();
        bad_reserved[26] = 1;
        assert!(IpcMessage::decode(&bad_reserved).is_err());

        let mut bad_len = valid.clone();
        bad_len[24] = 4;
        assert!(IpcMessage::decode(&bad_len).is_err());

        let mut has_fds_no_payload = valid.clone();
        has_fds_no_payload[7] |= 0x80;
        assert!(IpcMessage::decode(&has_fds_no_payload).is_err());

        let mut has_fds_zero_mask = valid.clone();
        has_fds_zero_mask[7] |= 0x80;
        has_fds_zero_mask[24] = 1;
        has_fds_zero_mask.push(0x00);
        assert!(IpcMessage::decode(&has_fds_zero_mask).is_err());

        let mut has_fds_bad_bit = valid.clone();
        has_fds_bad_bit[7] |= 0x80;
        has_fds_bad_bit[24] = 1;
        has_fds_bad_bit.push(0x08);
        assert!(IpcMessage::decode(&has_fds_bad_bit).is_err());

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
    fn scm_rights_fd_passing_roundtrip_and_cloexec() {
        let (sup, app) = SupervisorSockEndpoint::pair().expect("create socketpair");

        let fb_pipe = make_pipe_with_bytes(b"FB0-RUST-KIPC2");
        let touch_pipe = make_pipe_with_bytes(b"TOUCH-RUST-KIPC2");
        let stylus_pipe = make_pipe_with_bytes(b"STYLUS-RUST-KIPC2");

        let hello = IpcMessage::hello_snapshot(
            11,
            SnapshotEpdc::Y8,
            SnapshotPortrait::Fixed,
            0,
            LaunchMode::Normal,
            false,
        )
        .with_fd_mask(FD_MASK_ALL)
        .unwrap();

        sup.send_with_fds(
            &hello,
            &[
                fb_pipe.as_raw_fd(),
                touch_pipe.as_raw_fd(),
                stylus_pipe.as_raw_fd(),
            ],
            Some(Duration::from_secs(2)),
        )
        .expect("send with 3 fds");

        // Drop sender copies immediately to prove receiver owns independent kernel refs.
        drop(fb_pipe);
        drop(touch_pipe);
        drop(stylus_pipe);

        let RecvFdsOutcome::Message { msg, fds } = app
            .recv_with_fds(Some(Duration::from_secs(2)))
            .expect("recv with fds")
        else {
            panic!("expected Message with FDs");
        };
        assert_eq!(msg, hello);
        assert_eq!(fds.len(), 3);
        for fd in &fds {
            let fl = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
            assert!(fl >= 0 && (fl & libc::FD_CLOEXEC) != 0);
        }

        let mut typed = ReceivedFds::from_slot_mask(msg.fd_mask(), fds).expect("map slots");
        assert_eq!(typed.len(), 3);
        assert_eq!(typed.fd_mask(), FD_MASK_ALL);
        assert_eq!(read_fd_to_string(typed.take_fb0().unwrap()), "FB0-RUST-KIPC2");
        assert_eq!(
            read_fd_to_string(typed.take_touch().unwrap()),
            "TOUCH-RUST-KIPC2"
        );
        assert_eq!(
            read_fd_to_string(typed.take_stylus().unwrap()),
            "STYLUS-RUST-KIPC2"
        );
        assert!(typed.is_empty());

        // Verify recv_timeout cleanly closes ignored FDs without error.
        let extra = make_pipe_with_bytes(b"DISCARD-ME");
        let wake = IpcMessage::wake_req(11, 1, None)
            .with_fd_mask(FD_MASK_FB0)
            .unwrap();
        sup.send_with_fds(&wake, &[extra.as_raw_fd()], Some(Duration::from_secs(1)))
            .unwrap();
        drop(extra);
        let outcome = app.recv_timeout(Some(Duration::from_secs(1))).unwrap();
        assert_eq!(outcome, RecvOutcome::Message(wake));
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
    fn managed_lifecycle_full_handshake_with_fds_sleep_wake_and_exit() {
        let (sup, app_ep) = SupervisorSockEndpoint::pair().expect("create socketpair");
        let mut lifecycle = ManagedSocketLifecycle::from_endpoint(app_ep);
        assert!(lifecycle.as_raw_fd() >= 0);

        let sup_thread = thread::spawn(move || {
            let fb_pipe = make_pipe_with_bytes(b"HELLO-FB0");
            let hello = IpcMessage::hello_snapshot(
                9,
                SnapshotEpdc::Y8,
                SnapshotPortrait::Direction(NativePortraitOrientation::Up),
                2,
                LaunchMode::Normal,
                true,
            )
            .with_fd_mask(FD_MASK_FB0)
            .unwrap();
            sup.send_with_fds(&hello, &[fb_pipe.as_raw_fd()], Some(Duration::from_secs(2)))
                .expect("send hello");
            drop(fb_pipe);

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

            let touch_pipe = make_pipe_with_bytes(b"WAKE-TOUCH");
            let wake = IpcMessage::wake_req(
                9,
                1,
                Some((SnapshotEpdc::Framebuffer, SnapshotPortrait::Calibrated, 0)),
            )
            .with_fd_mask(FD_MASK_TOUCH)
            .unwrap();
            sup.send_with_fds(
                &wake,
                &[touch_pipe.as_raw_fd()],
                Some(Duration::from_secs(2)),
            )
            .expect("send wake_req");
            drop(touch_pipe);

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

        let mut hs = lifecycle
            .wait_initial_handshake(Duration::from_secs(2))
            .expect("initial handshake");
        assert_eq!(hs.generation, 9);
        assert_eq!(hs.launch_mode, LaunchMode::Normal);
        assert_eq!(hs.epdc, SnapshotEpdc::Y8);
        assert_eq!(
            hs.portrait,
            SnapshotPortrait::Direction(NativePortraitOrientation::Up)
        );
        assert_eq!(hs.fb_rotate, 2);
        assert!(hs.wait_display_ready);
        assert_eq!(read_fd_to_string(hs.fds.take_fb0().unwrap()), "HELLO-FB0");
        assert!(hs.fds.is_empty());
        assert!(lifecycle.is_display_ready());
        assert_eq!(lifecycle.generation(), 9);

        lifecycle
            .send_lifecycle_ready(true)
            .expect("send lifecycle ready");

        let ev1 = lifecycle
            .poll_event(Some(Duration::from_secs(2)))
            .expect("poll sleep req");
        match ev1 {
            SocketLifecycleEvent::SleepRequest {
                cycle: 1,
                allow_cover: true,
            } => {}
            other => panic!("unexpected sleep event: {other:?}"),
        }
        lifecycle
            .ack_sleep(1, true, true)
            .expect("send sleep ack");

        let ev2 = lifecycle
            .poll_event(Some(Duration::from_secs(2)))
            .expect("poll wake req");
        match ev2 {
            SocketLifecycleEvent::WakeRequest {
                cycle: 1,
                epdc: SnapshotEpdc::Framebuffer,
                portrait: SnapshotPortrait::Calibrated,
                fb_rotate: 0,
                mut fds,
            } => {
                assert_eq!(read_fd_to_string(fds.take_touch().unwrap()), "WAKE-TOUCH");
                assert!(fds.is_empty());
            }
            other => panic!("unexpected wake event: {other:?}"),
        }
        lifecycle.ack_wake(1, true).expect("send wake ack");
        lifecycle
            .send_ordinary_exit()
            .expect("send ordinary exit");

        sup_thread.join().unwrap();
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

        assert!(matches!(ev, SocketLifecycleEvent::PeerClosed));
        assert!(
            elapsed < Duration::from_secs(1),
            "expected instant PeerClosed wake, took {elapsed:?}"
        );
    }
}
