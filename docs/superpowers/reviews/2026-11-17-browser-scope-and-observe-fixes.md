# 项目 profile 层级与 legacy observe 解码修复

日期：2026-11-17
对应计划：[Dozer 内嵌 CEF 与 Browser Use](../plans/2026-11-16-dozer-cef-browser-use.md) T3/T4/T5
对应规格：[Dozer 浏览器迁移 CEF 与 Browser Use](../specs/2026-11-16-dozer-cef-browser-use-design.md) B01/B03

状态：源码修复、合约/真实引擎 fixture 与审核校验修复已通过；Bytehost v0.4.27 已发布并验证远端依赖解析（见 §6 跟进）。Dozer GUI 端到端复测仍待完成。**G1/G2/T3 不因此标记通过。**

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

1. **Dozer GUI 端到端**：2026-11-19 已在真实 App 验证稳定页 observe、同进程登录、Cmd+Q/AppleScript
   退出 flush、重启后真实 Keychain 登录保持（见 §7）；**多 tab 仍被 Bytehost 的单 target 限制挡住**，
   IME/wry 同窗/切项目/表单保活等矩阵未做；`profiles/projects/` 旧空目录未清理。
2. **Bytehost 发布**：`v0.4.27` 已发布并由 Dozer 按 tag 消费（提交 `aa001a5`）；干净 checkout + 新
   Git cache 的解析验证见 §6，该项已闭环。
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


## 6. 审核修复跟进：发布依赖与 fixture 证据校验

- Dozer 的两个浏览器 crate 已准备升级到候选 tag `v0.4.27`，对应 Bytehost 提交
  `aa001a5cde83282a104419cbaea0cfc33aa3ea68`。候选 tag 在独立临时 checkout 中准备；
  **尚未推送提交或发布 tag**。远端当前 main 仍为 `120ac00199a65e0c21bc84bebf2a2eae7584903f`。
  因此发布依赖问题在远端 tag 可用并完成消费验证前仍未闭环，不能把本地 path patch 测试当成交付通过。
- `run-profile-fixture.sh` 显式传入所选 scope（默认 `global`），在启动前拒绝缺失/非法参数。
  探针也拒绝非法 `PROBE_SCOPE`，不再静默回退 Global。
- 新的 `validate-profile-fixture.py` 对每轮要求恰好一个 initialize，校验实际 scope、产品数据根和
  一级 profile 路径；之后才验证原有 10 项持久化断言。Global 证据、错误项目、旧嵌套路径、
  错误产品根、缺失或重复 initialize 均不能冒充项目 fixture 通过。
- `test-validate-profile-fixture.py` 的 7 项正负对照通过；历史真实引擎项目报告
  `/private/tmp/dozer-t3-project-scope-195742` 通过新校验。这是对已有报告的重新验证，
  **不是本轮重新启动真实 CEF**，也不代替真实 Keychain/保护页和 GUI 验收。

候选发布验证（2026-11-17）：

- 在 `/tmp/dozer-bytehost-release-0427` 准备 annotated tag `v0.4.27`（不修改相邻工作树），
  指向 `aa001a5cde83282a104419cbaea0cfc33aa3ea68`；Bytehost core/cef 18 项测试通过，
  `scripts/check-deps.sh --check-latest` 通过。
- 在不含 `.cargo/config.toml` path patch 的 Dozer 临时 checkout 中，使用候选 tag 的 Git
  对象完成依赖解析；metadata 的两个浏览器 crate 均来自
  `git+https://github.com/byteboyai/bytehost?tag=v0.4.27#aa001a5cde83282a104419cbaea0cfc33aa3ea68`。
  此步骤使用本地候选 tag，不表示远端已经发布。
- 根 `Cargo.lock` 从该干净解析生成，恢复 Git source 钉版（包括此前被本地 patch 隐去的来源），
  不升级其他共享库 tag；Dozer Browser Use 的 2 项单元与 10 项契约测试通过。

- 干净 Dozer checkout 使用候选 tag、`--locked --offline` 和 `cef-browser` 完成应用测试构建，
  `browser_native::` **16/16 通过**（日志 `/tmp/dozer-cef-clean-app-tests.log`）。首次构建因 PATH
  未包含 CMake 失败；使用机器现有 CMake/Ninja 后重跑通过，未安装额外工具。
- `bash -n`、Rust 格式检查、`git diff --check` 通过；本轮未替换用户安装，也未声称 G1/G2 通过。

远端发布待用户确认：只推送候选 `refs/tags/v0.4.27`（附带修复提交），不更新 main、
不发布 Dozer 产品版本。执行位置 `/tmp/dozer-bytehost-release-0427`，命令：

```bash
git push origin refs/tags/v0.4.27:refs/tags/v0.4.27
```

发布后仍需从远端核对 tag 指向，并在新 Git cache 中验证依赖可获取，才能关闭发布依赖审核项。


### 发布完成

经用户确认，已向远端发布 `v0.4.27`；未更新 main 或发布 Dozer 产品版本。
远端 annotated tag 对象为 `a71edd239f18aa80ebe9ac249050460504304342`，解引用到修复提交
`aa001a5cde83282a104419cbaea0cfc33aa3ea68`。上文“候选/待确认”描述保留为准备阶段记录，现已完成。

