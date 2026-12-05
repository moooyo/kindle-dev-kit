#define _GNU_SOURCE
#include "../kindle_native_query.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <socket> <status|powerd>\n", argv[0]);
        return 64;
    }
    const char *sock = argv[1];
    const char *mode = argv[2];
    uint64_t deadline = kindle_dbus_monotonic_ms() + 5000ULL;

    struct kindle_dbus_client client;
    if (!kindle_dbus_connect(&client, sock, deadline)) {
        fprintf(stderr, "connect failed\n");
        return 1;
    }

    int exit_code = 0;
    if (strcmp(mode, "status") == 0) {
        struct kindle_nq_device_status st;
        if (!kindle_nq_query_status(&client, deadline, &st)) {
            fprintf(stderr, "query_status failed\n");
            exit_code = 2;
        } else {
            printf("state=%s wifi=%d batt=%u charging=%d fl=%u warmth=%d:%u epdc=%s\n",
                   st.has_power_state ? st.power_state : "-",
                   st.has_wifi ? (st.wifi_connected ? 1 : 0) : -1,
                   (unsigned)st.battery_pct,
                   st.has_charging ? (st.charging ? 1 : 0) : -1,
                   (unsigned)st.brightness,
                   st.has_warmth ? 1 : 0,
                   (unsigned)st.warmth,
                   st.has_epdc_mode ? st.epdc_mode : "-");
        }
    } else if (strcmp(mode, "powerd") == 0) {
        if (!kindle_nq_subscribe_powerd(&client, deadline)) {
            fprintf(stderr, "subscribe_powerd failed\n");
            exit_code = 3;
        } else {
            for (int i = 0; i < 2; ++i) {
                enum kindle_nq_powerd_event ev = KINDLE_NQ_POWERD_NONE;
                struct kindle_dbus_signal raw;
                int rc = kindle_nq_poll_powerd(&client, 3000, &ev, &raw);
                if (rc != 1) {
                    fprintf(stderr, "poll_powerd rc=%d\n", rc);
                    exit_code = 4;
                    break;
                }
                printf("event=%d member=%s\n", (int)ev, raw.member);
            }
        }
    } else {
        exit_code = 64;
    }

    kindle_dbus_close(&client);
    return exit_code;
}
