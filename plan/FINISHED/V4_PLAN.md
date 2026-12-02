# V4 C ABI and Toolchain Boundary Plan

> **Status: M0–M9 shipped, with the exceptions `plan/FINISHED/V4_CLOSE.md` records.**
> The continuation milestones M10–M16 are in `plan/FINISHED/V4_CONTINUE.md`, and the
> real-header gap scan is in `plan/FINISHED/V4_GAPS.md`. V4 is complete under §23 only
> when `plan/FINISHED/V4_CLOSE.md`'s definition of done holds. A checked box in this
> file means a verified shipped result, not parser acceptance or an
> implementation sketch; `[~]` means shipped with a recorded limit.
>
> Exceptions, as of the close-out (2026-11-26):
> - relocatable object output and linking system libraries by name are §22
>   non-goals (`V4_CLOSE.md` CL-D1, CL-D3);
> - link-plan diagnostics carry one code per error but no source sites,
>   because the build executor records no operation origins;
> - generated Rust is not sanitizer-instrumented, because the pinned stable
>   rustc refuses `-Zsanitizer`; the C side is, and every heap operation goes
>   through ASan's allocator.
>
> Every other `V4_CLOSE.md` C3 row closed with a test in `make verify`; §7 of
> that file is the record.

V4 is the release in which FOL becomes an intentional participant in C
toolchains. It is not "put `extern \"C\"` around the Rust backend." It is the
combination of:

- a stable, target-specific C ABI projection
- C import and export, including a bounded header-import path
- real executable, static-library, shared-library, object, header, and manifest
  outputs
- target-aware native dependency and linker planning
- the narrow raw-pointer, ownership, cleanup, and conversion rules needed at
  those boundaries
- compiler, frontend, diagnostics, formatter, tools, LSP, tree-sitter,
  examples, CI, docs, and book synchronization in every shipped slice

V4 is the last currently named milestone, but it is **not** shorthand for
"every unfinished language idea." Broader V2 expressiveness, generators and
`yield`, direct Rust interop, a C++ ABI, unrestricted unsafe code, arbitrary
Cargo ingestion, other language bridges, and the other items explicitly
excluded below remain separate work.

This file is the sole implementation authority for V4 staging. The former
`plan/C-ABI-CONSIDERATION.md` was intentionally retired rather than retained as
a competing plan. The book remains the user-facing language contract. Each
milestone updates the book from "planned" to "shipped" only after that
milestone's real consumer tests pass.

The technical ownership rules, exit criteria, and evidence requirements in
`../HARDENING.md` win over older technical assumptions here. Its top
"proposed/blocked" banner predates execution and is superseded for status only
by the completed exit checklist, the committed FOL hardening-completion record,
and the status above; it must not re-block M0 by stale wording. In particular,
FOL does not own sibling contract copies, sibling-to-sibling adapters, the
native evidence model, the shared native target vocabulary, or a second raw
Rust FFI emitter. Initial certification is only
`x86_64-unknown-linux-gnu`; Apple, Windows, musl, and other architectures remain
promotion candidates until the sibling pipeline has native evidence for them.

## Scope decision: one public interop boundary

V4 is **strictly C ABI interop**. In this plan, "foreign," "native," and
"interop" mean the versioned C ABI unless a sentence explicitly describes a
private compiler implementation detail. There are exactly two public
directions:

`V4` is a roadmap milestone name, not a Cargo package-version instruction. The
root `fol` package remains at `0.2.0`, and existing workspace-member versions
remain unchanged; V4 does not bump versions, tags, or release metadata unless
the user separately and explicitly requests it. Implementation may make scoped
non-version workspace-membership and dependency wiring changes in Cargo
manifests/lock data when a planned crate requires them.

```text
C header + C provider -> checked C interface -> ordinary FOL namespace
FOL ABI export list   -> checked C interface -> .h + .a/.so + manifest
```

The selected sibling pipeline remains general-purpose and independently
usable from Rust:

- PARC turns explicit-target C source into a checked source package.
- LINC proves native provider, layout, symbol, target, and ordered-link facts.
- GERC turns the accepted C surface into deterministic raw Rust FFI and typed
  link arguments.

PARC, LINC, and GERC do **not** become FOL-specific crates and do not emit FOL
source. Their public APIs and data models remain useful to any Rust program
that needs the same C-intake stages. FOL-specific ownership, capability,
namespace, annotation, diagnostics, and artifact policy live downstream in
`fol-abi` and `fol-interop`. In particular, `fol-abi` is the dependency-light
canonical FOL ABI model and never depends on the siblings; `fol-interop` is the
adapter that consumes all four models and orchestrates the pipeline.

The compiler may continue to generate Rust internally and invoke `rustc` to
build FOL artifacts. GERC may continue to generate a private raw Rust import
module because that is how the Rust-based backend reaches a C provider. Those
facts are implementation plumbing, not a public Rust interop feature. V4 does
not accept user Rust source or Cargo packages as FOL interop inputs, emit a
public Cargo crate or safe Rust facade, accept `.rlib`/Rust `dylib` artifacts,
scaffold Rust providers, or promise any Rust ABI. A Rust application may
independently consume FOL's ordinary C header and C library just as any C-ABI
consumer can, but FOL ships no Rust-specific projection or tooling in V4.

Direct Rust source interop remains a possible later project. It must have its
own plan, syntax, trust model, compatibility contract, and consumer matrix. It
may reuse the C ABI and manifest as a conservative bridge, but it cannot add a
parallel production build truth, make the generic siblings FOL-specific, or
weaken or delay any C gate in this plan.

## Current hardening anchor: what H7 proves

The completed H7 prerequisite is intentionally narrow. Its certified fixture
has exactly one `build.fol` executable, one explicit C header, one exact C
object provider, and one no-argument function returning a 32-bit integer on
`x86_64-unknown-linux-gnu` with an explicit GCC identity. The pipeline parses
that header with PARC, validates the exact object/symbol/link evidence with
LINC, generates the private raw Rust call layer and typed link arguments with
GERC, compiles the FOL executable, links it to that object, runs it, and checks
the provider's per-run value.

What H7 gained is a real locked, typed, fail-closed crossing between the four
repositories: exact revision/schema/feature checks, one shared target
fingerprint, source/provider/generation evidence, private generated-source
materialization, typed linker argv, early rejection, and Make/CI-owned
link-and-run proof. It removed the need to speculate about whether the sibling
stack can reach the current Rust backend at all.

H7 is **not** the general C feature. It does not prove general import syntax,
synthetic FOL namespaces, ownership or error annotations, arbitrary function
signatures, archives/shared providers, C export, headers/manifests generated
from FOL, `.a`/`.so` production, ABI compatibility, or installed consumers. It
completes none of M0-M9; those are the work below.


# 1. Definition of Done

The repository may say **"V4 is fully implemented"** only when all required
milestones M0 through M9 are complete and all of these statements are true:

1. A `build.fol` artifact's kind, model, target, optimization, sources,
   generated inputs, ABI exports, native inputs, link order, outputs, and
   install roles survive build evaluation through package preparation,
   frontend routing, backend compilation, reporting, and installation without
   being reconstructed from defaults.
2. Unknown or unsupported explicit targets fail before `rustc`, a C compiler,
   or a linker is launched. They can never silently produce a host artifact
   under a foreign target directory.
3. Executables, test executables, static libraries, and shared libraries
   produce honest target-specific outputs, and the object form is refused by
   name (a §22 non-goal per `plan/FINISHED/V4_CLOSE.md` CL-D1). Library-only workspaces
   never require or synthesize `main`.
4. Native link plans are typed, ordered, target-checked, provenance-carrying,
   and operational. Local, dependency-provided, exact-file, system-library,
   framework, and import-library inputs either really reach the linker or are
   rejected before it.
5. ABI-relevant integer width and sign, float width, character representation,
   record field order, and entry tag order survive parser -> typecheck -> lower.
6. One compiler-owned foreign surface is the only source for C ABI wrappers,
   C headers, manifests, symbol allowlists, import namespaces, and ABI
   diagnostics. The backend never infers public ABI from ordinary internal
   Rust types or from GERC's raw generated syntax.
7. A real C program consumes a FOL static library and a FOL shared library; a
   real FOL program calls a C library; both directions exercise values, errors,
   and ownership rather than only compiling empty stubs.
8. A generated C import becomes an ordinary typed FOL namespace without
   handwritten `extern` declarations, while GERC's raw module remains private
   and is regenerated from the same checked C evidence.
9. Every promised ABI type has normative layout, validity, ownership,
   nullability, cleanup, and error rules plus target-specific layout tests.
10. No panic or foreign unwind crosses the C boundary. All boundary inputs are
    validated before they become Rust references, slices, booleans, characters,
    enums, or owned values.
11. Public symbols are explicit and stable. They never contain lowered IDs,
    source traversal order, file order, internal Rust module names, or compiler
    implementation details. The actual exported-symbol set exactly matches the
    manifest allowlist.
12. ABI snapshots distinguish compatible additions from breaking changes, and
    an ABI-breaking change cannot pass without an intentional ABI-major bump.
13. The shipped host/platform matrix passes real compile, link, inspect, and
    run tests as specified in Section 16. Optional lanes cannot make a required
    lane pass vacuously.
14. V4 behavior is mirrored through structured diagnostics and explanations,
    frontend artifact summaries, formatter/tool commands, LSP, tree-sitter,
    positive and failure inventories, docs, examples, and the book in the same
    milestone that exposes it.
15. The final non-mutating `make verify` aggregate defined in Section 16.2 is
    green from a clean checkout, exercises every required slice gate, and
    leaves no generated or source diff. Each milestone's narrower direct Make
    targets are also green when run independently.
16. C header intake, native evidence, and C-to-Rust projection demonstrably
    pass through the locked sibling `../parc`, `../linc`, and `../gerc`
    pipeline. FOL contains no copied or parallel C parser, binary inspector,
    ABI probe engine, provider matcher, or C-to-Rust binding generator.

Anything less is a partial milestone and must be described as such.


# 2. Permanent Guardrails

Keep these rules for all V4 work:

- **C is the durable binary boundary.** It is target-specific, versioned, and
  described by a manifest. Default Rust layout and the Rust ABI are never
  public contracts.
- **Rust is an internal backend choice, not a V4 interop surface.** Generated
  Rust, GERC raw modules, `rustc`, and Rust runtime code stay private. Their
  presence does not create Rust import syntax, a generated Cargo crate, a Rust
  provider path, or a Rust compatibility promise.
- **V4 is not a new `fol_model`.** `core`, `memo`, and the explicit bundled
  `std` dependency remain the capability model. Foreign effects are checked
  against that model; linking a native library never upgrades it.
- **One semantic model, many C-boundary projections.** Typecheck/lowering own
  legality and canonical ABI shapes. C headers, C ABI wrappers, manifests,
  import namespaces, docs, and editor information all consume that truth.
- **Reuse the sibling interop stack.** `../parc` owns C preprocessing, parsing,
  and source extraction; `../linc` owns native/binary/link/ABI evidence;
  `../gerc` owns C-to-Rust projection and emission. FOL owns orchestration,
  FOL-specific policy, annotations, semantic adaptation, and final artifact
  materialization. Missing facts are fixed in the owning sibling repository,
  never reimplemented locally as a workaround.
- **Keep the sibling crates generic.** PARC, LINC, and GERC remain public,
  independently usable Rust libraries. Their contracts contain no FOL syntax,
  compiler IDs, capability rules, ownership policy, or FOL-only output mode.
  All FOL adaptation remains downstream in `fol-interop`.
- **Internal and public layouts remain separate.** Ordinary FOL records,
  entries, strings, containers, optionals, recoverables, pointers, and runtime
  helpers may keep evolving. Boundary wrappers project them into explicit ABI
  shapes.
- **No stringly linker DSL.** Build records use typed library, framework,
  object, search-path, target, and mode fields. Initial V4 exposes no arbitrary
  linker fragments, linker scripts, or unvalidated response files.
- **No implicit exports.** `[exp]` means FOL package visibility only. An
  artifact owns an explicit ABI export allowlist and exact external names.
- **No implicit ownership.** Every borrowed view, transferred value, owned
  buffer, opaque handle, callback context, and destructor pair says who owns it
  before, during, and after a call.
- **No universal free.** Allocator and destructor provenance are inseparable.
  An arbitrary raw address can never be passed to a generic deallocator.
- **No foreign unwind.** Rust panic, FOL panic, C++ exception, `longjmp`, and
  foreign unwind behavior do not cross a plain C ABI boundary.
- **No accidental host fallback.** Target mismatch is a compiler/build error,
  not a late linker surprise and never a host build with a foreign label.
- **No partial editor story.** Syntax, declarations, names, scopes, intrinsics,
  build fields, model availability, or diagnostics that change in a milestone
  are audited in `fol-editor` and tree-sitter in that same milestone.
- **No compatibility layer.** When V4 chooses a spelling or build API, delete
  the superseded placeholder/parallel route. Do not keep aliases, fallback
  parsing, old projections, or dual production build drivers.
- **No documentation by aspiration.** User docs say a capability ships only
  after a real external consumer proves it.

If a milestone violates one of these rules, stop rather than patch around it.


# 3. Verified Pre-Implementation Truth Snapshot

This section records why the order in this plan is non-negotiable. It describes
the repository as measured, not the desired V4 result.

> **Re-run 2026-08-23** against the tree at that date. Every claim below was
> checked rather than carried forward. Bullets marked **Resolved** were true at
> the planning anchor and are no longer true; they are kept rather than deleted
> so the plan reads as a record of what moved. Facts added by the re-run are
> the library-only routing gap, profile-blind workspace identity, dropped
> generated inputs, unpopulatable include paths, the absent install field, and
> unvalidated duplicate artifact names.

## 3.1 Parser, typecheck, and lowering

- `lang/compiler/fol-parser/src/ast/types.rs` preserves integer size/sign,
  float size, character encoding, and `PointerQualifier::Raw`.
- **Resolved 2026-08-22.** Typecheck once collapsed every scalar into an
  unsized `BuiltinType::{Int, Float, Char}`, so `var x: u8 = 999` was accepted
  and stored 999. `BuiltinType` now carries `Int(IntWidth)` and
  `Float(FloatWidth)`, width and sign survive to codegen, a literal adopts its
  target and is range-checked, and mixed widths are rejected. `Char` is still
  unsized, which is the one part of this bullet that remains open. See
  `plan/FINISHED/V4_SCALAR_WIDTHS.md`.
- `lang/compiler/fol-typecheck/src/types.rs::CheckedType::Pointer` carries
  `target`, `shared`, `weak`, and `sync`. Those describe FOL-side sharing, not
  the C boundary: it still cannot represent raw-pointer constness, nullability,
  ownership, escape, or destructor provenance.
- Record declaration order exists in `fol_typecheck::RecordFieldLayout` and is
  used by record literals, but `CheckedType::Record` and `LoweredType::Record`
  both store a `BTreeMap` and
  `lang/compiler/fol-lower/src/decls/type_decls.rs` iterates it, so a record
  declared `{zulu, alpha, mike}` lowers as `{alpha, mike, zulu}`. Entry
  variants have no equivalent source-order table. Pinned by
  `lowered_record_field_order_is_alphabetical_not_declaration_order`.
- `lang/compiler/fol-parser/src/ast/node.rs`,
  `lang/compiler/fol-typecheck/src/types.rs`, and
  `lang/compiler/fol-lower/src/model.rs` have no foreign declaration, calling
  convention, external name, ownership/effect, ABI import/export, or canonical
  ABI type model.
- **Resolved 2026-08-22.** `cast` is deleted from the lexer, parser, grammar,
  and docs; source `as` is still rejected, but now points at the conversion
  intrinsics rather than at nothing. `.widen` and `.narrow` form the end-to-end
  contract this bullet said was missing: widening is infallible, narrowing
  returns `/ E`. `LoweredInstrKind::Cast` survives as an IR variant.
- `ptr[raw, T]` parses and is highlighted, but typecheck correctly rejects it as
  a V4 boundary.
- **Resolved 2026-08-22.** `.de_alloc(...)` is deleted rather than reserved;
  `fol-intrinsics` now carries guard tests asserting the name resolves to
  nothing. An allocator and destructor-provenance model is still owed, and is
  specified by `plan/FINISHED/V4_LINEAR_RESOURCES.md`.

Scalar preservation is done; a canonical foreign model and declaration-order
record layout are still blockers. Generating wrappers from today's
`LoweredType` would still invent an ABI, now by reordering fields rather than
by guessing widths.

## 3.2 Build graph and package flow

- `lang/execution/fol-build/src/graph.rs` can record executable, static,
  shared, object, library-path, system-library, and link metadata.
- Hardening improved
  `lang/execution/fol-build/src/artifact.rs::project_graph_artifacts`: it now
  preserves object kind/linkage, `fol_model`, `ResolvedTarget`, optimization,
  library paths, and link inputs, each now locked by value rather than by
  count. Three losses remain and are pinned by characterization tests: it
  matches `BuildArtifactInput::GeneratedFile(_) => None`, dropping generated
  inputs outright; it hardcodes `include_paths: Vec::new()`, and nothing
  anywhere can populate that field, because the graph has no include storage
  and no `build.fol` method adds one; and `BuildArtifactDefinition` has no
  install field at all, so a destination never travels with its artifact.
- `ExecArtifact`, graph artifacts, projected artifact definitions, package
  native surfaces, frontend selections, and backend config are separate partial
  representations. No single resolved artifact plan survives end to end.
- Dependency artifact handles do not carry an exact output path, resolved
  target, content identity, provenance, or transitive link interface.
- `BuildGraphValidationErrorKind` carries only `StepDependencyCycle`,
  `MissingArtifactInput`, and `InvalidInstallTarget`. Link cycles, self-links,
  kind mismatches, target/object-format mismatches, duplicate outputs, and
  static link ordering are not validated. Duplicate *names* are not validated
  either: two artifacts may share one public name through to a successful
  `run`, and the evaluator resolves the name to whichever was declared last.
- Generated-file/tool/install declarations are mostly graph/report metadata;
  there is no general action materializer that owns declared inputs/outputs,
  atomic publication, and actual installation.
- **Fixed 2026-08-23.** A `build.fol` config record silently accepted any
  field: `this_field_is_nonsense = "xyzzy"` checked clean, and so did a typo
  like `optimze`, which then took the default. The canonical
  `BuildSemanticRecordShape` set existed and was tested but was never consulted
  by the evaluator. `add_exe`, `add_static_lib`, `add_shared_lib`, `add_test`,
  and `add_c_import` now reject undeclared fields; the sweep over all 291
  checked-in packages found no legitimate use of one.
- `PreparedPackage::native_surfaces` can retain a manually supplied set, but
  the normal route does not populate an operational native plan.
- `BuildArtifactNativeAttachmentSet` is written by the projection and read by
  nobody: outside `fol-build/src/artifact.rs` and its tests, no crate mentions
  `native_attachments`. The frontend and backend never see it, so a
  `graph.add_system_lib(...)` plus `app.link(ssl)` produces no `-l` flag. The
  whole native-link surface is declarative today.
- No library artifact is produced at all. A package declaring a static library,
  linking it into an executable, and building succeeds and writes only the
  executable; there is no `.a` or `.so` anywhere in the output tree.

V4 must fix this foundation rather than attach headers and libraries through a
second backend-only side path.

## 3.3 Backend and frontend

- `lang/execution/fol-backend/src/model.rs::BackendArtifact` has only
  `RustSourceCrate` and `CompiledBinary`.
- `lang/execution/fol-backend/src/emit/skeleton.rs` always generates
  `src/main.rs` and selects an entry routine.
- The ordinary production route in
  `lang/execution/fol-backend/src/emit/build.rs` still drives `rustc` for a
  binary and lacks a general typed object/library/framework/import-library/
  rpath/sysroot plan. H7 added a narrow `BackendAuxiliaryRustPlan` and
  structured `additional_rustc_args` route for private GERC materialization;
  that anchor is not the general native plan.
- Hardening added the fallible `fol_types::ResolvedTarget`, routed it through
  build/frontend/backend, and made backend invocations pass explicit
  `--target`. Unknown target fallback is now a locked positive regression, not
  an open M1 bug. The type still stores primarily the canonical Rust triple and
  lacks the richer object-format/data-layout/support-tier facts needed below.
- Internal backend mangling in `lang/execution/fol-backend/src/mangle.rs`
  includes lowered numeric IDs. It is useful internally and categorically
  unsuitable for public ABI symbols.
- `lang/tooling/fol-frontend/src/result.rs::FrontendArtifactKind` cannot report
  static/shared/object/header/import-library/ABI-manifest outputs. The existing
  backend Rust-source form is internal materialization, not a V4 public output;
  H7 added `InteropEvidence`, while general compile routing still expects a
  binary.
- `synthesized_default_steps` in
  `lang/tooling/fol-frontend/src/build_route/mod.rs` emits steps only for
  `Executable` and `Test`, so a library-only graph gets no runnable route. It
  typechecks clean, then `fol code build` reports that `build` is not a defined
  step and lists `install` among the ones that are -- and `fol code` has no
  `install` subcommand, so the one route offered cannot be taken.
- `BackendWorkspaceIdentity::for_workspace` hashes only
  `render_lowered_workspace(...)`. Debug and release builds of one package
  produce the same crate directory name; profile and target survive as output
  path segments, not as identity.

## 3.4 Runtime and ABI safety

- `fol_runtime::value::FolInt` is `i64`, which is now correct rather than
  lossy: `int` is an alias for `i64`, and every other width emits its own Rust
  primitive.
- Runtime `bool`, `char`, `String`, `Vec`, `Option`, `FolRecover`, `Rc`, channel,
  mutex, and eventual representations are implementation types, not public C
  layouts.
- The current recoverable ABI is an internal Rust tagged result object. It is
  not the C status/out contract specified below.
- No wrapper currently validates C-originating boolean, Unicode, enum tag,
  pointer, alignment, length, capacity, UTF-8, or output-pointer values.
- No boundary-wide panic containment rule exists.

## 3.5 Tooling, CI, and documentation

- Tree-sitter already recognizes `as`, `cast`, and raw pointer syntax, but
  there is no shipped V4 semantic surface, corpus inventory, or foreign-symbol
  query contract.
- The LSP reuses compiler analysis, but foreign hover/navigation, external-name
  rename restrictions, ABI diagnostics, manifest navigation, and complete V4
  build-record completion do not exist.
- `.github/workflows/tests.yml` is Ubuntu-only and does not establish a
  multi-platform C ABI consumer matrix. Release output covers only
  `x86_64-linux` and `aarch64-linux`, both built through the flake against musl,
  while the certified interop lane is `x86_64-unknown-linux-gnu` — so no
  released toolchain is built on the one target whose C interop is certified.
- `flake.nix` is now the whole toolchain: it pins Rust, the tree-sitter CLI by
  content hash, and a gcc it exports as `FOL_H7_GCC` for the interop smoke. It
  does not pin a preprocessor separately, and the sibling interop revisions live
  in `fol-interop/Cargo.toml` rather than in the flake.
- `book/src/055_build/600_artifacts.md` and related build chapters describe
  static/shared output and transitive linking more strongly than the current
  executable pipeline implements; `book/src/055_build/900_direction.md` still
  describes missing native-link work.
- The retired C-ABI consideration document contained stale and overbroad
  assumptions; this plan is the only current V4 authority.

## 3.6 Required sibling interop stack

These are git dependencies pinned by revision, not sibling checkouts: a fresh
clone builds and tests without any of them on disk. `../parc`, `../linc`, and
`../gerc` are where the work happens, not where the build reads from.

The project owner has selected the sibling stack below. These are
required architecture, not optional inspiration:

| stage | source | revision authority | current crate/schema | owned responsibility |
|---|---|---|---|---|
| PARC | git dependency | `fol-interop/Cargo.toml` rev pin | `follang-parc 0.16.0`, source schema 2 | explicit-target C preprocessing, parsing, recovery, source extraction, provenance |
| LINC | git dependency | `fol-interop/Cargo.toml` rev pin | `follang-linc 0.1.0`, link-analysis schema 2 | object/archive/shared-library inspection, ABI probes, strict symbol/provider validation, ordered resolved-link evidence |
| GERC | git dependency | `fol-interop/Cargo.toml` rev pin | `follang-gerc 0.1.0`, typed generation domain 1 | closed-world gating, C-to-Rust projection, deterministic raw Rust files and typed link arguments |

The `rev` pins in `fol-interop/Cargo.toml` are the machine authority for exact
accepted commits, and `Cargo.lock` records what cargo resolved from them. H7
mirrors that snapshot in CI and the interop book page, and `make interop-check`
rejects a pin loosened to a branch or a path, a `[patch]` substitution, or a
book that has stopped quoting the revisions in force. Every intentional sibling
update changes the pins and their compatibility evidence together.

