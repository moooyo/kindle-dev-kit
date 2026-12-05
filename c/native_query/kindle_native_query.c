#define _GNU_SOURCE
#include "kindle_native_query.h"

#include <ctype.h>
#include <fcntl.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>

#define KINDLE_FBIOGET_VSCREENINFO 0x4600UL

struct kindle_fb_bitfield_abi {
    uint32_t offset;
    uint32_t length;
    uint32_t msb_right;
};

struct kindle_fb_var_screeninfo_abi {
    uint32_t xres;
    uint32_t yres;
    uint32_t xres_virtual;
    uint32_t yres_virtual;
    uint32_t xoffset;
    uint32_t yoffset;
    uint32_t bits_per_pixel;
    uint32_t grayscale;
    struct kindle_fb_bitfield_abi red;
    struct kindle_fb_bitfield_abi green;
    struct kindle_fb_bitfield_abi blue;
    struct kindle_fb_bitfield_abi transp;
    uint32_t nonstd;
    uint32_t activate;
    uint32_t height;
    uint32_t width;
    uint32_t accel_flags;
    uint32_t pixclock;
    uint32_t left_margin;
    uint32_t right_margin;
    uint32_t upper_margin;
    uint32_t lower_margin;
    uint32_t hsync_len;
    uint32_t vsync_len;
    uint32_t sync;
    uint32_t vmode;
    uint32_t rotate;
    uint32_t colorspace;
    uint32_t reserved[4];
};

_Static_assert(sizeof(struct kindle_fb_var_screeninfo_abi) == 160,
               "fb_var_screeninfo ABI size must be 160 bytes");
_Static_assert(offsetof(struct kindle_fb_var_screeninfo_abi, rotate) == 136,
               "fb_var_screeninfo rotate offset must be 136 bytes");

static bool parse_u8_clamped(const char *s, uint8_t max_val, uint8_t *out) {
    if (!s || !*s || !out) return false;
    while (*s == ' ' || *s == '\t') ++s;
    if (!isdigit((unsigned char)*s)) return false;
    unsigned long v = 0;
    while (isdigit((unsigned char)*s)) {
        v = v * 10UL + (unsigned long)(*s - '0');
        if (v > 1000UL) v = 1000UL;
        ++s;
    }
    while (*s == ' ' || *s == '\t' || *s == '\r' || *s == '\n') ++s;
    if (*s != '\0') return false;
    *out = (v > max_val) ? max_val : (uint8_t)v;
    return true;
}

static bool ascii_ieq(const char *a, const char *b) {
    if (!a || !b) return false;
    while (*a && *b) {
        if (tolower((unsigned char)*a) != tolower((unsigned char)*b)) return false;
        ++a;
        ++b;
    }
    return *a == '\0' && *b == '\0';
}

static void copy_trimmed(char *dst, size_t cap, const char *src) {
    if (!dst || cap == 0) return;
    if (!src) {
        dst[0] = '\0';
        return;
    }
    size_t len = strnlen(src, cap - 1);
    memcpy(dst, src, len);
    dst[len] = '\0';
}

bool kindle_nq_query_status(struct kindle_dbus_client *client,
                            uint64_t deadline_ms,
                            struct kindle_nq_device_status *out) {
    if (!client || !out) return false;
    memset(out, 0, sizeof(*out));

    struct kindle_lipc_query items[7];
    memset(items, 0, sizeof(items));

    items[0].service = "com.lab126.powerd";
    items[0].property = "state";
    items[0].trim = true;
    items[0].optional = true;

    items[1].service = "com.lab126.wifid";
    items[1].property = "cmState";
    items[1].trim = true;
    items[1].optional = true;

    items[2].service = "com.lab126.powerd";
    items[2].property = "battLevel";
    items[2].trim = true;
    items[2].optional = true;

    items[3].service = "com.lab126.powerd";
    items[3].property = "isCharging";
    items[3].trim = true;
    items[3].optional = true;

    items[4].service = "com.lab126.powerd";
    items[4].property = "flIntensity";
    items[4].trim = true;
    items[4].optional = true;

    items[5].service = "com.lab126.powerd";
    items[5].property = "currentAmberLevel";
    items[5].trim = true;
    items[5].optional = true;

    items[6].service = "com.lab126.winmgr";
    items[6].property = "epdcMode";
    items[6].trim = true;
    items[6].optional = true;

    if (!kindle_dbus_lipc_query_batch(client, items, 7, deadline_ms)) {
        return false;
    }

    if (items[0].ok && items[0].value[0] != '\0') {
        out->has_power_state = true;
        copy_trimmed(out->power_state, sizeof(out->power_state), items[0].value);
    }
    if (items[1].ok) {
        out->has_wifi = true;
        out->wifi_connected = ascii_ieq(items[1].value, "connected");
    }
    if (items[2].ok && parse_u8_clamped(items[2].value, 100, &out->battery_pct)) {
        out->has_battery = true;
    }
    if (items[3].ok) {
        uint8_t ch = 0;
        if (parse_u8_clamped(items[3].value, 1, &ch)) {
            out->has_charging = true;
            out->charging = (ch != 0);
        }
    }
    if (items[4].ok && parse_u8_clamped(items[4].value, 24, &out->brightness)) {
        out->has_brightness = true;
    }
    if (items[5].ok && parse_u8_clamped(items[5].value, 24, &out->warmth)) {
        out->has_warmth = true;
    }
    if (items[6].ok && items[6].value[0] != '\0') {
        out->has_epdc_mode = true;
        copy_trimmed(out->epdc_mode, sizeof(out->epdc_mode), items[6].value);
    }
    return true;
}

