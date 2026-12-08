#define _GNU_SOURCE
#include "kindle_dbus.h"

#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

enum {
    DBUS_MSG_METHOD_CALL = 1,
    DBUS_MSG_METHOD_RETURN = 2,
    DBUS_MSG_ERROR = 3,
    DBUS_MSG_SIGNAL = 4,
};

enum {
    DBUS_FIELD_PATH = 1,
    DBUS_FIELD_INTERFACE = 2,
    DBUS_FIELD_MEMBER = 3,
    DBUS_FIELD_ERROR_NAME = 4,
    DBUS_FIELD_REPLY_SERIAL = 5,
    DBUS_FIELD_DESTINATION = 6,
    DBUS_FIELD_SIGNATURE = 8,
};

struct dbus_msg_buf {
    unsigned char data[2048];
    size_t len;
    bool overflow;
};

struct dbus_frame {
    bool little_endian;
    uint8_t mtype;
    uint32_t reply_serial;
    char interface[KINDLE_DBUS_MAX_IDENT_BYTES];
    char member[KINDLE_DBUS_MAX_IDENT_BYTES];
    char error_name[KINDLE_DBUS_MAX_IDENT_BYTES];
    char body_sig[32];
    unsigned char *payload;
    const unsigned char *body;
    uint32_t body_len;
};

uint64_t kindle_dbus_monotonic_ms(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return UINT64_MAX;
    return (uint64_t)ts.tv_sec * 1000ULL + (uint64_t)(ts.tv_nsec / 1000000L);
}

static int remaining_ms(uint64_t deadline_ms) {
    uint64_t now = kindle_dbus_monotonic_ms();
    if (now == UINT64_MAX || now >= deadline_ms) return 0;
    uint64_t diff = deadline_ms - now;
    return diff > (uint64_t)INT_MAX ? INT_MAX : (int)diff;
}

static uint32_t decode_u32(const unsigned char *p, bool le) {
    if (le) {
        return (uint32_t)p[0] | ((uint32_t)p[1] << 8) |
               ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
    }
    return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) |
           ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}

static bool valid_utf8(const unsigned char *s, size_t len) {
    size_t i = 0;
    while (i < len) {
        unsigned char c = s[i];
        if (c < 0x80) {
            i += 1;
        } else if ((c & 0xE0) == 0xC0) {
            if (i + 1 >= len || (s[i + 1] & 0xC0) != 0x80) return false;
            unsigned cp = ((unsigned)(c & 0x1F) << 6) | (unsigned)(s[i + 1] & 0x3F);
            if (cp < 0x80) return false;
            i += 2;
        } else if ((c & 0xF0) == 0xE0) {
            if (i + 2 >= len || (s[i + 1] & 0xC0) != 0x80 || (s[i + 2] & 0xC0) != 0x80) return false;
            unsigned cp = ((unsigned)(c & 0x0F) << 12) | ((unsigned)(s[i + 1] & 0x3F) << 6) |
                          (unsigned)(s[i + 2] & 0x3F);
            if (cp < 0x800 || (cp >= 0xD800 && cp <= 0xDFFF)) return false;
            i += 3;
        } else if ((c & 0xF8) == 0xF0) {
            if (i + 3 >= len || (s[i + 1] & 0xC0) != 0x80 ||
                (s[i + 2] & 0xC0) != 0x80 || (s[i + 3] & 0xC0) != 0x80) return false;
            unsigned cp = ((unsigned)(c & 0x07) << 18) | ((unsigned)(s[i + 1] & 0x3F) << 12) |
                          ((unsigned)(s[i + 2] & 0x3F) << 6) | (unsigned)(s[i + 3] & 0x3F);
            if (cp < 0x10000 || cp > 0x10FFFF) return false;
            i += 4;
        } else {
            return false;
        }
    }
    return true;
}

static bool is_ascii_ws(unsigned char c) {
    return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\x0c';
}

static int hex_nibble(unsigned char c) {
    if (c >= '0' && c <= '9') return (int)(c - '0');
    if (c >= 'a' && c <= 'f') return (int)(c - 'a' + 10);
    if (c >= 'A' && c <= 'F') return (int)(c - 'A' + 10);
    return -1;
}

static bool percent_decode_span(const char *raw, size_t raw_len, char *out, size_t out_cap) {
    if (!raw || !out || out_cap == 0) return false;
    size_t out_len = 0;
    size_t i = 0;
    while (i < raw_len) {
        unsigned char byte;
        if (raw[i] == '%') {
            if (i + 2 >= raw_len) return false;
            int hi = hex_nibble((unsigned char)raw[i + 1]);
            int lo = hex_nibble((unsigned char)raw[i + 2]);
            if (hi < 0 || lo < 0) return false;
            byte = (unsigned char)((hi << 4) | lo);
            i += 3;
        } else {
            byte = (unsigned char)raw[i++];
        }
        if (byte == 0) return false;
        if (out_len + 1 >= out_cap) return false;
        out[out_len++] = (char)byte;
    }
    if (!valid_utf8((const unsigned char *)out, out_len)) return false;
    out[out_len] = '\0';
    return true;
}

bool kindle_dbus_parse_unix_address(const char *address, char *out, size_t out_cap) {
    if (!address || !out || out_cap == 0) return false;
    const char *semi = strchr(address, ';');
    size_t first_len = semi ? (size_t)(semi - address) : strlen(address);
    if (first_len < 5U || strncmp(address, "unix:", 5U) != 0) return false;

    const char *cur = address + 5U;
    const char *end = address + first_len;
    while (cur <= end) {
        const char *comma = (const char *)memchr(cur, ',', (size_t)(end - cur));
        const char *pair_end = comma ? comma : end;
        size_t pair_len = (size_t)(pair_end - cur);
        if (pair_len >= 5U && strncmp(cur, "path=", 5U) == 0) {
            const char *raw_path = cur + 5U;
            size_t raw_len = pair_len - 5U;
            if (raw_len == 0) return false;
            if (!percent_decode_span(raw_path, raw_len, out, out_cap)) return false;
            if (out[0] != '/') {
                out[0] = '\0';
                return false;
            }
            return true;
        }
        if (!comma) break;
        cur = comma + 1;
    }
    return false;
}

