//! Fast validated sidecar cache for startup language and night mode.
//!
//! Avoids opening SQLite before the initial Direct-Shelf or splash scene while
//! staying strictly bound to the backing database file's size and modification
//! timestamp (rejecting symlinks, active `-journal` / `-wal` sidecars, and
//! stale stamps).

use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::UNIX_EPOCH;

use kindle_storage::storage_io::write_file_atomic;

pub const DEFAULT_SIDECAR_FILENAME: &str = "startup-style";
const MAX_SIDECAR_BYTES: usize = 128;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StartupStyle {
    pub language: String,
    pub dark_mode: bool,
}

impl Default for StartupStyle {
    fn default() -> Self {
        Self {
            language: "zh-CN".to_owned(),
            dark_mode: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DatabaseStamp {
    pub size: u64,
    pub mtime_secs: u64,
    pub mtime_nanos: u32,
}

pub fn normalize_language(value: &str) -> &'static str {
    match value {
        "zh-TW" => "zh-TW",
        "en" => "en",
        "ja" => "ja",
        _ => "zh-CN",
    }
}

fn has_active_sidecar(database: &Path, suffix: &str) -> bool {
    let mut name = database.as_os_str().to_os_string();
    name.push(suffix);
    match fs::metadata(Path::new(&name)) {
        Ok(meta) => meta.len() > 0,
        Err(err) => err.kind() != io::ErrorKind::NotFound,
    }
}

/// Capture the current `(size, mtime)` stamp of `database`, returning `None` if
/// the file is missing, non-regular, or has an active rollback journal (or WAL
/// when `check_wal` is `true`).
pub fn database_stamp(database: &Path, check_wal: bool) -> Option<DatabaseStamp> {
    let meta = fs::metadata(database).ok()?;
    if !meta.is_file() {
        return None;
    }
    if has_active_sidecar(database, "-journal") {
        return None;
    }
    if check_wal && has_active_sidecar(database, "-wal") {
        return None;
    }
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(DatabaseStamp {
        size: meta.len(),
        mtime_secs: mtime.as_secs(),
        mtime_nanos: mtime.subsec_nanos(),
    })
}

/// Read and validate a `startup-style` sidecar against `expected` without
/// blocking on FIFOs or following symlinks.
pub fn read_cached_style(sidecar_path: &Path, expected: DatabaseStamp) -> Option<StartupStyle> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let file = options.open(sidecar_path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_SIDECAR_BYTES as u64 {
        return None;
    }
    let mut raw = String::new();
    file.take((MAX_SIDECAR_BYTES + 1) as u64)
        .read_to_string(&mut raw)
        .ok()?;
    if raw.len() > MAX_SIDECAR_BYTES {
        return None;
    }
    let mut parts = raw.trim().split_ascii_whitespace();
    if parts.next()? != "v1" {
        return None;
    }
    let language = match parts.next()? {
        value @ ("zh-CN" | "zh-TW" | "en" | "ja") => value.to_owned(),
        _ => return None,
    };
    let dark_mode = match parts.next()? {
        "0" => false,
        "1" => true,
        _ => return None,
    };
    let size = parts.next()?.parse::<u64>().ok()?;
    let mtime_secs = parts.next()?.parse::<u64>().ok()?;
    let mtime_nanos = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    if (size, mtime_secs, mtime_nanos)
        != (expected.size, expected.mtime_secs, expected.mtime_nanos)
    {
        return None;
    }
    Some(StartupStyle {
        language,
        dark_mode,
    })
}

/// Atomically write a validated `startup-style` sidecar bound to `stamp`
/// (FAT32-tolerant via [`write_file_atomic`]).
pub fn write_cached_style(
    sidecar_path: &Path,
    style: &StartupStyle,
    stamp: DatabaseStamp,
) -> io::Result<()> {
    let language = normalize_language(&style.language);
    let dark = u8::from(style.dark_mode);
    let content = format!(
        "v1 {language} {dark} {} {} {}\n",
        stamp.size, stamp.mtime_secs, stamp.mtime_nanos
    );
    write_file_atomic(sidecar_path, content.as_bytes(), 0o600, false)
}

/// Convenience helper checking whether `sidecar_path` matches `database`.
pub fn cached_style_for_db(
    sidecar_path: &Path,
    database: &Path,
    check_wal: bool,
) -> Option<StartupStyle> {
    let stamp = database_stamp(database, check_wal)?;
    read_cached_style(sidecar_path, stamp)
}

/// Convenience helper persisting `style` bound to `database`'s current stamp.
pub fn persist_style_for_db(
    sidecar_path: &Path,
    database: &Path,
    style: &StartupStyle,
    check_wal: bool,
) -> io::Result<bool> {
    let Some(stamp) = database_stamp(database, check_wal) else {
        return Ok(false);
    };
    write_cached_style(sidecar_path, style, stamp)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_style_sidecar_validates_stamp_and_invalidates_on_db_mutation() {
        let dir = std::env::temp_dir().join(format!(
            "kindle-startup-style-test-{}-{}",
            std::process::id(),
            crate::system::monotonic_nanos().unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        let db = dir.join("library.sqlite3");
        let sidecar = dir.join(DEFAULT_SIDECAR_FILENAME);
        fs::write(&db, b"sqlite-stub-v1").unwrap();

        let style = StartupStyle {
            language: "en".to_owned(),
            dark_mode: true,
        };
        assert!(persist_style_for_db(&sidecar, &db, &style, true).unwrap());
        assert_eq!(cached_style_for_db(&sidecar, &db, true), Some(style));

        // Active rollback journal must invalidate the cache hit.
        let journal = dir.join("library.sqlite3-journal");
        fs::write(&journal, b"active").unwrap();
        assert_eq!(cached_style_for_db(&sidecar, &db, true), None);
        fs::remove_file(&journal).unwrap();

        // Mutating DB size must invalidate the old stamp.
        fs::write(&db, b"sqlite-stub-v2-longer").unwrap();
        assert_eq!(cached_style_for_db(&sidecar, &db, true), None);

        let _ = fs::remove_dir_all(&dir);
    }
}
