/* Unified static C11 Kindle launcher supervisor runner.
 *
 * Consolidates the common supervision lifecycle shared across Kindle apps
 * (`weread`, `legado-kindle`, `bilicomics`, `aidokuForKindle`):
 * - Atomic `0700` dirfd-pinned lock directory + 32-hex nonce + monotonic generation
 *   for single-instance mutual exclusion and PID/birth ancestry safety.
 * - Optional profile/firmware allowlist preflight and `/var/local` ext3 mirroring
 *   + async `KHOT0001` hot-pages prefetch.
 * - Single shared D-Bus connection (`kindle_power_observer` + `kindle_startup_snapshot`)
 *   for zero-subprocess startup snapshot and `com.lab126.powerd` event observation.
 * - Exclusive schema-first `KIPC` v2 Unix socketpair IPC (`SOCK_SEQPACKET` on Linux,
 *   framed `SOCK_STREAM` on non-Linux Unix) with `SCM_RIGHTS` device FD passing
 *   and instant `POLLHUP`/EOF crash detection (zero file-based state handshakes).
 * - Cooperative managed-sleep lifecycle (`SLEEP_REQ` -> `SLEEP_ACK` -> optional
 *   `SIGSTOP` parking -> cover retention or stock release -> `powerd active` wake ->
 *   `WAKE_REQ` + `SIGCONT` -> `WAKE_ACK`, with automatic cold-restart fallback on timeout).
 * - Optional extension hooks for app-specific behaviors (e.g. X11 frame guard,
 *   native settings handoff, catalog notification).
 */
#ifndef KINDLE_SUPERVISOR_RUNNER_H
#define KINDLE_SUPERVISOR_RUNNER_H

#include "kindle_cover_sleep.h"
#include "kindle_display_ctl.h"
#include "kindle_ipc_sock.h"
#include "kindle_launcher.h"
#include "kindle_supervisor.h"
#include "../dbus_lipc/kindle_power_observer.h"
#include "../native_query/kindle_startup_snapshot.h"

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <sys/types.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Canonical environment variables exported to the supervised application. */
#define KINDLE_SUP_ENV_DIR "KINDLE_SUP_DIR"
#define KINDLE_SUP_ENV_GEN "KINDLE_SUP_GEN"
#define KINDLE_SUP_ENV_NONCE "KINDLE_SUP_NONCE"
#define KINDLE_SUP_ENV_MODE "KINDLE_SUP_MODE"
#define KINDLE_SUP_ENV_WAIT_DISPLAY "KINDLE_SUP_WAIT_DISPLAY"

/* Canonical lock-directory records inside the pinned 0700 lock directory
 * (strictly limited to single-instance locking and PID/birth ancestry). */
#define KINDLE_SUP_REC_PID "pid"
#define KINDLE_SUP_REC_BIRTH "birth"
#define KINDLE_SUP_REC_NONCE "nonce"
#define KINDLE_SUP_REC_GENERATION "generation"
#define KINDLE_SUP_REC_APP_PID "app-pid"
#define KINDLE_SUP_REC_APP_BIRTH "app-birth"

struct kindle_supervisor_ctx;

enum kindle_sup_release_reason {
    KINDLE_SUP_RELEASE_EXIT = 0,
    KINDLE_SUP_RELEASE_SLEEP_STOCK,
    KINDLE_SUP_RELEASE_SLEEP_TIMEOUT,
    KINDLE_SUP_RELEASE_NATIVE_HANDOFF,
};

enum kindle_sup_exit_action {
    KINDLE_SUP_EXIT_STOP = 0,
    KINDLE_SUP_EXIT_RESTART,
    KINDLE_SUP_EXIT_WAIT_CUSTOM,
};

typedef bool (*kindle_sup_hook_fn)(struct kindle_supervisor_ctx *ctx, void *user_data);
typedef bool (*kindle_sup_release_hook_fn)(struct kindle_supervisor_ctx *ctx,
                                           enum kindle_sup_release_reason reason,
                                           void *user_data);
typedef enum kindle_sup_exit_action (*kindle_sup_exit_hook_fn)(struct kindle_supervisor_ctx *ctx,
                                                               int exit_code,
                                                               void *user_data);
typedef void (*kindle_sup_poll_tick_fn)(struct kindle_supervisor_ctx *ctx, void *user_data);
typedef void (*kindle_sup_extra_fd_fn)(struct kindle_supervisor_ctx *ctx,
                                       short revents,
                                       void *user_data);

struct kindle_supervisor_config {
    /* Required app identifier (used for default `/tmp/<app_id>-launcher.lock`). */
    const char *app_id;
    /* Optional explicit lock directory path (NULL defaults to `/tmp/<app_id>-launcher.lock`). */
    const char *lock_dir;
    /* Required path to the target application executable. */
    const char *exe_path;
    /* Optional NULL-terminated argv passed to `exe_path` (argv[0] defaults to `exe_path`). */
    char *const *app_argv;
    /* Optional data directory and device profile (e.g. "scribe", "pw6"). */
    const char *data_dir;
    const char *device_profile;
    /* Optional preflight firmware allowlist + prettyversion path. */
    const char *allowlist_path;
    const char *prettyversion_path; /* NULL defaults to `/etc/prettyversion.txt` */

    /* Optional ext3 cache mirroring + KHOT0001 prefetch before exec. */
    const char *cache_dir;
    const char *cache_exe_leaf; /* when set and mirrored, execs `<cache_dir>/<cache_exe_leaf>` */
    const struct kindle_sup_mirror_file *mirror_files;
    size_t mirror_file_count;
    uint64_t mirror_min_free_bytes;
    const struct kindle_sup_prefetch_plan *prefetch_plan;

