# FOL External Dependency Map

> Purpose: run the FOL toolchain (`fol` + `follang-asma`, `follang-gerc`, `follang-linc`, `follang-parc`) on **pure Rust `std` with zero external crates**, as the stepping stone to bootstrapping FOL in FOL.

## Status

- **Every build, with any feature set: 0 external crates.**
  `cargo tree --workspace --all-features -e all --target all` lists only first-party packages and the four sibling crates.
- **Every sibling crate: 0 external crates** (normal, build and dev).
- **`Cargo.lock`: 54 → 0 registry packages.**
- The opt-in `tree-sitter` feature of `fol-editor` (forwarded by `fol-frontend` and the root package as `tree-sitter`) needs no crates. It compiles the vendored tree-sitter C runtime, `lang/tooling/fol-editor/tree-sitter/runtime/` (upstream tree-sitter 0.26.11, MIT, `src/` and `include/` byte-identical to the release minus `src/wasm/`), together with the generated parser, using the system C compiler. The compiler never needs the feature; it exists for grammar/query verification and the `folc tool parse|highlight|symbols` commands.
- Release `folc`: 43.2 MB → 30.9 MB; with `--features tree-sitter`: 42.1 MB → 39.8 MB.

### Sibling pins

| Crate | Repository | Pinned Revision |
|---|---|---|
| `follang-asma` | `https://github.com/fol-lang/asma` | `83372eab67e5e7b30d0fd5bbb804e7f9e55c3932` |
| `follang-gerc` | `https://github.com/fol-lang/gerc` | `0d3849e98ef92e6a000824a835f687ceb9f05da0` |
| `follang-linc` | `https://github.com/fol-lang/linc` | `73456a7720e18c6a0085be9a9f86087607836eaf` |
| `follang-parc` | `https://github.com/fol-lang/parc` | `ce40ee7020b1cf130ccc3c67a29581ca6aeb5c92` |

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
| `blake3` (+ `cc` SIMD build) | asma, gerc, linc, parc | A std-only BLAKE3 module, shipped as `parc::blake3` (used by linc and gerc) and a copy in asma. On x86_64 Linux it runs the crate's own SSE2, SSE4.1 and AVX2 assembly through naked functions with crate-local symbols and tables; the object code is byte-identical to the crate's `.S` files. Other x86 targets use std intrinsics (SSE4.1, AVX2), aarch64 uses NEON, and the rest use portable code, all with runtime detection. AVX-512 hosts use AVX2. Digests are bit-identical to the crate. |
| `syn` | gerc | `gerc/src/rust_syntax.rs`: a std validator for the generated Rust. |
| `serde`, `serde_json` | fol-diagnostics, fol-editor, fol-frontend, fol (dev), asma, linc, parc | One shared pure-std JSON module, a port of serde_json 1.0.145 with byte-identical output: `ToJson`/`FromJson`, `Value`, `RawValue`, `json!`, and `json_struct!`/`json_enum!` in place of the derives. It ships as the `fol-json` crate, `parc::json` (used by linc) and `asma::json`. |
| `object` | asma, linc | In-house ELF64, Mach-O 64, COFF and `ar` readers and writers. |
| `tree-sitter`, `cc` (+ 22 transitive crates, among them `regex`) | fol-editor (`tree-sitter` feature) | The tree-sitter C runtime 0.26.11 vendored under `fol-editor/tree-sitter/runtime/`; `build.rs` compiles it and the generated parser by running the C compiler (`CC_<target>`, `TARGET_CC`/`HOST_CC`, `CC`, else `cc`) and `ar` directly, with the flags `cc` used. `src/tree_sitter/runtime.rs` is an in-tree FFI binding with RAII wrappers that ports the crate's query errors, predicate validation and capture iteration. `src/tree_sitter/regex.rs` is a pure-std backtracking matcher for `#match?` predicates: literals, escapes, `.`, classes with ranges and negation, groups, alternation, `^`/`$`, and greedy or lazy `*`, `+`, `?`, `{m,n}`, with the `is_match` result of `regex::bytes::Regex`. Valid patterns outside that subset (`\d`, `\w`, `\p{..}`, `\b`, flags, named groups, nested classes, class set operations) fail query compilation with `Unsupported regex`; none of the shipped queries use them. GCC- and Clang-compatible compilers only; MSVC targets are refused. |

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
- **BLAKE3:** 850k-input differential against the crate (portable, SSE2, SSE4.1, AVX2, auto-detected) plus the official vectors and 40,920 kernel-level comparisons on x86_64; the intrinsics configuration and NEON (under qemu-aarch64) separately. Dispatch checked under qemu-x86_64 Haswell, Nehalem and Core 2 CPU models.
- **tree-sitter:** 22,518 CLI cases (every tracked `.fol` file and error paths, `tool parse|highlight|symbols` × `human|plain|json`): 0 differing; `tool tree generate` bundles identical. In-process dumps of parse results and every capture for 2,478 sources under the shipped queries plus 48 predicate-heavy ones (229 MB, 1.69 M captures) and 33 query-compile errors: byte-identical. The regex engine against `regex` 1.13.0: 6.09 M comparisons on the shipped patterns and 2.4 M on 60,000 random patterns, 0 mismatches. The vendored runtime compiles to the same instructions as the crate's build.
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

