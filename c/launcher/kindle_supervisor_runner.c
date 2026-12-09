#define _POSIX_C_SOURCE 200809L

#include "kindle_supervisor_runner.h"
#include "../native_query/kindle_evdev_probe.h"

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

#if defined(__linux__)
#include <linux/fb.h>
#include <sys/ioctl.h>
#endif

#define SUP_DEFAULT_SUSPEND_TIMEOUT_MS 5000U
#define SUP_DEFAULT_COVER_SUSPEND_TIMEOUT_MS 10000U
#define SUP_DEFAULT_RESUME_TIMEOUT_MS 5000U
#define SUP_DEFAULT_STATUSBAR_TIMEOUT_MS 3000U
#define SUP_APP_EXIT_GRACE_MS 2000U
#define SUP_SIGSTOP_CONFIRM_MS 1000U
#define SUP_DEFAULT_LOG_MAX_BYTES (256U * 1024U)
#define SUP_LOG_DRAIN_BUDGET_BYTES (64U * 1024U)
#define SUP_POWER_QUEUE_CAP 8U
#define SUP_POWER_RECONNECT_INTERVAL_MS 2000U

struct sup_runtime_state {
    enum kindle_power_event pending_power_queue[SUP_POWER_QUEUE_CAP];
    size_t pq_head;
    size_t pq_count;
    bool fb_grayscale_saved;
    uint32_t fb_saved_grayscale;
    bool app_abnormal_exit;
    bool power_obs_reconnect_needed;
    uint64_t last_power_reconnect_ms;
};

static void sup_pq_sync_legacy(const struct sup_runtime_state *rt,
                               struct kindle_supervisor_ctx *ctx) {
    if (!ctx) {
        return;
    }
    ctx->pending_power_event =
        (rt && rt->pq_count > 0U) ? rt->pending_power_queue[rt->pq_head] : KINDLE_POWER_EVENT_NONE;
}

static void sup_pq_push(struct sup_runtime_state *rt,
                        struct kindle_supervisor_ctx *ctx,
                        enum kindle_power_event ev) {
    if (!rt || ev == KINDLE_POWER_EVENT_NONE) {
        return;
    }
    if (rt->pq_count < SUP_POWER_QUEUE_CAP) {
        size_t tail = (rt->pq_head + rt->pq_count) % SUP_POWER_QUEUE_CAP;
        rt->pending_power_queue[tail] = ev;
        rt->pq_count += 1U;
    } else {
        /* Ring full: drop oldest event so the newest power transition is preserved. */
        rt->pending_power_queue[rt->pq_head] = ev;
        rt->pq_head = (rt->pq_head + 1U) % SUP_POWER_QUEUE_CAP;
    }
    sup_pq_sync_legacy(rt, ctx);
}

static enum kindle_power_event sup_pq_pop(struct sup_runtime_state *rt,
                                          struct kindle_supervisor_ctx *ctx) {
    if (!rt || rt->pq_count == 0U) {
        if (ctx && ctx->pending_power_event != KINDLE_POWER_EVENT_NONE) {
            enum kindle_power_event legacy = ctx->pending_power_event;
            ctx->pending_power_event = KINDLE_POWER_EVENT_NONE;
            return legacy;
        }
        return KINDLE_POWER_EVENT_NONE;
    }
    enum kindle_power_event ev = rt->pending_power_queue[rt->pq_head];
    rt->pq_head = (rt->pq_head + 1U) % SUP_POWER_QUEUE_CAP;
    rt->pq_count -= 1U;
    sup_pq_sync_legacy(rt, ctx);
    return ev;
}

static bool sup_pq_has_events(const struct sup_runtime_state *rt,
                              const struct kindle_supervisor_ctx *ctx) {
    return (rt && rt->pq_count > 0U) ||
           (ctx && ctx->pending_power_event != KINDLE_POWER_EVENT_NONE);
}

static void sup_fb_save_grayscale(const struct kindle_supervisor_config *cfg,
                                  struct sup_runtime_state *rt) {
    if (!cfg || !rt) {
        return;
    }
    rt->fb_grayscale_saved = false;
    rt->fb_saved_grayscale = 0;
#if defined(__linux__)
    const char *fb_path = (cfg->fb_path && cfg->fb_path[0] != '\0') ? cfg->fb_path : "/dev/fb0";
    int fd = open(fb_path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        return;
    }
    struct fb_var_screeninfo vinfo;
    memset(&vinfo, 0, sizeof(vinfo));
    if (ioctl(fd, FBIOGET_VSCREENINFO, &vinfo) == 0) {
        rt->fb_grayscale_saved = true;
        rt->fb_saved_grayscale = vinfo.grayscale;
    }
    close(fd);
#endif
}

static void sup_mark_power_obs_disconnected(struct kindle_supervisor_ctx *ctx,
                                            struct sup_runtime_state *rt) {
    if (!ctx) {
        return;
    }
    kindle_power_observer_close(&ctx->power_obs);
    if (rt) {
        rt->power_obs_reconnect_needed = true;
        rt->last_power_reconnect_ms = kindle_monotonic_ms();
    }
}

#define SUP_EVDEV_ABS_X 0x00U
#define SUP_EVDEV_ABS_Y 0x01U
#define SUP_EVDEV_ABS_MT_POS_X 0x35U
#define SUP_EVDEV_ABS_MT_POS_Y 0x36U
#define SUP_EVDEV_BTN_TOOL_PEN 0x140U
#define SUP_EVDEV_BTN_TOUCH 0x14aU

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

struct sup_device_fds {
    int fds[KINDLE_IPC_MAX_FDS];
    bool owned[KINDLE_IPC_MAX_FDS];
    size_t count;
    uint8_t mask;
};

static int sup_open_fb_path(const char *path) {
    if (!path || path[0] == '\0') {
        return -1;
    }
    int fd = open(path, O_RDWR | O_CLOEXEC);
    if (fd < 0 && (errno == EACCES || errno == EROFS)) {
        fd = open(path, O_RDONLY | O_CLOEXEC);
    }
    return fd;
}

static int sup_open_input_path(const char *path) {
    if (!path || path[0] == '\0') {
        return -1;
    }
    return open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
}

