/* Ultra-lightweight C11 runtime for LLVM `-fsanitize-coverage=trace-pc-guard`
 * chronological first-execution PC tracing on Kindle devices.
 *
 * Design:
 *   - Lock-free, zero-malloc, one-shot basic-block/function recording.
 *   - Each guard starts at 1; on first execution it is atomically swapped to 0
 *     so subsequent executions take a single predicted branch and never re-record.
 *   - Captures `(uintptr_t)__builtin_return_address(0)` into a static array of
 *     `KINDLE_TRACE_MAX_PCS` entries (default 131072) via `__atomic_fetch_add`.
 *   - Subtracts the executable's runtime PIE slide (`dl_iterate_phdr` on Linux;
 *     0 fallback on non-PIE / non-Linux) so emitted addresses are normalized ELF
 *     VMAs matching LLD `--Map`.
 *   - Call `kindle_trace_order_flush(path)` right after Frame #1 submission, or
 *     rely on the automatic `atexit()` fallback reading `KINDLE_TRACE_PC_OUT`.
 *
 * Output format:
 *   # trace_order base_slide=0x<hex> count=<N>
 *   0x<vma_hex>
 *   ...
 */
#if defined(__linux__)
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#else
#ifndef _POSIX_C_SOURCE
#define _POSIX_C_SOURCE 200809L
#endif
#endif

#include <errno.h>
#include <fcntl.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <unistd.h>

#if defined(__linux__)
#include <link.h>
#endif

#if defined(__clang__) && defined(__has_attribute)
#if __has_attribute(no_sanitize)
#define KINDLE_NO_SANCOV __attribute__((no_sanitize("coverage")))
#endif
#endif
#ifndef KINDLE_NO_SANCOV
#define KINDLE_NO_SANCOV
#endif

#ifndef KINDLE_TRACE_MAX_PCS
#define KINDLE_TRACE_MAX_PCS 131072u
#endif

void __sanitizer_cov_trace_pc_guard_init(uint32_t *start, uint32_t *stop);
void __sanitizer_cov_trace_pc_guard(uint32_t *guard);
void kindle_trace_order_flush(const char *path);

static uintptr_t g_pcs[KINDLE_TRACE_MAX_PCS];
static size_t g_count = 0;
static uint32_t g_stopped = 0;
static uint32_t g_flushed = 0;
static uint32_t g_atexit_registered = 0;

#if defined(__linux__)
struct kindle_slide_ctx {
    uintptr_t slide;
    int found;
};

static int KINDLE_NO_SANCOV kindle_phdr_cb(
    struct dl_phdr_info *info,
    size_t size,
    void *data
) {
    (void)size;
    struct kindle_slide_ctx *ctx = (struct kindle_slide_ctx *)data;
    if (info->dlpi_name == NULL || info->dlpi_name[0] == '\0') {
        ctx->slide = (uintptr_t)info->dlpi_addr;
        ctx->found = 1;
        return 1;
    }
    return 0;
}

static uintptr_t KINDLE_NO_SANCOV detect_base_slide(void) {
    struct kindle_slide_ctx ctx;
    ctx.slide = 0;
    ctx.found = 0;
    (void)dl_iterate_phdr(kindle_phdr_cb, &ctx);
    return ctx.found ? ctx.slide : (uintptr_t)0;
}
#else
static uintptr_t KINDLE_NO_SANCOV detect_base_slide(void) {
    return (uintptr_t)0;
}
#endif

struct kindle_buf_writer {
    int fd;
    size_t len;
    char buf[4096];
};

static void KINDLE_NO_SANCOV writer_flush(struct kindle_buf_writer *w) {
    size_t off = 0;
    while (off < w->len) {
        ssize_t n = write(w->fd, w->buf + off, w->len - off);
        if (n < 0) {
            if (errno == EINTR) {
                continue;
            }
            break;
        }
        if (n == 0) {
            break;
        }
        off += (size_t)n;
    }
    w->len = 0;
}

static void KINDLE_NO_SANCOV writer_put_bytes(
    struct kindle_buf_writer *w,
    const char *src,
    size_t n
) {
    for (size_t i = 0; i < n; ++i) {
        if (w->len == sizeof(w->buf)) {
            writer_flush(w);
        }
        w->buf[w->len++] = src[i];
    }
}

static void KINDLE_NO_SANCOV writer_put_str(struct kindle_buf_writer *w, const char *s) {
    size_t n = 0;
    while (s[n] != '\0') {
        ++n;
    }
    writer_put_bytes(w, s, n);
}

static void KINDLE_NO_SANCOV writer_put_hex(struct kindle_buf_writer *w, uint64_t v) {
    static const char hex[] = "0123456789abcdef";
    char tmp[18];
    size_t pos = sizeof(tmp);
    if (v == 0) {
        tmp[--pos] = '0';
    } else {
        while (v != 0) {
            tmp[--pos] = hex[v & 0xfu];
            v >>= 4;
        }
    }
    tmp[--pos] = 'x';
    tmp[--pos] = '0';
    writer_put_bytes(w, tmp + pos, sizeof(tmp) - pos);
}

