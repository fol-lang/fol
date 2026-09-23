#ifndef GEOM_H
#define GEOM_H
#include <stdint.h>

/* A provider that fills a caller-provided struct through a pointer. `tag` is a
 * private handle the provider sets and the caller never reads -- an opaque
 * pointer FOL has no literal for, so the caller builds the struct with a
 * partial initializer and lets the provider fill the rest. */
struct Node;
struct Point {
    int32_t x;
    int32_t y;
    struct Node *tag;
};
/* The typedef names the same type as the tag, so either spelling crosses. */
typedef struct Point geom_point;
void scale(int32_t factor, struct Point *out);

#endif
