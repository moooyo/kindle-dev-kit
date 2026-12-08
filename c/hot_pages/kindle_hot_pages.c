#define _GNU_SOURCE
#include "kindle_hot_pages.h"

#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static uint32_t read_le32(const uint8_t *p) {
    return (uint32_t)p[0] |
           ((uint32_t)p[1] << 8) |
           ((uint32_t)p[2] << 16) |
           ((uint32_t)p[3] << 24);
}

static uint64_t read_le64(const uint8_t *p) {
    return (uint64_t)read_le32(p) | ((uint64_t)read_le32(p + 4) << 32);
}

static bool write_all_fd(int fd, const uint8_t *buf, size_t len) {
    while (len > 0) {
        ssize_t n = write(fd, buf, len);
        if (n < 0) {
            if (errno == EINTR) continue;
            return false;
        }
        if (n == 0) return false;
        buf += (size_t)n;
        len -= (size_t)n;
    }
    return true;
}

bool kindle_hp_stat_file(const char *path, struct kindle_hp_stamp *out) {
    if (!path || !out) return false;
    struct stat st;
    if (stat(path, &st) != 0 || !S_ISREG(st.st_mode) || st.st_size < 0) return false;
    out->size = (uint64_t)st.st_size;
#if defined(__APPLE__)
    out->mtime_sec = (int64_t)st.st_mtimespec.tv_sec;
    out->mtime_nsec = (int64_t)st.st_mtimespec.tv_nsec;
#else
    out->mtime_sec = (int64_t)st.st_mtim.tv_sec;
    out->mtime_nsec = (int64_t)st.st_mtim.tv_nsec;
#endif
    return true;
}

bool kindle_hp_stamp_matches(const struct kindle_hp_stamp *a,
                             const struct kindle_hp_stamp *b,
                             bool fat32_tolerant) {
    if (!a || !b) return false;
    if (a->size != b->size) return false;
    if (fat32_tolerant) {
        int64_t diff = a->mtime_sec >= b->mtime_sec
                           ? (a->mtime_sec - b->mtime_sec)
                           : (b->mtime_sec - a->mtime_sec);
        return diff <= KINDLE_HP_FAT32_MTIME_TOLERANCE_SEC;
    }
    return a->mtime_sec == b->mtime_sec && a->mtime_nsec == b->mtime_nsec;
}

bool kindle_hp_is_fuse_executable(const char *path) {
    if (!path || !*path) return false;
    struct stat st;
    if (stat(path, &st) != 0) return false;
    return S_ISREG(st.st_mode) && ((st.st_mode & 0111) != 0);
}

static bool parent_dir_of(const char *path, char *out, size_t out_cap) {
    const char *slash = strrchr(path, '/');
    if (!slash) {
        if (out_cap < 2) return false;
        out[0] = '.';
        out[1] = '\0';
        return true;
    }
    size_t len = (slash == path) ? 1U : (size_t)(slash - path);
    if (len + 1 > out_cap) return false;
    memcpy(out, path, len);
    out[len] = '\0';
    return true;
}

