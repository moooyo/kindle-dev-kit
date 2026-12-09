#define _GNU_SOURCE
#include "kindle_upstart_dbus.h"

#include <string.h>

#define UPSTART_BODY_BUF_CAP 1024U
#define UPSTART_PATH_BUF_CAP KINDLE_UPSTART_PATH_CAP
#define UPSTART_LEGACY_CACHE_SLOTS 4U

struct upstart_body_buf {
    unsigned char data[UPSTART_BODY_BUF_CAP];
    size_t len;
    bool overflow;
};

struct upstart_cache_view {
    struct kindle_upstart_cache_entry *entries;
    size_t cap;
    size_t *next_evict;
    uint32_t *hits;
    uint32_t *misses;
};

/* Per-connection path cache backing the legacy `struct kindle_dbus_client *`
 * functions so callers that have not yet migrated to `struct kindle_upstart_client`
 * also skip redundant `GetJobByName`/`GetInstanceByName` RPCs. */
struct upstart_legacy_slot {
    bool in_use;
    const struct kindle_dbus_client *client_ptr;
    int fd;
    uint32_t last_serial;
    struct kindle_upstart_cache_entry cache[KINDLE_UPSTART_CACHE_CAP];
    size_t next_evict;
    uint32_t hits;
    uint32_t misses;
};

static struct upstart_legacy_slot g_legacy_slots[UPSTART_LEGACY_CACHE_SLOTS];
static size_t g_legacy_next_evict = 0;

static void legacy_slot_reset(struct upstart_legacy_slot *slot) {
    memset(slot, 0, sizeof(*slot));
    slot->fd = -1;
}

static void legacy_cache_invalidate_client(const struct kindle_dbus_client *client) {
    if (!client) {
        return;
    }
    for (size_t i = 0; i < UPSTART_LEGACY_CACHE_SLOTS; ++i) {
        if (g_legacy_slots[i].in_use &&
            (g_legacy_slots[i].client_ptr == client ||
             (client->fd >= 0 && g_legacy_slots[i].fd == client->fd))) {
            legacy_slot_reset(&g_legacy_slots[i]);
        }
    }
}

static struct upstart_cache_view legacy_cache_for_client(const struct kindle_dbus_client *client) {
    struct upstart_cache_view view = {NULL, 0, NULL, NULL, NULL};
    if (!client || client->fd < 0) {
        return view;
    }
    struct upstart_legacy_slot *found = NULL;
    struct upstart_legacy_slot *free_slot = NULL;
    for (size_t i = 0; i < UPSTART_LEGACY_CACHE_SLOTS; ++i) {
        if (g_legacy_slots[i].in_use &&
            g_legacy_slots[i].client_ptr == client &&
            g_legacy_slots[i].fd == client->fd) {
            found = &g_legacy_slots[i];
            break;
        }
        if (!g_legacy_slots[i].in_use && !free_slot) {
            free_slot = &g_legacy_slots[i];
        }
    }
    if (found) {
        /* If the caller reconnected on the same stack variable & fd without
         * going through `kindle_upstart_connect`, `next_serial` drops back to 0. */
        if (client->next_serial < found->last_serial) {
            legacy_slot_reset(found);
            found->in_use = true;
            found->client_ptr = client;
            found->fd = client->fd;
        }
    } else {
        found = free_slot;
        if (!found) {
            found = &g_legacy_slots[g_legacy_next_evict % UPSTART_LEGACY_CACHE_SLOTS];
            g_legacy_next_evict++;
        }
        legacy_slot_reset(found);
        found->in_use = true;
        found->client_ptr = client;
        found->fd = client->fd;
    }
    found->last_serial = client->next_serial;

    view.entries = found->cache;
    view.cap = KINDLE_UPSTART_CACHE_CAP;
    view.next_evict = &found->next_evict;
    view.hits = &found->hits;
    view.misses = &found->misses;
    return view;
}

