#define _POSIX_C_SOURCE 200809L

#include "kindle_supervisor_runner.h"

#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#define SUP_DEFAULT_SUSPEND_TIMEOUT_MS 5000U
#define SUP_DEFAULT_COVER_SUSPEND_TIMEOUT_MS 10000U
#define SUP_DEFAULT_RESUME_TIMEOUT_MS 5000U
#define SUP_DEFAULT_WAKE_RETRY_MS 1000U
#define SUP_DEFAULT_MAX_WAKE_RETRIES 5U
#define SUP_DEFAULT_STATUSBAR_TIMEOUT_MS 3000U
#define SUP_APP_EXIT_GRACE_MS 2000U
#define SUP_SIGSTOP_CONFIRM_MS 1000U

static volatile sig_atomic_t g_sup_terminate = 0;
static volatile sig_atomic_t g_sup_child_exited = 0;
static int g_sup_sig_write_fd = -1;

static void sup_signal_handler(int sig) {
    int saved = errno;
    char token = 'S';
    if (sig == SIGCHLD) {
        g_sup_child_exited = 1;
        token = 'C';
    } else {
        g_sup_terminate = 1;
        token = 'T';
    }
    if (g_sup_sig_write_fd >= 0) {
        ssize_t ignored = write(g_sup_sig_write_fd, &token, 1);
        (void)ignored;
    }
    errno = saved;
}

static void sup_drain_pipe(int fd) {
    char buf[64];
    while (read(fd, buf, sizeof(buf)) > 0) {
    }
}

static bool sup_set_nonblock_cloexec(int fd) {
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0 || fcntl(fd, F_SETFL, flags | O_NONBLOCK) != 0) {
        return false;
    }
    int fdflags = fcntl(fd, F_GETFD, 0);
    if (fdflags < 0 || fcntl(fd, F_SETFD, fdflags | FD_CLOEXEC) != 0) {
        return false;
    }
    return true;
}

static bool sup_proc_available(const char *proc_root) {
    const char *root = (proc_root && proc_root[0] != '\0') ? proc_root : "/proc";
    struct stat st;
    return stat(root, &st) == 0 && S_ISDIR(st.st_mode);
}

static bool sup_signal_app(const struct kindle_supervisor_ctx *ctx, int sig) {
    if (!ctx || !ctx->app_running || ctx->app_pid <= 1) {
        return false;
    }
    if (sup_proc_available(ctx->cfg->proc_root)) {
        return kindle_signal_owned_child(ctx->app_pid, ctx->supervisor_pid, sig);
    }
    return kill(ctx->app_pid, sig) == 0;
}

static void sup_split_portrait_token(const char *portrait,
                                     char dir_out[16],
                                     uint32_t *rot_out) {
    snprintf(dir_out, 16, "%s", "NONE");
    *rot_out = 0;
    if (!portrait || portrait[0] == '\0') {
        return;
    }
    const char *colon = strchr(portrait, ':');
    if (!colon || colon == portrait) {
        return;
    }
    size_t dlen = (size_t)(colon - portrait);
    if (dlen >= 16) {
        return;
    }
    uint64_t rot = 0;
    if (!kindle_parse_u64_strict(colon + 1, strlen(colon + 1), &rot) || rot > 3) {
        return;
    }
    memcpy(dir_out, portrait, dlen);
    dir_out[dlen] = '\0';
    *rot_out = (uint32_t)rot;
}

static bool sup_write_native_snapshot(struct kindle_supervisor_ctx *ctx,
                                      const struct kindle_startup_snapshot_result *snap) {
    const char *epdc = (snap && snap->epdc[0] != '\0') ? snap->epdc : "NONE";
    char dir[16];
    uint32_t rot = 0;
    sup_split_portrait_token(snap ? snap->portrait : "", dir, &rot);
    char line[160];
    int n = snprintf(line, sizeof(line), "%llu %s %s %s %u",
                     (unsigned long long)ctx->generation, ctx->nonce, epdc, dir, rot);
    if (n <= 0 || (size_t)n >= sizeof(line)) {
        return false;
    }
    return kindle_private_dir_write_atomic(&ctx->pdir, KINDLE_SUP_REC_NATIVE_SNAPSHOT, line);
}

static bool sup_write_wake_snapshot(struct kindle_supervisor_ctx *ctx,
                                    uint64_t cycle,
                                    const char *epdc,
                                    const char *portrait_dir,
                                    uint32_t fb_rotate) {
    char line[192];
    int n = snprintf(line, sizeof(line), "%llu %s %llu %s %s %u",
                     (unsigned long long)ctx->generation, ctx->nonce,
                     (unsigned long long)cycle, epdc, portrait_dir, fb_rotate);
    if (n <= 0 || (size_t)n >= sizeof(line)) {
        return false;
    }
    return kindle_private_dir_write_atomic(&ctx->pdir, KINDLE_SUP_REC_WAKE_SNAPSHOT, line);
}

static bool sup_read_lifecycle_ready(struct kindle_supervisor_ctx *ctx) {
    char buf[160];
    if (!kindle_private_dir_read_trimmed(&ctx->pdir, KINDLE_SUP_REC_LIFECYCLE_READY,
                                         buf, sizeof(buf))) {
        return false;
    }
    unsigned long long gen = 0;
    char nonce[64] = {0};
    char caps[32] = {0};
    if (sscanf(buf, "%llu %63s %31s", &gen, nonce, caps) != 3) {
        return false;
    }
    if ((uint64_t)gen != ctx->generation || strcmp(nonce, ctx->nonce) != 0) {
        return false;
    }
    ctx->app_framebuffer8_cap = (strcmp(caps, "framebuffer8") == 0);
    return true;
}

static bool sup_read_sleep_ack(struct kindle_supervisor_ctx *ctx,
                               uint64_t expected_cycle,
                               bool *cover_presented_out,
                               bool *ok_out) {
    char buf[192];
    if (!kindle_private_dir_read_trimmed(&ctx->pdir, KINDLE_SUP_REC_SLEEP_ACK,
                                         buf, sizeof(buf))) {
        return false;
    }
    unsigned long long gen = 0;
    char nonce[64] = {0};
    unsigned long long cycle = 0;
    unsigned cover = 0;
    char status[16] = {0};
    if (sscanf(buf, "%llu %63s %llu %u %15s", &gen, nonce, &cycle, &cover, status) != 5) {
        return false;
    }
    if ((uint64_t)gen != ctx->generation || strcmp(nonce, ctx->nonce) != 0 ||
        (uint64_t)cycle != expected_cycle || cover > 1) {
        return false;
    }
    if (strcmp(status, "ok") != 0 && strcmp(status, "err") != 0) {
        return false;
    }
    *cover_presented_out = (cover == 1);
    *ok_out = (strcmp(status, "ok") == 0);
    return true;
}

static bool sup_read_wake_ack(struct kindle_supervisor_ctx *ctx,
                              uint64_t expected_cycle,
                              bool *ok_out) {
    char buf[192];
    if (!kindle_private_dir_read_trimmed(&ctx->pdir, KINDLE_SUP_REC_WAKE_ACK,
                                         buf, sizeof(buf))) {
        return false;
    }
    unsigned long long gen = 0;
    char nonce[64] = {0};
    unsigned long long cycle = 0;
    char status[16] = {0};
    if (sscanf(buf, "%llu %63s %llu %15s", &gen, nonce, &cycle, status) != 4) {
        return false;
    }
    if ((uint64_t)gen != ctx->generation || strcmp(nonce, ctx->nonce) != 0 ||
        (uint64_t)cycle != expected_cycle) {
        return false;
    }
    if (strcmp(status, "ok") != 0 && strcmp(status, "err") != 0) {
        return false;
    }
    *ok_out = (strcmp(status, "ok") == 0);
    return true;
}

static void sup_close_ipc(struct kindle_supervisor_ctx *ctx) {
    if (ctx && ctx->ipc_fd >= 0) {
        close(ctx->ipc_fd);
        ctx->ipc_fd = -1;
    }
}

