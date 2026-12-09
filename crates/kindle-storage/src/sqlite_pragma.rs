//! Kindle-safe SQLite filesystem detection and pragma configuration helpers
//! (zero external dependencies; works with any SQLite binding such as `rusqlite`).
//!
//! On Kindle devices, `/mnt/us` is mounted through `fuse.fsp` / FAT32 where
//! SQLite WAL shared-memory (`-shm`) files are unreliable or unsupported,
//! whereas `/var/local` (ext3) supports `WAL` safely. This module detects the
//! backing filesystem via `storage_io::is_fat_or_fuse_filesystem_path`
//! (matching `MSDOS_SUPER_MAGIC`, `EXFAT_SUPER_MAGIC`, and `FUSE_SUPER_MAGIC`)
//! and generates the appropriate `PRAGMA` statements and `user_version`
//! migration runner.

use std::fmt;
use std::path::Path;

use crate::storage_io::{is_fat_or_fuse_filesystem_path, is_fat_or_fuse_magic};

pub const DEFAULT_BUSY_TIMEOUT_MS: u32 = 5_000;
pub const DEFAULT_CACHE_SIZE_KIB: i32 = -4_096; // 4 MiB page cache cap

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JournalMode {
    Delete,
    Wal,
}

impl JournalMode {
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::Delete => "DELETE",
            Self::Wal => "WAL",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SynchronousMode {
    Normal,
    Full,
}

impl SynchronousMode {
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Full => "FULL",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SqliteOpenPolicy {
    pub journal_mode: JournalMode,
    pub synchronous: SynchronousMode,
    pub busy_timeout_ms: u32,
    pub foreign_keys: bool,
    pub cache_size_kib: i32,
    pub temp_store_memory: bool,
    pub mmap_size: Option<i64>,
    pub recursive_triggers: bool,
}

impl SqliteOpenPolicy {
    /// Choose Kindle-safe pragmas for `db_path`: `DELETE` + `FULL` on FAT/FUSE
    /// (`/mnt/us`, `FUSE_SUPER_MAGIC = 0x65735546`), and `WAL` + `NORMAL` on
    /// POSIX ext3/tmpfs filesystems.
    pub fn for_path(db_path: &Path) -> Self {
        let probe = db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(db_path);
        let on_fat_or_fuse = is_fat_or_fuse_filesystem_path(probe) || is_kindle_fuse_path(db_path);
        Self::for_filesystem(on_fat_or_fuse)
    }

    /// Choose Kindle-safe pragmas directly from a Linux `statfs.f_type` magic
    /// value (`MSDOS_SUPER_MAGIC`, `EXFAT_SUPER_MAGIC`, or `FUSE_SUPER_MAGIC`
    /// select `DELETE` + `FULL`; POSIX filesystems select `WAL` + `NORMAL`).
    pub const fn for_statfs_magic(magic: u64) -> Self {
        Self::for_filesystem(is_fat_or_fuse_magic(magic))
    }

    pub const fn for_filesystem(is_fat_or_fuse: bool) -> Self {
        if is_fat_or_fuse {
            Self {
                journal_mode: JournalMode::Delete,
                synchronous: SynchronousMode::Full,
                busy_timeout_ms: DEFAULT_BUSY_TIMEOUT_MS,
                foreign_keys: true,
                cache_size_kib: DEFAULT_CACHE_SIZE_KIB,
                temp_store_memory: true,
                mmap_size: None,
                recursive_triggers: false,
            }
        } else {
            Self {
                journal_mode: JournalMode::Wal,
                synchronous: SynchronousMode::Normal,
                busy_timeout_ms: DEFAULT_BUSY_TIMEOUT_MS,
                foreign_keys: true,
                cache_size_kib: DEFAULT_CACHE_SIZE_KIB,
                temp_store_memory: true,
                mmap_size: None,
                recursive_triggers: false,
            }
        }
    }

    pub const fn with_journal_mode(mut self, journal_mode: JournalMode) -> Self {
        self.journal_mode = journal_mode;
        self
    }

    pub const fn with_synchronous(mut self, synchronous: SynchronousMode) -> Self {
        self.synchronous = synchronous;
        self
    }

    pub const fn with_mmap_size(mut self, mmap_size: i64) -> Self {
        self.mmap_size = Some(mmap_size);
        self
    }

    pub const fn with_recursive_triggers(mut self, recursive_triggers: bool) -> Self {
        self.recursive_triggers = recursive_triggers;
        self
    }

    pub const fn with_busy_timeout_ms(mut self, busy_timeout_ms: u32) -> Self {
        self.busy_timeout_ms = busy_timeout_ms;
        self
    }

    pub const fn with_cache_size_kib(mut self, cache_size_kib: i32) -> Self {
        self.cache_size_kib = cache_size_kib;
        self
    }

    pub const fn with_temp_store_memory(mut self, temp_store_memory: bool) -> Self {
        self.temp_store_memory = temp_store_memory;
        self
    }

    /// Render the initialization `PRAGMA` batch SQL string for `execute_batch`.
    pub fn pragma_batch_sql(&self) -> String {
        self.pragma_batch_sql_for_current_journal_mode(None)
    }

