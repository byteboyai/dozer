#!/usr/bin/env bash
# Real-engine fixture for snapshot refs + v2 locators.
#
# Usage: scripts/run-ref-locator-fixture.sh [--mock-keychain]
#
# Composes one expression: observation (retains snapshot refs), then resolves a
# ref, a disabled ref, a ref from another snapshot, role+name (open shadow DOM),
# label, CSS and an ambiguous CSS locator. The host-side identity validation and
# decoders are covered by dozer-browser-use tests; this fixture checks the real
# page/DOM behavior.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DOZER_ROOT="$(cd "$ROOT/../.." && pwd)"
EXTRA=()
if [[ "${1:-}" == "--mock-keychain" ]]; then
  EXTRA=(--mock-keychain)
fi

BASE="${PROBE_FIXTURE_OUT:-$(mktemp -d /tmp/dozer-cef-refs.XXXXXX)}"
mkdir -p "$BASE"
SCRIPT="$BASE/ref-locator.js"
( cd "$DOZER_ROOT" && cargo run -q --offline -p dozer-browser-use --example print_ref_locator_fixture ) >"$SCRIPT"
[[ -s "$SCRIPT" ]] || { echo "error: empty ref/locator script" >&2; exit 1; }

PROBE_OUT="$BASE/probe" \
PROBE_PROFILE_DIR="$BASE/profile" \
PROBE_URL="http://127.0.0.1:8123/main.html" \
PROBE_EXIT_AFTER_MS="${PROBE_EXIT_AFTER_MS:-6000}" \
PROBE_JS_FILE="$SCRIPT" \
PROBE_SCOPE=project:p1 \
  bash "$ROOT/scripts/run-probe.sh" "${EXTRA[@]}" >"$BASE/probe.log" 2>&1

python3 "$ROOT/scripts/validate-ref-locator-fixture.py" "$BASE/probe"
