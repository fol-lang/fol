# Proofs

> **Implemented.** `fol code check` and `fol code build`
> check every theorem of a package and its dependencies with a kernel that
> implements Lean 4's type theory. Every proof in this chapter is checked by
> the book audit.

FOL has a prover in the style of Lean. Propositions are types, proofs are terms,
tactics build terms, and a small kernel checks every term. `fol code check`
rejects a program whose proofs do not check and prints the goal that is left.
Proofs, propositions, and proof-only definitions are erased before lowering, so
they cost nothing at run time: a program compiles to byte-identical code with and
without them.

## Three modes

| Mode | Declarations | Reaches the backend | May call |
|---|---|---|---|
| exec | `fun`, `pro`, `log`, `typ`, `var`, `con` | yes | exec only |
| ghost | `fun[gho]`, `typ[gho]`, `log[gho]` | no | ghost, and reflectable exec `fun` |
| proof | `thm` | no | ghost, and exec `fun` (reflected) |

Executable code that names a ghost or proof declaration is error V1001. Ghost
and proof declarations are never compiled; they exist for the checker alone.

## Declarations

A ghost type with constructor fields is an inductive type, and it may be
recursive because it has no memory layout. A ghost `fun` is total and
expression-bodied; recursion on a constructor field is structural, and any
other recursion takes a measure, `fun[gho, dec = m]`. A ghost `log` is an
inductive predicate whose clauses are its constructors, named by `label =>`.

```fol
typ[gho] lst(T): ent = {
    con nil;
    con cons(head: T, tail: lst[T]);
};

fun[gho] len(T)(xs: lst[T]): nat = when(xs) {
    is nil -> 0;
    is cons(_, tail) -> len(tail) + 1;
};

log[gho] even(n: nat) = {
    zero => n == 0;
    step => exi k: nat, n == k + 2 and even(k);
};
```

A theorem states a proposition and proves it:

```fol
thm[exp] even_four: even(4) = prf {
    app even::step;
    app even::step;
    app even::zero;
};
```

Its generic parameters and value parameters are universally quantified. `prp`
is the sort of propositions, `nat` the unbounded naturals, and `big` the
unbounded integers; all three exist only in proofs. `thm[axm]` states a
proposition without proof; it is the only way to skip one, and `fol code check`
reports every theorem that rests on it.

A ghost body names other declarations by path, the prelude's included, as a
theorem statement does; a path that nothing declares is V1007:

```fol
fun[gho] magnitude(x: big): nat = big::nat_abs(x);

thm magnitude_neg: magnitude(-3) == 3 = prf { evl; };
```

## Propositions

Propositions reuse the expression grammar and add three looser levels on top:

| Level, loosest first | Form | Associativity |
|---|---|---|
| binder | `all x: T, P` and `exi x: T, P` | the body extends as far right as possible |
| iff | `P <-> Q` | none |
| implication | `P -> Q` | right |
| the expression ladder | `or`, `xor`, `and`, `not`, comparisons, arithmetic | as today |

In a proposition `==` is equality at any type and `!=` its negation. Source is
ASCII only; editors may render `all` as ∀, `exi` as ∃, and `->` as →.

## Tactics

A proof block `prf { ... }` is a list of tactic statements. Every tactic has
one shape, a name followed by optional options and arguments, and the names are
looked up in a registry rather than reserved, so `app`, `fix`, and `gen` stay
ordinary identifiers outside `prf`.

```fol
thm[exp] zero_add(n: nat): 0 + n == n = prf {
    ind n {
        is zero -> rfl;
        is succ(k, ih) -> { rew nat::add_succ, ih; };
    };
};

thm[exp] and_swap(p, q: prp): p and q -> q and p = prf {
    fix h;
    cas h { is intro(hp, hq) -> { ctr; qed hq; qed hp; }; };
};
```

In `ind` arms the hypothesis comes after the constructor fields. An argument
can also bind a name: `hav h: P = t` adds the proof `t` of `P` as `h`, `hav h: P`
opens `P` as a new goal first, `gen x = e` names a term, and
`ind h, odd = fun(n: big): prp => ...` gives the motive of another member of a
mutual block (see Logicals in proofs).

```fol
thm[exp] modus(p, q: prp): p -> (p -> q) -> q = prf {
    fix hp, hpq;
    hav hq: q = hpq(hp);
    qed hq;
};
```

The set is three-letter throughout: `fix` (intro), `qed` (exact), `app`
(apply), `rfl`, `rew` (rewrite), `unf` (unfold), `cas` (cases), `ind`
(induction), `ctr` (constructor), `lft`, `rgt`, `wit` (exists), `hav` (have),
`shw` (show), `exf` (exfalso), `abs` (contradiction), `asm` (assumption), `trv`,
`spc`, `gen`, `rvt`, `spl`, `admit` (temporary proof hole, tracked as the
explicit axiom `Proof::admit` and rejected under `--deny-admit` or `--release`),
and the automation tier `aut` (all of the others in turn, and equality
reasoning), `smp` (simp), `lia` (linear arithmetic over `nat`,
`big`, and `int`, reporting concrete counterexample witnesses on false goals),
`ring` (polynomial equalities and nonlinear monotonicity over `nat`, `big`, and
fixed-width integers), `bv` (bitwise operations and bit-width bounds), `evl`
(decide), and `clc` (calc).

