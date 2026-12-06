#define _GNU_SOURCE
#include "kindle_supervisor.h"

#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>

#define KINDLE_SUP_DEFAULT_MIN_FREE_BYTES (16ULL * 1024ULL * 1024ULL)

bool kindle_sup_prepare_executable(const struct kindle_sup_mirror_config *cfg,
                                   struct kindle_sup_mirror_result *out) {
    if (!cfg || !out || !cfg->src_exe || !*cfg->src_exe) return false;
    memset(out, 0, sizeof(*out));
    if (snprintf(out->exec_path, sizeof(out->exec_path), "%s", cfg->src_exe) >=
        (int)sizeof(out->exec_path)) {
        return false;
    }

    if (cfg->cache_dir && *cfg->cache_dir && cfg->cache_leaf && *cfg->cache_leaf &&
        kindle_hp_is_fuse_executable(cfg->src_exe)) {
        if (kindle_mkdir_p(cfg->cache_dir, 0700)) {
            struct stat st;
            char dst[PATH_MAX];
            uint64_t min_free = cfg->min_free_bytes > 0
                                    ? cfg->min_free_bytes
                                    : KINDLE_SUP_DEFAULT_MIN_FREE_BYTES;
            bool copied = false;
            if (lstat(cfg->cache_dir, &st) == 0 && S_ISDIR(st.st_mode) &&
                kindle_join_path(dst, cfg->cache_dir, cfg->cache_leaf) &&
                kindle_hp_mirror_file(cfg->src_exe, dst, 0755, min_free, true, &copied) &&
                kindle_hp_is_fuse_executable(dst)) {
                snprintf(out->exec_path, sizeof(out->exec_path), "%s", dst);
                out->mirrored = true;
                out->copied_fresh = copied;
            }
        }
    }

    /* A freshly copied ext3 mirror is already warm in the kernel page cache,
     * so skip redundant pread() copies; for existing binaries, filter via
     * mincore(2) first so only genuinely cold runs are prefetched. */
    if (cfg->enable_readahead && !out->copied_fresh && cfg->data_dir && *cfg->data_dir) {
        struct kindle_hp_stamp exe_stamp;
        const char *leaf = (cfg->hot_pages_leaf && *cfg->hot_pages_leaf)
                               ? cfg->hot_pages_leaf
                               : "hot-pages.v1";
        char hp_path[PATH_MAX];
        struct stat hp_st;
        if (kindle_hp_stat_file(out->exec_path, &exe_stamp) && exe_stamp.size > 0 &&
            kindle_join_path(hp_path, cfg->data_dir, leaf) &&
            stat(hp_path, &hp_st) == 0 && S_ISREG(hp_st.st_mode)) {
            struct kindle_hp_run *runs = malloc(KINDLE_HP_MAX_RUNS * sizeof(*runs));
            struct kindle_hp_run *cold_runs = malloc(KINDLE_HP_MAX_RUNS * sizeof(*cold_runs));
            if (runs && cold_runs) {
                struct kindle_hp_header hdr;
                size_t count = 0;
                if (kindle_hp_load_file(hp_path, &exe_stamp, true, &hdr,
                                        runs, KINDLE_HP_MAX_RUNS, &count)) {
                    size_t merged = kindle_hp_coalesce_runs(
                        runs, count, KINDLE_HP_DEFAULT_COALESCE_GAP,
                        KINDLE_HP_DEFAULT_MAX_BYTES);
                    size_t cold = merged > 0
                                      ? kindle_hp_filter_non_resident(
                                            out->exec_path, runs, merged,
                                            cold_runs, KINDLE_HP_MAX_RUNS)
                                      : 0;
                    if (cold > 0) {
                        kindle_hp_set_ioprio(KINDLE_HP_IOPRIO_RT0);
                        out->hot_runs_loaded = cold;
                        out->hot_bytes_read = kindle_hp_pread_runs(
                            out->exec_path, cold_runs, cold, KINDLE_HP_DEFAULT_CHUNK_BYTES);
                        kindle_hp_set_ioprio(KINDLE_HP_IOPRIO_NONE);
                    }
                }
            }
            free(cold_runs);
            free(runs);
        }
    }
    return true;
}

