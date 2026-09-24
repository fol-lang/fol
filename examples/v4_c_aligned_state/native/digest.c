#include "digest.h"
#include <stdint.h>

/* A misaligned state is refused: the provider may use aligned loads on it. */
int digest_init(digest_state *state) {
    if (((uintptr_t)state & 63u) != 0) {
        return -1;
    }
    for (size_t i = 0; i < sizeof state->opaque; i++) {
        state->opaque[i] = 0;
    }
    return 0;
}

int digest_update(digest_state *state, const unsigned char *in, unsigned long long inlen) {
    for (unsigned long long i = 0; i < inlen; i++) {
        state->opaque[0] = (unsigned char)(state->opaque[0] + in[i]);
        state->opaque[1] = (unsigned char)(state->opaque[1] + 1u);
    }
    return 0;
}

int digest_final(digest_state *state, unsigned char *out, size_t outlen) {
    for (size_t i = 0; i < outlen && i < 2; i++) {
        out[i] = state->opaque[i];
    }
    return 0;
}
