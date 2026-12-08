//! Socket-era Kindle supervisor protocol domain types and lifecycle client
//! matching `c/launcher/kindle_supervisor_runner.{h,c}` over `KIPC` v2.
//!
//! All state transitions (`HELLO_SNAPSHOT`, `DISPLAY_READY`, `LIFECYCLE_READY`,
//! `SLEEP_REQ`/`SLEEP_ACK`, `WAKE_REQ`/`WAKE_ACK`, `ORDINARY_EXIT`) travel
//! exclusively over the `KINDLE_SUP_IPC_FD` Unix socketpair (`SCM_RIGHTS` for
//! pre-opened device descriptors). The pinned `0700` lock directory (`KINDLE_SUP_DIR`)
//! holds only single-instance locking and PID/birth ancestry metadata.

use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

use kindle_epdc::orientation::{NativeOutputMode, NativePortraitOrientation};
use kindle_storage::storage_io::PrivateRecordDir;
use crate::supervisor_sock::{
    InitialHandshake, IpcMessage, ManagedSocketLifecycle, SocketLifecycleEvent,
    SupervisorSockEndpoint,
};

/// Validate a 32-character hexadecimal launcher session nonce/token.
pub fn is_valid_hex_nonce(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_proc_stat_ppid(bytes: &[u8]) -> Option<u32> {
    let lparen = bytes.iter().position(|&b| b == b'(')?;
    let rparen = bytes.iter().rposition(|&b| b == b')')?;
    if lparen == 0 || rparen <= lparen {
        return None;
    }
    let _pid = std::str::from_utf8(&bytes[..lparen])
        .ok()?
        .trim()
        .parse::<i32>()
        .ok()?;
    let rest = std::str::from_utf8(bytes.get(rparen + 1..)?).ok()?;
    let mut fields = rest.split_ascii_whitespace();
    let state_field = fields.next()?;
    if state_field.len() != 1 {
        return None;
    }
    let ppid = fields.next()?.parse::<i32>().ok()?;
    let _pgrp = fields.next()?.parse::<i32>().ok()?;
    let _session = fields.next()?.parse::<i32>().ok()?;
    let _start_ticks = fields.nth(15)?.parse::<u64>().ok()?;
    u32::try_from(ppid).ok()
}

/// Read the parent PID (`ppid`) of `pid` from `<proc_root>/<pid>/stat`.
pub fn read_proc_parent_at(proc_root: &Path, pid: u32) -> Option<u32> {
    if pid == 0 {
        return None;
    }
    let bytes = std::fs::read(proc_root.join(pid.to_string()).join("stat")).ok()?;
    parse_proc_stat_ppid(&bytes)
}

/// Read the parent PID (`ppid`) of `pid` from `/proc/<pid>/stat`.
pub fn read_proc_parent(pid: u32) -> Option<u32> {
    read_proc_parent_at(Path::new("/proc"), pid)
}

/// Verify that `app_pid` is owned by `expected_launcher_pid` either directly
/// (`ppid == expected_launcher_pid`) or via one intermediate runner hop
/// (`app_pid -> runner_pid -> expected_launcher_pid`), matching Kindle's
/// `launcher -> runner -> app` supervision contract.
pub fn verify_launcher_ancestry_at(
    proc_root: &Path,
    app_pid: u32,
    expected_launcher_pid: u32,
) -> bool {
    if app_pid == 0 || expected_launcher_pid == 0 {
        return false;
    }
    let Some(parent) = read_proc_parent_at(proc_root, app_pid) else {
        return false;
    };
    if parent == expected_launcher_pid {
        return true;
    }
    read_proc_parent_at(proc_root, parent) == Some(expected_launcher_pid)
}

/// Verify 1- or 2-hop launcher ancestry against `/proc`.
pub fn verify_launcher_ancestry(app_pid: u32, expected_launcher_pid: u32) -> bool {
    verify_launcher_ancestry_at(Path::new("/proc"), app_pid, expected_launcher_pid)
}

/* Canonical environment variables exported by `kindle_supervisor_run`. */
pub const ENV_SUP_DIR: &str = "KINDLE_SUP_DIR";
pub const ENV_SUP_GEN: &str = "KINDLE_SUP_GEN";
pub const ENV_SUP_NONCE: &str = "KINDLE_SUP_NONCE";
pub const ENV_SUP_MODE: &str = "KINDLE_SUP_MODE";
pub const ENV_SUP_WAIT_DISPLAY: &str = "KINDLE_SUP_WAIT_DISPLAY";

/* Lock-directory metadata records inside `KINDLE_SUP_DIR` (single-instance
 * locking and PID/birth ancestry only; zero state-handshake files). */
pub const REC_PID: &str = "pid";
pub const REC_BIRTH: &str = "birth";
pub const REC_NONCE: &str = "nonce";
pub const REC_GENERATION: &str = "generation";
pub const REC_APP_PID: &str = "app-pid";
pub const REC_APP_BIRTH: &str = "app-birth";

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

/// Display geometry and EPDC mode snapshot delivered inside `KIPC` v2
/// `HELLO_SNAPSHOT` and `WAKE_REQ` frames.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeSnapshot {
    pub epdc: SnapshotEpdc,
    pub portrait: SnapshotPortrait,
    pub fb_rotate: u8,
}