void kindle_sup_sleep_init(struct kindle_sup_sleep_cycle *sc,
                           uint64_t suspend_timeout_ms,
                           uint64_t resume_timeout_ms) {
    if (!sc) return;
    memset(sc, 0, sizeof(*sc));
    sc->phase = KINDLE_SUP_SLEEP_RUNNING;
    sc->suspend_timeout_ms = suspend_timeout_ms > 0 ? suspend_timeout_ms : 7000ULL;
    sc->resume_timeout_ms = resume_timeout_ms > 0 ? resume_timeout_ms : 5000ULL;
}

bool kindle_sup_sleep_begin_suspend(struct kindle_sup_sleep_cycle *sc,
                                    uint64_t now_ms) {
    if (!sc || sc->phase != KINDLE_SUP_SLEEP_RUNNING) return false;
    sc->cycle += 1ULL;
    sc->phase = KINDLE_SUP_SLEEP_SUSPENDING;
    sc->phase_started_ms = now_ms;
    sc->cover_presented = false;
    sc->wake_queued = false;
    return true;
}

bool kindle_sup_sleep_ack_suspend(struct kindle_sup_sleep_cycle *sc,
                                  uint64_t cycle,
                                  bool cover_presented) {
    if (!sc || sc->phase != KINDLE_SUP_SLEEP_SUSPENDING || cycle != sc->cycle) {
        return false;
    }
    sc->phase = KINDLE_SUP_SLEEP_SUSPENDED;
    sc->cover_presented = cover_presented;
    return true;
}

bool kindle_sup_sleep_request_resume(struct kindle_sup_sleep_cycle *sc,
                                     uint64_t now_ms) {
    if (!sc) return false;
    if (sc->phase == KINDLE_SUP_SLEEP_SUSPENDING) {
        sc->wake_queued = true;
        return true;
    }
    if (sc->phase == KINDLE_SUP_SLEEP_SUSPENDED) {
        sc->phase = KINDLE_SUP_SLEEP_RESUMING;
        sc->phase_started_ms = now_ms;
        sc->wake_queued = false;
        return true;
    }
    return false;
}

bool kindle_sup_sleep_ack_resume(struct kindle_sup_sleep_cycle *sc,
                                 uint64_t cycle) {
    if (!sc || sc->phase != KINDLE_SUP_SLEEP_RESUMING || cycle != sc->cycle) {
        return false;
    }
    sc->phase = KINDLE_SUP_SLEEP_RUNNING;
    sc->wake_queued = false;
    return true;
}

bool kindle_sup_sleep_check_timeout(struct kindle_sup_sleep_cycle *sc,
                                    uint64_t now_ms) {
    if (!sc) return false;
    uint64_t elapsed = now_ms >= sc->phase_started_ms ? (now_ms - sc->phase_started_ms) : 0ULL;
    bool expired = false;
    if (sc->phase == KINDLE_SUP_SLEEP_SUSPENDING && elapsed >= sc->suspend_timeout_ms) {
        expired = true;
    } else if (sc->phase == KINDLE_SUP_SLEEP_RESUMING && elapsed >= sc->resume_timeout_ms) {
        expired = true;
    }
    if (expired) {
        sc->phase = KINDLE_SUP_SLEEP_FAILED;
        sc->wake_queued = false;
    }
    return expired;
}

bool kindle_sup_signal_suspend(pid_t app_pid, pid_t supervisor_pid) {
    return kindle_signal_owned_child(app_pid, supervisor_pid, SIGUSR1);
}

bool kindle_sup_signal_resume(pid_t app_pid, pid_t supervisor_pid) {
    return kindle_signal_owned_child(app_pid, supervisor_pid, SIGUSR2);
}
