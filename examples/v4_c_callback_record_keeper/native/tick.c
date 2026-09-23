#include "tick.h"

void tick_init(tick_t *handle) {
    handle->cb = 0;
    handle->fired = 0;
}

int32_t tick_start(tick_t *handle, tick_cb cb) {
    handle->cb = cb;
    return 0;
}

int32_t tick_run(tick_t *handle, int32_t times) {
    for (int32_t index = 0; index < times; index += 1) {
        handle->fired += 1;
        handle->cb(handle);
    }
    return handle->fired;
}

void tick_stop(tick_t *handle) {
    (void)handle;
}
