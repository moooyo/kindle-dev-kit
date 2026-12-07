/* Test CLI driver for c/dbus_lipc/kindle_power_observer.c */
#define _GNU_SOURCE
#include "../kindle_power_observer.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <socket_path> <coalesced|shared_query|add_match_err>\n", argv[0]);
        return 2;
    }
    const char *sock = argv[1];
    const char *mode = argv[2];
    uint64_t deadline = kindle_dbus_monotonic_ms() + 3000ULL;

    struct kindle_power_observer obs;
    kindle_power_observer_init(&obs);

    if (strcmp(mode, "coalesced") == 0) {
        if (!kindle_power_observer_connect(&obs, sock, KINDLE_POWER_MASK_ALL, deadline)) {
            fprintf(stderr, "connect failed\n");
            return 1;
        }
        printf("fd_ok=%d\n", kindle_power_observer_fd(&obs) >= 0 ? 1 : 0);
        printf("queued_interrupt=%d\n",
               kindle_power_observer_has_queued_mask(
                   &obs, KINDLE_POWER_MASK_GOING_TO_SCREEN_SAVER | KINDLE_POWER_MASK_USB_CONFIGURED)
                   ? 1
                   : 0);

        /* First event may already be queued; subsequent coalesced events wait up to 1s. */
        for (int i = 0; i < 6; ++i) {
            enum kindle_power_event ev = KINDLE_POWER_EVENT_NONE;
            int r = kindle_power_observer_poll(&obs, i == 0 ? 0 : 1000, &ev);
            if (r == 1) {
                printf("ev=%s\n", kindle_power_event_name(ev));
            } else if (r == 0) {
                printf("timeout\n");
                break;
            } else {
                printf("eof\n");
                break;
            }
        }
        kindle_power_observer_close(&obs);
        return 0;
    }

    if (strcmp(mode, "shared_query") == 0) {
        if (!kindle_power_observer_connect(&obs, sock, KINDLE_POWER_MASK_DEFAULT, deadline)) {
            fprintf(stderr, "connect failed\n");
            return 1;
        }
        char state[64] = {0};
        size_t slen = 0;
        if (!kindle_dbus_lipc_get_string(kindle_power_observer_dbus(&obs),
                                         "com.lab126.powerd", "state", true,
                                         deadline, state, sizeof(state), &slen)) {
            fprintf(stderr, "lipc query failed\n");
            kindle_power_observer_close(&obs);
            return 1;
        }
        printf("state=%s\n", state);
        printf("has_queued=%d\n", kindle_power_observer_has_queued(&obs) ? 1 : 0);
        printf("has_sleep_interrupt=%d\n",
               kindle_power_observer_has_queued_mask(&obs, KINDLE_POWER_MASK_GOING_TO_SCREEN_SAVER)
                   ? 1
                   : 0);

        /* Non-blocking drain (timeout_ms == 0) must skip interleaved non-signal frames
         * and unrelated signals and deliver every coalesced subscribed power event. */
        for (;;) {
            enum kindle_power_event ev = KINDLE_POWER_EVENT_NONE;
            int r = kindle_power_observer_poll(&obs, 0, &ev);
            if (r == 1) {
                printf("drained=%s\n", kindle_power_event_name(ev));
            } else {
                printf("end=%d\n", r);
                break;
            }
        }
        kindle_power_observer_close(&obs);
        return 0;
    }

    if (strcmp(mode, "add_match_err") == 0) {
        bool ok = kindle_power_observer_connect(&obs, sock, KINDLE_POWER_MASK_DEFAULT, deadline);
        printf("connected=%d fd=%d\n", ok ? 1 : 0, kindle_power_observer_fd(&obs));
        kindle_power_observer_close(&obs);
        return ok ? 1 : 0;
    }

    return 2;
}
