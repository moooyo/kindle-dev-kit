/* Shared read-only Kindle evdev/sysfs portrait-sensor discovery primitives.
 *
 * Provides bounded snapshot capture, sysfs major:minor cross-verification,
 * snapshot equality checks, raw evdev capability probing, and case-insensitive
 * sensor name matching below app-specific calibration policies.
 */
#ifndef KINDLE_EVDEV_PROBE_H
#define KINDLE_EVDEV_PROBE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <sys/types.h>

#ifdef __cplusplus
extern "C" {
#endif

#define KINDLE_EVDEV_MAX_EVENTS 32U
#define KINDLE_EVDEV_NAME_BYTES 256U
#define KINDLE_EVDEV_EV_WORDS 2U
#define KINDLE_EVDEV_ABS_WORDS 4U
#define KINDLE_EVDEV_KEY_WORDS 24U
#define KINDLE_EVDEV_ABS_PRESSURE 0x18U

struct kindle_evdev_entry {
    unsigned index;
    uint64_t fs_dev;
    uint64_t inode;
    dev_t rdev;
    char name[KINDLE_EVDEV_NAME_BYTES];
    size_t name_len;
};

struct kindle_evdev_snapshot {
    size_t count;
    struct kindle_evdev_entry entries[KINDLE_EVDEV_MAX_EVENTS];
};

struct kindle_evdev_probe_opts {
    /* Defaults to "/dev/input" when NULL. */
    const char *dev_input_root;
    /* Defaults to "/sys/class/input" when NULL. */
    const char *sysfs_input_root;
    /* For host unit tests using regular files instead of character devices. */
    bool allow_regular_nodes;
};

struct kindle_evdev_caps {
    unsigned long ev_bits[KINDLE_EVDEV_EV_WORDS];
    unsigned long abs_bits[KINDLE_EVDEV_ABS_WORDS];
    unsigned long key_bits[KINDLE_EVDEV_KEY_WORDS];
    char name[KINDLE_EVDEV_NAME_BYTES];
    size_t name_len;
};

/* Strictly parse "major:minor" (with optional surrounding ASCII whitespace). */
bool kindle_evdev_parse_sysfs_dev(const char *buf, size_t len, uint64_t *maj, uint64_t *min);

/* Capture a bounded snapshot of event0..31 verified against sysfs dev + name. */
bool kindle_evdev_capture_snapshot(const struct kindle_evdev_probe_opts *opts,
                                   struct kindle_evdev_snapshot *out);

/* Return true iff both snapshots contain identical entries in identical order. */
bool kindle_evdev_snapshots_equal(const struct kindle_evdev_snapshot *a,
                                  const struct kindle_evdev_snapshot *b);

/* Bitmask inspection helpers. */
bool kindle_evdev_has_bit(const unsigned long *bits, size_t words, size_t bit);
bool kindle_evdev_pressure_only_axes(const unsigned long *abs_bits, size_t abs_words);
bool kindle_evdev_has_digitizer_keys(const unsigned long *key_bits, size_t key_words);

/* Query EVIOCGBIT(0/EV_ABS/EV_KEY) and EVIOCGNAME on an already-open evdev fd. */
bool kindle_evdev_probe_caps(int fd, struct kindle_evdev_caps *out);

/* Case-insensitive ASCII matchers for portrait sensor device names. */
bool kindle_evdev_name_equals_ci(const char *name, size_t len, const char *target);
bool kindle_evdev_name_contains_ci(const char *name, size_t len, const char *needle);
bool kindle_evdev_name_has_token_ci(const char *name, size_t len, const char *token);

/* Return true iff `name` matches a reviewed Kindle portrait accelerometer
 * driver (`bma4xy_feature` or `kx132`). */
bool kindle_evdev_is_known_portrait_sensor(const char *name, size_t len);

/* Parse Linux sysfs `capabilities/{ev,abs,key}` space-separated MSB-first hex
 * words into a little-endian `unsigned long` word array (zero-filled first). */
bool kindle_evdev_parse_sysfs_bitmap(const char *text, size_t len,
                                     unsigned long *words, size_t max_words);

/* Read-only sysfs capability check for `event<index>` (reads `capabilities/ev`,
 * `capabilities/abs`, and `capabilities/key` without opening `/dev/input/event*`,
 * avoiding Linux 4.9 `evdev_release()` RCU latency during cold start).
 * Returns true iff the device advertises EV_ABS with pressure-only axes and no
 * digitizer keys. */
bool kindle_evdev_verify_sysfs_caps(const char *sysfs_input_root, unsigned index);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_EVDEV_PROBE_H */
