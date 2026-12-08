#define _GNU_SOURCE
#include "kindle_ipc_sock.h"

#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

static uint64_t ipc_monotonic_ms(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return UINT64_MAX;
    return (uint64_t)ts.tv_sec * 1000ULL + (uint64_t)(ts.tv_nsec / 1000000L);
}

static int ipc_remaining_ms(uint64_t deadline_ms) {
    uint64_t now = ipc_monotonic_ms();
    if (now == UINT64_MAX || now >= deadline_ms) return 0;
    uint64_t diff = deadline_ms - now;
    return diff > (uint64_t)INT_MAX ? INT_MAX : (int)diff;
}

static void put_u16_le(uint8_t *dst, uint16_t v) {
    dst[0] = (uint8_t)(v & 0xFFU);
    dst[1] = (uint8_t)((v >> 8) & 0xFFU);
}

static void put_u32_le(uint8_t *dst, uint32_t v) {
    dst[0] = (uint8_t)(v & 0xFFU);
    dst[1] = (uint8_t)((v >> 8) & 0xFFU);
    dst[2] = (uint8_t)((v >> 16) & 0xFFU);
    dst[3] = (uint8_t)((v >> 24) & 0xFFU);
}

static void put_u64_le(uint8_t *dst, uint64_t v) {
    for (unsigned i = 0; i < 8U; ++i) {
        dst[i] = (uint8_t)((v >> (i * 8U)) & 0xFFU);
    }
}

static uint16_t get_u16_le(const uint8_t *src) {
    return (uint16_t)((uint16_t)src[0] | ((uint16_t)src[1] << 8));
}

static uint32_t get_u32_le(const uint8_t *src) {
    return (uint32_t)src[0] | ((uint32_t)src[1] << 8) |
           ((uint32_t)src[2] << 16) | ((uint32_t)src[3] << 24);
}

static uint64_t get_u64_le(const uint8_t *src) {
    uint64_t v = 0;
    for (unsigned i = 0; i < 8U; ++i) {
        v |= ((uint64_t)src[i]) << (i * 8U);
    }
    return v;
}

static bool valid_msg_type(uint8_t msg_type) {
    return msg_type >= KINDLE_IPC_MSG_HELLO_SNAPSHOT &&
           msg_type <= KINDLE_IPC_MSG_ORDINARY_EXIT;
}

static bool set_cloexec(int fd, bool enabled) {
    int flags = fcntl(fd, F_GETFD, 0);
    if (flags < 0) return false;
    int next = enabled ? (flags | FD_CLOEXEC) : (flags & ~FD_CLOEXEC);
    return fcntl(fd, F_SETFD, next) == 0;
}

#if !defined(__linux__)
static bool set_nonblocking(int fd, bool enabled) {
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0) return false;
    int next = enabled ? (flags | O_NONBLOCK) : (flags & ~O_NONBLOCK);
    return fcntl(fd, F_SETFL, next) == 0;
}
#endif

bool kindle_ipc_pair_create_ex(int fds[2], bool nonblocking) {
    if (!fds) return false;
    fds[0] = -1;
    fds[1] = -1;

#if defined(__linux__)
    int sock_type = SOCK_SEQPACKET | SOCK_CLOEXEC;
    if (nonblocking) sock_type |= SOCK_NONBLOCK;
    if (socketpair(AF_UNIX, sock_type, 0, fds) != 0) {
        fds[0] = -1;
        fds[1] = -1;
        return false;
    }
    return true;
#else
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, fds) != 0) {
        fds[0] = -1;
        fds[1] = -1;
        return false;
    }
    for (int i = 0; i < 2; ++i) {
        if (!set_cloexec(fds[i], true) || !set_nonblocking(fds[i], nonblocking)) {
            close(fds[0]);
            close(fds[1]);
            fds[0] = -1;
            fds[1] = -1;
            return false;
        }
#if defined(SO_NOSIGPIPE) && !defined(MSG_NOSIGNAL)
        {
            int one = 1;
            (void)setsockopt(fds[i], SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one));
        }
#endif
    }
    return true;
#endif
}

