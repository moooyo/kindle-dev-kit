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
