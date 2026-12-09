//! Content-addressed atomic disk cache with orphan `.pending` cleanup and
//! byte/file-count LRU eviction (zero external dependencies).
//!
//! Designed for Kindle cover/thumbnail and prepared-frame caches on `/mnt/us`
//! or ext3:
//! - Managed object filenames are strictly `<64-char-lowercase-hex><extension>`
//!   (e.g. SHA-256 `.png` or `.gray8`).
//! - Writes stage into `.<temp_prefix>-<pid>-<32-hex-nonce>.pending` and
//!   publish via atomic `rename(2)`.
//! - Maintenance batches mtime touches and evicts oldest non-protected entries
//!   when total bytes or file count exceed the configured budget.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_DISK_BUDGET_BYTES: u64 = 128 * 1024 * 1024;
pub const DEFAULT_DISK_FILE_LIMIT: usize = 1024;
pub const DEFAULT_MAX_OBJECT_BYTES: u64 = 8 * 1024 * 1024;
const EVICTION_BATCH: usize = 128;
const TEMPORARY_BATCH: usize = 128;

static NEXT_TEMPORARY: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub struct DiskCacheConfig {
    pub extension: String,
    pub temp_prefix: String,
    pub budget_bytes: u64,
    pub file_limit: usize,
    pub max_object_bytes: u64,
}

impl Default for DiskCacheConfig {
    fn default() -> Self {
        Self {
            extension: ".png".to_string(),
            temp_prefix: ".cache-".to_string(),
            budget_bytes: DEFAULT_DISK_BUDGET_BYTES,
            file_limit: DEFAULT_DISK_FILE_LIMIT,
            max_object_bytes: DEFAULT_MAX_OBJECT_BYTES,
        }
    }
}

#[derive(Default, Debug)]
pub struct MaintenanceRequest {
    pub touches: BTreeMap<String, SystemTime>,
    pub protected: BTreeSet<String>,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct MaintenanceResult {
    pub evicted: Vec<String>,
    pub reaped_temporaries: usize,
    pub needs_more: bool,
}

struct Candidate {
    name: String,
    bytes: u64,
    modified: SystemTime,
}

/// Content-addressed bounded LRU disk cache rooted at a single directory.
#[derive(Clone, Debug)]
pub struct DiskCache {
    root: PathBuf,
    config: DiskCacheConfig,
}

impl DiskCache {
    pub fn new(root: impl Into<PathBuf>, config: DiskCacheConfig) -> Self {
        Self {
            root: root.into(),
            config,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns `true` when `name` is a valid `<64-lower-hex><extension>` key.
    pub fn is_managed_name(&self, name: &str) -> bool {
        let Some(stem) = name.strip_suffix(self.config.extension.as_str()) else {
            return false;
        };
        stem.len() == 64 && stem.bytes().all(is_lower_hex)
    }

    /// Parse the owning PID from a staged temporary filename, if it matches.
    pub fn temporary_owner(&self, name: &str) -> Option<u32> {
        let body = name
            .strip_prefix(self.config.temp_prefix.as_str())?
            .strip_suffix(".pending")?;
        let (owner, nonce) = body.split_once('-')?;
        if owner.is_empty()
            || owner.starts_with('0')
            || owner.len() > 10
            || !owner.bytes().all(|b| b.is_ascii_digit())
            || nonce.len() != 32
            || !nonce.bytes().all(is_lower_hex)
        {
            return None;
        }
        let pid = owner.parse::<u32>().ok()?;
        (pid > 0).then_some(pid)
    }

    /// Read a managed cache object up to `max_object_bytes`, returning `Ok(None)`
    /// when absent.
    pub fn read_bytes(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        if !self.is_managed_name(name) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Invalid content-addressed cache object name",
            ));
        }
        let path = self.root.join(name);
        let file = match OpenOptions::new().read(true).open(&path) {
            Ok(f) => f,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "Cached object is not a regular file",
            ));
        }
        let mut buf = Vec::new();
        file.take(self.config.max_object_bytes + 1)
            .read_to_end(&mut buf)?;
        if buf.len() as u64 > self.config.max_object_bytes {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "Cached object exceeds max_object_bytes",
            ));
        }
        Ok(Some(buf))
    }

    /// Atomically publish `bytes` under a managed cache filename.
    pub fn write_bytes(&self, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
        if !self.is_managed_name(name) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Invalid content-addressed cache object name",
            ));
        }
        if bytes.len() as u64 > self.config.max_object_bytes {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Cache payload exceeds max_object_bytes",
            ));
        }
        fs::create_dir_all(&self.root)?;
        let seq = NEXT_TEMPORARY.fetch_add(1, Ordering::Relaxed);
        let now_nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        let nonce = format!("{now_nanos:016x}{seq:016x}");
        let temp_path = self.root.join(format!(
            "{}{}-{nonce}.pending",
            self.config.temp_prefix,
            std::process::id()
        ));
        let write_res = (|| -> io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp_path)?;
            file.write_all(bytes)?;
            file.sync_data()
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&temp_path);
            return Err(err);
        }
        let dest = self.root.join(name);
        if let Err(err) = fs::rename(&temp_path, &dest) {
            let _ = fs::remove_file(&temp_path);
            return Err(err);
        }
        Ok(dest)
    }

    /// Apply mtime touches, reap dead-process `.pending` temporaries, and evict
    /// oldest non-protected entries until within `budget_bytes` and `file_limit`.
    pub fn maintain(&self, request: &MaintenanceRequest) -> io::Result<MaintenanceResult> {
        if !self.root.is_dir() {
            return Ok(MaintenanceResult::default());
        }

        // 1. Apply batched mtime touches.
        for (name, stamp) in &request.touches {
            if !self.is_managed_name(name) {
                continue;
            }
            let path = self.root.join(name);
            if let Ok(file) = OpenOptions::new().write(true).open(&path) {
                let _ = file.set_modified(*stamp);
            }
        }

        // 2. Scan entries, reap orphan temporaries, collect managed candidates.
        let mut candidates = Vec::new();
        let mut total_bytes: u64 = 0;
        let mut total_files: usize = 0;
        let mut reaped = 0usize;
        let mut more_temporaries = false;

        for entry in fs::read_dir(&self.root)? {
            let Ok(entry) = entry else { continue };
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if let Some(owner_pid) = self.temporary_owner(&name) {
                if !process_is_alive(owner_pid) {
                    if reaped < TEMPORARY_BATCH {
                        if fs::remove_file(entry.path()).is_ok() {
                            reaped += 1;
                        }
                    } else {
                        more_temporaries = true;
                    }
                }
                continue;
            }
            if !self.is_managed_name(&name) {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let bytes = meta.len();
            total_bytes = total_bytes.saturating_add(bytes);
            total_files = total_files.saturating_add(1);
            if !request.protected.contains(&name) {
                let modified = meta.modified().unwrap_or(UNIX_EPOCH);
                candidates.push(Candidate {
                    name,
                    bytes,
                    modified,
                });
            }
        }

        candidates.sort_by(|a, b| a.modified.cmp(&b.modified).then_with(|| a.name.cmp(&b.name)));

        let mut evicted = Vec::new();
        for cand in candidates {
            if total_bytes <= self.config.budget_bytes && total_files <= self.config.file_limit {
                break;
            }
            if evicted.len() >= EVICTION_BATCH {
                return Ok(MaintenanceResult {
                    evicted,
                    reaped_temporaries: reaped,
                    needs_more: true,
                });
            }
            if fs::remove_file(self.root.join(&cand.name)).is_ok() {
                total_bytes = total_bytes.saturating_sub(cand.bytes);
                total_files = total_files.saturating_sub(1);
                evicted.push(cand.name);
            }
        }

        let still_over =
            total_bytes > self.config.budget_bytes || total_files > self.config.file_limit;
        Ok(MaintenanceResult {
            evicted,
            reaped_temporaries: reaped,
            needs_more: more_temporaries || still_over,
        })
    }
}

