#define _GNU_SOURCE
#include "../kindle_supervisor.h"

#include <assert.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static void test_sleep_cycle_machine(void) {
    struct kindle_sup_sleep_cycle sc;
    kindle_sup_sleep_init(&sc, 7000, 5000);
    assert(sc.phase == KINDLE_SUP_SLEEP_RUNNING);

    assert(kindle_sup_sleep_begin_suspend(&sc, 1000));
    assert(sc.cycle == 1);
    assert(!kindle_sup_sleep_begin_suspend(&sc, 1010));
    assert(!kindle_sup_sleep_ack_suspend(&sc, 99, true));

    /* Early wake during suspending queues wake without breaking state. */
    assert(kindle_sup_sleep_request_resume(&sc, 1200));
    assert(sc.wake_queued);
    assert(kindle_sup_sleep_ack_suspend(&sc, 1, true));
    assert(sc.phase == KINDLE_SUP_SLEEP_SUSPENDED && sc.cover_presented);

    assert(kindle_sup_sleep_request_resume(&sc, 1300));
    assert(sc.phase == KINDLE_SUP_SLEEP_RESUMING && !sc.wake_queued);
    assert(!kindle_sup_sleep_ack_resume(&sc, 2));
    assert(kindle_sup_sleep_ack_resume(&sc, 1));
    assert(sc.phase == KINDLE_SUP_SLEEP_RUNNING);

    /* Timeout transitions into FAILED. */
    assert(kindle_sup_sleep_begin_suspend(&sc, 2000));
    assert(sc.cycle == 2);
    assert(!kindle_sup_sleep_check_timeout(&sc, 8999));
    assert(kindle_sup_sleep_check_timeout(&sc, 9000));
    assert(sc.phase == KINDLE_SUP_SLEEP_FAILED);
}

static void test_prepare_executable_mirror(void) {
    char tmpl[] = "/tmp/kindle-sup-test.XXXXXX";
    char *dir = mkdtemp(tmpl);
    assert(dir != NULL);

    char src[PATH_MAX], cache_dir[PATH_MAX];
    assert(kindle_join_path(src, dir, "demo-app"));
    assert(kindle_join_path(cache_dir, dir, "cache"));

    int fd = open(src, O_WRONLY | O_CREAT | O_TRUNC, 0755);
    assert(fd >= 0);
    const char *payload = "#!/bin/sh\nexit 0\n";
    assert(kindle_write_all_fd(fd, payload, strlen(payload)));
    close(fd);

    struct kindle_sup_mirror_config cfg = {
        .src_exe = src,
        .cache_dir = cache_dir,
        .cache_leaf = "demo-app",
        .data_dir = dir,
        .hot_pages_leaf = "hot-pages.v1",
        .min_free_bytes = 1024,
        .enable_readahead = true,
    };
    struct kindle_sup_mirror_result res;
    assert(kindle_sup_prepare_executable(&cfg, &res));
    assert(res.mirrored && res.copied_fresh);

    /* Second call hits mirror cache without recopying. */
    struct kindle_sup_mirror_result res2;
    assert(kindle_sup_prepare_executable(&cfg, &res2));
    assert(res2.mirrored && !res2.copied_fresh);

    /* With a valid KHOT0001 file pointing at an already-resident page,
     * mincore(2) filtering skips redundant pread() copies on Linux. */
    struct kindle_hp_stamp cached_stamp;
    assert(kindle_hp_stat_file(res2.exec_path, &cached_stamp));
    char hp_path[PATH_MAX];
    assert(kindle_join_path(hp_path, dir, "hot-pages.v1"));
    int hfd = open(hp_path, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    assert(hfd >= 0);
    uint8_t krec[KINDLE_HP_HEADER_BYTES + KINDLE_HP_RUN_BYTES];
    memset(krec, 0, sizeof(krec));
    memcpy(krec, KINDLE_HP_MAGIC, 8);
    uint64_t sz = cached_stamp.size;
    uint64_t ms = (uint64_t)cached_stamp.mtime_sec;
    uint64_t mn = (uint64_t)cached_stamp.mtime_nsec;
    for (int i = 0; i < 8; ++i) {
        krec[8 + i] = (uint8_t)((sz >> (i * 8)) & 0xFFU);
        krec[16 + i] = (uint8_t)((ms >> (i * 8)) & 0xFFU);
        krec[24 + i] = (uint8_t)((mn >> (i * 8)) & 0xFFU);
    }
    krec[36] = 1; /* run_count = 1 */
    uint32_t run_len = (uint32_t)sz;
    for (int i = 0; i < 4; ++i) {
        krec[KINDLE_HP_HEADER_BYTES + 8 + i] = (uint8_t)((run_len >> (i * 8)) & 0xFFU);
    }
    assert(kindle_write_all_fd(hfd, krec, sizeof(krec)));
    close(hfd);

    struct kindle_sup_mirror_result res3;
    assert(kindle_sup_prepare_executable(&cfg, &res3));
    assert(res3.mirrored && !res3.copied_fresh);
#if defined(__linux__)
    assert(res3.hot_runs_loaded == 0 && res3.hot_bytes_read == 0);
#endif

    unlink(hp_path);
    char cached_bin[PATH_MAX];
    if (kindle_join_path(cached_bin, cache_dir, "demo-app")) unlink(cached_bin);
    rmdir(cache_dir);
    unlink(src);
    rmdir(dir);
}

int main(void) {
    test_sleep_cycle_machine();
    test_prepare_executable_mirror();
    printf("test_supervisor: PASS\n");
    return 0;
}
