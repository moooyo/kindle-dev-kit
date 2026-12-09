//! Ext3 hot-cache mirror for SQLite databases durably stored on Kindle's
//! `/mnt/us` FUSE/FAT32 userstore (`std` + `libc` only).
//!
//! On Kindle devices, running SQLite directly on `/mnt/us` requires
//! `PRAGMA journal_mode = DELETE; PRAGMA synchronous = FULL;` because FUSE/FAT32
//! does not safely support WAL shared-memory (`-shm`) locks, making every write
//! transaction stall on synchronous FUSE round-trips.
//!
//! [`HotExt3SqliteMirror`] stages `/mnt/us/<app>/data/<db>.sqlite3` onto
//! `/var/local/<app>-app-cache/<db>.sqlite3` (ext3) at startup so the app can
//! run with `WAL + NORMAL`, and atomically flushes durable snapshots back to
//! `/mnt/us` on sleep, clean exit, or USB handoff.

use std::ffi::{CString, OsString};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::sqlite_pragma::{SqliteOpenPolicy, is_kindle_fuse_path};
use crate::storage_io::{
    CommitDurabilityError, commit_staged_file_durable, ensure_private_dir,
    is_fat_or_fuse_filesystem_path, is_fat_permission_error, open_regular_nofollow,
};

/// Default free-space headroom required on the ext3 hot cache volume (`16 MiB`)
/// in addition to `2x` the database size.
pub const DEFAULT_HOT_SQLITE_MIN_FREE_BYTES: u64 = 16 * 1024 * 1024;

static HOT_SQLITE_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Configuration for [`HotExt3SqliteMirror`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotSqliteConfig {
    /// Canonical durable SQLite path (typically `/mnt/us/<app>/data/<name>.sqlite3`).
    pub durable_path: PathBuf,
    /// Ext3 hot-cache directory (typically `/var/local/<app>-app-cache`).
    pub hot_dir: PathBuf,
    /// Minimum free-space headroom required on `hot_dir` beyond `2x` DB size.
    pub min_free_bytes: u64,
    /// When `true`, gracefully fall back to running directly on `durable_path`
    /// if `hot_dir` is unavailable, on FAT/FUSE, or low on free space.
    pub allow_fallback: bool,
}

impl HotSqliteConfig {
    /// Build a standard Kindle configuration mapping `durable_path` onto
    /// `/var/local/<app_id>-app-cache`.
    pub fn for_app(app_id: &str, durable_path: impl Into<PathBuf>) -> Self {
        Self::new(durable_path, format!("/var/local/{app_id}-app-cache"))
    }

    /// Build a configuration with explicit durable path and ext3 hot directory.
    pub fn new(durable_path: impl Into<PathBuf>, hot_dir: impl Into<PathBuf>) -> Self {
        Self {
            durable_path: durable_path.into(),
            hot_dir: hot_dir.into(),
            min_free_bytes: DEFAULT_HOT_SQLITE_MIN_FREE_BYTES,
            allow_fallback: true,
        }
    }

    pub const fn with_min_free_bytes(mut self, min_free_bytes: u64) -> Self {
        self.min_free_bytes = min_free_bytes;
        self
    }

    pub const fn with_allow_fallback(mut self, allow_fallback: bool) -> Self {
        self.allow_fallback = allow_fallback;
        self
    }
}

/// Summary returned by [`HotExt3SqliteMirror::flush_snapshot`] and related
/// flush methods.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlushReport {
    /// `true` if a snapshot was atomically published to `dest_path`.
    pub flushed: bool,
    /// Number of database bytes written to the atomic snapshot.
    pub bytes_written: u64,
    /// Trailing `-wal` sidecar bytes still present beside the hot DB after
    /// checkpointing (should be `0` after `PRAGMA wal_checkpoint(TRUNCATE)`).
    pub wal_bytes_remaining: u64,
    /// Durable destination path on `/mnt/us`.
    pub dest_path: PathBuf,
}

