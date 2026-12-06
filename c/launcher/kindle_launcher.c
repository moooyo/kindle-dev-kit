#define _GNU_SOURCE
#include "kindle_launcher.h"

#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

uint64_t kindle_monotonic_ms(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return 0;
    return (uint64_t)ts.tv_sec * 1000ULL + (uint64_t)(ts.tv_nsec / 1000000L);
}

void kindle_sleep_us(unsigned us) {
    struct timespec ts = {
        .tv_sec = (time_t)(us / 1000000U),
        .tv_nsec = (long)((us % 1000000U) * 1000U),
    };
    while (nanosleep(&ts, &ts) < 0 && errno == EINTR) {}
}

void kindle_sleep_ms(unsigned ms) {
    kindle_sleep_us(ms * 1000U);
}

bool kindle_parse_u64_strict(const char *s, size_t len, uint64_t *out) {
    if (!s || !out || len == 0 || len > 20) return false;
    if (len > 1 && s[0] == '0') return false;
    uint64_t v = 0;
    for (size_t i = 0; i < len; ++i) {
        if (s[i] < '0' || s[i] > '9') return false;
        uint64_t d = (uint64_t)(s[i] - '0');
        if (v > (UINT64_MAX - d) / 10ULL) return false;
        v = v * 10ULL + d;
    }
    *out = v;
    return true;
}

bool kindle_parse_pid_strict(const char *s, pid_t *out) {
    if (!s || !out) return false;
    uint64_t v = 0;
    if (!kindle_parse_u64_strict(s, strlen(s), &v) || v <= 1 || v > (uint64_t)INT_MAX) {
        return false;
    }
    *out = (pid_t)v;
    return true;
}

bool kindle_write_all_fd(int fd, const void *buf, size_t len) {
    const unsigned char *p = (const unsigned char *)buf;
    while (len > 0) {
        ssize_t n = write(fd, p, len);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return false;
        p += (size_t)n;
        len -= (size_t)n;
    }
    return true;
}

bool kindle_read_all_bounded(int fd, char *buf, size_t cap, size_t *out_len) {
    if (!buf || !out_len) return false;
    size_t total = 0;
    while (total < cap) {
        ssize_t n = read(fd, buf + total, cap - total);
        if (n < 0 && errno == EINTR) continue;
        if (n < 0) return false;
        if (n == 0) break;
        total += (size_t)n;
    }
    *out_len = total;
    return true;
}

bool kindle_mkdir_p(const char *path, mode_t mode) {
    if (!path) return false;
    char tmp[PATH_MAX];
    size_t len = strlen(path);
    if (len == 0 || len >= sizeof(tmp)) return false;
    memcpy(tmp, path, len + 1);
    for (char *p = tmp + 1; *p; ++p) {
        if (*p == '/') {
            *p = '\0';
            if (mkdir(tmp, mode) != 0 && errno != EEXIST) return false;
            *p = '/';
        }
    }
    if (mkdir(tmp, mode) != 0 && errno != EEXIST) return false;
    return true;
}

bool kindle_join_path(char out[PATH_MAX], const char *base, const char *leaf) {
    if (!out || !base || !leaf) return false;
    size_t blen = strlen(base);
    size_t llen = strlen(leaf);
    if (blen == 0 || blen + 1 + llen >= PATH_MAX) return false;
    memcpy(out, base, blen);
    out[blen] = '/';
    memcpy(out + blen + 1, leaf, llen + 1);
    return true;
}

