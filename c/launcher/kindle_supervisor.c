#define _GNU_SOURCE
#include "kindle_supervisor.h"

#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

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

bool kindle_sup_cache_is_current(const char *cache_dir,
                                 const struct kindle_sup_mirror_file *files,
                                 size_t file_count) {
    if (!cache_dir || !*cache_dir || !files || file_count == 0) return false;
    struct stat dir_st;
    if (lstat(cache_dir, &dir_st) != 0 || !S_ISDIR(dir_st.st_mode)) return false;

    for (size_t i = 0; i < file_count; ++i) {
        const struct kindle_sup_mirror_file *f = &files[i];
        if (!f->src_path || !*f->src_path || !f->dst_leaf || !*f->dst_leaf) {
            if (f->required) return false;
            continue;
        }
        struct kindle_hp_stamp src_stamp;
        if (!kindle_hp_stat_file(f->src_path, &src_stamp)) {
            if (f->required) return false;
            continue;
        }
        char dst[PATH_MAX];
        if (!kindle_join_path(dst, cache_dir, f->dst_leaf)) return false;
        struct stat dst_lst;
        struct kindle_hp_stamp dst_stamp;
        if (lstat(dst, &dst_lst) != 0 || !S_ISREG(dst_lst.st_mode) ||
            !kindle_hp_stat_file(dst, &dst_stamp) ||
            !kindle_hp_stamp_matches(&src_stamp, &dst_stamp, true)) {
            return false;
        }
        if ((f->mode & 0111) != 0 && !kindle_hp_is_fuse_executable(dst)) {
            return false;
        }
    }
    return true;
}

bool kindle_sup_mirror_files(const char *cache_dir,
                             const struct kindle_sup_mirror_file *files,
                             size_t file_count,
                             uint64_t min_free_bytes,
                             bool *any_copied_out) {
    if (any_copied_out) *any_copied_out = false;
    if (!cache_dir || !*cache_dir || !files || file_count == 0) return false;
    if (!kindle_mkdir_p(cache_dir, 0700)) return false;
    struct stat dir_st;
    if (lstat(cache_dir, &dir_st) != 0 || !S_ISDIR(dir_st.st_mode)) return false;

    uint64_t min_free = min_free_bytes > 0 ? min_free_bytes : KINDLE_SUP_DEFAULT_MIN_FREE_BYTES;
    bool any_copied = false;

    for (size_t i = 0; i < file_count; ++i) {
        const struct kindle_sup_mirror_file *f = &files[i];
        if (!f->src_path || !*f->src_path || !f->dst_leaf || !*f->dst_leaf) {
            if (f->required) return false;
            continue;
        }
        struct kindle_hp_stamp src_stamp;
        if (!kindle_hp_stat_file(f->src_path, &src_stamp)) {
            if (f->required) return false;
            continue;
        }
        char dst[PATH_MAX];
        if (!kindle_join_path(dst, cache_dir, f->dst_leaf)) return false;
        mode_t mode = f->mode ? f->mode : 0644;
        bool copied = false;
        if (!kindle_hp_mirror_file(f->src_path, dst, mode, min_free, true, &copied)) {
            if (f->required) return false;
            continue;
        }
        if (copied) any_copied = true;
    }
    if (any_copied_out) *any_copied_out = any_copied;
    return true;
}

