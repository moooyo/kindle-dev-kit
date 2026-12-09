/* Direct zero-subprocess Upstart 0.6 D-Bus client built on `kindle_dbus.h`.
 *
 * Replaces `fork`/`exec` of Upstart's `status`/`stop`/`start` CLI utilities
 * (e.g. `statusbar` lifecycle management on Kindle) by speaking directly to
 * Upstart's peer-to-peer D-Bus socket (`@/com/ubuntu/upstart` on Linux) or a
 * custom test Unix socket.
 *
 * `struct kindle_upstart_client` caches resolved `job_path` and default
 * `inst_path` object paths keyed by job name so repeated status/stop/start
 * calls skip redundant `GetJobByName`/`GetInstanceByName` RPCs.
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

#define KINDLE_UPSTART_CACHE_CAP 8U
#define KINDLE_UPSTART_JOB_NAME_CAP 64U
#define KINDLE_UPSTART_PATH_CAP 256U

struct kindle_upstart_cache_entry {
    bool valid;
    char job_name[KINDLE_UPSTART_JOB_NAME_CAP];
    char job_path[KINDLE_UPSTART_PATH_CAP];
    bool has_inst_path;
    char inst_path[KINDLE_UPSTART_PATH_CAP];
};

struct kindle_upstart_client {
    struct kindle_dbus_client dbus;
    struct kindle_upstart_cache_entry cache[KINDLE_UPSTART_CACHE_CAP];
    size_t cache_next_evict;
    uint32_t cache_hits;
    uint32_t cache_misses;
};

/* Initialize a `kindle_upstart_client` (fd = -1, empty path cache). */
void kindle_upstart_client_init(struct kindle_upstart_client *client);

/* Connect a cached Upstart D-Bus client to `socket_path` (or
 * `KINDLE_UPSTART_DEFAULT_SOCKET` when NULL/empty). */
bool kindle_upstart_client_connect(struct kindle_upstart_client *client,
                                   const char *socket_path,
                                   uint64_t deadline_ms);

/* Close the underlying D-Bus socket and clear cached Upstart paths. */
void kindle_upstart_client_close(struct kindle_upstart_client *client);

/* Invalidate cached paths for `job_name` (or all entries when `job_name == NULL`). */
void kindle_upstart_client_invalidate(struct kindle_upstart_client *client,
                                      const char *job_name);

/* Cached `GetJobByName(s) -> (o)` using `client->cache`. */
bool kindle_upstart_client_get_job_path(struct kindle_upstart_client *client,
                                        const char *job_name,
                                        char *path_out,
                                        size_t cap,
                                        uint64_t deadline_ms);

/* Cached default-instance (`inst_name == NULL || ""`) lookup, or direct
 * `GetInstanceByName(s) -> (o)` for named instances. */
bool kindle_upstart_client_get_instance_path(struct kindle_upstart_client *client,
                                             const char *job_name,
                                             const char *job_path,
                                             const char *inst_name,
                                             char *path_out,
                                             size_t cap,
                                             uint64_t deadline_ms);

/* Query job instance state using cached `job_path` & `inst_path`. */
bool kindle_upstart_client_job_status(struct kindle_upstart_client *client,
                                      const char *job_name,
                                      char *state_out,
                                      size_t cap,
                                      uint64_t deadline_ms);

/* Stop a job's default instance using cached `job_path` & `inst_path`
 * (invalidating the cached `inst_path` once stopped). */
bool kindle_upstart_client_stop_job(struct kindle_upstart_client *client,
                                    const char *job_name,
                                    bool wait,
                                    uint64_t deadline_ms);

/* Start a job using cached `job_path` and cache the returned `inst_path`. */
bool kindle_upstart_client_start_job(struct kindle_upstart_client *client,
                                     const char *job_name,
                                     bool wait,
                                     uint64_t deadline_ms);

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
 * `com.ubuntu.Upstart0_6.Job.GetInstanceByName(s) -> (o)`.
 * Pass `inst_name == NULL` or `""` for the default singleton instance. */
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
