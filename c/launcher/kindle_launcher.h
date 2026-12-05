/* Shared static C11 Kindle launcher primitives for Aidoku, BiliComics, and WeRead.
 *
 * Covers monotonic timing, strict integer/PID parsing, bounded I/O, atomic
 * record writes, `/proc/<pid>/stat` kernel snapshots (immune to spaces or
 * parentheses in `comm`), PID-reuse-safe child signaling, WM (`awesome` /
 * `KPPMainApp`) SIGSTOP/SIGCONT tracking, `/etc/prettyversion.txt` + allowlist
 * parsing, and atomic `0700` lock-directory acquisition/release.
 */
#ifndef KINDLE_LAUNCHER_H
#define KINDLE_LAUNCHER_H

#include <limits.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <sys/types.h>

#ifdef __cplusplus
extern "C" {
#endif

#define KINDLE_LAUNCHER_MAX_PAUSED_WM 32

struct kindle_proc_info {
    char state;
    pid_t ppid;
    pid_t pgrp;
    pid_t session;
    uint64_t birth;
};

struct kindle_wm_entry {
    pid_t pid;
    uint64_t birth;
};

struct kindle_wm_list {
    struct kindle_wm_entry entries[KINDLE_LAUNCHER_MAX_PAUSED_WM];
    size_t count;
};

/* Timing & strict parsing */
uint64_t kindle_monotonic_ms(void);
void kindle_sleep_us(unsigned us);
void kindle_sleep_ms(unsigned ms);
bool kindle_parse_u64_strict(const char *s, size_t len, uint64_t *out);
bool kindle_parse_pid_strict(const char *s, pid_t *out);

/* Safe I/O, path, and atomic record helpers */
bool kindle_write_all_fd(int fd, const void *buf, size_t len);
bool kindle_read_all_bounded(int fd, char *buf, size_t cap, size_t *out_len);
bool kindle_mkdir_p(const char *path, mode_t mode);
bool kindle_join_path(char out[PATH_MAX], const char *base, const char *leaf);
bool kindle_write_record_atomic(const char *dir, const char *name, const char *value);
bool kindle_read_record_trimmed(const char *dir, const char *name, char *buf, size_t cap);

/* Prefer Kindle's kernel VFAT mount (/mnt/base-us) for read-only probes under
 * /mnt/us to avoid waking fsp FUSE during cold start. Never use for writes. */
bool kindle_resolve_readonly_us_path(const char *path, char out[PATH_MAX]);

/* Kernel /proc/<pid>/stat snapshots & PID-reuse-safe process control */
bool kindle_parse_proc_stat_line(const char *line, pid_t expected_pid,
                                 struct kindle_proc_info *out);
bool kindle_read_proc_info_at(const char *proc_root, pid_t pid,
                              struct kindle_proc_info *out);
bool kindle_read_proc_info(pid_t pid, struct kindle_proc_info *out);
bool kindle_pid_alive_with_birth(pid_t pid, uint64_t expected_birth);
bool kindle_signal_owned_child(pid_t child_pid, pid_t parent_pid, int sig);

/* WM pause/resume tracking (SIGSTOP / birth-verified SIGCONT) */
void kindle_wm_list_init(struct kindle_wm_list *list);
bool kindle_wm_pause_pid(struct kindle_wm_list *list, pid_t pid);
size_t kindle_wm_resume_all(struct kindle_wm_list *list);

/* Firmware version & two-column profile/firmware allowlist */
bool kindle_parse_prettyversion_file(const char *path, char *out_fw, size_t cap);
bool kindle_check_allowlist_file(const char *path, const char *profile, const char *firmware);

/* Atomic lock-directory protocol (`pid`, `birth`, `nonce` records) */
bool kindle_lock_acquire(const char *lock_dir, pid_t owner_pid,
                         uint64_t owner_birth, const char *nonce);
bool kindle_lock_release(const char *lock_dir, pid_t owner_pid, const char *nonce);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_LAUNCHER_H */
