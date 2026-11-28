# V5 Gaps — Logicals and Prover Closure Plan

> **Status: implemented (2026-11-28).** Section 4.1 records the decisions
> taken; every later section is written against them. T1–T9 are done (see each
> task's record), within the boundaries the records list.

> **HARD RULE — NO LEGACY, NO COMPATIBILITY LAYER.** The rule in
> `plan/FINISHED/V3_MEM.md` applies unchanged.

`plan/FINISHED/V5_LOGIC.md` and `plan/FINISHED/V5_PROOF.md` are done. Every item
of both definitions of done holds, CI is green, and both shipped in
`71a9bdd1`. They hold because each milestone wrote down where it stops. This
plan collects those stopping points, checks which ones are real, ranks them,
and says how each one closes.

One gap matters more than the rest. When a clause calls a `fun` that breaks,
the prover, the rule IR, and the engine read the call as a false comparison,
while the compiled program panics. A theorem about such a relation holds of
every run that returns an answer, and the run that hits the break returns
none. It is the one place where a proven statement and a shipped binary can
disagree, so it is first.

---

# 1. How this was measured

Each gap comes from a milestone record in the two finished plans.

- **run**: reproduced on 2026-11-28 against `71a9bdd1` with a minimal program.
  It was checked with `folc code check` and, where the run matters, built in
  release and run.
- **record**: taken from the record and not re-run. The first step of its task
  is a fixture that shows it.

Every task starts with a fixture that fails today and passes when the task is
done. The fixture then stays in `test/logic/` or `test/proof/`.

---

# 2. The gaps

## 2.1 Where a proof and a run can disagree

| # | Gap | Evidence | Layer |
|---|---|---|---|
| G1 | A clause `fun` that breaks: the prover reads a false comparison, and the compiled query panics | run | backend |

G1, measured with `double(n) = n * 2`, `con sizes: rel[int] = { 1,
4611686018427387904 }`, and `log doubled(n, m: int) = { sizes(n) and m ==
double(n); }`:

- `fol code check` proves `doubled(1, 2)` and
  `not doubled(4611686018427387904, 0)`;
- the built program's `doubled(_, _)` panics with Rust's raw
  `attempt to multiply with overflow` (exit 101), not with a branded fault.

## 2.2 Performance

| # | Gap | Evidence | Layer |
|---|---|---|---|
| G2 | `each` over a relation is index-based, so a whole loop is quadratic | run | runtime, backend |
| G3 | A `con` relation exists twice at run time: as the logic module's facts and as the ordinary global | record | backend |

G2, measured in release over two-column tuples (user time):

| tuples | `each` loop | `.add` only |
|---|---|---|
| 4,000 | 0.03 s | |
| 8,000 | 0.11 s | |
| 16,000 | 0.43 s | 0.002 s |

Each doubling costs about four times as much, and the loop is the cost.

## 2.3 The logicals surface

| # | Gap | Evidence | Layer |
|---|---|---|---|
| G4 | A rule cannot read a `log` or `con` relation of another package | record | typecheck, lower |
| G5 | A clause cannot call a `fun` returning `opt[T]`: T1003, "expects `int` but got `opt[int]`" | run | typecheck, rule IR |
| G6 | An `or`-split labelled clause gives every alternative the same label | record | rule IR |

## 2.4 The prover

| # | Gap | Evidence | Layer |
|---|---|---|---|
| G7 | `cas`/`ind` on a member of a mutual block fails, reported as "too few binders" | run | `fol-proof` tactics |
| G8 | A relation argument in a proof must be a named `con` relation or a theorem parameter: a relation literal is V1007, and `evl` refuses the engine's input relations | run | `fol-proof` |
| G9 | `lia` has no integer tightening, so parity facts such as `n + n != 1` are out of reach (V1004) | run | `fol-proof` automation |
| G10 | Ghost `fun`/`log` bodies resolve strictly, so they cannot name prelude lemmas by path | record | resolver |
| G11 | A callee's change does not change its caller's verdict fingerprint; the kernel replay catches the stale proof, at the cost of a re-elaboration | record | `fol-proof` front |
| G12 | Reflection coverage: reported values are compared only as outcomes; `opt`, containers, `chr`, and `str` have no differential or theorem coverage; join blocks are duplicated, not let-bound | record | `fol-proof` reflect |

G7, measured with a mutual `even`/`odd` over `con succ`. `cas h` with arms
`c0(z)` and `c1(m, s, o)` fails with V1004 "too few binders". The same theorem
with `odd(m)` replaced by a non-mutual relation gets past `cas`. The message
does not name the cause.

G8, measured: `thm lit_reach: reach({ { 1, 2 }, { 2, 3 } }, 1, 3) = prf { evl; };`
is V1007, because the literal elaborates as `lst[lst[nat]]` where
`big -> big -> prp` is expected.

## 2.5 Lawful standards

| # | Gap | Evidence | Layer |
|---|---|---|---|
| G13 | Integer widths other than 64 have no proof model, so their `ord` and `eq` laws are not stated | record | `fol-proof` prelude |
| G14 | A user standard cannot be a bound in a theorem; its laws are usable only at concrete types | record | `fol-proof` front |
| G15 | A required routine supplied by a standard's default body is not reflected under the conforming type's name | record | `fol-proof` reflect |
| G16 | One type cannot prove two lawful standards that share a law name | record | `fol-proof` front |
| G17 | Laws have no generics of their own, and generic conforming types are not reflectable | record | `fol-proof` |
| G18 | A law with neither a default nor a proof is V1008 at once; automation is not tried first | record | `fol-proof` front |

## 2.6 Kept as they are

- **`.add`/`.remove` on a file-scope relation** (T1002, run). A rule never reads
  ambient mutable state (the logicals chapter), and a file-scope `var` relation
  that routines mutate would be exactly that. This is the design.
- **The kernel's 2.0.0-format export of all of `Init`** stops at its first
  string literal, because that exporter emits the literal before
  `String.ofList`. The NDJSON export of the same library is accepted end to
  end, so the limit is in the exporter's order, not in the kernel.
- **`plan/FINISHED/V5_PROOF.md` section 8** (contracts, `pro` reflection, Lean
  libraries, user tactics, a quotient surface, floating-point theorems, and
  unique existence) stays outside.

---

# 3. Tasks

## T1 — One meaning for a breaking clause call (G1)

The compiled query follows the rule IR (D1). A clause call that breaks makes
its comparison false, so that clause derives no tuple from that binding, as
the engine and the prover already read it. The generated clause code calls the
routine's checked form and treats a break as "no match", and no panic escapes
a query.

**Gate:**
- the G1 fixture builds and runs, and `doubled(_, _)` holds exactly `{ 1, 2 }`;
- generated rule sets with clause `fun`s that break on some inputs give
  compiled answers equal to the reference evaluator's, in `make test-logic`;
- the Proofs chapter's caveat about breaking clause calls is deleted.

**Record (2026-11-28): done.** A clause call of a `fun` runs under
`fol_runtime::logic::attempt`, which catches the call's panic and reads it as
undefined. The comparison holding it is then false, as in the rule IR, the
reference evaluator, and the prover. Every break of compiled FOL code is a
panic, so catching covers every break:

- overflow traps in release as in debug (the backend passes
  `-C overflow-checks=yes`);
- the runtime's faults, `assert`, `panic`, and index checks all panic.

A fallible twin of each routine would instead have to cover every faulting
runtime helper. A `fun` is pure (T1008), so a caught call leaves no state
behind, and the panic hook stays silent while a clause call runs. Before, the
G1 probe panicked with `attempt to multiply with overflow` (exit 101) in debug
and release alike; release never wrapped. Now `doubled(_, _)` holds exactly
`{ 1, 2 }` in both, with nothing on stderr. The differential suite adds clause
functions that break on some inputs, builds a quarter of its programs in
release, and requires an empty stderr and at least one breaking call.
`test/logic/accept/breaking_call.fol` covers overflow, division by zero, and a
nested break. **Boundaries:** catching relies on `panic=unwind`, which the
backend never changes; stack overflow and non-termination in a clause `fun`
still abort or hang.

## T2 — Linear `each` (G2) and one copy of a `con` relation (G3)

`each` walks the relation's storage with an iterator instead of indexing it.
A `con` relation's tuples are emitted once and shared by the logic module and
the global.

**Gate:**
- the G2 fixture at 16,000 and 64,000 tuples, with four times the tuples
  costing at most 8 times as much (linear is 4, quadratic 16), enforced in
  `make test-logic`;
- a backend test that the emitted Rust holds a `con` relation's tuples once.

**Record (2026-11-28): done.** `each` over a relation reads position `i`
through a `fol_runtime::logic::Walk`, one per loop, declared beside the
routine's locals. A walk reads the storage 64 tuples at a time and resumes the
ordered iterator after the batch's last tuple, so a loop is linear;
`Relation::at` is deleted. In release, the G2 shape takes 0.001, 0.001, and
0.002 s at 4,000, 8,000, and 16,000 tuples (0.03, 0.11, and 0.43 s before),
and `make test-logic` holds the loop over 64,000 tuples to at most 8 times
the loop over 16,000, the best of nine runs each. A first budget of 2.5× per
doubling over millisecond runs tripped once at a load average of 40–54, so the
gate now compares the two ends, which still tells linear (4×) from quadratic
(16×). A `con` relation's `facts_<R>()` builds its tuples in the global's
own cell, and every load of the global reads `facts_<R>()`, so the tuples are
emitted once and exist once at run time; a backend test counts them in the
emitted crate. **Boundaries:** `each` over a `set` or a `map` still indexes by
position and was not measured; the global is matched to its fact base by name
and namespace, because lowering does not carry the global's id.

## T3 — Mutual recursors (G7)

`cas` and `ind` on a member of a mutual block build the block's multi-motive
recursor. A motive that cannot be inferred is V1004 that names the mutual
block and the missing motive.

**Gate:** over mutual `even`/`odd`, the G7 theorem by `cas`, a theorem by `ind`
that supplies both motives, and the mutual parity block of the P5 corpus
re-proved by `ind`.

**Record (2026-11-28): done.** G7 came from the one-motive recursor shape: the
second motive's binder was read as a minor premise, hence "too few binders".
`cas` and `ind` now build the block's recursor: `rec_shape_block`
instantiates `I.rec` with one motive per member, in block order, and returns a
minor for every constructor of the block.

- The major premise's own member takes the goal as its motive.
- Under `cas`, every other member takes `True`, so `cas` on `even` has arms
  only for `even`'s clauses.
- Under `ind`, each member the major's constructors reach through recursive
  fields takes a motive by name, `ind h, odd = fun(k: big): prp => ...`, and
  gets an arm per clause. A reached member with no motive is V1004, naming the
  mutual block and the missing motive with its binders.
- A bare arm name is the major's own constructor or one unique in the block;
  another member's constructor is named by its path, `is odd::step(...)`.

The front end converts an anonymous `fun(..): T => e` to a ghost lambda, so
neither grammar changed. `exi` is introduced with `wit m;`.
`test/proof/accept/mutual_cases.fol` (the G7 theorem by `cas`),
`mutual_ind.fol` (by `ind`, with one motive and with both), and
`test/proof/reject/mutual_motive.fol` (V1004) cover it. `fol-proof`'s P5 tests
prove the parity block's induction principles by `ind` with no axioms and
re-check them in a fresh kernel. **Boundaries:** `ind` does not infer the
motives of the members it reaches; nested inductives, whose recursors carry
auxiliary motives, are refused by name.

## T4 — Relation arguments in proofs (G8)

A relation literal in a proposition elaborates as an anonymous fact table, as
a named `con` relation does (`F.facts` with its `Decidable` instance), so
`evl` decides queries over it. The engine's input-relation path proposes terms
over that table instead of refusing.

**Gate:** `reach({ { 1, 2 }, { 2, 3 } }, 1, 3)` and
`not reach({ { 1, 2 } }, 2, 1)` by `evl`.

**Record (2026-11-28): done.** A relation literal elaborates as an anonymous
fact table wherever a predicate over column models is expected
(`C1 -> .. -> Cn -> prp` over `big`, `bol`, `chr`, and `str`), and its tuples
must reduce to constants (V1007 otherwise). The table is declared by the same
`declare_facts` a `con` relation uses: `rel.lit_<hash>.facts`, its membership
predicate, and the `Decidable` instance `.dec`, one per distinct set of
tuples. `evl` passes every table to the engine as an input relation, at the
column types of the parameter it is passed to. The bridge reads
`Target::Input(i)` as table `i`: derivation leaves are `rel::Mem` proofs into
it, and the closed-world split and `R.sound` enumerate it as they do a `con`
relation. The "caller-supplied input relations" refusals are deleted, and the
engine still only proposes terms the kernel checks.
`test/proof/accept/literal_reach.fol` (both G8 queries and a `str` table),
`test/proof/reject/literal_false_query.fol` (V1004), and
`literal_not_constant.fol` (V1007) cover it, and the P5 sweep now passes fact
bases as literals in half its sampled queries, all agreeing with the
reference evaluator. **Boundaries:** a literal is recognized only where a
predicate over column models is expected; a value outside the parameter's
column types makes `evl` fail, never prove; goals show a literal as
`rel::lit_<hash>`, not as its tuples.

## T5 — The logicals surface (G4, G5, G6)

- **G4:** a rule reads the `log` and `con` relations a dependency exports,
  through the dependency's namespace. A dependency never reads its dependents,
  so strata are computed per package in dependency order. The prover already
  mounts every package's table (P5 record).
- **G5:** a clause comparison against an `opt[T]` call holds when the call
  returns a value equal to the other side. `nil` makes it false, as a break
  does (D2).
- **G6:** the alternatives of an `or`-split labelled clause are labelled
  `<label>_1`, `<label>_2`, and so on in source order, and `cas` arms name them
  (D3).

**Gate:** one accept fixture per item under `test/logic/accept`, and a
cross-package theorem under `test/proof/accept` that `evl` decides.

**Record (2026-11-28): done.** G4: a rule reads the `log` and `con` relations
a dependency exports through its namespace (`graph::reach(a, 4)`,
`not graph::edge(a, 4)`, `links(graph::edge, a)`), and ordinary code queries
them the same way.

- A qualified call may name a value binding. Typecheck imports a mounted
  `log`'s signature and records which dependency relation each mounted
  relation stands for.
- In the dependent's rule IR that relation is `RelationKind::Import`, an input
  fact base whose tuples come in `Inputs::imports`. Both engines read it,
  derivations justify its tuples as `Justification::Import`, and the
  derivation and closed-world checkers validate it. Strata stay per package,
  in dependency order.
- The backend reads the dependency's `facts_<R>()` or cached `relation_<R>()`,
  so the dependency's own compiled rules evaluate it once.
- Every package with a file-scope relation has a table, so a dependency of
  `con` relations alone is readable, and such relations no longer need an
  exec `log` to be decided by `evl`.
- The prover mounts packages dependencies first. An imported relation is the
  dependency's own predicate, `evl` takes its extension, derivations, and
  closed world from a prover over the dependency's mount, and the dependent's
  fingerprint folds in its dependencies'.

G5 (D2): a clause comparison against a `fun` returning `opt[T]` compares at
`T`. `FunctionSig::optional` records it, and the compiled call reads `nil` as
`None`, as a break. `f::dom` excludes `nil`, and `f::col` reads the value out
of the `opt`. The differential suite adds an `opt` function, and its 170 `nil`
calls agree with the reference. G6 (D3): the alternatives of an `or`-split
labelled clause are `<label>_1`, `<label>_2`, ... in source order, so `cas`
names them, and a clash with an explicit label is T1001. Fixtures:
`test/logic/accept/split_labels.fol`, `opt_call.fol`, and
`imported_relations/` (a program over two packages, one of them `con`
relations only), and `test/proof/accept/imported_rule.fol` with its package
`imported_family/`. **Boundaries:**

- a dependency's `log` with relation parameters is queried from ordinary code
  only, never read by another package's clause;
- a clause cannot call a dependency's `fun` (`dep::f(x)` is Q1007);
- an `opt` call is read at `T` only as a comparison side, goal argument, or
  `bol` condition; in arithmetic or as another call's argument it stays T1003;
- renaming a label does not rewrite `cas` arm names.

## T6 — Integer tightening in `lia` (G9)

`lia` normalizes each constraint by the gcd of its coefficients and rounds the
constant toward feasibility before Fourier–Motzkin (D4). The certificate stays
reflective: `lin::check` gains the tightening step, and its soundness lemma is
proved in the prelude.

**Gate:**
- a parity corpus that proves `n + n != 1`, `2 * a + 4 * b != 7`, and
  `3 * x == 6 -> x == 2`;
- the existing `nat`, `big`, and `int` corpora still pass, and none of their
  false goals is proved.

**Record (2026-11-28): done.** `lia` keeps its rational Fourier–Motzkin
search, and when that finds no certificate it searches again with gcd
tightening. A constraint `c.x + k <= 0` whose coefficients share a gcd `g`
that does not divide `k` becomes the cut `(c/g).x + ceil(k/g) <= 0`, for the
input facts and for every combined row, and an atom whose upper or lower
bounds all have coefficient 1 is eliminated first. A certificate with cuts is
`lin::run_sound`: each `lin::step.cut` names its combination, divisor, and
derived constraint, and the kernel checks it with `lin::cut_ok` (which never
divides) before `lin::check`. `lin::cut_arith`, `lin::cut_sound`, and
`lin::run_sound` are proved in `lin.sexp` with the engine's tactics, and a
cut-free certificate keeps the unchanged `lin::sound` form. The parity corpus
proves 15 goals over `nat`, `big`, and `int`, including the three gate goals,
and refuses its 8 false ones (`2 * x == 4 -> x == 3`, `n + n != 2`, ...); the
`nat` (23 proved, 8 refused) and `big`/`int` (29, 10) corpora are unchanged.
`fol tool proof axioms` reports no axioms for the gate theorems in
`test/proof/accept/lia_parity.fol`, and `test/proof/reject/lia_parity.fol`
is V1004. Prelude load goes from 1.52 s to 1.65 s (debug). **Boundaries:**
infeasibility that only shows after splitting a variable's values (Omega's
dark and grey shadows) stays out of reach, pinned by a test over Pugh's
system; parity can be lost when no atom eliminates exactly; at most 64 cuts
per refutation.

