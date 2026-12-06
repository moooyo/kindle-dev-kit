#define _GNU_SOURCE
#include "kindle_display_ctl.h"

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

void kindle_display_ctl_init(struct kindle_display_ctl *ctl) {
    if (!ctl) return;
    memset(ctl, 0, sizeof(*ctl));
    kindle_wm_list_init(&ctl->wm_list);
}

void kindle_statusbar_probe_init(struct kindle_statusbar_probe *probe) {
    if (!probe) return;
    probe->pid = 0;
    probe->fd = -1;
}

bool kindle_display_has_statusbar_tools(void) {
    return kindle_find_in_path("status", NULL) &&
           kindle_find_in_path("stop", NULL) &&
           kindle_find_in_path("start", NULL);
}

bool kindle_display_statusbar_probe_start(struct kindle_statusbar_probe *probe) {
    if (!probe) return false;
    kindle_statusbar_probe_init(probe);

    char status_bin[PATH_MAX];
    if (!kindle_find_in_path("status", status_bin) ||
        !kindle_find_in_path("stop", NULL) ||
        !kindle_find_in_path("start", NULL)) {
        return false;
    }

    int pipefd[2] = { -1, -1 };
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
        char *argv[] = { status_bin, (char *)"statusbar", NULL };
        execv(status_bin, argv);
        _exit(127);
    }
    close(pipefd[1]);
    probe->pid = pid;
    probe->fd = pipefd[0];
    return true;
}

void kindle_display_statusbar_probe_abort(struct kindle_statusbar_probe *probe) {
    if (!probe) return;
    if (probe->fd >= 0) {
        close(probe->fd);
        probe->fd = -1;
    }
    if (probe->pid > 1) {
        (void)kill(-probe->pid, SIGKILL);
        (void)kill(probe->pid, SIGKILL);
        int status = 0;
        for (int tries = 0; tries < 20; ++tries) {
            if (waitpid(probe->pid, &status, WNOHANG) == probe->pid) break;
            kindle_sleep_ms(10);
        }
        probe->pid = 0;
    }
}

