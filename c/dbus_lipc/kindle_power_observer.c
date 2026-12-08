#define _GNU_SOURCE
#include "kindle_power_observer.h"

#include <limits.h>
#include <stddef.h>
#include <string.h>

struct power_event_spec {
    enum kindle_power_event ev;
    uint32_t bit;
    const char *name;
    const char *rule;
};

static const struct power_event_spec k_power_events[] = {
    {
        KINDLE_POWER_EVENT_GOING_TO_SCREEN_SAVER,
        KINDLE_POWER_MASK_GOING_TO_SCREEN_SAVER,
        "goingToScreenSaver",
        "type='signal',interface='" KINDLE_POWER_INTERFACE "',member='goingToScreenSaver'",
    },
    {
        KINDLE_POWER_EVENT_OUT_OF_SCREEN_SAVER,
        KINDLE_POWER_MASK_OUT_OF_SCREEN_SAVER,
        "outOfScreenSaver",
        "type='signal',interface='" KINDLE_POWER_INTERFACE "',member='outOfScreenSaver'",
    },
    {
        KINDLE_POWER_EVENT_EXITING_SCREEN_SAVER,
        KINDLE_POWER_MASK_EXITING_SCREEN_SAVER,
        "exitingScreenSaver",
        "type='signal',interface='" KINDLE_POWER_INTERFACE "',member='exitingScreenSaver'",
    },
    {
        KINDLE_POWER_EVENT_WAKEUP_FROM_SUSPEND,
        KINDLE_POWER_MASK_WAKEUP_FROM_SUSPEND,
        "wakeupFromSuspend",
        "type='signal',interface='" KINDLE_POWER_INTERFACE "',member='wakeupFromSuspend'",
    },
    {
        KINDLE_POWER_EVENT_USB_CONFIGURED,
        KINDLE_POWER_MASK_USB_CONFIGURED,
        "usbConfigured",
        "type='signal',interface='" KINDLE_POWER_INTERFACE "',member='usbConfigured'",
    },
};

void kindle_power_observer_init(struct kindle_power_observer *obs) {
    if (!obs) return;
    memset(obs, 0, sizeof(*obs));
    obs->dbus.fd = -1;
}

bool kindle_power_observer_connect(struct kindle_power_observer *obs,
                                   const char *socket_path,
                                   uint32_t event_mask,
                                   uint64_t deadline_ms) {
    if (!obs) return false;
    kindle_power_observer_init(obs);

    if (event_mask == 0) {
        event_mask = KINDLE_POWER_MASK_DEFAULT;
    }
    event_mask &= KINDLE_POWER_MASK_ALL;
    if (event_mask == 0) return false;

    const char *rules[sizeof(k_power_events) / sizeof(k_power_events[0])];
    size_t rule_count = 0;
    for (size_t i = 0; i < sizeof(k_power_events) / sizeof(k_power_events[0]); ++i) {
        if ((event_mask & k_power_events[i].bit) != 0) {
            rules[rule_count++] = k_power_events[i].rule;
        }
    }
    if (rule_count == 0) return false;

    if (!kindle_dbus_connect(&obs->dbus, socket_path, deadline_ms) ||
        !kindle_dbus_add_match_batch(&obs->dbus, rules, rule_count, deadline_ms)) {
        kindle_dbus_close(&obs->dbus);
        return false;
    }

    obs->event_mask = event_mask;
    obs->connected = true;
    return true;
}

void kindle_power_observer_close(struct kindle_power_observer *obs) {
    if (!obs) return;
    if (obs->connected || obs->dbus.fd >= 0) {
        kindle_dbus_close(&obs->dbus);
    }
    obs->event_mask = 0;
    obs->connected = false;
}

int kindle_power_observer_fd(const struct kindle_power_observer *obs) {
    if (!obs || !obs->connected) return -1;
    return obs->dbus.fd;
}

struct kindle_dbus_client *kindle_power_observer_dbus(struct kindle_power_observer *obs) {
    if (!obs || !obs->connected || obs->dbus.fd < 0) return NULL;
    return &obs->dbus;
}

