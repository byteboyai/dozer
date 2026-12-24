#!/usr/bin/env bash
# Assert that a DOZER_CEF=1 bundle is complete, relocatable and honest about its signature.
#
# Usage:
#   scripts/cef/verify-bundle.sh "<path/to/Dozer AI Coder.app>"
#   scripts/cef/verify-bundle.sh --self-test "<path/to/Dozer AI Coder.app>"
#
# Every check prints "ok:" or "FAIL:"; any FAIL makes the exit status non-zero.
# --self-test clones the bundle, injects known defects (a headers directory, a dev-machine
# path string, a duplicate Framework) and asserts that each one is caught by the matching
# check, and that the untouched bundle passes.
#
# Signature status is reported verbatim but never fails the run: A18 rules that
# Developer ID / notarization is permanently blocked, so the only deliverable is an
# ad-hoc candidate, and the script ends with an explicit NOT NOTARIZABLE line.
set -uo pipefail

SELF="${BASH_SOURCE[0]}"

if [[ "${1:-}" == "--self-test" ]]; then
  APP="${2:?usage: verify-bundle.sh --self-test <App.app>}"
  WORK="$(mktemp -d /private/tmp/verify-bundle-selftest.XXXXXX)"
  trap 'rm -rf "$WORK"' EXIT
  status=0
  expect_fail() { # <label> <app> <regex that must appear in the output>
    local out
    out="$(bash "$SELF" "$2" 2>&1)" && { echo "SELF-TEST FAIL: $1: verify passed on a defective bundle"; status=1; return; }
    if grep -Eq "$3" <<<"$out"; then echo "SELF-TEST ok: $1 is caught"; else
      echo "SELF-TEST FAIL: $1: verify failed but not on the expected check ($3)"; echo "$out" | grep FAIL; status=1
    fi
  }
  if bash "$SELF" "$APP" >"$WORK/clean.log" 2>&1; then echo "SELF-TEST ok: clean bundle passes"; else
    echo "SELF-TEST FAIL: clean bundle does not pass"; grep FAIL "$WORK/clean.log"; status=1
  fi
  clone() { rm -rf "$WORK/$1"; mkdir -p "$WORK/$1"; cp -cR "$APP" "$WORK/$1/" 2>/dev/null || cp -R "$APP" "$WORK/$1/"; echo "$WORK/$1/$(basename "$APP")"; }
  d="$(clone headers)"; mkdir -p "$d/Contents/Resources/include"; : >"$d/Contents/Resources/include/cef_version.h"
  expect_fail "injected SDK headers" "$d" "FAIL: no SDK headers"
  d="$(clone devpath)"; printf '\0/Users/someone/Library/Caches/dozer/cef-sdk/156.0.30/cef_macos_aarch64\0' >>"$d/Contents/MacOS/dozer"
  expect_fail "dev-machine path in the main binary" "$d" "FAIL: no dev-machine paths"
  d="$(clone dupfw)"; cp -cR "$d/Contents/Frameworks/Chromium Embedded Framework.framework" "$d/Contents/Resources/Chromium Embedded Framework.framework" 2>/dev/null \
    || cp -R "$d/Contents/Frameworks/Chromium Embedded Framework.framework" "$d/Contents/Resources/Chromium Embedded Framework.framework"
  expect_fail "duplicate Framework copy" "$d" "FAIL: exactly one Chromium Embedded Framework"
  d="$(clone nohelper)"; rm -rf "$d/Contents/Frameworks/Dozer CEF Helper (GPU).app"
  expect_fail "missing GPU helper" "$d" "FAIL: helper .*GPU"
  exit $status
fi

APP="${1:?usage: verify-bundle.sh <App.app>}"
APP="${APP%/}"
FAILS=0
ok() { echo "ok: $*"; }
fail() { echo "FAIL: $*"; FAILS=$((FAILS + 1)); }
check() { # <label> <command...>
  local label="$1"; shift
  if "$@" >/dev/null 2>&1; then ok "$label"; else fail "$label"; fi
}

[[ -d "$APP/Contents" ]] || { echo "FAIL: $APP is not an app bundle"; exit 2; }
MACOS="$APP/Contents/MacOS"
RES="$APP/Contents/Resources"
FW_DIR="$APP/Contents/Frameworks"
FW="$FW_DIR/Chromium Embedded Framework.framework"

# --- 1. Framework and the five helper roles -------------------------------------------
if [[ -f "$FW/Chromium Embedded Framework" ]]; then ok "Chromium Embedded Framework binary present"; else fail "Chromium Embedded Framework binary present"; fi
check "Framework codesign --verify --strict" codesign --verify --strict "$FW"

