# Architecture

This document describes how the FOL compiler is organized, how crates
depend on each other, and how data flows from source to binary.

## Build Surface Layers

The public `build.fol` surface is intentionally layered.

Current public layering:

- `.build()`
  ambient package build context
- `build.meta({...})`
  package identity and package metadata
- `build.add_dep({...})`
  direct dependency declarations
- `build.graph()`
  artifact, step, option, and generated-file graph mutation

This split is intentional:

- package metadata is not graph mutation
- direct dependency declarations are not artifact declarations
- graph construction should not become a catch-all stringly package API

Near-term build-system expansion should stay inside this layering rather than
replace it:

- dependency handles returned from `build.add_dep({...})`
- unified output handles for generated and copied files
- explicit dependency build-argument forwarding
- cleaner install-prefix/output-root behavior

The design constraint is:

- richer build values on top of the current layers
- no return to YAML manifests
- no reintroduction of public `Graph`/`Build` type names

### Capability and execution are separate

Build evaluation produces two related but distinct decisions:

1. An artifact selects `fol_model = "core" | "memo"` (`memo` is the default).
   A package-level internal `standard` dependency raises only a `memo`
   artifact's effective API tier to hosted; a `core` artifact remains `core`.
2. A run or test command checks whether the selected machine target can execute
   on the build host. This check does not inspect bundled-std presence.

That split mirrors the useful part of Rust's `no_std` model: FOL `core` is the
no-FOL-heap source surface, and `memo` adds alloc-like source facilities.
Toolchain process launching, compiler/linker execution, and the backend-only
entry adapter are implementation substrate rather than language capabilities.

The current frontend has no cross-target runner hook. It may build a foreign
target, but `run` and `test` reject that target until it is handed to an
appropriate external runner. Adding bundled `std` does not affect that check.

## Workspace layout

```
lang/
  compiler/       front-end: source --> typed IR
    fol-types         shared type definitions and traits
    fol-stack         on-demand stack growth for the recursive front-end passes
    fol-json          JSON values, encoding, and decoding for diagnostics, CLI
                      summaries, and the LSP wire format
    fol-abi           the canonical C ABI model: type table, foreign interfaces,
                      manifests, and fingerprints. Depends only on fol-types,
                      because the compiler and the interop stack both consume it
    fol-stream        file/directory to character-stream conversion
    fol-lexer         4-stage tokenization pipeline
    fol-parser        AST-only parser (no semantic analysis)
    fol-diagnostics   error formatting and diagnostic output
    fol-intrinsics    compiler-owned builtin operation registry
    fol-package       package identity, metadata, git, lockfiles
    fol-resolver      whole-program name resolution and scope graph
    fol-typecheck     type checking, inference, and capability enforcement
    fol-lower         typed AST to backend-oriented lowered IR
    fol-logic         checked rule IR for logicals: safety, stratification,
                      semi-naive and reference evaluators, derivations; the
                      typechecker lowers every exec `log` into it, lowering
                      carries its clause plans, and the backend emits
                      machine code per plan
    fol-kernel        the trusted proof kernel (Lean 4's type theory); no
                      dependencies and no `unsafe`
    fol-proof         the untrusted prover over fol-kernel: elaborator,
                      tactics, automation, reflection of lowered exec code,
                      verdict cache, and the front end that converts ghost and
                      proof declarations from the parser AST; it runs after
                      lowering in `code check` and `code build`

  execution/      back-end: IR --> binary + runtime
    fol-build         build graph IR, build.fol API, executor
    fol-runtime       runtime support library in assembly, embedded in folc
                      and linked into output binaries (not a Cargo crate)
    fol-backend       machine-code generation and linking

  tooling/        user-facing tools
    fol-self          the `fol` binary: toolchain manager and dispatcher
    fol-frontend      the `folc` engine: CLI surface, workspace orchestration
    fol-editor        LSP server and tree-sitter integration
    fol-interop       checked handoff to the PARC/LINC/GERC pipeline
    fol-testkit       RAII scratch directories for tests, removed on unwind
```