`aut` is the one to try first. It introduces the premises, splits a conjunction,
and closes each part with whichever procedure can. It also knows that equal
arguments give equal results, that a property of a value holds for an equal
value, and that two variants of an `ent` differ, and it hands these equations to
`lia`. When it cannot close a goal it prints what is left. Contracts and loop
invariants are proved in the same way.

```fol
thm same_result(f: {fun (x: big): big}; a, b: big): a == b -> f(a) == f(b) = prf { aut; };

thm moved_bound(f: {fun (x: big): big}; a, b: big): a == b -> f(a) <= 3 -> f(b) < 5 = prf { aut; };

thm two_kinds(x, y: int):
    x < y -> x + 1 <= y and (x + 1) * (x + 1) == x * x + 2 * x + 1 = prf { aut; };
```

```fol
thm sq_expand(x, y: int): (x + y) * (x + y) == x * x + 2 * x * y + y * y = prf {
    ring;
};

fun mask_nibble(x: int): int = {
    return .bit_and(x, 15);
};

thm byte_mask(x: int): 0 <= mask_nibble(x) and mask_nibble(x) <= 15 = prf {
    unf mask_nibble;
    bv;
};
```

`lia` reasons over the integers, not only over the rationals. Before and during
its elimination it divides each constraint by the gcd of its coefficients and
rounds the constant toward feasibility, so an equality whose constant the gcd
does not divide is refuted at once, and parity and divisibility facts are in
reach:

```fol
thm no_half(n: nat): n + n != 1 = prf { lia; };

thm third(x: int): 3 * x == 6 -> x == 2 = prf { lia; };
```

It does not split on the values a variable can take, as the Omega test's dark
and grey shadows do. A system with no integer solution that only such a split
shows is out of reach: `27 <= 11 * x + 13 * y`, `11 * x + 13 * y <= 45`,
`9 * y <= 7 * x + 10`, and `7 * x <= 9 * y + 4` over `nat`.

### Calculation chains

`clc` proves a goal from a chain of steps `a R1 b, b R2 c, ..., y Rn z`, each
relation one of `==`, `<=`, and `<` over `nat`, `big`, or `int`, where every
step starts where the one before it ends. The steps compose by transitivity: the
chain is `<` when any step is, `<=` when any step is an order, and `==`
otherwise. A goal the chain implies without spelling it, such as `a <= z` from
a `<` chain, is closed by `lia` from the chain. Each step is justified by the
first of `rfl`, `asm`, `lia`, and `smp` that closes it:

```fol
thm le_chain(a, b, c, d: nat): a <= b -> b <= c -> c < d -> a < d = prf {
    fix hab, hbc, hcd;
    clc a <= b, b <= c, c < d;
};

thm int_chain(x, y: int): x <= y -> x < y + 2 = prf {
    fix h;
    clc x <= y, y < y + 2;
};
```

An arm names a step by its number, from 1, and justifies it with its own
tactics; the other steps stay automatic:

```fol
thm by_steps(a, b, c: nat): a == b -> b <= c -> a <= c = prf {
    fix hab, hbc;
    clc a == b, b <= c {
        is 1 -> qed hab;
        is 2 -> { qed hbc; };
    };
};
```

A step that nothing justifies is V1004 at that step, with its goal:

```text
tactic `clc` failed in `gap`: no tactic among `rfl`, `asm`, `lia`, and `smp`
proves the step `b <= c`; justify it with an arm `is <step> -> { ... };`
    a, b, c: nat
    hab: a <= b
    |- b <= c
```

## Theorems about exec code

A theorem may name an exec `fun`. The checker reflects it from the same lowered
code the backend compiles, so the proof is about the program that ships. A call
has three outcomes: it returns, it reports an error, or it breaks (overflow,
division by zero, an index out of bounds, `assert`, `panic`). An atomic
proposition over calls says every call returns and the relation holds of the
results; `.ret(f(x))`, `.brk(f(x))`, and `.rpt(f(x), e)` state an outcome
directly.

```fol
fun[exp] half_sum(a, b: int): int = {
    return (a + b) / 2;
};

thm half_sum_breaks: .brk(half_sum(9223372036854775807, 1)) = prf { evl; };

thm half_sum_le(a, b: int): 0 <= a and a <= b and b <= 1000000 -> half_sum(a, b) <= b = prf {
    fix h;
    unf half_sum;
    lia;
};
```

The upper bound on `b` is needed: without it `a + b` can overflow, and
`half_sum` breaks instead of returning. In a proposition, arithmetic on `int` is
exact; only the reflected exec code is checked.

A `loop` in a reflected routine needs a termination measure into `nat` that
falls on every iteration, written `loop[dec = m]`. The measure is proof-only and
erased like every ghost; `lia` proves that it falls when the routine is
reflected, and the error shows the goal when it cannot.

```fol
fun[exp] count_up(n: int): int = {
    var[mut] i: int = 0;
    loop[dec = big::nat_abs(n - i)](i < n) {
        i = i + 1;
    };
    return i;
};

thm count_three: count_up(3) == 3 = prf { evl; };
```

A reflected loop is also named in proofs, after the first variable in its measure
that the loop changes: `count_up::loop_i`. A second loop over a variable of the
same name is `loop_i_2`. Loops that are added or removed elsewhere in the routine
do not change the name. So a property
of every input is proven by induction over the loop. The showcase
`test/apps/showcases/proven_nums` proves this way that `std::math::clamp_int`
stays in range, that `std::math::sign_int` matches the sign, and that
`std::math::gcd` is never negative when its inputs' `.abs` fit.

