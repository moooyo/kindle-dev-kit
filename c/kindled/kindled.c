/* Lightweight resident C11 platform daemon for Kindle apps (`kindled`).
 *
 * Keeps a single static low-RSS (<150 KiB) process listening on a Unix domain
 * socket (default `/tmp/kindled.sock` or Linux abstract `@kindled`) to handle:
 * - Health & introspection (`PING`, `STATUS`)
 * - Framebuffer `grayscale` & `rotate` snapshot/restore (`FB_SAVE`, `FB_RESTORE`)
 *   so app crashes in dark mode never leave the stock Kindle UI inverted
 * - Zero-subprocess `com.lab126.powerd` idle keep-awake (`TOUCH_IDLE`)
 * - Clean test/lifecycle teardown (`SHUTDOWN`)
 */
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE
#endif
#define _POSIX_C_SOURCE 200809L

#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <poll.h>
#include <signal.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

#if defined(__linux__)
#include <linux/fb.h>
#include <sys/ioctl.h>
#endif

#define KINDLED_VERSION 2U
#define KINDLED_DEFAULT_SOCKET "/tmp/kindled.sock"
#define KINDLED_DEFAULT_FB "/dev/fb0"
#define KINDLED_DEFAULT_DBUS_SOCKET "/var/run/dbus/system_bus_socket"
#define KINDLED_MAX_CLIENTS 16U
#define KINDLED_LINE_CAP 256U
#define KINDLED_RESP_CAP 256U
#define KINDLED_DBUS_TIMEOUT_MS 500U

static volatile sig_atomic_t g_kindled_stop = 0;

static void kindled_signal_handler(int sig) {
    (void)sig;
    g_kindled_stop = 1;
}

static uint64_t kindled_monotonic_ms(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0;
    }
    return (uint64_t)ts.tv_sec * 1000ULL + (uint64_t)(ts.tv_nsec / 1000000L);
}

static bool kindled_set_nonblock_cloexec(int fd) {
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0 || fcntl(fd, F_SETFL, flags | O_NONBLOCK) != 0) {
        return false;
    }
    int fdflags = fcntl(fd, F_GETFD, 0);
    if (fdflags < 0 || fcntl(fd, F_SETFD, fdflags | FD_CLOEXEC) != 0) {
        return false;
    }
    return true;
}

static bool kindled_write_all_nb(int fd, const void *buf, size_t len, uint64_t deadline_ms) {
    const unsigned char *p = (const unsigned char *)buf;
    size_t sent = 0;
    while (sent < len) {
#ifdef MSG_NOSIGNAL
        ssize_t w = send(fd, p + sent, len - sent, MSG_NOSIGNAL);
#else
        ssize_t w = write(fd, p + sent, len - sent);
#endif
        if (w > 0) {
            sent += (size_t)w;
            continue;
        }
        if (w < 0 && errno == EINTR) {
            continue;
        }
        if (w < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            uint64_t now = kindled_monotonic_ms();
            if (now >= deadline_ms) {
                return false;
            }
            struct pollfd pfd;
            pfd.fd = fd;
            pfd.events = POLLOUT;
            pfd.revents = 0;
            int rem = (int)(deadline_ms - now);
            int pr = poll(&pfd, 1, rem > 0 ? rem : 1);
            if (pr < 0 && errno == EINTR) {
                continue;
            }
            if (pr <= 0) {
                return false;
            }
            continue;
        }
        return false;
    }
    return true;
}

static bool kindled_read_exact_nb(int fd, void *buf, size_t len, uint64_t deadline_ms) {
    unsigned char *p = (unsigned char *)buf;
    size_t got = 0;
    while (got < len) {
        ssize_t r = read(fd, p + got, len - got);
        if (r > 0) {
            got += (size_t)r;
            continue;
        }
        if (r == 0) {
            return false;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            uint64_t now = kindled_monotonic_ms();
            if (now >= deadline_ms) {
                return false;
            }
            struct pollfd pfd;
            pfd.fd = fd;
            pfd.events = POLLIN;
            pfd.revents = 0;
            int rem = (int)(deadline_ms - now);
            int pr = poll(&pfd, 1, rem > 0 ? rem : 1);
            if (pr < 0 && errno == EINTR) {
                continue;
            }
            if (pr <= 0) {
                return false;
            }
            continue;
        }
        return false;
    }
    return true;
}

/* Minimal self-contained D-Bus 1.0 LIPC `settouchScreenSaverTimeoutInt(1)` call
 * against `com.lab126.powerd` so `TOUCH_IDLE` never forks `lipc-set-prop`. */
static uint32_t kindled_decode_u32(const unsigned char *p, bool le) {
    if (le) {
        return (uint32_t)p[0] | ((uint32_t)p[1] << 8) |
               ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
    }
    return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) |
           ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}

struct kindled_dbus_buf {
    unsigned char data[512];
    size_t len;
    bool overflow;
};

static void kdb_align(struct kindled_dbus_buf *b, size_t align) {
    while ((b->len % align) != 0) {
        if (b->len >= sizeof(b->data)) {
            b->overflow = true;
            return;
        }
        b->data[b->len++] = 0;
    }
}

static void kdb_u8(struct kindled_dbus_buf *b, uint8_t v) {
    if (b->len >= sizeof(b->data)) {
        b->overflow = true;
        return;
    }
    b->data[b->len++] = v;
}

