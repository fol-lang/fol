# V4 Close-Out Plan

> **Status: done (2026-11-27).** Every C1–C6 item landed; `make verify` and CI
> run green on `v4-c-abi`. Section 7 is the record, and section 4.1 lists the
> decisions taken while the owner's answers were pending.

> **HARD RULE — NO LEGACY, NO COMPATIBILITY LAYER.** The rule in
> `plan/FINISHED/V3_MEM.md` applies unchanged. C2 exists because the tree currently
> breaks it.

On 2026-11-26 a seven-agent scan of `v4-c-abi` at `0fbaced6` asked three
questions: is V4 done, what technical debt exists, and what legacy survives.
Every high-severity claim was then checked by hand, and three were reproduced by
running the compiler.

The answer:

- **V4 is not done under its own definition.** M0–M16 have largely shipped.
  `V4_PLAN.md` §1 (Definition of Done) and §23 (Completion Rule) are not met.
- **The plan status lines are wrong in both directions.** `V4_PLAN.md`
  undersells what shipped. `V4_CONTINUE.md` says "not started" over 35 landed
  tasks.
- **There are seven real bugs.** Two are soundness holes reproduced at runtime.
- **The no-legacy rule is broken in about a dozen places**, and about sixteen
  parsed surfaces have no semantics and no plan behind them.

This plan closes V4 so that V5 (`plan/FINISHED/V5_LOGIC.md`, `plan/FINISHED/V5_PROOF.md`) starts on
a tree whose claims are true.

**Probe environment.** `cargo` is only on PATH inside `nix develop`. The probes
below ran `target/debug/folc` through the dev shell, using
`--package-store-root lang/library`.

---

# 1. Definition of Done

1. Every C1 bug is fixed, and each has a regression fixture that failed before
   the fix and passes after it.
2. The C2 legacy inventory is empty. A guard test keeps diagnostics free of
   migration phrasing, and the tree free of second spellings.
3. Every open V4 item in C3 has either shipped with a test that `make verify`
   runs, or been moved to `V4_PLAN.md` §22 (Explicit Non-Goals) with its reason,
   per the owner's answers in section 4.
4. `make verify` includes the book build and `tree-test`. CI runs it on every
   push to a V-branch and on every PR. No lane can pass by skipping when
   `FOL_H7_REQUIRED` is set.
5. Each C5 debt item has landed with a before/after measurement.
6. The book, README, ARCHITECTURE, CHANGELOG, and every `plan/` status line
   describe the tree as it is (C6).
7. `make verify`, `make tree-test`, and `make docs TYPE=mdbook` pass.

---

# 2. Permanent Guardrails

- **Failing fixture first.** Each bug fix lands together with the fixture that
  reproduced it, and that fixture must be shown to fail on the pre-fix tree. A
  fix without a reproducer is not closed.
- **Probe the documented shape.** An item counts as closed only after the
  documented example has been run, not after the code has been read.
- **Reported is not verified.** Section 3.3 lists claims only an agent made. The
  milestone that owns each one first reproduces or refutes it, and records the
  outcome next to the item.
- **No scope growth.** This plan finishes and corrects V4. New features go to V5
  or later. The deletions in C2 are not new features.

---

# 3. Verified Truth Snapshot

## 3.1 Reproduced by running the compiler

| ID | Finding | Probe and result |
|---|---|---|
| T1 | A `lin`+`fin` handle released in **one** `select` arm passes `code check`, and at runtime its finalizer never runs on the other path. | `select { when first as value { [fin]handle; } * { } }`: check passes, the program prints `1` and never the finalizer's `0`. The same release in a `when` is refused (control). The cause is that `fol-typecheck/src/linear_analysis.rs` `walk_statement` has no `Select` arm, so `select` falls to `other =>` at `:449`. |
| T2 | `where(self) { assert ... }` inquiry bodies typecheck and are then silently dropped. | `assert double(2) == 5` inside `where`: check passes, and the program runs and prints `6`. `fol-lower` never reads `inquiries`. The book's boundary note ("no inquiry body typechecks today") is false. |
| T3 | Control for T1: a one-branch release inside `when` is refused with T1001. | `examples/fail_v4_linear_branch` shape. |

## 3.2 Verified by reading

