//! Durable staged-file commit, FAT/exFAT error classification, bounded stream
//! reads, and byte-capped rolling log rotation (`std` + `libc` only).

use std::ffi::CString;
use std::fmt;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Maximum single-line record size for pinned supervisor lock-directory metadata.
pub const MAX_RECORD_BYTES: usize = 512;

static ATOMIC_WRITE_SEQ: AtomicU64 = AtomicU64::new(1);
static TMP_RECORD_SEQ: AtomicU64 = AtomicU64::new(1);

/// Failure modes for [`commit_staged_file_durable`], explicitly distinguishing
/// unpublished failures from a rename that succeeded before parent-dir `fsync`.
#[derive(Debug)]
pub enum CommitDurabilityError {
    /// Syncing the staged file failed before publication; destination untouched.
    StagedSync(io::Error),
    /// Atomic `rename` failed; destination untouched.
    Rename(io::Error),
    /// `rename` succeeded (file is published), but syncing the parent directory
    /// failed so crash durability is uncertain.
    PublishedDirSyncFailed(io::Error),
}

impl CommitDurabilityError {
    pub const fn was_published(&self) -> bool {
        matches!(self, Self::PublishedDirSyncFailed(_))
    }

    pub fn io_error(&self) -> &io::Error {
        match self {
            Self::StagedSync(e) | Self::Rename(e) | Self::PublishedDirSyncFailed(e) => e,
        }
    }
}

impl fmt::Display for CommitDurabilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StagedSync(e) => write!(f, "failed to sync staged file before publish: {e}"),
            Self::Rename(e) => write!(f, "failed to rename staged file into destination: {e}"),
            Self::PublishedDirSyncFailed(e) => {
                write!(f, "file published but parent directory sync failed: {e}")
            }
        }
    }
}

impl std::error::Error for CommitDurabilityError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.io_error())
    }
}

/// Sync an already-written staged file, atomically rename it onto `dest_path`,
/// and `fsync` the destination's parent directory.
pub fn commit_staged_file_durable(
    staged_file: File,
    staged_path: &Path,
    dest_path: &Path,
) -> Result<(), CommitDurabilityError> {
    staged_file
        .sync_all()
        .map_err(CommitDurabilityError::StagedSync)?;
    drop(staged_file);
    fs::rename(staged_path, dest_path).map_err(CommitDurabilityError::Rename)?;
    if let Some(parent) = dest_path.parent() {
        let dir = File::open(parent).map_err(CommitDurabilityError::PublishedDirSyncFailed)?;
        dir.sync_all()
            .map_err(CommitDurabilityError::PublishedDirSyncFailed)?;
    }
    Ok(())
}

/// Linux `statfs.f_type` magic for FAT/VFAT (`MSDOS_SUPER_MAGIC`).
pub const MSDOS_SUPER_MAGIC: u64 = 0x4d44;
/// Linux `statfs.f_type` magic for exFAT (`EXFAT_SUPER_MAGIC`).
pub const EXFAT_SUPER_MAGIC: u64 = 0x2011_bab0;
/// Linux `statfs.f_type` magic for FUSE mounts such as Kindle's `/mnt/us`
/// (`fuse.fsp`, `FUSE_SUPER_MAGIC`).
pub const FUSE_SUPER_MAGIC: u64 = 0x6573_5546;

/// Return `true` if `magic` identifies a FAT/VFAT, exFAT, or FUSE filesystem.
pub const fn is_fat_or_fuse_magic(magic: u64) -> bool {
    matches!(
        magic,
        MSDOS_SUPER_MAGIC | EXFAT_SUPER_MAGIC | FUSE_SUPER_MAGIC
    )
}

/// Return `true` if `err` is an expected permission/chmod/link rejection on
/// Kindle's FAT32/exFAT `/mnt/us` volume (`EPERM`, `EOPNOTSUPP`, `ENOSYS`).
pub fn is_fat_permission_error(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(libc::EPERM | libc::EOPNOTSUPP | libc::ENOSYS)
    )
}