"Required by FOL" does not mean "owned by FOL." Each sibling keeps a public,
general Rust API that can be used without the FOL compiler: PARC for C source
analysis, LINC for native evidence and link planning, and GERC for raw Rust FFI
generation. Their source releases, crate publication policy, and compatibility
versions remain decisions in their own repositories. FOL pins known-good
revisions but must not add FOL types, FOL syntax, FOL compiler IDs, or FOL-only
features to make its integration easier.

The hardening prerequisite freezes these rules for V4:

- PARC supplies an explicit-target, fingerprinted `CompleteSourcePackage`;
  partial or rejected scans cannot enter strict integration
- LINC consumes that typed PARC package directly and supplies actual provider,
  layout, symbol, probe, and ordered link evidence through
  `ValidatedLinkAnalysis`
- GERC consumes the typed PARC and LINC checked states directly through
  `GenerationRequest` and returns deterministic raw files plus lossless typed
  link arguments
- no JSON structural adapter, copied domain model, filename-only resolver,
  string link-argument parser, or ambient host fallback is allowed
- only the certified Linux/GNU/ELF lane may be advertised; every other target
  stays rejected or experimental until separately promoted

Therefore V4 must integrate these crates honestly, strengthen upstream
contracts where necessary, and preserve their conservative-rejection model.
It must not paste their code into FOL, hide their diagnostics, infer missing
target facts, or claim broader platform coverage than the locked revisions and
real corpus tests prove.


# 4. Frozen V4 Architecture

These are the chosen defaults. M0 turns them into normative fixtures and docs;
it is not a license to reopen all of them during implementation. A materially
different decision requires an explicit edit to this plan before code lands.

## 4.1 Canonical data flow

There are two directions, but only one canonical FOL ABI model and one selected
C-intake pipeline.

FOL export flow:

```text
FOL source
    -> resolver/typecheck foreign metadata and capability checks
    -> fol-lower constructs fol-abi ForeignInterface + AbiTypeTable
    -> target resolution and ABI verification
    -> one ResolvedAbiSurface
         -> private backend Rust implementing the C ABI wrappers
         -> C header emission
         -> ABI manifest, symbol allowlist, and native link interface
         -> frontend/editor descriptions
    -> rustc/linker build target-specific .a and .so artifacts
    -> install .h + .a/.so + .folabi.json + link metadata
    -> PARC re-reads the installed C header
    -> LINC measures layout and inspects/validates each built native artifact
    -> GERC projects the verified C surface as private round-trip evidence
    -> compare the normalized verified surface with the original fol-abi model
    -> compile/link/run clean C consumers from the installed prefix
```

C provider import flow:

```text
ResolvedTarget + explicit headers/provider/defines/sysroot
    -> PARC CompleteSourcePackage
    -> LINC AnalysisRequest over that exact typed package
    -> LINC ValidatedLinkAnalysis + probes + inventories + resolved plan
    -> FOL ownership/effect/selection annotation overlay
    -> fol-abi ImportedForeignInterface
    -> GERC GenerationRequest borrowing the same PARC/LINC checked states
    -> GERC GenerationBundle with deterministic private Rust files and typed argv
    -> package/resolver/typecheck safe foreign namespace
    -> fol-lower import operations
    -> typed fol-build link plan + fol-backend generated-source integration
```

Implementation and repository ownership:

- `fol-types` owns FOL's user-facing target selection and artifact routing. The
  native interop truth is PARC's checked `TargetSpec` and target fingerprint;
  FOL projects into it once and verifies equality at every sibling boundary
  rather than redefining a shared sibling vocabulary.
- Add `lang/compiler/fol-abi` as a dependency-foundation crate. It owns the
  serializable `ForeignInterface`, `AbiTypeTable`, manifests, schema checks,
  canonical encoding, fingerprints, and compatibility comparison. It may
  depend on `fol-types`, but not parser, package, resolver, typecheck, lower,
  backend, build, frontend, editor, PARC, LINC, or GERC. This foundation is
  necessary because package/resolver import happens before typecheck/lowering,
  while both import tooling and the backend must consume the same schema.
- Expand/refactor the existing `lang/tooling/fol-interop` into the only
  cross-repository integration layer. It depends on `fol-abi`, `fol-types`,
  `fol-diagnostics`, `fol-build`, `parc`, `linc`, and `gerc`; owns orchestration,
  target-consistency checks, the annotation overlay, the pipeline report, and
  handoff into the FOL action graph. It contains no sibling-to-sibling
  structural adapter and no FOL parser/typechecker/backend rules.
- `../parc` remains the only C preprocessing/parser/source-extraction engine.
- `../linc` remains the only direct native inspection, ABI-probe,
  declaration/provider-validation, and provider-evidence engine.
- `../gerc` remains the only general C-to-Rust FFI projection/emission engine.
  FOL may add safe FOL-specific wrappers around its output but must not emit a
  second raw `extern "C"` import module.
- PARC, LINC, and GERC remain independently usable, FOL-agnostic Rust crates.
  No FOL AST node, compiler ID, namespace rule, capability tier, ownership
  policy, or FOL-specific generation mode is added to their public contracts.
- `fol-package` and `fol-resolver` load a checked `fol-abi` import interface
  and synthesize the ordinary foreign namespace; they never parse headers.
- `fol-typecheck` owns source legality, foreign effects, raw-address token
  legality, imported-call eligibility, and the FOL-type-to-ABI decision.
- `fol-lower` constructs or consumes `fol-abi` interfaces, owns source maps and
  boundary operations, and verifies that lowered ABI use matches the checked
  interface.
- `fol-backend` owns FOL export wrappers, C header rendering, export controls,
  FOL-facing safe import adapters around GERC-generated private modules, and
  compiler invocation from the already verified surface.
- `fol-build` owns resolved artifact/action/link/install plans, not language
  type meaning. LINC link evidence is an input to—not a substitute for—the
  final typed FOL link plan.
- `fol-frontend` routes and reports all produced roles without reinterpreting
  them.
- `fol-editor` consumes compiler/build truth; it does not invent a second ABI
  classifier.

Every declaration receives a stable source identity based on canonical source
origin, range, declaration kind, and C spelling, not vector position. A single
`InteropPipelineReport` records its PARC status, LINC evidence/validation,
annotation decision, FOL ABI identity, and GERC disposition. Any declaration
that is partial, unsupported, ambiguous, unmeasured where measurement is
required, rejected by GERC, or missing from the provider is uncallable. No
stage may silently drop it and still report a fully accepted interface.

Headers, C ABI wrappers, manifests, GERC projection, and FOL-facing import
adapters generated from separate or uncorrelated models are a release blocker.
Export verification must round-trip the installed header and built library
through PARC -> LINC -> GERC and compare the normalized public surface back to
the original `fol-abi` interface. GERC output from that check is private test
evidence; it is never installed as a Rust facade.

Lowering is target-independent. A `LoweredWorkspace` carries a
`ForeignInterfaceTemplate` containing source widths/encodings, declaration
order, semantic types, boundary operations, and source maps, but no host-sized
offsets, C data-model guesses, output names, or selected artifact exports. For
each `ResolvedArtifactPlan`, `fol-abi` resolves a separate
`ResolvedAbiSurface` from that template plus the plan's exact target, artifact
export/import allowlists, ABI version, and panic policy. A mixed-target or
mixed-profile build therefore produces distinct surfaces/manifests and never
caches one host-resolved layout on the workspace. Imported interfaces are
target-stamped and cannot be reused by a different artifact target.

## 4.2 Capability model and foreign effects

There remains no `fol_model = "std"` and no `fol_model = "ffi"`.

Every imported foreign routine carries a checked effect summary:

- `core`: no allocation, no retained pointers, and no hosted service
- `memo`: may allocate or return/consume owned heap-backed resources
- `std`: hosted IO, filesystem, network, process, thread, blocking, or callback
  behavior; requires the explicit bundled `standard` dependency

Additional orthogonal flags record `may_block`, `may_reenter`,
`may_retain_pointer`, and callback behavior. Unknown header-import behavior is
conservative and is not callable from safe ordinary FOL until an explicit
adapter annotation supplies a supported contract. A native link never widens
the artifact's capability tier.

This preserves the existing honesty boundary: `core` is a FOL source/API
capability contract, not yet a promise that the Rust-produced library is a
freestanding, libc-free, or Rust-`no_std` binary. V4 must not use C linkage to
silently strengthen that claim.

## 4.3 Artifact and output model

One `ResolvedArtifactPlan` is produced once after build evaluation. It carries:

- stable artifact/package identity
- exact artifact kind: executable, test executable, static library, shared
  library, or object
- root sources/modules and generated inputs
- public `fol_model` plus effective runtime tier
- validated target and optimization/profile
- explicit ABI exports and imports
- typed ordered link plan and link-interface propagation
- role-tagged output plan
- install plan
- provenance and cache/build fingerprints

A produced artifact is a set of role-tagged outputs, not one path. Roles cover:

- executable or test executable
- static archive
- shared runtime library
- import library only after a Windows sibling lane is promoted
- relocatable object plus required link-interface sidecar
- C header
- ABI manifest
- native link-interface manifest
- debug symbols where the target produces them

Backend-generated Rust source and GERC raw bindings may exist inside a
per-plan temporary materialization directory. They are declared private build
inputs, not produced/installable artifact roles, and must not appear in an
installed prefix or release archive.

`Object` remains in V4 because the version direction names native objects, but
it may ship only with a sidecar that enumerates every runtime/native requirement
the final link still needs. It must never map to a test bundle. If that contract
cannot be implemented, the object constructor is removed rather than faked.

## 4.4 Target authority

Extend the one fallible FOL routing `ResolvedTarget` established by hardening in
`fol-types`. Preserve its unknown-target rejection and explicit backend
`--target` behavior while adding:

- canonical target triple
- architecture, vendor, OS, and environment/ABI
- object format
- pointer width and endianness
- FOL executable/archive/shared naming rules for certified targets
- target support tier

It is not the sibling-native target vocabulary. Interop requires an explicit
PARC `TargetSpec` containing compiler, C data-model, sysroot, dialect, and ABI
facts. `fol-interop` checks that its triple/architecture/OS/width/endianness
agree with the selected FOL artifact and then preserves the PARC target
fingerprint unchanged through LINC and GERC. FOL never fills missing native
facts from its own defaults.

`Host` is explicit and resolved once. An unrecognized explicit target is an
error, never `Host`. Build options, frontend CLI overrides, backend rustc
arguments, header import, output naming, manifests, and editor completion all
consume this type. Consolidate/delete any remaining independent target alias or
normalization tables instead of adding another target model.

Target precedence is fixed:

1. explicit CLI target override, when the command supports one
2. artifact target from evaluated `build.fol`
3. resolved host target

The selected target controls both FOL runtime compilation and every native
input. Run/test still requires a compatible host or explicit runner; bundled
`std` never grants execution permission.

## 4.5 Native link semantics

`artifact.link(...)` means a binary link dependency, never source reuse. Source
reuse remains `artifact.import(module)`/ordinary package import.

The resolved link plan supports only typed references:

- local produced artifact
- dependency-produced artifact
- exact object/static/shared file (and import libraries only on a promoted lane)
- system library with static/dynamic mode
- framework only on a promoted Apple lane

Rules:

- all native/system requirements currently propagate transitively, matching the
  existing book promise; a later public/private/interface feature is separate
- dependents precede static providers; explicitly declared siblings retain
  declaration order
- ordered inputs and meaningful repetitions are preserved exactly; neither FOL
  nor the backend silently deduplicates LINC/GERC atoms
- self-links and cycles are rejected; V4 does not invent linker groups
- the same source/module cannot be both compiled into a consumer and linked as
  a separately built local artifact if that would duplicate definitions
- frameworks reject until an Apple lane is promoted
- import libraries reject until a distinct MSVC or MinGW lane is promoted
- no default rpath is injected; a future rpath feature must be typed and
  platform-specific
- every exact native binary is inspected for target/object-format compatibility
  before the external linker runs

## 4.6 Stable C ABI type vocabulary

> **Revalidated 2026-08-23.** The matrix used the bracket option spelling and
> rejected "unsized/default `int`". Since `int` is now an alias for `i64` and
> `flt` for `f64` -- one interned type each, not two -- rejecting `int` while
> accepting `i64` cannot be enforced, because there is nothing to tell apart.
> The rows below use the canonical bare spellings, and the default names are
> accepted as the aliases they are.

The initial public ABI accepts only explicit, versioned shapes. Internal Rust
or FOL representations never cross directly.

| FOL/canonical shape | C projection | V4 rule |
|---|---|---|
| `i8`/`i16`/`i32`/`i64` | `intN_t` | signed width must survive all compiler stages |
| `u8`/`u16`/`u32`/`u64` | `uintN_t` | unsigned width must survive all compiler stages |
| `int` | `int64_t` | accepted as the alias for `i64`, not as a separate row |
| `f32`/`f64` | `float` / `double` | IEEE target support is verified |
| `flt` | `double` | accepted as the alias for `f64` |
| `bol` | `uint8_t` / `fol_bool_t` | only 0 and 1 are valid; imports validate |
| `chr[utf32]` | `uint32_t` / `fol_char_t` | imports validate Unicode scalar values |
| no-value return | no success out field | wrapper still returns status |
| named POD record | generated C struct | source field order, target layout, no hidden fields |
| named entry | explicit tag plus payload union | fixed tag width and explicit stable discriminants |
| borrowed string | `{const uint8_t *ptr; size_t len;}` | UTF-8, call-scoped, never retained unless stated |
| borrowed slice | `{const/mut T *ptr; size_t len;}` | null/len/alignment/overflow validated |
| owned buffer | explicit buffer record plus paired destroy symbol | allocator domain and one-shot transfer are recorded |
| opaque state | forward-declared handle | only generated/imported operations inspect it |
| recoverable result | `fol_status_t` plus success/error out parameters | internal `FolRecover` never crosses |
| callback | function pointer plus context | synchronous, non-retained, same-thread only in V4 |

Boundary restrictions:

- `i128`/`u128`, the architecture-sized `arch`/`uarch`, non-UTF32 character
  encodings, and platform C `long` are rejected until explicitly added to this
  matrix. `i128` has no portable C counterpart; `arch`/`uarch` are
  target-dependent by construction, which is exactly what a stable ABI cannot
  be
- direct arrays as parameters/returns, packed records, bitfields, flexible
  arrays, arbitrary unions, C varargs, vector/SIMD ABI, and complex numbers are
  rejected
- generic routines/types must be wrapped in an ordinary non-generic FOL
  routine/type before export; no implicit generic ABI export
- `str`, `vec`, `seq`, `set`, `map`, `opt`, errors, owned values, borrows,
  unique/shared pointers, `Rc`, standards, channels, eventuals, mutexes, and
  routine objects require an explicit canonical projection above or reject
- record/entry names and fields used in ABI must be named public declarations;
  anonymous structural aggregates do not become public ABI identities

The first scalar milestone does not wait for every aggregate, but no aggregate
ships until its row has layout and lifetime tests.

The POD-record row depends on a fact the compiler does not yet keep: lowering
stores record fields in a `BTreeMap` and emits them alphabetically, so "source
field order" is currently lost. See section 3.1. No record row can ship until
declaration order survives to the lowered type.

## 4.7 Uniform C-export status and panic contract

Every exported C function returns a fixed signed 32-bit `fol_status_t`.
Ordinary results are written through out parameters. This uniformity prevents
infallible-looking functions from lacking a panic/validation channel.

Reserved status values:

- `0`: success
- `1`: FOL recoverable report; the typed error out parameter is initialized
- `-1`: invalid foreign argument (null, tag, boolean, Unicode, length, etc.)
- `-2`: contained FOL/implementation panic
- `-3`: internal wrapper/runtime failure

User-defined error payloads are separate ABI-safe out values; they are not
encoded into ad hoc status numbers. On failure, success out values remain
uninitialized and wrappers must not read or drop them. The generated header
documents this rule.

Generated library wrappers use the selected explicit panic strategy. The V4
default is catch-and-translate at every exported wrapper. If a target/toolchain
cannot support that strategy, the artifact fails to build rather than silently
changing the ABI to unwind. Foreign C/C++ exceptions and `longjmp` remain
unsupported. Plain `extern "C"` never carries an unwind.

## 4.8 Raw pointers, ownership, and cleanup

> **Amended by `plan/FINISHED/V4_LINEAR_RESOURCES.md` (decided 2026-08-22).** Ownership
> and escape remain signature/manifest metadata. **Destructor provenance does
> not**: a resource whose release can fail is a linear type that must be
> consumed exactly once by an explicit fallible release, and a scope still
> holding one may not `report`. Read that record before implementing anything
> in this subsection.

Raw pointers are non-owning foreign address tokens, not aliases for V3 `Box` or
`Rc` pointers.

Chosen source shape:

- `ptr[raw, T]`: non-null read-only raw address token
- `ptr[raw, mut, T]`: non-null mutable raw address token
- `opt ptr[raw, T]` / `opt ptr[raw, mut, T]`: nullable forms

The parser/type system must preserve raw-ness and mutability rather than
collapsing them to `shared: bool`. Ownership and escape are signature/manifest
metadata, not guessed from the address. Destructor provenance is not metadata:
it is a type obligation carried by the linear capability, because a release
that can fail needs somewhere to report the failure.

V4 permits a raw address token to be received, compared for identity, stored
only where its lifetime contract allows, and passed to an approved foreign
adapter. V4 does **not** permit:

- ordinary raw dereference
- pointer arithmetic
- integer-to-pointer or pointer-to-integer conversion
- constructing raw pointers from arbitrary FOL references
- changing constness/nullability/ownership with a cast
- sending raw pointers across tasks/threads without a later explicit contract

There is no general unsafe block in V4. Imported declarations that cannot be
projected into the safe canonical shapes stay uncallable and require a small C
adapter.

The placeholder `.de_alloc(...)` intrinsic was deleted in M0 rather than
reserved, so it cannot become a universal free. Owned resources instead expose
a type/provider-specific destroy or release routine recorded in the manifest.
The ownership checker consumes the resource exactly once at that call and
diagnoses wrong-provider, double-release, use-after-release, missing-release,
and borrowed-release cases.

## 4.9 Explicit conversion

> **Revalidated 2026-08-23.** This section was written before the conversion
> surface existed and specified `as` as its spelling, with narrowing deferred.
> Both are now wrong: `plan/FINISHED/V4_SCALAR_WIDTHS.md` chose dot-root intrinsics, and
> narrowing shipped with the checked result contract this section said a later
> plan would have to supply. Rewritten against what is built.

V4 does not turn the existing generic Rust `as` renderer into a transmute
facility.

- `.widen(...)` and `.narrow(...)` are the source spellings for explicit
  numeric width conversion. Both take their result width from the expected
  type, so a conversion is only ever written where the target is already
  stated.
- `.widen` is infallible and is rejected when the target does not contain every
  value of the source. `.narrow` returns `/ E` and is rejected when nothing can
  be lost. The two are mutually exclusive and each diagnostic names the other.
- `as` still parses and is still rejected; its diagnostic now points at the two
  intrinsics. The duplicate `cast` keyword/operator/intrinsic/editor spelling is
  deleted, with no alias or compatibility route.
- The surface is **integer widths only**. Float-width conversion,
  float/integer conversion, bool/integer conversion, character conversion,
  pointer conversion, ownership conversion, bit reinterpretation, and container
  conversion all remain rejected unless a later plan gives each a checked
  result contract.
- ABI boolean/character/tag/pointer validation uses dedicated typed lowering
  operations generated by the ABI projection, not a user-visible conversion.

This keeps V4's conversion work sufficient for ABI projection without silently
claiming a complete general casting system.

## 4.10 ABI export identity

`[exp]` is necessary for a source declaration to be selected, but it is never
sufficient to export a native symbol. Each library artifact declares one ABI
major/minor version and carries explicit allowlist entries with:

- fully qualified FOL routine
- exact external C symbol

M0 freezes one build API spelling; the planned canonical spelling is an
artifact method shaped as:

```fol
library.set_abi_version({ major = 1, minor = 0 });
library.add_abi_export({
    routine = "api::add",
    symbol = "fol_demo_add",
});
```

If the evaluator requires a different record spelling, update this plan and all
normative fixtures first; do not ship two names.

This is build-graph configuration, not new routine-declaration syntax. FOL
source keeps its ordinary `[exp]` visibility marker and ordinary typed routine;
the library artifact selects the intentional C surface. A static-library and a
shared-library artifact may select the same entries, but each resolves and
verifies its own target-specific surface and output set. Successful
materialization produces the appropriate library form together with the same
canonical `<artifact>.h` and `<artifact>.folabi.json`; the install plan places
them in the include, library, and ABI-metadata roles frozen by section 4.16.

The export record intentionally has no `rust_name`, language selector, inferred
symbol, or wildcard. Future language projections add their own versioned schema
only if a later plan needs them; V4 does not reserve unused fields.

External names are exact (no backend mangling), ASCII C identifiers, nonempty,
not globally reserved C identifiers, and unique within the final link/export
set. Internal routines remain ID-mangled and private. Export-control files or
linker visibility settings are generated from the allowlist so the shared
library does not leak every `pub fn` in generated Rust.

## 4.11 ABI manifest and compatibility

Every target-specific library emits `<artifact>.folabi.json`. It contains:

- schema identifier and schema version
- artifact/package identity and ABI major/minor
- canonical target and C ABI/calling convention
- panic policy
- exports and imports with external names
- canonical type graph
- field order, offsets, sizes, alignments, tag widths, and discriminants
- parameter direction, mutability, nullability, ownership, escape, and
  destructor pairs
- export status/out rules, imported provider-error mapping, and callback rules
- required native link interface
- compiler/runtime/toolchain identity and native-input provenance

Use deterministic canonical JSON: UTF-8, sorted object keys, semantic arrays in
defined order, no insignificant formatting, and a versioned SHA-256 digest.
Record two different hashes:

- `interface_fingerprint`: only public target ABI facts; this controls ABI
  compatibility
- `build_fingerprint`: compiler/runtime/toolchain/profile/native inputs/link
  order; this controls cache/reproducibility identity

Changing compiler version or an internal routine must not change the interface
fingerprint. Removing/changing a public symbol/type/layout/ownership/error rule
is breaking. Adding a disjoint symbol/type is minor-compatible. A checked-in
baseline comparison fails breaking changes unless the ABI major is explicitly
incremented. Cross-target manifests are never compared as if layout-compatible.

## 4.12 Sibling dependency and compatibility contract

The development topology is a coordinated sibling checkout:

```text
parent/
  fol/
  parc/
  linc/
  gerc/
```

`lang/tooling/fol-interop/Cargo.toml` declares `parc`, `linc`, and `gerc` as
git dependencies pinned by exact revision; only `fol-interop` consumes all
three. The sibling checkout above is a convenience for working on them, not a
build input — a fresh clone of FOL builds and tests with none of them on disk.
Do not vendor their sources into FOL and do not add optional copied fallback
implementations.

`lang/tooling/fol-interop/Cargo.toml` pins each sibling by git revision, and
`Cargo.lock` records what cargo resolved from those pins. A git revision is
content-binding, so that pair fixes the Git identity, crate version, and
accepted feature set of every component; the serialized-contract schema
versions are asserted at compile time in `fol-interop/src/lib.rs`.

There is no separate interop lock file. One existed and duplicated the `rev`
pins, which meant a second thing to keep in step and a build that failed when
it drifted. `make interop-check` now verifies that no pin is loosened to a
branch or a path, that no `[patch]` entry substitutes a component, and that the
book quotes the revisions in force.
`make interop-locked` additionally proves the pins resolve with `--locked`, so
no network access or manifest edit can change what CI and release build. CI
checks out only FOL; cargo fetches the pinned components.

Upgrades are one stage at a time:

1. make the missing semantic fact or API change in its owning sibling
2. run that repository's `make test` and commit there independently
3. update only the corresponding FOL orchestration boundary and fixtures
4. run the whole PARC -> LINC -> GERC compatibility corpus
5. update the `rev` pins in `fol-interop/Cargo.toml`, `Cargo.lock`, and the FOL build fingerprint

Never make an uncommitted multi-repository state the only passing state. Do not
use `[patch]`, a local fork, a copied module, or an unrecorded floating branch to
hide divergence. If FOL is later published as a standalone source crate, the
three upstream crates must first be published/pinned or the release topology
must be explicitly redesigned; V4 does not pretend path-only Cargo dependencies
are a self-contained crates.io package.

## 4.13 C import and header strategy

Do not add a handwritten C parser or a parallel Clang-AST importer to the FOL
compiler. `fol tool bind c` is an orchestration command over the locked
PARC -> LINC -> GERC pipeline.

The command accepts an explicit target, C dialect, preprocessor/compiler,
sysroot, entry headers, user/system include roots, defines, provider artifacts,
and annotation file. These facts construct one checked PARC `TargetSpec`; LINC
and GERC consume its exact target fingerprint through their typed upstream
artifacts rather than receiving separately reconstructed configurations.
Ambient target, `CPATH`, `C_INCLUDE_PATH`, SDK, compiler, or sysroot discovery
is disabled in reproducible mode and is only available through a separately
named, fingerprinted host-discovery mode.

The pipeline is:

1. PARC preprocesses/parses/extracts a target-stamped
   `CompleteSourcePackage`; partial or rejected output stops here.
2. LINC consumes that exact typed source closure, inspects each exact provider,
   measures every required layout, validates source declarations against
   symbols, and returns `ValidatedLinkAnalysis` with an ordered resolved plan.
3. FOL checks that source, target, provider, and evidence fingerprints match,
   then attaches LINC's typed ordered atoms to its action graph without text
   rendering, reparsing, deduplication, or provider substitution.
4. The explicit annotation overlay supplies facts C cannot express: ownership,
   pointer/length pairing, direction, nullability, escape, destructor pairing,
   effects, imported error convention/mapping, unwind prohibition, and the
   selected callable subset.
5. The accepted result becomes the same `fol-abi::ForeignInterface` used by
   exports and gets a deterministic target-specific manifest.
6. A `gerc::GenerationRequest` borrows the same accepted PARC source and LINC
   evidence. GERC must accept exactly the raw declarations needed by the FOL
   interface and emits the private raw Rust files plus typed Rust link plan.

GERC has no build-script or stringly-link side channel for the private FOL
module. FOL appends every validated `OsString`-equivalent link argument as one
backend process argv item through the typed `fol-build` plan. It never shell
splits, flattens, or reparses GERC output.

The annotation schema is versioned, rejects unknown fields, uses stable
declaration identities rather than source order, and is part of both
fingerprints.

C import errors are never guessed from a return type or function name. The
initial annotation vocabulary supports an explicitly infallible call and an
explicit integer-status plus typed out-parameter mapping with enumerated
success/error codes. M7 may add a null-sentinel mapping only together with the
complete pointer/ownership contract. Ambient `errno`, platform last-error
state, undocumented sentinel values, exceptions, and `longjmp` are rejected in
V4 rather than approximated. The selected mapping is recorded in the import
manifest and determines whether the synthesized FOL routine returns an ordinary
value or a typed recoverable result.

Initial supported header subset:

- ordinary C functions with C/system calling conventions
- fixed-width scalar typedefs
- non-packed POD structs without bitfields/flexible arrays
- opaque forward-declared handle types
- target-resolved enums only when their width and values are explicit in the
  manifest
- pointer shapes only when adapter annotations make their safety contract
  complete

Macros, variadics, C++, overloaded symbols, templates, bitfields, packed
structs, flexible arrays, arbitrary unions, and inline implementation import are
rejected with structured diagnostics. Unsupported declarations may remain in
the header; they simply do not become callable FOL symbols.

That last sentence is load-bearing and was not free. M6 originally scanned each
entry header with `Selection::all_supported()` and pre-rejected the whole file
if any declaration was unsupported, so one `printf`-style variadic anywhere in
a header made the header unusable -- which is every real C header. The scan now
selects only the symbols the annotation overlay names, plus their type closure.
Selecting an unsupported declaration still rejects, at whichever stage owns the
refusal.

The build graph attaches the checked import interface and exact target-matched
native provider. The package/resolver layer synthesizes a foreign namespace;
ordinary FOL source uses normal namespace/import lookup. V4 adds no parallel
handwritten `extern` source declaration grammar.

The existing H7 spine, `artifact.add_c_import({...})`, remains the one
canonical build method and is extended in place; V4 does not add a parallel
`extern`, `bind`, or generic-language attachment. M0 freezes its general record
shape once. The planned single-provider shape is:

```fol
var header = graph.file_from_root("native/c_math.h");
var provider = graph.file_from_root("native/libc_math.a");
var annotations = graph.file_from_root("interop/c_math.toml");

app.add_c_import({
    alias = "c_math",
    header = header,
    provider = provider,
    provider_kind = "static",
    annotations = annotations,
});
```

The M0 fixture decides the exact grouped/repeated form for multiple entry
headers/providers and deletes any superseded placeholder in the same change.
Whichever record form ships must carry these logical facts and may not split
them across unrelated string options:

- stable package/namespace alias
- entry headers and explicit C dialect
- exact target, preprocessor/compiler, sysroot, include roots, and defines
- one or more exact provider artifacts with kind, mode, and declared order
- versioned annotation file, selected callable declarations, and explicit
  ownership/effect/error mappings
- checked manifest/output location and reproducibility policy

The attachment resolves to one `CheckedCImport`-equivalent handle containing
both the synthetic package interface and LINC's target-matched ordered native
link plan. An artifact cannot import the namespace without its provider plan,
link a provider while using an unrelated interface, or replace either half
after fingerprinting. `fol tool bind c` exposes the same operation for review,
caching, and checked-in integration data; the build action verifies the output
instead of trusting a stale generated file.

The corresponding planned standalone form is intentionally C-specific:

```text
fol tool bind c \
  --alias c_math \
  --target x86_64-unknown-linux-gnu \
  --header native/c_math.h \
  --provider native/libc_math.a \
  --provider-kind static \
  --annotations interop/c_math.toml \
  --out build/interop/c_math.folabi.json
```

It writes the checked target-specific manifest plus a structured pipeline
report. Any GERC `.rs` files remain private materializer inputs and are not a
CLI deliverable.

FOL source then uses existing package syntax rather than foreign declarations.
For an attachment aliased as `c_math`, the intended source shape is:

```fol
use math: pkg = {"c_math"};

pro[] calculate(value: int[32]): int[32] = {
    return math::add_one(value);
};
```

The exact FOL signature is synthesized from the accepted ABI interface and
annotation overlay. A header declaration absent from that interface does not
resolve, even if its symbol happens to exist in the provider.

PARC partial/unsupported diagnostics, LINC unresolved/ambiguous/mismatched
evidence, and GERC rejection are hard acceptance gates for the affected
declaration. Cross-target layout probes require an explicit supported runner or
non-executing evidence path implemented in LINC; they never execute a foreign
probe on the host and never substitute host layout. A missing upstream
capability narrows the supported matrix until fixed in that sibling.

## 4.14 C-only V4 boundary and deferred Rust seam

V4 exposes exactly one foreign-language contract: the target-specific C ABI.
The two directions share `fol-abi`, target/type/layout/validity/ownership
vocabularies, target authority, fingerprints, and evidence rules, but have
different materialization and error-boundary contracts:

| direction | accepted external input | private compiler path | public result |
|---|---|---|---|
| C -> FOL | explicit headers, annotations, target, and native providers | PARC source package -> LINC evidence -> GERC raw Rust -> FOL adapters | an ordinary checked FOL namespace linked to the selected C provider |
| FOL -> C | explicit FOL ABI export allowlist and artifact target | FOL ABI model -> private generated Rust C wrappers -> `rustc`/native linker | installed C header, static/shared library, manifest, and link metadata |

A FOL export always uses Section 4.7's uniform `fol_status_t`/out-parameter
contract and contains backend/FOL panic. A C import preserves the provider's
actual C signature and calling convention; its explicit annotation maps only a
supported provider error convention into an ordinary or recoverable FOL result
and rejects foreign unwind/`longjmp`. The importer never assumes that an
arbitrary C return value is `fol_status_t` and never silently reinterprets a
provider's error convention.

Rust has only implementation roles in V4:

1. `fol-backend` may render private Rust modules and use direct `rustc` as its
   canonical production backend for FOL executables and native libraries.
2. GERC may emit the one private raw `extern "C"` module and typed linker
   arguments used to call an imported C provider.
3. Private Rust representation/layout probes, lints, and safety tests may prove
   that the generated implementation matches the public C shapes.
4. Rust workspace tests continue to validate the compiler implementation.

None of those roles creates a public Rust artifact. Generated backend sources
stay in the materializer's private directory; GERC output is not a FOL source
namespace; and neither is installed, archived as a consumer API, or assigned a
compatibility promise. The C header and `.folabi.json` manifest are the public
descriptions, while `.a` and `.so` are the consumable binary forms on the
initial certified lane.

The following are explicitly outside V4:

- direct Rust source import into FOL
- public generated Cargo/source crates or safe Rust facades
- Rust-provider scaffolding or provider-specific adapters
- `.rlib`, Rust `dylib`, or Rust ABI compatibility
- Cargo dependency, feature, lockfile, proc-macro, or build-script ingestion
- Rust-specific export names, annotations, examples, docs, tests, or release
  gates
- any other language-specific bridge layered beside the C ABI

This exclusion is a scope choice, not a claim that future Rust interop is
impossible. The canonical ABI model and explicit manifest should remain clean
enough for a separately approved future projection to consume them. That
future work must define its own user syntax, source/package model, trust and
toolchain rules, compatibility promise, and real consumer tests. It must not
reserve unused Rust fields in today's ABI schema, add work to a C milestone,
turn PARC/LINC/GERC into FOL-specific libraries, or introduce Cargo beside
direct `rustc` as a second production truth.

## 4.15 Frozen `build.fol` spellings

M0 freezes the exact build-API spelling for every V4 surface, so that no
milestone invents a second name for something this plan already named. A
spelling here is frozen, not implemented: the evaluator rejects most of these
today with `unsupported build API call in '<path>': <method>`, and the
milestone in the right-hand column is what makes each real.

Normative fixtures under `examples/v4_contract_*` and
`examples/fail_v4_contract_*` check in every spelling below and assert its
current outcome. Renaming a method breaks a fixture, which is the point.

```text
surface                        spelling                              owner
ABI version                    library.set_abi_version({             M5
                                   major = 1, minor = 0 })
ABI export                     library.add_abi_export({              M5
                                   routine = "api::add",
                                   symbol = "fol_demo_add" })
C import (H7 spine, accepted)  library.add_c_import({                M6
                                   alias = "c_math",
                                   header = h, provider = p,
                                   provider_kind = "object" })
                               -- an ARTIFACT-handle method, not a graph
                               method; h and p are file handles from
                               graph.file_from_root("..."), not strings
C import namespace alias       the required `alias` field; it is    M6
                                   the FOL namespace the synthesized
                                   foreign package mounts under, so
                                   it must match [a-z][a-z0-9_]*
C import, general fields       ... target, dialect, compiler,        M6
                                   sysroot, include_roots,
                                   system_include_roots, defines,
                                   annotations
exact native file              graph.add_native_file({               M3
                                   path = "native/libz.a",
                                   kind = "static" })
target-specific provider       the `target` field on any provider    M3
                                   record; absent means every target
C-import safety/error overlay  the `annotations` field on            M6
                                   add_c_import, naming a file
```

Every row above whose receiver is written `library` or `artifact` is the same
receiver: an artifact handle, as returned by `graph.add_exe`,
`graph.add_static_lib`, and the other artifact constructors. Section 4.5 and
section 4.13 write it `artifact`; section 4.10 and the table above write
`library`, because the examples there bind a library. These are variable names
in examples, not two methods.

Rules that hold for every row:

- `provider_kind` accepts `"object"`, `"static"`, and `"shared"`: M3 built real
  library artifacts, so M6 promoted the two frozen names.
  `"import_library"` and `"framework"` reject until their lane is promoted, per
  section 4.5. `kind` on `add_native_file` takes the same vocabulary.
- One artifact may attach more than one C import, but each needs a distinct
  `alias`, because the alias is a namespace and two namespaces cannot share a
  name. Reusing one is a `DuplicateAlias` rejection, not a merge.
- A config record now rejects a field its shape does not declare. Before M0 an
  unknown field was read by nobody and reported by nobody, so `optimze` took
  the default in silence and no spelling could be frozen at all. Enforcement
  covers `add_exe`, `add_static_lib`, `add_shared_lib`, `add_test`, and
  `add_c_import`; the remaining build methods have no canonical shape yet and
  are still permissive.
- A record field named here is the only spelling. There is no alias, no
  abbreviation, and no positional form.
- The export record has no `rust_name`, language selector, inferred symbol, or
  wildcard, per section 4.10. The import record has no Rust provider field, per
  section 4.14.
- Adding a field to any record above requires updating this table and the
  fixtures in the same commit.

## 4.16 Frozen C header, install layout, and manifest identity

Section 4.10 refers to "the M0-frozen include, library, and ABI-metadata
roles" without ever stating them. This subsection states them, together with
the header naming and guard rules that M5's emitter must follow.

The normative references are checked in as `examples/v4_contract_header/`:
`demo.h` is the header shape, `install.txt` the install layout. Nothing
generates a header yet, so these are references rather than outputs. They exist
so the emitter has a shape to match rather than a choice to make.

```text
header file        <artifact>.h
include guard      FOL_<ARTIFACT>_H, where <ARTIFACT> is the artifact name
                   uppercased with every non-alphanumeric byte replaced by `_`.
                   The FOL_ prefix keeps a short artifact name from colliding
                   with a consumer's own guard.
extern "C"         guarded by __cplusplus, always emitted
scalar typedefs    fol_status_t  int32_t
                   fol_bool_t    uint8_t   (only 0 and 1 valid)
                   fol_char_t    uint32_t  (Unicode scalar value)
status macros      FOL_STATUS_OK                 0
                   FOL_STATUS_REPORT             1
                   FOL_STATUS_INVALID_ARGUMENT  -1
                   FOL_STATUS_PANIC             -2
                   FOL_STATUS_INTERNAL          -3
```

The status values are section 4.7's reserved set; the macro names are frozen
here so a consumer writes `FOL_STATUS_OK` rather than a bare `0`. Negative
macros are parenthesized, because `x == -1` and `x == (-1)` differ once the
macro is pasted into a larger expression.

Install layout, relative to the artifact's install prefix:

```text
executable  bin/<artifact>
include     include/<artifact>.h
library     lib/lib<artifact>.a
library     lib/lib<artifact>.so
abi         share/fol/abi/<artifact>.folabi.json
```

`bin/<artifact>` is what executables already do. The other four roles are what
a library artifact adds. The `lib` prefix on the library file is the platform
convention, not part of the artifact name; a Windows lane, when promoted,
renames it rather than reusing this row.

Manifest identity is unchanged from section 4.11: canonical JSON with sorted
keys and a versioned SHA-256 digest, and two separate hashes --
`interface_fingerprint` over public target ABI facts only, and
`build_fingerprint` over compiler, runtime, toolchain, profile, native inputs,
and link order. A compiler upgrade must move the second and not the first.


# 5. M0 — Contract Freeze, Characterization, and Truth Repair

> **Scalar widths are specified by `plan/FINISHED/V4_SCALAR_WIDTHS.md` (decided
> 2026-08-22).** Width and signedness are preserved; `int` stays an alias for
> `i64`; a literal adopts its target type and is range-checked; widths never mix
> implicitly, with explicit widening and fallible narrowing spelled as dot-root
> intrinsics. That record also carries the measured scale of the change and the
> live defect it fixes.

M0 lands before semantic or backend V4 code.

Primary files:

- `plan/FINISHED/V4_PLAN.md`
- `ARCHITECTURE.md`
- `book/src/055_build/200_graph_api.md`
- `book/src/055_build/300_handle_api.md`
- `book/src/055_build/600_artifacts.md`
- `book/src/055_build/700_cross_compilation.md`
- `book/src/055_build/900_direction.md`
- new normative fixtures under `examples/v4_contract_*` and
  `examples/fail_v4_contract_*`

Tasks:

- [x] Re-run the truth snapshot and record changed symbols/files in this plan.
- [x] Lock positive regressions for hardening's fixed behavior: unknown targets
  reject, backend `--target` is explicit, and object/model/optimization/library
  paths/link inputs survive graph projection.
- [x] Add characterization tests for the remaining lossy fields and routes:
  include/generated inputs, end-to-end artifact/output/install plans,
  library/test routing, scalar/order facts, and ID-based public-name hazards.

  Landed in `test/integration_tests/integration_v4_characterization.rs` and in
  the `fol-build` graph tests, each recording behaviour rather than endorsing
  it, and each naming the milestone that must replace it:

  ```text
  library/test routing    a library-only graph reports `build` as an undefined
                          step, not a binary success; it advertises `install`,
                          which `fol code` has no subcommand to run; the same
                          graph typechecks clean
  public-name hazards     two artifacts may share one public name through to a
                          successful `run`; generated-file names are likewise
                          not unique, and graph identity is the insertion index
  output/plan identity    workspace identity hashes only the rendered lowered
                          source, so debug and release yield the same crate
                          directory name; profile survives as a path
                          convention rather than as identity
  generated inputs        `project_graph_artifacts` matches
                          `BuildArtifactInput::GeneratedFile(_) => None`, so a
                          generated-file dependency is dropped outright
  include inputs          `NativeIncludePath` has a type and a definition field
                          and no producer: the graph cannot store one, no
                          `build.fol` method adds one, and the projection
                          hardcodes the field empty
  install plans           `BuildArtifactDefinition` has no install field, so a
                          destination never travels with its artifact
  order facts             a record lowers its fields alphabetically, not in
                          declaration order, because `CheckedType::Record` and
                          `LoweredType::Record` both store a `BTreeMap` and
                          `decls/type_decls.rs` iterates it; `RecordFieldLayout`
                          knows the real order and is used only by literals
  ```

  Scalar facts became positive regressions instead, in
  `fol-types/src/scalar.rs`, because the width work landed rather than being
  deferred.
- [x] Freeze the exact `build.fol` spelling for ABI exports, C imports, native
  exact files, target-specific providers, and C-import safety/error
  annotations. Preserve H7's accepted `header`/`provider`/`provider_kind`
  spine; check in parser/evaluator fixtures for the new general fields even
  while their owning semantic milestones still reject them.

  Section 4.15 is the single frozen table; the fixtures are
  `examples/fail_v4_contract_{abi_export,native_file,c_import_fields}` and
  `frozen_build_api_spellings_keep_their_exact_names`. Writing them corrected
  three things this plan had wrong: `add_c_import` is an artifact-handle
  method rather than a graph method, `header`/`provider` take file handles
  rather than strings, and `provider_kind` accepts only `"object"`.

  The task assumed the general fields were rejected. They were silently
  accepted, along with any other name, so the freeze was unenforceable until
  config records started rejecting undeclared fields. See section 3.2.
- [x] Freeze V4 as C ABI only: no Rust-specific name, language selector,
  generated Cargo role, Rust provider, or alternate foreign-declaration syntax
  appears in the build schema, manifest, artifact inventory, or examples.
  `v4_build_surface_names_no_rust_specific_field` sweeps the build schema, the
  graph, the artifact model, and every checked-in `build.fol`; it fails on any
  of `rust_name`, `rust_provider`, `provider_kind = "rust"`,
  `language_selector`, `cargo_role`, or `proc_macro`.
- [x] Freeze the sibling ownership boundary with compile/API fixtures proving
  that PARC, LINC, and GERC remain usable without FOL types and that `fol-abi`
  remains independent of all three.
  `sibling_interop_crates_do_not_depend_on_fol` reads the locked dependency set
  for each sibling and fails on any `fol-*` edge;
  `sibling_interop_dependency_direction_stays_one_way` fails on a back-edge
  (parc -> linc, parc -> gerc, linc -> gerc), which would turn the staged
  upgrade rule in section 4.12 into a cycle.

  The `fol-abi` half cannot be frozen yet: the crate does not exist. It is
  created by M4, and its independence guard belongs in that milestone rather
  than being written here against nothing.
- [x] Freeze the C header naming, include guard, status values, scalar typedefs,
  manifest schema, canonical JSON, two fingerprints, and install layout.
  Section 4.16 states them; `examples/v4_contract_header/` carries the
  normative `demo.h` and `install.txt`. Three tests hold them:
  `v4_contract_header_freezes_naming_guard_and_status`,
  `v4_contract_install_layout_covers_every_output_role`, and
  `v4_contract_header_compiles_as_c_and_cxx`, which builds the reference under
  `-Werror` as both C17 and C++17 so the frozen shape is one a compiler
  actually accepts.

  Section 4.10 called the install roles "M0-frozen" while no section stated
  them; 4.16 is now where they live. The manifest schema, canonical JSON, and
  the two fingerprints were already specified in 4.11 and are unchanged.
- [x] Freeze the platform tiers, required toolchain versions, and skip policy.
  Section 16.3 was rewritten against what the gate actually requires: it still
  described musl and clang as future candidate lanes, and both are certified
  and release-blocking. `certified_interop_lanes_cannot_be_skipped` asserts the
  interop gate keeps all three toolchains and `FOL_H7_REQUIRED=1`;
  `toolchain_versions_stay_pinned_in_the_flake` asserts rustc 1.89.0 and
  tree-sitter 0.26.8 stay pinned and that `rust-toolchain.toml` does not
  return.
- [x] Freeze the safe-import rule: no general unsafe block, unsupported raw C
  declarations require an adapter. `fol_has_no_general_unsafe_keyword` asserts
  no keyword table gains `unsafe`, `unchecked`, `transmute`, or `extern`.
- [x] Delete `cast` as a duplicate planned spelling and delete the
  `.de_alloc` placeholder; update diagnostics, intrinsics inventory, lexer,
  parser fixtures, tree-sitter grammar/queries/corpus, book, and examples in
  the same commit.
- [x] Correct book/architecture claims that static/shared linking already works.
  Restore shipped wording only at the milestone that proves it. Corrected in
  `book/src/055_build/600_artifacts.md` (the artifact-kind table gained a
  status column; the Linking section and the system-library claim now say what
  actually happens) and `book/src/055_build/200_graph_api.md`
  (`add_static_lib`/`add_shared_lib`). `ARCHITECTURE.md` made no such claim.
  Verified by building a package that declares a static library, links it into
  an executable, and produces no `.a`.
- [x] Revalidate the retained ABI rationale in this plan against the refreshed
  truth snapshot. Three sections contradicted what shipped and were rewritten:
  4.6 rejected a default `int` that is now indistinguishable from `i64`; 4.8
  asserted destructor provenance is metadata two paragraphs below its own
  amendment saying it is not; 4.9 named `as` as the conversion spelling and
  deferred narrowing, both of which the width work overtook.
- [x] Add an ABI diagnostic family to `fol-diagnostics` (planned family label
  `ABI`, with stable producer-owned codes) and reserve exact codes only when a
  real construction site exists. `A` maps to `ABI` in `family_for_code`, and
  A1001–A1009 are registered, each with a construction site and a
  `fol code explain` entry.

  **Superseded at M4, and false as written since then.** Nine codes
  (`A1001`-`A1009`) now have producers in `fol-abi`, and the guard became its
  own opposite: `abi_codes_are_registered_with_construction_sites` asserts each
  is registered *and* that nothing beyond the codes with producers is. The test
  this entry names no longer exists. Kept as the M0 record rather than edited,
  because the milestone log is history; found by the M16 audit.

Verification:

- `make test`
- `make tree-test`
- `make docs TYPE=mdbook`
- `git diff --check`
- Characterization tests must fail if their known bug is accidentally hidden by
  another default; they are converted to positive regression tests in the
  milestone that fixes the bug.

**STOP:** no M1 code starts while any rule in Section 4 is still represented by
two competing spellings, an undocumented backend assumption, or an unresolved
"TBD".


# 6. M1 — One Target and One Resolved Artifact Plan

Goal: eliminate the remaining lossy artifact/target reconstruction before
adding new outputs.

Primary files and symbols:

- `lang/compiler/fol-types/src/target.rs`
- `lang/execution/fol-build/src/option.rs`
- `lang/execution/fol-build/src/artifact.rs`
- `lang/execution/fol-build/src/graph.rs`
- `lang/execution/fol-build/src/runtime.rs`
- `lang/execution/fol-build/src/executor/types.rs::ExecArtifact`
- `lang/execution/fol-build/src/executor/graph_methods.rs`
- `lang/execution/fol-build/src/eval/{source.rs,plan.rs,types.rs}`
- `lang/compiler/fol-package/src/{build_dependency.rs,model.rs}`
- `lang/tooling/fol-frontend/src/{config.rs,build_route/mod.rs,compile/mod.rs}`
- `lang/execution/fol-backend/src/config.rs`

Tasks:

- [x] Extend the existing fallible `ResolvedTarget` with the architecture,
  vendor, OS/environment, object format, pointer width, endianness, naming, and
  support-tier facts from Section 4.4; delete remaining duplicated target
  normalization.

  `fol-types/src/target.rs` is now one `TARGETS` table with a row per target
  and a column per fact; `ResolvedTarget` holds a `&'static TargetFacts`, so it
  is still a thin `Clone + Hash + Ord` handle. The three parallel string
  matches it used to carry -- `resolve`, `render`, and `host_rust_triple` --
  all read the table instead. New public types: `TargetArch`, `TargetVendor`,
  `TargetOs`, `TargetEnv`, `ObjectFormat`, `Endianness`, `TargetTier`,
  `TargetNaming`, `TargetFacts`.

  Naming is per-target rather than per-object-format, because MinGW keeps the
  ELF-style `libcore.a` while using the PE-style `core.dll`; deriving it from
  the object format would get that pair wrong.

  Duplicated normalization deleted: `fol-interop`'s `certified_target` hardcoded
  architecture, vendor, OS, object format, endianness, and pointer width, and
  now derives all six from `ResolvedTarget`, keeping only the PARC-specific C
  facts explicit. `CERTIFIED_INTEROP_TARGETS` stays a separate constant -- a
  target could be certified for FOL before interop -- but
  `interop_promotion_list_matches_the_certified_tier` fails if the two drift.