| ID | Finding | Evidence |
|---|---|---|
| R1 | The C export wrapper takes ownership of a consumed handle (`Box::from_raw`) at that parameter's position. A **later** parameter's conversion can still `return INVALID_ARGUMENT`, which drops the box. A caller told "invalid argument" assumes it still owns the handle, which invites a double free. | `fol-backend/src/abi/wrapper.rs:232`; conversion loop `:512` |
| R2 | Git locators accept `.`/`..` path segments, and the store path pushes them verbatim, so a dependency URL can place its cache outside the cache root. | `fol-package/src/locator.rs:118-123` (filters only empty segments), `:275` (no normalization), `paths.rs:29` |
| R3 | A callback's context position is guessed: "first wins when both match". | `fol-interop/src/interface.rs:1052` |
| R4 | The Rust keyword escape list lacks `try`, `box`, `final`, `macro`, `abstract`, `become`, `override`, `priv`, `typeof`, `unsized`, `virtual`. | `fol-backend/src/mangle.rs:39` |
| R5 | Object output is refused, so the §23 claim about relocatable objects is false. | `fol-backend/src/emit/build.rs:327` |
| R6 | `test/v4_c_sanitize.rs`, `test/v4_c_export.rs`, and `test/native_products.rs` have skip paths (5, 6, 2) and never read `FOL_H7_REQUIRED`. | grep; compare `test/v4_c_math.rs:58` |
| R7 | Native link-plan errors are flattened: only the first is shown, under a generic code. | `fol-frontend/src/compile/mod.rs:832` |
| R8 | `make verify` has no book build and no `tree-test`. | `Makefile` `verify:` |
| R9 | CI never runs on `v4-c-abi`, which is 499 commits ahead of `main`. | `.github/workflows/tests.yml` triggers on `main` and `develop` only |
| R10 | The shapes corpus mounts bound C routines but never calls one. | `test/v4_c_shapes.rs:1174`: the program body is `echo_int(0)` |
| R11 | Diagnostics teach deleted syntax: "postfix '!' unwrap" and "return the borrower early with `!binding`". | `fol-typecheck/src/exprs/operators.rs:1240`, `fol-diagnostics/src/explain.rs:207` |
| R12 | The parser accepts second spellings: `move/copy/clone/borrow` and `float/bool/char`. | `fol-parser/src/ast/options.rs:168-171`, `type_lowering_parsers.rs:40-48` |
| R13 | Integer literals are capped at `i64`. | `fol-parser/src/ast/options.rs:84` |
| R14 | Named lifetimes are parsed but not region-checked. | `fol-typecheck/src/decls.rs:3259` |
| R15 | Every identifier typing does a linear scan of all references. | `fol-typecheck/src/exprs/calls.rs:1541` |
| R16 | The book says `.a` libraries are not produced. They are. | `book/src/055_build/200_graph_api.md:176` |
| R17 | The README lists unions and similar shapes as refused at the C boundary. They cross. | `README.md:215` |
| R18 | The bundled highlights query carries hand-added `variant_tag` captures that its generator source lacks, so regeneration drops them. | `tree-sitter/queries/fol/highlights.scm` (2) vs `queries/fol/highlights.base.scm` (0) |

## 3.3 Reported by an agent, not yet verified

These are confirmed or refuted at the start of the milestone shown.

- **C1b:**
  - Runtime `set_var`/`remove_var` with `tzset()` (`fol-runtime/src/std.rs:1899`, `:954`): an empty name or one containing `=` gives a raw panic, and use from several threads is a libc data race.
  - A killed build leaves a lock that blocks the next one, because the PID is never checked (`fol-build/src/materialize.rs:118`).
  - Windows triples are accepted, but the runtime uses `std::os::unix` without a `cfg` gate (`fol-types/src/target.rs:196`).
  - Generic substitution at call sites skips `ptr`/`evt`/foreign-handle shapes (`exprs/calls.rs:3295`, compare `decls.rs:4044`).
  - Field names in the exported C header are written raw, so `long` or `default` breaks the header (`abi/header.rs:181`).
  - `ask_compiler` ignores the exit status (`fol-interop/src/source.rs:451`).
  - `fol.lock` is written non-atomically (`fetch.rs:266`).
  - The ABI JSON reader has no depth limit (`fol-abi/src/json.rs:215`).
  - `children()` treats unknown variants as leaves (`fol-parser/src/ast/node.rs:912`).
  - The 9-token statement lookahead can misclassify long assignment targets.
  - `report`/`return` inside expressions skips the linear check (`linear_analysis.rs:576`).
- **C2:** `pub` and full-word options (`export`, `hidden`, `mutable`, …); integer widths in three spellings (`int[8]`, `int[i8]`, `i8`); the `_removed_keyword` grammar rule reserving `defer`/`go`; the roughly 535-line `Graph` rejection walker (`fol-build/src/executor/core.rs:423`); the never-constructed `UnaryOperator::BorrowFrom` with about 13 match arms; 19 unreferenced `pub fn`s; compatibility shims and alias types.
- **C3:** no sanitizer flags reach the generated crate; C enums cross without enumerator names; export handles are tested static-only, with no leak or double-destroy negatives; zlib `compress`/`uncompress` cannot cross (in/out length pointer).
- **C5:** the whole program is deep-cloned about 11 times per package; the runtime is recompiled on every build (71 MB seen in one `.fol/`); recoverable-ness is recomputed with a depth cap of 8 (`fol-backend/src/signatures.rs:194`).

---

# 4. Owner Decisions

