/* Unified parameterized static C11 Kindle launcher (`kindle-launcher`).
 *
 * Replaces per-app hand-forked C launchers across ALL Kindle apps
 * (`weread`, `legado-kindle`, `bilicomics`, `aidokuForKindle`, and new apps):
 * - Self-reexecs when a cached launcher under `/var/local/` is stale relative
 *   to `/mnt/us/<app>/app/<launcher>` (size or mtime mismatch).
 * - Best-effort ensures resident `kindled` (`/var/local/kindle-shared/bin/kindled`)
 *   is running so hardware snapshots & framebuffer polarity recovery are cached.
 * - Supports `--detached`, `--library`, `--supervise`, `--home`, `--cache-dir`,
 *   `--data-dir`, `--lock-dir`, `--profile`, `--allowlist`, `--log-file`, and
 *   pass-through `-- <args...>` across all app entrypoints.
 * - Mirrors both the app executable and itself into `/var/local/<app>-app-cache`.
 * - Warms the mirrored ext3 binary inode via KHOT0001 hot-pages prefetch plus
 *   optional app SQLite database prefix prefetch (`APP_SQLITE_PREFETCH_1/2`).
 * - Optional allowlist verification and native catalog notification hook
 *   (`APP_CATALOG_ENV_VAR`, strictly pinned to `/var/local/kindle-catalog-entry/v1-*`).
 * - Delegates single-instance locking, D-Bus powerd/startup-snapshot, KIPC v2
 *   FD passing, cover-sleep, and bounded FIFO log rotation to
 *   `kindle_supervisor_run()`.
 */
#define _POSIX_C_SOURCE 200809L

#include "../hot_pages/kindle_hot_pages.h"
#include "kindle_supervisor_runner.h"
#include "../kindled/kindled_client.h"

#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#ifndef APP_ID
#define APP_ID "kindle-app"
#endif
#ifndef APP_DIR_DEFAULT
#define APP_DIR_DEFAULT "/mnt/us/" APP_ID
#endif
#ifndef APP_BIN_LEAF
#define APP_BIN_LEAF APP_ID
#endif
#ifndef APP_LAUNCHER_LEAF
#define APP_LAUNCHER_LEAF APP_ID "-launcher"
#endif
#ifndef APP_CACHE_DIR_DEFAULT
#define APP_CACHE_DIR_DEFAULT "/var/local/" APP_ID "-app-cache"
#endif
#ifndef APP_LOCK_DIR_DEFAULT
#define APP_LOCK_DIR_DEFAULT "/tmp/" APP_ID "-launcher.lock"
#endif
#ifndef APP_LOG_MAX_BYTES_DEFAULT
#define APP_LOG_MAX_BYTES_DEFAULT (256U * 1024U)
#endif
#ifndef APP_MIN_FREE_BYTES
#define APP_MIN_FREE_BYTES (16ULL * 1024ULL * 1024ULL)
#endif
#ifndef APP_SQLITE_PREFETCH_BYTES
#define APP_SQLITE_PREFETCH_BYTES (4ULL * 1024ULL * 1024ULL)
#endif
#ifndef APP_DEFAULT_PROFILE
#define APP_DEFAULT_PROFILE "scribe"
#endif
#ifndef APP_REQUIRE_ALLOWLIST
#define APP_REQUIRE_ALLOWLIST 0
#endif

static bool resolve_path(char *dst, size_t cap, const char *override,
                         const char *dir, const char *leaf) {
    int n = override ? snprintf(dst, cap, "%s", override)
                     : snprintf(dst, cap, "%s/%s", dir, leaf);
    return n > 0 && (size_t)n < cap;
}

static bool is_regular_no_symlink(const char *path) {
    struct stat st;
    return path && path[0] != '\0' && lstat(path, &st) == 0 && S_ISREG(st.st_mode);
}

/* When launched from `/var/local/...`, compare against the canonical launcher
 * binary on `/mnt/us/<app>/app/<launcher>`. If size or mtime differs (e.g.
 * after an in-place upgrade), exec the newer `/mnt/us` copy so it refreshes
 * the ext3 cache mirror cleanly. */
