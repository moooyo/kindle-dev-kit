#include "../kindle_entry_sha256.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

static void hex_digest(const unsigned char digest[32], char out[65]) {
    static const char digits[] = "0123456789abcdef";
    for (unsigned i = 0; i < 32; i++) {
        out[i * 2] = digits[digest[i] >> 4];
        out[i * 2 + 1] = digits[digest[i] & 15];
    }
    out[64] = '\0';
}

static void check_vector(const char *input, const char *expected_hex) {
    struct kindle_entry_sha256 ctx;
    unsigned char digest[32];
    char hex[65];

    kindle_entry_sha256_init(&ctx);
    kindle_entry_sha256_update(&ctx, input, strlen(input));
    kindle_entry_sha256_finish(&ctx, digest);
    hex_digest(digest, hex);
    assert(strcmp(hex, expected_hex) == 0);

    /* Streaming 1-byte chunks must produce identical digest. */
    kindle_entry_sha256_init(&ctx);
    for (size_t i = 0; i < strlen(input); i++) {
        kindle_entry_sha256_update(&ctx, input + i, 1);
    }
    kindle_entry_sha256_finish(&ctx, digest);
    hex_digest(digest, hex);
    assert(strcmp(hex, expected_hex) == 0);
}

int main(void) {
    check_vector("", "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    check_vector("abc", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    check_vector("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                 "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
    puts("test_entry_sha256: OK");
    return 0;
}