bool kindle_nq_subscribe_powerd(struct kindle_dbus_client *client,
                                uint64_t deadline_ms) {
    static const char *const k_rules[] = {
        "type='signal',interface='com.lab126.powerd'",
    };
    return kindle_dbus_add_match_batch(client, k_rules, 1, deadline_ms);
}

enum kindle_nq_powerd_event kindle_nq_classify_powerd_member(const char *member) {
    if (!member || !*member) return KINDLE_NQ_POWERD_NONE;
    if (strcmp(member, "goingToScreenSaver") == 0) return KINDLE_NQ_POWERD_GOING_TO_SCREENSAVER;
    if (strcmp(member, "outOfScreenSaver") == 0) return KINDLE_NQ_POWERD_OUT_OF_SCREENSAVER;
    if (strcmp(member, "readyToSuspend") == 0) return KINDLE_NQ_POWERD_READY_TO_SUSPEND;
    if (strcmp(member, "suspending") == 0) return KINDLE_NQ_POWERD_SUSPENDING;
    if (strcmp(member, "wakeupFromSuspend") == 0) return KINDLE_NQ_POWERD_WAKEUP_FROM_SUSPEND;
    if (strcmp(member, "resuming") == 0 || strcmp(member, "resumed") == 0) {
        return KINDLE_NQ_POWERD_RESUMED;
    }
    if (strcmp(member, "t1TimerReset") == 0) return KINDLE_NQ_POWERD_T1_TIMER_RESET;
    if (strcmp(member, "userShutdown") == 0) return KINDLE_NQ_POWERD_USER_SHUTDOWN;
    return KINDLE_NQ_POWERD_OTHER;
}

int kindle_nq_poll_powerd(struct kindle_dbus_client *client,
                          int timeout_ms,
                          enum kindle_nq_powerd_event *out_event,
                          struct kindle_dbus_signal *raw_out) {
    if (!client || !out_event) return -1;
    struct kindle_dbus_signal sig;
    int rc = kindle_dbus_poll_signal(client, timeout_ms, &sig);
    if (rc <= 0) {
        *out_event = KINDLE_NQ_POWERD_NONE;
        return rc;
    }
    if (raw_out) {
        *raw_out = sig;
    }
    if (strcmp(sig.interface, "com.lab126.powerd") == 0) {
        *out_event = kindle_nq_classify_powerd_member(sig.member);
    } else {
        *out_event = KINDLE_NQ_POWERD_OTHER;
    }
    return 1;
}

bool kindle_nq_probe_framebuffer(const char *fb_path,
                                 struct kindle_nq_fb_info *out) {
    if (!out) return false;
    const char *path = (fb_path && *fb_path) ? fb_path : "/dev/fb0";
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return false;
    struct kindle_fb_var_screeninfo_abi vinfo;
    memset(&vinfo, 0, sizeof(vinfo));
    int rc = ioctl(fd, KINDLE_FBIOGET_VSCREENINFO, &vinfo);
    close(fd);
    if (rc != 0) return false;
    out->xres = vinfo.xres;
    out->yres = vinfo.yres;
    out->bits_per_pixel = vinfo.bits_per_pixel;
    out->grayscale = vinfo.grayscale;
    out->rotate = vinfo.rotate;
    return true;
}
