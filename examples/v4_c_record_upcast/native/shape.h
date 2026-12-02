#ifndef SHAPE_H
#define SHAPE_H
#include <stdint.h>

/* libuv's handle idiom: every derived record begins with the base record's
 * fields, spelled by one macro, and routines declared over the base accept
 * any of them -- `uv_close((uv_handle_t *)&timer, cb)`. */
#define SHAPE_FIELDS \
    int32_t kind;    \
    int32_t area;

typedef struct shape_s {
    SHAPE_FIELDS
} shape_t;

typedef struct square_s {
    SHAPE_FIELDS
    int32_t side;
} square_t;

void square_init(square_t *square, int32_t side);
int32_t shape_area(const shape_t *shape);

#endif
