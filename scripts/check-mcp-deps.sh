#!/usr/bin/env bash
# 门禁:dozer-mcp 的正常依赖树不得带上界面 / webview 层(P6)。
#
# 各面板库把界面部分放进 `ui` feature、声明放进 `capabilities` feature;
# `dozer-mcp` 只以 `default-features = false, features = ["capabilities"]` 引用它们。
# 任何一个库漏关 `ui`(或某个依赖没标 optional),这条门禁就会命中。
set -euo pipefail
cd "$(dirname "$0")/.."

tree=$(cargo tree -p dozer-mcp -e normal --prefix none 2>/dev/null) || {
  echo "无法读取 dozer-mcp 依赖树,门禁失败" >&2
  exit 1
}
banned='^(iced|iced_.*|iced-.*|wry|winit|wgpu|wgpu_.*|wgpu-.*|byteui|bytehost-desktop|bytehost-webview)$'
hits=$(printf '%s\n' "$tree" | awk '{print $1}' | grep -E "$banned" | sort -u || true)
if [ -n "$hits" ]; then
  echo "dozer-mcp 依赖了界面 / webview 层(应只开面板库的 capabilities feature):" >&2
  printf '%s\n' "$hits" >&2
  exit 1
fi
echo "dozer-mcp deps: ok"