bool kindle_write_record_atomic(const char *dir, const char *name, const char *value) {
    if (!dir || !name || !value) return false;
    char pending_name[NAME_MAX + 1];
    char pending_path[PATH_MAX];
    char final_path[PATH_MAX];
    if (snprintf(pending_name, sizeof(pending_name), "%s.pending", name) >= (int)sizeof(pending_name)) {
        return false;
    }
    if (!kindle_join_path(pending_path, dir, pending_name) ||
        !kindle_join_path(final_path, dir, name)) {
        return false;
    }
    int fd = open(pending_path, O_WRONLY | O_CREAT | O_TRUNC | O_NOFOLLOW | O_CLOEXEC, 0600);
    if (fd < 0) return false;
    bool ok = kindle_write_all_fd(fd, value, strlen(value)) &&
              kindle_write_all_fd(fd, "\n", 1);
    if (close(fd) != 0) ok = false;
    if (!ok) {
        unlink(pending_path);
        return false;
    }
    if (rename(pending_path, final_path) != 0) {
        unlink(pending_path);
        return false;
    }
    return true;
}

bool kindle_read_record_trimmed(const char *dir, const char *name, char *buf, size_t cap) {
    if (!dir || !name || !buf || cap < 2) return false;
    char path[PATH_MAX];
    if (!kindle_join_path(path, dir, name)) return false;
    int fd = open(path, O_RDONLY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0) return false;
    size_t n = 0;
    bool ok = kindle_read_all_bounded(fd, buf, cap - 1, &n);
    close(fd);
    if (!ok) return false;
    while (n > 0 && (buf[n - 1] == '\n' || buf[n - 1] == '\r')) {
        --n;
    }
    buf[n] = '\0';
    return true;
}

bool kindle_resolve_readonly_us_path(const char *path, char out[PATH_MAX]) {
    if (!path || !out) return false;
    if (strncmp(path, "/mnt/us/", 8) == 0) {
        static int base_us_ok = -1;
        if (base_us_ok < 0) {
            struct stat st;
            base_us_ok = (stat("/mnt/base-us", &st) == 0 && S_ISDIR(st.st_mode)) ? 1 : 0;
        }
        if (base_us_ok == 1) {
            char alt[PATH_MAX];
            if (snprintf(alt, sizeof(alt), "/mnt/base-us/%s", path + 8) < (int)sizeof(alt) &&
                access(alt, R_OK) == 0) {
                strcpy(out, alt);
                return true;
            }
        }
    }
    size_t len = strlen(path);
    if (len >= PATH_MAX) return false;
    memcpy(out, path, len + 1);
    return true;
}

static bool parse_i64_token(const char *s, size_t len, int64_t *out) {
    if (!s || !out || len == 0) return false;
    size_t start = 0;
    bool neg = false;
    if (s[0] == '-') {
        neg = true;
        start = 1;
        if (len == 1) return false;
    }
    uint64_t mag = 0;
    for (size_t i = start; i < len; ++i) {
        if (s[i] < '0' || s[i] > '9') return false;
        uint64_t d = (uint64_t)(s[i] - '0');
        if (mag > (uint64_t)(INT64_MAX - (int64_t)d) / 10ULL) return false;
        mag = mag * 10ULL + d;
    }
    *out = neg ? -(int64_t)mag : (int64_t)mag;
    return true;
}

bool kindle_parse_proc_stat_line(const char *line, pid_t expected_pid,
                                 struct kindle_proc_info *out) {
    if (!line || !out || expected_pid <= 0) return false;
    const char *lparen = strchr(line, '(');
    if (!lparen || lparen == line || lparen[-1] != ' ') return false;
    uint64_t parsed_pid = 0;
    if (!kindle_parse_u64_strict(line, (size_t)(lparen - line - 1), &parsed_pid)) return false;
    if ((pid_t)parsed_pid != expected_pid) return false;

    const char *rparen = strrchr(line, ')');
    if (!rparen || rparen <= lparen || rparen[1] != ' ') return false;
    const char *p = rparen + 2;

    /* Fields after ") ": 0=state, 1=ppid, 2=pgrp, 3=session, ..., 19=starttime */
    struct kindle_proc_info info;
    memset(&info, 0, sizeof(info));
    int field = 0;
    while (*p && field <= 19) {
        while (*p == ' ') ++p;
        if (!*p || *p == '\n') break;
        const char *tok = p;
        while (*p && *p != ' ' && *p != '\n' && *p != '\r') ++p;
        size_t tlen = (size_t)(p - tok);

        if (field == 0) {
            if (tlen != 1) return false;
            info.state = tok[0];
        } else if (field == 1 || field == 2 || field == 3) {
            int64_t v = 0;
            if (!parse_i64_token(tok, tlen, &v) || v < 0 || v > INT_MAX) return false;
            if (field == 1) info.ppid = (pid_t)v;
            else if (field == 2) info.pgrp = (pid_t)v;
            else info.session = (pid_t)v;
        } else if (field == 19) {
            if (!kindle_parse_u64_strict(tok, tlen, &info.birth)) return false;
        }
        ++field;
    }
    if (field <= 19) return false;
    *out = info;
    return true;
}

