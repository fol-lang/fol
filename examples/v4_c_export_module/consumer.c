/* Uses a whole FOL module: handles of two domains, several in one call. */
#include "v4_c_export_module.h"
#include <stdio.h>
#include <string.h>

#define CHECK(condition)                                     \
    do {                                                     \
        if (!(condition)) {                                  \
            printf("failed at line %d: %s\n", __LINE__, #condition); \
            return 1;                                        \
        }                                                    \
    } while (0)

int main(void) {
    fol_tally_t *tally = NULL;
    fol_ledger_t *ledger = NULL;
    int64_t value = 0;
    int32_t version = 0;

    CHECK(fol_mod_tally_new(&tally) == FOL_STATUS_OK);
    CHECK(fol_mod_ledger_new(&ledger) == FOL_STATUS_OK);
    CHECK(fol_mod_tally_add(tally, 40) == FOL_STATUS_OK);
    CHECK(fol_mod_tally_add(tally, 2) == FOL_STATUS_OK);
    CHECK(fol_mod_tally_total(tally, &value) == FOL_STATUS_OK && value == 42);

    /* Two handles in one call, and neither may stand in for the other. */
    CHECK(fol_mod_ledger_book(ledger, tally, &value) == FOL_STATUS_OK && value == 2);
    CHECK(fol_mod_ledger_book((fol_ledger_t *)tally, tally, &value) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(fol_mod_ledger_book(ledger, NULL, &value) == FOL_STATUS_INVALID_ARGUMENT);

    /* A refused call releases nothing. */
    CHECK(fol_mod_ledger_close(NULL, tally, &value) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(fol_mod_ledger_close((fol_ledger_t *)tally, tally, &value) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(fol_mod_tally_total(tally, &value) == FOL_STATUS_OK && value == 42);

    /* Releases the tally and changes the ledger. */
    CHECK(fol_mod_ledger_close(ledger, tally, &value) == FOL_STATUS_OK && value == 42);
    CHECK(fol_mod_tally_total(tally, &value) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(fol_mod_tally_free(tally, &value) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(fol_mod_ledger_free(ledger) == FOL_STATUS_OK);
    CHECK(fol_mod_ledger_free(ledger) == FOL_STATUS_INVALID_ARGUMENT);

    fol_str_view_t text = { (const uint8_t *)"seven!!", strlen("seven!!") };
    CHECK(fol_mod_text_length(text, &value) == FOL_STATUS_OK && value == 7);
    CHECK(fol_module_version(&version) == FOL_STATUS_OK && version == 7);
    puts("all module checks passed");
    return 0;
}
