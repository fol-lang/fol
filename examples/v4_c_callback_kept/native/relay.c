#include "relay.h"
#include <stdlib.h>

struct relay {
    int (*handler)(void *, int);
    void *context;
};

relay *relay_open(void) {
    relay *r = malloc(sizeof *r);
    r->handler = 0;
    r->context = 0;
    return r;
}

void relay_on(relay *r, int (*handler)(void *context, int value), void *context) {
    r->handler = handler;
    r->context = context;
}

int relay_signal(relay *r, int value) {
    if (!r->handler) {
        return -1;
    }
    return r->handler(r->context, value);
}

void relay_close(relay *r) {
    free(r);
}