#[cfg(target_os = "linux")]
fn statfs_magic_fd(fd: RawFd) -> Option<u64> {
    let mut st = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `st` points to valid stack storage.
    if unsafe { libc::fstatfs(fd, st.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: `fstatfs` succeeded.
    Some(unsafe { st.assume_init().f_type } as u64)
}

#[cfg(target_os = "linux")]
fn statfs_magic_path(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `c_path` is NUL-terminated and `st` is valid stack storage.
    if unsafe { libc::statfs(c_path.as_ptr(), st.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: `statfs` succeeded.
    Some(unsafe { st.assume_init().f_type } as u64)
}

/// Return `true` if the open file descriptor resides on a Linux FAT/VFAT
/// (`MSDOS_SUPER_MAGIC = 0x4d44`) or exFAT (`EXFAT_SUPER_MAGIC = 0x2011_bab0`)
/// filesystem. Always returns `false` on non-Linux hosts.
pub fn is_fat_filesystem_fd(fd: RawFd) -> bool {
    #[cfg(target_os = "linux")]
    {
        statfs_magic_fd(fd)
            .is_some_and(|magic| matches!(magic, MSDOS_SUPER_MAGIC | EXFAT_SUPER_MAGIC))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = fd;
        false
    }
}

/// Return `true` if `path` resides on a Linux FAT/VFAT or exFAT filesystem.
pub fn is_fat_filesystem_path(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        statfs_magic_path(path)
            .is_some_and(|magic| matches!(magic, MSDOS_SUPER_MAGIC | EXFAT_SUPER_MAGIC))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        false
    }
}

/// Return `true` if the open file descriptor resides on a Linux FAT/VFAT,
/// exFAT, or FUSE (`FUSE_SUPER_MAGIC = 0x65735546`) filesystem.
pub fn is_fat_or_fuse_filesystem_fd(fd: RawFd) -> bool {
    #[cfg(target_os = "linux")]
    {
        statfs_magic_fd(fd).is_some_and(is_fat_or_fuse_magic)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = fd;
        false
    }
}

/// Return `true` if `path` resides on a Linux FAT/VFAT, exFAT, or FUSE
/// (`FUSE_SUPER_MAGIC = 0x65735546`, e.g. Kindle `/mnt/us` `fuse.fsp`)
/// filesystem.
pub fn is_fat_or_fuse_filesystem_path(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        statfs_magic_path(path).is_some_and(is_fat_or_fuse_magic)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        false
    }
}

/// Ensure `path` exists as a real non-symlink directory with `0o700` permissions
/// (tolerating FAT/exFAT/FUSE permission errors on Kindle `/mnt/us`).
pub fn ensure_private_dir(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "private directory path is a symlink or non-directory",
                ));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(path)?;
        }
        Err(err) => return Err(err),
    }
    if let Err(err) = fs::set_permissions(path, fs::Permissions::from_mode(0o700)) {
        if !is_fat_permission_error(&err) && !is_fat_or_fuse_filesystem_path(path) {
            return Err(err);
        }
    }
    Ok(())
}

/// Open an existing regular non-symlink file using `O_NOFOLLOW | O_CLOEXEC`.
pub fn open_regular_nofollow(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "path is not a regular file",
        ));
    }
    Ok(file)
}

/// Atomically write `bytes` to `path` via a unique sibling temp file
/// (`O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC`, `mode` with FAT tolerance)
/// followed by atomic `rename`. When `durable` is `true`, calls `fsync` on both
/// the staged file and destination parent directory via [`commit_staged_file_durable`].
pub fn write_file_atomic(path: &Path, bytes: &[u8], mode: u32, durable: bool) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "atomic write path has no parent")
    })?;
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "atomic write path has invalid file name")
        })?;
    let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&tmp_path)?;

    if let Err(err) = file.write_all(bytes) {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if durable {
        match commit_staged_file_durable(file, &tmp_path, path) {
            Ok(()) => {}
            Err(err) => {
                if !err.was_published() {
                    let _ = fs::remove_file(&tmp_path);
                }
                return Err(io::Error::new(err.io_error().kind(), err.to_string()));
            }
        }
    } else {
        drop(file);
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    }

    if let Err(err) = fs::set_permissions(path, fs::Permissions::from_mode(mode)) {
        if !is_fat_permission_error(&err) && !is_fat_or_fuse_filesystem_path(path) {
            return Err(err);
        }
    }
    Ok(())
}

