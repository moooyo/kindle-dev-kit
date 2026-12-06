#define _GNU_SOURCE
#include "kindle_evdev_probe.h"

#include <ctype.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <unistd.h>

#define KINDLE_WORD_BITS (sizeof(unsigned long) * CHAR_BIT)
#define KINDLE_EV_ABS 0x03U
#define KINDLE_EV_KEY 0x01U

static unsigned long evdev_ior(unsigned number, size_t bytes) {
    return (2UL << 30) | ((unsigned long)bytes << 16) | ((unsigned long)'E' << 8) | number;
}

static bool parse_u64_strict(const char *buf, size_t len, uint64_t *out) {
    if (len == 0) return false;
    uint64_t acc = 0;
    for (size_t i = 0; i < len; ++i) {
        if (buf[i] < '0' || buf[i] > '9') return false;
        uint64_t digit = (uint64_t)(buf[i] - '0');
        if (acc > (UINT64_MAX - digit) / 10U) return false;
        acc = acc * 10U + digit;
    }
    *out = acc;
    return true;
}

static bool read_small_file(const char *path, char *buf, size_t max_bytes, size_t *out_len) {
    int fd = open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0) return false;
    size_t total = 0;
    for (;;) {
        if (total == max_bytes) {
            char extra = 0;
            ssize_t more;
            do {
                more = read(fd, &extra, 1);
            } while (more < 0 && errno == EINTR);
            close(fd);
            if (more != 0) return false;
            *out_len = total;
            return true;
        }
        ssize_t got = read(fd, buf + total, max_bytes - total);
        if (got < 0 && errno == EINTR) continue;
        if (got < 0) {
            close(fd);
            return false;
        }
        if (got == 0) break;
        total += (size_t)got;
    }
    close(fd);
    *out_len = total;
    return true;
}

bool kindle_evdev_parse_sysfs_dev(const char *buf, size_t len, uint64_t *maj, uint64_t *min) {
    if (!buf || !maj || !min) return false;
    while (len > 0 && (buf[len - 1] == '\n' || buf[len - 1] == '\r' ||
                       buf[len - 1] == ' ' || buf[len - 1] == '\t')) {
        --len;
    }
    size_t start = 0;
    while (start < len && (buf[start] == ' ' || buf[start] == '\t')) {
        ++start;
    }
    const char *s = buf + start;
    len -= start;
    const char *colon = memchr(s, ':', len);
    if (!colon) return false;
    size_t left_len = (size_t)(colon - s);
    size_t right_len = len - left_len - 1;
    if (memchr(colon + 1, ':', right_len) != NULL) return false;
    return parse_u64_strict(s, left_len, maj) &&
           parse_u64_strict(colon + 1, right_len, min);
}

bool kindle_evdev_capture_snapshot(const struct kindle_evdev_probe_opts *opts,
                                   struct kindle_evdev_snapshot *out) {
    if (!out) return false;
    memset(out, 0, sizeof(*out));
    const char *dev_root = (opts && opts->dev_input_root) ? opts->dev_input_root : "/dev/input";
    const char *sys_root = (opts && opts->sysfs_input_root) ? opts->sysfs_input_root : "/sys/class/input";
    bool allow_reg = opts ? opts->allow_regular_nodes : false;

    for (unsigned idx = 0; idx < KINDLE_EVDEV_MAX_EVENTS; ++idx) {
        char dev_path[256];
        char sys_dev[256];
        char sys_name[256];
        int n = snprintf(dev_path, sizeof(dev_path), "%s/event%u", dev_root, idx);
        if (n <= 0 || (size_t)n >= sizeof(dev_path)) return false;

        struct stat st;
        if (lstat(dev_path, &st) != 0) {
            if (errno == ENOENT) continue;
            return false;
        }
        if (allow_reg) {
            if (!S_ISREG(st.st_mode) && !S_ISCHR(st.st_mode)) return false;
        } else {
            if (!S_ISCHR(st.st_mode)) return false;
        }

        n = snprintf(sys_dev, sizeof(sys_dev), "%s/event%u/dev", sys_root, idx);
        if (n <= 0 || (size_t)n >= sizeof(sys_dev)) return false;
        char dev_buf[64];
        size_t dev_len = 0;
        uint64_t maj = 0, min = 0;
        if (!read_small_file(sys_dev, dev_buf, sizeof(dev_buf), &dev_len) ||
            !kindle_evdev_parse_sysfs_dev(dev_buf, dev_len, &maj, &min)) {
            return false;
        }
        if (S_ISCHR(st.st_mode)) {
            if ((uint64_t)major(st.st_rdev) != maj || (uint64_t)minor(st.st_rdev) != min) {
                return false;
            }
        } else {
            /* Regular mock fixture: still require valid input major 13, minor 64..95. */
            if (maj != 13U || min < 64U || min > 95U) return false;
        }

        n = snprintf(sys_name, sizeof(sys_name), "%s/event%u/device/name", sys_root, idx);
        if (n <= 0 || (size_t)n >= sizeof(sys_name)) return false;
        char name_buf[KINDLE_EVDEV_NAME_BYTES];
        size_t name_len = 0;
        if (!read_small_file(sys_name, name_buf, sizeof(name_buf), &name_len)) {
            return false;
        }
        if (name_len > 0 && name_buf[name_len - 1] == '\n') name_len--;
        if (name_len >= KINDLE_EVDEV_NAME_BYTES) return false;
        for (size_t j = 0; j < name_len; ++j) {
            if (name_buf[j] == '\0' || name_buf[j] == '\n' || name_buf[j] == '\r') {
                return false;
            }
        }

        struct kindle_evdev_entry *e = &out->entries[out->count++];
        e->index = idx;
        e->fs_dev = (uint64_t)st.st_dev;
        e->inode = (uint64_t)st.st_ino;
        e->rdev = st.st_rdev;
        memcpy(e->name, name_buf, name_len);
        e->name[name_len] = '\0';
        e->name_len = name_len;
    }
    return true;
}

