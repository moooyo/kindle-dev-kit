/* Shared static C11 in-process D-Bus power event observer over `kindle_dbus.h`.
 *
 * Subscribes synchronously to `com.lab126.powerd` signals over the system D-Bus
 * socket, exposes the pollable socket fd for launcher event loops, and allows
 * callers to share the authenticated connection with `kindle_startup_snapshot`
 * and LIPC queries without losing interleaved or coalesced power signals.
 */
#ifndef KINDLE_POWER_OBSERVER_H
#define KINDLE_POWER_OBSERVER_H

#include "kindle_dbus.h"

#include <stdbool.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define KINDLE_POWER_INTERFACE "com.lab126.powerd"

enum kindle_power_event {
    KINDLE_POWER_EVENT_NONE = 0,
    KINDLE_POWER_EVENT_GOING_TO_SCREEN_SAVER,
    KINDLE_POWER_EVENT_OUT_OF_SCREEN_SAVER,
    KINDLE_POWER_EVENT_EXITING_SCREEN_SAVER,
    KINDLE_POWER_EVENT_WAKEUP_FROM_SUSPEND,
    KINDLE_POWER_EVENT_USB_CONFIGURED,
};

enum kindle_power_event_mask {
    KINDLE_POWER_MASK_GOING_TO_SCREEN_SAVER = 1U << 0,
    KINDLE_POWER_MASK_OUT_OF_SCREEN_SAVER = 1U << 1,
    KINDLE_POWER_MASK_EXITING_SCREEN_SAVER = 1U << 2,
    KINDLE_POWER_MASK_WAKEUP_FROM_SUSPEND = 1U << 3,
    KINDLE_POWER_MASK_USB_CONFIGURED = 1U << 4,
    KINDLE_POWER_MASK_DEFAULT =
        KINDLE_POWER_MASK_GOING_TO_SCREEN_SAVER |
        KINDLE_POWER_MASK_OUT_OF_SCREEN_SAVER |
        KINDLE_POWER_MASK_EXITING_SCREEN_SAVER |
        KINDLE_POWER_MASK_USB_CONFIGURED,
    KINDLE_POWER_MASK_ALL =
        KINDLE_POWER_MASK_DEFAULT |
        KINDLE_POWER_MASK_WAKEUP_FROM_SUSPEND,
};

struct kindle_power_observer {
    struct kindle_dbus_client dbus;
    uint32_t event_mask;
    bool connected;
};

/* Initialize `obs` to a disconnected state (`fd == -1`). */
void kindle_power_observer_init(struct kindle_power_observer *obs);

/* Connect to `socket_path` (or resolved system bus socket when NULL) and
 * synchronously register pipelined `AddMatch` rules for all bits in
 * `event_mask` (0 defaults to `KINDLE_POWER_MASK_DEFAULT`). */
bool kindle_power_observer_connect(struct kindle_power_observer *obs,
                                   const char *socket_path,
                                   uint32_t event_mask,
                                   uint64_t deadline_ms);

/* Close the underlying D-Bus socket and clear observer state. */
void kindle_power_observer_close(struct kindle_power_observer *obs);

/* Return the pollable file descriptor, or -1 if disconnected. */
int kindle_power_observer_fd(const struct kindle_power_observer *obs);

/* Return the underlying D-Bus client for shared LIPC / startup-snapshot calls
 * while keeping interleaved signals queued, or NULL if disconnected. */
struct kindle_dbus_client *kindle_power_observer_dbus(struct kindle_power_observer *obs);

/* Map between `com.lab126.powerd` member names and `enum kindle_power_event`. */
enum kindle_power_event kindle_power_event_from_name(const char *name);
const char *kindle_power_event_name(enum kindle_power_event ev);
uint32_t kindle_power_event_mask_bit(enum kindle_power_event ev);

/* Check whether any matching subscribed power event is already buffered in the
 * internal signal queue (e.g. received mid-handshake or mid-LIPC-query). */
bool kindle_power_observer_has_queued_mask(const struct kindle_power_observer *obs,
                                           uint32_t mask);
bool kindle_power_observer_has_queued(const struct kindle_power_observer *obs);

/* Poll for the next matching subscribed `com.lab126.powerd` event (draining
 * queued signals first and skipping unrelated signals/frames).
 * Returns:  1 if a matching event was written to `out_event`,
 *           0 if no matching event arrived within `timeout_ms`,
 *          -1 on socket error, EOF, or disconnected observer. */
int kindle_power_observer_poll(struct kindle_power_observer *obs,
                               int timeout_ms,
                               enum kindle_power_event *out_event);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_POWER_OBSERVER_H */
