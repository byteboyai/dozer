#!/usr/bin/env bash
# Builds crates/dozer-app and wraps it into a Dozer.app bundle with the icon
# from crates/dozer-app/packaging/macos/{Info.plist,AppIcon.icns}.
#
# Usage: scripts/build-macos-app.sh [debug|release]   (default: release)
set -euo pipefail

PROFILE="${1:-release}"
case "$PROFILE" in
  debug) CARGO_PROFILE_FLAG=() ;;
  release) CARGO_PROFILE_FLAG=(--release) ;;
  *) echo "usage: $0 [debug|release]" >&2; exit 1 ;;
esac

# 发布打包前自动把版本号 patch +1(debug 构建不自动 bump,避免无意义自增)。
# 想验证而不改文件时,先手动跑 scripts/bump-version.sh --dry-run,或设
# DOZER_SKIP_BUMP=1 做一次不改版本号的 release 验证构建。
if [[ "$PROFILE" == "release" && "${DOZER_SKIP_BUMP:-0}" != "1" ]]; then
  "$(dirname "${BASH_SOURCE[0]}")/bump-version.sh"
fi

# i18n 门禁:资源完整性 + 存量迁移收口 + 构建产物不运行期读 locales。
# 打包是把界面资源固化进 bundle 的点,漏翻/缺译/残留硬编码在这里拦下最划算;
# debug 迭代不栏(和 version bump 同类:发布动作才做重核对)。
if [[ "$PROFILE" == "release" ]]; then
  "$(dirname "${BASH_SOURCE[0]}")/check-i18n.sh"
fi

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PACKAGING_DIR="$ROOT_DIR/crates/dozer-app/packaging/macos"
APP_NAME="Dozer AI Coder"
BIN_NAME="dozer"
DAEMON_BIN_NAME="dozerd"
HOOK_BIN_NAME="dozer-hook"
MCP_BIN_NAME="dozer-mcp"

# Ask cargo for the built executables' actual paths via JSON output, rather
# than guessing target/<profile> vs target/<triple>/<profile> (this machine's
# ~/.cargo/config.toml pins a default --target, which changes the layout).
# dozerd must ship alongside dozer: dozer's daemon auto-spawn looks for it
# next to its own executable (crates/dozer-app/src/main.rs spawn_dozerd()).
# dozer-hook must ship alongside dozer too: agent hook auto-registration
# (crates/dozer-app/src/workspace.rs ensure_hook_installed()) writes hook
# commands that point at a "dozer-hook" binary sibling to dozer's own
# executable — if it's missing from the bundle, every registered hook fails
# with "no such file or directory" (2026-08 incident). dozer-mcp must ship
# alongside dozer for the same reason: ensure_mcp_installed() (spec
# 2026-08-27) registers agent MCP configs pointing at a "dozer-mcp" sibling
# binary, and v8agent-cli auto-mounts "dozer-mcp serve" by bare command name
# off PATH/its working dir assumptions — omitting it here reproduces the
# exact class of bug the dozer-hook incident already taught us to guard
# against.
CEF_BUILD_FLAGS=()
if [[ "${DOZER_CEF:-0}" == "1" ]]; then
  CEF_BUILD_FLAGS=(--features dozer-app/cef-browser)
fi
BUILD_JSON=$(
  cargo build "${CARGO_PROFILE_FLAG[@]}" -p dozer-app -p dozerd -p dozer-hook -p dozer-mcp "${CEF_BUILD_FLAGS[@]}" --message-format=json
)

BIN_PATH=$(
  echo "$BUILD_JSON" | jq -r --arg bin "$BIN_NAME" \
    'select(.reason=="compiler-artifact" and .target.name==$bin and .executable != null) | .executable' \
    | tail -n 1
)
DAEMON_BIN_PATH=$(
  echo "$BUILD_JSON" | jq -r --arg bin "$DAEMON_BIN_NAME" \
    'select(.reason=="compiler-artifact" and .target.name==$bin and .executable != null) | .executable' \
    | tail -n 1
)
HOOK_BIN_PATH=$(
  echo "$BUILD_JSON" | jq -r --arg bin "$HOOK_BIN_NAME" \
    'select(.reason=="compiler-artifact" and .target.name==$bin and .executable != null) | .executable' \
    | tail -n 1
)
MCP_BIN_PATH=$(
  echo "$BUILD_JSON" | jq -r --arg bin "$MCP_BIN_NAME" \
    'select(.reason=="compiler-artifact" and .target.name==$bin and .executable != null) | .executable' \
    | tail -n 1
)
CEF_HELPER_BIN_PATH=""
if [[ "${DOZER_CEF:-0}" == "1" ]]; then
  CEF_HELPER_BIN_PATH=$(
    echo "$BUILD_JSON" | jq -r --arg bin "dozer-cef-helper" \
      'select(.reason=="compiler-artifact" and .target.name==$bin and .executable != null) | .executable' \
      | tail -n 1
  )
  if [ -z "$CEF_HELPER_BIN_PATH" ] || [ ! -x "$CEF_HELPER_BIN_PATH" ]; then
    echo "error: DOZER_CEF=1 but dozer-cef-helper was not built" >&2
    exit 1
  fi