static void kdb_u32(struct kindled_dbus_buf *b, uint32_t v) {
    kdb_align(b, 4);
    if (b->overflow || sizeof(b->data) - b->len < 4U) {
        b->overflow = true;
        return;
    }
    b->data[b->len++] = (unsigned char)(v & 0xFFU);
    b->data[b->len++] = (unsigned char)((v >> 8) & 0xFFU);
    b->data[b->len++] = (unsigned char)((v >> 16) & 0xFFU);
    b->data[b->len++] = (unsigned char)((v >> 24) & 0xFFU);
}

static void kdb_str(struct kindled_dbus_buf *b, const char *s) {
    size_t n = strlen(s);
    kdb_u32(b, (uint32_t)n);
    if (b->overflow || sizeof(b->data) - b->len < n + 1U) {
        b->overflow = true;
        return;
    }
    memcpy(b->data + b->len, s, n + 1U);
    b->len += n + 1U;
}

static void kdb_hdr_str(struct kindled_dbus_buf *b, uint8_t code, char sig, const char *val) {
    kdb_align(b, 8);
    kdb_u8(b, code);
    kdb_u8(b, 1);
    kdb_u8(b, (uint8_t)sig);
    kdb_u8(b, 0);
    kdb_str(b, val);
}

static void kdb_hdr_sig(struct kindled_dbus_buf *b, const char *sig) {
    size_t n = strlen(sig);
    kdb_align(b, 8);
    kdb_u8(b, 8);
    kdb_u8(b, 1);
    kdb_u8(b, 'g');
    kdb_u8(b, 0);
    kdb_u8(b, (uint8_t)n);
    if (b->overflow || sizeof(b->data) - b->len < n + 1U) {
        b->overflow = true;
        return;
    }
    memcpy(b->data + b->len, sig, n + 1U);
    b->len += n + 1U;
}

static bool kdb_encode_call(struct kindled_dbus_buf *b,
                            uint32_t serial,
                            const char *dest,
                            const char *path,
                            const char *iface,
                            const char *member,
                            bool has_i32,
                            int32_t i32_arg) {
    b->len = 0;
    b->overflow = false;
    kdb_u8(b, 'l');
    kdb_u8(b, 1); /* METHOD_CALL */
    kdb_u8(b, 0);
    kdb_u8(b, 1);
    size_t body_len_pos = b->len;
    kdb_u32(b, 0);
    kdb_u32(b, serial);
    size_t arr_len_pos = b->len;
    kdb_u32(b, 0);
    size_t arr_start = b->len;
    kdb_hdr_str(b, 1, 'o', path);
    kdb_hdr_str(b, 2, 's', iface);
    kdb_hdr_str(b, 3, 's', member);
    kdb_hdr_str(b, 6, 's', dest);
    if (has_i32) {
        kdb_hdr_sig(b, "i");
    }
    if (b->overflow) {
        return false;
    }
    uint32_t arr_len = (uint32_t)(b->len - arr_start);
    b->data[arr_len_pos + 0] = (unsigned char)(arr_len & 0xFFU);
    b->data[arr_len_pos + 1] = (unsigned char)((arr_len >> 8) & 0xFFU);
    b->data[arr_len_pos + 2] = (unsigned char)((arr_len >> 16) & 0xFFU);
    b->data[arr_len_pos + 3] = (unsigned char)((arr_len >> 24) & 0xFFU);
    kdb_align(b, 8);
    if (has_i32) {
        kdb_u32(b, (uint32_t)i32_arg);
        b->data[body_len_pos + 0] = 4;
        b->data[body_len_pos + 1] = 0;
        b->data[body_len_pos + 2] = 0;
        b->data[body_len_pos + 3] = 0;
    }
    return !b->overflow;
}

