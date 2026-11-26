#!/usr/bin/env bash
# Fetch, verify and extract the pinned CEF minimal distribution for macOS arm64.
#
# Usage:
#   scripts/cef/fetch-cef.sh            # prints the extracted CEF_DIR on success
#   DOZER_CEF_SDK_CACHE=/path scripts/cef/fetch-cef.sh
#
# The SDK cache is a build input only: it must never be shipped in the app bundle,
# referenced by runtime paths, or committed. The manifest pins the exact archive,
# SHA-256 and the extracted layout expected by cef-dll-sys / cef-rs.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
MANIFEST="$ROOT/scripts/cef/runtime-manifest.json"
if [[ ! -f "$MANIFEST" ]]; then
  echo "error: missing $MANIFEST" >&2
  exit 1
fi

read -r CEF_VERSION CACHE_VERSION CHROMIUM_VERSION FILE_NAME SHA256 SHA1 SIZE <<<"$(
  python3 - "$MANIFEST" <<'PY'
import json, sys
m = json.load(open(sys.argv[1]))
print(
    m["cef_version"],
    m["cache_version"],
    m["chromium_version"],
    m["archives"]["macosarm64_minimal"]["name"],
    m["archives"]["macosarm64_minimal"]["sha256"],
    m["archives"]["macosarm64_minimal"]["sha1"],
    m["archives"]["macosarm64_minimal"]["size"],
)
PY
)"

CACHE="${DOZER_CEF_SDK_CACHE:-$HOME/Library/Caches/dozer/cef-sdk}"
VERSIONED="$CACHE/$CACHE_VERSION"
ARCHIVE="$VERSIONED/$FILE_NAME"
CEF_DIR="$VERSIONED/cef_macos_aarch64"

mkdir -p "$VERSIONED"

if [[ -f "$ARCHIVE" ]]; then
  actual="$(shasum -a 256 "$ARCHIVE" | awk '{print $1}')"
  if [[ "$actual" != "$SHA256" ]]; then
    echo "warning: cached archive sha256 mismatch; moving it aside and re-downloading" >&2
    mv "$ARCHIVE" "$ARCHIVE.corrupted.$(date +%s)"
  fi
fi

URL="https://cef-builds.spotifycdn.com/$FILE_NAME"
if [[ ! -f "$ARCHIVE" ]]; then
  echo "downloading CEF $CEF_VERSION ($CHROMIUM_VERSION) -> $ARCHIVE" >&2
  for attempt in $(seq 1 20); do
    if curl -fL --retry 5 --retry-all-errors --max-time 900 -C - "$URL" -o "$ARCHIVE"; then
      break
    fi
    echo "download attempt $attempt failed at $(stat -f%z "$ARCHIVE" 2>/dev/null || echo 0) bytes" >&2
    sleep 2
  done
fi

actual="$(shasum -a 256 "$ARCHIVE" | awk '{print $1}')"
if [[ "$actual" != "$SHA256" ]]; then
  echo "error: sha256 mismatch for $ARCHIVE" >&2
  echo "  expected $SHA256" >&2
  echo "  actual   $actual" >&2
  exit 1
fi
size="$(stat -f%z "$ARCHIVE")"
if [[ "$size" != "$SIZE" ]]; then
  echo "error: size mismatch for $ARCHIVE (expected $SIZE, got $size)" >&2
  exit 1
fi

if [[ ! -f "$CEF_DIR/Chromium Embedded Framework.framework/Chromium Embedded Framework" ]]; then
  echo "extracting $ARCHIVE" >&2
  TMP="$VERSIONED/.extract.$$"
  rm -rf "$TMP"
  mkdir -p "$TMP"
  tar -xjf "$ARCHIVE" -C "$TMP"
  SRC="$TMP/${FILE_NAME%.tar.bz2}"
  rm -rf "$CEF_DIR"
  mv "$SRC/Release" "$CEF_DIR"
  for entry in CMakeLists.txt cmake include libcef_dll CREDITS.html; do
    if [[ -e "$SRC/$entry" ]]; then
      mv "$SRC/$entry" "$CEF_DIR/$entry"
    fi
  done
  rm -rf "$TMP"
fi

# cef-dll-sys gates the SDK on <CEF_DIR>/archive.json — it parses the archive name
# out of it to check the version — but only writes that file when it downloads the
# SDK itself. A cache this script filled would otherwise be rejected and
# re-downloaded on the first `--features cef-browser` build.
if [[ ! -f "$CEF_DIR/archive.json" ]]; then
  ARCHIVE_JSON="$CEF_DIR/archive.json" \
  ARCHIVE_NAME="$FILE_NAME" \
  ARCHIVE_SHA1="${SHA1:-$(shasum -a 1 "$ARCHIVE" | awk '{print $1}')}" \
    python3 -c 'import json, os; json.dump({"type": "minimal", "name": os.environ["ARCHIVE_NAME"], "sha1": os.environ["ARCHIVE_SHA1"]}, open(os.environ["ARCHIVE_JSON"], "w"), indent=2)'
  echo "wrote $CEF_DIR/archive.json" >&2
fi

echo "$CEF_DIR"
