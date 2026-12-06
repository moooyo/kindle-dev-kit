/* Shared static C11 in-process Kindle startup snapshot implementation. */
#define _GNU_SOURCE

#include "kindle_startup_snapshot.h"
#include "kindle_evdev_probe.h"
#include "kindle_native_query.h"

#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#define SS_EVENT_KEY 1U
#define SS_EVENT_REL 2U
#define SS_EVENT_ABS 3U
#define SS_MAX_LIPC_REPLY 128U
#define SS_MAX_BLANKET_REPLY 1024U

struct ss_sensor {
    int fd;
    bool has_sensor;
    bool used_fast_path;
    uint64_t fs_dev;
    uint64_t inode;
    dev_t rdev;
    struct kindle_evdev_snapshot snapshot;
};

static void ss_copy_str(char *dst, size_t cap, const char *src) {
    if (!dst || cap == 0) return;
    if (!src) {
        dst[0] = '\0';
        return;
    }
    size_t n = strnlen(src, cap - 1);
    memcpy(dst, src, n);
    dst[n] = '\0';
}

static bool ss_parse_pid_strict(const char *s, pid_t *out) {
    if (!s || !*s || !out) return false;
    uint64_t acc = 0;
    for (const char *p = s; *p; ++p) {
        if (*p < '0' || *p > '9') return false;
        uint64_t d = (uint64_t)(*p - '0');
        if (acc > ((uint64_t)INT_MAX - d) / 10ULL) return false;
        acc = acc * 10ULL + d;
    }
    if (acc == 0) return false;
    *out = (pid_t)acc;
    return true;
}

static const char *ss_proc_root(const struct kindle_startup_snapshot_opts *opts) {
    return (opts->proc_root && *opts->proc_root) ? opts->proc_root : "/proc";
}

static const char *ss_dev_input_root(const struct kindle_startup_snapshot_opts *opts) {
    return (opts->dev_input_root && *opts->dev_input_root) ? opts->dev_input_root : "/dev/input";
}

static const char *ss_sysfs_input_root(const struct kindle_startup_snapshot_opts *opts) {
    return (opts->sysfs_input_root && *opts->sysfs_input_root)
               ? opts->sysfs_input_root
               : "/sys/class/input";
}

static bool ss_trusted_sensor_name(const char *name) {
    size_t len = strnlen(name, KINDLE_EVDEV_NAME_BYTES);
    return kindle_evdev_name_equals_ci(name, len, "bma4xy_feature") ||
           kindle_evdev_name_has_token_ci(name, len, "kx132");
}

static bool ss_valid_node_stat(const struct kindle_startup_snapshot_opts *opts,
                               const struct stat *st) {
    return opts->allow_mock_evdev ? S_ISREG(st->st_mode) : S_ISCHR(st->st_mode);
}

static bool ss_capture_evdev_snapshot(const struct kindle_startup_snapshot_opts *opts,
                                      struct kindle_evdev_snapshot *snap) {
    struct kindle_evdev_probe_opts popts = {
        .dev_input_root = ss_dev_input_root(opts),
        .sysfs_input_root = ss_sysfs_input_root(opts),
        .allow_regular_nodes = opts->allow_mock_evdev,
    };
    return kindle_evdev_capture_snapshot(&popts, snap);
}

