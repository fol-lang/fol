# Versions In Depth

## Why versions coexist cleanly

Each `$FOL_HOME/toolchains/v<version>/` directory is a closed world:

- **`folc`** — the engine binary for that exact language version. It carries
  the runtime that it links into programs.
- **`std/`** — the standard library sources that version was released with.
  `folc` finds them *next to its own binary*, so a v0.2.1 engine can never
  accidentally compile against a v0.4.0 standard library.

The runtime library that compiled programs link is not a separate directory. Its
assembly sources are embedded in `folc`, which assembles them the first time a
target needs them, so the engine and its runtime are always the same version.

Because nothing inside a toolchain references anything outside it, installing,
removing, or switching versions can never corrupt another version. The shared
parts of the home — `pkg/` for third-party packages and `config` for the
default — are version-independent by design: packages are source, so every
toolchain compiles them itself. A build only ever *reads* `$FOL_HOME/pkg`;
fetches write into the project, so one project cannot corrupt the store another
version relies on.

## Dispatch mechanics

`fol` decides which engine runs before any engine code executes:

```
fol [+<toolchain>] <anything else> …
      │
      ├─ `self …`?  → handled by the manager itself, never forwarded
      │
      ├─ resolve:  +arg → FOL_TOOLCHAIN → build.require_fol → config default
      │            (a required version that is missing is fetched now)
      │
      └─ exec  $FOL_HOME/toolchains/v<X>/folc  <anything else> …
```

The manager passes your arguments through verbatim and replaces itself with
`folc` (`exec`), so there is no wrapper process at runtime. A recursion guard
(`FOL_DISPATCHED`) makes a mis-installed toolchain fail loudly instead of
looping.

Help and version flags are forwarded too: `fol --help` shows the *engine's*
help for the toolchain your project resolves to, which is why the commands you
see always match the version you are actually running. Only when nothing is
installed yet does the manager print its own copy of the help, with a hint to
`fol self install`.

## Per-project toolchains in practice

Two projects on one machine, different language versions, zero ceremony:

```console
$ grep require_fol ~/work/legacy/build.fol
    build.require_fol({ exact = "0.11.1" });
$ grep require_fol ~/work/greenfield/build.fol
    build.require_fol({ minimum = "0.12" });

$ cd ~/work/legacy     && fol code build     # runs the v0.11.1 engine
$ cd ~/work/greenfield && fol code build     # runs v0.12.0 or newer
```

Editors get the same guarantee for free: the language server is started as
`fol tool lsp`, so it goes through the same resolution and always matches the
compiler that builds the project.

## One-shot overrides

```console
$ fol +0.12.0 code build       # one command with another engine
$ FOL_TOOLCHAIN=dev fol code test   # a whole shell session on the dev link
$ fol self which               # show which folc the current directory gets
```