bool kindle_evdev_snapshots_equal(const struct kindle_evdev_snapshot *a,
                                  const struct kindle_evdev_snapshot *b) {
    if (!a || !b || a->count != b->count) return false;
    for (size_t i = 0; i < a->count; ++i) {
        const struct kindle_evdev_entry *ea = &a->entries[i];
        const struct kindle_evdev_entry *eb = &b->entries[i];
        if (ea->index != eb->index ||
            ea->fs_dev != eb->fs_dev ||
            ea->inode != eb->inode ||
            ea->rdev != eb->rdev ||
            ea->name_len != eb->name_len ||
            memcmp(ea->name, eb->name, ea->name_len) != 0) {
            return false;
        }
    }
    return true;
}

bool kindle_evdev_has_bit(const unsigned long *bits, size_t words, size_t bit) {
    if (!bits) return false;
    size_t idx = bit / KINDLE_WORD_BITS;
    return idx < words && (bits[idx] & (1UL << (bit % KINDLE_WORD_BITS))) != 0;
}

bool kindle_evdev_pressure_only_axes(const unsigned long *abs_bits, size_t abs_words) {
    if (!abs_bits || abs_words == 0) return false;
    size_t target_word = (size_t)KINDLE_EVDEV_ABS_PRESSURE / KINDLE_WORD_BITS;
    if (target_word >= abs_words) return false;
    for (size_t i = 0; i < abs_words; ++i) {
        unsigned long expected = (i == target_word)
                                     ? (1UL << ((size_t)KINDLE_EVDEV_ABS_PRESSURE % KINDLE_WORD_BITS))
                                     : 0UL;
        if (abs_bits[i] != expected) return false;
    }
    return true;
}

bool kindle_evdev_has_digitizer_keys(const unsigned long *key_bits, size_t key_words) {
    if (!key_bits) return false;
    for (size_t key = 0x140U; key <= 0x14fU; ++key) {
        if (kindle_evdev_has_bit(key_bits, key_words, key)) return true;
    }
    return false;
}

bool kindle_evdev_probe_caps(int fd, struct kindle_evdev_caps *out) {
    if (fd < 0 || !out) return false;
    memset(out, 0, sizeof(*out));
    if (ioctl(fd, evdev_ior(0x20U, sizeof(out->ev_bits)), out->ev_bits) < 0) {
        return false;
    }
    if (ioctl(fd, evdev_ior(0x20U + KINDLE_EV_ABS, sizeof(out->abs_bits)), out->abs_bits) < 0) {
        return false;
    }
    if (ioctl(fd, evdev_ior(0x20U + KINDLE_EV_KEY, sizeof(out->key_bits)), out->key_bits) < 0) {
        return false;
    }
    int name_ret = ioctl(fd, evdev_ior(0x06U, sizeof(out->name) - 1), out->name);
    if (name_ret >= 0) {
        out->name[sizeof(out->name) - 1] = '\0';
        out->name_len = strnlen(out->name, sizeof(out->name) - 1);
    }
    return true;
}

static unsigned char ascii_lower(unsigned char c) {
    return (c >= 'A' && c <= 'Z') ? (unsigned char)(c - 'A' + 'a') : c;
}

bool kindle_evdev_name_equals_ci(const char *name, size_t len, const char *target) {
    if (!name || !target) return false;
    size_t tlen = strlen(target);
    if (len != tlen) return false;
    for (size_t i = 0; i < len; ++i) {
        if (ascii_lower((unsigned char)name[i]) != ascii_lower((unsigned char)target[i])) {
            return false;
        }
    }
    return true;
}

bool kindle_evdev_name_contains_ci(const char *name, size_t len, const char *needle) {
    if (!name || !needle) return false;
    size_t nlen = strlen(needle);
    if (nlen == 0 || nlen > len) return false;
    for (size_t i = 0; i + nlen <= len; ++i) {
        if (kindle_evdev_name_equals_ci(name + i, nlen, needle)) return true;
    }
    return false;
}

