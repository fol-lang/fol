// Calls pairs of routines on the same generated arguments and compares what
// they return and change. Values are printed as hexadecimal bits.
#include <stddef.h>
#include <stdint.h>

int printf(const char *, ...);
int fflush(void *);
int memcmp(const void *, const void *, size_t);
void *memcpy(void *, const void *, size_t);

unsigned char __fol_driver_init(void *);
void *__fol_driver_alloc(uint64_t, uint64_t);
void __fol_driver_free(void *, uint64_t, uint64_t);

enum type { I8, I16, I32, I64, I128, U8, U16, U32, U64, U128, F32, F64, BOOL };
static const size_t size_of[] = {1, 2, 4, 8, 16, 1, 2, 4, 8, 16, 4, 8, 1};

enum kind { SCALAR, LENGTH, VECTOR, LENT_VECTOR, ARRAY, LENT_ARRAY };

// `count` is the length of an array, or the parameter that a LENGTH measures.
// `at` holds the places in the frames of the two routines.
struct param {
    enum kind kind;
    enum type type;
    int mutable;
    size_t count;
    size_t at[2];
};

struct routine {
    unsigned char (*call[2])(void *);
    size_t frame_size[2];
    const struct param *params;
    size_t param_count;
    int returns;
    enum type result;
    size_t result_at[2];
};

union value {
    int8_t i8;
    int16_t i16;
    int32_t i32;
    int64_t i64;
    __int128 i128;
    uint8_t u8;
    uint16_t u16;
    uint32_t u32;
    uint64_t u64;
    unsigned __int128 u128;
    float f32;
    double f64;
};

struct vector {
    unsigned char *items;
    uint64_t length;
    uint64_t capacity;
};

struct argument {
    union value scalar;
    struct vector original;
    struct vector lent[2];
};

static uint64_t state;

static uint64_t next(void) {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    return state;
}

#define COUNT(list) (sizeof(list) / sizeof *(list))
#define PICK(field, otherwise, ...)                                            \
    do {                                                                       \
        const __typeof__(result.field) edges[] = {__VA_ARGS__};                \
        if (sample < COUNT(edges))                                             \
            result.field = edges[sample];                                      \
        else                                                                   \
            result.field = (otherwise);                                        \
    } while (0)

static int64_t narrowed(size_t sample) {
    int64_t random = (int64_t)next();
    return sample % 2 == 0 ? random % 10000 : random;
}

static union value scalar(enum type type, size_t sample) {
    const __int128 largest = (__int128)(~(unsigned __int128)0 >> 1);
    union value result = {.u128 = 0};
    switch (type) {
    case I8: PICK(i8, (int8_t)next(), 0, 1, -1, INT8_MIN, INT8_MAX, INT8_MIN + 1, INT8_MAX - 1); break;
    case I16: PICK(i16, (int16_t)next(), 0, 1, -1, INT16_MIN, INT16_MAX, INT16_MIN + 1, INT16_MAX - 1); break;
    case I32: PICK(i32, (int32_t)next(), 0, 1, -1, INT32_MIN, INT32_MAX, INT32_MIN + 1, INT32_MAX - 1, 16, 32); break;
    case I64:
        PICK(i64, narrowed(sample), 0, 1, -1, 2, -2, 7, 16, 32, 64, 127, -128, INT64_MAX, INT64_MIN, INT64_MAX - 1,
             INT64_MIN + 1);
        break;
    case I128: PICK(i128, next(), 0, 1, -1, -largest - 1, largest); break;
    case U8: PICK(u8, (uint8_t)next(), 0, 1, 0x1f, 0x20, 0x7e, 0x7f, 0xff); break;
    case U16: PICK(u16, (uint16_t)next(), 0, 1, UINT16_MAX); break;
    case U32: PICK(u32, (uint32_t)next(), 0, 1, UINT32_MAX); break;
    case U64: PICK(u64, next(), 0, 1, 16, 32, 64, UINT64_MAX, UINT64_MAX - 1); break;
    case U128: PICK(u128, next(), 0, 1, ~(unsigned __int128)0); break;
    case F32:
        PICK(f32, (float)((int32_t)next() % 10000) / 16.0f, 0.0f, -0.0f, 1.0f, -1.0f, 0.5f, -2.25f, __builtin_inff(),
             -__builtin_inff(), __builtin_nanf(""));
        break;
    case F64:
        PICK(f64, (double)((int64_t)next() % 10000) / 16.0, 0.0, -0.0, 1.0, -1.0, 0.5, -2.25, __builtin_inf(),
             -__builtin_inf(), __builtin_nan(""));
        break;
    case BOOL: result.u8 = sample < 2 ? sample == 1 : next() & 1; break;
    }
    return result;
}

