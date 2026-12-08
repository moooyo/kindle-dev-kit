/* Kindle Scribe Wacom EMR stylus and EPDC A2 probe utility.
 *
 * Standalone C11 ARMv7 musl static tool:
 *   --inspect                  Scan /sys/class/input/event0..15, print name/key/abs
 *                              caps, and open ONLY BTN_TOOL_PEN EMR devices to query
 *                              EVIOCGNAME, EVIOCGID, and EVIOCGABS ranges.
 *   --listen-ms <ms>           Open ONLY the discovered EMR device and record live
 *                              event rate, axis bounds, and button transitions.
 *   --probe-epdc-a2            Inspect /dev/fb0 geometry and MXCFB_SEND_UPDATE_MTK ABI
 *                              (read-only by default).
 *   --probe-epdc-a2 --run-a2-bench
 *                              Additionally time non-overlapping vs overlapping 32x32
 *                              A2 partial updates on a tiny corner rect, restoring
 *                              original pixels verbatim afterward.
 */
#define _FILE_OFFSET_BITS 64
#define _POSIX_C_SOURCE 200809L

#include <ctype.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <limits.h>
#include <linux/fb.h>
#include <linux/input.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/utsname.h>
#include <time.h>
#include <unistd.h>

#define MAX_EVENT_INDEX 15
#define KEY_CAPS_U64_WORDS 12
#define EVDEV_BATCH_CAP 32

#ifndef BTN_TOOL_PEN
#define BTN_TOOL_PEN 0x140
#endif
#ifndef BTN_TOOL_RUBBER
#define BTN_TOOL_RUBBER 0x141
#endif
#ifndef BTN_TOUCH
#define BTN_TOUCH 0x14a
#endif
#ifndef BTN_STYLUS
#define BTN_STYLUS 0x14b
#endif
#ifndef BTN_STYLUS2
#define BTN_STYLUS2 0x14c
#endif
#ifndef ABS_PRESSURE
#define ABS_PRESSURE 0x18
#endif
#ifndef ABS_DISTANCE
#define ABS_DISTANCE 0x19
#endif
#ifndef ABS_TILT_X
#define ABS_TILT_X 0x1a
#endif
#ifndef ABS_TILT_Y
#define ABS_TILT_Y 0x1b
#endif
#ifndef SYN_DROPPED
#define SYN_DROPPED 0x03
#endif

/* Kindle MediaTek EPDC ABI (matches crates/kindle-hw/src/epdc/ffi.rs). */
struct mxcfb_rect {
    uint32_t top;
    uint32_t left;
    uint32_t width;
    uint32_t height;
};

struct mxcfb_alt_buffer_data {
    uint32_t phys_addr;
    uint32_t width;
    uint32_t height;
    struct mxcfb_rect alt_update_region;
};

struct mxcfb_swipe_data {
    uint32_t direction;
    uint32_t steps;
};

struct mxcfb_update_data_mtk {
    struct mxcfb_rect update_region;
    uint32_t waveform_mode;
    uint32_t update_mode;
    uint32_t update_marker;
    int32_t temp;
    uint32_t flags;
    int32_t dither_mode;
    int32_t quant_bit;
    struct mxcfb_alt_buffer_data alt_buffer_data;
    struct mxcfb_swipe_data swipe_data;
    uint32_t hist_bw_waveform_mode;
    uint32_t hist_gray_waveform_mode;
    uint32_t ts_pxp;
    uint32_t ts_epdc;
};

struct mxcfb_update_marker_data {
    uint32_t update_marker;
    uint32_t collision_test;
};

_Static_assert(sizeof(struct mxcfb_update_data_mtk) == 96, "MTK update struct must be 96 bytes");
_Static_assert(sizeof(struct mxcfb_update_marker_data) == 8, "marker struct must be 8 bytes");

#define MXCFB_SEND_UPDATE_MTK 0x4060462eUL
#define MXCFB_WAIT_FOR_UPDATE_COMPLETE 0xc008462fUL
#define WAVEFORM_MODE_GL16 3U
#define WAVEFORM_MODE_A2_MODERN 6U
#define UPDATE_MODE_PARTIAL 0U
#define TEMP_USE_AMBIENT 0x1000

