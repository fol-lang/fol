# Toolchain Management

FOL ships as **two binaries with two jobs**:

| binary | role | where it lives |
|--------|------|----------------|
| `fol`  | the toolchain **manager** — the only binary on your `PATH`, the only thing a distribution packages | `/usr/bin/fol` (or anywhere on `PATH`) |
| `folc` | the toolchain **engine** — compiler, build graph, package system, LSP | inside a versioned toolchain directory, managed by `fol` |

You always type `fol`. It owns the `fol self …` command family and forwards
everything else (`fol code build`, `fol work init`, `fol tool lsp`, …) to the
right `folc` for the project you are standing in. You never invoke `folc`
yourself — if you do, `folc self` even redirects you back to `fol`.

This split is what makes multiple language versions coexist on one machine:
`fol` changes rarely and is version-agnostic; every `folc` is an immutable,
self-contained unit that can be installed, pinned, and removed independently.

## FOL_HOME

Everything the manager owns lives under a single directory:

1. **`$FOL_HOME`** if the environment variable is set — the shared,
   machine-wide home (for example `export FOL_HOME="$HOME/.fol"`).
2. Otherwise, **`<project>/.fol/toolchain`** — the manager walks up from the
   current directory to the nearest `build.fol` and keeps toolchains next to
   the project's build artifacts, inside the `.fol/` directory every project
   already has.
3. If neither exists (no variable, not inside a project), `fol` stops with an
   error telling you both ways out.

The layout inside the home:

```
$FOL_HOME/
├── toolchains/
│   ├── v0.2.1/            ← one immutable toolchain per version
│   │   ├── folc           ← the engine binary
│   │   └── std/           ← the standard library, exactly as released
│   └── dev.toml           ← a *linked* toolchain (see below)
├── pkg/                   ← third-party packages, shared by all versions
│   ├── cache/git/         ← one clone per git repository
│   └── git/               ← one checkout per repository and revision
└── config                 ← the default toolchain (`default = 0.2.1`)
```

A toolchain directory is **self-contained**: `folc` resolves `std/` relative to
its own binary and has the runtime library embedded in it, so it needs no
environment variables, no source checkout, and no Rust toolchain. On x86-64
Linux with glibc it links programs itself and needs nothing else from the
machine. For other targets, C libraries, and shared libraries it links with a C
compiler driver (`cc`, or the one `CC` names); see
[Cross Compilation](../055_build/700_cross_compilation.md).

## Where packages are read from and written to

Two different chains govern the package store, and the difference matters.

A **read** — resolving `use x: pkg = {"x"}` — consults, most specific first:

1. an explicit `--package-store-root` flag or `FOL_PACKAGE_STORE_ROOT`
2. a `package_store_root` declared in `fol.work.yaml`
3. `<project>/.fol/pkg`
4. `$FOL_HOME/pkg` — the shared store, usable by every toolchain
5. the store bundled with the running toolchain (this is how `std` resolves out
   of the box)

An explicit or declared root is always used, even if it does not exist, so a
wrong path fails loudly instead of silently resolving somewhere else. The
remaining candidates are skipped unless they actually contain packages — an
empty `$FOL_HOME/pkg` must never shadow the toolchain's own store.

A **write** — where `fol pack fetch` materializes packages — stops at step 3:
explicit, then declared, then `<project>/.fol/pkg`. The package a project
resolves under its alias therefore never lands in a shared store or an
installed toolchain.

The download behind it is shared. With `FOL_HOME` set, `fol pack fetch` clones a
git dependency once into `$FOL_HOME/pkg/cache/git` and checks each revision out
once into `$FOL_HOME/pkg/git`, keyed by repository and revision rather than by
any project's alias. Every project that needs that revision, under any
toolchain version, reuses it and copies it into its own `.fol/pkg`.
Concurrent fetches take turns on a per-repository lock, and a revision appears
in the shared store whole or not at all, so a fetch that dies half-way leaves
nothing behind for the next one to trust. Without `FOL_HOME`, or with an
explicit or declared store, the download stays in the project.

