#ifndef WIDGET_H
#define WIDGET_H
#include <stdint.h>

/* A handle whose record has public fields a caller reads directly, the way
 * FreeType's `face->num_glyphs` and `face->glyph->outline` are read: a scalar,
 * a pointer to another record the widget owns, and a record embedded in it. */
struct widget_point {
    int32_t x;
    int32_t y;
};
typedef struct widget_part_s {
    int32_t weight;
} widget_part;
typedef struct widget_s {
    int32_t sides;
    double area;
    widget_part *part;
    struct widget_point origin;
} widget_s;
typedef widget_s *widget_t;

widget_t widget_new(int32_t sides);
void widget_free(widget_t widget);

#endif