/* Explicit wire-format input_event for 32-bit ARM kernels (avoids musl 1.2
 * 64-bit time_t struct expansion mismatch against Linux 4.9/4.19 ARMv7 evdev). */
#if defined(__arm__)
struct raw_evdev_event {
    uint32_t tv_sec;
    uint32_t tv_usec;
    uint16_t type;
    uint16_t code;
    int32_t value;
};
_Static_assert(sizeof(struct raw_evdev_event) == 16, "ARMv7 evdev event must be 16 bytes");
#else
struct raw_evdev_event {
    struct timeval time;
    uint16_t type;
    uint16_t code;
    int32_t value;
};
#endif

static int fail(const char *msg) {
    fprintf(stderr, "emr-stylus-probe: %s\n", msg);
    return 1;
}

static uint64_t monotonic_us(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0;
    }
    return (uint64_t) ts.tv_sec * 1000000ULL + (uint64_t) (ts.tv_nsec / 1000L);
}

static void print_json_string(const char *s) {
    putchar('"');
    for (const unsigned char *p = (const unsigned char *) s; *p != '\0'; ++p) {
        unsigned char c = *p;
        switch (c) {
            case '"':  fputs("\\\"", stdout); break;
            case '\\': fputs("\\\\", stdout); break;
            case '\b': fputs("\\b", stdout); break;
            case '\f': fputs("\\f", stdout); break;
            case '\n': fputs("\\n", stdout); break;
            case '\r': fputs("\\r", stdout); break;
            case '\t': fputs("\\t", stdout); break;
            default:
                if (c < 0x20) {
                    printf("\\u%04x", (unsigned int) c);
                } else {
                    putchar((int) c);
                }
                break;
        }
    }
    putchar('"');
}

static bool read_sysfs_line(const char *path, char *buf, size_t cap) {
    if (cap < 2) return false;
    int fd = open(path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0) return false;
    size_t total = 0;
    while (total + 1 < cap) {
        ssize_t n = read(fd, buf + total, cap - 1 - total);
        if (n < 0) {
            if (errno == EINTR) continue;
            close(fd);
            return false;
        }
        if (n == 0) break;
        total += (size_t) n;
    }
    close(fd);
    buf[total] = '\0';
    while (total > 0 && (buf[total - 1] == '\n' || buf[total - 1] == '\r' || buf[total - 1] == ' ')) {
        buf[--total] = '\0';
    }
    return true;
}

static unsigned int detect_kernel_word_bits(void) {
    struct utsname u;
    if (uname(&u) == 0) {
        if (strstr(u.machine, "64") != NULL) {
            return 64U;
        }
        return 32U;
    }
    return (unsigned int) (sizeof(unsigned long) * 8U);
}

static bool parse_key_caps(const char *raw, uint64_t out[KEY_CAPS_U64_WORDS]) {
    memset(out, 0, sizeof(uint64_t) * KEY_CAPS_U64_WORDS);
    const char *tokens[KEY_CAPS_U64_WORDS * 2];
    size_t lens[KEY_CAPS_U64_WORDS * 2];
    size_t count = 0;
    bool saw_wide_word = false;

    const char *p = raw;
    while (*p != '\0') {
        while (*p != '\0' && isspace((unsigned char) *p)) ++p;
        if (*p == '\0') break;
        const char *start = p;
        while (*p != '\0' && !isspace((unsigned char) *p)) {
            if (!isxdigit((unsigned char) *p)) return false;
            ++p;
        }
        size_t len = (size_t) (p - start);
        if (len == 0 || len > 16 || count >= KEY_CAPS_U64_WORDS * 2) return false;
        if (len > 8) saw_wide_word = true;
        tokens[count] = start;
        lens[count] = len;
        ++count;
    }
    if (count == 0) return false;

    unsigned int word_bits = saw_wide_word ? 64U
        : (count > KEY_CAPS_U64_WORDS ? 32U : detect_kernel_word_bits());
    size_t max_hex = word_bits == 64U ? 16U : 8U;
    size_t max_words = word_bits == 64U ? KEY_CAPS_U64_WORDS : (KEY_CAPS_U64_WORDS * 2);
    if (count > max_words) return false;

    for (size_t i = 0; i < count; ++i) {
        size_t rev = count - 1 - i;
        if (lens[rev] > max_hex) return false;
        char tmp[17];
        memcpy(tmp, tokens[rev], lens[rev]);
        tmp[lens[rev]] = '\0';
        errno = 0;
        unsigned long long part = strtoull(tmp, NULL, 16);
        if (errno != 0) return false;
        if (word_bits == 64U) {
            out[i] = (uint64_t) part;
        } else {
            size_t slot = i / 2;
            unsigned int shift = (unsigned int) ((i % 2) * 32U);
            out[slot] |= ((uint64_t) part) << shift;
        }
    }
    return true;
}