static bool kdb_wait_reply(int fd, uint32_t want_serial, bool check_u32_zero, uint64_t deadline_ms) {
    unsigned char hdr[16];
    unsigned char scratch[4096];
    for (int frames = 0; frames < 32; ++frames) {
        if (!kindled_read_exact_nb(fd, hdr, sizeof(hdr), deadline_ms)) {
            return false;
        }
        bool le = (hdr[0] == 'l');
        if (!le && hdr[0] != 'B') {
            return false;
        }
        uint8_t mtype = hdr[1];
        uint32_t body_len = kindled_decode_u32(hdr + 4, le);
        uint32_t fields_len = kindled_decode_u32(hdr + 12, le);
        uint32_t fields_pad = (8U - (fields_len % 8U)) % 8U;
        uint32_t rest = fields_len + fields_pad + body_len;
        if (rest > sizeof(scratch)) {
            return false;
        }
        if (rest > 0 && !kindled_read_exact_nb(fd, scratch, rest, deadline_ms)) {
            return false;
        }
        /* Scan header fields for reply_serial (code 5, sig 'u'). */
        uint32_t reply_serial = 0;
        bool has_reply_serial = false;
        size_t pos = 0;
        while (pos < fields_len) {
            pos = (pos + 7U) & ~7U;
            if (pos + 4U > fields_len) {
                break;
            }
            uint8_t code = scratch[pos];
            uint8_t sig_len = scratch[pos + 1U];
            pos += 2U;
            if (pos + sig_len + 1U > fields_len) {
                break;
            }
            char sig0 = (sig_len == 1U) ? (char)scratch[pos] : '\0';
            pos += (size_t)sig_len + 1U;
            if (sig0 == 's' || sig0 == 'o') {
                pos = (pos + 3U) & ~3U;
                if (pos + 4U > fields_len) break;
                uint32_t slen = kindled_decode_u32(scratch + pos, le);
                pos += 4U + slen + 1U;
            } else if (sig0 == 'g') {
                if (pos >= fields_len) break;
                uint8_t glen = scratch[pos];
                pos += 1U + glen + 1U;
            } else if (sig0 == 'u' || sig0 == 'i' || sig0 == 'b' || sig0 == 'h') {
                pos = (pos + 3U) & ~3U;
                if (pos + 4U > fields_len) break;
                uint32_t val = kindled_decode_u32(scratch + pos, le);
                pos += 4U;
                if (code == 5U && sig0 == 'u') {
                    reply_serial = val;
                    has_reply_serial = true;
                }
            } else if (sig0 == 'y') {
                pos += 1U;
            } else if (sig0 == 'n' || sig0 == 'q') {
                pos = (pos + 1U) & ~1U;
                pos += 2U;
            } else if (sig0 == 'x' || sig0 == 't' || sig0 == 'd') {
                pos = (pos + 7U) & ~7U;
                pos += 8U;
            } else {
                break;
            }
        }
        if ((mtype == 2U || mtype == 3U) && has_reply_serial && reply_serial == want_serial) {
            if (mtype != 2U) {
                return false;
            }
            if (!check_u32_zero) {
                return true;
            }
            if (body_len < 4U) {
                return false;
            }
            const unsigned char *body = scratch + fields_len + fields_pad;
            return kindled_decode_u32(body, le) == 0U;
        }
    }
    return false;
}

static bool kindled_resolve_dbus_socket(const char *override_path, char *out, size_t cap) {
    if (override_path && override_path[0] != '\0') {
        int n = snprintf(out, cap, "%s", override_path);
        return n > 0 && (size_t)n < cap;
    }
    const char *env = getenv("DBUS_SYSTEM_BUS_ADDRESS");
    if (env && strncmp(env, "unix:", 5) == 0) {
        const char *p = strstr(env + 5, "path=");
        if (p) {
            p += 5;
            size_t i = 0;
            while (*p != '\0' && *p != ',' && *p != ';' && i + 1U < cap) {
                out[i++] = *p++;
            }
            out[i] = '\0';
            if (i > 0 && out[0] == '/') {
                return true;
            }
        }
    }
    int n = snprintf(out, cap, "%s", KINDLED_DEFAULT_DBUS_SOCKET);
    return n > 0 && (size_t)n < cap;
}

struct kindled_state {
    const char *socket_path;
    const char *fb_path;
    const char *dbus_socket;
    const char *dev_input_root;
    const char *sysfs_input_root;
    bool is_abstract;
    int dbus_fd;
    uint32_t dbus_next_serial;
    uint64_t start_ms;
    uint64_t total_clients;
    uint64_t touch_idle_count;
    bool fb_saved;
    uint32_t fb_grayscale;
    uint32_t fb_rotate;
    uint32_t fb_xres;
    uint32_t fb_yres;
    char touch_path[64];
    char stylus_path[64];
};

static void kindled_dbus_close(struct kindled_state *st) {
    if (st->dbus_fd >= 0) {
        close(st->dbus_fd);
        st->dbus_fd = -1;
    }
}

static bool kindled_dbus_ensure_connected(struct kindled_state *st, uint64_t deadline) {
    if (st->dbus_fd >= 0) {
        return true;
    }
    char sock_path[256];
    if (!kindled_resolve_dbus_socket(st->dbus_socket, sock_path, sizeof(sock_path))) {
        return false;
    }
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) {
        return false;
    }
    if (!kindled_set_nonblock_cloexec(fd)) {
        close(fd);
        return false;
    }

    struct sockaddr_un sa;
    memset(&sa, 0, sizeof(sa));
    sa.sun_family = AF_UNIX;
    size_t plen = strlen(sock_path);
    if (plen == 0 || plen >= sizeof(sa.sun_path)) {
        close(fd);
        return false;
    }
    memcpy(sa.sun_path, sock_path, plen + 1U);
    socklen_t salen = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + plen + 1U);
    if (connect(fd, (struct sockaddr *)&sa, salen) != 0 && errno != EINPROGRESS) {
        close(fd);
        return false;
    }

    char uid_dec[32];
    int uid_len = snprintf(uid_dec, sizeof(uid_dec), "%u", (unsigned)geteuid());
    if (uid_len <= 0 || (size_t)uid_len >= sizeof(uid_dec)) {
        close(fd);
        return false;
    }
    char auth[128];
    size_t apos = 0;
    auth[apos++] = '\0';
    memcpy(auth + apos, "AUTH EXTERNAL ", 14);
    apos += 14;
    for (int i = 0; i < uid_len; ++i) {
        int w = snprintf(auth + apos, sizeof(auth) - apos, "%02x", (unsigned char)uid_dec[i]);
        if (w != 2) {
            close(fd);
            return false;
        }
        apos += 2;
    }
    auth[apos++] = '\r';
    auth[apos++] = '\n';
    if (!kindled_write_all_nb(fd, auth, apos, deadline)) {
        close(fd);
        return false;
    }

    /* Read SASL OK line byte-by-byte (short single line). */
    char line[128];
    size_t lpos = 0;
    bool got_crlf = false;
    while (lpos + 1U < sizeof(line)) {
        char ch = 0;
        if (!kindled_read_exact_nb(fd, &ch, 1, deadline)) {
            close(fd);
            return false;
        }
        line[lpos++] = ch;
        if (lpos >= 2U && line[lpos - 2U] == '\r' && line[lpos - 1U] == '\n') {
            line[lpos] = '\0';
            got_crlf = true;
            break;
        }
    }
    if (!got_crlf || strncmp(line, "OK ", 3) != 0) {
        close(fd);
        return false;
    }

    struct kindled_dbus_buf hello;
    if (!kdb_encode_call(&hello, 1U, "org.freedesktop.DBus", "/org/freedesktop/DBus",
                         "org.freedesktop.DBus", "Hello", false, 0)) {
        close(fd);
        return false;
    }
    if (!kindled_write_all_nb(fd, "BEGIN\r\n", 7, deadline) ||
        !kindled_write_all_nb(fd, hello.data, hello.len, deadline) ||
        !kdb_wait_reply(fd, 1U, false, deadline)) {
        close(fd);
        return false;
    }
    st->dbus_fd = fd;
    st->dbus_next_serial = 2U;
    return true;
}