    /* Display ownership and cover-sleep policy. */
    const char *const *wm_comms; /* NULL-terminated; NULL defaults to {"awesome", NULL} */
    bool manage_statusbar;
    bool strict_display_ctl;
    bool cover_sleep_enabled;
    bool strict_blanket_modules;
    bool verify_epdc_stable;
    const char *passcode_marker_path; /* NULL defaults to KINDLE_DEFAULT_PASSCODE_MARKER */

    /* Cold-start overlap: spawn app before `take_display`, then send
     * `KINDLE_IPC_MSG_DISPLAY_READY` over `KINDLE_SUP_IPC_FD`. */
    bool wait_display_ready;

    /* Managed-sleep timing and parking policy (0 values select defaults). */
    bool park_with_sigstop;
    bool cold_restart_on_sleep_timeout;
    unsigned suspend_timeout_ms;       /* default: 5000 */
    unsigned cover_suspend_timeout_ms; /* default: 10000 */
    unsigned resume_timeout_ms;        /* default: 5000 */
    unsigned statusbar_timeout_ms;     /* default: 3000 */

    /* Optional Upstart D-Bus socket override (NULL = `@/com/ubuntu/upstart` on
     * Linux, `"none"` forces legacy PATH `status`/`stop`/`start` fallback). */
    const char *upstart_socket;

    /* Optional pre-opened device FDs passed via KIPC v2 `SCM_RIGHTS` alongside
     * `HELLO_SNAPSHOT` (and `WAKE_REQ` when re-probed after non-calibrated wake).
     * - Explicit fds (`>= 0`) are attached directly (caller retains ownership).
     * - When `pass_device_fds` is true and an explicit fd is `< 0`, the supervisor
     *   opens `fb_path` (default `/dev/fb0` on Linux), `touch_dev_path`, and
     *   `stylus_dev_path` when available. */
    bool pass_device_fds;
    int pass_fb_fd;     /* < 0 = unset */
    int pass_touch_fd;  /* < 0 = unset */
    int pass_stylus_fd; /* < 0 = unset */
    const char *touch_dev_path;
    const char *stylus_dev_path;

    /* Optional built-in non-blocking FIFO log sink with bounded rotation
     * (zero-initialized / NULL disables the log sink). */
    const char *log_fifo_path;
    const char *log_file_path;
    size_t log_max_bytes; /* 0 defaults to 256 KiB when log_fifo_path & log_file_path are set */

    /* Optional overrides for host/offline integration tests (NULL/-1 use hardware defaults). */
    const char *dbus_socket;
    const char *proc_root;
    const char *dev_input_root;
    const char *sysfs_input_root;
    const char *fb_path;
    int fb_rotate_override;
    bool skip_display_takeover;
    bool skip_wake_power_check;

    /* Optional app-specific extension hooks and extra file descriptors. */
    void *user_data;
    int app_stdout_fd; /* < 0 inherits supervisor stdout */
    int app_stderr_fd; /* < 0 inherits supervisor stderr */
    int extra_poll_fd; /* < 0 disables extra poll fd */
    unsigned poll_interval_ms; /* 0 defaults to 250 ms */
    const char *const *extra_cleanup_records; /* NULL-terminated record names removed on exit */
    kindle_sup_hook_fn on_before_take_display;
    kindle_sup_hook_fn on_after_take_display;
    kindle_sup_release_hook_fn on_before_release_display;
    kindle_sup_exit_hook_fn on_app_exit;
    kindle_sup_poll_tick_fn on_poll_tick;
    kindle_sup_extra_fd_fn on_extra_poll_event;
    kindle_sup_hook_fn on_cleanup;
};

struct kindle_supervisor_ctx {
    const struct kindle_supervisor_config *cfg;
    char lock_dir[PATH_MAX];
    char exec_path[PATH_MAX];
    char nonce[33];
    uint64_t generation;
    pid_t supervisor_pid;
    uint64_t supervisor_birth;
    pid_t app_pid;
    uint64_t app_birth;
    bool app_running;
    bool app_sigstopped;
    bool app_framebuffer8_cap;
    int ipc_fd;
    int log_fifo_fd;
    int log_file_fd;
    size_t log_file_bytes;
    bool log_fifo_created;
    enum kindle_power_event pending_power_event;
    bool ipc_peer_ready;
    bool ipc_ordinary_exit;
    bool cover_sleep_supported;
    bool cover_sleep_active;
    bool pending_cold_restart;
    bool custom_wait_active;
    bool restart_requested;
    char restart_mode[32];
    char restart_env_key[64];
    char restart_env_val[128];
    struct kindle_private_dir pdir;
    struct kindle_display_ctl display_ctl;
    struct kindle_power_observer power_obs;
    struct kindle_sup_sleep_cycle sleep_cycle;
    struct kindle_startup_snapshot_result last_snapshot;
};

/* Request the supervisor loop to increment `generation`, re-take display if
 * needed, and spawn the app with `mode` and optional extra env var. Callable
 * from `on_app_exit` (returning `KINDLE_SUP_EXIT_RESTART`) or `on_poll_tick`. */
void kindle_supervisor_request_restart(struct kindle_supervisor_ctx *ctx,
                                       const char *mode,
                                       const char *extra_env_key,
                                       const char *extra_env_val);

/* Populate `cfg` with production defaults (1-hop, cover-sleep enabled,
 * `park_with_sigstop = true`, `cold_restart_on_sleep_timeout = true`). */
void kindle_supervisor_config_init(struct kindle_supervisor_config *cfg);

/* Run the unified Kindle supervisor loop until the supervised app exits
 * normally or termination is requested. Returns the exit code (0 on clean exit). */
int kindle_supervisor_run(const struct kindle_supervisor_config *cfg);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_SUPERVISOR_RUNNER_H */
