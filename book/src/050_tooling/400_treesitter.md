# Tree-sitter Integration

The Tree-sitter side of FOL is the editor-facing syntax layer.

It is not the compiler parser.

## What Is In The Repo

The editor crate carries:

- the grammar source
- executable corpus cases with expected syntax trees
- a raw showcase fixture kept outside the corpus directory
- query files on disk

Canonical query assets live as real files, not just embedded Rust strings:

- `queries/fol/highlights.scm`
- `queries/fol/locals.scm`
- `queries/fol/symbols.scm`
- `queries/fol/folds.scm`
- `queries/fol/indents.scm`
- `queries/fol/textobjects.scm`
- `queries/fol/injections.scm`
- `queries/fol/tags.scm`

This is intentional because editors such as Neovim expect query files on disk in
the standard Tree-sitter layout.

With the `tree-sitter` cargo feature enabled, the generated C parser and the
vendored tree-sitter C runtime (`tree-sitter/runtime/`) are also compiled into
`fol-editor`. Therefore `fol tool parse`, `fol tool highlight`,
and `fol tool symbols` use the same parser and query assets directly
in-process. Their reported trees, captures, symbols, scopes, and `ERROR` nodes
are runtime results, not grammar/query byte counts or source-text
approximations. These inspection commands do not require an external
Tree-sitter installation. The feature is off by default: a default `folc`
answers those three commands with an error naming the rebuild,
`cargo build --release --bin folc --features tree-sitter`.

## Generated Bundle

To generate a Neovim-consumable bundle, run:

```text
fol tool tree generate /tmp/fol
```

That writes a bundle containing the grammar, query assets, executable corpus
cases, and `test/fixtures/showcase.fol` under the target directory. The
showcase is intentionally a raw `.fol` fixture rather than a corpus case.
Generated file ownership is recorded in `.fol-tree-generated`: later runs
remove retired manifest-owned assets while preserving files the user added to
the destination. Unsafe absolute or parent-traversing manifest entries are
rejected rather than removed. The generator also rejects a symlink at the
destination root or anywhere along a managed asset path, so generated writes
and retired-file cleanup cannot escape the selected bundle root.

Generation and parser validation happen in a temporary staging directory.
Only a complete bundle is committed to the destination; a generator or commit
failure leaves an existing bundle unchanged, including its ownership manifest
and retired assets.

Bundle generation is the one public Tree-sitter command that invokes the
external `tree-sitter` CLI. The parser used by the ordinary inspection
commands is compiled into `folc` and does not need that executable.

### The grammar is generated from Rust

The grammar rules live in **`lang/tooling/fol-editor/src/grammar.rs`** and render directly to Tree-sitter's JSON input format (`tree-sitter/src/grammar.json`). There is no `grammar.js` and no JavaScript anywhere in this pipeline: Tree-sitter's own input format is JSON, and `grammar.rs` constructs and serializes that JSON directly in pure Rust.

Nothing in FOL needs Node. Not building, not testing, not the editor, not consuming a generated bundle. `src/parser.c` is not checked in: with the `tree-sitter` feature, `fol-editor`'s `build.rs` generates `$OUT_DIR/src/grammar.json` from `src/grammar.rs`, runs the pinned `tree-sitter generate` into the build's output directory, and compiles the result together with the vendored tree-sitter C runtime (`tree-sitter/runtime/`, version 0.26.11, MIT) by invoking the system C compiler (`CC`, default `cc`) and `ar` directly, so the tree-sitter CLI (0.26, from the dev shell) and a C compiler are build dependencies of that feature. No crates are involved. Without the feature the build script does nothing. `tree-sitter/src/grammar.json` stays checked in as a synced generated artifact for editors and external Tree-sitter tooling, and tests fail if it drifts from `src/grammar.rs`. Regenerating by hand is JS-free too:

```text
FOL_GRAMMAR_UPDATE=1 cargo test -p fol-editor checked_in_grammar_json_matches_generated_output
tree-sitter generate src/grammar.json
```

`fol tool tree generate <dir>` runs the same pipeline inside a staging directory.

### Editing the grammar

Rules are Rust combinator calls (`seq`, `choice`, `opt`, `rep`, `rep1`, `field`, `prec_left`, `prec_right`, `s`, `pat`, `sym`) inside `lang/tooling/fol-editor/src/grammar.rs`. A new rule needs two edits in `src/grammar.rs`: the `g.rule(...)` definition and a reference to it from wherever it should be reachable (`expr_atom` for an expression form).

After editing `src/grammar.rs`:

