//! Shared `KHOT0001` cold-boot `mincore(2)` hot-pages format and recorder.
//!
//! Binary wire format (little-endian, shared identically with `c/hot_pages/`):
//! - Header (40 bytes):
//!   - `[0..8]`   magic: `b"KHOT0001"`
//!   - `[8..16]`  `exe_size: u64`
//!   - `[16..24]` `mtime_sec: i64`
//!   - `[24..32]` `mtime_nsec: i64`
//!   - `[32]`     `flags: u8` (application-defined bitmask)
//!   - `[33..36]` `reserved: [u8; 3]` (must be zero)
//!   - `[36..40]` `run_count: u32` (`1..=MAX_HOT_RUNS`)
//! - Body (`run_count * 12` bytes), ascending by `offset`:
//!   - `[0..8]`   `offset: u64`
//!   - `[8..12]`  `len: u32` (`> 0`, `offset + len <= exe_size`)
//!
//! Design invariants learned across Aidoku, WeRead, and BiliComics on Kindle:
//! - Cold-start recording gate: refuse to overwrite when total resident pages
//!   exceed `max_cold_resident_pages` (default 12 MiB) OR when resident pages
//!   reach `max_cold_resident_ratio_pct` (default 85%) of the mapped executable
//!   (preventing lean 6–9 MiB Fat-LTO binaries from recording 100%-resident warm
//!   caches as 4 full-segment runs), or when an existing valid record already
//!   covers all requested `flags` bits.
//! - Segment priority: record executable `r-xp` (`.text`) mappings first, then
//!   read-only `r--p` (`.rodata`), then remaining readable mappings (`.data`),
//!   so low-address `.rodata` can never truncate `.text` under a byte budget.
//! - FAT32 2-second mtime quantization tolerance when comparing timestamps
//!   originating from `/mnt/us` (`fuse.fsp` / FAT32) against ext3 cache mirrors.

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
};

pub const HOT_MAGIC: &[u8; 8] = b"KHOT0001";
pub const HOT_HEADER_BYTES: usize = 40;
pub const HOT_RUN_BYTES: usize = 12;
pub const MAX_HOT_RUNS: usize = 4096;
pub const DEFAULT_MAX_HOT_BYTES: u64 = 12 * 1024 * 1024;
pub const DEFAULT_MAX_COLD_RESIDENT_PAGES: usize = 3072; // 12 MiB at 4 KiB pages
pub const DEFAULT_MAX_COLD_RESIDENT_RATIO_PCT: u8 = 85; // Reject >=85% resident warm caches on lean binaries
pub const DEFAULT_RECORD_MERGE_GAP: u64 = 16 * 1024;
pub const DEFAULT_READ_COALESCE_GAP: u64 = 32 * 1024;
pub const FAT32_MTIME_TOLERANCE_SEC: i64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub size: u64,
    pub mtime_sec: i64,
    pub mtime_nsec: i64,
}

