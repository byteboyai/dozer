#!/usr/bin/env bash
# T3 profile fixture: two processes on profile A, then one on profile B.
#
# Usage: scripts/run-profile-fixture.sh [--mock-keychain] [--scope project:<key>]
#
# --scope project:<key> runs the fixture in a project request context instead of
# Global. Both must persist identically; CEF only accepts scope roots that are a
# direct child of the profiles root.
#
# Proves (or fails loudly on):
#   - persistent + session cookies survive a process restart;
#   - LocalStorage and IndexedDB survive a process restart;
#   - a new profile does not inherit any of them (scope isolation).
# It does NOT prove real-Keychain encryption, protected login or scope cleanup.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
EXTRA=()
SCOPE="global"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --mock-keychain) EXTRA=(--mock-keychain); shift ;;
    --scope)
      [[ $# -ge 2 ]] || { echo "error: --scope requires a value" >&2; exit 1; }
      SCOPE="$2"; shift 2 ;;
    *) echo "error: unknown option: $1" >&2; exit 1 ;;
  esac
done

# Validate before starting servers or creating output; never silently test Global.
python3 - "$SCOPE" <<'PY_SCOPE'
import re, sys
scope = sys.argv[1]
if scope != "global" and not re.fullmatch(r"project:[A-Za-z0-9_-]{1,96}", scope):
    raise SystemExit("invalid scope: expected global or project:<key>")
PY_SCOPE

BASE="${PROBE_FIXTURE_OUT:-$(mktemp -d /tmp/dozer-cef-profile.XXXXXX)}"
PROFILE_A="$BASE/profile-a"
PROFILE_B="$BASE/profile-b"
mkdir -p "$PROFILE_A" "$PROFILE_B"
JS="$(cat "$ROOT/fixtures/probe-persist.js")"

run_case() {
  local name="$1" profile="$2" url="$3"
  echo "--- $name ---"
  PROBE_OUT="$BASE/$name" \
  PROBE_PROFILE_DIR="$profile" \
  PROBE_URL="$url" \
  PROBE_EXIT_AFTER_MS="${PROBE_EXIT_AFTER_MS:-6000}" \
  PROBE_JS="$JS" \
    env "PROBE_SCOPE=$SCOPE" bash "$ROOT/scripts/run-probe.sh" "${EXTRA[@]+"${EXTRA[@]}"}" >"$BASE/$name.log" 2>&1
}

run_case run1 "$PROFILE_A" "http://127.0.0.1:8123/main.html?set=1"
run_case run2 "$PROFILE_A" "http://127.0.0.1:8123/main.html"
run_case run3 "$PROFILE_B" "http://127.0.0.1:8123/main.html"

python3 "$ROOT/scripts/validate-profile-fixture.py" "$BASE" "$SCOPE"