static void legacy_cache_sync_serial(const struct kindle_dbus_client *client) {
    if (!client || client->fd < 0) {
        return;
    }
    for (size_t i = 0; i < UPSTART_LEGACY_CACHE_SLOTS; ++i) {
        if (g_legacy_slots[i].in_use &&
            g_legacy_slots[i].client_ptr == client &&
            g_legacy_slots[i].fd == client->fd) {
            g_legacy_slots[i].last_serial = client->next_serial;
            return;
        }
    }
}

static struct upstart_cache_view client_cache_view(struct kindle_upstart_client *client) {
    struct upstart_cache_view view;
    view.entries = client ? client->cache : NULL;
    view.cap = client ? KINDLE_UPSTART_CACHE_CAP : 0U;
    view.next_evict = client ? &client->cache_next_evict : NULL;
    view.hits = client ? &client->cache_hits : NULL;
    view.misses = client ? &client->cache_misses : NULL;
    return view;
}

static struct kindle_upstart_cache_entry *cache_find(struct upstart_cache_view *cache,
                                                     const char *job_name) {
    if (!cache || !cache->entries || !job_name || !*job_name) {
        return NULL;
    }
    for (size_t i = 0; i < cache->cap; ++i) {
        if (cache->entries[i].valid && strcmp(cache->entries[i].job_name, job_name) == 0) {
            return &cache->entries[i];
        }
    }
    return NULL;
}

static struct kindle_upstart_cache_entry *cache_upsert_job(struct upstart_cache_view *cache,
                                                           const char *job_name,
                                                           const char *job_path) {
    if (!cache || !cache->entries || !job_name || !*job_name || !job_path || !*job_path) {
        return NULL;
    }
    size_t nlen = strlen(job_name);
    size_t plen = strlen(job_path);
    if (nlen >= KINDLE_UPSTART_JOB_NAME_CAP || plen >= KINDLE_UPSTART_PATH_CAP) {
        return NULL;
    }
    struct kindle_upstart_cache_entry *entry = cache_find(cache, job_name);
    if (!entry) {
        for (size_t i = 0; i < cache->cap; ++i) {
            if (!cache->entries[i].valid) {
                entry = &cache->entries[i];
                break;
            }
        }
        if (!entry) {
            size_t idx = cache->next_evict ? (*cache->next_evict % cache->cap) : 0U;
            if (cache->next_evict) {
                *cache->next_evict += 1U;
            }
            entry = &cache->entries[idx];
        }
        memset(entry, 0, sizeof(*entry));
        entry->valid = true;
        memcpy(entry->job_name, job_name, nlen + 1U);
    } else if (strcmp(entry->job_path, job_path) != 0) {
        entry->has_inst_path = false;
        entry->inst_path[0] = '\0';
    }
    memcpy(entry->job_path, job_path, plen + 1U);
    return entry;
}

static void cache_set_inst(struct upstart_cache_view *cache,
                           const char *job_name,
                           const char *inst_path) {
    struct kindle_upstart_cache_entry *entry = cache_find(cache, job_name);
    if (!entry) {
        return;
    }
    if (!inst_path || !*inst_path) {
        entry->has_inst_path = false;
        entry->inst_path[0] = '\0';
        return;
    }
    size_t plen = strlen(inst_path);
    if (plen >= KINDLE_UPSTART_PATH_CAP) {
        entry->has_inst_path = false;
        entry->inst_path[0] = '\0';
        return;
    }
    memcpy(entry->inst_path, inst_path, plen + 1U);
    entry->has_inst_path = true;
}

static void cache_clear_inst(struct upstart_cache_view *cache, const char *job_name) {
    cache_set_inst(cache, job_name, NULL);
}

static void cache_invalidate(struct upstart_cache_view *cache, const char *job_name) {
    if (!cache || !cache->entries) {
        return;
    }
    if (!job_name) {
        memset(cache->entries, 0, cache->cap * sizeof(*cache->entries));
        return;
    }
    struct kindle_upstart_cache_entry *entry = cache_find(cache, job_name);
    if (entry) {
        memset(entry, 0, sizeof(*entry));
    }
}