static bool kindled_dbus_touch_idle(struct kindled_state *st, unsigned timeout_ms) {
    uint64_t deadline = kindled_monotonic_ms() + timeout_ms;
    for (int attempt = 0; attempt < 2; ++attempt) {
        bool reused = (st->dbus_fd >= 0);
        if (!kindled_dbus_ensure_connected(st, deadline)) {
            return false;
        }
        uint32_t serial = st->dbus_next_serial++;
        if (serial == 0U) {
            serial = 2U;
            st->dbus_next_serial = 3U;
        }
        struct kindled_dbus_buf touch;
        if (!kdb_encode_call(&touch, serial, "com.lab126.powerd", "/default",
                             "com.lab126.powerd", "settouchScreenSaverTimeoutInt", true, 1)) {
            return false;
        }
        if (kindled_write_all_nb(st->dbus_fd, touch.data, touch.len, deadline) &&
            kdb_wait_reply(st->dbus_fd, serial, true, deadline)) {
            return true;
        }
        kindled_dbus_close(st);
        if (!reused) {
            /* Fresh connection just failed; do not double-burn timeout. */
            return false;
        }
    }
    return false;
}

struct kindled_client_slot {
    int fd;
    char buf[KINDLED_LINE_CAP];
    size_t len;
};

static bool kindled_cap_bit_set(const char *path, unsigned bit) {
    FILE *fp = fopen(path, "r");
    if (!fp) {
        return false;
    }
    char line[512];
    bool ok = fgets(line, (int)sizeof(line), fp) != NULL;
    fclose(fp);
    if (!ok) {
        return false;
    }
    /* Linux sysfs bitmask lists space-separated hex words from MSB to LSB. */
    unsigned long words[32];
    size_t nwords = 0;
    char *p = line;
    while (*p != '\0' && nwords < 32U) {
        while (*p == ' ' || *p == '\t' || *p == '\r' || *p == '\n') {
            ++p;
        }
        if (*p == '\0') {
            break;
        }
        char *end = NULL;
        unsigned long v = strtoul(p, &end, 16);
        if (end == p) {
            break;
        }
        words[nwords++] = v;
        p = end;
    }
    unsigned word_bits = (unsigned)(sizeof(unsigned long) * 8U);
    unsigned idx_from_lsb = bit / word_bits;
    unsigned shift = bit % word_bits;
    if (idx_from_lsb >= nwords) {
        return false;
    }
    size_t arr_idx = (nwords - 1U) - (size_t)idx_from_lsb;
    return ((words[arr_idx] >> shift) & 1UL) != 0UL;
}

