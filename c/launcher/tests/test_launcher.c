#define _GNU_SOURCE
#include "../kindle_launcher.h"

#include <assert.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

static void test_strict_parsing(void) {
    uint64_t v = 0;
    assert(kindle_parse_u64_strict("0", 1, &v) && v == 0);
    assert(kindle_parse_u64_strict("1234567890", 10, &v) && v == 1234567890ULL);
    assert(!kindle_parse_u64_strict("01", 2, &v));
    assert(!kindle_parse_u64_strict("", 0, &v));
    assert(!kindle_parse_u64_strict("12a", 3, &v));

    pid_t pid = 0;
    assert(!kindle_parse_pid_strict("0", &pid));
    assert(!kindle_parse_pid_strict("1", &pid));
    assert(kindle_parse_pid_strict("42", &pid) && pid == 42);
}

static void test_proc_stat_parsing_with_spaces_and_parens(void) {
    const char *line =
        "1234 (kpp (main) app) S 100 101 102 0 -1 4194304 1 2 3 4 5 6 7 8 20 0 1 0 987654 0\n";
    struct kindle_proc_info info;
    assert(kindle_parse_proc_stat_line(line, 1234, &info));
    assert(info.state == 'S');
    assert(info.ppid == 100);
    assert(info.pgrp == 101);
    assert(info.session == 102);
    assert(info.birth == 987654ULL);

    assert(!kindle_parse_proc_stat_line(line, 9999, &info));

    struct kindle_proc_info self_info;
    assert(kindle_read_proc_info(getpid(), &self_info));
    assert(self_info.birth > 0);
    assert(kindle_pid_alive_with_birth(getpid(), self_info.birth));
    assert(!kindle_pid_alive_with_birth(getpid(), self_info.birth + 1));
}

static void test_prettyversion_and_allowlist(const char *tmp_dir) {
    char pv_path[PATH_MAX];
    char al_path[PATH_MAX];
    assert(kindle_join_path(pv_path, tmp_dir, "prettyversion.txt"));
    assert(kindle_join_path(al_path, tmp_dir, "allowlist"));

    FILE *fp = fopen(pv_path, "w");
    assert(fp != NULL);
    fprintf(fp, "Kindle 5.18.6 (4419900017)\n");
    fclose(fp);

    char fw[64];
    assert(kindle_parse_prettyversion_file(pv_path, fw, sizeof(fw)));
    assert(strcmp(fw, "5.18.6") == 0);

    fp = fopen(al_path, "w");
    assert(fp != NULL);
    fprintf(fp, "# comment\n\n  scribe   5.18.6  \npw6 5.18.1\nscribe 5.18.6 extra\n");
    fclose(fp);

    assert(kindle_check_allowlist_file(al_path, "scribe", "5.18.6"));
    assert(kindle_check_allowlist_file(al_path, "pw6", "5.18.1"));
    assert(!kindle_check_allowlist_file(al_path, "pw5", "5.18.6"));
    assert(!kindle_check_allowlist_file(al_path, "scribe", "5.17.1"));
}

static void test_lock_acquire_contention_and_stale_reclaim(const char *tmp_dir) {
    char lock_dir[PATH_MAX];
    assert(kindle_join_path(lock_dir, tmp_dir, "app.lock"));

    struct kindle_proc_info self_info;
    assert(kindle_read_proc_info(getpid(), &self_info));

    assert(kindle_lock_acquire(lock_dir, getpid(), self_info.birth, "nonce-a"));
    /* Live owner cannot be displaced. */
    assert(!kindle_lock_acquire(lock_dir, getpid(), self_info.birth, "nonce-b"));
    /* Wrong nonce cannot release. */
    assert(!kindle_lock_release(lock_dir, getpid(), "nonce-wrong"));
    assert(kindle_lock_release(lock_dir, getpid(), "nonce-a"));

    /* Simulate stale lock from a dead birth time. */
    assert(mkdir(lock_dir, 0700) == 0);
    assert(kindle_write_record_atomic(lock_dir, "pid", "999999"));
    assert(kindle_write_record_atomic(lock_dir, "birth", "12345"));
    assert(kindle_write_record_atomic(lock_dir, "nonce", "dead"));

    assert(kindle_lock_acquire(lock_dir, getpid(), self_info.birth, "nonce-c"));
    assert(kindle_lock_release(lock_dir, getpid(), "nonce-c"));
}

static void test_owned_child_and_wm_pause_resume(void) {
    pid_t child = fork();
    assert(child >= 0);
    if (child == 0) {
        pause();
        _exit(0);
    }

    struct kindle_wm_list wms;
    kindle_wm_list_init(&wms);
    assert(kindle_wm_pause_pid(&wms, child));
    assert(wms.count == 1);
    assert(kindle_wm_resume_all(&wms) == 1);
    assert(wms.count == 0);

    assert(kindle_signal_owned_child(child, getpid(), SIGTERM));
    int status = 0;
    assert(waitpid(child, &status, 0) == child);
}

int main(void) {
    char tmpl[] = "/tmp/kindle-launcher-test.XXXXXX";
    char *tmp_dir = mkdtemp(tmpl);
    assert(tmp_dir != NULL);

    test_strict_parsing();
    test_proc_stat_parsing_with_spaces_and_parens();
    test_prettyversion_and_allowlist(tmp_dir);
    test_lock_acquire_contention_and_stale_reclaim(tmp_dir);
    test_owned_child_and_wm_pause_resume();

    char pv[PATH_MAX], al[PATH_MAX];
    if (kindle_join_path(pv, tmp_dir, "prettyversion.txt")) unlink(pv);
    if (kindle_join_path(al, tmp_dir, "allowlist")) unlink(al);
    rmdir(tmp_dir);

    printf("test_launcher: PASS\n");
    return 0;
}