static bool sup_read_sysfs_cap_file(const char *sysfs_root,
                                    unsigned index,
                                    const char *leaf,
                                    char *buf,
                                    size_t cap,
                                    size_t *out_len) {
    char path[PATH_MAX];
    int n = snprintf(path, sizeof(path), "%s/event%u/device/capabilities/%s",
                     sysfs_root, index, leaf);
    if (n <= 0 || (size_t)n >= sizeof(path)) {
        return false;
    }
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        return false;
    }
    size_t total = 0;
    while (total + 1 < cap) {
        ssize_t r = read(fd, buf + total, cap - 1 - total);
        if (r < 0) {
            if (errno == EINTR) {
                continue;
            }
            close(fd);
            return false;
        }
        if (r == 0) {
            break;
        }
        total += (size_t)r;
    }
    close(fd);
    buf[total] = '\0';
    *out_len = total;
    return total > 0;
}

static bool sup_read_sysfs_name(const char *sysfs_root,
                                unsigned index,
                                char *buf,
                                size_t cap) {
    if (!buf || cap == 0) {
        return false;
    }
    buf[0] = '\0';
    char path[PATH_MAX];
    int n = snprintf(path, sizeof(path), "%s/event%u/device/name", sysfs_root, index);
    if (n <= 0 || (size_t)n >= sizeof(path)) {
        return false;
    }
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        return false;
    }
    size_t total = 0;
    while (total + 1 < cap) {
        ssize_t r = read(fd, buf + total, cap - 1 - total);
        if (r < 0) {
            if (errno == EINTR) {
                continue;
            }
            close(fd);
            buf[0] = '\0';
            return false;
        }
        if (r == 0) {
            break;
        }
        total += (size_t)r;
    }
    close(fd);
    buf[total] = '\0';
    return total > 0;
}

/* Discover touch and EMR stylus `/dev/input/eventN` paths purely via sysfs
 * capability bitmaps (zero opens on unrelated `/dev/input/event*` nodes). */
static void sup_probe_input_paths(const struct kindle_supervisor_config *cfg,
                                  char *touch_out,
                                  size_t touch_cap,
                                  char *stylus_out,
                                  size_t stylus_cap) {
    if (touch_out && touch_cap > 0) {
        touch_out[0] = '\0';
    }
    if (stylus_out && stylus_cap > 0) {
        stylus_out[0] = '\0';
    }
    if (!cfg) {
        return;
    }

    const char *dev_root = (cfg->dev_input_root && cfg->dev_input_root[0] != '\0')
                               ? cfg->dev_input_root
                               : "/dev/input";
    const char *sys_root = (cfg->sysfs_input_root && cfg->sysfs_input_root[0] != '\0')
                               ? cfg->sysfs_input_root
                               : "/sys/class/input";
    bool allow_regular = (cfg->dev_input_root && cfg->dev_input_root[0] != '\0');

    char st_touch_fallback[PATH_MAX];
    st_touch_fallback[0] = '\0';
    bool stylus_is_wacom = false;

    for (unsigned idx = 0; idx < KINDLE_EVDEV_MAX_EVENTS; ++idx) {
        char dev_path[PATH_MAX];
        int n = snprintf(dev_path, sizeof(dev_path), "%s/event%u", dev_root, idx);
        if (n <= 0 || (size_t)n >= sizeof(dev_path)) {
            continue;
        }
        struct stat st;
        if (lstat(dev_path, &st) != 0) {
            continue;
        }
        if (allow_regular) {
            if (!S_ISREG(st.st_mode) && !S_ISCHR(st.st_mode)) {
                continue;
            }
        } else {
            if (!S_ISCHR(st.st_mode)) {
                continue;
            }
        }

        char cap_buf[512];
        size_t cap_len = 0;
        bool is_stylus = false;
        bool has_btn_touch = false;
        if (sup_read_sysfs_cap_file(sys_root, idx, "key", cap_buf, sizeof(cap_buf), &cap_len)) {
            unsigned long key_bits[KINDLE_EVDEV_KEY_WORDS];
            if (kindle_evdev_parse_sysfs_bitmap(cap_buf, cap_len, key_bits,
                                                KINDLE_EVDEV_KEY_WORDS)) {
                has_btn_touch =
                    kindle_evdev_has_bit(key_bits, KINDLE_EVDEV_KEY_WORDS, SUP_EVDEV_BTN_TOUCH);
                if (kindle_evdev_has_bit(key_bits, KINDLE_EVDEV_KEY_WORDS,
                                         SUP_EVDEV_BTN_TOOL_PEN)) {
                    is_stylus = true;
                    if (stylus_out && stylus_cap > 0) {
                        char name_buf[128];
                        bool is_wacom =
                            sup_read_sysfs_name(sys_root, idx, name_buf, sizeof(name_buf)) &&
                            (strstr(name_buf, "Wacom") != NULL ||
                             strstr(name_buf, "wacom") != NULL);
                        if (stylus_out[0] == '\0' || (is_wacom && !stylus_is_wacom)) {
                            snprintf(stylus_out, stylus_cap, "%s", dev_path);
                            stylus_is_wacom = is_wacom;
                        }
                    }
                }
            }
        }

        if (!is_stylus && touch_out && touch_cap > 0 && touch_out[0] == '\0' &&
            sup_read_sysfs_cap_file(sys_root, idx, "abs", cap_buf, sizeof(cap_buf), &cap_len)) {
            unsigned long abs_bits[KINDLE_EVDEV_ABS_WORDS];
            if (kindle_evdev_parse_sysfs_bitmap(cap_buf, cap_len, abs_bits,
                                                KINDLE_EVDEV_ABS_WORDS)) {
                bool has_mt =
                    kindle_evdev_has_bit(abs_bits, KINDLE_EVDEV_ABS_WORDS, SUP_EVDEV_ABS_MT_POS_X) &&
                    kindle_evdev_has_bit(abs_bits, KINDLE_EVDEV_ABS_WORDS, SUP_EVDEV_ABS_MT_POS_Y);
                bool has_st =
                    has_btn_touch &&
                    kindle_evdev_has_bit(abs_bits, KINDLE_EVDEV_ABS_WORDS, SUP_EVDEV_ABS_X) &&
                    kindle_evdev_has_bit(abs_bits, KINDLE_EVDEV_ABS_WORDS, SUP_EVDEV_ABS_Y);
                if (has_mt) {
                    snprintf(touch_out, touch_cap, "%s", dev_path);
                } else if (has_st && st_touch_fallback[0] == '\0') {
                    snprintf(st_touch_fallback, sizeof(st_touch_fallback), "%s", dev_path);
                }
            }
        }
    }

    if (touch_out && touch_cap > 0 && touch_out[0] == '\0' && st_touch_fallback[0] != '\0') {
        snprintf(touch_out, touch_cap, "%s", st_touch_fallback);
    }
}