/// Error returned by [`HotExt3SqliteMirror::flush_snapshot_with_checkpoint`].
#[derive(Debug)]
pub enum HotSqliteFlushError<E> {
    /// Caller's SQLite checkpoint callback failed before flushing.
    Checkpoint(E),
    /// Filesystem copy or atomic publish to durable storage failed.
    Io(io::Error),
}

impl<E: fmt::Display> fmt::Display for HotSqliteFlushError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Checkpoint(err) => write!(f, "SQLite WAL checkpoint failed: {err}"),
            Self::Io(err) => write!(f, "atomic durable SQLite snapshot flush failed: {err}"),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for HotSqliteFlushError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Checkpoint(err) => Some(err),
            Self::Io(err) => Some(err),
        }
    }
}

impl<E> From<io::Error> for HotSqliteFlushError<E> {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Manages staging a durable `/mnt/us` SQLite database onto ext3 (`/var/local`)
/// for fast `WAL + NORMAL` runtime access and atomically flushing snapshots back
/// on sleep, exit, or USB handoff.
#[derive(Clone, Debug)]
pub struct HotExt3SqliteMirror {
    durable_path: PathBuf,
    hot_dir: PathBuf,
    hot_path: PathBuf,
    staged: bool,
}

impl HotExt3SqliteMirror {
    /// Stage `config.durable_path` into `config.hot_dir` when eligible.
    ///
    /// Any stale `-wal` / `-shm` sidecar files in `hot_dir` are removed before
    /// copying from `durable_path` so crash debris or prior runs never override
    /// a newer `/mnt/us` database (e.g. after USB transfer).
    pub fn stage(config: HotSqliteConfig) -> io::Result<Self> {
        let file_name = config
            .durable_path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty() && *n != "." && *n != "..")
            .ok_or_else(|| {
                io::Error::new(
                    ErrorKind::InvalidInput,
                    "durable SQLite path must have a valid file name",
                )
            })?
            .to_owned();

