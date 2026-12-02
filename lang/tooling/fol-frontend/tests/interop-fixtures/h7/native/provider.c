#include "provider.h"

#ifndef FOL_H7_VALUE
#define FOL_H7_VALUE 42
#endif

#ifdef FOL_H7_REQUIRE_LIBC
#include <string.h>
#endif

int fol_h7_value(void) {
#ifdef FOL_H7_REQUIRE_LIBC
    return FOL_H7_VALUE + (int)strspn(" \tdata", " \t");
#else
    return FOL_H7_VALUE;
#endif
}
