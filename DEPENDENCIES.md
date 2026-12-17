# FOL External Dependency Map

> Purpose: run the FOL toolchain (`fol` + `follang-asma`, `follang-gerc`, `follang-linc`, `follang-parc`) on **pure Rust `std` with zero external crates**, as the stepping stone to bootstrapping FOL in FOL.

## Status

- **Default build (`folc`, `fol`, every workspace crate without features): 0 external crates.**
  `cargo tree --workspace -e normal,build` lists only first-party packages.
- **Every sibling crate: 0 external crates** (normal, build and dev).
- **Only remaining externals:** the opt-in `tree-sitter` feature of `fol-editor` (forwarded by `fol-frontend` and the root package as `tree-sitter`). It pulls `tree-sitter`, `cc` and their transitive crates (24 packages). The compiler never needs it; it exists for grammar/query verification and `folc tool tree` parsing commands.
- `Cargo.lock`: 54 → 24 registry packages, all reachable only through that feature.
- Release `folc`: 43.2 MB → 30.9 MB.

### Sibling pins

| Crate | Repository | Pinned Revision |
|---|---|---|
| `follang-asma` | `https://github.com/fol-lang/asma` | `2afdbdcc7e184aaa27b223aad99d224d7a7d4b4c` |
| `follang-gerc` | `https://github.com/fol-lang/gerc` | `17a97d1e013d5d651ec3b0c67c4d5b4c8509e2d8` |
| `follang-linc` | `https://github.com/fol-lang/linc` | `90c7823330c71f1e0869f6389a7a3ede59bcabe7` |
| `follang-parc` | `https://github.com/fol-lang/parc` | `dc0a82562dcf0894793fb30d410ae9cc3377af4b` |

All four revisions live on each repository's `nodeps` branch.

> **When updating sibling pins:** update the `rev` in every referencing `Cargo.toml`, `cargoLock.outputHashes` in `flake.nix` (`nix store prefetch-file --unpack --json https://github.com/fol-lang/<repo>/archive/<rev>.tar.gz`), and for `parc`/`linc`/`gerc` the table in `book/src/950_interop/_index.md`, then run `tools/verify-interop-lock.sh --locked`. Repin order is PARC → LINC → GERC → FOL, and every crate must name the same parc revision.

---

## What Replaced Each Crate

| Removed crate(s) | Where | Replacement |
|---|---|---|
| `thiserror` | asma, gerc, linc, parc | Hand-written `Display`, `std::error::Error` and `From` impls. |
| `tempfile` | asma (dev), linc | A std temp-dir helper with RAII cleanup (`linc/src/native/tempdir.rs`). |
| `unicode-normalization` | parc | In-tree NFC tables and composition (`parc/src/unicode/`). |
| `stacker` (+ `psm`, `libc`, `cc`) | fol-parser, fol-resolver, fol-typecheck, fol-lower | `fol-stack`: in-tree on-demand stack growth with the same `maybe_grow(red_zone, stack_size, f)` contract, switching stacks with `asm!` on x86_64/aarch64 Linux and macOS. Other targets run the closure on the current stack, without growth. |
| `blake3` (+ `cc` SIMD build) | asma, gerc, linc, parc | Pure-std BLAKE3 with portable, SSE4.1, AVX2 and NEON backends and runtime detection, as `parc::blake3` (used by linc and gerc) and a copy in asma. Digests are bit-identical to the crate. |
| `syn` | gerc | `gerc/src/rust_syntax.rs`: a std validator for the generated Rust. |
| `serde`, `serde_json` | fol-diagnostics, fol-editor, fol-frontend, fol (dev), asma, linc, parc | One shared pure-std JSON module, a port of serde_json 1.0.145 with byte-identical output: `ToJson`/`FromJson`, `Value`, `RawValue`, `json!`, and `json_struct!`/`json_enum!` in place of the derives. It ships as the `fol-json` crate, `parc::json` (used by linc) and `asma::json`. |
| `object` | asma, linc | In-house ELF64, Mach-O 64, COFF and `ar` readers and writers. |
| `tree-sitter`, `cc` | fol-editor | Not removed: moved behind the opt-in `tree-sitter` feature. |

### Maintenance tools outside the build

Two standalone programs regenerate the in-tree Unicode tables. Neither is part of any workspace or build graph, and both run only when the Unicode version changes.

- `lang/execution/fol-runtime/tools/generate_unicode_tables.rs` links the `unicode-normalization` crate (see `tools/README.md`).
- `parc/tools/generate_unicode_tables.rs` is pure std: it reads `unicode-normalization`'s `src/tables.rs` as input data.

---

## Verification

Every step compared old and new byte for byte on generated corpora, not only through the test suites:

- **parc:** 229 cases, 2.1 GB of dumps, 170,594 checks: 0 differing.
- **linc:** 60 cases (22 real-library certifications, 31 native inspections), 1.13 GB: 0 differing.
- **asma:** 25,249 CLI cases: 0 mismatches (key order of one `HashMap`, which already varied run to run, excepted).
- **fol:** 908 golden cases across `--output json`, every `--json` command, `tool asm`, and LSP sessions: 0 mismatches apart from the pinned revisions recorded in C-import provenance.
- **BLAKE3:** 650k-input differential against the crate plus the official vectors, on x86_64 and aarch64.
- **Test suites:** unchanged pass/fail sets against the pre-change baseline; the failures that remain predate this work.

### Performance and memory

Release `folc` before and after, five interleaved rounds per workload (minimum wall time, peak RSS):

| Workload | Before | After | Peak RSS before → after |
|---|---|---|---|
| `code check` icetea | 56.78 s | 56.52 s | 133.8 → 133.5 MB |
| `code check` luna (plain / json) | 2.914 / 2.916 s | 2.895 / 2.902 s | 343.3 → 344.0 / 343.4 → 342.8 MB |
| LSP session replay | 4.161 s | 4.129 s | 325.0 → 323.5 MB |
| `code check` buzz | 349 ms | 348 ms | 35.9 → 35.4 MB |
| `tool bind c` lua / sqlite / zlib | 125 / 95 / 47 ms | 117 / 88 / 47 ms | equal |
| `tool asm` asm / check / inspect | 73 / 47 / 29 ms | 72 / 45 / 26 ms | equal or lower |
| `tool asm disasm`, deep nesting (40 runs) | 13.3 / 5.3 ms | 12.8 / 5.0 ms | equal or lower |

Inside the siblings, JSON encoding is faster than before (serialization about 2× serde_json; linc encode 8–10% and decode 4–6% faster), and parc's encode path uses 0.45× the instructions it did. BLAKE3 matches the crate's hand-written assembly at small inputs and is within 0.88–0.93× of it at 64 KiB and above, at or above the crate's own pure-Rust path everywhere.

## Verification Gates

Run from the repo root inside `nix develop`:

```bash
# Zero externals in the default build
cargo tree --workspace -e normal,build --prefix none | grep -v '^fol'

make fmt-check && make lint && make book-check && make tree-check
make test-editor
make test
cargo test -p fol --test v6_asm
make test-interop
make test-v4-sanitize
```

For sibling crates, run `cargo test` (and `cargo clippy --all-targets --all-features -- -D warnings`) in each modified repo, push, then repin as above.