bool kindle_hp_mirror_file(const char *src_path,
                           const char *dst_path,
                           mode_t mode,
                           uint64_t min_free_bytes,
                           bool fat32_tolerant,
                           bool *copied_out) {
    if (copied_out) *copied_out = false;
    if (!src_path || !dst_path) return false;

    struct kindle_hp_stamp src_stamp;
    if (!kindle_hp_stat_file(src_path, &src_stamp)) return false;

    struct kindle_hp_stamp dst_stamp;
    if (kindle_hp_stat_file(dst_path, &dst_stamp) &&
        kindle_hp_stamp_matches(&src_stamp, &dst_stamp, fat32_tolerant)) {
        return true;
    }

    char parent[PATH_MAX];
    if (!parent_dir_of(dst_path, parent, sizeof(parent))) return false;

    if (min_free_bytes > 0) {
        struct statvfs vfs;
        if (statvfs(parent, &vfs) != 0) return false;
        uint64_t avail = (uint64_t)vfs.f_bavail * (uint64_t)vfs.f_frsize;
        uint64_t need = src_stamp.size + min_free_bytes;
        if (need < src_stamp.size || avail < need) return false;
    }

    char pending[PATH_MAX];
    int n = snprintf(pending, sizeof(pending), "%s.pending.%ld", dst_path, (long)getpid());
    if (n <= 0 || (size_t)n >= sizeof(pending)) return false;

    int in_fd = open(src_path, O_RDONLY | O_CLOEXEC);
    if (in_fd < 0) return false;

    int out_fd = open(pending, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0600);
    if (out_fd < 0) {
        close(in_fd);
        return false;
    }

    uint8_t *buf = (uint8_t *)malloc(KINDLE_HP_DEFAULT_CHUNK_BYTES);
    if (!buf) {
        close(out_fd);
        close(in_fd);
        unlink(pending);
        return false;
    }

    bool ok = true;
    for (;;) {
        ssize_t got = read(in_fd, buf, KINDLE_HP_DEFAULT_CHUNK_BYTES);
        if (got < 0) {
            if (errno == EINTR) continue;
            ok = false;
            break;
        }
        if (got == 0) break;
        if (!write_all_fd(out_fd, buf, (size_t)got)) {
            ok = false;
            break;
        }
    }
    free(buf);
    close(in_fd);

    if (ok) {
        if (fchmod(out_fd, mode) != 0) ok = false;
    }
    if (ok) {
        struct timespec times[2];
        times[0].tv_sec = (time_t)src_stamp.mtime_sec;
        times[0].tv_nsec = (long)src_stamp.mtime_nsec;
        times[1].tv_sec = (time_t)src_stamp.mtime_sec;
        times[1].tv_nsec = (long)src_stamp.mtime_nsec;
        if (futimens(out_fd, times) != 0) ok = false;
    }
    if (close(out_fd) != 0) ok = false;

    if (!ok || rename(pending, dst_path) != 0) {
        unlink(pending);
        return false;
    }
    if (copied_out) *copied_out = true;
    return true;
}

bool kindle_hp_decode(const uint8_t *buf,
                      size_t buf_len,
                      const struct kindle_hp_stamp *expected_stamp,
                      bool fat32_tolerant,
                      struct kindle_hp_header *header_out,
                      struct kindle_hp_run *runs_out,
                      size_t max_runs,
                      size_t *run_count_out) {
    if (!buf || !runs_out || !run_count_out) return false;
    *run_count_out = 0;
    if (buf_len < KINDLE_HP_HEADER_BYTES) return false;
    if (memcmp(buf, KINDLE_HP_MAGIC, 8) != 0) return false;
    if (buf[33] != 0 || buf[34] != 0 || buf[35] != 0) return false;

    struct kindle_hp_header hdr;
    hdr.stamp.size = read_le64(buf + 8);
    hdr.stamp.mtime_sec = (int64_t)read_le64(buf + 16);
    hdr.stamp.mtime_nsec = (int64_t)read_le64(buf + 24);
    hdr.flags = buf[32];
    hdr.run_count = read_le32(buf + 36);

    if (hdr.run_count == 0 || hdr.run_count > KINDLE_HP_MAX_RUNS) return false;
    if (buf_len != (size_t)KINDLE_HP_HEADER_BYTES + (size_t)hdr.run_count * KINDLE_HP_RUN_BYTES) {
        return false;
    }
    if (expected_stamp && !kindle_hp_stamp_matches(&hdr.stamp, expected_stamp, fat32_tolerant)) {
        return false;
    }

    size_t out_n = 0;
    size_t pos = KINDLE_HP_HEADER_BYTES;
    for (uint32_t i = 0; i < hdr.run_count && out_n < max_runs; ++i) {
        uint64_t offset = read_le64(buf + pos);
        uint32_t len = read_le32(buf + pos + 8);
        pos += KINDLE_HP_RUN_BYTES;
        if (len == 0 || offset >= hdr.stamp.size) continue;
        uint64_t rem = hdr.stamp.size - offset;
        uint32_t clamped = rem < (uint64_t)len ? (uint32_t)rem : len;
        if (clamped > 0) {
            runs_out[out_n].offset = offset;
            runs_out[out_n].len = clamped;
            out_n++;
        }
    }
    if (out_n == 0) return false;
    if (header_out) *header_out = hdr;
    *run_count_out = out_n;
    return true;
}