## T7 — Ghost resolution and the verdict cache (G10, G11)

- **G10:** ghost `fun`/`log` bodies resolve best-effort, as theorem statements
  do, so a body can name a prelude lemma by path.
- **G11:** a reflected routine's fingerprint folds in its callees'
  fingerprints, transitively, so a change anywhere below it misses the cache.

**Gate:** a ghost body that names `nat::add_comm`; and a fixture where
changing a callee makes `fol code check` report the caller's theorem as
proved, not cached.

**Record (2026-11-28): done.** G10: inside a ghost or proof declaration the
resolver records every reference that resolves and leaves the rest to the
elaborator (`ghost_lenient` in `fol-resolver/src/traverse/node/mod.rs`), so a
`fun[gho]` or `log[gho]` body names prelude declarations by path, as a theorem
statement already could. A path that nothing declares is V1007, and exec
bodies resolve strictly. `test/proof/accept/ghost_prelude_paths.fol` uses
`big::nat_abs` and the lemma `nat::add_comm`, which the resolver refused
before; `test/proof/reject/ghost_unknown_path.fol` is V1007. G11: the
reflector records each routine's callees, and `Reflector::fingerprint` folds
their fingerprints into the routine's own, transitively, memoized, and
cycle-safe; a routine first reflected as a callee now gets a fingerprint too.
An integration test changes only `bump` under `twice`, and `fol code check`
then reports the theorem about `twice` as proved, not from the verdict cache.