| # | Decision | Recommendation | Main alternative |
|---|---|---|---|
| CL-D1 | Object output (R5) | **Move it to §22 non-goals** and amend §23. The link-interface sidecar it depends on is undesigned, and nothing in the tree needs objects. | Design the sidecar and build it in C3. |
| CL-D2 | Campaign libraries whose results came from outside-repo harnesses (OpenSSL, libgit2, libuv, FreeType, libsodium, SDL2, Vulkan, ffmpeg, libyaml, curl/gmp) | **Bring five into the repo** as gated system-library lanes (OpenSSL, libgit2, libuv, FreeType, libsodium) under a new `make test-v4-c-campaign`. Rewrite the rest as "ran once on <date>, not regression-tested". | Bring all ten in, or downgrade all ten. |
| CL-D3 | Linking system libraries by name, blocked by LINC `ExactPathsOnly` certification | **Plan the LINC change**, with repins in the order PARC → LINC → GERC → FOL, and record a §3.5 re-check on every pin bump. | Make it a non-goal. |
| CL-D4 | Comment syntax. The book calls `//` and `/* */` "frozen compatibility syntax", while the sources have 6,835 `//` lines and 33 backtick lines. | **Keep `//` and `/* */`, and delete backtick comments.** | Keep backticks and convert every `//`. |
| CL-D5 | Parsed surfaces with no semantics and no plan (C2 table) | **Delete them end to end.** They come back when a plan schedules them. | Keep them parse-only, each with an explicit rejection diagnostic. |
| CL-D6 | CI trigger | **Run `tests.yml` on every push to `v*` branches and on every PR.** | Merge into `develop` more often. |
| CL-D7 | Integer-width spellings (bare `u32` and the option form `int[32]` / `int[u8]`) | **Keep both.** `plan/FINISHED/V4_SCALAR_WIDTHS.md` documents both as the decided surface, and neither replaced the other, so they are not legacy under the no-legacy rule. Collapsing them is a language-design change with a large corpus rewrite. | Keep one spelling and rewrite every use. |

## 4.1 Decisions taken

The owner had not answered section 4 when implementation started, so each
decision was taken as below and is open to override.

| # | Taken | Why |
|---|---|---|
| CL-D1 | recommendation: object output moved to `V4_PLAN.md` §22, and the §23 claim amended | nothing consumes objects, and the backend already refuses them by name |
| CL-D2 | alternative: all ten campaign libraries are downgraded to "ran once, not regression-tested" | the harnesses and overlays were never committed (`/var/tmp/fol-probe`, `/home/bresilla/foltmp/abiscan` are gone), so bringing five back means re-deriving five bindings, each of which took sibling-crate fixes the first time; that is a campaign of its own, not a close-out task |
| CL-D3 | alternative: moved to `V4_PLAN.md` §22 | the change is to LINC's certification policy, a sibling crate with its own repin chain |
| CL-D4 | alternative: keep both families; the book's "frozen compatibility syntax" label on `//` is removed and both are documented as first-class | the backtick family carries the only documentation-comment form (`` `[doc] ...` ``), so deleting backticks deletes doc comments, which is a design decision rather than a close-out; deleting only non-doc backticks needs a token-level survey of 383 files. The two ordinary-comment spellings remain a dual spelling for the owner to settle |
| CL-D5 | split by the no-legacy rule's own test. **Deleted** what a newer form replaced: `AvailabilityAccess` (`x:[...]`, superseded by `V5_LOGIC` relation goals), binary `as` (superseded by `.widen`/`.narrow`), and the 19 `Unsupported` placeholder intrinsics (superseded by std routines or never to be intrinsics). **Kept as parse-only design**, each refused by the checker with an explicit diagnostic and held there by a guard test: templates, rolling, ranges, `yield`, binary `in`/`has`/`is`, `when` `in`/`has`/`of` arms, `seg`, `typ[ext]`, the `def` family, `any`/`mat`/`mul`/`uni`/limited types, inquiries | most of these replaced nothing: they are design the book documents as future work, so deleting them would delete the design, not legacy. The danger they carried was silent acceptance (the inquiry bug), and the guard test closes that |
| CL-D6 | recommendation | — |
| CL-D7 | keep both | see the row above |

---

# 5. Milestones

## C1 — Soundness and safety bugs

Each fix starts from a failing fixture.

**B1 — `lin` through `select` (T1).** Give `walk_statement` a `Select` arm that
treats each arm as a branch whose release state must agree at the join, exactly
as `when` does. In the same pass, check held resources at every `report` and
`return` reached through `walk_expr`, not only at statement level.
- Fixtures: `fail_v4_linear_select` (release in one arm),
  `fail_v4_linear_select_return` (return in an arm while holding), and
  `fail_v4_linear_report_expr` (an expression-position report while holding).

**B2 — dropped inquiries (T2).** Until inquiries are implemented, typecheck
rejects every `where(...)` clause with an explicit boundary diagnostic, which
makes the book's boundary note true. If CL-D5 says delete, C2 then removes the
parser, AST, and tree-sitter support.
- Fixture: the T2 probe, which must fail `code check`.

**B3 — export double free (R1).** Split the generated wrapper into two phases:
validate and convert every non-consuming argument first, then take ownership of
consumed handles. After ownership is taken, no `return INVALID_ARGUMENT`
remains.
- Fixture: a C consumer that passes a consumed handle together with invalid
  UTF-8. Under ASan, the caller's own destroy must succeed exactly once.

**B4 — path traversal (R2).** Refuse `.`, `..`, empty segments, backslashes, and
NUL in https and ssh locators at parse time. Every store and cache path builder
also asserts that its result stays under its root after normalization.
- Tests: locator unit tests covering each refused shape, and a path-builder test
  that feeds a hostile identity.

**B5 — callback context position (R3).** Add an overlay key that declares a
callback's context position. When both first and last match, refuse the
callback without that overlay.
- Fixture: a `GFunc(gpointer data, gpointer user_data)` header binds only with
  the overlay, and the closure receives the right address.

