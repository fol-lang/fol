# Editor Tooling

FOL editor support lives in one crate:

- `fol-editor`

That crate owns two related subsystems:

- Tree-sitter assets for syntax-oriented editor work
- the language server for compiler-backed editor services

## Public Entry

The public entrypoints are exposed through `fol tool`:

- `fol tool lsp`
- `fol tool format [--check] [--diff] [--stdin] <PATH>`
- `fol tool editor-setup <nvim|helix|zed|vscode> [--out <DIR>] [--force]`
- `fol tool parse <PATH>`
- `fol tool highlight <PATH>`
- `fol tool symbols <PATH>`
- `fol tool references <PATH> --line <LINE> --character <CHARACTER>`
- `fol tool rename <PATH> --line <LINE> --character <CHARACTER> <NEW_NAME> [--apply]`
- `fol tool complete <PATH> --line <LINE> --character <CHARACTER>`
- `fol tool semantic-tokens <PATH>`
- `fol tool tree generate <PATH>`
- `fol tool bind c [--alias <NAME>] [--target <TRIPLE>]`
- `fol tool abi <inspect|check|package> ...`
- `fol tool proof <axioms|show|goals|fuzz|audit> ...`
- `fol tool asm <disasm|inspect|check|asm|verify> ...`
- `fol tool clean`
- `fol tool completion <bash|zsh|fish>`

[Tool Commands](./200_tool_commands.md#tool) describes each of them.

This keeps editor workflows under the same `fol` binary rather than introducing
a second public tool.

## Split Of Responsibilities

Tree-sitter is the editor syntax layer.

It is responsible for:

- syntax trees while typing
- query-driven highlighting
- locals and symbol-style structure captures
- editor-facing structural parsing

The language server is the semantic editor layer.

It is responsible for:

- JSON-RPC/LSP transport
- open-document state
- compiler-backed diagnostics
- hover
- go-to-definition, go-to-type-definition, and go-to-implementation
- current-document symbol highlights
- whole-document, range, and on-type formatting
- code actions for exact compiler suggestions, missing standard stubs, `when`
  arms, mutability toggles, auto-imports, and proof failures
- signature help for plain, qualified, and method routine calls
- references
- prepare-rename and rename for same-file local bindings, routine parameters,
  and current-package top-level symbols
- semantic tokens (full and range)
- inferred-type, parameter-name, proof-goal, and assembly inlay hints
- code lenses, document links, call and type hierarchy, and linked editing ranges
- folding ranges and strict-containment selection ranges
- document symbols
- workspace symbols across discovered `.fol` files under the mapped workspace root
- completion and completion-item resolve
- pull diagnostics (`textDocument/diagnostic`) and live proof goals (`fol/goals`)

These general editor services cover the implemented V1 contract and the
checked-in shipped V2 and V3 example matrices. The exact capability list and
version-bounded semantic expectations live in
[Language Server](./500_lsp.md).

The server keeps diagnostics and semantic snapshots separately.

### Formatter

Formatting supports whole-document (`textDocument/formatting`), range
(`textDocument/rangeFormatting`), and on-type formatting
(`textDocument/onTypeFormatting`). All of them and `fol tool format` take the
indentation from the same place, so they agree on every line.

The formatter moves lines sideways and does not break or join them:

- a line inside `{ }`, `( )` or `[ ]` is indented four spaces more than the line
  that opened the delimiter, and the closing delimiter goes back to that line
- text that is lined up with the text behind the opening delimiter stays lined
  up
- a line that continues the statement above it gets one extra indent: behind an
  open `=`, `:` or operator, or with an operator or a `.method()` in front
- a continued line that is written deeper than the line above it stays one
  indent deeper; inside `( )` and `[ ]` nothing is indented unless you did it
- the text of an `asm[]` arm and of a multiline string or comment is not touched
- a missing `;` at the very end of the file is added
- leading and trailing blank lines are removed, and several blank lines in a row
  become one
- output ends with one newline, and `\r\n` becomes `\n` except inside a string,
  where it is part of the value
- `build.fol` follows the same rules as every other source file

### Snapshots

Diagnostics refresh on `didOpen` and `didChange`.

Semantic requests keep one semantic snapshot per open document version and
reuse it for hover, definition, type definition, implementation, document
highlight, signature help, references, prepare rename, rename, semantic tokens,
document/workspace symbols, completion, inlay hints, folding ranges, and
selection ranges until the document changes or closes.

## Compiler Truth

`fol-editor` does not create a second semantic engine.

Semantic truth still comes from:

- `fol-package`
- `fol-resolver`
- `fol-typecheck`
- `fol-diagnostics`

So the model is:

- Tree-sitter answers “what does this text structurally look like?”
- compiler crates answer “what does this code mean?”

For the current maintenance contract between compiler crates, LSP behavior, and
Tree-sitter assets, see:

- [Compiler Integration](./350_compiler_integration.md)
- [Feature Update Checklist](./450_feature_checklist.md)

## Current Practical Workflow

Use this as the language server entrypoint:

```text
fol tool lsp
```

It can be started from any folder. For each file that an editor opens, the server
looks upward for `build.fol` or `fol.work.yaml`, and a file outside of every package
is analyzed on its own.

Use:

```text
fol tool parse path/to/file.fol
fol tool highlight path/to/file.fol
fol tool symbols path/to/file.fol
fol tool format path/to/file.fol
fol tool references path/to/file.fol --line 12 --character 8
fol tool rename path/to/file.fol --line 12 --character 8 total
fol tool semantic-tokens path/to/file.fol
```

for parser/query debugging and validation.

The three Tree-sitter inspection commands use the parser generated at build
time, linked with the vendored tree-sitter C runtime, and execute queries
in-process:

- `parse` returns the real S-expression, node counts, and recovered
  `ERROR`/missing-node ranges
- `highlight` executes the shipped highlight query and returns every actual
  capture with its zero-based range and source text
- `symbols` executes the shipped symbol query and returns every actual symbol
  capture plus the number of captured scopes

All three include `parse_status=ok` or `parse_status=ERROR`. Syntax errors do
not prevent inspection of the recovered tree, so dead syntax examples can be
used to verify that a removed form still produces an `ERROR` node. The normal
inspection path does not shell out to the Tree-sitter CLI; only bundle
generation does.

These three commands need a `folc` built with the `tree-sitter` cargo feature
(`cargo build --release --bin folc --features tree-sitter`). A default build
reports that the runtime is missing instead of parsing.