## T8 — Reflection coverage (G12)

- The differential harness compares reported values, not only outcomes.
- `opt`, `vec`, `arr`, `chr`, and `str` routines get differential and theorem
  coverage, with one fixture routine each.
- Join blocks are let-bound, so a reflected term grows linearly with the CFG.

**Gate:** the harness green with the new routines; a routine with 16
sequential `if`s reflects to a term whose size grows linearly as `if`s are
added, measured in a test.

**Record (2026-11-28): done.** The differential harness compares outcomes by
value, reading the binary's output back at the routine's result type. Reports
are compared through `reflect_fixtures/report`, whose recoverable entry is the
reflected routine, because a dispatching `main` cannot read a callee's
reported value. The harness covers `opt`, `vec`, `arr`, `chr`, and `str`
routines: 30 routines and 5,413 calls (4,270 returns, 179 reports, 964
breaks), with no mismatch, against 20 and 3,570 before. Values of those types
already reflected; `chr` order comparisons, `.chr_to_int`, and `.len` on `str`
(`String.utf8_len`, the UTF-8 byte count the runtime uses) were V1003 and now
reflect. `test/proof/accept/reflect_{opt,vec,arr,chr,str}.fol` prove theorems
for each. A join outside every loop is translated once and bound at its
nearest dominator as `(fun j => rest) (fun params => body)`, and a jump to it
is `j args`; the redex form is used because `lia`'s normalizer β-reduces but
does not ζ-reduce (`reflect_joins.fol`). Sequential `if`s reflect to 539,
1,079, and 2,159 nodes at 4, 8, and 16; before, 2,802, 73,410, and 1,617,858
at 4, 8, and 12. **Boundaries:** a join inside a loop body is still copied at
every jump; a reported value is compared only for a routine that is itself a
recoverable entry; `.int_to_chr`, `.chr_to_str`, string concatenation and
indexing, `err`, `set`, `map`, entries, and widths other than 64 stay V1003;
a one-character string literal compared with `==` against a `chr` call
elaborates as `str` (V1007).

