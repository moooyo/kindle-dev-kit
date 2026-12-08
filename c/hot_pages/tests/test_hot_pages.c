#define _GNU_SOURCE
#include "../kindle_hot_pages.h"

#include <assert.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

static void put_le32(uint8_t *p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xFFU);
    p[1] = (uint8_t)((v >> 8) & 0xFFU);
    p[2] = (uint8_t)((v >> 16) & 0xFFU);
    p[3] = (uint8_t)((v >> 24) & 0xFFU);
}

static void put_le64(uint8_t *p, uint64_t v) {
    put_le32(p, (uint32_t)(v & 0xFFFFFFFFULL));
    put_le32(p + 4, (uint32_t)(v >> 32));
}

static void test_decode_and_fat32_tolerance(void) {
    uint8_t raw[KINDLE_HP_HEADER_BYTES + 2 * KINDLE_HP_RUN_BYTES];
    memset(raw, 0, sizeof(raw));
    memcpy(raw, KINDLE_HP_MAGIC, 8);
    put_le64(raw + 8, 1024ULL * 1024ULL);
    put_le64(raw + 16, 1796479892ULL);
    put_le64(raw + 24, 555000000ULL);
    raw[32] = 0x03;
    put_le32(raw + 36, 2);

    put_le64(raw + 40, 0x20000ULL);
    put_le32(raw + 48, 0x4000U);
    put_le64(raw + 52, 0x1000ULL);
    put_le32(raw + 60, 0x3000U);

    struct kindle_hp_stamp exact = {.size = 1024ULL * 1024ULL, .mtime_sec = 1796479892, .mtime_nsec = 555000000};
    struct kindle_hp_stamp fat32_shifted = {.size = 1024ULL * 1024ULL, .mtime_sec = 1796479890, .mtime_nsec = 0};
    struct kindle_hp_stamp stale = {.size = 1024ULL * 1024ULL, .mtime_sec = 1796479889, .mtime_nsec = 0};

    struct kindle_hp_header hdr;
    struct kindle_hp_run runs[8];
    size_t count = 0;

    assert(kindle_hp_decode(raw, sizeof(raw), &exact, false, &hdr, runs, 8, &count));
    assert(hdr.flags == 0x03);
    assert(count == 2);

    /* Strict match fails on 2s shift, FAT32-tolerant match succeeds. */
    assert(!kindle_hp_decode(raw, sizeof(raw), &fat32_shifted, false, &hdr, runs, 8, &count));
    assert(kindle_hp_decode(raw, sizeof(raw), &fat32_shifted, true, &hdr, runs, 8, &count));
    assert(!kindle_hp_decode(raw, sizeof(raw), &stale, true, &hdr, runs, 8, &count));

    /* Coalescing sorts ascending and merges gaps <= 32 KiB. */
    struct kindle_hp_run to_merge[3] = {
        {.offset = 0x20000, .len = 0x4000},
        {.offset = 0x00000, .len = 0x4000},
        {.offset = 0x0C000, .len = 0x4000}, /* gap 0x8000 = 32 KiB -> merges with 0x00000 */
    };
    size_t merged = kindle_hp_coalesce_runs(to_merge, 3, 32U * 1024U, 12U * 1024U * 1024U);
    assert(merged == 2);
    assert(to_merge[0].offset == 0x00000 && to_merge[0].len == 0x10000);
    assert(to_merge[1].offset == 0x20000 && to_merge[1].len == 0x4000);
}

static void test_mirror_fuse_exec_and_pread(void) {
    char dir_tmpl[] = "/tmp/kindle-hp-test-XXXXXX";
    char *dir = mkdtemp(dir_tmpl);
    assert(dir != NULL);

    char src[256], dst[256];
    snprintf(src, sizeof(src), "%s/src.bin", dir);
    snprintf(dst, sizeof(dst), "%s/dst.bin", dir);

    int fd = open(src, O_WRONLY | O_CREAT | O_TRUNC, 0644);
    assert(fd >= 0);
    uint8_t data[65536];
    memset(data, 0xA5, sizeof(data));
    assert(write(fd, data, sizeof(data)) == (ssize_t)sizeof(data));
    close(fd);

    assert(!kindle_hp_is_fuse_executable(src));
    assert(chmod(src, 0755) == 0);
    assert(kindle_hp_is_fuse_executable(src));

    bool copied = false;
    assert(kindle_hp_mirror_file(src, dst, 0755, 1024, true, &copied));
    assert(copied);

    /* Second call is a zero-copy stamp hit. */
    assert(kindle_hp_mirror_file(src, dst, 0755, 1024, true, &copied));
    assert(!copied);

    /* Shift dst mtime by 1s to simulate FAT32 quantization -> still a hit. */
    struct kindle_hp_stamp st;
    assert(kindle_hp_stat_file(src, &st));
    struct timespec ts[2] = {
        {.tv_sec = (time_t)(st.mtime_sec - 1), .tv_nsec = 0},
        {.tv_sec = (time_t)(st.mtime_sec - 1), .tv_nsec = 0},
    };
    assert(utimensat(AT_FDCWD, dst, ts, 0) == 0);
    assert(kindle_hp_mirror_file(src, dst, 0755, 1024, true, &copied));
    assert(!copied);

    struct kindle_hp_run run = {.offset = 0, .len = sizeof(data)};
    assert(kindle_hp_pread_runs(dst, &run, 1, 16384) == sizeof(data));
    assert(kindle_hp_prefetch_prefix(dst, 32768, 16384, false) == 32768);

#if defined(__linux__)
    /* Multi-run non-resident filter over a single mmap: warm pages should be filtered out,
     * and out-of-bounds / zero-length runs should be ignored safely. */
    struct kindle_hp_run multi_in[4] = {
        {.offset = 40960, .len = 8192},
        {.offset = 4096, .len = 8192},
        {.offset = 0, .len = 0},
        {.offset = sizeof(data) + 4096, .len = 4096},
    };
    struct kindle_hp_run multi_out[8];
    assert(kindle_hp_filter_non_resident(dst, multi_in, 4, multi_out, 8) == 0);

    int dfd = open(dst, O_RDONLY);
    assert(dfd >= 0);
    (void)posix_fadvise(dfd, 0, 0, POSIX_FADV_DONTNEED);
    close(dfd);
    size_t cold_n = kindle_hp_filter_non_resident(dst, multi_in, 4, multi_out, 8);
    for (size_t i = 0; i < cold_n; ++i) {
        assert(multi_out[i].len > 0);
        assert(multi_out[i].offset + (uint64_t)multi_out[i].len <= sizeof(data));
    }
#endif

    unlink(src);
    unlink(dst);
    rmdir(dir);
}

int main(void) {
    test_decode_and_fat32_tolerance();
    test_mirror_fuse_exec_and_pread();
    printf("test_hot_pages: PASS\n");
    return 0;
}
