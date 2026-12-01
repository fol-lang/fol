#!/usr/bin/env bash
set -euo pipefail

actual=$(realpath -e -- "$1")
expected=$(realpath -e -- "$2")
manifest=.fol-tree-generated
test -f "$expected/$manifest" && test ! -L "$expected/$manifest"
test -f "$actual/$manifest" && test ! -L "$actual/$manifest"
cmp -- "$actual/$manifest" "$expected/$manifest"
for required in src/grammar.json queries/fol/highlights.scm tree-sitter.json; do
    grep -Fxq -- "$required" "$expected/$manifest"
done
while IFS= read -r relative; do
    case "$relative" in
        ''|/*|../*|*/../*|*/..|./*|*/./*) echo "invalid generated path: $relative" >&2; exit 1;;
        src/parser.c|src/node-types.json|src/tree_sitter/*) continue;;
    esac
    for root in "$actual" "$expected"; do
        part="$relative"
        while test "$part" != .; do
            test ! -L "$root/$part" || { echo "symlink in bundle: $part" >&2; exit 1; }
            part=$(dirname -- "$part")
        done
        test -f "$root/$relative"
    done
    cmp -- "$actual/$relative" "$expected/$relative" || {
        echo "tree bundle differs from generator: $relative; run make tree" >&2
        exit 1
    }
done < "$expected/$manifest"
