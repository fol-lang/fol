#include "tally.h"

int tally_range(int upto,
                int (*step)(const char *label, int accumulator, int value, void *context),
                void *context) {
    static const char *const labels[] = {"one", "two", "three", "four"};
    int accumulator = 0;
    for (int value = 1; value <= upto; value += 1) {
        accumulator = step(labels[(value - 1) % 4], accumulator, value, context);
    }
    return accumulator;
}
