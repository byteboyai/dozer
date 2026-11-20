#!/usr/bin/env bash
# Assemble a minimal .app for the T1 CEF probe.
#
# Usage:
#   CEF_DIR=/path/to/macosarm64 scripts/build-app.sh [debug|release]
#
# CEF_DIR is the extracted minimal-distribution directory that contains
# "Chromium Embedded Framework.framework" and libcef_dll/CMakeLists.txt
# (cef-dll-sys prints it as "Using CEF path ..."; or set PROBE_CEF_DIR).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROFILE="${1:-debug}"
case "$PROFILE" in
  debug) CARGO_FLAGS=() ;;
  release) CARGO_FLAGS=(--release) ;;
  *) echo "usage: $0 [debug|release]" >&2; exit 1 ;;
esac

CEF_DIR="${CEF_DIR:-${PROBE_CEF_DIR:-}}"
if [[ -z "$CEF_DIR" || ! -d "$CEF_DIR/Chromium Embedded Framework.framework" ]]; then
  echo "error: set CEF_DIR to the extracted <cef>/macosarm64 directory" >&2
  exit 1
fi

BIN_NAME="cef-browser-probe"
HELPER_BIN_NAME="cef-browser-probe-helper"
APP_NAME="CEF Browser Probe"
HELPER_NAME="CEF Browser Probe Helper"
DIST="$ROOT/dist"
APP="$DIST/$APP_NAME.app"

cd "$ROOT"
BUILD_JSON=$(cargo build "${CARGO_FLAGS[@]+"${CARGO_FLAGS[@]}"}" --bins --message-format=json)
BIN=$(echo "$BUILD_JSON" | jq -r --arg bin "$BIN_NAME" \
  'select(.reason=="compiler-artifact" and .target.name==$bin and .executable != null) | .executable' \
  | tail -n 1)
if [[ ! -x "$BIN" ]]; then
  echo "error: built binary not found (cargo reported: $BIN)" >&2
  exit 1
fi
HELPER_BIN=$(echo "$BUILD_JSON" | jq -r --arg bin "$HELPER_BIN_NAME" \
  'select(.reason=="compiler-artifact" and .target.name==$bin and .executable != null) | .executable' \
  | tail -n 1)
if [[ ! -x "$HELPER_BIN" ]]; then
  echo "error: dedicated helper binary not found: $HELPER_BIN" >&2
  exit 1
fi

rm -rf "$DIST"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$APP/Contents/Frameworks"

cp "$BIN" "$APP/Contents/MacOS/$BIN_NAME"
cp "$ROOT/app/Info.plist" "$APP/Contents/Info.plist"
# Same role suffixes as the pinned SDK's cmake/cef_variables.cmake. Stock Chromium
# can select a typed sibling even when browser_subprocess_path names the base helper.
python3 - "$ROOT/app/helper-Info.plist" "$HELPER_BIN" "$APP/Contents/Frameworks" "$HELPER_NAME" <<'PY'
from pathlib import Path
import plistlib, shutil, sys
template, executable, frameworks, base = sys.argv[1:]
with open(template, 'rb') as f: original = plistlib.load(f)
for role in ['', 'Alerts', 'GPU', 'Plugin', 'Renderer']:
    name = base + (f' ({role})' if role else '')
    contents = Path(frameworks) / (name + '.app') / 'Contents'
    (contents / 'MacOS').mkdir(parents=True)
    shutil.copy2(executable, contents / 'MacOS' / name)
    info = dict(original)
    info['CFBundleExecutable'] = name
    info['CFBundleName'] = name
    info['CFBundleIdentifier'] += ('.' + role.lower()) if role else ''
    with (contents / 'Info.plist').open('wb') as f: plistlib.dump(info, f)
PY

# CEF 的 macOS 资源都在 Framework/Resources 内；不复制 SDK headers/示例。
cp -R "$CEF_DIR/Chromium Embedded Framework.framework" "$APP/Contents/Frameworks/"
cp "$CEF_DIR/CREDITS.html" "$APP/Contents/Resources/CREDITS.html"

# 内到外签名：Framework → helper → 主 app。默认 ad-hoc 只用于开发探针；
# 可以传 CODESIGN_IDENTITY（+ CODESIGN_KEYCHAIN）用稳定身份验证正式签名路径。
IDENTITY="${CODESIGN_IDENTITY:--}"
RUNTIME_ARGS=()
if [[ "$IDENTITY" == "-" ]]; then
  SIGNING_MODE="adhoc-development"
  RUNTIME_ARGS=(--options 0)
  echo "signing mode: $SIGNING_MODE (local probe; no Hardened Runtime; not release validation)"
else
  SIGNING_MODE="signed-hardened"
  RUNTIME_ARGS=(--options runtime)
  echo "signing mode: $SIGNING_MODE (all payloads must have the same Apple Team ID)"
fi
KEYCHAIN_ARGS=()
if [[ -n "${CODESIGN_KEYCHAIN:-}" ]]; then
  KEYCHAIN_ARGS=(--keychain "$CODESIGN_KEYCHAIN")
fi
# Framework 内的可执行 dylib 也要先重签，避免有真实身份时仍混入 linker ad-hoc 签名。
# 不给动态库附加进程 entitlements；外层 Framework 最后签以封存最终内容。
while IFS= read -r -d '' library; do
  codesign --force --sign "$IDENTITY" --timestamp=none "${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"}" "$library"
done < <(python3 - "$APP/Contents/Frameworks/Chromium Embedded Framework.framework" <<'PY'
from pathlib import Path
import sys
for path in sorted(Path(sys.argv[1]).rglob('*.dylib')):
    if path.is_file() and not path.is_symlink():
        sys.stdout.buffer.write(bytes(path) + b'\0')
PY
)
codesign --force --sign "$IDENTITY" --timestamp=none "${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"}" "$APP/Contents/Frameworks/Chromium Embedded Framework.framework"
for role in "" " (Alerts)" " (GPU)" " (Plugin)" " (Renderer)"; do
  ENTITLEMENTS="$ROOT/app/helper.entitlements"
  if [[ "$role" == " (GPU)" || "$role" == " (Renderer)" ]]; then
    ENTITLEMENTS="$ROOT/app/helper-jit.entitlements"
  fi
  codesign --force --sign "$IDENTITY" --timestamp=none "${RUNTIME_ARGS[@]}" "${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"}" \
    --entitlements "$ENTITLEMENTS" "$APP/Contents/Frameworks/$HELPER_NAME$role.app"
done
codesign --force --sign "$IDENTITY" --timestamp=none "${RUNTIME_ARGS[@]}" "${KEYCHAIN_ARGS[@]+"${KEYCHAIN_ARGS[@]}"}" --entitlements "$ROOT/app/cef-probe.entitlements" "$APP"

echo "built: $APP"
du -sh "$APP"
codesign -dv "$APP" 2>&1 | head -4
codesign --verify --deep --strict --verbose=2 "$APP"
python3 "$ROOT/scripts/check-bundle.py" "$APP" --signing-mode "$SIGNING_MODE"