static void kindled_probe_input_devices(struct kindled_state *st) {
    st->touch_path[0] = '\0';
    st->stylus_path[0] = '\0';
#if defined(__linux__)
    const char *dev_root =
        (st->dev_input_root && st->dev_input_root[0] != '\0') ? st->dev_input_root : "/dev/input";
    const char *sysfs_root =
        (st->sysfs_input_root && st->sysfs_input_root[0] != '\0') ? st->sysfs_input_root
                                                                  : "/sys/class/input";
    char st_touch_fallback[64];
    st_touch_fallback[0] = '\0';
    bool stylus_is_wacom = false;

    for (unsigned idx = 0; idx < 32U; ++idx) {
        char probe_dev_path[PATH_MAX];
        char dev_path[64];
        char abs_cap[PATH_MAX];
        char key_cap[PATH_MAX];
        char name_path[PATH_MAX];
        if (snprintf(probe_dev_path, sizeof(probe_dev_path), "%s/event%u", dev_root, idx) >=
                (int)sizeof(probe_dev_path) ||
            snprintf(dev_path, sizeof(dev_path), "/dev/input/event%u", idx) >=
                (int)sizeof(dev_path) ||
            snprintf(abs_cap, sizeof(abs_cap), "%s/event%u/device/capabilities/abs", sysfs_root,
                     idx) >= (int)sizeof(abs_cap) ||
            snprintf(key_cap, sizeof(key_cap), "%s/event%u/device/capabilities/key", sysfs_root,
                     idx) >= (int)sizeof(key_cap) ||
            snprintf(name_path, sizeof(name_path), "%s/event%u/device/name", sysfs_root, idx) >=
                (int)sizeof(name_path)) {
            continue;
        }
        struct stat st_node;
        if (stat(probe_dev_path, &st_node) != 0) {
            continue;
        }

        /* BTN_TOOL_PEN = 0x140 (320): Wacom EMR stylus on Kindle Scribe.
         * Always skip stylus devices from touchscreen probing even when
         * multiple stylus nodes exist (e.g. WacomDigitizer + stylus-custom). */
        if (kindled_cap_bit_set(key_cap, 0x140U)) {
            char name_buf[128];
            name_buf[0] = '\0';
            FILE *nfp = fopen(name_path, "r");
            if (nfp) {
                if (fgets(name_buf, (int)sizeof(name_buf), nfp) == NULL) {
                    name_buf[0] = '\0';
                }
                fclose(nfp);
            }
            bool is_wacom = strstr(name_buf, "Wacom") != NULL || strstr(name_buf, "wacom") != NULL;
            if (st->stylus_path[0] == '\0' || (is_wacom && !stylus_is_wacom)) {
                (void)snprintf(st->stylus_path, sizeof(st->stylus_path), "%s", dev_path);
                stylus_is_wacom = is_wacom;
            }
            continue;
        }

        /* Strictly prefer multi-touch (ABS_MT_POSITION_X=0x35 & Y=0x36, e.g. pt_mt)
         * over single-touch (ABS_X/Y + BTN_TOUCH=0x14a) fallback. */
        bool mt = kindled_cap_bit_set(abs_cap, 0x35U) && kindled_cap_bit_set(abs_cap, 0x36U);
        bool st_touch = kindled_cap_bit_set(abs_cap, 0x00U) &&
                        kindled_cap_bit_set(abs_cap, 0x01U) &&
                        kindled_cap_bit_set(key_cap, 0x14aU);
        if (mt && st->touch_path[0] == '\0') {
            (void)snprintf(st->touch_path, sizeof(st->touch_path), "%s", dev_path);
        } else if (st_touch && st_touch_fallback[0] == '\0') {
            (void)snprintf(st_touch_fallback, sizeof(st_touch_fallback), "%s", dev_path);
        }
    }
    if (st->touch_path[0] == '\0' && st_touch_fallback[0] != '\0') {
        (void)snprintf(st->touch_path, sizeof(st->touch_path), "%s", st_touch_fallback);
    }
#else
    (void)st;
#endif
}

static bool kindled_fb_save(struct kindled_state *st) {
#if defined(__linux__)
    const char *path = (st->fb_path && st->fb_path[0] != '\0') ? st->fb_path : KINDLED_DEFAULT_FB;
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        return false;
    }
    struct fb_var_screeninfo vinfo;
    memset(&vinfo, 0, sizeof(vinfo));
    bool ok = (ioctl(fd, FBIOGET_VSCREENINFO, &vinfo) == 0);
    close(fd);
    if (!ok) {
        return false;
    }
    st->fb_saved = true;
    st->fb_grayscale = vinfo.grayscale;
    st->fb_rotate = vinfo.rotate;
    st->fb_xres = vinfo.xres;
    st->fb_yres = vinfo.yres;
    return true;
#else
    (void)st;
    return false;
#endif
}

static bool kindled_prefetch_file(const char *path) {
    if (!path || path[0] != '/') {
        return false;
    }
    int flags = O_RDONLY | O_CLOEXEC | O_NONBLOCK;
#ifdef O_NOFOLLOW
    flags |= O_NOFOLLOW;
#endif
    int fd = open(path, flags);
    if (fd < 0) {
        return false;
    }
    struct stat st;
    if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode)) {
        close(fd);
        return false;
    }
#if defined(POSIX_FADV_WILLNEED)
    (void)posix_fadvise(fd, 0, 4 * 1024 * 1024, POSIX_FADV_WILLNEED);
#endif
    close(fd);
    return true;
}

static bool kindled_fb_restore(const struct kindled_state *st) {
#if defined(__linux__)
    if (!st->fb_saved) {
        return false;
    }
    const char *path = (st->fb_path && st->fb_path[0] != '\0') ? st->fb_path : KINDLED_DEFAULT_FB;
    int fd = open(path, O_RDWR | O_CLOEXEC);
    if (fd < 0) {
        return false;
    }
    struct fb_var_screeninfo vinfo;
    memset(&vinfo, 0, sizeof(vinfo));
    bool ok = false;
    if (ioctl(fd, FBIOGET_VSCREENINFO, &vinfo) == 0) {
        vinfo.grayscale = st->fb_grayscale;
        vinfo.rotate = st->fb_rotate;
        vinfo.activate = FB_ACTIVATE_NOW;
        ok = (ioctl(fd, FBIOPUT_VSCREENINFO, &vinfo) == 0);
    }
    close(fd);
    return ok;
#else
    (void)st;
    return false;
#endif
}

