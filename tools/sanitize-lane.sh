#!/usr/bin/env bash
# Runs one half of the sanitizer lane and fails unless it ran at least the
# expected number of tests, all passing.
#
#   tools/sanitize-lane.sh <lane> <minimum-passed> <cargo test command...>
set -euo pipefail

lane="$1"
minimum="$2"
shift 2

log="$(mktemp "${TMPDIR:-/tmp}/fol-$lane.XXXXXX")"
trap 'rm -f -- "$log"' EXIT

status=0
"$@" 2>&1 | tee "$log" || status=$?
if [ "$status" -ne 0 ]; then
  printf '%s: cargo test exited with %s\n' "$lane" "$status" >&2
  exit "$status"
fi

passed="$(awk '/^test result: ok\./ { n = $4 } END { print n + 0 }' "$log")"
if [ "$passed" -lt "$minimum" ]; then
  printf '%s: %s test(s) passed, expected at least %s; the filter selected too few\n' \
    "$lane" "$passed" "$minimum" >&2
  exit 1
fi
printf '%s: %s test(s) passed\n' "$lane" "$passed"