bool kindle_read_proc_info_at(const char *proc_root, pid_t pid,
                              struct kindle_proc_info *out) {
    if (!proc_root || pid <= 0 || !out) return false;
    char path[PATH_MAX];
    if (snprintf(path, sizeof(path), "%s/%d/stat", proc_root, (int)pid) >= (int)sizeof(path)) {
        return false;
    }
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return false;
    char buf[2048];
    size_t n = 0;
    bool ok = kindle_read_all_bounded(fd, buf, sizeof(buf) - 1, &n);
    close(fd);
    if (!ok || n == 0) return false;
    buf[n] = '\0';
    return kindle_parse_proc_stat_line(buf, pid, out);
}

bool kindle_read_proc_info(pid_t pid, struct kindle_proc_info *out) {
    return kindle_read_proc_info_at("/proc", pid, out);
}

static bool state_is_live(char state) {
    return state != '\0' && state != 'Z' && state != 'X' && state != 'x';
}

bool kindle_pid_alive_with_birth(pid_t pid, uint64_t expected_birth) {
    if (pid <= 1) return false;
    struct kindle_proc_info info;
    if (!kindle_read_proc_info(pid, &info)) return false;
    if (!state_is_live(info.state) || info.birth != expected_birth) return false;
    return kill(pid, 0) == 0 || errno == EPERM;
}

bool kindle_signal_owned_child(pid_t child_pid, pid_t parent_pid, int sig) {
    if (child_pid <= 1 || parent_pid <= 1) return false;
    struct kindle_proc_info info;
    if (!kindle_read_proc_info(child_pid, &info)) return false;
    if (info.ppid != parent_pid || !state_is_live(info.state)) return false;
    return kill(child_pid, sig) == 0;
}

void kindle_wm_list_init(struct kindle_wm_list *list) {
    if (list) list->count = 0;
}

bool kindle_wm_pause_pid(struct kindle_wm_list *list, pid_t pid) {
    if (!list || pid <= 1 || list->count >= KINDLE_LAUNCHER_MAX_PAUSED_WM) return false;
    for (size_t i = 0; i < list->count; ++i) {
        if (list->entries[i].pid == pid) return true;
    }
    struct kindle_proc_info info;
    if (!kindle_read_proc_info(pid, &info) || !state_is_live(info.state)) return false;
    if (kill(pid, SIGSTOP) != 0) return false;
    list->entries[list->count].pid = pid;
    list->entries[list->count].birth = info.birth;
    list->count += 1;
    return true;
}

size_t kindle_wm_resume_all(struct kindle_wm_list *list) {
    if (!list) return 0;
    size_t resumed = 0;
    for (size_t i = 0; i < list->count; ++i) {
        pid_t pid = list->entries[i].pid;
        uint64_t birth = list->entries[i].birth;
        struct kindle_proc_info info;
        if (kindle_read_proc_info(pid, &info) &&
            state_is_live(info.state) &&
            info.birth == birth &&
            kill(pid, SIGCONT) == 0) {
            ++resumed;
        }
    }
    list->count = 0;
    return resumed;
}