## T9 — Lawful standards (G13–G18)

- **G13:** every width, `int[8]` through `int[128]`, `int[u8]` through
  `int[u128]`, and `int[arch]`/`int[uarch]` at the target's size, is modelled as `big` with its range as hypotheses, as `int` is
  through `Int64`. The `ord` and `eq` laws are stated and proved for each
  width.
- **G14:** a bound `T: S` on a user standard brings `S`'s laws into the
  theorem as hypotheses about `T`.
- **G15:** a routine supplied by a standard's default body is reflected under
  the conforming type's name.
- **G16:** a receiver theorem may qualify its law by the standard,
  `thm (T)S::law`, which is required only when two claimed standards share a
  law name (D5).
- **G17:** laws take generics, and a generic conforming type reflects once per
  monomorphized instance.
- **G18:** a law with neither a default nor a proof is tried with `smp` and then
  `lia` before V1008, and V1008 says what was tried.

**Gate:** one accept fixture per item under `test/proof/accept`; V1008 still
fires on `test/proof/reject/law_missing.fol` with the tried tactics named.

**Record (2026-11-28): G13–G16 and G18 done, and law generics (G17).**

- **G13.** Every integer width is one template, `prelude/width.sexp`, loaded
  per width by `fol-proof::widths` at the bounds the typechecker stores
  constants at (`int[arch]` and `int[uarch]` at the certified targets' 64
  bits). It gives the structure `K.mk val lo hi`, checked `chk`, `fit`, `nz`,
  and `nov`, `min` and `max`, `decEq`, the `ord` and `eq` laws, and the
  `ord_<w>` and `eqs_<w>` instances. `int` is the template at `Int64`, and the
  hand-written model is deleted. Every width promotes to `big` in
  propositions, and `lia` takes every width's range. Reflection checks
  arithmetic, comparisons, and constants at the result's width; `.widen`
  reflects, and `.narrow` reflects from any width `int` holds. The laws hold
  at all 17 built-in ordered types, and the differential harness runs 37
  routines and 6,477 calls with no mismatch (30 and 5,413 before).
