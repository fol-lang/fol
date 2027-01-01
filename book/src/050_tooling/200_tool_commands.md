# Tool Commands

This chapter lists the current frontend surface by workflow area.

## Work

Project and workspace commands:

- `fol work init`
- `fol work new`
- `fol work info`
- `fol work list`
- `fol work deps`
- `fol work status`

Examples:

```text
fol work init --bin
fol work init --workspace
fol work new demo --lib
fol work info
fol work deps
```

Use `work` for:

- creating package/workspace roots
- inspecting workspace structure
- seeing member and dependency state

Scaffold reminder:

- `fol work init --bin` creates a `memo` binary whose generated source uses
  hosted `std.io`
- the generated `build.fol` explicitly declares bundled `std` through
  `build.add_dep({ alias = "std", source = "internal", target = "standard" })`
- source code that uses bundled-library names imports that declared alias with
  `use std: pkg = {"std"};`
- this dependency follows from the generated source using hosted APIs, not from
  the package being executable; std-free `core` and `memo` packages may also
  use `fol code run` and `fol code test`

## Pack

Package acquisition commands:

- `fol pack fetch`
- `fol pack update`

Examples:

```text
fol pack fetch
fol pack fetch --locked
fol pack fetch --offline
fol pack fetch --refresh
fol pack update
fol pack update logtiny
```

Use `pack` for:

- materializing dependencies
- writing or honoring `fol.lock`
- moving pinned git dependencies to newer versions

[Packages and Versions](../055_build/150_packages.md) has the details.

## Code

Build-oriented commands:

- `fol code check`
- `fol code build`
- `fol code run`
- `fol code test`
- `fol code emit lowered`
- `fol code explain <CODE>`

Examples:

```text
fol code check
fol code build --release
fol code run -- --flag value
fol code emit lowered
fol code explain T1003
```

