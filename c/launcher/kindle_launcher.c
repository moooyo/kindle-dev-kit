#define _GNU_SOURCE
#include "kindle_launcher.h"

#include <ctype.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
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
