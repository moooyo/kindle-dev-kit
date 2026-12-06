/* Shared static C11 in-process Kindle startup snapshot over `c/dbus_lipc`.
 *
 * Collects window-manager `/proc` state, `com.lab126.blanket/load` cover-sleep
 * eligibility, `com.lab126.winmgr/epdcMode`, and double-checked portrait
 * orientation calibration (trusted evdev sensor + `/dev/fb0` rotation +
 * `com.lab126.winmgr/accelerometer` + active `com.lab126.powerd/state`) in-process
 * over an already-authenticated D-Bus connection with zero subprocess spawns.
 */
#ifndef KINDLE_STARTUP_SNAPSHOT_H
#define KINDLE_STARTUP_SNAPSHOT_H

#include "../dbus_lipc/kindle_dbus.h"

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <sys/types.h>

#ifdef __cplusplus
extern "C" {
#endif

#define KINDLE_SS_MAX_WM_PIDS 32U

struct kindle_startup_snapshot_opts {
    /* Device profile name (e.g. "scribe", "pw6", "pw5", "scribe2025"). */
    const char *profile;
    /* Window manager comm name in `/proc/<pid>/stat` (NULL defaults to "awesome"). */
    const char *wm_comm;
    /* Query `com.lab126.blanket/load` for non-ad cover-sleep support. */
    bool with_cover_sleep;
    /* Query `com.lab126.winmgr/epdcMode` and calibrate portrait when WM is running. */
    bool with_native_theme;
    /* Optional path overrides for offline tests (NULL uses system defaults). */
    const char *proc_root;
    const char *dev_input_root;
    const char *sysfs_input_root;
    const char *fb_path;
    /* Allow regular mock evdev files (`<ev_hex> <abs_hex> <name>`) in host tests. */
    bool allow_mock_evdev;
    /* Set to 0..3 in host tests to bypass FBIOGET_VSCREENINFO; -1 probes hardware. */
    int fb_rotate_override;
    /* Skip `/proc` WM scan and assume WM is running for theme/portrait queries. */
    bool skip_wm_scan;
    /* Enforce strict stock blanket module allowlist (`screensaver` + optional
     * `langpicker`, `blankwindow`, `usb`) instead of only rejecting `ad_screensaver`. */
    bool strict_blanket_modules;
    /* Re-query `com.lab126.winmgr/epdcMode` in the post-framebuffer verification
     * batch and reject portrait / clear `epdc` if it changed mid-snapshot. */
    bool verify_epdc_stable;
    /* Override portrait sensor presence for test harnesses:
     * 0 = probe hardware/mock evdev (default), 1 = force FIXED, 2 = force sensor. */
    int sensor_override;
};

struct kindle_startup_snapshot_result {
    char wm_state[16]; /* "running" | "stopped" | "none" */
    pid_t wm_pids[KINDLE_SS_MAX_WM_PIDS];
    size_t wm_count;
    int cover_sleep; /* -1 skipped, 0 unsupported/ads, 1 supported */
    int power_active; /* -1 not queried/error, 0 inactive, 1 active */
    bool has_sensor; /* true if portrait calibration verified an accelerometer */
    uint32_t fb_rotate; /* captured framebuffer rotation 0..3 when portrait calibrated */
    char epdc[16]; /* "Y8" | "Y8INV" | "" */
    char portrait[16]; /* "U:0".."D:3" | "FIXED:0".."FIXED:3" | "" */
};

/* Run the read-only Kindle startup snapshot in-process over `dbus`.
 * Returns true if the core scan and D-Bus transport succeeded (optional epdc
 * and portrait fields remain empty when unavailable rather than failing). */
bool kindle_startup_snapshot_run(struct kindle_dbus_client *dbus,
                                 const struct kindle_startup_snapshot_opts *opts,
                                 uint64_t deadline_ms,
                                 struct kindle_startup_snapshot_result *out);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_STARTUP_SNAPSHOT_H */