- **G14.** A lawful standard whose requirements are `fun`s is a kernel
  structure (`front::classes`), with a field per routine and per law and the
  projections `S::m` and `S::law`. When its laws only state anything with its
  generics at the conforming type, the structure is over that type alone and
  the bound is `X: S[X]`. Under `T: S`, `x.m(..)` is `S::m` of the instance
  and `S::law` is a hypothesis. A claim whose laws are all certified gets
  `T::S::inst`, and a claim is certified as soon as its receiver theorems
  check.
- **G15.** A routine a type takes from a default body is reflected at `T::m`,
  with the type's value first; default bodies themselves live at
  `S::default::m`.
- **G16.** `thm (T)S::law` parses in both parsers (tree-sitter: 52,127 states,
  63,221 parse actions) and is the certificate, checked by the kernel's
  definitional equality. An unqualified proof of a shared law is V1008
  "ambiguous".
- **G17.** Laws take generics of their own.
- **G18.** A law with no proof is tried with `smp` over the routines it
  names, then `unf` of them and `lia`, and V1008 names what was tried.
  `law_missing.fol` now states a law these cannot prove.

Fixtures: `widths`, `law_bound`, `law_default_body`, `law_shared`,
`law_generic`, and `law_automatic` check, and `law_ambiguous` is V1008.
`fol tool proof axioms` reports no axioms for their theorems.