bool kindle_parse_prettyversion_file(const char *path, char *out_fw, size_t cap) {
    if (!path || !out_fw || cap < 2) return false;
    FILE *fp = fopen(path, "r");
    if (!fp) return false;
    char line[512];
    bool found = false;
    while (fgets(line, sizeof(line), fp) != NULL) {
        if (strncmp(line, "Kindle", 6) != 0) continue;
        const char *p = line + 6;
        while (*p == ' ' || *p == '\t') ++p;
        if (!isdigit((unsigned char)*p)) continue;
        size_t len = 0;
        while (p[len] && (isdigit((unsigned char)p[len]) || p[len] == '.')) {
            ++len;
        }
        if (len > 0 && len < cap) {
            memcpy(out_fw, p, len);
            out_fw[len] = '\0';
            found = true;
            break;
        }
    }
    fclose(fp);
    return found;
}

bool kindle_check_allowlist_file(const char *path, const char *profile, const char *firmware) {
    if (!path || !profile || !*profile || !firmware || !*firmware) return false;
    FILE *fp = fopen(path, "r");
    if (!fp) return false;
    char line[512];
    bool matched = false;
    while (fgets(line, sizeof(line), fp) != NULL) {
        char *p = line;
        while (*p == ' ' || *p == '\t') ++p;
        if (*p == '\0' || *p == '\n' || *p == '\r' || *p == '#') continue;

        char *tok1 = p;
        while (*p && *p != ' ' && *p != '\t' && *p != '\n' && *p != '\r') ++p;
        if (*p == '\0' || *p == '\n' || *p == '\r') continue;
        *p++ = '\0';

        while (*p == ' ' || *p == '\t') ++p;
        if (*p == '\0' || *p == '\n' || *p == '\r') continue;
        char *tok2 = p;
        while (*p && *p != ' ' && *p != '\t' && *p != '\n' && *p != '\r') ++p;
        char trailing = *p;
        *p = '\0';
        if (trailing != '\0' && trailing != '\n' && trailing != '\r') {
            ++p;
            while (*p == ' ' || *p == '\t') ++p;
            if (*p != '\0' && *p != '\n' && *p != '\r') continue;
        }

        if (strcmp(tok1, profile) == 0 && strcmp(tok2, firmware) == 0) {
            matched = true;
            break;
        }
    }
    fclose(fp);
    return matched;
}

static bool remove_lock_files(const char *lock_dir) {
    static const char *const k_files[] = {
        "pid", "pid.pending", "birth", "birth.pending", "nonce", "nonce.pending"
    };
    char path[PATH_MAX];
    for (size_t i = 0; i < sizeof(k_files) / sizeof(k_files[0]); ++i) {
        if (kindle_join_path(path, lock_dir, k_files[i])) {
            unlink(path);
        }
    }
    return rmdir(lock_dir) == 0 || errno == ENOENT;
}

