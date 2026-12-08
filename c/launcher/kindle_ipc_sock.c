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
#include <sys/uio.h>
#include <time.h>
#include <unistd.h>

#define KINDLE_IPC_RECV_CMSG_FDS (KINDLE_IPC_MAX_FDS + 4U)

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
    return msg_type >= KINDLE_IPC_MSG_TYPE_MIN && msg_type <= KINDLE_IPC_MSG_TYPE_MAX;
}

static bool valid_fd_mask_payload(uint16_t flags, const uint8_t *payload, uint16_t payload_len) {
    if ((flags & KINDLE_IPC_FLAG_HAS_FDS) == 0U) {
        return true;
    }
    if (payload_len < 1U || !payload) {
        return false;
    }
    uint8_t mask = payload[0];
    return mask != 0U && (mask & (uint8_t)~KINDLE_IPC_FD_MASK_ALL) == 0U;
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

static void ipc_close_fds(int *fds, size_t count) {
    if (!fds) return;
    for (size_t i = 0; i < count; ++i) {
        if (fds[i] >= 0) {
            close(fds[i]);
            fds[i] = -1;
        }
    }
}

static struct cmsghdr *ipc_cmsg_nxthdr(struct msghdr *msgh, struct cmsghdr *cmsg) {
#if defined(__clang__)
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wsign-compare"
#elif defined(__GNUC__)
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wsign-compare"
#endif
    struct cmsghdr *next = CMSG_NXTHDR(msgh, cmsg);
#if defined(__clang__)
#pragma clang diagnostic pop
#elif defined(__GNUC__)
#pragma GCC diagnostic pop
#endif
    return next;
}

static void ipc_extract_cmsg_fds(struct msghdr *msgh,
                                 int *fds_out,
                                 size_t fds_cap,
                                 size_t *fd_count_io,
                                 bool *overflow_out) {
    if ((msgh->msg_flags & MSG_CTRUNC) != 0 && fds_out != NULL) {
        *overflow_out = true;
    }
    for (struct cmsghdr *cmsg = CMSG_FIRSTHDR(msgh);
         cmsg != NULL;
         cmsg = ipc_cmsg_nxthdr(msgh, cmsg)) {
        if (cmsg->cmsg_level != SOL_SOCKET || cmsg->cmsg_type != SCM_RIGHTS) {
            continue;
        }
        const uint8_t *base = (const uint8_t *)cmsg;
        const uint8_t *data = (const uint8_t *)CMSG_DATA(cmsg);
        size_t hdr_len = (size_t)(data - base);
        size_t cmsg_len = (size_t)cmsg->cmsg_len;
        if (cmsg_len < hdr_len) {
            continue;
        }
        size_t count = (cmsg_len - hdr_len) / sizeof(int);
        for (size_t i = 0; i < count; ++i) {
            int rfd = -1;
            memcpy(&rfd, data + i * sizeof(int), sizeof(int));
            if (rfd < 0) {
                continue;
            }
#ifndef MSG_CMSG_CLOEXEC
            (void)set_cloexec(rfd, true);
#endif
            if (fds_out == NULL) {
                close(rfd);
            } else if (*fd_count_io < fds_cap) {
                fds_out[(*fd_count_io)++] = rfd;
            } else {
                close(rfd);
                *overflow_out = true;
            }
        }
    }
}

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
    if (!valid_fd_mask_payload(msg->flags, msg->payload, msg->payload_len)) {
        return false;
    }
    size_t total = KINDLE_IPC_HEADER_BYTES + (size_t)msg->payload_len;
    if (cap < total) return false;

    buf[KINDLE_IPC_OFF_MAGIC + 0U] = KINDLE_IPC_MAGIC_0;
    buf[KINDLE_IPC_OFF_MAGIC + 1U] = KINDLE_IPC_MAGIC_1;
    buf[KINDLE_IPC_OFF_MAGIC + 2U] = KINDLE_IPC_MAGIC_2;
    buf[KINDLE_IPC_OFF_MAGIC + 3U] = KINDLE_IPC_MAGIC_3;
    buf[KINDLE_IPC_OFF_VERSION] = KINDLE_IPC_PROTOCOL_VERSION;
    buf[KINDLE_IPC_OFF_MSG_TYPE] = msg->msg_type;
    put_u16_le(buf + KINDLE_IPC_OFF_FLAGS, msg->flags);
    put_u64_le(buf + KINDLE_IPC_OFF_GENERATION, msg->generation);
    put_u64_le(buf + KINDLE_IPC_OFF_CYCLE, msg->cycle);
    put_u16_le(buf + KINDLE_IPC_OFF_PAYLOAD_LEN, msg->payload_len);
    put_u16_le(buf + KINDLE_IPC_OFF_RESERVED, 0U);
    if (msg->payload_len > 0U) {
        memcpy(buf + KINDLE_IPC_HEADER_BYTES, msg->payload, msg->payload_len);
    }
    *out_len = total;
    return true;
}

