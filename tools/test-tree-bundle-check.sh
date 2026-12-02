#!/usr/bin/env bash
set -euo pipefail

checker="$(cd -- "$(dirname -- "$0")" && pwd)/check-tree-bundle.sh"
scratch=$(mktemp -d "${TMPDIR:-/tmp}/fol-tree-check-controls.XXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
for root in actual expected; do
    mkdir -p "$scratch/$root/src" "$scratch/$root/queries/fol"
    printf '%s\n' src/grammar.json queries/fol/highlights.scm tree-sitter.json src/parser.c > "$scratch/$root/.fol-tree-generated"
    printf 'grammar\n' > "$scratch/$root/src/grammar.json"
    printf 'highlights\n' > "$scratch/$root/queries/fol/highlights.scm"
    printf 'config\n' > "$scratch/$root/tree-sitter.json"
done
check() { bash "$checker" "$scratch/actual" "$scratch/expected"; }
fingerprint() { (cd "$scratch/actual"; find . -type f -print0 | sort -z | xargs -0 sha256sum); }
reject() {
    before=$(fingerprint)
    if check > "$scratch/diagnostic" 2>&1; then echo 'accepted stale bundle' >&2; exit 1; fi
    test "$(fingerprint)" = "$before"
}
before=$(fingerprint)
check
test "$(fingerprint)" = "$before"
printf 'stale\n' > "$scratch/actual/queries/fol/highlights.scm"
reject
cp "$scratch/expected/queries/fol/highlights.scm" "$scratch/actual/queries/fol/highlights.scm"
rm "$scratch/actual/src/grammar.json"
reject
cp "$scratch/expected/src/grammar.json" "$scratch/actual/src/grammar.json"
printf 'extra\n' >> "$scratch/actual/.fol-tree-generated"
reject
cp "$scratch/expected/.fol-tree-generated" "$scratch/actual/.fol-tree-generated"
rm "$scratch/actual/queries/fol/highlights.scm"
ln -s "$scratch/expected/queries/fol/highlights.scm" "$scratch/actual/queries/fol/highlights.scm"
reject
rm "$scratch/actual/queries/fol/highlights.scm"
cp "$scratch/expected/queries/fol/highlights.scm" "$scratch/actual/queries/fol/highlights.scm"
check
printf 'PASS: current bundle accepted; drift, missing files, manifest changes and symlinks rejected without mutation\n'
