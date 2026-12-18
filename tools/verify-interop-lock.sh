#!/usr/bin/env bash
# Verify pinned git revisions for companion crates in Cargo.toml, Cargo.lock,
# book/src/950_interop/_index.md, and flake.nix outputHashes.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
manifest="$root/lang/tooling/fol-interop/Cargo.toml"
lockfile="$root/Cargo.lock"
flake="$root/flake.nix"
book="$root/book/src/950_interop/_index.md"
status=0

fail() {
  printf 'interop: %s\n' "$1" >&2
  status=1
}

revision_of() {
  sed -n "s/^$1 = .*rev = \"\([0-9a-f]\{40\}\)\".*/\1/p" "$2"
}

lock_revision_of() {
  awk -v pkg="$1" '
    /^\[\[package\]\]/ { in_pkg=0; next }
    /^name = / { in_pkg=($3 == "\"" pkg "\""); next }
    in_pkg && /^source = / {
      s=$3
      gsub(/^.*#/, "", s)
      gsub(/"/, "", s)
      print s
      exit
    }
  ' "$lockfile"
}

lock_version_of() {
  awk -v pkg="$1" '
    /^\[\[package\]\]/ { in_pkg=0; next }
    /^name = / { in_pkg=($3 == "\"" pkg "\""); next }
    in_pkg && /^version = / {
      v=$3
      gsub(/"/, "", v)
      print v
      exit
    }
  ' "$lockfile"
}

for component in parc linc gerc; do
  revision="$(revision_of "$component" "$manifest")"
  if [ -z "$revision" ]; then
    fail "$component is not pinned to a 40-character git revision in Cargo.toml"
    continue
  fi

  if grep -Eq "^$component = .*path = " "$manifest"; then
    fail "$component is a path dependency; interop components are pinned by revision"
  fi

  if ! grep -Fq "$revision" "$book"; then
    fail "the interop book does not quote the pinned $component revision $revision"
  fi

  locked="$(lock_revision_of "follang-$component")"
  if [ "$locked" != "$revision" ]; then
    fail "Cargo.lock resolves follang-$component to '${locked:-missing}' instead of $revision"
  fi
done

asma_rev=""
asma_manifests=(
  "$root/lang/compiler/fol-resolver/Cargo.toml"
  "$root/lang/compiler/fol-typecheck/Cargo.toml"
  "$root/lang/execution/fol-backend/Cargo.toml"
  "$root/lang/tooling/fol-editor/Cargo.toml"
  "$root/lang/tooling/fol-frontend/Cargo.toml"
)

for asma_manifest in "${asma_manifests[@]}"; do
  rev="$(revision_of "asma" "$asma_manifest")"
  if [ -z "$rev" ]; then
    fail "asma is not pinned to a 40-character git revision in ${asma_manifest#"$root"/}"
    continue
  fi
  if grep -Eq '^asma = .*path = ' "$asma_manifest"; then
    fail "asma is a path dependency in ${asma_manifest#"$root"/}"
  fi
  if [ -z "$asma_rev" ]; then
    asma_rev="$rev"
  elif [ "$rev" != "$asma_rev" ]; then
    fail "asma revision $rev in ${asma_manifest#"$root"/} differs from $asma_rev"
  fi
done

if [ -n "$asma_rev" ]; then
  locked_asma="$(lock_revision_of "follang-asma")"
  if [ "$locked_asma" != "$asma_rev" ]; then
    fail "Cargo.lock resolves follang-asma to '${locked_asma:-missing}' instead of $asma_rev"
  fi
fi

for pkg in follang-asma follang-gerc follang-linc follang-parc; do
  version="$(lock_version_of "$pkg")"
  if [ -z "$version" ]; then
    fail "$pkg is missing from Cargo.lock"
    continue
  fi
  if ! grep -Eq "\"${pkg}-${version}\" = \"sha256-[^\"]+\";" "$flake"; then
    fail "flake.nix outputHashes is missing a sha256 entry for ${pkg}-${version}"
  fi
done

if grep -Eq '^\[patch\."https://github\.com/fol-lang/' "$root/Cargo.toml"; then
  fail "root Cargo.toml patches a pinned interop component"
fi

if [ "${1:-}" = "--locked" ]; then
  ( cd "$root" && cargo metadata --locked --format-version 1 >/dev/null ) \
    || fail "cargo cannot resolve the pinned components with --locked"
fi

if [ "$status" -eq 0 ]; then
  printf 'interop: pins verified\n'
fi
exit "$status"