static uint8_t sup_encode_epdc(const char *epdc) {
    if (!epdc || epdc[0] == '\0') {
        return KINDLE_IPC_EPDC_NONE;
    }
    if (strcmp(epdc, "Y8") == 0) {
        return KINDLE_IPC_EPDC_Y8;
    }
    if (strcmp(epdc, "Y8INV") == 0) {
        return KINDLE_IPC_EPDC_Y8INV;
    }
    if (strcmp(epdc, "FRAMEBUFFER") == 0) {
        return KINDLE_IPC_EPDC_FRAMEBUFFER;
    }
    return KINDLE_IPC_EPDC_NONE;
}

static uint8_t sup_encode_portrait(const char *dir) {
    if (!dir || dir[0] == '\0') {
        return KINDLE_IPC_PORTRAIT_NONE;
    }
    if (strcmp(dir, "FIXED") == 0) {
        return KINDLE_IPC_PORTRAIT_FIXED;
    }
    if (strcmp(dir, "CALIBRATED") == 0) {
        return KINDLE_IPC_PORTRAIT_CALIBRATED;
    }
    if (strcmp(dir, "U") == 0) {
        return KINDLE_IPC_PORTRAIT_UP;
    }
    if (strcmp(dir, "D") == 0) {
        return KINDLE_IPC_PORTRAIT_DOWN;
    }
    return KINDLE_IPC_PORTRAIT_NONE;
}

static uint8_t sup_encode_launch_mode(const char *mode) {
    if (!mode || mode[0] == '\0' || strcmp(mode, "normal") == 0) {
        return KINDLE_IPC_MODE_NORMAL;
    }
    if (strcmp(mode, "resume") == 0) {
        return KINDLE_IPC_MODE_RESUME;
    }
    if (strcmp(mode, "native-return") == 0) {
        return KINDLE_IPC_MODE_NATIVE_RETURN;
    }
    return KINDLE_IPC_MODE_NORMAL;
}

static void sup_handle_ipc_async_msg(struct kindle_supervisor_ctx *ctx,
                                     const struct kindle_ipc_msg *msg) {
    if (!ctx || !msg || msg->generation != ctx->generation) {
        return;
    }
    if (msg->msg_type == KINDLE_IPC_MSG_LIFECYCLE_READY) {
        ctx->ipc_peer_ready = true;
        ctx->app_framebuffer8_cap = (msg->flags & KINDLE_IPC_FLAG_FRAMEBUFFER8_CAP) != 0;
    } else if (msg->msg_type == KINDLE_IPC_MSG_ORDINARY_EXIT) {
        uint32_t pid = 0;
        if (kindle_ipc_msg_extract_pid(msg, &pid) && (pid_t)pid == ctx->app_pid) {
            ctx->ipc_peer_ready = true;
            ctx->ipc_ordinary_exit = true;
        }
    }
}

/* Drain all queued messages from `ctx->ipc_fd`.
 * Returns true if peer hangup/close (`POLLHUP`/EOF) was observed. */
static bool sup_drain_ipc_socket(struct kindle_supervisor_ctx *ctx) {
    if (!ctx || ctx->ipc_fd < 0) {
        return false;
    }
    for (;;) {
        struct kindle_ipc_msg msg;
        int r = kindle_ipc_recv(ctx->ipc_fd, &msg, 0);
        if (r == 1) {
            sup_handle_ipc_async_msg(ctx, &msg);
        } else if (r == 0) {
            return false;
        } else {
            sup_close_ipc(ctx);
            return true;
        }
    }
}

static bool sup_has_explicit_upstart_socket(const struct kindle_supervisor_config *cfg) {
    return cfg && cfg->upstart_socket && cfg->upstart_socket[0] != '\0' &&
           strcmp(cfg->upstart_socket, "none") != 0;
}

static bool sup_should_prestart_sb_probe(const struct kindle_supervisor_config *cfg) {
    if (!cfg || cfg->skip_display_takeover || !cfg->manage_statusbar) {
        return false;
    }
    if (cfg->upstart_socket && cfg->upstart_socket[0] != '\0') {
        return strcmp(cfg->upstart_socket, "none") == 0;
    }
#if defined(__linux__)
    return false;
#else
    return true;
#endif
}

static bool sup_has_ordinary_exit(const struct kindle_supervisor_ctx *ctx) {
    if (ctx->ipc_ordinary_exit) {
        return true;
    }
    char buf[160];
    if (!kindle_private_dir_read_trimmed(&ctx->pdir, KINDLE_SUP_REC_ORDINARY_EXIT,
                                         buf, sizeof(buf))) {
        return false;
    }
    unsigned long long gen = 0;
    char nonce[64] = {0};
    long long pid = 0;
    if (sscanf(buf, "%llu %63s %lld", &gen, nonce, &pid) != 3) {
        return false;
    }
    return (uint64_t)gen == ctx->generation &&
           strcmp(nonce, ctx->nonce) == 0 &&
           (pid_t)pid == ctx->app_pid;
}

static bool sup_run_snapshot(struct kindle_supervisor_ctx *ctx, bool with_cover_sleep) {
    memset(&ctx->last_snapshot, 0, sizeof(ctx->last_snapshot));
    ctx->last_snapshot.cover_sleep = -1;
    ctx->last_snapshot.power_active = -1;
    struct kindle_dbus_client *dbus = kindle_power_observer_dbus(&ctx->power_obs);
    if (!dbus) {
        return false;
    }
    struct kindle_startup_snapshot_opts opts;
    memset(&opts, 0, sizeof(opts));
    opts.profile = ctx->cfg->device_profile ? ctx->cfg->device_profile : "scribe";
    opts.wm_comm = (ctx->cfg->wm_comms && ctx->cfg->wm_comms[0]) ? ctx->cfg->wm_comms[0] : "awesome";
    opts.with_cover_sleep = with_cover_sleep;
    opts.with_native_theme = true;
    opts.proc_root = ctx->cfg->proc_root;
    opts.dev_input_root = ctx->cfg->dev_input_root;
    opts.sysfs_input_root = ctx->cfg->sysfs_input_root;
    opts.fb_path = ctx->cfg->fb_path;
    opts.fb_rotate_override = ctx->cfg->fb_rotate_override;
    opts.skip_wm_scan = ctx->cfg->skip_display_takeover;
    opts.strict_blanket_modules = ctx->cfg->strict_blanket_modules;
    opts.verify_epdc_stable = ctx->cfg->verify_epdc_stable;
    opts.sensor_override = ctx->cfg->skip_display_takeover ? 1 : 0;

    uint64_t deadline = kindle_monotonic_ms() + 1500U;
    if (kindle_startup_snapshot_run(dbus, &opts, deadline, &ctx->last_snapshot)) {
        if (with_cover_sleep) {
            ctx->cover_sleep_supported = (ctx->last_snapshot.cover_sleep == 1);
        }
    }
    return !opts.skip_wm_scan && ctx->last_snapshot.wm_state[0] != '\0';
}

