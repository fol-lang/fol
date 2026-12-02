#include "label.h"

int32_t label_each(int32_t (*f)(void *context, const char *name), void *context) {
    char first[] = "alpha";
    char second[] = "beta";
    int32_t total = f(context, first);
    /* Scribble over the first name before the second call: a closure that
     * kept the provider's address rather than a copy would read this. */
    first[0] = '#';
    total += f(context, second);
    return total;
}
