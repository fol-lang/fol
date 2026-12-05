# FOL Stress Build Campaign — 20 Real Projects

> **Status: planned; no projects or new harness targets are implemented by this document.**
> Planned on 2026-11-29 against `9a094c5f` (`v4-c-abi`, workspace 0.2.6).
> User direction: stress FOL to the fullest through twenty different projects,
> including embedded software, kernels, web applications, and other domains.

## 1. Objective and non-negotiable acceptance rule

Build **twenty substantial, independently runnable projects primarily in FOL**.
Use them to expose compiler bugs, wrong-code generation, runtime failures,
missing capabilities, inconsistent tooling, unsafe boundaries, poor scaling,
and broken distribution workflows. Exercise combinations of features, not
twenty isolated syntax demonstrations.

The output is both a useful application corpus and a permanent stress system:

1. Twenty actual products with source, inputs, specifications, and reproducible builds.
2. Independent correctness oracles and adversarial workloads for each product.
3. Cross-project feature, platform, capability, and interaction coverage.
4. Minimized regressions for discovered defects, retaining the original project gates.
5. Evidence sufficient to distinguish compilation from execution, execution from
   correctness, and a short successful run from resource/performance acceptance.

**A project is not finished because it compiles, prints a success string, or
has a tiny equivalent test.** Firmware must boot, a kernel must enter and
isolate user execution, a server must serve actual clients, a browser product
must execute FOL-produced Wasm, and an SDK must work for an external consumer.

No finite campaign can establish that every possible bug has been found.
"Fullest" means aggressive breadth, interaction coverage, scale, fault injection,
and honest evidence—not a claim of exhaustive correctness.

### Scope of this request

This change creates this plan only. Building the harness, changing compiler
semantics, promoting targets, obtaining dependencies, and implementing projects
are subsequent implementation work. Do not start those actions merely because
they are described here. Do not commit, push, install tools, flash devices, or
change CI during the planning task.

## 2. Baseline truth: what exists and what does not

Revalidate these facts before implementation; the source tree may move.

| Area | Current basis | Consequence for this campaign |
|---|---|---|
| Pipeline | `fol-stream` → lexer → parser → resolver → typecheck → lower → Rust backend | Test through the actual compiler, not hand-translated Rust. |
| Capability modes | Public `core` and `memo`; bundled std adds hosted APIs | A source capability tier is not a machine execution environment. |
| Freestanding execution | `fol-runtime/src/core.rs` explicitly disclaims it; runtime modules include hosted facilities | Bare-metal/RTOS/kernel projects need real prerequisite implementation. |
| Target model | `fol-types/src/target.rs`: x86_64/AArch64, Linux/Windows/Darwin, table-defined targets | Cortex-M, RISC-V, bare-metal, and Wasm are not existing target flags. |
| Native C ABI | Certified x86_64 Linux GNU and musl, through PARC/LINC/GERC | New target ABI support must be measured and promoted, not allowlisted speculatively. |
| Cross execution | Frontend `run`/`test` reject incompatible host targets | Use explicit external runners; never silently run the host binary instead. |
| Backend products | Executables, static/shared libraries; raw object output has a documented boundary | Do not extract private temporary objects to pretend a product contract exists. |
| Proofs | Kernel, tactics, reflection, lawful standards, logicals bridge exist | Check cached and fresh verdicts; unsupported reflection remains a named boundary. |
| Logic | Finite-domain, stratified rules with reference/semi-naive engines | Do not assume general Prolog search or arbitrary mutable ambient relations. |
| Editor | Compiler-backed LSP and Tree-sitter, with bounded rename/format scope | Validate supported operations and explicit refusals separately. |

Primary local references:

- `ARCHITECTURE.md`, `docs/runtime-models.md`, `docs/editor-sync.md`.
- `lang/compiler/fol-types/src/target.rs` — target authority and certification tiers.
- `lang/execution/fol-runtime/src/core.rs`, `src/lib.rs` — runtime compilation boundary.
- `lang/execution/fol-backend/src/emit/skeleton.rs` — hosted entry generation.
- `lang/execution/fol-backend/src/emit/runtime_cache.rs` — cached runtime compilation.
- `lang/execution/fol-backend/src/model.rs` — product kinds and object-output boundary.
- `lang/tooling/fol-interop/src/lib.rs` — current certified C ABI targets.
- `book/src/055_build/700_cross_compilation.md`, `400_options.md`.
- `book/src/925_proofs/_index.md`, `book/src/950_interop/_index.md`.
- `plan/FINISHED/V5_GAPS.md` — completed work and retained boundaries; do not
  report its old gap descriptions as automatically still open.

The preceding audit ran 413 selected tests successfully, not full verification.
That historical checkpoint is not this campaign's baseline. Establish a fresh
pinned-toolchain baseline and retain its exact logs.

## 3. Project roster

The IDs and directories are stable. Each row is a different product, not a
profile, target variant, test fixture, or copy of another project.

**H** = starts on the current hosted architecture, without promising bug-free
implementation. **X** = requires explicit target/runtime extension work.

| ID | Directory under `test/stress/projects/` | Product/domain | Basis | Hard prerequisites |
|---|---|---|---|---|
| P01 | `p01_signal_codec` | Fixed-point DSP and binary telemetry codec | H, core + hosted harness | Harness |
| P02 | `p02_mcu_controller` | Bare-metal microcontroller firmware | X | G1, P01 |
| P03 | `p03_microkernel` | Bootable RISC-V microkernel | X | G1, G2 |
| P04 | `p04_rtos_acquisition` | RTOS tasks and interrupt-driven device acquisition | X | G1, G3; P02 boot infrastructure |
| P05 | `p05_browser_sheet` | Browser-native Wasm spreadsheet | X | G4 |
| P06 | `p06_issue_service` | Persistent HTTP issue tracker and browser UI | H | SQLite boundary demonstrated by P10 |
| P07 | `p07_realtime_board` | Realtime collaborative event board | H | Byte-correct socket substrate |
| P08 | `p08_stream_gateway` | TCP/UDP framed-stream gateway and reverse proxy | H | Hosted networking |
| P09 | `p09_journal_store` | Transactional journaled key/value store | H | Hosted file I/O |
| P10 | `p10_sqlite_reports` | SQLite migration, import, and reporting tool | H | Pinned real SQLite provider |
| P11 | `p11_snapshot_archive` | Snapshot, deduplication, compression, and restore tool | H | Pinned real zlib provider |
| P12 | `p12_job_supervisor` | Concurrent build/job/process supervisor | H | Hosted process and concurrency APIs |
| P13 | `p13_language_vm` | Small language compiler and bytecode interpreter | H | Parser/containers/generics |
| P14 | `p14_package_forge` | Multi-package SDK, generator, and command suite | H | Package/build graph surface |
| P15 | `p15_policy_engine` | Datalog policy and dependency-analysis service | H | Logicals |
| P16 | `p16_verified_algebra` | Proven integer/units/container algebra library | H | Proofs; P01 arithmetic corpus |
| P17 | `p17_media_pipeline` | Image/audio processing and software-rendering pipeline | H | Numeric, containers, file I/O |
| P18 | `p18_native_sdk` | C-facing geometry/event-processing SDK and plugin | H | Certified native import/export |
| P19 | `p19_physics_desktop` | Interactive 2D physics sandbox | H with provider probe | Pinned SDL2 boundary; P17 image oracle |
| P20 | `p20_terminal_workbench` | Terminal source editor and project workbench | H | Terminal, process, filesystem, LSP |

All twenty begin as `PLANNED`. P02–P05 have known prerequisite work. A blocked
row remains part of the denominator; sixteen hosted projects are not "20/20".

## 4. Prerequisite tracks for the new environments

Start these probes early while the hosted projects progress. Do not wait until
nineteen applications exist to discover that the twentieth needs a backend.

### G1 — Freestanding runtime and MCU product contract