static bool sup_take_display(struct kindle_supervisor_ctx *ctx,
                             struct kindle_statusbar_probe *prestarted_sb_probe,
                             bool reuse_snapshot_wm) {
    if (ctx->display_ctl.display_owned) {
        if (prestarted_sb_probe) {
            kindle_display_statusbar_probe_abort(prestarted_sb_probe);
        }
        return true;
    }

    struct kindle_statusbar_probe local_sb_probe;
    kindle_statusbar_probe_init(&local_sb_probe);
    struct kindle_statusbar_probe *sb_probe =
        (prestarted_sb_probe && prestarted_sb_probe->pid > 1)
            ? prestarted_sb_probe
            : &local_sb_probe;
    if (sup_should_prestart_sb_probe(ctx->cfg) && sb_probe->pid <= 1) {
        kindle_display_statusbar_probe_start(sb_probe);
    }

    if (ctx->cfg->on_before_take_display &&
        !ctx->cfg->on_before_take_display(ctx, ctx->cfg->user_data)) {
        kindle_display_statusbar_probe_abort(sb_probe);
        return false;
    }
    unsigned sb_timeout = ctx->cfg->statusbar_timeout_ms
                              ? ctx->cfg->statusbar_timeout_ms
                              : SUP_DEFAULT_STATUSBAR_TIMEOUT_MS;
    if (ctx->cfg->skip_display_takeover) {
        if (ctx->cfg->manage_statusbar && sup_has_explicit_upstart_socket(ctx->cfg)) {
            bool sb_ok = kindle_display_statusbar_quiesce(&ctx->display_ctl, sb_probe,
                                                          sb_timeout,
                                                          ctx->cfg->strict_display_ctl,
                                                          true);
            if (!sb_ok && ctx->cfg->strict_display_ctl) {
                return false;
            }
        } else {
            kindle_display_statusbar_probe_abort(sb_probe);
            ctx->display_ctl.statusbar_quiesced = true;
        }
        ctx->display_ctl.display_owned = true;
        if (ctx->cfg->on_after_take_display &&
            !ctx->cfg->on_after_take_display(ctx, ctx->cfg->user_data)) {
            return false;
        }
        return true;
    }

    if (ctx->cfg->manage_statusbar) {
        bool sb_ok = kindle_display_statusbar_quiesce(&ctx->display_ctl, sb_probe,
                                                      sb_timeout,
                                                      ctx->cfg->strict_display_ctl,
                                                      true);
        if (!sb_ok && ctx->cfg->strict_display_ctl) {
            return false;
        }
    } else {
        kindle_display_statusbar_probe_abort(sb_probe);
    }

    static const char *const k_default_wms[] = {"awesome", NULL};
    const char *const *wms = ctx->cfg->wm_comms ? ctx->cfg->wm_comms : k_default_wms;
    bool can_reuse_wm = reuse_snapshot_wm &&
                        ctx->last_snapshot.wm_state[0] != '\0' &&
                        (!ctx->cfg->proc_root || strcmp(ctx->cfg->proc_root, "/proc") == 0);
    for (size_t i = 0; wms[i] != NULL; ++i) {
        bool wm_ok = false;
        if (i == 0 && can_reuse_wm) {
            wm_ok = kindle_display_pause_wm_pids(&ctx->display_ctl,
                                                 ctx->last_snapshot.wm_pids,
                                                 ctx->last_snapshot.wm_count,
                                                 ctx->cfg->strict_display_ctl);
        } else {
            wm_ok = kindle_display_pause_wm_comm(&ctx->display_ctl, wms[i],
                                                 ctx->cfg->strict_display_ctl);
        }
        if (!wm_ok && ctx->cfg->strict_display_ctl) {
            kindle_display_resume_wm(&ctx->display_ctl);
            if (ctx->cfg->manage_statusbar) {
                kindle_display_statusbar_restore(&ctx->display_ctl, sb_timeout);
            }
            return false;
        }
    }

    ctx->display_ctl.display_owned = true;
    if (ctx->cfg->on_after_take_display &&
        !ctx->cfg->on_after_take_display(ctx, ctx->cfg->user_data)) {
        return false;
    }
    return true;
}

static void sup_release_display(struct kindle_supervisor_ctx *ctx,
                                bool do_xrefresh,
                                enum kindle_sup_release_reason reason) {
    if (!ctx->display_ctl.display_owned &&
        !ctx->display_ctl.statusbar_restore_required &&
        ctx->display_ctl.wm_list.count == 0) {
        return;
    }
    if (ctx->cfg->on_before_release_display) {
        (void)ctx->cfg->on_before_release_display(ctx, reason, ctx->cfg->user_data);
    }
    unsigned sb_timeout = ctx->cfg->statusbar_timeout_ms
                              ? ctx->cfg->statusbar_timeout_ms
                              : SUP_DEFAULT_STATUSBAR_TIMEOUT_MS;
    if (!ctx->cfg->skip_display_takeover) {
        (void)kindle_display_resume_wm(&ctx->display_ctl);
        if (ctx->cfg->manage_statusbar) {
            (void)kindle_display_statusbar_restore(&ctx->display_ctl, sb_timeout);
        }
        if (do_xrefresh) {
            (void)kindle_display_xrefresh(NULL, 2000U);
        }
    } else if (ctx->cfg->manage_statusbar &&
               (ctx->display_ctl.statusbar_stopped ||
                ctx->display_ctl.statusbar_restore_required)) {
        (void)kindle_display_statusbar_restore(&ctx->display_ctl, sb_timeout);
    }
    ctx->display_ctl.display_owned = false;
    ctx->cover_sleep_active = false;
}

static void sup_signal_display_ready(struct kindle_supervisor_ctx *ctx) {
    char line[128];
    snprintf(line, sizeof(line), "%llu %s",
             (unsigned long long)ctx->generation, ctx->nonce);
    (void)kindle_private_dir_write_atomic(&ctx->pdir, KINDLE_SUP_REC_DISPLAY_READY, line);

    if (ctx->ipc_fd >= 0) {
        struct kindle_ipc_msg msg;
        kindle_ipc_msg_display_ready(&msg, ctx->generation);
        (void)kindle_ipc_send(ctx->ipc_fd, &msg, 200);
    }

    if (ctx->cfg->wait_display_ready) {
        char fifo_path[PATH_MAX];
        if (kindle_join_path(fifo_path, ctx->lock_dir, KINDLE_SUP_REC_DISPLAY_FIFO)) {
            int fd = open(fifo_path, O_WRONLY | O_NONBLOCK | O_CLOEXEC);
            if (fd >= 0) {
                const char ready = 'R';
                ssize_t ignored = write(fd, &ready, 1);
                (void)ignored;
                close(fd);
            }
        }
    }
}

static bool sup_spawn_app(struct kindle_supervisor_ctx *ctx,
                          const char *mode,
                          bool wait_display_ready) {
    sup_close_ipc(ctx);
    ctx->ipc_peer_ready = false;
    ctx->ipc_ordinary_exit = false;

    int ipc_pair[2] = {-1, -1};
    if (ctx->cfg->enable_ipc_socket) {
        if (!kindle_ipc_pair_create(ipc_pair)) {
            return false;
        }
    }

    char gen_buf[32];
    snprintf(gen_buf, sizeof(gen_buf), "%llu", (unsigned long long)ctx->generation);

    pid_t pid = fork();
    if (pid < 0) {
        if (ipc_pair[0] >= 0) close(ipc_pair[0]);
        if (ipc_pair[1] >= 0) close(ipc_pair[1]);
        return false;
    }
    if (pid == 0) {
        /* Restore default signal dispositions in the child. */
        signal(SIGTERM, SIG_DFL);
        signal(SIGINT, SIG_DFL);
        signal(SIGHUP, SIG_DFL);
        signal(SIGCHLD, SIG_DFL);
        signal(SIGPIPE, SIG_DFL);

        if (ipc_pair[0] >= 0) {
            close(ipc_pair[0]);
        }
        if (ipc_pair[1] >= 0) {
            if (!kindle_ipc_prepare_child_fd(ipc_pair[1])) {
                _exit(127);
            }
        } else {
            unsetenv(KINDLE_SUP_IPC_FD);
        }

        if (ctx->cfg->app_stdout_fd >= 0 && ctx->cfg->app_stdout_fd != STDOUT_FILENO) {
            (void)dup2(ctx->cfg->app_stdout_fd, STDOUT_FILENO);
        }
        if (ctx->cfg->app_stderr_fd >= 0 && ctx->cfg->app_stderr_fd != STDERR_FILENO) {
            (void)dup2(ctx->cfg->app_stderr_fd, STDERR_FILENO);
        }

        setenv(KINDLE_SUP_ENV_DIR, ctx->lock_dir, 1);
        setenv(KINDLE_SUP_ENV_GEN, gen_buf, 1);
        setenv(KINDLE_SUP_ENV_NONCE, ctx->nonce, 1);
        setenv(KINDLE_SUP_ENV_MODE, mode ? mode : "normal", 1);
        setenv(KINDLE_SUP_ENV_WAIT_DISPLAY, wait_display_ready ? "1" : "0", 1);
        if (ctx->restart_env_key[0] != '\0') {
            setenv(ctx->restart_env_key, ctx->restart_env_val, 1);
        }

        if (ctx->cfg->app_argv && ctx->cfg->app_argv[0]) {
            execv(ctx->exec_path, ctx->cfg->app_argv);
        } else {
            char *const fallback_argv[] = {ctx->exec_path, NULL};
            execv(ctx->exec_path, fallback_argv);
        }
        _exit(127);
    }

    if (ipc_pair[1] >= 0) {
        close(ipc_pair[1]);
    }
    ctx->ipc_fd = ipc_pair[0];

    ctx->app_pid = pid;
    ctx->app_birth = 0;
    ctx->app_running = true;
    ctx->app_sigstopped = false;
    ctx->app_framebuffer8_cap = false;

    if (ctx->ipc_fd >= 0) {
        const char *epdc_str = (ctx->last_snapshot.epdc[0] != '\0')
                                   ? ctx->last_snapshot.epdc
                                   : "NONE";
        char dir[16];
        uint32_t rot = 0;
        sup_split_portrait_token(ctx->last_snapshot.portrait, dir, &rot);
        struct kindle_ipc_msg hello;
        kindle_ipc_msg_hello_snapshot(&hello,
                                      ctx->generation,
                                      sup_encode_epdc(epdc_str),
                                      sup_encode_portrait(dir),
                                      (uint8_t)rot,
                                      sup_encode_launch_mode(mode),
                                      wait_display_ready);
        (void)kindle_ipc_send(ctx->ipc_fd, &hello, 500);
    }

    struct kindle_proc_info pinfo;
    if (kindle_read_proc_info(pid, &pinfo)) {
        ctx->app_birth = pinfo.birth;
    }

    char pid_str[32];
    char birth_str[32];
    snprintf(pid_str, sizeof(pid_str), "%lld", (long long)pid);
    snprintf(birth_str, sizeof(birth_str), "%llu", (unsigned long long)ctx->app_birth);
    (void)kindle_private_dir_write_atomic(&ctx->pdir, KINDLE_SUP_REC_APP_PID, pid_str);
    (void)kindle_private_dir_write_atomic(&ctx->pdir, KINDLE_SUP_REC_APP_BIRTH, birth_str);
    return true;
}