static void maybe_reexec_if_cached_launcher_stale(const char *src_launcher,
                                                  char **argv) {
    if (!src_launcher || src_launcher[0] == '\0' || !argv || !argv[0]) {
        return;
    }
    if (getenv("KINDLE_LAUNCHER_REEXECED") != NULL) {
        return;
    }
    char self_path[PATH_MAX];
    ssize_t n = readlink("/proc/self/exe", self_path, sizeof(self_path) - 1U);
    if (n <= 0 || (size_t)n >= sizeof(self_path)) {
        return;
    }
    self_path[n] = '\0';
    if (strncmp(self_path, "/var/local/", 11) != 0) {
        return;
    }
    if (strcmp(self_path, src_launcher) == 0) {
        return;
    }
    struct stat self_st, src_st;
    if (stat(self_path, &self_st) != 0 || stat(src_launcher, &src_st) != 0) {
        return;
    }
    if (!S_ISREG(src_st.st_mode)) {
        return;
    }
    if (self_st.st_size != src_st.st_size || self_st.st_mtime != src_st.st_mtime) {
        setenv("KINDLE_LAUNCHER_REEXECED", "1", 1);
        execv(src_launcher, argv);
    }
}

static bool read_profile_file(const char *path, char *buf, size_t cap) {
    if (!path || !buf || cap < 2) {
        return false;
    }
    FILE *fp = fopen(path, "r");
    if (!fp) {
        return false;
    }
    bool ok = fgets(buf, (int)cap, fp) != NULL;
    fclose(fp);
    if (!ok) {
        return false;
    }
    size_t len = strlen(buf);
    while (len > 0 && (buf[len - 1] == '\n' || buf[len - 1] == '\r' ||
                       buf[len - 1] == ' ' || buf[len - 1] == '\t')) {
        buf[--len] = '\0';
    }
    return len > 0;
}

static volatile sig_atomic_t g_library_signal = 0;

static void library_sig_handler(int signo) {
    if (g_library_signal == 0) {
        g_library_signal = signo;
    }
}

/* `--library` admission contract (Kindle Scriptlet handler):
 * Spawn the independently supervised `setsid()` worker child and BLOCK in
 * `waitpid()` until that worker exits and restores native Kindle control.
 * Exiting early before the app finishes causes Kindle's Scriptlet handler
 * (`appmgrd` + `KPPMainApp` + `Xorg`) to wipe `/dev/fb0` white over the live
 * application. Catchable HUP/INT/TERM is forwarded cleanly to the worker.
 *
 * Returns `-1` in the worker child (meaning "continue into supervisor") and a
 * non-negative exit status `>= 0` in the waiting parent (meaning "exit now"). */
static int enter_library_session_or_wait(void) {
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = library_sig_handler;
    sigemptyset(&sa.sa_mask);
    (void)sigaction(SIGHUP, &sa, NULL);
    (void)sigaction(SIGINT, &sa, NULL);
    (void)sigaction(SIGTERM, &sa, NULL);

    pid_t worker = fork();
    if (worker < 0) {
        return 1;
    }
    if (worker == 0) {
        signal(SIGHUP, SIG_DFL);
        signal(SIGINT, SIG_DFL);
        signal(SIGTERM, SIG_DFL);
        (void)setsid();
        int null_fd = open("/dev/null", O_RDWR);
        if (null_fd >= 0) {
            (void)dup2(null_fd, STDIN_FILENO);
            (void)dup2(null_fd, STDOUT_FILENO);
            (void)dup2(null_fd, STDERR_FILENO);
            if (null_fd > STDERR_FILENO) {
                close(null_fd);
            }
        }
        return -1;
    }

    bool term_forwarded = false;
    int status = 0;
    for (;;) {
        if (g_library_signal != 0 && !term_forwarded) {
            term_forwarded = true;
            (void)kill(worker, SIGTERM);
        }
        pid_t w = waitpid(worker, &status, 0);
        if (w == worker) {
            break;
        }
        if (w < 0 && errno == EINTR) {
            continue;
        }
        return 1;
    }

    if (g_library_signal != 0) {
        return 128 + (int)g_library_signal;
    }
    if (WIFEXITED(status)) {
        return WEXITSTATUS(status);
    }
    if (WIFSIGNALED(status)) {
        return 128 + WTERMSIG(status);
    }
    return 1;
}

struct generic_catalog_hook {
    char helper_path[PATH_MAX];
    bool pending;
};

static void finish_catalog_notification(struct generic_catalog_hook *cs) {
    if (!cs || !cs->pending) {
        return;
    }
    cs->pending = false;
    /* Restrict helper path strictly to the verified catalog-entry directory. */
    if (strncmp(cs->helper_path, "/var/local/kindle-catalog-entry/v1-", 35) != 0 ||
        !is_regular_no_symlink(cs->helper_path)) {
        return;
    }
    pid_t pid = fork();
    if (pid == 0) {
        execl(cs->helper_path, cs->helper_path, "--notify-protocol", (char *)NULL);
        _exit(127);
    }
    if (pid > 0) {
        (void)waitpid(pid, NULL, 0);
    }
}