static bool decode_header(const uint8_t hdr[KINDLE_IPC_HEADER_BYTES],
                          struct kindle_ipc_msg *out) {
    if (hdr[KINDLE_IPC_OFF_MAGIC + 0U] != KINDLE_IPC_MAGIC_0 ||
        hdr[KINDLE_IPC_OFF_MAGIC + 1U] != KINDLE_IPC_MAGIC_1 ||
        hdr[KINDLE_IPC_OFF_MAGIC + 2U] != KINDLE_IPC_MAGIC_2 ||
        hdr[KINDLE_IPC_OFF_MAGIC + 3U] != KINDLE_IPC_MAGIC_3) {
        return false;
    }
    if (hdr[KINDLE_IPC_OFF_VERSION] != KINDLE_IPC_PROTOCOL_VERSION) return false;
    if (!valid_msg_type(hdr[KINDLE_IPC_OFF_MSG_TYPE])) return false;
    uint16_t payload_len = get_u16_le(hdr + KINDLE_IPC_OFF_PAYLOAD_LEN);
    uint16_t reserved = get_u16_le(hdr + KINDLE_IPC_OFF_RESERVED);
    if (payload_len > KINDLE_IPC_MAX_PAYLOAD || reserved != 0U) return false;

    uint16_t flags = get_u16_le(hdr + KINDLE_IPC_OFF_FLAGS);
    if ((flags & KINDLE_IPC_FLAG_HAS_FDS) != 0U && payload_len < 1U) {
        return false;
    }

    memset(out, 0, sizeof(*out));
    out->msg_type = hdr[KINDLE_IPC_OFF_MSG_TYPE];
    out->flags = flags;
    out->generation = get_u64_le(hdr + KINDLE_IPC_OFF_GENERATION);
    out->cycle = get_u64_le(hdr + KINDLE_IPC_OFF_CYCLE);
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
    if (out->payload_len > 0U) {
        memcpy(out->payload, buf + KINDLE_IPC_HEADER_BYTES, out->payload_len);
    }
    if (!valid_fd_mask_payload(out->flags, out->payload, out->payload_len)) {
        memset(out, 0, sizeof(*out));
        return false;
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

int kindle_ipc_send_fds(int fd,
                        const struct kindle_ipc_msg *msg,
                        const int *fds,
                        size_t fd_count,
                        int timeout_ms) {
    if (fd < 0 || !msg) return -1;
    if (fd_count > KINDLE_IPC_MAX_FDS) return -1;
    if (fd_count > 0U) {
        if (!fds) return -1;
        for (size_t i = 0; i < fd_count; ++i) {
            if (fds[i] < 0) return -1;
        }
    }

    uint8_t wire[KINDLE_IPC_MAX_FRAME_BYTES];
    size_t total = 0;
    if (!kindle_ipc_encode(msg, wire, sizeof(wire), &total)) return -1;

    uint64_t deadline_ms = 0;
    if (timeout_ms > 0) {
        uint64_t now = ipc_monotonic_ms();
        if (now == UINT64_MAX) return -1;
        deadline_ms = now + (uint64_t)timeout_ms;
    }

    union {
        struct cmsghdr align;
        uint8_t buf[CMSG_SPACE(sizeof(int) * KINDLE_IPC_MAX_FDS)];
    } ctrl;
    memset(&ctrl, 0, sizeof(ctrl));

#ifdef MSG_NOSIGNAL
    const int send_flags = MSG_NOSIGNAL | MSG_DONTWAIT;
#else
    const int send_flags = MSG_DONTWAIT;
#endif

#if defined(__linux__)
    struct iovec iov = {.iov_base = wire, .iov_len = total};
    struct msghdr msgh;
    memset(&msgh, 0, sizeof(msgh));
    msgh.msg_iov = &iov;
    msgh.msg_iovlen = 1;
    if (fd_count > 0U) {
        size_t payload_sz = sizeof(int) * fd_count;
        msgh.msg_control = ctrl.buf;
        msgh.msg_controllen = (socklen_t)CMSG_SPACE(payload_sz);
        struct cmsghdr *cmsg = CMSG_FIRSTHDR(&msgh);
        if (!cmsg) return -1;
        cmsg->cmsg_level = SOL_SOCKET;
        cmsg->cmsg_type = SCM_RIGHTS;
        cmsg->cmsg_len = (socklen_t)CMSG_LEN(payload_sz);
        memcpy(CMSG_DATA(cmsg), fds, payload_sz);
    }

    for (;;) {
        ssize_t n = sendmsg(fd, &msgh, send_flags);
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
        struct iovec iov = {.iov_base = wire + sent, .iov_len = total - sent};
        struct msghdr msgh;
        memset(&msgh, 0, sizeof(msgh));
        msgh.msg_iov = &iov;
        msgh.msg_iovlen = 1;
        if (sent == 0U && fd_count > 0U) {
            size_t payload_sz = sizeof(int) * fd_count;
            msgh.msg_control = ctrl.buf;
            msgh.msg_controllen = (socklen_t)CMSG_SPACE(payload_sz);
            struct cmsghdr *cmsg = CMSG_FIRSTHDR(&msgh);
            if (!cmsg) return -1;
            cmsg->cmsg_level = SOL_SOCKET;
            cmsg->cmsg_type = SCM_RIGHTS;
            cmsg->cmsg_len = (socklen_t)CMSG_LEN(payload_sz);
            memcpy(CMSG_DATA(cmsg), fds, payload_sz);
        }

        ssize_t n = sendmsg(fd, &msgh, send_flags);
        if (n > 0) {
            sent += (size_t)n;
            continue;
        }
        if (n == 0) return -1;
        if (errno == EINTR) continue;
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            if (timeout_ms == 0 && sent == 0U) return 0;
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
            if (w <= 0) return (sent == 0U) ? w : -1;
            continue;
        }
        return -1;
    }
    return 1;
#endif
}

int kindle_ipc_send(int fd, const struct kindle_ipc_msg *msg, int timeout_ms) {
    return kindle_ipc_send_fds(fd, msg, NULL, 0U, timeout_ms);
}

#if !defined(__linux__)
static int stream_recv_exact_fds(int fd,
                                 uint8_t *buf,
                                 size_t want,
                                 bool allow_zero_timeout,
                                 int *fds_out,
                                 size_t fds_cap,
                                 size_t *fd_count_io,
                                 bool *overflow_out,
                                 int timeout_ms,
                                 uint64_t deadline_ms) {
    size_t got = 0;
    union {
        struct cmsghdr align;
        uint8_t buf[CMSG_SPACE(sizeof(int) * KINDLE_IPC_RECV_CMSG_FDS)];
    } ctrl;

    while (got < want) {
        memset(&ctrl, 0, sizeof(ctrl));
        struct iovec iov = {.iov_base = buf + got, .iov_len = want - got};
        struct msghdr msgh;
        memset(&msgh, 0, sizeof(msgh));
        msgh.msg_iov = &iov;
        msgh.msg_iovlen = 1;
        msgh.msg_control = ctrl.buf;
        msgh.msg_controllen = (socklen_t)sizeof(ctrl.buf);

        ssize_t n = recvmsg(fd, &msgh, MSG_DONTWAIT);
        if (n > 0) {
            ipc_extract_cmsg_fds(&msgh, fds_out, fds_cap, fd_count_io, overflow_out);
            got += (size_t)n;
            continue;
        }
        if (n == 0) return -1; /* EOF / peer closed */
        if (errno == EINTR) continue;
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            if (timeout_ms == 0 && got == 0U && allow_zero_timeout) {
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
                eff_timeout = 50;
                uint64_t now = ipc_monotonic_ms();
                if (now == UINT64_MAX) return -1;
                eff_deadline = now + 50ULL;
            }
            int w = ipc_poll_wait(fd, POLLIN, eff_timeout, eff_deadline);
            if (w <= 0) return (got == 0U && allow_zero_timeout) ? w : -1;
            continue;
        }
        return -1;
    }
    return 1;
}
#endif

