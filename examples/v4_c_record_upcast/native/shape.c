#include "shape.h"

void square_init(square_t *square, int32_t side) {
    square->kind = 4;
    square->area = side * side;
    square->side = side;
}

int32_t shape_area(const shape_t *shape) {
    return shape->kind == 4 ? shape->area : -1;
}
