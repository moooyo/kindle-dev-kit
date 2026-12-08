#define _GNU_SOURCE
#undef NDEBUG
#include "../kindle_ipc_sock.h"

#include <assert.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static uint64_t now_ms(void) {
    struct timespec ts;
    assert(clock_gettime(CLOCK_MONOTONIC, &ts) == 0);
    return (uint64_t)ts.tv_sec * 1000ULL + (uint64_t)(ts.tv_nsec / 1000000L);
}

static void test_golden_wire_format_and_rejections(void) {
    struct kindle_ipc_msg msg;
    kindle_ipc_msg_hello_snapshot(&msg,
                                  0x0102030405060708ULL,
                                  KINDLE_IPC_EPDC_Y8INV,
                                  KINDLE_IPC_PORTRAIT_DOWN,
                                  3U,
                                  KINDLE_IPC_MODE_RESUME,
                                  true);
    /* flags = epdc(2<<0=0x0002) | portrait(4<<2=0x0010) | rot(3<<5=0x0060)
     *       | mode(1<<7=0x0080) | HAS_SNAPSHOT(0x0200) | WAIT_DISPLAY(0x4000)
     *       = 0x42F2 */
    assert(msg.flags == 0x42F2U);

    uint8_t wire[KINDLE_IPC_MAX_FRAME_BYTES];
    size_t wire_len = 0;
    assert(kindle_ipc_encode(&msg, wire, sizeof(wire), &wire_len));
    assert(wire_len == 28U);

    static const uint8_t expected[28] = {
        'K', 'I', 'P', 'C',
        0x01, 0x01,
        0xF2, 0x42,
        0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00,
        0x00, 0x00,
    };
    assert(memcmp(wire, expected, sizeof(expected)) == 0);

    struct kindle_ipc_msg decoded;
    assert(kindle_ipc_decode(wire, wire_len, &decoded));
    assert(decoded.msg_type == KINDLE_IPC_MSG_HELLO_SNAPSHOT);
    assert(decoded.flags == 0x42F2U);
    assert(decoded.generation == 0x0102030405060708ULL);
    assert(decoded.cycle == 0ULL);
    assert(decoded.payload_len == 0U);

    /* Reject bad magic, bad version, bad msg_type, non-zero reserved, length mismatch. */
    uint8_t bad[28];
    memcpy(bad, expected, sizeof(bad));
    bad[0] = 'X';
    assert(!kindle_ipc_decode(bad, sizeof(bad), &decoded));

    memcpy(bad, expected, sizeof(bad));
    bad[4] = 2;
    assert(!kindle_ipc_decode(bad, sizeof(bad), &decoded));

    memcpy(bad, expected, sizeof(bad));
    bad[5] = 0;
    assert(!kindle_ipc_decode(bad, sizeof(bad), &decoded));

    memcpy(bad, expected, sizeof(bad));
    bad[5] = 9;
    assert(!kindle_ipc_decode(bad, sizeof(bad), &decoded));

    memcpy(bad, expected, sizeof(bad));
    bad[26] = 1;
    assert(!kindle_ipc_decode(bad, sizeof(bad), &decoded));

    memcpy(bad, expected, sizeof(bad));
    bad[24] = 4; /* claims 4-byte payload but only 28 bytes provided */
    assert(!kindle_ipc_decode(bad, sizeof(bad), &decoded));
}