1. **Refresh the checked-in `grammar.json`** with `FOL_GRAMMAR_UPDATE=1 cargo test -p fol-editor checked_in_grammar_json_matches_generated_output` (or `fol tool tree generate`).
2. **Verify corpus and queries** with `make tree-check`.

A generation failure prints the conflict Tree-sitter could not resolve. Adding the named rule to `add_conflicts` in `src/grammar.rs` (or specifying precedence/associativity) resolves it.

### Size of the generated parser

`src/parser.c` is about 42 MB of C text, with about 26,000 parse states, and
compiles to a library of 9 MB. Generating it takes between one and two minutes
and 6 GB of memory. FOL lets a declaration, a statement and an expression stand
in many of the same places, and the states come from there. These changes were
measured, and none is worth its price:

| Change | States | `parser.c` | Cost |
|---|---|---|---|
| none | 26,189 | 42.5 MB | |
| no declarations in `when` arms and pipe stages | 26,187 | 42.2 MB | valid code fails |
| no module body in `def` values | 26,122 | 42.2 MB | valid code fails |
| no `while`, `each`, short routine and template as an operand | 26,361 | 41.7 MB | valid code fails |
| only expressions as pipe stages | 23,385 | 37.6 MB | valid code fails |

The intended consumer path is:

- generate bundle
- point the editor's Tree-sitter parser configuration at that bundle
- let the editor compile/use the parser from there

## File Ownership

### Intentionally Handwritten

These files are human-authored and should remain so:

| File | Purpose | Owner |
|------|---------|-------|
| `src/grammar.rs` | Grammar rules, precedence, conflicts (generates `tree-sitter/src/grammar.json`) | Editor/syntax maintainer |
| `queries/fol/highlights.base.scm` | Highlight capture groups and query patterns (generates `highlights.scm`) | Editor/syntax maintainer |
| `queries/fol/locals.scm` | Scope and definition tracking | Editor/syntax maintainer |
| `queries/fol/symbols.scm` | Symbol navigation captures | Editor/syntax maintainer |
| `test/corpus/*.txt` | Corpus programs plus their expected node trees | Editor/syntax maintainer |

Do not attempt to generate these from the compiler parser. The parsing models
are different and auto-generation creates more fragility than value.

### Validated Against Compiler Constants

These facts appear in handwritten files but are validated by integration tests
to stay in sync with compiler-owned constants:

| Fact | Handwritten Location | Compiler Source |
|------|---------------------|-----------------|
| Builtin type names | `highlights.scm` regex `^(int\|bol\|...)$` | `BuiltinType::ALL_NAMES` in `fol-typecheck` |
| Dot-call intrinsic names | `highlights.scm` regex `^(len\|echo\|...)$` | Implemented `DotRootCall` entries in `fol-intrinsics` |
| Container type names | `highlights.scm` node labels + `grammar.json` choice | `CONTAINER_TYPE_NAMES` in `fol-parser` |
| Shell type names | `highlights.scm` node labels + `grammar.json` choice | `SHELL_TYPE_NAMES` in `fol-parser` |
| Source kind names | `highlights.scm` node labels + `grammar.json` choice | `SOURCE_KIND_NAMES` in `fol-parser` |

The sync tests live in `test/run_tests.rs` under `treesitter_sync`. If you add
a new builtin type, intrinsic, container, shell, or source kind to the compiler,
these tests fail until the tree-sitter files are updated to match.

## When To Update Tree-sitter Files

### src/grammar.rs

Update when:

- A new declaration form is added (e.g. a new `seg` or `lab` declaration)
- A new expression or statement form is added
- A new type syntax is added (e.g. a new container or shell family)
- A new source kind is added
- Operator precedence or conflict rules change

Do not update for:

- New diagnostic codes or error messages
- New resolver/typecheck rules that don't change syntax
- New intrinsics (these use existing `dot_intrinsic` grammar rule)

### highlights.scm

Update when:

- A new keyword needs highlighting
- A new builtin type is added to the compiler
- A new implemented dot-call intrinsic is added
- A new container or shell type family is added
- A new source kind is added
- Highlight group policy changes (e.g. moving a keyword from `@keyword` to `@keyword.function`)

### locals.scm

Update when:

- Scope rules change (e.g. new block forms that introduce scopes)
- Definition capture patterns change

### symbols.scm

Update when:

- New declaration forms should appear in document symbol navigation

### Corpus fixtures

Update when:

- Any grammar rule is added or modified
- A new syntax family needs parse-tree validation

## Corpus Coverage Expectations

Corpus fixtures live in `tree-sitter/test/corpus/` and cover syntax families:

| Corpus File | Covers |
|-------------|--------|
| `declarations.txt` | `use`, `ali`, `typ`, `fun`, `log`, `var` declarations |
| `expressions.txt` | Intrinsic calls, `when`/`loop` control flow, `break`/`return`, index and slice access |
| `recoverable.txt` | Error propagation (`/`), `report`, pipe-or (`\|\|`) |
| `v3_ownership.txt` | owned allocation, borrow options, `~var`, and give-back |
| `v3_pointers.txt` | nested `ptr[...]` / `chn[...]` types, `@` types, address-of, and dereference |
| `v3_deferred.txt` | `dfr` and error-only `edf` blocks |
| `v3_channels_select_mutex.txt` | spawn, channel endpoints, multi-arm `select`, and `mux[T]` parameters |
| `v3_eventuals.txt` | spawn plus `\| async` and `\| await` stages |
| `v3_lexical_boundaries.txt` | multiline backtick/slash-block comments, exact `[doc]`, and raw single-quoted character/string boundaries |
| `v3_when_arms.txt` | `when` match arms, `is`/`in`/`has`/`of`/`on` clauses, and defaults |
| `v3_closures.txt` | anonymous routines, capture lists, and pipe lambdas |
| `v4_linear.txt` | linear capability types and release obligations |
| `v4_c_import.txt` | C-import handles, records, buffers, and failure routes |
| `v4_c_build.txt` | C-import and C-export `build.fol` declarations |
| `v5_logic_proof.txt` | relations, queries, logical clauses, ghost decls, theorems, tactics, `clc`, mutual `ind`, and loop measures |
| `v5_lawful.txt` | lawful standards, default bodies, receiver theorems, qualified law proofs, and bounded law theorems |
| `v6_asm.txt` | inline `asm[]` target dispatch blocks, arch/feature arms, and raw assembly blocks |

Every file in this directory is a real Tree-sitter corpus case: the FOL source
appears before `---`, and the exact expected node tree appears after it. A raw
fixture without an expected tree belongs under `tree-sitter/test/fixtures/`,
not under `test/corpus/`.

Regenerate the checked-in bundle and execute the external corpus runner with:

```text
make tree-test
```

This lane fails when zero corpus cases execute, when any expected tree drifts,
or when any case fails. Ordinary Rust editor tests also export the bundle to a
temporary root and require the external runner to execute every registered
case successfully.

When a new syntax family is added, it should have corpus coverage. The expected
families that should each have at least one corpus example:

- Import declarations (`use`)
- Type declarations (`typ`, `ali`)
- Routine declarations (`fun`, `log`)
- Variable declarations (`var`)
- Control flow (`when`, `loop`, `case`, `break`, `return`)
- Expressions (binary, call, field access, dot intrinsic)
- Container and shell types
- Record and entry types
- Error handling (`report`, pipe-or, `check`)
- V3 ownership and pointer sigils in both expression and nested type positions
- V3 deferred blocks (`dfr` / `edf`)
- V3 processor syntax (`[>]`, `chn[...]`, channel endpoints, `select`, `mux[T]`,
  `\| async`, and `\| await`)
- compiler-recognized lexical protection boundaries, especially multiline
  comments and raw single-quoted literals containing V3 sigils or braces

Tree-sitter keeps the compiler lexer's four comment classes visible: ordinary
backtick, exact `` `[doc]...` `` documentation comments, `//`, and non-nested
`/* ... */`. Backtick, documentation, and slash-block comments may span lines.
Single quotes remain raw: backslashes do not introduce escapes, one Unicode
scalar is a character, and empty or multi-scalar payloads are raw strings.

## What Tree-sitter Is For

Use the Tree-sitter layer for:

- highlighting
- locals and capture queries
- symbol-style structural views
- text objects, folds, indents, injections and tags

Do not use it as a substitute for typechecking or resolution.

Those remain compiler tasks.

In particular, tree-sitter does not decide whether a unique-pointer field can
be dereferenced, whether a moved owner can be reinitialized in deferred work,
whether deferred cleanup may initiate `report`, whether a call is a legal
direct spawn/async target, whether a nested routine implicitly captures an
outer local, whether a recoverable eventual remains live across fallthrough or
an exiting `break`/`return`/`report`, whether `await` is used inside `edf`, or
whether mutex effects can occur inside `dfr`/`edf`. The LSP reports compiler
diagnostics for those semantic boundaries. Tree-sitter is responsible only for
the corresponding syntax shape, highlighting/query captures, and corpus
coverage. The exact positive and negative processor package matrix lives in the
[shipped processor inventory](../900_processor/_index.md#shipped-example-inventory).

When a language feature changes syntax, use the
[Feature Update Checklist](./450_feature_checklist.md) to decide whether the
grammar, queries, corpus, or generated language facts also need updates.