First target: `thumbv7em-none-eabi`, soft-float policy, with QEMU
`mps2-an386` as the initial execution machine. These are proposed additions,
not currently accepted FOL options. QEMU documents that machine as Cortex-M4;
Rust documents this target as bare-metal with core/alloc support.
Sources: [QEMU MPS2](https://www.qemu.org/docs/master/system/arm/mps2.html),
[Rust target](https://doc.rust-lang.org/rustc/platform-support/thumbv7em-none-eabi.html).

Required work:

- Represent execution environment separately from `fol_model`; preserve existing
  core/memo meanings and hosted behavior.
- Complete target facts: pointer width, endianness, layout, calling convention,
  naming, linker, startup, linker script, runtime selection, and product metadata.
- Generate a genuine no-std entry/runtime path; no process exit, hosted stderr,
  hidden allocating diagnostics, OS locks, or unwind-dependent fault handling.
- Define reset/vector startup, stack/BSS initialization, explicit fault handlers,
  MMIO/volatile access and interrupt-boundary legality. Do not fake MMIO with
  ordinary references or expose arbitrary unsafe behavior as a normal operation.
- Provide complete ELF/image and link-map outputs, not a private emitted object
  pulled out of a temporary build directory.
- Keep C/assembly glue to startup and architecture/HAL primitives. FOL owns
  control, parsing, queues, algorithms, and application state.

**Gate:** an artifact built through FOL's public build path boots in the pinned
machine, handles UART/timer events, and passes independent memory-map/symbol
inspection. Prove the no-heap variant links without an allocator and the hosted
runtime is absent. A host simulator is only a differential oracle.

### G2 — Privileged RISC-V kernel environment

Proposed target: `riscv64gc-unknown-none-elf` on pinned QEMU `virt`. Validate
the installed Rust toolchain's support during preflight. Select and document
one boot protocol and privilege transition sequence before implementing it.
QEMU's `virt` is a virtual RISC-V platform, not a physical board; it exposes
interrupt controllers, UART, and virtio devices.
Source: [QEMU RISC-V virt](https://www.qemu.org/docs/master/system/riscv/virt.html).

Add trap entry/return, privilege boundaries, page-table operations, interrupt
control, explicit early/late allocation policy, and a kernel-safe runtime.
Assembly is permitted for architectural transitions, not the scheduler or IPC
implementation. G1 architecture is reused, not its MCU-specific target facts.

**Gate:** FOL kernel boots, receives timer interrupts, runs two user tasks,
delivers IPC, and isolates an invalid user memory access. No Linux userspace
program standing in for a kernel; no host kernel module loading.

### G3 — RTOS ABI and scheduling contract

Select a pinned FreeRTOS kernel/port compatible with the G1 machine after a
small upstream C boot probe. The C probe establishes the environment only;
it is not P04. Record upstream revision, port, license, compiler flags, and
board memory map before developing FOL adapters.

Promote the MCU C boundary through PARC → LINC → GERC with actual layout and
calling-convention evidence. Specify task/ISR callback lifetime, reentrancy,
allocator ownership, fault policy, interrupt-safe operations, and cleanup.
Current FOL hosted spawn uses OS threads: it is not an RTOS implementation.
Choose explicit RTOS calls or a separately specified runtime mapping; do not
silently reinterpret existing hosted concurrency semantics.

**Gate:** real RTOS firmware executes FOL task bodies and interrupt-fed queues,
with stack measurements, scheduler traces, and callback lifetime checks.
Emulator timing is not proof of physical real-time deadlines.

### G4 — Browser Wasm execution and host bridge

Proposed target: `wasm32-unknown-unknown`, with explicit Wasm product, imports,
exports, linear-memory ownership, 32-bit layout, allocator ceiling, and
panic/trap contracts. The Rust target has core/alloc support, but hosted APIs
such as filesystem/thread operations are not general browser services.
Source: [Rust Wasm target](https://doc.rust-lang.org/rustc/platform-support/wasm32-unknown-unknown.html).

Keep JavaScript to DOM/event adapters, loading, and explicit host services.
FOL must own spreadsheet parsing, dependency calculation, evaluation, edit
state, and undo/redo. No generated-Rust hand edits, hidden JavaScript algorithm
fallback, or assertion that Linux C ABI manifests apply to Wasm.

**Gate:** FOL-produced Wasm executes the same corpus in two actual browser
engines, renders a usable interface, survives memory growth and invalid input,
and exposes only declared imports/exports. A WASI CLI, native server, or
JavaScript-only browser app does not satisfy this gate.

## 5. Repository layout and ownership

Proposed additions, created only during implementation:

```text
test/stress/
  README.md                     campaign operation and acceptance contract
  manifest.json                 exactly P01–P20, lanes, prerequisites, budgets
  coverage.json                 feature/interaction → project/case mapping
  findings.jsonl                append-only bug/missing-capability ledger
  harness/                      Rust runner, oracle adapters, self-tests
  generators/                   deterministic input/source generators
  projects/pNN_name/
    README.md                   product specification, oracle, commands
    Makefile                    thin wrappers around the root stress targets
    build.fol                   actual FOL build declaration
    src/                        substantial FOL implementation
    tests/                      semantic tests and negative-source templates
    fixtures/                   small checked-in inputs and expected results
    native/                     narrowly scoped C/assembly/JS adapter sources
    cases.json                  workload, failure, and output contracts
    budget.json                 reviewed resource/latency limits
    provenance.json             external providers and oracle versions
tools/stress/                   shell entry wrappers and runner adapters
target/stress/<run-id>/         isolated copies, builds, inputs, logs, results
```

- Large corpora, databases, browser profiles, VM disks, generated source forests,
  object files, and screenshots belong under `target/stress/`, not Git.
- Use a Rust runner; Make remains the public entry point. Cheap harness unit
  tests may join normal verification; heavy application workloads are explicit
  invocations, not automatic side effects of `cargo test --workspace`.
- Use repository-native scratch cleanup patterns from `fol-testkit`, adapted
  to preserve failed runs. Do not remove failure evidence on unwind.
- Shared workload utilities are allowed. Each product still has its own
  behavior, state model, user entry point, workload, oracle, and acceptance.
- Primary implementation is FOL. Independent Rust/C/JS oracles are allowed;
  platform glue must be listed and reviewed. If glue starts implementing the
  product, report missing FOL capability rather than moving work out of FOL.
- Compiler fixes belong in their owning crates. Preserve focused regressions
  in existing suites as well as campaign workloads. C-stack fixes belong in
  the owning sibling repository, followed by the existing pin chain.
- Match existing explicit `Result`/diagnostic families and source identities;
  do not add test-only production bypasses or silently weaken guards.
- All relevant build/test/tool tasks go through Make. Never edit files with
  Python. Code comments describe behavior, not change rationale; obey the
  repository comment-density constraint.
- When implementation commits are authorized: unsigned, title-only
  Conventional Commits, no trailers, at most 50 characters. No push without
  authorization. This plan itself does not request a commit.

`plan/STRESS_BUILD.md` is covered by the current `/plan/*` ignore rule. Its
existence is not evidence that it is tracked. Do not change ignore rules or
force-add it unless the user asks to preserve it in Git.

## 6. Harness contract and commands

### Existing commands: use these to establish the baseline

```sh
nix develop --command make build
nix develop --command make verify
nix develop --command make verify-all
```

`verify-all` includes network-dependent tests. Run it only with intentional
network access and pinned downloads; preserve a separate offline result.
Certified C lanes must set `FOL_H7_REQUIRED=1`. Do not set it to `0` to request
skips: existing helpers treat presence as required.

Reuse existing focused gates: `make test-build-actions`, `make test-native`,
`make abi-check`, `make test-v4-c-roundtrip`, `make test-v4-c-release`,
`make test-v4-sanitize`, `make test-logic`, `make test-kernel`, and
`make test-proof`. Campaign success does not replace these gates.

### New Make interface: specification, NOT existing commands

Implement these root targets before referencing them as executable gates:

| Command | Required behavior |
|---|---|
| `make stress-list` | List exactly 20 IDs, status, prerequisites, and required lanes. |
| `make stress-preflight` | Check tools, pin identities, local fixtures, quotas, target support; no downloads or mutations outside the run root. |
| `make stress-fetch NETWORK=1` | Explicitly acquire pinned external fixtures/providers; record digests and licenses. No floating latest versions. |
| `make stress-harness-test` | Prove timeout, process cleanup, missing-test detection, oracle failure, artifact checking, and report integrity. |
| `make stress PROJECT=P06 TIER=smoke SEED=1` | Build/check/run selected cases, compare oracle, produce structured results; reject unknown IDs and zero cases. |
| `make stress-build PROJECT=P06 TARGET=x86_64-unknown-linux-gnu OPTIMIZE=debug` | Build the actual project and verify declared products. |
| `make stress-negative PROJECT=P06` | Run intended compiler/runtime rejection cases and check exact failure categories. |
| `make stress-editor PROJECT=P06` | Exercise actual stdio LSP, formatter, Tree-sitter, and public tool operations on a scratch copy. |
| `make stress-boot PROJECT=P02 RUNNER=qemu` | Boot the target artifact and validate serial/device evidence; no host fallback. |
| `make stress-browser PROJECT=P05` | Run real-browser interaction and rendering checks. |
| `make stress-abi PROJECT=P18` | Bind/export, link independent consumers, inspect and relocate actual products. |
| `make stress-proof PROJECT=P16` | Fresh/cached proof equivalence, false-claim rejection, axioms, and runtime/reflection comparisons. |
| `make stress-kernel TIER=nightly` | Kernel rule matrix, pinned Lean export corpus, malformed/adversarial declarations, and explicit acceptance counts. |
| `make stress-logic PROJECT=P15 TIER=nightly` | Naive/semi-naive/compiled query agreement, rule diagnostics, finite-domain workloads, and scaling. |
| `make stress-logic-proof PROJECT=P15 TIER=nightly` | Query answers and absence evidence checked against the logicals proof bridge and fresh kernel. |
| `make stress-pr` | Declared fast scope; every currently runnable project's smoke lane plus affected deeper cases. |
| `make stress-nightly` | All runnable stress workloads, adversarial seeds, publication faults, concurrency, and resource measurements. |
| `make stress-soak DURATION=24h` | Scheduled campaign soak; report actual per-project exposure, not just total wall time. |
| `make stress-release` | Strict 20-project acceptance matrix; blocked/missing required lanes fail. |
| `make stress-reduce CASE=<case-id> RUN=<run-id>` | Preserve and minimize a specific failure without changing its signature. |
| `make stress-report RUN=<run-id>` | Render evidence and missing obligations; cannot turn skips or absent cases into passes. |

All commands default to the pinned development environment when called through
the documented Nix wrapper. Per-project Makefiles delegate to these targets.
Only the harness invokes low-level compiler, emulator, browser, and oracle
commands; users must not assemble an undocumented collection of scripts.

### Verified compiler command vocabulary for recipes

Run recipes inside copied project roots and set fixture-owned `FOL_HOME`,
`HOME`, temp, cache, build, and package-store locations.

```text
folc pack fetch --locked --offline
folc pack update
folc code check --locked --recheck --output json
folc code build --locked --debug --target x86_64-unknown-linux-gnu --output json
folc code build --locked --release --target x86_64-unknown-linux-musl --output json
folc code test --locked --debug
folc code test --locked --release
folc code run --locked -- --fixture input.dat
folc code emit rust
folc code emit lowered
folc tool lsp
folc tool abi inspect <manifest>
folc tool abi check --baseline <manifest> --candidate <manifest>
folc tool abi package --prefix <prefix> --out <archive> --license <license>
```

Use all four documented optimize modes where applicable: `debug`,
`release-safe`, `release-fast`, `release-small`. Do not assume their checks
are identical; compare defined behavior and explicitly test each mode's
documented overflow/fault policy. `--release` alone selects release-safe
unless overridden.

`--recheck` belongs on check/build, not run/test. `code test` does not accept
the check/build/run std-root/store-root flags; seed fixture configuration or
the documented environment instead. Installation is `graph.install(...)`
in `build.fol`, not an invented `fol install` command. Read output paths from
JSON artifact records, not assumptions about temporary crate names.

Verify both the source-built `folc` and packaged `fol` dispatch path. A linked
development toolchain may not stand in for a relocated installed toolchain.

## 7. Requirements common to every project

Each project must have all of the following before its row becomes complete:

1. **Product specification:** executable/library/firmware/Wasm artifact, user
   workflow, input/output schemas, supported behavior, and named exclusions.
2. **Substantial FOL implementation:** multiple meaningful modules and real
   state/error paths. No line-count quota, copied showcase, or wrapper whose
   foreign library implements the entire product.
3. **Independent oracle:** reference implementation, mathematical invariant,
   established consumer, or curated corpus. Do not reuse the FOL implementation
   through its own C exports as its only reference.
4. **Oracle controls:** corrupt an output and prove rejection; remove a required
   case/product and prove suite failure; simulate a compiler crash and prove
   it is not accepted as an expected diagnostic.
5. **Scale ladder:** smoke, stress, and soak inputs, fixed seeds, algorithmic
   complexity expectations, compiler/runtime resource measurements, and a
   reducer. Large tests must still check correctness, not just survive.
6. **Negative cases:** syntax/type/capability/ownership rejection, invalid
   external input, expected runtime faults, and injected environment failure.
   Assert intended code/category and location/contract, not any nonzero exit.
7. **Cross-layer checks:** check/build/run agreement; emitted Rust inspection
   when diagnosing failures; cold/warm behavior; supported profile/target parity;
   compiler/editor agreement on the same edited sources.
8. **Resource contract:** bounded memory, file descriptors, child processes,
   tasks, sockets, disk usage, logs, startup and shutdown. Measure repeated
   lifecycle runs after warmup; final process exit alone does not prove no leak.
9. **Distribution:** run from a clean extracted artifact or installed package,
   without accidental dependence on the checkout, ambient stores, or dev PATH.
10. **Evidence:** commands, revisions, target/profile, seed, fixture digests,
    results, timings, resource samples, and project-specific artifacts.

### Budget and scale policy

Numbers in the project cards are **initial workload requirements**, not
performance results. Before the first stress execution, freeze and record
`budget.json` with the reference machine/runner and explicit deadlines, RSS,
disk, output cardinality, binary/firmware size, and cleanup tolerances. Commit
it only when commits are authorized. A missing budget blocks execution;
baseline smoke measurements may inform a reviewed budget before stress starts,
not retroactively excuse a failure.

- Initial host containment: 4 GiB process-tree memory, 256 tasks/processes,
  8 GiB scratch disk, 128 MiB captured logs per case, and a hard case deadline.
  Declare reviewed exceptions for browser/emulator/provider builds before use.
  Preflight must also enforce aggregate worker limits against a declared host
  budget; per-case limits alone do not prevent simultaneous jobs exhausting
  the machine. Use available delegated containment or a disposable VM rather
  than silently running without enforceable limits.
- Smoke aims at small exact comparisons, not an arbitrary speed claim.
  Nightly executes the stated stress sizes. Soak replays deterministic batches
  and lifecycle cycles, not an unobservable infinite loop.
- Preserve raw samples; use at least five measured performance repetitions
  after warmup. Track medians and tail latency, and compare scaling across
  N/2N/4N against the algorithm's declared expectation.
- Do not silently reduce input sizes, raise budgets after failure, hide slow
  cases with sampling, or compare incompatible hardware without labeling it.
- Large deliberately explosive inputs have an output/operation ceiling and
  must fail predictably at it; OOM-killing the host is never a successful stress test.
- The full soak requires at least 24 hours of campaign wall time **and at least
  two hours of active, checked workload per project**, plus every project's
  specified lifecycle/operation quotas. Count execution/oracle exposure, not
  downloads, compilation, queued time, sleeping runners, or idle browsers.
  With concurrent jobs, report both elapsed wall time and summed exposure;
  forty aggregate project-hours are not forty elapsed hours. Extend the run
  if resource limits prevent completing the quotas within 24 hours.
- Store per-project soak quotas in the manifest. Missing/zero quotas or unmet
  operation counts fail strict acceptance. Boot-oriented products repeatedly
  run event batches and reset/fault cycles; proof/library products repeatedly
  check varied seeded corpora rather than idling to accumulate time.

## 8. The twenty project specifications

Every card inherits sections 6–7. Its Make gate must check all obligations in
the card, not merely execute one representative input.

### P01 — Signal codec and fixed-point DSP library

**Build:** a reusable core-tier library for telemetry frame encoding/decoding,
checksums, fixed-point filters, clipping, calibration, and integer statistics;
a hosted CLI reads binary capture files and emits verified results.

**Features:** every implemented signed/unsigned width, architecture-sized
integers, shifts/rotations, narrowing/widening, arrays, records, entries,
generics, standards, explicit errors, and no-heap capability enforcement.

**Workloads:** smoke 1,000 frames; stress 1,000,000 frames and 10,000,000
numeric cases. Cover every numeric boundary plus empty, truncated, oversized,
unaligned, malformed-length, and checksum-damaged frames. Compare full-buffer
decoding with every split position on small frames and seeded chunking on large ones.

**Oracle:** independently written Rust/C byte codec and widened integer model;
exact bytes/results, with explicit rounding and overflow semantics. Golden
captures must not be generated solely by the FOL encoder.

**Acceptance:** core code rejects hidden heap/hosted usage; all profiles agree
where semantics require; no panic on rejected frames. P02 reuses the actual
library and corpus, not a separately reimplemented firmware version.
**Gate:** `make stress PROJECT=P01 TIER=nightly`.

### P02 — Bare-metal sensor/controller firmware

**Build:** actual MCU firmware with UART command protocol, timer-driven sample
acquisition, bounded queues, calibration, control state machine, and safe
outputs after invalid commands or reset. Use P01 for packet/DSP operations.

**Features:** core/no-heap behavior, 32-bit architecture widths, volatile/MMIO,
interrupt boundaries, explicit state transitions, bounded buffers, startup,
fault handling, and target/linker metadata. Requires G1.

**Workloads:** smoke boots and processes 100 commands; stress 100 cold boots,
1,000,000 emulated sample events, queue saturation, timer wrap, invalid lengths,
and interrupt/task handoff permutations. Virtual input devices are explicitly
identified; do not claim unmodeled physical sensors or watchdog hardware.

**Oracle:** host state-machine model consumes the same event log; compare each
output transition and frame. Check image sections, memory map, stack canaries,
and absence of hosted imports/allocator in the no-heap image.

**Acceptance:** boot the produced ELF/image and obtain real serial/device traces.
Simulator success is separate. A physical-board lane requires separately
authorized flashing and reset/UART/GPIO measurements; without it report
`PASS` with evidence class `emulated` (rendered as `EMULATED_PASS`), never
physical or real-time certification.
**Gate:** `make stress-boot PROJECT=P02 RUNNER=qemu`.

### P03 — Bootable microkernel

**Build:** a small RISC-V kernel with boot/trap handling, frame allocator,
address-space setup, timer-preempted scheduling, message IPC, and two isolated
user programs. Add a small read-only filesystem image for loading fixtures.

**Features:** privileged boundaries, pointer/layout correctness, allocator
lifecycle, ownership of frames/messages, failures during partial initialization,
explicit synchronization, user/kernel transfers, and target products. Requires G2.

**Workloads:** smoke boots and exchanges 100 messages; stress 100 boots,
1,000,000 scheduler/IPC operations, frame exhaustion, invalid syscall arguments,
user page faults, task exit during IPC, and repeated create/destroy cycles.
Run varied VM RAM sizes and timer schedules within declared limits.

**Oracle:** allocator bitmap/reference scheduler on bounded traces; invariants
for non-overlapping frames, exactly-once ownership transfer, address isolation,
and progress. Capture serial, fault records, and debugger/architecture traces
where a failure needs explanation.

**Acceptance:** actual privileged execution and user-mode fault isolation in
QEMU. No host processes posing as kernel tasks; no host disk/device access.
SMP is a separately scoped extension, not implied by single-core acceptance.
**Gate:** `make stress-boot PROJECT=P03 RUNNER=qemu`.

### P04 — RTOS acquisition and device-driver application

**Build:** a pinned RTOS firmware with FOL acquisition, processing, and telemetry
tasks, an interrupt-fed serial device path, queues, deadlines, and restartable
subsystems. The RTOS stays upstream C; application/driver state stays in FOL.

**Features:** real C task/ISR callbacks, non-hosted handles, ownership across
queues, stack budgets, timeout/error propagation, priority interaction, and
target-specific ABI layout. Requires G3, not hosted `[spn]` substitution.

**Workloads:** smoke three communicating tasks; stress 1,000,000 event transfers,
100 restart cycles, bounded queue exhaustion, delayed consumers, callback
registration/removal, nested error cleanup, and timer wrap. Sweep priorities
and injected yields; never assert fairness the selected RTOS does not promise.

**Oracle:** operation histories plus conservation and release ledgers; an
independent C consumer/provider checks ABI values and task callback behavior.

**Acceptance:** boot the RTOS image, record preemption and queue traces, verify
stack high-water marks and no allocation in declared interrupt paths. Physical
deadline measurements remain separate from emulator functional acceptance.
**Gate:** `make stress-boot PROJECT=P04 RUNNER=qemu`.

### P05 — Browser-native Wasm spreadsheet

**Build:** an interactive spreadsheet with expression parsing, dependency graph,
recalculation, cycle errors, undo/redo, CSV import/export, and persistent document
serialization. FOL owns all data/model/evaluation logic; JS adapts browser APIs.

**Features:** 32-bit target layouts, strings/Unicode, generics, graphs, entries,
recoverable errors, allocator limits, host callback lifetimes, and explicit
Wasm memory/import/export contracts. Requires G4.

**Workloads:** smoke 100 cells; stress 100,000 cells, 1,000,000 edits, long
dependency chains, malformed formulas/CSV, all UTF-8 split points at the bridge,
memory growth, reloads, and repeated create/destroy of documents.

**Oracle:** an independent reference evaluator and serialized edit replay.
Compare exact integer results; declare tolerance for supported float functions.
Run the same behavior in two pinned browser engines.

**Acceptance:** actual `.wasm` execution, browser input events, DOM/canvas
assertions, rendered screenshots, export/import inspection, and bounded memory.
Serving a JS spreadsheet from FOL or running only WASI does not count.
**Gate:** `make stress-browser PROJECT=P05`.

### P06 — Persistent HTTP issue tracker

**Build:** a FOL HTTP service with projects/issues/comments, pagination,
validation, SQLite persistence, and a browser interface. Use synthetic local
sessions/roles to exercise authorization boundaries; no real credentials.

**Features:** text/bytes, JSON, routing, records/entries, generic result types,
linear DB resources, errors, concurrent requests, callbacks, and safe HTML output.
Keep routing, validation, authorization, and state transitions in FOL.

**Workloads:** smoke complete browser workflow; stress 100,000 issues,
1,000,000 mixed requests, 64 clients, request fragmentation, Unicode, duplicate
requests, malformed bodies, slow clients, disconnects, and service restart.
Specify the accepted HTTP subset; unsupported forms fail explicitly.

**Oracle:** reference API/state model plus direct independent SQLite inspection.
Test no lost committed updates, correct pagination, escaped output, role
separation, and idempotency where the API promises it.

**Acceptance:** real loopback clients and browser interactions against a fresh
installed binary, persistent restart recovery, bounded resources and shutdown.
If TLS is externally terminated, name it; do not claim native TLS certification.
**Gate:** `make stress PROJECT=P06 TIER=nightly` plus `make stress-browser PROJECT=P06`.

### P07 — Realtime collaborative event board

**Build:** a FOL event-board server with rooms, ordered updates, reconnect,
snapshot-plus-cursor replay, and a browser client. Use a specified SSE/HTTP
streaming protocol first; adding WebSocket is not a hidden acceptance requirement.

**Features:** long-lived sockets, channels/select, shared state, closures,
recoverable cancellation, serialization, Unicode, disconnect cleanup, and
bounded per-client queues. Reliability is stated by the protocol, not assumed.

**Workloads:** smoke four clients; stress 128 clients and 1,000,000 events,
slow readers, duplicate reconnects, truncated streams, cursor gaps, repeated
disconnect/rejoin, room teardown, and server restart with active subscribers.

**Oracle:** independent event-log model; every client state must match its
acknowledged cursor. Force overflow and verify an explicit resync/gap response,
not silent loss, unbounded buffering, or an unsupported exactly-once claim.

**Acceptance:** browser-visible convergence, stable FD/task counts across
1,000 connection cycles, documented ordering, and bounded shutdown.
**Gate:** `make stress PROJECT=P07 TIER=nightly` plus `make stress-browser PROJECT=P07`.

### P08 — Framed-stream gateway and reverse proxy

**Build:** a FOL gateway that routes length-delimited TCP streams to local
backends and bridges a specified UDP telemetry format. Include framing,
backpressure, quotas, timeouts, half-close, and connection lifecycle management.

**Features:** raw byte transport, incremental decoding, native handles,
concurrency, partial reads/writes, error identities, and resource lifetimes.
Do not build framing on lossy conversion of arbitrary chunks into strings.

**Workloads:** smoke 100 frames; stress 1,000,000 frames, 256 MiB aggregate
payload, 128 active connections, every fragmentation point on short frames,
seeded splits on large frames, invalid lengths, slow peers, EOF/reset, and
concurrent read/poll/close. UDP loss/ordering tests obey UDP's actual contract.

**Oracle:** independent Rust socket clients/backends compare exact bytes,
sequence numbers, timeouts, and connection state. Distinguish malformed UTF-8
from valid text split across reads.

**Acceptance:** no byte corruption, stuck full-duplex pipe, readiness on reused
handles, indefinite shutdown, or resource growth across 10,000 connections.
**Gate:** `make stress PROJECT=P08 TIER=nightly`.

### P09 — Journaled transactional key/value store

**Build:** a FOL append-only journal, indexed key/value engine, transactions,
checkpoint/compaction, recovery, and inspection CLI. It must implement storage
logic rather than wrap SQLite; SQLite is allowed as an independent oracle.

**Features:** binary encoding, containers, ownership of buffers/files, error
propagation, atomic publication, bounded caches, concurrency, and durability
boundary handling. Define exactly what acknowledgment promises.

**Workloads:** smoke 1,000 operations; stress 1,000,000 operations, 100,000 keys,
128-byte to 64-KiB values within disk budgets, overwritten/deleted keys,
truncated/corrupt journal records, and failures at every publication stage.

**Oracle:** independent transactional model for small histories and SQLite
transaction results for large workloads. Replay operation histories and compare
all surviving committed keys, not a sample of successful reads.

**Acceptance:** recovery after controlled process death, usable previous state
after failed compaction, explicit corruption errors, and no fabricated
durability claims. Power-loss ordering requires a faulting block/FS model or
disposable VM test; killing a userspace process alone does not prove it.
**Gate:** `make stress PROJECT=P09 TIER=nightly`.

### P10 — SQLite migration and reporting tool

**Build:** a FOL CLI for schema migrations, prepared-query execution, CSV/JSON
import/export, transaction batches, and aggregate reports using a real pinned
SQLite library through the ordinary C import path.

**Features:** opaque linear handles, out-parameters, borrowed text/buffers,
nullable results, errors, callbacks where supported, Unicode, and exactly-once
statement/connection cleanup. P06 may reuse its tested adapter package.

**Workloads:** smoke 100 rows; stress 1,000,000 rows, 100 migration/reopen cycles,
constraint failures, rollback, busy/locked cases, embedded NUL/Unicode,
empty/large cells, partial imports, and close with outstanding statements.

**Oracle:** SQLite's own CLI or independent C client executes equivalent SQL;
compare normalized schemas, full result sets, transaction outcomes, and error
classification. Inject provider failures and count acquired/released handles.

**Acceptance:** actual provider binding, no hidden hand-written raw Rust FFI,
GNU/musl ABI lanes, and C-side sanitizer controls. A missing provider is a
required-lane failure, not a passing skip.
**Gate:** `make stress PROJECT=P10 TIER=nightly` plus `make stress-abi PROJECT=P10`.

### P11 — Snapshot/archive and restore tool

**Build:** a FOL snapshot tool with manifest generation, hashing, deduplication,
zlib-backed compression, incremental snapshots, verification, and restore into
a new directory. Keep walking, chunking, manifests, policy, and restoration in FOL.

**Features:** filesystem paths, streams, hashes, owned buffers, C buffer lengths,
cleanup, nested errors, deterministic ordering, and interruption recovery.

**Workloads:** smoke 100 files; stress 100,000 files and 1 GiB aggregate content
within scratch limits, zero-byte and large files, long/Unicode names, permission
errors, symlinks, duplicate content, corrupt/truncated archives, and canceled
restore. Adversarial paths must stay inside a disposable fixture tree.

**Oracle:** independently generated file manifest and byte-for-byte comparison
after restore; reference zlib decoding; metadata checks against the specified
portable subset. Explicitly state symlink and special-file policy.

**Acceptance:** exact restored contents, no destination escape, no partial
replacement reported as complete, detectable corruption, and bounded memory
independent of total archived input size.
**Gate:** `make stress PROJECT=P11 TIER=nightly`.

### P12 — Concurrent job/process supervisor

**Build:** a FOL DAG job runner with bounded workers, process pipelines,
captured output, stdin feeding, retries, timeout/cancel, dependency failure,
structured results, and restartable run metadata.

**Features:** tasks/channels/select/mutexes/eventuals, move/send/share rules,
closures, errors, child handles, stream backpressure, and cleanup on every exit.

**Workloads:** smoke 20 jobs; stress 10,000 jobs with up to 64 workers, diamond
DAGs, failed prerequisites, output-before-input child filters, 64-MiB streams,
early pipe closure, cancellation races, grandchild processes, and repeated
spawn/wait/terminate. Use harmless fixture-owned subprocesses only.

**Oracle:** independent DAG scheduler and lifecycle ledger; each runnable job
has one allowed terminal state, dependencies precede execution, output digests
match, and all owned descendants are reaped after cancel/timeout.

**Acceptance:** specifically reproduce the audit's synchronous stdin/output
deadlock shape; verify event/error identity, no orphan processes, no unrelated
PID signaling, and bounded worker/FD growth.
**Gate:** `make stress PROJECT=P12 TIER=nightly`.

### P13 — Language compiler and bytecode VM written in FOL

**Build:** a small expression/function language with lexer, parser, diagnostics,
scopes, type checks, bytecode compiler, interpreter, modules, and deterministic
execution fuel. It is an application, not a replacement FOL compiler.

**Features:** recursive data, entries, generic collections, closures/receivers,
standards, symbol tables, Unicode locations, recoverable syntax/type errors,
and ownership during graph/AST transformations.

**Workloads:** smoke 100 generated programs; stress 100,000 bounded programs,
1,000 modules in the interpreted language, deep expressions, long unary/power
chains in generated FOL fixtures, malformed source, and instruction-budget
exhaustion. Cap input nesting before dangerous host resource exhaustion.

**Oracle:** independent tree-walking interpreter of the guest language;
compare result, side-effect trace, and guest diagnostic spans. Separately
exercise FOL compiler crash safety with mutated FOL source in subprocesses.

**Acceptance:** bytecode and reference semantics agree, invalid guest programs
fail without corrupting later sessions, and malformed FOL cannot crash/hang
the compiler/LSP. A guest VM bug and a FOL compiler bug remain separate findings.
**Gate:** `make stress PROJECT=P13 TIER=nightly`.

### P14 — Multi-package SDK and generated command suite

**Build:** a useful schema/validation SDK with generic containers, data models,
format adapters, code generation, and several consuming CLIs. Distribute it
across real local/Git FOL packages with generated source and installed outputs.

**Features:** package namespaces, cross-package generics/receivers/standards,
diamond dependencies, build arguments, artifact scopes, mixed capability
models, source identities, caches, install prefixes, and tool trust policy.

**Workloads:** smoke 5 packages; stress generated forests of 20/100/500 packages
and 1,000/10,000/50,000 declarations. Include same-shaped generic instances,
two aliases of one repository, same alias in separate package scopes, moving
default branches, locked/offline operation, dependency cycles, and concurrent builds.

**Oracle:** independent package/manifest graph and expected generated APIs;
consumers compare SDK behavior against simple concrete implementations.
Kill owned builds at staged-publication boundaries and verify old outputs.

**Acceptance:** alias/lock round trips, true refresh, cache invalidation, missing
output rejection, source-location correctness, and relocated consumers.
Dependency-provided executables may not evade the existing trust policy.
**Gate:** `make stress PROJECT=P14 TIER=nightly`.

### P15 — Logicals policy and dependency-analysis engine

This is the dedicated **logic-programming project**: the Prolog-like part of
FOL, tested according to its actual Datalog contract. Section 9.2 defines the
required semantic/application matrix, and section 9.3 tests its proof bridge.

**Build:** a FOL policy service/CLI for role inheritance, deny rules, graph
reachability, dependency impact, and explanations using cross-package `rel`
and `log` declarations. Query immutable snapshots or explicit relation inputs;
do not silently invent incremental mutable-global rule semantics.

**Features:** recursive/mutual relations, stratified negation, relation
parameters, disjunction labels, typed columns, pure clause calls, optional
results, breaking arithmetic, query iteration, and proof explanations.

**Workloads:** smoke 100 rule/fact sets; stress 1,000/10,000/100,000 input facts
across varied sparse/dense shapes, duplicates and permutations, multiple
packages, empty relations, and rejected unsafe/unstratified rules. Declare an
output cap: a long-chain all-pairs closure is quadratic output, not a linear test.

**Oracle:** independent naive relational evaluator for bounded cases; exact
sets, derivation checks, and metamorphic checks at large sizes. Reuse the
repository's differential framework without treating one engine as two oracles.

**Acceptance:** query and compiled-runtime agreement, correct negation and
breaking-call behavior, linear iteration where promised, explicit resource
limits, and fresh-kernel checking for selected explanation theorems.
**Gate:** `make stress PROJECT=P15 TIER=nightly`,
`make stress-logic PROJECT=P15 TIER=nightly`, and
`make stress-logic-proof PROJECT=P15 TIER=nightly`.

### P16 — Verified integer/units/container algebra

This is the dedicated **mathematical theorem-proving project**, not just a
library with assertions. Section 9.1 defines its mathematics, Lean-kernel
compatibility, proof-search, and executable-reflection acceptance obligations.

**Build:** a reusable FOL library for checked fixed-width arithmetic, quantities,
intervals, bounded collections, and ordering/equality standards, accompanied
by useful runtime commands and nontrivial proofs of its actual implementation.

**Features:** all supported integer widths, generics, receiver methods, default
standard routines, lawful standards, records/options/lists, reflection, loops
with measures, tactics, logical predicates, and explicit axiom accounting.

**Workloads:** smoke 20 theorems and 1,000 evaluations; stress at least 200
nonredundant theorems and 1,000,000 generated evaluations. Include false claims,
overflow/underflow/division boundaries, transitive callee changes, same-shaped
generic types, and generic laws with per-instance reflection limits.

**Oracle:** independent widened/arbitrary-precision model, kernel rechecking,
and execution-versus-reflection comparison. Compare cold, cached, and
`--recheck` verdicts. Substitute fixture cache payloads with the same theorem
name but wrong proposition/kind; correct behavior is refusal or safe recheck.

**Acceptance:** no unintended user axioms, false statements rejected, proof
erasure preserves generated execution, and unsupported effects/floats/recursive
reflection yield explicit boundary diagnostics—not assumed proofs.
**Gate:** `make stress-proof PROJECT=P16`, `make stress-kernel TIER=nightly`,
and `make stress PROJECT=P16 TIER=nightly`.

### P17 — Image/audio processing and software rendering

**Build:** a FOL batch tool with PPM image and PCM WAV readers/writers, filters,
resampling, histograms, a small rasterizer, and parallel processing pipelines.
Use documented simple formats; do not quietly delegate all processing to C.

**Features:** arrays/vectors/grids, integer/float conversions, generic kernels,
buffer borrowing, slicing, bounds checks, worker transfer, errors, and binary I/O.

**Workloads:** smoke tiny golden images/audio; stress 4K images, 10-minute
bounded-channel PCM inputs processed in chunks, 1,000 small jobs, truncated
headers, overflow-sized dimensions, empty channels, NaNs/infinities where
accepted, and every small-buffer boundary.

**Oracle:** independent C/Rust implementations, exact integer pixels/samples,
specified ULP/absolute error for float paths, invariant checks, and perceptual
inspection of actual rendered outputs. Hashes alone do not demonstrate that
an image is the intended one.

**Acceptance:** output format reopens independently, frames/audio match the
contract, error paths release buffers, and streaming memory does not scale
with total input duration. Save representative images and inspect them.
**Gate:** `make stress PROJECT=P17 TIER=nightly`.

### P18 — Native geometry/event-processing SDK and plugin

**Build:** a useful FOL library exposing geometry calculations and a stateful
event processor to independent C applications. Ship static/shared variants,
headers, manifests, a loadable plugin sample, and a consumer distribution.

**Features:** scalars at every width, aligned/nested records, entries with
explicit discriminants, recoverable errors, borrowed strings, buffer pairs,
opaque linear handles, out-records, callback registration and teardown.

**Workloads:** smoke every API entry; stress 1,000,000 calls, 100,000 lifecycle
cycles, multiple consumers/threads under the stated contract, callbacks that
fail, stale handles, null/length inconsistencies, boundary numeric values,
default/versioned symbols, and compatible/incompatible ABI changes.

**Oracle:** independently compiled C consumers and reference geometry/event
model; actual layout probes, symbol inspection, error and release ledgers.
Use hermetic providers as well as the real installed binary.

**Acceptance:** GNU/musl and GCC/clang required matrix; actual `.a`, `.so`, `.h`,
checked ABI manifest, checksums, and provenance; archive relocation and FOL→C→FOL
round trip. Sanitizer positives and intentional violation controls must run.
**Gate:** `make stress-abi PROJECT=P18`.

### P19 — Interactive desktop physics sandbox

**Build:** a FOL 2D rigid-body/particle sandbox with broad-phase indexing,
contacts, deterministic replay, scene loading, keyboard/mouse control, and
actual rendering through a pinned SDL2 provider. FOL owns simulation and scene logic.

**Features:** mutable aggregates, ownership of graphs/resources, generics,
spatial containers, floats, callbacks/events including tagged C unions, timers,
recoverable asset errors, and clean window/resource teardown.

**Workloads:** smoke a scripted interactive scene; stress 100/1,000/10,000
bodies in controlled sparse/dense scenes, 10,000 replay frames, degenerate
shapes, extreme velocities, resize/input floods, and 100 open/close cycles.
Record simulation step size and distinguish algorithmic load from rendering load.

**Oracle:** analytic single-body/collision cases, independent small-scene
reference solver, conservation/tolerance invariants, deterministic replay,
and P17 frame comparisons where rendering is deterministic.

**Acceptance:** real application opens in an isolated display, scripted input
changes measured state, rendered screenshots are inspected, contacts are
checked against actual geometry, and resources return to baseline. This is
not engineering calibration or production-realism certification.
**Gate:** `make stress PROJECT=P19 TIER=nightly` with a declared display runner.

### P20 — Terminal source editor and project workbench

**Build:** a FOL terminal application with file navigation, editable buffers,
search, command execution, compiler diagnostics, formatting, and an LSP client
for FOL projects. It must remain responsive during analysis and child output.

**Features:** terminal/raw-mode cleanup, Unicode text positions, buffer data
structures, undo/redo, event queues, subprocesses, channels, cancellation,
filesystem changes, structured JSON-RPC, and cross-package navigation.

**Workloads:** smoke edit/build/fix workflow; stress 100 open documents,
1,000,000 edits across batches, split/malformed JSON-RPC frames, two unsaved
dependent files, saved/external dependency changes, supplementary Unicode,
compiler crash/restart, huge output, canceled requests, and rapid shutdown.

**Oracle:** independent buffer/edit model and a separate scripted stdio LSP
client. Compare compiler versus editor diagnostics, references and supported
rename results. Format twice and verify both idempotence and unchanged behavior.

**Acceptance:** real PTY sessions, inspected terminal captures, no stale
cross-file semantics, raw mode restored, child processes reaped, and bounded
latency/resource growth. Unsupported rename/range formatting must refuse
explicitly rather than apply guessed edits.
**Gate:** `make stress PROJECT=P20 TIER=nightly` plus `make stress-editor PROJECT=P20`.

## 9. Feature and interaction coverage

At harness creation, enumerate the current language/stdlib/intrinsic surfaces
from source registries and checked documentation, not this table alone. Record
every item in `coverage.json` as positive, negative/boundary, prerequisite, or
not applicable with a reviewed reason. No silent unassigned feature.

Each supported general-purpose family needs positive and negative coverage in
at least two genuinely different projects. Domain-specific features such as
MMIO and Wasm imports use their dedicated projects and independent controls.

| Family | Primary projects | Mandatory interactions |
|---|---|---|
| Lexing, Unicode, layout, precedence, malformed source | P13, P20, P05 | Deep unary/power/type chains; diagnostics after edit recovery |
| Integer widths, floats, coercions, overflow | P01, P16, P17, P19 | All widths × profiles; 32/64-bit targets; boundaries in C calls |
| Records, entries, aliases, arrays and containers | P01, P09, P13, P18 | Nested fields, empty values, same-shaped distinct types |
| Generic routines/types, receivers, constraints | P13, P14, P16, P18 | Cross-package instances × default methods × lawful standards |
| Protocol/blueprint/extended standards | P14, P16, P17 | Actual supported forms, conformance failures, no invented dynamic dispatch |
| Control flow, short-circuit, loops, return | P01, P12, P13, P16 | RHS effects × error exit × resource state merge |
| Errors, option/result shells, report, dfr/edf | P09–P12, P18, P20 | Inject each fallible boundary; exact cleanup order |
| Moves, loans, unique/shared/weak pointers | P03, P09, P13, P19 | Partial move × closures × nested aggregates × reinitialization |
| Linear resources and finalizers | P04, P10, P12, P18 | Named/anonymous/spawned bodies × and/or × branch/loop/error paths |
| Tasks, channels, select, mutexes, eventuals | P07, P08, P12, P20 | Shutdown × backpressure × cancellation × resource ownership |
| Logicals and relation iteration | P15, P16 | Negation × relation arguments × packages × breaking clause calls |
| Proofs, reflection, laws, cache and erasure | P16, P15, P01 | Generic receivers × source changes × cached/fresh checking |
| Core/memo/hosted capabilities | P01, P02, P04, P14 | Mixed-package transitive capability escalation must be rejected |
| Text, chars, codec, CSV, JSON/jsondoc, fmt | P05, P06, P10, P20 | Unicode boundaries × byte streams × error spans |
| Maps, sets, vecs, heap, grid, iterators | P09, P13, P17, P19 | Mutation/iteration × ownership × generic instances |
| Numbers, random, hash, time | P01, P11, P16, P19 | Fixed seeds, overflow, monotonic timing versus wall time |
| FS, paths, I/O, OS, sync, terminal | P08–P12, P20 | Interrupted publication × concurrent users × cleanup |
| Build graph, packages, locks, caches | P14, P18, P20 | Source/runtime/compiler/target/profile changes × cold/warm state |
| C import/export, callbacks, buffers, manifests | P10, P11, P18, P19 | Error and lifetime paths × GCC/clang × GNU/musl |
| LSP, Tree-sitter, formatting, explanations | All projects; P20 leads | Multi-buffer edits × Unicode positions × compiler parity |
| Toolchain installation and distribution | P14, P18, P20; all products | Clean home × relocated payload × interrupted install |

Use a generated pairwise covering array over applicable axes, plus hand-written
three-way tests for the dangerous combinations above. Record the actual
coverage array and seed; "pairwise tested" without the cases is not evidence.

### 9.1 Mathematical proofs and the Lean-theory system

Treat this as a first-class campaign track, not one checkbox under P16.
There are four different things to validate:

1. **Kernel:** `fol-kernel` implements Lean 4's type theory and checks terms.
2. **Prover:** `fol-proof` elaborates FOL propositions and runs tactics; the
   generated proof term still needs kernel acceptance.
3. **Reflection:** selected executable FOL code becomes a logical model whose
   outcomes must match the actual compiled implementation.
4. **Integration:** cached verdicts, ghost erasure, generic laws, packages,
   diagnostics, and editor goals must retain the same theorem identity.

This is not an assertion that the Lean executable implements FOL's prover,
that arbitrary Lean/mathlib libraries can be imported into FOL source, or that
the whole compiler/kernel/OS has been formally verified. The existing Lean
export reader is a kernel-validation interface, not general source interop.

#### M1 — A real mathematical library, not 200 renamed tautologies

P16 must contain at least 200 semantically distinct accepted theorems, with
coverage across all families below. Record the statement, proof dependencies,
axioms, proof size, elaboration steps, kernel fuel, and time/memory per theorem.
At least ten meaningful results per family are required; simple syntactic
variants and the same property instantiated at another width do not alone
satisfy a family's quota. Supporting lemmas count when independently useful.

| Mathematical family | Required examples and adversarial counterparts |
|---|---|
| Propositional logic | Implication composition, conjunction/disjunction, contradiction, equivalence; reject invalid converse and dropped assumptions. |
| Quantifiers and equality | Universal specialization, existential witnesses, substitution/congruence, dependent binders; reject wrong witness types and capture. |
| Natural-number induction | Addition/multiplication laws, recurrence invariants, structural induction; reject a missing or false induction step. |
| Integer arithmetic | Sign/absolute value, bounds, linear combinations, parity/gcd tightening; include true statements beyond current automation limits. |
| Divisibility and Euclidean algorithms | GCD identities, divisibility preservation, quotient/remainder with precise zero/sign conditions. |
| Ordered structures | Reflexivity, antisymmetry, transitivity, totality, min/max and interval containment; reject unlawful order implementations. |
| Inductive lists and trees | Append laws, reverse/length, traversal counts, tree shape invariants; exercise recursive and mutual inductive proofs. |
| Finite membership and relations | Membership preservation, inclusion, relation composition and reachability properties over arbitrary fact parameters. |
| Algorithmic invariants | Search bounds, partition/merge properties, loop accumulation and termination measures; distinguish ghost models from reflected algorithms. |
| Checked machine arithmetic | Every width's range, widening/narrowing, overflow/divide/index breaks, and exact return/report/break outcomes. |
| Generic lawful standards | Parameterized laws, receiver/default routines, two standards sharing a law name, concrete instances and invalid conformance. |
| Units and bounded containers | Dimension-preserving integer operations, capacity/length relationships, optional results, and bounds preserved by updates. |

Keep mathematical `nat`/`big` operations distinct from finite machine execution.
An identity over unbounded integers does not prove that compiled multiplication
cannot overflow. State preconditions or prove the relevant `.ret`, `.rpt`, or
`.brk` outcome. Floating-point theorems and effectful/recursive exec reflection
remain documented boundaries, not unchecked successes.

For every family include false theorems with explicit counterexamples, invalid
proof terms, and independently justified true statements that a specified
tactic strategy under fixed fuel cannot currently discharge. This is a limit
of that strategy, not a claim of unprovability in FOL's logic. Distinguish
tactic incompleteness, unsupported reflection, and resource exhaustion. If a
later strategy succeeds with a kernel-checked term, reclassify the former limit
as improved coverage rather than treating acceptance as a regression. A false
theorem must never be accepted. Kernel limits must produce bounded,
deterministic failure rather than accepting an unfinished proof.

#### M2 — Lean-compatible trusted-kernel stress

Base the harness on `lang/compiler/fol-kernel/tests/{rules,reduction,corpus,
lean_export,lean_core,fuzz}.rs`. Inventory every implemented kernel admission
and reduction rule, with valid and invalid controls:

- Universe parameters, `max`/`imax`, level constraints, and polymorphic constants.
- Bound/free variables, substitution and lifting, Pi/lambda/let terms,
  dependent applications, projections, and declaration dependencies.
- Definitional equality and beta/delta/zeta/iota/eta reduction, reducibility
  hints, proof irrelevance, opaque definitions, and accelerated primitives.
- Strict positivity, universe restrictions, mutual/nested inductives, recursor
  motives, constructors, generated declarations, and rollback after rejection.
- Quotient and equality-related kernel facilities even where FOL source has no
  public syntax for them; label these kernel-only tests.
- Huge naturals, string literals, deep sharing, malformed/sparse export indices,
  truncation, reordered dependencies, and declared reader/fuel limits.

Run the existing real Lean core export and the Lean Kernel Arena corpus.
The planning snapshot pins Lean `4.29.1` and `lean4export` commit
`caccfbebbc99077962b3321125b2375bb3fa22db` in `tests/lean_core.rs`; use that
verified pair initially, not an assumed newer exporter. Pin the arena revision
and all downloaded bytes too. Preserve the NDJSON/line-format distinction and
known exporter-order limits instead of blaming the kernel for an export defect.

Check equivalent curated statements independently with the pinned upstream
Lean toolchain, with explicit statement/type correspondence and axiom listings.
Where a Lean export is the shared artifact, require FOL kernel acceptance of
that exact artifact. Do not invent a nonexistent FOL-to-Lean proof exporter;
reverse export, if desired, is a separate prerequisite. Curated Lean sources,
exporter configuration, and expected declaration counts must be versioned.

**Acceptance accounting:** all required valid corpus rows must be accepted;
all designated invalid rows must be rejected for the intended semantic reason.
The current arena test counts valid acceptances but does not assert all of
them passed; the campaign must close that accounting gap. A timeout, empty
corpus, unreadable file, ignored test, or parser failure on a supposedly valid
export cannot satisfy kernel acceptance. Parsing corruption and semantically
invalid declarations are separate negative classes.

Run `make test-kernel` and the explicitly fetched/cached
`make test-kernel-corpus`, then the proposed `make stress-kernel`. Report
coverage and regressions, not a claim that corpus testing proves kernel soundness.

#### M3 — Prover, tactics, reflection, and trust-boundary stress

- Exercise every registered tactic, including `ind`/`cas` on mutual predicates,
  `rew`/`unf`, `smp`, `lia`, `evl`, and `clc`; inspect the final checked terms.
- Compare different proof strategies for the same proposition. Tactic failure
  must identify remaining goals; proof acceptance cannot depend on wall-clock
  timing or a stale environment left by a failed declaration.
- Test lawful standards generically and concretely, default implementations,
  qualified law names, phantom/same-shaped instances, and cross-package proofs.
- Compare reflected executable outcomes with actual generated programs over
  all applicable widths/profiles, loops with measures, strings/chars,
  records/options, and supported containers. Also test unsupported forms.
- Replay caches after source, transitive callee, generic context, compiler,
  prelude, and target-width changes. Check the cached statement, not only a
  kernel-valid term with the expected name. New 32-bit targets must not inherit
  a 64-bit proof model for architecture-sized integers.
- Prove erasure by comparing emitted executable artifacts at the defined layer:
  ghost/proof removal must preserve emitted Rust and runtime behavior. Do not
  demand byte-identical final binaries when build metadata makes that undefined.
- List all axioms, including foundational ones, separately from user
  `thm[axm]` declarations. P16's required claims may not gain new user axioms
  to pass. Explicit axiom tests are isolated, labeled controls; there is no
  `sorry`, unchecked proof import, or "test-only" admission bypass.
- Freeze approved axiom identities and statements per theorem or theorem
  family; unexpected foundational, generated, imported, or user dependencies
  fail acceptance rather than merely appearing in a report. Record quantified
  hypotheses separately from axioms. Do not replace an unconditional claim
  with an implication from inconsistent premises; provide assumption witnesses
  or consistency checks where feasible and explicitly label remaining assumptions.

**Scale:** smoke runs one valid and one invalid case from every group; nightly
runs the full mathematical library, full pinned kernel corpora, and at least
10,000 deterministic generated proof/export cases. Generated invalid cases
must actually violate their claimed rule; classify accidental valid mutants.
Use theorem/dependency DAG ladders of 100/1,000/10,000 declarations to measure
elaboration, term sharing, cache behavior, and resource limits separately from
the 200 meaningful mathematical results.

### 9.2 Logic programming: stress the actual Datalog system

The user-facing intuition is Prolog-like facts, rules, variables, and queries.
The executable language contract is more specific: **finite relations,
stratified negation, set-valued answers, and semi-naive fixpoint evaluation**.
It has no cut, first-solution commitment, general depth-first backtracking,
unrestricted term construction, or arbitrary recursive value invention.

Do not compare an unrestricted Prolog program's operational behavior with FOL
and label every difference a compiler bug. If a Prolog engine is added as an
extra oracle, constrain it to the shared finite subset, table recursion, align
negation/arithmetic semantics, and compare answer sets rather than answer order.
The independent naive evaluator remains the required baseline oracle.

#### L1 — Multiple useful rule workloads inside P15

P15 is one product with multiple rule packages and a common query/explanation
interface, not seven renamed projects:

| Workload | Real questions | Distinct stress |
|---|---|---|
| Family/organization knowledge graph | Ancestors, shared managers, indirect relationships | Recursive joins, existential projection, duplicate paths |
| Authorization policy | Role inheritance, effective permissions, explicit denial | Stratified negation and policy isolation |
| Package/dependency analysis | Transitive dependencies, affected consumers, cycles | Cross-package relations, shared subgraphs, topology changes |
| Compiler data-flow model | Reachable blocks and finite reaching-definition relations | Mutual recursion, sparse/dense fixpoints |
| Network topology | Reachability and allowed paths after disabled links | Explicit relation parameters and repeated snapshots |
| Configuration compatibility | Allowed component combinations, missing requirements | Many joins, antijoins, selective versus unselective queries |
| Bounded constraint puzzles | Small graph colorings or finite placement choices | Finite-domain combinatorics and predictable resource ceilings |

Constraint domains must be explicitly finite extensional inputs. Do not add a
general constraint solver, unification engine, or function-symbol generator
under the guise of testing existing Datalog. Exponential finite answer spaces
must hit declared ceilings predictably, not be advertised as cheap termination.

#### L2 — Semantic and optimizer matrix

Cover every Q-family rule and these successful interactions:

- Fully bound membership queries, one free column returning a set, several
  free columns returning a relation, repeated variables, and anonymous `_`.
- Empty inputs, duplicates, multiple derivations of one tuple, self-loops,
  mutual recursion, disconnected components, and multi-stratum negation.
- All accepted ordered column types, cross-width refusal, Unicode strings,
  tuple iteration order, cloning/borrowing, and memo/core capability boundaries.
- `and`/`or` normalization, labeled alternative constructors, existential scope,
  expression arguments, equality binding, and pure scalar/optional clause calls.
- Overflow, division/remainder by zero, `nil`, and breaking calls: the defined
  comparison/query behavior must agree across oracle, engine, and generated code.
- Fixed relation parameters through recursive components, differing argument
  instances, dependency exports, and the documented restriction on reading a
  dependency's parameterized `log` inside another rule.
- Mutable input relations passed explicitly from routines. After mutation,
  fresh queries must reflect the new supplied facts; rules must not acquire
  illicit access to ambient mutable state.

Negative suites pin Q1001–Q1007: unsafe variables, negative recursion,
recursive value invention, changing recursive relation parameters, arity,
invalid column types, and constructs outside the executable subset. Check
locations, cycle explanations, and `code explain`, not just rejection.

Metamorphic tests include fact/valid-goal/clause permutations, duplicate
insertion, alpha-renaming, and equivalent positive-rule decompositions.
Positive Datalog is monotone in added facts; a program using negation is not
generally monotone. Test each property only under its stated assumptions.
Relation iteration has a specified order; query equivalence compares sets
without incorrectly treating arbitrary oracle enumeration order as semantic.

#### L3 — Independent engines, scale, and budgets

For small and medium generated cases compare all of:

1. Independently implemented naive fixed-point evaluation.
2. `fol-logic`'s indexed/semi-naive evaluator.
3. Actual compiled FOL query execution through `fol-backend` and `fol-runtime`.

Use `lang/compiler/fol-logic/tests/differential.rs`,
`lang/execution/fol-runtime/tests/logic.rs`, and `test/v5_logic.rs` as starting
patterns. Reusing a query planner in both reference and candidate is not an
independent correctness check.

Preserve the existing `make test-logic` lane, including its 60,000-case
differential configuration. The campaign adds at least 100,000 generated
rule/input/query cases and 1,000 compiled end-to-end cases per nightly seed
set, with exact nonzero case accounting. Small cases favor diversity of rule
shape rather than repeating one transitive-closure program.

Scale facts and rule/dependency graphs separately. Measure input/output tuple
counts, intermediate join volume where observable, rounds, index builds,
runtime/compile time, and peak memory. Include selective/unselective joins,
high duplication, asymmetric fan-out, dense components, and many query
parameter instances. Guard against quadratic relation iteration and repeated
materialization, without misclassifying inherently quadratic output as a bug.

Termination on finite input is a semantic property, not a latency guarantee.
Record operation/output/fuel ceilings and bounded cancellation separately.
Engine tuple limits are not automatically limits on every intermediate join
operation, and host timeouts must remain infrastructure/failure outcomes.

### 9.3 The strongest combined test: executable logic with checked proofs

The logic engine and prover must not merely pass separately. Use the same
checked rule IR to generate runtime answers and kernel-checked explanations,
then compare both against the independent reference.

Required bridge cases:

1. Prove positive ground queries over constant relations using the generated
   derivation, then execute the query and observe the same answer.
2. Prove negative ground queries using the supported closed-world evidence;
   mutate the fact base and verify that obsolete absence evidence is refused.
3. Prove universal properties of a parameterized relation, such as edge
   inclusion and transitivity of reachability, by induction over its rules.
   These proofs quantify over arbitrary facts, not just the sampled database.
4. Exercise mutual inductive predicates, disjunction-derived clause labels,
   relation literals/arguments, and cross-package rule identities.
5. Include pure clause functions that return, yield `nil`, or break, checking
   the exact current logical interpretation against generated execution.
6. Tamper with a derivation premise, rule identity, tuple, negative certificate,
   source fingerprint, or theorem statement. A mismatched explanation must
   fail even when the contained term is valid for some other statement.

Closed-world absence is relative to a specified finite fact snapshot and its
rule semantics. It is not a proof that a fact can never hold for any future
database. Keep ground evaluation, inductive universal claims, and classical
logical negation distinguished in cases and reports.

**Bridge quota:** at least 100 distinct checked properties across the P15 rule
packages, plus 10,000 generated ground-query/derivation checks per nightly seed
set. Include valid and deliberately invalid certificates, and independently
account for both positive and negative query outcomes.

### 9.4 Use mathematics and logicals across the other projects

Do not quarantine the features into two artificial showcases. Assign useful
cross-project obligations while labeling exactly what each proof establishes:

| Projects | Proof/logic use | What is not automatically proved |
|---|---|---|
| P01/P02 | Reflected codec length/range/checksum invariants and pure controller transitions | Hardware timing, electrical behavior, or interrupt safety |
| P03/P04 | Ghost allocator/queue/scheduler model invariants; reflected pure helpers where supported | Correctness of privileged instructions, C RTOS, or the whole kernel |
| P06/P07 | Policy rules and no-unauthorized-access properties of the specified model | HTTP parser, authentication transport, or distributed exactly-once delivery |
| P09/P10 | Transaction-state/constraint models and pure record validation | Physical durability, SQLite implementation, or all effectful I/O |
| P12/P14 | Dependency reachability, valid build/job ordering, and generic SDK laws | OS scheduling, subprocess behavior, or atomic filesystem publication |
| P17/P19 | Integer bounds and discrete geometry helper proofs; logic-based scene constraints | Unsupported floating-point theorems or physical realism |
| P20 | Proof goal/axiom display, failed-proof edits, navigation and rename | Editor correctness inferred merely from the existence of a theorem |

Every claimed result records one of `KERNEL_CORPUS_CHECK`,
`REFLECTED_EXEC_THEOREM`, `ABSTRACT_MODEL_THEOREM`, or `DYNAMIC_PROPERTY_TEST`,
alongside the statement, assumptions, axiom dependencies, and covered source
identities. A proof of an abstract model becomes a claim about an application
only with an explicit implementation correspondence/refinement argument;
testing the correspondence is useful but not itself a universal proof.

The campaign may not describe an entire web service, firmware image, RTOS, or
kernel as formally verified merely because a few pure functions are proven.

## 10. Known audit leads to turn into first-class probes

These are hypotheses grounded in the planning snapshot, not preapproved fixes.
Reproduce and classify before changing code. A counterexample that does not
reach the suspected path is not a regression test.

| Lead and source anchor | Owning projects | Required probe |
|---|---|---|
| Short-circuit linear flow; `fol-typecheck/src/linear_analysis.rs`, `fol-lower/src/exprs/expressions.rs` | P10, P12, P18 | A release on a skipped RHS must not discharge an obligation. |
| Anonymous-body linear validation; `linear_analysis.rs::collect_routines` | P04, P10, P12 | A closure/spawned body that acquires a resource must release it on every path. |
| Cache theorem/source binding; `fol-proof/src/session.rs::replay_cached` | P16 | Same-name wrong-statement/wrong-kind export cannot prove current source. |
| Stdin-before-output draining; `fol-runtime/src/std.rs::run_input` | P12 | Large bidirectional child streams complete or time out cleanly; no deadlock. |
| Unary/power parser recursion; parser `primary_expression_parsers.rs`, `binary_expression_parsers.rs` | P13, P20 | Bounded diagnostic rather than stack overflow. |
| Default Git HEAD refresh; `fol-package/src/git.rs::resolve_revision` | P14 | Unqualified dependency advances after remote HEAD changes; locked fetch stays fixed. |
| Alias lock dedup; `fol-frontend/src/fetch.rs` | P14 | Two aliases share materialization without losing lock entries. |
| TCP decoding/mode/descriptor lifetime; `fol-runtime/src/std.rs` | P07, P08 | Split UTF-8, try-read concurrency, close/poll, reused-handle controls. |
| Document-only LSP overlays/cache; `fol-editor/src/workspace.rs`, `lsp/mod.rs` | P20, all editor lanes | Two unsaved dependent files and external changes produce fresh results. |
| Alias copy publication; `fol-frontend/src/fetch.rs::project_dependency_into_store` | P14 | Failure preserves old usable dependency rather than an empty/partial alias. |
| Compile action staging bypass; `fol-frontend/src/compile/mod.rs::run_compile_action` | P14, P18 | Real declared artifacts, not empty graph marker directories, are validated. |
| Release ordering and unexecuted kernel corpus | P18, P16 | Complete artifact staging before publication; explicit corpus lane evidence. |

Keep source errors, application implementation errors, compiler defects,
missing supported capabilities, intentionally unsupported features, and broken
test infrastructure as separate classifications.

## 11. Cross-cutting stress lanes

### A. Build, cache, and package state

Run cold/warm builds, repeated no-op builds, changed direct/transitive source,
changed runtime source, compiler identity, target, profile, flags, library
revision, and build arguments. Verify invalidation and output identity.
Corrupt/truncate/delete only fixture caches; demand safe rebuild or explicit
diagnostic, never stale success. Preserve wrong-target and mixed-profile negatives.

Run concurrent builds to both same and distinct destinations; inject failures
after each artifact stage. A primary binary's atomic rename does not establish
atomic publication of headers, manifests, generated sources, and libraries.

For dependencies, test alias collisions across package scopes, local and Git
diamonds, moved default branch, offline locked recovery, and unavailable
revisions. Use local fixture remotes during deterministic lanes, with explicit
test transport policy that cannot weaken production policy globally.

### B. Ownership, linearity, cleanup, and runtime failures

Generate illegal variants that change one move, borrow, release, receiver,
closure capture, return, `report`, deferred action, branch, or loop edge.
Valid examples must execute; invalid examples must fail for the intended reason.

Use event ledgers and counted native resources to verify cleanup order and
exactly-once discharge. Include empty containers, partial initialization,
panic/fault containment, early returns, cancellation, and provider errors.
Expected faults run in subprocesses; timeout/crash is not a successful rejection.

### C. Concurrency and I/O

Record operation histories, deterministic input seeds, and injected scheduling
points. Exact OS scheduling replay may be impossible: preserve histories and
repeat the scenario rather than claiming the seed reproduces every interleaving.

Sweep worker counts, small/full queues, closed receivers, interrupted waits,
timeout/cancel races, and repeated lifecycle operations. Test large stdin/stdout/
stderr simultaneously, fragmented sockets, half-close, and slow consumers.
Race tools may supplement these tests only where their instrumentation is valid.

### D. Proof and logic trust boundaries

The complete mandatory matrices are sections 9.1–9.4. P15 and P16 cannot be
accepted from the shorter project cards alone.

Compare cached and forced-fresh proof results, axiom inventories, and generated
code erasure. Modify direct/transitive dependencies, universe/generic context,
and source declarations; inject structurally valid but mismatched cache exports.
Keep kernel-admission tests separate from reflection correctness tests.

Run independent logic references, explanation/derivation checks, rule/fact
permutations, and expected rejections. Schedule `make test-kernel-corpus`
explicitly; the existing network workflow alone does not run it.

### E. Editor and diagnostics

Use the real `folc tool lsp` stdio process with framed JSON-RPC. Test open/change/
close/shutdown, multiple unsaved buffers, external changes, malformed messages,
UTF-16 positions, syntax-error recovery, dependency changes, goals/hover,
references, and supported rename classes. Check results, not cache-hit counts.

Every product's FOL source must survive formatting twice, Tree-sitter parsing,
and supported navigation. Compile/run after formatting and rename to prove
behavior preservation. Validate diagnostic family, source range, notes, and
`code explain` agreement; unsupported editor operations must remain explicit.

### F. Real artifacts and installation

Inspect product headers/sections/symbols, not only emitted source. For native
libraries, independently compile and run consumers from a relocated prefix and
an extracted archive. Verify checksums, target metadata, ABI compatibility,
and runtime loader behavior without checkout access or developer library paths.

Test toolchain manager selection, linked versus installed engines, project pins,
same-version concurrent install, interrupted replacement, and bad checksums in
a private `FOL_HOME`. Use local deterministic download fixtures, not mutable
public releases. Never replace the user's installed compiler.

### G. Sanitizers and hostile-input tools

Run current ASan/UBSan C-boundary lanes with positive and deliberate-violation
controls. The pinned stable Rust path does not instrument all generated Rust;
linking sanitizer runtimes is not whole-program sanitizer coverage. Record
exactly which objects and code paths were instrumented.

Add structured fuzzing for parsers, protocols, serialized artifacts, cache
readers, and project inputs. Follow minimized corpus cases with grammar-aware
source generation across feature intersections. An arbitrary-byte fuzzer alone
will mostly exercise the lexer and does not qualify as semantic coverage.

## 12. Platform, profile, and capability matrix

Maintain separate columns for compiler host, program target, execution runner,
C ABI certification, and product acceptance. Do not conflate them.

| Lane | Required scope and evidence |
|---|---|
| x86_64 Linux GNU | All applicable hosted projects; native execution, all four profiles. |
| x86_64 Linux musl | All applicable hosted projects, all four profiles, with target-correct providers and clean execution environment. |
| GCC and clang | Both independently build/consume supported C boundaries; no selection by whichever happens to exist. |
| AArch64 Linux | Extended, not part of the initial 20-project release denominator: candidate pure-FOL builds and real ARM runner/declared emulator execution. C ABI remains a named prerequisite until promoted. |
| Windows and macOS | Explicit target-promotion probes on supported toolchains; current rejections preserved. Full product claims require actual platform execution, not recognition of a triple. |
| Cortex-M bare metal | P02: new target/runtime, boot and device evidence; physical board is separately reported. |
| RTOS | P04: new target ABI and real RTOS task/ISR evidence. |
| RISC-V privileged | P03: new target/runtime and actual kernel/user isolation. |
| Browser Wasm | P05: 32-bit layout and two browser engines; not a native or WASI substitute. |

For each applicable product, test source capability boundaries in core, memo,
and memo+std variants. Unsupported combinations are negative tests, not
compile-success targets. `core` must not silently gain hosted capabilities
through a dependency. Architecture-sized types must change with the target,
not with the compiler's host.

The strict campaign requires all twenty products, both certified Linux lanes
where applicable, their C compiler matrix, and the dedicated P02–P05 runners.
Freeze the exact project × target × profile × runner rows in `manifest.json`
before implementation; "where applicable" is not a runtime skip decision.
P01 and P06–P20 require both x86_64 Linux targets and all four profiles for
their FOL products. Required external-provider variants must be supplied for
those rows, including SDL2; missing providers block the lane.

The GCC/clang × GNU/musl requirement applies to **hosted** native C boundaries
in P10/P11/P18/P19 and the corresponding dependent products. P04 instead
requires its G3 MCU ABI evidence and the RTOS port's explicitly pinned C
compiler/ABI; Linux ABI certification is neither applicable nor sufficient.
P02/P03/P04/P05 each require their new target in debug and release-safe first;
release-fast/release-small remain required promotion rows unless a reviewed
target policy rejects a mode explicitly before workload implementation.

Physical-board, AArch64, and additional OS promotions are explicit extended
obligations; absence must remain visible in reports and cannot be called
hardware/global platform certification. Promoting an extended lane adds
release requirements prospectively without erasing earlier missing evidence.

## 13. Safety and containment

- Run only against generated/synthetic data, loopback/private test networks,
  fixture remotes, disposable databases, and scratch filesystems.
- Servers bind loopback and use reserved ephemeral ports. No public-network
  load testing, real accounts, production databases, or external scanning.
- Boot experiments use QEMU with fixture disks and no host raw devices,
  privileged mounts, host-kernel modules, or writable host shares.
- Full-disk and power-loss tests use bounded volumes or disposable VM images.
  Never exhaust the host root filesystem to simulate failure.
- Hardware flashing, JTAG, power cycling, or physical actuators require
  separate explicit authorization. Initial firmware drives simulated outputs.
- Per-case process groups, deadlines, memory/PID/disk/log limits, and cleanup
  verification are mandatory. Kill only recorded descendants; do not use
  broad process-name matches or global cleanup commands.
- Give subprocesses a sanitized allowlisted environment. Preserve only needed
  tool paths; never copy user credentials or home configuration into artifacts.
- Copy project sources before mutation, rename, formatting, fault injection,
  or cache corruption. Do not mutate the checkout's canonical fixtures.
- Pin downloaded tools/providers/VM images/browser engines and validate their
  digests. Fetch explicitly, then run deterministic lanes offline.
- Hostile source and provider tests are isolated. A compiler crash preserves
  evidence and terminates that case; it must not take down the campaign runner.

## 14. Failure capture, reduction, and repair loop

For every failure create an immutable case record containing:

```text
case/project IDs; seed; workload size; source/fixture digests;
compiler/repository/sibling/tool revisions; dirty-tree identity;
compiler host; program target; profile; runner/provider versions;
exact argv and allowlisted environment; working directories;
stdout/stderr; exit code/signal; timeout classification;
expected versus actual result; oracle identity;
wall/CPU time; peak RSS; resource counters; produced artifact digests;
input/state/event history; emitted IR/Rust when useful;
boot/browser/PTY/ABI artifacts applicable to the case.
```

Then follow this sequence:

1. Replay the original failure from its manifest, without an unrecorded manual fix.
2. Classify application bug, FOL wrong-code/compiler/runtime bug, missing
   capability, documented rejection, flaky scheduling, or infrastructure failure.
3. Minimize source/modules/declarations/types/inputs/rules/event history while
   retaining the same failure signature. A changed parse error is not a reduced
   wrong-code bug. Preserve both original and minimized evidence.
4. Add a focused regression to the owning crate/integration suite; prove it
   fails for the original reason before the fix, where the old revision can be run.
5. Fix the owner, not a downstream shim. If a sibling owns it, follow the
   PARC/LINC/GERC revision chain and update FOL's checked pins and docs.
6. Rerun the minimized regression, original project workload, interaction
   neighbors, and relevant repository gates. Do not stop at the small test.
7. Update the findings ledger with affected surfaces, fix commit, evidence,
   remaining lanes, and whether the public contract changed.

Priorities: wrong proof attribution, miscompilation, unsafe resource behavior,
and data loss first; crashes/deadlocks and reproducibility next; performance,
diagnostic quality, and documentation follow. Resource exhaustion and security
findings remain private/local until the user approves any external disclosure.

## 15. Execution phases and dependencies

### Phase 0 — Inventory and preflight

- Confirm Git state and compare this plan's source facts against current code.
- Run the pinned baseline; classify unrelated failures without suppressing them.
- Enumerate supported/boundary surfaces and build `coverage.json`.
- Freeze external provider/oracle pins and proposed resource budgets.
- Probe G1–G4; retain current unsupported-target diagnostics as evidence,
  while opening explicit implementation prerequisites for the real products.

**Gate:** baseline logs, exactly 20 roster entries, complete capability inventory,
and a prerequisite ledger. Missing prerequisites cannot be recorded as passes.

### Phase 1 — Harness before scale

Implement the proposed Make interface, project manifest, isolated runner,
oracles, status/result schema, resource limits, artifact capture, reducers, and
reports. Add the harness self-tests before the first substantial project.

**Gate:** `make stress-harness-test` detects a deliberately wrong output, zero
selected cases, missing artifact, timeout, child leak, and corrupted report.
`make stress-list` emits precisely P01–P20. `make stress-preflight` has no hidden
network access. `make stress-release` fails honestly while projects are absent.

### Phase 2 — Compiler and semantic foundations

Implement P01, P13, P14, P12, P15, then P16 as dependencies allow. Start each
with an independent oracle and a useful vertical slice, then its negative and
large workloads. Run all-project editor probes as sources grow. G1–G4 advance
as separate prerequisite work, not replacements for the twenty applications.

**Gate:** each completed project passes its smoke/nightly commands; discovered
bugs have minimized regressions and the full workload passes after repair.

### Phase 3 — Stateful systems and native boundaries

Implement P08, P09, P10, P11, and P18. Use their byte/lifetime/publication cases
to stabilize the runtime and package boundaries before building complex UIs.

**Gate:** exact transport/storage results, failure-recovery evidence, full C
consumer matrix, and no unchecked lifecycle/resource drift.

### Phase 4 — User-facing products

Implement P06 after P10; P07 after byte-correct networking; P17, then P19;
P20 against the real editor/CLI pipeline. P05 begins its browser product once
G4 is usable. Preserve actual browser/display/PTY evidence.

**Gate:** functional scripted interaction, independently inspected rendered
outputs, persistence/restart behavior, and bounded resource/latency measurements.

### Phase 5 — Genuine non-hosted execution

Complete P02 through G1, P03 through G2, and P04 through G3. Run actual target
images. P05 must also finish its browser-native lane; do not leave all four
as permanent "future work" while calling the campaign complete.

**Gate:** `make stress-boot` for P02/P03/P04 and `make stress-browser PROJECT=P05`,
plus image/layout/linkage checks and project-specific behavioral oracles.

### Phase 6 — Saturation and distribution acceptance

Run the full cross-project covering array, large-source and large-data ladders,
24-hour scheduled soak, package/install/relocation matrix, fault injection,
fresh proof corpus, and pinned repository verification. Replay every retained
regression against the exact candidate compiler artifacts.

**Gate:** `make stress-release`, applicable `make verify-all`, and complete
machine-readable results for the same source and artifact identities. No
substitution of an older binary, different checkout, or easier test selection.

## 16. CI, statuses, and reporting

### CI tiers

| Tier | Frequency | Required scope |
|---|---|---|
| Harness | Every relevant change | Cheap deterministic self-tests; strict accounting and cleanup. |
| PR | Every compiler/runtime/tooling change | Smoke for every implemented runnable project, all minimized regressions, and affected deeper lanes. |
| Nightly | Scheduled | Large data/source workloads, seeds, concurrency/fault injection, browser/emulator lanes as implemented. |
| Soak | Scheduled/manual | At least 24 hours campaign exposure with declared per-project quotas; no idle-time inflation. |
| Release | Candidate release | Exactly twenty completed products and every required platform/profile/consumer gate, from clean artifacts. |
| Extended | Explicitly scheduled | Physical boards, additional OS promotions, broader device coverage; separately visible and never implied. |

During development, PR/nightly may return success for their declared implemented
scope, but must print `campaign incomplete: N/20` and list all blocked/planned
rows. They cannot emit the release success marker. Missing a case inside the
declared scope is always failure; quarantine is nonaccepting and visible.

### Status model

Project lifecycle: `PLANNED`, `PREREQUISITE`, `IMPLEMENTING`,
`IMPLEMENTED_UNVERIFIED`, `FAILING`, `ACCEPTED`.

Lane result: `PASS`, `FAIL`, `BLOCKED_CAPABILITY`, `BLOCKED_INFRA`,
`EXPECTED_REJECTION`, `NOT_APPLICABLE` with a reviewed reason.

Every lane also carries an evidence class: `native`, `emulated`, `browser`,
`physical-hardware`, or `static-negative`, plus the runner identity. Labels
such as `EMULATED_PASS` are rendered combinations of result and evidence
class, not additional inconsistent result values.

An expected rejection passes its negative test, not the positive product lane.
`NOT_APPLICABLE` cannot excuse P02 boot, P03 user isolation, P04 RTOS execution,
P05 browser Wasm, or any other defining product requirement. Changes to
required scope need an explicit decision, not a new skip predicate.

The report leads with:

1. What is finished and what is not: accepted/20, failing, blocked, unimplemented.
2. Compiler and artifact identities; exact included/excluded lanes.
3. Wrong-code/proof/resource/data-loss findings before cosmetic issues.
4. Feature and interaction coverage, missing cells, and negative-control status.
5. Per-project correctness, scale, timing, memory, cleanup, and artifact evidence.
6. Native/emulated/browser/hardware distinctions and unqualified platforms.
7. Remaining prerequisites, fix owners, and next reproducible commands.

## 17. Definition of done

The full campaign is complete only when all of these hold:

- [ ] Exactly P01–P20 exist as substantial FOL products with their own specifications.
- [ ] No defining application has been replaced by a host simulation or foreign implementation.
- [ ] G1–G4 are implemented and their actual runtime/target artifacts accepted.
- [ ] Every product has independent oracles, proven negative controls, and retained workload evidence.
- [ ] Coverage inventory has no unexplained holes; required pairwise and three-way cases ran.
- [ ] Positive, rejection, error, cleanup, malformed-input, and scale obligations all pass.
- [ ] Cold/warm caches and cached/fresh proofs agree with the source and target identities.
- [ ] The mathematical families, complete kernel rule/corpus matrix, logic workload matrix, and combined query/proof bridge in sections 9.1–9.4 pass with their required counts.
- [ ] Valid Lean corpus rows are accepted and invalid rows rejected; omissions, timeouts, and unsupported exporter inputs are separately reported rather than hidden in aggregate success.
- [ ] Formal claims distinguish reflected implementation proofs from abstract models and dynamic tests, with explicit statements, assumptions, source identities, and axiom inventories.
- [ ] Hosted native C products pass both certified Linux lanes and independent GCC/clang consumers; P04 passes its separately defined MCU ABI gate.
- [ ] Firmware/RTOS/kernel images actually boot; browser Wasm actually executes.
- [ ] GUI, browser, image, and terminal outputs were inspected, not merely generated.
- [ ] Resource budgets are explicit and met; every project completed its two-hour active soak and operation/lifecycle quotas, with at least 24 hours campaign elapsed time and no orphaned tasks/processes or unexplained growth.
- [ ] Package/update/lock, staging/publication, and installed/relocated artifact gates pass.
- [ ] Every discovered fixed bug has a minimized regression and its original project gate still passes.
- [ ] Required repository verification passes for the exact candidate revision; failures and optional lanes are not hidden.
- [ ] `make stress-release` reports 20/20 and fails if any required case or artifact is removed.
- [ ] Hardware and additional platform claims are limited to separately collected evidence.

### Stop and report rather than improvise when

- A real target needs an unplanned safety/ABI/runtime contract: add an explicit
  prerequisite and design decision; do not bypass certification or modify generated Rust.
- An oracle disagrees and neither side is independently justified: preserve
  the discrepancy; do not bless FOL output as the new expected result.
- Passing requires changing a semantic contract, shrinking workloads, hiding
  unsupported operations, broadening skips, or relaxing a resource budget.
- A task needs real credentials, public infrastructure, privileged host changes,
  physical device access, or destructive actions outside disposable fixtures.
- A proposed fix would move product logic into C/Rust/JS solely to evade a FOL bug.

Continue unrelated safe project work when one prerequisite is blocked. Keep
the blocked requirement visible, retain its reproducer, and never trade away
the embedded/kernel/browser projects to make the completion counter green.
