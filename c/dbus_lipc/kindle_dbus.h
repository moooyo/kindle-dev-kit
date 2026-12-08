/* Self-contained static C11 direct Unix-socket D-Bus 1.0 & LIPC client.
 *
 * Features:
 * - Zero external dependencies (compiles cleanly with static ARMv7 musl).
 * - Pipelined SASL `AUTH EXTERNAL` + single-write `BEGIN\r\n + Hello`.
 * - Pipelined batch LIPC `get<Property>Str` queries with out-of-order
 *   `reply_serial` matching, UTF-8 validation, and monotonic deadlines.
 * - Pipelined `org.freedesktop.DBus.AddMatch` and non-blocking signal polling
 *   with an internal queue so signals arriving mid-query are never dropped.
 */
#ifndef KINDLE_DBUS_H
#define KINDLE_DBUS_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define KINDLE_DBUS_DEFAULT_SOCKET "/var/run/dbus/system_bus_socket"
#define KINDLE_DBUS_MAX_FRAME_BYTES 65536U
#define KINDLE_DBUS_MAX_BATCH 8U
#define KINDLE_DBUS_MAX_VALUE_BYTES 1024U
#define KINDLE_DBUS_MAX_IDENT_BYTES 128U
#define KINDLE_DBUS_SIGNAL_QUEUE_CAP 32U
#define KINDLE_DBUS_READ_BUF_BYTES 4096U

struct kindle_dbus_signal {
    char interface[KINDLE_DBUS_MAX_IDENT_BYTES];
    char member[KINDLE_DBUS_MAX_IDENT_BYTES];
    char body_sig[32];
    bool has_string_arg;
    char string_arg[KINDLE_DBUS_MAX_VALUE_BYTES + 1];
    bool has_int_arg;
    int32_t int_arg;
};

struct kindle_dbus_client {
    int fd;
    uint32_t next_serial;
    struct kindle_dbus_signal sig_queue[KINDLE_DBUS_SIGNAL_QUEUE_CAP];
    size_t sig_head;
    size_t sig_count;
    unsigned char read_buf[KINDLE_DBUS_READ_BUF_BYTES];
    size_t read_pos;
    size_t read_len;
};

struct kindle_lipc_query {
    const char *service;
    const char *property;
    bool trim;
    bool optional;
    size_t max_len;          /* 0 defaults to KINDLE_DBUS_MAX_VALUE_BYTES */
    uint64_t item_deadline_ms; /* 0 inherits batch deadline */
    /* Output fields populated by `kindle_dbus_lipc_query_batch`: */
    bool ok;
    char value[KINDLE_DBUS_MAX_VALUE_BYTES + 1];
    size_t value_len;
};

/* Monotonic clock in milliseconds (UINT64_MAX on error). */
uint64_t kindle_dbus_monotonic_ms(void);

/* Parse a D-Bus `unix:path=...` address string (taking the first `;`-delimited
 * entry, finding `path=` anywhere among comma-separated params, percent-decoding
 * `%XX`, and rejecting invalid/truncated escapes, NUL bytes, invalid UTF-8, or
 * non-absolute paths). */
bool kindle_dbus_parse_unix_address(const char *address, char *out, size_t out_cap);

/* Resolve system bus socket path from `DBUS_SYSTEM_BUS_ADDRESS` (`unix:path=...`)
 * or fall back to `/var/run/dbus/system_bus_socket`. */
bool kindle_dbus_resolve_socket_path(char *out, size_t out_cap);

/* Connect to `socket_path` (or resolved system socket when NULL; a leading `@`
 * selects a Linux abstract Unix socket), perform SASL EXTERNAL auth, and
 * pipeline `BEGIN\r\n + Hello`. */
bool kindle_dbus_connect(struct kindle_dbus_client *client,
                         const char *socket_path,
                         uint64_t deadline_ms);