static size_t kindled_count_active_clients(const struct kindled_client_slot *slots) {
    size_t n = 0;
    for (size_t i = 0; i < KINDLED_MAX_CLIENTS; ++i) {
        if (slots[i].fd >= 0) {
            n++;
        }
    }
    return n;
}

static void kindled_handle_command(struct kindled_state *st,
                                   const struct kindled_client_slot *slots,
                                   int client_fd,
                                   const char *cmd) {
    char resp[KINDLED_RESP_CAP];
    int n = 0;

    if (strcmp(cmd, "PING") == 0) {
        n = snprintf(resp, sizeof(resp), "PONG\n");
    } else if (strcmp(cmd, "STATUS") == 0) {
        uint64_t now = kindled_monotonic_ms();
        uint64_t uptime_ms = (now >= st->start_ms) ? (now - st->start_ms) : 0ULL;
        size_t active = kindled_count_active_clients(slots);
        n = snprintf(resp, sizeof(resp),
                     "OK version=%u uptime_ms=%llu clients=%llu active_clients=%zu "
                     "fb_saved=%u grayscale=%u rotate=%u touch_idle_count=%llu dbus_connected=%u\n",
                     KINDLED_VERSION,
                     (unsigned long long)uptime_ms,
                     (unsigned long long)st->total_clients,
                     active,
                     st->fb_saved ? 1U : 0U,
                     (unsigned)st->fb_grayscale,
                     (unsigned)st->fb_rotate,
                     (unsigned long long)st->touch_idle_count,
                     st->dbus_fd >= 0 ? 1U : 0U);
    } else if (strcmp(cmd, "HW_SNAPSHOT") == 0) {
        n = snprintf(resp, sizeof(resp),
                     "OK touch=%s stylus=%s fb_saved=%u grayscale=%u rotate=%u xres=%u yres=%u\n",
                     st->touch_path[0] ? st->touch_path : "none",
                     st->stylus_path[0] ? st->stylus_path : "none",
                     st->fb_saved ? 1U : 0U,
                     (unsigned)st->fb_grayscale,
                     (unsigned)st->fb_rotate,
                     (unsigned)st->fb_xres,
                     (unsigned)st->fb_yres);
    } else if (strncmp(cmd, "PREFETCH ", 9) == 0) {
        const char *target = cmd + 9;
        if (kindled_prefetch_file(target)) {
            n = snprintf(resp, sizeof(resp), "OK\n");
        } else {
            n = snprintf(resp, sizeof(resp), "ERR prefetch_failed\n");
        }
    } else if (strcmp(cmd, "FB_SAVE") == 0) {
        if (kindled_fb_save(st)) {
            n = snprintf(resp, sizeof(resp), "OK grayscale=%u rotate=%u\n",
                         (unsigned)st->fb_grayscale, (unsigned)st->fb_rotate);
        } else {
            n = snprintf(resp, sizeof(resp), "ERR fb_unavailable\n");
        }
    } else if (strcmp(cmd, "FB_RESTORE") == 0) {
        if (!st->fb_saved) {
            n = snprintf(resp, sizeof(resp), "ERR not_saved\n");
        } else if (kindled_fb_restore(st)) {
            n = snprintf(resp, sizeof(resp), "OK grayscale=%u rotate=%u\n",
                         (unsigned)st->fb_grayscale, (unsigned)st->fb_rotate);
        } else {
            n = snprintf(resp, sizeof(resp), "ERR fb_unavailable\n");
        }
    } else if (strcmp(cmd, "TOUCH_IDLE") == 0) {
        if (kindled_dbus_touch_idle(st, KINDLED_DBUS_TIMEOUT_MS)) {
            st->touch_idle_count += 1ULL;
            n = snprintf(resp, sizeof(resp), "OK\n");
        } else {
            n = snprintf(resp, sizeof(resp), "ERR dbus_unavailable\n");
        }
    } else if (strcmp(cmd, "SHUTDOWN") == 0) {
        n = snprintf(resp, sizeof(resp), "OK shutting_down\n");
        g_kindled_stop = 1;
    } else if (cmd[0] == '\0') {
        n = snprintf(resp, sizeof(resp), "ERR empty_command\n");
    } else {
        n = snprintf(resp, sizeof(resp), "ERR unknown_command\n");
    }

    if (n > 0) {
        size_t out_len = ((size_t)n < sizeof(resp)) ? (size_t)n : (sizeof(resp) - 1U);
        (void)kindled_write_all_nb(client_fd, resp, out_len, kindled_monotonic_ms() + 500U);
    }
}

static bool kindled_peer_authorized(int cfd) {
    uid_t my_uid = geteuid();
#if defined(__linux__) && defined(SO_PEERCRED)
    struct ucred cred;
    socklen_t len = (socklen_t)sizeof(cred);
    if (getsockopt(cfd, SOL_SOCKET, SO_PEERCRED, &cred, &len) != 0) {
        return false;
    }
    return cred.uid == my_uid || cred.uid == 0;
#elif defined(__APPLE__) || defined(__FreeBSD__) || defined(__OpenBSD__) || defined(__NetBSD__)
    uid_t peer_uid = (uid_t)-1;
    gid_t peer_gid = (gid_t)-1;
    if (getpeereid(cfd, &peer_uid, &peer_gid) != 0) {
        return false;
    }
    (void)peer_gid;
    return peer_uid == my_uid || peer_uid == 0;
#else
    (void)cfd;
    (void)my_uid;
    return true;
#endif
}