# Entitlements follow build-macos-app.sh: GPU and Renderer carry allow-jit, the others are empty.
for role in "" "Alerts" "GPU" "Plugin" "Renderer"; do
  name="Dozer CEF Helper${role:+ ($role)}"
  helper="$FW_DIR/$name.app"
  label="helper ${role:-Generic}"
  if [[ ! -x "$helper/Contents/MacOS/$name" ]]; then fail "$label present ($name.app)"; continue; fi
  ok "$label present"
  if codesign --verify --strict "$helper" 2>/dev/null; then ok "$label codesign --verify --strict"; else fail "$label codesign --verify --strict"; fi
  ents="$(codesign -d --entitlements :- "$helper" 2>/dev/null || true)"
  has_jit=0; grep -q 'com.apple.security.cs.allow-jit' <<<"$ents" && has_jit=1
  want_jit=0; [[ "$role" == "GPU" || "$role" == "Renderer" ]] && want_jit=1
  if [[ $has_jit == "$want_jit" ]]; then ok "$label entitlements match role (allow-jit=$has_jit)"; else fail "$label entitlements match role (allow-jit=$has_jit, want $want_jit)"; fi
  bid="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$helper/Contents/Info.plist" 2>/dev/null || true)"
  want_bid="com.byteboy.dozer.cef-helper${role:+.$(tr '[:upper:]' '[:lower:]' <<<"$role")}"
  if [[ "$bid" == "$want_bid" ]]; then ok "$label bundle id $bid"; else fail "$label bundle id ($bid, want $want_bid)"; fi
done
check "whole-app codesign --verify --deep --strict" codesign --verify --deep --strict "$APP"

# --- 2. Things that must not ship ------------------------------------------------------
junk="$(find "$APP" \( -type d \( -name include -o -name '*.dSYM' -o -name libcef_dll -o -name cmake \) \
        -o -name '*.h' -o -name '*.hpp' -o -name '*.debug' -o -name 'CMakeLists.txt' \
        -o -iname 'cefsimple*' -o -iname 'cefclient*' -o -iname 'ceftests*' \) -print 2>/dev/null | head -20)"
if [[ -z "$junk" ]]; then ok "no SDK headers, debug symbols or sample apps"; else fail "no SDK headers, debug symbols or sample apps"; echo "$junk" | sed 's/^/      /'; fi
fw_count="$(find "$APP" -type d -name 'Chromium Embedded Framework.framework' -prune 2>/dev/null | wc -l | tr -d ' ')"
if [[ "$fw_count" == 1 ]]; then ok "exactly one Chromium Embedded Framework copy"; else fail "exactly one Chromium Embedded Framework copy (found $fw_count)"; fi

# --- 3. No dev-machine paths -----------------------------------------------------------
# Forbidden anywhere in the scanned files: the SDK cache layout. These would mean the
# runtime (or a build-time env!/include_str!) captured the SDK location.
STRICT='Library/Caches/dozer/cef-sdk|cef-sdk/[0-9]|/\.local/share/cef|/\.cache/cef'
# Dev-machine locations. Allowed, with the reason:
#  - cargo registry/git checkouts, rustup, /rustc/<hash>: Rust panic-location strings
#    (`file!()`), compiled into every Rust binary and never opened at runtime;
#  - <workspace>/crates/<name>/(src|assets): the same panic locations, plus the dev-tree
#    asset fallbacks (CARGO_MANIFEST_DIR) that are only consulted when the bundle has no
#    Resources directory (build-macos-app.sh: "dev 态才回退源码树");
#  - .../build/<pkg>-<hash>/out/: build-script OUT_DIR paths in panic locations;
#  - <target>/(release|debug)/(deps|build|incremental)/: object/rlib paths the linker
#    leaves in the symbol table (N_OSO debug map). `strings -` sees them, the runtime
#    cannot read them as data; stripping the binaries would remove them (reported below).
# Everything else, and the SDK cache layout in particular, is a failure.
GENERAL='(/Users|/private/tmp|/private/var/folders)/[A-Za-z0-9_./+@-]*'
ALLOW='/\.cargo/(registry|git)/|/\.rustup/|/rustc/[0-9a-f]{40}/|/crates/[a-z0-9-]+/(src|assets)|/build/[A-Za-z0-9_]+-[0-9a-f]+/out/|/(release|debug)/(deps|build|incremental)/'
scan_files=("$MACOS/dozer" "$MACOS/dozerd" "$MACOS/dozer-hook" "$MACOS/dozer-mcp" "$APP/Contents/Info.plist")
for h in "$FW_DIR"/Dozer\ CEF\ Helper*.app; do
  scan_files+=("$h/Contents/Info.plist" "$h/Contents/MacOS/$(basename "${h%.app}")")
