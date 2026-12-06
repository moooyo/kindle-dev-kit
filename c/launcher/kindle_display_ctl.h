/* Shared static C11 Kindle display takeover and restoration helpers.
 *
 * Unifies Upstart `statusbar` async pre-probe + stop/start, birth-verified
 * window-manager (`awesome`) SIGSTOP/SIGCONT pause/resume, and `xrefresh`
 * restoration across Aidoku, BiliComics, and WeRead.
 */
#ifndef KINDLE_DISPLAY_CTL_H
#define KINDLE_DISPLAY_CTL_H

#include "kindle_launcher.h"

#include <stdbool.h>
#include <stddef.h>
#include <sys/types.h>

#ifdef __cplusplus
extern "C" {
#endif

struct kindle_statusbar_probe {
    pid_t pid;
    int fd;
};

struct kindle_display_ctl {
    bool display_owned;
    bool statusbar_stopped;
    bool statusbar_quiesced;
    bool statusbar_restore_required;
    struct kindle_wm_list wm_list;
};

void kindle_display_ctl_init(struct kindle_display_ctl *ctl);
void kindle_statusbar_probe_init(struct kindle_statusbar_probe *probe);

/* Return true when Upstart `status`, `stop`, and `start` exist in PATH. */
bool kindle_display_has_statusbar_tools(void);

/* Launch an asynchronous read-only `status statusbar` probe so callers can
 * overlap it with frame-guard initialization or startup snapshot queries. */
bool kindle_display_statusbar_probe_start(struct kindle_statusbar_probe *probe);
void kindle_display_statusbar_probe_abort(struct kindle_statusbar_probe *probe);

/* Complete the async probe (or run synchronous `status statusbar` if `probe`
 * is NULL/inactive) and stop `statusbar` when `start/running`.
 * Sets `ctl->statusbar_stopped`, `ctl->statusbar_quiesced`, and
 * `ctl->statusbar_restore_required`.
 * When `strict_stop` is true, returns false if `stop statusbar` fails or times
 * out (leaving `ctl->statusbar_restore_required = true` for cleanup). */
bool kindle_display_statusbar_quiesce(struct kindle_display_ctl *ctl,
                                      struct kindle_statusbar_probe *probe,
                                      unsigned timeout_ms,
                                      bool strict_stop,
                                      bool verify_quiesced);

/* Restart `statusbar` if `ctl->statusbar_stopped || ctl->statusbar_restore_required`.
 * Returns true if restoration was unnecessary or `start statusbar` exited 0. */
bool kindle_display_statusbar_restore(struct kindle_display_ctl *ctl,
                                      unsigned timeout_ms);

/* Pause running WM PIDs (from a caller-supplied list or via `/proc` scan).
 * Skips PIDs already stopped or exited. When `strict` is true, returns false
 * if pausing any running PID fails to confirm SIGSTOP. */
bool kindle_display_pause_wm_pids(struct kindle_display_ctl *ctl,
                                  const pid_t *pids, size_t count,
                                  bool strict);
bool kindle_display_pause_wm_comm(struct kindle_display_ctl *ctl,
                                  const char *comm_name,
                                  bool strict);

/* Resume all birth-verified paused WM processes in `ctl->wm_list`.
 * Returns true when every paused entry was resumed (or list was empty). */
bool kindle_display_resume_wm(struct kindle_display_ctl *ctl);

/* Run `xrefresh` (when found in PATH) with optional custom argv (starting at
 * argv[0] = "xrefresh", NULL-terminated). When `argv_override` is NULL, runs
 * `xrefresh` with no arguments. Returns true if `xrefresh` is absent or exits 0. */
bool kindle_display_xrefresh(char *const argv_override[], unsigned timeout_ms);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_DISPLAY_CTL_H */
