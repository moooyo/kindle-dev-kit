#define _GNU_SOURCE
#include "kindle_cover_sleep.h"
#include "../dbus_lipc/kindle_dbus.h"

#include <string.h>
#include <sys/stat.h>

bool kindle_cover_sleep_wm_still_paused(const struct kindle_wm_list *wm_list) {
    if (!wm_list || wm_list->count == 0) return false;
    for (size_t i = 0; i < wm_list->count; ++i) {
        if (wm_list->entries[i].pid <= 1 || wm_list->entries[i].birth == 0) {
            return false;
        }
        struct kindle_proc_info info;
        if (!kindle_read_proc_info(wm_list->entries[i].pid, &info)) return false;
        if (info.birth != wm_list->entries[i].birth) return false;
        if (info.state != 'T' && info.state != 't') return false;
    }
    return true;
}

bool kindle_cover_sleep_can_own_display(bool cover_sleep_supported,
                                        const struct kindle_display_ctl *ctl,
                                        const char *passcode_path) {
    if (!cover_sleep_supported || !ctl || !ctl->display_owned || !ctl->statusbar_quiesced) {
        return false;
    }
    const char *marker = (passcode_path && *passcode_path)
                             ? passcode_path
                             : KINDLE_DEFAULT_PASSCODE_MARKER;
    struct stat sb;
    if (lstat(marker, &sb) == 0) return false;
    return kindle_cover_sleep_wm_still_paused(&ctl->wm_list);
}

bool kindle_cover_wake_power_is_active(const char *dbus_socket,
                                       unsigned timeout_ms,
                                       bool allow_lipc_fallback) {
    unsigned budget = timeout_ms > 0 ? timeout_ms : 1500U;
    const char *sock = (dbus_socket && *dbus_socket) ? dbus_socket : KINDLE_DBUS_DEFAULT_SOCKET;
    uint64_t deadline = kindle_dbus_monotonic_ms() + (uint64_t)budget;

    struct kindle_dbus_client dbus;
    memset(&dbus, 0, sizeof(dbus));
    dbus.fd = -1;
    if (kindle_dbus_connect(&dbus, sock, deadline)) {
        char state[64];
        size_t len = 0;
        bool ok = kindle_dbus_lipc_get_string(&dbus, "com.lab126.powerd", "state",
                                              true, deadline, state, sizeof(state), &len);
        kindle_dbus_close(&dbus);
        if (ok) {
            return strcmp(state, "active") == 0;
        }
    }

    if (!allow_lipc_fallback) return false;

    char lipc_bin[PATH_MAX];
    if (!kindle_find_in_path("lipc-get-prop", lipc_bin)) return false;
    char *argv[] = { lipc_bin, (char *)"-s", (char *)"com.lab126.powerd", (char *)"state", NULL };
    char out[128] = { 0 };
    int rc = -1;
    if (!kindle_run_cmd_capture(lipc_bin, argv, out, sizeof(out), budget, &rc) || rc != 0) {
        return false;
    }
    char *nl = strchr(out, '\n');
    if (nl) *nl = '\0';
    size_t n = strlen(out);
    while (n > 0 && (out[n - 1] == '\r' || out[n - 1] == ' ' || out[n - 1] == '\t')) {
        out[--n] = '\0';
    }
    return strcmp(out, "active") == 0;
}
