# Build Options

Build options are named values passed from the command line into `build.fol`.
They follow Zig's `-D` convention.

## Syntax

```text
fol code build -Dname=value
```

Multiple options can be passed in one command:

```text
fol code build -Dtarget=x86_64-linux-gnu -Doptimize=release-fast -Dstrip=true
```

## Standard Options

Two options are pre-defined by the build system: `target` and `optimize`.
They are read via dedicated graph methods.

### Target

```fol
var target = graph.standard_target();
```

CLI: `-Dtarget=arch-os-env`

Format: `arch-os-env` triple. Examples:

| Triple | OS | Architecture | Environment |
|---|---|---|---|
| `x86_64-linux-gnu` | Linux | x86-64 | glibc |
| `x86_64-linux-musl` | Linux | x86-64 | musl |
| `aarch64-linux-gnu` | Linux | ARM64 | glibc |
| `aarch64-linux-musl` | Linux | ARM64 | musl |
| `riscv64-linux-gnu` | Linux | RISC-V 64 | glibc |
| `x86_64-windows-gnu` | Windows | x86-64 | MinGW |
| `x86_64-windows-msvc` | Windows | x86-64 | MSVC |
| `aarch64-windows-msvc` | Windows | ARM64 | MSVC |
| `x86_64-macos-gnu` | macOS | x86-64 | |
| `aarch64-macos-gnu` | macOS | ARM64 | |
| `wasm32` | WASI, or a web page | WebAssembly, 32-bit addresses | |
| `wasm64` | WASI, or a web page | WebAssembly, 64-bit addresses | |

Accepted architectures: `x86_64`, `aarch64`, `riscv64`, and WebAssembly, which is
written `wasm32` or `wasm64` without a system or environment.
Accepted operating systems: `linux`, `macos`, `windows`.
Accepted environments: `gnu`, `musl`, `msvc`.

Code is generated for the Linux targets, `x86_64-windows-gnu`, `wasm32` and `wasm64`. The other names
parse, so a `build.fol` can compare against them, but building for one is refused with the
reason. See [Cross Compilation](./700_cross_compilation.md) for what each target
builds.

If not set, the host target is used.

`standard_target()` always exposes the compact FOL spelling shown above, so
`when` and `case` comparisons are stable even when the CLI accepted a canonical
triple. Artifact identity and the backend separately retain the matching
canonical triple (for example, `x86_64-unknown-linux-gnu`).

To pass the resolved value to an artifact:

```fol
var target = graph.standard_target();
var app = graph.add_exe({
    name   = "app",
    root   = "src/main.fol",
    target = target,
});
```

### Optimize

```fol
var optimize = graph.standard_optimize();
```

CLI: `-Doptimize=mode`

Valid modes:

| Mode            | Meaning                                                                 |
|-----------------|-------------------------------------------------------------------------|
| `debug`         | Light optimization; every runtime check stays                           |
| `release-safe`  | Full optimization with safety checks (the release mode for C ABI, Wasm, freestanding) |
| `release-fast`  | `release-safe` without overflow checks on `+`, `-`, and `*`, which wrap, also in exported C routines; hosted artifacts only |
| `release-small` | Currently the same code as `release-safe`; hosted artifacts only          |

Default: `debug`. A `fol code ... --release` request supplies
`release-safe` when no explicit optimize value is present. An explicit
`-Doptimize=...` or `--optimize ...` value takes precedence and also determines
whether the artifact uses the debug or release output directory, so the
directory identity cannot disagree with the profile the code was built with.

Every mode keeps the bounds, division, and `assert` checks, except where a
[checked proof](../925_proofs/_index.md) lets a release build drop one. In
`release-fast` a proof that counts on a sum, difference or product drops none at the
call it is about. Artifacts
that use C imports, C ABI library exports, Wasm, or freestanding targets require
`debug` or `release-safe`.

To pass the resolved value to an artifact:

```fol
var optimize = graph.standard_optimize();
var app = graph.add_exe({
    name     = "app",
    root     = "src/main.fol",
    optimize = optimize,
});
```

### Sanitize

CLI: `--sanitize address,undefined` on `fol code build`, `run`, and `test`, or
`FOL_SANITIZE=address,undefined` in the environment.

The executable or shared library is linked with the C driver's
`-fsanitize=` runtime, so a C provider compiled with the same flags links
and reports its violations. The code generated from FOL is not instrumented.
A sanitized build does take every FOL heap block from the C library's allocator,
which the sanitizer replaces, so leaks, double frees and foreign frees are
reported on the FOL side too. A
static library is unchanged, because its C consumer links the runtime. Only
Linux GNU targets are accepted, and an unknown name is refused.

## User Options

`graph.option(...)` declares a named option specific to the package.

```fol
var strip = graph.option({
    name    = "strip",
    kind    = "bool",
    default = false,
});
```

CLI: `-Dstrip=true`

### Option Kinds

| Kind       | Example CLI               | Default type |
|------------|---------------------------|--------------|
| `bool`     | `-Dverbose=true`          | `false`      |
| `int`      | `-Djobs=8`                | `0`          |
| `str`      | `-Dprefix=/usr`           | `""`         |
| `enum`     | `-Dbackend=llvm`          | first value  |
| `path`     | `-Droot=src/main.fol`     | `""`         |
| `target`   | `-Dtarget=x86_64-linux-gnu` | host target |
| `optimize` | `-Doptimize=release-fast` | `debug`      |

### Using Option Values

Option handle values can be interpolated into strings or compared with `==`:

```fol
var root_opt = graph.option({ name = "root", kind = "path", default = "src/main.fol" });
var app = graph.add_exe({ name = "app", root = root_opt });
```

Comparing in a `when` condition:

```fol
var strip = graph.option({ name = "strip", kind = "bool", default = false });
when(strip == true) {
    {
        var strip_step = graph.step("strip");
    }
};
```

## Shorthand vs Long Form

Both of these are equivalent:

```text
fol code build -Dtarget=x86_64-linux-gnu
fol code build --build-option target=x86_64-linux-gnu
```

`-D` is the shorthand. `-Dtarget=` and `-Doptimize=` route to the dedicated
standard option slots. All other `-Dname=value` pairs route to user-declared
options.
