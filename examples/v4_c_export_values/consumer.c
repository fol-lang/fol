/* Values by address, values that may be missing, a handle that may not be made,
 * constants and plain C strings. */
#include "v4_c_export_values.h"
#include <stdio.h>
#include <string.h>

#define CHECK(condition)                                     \
    do {                                                     \
        if (!(condition)) {                                  \
            printf("failed at line %d: %s\n", __LINE__, #condition); \
            return 1;                                        \
        }                                                    \
    } while (0)

static fol_str_view_t view(const char *text) {
    fol_str_view_t made = { (const uint8_t *)text, strlen(text) };
    return made;
}

int main(void) {
    /* A struct that is only read, and one that changes. */
    const fol_body_t start = { 0, 0, 1, { 0, 0, 0 } };
    fol_body_t body = { 3, 4, 1, { 1, 2, 3 } };
    double distance = 0;
    CHECK(val_distance(&start, &body, &distance) == FOL_STATUS_OK && distance == 25);
    CHECK(val_distance(NULL, &body, &distance) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(val_advance(&body, 2) == FOL_STATUS_OK);
    CHECK(body.x == 5 && body.y == 4 && body.alive == 0 && body.hits[1] == 9 && body.hits[2] == 3);
    CHECK(val_advance((fol_body_t *)(void *)((char *)&body + 1), 2) == FOL_STATUS_INVALID_ARGUMENT);
    body.alive = 7;
    CHECK(val_advance(&body, 2) == FOL_STATUS_INVALID_ARGUMENT && body.x == 5);
    body.alive = 1;

    /* A report still gives back what the routine changed; a panic does not. */
    fol_owned_str_t reason;
    CHECK(val_settle(&body, -1, &reason) == FOL_STATUS_REPORT && body.x == 0.5);
    CHECK(val_free_str(reason) == FOL_STATUS_OK);
    int32_t counter = 5, before = 0;
    CHECK(val_count_up(&counter, &before) == FOL_STATUS_OK && counter == 6 && before == 5);
    CHECK(val_spoil(&counter, 0, &before) == FOL_STATUS_PANIC && counter == 6);
    CHECK(val_spoil(&counter, 5, &before) == FOL_STATUS_OK && counter == 99 && before == 2);

    /* Text inside a lent struct. */
    const fol_label_t label = { 1, view("four") };
    const fol_label_t broken = { 1, view("\xff") };
    int64_t width = 0;
    CHECK(val_label_width(&label, &width) == FOL_STATUS_OK && width == 4);
    CHECK(val_label_width(&broken, &width) == FOL_STATUS_INVALID_ARGUMENT);

    /* Numbers, structs and text that may be missing. */
    const int32_t odd[] = { 1, 3 }, mixed[] = { 1, 8, 4 };
    fol_opt_i32_t even;
    CHECK(val_first_even((fol_slice_i32_t){ mixed, 3 }, &even) == FOL_STATUS_OK);
    CHECK(even.has_value == 1 && even.value == 8);
    CHECK(val_first_even((fol_slice_i32_t){ odd, 2 }, &even) == FOL_STATUS_OK && !even.has_value);
    fol_opt_body_t found;
    CHECK(val_body_at(1, &found) == FOL_STATUS_OK && found.has_value);
    CHECK(found.value.y == 2.5 && found.value.hits[2] == 3);
    CHECK(val_body_at(2, &found) == FOL_STATUS_OK && !found.has_value);
    fol_opt_owned_str_t name;
    CHECK(val_name_of(1, &name) == FOL_STATUS_OK && name.has_value);
    CHECK(strcmp((const char *)name.value.ptr, "one") == 0);
    CHECK(val_free_str(name.value) == FOL_STATUS_OK);
    CHECK(val_name_of(2, &name) == FOL_STATUS_OK && !name.has_value && name.value.ptr == NULL);

    int32_t chosen = 0;
    CHECK(val_or_else((fol_opt_i32_t){ 1, 4 }, 7, &chosen) == FOL_STATUS_OK && chosen == 4);
    CHECK(val_or_else((fol_opt_i32_t){ 0, 4 }, 7, &chosen) == FOL_STATUS_OK && chosen == 7);
    CHECK(val_or_else((fol_opt_i32_t){ 2, 4 }, 7, &chosen) == FOL_STATUS_INVALID_ARGUMENT);
    /* What stands behind a flag of 0 is never read. */
    fol_opt_str_view_t nobody = { 0, { (const uint8_t *)(uintptr_t)8, 100 } };
    fol_opt_str_view_t somebody = { 1, view("ada") };
    fol_owned_str_t text;
    CHECK(val_greeting(nobody, &text) == FOL_STATUS_OK);
    CHECK(strcmp((const char *)text.ptr, "hello you") == 0 && val_free_str(text) == FOL_STATUS_OK);
    CHECK(val_greeting(somebody, &text) == FOL_STATUS_OK);
    CHECK(strcmp((const char *)text.ptr, "hello ada") == 0 && val_free_str(text) == FOL_STATUS_OK);

    /* A handle that may not be made is a null address. */
    fol_reader_t *reader = NULL;
    fol_opt_i64_t place;
    CHECK(val_reader_open(view("ab"), &reader) == FOL_STATUS_OK && reader != NULL);
    CHECK(val_reader_next(reader, &place) == FOL_STATUS_OK && place.has_value && place.value == 1);
    CHECK(val_reader_next(reader, &place) == FOL_STATUS_OK && place.value == 2);
    CHECK(val_reader_next(reader, &place) == FOL_STATUS_OK && !place.has_value);
    CHECK(val_reader_free(reader) == FOL_STATUS_OK);
    CHECK(val_reader_open(view(""), &reader) == FOL_STATUS_OK && reader == NULL);

    /* Constants also work where the compiler itself needs a number. */
#if VAL_LIMIT != 40 || VAL_SAME != 40 || !VAL_READY || VAL_MARK != 233
#error "the constants differ"
#endif
    _Static_assert(VAL_LOWEST == INT64_MIN && VAL_HIGHEST == UINT64_MAX, "the widest numbers");
    _Static_assert(sizeof(VAL_SHORT) == sizeof(float), "a short number stays short");
    CHECK(VAL_STEP == -0.25 && VAL_SHORT == 0.1f);
    CHECK(strcmp(VAL_TITLE, "a \"b\" \xc3\xa9?" "?=\n7") == 0);

    /* Plain C strings. */
    CHECK(val_shout("hey", "!", &text) == FOL_STATUS_OK);
    CHECK(strcmp((const char *)text.ptr, "hey!") == 0 && val_free_str(text) == FOL_STATUS_OK);
    CHECK(val_shout("", "", &text) == FOL_STATUS_OK && text.len == 0);
    CHECK(val_free_str(text) == FOL_STATUS_OK);
    CHECK(val_shout(NULL, "!", &text) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(val_shout("hey", NULL, &text) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(val_shout("\xc3", "!", &text) == FOL_STATUS_INVALID_ARGUMENT);
    puts("all value checks passed");
    return 0;
}
