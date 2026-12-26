#include "steps.h"

/* Startup, the memory routines and semihosting that a firmware supplies. */
extern uint32_t _bss_start[], _bss_end[], _stack[];

static int32_t semihost(int32_t operation, const void *argument) {
    register int32_t r0 __asm__("r0") = operation;
    register const void *r1 __asm__("r1") = argument;
    __asm__ volatile("bkpt 0xab" : "+r"(r0) : "r"(r1) : "memory");
    return r0;
}

static void say(const char *text) { semihost(4, text); }

static void finish(const char *text) {
    say(text);
    semihost(0x18, (const void *)0x20026);
    for (;;) {
    }
}

void *memcpy(void *to, const void *from, size_t count) {
    uint8_t *out = to;
    const uint8_t *in = from;
    while (count--) *out++ = *in++;
    return to;
}

void *memset(void *to, int value, size_t count) {
    uint8_t *out = to;
    while (count--) *out++ = (uint8_t)value;
    return to;
}

static void failed(const char *condition) {
    say("FAILED ");
    finish(condition);
}

#define CHECK(condition) \
    do { \
        if (!(condition)) failed(#condition "\n"); \
    } while (0)

static uint64_t bits(double value) {
    union { double value; uint64_t bits; } view = { value };
    return view.bits;
}

static uint32_t short_bits(float value) {
    union { float value; uint32_t bits; } view = { value };
    return view.bits;
}

static void exports(void) {
    uint32_t next = 5;
    uint8_t code = 6;
    CHECK(fol_step(41, &next, &code) == FOL_STATUS_OK && next == 42 && code == 6);
    CHECK(fol_step(0, &next, &code) == FOL_STATUS_REPORT && next == 42 && code == 7);
    CHECK(fol_step(1, 0, &code) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(fol_step(1, &next, 0) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(fol_step(1, (uint32_t *)((uint8_t *)&next + 2), &code) == FOL_STATUS_INVALID_ARGUMENT);

    fol_bool_t answer = 9;
    CHECK(fol_flags(1, 'x', 1, &answer) == 0 && answer == 1);
    CHECK(fol_flags(1, 0x10ffff, 1, &answer) == 0 && answer == 0);
    CHECK(fol_flags(2, 'x', 1, &answer) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(fol_flags(1, 'x', 255, &answer) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(fol_flags(1, 0xd800, 1, &answer) == FOL_STATUS_INVALID_ARGUMENT);
    CHECK(fol_flags(1, 0x110000, 1, &answer) == FOL_STATUS_INVALID_ARGUMENT);

    int64_t long_value = 0;
    CHECK(fol_mix(-5, 65535, -1234567890123, 255, -7, UINT64_MAX, &long_value) == 0);
    CHECK(long_value == -3703703538078);
    double scaled = 0;
    CHECK(fol_scale(1.0f, 3.25, 4, &scaled) == 0 && bits(scaled) == 0x401b800000000000);

    fol_point_t p = { -300, 200, 1000000 };
    fol_wide_t w = { 7, -99999999999, 1.25f, 1 };
    fol_nest_t n;
    CHECK(fol_turn(250, w, p, &n) == 0);
    CHECK(n.p.x == -300 && n.p.y == 200 && n.p.z == 1000000 && n.last == 250);
    CHECK(n.w.a == 7 && n.w.b == -99999999999 && n.w.d == 1);
    CHECK(short_bits(n.w.c) == 0x3fa00000);
    w.d = 3;
    CHECK(fol_turn(250, w, p, &n) == FOL_STATUS_INVALID_ARGUMENT);
    w.d = 0;
    CHECK(fol_pick(w, 1, &long_value, &p) == 0 && long_value == -99999999999);
    CHECK(fol_pick(w, 9, &long_value, &p) == 1 && p.x == 3 && p.y == 4 && p.z == 5);
}

static void devices(void) {
    int64_t long_value = 0;
    int32_t value = 0, code = 0;
    CHECK(fol_device_scalars(-100, -5000000000, &long_value) == 0);
    CHECK(long_value == 100000000LL - 100 - 10000000000 + 196605 + 4294967295);
    CHECK(fol_divide(91, 7, &value, &code) == 0 && value == 13);
    CHECK(fol_divide(100, 7, &value, &code) == 0 && value == 14);
    CHECK(fol_divide(91, 0, &value, &code) == 1 && code == 1000);
    CHECK(fol_divide(91, -3, &value, &code) == 1 && code == 1000);
    for (int32_t id = 3; id < 9; id++)
        CHECK(fol_life(id, &long_value) == 0 && long_value == 5000000001000 + (uint8_t)(id + 250) + id);
    CHECK(fol_try_life(8, &value, &code) == 0 && value == 8);
    CHECK(fol_try_life(-8, &value, &code) == 1 && code == 55);
    CHECK(fol_nested(5, 250, &value) == 0 && value == 1585);
    for (int32_t base = 0; base < 9; base++)
        CHECK(fol_kept(base, &value) == 0 && value == base + 1 + base * 300 + (base + 5) * 100000);
    for (int round = 0; round < 3; round++) CHECK(fol_pile(4, &value) == 0 && value == 104);
    int16_t sample = 0;
    CHECK(fol_sample(0, &sample) == 0 && sample == -5);
    CHECK(fol_sample(2, &sample) == 0 && sample == 32767);
    int64_t reason = 0;
    CHECK(fol_count(1, &value, &reason) == 0 && value == 2);
    CHECK(fol_count(2, &value, &reason) == 1 && reason == 9);
    CHECK(fol_count(-1, &value, &reason) == 1 && reason == 9);
}

static void on_fault(void) { finish("FAULT\n"); }

static void start(void) {
    for (uint32_t *word = _bss_start; word < _bss_end; word++) *word = 0;
    exports();
    devices();
    say("checks passed\n");
    int32_t value = 0;
#ifdef OVERFLOW
    fol_limit_minus(INT32_MIN, &value);
#elif defined(FAR_SAMPLE)
    int16_t sample = (int16_t)value;
    fol_sample(4294967296, &sample);
#else
    fol_late_signal(1, &value);
#endif
    finish("no fault\n");
}

__attribute__((section(".vectors"), used)) void *const vectors[] = {
    _stack, start, on_fault, on_fault, on_fault, on_fault, on_fault,
};
