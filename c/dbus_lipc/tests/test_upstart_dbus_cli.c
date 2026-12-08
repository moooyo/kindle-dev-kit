#define _GNU_SOURCE
#include "../kindle_upstart_dbus.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <socket_path> <mode: lifecycle|named_inst|unknown|timeout>\n",
                argv[0]);
        return 2;
    }
    const char *sock = argv[1];
    const char *mode = argv[2];
    uint64_t timeout_ms = (strcmp(mode, "timeout") == 0) ? 250ULL : 3000ULL;
    uint64_t deadline = kindle_dbus_monotonic_ms() + timeout_ms;

    struct kindle_dbus_client client;
    if (!kindle_upstart_connect(&client, sock, deadline)) {
        fprintf(stderr, "upstart connect failed\n");
        return 1;
    }

    if (strcmp(mode, "lifecycle") == 0) {
        char state[64];
        if (!kindle_upstart_job_status(&client, "statusbar", state, sizeof(state), deadline)) {
            fprintf(stderr, "initial status failed\n");
            kindle_dbus_close(&client);
            return 1;
        }
        printf("status0=%s\n", state);

        if (!kindle_upstart_stop_job(&client, "statusbar", true, deadline)) {
            fprintf(stderr, "stop failed\n");
            kindle_dbus_close(&client);
            return 1;
        }
        printf("stop=ok\n");

        if (!kindle_upstart_job_status(&client, "statusbar", state, sizeof(state), deadline)) {
            fprintf(stderr, "stopped status failed\n");
            kindle_dbus_close(&client);
            return 1;
        }
        printf("status1=%s\n", state);

        if (!kindle_upstart_start_job(&client, "statusbar", true, deadline)) {
            fprintf(stderr, "start failed\n");
            kindle_dbus_close(&client);
            return 1;
        }
        printf("start=ok\n");

        if (!kindle_upstart_job_status(&client, "statusbar", state, sizeof(state), deadline)) {
            fprintf(stderr, "restarted status failed\n");
            kindle_dbus_close(&client);
            return 1;
        }
        printf("status2=%s\n", state);
    } else if (strcmp(mode, "named_inst") == 0) {
        char job_path[256];
        char inst_path[256];
        if (!kindle_upstart_get_job_path(&client, "tty", job_path, sizeof(job_path), deadline)) {
            fprintf(stderr, "get_job_path failed\n");
            kindle_dbus_close(&client);
            return 1;
        }
        if (!kindle_upstart_get_instance_path(&client, job_path, "tty1", inst_path,
                                              sizeof(inst_path), deadline)) {
            fprintf(stderr, "get_instance_path failed\n");
            kindle_dbus_close(&client);
            return 1;
        }
        printf("job=%s\ninst=%s\n", job_path, inst_path);
    } else if (strcmp(mode, "unknown") == 0) {
        char state[64];
        bool st_ok = kindle_upstart_job_status(&client, "nonexistent", state, sizeof(state), deadline);
        bool stop_ok = kindle_upstart_stop_job(&client, "nonexistent", true, deadline);
        bool start_ok = kindle_upstart_start_job(&client, "nonexistent", true, deadline);
        printf("status_ok=%d\nstop_ok=%d\nstart_ok=%d\n",
               st_ok ? 1 : 0, stop_ok ? 1 : 0, start_ok ? 1 : 0);
    } else if (strcmp(mode, "timeout") == 0) {
        char state[64];
        bool ok = kindle_upstart_job_status(&client, "statusbar", state, sizeof(state), deadline);
        printf("timeout_ok=%d\n", ok ? 1 : 0);
    } else {
        fprintf(stderr, "unknown mode: %s\n", mode);
        kindle_dbus_close(&client);
        return 2;
    }

    kindle_dbus_close(&client);
    return 0;
}