static bool has_key_bit(const uint64_t caps[KEY_CAPS_U64_WORDS], uint16_t bit) {
    size_t idx = (size_t) bit / 64U;
    unsigned int shift = (unsigned int) (bit % 64U);
    if (idx >= KEY_CAPS_U64_WORDS) return false;
    return (caps[idx] & (1ULL << shift)) != 0;
}

static void print_abs_entry(int fd, const char *label, unsigned int code, bool comma) {
    struct input_absinfo info;
    memset(&info, 0, sizeof(info));
    if (comma) fputs(",", stdout);
    printf("\"%s\":", label);
    if (ioctl(fd, (int) EVIOCGABS(code), &info) == 0) {
        printf("{\"value\":%" PRId32 ",\"min\":%" PRId32 ",\"max\":%" PRId32
               ",\"fuzz\":%" PRId32 ",\"flat\":%" PRId32 ",\"resolution\":%" PRId32 "}",
               info.value, info.minimum, info.maximum, info.fuzz, info.flat, info.resolution);
    } else {
        fputs("null", stdout);
    }
}

static int find_first_emr_event_index(void) {
    for (int idx = 0; idx <= MAX_EVENT_INDEX; ++idx) {
        char path[128];
        char key_raw[512];
        snprintf(path, sizeof(path), "/sys/class/input/event%d/device/capabilities/key", idx);
        if (!read_sysfs_line(path, key_raw, sizeof(key_raw))) continue;
        uint64_t caps[KEY_CAPS_U64_WORDS];
        if (parse_key_caps(key_raw, caps) && has_key_bit(caps, BTN_TOOL_PEN)) {
            return idx;
        }
    }
    return -1;
}

