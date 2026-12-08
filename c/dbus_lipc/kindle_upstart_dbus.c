#define _GNU_SOURCE
#include "kindle_upstart_dbus.h"

#include <string.h>

#define UPSTART_BODY_BUF_CAP 1024U
#define UPSTART_PATH_BUF_CAP 256U

struct upstart_body_buf {
    unsigned char data[UPSTART_BODY_BUF_CAP];
    size_t len;
    bool overflow;
};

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

bool kindle_upstart_connect(struct kindle_dbus_client *client,
                            const char *socket_path,
                            uint64_t deadline_ms) {
    if (!socket_path || !*socket_path) {
        socket_path = KINDLE_UPSTART_DEFAULT_SOCKET;
    }
    return kindle_dbus_connect_p2p(client, socket_path, deadline_ms);
}

bool kindle_upstart_get_job_path(struct kindle_dbus_client *client,
                                 const char *job_name,
                                 char *path_out,
                                 size_t cap,
                                 uint64_t deadline_ms) {
    if (!client || !job_name || !*job_name || !path_out || cap == 0) return false;
    path_out[0] = '\0';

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
        return false;
    }
    bool ok = extract_object_path(&reply, path_out, cap);
    kindle_dbus_reply_free(&reply);
    return ok;
}

bool kindle_upstart_job_status(struct kindle_dbus_client *client,
                               const char *job_name,
                               char *state_out,
                               size_t cap,
                               uint64_t deadline_ms) {
    if (!client || !job_name || !*job_name || !state_out || cap == 0) return false;
    state_out[0] = '\0';

    char job_path[UPSTART_PATH_BUF_CAP];
    if (!kindle_upstart_get_job_path(client, job_name, job_path, sizeof(job_path), deadline_ms)) {
        return false;
    }

    struct kindle_dbus_reply inst_reply;
    if (!call_get_instance_raw(client, job_path, NULL, deadline_ms, &inst_reply)) {
        return false;
    }
    char inst_path[UPSTART_PATH_BUF_CAP];
    if (inst_reply.is_error) {
        /* Upstart removes the instance object once a job finishes stopping;
         * a known job with UnknownInstance is in the "waiting" state. */
        bool is_unknown_inst = (strstr(inst_reply.error_name, "UnknownInstance") != NULL);
        kindle_dbus_reply_free(&inst_reply);
        if (is_unknown_inst) {
            static const char k_waiting[] = "waiting";
            if (sizeof(k_waiting) > cap) return false;
            memcpy(state_out, k_waiting, sizeof(k_waiting));
            return true;
        }
        return false;
    }
    bool inst_ok = extract_object_path(&inst_reply, inst_path, sizeof(inst_path));
    kindle_dbus_reply_free(&inst_reply);
    if (!inst_ok) return false;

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
    bool ok = extract_variant_string(&prop_reply, state_out, cap);
    kindle_dbus_reply_free(&prop_reply);
    return ok;
}

bool kindle_upstart_stop_job(struct kindle_dbus_client *client,
                             const char *job_name,
                             bool wait,
                             uint64_t deadline_ms) {
    if (!client || !job_name || !*job_name) return false;

    char job_path[UPSTART_PATH_BUF_CAP];
    if (!kindle_upstart_get_job_path(client, job_name, job_path, sizeof(job_path), deadline_ms)) {
        return false;
    }
    char inst_path[UPSTART_PATH_BUF_CAP];
    if (!kindle_upstart_get_instance_path(client, job_path, NULL, inst_path,
                                          sizeof(inst_path), deadline_ms)) {
        return false;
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
    bool ok = !reply.is_error;
    kindle_dbus_reply_free(&reply);
    return ok;
}

bool kindle_upstart_start_job(struct kindle_dbus_client *client,
                              const char *job_name,
                              bool wait,
                              uint64_t deadline_ms) {
    if (!client || !job_name || !*job_name) return false;

    char job_path[UPSTART_PATH_BUF_CAP];
    if (!kindle_upstart_get_job_path(client, job_name, job_path, sizeof(job_path), deadline_ms)) {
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
    bool ok = !reply.is_error;
    kindle_dbus_reply_free(&reply);
    return ok;
}
