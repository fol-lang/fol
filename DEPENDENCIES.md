# FOL External Dependency Map & Zero-Dependency Roadmap

> Purpose: Prepare the FOL toolchain (`fol` + `follang-asma`, `follang-gerc`, `follang-linc`, `follang-parc`) to run on **pure Rust `std` with zero external crates** as the stepping stone to bootstrapping FOL in FOL.

## Snapshot Summary

- **Total first-party crates:** `27` (`23` in this workspace + `4` sibling FOL crates)
- **Already zero external dependencies (`std`-only):** `14` of `23` workspace crates
- **Direct external crates (normal + build):** `11` (`5` in `fol`, `6` additional in sibling crates)
- **Total external crates in `Cargo.lock` (direct + transitive):** `54`
- **Core `folc` compiler (excluding `fol-editor`):** only `3` direct external crates inside `fol` (`stacker`, `serde`, `serde_json`) + `6` inside sibling crates (`thiserror`, `tempfile`, `unicode-normalization`, `blake3`, `syn`, `object`).

### First-Party Sibling Crates (Part of FOL)

| Crate | Repository | Pinned Revision |
|---|---|---|
| `follang-asma` | `https://github.com/fol-lang/asma` | `94bc217785eb9cd552e6275596f5aed8ba3a86cd` |
| `follang-gerc` | `https://github.com/fol-lang/gerc` | `fedd86e77358a54cf2b72815dc69efc8305d72b0` |
| `follang-linc` | `https://github.com/fol-lang/linc` | `1a925fa07ce32a6cffa6814ddedafebebf1f22dc` |
| `follang-parc` | `https://github.com/fol-lang/parc` | `97a2dee3453219f928738a1e7f96aad830909e17` |

> **Important when updating sibling pins:** update the `rev` in all referencing `Cargo.toml` files, update `cargoLock.outputHashes` in `flake.nix`, and for `parc`/`linc`/`gerc` also update the pinned revision table in `book/src/950_interop/_index.md` so `tools/verify-interop-lock.sh` passes.

---

## First-Party Crate Matrix

### Zero External Dependencies (14 Crates — Already Pure `std`)

| Crate | Notes |
|---|---|
| `fol-abi` | Pure `std` |
| `fol-backend` | Internal crates + `follang-asma` only |
| `fol-build` | Pure `std` |
| `fol-intrinsics` | Pure `std` |
| `fol-kernel` | Pure `std` |
| `fol-lexer` | Pure `std` |
| `fol-logic` | Pure `std` |
| `fol-package` | Pure `std` |
| `fol-proof` | Pure `std` |
| `fol-runtime` | Pure `std` (also ships its own `no_std` core + pure-`std` Unicode NFC in `src/normalize.rs` & `src/unicode_tables.rs`) |
| `fol-self` | Pure `std` |
| `fol-stream` | Pure `std` |
| `fol-testkit` | Pure `std` |
| `fol-types` | Pure `std` |

### First-Party Crates With Direct External Dependencies (11 Crates)

| First-Party Crate | Direct External Dependencies (normal / build) | Dev-Only External |
|---|---|---|
| `fol` (root package) | *(none — only `fol-frontend`)* | `serde_json` |
| `fol-diagnostics` | `serde`, `serde_json` | — |
| `fol-parser` | `stacker` | — |
| `fol-resolver` | `stacker` | — |
| `fol-typecheck` | `stacker` | — |
| `fol-lower` | `stacker` | — |
| `fol-frontend` | `serde_json` | — |
| `fol-editor` | `serde`, `serde_json`, `tree-sitter`, `cc` *(build)* | — |
| `follang-asma` | `blake3`, `object`, `serde`, `serde_json`, `thiserror` | `tempfile` |
| `follang-parc` | `blake3`, `serde`, `serde_json`, `thiserror`, `unicode-normalization` | — |
| `follang-linc` | `blake3`, `object`, `serde`, `serde_json`, `tempfile`, `thiserror` | — |
| `follang-gerc` | `blake3`, `syn`, `thiserror` | — |

---

## Detailed Map of All 11 Direct External Crates