static uint32_t upstart_decode_u32(const unsigned char *p, bool le) {
    if (le) {
        return (uint32_t)p[0] | ((uint32_t)p[1] << 8) |
               ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
    }
    return ((uint32_t)p[0] << 24) | ((uint32_t)p[1] << 16) |
           ((uint32_t)p[2] << 8) | (uint32_t)p[3];
}

static void ub_init(struct upstart_body_buf *b) {
    b->len = 0;
    b->overflow = false;
}

static void ub_align(struct upstart_body_buf *b, size_t align) {
    while ((b->len % align) != 0) {
        if (b->len >= sizeof(b->data)) {
            b->overflow = true;
            return;
        }
        b->data[b->len++] = 0;
    }
}

static void ub_u32(struct upstart_body_buf *b, uint32_t v) {
    ub_align(b, 4);
    if (b->overflow || sizeof(b->data) - b->len < 4U) {
        b->overflow = true;
        return;
    }
    b->data[b->len++] = (unsigned char)(v & 0xFFU);
    b->data[b->len++] = (unsigned char)((v >> 8) & 0xFFU);
    b->data[b->len++] = (unsigned char)((v >> 16) & 0xFFU);
    b->data[b->len++] = (unsigned char)((v >> 24) & 0xFFU);
}

static void ub_str(struct upstart_body_buf *b, const char *s) {
    size_t n = strlen(s);
    ub_u32(b, (uint32_t)n);
    if (b->overflow || sizeof(b->data) - b->len < n + 1U) {
        b->overflow = true;
        return;
    }
    memcpy(b->data + b->len, s, n + 1U);
    b->len += n + 1U;
}

static void ub_str_array_opt(struct upstart_body_buf *b, const char *opt_elem) {
    if (!opt_elem || !*opt_elem) {
        ub_u32(b, 0U);
        return;
    }
    size_t n = strlen(opt_elem);
    if (n > UPSTART_BODY_BUF_CAP) {
        b->overflow = true;
        return;
    }
    uint32_t arr_bytes = (uint32_t)(4U + n + 1U);
    ub_u32(b, arr_bytes);
    ub_str(b, opt_elem);
}

static bool extract_object_path(const struct kindle_dbus_reply *reply,
                                char *path_out,
                                size_t cap) {
    if (!reply || reply->is_error || !path_out || cap == 0) return false;
    if (strcmp(reply->body_sig, "o") != 0 || !reply->body || reply->body_len < 5U) {
        return false;
    }
    uint32_t slen = upstart_decode_u32(reply->body, reply->little_endian);
    if (slen == 0 || slen >= reply->body_len - 4U) return false;
    if (reply->body[4U + slen] != '\0') return false;
    if (memchr(reply->body + 4U, '\0', slen) != NULL) return false;
    if (reply->body[4U] != '/') return false;
    if ((size_t)slen + 1U > cap) return false;
    memcpy(path_out, reply->body + 4U, (size_t)slen + 1U);
    return true;
}

static bool extract_variant_string(const struct kindle_dbus_reply *reply,
                                   char *out,
                                   size_t cap) {
    if (!reply || reply->is_error || !out || cap == 0) return false;
    if (strcmp(reply->body_sig, "v") != 0 || !reply->body || reply->body_len < 8U) {
        return false;
    }
    uint8_t sig_len = reply->body[0];
    if (sig_len != 1U || reply->body[1] != 's' || reply->body[2] != '\0') {
        return false;
    }
    /* Variant signature takes 3 bytes (`\x01s\0`), then `"s"` aligns to 4 bytes -> offset 4. */
    size_t pos = 4U;
    if (pos + 5U > reply->body_len) return false;
    uint32_t slen = upstart_decode_u32(reply->body + pos, reply->little_endian);
    pos += 4U;
    if (slen >= reply->body_len - pos) return false;
    if (reply->body[pos + slen] != '\0') return false;
    if (memchr(reply->body + pos, '\0', slen) != NULL) return false;
    if ((size_t)slen + 1U > cap) return false;
    memcpy(out, reply->body + pos, (size_t)slen + 1U);
    return true;
}

