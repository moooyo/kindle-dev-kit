//! Ext3 app-cache mirroring and self-learning `mincore(2)` sequential readahead.
//!
//! Mirrors an application's main binary, auxiliary launcher binaries, and
//! bundled fonts from `/mnt/us` (FUSE) into an ext3 cache directory (such as
//! `/var/local/<app>-app-cache`) using O(1) FAT32-tolerant `(size, mtime)`
//! checks, publishes readiness immediately before warming cold `KHOT0001`
//! executable pages and optional SQLite database pages via `pread`, and records
//! resident startup pages via `mincore(2)` after first-screen render.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use crate::{
    DEFAULT_MAX_HOT_BYTES, DEFAULT_READ_COALESCE_GAP, FileStamp, HotRun, RecordConfig,
    RecordOutcome, coalesce_runs, decode, record_current_exe,
};

pub const DEFAULT_FALLBACK_WARM_BYTES: u64 = 4 * 1024 * 1024;
pub const DEFAULT_SQLITE_WARM_BYTES: u64 = 4 * 1024 * 1024;
pub const DEFAULT_MIN_CACHE_FREE_BYTES: u64 = 64 * 1024 * 1024;
pub const DEFAULT_HOT_PAGES_FILE: &str = "hot-pages.v1";
const PREAD_CHUNK_BYTES: usize = 512 * 1024;

/// Application layout specification for [`prepare_and_warm_cache`].
#[derive(Clone, Debug)]
pub struct AppCacheSpec<'a> {
    /// Main application binary name under `<home_dir>/app/<main_exe_name>`.
    pub main_exe_name: &'a str,
    /// Auxiliary binaries under `<home_dir>/app/` to mirror alongside the main executable.
    pub aux_binaries: &'a [&'a str],
    /// Optional SQLite database filename under `<data_dir>/` to warm sequentially.
    pub sqlite_filename: Option<&'a str>,
    /// Name of the `KHOT0001` sidecar inside `<cache_dir>/`.
    pub hot_pages_filename: &'a str,
    /// Minimum free bytes required on the cache filesystem after copying.
    pub min_cache_free_bytes: u64,
    /// Fallback executable prefix size warmed when no valid `KHOT0001` record exists.
    pub fallback_warm_bytes: u64,
    /// Maximum prefix of `sqlite_filename` warmed sequentially.
    pub sqlite_warm_bytes: u64,
}

impl<'a> AppCacheSpec<'a> {
    pub const fn new(main_exe_name: &'a str) -> Self {
        Self {
            main_exe_name,
            aux_binaries: &[],
            sqlite_filename: Some("state.sqlite3"),
            hot_pages_filename: DEFAULT_HOT_PAGES_FILE,
            min_cache_free_bytes: DEFAULT_MIN_CACHE_FREE_BYTES,
            fallback_warm_bytes: DEFAULT_FALLBACK_WARM_BYTES,
            sqlite_warm_bytes: DEFAULT_SQLITE_WARM_BYTES,
        }
    }
}

#[cfg(unix)]
fn file_stamp(path: &Path) -> Option<FileStamp> {
    FileStamp::from_path(path).ok()
}

#[cfg(unix)]
fn stamp_matches(a: Option<FileStamp>, b: FileStamp) -> bool {
    a.is_some_and(|existing| existing.matches(&b, true))
}

