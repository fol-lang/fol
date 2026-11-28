# V5 Logicals Plan

> **Status: implemented (2026-11-28).** Section 4.1 records the decisions
> taken; every later section is written against them. L0–L4 are done (see each
> milestone's record), within the boundaries the L2–L4 records list. The proof
> reading of logicals is `plan/FINISHED/V5_PROOF.md` P5.

> **HARD RULE — NO LEGACY, NO COMPATIBILITY LAYER.** The rule in
> `plan/FINISHED/V3_MEM.md` applies unchanged. Every logicals form this plan replaces is
> deleted from the lexer, parser, AST, typecheck, lowering, backend, formatter,
> tree-sitter grammar/queries/corpus, LSP, book, and fixtures. A removed form
> fails with the ordinary unknown-syntax error, with no migration hint.

Companion plan: `plan/FINISHED/V5_PROOF.md`. The two plans share one idea:

**a `log` declaration is a relation.** At runtime it is a Datalog program that
an engine evaluates. Inside a proof it is an inductive predicate with one
constructor per clause. This document owns the runtime language. The proof
reading is milestone P5 of `plan/FINISHED/V5_PROOF.md`, and it only works because this
plan keeps every accepted rule set terminating and order-independent.

Goals:

1. make `log` a real logic-programming routine kind: facts, rules, recursion,
   negation, and queries, as the book has always promised;
2. guarantee that every rule set the checker accepts terminates on every finite
   fact base, so a query can never hang and a proof can always decide it;
3. report unsafe variables, negation cycles, and value invention at
   `fol code check` time, not at runtime;
4. give facts and rules one spelling, so the caller cannot tell which kind of
   relation it is querying.

---

# 1. Definition of Done

V5 logicals are done when all of these hold:

1. `rel[T1, ..., Tn]` is a real type: literals, `con` and `var[mut]` bindings,
   `.add`, `.remove`, `.has`, `.len`, iteration with `each`, and the capability
   standards (`cpy`, `cln`, `send`, `share`) derived from the column types.
2. `log` declares a rule set whose body is a list of clauses. Clauses support
   relation goals, `and`, `or`, `not`, `exi x: T,` binders, `_` wildcards,
   comparisons, and calls to pure `fun`s on bound values.
3. A query from ordinary code works in two modes. With every argument bound it
   returns `bol`. With `_` arguments it returns the answers: `set[T]` for one
   free column, `rel[...]` for several.
4. The checker rejects, with Q-family diagnostics that all have
   `fol code explain` entries: unsafe variables, negation through recursion,
   value invention inside a recursive component, arity and column-type
   mismatches, and non-`ord` column types.
5. The runtime engine evaluates each stratum with semi-naive iteration and
   indexed joins. It is differential-tested against an in-tree naive reference
   evaluator on generated rule sets and fact bases.
6. The book chapter `500_items/200_routines/400_logicals.md` is rewritten to the
   implemented surface, and every form in section 5.11 is gone from the tree.
7. Tree-sitter parity, formatter idempotence, and LSP hover (arity, column
   types, stratum) cover the new surface.
8. `make test`, `make tree-test`, `make docs TYPE=mdbook`, and `make verify`
   pass, plus a new `make test-logic` target that runs the differential suite.

---

# 2. Permanent Guardrails

- **Termination is static.** Any rule set the checker accepts terminates on any
  finite fact base. There is no `[unsafe]` option and no runtime iteration cap
  standing in for the check.
- **Set semantics.** Clause order and goal order change cost, never answers.
  There is no cut and no first-solution commitment.
- **One checked rule IR, two consumers.** The runtime engine (this plan) and the
  proof translation (`V5_PROOF` P5) both read the rule IR the checker produced.
  Neither re-derives rules from the AST.
- **The reference evaluator is the oracle.** A deliberately naive evaluator in
  test code defines the expected answers. The optimized engine is only correct
  where it agrees with it.
- **No symbols on identifiers** (owner rule). There is no `hates+[...]`
  insertion and no `*->X` capture arrow. Insertion is a method call, and logic
  variables are introduced by a keyword binder.
- **Three-letter vocabulary.** The new words are `rel` (type) and `exi`
  (binder). They are shared with the prover, whose full vocabulary table is
  `plan/FINISHED/V5_PROOF.md` section 5.0.

---

# 3. Verified Truth Snapshot

Checked 2026-11-26 on branch `v4-c-abi` at `0fbaced6`.

## 3.1 What the compiler does with `log` today

- `log` is lexed as `BUILDIN::Log` and is a declaration keyword
  (`fol-lexer/src/token/buildin/mod.rs`).
- `parse_log_decl` (`fol-parser/src/ast/parser_parts/routine_declaration_parsers.rs:199`)
  shares all of the routine header machinery: options, receiver, generics, the
  alternate header, captures, the error type, and `parse_named_routine_body`. The
  body is an ordinary statement block.
- An anonymous `log` defaults its return type to `bol`
  (`match_and_anonymous_parsers.rs:550`). A named `log` has no such default and
  no `bol` requirement.
- The resolver, typecheck (`fol-typecheck/src/decls.rs:1089` lowers the
  signature on the same path as `FunDecl`/`ProDecl`), and lowering
  (`fol-lower/src/decls/routine_decls.rs:134`) treat `LogDecl` exactly like a
  `fun`. There are no rule semantics, no facts, and no inference.
- The book's fact query parses: `values:[even => Y, 5]` becomes
  `AstNode::AvailabilityAccess` with `PatternCapture` arguments
  (`access_expression_parsers.rs`). Typecheck rejects it with "availability
  access is not yet supported" (`fol-typecheck/src/exprs/mod.rs:1975`). The
  parser spells the capture `=>`, while the book spells it `*->X`.
- `axi` is not a type. It only appears as an unresolved named type in
  `test/parser/simple_fun_*capture*.fol` fixtures.
- Nothing runs a `log`. Coverage is limited to `test/parser/simple_log_*.fol`
  parse fixtures, including receiver-qualified logicals, the alternate header,
  generics, and a `std` default `log` body.

## 3.2 What the book chapter claims, and where it disagrees with itself

The chapter describes a Prolog-like design. None of it is implemented, and it
contradicts itself:

- **Two query spellings:** `likes:[a,b]` versus `parent[*->X,a]:` (colon before
  versus after the brackets).
- **Two variable conventions in one rule:** uppercase silents `X` and lowercase
  `x` (`eats+[x,"cheesburger"] if (eats[x,"bread"] and eats[X,"cheese"])`).
- **Insertion through a symbol on an identifier** (`hates+["romeo",X]`), which
  the owner's rule forbids, next to `class.add({...})`.
- **Rules that return a `vec` through a bare trailing `Y`.** That is an implicit
  tail return, which the routines chapter says is not current.
- **"Rules can have only facts and variables within"**, which conflicts with the
  chapter's own conditional facts, anonymous logicals, and `line.at(0)` calls.
- **Malformed literals:** `{"bob":"bill"}`, `var dances axi[str]` (missing
  colon), and a `romeHates`/`hates` mix-up.
- **No account of termination, negation, or evaluation order.**

The chapter is rewritten in L0, not patched.

---

# 4. Owner Decisions

| # | Decision | Recommendation | Main alternative |
|---|---|---|---|
| L-D1 | Logic model | **Datalog with stratified negation.** It always terminates, has set semantics, and is decidable, which the proof bridge needs. | Prolog: cut, function symbols, and non-termination. That kills the proof bridge and the static termination guarantee. |
| L-D2 | Fact type name | **`rel[...]`**, replacing `axi`. In the prover "axiom" means an unproven assumption, and a closed fact set is a definition, not an assumption. | Keep `axi` and pick another word for proof axioms. |
| L-D3 | Logic variables | **Explicit `exi x: T,` binder plus `_` wildcard.** A typo then becomes an unresolved-name error instead of a fresh variable. | Prolog-style implicit capitalized variables (the book's "silents"). |
| L-D4 | Query result shape | **`bol` when fully bound, `set[T]` for one `_`, `rel[...]` for several** | Always `rel[...]` |
| L-D5 | `log` header | **No return type.** A `log` is always a relation. | Keep a mandatory `: bol` |
| L-D6 | Deletions (section 5.11) | **Delete** anonymous `log`, receiver-qualified `log`, `std` default `log` bodies, statement-block bodies, `AvailabilityAccess`, conditional facts, and `+[...]`. | Keep receiver logicals as sugar for a relation parameter. |
| L-D7 | Relation parameters | **Allowed. Passed unchanged through a recursive component.** Inside a proof they become inductive parameters. | Only global `con`/`var` relations |

## 4.1 Decisions taken

The owner set the goal "implement V5_LOGIC.md and V5_PROOF.md" (2026-11-27)
without answering section 4, so every decision takes the recommendation, which
is what the rest of this plan is written against. Each stays open to override.

| # | Taken |
|---|---|
| L-D1 | Datalog with stratified negation |
| L-D2 | `rel[...]`, `axi` deleted |
| L-D3 | `exi x: T,` binder plus `_` |
| L-D4 | `bol` / `set[T]` / `rel[...]` by number of free columns |
| L-D5 | no return type on `log` |
| L-D6 | delete every form in section 5.11 |
| L-D7 | relation parameters allowed, fixed through a recursive component |

---

# 5. Frozen Design (under the recommended answers)

## 5.1 Relations: `rel[...]`

A relation is a finite set of tuples. Its columns are positional and typed, and
every column type must satisfy `ord` (the existing generic-constraint model maps
`ord` to `Ord`), because joins and indexes need a total order.

```fol
con[exp] parent: rel[str, str] = {
    { "albert", "bob" },
    { "albert", "betty" },
    { "bob", "carl" },
    { "bob", "tom" },
};

var[mut] edges: rel[int, int] = {};
edges.add(1, 2);
edges.add(2, 3);
edges.remove(1, 2);
var known: bol = edges.has(2, 3);
```

- `con` relations are compile-time constant fact bases. The proof bridge can
  enumerate them.
- `var[mut]` relations are runtime fact bases. A rule never reads ambient
  mutable state, so a `var` relation reaches a rule only as an argument
  (section 5.8).
- Duplicate tuples collapse (set semantics). `.len()` counts distinct tuples.
- `each (t in edges) { ... }` iterates in column order. Single-column relations
  iterate as the element type. Wider ones iterate as a positional record whose
  fields are named `c0`, `c1`, and so on (field names are settled in L1).

## 5.2 Rules: `log`

A `log` body is a list of clauses separated by `;`. A tuple belongs to the
relation when **any** clause holds for it. Each clause becomes one constructor
in the proof reading, and an optional `label =>` names it.

```fol
log[exp] grandparent(g, c: str) = {
    exi p: str, parent(g, p) and parent(p, c);
};

log[exp] ancestor(a, d: str) = {
    direct => parent(a, d);
    step   => exi m: str, parent(a, m) and ancestor(m, d);
};
```

A clause body is a **formula**, not a statement. It uses the proposition grammar
that `V5_PROOF` section 5.6 defines. Exec logicals accept only the Datalog subset
of that grammar:

- relation goals `r(args)`, where `r` is a `rel` binding, a `rel` parameter, or
  another `log`;
- `and`, `or`, `not`, and parentheses;
- `exi x: T, formula`, an existential binder for clause-local variables;
- `_` as a goal argument, an anonymous existential that is projected away;
- comparisons `== != < <= > >=` and arithmetic on bound values;
- calls to pure `fun`s on bound values.

`all`, `->`, and `<->` belong to `log[gho]` and theorems only.

## 5.3 Variables

- Head parameters are the relation's columns.
- `exi x: T,` introduces a clause-local variable. Its type annotation is
  required in L2. Inference from goal positions is a later relaxation.
- `_` in a goal stands for a fresh anonymous variable. `not likes(a, _)` reads
  "a likes nobody".
- A name that resolves to nothing is an ordinary unresolved-name error. Free
  variables are never invented.

## 5.4 Negation and stratification

`not goal` is allowed when the goal's relation does not depend, directly or
transitively, on the relation being defined. The checker builds the dependency
graph over relations and computes its strongly connected components. If a
negative edge falls inside a component, that is error Q1002, and the diagnostic
prints the cycle.

```fol
log lonely(people: rel[str]; likes: rel[str, str]; a: str) = {
    people(a) and not likes(a, _);
};
```

## 5.5 Safety (range restriction)

Every head variable, every variable inside a `not`, and every variable inside a
comparison or `fun` call must be bound by a positive relation goal in the same
clause. Otherwise it is error Q1001, which names the variable and the goal that
would bind it. Safety guarantees that every answer is drawn from the finite
fact bases.

## 5.6 Arithmetic and value invention

A clause may compute a value from bound variables, for example
`exi k: int, edges(a, k) and b == k + 1`. Inside a recursive component,
computed values may not reach the head or a recursive goal argument. Otherwise
`count(n + 1)` style rules would never terminate. Crossing that line is error
Q1003. Non-recursive clauses may compute freely, because each one fires a
finite number of times.

## 5.7 Queries from ordinary code

```fol
pro[] main(): int = {
    var yes: bol = grandparent("albert", "carl");
    var kids: set[str] = parent("albert", _);
    var pairs: rel[str, str] = ancestor(_, _);
    return 0;
};
```

- Fully bound queries return `bol`.
- `_` marks an output column. Outside a clause there is nothing to project it
  away into, so free columns are the answer: one free column returns `set[T]`,
  more return `rel[...]` in the free columns' order.
- A query is a pure expression, so `fun` code may run queries.

## 5.8 Relation parameters

A `log` may take `rel` parameters. They are its input fact bases and are passed
as loans.

```fol
log reach(edges: rel[int, int]; a, b: int) = {
    edges(a, b);
    exi m: int, edges(a, m) and reach(edges, m, b);
};
```

Inside a recursive component a relation parameter must be passed through
unchanged (Q1004). That makes it a fixed parameter of the whole component. The
engine evaluates the component once per distinct argument, and the proof bridge
reads it as an inductive parameter.

## 5.9 Evaluation

- **Plan.** For each query site, lowering selects the strata the queried
  relation depends on and emits one relational-algebra plan per clause: scan,
  indexed join, filter, antijoin for `not`, and project.
- **Engine.** Each stratum runs semi-naive iteration to a fixpoint. Each join
  probes an index keyed by the bound-column mask. The engine lives in
  `fol-runtime` as a `logic` module (`Relation<T: Ord + Clone>` plus index and
  fixpoint driver). The backend emits typed Rust per plan, not an interpreter.
- **Caching.** Strata that depend only on `con` relations are computed once per
  process. Strata that depend on parameters are computed per query.
- **Later, outside the V5 definition of done:** magic-set / demand
  transformation for bound queries, incremental maintenance for `var`
  relations, and stratified aggregates (`count`, `sum`, `min`, `max`).

## 5.10 Diagnostics (Q family)

The registry in `fol-diagnostics` gains a `Q` family, a letter not yet in use.

| Code | Meaning |
|---|---|
| Q1001 | unsafe variable (not bound by a positive goal) |
| Q1002 | negation inside a recursive component (prints the cycle) |
| Q1003 | computed value reaches a recursive head or goal |
| Q1004 | relation parameter changed inside a recursive component |
| Q1005 | goal arity mismatch |
| Q1006 | column type does not satisfy `ord` |
| Q1007 | construct outside the Datalog subset (`all`, `->`, `<->` in an exec `log`) |

Each code gets a `fol code explain` entry with a failing and a fixed example.

## 5.11 Deleted forms

| Form | Where it lives today | Replacement |
|---|---|---|
| `values:[pattern => Y, 5]` (`AvailabilityAccess`, `PatternCapture`) | parser, typecheck rejection, lowering arm | relation goal `values(y, 5)` inside a clause |
| `*->X`, `X->Y` capture arrows | book only | `exi x: T,` binder |
| statement-block `log` bodies | parser and every downstream pass | clause list |
| `: bol` / `: vec[...]` return type on `log` | parser | none; a `log` is a relation |
| anonymous `log` (`AnonymousLog`) | parser, typecheck, lowering | named `log` |
| receiver-qualified `log` | parser fixture | relation parameter |
| `std` default `log` bodies | parser fixture | none |
| conditional facts `r+[...] if (...)` | book only | a clause |
| `axi[...]` | book and parser fixtures | `rel[...]` |

---

# 6. Milestones

## L0 — Contract freeze and truth repair

- Record the owner answers to section 4 in this document.
- Rewrite the logicals chapter to the frozen design with an honest boundary
  note ("designed, not yet implemented"), and fix every inconsistency in
  section 3.2.
- Write the intended programs as fixtures that are expected to fail today: the
  family tree, graph reachability, `lonely`, and one fixture per Q-code. They
  become the L1–L3 acceptance set.

**Gate:** `make docs TYPE=mdbook` passes, and `book_code_audit` accepts the new
chapter's boundary markers.

**Record (2026-11-27): done.** Section 4.1 holds the answers.
`400_logicals.md` is rewritten to sections 5.1–5.10 under a "designed, not yet
implemented" boundary, and every section 3.2 inconsistency is gone: one query
spelling `r(args)`, `exi` and `_` variables, `.add` insertion, `set`/`rel`
answers, formula clauses, well-formed literals, and stated termination,
negation, and evaluation. Design fences are marked for `book_code_audit`.
`log` bodies are pure (T1008). The acceptance set, failing today, is
`test/logic/accept/{family_tree,reachability,lonely}.fol` and
`test/logic/reject/q1001…q1007_*.fol`, asserted by `test/v5_acceptance.rs`;
L1–L3 flip it. Ten of the fixtures are listed in `known-parse-gaps.txt` until
the L1 grammar parses them.

## L1 — Surface

- Parser: the clause-list body for `log`, `label =>` clause names, the
  `exi x: T,` binder, `_` goal arguments, `rel[...]` type references, and
  nested tuple literals.
- Delete every form in section 5.11 from the parser, AST, visitor, and
  downstream match arms.
- Tree-sitter: clause, binder, and `rel` rules in `src/grammar.json`. Check the
  parse-state count after each rule against the 65,535 cap, refresh the parse
  ratchet, and update the highlight and fold queries.
- Formatter rules, then the idempotence sweep.

**Gate:** parse fixtures for every new shape, `make tree-test`, the ratchet diff
contains deletions plus the new shapes only, and formatter idempotence passes.

**Record (2026-11-27): surface landed; semantics pending.** These now parse:
`log[opts] name(generics)?(params) = { (label =>)? proposition; ... };` at file
scope with `exp`, `hid`, or `gho`; `rel[...]` (`FolType::Relation`); nested
tuple literals and `{}` as relation values; `exi`/`all` binders; and `_` call
arguments (`AstNode::Wildcard`). `LogDecl` holds `clauses: Vec<LogClause>`.
Deleted everywhere: `AnonymousLog`, `PatternCapture`, `PatternWildcard`,
statement-block and return-typed `log`, the alternate header,
receiver-qualified `log`, `log` members of `std` and type bodies, nested
`log`, and `axi`. The resolver scopes parameters over clauses and binders per
quantifier. Exec `log`, `rel[...]`, and `_` report T1009 "logicals are parsed
but not yet executable"; `log[gho]` is erased. Tree-sitter gains `log_body`,
`log_clause`, `quantified_expr`, `wildcard`, and `rel`, and the corpus parses
35 of 35. Every L0 fixture that tree-sitter could not parse now parses, so all
ten leave `known-parse-gaps.txt`. Open for L2: Q-codes, clause labels as
symbols, lowering into `fol_logic::Program`, and replacing T1009.

## L2 — Semantics

- Resolver: clause-local scopes for `exi` binders, and relation goal names
  resolving through the value namespace.
- Typecheck: column types, arity, the `ord` requirement, `rel` methods, query
  modes (`bol` / `set` / `rel` result types), and pure-`fun` calls inside
  clauses.
- `fol-typecheck/src/logic_analysis.rs`, next to `channel_analysis.rs` and
  `linear_analysis.rs`: safety, the SCC and stratification pass, value
  invention, and parameter fixity. It produces the **checked rule IR** that both
  the engine and `V5_PROOF` P5 consume.

**Gate:** every Q-code fires on its fixture and only there, and the positive
fixtures type-check.

**Record (2026-11-27): rule-IR core landed; front end pending.**
`lang/compiler/fol-logic` (no workspace dependencies) is the checked rule IR.
`check()` runs well-formedness and Q1001–Q1005 and returns a `CheckedProgram`:
the program with positive `_` turned into anonymous variables, plus its
components in dependency order with their strata. Decisions taken while
building it:

- an equality binds a variable once its other side is bound;
- an unused `exi` binder is Q1001;
- "computed" means bound only through an operator or call, so the Q1003
  verdict does not depend on literal order;
- Q1003 also catches a computed argument of a recursive goal, by not counting
  recursive goals as binders;
- Q1004 also rejects a relation argument drawn from the caller's own component;
- Q1002 sees negation through relation arguments by slot polarity;
- undefined arithmetic (overflow, division by zero, a function returning
  `None`) makes the comparison false instead of faulting, so answers never
  depend on goal order.

The front end owes the IR four lowerings: `or` into one clause per disjunct,
`not` of a comparison into its complement, an expression goal argument into
`exi` plus `==`, and Q1006/Q1007 reported before the IR is built. Still open
for L2: resolver scopes, lowering into `fol_logic::Program` from
`logic_analysis.rs`, Q1006/Q1007, and the `fol-diagnostics` Q registry with
explain entries.

**Record (2026-11-28): done.** `fol-typecheck` types:

- `rel[...]` (`CheckedType::Relation`): each column must be an ordered scalar
  the rule IR has (`int` widths up to 64 bits and `i128`, `bol`, `chr`, `str`),
  else Q1006;
- relation literals, `con`/`var[mut]` bindings, `.add`/`.remove`/`.has`/`.len()`,
  and `each` (a positional record `{c0, c1, …}` for wider relations);
- `cpy` per column, while `cln`, `send`, and `share` always hold;
- queries as `bol`/`set[T]`/`rel[...]`, with `_` elsewhere an error.

Clause typing checks goals (arity Q1005 at the goal), relation arguments,
comparisons, arithmetic, pure-`fun` calls, and `exi` binders. `all`, `->`,
`<->`, and `not exi` are Q1007, and a `pro` or effectful intrinsic in a clause
is T1008.

`logic_analysis.rs` is the one lowering into `fol_logic::Program`: `or` per
disjunct, De Morgan `not` onto goals and complemented comparisons, expression
goal arguments as `exi` + `==`, `_` as `Term::Wildcard`, relation parameters,
and `con` facts evaluated at compile time. It runs `check` and maps each error
to Q1001–Q1005 with source spans (Q1002 prints the cycle). The IR is reached
through `TypedWorkspace::logic(identity)` / `TypedProgram::logic()`. The Q
family has `fol code explain` entries, and T1009 is gone. Clause labels are
symbols, and `exi` binders resolve and rename. Every Q-code fires on its
fixture only.

**Boundaries:** querying a `log` from another package is not supported (a
rule reads only relations of its own package); `.add`/`.remove` on a
file-scope relation is rejected; a clause cannot call a `fun` returning
`opt[T]`; and an `or`-split labelled clause gives every alternative the same
label.

## L3 — Lowering, runtime, backend

- The lowered program gains a relation table (strata, then clause plans), and a
  query site lowers to a `Query { relation, args, free_mask }` instruction.
- `fol-runtime::logic`: relation storage, indexes, and the semi-naive driver.
- Backend: typed Rust per clause plan, and the `rel` runtime type with its
  methods and capability derivations.
- Differential harness: random stratified rule sets over random finite fact
  bases, comparing the engine with the naive reference evaluator.

**Gate:** the L0 fixtures run with the expected answers, the differential suite
passes (`make test-logic`), and the probe round finds no panics.

**Record (2026-11-27): engines and runtime landed; lowering and backend
pending.** `fol_logic::plan` produces one plan per clause (join with
old/delta/full version and bound-column mask, filter, assign, antijoin).
`Evaluation` is the semi-naive engine: masked indexes, antijoins, one instance
per distinct relation argument, query patterns, derivation DAGs, closed worlds,
and fuel. `fol_logic::reference` is the naive oracle. `fol_runtime::logic`
provides `Relation`, `Index`, `Recursive`, and `RecursiveIndex`, and
hand-written generated-style closures and an antijoin match the reference.
The differential suite runs 60,000 seeded cases in release (`make test-logic`),
with reordering checks and verified derivations and closed worlds; four
injected engine bugs were each caught. Transitive closure over 10,000 edges
(1,000,000 tuples) takes 1.4–1.9 s through the runtime against 0.6–0.7 s for a
hand-written loop, in release. Still open for L3: `Query` lowering, typed Rust
per clause plan, the `rel` type, and caching of `con` strata.

**Record (2026-11-28): done.** `LoweredPackage::logic` is the relation table:
one stratum per component, with its full and delta clause plans and a `cached`
flag. Query sites lower to `Query { relation, rel_args, args, free_mask }`, and
`rel` lowers to `fol_runtime::logic::Relation`. The backend emits typed Rust
per plan into `packages::<pkg>::fol_logic`:

- `OnceLock` fact bases;
- one function per component, of nested scan / indexed-join / filter / assign
  / antijoin loops over `Relation`, `Index`, `Recursive`, and `RecursiveIndex`;
- `while a.advance() | b.advance()` semi-naive loops;
- components without relation parameters cached once per process, and one
  component call per distinct relation argument;
- checked `arith`, so undefined arithmetic fails the comparison.

The L0 programs run with their answers. `test/v5_logic.rs` compiles 40 seeded
generated rule sets whose answers equal the reference's (895 rows), and
checker-rejected programs fail in `folc` with the same Q-codes. Probes found no
panic. **Boundaries:** `each` over a relation is index-based, so a whole loop
is quadratic; a `con` relation exists twice at runtime (as the logic module's
facts and as the ordinary global).

## L4 — Hardening, performance, docs

- A performance budget, fixed in L0, for transitive closure over a
  10,000-edge graph, measured against a hand-written Rust semi-naive loop.
- LSP: hover shows arity, column types, and stratum. Go-to-definition and rename
  cover clause labels and `exi` binders.
- Book chapter switched from "designed" to "implemented", with all code checked
  by `book_code_audit`.

**Gate:** the definition of done in section 1.

**Record (2026-11-28): done.** Transitive closure over 10,000 edges written in
FOL (1,000,000 tuples), compiled in release: 1.30 s for the whole process
against 0.45 s for the hand-written semi-naive loop (ratio 2.9; 2.1 on a
loaded run). `make test-logic` enforces at most 5×. Hover shows arity, column
types, relation parameters, and stratum, and definition and rename cover
clause labels and `exi` binders. No grammar change was needed (tree-sitter
reads `.has(` as an identifier; the ratchet is green). Formatting the logic
programs is idempotent. The chapter describes the implemented surface, and
`book_code_audit` type-checks its fences as one program. Definition-of-done
items 1–7 hold within the L2/L3 boundaries. Item 8 holds: theorems over exec
logicals check through `fol code check` (`plan/FINISHED/V5_PROOF.md` P5 parser-hookup
record), and `test/apps/showcases/proven_logic` proves them.

---

# 7. Hand-off to the prover

L2's checked rule IR is the only input `V5_PROOF` P5 reads. P5 adds no rule
semantics of its own. Its job is to read each relation as an inductive
predicate, each clause as a constructor, each `con` relation as decidable
membership in its literal, and each relation parameter as an inductive
parameter. Anything this plan accepts must therefore satisfy the kernel's strict
positivity check. Stratification is what guarantees that, and P5's gate checks
it on every fixture.

**Record (2026-11-27): P5 reads the checked rule IR.** `fol-proof`'s
`Session::mount_logic` consumes a `CheckedProgram` as it is: one inductive
block per `Component`, declared in an order that also puts every rule set a
relation argument names first. When a relation argument goes to a parameter
its callee never reads and no such order exists, it is passed as the empty
relation. `evl` uses `Evaluation::explain` and the new `fol_logic::eval_expr`
accessor; P5 adds no rule semantics. The kernel's positivity check accepted
every block of every accepted program tried: the hand-written tests and 3,351
generated programs (10,040 in the release sweep).