done
path_hits=""
for f in "${scan_files[@]}"; do
  [[ -f "$f" ]] || continue
  # Match tokens on the raw bytes: Rust string tables are not NUL-separated, `strings`
  # chops long runs mid-path, and it skips bytes outside the Mach-O sections.
  hits="$({ LC_ALL=C grep -aoE "$STRICT" "$f"; LC_ALL=C grep -aoE "$GENERAL" "$f" | grep -Ev "$ALLOW"; } | sort -u | head -5)"
  [[ -z "$hits" ]] || path_hits+="$(printf '    %s:\n%s\n' "${f#$APP/}" "$(sed 's/^/      /' <<<"$hits")")"$'\n'
done
if [[ -z "$path_hits" ]]; then ok "no dev-machine paths in binaries and plists"; else fail "no dev-machine paths in binaries and plists"; printf '%s' "$path_hits"; fi
symtab_paths="$(LC_ALL=C grep -aoE '(/Users|/private/tmp)/[A-Za-z0-9_./+@-]*/(release|debug)/(deps|build|incremental)/' "$MACOS/dozer" | sort -u | wc -l | tr -d ' ')"
[[ "$symtab_paths" == 0 ]] || echo "info: $symtab_paths build-directory path(s) remain in the dozer symbol table (linker debug map); not readable at runtime, removed by stripping"
# Linked libraries and rpaths must be system or @-relative, never an absolute dev path.
link_bad=""
for f in "$MACOS/dozer" "$MACOS/dozerd" "$MACOS/dozer-mcp" "$MACOS/dozer-hook" "$FW_DIR"/Dozer\ CEF\ Helper*.app/Contents/MacOS/*; do
  [[ -f "$f" ]] || continue
  # otool reads "name (Alerts)" as an architecture selector, so inspect a plain-named copy.
  tmpf="$(mktemp /private/tmp/verify-bundle-otool.XXXXXX)"; cp "$f" "$tmpf"
  bad="$( { otool -L "$tmpf" | tail -n +2 | awk '{print $1}'; otool -l "$tmpf" | awk '/LC_RPATH/{r=1} r&&/path /{print $2; r=0}'; } \
        | grep -Ev '^(/usr/lib/|/System/Library/|@rpath|@executable_path|@loader_path)' | sort -u)"
  rm -f "$tmpf"
  [[ -z "$bad" ]] || link_bad+="    ${f#$APP/}: $(tr '\n' ' ' <<<"$bad")"$'\n'
done
if [[ -z "$link_bad" ]]; then ok "linked libraries and rpaths are system or relative"; else fail "linked libraries and rpaths are system or relative"; printf '%s' "$link_bad"; fi

# --- 4. Pre-existing resources are still there -----------------------------------------
for bin in dozer dozerd dozer-hook dozer-mcp; do
  if [[ -x "$MACOS/$bin" ]]; then ok "MacOS/$bin"; else fail "MacOS/$bin present and executable"; fi
done
for dir in flyfish editor json-editor review-trace usage-content image-annotate codehealth-content \
           git-commit-content todo-content group-chat-content tabular-host plantuml-viewer; do
  if [[ -d "$RES/$dir" && -n "$(ls -A "$RES/$dir" 2>/dev/null)" ]]; then ok "Resources/$dir"; else fail "Resources/$dir present and non-empty"; fi
done
[[ -f "$RES/AppIcon.icns" ]] && ok "Resources/AppIcon.icns" || fail "Resources/AppIcon.icns"

# --- 4b. Info.plist agrees with the code (2026-12-04 mixed-bundle lesson) --------------
ver="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$APP/Contents/Info.plist" 2>/dev/null || true)"
# (grep -c, not -q: under pipefail an early-exiting grep SIGPIPEs strings and fails the pipe)
if [[ -n "$ver" && "$(strings - "$MACOS/dozer" | grep -cF "$ver")" -gt 0 ]]; then ok "Info.plist version $ver appears in the dozer binary"; else fail "Info.plist version ($ver) appears in the dozer binary"; fi

# --- 5. Third-party licences -----------------------------------------------------------
if [[ -s "$RES/CEF-CREDITS.html" ]] && grep -q 'Chromium' "$RES/CEF-CREDITS.html"; then ok "CEF/Chromium third-party licences (Resources/CEF-CREDITS.html)"; else fail "CEF/Chromium third-party licences (Resources/CEF-CREDITS.html)"; fi

# --- 6. Signature status, reported verbatim --------------------------------------------
echo "--- codesign -dv (verbatim) ---"
sig="$(codesign -dv --verbose=4 "$APP" 2>&1)"
echo "$sig" | grep -E '^(Identifier|Format|CodeDirectory|Signature|Authority|TeamIdentifier|Timestamp|Info.plist|Sealed Resources)' | sed 's/^/  /'
if grep -q 'Signature=adhoc' <<<"$sig" && grep -q 'TeamIdentifier=not set' <<<"$sig"; then
  echo "NOT NOTARIZABLE: ad-hoc, no timestamp (A18: Developer ID / notarization permanently blocked)"
else
  echo "note: signature is not ad-hoc; confirm the identity and timestamp by hand before calling this a release"
fi

echo "--- $FAILS failure(s) ---"
[[ $FAILS == 0 ]]