static int run_inspect(void) {
    printf("{\"mode\":\"inspect\",\"kernel_word_bits\":%u,\"devices\":[",
           detect_kernel_word_bits());
    bool first = true;
    int opened_count = 0;

    for (int idx = 0; idx <= MAX_EVENT_INDEX; ++idx) {
        char sys_dev[128];
        char dev_num[64];
        snprintf(sys_dev, sizeof(sys_dev), "/sys/class/input/event%d/dev", idx);
        if (!read_sysfs_line(sys_dev, dev_num, sizeof(dev_num))) continue;

        char p_name[128], p_key[128], p_abs[128];
        char name_buf[256] = "";
        char key_buf[512] = "";
        char abs_buf[256] = "";
        snprintf(p_name, sizeof(p_name), "/sys/class/input/event%d/device/name", idx);
        snprintf(p_key, sizeof(p_key), "/sys/class/input/event%d/device/capabilities/key", idx);
        snprintf(p_abs, sizeof(p_abs), "/sys/class/input/event%d/device/capabilities/abs", idx);

        (void) read_sysfs_line(p_name, name_buf, sizeof(name_buf));
        bool have_key = read_sysfs_line(p_key, key_buf, sizeof(key_buf));
        (void) read_sysfs_line(p_abs, abs_buf, sizeof(abs_buf));

        uint64_t caps[KEY_CAPS_U64_WORDS];
        bool parsed_key = have_key && parse_key_caps(key_buf, caps);
        bool is_emr = parsed_key && has_key_bit(caps, BTN_TOOL_PEN);

        if (!first) putchar(',');
        first = false;

        char dev_path[64];
        snprintf(dev_path, sizeof(dev_path), "/dev/input/event%d", idx);

        printf("{\"index\":%d,\"path\":", idx);
        print_json_string(dev_path);
        fputs(",\"dev\":", stdout);
        print_json_string(dev_num);
        fputs(",\"name\":", stdout);
        print_json_string(name_buf);
        fputs(",\"capabilities_key\":", stdout);
        print_json_string(key_buf);
        fputs(",\"capabilities_abs\":", stdout);
        print_json_string(abs_buf);
        printf(",\"btn_tool_pen\":%s,\"btn_tool_rubber\":%s,\"btn_touch\":%s,\"btn_stylus\":%s",
               is_emr ? "true" : "false",
               (parsed_key && has_key_bit(caps, BTN_TOOL_RUBBER)) ? "true" : "false",
               (parsed_key && has_key_bit(caps, BTN_TOUCH)) ? "true" : "false",
               (parsed_key && has_key_bit(caps, BTN_STYLUS)) ? "true" : "false");

        /* Open ONLY EMR devices (zero opens on KPW6 or non-EMR nodes). */
        if (is_emr) {
            int fd = open(dev_path, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW);
            if (fd >= 0) {
                ++opened_count;
                char ioctl_name[256];
                memset(ioctl_name, 0, sizeof(ioctl_name));
                if (ioctl(fd, (int) EVIOCGNAME(sizeof(ioctl_name) - 1), ioctl_name) < 0) {
                    ioctl_name[0] = '\0';
                }
                struct input_id id;
                memset(&id, 0, sizeof(id));
                bool have_id = (ioctl(fd, (int) EVIOCGID, &id) == 0);

                fputs(",\"emr_probe\":{\"opened\":true,\"eviocgname\":", stdout);
                print_json_string(ioctl_name);
                if (have_id) {
                    printf(",\"id\":{\"bustype\":%u,\"vendor\":%u,\"product\":%u,\"version\":%u}",
                           (unsigned int) id.bustype, (unsigned int) id.vendor,
                           (unsigned int) id.product, (unsigned int) id.version);
                } else {
                    fputs(",\"id\":null", stdout);
                }
                fputs(",\"axes\":{", stdout);
                print_abs_entry(fd, "ABS_X", ABS_X, false);
                print_abs_entry(fd, "ABS_Y", ABS_Y, true);
                print_abs_entry(fd, "ABS_PRESSURE", ABS_PRESSURE, true);
                print_abs_entry(fd, "ABS_DISTANCE", ABS_DISTANCE, true);
                print_abs_entry(fd, "ABS_TILT_X", ABS_TILT_X, true);
                print_abs_entry(fd, "ABS_TILT_Y", ABS_TILT_Y, true);
                fputs("}}", stdout);
                close(fd);
            } else {
                printf(",\"emr_probe\":{\"opened\":false,\"errno\":%d}", errno);
            }
        }
        putchar('}');
    }
    printf("],\"opened_evdev_count\":%d}\n", opened_count);
    return fflush(stdout) == 0 ? 0 : 1;
}

struct axis_tracker {
    bool seen;
    int32_t min_val;
    int32_t max_val;
    uint64_t count;
};

static void axis_track(struct axis_tracker *t, int32_t v) {
    if (!t->seen) {
        t->seen = true;
        t->min_val = v;
        t->max_val = v;
    } else {
        if (v < t->min_val) t->min_val = v;
        if (v > t->max_val) t->max_val = v;
    }
    t->count++;
}

static void print_axis_tracker(const char *label, const struct axis_tracker *t, bool comma) {
    if (comma) putchar(',');
    printf("\"%s\":", label);
    if (t->seen) {
        printf("{\"min\":%" PRId32 ",\"max\":%" PRId32 ",\"samples\":%" PRIu64 "}",
               t->min_val, t->max_val, t->count);
    } else {
        fputs("null", stdout);
    }
}