impl NativeSnapshot {
    pub const fn new(epdc: SnapshotEpdc, portrait: SnapshotPortrait, fb_rotate: u8) -> Self {
        Self {
            epdc,
            portrait,
            fb_rotate: fb_rotate & 0x3,
        }
    }

    /// Extract the display snapshot from a `KIPC` v2 message if `FLAG_HAS_SNAPSHOT` is set.
    pub const fn from_ipc_message(msg: &IpcMessage) -> Option<Self> {
        if !msg.has_snapshot() {
            return None;
        }
        let Some(portrait) = msg.portrait() else {
            return None;
        };
        Some(Self {
            epdc: msg.epdc(),
            portrait,
            fb_rotate: msg.fb_rotate(),
        })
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

/// Read-only ancestry verification handle for the supervisor's pinned `0700`
/// lock directory (`pid`, `nonce`, `generation`).
#[derive(Debug)]
pub struct SupervisorLockIdentity {
    dir_path: PathBuf,
    generation: u64,
    nonce: String,
    supervisor_pid: u32,
}

impl SupervisorLockIdentity {
    /// Verify lock-directory identity from environment variables
    /// (`KINDLE_SUP_DIR`, `KINDLE_SUP_GEN`, `KINDLE_SUP_NONCE`).
    /// Returns `Ok(None)` when `KINDLE_SUP_DIR` is unset.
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
        let generation = parse_pos_u64(&gen_str).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid KINDLE_SUP_GEN")
        })?;
        Self::verify(Path::new(&dir_str), generation, &nonce, true).map(Some)
    }

    /// Open and verify a supervisor lock directory explicitly.
    pub fn verify(
        dir_path: &Path,
        generation: u64,
        nonce: &str,
        check_ancestry: bool,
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
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "missing supervisor pid")
            })?;
        let supervisor_pid = pid_text
            .parse::<u32>()
            .ok()
            .filter(|&p| p > 1)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid supervisor pid")
            })?;

        if check_ancestry && Path::new("/proc").is_dir() && !verify_launcher_ancestry(std::process::id(), supervisor_pid) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "process is not a descendant of the recorded supervisor pid",
            ));
        }

        Ok(Self {
            dir_path: dir_path.to_path_buf(),
            generation,
            nonce: nonce.to_owned(),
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

    pub const fn supervisor_pid(&self) -> u32 {
        self.supervisor_pid
    }
}

/// High-level `KIPC` v2 supervisor lifecycle client over [`SupervisorSockEndpoint`].
#[derive(Debug)]
pub struct SupervisorLifecycleClient {
    inner: ManagedSocketLifecycle,
}

impl SupervisorLifecycleClient {
    /// Attach to the inherited `KINDLE_SUP_IPC_FD` socketpair.
    /// Returns `Ok(None)` when running standalone outside the supervisor.
    pub fn from_env() -> io::Result<Option<Self>> {
        Ok(ManagedSocketLifecycle::from_env()?.map(|inner| Self { inner }))
    }

    /// Wrap an explicit [`SupervisorSockEndpoint`].
    pub fn from_endpoint(endpoint: SupervisorSockEndpoint) -> Self {
        Self {
            inner: ManagedSocketLifecycle::from_endpoint(endpoint),
        }
    }

    pub fn as_raw_fd(&self) -> RawFd {
        self.inner.as_raw_fd()
    }

    pub fn generation(&self) -> u64 {
        self.inner.generation()
    }

    pub fn is_display_ready(&self) -> bool {
        self.inner.is_display_ready()
    }

    pub fn endpoint(&self) -> &SupervisorSockEndpoint {
        self.inner.endpoint()
    }

    pub fn wait_initial_handshake(&mut self, timeout: Duration) -> io::Result<InitialHandshake> {
        self.inner.wait_initial_handshake(timeout)
    }

    pub fn send_lifecycle_ready(&self, framebuffer8_cap: bool) -> io::Result<()> {
        self.inner.send_lifecycle_ready(framebuffer8_cap)
    }

    pub fn poll_event(&mut self, timeout: Option<Duration>) -> io::Result<SocketLifecycleEvent> {
        self.inner.poll_event(timeout)
    }

    pub fn ack_sleep(&self, cycle: u64, cover_presented: bool, ok: bool) -> io::Result<()> {
        self.inner.ack_sleep(cycle, cover_presented, ok)
    }

    pub fn ack_wake(&self, cycle: u64, ok: bool) -> io::Result<()> {
        self.inner.ack_wake(cycle, ok)
    }

    pub fn send_ordinary_exit(&self) -> io::Result<()> {
        self.inner.send_ordinary_exit()
    }
}

impl AsRawFd for SupervisorLifecycleClient {
    fn as_raw_fd(&self) -> RawFd {
        self.inner.as_raw_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    const NONCE: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn domain_enum_roundtrips() {
        for mode in [LaunchMode::Normal, LaunchMode::Resume, LaunchMode::NativeReturn] {
            assert_eq!(LaunchMode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(LaunchMode::parse(""), Some(LaunchMode::Normal));
        assert_eq!(LaunchMode::parse("bogus"), None);

        for epdc in [
            SnapshotEpdc::None,
            SnapshotEpdc::Y8,
            SnapshotEpdc::Y8Inv,
            SnapshotEpdc::Framebuffer,
        ] {
            assert_eq!(SnapshotEpdc::parse(epdc.as_str()), Some(epdc));
        }
        assert_eq!(SnapshotEpdc::Y8.to_output_mode(), Some(NativeOutputMode::Y8));
        assert_eq!(
            SnapshotEpdc::Y8Inv.to_output_mode(),
            Some(NativeOutputMode::Y8Inv)
        );
        assert_eq!(SnapshotEpdc::Framebuffer.to_output_mode(), None);

        for portrait in [
            SnapshotPortrait::None,
            SnapshotPortrait::Fixed,
            SnapshotPortrait::Calibrated,
            SnapshotPortrait::Direction(NativePortraitOrientation::Up),
            SnapshotPortrait::Direction(NativePortraitOrientation::Down),
        ] {
            assert_eq!(SnapshotPortrait::parse(portrait.as_str()), Some(portrait));
        }
    }

    #[test]
    fn native_snapshot_extracts_from_ipc_message() {
        let hello = IpcMessage::hello_snapshot(
            5,
            SnapshotEpdc::Y8Inv,
            SnapshotPortrait::Direction(NativePortraitOrientation::Down),
            3,
            LaunchMode::Resume,
            false,
        );
        assert_eq!(
            NativeSnapshot::from_ipc_message(&hello),
            Some(NativeSnapshot::new(
                SnapshotEpdc::Y8Inv,
                SnapshotPortrait::Direction(NativePortraitOrientation::Down),
                3,
            ))
        );
        let ready = IpcMessage::display_ready(5);
        assert_eq!(NativeSnapshot::from_ipc_message(&ready), None);
    }

    #[test]
    fn nonce_validation_and_launcher_ancestry_verification() {
        assert!(is_valid_hex_nonce("0123456789abcdef0123456789abcdef"));
        assert!(!is_valid_hex_nonce("short"));
        assert!(!is_valid_hex_nonce("0123456789abcdef0123456789abcdeg"));

        let proc_root = std::env::temp_dir().join(format!("kdk-ancestry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&proc_root);
        std::fs::create_dir_all(proc_root.join("300")).unwrap();
        std::fs::create_dir_all(proc_root.join("200")).unwrap();
        std::fs::write(
            proc_root.join("300/stat"),
            b"300 (app name) S 200 200 100 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 555\n",
        )
        .unwrap();
        std::fs::write(
            proc_root.join("200/stat"),
            b"200 (runner) S 100 100 100 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 444\n",
        )
        .unwrap();
        assert_eq!(read_proc_parent_at(&proc_root, 300), Some(200));
        assert!(verify_launcher_ancestry_at(&proc_root, 300, 200));
        assert!(verify_launcher_ancestry_at(&proc_root, 300, 100));
        assert!(!verify_launcher_ancestry_at(&proc_root, 300, 999));
        let _ = std::fs::remove_dir_all(&proc_root);
    }

    #[test]
    fn lock_identity_verifies_pid_and_nonce_only() {
        let dir = std::env::temp_dir().join(format!(
            "kindle-sup-id-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(dir.join(REC_PID), format!("{}\n", std::process::id())).unwrap();
        fs::write(dir.join(REC_NONCE), format!("{NONCE}\n")).unwrap();
        fs::set_permissions(dir.join(REC_PID), fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(dir.join(REC_NONCE), fs::Permissions::from_mode(0o600)).unwrap();

        let id = SupervisorLockIdentity::verify(&dir, 1, NONCE, false).expect("verify lock id");
        assert_eq!(id.generation(), 1);
        assert_eq!(id.nonce(), NONCE);
        assert_eq!(id.supervisor_pid(), std::process::id());
        assert_eq!(id.dir_path(), dir.as_path());

        assert!(SupervisorLockIdentity::verify(&dir, 1, "ffffffffffffffffffffffffffffffff", false).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lifecycle_client_roundtrip_over_socketpair() {
        let (sup, app) = SupervisorSockEndpoint::pair().unwrap();
        let mut client = SupervisorLifecycleClient::from_endpoint(app);
        sup.send(&IpcMessage::hello_snapshot(
            12,
            SnapshotEpdc::Y8,
            SnapshotPortrait::Fixed,
            1,
            LaunchMode::Normal,
            false,
        ))
        .unwrap();

        let hs = client
            .wait_initial_handshake(Duration::from_secs(1))
            .unwrap();
        assert_eq!(hs.generation, 12);
        assert_eq!(hs.epdc, SnapshotEpdc::Y8);
        assert_eq!(hs.portrait, SnapshotPortrait::Fixed);
        assert_eq!(hs.fb_rotate, 1);
        assert!(hs.fds.is_empty());
        assert!(client.is_display_ready());

        client.send_lifecycle_ready(true).unwrap();
        client.send_ordinary_exit().unwrap();
    }
}