static bool sup_reap_app_nonblocking(struct kindle_supervisor_ctx *ctx, int *exit_code_out) {
    if (!ctx->app_running || ctx->app_pid <= 1) {
        return false;
    }
    int status = 0;
    pid_t r = waitpid(ctx->app_pid, &status, WNOHANG);
    if (r == ctx->app_pid) {
        (void)sup_drain_ipc_socket(ctx);
        sup_close_ipc(ctx);
        ctx->ipc_peer_ready = false;
        ctx->app_running = false;
        ctx->app_sigstopped = false;
        if (exit_code_out) {
            if (WIFEXITED(status)) {
                *exit_code_out = WEXITSTATUS(status);
            } else if (WIFSIGNALED(status)) {
                *exit_code_out = 128 + WTERMSIG(status);
            } else {
                *exit_code_out = 1;
            }
        }
        return true;
    }
    if (r < 0 && errno == ECHILD) {
        (void)sup_drain_ipc_socket(ctx);
        sup_close_ipc(ctx);
        ctx->ipc_peer_ready = false;
        ctx->app_running = false;
        ctx->app_sigstopped = false;
        if (exit_code_out) {
            *exit_code_out = 1;
        }
        return true;
    }
    return false;
}

static void sup_kill_app(struct kindle_supervisor_ctx *ctx, unsigned grace_ms) {
    if (!ctx->app_running || ctx->app_pid <= 1) {
        sup_close_ipc(ctx);
        ctx->ipc_peer_ready = false;
        return;
    }
    if (ctx->app_sigstopped) {
        (void)sup_signal_app(ctx, SIGCONT);
        ctx->app_sigstopped = false;
    }
    (void)sup_signal_app(ctx, SIGTERM);
    uint64_t deadline = kindle_monotonic_ms() + grace_ms;
    while (kindle_monotonic_ms() < deadline) {
        if (sup_reap_app_nonblocking(ctx, NULL)) {
            return;
        }
        kindle_sleep_ms(20U);
    }
    (void)sup_signal_app(ctx, SIGKILL);
    uint64_t kill_deadline = kindle_monotonic_ms() + 1000U;
    while (kindle_monotonic_ms() < kill_deadline) {
        if (sup_reap_app_nonblocking(ctx, NULL)) {
            return;
        }
        kindle_sleep_ms(20U);
    }
    sup_close_ipc(ctx);
    ctx->ipc_peer_ready = false;
    ctx->app_running = false;
    ctx->app_sigstopped = false;
}

static bool sup_can_use_cover_sleep(const struct kindle_supervisor_ctx *ctx) {
    if (!ctx->cfg->cover_sleep_enabled || !ctx->cover_sleep_supported) {
        return false;
    }
    const char *passcode = ctx->cfg->passcode_marker_path
                               ? ctx->cfg->passcode_marker_path
                               : KINDLE_DEFAULT_PASSCODE_MARKER;
    if (ctx->cfg->skip_display_takeover) {
        if (!ctx->display_ctl.statusbar_quiesced) {
            return false;
        }
        struct stat st;
        return stat(passcode, &st) != 0;
    }
    return kindle_cover_sleep_can_own_display(ctx->cover_sleep_supported,
                                              &ctx->display_ctl, passcode);
}

static void sup_confirm_sigstop(struct kindle_supervisor_ctx *ctx) {
    if (!ctx->cfg->park_with_sigstop || !ctx->app_running) {
        return;
    }
    (void)sup_signal_app(ctx, SIGSTOP);
    ctx->app_sigstopped = true;
    if (!sup_proc_available(ctx->cfg->proc_root)) {
        return;
    }
    uint64_t deadline = kindle_monotonic_ms() + SUP_SIGSTOP_CONFIRM_MS;
    while (kindle_monotonic_ms() < deadline) {
        struct kindle_proc_info pinfo;
        if (kindle_read_proc_info(ctx->app_pid, &pinfo) &&
            (pinfo.state == 'T' || pinfo.state == 't')) {
            return;
        }
        kindle_sleep_ms(10U);
    }
}

