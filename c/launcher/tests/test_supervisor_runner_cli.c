#define _POSIX_C_SOURCE 200809L

#include "../kindle_supervisor_runner.h"

#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

int main(int argc, char **argv) {
    struct kindle_supervisor_config cfg;
    kindle_supervisor_config_init(&cfg);
    cfg.app_id = "test-sup";
    cfg.skip_display_takeover = true;
    cfg.skip_wake_power_check = true;
    cfg.fb_rotate_override = 0;

    const char *pass_fb_file = NULL;
    const char *pass_touch_file = NULL;
    const char *pass_stylus_file = NULL;

    char *app_argv_buf[16];
    size_t app_argc = 0;

    for (int i = 1; i < argc; ++i) {
        if (strcmp(argv[i], "--lock-dir") == 0 && i + 1 < argc) {
            cfg.lock_dir = argv[++i];
        } else if (strcmp(argv[i], "--dbus-socket") == 0 && i + 1 < argc) {
            cfg.dbus_socket = argv[++i];
        } else if (strcmp(argv[i], "--upstart-socket") == 0 && i + 1 < argc) {
            cfg.upstart_socket = argv[++i];
        } else if (strcmp(argv[i], "--exe") == 0 && i + 1 < argc) {
            cfg.exe_path = argv[++i];
        } else if (strcmp(argv[i], "--suspend-timeout-ms") == 0 && i + 1 < argc) {
            cfg.suspend_timeout_ms = (unsigned)strtoul(argv[++i], NULL, 10);
            cfg.cover_suspend_timeout_ms = cfg.suspend_timeout_ms;
        } else if (strcmp(argv[i], "--resume-timeout-ms") == 0 && i + 1 < argc) {
            cfg.resume_timeout_ms = (unsigned)strtoul(argv[++i], NULL, 10);
        } else if (strcmp(argv[i], "--wait-display-ready") == 0) {
            cfg.wait_display_ready = true;
        } else if (strcmp(argv[i], "--no-sigstop") == 0) {
            cfg.park_with_sigstop = false;
        } else if (strcmp(argv[i], "--no-cover-sleep") == 0) {
            cfg.cover_sleep_enabled = false;
        } else if (strcmp(argv[i], "--pass-fb-file") == 0 && i + 1 < argc) {
            pass_fb_file = argv[++i];
        } else if (strcmp(argv[i], "--pass-touch-file") == 0 && i + 1 < argc) {
            pass_touch_file = argv[++i];
        } else if (strcmp(argv[i], "--pass-stylus-file") == 0 && i + 1 < argc) {
            pass_stylus_file = argv[++i];
        } else if (strcmp(argv[i], "--pass-device-paths") == 0) {
            cfg.pass_device_fds = true;
        } else if (strcmp(argv[i], "--fb-path") == 0 && i + 1 < argc) {
            cfg.fb_path = argv[++i];
        } else if (strcmp(argv[i], "--touch-path") == 0 && i + 1 < argc) {
            cfg.touch_dev_path = argv[++i];
        } else if (strcmp(argv[i], "--stylus-path") == 0 && i + 1 < argc) {
            cfg.stylus_dev_path = argv[++i];
        } else if (strcmp(argv[i], "--dev-input-root") == 0 && i + 1 < argc) {
            cfg.dev_input_root = argv[++i];
        } else if (strcmp(argv[i], "--sysfs-input-root") == 0 && i + 1 < argc) {
            cfg.sysfs_input_root = argv[++i];
        } else if (strcmp(argv[i], "--log-fifo") == 0 && i + 1 < argc) {
            cfg.log_fifo_path = argv[++i];
        } else if (strcmp(argv[i], "--log-file") == 0 && i + 1 < argc) {
            cfg.log_file_path = argv[++i];
        } else if (strcmp(argv[i], "--log-max-bytes") == 0 && i + 1 < argc) {
            cfg.log_max_bytes = (size_t)strtoull(argv[++i], NULL, 10);
        } else if (strcmp(argv[i], "--") == 0) {
            for (int j = i + 1; j < argc && app_argc + 1 < 16; ++j) {
                app_argv_buf[app_argc++] = argv[j];
            }
            break;
        } else {
            fprintf(stderr, "unknown arg: %s\n", argv[i]);
            return 2;
        }
    }

    if (pass_fb_file) {
        cfg.pass_fb_fd = open(pass_fb_file, O_RDONLY | O_CLOEXEC);
        if (cfg.pass_fb_fd < 0) {
            perror("open --pass-fb-file");
            return 2;
        }
    }
    if (pass_touch_file) {
        cfg.pass_touch_fd = open(pass_touch_file, O_RDONLY | O_CLOEXEC);
        if (cfg.pass_touch_fd < 0) {
            perror("open --pass-touch-file");
            if (cfg.pass_fb_fd >= 0) close(cfg.pass_fb_fd);
            return 2;
        }
    }
    if (pass_stylus_file) {
        cfg.pass_stylus_fd = open(pass_stylus_file, O_RDONLY | O_CLOEXEC);
        if (cfg.pass_stylus_fd < 0) {
            perror("open --pass-stylus-file");
            if (cfg.pass_fb_fd >= 0) close(cfg.pass_fb_fd);
            if (cfg.pass_touch_fd >= 0) close(cfg.pass_touch_fd);
            return 2;
        }
    }

    if (app_argc > 0) {
        app_argv_buf[app_argc] = NULL;
        cfg.app_argv = app_argv_buf;
    }

    int rc = kindle_supervisor_run(&cfg);

    if (cfg.pass_fb_fd >= 0) close(cfg.pass_fb_fd);
    if (cfg.pass_touch_fd >= 0) close(cfg.pass_touch_fd);
    if (cfg.pass_stylus_fd >= 0) close(cfg.pass_stylus_fd);
    return rc;
}