fi

if [ -z "$BIN_PATH" ] || [ ! -x "$BIN_PATH" ]; then
  echo "error: could not locate built '$BIN_NAME' executable" >&2
  exit 1
fi
if [ -z "$DAEMON_BIN_PATH" ] || [ ! -x "$DAEMON_BIN_PATH" ]; then
  echo "error: could not locate built '$DAEMON_BIN_NAME' executable" >&2
  exit 1
fi
if [ -z "$HOOK_BIN_PATH" ] || [ ! -x "$HOOK_BIN_PATH" ]; then
  echo "error: could not locate built '$HOOK_BIN_NAME' executable" >&2
  exit 1
fi
if [ -z "$MCP_BIN_PATH" ] || [ ! -x "$MCP_BIN_PATH" ]; then
  echo "error: could not locate built '$MCP_BIN_NAME' executable" >&2
  exit 1
fi

OUT_DIR="$(dirname "$(dirname "$BIN_PATH")")/bundle/macos"
APP_DIR="$OUT_DIR/$APP_NAME.app"

rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"

cp "$BIN_PATH" "$APP_DIR/Contents/MacOS/$BIN_NAME"
cp "$DAEMON_BIN_PATH" "$APP_DIR/Contents/MacOS/$DAEMON_BIN_NAME"
cp "$HOOK_BIN_PATH" "$APP_DIR/Contents/MacOS/$HOOK_BIN_NAME"
cp "$MCP_BIN_PATH" "$APP_DIR/Contents/MacOS/$MCP_BIN_NAME"
cp "$PACKAGING_DIR/Info.plist" "$APP_DIR/Contents/Info.plist"
cp "$PACKAGING_DIR/AppIcon.icns" "$APP_DIR/Contents/Resources/AppIcon.icns"
# flyfish 文件预览静态资源(text/image/pdf 渲染管线 + vendor/pdf)。
# dozer 的 `assets::assets_root()` 在打包态从 `Contents/Resources/flyfish`
# 读(dev 态才回退源码树),漏拷会导致分发后的文件预览 404。
cp -R "$ROOT_DIR/crates/dozer-panel-preview/assets/flyfish" "$APP_DIR/Contents/Resources/flyfish"
# CodeMirror editor host 静态资源(Phase B)。`assets::handle_protocol` 的
# `dozer://editor/` 命名空间从 flyfish 根的**兄弟目录** `Contents/Resources/
# editor` 读(dev 态同构:assets/editor),必须一并打包,否则 editor 预览 404。
cp -R "$ROOT_DIR/crates/dozer-panel-preview/assets/editor" "$APP_DIR/Contents/Resources/editor"
# JSON tree/text host(vanilla-jsoneditor)。`dozer://json-editor/` 从 flyfish 根的
# 兄弟目录 `Contents/Resources/json-editor` 读。
cp -R "$ROOT_DIR/crates/dozer-panel-preview/assets/json-editor" "$APP_DIR/Contents/Resources/json-editor"
# 会话审阅 trace host(Preact,2026-09-25 起)。`dozer://review-trace/` 从
# flyfish 根的兄弟目录 `Contents/Resources/review-trace` 读,漏拷会导致
# 分发后核心 Agent 面板/对话面板的会话审阅整个 404(dev 态 `cargo run`
# 走源码树回退,测不出这个漏拷)。
cp -R "$ROOT_DIR/crates/dozer-panel-conversations/assets/review-trace" "$APP_DIR/Contents/Resources/review-trace"
# 用量面板内容侧图表 host。`dozer://usage-content/` 从 flyfish 根的兄弟
# 目录 `Contents/Resources/usage-content` 读,漏拷会导致分发后用量面板
# 整个 404 "not found"(2026-09-26 用户实测复现:只装了 flyfish/editor/
# json-editor/review-trace 四者,独漏 usage-content)。产物唯一来源是
# `dozer-panel-usage` crate(Task 19 起,不再从 dozer-app 下取)。
cp -R "$ROOT_DIR/crates/dozer-panel-usage/assets/usage-content" "$APP_DIR/Contents/Resources/usage-content"
# 图片标注 host(OpenSeadragon + Annotorious)。`dozer://image-annotate/` 从
# flyfish 根的兄弟目录 `Contents/Resources/image-annotate` 读(vendor JS + 导航
# 图标),漏拷会导致分发后 png/jpg/jpeg/webp/bmp/ico 预览整个 404(同
# usage-content 2026-09-26 的漏拷教训,dev 态 `cargo run` 走源码树回退测不出来)。
cp -R "$ROOT_DIR/crates/dozer-panel-preview/assets/image-annotate" "$APP_DIR/Contents/Resources/image-annotate"
# 代码健康度 / Todo 面板内容侧 host。`dozer://codehealth-content/` 与
# `dozer://todo-content/` 从 flyfish 根的兄弟目录读,漏拷会导致分发后这两个
# 面板整个 404(dev 态 `cargo run` 走源码树回退测不出来)。todo-content 的产物唯一来源是
# `dozer-panel-todo` crate(S3a 起,不再从 dozer-app 下取)。
cp -R "$ROOT_DIR/crates/dozer-app/assets/codehealth-content" "$APP_DIR/Contents/Resources/codehealth-content"
# Git 提交详情网页。`dozer://git-commit-content/` 从 flyfish 根的兄弟目录
# `Contents/Resources/git-commit-content` 读,漏拷会导致提交详情整个 404。
cp -R "$ROOT_DIR/crates/dozer-app/assets/git-commit-content" "$APP_DIR/Contents/Resources/git-commit-content"
cp -R "$ROOT_DIR/crates/dozer-panel-todo/assets/todo-content" "$APP_DIR/Contents/Resources/todo-content"
# 群聊面板内容侧 host。`dozer://group-chat-content/` 从 flyfish 根的兄弟目录
# `Contents/Resources/group-chat-content` 读(2026-10-02 起),漏拷会导致分发后
# 群聊面板整个 404。
cp -R "$ROOT_DIR/crates/dozer-panel-group-chat/assets/group-chat-content" "$APP_DIR/Contents/Resources/group-chat-content"
# 表格预览 host(`dozer://tabular-host/`)。
cp -R "$ROOT_DIR/crates/dozer-panel-preview/assets/tabular-host" "$APP_DIR/Contents/Resources/tabular-host"
# PlantUML viewer host(`dozer://plantuml-viewer/`,含 vendored 官方引擎与 C4
# stdlib)。漏拷会导致分发后 .puml/.plantuml 预览整个 404(dev 态 `cargo run`
# 走源码树回退测不出来)。
cp -R "$ROOT_DIR/crates/dozer-panel-preview/assets/plantuml-viewer" "$APP_DIR/Contents/Resources/plantuml-viewer"

