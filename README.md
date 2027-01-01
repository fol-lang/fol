<p align="center">
    <img alt="logo" src="./book/src/images/logo.svg" width="300px">
</p>

<p align="center">
  <a href="https://github.com/fol-lang/fol/blob/main/LICENSE.md"><img src="https://img.shields.io/badge/License-MIT-blue.svg" alt="License: MIT"></a>
  <a href="https://github.com/fol-lang/fol/actions/workflows/tests.yml"><img alt="Tests" src="https://github.com/fol-lang/fol/actions/workflows/tests.yml/badge.svg?branch=main"></a>
</p>

<p align="center">general-purpose and systems programming language</p>
<hr>


FOL is a general-purpose, systems programming language designed for robustness, efficiency, portability, expressiveness and most importantly elegance. Heavily inspired (and shamelessly copying) from languages: rust, zig, nim, c, go, and cpp. In Albanian language "fol" means "to speak".

<p align="center">  ** FOL IS IN ACTIVE DEVELOPMENT **  </p>

## Installation & Toolchain

FOL ships as two binaries: **`fol`**, the toolchain manager — the only binary
on your `PATH` and the only thing a distribution packages — and **`folc`**,
the engine (compiler, build graph, package system, LSP), which lives inside
versioned toolchain directories that `fol` installs and selects for you. You
always type `fol`; it forwards `code`/`work`/`pack`/`tool` commands to the
right engine and handles `fol self …` itself.

```console
$ VERSION=0.11.2  # newest tag at https://github.com/fol-lang/fol/releases
$ curl -fL -o ~/.local/bin/fol \
    "https://github.com/fol-lang/fol/releases/download/v$VERSION/fol-v$VERSION-x86_64-linux"
$ chmod +x ~/.local/bin/fol
$ export FOL_HOME="$HOME/.fol"     # add to your shell profile
```

Building a FOL program needs no other tools: `folc` generates the machine code
and links it itself. Programs that use C libraries, shared libraries, and
programs for other machines also need a C compiler driver to link with (`cc`, or
the one `CC` names) and `ar`.

Toolchains, packages, and configuration live under `FOL_HOME`. Without the
variable, `fol` falls back to `<project>/.fol/toolchain`, keeping everything
next to the project's build artifacts; with neither, it errors with setup
instructions.

```
$FOL_HOME/
├── toolchains/v0.11.2/{folc, std/}  ← immutable, self-contained units
├── toolchains/dev.toml              ← a linked source checkout
├── pkg/                             ← shared package store (read-only to builds)
└── config                           ← default toolchain
```

### Nix

The repository is a flake, so using the compiler needs no checkout, no
`FOL_HOME`, and no separately installed C toolchain — a C compiler and
binutils are wrapped into the binaries, for the builds that link with C
libraries or for other machines.

```console
$ nix run github:fol-lang/fol -- code run   # compile and run a package
$ nix profile install github:fol-lang/fol    # put `fol` on PATH
```

Under Nix you still run **`fol`** directly: the package exposes its built
toolchain as a read-only system toolchain via `FOL_SYSTEM_TOOLCHAINS`, so
`fol` dispatches straight to the pinned version with no `FOL_HOME` setup.

#### As an input to another flake

The usual case: a project that is written in FOL and wants the compiler in its
dev shell.

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-25.05";
    fol.url = "github:fol-lang/fol";
    # Optional, and recommended: one nixpkgs instead of two.
    fol.inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = { self, nixpkgs, fol }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
    in
    {
      devShells.${system}.default = pkgs.mkShell {
        packages = [ fol.packages.${system}.default ];
      };
    };
}
```

Then `nix develop` puts `fol` on `PATH` and `fol code run` builds the
project.

To track this repository during development, point at a checkout instead. Use
`git+file:` rather than `path:` — a `path:` input copies the *working tree*
into the store, including a `target/` directory that reaches tens of gigabytes
in a real checkout, while `git+file:` sees tracked files only.

```nix
fol.url = "git+file:///home/you/src/fol?ref=develop";
```

#### Outputs

```text
packages.default   the toolchain: folc, fol, std/             (= packages.fol)
apps.default       fol                                        (= apps.fol)
apps.folc          the compiler engine binary directly
checks.fol         builds and verifies the toolchain
devShells.default  the contributor shell: rustc, tree-sitter, gcc, clang, musl
devShells.release  the musl static-release shell
```

The compiler runs on Linux, on x86-64 (`x86_64-linux`) and ARM64 (`aarch64-linux`).

#### What the derivation contains

```text
$out/bin/folc      the compiler, wrapped with gcc, clang, binutils, pkg-config, tree-sitter
$out/bin/fol       the toolchain manager, wrapped the same way
$out/bin/std/      the standard library, as FOL source
```

That is the layout `fol self install` produces, so a nix-installed compiler
resolves `use std: pkg = {"std"}` exactly the way a self-installed one does.
The version comes from `[workspace.package]` in `Cargo.toml`, so a release
cannot ship a package whose version disagrees with the crate it built.

One pin is deliberate and load-bearing. The package is built through
`makeRustPlatform` with the same Rust the contributor shell uses, because the
interop crates require 1.89 and nixpkgs' default is older — a package built by
a different compiler than `make verify` proves would not be the same build.
The package builds with `--features tree-sitter` and wraps the pinned
`tree-sitter` CLI alongside the C toolchain.

`doCheck` is off: the suite drives a C toolchain, `tree-sitter`, and real
filesystem fixtures. `make verify` inside `nix develop` is that gate.

A package names the versions of FOL that it works with in `build.fol`:

```fol
build.require_fol({ minimum = "0.11" });
```

That accepts 0.11 and everything newer; `exact = "0.11.2"` accepts one version
only. The compiler stops with a clear error when a package in the build does not
accept it.

Selection order is `+<toolchain>` argument → `FOL_TOOLCHAIN` env →
`build.require_fol` → the configured default → the only installed toolchain, if there
is exactly one. A required version that is not installed
is **fetched automatically** from the GitHub release
(`fol-compiler-and-lib-v<version>-<target>.tar.gz`, containing exactly
`folc` + `std/`; for Linux on x86-64 and ARM64).
Downloads are checksum-verified against the release's `SHA256SUMS-<target>`
before they are unpacked, and installs are atomic:

```console
$ fol code run
toolchain 0.2.1 not installed, fetching...
fetched fol 0.2.1 -> ~/.fol/toolchains/v0.2.1
42
```

Managing toolchains:

```console
fol self install 0.2.1              # fetch a released toolchain
fol self install 0.2.1 --from .     # copy one out of a built source tree
fol self link dev ~/code/fol        # use a source checkout, always fresh
fol self default 0.2.1              # set the default
fol self list                       # what's installed, default marked
fol self which                      # which folc this directory resolves to
fol self remove 0.2.1               # delete a toolchain or link
fol self update                     # replace fol itself with the newest release
```

Full details — dispatch mechanics, per-project versions, the release asset
contract — are in the book's
[Toolchain Management](book/src/025_toolchain/_index.md)
chapter.

## Architecture

See [ARCHITECTURE.md](ARCHITECTURE.md) for the compiler pipeline, crate map, and how data flows from source to binary.
The workspace has **zero third-party external crates** — `Cargo.lock` locks only the 4 sibling FOL companion crates (`follang-asma`, `follang-gerc`, `follang-linc`, `follang-parc`).

## C interoperability

FOL exports a real C ABI and imports real C libraries. A C program links a FOL
static or shared library and calls it through a generated header; a FOL package
calls a C provider through a checked manifest. Both directions are proven by
lanes in `make verify` that compile and run the result.

```fol
// Exporting: a C consumer calls this through a generated header.
lib.set_abi_version({ major = 1, minor = 0 });
lib.add_abi_export({ routine = "add", symbol = "mylib_add" });