### 1. `thiserror` `2.0.18`
- **Direct dependents:** `follang-asma`, `follang-gerc`, `follang-linc`, `follang-parc`
- **Transitive footprint:** `thiserror-impl`, `proc-macro2`, `quote`, `syn`, `unicode-ident`
- **Usage:** `#[derive(Error)]` on error enums (`Display` + `std::error::Error` + `From` impls).
- **Pure-`std` replacement:** Manual `impl fmt::Display`, `impl std::error::Error`, and `impl From<...>` (typically 10–30 lines per crate).
- **Effort:** Trivial.

### 2. `tempfile` `3.27.0`
- **Direct dependents:** `follang-linc` (normal), `follang-asma` (dev-only)
- **Transitive footprint:** `fastrand`, `getrandom`, `rustix`, `linux-raw-sys`, `errno`, `bitflags`, `once_cell`, `windows-sys`, `windows-link`
- **Usage:** Creating temporary directories/files for compiler ABI probe invocations in `linc` and object tests in `asma`.
- **Pure-`std` replacement:** ~40 LOC RAII `TempDir` helper using `std::env::temp_dir()`, `std::process::id()`, an `AtomicU64` counter, `std::fs::create_dir`, and `impl Drop` calling `let _ = std::fs::remove_dir_all(&self.path);` (same pattern already used in `fol-testkit`).
- **Effort:** Trivial.