bool kindle_hp_load_file(const char *path,
                         const struct kindle_hp_stamp *expected_stamp,
                         bool fat32_tolerant,
                         struct kindle_hp_header *header_out,
                         struct kindle_hp_run *runs_out,
                         size_t max_runs,
                         size_t *run_count_out) {
    if (!path || !runs_out || !run_count_out) return false;
    *run_count_out = 0;
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return false;

    struct stat st;
    if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode) || st.st_size < (off_t)KINDLE_HP_HEADER_BYTES) {
        close(fd);
        return false;
    }
    size_t max_file = KINDLE_HP_HEADER_BYTES + (size_t)KINDLE_HP_MAX_RUNS * KINDLE_HP_RUN_BYTES;
    if ((uint64_t)st.st_size > max_file) {
        close(fd);
        return false;
    }
    size_t fsize = (size_t)st.st_size;
    uint8_t *buf = (uint8_t *)malloc(fsize);
    if (!buf) {
        close(fd);
        return false;
    }
    size_t got = 0;
    bool ok = true;
    while (got < fsize) {
        ssize_t n = read(fd, buf + got, fsize - got);
        if (n < 0) {
            if (errno == EINTR) continue;
            ok = false;
            break;
        }
        if (n == 0) {
            ok = false;
            break;
        }
        got += (size_t)n;
    }
    close(fd);
    if (ok) {
        ok = kindle_hp_decode(buf, fsize, expected_stamp, fat32_tolerant,
                              header_out, runs_out, max_runs, run_count_out);
    }
    free(buf);
    return ok;
}

static int compare_runs(const void *a, const void *b) {
    const struct kindle_hp_run *ra = (const struct kindle_hp_run *)a;
    const struct kindle_hp_run *rb = (const struct kindle_hp_run *)b;
    if (ra->offset < rb->offset) return -1;
    if (ra->offset > rb->offset) return 1;
    if (ra->len < rb->len) return -1;
    if (ra->len > rb->len) return 1;
    return 0;
}

size_t kindle_hp_coalesce_runs(struct kindle_hp_run *runs,
                               size_t count,
                               uint64_t merge_gap_bytes,
                               uint64_t max_total_bytes) {
    if (!runs || count == 0 || max_total_bytes == 0) return 0;
    qsort(runs, count, sizeof(struct kindle_hp_run), compare_runs);

    size_t out = 0;
    for (size_t i = 0; i < count; ++i) {
        if (runs[i].len == 0) continue;
        uint64_t start = runs[i].offset;
        uint64_t end = start + (uint64_t)runs[i].len;
        if (end < start) continue;
        if (out > 0) {
            uint64_t prev_start = runs[out - 1].offset;
            uint64_t prev_end = prev_start + (uint64_t)runs[out - 1].len;
            uint64_t limit = prev_end + merge_gap_bytes;
            if (limit < prev_end) limit = UINT64_MAX;
            if (start <= limit) {
                uint64_t new_end = end > prev_end ? end : prev_end;
                uint64_t new_len = new_end - prev_start;
                if (new_len <= UINT32_MAX) {
                    runs[out - 1].len = (uint32_t)new_len;
                    continue;
                }
            }
        }
        runs[out++] = runs[i];
    }

    uint64_t budget = max_total_bytes;
    size_t bounded = 0;
    for (size_t i = 0; i < out && budget > 0; ++i) {
        uint64_t take = (uint64_t)runs[i].len < budget ? (uint64_t)runs[i].len : budget;
        if (take > 0) {
            runs[bounded].offset = runs[i].offset;
            runs[bounded].len = (uint32_t)take;
            bounded++;
            budget -= take;
        }
    }
    return bounded;
}

