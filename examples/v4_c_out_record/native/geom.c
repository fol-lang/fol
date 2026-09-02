#include "geom.h"

void scale(int32_t factor, struct Point *out) {
    out->x = factor;
    out->y = factor * 3;
}