static void test_forked_full_lifecycle_roundtrip(void) {
    int fds[2];
    assert(kindle_ipc_pair_create(fds));
    assert((fcntl(fds[0], F_GETFD, 0) & FD_CLOEXEC) != 0);
    assert((fcntl(fds[1], F_GETFD, 0) & FD_CLOEXEC) != 0);

    /* Non-blocking recv on empty socket returns 0 (timeout). */
    struct kindle_ipc_msg idle_msg;
    assert(kindle_ipc_recv(fds[0], &idle_msg, 0) == 0);
    assert(kindle_ipc_recv(fds[0], &idle_msg, 20) == 0);

    pid_t pid = fork();
    assert(pid >= 0);
    if (pid == 0) {
        close(fds[0]);
        assert(kindle_ipc_prepare_child_fd(fds[1]));
        assert((fcntl(fds[1], F_GETFD, 0) & FD_CLOEXEC) == 0);
        int env_fd = kindle_ipc_fd_from_env();
        assert(env_fd == fds[1]);

        struct kindle_ipc_msg m;
        /* 1. Receive HELLO_SNAPSHOT */
        assert(kindle_ipc_recv(env_fd, &m, 2000) == 1);
        assert(m.msg_type == KINDLE_IPC_MSG_HELLO_SNAPSHOT);
        assert(m.generation == 42ULL);
        assert(((m.flags & KINDLE_IPC_EPDC_MASK) >> KINDLE_IPC_EPDC_SHIFT) == KINDLE_IPC_EPDC_Y8);
        assert(((m.flags & KINDLE_IPC_PORTRAIT_MASK) >> KINDLE_IPC_PORTRAIT_SHIFT) ==
               KINDLE_IPC_PORTRAIT_UP);
        assert(((m.flags & KINDLE_IPC_FB_ROTATE_MASK) >> KINDLE_IPC_FB_ROTATE_SHIFT) == 1U);
        assert(((m.flags & KINDLE_IPC_MODE_MASK) >> KINDLE_IPC_MODE_SHIFT) ==
               KINDLE_IPC_MODE_NORMAL);
        assert((m.flags & KINDLE_IPC_FLAG_WAIT_DISPLAY) != 0);

        /* 2. Receive DISPLAY_READY */
        assert(kindle_ipc_recv(env_fd, &m, 2000) == 1);
        assert(m.msg_type == KINDLE_IPC_MSG_DISPLAY_READY);
        assert(m.generation == 42ULL);

        /* 3. Send LIFECYCLE_READY */
        kindle_ipc_msg_lifecycle_ready(&m, 42ULL, true);
        assert(kindle_ipc_send(env_fd, &m, 2000) == 1);

        /* 4. Receive SLEEP_REQ -> send SLEEP_ACK */
        assert(kindle_ipc_recv(env_fd, &m, 2000) == 1);
        assert(m.msg_type == KINDLE_IPC_MSG_SLEEP_REQ);
        assert(m.generation == 42ULL && m.cycle == 7ULL);
        assert((m.flags & KINDLE_IPC_FLAG_ALLOW_COVER) != 0);

        kindle_ipc_msg_sleep_ack(&m, 42ULL, 7ULL, true, true);
        assert(kindle_ipc_send(env_fd, &m, 2000) == 1);

        /* 5. Receive WAKE_REQ -> send WAKE_ACK */
        assert(kindle_ipc_recv(env_fd, &m, 2000) == 1);
        assert(m.msg_type == KINDLE_IPC_MSG_WAKE_REQ);
        assert(m.generation == 42ULL && m.cycle == 7ULL);
        assert((m.flags & KINDLE_IPC_FLAG_HAS_SNAPSHOT) != 0);
        assert(((m.flags & KINDLE_IPC_EPDC_MASK) >> KINDLE_IPC_EPDC_SHIFT) ==
               KINDLE_IPC_EPDC_FRAMEBUFFER);
        assert(((m.flags & KINDLE_IPC_PORTRAIT_MASK) >> KINDLE_IPC_PORTRAIT_SHIFT) ==
               KINDLE_IPC_PORTRAIT_CALIBRATED);
        assert(((m.flags & KINDLE_IPC_FB_ROTATE_MASK) >> KINDLE_IPC_FB_ROTATE_SHIFT) == 2U);

        kindle_ipc_msg_wake_ack(&m, 42ULL, 7ULL, true);
        assert(kindle_ipc_send(env_fd, &m, 2000) == 1);

        /* 6. Send ORDINARY_EXIT with child PID */
        kindle_ipc_msg_ordinary_exit(&m, 42ULL, (uint32_t)getpid());
        assert(kindle_ipc_send(env_fd, &m, 2000) == 1);

        close(env_fd);
        _exit(0);
    }

    close(fds[1]);
    int sup_fd = fds[0];
    struct kindle_ipc_msg msg;

    kindle_ipc_msg_hello_snapshot(&msg, 42ULL, KINDLE_IPC_EPDC_Y8, KINDLE_IPC_PORTRAIT_UP, 1U,
                                  KINDLE_IPC_MODE_NORMAL, true);
    assert(kindle_ipc_send(sup_fd, &msg, 2000) == 1);

    kindle_ipc_msg_display_ready(&msg, 42ULL);
    assert(kindle_ipc_send(sup_fd, &msg, 2000) == 1);

    assert(kindle_ipc_recv(sup_fd, &msg, 2000) == 1);
    assert(msg.msg_type == KINDLE_IPC_MSG_LIFECYCLE_READY);
    assert(msg.generation == 42ULL);
    assert((msg.flags & KINDLE_IPC_FLAG_FRAMEBUFFER8_CAP) != 0);

    kindle_ipc_msg_sleep_req(&msg, 42ULL, 7ULL, true);
    assert(kindle_ipc_send(sup_fd, &msg, 2000) == 1);

    assert(kindle_ipc_recv(sup_fd, &msg, 2000) == 1);
    assert(msg.msg_type == KINDLE_IPC_MSG_SLEEP_ACK);
    assert(msg.cycle == 7ULL);
    assert((msg.flags & KINDLE_IPC_FLAG_COVER_PRESENTED) != 0);
    assert((msg.flags & KINDLE_IPC_FLAG_OK) != 0);

    kindle_ipc_msg_wake_req(&msg, 42ULL, 7ULL, true, KINDLE_IPC_EPDC_FRAMEBUFFER,
                            KINDLE_IPC_PORTRAIT_CALIBRATED, 2U);
    assert(kindle_ipc_send(sup_fd, &msg, 2000) == 1);

    assert(kindle_ipc_recv(sup_fd, &msg, 2000) == 1);
    assert(msg.msg_type == KINDLE_IPC_MSG_WAKE_ACK);
    assert(msg.cycle == 7ULL);
    assert((msg.flags & KINDLE_IPC_FLAG_OK) != 0);

    assert(kindle_ipc_recv(sup_fd, &msg, 2000) == 1);
    assert(msg.msg_type == KINDLE_IPC_MSG_ORDINARY_EXIT);
    uint32_t reported_pid = 0;
    assert(kindle_ipc_msg_extract_pid(&msg, &reported_pid));
    assert(reported_pid == (uint32_t)pid);

    /* Next recv sees EOF as child closes fd and exits. */
    assert(kindle_ipc_recv(sup_fd, &msg, 2000) == -1);
    close(sup_fd);

    int status = 0;
    assert(waitpid(pid, &status, 0) == pid);
    assert(WIFEXITED(status) && WEXITSTATUS(status) == 0);
}

