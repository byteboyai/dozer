#!/usr/bin/env bash
# Real-engine fixture for the v2 observation script.
#
# Usage: scripts/run-observe-v2-fixture.sh [--mock-keychain]
#
# Generates the fixed script from dozer-browser-use, evaluates it in the probe's
# real CEF page (main + same-origin iframe + cross-origin iframe + open shadow
# DOM), and validates the page payload. Host identity stamping is covered by the
# Rust decoder tests; this fixture checks what the engine/page actually returns.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DOZER_ROOT="$(cd "$ROOT/../.." && pwd)"
EXTRA=()
if [[ "${1:-}" == "--mock-keychain" ]]; then
  EXTRA=(--mock-keychain)
fi

BASE="${PROBE_FIXTURE_OUT:-$(mktemp -d /tmp/dozer-cef-observe.XXXXXX)}"
mkdir -p "$BASE"
SCRIPT="$BASE/observe-v2.js"
( cd "$DOZER_ROOT" && cargo run -q --offline -p dozer-browser-use --example print_observe_script ) >"$SCRIPT"
[[ -s "$SCRIPT" ]] || { echo "error: empty observation script" >&2; exit 1; }

PROBE_OUT="$BASE/probe" \
PROBE_PROFILE_DIR="$BASE/profile" \
PROBE_URL="http://127.0.0.1:8123/main.html" \
PROBE_EXIT_AFTER_MS="${PROBE_EXIT_AFTER_MS:-6000}" \
PROBE_JS_FILE="$SCRIPT" \
PROBE_SCOPE=project:p1 \
  bash "$ROOT/scripts/run-probe.sh" "${EXTRA[@]}" >"$BASE/probe.log" 2>&1

( cd "$DOZER_ROOT" && cargo run -q --offline -p dozer-browser-use --example decode_ax_tree "$BASE/probe/report.jsonl" ) >"$BASE/ax.json"
python3 "$ROOT/scripts/validate-observe-fixture.py" "$BASE/probe"