- [x] Preserve unknown-target rejection and explicit backend `--target` as
  locked regressions; reject invalid combinations and unsupported artifact/
  interop target use before output directories or commands are created.

  The two regressions were already locked in M0. What was missing is the
  second half: an experimental target used to be accepted, create an output
  tree, launch `rustc`, and fail with `E0463` plus advice to run
  `rustup target add` -- advice this project does not follow, `flake.nix` being
  the only toolchain source. `ResolvedTarget::ensure_buildable` now refuses an
  experimental tier during evaluation, after section 4.4 precedence has picked
  a target and before any directory exists.

  A supported target whose Rust standard library is not installed leaked the
  same rustc error. `fol_backend::preflight::ensure_target_toolchain_available`
  probes `rustc --print target-libdir` first and reports a FOL diagnostic
  naming the target and the expected path. Host builds skip the probe, so only
  cross builds pay for it.

  Both checks sit in the frontend build path, not in build evaluation. Placing
  them in evaluation was the first attempt and was wrong: `check` shares that
  code, so `fol code check` began rejecting a package for naming a target it
  had no reason to build. Typechecking is target-independent; only building is
  not. Both halves are locked by
  `an_experimental_target_is_refused_before_any_output_exists` and
  `an_experimental_target_still_typechecks`.

  Already correct and left alone: `run` on a non-host target is refused before
  anything is created.
- [x] Define `ResolvedArtifactPlan` with every field listed in Section 4.3.
  `fol-build/src/plan.rs`. Identity, kind, provenance, root source, inputs
  (module and generated), `fol_model`, validated target, profile, ABI surface,
  ordered link plan with propagated interface, native attachments, role-tagged
  outputs, and installs. `ResolvedArtifactKind` separates `Executable` from
  `TestExecutable`, and `OutputRole` covers the nine roles in section 4.3, so
  an artifact is a set of role-tagged outputs rather than one path.
- [x] Produce it once from the evaluated graph; remove or completely replace
  `project_graph_artifacts` instead of retaining a compatibility projection.
  `plan::resolve_graph_artifacts` replaces it and `project_graph_artifacts` is
  deleted, not deprecated -- no compatibility projection remains. It had one
  non-test consumer, `fol-package/src/build_dependency.rs`, now repointed.

  Two of M0's characterizations are fixed by this and were converted to
  positive regressions, as M0 said they would be: generated-file inputs and
  install destinations both reach the plan. The include-path characterization
  still holds and was repointed at the resolver -- the plan carries the field
  honestly empty because nothing anywhere can populate it.
- [x] Carry the plan losslessly through package preparation and frontend
  artifact selection into a backend compile plan.
  `FrontendArtifactExecutionSelection::resolved_plan` derives the plan from the
  selection's graph binding **on demand** rather than storing a copy beside it,
  so the plan cannot drift from the graph it describes, and no construction
  site has to remember to populate a new field. `BackendConfig::artifact_plan`
  carries it the rest of the way -- the whole plan, not the three fields the
  backend reads today, so M3 and M5 find the kind, exports, and output roles
  there instead of reconstructing them from a filename.

  `fol-backend` gained a real dependency on `fol-build` (previously
  dev-only). `fol-build` does not depend on `fol-backend`, so there is no
  cycle, and depending on the build crate keeps the direction inside
  `lang/execution/` rather than reaching up into the package layer.

  A selection with no graph binding has no plan and says so, rather than
  inventing one; `fol_model`, `machine_target`, and `build_profile` stay on the
  config for those routes.
- [x] Split executable and test-executable identity; preserve object/static/
  shared kinds exactly. `ResolvedArtifactKind` has five variants and
  `BuildArtifactKind::Test` maps to `TestExecutable`, so a test bundle is no
  longer an executable wearing a label. Two artifacts differing only in kind
  get different plan identities.
- [x] Make CLI/artifact/host target precedence explicit and test it. The chain
  in `eval/plan.rs` was an anonymous `if`/`else` that happened to be in the
  right order; it now names the winning level as a `TargetSource`, whose
  variants are ordered so `wins_over` is a strict total order.
  `target_precedence_prefers_cli_then_artifact_then_host` proves all three
  levels through the CLI by reading which target directory the binary lands
  in, so an inversion that let an artifact target shadow an explicit
  `--target` now fails a test.
- [x] Include artifact kind, target, model/effective tier, profile, inputs,
  exports, link plan, and output roles in deterministic plan identity.
  `plan::identity` renders a plan canonically and digests it with FNV-1a
  rather than `Hash`, which is not stable across Rust versions or platforms --
  a cache key that moves with the compiler is not a cache key.
  `every_abi_affecting_field_changes_the_identity` asserts each field moves it;
  that is the test whose absence let workspace identity ignore the build
  profile. Input order is deliberately not significant and link order is,
  because a static link is order-sensitive and a repeated archive is meaningful.
- [x] Redact/hash selected environment values in determinism data rather than
  persisting secrets verbatim. `EnvironmentValue` is `Public` or `Redacted`,
  and `classify_environment` uses an **allowlist** of known-safe names rather
  than a denylist of secret-looking ones: a denylist fails open, and the
  failure is a leaked credential. Redaction hashes rather than drops, so two
  builds that differ only in a secret still have different identities.

Tests, all landed:

```text
mixed target/profile      mixed_target_and_profile_artifacts_keep_independent_values
                          -- and asserts the two get different identities, or a
                          cache would serve one artifact's output for the other
library-only graph        library_only_graph_reports_a_precise_not_yet_supported_error
                          -- M0 characterized the old "no such step" message;
                          the diagnostic now names the real cause and points at
                          `fol code check`
no unreachable route      the_library_only_diagnostic_advertises_no_unreachable_step
                          -- the old message offered `install`, which `fol code`
                          cannot run
object stays object       object_remains_object_from_graph_to_backend_config
                          -- including that it never becomes a test bundle
unknown target            an_experimental_target_is_refused_before_any_output_exists
                          -- asserts no `.fol` tree and no leaked rustc error
ABI-affecting fields      every_abi_affecting_field_changes_the_identity, plus
                          a_resolved_plan_survives_into_the_backend_config_unchanged
                          for the equality round-trip
pre-build summary         the_frontend_announces_kind_target_and_model_before_compiling
```

Verification:

- `make test`
- `make docs TYPE=mdbook`
- targeted build/front-end tests through `make test TEST_ARGS=<filter>`

**STOP:** M2 cannot begin while any downstream layer fills an ABI-affecting
field from `Default` or guesses it from an output filename.


# 7. M2 — Operational Action Graph and Materializer

Goal: make generated inputs, compilation, installation, and produced outputs
real graph actions so V4 does not grow a backend-only side channel.

Primary files:

- `lang/execution/fol-build/src/graph.rs`
- `lang/execution/fol-build/src/codegen.rs`
- `lang/execution/fol-build/src/step.rs`
- `lang/execution/fol-build/src/api/build_api.rs`
- new `lang/execution/fol-build/src/materialize.rs` (or one equivalently named
  canonical executor module)
- `lang/tooling/fol-frontend/src/build_route/mod.rs`
- `lang/tooling/fol-frontend/src/compile/mod.rs`

Tasks:

- [x] Store typed action payloads for write, copy, system tool, codegen,
  compile, install, and run operations. `fol-build/src/action.rs`.
  `BuildActionPayload` has one variant per operation the build language can
  declare.
- [x] Give every action declared inputs, role-tagged outputs, dependencies,
  target, and cache identity. `BuildAction` carries all five.
  `prerequisites()` unions explicit dependencies with the producers of the
  action's inputs, so an ordering constraint cannot be forgotten by declaring
  the input alone. `cache_identity()` uses the same FNV-1a canonical rendering
  as plan identity and **hashes environment values**, because an action's
  environment can hold a token and a cache key travels with build metadata.
- [x] Validate action/step cycles, missing producers, duplicate output paths,
  duplicate install destinations, and output escaping before execution.
  `fol-build/src/action_graph.rs`. Each check guards a silent or destructive
  failure: two actions writing one path race and the winner is arbitrary, two
  installs to one destination lose a file, and an escaping path writes outside
  the build tree. None of these existed before -- graph validation covered step
  cycles, missing artifact inputs, and invalid install targets, and nothing
  else.
- [x] Canonicalize package/build-relative paths and reject traversal or symlink
  escape from allowed roots. `canonical_relative_path` rejects absolute,
  drive-qualified, empty, and climbing paths, and normalizes an interior `..`
  rather than banning it. `path_is_within` compares by path component, so
  `build-other` is not inside `build` -- a prefix comparison would say it was.
  Checked on the string rather than the filesystem, because an output is
  validated before it exists.
- [x] Execute only the requested step closure in deterministic order.
  `closure_for` and `execution_order` in `action_graph.rs`, consumed by
  `materialize`. Ties break by action id rather than discovery order, so two
  runs of one graph execute in the same sequence -- a build that reorders
  itself cannot be reproducible.
- [x] Materialize in a per-plan temporary directory with a process lock and
  atomic final publication; parallel builds must not delete each other's
  generated crate/output directories. `fol-build/src/materialize.rs`. Staging
  is `.fol/staging/<plan-identity>`, so two plans cannot write into each
  other's tree, and the lock is `.fol/locks/<plan-identity>.lock` taken with
  `create_new`, whose check-and-create is one filesystem operation. The lock
  releases in `Drop`, so a panic does not wedge the next run.

  Publication moves the previous tree aside, renames the staged tree into
  place, and only then removes the old one; a failed rename puts the previous
  tree back. An interruption therefore leaves one complete tree rather than a
  half-written mixture.
- [x] Treat a successful tool process that omitted a declared output as an
  error. A silent version of this is worse than a crash: the build reports
  success and a later step reads a stale file or fails far from the cause.
  Negative-controlled -- removing the check makes
  `a_successful_tool_that_omits_its_output_fails` fail.
- [x] Implement actual install/copy behavior with target-specific roles and
  collision checks. `materialize` executes `Copy` and `Install` for real, and
  `plan::install_destination_for_role` maps a role plus a target to a
  destination. The destination is a function of the role and the target, never
  of the file name: reading an extension to decide would get MinGW backwards,
  since it uses an ELF-style `libcore.a` with a PE-style `core.dll`. Roles that
  are build inputs rather than consumable artifacts -- object, link-interface
  sidecar, debug symbols -- return no destination rather than a guessed one.
  Collisions are caught by `DuplicateInstallDestination` before execution.
- [x] Fingerprint tools and inputs without printing secret environment values.
  `fol-build/src/action_trust.rs`. A `ToolFingerprint` records the path, a
  content digest, the size, and the **names** of the environment variables the
  action set -- never their values, because a build fingerprint is written into
  metadata that travels with the artifact. `BuildAction::cache_identity` hashes
  values where they must affect identity, so two builds differing only in a
  secret still differ.
- [x] Keep dependency-provided executable tools disabled until a separate trust
  policy exists. `check_tool_is_runnable` refuses a dependency-provided tool
  and explains why -- running one lets a transitively chosen package execute
  code on the build machine, and V4 has no way to say which packages may. It
  also refuses a bare tool name, which would resolve through `PATH` at
  execution time and make the build depend on the caller's environment.

  The check runs inside `run_tool`, at the point of execution, so no code path
  can reach an exec without passing it.

Tests, all landed in `fol-build` and gated by `make test-build-actions`:

```text
declared files            declared_files_are_created_and_published,
                          copy_and_install_place_their_files
missing output            a_successful_tool_that_omits_its_output_fails
                          (negative-controlled)
duplicate destination     two_installs_may_not_share_a_destination
traversal                 traversal_and_absolute_paths_are_rejected,
                          an_action_path_outside_every_root_is_rejected
symlink escape            a_symlink_out_of_the_staging_root_is_refused
parallel / colliding      independent_plans_materialize_in_parallel_and_colliding_ones_do_not,
                          a_held_lock_refuses_a_second_materialization
                          (both negative-controlled)
interrupted run           a_failed_run_leaves_the_previous_tree_intact
                          (negative-controlled: publishing before executing
                          makes it fail)
reproducibility           two_clean_materializations_agree_on_every_output_hash
```

> **Verified 2026-08-23**, `make verify` at exit 0: 4,474 tests, no failures,
> all six stages including `interop-check` and `test-interop`.
>
> Two defects were found by reading the committed materializer while the build
> environment was down, fixed in `0eccf87f`, and each negative-controlled once
> the environment returned:
>
> 1. `publish` used `Path::with_extension("previous")`, which *replaces* an
>    extension rather than appending. Published roots `app.debug` and
>    `app.release` both resolved to `/out/app.previous` -- confirmed by
>    reverting the fix -- and `publish` calls `remove_dir_all` on that path, so
>    one build could delete the rollback tree another was holding. That
>    contradicts M2's own parallel-safety requirement; the existing parallel
>    test missed it because its roots had no extensions.
>    Now `previous_tree_path`, guarded by
>    `superseded_tree_paths_do_not_collide_between_published_roots`.
> 2. A `Copy` action always read from the workspace, so copying a file an
>    earlier action produced used a stale version -- reverting the fix makes the
>    copy return `"stale"` instead of `"fresh"`. Now the staged source wins,
>    guarded by
>    `a_copy_reads_a_produced_source_rather_than_a_stale_workspace_file`.

**Scope note: compilation is declared here and driven in M3.** The action graph
and materializer are not the execution path for a real `fol code build`;
compilation still runs through the backend session, so the `Codegen`, `Compile`,
and `Run` payloads are declared and ordered but not executed.

That is M3's work, not an unfinished M2 task. M2's ten tasks ask to *store*
typed payloads, give them inputs/outputs/dependencies/identity, validate them,
and execute a requested step closure into an atomically published tree -- all of
which is done. M3 is "Real Backend Artifact Families and Native Link Plans", and
moving compilation onto the graph is exactly that. M2's STOP is a gate on M3 and
reads on the graph's *capability*: it can now own, cache, report, and install an
output, so the gate is satisfied.

The goal sentence above says "compilation ... real graph actions", which is the
milestone pair's aim rather than M2's checklist. Recording it here so the
distinction is not rediscovered as a defect: **the backend-only side channel is
narrowed by M2 and closed by M3.**

Verification:

- `make test`
- new `make test-build-actions` as the Make-owned action/materializer
  integration gate

**STOP:** M3 may not attach headers/manifests directly to the backend if the
graph still cannot own, cache, report, and install them.


# 8. M3 — Real Backend Artifact Families and Native Link Plans

Goal: make the artifact kinds already named by `build.fol` operational before
exposing foreign language syntax/semantics.

> **Carried in from M2.** M2 built the action graph and materializer
> (`fol-build/src/{action,action_graph,action_trust,materialize}.rs`) and left
> compilation running through the backend session, so the `Codegen`, `Compile`,
> and `Run` payloads are declared and ordered but never executed. Closing the
> backend-only side channel means routing `compile/mod.rs` through
> `materialize`, which is why it is an M3 task below rather than an M2 one:
> compilation cannot move onto the graph until the backend produces real
> role-tagged artifacts for the graph to own.
>
> **Done in M3.** Both consequences below held. Two consequences to keep in view while doing it. `materialize` already
> enforces the trust policy, the missing-declared-output rule, and atomic
> publication, so routing through it inherits all three -- a compile that
> silently fails to emit its binary becomes an error rather than a success.
> And `BackendConfig::artifact_plan` (M1) already carries the resolved plan into
> the backend, so the `Compile` action has the kind, target, and output roles it
> needs without reconstructing them.

Primary files:

- `lang/execution/fol-backend/src/{config.rs,model.rs,identity.rs}`
- `lang/execution/fol-backend/src/emit/{skeleton.rs,build.rs,layout.rs,runtime.rs}`
- `lang/execution/fol-build/src/{native.rs,graph.rs,dependency.rs,artifact.rs}`
- `lang/execution/fol-build/src/executor/handle_methods.rs`
- `lang/compiler/fol-package/src/build_dependency.rs`
- `lang/tooling/fol-frontend/src/{compile/mod.rs,result.rs}`

Tasks:

- [x] Add backend product kinds and role-tagged `ProducedArtifact` output sets.
  `BackendProductKind` in `fol-backend/src/model.rs`, deliberately separate from
  `ResolvedArtifactKind`: that one is the build graph's view, this one decides
  emitter and `rustc` behaviour, so a graph kind cannot reach a rustc flag
  without a written-down translation. `ProducedArtifact` carries role-tagged
  outputs and does **not** list its generated Rust crate among them.
- [x] Generate `src/main.rs` only for executable/test products and private
  `src/lib.rs` only for library/object products. `emit_crate_root_for_config`
  dispatches on the product kind. The library path never calls
  `select_buildable_entry_candidate`, and the frontend's entry check is now
  conditional too -- a library legitimately has no `main`, and looking for one
  turned a correct artifact into `does not expose a runnable entry`.
- [x] Keep/demote `BackendArtifact::RustSourceCrate` as a private materializer
  input only; it never becomes a frontend, install, package, or release role.
  `ProducedArtifact` keeps the crate directory in its own `crate_root` field,
  outside `outputs`, and
  `a_produced_artifact_never_lists_its_rust_crate_as_an_output` asserts it does
  not leak into a role.
- [x] Drive rustc with the correct `bin`, `staticlib`, and `cdylib` crate types;
  implement object output only with its complete link-interface sidecar.
  `--crate-type` is passed explicitly rather than inferred, because a
  `staticlib` and a `cdylib` are both built from `lib.rs` and the file cannot
  say which. `Object` returns no crate type and the backend refuses it by name:
  emitting a relocatable object is only correct alongside a sidecar enumerating
  what the final link still needs, and V4 will not fake one.
- [x] Derive all certified output names from `ResolvedTarget`; Windows runtime,
  import-library, and platform debug-symbol roles remain rejected until their
  sibling lanes are promoted. `BackendProductKind::output_file_name` and the
  install layout both read the target's naming rules; `LinkPlanErrorKind`
  carries `ImportLibraryNotSupported` and `FrameworkNotSupported`, and
  `FrontendArtifactKind` has `ImportLibrary`/`DebugSymbols` variants so a
  diagnostic can name a role that is not yet produced.
- [x] Preflight rustc target availability, linker, archiver, sysroot, C compiler,
  and symbol tools before compilation. `ensure_native_tools_available` extends
  the M1 probe rather than adding a second one, and reports which candidates it
  tried -- discovering a missing archiver from `rustc`'s own error leaves a
  half-built tree and someone else's diagnostic.
- [x] Route `compile/mod.rs` through `fol_build::materialize` so `Compile`,
  `Codegen`, and `Run` actions actually execute, closing the backend-only side
  channel M2 narrowed. Compilation then inherits the materializer's trust
  policy, missing-output rule, and atomic publication.

  `materialize_with` takes an `ActionExecutor`. The graph keeps the action, its
  declared inputs and outputs, its position in the order, the trust policy, and
  the missing-output rule; only the *how* of compiling is supplied from
  outside, because `fol-backend` depends on `fol-build` and the materializer
  cannot call it without inverting the layering.
  `compile_codegen_and_run_reach_their_executor_in_order` proves the payloads
  execute in graph order, and `a_failing_delegated_action_fails_the_build`
  proves a compile failure is not swallowed.

  **The backend-only side channel is closed.**
- [x] Replace `NativePlatform`/synthetic framework strings with target-aware
  typed native inputs. `NativePlatform` is deleted;
  `NativeArtifactDefinition::canonical_file_name` takes a `ResolvedTarget` and
  reads its naming rules. The enum was a third target model, which section 4.4
  forbids, and it was wrong: it mapped every Windows target to `{name}.lib`,
  while MinGW uses the ELF-style `lib{name}.a` with the PE-style `{name}.dll`.
- [x] Resolve local, dependency, exact-file, object, system-library, and
  framework handles into one ordered `NativeLinkPlan`.
  `fol-build/src/link_plan.rs`. Nothing deduplicates or sorts atoms: a static
  link genuinely needs an archive twice sometimes, and dependents must precede
  providers.
- [x] Give dependency artifact exports exact role paths, target, content digest,
  provenance, and transitive link interface. `DependencyArtifactExport` carries
  all five, and reaches the link command by **exact path** rather than a `-l`
  name that could resolve to a different file.
- [x] Validate cycles, self-links, incompatible artifact kinds, target/object
  format, missing roles, duplicate symbols/providers where knowable, and
  framework platform. All nine `LinkPlanErrorKind` variants, run in the frontend
  before anything is built, so a wrong-target archive fails in FOL's own
  diagnostic rather than inside `ld`. A repeated *identical* atom is not a
  duplicate provider; two different origins for one name are.
- [x] Translate the plan to structured rustc/linker arguments; never concatenate
  user-provided raw flag strings. `to_rustc_args` emits every element as its own
  argv item, so a path containing a space or a comma cannot split itself into
  two arguments. Pinned by
  `arguments_are_structured_never_concatenated`.
- [x] Include toolchain/native inputs/link order in the build fingerprint and
  isolate output/cache directories by artifact kind and target.
  `identity::build_fingerprint` is section 4.11's *build* half -- it moves with
  the rustc version, product kind, target, profile, and link order, while
  `stable_workspace_hash` stays the interface half. `identity::cache_segment`
  keys the output directory by kind as well as target and profile.
- [x] Report and install every produced role through the frontend.
  `FrontendArtifactKind` gained `StaticLibrary`, `SharedLibrary`, `Object`,
  `ImportLibrary`, and `DebugSymbols`; everything used to be `Binary`, so a
  static library and an executable were indistinguishable in the summary and
  its JSON. Install destinations come from the frozen section 4.16 layout, so
  an installed archive is `lib/libcore.a` rather than an extensionless
  `lib/core`.

Tests, all landed. `make test-native` is the Make-owned gate; the link-plan
tests live in `fol-build`:

```text
file format and target    produced_files_have_the_expected_format_and_target
                          -- checks `!<arch>` magic and the ELF e_type/e_machine
                          fields, so an archive is an archive rather than
                          something that merely satisfied the linker
no `main` lookup          a_library_artifact_does_not_look_for_an_entry_routine
local static link         an_executable_links_a_local_static_library
multi-level closure       a_multi_level_static_closure_is_ordered,
                          dependents_precede_providers_in_a_multi_level_closure,
                          link_order_is_deterministic
shared consumes deps      a_shared_library_consumes_its_direct_dependencies
dependency export         a_dependency_export_reaches_the_link_command_by_exact_path
                          -- by exact path, not a `-l` name that could resolve
                          to a different file
wrong target              a_wrong_target_input_fails_before_the_linker
framework rejected        an_apple_framework_fails_on_the_certified_lane
Windows lanes rejected    a_windows_import_library_fails_until_its_lane_is_promoted
kinds do not collide      library_kinds_built_from_one_source_do_not_collide,
                          cache_directories_are_isolated_by_kind_and_target
frontend roles            frontend_json_lists_the_library_role
```

Verification:

- `make test`
- new mandatory `make test-native`
- `make docs TYPE=mdbook`

> **M3 complete 2026-08-23.** `make verify` at exit 0: 4,538 tests, no
> failures, every stage including `test-native` and `test-interop`. The STOP
> below is met -- `a_c_program_links_and_runs_against_a_fol_static_library` and
> its shared-library twin build real FOL library shells, hand them to `clang`,
> and run the resulting program.

**STOP:** no M4 foreign surface is user-visible until a tiny real C program can
link and run against empty/scalar-free static and shared FOL library shells on
the required host lane.


# 9. M4 — Preserve ABI Facts and Add the Canonical Foreign Model

Goal: create compiler truth before wrappers or header generation.

Primary files:

- `Cargo.toml` (workspace/dependency registration only; keep version `0.2.0`)
- new `lang/compiler/fol-abi/Cargo.toml`
- new `lang/compiler/fol-abi/src/{lib.rs,types.rs,interface.rs,manifest.rs,compat.rs}`
- `lang/compiler/fol-parser/src/ast/{types.rs,node.rs,options.rs}`
- `lang/compiler/fol-resolver/src/{model.rs,traverse/}`
- `lang/compiler/fol-typecheck/src/{types.rs,model.rs,decls.rs,session.rs}`
- new `lang/compiler/fol-typecheck/src/abi.rs`
- `lang/compiler/fol-lower/src/{types.rs,model.rs,session.rs,verify/}`
- new `lang/compiler/fol-lower/src/abi.rs`
- `lang/compiler/fol-diagnostics/src/explain.rs`
- `lang/compiler/fol-intrinsics/src/`

Tasks:

- [x] Carry integer width/sign, float width, and character encoding into checked
  and lowered type identity without breaking ordinary runtime defaults. Integer
  and float widths landed with `plan/FINISHED/V4_SCALAR_WIDTHS.md`; character encoding
  is now `BuiltinType::Char(CharEncoding)` and
  `LoweredBuiltinType::Char(CharEncoding)`.

  The parser defaulted a bare `chr` to UTF-8, which contradicted the runtime --
  `FolChar` is Rust's `char`, a Unicode scalar value -- and section 4.6, which
  projects `chr[utf32]` to `uint32_t`. Nothing could observe the difference
  while every encoding collapsed to one type. The default is now UTF-32, and
  `crosses_c_boundary` records that only UTF-32 does: a UTF-8 or UTF-16
  character is a code unit that may be part of a sequence, which has no
  single-scalar C projection.