移除独立 Cargo cache 中全部 Bytehost Git db/checkouts 后，从 GitHub 重新获取；
干净 Dozer checkout 执行带 `dozer-app/cef-browser` 的 `cargo metadata --locked` 后，
确认两个浏览器 crate 均解析到远端 `v0.4.27#aa001a5c`，无本地 path patch 或 Git URL 重定向。
发布依赖与 fixture 误报两项审核问题已闭环；本轮不扩大 G1/G2 或真实登录验收结论。

## 7. 2026-11-18 登录 fixture 与真实 Keychain 阻塞

新增可重跑的“受保护页面 + 进程重启”fixture（`spike/cef-browser-probe`）：

```bash
cd spike/cef-browser-probe
LOGIN_FIXTURE_OUT=/tmp/dozer-cef-login \
  bash scripts/run-login-fixture.sh --scope project:p1 --mock-keychain
```

四个进程按同一 profile 顺序执行，服务端按 Cookie 决定 `/protected` 的内容：

| run | 页面 | 期望 |
| --- | --- | --- |
| 1 | `/protected`（新 profile） | `LOGIN REQUIRED` |
| 2 | `/login?token=…` | `WELCOME LOGIN OK` 并写入持久 Cookie |
| 3 | `/protected`（重启，同一 profile） | `WELCOME SESSION VALID` |
| 4 | `/protected`（另一个新 profile） | `LOGIN REQUIRED` |

2026-11-18 mock Keychain 实测 **6/6 通过**（证据
`/private/tmp/dozer-login-mock-134735`）：登录 Cookie、session 存储与一级
`profiles/project-p1` 路径都跨进程保留，新 profile 不继承登录。
`validate-login-fixture.py` 同时要求每轮恰好一个 `initialize`、scope/profile 与实际路径一致，
并从 `report.jsonl` 读取页面 `href`/正文，避免只看“Cookie 文件存在”。

**真实 Keychain 轮次未通过**：同一 fixture 去掉 `--mock-keychain` 后，主文档在
`/protected` 处完全不加载，随后 CEF 的 teardown watchdog（框架内
`Teardown watchdog expired; recording dump and terminating.`）终止进程；
`--launch-services` 启动同样失败。探针包与已安装 App 的 ad-hoc 身份不同，可能是 Keychain ACL
拒绝导致网络/存储初始化失败，但没有确凿归因，暂列为 **T1/G1 的真实 Keychain 阻塞**，
不能用 mock 结果替代。

**Dozer GUI 本轮未完成**：宿主侧自动化无法向该窗口投递按键事件（`MouseInput` 不到达
winit，只有光标移动事件），无法用脚本切换面板；为避免伪造结论，observe 端到端与
真实登录 GUI 复测仍未做，需在能操作窗口的会话里继续。临时诊断日志已全部移除。

### 2026-11-19 App 内真实 Keychain 登录保持通过（含两个退出修复）

请求用户手动打开一次浏览器面板后，用 `dozer-mcp`（`browser_use`）在真实 App/真实 Keychain
下完成（0.5.336，项目 1，profile `profiles/project-p1`）：

1. `observe` 稳定页：返回 `document_id`、`ready_state=complete`、`viewport`（不再出现
   `CEF returned no evaluate value`）；
2. `navigate http://127.0.0.1:8125/login?token=…` → `observe` 正文 `WELCOME LOGIN OK`；
3. AppleScript `quit`（等价 Cmd+Q 的 Quit Apple Event）→
   `CEF shutdown_complete: remaining_targets=0 drain_ms=0 shutdown_ms=27`，进程 2s 退出；
   `profiles/project-p1/Cookies` 落盘 `127.0.0.1 / dozer_session / persistent / encrypted 67B`；
4. 重启 App（浏览器面板自动恢复）→ `navigate /protected` → `observe` 正文
   **`WELCOME SESSION VALID`**。

修掉两个之前没人覆盖的退出缺口：

- **Cmd+Q / AppleScript 不产生 `WindowEvent::CloseRequested`**（winit 只走
  `applicationWillTerminate`），原实现因此从不调用 CEF shutdown。新增
  `ApplicationHandler::exiting`，补窗口尺寸落盘、后台任务取消/等待和 `shutdown_cef()`。
- **同步 shutdown 循环里没有 autorelease pool**：`removeFromSuperview` 释放的 CEF child view
  不 dealloc，`OnBeforeClose` 不到，实测日志 `CEF shutdown failed: native surfaces did not
  close` 后 exit 70、cookie 不 flush。现在每次 teardown 迭代包一层
  `objc2::rc::autoreleasepool`（探针侧同类修复见 §2）。

**多 tab 仍被后端限制**：打开第二个面板 tab 后，`bytehost-browser-cef`（v0.4.27）在
`create_target` 返回 `unsupported_capability: this runtime supports one live target; close it
before creating another`（`require_single_target`），GUI 每帧重试并写一条 ERROR；第二个 tab 的
`observe` 返回 `tab_not_found`。单 tab 的 select/close 和进程存活已验证；**G2 的多 tab
关闭/切换不能通过**，需要 Bytehost 支持多 target，或产品侧明确限制单 tab，属 T4/T5 未完成项。

**导航中 observe**：对 `/slow?s=10` 紧接 navigate 的 observe 返回 legacy `timeout`
（统一 5 秒预算）；页面稳定后 observe 正常返回 `SLOW PAGE READY`。这与 T7 的“5 秒统一预算”
一致，不能用它反证 `page_not_ready` 分类。
