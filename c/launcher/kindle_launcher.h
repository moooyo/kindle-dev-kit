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

/* Nonce/token, uptime trace, and canonical device-profile helpers */
bool kindle_valid_hex32(const char *s);
bool kindle_generate_nonce_hex32(char out[33]);
bool kindle_read_uptime_str(char *out, size_t cap);
/* Normalize a Kindle device profile string (`scribe`, `paperwhite`, `kpw6`,
 * `pw6`, `ksc`) into canonical `"scribe"` or `"paperwhite"`, or NULL. */
const char *kindle_parse_device_profile(const char *raw);

/* PATH lookup, bounded command capture, and /proc WM process discovery */
bool kindle_find_in_path(const char *name, char out[PATH_MAX]);
bool kindle_run_cmd_capture(const char *bin, char *const argv[],
                            char *out, size_t out_cap,
                            unsigned timeout_ms, int *out_exit_code);

struct kindle_wm_scan_result {
    pid_t pids[KINDLE_LAUNCHER_MAX_PAUSED_WM];
    size_t count;
    bool any_running;
    bool any_stopped;
};

bool kindle_wm_scan_proc_at(const char *proc_root, const char *comm_name,
                            struct kindle_wm_scan_result *out);
bool kindle_wm_scan_proc(const char *comm_name, struct kindle_wm_scan_result *out);

/* dirfd-pinned 0700 private record directory (immune to symlink/path swaps) */
struct kindle_private_dir {
    int fd;
    dev_t dev;
    ino_t ino;
    char path[PATH_MAX];
};

bool kindle_private_dir_open(const char *path, struct kindle_private_dir *out);
bool kindle_private_dir_is_current(const struct kindle_private_dir *dir);
bool kindle_private_dir_read_trimmed(const struct kindle_private_dir *dir,
                                     const char *name, char *buf, size_t cap);
bool kindle_private_dir_write_atomic(const struct kindle_private_dir *dir,
                                     const char *name, const char *value);
void kindle_private_dir_close(struct kindle_private_dir *dir);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_LAUNCHER_H */