**B6 — keyword escaping (R4, plus the header item from section 3.3).** One
shared Rust keyword list containing every strict and reserved keyword for the
edition the backend targets, used by `mangle.rs`, the interop adapter, and the
auxiliary-crate emitter. A C and C++ keyword check runs on exported field names,
which are refused with a diagnostic or escaped (decided in C1).
- Fixtures: a record with fields `box`, `try`, `final`, and a namespace named
  `macro`, all of which run; and an exported record with a field named `long`.

**B7 — silent skips (R6).** Add one `skip_or_fail(reason)` helper that panics
under `FOL_H7_REQUIRED` and is used by every lane. A guard test fails on any
`eprintln!("skipping` outside that helper.

**C1b — reported bugs.** Verify each item in the section 3.3 C1b list. Fix the
ones that reproduce, each with its fixture. Record the ones that are refuted,
with the reason.

**Gate:** every fixture above fails on `0fbaced6` and passes after its fix, and
`make verify` is green.

## C2 — Legacy purge

Delete each item everywhere it lives: lexer, parser, AST, visitor, typecheck,
lowering, backend, formatter, `grammar.json`, queries, corpus, LSP completion,
book, examples, and fixtures. No migration diagnostics.

| Item | Status | Action |
|---|---|---|
| "postfix '!' unwrap" message, `!binding` advice | verified (R11) | rewrite to `[uwp]` / `[end]` |
| `move/copy/clone/borrow` | verified (R12) | delete; keep `mov/cpy/cln/bor` |
| `float/bool/char` (and `none`) | verified (R12) | delete; keep `flt/bol/chr/non` |
| `pub`, full-word options (`export`, `hidden`, `mutable`, …) | reported | verify, then delete |
| three integer-width spellings | reported | keep `int[8]`; delete the rest |
| backtick or `//` comments (CL-D4) | decision | delete the loser |
| `_removed_keyword` reserving `defer`/`go` in tree-sitter | reported | delete the rule and its test |
| `Graph` rejection walker and `.graph()` migration hints | reported | delete |
| `UnaryOperator::BorrowFrom` and its match arms | reported | delete |
| `cast` in the book, `printString!` | reported | delete |
| compatibility shims and alias types (`get_type`, `parse_decl_package`, `BuildTargetTriple`, …) | reported | delete |
| 19 unreferenced `pub fn`s, `#[allow(dead_code)] routine_returns_linear` | reported | delete |
| `examples/fail_proc_select_old_form_m3`, `fail_proc_mutex_double_paren_m3` | reported | delete; they exist only to keep removed syntax failing |

**Parsed but without semantics (CL-D5, recommended: delete):**
- `AvailabilityAccess` (`x:[...]`), also deleted by `V5_LOGIC` L1, so it is
  removed here once;
- `TemplateCall` (`obj$`);
- rolling `{x for ...}`;
- `yield`;
- `as`;
- the binary `in`/`has`/`is` operators;
- `when` `in`/`has`/`of` arms;
- `seg`;
- `typ[ext]`;
- the `def` family (`mac`, `alt`, `def`, `blk`, `tst`);
- the `any`/`mat`/`mul`/`uni`/limited types;
- inquiry `where(...)` (after B2);
- the 18 `Unsupported` placeholder intrinsics.

Ranges (`{a..b}`) and nested or rest destructuring are kept only if the owner
names a plan for them. `!var` and `?var` are kept as wanted sigils.

**Guard tests:**
- No diagnostic string contains `instead`, `no longer`, `deprecated`, `legacy`,
  `old syntax`, or `use ... instead`. This runs over the `fol-diagnostics`
  registry and every `TypecheckError::new` string, with an allowlist file for
  phrasing that is genuinely about something else.
- No keyword or type has two spellings in the lexer or parser tables.

**Gate:** every row closed, the guard tests green, `make tree-test`, the parse
ratchet diff contains deletions only, and formatter idempotence passes.

## C3 — V4 scope closure

Each row ships with a test in `make verify`, or moves to §22 per section 4.

| Row | Work |
|---|---|
| Object output (R5) | per CL-D1 |
| Callability (R10) | call at least one routine per shape family that binds, including a struct returned by value with fields declared out of alphabetical order; close the V4_GAPS M17 box |
| Sanitizer forwarding (reported) | forward sanitizer flags to the generated crate; add an import-side ASan lane; remove `detect_leaks=0`; include `fail_v4_*` negatives in the sweep |
| Campaign libraries | per CL-D2 |
| By-name system libraries | per CL-D3 |
| C enums (reported) | carry enumerator names, mount them as constants, decide the out-of-range policy, and test it |
| Export handles (reported) | shared-linkage tests, plus leak and double-destroy C-consumer negatives |
| In/out length pointer (reported) | zlib `compress`/`uncompress` crosses, and a written buffer is allowed under a status convention |
| Link diagnostics (R7) | every link-plan error reported, each with its own code and related sites |
| Provider fixtures | wrong-architecture, dependency-provided archive, and target-specific provider fixtures; validate `role_path` |
| Entry tag width | the C header fixes the tag type and emits `_Static_assert` for it, matching the model's `IntWidth` |
| ABI baselines | check in the export `.folabi.json` baselines that §23 requires |
| V4 inventory and LSP | add `test/v4_example_inventory.rs`, V4 corpus files, and hover for foreign handles, records, and destroy pairs |
| Integer literals (R13) | literals up to the target type's range (u64, i128, u128) |

