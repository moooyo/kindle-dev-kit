/* Header-only inline C11 client helper for the `kindled` platform daemon.
 *
 * Connects over a Unix domain socket (default `/tmp/kindled.sock` or Linux
 * abstract `@kindled`) and exchanges bounded newline-delimited commands:
 * `PING`, `STATUS`, `FB_SAVE`, `FB_RESTORE`, `TOUCH_IDLE`, and `SHUTDOWN`.
 */
#ifndef KINDLED_CLIENT_H
#define KINDLED_CLIENT_H

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

#ifdef __cplusplus
extern "C" {
#endif

#define KINDLED_DEFAULT_SOCKET "/tmp/kindled.sock"
#define KINDLED_ABSTRACT_SOCKET "@kindled"

static inline uint64_t kindled_client_now_ms(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0ULL;
    }
    return (uint64_t)ts.tv_sec * 1000ULL + (uint64_t)(ts.tv_nsec / 1000000L);
}

static inline int kindled_client_remaining_ms(uint64_t deadline_ms) {
    uint64_t now = kindled_client_now_ms();
    if (now >= deadline_ms) {
        return 0;
    }
    uint64_t rem = deadline_ms - now;
    return rem > 60000ULL ? 60000 : (int)rem;
}

/* Open a non-blocking Unix domain socket connection to `kindled`.
 * Pass NULL/empty `socket_path` to connect to `KINDLED_DEFAULT_SOCKET`.
 * Returns connected fd >= 0 on success, or -1 on error/timeout. */
static inline int kindled_connect(const char *socket_path, int timeout_ms) {
    if (!socket_path || socket_path[0] == '\0') {
        socket_path = KINDLED_DEFAULT_SOCKET;
    }
    if (timeout_ms <= 0) {
        timeout_ms = 500;
    }
    uint64_t deadline = kindled_client_now_ms() + (uint64_t)timeout_ms;

    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) {
        return -1;
    }
    int fdfl = fcntl(fd, F_GETFD, 0);
    if (fdfl < 0 || fcntl(fd, F_SETFD, fdfl | FD_CLOEXEC) != 0) {
        close(fd);
        return -1;
    }
    int fl = fcntl(fd, F_GETFL, 0);
    if (fl < 0 || fcntl(fd, F_SETFL, fl | O_NONBLOCK) != 0) {
        close(fd);
        return -1;
    }
#if defined(SO_NOSIGPIPE) && !defined(MSG_NOSIGNAL)
    {
        int one = 1;
        (void)setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof(one));
    }
#endif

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
    }

    if (connect(fd, (struct sockaddr *)&sa, salen) != 0) {
        if (errno != EINPROGRESS) {
            close(fd);
            return -1;
        }
        struct pollfd pfd;
        pfd.fd = fd;
        pfd.events = POLLOUT;
        pfd.revents = 0;
        int rem = kindled_client_remaining_ms(deadline);
        if (rem <= 0 || poll(&pfd, 1, rem) <= 0) {
            close(fd);
            return -1;
        }
        int so_err = 0;
        socklen_t slen = sizeof(so_err);
        if (getsockopt(fd, SOL_SOCKET, SO_ERROR, &so_err, &slen) != 0 || so_err != 0) {
            close(fd);
            return -1;
        }
    }
    return fd;
}

/* Send a single command line over an already-connected `kindled` fd and read
 * back the single newline-terminated reply (trailing `\r`/`\n` stripped). */
