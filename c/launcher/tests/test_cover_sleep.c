#define _GNU_SOURCE
#include "../kindle_cover_sleep.h"

#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr)                                                               \
    do {                                                                          \
        if (!(expr)) {                                                            \
            fprintf(stderr, "CHECK failed at %s:%d: %s\n", __FILE__, __LINE__, #expr); \
            abort();                                                              \
        }                                                                         \
    } while (0)

static void test_cover_sleep_eligibility_and_lipc_fallback(void) {
    char tmpl[] = "/tmp/kindle-cover-test.XXXXXX";
    char *dir = mkdtemp(tmpl);
    CHECK(dir != NULL);

    char passcode[PATH_MAX], bin[PATH_MAX], lipc[PATH_MAX];
    CHECK(kindle_join_path(passcode, dir, "passcode"));
    CHECK(kindle_join_path(bin, dir, "bin"));
    CHECK(mkdir(bin, 0700) == 0);
    CHECK(kindle_join_path(lipc, bin, "lipc-get-prop"));

    pid_t child = fork();
    CHECK(child >= 0);
    if (child == 0) {
        for (;;) pause();
        _exit(0);
    }

    struct kindle_display_ctl ctl;
    kindle_display_ctl_init(&ctl);
    ctl.display_owned = true;
    ctl.statusbar_quiesced = true;

    /* No paused WM -> refused. */
    CHECK(!kindle_cover_sleep_can_own_display(true, &ctl, passcode));

    /* Pause child -> eligible when cover_sleep supported and no passcode file. */
    pid_t pids[1] = { child };
    CHECK(kindle_display_pause_wm_pids(&ctl, pids, 1, true));
    for (int i = 0; i < 40; ++i) {
        if (kindle_cover_sleep_wm_still_paused(&ctl.wm_list)) break;
        kindle_sleep_ms(5);
    }
    CHECK(kindle_cover_sleep_wm_still_paused(&ctl.wm_list));
    CHECK(kindle_cover_sleep_can_own_display(true, &ctl, passcode));
    CHECK(!kindle_cover_sleep_can_own_display(false, &ctl, passcode));

    /* Creating passcode marker disqualifies cover sleep. */
    int pfd = open(passcode, O_WRONLY | O_CREAT | O_TRUNC, 0600);
    CHECK(pfd >= 0);
    close(pfd);
    CHECK(!kindle_cover_sleep_can_own_display(true, &ctl, passcode));
    unlink(passcode);

    /* Resuming child externally disqualifies cover sleep. */
    CHECK(kill(child, SIGCONT) == 0);
    for (int i = 0; i < 40; ++i) {
        if (!kindle_cover_sleep_wm_still_paused(&ctl.wm_list)) break;
        kindle_sleep_ms(10);
    }
    CHECK(!kindle_cover_sleep_wm_still_paused(&ctl.wm_list));
    CHECK(!kindle_cover_sleep_can_own_display(true, &ctl, passcode));

    (void)kill(child, SIGKILL);
    (void)waitpid(child, NULL, 0);

    /* Fallback to lipc-get-prop when D-Bus socket does not exist. */
    int lfd = open(lipc, O_WRONLY | O_CREAT | O_TRUNC, 0755);
    CHECK(lfd >= 0);
    const char *script_active = "#!/bin/sh\necho active\n";
    CHECK(kindle_write_all_fd(lfd, script_active, strlen(script_active)));
    close(lfd);

    const char *old_path = getenv("PATH");
    char saved_path[4096];
    snprintf(saved_path, sizeof(saved_path), "%s", old_path ? old_path : "/usr/bin:/bin");
    char new_path[PATH_MAX + sizeof(saved_path) + 4];
    CHECK(snprintf(new_path, sizeof(new_path), "%s:%s", bin, saved_path) < (int)sizeof(new_path));
    CHECK(setenv("PATH", new_path, 1) == 0);

    char bad_sock[PATH_MAX];
    CHECK(kindle_join_path(bad_sock, dir, "missing.sock"));
    CHECK(kindle_cover_wake_power_is_active(bad_sock, 1000, true));
    CHECK(!kindle_cover_wake_power_is_active(bad_sock, 1000, false));

    lfd = open(lipc, O_WRONLY | O_CREAT | O_TRUNC, 0755);
    CHECK(lfd >= 0);
    const char *script_ss = "#!/bin/sh\necho screenSaver\n";
    CHECK(kindle_write_all_fd(lfd, script_ss, strlen(script_ss)));
    close(lfd);
    CHECK(!kindle_cover_wake_power_is_active(bad_sock, 1000, true));

    setenv("PATH", saved_path, 1);
    unlink(lipc);
    rmdir(bin);
    rmdir(dir);
}

int main(void) {
    test_cover_sleep_eligibility_and_lipc_fallback();
    printf("test_cover_sleep: PASS\n");
    return 0;
}