static void test_instant_crash_pollhup_detection(void) {
    int fds[2];
    assert(kindle_ipc_pair_create(fds));

    pid_t pid = fork();
    assert(pid >= 0);
    if (pid == 0) {
        close(fds[0]);
        /* Simulate abrupt crash after 25ms without sending ORDINARY_EXIT. */
        struct timespec ts = {.tv_sec = 0, .tv_nsec = 25000000L};
        nanosleep(&ts, NULL);
        _exit(137);
    }

    close(fds[1]);
    uint64_t t0 = now_ms();
    struct kindle_ipc_msg msg;
    int rc = kindle_ipc_recv(fds[0], &msg, 5000);
    uint64_t elapsed = now_ms() - t0;
    assert(rc == -1);
    /* Must wake immediately on kernel POLLHUP/EOF rather than waiting out the 5s timeout. */
    assert(elapsed < 1000ULL);

    close(fds[0]);
    int status = 0;
    assert(waitpid(pid, &status, 0) == pid);
    assert(WIFEXITED(status) && WEXITSTATUS(status) == 137);
}

static void test_max_payload_roundtrip(void) {
    int fds[2];
    assert(kindle_ipc_pair_create(fds));

    struct kindle_ipc_msg tx;
    memset(&tx, 0, sizeof(tx));
    tx.msg_type = KINDLE_IPC_MSG_HELLO_SNAPSHOT;
    tx.generation = 999ULL;
    tx.cycle = 123ULL;
    tx.payload_len = KINDLE_IPC_MAX_PAYLOAD;
    for (size_t i = 0; i < KINDLE_IPC_MAX_PAYLOAD; ++i) {
        tx.payload[i] = (uint8_t)((i * 37U + 11U) & 0xFFU);
    }

    assert(kindle_ipc_send(fds[0], &tx, 1000) == 1);

    struct kindle_ipc_msg rx;
    assert(kindle_ipc_recv(fds[1], &rx, 1000) == 1);
    assert(rx.msg_type == tx.msg_type);
    assert(rx.generation == tx.generation);
    assert(rx.cycle == tx.cycle);
    assert(rx.payload_len == KINDLE_IPC_MAX_PAYLOAD);
    assert(memcmp(rx.payload, tx.payload, KINDLE_IPC_MAX_PAYLOAD) == 0);

    close(fds[0]);
    close(fds[1]);
}

int main(void) {
    test_golden_wire_format_and_rejections();
    test_forked_full_lifecycle_roundtrip();
    test_instant_crash_pollhup_detection();
    test_max_payload_roundtrip();
    printf("test_ipc_sock: OK\n");
    return 0;
}
