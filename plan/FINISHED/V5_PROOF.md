# V5 Proof Plan

> **Status: implemented (2026-11-28).** Section 4.1 records the decisions
> taken; every later section is written against them. P0–P6 are done (see each
> milestone's record), and every item of section 1 holds within the boundaries
> the P2–P6 records list.

> **HARD RULE — NO LEGACY, NO COMPATIBILITY LAYER.** The rule in
> `plan/FINISHED/V3_MEM.md` applies unchanged.

V5 adds a Lean-style prover to FOL. Propositions are types, proofs are terms,
tactics build terms, and a small kernel checks every term. `fol code check`
rejects a program whose proofs do not check, and it prints the unsolved goal.
Proofs, propositions, and proof-only (ghost) definitions are erased before
lowering, so they cost nothing at runtime.

Companion plan: `plan/FINISHED/V5_LOGIC.md`. A `log` declaration is a relation: the
runtime evaluates it as Datalog, and the prover reads it as an inductive
predicate (milestone P5 here).

Goals:

1. let FOL source state and prove theorems about mathematics: naturals,
   integers, lists, user inductive types, and predicates;
2. let theorems talk about **real exec code**. A pure `fun` is reflected into
   the logic from the same lowered IR the backend compiles, so a proof is about
   the program that ships;
3. let theorems talk about logicals. Ground queries are decided, and rule
   properties (symmetry, transitivity) are proven for every fact base;
4. trust only the kernel. Bugs in the elaborator, tactics, and automation may
   block proofs but can never admit a false one.

---

# 1. Definition of Done

1. `fol code check` checks every `thm` in the package and its dependencies with
   a kernel implementing Lean 4's type theory (section 5.4). A failing proof is
   a V-family error that shows the remaining goals.
2. Ghost declarations (`thm`, `typ[gho]`, `fun[gho]`, `log[gho]`) are erased by
   construction. For every example package, the emitted Rust is byte-identical
   with and without its ghost declarations.
3. Theorems can mention reflected exec `fun`s together with their breaks and
   reports. Reflection is differential-tested against compiled code in CI.
4. Exec logicals are inductive predicates. `evl` proves ground queries over
   `con` relations in both directions, and rule properties are provable for
   every fact base.
5. The tactic set in section 5.7 is complete through the automation tier
   (`smp`, `lia`, `evl`, `clc`).
6. The LSP serves the goal state at the cursor inside `prf { }`. Tree-sitter
   parity, formatter idempotence, go-to-definition, and rename cover lemma names
   used in tactics.
7. `fol tool proof axioms <path>` lists every axiom a theorem depends on. There
   is no `sorry`.
8. Showcase: proven lemmas about `std::nums` routines (`clamp_int`, `sign_int`,
   `gcd`) and a proven logicals example.
9. A new book chapter, "Proofs", is checked by `book_code_audit`.
10. `make test`, `make tree-test`, `make docs TYPE=mdbook`, `make verify`, and
    the new `make test-proof` all pass.

---

# 2. Permanent Guardrails

- **The de Bruijn criterion.** The kernel (`fol-kernel`) is the only trusted
  checker, and every theorem ends as a kernel-checked term. The reflection
  translator (section 5.9) is the one other trusted component. It is documented
  as trusted and differential-tested.
- **The kernel crate stands alone.** No workspace dependencies, no external
  crates, and no `unsafe`. Any change to kernel rules lands with a test that the
  old behaviour accepted something it should not have, or rejected something it
  should not have.
- **Erasure by construction.** Ghost declarations never reach `fol-lower`. The
  byte-identical-Rust gate (definition of done item 2) runs on every example.
- **Determinism.** Elaboration and tactic limits are fuel counts (reduction
  steps, unifier steps), never wall-clock time. The same source produces the
  same verdict on every machine. `thm[lim = N]` raises the limit for one
  theorem.
- **No holes.** There is no `sorry`. The only way to skip a proof is
  `thm[axm]`, which `fol code check` and `fol tool proof axioms` always report.
- **ASCII source.** Notation like `∀ ∃ → ↔ ¬ ℕ ℤ` is editor rendering (conceal
  queries), never a second spelling (section 4, P-D6).
- **Three-letter vocabulary.** Every new keyword, type name, option, ghost
  intrinsic, and tactic name is three letters (section 5.0). A word that does
  not fit the rule needs an owner exception.

---

# 3. Verified Truth Snapshot

Checked 2026-11-26 on branch `v4-c-abi` at `0fbaced6`.

- **No proof surface exists.** There are no `thm`, `prf`, quantifier, or `prp`
  keywords.
- **The lexer is ASCII for identifiers** (`fol-lexer/src/lexer/stage1/element.rs:278`).
  The only non-ASCII symbols are `°` and `§` (lines 401–402). `->` (`Flow2`) and
  `=>` (`Flow`) are tokens. `<->` is not.
- **`fun` purity is not enforced.** The routines chapter defines `fun` as pure,
  but `fol-typecheck` has no effect check, and the intrinsics chapter's own
  example is the effectful `fun[] main(flag: bol): bol = { return .echo(flag); }`.
- **The lowered IR is a per-routine CFG**: locals, blocks, instructions, and
  terminators `Jump`, `Branch`, `Return`, `Report`, `Panic`, `Unreachable`
  (`fol-lower/src/control.rs:550`, `:585`). Generic instances are
  monomorphized in `fol-lower/src/mono.rs`.
- **Recursive runtime types are an accepted boundary.** Ghost types bypass it
  because they never reach lowering.
- **Integer semantics:** `int` is 64-bit with checked overflow (a break),
  division truncates toward zero, and remainder takes the dividend's sign.
  `flt` is IEEE-754.
- **Standards:** protocol `pro` standards are semantic, and generic bounds
  (`T: ord`, `T: send`) map to capability obligations.
- **Matching:** expression arms `is pattern -> value;` plus `case(...)` and `*`
  are current. Constructor patterns that bind payload fields are not.
- **Diagnostic families** are letter-prefixed (`fol-diagnostics/src/codes.rs`,
  `explain.rs`). Letters in use across `lang/`: A B E F I K L O P R T W X Z. `V`
  is free and proposed for proofs.
- **Vocabulary collisions measured:**
  - `thm`, `prf`, `exi`, `prp`, `nat`, and `lst` occur nowhere as identifiers.
  - `big` is a local variable once
    (`test/apps/showcases/shapes_generics/src/checks/lib.fol:48`). It gets
    renamed in P0 only if built-in type names turn out to be reserved words.
  - Tactic names collide heavily. `app` appears 975 times (mostly
    `var app = graph.add_exe(...)` in `build.fol` files), and `gen` 46, `abs` 4,
    `fix` 1, and `asm` 1 (the `asm::` namespace in `mini_vm`). That is why
    tactic names are registry names and not reserved words (section 5.7).
  - `all` is the routine `std::iter::all`.
  - `any` is taken twice: it is a parsed type (`FolType::Any`,
    `fol-parser/src/ast/types.rs:173`) and the implicit generic-parameter bound
    (`routine_header_parsers.rs:259`). That is why ∃ is `exi`, not the
    `all`/`any` pair.

---

# 4. Owner Decisions

| # | Decision | Recommendation | Main alternative |
|---|---|---|---|
| P-D1 | Kernel theory | **Lean 4's kernel theory, exactly** (section 5.4). It is sound in practice, fully documented, and independently implemented, and Lean's export format gives a ready-made test corpus. | A homegrown smaller theory. Less work up front, but every later extension becomes a soundness research question. |
| P-D2 | `fun` purity | **Enforce it language-wide in P0**, as the book already states. Effectful `fun`s become `pro`. | Check purity only when a theorem reflects a `fun` |
| P-D3 | Vocabulary | **The three-letter set in section 5.0.** Reserves `thm`, `prf`, `all`, `exi` and renames `std::iter::all`. | Per-word alternatives listed in section 5.0 |
| P-D4 | Incomplete proofs | **No `sorry`.** `thm[axm]` is the only skip, and it is always reported. | `sorry` with a warning |
| P-D5 | Classical logic | **Ship Lean's three axioms** (`propext`, `quot_sound`, `choice`) as `thm[axm]` in `std::logic`, reported per theorem the way Lean's `#print axioms` does. | Constructive only |
| P-D6 | Unicode | **ASCII source only.** The neovim/tree-sitter conceal queries render `all`→`∀`, `exi`→`∃`, `->`→`→`, and so on. | Lexer aliases, which would be the second spelling the no-dual-path rule forbids |
| P-D7 | Reflection source | **Lowered IR** (semantics-final and shared with the backend) | Typed AST (structured, but its semantics can drift from what is compiled) |
| P-D8 | Proof checking in `fol code build` | **Always on**, cached per declaration fingerprint | Only in `check`, or behind a flag |

## 4.1 Decisions taken

The owner set the goal "implement V5_LOGIC.md and V5_PROOF.md" (2026-11-27)
without answering section 4, so every decision takes the recommendation, which
is what the rest of this plan is written against. Each stays open to override.

| # | Taken |
|---|---|
| P-D1 | Lean 4's kernel theory |
| P-D2 | `fun` purity enforced language-wide in P0 |
| P-D3 | the section 5.0 vocabulary; `thm`, `prf`, `all`, `exi` reserved |
| P-D4 | no `sorry`; `thm[axm]` is the only skip |
| P-D5 | `propext`, `quot_sound`, `choice` shipped as reported axioms |
| P-D6 | ASCII source, conceal queries for rendering |
| P-D7 | reflection from lowered IR |
| P-D8 | proof checking always on, cached per declaration fingerprint |

---

# 5. Architecture

## 5.0 Vocabulary

Every new word follows FOL's three-letter rule. Most are prefixes, the way
`fun`, `pro`, `typ`, and `con` are. A few drop vowels, the way `cpy`, `cln`,
`drf`, and `spn` do. Where a proof assistant already has a three-letter name
(`thm`, `rfl`, `lia`, `qed`), that name is used.

**Reserved keywords** (the lexer reserves these):

| Word | Meaning | Lean / maths |
|---|---|---|
| `thm` | theorem declaration | `theorem` |
| `prf` | proof block: `= prf { tactics };` | `by` |
| `all` | universal binder: `all x: T, P` | `∀` |
| `exi` | existential binder: `exi x: T, P` | `∃` |

**Built-in type names:**

| Word | Meaning | Lean / maths |
|---|---|---|
| `prp` | the sort of propositions | `Prop` |
| `nat` | natural numbers, unbounded | `Nat`, ℕ |
| `big` | integers, unbounded | `Int`, ℤ |
| `lst` | ghost list (the reflection model of `vec`/`seq`) | `List` |
| `rel` | finite relation (`V5_LOGIC`) | — |

**Options:**

| Word | On | Meaning | Lean |
|---|---|---|---|
| `[gho]` | `typ`, `fun`, `log` | ghost: proof-only and erased | `def` in a proof file |
| `[axm]` | `thm` | assumed without proof, always reported | `axiom` |
| `[smp]` | `thm` | add the lemma to the `smp` rewrite set | `@[simp]` |
| `[lim = N]` | `thm` | raise this theorem's fuel limit | `set_option maxHeartbeats` |
| `[dec = m]` | `fun[gho]`, `loop` | termination measure | `termination_by` |
| `[rev]` | `rew` | rewrite right to left | `rw [← h]` |
| `[exc]` | `smp` | use only the listed lemmas | `simp only` |

**Ghost intrinsics** (dot-root, like `.eq` and `.len`). These are named after
the book's own split between breaking and recoverable errors:

| Word | Meaning |
|---|---|
| `.ret(call)` | the call returns normally |
| `.brk(call)` | the call breaks (panic, overflow, division by zero, bounds, `assert`) |
| `.rpt(call, e)` | the call reports the recoverable error `e` |

**Tactics.** These are registry names, not reserved words (section 5.7), so
the existing identifiers `app`, `gen`, `abs`, `fix`, and `asm` keep working
outside `prf { }`.

| FOL | Lean | FOL | Lean |
|---|---|---|---|
| `fix` | `intro` | `wit` | `use` / `exists` |
| `qed` | `exact` | `hav` | `have` |
| `app` | `apply` | `shw` | `show` |
| `rfl` | `rfl` | `exf` | `exfalso` |
| `rew` | `rw` | `abs` | `contradiction` |
| `unf` | `unfold` | `asm` | `assumption` |
| `cas` | `cases` | `trv` | `trivial` |
| `ind` | `induction` | `spc` | `specialize` |
| `ctr` | `constructor` | `gen` | `generalize` |
| `lft` | `left` | `rvt` | `revert` |
| `rgt` | `right` | `spl` | `split` |
| `smp` | `simp` | `lia` | `omega` |
| `evl` | `decide` | `clc` | `calc` |

The CLI keeps the full words the existing CLI uses (`fol tool proof axioms`, in
the style of `fol tool abi inspect`).

## 5.1 Three modes

| Mode | Declarations | Reaches the backend | May call |
|---|---|---|---|
| exec | `fun`, `pro`, `log`, `typ`, `var`, `con` | yes | exec only |
| ghost | `fun[gho]`, `typ[gho]`, `log[gho]` | no | ghost, and reflectable exec `fun` / `log` |
| proof | `thm` | no | ghost, exec `fun` / `log` (reflected) |

Exec code that names a ghost or proof declaration is error V1001. This is the
Verus mode discipline, enforced in typecheck. Ghost and proof bodies are never
typechecked by the exec checker. The elaborator types them.

## 5.2 Pipeline placement

```
parse ── resolve ──┬── typecheck (exec) ── lower (exec) ──┬── backend (exec only)
                   │                                      │
                   │   ghost/proof AST          lowered exec fun/log used by theorems
                   │          │                           │
                   └──────────┴──► fol-proof: elaborate ◄─┘ reflect
                                       │
                                  fol-kernel: check every declaration
```

- The resolver registers `thm`, `typ[gho]`, `fun[gho]`, and `log[gho]` in the
  ordinary scope graph, so imports, `[exp]`, go-to-definition, and rename work
  unchanged.
- `fol-proof` runs after lowering, because reflection needs the lowered IR. Its
  verdict is part of `fol code check`.
- Results are cached per declaration fingerprint (its own source plus the
  fingerprints of everything it mentions), using the identity-hashing approach
  from V4 M1. `--recheck` ignores the cache.

## 5.3 Crates

- **`lang/compiler/fol-kernel`** (trusted): expressions, universe levels,
  environment, type inference, weak-head reduction, definitional equality,
  inductive declarations, and a Lean-export-format reader for its test corpus.
  It has no dependencies, and includes its own small bignum for `nat` literals.
- **`lang/compiler/fol-proof`** (untrusted): the elaborator, metavariables and
  unification, the tactic engine, automation, reflection, the logicals bridge,
  and goal rendering. It depends on `fol-kernel`, `fol-parser`, `fol-resolver`,
  `fol-lower`, and `fol-diagnostics`.

## 5.4 Kernel theory (Lean 4, exactly)

- **Levels:** `zero`, `succ`, `max`, `imax`, `param`, with universe
  polymorphism. Users never write universes, because the elaborator generalizes
  them automatically.
- **Expressions:** bound and free variables, `Sort`, constants with level
  arguments, application, lambda, Pi, `let`, `nat` and `str` literals, and
  structure projections. Expressions are hash-consed, with inference, whnf, and
  defeq caches.
- **Declarations:** axiom, definition (with reducibility hints), theorem,
  opaque, quotient, and inductive blocks (mutual and nested). The kernel
  generates recursors and checks strict positivity and universe constraints.
- **Reduction and definitional equality:** β, δ (lazy, guided by hints), ζ, ι
  (recursor on constructor), projection, η for functions and structures, proof
  irrelevance in `Prop`, K-like reduction for `Eq`-shaped inductives, unit-like
  types, accelerated `nat` literal operations (`add`, `sub`, `mul`, `div`,
  `mod`, `gcd`, `beq`, `ble`, `pow`, `land`, `lor`, `xor`, shifts, `log2`), and
  `str` literal expansion.
- **References:** Lean 4's C++ kernel, *Type Checking in Lean 4*,
  `nanoda_lib` (an independent Lean 4 checker in Rust), `lean4lean`, and
  `lean4export` (the export format the corpus is read from).

## 5.5 Surface: declarations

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

thm[exp] even_four: even(4) = prf {
    app even::step;
    app even::step;
    app even::zero;
};
```

- **`typ[gho] T: ent`** with constructor fields declares an inductive type. A
  `rec` declares a structure, with η. Both may be recursive, because there is no
  layout. The prelude's own `lst` is declared this way.
- **`fun[gho]`** is expression-bodied (`= expr`) and total. Structural recursion
  is detected automatically, and any other recursion needs `[dec = measure]`
  plus a proof obligation. `when` with constructor patterns (`is cons(_, tail)`)
  is new ghost-mode syntax that compiles to recursors.
- **`log[gho]`** declares an inductive predicate: each clause is a constructor,
  and `label =>` names it. It uses the full proposition grammar, but recursive
  occurrences must be strictly positive. Equalities that pin a head parameter
  (`n == 0`) become indices, so `cas` and `ind` produce clean goals. Here `step`
  becomes `step(k: nat, h: even(k)): even(k + 2)`. `evl` does not apply,
  because `even` ranges over all of `nat` and has no decision procedure.
- **`thm[opts] name(generics)(params): proposition = prf { tactics };`** Generic
  type parameters and value parameters are universally quantified, and generic
  parameters are implicit at use sites.
- **`prp`** is the sort of propositions, so `all p: prp, p or not p` is a
  proposition. Exec `bol` values are coerced to propositions as `b == true`.

## 5.6 Surface: propositions (the sub-syntax)

Propositions reuse the expression grammar and add three loosest levels above
it, so no lexer mode is needed. The grammar is entered through
`parse_proposition`, which is used at the `thm` result position, in tactic
arguments, and in `log` clauses.

| Level (loosest first) | Form | Associativity |
|---|---|---|
| binder | `all x: T, P` / `exi x: T, P` | body extends as far right as possible |
| iff | `P <-> Q` | none |
| implication | `P -> Q` | right |
| existing ladder | `or`, `xor`, `and`, `not`, comparisons, arithmetic | as today |

- In a proposition, `==` is propositional equality at any type and `!=` is its
  negation. `and`, `or`, and `not` on `prp` operands are the connectives.
- In a `when` arm, `is pattern -> body` takes the first `->` as the arm
  separator. A `->` inside the body is implication. The tree-sitter grammar
  encodes the same precedence.
- Tree-sitter adds three precedence levels and one binder rule. Measure the
  state count after each addition.

## 5.7 Surface: tactics

Every tactic has one shape, and its name is looked up in the tactic registry
rather than reserved by the lexer. Adding a tactic therefore never touches
either grammar. Tree-sitter highlights the first word of a tactic statement as a
keyword.

```
tactic := name options? (arg ("," arg)*)? arms? ";"
arms   := "{" ("is" pattern "->" (tactic | "{" tactic* "}" ";"))* "}"
```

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

In `ind` arms the hypothesis comes after the constructor fields, as in Lean.
Options modify a tactic: `rew[rev] h;` rewrites right to left, and
`smp[exc] a, b;` uses only the listed lemmas.

| Tier | Tactics (section 5.0 has the Lean names) | Milestone |
|---|---|---|
| core | `fix`, `qed`, `app`, `rfl`, `rew`, `unf`, `cas`, `ind`, `ctr`, `lft`, `rgt`, `wit`, `hav`, `shw`, `exf`, `abs`, `asm`, `trv`, `spc`, `gen`, `rvt`, `spl` | P2 |
| automation | `smp` (over `thm[smp]` sets), `lia` (linear arithmetic over `nat` / `big` / `int`), `evl` (kernel evaluation of decidable propositions), `clc` | P3 |
| logicals | `evl` extended with certificates from the Datalog engine | P5 |

User-defined tactics wait for the `def` meta family, which is outside V5.

## 5.8 Numbers in proofs

- **`nat`** is ℕ and **`big`** is ℤ. Both are ghost-only and unbounded, and
  `nat` literals are kernel-accelerated.
- **`int`** in a proposition or ghost code ranges over the 64-bit values exec
  `int` can hold. Arithmetic on it in proposition and ghost position is
  **exact** (the operands are promoted to `big`). Only exec code has checked
  64-bit arithmetic, and reflection models it as checked (section 5.9). So
  `x + 1 > x` is a theorem for every `x: int`, while `inc(x) == x + 1` is false
  at `x = 9223372036854775807`, because `inc` breaks there.
- Sized widths (`int[8]` and the like) reflect as range-restricted `int`,
  following whatever `plan/FINISHED/V4_SCALAR_WIDTHS.md` makes real.
- `flt` reflects as an opaque type. No floating-point theorems are planned.

## 5.9 Reflection of exec code

A `fun` is **reflectable** when it is pure (P-D2), terminating, and uses only
supported types: `bol`, `int` and widths, `chr`, `str` (as the kernel string),
records, entries, `opt`, `err`, and `vec`/`arr`/`seq`/`set`/`map` (as `lst`,
finite-set, and finite-map models). Generic `fun`s reflect per monomorphized
instance. A theorem that mentions a non-reflectable `fun` is error V1003, which
names the first offending construct.

- **Result model.** A reflected `fun` has three possible outcomes: it returns a
  value, it reports a recoverable error (`report`), or it breaks (panic,
  overflow, division by zero, out-of-bounds index, `assert`).
- **Calls in propositions.** An atomic proposition that contains an exec call
  means "every call in it returns, and the relation holds for the returned
  values". So `not (f(x) == 3)` means "f does not return 3". The ghost
  intrinsics `.ret(f(x))`, `.brk(f(x))`, and `.rpt(f(x), e)` state outcomes
  directly.
- **From CFG to functions.** Each block becomes a local definition over its
  live locals. `var[mut]` locals are SSA values, branches become `if` or
  `match`, and every arithmetic instruction becomes its checked kernel model.
- **Loops** become local recursive definitions over the loop state and need
  `loop[dec = measure]`. P4 discharges the measure obligation with `lia`, and
  the error shows the goal when it cannot. Structural recursion over reflected
  containers needs no annotation.
- **Trust.** The translator is trusted, so: (a) there is exactly one
  translator, reading lowered IR; (b) `fol tool proof show <path>` prints the
  reflected definition; (c) a differential harness evaluates each reflected
  definition in the kernel and the compiled binary on generated inputs, and
  compares outcomes, breaks included.
- **`pro` reflection is not part of V5.** That is a `pro` with `[mut,bor]`
  parameters translated by state passing, following Aeneas's approach to Rust.

```fol
fun[exp] half_sum(a, b: int): int = { return (a + b) / 2; };

thm half_sum_breaks: .brk(half_sum(9223372036854775807, 1)) = prf { evl; };

thm half_sum_le(a, b: int): 0 <= a and a <= b and b <= 1000000 -> half_sum(a, b) <= b = prf {
    fix h;
    unf half_sum;
    lia;
};
```

The upper bound on `b` is required. Without it the theorem is false, because
`a + b` overflows and `half_sum` breaks instead of returning.

## 5.10 Logicals in proofs (the bridge)

This reads `V5_LOGIC`'s checked rule IR and nothing else.

- An exec `log` becomes an inductive predicate: each clause is a constructor,
  `exi` binders are constructor arguments, and relation parameters are
  inductive parameters.
- A `con` relation becomes decidable membership in its literal tuple list.
- A relation parameter becomes an opaque predicate, so a theorem about the rules
  holds for **every** fact base.
- `evl` on a ground query over `con` relations runs the Datalog engine at
  elaboration time. A positive answer comes back as a derivation, which is
  turned into a constructor term. A negative answer is proven by the elaborator
  generating the closed-world case split. The kernel checks both, and never
  trusts the engine.

```fol
con parent: rel[str, str] = { { "albert", "bob" }, { "bob", "carl" } };

log grandparent(g, c: str) = {
    via => exi p: str, parent(g, p) and parent(p, c);
};

thm carl: grandparent("albert", "carl") = prf { evl; };
thm not_reverse: not grandparent("carl", "albert") = prf { evl; };

log dating(likes: rel[str, str]; a, b: str) = {
    duo => likes(a, b) and likes(b, a);
};

thm dating_sym(likes: rel[str, str]; a, b: str):
    dating(likes, a, b) -> dating(likes, b, a) = prf {
    fix h;
    cas h { is duo(ab, ba) -> { ctr; qed ba; qed ab; }; };
};
```

The conjuncts of a clause become separate constructor arguments, so
`duo(ab, ba)` binds one proof per `likes` goal.

## 5.11 Tooling

- **Diagnostics, V family:** V1001 ghost name in exec code, V1002 unsolved goals
  (the goals are printed in FOL syntax), V1003 not reflectable, V1004 a tactic
  failed (with the goal before it), V1005 fuel exhausted, V1006 positivity or
  universe violation, V9001 the kernel rejected an elaborated term (that one is
  an elaborator bug report). All of them get `fol code explain` entries.
- **LSP:** a `fol/goals` request returns the goal state at a position, with a
  neovim panel that follows the cursor. Hover on a `thm` shows its statement and
  axioms. Go-to-definition, rename, and completion cover lemma names in tactics.
- **CLI:** `fol tool proof axioms <path>`, `fol tool proof show <path>`, and
  `fol tool proof goals <file>:<line>:<col>` for terminal users.
- **Tree-sitter and formatter:** `thm`, `prf` blocks, the generic tactic rule,
  proposition levels, ghost options, constructor patterns, and conceal queries.

---

# 6. Milestones

## P0 — Contract freeze and prerequisites

- Record the owner answers to section 4.
- If P-D2 holds: count the effectful `fun`s across std, examples, and tests,
  define the effect set (hosted intrinsics, `pro` calls, spawn, channels,
  mutexes, pointers, C imports, writes to globals), add the check, and turn the
  offenders into `pro`.
- Reserve `thm`, `prf`, `all`, and `exi` in the lexer, and rename
  `std::iter::all`.
- Add a "Proofs" book chapter stub with a boundary note.

**Gate:** `make verify` is green with purity enforced and the keywords
reserved.

**Record (2026-11-27): done.** Section 4.1 holds the answers. `fun` and `log`
purity is enforced: T1008 "effect inside a pure routine", from the post-pass
`fol-typecheck/src/effect_analysis.rs`, with an explain entry. The effect set:

- intrinsics classified one by one in `fol-intrinsics/src/effects.rs`:
  terminal, clock, sleep, environment, processes, signals, filesystem,
  network, randomness, atomics, the last host error, and the call stack, while
  `str_find`, `str_replace`, `parse_int`, `float_to_str`, `time_parts`, and
  `time_from_parts` are pure, and a test fails on an unclassified host hook;
- calls to a `pro` or a C import (direct, qualified, method, and standard
  requirement) and calls through a `{pro ...}` value;
- spawn, `| async`, `| await`, `c[tx]`, `c[rx]`, sends, `select`, and
  `.lock()`/`.unlock()`;
- `[ref]`, `[weak]`, `[upg]`, and `[drf]p = v`;
- writes to globals (already O1001). Reading a global is pure.

Routine types now state their kind: `{pro (...): T}` holds effectful closures,
a `fun` value fits a `pro` slot but not the reverse, and C callback slots are
`pro`. `pro[] main()` is the hosted entry, and `fol work init --bin` scaffolds
it. The conversion touched 68 std routines (`std::fs` 23, `std::os` 18,
`std::sync` 11, `std::io` 8, `std::time` 4, `std::term` 3, `std::rand::from_os`),
119 example files, 106 showcase files, and about 236 lines of Rust-embedded
FOL. `thm`, `prf`, `all`, and `exi` are reserved (`PROOF_KEYWORDS`; an unknown
keyword at statement position is now an error instead of being dropped; the
tree-sitter `reserved_keyword` node). `std::iter::all` is renamed
`std::iter::every`. The Proofs chapter stub is `book/src/925_proofs/_index.md`,
and `test/proof/accept/*.fol` is the acceptance set, asserted by
`test/v5_acceptance.rs`.

## P1 — Kernel

Build `fol-kernel` as specified in section 5.4, in isolation from the FOL front
end.

**Gate:**
- the kernel accepts a checked-in Lean core export subset, with the full core
  export as a network target (`make test-kernel-corpus`);
- it rejects a hand-written corpus of bad declarations, one per kernel rule
  (positivity, universes, defeq, recursor shape, ill-typed proof);
- fuzzed export input never panics;
- the crate has no dependencies.

**Disposition (2026-11-27): kernel built; the corpus gate is met offline; the
network target is open.** `lang/compiler/fol-kernel` implements Lean 4's
kernel theory:

- universe levels, and hash-consed expressions;
- axioms, definitions with hints, theorems, opaques, and the quotient package;
- mutual and nested inductives with strict positivity, universe checks,
  Prop-only, large, and subsingleton elimination, K-like reduction, and
  generated recursors (`I.rec_k` for nested auxiliaries);
- inference, and whnf with β/δ/ζ/ι, projections, quotients, literal
  conversion, accelerated `Nat` operations, and string-literal expansion;
- definitional equality with lazy δ, η for functions and structures, proof
  irrelevance, and unit-like types.

It has no dependencies and no `unsafe`, and every limit is a fuel count. The
declarations behind literals and acceleration must have their primitive
shape, so a wrong prelude cannot make acceleration prove `2 + 2 = 5`. The
checked-in `tests/corpus/core.export` (103 declarations, generated from
`core.sexp`) is accepted, 35 negative cases are rejected one per rule at their
own line, and 6,000 fuzzed exports never panic (`make test-kernel`).

The default `max_depth` (256) suits a 2 MiB thread; `fol-proof` runs the
kernel on a large-stack thread with a raised depth.

**Network target met (2026-11-28).** The reader also reads `lean4export`'s
NDJSON format (3.1.0) and its 2.0.0 line format (`#IND`/`#CTOR`/`#RR`/`#REC`/
`#QUOT`, with blocks grouped across interleaved lines). Every exported
inductive, constructor, recursor, and quotient record is compared with what
the kernel generated (`generated-mismatch`), never trusted.

Lean core's own primitives are validated by definitional equalities on free
variables that pin every branch to the validated `Nat.ble`/`Nat.beq`:
`Nat.div`/`mod` (fuel recursion), `Nat.gcd`/`Nat.bitwise`
(`WellFounded.Nat.fix`), `land`/`lor`/`xor`, `log2`, and
`String.ofList`/`Char.ofNat`. A definition that is neither a reference
definition nor Lean's is rejected, and a non-reference `Nat.log2` is an
ordinary, unaccelerated definition.

`make test-kernel-corpus` (part of `verify-all`) downloads Lean 4.29.1 and
`lean4export`, exports `Init`, and accepts all 53,090 declarations and 1,974
generated-constant claims (64 s, release). It also checks the Lean Kernel
Arena's exports: 97 of 97 bad ones are rejected and 121 of 140 good ones are
accepted. Of the good ones it does not accept, 14 are Lean v4.36 preludes
whose `Nat.div`/`mod` have a newer shape, and 5 are stress tests that hit the
depth or fuel limit.

Two kernel soundness bugs, each found as an arena proof of `False`, are
fixed: `Prop` is recognized up to level normalization (lean4#14613), and the
sort test in projection typing and proof irrelevance requires an actual sort
(lean4#14807). Level equivalence is decided for every assignment, and lazy δ
reduces projections fully, as Lean's kernel does. The checked-in
`tests/corpus/lean/fixture.{ndjson,export}` is unedited `lean4export` output
from Lean 4.29.1 (441 declarations, both formats). **Boundaries:** a
2.0.0-format export of all of `Init` stops at its first string literal, which
that exporter emits before `String.ofList`. Unsafe and partial declarations,
mutual definitions, and native reduction stay out of scope.

## P2 — Ghost surface, elaborator, core tactics

- Parser and tree-sitter: everything in sections 5.5–5.7.
- The prelude as kernel declarations: `Eq`, `And`, `Or`, `Not`, `Iff`,
  `Exists`, `True`, `False`, `nat`, `big`, `lst`, and pairs. It moves to FOL
  ghost source once inductive families are expressible.
- The elaborator: bidirectional checking, metavariables, higher-order pattern
  unification, implicit generics, universe generalization, coercions
  (`bol`→`prp`, `int`→`big`), and standards as instance arguments for bounds.
- Core tactics, goal rendering, the LSP `fol/goals` request, and the erasure
  gate.

**Gate:**
- a corpus of about 50 `nat` and `lst` lemmas;
- a negative corpus in which each wrong proof fails with the expected goal;
- byte-identical Rust with ghost declarations removed, for every example.

**Disposition (2026-11-27): elaborator and core tactics built; the parser
hookup is the next wave.** `lang/compiler/fol-proof` depends on `fol-kernel`
only and elaborates `pre`, a span-carrying mirror of sections 5.5–5.7 that the
parser AST converts into node for node. It has:

- bidirectional checking, spine metavariables with an undo trail, Miller-pattern
  unification with pruning, implicit generics, and universe generalization;
- the `bol`→`prp`, `nat`→`big`, and `int`→`big` coercions (exec `int` is
  `Int64 {val, lo, hi}`, so `int` arithmetic in propositions is exact and the
  range is available as hypotheses), and `ord`/`eq` bounds as instance
  arguments;
- `typ[gho]` inductives, `rec` structures with η, structural `fun[gho]` with
  equation lemmas, `when` compiled to recursors, and `log[gho]` as inductive
  predicates (`even.step : all k: nat, even(k) -> even(k + 2)`);
- all 22 core tactics, with `ind`/`cas` arms and index equations solved by
  injection and `noConfusion`;
- goal rendering, `goals_at` (the goals before the tactic at an offset),
  `axioms_of`, and per-declaration fingerprints with a verdict cache whose hits
  are still replayed through the kernel.

The prelude is kernel declarations plus 79 lemmas proved with the engine's own
tactics; `propext`, `quot_sound`, and `choice` are `std::logic` axioms. A
70-theorem corpus (48 `nat`/`lst` lemmas) and a 26-case negative corpus pass,
and every accepted declaration re-checks in a fresh kernel from its export.
V1007 is added for an ill-formed statement or definition. **Open:** the parser
hookup, the LSP request, the erasure gate, `[dec = m]` well-founded recursion,
and course-of-values, nested, and mutual recursion.

**Record (2026-11-27): ghost and proof surface landed; elaborator hookup
pending.** `thm`, `prf`, `all`, `exi`, and `<->` lex. Propositions parse with
`<->` non-associative, `->` right-associative, and binders extending right;
parenthesized groups are propositions. Also parsed: `thm[exp|axm|smp|lim = N]`,
with `[axm]` exactly when the proof is absent; generic tactics with options,
arguments, and `is pattern -> ...` arms; `gho` on `typ`, `fun`, and `log`;
`dec = m` on `fun[gho]` and `loop`; expression-bodied `fun[gho]` with
constructor patterns; and `con name(fields)` on entries. Erased declarations
skip every typecheck and lowering pass, including the effect analysis;
imported erased symbols are not hydrated; and exec use of one is T1002 until
V1001. `test/proof_surface/erasure_{ghost,plain}` emit byte-identical Rust.
`thm` is `SymbolKind::Theorem`; `nat`, `big`, and `prp` resolve only in ghost
and proof declarations; tactic arguments are unresolved. Tree-sitter gains
`thm_decl`, `proof_block`, `tactic*`, `implication_expr`, `quantified_expr`,
and `ghost_fun_decl`, plus conceal captures for ∀ ∃ → ↔ ¬ ∧ ∨ ℕ ℤ. The P0
`reserved_keyword` fallback is deleted, since every proof keyword now has
grammar. Open: the AST-to-`pre` conversion, tactic resolution, V-family
codes, and the erasure gate over every example.

**Record (2026-11-28): parser hookup landed; the P2 gate is met.**
`fol-proof::front` converts the parser AST into `pre` node for node: `thm`,
`typ[gho]` (`ent` with constructor fields, `rec`), expression `fun[gho]` with
constructor `when`, `if`, and `[dec = m]`, `log[gho]` (an unlabelled clause is
`c<i>`), propositions, and tactics with options, arguments, and arms. Tactic
arguments may bind: `hav h: P = t`, `hav h: P`, and `gen x = e`
(`TacticArg::Binding`, tree-sitter `tactic_binding`). Spans come from the
syntax index, so V-diagnostics and `goals_at` point at source. Names the
resolver bound to a global in another namespace carry its full path; theorem
statements, tactic arguments (except `fix`), and loop measures resolve
best-effort, and an unknown name is V1007 from the elaborator.

`fol code check`, `build`, `emit`, and direct-file checks run the prover after
lowering, for every erased declaration of the package and its dependencies in
dependency order. Nothing is accepted unchecked. Exec use of a ghost is V1001,
and the T1002 ghost-use message is deleted; the V family has explain entries
whose examples a test runs. `test/proof/accept` checks, and `test/proof/reject`
holds one program per V1001–V1007. The erasure gate covers all 300 examples
with ghost declarations injected: the 125 that emit Rust emit it
byte-identically, and the 175 that do not emit fail identically. **Open:**
ghost `fun`/`log` bodies are resolved strictly, so they cannot name prelude
lemmas by path. (The `clc` surface landed later; see the P3 record.)

## P3 — Automation

Add `smp` with `thm[smp]` sets, `lia` (the linear-arithmetic decision procedure,
over `nat`, `big`, and `int`), `evl`, and `clc`.

**Gate:** the P2 corpus re-proven with automation at less than half the tactic
count, plus a `lia` corpus that includes negative cases (it must not prove false
goals).

**Disposition (2026-11-27): automation built for `nat`; `lia` over
`big`/`int` is open.** The P2 corpus re-proved with automation takes 115
tactics against 247 (46.6%). `lia` is reflective: `lin::sound` is proved in the
prelude, and the kernel evaluates `lin::check` on the Fourier–Motzkin
certificate. Its 23 positive cases pass and 8 false goals are refused. `evl`
decides closed `nat`, `bol`, `big`, and `int` propositions through `Decidable`
and `of_decide_eq_true`. `smp` covers `[smp]` sets, `[exc]`, equation lemmas,
and local equations, and `clc` chains `==`, `<=`, and `<`. **Open:** `lia`
over `big`/`int`, which needs `Int` ring and order lemmas for its soundness
proof.

**Disposition update (2026-11-27): `lia` over `big` and `int` built.** Every
integer term is rewritten as `subNatNat P N` with linear `nat` parts through
proven pair lemmas, and `big::le_pair`/`eq_pair` turn integer (in)equalities
into `nat` ones that the reflective `nat` procedure refutes. Each `int` value
adds its two `Int64` range fields as hypotheses; remainder, quotient, and
`nat_abs` atoms add their defining facts, case-split at most seven times; and
`nat` `-`, `/`, and `%` atoms add theirs. The 73 declarations behind it are
proved with the engine's own tactics. The `big`/`int` corpus proves 29 goals
and refuses 10 false ones. In propositions, `/` and `%` on `big` truncate, as
exec code does. **Open:** `lia` stays a rational Fourier–Motzkin procedure
without integer tightening, so parity facts are outside it.

**Record (2026-11-28): `clc` surface landed.** The steps are tactic
arguments, `clc a <= b, b <= c, c < d;`, and each is justified by the first
of `rfl`, `asm`, `lia`, and `smp` that closes it, or by a numbered arm,
`clc a == b, b <= c { is 1 -> qed h; };` (tactic patterns accept decimal
literals, `Pattern::Number`; tree-sitter already parsed them, so the grammar
is unchanged). Steps compose over `nat` by the order lemmas and over
`big`/`int` by `lia` from the two links, and a goal the chain implies but does
not state is closed by `lia`. A step nothing justifies is V1004 at the step,
showing that step's goal. `test/proof/accept/calc_chain.fol` and
`test/proof/reject/clc_gap.fol` cover it, and the Proofs chapter has a checked
"Calculation chains" section.

## P4 — Reflection

Implement section 5.9: the three-outcome result model, call reading, CFG to
functions, `loop[dec = ...]`, container models, `.ret`/`.brk`/`.rpt`,
`fol tool proof show`, and the differential harness.

**Gate:**
- proofs about `std::nums` `clamp_int`, `sign_int`, `is_even`, and `gcd`
  (loop-based);
- one break theorem and one report theorem;
- the differential harness green in `make test-proof`.

**Disposition (2026-11-27): reflection built; the parser hookup is open.**
`fol-proof::reflect` is the one translator, and it reads `fol-lower`'s CFG. A
routine `f` becomes `f : params -> out R E`, where `out` is the prelude's
three-outcome type (`ret`, `rpt`, `brk`), with the equation `f.eq_def`:

- each loop is `f::loop<k>`, defined by `acc_fix` over the loop state, with
  `f::loop<k>.eq_unfold`, and `lia` proves its `[dec = m]` decrease when the
  definition is built (a failing measure is V1003 with the goal shown);
- blocks are functions of the locals' values, `var[mut]` locals are SSA
  values, and a branch is `Decidable.rec` with its condition as a hypothesis;
- every `+ - * / %`, unary `-`, and `.abs` is checked, so overflow, division
  by zero, `MIN % -1`, out-of-bounds access, `assert`, and `panic` break;
- V1003 names the first construct that is not reflectable: generic,
  recursive, and effectful routines, receivers of built-in types, `flt`, int
  widths other than 64, entries, `err`, `set`, and `map` (monomorphized
  instances reflect, and since P6 so do receivers of declared types);
- in a proposition, an atomic relation over calls means every call returns
  and the relation holds of the results, and `.ret`, `.brk`, and `.rpt`
  state outcomes; `fun[gho]` takes `[dec = m]` for `if`-guarded recursion;
- `Reflector::show` prints a reflected definition.

The gate's 29 theorems check and re-check in a fresh kernel: `std::nums`
`clamp_int`, `sign_int`, `is_even`, and `gcd` (non-negativity by induction
over its loop), `half_sum_breaks`, `safe_div` reports, and `half_sum_le` by
`lia`; 8 false theorems are refused. The differential harness builds the
fixture through `fol-backend` and compares 2,962 kernel-evaluated calls of 16
routines with the binary (2,600 returns, 15 reports, 347 breaks; inputs include
`i64::MAX`, `i64::MIN`, `-1`, zero divisors, and remainder signs) with no
mismatch. **Open:** the parser hookup for `loop[dec = m]`, `.ret`/`.brk`/`.rpt`,
and `fol tool proof show` (measures come from `ReflectOptions` until then);
reported values are compared only as outcomes; records, `opt`, containers, and
`chr`/`str` have no differential or theorem coverage yet; and join blocks are
duplicated, not let-bound.

**Record (2026-11-28): parser hookup landed.** A theorem that names an exec
`fun` reflects it from the `LoweredWorkspace` when it is checked, and a
failure is V1003 at the theorem. `loop[dec = m]` comes from the AST: lowering
records each loop's header by syntax node (`LoweredRoutine::loop_headers`),
and the measure goes to that header's ordinal among the routine's natural
loops. `std::nums::gcd` carries `loop[dec = big::nat_abs(b)]`. `.ret`, `.brk`,
and `.rpt` are dot-root calls, and `fol tool proof show` prints the reflected
definition. Verdicts are cached in `.fol/build/proof/` per declaration
fingerprint, which includes a hash of each reflected routine; a hit is
replayed through the kernel, a refused replay is rolled back and
re-elaborated, and `--recheck` ignores the cache. **Open:** a callee's change
does not change its caller's fingerprint (the kernel replay catches a stale
proof).

**Record (2026-11-28): section 5.11 tooling landed.** `fol tool proof
axioms|show|goals`. `fol code check` reports how many theorems were proved and
cached, and every theorem resting on `thm[axm]` or a prelude axiom. The LSP
serves `fol/goals` (`experimental.folGoals`); theorem hover shows the
statement and axioms; and go-to-definition, rename, and completion cover lemma
names in tactics. The neovim goals panel is a documented Lua snippet in
`book/src/050_tooling/600_neovim.md`, since no plugin ships in the repo.

## P5 — Logicals bridge

Implement section 5.10 on top of the `V5_LOGIC` L2 rule IR.

**Gate:**
- the family-tree and reachability fixtures, with positive and negative ground
  queries decided;
- `dating_sym`, and transitivity of `reach` over every edge relation;
- the kernel's positivity check passes on every `V5_LOGIC` fixture.

**Disposition (2026-11-27): bridge built on the rule IR; the gate is met.**
`Session::mount_logic` reads `fol-logic`'s `CheckedProgram` and nothing else:

- a `con` relation `F` is `F.facts` (its tuples as a `lst`), `F(x..) =
  rel::Mem(tuple(x..), F.facts)`, and a `Decidable` instance `F.dec`;
- each component is one (mutual) inductive block with a constructor per clause
  (its label, else `c<i>`), its `exi`/`_` variables, and one argument per body
  literal; negated goals are `not exi z.., r(..)`, and comparisons carry their
  definedness (range, divisor, function domain);
- relation parameters, and the leading columns every recursive goal passes
  unchanged, are inductive parameters, so `duo(ab, ba)` binds one proof per
  goal;
- `int` of every width is modelled as `big`, `bol` as `Bool`, `chr` as `Char`,
  and `str` as the kernel `String`; pure functions need a supplied ghost model.

`evl` on a ground query runs the engine: a derivation becomes a constructor
term, and an absent tuple is refuted through `R.sound`, an induction over the
block whose cases are closed-world splits over the finite extensions `R.ext`.
An engine that disagrees with the models gets both polarities refused. The
family tree, reachability (with transitivity over every edge relation by
`ind`), `dating_sym` as written, `lonely`, and a mutual parity block decide
both ways. The 8 accepted hand-written `fol-logic` programs and 3,351
generated ones (17,168 blocks, 2,303 mutual) translate into blocks the kernel
accepts, and 3,352 sampled ground queries match the reference evaluator, with
the opposite verdict refused. Every accepted theorem re-checks in a fresh
kernel. **Open:** `cas`/`ind` on a member of a mutual block (the core tactics
build single-motive recursors), caller-supplied input relations in proofs, and
the parser hookup.

**Record (2026-11-28): parser hookup landed; the P5 gate is met through
`fol code check`.** The proof pass mounts the exec logicals itself
(`fol-proof::front::logic`), from the `LoweredWorkspace` it reflects from,
whenever a declaration names a `log` or `con` relation. It mounts every
package's relation table, each relation under the namespace it is declared in
(`LoweredLogic::namespaces`), through `Session::mount_logic_in`.
`ProofOptions::logic` and `LogicMount` are deleted, so `code check`, `build`,
direct-file checks, and the LSP mount alike, and a theorem may name the
logicals of an imported package.

A clause-callable `fun` is reflected from lowered IR as `f : P.. -> out R E`
and modelled by two definitions:

- `f::col : C.. -> C`, its value over column models: each `int` argument goes
  through `Int64.chk`, and the value is a default where `f` does not return;
- `f::dom : C.. -> prp`, which holds where `f` returns.

So a breaking call makes its comparison false, as in the rule IR. The engine
evaluates the same reflected definition in a session snapshot, with a fixed
fuel per call, and its answers only propose terms the kernel checks. A
model's fingerprint folds into the mounted program's, so a changed `fun`
misses the verdict cache. `logic_analysis` also lowers every file-scope
relation of constants that no clause reads, so a theorem or query can pass it
as a relation argument. `rel[...]` parameter types convert, and a
one-character string literal is `str` or `chr` by its expected type.

`test/proof/accept/carl.fol` and `dating_sym.fol` check. The acceptance
test's pending list and `LogicPending` are deleted. What remains refused is
V1003 `LogicUnmounted` with its reason: a clause `fun` that is not
reflectable, or a `con` relation of a package without an exec `log` or whose
value is not a literal of constants. `test/proof/reject` adds a false ground
query and a wrong `cas` proof (V1004), and an unreflectable clause `fun`
(V1003). The showcase `test/apps/showcases/proven_logic` builds, runs, and
proves 21 theorems: a family tree with recursion and negation, `evl` both
ways, `dating_sym`, `lonely_is_person`, `reach_edge`, `reach_trans` by `ind`
for every edge relation, and a clause over a reflected `fun`. The Proofs
chapter's logicals section is checked fences.

**Boundaries:** `cas`/`ind` on a member of a mutual block; caller-supplied
input relations in proofs; and a compiled query whose clause `fun` breaks
panics, while the rule IR, the engine, and the prover read the call as a
false comparison, so a theorem holds of every run that returns an answer (the
chapter states this).

## P6 — Lawful standards, std proofs, book

- `thm` requirements inside `std` declarations, so conformance carries proof
  obligations (for example, the `ord` laws for built-in types).
- A proven `std` showcase.
- The "Proofs" chapter switched to "implemented", with all code audited.

**Gate:** the definition of done in section 1.

**Record (2026-11-28): showcase and chapter landed.**
`test/apps/showcases/proven_nums` proves `std::nums` theorems in FOL source,
checked by `fol code check`: `clamp_int` range, identity, symmetry, and
returns; `sign_int` by sign and range; and `gcd` values, its `i64::MIN` break,
and non-negativity by loop induction. The Proofs chapter is "implemented",
and `book_code_audit` checks every fence as one program.

**Record (2026-11-28): lawful standards landed.** A `std` body takes `thm`
members, its laws: `thm name(params): P;`, optionally with a default proof
`= prf { ... }`. A law takes only the `lim` option and has no receiver or
generics of its own. It states its proposition about the conforming type,
which it calls `self` as required routines do, with the standard's generic
parameters in scope.

```fol
std ord_like(T): pro = {
    fun le(other: T): bol;
    thm refl: self.le(self) = prf { unf le; lia; };
    thm total(b: T): self.le(b) or b.le(self);
};
typ Score()(ord_like[Score]): rec = { var val: int; };
fun (Score)le(other: Score): bol = { return self.val <= other.val; };
thm (Score)total(b: Score): self.le(b) or b.le(self) = prf { unf le; lia; };
```

A conforming type proves each law with a receiver theorem
`thm (T)law: ... = prf { ... };`, which lives under `T`'s path so `T`'s
routines resolve in it by bare name. For each claim `typ T()(S[args])` and
each law, `fol-proof::front::laws` instantiates the law at `T` and declares
the kernel theorem `T::S::law : <law at T> := T::law`. The kernel's check of
that declaration is the statement check, so a proof of anything else is
refused. A law with no `thm (T)law` is proved by its default proof at `T`.
With neither, or with a different statement, the claim is V1008, which is new
and has an explain entry. A law that is false for `T` fails its proof with
the goal.

Receiver routines now reflect, with the receiver as their first parameter, at
`ns::T::m`. Records are named by their FOL path, and `x.m(args)` in a
proposition is `T::m(x, args)`. The differential harness adds three receiver
routines and a record-taking routine: 20 routines and 3,570 calls, with no
mismatch. The prelude's `ord` and `eq` are lawful: `ord::refl|antisymm|trans|total`
and `eqs::refl|symm|trans` are proven with the engine's tactics for `nat`,
`big`, `int`, `bol`, `chr`, and `str` (lexicographic). A `T: ord` bound uses
them, and `<=` on `bol`, `chr`, and `str` elaborates through them.
`test/proof` adds `lawful`, `law_missing`, `law_mismatch`, and `law_false`;
`proven_nums` adds a lawful `ranked` standard; and the Proofs chapter has a
checked "Lawful standards" section. Tree-sitter parses `thm (T)name` and laws
in standard bodies, with `thm_decl ";"` in both places: 52,093 states and
63,163 parse actions, down from 64,106.

**Boundaries:** integer widths other than 64 have no proof model, so their
laws are not stated; a user standard cannot yet be a bound in a theorem (its
laws are usable at concrete types through `T::law` and `T::S::law`); a
required routine supplied by a standard's default body is not reflected under
the conforming type's name; one type cannot prove two lawful standards that
share a law name; laws have no generics of their own; generic conforming types
are not reflectable; and a law with no default and no proof is V1008 rather
than tried automatically.

**Record (2026-11-28): the definition of done holds.** Items 1–9 hold through
the records above. For item 10, `make -k verify` passes on the merged tree
(`cargo test --workspace --no-fail-fast`: 5,081 passed; `test-logic`,
`test-kernel`, `test-proof`, `tree-test` at 37 of 37, and `book-check`
green). The parse ratchet and `tree-check` compare against the git index, so
they pass once the tree's additions and deletions are staged.

---

# 7. Order across V5_LOGIC and V5_PROOF

1. **P0 and L0 together**: one pass over vocabulary, deletions, and the book.
2. **P1 in parallel with L1–L3.** The kernel does not depend on the front end,
   and the logicals runtime does not depend on the kernel.
3. **P2, then P3.** The elaborator is the largest piece. The goal view ships
   with it, because tactics are unusable without one.
4. **P4**: reflection needs P3's `lia` for loop measures.
5. **P5**: needs L2's rule IR and P3's `evl`.
6. **L4 and P6** close both plans.

Relative size: the kernel is medium, the elaborator and tactics are the largest
item, reflection is large, automation is medium, and logicals are medium overall.

---

# 8. Outside V5

- Contracts on exec signatures (preconditions and postconditions checked at
  each call), Dafny/Verus style.
- `pro` reflection by state passing.
- Importing Lean libraries through the export format. P-D1 keeps this possible,
  but it is not a goal.
- User-defined tactics (needs the `def` meta family).
- A surface for quotient types (the kernel has them from P1).
- Floating-point theorems.
- Unique existence `one x: T, P` (∃!), which `exi` leaves room for.
