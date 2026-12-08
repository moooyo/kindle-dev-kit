/* Direct zero-subprocess Upstart 0.6 D-Bus client built on `kindle_dbus.h`.
 *
 * Replaces `fork`/`exec` of Upstart's `status`/`stop`/`start` CLI utilities
 * (e.g. `statusbar` lifecycle management on Kindle) by speaking directly to
 * Upstart's peer-to-peer D-Bus socket (`@/com/ubuntu/upstart` on Linux) or a
 * custom test Unix socket.
 */
#ifndef KINDLE_UPSTART_DBUS_H
#define KINDLE_UPSTART_DBUS_H

#include "kindle_dbus.h"

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define KINDLE_UPSTART_DEFAULT_SOCKET "@/com/ubuntu/upstart"
#define KINDLE_UPSTART_SERVICE "com.ubuntu.Upstart"
#define KINDLE_UPSTART_PATH "/com/ubuntu/Upstart"
#define KINDLE_UPSTART_IFACE "com.ubuntu.Upstart0_6"
#define KINDLE_UPSTART_JOB_IFACE "com.ubuntu.Upstart0_6.Job"
#define KINDLE_UPSTART_INSTANCE_IFACE "com.ubuntu.Upstart0_6.Instance"
#define KINDLE_DBUS_PROPERTIES_IFACE "org.freedesktop.DBus.Properties"

/* Connect to Upstart's peer-to-peer D-Bus socket (`socket_path` or
 * `KINDLE_UPSTART_DEFAULT_SOCKET` when NULL/empty) using SASL EXTERNAL auth. */
bool kindle_upstart_connect(struct kindle_dbus_client *client,
                            const char *socket_path,
                            uint64_t deadline_ms);

/* Resolve an Upstart job name to its D-Bus object path via
 * `com.ubuntu.Upstart0_6.GetJobByName(s) -> (o)`. */
bool kindle_upstart_get_job_path(struct kindle_dbus_client *client,
                                 const char *job_name,
                                 char *path_out,
                                 size_t cap,
                                 uint64_t deadline_ms);

/* Resolve an Upstart job instance object path via
 * `com.ubuntu.Upstart0_6.Job.GetInstanceByName(as) -> (o)`.
 * Pass `inst_name == NULL` or `""` for the default (empty array `[]`) instance. */
bool kindle_upstart_get_instance_path(struct kindle_dbus_client *client,
                                      const char *job_path,
                                      const char *inst_name,
                                      char *path_out,
                                      size_t cap,
                                      uint64_t deadline_ms);

/* Query an Upstart job's instance state string (e.g. `"running"`, `"waiting"`)
 * via `org.freedesktop.DBus.Properties.Get("com.ubuntu.Upstart0_6.Instance", "state")`.
 * Returns false if the job does not exist or a transport/timeout error occurs. */
bool kindle_upstart_job_status(struct kindle_dbus_client *client,
                               const char *job_name,
                               char *state_out,
                               size_t cap,
                               uint64_t deadline_ms);

/* Stop an Upstart job's default instance via
 * `com.ubuntu.Upstart0_6.Instance.Stop(b)`. */
bool kindle_upstart_stop_job(struct kindle_dbus_client *client,
                             const char *job_name,
                             bool wait,
                             uint64_t deadline_ms);

/* Start an Upstart job with an empty environment array via
 * `com.ubuntu.Upstart0_6.Job.Start(asb)`. */
bool kindle_upstart_start_job(struct kindle_dbus_client *client,
                              const char *job_name,
                              bool wait,
                              uint64_t deadline_ms);

#ifdef __cplusplus
}
#endif

#endif /* KINDLE_UPSTART_DBUS_H */