static bool kindled_socket_has_live_listener(const struct sockaddr_un *sa, socklen_t salen) {
    int probe = socket(AF_UNIX, SOCK_STREAM, 0);
    if (probe < 0) {
        return false;
    }
    (void)kindled_set_nonblock_cloexec(probe);
    int rc = connect(probe, (const struct sockaddr *)sa, salen);
    int saved = errno;
    close(probe);
    return rc == 0 || saved == EINPROGRESS || saved == EAGAIN || saved == EWOULDBLOCK;
}

static int kindled_bind_socket(const char *socket_path, bool *is_abstract_out) {
    if (!socket_path || socket_path[0] == '\0') {
        return -1;
    }
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) {
        return -1;
    }
    if (!kindled_set_nonblock_cloexec(fd)) {
        close(fd);
        return -1;
    }

    struct sockaddr_un sa;
    memset(&sa, 0, sizeof(sa));
    sa.sun_family = AF_UNIX;
    socklen_t salen = 0;

    if (socket_path[0] == '@') {
#if defined(__linux__)
        const char *name = socket_path + 1;
        size_t nlen = strlen(name);
        if (nlen == 0 || nlen >= sizeof(sa.sun_path)) {
            close(fd);
            return -1;
        }
        sa.sun_path[0] = '\0';
        memcpy(sa.sun_path + 1, name, nlen);
        salen = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + 1U + nlen);
        *is_abstract_out = true;
#else
        close(fd);
        return -1;
#endif
    } else {
        size_t plen = strlen(socket_path);
        if (plen == 0 || plen >= sizeof(sa.sun_path)) {
            close(fd);
            return -1;
        }
        memcpy(sa.sun_path, socket_path, plen + 1U);
        salen = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + plen + 1U);
        *is_abstract_out = false;

        struct stat st;
        if (lstat(socket_path, &st) == 0) {
            if (!S_ISSOCK(st.st_mode)) {
                close(fd);
                errno = EEXIST;
                return -1;
            }
            if (kindled_socket_has_live_listener(&sa, salen)) {
                close(fd);
                errno = EADDRINUSE;
                return -1;
            }
            if (unlink(socket_path) != 0 && errno != ENOENT) {
                close(fd);
                return -1;
            }
        }
    }

    if (bind(fd, (struct sockaddr *)&sa, salen) != 0) {
        close(fd);
        return -1;
    }
    if (!*is_abstract_out) {
        (void)chmod(socket_path, 0600);
    }
    if (listen(fd, 16) != 0) {
        if (!*is_abstract_out) {
            (void)unlink(socket_path);
        }
        close(fd);
        return -1;
    }
    return fd;
}

static void kindled_close_slot(struct kindled_client_slot *slot) {
    if (slot->fd >= 0) {
        close(slot->fd);
        slot->fd = -1;
    }
    slot->len = 0;
}

static void kindled_service_client(struct kindled_state *st,
                                   struct kindled_client_slot *slots,
                                   struct kindled_client_slot *slot) {
    for (;;) {
        if (slot->len >= sizeof(slot->buf) - 1U) {
            /* Line exceeded cap without newline; reject and drop client. */
            static const char k_err[] = "ERR line_too_long\n";
            (void)kindled_write_all_nb(slot->fd, k_err, sizeof(k_err) - 1U,
                                       kindled_monotonic_ms() + 200U);
            kindled_close_slot(slot);
            return;
        }
        ssize_t r = read(slot->fd, slot->buf + slot->len, sizeof(slot->buf) - 1U - slot->len);
        if (r > 0) {
            slot->len += (size_t)r;
            slot->buf[slot->len] = '\0';

            char *nl = NULL;
            while ((nl = (char *)memchr(slot->buf, '\n', slot->len)) != NULL) {
                size_t line_len = (size_t)(nl - slot->buf);
                char line[KINDLED_LINE_CAP];
                memcpy(line, slot->buf, line_len);
                line[line_len] = '\0';
                while (line_len > 0 && (line[line_len - 1U] == '\r' ||
                                        line[line_len - 1U] == ' ' ||
                                        line[line_len - 1U] == '\t')) {
                    line[--line_len] = '\0';
                }
                size_t consumed = (size_t)(nl - slot->buf) + 1U;
                size_t rem = slot->len - consumed;
                if (rem > 0) {
                    memmove(slot->buf, slot->buf + consumed, rem);
                }
                slot->len = rem;
                slot->buf[slot->len] = '\0';

                kindled_handle_command(st, slots, slot->fd, line);
                if (g_kindled_stop) {
                    return;
                }
            }
            continue;
        }
        if (r == 0) {
            kindled_close_slot(slot);
            return;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            return;
        }
        kindled_close_slot(slot);
        return;
    }
}

static void kindled_usage(const char *prog) {
    fprintf(stderr,
            "Usage: %s [--socket <path|@name>] [--fb <path>] [--dbus-socket <path>]\n"
            "          [--dev-input <dir>] [--sysfs-input <dir>]\n",
            prog);
}