        // Inspect durable_path before staging; refuse symlinks unconditionally.
        let durable_size = match fs::symlink_metadata(&config.durable_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(io::Error::new(
                        ErrorKind::PermissionDenied,
                        "durable SQLite path is a symlink or non-regular file",
                    ));
                }
                Some(meta.len())
            }
            Err(err) if err.kind() == ErrorKind::NotFound => None,
            Err(err) => return Err(err),
        };

        let hot_path = config.hot_dir.join(&file_name);

        let fallback = || Self {
            durable_path: config.durable_path.clone(),
            hot_dir: config.hot_dir.clone(),
            hot_path: hot_path.clone(),
            staged: false,
        };

        if hot_path == config.durable_path
            || is_kindle_fuse_path(&config.hot_dir)
            || is_fat_or_fuse_filesystem_path(&config.hot_dir)
        {
            if config.allow_fallback {
                return Ok(fallback());
            }
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "hot SQLite cache directory must reside on a POSIX ext3/tmpfs filesystem",
            ));
        }

        if let Err(err) = ensure_private_dir(&config.hot_dir) {
            if config.allow_fallback {
                return Ok(fallback());
            }
            return Err(err);
        }

        // Re-check filesystem type after creation in case `hot_dir` did not exist earlier.
        if is_fat_or_fuse_filesystem_path(&config.hot_dir) {
            if config.allow_fallback {
                return Ok(fallback());
            }
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "hot SQLite cache directory resolved onto FAT/FUSE",
            ));
        }

        let required_bytes = durable_size
            .unwrap_or(0)
            .saturating_mul(2)
            .saturating_add(config.min_free_bytes);
        if required_bytes > 0 {
            match filesystem_available_bytes(&config.hot_dir) {
                Ok(avail) if avail < required_bytes => {
                    if config.allow_fallback {
                        return Ok(fallback());
                    }
                    return Err(io::Error::new(
                        ErrorKind::StorageFull,
                        format!(
                            "insufficient ext3 free space for hot SQLite mirror: {avail} < {required_bytes}"
                        ),
                    ));
                }
                Err(err) => {
                    if config.allow_fallback {
                        return Ok(fallback());
                    }
                    return Err(err);
                }
                Ok(_) => {}
            }
        }

        // Always clear stale WAL/SHM sidecars in `hot_dir` before publishing the staged copy.
        remove_if_exists(&sidecar_path(&hot_path, "-wal"))?;
        remove_if_exists(&sidecar_path(&hot_path, "-shm"))?;

        if durable_size.is_some() {
            if let Err(err) = copy_file_atomic(&config.durable_path, &hot_path, false) {
                if config.allow_fallback {
                    return Ok(fallback());
                }
                return Err(err);
            }
        } else {
            // Fresh DB: ensure no leftover stale DB file in `hot_dir` shadows a new database.
            remove_if_exists(&hot_path)?;
        }

        Ok(Self {
            durable_path: config.durable_path,
            hot_dir: config.hot_dir,
            hot_path,
            staged: true,
        })
    }

    /// Path that the SQLite connection should open at runtime (`hot_path` when
    /// staged on ext3, or `durable_path` when running in direct fallback mode).
    pub fn active_path(&self) -> &Path {
        if self.staged {
            &self.hot_path
        } else {
            &self.durable_path
        }
    }

    /// Canonical durable database path (e.g. `/mnt/us/<app>/data/*.sqlite3`).
    pub fn durable_path(&self) -> &Path {
        &self.durable_path
    }

    /// Ext3 hot-cache database path (e.g. `/var/local/<app>-app-cache/*.sqlite3`).
    pub fn hot_path(&self) -> &Path {
        &self.hot_path
    }

    /// Ext3 hot-cache directory.
    pub fn hot_dir(&self) -> &Path {
        &self.hot_dir
    }

    /// Returns `true` if the database is actively staged on ext3.
    pub const fn is_staged(&self) -> bool {
        self.staged
    }

    /// Recommended [`SqliteOpenPolicy`] for [`Self::active_path`]:
    /// `WAL + NORMAL` when staged on ext3, or `SqliteOpenPolicy::for_path(durable_path)`
    /// (`DELETE + FULL` on `/mnt/us`) when falling back directly to durable storage.
    pub fn open_policy(&self) -> SqliteOpenPolicy {
        if self.staged {
            SqliteOpenPolicy::for_filesystem(false)
        } else {
            SqliteOpenPolicy::for_path(&self.durable_path)
        }
    }

    /// Run `checkpoint` (typically `PRAGMA wal_checkpoint(TRUNCATE);`) against
    /// [`Self::active_path`] and then atomically flush the hot database snapshot
    /// back to [`Self::durable_path`].
    pub fn flush_snapshot_with_checkpoint<F, E>(
        &self,
        checkpoint: F,
    ) -> Result<FlushReport, HotSqliteFlushError<E>>
    where
        F: FnOnce(&Path) -> Result<(), E>,
    {
        checkpoint(self.active_path()).map_err(HotSqliteFlushError::Checkpoint)?;
        self.flush_snapshot().map_err(HotSqliteFlushError::Io)
    }

    /// Atomically flush the current hot ext3 database file back to
    /// [`Self::durable_path`] via a unique sibling temp file, `sync_all`,
    /// atomic `rename(2)`, and parent directory sync.
    ///
    /// Callers using SQLite `WAL` mode should run `PRAGMA wal_checkpoint(TRUNCATE)`
    /// (or use [`Self::flush_snapshot_with_checkpoint`] / [`Self::flush_from_staged_file`])
    /// before invoking this method so all WAL frames are merged into `hot_path`.
    pub fn flush_snapshot(&self) -> io::Result<FlushReport> {
        if !self.staged {
            return Ok(FlushReport {
                flushed: false,
                bytes_written: 0,
                wal_bytes_remaining: 0,
                dest_path: self.durable_path.clone(),
            });
        }
        match fs::symlink_metadata(&self.hot_path) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    "hot SQLite path is a symlink or non-regular file",
                ));
            }
            Ok(_) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return Ok(FlushReport {
                    flushed: false,
                    bytes_written: 0,
                    wal_bytes_remaining: 0,
                    dest_path: self.durable_path.clone(),
                });
            }
            Err(err) => return Err(err),
        }

        let wal_bytes_remaining = fs::symlink_metadata(sidecar_path(&self.hot_path, "-wal"))
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .unwrap_or(0);

        let bytes_written = copy_file_atomic(&self.hot_path, &self.durable_path, true)?;
        Ok(FlushReport {
            flushed: true,
            bytes_written,
            wal_bytes_remaining,
            dest_path: self.durable_path.clone(),
        })
    }

    /// Atomically publish an externally produced standalone SQLite snapshot
    /// file (for example created via `VACUUM INTO '<snapshot_path>'`) onto
    /// [`Self::durable_path`].
    pub fn flush_from_staged_file(&self, snapshot_path: &Path) -> io::Result<FlushReport> {
        let bytes_written = copy_file_atomic(snapshot_path, &self.durable_path, true)?;
        Ok(FlushReport {
            flushed: true,
            bytes_written,
            wal_bytes_remaining: 0,
            dest_path: self.durable_path.clone(),
        })
    }

    /// Remove the hot ext3 copy and its `-wal` / `-shm` sidecar files (e.g.
    /// after a clean final flush on app exit or USB export).
    pub fn cleanup_hot_files(&self) -> io::Result<()> {
        if !self.staged {
            return Ok(());
        }
        remove_if_exists(&self.hot_path)?;
        remove_if_exists(&sidecar_path(&self.hot_path, "-wal"))?;
        remove_if_exists(&sidecar_path(&self.hot_path, "-shm"))?;
        Ok(())
    }
}