The work found a backend defect: `rt::div_int` and `rt::mod_int` took only
`FolInt`, so `/` and `%` at any other width failed rustc with E0308, and
`i128`/`u128` had no echo format. Both helpers are now generic over every
width with the same faults, `i128` and `u128` echo, and
`test/apps/fixtures/width_division` divides at five widths.

**Boundaries:**

- A generic conforming type was V1003 at its claim: the next record closes
  it.
- `.narrow` from `i128`, `u64`, `u128`, or `uarch` is V1003, because the
  backend reports that value wrapped to `int`.
- Clause `fun`s at widths other than 64 stay unmounted in the logic bridge.
- A standard with a `pro` requirement, or with a law that does not elaborate
  at an abstract type, cannot be a bound.
- A theorem placed before the receiver theorems it depends on finds no
  instance.

**Record (2026-11-28): G17 done; generic conforming types.** A generic type
conforms through generic receiver routines. The typechecker accepts
`fun (Box[U])m(U)` for `typ Box(T)(S)` when its receiver binds its generics
one to one to the type's, and reads its signature at that binding. A routine
of one instance, `fun (Box[int])m()`, stays T1003 "missing required
routine", and an instance claims a generic standard `holder[T]` at its own
arguments.

Lowering names each instance after its declaration and keeps its type
arguments beside the type table. Before, `Box[int]` and a same-shaped
`Cup[int]` lowered to one type, and a call through a bound ran `Box`'s routine
for a `Cup[int]`; `.type_name` now reports `Box[int]`. Constraint calls
resolve to generic receiver routines, and the lowered package keeps the
generic record declarations and the generic routines monomorphization
replaces.

