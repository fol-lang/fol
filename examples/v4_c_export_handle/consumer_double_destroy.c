/* A C consumer that releases a FOL handle twice and keeps using it after.
 *
 * Every misuse below must return FOL_STATUS_INVALID_ARGUMENT, leave its out
 * value as the caller seeded it, and leave every other live handle intact. */
#include <stdio.h>
#include <stdint.h>
#include "v4_c_export_handle.h"

static int failures = 0;

static void check(const char *what, long long got, long long want) {
    if (got != want) {
        printf("FAIL %s: got %lld want %lld\n", what, got, want);
        failures += 1;
    }
}

int main(void) {
    fol_session_t *first = NULL;
    check("open first", fol_session_open(21, &first), FOL_STATUS_OK);
    if (first == NULL) {
        printf("FAIL open produced no handle\n");
        return 1;
    }
    int32_t seed = 0;
    check("close first", fol_session_close(first, &seed), FOL_STATUS_OK);
    check("close first value", seed, 21);

    /* A second release of the same handle. */
    int32_t again = 7;
    check("second close", fol_session_close(first, &again),
          FOL_STATUS_INVALID_ARGUMENT);
    check("second close leaves the out value", again, 7);

    /* A release through the other consuming routine. */
    fol_str_view_t label = { (const uint8_t *)"done", 4 };
    check("labeled close after close", fol_session_close_labeled(first, label, &again),
          FOL_STATUS_INVALID_ARGUMENT);
    check("labeled close leaves the out value", again, 7);

    /* A borrow after release. */
    int32_t size = 7;
    check("borrow after close", fol_session_size(first, &size),
          FOL_STATUS_INVALID_ARGUMENT);
    check("borrow after close leaves the out value", size, 7);

    /* A stale handle next to a handle produced after it was released. */
    fol_session_t *second = NULL;
    check("open second", fol_session_open(5, &second), FOL_STATUS_OK);
    check("stale close beside a live handle", fol_session_close(first, &again),
          FOL_STATUS_INVALID_ARGUMENT);
    check("stale borrow beside a live handle", fol_session_size(first, &size),
          FOL_STATUS_INVALID_ARGUMENT);
    check("second borrow", fol_session_size(second, &size), FOL_STATUS_OK);
    check("second borrow value", size, 10);

    /* An address this library never produced. */
    int32_t local = 99;
    size = 7;
    check("forged borrow", fol_session_size((fol_session_t *)&local, &size),
          FOL_STATUS_INVALID_ARGUMENT);
    check("forged borrow leaves the out value", size, 7);
    check("forged close", fol_session_close((fol_session_t *)&local, &again),
          FOL_STATUS_INVALID_ARGUMENT);
    check("forged close leaves the memory", local, 99);

    check("close second", fol_session_close(second, &seed), FOL_STATUS_OK);
    check("close second value", seed, 5);
    check("second close of second", fol_session_close(second, &again),
          FOL_STATUS_INVALID_ARGUMENT);

    if (failures != 0) {
        printf("%d double-destroy check(s) failed\n", failures);
        return 1;
    }
    printf("all double-destroy checks passed\n");
    return 0;
}
