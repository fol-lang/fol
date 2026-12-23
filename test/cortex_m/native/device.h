#ifndef DEVICE_H
#define DEVICE_H
#include <stdint.h>

struct device {
    int32_t id;
    int64_t total;
    uint8_t kind;
    const int16_t *samples;
};
typedef struct device device;

struct hub {
    int32_t calls;
    int32_t (*handler)(void *context, int32_t value);
    void *context;
};
typedef struct hub hub;

int8_t device_negate(int8_t value);
int64_t device_mix(int8_t a, int64_t b, uint16_t c, uint32_t d);
int32_t device_divide(int32_t a, int32_t b, int32_t *out);
device *device_open(int32_t id);
int32_t device_try_open(int32_t id, device **out);
void device_close(device *d);
void device_add(device *d, int64_t value);
int32_t device_each(int32_t count, int32_t (*visit)(void *context, int32_t value), void *context);
void device_on(device *d, int32_t (*handler)(void *context, int32_t value), void *context);
int32_t device_signal(device *d, int32_t value);
int32_t device_signal_first(int32_t value);
int64_t device_count(int32_t code, int32_t *out);
hub *hub_get(void);
void hub_on(hub *h, int32_t (*handler)(void *context, int32_t value), void *context);

#endif
