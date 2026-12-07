//! Kindle-safe SQLite filesystem detection and pragma configuration helpers
//! (zero external dependencies; works with any SQLite binding such as `rusqlite`).
//!
//! On Kindle devices, `/mnt/us` is mounted through `fuse.fsp` / FAT32 where
//! SQLite WAL shared-memory (`-shm`) files are unreliable or unsupported,
//! whereas `/var/local` (ext3) supports `WAL` safely. This module detects the
//! backing filesystem via `storage_io::is_fat_filesystem_path` and generates
//! the appropriate `PRAGMA` statements and `user_version` migration runner.

use std::path::Path;

use crate::storage_io::is_fat_filesystem_path;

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
}

impl SqliteOpenPolicy {
    /// Choose Kindle-safe pragmas for `db_path`: `DELETE` + `FULL` on FAT/FUSE
    /// (`/mnt/us`), and `WAL` + `NORMAL` on POSIX ext3/tmpfs filesystems.
    pub fn for_path(db_path: &Path) -> Self {
        let probe = db_path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(db_path);
        let on_fat_or_fuse = is_fat_filesystem_path(probe) || is_kindle_fuse_path(db_path);
        Self::for_filesystem(on_fat_or_fuse)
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
            }
        } else {
            Self {
                journal_mode: JournalMode::Wal,
                synchronous: SynchronousMode::Normal,
                busy_timeout_ms: DEFAULT_BUSY_TIMEOUT_MS,
                foreign_keys: true,
                cache_size_kib: DEFAULT_CACHE_SIZE_KIB,
                temp_store_memory: true,
            }
        }
    }

    /// Render the initialization `PRAGMA` batch SQL string for `execute_batch`.
    pub fn pragma_batch_sql(&self) -> String {
        format!(
            "PRAGMA busy_timeout = {};\n\
             PRAGMA foreign_keys = {};\n\
             PRAGMA journal_mode = {};\n\
             PRAGMA synchronous = {};\n\
             PRAGMA cache_size = {};\n\
             PRAGMA temp_store = {};\n",
            self.busy_timeout_ms,
            if self.foreign_keys { "ON" } else { "OFF" },
            self.journal_mode.as_sql(),
            self.synchronous.as_sql(),
            self.cache_size_kib,
            if self.temp_store_memory { "MEMORY" } else { "DEFAULT" },
        )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_delete_journal_on_kindle_userstore_and_wal_on_ext3() {
        let fuse_policy = SqliteOpenPolicy::for_path(Path::new("/mnt/us/app/data/state.sqlite3"));
        assert_eq!(fuse_policy.journal_mode, JournalMode::Delete);
        assert_eq!(fuse_policy.synchronous, SynchronousMode::Full);
        let sql = fuse_policy.pragma_batch_sql();
        assert!(sql.contains("PRAGMA journal_mode = DELETE;"));
        assert!(sql.contains("PRAGMA foreign_keys = ON;"));

        let ext3_policy = SqliteOpenPolicy::for_filesystem(false);
        assert_eq!(ext3_policy.journal_mode, JournalMode::Wal);
        assert_eq!(ext3_policy.synchronous, SynchronousMode::Normal);
        assert!(ext3_policy.pragma_batch_sql().contains("PRAGMA journal_mode = WAL;"));
    }

    #[test]
    fn user_version_migrations_run_strictly_forward() {
        fn ok_step() -> Result<(), &'static str> {
            Ok(())
        }
        let next = run_user_version_migrations(1, &[(1, ok_step), (2, ok_step), (3, ok_step)])
            .unwrap();
        assert_eq!(next, 3);
    }
}