static int ss_inspect_sensor_fd(const struct kindle_startup_snapshot_opts *opts,
                                int fd,
                                char name_out[KINDLE_EVDEV_NAME_BYTES]) {
    struct stat st;
    if (fstat(fd, &st) != 0) return -1;
    if (!ss_valid_node_stat(opts, &st)) return 0;

    if (opts->allow_mock_evdev) {
        char buf[256];
        ssize_t n = pread(fd, buf, sizeof(buf) - 1, 0);
        if (n <= 0) return -1;
        buf[n] = '\0';
        char *nl = strchr(buf, '\n');
        if (nl) *nl = '\0';
        char *sp1 = strchr(buf, ' ');
        if (!sp1) return 0;
        *sp1 = '\0';
        char *sp2 = strchr(sp1 + 1, ' ');
        if (!sp2) return 0;
        *sp2 = '\0';
        unsigned long long ev_val = strtoull(buf, NULL, 16);
        unsigned long long abs_val = strtoull(sp1 + 1, NULL, 16);
        if (!(ev_val & (1ULL << SS_EVENT_ABS)) ||
            (ev_val & (1ULL << SS_EVENT_KEY)) ||
            (ev_val & (1ULL << SS_EVENT_REL)) ||
            abs_val != (1ULL << KINDLE_EVDEV_ABS_PRESSURE)) {
            return 0;
        }
        ss_copy_str(name_out, KINDLE_EVDEV_NAME_BYTES, sp2 + 1);
        return ss_trusted_sensor_name(name_out) ? 1 : 0;
    }

    struct kindle_evdev_caps caps;
    if (!kindle_evdev_probe_caps(fd, &caps)) return -1;
    if (!kindle_evdev_has_bit(caps.ev_bits, KINDLE_EVDEV_EV_WORDS, SS_EVENT_ABS) ||
        kindle_evdev_has_bit(caps.ev_bits, KINDLE_EVDEV_EV_WORDS, SS_EVENT_KEY) ||
        kindle_evdev_has_bit(caps.ev_bits, KINDLE_EVDEV_EV_WORDS, SS_EVENT_REL) ||
        !kindle_evdev_pressure_only_axes(caps.abs_bits, KINDLE_EVDEV_ABS_WORDS)) {
        return 0;
    }
    memcpy(name_out, caps.name, caps.name_len);
    name_out[caps.name_len] = '\0';
    return ss_trusted_sensor_name(name_out) ? 1 : 0;
}

static int ss_open_event_node(const struct kindle_startup_snapshot_opts *opts, unsigned index) {
    char path[256];
    if (snprintf(path, sizeof(path), "%s/event%u", ss_dev_input_root(opts), index) >= (int)sizeof(path)) {
        errno = ENAMETOOLONG;
        return -1;
    }
    return open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW);
}

static void ss_release_sensor(struct ss_sensor *h) {
    if (h->fd >= 0) {
        close(h->fd);
        h->fd = -1;
    }
}

static bool ss_acquire_sensor(const struct kindle_startup_snapshot_opts *opts, struct ss_sensor *h) {
    memset(h, 0, sizeof(*h));
    h->fd = -1;

    struct kindle_evdev_snapshot snap;
    bool snap_ok = ss_capture_evdev_snapshot(opts, &snap);
    if (snap_ok) {
        int found_fd = -1;
        struct stat found_st;
        memset(&found_st, 0, sizeof(found_st));
        bool current = true;

        for (size_t i = 0; i < snap.count; ++i) {
            if (!ss_trusted_sensor_name(snap.entries[i].name)) continue;
            int fd = ss_open_event_node(opts, snap.entries[i].index);
            if (fd < 0) {
                current = false;
                break;
            }
            struct stat st;
            char name[KINDLE_EVDEV_NAME_BYTES];
            if (fstat(fd, &st) != 0 ||
                !ss_valid_node_stat(opts, &st) ||
                (uint64_t)st.st_dev != snap.entries[i].fs_dev ||
                (uint64_t)st.st_ino != snap.entries[i].inode ||
                st.st_rdev != snap.entries[i].rdev ||
                ss_inspect_sensor_fd(opts, fd, name) != 1 ||
                strcmp(name, snap.entries[i].name) != 0) {
                close(fd);
                current = false;
                break;
            }
            if (found_fd >= 0) {
                close(fd);
                close(found_fd);
                return false;
            }
            found_fd = fd;
            found_st = st;
        }
        if (current && found_fd >= 0) {
            struct kindle_evdev_snapshot recheck;
            if (ss_capture_evdev_snapshot(opts, &recheck) &&
                kindle_evdev_snapshots_equal(&snap, &recheck)) {
                h->fd = found_fd;
                h->has_sensor = true;
                h->used_fast_path = true;
                h->fs_dev = (uint64_t)found_st.st_dev;
                h->inode = (uint64_t)found_st.st_ino;
                h->rdev = found_st.st_rdev;
                h->snapshot = snap;
                return true;
            }
        }
        if (found_fd >= 0) close(found_fd);
    }

    int found_fd = -1;
    struct stat found_st;
    memset(&found_st, 0, sizeof(found_st));
    for (unsigned idx = 0; idx < KINDLE_EVDEV_MAX_EVENTS; ++idx) {
        int fd = ss_open_event_node(opts, idx);
        if (fd < 0) {
            if (errno == ENOENT) continue;
            if (found_fd >= 0) close(found_fd);
            return false;
        }
        char name[KINDLE_EVDEV_NAME_BYTES];
        int match = ss_inspect_sensor_fd(opts, fd, name);
        if (match < 0) {
            close(fd);
            if (found_fd >= 0) close(found_fd);
            return false;
        }
        if (match == 1) {
            if (found_fd >= 0 || fstat(fd, &found_st) != 0) {
                close(fd);
                if (found_fd >= 0) close(found_fd);
                return false;
            }
            found_fd = fd;
        } else {
            close(fd);
        }
    }
    h->fd = found_fd;
    h->has_sensor = (found_fd >= 0);
    h->used_fast_path = (found_fd < 0 && snap_ok);
    if (found_fd >= 0) {
        h->fs_dev = (uint64_t)found_st.st_dev;
        h->inode = (uint64_t)found_st.st_ino;
        h->rdev = found_st.st_rdev;
    } else if (snap_ok) {
        h->snapshot = snap;
    }
    return true;
}

