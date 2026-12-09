/* Host integration unit test for `kindled` and `kindled_client.h`. */
#define _POSIX_C_SOURCE 200809L

#include "../kindled_client.h"

#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static void sleep_ms(unsigned ms) {
    struct timespec ts;
    ts.tv_sec = (time_t)(ms / 1000U);
    ts.tv_nsec = (long)((ms % 1000U) * 1000000U);
    (void)nanosleep(&ts, NULL);
}

static int fail(const char *msg, pid_t daemon_pid, const char *sock_path) {
    fprintf(stderr, "FAIL: %s\n", msg);
    if (daemon_pid > 1) {
        (void)kill(daemon_pid, SIGKILL);
        (void)waitpid(daemon_pid, NULL, 0);
    }
    if (sock_path) {
        (void)unlink(sock_path);
    }
    return 1;
}

int main(int argc, char **argv) {
    const char *daemon_bin = (argc >= 2 && argv[1][0] != '\0') ? argv[1] : "./kindled";
    char sock_path[128];
    snprintf(sock_path, sizeof(sock_path), "/tmp/test-kindled-%ld.sock", (long)getpid());
    (void)unlink(sock_path);

    pid_t pid = fork();
    if (pid < 0) {
        perror("fork");
        return 1;
    }
    if (pid == 0) {
        char *const args[] = {
            (char *)daemon_bin,
            (char *)"--socket",
            sock_path,
            (char *)"--fb",
            (char *)"/nonexistent/fb0",
            (char *)"--dbus-socket",
            (char *)"/nonexistent/dbus.sock",
            NULL,
        };
        execv(daemon_bin, args);
        perror("execv kindled");
        _exit(127);
    }

    /* Wait up to 2 seconds for kindled to bind and answer PING. */
    bool ready = false;
    for (int i = 0; i < 100; ++i) {
        if (kindled_ping(sock_path, 200)) {
            ready = true;
            break;
        }
        sleep_ms(20U);
    }
    if (!ready) {
        return fail("kindled did not respond to PING within 2s", pid, sock_path);
    }

    /* Verify STATUS format and fields. */
    char status_buf[256];
    if (!kindled_status(sock_path, status_buf, sizeof(status_buf), 500)) {
        return fail("STATUS failed", pid, sock_path);
    }
    if (!strstr(status_buf, "version=2") ||
        !strstr(status_buf, "uptime_ms=") ||
        !strstr(status_buf, "clients=") ||
        !strstr(status_buf, "fb_saved=0")) {
        fprintf(stderr, "unexpected STATUS: %s\n", status_buf);
        return fail("STATUS missing expected fields", pid, sock_path);
    }

    /* Verify HW_SNAPSHOT and PREFETCH commands. */
    struct kindled_hw_snapshot snap;
    if (!kindled_hw_snapshot(sock_path, &snap, 500)) {
        return fail("HW_SNAPSHOT failed", pid, sock_path);
    }
    char pf_resp[128];
    if (!kindled_request(sock_path, "PREFETCH /etc/hosts", pf_resp, sizeof(pf_resp), 500) ||
        strcmp(pf_resp, "OK") != 0) {
        return fail("PREFETCH /etc/hosts failed", pid, sock_path);
    }

    /* Exercise persistent connection with multiple sequential requests. */
    int fd1 = kindled_connect(sock_path, 500);
    if (fd1 < 0) {
        return fail("persistent kindled_connect failed", pid, sock_path);
    }
    char resp[256];
    if (!kindled_request_fd(fd1, "PING", resp, sizeof(resp), 500) || strcmp(resp, "PONG") != 0) {
        close(fd1);
        return fail("persistent PING failed", pid, sock_path);
    }
    if (!kindled_request_fd(fd1, "UNKNOWN_OP", resp, sizeof(resp), 500) ||
        strcmp(resp, "ERR unknown_command") != 0) {
        close(fd1);
        return fail("unknown command did not return ERR unknown_command", pid, sock_path);
    }
    if (!kindled_request_fd(fd1, "FB_RESTORE", resp, sizeof(resp), 500) ||
        strcmp(resp, "ERR not_saved") != 0) {
        close(fd1);
        return fail("FB_RESTORE before FB_SAVE did not return ERR not_saved", pid, sock_path);
    }
    if (!kindled_request_fd(fd1, "FB_SAVE", resp, sizeof(resp), 500) ||
        strcmp(resp, "ERR fb_unavailable") != 0) {
        close(fd1);
        return fail("FB_SAVE on nonexistent fb did not return ERR fb_unavailable", pid, sock_path);
    }
    if (!kindled_request_fd(fd1, "TOUCH_IDLE", resp, sizeof(resp), 500) ||
        strcmp(resp, "ERR dbus_unavailable") != 0) {
        close(fd1);
        return fail("TOUCH_IDLE on nonexistent dbus did not return ERR dbus_unavailable",
                    pid, sock_path);
    }

    /* Verify concurrent second client works while fd1 remains open. */
    if (!kindled_status(sock_path, status_buf, sizeof(status_buf), 500) ||
        !strstr(status_buf, "active_clients=2")) {
        close(fd1);
        fprintf(stderr, "unexpected concurrent STATUS: %s\n", status_buf);
        return fail("concurrent client STATUS check failed", pid, sock_path);
    }
    close(fd1);

    /* Exercise clean shutdown via client helper. */
    if (!kindled_shutdown(sock_path, 500)) {
        return fail("SHUTDOWN command failed", pid, sock_path);
    }

    int wstatus = 0;
    bool reaped = false;
    for (int i = 0; i < 100; ++i) {
        pid_t r = waitpid(pid, &wstatus, WNOHANG);
        if (r == pid) {
            reaped = true;
            break;
        }
        sleep_ms(20U);
    }
    if (!reaped) {
        return fail("kindled did not exit after SHUTDOWN", pid, sock_path);
    }
    if (!WIFEXITED(wstatus) || WEXITSTATUS(wstatus) != 0) {
        return fail("kindled exited with non-zero status", -1, sock_path);
    }

    /* Verify filesystem socket was unlinked on exit. */
    struct stat st;
    if (stat(sock_path, &st) == 0) {
        return fail("socket file still exists after clean shutdown", -1, sock_path);
    }

    printf("test_kindled: PASS\n");
    return 0;
}