fn is_lower_hex(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

#[cfg(unix)]
fn process_is_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    // SAFETY: `kill(pid, 0)` checks existence without delivering a signal.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn process_is_alive(pid: u32) -> bool {
    pid == std::process::id()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> io::Result<Self> {
            let seq = NEXT_TEMPORARY.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kindle-hw-{prefix}-{}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&dir)?;
            Ok(Self(dir))
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn key(ch: char) -> String {
        format!("{}.png", std::iter::repeat_n(ch, 64).collect::<String>())
    }

    #[test]
    fn write_read_and_lru_eviction_respect_protected_set_and_orphan_reaping() -> io::Result<()> {
        let tmp = TempDir::new("disk-cache")?;
        let cache = DiskCache::new(
            tmp.0.clone(),
            DiskCacheConfig {
                budget_bytes: 20,
                file_limit: 2,
                max_object_bytes: 1024,
                ..DiskCacheConfig::default()
            },
        );

        assert!(cache.write_bytes("not-a-hash.png", b"x").is_err());
        let k1 = key('a');
        let k2 = key('b');
        let k3 = key('c');
        cache.write_bytes(&k1, &[1u8; 10])?;
        cache.write_bytes(&k2, &[2u8; 10])?;
        cache.write_bytes(&k3, &[3u8; 10])?;
        assert_eq!(cache.read_bytes(&k2)?.as_deref(), Some(&[2u8; 10][..]));

        // Plant an orphan temporary owned by a non-existent PID.
        let orphan = tmp
            .0
            .join(".cache-999999-0123456789abcdef0123456789abcdef.pending");
        fs::write(&orphan, b"stale")?;

        let t0 = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let mut req = MaintenanceRequest::default();
        req.touches.insert(k1.clone(), t0);
        req.touches.insert(k2.clone(), t0 + Duration::from_secs(10));
        req.touches.insert(k3.clone(), t0 + Duration::from_secs(20));
        // Protect k1 even though it is oldest; k2 must be evicted instead.
        req.protected.insert(k1.clone());

        let res = cache.maintain(&req)?;
        assert_eq!(res.reaped_temporaries, 1);
        assert!(!orphan.exists());
        assert_eq!(res.evicted, vec![k2.clone()]);
        assert!(cache.read_bytes(&k1)?.is_some());
        assert!(cache.read_bytes(&k2)?.is_none());
        assert!(cache.read_bytes(&k3)?.is_some());
        Ok(())
    }
}