if [[ "${DOZER_CEF:-0}" == "1" ]]; then
  CEF_DIR="${CEF_DIR:-${CEF_PATH:-}/156.0.30/cef_macos_aarch64}"
  if [[ ! -d "$CEF_DIR/Chromium Embedded Framework.framework" ]]; then
    echo "error: DOZER_CEF=1 requires CEF_DIR (or CEF_PATH with 156.0.30) containing the framework" >&2
    exit 1
  fi
  FRAMEWORKS="$APP_DIR/Contents/Frameworks"
  mkdir -p "$FRAMEWORKS"
  cp -R "$CEF_DIR/Chromium Embedded Framework.framework" "$FRAMEWORKS/"
  cp "$CEF_DIR/CREDITS.html" "$APP_DIR/Contents/Resources/CEF-CREDITS.html"
  python3 - "$PACKAGING_DIR/cef-helper-Info.plist" "$CEF_HELPER_BIN_PATH" "$FRAMEWORKS" <<'PYCEF'
from pathlib import Path
import plistlib, shutil, sys
template, executable, frameworks = sys.argv[1:]
with open(template, 'rb') as f:
    original = plistlib.load(f)
for role in ['', 'Alerts', 'GPU', 'Plugin', 'Renderer']:
    name = 'Dozer CEF Helper' + (f' ({role})' if role else '')
    contents = Path(frameworks) / (name + '.app') / 'Contents'
    (contents / 'MacOS').mkdir(parents=True)
    shutil.copy2(executable, contents / 'MacOS' / name)
    info = dict(original)
    info['CFBundleExecutable'] = name
    info['CFBundleName'] = name
    info['CFBundleIdentifier'] = 'com.byteboy.dozer.cef-helper' + (f'.{role.lower()}' if role else '')
    with (contents / 'Info.plist').open('wb') as f:
        plistlib.dump(info, f)