static bool call_get_instance_raw(struct kindle_dbus_client *client,
                                  const char *job_path,
                                  const char *inst_name,
                                  uint64_t deadline_ms,
                                  struct kindle_dbus_reply *reply_out) {
    if (!client || !job_path || job_path[0] != '/' || !reply_out) return false;
    struct upstart_body_buf b;
    ub_init(&b);
    ub_str(&b, inst_name ? inst_name : "");
    if (b.overflow) return false;
    return kindle_dbus_call_raw(client,
                                KINDLE_UPSTART_SERVICE,
                                job_path,
                                KINDLE_UPSTART_JOB_IFACE,
                                "GetInstanceByName",
                                "s",
                                b.data,
                                b.len,
                                deadline_ms,
                                reply_out);
}

static bool resolve_job_path_cached(struct kindle_dbus_client *client,
                                    struct upstart_cache_view *cache,
                                    const char *job_name,
                                    char *path_out,
                                    size_t cap,
                                    uint64_t deadline_ms,
                                    bool *from_cache_out) {
    if (from_cache_out) {
        *from_cache_out = false;
    }
    if (!client || !job_name || !*job_name || !path_out || cap == 0) return false;
    path_out[0] = '\0';

    struct kindle_upstart_cache_entry *cached = cache_find(cache, job_name);
    if (cached && cached->job_path[0] == '/') {
        size_t plen = strlen(cached->job_path);
        if (plen + 1U <= cap) {
            memcpy(path_out, cached->job_path, plen + 1U);
            if (cache && cache->hits) {
                *cache->hits += 1U;
            }
            if (from_cache_out) {
                *from_cache_out = true;
            }
            return true;
        }
    }

    if (cache && cache->misses) {
        *cache->misses += 1U;
    }
    struct upstart_body_buf b;
    ub_init(&b);
    ub_str(&b, job_name);
    if (b.overflow) return false;

    struct kindle_dbus_reply reply;
    if (!kindle_dbus_call_raw(client,
                              KINDLE_UPSTART_SERVICE,
                              KINDLE_UPSTART_PATH,
                              KINDLE_UPSTART_IFACE,
                              "GetJobByName",
                              "s",
                              b.data,
                              b.len,
                              deadline_ms,
                              &reply)) {
        return false;
    }
    bool ok = extract_object_path(&reply, path_out, cap);
    kindle_dbus_reply_free(&reply);
    if (ok) {
        (void)cache_upsert_job(cache, job_name, path_out);
    }
    return ok;
}

static bool resolve_default_inst_cached(struct kindle_dbus_client *client,
                                        struct upstart_cache_view *cache,
                                        const char *job_name,
                                        const char *job_path,
                                        char *path_out,
                                        size_t cap,
                                        uint64_t deadline_ms,
                                        bool *from_cache_out,
                                        bool *unknown_instance_out) {
    if (from_cache_out) {
        *from_cache_out = false;
    }
    if (unknown_instance_out) {
        *unknown_instance_out = false;
    }
    if (!client || !job_path || job_path[0] != '/' || !path_out || cap == 0) return false;
    path_out[0] = '\0';

    struct kindle_upstart_cache_entry *cached = cache_find(cache, job_name);
    if (cached && cached->has_inst_path && cached->inst_path[0] == '/') {
        size_t plen = strlen(cached->inst_path);
        if (plen + 1U <= cap) {
            memcpy(path_out, cached->inst_path, plen + 1U);
            if (cache && cache->hits) {
                *cache->hits += 1U;
            }
            if (from_cache_out) {
                *from_cache_out = true;
            }
            return true;
        }
    }

    if (cache && cache->misses) {
        *cache->misses += 1U;
    }
    struct kindle_dbus_reply inst_reply;
    if (!call_get_instance_raw(client, job_path, NULL, deadline_ms, &inst_reply)) {
        return false;
    }
    if (inst_reply.is_error) {
        bool is_unknown = (strstr(inst_reply.error_name, "UnknownInstance") != NULL);
        kindle_dbus_reply_free(&inst_reply);
        cache_clear_inst(cache, job_name);
        if (unknown_instance_out) {
            *unknown_instance_out = is_unknown;
        }
        return false;
    }
    bool ok = extract_object_path(&inst_reply, path_out, cap);
    kindle_dbus_reply_free(&inst_reply);
    if (ok) {
        cache_set_inst(cache, job_name, path_out);
    }
    return ok;
}

