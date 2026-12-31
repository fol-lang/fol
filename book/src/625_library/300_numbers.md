# Numbers

## `std::math` — arithmetic, transcendentals, bit ops, stats, and verified systems math

`std::math` is the single numeric module in `std`. It combines scalar helpers
and constants, float/trig/bit/checked/saturating/wrapping wrappers, basic
statistics, and the machine-checked systems math (`bits`, `rat`, `geom`).

Exported constants: `PI`, `E`, `TAU`, `SQRT_2`, `LN_2`, `LN_10`, and `INT_MAX`.

### Transcendentals, rounding, classification, and bit operations

<!-- fol: fragment -->
```fol
fun[exp] sin(x: flt): flt
fun[exp] cos(x: flt): flt
fun[exp] tan(x: flt): flt
fun[exp] asin(x: flt): flt
fun[exp] acos(x: flt): flt
fun[exp] atan(x: flt): flt
fun[exp] atan2(y: flt, x: flt): flt
fun[exp] sqrt(x: flt): flt
fun[exp] hypot(x: flt, y: flt): flt
fun[exp] exp(x: flt): flt
fun[exp] ln(x: flt): flt
fun[exp] log2(x: flt): flt
fun[exp] log10(x: flt): flt
fun[exp] abs_flt(x: flt): flt
fun[exp] floor(x: flt): int
fun[exp] ceil(x: flt): int
fun[exp] round(x: flt): int
fun[exp] floor_flt(x: flt): flt
fun[exp] ceil_flt(x: flt): flt
fun[exp] trunc_flt(x: flt): flt
fun[exp] rem_flt(x: flt, y: flt): flt
fun[exp] copysign(x: flt, y: flt): flt
fun[exp] mul_add(a: flt, b: flt, c: flt): flt
fun[exp] next_after(x: flt, y: flt): flt
fun[exp] flt_bits(x: flt): int
fun[exp] flt_from_bits(bits: int): flt
fun[exp] flt_to_int(x: flt): int
fun[exp] int_to_flt(x: int): flt
fun[exp] is_nan(x: flt): bol
fun[exp] is_inf(x: flt): bol
fun[exp] is_finite(x: flt): bol
fun[exp] round_to(value: flt, decimals: int): flt
fun[exp] degrees_to_radians(value: flt): flt
fun[exp] radians_to_degrees(value: flt): flt

fun[exp] abs_int(x: int): int
fun[exp] min_int(a: int, b: int): int
fun[exp] max_int(a: int, b: int): int
fun[exp] clz(x: int): int
fun[exp] ctz(x: int): int
fun[exp] pop_count(x: int): int
fun[exp] rotl(x: int, n: int): int
fun[exp] rotr(x: int, n: int): int
fun[exp] bit_not(x: int): int
fun[exp] bit_and(a: int, b: int): int
fun[exp] bit_or(a: int, b: int): int
fun[exp] bit_xor(a: int, b: int): int
fun[exp] shl(x: int, n: int): int
fun[exp] shr(x: int, n: int): int
fun[exp] ushr(x: int, n: int): int
fun[exp] ult(a: int, b: int): bol
fun[exp] checked_add(a: int, b: int): int
fun[exp] checked_sub(a: int, b: int): int
fun[exp] checked_mul(a: int, b: int): int
fun[exp] checked_div(a: int, b: int): int
fun[exp] saturating_add(a: int, b: int): int
fun[exp] saturating_sub(a: int, b: int): int
fun[exp] saturating_mul(a: int, b: int): int
fun[exp] wrapping_add(a: int, b: int): int
fun[exp] wrapping_sub(a: int, b: int): int
fun[exp] wrapping_mul(a: int, b: int): int
```

`round_to` gives the float nearest to the value rounded to so many decimals; a tie
goes away from zero, and fewer than 0 decimals count as 0. What counts is the value
as it is stored: `1.005` is held as a little less than its text, so two decimals give
`1.0`.

### Clamping, divisibility, overflow-reporting sums, and statistics

<!-- fol: fragment -->
```fol
typ[exp] Overflowed: rec = { value: int, overflowed: bol };

fun[exp] clamp_int(value: int, low: int, high: int): int
fun[exp] clamp_flt(value: flt, low: flt, high: flt): flt
fun[exp] sign_int(value: int): int
fun[exp] is_even(value: int): bol
fun[exp] is_odd(value: int): bol
fun[exp] gcd(left: int, right: int): int
fun[exp] lcm(left: int, right: int): int
fun[exp] pow_int(base: int, exponent: int): int
fun[exp] overflowing_add(left: int, right: int): Overflowed
fun[exp] overflowing_sub(left: int, right: int): Overflowed
fun[exp] mean(values[bor]: vec[flt]): flt
fun[exp] median(values[bor]: vec[flt]): flt
fun[exp] variance(values[bor]: vec[flt]): flt
fun[exp] stddev(values[bor]: vec[flt]): flt
```