static void sup_handle_sleep_entry(struct kindle_supervisor_ctx *ctx, int sig_pipe_fd) {
    if (ctx->sleep_cycle.phase != KINDLE_SUP_SLEEP_RUNNING || !ctx->app_running) {
        return;
    }
    if (ctx->ipc_fd >= 0) {
        (void)sup_drain_ipc_socket(ctx);
    }
    if (!ctx->ipc_peer_ready) {
        (void)sup_read_lifecycle_ready(ctx);
    }

    bool allow_cover = sup_can_use_cover_sleep(ctx);
    unsigned timeout_ms = allow_cover
                              ? (ctx->cfg->cover_suspend_timeout_ms
                                     ? ctx->cfg->cover_suspend_timeout_ms
                                     : SUP_DEFAULT_COVER_SUSPEND_TIMEOUT_MS)
                              : (ctx->cfg->suspend_timeout_ms
                                     ? ctx->cfg->suspend_timeout_ms
                                     : SUP_DEFAULT_SUSPEND_TIMEOUT_MS);
    ctx->sleep_cycle.suspend_timeout_ms = timeout_ms;

    uint64_t now = kindle_monotonic_ms();
    if (!kindle_sup_sleep_begin_suspend(&ctx->sleep_cycle, now)) {
        return;
    }
    uint64_t cycle = ctx->sleep_cycle.cycle;

    if (ctx->ipc_fd >= 0) {
        struct kindle_ipc_msg sreq;
        kindle_ipc_msg_sleep_req(&sreq, ctx->generation, cycle, allow_cover);
        (void)kindle_ipc_send(ctx->ipc_fd, &sreq, 200);
    }
    if (!ctx->ipc_peer_ready) {
        char req[160];
        snprintf(req, sizeof(req), "%llu %s %llu %u",
                 (unsigned long long)ctx->generation, ctx->nonce,
                 (unsigned long long)cycle, allow_cover ? 1U : 0U);
        (void)kindle_private_dir_write_atomic(&ctx->pdir, KINDLE_SUP_REC_SLEEP_REQUEST, req);
        (void)sup_signal_app(ctx, SIGUSR1);
    }

    uint64_t deadline = now + timeout_ms;
    bool acked = false;
    bool cover_presented = false;
    bool ack_ok = false;

    while (!g_sup_terminate) {
        if (ctx->ipc_fd >= 0) {
            bool peer_closed = false;
            while (ctx->ipc_fd >= 0) {
                struct kindle_ipc_msg msg;
                int r = kindle_ipc_recv(ctx->ipc_fd, &msg, 0);
                if (r == 1) {
                    if (msg.msg_type == KINDLE_IPC_MSG_SLEEP_ACK &&
                        msg.generation == ctx->generation &&
                        msg.cycle == cycle) {
                        ctx->ipc_peer_ready = true;
                        cover_presented = (msg.flags & KINDLE_IPC_FLAG_COVER_PRESENTED) != 0;
                        ack_ok = (msg.flags & KINDLE_IPC_FLAG_OK) != 0;
                        acked = true;
                        break;
                    }
                    sup_handle_ipc_async_msg(ctx, &msg);
                } else if (r == 0) {
                    break;
                } else {
                    sup_close_ipc(ctx);
                    peer_closed = true;
                    break;
                }
            }
            if (acked) {
                break;
            }
            if (peer_closed && ctx->ipc_peer_ready) {
                (void)sup_reap_app_nonblocking(ctx, NULL);
                break;
            }
        }
        if (sup_reap_app_nonblocking(ctx, NULL)) {
            break;
        }
        if (!ctx->ipc_peer_ready &&
            sup_read_sleep_ack(ctx, cycle, &cover_presented, &ack_ok)) {
            acked = true;
            break;
        }
        uint64_t cur = kindle_monotonic_ms();
        if (cur >= deadline) {
            break;
        }
        uint64_t rem = deadline - cur;
        int wait_ms = ctx->ipc_peer_ready
                          ? (rem > (uint64_t)INT_MAX ? INT_MAX : (int)rem)
                          : (rem > 20ULL ? 20 : (int)rem);
        struct pollfd pfds[2];
        nfds_t nfds = 0;
        if (sig_pipe_fd >= 0) {
            pfds[nfds].fd = sig_pipe_fd;
            pfds[nfds].events = POLLIN;
            pfds[nfds].revents = 0;
            nfds++;
        }
        if (ctx->ipc_fd >= 0) {
            pfds[nfds].fd = ctx->ipc_fd;
            pfds[nfds].events = POLLIN | POLLHUP | POLLERR;
            pfds[nfds].revents = 0;
            nfds++;
        }
        if (nfds > 0) {
            int pr = poll(pfds, nfds, wait_ms);
            if (pr > 0 && sig_pipe_fd >= 0 && (pfds[0].revents & POLLIN)) {
                sup_drain_pipe(sig_pipe_fd);
                g_sup_child_exited = 0;
            }
        } else {
            kindle_sleep_ms((unsigned)wait_ms);
        }
    }

    if (acked && ack_ok && ctx->app_running) {
        sup_confirm_sigstop(ctx);
        bool keep_cover = allow_cover && cover_presented;
        (void)kindle_sup_sleep_ack_suspend(&ctx->sleep_cycle, cycle, keep_cover);
        ctx->cover_sleep_active = keep_cover;
        if (!keep_cover) {
            sup_release_display(ctx, false, KINDLE_SUP_RELEASE_SLEEP_STOCK);
        }
        return;
    }

    /* Timeout, error, or unexpected exit during suspend: fallback cleanly. */
    sup_kill_app(ctx, 500U);
    sup_release_display(ctx, false, KINDLE_SUP_RELEASE_SLEEP_TIMEOUT);
    ctx->sleep_cycle.phase = KINDLE_SUP_SLEEP_SUSPENDED;
    ctx->sleep_cycle.cover_presented = false;
    if (ctx->cfg->cold_restart_on_sleep_timeout) {
        ctx->pending_cold_restart = true;
    } else {
        g_sup_terminate = 1;
    }
}

static bool sup_wait_power_active(const struct kindle_supervisor_ctx *ctx) {
    if (ctx->cfg->skip_wake_power_check) {
        return true;
    }
    for (int attempt = 0; attempt < 3 && !g_sup_terminate; ++attempt) {
        if (kindle_cover_wake_power_is_active(ctx->cfg->dbus_socket, 1500U, true)) {
            return true;
        }
        kindle_sleep_ms(200U);
    }
    return false;
}

