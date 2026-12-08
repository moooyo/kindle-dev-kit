#define _GNU_SOURCE
#include "../kindle_dbus.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <socket_path> <mode: batch|signals|int_rw|addr_parse>\n", argv[0]);
        return 2;
    }
    const char *sock = argv[1];
    const char *mode = argv[2];

    if (strcmp(mode, "addr_parse") == 0) {
        char out[256];
        const char *addr = argc >= 4 ? argv[3] : NULL;
        if (addr) {
            if (!kindle_dbus_parse_unix_address(addr, out, sizeof(out))) {
                printf("ERR\n");
                return 0;
            }
            printf("OK:%s\n", out);
            return 0;
        }
        if (!kindle_dbus_resolve_socket_path(out, sizeof(out))) {
            printf("ERR\n");
            return 0;
        }
        printf("OK:%s\n", out);
        return 0;
    }

    uint64_t deadline = kindle_dbus_monotonic_ms() + 3000ULL;

    struct kindle_dbus_client client;
    if (!kindle_dbus_connect(&client, sock, deadline)) {
        fprintf(stderr, "connect failed\n");
        return 1;
    }

    if (strcmp(mode, "batch") == 0) {
        struct kindle_lipc_query qs[3];
        memset(qs, 0, sizeof(qs));
        qs[0].service = "com.lab126.winmgr";
        qs[0].property = "orientation";
        qs[0].trim = true;
        qs[1].service = "com.lab126.powerd";
        qs[1].property = "state";
        qs[1].trim = true;
        qs[2].service = "com.lab126.blanket";
        qs[2].property = "missingOpt";
        qs[2].optional = true;

        if (!kindle_dbus_lipc_query_batch(&client, qs, 3, deadline)) {
            fprintf(stderr, "batch failed\n");
            kindle_dbus_close(&client);
            return 1;
        }
        printf("q0=%s\nq1=%s\nq2_ok=%d\n", qs[0].value, qs[1].value, qs[2].ok ? 1 : 0);

        /* Also verify any interleaved signal emitted mid-batch was preserved. */
        struct kindle_dbus_signal sig;
        int rc = kindle_dbus_poll_signal(&client, 100, &sig);
        if (rc == 1) {
            printf("sig=%s.%s:%s\n", sig.interface, sig.member,
                   sig.has_string_arg ? sig.string_arg : "");
        }
    } else if (strcmp(mode, "signals") == 0) {
        const char *rules[2] = {
            "type='signal',interface='com.lab126.powerd',member='goingToScreenSaver'",
            "type='signal',interface='com.lab126.powerd',member='outOfScreenSaver'",
        };
        if (!kindle_dbus_add_match_batch(&client, rules, 2, deadline)) {
            fprintf(stderr, "add_match failed\n");
            kindle_dbus_close(&client);
            return 1;
        }
        for (int i = 0; i < 2; ++i) {
            struct kindle_dbus_signal sig;
            int rc = kindle_dbus_poll_signal(&client, 1000, &sig);
            if (rc != 1) {
                fprintf(stderr, "poll_signal %d failed rc=%d\n", i, rc);
                kindle_dbus_close(&client);
                return 1;
            }
            printf("sig%d=%s.%s:%s\n", i, sig.interface, sig.member,
                   sig.has_string_arg ? sig.string_arg : "");
        }
    } else if (strcmp(mode, "int_rw") == 0) {
        int32_t batt = -1;
        int32_t fail_val = -1;
        bool ok_get = kindle_dbus_lipc_get_int(&client, "com.lab126.powerd", "battLevel", deadline, &batt);
        bool ok_get_fail = kindle_dbus_lipc_get_int(&client, "com.lab126.powerd", "badInt", deadline, &fail_val);
        bool ok_set = kindle_dbus_lipc_set_int(&client, "com.lab126.powerd", "flIntensity", 14, deadline);
        bool ok_set_fail = kindle_dbus_lipc_set_int(&client, "com.lab126.powerd", "currentAmberLevel", 9, deadline);
        printf("get_ok=%d batt=%d\nget_fail=%d\nset_ok=%d\nset_fail=%d\n",
               ok_get ? 1 : 0, (int)batt, ok_get_fail ? 1 : 0, ok_set ? 1 : 0, ok_set_fail ? 1 : 0);
    } else {
        fprintf(stderr, "unknown mode: %s\n", mode);
        kindle_dbus_close(&client);
        return 2;
    }

    kindle_dbus_close(&client);
    return 0;
}
