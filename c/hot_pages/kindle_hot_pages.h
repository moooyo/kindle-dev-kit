/* Shared static C11 KHOT0001 hot-pages prefetcher, FAT32-tolerant ext3 mirror,
 * and Kindle `/mnt/us` FUSE helpers.
 *
 * Binary format matches `crates/kindle-hot-pages/src/lib.rs` byte-for-byte.
 */
#ifndef KINDLE_HOT_PAGES_H
#define KINDLE_HOT_PAGES_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <sys/types.h>

#ifdef __cplusplus
extern "C" {
#endif

#define KINDLE_HP_MAGIC "KHOT0001"
#define KINDLE_HP_HEADER_BYTES 40U
#define KINDLE_HP_RUN_BYTES 12U
#define KINDLE_HP_MAX_RUNS 4096U
#define KINDLE_HP_DEFAULT_COALESCE_GAP (32U * 1024U)
#define KINDLE_HP_DEFAULT_MAX_BYTES (12U * 1024U * 1024U)
#define KINDLE_HP_DEFAULT_CHUNK_BYTES (512U * 1024U)
#define KINDLE_HP_FAT32_MTIME_TOLERANCE_SEC 2

struct kindle_hp_stamp {
    uint64_t size;
    int64_t mtime_sec;
    int64_t mtime_nsec;
};

struct kindle_hp_header {
    struct kindle_hp_stamp stamp;
    uint8_t flags;
    uint32_t run_count;
};

struct kindle_hp_run {
    uint64_t offset;
    uint32_t len;
};

enum kindle_hp_ioprio {
    KINDLE_HP_IOPRIO_NONE = 0,
    KINDLE_HP_IOPRIO_RT0 = 1,
    KINDLE_HP_IOPRIO_BE4 = 2
};

/* Stat a regular file into `out`. Returns false if missing or non-regular. */
bool kindle_hp_stat_file(const char *path, struct kindle_hp_stamp *out);

/* Compare two file stamps; when `fat32_tolerant` is true, allows +/-2s mtime
 * quantization for files originating on Kindle's FAT32/FUSE `/mnt/us`. */
bool kindle_hp_stamp_matches(const struct kindle_hp_stamp *a,
                             const struct kindle_hp_stamp *b,
                             bool fat32_tolerant);

/* Check whether `path` is a regular file with any execute bit set using `stat()`
 * instead of `access(..., X_OK)`, which returns EACCES on Kindle's `fuse.fsp`
 * `/mnt/us` mount even for `0777` regular files. */
bool kindle_hp_is_fuse_executable(const char *path);

/* Mirror `src_path` to `dst_path` (e.g. from `/mnt/us` to `/var/local` ext3)
 * with zero-read stamp comparison, `statvfs` free-space guard, atomic pending
 * write, mtime preservation (`futimens`), and permission setting.
 * Sets `*copied_out` (if non-NULL) to true iff a copy actually occurred. */
bool kindle_hp_mirror_file(const char *src_path,
                           const char *dst_path,
                           mode_t mode,
                           uint64_t min_free_bytes,
                           bool fat32_tolerant,
                           bool *copied_out);

/* Decode a `KHOT0001` buffer into `runs_out`. If `expected_stamp` is non-NULL,
 * validates that the file stamp matches (with optional FAT32 2s tolerance). */
bool kindle_hp_decode(const uint8_t *buf,
                      size_t buf_len,
                      const struct kindle_hp_stamp *expected_stamp,
                      bool fat32_tolerant,
                      struct kindle_hp_header *header_out,
                      struct kindle_hp_run *runs_out,
                      size_t max_runs,
                      size_t *run_count_out);

/* Load and decode a `KHOT0001` file from disk. */
bool kindle_hp_load_file(const char *path,
                         const struct kindle_hp_stamp *expected_stamp,
                         bool fat32_tolerant,
                         struct kindle_hp_header *header_out,
                         struct kindle_hp_run *runs_out,
                         size_t max_runs,
                         size_t *run_count_out);

/* Sort `runs` ascending by offset, coalesce gaps `<= merge_gap_bytes` in-place,
 * and cap cumulative bytes at `max_total_bytes`. Returns the new run count. */
size_t kindle_hp_coalesce_runs(struct kindle_hp_run *runs,
                               size_t count,
                               uint64_t merge_gap_bytes,
                               uint64_t max_total_bytes);

/* Filter `runs` on Linux via `mincore(2)` so only non-resident byte ranges
 * remain. On non-Linux systems copies `runs` unchanged. Returns output count. */
size_t kindle_hp_filter_non_resident(const char *path,
                                     const struct kindle_hp_run *runs,
                                     size_t count,
                                     struct kindle_hp_run *out_runs,
                                     size_t max_out);

/* Best-effort Linux `ioprio_set` helper (RT/0, BE/4, or NONE reset before exec). */
void kindle_hp_set_ioprio(enum kindle_hp_ioprio prio);

/* Sequentially `pread(2)` every run in `runs` using `chunk_bytes` bursts
 * (defaults to 512 KiB when 0). Returns total bytes read. */
uint64_t kindle_hp_pread_runs(const char *path,
                              const struct kindle_hp_run *runs,
                              size_t count,
                              size_t chunk_bytes);

/* Convenience helper to sequentially warm `[0, min(file_size, max_bytes))` of
 * auxiliary startup files (helper binary, SQLite DB, glyph cache). */
uint64_t kindle_hp_prefetch_prefix(const char *path,
                                   uint64_t max_bytes,
                                   size_t chunk_bytes,
                                   bool skip_resident);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_HOT_PAGES_H */