static void sup_collect_device_fds(const struct kindle_supervisor_config *cfg,
                                   struct sup_device_fds *out) {
    memset(out, 0, sizeof(*out));
    for (size_t i = 0; i < KINDLE_IPC_MAX_FDS; ++i) {
        out->fds[i] = -1;
    }
    if (!cfg) {
        return;
    }

    char probed_touch[PATH_MAX];
    char probed_stylus[PATH_MAX];
    probed_touch[0] = '\0';
    probed_stylus[0] = '\0';
    bool need_touch_probe =
        cfg->pass_device_fds && cfg->pass_touch_fd < 0 &&
        (!cfg->touch_dev_path || cfg->touch_dev_path[0] == '\0');
    bool need_stylus_probe =
        cfg->pass_device_fds && cfg->pass_stylus_fd < 0 &&
        (!cfg->stylus_dev_path || cfg->stylus_dev_path[0] == '\0');
    if (need_touch_probe || need_stylus_probe) {
        sup_probe_input_paths(cfg,
                              need_touch_probe ? probed_touch : NULL,
                              need_touch_probe ? sizeof(probed_touch) : 0,
                              need_stylus_probe ? probed_stylus : NULL,
                              need_stylus_probe ? sizeof(probed_stylus) : 0);
    }

    /* Slot 0: FB0 */
    if (cfg->pass_fb_fd >= 0) {
        out->fds[out->count] = cfg->pass_fb_fd;
        out->owned[out->count] = false;
        out->count++;
        out->mask |= KINDLE_IPC_FD_MASK_FB0;
    } else if (cfg->pass_device_fds) {
        const char *fb_path = (cfg->fb_path && cfg->fb_path[0] != '\0') ? cfg->fb_path : NULL;
#if defined(__linux__)
        if (!fb_path) {
            fb_path = "/dev/fb0";
        }
#endif
        int fd = sup_open_fb_path(fb_path);
        if (fd >= 0) {
            out->fds[out->count] = fd;
            out->owned[out->count] = true;
            out->count++;
            out->mask |= KINDLE_IPC_FD_MASK_FB0;
        }
    }

    /* Slot 1: TOUCH */
    if (cfg->pass_touch_fd >= 0) {
        out->fds[out->count] = cfg->pass_touch_fd;
        out->owned[out->count] = false;
        out->count++;
        out->mask |= KINDLE_IPC_FD_MASK_TOUCH;
    } else if (cfg->pass_device_fds) {
        const char *tpath = (cfg->touch_dev_path && cfg->touch_dev_path[0] != '\0')
                                ? cfg->touch_dev_path
                                : (probed_touch[0] != '\0' ? probed_touch : NULL);
        if (tpath) {
            int fd = sup_open_input_path(tpath);
            if (fd >= 0) {
                out->fds[out->count] = fd;
                out->owned[out->count] = true;
                out->count++;
                out->mask |= KINDLE_IPC_FD_MASK_TOUCH;
            }
        }
    }

    /* Slot 2: STYLUS */
    if (cfg->pass_stylus_fd >= 0) {
        out->fds[out->count] = cfg->pass_stylus_fd;
        out->owned[out->count] = false;
        out->count++;
        out->mask |= KINDLE_IPC_FD_MASK_STYLUS;
    } else if (cfg->pass_device_fds) {
        const char *spath = (cfg->stylus_dev_path && cfg->stylus_dev_path[0] != '\0')
                                ? cfg->stylus_dev_path
                                : (probed_stylus[0] != '\0' ? probed_stylus : NULL);
        if (spath) {
            int fd = sup_open_input_path(spath);
            if (fd >= 0) {
                out->fds[out->count] = fd;
                out->owned[out->count] = true;
                out->count++;
                out->mask |= KINDLE_IPC_FD_MASK_STYLUS;
            }
        }
    }
}

static void sup_bump_generation(struct kindle_supervisor_ctx *ctx) {
    if (!ctx) {
        return;
    }
    ctx->generation += 1;
    char gen_rec[64];
    snprintf(gen_rec, sizeof(gen_rec), "%llu %s",
             (unsigned long long)ctx->generation, ctx->nonce);
    (void)kindle_private_dir_write_atomic(&ctx->pdir, KINDLE_SUP_REC_GENERATION, gen_rec);
}

static bool sup_log_sink_write_all(int fd, const char *buf, size_t len) {
    size_t written = 0;
    while (written < len) {
        ssize_t w = write(fd, buf + written, len - written);
        if (w < 0) {
            if (errno == EINTR) {
                continue;
            }
            return false;
        }
        if (w == 0) {
            return false;
        }
        written += (size_t)w;
    }
    return true;
}

static bool sup_log_sink_rotate(struct kindle_supervisor_ctx *ctx) {
    if (!ctx || !ctx->cfg || !ctx->cfg->log_file_path || ctx->cfg->log_file_path[0] == '\0') {
        return false;
    }
    if (ctx->log_file_fd >= 0) {
        close(ctx->log_file_fd);
        ctx->log_file_fd = -1;
    }
    char rotated[PATH_MAX];
    int n = snprintf(rotated, sizeof(rotated), "%s.1", ctx->cfg->log_file_path);
    if (n > 0 && (size_t)n < sizeof(rotated)) {
        (void)rename(ctx->cfg->log_file_path, rotated);
    }
    ctx->log_file_fd = open(ctx->cfg->log_file_path,
                            O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0644);
    ctx->log_file_bytes = 0;
    return ctx->log_file_fd >= 0;
}

static void sup_log_sink_open(struct kindle_supervisor_ctx *ctx) {
    if (!ctx || !ctx->cfg ||
        !ctx->cfg->log_fifo_path || ctx->cfg->log_fifo_path[0] == '\0' ||
        !ctx->cfg->log_file_path || ctx->cfg->log_file_path[0] == '\0') {
        return;
    }
    struct stat st;
    if (lstat(ctx->cfg->log_fifo_path, &st) != 0) {
        if (errno != ENOENT || mkfifo(ctx->cfg->log_fifo_path, 0600) != 0) {
            return;
        }
        ctx->log_fifo_created = true;
    } else if (!S_ISFIFO(st.st_mode)) {
        return;
    }

    int fifo_fd = open(ctx->cfg->log_fifo_path, O_RDWR | O_NONBLOCK | O_CLOEXEC);
    if (fifo_fd < 0) {
        return;
    }
    int file_fd = open(ctx->cfg->log_file_path,
                       O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0644);
    if (file_fd < 0) {
        close(fifo_fd);
        return;
    }
    ctx->log_fifo_fd = fifo_fd;
    ctx->log_file_fd = file_fd;
    ctx->log_file_bytes = 0;
    if (fstat(file_fd, &st) == 0 && st.st_size > 0) {
        ctx->log_file_bytes = (size_t)st.st_size;
    }
}

