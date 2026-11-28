# V5 Gaps — Logicals and Prover Closure Plan

> **Status: in progress.** Section 4.1 records the decisions taken; every later
> section is written against them.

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

## T2 — Linear `each` (G2) and one copy of a `con` relation (G3)

`each` walks the relation's storage with an iterator instead of indexing it.
A `con` relation's tuples are emitted once and shared by the logic module and
the global.

**Gate:**
- the G2 fixture at 16,000 and 64,000 tuples, with each doubling costing at
  most 2.5 times as much, enforced in `make test-logic`;
- a backend test that the emitted Rust holds a `con` relation's tuples once.

## T3 — Mutual recursors (G7)

`cas` and `ind` on a member of a mutual block build the block's multi-motive
recursor. A motive that cannot be inferred is V1004 that names the mutual
block and the missing motive.

**Gate:** over mutual `even`/`odd`, the G7 theorem by `cas`, a theorem by `ind`
that supplies both motives, and the mutual parity block of the P5 corpus
re-proved by `ind`.

## T4 — Relation arguments in proofs (G8)

A relation literal in a proposition elaborates as an anonymous fact table, as
a named `con` relation does (`F.facts` with its `Decidable` instance), so
`evl` decides queries over it. The engine's input-relation path proposes terms
over that table instead of refusing.

**Gate:** `reach({ { 1, 2 }, { 2, 3 } }, 1, 3)` and
`not reach({ { 1, 2 } }, 2, 1)` by `evl`.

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

## T7 — Ghost resolution and the verdict cache (G10, G11)

- **G10:** ghost `fun`/`log` bodies resolve best-effort, as theorem statements
  do, so a body can name a prelude lemma by path.
- **G11:** a reflected routine's fingerprint folds in its callees'
  fingerprints, transitively, so a change anywhere below it misses the cache.

**Gate:** a ghost body that names `nat::add_comm`; and a fixture where
changing a callee makes `fol code check` report the caller's theorem as
proved, not cached.

## T8 — Reflection coverage (G12)

- The differential harness compares reported values, not only outcomes.
- `opt`, `vec`, `arr`, `chr`, and `str` routines get differential and theorem
  coverage, with one fixture routine each.
- Join blocks are let-bound, so a reflected term grows linearly with the CFG.

**Gate:** the harness green with the new routines; a routine with 16
sequential `if`s reflects to a term whose size grows linearly as `if`s are
added, measured in a test.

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
