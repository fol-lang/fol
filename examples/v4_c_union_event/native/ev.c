#include "ev.h"

/* A four-slot queue of whole events, copied in and out by value. */
static ev_event_t queue[4];
static int head, tail;

int32_t ev_push(const ev_event_t *event) {
    if (tail - head >= 4) {
        return 0;
    }
    queue[tail++ % 4] = *event;
    return 1;
}

int32_t ev_motion(int32_t x) {
    ev_event_t event = {0};
    event.motion.type = 2;
    event.motion.x = x;
    event.motion.y = -x;
    return ev_push(&event);
}

int32_t ev_poll(ev_event_t *event) {
    if (head == tail) {
        return 0;
    }
    *event = queue[head++ % 4];
    return 1;
}

int32_t ev_front_x(void) {
    return head == tail ? -1 : queue[head % 4].motion.x;
}