Release builds (`--release` or `--optimize release-*`) automatically enable
proof-driven check elision (overflow, division/modulo, bounds, and `_fol_verified`
fast paths for `fun[req = ...]` call sites), while debug builds keep all runtime
checks. `release-fast` also drops the remaining overflow checks on `+`, `-`, and
`*`; see [Optimize](../055_build/400_options.md#optimize). Call sites to
`fun[req = ...]` routines are statically verified by default.

In every profile, a panic or runtime fault prints `fol runtime fault: ...` and
its source line to standard error and ends the program with exit status 101.

`fol code check` remembers in `.fol/build/checked/` which routines were right.
After an edit it checks a routine again only when the routine changed, or the
header of something that it can reach by name. Removing the directory has the
next run check everything.

A debug build of a Linux x86-64 program also keeps its machine code there. After
edits inside of routine bodies the next build compiles only these routines and
links them with the kept code. The program does the same as one that was built
from nothing. All of it is built again when

- a header, type, global, import, source file or build setting changed, or the
  compiler itself
- a body changed that counts as part of its header: one of a generic routine or
  its receiver, one behind `=>`, one of a routine with a contract, a promise, a
  `chn`, `mux` or `evt` in its header, or one with a `where`
- the program uses logic, `.backtrace()`, assembly from files, C, a sanitizer or a
  linker other than the internal one
- the kept code is missing or damaged
- no source of the program changed, but the program is missing or something else
  in its package changed

Use `code` for:

- driving the compile pipeline
- building native binaries
- running produced binaries
- emitting the lowered IR for inspection
- explaining a diagnostic code emitted by `fol code check`

### Capability vs execution

`fol code run` and `fol code test` evaluate `build.fol`, select the requested
artifact or step, compile it, and launch it when its target is compatible with
the host. That tool action is not a source capability:

- `core` and `memo` artifacts can run and test without bundled `std`
- declaring bundled `std` only makes hosted source APIs available to a `memo`
  artifact; it does not grant execution permission
- the compiler still rejects heap-backed or hosted APIs that exceed the
  artifact's evaluated capability contract
- a foreign selected target is rejected before launch because the frontend has
  no cross-target runner configuration yet

`graph.add_run` and `graph.add_test` choose graph actions. They do not change
the selected `fol_model`.

### Explain

`fol code explain <CODE>` prints an extended, plain-language explanation for a
diagnostic code — the same code the pretty diagnostic footer points at
(`run \`fol code explain T1003\` for more`). It pairs with `fol code check`,
which emits the diagnostics it explains.

- `fol code explain <CODE>`

Codes are accepted case-insensitively (`t1003` and `T1003` are the same).

Examples:

```text
fol code explain T1003
fol code explain t1003
fol code explain --output json R1003
```

Output modes:

- `human` (default): a family chip, the code, a short title, and the body
- `plain`: `code:` / `family:` / `title:` lines followed by the body
- `json` / `--json`: `{ "code", "family", "known", "title", "explanation" }`

Behavior:

- known codes print their explanation and exit `0`
- unknown codes print an honest "no extended explanation for `<CODE>` yet"
  message (pointing at the code's family when the prefix is recognized) and
  exit nonzero

Only diagnostic codes the compiler and runtime actually emit have
explanations. The registry lives in `fol-diagnostics` (compiler truth) and is
kept honest by a completeness test, so `explain` never documents a code that
does not exist.

## Tool

Tooling commands:

- `fol tool lsp`
- `fol tool format [--check] [--diff] [--stdin] <PATH>`
- `fol tool editor-setup <nvim|helix|zed|vscode> [--out <DIR>] [--force]`
- `fol tool parse <PATH>`
- `fol tool highlight <PATH>`
- `fol tool symbols <PATH>`
- `fol tool references <PATH> --line <LINE> --character <CHARACTER> [--exclude-declaration]`
- `fol tool rename <PATH> --line <LINE> --character <CHARACTER> <NEW_NAME> [--apply]`
- `fol tool complete <PATH> --line <LINE> --character <CHARACTER>`
- `fol tool semantic-tokens <PATH>`
- `fol tool tree generate <PATH>`
- `fol tool bind c [--alias <NAME>] [--target <TRIPLE>]`
- `fol tool abi inspect <MANIFEST>`
- `fol tool abi check --baseline <MANIFEST> --candidate <MANIFEST> [--allow-breaking]`
- `fol tool abi package --prefix <DIR> --out <ARCHIVE> [--license <PATH>]`
- `fol tool proof <axioms|show|goals|fuzz|audit> ...`
- `fol tool asm <disasm|inspect|check|asm|verify> ...`
- `fol tool clean`
- `fol tool completion <bash|zsh|fish>`

Every command of `fol work`, `fol pack`, `fol code` and `fol tool` accepts
`--output human|plain|json`, or `--json` for short, before or behind its name.
The inspection commands (`parse`, `highlight`, `symbols`, `references`,
`rename`, `complete`, `semantic-tokens`) and `proof` put structured data in the
`payload` field of the JSON envelope. A command line that is rejected is
reported in the mode it asks for, too.

Examples:

```text
fol tool parse src/main.fol
fol tool format src/main.fol
fol tool highlight src/main.fol
fol tool symbols src/main.fol
fol tool references src/main.fol --line 12 --character 8
fol tool rename src/main.fol --line 12 --character 8 total
fol tool semantic-tokens src/main.fol
fol tool tree generate /tmp/fol
fol tool lsp
fol tool completion bash
fol tool abi inspect prefix/share/fol/abi/libname.folabi.json
fol tool abi check --baseline abi/baseline.folabi.json --candidate .fol/install/share/fol/abi/libname.folabi.json
fol tool proof goals src/main.fol:12:5 --json
fol tool asm verify --samples 256
```

## Reading and comparing an ABI surface

`fol tool abi inspect` prints what one installed manifest says a library's C
surface is: every exported symbol with its C parameter and result types, its
error contract, and both fingerprints.

`fol tool abi check` compares a candidate manifest against a checked-in
baseline and reports one of four outcomes:

| Outcome | Exit | Meaning |
| --- | --- | --- |
| unchanged | 0 | the public surface is byte-identical |
| unchanged, build fingerprint moved | 0 | a compiler or profile change, not an ABI event |
| compatible | 0 | what C uses stays as it was; the candidate adds, or gives a constant a new value |
| breaking | 1 | a symbol, type, layout, or error rule changed |
| target mismatch | 1 | the two describe different targets, so no comparison means anything |

A break is accepted only with `--allow-breaking`, which says the ABI major is
being incremented on purpose. A target mismatch is never accepted that way: the
flag means "this break is intended", and a mismatch is not a break to intend.

Neither command needs a package root or compiles anything — an installed prefix
and an extracted release archive are where they are useful, and neither has a
source tree. Both read through the manifest's own fingerprints, so a
hand-edited file is refused rather than reported on.

Use `tool` for:

- editor integration
- Tree-sitter debugging
- LSP serving
- generated tool assets

### Formatting

`fol tool format <PATH>` formats one `.fol` file, or every `.fol` file below a
folder. In a folder it skips `.fol`, `.git`, `.direnv`, `target`,
`node_modules` and `.tmp`, and it never follows a symlink, so a `result` link
to the Nix store is no obstacle. `.asm` files are left as they are.

- `--check` changes nothing and exits with status 1 when a file is not
  formatted
- `--diff` prints a unified diff that `patch -p1` and `git apply` accept
- `--stdin` reads a file from standard input and writes the result

The rules are in [Editor Tooling](./300_editor.md#formatter).

### Shell Completion

`fol tool completion <bash|zsh|fish>` writes the completion script to stdout and
nothing else, so it can be sourced directly. It offers the subcommands, the flags
of each command and the values of a flag. The script registers both `fol` and
`folc`.

```bash
# bash: source it for the current session
eval "$(fol tool completion bash)"
# or install it
fol tool completion bash > ~/.local/share/bash-completion/completions/fol
```

```zsh
# zsh: install into a directory on $fpath
fol tool completion zsh > ~/.zfunc/_fol
```

```fish
fol tool completion fish > ~/.config/fish/completions/fol.fish
```

With `--output json` the script is carried in the envelope's `payload` field
instead, alongside `command` and `summary`.

### Parse And Query Results

`parse`, `highlight`, and `symbols` execute the FOL Tree-sitter parser that was
generated when `folc` was built, in-process. They do not estimate results from source text or
report the contents of query files as if those were matches.

`fol tool parse <PATH>` reports:

- `parse_status=ok` for a tree with no `ERROR` or missing nodes, otherwise
  `parse_status=ERROR`
- root kind plus total and named node counts
- exact `error_count` and `missing_count` values
- one zero-based source range and escaped source excerpt for every error or
  missing node
- the real Tree-sitter S-expression as `syntax_tree=...`

The command is error-tolerant: a source file with invalid syntax still produces
its recovered tree and exits through the normal command-result path, with the
unparseable region reported as an `ERROR` node.

`fol tool highlight <PATH>` runs `queries/fol/highlights.scm` against that tree
and reports the actual capture count, capture kinds, and every capture as:

```text
capture=<name>@<start-row>:<start-column>-<end-row>:<end-column>:<text>
```

`fol tool symbols <PATH>` runs `queries/fol/symbols.scm`, reports the actual
symbol and scope counts, and reports each non-scope capture in the equivalent
`symbol=<name>@...:<text>` form. Rows and columns are zero-based. Backslashes,
tabs, carriage returns, and newlines in excerpts are escaped.

These three normal commands need no external `tree-sitter` executable. The
external CLI is required only by `fol tool tree generate`, which regenerates an
exportable parser bundle.

The in-process parser is an opt-in Cargo feature enabled by the Nix flake
package (`nix build`) and by `cargo build --release --bin folc --features tree-sitter`.
A Cargo build without `--features tree-sitter` leaves it out and answers `parse`,
`highlight`, and `symbols` with an error saying so; every other `fol tool`
command works in both builds.

The public editor surface stays under `fol tool ...`.
There is no parallel `fol editor ...` command group.
Future editor features are not exposed as placeholder commands.
Only the shipped `fol tool` subcommands above are public.

## Artifact Reporting

Frontend commands report explicit artifact roots when applicable, including:

- lowered snapshot roots
- final binary paths
- fetch/store/cache roots where relevant