static int run_listen_ms(uint64_t duration_ms) {
    if (duration_ms == 0 || duration_ms > 600000ULL) {
        return fail("--listen-ms must be between 1 and 600000.");
    }
    int idx = find_first_emr_event_index();
    if (idx < 0) {
        printf("{\"mode\":\"listen\",\"emr_found\":false,\"opened_evdev_count\":0}\n");
        return fflush(stdout) == 0 ? 0 : 1;
    }

    char dev_path[64];
    snprintf(dev_path, sizeof(dev_path), "/dev/input/event%d", idx);
    int fd = open(dev_path, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0) return fail("Failed to open discovered EMR evdev node.");

    uint64_t start_us = monotonic_us();
    uint64_t end_us = start_us + duration_ms * 1000ULL;
    uint64_t first_pkt_us = 0;
    uint64_t last_pkt_us = 0;
    uint64_t raw_events = 0;
    uint64_t syn_reports = 0;
    uint64_t syn_dropped = 0;
    uint64_t pen_events = 0, rubber_events = 0, touch_events = 0, stylus_btn_events = 0;

    struct axis_tracker ax_x = {0}, ax_y = {0}, ax_p = {0}, ax_d = {0}, ax_tx = {0}, ax_ty = {0};
    struct raw_evdev_event batch[EVDEV_BATCH_CAP];

    for (;;) {
        uint64_t now_us = monotonic_us();
        if (now_us >= end_us) break;
        uint64_t rem_ms = (end_us - now_us + 999ULL) / 1000ULL;
        int timeout_ms = rem_ms > (uint64_t) INT_MAX ? INT_MAX : (int) rem_ms;

        struct pollfd pfd;
        pfd.fd = fd;
        pfd.events = POLLIN;
        pfd.revents = 0;
        int rc = poll(&pfd, 1, timeout_ms);
        if (rc < 0) {
            if (errno == EINTR) continue;
            close(fd);
            return fail("poll(2) failed while listening on EMR device.");
        }
        if (rc == 0) break;
        if ((pfd.revents & POLLIN) == 0) continue;

        ssize_t n = read(fd, batch, sizeof(batch));
        if (n < 0) {
            if (errno == EINTR || errno == EAGAIN) continue;
            close(fd);
            return fail("read(2) failed on EMR device.");
        }
        size_t count = (size_t) n / sizeof(struct raw_evdev_event);
        uint64_t rx_us = monotonic_us();
        for (size_t i = 0; i < count; ++i) {
            raw_events++;
            uint16_t type = batch[i].type;
            uint16_t code = batch[i].code;
            int32_t value = batch[i].value;
            if (type == EV_SYN) {
                if (code == SYN_REPORT) {
                    if (syn_reports == 0) first_pkt_us = rx_us;
                    last_pkt_us = rx_us;
                    syn_reports++;
                } else if (code == SYN_DROPPED) {
                    syn_dropped++;
                }
            } else if (type == EV_ABS) {
                switch (code) {
                    case ABS_X: axis_track(&ax_x, value); break;
                    case ABS_Y: axis_track(&ax_y, value); break;
                    case ABS_PRESSURE: axis_track(&ax_p, value); break;
                    case ABS_DISTANCE: axis_track(&ax_d, value); break;
                    case ABS_TILT_X: axis_track(&ax_tx, value); break;
                    case ABS_TILT_Y: axis_track(&ax_ty, value); break;
                    default: break;
                }
            } else if (type == EV_KEY) {
                switch (code) {
                    case BTN_TOOL_PEN: pen_events++; break;
                    case BTN_TOOL_RUBBER: rubber_events++; break;
                    case BTN_TOUCH: touch_events++; break;
                    case BTN_STYLUS:
                    case BTN_STYLUS2: stylus_btn_events++; break;
                    default: break;
                }
            }
        }
    }
    close(fd);

    double active_hz = 0.0;
    if (syn_reports >= 2 && last_pkt_us > first_pkt_us) {
        active_hz = ((double) (syn_reports - 1) * 1000000.0) / (double) (last_pkt_us - first_pkt_us);
    }

    printf("{\"mode\":\"listen\",\"emr_found\":true,\"path\":");
    print_json_string(dev_path);
    printf(",\"duration_ms\":%" PRIu64 ",\"raw_events\":%" PRIu64
           ",\"syn_reports\":%" PRIu64 ",\"syn_dropped\":%" PRIu64
           ",\"active_packet_rate_hz\":%.2f"
           ",\"keys\":{\"btn_tool_pen\":%" PRIu64 ",\"btn_tool_rubber\":%" PRIu64
           ",\"btn_touch\":%" PRIu64 ",\"btn_stylus\":%" PRIu64 "},\"axes\":{",
           duration_ms, raw_events, syn_reports, syn_dropped, active_hz,
           pen_events, rubber_events, touch_events, stylus_btn_events);
    print_axis_tracker("ABS_X", &ax_x, false);
    print_axis_tracker("ABS_Y", &ax_y, true);
    print_axis_tracker("ABS_PRESSURE", &ax_p, true);
    print_axis_tracker("ABS_DISTANCE", &ax_d, true);
    print_axis_tracker("ABS_TILT_X", &ax_tx, true);
    print_axis_tracker("ABS_TILT_Y", &ax_ty, true);
    fputs("}}\n", stdout);
    return fflush(stdout) == 0 ? 0 : 1;
}