    /// Render the initialization `PRAGMA` batch SQL string, omitting
    /// `PRAGMA journal_mode = ...;` when `current_journal_mode` already matches
    /// `self.journal_mode` (case-insensitively) to avoid unnecessary write locks
    /// during cold startup.
    pub fn pragma_batch_sql_for_current_journal_mode(
        &self,
        current_journal_mode: Option<&str>,
    ) -> String {
        let mut sql = String::with_capacity(256);
        sql.push_str(&format!("PRAGMA busy_timeout = {};\n", self.busy_timeout_ms));
        sql.push_str(&format!(
            "PRAGMA foreign_keys = {};\n",
            if self.foreign_keys { "ON" } else { "OFF" }
        ));
        let journal_matches = current_journal_mode
            .is_some_and(|mode| mode.trim().eq_ignore_ascii_case(self.journal_mode.as_sql()));
        if !journal_matches {
            sql.push_str(&format!(
                "PRAGMA journal_mode = {};\n",
                self.journal_mode.as_sql()
            ));
        }
        sql.push_str(&format!(
            "PRAGMA synchronous = {};\n",
            self.synchronous.as_sql()
        ));
        sql.push_str(&format!("PRAGMA cache_size = {};\n", self.cache_size_kib));
        sql.push_str(&format!(
            "PRAGMA temp_store = {};\n",
            if self.temp_store_memory {
                "MEMORY"
            } else {
                "DEFAULT"
            }
        ));
        if self.recursive_triggers {
            sql.push_str("PRAGMA recursive_triggers = ON;\n");
        }
        if let Some(mmap_size) = self.mmap_size {
            sql.push_str(&format!("PRAGMA mmap_size = {mmap_size};\n"));
        }
        sql
    }
}

/// Returns `true` for paths rooted under Kindle's `/mnt/us` FUSE userstore.
pub fn is_kindle_fuse_path(path: &Path) -> bool {
    path.starts_with("/mnt/us") || path.starts_with("/mnt/base-us")
}

/// Apply ordered `(target_version, migration_fn)` steps starting from
/// `current_version`, returning the resulting schema version.
pub fn run_user_version_migrations<E>(
    current_version: u32,
    migrations: &[(u32, fn() -> Result<(), E>)],
) -> Result<u32, E> {
    let mut version = current_version;
    for &(target, step) in migrations {
        if target > version {
            step()?;
            version = target;
        }
    }
    Ok(version)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MigrationError<E> {
    FutureVersion { current: u32, max_supported: u32 },
    StepFailed { target: u32, error: E },
}

impl<E: fmt::Display> fmt::Display for MigrationError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FutureVersion {
                current,
                max_supported,
            } => write!(
                f,
                "database schema version {current} is newer than supported version {max_supported}"
            ),
            Self::StepFailed { target, error } => {
                write!(f, "schema migration to version {target} failed: {error}")
            }
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for MigrationError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::FutureVersion { .. } => None,
            Self::StepFailed { error, .. } => Some(error),
        }
    }
}