The `tree-sitter` feature before and after, in-process (minimum of 60 runs over four interleaved rounds) on the three largest `.fol` files (60, 46 and 42 KB) and a 2.37 MB concatenation of every tracked `.fol` file:

| Operation | Before | After |
|---|---|---|
| parse 60 / 46 / 42 KB | 4.90 / 5.12 / 6.80 ms | 4.58 / 4.88 / 6.71 ms |
| highlights query 60 / 46 / 42 KB | 47.3 / 48.1 / 50.5 ms | 45.9 / 46.4 / 48.8 ms |
| locals query 60 / 46 / 42 KB | 17.1 / 17.7 / 20.1 ms | 16.3 / 16.8 / 19.3 ms |
| symbols query 60 / 46 / 42 KB | 16.9 / 17.3 / 19.7 ms | 16.2 / 16.6 / 19.3 ms |
| 2.37 MB: parse / highlights / locals / symbols | 402 / 645 / 521 / 498 ms | 393 / 626 / 511 / 489 ms |

Through the CLI (`folc --output json tool parse|highlight|symbols`, nine interleaved rounds) wall time is equal within measurement noise and peak RSS is 0.4–0.7 MB lower on the single files and 145.7 → 141.4 MB for `tool highlight` on the 2.37 MB file. Each shipped `#match?` pattern runs in 2.4–10.7 ns per identifier against 7.5–12.5 ns for `regex`; ad-hoc patterns outside the shipped queries can be up to about 2.5× slower than `regex` per call.

Inside the siblings, JSON encoding is faster than before (serialization about 2× serde_json; linc encode 8–10% and decode 4–6% faster), and parc's encode path uses 0.45× the instructions it did. BLAKE3 runs the crate's own assembly: under callgrind it executes 0.9995–0.9996× the crate's instructions at 64 KiB, 1 MiB and 64 MiB on AVX2, SSE4.1 and SSE2, and pinned timing medians are 0.989–1.016× the crate's speed from 32 B to 64 MiB. `Hasher` is 1,912 bytes against 1,920. On AVX-512 hosts the crate would switch to its AVX-512 assembly; that backend is not enabled here because no available emulator could run it.

## Verification Gates

Run from the repo root inside `nix develop`:

```bash
# Zero externals in every build (both print nothing / 0)
cargo tree --workspace --all-features -e all --target all --prefix none | grep -v '^fol'
grep -c 'source = "registry' Cargo.lock

make fmt-check && make lint && make book-check && make tree-check
make test-editor
make test
cargo test -p fol --test v6_asm
make test-interop
make test-v4-sanitize
```

For sibling crates, run `cargo test` (and `cargo clippy --all-targets --all-features -- -D warnings`) in each modified repo, push, then repin as above.
