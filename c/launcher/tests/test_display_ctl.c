#define _GNU_SOURCE
#include "../kindle_display_ctl.h"

#include <assert.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

static void write_exec_script(const char *path, const char *body) {
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0755);
    assert(fd >= 0);
    assert(kindle_write_all_fd(fd, body, strlen(body)));
    close(fd);
}

static void test_statusbar_async_probe_stop_restore_and_xrefresh(void) {
    char tmpl[] = "/tmp/kindle-disp-test.XXXXXX";
    char *dir = mkdtemp(tmpl);
    assert(dir != NULL);

    char bin[PATH_MAX], state[PATH_MAX], trace[PATH_MAX];
    char p_status[PATH_MAX], p_stop[PATH_MAX], p_start[PATH_MAX], p_xr[PATH_MAX];
    assert(kindle_join_path(bin, dir, "bin"));
    assert(mkdir(bin, 0700) == 0);
    assert(kindle_join_path(state, dir, "sb.state"));
    assert(kindle_join_path(trace, dir, "trace.log"));
    assert(kindle_join_path(p_status, bin, "status"));
    assert(kindle_join_path(p_stop, bin, "stop"));
    assert(kindle_join_path(p_start, bin, "start"));
    assert(kindle_join_path(p_xr, bin, "xrefresh"));

    char body[PATH_MAX * 2 + 128];
    assert(snprintf(body, sizeof(body), "#!/bin/sh\ncat '%s'\n", state) < (int)sizeof(body));
    write_exec_script(p_status, body);
    assert(snprintf(body, sizeof(body),
                    "#!/bin/sh\necho stop:$* >>'%s'\necho 'stop/waiting' >'%s'\necho 'stop/waiting'\n",
                    trace, state) < (int)sizeof(body));
    write_exec_script(p_stop, body);
    assert(snprintf(body, sizeof(body),
                    "#!/bin/sh\necho start:$* >>'%s'\necho 'start/running, process 99' >'%s'\n",
                    trace, state) < (int)sizeof(body));
    write_exec_script(p_start, body);
    assert(snprintf(body, sizeof(body), "#!/bin/sh\necho xrefresh:$* >>'%s'\n", trace) < (int)sizeof(body));
    write_exec_script(p_xr, body);

    const char *old_path = getenv("PATH");
    char saved_path[4096];
    snprintf(saved_path, sizeof(saved_path), "%s", old_path ? old_path : "/usr/bin:/bin");
    char new_path[PATH_MAX + sizeof(saved_path) + 4];
    assert(snprintf(new_path, sizeof(new_path), "%s:%s", bin, saved_path) < (int)sizeof(new_path));
    assert(setenv("PATH", new_path, 1) == 0);

    assert(kindle_display_has_statusbar_tools());
    assert(kindle_find_in_path("xrefresh", NULL));

    /* Case 1: statusbar running -> async probe + quiesce + restore + xrefresh. */
    assert(kindle_write_record_atomic(dir, "sb.state", "start/running, process 123\n"));
    struct kindle_display_ctl ctl;
    kindle_display_ctl_init(&ctl);
    struct kindle_statusbar_probe probe;
    assert(kindle_display_statusbar_probe_start(&probe));
    assert(kindle_display_statusbar_quiesce(&ctl, &probe, 2000, true, true));
    assert(ctl.statusbar_stopped && ctl.statusbar_quiesced && ctl.statusbar_restore_required);
    assert(kindle_display_statusbar_restore(&ctl, 2000));
    assert(!ctl.statusbar_stopped && !ctl.statusbar_restore_required);
    assert(kindle_display_xrefresh(NULL, 2000));

    /* Case 2: statusbar already stop/waiting -> skips stop and start. */
    assert(kindle_write_record_atomic(dir, "sb.state", "stop/waiting\n"));
    kindle_display_ctl_init(&ctl);
    assert(kindle_display_statusbar_quiesce(&ctl, NULL, 2000, true, true));
    assert(!ctl.statusbar_stopped && ctl.statusbar_quiesced && !ctl.statusbar_restore_required);
    assert(!ctl.statusbar_used_dbus);
    assert(kindle_display_statusbar_restore(&ctl, 2000));

    /* Case 2b: upstart_socket = "none" explicitly forces PATH fallback. */
    assert(kindle_write_record_atomic(dir, "sb.state", "start/running, process 456\n"));
    kindle_display_ctl_init(&ctl);
    ctl.upstart_socket = "none";
    assert(!kindle_display_statusbar_quiesce_dbus(&ctl, "none", 2000, true, true));
    assert(kindle_display_statusbar_quiesce(&ctl, NULL, 2000, true, true));
    assert(ctl.statusbar_stopped && ctl.statusbar_quiesced && ctl.statusbar_restore_required);
    assert(!ctl.statusbar_used_dbus);
    assert(kindle_display_statusbar_restore(&ctl, 2000));
    assert(!ctl.statusbar_stopped && !ctl.statusbar_restore_required);

    /* Case 2c: unreachable Upstart socket falls back cleanly to PATH tools. */
    char missing_sock[PATH_MAX];
    assert(kindle_join_path(missing_sock, dir, "missing-upstart.sock"));
    assert(kindle_write_record_atomic(dir, "sb.state", "start/running, process 789\n"));
    kindle_display_ctl_init(&ctl);
    ctl.upstart_socket = missing_sock;
    assert(!kindle_display_statusbar_quiesce_dbus(&ctl, missing_sock, 500, true, true));
    assert(kindle_display_statusbar_quiesce(&ctl, NULL, 2000, true, true));
    assert(ctl.statusbar_stopped && ctl.statusbar_quiesced && ctl.statusbar_restore_required);
    assert(!ctl.statusbar_used_dbus);
    assert(kindle_display_statusbar_restore(&ctl, 2000));
    assert(!ctl.statusbar_stopped && !ctl.statusbar_restore_required);

    char buf[512] = { 0 };
    int fd = open(trace, O_RDONLY);
    assert(fd >= 0);
    size_t len = 0;
    assert(kindle_read_all_bounded(fd, buf, sizeof(buf) - 1, &len));
    close(fd);
    buf[len] = '\0';
    assert(strcmp(buf,
                  "stop:statusbar\nstart:statusbar\nxrefresh:\n"
                  "stop:statusbar\nstart:statusbar\n"
                  "stop:statusbar\nstart:statusbar\n") == 0);

    /* Case 3: pause & resume a dummy child via display_ctl. */
    pid_t child = fork();
    assert(child >= 0);
    if (child == 0) {
        for (;;) pause();
        _exit(0);
    }
    kindle_display_ctl_init(&ctl);
    pid_t pids[1] = { child };
    assert(kindle_display_pause_wm_pids(&ctl, pids, 1, true));
    assert(ctl.wm_list.count == 1);
    assert(kindle_display_resume_wm(&ctl));
    assert(ctl.wm_list.count == 0);
    (void)kill(child, SIGKILL);
    (void)waitpid(child, NULL, 0);

    setenv("PATH", saved_path, 1);
    unlink(p_status);
    unlink(p_stop);
    unlink(p_start);
    unlink(p_xr);
    rmdir(bin);
    unlink(state);
    unlink(trace);
    rmdir(dir);
}

int main(void) {
    test_statusbar_async_probe_stop_restore_and_xrefresh();
    printf("test_display_ctl: PASS\n");
    return 0;
}
