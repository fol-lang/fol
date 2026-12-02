#include "digest.h"

int32_t digest_final(uint8_t seed, uint8_t *out, unsigned int *written) {
    for (unsigned int i = 0; i < 5; i++) {
        out[i] = (uint8_t)(seed + i);
    }
    *written = 5;
    return 1;
}