fn sidecar_path(base: &Path, suffix: &str) -> PathBuf {
    let mut os = OsString::from(base.as_os_str());
    os.push(suffix);
    PathBuf::from(os)
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn filesystem_available_bytes(dir: &Path) -> io::Result<u64> {
    let c_path = CString::new(dir.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(ErrorKind::InvalidInput, "path contains NUL byte"))?;
    let mut st = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `c_path` is NUL-terminated and `st` points to valid stack storage.
    if unsafe { libc::statvfs(c_path.as_ptr(), st.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `statvfs` succeeded.
    let st = unsafe { st.assume_init() };
    let block_size = if st.f_frsize > 0 {
        st.f_frsize as u64
    } else {
        st.f_bsize as u64
    };
    Ok((st.f_bavail as u64).saturating_mul(block_size))
}

fn copy_file_atomic(src: &Path, dest: &Path, durable: bool) -> io::Result<u64> {
    let parent = dest.parent().ok_or_else(|| {
        io::Error::new(ErrorKind::InvalidInput, "destination path has no parent")
    })?;
    let file_name = dest
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| {
            io::Error::new(
                ErrorKind::InvalidInput,
                "destination path has invalid file name",
            )
        })?;
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent)?;
    }

    let mut reader = open_regular_nofollow(src)?;
    let seq = HOT_SQLITE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.hot.{}.{seq}", std::process::id()));

    let mut writer = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&tmp_path)?;

    let copied = match io::copy(&mut reader, &mut writer) {
        Ok(n) => n,
        Err(err) => {
            drop(writer);
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    };

    if durable {
        match commit_staged_file_durable(writer, &tmp_path, dest) {
            Ok(()) => {}
            Err(CommitDurabilityError::PublishedDirSyncFailed(err))
                if (is_fat_permission_error(&err) || err.raw_os_error() == Some(libc::EINVAL))
                    && (is_fat_or_fuse_filesystem_path(parent) || is_kindle_fuse_path(dest)) =>
            {
                // Some FUSE/FAT mounts reject fsync(dirfd) after rename; file was
                // already fsynced and atomically renamed into place.
            }
            Err(err) => {
                if !err.was_published() {
                    let _ = fs::remove_file(&tmp_path);
                }
                return Err(io::Error::new(err.io_error().kind(), err.to_string()));
            }
        }
    } else {
        if let Err(err) = writer.flush().and_then(|()| writer.sync_data()) {
            drop(writer);
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        drop(writer);
        if let Err(err) = fs::rename(&tmp_path, dest) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    }

    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite_pragma::{JournalMode, SynchronousMode};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let seq = HOT_SQLITE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "kindle-storage-hot-{label}-{}-{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn stages_existing_db_runs_wal_on_ext3_and_flushes_atomic_snapshot() {
        let tmp = TempDir::new("lifecycle");
        let durable_dir = tmp.0.join("mnt_us");
        let hot_dir = tmp.0.join("var_local_cache");
        fs::create_dir_all(&durable_dir).unwrap();

        let durable_db = durable_dir.join("reader.sqlite3");
        let initial = b"SQLite format 3\0initial-v1-pages";
        fs::write(&durable_db, initial).unwrap();

        // Plant stale WAL/SHM sidecars in hot_dir before staging to verify cleanup.
        fs::create_dir_all(&hot_dir).unwrap();
        let stale_wal = hot_dir.join("reader.sqlite3-wal");
        let stale_shm = hot_dir.join("reader.sqlite3-shm");
        fs::write(&stale_wal, b"stale-wal-bytes").unwrap();
        fs::write(&stale_shm, b"stale-shm-bytes").unwrap();

        let mirror = HotExt3SqliteMirror::stage(
            HotSqliteConfig::new(&durable_db, &hot_dir).with_min_free_bytes(0),
        )
        .unwrap();

        assert!(mirror.is_staged());
        assert_eq!(mirror.active_path(), hot_dir.join("reader.sqlite3"));
        assert!(!stale_wal.exists());
        assert!(!stale_shm.exists());
        assert_eq!(fs::read(mirror.active_path()).unwrap(), initial);

        let policy = mirror.open_policy();
        assert_eq!(policy.journal_mode, JournalMode::Wal);
        assert_eq!(policy.synchronous, SynchronousMode::Normal);

        // Simulate runtime writes on ext3: durable copy remains untouched until flush.
        let updated = b"SQLite format 3\0updated-v2-after-reading-session";
        fs::write(mirror.active_path(), updated).unwrap();
        fs::write(&stale_wal, b"uncheckpointed").unwrap();
        assert_eq!(fs::read(&durable_db).unwrap(), initial);

        // Flush with checkpoint callback that truncates the WAL before atomic copy.
        let report = mirror
            .flush_snapshot_with_checkpoint(|active| -> Result<(), &'static str> {
                assert_eq!(active, hot_dir.join("reader.sqlite3"));
                fs::write(sidecar_path(active, "-wal"), b"").map_err(|_| "truncate failed")?;
                Ok(())
            })
            .unwrap();

        assert!(report.flushed);
        assert_eq!(report.bytes_written, updated.len() as u64);
        assert_eq!(report.wal_bytes_remaining, 0);
        assert_eq!(report.dest_path, durable_db);
        assert_eq!(fs::read(&durable_db).unwrap(), updated);

        // Clean up hot ext3 files after final flush.
        fs::write(&stale_shm, b"shm").unwrap();
        mirror.cleanup_hot_files().unwrap();
        assert!(!mirror.hot_path().exists());
        assert!(!stale_wal.exists());
        assert!(!stale_shm.exists());
        // Durable copy stays intact.
        assert_eq!(fs::read(&durable_db).unwrap(), updated);
    }

    #[test]
    fn stages_fresh_database_clears_stale_hot_copy_and_publishes_on_flush() {
        let tmp = TempDir::new("fresh");
        let durable_dir = tmp.0.join("mnt_us");
        let hot_dir = tmp.0.join("var_local_cache");
        fs::create_dir_all(&durable_dir).unwrap();
        fs::create_dir_all(&hot_dir).unwrap();

        let durable_db = durable_dir.join("new.sqlite3");
        let stale_hot = hot_dir.join("new.sqlite3");
        fs::write(&stale_hot, b"old-orphaned-db").unwrap();

        let mirror = HotExt3SqliteMirror::stage(
            HotSqliteConfig::new(&durable_db, &hot_dir).with_min_free_bytes(0),
        )
        .unwrap();
        assert!(mirror.is_staged());
        assert!(!stale_hot.exists());

        // Flushing before the app creates the DB is a clean no-op.
        let empty_report = mirror.flush_snapshot().unwrap();
        assert!(!empty_report.flushed);
        assert!(!durable_db.exists());

        // App initializes DB on ext3 and flushes on sleep/exit.
        fs::write(mirror.active_path(), b"SQLite format 3\0fresh").unwrap();
        let report = mirror.flush_snapshot().unwrap();
        assert!(report.flushed);
        assert_eq!(fs::read(&durable_db).unwrap(), b"SQLite format 3\0fresh");
    }

    #[test]
    fn flush_from_staged_file_and_checkpoint_failure_preserve_durable_db() {
        let tmp = TempDir::new("vacuum");
        let durable_db = tmp.0.join("durable.sqlite3");
        let hot_dir = tmp.0.join("hot");
        fs::write(&durable_db, b"SQLite format 3\0v1").unwrap();

        let mirror = HotExt3SqliteMirror::stage(
            HotSqliteConfig::new(&durable_db, &hot_dir).with_min_free_bytes(0),
        )
        .unwrap();
        fs::write(mirror.active_path(), b"SQLite format 3\0dirty-v2").unwrap();

        // Failing checkpoint aborts before touching durable_db.
        let err = mirror
            .flush_snapshot_with_checkpoint(|_| Err("busy lock"))
            .unwrap_err();
        assert!(matches!(err, HotSqliteFlushError::Checkpoint("busy lock")));
        assert_eq!(fs::read(&durable_db).unwrap(), b"SQLite format 3\0v1");

        // External VACUUM INTO snapshot replaces durable_db atomically.
        let vacuum_snap = hot_dir.join("vacuum-snapshot.sqlite3");
        fs::write(&vacuum_snap, b"SQLite format 3\0compact-v3").unwrap();
        let report = mirror.flush_from_staged_file(&vacuum_snap).unwrap();
        assert!(report.flushed);
        assert_eq!(fs::read(&durable_db).unwrap(), b"SQLite format 3\0compact-v3");
    }

    #[test]
    fn low_free_space_falls_back_or_errors_and_symlinks_are_rejected() {
        let tmp = TempDir::new("fallback");
        let durable_db = tmp.0.join("state.sqlite3");
        let hot_dir = tmp.0.join("hot");
        fs::write(&durable_db, b"SQLite format 3\0data").unwrap();

        // Impossible min_free_bytes triggers fallback when allow_fallback = true.
        let fallback_mirror = HotExt3SqliteMirror::stage(
            HotSqliteConfig::new(&durable_db, &hot_dir)
                .with_min_free_bytes(u64::MAX / 2)
                .with_allow_fallback(true),
        )
        .unwrap();
        assert!(!fallback_mirror.is_staged());
        assert_eq!(fallback_mirror.active_path(), durable_db);
        assert!(!fallback_mirror.flush_snapshot().unwrap().flushed);

        // Same config with allow_fallback = false returns StorageFull.
        let err = HotExt3SqliteMirror::stage(
            HotSqliteConfig::new(&durable_db, &hot_dir)
                .with_min_free_bytes(u64::MAX / 2)
                .with_allow_fallback(false),
        )
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::StorageFull);

        // Symlink durable path is rejected unconditionally.
        let sym_db = tmp.0.join("link.sqlite3");
        std::os::unix::fs::symlink(&durable_db, &sym_db).unwrap();
        let sym_err = HotExt3SqliteMirror::stage(
            HotSqliteConfig::new(&sym_db, &hot_dir).with_min_free_bytes(0),
        )
        .unwrap_err();
        assert_eq!(sym_err.kind(), ErrorKind::PermissionDenied);

        // `for_app` helper targets `/var/local/<app>-app-cache`.
        let app_cfg = HotSqliteConfig::for_app("weread", "/mnt/us/weread/data/books.sqlite3");
        assert_eq!(app_cfg.hot_dir, PathBuf::from("/var/local/weread-app-cache"));
    }
}
