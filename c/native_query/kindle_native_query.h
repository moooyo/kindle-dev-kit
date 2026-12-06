/* Shared static C11 Kindle native query & powerd observer helper built on
 * `c/dbus_lipc/kindle_dbus.h`.
 *
 * Provides:
 * - Single-roundtrip pipelined Kindle device status queries (powerd state,
 *   Wi-Fi cmState, battery level, charging state, frontlight brightness/warmth,
 *   and optional winmgr epdcMode) with zero glibc `liblipc.so` dependency.
 * - Typed `com.lab126.powerd` D-Bus signal subscription & polling.
 * - Header-independent 160-byte `/dev/fb0` `FBIOGET_VSCREENINFO` ABI probe.
 */
#ifndef KINDLE_NATIVE_QUERY_H
#define KINDLE_NATIVE_QUERY_H

#include "../dbus_lipc/kindle_dbus.h"

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum kindle_nq_powerd_event {
    KINDLE_NQ_POWERD_NONE = 0,
    KINDLE_NQ_POWERD_GOING_TO_SCREENSAVER,
    KINDLE_NQ_POWERD_OUT_OF_SCREENSAVER,
    KINDLE_NQ_POWERD_READY_TO_SUSPEND,
    KINDLE_NQ_POWERD_SUSPENDING,
    KINDLE_NQ_POWERD_WAKEUP_FROM_SUSPEND,
    KINDLE_NQ_POWERD_RESUMED,
    KINDLE_NQ_POWERD_T1_TIMER_RESET,
    KINDLE_NQ_POWERD_USER_SHUTDOWN,
    KINDLE_NQ_POWERD_OTHER,
};

struct kindle_nq_device_status {
    bool has_power_state;
    char power_state[64];
    bool has_wifi;
    bool wifi_connected;
    bool has_battery;
    uint8_t battery_pct;
    bool has_charging;
    bool charging;
    bool has_brightness;
    uint8_t brightness;
    bool has_warmth;
    uint8_t warmth;
    bool has_epdc_mode;
    char epdc_mode[32];
};

struct kindle_nq_fb_info {
    uint32_t xres;
    uint32_t yres;
    uint32_t bits_per_pixel;
    uint32_t grayscale;
    uint32_t rotate;
};

struct kindle_nq_fb_full_info {
    uint32_t xres;
    uint32_t yres;
    uint32_t xres_virtual;
    uint32_t yres_virtual;
    uint32_t xoffset;
    uint32_t yoffset;
    uint32_t bits_per_pixel;
    uint32_t grayscale;
    uint32_t rotate;
    uint32_t line_length;
    uint32_t smem_len;
};

/* Query canonical Kindle device properties in one pipelined D-Bus batch.
 * Optional properties that fail on older devices leave their `has_*` false.
 * Returns true if the batch transport succeeded (even if optional fields
 * were unavailable). */
bool kindle_nq_query_status(struct kindle_dbus_client *client,
                            uint64_t deadline_ms,
                            struct kindle_nq_device_status *out);

/* Subscribe to `com.lab126.powerd` signals on an already connected client. */
bool kindle_nq_subscribe_powerd(struct kindle_dbus_client *client,
                                uint64_t deadline_ms);

/* Classify a D-Bus signal member name from `com.lab126.powerd`. */
enum kindle_nq_powerd_event kindle_nq_classify_powerd_member(const char *member);

/* Poll for the next `com.lab126.powerd` signal.
 * Returns:  1 if a signal was received (`*out_event` set; optional `raw_out`),
 *           0 on timeout,
 *          -1 on transport error / EOF. */
int kindle_nq_poll_powerd(struct kindle_dbus_client *client,
                          int timeout_ms,
                          enum kindle_nq_powerd_event *out_event,
                          struct kindle_dbus_signal *raw_out);

/* Read-only `/dev/fb0` (or custom `fb_path` when non-NULL) geometry/rotation
 * probe using the stable 160-byte Linux `fb_var_screeninfo` ABI. */
bool kindle_nq_probe_framebuffer(const char *fb_path,
                                 struct kindle_nq_fb_info *out);

/* Full read-only `/dev/fb0` probe combining `FBIOGET_VSCREENINFO` +
 * `FBIOGET_FSCREENINFO`, overflow-safe packed-pixel validation, and optional
 * double-read stability recheck (`stable_recheck`). */
bool kindle_nq_probe_framebuffer_full(const char *fb_path,
                                      bool stable_recheck,
                                      struct kindle_nq_fb_full_info *out);

/* Validate that `info` describes a non-empty, zero-offset, overflow-safe
 * packed framebuffer whose `line_length * yres` fits inside `smem_len`. */
bool kindle_nq_validate_fb_full(const struct kindle_nq_fb_full_info *info);

/* Read `info->yres` visible scanlines of `row_bytes` (`xres * (bpp / 8)`) from
 * an open framebuffer descriptor via `pread(2)` into tightly packed `dst`. */
bool kindle_nq_pread_framebuffer_rows(int fd,
                                      const struct kindle_nq_fb_full_info *info,
                                      uint8_t *dst, size_t dst_len);

/* Map `com.lab126.winmgr accelerometer` replies (`U`/`L` -> 'U', `D`/`R` -> 'D',
 * anything else -> '\0'). */
char kindle_nq_map_portrait_direction(const char *raw);

/* Parse `com.lab126.winmgr epdcMode`: returns 0 for `Y8`, 1 for `Y8INV`, -1 otherwise. */
int kindle_nq_parse_epdc_mode(const char *raw);

/* Return true iff `com.lab126.blanket load` advertises stock screensaver
 * modules (`screensaver` or `adscreensaver`). */
bool kindle_nq_parse_blanket_cover_sleep(const char *raw);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_NATIVE_QUERY_H */