static void KINDLE_NO_SANCOV writer_put_dec(struct kindle_buf_writer *w, uint64_t v) {
    char tmp[24];
    size_t pos = sizeof(tmp);
    if (v == 0) {
        tmp[--pos] = '0';
    } else {
        while (v != 0) {
            tmp[--pos] = (char)('0' + (v % 10u));
            v /= 10u;
        }
    }
    writer_put_bytes(w, tmp + pos, sizeof(tmp) - pos);
}

void KINDLE_NO_SANCOV kindle_trace_order_flush(const char *path) {
    const char *out_path = path;
    if (out_path == NULL || out_path[0] == '\0') {
        out_path = getenv("KINDLE_TRACE_PC_OUT");
    }
    if (out_path == NULL || out_path[0] == '\0') {
        return;
    }
    if (__atomic_exchange_n(&g_flushed, 1u, __ATOMIC_ACQ_REL) != 0u) {
        return;
    }
    __atomic_store_n(&g_stopped, 1u, __ATOMIC_RELEASE);

    size_t total = __atomic_load_n(&g_count, __ATOMIC_ACQUIRE);
    size_t recorded = total < (size_t)KINDLE_TRACE_MAX_PCS
        ? total
        : (size_t)KINDLE_TRACE_MAX_PCS;

    size_t valid_count = 0;
    for (size_t i = 0; i < recorded; ++i) {
        if (__atomic_load_n(&g_pcs[i], __ATOMIC_ACQUIRE) != (uintptr_t)0) {
            ++valid_count;
        }
    }

    uintptr_t slide = detect_base_slide();
    int fd = open(out_path, O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0644);
    if (fd < 0) {
        return;
    }

    struct kindle_buf_writer w;
    w.fd = fd;
    w.len = 0;

    writer_put_str(&w, "# trace_order base_slide=");
    writer_put_hex(&w, (uint64_t)slide);
    writer_put_str(&w, " count=");
    writer_put_dec(&w, (uint64_t)valid_count);
    if (total > (size_t)KINDLE_TRACE_MAX_PCS) {
        writer_put_str(&w, " dropped=");
        writer_put_dec(&w, (uint64_t)(total - (size_t)KINDLE_TRACE_MAX_PCS));
    }
    writer_put_bytes(&w, "\n", 1);

    for (size_t i = 0; i < recorded; ++i) {
        uintptr_t raw_pc = __atomic_load_n(&g_pcs[i], __ATOMIC_ACQUIRE);
        if (raw_pc == (uintptr_t)0) {
            continue;
        }
        uintptr_t vma = (raw_pc >= slide) ? (raw_pc - slide) : raw_pc;
        writer_put_hex(&w, (uint64_t)vma);
        writer_put_bytes(&w, "\n", 1);
    }

    writer_flush(&w);
    (void)close(fd);
}

static void KINDLE_NO_SANCOV kindle_trace_order_atexit(void) {
    if (__atomic_load_n(&g_flushed, __ATOMIC_ACQUIRE) != 0u) {
        return;
    }
    const char *out_path = getenv("KINDLE_TRACE_PC_OUT");
    if (out_path != NULL && out_path[0] != '\0') {
        kindle_trace_order_flush(out_path);
    }
}

void KINDLE_NO_SANCOV __sanitizer_cov_trace_pc_guard_init(uint32_t *start, uint32_t *stop) {
    if (start == stop || start == NULL || stop == NULL) {
        return;
    }
    if (__atomic_load_n(start, __ATOMIC_RELAXED) != 0u) {
        return;
    }
    if (__atomic_exchange_n(&g_atexit_registered, 1u, __ATOMIC_ACQ_REL) == 0u) {
        (void)atexit(kindle_trace_order_atexit);
    }
    for (uint32_t *guard = start; guard < stop; ++guard) {
        __atomic_store_n(guard, 1u, __ATOMIC_RELAXED);
    }
}

/* Out-of-line slow path taking the caller PC by value so LLVM hot-cold
 * splitting cannot relocate `__builtin_return_address(0)` into a `.cold`
 * helper where it would read the internal return address instead of the caller.
 */
static void __attribute__((noinline)) KINDLE_NO_SANCOV kindle_record_pc_slow(
    uint32_t *guard,
    uintptr_t pc
) {
    if (__atomic_exchange_n(guard, 0u, __ATOMIC_RELAXED) == 0u) {
        return;
    }
    if (__atomic_load_n(&g_stopped, __ATOMIC_RELAXED) != 0u) {
        return;
    }
    size_t idx = __atomic_fetch_add(&g_count, 1u, __ATOMIC_RELAXED);
    if (idx < (size_t)KINDLE_TRACE_MAX_PCS) {
        __atomic_store_n(&g_pcs[idx], pc, __ATOMIC_RELEASE);
    }
}

void KINDLE_NO_SANCOV __sanitizer_cov_trace_pc_guard(uint32_t *guard) {
    if (__builtin_expect(__atomic_load_n(guard, __ATOMIC_RELAXED) == 0u, 1)) {
        return;
    }
    kindle_record_pc_slow(guard, (uintptr_t)__builtin_return_address(0));
}