static void sup_log_sink_drain(struct kindle_supervisor_ctx *ctx) {
    if (!ctx || ctx->log_fifo_fd < 0 || ctx->log_file_fd < 0) {
        return;
    }
    size_t max_bytes = ctx->cfg->log_max_bytes
                           ? ctx->cfg->log_max_bytes
                           : SUP_DEFAULT_LOG_MAX_BYTES;
    size_t drained = 0;
    char buf[4096];
    while (drained < SUP_LOG_DRAIN_BUDGET_BYTES) {
        ssize_t r = read(ctx->log_fifo_fd, buf, sizeof(buf));
        if (r < 0) {
            if (errno == EINTR) {
                continue;
            }
            break;
        }
        if (r == 0) {
            break;
        }
        size_t n = (size_t)r;
        drained += n;
        size_t off = 0;
        while (off < n) {
            if (ctx->log_file_bytes >= max_bytes) {
                if (!sup_log_sink_rotate(ctx)) {
                    return;
                }
            }
            size_t avail = max_bytes - ctx->log_file_bytes;
            size_t chunk = n - off;
            if (chunk > avail) {
                chunk = avail;
            }
            if (!sup_log_sink_write_all(ctx->log_file_fd, buf + off, chunk)) {
                return;
            }
            ctx->log_file_bytes += chunk;
            off += chunk;
        }
    }
}

static void sup_log_note(struct kindle_supervisor_ctx *ctx, const char *msg) {
    if (!msg || msg[0] == '\0') {
        return;
    }
    char line[256];
    int n = snprintf(line, sizeof(line), "[supervisor:%s] %s\n",
                     (ctx && ctx->cfg && ctx->cfg->app_id) ? ctx->cfg->app_id : "app",
                     msg);
    if (n <= 0) {
        return;
    }
    size_t len = (size_t)n >= sizeof(line) ? sizeof(line) - 1U : (size_t)n;
    if (ctx && ctx->log_file_fd >= 0) {
        size_t max_bytes = (ctx->cfg && ctx->cfg->log_max_bytes)
                               ? ctx->cfg->log_max_bytes
                               : SUP_DEFAULT_LOG_MAX_BYTES;
        if (ctx->log_file_bytes + len > max_bytes) {
            (void)sup_log_sink_rotate(ctx);
        }
        if (sup_log_sink_write_all(ctx->log_file_fd, line, len)) {
            ctx->log_file_bytes += len;
        }
        return;
    }
    (void)fwrite(line, 1U, len, stderr);
}

static void sup_fb_restore_grayscale(struct kindle_supervisor_ctx *ctx,
                                     const struct sup_runtime_state *rt) {
    if (!ctx || !ctx->cfg || !rt) {
        return;
    }
    if (!rt->fb_grayscale_saved) {
        return;
    }
#if defined(__linux__)
    const char *fb_path =
        (ctx->cfg->fb_path && ctx->cfg->fb_path[0] != '\0') ? ctx->cfg->fb_path : "/dev/fb0";
    int fd = open(fb_path, O_RDWR | O_CLOEXEC);
    if (fd < 0) {
        return;
    }
    struct fb_var_screeninfo vinfo;
    memset(&vinfo, 0, sizeof(vinfo));
    if (ioctl(fd, FBIOGET_VSCREENINFO, &vinfo) == 0 &&
        vinfo.grayscale != rt->fb_saved_grayscale) {
        vinfo.grayscale = rt->fb_saved_grayscale;
        vinfo.activate = FB_ACTIVATE_NOW;
        if (ioctl(fd, FBIOPUT_VSCREENINFO, &vinfo) == 0) {
            sup_log_note(ctx, "restored /dev/fb0 grayscale after abnormal app exit");
        }
    }
    close(fd);
#endif
}

static void sup_maybe_reconnect_power_obs(struct kindle_supervisor_ctx *ctx,
                                          struct sup_runtime_state *rt) {
    if (!ctx || !rt || !rt->power_obs_reconnect_needed ||
        kindle_power_observer_fd(&ctx->power_obs) >= 0) {
        return;
    }
    uint64_t now = kindle_monotonic_ms();
    if (now < rt->last_power_reconnect_ms + SUP_POWER_RECONNECT_INTERVAL_MS) {
        return;
    }
    rt->last_power_reconnect_ms = now;
    if (kindle_power_observer_connect(&ctx->power_obs, ctx->cfg->dbus_socket,
                                      KINDLE_POWER_MASK_ALL, now + 500U)) {
        rt->power_obs_reconnect_needed = false;
        sup_log_note(ctx, "reconnected D-Bus power observer");
    }
}

static void sup_log_sink_close(struct kindle_supervisor_ctx *ctx) {
    if (!ctx) {
        return;
    }
    if (ctx->log_fifo_fd >= 0) {
        close(ctx->log_fifo_fd);
        ctx->log_fifo_fd = -1;
    }
    if (ctx->log_file_fd >= 0) {
        close(ctx->log_file_fd);
        ctx->log_file_fd = -1;
    }
    if (ctx->log_fifo_created && ctx->cfg && ctx->cfg->log_fifo_path) {
        (void)unlink(ctx->cfg->log_fifo_path);
        ctx->log_fifo_created = false;
    }
}

static void sup_release_device_fds(struct sup_device_fds *dev_fds) {
    if (!dev_fds) return;
    for (size_t i = 0; i < dev_fds->count; ++i) {
        if (dev_fds->owned[i] && dev_fds->fds[i] >= 0) {
            close(dev_fds->fds[i]);
            dev_fds->fds[i] = -1;
        }
    }
    dev_fds->count = 0;
    dev_fds->mask = 0;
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
    if (ctx->ipc_fd >= 0) {
        struct kindle_ipc_msg msg;
        kindle_ipc_msg_display_ready(&msg, ctx->generation);
        (void)kindle_ipc_send(ctx->ipc_fd, &msg, 200);
    }
}