static bool call_instance_state(struct kindle_dbus_client *client,
                                const char *inst_path,
                                char *state_out,
                                size_t cap,
                                uint64_t deadline_ms,
                                bool *dbus_error_out) {
    if (dbus_error_out) {
        *dbus_error_out = false;
    }
    struct upstart_body_buf b;
    ub_init(&b);
    ub_str(&b, KINDLE_UPSTART_INSTANCE_IFACE);
    ub_str(&b, "state");
    if (b.overflow) return false;

    struct kindle_dbus_reply prop_reply;
    if (!kindle_dbus_call_raw(client,
                              KINDLE_UPSTART_SERVICE,
                              inst_path,
                              KINDLE_DBUS_PROPERTIES_IFACE,
                              "Get",
                              "ss",
                              b.data,
                              b.len,
                              deadline_ms,
                              &prop_reply)) {
        return false;
    }
    if (prop_reply.is_error) {
        if (dbus_error_out) {
            *dbus_error_out = true;
        }
        kindle_dbus_reply_free(&prop_reply);
        return false;
    }
    bool ok = extract_variant_string(&prop_reply, state_out, cap);
    kindle_dbus_reply_free(&prop_reply);
    return ok;
}

static bool job_status_impl(struct kindle_dbus_client *client,
                            struct upstart_cache_view *cache,
                            const char *job_name,
                            char *state_out,
                            size_t cap,
                            uint64_t deadline_ms) {
    if (!client || !job_name || !*job_name || !state_out || cap == 0) return false;
    state_out[0] = '\0';

    char job_path[UPSTART_PATH_BUF_CAP];
    bool job_from_cache = false;
    if (!resolve_job_path_cached(client, cache, job_name, job_path, sizeof(job_path),
                                 deadline_ms, &job_from_cache)) {
        return false;
    }

    char inst_path[UPSTART_PATH_BUF_CAP];
    bool inst_from_cache = false;
    bool unknown_inst = false;
    if (!resolve_default_inst_cached(client, cache, job_name, job_path, inst_path,
                                     sizeof(inst_path), deadline_ms,
                                     &inst_from_cache, &unknown_inst)) {
        if (unknown_inst) {
            static const char k_waiting[] = "waiting";
            if (sizeof(k_waiting) > cap) return false;
            memcpy(state_out, k_waiting, sizeof(k_waiting));
            return true;
        }
        if (job_from_cache) {
            cache_invalidate(cache, job_name);
            if (!resolve_job_path_cached(client, cache, job_name, job_path, sizeof(job_path),
                                         deadline_ms, &job_from_cache)) {
                return false;
            }
            if (!resolve_default_inst_cached(client, cache, job_name, job_path, inst_path,
                                             sizeof(inst_path), deadline_ms,
                                             &inst_from_cache, &unknown_inst)) {
                if (unknown_inst) {
                    static const char k_waiting[] = "waiting";
                    if (sizeof(k_waiting) > cap) return false;
                    memcpy(state_out, k_waiting, sizeof(k_waiting));
                    return true;
                }
                return false;
            }
        } else {
            return false;
        }
    }

    bool prop_err = false;
    if (call_instance_state(client, inst_path, state_out, cap, deadline_ms, &prop_err)) {
        return true;
    }

    /* If we used a cached instance path and Upstart returned a D-Bus error
     * (e.g., the job stopped externally and removed its instance object),
     * drop the cached instance path and re-query once via `GetInstanceByName`. */
    if (inst_from_cache && prop_err) {
        cache_clear_inst(cache, job_name);
        unknown_inst = false;
        if (!resolve_default_inst_cached(client, cache, job_name, job_path, inst_path,
                                         sizeof(inst_path), deadline_ms,
                                         &inst_from_cache, &unknown_inst)) {
            if (unknown_inst) {
                static const char k_waiting[] = "waiting";
                if (sizeof(k_waiting) > cap) return false;
                memcpy(state_out, k_waiting, sizeof(k_waiting));
                return true;
            }
            return false;
        }
        return call_instance_state(client, inst_path, state_out, cap, deadline_ms, NULL);
    }
    return false;
}