int kindle_ipc_recv_fds(int fd,
                        struct kindle_ipc_msg *out,
                        int *fds_out,
                        size_t fds_cap,
                        size_t *fd_count_out,
                        int timeout_ms) {
    if (fd_count_out) *fd_count_out = 0U;
    if (fds_out) {
        for (size_t i = 0; i < fds_cap; ++i) {
            fds_out[i] = -1;
        }
    }
    if (fd < 0 || !out) return -1;

    uint64_t deadline_ms = 0;
    if (timeout_ms > 0) {
        uint64_t now = ipc_monotonic_ms();
        if (now == UINT64_MAX) return -1;
        deadline_ms = now + (uint64_t)timeout_ms;
    }

    size_t received_fds = 0U;
    bool overflow = false;

#if defined(__linux__)
    uint8_t wire[KINDLE_IPC_MAX_FRAME_BYTES];
    union {
        struct cmsghdr align;
        uint8_t buf[CMSG_SPACE(sizeof(int) * KINDLE_IPC_RECV_CMSG_FDS)];
    } ctrl;

#ifdef MSG_CMSG_CLOEXEC
    const int recv_flags = MSG_DONTWAIT | MSG_CMSG_CLOEXEC;
#else
    const int recv_flags = MSG_DONTWAIT;
#endif

    for (;;) {
        memset(&ctrl, 0, sizeof(ctrl));
        struct iovec iov = {.iov_base = wire, .iov_len = sizeof(wire)};
        struct msghdr msgh;
        memset(&msgh, 0, sizeof(msgh));
        msgh.msg_iov = &iov;
        msgh.msg_iovlen = 1;
        msgh.msg_control = ctrl.buf;
        msgh.msg_controllen = (socklen_t)sizeof(ctrl.buf);

        ssize_t n = recvmsg(fd, &msgh, recv_flags);
        if (n == 0) return -1; /* Peer closed (instant EOF on SOCK_SEQPACKET) */
        if (n > 0) {
            ipc_extract_cmsg_fds(&msgh, fds_out, fds_cap, &received_fds, &overflow);
            if (overflow || !kindle_ipc_decode(wire, (size_t)n, out)) {
                ipc_close_fds(fds_out, received_fds);
                memset(out, 0, sizeof(*out));
                return -1;
            }
            if (fd_count_out) *fd_count_out = received_fds;
            return 1;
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
    int hr = stream_recv_exact_fds(fd, hdr, sizeof(hdr), true,
                                   fds_out, fds_cap, &received_fds, &overflow,
                                   timeout_ms, deadline_ms);
    if (hr <= 0) {
        ipc_close_fds(fds_out, received_fds);
        return hr;
    }
    if (!decode_header(hdr, out)) {
        ipc_close_fds(fds_out, received_fds);
        memset(out, 0, sizeof(*out));
        return -1;
    }
    if (out->payload_len > 0U) {
        int pr = stream_recv_exact_fds(fd, out->payload, out->payload_len, false,
                                       fds_out, fds_cap, &received_fds, &overflow,
                                       timeout_ms, deadline_ms);
        if (pr != 1) {
            ipc_close_fds(fds_out, received_fds);
            memset(out, 0, sizeof(*out));
            return -1;
        }
    }
    if (overflow || !valid_fd_mask_payload(out->flags, out->payload, out->payload_len)) {
        ipc_close_fds(fds_out, received_fds);
        memset(out, 0, sizeof(*out));
        return -1;
    }
    if (fd_count_out) *fd_count_out = received_fds;
    return 1;
#endif
}

int kindle_ipc_recv(int fd, struct kindle_ipc_msg *out, int timeout_ms) {
    return kindle_ipc_recv_fds(fd, out, NULL, 0U, NULL, timeout_ms);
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

bool kindle_ipc_msg_set_fd_mask(struct kindle_ipc_msg *msg, uint8_t fd_mask) {
    if (!msg) return false;
    if ((fd_mask & (uint8_t)~KINDLE_IPC_FD_MASK_ALL) != 0U) {
        return false;
    }
    if (fd_mask == 0U) {
        msg->flags = (uint16_t)(msg->flags & (uint16_t)~KINDLE_IPC_FLAG_HAS_FDS);
        if (msg->payload_len == 1U &&
            (msg->msg_type == KINDLE_IPC_MSG_HELLO_SNAPSHOT ||
             msg->msg_type == KINDLE_IPC_MSG_WAKE_REQ)) {
            msg->payload_len = 0U;
            msg->payload[0] = 0U;
        }
        return true;
    }
    msg->flags = (uint16_t)(msg->flags | KINDLE_IPC_FLAG_HAS_FDS);
    msg->payload[0] = fd_mask;
    if (msg->payload_len < 1U) {
        msg->payload_len = 1U;
    }
    return true;
}

uint8_t kindle_ipc_msg_get_fd_mask(const struct kindle_ipc_msg *msg) {
    if (!msg || (msg->flags & KINDLE_IPC_FLAG_HAS_FDS) == 0U || msg->payload_len < 1U) {
        return 0U;
    }
    return (uint8_t)(msg->payload[0] & KINDLE_IPC_FD_MASK_ALL);
}

size_t kindle_ipc_fd_mask_count(uint8_t fd_mask) {
    size_t count = 0U;
    uint8_t masked = (uint8_t)(fd_mask & KINDLE_IPC_FD_MASK_ALL);
    while (masked != 0U) {
        count += (size_t)(masked & 1U);
        masked >>= 1U;
    }
    return count;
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
