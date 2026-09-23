#ifndef TICK_H
#define TICK_H
#include <stdint.h>

/* libuv's timer shape: storage the caller owns keeps the callback, and the
 * provider fires it later -- from another call -- handing that storage back
 * as the callback's only argument. */
typedef struct tick tick_t;
typedef void (*tick_cb)(tick_t *self);
struct tick {
    tick_cb cb;
    int32_t fired;
};

void tick_init(tick_t *handle);
int32_t tick_start(tick_t *handle, tick_cb cb);
int32_t tick_run(tick_t *handle, int32_t times);

/* The release: after it the provider promises not to fire the callback. It
 * keeps the pointer, as libuv keeps `timer_cb` for `uv_timer_again`. */
void tick_stop(tick_t *handle);

#endif
