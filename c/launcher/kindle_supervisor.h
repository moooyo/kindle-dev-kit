/* Parameterized static C11 Kindle launcher supervisor helpers built on
 * `c/launcher/kindle_launcher.h` and `c/hot_pages/kindle_hot_pages.h`.
 *
 * Provides reusable building blocks for new and existing Kindle launchers:
 * - Ext3 app-cache executable mirroring + `KHOT0001` hot-pages prefetch.
 * - Cooperative `SIGUSR1`/`SIGUSR2` managed-sleep cycle state machine with
 *   strict cycle monotonicity and bounded suspend/resume deadlines.
 * - Managed session lifecycle handle combining atomic `0700` lock ownership
 *   and birth-verified WM (`awesome` / `KPPMainApp`) pause/resume tracking.
 */
#ifndef KINDLE_SUPERVISOR_H
#define KINDLE_SUPERVISOR_H

#include "kindle_launcher.h"
#include "../hot_pages/kindle_hot_pages.h"

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum kindle_sup_sleep_phase {
    KINDLE_SUP_SLEEP_RUNNING = 0,
    KINDLE_SUP_SLEEP_SUSPENDING,
    KINDLE_SUP_SLEEP_SUSPENDED,
    KINDLE_SUP_SLEEP_RESUMING,
    KINDLE_SUP_SLEEP_FAILED,
};

struct kindle_sup_sleep_cycle {
    enum kindle_sup_sleep_phase phase;
    uint64_t cycle;
    uint64_t phase_started_ms;
    uint64_t suspend_timeout_ms;
    uint64_t resume_timeout_ms;
    bool cover_presented;
    bool wake_queued;
};

struct kindle_sup_mirror_config {
    const char *src_exe;
    const char *cache_dir;
    const char *cache_leaf;
    const char *data_dir;
    const char *hot_pages_leaf; /* NULL defaults to "hot-pages.v1" */
    uint64_t min_free_bytes;    /* 0 defaults to 16 MiB */
    bool enable_readahead;
};

struct kindle_sup_mirror_result {
    char exec_path[PATH_MAX];
    bool mirrored;
    bool copied_fresh;
    size_t hot_runs_loaded;
    uint64_t hot_bytes_read;
};

/* Mirror `cfg->src_exe` into `cfg->cache_dir/cfg->cache_leaf` (falling back
 * cleanly to `cfg->src_exe` if mirroring fails) and prefetch `hot-pages.v1`. */
bool kindle_sup_prepare_executable(const struct kindle_sup_mirror_config *cfg,
                                   struct kindle_sup_mirror_result *out);

/* Multi-file ext3 cache mirror and async KHOT0001 prefetch helpers. */
struct kindle_sup_mirror_file {
    const char *src_path;
    const char *dst_leaf;
    mode_t mode;
    bool required;
};

/* Check whether every present file in `files` already matches its mirrored
 * copy in `cache_dir` (size + whole-second mtime + non-symlink regular file). */
bool kindle_sup_cache_is_current(const char *cache_dir,
                                 const struct kindle_sup_mirror_file *files,
                                 size_t file_count);

/* Mirror a batch of files into `cache_dir`, skipping up-to-date entries.
 * Returns true if all required files are mirrored and current. */
bool kindle_sup_mirror_files(const char *cache_dir,
                             const struct kindle_sup_mirror_file *files,
                             size_t file_count,
                             uint64_t min_free_bytes,
                             bool *any_copied_out);

#define KINDLE_SUP_MAX_PREFETCH_PREFIXES 4U

struct kindle_sup_prefix_item {
    const char *path;
    uint64_t max_bytes;
    bool use_mincore;
};

struct kindle_sup_prefetch_plan {
    /* Primary executable and optional KHOT0001 hot-pages profile. */
    const char *exe_path;
    const char *hot_pages_path;     /* NULL skips KHOT0001 lookup */
    uint64_t fallback_prefix_bytes; /* used when hot_pages missing/invalid; 0 skips */
    bool filter_non_resident;       /* filter via mincore(2) before pread */
    /* Optional auxiliary files warmed before exe (helper binary, SQLite DB, etc.). */
    struct kindle_sup_prefix_item prefixes[KINDLE_SUP_MAX_PREFETCH_PREFIXES];
    size_t prefix_count;
    int ioprio;                     /* e.g. KINDLE_HP_IOPRIO_RT0 / KINDLE_HP_IOPRIO_BE4 */
    /* Optional fds closed in the forked child before performing I/O. */
    const int *close_fds;
    size_t close_fd_count;
};

/* Execute a prefetch plan synchronously in the current process. */
void kindle_sup_prefetch_run(const struct kindle_sup_prefetch_plan *plan);

/* Fork a background child running `kindle_sup_prefetch_run(plan)`.
 * Returns child PID (> 0) on success, or -1 on fork error. */
pid_t kindle_sup_prefetch_spawn(const struct kindle_sup_prefetch_plan *plan);

/* Reap a prefetch child (`WNOHANG` when `!force_kill`, or `SIGKILL` + wait
 * when `force_kill` is true) and clear `*pid` to 0 once exited. */
void kindle_sup_prefetch_reap(pid_t *pid, bool force_kill);

/* Cooperative sleep-cycle state machine (pure deterministic timing). */
void kindle_sup_sleep_init(struct kindle_sup_sleep_cycle *sc,
                           uint64_t suspend_timeout_ms,
                           uint64_t resume_timeout_ms);
bool kindle_sup_sleep_begin_suspend(struct kindle_sup_sleep_cycle *sc,
                                    uint64_t now_ms);
bool kindle_sup_sleep_ack_suspend(struct kindle_sup_sleep_cycle *sc,
                                  uint64_t cycle,
                                  bool cover_presented);
bool kindle_sup_sleep_request_resume(struct kindle_sup_sleep_cycle *sc,
                                     uint64_t now_ms);
bool kindle_sup_sleep_ack_resume(struct kindle_sup_sleep_cycle *sc,
                                 uint64_t cycle);
bool kindle_sup_sleep_check_timeout(struct kindle_sup_sleep_cycle *sc,
                                    uint64_t now_ms);

/* Signal the supervised app child to suspend (`SIGUSR1`) or resume (`SIGUSR2`)
 * only after verifying PPID + live state from `/proc/<pid>/stat`. */
bool kindle_sup_signal_suspend(pid_t app_pid, pid_t supervisor_pid);
bool kindle_sup_signal_resume(pid_t app_pid, pid_t supervisor_pid);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_SUPERVISOR_H */
