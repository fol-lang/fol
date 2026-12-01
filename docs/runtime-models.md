# Runtime Models

This document is the canonical runtime-tier matrix for FOL.

`fol_model` is selected per artifact in `build.fol`.

It is not:

- a source-file pragma
- an import convention
- a compatibility mode

It is:

- a semantic capability boundary
- a backend/runtime linkage boundary

Import reminder:

- only `std` is an importable source-level library namespace
- `core` and `memo` are compiler/runtime capability choices, not `use` targets

## The three concepts

Everything in this document reduces to three separate ideas. Keeping them
apart is what makes the model coherent:

1. **Declared capability mode** — the `fol_model` string on each artifact in
   `build.fol`. There are exactly two: `core` and `memo`.
2. **Bundled `std` dependency** — an explicit
   `build.add_dep({ alias = "std", source = "internal", target = "standard" })`
   declaration. It is a package dependency, never a third `fol_model`.
3. **Effective runtime tier** — what the artifact actually typechecks and
   links against. Derived, never written by hand:

| Declared mode | Package declares bundled `std`? | Effective API tier | `.echo` substrate |
|---------------|---------------------------------|--------------------|-------------------|
| `core`        | either; unavailable to this artifact | `core`       | forbidden         |
| `memo`        | no                              | `memo`             | forbidden         |
| `memo`        | yes                             | hosted APIs (`std`) | legal             |

The promotion in the last row is the one rule people trip over: declaring the
bundled internal `standard` dependency at package level upgrades a `memo`
artifact's effective API capability to hosted. A `core` artifact in the same
package remains `core`; it cannot import or use bundled std. The promotion is
what lets the bundled std wrappers (which are built on the hosted `.echo(...)`
primitive) typecheck — and it also legalizes direct `.echo(...)` in your own
hosted source as the raw substrate
(`examples/std_substrate_echo` pins exactly this). Style still says ordinary
hosted code goes through `std.io`, but legality is decided by the dependency
declaration, not the spelling.

The build output reports both halves explicitly, for example:
`capability_mode=memo, bundled_std=1/1`.

## Rust-oriented mental model

The closest Rust analogy is:

| FOL selection | Rust mental model | FOL source can use |
|---------------|-------------------|--------------------|
| `fol_model = "core"` | `#![no_std]` with `core` | fixed-shape, no-heap language facilities |
| `fol_model = "memo"` | `#![no_std]` with `core` plus `alloc` | `core` plus FOL heap-backed values |
| `fol_model = "memo"` plus bundled `standard` | hosted Rust with `std` | `memo` plus shipped hosted FOL APIs |

This is a capability analogy, not a target selection. `core` means that the FOL program has no
source-visible heap surface. The compiler, linker, frontend, generated process
entry adapter, and current Rust backend may still use build-host facilities as
implementation substrate. That substrate is not made available to FOL source.

Recommended style:

- spell `fol_model` explicitly when the artifact is `core`
- omit `fol_model` when the artifact is meant to take the default `memo`
- treat `core` and `memo` as capability choices
- treat bundled `std` as a declared internal dependency, not as a third model
- `graph.add_run(...)`, `fol code run`, and `fol code test` work for
  host-compatible `core` and `memo` artifacts without bundled `std`
- treat frontend process launching as build-host behavior, not as a
  source-language hosted capability

## Execution is a separate axis

`fol_model` answers which operations source code may express. The selected
machine target answers whether the frontend can launch the emitted artifact.
Those are independent checks:

| Artifact contract | Build | Run/test on a compatible host | Run/test on an incompatible host |
|-------------------|-------|-------------------------------|----------------------------------|
| `core`, no bundled std | yes | yes | rejected without an appropriate runner |
| `memo`, no bundled std | yes | yes | rejected without an appropriate runner |
| `memo`, bundled std | yes | yes | rejected without an appropriate runner |

The current frontend has no cross-target runner hook. It therefore rejects
`fol code run` and `fol code test` when the selected target cannot execute on
the host. Build the artifact normally and use an appropriate external runner
for that target. Declaring bundled `std` never fixes a target mismatch.

### Cortex-M board images

`graph.add_exe` can select the candidate AN386 board profile:

```fol
var image = graph.add_exe({
    name = "controller", root = "firmware/main.fol", fol_model = "core",
    target = "thumbv7em-none-eabi", board = "mps2-an386",
});
```

Build with `fol code build` inside the pinned Nix shell. Supported profiles
are `debug` and `release-safe`; the entry is a parameterless procedure
returning `non` without a recoverable error. The output roles
`firmware-image` and `link-map` identify the paired ARM ELF and map. The board
owns reset, the memory layout, SysTick, and UART0. Board images do not link
the hosted runtime and cannot be run or installed as host executables.
Native link inputs, C imports and sanitizers are not supported in this profile.