A routine that cannot be reflected (a `pro`, an effect, `flt`, an unmeasured
recursive `fun`, or a loop without a measure) is error V1003 when a theorem
names it. Direct recursion is reflected when given a decreasing measure into
`nat` via `fun[dec = m]`. Free generic routines and receiver routines are
reflected alike, with receiver `self` as the first parameter, so `x.m(y)` in a
proposition is the routine `T::m` of `x`'s type `T`.

Reflected values are `bol`, every integer width, `chr`, `str`, records, tagged
unions (`ent` with `when`), `opt`, `err`, ownership and borrow parameters
(`[own]`, `[bor]`, `[mut, bor]`), and `vec`, `arr`, and `seq`, which are lists
(including in-place `.push`, `.pop`, and index mutation on `vec`). A width's
value is a `big` with the width's range as hypotheses, and its arithmetic breaks
outside that range: `i8` from `-128` to `127`, `u64` from `0` to
`18446744073709551615`, and `int[arch]` and `int[uarch]` at the selected
target's pointer width (32 bits on 32-bit targets such as `thumbv7em-none-eabi`,
and 64 bits on all others, `wasm32` included). Bitwise intrinsics (`.bit_and`, `.bit_or`, `.bit_xor`,
`.bit_not`, `.shl`, `.shr`), wrapping arithmetic (`.wrapping_add`,
`.wrapping_sub`, `.wrapping_mul`), saturating arithmetic (`.saturating_add`,
`.saturating_sub`), `.widen`, and `.narrow` all reflect. In a proposition,
arithmetic on every width is exact.

## Contracts and invariants

Executable declarations can carry inline proof obligations checked by the same
kernel and erased completely from the compiled program:

- `fun[req = P, ens = Q]` states a precondition `P` and postcondition `Q` (with
  `res` naming the return value). Callers reuse the proven contract modularly
  without unfolding the callee.
- `loop[dec = m, inv = P]` proves loop invariant `P` alongside termination
  measure `m` by strong induction over `m`, without writing a separate theorem
  over the loop.
- `typ[inv = P]` states a type invariant `P` over a record's `self` fields,
  enforced whenever a value of that type is constructed and assumed whenever
  one is received.

```fol
fun[req = 0 <= x and x <= 1000, ens = res >= x] bump_checked(x: int): int = {
    return x + 1;
};

fun[req = 0 <= n and n <= 1000, ens = res == n] count_with_inv(n: int): int = {
    var[mut] i: int = 0;
    loop[dec = big::nat_abs(n - i), inv = 0 <= i and i <= n](i < n) {
        i = i + 1;
    };
    return i;
};

typ[inv = self.lo <= self.hi] BoundRange: rec = {
    var lo: int;
    var hi: int;
};

fun[req = a <= b, ens = true] make_bound_range(a, b: int): BoundRange = {
    return { lo = a, hi = b };
};
```

A routine changes a value of its caller through a `[mut, bor]` parameter, so
`ens` has two values to speak of: `c.old` is the value at the entry and `c.new`
the one at the exit. The bare name is an error there. In `req` the name is the
value at the entry. A loop invariant uses the bare name for the value at each
turn, and `c.old` for the one at the entry of the routine.

```fol
typ Counter: rec = {
    var hits: int;
    var limit: int;
};

pro[req = c.hits < 1000, ens = c.new.hits == c.old.hits + 1 and c.new.limit == c.old.limit]
hit(c[mut, bor]: Counter): non = {
    c.hits = c.hits + 1;
    return;
};

pro[req = 0 <= n and n <= 1000 and 0 <= c.hits and c.hits <= 1000, ens = c.new.hits == c.old.hits + n]
hit_all(c[mut, bor]: Counter, n: int): non = {
    var[mut] i: int = 0;
    loop[dec = big::nat_abs(n - i),
         inv = 0 <= i and i <= n and n <= 1000 and c.old.hits <= 1000 and c.hits == c.old.hits + i](i < n) {
        c.hits = c.hits + 1;
        i = i + 1;
    };
    return;
};
```

### What a contract may use

A contract says what a program does, so no edit of a proof may change what it
says. `req`, `ens`, `inv`, and `dec` may use executable routines and ghost
definitions (`fun[gho]`, `typ[gho]`, `log[gho]`), which are nothing but names for
what they say. A theorem is refused there with V1007, and so is a ghost
definition that rests on one, at any depth and across packages. Names from
inside a `prf { ... }` are not known outside of it. The invariant of a type is
known before every ghost definition, so it has to be written out.

The automatic proof of a contract does not look into a ghost definition. When a
part rests on what one says, prove the contract with a theorem that unfolds it:

```fol
fun[gho] is_small(x: big): prp = 0 <= x and x <= 1000;

fun[req = is_small(x), ens = res == x + 1] next_small(x: int): int = {
    return x + 1;
};

thm (next_small)spec(x: int):
    is_small(x) -> out::holds(next_small(x), fun(res: int) => res == x + 1) = prf {
    unf is_small, next_small;
    lia;
};
```

### Functions as arguments

A function that is written where it is passed on needs no contract: what its
body does is its contract, and the values it captures are known. The routine it
is passed to is opened as well, unless it has a contract of its own. A function
that changes what it captures has no proof model, and a `req` that speaks of a
function argument is not proved at a call yet, so such a call is refused.