void kindle_sup_prefetch_run(const struct kindle_sup_prefetch_plan *plan) {
    if (!plan) return;
    if (plan->ioprio != KINDLE_HP_IOPRIO_NONE) {
        kindle_hp_set_ioprio(plan->ioprio);
    }

    /* Warm the main executable's KHOT0001 hot-pages FIRST so early .text page
     * faults never contend with auxiliary/SQLite prefix reads on eMMC. */
    if (plan->exe_path && *plan->exe_path) {
        struct kindle_hp_stamp exe_stamp;
        if (kindle_hp_stat_file(plan->exe_path, &exe_stamp) && exe_stamp.size > 0) {
            struct kindle_hp_run *runs = malloc(KINDLE_HP_MAX_RUNS * sizeof(*runs));
            struct kindle_hp_run *cold = plan->filter_non_resident
                                             ? malloc(KINDLE_HP_MAX_RUNS * sizeof(*cold))
                                             : NULL;
            if (runs && (!plan->filter_non_resident || cold)) {
                size_t n_runs = 0;
                bool loaded = false;
                if (plan->hot_pages_path && *plan->hot_pages_path) {
                    loaded = kindle_hp_load_file(plan->hot_pages_path, &exe_stamp, true, NULL,
                                                 runs, KINDLE_HP_MAX_RUNS, &n_runs) &&
                             n_runs > 0;
                }
                if (loaded) {
                    n_runs = kindle_hp_coalesce_runs(
                        runs, n_runs, KINDLE_HP_DEFAULT_COALESCE_GAP,
                        KINDLE_HP_DEFAULT_MAX_BYTES);
                } else if (plan->fallback_prefix_bytes > 0) {
                    uint64_t fb = exe_stamp.size < plan->fallback_prefix_bytes
                                      ? exe_stamp.size
                                      : plan->fallback_prefix_bytes;
                    if (fb > 0) {
                        runs[0].offset = 0;
                        runs[0].len = (uint32_t)fb;
                        n_runs = 1U;
                    }
                }
                if (n_runs > 0) {
                    struct kindle_hp_run *target = runs;
                    size_t target_count = n_runs;
                    if (plan->filter_non_resident) {
                        target_count = kindle_hp_filter_non_resident(
                            plan->exe_path, runs, n_runs, cold, KINDLE_HP_MAX_RUNS);
                        if (target_count > 1) {
                            target_count = kindle_hp_coalesce_runs(
                                cold, target_count, KINDLE_HP_DEFAULT_COALESCE_GAP,
                                KINDLE_HP_DEFAULT_MAX_BYTES);
                        }
                        target = cold;
                    }
                    if (target_count > 0) {
                        (void)kindle_hp_pread_runs(
                            plan->exe_path, target, target_count, KINDLE_HP_DEFAULT_CHUNK_BYTES);
                    }
                }
            }
            free(cold);
            free(runs);
        }
    }

    size_t pcount = plan->prefix_count;
    if (pcount > KINDLE_SUP_MAX_PREFETCH_PREFIXES) {
        pcount = KINDLE_SUP_MAX_PREFETCH_PREFIXES;
    }
    for (size_t i = 0; i < pcount; ++i) {
        const struct kindle_sup_prefix_item *item = &plan->prefixes[i];
        if (item->path && *item->path && item->max_bytes > 0) {
            (void)kindle_hp_prefetch_prefix(
                item->path, item->max_bytes, KINDLE_HP_DEFAULT_CHUNK_BYTES, item->use_mincore);
        }
    }

    if (plan->ioprio != KINDLE_HP_IOPRIO_NONE) {
        kindle_hp_set_ioprio(KINDLE_HP_IOPRIO_NONE);
    }
}

pid_t kindle_sup_prefetch_spawn(const struct kindle_sup_prefetch_plan *plan) {
    if (!plan) return -1;
    pid_t pid = fork();
    if (pid < 0) return -1;
    if (pid == 0) {
        for (size_t i = 0; i < plan->close_fd_count; ++i) {
            if (plan->close_fds && plan->close_fds[i] >= 0) {
                close(plan->close_fds[i]);
            }
        }
        kindle_sup_prefetch_run(plan);
        _exit(0);
    }
    return pid;
}

void kindle_sup_prefetch_reap(pid_t *pid, bool force_kill) {
    if (!pid || *pid <= 1) return;
    int status = 0;
    if (!force_kill) {
        pid_t r = waitpid(*pid, &status, WNOHANG);
        if (r == *pid || (r < 0 && errno == ECHILD)) {
            *pid = 0;
        }
        return;
    }
    (void)kill(*pid, SIGKILL);
    while (waitpid(*pid, &status, 0) < 0 && errno == EINTR) {}
    *pid = 0;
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
