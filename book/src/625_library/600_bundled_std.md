# Bundled Std

FOL ships its standard library source with the toolchain.

Current phase:

- bundled `std` ships 25 FOL modules under `lang/library/std/`
- during `fol code check` and `fol code build`, the frontend loads only the
  `std::*` submodules referenced by the package (and its `loc` siblings and
  transitive `std` dependencies); set `FOL_FULL_STD=1` to force loading all 25
  modules (the LSP always loads all 25 for completions)
- only actually shipped public names should be documented as available
- internal runtime rename work is implementation cleanup, not a new public
  library tier

Finalized design contract:

- public capability modes are only:
  - `core`
  - `memo`
- omitted `fol_model` defaults to:
  - `memo`
- bundled standard-library package identity is:
  - `standard`
- the normal dependency alias in user projects is:
  - `std`
- source code should reach bundled std through the dependency system with `pkg`
  imports, for example:
  - `use std: pkg = {"std"};`
- `graph.add_run(...)` may declare a run target independently of std-library
  presence
- building or checking an executable `core` or std-free `memo` artifact does
  not require bundled std
- running or testing a host-compatible `core` or `memo` artifact does not
  require bundled std
- bundled std gates source-visible hosted APIs, not artifact execution
- launching artifacts and system tools is frontend/build-host behavior and is
  orthogonal to `fol_model`
- target compatibility is also orthogonal: a cross-target artifact still needs
  an appropriate runner, and bundled std does not make it host-executable

Normal build usage:

- users do not download `std` separately
- users add the bundled standard library explicitly in `build.fol`:

```fol
build.add_dep({
    alias = "std",
    source = "internal",
    target = "standard",
});
```

Implementation split:

- `core` and `memo` remain capability tiers the compiler enforces
- `std` is the importable bundled library and should grow mostly in FOL

## What the dependency changes

The internal dependency declaration is package-level. For a `memo` artifact it:

- makes the dependency alias available to `use std: pkg = {"std"};`
- raises the artifact's effective API tier so hosted FOL APIs are legal
- links the hosted runtime surface required by those APIs

It does not:

- create a third `fol_model`
- widen a `core` artifact in the same package
- grant permission to run or test an artifact
- make a foreign machine target executable on the build host
- import `std` into source automatically

The Rust-oriented analogy is `core` for a `no_std`-style fixed-shape source
surface, `memo` for the same source model plus alloc-like heap facilities, and
the explicit bundled dependency for hosted FOL APIs. This analogy describes
the FOL source contract, not whether compiler or backend implementation code
uses host facilities internally.

## What Ships With FOL

The FOL distribution should be read as three separate pieces:

- compiler and runtime substrate:
  - parser
  - resolver
  - typechecker
  - backend
  - runtime-owned `core` and `memo` capability support
- bundled library source:
  - `lang/library/std`
- optional external dependencies:
  - added through `.build().add_dep(...)`
  - bundled std uses the same dependency surface with `source = "internal"`

Dependency distinction:

- bundled std:
  - `source = "internal"`
  - `target = "standard"`
  - usually `alias = "std"`
- external packages:
  - `source = "loc" | "pkg" | "git"`
  - examples like `examples/std_logtiny_git` stay ordinary external dependencies
  - they do not replace or implicitly provide bundled std

Import rule:

- only `std` is imported from source code as a dependency alias
- `core` and `memo` are selected through `fol_model`, not imported

An explicit `--std-root <DIR>` override may still exist for development and testing, but it is not the normal user path.

## Where Bundled Std Physically Lives

Two separate roots are involved, and they resolve differently.

