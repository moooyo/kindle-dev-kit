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
        !strstr(status_buf, "fb_saved=0") ||
        !strstr(status_buf, "dbus_connected=0")) {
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

    /* Security hardening: PREFETCH must reject symlinks and FIFOs without blocking. */
    char sec_dir[128];
    snprintf(sec_dir, sizeof(sec_dir), "/tmp/test-kindled-sec-%ld", (long)getpid());
    if (mkdir(sec_dir, 0700) == 0) {
        char sym_path[192];
        char fifo_path[192];
        char reg_path[192];
        char cmd[256];
        snprintf(sym_path, sizeof(sym_path), "%s/hosts.lnk", sec_dir);
        snprintf(fifo_path, sizeof(fifo_path), "%s/pipe.fifo", sec_dir);
        snprintf(reg_path, sizeof(reg_path), "%s/not-a-sock.txt", sec_dir);

        if (symlink("/etc/hosts", sym_path) == 0) {
            snprintf(cmd, sizeof(cmd), "PREFETCH %s", sym_path);
            if (!kindled_request(sock_path, cmd, pf_resp, sizeof(pf_resp), 500) ||
                strncmp(pf_resp, "ERR ", 4) != 0) {
                (void)unlink(sym_path);
                (void)rmdir(sec_dir);
                return fail("PREFETCH accepted symlink", pid, sock_path);
            }
            (void)unlink(sym_path);
        }

        if (mkfifo(fifo_path, 0600) == 0) {
            snprintf(cmd, sizeof(cmd), "PREFETCH %s", fifo_path);
            if (!kindled_request(sock_path, cmd, pf_resp, sizeof(pf_resp), 500) ||
                strncmp(pf_resp, "ERR ", 4) != 0) {
                (void)unlink(fifo_path);
                (void)rmdir(sec_dir);
                return fail("PREFETCH accepted or stalled on FIFO", pid, sock_path);
            }
            (void)unlink(fifo_path);
        }

        /* Second kindled on the same live socket must fail and leave original alive. */
        pid_t dup_pid = fork();
        if (dup_pid == 0) {
            char *const dargs[] = {
                (char *)daemon_bin,
                (char *)"--socket",
                sock_path,
                (char *)"--fb",
                (char *)"/nonexistent/fb0",
                (char *)"--dbus-socket",
                (char *)"/nonexistent/dbus.sock",
                NULL,
            };
            execv(daemon_bin, dargs);
            _exit(127);
        }
        int dup_st = 0;
        if (dup_pid > 0) {
            (void)waitpid(dup_pid, &dup_st, 0);
            if (!WIFEXITED(dup_st) || WEXITSTATUS(dup_st) == 0) {
                (void)rmdir(sec_dir);
                return fail("duplicate kindled hijacked live socket", pid, sock_path);
            }
        }
        if (!kindled_ping(sock_path, 500)) {
            (void)rmdir(sec_dir);
            return fail("original kindled unreachable after duplicate launch", pid, sock_path);
        }

        /* kindled must refuse to unlink a non-socket file at --socket path. */
        FILE *rf = fopen(reg_path, "w");
        if (rf) {
            fputs("keep-me\n", rf);
            fclose(rf);
            pid_t reg_pid = fork();
            if (reg_pid == 0) {
                char *const rargs[] = {
                    (char *)daemon_bin,
                    (char *)"--socket",
                    reg_path,
                    (char *)"--fb",
                    (char *)"/nonexistent/fb0",
                    (char *)"--dbus-socket",
                    (char *)"/nonexistent/dbus.sock",
                    NULL,
                };
                execv(daemon_bin, rargs);
                _exit(127);
            }
            int reg_st = 0;
            if (reg_pid > 0) {
                (void)waitpid(reg_pid, &reg_st, 0);
                struct stat rst;
                if (!WIFEXITED(reg_st) || WEXITSTATUS(reg_st) == 0 || stat(reg_path, &rst) != 0) {
                    (void)unlink(reg_path);
                    (void)rmdir(sec_dir);
                    return fail("kindled unlinked non-socket file", pid, sock_path);
                }
            }
            (void)unlink(reg_path);
        }
        (void)rmdir(sec_dir);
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

#if defined(__linux__)
    /* Test deterministic input-device probing across Kindle Scribe, reversed
     * stylus ordering, KPW6 (no stylus), and single-touch fallback topologies. */
    {
        char root[128];
        snprintf(root, sizeof(root), "/tmp/test-kindled-probe-%ld", (long)getpid());

        /* Helper lambda-style macros for building synthetic sysfs/dev trees. */
        #define MKDIR_OR_FAIL(p) do { \
            if (mkdir((p), 0700) != 0 && errno != EEXIST) { \
                perror(p); return 1; \
            } \
        } while (0)

        #define WRITE_TEXT(p, txt) do { \
            FILE *fp_ = fopen((p), "w"); \
            if (!fp_) { perror(p); return 1; } \
            fputs((txt), fp_); \
            fclose(fp_); \
        } while (0)

        /* Format a Linux sysfs hex bitmask matching host `sizeof(unsigned long) * 8`
         * word width (MSB word first, space-separated) for a list of bit indices. */
        char abs_buf[256];
        char key_buf[256];
        #define FORMAT_BITS(out_buf, ...) do { \
            const unsigned bits_[] = { __VA_ARGS__ }; \
            size_t nb_ = sizeof(bits_) / sizeof(bits_[0]); \
            unsigned wb_ = (unsigned)(sizeof(unsigned long) * 8U); \
            unsigned long words_[16]; \
            memset(words_, 0, sizeof(words_)); \
            size_t max_w_ = 0; \
            for (size_t bi_ = 0; bi_ < nb_; ++bi_) { \
                unsigned b_ = bits_[bi_]; \
                if (b_ == 0xFFFFU) continue; \
                unsigned wi_ = b_ / wb_; \
                words_[wi_] |= (1UL << (b_ % wb_)); \
                if (wi_ > max_w_) max_w_ = wi_; \
            } \
            size_t pos_ = 0; \
            (out_buf)[0] = '\0'; \
            for (size_t wi_ = max_w_ + 1U; wi_ > 0; --wi_) { \
                int wn_ = snprintf((out_buf) + pos_, sizeof(out_buf) - pos_, \
                                   "%s%lx", pos_ > 0 ? " " : "", words_[wi_ - 1U]); \
                if (wn_ > 0) pos_ += (size_t)wn_; \
            } \
            (void)snprintf((out_buf) + pos_, sizeof(out_buf) - pos_, "\n"); \
        } while (0)

        #define ADD_EVENT(case_dir, ev_idx, dev_name, abs_str, key_str) do { \
            char p_[256]; \
            snprintf(p_, sizeof(p_), "%s/dev/event%u", (case_dir), (ev_idx)); \
            WRITE_TEXT(p_, ""); \
            snprintf(p_, sizeof(p_), "%s/sys/event%u", (case_dir), (ev_idx)); \
            MKDIR_OR_FAIL(p_); \
            snprintf(p_, sizeof(p_), "%s/sys/event%u/device", (case_dir), (ev_idx)); \
            MKDIR_OR_FAIL(p_); \
            snprintf(p_, sizeof(p_), "%s/sys/event%u/device/capabilities", (case_dir), (ev_idx)); \
            MKDIR_OR_FAIL(p_); \
            snprintf(p_, sizeof(p_), "%s/sys/event%u/device/name", (case_dir), (ev_idx)); \
            WRITE_TEXT(p_, (dev_name)); \
            snprintf(p_, sizeof(p_), "%s/sys/event%u/device/capabilities/abs", (case_dir), (ev_idx)); \
            WRITE_TEXT(p_, (abs_str)); \
            snprintf(p_, sizeof(p_), "%s/sys/event%u/device/capabilities/key", (case_dir), (ev_idx)); \
            WRITE_TEXT(p_, (key_str)); \
        } while (0)

        #define RUN_PROBE_CASE(case_name, exp_touch, exp_stylus, setup_block) do { \
            char cdir_[192], ddir_[224], sdir_[224], csock_[224]; \
            snprintf(cdir_, sizeof(cdir_), "%s/%s", root, (case_name)); \
            snprintf(ddir_, sizeof(ddir_), "%s/dev", cdir_); \
            snprintf(sdir_, sizeof(sdir_), "%s/sys", cdir_); \
            snprintf(csock_, sizeof(csock_), "%s/kindled.sock", cdir_); \
            MKDIR_OR_FAIL(root); \
            MKDIR_OR_FAIL(cdir_); \
            MKDIR_OR_FAIL(ddir_); \
            MKDIR_OR_FAIL(sdir_); \
            (void)unlink(csock_); \
            setup_block \
            pid_t cpid_ = fork(); \
            if (cpid_ < 0) { perror("fork"); return 1; } \
            if (cpid_ == 0) { \
                char *const cargs_[] = { \
                    (char *)daemon_bin, \
                    (char *)"--socket", csock_, \
                    (char *)"--fb", (char *)"/nonexistent/fb0", \
                    (char *)"--dbus-socket", (char *)"/nonexistent/dbus.sock", \
                    (char *)"--dev-input", ddir_, \
                    (char *)"--sysfs-input", sdir_, \
                    NULL \
                }; \
                execv(daemon_bin, cargs_); \
                _exit(127); \
            } \
            bool crdy_ = false; \
            for (int ci_ = 0; ci_ < 100; ++ci_) { \
                if (kindled_ping(csock_, 200)) { crdy_ = true; break; } \
                sleep_ms(20U); \
            } \
            if (!crdy_) return fail(case_name ": kindled did not start", cpid_, csock_); \
            struct kindled_hw_snapshot csnap_; \
            if (!kindled_hw_snapshot(csock_, &csnap_, 500)) { \
                return fail(case_name ": HW_SNAPSHOT failed", cpid_, csock_); \
            } \
            (void)kindled_shutdown(csock_, 500); \
            int wst_ = 0; \
            (void)waitpid(cpid_, &wst_, 0); \
            if (strcmp(csnap_.touch_path, (exp_touch)) != 0 || \
                strcmp(csnap_.stylus_path, (exp_stylus)) != 0) { \
                fprintf(stderr, "FAIL %s: got touch='%s' stylus='%s', expected touch='%s' stylus='%s'\n", \
                        (case_name), csnap_.touch_path, csnap_.stylus_path, (exp_touch), (exp_stylus)); \
                return 1; \
            } \
        } while (0)

        /* Case 1: Real Kindle Scribe 6-device topology (event3=Wacom, event4=pt_mt, event5=stylus-custom). */
        RUN_PROBE_CASE("scribe", "/dev/input/event4", "/dev/input/event3", {
            FORMAT_BITS(key_buf, 0x74U); /* KEY_POWER */
            ADD_EVENT(cdir_, 0U, "bd71828-pwrkey\n", "0\n", key_buf);

            FORMAT_BITS(abs_buf, 0x00U, 0x01U, 0x02U); /* ABS_X/Y/Z accel */
            ADD_EVENT(cdir_, 1U, "bma4xy_acc\n", abs_buf, "0\n");

            FORMAT_BITS(abs_buf, 0x18U); /* ABS_PRESSURE orientation */
            ADD_EVENT(cdir_, 2U, "bma4xy_feature\n", abs_buf, "0\n");

            FORMAT_BITS(abs_buf, 0x00U, 0x01U, 0x18U, 0x19U, 0x1aU, 0x1bU);
            FORMAT_BITS(key_buf, 0x140U, 0x141U, 0x14aU, 0x14bU, 0x14cU);
            ADD_EVENT(cdir_, 3U, "WacomDigitizer\n", abs_buf, key_buf);

            FORMAT_BITS(abs_buf, 0x2fU, 0x35U, 0x36U, 0x39U);
            ADD_EVENT(cdir_, 4U, "pt_mt\n", abs_buf, "0\n");

            FORMAT_BITS(abs_buf, 0x00U, 0x01U, 0x18U);
            FORMAT_BITS(key_buf, 0x140U, 0x141U, 0x14aU);
            ADD_EVENT(cdir_, 5U, "stylus-custom\n", abs_buf, key_buf);
        });

        /* Case 2: Reversed stylus order (stylus-custom before WacomDigitizer) still prefers Wacom. */
        RUN_PROBE_CASE("scribe_rev_stylus", "/dev/input/event4", "/dev/input/event3", {
            FORMAT_BITS(abs_buf, 0x00U, 0x01U, 0x18U);
            FORMAT_BITS(key_buf, 0x140U, 0x14aU);
            ADD_EVENT(cdir_, 2U, "stylus-custom\n", abs_buf, key_buf);
            ADD_EVENT(cdir_, 3U, "WacomDigitizer\n", abs_buf, key_buf);

            FORMAT_BITS(abs_buf, 0x35U, 0x36U);
            ADD_EVENT(cdir_, 4U, "pt_mt\n", abs_buf, "0\n");
        });

        /* Case 3: KPW6 topology (no stylus, multi-touch only). */
        RUN_PROBE_CASE("kpw6", "/dev/input/event2", "", {
            FORMAT_BITS(key_buf, 0x74U);
            ADD_EVENT(cdir_, 0U, "bd71828-pwrkey\n", "0\n", key_buf);

            FORMAT_BITS(abs_buf, 0x2fU, 0x35U, 0x36U, 0x39U);
            ADD_EVENT(cdir_, 2U, "ft5x06_ts\n", abs_buf, "0\n");
        });

        /* Case 4: Single-touch fallback still skips BTN_TOOL_PEN stylus devices. */
        RUN_PROBE_CASE("single_touch_fallback", "/dev/input/event3", "/dev/input/event1", {
            FORMAT_BITS(abs_buf, 0x00U, 0x01U);
            FORMAT_BITS(key_buf, 0x140U, 0x14aU);
            ADD_EVENT(cdir_, 1U, "WacomDigitizer\n", abs_buf, key_buf);

            FORMAT_BITS(abs_buf, 0x00U, 0x01U);
            FORMAT_BITS(key_buf, 0x14aU);
            ADD_EVENT(cdir_, 3U, "zforce2\n", abs_buf, key_buf);
        });

        #undef RUN_PROBE_CASE
        #undef ADD_EVENT
        #undef FORMAT_BITS
        #undef WRITE_TEXT
        #undef MKDIR_OR_FAIL

        char rm_cmd[256];
        snprintf(rm_cmd, sizeof(rm_cmd), "rm -rf '%s'", root);
        (void)system(rm_cmd);
    }
#endif

    printf("test_kindled: PASS\n");
    return 0;
}
