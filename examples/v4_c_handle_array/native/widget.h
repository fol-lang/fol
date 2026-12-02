#ifndef WIDGET_H
#define WIDGET_H
#include <stddef.h>
#include <stdint.h>

/* A routine taking a list of handles with its count, the way libgit2's
 * `git_commit_create` takes its parents: `const T *list[]`, lent for the call. */
typedef struct widget_s widget_s;
typedef widget_s *widget_t;

widget_t widget_new(int32_t sides);
void widget_free(widget_t widget);
int32_t widget_total(size_t count, const widget_s *widgets[]);

#endif