```fol
fun[exp] apply_two(step: {fun (value: int): int}, x: int): int = {
    return step(step(x));
};

fun[req = 0 <= x and x <= 1000 and 0 <= by and by <= 9, ens = res == x + 2 * by]
add_twice(x: int, by: int): int = {
    return apply_two(fun(value: int)[by[mov]]: int = { return value + by; }, x);
};
```

### When a contract is not proved

When a contract is not proved, the message names the part that is missing by its
role and what it is about, and shows the goal of that part alone. The name stays
the same when other lines change:

| Part | What has to hold |
|---|---|
| `overflow-total` | the new `total` fits its type |
| `in_bounds-i` | the index `i` lies inside the container |
| `nonzero-by` | the divisor `by` is not zero |
| `returns-a` | what `ens` says of the result |
| `loop-i` | the loop that counts with `i` keeps the contract |
| `no_report`, `no_fault` | the routine does not end with an error or a fault |

```text
`next` does not keep its contract: `overflow-total` is not proved
total: int
req: 0 <= total
|- total + 1 <= 9223372036854775807
```

```fol
fun[exp] add_bytes(a, b: i8): i8 = {
    return a + b;
};

thm add_bytes_fits: add_bytes(100, 27) == 127 = prf { evl; };

thm add_bytes_breaks: .brk(add_bytes(100, 28)) = prf { evl; };

thm byte_range(a: u8): a <= 255 = prf { lia; };
```

A `chr` compares by its code point, which `.chr_to_int` reads, and `.len` of a
`str` counts its UTF-8 bytes, as the compiled program does. A block that several branches reach outside every loop
is reflected once and shared, so a reflected routine grows with its code, not
with its paths.

```fol
fun[exp] tally(word: str): int = {
    if (word == "") {
        return 0;
    } else {
    };
    return .len(word);
};

thm tally_two: tally("ab") == 2 = prf { evl; };
```

## Lawful standards

A standard may state laws: `thm` members about its required routines and the
conforming type, which a law calls `self`, the way the required routines
have an implicit receiver. Every type that claims the standard takes on each
law as a proof obligation. It proves the law with a receiver theorem,
`thm (T)law`, whose statement must be the law with `self` and the standard's
parameters instantiated at `T`; a law may also carry a default proof, which
is checked at each type that writes none.

```fol
std ordered(T): pro = {
    fun le(other: T): bol;
    thm refl: self.le(self) = prf {
        unf le;
        lia;
    };
    thm total(b: T): self.le(b) or b.le(self);
};

typ Money()(ordered[Money]): rec = {
    var cents: int;
};

fun (Money)le(other: Money): bol = {
    return self.cents <= other.cents;
};

thm (Money)total(b: Money): self.le(b) or b.le(self) = prf {
    unf le;
    lia;
};
```

Each obligation ends as the kernel theorem `Money::ordered::total`, whose type
is the law at `Money` and whose value is the proof, so the kernel itself checks
that the proof states the law. Inside `thm (Money)...`, and in a default
proof, the names of `Money`'s receiver routines resolve directly, which is why
`unf le` works. A law that is false for the type fails its proof with the
goal, like any theorem.

A law with neither a receiver theorem nor a default proof is tried
automatically: first `smp` over the type's routines the law names, then `lia`
with those routines unfolded. When neither closes it, the claim is V1008, and
the message names the tactics that were tried; a proof of a different
statement is V1008 as well.

```fol
std tallied: pro = {
    fun tally(): int;
    thm capped: self.tally() <= 9;
};

typ Vote()(tallied): rec = {
    var yes: int;
};

fun (Vote)tally(): int = {
    return 2;
};
```

A required routine may come with a default body in the standard. A type that
writes no routine of its own takes the default, and the prover reflects the
default body as that type's routine, `T::m`, with the type's value as its first
parameter, so laws and theorems read `x.m()` the same way for either.

When two standards a type claims state laws of the same name, `thm (T)law`
would be ambiguous, so each is proved by its qualified name `thm (T)S::law`.
The qualified name is accepted without a clash too.

```fol
std short: pro = {
    fun width(): int;
    thm fits: self.width() <= 10;
};

std rounded: pro = {
    fun twice(): int;
    thm fits: self.twice() % 2 == 0;
};

typ Label()(short, rounded): rec = {
    var text: str;
};

fun (Label)width(): int = {
    return 4;
};

fun (Label)twice(): int = {
    return 8;
};

thm (Label)short::fits: self.width() <= 10 = prf {
    unf width;
    lia;
};

thm (Label)rounded::fits: self.twice() % 2 == 0 = prf {
    unf twice;
    evl;
};
```

A law may take generics of its own, `thm order(U: ord)(a, b: U): ...`, and
the receiver theorem that proves it declares the same generics.

A lawful standard bounds a theorem's generic parameter like `ord` does.
`T: S` brings `S`'s required routines and laws into the theorem: `x.m(..)` on
a value of `T` is `S`'s routine, and the law `S::law` is a hypothesis about
`T`. A type whose every law is certified gets an instance of `S`, so the
theorem applies to it. A standard whose parameter is the conforming type
itself, as `ordered(T)` is when `Money` claims `ordered[Money]`, bounds as
`X: ordered[X]`.

