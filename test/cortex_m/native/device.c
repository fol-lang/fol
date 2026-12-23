#include "device.h"

static const int16_t samples[3] = {-5, 6, 32767};
static device pool[4];
static uint8_t used[4];
static int32_t (*handlers[4])(void *, int32_t);
static void *contexts[4];

int8_t device_negate(int8_t value) { return (int8_t)-value; }

int64_t device_mix(int8_t a, int64_t b, uint16_t c, uint32_t d) { return a + b * 2 + c * 3 + d; }

/* 0 and 1 are successes, the other results are failures without a value. */
int32_t device_divide(int32_t a, int32_t b, int32_t *out) {
    if (b == 0) return -5;
    if (b < 0) return 7;
    *out = a / b;
    return a % b != 0;
}

device *device_open(int32_t id) {
    int i = 0;
    while (used[i]) i++;
    used[i] = 1;
    pool[i].id = id;
    pool[i].total = 0;
    pool[i].kind = (uint8_t)(id + 250);
    pool[i].samples = samples;
    handlers[i] = 0;
    return &pool[i];
}

int32_t device_try_open(int32_t id, device **out) {
    if (id < 0) return 1;
    *out = device_open(id);
    return 0;
}

void device_close(device *d) { used[d - pool] = 0; }

void device_add(device *d, int64_t value) { d->total += value; }

int32_t device_each(int32_t count, int32_t (*visit)(void *, int32_t), void *context) {
    int32_t sum = 0;
    for (int32_t i = 0; i < count; i++) sum += visit(context, i);
    return sum;
}

void device_on(device *d, int32_t (*handler)(void *, int32_t), void *context) {
    handlers[d - pool] = handler;
    contexts[d - pool] = context;
}

int32_t device_signal(device *d, int32_t value) {
    return handlers[d - pool](contexts[d - pool], value);
}

/* Success is a number that needs 64 bits. */
int64_t device_count(int32_t code, int32_t *out) {
    *out = code + 1;
    return code < 0 ? code : 4294967296 + code;
}

hub *hub_get(void) {
    static hub only;
    return &only;
}

void hub_on(hub *h, int32_t (*handler)(void *, int32_t), void *context) {
    h->handler = handler;
    h->context = context;
}

/* Calls the first handler even when its device is closed. */
int32_t device_signal_first(int32_t value) { return handlers[0](contexts[0], value); }