static void sup_handle_wake_exit(struct kindle_supervisor_ctx *ctx,
                                 enum kindle_power_event ev,
                                 int sig_pipe_fd) {
    if (ctx->sleep_cycle.phase != KINDLE_SUP_SLEEP_SUSPENDED) {
        return;
    }
    (void)sup_wait_power_active(ctx);

    if (ctx->pending_cold_restart || !ctx->app_running) {
        ctx->pending_cold_restart = false;
        struct kindle_statusbar_probe sb_probe;
        kindle_statusbar_probe_init(&sb_probe);
        if (!ctx->display_ctl.display_owned && sup_should_prestart_sb_probe(ctx->cfg)) {
            kindle_display_statusbar_probe_start(&sb_probe);
        }
        bool wm_fresh = sup_run_snapshot(ctx, ctx->cfg->cover_sleep_enabled);
        (void)sup_write_native_snapshot(ctx, &ctx->last_snapshot);
        if (!sup_take_display(ctx, &sb_probe, wm_fresh)) {
            g_sup_terminate = 1;
            return;
        }
        sup_signal_display_ready(ctx);
        if (!sup_spawn_app(ctx, "resume", false)) {
            g_sup_terminate = 1;
            return;
        }
        ctx->sleep_cycle.phase = KINDLE_SUP_SLEEP_RUNNING;
        ctx->sleep_cycle.cover_presented = false;
        ctx->sleep_cycle.wake_queued = false;
        return;
    }

    uint64_t now = kindle_monotonic_ms();
    if (!kindle_sup_sleep_request_resume(&ctx->sleep_cycle, now)) {
        return;
    }
    uint64_t cycle = ctx->sleep_cycle.cycle;

    const char *wake_epdc_str = "NONE";
    char wake_dir[16];
    uint32_t wake_rot = 0;
    snprintf(wake_dir, sizeof(wake_dir), "%s", "NONE");

    bool fast_calibrated = ctx->cover_sleep_active ||
                           (ev == KINDLE_POWER_EVENT_EXITING_SCREEN_SAVER &&
                            ctx->app_framebuffer8_cap);
    if (fast_calibrated) {
        if (!ctx->display_ctl.display_owned) {
            (void)sup_take_display(ctx, NULL, false);
        }
        wake_epdc_str = "FRAMEBUFFER";
        snprintf(wake_dir, sizeof(wake_dir), "%s", "CALIBRATED");
        wake_rot = 0U;
    } else {
        struct kindle_statusbar_probe sb_probe;
        kindle_statusbar_probe_init(&sb_probe);
        if (!ctx->display_ctl.display_owned && sup_should_prestart_sb_probe(ctx->cfg)) {
            kindle_display_statusbar_probe_start(&sb_probe);
        }
        bool wm_fresh = sup_run_snapshot(ctx, ctx->cfg->cover_sleep_enabled);
        (void)sup_take_display(ctx, &sb_probe, wm_fresh);
        wake_epdc_str = ctx->last_snapshot.epdc[0] ? ctx->last_snapshot.epdc : "NONE";
        sup_split_portrait_token(ctx->last_snapshot.portrait, wake_dir, &wake_rot);
    }

    if (ctx->ipc_fd >= 0) {
        struct kindle_ipc_msg wmsg;
        kindle_ipc_msg_wake_req(&wmsg,
                                ctx->generation,
                                cycle,
                                true,
                                sup_encode_epdc(wake_epdc_str),
                                sup_encode_portrait(wake_dir),
                                (uint8_t)wake_rot);
        (void)kindle_ipc_send(ctx->ipc_fd, &wmsg, 200);
    }
    if (!ctx->ipc_peer_ready) {
        (void)sup_write_wake_snapshot(ctx, cycle, wake_epdc_str, wake_dir, wake_rot);
        char wreq[160];
        snprintf(wreq, sizeof(wreq), "%llu %s %llu",
                 (unsigned long long)ctx->generation, ctx->nonce,
                 (unsigned long long)cycle);
        (void)kindle_private_dir_write_atomic(&ctx->pdir, KINDLE_SUP_REC_WAKE_REQUEST, wreq);
    } else if (ctx->app_sigstopped || ctx->cfg->park_with_sigstop) {
        (void)sup_signal_app(ctx, SIGCONT);
        ctx->app_sigstopped = false;
    }

    unsigned retry_ms = ctx->cfg->wake_retry_interval_ms
                            ? ctx->cfg->wake_retry_interval_ms
                            : SUP_DEFAULT_WAKE_RETRY_MS;
    unsigned max_retries = ctx->cfg->max_wake_retries
                               ? ctx->cfg->max_wake_retries
                               : SUP_DEFAULT_MAX_WAKE_RETRIES;
    unsigned timeout_ms = ctx->cfg->resume_timeout_ms
                              ? ctx->cfg->resume_timeout_ms
                              : SUP_DEFAULT_RESUME_TIMEOUT_MS;

    uint64_t deadline = kindle_monotonic_ms() + timeout_ms;
    uint64_t next_retry = 0;
    unsigned retries = 0;
    bool acked = false;
    bool ack_ok = false;

    while (!g_sup_terminate) {
        if (ctx->ipc_fd >= 0) {
            bool peer_closed = false;
            while (ctx->ipc_fd >= 0) {
                struct kindle_ipc_msg msg;
                int r = kindle_ipc_recv(ctx->ipc_fd, &msg, 0);
                if (r == 1) {
                    if (msg.msg_type == KINDLE_IPC_MSG_WAKE_ACK &&
                        msg.generation == ctx->generation &&
                        msg.cycle == cycle) {
                        ctx->ipc_peer_ready = true;
                        ack_ok = (msg.flags & KINDLE_IPC_FLAG_OK) != 0;
                        acked = true;
                        break;
                    }
                    sup_handle_ipc_async_msg(ctx, &msg);
                } else if (r == 0) {
                    break;
                } else {
                    sup_close_ipc(ctx);
                    peer_closed = true;
                    break;
                }
            }
            if (acked) {
                break;
            }
            if (peer_closed && ctx->ipc_peer_ready) {
                (void)sup_reap_app_nonblocking(ctx, NULL);
                if (sup_has_ordinary_exit(ctx)) {
                    (void)kindle_sup_sleep_ack_resume(&ctx->sleep_cycle, cycle);
                    ctx->cover_sleep_active = false;
                    return;
                }
                break;
            }
        }
        if (!ctx->ipc_peer_ready && sup_read_wake_ack(ctx, cycle, &ack_ok)) {
            acked = true;
            break;
        }
        if (sup_reap_app_nonblocking(ctx, NULL)) {
            if (sup_has_ordinary_exit(ctx)) {
                (void)kindle_sup_sleep_ack_resume(&ctx->sleep_cycle, cycle);
                ctx->cover_sleep_active = false;
                return;
            }
            break;
        }
        uint64_t cur = kindle_monotonic_ms();
        if (cur >= deadline) {
            break;
        }
        if (!ctx->ipc_peer_ready && cur >= next_retry && retries <= max_retries) {
            if (ctx->app_sigstopped || ctx->cfg->park_with_sigstop) {
                (void)sup_signal_app(ctx, SIGCONT);
                ctx->app_sigstopped = false;
            }
            (void)sup_signal_app(ctx, SIGUSR2);
            retries++;
            next_retry = cur + retry_ms;
        }
        uint64_t rem = deadline - cur;
        int wait_ms = ctx->ipc_peer_ready
                          ? (rem > (uint64_t)INT_MAX ? INT_MAX : (int)rem)
                          : (rem > 20ULL ? 20 : (int)rem);
        struct pollfd pfds[2];
        nfds_t nfds = 0;
        if (sig_pipe_fd >= 0) {
            pfds[nfds].fd = sig_pipe_fd;
            pfds[nfds].events = POLLIN;
            pfds[nfds].revents = 0;
            nfds++;
        }
        if (ctx->ipc_fd >= 0) {
            pfds[nfds].fd = ctx->ipc_fd;
            pfds[nfds].events = POLLIN | POLLHUP | POLLERR;
            pfds[nfds].revents = 0;
            nfds++;
        }
        if (nfds > 0) {
            int pr = poll(pfds, nfds, wait_ms);
            if (pr > 0 && sig_pipe_fd >= 0 && (pfds[0].revents & POLLIN)) {
                sup_drain_pipe(sig_pipe_fd);
                g_sup_child_exited = 0;
            }
        } else {
            kindle_sleep_ms((unsigned)wait_ms);
        }
    }

    if (acked && ack_ok && ctx->app_running) {
        (void)kindle_sup_sleep_ack_resume(&ctx->sleep_cycle, cycle);
        ctx->cover_sleep_active = false;
        return;
    }

    if (sup_has_ordinary_exit(ctx)) {
        (void)kindle_sup_sleep_ack_resume(&ctx->sleep_cycle, cycle);
        ctx->cover_sleep_active = false;
        return;
    }

    /* Resume failed or timed out: cold-restart app if allowed. */
    sup_kill_app(ctx, 500U);
    if (ctx->cfg->cold_restart_on_sleep_timeout && !g_sup_terminate) {
        struct kindle_statusbar_probe sb_probe;
        kindle_statusbar_probe_init(&sb_probe);
        if (!ctx->display_ctl.display_owned && sup_should_prestart_sb_probe(ctx->cfg)) {
            kindle_display_statusbar_probe_start(&sb_probe);
        }
        bool wm_fresh = sup_run_snapshot(ctx, ctx->cfg->cover_sleep_enabled);
        (void)sup_write_native_snapshot(ctx, &ctx->last_snapshot);
        if (!ctx->display_ctl.display_owned) {
            (void)sup_take_display(ctx, &sb_probe, wm_fresh);
        } else {
            kindle_display_statusbar_probe_abort(&sb_probe);
        }
        sup_signal_display_ready(ctx);
        if (sup_spawn_app(ctx, "resume", false)) {
            ctx->sleep_cycle.phase = KINDLE_SUP_SLEEP_RUNNING;
            ctx->cover_sleep_active = false;
            return;
        }
    }
    g_sup_terminate = 1;
}

void kindle_supervisor_request_restart(struct kindle_supervisor_ctx *ctx,
                                       const char *mode,
                                       const char *extra_env_key,
                                       const char *extra_env_val) {
    if (!ctx) {
        return;
    }
    ctx->restart_requested = true;
    ctx->custom_wait_active = false;
    snprintf(ctx->restart_mode, sizeof(ctx->restart_mode), "%s",
             (mode && mode[0] != '\0') ? mode : "normal");
    if (extra_env_key && extra_env_key[0] != '\0') {
        snprintf(ctx->restart_env_key, sizeof(ctx->restart_env_key), "%s", extra_env_key);
        snprintf(ctx->restart_env_val, sizeof(ctx->restart_env_val), "%s",
                 extra_env_val ? extra_env_val : "");
    } else {
        ctx->restart_env_key[0] = '\0';
        ctx->restart_env_val[0] = '\0';
    }
}

void kindle_supervisor_config_init(struct kindle_supervisor_config *cfg) {
    if (!cfg) {
        return;
    }
    memset(cfg, 0, sizeof(*cfg));
    cfg->manage_statusbar = true;
    cfg->cover_sleep_enabled = true;
    cfg->enable_ipc_socket = true;
    cfg->park_with_sigstop = true;
    cfg->cold_restart_on_sleep_timeout = true;
    cfg->suspend_timeout_ms = SUP_DEFAULT_SUSPEND_TIMEOUT_MS;
    cfg->cover_suspend_timeout_ms = SUP_DEFAULT_COVER_SUSPEND_TIMEOUT_MS;
    cfg->resume_timeout_ms = SUP_DEFAULT_RESUME_TIMEOUT_MS;
    cfg->wake_retry_interval_ms = SUP_DEFAULT_WAKE_RETRY_MS;
    cfg->max_wake_retries = SUP_DEFAULT_MAX_WAKE_RETRIES;
    cfg->statusbar_timeout_ms = SUP_DEFAULT_STATUSBAR_TIMEOUT_MS;
    cfg->fb_rotate_override = -1;
    cfg->app_stdout_fd = -1;
    cfg->app_stderr_fd = -1;
    cfg->extra_poll_fd = -1;
    cfg->poll_interval_ms = 250U;
}

