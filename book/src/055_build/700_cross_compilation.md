# Cross Compilation

FOL package builds follow one path:

```text
FOL source
  -> lowered FOL IR
  -> machine code
  -> relocatable object
  -> linked binary
```

`folc` generates the machine code and encodes the object itself. Without an
outside linker it also links:

- programs for Linux with glibc, on x86-64, ARM64 and RISC-V 64
- programs and shared libraries for Windows, on x86-64
- programs for WebAssembly (`wasm32`, `wasm64`), which run under WASI or in a web page
- board images for Cortex-M and RISC-V 64, and the Cortex-M static library

Other programs for Linux are linked with the target's C compiler driver. No Rust toolchain
takes part in either case.

## Selecting A Target

Use either:

```bash
fol code build --target aarch64-unknown-linux-gnu
fol code build --target x86_64-unknown-linux-musl
```

or inside `build.fol`:

```fol
pro[] build(): non = {
    var build = .build();
    build.meta({ name = "app", version = "0.1.0" });
    var graph = build.graph();
    var target = graph.standard_target();
    var app = graph.add_exe({
        name = "app",
        root = "src/main.fol",
        target = target,
    });
    graph.install(app);
    graph.add_run(app);
};
```

Target precedence is:

1. `--target`
2. artifact target declared in `build.fol`
3. host default

## What Each Target Builds