```fol
thm le_self(X: ordered[X])(a: X): a.le(a) = prf {
    qed ordered::refl(a);
};

thm money_le_self(m: Money): m.le(m) = prf {
    qed le_self(m);
};
```

The built-in `ord` and `eq` are lawful. A `T: ord` bound carries the proofs
that `<=` is reflexive (`ord::refl`), antisymmetric (`ord::antisymm`),
transitive (`ord::trans`), and total (`ord::total`); a `T: eq` bound carries
the proofs that its boolean equality `eqs::beq` is reflexive, symmetric, and
transitive (`eqs::refl`, `eqs::symm`, `eqs::trans`). The laws are proven once,
for `nat`, `big`, every integer width, `bol`, `chr`, and `str`, and `<=` on
`bol` (false below true), `chr` (by code point), and `str` (lexicographic by
code point) uses them.

```fol
thm le_both(T: ord)(a, b: T): a <= b -> b <= a -> a == b = prf {
    fix h1, h2;
    qed ord::antisymm(a, b, h1, h2);
};

thm chr_total(a, b: chr): a <= b or b <= a = prf {
    qed ord::total(a, b);
};

thm str_trans(a, b, c: str): a <= b -> b <= c -> a <= c = prf {
    fix h1, h2;
    qed ord::trans(a, b, c, h1, h2);
};

thm u16_total(a, b: u16): a <= b or b <= a = prf {
    qed ord::total(a, b);
};
```

### Generic types

A generic record is one kernel structure over its generics: `typ Shelf(T)` is
`ns::Shelf`, and `Shelf[int]` in a proposition is that structure at `int`. A
generic receiver routine, `fun (Shelf[T])room(T)()`, is reflected once for
every `T` at `ns::Shelf::room`, with the generics as its leading arguments, so
`s.room()` on a `Shelf[int]` is `Shelf::room` at `int` and `unf Shelf::room`
opens it. Each instance the program monomorphizes is also reflected from the
code the binary runs, at `ns::Shelf[int]::room`, its type arguments spelled as
FOL types (`Pair[int, str]`, `Shelf[vec[int]]`). The kernel checks that the
instance is the generic routine at those arguments, so a reflected caller of
the instance reads as the generic routine and the same `unf` proves facts
about it.

A generic type that claims a lawful standard, `typ Shelf(T)(S)`, proves each
law once for every `T`: with a receiver theorem over the generic receiver,
`thm (Shelf[T])law(T)(..)`, which declares the type's generics before the
law's own (`thm (Shelf[T])order(T; U: ord)(a, b: U)`), by the law's default
proof, or automatically.
The certificate `Shelf::S::law` is the law at `Shelf[T]` for every `T`, and
`Shelf::S::inst` is an instance of `S` at every `Shelf[T]`, so a theorem
bounded by `X: S` applies at any instance. Each instance the program uses,
`Shelf[int]`, also gets its certificates `Shelf[int]::S::law` and its
instance `Shelf[int]::S::inst`, built from the instance's own routines. A law
that is false for the generic type fails its receiver theorem with the goal.

```fol
std roomy: pro = {
    fun room(): int;
    thm spare: self.room() >= 0;
};

typ Shelf(T)(roomy): rec = {
    var top: T;
    var slots: int;
};

fun (Shelf[T])room(T)(): int = {
    if (self.slots < 0) {
        return 0;
    } else {
    };
    return self.slots;
};

thm (Shelf[T])spare(T)(): self.room() >= 0 = prf {
    unf room;
    lia;
};

thm room_spare(X: roomy)(s: X): s.room() >= 0 = prf {
    qed roomy::spare(s);
};

thm shelf_room(s: Shelf[str]): s.room() >= 0 = prf {
    qed room_spare(s);
};

fun shelf_slots(s: Shelf[int]): int = {
    return s.room();
};

thm shelf_slots_exact(s: Shelf[int]): s.slots >= 0 -> shelf_slots(s) == s.slots = prf {
    fix h;
    unf shelf_slots, Shelf::room;
    lia;
};
```

A generic receiver routine is reflected for every `T` only when its body
never needs an operation of its generic type: a routine that calls a bound's
routine on a value of that type is reflected per instance only, and a
proposition that calls it is V1003. A generic parameter that no field
mentions does not tell two instances apart in the compiled program, so they
share one reflected instance.

## Checking

