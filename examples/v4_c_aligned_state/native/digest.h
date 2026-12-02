#ifndef DIGEST_H
#define DIGEST_H
#include <stddef.h>

/* libsodium's streaming-hash shape: a state the caller owns, declared under
 * `#pragma pack(1)` and raised to a 64-byte alignment the provider relies on.
 * Its one field is bytes the caller never reads. */
#pragma pack(push, 1)
typedef struct __attribute__((aligned(64))) digest_state {
    unsigned char opaque[96];
} digest_state;
#pragma pack(pop)

int digest_init(digest_state *state);
int digest_update(digest_state *state, const unsigned char *in, unsigned long long inlen);
int digest_final(digest_state *state, unsigned char *out, size_t outlen);

#endif
