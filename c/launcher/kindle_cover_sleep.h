/* Shared static C11 Kindle cover-sleep eligibility and wake-power checks.
 *
 * Unifies passcode-marker inspection, birth+state verification of paused WM
 * processes, and in-process D-Bus `com.lab126.powerd/state == "active"` cover
 * wake checks across Aidoku, BiliComics, and WeRead.
 */
#ifndef KINDLE_COVER_SLEEP_H
#define KINDLE_COVER_SLEEP_H

#include "kindle_display_ctl.h"

#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

#define KINDLE_DEFAULT_PASSCODE_MARKER "/var/local/system/userpasswdenabled"

/* Return true when `wm_list->count > 0` and every paused WM PID still matches
 * its recorded kernel birth time and remains stopped (`'T'`/`'t'`). */
bool kindle_cover_sleep_wm_still_paused(const struct kindle_wm_list *wm_list);

/* Return true when cover sleep may safely retain display ownership:
 * - `cover_sleep_supported && ctl->display_owned && ctl->statusbar_quiesced`
 * - passcode marker (`passcode_path`, NULL = KINDLE_DEFAULT_PASSCODE_MARKER) is absent
 * - `kindle_cover_sleep_wm_still_paused(&ctl->wm_list)` is true. */
bool kindle_cover_sleep_can_own_display(bool cover_sleep_supported,
                                        const struct kindle_display_ctl *ctl,
                                        const char *passcode_path);

/* Check whether `com.lab126.powerd/state == "active"` in-process over D-Bus
 * (`dbus_socket` NULL = KINDLE_DBUS_DEFAULT_SOCKET). If D-Bus connect/query
 * fails and `allow_lipc_fallback` is true, falls back to bounded `lipc-get-prop`. */
bool kindle_cover_wake_power_is_active(const char *dbus_socket,
                                       unsigned timeout_ms,
                                       bool allow_lipc_fallback);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_COVER_SLEEP_H */