Procedures on this board can use:

| Intrinsic | Result |
|-----------|--------|
| `.board_ticks()` | Wrapping `u32` SysTick count in milliseconds |
| `.board_idle()` | Wait for an interrupt, then read the tick |
| `.board_uart_try_read()` | An octet as `int`, `-1` when empty, `-2` on overrun |
| `.board_uart_try_write(octet)` | `bol`: accepted, or false if invalid/full |
| `.board_stack_ok()` | `bol`: whether the stack sentinel is intact |

The initial profile implements fixed arrays, scalar literals and immutable
scalar globals, value records, and portable recoverable values. The backend
rejects unsupported lowered operations; a general hosted `core` program is
not automatically a board program. QEMU AN386 coverage does not establish
physical-board timing or behavior.

### RISC-V supervisor images

Use `target = "riscv64gc-unknown-none-elf"` with
`board = "qemu-virt-rv64"` for QEMU's single-hart `virt` board and OpenSBI.
The artifact has the same public ELF/map roles and checked profiles. The
supervisor entry is at `0x80200000`. The board validates the boot DTB,
configures the SBI timer, and enables supervisor-only page mappings with
read-only code, unmapped stack guards and a separate trap stack. The
device intrinsics use UART0 and the supervisor timer; returning from
`main` requests SBI shutdown instead of a host process exit.

The ELF uses the target's LP64D ABI, but the current supervisor context
does not enable or save floating-point registers. The backend refuses
FOL floating-point values in this board profile.

The RV64-only device intrinsics expose two integer-context slots with
separate Sv39 roots. User code starts at `0x10000` (RX), private data
starts at `0x20000` (RW, non-executable), and the initial stack pointer
is `0x21000`. The supervisor and the physical frame window are not
user-accessible. The FOL program owns frame selection, scheduling, and
the syscall policy; the board owns address translation and transitions.
These intrinsics use one-based task slots:

| Intrinsic | Result |
| --- | --- |
| `.board_user_create(slot, code_frame, data_frame)` | Reserve two distinct aligned frames and zero them. |
| `.board_user_push(slot, word)` | Append one unsigned 32-bit code word in little-endian order before sealing. |
| `.board_user_seal(slot)` | Publish the code and data mappings for a nonempty task. |
| `.board_user_run(slot, timebase_ticks)` | Run a slice (50–10,000,000 ticks); return 1 for a user ecall, 2 for a timer, 3 for another trap, or -1 if not runnable. |
| `.board_user_event(slot, field)` | Read the last trap: 0–2 are `a0`–`a2`, 3 is `a7`, 4 is the user PC, 5 is the raw cause, and 6 is the trap value; invalid queries return -1. |
| `.board_user_reply(slot, status, word)` | Resume a pending ecall with status in `a0` and a word in `a1`. |
| `.board_user_remove(slot)` | Revoke mappings, zero frames, and clear the task context. |

Except where noted, the intrinsics return a boolean success flag. A task
cannot resume after a fault or while its ecall requires a reply. A raw trap
word in `.board_user_event` is returned as an `int` with the same bits;
`-1` is not an out-of-band value for a valid register field.

### Browser Wasm modules

An executable whose build target is `wasm32-unknown-unknown` and whose
model is `core` produces a browser module, not a hosted binary or a board
image. The supported build modes are debug and release-safe. The public
outputs are an atomically published `.wasm` and `.wasmabi.json`. The
receipt binds the module SHA-256 and reports its ABI and memory contract.

The entry is `pro[] main(op, a, b, c: int): int` with no recoverable
error. The only public exports are `fol_abi_version() -> i32` (version
1) and `fol_dispatch(i64,i64,i64,i64) -> i64`. Use JavaScript `BigInt`
for those dispatch arguments and results. The module has no imports,
no implicit start, and no exported memory. It uses one private,
unshared wasm32 memory with four initial pages and a 512-page ceiling.
The compiler validates the linked interface before publishing it.

These browser-only intrinsics expose an indexed arena to FOL, not a
raw pointer to the application or the browser:

| Intrinsic | Result |
| --- | --- |
| `.browser_resize(words)` | Change the arena length; return false on an invalid length or failed growth. Shrunk words are cleared before reuse. |
| `.browser_len()` | Current logical length in signed 64-bit words. |
| `.browser_pages()` | Current physical linear-memory page count. |
| `.browser_get(index, fallback)` | Read a word; return the supplied fallback when the index is invalid. |
| `.browser_put(index, value)` | Write a word if the index is in bounds; return whether the write happened. |