bool kindle_lock_acquire(const char *lock_dir, pid_t owner_pid,
                         uint64_t owner_birth, const char *nonce) {
    if (!lock_dir || owner_pid <= 1 || !nonce || !*nonce) return false;
    for (int attempt = 0; attempt < 2; ++attempt) {
        if (mkdir(lock_dir, 0700) == 0) {
            char pid_buf[32];
            char birth_buf[32];
            snprintf(pid_buf, sizeof(pid_buf), "%d", (int)owner_pid);
            snprintf(birth_buf, sizeof(birth_buf), "%" PRIu64, owner_birth);
            if (!kindle_write_record_atomic(lock_dir, "pid", pid_buf) ||
                !kindle_write_record_atomic(lock_dir, "birth", birth_buf) ||
                !kindle_write_record_atomic(lock_dir, "nonce", nonce)) {
                remove_lock_files(lock_dir);
                return false;
            }
            return true;
        }
        if (errno != EEXIST || attempt > 0) return false;

        /* Check if existing lock owner is provably dead before reclaiming. */
        struct stat st;
        if (lstat(lock_dir, &st) != 0 || !S_ISDIR(st.st_mode)) return false;
        char pid_str[32];
        char birth_str[32];
        pid_t holder_pid = 0;
        uint64_t holder_birth = 0;
        if (!kindle_read_record_trimmed(lock_dir, "pid", pid_str, sizeof(pid_str)) ||
            !kindle_read_record_trimmed(lock_dir, "birth", birth_str, sizeof(birth_str)) ||
            !kindle_parse_pid_strict(pid_str, &holder_pid) ||
            !kindle_parse_u64_strict(birth_str, strlen(birth_str), &holder_birth)) {
            return false;
        }
        if (kindle_pid_alive_with_birth(holder_pid, holder_birth)) {
            return false;
        }
        if (!remove_lock_files(lock_dir)) {
            return false;
        }
    }
    return false;
}

bool kindle_lock_release(const char *lock_dir, pid_t owner_pid, const char *nonce) {
    if (!lock_dir || owner_pid <= 1 || !nonce || !*nonce) return false;
    char pid_str[32];
    char nonce_str[128];
    pid_t holder_pid = 0;
    if (!kindle_read_record_trimmed(lock_dir, "pid", pid_str, sizeof(pid_str)) ||
        !kindle_read_record_trimmed(lock_dir, "nonce", nonce_str, sizeof(nonce_str)) ||
        !kindle_parse_pid_strict(pid_str, &holder_pid)) {
        return false;
    }
    if (holder_pid != owner_pid || strcmp(nonce_str, nonce) != 0) {
        return false;
    }
    return remove_lock_files(lock_dir);
}

bool kindle_valid_hex32(const char *s) {
    if (!s) return false;
    for (size_t i = 0; i < 32; ++i) {
        unsigned char c = (unsigned char)s[i];
        if (!isxdigit(c)) return false;
    }
    return s[32] == '\0';
}

bool kindle_generate_nonce_hex32(char out[33]) {
    if (!out) return false;
    unsigned char raw[16];
    int fd = open("/dev/urandom", O_RDONLY | O_CLOEXEC);
    if (fd < 0) return false;
    size_t off = 0;
    while (off < sizeof(raw)) {
        ssize_t n = read(fd, raw + off, sizeof(raw) - off);
        if (n < 0) {
            if (errno == EINTR) continue;
            close(fd);
            return false;
        }
        if (n == 0) {
            close(fd);
            return false;
        }
        off += (size_t)n;
    }
    close(fd);
    static const char k_hex[] = "0123456789abcdef";
    for (size_t i = 0; i < sizeof(raw); ++i) {
        out[2 * i] = k_hex[(raw[i] >> 4) & 0x0f];
        out[2 * i + 1] = k_hex[raw[i] & 0x0f];
    }
    out[32] = '\0';
    return true;
}

bool kindle_read_uptime_str(char *out, size_t cap) {
    if (!out || cap < 2) return false;
    int fd = open("/proc/uptime", O_RDONLY | O_CLOEXEC);
    if (fd >= 0) {
        char buf[64];
        size_t len = 0;
        bool ok = kindle_read_all_bounded(fd, buf, sizeof(buf), &len);
        close(fd);
        if (ok && len > 0) {
            size_t end = 0;
            while (end < len && !isspace((unsigned char)buf[end])) ++end;
            if (end > 0 && end < cap) {
                memcpy(out, buf, end);
                out[end] = '\0';
                return true;
            }
        }
    }
    uint64_t ms = kindle_monotonic_ms();
    int n = snprintf(out, cap, "%" PRIu64 ".%03" PRIu64,
                     (uint64_t)(ms / UINT64_C(1000)),
                     (uint64_t)(ms % UINT64_C(1000)));
    return n > 0 && (size_t)n < cap;
}