static bool stop_job_impl(struct kindle_dbus_client *client,
                          struct upstart_cache_view *cache,
                          const char *job_name,
                          bool wait,
                          uint64_t deadline_ms) {
    if (!client || !job_name || !*job_name) return false;

    char job_path[UPSTART_PATH_BUF_CAP];
    bool job_from_cache = false;
    if (!resolve_job_path_cached(client, cache, job_name, job_path, sizeof(job_path),
                                 deadline_ms, &job_from_cache)) {
        return false;
    }
    char inst_path[UPSTART_PATH_BUF_CAP];
    bool inst_from_cache = false;
    if (!resolve_default_inst_cached(client, cache, job_name, job_path, inst_path,
                                     sizeof(inst_path), deadline_ms,
                                     &inst_from_cache, NULL)) {
        if (!job_from_cache) {
            return false;
        }
        cache_invalidate(cache, job_name);
        if (!resolve_job_path_cached(client, cache, job_name, job_path, sizeof(job_path),
                                     deadline_ms, &job_from_cache) ||
            !resolve_default_inst_cached(client, cache, job_name, job_path, inst_path,
                                         sizeof(inst_path), deadline_ms,
                                         &inst_from_cache, NULL)) {
            return false;
        }
    }

    struct upstart_body_buf b;
    ub_init(&b);
    ub_u32(&b, wait ? 1U : 0U);
    if (b.overflow) return false;

    struct kindle_dbus_reply reply;
    if (!kindle_dbus_call_raw(client,
                              KINDLE_UPSTART_SERVICE,
                              inst_path,
                              KINDLE_UPSTART_INSTANCE_IFACE,
                              "Stop",
                              "b",
                              b.data,
                              b.len,
                              deadline_ms,
                              &reply)) {
        return false;
    }
    bool is_err = reply.is_error;
    kindle_dbus_reply_free(&reply);

    /* Upstart removes the instance object after Stop; drop cached inst_path. */
    cache_clear_inst(cache, job_name);

    if (is_err && inst_from_cache) {
        /* Stale cached instance path: refresh once and retry Stop. */
        if (!resolve_default_inst_cached(client, cache, job_name, job_path, inst_path,
                                         sizeof(inst_path), deadline_ms,
                                         &inst_from_cache, NULL)) {
            return false;
        }
        if (!kindle_dbus_call_raw(client,
                                  KINDLE_UPSTART_SERVICE,
                                  inst_path,
                                  KINDLE_UPSTART_INSTANCE_IFACE,
                                  "Stop",
                                  "b",
                                  b.data,
                                  b.len,
                                  deadline_ms,
                                  &reply)) {
            return false;
        }
        is_err = reply.is_error;
        kindle_dbus_reply_free(&reply);
        cache_clear_inst(cache, job_name);
    }
    return !is_err;
}