The statistics of an empty vector are NaN.

Both clamps swap bounds given in reverse order so `clamp_int(5, 10, 2)` is `5`.
`gcd` takes absolute values and ships kernel-checked theorems (`clamp_int_in_range`,
`sign_int_range`, `gcd_nonneg`, `overflowing_add_returns`, and more).

### Verified systems math (alignment, rationals, discrete geometry)

<!-- fol: fragment -->
```fol
fun[exp] is_pow2(x: int): bol
fun[exp] align_down(x: int, align: int): int
fun[exp] align_up(x: int, align: int): int
fun[exp] div_ceil(a: int, b: int): int
fun[exp] ilog2(x: int): int
fun[exp] next_pow2(x: int): int
fun[exp] isqrt(n: int): int

typ[exp, inv = self.den > 0] Rat: rec = { var num: int; var den: int; };
fun[exp] rat_new(numerator: int, denominator: int): Rat
fun[exp] rat_reduce(r: Rat): Rat
fun[exp] rat_from_int(n: int): Rat
fun[exp] rat_neg(r: Rat): Rat
fun[exp] rat_add(a: Rat, b: Rat): Rat
fun[exp] rat_sub(a: Rat, b: Rat): Rat
fun[exp] rat_mul(a: Rat, b: Rat): Rat
fun[exp] rat_div(a: Rat, b: Rat): Rat
fun[exp] rat_eq(a: Rat, b: Rat): bol
fun[exp] rat_le(a: Rat, b: Rat): bol

typ[exp, inv = self.lo <= self.hi] Range: rec = { var lo: int; var hi: int; };
fun[exp] range_new(lo: int, hi: int): Range
fun[exp] range_len(r: Range): int
fun[exp] range_contains(r: Range, x: int): bol
fun[exp] range_clamp(r: Range, x: int): int
fun[exp] range_intersect(a: Range, b: Range): opt[Range]

typ[exp, inv = self.w >= 0 and self.h >= 0] Rect: rec = { var x: int; var y: int; var w: int; var h: int; };
fun[exp] rect_new(x: int, y: int, w: int, h: int): Rect
fun[exp] rect_area(r: Rect): int
fun[exp] rect_contains(r: Rect, px: int, py: int): bol
fun[exp] rect_intersect(a: Rect, b: Rect): opt[Rect]
fun[exp] rect_inset(r: Rect, dx: int, dy: int): Rect
```

## `std::rand` — seeded PRNG, distributions, and OS randomness

`std::rand` provides both a deterministic xorshift64\* PRNG (with generic
`shuffle`, `choice`, and `sample`, plus `next_bool`, `next_flt`, and
`next_normal`) and named wrappers over the OS cryptographic RNG (`os_int`,
`os_flt`, `os_bytes`).

<!-- fol: fragment -->
```fol
typ[exp] Rng: rec = { state: int };
typ[exp] Draw: rec = { rng: Rng, value: int };
typ[exp] DrawBool: rec = { rng: Rng, value: bol };
typ[exp] DrawFlt: rec = { rng: Rng, value: flt };
typ[exp] DrawItem(T): rec = { rng: Rng, value: T };
typ[exp] DrawList(T): rec = { rng: Rng, values: vec[T] };

fun[exp] seeded(seed: int): Rng
pro[exp] from_os(): Rng
pro[exp] os_int(low: int, high: int): int
pro[exp] os_flt(): flt
pro[exp] os_bytes(count: int): vec[u8]
fun[exp] next(rng: Rng): Draw
fun[exp] next_range(rng: Rng, low: int, high: int): Draw
fun[exp] next_bool(rng: Rng): DrawBool
fun[exp] next_flt(rng: Rng): DrawFlt
fun[exp] next_normal(rng: Rng, mean: flt, stddev: flt): DrawFlt
fun[exp] shuffle(T: clone)(rng: Rng, values: vec[T]): DrawList[T]
fun[exp] choice(T: clone)(rng: Rng, values[bor]: vec[T], fallback: T): DrawItem[T]
fun[exp] sample(T: clone)(rng: Rng, values[bor]: vec[T], count: int): DrawList[T]
```

Because the PRNG routines are pure, each returns the advanced generator
alongside the drawn value:

```fol
var[mut] rng: std::rand::Rng = std::rand::seeded(2024);
var roll: std::rand::Draw = std::rand::next_range(rng, 1, 7);
rng = roll.rng;
// roll.value is the die
```

`next_range` is half-open and uses rejection sampling so no value is favoured.
`next_normal` uses the Box-Muller transform. xorshift64\* is repeatable and not
cryptographic; use `os_bytes` / `os_int` when unpredictability matters.
