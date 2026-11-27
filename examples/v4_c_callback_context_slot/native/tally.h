#ifndef TALLY_H
#define TALLY_H

/* Both ends of the callback have the context's type. The first `const char *`
 * is a label the closure receives; the last is the context handed back. The
 * type alone cannot say which is which -- GLib's `GFunc(gpointer data,
 * gpointer user_data)` has the same shape -- so the overlay must. */
int tally_labeled(int upto,
                  int (*step)(const char *label, int accumulator, int value,
                              const char *context),
                  const char *context);

#endif