static bool sup_spawn_app(struct kindle_supervisor_ctx *ctx,
                          const char *mode,
                          bool wait_display_ready) {
    sup_close_ipc(ctx);
    ctx->ipc_peer_ready = false;
    ctx->ipc_ordinary_exit = false;

    int ipc_pair[2] = {-1, -1};
    if (!kindle_ipc_pair_create(ipc_pair)) {
        return false;
    }

    char gen_buf[32];
    snprintf(gen_buf, sizeof(gen_buf), "%llu", (unsigned long long)ctx->generation);

    pid_t pid = fork();
    if (pid < 0) {
        close(ipc_pair[0]);
        close(ipc_pair[1]);
        return false;
    }
    if (pid == 0) {
        /* Restore default signal dispositions in the child. */
        signal(SIGTERM, SIG_DFL);
        signal(SIGINT, SIG_DFL);
        signal(SIGHUP, SIG_DFL);
        signal(SIGCHLD, SIG_DFL);
        signal(SIGPIPE, SIG_DFL);

        close(ipc_pair[0]);
        if (!kindle_ipc_prepare_child_fd(ipc_pair[1])) {
            _exit(127);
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

    close(ipc_pair[1]);
    ctx->ipc_fd = ipc_pair[0];

    ctx->app_pid = pid;
    ctx->app_birth = 0;
    ctx->app_running = true;
    ctx->app_sigstopped = false;
    ctx->app_framebuffer8_cap = false;

    /* Send initial KIPC v2 HELLO_SNAPSHOT (with optional SCM_RIGHTS device FDs). */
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

    struct sup_device_fds dev_fds;
    sup_collect_device_fds(ctx->cfg, &dev_fds);
    if (dev_fds.count > 0U) {
        (void)kindle_ipc_msg_set_fd_mask(&hello, dev_fds.mask);
        (void)kindle_ipc_send_fds(ctx->ipc_fd, &hello, dev_fds.fds, dev_fds.count, 500);
        sup_release_device_fds(&dev_fds);
    } else {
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

static bool sup_reap_app_nonblocking(struct kindle_supervisor_ctx *ctx,
                                     int *exit_code_out,
                                     bool *abnormal_out) {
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
        char exit_msg[128];
        bool abnormal = false;
        if (WIFEXITED(status)) {
            int code = WEXITSTATUS(status);
            if (code != 0) {
                snprintf(exit_msg, sizeof(exit_msg),
                         "app pid=%d exited status=%d", (int)ctx->app_pid, code);
                sup_log_note(ctx, exit_msg);
                if (!ctx->ipc_ordinary_exit) {
                    abnormal = true;
                }
            }
            if (exit_code_out) {
                *exit_code_out = code;
            }
        } else if (WIFSIGNALED(status)) {
            int sig = WTERMSIG(status);
            snprintf(exit_msg, sizeof(exit_msg),
                     "app pid=%d terminated by signal=%d", (int)ctx->app_pid, sig);
            sup_log_note(ctx, exit_msg);
            if (!ctx->ipc_ordinary_exit) {
                abnormal = true;
            }
            if (exit_code_out) {
                *exit_code_out = 128 + sig;
            }
        } else {
            snprintf(exit_msg, sizeof(exit_msg),
                     "app pid=%d ended with raw wait status=0x%x",
                     (int)ctx->app_pid, (unsigned)status);
            sup_log_note(ctx, exit_msg);
            if (!ctx->ipc_ordinary_exit) {
                abnormal = true;
            }
            if (exit_code_out) {
                *exit_code_out = 1;
            }
        }
        if (abnormal_out) {
            *abnormal_out = abnormal;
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
        if (abnormal_out) {
            *abnormal_out = !ctx->ipc_ordinary_exit;
        }
        return true;
    }
    return false;
}

static void sup_kill_app(struct kindle_supervisor_ctx *ctx,
                         struct sup_runtime_state *rt,
                         unsigned grace_ms) {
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
    bool abnormal = false;
    while (kindle_monotonic_ms() < deadline) {
        if (sup_reap_app_nonblocking(ctx, NULL, &abnormal)) {
            if (rt && abnormal) {
                rt->app_abnormal_exit = true;
            }
            return;
        }
        kindle_sleep_ms(20U);
    }
    (void)sup_signal_app(ctx, SIGKILL);
    uint64_t kill_deadline = kindle_monotonic_ms() + 1000U;
    while (kindle_monotonic_ms() < kill_deadline) {
        if (sup_reap_app_nonblocking(ctx, NULL, &abnormal)) {
            if (rt && abnormal) {
                rt->app_abnormal_exit = true;
            }
            return;
        }
        kindle_sleep_ms(20U);
    }
    if (rt && !ctx->ipc_ordinary_exit) {
        rt->app_abnormal_exit = true;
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

/* Non-blockingly poll and handle power events during a sleep/wake IPC handshake.
 * Returns true if `usbConfigured` arrived and the wait must abort immediately. */
static bool sup_poll_handshake_power(struct kindle_supervisor_ctx *ctx,
                                     struct sup_runtime_state *rt,
                                     bool in_sleep_handshake,
                                     bool *usb_exit_out) {
    while (kindle_power_observer_fd(&ctx->power_obs) >= 0) {
        enum kindle_power_event pev = KINDLE_POWER_EVENT_NONE;
        int pr = kindle_power_observer_poll(&ctx->power_obs, 0, &pev);
        if (pr == 1) {
            if (pev == KINDLE_POWER_EVENT_USB_CONFIGURED) {
                if (usb_exit_out) {
                    *usb_exit_out = true;
                }
                sup_pq_push(rt, ctx, pev);
                g_sup_terminate = 1;
                return true;
            }
            if (in_sleep_handshake) {
                if (pev == KINDLE_POWER_EVENT_EXITING_SCREEN_SAVER ||
                    pev == KINDLE_POWER_EVENT_OUT_OF_SCREEN_SAVER) {
                    sup_pq_push(rt, ctx, pev);
                    ctx->sleep_cycle.wake_queued = true;
                } else if (pev == KINDLE_POWER_EVENT_GOING_TO_SCREEN_SAVER &&
                           rt && rt->pq_count > 0U) {
                    sup_pq_push(rt, ctx, pev);
                }
            } else {
                if (pev == KINDLE_POWER_EVENT_GOING_TO_SCREEN_SAVER) {
                    sup_pq_push(rt, ctx, pev);
                } else if ((pev == KINDLE_POWER_EVENT_EXITING_SCREEN_SAVER ||
                            pev == KINDLE_POWER_EVENT_OUT_OF_SCREEN_SAVER) &&
                           rt && rt->pq_count > 0U) {
                    sup_pq_push(rt, ctx, pev);
                }
            }
            continue;
        }
        if (pr < 0) {
            sup_mark_power_obs_disconnected(ctx, rt);
        }
        break;
    }
    return false;
}

static void sup_handle_sleep_entry(struct kindle_supervisor_ctx *ctx,
                                   struct sup_runtime_state *rt,
                                   int sig_pipe_fd,
                                   bool *usb_exit_out) {
    if (ctx->sleep_cycle.phase != KINDLE_SUP_SLEEP_RUNNING || !ctx->app_running) {
        return;
    }
    if (ctx->ipc_fd >= 0) {
        (void)sup_drain_ipc_socket(ctx);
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
        if (kindle_ipc_send(ctx->ipc_fd, &sreq, 200) != 1) {
            sup_close_ipc(ctx);
        }
    }

    uint64_t deadline = now + timeout_ms;
    bool acked = false;
    bool cover_presented = false;
    bool ack_ok = false;

    while (!g_sup_terminate && ctx->ipc_fd >= 0) {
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
        if (peer_closed) {
            bool abnormal = false;
            if (sup_reap_app_nonblocking(ctx, NULL, &abnormal) && rt && abnormal) {
                rt->app_abnormal_exit = true;
            }
            break;
        }
        {
            bool abnormal = false;
            if (sup_reap_app_nonblocking(ctx, NULL, &abnormal)) {
                if (rt && abnormal) {
                    rt->app_abnormal_exit = true;
                }
                break;
            }
        }
        if (kindle_power_observer_fd(&ctx->power_obs) >= 0 &&
            (kindle_power_observer_has_queued(&ctx->power_obs) ||
             kindle_dbus_has_buffered_data(kindle_power_observer_dbus(&ctx->power_obs)))) {
            if (sup_poll_handshake_power(ctx, rt, true, usb_exit_out)) {
                break;
            }
        }
        uint64_t cur = kindle_monotonic_ms();
        if (cur >= deadline) {
            break;
        }
        uint64_t rem = deadline - cur;
        int wait_ms = rem > (uint64_t)INT_MAX ? INT_MAX : (int)rem;
        struct pollfd pfds[5];
        nfds_t nfds = 0;
        int sig_idx = -1;
        int power_idx = -1;
        int extra_idx = -1;
        int log_idx = -1;
        if (sig_pipe_fd >= 0) {
            sig_idx = (int)nfds;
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
        int pfd = kindle_power_observer_fd(&ctx->power_obs);
        if (pfd >= 0) {
            power_idx = (int)nfds;
            pfds[nfds].fd = pfd;
            pfds[nfds].events = POLLIN | POLLHUP | POLLERR;
            pfds[nfds].revents = 0;
            nfds++;
        }
        if (ctx->cfg->extra_poll_fd >= 0) {
            extra_idx = (int)nfds;
            pfds[nfds].fd = ctx->cfg->extra_poll_fd;
            pfds[nfds].events = POLLIN | POLLHUP | POLLERR;
            pfds[nfds].revents = 0;
            nfds++;
        }
        if (ctx->log_fifo_fd >= 0) {
            log_idx = (int)nfds;
            pfds[nfds].fd = ctx->log_fifo_fd;
            pfds[nfds].events = POLLIN;
            pfds[nfds].revents = 0;
            nfds++;
        }
        if (nfds > 0) {
            int pr = poll(pfds, nfds, wait_ms);
            if (pr > 0) {
                if (sig_idx >= 0 && (pfds[sig_idx].revents & POLLIN)) {
                    sup_drain_pipe(sig_pipe_fd);
                    g_sup_child_exited = 0;
                }
                if (log_idx >= 0 && (pfds[log_idx].revents & POLLIN)) {
                    sup_log_sink_drain(ctx);
                }
                if (extra_idx >= 0 && pfds[extra_idx].revents != 0 &&
                    ctx->cfg->on_extra_poll_event) {
                    ctx->cfg->on_extra_poll_event(ctx, pfds[extra_idx].revents,
                                                  ctx->cfg->user_data);
                }
                if (power_idx >= 0 && (pfds[power_idx].revents & (POLLIN | POLLHUP | POLLERR))) {
                    if (sup_poll_handshake_power(ctx, rt, true, usb_exit_out)) {
                        break;
                    }
                }
            }
        } else {
            kindle_sleep_ms((unsigned)wait_ms);
        }
    }

    if (g_sup_terminate) {
        return;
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
    sup_kill_app(ctx, rt, 500U);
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
                                 struct sup_runtime_state *rt,
                                 enum kindle_power_event ev,
                                 int sig_pipe_fd,
                                 bool *usb_exit_out) {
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
        if (!sup_take_display(ctx, &sb_probe, wm_fresh)) {
            g_sup_terminate = 1;
            return;
        }
        sup_bump_generation(ctx);
        if (rt) {
            rt->app_abnormal_exit = false;
        }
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
        int sr = 0;
        if (!fast_calibrated) {
            struct sup_device_fds dev_fds;
            sup_collect_device_fds(ctx->cfg, &dev_fds);
            if (dev_fds.count > 0U) {
                (void)kindle_ipc_msg_set_fd_mask(&wmsg, dev_fds.mask);
                sr = kindle_ipc_send_fds(ctx->ipc_fd, &wmsg, dev_fds.fds, dev_fds.count, 200);
                sup_release_device_fds(&dev_fds);
            } else {
                sr = kindle_ipc_send(ctx->ipc_fd, &wmsg, 200);
            }
        } else {
            sr = kindle_ipc_send(ctx->ipc_fd, &wmsg, 200);
        }
        if (sr != 1) {
            sup_close_ipc(ctx);
        }
    }

    if (ctx->app_sigstopped || ctx->cfg->park_with_sigstop) {
        (void)sup_signal_app(ctx, SIGCONT);
        ctx->app_sigstopped = false;
    }

    unsigned timeout_ms = ctx->cfg->resume_timeout_ms
                              ? ctx->cfg->resume_timeout_ms
                              : SUP_DEFAULT_RESUME_TIMEOUT_MS;

    uint64_t deadline = kindle_monotonic_ms() + timeout_ms;
    bool acked = false;
    bool ack_ok = false;

    while (!g_sup_terminate && ctx->ipc_fd >= 0) {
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
        if (peer_closed) {
            bool abnormal = false;
            if (sup_reap_app_nonblocking(ctx, NULL, &abnormal) && rt && abnormal) {
                rt->app_abnormal_exit = true;
            }
            if (ctx->ipc_ordinary_exit) {
                (void)kindle_sup_sleep_ack_resume(&ctx->sleep_cycle, cycle);
                ctx->cover_sleep_active = false;
                return;
            }
            break;
        }
        {
            bool abnormal = false;
            if (sup_reap_app_nonblocking(ctx, NULL, &abnormal)) {
                if (rt && abnormal) {
                    rt->app_abnormal_exit = true;
                }
                if (ctx->ipc_ordinary_exit) {
                    (void)kindle_sup_sleep_ack_resume(&ctx->sleep_cycle, cycle);
                    ctx->cover_sleep_active = false;
                    return;
                }
                break;
            }
        }
        if (kindle_power_observer_fd(&ctx->power_obs) >= 0 &&
            (kindle_power_observer_has_queued(&ctx->power_obs) ||
             kindle_dbus_has_buffered_data(kindle_power_observer_dbus(&ctx->power_obs)))) {
            if (sup_poll_handshake_power(ctx, rt, false, usb_exit_out)) {
                break;
            }
        }
        uint64_t cur = kindle_monotonic_ms();
        if (cur >= deadline) {
            break;
        }
        uint64_t rem = deadline - cur;
        int wait_ms = rem > (uint64_t)INT_MAX ? INT_MAX : (int)rem;
        struct pollfd pfds[5];
        nfds_t nfds = 0;
        int sig_idx = -1;
        int power_idx = -1;
        int extra_idx = -1;
        int log_idx = -1;
        if (sig_pipe_fd >= 0) {
            sig_idx = (int)nfds;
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
        int pfd = kindle_power_observer_fd(&ctx->power_obs);
        if (pfd >= 0) {
            power_idx = (int)nfds;
            pfds[nfds].fd = pfd;
            pfds[nfds].events = POLLIN | POLLHUP | POLLERR;
            pfds[nfds].revents = 0;
            nfds++;
        }
        if (ctx->cfg->extra_poll_fd >= 0) {
            extra_idx = (int)nfds;
            pfds[nfds].fd = ctx->cfg->extra_poll_fd;
            pfds[nfds].events = POLLIN | POLLHUP | POLLERR;
            pfds[nfds].revents = 0;
            nfds++;
        }
        if (ctx->log_fifo_fd >= 0) {
            log_idx = (int)nfds;
            pfds[nfds].fd = ctx->log_fifo_fd;
            pfds[nfds].events = POLLIN;
            pfds[nfds].revents = 0;
            nfds++;
        }
        if (nfds > 0) {
            int pr = poll(pfds, nfds, wait_ms);
            if (pr > 0) {
                if (sig_idx >= 0 && (pfds[sig_idx].revents & POLLIN)) {
                    sup_drain_pipe(sig_pipe_fd);
                    g_sup_child_exited = 0;
                }
                if (log_idx >= 0 && (pfds[log_idx].revents & POLLIN)) {
                    sup_log_sink_drain(ctx);
                }
                if (extra_idx >= 0 && pfds[extra_idx].revents != 0 &&
                    ctx->cfg->on_extra_poll_event) {
                    ctx->cfg->on_extra_poll_event(ctx, pfds[extra_idx].revents,
                                                  ctx->cfg->user_data);
                }
                if (power_idx >= 0 && (pfds[power_idx].revents & (POLLIN | POLLHUP | POLLERR))) {
                    if (sup_poll_handshake_power(ctx, rt, false, usb_exit_out)) {
                        break;
                    }
                }
            }
        } else {
            kindle_sleep_ms((unsigned)wait_ms);
        }
    }

    if (g_sup_terminate) {
        return;
    }

    if (acked && ack_ok && ctx->app_running) {
        (void)kindle_sup_sleep_ack_resume(&ctx->sleep_cycle, cycle);
        ctx->cover_sleep_active = false;
        return;
    }

    if (ctx->ipc_ordinary_exit) {
        (void)kindle_sup_sleep_ack_resume(&ctx->sleep_cycle, cycle);
        ctx->cover_sleep_active = false;
        return;
    }

    /* Resume failed or timed out: cold-restart app if allowed. */
    sup_kill_app(ctx, rt, 500U);
    if (ctx->cfg->cold_restart_on_sleep_timeout && !g_sup_terminate) {
        struct kindle_statusbar_probe sb_probe;
        kindle_statusbar_probe_init(&sb_probe);
        if (!ctx->display_ctl.display_owned && sup_should_prestart_sb_probe(ctx->cfg)) {
            kindle_display_statusbar_probe_start(&sb_probe);
        }
        bool wm_fresh = sup_run_snapshot(ctx, ctx->cfg->cover_sleep_enabled);
        if (!ctx->display_ctl.display_owned) {
            (void)sup_take_display(ctx, &sb_probe, wm_fresh);
        } else {
            kindle_display_statusbar_probe_abort(&sb_probe);
        }
        sup_bump_generation(ctx);
        if (rt) {
            rt->app_abnormal_exit = false;
        }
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
    cfg->park_with_sigstop = true;
    cfg->cold_restart_on_sleep_timeout = true;
    cfg->suspend_timeout_ms = SUP_DEFAULT_SUSPEND_TIMEOUT_MS;
    cfg->cover_suspend_timeout_ms = SUP_DEFAULT_COVER_SUSPEND_TIMEOUT_MS;
    cfg->resume_timeout_ms = SUP_DEFAULT_RESUME_TIMEOUT_MS;
    cfg->statusbar_timeout_ms = SUP_DEFAULT_STATUSBAR_TIMEOUT_MS;
    cfg->pass_fb_fd = -1;
    cfg->pass_touch_fd = -1;
    cfg->pass_stylus_fd = -1;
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
    struct sup_runtime_state rt;
    memset(&rt, 0, sizeof(rt));
    ctx.cfg = cfg;
    ctx.pdir.fd = -1;
    ctx.ipc_fd = -1;
    ctx.log_fifo_fd = -1;
    ctx.log_file_fd = -1;
    ctx.pending_power_event = KINDLE_POWER_EVENT_NONE;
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
        /* Always warm the actual executed inode (the ext3 cache mirror when
         * mirroring succeeded) instead of warming the FUSE source path. */
        struct kindle_sup_prefetch_plan resolved_plan = *cfg->prefetch_plan;
        if (!resolved_plan.exe_path ||
            (cfg->exe_path && strcmp(resolved_plan.exe_path, cfg->exe_path) == 0)) {
            resolved_plan.exe_path = ctx.exec_path;
        }
        prefetch_pid = kindle_sup_prefetch_spawn(&resolved_plan);
    }

    /* Start read-only async statusbar probe early when legacy PATH tools are selected. */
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

    /* Open optional built-in bounded FIFO log sink before spawning the app. */
    sup_log_sink_open(&ctx);

    /* Save initial `/dev/fb0` grayscale before spawning the app so abnormal
     * dark-mode crashes can restore stock polarity on cleanup. */
    sup_fb_save_grayscale(cfg, &rt);

    /* Cold-start overlap or standard take-display-then-spawn order. */
    int exit_code = 0;
    bool usb_exit = false;

    if (cfg->wait_display_ready) {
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
        if (!sup_spawn_app(&ctx, "normal", false)) {
            exit_code = 7;
            goto cleanup;
        }
    }

    /* Main poll loop: multiplexes sig_pipe + power_observer fd + KIPC socketpair + log FIFO. */
    while (!g_sup_terminate) {
        if (prefetch_pid > 0) {
            kindle_sup_prefetch_reap(&prefetch_pid, false);
        }

        if (ctx.restart_requested && !ctx.app_running) {
            ctx.restart_requested = false;
            sup_bump_generation(&ctx);
            struct kindle_statusbar_probe restart_sb_probe;
            kindle_statusbar_probe_init(&restart_sb_probe);
            if (!ctx.display_ctl.display_owned && sup_should_prestart_sb_probe(cfg)) {
                kindle_display_statusbar_probe_start(&restart_sb_probe);
            }
            bool wm_fresh = sup_run_snapshot(&ctx, cfg->cover_sleep_enabled);
            if (!ctx.display_ctl.display_owned &&
                !sup_take_display(&ctx, &restart_sb_probe, wm_fresh)) {
                exit_code = 8;
                break;
            }
            kindle_display_statusbar_probe_abort(&restart_sb_probe);
            rt.app_abnormal_exit = false;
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
        if (ctx.log_fifo_fd >= 0) {
            sup_log_sink_drain(&ctx);
        }

        {
            bool abnormal = false;
            if (ctx.app_running && sup_reap_app_nonblocking(&ctx, &exit_code, &abnormal)) {
                if (ctx.ipc_ordinary_exit) {
                    exit_code = 0;
                    abnormal = false;
                }
                if (abnormal) {
                    rt.app_abnormal_exit = true;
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
        }

        if (cfg->on_poll_tick) {
            cfg->on_poll_tick(&ctx, cfg->user_data);
            if (ctx.restart_requested && !ctx.app_running) {
                continue;
            }
        }

        /* Dispatch queued power events captured during a sleep/wake handshake (FIFO). */
        if (sup_pq_has_events(&rt, &ctx)) {
            enum kindle_power_event pev = sup_pq_pop(&rt, &ctx);
            if (pev == KINDLE_POWER_EVENT_GOING_TO_SCREEN_SAVER) {
                sup_handle_sleep_entry(&ctx, &rt, sig_pipe[0], &usb_exit);
            } else if (pev == KINDLE_POWER_EVENT_EXITING_SCREEN_SAVER ||
                       pev == KINDLE_POWER_EVENT_OUT_OF_SCREEN_SAVER) {
                sup_handle_wake_exit(&ctx, &rt, pev, sig_pipe[0], &usb_exit);
            } else if (pev == KINDLE_POWER_EVENT_USB_CONFIGURED) {
                usb_exit = true;
                break;
            }
            continue;
        }

        /* Attempt throttled reconnect (every 2s) if the power observer disconnected. */
        sup_maybe_reconnect_power_obs(&ctx, &rt);

        /* Drain any queued power events or buffered D-Bus bytes before sleeping in poll(). */
        enum kindle_power_event ev = KINDLE_POWER_EVENT_NONE;
        if (kindle_power_observer_fd(&ctx.power_obs) >= 0 &&
            (kindle_power_observer_has_queued(&ctx.power_obs) ||
             kindle_dbus_has_buffered_data(kindle_power_observer_dbus(&ctx.power_obs)))) {
            int pr = kindle_power_observer_poll(&ctx.power_obs, 0, &ev);
            if (pr == 1) {
                if (ev == KINDLE_POWER_EVENT_GOING_TO_SCREEN_SAVER) {
                    sup_handle_sleep_entry(&ctx, &rt, sig_pipe[0], &usb_exit);
                } else if (ev == KINDLE_POWER_EVENT_EXITING_SCREEN_SAVER ||
                           ev == KINDLE_POWER_EVENT_OUT_OF_SCREEN_SAVER) {
                    sup_handle_wake_exit(&ctx, &rt, ev, sig_pipe[0], &usb_exit);
                } else if (ev == KINDLE_POWER_EVENT_USB_CONFIGURED) {
                    usb_exit = true;
                    break;
                }
                continue;
            } else if (pr < 0) {
                sup_mark_power_obs_disconnected(&ctx, &rt);
                continue;
            }
        }

        struct pollfd pfds[5];
        nfds_t nfds = 1;
        int power_idx = -1;
        int extra_idx = -1;
        int ipc_idx = -1;
        int log_idx = -1;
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
        if (ctx.log_fifo_fd >= 0) {
            log_idx = (int)nfds;
            pfds[nfds].fd = ctx.log_fifo_fd;
            pfds[nfds].events = POLLIN;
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

        if (log_idx >= 0 && (pfds[log_idx].revents & POLLIN)) {
            sup_log_sink_drain(&ctx);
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
                    sup_handle_sleep_entry(&ctx, &rt, sig_pipe[0], &usb_exit);
                } else if (ev == KINDLE_POWER_EVENT_EXITING_SCREEN_SAVER ||
                           ev == KINDLE_POWER_EVENT_OUT_OF_SCREEN_SAVER) {
                    sup_handle_wake_exit(&ctx, &rt, ev, sig_pipe[0], &usb_exit);
                } else if (ev == KINDLE_POWER_EVENT_USB_CONFIGURED) {
                    usb_exit = true;
                    break;
                }
            } else if (pr < 0) {
                sup_mark_power_obs_disconnected(&ctx, &rt);
            }
        }
    }

cleanup:
    kindle_display_statusbar_probe_abort(&startup_sb_probe);
    if (ctx.app_running) {
        sup_kill_app(&ctx, &rt, SUP_APP_EXIT_GRACE_MS);
    }
    if (rt.app_abnormal_exit) {
        sup_fb_restore_grayscale(&ctx, &rt);
    }
    sup_log_sink_drain(&ctx);
    sup_log_sink_close(&ctx);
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
