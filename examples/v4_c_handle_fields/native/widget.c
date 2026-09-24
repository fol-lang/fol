#include "widget.h"
#include <stdlib.h>

widget_t widget_new(int32_t sides) {
    widget_t widget = malloc(sizeof *widget);
    widget_part *part = malloc(sizeof *part);
    if (widget == NULL || part == NULL) {
        free(widget);
        free(part);
        return NULL;
    }
    part->weight = sides * 10;
    widget->sides = sides;
    widget->area = 2.5;
    widget->part = part;
    widget->origin.x = 3;
    widget->origin.y = 4;
    return widget;
}

void widget_free(widget_t widget) {
    if (widget != NULL) {
        free(widget->part);
        free(widget);
    }
}
