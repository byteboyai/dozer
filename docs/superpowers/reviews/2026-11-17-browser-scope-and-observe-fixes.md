# 项目 profile 层级与 legacy observe 解码修复

日期：2026-11-17
对应计划：[Dozer 内嵌 CEF 与 Browser Use](../plans/2026-11-16-dozer-cef-browser-use.md) T3/T4/T5
对应规格：[Dozer 浏览器迁移 CEF 与 Browser Use](../specs/2026-11-16-dozer-cef-browser-use-design.md) B01/B03

状态：源码修复与合约/真实引擎 fixture 已通过；Dozer GUI 端到端复测与 Bytehost 发布 tag 仍待完成。**G1/G2/T3 不因此标记通过。**

## 1. 项目 profile 被 CEF 拒绝，项目浏览实际是 off-the-record

复核 `0.5.330` 运行日志时发现：

```text
ERROR:cef/libcef/browser/chrome/chrome_browser_context.cc:116] Cannot create profile at path
/Users/…/browser/cef/profiles/projects/p1
```

Chromium（`ChromeBrowserContext::InitializeAsync`）只接受
`cache_path == user_data_dir` 或 `cache_path.DirName() == user_data_dir`，这里
`user_data_dir` 是 `CefSettings.root_cache_path`（`browser/cef/profiles`）。原项目 scope 是
`profiles/projects/<id>` 两层，被拒绝后 CEF 静默创建 off-the-record profile：页面能开、能导航，
但 Cookie/LocalStorage/IndexedDB 不落盘，重启即丢。首页 `profiles/global` 是一级目录，所以没有暴露问题。

T3 的 fixture 没拦住它：探针把 `root_cache_path` 设成单个 scope 根，只验证了“单 profile 连续重启”，
没覆盖“一个 runtime 内多 scope request context”的目录约束。

### 修复

- `bytehost-browser-core/src/scope.rs`：`ProfileScope::storage_segment()` 项目段改为一级
  `project-<key>`（`ProjectKey` 只允许 ASCII 字母数字、`-`、`_`，不会与 `global` 冲突）。
- `bytehost-browser-cef/src/profile.rs`、`dozer-browser-use/src/v2.rs`：文档与测试同步，新增
  “每个 scope 根必须是 `profiles/` 直接子目录”的断言。
- 旧目录 `profiles/projects/<id>` 内只有 `cache/`（off-the-record 从未写入正式数据），不自动删除、
  不迁移；新路径 `profiles/project-<id>/` 从空 profile 开始。首页路径不变。

### 真实引擎证据（可复跑）

项目 scope 跑 T3 fixture（同一脚本，新增 `--scope`）：

```bash
cd spike/cef-browser-probe
PROBE_FIXTURE_OUT=/tmp/dozer-t3-project-scope \
  bash scripts/run-profile-fixture.sh --mock-keychain --scope project:p1
```

2026-11-17 实测（CEF 156.0.30，sandbox 开，mock Keychain，evidence `/private/tmp/dozer-t3-project-scope-195742`）：

```text
run1 {"pageRuns": 1, "setMode": true,  "cookie": "probe_persistent=1; probe_session=1", "localStorage": "kept", "idbPrevious": "none"}
run2 {"pageRuns": 2, "setMode": false, "cookie": "probe_persistent=1; probe_session=1", "localStorage": "kept", "idbPrevious": "2026-11-17T11:57:46.153Z"}
run3 {"pageRuns": 1, "setMode": false, "cookie": "", "localStorage": null, "idbPrevious": "none"}
PASS × 10（含持久/会话 Cookie、LocalStorage、IndexedDB、跨重启与本轮新 profile 隔离）
```

`run2` 的 profile 路径是 `…/profiles/project-p1`；`cef.log` 没有 `Cannot create profile`。
运行后该目录里出现真实的 `Cookies`、`Local Storage`、`IndexedDB`（off-the-record 不会留下这些）。

## 2. 探针退出超时（阻断 Cookie flush）

首次复跑 fixture 时出现 `shutdown_error: timeout (remaining_targets=1)`，Global 与 Project
scope 都一样，因此不是 scope 改动引入的：

- 探针在事件循环结束后才 drop 窗口；此时主线程 autorelease pool 不会再 drain，
  被释放的 CEF child NSView 不 dealloc，CEF 不发 `WindowDestroyed`/`OnBeforeClose`。
- 修复：探针 `shutdown` 在显式 `objc2::rc::autoreleasepool` 内 drop 窗口，再交给
  `runtime.shutdown()` 排空；`begin_exit` 恢复先 `close_target` 请求关闭。
- 该问题只影响探针宿主；Dozer 的 adapter 有自己的 detach + 排空流程（见 T4/G2 修复 R1/R5），
  但这不代表 GUI 正常退出已被本轮验证。

## 3. legacy observe：解码层错误，不是导航时序

上一轮 MCP 实测

```text
observe → invalid_result: CEF returned no evaluate value
```

根因：`dom.js` 返回对象，CDP `Runtime.evaluate {returnByValue:true}` 把对象放进
`result.result.value`，而桥接只接受 `value.as_str()`（wry 路径会序列化成字符串）。
因此稳定页面上的 observe 也必然失败，与导航时序无关。

### 修复

`crates/dozer-app/src/browser_native/cef.rs::evaluate_payload`：

- 字符串与 JSON object/array 两种形态都接受（对象重新序列化后交给
  `browser_use::decode_dom_result`）；
- 失败分类：CDP `error` 中 “Cannot find context / Execution context was destroyed / No frame /
  Inspected target navigated or closed” → `page_not_ready`（可重新 observe）；
  其他 CDP 错误 → `cdp_error`；`exceptionDetails` → `page_error`；
  非 JSON、无 result、无可序列化值 → `invalid_result`；
- 诊断只记录错误类别与 CDP code（`log_debug!`），不写页面文本或异常栈。

单测覆盖：对象/字符串 payload、CDP context 错误、其它 CDP 错误、页面异常、`undefined`、非 JSON。

## 4. 未完成 / 不能声称

1. **Dozer GUI 端到端**：本轮没有打开真实项目浏览器页复测 observe，也没有验证项目页登录跨重启；
   `profiles/projects/` 旧空目录未清理；真实 Keychain 与保护页仍未验证。
2. **Bytehost 发布**：`storage_segment` 修复只在 Bytehost 本地工作树，Dozer 通过不提交的 path patch
   验证；需要发布新 tag 后 Dozer 才能按 tag 消费（不能提交 path patch）。
3. **观察 fixture**：尚未把“稳定页面 / 导航中 observe”写成 MCP 级可重跑 fixture；T5 的 observe
   契约（frame 树、AX、refs）也未接。
4. **探针退出**：autorelease 修复只在真实 CEF 探针路径验证；GUI 退出仍有 T4 R5 的人工矩阵待做。

## 5. 证据清单

| 项目 | 结果 |
| --- | --- |
| `cargo test -p bytehost-browser-core -p bytehost-browser-cef` | 通过（含一级目录断言） |
| `cargo test -p dozer-browser-use` | 10/10 |
| `cargo test -p dozer-app --bin dozer --features cef-browser browser_native::` | 16/16（含 evaluate 两种新测试） |
| 项目 scope T3 fixture（`--scope project:p1`） | 10/10，退出码 0 |
| CEF 日志 | 无 `Cannot create profile` |
| 证据目录 | `/private/tmp/dozer-t3-project-scope-195742`（临时，不入库） |