bool kindle_dbus_resolve_socket_path(char *out, size_t out_cap) {
    if (!out || out_cap == 0) return false;
    const char *env = getenv("DBUS_SYSTEM_BUS_ADDRESS");
    if (!env || !*env) {
        size_t def_len = strlen(KINDLE_DBUS_DEFAULT_SOCKET);
        if (def_len + 1 > out_cap) return false;
        memcpy(out, KINDLE_DBUS_DEFAULT_SOCKET, def_len + 1);
        return true;
    }
    return kindle_dbus_parse_unix_address(env, out, out_cap);
}

static bool dbus_write_all(int fd, const void *buf, size_t len, uint64_t deadline_ms) {
    const unsigned char *p = (const unsigned char *)buf;
#ifdef MSG_NOSIGNAL
    const int send_flags = MSG_NOSIGNAL | MSG_DONTWAIT;
#else
    const int send_flags = MSG_DONTWAIT;
#endif
    while (len > 0) {
        ssize_t n = send(fd, p, len, send_flags);
        if (n > 0) {
            p += (size_t)n;
            len -= (size_t)n;
            continue;
        }
        if (n < 0 && errno == EINTR) continue;
        if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            int timeout = remaining_ms(deadline_ms);
            if (timeout <= 0) return false;
            struct pollfd pfd = {.fd = fd, .events = POLLOUT};
            int pr = poll(&pfd, 1, timeout);
            if (pr < 0 && errno == EINTR) continue;
            if (pr <= 0) return false;
            continue;
        }
        return false;
    }
    return true;
}

static bool dbus_fill_read_buf(struct kindle_dbus_client *c, uint64_t deadline_ms) {
    if (c->read_pos < c->read_len) return true;
    c->read_pos = 0;
    c->read_len = 0;
    for (;;) {
        ssize_t n = read(c->fd, c->read_buf, sizeof(c->read_buf));
        if (n > 0) {
            c->read_len = (size_t)n;
            return true;
        }
        if (n == 0) return false;
        if (errno == EINTR) continue;
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            int timeout = remaining_ms(deadline_ms);
            if (timeout <= 0) return false;
            struct pollfd pfd = {.fd = c->fd, .events = POLLIN};
            int pr = poll(&pfd, 1, timeout);
            if (pr < 0 && errno == EINTR) continue;
            if (pr <= 0) return false;
            continue;
        }
        return false;
    }
}

static bool dbus_read_exact(struct kindle_dbus_client *c,
                            void *buf,
                            size_t len,
                            uint64_t deadline_ms) {
    unsigned char *p = (unsigned char *)buf;
    while (len > 0) {
        size_t avail = c->read_len - c->read_pos;
        if (avail > 0) {
            size_t take = avail < len ? avail : len;
            memcpy(p, c->read_buf + c->read_pos, take);
            c->read_pos += take;
            p += take;
            len -= take;
            continue;
        }
        if (len >= sizeof(c->read_buf)) {
            c->read_pos = 0;
            c->read_len = 0;
            ssize_t n = read(c->fd, p, len);
            if (n > 0) {
                p += (size_t)n;
                len -= (size_t)n;
                continue;
            }
            if (n == 0) return false;
            if (errno == EINTR) continue;
            if (errno == EAGAIN || errno == EWOULDBLOCK) {
                int timeout = remaining_ms(deadline_ms);
                if (timeout <= 0) return false;
                struct pollfd pfd = {.fd = c->fd, .events = POLLIN};
                int pr = poll(&pfd, 1, timeout);
                if (pr < 0 && errno == EINTR) continue;
                if (pr <= 0) return false;
                continue;
            }
            return false;
        }
        if (!dbus_fill_read_buf(c, deadline_ms)) return false;
    }
    return true;
}

static bool dbus_read_line_crlf(struct kindle_dbus_client *c,
                                char *buf,
                                size_t cap,
                                uint64_t deadline_ms) {
    size_t used = 0;
    while (used + 1 < cap) {
        if (c->read_pos >= c->read_len) {
            if (!dbus_fill_read_buf(c, deadline_ms)) return false;
        }
        while (c->read_pos < c->read_len && used + 1 < cap) {
            char ch = (char)c->read_buf[c->read_pos++];
            buf[used++] = ch;
            if (used >= 2 && buf[used - 2] == '\r' && buf[used - 1] == '\n') {
                buf[used] = '\0';
                return true;
            }
        }
    }
    return false;
}

static void dmb_align(struct dbus_msg_buf *m, size_t align) {
    while ((m->len % align) != 0) {
        if (m->len >= sizeof(m->data)) {
            m->overflow = true;
            return;
        }
        m->data[m->len++] = 0;
    }
}

static void dmb_u8(struct dbus_msg_buf *m, uint8_t v) {
    if (m->len >= sizeof(m->data)) {
        m->overflow = true;
        return;
    }
    m->data[m->len++] = v;
}

static void dmb_u32(struct dbus_msg_buf *m, uint32_t v) {
    dmb_align(m, 4);
    if (m->overflow || sizeof(m->data) - m->len < 4) {
        m->overflow = true;
        return;
    }
    m->data[m->len++] = (unsigned char)(v & 0xFFU);
    m->data[m->len++] = (unsigned char)((v >> 8) & 0xFFU);
    m->data[m->len++] = (unsigned char)((v >> 16) & 0xFFU);
    m->data[m->len++] = (unsigned char)((v >> 24) & 0xFFU);
}

static void dmb_str(struct dbus_msg_buf *m, const char *s) {
    size_t n = strlen(s);
    dmb_u32(m, (uint32_t)n);
    if (m->overflow || sizeof(m->data) - m->len < n + 1) {
        m->overflow = true;
        return;
    }
    memcpy(m->data + m->len, s, n + 1);
    m->len += n + 1;
}