### 3. `unicode-normalization` `0.1.25`
- **Direct dependents:** `follang-parc`
- **Transitive footprint:** `tinyvec`, `tinyvec_macros`
- **Usage:** NFC normalization of C23 identifiers (UAX #31).
- **Pure-`std` replacement:** Reuse or mirror the pure-`std` Unicode normalization tables and NFC algorithm already implemented in `lang/execution/fol-runtime/src/normalize.rs` and `lang/execution/fol-runtime/src/unicode_tables.rs`.
- **Effort:** Trivial.

### 4. `stacker` `0.1.24`
- **Direct dependents:** `fol-parser`, `fol-resolver`, `fol-typecheck`, `fol-lower`
- **Transitive footprint:** `psm`, `libc`, `cfg-if`, `cc`, `windows-sys`
- **Exact call sites (4 total across the entire codebase):**
  1. `lang/compiler/fol-parser/src/ast/parser_parts/binary_expression_parsers.rs:13`
  2. `lang/compiler/fol-resolver/src/traverse/node/mod.rs:68`
  3. `lang/compiler/fol-typecheck/src/exprs/mod.rs:653`
  4. `lang/compiler/fol-lower/src/exprs/expressions.rs:586`
- **Usage:** `stacker::maybe_grow(256 * 1024, 4 * 1024 * 1024, || ...)` to avoid stack overflow on pathologically nested expressions (`1 + (1 + (1 + ...))`).
- **Pure-`std` replacement:** Either convert the 4 hot recursive expression walkers to explicit heap worklists/iterative loops (best long-term and directly portable to FOL), or run the compiler front-end passes on a `std::thread::Builder::new().stack_size(32 * 1024 * 1024)` worker thread plus an explicit recursion-depth cap returning a clean diagnostic.
- **Effort:** Easy.

### 5. `blake3` `1.8.5`
- **Direct dependents:** `follang-asma`, `follang-gerc`, `follang-linc`, `follang-parc`
- **Transitive footprint:** `arrayref`, `arrayvec`, `constant_time_eq`, `cpufeatures`, `cc` (build script for C/asm SIMD)
- **Usage:** Content-addressed digests for `.o` object caches, C-import manifests, and build provenance fingerprints (`content_digest_hex`).
- **Pure-`std` replacement:** Implement the standard ~250 LOC reference BLAKE3 compression + chunk-tree algorithm in pure Rust `std` (identical output hex digests — preserves full cache/manifest compatibility with zero format changes).
- **Effort:** Easy.

### 6. `syn` `2.0.104`
- **Direct dependents:** `follang-gerc`
- **Transitive footprint:** `proc-macro2`, `quote`, `unicode-ident`
- **Usage:** Parsing/validating generated Rust code tokens/AST inside `gerc`'s FFI emitter.
- **Pure-`std` replacement:** Replace `syn` validation with structural/balanced-delimiter emission invariants (note: `fol-backend` already validates generated Rust by compiling it with `rustc`), or drop `syn` behind a dev-only test if needed. Longer term, when FOL compiles natively without the Rust backend, `gerc` won't emit Rust at all.
- **Effort:** Easy–Medium.

### 7. `serde` `1.0.228` & 8. `serde_json` `1.0.145`
- **Direct dependents:**
  - `serde`: `fol-diagnostics`, `fol-editor`, `follang-asma`, `follang-linc`, `follang-parc`
  - `serde_json`: `fol-diagnostics`, `fol-editor`, `fol-frontend`, `follang-asma`, `follang-linc`, `follang-parc`, `fol` *(dev)*
- **Transitive footprint:** `serde_core`, `serde_derive`, `proc-macro2`, `quote`, `syn`, `unicode-ident`, `itoa`, `ryu`, `memchr`
- **Usage:**
  - `fol-diagnostics`: `--json` diagnostic schema and LSP diagnostic wire format.
  - `fol-frontend`: `--json` CLI command summaries (`folc tool ... --json`, `folc code check --json`).
  - `fol-editor`: LSP JSON-RPC 2.0 request/response/notification structs.
  - `asma` / `linc` / `parc`: JSON serialization of inspection reports, IR dumps, and `.folabi.json` manifests.
- **Pure-`std` replacement:**
  - Write one tiny, zero-dependency JSON module (either a small workspace crate like `fol-json` or mirrored helper):
    - `JsonValue` (`Null`, `Bool`, `Int(i64)`, `Float(f64)`, `Str(String)`, `Array(Vec<JsonValue>)`, `Object(BTreeMap<String, JsonValue>)`)
    - Recursive-descent parser (~200 LOC) with proper `\uXXXX` surrogate-pair unescaping
    - Compact & pretty writer (~120 LOC) with proper string escaping
    - Minimal `ToJson` / `FromJson` traits implemented manually on the fixed set of DTO structs (diagnostics, LSP wire types, manifests).
  - Removing `serde` + `serde_json` + `thiserror` + `syn` completely eliminates **all proc-macros** from the build graph, dramatically cutting clean compile times as well.
- **Effort:** Medium (tedious but mechanical — mostly LSP DTO structs in `fol-editor/src/lsp/types.rs` and manifest DTOs in `parc`/`linc`).

### 9. `object` `0.37.3`
- **Direct dependents:** `follang-asma`, `follang-linc`
- **Transitive footprint:** `crc32fast`, `hashbrown` (`0.15.5` + `0.17.1`), `indexmap`, `equivalent`, `foldhash`, `memchr`, `ar_archive_writer`, `r-efi`
- **Usage:**
  - `follang-asma`:
    - `src/object/emit.rs`: writes relocatable ELF64 (`.text`, `.rodata`, `.data`, `.bss`, `.note.GNU-stack`, `.eh_frame`, `.rela.*`, `.symtab`, `.strtab`, `.shstrtab`), Mach-O 64, and COFF `.obj` files.
    - `src/object/read.rs`: parses ELF/Mach-O/COFF sections, symbols, and relocations for `asma disasm` and `asma inspect`.
  - `follang-linc`:
    - Reads ELF/Mach-O/COFF/archive (`.a` / `.so` / `.o`) symbol tables, `DT_NEEDED` dynamic dependencies, and architecture metadata for native C provider validation.
- **Pure-`std` replacement:**
  - Build a dedicated, zero-dependency binary format module (inside `asma` or a shared `follang-binfmt` crate used by both `asma` and `linc`):
    - **Stage 1 (Linux bootstrap MVP):** ELF64 relocatable `.o` writer + reader + `ar` archive reader + ELF64 shared library (`.so` `PT_DYNAMIC` / `.dynsym` / `DT_NEEDED`) reader (~700–1,000 LOC total; ELF64 headers/sections/relocs are simple fixed-size C structs).
    - **Stage 2 (Cross-platform parity):** Mach-O 64 (`LC_SEGMENT_64`, `LC_SYMTAB`, `LC_LOAD_DYLIB`) and PE/COFF reader/writer (~800–1,200 LOC).
- **Effort:** Hard (highest complexity, save for last).

### 10. `tree-sitter` `0.26.11` & 11. `cc` `1.2.67` *(build)*
- **Direct dependents:** `fol-editor` only
- **Transitive footprint:** `tree-sitter-language`, `regex`, `regex-automata`, `regex-syntax`, `aho-corasick`, `streaming-iterator`, `find-msvc-tools`, `shlex`
- **Usage:**
  - `fol-editor/build.rs` uses `cc` to compile `tree-sitter/src/parser.c` into the `fol-editor` library.
  - `fol-editor/src/tree_sitter.rs` links `tree-sitter` to run grammar/query/highlight verification tests and `folc tool tree` commands.
- **Bootstrap strategy:**
  - **Not required for a self-hosting `folc` compiler.**
  - Gate `fol-editor`'s tree-sitter runtime behind an optional Cargo feature (or split `fol-editor` out of `folc`'s core dependency tree) so the compiler binary builds with **0** tree-sitter / `cc` / `regex` crates while keeping `fol-editor` intact for IDE/Neovim users.

