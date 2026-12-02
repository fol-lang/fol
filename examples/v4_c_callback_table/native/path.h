#ifndef PATH_H
#define PATH_H
#include <stdint.h>

/* FreeType's `FT_Outline_Funcs` shape: the caller fills a struct with
 * callbacks, which all share one `user` context, and hands the provider its
 * address. The points reach each callback as `const struct path_point *`. */
struct path_point {
    int32_t x;
    int32_t y;
};

typedef int32_t (*path_move_fn)(const struct path_point *to, void *user);
typedef int32_t (*path_line_fn)(const struct path_point *from, const struct path_point *to,
                                void *user);

struct path_walker {
    path_move_fn move_to;
    int32_t flags;
    path_line_fn line_to;
};

int32_t path_walk(int32_t count, const struct path_walker *walker, void *user);

#endif