/// Apply ordered `(target_version, migration_fn)` steps against a caller-owned
/// context (e.g. a SQLite `Connection` or `Transaction`), rejecting databases
/// whose `current_version` exceeds `max_supported` and invoking `set_version`
/// after each applied step.
pub fn run_user_version_migrations_with<C, E, S>(
    ctx: &mut C,
    current_version: u32,
    max_supported: u32,
    steps: &[(u32, fn(&mut C) -> Result<(), E>)],
    mut set_version: S,
) -> Result<u32, MigrationError<E>>
where
    S: FnMut(&mut C, u32) -> Result<(), E>,
{
    if current_version > max_supported {
        return Err(MigrationError::FutureVersion {
            current: current_version,
            max_supported,
        });
    }
    let mut version = current_version;
    for &(target, step) in steps {
        if target > version && target <= max_supported {
            step(ctx).map_err(|error| MigrationError::StepFailed { target, error })?;
            set_version(ctx, target)
                .map_err(|error| MigrationError::StepFailed { target, error })?;
            version = target;
        }
    }
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_delete_journal_on_kindle_userstore_and_wal_on_ext3() {
        let fuse_policy = SqliteOpenPolicy::for_path(Path::new("/mnt/us/app/data/state.sqlite3"));
        assert_eq!(fuse_policy.journal_mode, JournalMode::Delete);
        assert_eq!(fuse_policy.synchronous, SynchronousMode::Full);
        assert_eq!(fuse_policy.mmap_size, None);
        assert!(!fuse_policy.recursive_triggers);
        let sql = fuse_policy.pragma_batch_sql();
        assert!(sql.contains("PRAGMA journal_mode = DELETE;"));
        assert!(sql.contains("PRAGMA foreign_keys = ON;"));
        assert!(!sql.contains("PRAGMA mmap_size"));
        assert!(!sql.contains("PRAGMA recursive_triggers"));

        let ext3_policy = SqliteOpenPolicy::for_filesystem(false);
        assert_eq!(ext3_policy.journal_mode, JournalMode::Wal);
        assert_eq!(ext3_policy.synchronous, SynchronousMode::Normal);
        assert!(
            ext3_policy
                .pragma_batch_sql()
                .contains("PRAGMA journal_mode = WAL;")
        );

        let fuse_magic_policy =
            SqliteOpenPolicy::for_statfs_magic(crate::storage_io::FUSE_SUPER_MAGIC);
        assert_eq!(fuse_magic_policy.journal_mode, JournalMode::Delete);
        assert_eq!(fuse_magic_policy.synchronous, SynchronousMode::Full);

        let ext3_magic_policy = SqliteOpenPolicy::for_statfs_magic(0xef53);
        assert_eq!(ext3_magic_policy.journal_mode, JournalMode::Wal);
        assert_eq!(ext3_magic_policy.synchronous, SynchronousMode::Normal);
    }

    #[test]
    fn builder_methods_and_current_journal_mode_skip_redundant_write_lock() {
        let policy = SqliteOpenPolicy::for_filesystem(true)
            .with_journal_mode(JournalMode::Delete)
            .with_synchronous(SynchronousMode::Full)
            .with_mmap_size(0)
            .with_recursive_triggers(true)
            .with_busy_timeout_ms(8_000)
            .with_cache_size_kib(-8_192)
            .with_temp_store_memory(false);

        let full_sql = policy.pragma_batch_sql();
        assert!(full_sql.contains("PRAGMA busy_timeout = 8000;"));
        assert!(full_sql.contains("PRAGMA journal_mode = DELETE;"));
        assert!(full_sql.contains("PRAGMA synchronous = FULL;"));
        assert!(full_sql.contains("PRAGMA cache_size = -8192;"));
        assert!(full_sql.contains("PRAGMA temp_store = DEFAULT;"));
        assert!(full_sql.contains("PRAGMA recursive_triggers = ON;"));
        assert!(full_sql.contains("PRAGMA mmap_size = 0;"));

        // Matching journal_mode (case-insensitive) skips PRAGMA journal_mode.
        let skipped = policy.pragma_batch_sql_for_current_journal_mode(Some("delete"));
        assert!(!skipped.contains("PRAGMA journal_mode"));
        assert!(skipped.contains("PRAGMA mmap_size = 0;"));
        assert!(skipped.contains("PRAGMA recursive_triggers = ON;"));

        // Mismatched journal_mode emits PRAGMA journal_mode.
        let mismatched = policy.pragma_batch_sql_for_current_journal_mode(Some("wal"));
        assert!(mismatched.contains("PRAGMA journal_mode = DELETE;"));
    }

    #[test]
    fn user_version_migrations_run_strictly_forward() {
        fn ok_step() -> Result<(), &'static str> {
            Ok(())
        }
        let next =
            run_user_version_migrations(1, &[(1, ok_step), (2, ok_step), (3, ok_step)]).unwrap();
        assert_eq!(next, 3);
    }

    #[test]
    fn context_migrations_advance_version_and_reject_future_or_failed_steps() {
        #[derive(Default)]
        struct FakeDb {
            applied: Vec<u32>,
            recorded_versions: Vec<u32>,
        }

        fn m1(db: &mut FakeDb) -> Result<(), &'static str> {
            db.applied.push(1);
            Ok(())
        }
        fn m2(db: &mut FakeDb) -> Result<(), &'static str> {
            db.applied.push(2);
            Ok(())
        }
        fn m3_fail(_db: &mut FakeDb) -> Result<(), &'static str> {
            Err("boom")
        }

        let mut db = FakeDb::default();
        let next = run_user_version_migrations_with(
            &mut db,
            0,
            2,
            &[(1, m1), (2, m2), (3, m3_fail)],
            |d, v| {
                d.recorded_versions.push(v);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(next, 2);
        assert_eq!(db.applied, vec![1, 2]);
        assert_eq!(db.recorded_versions, vec![1, 2]);

        // Future version rejected immediately without running steps.
        let err = run_user_version_migrations_with(
            &mut db,
            5,
            2,
            &[(1, m1)],
            |_, _| Ok(()),
        )
        .unwrap_err();
        assert_eq!(
            err,
            MigrationError::FutureVersion {
                current: 5,
                max_supported: 2
            }
        );

        // Step failure surfaces target version and inner error.
        let err = run_user_version_migrations_with(
            &mut db,
            2,
            3,
            &[(1, m1), (2, m2), (3, m3_fail)],
            |_, _| Ok(()),
        )
        .unwrap_err();
        assert_eq!(
            err,
            MigrationError::StepFailed {
                target: 3,
                error: "boom"
            }
        );

        // set_version failure also surfaces StepFailed for that target.
        let err = run_user_version_migrations_with(
            &mut db,
            0,
            1,
            &[(1, m1)],
            |_, _| Err("pragma failed"),
        )
        .unwrap_err();
        assert_eq!(
            err,
            MigrationError::StepFailed {
                target: 1,
                error: "pragma failed"
            }
        );
    }
}
