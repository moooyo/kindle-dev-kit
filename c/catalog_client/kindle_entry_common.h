/* Shared constants and helpers for Kindle native bookshelf catalog entry
 * dispatch + LD_PRELOAD hook installers. Consuming apps override the
 * `KINDLE_ENTRY_*` macros before including `kindle_entry_dispatch.c` /
 * `kindle_entry_hooks.c`. */
#ifndef KINDLE_ENTRY_COMMON_H
#define KINDLE_ENTRY_COMMON_H

#include <stdio.h>
#include <stdint.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#ifndef KINDLE_ENTRY_LEGACY_PATH
#define KINDLE_ENTRY_LEGACY_PATH "/var/local/kmc/bin/sh_integration_launcher"
#endif
#ifndef KINDLE_ENTRY_LEGACY_SHA256
#define KINDLE_ENTRY_LEGACY_SHA256 "2b3db59ed7856b3f5026e3837f7ef07fc9bb6bc1c042274b48b3cd3fc2e04abc"
#endif
#ifndef KINDLE_ENTRY_HOOKS_SHA256
#define KINDLE_ENTRY_HOOKS_SHA256 ""
#endif
#ifndef KINDLE_ENTRY_CLIENT_SHA256
#define KINDLE_ENTRY_CLIENT_SHA256 ""
#endif
#ifndef KINDLE_ENTRY_CATALOG_SOURCE
#define KINDLE_ENTRY_CATALOG_SOURCE "/usr/lib/ccat/change.lua"
#endif
#ifndef KINDLE_ENTRY_CATALOG_SHA256
#define KINDLE_ENTRY_CATALOG_SHA256 "971541da47ab5c3cafbde9ab80662d1b0055183c57aed9baf942a3360dbff5b4"
#endif
#ifndef KINDLE_ENTRY_DOCUMENT_PATH
#define KINDLE_ENTRY_DOCUMENT_PATH "/mnt/us/documents/Sample.sh"
#endif
#ifndef KINDLE_ENTRY_VERSION_BANNER
#define KINDLE_ENTRY_VERSION_BANNER "kindle-catalog-entry 1"
#endif
#ifndef KINDLE_ENTRY_HOOKS_SO_NAME
#define KINDLE_ENTRY_HOOKS_SO_NAME "kindle-entry-hooks.so"
#endif
#ifndef KINDLE_ENTRY_CLIENT_BIN_NAME
#define KINDLE_ENTRY_CLIENT_BIN_NAME "kindle-catalog-client"
#endif
#ifndef KINDLE_ENTRY_DECLARATION
#define KINDLE_ENTRY_DECLARATION "# KindleCatalogAccess: deferred-v1"
#endif
#ifndef KINDLE_ENTRY_IDENTITY_ENV
#define KINDLE_ENTRY_IDENTITY_ENV "KINDLE_ENTRY_VERIFIED_EXECUTABLE"
#endif
#ifndef KINDLE_ENTRY_PRIOR_ENV
#define KINDLE_ENTRY_PRIOR_ENV "KINDLE_ENTRY_PRIOR_PRELOAD"
#endif
#ifndef KINDLE_ENTRY_PRIOR_PRESENT_ENV
#define KINDLE_ENTRY_PRIOR_PRESENT_ENV "KINDLE_ENTRY_PRIOR_PRELOAD_PRESENT"
#endif
#ifndef KINDLE_ENTRY_TRACE_ENV
#define KINDLE_ENTRY_TRACE_ENV "KINDLE_ENTRY_TRACE_FD"
#endif
#ifndef KINDLE_ENTRY_POLICY_ENV
#define KINDLE_ENTRY_POLICY_ENV "KINDLE_ENTRY_CATALOG_POLICY"
#endif
#ifndef KINDLE_ENTRY_CLIENT_ENV
#define KINDLE_ENTRY_CLIENT_ENV "KINDLE_ENTRY_CATALOG_CLIENT"
#endif
#ifndef KINDLE_ENTRY_CLIENT_IDENTITY_ENV
#define KINDLE_ENTRY_CLIENT_IDENTITY_ENV "KINDLE_ENTRY_CATALOG_CLIENT_IDENTITY"
#endif
#ifndef KINDLE_ENTRY_NOTIFY_HELPER_ENV
#define KINDLE_ENTRY_NOTIFY_HELPER_ENV "KINDLE_CATALOG_NOTIFY_HELPER"
#endif

static inline void kindle_entry_identity(const struct stat *status, char output[192]) {
#if defined(__APPLE__)
    snprintf(output, 192, "%llu:%llu:%llu:%lld:%ld:%lld:%ld",
             (unsigned long long)status->st_dev, (unsigned long long)status->st_ino,
             (unsigned long long)status->st_size, (long long)status->st_mtimespec.tv_sec,
             status->st_mtimespec.tv_nsec, (long long)status->st_ctimespec.tv_sec,
             status->st_ctimespec.tv_nsec);
#else
    snprintf(output, 192, "%llu:%llu:%llu:%lld:%ld:%lld:%ld",
             (unsigned long long)status->st_dev, (unsigned long long)status->st_ino,
             (unsigned long long)status->st_size, (long long)status->st_mtim.tv_sec,
             status->st_mtim.tv_nsec, (long long)status->st_ctim.tv_sec,
             status->st_ctim.tv_nsec);
#endif
}

static inline void kindle_entry_trace(int descriptor, const char *event) {
    if (descriptor < 0) return;
    struct timespec value;
#ifdef CLOCK_BOOTTIME
    if (clock_gettime(CLOCK_BOOTTIME, &value) != 0) return;
#else
    if (clock_gettime(CLOCK_MONOTONIC, &value) != 0) return;
#endif
    char line[160];
    int size = snprintf(line, sizeof(line), "%lld.%06ld %s\n",
                        (long long)value.tv_sec, value.tv_nsec / 1000, event);
    if (size > 0 && (size_t)size < sizeof(line)) {
        ssize_t ignored = write(descriptor, line, (size_t)size);
        (void)ignored;
    }
}

#endif