static bool start_job_impl(struct kindle_dbus_client *client,
                           struct upstart_cache_view *cache,
                           const char *job_name,
                           bool wait,
                           uint64_t deadline_ms) {
    if (!client || !job_name || !*job_name) return false;

    char job_path[UPSTART_PATH_BUF_CAP];
    bool job_from_cache = false;
    if (!resolve_job_path_cached(client, cache, job_name, job_path, sizeof(job_path),
                                 deadline_ms, &job_from_cache)) {
        return false;
    }

    struct upstart_body_buf b;
    ub_init(&b);
    ub_str_array_opt(&b, NULL);
    ub_u32(&b, wait ? 1U : 0U);
    if (b.overflow) return false;

    struct kindle_dbus_reply reply;
    if (!kindle_dbus_call_raw(client,
                              KINDLE_UPSTART_SERVICE,
                              job_path,
                              KINDLE_UPSTART_JOB_IFACE,
                              "Start",
                              "asb",
                              b.data,
                              b.len,
                              deadline_ms,
                              &reply)) {
        return false;
    }
    if (reply.is_error && job_from_cache &&
        strstr(reply.error_name, "UnknownObject") != NULL) {
        kindle_dbus_reply_free(&reply);
        cache_invalidate(cache, job_name);
        if (!resolve_job_path_cached(client, cache, job_name, job_path, sizeof(job_path),
                                     deadline_ms, &job_from_cache)) {
            return false;
        }
        if (!kindle_dbus_call_raw(client,
                                  KINDLE_UPSTART_SERVICE,
                                  job_path,
                                  KINDLE_UPSTART_JOB_IFACE,
                                  "Start",
                                  "asb",
                                  b.data,
                                  b.len,
                                  deadline_ms,
                                  &reply)) {
            return false;
        }
    }

    bool ok = !reply.is_error;
    if (ok) {
        char inst_path[UPSTART_PATH_BUF_CAP];
        if (extract_object_path(&reply, inst_path, sizeof(inst_path))) {
            cache_set_inst(cache, job_name, inst_path);
        } else {
            cache_clear_inst(cache, job_name);
        }
    }
    kindle_dbus_reply_free(&reply);
    return ok;
}

/* ---- Cached `struct kindle_upstart_client` API ---- */

void kindle_upstart_client_init(struct kindle_upstart_client *client) {
    if (!client) {
        return;
    }
    memset(client, 0, sizeof(*client));
    client->dbus.fd = -1;
}

bool kindle_upstart_client_connect(struct kindle_upstart_client *client,
                                   const char *socket_path,
                                   uint64_t deadline_ms) {
    if (!client) {
        return false;
    }
    kindle_upstart_client_init(client);
    if (!socket_path || !*socket_path) {
        socket_path = KINDLE_UPSTART_DEFAULT_SOCKET;
    }
    return kindle_dbus_connect_p2p(&client->dbus, socket_path, deadline_ms);
}

void kindle_upstart_client_close(struct kindle_upstart_client *client) {
    if (!client) {
        return;
    }
    kindle_dbus_close(&client->dbus);
    memset(client->cache, 0, sizeof(client->cache));
    client->cache_next_evict = 0;
}

void kindle_upstart_client_invalidate(struct kindle_upstart_client *client,
                                      const char *job_name) {
    if (!client) {
        return;
    }
    struct upstart_cache_view view = client_cache_view(client);
    cache_invalidate(&view, job_name);
}

bool kindle_upstart_client_get_job_path(struct kindle_upstart_client *client,
                                        const char *job_name,
                                        char *path_out,
                                        size_t cap,
                                        uint64_t deadline_ms) {
    if (!client) {
        return false;
    }
    struct upstart_cache_view view = client_cache_view(client);
    return resolve_job_path_cached(&client->dbus, &view, job_name, path_out, cap,
                                   deadline_ms, NULL);
}

bool kindle_upstart_client_get_instance_path(struct kindle_upstart_client *client,
                                             const char *job_name,
                                             const char *job_path,
                                             const char *inst_name,
                                             char *path_out,
                                             size_t cap,
                                             uint64_t deadline_ms) {
    if (!client || !path_out || cap == 0) {
        return false;
    }
    if ((!inst_name || !*inst_name) && job_name && *job_name) {
        struct upstart_cache_view view = client_cache_view(client);
        return resolve_default_inst_cached(&client->dbus, &view, job_name, job_path,
                                           path_out, cap, deadline_ms, NULL, NULL);
    }
    return kindle_upstart_get_instance_path(&client->dbus, job_path, inst_name,
                                            path_out, cap, deadline_ms);
}

