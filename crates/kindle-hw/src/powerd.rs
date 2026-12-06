//! Shared Kindle `powerd` D-Bus/LIPC lifecycle events and pinned private
//! sleep-cover protocol records (`aidokuForKindle`, `weread`, `bilicomics`).

use std::ffi::CString;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Maximum single-line record size for launcher/app sleep-cover handshakes.
pub const MAX_RECORD_BYTES: usize = 512;

/// Canonical Kindle `com.lab126.powerd` lifecycle signals observed via D-Bus.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PowerdEvent {
    GoingToScreenSaver,
    ExitingScreenSaver,
    OutOfScreenSaver,
    ReadyToSuspend,
    Suspending,
    WakeupFromSuspend,
    Resumed,
    T1TimerReset,
    UserShutdown,
    UsbConfigured,
}

impl PowerdEvent {
    /// Parse a `com.lab126.powerd` D-Bus signal member name.
    pub fn from_signal_name(name: &str) -> Option<Self> {
        match name {
            "goingToScreenSaver" => Some(Self::GoingToScreenSaver),
            "exitingScreenSaver" => Some(Self::ExitingScreenSaver),
            "outOfScreenSaver" => Some(Self::OutOfScreenSaver),
            "readyToSuspend" => Some(Self::ReadyToSuspend),
            "suspending" => Some(Self::Suspending),
            "wakeupFromSuspend" => Some(Self::WakeupFromSuspend),
            "resuming" | "resumed" => Some(Self::Resumed),
            "t1TimerReset" => Some(Self::T1TimerReset),
            "userShutdown" => Some(Self::UserShutdown),
            "usbConfigured" => Some(Self::UsbConfigured),
            _ => None,
        }
    }

    pub const fn is_sleep_entry(self) -> bool {
        matches!(
            self,
            Self::GoingToScreenSaver | Self::ReadyToSuspend | Self::Suspending
        )
    }

    pub const fn is_wake_exit(self) -> bool {
        matches!(
            self,
            Self::ExitingScreenSaver
                | Self::OutOfScreenSaver
                | Self::WakeupFromSuspend
                | Self::Resumed
        )
    }
}

/// Strict single-line sleep-cover authorization request written by the native
/// launcher when `powerd` enters screensaver/suspend.
///
/// Format: `<generation> <pid> <32-hex-nonce> <epoch> <sequence> suspend\n`
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoverRequest {
    pub generation: u64,
    pub pid: u32,
    pub nonce: String,
    pub epoch: u64,
    pub sequence: u64,
}