## Which versions a project needs

`build.require_fol` in `build.fol` says which versions of FOL a package works
with:

<!-- fol: fragment -->
```fol
pro[] build(): non = {
    var build = .build();
    build.require_fol({ minimum = "0.11" });
    ...
};
```

| Field | Accepts |
|-------|---------|
| `minimum = "0.11"` | 0.11.0 and everything newer |
| `minimum = "0.11.2"` | 0.11.2 and everything newer |
| `exact = "0.11.2"` | 0.11.2 only |

The call takes one of the two fields, and it stands directly in `build`, not in a
condition or a loop. Without the call, a package accepts every version.
`fol work init` writes it with the version that runs it.

A library is compiled by the FOL of the project that uses it. The compiler reads
the call in every package of a build, and stops when one of them does not accept
it:

```text
'libhash' needs FOL 0.13 or newer, and this is FOL 0.12.0
```

For your own project, the manager picks a toolchain that fits: the default one,
then the newest installed one, and otherwise it fetches the oldest one that the
call names. Everyone who clones the project gets a toolchain that works.

## Selection order

For any forwarded command, the toolchain is chosen by the first match:

1. `fol +0.1.4 code build` — explicit one-shot override, `+<version|name>`
2. `FOL_TOOLCHAIN=dev` — environment override
3. `build.require_fol` in the nearest `build.fol`
4. the default recorded in `$FOL_HOME/config` (`fol self default …`)
5. if exactly one toolchain is installed, it is used; otherwise an error

## Automatic fetching

If the required version is not installed, `fol` downloads it on the spot and
continues:

```console
$ fol code run
toolchain 0.2.1 not installed, fetching...
fetched fol 0.2.1 -> ~/.fol/toolchains/v0.2.1
42
```

Releases carry exactly two kinds of assets per target
(the compiler itself runs on Linux, on x86-64 and ARM64):

- `fol-compiler-and-lib-v<version>-<target>.tar.gz` — the toolchain:
  `folc` + `std/`, unpacked verbatim into
  `$FOL_HOME/toolchains/v<version>/`
- `fol-v<version>-<target>` — the `fol` binary itself, ready to drop on `PATH`

## Updating the manager

`fol self update` replaces the `fol` binary you ran with the newest release's;
`fol self update <version>` picks a specific one. The download is checked
against the release's `SHA256SUMS-<target>` and swapped in with a single
rename next to the old binary, so a failed or interrupted update leaves the old
manager working. A `fol` installed by a package manager, in a directory you
cannot write, is refused with a pointer to that package manager.

Update the manager before you install a toolchain that is newer than it. The
archive layout can change between releases: a `fol` older than 0.8.0 reports the
archive of 0.8.0 or later as incomplete, because it expects a `runtime/`
directory in it.

## System toolchains

A distribution can ship complete toolchains read-only in
`/usr/lib/fol/toolchains/` (or the absolute directory `FOL_SYSTEM_TOOLCHAINS`
names), laid out exactly like `$FOL_HOME/toolchains/` — `v<version>/folc`
and `std/`. `fol self list` shows them as `(system, read-only)`, they
take part in selection and can be the default, and `fol self remove` refuses
them. A version installed in `FOL_HOME` takes precedence over the system copy
of the same version.

## The `fol self` commands

```console
fol self install 0.2.1              # fetch a released toolchain
fol self install 0.2.1 --from .     # copy folc + std from a built source tree
fol self link dev ~/code/fol        # register a source checkout as toolchain "dev"
fol self default 0.2.1              # set the default toolchain
fol self list                       # show installed toolchains, default marked
fol self remove 0.2.1               # delete a toolchain (or a link)
fol self which                      # print the folc the current directory resolves to
```

See [Installing & Developing](./100_install.md) for the day-to-day flows and
[Versions In Depth](./200_versions.md) for the dispatch mechanics.