static bool ss_reverify_sensor(const struct kindle_startup_snapshot_opts *opts,
                               const struct ss_sensor *h) {
    if (h->has_sensor) {
        struct stat st;
        if (h->fd < 0 || fstat(h->fd, &st) != 0 ||
            !ss_valid_node_stat(opts, &st) ||
            (uint64_t)st.st_dev != h->fs_dev ||
            (uint64_t)st.st_ino != h->inode ||
            st.st_rdev != h->rdev) {
            return false;
        }
        if (h->used_fast_path) {
            struct kindle_evdev_snapshot current;
            return ss_capture_evdev_snapshot(opts, &current) &&
                   kindle_evdev_snapshots_equal(&h->snapshot, &current);
        }
        bool saw_pinned = false;
        for (unsigned idx = 0; idx < KINDLE_EVDEV_MAX_EVENTS; ++idx) {
            char path[256];
            if (snprintf(path, sizeof(path), "%s/event%u", ss_dev_input_root(opts), idx) >= (int)sizeof(path)) {
                return false;
            }
            struct stat nst;
            if (lstat(path, &nst) != 0) {
                if (errno == ENOENT) continue;
                return false;
            }
            if ((uint64_t)nst.st_dev == h->fs_dev &&
                (uint64_t)nst.st_ino == h->inode &&
                nst.st_rdev == h->rdev) {
                saw_pinned = true;
                continue;
            }
            int fd = ss_open_event_node(opts, idx);
            if (fd < 0) {
                if (errno == ENOENT) continue;
                return false;
            }
            char name[KINDLE_EVDEV_NAME_BYTES];
            int match = ss_inspect_sensor_fd(opts, fd, name);
            close(fd);
            if (match != 0) return false;
        }
        return saw_pinned;
    }
    if (h->used_fast_path) {
        struct kindle_evdev_snapshot current;
        return ss_capture_evdev_snapshot(opts, &current) &&
               kindle_evdev_snapshots_equal(&h->snapshot, &current);
    }
    for (unsigned idx = 0; idx < KINDLE_EVDEV_MAX_EVENTS; ++idx) {
        int fd = ss_open_event_node(opts, idx);
        if (fd < 0) {
            if (errno == ENOENT) continue;
            return false;
        }
        char name[KINDLE_EVDEV_NAME_BYTES];
        int match = ss_inspect_sensor_fd(opts, fd, name);
        close(fd);
        if (match != 0) return false;
    }
    return true;
}

static bool ss_probe_fb_rotation(const struct kindle_startup_snapshot_opts *opts,
                                 uint32_t *rotation) {
    if (opts->fb_rotate_override >= 0) {
        if (opts->fb_rotate_override > 3) return false;
        *rotation = (uint32_t)opts->fb_rotate_override;
        return true;
    }
    struct kindle_nq_fb_info info;
    if (!kindle_nq_probe_framebuffer(opts->fb_path, &info) || info.rotate > 3U) return false;
    *rotation = info.rotate;
    return true;
}

static const char *ss_map_accel_direction(const char *raw, bool is_scribe) {
    if (strcmp(raw, "U") == 0) return "U";
    if (strcmp(raw, "D") == 0) return "D";
    if (is_scribe && strcmp(raw, "L") == 0) return "U";
    if (is_scribe && strcmp(raw, "R") == 0) return "D";
    return NULL;
}