int main(int argc, char **argv) {
    struct kindled_state st;
    memset(&st, 0, sizeof(st));
    st.socket_path = KINDLED_DEFAULT_SOCKET;
    st.fb_path = KINDLED_DEFAULT_FB;
    st.dbus_socket = NULL;
    st.dbus_fd = -1;
    st.dbus_next_serial = 2U;
    st.dev_input_root = "/dev/input";
    st.sysfs_input_root = "/sys/class/input";
    st.start_ms = kindled_monotonic_ms();

    for (int i = 1; i < argc; ++i) {
        if (strcmp(argv[i], "--socket") == 0 && i + 1 < argc) {
            st.socket_path = argv[++i];
        } else if (strcmp(argv[i], "--fb") == 0 && i + 1 < argc) {
            st.fb_path = argv[++i];
        } else if (strcmp(argv[i], "--dbus-socket") == 0 && i + 1 < argc) {
            st.dbus_socket = argv[++i];
        } else if (strcmp(argv[i], "--dev-input") == 0 && i + 1 < argc) {
            st.dev_input_root = argv[++i];
        } else if (strcmp(argv[i], "--sysfs-input") == 0 && i + 1 < argc) {
            st.sysfs_input_root = argv[++i];
        } else if (strcmp(argv[i], "-h") == 0 || strcmp(argv[i], "--help") == 0) {
            kindled_usage(argv[0]);
            return 0;
        } else {
            fprintf(stderr, "kindled: unknown argument: %s\n", argv[i]);
            kindled_usage(argv[0]);
            return 2;
        }
    }

    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = kindled_signal_handler;
    sigemptyset(&sa.sa_mask);
    sigaction(SIGTERM, &sa, NULL);
    sigaction(SIGINT, &sa, NULL);
    sigaction(SIGHUP, &sa, NULL);
    signal(SIGPIPE, SIG_IGN);

    int listen_fd = kindled_bind_socket(st.socket_path, &st.is_abstract);
    if (listen_fd < 0) {
        fprintf(stderr, "kindled: failed to bind %s: %s\n", st.socket_path, strerror(errno));
        return 1;
    }

    /* Probe hardware topology once off the app startup critical path so
     * subsequent app launches read cached evdev + fb0 metadata in < 0.2 ms. */
    kindled_probe_input_devices(&st);
    (void)kindled_fb_save(&st);

    struct kindled_client_slot slots[KINDLED_MAX_CLIENTS];
    for (size_t i = 0; i < KINDLED_MAX_CLIENTS; ++i) {
        slots[i].fd = -1;
        slots[i].len = 0;
    }

    while (!g_kindled_stop) {
        struct pollfd pfds[1U + KINDLED_MAX_CLIENTS];
        size_t slot_map[1U + KINDLED_MAX_CLIENTS];
        nfds_t nfds = 0;

        pfds[nfds].fd = listen_fd;
        pfds[nfds].events = POLLIN;
        pfds[nfds].revents = 0;
        slot_map[nfds] = KINDLED_MAX_CLIENTS;
        nfds++;

        for (size_t i = 0; i < KINDLED_MAX_CLIENTS; ++i) {
            if (slots[i].fd >= 0) {
                pfds[nfds].fd = slots[i].fd;
                pfds[nfds].events = POLLIN;
                pfds[nfds].revents = 0;
                slot_map[nfds] = i;
                nfds++;
            }
        }

        int rc = poll(pfds, nfds, 250);
        if (rc < 0) {
            if (errno == EINTR) {
                continue;
            }
            break;
        }
        if (rc == 0) {
            continue;
        }

        if (pfds[0].revents & POLLIN) {
            for (;;) {
                int cfd = accept(listen_fd, NULL, NULL);
                if (cfd < 0) {
                    if (errno == EINTR) {
                        continue;
                    }
                    break;
                }
                if (!kindled_peer_authorized(cfd)) {
                    close(cfd);
                    continue;
                }
                if (!kindled_set_nonblock_cloexec(cfd)) {
                    close(cfd);
                    continue;
                }
                bool placed = false;
                for (size_t i = 0; i < KINDLED_MAX_CLIENTS; ++i) {
                    if (slots[i].fd < 0) {
                        slots[i].fd = cfd;
                        slots[i].len = 0;
                        st.total_clients += 1ULL;
                        placed = true;
                        break;
                    }
                }
                if (!placed) {
                    static const char k_busy[] = "ERR busy\n";
                    (void)kindled_write_all_nb(cfd, k_busy, sizeof(k_busy) - 1U,
                                               kindled_monotonic_ms() + 100U);
                    close(cfd);
                }
            }
        }

        for (nfds_t i = 1; i < nfds && !g_kindled_stop; ++i) {
            if (pfds[i].revents & (POLLIN | POLLHUP | POLLERR)) {
                size_t idx = slot_map[i];
                if (idx < KINDLED_MAX_CLIENTS && slots[idx].fd >= 0) {
                    kindled_service_client(&st, slots, &slots[idx]);
                }
            }
        }
    }

    for (size_t i = 0; i < KINDLED_MAX_CLIENTS; ++i) {
        kindled_close_slot(&slots[i]);
    }
    kindled_dbus_close(&st);
    close(listen_fd);
    if (!st.is_abstract && st.socket_path) {
        (void)unlink(st.socket_path);
    }
    return 0;
}