static void dmb_hdr_str_field(struct dbus_msg_buf *m, uint8_t code, char sig, const char *val) {
    dmb_align(m, 8);
    dmb_u8(m, code);
    dmb_u8(m, 1);
    dmb_u8(m, (uint8_t)sig);
    dmb_u8(m, 0);
    dmb_str(m, val);
}

static void dmb_hdr_sig_field(struct dbus_msg_buf *m, const char *sig_str) {
    size_t n = strlen(sig_str);
    if (n > 255) {
        m->overflow = true;
        return;
    }
    dmb_align(m, 8);
    dmb_u8(m, DBUS_FIELD_SIGNATURE);
    dmb_u8(m, 1);
    dmb_u8(m, 'g');
    dmb_u8(m, 0);
    dmb_u8(m, (uint8_t)n);
    if (m->overflow || sizeof(m->data) - m->len < n + 1) {
        m->overflow = true;
        return;
    }
    memcpy(m->data + m->len, sig_str, n + 1);
    m->len += n + 1;
}

static bool dbus_encode_call(struct dbus_msg_buf *m,
                             uint32_t serial,
                             const char *dest,
                             const char *path,
                             const char *iface,
                             const char *member,
                             const char *opt_string_arg) {
    m->len = 0;
    m->overflow = false;
    dmb_u8(m, 'l');
    dmb_u8(m, DBUS_MSG_METHOD_CALL);
    dmb_u8(m, 0);
    dmb_u8(m, 1);
    size_t body_len_pos = m->len;
    dmb_u32(m, 0);
    dmb_u32(m, serial);
    size_t arr_len_pos = m->len;
    dmb_u32(m, 0);
    size_t arr_start = m->len;
    dmb_hdr_str_field(m, DBUS_FIELD_PATH, 'o', path);
    dmb_hdr_str_field(m, DBUS_FIELD_INTERFACE, 's', iface);
    dmb_hdr_str_field(m, DBUS_FIELD_MEMBER, 's', member);
    dmb_hdr_str_field(m, DBUS_FIELD_DESTINATION, 's', dest);
    if (opt_string_arg) {
        dmb_hdr_sig_field(m, "s");
    }
    if (m->overflow) return false;
    uint32_t arr_len = (uint32_t)(m->len - arr_start);
    m->data[arr_len_pos + 0] = (unsigned char)(arr_len & 0xFFU);
    m->data[arr_len_pos + 1] = (unsigned char)((arr_len >> 8) & 0xFFU);
    m->data[arr_len_pos + 2] = (unsigned char)((arr_len >> 16) & 0xFFU);
    m->data[arr_len_pos + 3] = (unsigned char)((arr_len >> 24) & 0xFFU);
    dmb_align(m, 8);
    if (opt_string_arg) {
        size_t body_start = m->len;
        dmb_str(m, opt_string_arg);
        if (m->overflow) return false;
        uint32_t body_len = (uint32_t)(m->len - body_start);
        m->data[body_len_pos + 0] = (unsigned char)(body_len & 0xFFU);
        m->data[body_len_pos + 1] = (unsigned char)((body_len >> 8) & 0xFFU);
        m->data[body_len_pos + 2] = (unsigned char)((body_len >> 16) & 0xFFU);
        m->data[body_len_pos + 3] = (unsigned char)((body_len >> 24) & 0xFFU);
    }
    return !m->overflow;
}

static bool dbus_encode_call_int32(struct dbus_msg_buf *m,
                                   uint32_t serial,
                                   const char *dest,
                                   const char *path,
                                   const char *iface,
                                   const char *member,
                                   int32_t arg_value) {
    m->len = 0;
    m->overflow = false;
    dmb_u8(m, 'l');
    dmb_u8(m, DBUS_MSG_METHOD_CALL);
    dmb_u8(m, 0);
    dmb_u8(m, 1);
    size_t body_len_pos = m->len;
    dmb_u32(m, 0);
    dmb_u32(m, serial);
    size_t arr_len_pos = m->len;
    dmb_u32(m, 0);
    size_t arr_start = m->len;
    dmb_hdr_str_field(m, DBUS_FIELD_PATH, 'o', path);
    dmb_hdr_str_field(m, DBUS_FIELD_INTERFACE, 's', iface);
    dmb_hdr_str_field(m, DBUS_FIELD_MEMBER, 's', member);
    dmb_hdr_str_field(m, DBUS_FIELD_DESTINATION, 's', dest);
    dmb_hdr_sig_field(m, "i");
    if (m->overflow) return false;
    uint32_t arr_len = (uint32_t)(m->len - arr_start);
    m->data[arr_len_pos + 0] = (unsigned char)(arr_len & 0xFFU);
    m->data[arr_len_pos + 1] = (unsigned char)((arr_len >> 8) & 0xFFU);
    m->data[arr_len_pos + 2] = (unsigned char)((arr_len >> 16) & 0xFFU);
    m->data[arr_len_pos + 3] = (unsigned char)((arr_len >> 24) & 0xFFU);
    dmb_align(m, 8);
    size_t body_start = m->len;
    dmb_u32(m, (uint32_t)arg_value);
    if (m->overflow) return false;
    uint32_t body_len = (uint32_t)(m->len - body_start);
    m->data[body_len_pos + 0] = (unsigned char)(body_len & 0xFFU);
    m->data[body_len_pos + 1] = (unsigned char)((body_len >> 8) & 0xFFU);
    m->data[body_len_pos + 2] = (unsigned char)((body_len >> 16) & 0xFFU);
    m->data[body_len_pos + 3] = (unsigned char)((body_len >> 24) & 0xFFU);
    return !m->overflow;
}

static uint32_t next_serial(struct kindle_dbus_client *c) {
    uint32_t s = ++c->next_serial;
    if (s == 0) s = ++c->next_serial;
    return s;
}

