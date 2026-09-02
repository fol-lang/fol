#ifndef GEOM_H
#define GEOM_H
#include <stdint.h>

/* A provider that fills a caller-provided struct through a pointer, the way
 * `stat` or `gettimeofday` do -- FOL owns the storage, C writes into it. */
struct Point { int32_t x; int32_t y; };
void scale(int32_t factor, struct Point *out);

#endif