| OS | Architecture | Target | Output |
|---|---|---|---|
| Linux (glibc) | x86-64 | `x86_64-unknown-linux-gnu` | executables, static and shared libraries |
| Linux (musl) | x86-64 | `x86_64-unknown-linux-musl` | executables, static and shared libraries |
| Linux (glibc) | ARM64 | `aarch64-unknown-linux-gnu` | executables, static and shared libraries |
| Linux (musl) | ARM64 | `aarch64-unknown-linux-musl` | executables, static and shared libraries |
| Linux (glibc) | RISC-V 64 | `riscv64gc-unknown-linux-gnu` | executables, static and shared libraries |
| Windows | x86-64 | `x86_64-pc-windows-gnu` | [executables](#windows-programs-x86-64), and [shared libraries](../950_interop/100_export.md#libraries-for-windows-x86-64) with C exports |
| WASI, or a web page | WebAssembly | `wasm32`, `wasm64` | [programs](#webassembly-programs) |
| none | ARM Cortex-M4 | `thumbv7em-none-eabi` | an `mps2-an386` [board image](./800_runtime_models.md#cortex-m-board-images), or a `core` [static library](./200_graph_api.md#graphadd_static_lib) with C exports |
| none | RISC-V 64 | `riscv64gc-unknown-none-elf` | a `qemu-virt-rv64` [board image](./800_runtime_models.md#risc-v-supervisor-images) |

These can be named but not built. `fol code build` refuses them and says why:

| OS | Architecture | Target |
|---|---|---|
| Windows (MSVC) | x86-64 | `x86_64-pc-windows-msvc` |
| Windows (MSVC) | ARM64 | `aarch64-pc-windows-msvc` |
| macOS | x86-64 | `x86_64-apple-darwin` |
| macOS | ARM64 | `aarch64-apple-darwin` |

Importing a C library is certified for a shorter list,
given in the [Interop chapter](../950_interop/_index.md#certified-platforms).

A target may support fewer operations than another. A program that uses one its
target cannot compile is an error that names the routine and the reason.

## Windows Programs (x86-64)

```bash
fol code build --target x86_64-windows-gnu
```

This writes an `.exe` for the console of Windows 10 and later on x86-64. Windows
on ARM64 is not supported. It needs
neither a C compiler nor any file beside the libraries of Windows itself. So far
these programs are tested with Wine only, and not on Windows.

The bundled library does the same as on Linux, with these differences:

- Paths are given with `/` and may start with a drive, as in `C:/data`. Both
  kinds of slash are accepted.
- `std::os::shell` and `.shell_out` run their command with `cmd.exe`.
- Permissions tell only whether a file may be written.
- Ending another process works the same for every signal.
- What Windows has no counterpart for fails with an error: `epoll`, `inotify`,
  signals, event and timer descriptors, Unix sockets, and pseudo-terminals.
- A terminal has no raw mode yet, and `.backtrace()` gives no names. Faults do
  name their place.

Programs that use C libraries, static libraries, and assembly files with system
calls are refused. A shared library is for C programs; see
[Libraries for Windows](../950_interop/100_export.md#libraries-for-windows-x86-64).

## WebAssembly Programs

```bash
fol code build --release --target wasm32
```

This writes two files: the program as `app.wasm`, and a script `app.js` that runs
it where JavaScript runs. Programs may use text, lists, maps and the standard
library like those for Linux.

```bash
node app.js one two        # also: deno run -A app.js, bun app.js
wasmtime run -W exceptions=y --dir . app.wasm one two
```

`wasm32` addresses up to 4 GiB of memory and runs in every current engine. Node has to
be 22.20 or newer.
`wasm64` addresses more, up to what the engine allows. Node, Deno, Chrome and
Firefox know it; Bun and Safari do not, and `wasmtime` runs only `wasm32`
programs. Both compile the same source and give the same results: `int[arch]` and
pointers have 64 bits either way.

### In a Page

```js
import { load } from "./app.js";

const app = await load({
  args: ["one"],
  stdout: (text) => { document.body.append(text); },
  files: { "/data/words.txt": "alpha beta" },
});
const status = app.run();
```

`run` runs the program to its end and returns its status. The options are:

| Option | Meaning |
|---|---|
| `args`, `env` | the arguments and the environment of the program |
| `stdin` | a text, bytes, or a function that returns the next ones or `null` |
| `stdout`, `stderr` | functions that take the text; without them it goes to the console |
| `files` | contents by path. The program sees them as its files, and may write more |
| `system` | whether the program sees the files of the computer. It does outside of pages |

### Calling Routines from JavaScript

`build.fol` names the routines that JavaScript may call:

```fol
app.add_abi_export({ routine = "greet", symbol = "greet" });
```

```js
app.greet("world");          // "Hello, world!"
```

They can be called before, after and without `run`. Values cross like this:

| FOL | JavaScript |
|---|---|
| `int` of any width | a number, or a `BigInt` where a number would not be exact; both are taken |
| `flt`, `bol`, `str` | number, boolean, string |
| `chr` | a string of one character |
| `vec`, `arr` | an array; `vec[u8]` comes back as a `Uint8Array` |
| `opt` | the value or `null` |
| a record | an object with the same fields |

Other types are an error when the program is built. A value that does not fit is a
`TypeError` or a `RangeError`. What a routine reports with `report` becomes a
`FolError` with the reported `value`, and a fault such as an index out of bounds
becomes a `FolFault` with the message and the source line. The program can be used
further after either. Both classes are exported by the script.

#### Keeping State

Module-level values do not change, so a routine cannot remember anything between
two calls by itself. JavaScript can hold a FOL value for it instead, without
seeing what is in it. `build.fol` names such a kind of value and what each routine
does with it, as for [C](../950_interop/_index.md):

```fol
app.add_abi_export({
    routine = "open", symbol = "open",
    handle = "Session", handle_role = "produces", destroy = "drop_session",
});
app.add_abi_export({
    routine = "add_word", symbol = "addWord",
    handle = "Session", handle_role = "borrows",
});
app.add_abi_export({
    routine = "drop_session", symbol = "drop_session",
    handle = "Session", handle_role = "consumes",
});
```

```js
const session = app.open();
app.addWord(session, "one");
session.close();
```

A routine that borrows takes the value as `Session[bor]`, or as
`Session[mut, bor]` to change it. `close` calls the routine named by `destroy`.
Using a handle after that is a `TypeError`.

### What Differs from Linux

- There is one thread. A task runs to its end where it is started, so tasks,
  channels, mutexes and `await` work, but two tasks that wait for each other do
  not: the one that would wait forever faults.
- Sockets, pipes, terminals, other programs, `epoll`, `inotify`, signals, and the
  owners and modes of files have no counterpart. Calls for them fail with an error,
  as they do on Linux when something is not supported.
- Only the page's main thread cannot sleep; there `sleep` keeps it busy until the
  time has passed. A worker sleeps.
- C libraries and `asm` routines without a `fallback` cannot be used.
- A fault that ends the program names the source line of the last call into the
  runtime. A list of the active functions is empty.

## Accepted Target Spellings

The backend accepts both canonical triples and the shorter FOL spellings used in
build code.

Examples:

- `x86_64-linux-gnu` -> `x86_64-unknown-linux-gnu`
- `x86_64-linux-musl` -> `x86_64-unknown-linux-musl`
- `aarch64-linux-gnu` -> `aarch64-unknown-linux-gnu`
- `aarch64-linux-musl` -> `aarch64-unknown-linux-musl`
- `riscv64-linux-gnu` -> `riscv64gc-unknown-linux-gnu`
- `x86_64-windows-gnu` -> `x86_64-pc-windows-gnu`
- `wasm32` -> `wasm32-unknown-wasi`
- `wasm64` -> `wasm64-unknown-wasi`
- `x86_64-windows-msvc` -> `x86_64-pc-windows-msvc`
- `aarch64-windows-msvc` -> `aarch64-pc-windows-msvc`
- `x86_64-macos-gnu` -> `x86_64-apple-darwin`
- `aarch64-macos-gnu` -> `aarch64-apple-darwin`

Unknown spellings are rejected before the backend tries to build.

## The C Compiler Driver

A program needs a C compiler driver to link when it

- is for a target with musl, or for x86-64 Linux when another system builds it
- links C libraries or imports from C
- is a shared library, or has a sanitizer

A static library with C archives in it also needs `ar`. All other programs are
linked by `folc`, unless `CC_<triple>` or `FOL_LINKER` is set, which asks for
the driver.

The driver is the first of these that exists:

1. `CC_<triple>`, with `_` for `-`, such as `CC_aarch64_unknown_linux_gnu`; the
   value may carry arguments
2. for the host target, `CC`, else `cc`
3. for another target, a compiler on `PATH` with a usual cross name, such as
   `aarch64-linux-gnu-gcc`, `riscv64-linux-gnu-gcc` or, for musl on the host
   architecture, `musl-gcc`

When none exists the build stops and names the compiler to install and the
variable to set. `FOL_LINKER` selects the linker the driver runs, as
`-fuse-ld=` would.

## Build vs Run

Cross-building and cross-running are different operations.

- `fol code build` supports host and non-host targets
- `fol code emit lowered` writes the lowered IR for inspection
- `fol code run` is host-only
- `fol code test` is host-only

If the selected target does not match the current machine, `run` and `test`
fail early with a diagnostic instead of trying to execute the foreign binary.
"Host-only" here is a target-compatibility rule. It is independent of the
source-language capability tier: host-compatible `core` and `memo` artifacts
can execute without bundled `std`.

There is no public cross-target runner configuration yet. When such a runner is
added, it will be an execution-tool setting, not a reason to expose bundled
`std` APIs to the target program.

## Output Layout

Compiled binaries are target-scoped so host and cross builds do not overwrite
each other.

Typical layout:

```text
.fol/build/<profile>/bin/<target>/<artifact>
```

The runtime library is built once per target and shared by every project. It is
kept under the first of these that is set:

1. `$FOL_CACHE_DIR/runtime`
2. `$XDG_CACHE_HOME/fol/runtime`
3. `~/.cache/fol/runtime`

The archive is stored by the content of its sources, so toolchain versions never
share one by accident, and deleting the directory only costs the next build the
time to assemble it again.