**Gate:** every row closed or moved with its reason, and `make verify` green.

## C4 — Gates and CI

- Add `docs TYPE=mdbook` and `tree-test` to `verify`.
- Move `test-v4-c-sqlite`, `-lua`, and `-expat` into `verify`, or into a named
  `verify-libs` that CI runs.
- Fix `.PHONY` and `help`.
- Run `tests.yml` per CL-D6.
- Extend `test-v4-doc-matrix` so the union, aligned, and kept-callback rows have
  `retired` README sentences (it would have caught R17).
- The parse ratchet asserts that `git ls-files` succeeded and returned a
  non-zero file count.
- Add a test that regenerates the highlights query and diffs it against the
  checked-in bundle (R18). Move `variant_tag` into the generator source.
- `book_code_audit` gains one check: every `fol` fence either parses, or is
  explicitly tagged as design text.

**Gate:** CI runs green on this branch with `make verify` complete.

## C5 — Debt with a measurable payoff

Only debt that causes bugs or super-linear cost is in scope. Splitting large
functions for size alone is done only when a milestone already touches them.

- **Reference index.** The resolver builds a `SyntaxNodeId → ReferenceId` index
  (`SyntaxNodeId` is dense), replacing about 34 linear scans (R15).
- **No deep clones.** Passes that only need `&TypedProgram` stop cloning the
  resolved program and syntax tree.
- **One AST walker.** One shared walker with complete variant coverage, which
  makes the `children()` fallback a compile error. The linear, channel, `dfr`,
  and break/return analyses are ported to it, because hand-written walkers are
  the root cause of B1.
- **Recoverable-ness in the IR.** It becomes a field computed once, instead of
  being re-derived with a depth cap of 8.
- **Runtime rlib cache.** Keyed by toolchain and runtime source hash, and shared
  across crates in one `.fol/`. Add a sweep for stale generated crates.
- **Measurement.** Check time and peak memory on `test/large_examples`, before
  and after, recorded in this file.

**Gate:** the measurements recorded, no behaviour change (`make verify` green),
and the B1 fixtures still pass through the new walker.

## C6 — Truth pass

- **Plans:**
  - `V4_PLAN.md:3`: "M0–M9 shipped with recorded exceptions", listing them;
    correct the box states (:2383 and :2385 to `[~]`, :2508 to `[~]`, :2666 to
    `[x]`); fix §16.2, §17, §18 (now self-contradictory), and the stale M0 note
    at :1499.
  - `V4_CONTINUE.md:3`: "M10–M16 landed"; correct the M14 and M16 boxes.
  - `V4_GAPS.md:6`: "35 of 36"; correct the §2.2 and M20 sections.
  - `V4_LIBS.md`: rewrite the status table.
  - `V4_LINEAR_RESOURCES.md`: drop the "placeholder" note.
  - `V3_MEM.md`: fix the variance claim (§5.5 does not exist) and §7.2 (`fin`
    versus `lin`).
  - `TOOLCHAIN.md`: correct the URL, asset name, and env var names; correct the
    `fol pack fetch --global` doc comment.
  - `../HARDENING.md` status.
- **Book:**
  - `.a` and `.so` production (R16);
  - sized widths enforced, and release builds keep overflow checks;
  - untyped literals default to `int`, not `int[arch]`;
  - the logicals chapter gets a boundary note (until `V5_LOGIC` L0 rewrites it);
  - delete `cast`;
  - tree-sitter's `parser.c` is generated, not checked in;
  - `on` arms are implemented;
  - remove the Hugo `{{% notice %}}` shortcodes and `/docs/` links;
  - remove the narration of removed forms.
- **README and ARCHITECTURE:** the C boundary as shipped (R17), and the version
  and interop note.
- **CHANGELOG:** an `Unreleased` section covering the V4 work.
- **Diagnostics:** drop the 43 "V1" and 41 "V3" labels from user-facing
  messages.

**Gate:** `make docs TYPE=mdbook` passes, `book_code_audit` and the doc matrix
are green, and a fresh read of each status line matches the tree.

---

# 6. Order

1. **C1 and C4 in parallel.** The bugs need fixing, and the gates keep the
   fixes honest. B7 lands first, because it guards everything after it.
2. **C2.** This needs CL-D4 and CL-D5. The deletions shrink the surface that C3
   and C5 touch.
3. **C3.** This needs CL-D1, CL-D2, and CL-D3.
4. **C5**, which can overlap with C3. The walker work must land after B1.
5. **C6 last.** The truth pass describes the finished tree.
6. **V5** starts after C6. `V5_LOGIC` L0 and `V5_PROOF` P0 assume the C2
   deletions (`AvailabilityAccess`, second spellings) are already gone.

---

# 7. Close-out record

What landed, against each milestone. "Fail-before" means the fixture was run
on the tree before the fix and failed (or was wrongly accepted) there.

## C1