static union value item(enum type type) {
    union value result = {.u128 = 0};
    switch (type) {
    case U8: result.u8 = (next() & 3) == 0 ? (uint8_t)next() : 0x20 + (uint8_t)(next() % 95); break;
    case I64: result.i64 = (int64_t)next() % 1000; break;
    case F32: result.f32 = (float)((int32_t)next() % 256) / 4.0f; break;
    case F64: result.f64 = (double)((int64_t)next() % 256) / 4.0; break;
    case BOOL: result.u8 = next() & 1; break;
    default: result.u128 = next(); break;
    }
    return result;
}

static struct vector vector(size_t length, size_t size) {
    return (struct vector){__fol_driver_alloc(length * size, size), length, length};
}

static struct vector copy(const struct vector *from, size_t size) {
    struct vector result = vector(from->length, size);
    memcpy(result.items, from->items, from->length * size);
    return result;
}

static void release(struct vector *vector, size_t size) {
    if (vector->items)
        __fol_driver_free(vector->items, vector->capacity * size, size);
    *vector = (struct vector){0, 0, 0};
}

static int equal(enum type type, const unsigned char *left, const unsigned char *right) {
    union value a = {.u128 = 0}, b = {.u128 = 0};
    memcpy(&a, left, size_of[type]);
    memcpy(&b, right, size_of[type]);
    if (type == F32)
        return a.f32 == b.f32 || (a.f32 != a.f32 && b.f32 != b.f32);
    if (type == F64)
        return a.f64 == b.f64 || (a.f64 != a.f64 && b.f64 != b.f64);
    return a.u128 == b.u128;
}

static int equal_items(enum type type, const struct vector *left, const struct vector *right) {
    if (left->length != right->length)
        return 0;
    for (size_t at = 0; at < left->length * size_of[type]; at += size_of[type])
        if (!equal(type, left->items + at, right->items + at))
            return 0;
    return 1;
}

static void print_bits(enum type type, const unsigned char *from) {
    union value value = {.u128 = 0};
    memcpy(&value, from, size_of[type]);
    printf("%016llx%016llx", (unsigned long long)(value.u128 >> 64), (unsigned long long)value.u128);
}

static void generate(const struct param *param, size_t sample, struct argument *arguments, struct argument *into) {
    static const size_t lengths[] = {0, 1, 2, 7, 8, 15, 16, 17, 31, 32, 33, 63, 64, 65};
    size_t length = param->count;
    switch (param->kind) {
    case SCALAR: into->scalar = scalar(param->type, sample); return;
    case LENGTH: into->scalar.u128 = arguments[param->count].original.length; return;
    case VECTOR: length = sample < COUNT(lengths) ? lengths[sample] : next() % 65; break;
    case LENT_VECTOR: length = sample < COUNT(lengths) ? lengths[sample] : next() % 129; break;
    default: break;
    }
    size_t size = size_of[param->type];
    into->original = vector(length, size);
    for (size_t index = 0; index < length; index++) {
        union value value = item(param->type);
        memcpy(into->original.items + index * size, &value, size);
    }
}

