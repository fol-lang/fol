set -euo pipefail

: "${FOL_FREESTANDING_RUSTC:?Set the pinned rustc with Thumb, RISC-V and Wasm targets}"
[[ $FOL_FREESTANDING_RUSTC == /nix/store/* && -x $FOL_FREESTANDING_RUSTC ]]
[[ $("$FOL_FREESTANDING_RUSTC" --version) == 'rustc 1.89.0 '* ]]
work=$(mktemp -d "${TMPDIR:-/tmp}/fol-freestanding-runtime.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
"$FOL_FREESTANDING_RUSTC" --edition=2021 --test -D warnings \
    lang/execution/fol-runtime/src/portable_callback.rs -o "$work/runtime-tests"
"$work/runtime-tests" --test-threads=1
for target in thumbv7em-none-eabi riscv64gc-unknown-none-elf wasm32-unknown-unknown; do
    "$FOL_FREESTANDING_RUSTC" --edition=2021 --crate-name fol_runtime --crate-type=rlib \
        --target "$target" -C panic=abort -D warnings \
        lang/execution/fol-runtime/src/freestanding.rs -o "$work/$target.rlib"
    [[ -s $work/$target.rlib ]]
    printf 'Compiled no_std runtime subset for %s (not a FOL product)\n' "$target"
done