static bool drain_statusbar_probe(struct kindle_statusbar_probe *probe,
                                  char *out, size_t out_cap,
                                  unsigned timeout_ms, int *exit_code_out) {
    if (out && out_cap > 0) out[0] = '\0';
    if (exit_code_out) *exit_code_out = -1;
    if (!probe || probe->pid <= 1) return false;

    uint64_t deadline = kindle_monotonic_ms() + (timeout_ms > 0 ? timeout_ms : 2000U);
    size_t used = 0;
    bool pipe_open = (probe->fd >= 0);
    bool reaped = false;
    bool timed_out = false;
    int status = 0;

    while (!reaped || pipe_open) {
        if (pipe_open) {
            char chunk[256];
            for (;;) {
                ssize_t n = read(probe->fd, chunk, sizeof(chunk));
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
            pid_t r = waitpid(probe->pid, &status, WNOHANG);
            if (r == probe->pid) {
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
            struct pollfd pfd = { .fd = probe->fd, .events = POLLIN | POLLHUP };
            (void)poll(&pfd, 1, wait_ms);
        } else {
            kindle_sleep_ms((unsigned)wait_ms);
        }
    }

    if (probe->fd >= 0) {
        close(probe->fd);
        probe->fd = -1;
    }
    if (!reaped) {
        (void)kill(-probe->pid, SIGKILL);
        (void)kill(probe->pid, SIGKILL);
        for (int tries = 0; tries < 20; ++tries) {
            if (waitpid(probe->pid, &status, WNOHANG) == probe->pid) {
                reaped = true;
                break;
            }
            kindle_sleep_ms(10);
        }
    }
    probe->pid = 0;
    if (timed_out || !reaped || !WIFEXITED(status)) return false;
    if (exit_code_out) *exit_code_out = WEXITSTATUS(status);
    return true;
}

bool kindle_display_statusbar_quiesce(struct kindle_display_ctl *ctl,
                                      struct kindle_statusbar_probe *probe,
                                      unsigned timeout_ms,
                                      bool strict_stop,
                                      bool verify_quiesced) {
    if (!ctl) return false;
    ctl->statusbar_stopped = false;
    ctl->statusbar_quiesced = false;

    char status_bin[PATH_MAX], stop_bin[PATH_MAX];
    if (!kindle_find_in_path("status", status_bin) ||
        !kindle_find_in_path("stop", stop_bin) ||
        !kindle_find_in_path("start", NULL)) {
        if (probe) kindle_display_statusbar_probe_abort(probe);
        return true;
    }

    char out[256] = { 0 };
    int rc = -1;
    bool status_ok = false;
    if (probe && probe->pid > 1) {
        status_ok = drain_statusbar_probe(probe, out, sizeof(out), timeout_ms, &rc);
    } else {
        char *st_argv[] = { status_bin, (char *)"statusbar", NULL };
        status_ok = kindle_run_cmd_capture(status_bin, st_argv, out, sizeof(out), timeout_ms, &rc);
    }

    if (!status_ok || rc != 0) {
        return true;
    }

    if (strstr(out, "start/running") != NULL) {
        char stop_out[256] = { 0 };
        int stop_rc = -1;
        char *sp_argv[] = { stop_bin, (char *)"statusbar", NULL };
        bool stop_ok = kindle_run_cmd_capture(stop_bin, sp_argv, stop_out, sizeof(stop_out),
                                              timeout_ms, &stop_rc);
        if (stop_ok && stop_rc == 0) {
            ctl->statusbar_stopped = true;
            ctl->statusbar_restore_required = true;
            if (strstr(stop_out, "stop/waiting") != NULL) {
                ctl->statusbar_quiesced = true;
            } else if (verify_quiesced) {
                char check_out[256] = { 0 };
                int check_rc = -1;
                char *chk_argv[] = { status_bin, (char *)"statusbar", NULL };
                if (kindle_run_cmd_capture(status_bin, chk_argv, check_out, sizeof(check_out),
                                           timeout_ms, &check_rc) &&
                    check_rc == 0 && strstr(check_out, "stop/waiting") != NULL) {
                    ctl->statusbar_quiesced = true;
                }
            }
            return true;
        }
        ctl->statusbar_restore_required = true;
        return !strict_stop;
    }

    if (strstr(out, "stop/waiting") != NULL) {
        ctl->statusbar_quiesced = true;
    }
    return true;
}

bool kindle_display_statusbar_restore(struct kindle_display_ctl *ctl,
                                      unsigned timeout_ms) {
    if (!ctl) return false;
    if (!ctl->statusbar_stopped && !ctl->statusbar_restore_required) {
        ctl->statusbar_quiesced = false;
        return true;
    }
    char start_bin[PATH_MAX];
    if (!kindle_find_in_path("start", start_bin)) {
        ctl->statusbar_stopped = false;
        ctl->statusbar_quiesced = false;
        ctl->statusbar_restore_required = false;
        return true;
    }
    char *argv[] = { start_bin, (char *)"statusbar", NULL };
    int rc = -1;
    bool ok = kindle_run_cmd_capture(start_bin, argv, NULL, 0, timeout_ms, &rc) && rc == 0;
    if (ok) {
        ctl->statusbar_stopped = false;
        ctl->statusbar_quiesced = false;
        ctl->statusbar_restore_required = false;
    }
    return ok;
}

bool kindle_display_pause_wm_pids(struct kindle_display_ctl *ctl,
                                  const pid_t *pids, size_t count,
                                  bool strict) {
    if (!ctl) return false;
    for (size_t i = 0; i < count; ++i) {
        pid_t pid = pids[i];
        if (pid <= 1) continue;
        struct kindle_proc_info info;
        if (!kindle_read_proc_info(pid, &info)) continue;
        if (info.state != 'R' && info.state != 'S' &&
            info.state != 'D' && info.state != 'I') {
            continue;
        }
        if (!kindle_wm_pause_pid(&ctl->wm_list, pid) && strict) {
            return false;
        }
    }
    return true;
}

bool kindle_display_pause_wm_comm(struct kindle_display_ctl *ctl,
                                  const char *comm_name,
                                  bool strict) {
    if (!ctl || !comm_name || !*comm_name) return false;
    struct kindle_wm_scan_result scan;
    if (!kindle_wm_scan_proc(comm_name, &scan)) return true;
    return kindle_display_pause_wm_pids(ctl, scan.pids, scan.count, strict);
}

bool kindle_display_resume_wm(struct kindle_display_ctl *ctl) {
    if (!ctl) return false;
    size_t before = ctl->wm_list.count;
    if (before == 0) return true;
    size_t resumed = kindle_wm_resume_all(&ctl->wm_list);
    return resumed == before;
}

bool kindle_display_xrefresh(char *const argv_override[], unsigned timeout_ms) {
    char bin[PATH_MAX];
    if (!kindle_find_in_path("xrefresh", bin)) return true;
    char *default_argv[] = { bin, NULL };
    char *const *argv = argv_override ? argv_override : default_argv;
    int rc = -1;
    return kindle_run_cmd_capture(bin, argv, NULL, 0, timeout_ms, &rc) && rc == 0;
}
