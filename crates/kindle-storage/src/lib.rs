//! Kindle bounded storage, atomic file I/O, private record directories,
//! archive guards, SQLite pragmas, disk cache, and weighted LRU primitives.

pub mod archive_guard;
pub mod disk_cache;
pub mod hot_sqlite;
pub mod memory_governor;
pub mod sqlite_pragma;
pub mod storage_io;
pub mod weighted_lru;

pub use archive_guard::{
    ArchiveBudget, ArchiveBudgetTracker, ArchiveGuardError, decode_text_with_bom,
    percent_decode_strict, resolve_archive_href, validate_archive_member_name,
};
pub use disk_cache::{
    DEFAULT_DISK_BUDGET_BYTES, DEFAULT_DISK_FILE_LIMIT, DEFAULT_MAX_OBJECT_BYTES, DiskCache,
    DiskCacheConfig, MaintenanceRequest, MaintenanceResult,
};
pub use hot_sqlite::{
    DEFAULT_HOT_SQLITE_MIN_FREE_BYTES, FlushReport, HotExt3SqliteMirror, HotSqliteConfig,
    HotSqliteFlushError,
};
pub use memory_governor::{
    KPW6_MEMORY_BUDGET_BYTES, MemoryDomain, MemoryGovernor, MemoryLease, MemoryPressure,
    MemorySnapshot, SCRIBE_MEMORY_BUDGET_BYTES,
};
pub use sqlite_pragma::{
    DEFAULT_BUSY_TIMEOUT_MS, DEFAULT_CACHE_SIZE_KIB, JournalMode, MigrationError,
    SqliteOpenPolicy, SynchronousMode, is_kindle_fuse_path, run_user_version_migrations,
    run_user_version_migrations_with,
};
pub use storage_io::{
    CommitDurabilityError, EXFAT_SUPER_MAGIC, FUSE_SUPER_MAGIC, MAX_RECORD_BYTES,
    MSDOS_SUPER_MAGIC, PrivateRecordDir, RollingLogConfig, RollingRecordLog,
    commit_staged_file_durable, ensure_private_dir, is_fat_filesystem_fd, is_fat_filesystem_path,
    is_fat_or_fuse_filesystem_fd, is_fat_or_fuse_filesystem_path, is_fat_or_fuse_magic,
    is_fat_permission_error, open_regular_nofollow, read_bounded_stream, read_utf8_tail,
    write_file_atomic,
};
pub use weighted_lru::{InsertOutcome, OversizePolicy, WeightedLru};