static bool ss_parse_cover_sleep(const char *reply) {
    if (!reply || strstr(reply, "ad_screensaver") != NULL) return false;
    for (const char *c = reply; *c; ++c) {
        if (!isspace((unsigned char)*c)) return true;
    }
    return false;
}

static bool ss_scan_wm_proc(const struct kindle_startup_snapshot_opts *opts,
                            struct kindle_startup_snapshot_result *out) {
    const char *wm_comm = (opts->wm_comm && *opts->wm_comm) ? opts->wm_comm : "awesome";
    size_t wm_len = strlen(wm_comm);

    DIR *dir = opendir(ss_proc_root(opts));
    if (!dir) return false;
    int proc_fd = dirfd(dir);
    bool any_running = false;
    bool any_stopped = false;

    struct dirent *de;
    while ((de = readdir(dir)) != NULL) {
        const char *name = de->d_name;
        if (name[0] < '1' || name[0] > '9') continue;
        pid_t pid = 0;
        if (!ss_parse_pid_strict(name, &pid)) continue;

        char rel[64];
        if (snprintf(rel, sizeof(rel), "%s/stat", name) >= (int)sizeof(rel)) continue;
        int fd = openat(proc_fd, rel, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW);
        if (fd < 0) continue;
        char buf[1024];
        ssize_t n = -1;
        do {
            n = read(fd, buf, sizeof(buf) - 1);
        } while (n < 0 && errno == EINTR);
        close(fd);
        if (n <= 0 || (size_t)n >= sizeof(buf) - 1) continue;
        buf[n] = '\0';

        char *lp = strchr(buf, '(');
        char *rp = strrchr(buf, ')');
        if (!lp || !rp || rp <= lp + 1) continue;
        if ((size_t)(rp - (lp + 1)) != wm_len || memcmp(lp + 1, wm_comm, wm_len) != 0) continue;
        if (rp[1] != ' ' || rp[2] == '\0') continue;

        char state = rp[2];
        if (out->wm_count >= KINDLE_SS_MAX_WM_PIDS) {
            closedir(dir);
            return false;
        }
        out->wm_pids[out->wm_count++] = pid;
        if (state == 'T' || state == 't') any_stopped = true;
        else if (state != 'Z' && state != 'X' && state != 'x') any_running = true;
    }
    closedir(dir);

    ss_copy_str(out->wm_state, sizeof(out->wm_state),
                any_stopped ? "stopped" : (any_running ? "running" : "none"));
    return true;
}

static bool ss_calibrate_portrait(struct kindle_dbus_client *dbus,
                                  const struct kindle_startup_snapshot_opts *opts,
                                  bool is_scribe,
                                  const char *prefetched_power,
                                  uint64_t deadline_ms,
                                  char out[16]) {
    if (!prefetched_power || strcmp(prefetched_power, "active") != 0) {
        return false;
    }

    struct ss_sensor sensor;
    memset(&sensor, 0, sizeof(sensor));
    sensor.fd = -1;
    bool ok = false;

    uint32_t rot_before = 0, rot_after = 0;
    const char *first_dir = NULL;
    char reply[SS_MAX_LIPC_REPLY + 1];
    size_t rlen = 0;

    if (!ss_acquire_sensor(opts, &sensor) || !ss_probe_fb_rotation(opts, &rot_before)) {
        goto cleanup;
    }

    if (sensor.has_sensor) {
        if (!kindle_dbus_lipc_get_string(dbus, "com.lab126.winmgr", "accelerometer",
                                         true, deadline_ms, reply, sizeof(reply), &rlen)) {
            goto cleanup;
        }
        first_dir = ss_map_accel_direction(reply, is_scribe);
        if (!first_dir) goto cleanup;
    } else {
        first_dir = "FIXED";
    }

    if (!ss_reverify_sensor(opts, &sensor) ||
        !ss_probe_fb_rotation(opts, &rot_after) ||
        rot_after != rot_before) {
        goto cleanup;
    }

    if (sensor.has_sensor) {
        struct kindle_lipc_query verify[2];
        memset(verify, 0, sizeof(verify));
        verify[0] = (struct kindle_lipc_query){
            .service = "com.lab126.winmgr",
            .property = "accelerometer",
            .trim = true,
            .optional = true,
            .max_len = SS_MAX_LIPC_REPLY,
        };
        verify[1] = (struct kindle_lipc_query){
            .service = "com.lab126.powerd",
            .property = "state",
            .trim = true,
            .optional = true,
            .max_len = SS_MAX_LIPC_REPLY,
        };
        if (!kindle_dbus_lipc_query_batch(dbus, verify, 2, deadline_ms) ||
            !verify[0].ok || !verify[1].ok) {
            goto cleanup;
        }
        const char *second_dir = ss_map_accel_direction(verify[0].value, is_scribe);
        if (!second_dir || strcmp(second_dir, first_dir) != 0 ||
            strcmp(verify[1].value, "active") != 0) {
            goto cleanup;
        }
    } else {
        if (!kindle_dbus_lipc_get_string(dbus, "com.lab126.powerd", "state",
                                         true, deadline_ms, reply, sizeof(reply), &rlen) ||
            strcmp(reply, "active") != 0) {
            goto cleanup;
        }
    }

    int n = snprintf(out, 16, "%s:%u", first_dir, (unsigned int)rot_before);
    if (n > 0 && n < 16) ok = true;

cleanup:
    ss_release_sensor(&sensor);
    return ok;
}