bool kindle_ipc_pair_create(int fds[2]) {
    return kindle_ipc_pair_create_ex(fds, true);
}

bool kindle_ipc_prepare_child_fd(int fd) {
    if (fd < 0) return false;
    if (!set_cloexec(fd, false)) return false;
    char buf[32];
    int n = snprintf(buf, sizeof(buf), "%d", fd);
    if (n <= 0 || (size_t)n >= sizeof(buf)) return false;
    return setenv(KINDLE_SUP_IPC_FD, buf, 1) == 0;
}

int kindle_ipc_fd_from_env(void) {
    const char *raw = getenv(KINDLE_SUP_IPC_FD);
    if (!raw || !*raw) return -1;
    if (raw[0] < '0' || raw[0] > '9') return -1;
    char *end = NULL;
    errno = 0;
    long val = strtol(raw, &end, 10);
    if (errno != 0 || !end || *end != '\0' || val < 0 || val > INT_MAX) {
        return -1;
    }
    return (int)val;
}

bool kindle_ipc_encode(const struct kindle_ipc_msg *msg,
                       uint8_t *buf,
                       size_t cap,
                       size_t *out_len) {
    if (!msg || !buf || !out_len) return false;
    if (!valid_msg_type(msg->msg_type) || msg->payload_len > KINDLE_IPC_MAX_PAYLOAD) {
        return false;
    }
    size_t total = KINDLE_IPC_HEADER_BYTES + (size_t)msg->payload_len;
    if (cap < total) return false;

    buf[0] = KINDLE_IPC_MAGIC_0;
    buf[1] = KINDLE_IPC_MAGIC_1;
    buf[2] = KINDLE_IPC_MAGIC_2;
    buf[3] = KINDLE_IPC_MAGIC_3;
    buf[4] = KINDLE_IPC_PROTOCOL_VERSION;
    buf[5] = msg->msg_type;
    put_u16_le(buf + 6, msg->flags);
    put_u64_le(buf + 8, msg->generation);
    put_u64_le(buf + 16, msg->cycle);
    put_u16_le(buf + 24, msg->payload_len);
    put_u16_le(buf + 26, 0U);
    if (msg->payload_len > 0) {
        memcpy(buf + KINDLE_IPC_HEADER_BYTES, msg->payload, msg->payload_len);
    }
    *out_len = total;
    return true;
}

static bool decode_header(const uint8_t hdr[KINDLE_IPC_HEADER_BYTES],
                          struct kindle_ipc_msg *out) {
    if (hdr[0] != KINDLE_IPC_MAGIC_0 || hdr[1] != KINDLE_IPC_MAGIC_1 ||
        hdr[2] != KINDLE_IPC_MAGIC_2 || hdr[3] != KINDLE_IPC_MAGIC_3) {
        return false;
    }
    if (hdr[4] != KINDLE_IPC_PROTOCOL_VERSION) return false;
    if (!valid_msg_type(hdr[5])) return false;
    uint16_t payload_len = get_u16_le(hdr + 24);
    uint16_t reserved = get_u16_le(hdr + 26);
    if (payload_len > KINDLE_IPC_MAX_PAYLOAD || reserved != 0U) return false;

    memset(out, 0, sizeof(*out));
    out->msg_type = hdr[5];
    out->flags = get_u16_le(hdr + 6);
    out->generation = get_u64_le(hdr + 8);
    out->cycle = get_u64_le(hdr + 16);
    out->payload_len = payload_len;
    return true;
}

bool kindle_ipc_decode(const uint8_t *buf, size_t len, struct kindle_ipc_msg *out) {
    if (!buf || !out || len < KINDLE_IPC_HEADER_BYTES) return false;
    if (!decode_header(buf, out)) return false;
    if (len != KINDLE_IPC_HEADER_BYTES + (size_t)out->payload_len) {
        memset(out, 0, sizeof(*out));
        return false;
    }
    if (out->payload_len > 0) {
        memcpy(out->payload, buf + KINDLE_IPC_HEADER_BYTES, out->payload_len);
    }
    return true;
}

