/* Unified parameterized static C11 Kindle launcher (`kindle-launcher`).
 *
 * Replaces per-app hand-forked C launchers across all Kindle apps:
 * - Self-reexecs when a cached launcher under `/var/local/` is stale relative
 *   to `/mnt/us/<app>/app/<launcher>` (size or mtime mismatch).
 * - Mirrors both the app executable and itself into `/var/local/<app>-app-cache`.
 * - Warms the mirrored ext3 binary inode via KHOT0001 hot-pages prefetch.
 * - Uses runtime capability probing by default (no static firmware allowlist
 *   lockout unless `--allowlist` is explicitly passed).
 * - Delegates single-instance locking, D-Bus powerd/startup-snapshot, KIPC v2
 *   FD passing, cover-sleep, and bounded FIFO log rotation to
 *   `kindle_supervisor_run()`.
 */
#define _POSIX_C_SOURCE 200809L

#include "kindle_supervisor_runner.h"

#include <limits.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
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
#ifndef APP_LOG_MAX_BYTES_DEFAULT
#define APP_LOG_MAX_BYTES_DEFAULT (256U * 1024U)
#endif

static bool resolve_path(char *dst, size_t cap, const char *override,
                         const char *dir, const char *leaf) {
    int n = override ? snprintf(dst, cap, "%s", override)
                     : snprintf(dst, cap, "%s/%s", dir, leaf);
    return n > 0 && (size_t)n < cap;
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

int main(int argc, char **argv) {
    const char *app_id = APP_ID;
    const char *app_dir = APP_DIR_DEFAULT;
    const char *cache_dir = APP_CACHE_DIR_DEFAULT;
    const char *bin_leaf = APP_BIN_LEAF;
    const char *launcher_leaf = APP_LAUNCHER_LEAF;
    const char *exe_override = NULL;
    const char *data_override = NULL;
    const char *profile = NULL;
    const char *allowlist = NULL;
    const char *log_file_override = NULL;
    size_t log_max_bytes = APP_LOG_MAX_BYTES_DEFAULT;
    bool cover_sleep = true;
    bool wait_display_ready = true;
    char *app_argv_buf[48];
    size_t app_argc = 0;

    for (int i = 1; i < argc; ++i) {
        if (strcmp(argv[i], "--app-id") == 0 && i + 1 < argc) {
            app_id = argv[++i];
        } else if (strcmp(argv[i], "--app-dir") == 0 && i + 1 < argc) {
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
        } else if (strcmp(argv[i], "--") == 0) {
            for (int j = i + 1; j < argc && app_argc + 1 < 48; ++j) {
                app_argv_buf[app_argc++] = argv[j];
            }
            break;
        } else if (app_argc + 1 < 48) {
            app_argv_buf[app_argc++] = argv[i];
        }
    }

    char exe_path[PATH_MAX], launcher_src[PATH_MAX], data_dir[PATH_MAX];
    char hot_pages_path[PATH_MAX], log_fifo_path[PATH_MAX], log_file_path[PATH_MAX];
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
        }
    }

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
    cfg.exe_path = exe_path;
    cfg.data_dir = data_dir;
    cfg.device_profile = profile;
    cfg.allowlist_path = allowlist;
    cfg.cache_dir = cache_dir;
    cfg.cache_exe_leaf = bin_leaf;
    cfg.mirror_files = mirror_files;
    cfg.mirror_file_count = 2;
    cfg.mirror_min_free_bytes = 16U * 1024U * 1024U;
    cfg.prefetch_plan = &prefetch_plan;
    cfg.manage_statusbar = true;
    cfg.cover_sleep_enabled = cover_sleep;
    cfg.wait_display_ready = wait_display_ready;
    cfg.pass_device_fds = true;
    cfg.log_fifo_path = log_fifo_path;
    cfg.log_file_path = log_file_path;
    cfg.log_max_bytes = log_max_bytes;
    if (app_argc > 0) {
        app_argv_buf[app_argc] = NULL;
        cfg.app_argv = app_argv_buf;
    }
    return kindle_supervisor_run(&cfg);
}