const char *kindle_parse_device_profile(const char *raw) {
    if (!raw) return NULL;
    while (*raw && isspace((unsigned char)*raw)) ++raw;
    size_t len = strlen(raw);
    while (len > 0 && isspace((unsigned char)raw[len - 1])) --len;
    if (len == 0 || len >= 32) return NULL;
    char lower[32];
    for (size_t i = 0; i < len; ++i) {
        lower[i] = (char)tolower((unsigned char)raw[i]);
    }
    lower[len] = '\0';
    if (strcmp(lower, "scribe") == 0 || strcmp(lower, "ksc") == 0 ||
        strcmp(lower, "kindle-scribe") == 0) {
        return "scribe";
    }
    if (strcmp(lower, "paperwhite") == 0 || strcmp(lower, "kpw6") == 0 ||
        strcmp(lower, "pw6") == 0 || strcmp(lower, "paperwhite6") == 0 ||
        strcmp(lower, "kindle-paperwhite") == 0) {
        return "paperwhite";
    }
    return NULL;
}

bool kindle_find_in_path(const char *name, char out[PATH_MAX]) {
    if (!name || !*name) return false;
    char scratch[PATH_MAX];
    char *dst = out ? out : scratch;
    if (strchr(name, '/')) {
        if (access(name, X_OK) != 0) return false;
        size_t n = strlen(name);
        if (n >= PATH_MAX) return false;
        memcpy(dst, name, n + 1);
        return true;
    }
    const char *path_env = getenv("PATH");
    if (!path_env || !*path_env) {
        path_env = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
    }
    const char *p = path_env;
    while (*p) {
        const char *colon = strchr(p, ':');
        size_t dir_len = colon ? (size_t)(colon - p) : strlen(p);
        char dir[PATH_MAX];
        if (dir_len == 0) {
            dir[0] = '.';
            dir[1] = '\0';
        } else if (dir_len < sizeof(dir)) {
            memcpy(dir, p, dir_len);
            dir[dir_len] = '\0';
        } else {
            dir[0] = '\0';
        }
        if (dir[0] != '\0' && kindle_join_path(dst, dir, name) && access(dst, X_OK) == 0) {
            struct stat st;
            if (stat(dst, &st) == 0 && S_ISREG(st.st_mode)) {
                return true;
            }
        }
        if (!colon) break;
        p = colon + 1;
    }
    return false;
}