static inline bool kindled_request_fd(int fd,
                                      const char *cmd,
                                      char *resp_out,
                                      size_t resp_cap,
                                      int timeout_ms) {
    if (fd < 0 || !cmd) {
        return false;
    }
    if (resp_out && resp_cap > 0) {
        resp_out[0] = '\0';
    }
    if (timeout_ms <= 0) {
        timeout_ms = 500;
    }
    uint64_t deadline = kindled_client_now_ms() + (uint64_t)timeout_ms;

    char req[256];
    int rn = snprintf(req, sizeof(req), "%s\n", cmd);
    if (rn <= 0 || (size_t)rn >= sizeof(req)) {
        return false;
    }
    size_t sent = 0;
    size_t total = (size_t)rn;
    while (sent < total) {
#ifdef MSG_NOSIGNAL
        ssize_t w = send(fd, req + sent, total - sent, MSG_NOSIGNAL);
#else
        ssize_t w = write(fd, req + sent, total - sent);
#endif
        if (w > 0) {
            sent += (size_t)w;
            continue;
        }
        if (w < 0 && errno == EINTR) {
            continue;
        }
        if (w < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) {
            int rem = kindled_client_remaining_ms(deadline);
            if (rem <= 0) {
                return false;
            }
            struct pollfd pfd;
            pfd.fd = fd;
            pfd.events = POLLOUT;
            pfd.revents = 0;
            int pr = poll(&pfd, 1, rem);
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

    char line[256];
    size_t used = 0;
    bool got_nl = false;
    while (used + 1U < sizeof(line)) {
        char ch = 0;
        ssize_t r = read(fd, &ch, 1);
        if (r == 1) {
            if (ch == '\n') {
                got_nl = true;
                break;
            }
            line[used++] = ch;
            continue;
        }
        if (r == 0) {
            break;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN || errno == EWOULDBLOCK) {
            int rem = kindled_client_remaining_ms(deadline);
            if (rem <= 0) {
                return false;
            }
            struct pollfd pfd;
            pfd.fd = fd;
            pfd.events = POLLIN;
            pfd.revents = 0;
            int pr = poll(&pfd, 1, rem);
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
    if (!got_nl) {
        return false;
    }
    while (used > 0 && line[used - 1U] == '\r') {
        used--;
    }
    line[used] = '\0';

    if (resp_out && resp_cap > 0) {
        if (used >= resp_cap) {
            return false;
        }
        memcpy(resp_out, line, used + 1U);
    }
    return true;
}

/* One-shot connect, send `cmd`, read response, and close. */
static inline bool kindled_request(const char *socket_path,
                                   const char *cmd,
                                   char *resp_out,
                                   size_t resp_cap,
                                   int timeout_ms) {
    int fd = kindled_connect(socket_path, timeout_ms);
    if (fd < 0) {
        return false;
    }
    bool ok = kindled_request_fd(fd, cmd, resp_out, resp_cap, timeout_ms);
    close(fd);
    return ok;
}

static inline bool kindled_ping(const char *socket_path, int timeout_ms) {
    char resp[64];
    return kindled_request(socket_path, "PING", resp, sizeof(resp), timeout_ms) &&
           strcmp(resp, "PONG") == 0;
}

struct kindled_hw_snapshot {
    char touch_path[64];
    char stylus_path[64];
    bool fb_saved;
    uint32_t fb_grayscale;
    uint32_t fb_rotate;
    uint32_t fb_xres;
    uint32_t fb_yres;
};

static inline bool kindled_parse_kv_str(const char *line, const char *key, char *out, size_t cap) {
    if (!line || !key || !out || cap == 0) {
        return false;
    }
    out[0] = '\0';
    size_t klen = strlen(key);
    const char *p = line;
    while ((p = strstr(p, key)) != NULL) {
        if ((p == line || p[-1] == ' ') && p[klen] == '=') {
            const char *val = p + klen + 1U;
            size_t len = 0;
            while (val[len] != '\0' && val[len] != ' ' && val[len] != '\r' && val[len] != '\n') {
                ++len;
            }
            if (len == 0 || len >= cap) {
                return false;
            }
            memcpy(out, val, len);
            out[len] = '\0';
            return true;
        }
        p += klen;
    }
    return false;
}

static inline bool kindled_parse_kv_u32(const char *line, const char *key, uint32_t *out) {
    char buf[32];
    if (!out || !kindled_parse_kv_str(line, key, buf, sizeof(buf))) {
        return false;
    }
    char *end = NULL;
    unsigned long v = strtoul(buf, &end, 10);
    if (end == buf || *end != '\0') {
        return false;
    }
    *out = (uint32_t)v;
    return true;
}

/* Query cached evdev touch/stylus paths and /dev/fb0 baseline from `kindled`. */
static inline bool kindled_hw_snapshot(const char *socket_path,
                                       struct kindled_hw_snapshot *out,
                                       int timeout_ms) {
    if (!out) {
        return false;
    }
    memset(out, 0, sizeof(*out));
    char resp[256];
    if (!kindled_request(socket_path, "HW_SNAPSHOT", resp, sizeof(resp), timeout_ms) ||
        strncmp(resp, "OK ", 3) != 0) {
        return false;
    }
    char val[64];
    if (kindled_parse_kv_str(resp, "touch", val, sizeof(val)) && strcmp(val, "none") != 0) {
        (void)snprintf(out->touch_path, sizeof(out->touch_path), "%s", val);
    }
    if (kindled_parse_kv_str(resp, "stylus", val, sizeof(val)) && strcmp(val, "none") != 0) {
        (void)snprintf(out->stylus_path, sizeof(out->stylus_path), "%s", val);
    }
    uint32_t saved = 0;
    if (kindled_parse_kv_u32(resp, "fb_saved", &saved)) {
        out->fb_saved = (saved != 0U);
    }
    (void)kindled_parse_kv_u32(resp, "grayscale", &out->fb_grayscale);
    (void)kindled_parse_kv_u32(resp, "rotate", &out->fb_rotate);
    (void)kindled_parse_kv_u32(resp, "xres", &out->fb_xres);
    (void)kindled_parse_kv_u32(resp, "yres", &out->fb_yres);
    return true;
}

/* Best-effort ensure `kindled` is running in the background when the shared
 * daemon binary exists on disk (never blocks startup). */
static inline void kindled_ensure_running(const char *socket_path, const char *daemon_bin) {
    if (!daemon_bin || daemon_bin[0] == '\0') {
        daemon_bin = "/var/local/kindle-shared/bin/kindled";
    }
    if (access(daemon_bin, X_OK) != 0) {
        return;
    }
    if (kindled_ping(socket_path, 25)) {
        return;
    }
    pid_t p = fork();
    if (p == 0) {
        (void)setsid();
        pid_t p2 = fork();
        if (p2 == 0) {
            int null_fd = open("/dev/null", O_RDWR);
            if (null_fd >= 0) {
                (void)dup2(null_fd, STDIN_FILENO);
                (void)dup2(null_fd, STDOUT_FILENO);
                (void)dup2(null_fd, STDERR_FILENO);
                if (null_fd > STDERR_FILENO) {
                    close(null_fd);
                }
            }
            if (socket_path && socket_path[0] != '\0') {
                execl(daemon_bin, daemon_bin, "--socket", socket_path, (char *)NULL);
            } else {
                execl(daemon_bin, daemon_bin, (char *)NULL);
            }
            _exit(127);
        }
        _exit(0);
    }
}

static inline bool kindled_status(const char *socket_path,
                                  char *resp_out,
                                  size_t resp_cap,
                                  int timeout_ms) {
    return kindled_request(socket_path, "STATUS", resp_out, resp_cap, timeout_ms) &&
           strncmp(resp_out, "OK ", 3) == 0;
}

static inline bool kindled_fb_save(const char *socket_path, int timeout_ms) {
    char resp[128];
    return kindled_request(socket_path, "FB_SAVE", resp, sizeof(resp), timeout_ms) &&
           strncmp(resp, "OK", 2) == 0;
}

static inline bool kindled_fb_restore(const char *socket_path, int timeout_ms) {
    char resp[128];
    return kindled_request(socket_path, "FB_RESTORE", resp, sizeof(resp), timeout_ms) &&
           strncmp(resp, "OK", 2) == 0;
}

static inline bool kindled_touch_idle(const char *socket_path, int timeout_ms) {
    char resp[128];
    return kindled_request(socket_path, "TOUCH_IDLE", resp, sizeof(resp), timeout_ms) &&
           strncmp(resp, "OK", 2) == 0;
}

static inline bool kindled_shutdown(const char *socket_path, int timeout_ms) {
    char resp[128];
    return kindled_request(socket_path, "SHUTDOWN", resp, sizeof(resp), timeout_ms) &&
           strncmp(resp, "OK", 2) == 0;
}

#ifdef __cplusplus
}
#endif

#endif /* KINDLED_CLIENT_H */
