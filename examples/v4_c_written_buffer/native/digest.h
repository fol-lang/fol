#ifndef FOL_DIGEST_H
#define FOL_DIGEST_H

#include <stdint.h>

/* A written buffer, `EVP_DigestFinal_ex`'s shape: `out` has room for at least
 * 16 bytes, the provider writes some of them, and `*written` says how many.
 * No length goes in; the count comes back out. */
int32_t digest_final(uint8_t seed, uint8_t *out, unsigned int *written);

#endif