static void copy_bounded(char *dst, size_t cap, const unsigned char *src, size_t len) {
    if (cap == 0) return;
    size_t take = len < cap - 1 ? len : cap - 1;
    memcpy(dst, src, take);
    dst[take] = '\0';
}

static bool dbus_read_frame(struct kindle_dbus_client *c,
                            uint64_t deadline_ms,
                            struct dbus_frame *out) {
    memset(out, 0, sizeof(*out));
    unsigned char hdr[16];
    if (!dbus_read_exact(c, hdr, sizeof(hdr), deadline_ms)) return false;
    if ((hdr[0] != 'l' && hdr[0] != 'B') || hdr[3] != 1) return false;
    bool le = (hdr[0] == 'l');
    uint8_t mtype = hdr[1];
    uint32_t body_len = decode_u32(hdr + 4, le);
    uint32_t fields_len = decode_u32(hdr + 12, le);
    if (fields_len > KINDLE_DBUS_MAX_FRAME_BYTES || body_len > KINDLE_DBUS_MAX_FRAME_BYTES) {
        return false;
    }
    size_t fields_padded = ((size_t)fields_len + 7U) & ~7U;
    size_t total_payload = fields_padded + (size_t)body_len;
    unsigned char *payload = (unsigned char *)malloc(total_payload + 1);
    if (!payload) return false;
    if (total_payload > 0 && !dbus_read_exact(c, payload, total_payload, deadline_ms)) {
        free(payload);
        return false;
    }

    size_t pos = 0;
    while (pos < fields_len) {
        pos = (pos + 7U) & ~7U;
        if (pos + 3 > fields_len) break;
        uint8_t code = payload[pos++];
        uint8_t siglen = payload[pos++];
        if (siglen == 0 || pos + siglen + 1 > fields_len) break;
        char vsig = (char)payload[pos];
        pos += (size_t)siglen + 1;
        if (vsig == 'u') {
            pos = (pos + 3U) & ~3U;
            if (pos + 4 > fields_len) break;
            uint32_t v = decode_u32(payload + pos, le);
            pos += 4;
            if (code == DBUS_FIELD_REPLY_SERIAL) out->reply_serial = v;
        } else if (vsig == 's' || vsig == 'o') {
            pos = (pos + 3U) & ~3U;
            if (pos + 4 > fields_len) break;
            uint32_t sl = decode_u32(payload + pos, le);
            pos += 4;
            if (sl >= fields_len - pos) break;
            if (code == DBUS_FIELD_INTERFACE) {
                copy_bounded(out->interface, sizeof(out->interface), payload + pos, sl);
            } else if (code == DBUS_FIELD_MEMBER) {
                copy_bounded(out->member, sizeof(out->member), payload + pos, sl);
            } else if (code == DBUS_FIELD_ERROR_NAME) {
                copy_bounded(out->error_name, sizeof(out->error_name), payload + pos, sl);
            }
            pos += (size_t)sl + 1;
        } else if (vsig == 'g') {
            if (pos >= fields_len) break;
            uint8_t sl = payload[pos++];
            if ((size_t)sl >= fields_len - pos) break;
            if (code == DBUS_FIELD_SIGNATURE) {
                copy_bounded(out->body_sig, sizeof(out->body_sig), payload + pos, sl);
            }
            pos += (size_t)sl + 1;
        } else {
            break;
        }
    }

    out->little_endian = le;
    out->mtype = mtype;
    out->payload = payload;
    out->body = payload + fields_padded;
    out->body_len = body_len;
    return true;
}

static void frame_to_signal(const struct dbus_frame *f, struct kindle_dbus_signal *sig) {
    memset(sig, 0, sizeof(*sig));
    memcpy(sig->interface, f->interface, sizeof(sig->interface));
    memcpy(sig->member, f->member, sizeof(sig->member));
    memcpy(sig->body_sig, f->body_sig, sizeof(sig->body_sig));
    if (f->body_sig[0] == 's' && f->body_len >= 5) {
        uint32_t slen = decode_u32(f->body, f->little_endian);
        if (slen < f->body_len - 4 && f->body[4 + slen] == '\0' &&
            slen <= KINDLE_DBUS_MAX_VALUE_BYTES &&
            valid_utf8(f->body + 4, slen)) {
            memcpy(sig->string_arg, f->body + 4, slen);
            sig->string_arg[slen] = '\0';
            sig->has_string_arg = true;
        }
    } else if ((f->body_sig[0] == 'i' || f->body_sig[0] == 'u') && f->body_len >= 4) {
        sig->int_arg = (int32_t)decode_u32(f->body, f->little_endian);
        sig->has_int_arg = true;
    }
}

static void enqueue_signal_frame(struct kindle_dbus_client *c, const struct dbus_frame *f) {
    if (f->mtype != DBUS_MSG_SIGNAL) return;
    if (c->sig_count >= KINDLE_DBUS_SIGNAL_QUEUE_CAP) {
        /* Drop oldest when saturated so latest power/lifecycle events survive. */
        c->sig_head = (c->sig_head + 1U) % KINDLE_DBUS_SIGNAL_QUEUE_CAP;
        c->sig_count--;
    }
    size_t idx = (c->sig_head + c->sig_count) % KINDLE_DBUS_SIGNAL_QUEUE_CAP;
    frame_to_signal(f, &c->sig_queue[idx]);
    c->sig_count++;
}

