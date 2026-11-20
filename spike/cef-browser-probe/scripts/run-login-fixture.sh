#!/usr/bin/env bash
# Login/cookie persistence fixture: a server-protected page, a real login, then
# a process restart on the same profile.
#
# Usage: scripts/run-login-fixture.sh [--mock-keychain] [--scope global|project:<key>]
#
# Default uses the real system Keychain, so the encrypted cookie jar and profile
# flush path are exercised. --mock-keychain is only for isolating startup issues
# and must not be recorded as a login-persistence acceptance.
#
# Proves (or fails loudly on):
#   - /protected is closed before login;
#   - /login sets a persistent server cookie, and /protected opens in the same run;
#   - after a clean process exit and restart, the same profile is still logged in;
#   - a fresh profile does not inherit the login.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
EXTRA=()
SCOPE="project:p1"
KEYCHAIN_MODE="system"
PORT="${LOGIN_FIXTURE_PORT:-8125}"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --mock-keychain) EXTRA=(--mock-keychain); KEYCHAIN_MODE="mock"; shift ;;
    --scope)
      [[ $# -ge 2 ]] || { echo "error: --scope requires a value" >&2; exit 1; }
      SCOPE="$2"; shift 2 ;;
    *) echo "error: unknown option: $1" >&2; exit 1 ;;
  esac
done

python3 - "$SCOPE" <<'PY_SCOPE'
import re, sys
scope = sys.argv[1]
if scope != "global" and not re.fullmatch(r"project:[A-Za-z0-9_-]{1,96}", scope):
    raise SystemExit("invalid scope: expected global or project:<key>")
PY_SCOPE

BASE="${LOGIN_FIXTURE_OUT:-$(mktemp -d /tmp/dozer-cef-login.XXXXXX)}"
PROFILE_A="$BASE/profile-a"
PROFILE_B="$BASE/profile-b"
mkdir -p "$PROFILE_A" "$PROFILE_B"
TOKEN="dozer-login-token"
JS='JSON.stringify({href: location.href, text: (document.body ? document.body.innerText : "").slice(0, 400)})'

cleanup() {
  [[ -n "${SERVER_PID:-}" ]] && kill "$SERVER_PID" 2>/dev/null || true
  wait 2>/dev/null || true
}
trap cleanup EXIT

python3 "$ROOT/fixtures/login_server.py" "$PORT" >"$BASE/server.log" 2>&1 &
SERVER_PID=$!
sleep 0.5
kill -0 "$SERVER_PID" || { echo "error: login fixture server failed on port $PORT" >&2; exit 1; }

run_case() {
  local name="$1" profile="$2" url="$3"
  echo "--- $name ---"
  PROBE_OUT="$BASE/$name" \
  PROBE_PROFILE_DIR="$profile" \
  PROBE_URL="$url" \
  PROBE_FINISH_ON_READY=1 PROBE_EXIT_AFTER_MS="${PROBE_EXIT_AFTER_MS:-30000}" \
  PROBE_JS="$JS" \
    env "PROBE_SCOPE=$SCOPE" bash "$ROOT/scripts/run-probe.sh" "${EXTRA[@]+"${EXTRA[@]}"}" >"$BASE/$name.log" 2>&1
}

run_case run1 "$PROFILE_A" "http://127.0.0.1:$PORT/protected"
run_case run2 "$PROFILE_A" "http://127.0.0.1:$PORT/login?token=$TOKEN"
run_case run3 "$PROFILE_A" "http://127.0.0.1:$PORT/protected"
run_case run4 "$PROFILE_B" "http://127.0.0.1:$PORT/protected"

python3 "$ROOT/scripts/validate-login-fixture.py" "$BASE" "$SCOPE" "$KEYCHAIN_MODE"