- [x] Preserve record declaration order through lowering and add entry variant
  order plus explicit stable discriminants. Record order is done:
  `decls/type_decls.rs` reads `RecordFieldLayout`, which keeps source order,
  instead of iterating `CheckedType::Record`'s `BTreeMap`. The emitted Rust
  struct is built from that ordered declaration, so a record declared
  `{zulu, alpha, mike}` no longer emits as `{alpha, mike, zulu}` -- field order
  decides every C struct offset. Pinned by
  `a_record_lowers_its_fields_in_declaration_order`, negative-controlled.
  Entries needed a `variant_order` on the AST first: `TypeDefinition::Entry`
  held only hash maps, so the parser lost declaration order before typecheck
  ever saw it -- records already had `field_order`. `EntryVariantLayout` now
  carries the name, payload, and an explicit discriminant assigned from
  declaration position, and lowering reads it. A discriminant is a value
  written to files and sent over wires, so deriving it from a map's iteration
  order would silently change what an existing byte means. Pinned by
  `an_entry_lowers_its_variants_in_declaration_order_with_stable_tags` and
  `moving_an_entry_declaration_does_not_change_its_tags`.
- [x] Add raw-pointer checked/lowered variants with raw-ness and mutability;
  optional wrapping remains the nullability marker. `CheckedType::Pointer` and
  `LoweredType::Pointer` carry `raw` and `mutable`, and both cross the
  typecheck-to-lowering translation rather than being defaulted there.
  `ptr[raw, mut, T]` parses as its own `PointerQualifier::RawMut`, separate from
  `Raw` so a match cannot forget to distinguish them -- constness is an ABI fact
  a C caller cannot infer. Nullability is deliberately *not* a field:
  `opt ptr[raw, T]` is the nullable form, per section 4.8.

  Writing `ptr[raw, ...]` in ordinary FOL source stays rejected, because
  section 4.8 permits a raw address token only inside a foreign declaration and
  no foreign surface exists until M6. The backend also refuses to *render* one:
  inventing a `Box` or an `Rc` there would silently give it ownership semantics
  it does not have.
- [x] Add foreign import/export metadata, external name, calling convention,
  ownership/nullability/escape/destructor facts, effects, and source origin.
  `ForeignRoutine` carries the FOL path, the exact external symbol, `AbiFacing`,
  `AbiCallingConvention`, parameter directions, the error contract,
  `ExportSelection`, `AbiEffects`, and `AbiSourceOrigin`. `AbiType::Pointer`
  carries mutability, nullability, ownership, escape, and the paired
  destructor.

  `AbiCallingConvention` has one variant today. It exists so a future
  convention is a new variant rather than a new field everywhere, and so a
  manifest records the convention explicitly instead of leaving it implied.
- [x] Create/register `fol-abi` as the dependency-foundation crate described in
  Section 4.1 without changing any workspace/package version field; enforce its
  dependency prohibition in a crate-graph test. `fol-types` is its only
  dependency, asserted by `fol_abi_depends_only_on_fol_types` and held
  transitively by `the_prohibition_holds_through_fol_types`;
  `fol_abi_is_a_workspace_default_member` also asserts the workspace version
  did not move.
- [~] Define `AbiTypeId`, `AbiTypeTable`, canonical shapes from Section 4.6,
  `ForeignInterfaceTemplate`, `ForeignInterface`, `ResolvedAbiSurface`,
  manifests, canonical encoding, fingerprints, and compatibility types in
  `fol-abi`; make `LoweredWorkspace` carry those canonical types rather than a
  compiler-local copy. All of the types exist in `fol-abi`.

  Canonical encoding is written by hand rather than through a serializer,
  because section 4.11 requires sorted keys, semantic arrays in defined order,
  and byte-identical output, and a derived serializer guarantees none of those.
  Record fields and routine parameters keep declaration order because it is an
  ABI fact; routines are sorted by symbol because their declaration order is
  not. Compatibility compares types *structurally*, since an `AbiTypeId` is a
  position in a table and inserting an unrelated type renumbers it.

  `LoweredWorkspace` does not yet carry the interface: nothing constructs one
  until an export surface exists, which is M5.
- [x] Add a verifier that rejects every non-projectable type before backend
  emission and reports the complete path to the offending nested field.
  `fol-abi/src/verify.rs`. It walks a caller-supplied `CandidateType` rather
  than a compiler type, because `fol-abi` may not depend on `fol-typecheck` or
  `fol-lower`: the compiler describes what it has, and this crate decides
  whether it is legal.

  It reports *every* problem rather than the first, so one build round fixes
  all of them, and it follows a pointer's target and an aggregate's fields to
  give paths like `Outer.middle.items` and `p.*`. By-value recursion is caught
  by an active-name stack rather than a depth limit, so it terminates with a
  named reason instead of a stack overflow.
- [x] Keep package visibility separate from ABI export selection.
  `ExportSelection` holds both, and `emits_native_symbol` requires both:
  `[exp]` makes a declaration *selectable* and never exports a native symbol on
  its own, so collapsing the two would export every public routine in the
  package. Selecting a package-private routine is refused for the mirror
  reason -- it would export something the package does not consider part of its
  own surface.
- [x] Add stable ABI diagnostics with primary declaration, related offending
  field/native attachment, note, help, and exact code; register explanations
  only for codes with construction sites. `A1001` (type cannot cross the C
  boundary), `A1002` (invalid external symbol), and `A1003` (incomplete raw
  pointer contract) are registered, each with a producer in `fol-abi`.
  `AbiClassification` supplies the related field path.

  M0's guard asserted the registry stayed empty of `A*` codes, because
  registering one with no construction site documents a diagnostic that cannot
  be produced. It is now the opposite assertion, and still checks that nothing
  beyond the three producers is registered.
- [x] Implement only lossless numeric `as`; remove every remaining `cast`
  spelling and keep pointer/ownership/transmute conversions rejected. Done
  before M4: `cast` is deleted, and `plan/FINISHED/V4_SCALAR_WIDTHS.md` chose
  `.widen`/`.narrow` over `as` as the spelling -- section 4.9 records the
  revalidation. Widening is infallible, narrowing returns `/ E`, the surface is
  integer widths only, and pointer, ownership, bit-reinterpretation, and
  container conversions all stay rejected.
- [x] Remove `.de_alloc`; model paired destroy routines instead. Removed in
  M0, with guard tests asserting the name resolves to nothing. The paired
  destroy routine is now modelled: `AbiType::Pointer` carries a `destructor`,
  and the verifier rejects an ownership transfer that names none -- a leak the
  signature could not otherwise express.
- [x] Serialize the deterministic manifest model and compute separate interface
  and build fingerprints. `AbiManifest::canonical_json` embeds the interface
  document verbatim, so the bytes hashed by `interface_fingerprint` appear
  unchanged inside the full manifest. The two fingerprints are independent:
  `a_compiler_upgrade_moves_only_the_build_fingerprint` asserts a toolchain
  change moves the build one and not the interface one, which is what keeps an
  upgrade from reading as an ABI break.
- [x] Add compiler metadata APIs used by LSP/build completion; do not duplicate
  type matrices in editor code. `fol-abi/src/metadata.rs` serves the section 4.6
  matrix and the section 4.7 status values from one place. The projection column
  is built from `AbiScalar::c_type`, the same function that emits it, so the
  two cannot drift.

  Unsupported spellings are listed *with a reason* rather than omitted, so an
  editor can say why `arch` or `utf8` does not cross instead of showing
  nothing. `every_row_is_actionable` asserts each row is either supported with
  a projection or unsupported with a reason.

Required negative classifier cases:

- default/unsized numeric, 128-bit, unsupported character encoding
- generic declaration or generic parameter
- anonymous record/entry
- unordered/unstable entry tag
- internal string/container/optional/error without a projection
- owned/borrowed/unique/shared pointer without a canonical wrapper
- raw pointer missing mutability/nullability/ownership/escape/destructor facts
- standard/protocol object, routine object, closure
- channel, sender, eventual, mutex, task state
- recursive by-value aggregate, packed/bitfield/flexible form
- duplicate/reserved/invalid external symbol
- capability/effect stronger than artifact model

Tests, all landed:

```text
scalars survive           sized_scalars_and_encodings_survive_into_lowering
                          (fol-lower, negative-controlled: erasing the width
                          makes it report `int, int` where `u16, i32` belong)
record order              a_record_lowers_its_fields_in_declaration_order
                          (negative-controlled), and
                          record_field_order_is_preserved_in_the_canonical_encoding
                          for the manifest side
entry order and tags      an_entry_lowers_its_variants_in_declaration_order_with_stable_tags,
                          moving_an_entry_declaration_does_not_change_its_tags
internal IDs              internal_type_ids_do_not_reach_compatibility_comparison
                          -- an `AbiTypeId` is a position in a table, so
                          inserting an unrelated type renumbers it; the public
                          interface must not move because of that
nested classifier path    the_verifier_points_at_the_exact_nested_field
                          (`Outer.middle.items`), every_bad_field_is_reported
byte-identical manifest   canonical_encoding_is_byte_identical_across_runs,
                          reordering_routines_does_not_change_the_interface_fingerprint
missing contract          an_incomplete_raw_pointer_contract_is_caught,
                          an_export_set_is_verified_end_to_end -- the verifier
                          runs before emission, so the backend never
                          rediscovers ABI legality
```

Verification:

- `make test`
- `make tree-test`
- `make docs TYPE=mdbook`

**STOP:** M5 cannot start if scalar facts are erased, aggregate order/tags are
unstable, a public symbol contains an internal ID, or the backend would need to
rediscover ABI legality.


# 10. M5 — Scalar C Export Vertical Slice

Goal: prove the smallest complete FOL -> C path through every layer.

Required slice:

- signed/unsigned 8/16/32/64 integers
- 32/64-bit floats
- ABI boolean and UTF-32 character validation/projection
- no-value and scalar results through the uniform status/out contract
- explicit ABI export allowlist and names
- static and shared libraries
- generated header, manifest, symbol allowlist, install roles

Primary files:

- `lang/compiler/fol-lower/src/abi.rs`
- new `lang/execution/fol-backend/src/abi/`
- `lang/execution/fol-backend/src/emit/{skeleton.rs,build.rs}`
- `lang/execution/fol-runtime/src/abi.rs` (only stable wrapper substrate; do not
  expose existing `FolRecover`)
- `lang/tooling/fol-frontend/src/{compile/mod.rs,result.rs}`
- `examples/v4_c_export_scalar/`
- `test/integration_tests/integration_v4_c_export.rs`

Tasks:

- [x] Emit private internal Rust functions plus public `extern "C"` wrappers
  using exact allowlisted symbols and target calling convention. The FOL routine
  keeps its ID-mangled private name and the wrapper carries the public one, so
  no exported symbol contains an internal ID.
- [x] Use explicit representation types and `#[repr(C)]` only on private
  generated Rust C-ABI representation records; never blanket-mark internal FOL
  records. The scalar slice needs no representation record, and nothing marks
  one: a wrapper takes `u8` for a boolean and `u32` for a character because
  those are what cross, and converts.
- [x] Use the Rust edition's required unsafe-attribute spelling for exported
  names (`#[unsafe(no_mangle)]`/`export_name` where applicable) and pin generated
  edition/toolchain semantics. The generated crate passes `--edition=2021`
  explicitly, so the spelling does not depend on the caller's default.
- [x] Validate all inbound scalar bit patterns before conversion. A boolean and
  a character are the two scalars where C can hand over a bit pattern FOL has no
  value for, so both are checked rather than transmuted: anything but 0 or 1,
  and any surrogate or out-of-range code point, returns
  `FOL_STATUS_INVALID_ARGUMENT`. The C consumer exercises all four cases.
- [x] Catch/translate panics and implement the status/out initialization rules.
  The call runs inside `catch_unwind`, because unwinding across an `extern "C"`
  frame is undefined. A report writes **only** the error out; the C consumer
  seeds the success out with a sentinel and asserts it survives untouched.
- [x] Generate header and manifest from the exact same resolved surface.
  `render_surface_outputs` produces the header, the manifest, and the symbol
  allowlist from one `ResolvedAbiSurface`, and
  `the_header_and_manifest_describe_the_same_symbols` fails if a future change
  generates them from two.
- [x] Generate export controls and inspect the built symbol set. The allowlist
  installs as `share/fol/abi/<artifact>.symbols`, and
  `the_built_symbol_set_matches_the_allowlist_exactly` runs `nm` over the built
  archive and asserts the two sets are equal -- all and only.
- [x] Compile the header as C11 and include it from a C++ translation unit only
  as an `extern "C"` header smoke test; this is not C++ ABI support. Both under
  `-Werror`.
- [x] Install and consume the artifact from its installed layout, not only its
  build directory. Every C test compiles against `<prefix>/include` and links
  `<prefix>/lib`, per the section 4.16 layout.
- [x] Add frontend human/plain/JSON output for every role.
  `FrontendArtifactKind` gained `CHeader`, `AbiManifest`, and
  `SymbolAllowlist`; lumping them under `installed` would leave a consumer of
  the JSON unable to find the header without guessing at paths.

Real consumer tests, all landed. `make test-v4-c` is the gate; every test in it
builds a FOL library, installs it, and compiles a C program against the
**installed** prefix using the **generated** header:

```text
static library        c_calls_every_scalar_export_through_a_static_library
shared library        c_calls_the_same_api_through_a_shared_library
std-free export       a_std_free_library_exports_without_bundled_std -- the
                      scalar slice touches no hosted capability, so requiring a
                      `standard` dependency would make every C export drag in
                      the standard library
invalid bool/Unicode  asserted inside consumer.c: 2 and 255 as booleans, and
                      0xD800 and 0x110000 as characters, all return -1
report returns 1      the success out is seeded with a sentinel and asserted
                      untouched on the report path
panic returns -2      and the consumer keeps running afterward, which is what
                      proves the panic did not unwind through its frame
null out pointer      returns -1, checked before any work runs
symbol inspection     the_built_symbol_set_matches_the_allowlist_exactly runs
                      `nm` over the built archive: all and only
reproducibility       two_clean_builds_agree_on_header_manifest_and_fingerprint
header vs manifest    the_header_and_manifest_describe_the_same_symbols
frontend roles        the_frontend_reports_every_abi_role
```

Verification:

- `make test`
- `make test-native`
- new `make test-v4-c`
- new `make abi-check`

**STOP:** do not call this slice shipped if the C test uses Rust/FOL internals,
skips real linking, bypasses installation, or asserts only generated text.


# 11. M6 — C Imports and Native Providers

Goal: prove the opposite direction using the same foreign model and real native
link plan.

Primary files:

- `lang/compiler/fol-package/src/{model.rs,metadata.rs,build_dependency.rs}`
- `lang/compiler/fol-resolver/src/{model.rs,imports.rs}`
- `lang/compiler/fol-typecheck/src/{session.rs,abi.rs}`
- `lang/compiler/fol-lower/src/{abi.rs,control.rs,exprs/}`
- `lang/execution/fol-build/src/{native.rs,dependency.rs}`
- `lang/execution/fol-backend/src/{signatures.rs,instructions/}`
- `lang/tooling/fol-frontend/src/build_route/`
- `examples/v4_c_import_scalar/`

Tasks:

- [x] Load a checked ABI manifest into a synthetic foreign namespace with
  stable source/header origins for diagnostics/navigation.
- [x] Extend the existing H7 `artifact.add_c_import` attachment in place with
  the M0-frozen alias, scalar annotation/manifest, and static/shared provider
  forms needed by this slice; bind namespace and provider plan atomically.
- [x] Add `ForeignCall` IR distinct from internal `LoweredRoutineId` calls.
- [x] Require LINC's checked analysis to resolve every imported symbol to
  exactly one target-compatible provider and ordered link role before
  lowering/backend execution; FOL verifies and carries that result but does not
  run another resolver.
- [x] Compile GERC's typed unsafe extern module as the only raw import layer;
  FOL-generated safe adapters own language policy, validation, and capability
  checks without re-emitting the extern declaration.
- [x] Enforce foreign effects against `core`/`memo`/effective `std` without
  implicit upgrades.
- [x] Implement the Section 4.13 imported-error subset: explicitly infallible
  direct results and explicit integer-status/typed-out mappings into ordinary
  or recoverable FOL results. Never reuse the FOL-export `fol_status_t`
  convention implicitly.
- [x] Reject unannotated error conventions, ambient `errno`/last-error,
  undocumented sentinels, unwind, and `longjmp` before the call becomes
  eligible.
- [x] Keep unknown/unsafe raw declarations uncallable.
- [x] Prove local exact-file, dependency-provided archive, dynamic library,
  system library, and target-specific missing-provider diagnostics. Local
  exact-file and dynamic library are proven (`test/v4_c_versioned.rs`, the
  jansson and math lanes); a dependency-provided archive links and runs, a
  provider declared for another target reports F2010, and a wrong-architecture
  archive is refused under F2004 (`test/v4_c_providers.rs`); a system library by
  name is a §22 non-goal (`V4_CLOSE.md` CL-D3).
- [~] Report missing symbol/library, wrong architecture/object format, duplicate
  provider, and link cycle before or with structured related-site diagnostics;
  do not expose a raw linker dump as the primary error. Every link-plan error is
  reported, each under its own code (F2001–F2010, `V4_CLOSE.md` C3); related
  source sites are not available because the build executor records no
  operation origins.

Landed for the nine checked items: `fol tool bind c` runs the pipeline once and
writes `interop/<alias>.folabi.json`; the compiler mounts that manifest as a
namespace (`fol-resolver/src/c_import.rs`), types it
(`fol-typecheck/src/c_import.rs`), lowers calls to `ForeignCall`, and emits
them against generated adapters (`fol-interop/src/adapter.rs`). Proven by
`make test-v4-c-import`, which builds a real `.a`, binds it, compiles a FOL
program, runs it, and checks all three outcomes -- infallible value, status
success, and status failure.

The two open items are the provider-form matrix and the structured link
diagnostics. Only the local static archive is proven today; the dependency,
dynamic, and system-library forms and their failure diagnostics are not.

The dynamic form has a specific, measured blocker worth writing down rather
than rediscovering. A `.so` carries a `DT_NEEDED` on `libc.so.6`, and FOL's
analysis policy is `ResolutionPolicy::ExactPathsOnly` with no toolchain search
paths -- deliberately, because section 4.13 disables ambient discovery. LINC
therefore refuses with `native provider "libc.so.6" was not found`, which is
correct behaviour for the policy it was given. Making the dynamic form work
needs *declared* library search paths on the import record, which is not a
policy relaxation and not discovery. The frozen record in section 4.15 has
`sysroot` and the include roots but no library search path, and adding one is
an M0-table change. M8's third task already owns completing that record for
bounded general header intake, so the dynamic and system-library forms land
there rather than being forced here.

Real consumer tests:

- FOL calls a checked C scalar library in static and shared form
- FOL observes success and provider-defined failure from an annotated C
  status/out routine as the correct typed result, without reading the success
  out value on failure
- the same status/out routine without a complete error mapping remains
  uncallable; errno/unwind/longjmp declarations reject
- multi-level native static dependency order works
- a dependency package exports a real native artifact and interface
- `core` accepts a declared core-safe scalar call but rejects allocation/hosted
  effects
- `memo` and explicit bundled `std` gates behave independently of linking
- wrong target, wrong format, missing symbol, duplicate provider, and unsafe
  declaration fail at the earliest owned stage

Verification:

- `make test`
- `make test-native`
- `make test-v4-c`
- `make abi-check`
- `make test-v4-c-platform`
- `make test-v4-c-roundtrip`
- `make test-v4-c-release`

**STOP:** an imported function cannot ship if its provider path, target,
provenance, effect, calling convention, error mapping, unwind behavior, or
safety contract is unknown.


# 12. M7 — Records, Entries, Errors, Views, Buffers, and Handles

> **Specified by `plan/FINISHED/V4_LINEAR_RESOURCES.md` (decided 2026-08-22).** Section
> 12.4 must not release a handle through a `fin` finalizer: a C release can
> fail and finalization has no caller to report to. Handles are linear —
> consumed exactly once by an explicit fallible release, with `[fin]handle` as
> the explicit discard-the-failure consumer. This milestone grows by that
> design; the sub-slices below are necessary but no longer sufficient.

This milestone is a sequence of independently gated sub-slices. Land them in
the listed order; omit a later slice rather than weakening an earlier contract.

## 12.1 POD records

- [x] Project only named ABI-safe records into canonical C ABI structs and
  matching private backend representations.
- [x] Preserve source field order; compute and record target size/alignment/
  offset/padding.
- [x] Generate C `_Static_assert` and private backend Rust const/layout probes.
- [x] Reject recursion by value, hidden runtime fields, packing, and unsupported
  nested types.

Gate: C compiler measurements and private backend layout probes agree for the
certified target.

Starting state, measured before beginning: `fol-lower/src/abi.rs` projects
every record as `CandidateType::Record { fields: Vec::new() }` -- the fields
are not populated at all, so no record has ever crossed the boundary.

Declaration order is *not* the blocker, contrary to a first reading of
`LoweredType::Record`, which does hold its fields in an alphabetical
`BTreeMap`. That map is the record's structural *type identity*; the ordered
field list already exists separately as `LoweredTypeDecl`'s
`LoweredTypeDeclKind::Record { fields: Vec<LoweredFieldLayout> }`, built from
the typed program's `record_layout` in source order, with a comment in
`fol-lower/src/decls/type_decls.rs` recording the alphabetical bug that made
someone add it. So the ordered source of truth is the type *declaration*, and
the projection must read it there rather than from the interned type.

That distinction matters beyond this slice: two records with the same fields in
different orders are the same interned type and different C structs, so the ABI
layer can never take field order from a `LoweredType`.

Landed. `examples/v4_c_record` declares `Point { zulu; alpha; mike }` --
deliberately not alphabetical -- and the generated header emits that order.
`fol-abi/src/layout.rs` computes size, alignment, and every offset from the
System V rules, and the header asserts them with `_Static_assert`, so the C
compiler recomputes and refuses to compile on any disagreement. Proven by
`a_record_crosses_as_a_c_struct_whose_layout_c_agrees_with`, which compiles a
C consumer against the installed prefix and runs it. The asserts were
negative-controlled: changing one offset to a wrong value makes gcc fail with
"FOL and C disagree on fol_point_t.alpha", so they bind rather than decorate.

One unrelated defect was found and fixed on the way: the runtime implemented
`FolEchoFormat` only for `i64`/`f64`, and a record's echo rendering is
generated for its *declaration*. So `rec = { value: int[32] }` failed to
compile in generated Rust with no echo anywhere in the program -- a plain
language bug with no ABI involvement, confirmed on a package that exports
nothing.

## 12.2 Entries and recoverable errors

- [x] Use a fixed explicit tag type and stable numeric discriminants. The
  header declares the tag member at the model's `IntWidth` with a
  `_Static_assert` on its size, and the Rust wrapper uses the same width
  (`V4_CLOSE.md` C3); discriminants are explicit per M12.
- [x] Use a generated payload union only for projectable payloads.
- [x] Keep the universal status value separate from user error payload/tag.
- [x] Reject unknown tags before constructing an internal entry.

Gate: declaration reorder does not silently renumber tags; an intentional tag
change is an ABI break.

**Blocked on a language feature, and the gate is what blocks it.** FOL has no
syntax for an explicit ABI discriminant. A variant is written
`con NAME: int = 7` or `var NAME: T = v`, and the parser records both the same
way -- the value is the variant's *default payload*, not a tag. The enum-shaped
case makes it look like a tag, and `Severity.RETRY` really does evaluate to 7,
but `var Ok: int = 1` beside `var Err: str = "broken"` shows what it is: taking
the default as a tag gives both variants the tag 1.

This was found the hard way, and the finding is worth keeping. The projection
first shipped positional tags, and a probe compared the two sides directly:
FOL evaluated `Severity.RETRY` as **7** while the generated header declared
`FOL_SEVERITY_RETRY = 1`. One entry, two different tags, depending on which
side of the boundary you stood on -- a C consumer matching the header's
constant would never match a value FOL produced. Reusing the default as the
discriminant was then tried and reverted, because the collision above is real.

So entries are refused at the boundary with the reason
(`AbiRejection::UnstableEntryTag`), which is what the gate's second clause
requires: a tag that cannot be promised is not shipped. The other three items
landed -- the payload union, tag-only variants, and the inbound unknown-tag
rejection are implemented in `fol-backend/src/abi/{header,wrapper}.rs` and
exercised by the code path, and the universal `fol_status_t` was already
separate from any user tag.

