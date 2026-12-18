# Bundled `std`

This is the bundled FOL standard-library root.

Normal projects should declare:

```fol
build.add_dep({
    alias = "std",
    source = "internal",
    target = "standard",
});
```

and then import bundled std through the dependency alias, for example:

```fol
use std: pkg = {"std"};
```

Bundled std is the normal path.

Use an explicit `--std-root <DIR>` override only for development and testing.

`core` and `memo` are not imported from here. They remain compiler/runtime capability modes.

In Rust terms, they fill the roles of a `core`-only source surface and a
`core`-plus-`alloc` source surface. This is a capability analogy; the current
compiler and Rust backend remain build-host tools.

Phase-2 scope:

- bundled `std` should remain intentionally small
- only real shipped public names should be documented here
- the internal runtime `alloc` -> `memo` rename is implementation cleanup, not
  a new public library family

External dependencies stay separate from bundled std.

- bundled std:
  - `source = "internal"`
  - `target = "standard"`
  - normally `alias = "std"`
- external packages:
  - `source = "loc" | "pkg" | "git"`
  - example: `examples/std_logtiny_git`

## Shipped Modules

Bundled `std` ships 26 FOL modules under `lang/library/std/`. Most modules use
`lib.fol` as their entry file; `fmt` uses `fmt/root.fol`.

- `std::chars`
- `std::codec`
- `std::csv`
- `std::fmt` (`fmt/root.fol`)
- `std::fs`
- `std::grid`
- `std::hash`
- `std::heap`
- `std::io`
- `std::iter`
- `std::json`
- `std::jsondoc`
- `std::maps`
- `std::math`
- `std::nums`
- `std::os`
- `std::path`
- `std::proof`
- `std::rand`
- `std::sets`
- `std::strn`
- `std::sync`
- `std::term`
- `std::time`
- `std::unix`
- `std::vecs`

Bundled std is needed when source code imports hosted FOL APIs, not merely
because an artifact executes. Host-compatible `core` and `memo` executables can
build, run, and test without bundled std; process launching is a
frontend/toolchain concern.

Target compatibility is orthogonal: a cross-target artifact needs an
appropriate external runner, and current frontend `run` and `test` commands
reject targets that cannot execute on the build host.

The only shipped raw-substrate example is:

- `examples/std_substrate_echo`

Canonical bundled-std examples:

- `examples/std_bundled_fmt`
- `examples/std_bundled_io`
- `examples/std_explicit_pkg`
- `examples/std_alias_pkg`

See `book/src/625_library/` for the complete per-module routine signatures and
behavior contracts.

## Growth Rule

When bundled `std` gains a new public name:

- add or update a real example package
- add or update CLI/integration coverage
- add or update LSP/tree-sitter coverage
- update this README and `book/src/625_library/600_bundled_std.md`
- update the relevant book pages