The **std root** (where the `standard` package's sources live):

1. an explicit `--std-root` flag or `FOL_STD_ROOT`
2. a `std_root` declared in `fol.work.yaml`
3. **`std/` next to the running `folc` binary** — the installed toolchain
   layout (`$FOL_HOME/toolchains/vX.X.X/{folc, std/}`) managed by
   `fol self`, which makes a released toolchain fully self-contained
4. the source-tree path compiled into dev builds (`lang/library/std`)

The **package store root**, which is what `use std: pkg = {"std"}` resolves
through, has its own chain — explicit → declared → `<project>/.fol/pkg` →
`$FOL_HOME/pkg` → the toolchain's bundled store — with the last three skipped
unless they actually contain packages. `.fol/pkg` belongs to *that* chain, not
to std-root resolution.

The runtime library has no root to resolve: it is embedded in `folc`. See the
book's Toolchain Management
chapter for the full `fol` / `folc` split and the release asset contract.

## Shipped Modules

The bundled standard library ships 25 modules under `lang/library/std/`
(`fmt` uses `fmt/root.fol` as its entry file; the remaining modules use `lib.fol`):

- `std::chars` — ASCII and Unicode character classification, width, and conversion
- `std::codec` — hex and Base64 encoding/decoding (text and bytes), and CRC-32
- `std::csv` — RFC 4180 2D CSV/TSV parsing and encoding
- `std::fmt` — number and text formatting and column alignment (`fmt/root.fol`)
- `std::fs` — RAII `File`, typed `Error`, streaming, locking, metadata, walk, and inotify
- `std::grid` — 2D grid indexing and neighborhood helpers
- `std::hash` — SHA-256, FNV-1a, SipHash, constant-time compare, and `secure_zero`
- `std::heap` — stack/queue/min-heap helpers plus `Queue`, `Deque`, and `PriorityQueue`
- `std::io` — standard output/error helpers, raw key input, `BufReader`, and `BufWriter`
- `std::iter` — eager map, filter, fold, zip, enumerate, flat_map, partition, and group_by
- `std::json` — recursive `Value` tree parser, path queries, `stringify`, and `pretty`
- `std::maps` — map queries, updates, filter, map_values, and tally utilities
- `std::math` — constants, scalar/float/trig/bit math, statistics, and verified bits/rationals/geometry
- `std::net` — RAII TCP/UDP sockets, non-blocking I/O, multicast, DNS, and network interfaces
- `std::os` — unified `Error`, arguments, environment, `Command` builder, RAII `Child`, signals, and host info
- `std::path` — POSIX path joining, splitting, normalization, and relative paths
- `std::proof` — reusable proof lemmas for standard-library routines
- `std::rand` — deterministic xorshift64* PRNG, distributions, generic sampling, and OS randomness
- `std::sets` — typed `Set[T]` over sorted unique vectors
- `std::strn` — string slicing, search, UTF-8 metrics, splitting, wrapping, and normalization
- `std::sync` — counters, `AtomicInt`/`AtomicBool`/`AtomicU64`, `Once`, `WaitGroup`, `Semaphore`, and `WorkerPool`
- `std::term` — RAII `RawMode`, terminal dimensions, and PTYs
- `std::time` — `Duration`, `Instant`, `DateTime`, RFC 3339, clocks, and sleep
- `std::unix` — Linux/POSIX descriptors, epoll, AF_UNIX, RAII `Mmap`, `IoBuf`, and `IoUring`
- `std::vecs` — sorting, custom comparators, searching, slicing, chunking, and windowing

See the sibling chapters in this section (`100_text.md` through `500_system.md`)
for the complete routine signatures of every exported `std` function.

Current rule:

- `.echo(...)` remains the low-level hosted substrate
- `std::io` is the bundled public wrapper over that substrate
- executable artifacts can be built, run, and tested without bundled std
- the explicit bundled dependency is required when source code uses
  `std`-backed hosted APIs, not merely because the frontend executes a binary

Cross-target execution remains separate. The current frontend rejects
`fol code run` and `fol code test` for a target that cannot execute on the
host; use an appropriate external runner for that artifact. Adding bundled
std does not change target compatibility.

Canonical bootstrap example packages:

- std-free executable artifacts that use the normal build/run route:
  - `examples/core_run_min`
  - `examples/memo_run_min`
- bundled-std consumers:
  - `examples/std_bundled_fmt`
  - `examples/std_bundled_io`
  - `examples/std_explicit_pkg`
  - `examples/std_alias_pkg`
  - `examples/std_substrate_echo`

Older hosted std examples should use bundled std modules when one already exists.
That means current echo-based examples should prefer `std.io` instead of calling
`.echo(...)` directly unless the example is explicitly about the primitive
substrate.

The one explicit raw-substrate example is:

- `examples/std_substrate_echo`

No other shipped example should use raw `.echo(...)` when an equivalent bundled
`std.io` wrapper already exists.

## Editing Bundled Std

Normal local iteration should edit:

- `lang/library/std`

Normal compiler and CLI flows should pick it up automatically without extra flags.

Use an explicit `--std-root <DIR>` override only when you deliberately want to:

- test an alternate std checkout
- isolate resolver/import behavior with a synthetic std tree
- compare bundled std against a temporary experimental root

That override is for development and tests. It is not the normal user workflow.

## Shipped V2 Example Execution

The shipped executable `V2` examples that use bundled `std` are:

- `examples/generic_type_exec_m1m2`
- `examples/generic_standard_constraint_m1m2`

Their checked-in `build.fol` files use the normal bundled-`std` declaration:

```fol
build.add_dep({
    alias = "std",
    source = "internal",
    target = "standard",
});
```

Normal local execution should run from the example root with ordinary frontend
commands:

- `fol code build`
- `fol code run`

The normal user path does not require `--package-store-root` or `--std-root`.
Those flags exist for harnesses, fixture isolation, and explicit override work,
not as part of the shipped V2 example contract.

These examples declare bundled std because their source uses hosted std APIs.
The `fol code run` command itself does not impose that dependency.