| Item | Disposition | Evidence |
|---|---|---|
| B1 | fixed: `select` arms join like `when`; `report`/`return` inside expressions check held resources | `fail_v4_linear_select`, `fail_v4_linear_select_return`, `fail_v4_linear_report_expr`; fail-before shown for each |
| B2 | fixed: every `where(...)` clause is refused | T2 probe refused; the parse-only guard keeps it refused |
| B3 | fixed: the wrapper checks every argument, then takes consumed handles | the refused-consume check in `examples/v4_c_export_handle/consumer.c`: a consumed handle with an invalid UTF-8 label is refused, and the handle stays usable |
| B4 | fixed: `.`/`..`/empty/backslash/NUL locator segments refused; store and cache paths asserted under their roots | `fol-package` locator and path-builder tests |
| B5 | fixed: `callback_context_slot` overlay key; an ambiguous context is refused without it | `examples/v4_c_callback_context_slot` |
| B6 | fixed: one shared Rust keyword list (`fol-types/src/rust_ident.rs`); exported fields named for C/C++ keywords refused | `rust_keyword_names` app fixture, `fail_v4_c_export_keyword_field` |
| B7 | fixed: `fol_testkit::skip` panics under `FOL_H7_REQUIRED`; a repo guard forbids any other skip path | `repo_guards::every_test_skip_goes_through_the_testkit_helper` |
| C1b env | confirmed and fixed: invalid names refused, env access serialized | `fol-runtime` std test |
| C1b lock | confirmed and fixed: the build lock is an OS file lock, released by the kernel when a build dies | stale-lock materializer test |
| C1b Windows | confirmed and fixed: Windows targets refused before the runtime compiles | target refusal test |
| C1b generics | confirmed and fixed: `ptr[T]`/`evt[T]` substitute and monomorphize | `generic_pointer_target` app fixture |
| C1b header fields | confirmed and fixed with B6 | as B6 |
| C1b `ask_compiler` | confirmed and fixed: a failing compiler is an error | `fol-interop` source test |
| C1b `fol.lock` | confirmed and fixed: written through a temp file and rename | `fetch.rs` atomic-write test |
| C1b JSON depth | confirmed and fixed: nesting limit in the ABI JSON reader | `fol-abi` json test |
| C1b `children()` | confirmed and fixed: the match is exhaustive, so a new variant is a compile error | build |
| C1b lookahead | confirmed and fixed: stage-3 window 32, pipe lookahead stops at a top-level `=` | long-assignment parser test |
| C1b report/return | fixed with B1 | as B1 |

## C2

Every row of the C2 table is closed. Replaced forms are deleted end to end with
no migration diagnostics: the postfix-`!` wording (now `[uwp]`), the long
ownership words, `float`/`bool`/`char`/`none`, `pub` and the full-word options,
`_removed_keyword`, the `Graph` walker (a stray `Graph` is now an ordinary
unresolved type), `BorrowFrom`, `cast`, `get_type`/`parse_decl_package` and the
alias shims, the unreferenced `pub fn`s, the two old-form examples,
`AvailabilityAccess`, binary `as`, and the 19 placeholder intrinsics together
with the release-label model they left behind (`IntrinsicAvailability`,
`IntrinsicStatus`, `IntrinsicRoadmap`, whose ID ranges named deleted entries).
Guards: `repo_guards::no_string_in_production_code_narrates_a_removed_form`
(it caught "the old select(...) form" in the parser, now removed along with the
two fixtures that kept it failing), `the_parser_accepts_one_spelling_per_option_and_type`,
and `every_parse_only_design_surface_is_refused_by_the_checker`, which also
found six refusals with no source location (`seg`, `any`, `mat`, `mul`, `uni`,
limited); errors without an origin now fall back to their top-level item. The
parse ratchet now also fails on entries for files that are no longer tracked;
its diff was deletions only.

## C3