impl FileStamp {
    /// Read file size and mtime from `path` (regular files only).
    #[cfg(unix)]
    pub fn from_path(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(path)?;
        if !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path is not a regular file",
            ));
        }
        Ok(Self {
            size: meta.len(),
            mtime_sec: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
        })
    }

    /// Compare two file stamps, optionally tolerating FAT32's 2-second mtime
    /// quantization (which can shift mtime by +/-1..2s across `drop_caches`).
    pub fn matches(&self, other: &Self, fat32_tolerant: bool) -> bool {
        if self.size != other.size {
            return false;
        }
        if fat32_tolerant {
            self.mtime_sec.abs_diff(other.mtime_sec) <= FAT32_MTIME_TOLERANCE_SEC as u64
        } else {
            self.mtime_sec == other.mtime_sec && self.mtime_nsec == other.mtime_nsec
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotRun {
    pub offset: u64,
    pub len: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotPagesFile {
    pub stamp: FileStamp,
    pub flags: u8,
    pub runs: Vec<HotRun>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordConfig {
    pub requested_flags: u8,
    pub max_hot_bytes: u64,
    pub max_cold_resident_pages: usize,
    /// Relative cold-start gate expressed as an integer percentage (`1..=99`).
    /// When `resident_pages / mapped_pages >= max_cold_resident_ratio_pct%`,
    /// recording returns [`RecordOutcome::SkippedWarmCache`]. Values `>= 100`
    /// disable the ratio check.
    pub max_cold_resident_ratio_pct: u8,
    pub fresh_merge_gap: u64,
    pub upgrade_merge_gap: u64,
    pub fat32_tolerant: bool,
}

impl Default for RecordConfig {
    fn default() -> Self {
        Self {
            requested_flags: 0,
            max_hot_bytes: DEFAULT_MAX_HOT_BYTES,
            max_cold_resident_pages: DEFAULT_MAX_COLD_RESIDENT_PAGES,
            max_cold_resident_ratio_pct: DEFAULT_MAX_COLD_RESIDENT_RATIO_PCT,
            fresh_merge_gap: DEFAULT_RECORD_MERGE_GAP,
            upgrade_merge_gap: 0,
            fat32_tolerant: true,
        }
    }
}

/// Return `true` when the observed executable residency indicates a warm page
/// cache rather than a cold startup, combining the absolute page cap and the
/// relative mapped-page ratio gate.
pub fn exceeds_cold_resident_gate(
    resident_pages: usize,
    mapped_pages: usize,
    config: &RecordConfig,
) -> bool {
    if resident_pages > config.max_cold_resident_pages {
        return true;
    }
    if config.max_cold_resident_pages == usize::MAX
        || config.max_cold_resident_ratio_pct >= 100
        || mapped_pages == 0
    {
        return false;
    }
    (resident_pages as u128) * 100
        >= (mapped_pages as u128) * u128::from(config.max_cold_resident_ratio_pct)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordOutcome {
    Recorded {
        runs: usize,
        total_bytes: u64,
        flags: u8,
    },
    SkippedAlreadyCovered,
    SkippedWarmCache {
        resident_pages: usize,
    },
    SkippedNoResidentPages,
    SkippedUnsupportedPlatform,
}

/// Encode a `KHOT0001` binary payload. Runs are sorted ascending by offset and
/// clamped to `stamp.size`.
pub fn encode(stamp: FileStamp, flags: u8, runs: &[HotRun]) -> Vec<u8> {
    let mut normalized: Vec<HotRun> = runs
        .iter()
        .copied()
        .filter_map(|run| {
            if run.len == 0 || run.offset >= stamp.size {
                return None;
            }
            let clamped = (stamp.size - run.offset).min(u64::from(run.len)) as u32;
            (clamped > 0).then_some(HotRun {
                offset: run.offset,
                len: clamped,
            })
        })
        .collect();
    normalized.sort_by_key(|r| (r.offset, r.len));
    normalized.truncate(MAX_HOT_RUNS);

    let mut out = Vec::with_capacity(HOT_HEADER_BYTES + normalized.len() * HOT_RUN_BYTES);
    out.extend_from_slice(HOT_MAGIC);
    out.extend_from_slice(&stamp.size.to_le_bytes());
    out.extend_from_slice(&stamp.mtime_sec.to_le_bytes());
    out.extend_from_slice(&stamp.mtime_nsec.to_le_bytes());
    out.push(flags);
    out.extend_from_slice(&[0u8; 3]);
    out.extend_from_slice(&(normalized.len() as u32).to_le_bytes());
    for run in normalized {
        out.extend_from_slice(&run.offset.to_le_bytes());
        out.extend_from_slice(&run.len.to_le_bytes());
    }
    out
}

/// Decode and validate a `KHOT0001` payload. If `expected_stamp` is `Some`,
/// verifies stamp equality (with optional FAT32 2-second mtime tolerance).
pub fn decode(
    bytes: &[u8],
    expected_stamp: Option<&FileStamp>,
    fat32_tolerant: bool,
) -> Option<HotPagesFile> {
    if bytes.len() < HOT_HEADER_BYTES || &bytes[0..8] != HOT_MAGIC {
        return None;
    }
    if bytes[33..36] != [0, 0, 0] {
        return None;
    }
    let stamp = FileStamp {
        size: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
        mtime_sec: i64::from_le_bytes(bytes[16..24].try_into().ok()?),
        mtime_nsec: i64::from_le_bytes(bytes[24..32].try_into().ok()?),
    };
    let flags = bytes[32];
    let count = u32::from_le_bytes(bytes[36..40].try_into().ok()?) as usize;
    if count == 0
        || count > MAX_HOT_RUNS
        || bytes.len() != HOT_HEADER_BYTES + count * HOT_RUN_BYTES
    {
        return None;
    }
    if let Some(expected) = expected_stamp
        && !stamp.matches(expected, fat32_tolerant)
    {
        return None;
    }
    let mut runs = Vec::with_capacity(count);
    let mut pos = HOT_HEADER_BYTES;
    for _ in 0..count {
        let offset = u64::from_le_bytes(bytes[pos..pos + 8].try_into().ok()?);
        let len = u32::from_le_bytes(bytes[pos + 8..pos + 12].try_into().ok()?);
        pos += HOT_RUN_BYTES;
        if len == 0 || offset >= stamp.size {
            continue;
        }
        let clamped = (stamp.size - offset).min(u64::from(len)) as u32;
        if clamped > 0 {
            runs.push(HotRun {
                offset,
                len: clamped,
            });
        }
    }
    (!runs.is_empty()).then_some(HotPagesFile { stamp, flags, runs })
}

/// Coalesce adjacent runs separated by `<= merge_gap_bytes` dynamically at read
/// time and bound total bytes to `max_total_bytes` without inflating the on-disk
/// `hot-pages` file.
pub fn coalesce_runs(
    mut runs: Vec<HotRun>,
    merge_gap_bytes: u64,
    max_total_bytes: u64,
) -> Vec<(u64, u64)> {
    runs.sort_by_key(|r| r.offset);
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(runs.len());
    for run in runs {
        if run.len == 0 {
            continue;
        }
        let start = run.offset;
        let end = start.saturating_add(u64::from(run.len));
        if let Some(last) = merged.last_mut() {
            let last_end = last.0.saturating_add(last.1);
            if start <= last_end.saturating_add(merge_gap_bytes) {
                let new_end = last_end.max(end);
                last.1 = new_end - last.0;
                continue;
            }
        }
        merged.push((start, end - start));
    }
    let mut budget = max_total_bytes;
    let mut bounded = Vec::with_capacity(merged.len());
    for (offset, len) in merged {
        if budget == 0 {
            break;
        }
        let take = len.min(budget);
        if take > 0 {
            bounded.push((offset, take));
            budget -= take;
        }
    }
    bounded
}

/// Decide whether a new recording should proceed given an optional existing valid
/// record's `recorded_flags` and the newly requested `requested_flags`.
/// Returns `Some((effective_flags, merge_gap))` when recording is needed.
pub fn resolve_record_plan(
    recorded_flags: Option<u8>,
    config: &RecordConfig,
) -> Option<(u8, u64)> {
    match recorded_flags {
        Some(existing) => {
            if (config.requested_flags & !existing) == 0 {
                return None;
            }
            Some((existing | config.requested_flags, config.upgrade_merge_gap))
        }
        None => Some((config.requested_flags, config.fresh_merge_gap)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SegmentPriority {
    ExecText = 0,  // r-xp (.text.startup_hot / .text)
    ReadOnly = 1,  // r--p (.rodata.startup_hot / .rodata)
    OtherRead = 2, // rw-p (.data / .got)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MappedRegion {
    priority: SegmentPriority,
    start: usize,
    end: usize,
    file_offset: u64,
}

fn classify_perms(perms: &str) -> Option<SegmentPriority> {
    let bytes = perms.as_bytes();
    if bytes.len() < 3 || bytes[0] != b'r' {
        return None;
    }
    if bytes[2] == b'x' {
        Some(SegmentPriority::ExecText)
    } else if bytes[1] == b'-' {
        Some(SegmentPriority::ReadOnly)
    } else {
        Some(SegmentPriority::OtherRead)
    }
}

fn parse_proc_maps_for_path(maps: &str, exe_str: &str) -> Vec<MappedRegion> {
    let mut regions = Vec::new();
    for line in maps.lines() {
        let mut fields = line.split_whitespace();
        let (Some(range), Some(perms), Some(offset_hex), _, _) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            continue;
        };
        let Some(mapped_path) = fields.next() else {
            continue;
        };
        if mapped_path != exe_str {
            continue;
        }
        let Some(priority) = classify_perms(perms) else {
            continue;
        };
        let Some((start_hex, end_hex)) = range.split_once('-') else {
            continue;
        };
        let (Ok(start), Ok(end), Ok(file_offset)) = (
            usize::from_str_radix(start_hex, 16),
            usize::from_str_radix(end_hex, 16),
            u64::from_str_radix(offset_hex, 16),
        ) else {
            continue;
        };
        if end > start {
            regions.push(MappedRegion {
                priority,
                start,
                end,
                file_offset,
            });
        }
    }
    // Order strictly by priority (r-xp .text first, then r--p .rodata, then other)
    // and ascending file offset within each priority bucket.
    regions.sort_by_key(|r| (r.priority, r.file_offset));
    regions
}

fn runs_from_resident_bitmap(
    resident: &[u8],
    file_offset: u64,
    page_size: u64,
    exe_size: u64,
    merge_gap: u64,
) -> Vec<HotRun> {
    let mut runs: Vec<HotRun> = Vec::new();
    let mut i = 0usize;
    while i < resident.len() {
        if (resident[i] & 1) == 0 {
            i += 1;
            continue;
        }
        let start_idx = i;
        while i < resident.len() && (resident[i] & 1) != 0 {
            i += 1;
        }
        let off = file_offset.saturating_add((start_idx as u64).saturating_mul(page_size));
        if off >= exe_size {
            continue;
        }
        let end = file_offset
            .saturating_add((i as u64).saturating_mul(page_size))
            .min(exe_size);
        if end <= off {
            continue;
        }
        let len = end - off;
        if let Some(last) = runs.last_mut() {
            let last_end = last.offset.saturating_add(u64::from(last.len));
            if off <= last_end.saturating_add(merge_gap) {
                let merged_len = end.max(last_end).saturating_sub(last.offset);
                if let Ok(len32) = u32::try_from(merged_len) {
                    last.len = len32;
                    continue;
                }
            }
        }
        if let Ok(len32) = u32::try_from(len)
            && len32 > 0
        {
            runs.push(HotRun {
                offset: off,
                len: len32,
            });
        }
    }
    runs
}

/// Select runs across prioritized segment buckets under `max_hot_bytes` and
/// `MAX_HOT_RUNS` so executable `.text` runs are always preserved first.
fn select_prioritized_runs(
    buckets: &[Vec<HotRun>],
    max_hot_bytes: u64,
    exe_size: u64,
) -> (Vec<HotRun>, u64) {
    let mut selected = Vec::new();
    let mut total_bytes = 0u64;
    for bucket in buckets {
        for &run in bucket {
            if selected.len() >= MAX_HOT_RUNS || total_bytes >= max_hot_bytes {
                break;
            }
            if run.offset >= exe_size || run.len == 0 {
                continue;
            }
            let clamped = u64::from(run.len)
                .min(exe_size - run.offset)
                .min(max_hot_bytes - total_bytes);
            if let Ok(len32) = u32::try_from(clamped)
                && len32 > 0
            {
                selected.push(HotRun {
                    offset: run.offset,
                    len: len32,
                });
                total_bytes += u64::from(len32);
            }
        }
        if selected.len() >= MAX_HOT_RUNS || total_bytes >= max_hot_bytes {
            break;
        }
    }
    selected.sort_by_key(|r| (r.offset, r.len));
    (selected, total_bytes)
}

#[cfg(unix)]
fn write_atomic_0600(out_path: &Path, payload: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;

    let parent = out_path.parent().unwrap_or_else(|| Path::new("/"));
    let name = out_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("hot-pages.v1");
    let pending = parent.join(format!("{name}.pending.{}", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&pending)?;
    file.write_all(payload)?;
    drop(file);
    if let Err(err) = fs::rename(&pending, out_path) {
        let _ = fs::remove_file(&pending);
        return Err(err);
    }
    Ok(())
}

/// Record resident startup pages of the current running process's executable
/// into `out_path` using `/proc/self/maps` + `mincore(2)` with `r-xp` `.text`
/// priority and cold-start warm-cache rejection.
///
/// If `expected_exe` is `Some`, recording only runs when `/proc/self/exe`
/// canonicalizes to `expected_exe` (preventing recording against `/mnt/us`
/// fallback launches when an ext3 mirror is expected).
#[cfg(target_os = "linux")]
pub fn record_current_exe(
    out_path: &Path,
    expected_exe: Option<&Path>,
    config: &RecordConfig,
) -> io::Result<RecordOutcome> {
    let exe = fs::canonicalize(std::env::current_exe()?)?;
    if let Some(expected) = expected_exe {
        let expected_canon = fs::canonicalize(expected)?;
        if exe != expected_canon {
            return Ok(RecordOutcome::SkippedNoResidentPages);
        }
    }
    let stamp = FileStamp::from_path(&exe)?;
    let existing_flags = fs::read(out_path)
        .ok()
        .and_then(|bytes| decode(&bytes, Some(&stamp), config.fat32_tolerant))
        .map(|parsed| parsed.flags);
    let Some((effective_flags, merge_gap)) = resolve_record_plan(existing_flags, config) else {
        return Ok(RecordOutcome::SkippedAlreadyCovered);
    };

    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if page_size <= 0 {
        return Err(io::Error::other("invalid system page size"));
    }
    let page_size = page_size as usize;

    let maps = fs::read_to_string("/proc/self/maps")?;
    let exe_str = exe.to_string_lossy();
    let regions = parse_proc_maps_for_path(&maps, exe_str.as_ref());
    if regions.is_empty() {
        return Ok(RecordOutcome::SkippedNoResidentPages);
    }

    let mut total_resident_pages = 0usize;
    let mut total_mapped_pages = 0usize;
    let mut bucket_runs: Vec<Vec<HotRun>> = Vec::with_capacity(regions.len());
    for region in &regions {
        let map_len = region.end - region.start;
        let num_pages = map_len.div_ceil(page_size);
        let mut resident = vec![0u8; num_pages];
        // SAFETY: `region.start..region.end` is a live readable mapping of our
        // own executable from `/proc/self/maps`, and `resident` has at least
        // `ceil(map_len / page_size)` entries.
        let rc = unsafe {
            libc::mincore(
                region.start as *mut libc::c_void,
                map_len,
                resident.as_mut_ptr(),
            )
        };
        if rc != 0 {
            continue;
        }
        total_mapped_pages += num_pages;
        total_resident_pages += resident.iter().filter(|&&b| (b & 1) != 0).count();
        let runs = runs_from_resident_bitmap(
            &resident,
            region.file_offset,
            page_size as u64,
            stamp.size,
            merge_gap,
        );
        if !runs.is_empty() {
            bucket_runs.push(runs);
        }
    }

    if total_resident_pages == 0 {
        return Ok(RecordOutcome::SkippedNoResidentPages);
    }
    if exceeds_cold_resident_gate(total_resident_pages, total_mapped_pages, config) {
        return Ok(RecordOutcome::SkippedWarmCache {
            resident_pages: total_resident_pages,
        });
    }

    let (selected, total_bytes) = select_prioritized_runs(&bucket_runs, config.max_hot_bytes, stamp.size);
    if selected.is_empty() {
        return Ok(RecordOutcome::SkippedNoResidentPages);
    }
    let payload = encode(stamp, effective_flags, &selected);
    write_atomic_0600(out_path, &payload)?;
    Ok(RecordOutcome::Recorded {
        runs: selected.len(),
        total_bytes,
        flags: effective_flags,
    })
}

#[cfg(not(target_os = "linux"))]
pub fn record_current_exe(
    _out_path: &Path,
    _expected_exe: Option<&Path>,
    _config: &RecordConfig,
) -> io::Result<RecordOutcome> {
    Ok(RecordOutcome::SkippedUnsupportedPlatform)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_roundtrip_and_fat32_mtime_tolerance() {
        let stamp = FileStamp {
            size: 16 * 1024 * 1024,
            mtime_sec: 1_796_479_892,
            mtime_nsec: 123_456_789,
        };
        let runs = vec![
            HotRun {
                offset: 0x20000,
                len: 0x4000,
            },
            HotRun {
                offset: 0x1000,
                len: 0x3000,
            },
        ];
        let bytes = encode(stamp, 0b11, &runs);
        assert_eq!(bytes.len(), HOT_HEADER_BYTES + 2 * HOT_RUN_BYTES);

        // Exact match succeeds.
        let parsed = decode(&bytes, Some(&stamp), false).unwrap();
        assert_eq!(parsed.flags, 0b11);
        assert_eq!(
            parsed.runs,
            vec![
                HotRun {
                    offset: 0x1000,
                    len: 0x3000
                },
                HotRun {
                    offset: 0x20000,
                    len: 0x4000
                },
            ]
        );

        // FAT32 +/- 2s quantization succeeds only when fat32_tolerant is true.
        let shifted = FileStamp {
            size: stamp.size,
            mtime_sec: stamp.mtime_sec - 2,
            mtime_nsec: 0,
        };
        assert!(decode(&bytes, Some(&shifted), false).is_none());
        assert!(decode(&bytes, Some(&shifted), true).is_some());

        // Shift > 2s is rejected even with fat32_tolerant.
        let too_old = FileStamp {
            size: stamp.size,
            mtime_sec: stamp.mtime_sec - 3,
            mtime_nsec: 0,
        };
        assert!(decode(&bytes, Some(&too_old), true).is_none());
    }

    #[test]
    fn maps_parser_prioritizes_exec_text_ahead_of_low_rodata() {
        let maps = "\
00010000-00710000 r--p 00000000 b3:03 101 /var/local/app/bin
00720000-01200000 r-xp 00710000 b3:03 101 /var/local/app/bin
01210000-01240000 rw-p 011f0000 b3:03 101 /var/local/app/bin
7f000000-7f010000 r-xp 00000000 b3:03 202 /lib/libc.so
";
        let regions = parse_proc_maps_for_path(maps, "/var/local/app/bin");
        assert_eq!(regions.len(), 3);
        assert_eq!(regions[0].priority, SegmentPriority::ExecText);
        assert_eq!(regions[0].file_offset, 0x0071_0000);
        assert_eq!(regions[1].priority, SegmentPriority::ReadOnly);
        assert_eq!(regions[1].file_offset, 0x0000_0000);
        assert_eq!(regions[2].priority, SegmentPriority::OtherRead);
    }

    #[test]
    fn budget_truncation_keeps_text_runs_before_rodata() {
        let text_bucket = vec![HotRun {
            offset: 0x700_000,
            len: 4 * 1024 * 1024,
        }];
        let rodata_bucket = vec![HotRun {
            offset: 0x0,
            len: 6 * 1024 * 1024,
        }];
        // Total budget 6 MiB: must keep all 4 MiB of .text and only 2 MiB of .rodata,
        // sorted ascending by offset in output.
        let (selected, total) =
            select_prioritized_runs(&[text_bucket, rodata_bucket], 6 * 1024 * 1024, 16 * 1024 * 1024);
        assert_eq!(total, 6 * 1024 * 1024);
        assert_eq!(
            selected,
            vec![
                HotRun {
                    offset: 0x0,
                    len: 2 * 1024 * 1024
                },
                HotRun {
                    offset: 0x700_000,
                    len: 4 * 1024 * 1024
                },
            ]
        );
    }

    #[test]
    fn resolve_record_plan_prevents_warm_overwrite_and_allows_flag_upgrade() {
        let cfg = RecordConfig {
            requested_flags: 0b01,
            ..RecordConfig::default()
        };
        assert_eq!(resolve_record_plan(None, &cfg), Some((0b01, DEFAULT_RECORD_MERGE_GAP)));
        assert_eq!(resolve_record_plan(Some(0b01), &cfg), None);
        assert_eq!(resolve_record_plan(Some(0b11), &cfg), None);

        let cjk_cfg = RecordConfig {
            requested_flags: 0b10,
            ..RecordConfig::default()
        };
        assert_eq!(resolve_record_plan(Some(0b01), &cjk_cfg), Some((0b11, 0)));
    }

    #[test]
    fn read_time_coalescing_merges_gaps_within_threshold_and_caps_bytes() {
        let runs = vec![
            HotRun { offset: 0x0, len: 0x4000 },
            HotRun { offset: 0xC000, len: 0x4000 }, // gap = 0x8000 (32 KiB) -> merged
            HotRun { offset: 0x20000, len: 0x4000 }, // gap = 0x10000 (64 KiB) -> separate
        ];
        let coalesced = coalesce_runs(runs, 32 * 1024, 12 * 1024 * 1024);
        assert_eq!(coalesced, vec![(0x0, 0x10000), (0x20000, 0x4000)]);
    }

    #[test]
    fn warm_cache_ratio_gate_rejects_nearly_full_binary_regardless_of_size() {
        let def = RecordConfig::default();
        assert_eq!(def.max_cold_resident_ratio_pct, DEFAULT_MAX_COLD_RESIDENT_RATIO_PCT);

        // Lean 6.45 MiB binary (~1650 pages): warm 100% resident must be rejected
        // even though 1650 < DEFAULT_MAX_COLD_RESIDENT_PAGES (3072).
        assert!(exceeds_cold_resident_gate(1650, 1650, &def));
        // Real cold startup (~55.3% resident = 913 / 1650 pages) must pass.
        assert!(!exceeds_cold_resident_gate(913, 1650, &def));

        // Exact 85% boundary.
        assert!(exceeds_cold_resident_gate(850, 1000, &def));
        assert!(!exceeds_cold_resident_gate(849, 1000, &def));

        // Absolute cap still triggers for very large binaries even below 85%.
        assert!(exceeds_cold_resident_gate(3073, 10_000, &def));

        // Explicit opt-outs disable ratio gating for tests.
        let no_ratio = RecordConfig {
            max_cold_resident_ratio_pct: 100,
            ..def
        };
        assert!(!exceeds_cold_resident_gate(1650, 1650, &no_ratio));
        let unlimited = RecordConfig {
            max_cold_resident_pages: usize::MAX,
            ..def
        };
        assert!(!exceeds_cold_resident_gate(1650, 1650, &unlimited));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn record_current_exe_writes_khot0001_skips_repeat_and_upgrades_flags() {
        let out = std::env::temp_dir().join(format!(
            "kindle-hot-pages-live-{}.v1",
            std::process::id()
        ));
        let _ = fs::remove_file(&out);

        let cfg = RecordConfig {
            requested_flags: 0b01,
            max_cold_resident_ratio_pct: 100,
            ..RecordConfig::default()
        };
        let first = record_current_exe(&out, None, &cfg).unwrap();
        match first {
            RecordOutcome::Recorded { runs, total_bytes, flags } => {
                assert!(runs > 0);
                assert!(total_bytes > 0);
                assert_eq!(flags, 0b01);
            }
            other => panic!("expected Recorded on fresh output, got {other:?}"),
        }

        // Repeating with the same flags must skip overwriting.
        assert_eq!(
            record_current_exe(&out, None, &cfg).unwrap(),
            RecordOutcome::SkippedAlreadyCovered
        );

        // Requesting a new flag bit upgrades flags to 0b11.
        let upgrade_cfg = RecordConfig {
            requested_flags: 0b10,
            max_cold_resident_ratio_pct: 100,
            ..RecordConfig::default()
        };
        match record_current_exe(&out, None, &upgrade_cfg).unwrap() {
            RecordOutcome::Recorded { flags, .. } => assert_eq!(flags, 0b11),
            other => panic!("expected Recorded upgrade, got {other:?}"),
        }

        let raw = fs::read(&out).unwrap();
        let exe_stamp = FileStamp::from_path(&fs::canonicalize(std::env::current_exe().unwrap()).unwrap()).unwrap();
        let decoded = decode(&raw, Some(&exe_stamp), true).unwrap();
        assert_eq!(decoded.flags, 0b11);
        assert!(!decoded.runs.is_empty());

        let _ = fs::remove_file(&out);
    }

    #[test]
    fn golden_wire_vector_matches_c_decoder_layout() {
        let stamp = FileStamp {
            size: 0x0010_0000,
            mtime_sec: 1_796_479_892,
            mtime_nsec: 555_000_000,
        };
        let bytes = encode(
            stamp,
            0x03,
            &[
                HotRun { offset: 0x1000, len: 0x3000 },
                HotRun { offset: 0x20000, len: 0x4000 },
            ],
        );
        assert_eq!(bytes.len(), 64);
        assert_eq!(&bytes[0..8], b"KHOT0001");
        assert_eq!(bytes[32], 0x03);
        assert_eq!(&bytes[33..36], &[0, 0, 0]);
        assert_eq!(u32::from_le_bytes(bytes[36..40].try_into().unwrap()), 2);
        assert_eq!(u64::from_le_bytes(bytes[40..48].try_into().unwrap()), 0x1000);
        assert_eq!(u32::from_le_bytes(bytes[48..52].try_into().unwrap()), 0x3000);
        assert_eq!(u64::from_le_bytes(bytes[52..60].try_into().unwrap()), 0x20000);
        assert_eq!(u32::from_le_bytes(bytes[60..64].try_into().unwrap()), 0x4000);
    }
}