int kindle_supervisor_run(const struct kindle_supervisor_config *cfg) {
    if (!cfg || !cfg->app_id || cfg->app_id[0] == '\0' ||
        !cfg->exe_path || cfg->exe_path[0] == '\0') {
        return 2;
    }

    /* Optional firmware allowlist preflight. */
    if (cfg->allowlist_path && cfg->allowlist_path[0] != '\0') {
        const char *pv = cfg->prettyversion_path
                             ? cfg->prettyversion_path
                             : "/etc/prettyversion.txt";
        char fw[64] = {0};
        if (!kindle_parse_prettyversion_file(pv, fw, sizeof(fw)) ||
            !kindle_check_allowlist_file(cfg->allowlist_path,
                                         cfg->device_profile ? cfg->device_profile : "",
                                         fw)) {
            return 3;
        }
    }

    struct kindle_supervisor_ctx ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.cfg = cfg;
    ctx.pdir.fd = -1;
    ctx.ipc_fd = -1;
    ctx.supervisor_pid = getpid();
    ctx.generation = 1;
    kindle_display_ctl_init(&ctx.display_ctl);
    ctx.display_ctl.upstart_socket = cfg->upstart_socket;
    kindle_power_observer_init(&ctx.power_obs);
    kindle_sup_sleep_init(&ctx.sleep_cycle,
                          cfg->suspend_timeout_ms ? cfg->suspend_timeout_ms : SUP_DEFAULT_SUSPEND_TIMEOUT_MS,
                          cfg->resume_timeout_ms ? cfg->resume_timeout_ms : SUP_DEFAULT_RESUME_TIMEOUT_MS);

    if (cfg->lock_dir && cfg->lock_dir[0] != '\0') {
        snprintf(ctx.lock_dir, sizeof(ctx.lock_dir), "%s", cfg->lock_dir);
    } else {
        snprintf(ctx.lock_dir, sizeof(ctx.lock_dir), "/tmp/%s-launcher.lock", cfg->app_id);
    }

    if (!kindle_generate_nonce_hex32(ctx.nonce)) {
        return 4;
    }

    struct kindle_proc_info self_info;
    if (kindle_read_proc_info(ctx.supervisor_pid, &self_info)) {
        ctx.supervisor_birth = self_info.birth;
    }

    if (!kindle_lock_acquire(ctx.lock_dir, ctx.supervisor_pid,
                             ctx.supervisor_birth, ctx.nonce)) {
        return 0; /* Another live supervisor instance already owns the lock. */
    }
    if (!kindle_private_dir_open(ctx.lock_dir, &ctx.pdir)) {
        (void)kindle_lock_release(ctx.lock_dir, ctx.supervisor_pid, ctx.nonce);
        return 5;
    }

    char gen_rec[64];
    snprintf(gen_rec, sizeof(gen_rec), "%llu %s",
             (unsigned long long)ctx.generation, ctx.nonce);
    (void)kindle_private_dir_write_atomic(&ctx.pdir, KINDLE_SUP_REC_GENERATION, gen_rec);

    /* Set up self-pipe and signal handlers. */
    int sig_pipe[2] = {-1, -1};
    if (pipe(sig_pipe) != 0 ||
        !sup_set_nonblock_cloexec(sig_pipe[0]) ||
        !sup_set_nonblock_cloexec(sig_pipe[1])) {
        if (sig_pipe[0] >= 0) close(sig_pipe[0]);
        if (sig_pipe[1] >= 0) close(sig_pipe[1]);
        kindle_private_dir_close(&ctx.pdir);
        (void)kindle_lock_release(ctx.lock_dir, ctx.supervisor_pid, ctx.nonce);
        return 6;
    }

    g_sup_terminate = 0;
    g_sup_child_exited = 0;
    g_sup_sig_write_fd = sig_pipe[1];

    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = sup_signal_handler;
    sigemptyset(&sa.sa_mask);
    sa.sa_flags = SA_RESTART;
    sigaction(SIGTERM, &sa, NULL);
    sigaction(SIGINT, &sa, NULL);
    sigaction(SIGHUP, &sa, NULL);
    sigaction(SIGCHLD, &sa, NULL);
    signal(SIGPIPE, SIG_IGN);

    /* Optional ext3 cache mirror + async KHOT0001 prefetch. */
    snprintf(ctx.exec_path, sizeof(ctx.exec_path), "%s", cfg->exe_path);
    if (cfg->cache_dir && cfg->mirror_files && cfg->mirror_file_count > 0) {
        if (kindle_sup_mirror_files(cfg->cache_dir, cfg->mirror_files,
                                    cfg->mirror_file_count,
                                    cfg->mirror_min_free_bytes, NULL) &&
            cfg->cache_exe_leaf && cfg->cache_exe_leaf[0] != '\0') {
            char mirrored[PATH_MAX];
            if (kindle_join_path(mirrored, cfg->cache_dir, cfg->cache_exe_leaf)) {
                snprintf(ctx.exec_path, sizeof(ctx.exec_path), "%s", mirrored);
            }
        }
    }
    pid_t prefetch_pid = -1;
    if (cfg->prefetch_plan) {
        prefetch_pid = kindle_sup_prefetch_spawn(cfg->prefetch_plan);
    }

    /* Start read-only async statusbar probe early to overlap with D-Bus connect,
     * startup snapshot, and optional pre-display app launch (when legacy PATH
     * statusbar tools are selected). */
    struct kindle_statusbar_probe startup_sb_probe;
    kindle_statusbar_probe_init(&startup_sb_probe);
    if (sup_should_prestart_sb_probe(cfg)) {
        kindle_display_statusbar_probe_start(&startup_sb_probe);
    }

    /* Connect shared in-process D-Bus power observer + startup snapshot. */
    uint64_t obs_deadline = kindle_monotonic_ms() + 1500U;
    (void)kindle_power_observer_connect(&ctx.power_obs, cfg->dbus_socket,
                                        KINDLE_POWER_MASK_ALL, obs_deadline);
    bool startup_wm_fresh = sup_run_snapshot(&ctx, cfg->cover_sleep_enabled);
    (void)sup_write_native_snapshot(&ctx, &ctx.last_snapshot);

    /* Cold-start overlap or standard take-display-then-spawn order. */
    int exit_code = 0;
    bool usb_exit = false;

    if (cfg->wait_display_ready) {
        char fifo_path[PATH_MAX];
        if (kindle_join_path(fifo_path, ctx.lock_dir, KINDLE_SUP_REC_DISPLAY_FIFO)) {
            (void)mkfifo(fifo_path, 0600);
        }
        if (!sup_spawn_app(&ctx, "normal", true)) {
            exit_code = 7;
            goto cleanup;
        }
        if (!sup_take_display(&ctx, &startup_sb_probe, startup_wm_fresh)) {
            exit_code = 8;
            goto cleanup;
        }
        sup_signal_display_ready(&ctx);
    } else {
        if (!sup_take_display(&ctx, &startup_sb_probe, startup_wm_fresh)) {
            exit_code = 8;
            goto cleanup;
        }
        sup_signal_display_ready(&ctx);
        if (!sup_spawn_app(&ctx, "normal", false)) {
            exit_code = 7;
            goto cleanup;
        }
    }

    /* Main poll loop: multiplexes sig_pipe + power_observer fd. */
    while (!g_sup_terminate) {
        if (prefetch_pid > 0) {
            kindle_sup_prefetch_reap(&prefetch_pid, false);
        }

        if (ctx.restart_requested && !ctx.app_running) {
            ctx.restart_requested = false;
            ctx.generation += 1;
            snprintf(gen_rec, sizeof(gen_rec), "%llu %s",
                     (unsigned long long)ctx.generation, ctx.nonce);
            (void)kindle_private_dir_write_atomic(&ctx.pdir, KINDLE_SUP_REC_GENERATION, gen_rec);
            struct kindle_statusbar_probe restart_sb_probe;
            kindle_statusbar_probe_init(&restart_sb_probe);
            if (!ctx.display_ctl.display_owned && sup_should_prestart_sb_probe(cfg)) {
                kindle_display_statusbar_probe_start(&restart_sb_probe);
            }
            bool wm_fresh = sup_run_snapshot(&ctx, cfg->cover_sleep_enabled);
            (void)sup_write_native_snapshot(&ctx, &ctx.last_snapshot);
            if (!ctx.display_ctl.display_owned &&
                !sup_take_display(&ctx, &restart_sb_probe, wm_fresh)) {
                exit_code = 8;
                break;
            }
            kindle_display_statusbar_probe_abort(&restart_sb_probe);
            sup_signal_display_ready(&ctx);
            if (!sup_spawn_app(&ctx, ctx.restart_mode[0] ? ctx.restart_mode : "normal", false)) {
                exit_code = 7;
                break;
            }
            ctx.restart_env_key[0] = '\0';
            ctx.restart_env_val[0] = '\0';
            continue;
        }

        if (!ctx.app_running && !ctx.pending_cold_restart && !ctx.custom_wait_active) {
            break;
        }

        if (ctx.ipc_fd >= 0) {
            (void)sup_drain_ipc_socket(&ctx);
        }

        if (ctx.app_running && sup_reap_app_nonblocking(&ctx, &exit_code)) {
            if (sup_has_ordinary_exit(&ctx)) {
                exit_code = 0;
            }
            enum kindle_sup_exit_action action = KINDLE_SUP_EXIT_STOP;
            if (cfg->on_app_exit) {
                action = cfg->on_app_exit(&ctx, exit_code, cfg->user_data);
            }
            if (action == KINDLE_SUP_EXIT_RESTART) {
                if (!ctx.restart_requested) {
                    kindle_supervisor_request_restart(&ctx, "normal", NULL, NULL);
                }
                continue;
            }
            if (action == KINDLE_SUP_EXIT_WAIT_CUSTOM) {
                ctx.custom_wait_active = true;
                sup_release_display(&ctx, true, KINDLE_SUP_RELEASE_NATIVE_HANDOFF);
                continue;
            }
            if (ctx.sleep_cycle.phase == KINDLE_SUP_SLEEP_SUSPENDED &&
                ctx.pending_cold_restart) {
                /* Wait for wake event to cold-restart. */
            } else {
                break;
            }
        }

        if (cfg->on_poll_tick) {
            cfg->on_poll_tick(&ctx, cfg->user_data);
            if (ctx.restart_requested && !ctx.app_running) {
                continue;
            }
        }

        /* Drain any queued power events or buffered D-Bus bytes before sleeping in poll(). */
        enum kindle_power_event ev = KINDLE_POWER_EVENT_NONE;
        if (kindle_power_observer_fd(&ctx.power_obs) >= 0 &&
            (kindle_power_observer_has_queued(&ctx.power_obs) ||
             kindle_dbus_has_buffered_data(kindle_power_observer_dbus(&ctx.power_obs)))) {
            int pr = kindle_power_observer_poll(&ctx.power_obs, 0, &ev);
            if (pr == 1) {
                if (ev == KINDLE_POWER_EVENT_GOING_TO_SCREEN_SAVER) {
                    sup_handle_sleep_entry(&ctx, sig_pipe[0]);
                } else if (ev == KINDLE_POWER_EVENT_EXITING_SCREEN_SAVER ||
                           ev == KINDLE_POWER_EVENT_OUT_OF_SCREEN_SAVER) {
                    sup_handle_wake_exit(&ctx, ev, sig_pipe[0]);
                } else if (ev == KINDLE_POWER_EVENT_USB_CONFIGURED) {
                    usb_exit = true;
                    break;
                }
                continue;
            } else if (pr < 0) {
                kindle_power_observer_close(&ctx.power_obs);
                continue;
            }
        }

        struct pollfd pfds[4];
        nfds_t nfds = 1;
        int power_idx = -1;
        int extra_idx = -1;
        int ipc_idx = -1;
        pfds[0].fd = sig_pipe[0];
        pfds[0].events = POLLIN;
        pfds[0].revents = 0;

        int pfd = kindle_power_observer_fd(&ctx.power_obs);
        if (pfd >= 0) {
            power_idx = (int)nfds;
            pfds[nfds].fd = pfd;
            pfds[nfds].events = POLLIN;
            pfds[nfds].revents = 0;
            nfds++;
        }
        if (cfg->extra_poll_fd >= 0) {
            extra_idx = (int)nfds;
            pfds[nfds].fd = cfg->extra_poll_fd;
            pfds[nfds].events = POLLIN | POLLHUP | POLLERR;
            pfds[nfds].revents = 0;
            nfds++;
        }
        if (ctx.ipc_fd >= 0) {
            ipc_idx = (int)nfds;
            pfds[nfds].fd = ctx.ipc_fd;
            pfds[nfds].events = POLLIN | POLLHUP | POLLERR;
            pfds[nfds].revents = 0;
            nfds++;
        }

        int poll_ms = cfg->poll_interval_ms ? (int)cfg->poll_interval_ms : 250;
        int rc = poll(pfds, nfds, poll_ms);
        if (rc < 0) {
            if (errno == EINTR) {
                continue;
            }
            break;
        }

        if (pfds[0].revents & POLLIN) {
            sup_drain_pipe(sig_pipe[0]);
            g_sup_child_exited = 0;
        }

        if (ipc_idx >= 0 && (pfds[ipc_idx].revents & (POLLIN | POLLHUP | POLLERR))) {
            (void)sup_drain_ipc_socket(&ctx);
        }

        if (extra_idx >= 0 && pfds[extra_idx].revents != 0 && cfg->on_extra_poll_event) {
            cfg->on_extra_poll_event(&ctx, pfds[extra_idx].revents, cfg->user_data);
        }

        if (power_idx >= 0 && (pfds[power_idx].revents & (POLLIN | POLLERR | POLLHUP))) {
            int pr = kindle_power_observer_poll(&ctx.power_obs, 0, &ev);
            if (pr == 1) {
                if (ev == KINDLE_POWER_EVENT_GOING_TO_SCREEN_SAVER) {
                    sup_handle_sleep_entry(&ctx, sig_pipe[0]);
                } else if (ev == KINDLE_POWER_EVENT_EXITING_SCREEN_SAVER ||
                           ev == KINDLE_POWER_EVENT_OUT_OF_SCREEN_SAVER) {
                    sup_handle_wake_exit(&ctx, ev, sig_pipe[0]);
                } else if (ev == KINDLE_POWER_EVENT_USB_CONFIGURED) {
                    usb_exit = true;
                    break;
                }
            } else if (pr < 0) {
                kindle_power_observer_close(&ctx.power_obs);
            }
        }
    }

cleanup:
    kindle_display_statusbar_probe_abort(&startup_sb_probe);
    if (ctx.app_running) {
        sup_kill_app(&ctx, SUP_APP_EXIT_GRACE_MS);
    }
    sup_close_ipc(&ctx);
    if (prefetch_pid > 0) {
        kindle_sup_prefetch_reap(&prefetch_pid, true);
    }
    sup_release_display(&ctx, !usb_exit, KINDLE_SUP_RELEASE_EXIT);
    if (cfg->on_cleanup) {
        (void)cfg->on_cleanup(&ctx, cfg->user_data);
    }
    kindle_power_observer_close(&ctx.power_obs);

    g_sup_sig_write_fd = -1;
    close(sig_pipe[0]);
    close(sig_pipe[1]);

    static const char *const k_cleanup_records[] = {
        KINDLE_SUP_REC_GENERATION,
        KINDLE_SUP_REC_APP_PID,
        KINDLE_SUP_REC_APP_BIRTH,
        KINDLE_SUP_REC_NATIVE_SNAPSHOT,
        KINDLE_SUP_REC_DISPLAY_READY,
        KINDLE_SUP_REC_DISPLAY_FIFO,
        KINDLE_SUP_REC_LIFECYCLE_READY,
        KINDLE_SUP_REC_SLEEP_REQUEST,
        KINDLE_SUP_REC_SLEEP_ACK,
        KINDLE_SUP_REC_WAKE_SNAPSHOT,
        KINDLE_SUP_REC_WAKE_REQUEST,
        KINDLE_SUP_REC_WAKE_ACK,
        KINDLE_SUP_REC_ORDINARY_EXIT,
    };
    if (ctx.pdir.fd >= 0) {
        for (size_t i = 0; i < sizeof(k_cleanup_records) / sizeof(k_cleanup_records[0]); ++i) {
            (void)unlinkat(ctx.pdir.fd, k_cleanup_records[i], 0);
        }
        if (cfg->extra_cleanup_records) {
            for (size_t i = 0; cfg->extra_cleanup_records[i] != NULL; ++i) {
                (void)unlinkat(ctx.pdir.fd, cfg->extra_cleanup_records[i], 0);
            }
        }
    }

    kindle_private_dir_close(&ctx.pdir);
    (void)kindle_lock_release(ctx.lock_dir, ctx.supervisor_pid, ctx.nonce);
    return exit_code;
}
