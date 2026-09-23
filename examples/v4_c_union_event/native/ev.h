#ifndef EV_H
#define EV_H
#include <stdint.h>

/* SDL_Event's shape: a union whose every arm starts with the same tag, and a
 * lone scalar member that names it. */
typedef union ev_event {
    uint32_t type;
    struct { uint32_t type; int32_t x, y; } motion;
    struct { uint32_t type; void *window; } focus;
    uint8_t padding[24];
} ev_event_t;

int32_t ev_push(const ev_event_t *event);
int32_t ev_motion(int32_t x);
int32_t ev_poll(ev_event_t *event);
int32_t ev_front_x(void);

#endif
