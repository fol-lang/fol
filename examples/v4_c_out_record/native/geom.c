#include "geom.h"

/* An address the provider owns; the caller only ever passes it back. */
static struct Node { int32_t id; } the_node = { 42 };

void scale(int32_t factor, struct Point *out) {
    out->x = factor;
    out->y = factor * 3;
    out->tag = &the_node;
}