Proven by `an_entry_without_explicit_tags_is_refused_with_its_reason` over
`examples/fail_v4_c_entry_error`. Unblocking this needs explicit tag syntax in
FOL, at which point the discriminant assignment in
`fol-typecheck/src/decls.rs` is the single place that reads it,
`fol-lower/src/abi.rs` stops reporting entries as untagged, and the fixture
becomes a positive one. Both sites carry a comment saying so.

## 12.3 Borrowed strings and slices

- [x] Validate null/zero-length combinations, alignment, `len * size` overflow,
  `isize` bounds, mutability, aliasing, and UTF-8 before constructing Rust views.
- [x] Limit default lifetime to the call; `may_retain_pointer` requires a
  different owned/handle projection and cannot use a borrowed view.
- [x] Forbid concurrent mutable aliases and callback retention.

Gate: null, zero-length, misaligned, overflow, invalid UTF-8, retained-view, and
mutability negatives pass under sanitizers.

Landed for `str`. `str` projects to `AbiType::BorrowedString`, rendered as
`fol_str_view_t {const uint8_t *ptr; size_t len;}`, and the wrapper refuses a
null pointer with a non-zero length, a length past `isize::MAX`, and bytes that
do not decode as UTF-8 -- each as `FOL_STATUS_INVALID_ARGUMENT` before any
slice is formed. Alignment needs no check because the element is `u8`, and
`len * size` cannot overflow for the same reason; the `isize` bound is checked
anyway, since it is the one a future slice projection will need.

Two of the three items are closed by what the type *is* rather than by a rule.
The view is `const uint8_t *`: there is no mutable view to alias, so "forbid
concurrent mutable aliases" has nothing to permit. And FOL copies into its
owning `FolStr` during the call, so there is no view left to retain -- callback
retention is 12.5's problem because that is where a pointer could outlive its
frame at all.

Outbound stays refused: `verify_type_at` rejects a borrowed view in result or
error position as `borrowed-view-outlives-call`, and says that lending into a
call is the supported direction.

Slices (`vec[T]`, `arr[T,N]`) are **not** projected by this slice. They were
left out rather than half-built: `FolVec` is `Vec<T>` and `FolArr` is a Rust
array, so an inbound slice would have to copy element by element and an
outbound one raises the same who-frees-it question as an outbound `str`. Both
belong with 12.4's owned buffers. A container in an exported signature is
still refused with its existing reason.

Verified by `examples/v4_c_string_view` (checked-in `consumer.c` covering
accepted, empty, refused, unaligned, and null-out-pointer cases), by
`borrowed_text_crosses_inbound_and_bad_views_are_refused` in `test/v4_c_export.rs`,
and by `the_borrowed_string_surface_is_clean_under_sanitizers`, which frees
every lent buffer the moment its call returns so a retained pointer would
surface as a use-after-free.

Scope note, measured before starting: FOL's `str` lowers to
`FolStr(String)` -- an *owning* Rust string, not a view. That makes the
inbound direction tractable and the outbound direction a different problem:

- **Inbound** (`str` as a parameter) is a real borrowed view. C hands over
  `{const uint8_t *ptr; size_t len;}`, the wrapper validates it, and FOL
  **copies** into its owning `FolStr`. "Limit default lifetime to the call"
  then holds by construction rather than by rule: FOL never retains the
  caller's pointer, so there is no view to retain and no escape to forbid.
- **Outbound** (`str` as a result) is not a borrowed view at all. Handing C a
  pointer into FOL's own string raises who-frees-it, which is the owned-buffer
  contract in 12.4 -- not this slice. A `str` return stays refused until then.

That split is why this slice can land while 12.4 has not: the half that needs
linear resources is the half being left out, and it is being left out
explicitly rather than half-built.

## 12.4 Owned buffers and opaque handles

Handles are linear, per `plan/FINISHED/V4_LINEAR_RESOURCES.md`. The first four items
below are the linear-resource design that decision requires; the rest is the
existing provider and buffer work, which it does not change.

- [x] Add the linear capability (`lin`): a type whose
  values must be consumed exactly once on every path.
- [x] Prove consumption across every exit — fall-through, early `return`, loop
  `break`, and each `when` arm — and reject a scope that reaches its end still
  holding one.
- [x] Reject `report` from a scope holding an unreleased linear resource. The
  diagnostic must name the resource and point at its acquisition, or the rule
  reads as arbitrary.
- [x] Accept `[fin]handle` as an explicit discard-the-failure consumer that
  satisfies the obligation, and keep it greppable as the audit surface for
  ignored release failures.

The spelling is confirmed as `lin`, now one of the seven capability standards.
The flow analysis is `fol-typecheck/src/linear_analysis.rs`, modelled on the
channel endpoint lifecycle walk: a structured abstract interpretation over
statement lists that returns the fall-through state or `None` when every path
diverges.

Three rules were added beyond the four items, each because the analysis had a
hole without it:

- **A type holding a `lin` field must itself claim `lin`.** Otherwise an
  ordinary record hides the handle and the obligation vanishes when the field is
  assigned. Checked at declaration, for every type, including one declaring no
  contracts at all.
- **A call whose linear result nobody binds is refused.** FOL has no must-use
  rule to lean on, so a discarded `acquire()` would leak before the walk had
  anything to track. Covers direct, qualified, and method calls.
- **`dfr`/`edf` may not consume one.** Those blocks run at scope exit with no
  caller for a failed release, which is the shape `lin` exists to rule out.

`lin` and `fin` **do** coexist, which the record assumed without saying: `[fin]`
is the discard consumer, and it needs a finalizer to run. `lin` without `fin`
is legal and simply has no `[fin]` form, which is refused with that reason
rather than as a lowering failure. What keeps the finalizer from becoming the
silent default is linearity itself — there is no path on which the value goes
unconsumed. `lin` with `copy` or `clone` is refused: a duplicate would owe a
release nothing tracks.

Several rules turned out to be already enforced, with better messages than a new
check would have produced — releasing twice, releasing inside a loop, and
capturing into a closure are all caught by the existing ownership checker, which
points at the first move. The analysis does not duplicate them.

Verified by `examples/v4_linear_handle` (both consumers, printing `3 0 1`) and
three `examples/fail_v4_linear_*` packages, run by `make test-v4-linear`.
- [x] Record ownership direction and exact generated/imported destroy symbol.
- [x] Give every allocator/provider domain a stable identity checked by the
  destroy adapter.
- [x] Generate FOL-owned C destroy wrappers and honor imported C destroy pairs,
  with the release typed fallible (`pro (T)close(): non / E`) rather than as a
  `fin` finalizer.
- [x] Validate capacity/length/domain before reconstructing owned buffers.
  Shipped in `V4_CONTINUE.md` M13: `test/v4_c_buffer.rs` refuses a bad
  capacity and a null buffer, and checks domains; FOL copies the buffer and
  releases it rather than adopting it.

The first two are landed in the model layer. The annotation overlay gained a
`[handle.<Name>]` table with a required `destroy` symbol, and a per-routine
`handle` / `handle_role` pair whose role is `produces`, `borrows`, or
`consumes`. Ownership direction is that role: it is per-routine rather than
per-type because a C pointer to an incomplete type says nothing about
ownership -- the same `sqlite3 *` is produced by one call, lent to many, and
released by one.

Domain identity is nominal, and that is what makes it checkable. A handle is
`AbiType::OpaqueHandle { name }`, so a handle from one provider is a different
type from one produced by another and cannot reach the wrong destroy at all.
The overlay refuses four ways for that identity to be incoherent: a domain
whose destroy is not a selected routine, a destroy that does not declare itself
the consumer, a second consumer of one domain, and a routine naming a domain no
table declares. `ImportedInterface::destroy_for` resolves the release through
the routines rather than storing it beside them, so an interface cannot name a
release it does not carry.

The handle fact is part of the **interface** fingerprint, not the provenance:
changing a routine from borrowing to consuming changes who owes the release, so
every caller must be recompiled against it.

The imported destroy pairs are landed end to end. A C header declaring
`struct widget;` with no definition, plus an overlay naming the three roles,
now produces a FOL type `alias::Widget` that claims `lin` — and
`examples/v4_c_opaque_handle` creates one, lends it to C, reads a value back
through it, and releases it, running under `make test-v4-c-handle`.

The layers, each because the one above it needed something the one below did
not yet have:

- `fol-runtime`: `FolHandle`, a `repr(transparent)` address with no `Clone`,
  no `Copy`, and no `Drop`. `into_raw` takes `self`, so the address cannot be
  obtained without giving up the handle. Its `Default` is null and exists only
  as the residue `std::mem::take` leaves in a moved-from slot.
- `fol-typecheck`: `CheckedType::ForeignHandle { alias, domain }`, linear
  **structurally** rather than by a recorded claim — it is interned in three
  separate places, and a registry any one of them forgot would silently drop
  the release obligation.
- `fol-resolver`: a `SymbolKind::Type` per domain in the import's namespace, so
  `alias::Widget` is writable in type position.
- `fol-lower`: `LoweredType::ForeignHandle`, move-only in `moves_on_transfer`,
  which is what makes the backend emit a move rather than the `.clone()` it
  emits for clone-safe types.
- `fol-interop`: a handle crosses the adapter as `*mut c_void` and reaches the
  provider through `as *mut _`, so this crate never names the opaque struct
  GERC projects. GERC emits an opaque C record as
  `#[repr(C)] struct N { _private: [u8; 0] }` and a pointer to it as `*mut N` —
  read out of the pinned revision rather than guessed.

Two things had to change beyond the handle itself. A statement-position call to
an imported routine was not routed to the foreign path at all, so a
void-returning destroy failed lowering with a message about IR; and
`lower_foreign_call` required a result type, which a `void` provider has none
of. Both are the same underlying gap: M6 only ever imported routines whose
result was read.

Domain identity needs no runtime tag, which is the part worth stating plainly:
a handle from one provider is a *different FOL type* from one produced by
another, so it cannot reach the wrong destroy. The check is the type.

Four `examples/fail_v4_c_handle_*` packages cover the misuses C would compile
and then fail on at run time — a leak, a double free, a use after free, and a
duplication — each refused with its own reason.

The remaining item was owned **buffers** (pointer plus length, reconstructed
with a validated capacity), which is a different shape from a handle: a handle
is opaque and a buffer is read through. It shipped in `V4_CONTINUE.md` M13.

Gate: create/use/destroy, early-error cleanup, wrong destroyer, double destroy,
use-after-destroy, missing destroy, and borrowed destroy tests pass. ASan/UBSan
must be clean on the mandatory host lane.

## 12.5 Synchronous callbacks

- [x] Canonical shape is function pointer plus opaque context and optional
  context destroyer.
- [x] V4 callbacks are synchronous, non-retained, same-thread, non-concurrent,
  and non-reentrant unless a fixture explicitly proves a narrower safe case.
- [x] Generated trampolines validate context and contain panic.
- [x] The callback cannot be invoked after the foreign call returns or after
  context destruction.

Gate: success, foreign error, callback panic, attempted retention, double
destroy, reentry, and cross-thread negatives pass.

Landed, with one item honestly open. `examples/v4_c_callback` imports

```c
int tally_range(int upto,
                int (*step)(void *context, int accumulator, int value),
                void *context);
```

and calls it with a FOL closure. C invokes that closure four times and the
accumulated 10 comes back, which is the only evidence that matters: a missing
callback cannot produce it.

The overlay states the pairing, because C cannot:

```toml
[routine.tally_range]
callback = "step"
callback_context = "context"
```

Neither position is a FOL parameter. FOL passes a closure and fills the context
itself with that closure's address, so a caller cannot get the pairing wrong.
A generated **trampoline** bridges the two: a monomorphic `extern "C"` shim,
nested inside the one call site so two calls cannot collide, that recovers the
closure from the context and calls it. It is emitted by the backend rather than
the adapter because only the backend knows the closure's Rust type.

**Two shapes are imported.** The function pointer hands the context back as its
first parameter or its last -- the parameter whose type is the context
argument's own type, not merely any pointer (B50 in `V4_GAPS.md`). A context
anywhere else is refused at bind time, with a diagnostic naming the shapes that
*are* imported -- `examples/fail_v4_c_callback_shape` -- because guessing wrong
hands the closure the wrong arguments.

Two rules are enforced in the trampoline rather than documented:

- **The context is validated.** A null one means the callback was invoked
  outside the call that lent the closure.
- **A fault is contained.** Unwinding out of `extern "C"` is undefined, and a
  callback has no status channel, so `rt::callback_panicked` names the symbol
  and aborts. `examples/fail_v4_c_callback_panic` proves it: the process ends
  on SIGABRT with the reason, rather than returning a value nobody computed.

Invocation outside the call is now refused, which this milestone first recorded
as needing "a generation counter in the context and a provider-side destroyer".
It needed neither. The closure reaches the trampoline through a thread-local
slot that is live for exactly the duration of the call; an invocation from
outside that window finds it empty, and one from another thread finds a slot
that was never filled. The context pointer is still the closure's address so a
provider that logs or compares it sees something meaningful, and it is simply
never dereferenced -- which is what removes the hazard, since dereferencing a
returned call's stack local is what used to read reused memory and usually
appear to work.

The slot is saved and restored rather than cleared, so a FOL closure that calls
back into the same foreign routine does not strand the outer call.

Still permitted, deliberately: **reentry**. A provider may invoke the callback
again from inside the same call, which is the ordinary case and is not
distinguishable at the boundary from the reentry this item would want to
reject. And cross-thread refusal follows from the slot being thread-local
rather than from a test of its own.

Verified by `make test-v4-c-callback`.

**A pre-existing defect found and fixed on the way**, unrelated to callbacks:
an anonymous routine with narrow-width declared parameters
(`fun(a: int[32]): int[32]`) lowered its *signature* at the default width while
its *body* used the declared width, so the emitted Rust did not compile.
`resolve_fol_type_to_lowered` was discarding the width from every `int`, `flt`,
and `chr` annotation. It now reads the declared width through
`TypeTable::find`, which looks an already-interned type up rather than
interning one nothing was checked against.

**A second pre-existing defect found and NOT fixed**: integer division at a
narrow width does not compile, because `rt::div_int` is `i64`-only and the
backend passes narrow operands to it. Reproduced with
`return a / (v - v);` in an `int[32]` closure. It needs a width-aware division
helper and is out of this slice's scope; it is recorded here rather than
half-fixed.

Primary examples:

- `examples/v4_c_record/`
- `examples/v4_c_entry_error/`
- `examples/v4_c_string_view/`
- `examples/v4_c_owned_buffer/`
- `examples/v4_c_opaque_handle/`
- `examples/v4_c_callback/`
- matching `examples/fail_v4_*` packages

Verification after every sub-slice:

- `make test`
- `make test-v4-c`
- `make abi-check`
- `make test-v4-c-platform`
- `make test-v4-c-roundtrip`
- `make test-v4-c-release`
- required sanitizer target for pointer/resource slices
- `make tree-test` and LSP inventory tests when the source/build surface changes

**STOP:** no sub-slice ships with an undocumented validity invariant, ownership
transition, lifetime, thread rule, panic path, or layout assumption.


# 13. M8 — Bounded C Header Import

Goal: turn real headers into the same verified import model without making the
compiler a C preprocessor/parser.

Primary files:

- `lang/tooling/fol-interop/` as the sole PARC/LINC/GERC orchestrator
- a thin CLI route under `lang/tooling/fol-frontend/src/cli/`
- `lang/compiler/fol-package/src/`
- `lang/compiler/fol-lower/src/abi.rs`
- `lang/execution/fol-build/src/` build-record semantic registry
- `flake.nix`
- header fixtures under `test/ffi/headers/`

Tasks:

- [x] Consume the exact PARC revision and its normal `scan_headers` production
  API; FOL must not invoke libclang, parse a Clang AST, or add another header
  frontend.

Landed with M6 and audited here: the three siblings are pinned by 40-character
revision in `fol-interop/Cargo.toml`, `build.rs` reads the resolved revisions
back out of `Cargo.lock`, and `tools/verify-interop-lock.sh` rejects a path
dependency or a `[patch]` on any of them. `parc::scan::scan_headers` is the
only entry point, and no crate in the tree depends on libclang or bindgen.
- [~] Construct one explicit PARC `TargetSpec` with the locked compiler
  identity, supported C standard, sysroot, include roots, defines, environment
  policy, and bounded preprocessing policy.

The C standard was hardcoded to C17 while the M0-frozen `dialect` field was
parsed, stored on the build graph, and read by nothing -- a declared dialect
was silently ignored. It now reaches PARC's target, with an unrecognized
spelling refused by name rather than falling back to C17.

Include roots, system include roots, defines, and the sysroot now reach the
scan through an explicit `HeaderSearch` (they were declared and ignored too),
canonicalized with quoted-include roots required to resolve inside the package.

Still open: the sysroot reaches `ScanConfig` but not the `TargetSpec`, whose
`sysroot` stays `None`, and a compiler with a non-empty sysroot of its own is
refused outright. So an external sysroot is honoured for finding headers but is
not part of the target's identity.
- [~] Complete the same `artifact.add_c_import` record with the M0-frozen
  multiple-header/provider ordering, include/define/sysroot/toolchain, and
  reproducibility fields needed by bounded general header intake; do not add a
  second build method or handwritten source declaration route.

`library_paths` is added to the frozen record and to `tool bind c` as
`--library-path`, which Section 11 named as what the dynamic and system-library
provider forms were waiting on. The freeze test caught the record change, which
is what it is for.

**It cannot be honoured, and the reason is not FOL's.** Section 11 recorded the
blocker as "declared library search paths on the import record, which is not a
policy relaxation and not discovery". Measured against the pinned LINC, that is
wrong in a way worth correcting rather than leaving:

- `ResolverConfiguration::toolchain_search_paths` -- the obvious slot -- is
  read only under `ToolchainSearch`, the ambient-discovery policy FOL refuses.
  Putting declared paths there does nothing.
- The right channel is `NativeInput::SearchNative` under `HermeticSearch`,
  which is explicitly "name lookup limited to explicitly supplied search
  paths" -- hermetic, not ambient.
- But `validate_certification_request` requires `ExactPathsOnly`, so a
  hermetic-search analysis cannot be *certified* at all; and exact-path
  resolution separately rejects a search path as an input, so the paths cannot
  even be passed.

So the dynamic form needs a LINC certification profile that accepts hermetic
search. Until then FOL validates the declared paths and refuses them with a
diagnostic naming that reason, rather than surfacing LINC's internal policy
error or silently ignoring a field the build program set.

Still open: multiple headers and providers per import, and the reproducibility
fields. One import per artifact remains a hard rejection.
- [x] Add `fol tool bind c` with human/plain/JSON output and deterministic
  target-specific manifest generation over the typed sibling pipeline.

Landed with M6; the command takes every input explicitly and discovers nothing
from the environment. It gained `--include-root`, `--system-include-root`,
`--define`, `--sysroot`, and `--dialect` here, which is what makes it usable on
a header that needs more than its own directory.
- [~] Complete the explicit C-import annotation format for ownership,
  pointer/length pairing, direction, nullability, effect, escape, destructor
  pairs, imported error convention/mapping, unwind prohibition, and callable
  selection.

Callable selection, error convention and mapping, effects, destructor pairing
through handle domains, and the unwind/`longjmp`/`errno` prohibition all landed
with M6 and M7.

**Nullability, ownership, and escape** are now declarable per parameter, where
they were hardcoded to non-null/borrowed/call-scoped for every pointer with no
way to say otherwise:

```toml
nullable = ["maybe"]
transferred = ["owned"]
retained = ["kept", "owned"]
```

Each key names the parameters it applies to, so one routine states all of its
pointer contracts without a table per parameter, and a parameter may carry more
than one. Undeclared still means the conservative reading -- C says none of
this, and guessing the permissive answer is how a borrowed pointer becomes a
use-after-free. Verified through the whole path: an overlay saying `nullable`
and `retained` produces exactly those facts in the written manifest.

Still open: **pointer/length pairing**. `AbiType::BorrowedSlice` exists in the
model and no overlay key produces one on the import path, so a
`(const uint8_t *, size_t)` pair still imports as two unrelated parameters.
Direction is inferred from pointee constness rather than declared.
- [x] Canonicalize include roots and reject traversal/symlink escape; record
  header, annotation, toolchain, target, and relevant sysroot identities in the
  build fingerprint.

`canonical_include_root` canonicalizes before the containment check, so `..`
and a symlink are both caught rather than only a literal prefix mismatch.
Angled-include roots are deliberately exempt: an SDK legitimately lives outside
the package. Both are pinned by tests in `fol-interop/src/source.rs`.

The fingerprint half was the gap. `ImportProvenance` recorded header, provider,
and annotation *paths* and no content at all, so nothing in the manifest could
tell whether those files still said what they said at bind time. It now records
content digests for the header and the overlay, plus the target, the dialect,
the include roots, the system include roots, the defines, and the sysroot --
everything that changes what the scan produces.
- [~] Translate only the supported subset from Section 4.13.

Scalars -- now including through `typedef` chains -- pointers and
out-parameters, opaque handles, and the one callback shape are implemented.

Non-packed POD structs and target-resolved enums do not import. This is a
feature slice rather than a missing check, and worth stating at its real size
so it is not mistaken for a small gap. What exists already: GERC hands over
`RustRecord` with per-field offsets, sizes, packing, and support status, which
is everything the projection needs, and `AbiType::Record` is already in the
model and already serializes. What does not exist is everything after that
point:

- `project_imported_interface` refuses `RustTypeKind::Named` rather than
  resolving it to a record and checking the shape Section 4.13 admits --
  `struct` only, natural `repr(C)` layout, byte-aligned fields, no self-
  reference by value.
- `fol-typecheck/src/c_import.rs` maps scalars and `void` and nothing else. A
  record needs a *nominal* FOL type synthesized with its fields, mounted in the
  import namespace the way `OpaqueHandle` mounts a name -- but a handle is
  opaque, so mounting it needs no field structure, no construction form, and no
  field access.
- The adapter and backend then have to marshal it by value, and the layout FOL
  believes has to be the layout the provider was compiled with.

A partial version is worse than none: it would produce a manifest describing a
record that then fails somewhere in the middle of the pipeline with an internal
error. The handle slice is the right size comparison for what this costs.

The compile path used to scan the *whole* header with no selection even when an
overlay named one, so a header that bound cleanly failed to build if it
contained any unsupported declaration anywhere -- Section 4.13's rule that
unsupported declarations may remain in the header held only for `bind c`. The
build now selects the same closure the bind did, proven by
`an_unselected_unsupported_declaration_does_not_break_the_build`, which fails
without the fix.
- [~] Emit structured diagnostics with header source ranges and exact unsupported
  construct names.

A rejection on the selection path now carries PARC's stable code, its own
words, and a `header.h:line:column` origin per declaration, instead of the bare
name it used to keep. The whole rejection lists every offending declaration
rather than a count, so an author is not sent back to the header to guess which
part of it was the problem.

Being exact about how much this buys: **the selection path is rarely the one
that fires.** PARC's scanner marks most real constructs supported, and the
refusal for a variadic, a `_Complex`, a `long double`, or a bitfield comes from
LINC's profile check further down -- which names the construct precisely
("variadic and unprototyped functions are outside the certified profile",
"complex values are outside the initial SysV64 surface") but carries no source
range, because it is a statement about a type rather than about a declaration.
Mapping those back to a header range is what remains.
- [x] Detect stale generated interfaces when headers/annotations/toolchain/
  target change.

`verify_against` existed and was called from nowhere outside its own tests, and
it needs a fresh bind to compare against -- too expensive for every compile. So
the only staleness anything actually caught was a hand-edited manifest, via the
manifest's own recorded-versus-recomputed fingerprints. Editing the header left
the checked-in interface in force and callers compiled against a surface the
header no longer had.

`stale_input` compares the recorded digests against the files on disk, which
costs two reads, and `load_c_import_interfaces` calls it on every compile. The
refusal names what went stale and the command that fixes it.
`editing_the_header_after_binding_is_refused_at_compile_time` also re-binds at
the end, so the check is a staleness check and not a permanent wedge.
- [x] Make build-record completion offer only fields/values owned by the shared
  semantic registry.

`canonical_artifact_config_shapes` owned `CImportConfig` and every artifact
config, and completion never consulted it: the only record that completed was a
git dependency, behind a hardcoded `prefix.contains("add_dep(") &&
prefix.contains("\"git")` test. Typing `add_c_import({` offered nothing.

`config_field_completions` maps a method to its registered shape and reads the
fields from the same registry the executor validates against, so a field the
executor would reject is never offered and a required one is never missing --
required-ness comes from the registry too, not from the completion's own idea
of it. The innermost unclosed call decides the shape, and a call that has
already closed is not completed into.
- [x] Keep unsupported functions absent/unusable rather than approximating
  their types.

A declaration the overlay does not name is never mounted, an overlay entry with
no declaration is a rejection, and an unsupported, variadic, or
non-C-convention declaration is refused by name. Nothing approximates. The
caveat that made "this function is unusable" into "this header is unusable" was
the compile-path scan, fixed above.