static bool pread_exact(int fd, unsigned char *buf, size_t len, off_t offset) {
    size_t done = 0;
    while (done < len) {
        ssize_t n = pread(fd, buf + done, len - done, offset + (off_t) done);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return false;
        done += (size_t) n;
    }
    return true;
}

static bool pwrite_exact(int fd, const unsigned char *buf, size_t len, off_t offset) {
    size_t done = 0;
    while (done < len) {
        ssize_t n = pwrite(fd, buf + done, len - done, offset + (off_t) done);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return false;
        done += (size_t) n;
    }
    return true;
}

static bool fill_fb_rect_8bpp(
    int fd,
    uint32_t line_length,
    uint32_t left,
    uint32_t top,
    uint32_t width,
    uint32_t height,
    unsigned char val
) {
    unsigned char row[128];
    if (width > sizeof(row)) return false;
    memset(row, val, width);
    for (uint32_t y = 0; y < height; ++y) {
        off_t off = (off_t) ((uint64_t) (top + y) * line_length + left);
        if (!pwrite_exact(fd, row, width, off)) return false;
    }
    return true;
}

static int send_mtk_update(
    int fd,
    uint32_t left,
    uint32_t top,
    uint32_t width,
    uint32_t height,
    uint32_t waveform,
    uint32_t marker
) {
    struct mxcfb_update_data_mtk req;
    memset(&req, 0, sizeof(req));
    req.update_region.left = left;
    req.update_region.top = top;
    req.update_region.width = width;
    req.update_region.height = height;
    req.waveform_mode = waveform;
    req.update_mode = UPDATE_MODE_PARTIAL;
    req.update_marker = marker;
    req.temp = TEMP_USE_AMBIENT;
    req.flags = 0;
    return ioctl(fd, (int) MXCFB_SEND_UPDATE_MTK, &req);
}

static int wait_mtk_marker(int fd, uint32_t marker, uint32_t *collision_out) {
    struct mxcfb_update_marker_data m;
    m.update_marker = marker;
    m.collision_test = 0;
    for (;;) {
        int rc = ioctl(fd, (int) MXCFB_WAIT_FOR_UPDATE_COMPLETE, &m);
        if (rc < 0 && errno == EINTR) continue;
        if (rc == 0 && collision_out != NULL) *collision_out = m.collision_test;
        return rc;
    }
}

