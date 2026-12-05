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

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_NATIVE_QUERY_H */