The arena holds at most 3,145,728 words. Shrinking does not reduce
the Wasm memory page counter. A runtime assertion failure traps; the
host must treat the instance as failed rather than continuing with
partially updated state. Native linkage, install directives and the
Linux C ABI are not part of the browser contract. See the [Rust Wasm
target](https://doc.rust-lang.org/rustc/platform-support/wasm32-unknown-unknown.html)
and the [WebAssembly memory grow intrinsic](https://doc.rust-lang.org/stable/core/arch/wasm32/fn.memory_grow.html).

## Artifact source scopes

An artifact's `root` selects both its entry file and its compilation scope.
For an artifact-targeted build, the frontend:

1. resolves and canonicalizes `root` relative to the package root
2. requires the resolved root to be a source file inside that package
3. recursively parses the directory containing that root
4. checks that whole source directory under the artifact's `fol_model`

The containment check follows the resolved path, so `..` paths and symlinks
cannot be used to make an artifact root escape its declaring package.

This directory-scoped compilation is also the mixed-model isolation boundary.
Artifacts declared with different public models (`core` versus `memo`) must
use disjoint source directories. Two scopes overlap when they are the same
directory or when either directory contains the other; the frontend rejects
that graph instead of silently checking `core` source as `memo`. Sibling
directories such as `core/`, `memo/`, and `app/` are the intended layout.

Commands that need to compile an entire package under one model still reject a
mixed-model package. Select an exact artifact or its named build step, or split
the artifacts into separate package members.

## Tiers

### `core`

Meaning:

- no heap
- no source-level hosted OS/runtime APIs
- executable artifacts are allowed

Allowed language surface:

- scalars: `int`, `flt`, `bol`, `chr`
- arrays: `arr[...]`
- records, entries, aliases
- routines and method sugar
- control flow
- compile-time ownership and move checking
- lexical borrowing (`var[bor]`, `#owner`, `!borrow`)
- `dfr` and error-only `edf`
- typed `ptr[...]` declarations for analysis (but not allocating `&value`)
- `opt[...]`, `err[...]`
- array `.len(...)`
- `panic(...)`

Forbidden surface:

- `str`
- `vec[...]`
- `seq[...]`
- `set[...]`
- `map[...]`
- `rel[...]` relations and the `log` rule sets that read them
- `.echo(...)`
- processor and other hosted language APIs

Choose `core` when:

- the FOL source/API contract must avoid heap-backed values and operations
- the artifact should be valid for embedded-first targets
- arrays and plain records are enough
- source-visible console and OS APIs are not part of the contract

Allowed example:

```fol
fun[] checksum(values: arr[int, 3]): int = {
    return .len(values) + values[0];
};
```

Forbidden example:

```fol
fun[] label(): str = {
    return "core-nope";
};
```

### `memo`

Meaning:

- heap-backed runtime facilities
- still no source-level hosted OS/runtime APIs
- executable artifacts are allowed

Adds:

- `str`
- `vec[...]`
- `seq[...]`
- `set[...]`
- `map[...]`
- `rel[...]` relations and the `log` rule sets that read them
- `@var` / `var[new]` owned heap allocation
- unique/shared pointer construction with `&value`
- dynamic/string `.len(...)`

Still forbidden **unless the bundled internal `standard` dependency is
declared** (which upgrades the effective API tier to hosted):

- `.echo(...)`
- `[>]` spawn, `chn[...]`, `select`, and `[mux]` routine parameters
- `| async` and `| await`
- process/console/filesystem/network services

Choose `memo` when:

- the artifact needs strings or dynamic containers
- the artifact still should not depend on source-visible hosted OS/runtime APIs
- you want to keep heap usage explicit in `build.fol`

Allowed example:

```fol
fun[] label(prefix: str, extras: ... str): str = {
    return prefix + extras[0];
};
```

Forbidden example (a `memo` artifact with no bundled std dependency):

```fol
pro[] main(): int = {
    .echo("memo-nope");
    return 0;
};
```

## Bundled `std`

`std` is not a third `fol_model`.

It is the bundled standard-library package shipped with FOL.

Projects opt into it explicitly in `build.fol`:

```fol
build.add_dep({
    alias = "std",
    source = "internal",
    target = "standard",
});
```

Then source code imports it through the declared dependency alias:

```fol
use std: pkg = {"std"};
```

## Quick selection rule

- pick `core` first if the artifact can stay array-only and no-heap
- move to `memo` when you actually need `str` or dynamic containers
- add bundled `std` only when the package genuinely needs shipped
  hosted-library wrappers or V3 processor facilities

The intent is to keep capability growth and dependency growth explicit.

Executable-artifact examples that build and run without bundled std:

- `examples/core_run_min`
- `examples/memo_run_min`

These examples declare graph run targets and execute through the ordinary
frontend path. Their `core` or `memo` tier constrains which APIs the source may
use; it does not prevent the toolchain from launching the resulting
host-compatible executable.

Hosted std examples with explicit bundled dependency:

- `examples/std_bundled_io`
- `examples/std_substrate_echo`

## `build.fol` recipes

Use `core` when an executable can stay fixed-shape and no-heap. Declaring a
run step does not widen its capability:

```fol
pro[] build(): non = {
    var build = .build();
    build.meta({ name = "core_app", version = "0.1.0" });
    var graph = build.graph();
    var app = graph.add_exe({
        name = "core-app",
        root = "src/main.fol",
        fol_model = "core",
    });
    graph.install(app);
    graph.add_run(app);
    return;
};
```

Move to `memo` when the executable itself genuinely needs heap-backed strings
or dynamic containers. `memo` is the default, so omitting `fol_model` is
equivalent to spelling `fol_model = "memo"`:

```fol
pro[] build(): non = {
    var build = .build();
    build.meta({ name = "memo_app", version = "0.1.0" });
    var graph = build.graph();
    var app = graph.add_exe({
        name = "memo-app",
        root = "src/main.fol",
    });
    graph.install(app);
    graph.add_run(app);
    return;
};
```

Add bundled `std` only when source needs shipped hosted-library wrappers or
processor facilities. The dependency is declared on `build` before taking the
graph; the artifact remains a `memo` artifact:

```fol
pro[] build(): non = {
    var build = .build();
    build.meta({ name = "hosted_app", version = "0.1.0" });
    build.add_dep({
        alias = "std",
        source = "internal",
        target = "standard",
    });
    var graph = build.graph();
    var app = graph.add_exe({
        name = "hosted-app",
        root = "src/main.fol",
        fol_model = "memo",
    });
    graph.install(app);
    graph.add_run(app);
    return;
};
```

The hosted source then imports the declared alias with
`use std: pkg = {"std"};`. `std` is not an accepted `fol_model` value.

Direct boundary reminder:

- a `core` artifact must not declare `str`, `seq`, `vec`, `set`, or `map`
- a `memo` artifact without the bundled `standard` dependency must not call
  `.echo(...)`
- a `core` or `memo` artifact may declare an executable, a graph run target,
  and test artifacts without bundled `standard`
- `fol code run` and `fol code test` may launch those host-compatible artifacts;
  target compatibility is independent of bundled-std API legality

Transitive boundary reminder:

- a `core` artifact still cannot consume heap-backed API from a `memo`
  dependency
- a `core` artifact cannot consume bundled `std` APIs, even when a sibling
  `memo` artifact caused the package to declare the dependency
- a `memo` artifact cannot consume bundled `std` APIs unless the bundled
  internal `standard` dependency was declared
- a `memo` artifact with bundled `std` may consume both `core` and `memo`
  dependencies in one graph

## Transitive boundary rule

Capability legality is checked at the consuming artifact boundary, not only at
the dependency's own artifact boundary.

That means:

- a `core` artifact cannot consume heap-backed API from a `memo` package just
  because the dependency itself was declared with `fol_model = "memo"`
- a `core` artifact cannot reach `.echo(...)` through bundled `std`, regardless
  of other package artifacts
- a `memo` artifact cannot reach `.echo(...)` indirectly through bundled `std`
  unless the package declared internal `standard`
- a `memo` artifact with bundled `std` may consume `core` and `memo` packages
  in the same graph

The consuming artifact model always wins.

## Guarantees by capability

| Declared mode | Heap | Host-compatible execution | Hosted language APIs | Typical artifact shape |
|---------------|------|---------------------------|----------------------|------------------------|
| `core`        | no   | yes                       | no                   | embedded logic, fixed-shape libs, no-heap executables |
| `memo`        | yes  | yes                       | only with explicit bundled `std` | heap utilities, alloc-like executables, bundled-std consumers |

## Current implementation status

Implemented today:

- `.echo(...)` requires hosted std support; declaring the bundled internal
  `standard` dependency on a `memo` artifact provides it (the whole
  consuming workspace typechecks at the hosted API capability)
- `str`, `vec`, `seq`, `set`, and `map` are rejected in `core`
- array `.len(...)` stays valid in `core`
- scalar bitwise intrinsics are available in `core`, `memo`, and hosted artifacts;
  they use the active runtime tier and do not require the bundled `std` dependency
- dynamic/string `.len(...)` requires `memo`
- ownership and lexical borrowing are checked in every model
- pointer type declarations are analyzable in `core`, while `&value`, owned
  allocation, and pointer construction require the public `memo` mode; a
  bundled std dependency may further raise that artifact's effective API tier,
  but it is not an alternative model and never makes those forms legal in
  `core`
- all processor surfaces (`[>]`, channels, `select`, mutex parameters,
  `async`, and `await`) require hosted `std`
- routed `run` / `test` accept host-compatible `core` and `memo` artifacts
  without bundled `std`; the dependency is required only when source uses its
  hosted APIs
- emitted Rust imports the matching internal runtime module
- public `fol_model = "memo"` currently maps to the internal heap runtime
  module `fol_runtime::memo`
- packages import bundled `std` only through explicit internal dependency
  declaration

## Runtime export contract

The backend should treat the three runtime modules as intentionally different
public surfaces.

Executable entry and recoverable process-outcome adaptation are backend-only
substrate shared by every tier. The generated wrapper calls the separate
`fol_runtime::process` adapter directly; `core`, `memo`, and `std` do not
re-export it as source-language capability.

- `fol_runtime::core`
  - no heap-backed types
  - no source-visible hosted hooks like `.echo(...)`
  - executable wrappers may pair it with `fol_runtime::process`
- internal heap runtime module
  - heap-backed strings and dynamic containers
  - still no source-visible hosted hooks like `.echo(...)`
  - executable wrappers may pair it with `fol_runtime::process`
- `fol_runtime::std`
  - hosted hooks such as `.echo(...)`
  - OS-thread spawn, channels, selection, mutex, and eventual support
  - memo-tier heap types re-exported for host artifacts

Backend authors should not import a wider tier than the lowered artifact
actually requires. `core` emission should stay `core`-only. `memo` emission
currently routes through the internal heap runtime module and must not silently
widen to `std`. `std` is the only tier whose source may reach hosted language
APIs. Backend process entry and frontend host-tool launching are orthogonal to
that source-language gate.

## Editor note

The editor should follow the same model split.

The intended contract is:

- LSP semantic diagnostics should come from the real compiler pipeline
- `fol_model` should affect editor diagnostics and completion the same way it
  affects `fol code build`
- tree-sitter grammar and structural capture layout stay hand-authored
- repetitive editor name lists are compiler-derived, not manually copied

This means adding a language feature should not require a second semantic
implementation in `fol-editor`. Only syntax-structure changes should normally
need targeted tree-sitter or editor UX updates.

## Mixed-package build example

This is the checked-in shape from `examples/mixed_models_workspace`. The
package-level bundled dependency raises the effective API tier of its `memo`
artifacts, while `corelib` remains `core`. `graph.add_run(tool)` only selects a
runnable graph artifact:

```fol
pro[] build(): non = {
    var build = .build();
    build.meta({ name = "mixed_models_workspace", version = "0.1.0" });
    build.add_dep({ alias = "std", source = "internal", target = "standard" });
    var graph = build.graph();
    var corelib = graph.add_static_lib({
        name = "corelib",
        root = "core/lib.fol",
        fol_model = "core",
    });

    var memolib = graph.add_static_lib({
        name = "memolib",
        root = "memo/lib.fol",
        fol_model = "memo",
    });

    var tool = graph.add_exe({
        name = "tool",
        root = "app/main.fol",
        fol_model = "memo",
    });
    graph.install(corelib);
    graph.install(memolib);
    graph.install(tool);
    graph.add_run(tool);
    return;
};
```

## Example packages

- `examples/core_blink_shape`
- `examples/core_dfr`
- `examples/core_records`
- `examples/core_surface_showcase`
- `examples/core_run_min`
- `examples/memo_defaults`
- `examples/memo_containers`
- `examples/memo_collections`
- `examples/memo_surface_showcase`
- `examples/memo_run_min`
- `examples/std_cli`
- `examples/std_bundled_fmt`
- `examples/std_bundled_io`
- `examples/std_explicit_pkg`
- `examples/std_alias_pkg`
- `examples/std_echo_min`
- `examples/std_logtiny_git`
- `examples/std_named_calls`
- `examples/std_surface_showcase`
- `examples/std_terminal_hooks`
- `examples/mixed_models_workspace`

Negative example packages:

- `examples/fail_core_heap_reject`
- `examples/fail_memo_echo`
- `examples/fail_core_alloc_boundary`
- `examples/fail_core_std_import`
- `examples/fail_memo_std_missing_dep`
