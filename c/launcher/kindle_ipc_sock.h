/* Event-driven Unix socketpair supervisor IPC (`SOCK_SEQPACKET` on Linux,
 * identically framed `SOCK_STREAM` on non-Linux Unix).
 *
 * Replaces multi-file polling IPC with a single kernel-managed socketpair
 * providing instant `POLLHUP`/EOF crash detection and a fixed 28-byte
 * little-endian `KIPC` v1 wire header matching `crates/kindle-hw/src/supervisor_sock.rs`.
 */
#ifndef KINDLE_IPC_SOCK_H
#define KINDLE_IPC_SOCK_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define KINDLE_SUP_IPC_FD "KINDLE_SUP_IPC_FD"

#define KINDLE_IPC_MAGIC_0 ((uint8_t)'K')
#define KINDLE_IPC_MAGIC_1 ((uint8_t)'I')
#define KINDLE_IPC_MAGIC_2 ((uint8_t)'P')
#define KINDLE_IPC_MAGIC_3 ((uint8_t)'C')
#define KINDLE_IPC_PROTOCOL_VERSION 1U
#define KINDLE_IPC_HEADER_BYTES 28U
#define KINDLE_IPC_MAX_PAYLOAD 256U
#define KINDLE_IPC_MAX_FRAME_BYTES (KINDLE_IPC_HEADER_BYTES + KINDLE_IPC_MAX_PAYLOAD)

enum kindle_ipc_msg_type {
    KINDLE_IPC_MSG_HELLO_SNAPSHOT = 1,
    KINDLE_IPC_MSG_DISPLAY_READY = 2,
    KINDLE_IPC_MSG_LIFECYCLE_READY = 3,
    KINDLE_IPC_MSG_SLEEP_REQ = 4,
    KINDLE_IPC_MSG_SLEEP_ACK = 5,
    KINDLE_IPC_MSG_WAKE_REQ = 6,
    KINDLE_IPC_MSG_WAKE_ACK = 7,
    KINDLE_IPC_MSG_ORDINARY_EXIT = 8,
};

/* Snapshot & capability bit layout inside `flags` (uint16_t, non-overlapping). */
#define KINDLE_IPC_EPDC_SHIFT 0U
#define KINDLE_IPC_EPDC_MASK 0x0003U
#define KINDLE_IPC_EPDC_NONE 0U
#define KINDLE_IPC_EPDC_Y8 1U
#define KINDLE_IPC_EPDC_Y8INV 2U
#define KINDLE_IPC_EPDC_FRAMEBUFFER 3U

#define KINDLE_IPC_PORTRAIT_SHIFT 2U
#define KINDLE_IPC_PORTRAIT_MASK 0x001CU
#define KINDLE_IPC_PORTRAIT_NONE 0U
#define KINDLE_IPC_PORTRAIT_FIXED 1U
#define KINDLE_IPC_PORTRAIT_CALIBRATED 2U
#define KINDLE_IPC_PORTRAIT_UP 3U
#define KINDLE_IPC_PORTRAIT_DOWN 4U

#define KINDLE_IPC_FB_ROTATE_SHIFT 5U
#define KINDLE_IPC_FB_ROTATE_MASK 0x0060U

#define KINDLE_IPC_MODE_SHIFT 7U
#define KINDLE_IPC_MODE_MASK 0x0180U
#define KINDLE_IPC_MODE_NORMAL 0U
#define KINDLE_IPC_MODE_RESUME 1U
#define KINDLE_IPC_MODE_NATIVE_RETURN 2U

#define KINDLE_IPC_FLAG_HAS_SNAPSHOT 0x0200U
#define KINDLE_IPC_FLAG_OK 0x0400U
#define KINDLE_IPC_FLAG_COVER_PRESENTED 0x0800U
#define KINDLE_IPC_FLAG_ALLOW_COVER 0x1000U
#define KINDLE_IPC_FLAG_FRAMEBUFFER8_CAP 0x2000U
#define KINDLE_IPC_FLAG_WAIT_DISPLAY 0x4000U

struct kindle_ipc_msg {
    uint8_t msg_type;
    uint16_t flags;
    uint64_t generation;
    uint64_t cycle;
    uint16_t payload_len;
    uint8_t payload[KINDLE_IPC_MAX_PAYLOAD];
};