static bool extract_string_body(const struct dbus_frame *f,
                                bool expect_lipc_status,
                                char *out_str,
                                size_t out_cap,
                                size_t *out_len) {
    if (f->mtype != DBUS_MSG_METHOD_RETURN) return false;
    if (expect_lipc_status) {
        if ((strcmp(f->body_sig, "us") == 0 || strcmp(f->body_sig, "is") == 0) && f->body_len >= 9) {
            uint32_t st = decode_u32(f->body, f->little_endian);
            uint32_t slen = decode_u32(f->body + 4, f->little_endian);
            if (st == 0 && slen < f->body_len - 8 && f->body[8 + slen] == '\0' && slen < out_cap) {
                memcpy(out_str, f->body + 8, slen);
                out_str[slen] = '\0';
                if (out_len) *out_len = slen;
                return true;
            }
        }
        return false;
    }
    if (strcmp(f->body_sig, "s") == 0 && f->body_len >= 5) {
        uint32_t slen = decode_u32(f->body, f->little_endian);
        if (slen < f->body_len - 4 && f->body[4 + slen] == '\0' && slen < out_cap) {
            memcpy(out_str, f->body + 4, slen);
            out_str[slen] = '\0';
            if (out_len) *out_len = slen;
            return true;
        }
    }
    return false;
}

static bool normalize_value(const char *raw,
                            size_t len,
                            bool trim,
                            size_t max_len,
                            char out[KINDLE_DBUS_MAX_VALUE_BYTES + 1],
                            size_t *out_len) {
    if (max_len == 0 || max_len > KINDLE_DBUS_MAX_VALUE_BYTES) {
        max_len = KINDLE_DBUS_MAX_VALUE_BYTES;
    }
    if (len > max_len || !valid_utf8((const unsigned char *)raw, len)) return false;
    const char *start = raw;
    size_t span = len;
    if (trim) {
        while (span > 0 && is_ascii_ws((unsigned char)*start)) {
            start++;
            span--;
        }
        while (span > 0 && is_ascii_ws((unsigned char)start[span - 1])) {
            span--;
        }
    }
    memcpy(out, start, span);
    out[span] = '\0';
    *out_len = span;
    return true;
}

static bool dbus_connect_and_sasl(struct kindle_dbus_client *client,
                                  const char *socket_path,
                                  uint64_t deadline_ms) {
    if (!client) return false;
    memset(client, 0, sizeof(*client));
    client->fd = -1;

    char resolved[256];
    if (!socket_path || !*socket_path) {
        if (!kindle_dbus_resolve_socket_path(resolved, sizeof(resolved))) return false;
        socket_path = resolved;
    }

#ifdef SOCK_CLOEXEC
    int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
#else
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd >= 0 && fcntl(fd, F_SETFD, FD_CLOEXEC) != 0) {
        close(fd);
        return false;
    }
#endif
    if (fd < 0) return false;
#if defined(SO_NOSIGPIPE) && !defined(MSG_NOSIGNAL)
    {
        int one = 1;
        (void)setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one));
    }
#endif

    struct sockaddr_un sa;
    memset(&sa, 0, sizeof(sa));
    sa.sun_family = AF_UNIX;
    socklen_t sa_len = 0;
    if (socket_path[0] == '@') {
#if defined(__linux__)
        const char *abs_name = socket_path + 1;
        size_t abs_len = strlen(abs_name);
        if (abs_len == 0 || abs_len >= sizeof(sa.sun_path)) {
            close(fd);
            return false;
        }
        sa.sun_path[0] = '\0';
        memcpy(sa.sun_path + 1, abs_name, abs_len);
        sa_len = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + 1U + abs_len);
#else
        close(fd);
        return false;
#endif
    } else {
        size_t path_len = strlen(socket_path);
        if (path_len == 0 || path_len >= sizeof(sa.sun_path)) {
            close(fd);
            return false;
        }
        memcpy(sa.sun_path, socket_path, path_len + 1U);
        sa_len = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + path_len + 1U);
    }

    if (connect(fd, (struct sockaddr *)&sa, sa_len) != 0) {
        close(fd);
        return false;
    }

    int fl = fcntl(fd, F_GETFL, 0);
    if (fl < 0 || fcntl(fd, F_SETFL, fl | O_NONBLOCK) != 0) {
        close(fd);
        return false;
    }
    client->fd = fd;

    char uid_dec[32], auth[128];
    int uid_len = snprintf(uid_dec, sizeof(uid_dec), "%u", (unsigned)geteuid());
    if (uid_len <= 0 || (size_t)uid_len >= sizeof(uid_dec)) {
        kindle_dbus_close(client);
        return false;
    }
    size_t pos = 0;
    auth[pos++] = '\0';
    memcpy(auth + pos, "AUTH EXTERNAL ", 14);
    pos += 14;
    for (int i = 0; i < uid_len; ++i) {
        int w = snprintf(auth + pos, sizeof(auth) - pos, "%02x", (unsigned char)uid_dec[i]);
        if (w != 2) {
            kindle_dbus_close(client);
            return false;
        }
        pos += 2;
    }
    if (sizeof(auth) - pos < 2) {
        kindle_dbus_close(client);
        return false;
    }
    auth[pos++] = '\r';
    auth[pos++] = '\n';

    char line[256];
    if (!dbus_write_all(client->fd, auth, pos, deadline_ms) ||
        !dbus_read_line_crlf(client, line, sizeof(line), deadline_ms) ||
        strncmp(line, "OK ", 3) != 0) {
        kindle_dbus_close(client);
        return false;
    }
    return true;
}

bool kindle_dbus_connect_p2p(struct kindle_dbus_client *client,
                             const char *socket_path,
                             uint64_t deadline_ms) {
    if (!dbus_connect_and_sasl(client, socket_path, deadline_ms)) return false;
    if (!dbus_write_all(client->fd, "BEGIN\r\n", 7, deadline_ms)) {
        kindle_dbus_close(client);
        return false;
    }
    return true;
}

