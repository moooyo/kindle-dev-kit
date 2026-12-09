/* Canonical static C11 Kindle supervisor launcher for new apps.
 *
 * Delegates single-instance locking, ext3 cache mirroring, KHOT0001 hot-pages
 * prefetch, shared D-Bus powerd/startup-snapshot observation, KIPC v2 socket
 * lifecycle with SCM_RIGHTS device FD passing (`fb0`, touch, EMR stylus),
 * cover-sleep handling, and built-in FIFO log rotation to
 * `kindle_supervisor_run()`.
 */
#define _POSIX_C_SOURCE 200809L

#include "kindle_supervisor_runner.h"

#include <limits.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifndef APP_ID
#define APP_ID "my-kindle-app"
#endif
#ifndef APP_DIR_DEFAULT
#define APP_DIR_DEFAULT "/mnt/us/" APP_ID
#endif
#ifndef APP_BIN_LEAF
#define APP_BIN_LEAF APP_ID
#endif
#ifndef APP_CACHE_DIR_DEFAULT
#define APP_CACHE_DIR_DEFAULT "/var/local/cache/" APP_ID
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

int main(int argc, char **argv) {
    const char *app_id = APP_ID;
    const char *app_dir = APP_DIR_DEFAULT;
    const char *cache_dir = APP_CACHE_DIR_DEFAULT;
    const char *exe_override = NULL;
    const char *data_override = NULL;
    const char *profile = NULL;
    const char *allowlist = NULL;
    const char *log_file_override = NULL;
    size_t log_max_bytes = APP_LOG_MAX_BYTES_DEFAULT;
    bool cover_sleep = true;
    bool wait_display_ready = true;
    char *extra_argv_buf[28];
    size_t extra_argc = 0;
    char *app_argv_buf[36];
    size_t app_argc = 0;

    for (int i = 1; i < argc; ++i) {
        if (strcmp(argv[i], "--app-id") == 0 && i + 1 < argc) {
            app_id = argv[++i];
        } else if (strcmp(argv[i], "--app-dir") == 0 && i + 1 < argc) {
            app_dir = argv[++i];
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
            for (int j = i + 1; j < argc && extra_argc < 28; ++j) {
                extra_argv_buf[extra_argc++] = argv[j];
            }
            break;
        } else if (extra_argc < 28) {
            extra_argv_buf[extra_argc++] = argv[i];
        }
    }

    char exe_path[PATH_MAX], data_dir[PATH_MAX], hot_pages_path[PATH_MAX];
    char log_fifo_path[PATH_MAX], log_file_path[PATH_MAX];
    if (!resolve_path(exe_path, sizeof(exe_path), exe_override, app_dir, "app/" APP_BIN_LEAF) ||
        !resolve_path(data_dir, sizeof(data_dir), data_override, app_dir, "data") ||
        !resolve_path(hot_pages_path, sizeof(hot_pages_path), NULL, data_dir, "hot-pages.v1") ||
        !resolve_path(log_file_path, sizeof(log_file_path), log_file_override, data_dir, APP_ID ".log") ||
        snprintf(log_fifo_path, sizeof(log_fifo_path), "/tmp/%s-log.fifo", app_id) >= (int)sizeof(log_fifo_path)) {
        fprintf(stderr, "%s-launcher: path exceeds PATH_MAX\n", app_id);
        return 2;
    }

    struct kindle_sup_mirror_file mirror_files[1] = {{
        .src_path = exe_path, .dst_leaf = APP_BIN_LEAF, .mode = 0755, .required = true,
    }};
    struct kindle_sup_prefetch_plan prefetch_plan;
    memset(&prefetch_plan, 0, sizeof(prefetch_plan));
    /* Left NULL so kindle_supervisor_run warms the mirrored ext3 binary inode. */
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
    cfg.cache_exe_leaf = APP_BIN_LEAF;
    cfg.mirror_files = mirror_files;
    cfg.mirror_file_count = 1;
    cfg.mirror_min_free_bytes = 16U * 1024U * 1024U;
    cfg.prefetch_plan = &prefetch_plan;
    cfg.manage_statusbar = true;
    cfg.cover_sleep_enabled = cover_sleep;
    cfg.wait_display_ready = wait_display_ready;
    cfg.pass_device_fds = true;
    cfg.log_fifo_path = log_fifo_path;
    cfg.log_file_path = log_file_path;
    cfg.log_max_bytes = log_max_bytes;
    app_argv_buf[app_argc++] = exe_path;
    if (extra_argc == 0) {
        app_argv_buf[app_argc++] = (char *)"--kindle";
        app_argv_buf[app_argc++] = (char *)"--data-dir";
        app_argv_buf[app_argc++] = data_dir;
    } else {
        for (size_t i = 0; i < extra_argc && app_argc + 1 < 36; ++i) {
            app_argv_buf[app_argc++] = extra_argv_buf[i];
        }
    }
    app_argv_buf[app_argc] = NULL;
    cfg.app_argv = app_argv_buf;
    return kindle_supervisor_run(&cfg);
}