`fol code check` and `fol code build` run the prover after lowering. Verdicts
are cached per declaration in `.fol/build/proof/`, keyed by a fingerprint of the
declaration and of what everything it mentions states: the signature and
`req`/`ens` of a routine, and the proposition of a theorem. The body of a
routine and the proof of a theorem count only where a proof names them in
`unf`, so refactoring a callee keeps the proofs of its callers cached. Every
cached replay is kernel-checked, so a proof that no longer holds is run again
from its source. Cache replay elaborates the source
statement, matches its declaration kind, universe parameters and kernel type,
then kernel-checks the cached proof. Malformed or mismatched entries fall back
to the source proof. Entries with auxiliary declarations also re-run the proof
instead of importing names that are not bound to a source declaration.
Independent theorem and contract waves run in parallel across CPU cores while
committing verdicts in deterministic source order (`FOL_PROOF_JOBS=1` forces
single-threaded checking).
`--recheck` ignores the cache. `--deny-admit` rejects any theorem that relies on
`Proof::admit` (also enforced automatically on `fol code build --release`).
Every direct call of a `fun[req = ...]` routine has to keep that contract, and a
call that is not shown to keep it is refused with `V1008`. The check uses the
conditions on the way to the call, the caller's own `req`, what the `ens` of
earlier calls says about their results, and the proof of the caller where that
proof applies the contract. A condition counts only while its value stays the
same: a store to the variable, or a mutable loan of it, between the condition and
the call ends it. It also counts only if it is about whole numbers, `bol` values
or arguments of the call. A record counts when the call before it, a copy or its
own literal says what its fields are; a record from a routine without an `ens` is
not known to keep the invariant of its type. Of an argument the check knows sums,
differences and products, that a length is not negative, and, when the field itself
is passed, what a condition says about it. For anything else, store the value in a
variable and check that first. A call that is shown only with the
help of `thm[axm]` is accepted, but keeps its checks in a release build. The
contract holds for calls with `| async` as well. A routine with a `req` cannot be
stored in a variable, passed as an argument, called in a `log` clause or finalize
the values of a container, since nothing could check those calls: use a routine
without one, which calls it once the `req` holds. A build checks the calls in its
own package, not those inside of its dependencies. Calls of `std` are checked as
well. Its contracts are proved with FOL itself, so a program takes them as they
are stated, and the routines of `std` keep their checks.
A proof names a routine by its path. Two files of a package may each have a hidden
routine of the same name, but then neither can be proved or have a contract.
On release builds (`--release` or `--optimize release-*`), `fol code build`
automatically elides redundant integer overflow, division/modulo, and container
bounds checks in non-`asm` routines backed by an unconditional, strictly
axiom-free and admit-free proof of totality, AND clones preconditioned
(`fun[req = ...]`) verified routines into unchecked `_fol_verified` fast paths
invoked strictly from kernel-verified call sites (unverified callers continue
invoking the checked entry point; debug builds keep all runtime checks enabled,
and routines using `admit` or `thm[axm]` remain checked).
Every check that is left out keeps the reason with it: the theorem, or the
bounds of the loop around it. The build stops if one of these theorems is not
among those that the kernel accepted, and `fol code emit lowered` shows the
reason beside the instruction, as `unchecked by theorem app::safe_bump_total`.

Standard library modules (`std::math`, `std::chars`, `std::grid`, `std::strn`,
`std::fmt`, `std::heap`, `std::vecs`, `std::iter`, `std::path`, `std::codec`)
ship kernel-checked exported theorems
that downstream proofs can reuse directly, while packages without proofs skip
imported standard library proofs.

| Code | Meaning |
|---|---|
| V1001 | exec code names a ghost or proof declaration |
| V1002 | goals are left when the proof ends; they are printed in FOL syntax |
| V1003 | a named exec routine cannot be reflected, or a named exec logical has no rule program the prover can read |
| V1004 | a tactic failed; the goal before it is printed |
| V1005 | fuel ran out; raise one theorem's limit with `thm[lim = N]` |
| V1006 | a ghost inductive is not strictly positive, or its universes do not fit |
| V1007 | a statement or definition is ill-formed |
| V1008 | a type claims a standard but does not prove one of its laws |
| V9001 | the kernel refused an elaborated term, which is a prover bug |

Each has a `fol code explain` entry with a failing and a fixed example. Limits
are step counts, never time, so the verdict is the same on every machine.

`fol tool proof axioms <theorem> [--json]` lists every axiom a theorem rests on,
`fol tool proof show <routine>` prints a routine's reflected definition, and
`fol tool proof goals <file>:<line>:<col> [--json]` prints the goals in front of
the tactic at a position (passing `--json` or `--output json` emits structured
JSON for scripts and tools). The language server publishes live `V100x` proof
diagnostics, offers tactic and hypothesis completions inside `prf { ... }`,
provides quick-fix code actions on `V1002`/`V1004`/`V1005` failures (`admit;`,
`fix h;`, and `cas`/`ind` skeletons), and answers `fol/goals` with both
`goalsBefore` and `goalsAfter` the cursor.

## What is taken on trust

`fol tool proof audit [PATH] [--strict] [--json]` checks the proofs of a
workspace and lists everything in its programs that no proof stands behind, with
the file and the line:

| Kind | What is trusted |
|---|---|
| `admit` | a proof step that was left open with `admit;` |
| `assumed-theorem` | a theorem that `thm[axm]` assumes |
| `asm-contract` | the `req` and `ens` of an `asm` routine |
| `asm` | the code of an `asm` routine without a contract |
| `asm-promise` | a [promise](../500_items/200_routines/_index.md#promises) that an `asm` routine makes |
| `c-function` | a C function that the program calls, with its declared signature |

Imported packages are listed with the program that imports them. After the list
comes each theorem that rests on more than the kernel, with all that it rests
on. `--strict` makes the command fail if a proof contains `admit;`, for use in
checks before a release.

```text
admit           app::guessed  src/main.fol:12
c-function      sqlite.sqlite3_open  src/store.fol:31
```

## Logicals in proofs

`fol code check` mounts the checked rule program of every package in the
prover, dependencies first, so a theorem names a `log` or a `con` relation by
its path, an imported package's included. A rule that reads a dependency's
relation names the dependency's own predicate, and `evl` takes that
relation's tuples and closed world from the dependency's program. A `con`
relation is decidable membership in its tuples. An executable `log` is an
inductive predicate: each clause is a constructor, named by its label or, when
it has none, `c0`, `c1`, ... in order; the alternatives of a labelled clause
that `or` splits are `<label>_1`, `<label>_2`, ... in source order. Its `exi`
variables and one proof per conjunct are the constructor's arguments. Integer
columns are `big` in the prover, `str` columns are strings, and `bol` and
`chr` columns are booleans and characters.

`evl` decides a ground query in both directions. The logicals engine answers
it, and the answer becomes a term the kernel checks: a derivation becomes
constructor applications, and an absent tuple is refuted by a case split over
the finite closed world. The engine is never trusted, so a wrong answer can
make `evl` fail but cannot prove a false query.

```fol
con parent: rel[str, str] = { { "albert", "bob" }, { "bob", "carl" } };

log grandparent(g, c: str) = {
    via => exi p: str, parent(g, p) and parent(p, c);
};

thm carl: grandparent("albert", "carl") = prf { evl; };

thm not_reverse: not grandparent("carl", "albert") = prf { evl; };
```

A relation parameter is a parameter of the predicate, so a theorem over it
holds for every fact base. `cas` takes a derivation apart clause by clause,
and `ind` is induction over the derivations of a recursive `log`:

```fol
log dating(likes: rel[str, str]; a, b: str) = {
    duo => likes(a, b) and likes(b, a);
};

thm dating_sym(likes: rel[str, str]; a, b: str):
    dating(likes, a, b) -> dating(likes, b, a) = prf {
    fix h;
    cas h { is duo(ab, ba) -> { ctr; qed ba; qed ab; }; };
};

log reach(edges: rel[int, int]; a, b: int) = {
    base => edges(a, b);
    step => exi m: int, edges(a, m) and reach(edges, m, b);
};

thm reach_trans(edges: rel[int, int]; a, b, c: big):
    reach(edges, a, b) -> reach(edges, b, c) -> reach(edges, a, c) = prf {
    fix h1, h2;
    ind h1 {
        is base(x, y, e) -> { qed reach::step(x, c, y, e, h2); };
        is step(x, y, m, e, r, ih) -> { qed reach::step(x, c, m, e, ih(h2)); };
    };
};

con edge: rel[int, int] = { { 1, 2 }, { 2, 3 }, { 3, 4 } };

thm one_four: reach(edge, 1, 4) = prf { evl; };

thm not_four_one: not reach(edge, 4, 1) = prf { evl; };
```

In the `ind` arms each constructor's fields come first, then the induction
hypothesis for each recursive premise.

A labelled clause that `or` splits is one constructor per alternative, and
`cas` names each:

```fol
con road: rel[str, str] = { { "ur", "kish" } };
con ferry: rel[str, str] = { { "kish", "lagash" } };

log link(a, b: str) = {
    way => road(a, b) or ferry(a, b);
};

thm link_is_a_way(a, b: str): link(a, b) -> road(a, b) or ferry(a, b) = prf {
    fix h;
    cas h {
        is way_1(r) -> { lft; qed r; };
        is way_2(f) -> { rgt; qed f; };
    };
};
```

A relation literal can stand for a relation argument. It is an anonymous fact
table, built as a `con` relation is, so `evl` decides queries over it in both
directions. Its tuples are constants; a tuple that names a variable is V1007.

```fol
thm lit_reach: reach({ { 1, 2 }, { 2, 3 } }, 1, 3) = prf { evl; };

thm lit_not_reach: not reach({ { 1, 2 } }, 2, 1) = prf { evl; };
```

Rule sets that name each other form one mutual block. `cas` takes a member
apart clause by clause, as it does any `log`. `ind` on a member also proves a
property of every member the induction reaches, so it takes a motive for each
of them by name, a predicate over that member's columns, and has an arm for
every clause of each. A bare constructor name is the major premise's own;
another member's constructor is named by its path. A member the motives leave
out is V1004, with the block and the motive it needs.

```fol
con rung: rel[int, int] = { { 0, 1 }, { 1, 2 }, { 2, 3 } };
con ground: rel[int] = { 0 };

log climb(n: int) = {
    base => ground(n);
    up => exi m: int, rung(m, n) and climb(m);
};

log even_rung(n: int) = {
    base => ground(n);
    up => exi m: int, rung(m, n) and odd_rung(m);
};

log odd_rung(n: int) = {
    up => exi m: int, rung(m, n) and even_rung(m);
};

thm odd_steps(n: big): odd_rung(n) -> exi m: big, rung(m, n) = prf {
    fix h;
    cas h { is up(k, m, r, e) -> { wit m; }; };
};

thm even_climbs(n: big): even_rung(n) -> climb(n) = prf {
    fix h;
    ind h, odd_rung = fun(k: big): prp => climb(k) {
        is base(k, g) -> { qed climb::base(k, g); };
        is up(k, m, r, o, ih) -> { qed climb::up(k, m, r, ih); };
        is odd_rung::up(k, m, r, e, ih) -> { qed climb::up(k, m, r, ih); };
    };
};
```

A clause may call an exec `fun`. The prover reflects it from the lowered code,
as for any theorem that names it, and models the call as the value it returns
where it returns; where it breaks, the comparison is false. The compiled query
reads the call the same way, in every build profile, so a theorem about the
relation holds of every run. The engine evaluates the same reflected
definition, and the kernel re-checks every answer:

```fol
fun[exp] triple(n: int): int = {
    return n * 3;
};

con seeds: rel[int] = { 1, 2 };

log tripled(n, m: int) = {
    seeds(n) and m == triple(n);
};

thm two_six: tripled(2, 6) = prf { evl; };

thm not_two_five: not tripled(2, 5) = prf { evl; };
```

A `fun` that returns `opt[T]` is modelled at `T`: the value where it returns
one, and a false comparison where it returns `nil`, as in the compiled query.

```fol
fun[exp] third_of(n: int): opt[int] = {
    if (n % 3 == 0) {
        return n / 3;
    };
    return nil;
};

con counts: rel[int] = { 3, 4 };

log thirds(n, m: int) = {
    counts(n) and m == third_of(n);
};

thm three_one: thirds(3, 1) = prf { evl; };

thm four_none: not thirds(4, 1) and not thirds(4, 0) = prf { evl; };
```

What the bridge does not cover:

- a clause cannot call a `fun` that is not reflectable; it is V1003 with the
  reason;
- `ind` on a member of a mutual block does not infer the motives of the
  members it reaches, and each is given by name;
- the engine reads a relation literal at the column types of the parameter it
  is passed to, so a value outside them makes `evl` fail.

The showcase `test/apps/showcases/proven_logic` proves ground queries over a
family tree, a negated rule, reachability with transitivity for every edge
relation, and a clause that calls exec code.

## Certified standard library, `std::proof`, and `std::math`

Proofs about executable standard-library routines live in the modules they
certify, checked axiom-free under `--deny-admit`, and are collected lazily:
importing `std` in a package with no proof surface incurs zero proof checking.

- `std::proof` (`seq`, `arith`, `laws`) provides reusable ghost lemmas over
  sequences (`nth_or`, `take`, `drop`, `filter`, `count_if`, `mem`, `all_p`,
  `exi_p`, `sorted_le`, and exec `vec` helpers), arithmetic (`divides`,
  `mul_mod_left`, `pow2_*`, bitwise algebra), and lawful standards (`monoid`,
  `commutative`, `involutive`, `idempotent`, `preorder`).
- `std::math`, `std::chars`, `std::fmt`, `std::grid`, `std::vecs`, `std::heap`,
  `std::iter`, `std::strn`, `std::path`, and `std::codec` carry
  in-place termination measures, contracts, and exported theorems directly over
  their executable routines.
- `std::math` (`bits`, `rat`, `geom`) provides verified systems math:
  `is_pow2`, `align_down`, `align_up`, `div_ceil`, `ilog2`, `next_pow2`,
  `isqrt` (with `isqrt_spec`), exact `Rat` rationals with `inv = self.den > 0`,
  and discrete `Range` / `Rect` geometry with `typ[inv]`.

```fol
use std: pkg = {"std"};

thm aligned_eight(x: int):
    0 <= x and x <= 1000000 ->
    std::math::align_up(x, 8) % 8 == 0 = prf {
    fix h;
    app std::math::align_up_multiple;
    lia;
};

thm isqrt_bounded(n: int):
    0 <= n and n <= 4611686018427387903 ->
    std::math::isqrt_ok(n, std::math::isqrt(n)) = prf {
    qed std::math::isqrt_spec(n);
};
```

## Proof-based testing with `fol test`

`fol code test` checks every theorem, contract, and invariant in a test target
alongside any runtime `main()` entry, and reports the theorem count, cache hits,
and axiom summary for every target.

- **Proof-only test targets:** An `add_test` root with `thm`, `fun[req, ens]`,
  or `typ[inv]` declarations does not need a `main()` entry; `fol code test`
  checks its proofs directly without compiling a test binary.
- **Strict verification:** `--deny-admit` rejects any `admit` hole (enabled
  automatically on `--release`), `--recheck` bypasses the proof cache, and
  `--proof-only` skips compiling and running test binaries.
- **Automatic counterexamples & `--fuzz`:** Failing theorems
  (`V1002`/`V1004`/`V1005`) and failing `fun[req, ens]` contracts (`V1008`)
  automatically run a bounded falsifier (capped at 32 samples / 15 ms, zero
  overhead on passing proofs; disable with `FOL_NO_COUNTEREXAMPLE=1`) and attach
  a concrete `counterexample (...)` note directly to the diagnostic. For deeper
  sampling, `fol code test --fuzz=256` (or `fol tool proof fuzz 256`)
  deterministically samples boundary and random inputs across every reflected
  contract and universally quantified theorem.

```fol
fun[req = 0 <= x and x <= 1000, ens = res >= 0 and res <= 100] clamp_pct(x: int): int = {
    if (x > 100) {
        return 100;
    } else {
    };
    return x;
};

thm clamp_pct_idempotent(x: int):
    0 <= x and x <= 100 -> clamp_pct(x) == x = prf {
    fix h;
    unf clamp_pct;
    lia;
};
```

## What is trusted

Only the kernel, and the one translator that reflects lowered exec code into
the logic, which a differential harness checks against the compiled program:
on the same inputs, the outcome and the value returned or reported must be
equal. The elaborator, the tactics, and the automation can fail to find a
proof but can never admit a false one, because every theorem ends as a term the
kernel checks. `thm[axm]` and `admit` are the only ways to assume an unproven
obligation, both are always reported in axiom summaries, and `--deny-admit`
(including `--release`) rejects `admit`.