Tests:

- deterministic import of scalar, POD record, opaque handle, and annotated
  slice headers
- annotated integer-status plus typed-out header maps provider success/failure
  to the exact ordinary/recoverable FOL result
- same header for two targets yields distinct target manifests where required
- unsupported macro API, varargs, bitfield, packed, flexible array, union, C++,
  unknown calling convention, and unsafe pointer contract each reject clearly
- changed header/annotation invalidates stale output
- missing error mapping, ambient `errno`, unwind, and `longjmp` reject rather
  than acquiring guessed semantics
- include path traversal/symlink escape rejects
- generated import is consumed by the M6 real FOL caller

Verification:

- `make test`
- `make test-v4-c`
- `make test-v4-bind-c`
- `make test-interop`
- `make interop-locked`
- `make abi-check`
- `make test-v4-c-platform`
- `make test-v4-c-roundtrip`
- `make test-v4-c-release`
- `make docs TYPE=mdbook`

**STOP:** header import cannot be called complete if it depends on the host
target implicitly, accepts unsupported declarations approximately, or lacks
explicit ownership/effect annotations for pointer/resource APIs.


# 14. M9 — C ABI Compatibility, Tooling, Platform, and Release Closure

Goal: close every cross-cutting surface and prove release artifacts, not only
developer-tree builds.

Primary proof fixtures:

- `examples/v4_c_installed_static/`
- `examples/v4_c_installed_shared/`
- `examples/v4_c_roundtrip_fol/`
- release/archive fixtures under `test/ffi/release/`
- `test/integration_tests/integration_v4_c_release.rs`

Tasks:

- [x] Add `fol tool abi inspect` and `fol tool abi check` (or the single exact
  M0-frozen spelling) backed by the canonical manifest implementation.
- [x] Compare checked-in ABI baselines; distinguish compatible additions,
  breaking changes, target mismatch, and build-only fingerprint changes.

Both commands read written manifests and nothing else — no package root, no
compilation — because an installed prefix and an extracted release archive are
exactly where a consumer needs to ask what a library's C surface is, and neither
has a source tree.

Reading required writing `AbiManifest::parse`, which did not exist: the export
manifest had a canonical writer and no reader at all. It is a true inverse,
proven by a round-trip test over every shape (scalars, a record with unsorted
field names, an entry with explicit discriminants, a borrowed string, an opaque
handle, and a pointer carrying all four contracts) that asserts both
fingerprints and the canonical text survive. `parse` recomputes both recorded
fingerprints and refuses a document whose body no longer hashes to what it
records — which is what makes a checked-in baseline evidence rather than a note
someone edited.

`AbiCompatibility` gained `TargetMismatch`. It was previously folded into
`Breaking`, which is misleading: nothing about the source changed, so a reader
would go looking for a change that is not there. `--allow-breaking` accepts a
break and never a mismatch, because that flag says "this break is intended" and
a mismatch is not a break to intend. A build-only change reports as unchanged
*and says the build fingerprint moved*, so a compiler upgrade does not read as
an ABI event.

The verdict leads the payload rather than living only in the summary: a payload
replaces the status envelope in human and plain modes, so a summary-only verdict
was visible in JSON and invisible in a terminal. All three modes now carry it.

Verified by `abi_inspect_reads_an_installed_manifest`,
`abi_check_distinguishes_every_outcome` (four verdicts, from manifests two real
builds produced), and `abi_check_refuses_a_hand_edited_manifest`, all in
`test/v4_c_export.rs`.
- [x] Inspect actual symbols with target-appropriate LLVM/platform tools and
  compare against the allowlist.

`the_built_symbol_set_matches_the_allowlist_exactly` in `test/v4_c_export.rs`
reads the static archive's symbol table with `nm`;
`the_shared_library_exports_exactly_the_allowlist` in `test/v4_c_platform.rs`
reads the shared library's *dynamic* table with `nm -D`. Both are needed: an
archive's symbol table and a shared object's dynamic export set are decided by
different mechanisms, so agreement in one is not evidence about the other.
- [x] Verify SONAME/install-name/import-library/runtime lookup behavior without
  injecting a hidden default rpath.

The installed shared library had no `SONAME` at all. That is invisible in any
test that only checks a consumer's output, because the consumer runs fine on
the machine that built it: with no `SONAME`, GNU ld records whatever spelling
the consumer linked *through*, so linking by absolute path -- what a build
system resolving a full path does -- wrote
`NEEDED [/home/.../.fol/install/lib/libv4_c_export_scalar.so]` into the
consumer. That path does not exist on any other machine.

`NativeLinkPlan` now carries a `soname`, set by `resolve_link_plan` for shared
libraries only, rendered as `-Wl,-soname` plus `-Wl,<name>` as two separate
link arguments so a name is never split on a comma. It is the *installed* file
name, not the build-tree one, and it joins the plan fingerprint because it
changes the produced file. MachO gets `-install_name`; PE gets nothing, because
a DLL's identity is its file name and asking for a SONAME there would be an
error rather than a no-op.

FOL injects no rpath, which `no_plan_injects_an_rpath` asserts over a rendered
plan rather than over a linked file -- a C toolchain wrapper may add its own
runpath, and that is the wrapper's business, not something FOL can honestly
claim to control. Runtime lookup is proven the ordinary way instead:
`a_consumer_linked_by_absolute_path_records_the_soname` links through the full
path, asserts the recorded `NEEDED` entry is the bare SONAME with no `/` in it,
and runs the program through `LD_LIBRARY_PATH`.

Import libraries stay unverified: they are a PE concern and `x86_64-pc-windows-gnu`
is not a certified lane, so the PE arm is written and untested rather than
claimed.
- [x] Run two clean builds and compare manifest/header/export lists and all
  declared reproducible outputs.

`two_clean_builds_agree_on_header_manifest_and_fingerprint` in
`test/v4_c_export.rs` builds the same example twice in separate scratch trees
and compares the installed header, the manifest, and the `.symbols` export
list. The export list was the gap: a header and a manifest that agree while the
linker's allowlist drifts would ship a library exporting something the manifest
never described. It also asserts the list is *sorted*, so two builds cannot
match by luck of declaration order.
- [x] Test concurrent builds and cache isolation.

`concurrent_builds_do_not_share_cache_state` in `test/v4_c_platform.rs` builds
the same source in two trees on two threads at once and requires each to
produce its own complete prefix -- library, header, manifest, and allowlist.
FOL caches by content fingerprint, so a cache keyed too coarsely would let one
build satisfy the other and leave a prefix short a file.
- [x] Install matching static and shared FOL libraries into clean prefixes with
  only their declared headers, manifests, link metadata, and runtime roles.

`both_linkage_forms_install_only_their_declared_roles` asserts the prefix
contents by *equality*, not by presence. Presence is the easy half and it was
already covered; "only" is the half worth testing, because the build tree
sitting beside the prefix is full of generated Rust, Cargo manifests, and
intermediate objects, and an install step that copied a directory instead of
the declared roles would publish all of it. Both linkage forms are checked,
since they install different library roles through the same code.
- [x] Re-read each installed header with PARC, measure and validate each
  installed library with LINC, and run GERC as private independent projection
  evidence over those exact checked states.

This is what `fol tool bind c` does, and the round-trip lane points it at the
*installed* header and archive rather than at a hand-written fixture. The
evidence line the build prints carries the PARC source and target fingerprints,
the LINC analysis fingerprint, the GERC projection fingerprint, and the
provider artifact fingerprint, all over those exact files.
- [x] Normalize that installed C surface back into `fol-abi` and compare every
  symbol, calling convention, type, layout, status, ownership, destructor, and
  target fact with the original export `ResolvedAbiSurface`.

`the_measured_surface_matches_the_declared_export_surface` compares the two
written manifests: the export manifest is what FOL *says* it built, and the
import manifest is what the C toolchain *measured* from the installed artifacts
with no access to FOL's record. Nothing else in the suite can catch an export
manifest that describes a library which was not built that way, because every
other test reads one side or the other.

The two are related by the wrapper convention rather than being equal: an
exported `add_i32(int32, int32) -> int32` is a C
`fol_slice_add_i32(int32_t, int32_t, int32_t *out)` returning a status, so the
exported parameters must be the measured *in* parameters and the exported
result must be what the measured out-parameter points at. Nine routines are
correlated, including `bol` and `chr`, whose representation as `uint8_t` and
`uint32_t` the test pins explicitly rather than papering over -- that mapping
is an ABI decision, and a test that quietly accepted any width would not be
checking it. Confirmed to bite: changing the pinned `bol` representation fails
the lane by name.
- [x] Import one installed FOL library into a separate FOL package through the
  ordinary M8 C-import path and call it, proving there is no privileged
  FOL-to-FOL or repository-relative shortcut in the round trip.

`examples/v4_c_roundtrip_fol` imports `v4_c_export_scalar` from its *installed
prefix* -- the generated header and the installed archive, nothing else -- via
an ordinary `add_c_import` with an annotation overlay. It cannot carry a
checked-in manifest, because its provider is built rather than committed, so
`test/v4_c_roundtrip.rs` builds the library, stages the installed artifacts as
the consumer's native inputs, binds, builds, and runs.

Closing the loop found the defect that only a round trip could: **FOL could not
import its own generated header.** Every generated routine returns
`fol_status_t`, and a typedef reached `project_type` as `RustTypeKind::Named`,
which was refused as "a named aggregate". Since `int32_t` and every other
`stdint.h` name is also a typedef, this was not a niche problem -- it made most
real third-party headers unimportable too, and no existing test could see it
because the one import fixture was hand-written with plain `int`.

Typedefs now resolve to the type they name, following a chain (`fol_status_t`
is `int32_t` is `int`) with an iteration bound so a malformed projection cannot
spin. The manifest records the *measured* scalar, never the C spelling, which
`a_typedef_resolves_to_the_type_it_names` asserts by requiring the spellings to
be absent.
- [~] Compile, link, and run clean C11 consumers against the installed static
  and shared forms, exercising scalars, records, recoverable errors, views,
  owned handles, destroy paths, and the supported callback contract.

Every consumer is `-std=c11 -Wall -Wextra -Werror` against an installed prefix,
never the build tree. Scalars, records, recoverable errors, and borrowed string
views now run against **both** linkage forms: the static side in
`test/v4_c_export.rs`, the shared side in `test/v4_c_platform.rs`. Both are
needed because a static archive and a shared object publish their symbols by
different mechanisms, so a record export missing from the dynamic table would
pass every static test.

The shared consumers resolve the library through `LD_LIBRARY_PATH` and `-l`,
not an rpath, which is what the SONAME work above makes possible.

Not done, and not a testing gap but a feature one: **owned handles, destroy
paths, and callbacks exist only in the import direction.** FOL can receive an
opaque C handle and call a C callback; it cannot yet *export* either to a C
consumer, so there is nothing for a C11 consumer to exercise. This task cannot
close until the export side grows them.
- [x] Package release archives with headers, libraries, any platform-required
  import libraries, manifests, link interface, licenses, checksums, provenance,
  and SBOM. Assert that no public Cargo manifest, Rust source facade, GERC raw
  module, or other backend source appears.

`fol tool abi package --prefix <DIR> --out <ARCHIVE> [--license <PATH>]` stages
the published roots, adds `CHECKSUMS.sha256`, `PROVENANCE`, and `SBOM`, and
packs with `tar`. The target, ABI version, and both fingerprints come out of
the installed manifest rather than from the packaging command's own idea of
what was built, so the archive cannot describe something else.

Backend source is **refused, not filtered**. Filtering would let the command
succeed on a prefix that should never have existed and leave the next person to
discover it. `a_prefix_carrying_backend_source_is_refused` plants a `.rs` file
in `lib/` and requires the refusal to name it and to leave no archive behind.

Checksums required SHA-256, which the tree had no implementation of --
`fol_abi::digest` is FNV-64, right for comparing a value against one this same
code produced and wrong for something a stranger verifies. `fol-abi` may depend
only on `fol-types`, so it is written out in `sha256.rs` against the FIPS 180-4
known-answer vectors, including the million-`a` case and all three padding
boundaries. The real proof is external:
`the_published_checksums_verify_with_the_system_tool` runs `sha256sum -c`,
which is an independent implementation *and* an independent reading of the file
format, and asserts the line count so a file that verifies by listing nothing
cannot pass.

Import libraries remain out of scope: they are a PE concern and no Windows lane
is certified.
- [x] Extract each release archive in a clean directory and compile/link/run C
  static and shared consumers without repository-relative paths.

`a_c_consumer_builds_from_the_extracted_static_archive` and its shared
counterpart extract into a fresh directory and compile with exactly one include
path and one library, both inside the extraction directory. Nothing reaches
back into the repository or the build tree. The shared consumer resolves
through `-l` and `LD_LIBRARY_PATH`, which works because the archive's library
carries the SONAME set earlier in this milestone.
- [x] Make the certified `x86_64-unknown-linux-gnu` lane release-blocking and
  keep candidate/experimental compile lanes explicitly non-certifying.

The release workflow is a chain, not a set of independent jobs: `guard` (the
tag must agree with the workspace version) then `verify`, which *is* the
certified lane -- it calls `tests.yml`, which runs `make verify` with
`FOL_H7_REQUIRED=1` -- and only then `create_release` and `toolchain`. Nothing
publishes without the certified lane passing, and with skips now fatal it
cannot pass by checking less.

Non-certifying is enforced in code rather than by convention:
`is_certified_interop_target` admits exactly the two promoted triples, and
every other target is refused by name with the list of what is certified. The
release matrix builds toolchain binaries for aarch64 as well, which is a
toolchain build and makes no ABI certification claim.
- [x] Pin GitHub Actions and Rust/mdBook/tree-sitter/Clang/LLVM/C toolchain
  inputs rather than using mutable `latest` references.

Every action was already pinned by 40-character commit SHA, mdBook by exact
version, and Rust, the tree-sitter CLI, and the C toolchain all come from the
flake, which is the single toolchain source. The one mutable input left was the
runner image: `ubuntu-latest` moves between major releases under you, so it is
now `ubuntu-24.04` (and `ubuntu-24.04-arm`) in all four workflows.
- [x] Make CI invoke Makefile-owned validation targets instead of duplicating a
  weaker command set.

CI runs `make verify` and nothing else, so a lane added to the Makefile is
covered in CI the same day -- which is how `test-v4-c-platform` and
`test-v4-c-roundtrip` reached CI without touching a workflow.

What was weaker in CI than locally was not the command set but the *skipping*.
Every interop and inspection lane skips when its toolchain is absent, which is
right on a developer machine and wrong on the certified one: a silent skip is
indistinguishable from a pass, which is precisely what this milestone's STOP
rules out. CI now exports `FOL_H7_REQUIRED=1`, and the platform and round-trip
lanes honour it the way the older interop lanes already did, so a missing
`readelf`, `nm`, or C compiler fails the build instead of quietly reducing what
was checked. Verified locally by running all eight lanes with it set: zero
skips, all green.
- [x] Update README, architecture, docs, book, examples, and ABI-versioning
  guidance to present exactly the shipped matrix and remaining exclusions.

  **Was true at M9 and false from M10 onward.** Three documents went on
  describing the M9 boundary after M10-M13 moved it: the book's *What crosses*
  table still listed exported handles, exported callbacks, and imported
  aggregates as unsupported; `README.md` said handles and callbacks "cannot yet
  be exported to it"; `ARCHITECTURE.md` listed "exporting handles or callbacks
  to C, importing C structs and enums" as outside V4. All three now describe
  what ships, including the exclusions M16 added. The lesson is that this is
  not a one-time task: every milestone that moves the boundary re-falsifies it,
  and nothing was checking. Found by the M16 audit.

The book's interop chapter gained a **What crosses** section listing each shape
in each direction, and -- as prominently -- what is refused: exporting handles
or callbacks, importing named aggregates, variadics, bitfields, unions, packed
and flexible-array members, C++ linkage, pointer/length pairing. Its opening
and closing paragraphs both claimed the boundary "does not itself expose C
export, bounded header-import tooling"; both shipped, and both paragraphs said
otherwise.

ABI versioning had no documentation anywhere despite being implemented: the
chapter now covers `set_abi_version`, why there are two fingerprints (a new
compiler moves the build one and leaves the interface one alone, so a toolchain
upgrade is not an ABI event), the four `abi check` verdicts, why
`--allow-breaking` accepts a break and never a target mismatch, and what
`abi package` writes.

README gained a C interoperability section; `ARCHITECTURE.md`'s V4 entry said
"later interop/backend-boundary work" and now lists what landed and what did
not.

One thing checked rather than assumed: `x86_64-unknown-linux-musl` is listed as
certified, and it is not an overclaim -- `interop_h7.rs` runs the locked typed
pipeline on musl and on clang, `test-interop` hard-fails without
`FOL_H7_MUSL_CC`, and the flake supplies it.

Verification:

- all required targets in Section 16; each optional lane emits explicit run or
  skip evidence and cannot substitute for a required result
- clean archive consumer tests on the certified platform
- no unexpected export on any certified shared library
- no checked-in generated-file drift after verification

**STOP:** V4 cannot close with a skipped certified platform, an uncorrelated
export/import surface, a release archive that only works inside the repo, a
public backend-Rust artifact, mutable toolchain/action inputs, or documentation
whose support matrix is broader than CI evidence.


# 15. Cross-Cutting Tooling and Editor Work

This is not a late phase. Apply the relevant rows in the same commit as every
M0-M9 slice, then perform the full audit in M9.

## Diagnostics

- stable ABI/link/backend codes with a recognized family
- exact primary source/header/build location
- related sites for conflicting export, bad nested field, provider, target, or
  destructor
- structured note/help/suggestion and `fol code explain`
- human/plain/JSON parity
- external command stdout/stderr as secondary context, not the primary message

Primary file: `lang/compiler/fol-diagnostics/src/explain.rs`, plus each
producer's real construction sites.

## Formatter and tool commands

- formatter preserves exact external names, header paths, annotation records,
  raw pointer qualifiers, and ABI export/build records
- formatting remains idempotent and compiler-analyzable
- `fol tool parse`, `highlight`, and `symbols` execute the generated tree-sitter
  assets for every new syntax/build shape
- `fol tool bind c` and ABI inspect/check share normal output modes and stable
  diagnostics

## LSP

- hover shows the FOL identity and exact external C name, calling convention,
  target, ABI shape, ownership, nullability, effect/tier, and destructor pair
- definition/navigation reaches original FOL declaration, imported header range,
  or generated manifest origin as appropriate
- references distinguish internal FOL references from foreign export/import
  edges
- rename never silently changes an external symbol; external rename is rejected
  or requires an explicit ABI-breaking build-record edit
- document/workspace symbols include foreign imports/exports with distinct kinds
- semantic tokens cover foreign declarations/raw address tokens without adding
  editor-owned legality
- completion covers M0-frozen build records, target values, calling conventions,
  effect/ownership enums, provider roles, and generated foreign namespaces
- diagnostics include related multi-file/header/build sites and correct UTF-16
  positions
- code actions remain narrow/exact; do not claim broad ABI rewrites

Primary files:

- `lang/tooling/fol-editor/src/lsp/{analysis.rs,semantic.rs,completion_helpers.rs}`
- `lang/tooling/fol-editor/src/lsp/tests/`
- `lang/execution/fol-build/src/semantic.rs` (the compiler-owned build semantic
  registry re-exported through `fol-package`)

## Tree-sitter

- grammar matches the one chosen raw-pointer/export/import/build spelling
- highlights distinguish ABI/build keys, operators, type names, and external
  names without hardcoding semantic availability
- locals/symbol queries understand any new declaration node; if imports are
  manifest-synthesized and add no source node, explicitly test that no grammar
  change is needed
- every positive V4 `.fol`/`build.fol` parses with zero ERROR nodes
- deleted `cast` and `.de_alloc` surfaces do not remain silently accepted as
  shipped V4 features
- generated grammar/query assets and external corpus stay synchronized

Primary files:

- `lang/tooling/fol-editor/tree-sitter/src/grammar.json`
- `lang/tooling/fol-editor/queries/fol/{highlights,locals,symbols}.scm`
- `lang/tooling/fol-editor/src/tree_sitter.rs`
- `lang/tooling/fol-editor/tree-sitter/test/corpus/v4_*.txt`

Rule: an editor change may be "none" only when a test proves the compiler-backed
path already supplies the correct behavior.


# 16. Test, Make, CI, and Platform Matrix

## 16.1 Canonical inventories

Add one compiler/test-owned inventory in `test/v4_example_inventory.rs`, reused
by integration tests and `fol-editor` tests. Use names that cannot be confused
with V3 processor milestone suffixes:

- positive: `v4_c_*`, `v4_build_*`
- negative: `fail_v4_*`

Wire the file explicitly, mirroring the existing V3 inventory pattern: declare
it from `test/run_tests.rs`, consume it from the V4 integration modules, include
it from `lang/tooling/fol-editor/src/lsp/tests/mod.rs`, and include/reuse it in
the editor command tests in `lang/tooling/fol-editor/src/commands.rs`. A file
that is merely placed under `test/` but never compiled is not an inventory.

Inventory rows carry expected artifact/model/target, diagnostic code, message
fragment, related-site expectation, LSP expectation, tree-sitter corpus probe,
and whether a native toolchain is required.

Required positive groups:

- artifact/target/link foundation
- scalar C export and import
- annotated C provider status/out error mapping and rejection cases
- POD record and entry/error
- string/slice view
- owned buffer and opaque handle lifecycle
- synchronous callback
- header import
- installed static C consumer
- installed shared C consumer
- FOL consuming static C and shared C providers
- generated-header and installed-library round-trip through PARC/LINC/GERC
- ABI compatibility baseline and clean release archive

Required failure groups include every STOP condition and classifier rejection
in this plan.

## 16.2 Makefile targets

Keep `make` as the public validation interface. Preserve and extend the
existing Make-owned lanes rather than duplicating their commands in CI:

Existing lanes to retain:

- `make fmt-check` — keep the current non-mutating changed-Rust baseline check
- `make lint` — keep workspace clippy with warnings denied
- `make test` — keep the full workspace plus ignored-test execution
- `make interop-check` — keep pin/shape/schema/feature and typed compile checks
- `make interop-locked` — keep `--locked` resolution of the exact pinned revisions
- `make test-interop` — keep the H7 link-and-run gate, which depends on
  `interop-locked`

V4 lanes, with what each one is:

Landed and in `make verify`:

- `make test-build-actions` — operational action/materializer integration suite
- `make test-native` — required host native artifact/link materialization
- `make test-v4-c` — C export consumer suite, plus the ABI tooling commands
- `make test-v4-c-import` — the checked C import slice, built and run
- `make test-v4-c-handle` — opaque C handles, and the four misuses C would
  compile
- `make test-v4-linear` — the `lin` capability's flow rules
- `make abi-check` — manifests, baselines, symbols, layouts, fingerprints
- `make test-v4-sanitize` — host ASan/UBSan boundary/lifecycle suite. **Built
  early, before the M7 slices whose gates name it.** A sanitizer lane added
  after the code it is meant to check can only confirm what was already
  believed; added before, it can contradict it. It instruments the **C side** —
  each checked-in consumer is compiled `-fsanitize=address,undefined` and run —
  which needs no nightly Rust, unlike `-Zsanitizer`. It carries a
  deliberate-heap-overflow control asserting the sanitizer still reports, so
  the lane cannot pass by silently not running, and it skips with a message
  rather than passing when no sanitizer-capable compiler is present.

The header-import suite was planned as `make test-v4-bind-c`; what exists is
`make test-v4-c-import`, which runs the same pinned PARC/LINC/GERC pipeline
through `fol tool bind c`. There is one lane, not two, because M6 and M8 bind
through the same command and splitting the target would suggest otherwise.

The release lane is `make test-v4-c-release` (installed round trip and clean
archive consumers), and `make tree-check` regenerates the tree-sitter bundle,
runs the non-empty corpus, and fails if the regenerated files differ from the
checked-in ones. `make test-v4-cross` (optional candidate-target evidence) was
not built; no candidate target is being promoted.

`make verify` is the complete non-mutating repository gate (`V4_CLOSE.md` C4):
formatting, lint, the workspace tests, every C-boundary lane including the
SQLite, Lua, and expat system-library lanes, the sanitizer and release lanes,
`interop-check` and `test-interop`, `tree-check`, and `book-check` (the mdbook
build). The ignored network tests stay in `verify-all`.

`make test` must continue to run the full Rust workspace plus ignored tests and
must include non-optional host V4 integration tests. The certified CI image
must provide the sanitizer toolchain once M7 pointer/resource slices ship. A
missing optional cross tool may skip only its explicitly optional lane with a
clear reason; it cannot turn required host V4 tests green.

## 16.3 Platform support tiers

> **Frozen 2026-08-23** against what the gate actually requires, not what the
> plan originally anticipated. musl and clang were listed here as future
> candidate lanes; both were certified and are now release-blocking alongside
> gnu.

