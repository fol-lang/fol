#ifndef LABEL_H
#define LABEL_H
#include <stdint.h>

/* A provider that calls back with text: once per label, with the label's
 * name, the way a parser reports element names. The name is the provider's
 * memory and is valid only during the callback. */
int32_t label_each(int32_t (*f)(void *context, const char *name), void *context);

#endif