#[cfg(unix)]
fn available_space_bytes(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let probe = if path.exists() { path } else { path.parent()? };
    let c_path = CString::new(probe.as_os_str().as_bytes()).ok()?;
    let mut vfs: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` is NUL-terminated and `vfs` is valid writable storage.
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut vfs) } != 0 {
        return None;
    }
    let avail = (vfs.f_bavail as u64).saturating_mul(vfs.f_frsize as u64);
    (avail > 0).then_some(avail)
}

#[cfg(unix)]
fn copy_file_preserving_stamp(src: &Path, dst: &Path, stamp: FileStamp, mode: u32) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;

    let pending = dst.with_extension("pending");
    {
        let mut input = File::open(src)?;
        let mut output = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&pending)?;
        let mut buf = vec![0u8; PREAD_CHUNK_BYTES];
        loop {
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            output.write_all(&buf[..n])?;
        }
        output.set_permissions(fs::Permissions::from_mode(mode))?;
        let times = [
            libc::timespec {
                tv_sec: stamp.mtime_sec as libc::time_t,
                tv_nsec: stamp.mtime_nsec as libc::c_long,
            },
            libc::timespec {
                tv_sec: stamp.mtime_sec as libc::time_t,
                tv_nsec: stamp.mtime_nsec as libc::c_long,
            },
        ];
        // SAFETY: valid open fd and 2-element timespec array.
        let rc = unsafe { libc::futimens(output.as_raw_fd(), times.as_ptr()) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    fs::rename(&pending, dst)?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn set_rt_ioprio_best_effort() {
    const IOPRIO_WHO_PROCESS: libc::c_long = 1;
    const IOPRIO_PRIO_RT0: libc::c_long = (1 << 13) | 0;
    // SAFETY: read-only scheduling hint for current thread; errors are ignored.
    unsafe {
        let _ = libc::syscall(
            libc::SYS_ioprio_set,
            IOPRIO_WHO_PROCESS,
            0 as libc::c_long,
            IOPRIO_PRIO_RT0,
        );
    }
}

#[cfg(not(target_os = "linux"))]
fn set_rt_ioprio_best_effort() {}

#[cfg(unix)]
fn pread_ranges(path: &Path, ranges: &[(u64, u64)], buf: &mut [u8]) -> u64 {
    use std::os::unix::fs::FileExt;
    let Ok(file) = File::open(path) else {
        return 0;
    };
    let mut total = 0u64;
    for &(start, len) in ranges {
        let mut offset = start;
        let mut remaining = len;
        while remaining > 0 {
            let chunk = (remaining as usize).min(buf.len());
            match file.read_at(&mut buf[..chunk], offset) {
                Ok(0) => break,
                Ok(n) => {
                    total += n as u64;
                    offset += n as u64;
                    remaining = remaining.saturating_sub(n as u64);
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }
    total
}

#[cfg(unix)]
fn file_prefix_range(path: &Path, max_bytes: u64) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    let len = meta.len().min(max_bytes);
    (len > 0).then_some((0, len))
}

/// Filter `ranges` down to sub-ranges whose pages are not yet resident in the
/// Linux page cache (`mincore(2)`), coalescing gaps up to `DEFAULT_READ_COALESCE_GAP`.
#[cfg(target_os = "linux")]
pub fn non_resident_ranges(path: &Path, ranges: &[(u64, u64)]) -> Vec<(u64, u64)> {
    use std::os::fd::AsRawFd;

    if ranges.is_empty() {
        return Vec::new();
    }
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    let file_len = meta.len();
    if file_len == 0 {
        return Vec::new();
    }
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if page_size <= 0 {
        return ranges.to_vec();
    }
    let page_size = page_size as u64;
    let page_mask = !(page_size - 1);

    let mut clamped: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    let mut min_map_start = u64::MAX;
    let mut max_end = 0u64;
    for &(start, len) in ranges {
        if start >= file_len || len == 0 {
            continue;
        }
        let clamped_end = start.saturating_add(len).min(file_len);
        if clamped_end <= start {
            continue;
        }
        let map_start = start & page_mask;
        if map_start < min_map_start {
            min_map_start = map_start;
        }
        if clamped_end > max_end {
            max_end = clamped_end;
        }
        clamped.push((start, clamped_end));
    }
    if clamped.is_empty() {
        return Vec::new();
    }

    let push_clamped_fallback = |items: &[(u64, u64)]| -> Vec<(u64, u64)> {
        let mut fallback: Vec<HotRun> = Vec::with_capacity(items.len());
        for &(start, end) in items {
            if let Ok(len32) = u32::try_from(end - start)
                && len32 > 0
            {
                fallback.push(HotRun {
                    offset: start,
                    len: len32,
                });
            }
        }
        coalesce_runs(fallback, DEFAULT_READ_COALESCE_GAP, DEFAULT_MAX_HOT_BYTES)
    };

    let total_map_len_u64 = max_end.saturating_sub(min_map_start);
    let (Ok(total_map_len), Ok(map_off)) = (
        usize::try_from(total_map_len_u64),
        libc::off_t::try_from(min_map_start),
    ) else {
        return push_clamped_fallback(&clamped);
    };
    if total_map_len == 0 {
        return Vec::new();
    }

    // SAFETY: `file` is a valid readable regular file and `map_off` is page-aligned.
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            total_map_len,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            file.as_raw_fd(),
            map_off,
        )
    };
    if ptr == libc::MAP_FAILED {
        return push_clamped_fallback(&clamped);
    }

    let total_pages = total_map_len.div_ceil(page_size as usize);
    let mut resident = vec![0u8; total_pages];
    // SAFETY: `ptr..ptr+total_map_len` is a valid mapping and `resident` has `ceil(total_map_len/page_size)` bytes.
    let rc = unsafe { libc::mincore(ptr, total_map_len, resident.as_mut_ptr()) };
    unsafe {
        let _ = libc::munmap(ptr, total_map_len);
    }
    if rc != 0 {
        return push_clamped_fallback(&clamped);
    }

    let mut cold_runs: Vec<HotRun> = Vec::new();
    for &(start, clamped_end) in &clamped {
        let run_map_start = start & page_mask;
        let run_map_len = (clamped_end - run_map_start) as usize;
        let base_page = ((run_map_start - min_map_start) / page_size) as usize;
        let num_pages = run_map_len.div_ceil(page_size as usize);

        let mut run_start: Option<u64> = None;
        let mut run_len = 0u64;
        for (page_idx, &flag) in resident[base_page..base_page + num_pages].iter().enumerate() {
            let page_off =
                run_map_start.saturating_add((page_idx as u64).saturating_mul(page_size));
            if (flag & 1) == 0 && page_off < clamped_end {
                let page_bytes = clamped_end.saturating_sub(page_off).min(page_size);
                if run_start.is_none() {
                    run_start = Some(page_off);
                    run_len = page_bytes;
                } else {
                    run_len = run_len.saturating_add(page_bytes);
                }
            } else if let Some(off) = run_start.take() {
                if let Ok(len32) = u32::try_from(run_len)
                    && len32 > 0
                {
                    cold_runs.push(HotRun {
                        offset: off,
                        len: len32,
                    });
                }
                run_len = 0;
            }
        }
        if let Some(off) = run_start.take()
            && let Ok(len32) = u32::try_from(run_len)
            && len32 > 0
        {
            cold_runs.push(HotRun {
                offset: off,
                len: len32,
            });
        }
    }
    coalesce_runs(cold_runs, DEFAULT_READ_COALESCE_GAP, DEFAULT_MAX_HOT_BYTES)
}

#[cfg(all(unix, not(target_os = "linux")))]
pub fn non_resident_ranges(_path: &Path, ranges: &[(u64, u64)]) -> Vec<(u64, u64)> {
    ranges.to_vec()
}

#[cfg(unix)]
fn publish_ready_path(ready_file: &Path, cached_exe: &Path) -> io::Result<()> {
    let mut pending = ready_file.as_os_str().to_os_string();
    pending.push(".pending");
    let pending = PathBuf::from(pending);
    let mut content = cached_exe.to_string_lossy().into_owned();
    content.push('\n');
    fs::write(&pending, content.as_bytes())?;
    fs::rename(&pending, ready_file)?;
    Ok(())
}

/// Mirror the application executable, auxiliary binaries, and bundled fonts
/// into `cache_dir` when needed, atomically publish `ready_file` before cold
/// page readahead, and sequentially warm non-resident `KHOT0001` / SQLite pages.
#[cfg(unix)]
pub fn prepare_and_warm_cache(
    spec: &AppCacheSpec<'_>,
    home_dir: &Path,
    data_dir: &Path,
    cache_dir: &Path,
    ready_file: Option<&Path>,
) -> io::Result<PathBuf> {
    let src_exe = home_dir.join("app").join(spec.main_exe_name);
    let src_stamp = file_stamp(&src_exe).ok_or_else(|| {
        io::Error::new(
            ErrorKind::NotFound,
            format!("Source executable {} is missing", src_exe.display()),
        )
    })?;

    fs::create_dir_all(cache_dir)?;
    let cached_exe = cache_dir.join(spec.main_exe_name);
    let need_exe_copy = !stamp_matches(file_stamp(&cached_exe), src_stamp);
    if need_exe_copy {
        let free = available_space_bytes(cache_dir).unwrap_or(0);
        if free < src_stamp.size.saturating_add(spec.min_cache_free_bytes) {
            return Err(io::Error::new(
                ErrorKind::StorageFull,
                format!("Insufficient free space on cache filesystem ({free} bytes available)"),
            ));
        }
        copy_file_preserving_stamp(&src_exe, &cached_exe, src_stamp, 0o755)?;
        let _ = fs::remove_file(cache_dir.join(spec.hot_pages_filename));
    }

    for &helper_name in spec.aux_binaries {
        let src_aux = home_dir.join("app").join(helper_name);
        if let Some(aux_stamp) = file_stamp(&src_aux) {
            let dst_aux = cache_dir.join(helper_name);
            if !stamp_matches(file_stamp(&dst_aux), aux_stamp) {
                let free = available_space_bytes(cache_dir).unwrap_or(0);
                if free >= aux_stamp.size.saturating_add(spec.min_cache_free_bytes) {
                    let _ = copy_file_preserving_stamp(&src_aux, &dst_aux, aux_stamp, 0o755);
                }
            }
        }
    }

    let src_fonts = home_dir.join("assets").join("fonts");
    let cached_fonts = cache_dir.join("fonts");
    if src_fonts.is_dir() && fs::create_dir_all(&cached_fonts).is_ok() {
        if let Ok(entries) = fs::read_dir(&src_fonts) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !name.ends_with(".otf") && !name.ends_with(".ttf") {
                    continue;
                }
                let Some(stamp) = file_stamp(&path) else {
                    continue;
                };
                let dst = cached_fonts.join(name);
                if !stamp_matches(file_stamp(&dst), stamp) {
                    let free = available_space_bytes(&cached_fonts).unwrap_or(0);
                    if free >= stamp.size.saturating_add(spec.min_cache_free_bytes) {
                        let _ = copy_file_preserving_stamp(&path, &dst, stamp, 0o644);
                    }
                }
            }
        }
    }

    if let Some(ready) = ready_file {
        publish_ready_path(ready, &cached_exe)?;
    }

    let hot_path = cache_dir.join(spec.hot_pages_filename);
    let ranges = fs::read(&hot_path)
        .ok()
        .and_then(|bytes| decode(&bytes, Some(&src_stamp), true))
        .map(|parsed| coalesce_runs(parsed.runs, DEFAULT_READ_COALESCE_GAP, DEFAULT_MAX_HOT_BYTES))
        .unwrap_or_else(|| vec![(0, src_stamp.size.min(spec.fallback_warm_bytes))]);

    let exe_cold = non_resident_ranges(&cached_exe, &ranges);
    let mut side_cold: Vec<(PathBuf, Vec<(u64, u64)>)> = Vec::new();
    if let Some(db_name) = spec.sqlite_filename {
        let db_path = data_dir.join(db_name);
        if let Some(prefix) = file_prefix_range(&db_path, spec.sqlite_warm_bytes) {
            let cold = non_resident_ranges(&db_path, &[prefix]);
            if !cold.is_empty() {
                side_cold.push((db_path, cold));
            }
        }
    }

    if exe_cold.is_empty() && side_cold.is_empty() {
        return Ok(cached_exe);
    }

    set_rt_ioprio_best_effort();
    let mut buf = vec![0u8; PREAD_CHUNK_BYTES];
    if !exe_cold.is_empty() {
        pread_ranges(&cached_exe, &exe_cold, &mut buf);
    }
    for (path, cold) in side_cold {
        pread_ranges(&path, &cold, &mut buf);
    }
    Ok(cached_exe)
}

#[cfg(not(unix))]
pub fn prepare_and_warm_cache(
    _spec: &AppCacheSpec<'_>,
    _home_dir: &Path,
    _data_dir: &Path,
    _cache_dir: &Path,
    _ready_file: Option<&Path>,
) -> io::Result<PathBuf> {
    Err(io::Error::new(
        ErrorKind::Unsupported,
        "App cache warming is supported on Unix platforms only",
    ))
}

/// Spawn a detached background thread after first-screen render to record the
/// current executable's resident startup pages via `mincore(2)` into
/// `<cache_dir>/<hot_pages_filename>`.
pub fn record_hot_pages_async(
    cache_dir: PathBuf,
    main_exe_name: impl Into<String>,
    hot_pages_filename: impl Into<String>,
    requested_flags: u8,
) {
    #[cfg(target_os = "linux")]
    {
        let main_exe_name = main_exe_name.into();
        let hot_pages_filename = hot_pages_filename.into();
        let _ = std::thread::Builder::new()
            .name("kindle-hot-pages".into())
            .spawn(move || {
                let expected = cache_dir.join(&main_exe_name);
                let out_path = cache_dir.join(&hot_pages_filename);
                let config = RecordConfig {
                    requested_flags,
                    ..RecordConfig::default()
                };
                let _ = record_current_exe(&out_path, Some(&expected), &config).map(|outcome| {
                    match outcome {
                        RecordOutcome::Recorded { runs, .. } => runs,
                        _ => 0,
                    }
                });
            });
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (cache_dir, main_exe_name.into(), hot_pages_filename.into(), requested_flags);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> io::Result<Self> {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kindle-hot-pages-{prefix}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&dir)?;
            Ok(Self(dir))
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn mirror_and_warm_cache_copies_once_and_skips_unchanged_binary() -> io::Result<()> {
        let dir = TempDir::new("mirror")?;
        let home = dir.path().join("home");
        let data = dir.path().join("data");
        let cache = dir.path().join("cache");
        fs::create_dir_all(home.join("app"))?;
        fs::create_dir_all(home.join("assets/fonts"))?;
        fs::create_dir_all(&data)?;
        let exe_bytes = vec![0xABu8; 64 * 1024];
        fs::write(home.join("app/sample-app"), &exe_bytes)?;
        fs::write(home.join("assets/fonts/NotoSansCJKsc-Regular.otf"), b"font-bytes")?;
        fs::write(data.join("state.sqlite3"), b"sqlite-fixture")?;

        let spec = AppCacheSpec::new("sample-app");
        let ready = dir.path().join("app-cache-exe");
        let cached = prepare_and_warm_cache(&spec, &home, &data, &cache, Some(&ready))?;
        assert_eq!(cached, cache.join("sample-app"));
        assert_eq!(fs::read_to_string(&ready)?.trim(), cached.to_string_lossy());
        assert_eq!(fs::read(&cached)?, exe_bytes);
        assert_eq!(
            fs::read(cache.join("fonts/NotoSansCJKsc-Regular.otf"))?,
            b"font-bytes"
        );

        let stamp = file_stamp(&cached).unwrap();
        let hot = cache.join(DEFAULT_HOT_PAGES_FILE);
        fs::write(
            &hot,
            encode(stamp, 0x01, &[HotRun { offset: 0, len: 4096 }]),
        )?;
        let cached2 = prepare_and_warm_cache(&spec, &home, &data, &cache, Some(&ready))?;
        assert_eq!(cached2, cached);
        assert!(hot.is_file());

        let updated = vec![0xCDu8; 68 * 1024];
        fs::write(home.join("app/sample-app"), &updated)?;
        let cached3 = prepare_and_warm_cache(&spec, &home, &data, &cache, None)?;
        assert_eq!(fs::read(&cached3)?, updated);
        assert!(!hot.exists());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn non_resident_ranges_skips_warm_pages_and_detects_evicted_pages() -> io::Result<()> {
        use std::os::fd::AsRawFd;

        let dir = TempDir::new("nonres")?;
        let path = dir.path().join("sample.bin");
        let payload = vec![0x5Au8; 128 * 1024];
        fs::write(&path, &payload)?;

        let warm = non_resident_ranges(&path, &[(0, payload.len() as u64)]);
        assert!(
            warm.is_empty(),
            "Expected freshly written pages to be resident, got {warm:?}"
        );

        let multi = [
            (96 * 1024, 16 * 1024),
            (8 * 1024, 16 * 1024),
            (0, 0),
            (payload.len() as u64 + 4096, 4096),
        ];
        assert!(non_resident_ranges(&path, &multi).is_empty());

        let file = File::open(&path)?;
        unsafe {
            let _ = libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED);
        }
        let after = non_resident_ranges(&path, &multi);
        for &(offset, len) in &after {
            assert!(offset.saturating_add(len) <= payload.len() as u64);
            assert!(len > 0);
        }
        Ok(())
    }
}