bool kindle_dbus_connect(struct kindle_dbus_client *client,
                         const char *socket_path,
                         uint64_t deadline_ms) {
    if (!dbus_connect_and_sasl(client, socket_path, deadline_ms)) return false;

    uint32_t hello_serial = next_serial(client);
    struct dbus_msg_buf hello;
    if (!dbus_encode_call(&hello, hello_serial, "org.freedesktop.DBus",
                          "/org/freedesktop/DBus", "org.freedesktop.DBus", "Hello", NULL)) {
        kindle_dbus_close(client);
        return false;
    }
    unsigned char begin_and_hello[7 + sizeof(hello.data)];
    memcpy(begin_and_hello, "BEGIN\r\n", 7);
    memcpy(begin_and_hello + 7, hello.data, hello.len);
    if (!dbus_write_all(client->fd, begin_and_hello, 7 + hello.len, deadline_ms)) {
        kindle_dbus_close(client);
        return false;
    }

    for (;;) {
        struct dbus_frame f;
        if (!dbus_read_frame(client, deadline_ms, &f)) {
            kindle_dbus_close(client);
            return false;
        }
        if (f.mtype == DBUS_MSG_SIGNAL) {
            enqueue_signal_frame(client, &f);
            free(f.payload);
            continue;
        }
        if ((f.mtype == DBUS_MSG_METHOD_RETURN || f.mtype == DBUS_MSG_ERROR) &&
            f.reply_serial == hello_serial) {
            char unique_name[128];
            bool ok = extract_string_body(&f, false, unique_name, sizeof(unique_name), NULL);
            free(f.payload);
            if (!ok) {
                kindle_dbus_close(client);
                return false;
            }
            return true;
        }
        free(f.payload);
    }
}

void kindle_dbus_close(struct kindle_dbus_client *client) {
    if (!client) return;
    if (client->fd >= 0) close(client->fd);
    memset(client, 0, sizeof(*client));
    client->fd = -1;
}

bool kindle_dbus_lipc_query_batch(struct kindle_dbus_client *client,
                                  struct kindle_lipc_query *items,
                                  size_t count,
                                  uint64_t deadline_ms) {
    if (!client || client->fd < 0 || !items || count == 0 || count > KINDLE_DBUS_MAX_BATCH) {
        return false;
    }

    uint32_t serials[KINDLE_DBUS_MAX_BATCH];
    bool done[KINDLE_DBUS_MAX_BATCH];
    unsigned char batch_buf[KINDLE_DBUS_MAX_BATCH * sizeof(((struct dbus_msg_buf *)0)->data)];
    size_t batch_len = 0;

    for (size_t i = 0; i < count; ++i) {
        items[i].ok = false;
        items[i].value[0] = '\0';
        items[i].value_len = 0;
        done[i] = false;
        serials[i] = next_serial(client);

        char member[160];
        int mn = snprintf(member, sizeof(member), "get%sStr", items[i].property);
        if (mn <= 0 || (size_t)mn >= sizeof(member)) return false;

        struct dbus_msg_buf m;
        if (!dbus_encode_call(&m, serials[i], items[i].service, "/default",
                              items[i].service, member, NULL)) {
            return false;
        }
        if (batch_len + m.len > sizeof(batch_buf)) return false;
        memcpy(batch_buf + batch_len, m.data, m.len);
        batch_len += m.len;
    }

    if (!dbus_write_all(client->fd, batch_buf, batch_len, deadline_ms)) return false;

    for (;;) {
        size_t pending_req = 0;
        uint64_t opt_deadline = 0;
        bool any_pending = false;
        for (size_t i = 0; i < count; ++i) {
            if (done[i]) continue;
            any_pending = true;
            if (!items[i].optional) {
                pending_req++;
            } else {
                uint64_t dl = items[i].item_deadline_ms != 0 ? items[i].item_deadline_ms : deadline_ms;
                if (dl > opt_deadline) opt_deadline = dl;
            }
        }
        if (!any_pending) break;

        uint64_t wait_dl = (pending_req > 0) ? deadline_ms : opt_deadline;
        if (remaining_ms(wait_dl) <= 0) {
            return pending_req == 0;
        }

        struct dbus_frame f;
        if (!dbus_read_frame(client, wait_dl, &f)) {
            return pending_req == 0;
        }
        if (f.mtype == DBUS_MSG_SIGNAL) {
            enqueue_signal_frame(client, &f);
            free(f.payload);
            continue;
        }
        if (f.mtype == DBUS_MSG_METHOD_RETURN || f.mtype == DBUS_MSG_ERROR) {
            for (size_t i = 0; i < count; ++i) {
                if (!done[i] && serials[i] == f.reply_serial) {
                    done[i] = true;
                    uint64_t eff_deadline = items[i].item_deadline_ms != 0
                                                ? items[i].item_deadline_ms
                                                : deadline_ms;
                    uint64_t now = kindle_dbus_monotonic_ms();
                    if (now != UINT64_MAX && now < eff_deadline) {
                        char raw[KINDLE_DBUS_MAX_VALUE_BYTES + 2];
                        size_t raw_len = 0;
                        if (extract_string_body(&f, true, raw, sizeof(raw), &raw_len)) {
                            items[i].ok = normalize_value(raw, raw_len, items[i].trim,
                                                          items[i].max_len,
                                                          items[i].value, &items[i].value_len);
                        }
                    }
                    if (!items[i].ok && !items[i].optional) {
                        free(f.payload);
                        return false;
                    }
                    break;
                }
            }
        }
        free(f.payload);
    }

    for (size_t i = 0; i < count; ++i) {
        if (!items[i].optional && !items[i].ok) return false;
    }
    return true;
}

bool kindle_dbus_lipc_get_string(struct kindle_dbus_client *client,
                                 const char *service,
                                 const char *property,
                                 bool trim,
                                 uint64_t deadline_ms,
                                 char *out,
                                 size_t out_cap,
                                 size_t *out_len) {
    if (!out || out_cap == 0) return false;
    struct kindle_lipc_query q;
    memset(&q, 0, sizeof(q));
    q.service = service;
    q.property = property;
    q.trim = trim;
    q.optional = false;
    q.max_len = out_cap - 1;
    if (!kindle_dbus_lipc_query_batch(client, &q, 1, deadline_ms) || !q.ok) return false;
    if (q.value_len >= out_cap) return false;
    memcpy(out, q.value, q.value_len + 1);
    if (out_len) *out_len = q.value_len;
    return true;
}

