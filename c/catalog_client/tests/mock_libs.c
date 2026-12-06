/* Minimal mock cJSON + lab126utils shared library for host testing of
 * c/catalog_client/kindle_catalog_client.c. */
#define _GNU_SOURCE
#include <ctype.h>
#include <math.h>
#include <stdbool.h>
#include <stdlib.h>
#include <string.h>

typedef enum {
    J_NULL,
    J_BOOL,
    J_NUMBER,
    J_STRING,
    J_ARRAY,
    J_OBJECT
} jkind;

typedef struct jval {
    jkind kind;
    bool b;
    double num;
    char *str;
    char **keys;
    struct jval **items;
    int len;
    int cap;
} jval;

static jval *jnew(jkind k) {
    jval *v = calloc(1, sizeof(*v));
    if (v) v->kind = k;
    return v;
}

static void jpush(jval *c, char *k, jval *v) {
    if (c->len == c->cap) {
        int ncap = c->cap ? c->cap * 2 : 8;
        c->items = realloc(c->items, (size_t)ncap * sizeof(*c->items));
        if (c->kind == J_OBJECT) c->keys = realloc(c->keys, (size_t)ncap * sizeof(*c->keys));
        c->cap = ncap;
    }
    if (c->kind == J_OBJECT) c->keys[c->len] = k;
    c->items[c->len++] = v;
}

void cJSON_Delete(jval *v) {
    if (!v) return;
    free(v->str);
    for (int i = 0; i < v->len; i++) {
        if (v->keys) free(v->keys[i]);
        cJSON_Delete(v->items[i]);
    }
    free(v->keys);
    free(v->items);
    free(v);
}

static void skip_ws(const char **p) {
    while (**p && isspace((unsigned char)**p)) (*p)++;
}

static char *parse_str(const char **p) {
    if (**p != '"') return NULL;
    (*p)++;
    const char *start = *p;
    size_t len = 0;
    while (**p && **p != '"') {
        if (**p == '\\' && (*p)[1]) { (*p) += 2; len++; continue; }
        (*p)++;
        len++;
    }
    if (**p != '"') return NULL;
    char *out = malloc(len + 1);
    if (!out) return NULL;
    size_t o = 0;
    for (const char *s = start; s < *p; ) {
        if (*s == '\\' && s + 1 < *p) { out[o++] = s[1]; s += 2; }
        else out[o++] = *s++;
    }
    out[o] = 0;
    (*p)++;
    return out;
}

static jval *parse_val(const char **p);

static jval *parse_arr(const char **p) {
    (*p)++;
    jval *a = jnew(J_ARRAY);
    skip_ws(p);
    if (**p == ']') { (*p)++; return a; }
    for (;;) {
        skip_ws(p);
        jval *item = parse_val(p);
        if (!item) { cJSON_Delete(a); return NULL; }
        jpush(a, NULL, item);
        skip_ws(p);
        if (**p == ',') { (*p)++; continue; }
        if (**p == ']') { (*p)++; return a; }
        cJSON_Delete(a);
        return NULL;
    }
}

static jval *parse_obj(const char **p) {
    (*p)++;
    jval *o = jnew(J_OBJECT);
    skip_ws(p);
    if (**p == '}') { (*p)++; return o; }
    for (;;) {
        skip_ws(p);
        char *k = parse_str(p);
        if (!k) { cJSON_Delete(o); return NULL; }
        skip_ws(p);
        if (**p != ':') { free(k); cJSON_Delete(o); return NULL; }
        (*p)++;
        skip_ws(p);
        jval *v = parse_val(p);
        if (!v) { free(k); cJSON_Delete(o); return NULL; }
        jpush(o, k, v);
        skip_ws(p);
        if (**p == ',') { (*p)++; continue; }
        if (**p == '}') { (*p)++; return o; }
        cJSON_Delete(o);
        return NULL;
    }
}

static jval *parse_val(const char **p) {
    skip_ws(p);
    if (**p == '{') return parse_obj(p);
    if (**p == '[') return parse_arr(p);
    if (**p == '"') {
        char *s = parse_str(p);
        if (!s) return NULL;
        jval *v = jnew(J_STRING);
        v->str = s;
        return v;
    }
    if (strncmp(*p, "true", 4) == 0) { (*p) += 4; jval *v = jnew(J_BOOL); v->b = true; return v; }
    if (strncmp(*p, "false", 5) == 0) { (*p) += 5; jval *v = jnew(J_BOOL); v->b = false; return v; }
    if (strncmp(*p, "null", 4) == 0) { (*p) += 4; return jnew(J_NULL); }
    char *end = NULL;
    double d = strtod(*p, &end);
    if (end == *p) return NULL;
    *p = end;
    jval *v = jnew(J_NUMBER);
    v->num = d;
    return v;
}

jval *cJSON_ParseWithOpts(const char *s, const char **end, int require_null) {
    if (!s) return NULL;
    const char *p = s;
    jval *v = parse_val(&p);
    skip_ws(&p);
    if (end) *end = p;
    if (!v || (require_null && *p != 0)) { cJSON_Delete(v); return NULL; }
    return v;
}

jval *cJSON_GetObjectItemCaseSensitive(const jval *o, const char *name) {
    if (!o || o->kind != J_OBJECT || !name) return NULL;
    for (int i = 0; i < o->len; i++) {
        if (strcmp(o->keys[i], name) == 0) return o->items[i];
    }
    return NULL;
}

int cJSON_GetArraySize(const jval *a) { return a && a->kind == J_ARRAY ? a->len : 0; }
jval *cJSON_GetArrayItem(const jval *a, int i) {
    return a && a->kind == J_ARRAY && i >= 0 && i < a->len ? a->items[i] : NULL;
}
char *cJSON_GetStringValue(const jval *v) { return v && v->kind == J_STRING ? v->str : NULL; }
double cJSON_GetNumberValue(const jval *v) { return v && v->kind == J_NUMBER ? v->num : NAN; }
int cJSON_IsObject(const jval *v) { return v && v->kind == J_OBJECT; }
int cJSON_IsArray(const jval *v) { return v && v->kind == J_ARRAY; }
int cJSON_IsTrue(const jval *v) { return v && v->kind == J_BOOL && v->b; }

char *get_lab126_session_token(void) {
    char *override = getenv("MOCK_SESSION_TOKEN");
    return override ? override : "mock-session-token-123";
}