bool kindle_run_cmd_capture(const char *bin, char *const argv[],
                            char *out, size_t out_cap,
                            unsigned timeout_ms, int *out_exit_code) {
    if (out && out_cap > 0) out[0] = '\0';
    if (out_exit_code) *out_exit_code = -1;
    if (!bin || !*bin || !argv || !argv[0]) return false;

    int pipefd[2] = {-1, -1};
    if (pipe(pipefd) != 0) return false;
    (void)fcntl(pipefd[0], F_SETFD, FD_CLOEXEC);
    (void)fcntl(pipefd[1], F_SETFD, FD_CLOEXEC);
    int fl = fcntl(pipefd[0], F_GETFL, 0);
    if (fl >= 0) (void)fcntl(pipefd[0], F_SETFL, fl | O_NONBLOCK);

    pid_t pid = fork();
    if (pid < 0) {
        close(pipefd[0]);
        close(pipefd[1]);
        return false;
    }
    if (pid == 0) {
        (void)setpgid(0, 0);
        int devnull = open("/dev/null", O_RDWR);
        if (devnull >= 0) {
            (void)dup2(devnull, STDIN_FILENO);
            if (devnull > STDERR_FILENO) close(devnull);
        }
        (void)dup2(pipefd[1], STDOUT_FILENO);
        (void)dup2(pipefd[1], STDERR_FILENO);
        close(pipefd[0]);
        close(pipefd[1]);
        execv(bin, argv);
        _exit(127);
    }

    close(pipefd[1]);
    uint64_t deadline = kindle_monotonic_ms() + (timeout_ms > 0 ? timeout_ms : 1000U);
    size_t used = 0;
    bool pipe_open = true;
    bool timed_out = false;
    int status = 0;
    bool reaped = false;

    while (!reaped || pipe_open) {
        if (pipe_open) {
            char chunk[512];
            for (;;) {
                ssize_t n = read(pipefd[0], chunk, sizeof(chunk));
                if (n > 0) {
                    if (out && out_cap > 1 && used < out_cap - 1) {
                        size_t avail = (out_cap - 1) - used;
                        size_t copy = (size_t)n < avail ? (size_t)n : avail;
                        memcpy(out + used, chunk, copy);
                        used += copy;
                        out[used] = '\0';
                    }
                } else if (n == 0) {
                    pipe_open = false;
                    break;
                } else if (errno == EINTR) {
                    continue;
                } else {
                    break;
                }
            }
        }
        if (!reaped) {
            pid_t r = waitpid(pid, &status, WNOHANG);
            if (r == pid) {
                reaped = true;
                continue;
            }
        }
        if (reaped && !pipe_open) break;

        uint64_t now = kindle_monotonic_ms();
        if (now >= deadline) {
            timed_out = true;
            break;
        }
        uint64_t rem = deadline - now;
        int wait_ms = rem > 25ULL ? 25 : (int)rem;
        if (pipe_open) {
            struct pollfd pfd = { .fd = pipefd[0], .events = POLLIN | POLLHUP };
            (void)poll(&pfd, 1, wait_ms);
        } else {
            kindle_sleep_ms((unsigned)wait_ms);
        }
    }

    close(pipefd[0]);
    if (!reaped) {
        (void)kill(-pid, SIGKILL);
        (void)kill(pid, SIGKILL);
        for (int tries = 0; tries < 20; ++tries) {
            if (waitpid(pid, &status, WNOHANG) == pid) {
                reaped = true;
                break;
            }
            kindle_sleep_ms(10);
        }
    }
    if (timed_out || !reaped) return false;
    if (WIFEXITED(status)) {
        if (out_exit_code) *out_exit_code = WEXITSTATUS(status);
        return true;
    }
    return false;
}

bool kindle_wm_scan_proc_at(const char *proc_root, const char *comm_name,
                            struct kindle_wm_scan_result *out) {
    if (!proc_root || !comm_name || !*comm_name || !out) return false;
    memset(out, 0, sizeof(*out));
    DIR *dir = opendir(proc_root);
    if (!dir) return false;
    struct dirent *ent;
    while ((ent = readdir(dir)) != NULL) {
        pid_t pid = 0;
        if (!kindle_parse_pid_strict(ent->d_name, &pid)) continue;
        char comm_path[PATH_MAX];
        int n = snprintf(comm_path, sizeof(comm_path), "%s/%d/comm", proc_root, (int)pid);
        if (n <= 0 || (size_t)n >= sizeof(comm_path)) continue;
        int fd = open(comm_path, O_RDONLY | O_CLOEXEC);
        if (fd < 0) continue;
        char comm_buf[64];
        size_t len = 0;
        bool ok = kindle_read_all_bounded(fd, comm_buf, sizeof(comm_buf), &len);
        close(fd);
        if (!ok) continue;
        while (len > 0 && (comm_buf[len - 1] == '\n' || comm_buf[len - 1] == '\r')) {
            comm_buf[--len] = '\0';
        }
        if (strcmp(comm_buf, comm_name) != 0) continue;

        struct kindle_proc_info info;
        if (!kindle_read_proc_info_at(proc_root, pid, &info)) continue;
        if (info.state == 'Z' || info.state == 'X') continue;
        if (info.state == 'T' || info.state == 't') {
            out->any_stopped = true;
        } else {
            out->any_running = true;
        }
        if (out->count < KINDLE_LAUNCHER_MAX_PAUSED_WM) {
            out->pids[out->count++] = pid;
        }
    }
    closedir(dir);
    return true;
}

