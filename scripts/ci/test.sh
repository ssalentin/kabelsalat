#!/usr/bin/env bash
# Unit suite, gated per AGENTS.md rule 50: green only when cargo exits 0 AND
# its output contains "test result: ok" (never a bare grep for "test result").
#
#   scripts/ci/test.sh [--shard I/N] [cargo test args...]
#
# --shard I/N runs every N-th test of the sorted test list, starting at the
# I-th (1-based), so N runners split the suite between them. The tests of one
# shard still run as threads of one process, as in a plain `cargo test`.
set -uo pipefail
shard=
if [ "${1:-}" = --shard ]; then
  shard=$2
  shift 2
fi
filters=()
if [ -n "$shard" ]; then
  i=${shard%/*}
  n=${shard#*/}
  if ! [[ "$i" =~ ^[0-9]+$ && "$n" =~ ^[0-9]+$ ]] || [ "$i" -lt 1 ] || [ "$i" -gt "$n" ]; then
    echo "--shard wants I/N with 1 <= I <= N, got $shard" >&2
    exit 2
  fi
  list=$(cargo test --locked --bin kabelsalat "$@" -- --list --format terse 2>/dev/null) || {
    echo "listing the tests failed" >&2
    exit 1
  }
  mapfile -t filters < <(sed -n 's/: test$//p' <<<"$list" | LC_ALL=C sort \
    | awk -v i="$i" -v n="$n" '(NR - 1) % n == i - 1')
  if [ "${#filters[@]}" -eq 0 ]; then
    echo "shard $shard has no tests" >&2
    exit 1
  fi
  echo "shard $shard: ${#filters[@]} of $(grep -c ': test$' <<<"$list") tests"
  filters=(--exact "${filters[@]}")
fi
log=$(mktemp)
cargo test --locked --bin kabelsalat "$@" -- "${filters[@]}" 2>&1 | tee "$log"
status=${PIPESTATUS[0]}
if [ "$status" -ne 0 ]; then
  echo "cargo test exited $status" >&2
  exit 1
fi
if ! grep -q '^test result: ok\.' "$log"; then
  echo 'cargo test output has no "test result: ok."' >&2
  exit 1
fi