// Importing: declare the C contract inline in `build.fol`; `.fol/abi/` syncs automatically.
app.add_c_import({
    alias = "c_math",
    header = graph.file_from_root("native/c_math.h"),
    provider = graph.file_from_root("native/libc_math.a"),
    provider_kind = "static",
    default_error = "infallible",
    routines = { c_math_add_one = { fol_name = "add_one" } },
});
```

Scalars, records, entries, recoverable errors, borrowed string views, and
opaque handles with paired destroy routines cross in both directions. Imports
also carry structs returned by value or filled through a pointer, nested struct
fields, records aligned past their fields, tagged unions behind a pointer, and
callbacks: invoked during the call, kept by a handle or by a record the caller
owns, or filled into a struct of callbacks. A pointer and a length pair into
one FOL value, and a provider-allocated buffer is validated, copied, and
released inside the call that produced it. An entry states its own ABI
discriminants, so reordering its variants is not an ABI change.

Variadics, bitfields, records that `#pragma pack` or `packed` actually narrows,
flexible-array members, unions by value, anonymous struct members, and C++
linkage are refused rather than approximated, on the principle that a construct
FOL cannot model exactly should not compile.

Certified for `x86_64-unknown-linux-gnu` and `x86_64-unknown-linux-musl`, each
with its own release-blocking link-and-run lane; GCC and clang are both
accepted. Every other target is refused by name. The full matrix, the
exclusions, and the ABI-versioning rules are in the
[Interop chapter](book/src/950_interop/_index.md).

## Runtime Models

Every FOL artifact selects a capability mode in `build.fol`. Set `fol_model`
explicitly for `core`; omitting it selects the default `memo` mode:

- `core`: no heap and no source-level hosted runtime APIs; executable
  artifacts are still supported
- `memo`: heap-enabled (`str`, `vec`, `seq`, `set`, `map`), still no hosted
  runtime APIs; executable artifacts are still supported

As a Rust-oriented mental model, `core` is the FOL-source analogue of
`#![no_std]` plus `core`, while `memo` is the analogue of `no_std` plus an
allocator-backed `alloc` surface. This analogy describes which APIs FOL source
may use; it does not claim that a hosted `core` program is a freestanding
binary.

There is no third model. Hosted language API capability for `memo` artifacts
comes from declaring the bundled standard-library dependency at package level:

```fol
build.add_dep({ alias = "std", source = "internal", target = "standard" });
```

which upgrades the artifact's effective API tier to hosted and makes the
shipped `std` package importable (`use std: pkg = {"std"};`).

Bundled `std` gates hosted language APIs such as console and processor
facilities; it does not gate `fol code run` or `fol code test`. Launching a
host-compatible artifact or build tool is a frontend/toolchain concern,
separate from the source-language capability model.

Target compatibility is a separate execution check. `fol code build` may
produce a cross-target artifact, but the current `fol code run` and
`fol code test` paths reject a target that cannot execute on the build host.
Such an artifact needs an appropriate external runner; adding bundled `std`
does not make a foreign target locally executable.

Use the smallest mode that matches the artifact contract. The full matrix,
the effective-tier derivation, and examples are in
[Runtime Models](book/src/055_build/800_runtime_models.md) and
[Bundled Std](book/src/625_library/600_bundled_std.md).