bool kindle_startup_snapshot_run(struct kindle_dbus_client *dbus,
                                 const struct kindle_startup_snapshot_opts *opts,
                                 uint64_t deadline_ms,
                                 struct kindle_startup_snapshot_result *out) {
    if (!dbus || dbus->fd < 0 || !opts || !opts->profile || !out) return false;
    memset(out, 0, sizeof(*out));
    out->cover_sleep = opts->with_cover_sleep ? 0 : -1;

    if (!ss_scan_wm_proc(opts, out)) return false;

    bool is_scribe = (strcmp(opts->profile, "scribe") == 0);
    bool need_theme = (opts->with_native_theme && strcmp(out->wm_state, "running") == 0);
    if (!opts->with_cover_sleep && !need_theme) return true;

    struct kindle_lipc_query batch[3];
    memset(batch, 0, sizeof(batch));
    size_t count = 0;
    int idx_cover = -1, idx_epdc = -1, idx_power = -1;

    if (opts->with_cover_sleep) {
        idx_cover = (int)count;
        batch[count++] = (struct kindle_lipc_query){
            .service = "com.lab126.blanket",
            .property = "load",
            .trim = false,
            .optional = true,
            .max_len = SS_MAX_BLANKET_REPLY,
        };
    }
    if (need_theme) {
        idx_epdc = (int)count;
        batch[count++] = (struct kindle_lipc_query){
            .service = "com.lab126.winmgr",
            .property = "epdcMode",
            .trim = true,
            .optional = true,
            .max_len = SS_MAX_LIPC_REPLY,
        };
        idx_power = (int)count;
        batch[count++] = (struct kindle_lipc_query){
            .service = "com.lab126.powerd",
            .property = "state",
            .trim = true,
            .optional = true,
            .max_len = SS_MAX_LIPC_REPLY,
        };
    }

    if (!kindle_dbus_lipc_query_batch(dbus, batch, count, deadline_ms)) return false;

    if (opts->with_cover_sleep && idx_cover >= 0 && batch[idx_cover].ok &&
        batch[idx_cover].value_len > 0) {
        out->cover_sleep = ss_parse_cover_sleep(batch[idx_cover].value) ? 1 : 0;
    }
    if (need_theme) {
        if (idx_epdc >= 0 && batch[idx_epdc].ok &&
            (strcmp(batch[idx_epdc].value, "Y8") == 0 ||
             strcmp(batch[idx_epdc].value, "Y8INV") == 0)) {
            ss_copy_str(out->epdc, sizeof(out->epdc), batch[idx_epdc].value);
        }
        const char *power_state = (idx_power >= 0 && batch[idx_power].ok)
                                      ? batch[idx_power].value
                                      : NULL;
        char cal[16] = { 0 };
        if (ss_calibrate_portrait(dbus, opts, is_scribe, power_state, deadline_ms, cal)) {
            ss_copy_str(out->portrait, sizeof(out->portrait), cal);
        }
    }
    return true;
}