impl CoverRequest {
    pub fn parse(raw: &str) -> Option<Self> {
        let record = single_record(raw)?;
        let fields: Vec<&str> = record.split(' ').collect();
        if fields.len() != 6
            || fields[5] != "suspend"
            || fields[2].len() != 32
            || !fields[2].bytes().all(|b| b.is_ascii_hexdigit())
            || [0, 1, 3, 4]
                .iter()
                .any(|&i| fields[i].is_empty() || !fields[i].bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        let req = Self {
            generation: fields[0].parse().ok().filter(|&v| v > 0)?,
            pid: fields[1].parse().ok().filter(|&v| v > 1)?,
            nonce: fields[2].to_owned(),
            epoch: fields[3].parse().ok().filter(|&v| v > 0)?,
            sequence: fields[4].parse().ok().filter(|&v| v > 0)?,
        };
        (req.line() == raw).then_some(req)
    }

    pub fn line(&self) -> String {
        format!(
            "{} {} {} {} {} suspend\n",
            self.generation, self.pid, self.nonce, self.epoch, self.sequence
        )
    }
}

/// Matching acknowledgment record written by the app after its sleep cover
/// frame completes (or declines).
///
/// Format: `<generation> <pid> <32-hex-nonce> <epoch> <sequence> <status>\n`
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoverReplyStatus {
    Presented,
    Declined,
    Failed,
}

impl CoverReplyStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Presented => "presented",
            Self::Declined => "declined",
            Self::Failed => "failed",
        }
    }

    pub fn parse(token: &str) -> Option<Self> {
        match token {
            "presented" => Some(Self::Presented),
            "declined" => Some(Self::Declined),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoverReply {
    pub generation: u64,
    pub pid: u32,
    pub nonce: String,
    pub epoch: u64,
    pub sequence: u64,
    pub status: CoverReplyStatus,
}

impl CoverReply {
    pub fn for_request(req: &CoverRequest, status: CoverReplyStatus) -> Self {
        Self {
            generation: req.generation,
            pid: req.pid,
            nonce: req.nonce.clone(),
            epoch: req.epoch,
            sequence: req.sequence,
            status,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let record = single_record(raw)?;
        let fields: Vec<&str> = record.split(' ').collect();
        if fields.len() != 6
            || fields[2].len() != 32
            || !fields[2].bytes().all(|b| b.is_ascii_hexdigit())
            || [0, 1, 3, 4]
                .iter()
                .any(|&i| fields[i].is_empty() || !fields[i].bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        let status = CoverReplyStatus::parse(fields[5])?;
        let reply = Self {
            generation: fields[0].parse().ok().filter(|&v| v > 0)?,
            pid: fields[1].parse().ok().filter(|&v| v > 1)?,
            nonce: fields[2].to_owned(),
            epoch: fields[3].parse().ok().filter(|&v| v > 0)?,
            sequence: fields[4].parse().ok().filter(|&v| v > 0)?,
            status,
        };
        (reply.line() == raw).then_some(reply)
    }

    pub fn line(&self) -> String {
        format!(
            "{} {} {} {} {} {}\n",
            self.generation,
            self.pid,
            self.nonce,
            self.epoch,
            self.sequence,
            self.status.as_str()
        )
    }
}

fn single_record(value: &str) -> Option<&str> {
    let record = value.strip_suffix('\n')?;
    (!record.is_empty() && !record.contains(['\n', '\r']) && value.len() <= MAX_RECORD_BYTES)
        .then_some(record)
}

/// Pinned private record directory (`0700`, `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`,
/// owned by current effective UID) for safe bounded IPC record reads/writes.
pub struct PrivateRecordDir {
    path: PathBuf,
    dir: File,
    identity: (u64, u64),
}

static TMP_RECORD_SEQ: AtomicU64 = AtomicU64::new(1);

impl PrivateRecordDir {
    pub fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "private record directory must be absolute",
            ));
        }
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        let meta = dir.metadata()?;
        verify_private(&meta, true)?;
        let identity = (meta.dev(), meta.ino());
        let handle = Self {
            path: path.to_path_buf(),
            dir,
            identity,
        };
        handle.ensure_current()?;
        Ok(handle)
    }

    pub fn ensure_current(&self) -> io::Result<()> {
        let meta = fs::symlink_metadata(&self.path)?;
        verify_private(&meta, true)?;
        if (meta.dev(), meta.ino()) != self.identity {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "private record directory was replaced",
            ));
        }
        Ok(())
    }

    /// Read a record relative to the pinned directory descriptor using
    /// `openat(..., O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK)` with an
    /// explicit byte ceiling so path replacement cannot redirect the open and
    /// an unexpected FIFO cannot block.
    pub fn read_bounded_fd_limit(&self, name: &str, max_bytes: usize) -> io::Result<Option<String>> {
        self.ensure_current()?;
        validate_leaf(name)?;
        let c_name = CString::new(name)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid record name"))?;
        // SAFETY: `self.dir` is a valid open directory fd and `c_name` is NUL-terminated.
        let fd = unsafe {
            libc::openat(
                self.dir.as_raw_fd(),
                c_name.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::NotFound {
                return Ok(None);
            }
            return Err(err);
        }
        // SAFETY: `fd` was just opened exclusively for this function.
        let file = unsafe { File::from_raw_fd(fd) };
        let meta = file.metadata()?;
        verify_private(&meta, false)?;
        let mut buf = Vec::with_capacity(max_bytes.saturating_add(1).min(64 * 1024));
        file.take(max_bytes.saturating_add(1) as u64)
            .read_to_end(&mut buf)?;
        if buf.len() > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "private record exceeds maximum size",
            ));
        }
        let text = String::from_utf8(buf)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 private record"))?;
        Ok(Some(text))
    }

    /// Read a record relative to the pinned directory descriptor capped at [`MAX_RECORD_BYTES`].
    pub fn read_bounded_fd(&self, name: &str) -> io::Result<Option<String>> {
        self.read_bounded_fd_limit(name, MAX_RECORD_BYTES)
    }

    pub fn read_bounded(&self, name: &str) -> io::Result<Option<String>> {
        self.read_bounded_fd(name)
    }

    pub fn write_atomic(&self, name: &str, content: &str) -> io::Result<()> {
        self.ensure_current()?;
        validate_leaf(name)?;
        if content.len() > MAX_RECORD_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "private record exceeds maximum size",
            ));
        }
        let tmp_name = format!(
            ".{name}.tmp.{}.{}",
            std::process::id(),
            TMP_RECORD_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let c_tmp = CString::new(tmp_name.as_str())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid tmp record name"))?;
        let c_dst = CString::new(name)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid record name"))?;
        let dir_fd = self.dir.as_raw_fd();
        // SAFETY: `dir_fd` is a valid directory fd and `c_tmp` is NUL-terminated.
        let fd = unsafe {
            libc::openat(
                dir_fd,
                c_tmp.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` was just created exclusively for this function.
        let mut file = unsafe { File::from_raw_fd(fd) };
        let write_res = file
            .write_all(content.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        if let Err(err) = write_res {
            // SAFETY: best-effort cleanup of temp file we created.
            unsafe {
                libc::unlinkat(dir_fd, c_tmp.as_ptr(), 0);
            }
            return Err(err);
        }
        // SAFETY: `dir_fd`, `c_tmp`, and `c_dst` are valid.
        if unsafe { libc::renameat(dir_fd, c_tmp.as_ptr(), dir_fd, c_dst.as_ptr()) } != 0 {
            let err = io::Error::last_os_error();
            unsafe {
                libc::unlinkat(dir_fd, c_tmp.as_ptr(), 0);
            }
            return Err(err);
        }
        let _ = self.dir.sync_all();
        Ok(())
    }

    /// Atomically publish a private record relative to the pinned directory fd,
    /// failing with `ErrorKind::AlreadyExists` if `name` already exists without
    /// replacing or modifying the existing record.
    pub fn write_atomic_no_replace(&self, name: &str, content: &str) -> io::Result<()> {
        self.ensure_current()?;
        validate_leaf(name)?;
        if content.len() > MAX_RECORD_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "private record exceeds maximum size",
            ));
        }
        let tmp_name = format!(
            ".{name}.nr.{}.{}",
            std::process::id(),
            TMP_RECORD_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let c_tmp = CString::new(tmp_name.as_str())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid tmp record name"))?;
        let c_dst = CString::new(name)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid record name"))?;
        let dir_fd = self.dir.as_raw_fd();
        // SAFETY: `dir_fd` is a valid directory fd and `c_tmp` is NUL-terminated.
        let fd = unsafe {
            libc::openat(
                dir_fd,
                c_tmp.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` was just created exclusively for this function.
        let mut file = unsafe { File::from_raw_fd(fd) };
        let write_res = file
            .write_all(content.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        let link_res = if write_res.is_ok() {
            // SAFETY: `linkat` atomically fails with EEXIST if `c_dst` exists.
            if unsafe { libc::linkat(dir_fd, c_tmp.as_ptr(), dir_fd, c_dst.as_ptr(), 0) } == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        } else {
            write_res
        };
        // SAFETY: always remove our temporary directory entry.
        unsafe {
            libc::unlinkat(dir_fd, c_tmp.as_ptr(), 0);
        }
        link_res?;
        let _ = self.dir.sync_all();
        Ok(())
    }
}

/// Validate a 32-character hexadecimal launcher session nonce/token.
pub fn is_valid_hex_nonce(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Read the parent PID (`ppid`) of `pid` from `<proc_root>/<pid>/stat`.
pub fn read_proc_parent_at(proc_root: &Path, pid: u32) -> Option<u32> {
    if pid == 0 {
        return None;
    }
    let bytes = std::fs::read(proc_root.join(pid.to_string()).join("stat")).ok()?;
    let summary = crate::system::parse_proc_stat_bytes(&bytes)?;
    u32::try_from(summary.ppid).ok()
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

fn validate_leaf(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.starts_with('.')
        || name.contains('/')
        || name.contains('\0')
        || name.len() > 64
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid private record filename",
        ));
    }
    Ok(())
}

fn verify_private(meta: &Metadata, expect_dir: bool) -> io::Result<()> {
    let type_ok = if expect_dir {
        meta.is_dir()
    } else {
        meta.is_file()
    };
    if !type_ok {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unexpected file type in private record path",
        ));
    }
    // SAFETY: `geteuid` has no preconditions.
    let euid = unsafe { libc::geteuid() };
    if meta.uid() != euid || (meta.mode() & 0o077) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "private record path is not strictly owned with 0700/0600 permissions",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn powerd_signal_classification() {
        assert!(PowerdEvent::from_signal_name("goingToScreenSaver").unwrap().is_sleep_entry());
        assert!(PowerdEvent::from_signal_name("readyToSuspend").unwrap().is_sleep_entry());
        assert!(PowerdEvent::from_signal_name("outOfScreenSaver").unwrap().is_wake_exit());
        assert!(PowerdEvent::from_signal_name("wakeupFromSuspend").unwrap().is_wake_exit());
        assert_eq!(PowerdEvent::from_signal_name("unrelated"), None);
    }

    #[test]
    fn cover_request_and_reply_roundtrip_and_strict_validation() {
        let req = CoverRequest {
            generation: 3,
            pid: 4201,
            nonce: "0123456789abcdef0123456789abcdef".into(),
            epoch: 12,
            sequence: 7,
        };
        let encoded = req.line();
        assert_eq!(CoverRequest::parse(&encoded), Some(req.clone()));
        assert_eq!(CoverRequest::parse("0 4201 0123456789abcdef0123456789abcdef 12 7 suspend\n"), None);
        assert_eq!(CoverRequest::parse("3 4201 short 12 7 suspend\n"), None);
        assert!(is_valid_hex_nonce("0123456789abcdef0123456789abcdef"));
        assert!(!is_valid_hex_nonce("short"));
        assert!(!is_valid_hex_nonce("0123456789abcdef0123456789abcdeg"));

        let proc_root = std::env::temp_dir().join(format!("kdk-ancestry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&proc_root);
        std::fs::create_dir_all(proc_root.join("300")).unwrap();
        std::fs::create_dir_all(proc_root.join("200")).unwrap();
        std::fs::write(proc_root.join("300/stat"), b"300 (app name) S 200 200 100 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 555\n").unwrap();
        std::fs::write(proc_root.join("200/stat"), b"200 (runner) S 100 100 100 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 444\n").unwrap();
        assert_eq!(read_proc_parent_at(&proc_root, 300), Some(200));
        assert!(verify_launcher_ancestry_at(&proc_root, 300, 200));
        assert!(verify_launcher_ancestry_at(&proc_root, 300, 100));
        assert!(!verify_launcher_ancestry_at(&proc_root, 300, 999));
        let _ = std::fs::remove_dir_all(&proc_root);

        let reply = CoverReply::for_request(&req, CoverReplyStatus::Presented);
        assert_eq!(CoverReply::parse(&reply.line()), Some(reply));
    }

    #[test]
    fn private_record_dir_reads_writes_and_rejects_world_readable_dir() {
        let base = std::env::temp_dir().join(format!("kindle-hw-powerd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(PrivateRecordDir::open(&base).is_err());

        fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
        let dir = PrivateRecordDir::open(&base).unwrap();
        assert_eq!(dir.read_bounded("request").unwrap(), None);
        let req = CoverRequest {
            generation: 1,
            pid: 99,
            nonce: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            epoch: 2,
            sequence: 3,
        };
        dir.write_atomic("request", &req.line()).unwrap();
        let got = dir.read_bounded("request").unwrap().unwrap();
        assert_eq!(CoverRequest::parse(&got), Some(req));

        // No-replace atomic publication succeeds once and refuses overwrites.
        dir.write_atomic_no_replace("once", "first\n").unwrap();
        let dup = dir.write_atomic_no_replace("once", "second\n");
        assert_eq!(dup.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(dir.read_bounded_fd("once").unwrap().as_deref(), Some("first\n"));

        // Non-blocking fd-relative read rejects a FIFO without hanging.
        let fifo = base.join("pipe");
        let c_fifo = CString::new(fifo.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
        assert_eq!(
            dir.read_bounded_fd("pipe").unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        let _ = fs::remove_dir_all(&base);
    }
}
