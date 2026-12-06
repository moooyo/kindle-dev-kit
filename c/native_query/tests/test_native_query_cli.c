#define _GNU_SOURCE
#include "../kindle_native_query.h"

#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            fprintf(stderr, "self-test failed at line %d: %s\n", __LINE__,   \
                    #cond);                                                  \
            return 1;                                                        \
        }                                                                    \
    } while (0)

static int run_self_test(const char *fb_file) {
    CHECK(kindle_nq_map_portrait_direction("U\n") == 'U');
    CHECK(kindle_nq_map_portrait_direction(" L ") == 'U');
    CHECK(kindle_nq_map_portrait_direction("D") == 'D');
    CHECK(kindle_nq_map_portrait_direction("R\r\n") == 'D');
    CHECK(kindle_nq_map_portrait_direction("UD") == '\0');
    CHECK(kindle_nq_map_portrait_direction("") == '\0');

    CHECK(kindle_nq_parse_epdc_mode("Y8\n") == 0);
    CHECK(kindle_nq_parse_epdc_mode(" Y8INV ") == 1);
    CHECK(kindle_nq_parse_epdc_mode("RGB565") == -1);

    CHECK(kindle_nq_parse_blanket_cover_sleep("splash,screensaver,langpicker"));
    CHECK(kindle_nq_parse_blanket_cover_sleep("adscreensaver"));
    CHECK(!kindle_nq_parse_blanket_cover_sleep("splash langpicker"));
    CHECK(!kindle_nq_parse_blanket_cover_sleep("myscreensaver"));

    struct kindle_nq_fb_full_info info;
    memset(&info, 0, sizeof(info));
    info.xres = 4;
    info.yres = 2;
    info.bits_per_pixel = 8;
    info.line_length = 6;
    info.smem_len = 12;
    CHECK(kindle_nq_validate_fb_full(&info));
    info.xoffset = 1;
    CHECK(!kindle_nq_validate_fb_full(&info));
    info.xoffset = 0;

    int fd = open(fb_file, O_RDONLY | O_CLOEXEC);
    CHECK(fd >= 0);
    uint8_t dst[8];
    CHECK(kindle_nq_pread_framebuffer_rows(fd, &info, dst, sizeof(dst)));
    close(fd);
    const uint8_t expected[8] = {1, 2, 3, 4, 7, 8, 9, 10};
    CHECK(memcmp(dst, expected, sizeof(expected)) == 0);
    printf("self-test=OK\n");
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <socket|file> <status|powerd|self-test>\n", argv[0]);
        return 64;
    }
    const char *sock = argv[1];
    const char *mode = argv[2];
    if (strcmp(mode, "self-test") == 0) {
        return run_self_test(sock);
    }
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