static int ipc_poll_wait(int fd, short events, int timeout_ms, uint64_t deadline_ms) {
    for (;;) {
        int wait_ms = 0;
        if (timeout_ms < 0) {
            wait_ms = -1;
        } else if (timeout_ms > 0) {
            wait_ms = ipc_remaining_ms(deadline_ms);
            if (wait_ms <= 0) return 0;
        }
        struct pollfd pfd = {.fd = fd, .events = events, .revents = 0};
        int pr = poll(&pfd, 1, wait_ms);
        if (pr < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        if (pr == 0) return 0;
        if (pfd.revents & POLLNVAL) return -1;
        if ((pfd.revents & (POLLERR | POLLHUP)) && !(pfd.revents & events)) {
            return -1;
        }
        return 1;
    }
}

int kindle_ipc_send(int fd, const struct kindle_ipc_msg *msg, int timeout_ms) {
    if (fd < 0 || !msg) return -1;
    uint8_t wire[KINDLE_IPC_MAX_FRAME_BYTES];
    size_t total = 0;
    if (!kindle_ipc_encode(msg, wire, sizeof(wire), &total)) return -1;

    uint64_t deadline_ms = 0;
    if (timeout_ms > 0) {
        uint64_t now = ipc_monotonic_ms();
        if (now == UINT64_MAX) return -1;
        deadline_ms = now + (uint64_t)timeout_ms;
    }

#ifdef MSG_NOSIGNAL
    const int send_flags = MSG_NOSIGNAL | MSG_DONTWAIT;
#else
    const int send_flags = MSG_DONTWAIT;
#endif

#if defined(__linux__)
    for (;;) {
        ssize_t n = send(fd, wire, total, send_flags);
        if (n >= 0) {
            return ((size_t)n == total) ? 1 : -1;
        }
        if (errno == EINTR) continue;
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            if (timeout_ms == 0) return 0;
            int w = ipc_poll_wait(fd, POLLOUT, timeout_ms, deadline_ms);
            if (w <= 0) return w;
            continue;
        }
        return -1;
    }
#else
    size_t sent = 0;
    while (sent < total) {
        ssize_t n = send(fd, wire + sent, total - sent, send_flags);
        if (n > 0) {
            sent += (size_t)n;
            continue;
        }
        if (n == 0) return -1;
        if (errno == EINTR) continue;
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            if (timeout_ms == 0 && sent == 0) return 0;
            int eff_timeout = timeout_ms;
            uint64_t eff_deadline = deadline_ms;
            if (timeout_ms == 0) {
                /* Already started writing a frame on SOCK_STREAM; finish atomically. */
                eff_timeout = 50;
                uint64_t now = ipc_monotonic_ms();
                if (now == UINT64_MAX) return -1;
                eff_deadline = now + 50ULL;
            }
            int w = ipc_poll_wait(fd, POLLOUT, eff_timeout, eff_deadline);
            if (w <= 0) return (sent == 0) ? w : -1;
            continue;
        }
        return -1;
    }
    return 1;
#endif
}

#if !defined(__linux__)
static int stream_recv_exact(int fd,
                             uint8_t *buf,
                             size_t want,
                             bool allow_zero_timeout,
                             int timeout_ms,
                             uint64_t deadline_ms) {
    size_t got = 0;
    while (got < want) {
        ssize_t n = recv(fd, buf + got, want - got, MSG_DONTWAIT);
        if (n > 0) {
            got += (size_t)n;
            continue;
        }
        if (n == 0) return -1; /* EOF / peer closed */
        if (errno == EINTR) continue;
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            if (timeout_ms == 0 && got == 0 && allow_zero_timeout) {
                /* Check for immediate POLLHUP/POLLERR before reporting timeout. */
                struct pollfd pfd = {.fd = fd, .events = POLLIN, .revents = 0};
                int pr = poll(&pfd, 1, 0);
                if (pr > 0 && (pfd.revents & (POLLHUP | POLLERR | POLLNVAL)) &&
                    !(pfd.revents & POLLIN)) {
                    return -1;
                }
                return 0;
            }
            int eff_timeout = timeout_ms;
            uint64_t eff_deadline = deadline_ms;
            if (timeout_ms == 0) {
                /* Frame already started; wait briefly for remaining bytes. */
                eff_timeout = 50;
                uint64_t now = ipc_monotonic_ms();
                if (now == UINT64_MAX) return -1;
                eff_deadline = now + 50ULL;
            }
            int w = ipc_poll_wait(fd, POLLIN, eff_timeout, eff_deadline);
            if (w <= 0) return (got == 0 && allow_zero_timeout) ? w : -1;
            continue;
        }
        return -1;
    }
    return 1;
}
#endif