bool kindle_evdev_name_has_token_ci(const char *name, size_t len, const char *token) {
    if (!name || !token || *token == '\0') return false;
    size_t i = 0;
    while (i < len) {
        while (i < len && !isalnum((unsigned char)name[i])) ++i;
        size_t start = i;
        while (i < len && isalnum((unsigned char)name[i])) ++i;
        if (i > start && kindle_evdev_name_equals_ci(name + start, i - start, token)) {
            return true;
        }
    }
    return false;
}

bool kindle_evdev_is_known_portrait_sensor(const char *name, size_t len) {
    if (!name || len == 0) return false;
    return kindle_evdev_name_equals_ci(name, len, "bma4xy_feature") ||
           kindle_evdev_name_has_token_ci(name, len, "kx132");
}

bool kindle_evdev_parse_sysfs_bitmap(const char *text, size_t len,
                                     unsigned long *words, size_t max_words) {
    if (!text || !words || max_words == 0) return false;
    memset(words, 0, max_words * sizeof(unsigned long));

    unsigned long parsed[32];
    size_t count = 0;
    size_t i = 0;
    while (i < len) {
        while (i < len && isspace((unsigned char)text[i])) ++i;
        if (i >= len) break;
        if (count >= sizeof(parsed) / sizeof(parsed[0])) return false;
        size_t start = i;
        unsigned long val = 0;
        while (i < len && !isspace((unsigned char)text[i])) {
            unsigned char c = (unsigned char)text[i];
            unsigned digit = 0;
            if (c >= '0' && c <= '9') {
                digit = (unsigned)(c - '0');
            } else if (c >= 'a' && c <= 'f') {
                digit = (unsigned)(c - 'a' + 10);
            } else if (c >= 'A' && c <= 'F') {
                digit = (unsigned)(c - 'A' + 10);
            } else {
                return false;
            }
            if (val > (ULONG_MAX >> 4)) return false;
            val = (val << 4) | digit;
            ++i;
        }
        if (i == start) return false;
        parsed[count++] = val;
    }
    if (count == 0) return false;

    /* Kernel emits MSB-first; store LSB-first into `words[0..max_words)`. */
    for (size_t k = 0; k < count; ++k) {
        unsigned long w = parsed[count - 1 - k];
        if (k < max_words) {
            words[k] = w;
        } else if (w != 0UL) {
            return false;
        }
    }
    return true;
}

static bool read_sysfs_cap_file(const char *sysfs_root, unsigned index,
                                const char *leaf, char *buf, size_t cap,
                                size_t *out_len) {
    char path[256];
    int n = snprintf(path, sizeof(path), "%s/event%u/device/capabilities/%s",
                     sysfs_root, index, leaf);
    if (n <= 0 || (size_t)n >= sizeof(path)) return false;
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return false;
    size_t total = 0;
    while (total + 1 < cap) {
        ssize_t r = read(fd, buf + total, cap - 1 - total);
        if (r < 0) {
            if (errno == EINTR) continue;
            close(fd);
            return false;
        }
        if (r == 0) break;
        total += (size_t)r;
    }
    close(fd);
    buf[total] = '\0';
    *out_len = total;
    return total > 0;
}

bool kindle_evdev_verify_sysfs_caps(const char *sysfs_input_root, unsigned index) {
    const char *root = (sysfs_input_root && *sysfs_input_root)
                           ? sysfs_input_root
                           : "/sys/class/input";
    char buf[512];
    size_t len = 0;
    unsigned long ev_bits[KINDLE_EVDEV_EV_WORDS];
    unsigned long abs_bits[KINDLE_EVDEV_ABS_WORDS];
    unsigned long key_bits[KINDLE_EVDEV_KEY_WORDS];

    if (!read_sysfs_cap_file(root, index, "ev", buf, sizeof(buf), &len) ||
        !kindle_evdev_parse_sysfs_bitmap(buf, len, ev_bits, KINDLE_EVDEV_EV_WORDS)) {
        return false;
    }
    if (!kindle_evdev_has_bit(ev_bits, KINDLE_EVDEV_EV_WORDS, KINDLE_EV_ABS)) {
        return false;
    }
    if (!read_sysfs_cap_file(root, index, "abs", buf, sizeof(buf), &len) ||
        !kindle_evdev_parse_sysfs_bitmap(buf, len, abs_bits, KINDLE_EVDEV_ABS_WORDS)) {
        return false;
    }
    if (!kindle_evdev_pressure_only_axes(abs_bits, KINDLE_EVDEV_ABS_WORDS)) {
        return false;
    }
    if (!read_sysfs_cap_file(root, index, "key", buf, sizeof(buf), &len) ||
        !kindle_evdev_parse_sysfs_bitmap(buf, len, key_bits, KINDLE_EVDEV_KEY_WORDS)) {
        return false;
    }
    return !kindle_evdev_has_digitizer_keys(key_bits, KINDLE_EVDEV_KEY_WORDS);
}
