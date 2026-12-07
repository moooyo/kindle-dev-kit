/* Small streaming SHA-256 for qualifying the unchanged shared executable. */
#ifndef KINDLE_ENTRY_SHA256_H
#define KINDLE_ENTRY_SHA256_H
#include <stddef.h>
#include <stdint.h>

struct kindle_entry_sha256 {
    uint32_t words[8];
    uint64_t bytes;
    size_t used;
    unsigned char block[64];
};

void kindle_entry_sha256_init(struct kindle_entry_sha256 *state);
void kindle_entry_sha256_update(struct kindle_entry_sha256 *state, const void *bytes, size_t length);
void kindle_entry_sha256_finish(struct kindle_entry_sha256 *state, unsigned char output[32]);

#endif