/* Create an IPC socketpair (`fds[0]` supervisor end, `fds[1]` child end).
 * Uses `SOCK_SEQPACKET` on Linux and `SOCK_STREAM` on non-Linux Unix.
 * Both ends start with `FD_CLOEXEC` and `O_NONBLOCK` enabled; call
 * `kindle_ipc_prepare_child_fd(fds[1])` inside the forked child before `execv`. */
bool kindle_ipc_pair_create(int fds[2]);

/* Same as `kindle_ipc_pair_create`, with configurable `O_NONBLOCK`. */
bool kindle_ipc_pair_create_ex(int fds[2], bool nonblocking);

/* Clear `FD_CLOEXEC` on `fd` and export `KINDLE_SUP_IPC_FD=<fd>` in the child
 * environment prior to `execv`. */
bool kindle_ipc_prepare_child_fd(int fd);

/* Parse `KINDLE_SUP_IPC_FD` from the environment. Returns fd >= 0 or -1 when
 * unset or invalid. */
int kindle_ipc_fd_from_env(void);

/* Encode `msg` into a 28-byte little-endian `KIPC` header + `payload_len` bytes. */
bool kindle_ipc_encode(const struct kindle_ipc_msg *msg,
                       uint8_t *buf,
                       size_t cap,
                       size_t *out_len);

/* Decode a complete wire frame (`28 + payload_len` bytes) into `*out`. */
bool kindle_ipc_decode(const uint8_t *buf, size_t len, struct kindle_ipc_msg *out);

/* Send one framed message with `timeout_ms` (< 0 blocks indefinitely, 0 is
 * non-blocking, > 0 waits up to `timeout_ms`).
 * Returns:  1 on success,
 *           0 on timeout,
 *          -1 on peer close (`EPIPE`/`ECONNRESET`) or error. */
int kindle_ipc_send(int fd, const struct kindle_ipc_msg *msg, int timeout_ms);

/* Receive one framed message with `timeout_ms` (< 0 blocks indefinitely, 0 is
 * non-blocking, > 0 waits up to `timeout_ms`).
 * Returns:  1 if a valid message was written to `*out`,
 *           0 on timeout with no message available,
 *          -1 on peer close (`POLLHUP`/EOF) or protocol/socket error. */
int kindle_ipc_recv(int fd, struct kindle_ipc_msg *out, int timeout_ms);

/* Pack snapshot display fields into the `flags` bitfield. */
uint16_t kindle_ipc_pack_snapshot_flags(uint8_t epdc,
                                        uint8_t portrait,
                                        uint8_t fb_rotate,
                                        uint8_t launch_mode);

/* Typed message builders. */
void kindle_ipc_msg_hello_snapshot(struct kindle_ipc_msg *out,
                                   uint64_t generation,
                                   uint8_t epdc,
                                   uint8_t portrait,
                                   uint8_t fb_rotate,
                                   uint8_t launch_mode,
                                   bool wait_display);

void kindle_ipc_msg_display_ready(struct kindle_ipc_msg *out, uint64_t generation);

void kindle_ipc_msg_lifecycle_ready(struct kindle_ipc_msg *out,
                                    uint64_t generation,
                                    bool framebuffer8_cap);

void kindle_ipc_msg_sleep_req(struct kindle_ipc_msg *out,
                              uint64_t generation,
                              uint64_t cycle,
                              bool allow_cover);

void kindle_ipc_msg_sleep_ack(struct kindle_ipc_msg *out,
                              uint64_t generation,
                              uint64_t cycle,
                              bool cover_presented,
                              bool ok);

void kindle_ipc_msg_wake_req(struct kindle_ipc_msg *out,
                             uint64_t generation,
                             uint64_t cycle,
                             bool has_snapshot,
                             uint8_t epdc,
                             uint8_t portrait,
                             uint8_t fb_rotate);

void kindle_ipc_msg_wake_ack(struct kindle_ipc_msg *out,
                             uint64_t generation,
                             uint64_t cycle,
                             bool ok);

void kindle_ipc_msg_ordinary_exit(struct kindle_ipc_msg *out,
                                  uint64_t generation,
                                  uint32_t pid);

/* Extract the 4-byte little-endian PID payload from an `ORDINARY_EXIT` message. */
bool kindle_ipc_msg_extract_pid(const struct kindle_ipc_msg *msg, uint32_t *pid_out);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_IPC_SOCK_H */