size_t kindle_hp_filter_non_resident(const char *path,
                                     const struct kindle_hp_run *runs,
                                     size_t count,
                                     struct kindle_hp_run *out_runs,
                                     size_t max_out) {
    if (!path || !runs || count == 0 || !out_runs || max_out == 0) return 0;
#if !defined(__linux__)
    size_t n = count < max_out ? count : max_out;
    memcpy(out_runs, runs, n * sizeof(struct kindle_hp_run));
    return n;
#else
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return 0;
    struct stat st;
    if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode) || st.st_size <= 0) {
        close(fd);
        return 0;
    }
    uint64_t file_len = (uint64_t)st.st_size;
    long ps = sysconf(_SC_PAGESIZE);
    if (ps <= 0) {
        close(fd);
        size_t n = count < max_out ? count : max_out;
        memcpy(out_runs, runs, n * sizeof(struct kindle_hp_run));
        return n;
    }
    uint64_t page_size = (uint64_t)ps;
    uint64_t page_mask = ~(page_size - 1U);

    uint64_t min_map_start = UINT64_MAX;
    uint64_t max_end = 0;
    bool has_valid = false;
    for (size_t i = 0; i < count; ++i) {
        uint64_t start = runs[i].offset;
        uint64_t len = (uint64_t)runs[i].len;
        if (start >= file_len || len == 0) continue;
        uint64_t end = start + len;
        if (end < start || end > file_len) end = file_len;
        if (end <= start) continue;
        uint64_t map_start = start & page_mask;
        if (!has_valid || map_start < min_map_start) min_map_start = map_start;
        if (!has_valid || end > max_end) max_end = end;
        has_valid = true;
    }
    if (!has_valid) {
        close(fd);
        return 0;
    }

    uint64_t total_map_len = max_end - min_map_start;
    uint64_t total_pages_u64 = total_map_len > 0 ? ((total_map_len - 1U) / page_size + 1U) : 0;
    bool map_ok = (total_map_len > 0) &&
                  ((uint64_t)(size_t)total_map_len == total_map_len) &&
                  ((uint64_t)(size_t)total_pages_u64 == total_pages_u64) &&
                  ((off_t)min_map_start >= 0) &&
                  ((uint64_t)(off_t)min_map_start == min_map_start);

    unsigned char *vec = NULL;
    if (map_ok) {
        void *addr = mmap(NULL, (size_t)total_map_len, PROT_READ, MAP_SHARED, fd,
                          (off_t)min_map_start);
        if (addr != MAP_FAILED) {
            vec = (unsigned char *)calloc((size_t)total_pages_u64, 1);
            int rc = -1;
            if (vec) {
                rc = mincore(addr, (size_t)total_map_len, vec);
            }
            munmap(addr, (size_t)total_map_len);
            if (rc != 0) {
                free(vec);
                vec = NULL;
            }
        }
    }
    close(fd);

    size_t out_n = 0;
    if (!vec) {
        for (size_t i = 0; i < count && out_n < max_out; ++i) {
            uint64_t start = runs[i].offset;
            uint64_t len = (uint64_t)runs[i].len;
            if (start >= file_len || len == 0) continue;
            out_runs[out_n++] = runs[i];
        }
        return out_n;
    }

    for (size_t i = 0; i < count && out_n < max_out; ++i) {
        uint64_t start = runs[i].offset;
        uint64_t len = (uint64_t)runs[i].len;
        if (start >= file_len || len == 0) continue;
        uint64_t end = start + len;
        if (end < start || end > file_len) end = file_len;
        if (end <= start) continue;

        uint64_t run_map_start = start & page_mask;
        uint64_t run_map_len = end - run_map_start;
        size_t base_page = (size_t)((run_map_start - min_map_start) / page_size);
        size_t num_pages = (size_t)((run_map_len - 1U) / page_size + 1U);

        bool in_run = false;
        uint64_t run_start = 0;
        uint64_t run_len = 0;
        for (size_t p = 0; p < num_pages; ++p) {
            uint64_t page_off = run_map_start + (uint64_t)p * page_size;
            if ((vec[base_page + p] & 1U) == 0 && page_off < end) {
                uint64_t avail = end - page_off;
                uint64_t chunk = avail < page_size ? avail : page_size;
                if (!in_run) {
                    in_run = true;
                    run_start = page_off;
                    run_len = chunk;
                } else {
                    run_len += chunk;
                }
            } else if (in_run) {
                if (out_n < max_out && run_len > 0 && run_len <= UINT32_MAX) {
                    out_runs[out_n].offset = run_start;
                    out_runs[out_n].len = (uint32_t)run_len;
                    out_n++;
                }
                in_run = false;
                run_len = 0;
            }
        }
        if (in_run && out_n < max_out && run_len > 0 && run_len <= UINT32_MAX) {
            out_runs[out_n].offset = run_start;
            out_runs[out_n].len = (uint32_t)run_len;
            out_n++;
        }
    }
    free(vec);
    return out_n;
