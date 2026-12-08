/* Event-driven Unix socketpair supervisor IPC (`SOCK_SEQPACKET` on Linux,
 * identically framed `SOCK_STREAM` on non-Linux Unix).
 *
 * Implements the schema-first `KIPC` v2 binary wire protocol (defined in
 * `protocol/kipc_v2.json` and generated into `kindle_ipc_wire.h`) with
 * `SCM_RIGHTS` ancillary file-descriptor passing and instant `POLLHUP`/EOF
 * peer-crash detection.
 */
#ifndef KINDLE_IPC_SOCK_H
#define KINDLE_IPC_SOCK_H

#include "kindle_ipc_wire.h"

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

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

/* Encode `msg` into a 28-byte little-endian `KIPC` v2 header + `payload_len` bytes. */
bool kindle_ipc_encode(const struct kindle_ipc_msg *msg,
                       uint8_t *buf,
                       size_t cap,
                       size_t *out_len);

/* Decode a complete wire frame (`28 + payload_len` bytes) into `*out`. */
bool kindle_ipc_decode(const uint8_t *buf, size_t len, struct kindle_ipc_msg *out);

/* Send one framed message with optional `SCM_RIGHTS` ancillary file descriptors
 * (`0 <= fd_count <= KINDLE_IPC_MAX_FDS`), bounded by `timeout_ms`
 * (< 0 blocks indefinitely, 0 is non-blocking, > 0 waits up to `timeout_ms`).
 * Returns:  1 on success,
 *           0 on timeout,
 *          -1 on peer close (`EPIPE`/`ECONNRESET`) or error. */
int kindle_ipc_send_fds(int fd,
                        const struct kindle_ipc_msg *msg,
                        const int *fds,
                        size_t fd_count,
                        int timeout_ms);

/* Receive one framed message and any `SCM_RIGHTS` ancillary file descriptors.
 * All received descriptors are marked `FD_CLOEXEC` (`MSG_CMSG_CLOEXEC` on Linux,
 * `fcntl(FD_CLOEXEC)` on non-Linux Unix).
 * If `fds_out == NULL`, any attached descriptors are closed cleanly without error.
 * If `fds_out != NULL` and more than `fds_cap` descriptors arrive (or `MSG_CTRUNC`),
 * all received descriptors are closed and `-1` is returned.
 * Returns:  1 if a valid message was written to `*out`,
 *           0 on timeout with no message available,
 *          -1 on peer close (`POLLHUP`/EOF) or protocol/socket error. */
int kindle_ipc_recv_fds(int fd,
                        struct kindle_ipc_msg *out,
                        int *fds_out,
                        size_t fds_cap,
                        size_t *fd_count_out,
                        int timeout_ms);

/* Thin wrappers for messages without ancillary file descriptors. */
int kindle_ipc_send(int fd, const struct kindle_ipc_msg *msg, int timeout_ms);
int kindle_ipc_recv(int fd, struct kindle_ipc_msg *out, int timeout_ms);

/* Pack snapshot display fields into the `flags` bitfield. */
uint16_t kindle_ipc_pack_snapshot_flags(uint8_t epdc,
                                        uint8_t portrait,
                                        uint8_t fb_rotate,
                                        uint8_t launch_mode);

/* Set or clear the `KINDLE_IPC_FLAG_HAS_FDS` flag and `payload[0]` FD slot mask
 * (`KINDLE_IPC_FD_MASK_*`). Returns false if `fd_mask` has unknown bits set. */
bool kindle_ipc_msg_set_fd_mask(struct kindle_ipc_msg *msg, uint8_t fd_mask);

/* Extract the FD slot mask from `msg` (returns 0 if `KINDLE_IPC_FLAG_HAS_FDS` is unset). */
uint8_t kindle_ipc_msg_get_fd_mask(const struct kindle_ipc_msg *msg);

/* Count the number of populated FD slots in `fd_mask` (`0..=KINDLE_IPC_MAX_FDS`). */
size_t kindle_ipc_fd_mask_count(uint8_t fd_mask);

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
