/* Test harness CLI for c/native_query/kindle_startup_snapshot.c */
#define _GNU_SOURCE

#include "kindle_dbus.h"
#include "kindle_startup_snapshot.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv) {
    if (argc < 8) {
        fprintf(stderr, "usage: %s <sock> <profile> <proc> <dev_input> <sysfs> <fb_rot> <flags>\n", argv[0]);
        return 2;
    }
    const char *sock = argv[1];
    const char *profile = argv[2];
    const char *proc_root = argv[3];
    const char *dev_input = argv[4];
    const char *sysfs_input = argv[5];
    int fb_rot = atoi(argv[6]);
    const char *flags = argv[7];

    struct kindle_dbus_client dbus;
    memset(&dbus, 0, sizeof(dbus));
    dbus.fd = -1;
    uint64_t deadline = kindle_dbus_monotonic_ms() + 3000ULL;
    if (!kindle_dbus_connect(&dbus, sock, deadline)) {
        fprintf(stderr, "connect failed\n");
        return 3;
    }

    struct kindle_startup_snapshot_opts opts = {
        .profile = profile,
        .wm_comm = NULL,
        .with_cover_sleep = strstr(flags, "cover") != NULL,
        .with_native_theme = strstr(flags, "theme") != NULL,
        .proc_root = proc_root,
        .dev_input_root = dev_input,
        .sysfs_input_root = sysfs_input,
        .fb_path = NULL,
        .allow_mock_evdev = true,
        .fb_rotate_override = fb_rot,
        .skip_wm_scan = strstr(flags, "skip_wm") != NULL,
        .strict_blanket_modules = strstr(flags, "strict_blanket") != NULL,
        .verify_epdc_stable = strstr(flags, "verify_epdc") != NULL,
        .sensor_override = strstr(flags, "force_fixed") != NULL ? 1
                           : (strstr(flags, "force_sensor") != NULL ? 2 : 0),
    };
    struct kindle_startup_snapshot_result res;
    if (!kindle_startup_snapshot_run(&dbus, &opts, deadline, &res)) {
        kindle_dbus_close(&dbus);
        fprintf(stderr, "snapshot failed\n");
        return 4;
    }
    kindle_dbus_close(&dbus);

    printf("wm_state=%s\n", res.wm_state);
    printf("wm_count=%zu\n", res.wm_count);
    printf("cover_sleep=%d\n", res.cover_sleep);
    printf("power_active=%d\n", res.power_active);
    printf("epdc=%s\n", res.epdc);
    printf("portrait=%s\n", res.portrait);
    return 0;
}