#endif
}

void kindle_hp_set_ioprio(enum kindle_hp_ioprio prio) {
#if defined(__linux__) && defined(SYS_ioprio_set)
    const long IOPRIO_WHO_PROCESS = 1;
    long val = 0;
    if (prio == KINDLE_HP_IOPRIO_RT0) {
        val = (1L << 13) | 0L;
    } else if (prio == KINDLE_HP_IOPRIO_BE4) {
        val = (2L << 13) | 4L;
    } else {
        val = 0L;
    }
    (void)syscall(SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0L, val);
#else
    (void)prio;
#endif
}

uint64_t kindle_hp_pread_runs(const char *path,
                              const struct kindle_hp_run *runs,
                              size_t count,
                              size_t chunk_bytes) {
    if (!path || !runs || count == 0) return 0;
    if (chunk_bytes == 0) chunk_bytes = KINDLE_HP_DEFAULT_CHUNK_BYTES;

    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return 0;
    uint8_t *buf = (uint8_t *)malloc(chunk_bytes);
    if (!buf) {
        close(fd);
        return 0;
    }

    uint64_t total = 0;
    for (size_t i = 0; i < count; ++i) {
        uint64_t pos = runs[i].offset;
        uint64_t rem = (uint64_t)runs[i].len;
        while (rem > 0) {
            size_t step = rem < (uint64_t)chunk_bytes ? (size_t)rem : chunk_bytes;
            ssize_t n = pread(fd, buf, step, (off_t)pos);
            if (n < 0) {
                if (errno == EINTR) continue;
                break;
            }
            if (n == 0) break;
            total += (uint64_t)n;
            pos += (uint64_t)n;
            rem -= (uint64_t)n;
        }
    }
    free(buf);
    close(fd);
    return total;
}

uint64_t kindle_hp_prefetch_prefix(const char *path,
                                   uint64_t max_bytes,
                                   size_t chunk_bytes,
                                   bool skip_resident) {
    if (!path || max_bytes == 0) return 0;
    struct kindle_hp_stamp st;
    if (!kindle_hp_stat_file(path, &st) || st.size == 0) return 0;
    uint64_t len = st.size < max_bytes ? st.size : max_bytes;
    if (len > UINT32_MAX) len = UINT32_MAX;

    struct kindle_hp_run initial = {.offset = 0, .len = (uint32_t)len};
    if (!skip_resident) {
        return kindle_hp_pread_runs(path, &initial, 1, chunk_bytes);
    }
    struct kindle_hp_run cold[64];
    size_t cold_n = kindle_hp_filter_non_resident(path, &initial, 1, cold, 64);
    if (cold_n == 0) return 0;
    cold_n = kindle_hp_coalesce_runs(cold, cold_n, KINDLE_HP_DEFAULT_COALESCE_GAP, len);
    return kindle_hp_pread_runs(path, cold, cold_n, chunk_bytes);
}
