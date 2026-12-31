/* Bytes, numbers, text and records between C and FOL, with every way a call
 * can be refused. */
#include "v4_c_export_buffers.h"
#include <stdio.h>
#include <string.h>

#define CHECK(condition)                                     \
    do {                                                     \
        if (!(condition)) {                                  \
            printf("failed at line %d: %s\n", __LINE__, #condition); \
            return 1;                                        \
        }                                                    \
    } while (0)

#define COUNT(list) (sizeof(list) / sizeof((list)[0]))

static fol_str_view_t view(const char *text) {
    fol_str_view_t made = { (const uint8_t *)text, strlen(text) };
    return made;
}

int main(void) {
    /* Borrowed lists are read in place. */
    const uint8_t bytes[] = { 1, 2, 3, 250 };
    uint64_t total = 0;
    CHECK(buf_sum((fol_slice_u8_t){ bytes, 4 }, &total) == FOL_STATUS_OK && total == 256);
    CHECK(buf_sum((fol_slice_u8_t){ NULL, 0 }, &total) == FOL_STATUS_OK && total == 0);
    CHECK(buf_sum((fol_slice_u8_t){ NULL, 3 }, &total) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(buf_sum((fol_slice_u8_t){ bytes, SIZE_MAX }, &total) == FOL_STATUS_INVALID_ARGUMENT);

    const double values[] = { 1.0, 2.0, 6.0 };
    double mean = 0;
    fol_owned_str_t message = { NULL, 0 };
    CHECK(buf_mean((fol_slice_f64_t){ values, 3 }, &mean, &message) == FOL_STATUS_OK && mean == 3.0);
    const double *crooked = (const double *)(const void *)((const char *)values + 4);
    CHECK(buf_mean((fol_slice_f64_t){ crooked, 1 }, &mean, &message) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(buf_mean((fol_slice_f64_t){ NULL, 0 }, &mean, &message) == FOL_STATUS_REPORT);
    CHECK(message.len == 18 && strcmp((const char *)message.ptr, "nothing to average") == 0);
    CHECK(buf_free_str(message) == FOL_STATUS_OK);

    /* A list that FOL changes, and one whose length it may not change. */
    int32_t numbers[] = { 1, 2, 3 };
    CHECK(buf_double_all((fol_slice_mut_i32_t){ numbers, 3 }) == FOL_STATUS_OK);
    CHECK(numbers[0] == 2 && numbers[1] == 4 && numbers[2] == 6);
    CHECK(buf_grow((fol_slice_mut_i32_t){ numbers, 3 }) == FOL_STATUS_PANIC);
    CHECK(numbers[0] == 2 && numbers[2] == 6);

    /* What the library allocates comes back once. */
    fol_owned_str_t hello = { NULL, 0 };
    CHECK(buf_greet(view("w\xc3\xb6rld"), &hello) == FOL_STATUS_OK);
    CHECK(strcmp((const char *)hello.ptr, "hello w\xc3\xb6rld") == 0 && hello.len == 12);
    CHECK(buf_greet(view("\xff"), &hello) == FOL_STATUS_INVALID_ARGUMENT);
    fol_owned_i32_t evens = { NULL, 0 };
    CHECK(buf_evens(7, &evens) == FOL_STATUS_OK && evens.len == 4 && evens.ptr[3] == 6);
    CHECK(buf_free_i32(evens) == FOL_STATUS_OK);
    CHECK(buf_free_i32(evens) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(buf_free_i32((fol_owned_i32_t){ numbers, 3 }) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(buf_free_i32((fol_owned_i32_t){ (const int32_t *)(const void *)hello.ptr, 3 }) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(buf_free_i32((fol_owned_i32_t){ NULL, 0 }) == FOL_STATUS_OK);
    CHECK(buf_free_str(hello) == FOL_STATUS_OK);
    CHECK(buf_evens(0, &evens) == FOL_STATUS_OK && evens.len == 0 && evens.ptr != NULL);
    CHECK(buf_free_i32(evens) == FOL_STATUS_OK);

    /* Lists of records, and flags that must be 0 or 1. */
    const fol_point_t points[] = { { 1, 2 }, { 3, 4 } };
    fol_owned_point_t turned;
    CHECK(buf_mirror((fol_slice_point_t){ points, 2 }, &turned) == FOL_STATUS_OK);
    CHECK(turned.len == 2 && turned.ptr[1].x == 4 && turned.ptr[1].y == 3);
    CHECK(buf_free_point(turned) == FOL_STATUS_OK);
    fol_bool_t flags[] = { 0, 0, 1 };
    fol_bool_t any = 0;
    CHECK(buf_any((fol_slice_bool_t){ flags, 3 }, &any) == FOL_STATUS_OK && any == 1);
    CHECK(buf_any((fol_slice_bool_t){ flags, 2 }, &any) == FOL_STATUS_OK && any == 0);
    flags[1] = 7;
    CHECK(buf_any((fol_slice_bool_t){ flags, 3 }, &any) == FOL_STATUS_INVALID_ARGUMENT);

    /* An array inside a record. */
    fol_digest_t digest;
    uint8_t first = 0;
    CHECK(buf_digest((fol_slice_u8_t){ bytes, 4 }, &digest) == FOL_STATUS_OK);
    CHECK(memcmp(digest.bytes, bytes, 4) == 0 && digest.count == 4);
    CHECK(buf_first_byte(digest, &first) == FOL_STATUS_OK && first == 1);
    const int64_t wide[] = { 4, 99, 12 };
    int64_t longest = 0;
    CHECK(buf_longest((fol_slice_i64_t){ wide, 3 }, &longest) == FOL_STATUS_OK && longest == 99);

    /* The caller's own buffer: ask for the length, then fill it. */
    uint8_t hex[8];
    size_t length = 0;
    memset(hex, '?', sizeof hex);
    fol_slice_u8_t data = { bytes, 4 };
    CHECK(buf_hex_into(data, NULL, 0, &length) == FOL_STATUS_BUFFER_TOO_SMALL && length == 8);
    CHECK(buf_hex_into(data, hex, 7, &length) == FOL_STATUS_BUFFER_TOO_SMALL && hex[0] == '?');
    CHECK(buf_hex_into(data, hex, COUNT(hex), &length) == FOL_STATUS_OK && length == 8);
    CHECK(memcmp(hex, "010203fa", 8) == 0);
    CHECK(buf_hex_into(data, NULL, 8, &length) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(buf_hex_into(data, hex, 8, NULL) == FOL_STATUS_INVALID_ARGUMENT);
    double halves[3];
    int32_t reason = 0;
    CHECK(buf_halves_into((fol_slice_f64_t){ values, 3 }, halves, 3, &length, &reason) == FOL_STATUS_OK);
    CHECK(length == 3 && halves[2] == 3.0);
    double many[101] = { 0 };
    CHECK(buf_halves_into((fol_slice_f64_t){ many, 101 }, halves, 3, &length, &reason) == FOL_STATUS_REPORT);
    CHECK(reason == 7);
    puts("all buffer checks passed");
    return 0;
}