bool kindle_upstart_client_job_status(struct kindle_upstart_client *client,
                                      const char *job_name,
                                      char *state_out,
                                      size_t cap,
                                      uint64_t deadline_ms) {
    if (!client) {
        return false;
    }
    struct upstart_cache_view view = client_cache_view(client);
    return job_status_impl(&client->dbus, &view, job_name, state_out, cap, deadline_ms);
}

bool kindle_upstart_client_stop_job(struct kindle_upstart_client *client,
                                    const char *job_name,
                                    bool wait,
                                    uint64_t deadline_ms) {
    if (!client) {
        return false;
    }
    struct upstart_cache_view view = client_cache_view(client);
    return stop_job_impl(&client->dbus, &view, job_name, wait, deadline_ms);
}

bool kindle_upstart_client_start_job(struct kindle_upstart_client *client,
                                     const char *job_name,
                                     bool wait,
                                     uint64_t deadline_ms) {
    if (!client) {
        return false;
    }
    struct upstart_cache_view view = client_cache_view(client);
    return start_job_impl(&client->dbus, &view, job_name, wait, deadline_ms);
}

/* ---- Legacy `struct kindle_dbus_client *` API (with transparent path cache) ---- */

bool kindle_upstart_connect(struct kindle_dbus_client *client,
                            const char *socket_path,
                            uint64_t deadline_ms) {
    legacy_cache_invalidate_client(client);
    if (!socket_path || !*socket_path) {
        socket_path = KINDLE_UPSTART_DEFAULT_SOCKET;
    }
    bool ok = kindle_dbus_connect_p2p(client, socket_path, deadline_ms);
    if (ok) {
        legacy_cache_invalidate_client(client);
    }
    return ok;
}

bool kindle_upstart_get_job_path(struct kindle_dbus_client *client,
                                 const char *job_name,
                                 char *path_out,
                                 size_t cap,
                                 uint64_t deadline_ms) {
    struct upstart_cache_view view = legacy_cache_for_client(client);
    bool ok = resolve_job_path_cached(client, &view, job_name, path_out, cap, deadline_ms, NULL);
    legacy_cache_sync_serial(client);
    return ok;
}

bool kindle_upstart_get_instance_path(struct kindle_dbus_client *client,
                                      const char *job_path,
                                      const char *inst_name,
                                      char *path_out,
                                      size_t cap,
                                      uint64_t deadline_ms) {
    if (!path_out || cap == 0) return false;
    path_out[0] = '\0';

    struct kindle_dbus_reply reply;
    if (!call_get_instance_raw(client, job_path, inst_name, deadline_ms, &reply)) {
        legacy_cache_sync_serial(client);
        return false;
    }
    bool ok = extract_object_path(&reply, path_out, cap);
    kindle_dbus_reply_free(&reply);
    legacy_cache_sync_serial(client);
    return ok;
}

bool kindle_upstart_job_status(struct kindle_dbus_client *client,
                               const char *job_name,
                               char *state_out,
                               size_t cap,
                               uint64_t deadline_ms) {
    struct upstart_cache_view view = legacy_cache_for_client(client);
    bool ok = job_status_impl(client, &view, job_name, state_out, cap, deadline_ms);
    legacy_cache_sync_serial(client);
    return ok;
}

bool kindle_upstart_stop_job(struct kindle_dbus_client *client,
                             const char *job_name,
                             bool wait,
                             uint64_t deadline_ms) {
    struct upstart_cache_view view = legacy_cache_for_client(client);
    bool ok = stop_job_impl(client, &view, job_name, wait, deadline_ms);
    legacy_cache_sync_serial(client);
    return ok;
}

bool kindle_upstart_start_job(struct kindle_dbus_client *client,
                              const char *job_name,
                              bool wait,
                              uint64_t deadline_ms) {
    struct upstart_cache_view view = legacy_cache_for_client(client);
    bool ok = start_job_impl(client, &view, job_name, wait, deadline_ms);
    legacy_cache_sync_serial(client);
    return ok;
}