// Puts an argument into the frame of one of the routines. A vector passed by
// value belongs to the routine from then on.
static void pass(const struct param *param, struct argument *argument, int side, unsigned char *frame) {
    size_t size = size_of[param->type];
    void *address = &argument->lent[side];
    struct vector owned;
    frame += param->at[side];
    switch (param->kind) {
    case SCALAR:
    case LENGTH: memcpy(frame, &argument->scalar, size); break;
    case VECTOR:
        owned = copy(&argument->original, size);
        memcpy(frame, &owned, sizeof owned);
        break;
    case ARRAY: memcpy(frame, argument->original.items, argument->original.length * size); break;
    case LENT_VECTOR:
    case LENT_ARRAY:
        argument->lent[side] = copy(&argument->original, size);
        if (param->kind == LENT_ARRAY)
            address = argument->lent[side].items;
        memcpy(frame, &address, sizeof address);
        break;
    }
}

static int run_side(const struct routine *routine, int side, struct argument *arguments, unsigned char *frame) {
    for (size_t index = 0; index < routine->param_count; index++)
        pass(&routine->params[index], &arguments[index], side, frame);
    return routine->call[side](frame);
}

static void report(size_t number, const struct routine *routine, size_t sample, int returned,
                   const struct argument *arguments, unsigned char *const frames[2]) {
    printf("FAIL\t%zu\t%zu\t", number, sample);
    for (int side = 0; side < 2; side++) {
        if (side == 0 && !returned)
            printf("fault");
        else if (routine->returns)
            print_bits(routine->result, frames[side] + routine->result_at[side]);
        else
            printf("none");
        printf("\t");
    }
    for (size_t index = 0; index < routine->param_count; index++) {
        const struct param *param = &routine->params[index];
        const struct vector *original = &arguments[index].original;
        printf(index ? " " : "");
        if (param->kind == SCALAR || param->kind == LENGTH)
            print_bits(param->type, (const unsigned char *)&arguments[index].scalar);
        else if (param->kind == VECTOR || param->kind == LENT_VECTOR)
            printf("%zu", (size_t)original->length);
        else
            for (size_t at = 0; at < original->length; at++) {
                printf(at ? "," : "");
                print_bits(param->type, original->items + at * size_of[param->type]);
            }
    }
    printf("\n");
}

static int compare(size_t number, const struct routine *routine, size_t samples) {
    unsigned char *frames[2];
    for (int side = 0; side < 2; side++)
        frames[side] = __fol_driver_alloc(routine->frame_size[side], 16);
    struct argument *arguments = __fol_driver_alloc((routine->param_count + 1) * sizeof *arguments, 16);
    size_t tested = 0, skipped = 0;
    int same = 1;
    for (size_t sample = 0; same && sample < samples; sample++) {
        for (size_t index = 0; index < routine->param_count; index++) {
            arguments[index] = (struct argument){.scalar = {.u128 = 0}};
            generate(&routine->params[index], sample, arguments, &arguments[index]);
        }
        if (run_side(routine, 1, arguments, frames[1])) {
            int returned = run_side(routine, 0, arguments, frames[0]);
            same = returned && (!routine->returns || equal(routine->result, frames[0] + routine->result_at[0],
                                                           frames[1] + routine->result_at[1]));
            for (size_t index = 0; index < routine->param_count; index++)
                if (routine->params[index].mutable)
                    same = same && equal_items(routine->params[index].type, &arguments[index].lent[0],
                                               &arguments[index].lent[1]);
            tested++;
            if (!same)
                report(number, routine, sample, returned, arguments, frames);
        } else {
            skipped++;
        }
        for (size_t index = 0; index < routine->param_count; index++) {
            size_t size = size_of[routine->params[index].type];
            release(&arguments[index].original, size);
            release(&arguments[index].lent[0], size);
            release(&arguments[index].lent[1], size);
        }
    }
    if (same)
        printf("PASS\t%zu\t%zu\t%zu\n", number, tested, skipped);
    fflush(0);
    return same;
}

static int compare_all(const struct routine *routines, size_t count, size_t samples, uint64_t seed) {
    int same = 1;
    state = seed ? seed : 0x9e3779b97f4a7c15;
    if (!__fol_driver_init(0)) {
        printf("INIT\n");
        return 2;
    }
    for (size_t number = 0; number < count; number++)
        same &= compare(number, &routines[number], samples);
    return !same;
}