/// Read up to `max_bytes` from `reader`, failing with `ErrorKind::InvalidData`
/// if more than `max_bytes` are available.
pub fn read_bounded_stream<R: Read>(mut reader: R, max_bytes: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let limit = (max_bytes as u64).saturating_add(1);
    reader.by_ref().take(limit).read_to_end(&mut out)?;
    if out.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("stream exceeded maximum allowed size of {max_bytes} bytes"),
        ));
    }
    Ok(out)
}

/// Read at most the trailing `max_bytes` of a regular non-symlink file,
/// advancing to the first valid UTF-8 character boundary if truncated.
pub fn read_utf8_tail(path: &Path, max_bytes: usize) -> io::Result<String> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "tail target is not a regular file",
        ));
    }
    let len = meta.len();
    let cap = max_bytes as u64;
    let truncated = len > cap;
    if truncated {
        file.seek(SeekFrom::Start(len - cap))?;
    }
    let mut bytes = Vec::with_capacity((len.min(cap)) as usize);
    file.take(cap).read_to_end(&mut bytes)?;
    let mut start = 0usize;
    if truncated {
        // Advance past any leading UTF-8 continuation bytes (10xxxxxx).
        while start < bytes.len() && (bytes[start] & 0b1100_0000) == 0b1000_0000 {
            start += 1;
        }
    }
    Ok(String::from_utf8_lossy(&bytes[start..]).into_owned())
}

/// Configuration for [`RollingRecordLog`].
#[derive(Clone, Debug)]
pub struct RollingLogConfig {
    /// Active log file path.
    pub active_path: PathBuf,
    /// Ordered backup paths from newest to oldest (e.g. `[prev]` or `[prev1, prev2]`).
    pub backup_paths: Vec<PathBuf>,
    /// Maximum byte size of the active log before rotating.
    pub max_bytes: u64,
}

/// Synchronous byte-capped record log with explicit backup-chain rotation.
pub struct RollingRecordLog {
    config: RollingLogConfig,
}

impl RollingRecordLog {
    pub fn new(config: RollingLogConfig) -> Self {
        Self { config }
    }

    /// Append a single record to the active log, rotating through
    /// `backup_paths` first if appending `record` would exceed `max_bytes`.
    pub fn append_record(&self, record: &[u8]) -> io::Result<()> {
        if record.len() as u64 > self.config.max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "log record exceeds rolling log max_bytes",
            ));
        }
        if let Some(parent) = self.config.active_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let current_len = match fs::symlink_metadata(&self.config.active_path) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "active log path is not a regular file",
                ));
            }
            Ok(meta) => meta.len(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
            Err(e) => return Err(e),
        };
        if current_len > 0 && current_len.saturating_add(record.len() as u64) > self.config.max_bytes
        {
            self.rotate()?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&self.config.active_path)?;
        file.write_all(record)?;
        file.flush()
    }

    /// Rotate `active_path` through `backup_paths` (dropping the oldest backup).
    pub fn rotate(&self) -> io::Result<()> {
        if self.config.backup_paths.is_empty() {
            let _ = fs::remove_file(&self.config.active_path);
            return Ok(());
        }
        for i in (1..self.config.backup_paths.len()).rev() {
            let src = &self.config.backup_paths[i - 1];
            let dst = &self.config.backup_paths[i];
            if fs::symlink_metadata(src).is_ok() {
                fs::rename(src, dst)?;
            }
        }
        if fs::symlink_metadata(&self.config.active_path).is_ok() {
            fs::rename(&self.config.active_path, &self.config.backup_paths[0])?;
        }
        Ok(())
    }
}

/// Pinned private record directory (`0700`, `O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC`,
/// owned by current effective UID) for safe bounded metadata reads/writes.
pub struct PrivateRecordDir {
    path: PathBuf,
    dir: File,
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