int kindle_ipc_recv(int fd, struct kindle_ipc_msg *out, int timeout_ms) {
    if (fd < 0 || !out) return -1;

    uint64_t deadline_ms = 0;
    if (timeout_ms > 0) {
        uint64_t now = ipc_monotonic_ms();
        if (now == UINT64_MAX) return -1;
        deadline_ms = now + (uint64_t)timeout_ms;
    }

#if defined(__linux__)
    uint8_t wire[KINDLE_IPC_MAX_FRAME_BYTES];
    for (;;) {
        ssize_t n = recv(fd, wire, sizeof(wire), MSG_DONTWAIT);
        if (n == 0) return -1; /* Peer closed (instant EOF on SOCK_SEQPACKET) */
        if (n > 0) {
            return kindle_ipc_decode(wire, (size_t)n, out) ? 1 : -1;
        }
        if (errno == EINTR) continue;
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            if (timeout_ms == 0) {
                struct pollfd pfd = {.fd = fd, .events = POLLIN, .revents = 0};
                int pr = poll(&pfd, 1, 0);
                if (pr > 0 && (pfd.revents & (POLLHUP | POLLERR | POLLNVAL)) &&
                    !(pfd.revents & POLLIN)) {
                    return -1;
                }
                return 0;
            }
            int w = ipc_poll_wait(fd, POLLIN, timeout_ms, deadline_ms);
            if (w <= 0) return w;
            continue;
        }
        return -1;
    }
#else
    uint8_t hdr[KINDLE_IPC_HEADER_BYTES];
    int hr = stream_recv_exact(fd, hdr, sizeof(hdr), true, timeout_ms, deadline_ms);
    if (hr <= 0) return hr;
    if (!decode_header(hdr, out)) return -1;
    if (out->payload_len > 0) {
        int pr = stream_recv_exact(fd, out->payload, out->payload_len, false,
                                   timeout_ms, deadline_ms);
        if (pr != 1) {
            memset(out, 0, sizeof(*out));
            return -1;
        }
    }
    return 1;
#endif
}

uint16_t kindle_ipc_pack_snapshot_flags(uint8_t epdc,
                                        uint8_t portrait,
                                        uint8_t fb_rotate,
                                        uint8_t launch_mode) {
    uint16_t flags = 0;
    flags |= (uint16_t)(((uint16_t)(epdc & 0x3U)) << KINDLE_IPC_EPDC_SHIFT);
    flags |= (uint16_t)(((uint16_t)(portrait & 0x7U)) << KINDLE_IPC_PORTRAIT_SHIFT);
    flags |= (uint16_t)(((uint16_t)(fb_rotate & 0x3U)) << KINDLE_IPC_FB_ROTATE_SHIFT);
    flags |= (uint16_t)(((uint16_t)(launch_mode & 0x3U)) << KINDLE_IPC_MODE_SHIFT);
    return flags;
}

void kindle_ipc_msg_hello_snapshot(struct kindle_ipc_msg *out,
                                   uint64_t generation,
                                   uint8_t epdc,
                                   uint8_t portrait,
                                   uint8_t fb_rotate,
                                   uint8_t launch_mode,
                                   bool wait_display) {
    if (!out) return;
    memset(out, 0, sizeof(*out));
    out->msg_type = KINDLE_IPC_MSG_HELLO_SNAPSHOT;
    out->flags = (uint16_t)(kindle_ipc_pack_snapshot_flags(epdc, portrait, fb_rotate, launch_mode) |
                            KINDLE_IPC_FLAG_HAS_SNAPSHOT |
                            (wait_display ? KINDLE_IPC_FLAG_WAIT_DISPLAY : 0U));
    out->generation = generation;
}