/* Connect to a peer-to-peer D-Bus Unix socket (e.g. `@/com/ubuntu/upstart` on
 * Linux or a filesystem path), perform SASL EXTERNAL auth, and send `BEGIN\r\n`
 * without sending `org.freedesktop.DBus.Hello`. */
bool kindle_dbus_connect_p2p(struct kindle_dbus_client *client,
                             const char *socket_path,
                             uint64_t deadline_ms);

/* Close the D-Bus socket and clear client state. */
void kindle_dbus_close(struct kindle_dbus_client *client);

struct kindle_dbus_reply {
    bool little_endian;
    bool is_error;
    char error_name[KINDLE_DBUS_MAX_IDENT_BYTES];
    char body_sig[32];
    unsigned char *body;
    size_t body_len;
};

/* Release heap memory owned by `reply` and zero the struct. */
void kindle_dbus_reply_free(struct kindle_dbus_reply *reply);

/* Send a D-Bus METHOD_CALL with an optional custom body signature and
 * pre-marshaled little-endian body, wait for its matching METHOD_RETURN or
 * ERROR (queueing any interleaved signals), and populate `reply_out`.
 * Returns true if a reply frame arrived before `deadline_ms`; check
 * `reply_out->is_error` to distinguish METHOD_RETURN from ERROR. */
bool kindle_dbus_call_raw(struct kindle_dbus_client *client,
                          const char *dest,
                          const char *path,
                          const char *iface,
                          const char *member,
                          const char *body_sig,
                          const void *body,
                          size_t body_len,
                          uint64_t deadline_ms,
                          struct kindle_dbus_reply *reply_out);

/* Pipeline `count` (1..=KINDLE_DBUS_MAX_BATCH) read-only LIPC `get<Prop>Str`
 * calls in one socket write and match replies by `reply_serial` (out-of-order
 * safe). Returns true if every non-optional query succeeded before deadline. */
bool kindle_dbus_lipc_query_batch(struct kindle_dbus_client *client,
                                  struct kindle_lipc_query *items,
                                  size_t count,
                                  uint64_t deadline_ms);

/* Convenience wrapper for a single LIPC string property query. */
bool kindle_dbus_lipc_get_string(struct kindle_dbus_client *client,
                                 const char *service,
                                 const char *property,
                                 bool trim,
                                 uint64_t deadline_ms,
                                 char *out,
                                 size_t out_cap,
                                 size_t *out_len);

/* Query a single integer LIPC property via `get<Property>Int` (`(ui)` / `(ii)`). */
bool kindle_dbus_lipc_get_int(struct kindle_dbus_client *client,
                              const char *service,
                              const char *property,
                              uint64_t deadline_ms,
                              int32_t *out_value);

/* Write a single integer LIPC property via `set<Property>Int(i)` (`(u)` / `(i)`). */
bool kindle_dbus_lipc_set_int(struct kindle_dbus_client *client,
                              const char *service,
                              const char *property,
                              int32_t value,
                              uint64_t deadline_ms);

/* Pipeline `count` `org.freedesktop.DBus.AddMatch` rules and wait for every
 * `METHOD_RETURN`. Returns true iff every rule was accepted before deadline. */
bool kindle_dbus_add_match_batch(struct kindle_dbus_client *client,
                                 const char *const *rules,
                                 size_t count,
                                 uint64_t deadline_ms);

/* Return true when unread socket bytes or queued signals are already buffered
 * in `client`. Callers that poll `client->fd` directly must drain buffered data
 * before sleeping in `poll()`. */
bool kindle_dbus_has_buffered_data(const struct kindle_dbus_client *client);

/* Poll for the next signal (draining queued signals first).
 * Returns:  1 if a signal was written to `out`,
 *           0 on timeout with no signal available,
 *          -1 on socket error / EOF. */
int kindle_dbus_poll_signal(struct kindle_dbus_client *client,
                            int timeout_ms,
                            struct kindle_dbus_signal *out);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_DBUS_H */