---

## Complete List of All 54 External Packages Currently in `Cargo.lock`

`aho-corasick`, `ar_archive_writer`, `arrayref`, `arrayvec`, `bitflags`, `blake3`, `cc`, `cfg-if`, `constant_time_eq`, `cpufeatures`, `crc32fast`, `equivalent`, `errno`, `fastrand`, `find-msvc-tools`, `foldhash`, `getrandom`, `hashbrown` (×2), `indexmap`, `itoa`, `libc`, `linux-raw-sys`, `memchr`, `object`, `once_cell`, `proc-macro2`, `psm`, `quote`, `r-efi`, `regex`, `regex-automata`, `regex-syntax`, `rustix`, `ryu`, `serde`, `serde_core`, `serde_derive`, `serde_json`, `shlex`, `stacker`, `streaming-iterator`, `syn`, `tempfile`, `thiserror`, `thiserror-impl`, `tinyvec`, `tinyvec_macros`, `tree-sitter`, `tree-sitter-language`, `unicode-ident`, `unicode-normalization`, `windows-link`, `windows-sys`

---

## Recommended Execution Phases

Execute one phase at a time; keep all CI gates green after every phase.

| Phase | Target Crates Removed | Repos Touched | External Packages Left (approx.) |
|---|---|---|---|
| **Phase 1** | `thiserror`, `tempfile`, `unicode-normalization` | `asma`, `gerc`, `linc`, `parc`, `fol` (pins) | ~41 |
| **Phase 2** | `stacker` (4 sites) | `fol` | ~37 |
| **Phase 3** | `blake3` (pure-`std` reference BLAKE3) | `asma`, `gerc`, `linc`, `parc`, `fol` (pins) | ~32 |
| **Phase 4** | `syn`, `serde`, `serde_json` (shared pure-`std` JSON) | `fol`, `asma`, `gerc`, `linc`, `parc` | ~22 |
| **Phase 5** | `object` (in-house ELF64/ar + Mach-O/COFF) | `asma`, `linc`, `fol` (pins) | ~12 *(only `fol-editor`'s `tree-sitter`+`cc`!)* |
| **Phase 6** | Decouple `fol-editor` tree-sitter from core `folc` | `fol` | **0 in `folc` compiler** |

---

## Verification Gates After Each Phase

Run from repo root (`/home/bresilla/data/code/bresilla/fol`):

```bash
# Confirm external dependency count dropped as expected
cargo tree --workspace --edges normal,build --no-dedupe | grep -v "fol"

# Formatting, lint, docs, grammar
make fmt-changed && make fmt-check && make lint && make book-check && make tree-check

# Test suites
make test-editor
make test-crates
cargo test -p fol --test v6_asm
make test-interop
make test-integration
```

For sibling crates, run `cargo test` in each modified sibling repo, push to GitHub, update pinned `rev`s + `flake.nix` SRI hashes (`nix store prefetch-file --unpack --json https://github.com/fol-lang/<repo>/archive/<rev>.tar.gz`), and verify `tools/verify-interop-lock.sh`.
