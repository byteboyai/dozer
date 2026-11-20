#!/usr/bin/env bash
# Uses fresh isolated data by default. Real Keychain unless --mock-keychain is passed.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KEYCHAIN_MODE=system
for arg in "$@"; do [[ "$arg" != --mock-keychain ]] || KEYCHAIN_MODE=mock; done
OUT="${PROBE_OUT:-$(mktemp -d /tmp/dozer-cef-multi.XXXXXX)}"
PROBE_OUT="$OUT" PROBE_SCOPE=project:p1 PROBE_MULTI_TARGET=1 \
PROBE_FINISH_ON_READY=1 PROBE_EXIT_AFTER_MS="${PROBE_EXIT_AFTER_MS:-30000}" \
  bash "$ROOT/scripts/run-probe.sh" "$@"
python3 "$ROOT/scripts/validate-multitarget.py" "$OUT/report.jsonl" "$KEYCHAIN_MODE"