enum kindle_power_event kindle_power_event_from_name(const char *name) {
    if (!name || !*name) return KINDLE_POWER_EVENT_NONE;
    for (size_t i = 0; i < sizeof(k_power_events) / sizeof(k_power_events[0]); ++i) {
        if (strcmp(name, k_power_events[i].name) == 0) {
            return k_power_events[i].ev;
        }
    }
    return KINDLE_POWER_EVENT_NONE;
}

const char *kindle_power_event_name(enum kindle_power_event ev) {
    for (size_t i = 0; i < sizeof(k_power_events) / sizeof(k_power_events[0]); ++i) {
        if (k_power_events[i].ev == ev) {
            return k_power_events[i].name;
        }
    }
    return NULL;
}

uint32_t kindle_power_event_mask_bit(enum kindle_power_event ev) {
    for (size_t i = 0; i < sizeof(k_power_events) / sizeof(k_power_events[0]); ++i) {
        if (k_power_events[i].ev == ev) {
            return k_power_events[i].bit;
        }
    }
    return 0U;
}

bool kindle_power_observer_has_queued_mask(const struct kindle_power_observer *obs,
                                           uint32_t mask) {
    if (!obs || !obs->connected || obs->dbus.sig_count == 0) return false;
    uint32_t active_mask = obs->event_mask & mask;
    if (active_mask == 0) return false;
    for (size_t i = 0; i < obs->dbus.sig_count; ++i) {
        size_t idx = (obs->dbus.sig_head + i) % KINDLE_DBUS_SIGNAL_QUEUE_CAP;
        const struct kindle_dbus_signal *sig = &obs->dbus.sig_queue[idx];
        if (strcmp(sig->interface, KINDLE_POWER_INTERFACE) != 0) continue;
        enum kindle_power_event ev = kindle_power_event_from_name(sig->member);
        if ((kindle_power_event_mask_bit(ev) & active_mask) != 0) {
            return true;
        }
    }
    return false;
}

bool kindle_power_observer_has_queued(const struct kindle_power_observer *obs) {
    if (!obs || !obs->connected) return false;
    if (obs->dbus.read_pos < obs->dbus.read_len) return true;
    return kindle_power_observer_has_queued_mask(obs, obs->event_mask);
}

int kindle_power_observer_poll(struct kindle_power_observer *obs,
                               int timeout_ms,
                               enum kindle_power_event *out_event) {
    if (!obs || !obs->connected || obs->dbus.fd < 0 || !out_event) return -1;
    *out_event = KINDLE_POWER_EVENT_NONE;

    uint64_t deadline = 0;
    if (timeout_ms > 0) {
        uint64_t now = kindle_dbus_monotonic_ms();
        if (now == UINT64_MAX) return -1;
        deadline = now + (uint64_t)timeout_ms;
    }

    for (;;) {
        int step_timeout = 0;
        if (obs->dbus.sig_count > 0) {
            step_timeout = 0;
        } else if (timeout_ms < 0) {
            step_timeout = -1;
        } else if (timeout_ms > 0) {
            uint64_t now = kindle_dbus_monotonic_ms();
            if (now == UINT64_MAX) return -1;
            if (now >= deadline) {
                if (!kindle_dbus_has_buffered_data(&obs->dbus)) return 0;
                step_timeout = 0;
            } else {
                uint64_t diff = deadline - now;
                step_timeout = diff > (uint64_t)INT_MAX ? INT_MAX : (int)diff;
            }
        }

        struct kindle_dbus_signal sig;
        int r = kindle_dbus_poll_signal(&obs->dbus, step_timeout, &sig);
        if (r <= 0) return r;

        if (strcmp(sig.interface, KINDLE_POWER_INTERFACE) == 0) {
            enum kindle_power_event ev = kindle_power_event_from_name(sig.member);
            if ((kindle_power_event_mask_bit(ev) & obs->event_mask) != 0) {
                *out_event = ev;
                return 1;
            }
        }
    }
}
