#ifndef TALLY_H
#define TALLY_H

/* The context is the LAST callback parameter, as libgit2's `payload` and
 * curl's `userdata` are. The first is a label the closure receives: a pointer,
 * but not the context, which is the parameter of the context's own type. */
int tally_range(int upto,
                int (*step)(const char *label, int accumulator, int value, void *context),
                void *context);

#endif