static int run_probe_epdc_a2(bool run_bench) {
    int flags = (run_bench ? O_RDWR : O_RDONLY) | O_CLOEXEC;
    int fd = open("/dev/fb0", flags);
    if (fd < 0) return fail("Cannot open /dev/fb0.");

    struct fb_fix_screeninfo fixed;
    struct fb_var_screeninfo variable;
    memset(&fixed, 0, sizeof(fixed));
    memset(&variable, 0, sizeof(variable));
    if (ioctl(fd, (int) FBIOGET_FSCREENINFO, &fixed) != 0 ||
        ioctl(fd, (int) FBIOGET_VSCREENINFO, &variable) != 0) {
        close(fd);
        return fail("Framebuffer GET information failed.");
    }

    printf("{\"mode\":\"probe-epdc-a2\",\"read_only\":%s"
           ",\"fb\":{\"xres\":%" PRIu32 ",\"yres\":%" PRIu32
           ",\"line_length\":%" PRIu32 ",\"bits_per_pixel\":%" PRIu32
           ",\"grayscale\":%" PRIu32 ",\"rotate\":%" PRIu32
           ",\"smem_len\":%" PRIu32 "}"
           ",\"abi\":{\"mxcfb_send_update_mtk\":\"0x%08lx\",\"struct_bytes\":%zu"
           ",\"wait_ioctl\":\"0x%08lx\",\"waveform_a2\":%u}",
           run_bench ? "false" : "true",
           variable.xres, variable.yres, fixed.line_length, variable.bits_per_pixel,
           variable.grayscale, variable.rotate, fixed.smem_len,
           (unsigned long) MXCFB_SEND_UPDATE_MTK, sizeof(struct mxcfb_update_data_mtk),
           (unsigned long) MXCFB_WAIT_FOR_UPDATE_COMPLETE, WAVEFORM_MODE_A2_MODERN);

    if (!run_bench) {
        fputs(",\"bench_executed\":false}\n", stdout);
        close(fd);
        return fflush(stdout) == 0 ? 0 : 1;
    }

    /* Validate bounded 8-bpp framebuffer before touching corner pixels. */
    if (variable.bits_per_pixel != 8 || variable.xres < 128 || variable.yres < 128 ||
        fixed.type != FB_TYPE_PACKED_PIXELS || fixed.line_length < variable.xres ||
        (uint64_t) fixed.line_length * variable.yres > fixed.smem_len) {
        close(fd);
        fputs(",\"bench_executed\":false,\"error\":\"unsupported framebuffer layout for A2 bench\"}\n", stdout);
        return 1;
    }

    const uint32_t save_w = 96;
    const uint32_t save_h = 32;
    unsigned char saved[96 * 32];
    for (uint32_t y = 0; y < save_h; ++y) {
        off_t off = (off_t) ((uint64_t) y * fixed.line_length);
        if (!pread_exact(fd, saved + y * save_w, save_w, off)) {
            close(fd);
            return fail("Failed to snapshot corner pixels before A2 bench.");
        }
    }

    const uint32_t iters = 8;
    uint32_t marker = 1000;
    uint64_t non_ov_submit_us = 0, non_ov_wait_us = 0, non_ov_collisions = 0;
    uint64_t ov_submit_us = 0, ov_wait_us = 0, ov_collisions = 0;
    bool ioctl_ok = true;
    int last_errno = 0;

    /* 1. Non-overlapping 32x32 A2 pair: [0..32, 0..32] and [64..96, 0..32]. */
    for (uint32_t i = 0; i < iters && ioctl_ok; ++i) {
        unsigned char px = (i % 2 == 0) ? 0x00 : 0xff;
        if (!fill_fb_rect_8bpp(fd, fixed.line_length, 0, 0, 32, 32, px) ||
            !fill_fb_rect_8bpp(fd, fixed.line_length, 64, 0, 32, 32, px)) {
            ioctl_ok = false;
            last_errno = errno;
            break;
        }
        uint32_t m1 = ++marker;
        uint32_t m2 = ++marker;
        uint64_t t0 = monotonic_us();
        if (send_mtk_update(fd, 0, 0, 32, 32, WAVEFORM_MODE_A2_MODERN, m1) != 0 ||
            send_mtk_update(fd, 64, 0, 32, 32, WAVEFORM_MODE_A2_MODERN, m2) != 0) {
            ioctl_ok = false;
            last_errno = errno;
            break;
        }
        uint64_t t1 = monotonic_us();
        uint32_t col1 = 0, col2 = 0;
        if (wait_mtk_marker(fd, m1, &col1) != 0 || wait_mtk_marker(fd, m2, &col2) != 0) {
            ioctl_ok = false;
            last_errno = errno;
            break;
        }
        uint64_t t2 = monotonic_us();
        non_ov_submit_us += (t1 - t0);
        non_ov_wait_us += (t2 - t1);
        if (col1 != 0) non_ov_collisions++;
        if (col2 != 0) non_ov_collisions++;
    }

    /* 2. Overlapping 32x32 A2 pair: [0..32, 0..32] back-to-back. */
    for (uint32_t i = 0; i < iters && ioctl_ok; ++i) {
        unsigned char px1 = (i % 2 == 0) ? 0x00 : 0xff;
        unsigned char px2 = (i % 2 == 0) ? 0xff : 0x00;
        uint32_t m1 = ++marker;
        uint32_t m2 = ++marker;
        if (!fill_fb_rect_8bpp(fd, fixed.line_length, 0, 0, 32, 32, px1)) {
            ioctl_ok = false;
            last_errno = errno;
            break;
        }
        uint64_t t0 = monotonic_us();
        if (send_mtk_update(fd, 0, 0, 32, 32, WAVEFORM_MODE_A2_MODERN, m1) != 0) {
            ioctl_ok = false;
            last_errno = errno;
            break;
        }
        if (!fill_fb_rect_8bpp(fd, fixed.line_length, 0, 0, 32, 32, px2) ||
            send_mtk_update(fd, 0, 0, 32, 32, WAVEFORM_MODE_A2_MODERN, m2) != 0) {
            ioctl_ok = false;
            last_errno = errno;
            break;
        }
        uint64_t t1 = monotonic_us();
        uint32_t col1 = 0, col2 = 0;
        if (wait_mtk_marker(fd, m1, &col1) != 0 || wait_mtk_marker(fd, m2, &col2) != 0) {
            ioctl_ok = false;
            last_errno = errno;
            break;
        }
        uint64_t t2 = monotonic_us();
        ov_submit_us += (t1 - t0);
        ov_wait_us += (t2 - t1);
        if (col1 != 0) ov_collisions++;
        if (col2 != 0) ov_collisions++;
    }

    /* Always restore the saved corner pixels verbatim and refresh cleanly with GL16. */
    bool restored = true;
    for (uint32_t y = 0; y < save_h; ++y) {
        off_t off = (off_t) ((uint64_t) y * fixed.line_length);
        if (!pwrite_exact(fd, saved + y * save_w, save_w, off)) {
            restored = false;
        }
    }
    uint32_t restore_marker = ++marker;
    if (send_mtk_update(fd, 0, 0, save_w, save_h, WAVEFORM_MODE_GL16, restore_marker) == 0) {
        (void) wait_mtk_marker(fd, restore_marker, NULL);
    }
    close(fd);

    printf(",\"bench_executed\":true,\"ioctl_ok\":%s,\"last_errno\":%d,\"iterations\":%" PRIu32
           ",\"non_overlapping\":{\"avg_pair_submit_us\":%" PRIu64 ",\"avg_pair_wait_us\":%" PRIu64
           ",\"collisions\":%" PRIu64 "}"
           ",\"overlapping\":{\"avg_pair_submit_us\":%" PRIu64 ",\"avg_pair_wait_us\":%" PRIu64
           ",\"collisions\":%" PRIu64 "}"
           ",\"pixels_restored\":%s}\n",
           ioctl_ok ? "true" : "false", last_errno, iters,
           non_ov_submit_us / iters, non_ov_wait_us / iters, non_ov_collisions,
           ov_submit_us / iters, ov_wait_us / iters, ov_collisions,
           restored ? "true" : "false");
    return (fflush(stdout) == 0 && ioctl_ok && restored) ? 0 : 1;
}

int main(int argc, char **argv) {
    if (argc == 1 || (argc == 2 && strcmp(argv[1], "--inspect") == 0)) {
        return run_inspect();
    }
    if (argc == 3 && strcmp(argv[1], "--listen-ms") == 0) {
        char *end = NULL;
        errno = 0;
        unsigned long long ms = strtoull(argv[2], &end, 10);
        if (errno != 0 || end == argv[2] || *end != '\0') {
            return fail("Invalid integer for --listen-ms.");
        }
        return run_listen_ms((uint64_t) ms);
    }
    if (argc == 2 && strcmp(argv[1], "--probe-epdc-a2") == 0) {
        return run_probe_epdc_a2(false);
    }
    if (argc == 3 && strcmp(argv[1], "--probe-epdc-a2") == 0 &&
        strcmp(argv[2], "--run-a2-bench") == 0) {
        return run_probe_epdc_a2(true);
    }
    return fail("Usage: emr_stylus_probe [--inspect | --listen-ms <ms> | --probe-epdc-a2 [--run-a2-bench]]");
}