Certified (release-blocking parse, inspect, probe, generate, compile, link, and
run). `make test-interop` sets `FOL_H7_REQUIRED=1` and refuses to start unless
all three toolchains resolve, so none of these can be skipped into a green run:

```text
lane            target                          toolchain      env var
gnu             x86_64-unknown-linux-gnu        gcc 14.3.0     FOL_H7_GCC
musl            x86_64-unknown-linux-musl       musl-gcc       FOL_H7_MUSL_CC
clang           x86_64-unknown-linux-gnu        clang 19.1.7   FOL_H7_CLANG
```

Required toolchain versions, pinned in `flake.nix` and reproduced by
`nix develop`:

```text
rustc         1.89.0
tree-sitter   0.26.8   (pinned exactly; a newer CLI fails 33 grammar tests)
gcc           14.3.0
clang         19.1.7
```

Release binaries link against musl (`x86_64-unknown-linux-musl`,
`aarch64-unknown-linux-musl`) so one artifact runs on any Linux.

Candidate, non-blocking promotion lanes:

- a second Linux architecture after native or policy-controlled emulated runs

Experimental and not advertised for V4 until sibling-native certification:

- `aarch64-apple-darwin` and `x86_64-apple-darwin`
- `x86_64-pc-windows-msvc` and MinGW targets

**Skip policy.** A certified lane is never skipped. `test-interop` fails with a
named diagnostic when a toolchain is missing rather than passing with that lane
silently absent, because a skipped lane and a passing lane are indistinguishable
in a summary line. Tests that genuinely cannot run everywhere -- the C header
compile check, for one -- skip only on the *absence of a compiler*, print why,
and are additionally covered by CI running inside `nix develop`, where the
compiler is pinned and present.

Do not infer support from rustc accepting a triple or from string-rendering
tests. Promotion is an explicit sibling-contract, native-fixture, CI, plan, and
documentation change. Apple frameworks, Mach-O install names, PE/import
libraries, and Windows ABI rules remain rejected outside such a promotion.

## 16.4 Boundary safety lanes

- private generated Rust lints for FFI safety/unsafe bodies
- C `_Static_assert` and private Rust size/align/offset/tag probes
- ASan/UBSan for C consumers and resource lifecycle
- Miri for private generated wrapper/validator/import-adapter units where
  supported
- fuzz/property tests for manifest decoding and pointer/length/tag/UTF-8
  validators
- timeout/deadlock protection for callback tests
- exact symbol/export inspection
- archive-extraction consumer tests


# 17. Documentation and Book Matrix

Update these in the milestone that changes their truth:

- `README.md`
- `ARCHITECTURE.md`
- `docs/runtime-models.md` (foreign effects do not create a model)
- `docs/editor-sync.md`
- `book/src/050_tooling/100_frontend.md`
- `book/src/050_tooling/200_tool_commands.md`
- `book/src/050_tooling/300_editor.md`
- `book/src/050_tooling/350_compiler_integration.md`
- `book/src/050_tooling/400_treesitter.md`
- `book/src/050_tooling/450_feature_checklist.md`
- `book/src/050_tooling/500_lsp.md`
- `book/src/055_build/{100_build_file,200_graph_api,300_handle_api,400_options,600_artifacts,700_cross_compilation,900_direction}.md`
- `book/src/400_type/100_ordinal.md`
- `book/src/500_items/200_routines/_index.md`
- `book/src/600_modules/100_import.md`
- `book/src/650_errors/300_diagnostics.md`
- `book/src/700_sugar/250_dfr.md`
- `book/src/750_conversion/{100_coercion,200_casting}.md`
- `book/src/800_memory/200_pointers.md`

Expand the existing interop index, retain its existing
`book/src/SUMMARY.md` link, and add the planned child pages:

- `book/src/950_interop/_index.md`
- `book/src/950_interop/100_c_abi.md`
- `book/src/950_interop/200_c_import.md`
- `book/src/950_interop/300_c_export.md`
- `book/src/950_interop/400_ownership.md`
- `book/src/950_interop/500_abi_compatibility.md`

Documentation must include:

- exact shipped type/support matrix
- exact capability/effect rules
- C header/manifest/install examples
- target and link diagnostics
- ownership/destroy/status/panic/callback examples
- header importer supported/unsupported matrix
- explicit statement that C ABI is the only V4 public interop boundary and
  backend/GERC Rust is private implementation
- ABI versioning/baseline workflow
- platform tiers and runner limitation
- explicit non-goals

No future module/type/provider is documented as available before a checked-in
example and real consumer test exist.


# 18. Security, Reproducibility, and Supply-Chain Checklist

- [~] Canonicalize all native/header/sysroot/tool paths and reject traversal or
  symlink escape from declared roots.

Done on the interop path: `canonical_file`/`canonical_directory` and
`canonical_include_root` canonicalize before the containment check, the
compiler executable must be absolute with no `.`/`..`, and
`ensure_no_symlink_escape` re-checks the deepest existing ancestor before every
write. System include roots and the sysroot are canonicalized but deliberately
not contained, because an SDK legitimately lives outside the package.

Native library search paths reached `-L native={path}` with no containment at
all. `validate_search_path` now refuses a `PackageRoot` or `BuildRoot` path
that is absolute or walks out through `..`, while a `System` path may live
anywhere -- an SDK is not inside the package, the same asymmetry angled include
roots have. It has to be decided in `resolve_link_plan`, because by the time a
path becomes a `-L` argument it is a bare string and the origin that says who
owns it is gone.

Tool paths were checked for being absolute and nothing else, and absolute is
not the same as settled: `/usr/bin/../bin/cc` and `/usr/bin/./cc` both name a
binary only after resolution, so a fingerprint over the spelling would not
identify what ran and two spellings of one tool would look like two tools. Both
are now refused by name. The check scans the raw path segments rather than
`Path::components`, which normalizes a `.` away as it iterates and so cannot
see the thing being looked for -- a trap worth recording, since the obvious
implementation silently passes.

One thing deliberately *not* changed: a symlink at an otherwise-normalized
absolute tool path is followed rather than resolved. That was raised as a gap
and is better read as correct behaviour -- `cc` is conventionally a symlink to
the real compiler, so refusing or rewriting one would reject ordinary
toolchains. What matters is not the spelling but that the identity recorded is
the *resolved binary's bytes*, which `fingerprint_tool` computes.

`fingerprint_tool` is wired into production: the materializer folds the tool's
content digest into the action identity (`fol-build/src/materialize.rs`), so a
replaced tool at the same path changes the identity (`V4_CONTINUE.md` M15).
- [~] Validate native filenames/library names and never interpolate them into a
  shell command.

The shell half is fully satisfied -- see the next item.

A system library name was checked for being non-empty and nothing else before
becoming `-l dylib={name}`. `validate_system_library_name` now requires it to
look like a library name: letters, digits, and `-_.+`, with no leading dash, no
path separator, and no whitespace. Deliberately *not* `validate_build_name`,
which requires lowercase -- real libraries are named `SDL2` and `stdc++`, and a
validator that rejected them would be worse than none.

Still open: native library *search paths* are neither canonicalized nor
contained.
- [x] Use structured `Command` arguments; no shell-expanded linker fragments.

There is no `sh -c` anywhere in `lang/`. `to_rustc_args` returns `OsString`
items with every flag and value separate -- the SONAME is split into two `-Wl`
items rather than a comma list for exactly this reason -- and
`arguments_are_structured_never_concatenated` proves a path containing a space
stays one argv element.
- [x] Inspect object format/architecture before linking.

The check that was here read as coverage and could never fire:
`validate_targets` rejects an atom whose target differs and `continue`s, so by
the time it compared object formats they were equal by construction. The
variant was constructed at one unreachable line and had no test.

It is replaced by `validate_native_inputs`, which reads the files.
`inspect_native_file` identifies ELF, PE, and Mach-O by magic bytes, resolves a
static archive through its first member rather than assuming the archive's own
format, and pulls `e_machine` out of an ELF header for the architecture. The
declared checks stay pure; this one needs I/O and says so.

An input it cannot identify is deliberately *not* an error -- the plan carries
inputs this is not the judge of, and a linker that disagrees will say so with
more context than a guess here would. Both directions are tested: a PE object
handed to an ELF link is rejected naming the evidence as on-disk, and an
unidentifiable file is left alone. It runs on the real build path, and every
existing lane still links.
- [~] Cryptographically digest exact native binary/header/annotation inputs and
  record provider provenance in lock/build metadata.

The header, the annotation overlay, and the provider now all carry **SHA-256**
content digests. FNV-1a stays where it belongs -- comparing a value against one
this same code produced -- and the three inputs a build consumes from outside
the compiler moved to a hash whose collisions have to be infeasible to arrange
rather than merely unlikely to occur.

The provider digest is the one that mattered. A changed header or overlay
changes the projected interface, so a stale manifest surfaces as a type error
eventually; a swapped archive need not, because it can carry the same symbol
names with different code behind them.
`swapping_the_provider_after_binding_is_refused` rebuilds the provider from
edited source and requires the build to refuse.

This assumes reproducible archives. GNU `ar` has defaulted to deterministic
mode for years, so the same source produces the same bytes; a toolchain that
stamps its archives reports staleness after every rebuild, with a diagnostic
naming the command that fixes it.

Still open: the compiler is recorded as a path rather than a digest.
- [x] Do not use `DefaultHasher` as a native-content identity.

The single live `DefaultHasher` hashes package-lock identity strings, not
native content. Every native and build identity path uses the FNV-1a `digest`,
each with a comment recording that `std`'s hasher is unstable across releases.
- [x] Hash/redact environment values in reports/cache identity.

`cache_identity` renders `name=digest(value)` per environment entry, and
`ToolFingerprint` records names only. `PUBLIC_ENVIRONMENT_NAMES` is an
allowlist rather than a denylist, because a denylist fails open. Two caveats
worth keeping in view: `classify_environment` has no non-test caller yet, and
redaction is FNV-64, which is brute-forceable for a low-entropy value.
- [x] Lock per-plan temporary outputs and publish atomically.

`MaterializeLock::acquire` uses `create_new(true)` on a per-plan lock file and
releases in `Drop` so a panic cannot wedge the tree; `publish` renames the old
tree aside, renames staging into place, and restores on failure.
- [~] Validate every C-originating pointer, length, alignment, capacity, tag,
  bool, Unicode, UTF-8, output pointer, and ownership token before use.

The **ownership token** is now validated: a routine declared to produce an
opaque handle is checked for a null return before the handle is adopted.
`FolHandle::is_null` existed and had no caller, so a producer that returned
`NULL` -- C's only way to say "no handle" -- became a live FOL value owing a
release on nothing, and that release was called on `NULL` later, which is safe
for `free` and undefined for a provider's own destroy.

The refusal names the producer and says what to do instead: if `NULL` is how
the routine reports failure, declare a status convention and the failure
travels on FOL's recoverable channel with the handle adopted only on success.
`examples/fail_v4_c_handle_null` is the checked-in negative, and
`a_producer_returning_null_is_refused` requires it to build and then abort.

Covered and exercised: null output pointers, pointer/length pairing including
the `len > isize::MAX` case, UTF-8, `bool` as strictly 0 or 1, Unicode scalar
values via `char::from_u32`, entry tags matched before any union read, and
over-aligned or packed scalars refused at bind time. Records are rebuilt field
by field, never transmuted.

Capacity is validated for owned buffers, which shipped in `V4_CONTINUE.md` M13
(`test/v4_c_buffer.rs`).
- [~] Keep generated unsafe code minimal, linted, locally documented, and
  inaccessible from ordinary FOL and public C ABI surfaces.

Minimal, documented, and inaccessible all hold: each adapter is the only place
an `unsafe` call appears for its symbol (asserted by a test that counts the
blocks), every block carries a local justification naming the checks that make
it sound, `ptr[raw]` is refused in ordinary source, and the raw extern module
is a private crate reachable only through adapters.

*Linted* now holds too. The generated adapter module carried only
`#[allow(dead_code, non_snake_case)]` -- a relaxation, with no denial anywhere
on the emitted surface. It now also denies `unsafe_op_in_unsafe_fn`,
`clippy::undocumented_unsafe_blocks`, `clippy::not_unsafe_ptr_arg_deref`, and
`clippy::cast_ptr_alignment`. The two allows stay, and the comment says why:
the surface is generated from C, so not every imported routine is called and C
names are kept verbatim to stay greppable back to the header.

`undocumented_unsafe_blocks` would have been a landmine on its own -- the
generated blocks had no `// SAFETY:` comment, so the denial would have fired
the first time anyone linted generated output. Each block now carries one
naming what makes it sound: the symbol is LINC-certified and defined by this
provider, called with the arity and types the header states, and for a status
call the out-parameter is a live local read only on a status the overlay
enumerated as success. Verified by running `clippy-driver` over a generated
adapter with the denials active: clean.
- [x] Catch/translate panic; reject unwind-capable foreign declarations.

Exports wrap the call in `catch_unwind` and map a panic to `FOL_STATUS_PANIC`;
the callback trampoline validates a null context and aborts with the symbol
named rather than unwinding into C. Only `RustAbi::C` is accepted, so
`C-unwind` cannot get through, and the overlay refuses `unwind`, `exception`,
and `longjmp` conventions by name.
- [x] Pair every owned value with one exact provider/domain destroy path.

Every handle domain must name a `destroy`, that symbol must be a selected
routine, it must declare `handle_role = "consumes"` for the domain, and no
other routine may consume it. Ownership transfer with no destructor is refused.
At the FOL level `FolHandle` has no `Clone`, `Copy`, or `Drop`, `into_raw`
takes `self`, and linear analysis makes a never-consumed handle a compile
error; the four `fail_v4_c_handle_*` examples cover leak, double free, use
after free, and duplicate.
- [~] Prevent callback retention, post-destroy invocation, unapproved reentry,
  and cross-thread invocation.

**Retention and post-return invocation are now refused**, and cross-thread
invocation falls out of the same mechanism.

The context was a pointer to a stack local. Dereferencing it works while the
call is on the stack and reads reused memory afterwards, so a provider that
kept the callback and invoked it later ran a closure that no longer existed --
the quiet kind of failure, because it usually looks like it worked.

The closure now reaches the trampoline through a thread-local slot that is live
for exactly the duration of the call, so an invocation from outside that window
finds it empty and is refused by name. The context pointer is still the
closure's address, so a provider that logs or compares it sees something
meaningful; it is simply never dereferenced. Being thread-local covers
cross-thread invocation at no extra cost: another thread's slot was never
filled. The slot is saved and restored rather than cleared, because a FOL
closure may itself call back into the same foreign routine and clearing would
strand the outer call.

`examples/fail_v4_c_callback_retained` is the checked-in negative: a provider
declared exactly like the honest one that loops correctly, stashes the pointer,
and replays it afterwards.
`a_callback_invoked_after_the_call_returns_is_refused` requires the in-call
half to still produce its right answer before the replay aborts, so it cannot
pass by failing early.

Two things this does not do, stated rather than implied. Cross-thread refusal
follows from the slot being thread-local and is not separately exercised by a
test. And *reentry* is permitted: a provider may invoke the callback again from
inside the same call, which is the ordinary case and indistinguishable, at the
boundary, from the reentry this item would want to reject.
- [~] Treat headers, annotations, providers, preprocessors/compilers, and
  sysroots as explicit trusted and fingerprinted build inputs; FOL does not
  execute undeclared dependency code implicitly.

The *does not execute* half is solid. A dependency-supplied executable is
refused outright, the check runs at exec time rather than declaration time so
no path can reach an exec without passing it, bare names are refused so `PATH`
cannot decide, there is no ambient `CPATH`/SDK/sysroot discovery, the LINC
policy is exact-paths-only and compile-only with an empty probe environment,
and a compiler carrying its own sysroot is rejected.

The *fingerprinted* half is the gap recorded above: provider, compiler, and
sysroot are path strings with no digest.
- [~] Pin CI actions and toolchain versions; publish checksums, provenance, and
  SBOM with release artifacts.

Pinning is done: every action is a full commit SHA, every runner is a pinned
image, Rust and the tree-sitter CLI are pinned in the flake, nixpkgs is pinned,
and the release build runs only inside `nix develop .#release --locked`.

Publishing now covers both. An ABI release archive carries real SHA-256
checksums, `PROVENANCE`, and `SBOM`. The **toolchain** release published
checksums alone -- which says the bytes are intact and nothing about what
produced them or what is inside -- and now publishes `PROVENANCE-<target>`
(repository, revision, ref, workflow run, runner, locked nixpkgs, rustc) and
`SBOM-<target>` (what the archive contains, plus the three pinned interop
components read from `Cargo.lock`, which is what cargo actually resolved rather
than what a source file restates).


# 19. Risk Register

| Risk | Consequence | Prevention / early signal |
|---|---|---|
| build graph remains metadata-only | headers/libraries bypass caching/install and drift | M2 materializer gate before ABI outputs |
| target aliases diverge | host artifact mislabeled or wrong native input linked | one fallible `ResolvedTarget`; no process launch on unknown target |
| current Rust layout leaks | permanent unstable/UB-prone ABI | canonical C ABI shapes; classifier/verifier; symbol/layout probes |
| scalar/order information remains erased | wrong header widths/offsets/tags | M4 preservation tests before backend wrappers |
| public names use internal IDs | harmless refactor breaks ABI | explicit allowlist names; reorder/determinism tests |
| Rust interop scope creeps into V4 | second interop/build truth delays the C ABI | C-only output inventory; no public Cargo/Rust artifacts; future work needs a separate plan |
| raw pointers become general unsafe memory | UAF, aliasing, allocator mismatch | address-token-only rule; no deref/arithmetic/casts; paired destroy |
| panic or invalid C values enter Rust unchecked | UB or foreign unwind | uniform status/out wrappers and validators; sanitizer/fuzz lanes |
| platform matrix explodes | permanent partial support and vague claims | one certified lane plus explicit candidate/experimental promotion tiers; unsupported triples reject honestly |
| docs lead code | false completion claim | truth repair in M0; real consumer gate before shipped wording |
| editor mirrors lag | compiler-only feature and broken UX | cross-cutting inventory reused by LSP/tree-sitter/tool tests |
| ABI hash includes build noise | every compiler update looks breaking | separate interface/build fingerprints |
| ABI hash omits safety metadata | incompatible ownership/error change passes | manifest fingerprint includes all public semantic contracts |
| parallel builds share/delete outputs | flaky/corrupt artifacts | per-plan lock/temp/atomic publication tests |
| foreign resource cleanup is hidden | leaks/double-free/wrong allocator | explicit ownership states, destroy pairs, lifecycle negatives |


# 20. Recommended Implementation and Commit Order

Land in this order only:

1. M0 — contract fixtures, characterization, truth repair
2. M1 — target + resolved artifact plan
3. M2 — action graph/materializer
4. M3 — backend artifact families + native link plan
5. M4 — scalar/order preservation + canonical foreign model
6. M5 — scalar C export
7. M6 — scalar C import/provider resolution
8. M7.1 — POD records
9. M7.2 — entries/recoverable errors
10. M7.3 — borrowed views
11. M7.4 — owned buffers/opaque handles
12. M7.5 — synchronous callbacks
13. M8 — bounded header import
14. M9 — C ABI compatibility/platform/release closure and installed round trip

Docs, diagnostics, frontend, formatter/tools, LSP, tree-sitter, examples, and
inventories travel with each numbered slice, not after step 14.

Commit policy during implementation:

- commit after each coherent green slice; do not accumulate multiple milestones
  in one unreviewable commit
- run the slice's Make targets before committing
- use unsigned, title-only Conventional Commit messages, maximum 50 characters
- never add a signature, body, co-author footer, or generated attribution
- no `wip` commits on the feature branch

Representative titles (adjust scope without exceeding the limit):

- `docs(v4): freeze interop contract`
- `fix(build): preserve artifact plans`
- `feat(build): materialize graph actions`
- `feat(backend): emit native libraries`
- `feat(abi): preserve scalar layouts`
- `feat(abi): add foreign interface`
- `feat(abi): ship C exports`
- `feat(abi): ship C imports`
- `feat(abi): add owned handles`
- `test(interop): prove C ABI round trip`
- `test(v4): add platform ABI gates`
- `docs(v4): close interop milestone`

Do not expose a half-feature merely to make a commit smaller. Structural work
may land privately; the public surface appears only with its complete vertical
consumer/editor/docs slice.


# 21. Hard STOP Conditions

Stop the active milestone immediately if any of the following is true:

- scalar width/sign/encoding is still erased
- record order or entry discriminants depend on a map/traversal/internal ID
- an unknown target can omit `--target` and build for the host
- an artifact field is reconstructed from defaults downstream
- library compilation still requires `main`
- object output cannot describe its remaining link requirements
- native input target/provenance/digest is unknown
- local artifact linking duplicates compiled source
- link cycles/order are delegated to accidental linker behavior
- headers and wrappers consume separate semantic models
- a public symbol contains internal type/routine/package traversal IDs
- `[exp]` alone implies native export
- a runtime `String`, `Vec`, `Option`, `Result`/`FolRecover`, Rust `bool`/`char`,
  `Rc`, channel, eventual, mutex, or default-layout enum crosses directly
- a generic or anonymous structural type reaches ABI emission
- a raw pointer lacks constness, nullability, ownership, escape, or destroy
  provenance
- raw dereference, arithmetic, integer-pointer conversion, or general unsafe
  code slips into V4
- `.de_alloc` acts as a universal free
- a boundary input becomes a Rust reference/slice/value before validation
- a panic/unwind/exception/`longjmp` can cross C
- a foreign call bypasses `fol_model`/effective-std capability checks
- callbacks can be retained, reentered, or cross threads outside the frozen rule
- header import approximates an unsupported C construct
- a public Rust import/export path, Cargo/source facade, Rust-provider adapter,
  Rust binary artifact, Rust-specific release gate, or any other language
  bridge becomes a V4 deliverable
- arbitrary Cargo crates, features, proc macros, or build scripts are ingested
- Cargo and direct `rustc` become parallel production truths
- an interface fingerprint changes from an internal-only refactor
- a breaking interface change passes without ABI-major bump
- a required native/editor/tree/docs/platform test is skipped or passes
  vacuously
- docs claim a wider surface than real consumer/CI evidence


# 22. Explicit Non-Goals

Not part of V4 unless this plan is deliberately revised first:

- all direct Rust interop: Rust source import/export, generated public Cargo
  crates or safe source facades, Rust-provider adapters, Cargo dependency/
  feature/build-script ingestion, `.rlib`, Rust `dylib`, or Rust ABI
  compatibility. This does not prohibit private backend Rust or GERC raw output
- C++ ABI, templates, overloads, exceptions, or name mangling
- C varargs
- unrestricted C macro import
- bitfields, packed structs that narrow alignment, flexible arrays, unions by
  value or without a lone scalar tag, SIMD/vector ABI
- arbitrary pointer arithmetic/dereference or a general unsafe language mode
- universal manual free or allocator-agnostic deallocation
- general transmute/bitcast/pointer cast/container cast
- lossy numeric casts without a separate checked-result design
- implicit generic ABI exports
- exported/imported globals or TLS
- standards/vtable/trait-object ABI
- closure ABI beyond the callback shapes the interop chapter lists (invoked
  during the call, kept by a handle or a caller-owned record, callback tables)
- concurrent, cross-thread, or asynchronous callbacks
- relocatable object output (`add_object`) and its link-interface sidecar.
  Decided in `plan/FINISHED/V4_CLOSE.md` CL-D1: the sidecar is undesigned, nothing in
  the tree consumes objects, and the backend refuses the product kind by name
- linking a system library by name (`library_paths`, a dynamic or system
  provider found on a search path). Decided in `plan/FINISHED/V4_CLOSE.md` CL-D3: LINC's
  certification policy admits only exact provider paths, and changing it is a
  sibling-crate change outside V4
- channels, eventuals, mutexes, tasks, async, or generators across the ABI
- cross-language exceptions/unwind/`longjmp`
- automatic `pkg-config`, vcpkg, CMake, or arbitrary provider discovery
- raw linker flags, scripts, or response files in `build.fol`
- any non-C language-specific binding or bridge
- cross-target execution without an explicit runner
- weak references/cycle collection merely because V4 touches native resources


# 23. Completion Rule

V4 is complete only after M0-M9 and every required M7 sub-slice ship through
compiler truth, runtime/backend, operational build/link/install routing,
structured diagnostics, frontend artifacts, formatter/tool commands, LSP,
tree-sitter grammar/queries/corpus, canonical examples/failures, platform CI,
release archive consumers, docs, and book.

The final claim must be precise:

> FOL V4 provides a versioned target-specific C ABI with real C import/export,
> bounded header import, explicit ownership/status/panic rules, target-aware
> native artifacts and linking, and consumable C headers, static libraries,
> shared libraries, and ABI manifests. Rust remains a private backend/GERC
> implementation detail. V4
> does not provide public Rust or other language interop, general unsafe
> pointers, C++, arbitrary provider discovery, or async/runtime-object interop.

If that sentence is not fully backed by the checked-in consumer matrix and ABI
baselines, V4 remains partial.
