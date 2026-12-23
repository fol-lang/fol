# Regenerating the runtime's tables

`src/unicode_tables.asm` and `src/libm_tables.asm` are written by
`generate_tables.rs`:

```sh
rustc --edition 2021 -O tools/generate_tables.rs -o /tmp/generate_tables
/tmp/generate_tables src
```

The builders are in `tables.rs`. `test/native_runtime_math.rs` includes them and
checks that both files are current. Letter, digit and case properties come from
the standard library of the `rustc` in use; normalization data comes from
`unicode_tables.rs`.

## Normalization data

`unicode_tables.rs` is generated, not hand-written. Normalization needs the
canonical and compatibility decomposition mappings, the combining classes, and
the composition pairs with exclusions applied, which `std` does not expose.
`generate_unicode_tables.rs` computes them with the `unicode-normalization`
crate, in a scratch package outside this repository:

```sh
cargo new /tmp/gen --lib && cd /tmp/gen
cargo add unicode-normalization
mkdir -p src/bin && cp <repo>/lang/execution/fol-runtime-fol/tools/generate_unicode_tables.rs src/bin/gen.rs
cargo run --release --bin gen 2>/dev/null > <repo>/lang/execution/fol-runtime-fol/tools/unicode_tables.rs
```

Then run `generate_tables` as above, and `FOL_EXPECTED_UPDATE=1 cargo test --test
native_runtime_str` to record the new mappings in
`test/runtime_expected/str_unicode.txt`.

- **Composition pairs are primary, not fully decomposed.** `U+1EDB` composes
  from `U+01A1 + U+0301`, and `U+01A1` is itself a composite, so the full NFD is
  three characters. Filtering on a two-character NFD drops every multi-level
  composite.
- **Hangul is excluded from every table.** It decomposes and composes by the
  arithmetic in the standard.
