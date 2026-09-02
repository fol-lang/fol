#include "relay.h"
#include <stdlib.h>

struct relay {
    int (*handler)(void *, int);
    void *user;
};

relay *relay_open(void) {
    relay *r = malloc(sizeof *r);
    r->handler = 0;
    r->user = 0;
    return r;
}

void relay_set_user(relay *r, void *user) {
    r->user = user;
}

void relay_on(relay *r, int (*handler)(void *user, int value)) {
    r->handler = handler;
}

int relay_signal(relay *r, int value) {
    if (!r->handler) {
        return -1;
    }
    return r->handler(r->user, value);
}

void relay_close(relay *r) {
    free(r);
}