static bool generic_on_release_hook(struct kindle_supervisor_ctx *ctx,
                                    enum kindle_sup_release_reason reason,
                                    void *user_data) {
    (void)ctx;
    (void)reason;
    finish_catalog_notification((struct generic_catalog_hook *)user_data);
    return true;
}

#if defined(APP_SQLITE_PREFETCH_1) || defined(APP_SQLITE_PREFETCH_2)
static void prefetch_optional_sqlite(const char *data_dir, const char *rel_leaf) {
    if (!data_dir || !rel_leaf || rel_leaf[0] == '\0') {
        return;
    }
    char db_path[PATH_MAX];
    if (resolve_path(db_path, sizeof(db_path), NULL, data_dir, rel_leaf) &&
        is_regular_no_symlink(db_path)) {
        (void)kindle_hp_prefetch_prefix(
            db_path, APP_SQLITE_PREFETCH_BYTES, KINDLE_HP_DEFAULT_CHUNK_BYTES, false);
    }
}
#endif

static bool path_ends_with_leaf(const char *path, const char *leaf) {
    if (!path || !leaf || path[0] != '/') {
        return false;
    }
    size_t plen = strlen(path);
    size_t llen = strlen(leaf);
    if (plen <= llen) {
        return false;
    }
    return path[plen - llen - 1U] == '/' && strcmp(path + plen - llen, leaf) == 0;
}

