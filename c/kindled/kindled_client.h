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
#include <string.h>
#include <sys/socket.h>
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