bool kindle_dbus_lipc_get_int(struct kindle_dbus_client *client,
                              const char *service,
                              const char *property,
                              uint64_t deadline_ms,
                              int32_t *out_value) {
    if (!client || client->fd < 0 || !service || !property || !out_value) return false;
    char member[160];
    int mn = snprintf(member, sizeof(member), "get%sInt", property);
    if (mn <= 0 || (size_t)mn >= sizeof(member)) return false;

    uint32_t serial = next_serial(client);
    struct dbus_msg_buf m;
    if (!dbus_encode_call(&m, serial, service, "/default", service, member, NULL)) return false;
    if (!dbus_write_all(client->fd, m.data, m.len, deadline_ms)) return false;

    for (;;) {
        struct dbus_frame f;
        if (!dbus_read_frame(client, deadline_ms, &f)) return false;
        if (f.mtype == DBUS_MSG_SIGNAL) {
            enqueue_signal_frame(client, &f);
            free(f.payload);
            continue;
        }
        if ((f.mtype == DBUS_MSG_METHOD_RETURN || f.mtype == DBUS_MSG_ERROR) &&
            f.reply_serial == serial) {
            bool ok = false;
            if (f.mtype == DBUS_MSG_METHOD_RETURN &&
                (strcmp(f.body_sig, "ui") == 0 || strcmp(f.body_sig, "ii") == 0) &&
                f.body_len >= 8) {
                uint32_t st = decode_u32(f.body, f.little_endian);
                if (st == 0) {
                    *out_value = (int32_t)decode_u32(f.body + 4, f.little_endian);
                    ok = true;
                }
            }
            free(f.payload);
            return ok;
        }
        free(f.payload);
    }
}

bool kindle_dbus_lipc_set_int(struct kindle_dbus_client *client,
                              const char *service,
                              const char *property,
                              int32_t value,
                              uint64_t deadline_ms) {
    if (!client || client->fd < 0 || !service || !property) return false;
    char member[160];
    int mn = snprintf(member, sizeof(member), "set%sInt", property);
    if (mn <= 0 || (size_t)mn >= sizeof(member)) return false;

    uint32_t serial = next_serial(client);
    struct dbus_msg_buf m;
    if (!dbus_encode_call_int32(&m, serial, service, "/default", service, member, value)) {
        return false;
    }
    if (!dbus_write_all(client->fd, m.data, m.len, deadline_ms)) return false;

    for (;;) {
        struct dbus_frame f;
        if (!dbus_read_frame(client, deadline_ms, &f)) return false;
        if (f.mtype == DBUS_MSG_SIGNAL) {
            enqueue_signal_frame(client, &f);
            free(f.payload);
            continue;
        }
        if ((f.mtype == DBUS_MSG_METHOD_RETURN || f.mtype == DBUS_MSG_ERROR) &&
            f.reply_serial == serial) {
            bool ok = false;
            if (f.mtype == DBUS_MSG_METHOD_RETURN &&
                (strcmp(f.body_sig, "u") == 0 || strcmp(f.body_sig, "i") == 0) &&
                f.body_len >= 4) {
                uint32_t st = decode_u32(f.body, f.little_endian);
                ok = (st == 0);
            }
            free(f.payload);
            return ok;
        }
        free(f.payload);
    }
}

bool kindle_dbus_add_match_batch(struct kindle_dbus_client *client,
                                 const char *const *rules,
                                 size_t count,
                                 uint64_t deadline_ms) {
    if (!client || client->fd < 0 || !rules || count == 0 || count > KINDLE_DBUS_MAX_BATCH) {
        return false;
    }

    uint32_t serials[KINDLE_DBUS_MAX_BATCH];
    bool done[KINDLE_DBUS_MAX_BATCH];
    bool ok[KINDLE_DBUS_MAX_BATCH];
    unsigned char batch_buf[KINDLE_DBUS_MAX_BATCH * sizeof(((struct dbus_msg_buf *)0)->data)];
    size_t batch_len = 0;

    for (size_t i = 0; i < count; ++i) {
        if (!rules[i]) return false;
        done[i] = false;
        ok[i] = false;
        serials[i] = next_serial(client);
        struct dbus_msg_buf m;
        if (!dbus_encode_call(&m, serials[i], "org.freedesktop.DBus",
                              "/org/freedesktop/DBus", "org.freedesktop.DBus",
                              "AddMatch", rules[i])) {
            return false;
        }
        if (batch_len + m.len > sizeof(batch_buf)) return false;
        memcpy(batch_buf + batch_len, m.data, m.len);
        batch_len += m.len;
    }

    if (!dbus_write_all(client->fd, batch_buf, batch_len, deadline_ms)) return false;

    size_t pending = count;
    while (pending > 0) {
        struct dbus_frame f;
        if (!dbus_read_frame(client, deadline_ms, &f)) return false;
        if (f.mtype == DBUS_MSG_SIGNAL) {
            enqueue_signal_frame(client, &f);
            free(f.payload);
            continue;
        }
        if (f.mtype == DBUS_MSG_METHOD_RETURN || f.mtype == DBUS_MSG_ERROR) {
            for (size_t i = 0; i < count; ++i) {
                if (!done[i] && serials[i] == f.reply_serial) {
                    done[i] = true;
                    ok[i] = (f.mtype == DBUS_MSG_METHOD_RETURN);
                    pending--;
                    break;
                }
            }
        }
        free(f.payload);
    }

    for (size_t i = 0; i < count; ++i) {
        if (!ok[i]) return false;
    }
    return true;
}

bool kindle_dbus_has_buffered_data(const struct kindle_dbus_client *client) {
    if (!client || client->fd < 0) return false;
    return client->read_pos < client->read_len || client->sig_count > 0;
}

