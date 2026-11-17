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
SCOPE_ENV=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --mock-keychain) EXTRA=(--mock-keychain); shift ;;
    --scope) SCOPE_ENV=("PROBE_SCOPE=$2"); shift 2 ;;
    *) echo "error: unknown option: $1" >&2; exit 1 ;;
  esac
done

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
    env "${SCOPE_ENV[@]}" bash "$ROOT/scripts/run-probe.sh" "${EXTRA[@]}" >"$BASE/$name.log" 2>&1
}

run_case run1 "$PROFILE_A" "http://127.0.0.1:8123/main.html?set=1"
run_case run2 "$PROFILE_A" "http://127.0.0.1:8123/main.html"
run_case run3 "$PROFILE_B" "http://127.0.0.1:8123/main.html"

python3 - "$BASE" <<'PY'
import json, sys
from pathlib import Path

base = Path(sys.argv[1])
def state(name):
    for line in (base / name / "report.jsonl").open():
        row = json.loads(line)
        data = row.get("data", {})
        if row["event"] == "devtools_result" and data.get("method") == "Runtime.evaluate":
            body = json.loads(data["body"])
            return json.loads(body["result"]["result"]["value"])
    raise SystemExit(f"missing Runtime.evaluate result in {name}")

r1, r2, r3 = state("run1"), state("run2"), state("run3")
for name, value in (("run1", r1), ("run2", r2), ("run3", r3)):
    print(name, json.dumps({k: value.get(k) for k in (
        "pageRuns", "setMode", "cookie", "localStorage", "idbPrevious")}, ensure_ascii=False))

checks = {
    "run1 wrote persistent cookie": "probe_persistent=1" in r1["cookie"],
    "run1 wrote session cookie": "probe_session=1" in r1["cookie"],
    "run2 kept both cookies across restart": (
        "probe_persistent=1" in r2["cookie"] and "probe_session=1" in r2["cookie"]
    ),
    "run2 kept LocalStorage": r2["localStorage"] == "kept",
    "run2 saw run1 IndexedDB value": r2["idbPrevious"] not in (None, "", "none"),
    "run2 page counter reached 2": r2["pageRuns"] == 2,
    "run3 fresh profile has no cookies": not r3["cookie"],
    "run3 fresh profile has no LocalStorage": r3["localStorage"] is None,
    "run3 fresh profile has no IndexedDB": r3["idbPrevious"] == "none",
    "run3 page counter is 1": r3["pageRuns"] == 1,
}
failed = [name for name, ok in checks.items() if not ok]
for name, ok in checks.items():
    print(("PASS " if ok else "FAIL ") + name)
print(f"evidence: {base}")
if failed:
    raise SystemExit(f"{len(failed)} profile fixture checks failed: {failed}")
PY
