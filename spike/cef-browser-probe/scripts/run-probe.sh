#!/usr/bin/env bash
# Run the T1 CEF probe against local, isolated fixtures and summarize the JSONL report.
#
# Usage: scripts/run-probe.sh [--manual] [--launch-services] [--no-sandbox] [--mock-keychain] [-- <CEF args...>]
#
# Requires dist/CEF Browser Probe.app from scripts/build-app.sh.
#
# 默认使用真实 keychain；--mock-keychain 仅用于隔离启动/导航诊断，不算登录持久化验收。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP="$ROOT/dist/CEF Browser Probe.app"
BIN="$APP/Contents/MacOS/cef-browser-probe"
HELPER="$APP/Contents/Frameworks/CEF Browser Probe Helper.app/Contents/MacOS/CEF Browser Probe Helper"

if [[ ! -x "$BIN" ]]; then
  echo "error: build the app first: CEF_DIR=... scripts/build-app.sh" >&2
  exit 1
fi
python3 "$ROOT/scripts/check-bundle.py" "$APP"

OUT="${PROBE_OUT:-$(mktemp -d /tmp/dozer-cef-probe.XXXXXX)}"
if [[ -e "$OUT/report.jsonl" || -e "$OUT/cef.log" ]]; then
  echo "error: output already contains evidence; choose a fresh PROBE_OUT" >&2
  exit 1
fi
mkdir -p "$OUT/shots" "$OUT/profile"
echo "probe output: $OUT"

EXTRA_ENV=()
CEF_ARGS=()
LAUNCH_SERVICES=0
EXIT_AFTER_MS="${PROBE_EXIT_AFTER_MS:-15000}"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --manual) EXIT_AFTER_MS=""; shift ;;
    --launch-services) LAUNCH_SERVICES=1; shift ;;
    --no-sandbox) EXTRA_ENV+=("PROBE_NO_SANDBOX=1"); shift ;;
    --mock-keychain) CEF_ARGS+=(--use-mock-keychain); shift ;;
    --) shift; CEF_ARGS+=("$@"); break ;;
    *) echo "error: unknown probe option: $1" >&2; exit 1 ;;
  esac
done

cleanup() {
  [[ -n "${HTTP1_PID:-}" ]] && kill "$HTTP1_PID" 2>/dev/null || true
  [[ -n "${HTTP2_PID:-}" ]] && kill "$HTTP2_PID" 2>/dev/null || true
  wait 2>/dev/null || true
}
trap cleanup EXIT

( cd "$ROOT/fixtures" && exec python3 -m http.server 8123 --bind 127.0.0.1 >"$OUT/http-main.log" 2>&1 ) &
HTTP1_PID=$!
( cd "$ROOT/fixtures" && exec python3 -m http.server 8124 --bind 127.0.0.1 >"$OUT/http-cross.log" 2>&1 ) &
HTTP2_PID=$!
sleep 0.5

kill -0 "$HTTP1_PID" "$HTTP2_PID" || {
  echo "error: fixture servers failed (check HTTP logs; ports may be occupied)" >&2
  exit 1
}

PROBE_TARGET_URL="${PROBE_URL:-http://127.0.0.1:8123/main.html}"
if [[ -z "$EXIT_AFTER_MS" ]]; then
  echo "probe mode: manual; close the window to finish (automatic exit disabled)"
else
  echo "probe mode: timed; automatic exit after ${EXIT_AFTER_MS} ms from window creation"
fi

PROBE_ENV=(
  "PROBE_URL=$PROBE_TARGET_URL"
  "PROBE_PROFILE=${PROBE_PROFILE_DIR:-$OUT/profile}"
  "PROBE_REPORT=$OUT/report.jsonl"
  "PROBE_SCREENSHOT_DIR=$OUT/shots"
  "PROBE_EXIT_AFTER_MS=$EXIT_AFTER_MS"
  "PROBE_HELPER_PATH=$HELPER"
  "PROBE_LOG_FILE=$OUT/cef.log"
  "${EXTRA_ENV[@]+"${EXTRA_ENV[@]}"}"
)
# `open`/LaunchServices starts a new process without inheriting the shell
# environment, so pass an explicit scope through --env as well.
if [[ -n "${PROBE_SCOPE:-}" ]]; then
  PROBE_ENV+=("PROBE_SCOPE=$PROBE_SCOPE")
fi
if [[ -n "${PROBE_MULTI_TARGET:-}" ]]; then
  PROBE_ENV+=("PROBE_MULTI_TARGET=$PROBE_MULTI_TARGET")
fi
if [[ -n "${PROBE_FINISH_ON_READY:-}" ]]; then
  PROBE_ENV+=("PROBE_FINISH_ON_READY=$PROBE_FINISH_ON_READY")
fi
set +e
if [[ "$LAUNCH_SERVICES" == 1 ]]; then
  OPEN_ENV=()
  for variable in "${PROBE_ENV[@]}"; do OPEN_ENV+=(--env "$variable"); done
  open -n -W -a "$APP" "${OPEN_ENV[@]}" \
    --stdout "$OUT/process.stdout.log" --stderr "$OUT/process.stderr.log" \
    --args "${CEF_ARGS[@]+"${CEF_ARGS[@]}"}"
else
  env "${PROBE_ENV[@]}" "$BIN" "${CEF_ARGS[@]+"${CEF_ARGS[@]}"}" \
    >"$OUT/process.stdout.log" 2>"$OUT/process.stderr.log"
fi
status=$?
set -e
echo "probe exit status: $status"
python3 - "$OUT/process.stderr.log" <<'PY'
from pathlib import Path
import sys
p = Path(sys.argv[1])
text = p.read_text(errors='replace') if p.exists() else ''
if 'libcef_sandbox.dylib' in text and 'different Team IDs' in text:
    print('CAUSE: helper cannot load libcef_sandbox.dylib: macOS Library Validation rejected the signature/Team ID combination.', file=sys.stderr)
    print('Check the bundle signing profile; ad-hoc development must not be combined with Hardened Runtime. See process.stderr.log.', file=sys.stderr)
PY

echo "--- report events ---"
if [[ -f "$OUT/report.jsonl" ]]; then
  set +e
  python3 "$ROOT/scripts/validate-report.py" "$OUT/report.jsonl" "$PROBE_TARGET_URL" --process-status "$status"
  validation_status=$?
  set -e
  if [[ "$status" != 0 ]]; then exit "$status"; fi
  if [[ "$validation_status" != 0 ]]; then exit "$validation_status"; fi
else
  echo "error: no report at $OUT/report.jsonl" >&2
  exit 1
fi

echo "--- screenshots ---"
ls -l "$OUT/shots" 2>/dev/null || true
exit "$status"
