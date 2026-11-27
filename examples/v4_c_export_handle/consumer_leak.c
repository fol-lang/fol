/* A C consumer that produces a FOL handle and never releases it.
 *
 * It exits 0 after dropping its only copy of the handle. The leak is reported
 * by LeakSanitizer when this file is built with -fsanitize=address and run
 * with ASAN_OPTIONS=detect_leaks=1. */
#include <stdio.h>
#include <stdint.h>
#include "v4_c_export_handle.h"

int main(void) {
    fol_session_t *session = NULL;
    if (fol_session_open(21, &session) != FOL_STATUS_OK || session == NULL) {
        printf("FAIL open\n");
        return 1;
    }
    int32_t size = 0;
    if (fol_session_size(session, &size) != FOL_STATUS_OK || size != 42) {
        printf("FAIL borrow\n");
        return 1;
    }
    session = NULL;
    printf("handle opened and never released\n");
    fflush(stdout);
    return 0;
}