bool kindle_wm_scan_proc(const char *comm_name, struct kindle_wm_scan_result *out) {
    return kindle_wm_scan_proc_at("/proc", comm_name, out);
}

static bool valid_private_leaf(const char *name) {
    if (!name || !*name || name[0] == '.') return false;
    size_t len = strlen(name);
    if (len > 64) return false;
    for (size_t i = 0; i < len; ++i) {
        if (name[i] == '/') return false;
    }
    return true;
}

bool kindle_private_dir_open(const char *path, struct kindle_private_dir *out) {
    if (!path || !*path || !out) return false;
    size_t len = strlen(path);
    if (len >= sizeof(out->path)) return false;
    memset(out, 0, sizeof(*out));
    out->fd = -1;
    int fd = open(path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC);
    if (fd < 0) return false;
    struct stat st;
    if (fstat(fd, &st) != 0 || !S_ISDIR(st.st_mode) ||
        st.st_uid != geteuid() || (st.st_mode & 0077) != 0) {
        close(fd);
        return false;
    }
    out->fd = fd;
    out->dev = st.st_dev;
    out->ino = st.st_ino;
    memcpy(out->path, path, len + 1);
    return true;
}

bool kindle_private_dir_is_current(const struct kindle_private_dir *dir) {
    if (!dir || dir->fd < 0) return false;
    struct stat st;
    if (lstat(dir->path, &st) != 0 || !S_ISDIR(st.st_mode)) return false;
    return st.st_dev == dir->dev && st.st_ino == dir->ino &&
           st.st_uid == geteuid() && (st.st_mode & 0077) == 0;
}

bool kindle_private_dir_read_trimmed(const struct kindle_private_dir *dir,
                                     const char *name, char *buf, size_t cap) {
    if (!kindle_private_dir_is_current(dir) || !valid_private_leaf(name) || !buf || cap < 2) {
        return false;
    }
    int fd = openat(dir->fd, name, O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK);
    if (fd < 0) return false;
    struct stat st;
    if (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode) ||
        st.st_uid != geteuid() || (st.st_mode & 0077) != 0) {
        close(fd);
        return false;
    }
    size_t len = 0;
    bool ok = kindle_read_all_bounded(fd, buf, cap, &len);
    close(fd);
    if (!ok) return false;
    while (len > 0 && (buf[len - 1] == '\n' || buf[len - 1] == '\r')) {
        buf[--len] = '\0';
    }
    return true;
}

bool kindle_private_dir_write_atomic(const struct kindle_private_dir *dir,
                                     const char *name, const char *value) {
    if (!kindle_private_dir_is_current(dir) || !valid_private_leaf(name) || !value) {
        return false;
    }
    char tmp_name[128];
    int n = snprintf(tmp_name, sizeof(tmp_name), ".%s.pending.%d", name, (int)getpid());
    if (n <= 0 || (size_t)n >= sizeof(tmp_name)) return false;
    (void)unlinkat(dir->fd, tmp_name, 0);
    int fd = openat(dir->fd, tmp_name,
                    O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC, 0600);
    if (fd < 0) return false;
    size_t vlen = strlen(value);
    bool ok = kindle_write_all_fd(fd, value, vlen) && kindle_write_all_fd(fd, "\n", 1);
    if (ok) (void)fsync(fd);
    if (close(fd) != 0) ok = false;
    if (!ok || renameat(dir->fd, tmp_name, dir->fd, name) != 0) {
        (void)unlinkat(dir->fd, tmp_name, 0);
        return false;
    }
    return true;
}

void kindle_private_dir_close(struct kindle_private_dir *dir) {
    if (!dir) return;
    if (dir->fd >= 0) {
        close(dir->fd);
        dir->fd = -1;
    }
}
