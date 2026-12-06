#define _GNU_SOURCE
#include "../kindle_evdev_probe.h"

#include <assert.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static void write_file(const char *path, const char *text) {
    FILE *f = fopen(path, "wb");
    assert(f != NULL);
    assert(fwrite(text, 1, strlen(text), f) == strlen(text));
    assert(fclose(f) == 0);
}

static void mkdir_p(const char *path) {
    assert(mkdir(path, 0700) == 0);
}

int main(void) {
    /* 1. sysfs major:minor parser */
    uint64_t maj = 0, min = 0;
    assert(kindle_evdev_parse_sysfs_dev("13:64\n", 6, &maj, &min));
    assert(maj == 13 && min == 64);
    assert(kindle_evdev_parse_sysfs_dev(" 13:95 \r\n", 9, &maj, &min));
    assert(maj == 13 && min == 95);
    assert(!kindle_evdev_parse_sysfs_dev("13:64:1", 7, &maj, &min));
    assert(!kindle_evdev_parse_sysfs_dev("abc:64", 6, &maj, &min));
    assert(!kindle_evdev_parse_sysfs_dev(":64", 3, &maj, &min));

    /* 2. bitmask helpers */
    unsigned long abs_bits[KINDLE_EVDEV_ABS_WORDS] = {0};
    assert(!kindle_evdev_pressure_only_axes(abs_bits, KINDLE_EVDEV_ABS_WORDS));
    abs_bits[0] = 1UL << KINDLE_EVDEV_ABS_PRESSURE;
    assert(kindle_evdev_pressure_only_axes(abs_bits, KINDLE_EVDEV_ABS_WORDS));
    abs_bits[0] |= 1UL << 0; /* ABS_X breaks pressure-only */
    assert(!kindle_evdev_pressure_only_axes(abs_bits, KINDLE_EVDEV_ABS_WORDS));

    unsigned long key_bits[KINDLE_EVDEV_KEY_WORDS] = {0};
    assert(!kindle_evdev_has_digitizer_keys(key_bits, KINDLE_EVDEV_KEY_WORDS));
    size_t wbits = sizeof(unsigned long) * CHAR_BIT;
    key_bits[0x140U / wbits] |= 1UL << (0x140U % wbits);
    assert(kindle_evdev_has_digitizer_keys(key_bits, KINDLE_EVDEV_KEY_WORDS));

    /* 3. case-insensitive name matchers */
    assert(kindle_evdev_name_equals_ci("BMA4XY_Feature", 14, "bma4xy_feature"));
    assert(kindle_evdev_name_contains_ci("kionix_kx132_accel", 18, "kx132"));
    assert(kindle_evdev_name_has_token_ci("kionix-KX132-accel", 18, "kx132"));
    assert(!kindle_evdev_name_has_token_ci("fakekx132accel", 14, "kx132"));

    /* 4. snapshot capture & equality against mock fixture tree */
    char tmpl[] = "/tmp/kindle-evdev-test-XXXXXX";
    char *root = mkdtemp(tmpl);
    assert(root != NULL);

    char dev_dir[128], sys_dir[128], ev_dir[192], dev_sub[256], fpath[320];
    snprintf(dev_dir, sizeof(dev_dir), "%s/dev", root);
    snprintf(sys_dir, sizeof(sys_dir), "%s/sys", root);
    mkdir_p(dev_dir);
    mkdir_p(sys_dir);

    snprintf(fpath, sizeof(fpath), "%s/event2", dev_dir);
    write_file(fpath, "mock");
    snprintf(ev_dir, sizeof(ev_dir), "%s/event2", sys_dir);
    mkdir_p(ev_dir);
    snprintf(fpath, sizeof(fpath), "%s/dev", ev_dir);
    write_file(fpath, "13:66\n");
    snprintf(dev_sub, sizeof(dev_sub), "%s/device", ev_dir);
    mkdir_p(dev_sub);
    snprintf(fpath, sizeof(fpath), "%s/name", dev_sub);
    write_file(fpath, "bma4xy_feature\n");

    struct kindle_evdev_probe_opts opts = {
        .dev_input_root = dev_dir,
        .sysfs_input_root = sys_dir,
        .allow_regular_nodes = true,
    };
    struct kindle_evdev_snapshot s1, s2;
    assert(kindle_evdev_capture_snapshot(&opts, &s1));
    assert(s1.count == 1);
    assert(s1.entries[0].index == 2);
    assert(strcmp(s1.entries[0].name, "bma4xy_feature") == 0);
    assert(kindle_evdev_capture_snapshot(&opts, &s2));
    assert(kindle_evdev_snapshots_equal(&s1, &s2));

    /* Mutating sysfs name makes snapshots unequal */
    write_file(fpath, "kx132-accel\n");
    assert(kindle_evdev_capture_snapshot(&opts, &s2));
    assert(!kindle_evdev_snapshots_equal(&s1, &s2));

    /* Known sensor matching & sysfs capability bitmap verification */
    assert(kindle_evdev_is_known_portrait_sensor("bma4xy_feature", 14));
    assert(kindle_evdev_is_known_portrait_sensor("kx132-accel", 11));
    assert(!kindle_evdev_is_known_portrait_sensor("ft5x06_ts", 9));

    char caps_dir[512];
    char cap_file[600];
    snprintf(caps_dir, sizeof(caps_dir), "%s/capabilities", dev_sub);
    mkdir_p(caps_dir);
    snprintf(cap_file, sizeof(cap_file), "%s/ev", caps_dir);
    write_file(cap_file, "9\n"); /* EV_SYN | EV_ABS (bit 3) */
    snprintf(cap_file, sizeof(cap_file), "%s/abs", caps_dir);
    write_file(cap_file, "1000000\n"); /* ABS_PRESSURE (bit 0x18) only */
    snprintf(cap_file, sizeof(cap_file), "%s/key", caps_dir);
    write_file(cap_file, "0\n");
    assert(kindle_evdev_verify_sysfs_caps(sys_dir, 2));

    /* Adding BTN_TOOL_PEN (0x140) must reject digitizer devices */
    write_file(cap_file, "1 0 0 0 0 0 0 0 0 0 0\n");
    {
        unsigned long bits[KINDLE_EVDEV_KEY_WORDS];
        assert(kindle_evdev_parse_sysfs_bitmap("0 1000000", 9, bits, KINDLE_EVDEV_KEY_WORDS));
        assert(kindle_evdev_has_bit(bits, KINDLE_EVDEV_KEY_WORDS, 0x18));
    }
    snprintf(cap_file, sizeof(cap_file), "%s/abs", caps_dir);
    write_file(cap_file, "1000001\n"); /* ABS_X + ABS_PRESSURE -> not pressure-only */
    assert(!kindle_evdev_verify_sysfs_caps(sys_dir, 2));

    /* Cleanup */
    char cmd[320];
    snprintf(cmd, sizeof(cmd), "rm -rf '%s'", root);
    assert(system(cmd) == 0);
    puts("kindle_evdev_probe tests passed");
    return 0;
}
