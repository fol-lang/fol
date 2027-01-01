/* The host fixed these signatures. The plugin's header is included after them,
 * so the C compiler refuses a plugin that differs. */
#include <stdint.h>

int8_t plugin_lowest(void);
uint16_t plugin_highest(void);
float plugin_quieter(float sample);
int32_t plugin_ratio(int32_t value, int32_t divisor);

#include "v4_c_export_direct.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(condition)                                     \
    do {                                                     \
        if (!(condition)) {                                  \
            printf("failed at line %d: %s\n", __LINE__, #condition); \
            return 1;                                        \
        }                                                    \
    } while (0)

static int32_t twice(void *context, int32_t index) {
    *(int32_t *)context += 1;
    return index * 2;
}

/* Each ends the process: a panic, a missing address, a released handle. */
static int end(const char *how) {
    if (strcmp(how, "panic") == 0) {
        plugin_ratio(1, 0);
    } else if (strcmp(how, "nothing") == 0) {
        plugin_init(NULL);
    } else {
        fol_voice_t *voice = plugin_voice_open("again");
        plugin_voice_close(voice);
        plugin_voice_close(voice);
    }
    return 0;
}

/* Whether this program ends early when it is run with an argument. */
static int ends(const char *program, const char *how) {
    char command[1024];
    snprintf(command, sizeof command, "%s %s", program, how);
    fflush(NULL);
    return system(command) != 0;
}

int main(int count, char **arguments) {
    if (count > 1) {
        return end(arguments[1]);
    }
    const char *self = arguments[0];
    const fol_config_t config = { 48000, 0.5f }, wrong = { 0, 0 };
    CHECK(plugin_init(&config) == 48000 && plugin_init(&wrong) == -1);
    CHECK(plugin_quieter(3.0f) == 1.5f);
    int low = plugin_lowest(), high = plugin_highest();
    CHECK(low == -128 && high == 65535);
    CHECK(plugin_ready(1) == 1 && plugin_ready(0) == 0);

    /* Results in float registers, in one of each kind, and in memory. */
    fol_point_t middle = plugin_middle((fol_point_t){ 0, 2 }, (fol_point_t){ 4, 4 });
    CHECK(middle.x == 2 && middle.y == 3);
    fol_tagged_t tagged = plugin_tagged(INT64_MIN, 0.25);
    CHECK(tagged.id == INT64_MIN && tagged.weight == 0.25);
    fol_matrix_t matrix = plugin_matrix(1, 2, 3, 4, 5, 6);
    for (int64_t index = 0; index < 6; index++) {
        CHECK(matrix.cells[index] == index + 1);
    }

    fol_opt_i32_t half = plugin_half(-8), none = plugin_half(7);
    CHECK(half.has_value && half.value == -4 && !none.has_value);
    fol_owned_str_t title = plugin_title();
    CHECK(strcmp((const char *)title.ptr, "fol voice") == 0);
    CHECK(plugin_free_str(title) == FOL_STATUS_OK);
    plugin_nudge(&middle);
    CHECK(middle.x == 3);
    int32_t calls = 0;
    CHECK(plugin_sum(4, twice, &calls) == 12 && calls == 4);

    fol_voice_t *voice = plugin_voice_open("lead");
    CHECK(voice != NULL && plugin_voice_open("") == NULL);
    CHECK(plugin_voice_step(voice) == 1 && plugin_voice_step(voice) == 2);
    plugin_voice_close(voice);

    CHECK(plugin_ratio(9, 3) == 3);
    CHECK(ends(self, "panic") && ends(self, "nothing") && ends(self, "twice"));
    puts("all direct checks passed");
    return 0;
}