void kindle_ipc_msg_display_ready(struct kindle_ipc_msg *out, uint64_t generation) {
    if (!out) return;
    memset(out, 0, sizeof(*out));
    out->msg_type = KINDLE_IPC_MSG_DISPLAY_READY;
    out->generation = generation;
}

void kindle_ipc_msg_lifecycle_ready(struct kindle_ipc_msg *out,
                                    uint64_t generation,
                                    bool framebuffer8_cap) {
    if (!out) return;
    memset(out, 0, sizeof(*out));
    out->msg_type = KINDLE_IPC_MSG_LIFECYCLE_READY;
    out->flags = framebuffer8_cap ? KINDLE_IPC_FLAG_FRAMEBUFFER8_CAP : 0U;
    out->generation = generation;
}

void kindle_ipc_msg_sleep_req(struct kindle_ipc_msg *out,
                              uint64_t generation,
                              uint64_t cycle,
                              bool allow_cover) {
    if (!out) return;
    memset(out, 0, sizeof(*out));
    out->msg_type = KINDLE_IPC_MSG_SLEEP_REQ;
    out->flags = allow_cover ? KINDLE_IPC_FLAG_ALLOW_COVER : 0U;
    out->generation = generation;
    out->cycle = cycle;
}

void kindle_ipc_msg_sleep_ack(struct kindle_ipc_msg *out,
                              uint64_t generation,
                              uint64_t cycle,
                              bool cover_presented,
                              bool ok) {
    if (!out) return;
    memset(out, 0, sizeof(*out));
    out->msg_type = KINDLE_IPC_MSG_SLEEP_ACK;
    out->flags = (uint16_t)((cover_presented ? KINDLE_IPC_FLAG_COVER_PRESENTED : 0U) |
                            (ok ? KINDLE_IPC_FLAG_OK : 0U));
    out->generation = generation;
    out->cycle = cycle;
}

void kindle_ipc_msg_wake_req(struct kindle_ipc_msg *out,
                             uint64_t generation,
                             uint64_t cycle,
                             bool has_snapshot,
                             uint8_t epdc,
                             uint8_t portrait,
                             uint8_t fb_rotate) {
    if (!out) return;
    memset(out, 0, sizeof(*out));
    out->msg_type = KINDLE_IPC_MSG_WAKE_REQ;
    if (has_snapshot) {
        out->flags = (uint16_t)(kindle_ipc_pack_snapshot_flags(epdc, portrait, fb_rotate, 0U) |
                                KINDLE_IPC_FLAG_HAS_SNAPSHOT);
    }
    out->generation = generation;
    out->cycle = cycle;
}

void kindle_ipc_msg_wake_ack(struct kindle_ipc_msg *out,
                             uint64_t generation,
                             uint64_t cycle,
                             bool ok) {
    if (!out) return;
    memset(out, 0, sizeof(*out));
    out->msg_type = KINDLE_IPC_MSG_WAKE_ACK;
    out->flags = ok ? KINDLE_IPC_FLAG_OK : 0U;
    out->generation = generation;
    out->cycle = cycle;
}

void kindle_ipc_msg_ordinary_exit(struct kindle_ipc_msg *out,
                                  uint64_t generation,
                                  uint32_t pid) {
    if (!out) return;
    memset(out, 0, sizeof(*out));
    out->msg_type = KINDLE_IPC_MSG_ORDINARY_EXIT;
    out->generation = generation;
    out->payload_len = 4U;
    put_u32_le(out->payload, pid);
}

bool kindle_ipc_msg_extract_pid(const struct kindle_ipc_msg *msg, uint32_t *pid_out) {
    if (!msg || !pid_out || msg->msg_type != KINDLE_IPC_MSG_ORDINARY_EXIT ||
        msg->payload_len != 4U) {
        return false;
    }
    *pid_out = get_u32_le(msg->payload);
    return true;
}
