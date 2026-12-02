#include "tally.h"

int tally_range(int upto,
                int (*step)(int accumulator, void *context, int value),
                void *context) {
    int accumulator = 0;
    for (int value = 1; value <= upto; value += 1) {
        accumulator = step(accumulator, context, value);
    }
    return accumulator;
}