    #[test]
    fn durable_commit_and_bounded_stream_work() {
        let base = std::env::temp_dir().join(format!("kindle-hw-storage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let staged_path = base.join("item.tmp");
        let dest_path = base.join("item.bin");
        let mut f = File::create(&staged_path).unwrap();
        f.write_all(b"payload").unwrap();
        commit_staged_file_durable(f, &staged_path, &dest_path).unwrap();
        assert_eq!(fs::read(&dest_path).unwrap(), b"payload");
        assert!(!staged_path.exists());

        assert_eq!(read_bounded_stream(&b"abc"[..], 3).unwrap(), b"abc");
        assert_eq!(
            read_bounded_stream(&b"abcd"[..], 3).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(is_fat_permission_error(&io::Error::from_raw_os_error(libc::EPERM)));
        assert!(is_fat_permission_error(&io::Error::from_raw_os_error(libc::EOPNOTSUPP)));
        assert!(!is_fat_permission_error(&io::Error::from_raw_os_error(libc::ENOENT)));
        assert!(is_fat_or_fuse_magic(MSDOS_SUPER_MAGIC));
        assert!(is_fat_or_fuse_magic(EXFAT_SUPER_MAGIC));
        assert!(is_fat_or_fuse_magic(FUSE_SUPER_MAGIC));
        assert_eq!(FUSE_SUPER_MAGIC, 0x6573_5546);
        assert!(!is_fat_or_fuse_magic(0xef53)); // EXT2/3/4_SUPER_MAGIC
        assert!(!is_fat_or_fuse_magic(0x0102_1994)); // TMPFS_MAGIC

        let priv_dir = base.join("priv");
        ensure_private_dir(&priv_dir).unwrap();
        let atomic_path = priv_dir.join("state.json");
        write_file_atomic(&atomic_path, br#"{"ok":true}"#, 0o600, true).unwrap();
        let mut opened = open_regular_nofollow(&atomic_path).unwrap();
        let mut text = String::new();
        opened.read_to_string(&mut text).unwrap();
        assert_eq!(text, r#"{"ok":true}"#);

        let sym = priv_dir.join("link.json");
        std::os::unix::fs::symlink(&atomic_path, &sym).unwrap();
        assert!(open_regular_nofollow(&sym).is_err());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rolling_log_rotates_backups_and_utf8_tail_stays_valid() {
        let base = std::env::temp_dir().join(format!("kindle-hw-roll-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let active = base.join("app.log");
        let prev1 = base.join("app.log.1");
        let prev2 = base.join("app.log.2");
        let log = RollingRecordLog::new(RollingLogConfig {
            active_path: active.clone(),
            backup_paths: vec![prev1.clone(), prev2.clone()],
            max_bytes: 16,
        });
        log.append_record(b"aaaaaaaaaa").unwrap(); // 10B
        log.append_record(b"bbbbbbbbbb").unwrap(); // rotates -> prev1=a, active=b
        log.append_record(b"cccccccccc").unwrap(); // rotates -> prev2=a, prev1=b, active=c

        assert_eq!(fs::read(&active).unwrap(), b"cccccccccc");
        assert_eq!(fs::read(&prev1).unwrap(), b"bbbbbbbbbb");
        assert_eq!(fs::read(&prev2).unwrap(), b"aaaaaaaaaa");

        // Multi-byte UTF-8 tail truncation advances cleanly to a valid boundary.
        let utf8_path = base.join("cjk.log");
        fs::write(&utf8_path, "甲乙丙丁戊").unwrap(); // 15 bytes (3 bytes each)
        let tail = read_utf8_tail(&utf8_path, 7).unwrap(); // lands mid-char inside '丙'
        assert_eq!(tail, "丁戊");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn private_record_dir_reads_writes_and_rejects_world_readable_dir() {
        let base = std::env::temp_dir().join(format!("kindle-storage-priv-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(PrivateRecordDir::open(&base).is_err());

        fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
        let dir = PrivateRecordDir::open(&base).unwrap();
        assert_eq!(dir.read_bounded("nonce").unwrap(), None);
        let payload = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n";
        dir.write_atomic("nonce", payload).unwrap();
        let got = dir.read_bounded("nonce").unwrap().unwrap();
        assert_eq!(got, payload);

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