int kindle_dbus_poll_signal(struct kindle_dbus_client *client,
                            int timeout_ms,
                            struct kindle_dbus_signal *out) {
    if (!client || client->fd < 0 || !out) return -1;
    if (client->sig_count > 0) {
        *out = client->sig_queue[client->sig_head];
        client->sig_head = (client->sig_head + 1U) % KINDLE_DBUS_SIGNAL_QUEUE_CAP;
        client->sig_count--;
        return 1;
    }

    uint64_t now = kindle_dbus_monotonic_ms();
    if (now == UINT64_MAX) return -1;
    uint64_t deadline = timeout_ms > 0 ? (now + (uint64_t)timeout_ms) : now;

    for (;;) {
        if (client->read_pos >= client->read_len) {
            int wait_ms = 0;
            if (timeout_ms < 0) {
                wait_ms = -1;
            } else if (timeout_ms > 0) {
                wait_ms = remaining_ms(deadline);
                if (wait_ms <= 0) return 0;
            }
            struct pollfd pfd = {.fd = client->fd, .events = POLLIN};
            int pr = poll(&pfd, 1, wait_ms);
            if (pr < 0) {
                if (errno == EINTR) continue;
                return -1;
            }
            if (pr == 0) return 0;
            if (pfd.revents & (POLLERR | POLLHUP | POLLNVAL)) {
                if (!(pfd.revents & POLLIN)) return -1;
            }
        }

        uint64_t frame_deadline = (timeout_ms < 0)
                                      ? (kindle_dbus_monotonic_ms() + 2000ULL)
                                      : (deadline + 500ULL);
        struct dbus_frame f;
        if (!dbus_read_frame(client, frame_deadline, &f)) return -1;
        if (f.mtype == DBUS_MSG_SIGNAL) {
            frame_to_signal(&f, out);
            free(f.payload);
            return 1;
        }
        free(f.payload);
        /* For timeout_ms == 0, keep draining any buffered/queued non-signal
         * frames until a signal is found or the socket buffer is empty. */
    }
}

void kindle_dbus_reply_free(struct kindle_dbus_reply *reply) {
    if (!reply) return;
    free(reply->body);
    memset(reply, 0, sizeof(*reply));
}

bool kindle_dbus_call_raw(struct kindle_dbus_client *client,
                          const char *dest,
                          const char *path,
                          const char *iface,
                          const char *member,
                          const char *body_sig,
                          const void *body,
                          size_t body_len,
                          uint64_t deadline_ms,
                          struct kindle_dbus_reply *reply_out) {
    if (!client || client->fd < 0 || !path || !iface || !member || !reply_out) {
        return false;
    }
    if (body_len > KINDLE_DBUS_MAX_FRAME_BYTES) return false;
    if (body_len > 0 && (!body || !body_sig || !*body_sig)) return false;

    memset(reply_out, 0, sizeof(*reply_out));

    uint32_t serial = next_serial(client);
    struct dbus_msg_buf m;
    m.len = 0;
    m.overflow = false;
    dmb_u8(&m, 'l');
    dmb_u8(&m, DBUS_MSG_METHOD_CALL);
    dmb_u8(&m, 0);
    dmb_u8(&m, 1);
    dmb_u32(&m, (uint32_t)body_len);
    dmb_u32(&m, serial);
    size_t arr_len_pos = m.len;
    dmb_u32(&m, 0);
    size_t arr_start = m.len;
    dmb_hdr_str_field(&m, DBUS_FIELD_PATH, 'o', path);
    dmb_hdr_str_field(&m, DBUS_FIELD_INTERFACE, 's', iface);
    dmb_hdr_str_field(&m, DBUS_FIELD_MEMBER, 's', member);
    if (dest && *dest) {
        dmb_hdr_str_field(&m, DBUS_FIELD_DESTINATION, 's', dest);
    }
    if (body_sig && *body_sig) {
        dmb_hdr_sig_field(&m, body_sig);
    }
    if (m.overflow) return false;

    uint32_t arr_len = (uint32_t)(m.len - arr_start);
    m.data[arr_len_pos + 0] = (unsigned char)(arr_len & 0xFFU);
    m.data[arr_len_pos + 1] = (unsigned char)((arr_len >> 8) & 0xFFU);
    m.data[arr_len_pos + 2] = (unsigned char)((arr_len >> 16) & 0xFFU);
    m.data[arr_len_pos + 3] = (unsigned char)((arr_len >> 24) & 0xFFU);
    dmb_align(&m, 8);
    if (m.overflow) return false;

    if (body_len > 0 && body_len <= sizeof(m.data) - m.len) {
        memcpy(m.data + m.len, body, body_len);
        m.len += body_len;
        if (!dbus_write_all(client->fd, m.data, m.len, deadline_ms)) return false;
    } else {
        if (!dbus_write_all(client->fd, m.data, m.len, deadline_ms)) return false;
        if (body_len > 0 && !dbus_write_all(client->fd, body, body_len, deadline_ms)) {
            return false;
        }
    }

    for (;;) {
        struct dbus_frame f;
        if (!dbus_read_frame(client, deadline_ms, &f)) return false;
        if (f.mtype == DBUS_MSG_SIGNAL) {
            enqueue_signal_frame(client, &f);
            free(f.payload);
            continue;
        }
        if ((f.mtype == DBUS_MSG_METHOD_RETURN || f.mtype == DBUS_MSG_ERROR) &&
            f.reply_serial == serial) {
            reply_out->little_endian = f.little_endian;
            reply_out->is_error = (f.mtype == DBUS_MSG_ERROR);
            memcpy(reply_out->error_name, f.error_name, sizeof(reply_out->error_name));
            memcpy(reply_out->body_sig, f.body_sig, sizeof(reply_out->body_sig));
            if (f.body_len > 0) {
                reply_out->body = (unsigned char *)malloc(f.body_len);
                if (!reply_out->body) {
                    free(f.payload);
                    memset(reply_out, 0, sizeof(*reply_out));
                    return false;
                }
                memcpy(reply_out->body, f.body, f.body_len);
                reply_out->body_len = f.body_len;
            }
            free(f.payload);
            return true;
        }
        free(f.payload);
    }
}

