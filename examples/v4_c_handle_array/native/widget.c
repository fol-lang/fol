#include "widget.h"
#include <stdlib.h>

struct widget_s {
    int32_t sides;
};

widget_t widget_new(int32_t sides) {
    widget_t widget = malloc(sizeof *widget);
    if (widget != NULL) {
        widget->sides = sides;
    }
    return widget;
}

void widget_free(widget_t widget) {
    free(widget);
}

int32_t widget_total(size_t count, const widget_s *widgets[]) {
    int32_t total = 0;
    for (size_t i = 0; i < count; i++) {
        total += widgets[i]->sides;
    }
    return total;
}
