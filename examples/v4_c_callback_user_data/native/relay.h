#ifndef RELAY_H
#define RELAY_H

/* A relay keeps one handler and one user-data slot, set separately, and hands
 * the slot's contents to the handler on every later signal. expat's parser
 * is this shape: handlers are installed by one call, their context by
 * XML_SetUserData, and the parser keeps both. */
typedef struct relay relay;

relay *relay_open(void);
void relay_set_user(relay *r, void *user);
void relay_on(relay *r, int (*handler)(void *user, int value));
int relay_signal(relay *r, int value);
void relay_close(relay *r);

#endif