PYCEF

  # Sign inner -> outer. Ad-hoc development must not mix Hardened Runtime.
  IDENTITY="${CODESIGN_IDENTITY:--}"
  RUNTIME_ARGS=()
  if [[ "$IDENTITY" == "-" ]]; then RUNTIME_ARGS=(--options 0); else RUNTIME_ARGS=(--options runtime); fi
  KEYCHAIN_ARGS=()
  if [[ -n "${CODESIGN_KEYCHAIN:-}" ]]; then KEYCHAIN_ARGS=(--keychain "$CODESIGN_KEYCHAIN"); fi
  while IFS= read -r -d '' library; do
    codesign --force --sign "$IDENTITY" --timestamp=none "${KEYCHAIN_ARGS[@]}" "$library"
  done < <(python3 - "$FRAMEWORKS/Chromium Embedded Framework.framework" <<'PYDYLIB'
from pathlib import Path
import sys
for path in sorted(Path(sys.argv[1]).rglob('*.dylib')):
    if path.is_file() and not path.is_symlink():
        sys.stdout.buffer.write(bytes(path) + b'\0')
PYDYLIB
)
  codesign --force --sign "$IDENTITY" --timestamp=none "${KEYCHAIN_ARGS[@]}" "$FRAMEWORKS/Chromium Embedded Framework.framework"
  for role in "" " (Alerts)" " (GPU)" " (Plugin)" " (Renderer)"; do
    ENTITLEMENTS="$PACKAGING_DIR/cef-helper.entitlements"
    if [[ "$role" == " (GPU)" || "$role" == " (Renderer)" ]]; then
      ENTITLEMENTS="$PACKAGING_DIR/cef-helper-jit.entitlements"
    fi
    codesign --force --sign "$IDENTITY" --timestamp=none "${RUNTIME_ARGS[@]}" "${KEYCHAIN_ARGS[@]}" \
      --entitlements "$ENTITLEMENTS" "$FRAMEWORKS/Dozer CEF Helper$role.app"
  done
fi

# cargo 链接期只对裸二进制做了 ad-hoc 签名(`codesign -dv` 显示
# `Info.plist=not bound`),装进 bundle 后这个签名并不覆盖 Info.plist/资源,
# 而且每次 rebuild 内容一变,ad-hoc identifier 也跟着变。macOS 对同一路径
# 突然"换了身份"的 app 会重新走一次首次运行校验,表现为图标第一次点击弹出
# 访达式的包内容预览而不是直接启动,得点第二次才真的打开(2026-09-21 用户
# 报告)。装配完整个 bundle 之后对它整体重签一次 ad-hoc 签名,让签名覆盖
# Info.plist,给这次构建一个自洽的身份。
if [[ "${DOZER_CEF:-0}" == "1" ]]; then
  codesign --force --sign "${CODESIGN_IDENTITY:--}" --timestamp=none ${CODESIGN_KEYCHAIN:+--keychain "$CODESIGN_KEYCHAIN"} "${RUNTIME_ARGS[@]}" "$APP_DIR"
else
  codesign --force --deep --sign - "$APP_DIR"
fi

# Nudge Finder/Dock to drop any cached icon for a previous build at this path.
touch "$APP_DIR"

# 光靠 touch 只能让 Finder 丢弃图标缓存,Spotlight/Quick Look 认不认这个路径
# 是"应用程序"归 Launch Services 的索引管,touch 碰不到。同一路径重复
# rm -rf 重建之后,LS 的索引可能还留着旧那份、或者干脆还没跟上,不强制刷新
# 就是前面那条 codesign 要解决的"第一次点击不对、第二次才行"的另一半成因。
LSREGISTER="/System/Library/Frameworks/CoreServices.framework/Versions/A/Frameworks/LaunchServices.framework/Versions/A/Support/lsregister"
if [ -x "$LSREGISTER" ]; then
  if ! "$LSREGISTER" -f "$APP_DIR"; then
    echo "note: bundle is built; LaunchServices cache refresh was unavailable" >&2
  fi
fi

echo "Bundled: $APP_DIR"
