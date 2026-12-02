#ifndef TALLY_H
#define TALLY_H

/* The context is a MIDDLE callback parameter, neither first nor last. V4
 * imports those two shapes and refuses this one rather than guessing which
 * argument the provider means to hand back. */
int tally_range(int upto,
                int (*step)(int accumulator, void *context, int value),
                void *context);

#endif
