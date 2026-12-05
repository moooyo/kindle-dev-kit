//! Shared Kindle `powerd` D-Bus/LIPC lifecycle events and pinned private
//! sleep-cover protocol records (`aidokuForKindle`, `weread`, `bilicomics`).

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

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
    _dir: File,
    identity: (u64, u64),
}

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
            _dir: dir,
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

    pub fn read_bounded(&self, name: &str) -> io::Result<Option<String>> {
        self.ensure_current()?;
        validate_leaf(name)?;
        let target = self.path.join(name);
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&target)
        {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let meta = file.metadata()?;
        verify_private(&meta, false)?;
        let mut buf = Vec::with_capacity(MAX_RECORD_BYTES + 1);
        file.take((MAX_RECORD_BYTES + 1) as u64)
            .read_to_end(&mut buf)?;
        if buf.len() > MAX_RECORD_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "private record exceeds maximum size",
            ));
        }
        let text = String::from_utf8(buf)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 private record"))?;
        Ok(Some(text))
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
        let tmp = self.path.join(format!(".{name}.tmp.{}", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&tmp)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, self.path.join(name))?;
        Ok(())
    }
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
        let _ = fs::remove_dir_all(&base);
    }
}
