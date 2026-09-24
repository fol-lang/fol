#include "path.h"

int32_t path_walk(int32_t count, const struct path_walker *walker, void *user) {
    static const struct path_point points[] = {{2, 0}, {5, 0}, {9, 0}};
    if (walker->flags != 0 || count < 1 || count > 3) {
        return -100;
    }
    int32_t total = walker->move_to(&points[0], user);
    for (int32_t i = 1; i < count; i++) {
        total += walker->line_to(&points[i - 1], &points[i], user);
    }
    return total;
}