int main(int argc, char **argv) {
    const char *app_id = APP_ID;
    const char *app_dir = APP_DIR_DEFAULT;
    const char *cache_dir = APP_CACHE_DIR_DEFAULT;
    const char *lock_dir = APP_LOCK_DIR_DEFAULT;
    const char *bin_leaf = APP_BIN_LEAF;
    const char *launcher_leaf = APP_LAUNCHER_LEAF;
    const char *exe_override = NULL;
    const char *data_override = NULL;
    const char *profile = NULL;
    const char *allowlist = NULL;
    const char *prettyversion = NULL;
    const char *log_file_override = NULL;
    size_t log_max_bytes = APP_LOG_MAX_BYTES_DEFAULT;
    bool cover_sleep = true;
    bool wait_display_ready = true;
    bool library_mode = false;
    bool explicit_dashdash = false;
    char *extra_argv_buf[44];
    size_t extra_argc = 0;
    char *app_argv_buf[52];
    size_t app_argc = 0;

#ifdef APP_HOME_ENV_VAR
    {
        const char *e = getenv(APP_HOME_ENV_VAR);
        if (e && e[0] == '/') {
            app_dir = e;
        }
    }
#endif
#ifdef APP_CACHE_ENV_VAR
    {
        const char *e = getenv(APP_CACHE_ENV_VAR);
        if (e && e[0] == '/') {
            cache_dir = e;
        }
    }
#endif
#ifdef APP_LOCK_ENV_VAR
    {
        const char *e = getenv(APP_LOCK_ENV_VAR);
        if (e && e[0] == '/') {
            lock_dir = e;
        }
    }
#endif
#ifdef APP_FIRMWARE_ENV_VAR
    {
        const char *e = getenv(APP_FIRMWARE_ENV_VAR);
        if (e && e[0] == '/') {
            prettyversion = e;
        }
    }
#endif

    for (int i = 1; i < argc; ++i) {
        if (strcmp(argv[i], "--app-id") == 0 && i + 1 < argc) {
            app_id = argv[++i];
        } else if ((strcmp(argv[i], "--app-dir") == 0 || strcmp(argv[i], "--home") == 0) &&
                   i + 1 < argc) {
            app_dir = argv[++i];
        } else if (strcmp(argv[i], "--bin-leaf") == 0 && i + 1 < argc) {
            bin_leaf = argv[++i];
        } else if (strcmp(argv[i], "--launcher-leaf") == 0 && i + 1 < argc) {
            launcher_leaf = argv[++i];
        } else if (strcmp(argv[i], "--exe") == 0 && i + 1 < argc) {
            exe_override = argv[++i];
        } else if (strcmp(argv[i], "--data-dir") == 0 && i + 1 < argc) {
            data_override = argv[++i];
        } else if (strcmp(argv[i], "--cache-dir") == 0 && i + 1 < argc) {
            cache_dir = argv[++i];
        } else if (strcmp(argv[i], "--lock-dir") == 0 && i + 1 < argc) {
            lock_dir = argv[++i];
        } else if (strcmp(argv[i], "--profile") == 0 && i + 1 < argc) {
            profile = argv[++i];
        } else if (strcmp(argv[i], "--allowlist") == 0 && i + 1 < argc) {
            allowlist = argv[++i];
        } else if (strcmp(argv[i], "--log-file") == 0 && i + 1 < argc) {
            log_file_override = argv[++i];
        } else if (strcmp(argv[i], "--log-max-bytes") == 0 && i + 1 < argc) {
            log_max_bytes = (size_t)strtoull(argv[++i], NULL, 10);
        } else if (strcmp(argv[i], "--no-cover-sleep") == 0) {
            cover_sleep = false;
        } else if (strcmp(argv[i], "--no-wait-display-ready") == 0) {
            wait_display_ready = false;
        } else if (strcmp(argv[i], "--library") == 0) {
            library_mode = true;
        } else if (strcmp(argv[i], "--detached") == 0 ||
                   strcmp(argv[i], "--supervise") == 0 ||
                   strcmp(argv[i], "--managed-logs") == 0 ||
                   strcmp(argv[i], "--library-catalog-worker") == 0) {
            /* Accepted launcher mode flags (in-process supervisor). */
        } else if (strcmp(argv[i], "--") == 0) {
            explicit_dashdash = true;
            int j = i + 1;
            if (j < argc && path_ends_with_leaf(argv[j], bin_leaf)) {
                exe_override = argv[j++];
            }
            for (; j < argc && extra_argc < 44; ++j) {
                extra_argv_buf[extra_argc++] = argv[j];
            }
            break;
        } else if (extra_argc < 44) {
            extra_argv_buf[extra_argc++] = argv[i];
        }
    }

    char exe_path[PATH_MAX], launcher_src[PATH_MAX], data_dir[PATH_MAX];
    char hot_pages_path[PATH_MAX], log_fifo_path[PATH_MAX], log_file_path[PATH_MAX];
    char allowlist_buf[PATH_MAX];
    char exe_rel[NAME_MAX + 8], launcher_rel[NAME_MAX + 8], log_leaf[NAME_MAX + 8];
    if (snprintf(exe_rel, sizeof(exe_rel), "app/%s", bin_leaf) >= (int)sizeof(exe_rel) ||
        snprintf(launcher_rel, sizeof(launcher_rel), "app/%s", launcher_leaf) >= (int)sizeof(launcher_rel) ||
        snprintf(log_leaf, sizeof(log_leaf), "%s.log", app_id) >= (int)sizeof(log_leaf) ||
        !resolve_path(exe_path, sizeof(exe_path), exe_override, app_dir, exe_rel) ||
        !resolve_path(launcher_src, sizeof(launcher_src), NULL, app_dir, launcher_rel) ||
        !resolve_path(data_dir, sizeof(data_dir), data_override, app_dir, "data") ||
        !resolve_path(hot_pages_path, sizeof(hot_pages_path), NULL, data_dir, "hot-pages.v1") ||
        !resolve_path(log_file_path, sizeof(log_file_path), log_file_override, data_dir, log_leaf) ||
        snprintf(log_fifo_path, sizeof(log_fifo_path), "/tmp/%s-log.fifo", app_id) >= (int)sizeof(log_fifo_path)) {
        fprintf(stderr, "%s-launcher: path exceeds buffer limit\n", app_id);
        return 2;
    }

    maybe_reexec_if_cached_launcher_stale(launcher_src, argv);

    if (library_mode) {
        int parent_rc = enter_library_session_or_wait();
        if (parent_rc >= 0) {
            return parent_rc;
        }
    }

    /* Best-effort ensure shared resident `kindled` daemon is running so
     * hardware snapshots & framebuffer polarity guards are immediately warm. */
    kindled_ensure_running(getenv("KINDLED_SOCKET"), "/var/local/kindle-shared/bin/kindled");

    /* Probe canonical `device-profile` file under data_dir (falling back to app_dir). */
    char profile_buf[64];
    if (!profile) {
        char p1[PATH_MAX], p2[PATH_MAX];
        if (resolve_path(p1, sizeof(p1), NULL, data_dir, "device-profile") &&
            read_profile_file(p1, profile_buf, sizeof(profile_buf))) {
            profile = profile_buf;
        } else if (resolve_path(p2, sizeof(p2), NULL, app_dir, "device-profile") &&
                   read_profile_file(p2, profile_buf, sizeof(profile_buf))) {
            profile = profile_buf;
        } else {
            profile = APP_DEFAULT_PROFILE;
        }
    }

    /* Optional allowlist file in data_dir. */
    if (!allowlist && resolve_path(allowlist_buf, sizeof(allowlist_buf), NULL, data_dir, "device-allowlist")) {
        if (is_regular_no_symlink(allowlist_buf)) {
            allowlist = allowlist_buf;
        } else if (APP_REQUIRE_ALLOWLIST) {
            fprintf(stderr, "%s-launcher: missing required %s\n", app_id, allowlist_buf);
            return 1;
        }
    }

    /* Warm app SQLite hot prefixes concurrently with binary mirroring. */
#ifdef APP_SQLITE_PREFETCH_1
    prefetch_optional_sqlite(data_dir, APP_SQLITE_PREFETCH_1);
#endif
#ifdef APP_SQLITE_PREFETCH_2
    prefetch_optional_sqlite(data_dir, APP_SQLITE_PREFETCH_2);
#endif

    struct generic_catalog_hook catalog;
    memset(&catalog, 0, sizeof(catalog));
#ifdef APP_CATALOG_ENV_VAR
    {
        const char *ch = getenv(APP_CATALOG_ENV_VAR);
        if (ch && ch[0] == '/') {
            (void)snprintf(catalog.helper_path, sizeof(catalog.helper_path), "%s", ch);
            catalog.pending = true;
        }
    }
#endif

    /* Build POSIX execv() argv: argv[0] MUST be the executable path so the child
     * binary's argv.skip(1) sees every real flag (starting with `--kindle`). */
    app_argv_buf[app_argc++] = exe_path;
    if (!explicit_dashdash) {
        bool has_kindle = false;
        bool has_data_dir = false;
        for (size_t i = 0; i < extra_argc; ++i) {
            if (strcmp(extra_argv_buf[i], "--kindle") == 0) {
                has_kindle = true;
            } else if (strcmp(extra_argv_buf[i], "--data-dir") == 0) {
                has_data_dir = true;
            }
        }
        if (!has_kindle) {
            app_argv_buf[app_argc++] = (char *)"--kindle";
        }
        if (!has_data_dir) {
            app_argv_buf[app_argc++] = (char *)"--data-dir";
            app_argv_buf[app_argc++] = data_dir;
        }
    }
    for (size_t i = 0; i < extra_argc && app_argc + 1 < 52; ++i) {
        app_argv_buf[app_argc++] = extra_argv_buf[i];
    }
    app_argv_buf[app_argc] = NULL;

    struct kindle_sup_mirror_file mirror_files[2] = {
        { .src_path = exe_path, .dst_leaf = bin_leaf, .mode = 0755, .required = true },
        { .src_path = launcher_src, .dst_leaf = launcher_leaf, .mode = 0755, .required = false },
    };
    struct kindle_sup_prefetch_plan prefetch_plan;
    memset(&prefetch_plan, 0, sizeof(prefetch_plan));
    /* Left NULL so kindle_supervisor_run automatically warms the mirrored ext3 binary. */
    prefetch_plan.exe_path = NULL;
    prefetch_plan.hot_pages_path = hot_pages_path;
    prefetch_plan.fallback_prefix_bytes = 2U * 1024U * 1024U;
    prefetch_plan.filter_non_resident = true;
    prefetch_plan.ioprio = KINDLE_HP_IOPRIO_RT0;

    struct kindle_supervisor_config cfg;
    kindle_supervisor_config_init(&cfg);
    cfg.app_id = app_id;
    cfg.lock_dir = lock_dir;
    cfg.exe_path = exe_path;
    cfg.data_dir = data_dir;
    cfg.device_profile = profile;
    cfg.allowlist_path = allowlist;
    cfg.prettyversion_path = prettyversion;
    cfg.cache_dir = cache_dir;
    cfg.cache_exe_leaf = bin_leaf;
    cfg.mirror_files = mirror_files;
    cfg.mirror_file_count = 2;
    cfg.mirror_min_free_bytes = APP_MIN_FREE_BYTES;
    cfg.prefetch_plan = &prefetch_plan;
    cfg.manage_statusbar = true;
    cfg.cover_sleep_enabled = cover_sleep;
    cfg.wait_display_ready = wait_display_ready;
    cfg.pass_device_fds = true;
    cfg.log_fifo_path = log_fifo_path;
    cfg.log_file_path = log_file_path;
    cfg.log_max_bytes = log_max_bytes;
    cfg.app_argv = app_argv_buf;
    if (catalog.pending) {
        cfg.on_before_release_display = generic_on_release_hook;
        cfg.user_data = &catalog;
    }

    int rc = kindle_supervisor_run(&cfg);
    finish_catalog_notification(&catalog);
    return rc;
}