The prover models a generic record as one structure over its generics, so
`Box[int]` is `ns::Box` at `int`. A generic receiver routine is reflected
once, at `ns::Box::m`, for every `T`. Each instance is reflected from the code
the binary runs, at `ns::Box[int]::m`, and the kernel checks
`ns::Box[int]::m.generic` (the instance is `ns::Box::m` at `int`) by `rfl`, so
reflected callers read the instance as the generic routine. A lawful claim is
proved once for every `T`, by `thm (Box[T])law(T)(..)` (the type's generics
before the law's own), by the default proof, or automatically. That yields
`Box::S::law` and `Box::S::inst` over every `T`, and each instance the
workspace uses gets `Box[int]::S::law` and `Box[int]::S::inst` built from its
own routines. The V1003 refusal is deleted.

`test/proof/accept/law_generic_type.fol`, `reflect_generic.fol`, and
`law_generic_bound.fol` check; `test/proof/reject/law_generic_false.fol` is
V1004 with its goal; `fol tool proof axioms` reports no axioms. The
differential harness adds `diff::Tally[int]::score`: 38 routines, 6,607
calls, no mismatch. `examples/generic_standard_conform_m1m2` dispatches
`Box[int]`, `Box[str]`, and `Cup[int]` through a bound. **Boundaries:**

- a generic routine whose body needs an operation of its generic type (a
  bound's routine) is reflected per instance only, and a proposition that
  calls it is V1003;
- a generic parameter no field mentions does not separate instances in
  lowering, so they share one reflected instance;
- free generic routines are still not reflected.

---

# 4. Owner Decisions

| # | Decision | Recommended |
|---|---|---|
| D1 | What a breaking clause call means in compiled code (G1) | **(a)** the comparison is false, as in the rule IR, the engine, and the prover. (b) A branded fault: the prover then has to model a query as partial. (c) Refuse clause `fun`s that can break: sound, but it rejects `double` and every other checked arithmetic |
| D2 | A clause comparison against an `opt[T]` call (G5) | Holds when the call returns a value equal to the other side; `nil` is false |
| D3 | Labels of an `or`-split labelled clause (G6) | `<label>_1`, `<label>_2`, ... in source order |
| D4 | How far `lia` goes past rationals (G9) | gcd tightening only, which covers parity. Full Omega shadows are left out |
| D5 | Spelling for a law shared by two standards (G16) | `thm (T)S::law`, required only on a clash |

## 4.1 Decisions taken

The owner asked for the gaps to be done without answering section 4, so the
recommended answers are taken (2026-11-28):

- **D1:** a breaking clause call makes its comparison false in compiled code,
  as in the rule IR, the engine, and the prover.
- **D2:** a clause comparison against an `opt[T]` call holds when the call
  returns a value equal to the other side; `nil` is false.
- **D3:** the alternatives of an `or`-split labelled clause are `<label>_1`,
  `<label>_2`, ... in source order.
- **D4:** `lia` adds gcd tightening only.
- **D5:** a law shared by two claimed standards is proved as `thm (T)S::law`,
  required only on a clash.

---

# 5. Order

1. **T1** first: it is the one correctness gap.
2. **T2**: the quadratic loop hurts any program that iterates a relation.
3. **T3 and T4** in parallel: both are inside `fol-proof`'s logic bridge.
4. **T5**, then **T6**, **T7**, and **T8** in any order.
5. **T9** last: G17 is the largest item here, and it depends on T8's
   reflection coverage.

---

# 6. Definition of Done

1. Every task's gate holds, and its fixtures are under `test/logic/` or
   `test/proof/`.
2. G1 is closed: no proven theorem about a logical disagrees with a run, and
   the Proofs chapter has no caveat for it.
3. Each closed gap has a record in this plan's task, and the matching
   boundary sentence in the book is updated.
4. `make verify` passes, and `CHANGELOG.md` has a line per closed gap.

**Record (2026-11-28): the definition of done holds.** Every gate in section
3 holds, with its fixtures under `test/logic/` and `test/proof/` (G4's
multi-package fixtures under `test/logic/accept/imported_relations/` and
`test/proof/accept/imported_family/`). G1 is closed in compiled code, the
engines, and the prover alike, and the Proofs chapter's caveat is gone. Each
task has its record, and both chapters state the remaining boundaries.
`make -k verify` passes on the merged tree: 5,729 tests, 0 failures. The work
also fixed two defects outside the plan: sized-width `/` and `%`, which failed
to compile, and same-shaped generic instances, which lowered to one type.