Two binaries come out of the workspace. `fol` (from `fol-self`) is the
toolchain manager users put on PATH: it owns `fol self …` (install, link,
default, list, remove, which, update) and execs the right versioned `folc` for every
other command, selected via `+<toolchain>`, `FOL_TOOLCHAIN`, the `//fol X.Y.Z`
pin on the first comment line of `build.fol`, or the configured default.
`folc` (the root package's binary, built from `fol-frontend/src/main.rs`) is
the self-contained engine; installed toolchains ship it alongside `std/`,
which it resolves relative to its own binary. The runtime library is embedded
in `folc` itself. See the book's
Toolchain Management chapter for the full contract.

## Dependency graph

### Layered view

Every crate only depends on crates in the same layer or a layer above it. The
entire workspace has **zero third-party external crates**: `Cargo.lock` locks
only the 4 pinned FOL companion crates (`follang-asma`, `follang-gerc`,
`follang-linc`, `follang-parc`). Foundational utilities (`fol-json`,
`fol-stack`, `fol-kernel`, and `fol-editor`'s tree-sitter binding) are
implemented in-tree.

```
LAYER 0 — foundations (no workspace dependencies)

  ┌───────────┐  ┌───────────┐  ┌──────────┐  ┌───────────┐  ┌────────────┐
  │ fol-types │  │ fol-stack │  │ fol-json │  │ fol-logic │  │ fol-kernel │
  └───────────┘  └───────────┘  └──────────┘  └───────────┘  └────────────┘
  ┌────────────┐  ┌─────────────────┐  ┌────────────────┐  ┌─────────────────┐
  │ fol-stream │  │ fol-diagnostics │  │ fol-intrinsics │  │   fol-runtime   │
  │            │  │                 │  │                │  │                 │
  │ files to   │  │ error display   │  │ builtin ops    │  │ containers,     │
  │ character  │  │ and diagnostic  │  │ registry       │  │ strings, tasks, │
  │ streams    │  │ formatting      │  │ (.eq, .len,    │  │ faults, in      │
  │            │  │                 │  │  .echo, etc)   │  │ assembly        │
  └────────────┘  └─────────────────┘  └────────────────┘  └─────────────────┘
        │                  │                    │
       │              │                  │                    │                   │
-------│--------------│------------------│--------------------│-------------------------
       │              │                  │                    │                   │
       ▼              ▼                  │                    │                   │
LAYER 1 — tokenization                   │                    │                   │
                                         │                    │                   │
  ┌──────────────────────────────────┐   │                    │                   │
  │           fol-lexer              │   │                    │                   │
  │                                  │   │                    │                   │
  │  characters --> tokens           │   │                    │                   │
  │  4-stage: stream -> chars ->     │   │                    │                   │
  │           tokens -> elements     │   │                    │                   │
  │                                  │   │                    │                   │
  │  deps: types, stream             │   │                    │                   │
  └──────────────────────────────────┘   │                    │                   │
       │                                 │                    │                   │
-------│---------------------------------│--------------------│-------------------│-----
       │                                 │                    │                   │
       ▼                                 ▼                    │                   │
LAYER 2 — syntax                                              │                   │
                                                              │                   │
  ┌─────────────────────────────────────────────────────┐     │                   │
  │                    fol-parser                       │     │                   │
  │                                                     │     │                   │
  │  tokens --> untyped AST                             │     │                   │
  │  declarations, expressions, types, control flow     │     │                   │
  │  no semantic analysis during parsing                │     │                   │
  │                                                     │     │                   │
  │  deps: types, stream, lexer, diagnostics            │     │                   │
  └─────────────────────────────────────────────────────┘     │                   │
       │                                                      │                   │
       ├──────────────────────────────────┐                   │                   │
       │                                  │                   │                   │
-------│----------------------------------│-------------------│-------------------│-----
       │                                  │                   │                   │
       ▼                                  ▼                   │                   │
LAYER 3 — build system + packages                             │                   │
                                                              │                   │
  ┌────────────────────────────┐ ┌───────────────────────────┐│                   │
  │        fol-build           │ │       fol-package         ││                   │
  │                            │ │                           ││                   │
  │  owns all build logic:     │ │  re-exports fol-build     ││                   │
  │   - build graph IR         │ │  adds package concerns:   ││                   │
  │   - build.fol API surface  │ │   - PackageIdentity       ││                   │
  │   - build.fol executor     │ │   - build.fol metadata    ││                   │
  │   - artifact definitions   │ │   - git fetch/clone       ││                   │
  │   - step ordering          │ │   - lockfile handling     ││                   │
  │   - option resolution      │ │   - build entry validation││                   │
  │   - dependency surfaces    │ │   - session/root discovery││                   │
  │   - native artifact decls  │ │                           ││                   │
  │   - codegen definitions    │ │  deps: build, diagnostics,││                   │
  │   - capability enforcement │ │        lexer, parser,     ││                   │
  │                            │ │        stream             ││                   │
  │  deps: diagnostics, lexer, │ └───────────────────────────┘│                   │
  │        parser, stream      │       ▲                      │                   │
  └────────────────────────────┘       │                      │                   │
       ▲                               │                      │                   │
       └───────────────────────────────┘                      │                   │
                                                              │                   │
--------------------------------------------------------------│-------------------│-----
       │                                                      │                   │
       ▼                                                      │                   │
LAYER 4 — name resolution                                     │                   │
                                                              │                   │
  ┌───────────────────────────────────────────────────────┐   │                   │
  │                    fol-resolver                       │   │                   │
  │                                                       │   │                   │
  │  AST + packages --> scoped name graph                 │   │                   │
  │  resolves imports across package boundaries           │   │                   │
  │  builds scope graph with visibility rules             │   │                   │
  │  uses build graph to understand declared modules/deps │   │                   │
  │                                                       │   │                   │
  │  deps: types, build, package, parser, diagnostics,    │   │                   │
  │        lexer, stream                                  │   │                   │
  └───────────────────────────────────────────────────────┘   │                   │
       │                                                      │                   │
-------│------------------------------------------------------│-------------------│-----
       │                                                      │                   │
       ▼                                                      ▼                   │
LAYER 5 — type checking                                                           │
                                                                                  │
  ┌──────────────────────────────────────────────────────┐                        │
  │                   fol-typecheck                      │                        │
  │                                                      │                        │
  │  resolved names --> typed workspace                  │                        │
  │  checks shipped V1, V2, and V3 language surfaces     │                        │
  │  scalars, records, entries, containers, routines     │                        │
  │  error types, shell types, conversions               │                        │
  │                                                      │                        │
  │  deps: diagnostics, intrinsics, logic, parser,       │                        │
  │        resolver                                      │                        │
  └──────────────────────────────────────────────────────┘                        │
       │                                                                          │
-------│--------------------------------------------------------------------------│-----
       │                                                                          │
       ▼                                                                          │
LAYER 6 — lowering                                                                │
                                                                                  │
  ┌──────────────────────────────────────────────────────────┐                    │
  │                     fol-lower                            │                    │
  │                                                          │                    │
  │  typed workspace --> lowered IR                          │                    │
  │  produces: LoweredWorkspace                              │                    │
  │    - LoweredPackage    (package grouping)                │                    │
  │    - LoweredRoutine    (functions/procedures with CFG)   │                    │
  │    - LoweredBlock      (basic blocks with instructions)  │                    │
  │    - LoweredInstr      (individual operations)           │                    │
  │    - LoweredTerminator (jump, branch, return)            │                    │
  │    - LoweredTypeDecl   (type definitions)                │                    │
  │    - LoweredSourceMap  (source location tracking)        │                    │
  │                                                          │                    │
  │  deps: diagnostics, intrinsics, logic, parser, resolver, │                    │
  │        typecheck                                         │                    │
  └──────────────────────────────────────────────────────────┘                    │
       │                                                                          │
-------│--------------------------------------------------------------------------│-----
       │                                                                          │
       ▼                                                                          ▼
LAYER 7 — code generation

  ┌──────────────────────────────────────────────────────────────────────────────────┐
  │                              fol-backend                                         │
  │                                                                                  │
  │  lowered IR + build graph --> machine code --> object --> linked binary          │
  │                                                                                  │
  │  1. receives lowered IR from fol-lower                                           │
  │  2. receives build graph from fol-build (via fol-frontend)                       │
  │  3. checks that it can compile every reachable routine, and optimizes the IR     │
  │  4. generates machine code and encodes it into an object with asma               │
  │  5. assembles the embedded runtime into libfol_runtime.a, or reuses a cached one │
  │  6. links host programs, board images, the Cortex-M archive, and the browser     │
  │     module itself, and all else with the target's C compiler driver              │
  │                                                                                  │
  │  includes: name mangling, layout planning, register allocation,                  │
  │            unwind tables, C ABI exports and imports                              │
  │                                                                                  │
  │  deps: abi, build, intrinsics, logic, lower, parser, resolver, types;            │
  │        embeds fol-runtime                                                        │
  └──────────────────────────────────────────────────────────────────────────────────┘
       │
       ▼
  binary artifact (.fol/build/<profile>/bin/<target>/<name>)
```

### Tooling layer

The tooling crates sit beside the pipeline and reach into multiple layers.

```
  ┌──────────────────────────────────────────────────────────────────┐
  │                        fol-frontend                              │
  │                                                                  │
  │  the folc engine binary (invoked through the fol manager)        │
  │  orchestrates the full pipeline: parse -> resolve -> check ->    │
  │  lower -> prove -> backend                                       │
  │  also hosts: workspace discovery, build evaluation,              │
  │              command dispatch (build, run, test, check, edit)    │
  │                                                                  │
  │  deps: package, stream, lexer, parser, resolver, typecheck,      │
  │        lower, proof, backend, editor, diagnostics                │
  └──────────────────────────────────────────────────────────────────┘
       │
       │ embeds
       ▼
  ┌──────────────────────────────────────────────────────────────────┐
  │                         fol-editor                               │
  │                                                                  │
  │  LSP server: diagnostics, hover, go-to-definition, symbols       │
  │  tree-sitter syntax layer for editor highlighting                │
  │  runs the compiler pipeline up to typecheck for diagnostics,     │
  │  and through lowering and the prover for `fol/goals` and         │
  │  theorem hover                                                   │
  │                                                                  │
  │  deps: diagnostics, intrinsics, lexer, package, parser,          │
  │        resolver, stream, typecheck, lower, proof, types          │
  └──────────────────────────────────────────────────────────────────┘
```

## Data flow

How a FOL source file becomes a binary:

```
  *.fol source files                         build.fol
       │                                        │
       ▼                                        ▼
  ┌──────────┐                              ┌───────────┐
  │fol-stream│  read files into             │fol-package│  parse package
  │          │  character streams           │           │  metadata,
  └────┬─────┘                              │           │  dependencies,
       │                                    │           │  and identity
       ▼                                    └─────┬─────┘
  ┌──────────┐                                    │
  │fol-lexer │  chars --> tokens                  │
  │          │  (4-stage pipeline)                │
  └────┬─────┘                                    │
       │                                          │
       ▼                                          │
  ┌──────────┐                                    │
  │fol-parser│  tokens --> AST                    │
  │          │                                    │
  └────┬─────┘                                    │
       │                                          │
       ├── ordinary source ─┐                     │
       │                    │                     │
       └─── build.fol ─┐    │                     │
                       │    │                     │
                       ▼    ▼                     │
                    ┌──────────┐                  │
                    │fol-build │                  │
                    │          │ evaluate         │
                    │          │ build.fol into   │
                    │          │ metadata, deps,  │
                    │          │ and build graph: │
                    │          │  - artifacts     │
                    │          │  - steps         │
                    │          │  - options       │
                    │          │  - dependencies  │
                    │          │  - native decls  │
                    │          │  - codegen defs  │
                    └────┬─────┘                  │
                         │                        │
                         ▼                        ▼
                    ┌───────────────────────────────────┐
                    │         fol-resolver              │
                    │                                   │
                    │  AST + packages + build graph     │
                    │  --> resolved name graph          │
                    │                                   │
                    │  imports, scopes, visibility,     │
                    │  cross-package references         │
                    └──────────────┬────────────────────┘
                                   │
                                   ▼
                    ┌───────────────────────────────────┐
                    │         fol-typecheck             │
                    │                                   │
                    │  resolved workspace               │
                    │  --> typed workspace              │
                    │                                   │
                    │  inference, checking, coercions,  │
                    │  error type validation            │
                    └──────────────┬────────────────────┘
                                   │
                                   ▼
                    ┌───────────────────────────────────┐
                    │          fol-lower                │
                    │                                   │
                    │  typed workspace                  │
                    │  --> LoweredWorkspace             │
                    │                                   │
                    │  packages, routines, blocks,      │
                    │  instructions, terminators,       │
                    │  type declarations, source maps   │
                    └──────────────┬────────────────────┘
                                   │
                                   ▼
              ┌──────────────────────────────────────────────┐
              │              fol-backend                     │
              │                                              │
              │  lowered IR ──> machine code ──> object      │
              │  build graph ──> select artifact + target    │
              │                                              │
              │  embedded assembly --> libfol_runtime.a      │
              │  object + archive --> C driver --> binary    │
              └────────────────────┬─────────────────────────┘
                                   │
                                   ▼
                    ┌───────────────────────────────────┐
                    │       output binary               │
                    │                                   │
                    │  .fol/build/<profile>/bin/        │
                    │         <target>/<name>           │
                    │                                   │
                    │  links libfol_runtime.a statically│
                    └───────────────────────────────────┘
```

## Key relationships

### fol-build vs fol-package

`fol-build` owns all build system logic: the build graph IR, the
`build.fol` API surface (`graph.add_exe()`, `graph.add_run()`, etc.),
the executor that interprets `build.fol`, artifact definitions, step
ordering, option resolution, dependency surfaces, native artifact
declarations, codegen definitions, and capability enforcement.

`fol-package` depends on `fol-build` and re-exports everything from it
through thin shim modules (each `build_*.rs` file is a single
`pub use fol_build::*` line). On top of that, `fol-package` adds its
own package-level concerns: `PackageIdentity`, `PackageMetadata`
(from `build.fol`), git fetching, lockfile handling, package session
and root discovery, and build entry validation.

Downstream crates import through `fol-package` as a single entry point.

### fol-resolver reaches into build and package

`fol-resolver` depends on both `fol-build` and `fol-package` because
name resolution must understand:

- internal package identities (entry, local, bundled standard, fetched
  package), without exposing the internal standard identity as a public import
  source kind
- build-declared modules and their root paths
- inter-package dependency surfaces and export mounts
- how local imports and dependency-backed quoted `use ...: pkg = {"alias"}`
  imports map to real packages, including the explicit internal `standard`
  dependency

Without the build graph, the resolver cannot know which modules exist
or how packages expose their namespaces.

### fol-runtime is assembly embedded in folc

`lang/execution/fol-runtime/src/*.asm` is the runtime library: allocation,
strings, containers, reference counts, formatting, relations, faults and
unwinding, tasks, channels, mutexes, eventuals, and the hosted system hooks. It
is written once, in x86-64 assembly. `fol-backend` embeds the sources, so a
`folc` binary carries its own runtime and an installed toolchain has no
separate runtime files.

For x86_64 Linux the backend assembles these modules with `asma` as they are.
For aarch64 Linux it translates the same modules and adds two native files,
`src/aarch64/native.asm` and `src/aarch64/unwind.asm`. The result is
`libfol_runtime.a`, cached by content per target under `$FOL_CACHE_DIR/runtime`,
`$XDG_CACHE_HOME/fol/runtime`, or `~/.cache/fol/runtime`.

One library serves every capability tier. The tiers are enforced on FOL source,
before code generation:

- `core` source reaches no-heap scalar, array, shell, and intrinsic support
- `memo` source adds strings, dynamic containers, and alloc-like heap support
  without hosted APIs
- a `memo` artifact with bundled `std` adds hosted hooks plus V3 tasks,
  channels, selection, mutexes, and eventuals

Executable entry and recoverable process-outcome adaptation are entry code the
backend emits. They are not source-visible and do not widen source-language
capability.

Board images, the Cortex-M archive, and the browser module do not link this
library; the backend supplies the small amount of support code they need.
`boards/qemu_virt_rv64.asm` holds the RISC-V board's.

The public build modes remain only `core` and `memo`. An explicit bundled
internal `standard` dependency upgrades a `memo` artifact to the hosted API
tier; `std` is not a third `fol_model`.

These tiers constrain what FOL source may use. They do not claim that a hosted
`core` program is freestanding: its entry code and the C library it links still
use the operating system.

### fol-backend generates machine code

Building a FOL program needs no Rust toolchain. The build flow is:

1. check that every reachable routine can be compiled for the target; one that
   cannot is an error naming the routine and the reason
2. optimize the lowered IR: inlining, copy propagation, tail calls, and moving
   loop-invariant work out of loops
3. generate machine code and encode it with `asma` into a relocatable object
   with unwind tables
4. link the object with the runtime archive, or have the target's C compiler
   driver link both with the C providers of the program
5. place the resulting binary in the output directory

x86_64 and aarch64 Linux share one code generator: the backend emits x86-64
code and translates it for aarch64. Cortex-M, RISC-V, and wasm32 have their own
emitters.

`direct/hosted` links a program for the x86-64 glibc machine that builds it, if
all that it needs from outside is the C library. It reads the symbol versions of
that library, and writes a position-independent program that is bound when it
starts. Programs with C libraries or a sanitizer, shared libraries, and programs
for other Linux targets are linked with a C compiler driver:
`CC_<triple>` when set, `CC` or `cc` for the host, or a cross compiler such as
`aarch64-linux-gnu-gcc` found on `PATH`. The board images, the Cortex-M static
archive, and the browser module are written by the backend itself.

### fol-editor runs a partial pipeline

The LSP server in `fol-editor` runs the compiler pipeline up through
`fol-typecheck` to produce diagnostics, hover information, go-to-
definition, and document symbols, and runs lowering and `fol-proof` for
`fol/goals` and theorem hover. It does not invoke the backend.

That compiler reuse does not make every editor mirror automatic. Syntax and UX
changes still require an explicit audit of completion, semantic tokens,
navigation, formatting, Tree-sitter grammar/queries/corpus, and public
parse/highlight/symbol commands.

### fol-frontend orchestrates everything

`fol-frontend` is the only crate that depends on nearly every other crate. It
builds the `folc` engine binary (dispatched by the `fol` toolchain manager from
`fol-self`) and wires the full pipeline together across `work`, `pack`, `code`,
and `tool` commands (`abi`, `bind`, `proof`, `asm`, `lsp`, `format`, `tree`).

## Version milestones

- **V1** — the shipped core language: scalars, records, entries, routines,
  control flow, containers, recoverable errors, aliases, the current `dfr`
  form, runtime models, and the build surface.

- **V2** — the shipped narrow advanced-language subset: executable generic
  routines/types and protocol standards with direct procedural conformance.
  Blueprints and broader contract/metaprogramming work remain outside that
  landed subset.

- **V3** — the shipped systems-semantics release. Its memory pillar provides
  ownership, lexical borrowing, typed unique/shared pointers, and
  ownership-aware `dfr` / `edf`. Its processor pillar provides OS-thread task
  spawning, channels, `select`, `[mux]`, and internal eventuals through
  `| async` / `| await`.

- **V4** — the interop and backend-boundary release (`fol-abi` and
  `fol-interop`). What has landed: a canonical C ABI model with preserved layout
  facts, static and shared library exports with generated headers and ABI
  manifests, status/out-parameter wrappers with contained panics, bounded C
  header import through the pinned PARC/LINC/GERC pipeline, C structs and enums
  crossing inbound and as results, opaque handles as linear resources in both
  directions, callbacks invoked during the call or kept by a handle or a
  caller-owned record, tagged unions behind a pointer, aligned records, entries
  carrying stated ABI discriminants, pointer/length buffers pairing into one FOL
  value, ABI manifests with separate interface and build fingerprints, and
  release archives with checksums and provenance.

  Still outside it: Rust interop, general foreign declaration syntax, adopting
  a provider's allocation rather than copying it, and importing a C struct with
  anonymous members. The exclusions are enumerated in the
  [Interop chapter](book/src/950_interop/_index.md).

- **V5** — logicals and proofs: stratified Datalog relations (`fol-logic`) and
  formal verification over the zero-dependency trusted kernel (`fol-kernel` and
  `fol-proof`).

- **V6** — inline and standalone multi-architecture assembly (`asm` routines,
  `.asm` modules, and `fol tool asm`) via `follang-asma`.

### V3 completeness boundary

A V3 change is complete only when the same contract is represented across:

- parser/resolver/typecheck and ownership-aware lowering
- runtime/backend transfer, cleanup, and execution behavior
- evaluated frontend artifact capabilities and routed command legality
- structured diagnostics, code explanations, and LSP diagnostic adaptation
- formatter/source scanning and public tooling commands
- LSP completion, hover, navigation, symbols, semantic tokens, and positions
- Tree-sitter grammar, highlight/locals/symbol queries, and executable corpus
- canonical positive/failure examples, tests, docs, plans, and book chapters

These layers may reuse compiler truth, but none may silently preserve a dead V3
form or infer a wider runtime tier than the selected artifact.
