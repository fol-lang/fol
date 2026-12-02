#ifndef RELAY_H
#define RELAY_H

/* A relay keeps one handler and invokes it on every later signal. The handler
 * outlives the call that installed it, which is the shape C libraries use for
 * hooks, event handlers, and busy handlers. */
typedef struct relay relay;

relay *relay_open(void);
void relay_on(relay *r, int (*handler)(void *context, int value), void *context);
int relay_signal(relay *r, int value);
void relay_close(relay *r);

#endif