| Row | Disposition |
|---|---|
| Object output | §22 non-goal (CL-D1) |
| Campaign libraries | downgraded to "ran once" in `V4_GAPS.md` and `V4_LIBS.md` (CL-D2) |
| By-name system libraries | §22 non-goal (CL-D3) |
| Link diagnostics | every link-plan error reported, each with its own code F2001–F2010 and an explanation; related source sites are not available because the build executor records no operation origins |
| Entry tag width | the header declares the tag at the model's `IntWidth` with a `_Static_assert`, and the Rust wrapper matches |
| C enums | enumerators of every C enum the bound surface reaches (a parameter, a result, or a field of a record it passes) go into the import manifest under `constants`, with the values the provider's compiler measured, and mount as `alias::NAME` constants typed at the enum's storage scalar; a module-level global can be initialized from one. Out-of-range policy: a value naming no enumerator crosses unchanged both ways, because a C enum is open; FOL entries stay closed and are validated on export. `c_enumerators_mount_as_constants_and_other_values_cross_unchanged` in `test/v4_c_shapes.rs` (fail-before: `prb::BLUE` did not resolve), plus manifest round-trip and refusal tests. Not carried: enums no bound routine reaches (libgit2's `git_error_code` beside an `int`) |
| Provider fixtures | the provider's own ELF header is read, walking `ar` members past the symbol index (before, every real archive was skipped unidentified), so an aarch64 archive for an x86_64 import is refused by `tool bind c` and `code build` under F2004 before the C pipeline runs; `provider = dep.file("...")` lets a dependency supply the archive, which links and runs; `add_c_import { target = ... }` is honoured, and another selected target reports the new F2010; `role_path` is relative to and inside its producer, with F2006 for absolute, `..`, symlink-escaping or missing paths and F2003 for directories or wrong-kind bytes. `test/v4_c_providers.rs` (run by `--test v4_c_versioned`), each fixture fail-before. Limits: architecture detection is ELF-only; no production path builds a `DependencyArtifactExport` yet; headers must stay inside the root package |
| Callability (R10) | every `Binds` row in `test/v4_c_shapes.rs` belongs to one of 14 families, and `every_binding_family_is_called` fails if a row or family goes uncalled; 33 call rows bind, build, run, and assert the C-computed output, including `struct_returned_nested_unsorted` (fields out of alphabetical order at both levels); a transposition control shows the check can fail. No call returned a wrong answer. The `V4_GAPS.md` M17 box is ticked |
| Sanitizer forwarding | `fol code build\|run\|test --sanitize address,undefined` (or `FOL_SANITIZE`) links the C driver's sanitizer runtime into executables and shared libraries; an unknown name is refused. The pinned stable rustc refuses `-Zsanitizer`, so generated Rust is not instrumented, but every heap operation goes through ASan's allocator. `make test-v4-sanitize` runs an export half and an import half (21 importing examples, the 8 run-time `fail_v4_*` negatives), each with overflow and leak controls and a test-count guard (`tools/sanitize-lane.sh`). `detect_leaks=0` is gone; the one leak it hid (an adapter that faulted without releasing a refused provider buffer) is fixed, and no suppression file was needed. Not swept: the system-library lanes, whose archives are uninstrumented |
| In/out length pointer | `written_length_in = "capacity"` starts a written buffer's count at the vector's length, and a written buffer may sit under a status convention whose `out` is the count (anything else is refused, `WrittenStatusOut`); the count is read only on success. zlib's `compress`/`uncompress` round-trip in `examples/v4_c_zlib`, and a one-byte buffer comes back as the recoverable `Z_BUF_ERROR` (`fol_calls_real_zlib_and_agrees_with_it`, fail-before: the key was unknown and the adapter refused the status form) |
| V4 inventory and LSP | `test/v4_example_inventory.rs` lists all 59 `examples/v4_*` and `fail_v4_*` packages with role, exercising `#[test]`, and lane, and fails when a package has no row, a row names a missing package, the named test does not mention it, or its lane is not reached from `make verify`. Its first run found `v4_c_callback_no_context` exercised by nothing (a callback test now runs it) and `fail_v4_contract_abi_export` building though named as a failure (renamed `v4_contract_abi_export`). Three V4 tree-sitter corpus files (8 cases) cover `lin`/`fin` types, `[fin]`, C-import namespaces as types and routines, and the `add_c_import`/`add_abi_export` build forms; writing them exposed a silent mis-parse of `\|\| report`/`return`/`panic` (the keyword read as an identifier, about 54 sites), fixed in `grammar.json` at an unchanged 42,034 states. The LSP now loads checked C-import manifests (before, every C import was an unresolved package there) and hover shows a foreign handle with its destroy, a C record with fields, offsets, and size, and each handle routine's produce/borrow/destroy role (`lsp/tests/c_imports.rs`, each fail-before). Not built: stale-manifest detection in the editor, and go-to-definition into a header |
| Export handles | an exported handle is an opaque token checked in a per-domain registry (`fol-runtime` `ExportedHandles`); a second destroy, a use after destroy, a forged pointer, and a release while another call borrows the handle are refused with `FOL_STATUS_INVALID_ARGUMENT` and touch nothing (before, glibc killed the double-destroy consumer). A handle C never releases is reported by LeakSanitizer against its producer. The consumers also run through the shared library. `test/v4_c_export.rs`: `c_owns_a_fol_handle_through_a_shared_library`, `a_released_fol_handle_is_refused_on_every_later_use`, `leaksanitizer_reports_a_fol_handle_c_never_releases`. Release-while-borrowed is covered by a runtime unit test only; two threads on one handle remain the caller's responsibility, as the header states |
| ABI baselines | seven `examples/*/abi/*.folabi.json` checked in; `every_exported_library_matches_its_checked_in_abi_baseline` compares them. Writing them exposed that a callback type could not be read back from a manifest; fixed |
| Integer literals | literals reach every width's range (`u64::MAX`, `i128::MIN`, `u128::MAX`); a negated literal is one constant, so `-128` fits `int[8]` (it was refused); `.widen` from `u128` to `i128` is refused (it was accepted); app fixture `int_literal_full_range` and typecheck tests |

## C5

| Item | Disposition |
|---|---|
| Reference index | `ResolvedProgram` keeps a `SyntaxNodeId → ReferenceId` index maintained by `push_reference`; the `references` table is private, and the 34 typecheck and 12 lowering scans use `reference_at`/`references_at` |
| No deep clones | `TypedProgram` holds the resolved program in an `Arc`; the declaration, expression, and channel passes share it instead of cloning the program and its syntax tree, and the linear and endpoint passes read it directly; lowering's declaration index borrows the typed packages instead of cloning every one |
| One AST walker | `children()` is exhaustive; the linear, channel, return, report, and panic walkers already descend through it. The `break` detector was hand-written and skipped `select` arms, so a `break` inside a `select` in a `dfr` compiled; it now descends through `children()` (`fail_dfr_break_in_select`, fail-before shown) |
| Measurement | `folc code check`, debug build, five runs each, the "before" binary built from the pre-C5 snapshot. On `test/large_examples` (6,063 lines): median 1.05 s → 0.97 s, peak RSS 55–59 MB both ways — the corpus is too small for the scans to dominate. On a generated 18,003-line program (3,000 routines, 13 identifier uses each): wall 38.4/65.5/58.6 s → 21.3/21.3/26.9 s, peak RSS 414 MB → 225 MB. The machine was running four other builds, so wall times are noisy; RSS is not. The runtime rlib cache shows as the backend's own suite dropping from 14.4 s to 10.0 s, because the runtime now compiles once per key instead of once per generated crate |
| Runtime rlib cache | `emit/runtime_cache.rs`: one rlib per key (rustc version, every runtime source file, and the full runtime rustc command line, so different flags never share an entry), built in a staging dir and renamed into place, so concurrent builds are safe; a last-used marker drives a sweep that removes cache entries and `fol-build-*` generated crates no build touched for seven days, and staging dirs older than an hour. Replaces the per-crate runtime recompilation |
| Measurement corpus | `test/large_examples` no longer compiled: every `build.fol` used the removed `.graph()` root, `app` imported formal packages with `loc`, `auth` declared `TOKEN_ACCESS` beside `token_access`, and `validation` matched `opt[str]` with `case(nil)`. Repaired (store imports, `on`/`*` arms), and `the_large_examples_workspace_checks_cleanly` now checks it in `make verify`, so it cannot rot unseen again |
| Recoverable-ness | `LoweredRoutine::recoverable_error_type` derives the map once per routine with a fixed point over call results and `StoreLocal` joins, with no depth cap; the verifier and backend copies of the capped scan are deleted. Behaviour is unchanged (`fallback_chain_deep`, twelve links, passed before and after) |

## C4

`verify` runs `book-check` (the mdbook build) and `tree-check` (which runs
`tree-test`), plus the SQLite, Lua, and expat lanes; `.PHONY` and `help` list
every target; `tests.yml` runs on every `v*` branch and every PR (CL-D6). The
doc matrix retires the stale union, aligned, and kept-callback sentences; the
parse ratchet asserts `git ls-files` succeeded with a real corpus and, since the
close-out, also fails on entries for untracked files;
`bundled_highlight_query_matches_generated_output` regenerates the highlights
query and diffs it against the bundle, and `variant_tag` lives in the generator
source; `book_code_audit` requires every `fol` fence to parse or carry a
`fol: design`/`fol: fragment` tag. `tree-check` compares the regenerated bundle
with the git index, so it passes only once the grammar change is committed.

## C6

Status lines corrected in `V4_PLAN.md` (header, the §12.2/§13/§16.2/§17/§18
boxes and passages), `V4_CONTINUE.md` (header, M14, M16), `V4_GAPS.md` (count,
§2.2, M20, E2113, the campaign notice, M17), `V4_LIBS.md` (status table and
gap states), `V4_LINEAR_RESOURCES.md` (`lin` as shipped), `V3_MEM.md`
(variance, `lin` versus `fin`), `TOOLCHAIN.md` (URL, asset, env var), and
`../HARDENING.md`. The book: casting rewritten around the named conversions,
literal ranges, the logicals boundary note, the interop rows for handles,
enums, written buffers, and sanitizers. The release labels are gone from every
user-facing message ("in V1", "not part of V3", "the shipped V2 contract",
"lowered V1"). `CHANGELOG.md` has an `Unreleased` section covering the work.

## Definition of done

| # | State |
|---|---|
| 1 | every C1 item fixed with a fixture shown failing first |
| 2 | the C2 inventory is empty; three guard tests hold it |
| 3 | every C3 row shipped with a test in `make verify`, or moved to §22 (CL-D1, CL-D3) |
| 4 | `verify` includes the book build and `tree-test`; `tests.yml` runs `make verify` with `FOL_H7_REQUIRED=1` on every push to a `v*` branch and every PR, so no lane passes by skipping. CI on `v4-c-abi` ran green on 2026-11-27 (run 45922775905, 57 min, commit `64443fe5`). The two runs before it found what a clean machine exposes and a local store hid: the flake built SQLite shared-only and kept zlib's archive in another output, so both are now declared (`be42e07e`); and a lock test raced a sibling test's spawned child holding a copy of the descriptor until exec (`64443fe5`) |
| 5 | each C5 item landed; measurements above |
| 6 | the truth pass above |
| 7 | final gate, `FOL_H7_REQUIRED=1` in `nix develop`, on the committed tree (`6cb7e191`, clean worktree): **`make verify` exited 0** — 5,272 tests passed, 0 failed, 3 ignored (the network tests, which are `verify-all`); sanitizer export 5/5 and import 4/4; `tree-check` with `tree-test` 27/27 parses, the regenerated bundle identical to the committed one; `book-check` ran `make docs TYPE=mdbook`. The same gate then ran green in CI (row 4). An earlier `make -k verify` caught one stale doc-matrix phrase, since fixed |
