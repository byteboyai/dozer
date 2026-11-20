# CEF 新增开发与阻塞项复核

日期：2026-11-19
审核范围：`9770efff..011e132f`，重点为登录 fixture、慢路由与 `82c37b5b` 的退出 flush 修复。
对应计划：[CEF / Browser Use](../plans/2026-11-16-dozer-cef-browser-use.md)。

结论：退出修复与稳定页 observe 有进展；本轮未发现新的退出实现缺陷，但不因此通过 G1/G2。
多 target 和慢导航 observe 阻塞已在当前安装 App 0.5.336 实测复现；真实 Keychain 探针失败
有历史记录支持，根因尚不能归结为签名身份或 ACL。IME/wry 同窗/切项目/表单保活仍未验。

## 1. [P1] 单 target 限制作用于整个 runtime，跨项目也受影响

位置：Bytehost v0.4.27 `runtime.rs::create_target` / `runtime_guard.rs::require_single_target`；
Dozer [cef.rs](../../../crates/dozer-app/src/browser_native/cef.rs) 的创建与可见性同步。

已核对所钉 `aa001a5cde83282a104419cbaea0cfc33aa3ea68` 源码：创建前以整个 runtime 的
`state.targets.len()` 和 pending creation 检查，存在任一 live target 就返回
`unsupported_capability: this runtime supports one live target; close it before creating another`。

本轮 MCP 实测：原 tab 0 为 about:blank；open_tab 返回 tab 2 / dispatched，list_tabs 可见
两个页签；observe(tab 2) 返回 tab_not_found。测试 tab 已关闭，原 tab 恢复 about:blank。

影响不只第二个 tab：首页/项目 A 的 target 保活后，即使每个面板只允许一个 tab，项目 B
仍无法创建 target。不能通过“每项目单 tab”达成计划的 Global/多项目独立 profile 与页面保活。
需要在 Bytehost 完成多 target、隔离与关闭协议并发布新 tag；如果要改为整个应用只保留一个
live target，必须先明确修订规格，不能作为保留现有能力的修复。

## 2. [P2] 创建失败提前结束同步，持续重试刷日志且跳过旧 surface 隐藏

位置：[cef.rs](../../../crates/dozer-app/src/browser_native/cef.rs) 创建失败分支约 312 行，
[window_events.rs](../../../crates/dozer-app/src/platform/window_events.rs) 约 1262 行。

非 ProviderUnavailable 创建错误直接从 sync 返回。原生 surface 的可见性/焦点/几何循环位于
创建之后，因此同轮不会收敛旧 surface。静态路径表明选择失败 tab 或切 context 时可能继续
显示先前的网页；本轮未截图验证这一可见效果。

每次同步仍试图创建同一个失败 target，宿主每次写 ERROR。历史 App 日志在
01:44:19.541–01:44:57.820 UTC 内记录 4353 条相同 single-target 错误，确认不是一次性报错。

处理要求：创建失败仍须完成既有 surface 的隐藏/焦点同步；永久能力错误应进入可见错误状态，
避免每帧重试。MCP/面板状态不能长期宣称页签可用而没有对应 target。该宿主问题与 Bytehost
多 target 能力应分别处理。

## 3. [P2 / T7 既有未完成项] 慢导航 observe 的统一 5 秒超时可复现

位置：[server.rs](../../../crates/dozerd/src/server.rs) 的 RunBrowserCommand（约 1154 行）、
[browser_commands.rs](../../../crates/dozerd/src/browser_commands.rs) 的 enqueue 和 legacy 预算。

本轮在独立动态端口启动受控 fixture，MCP navigate `/slow?s=10` 返回 dispatched 后立即 observe：

- observe 在 **5.021 秒**返回 timeout；
- 页面稳定后 observe 在 0.296 秒返回 complete / SLOW PAGE READY；
- 最后恢复原 about:blank，关闭本轮服务器和 MCP 子进程。

该结果符合 daemon 的统一 5000ms 超时与过期时间，不说明新的 evaluate 对象解码仍有故障，
也不能据此验收 page_not_ready 分类。T7 仍需分类预算、operation 查询/取消、迟到结果与结果未知；
仅把所有请求的常量调大不能完成该任务。

## 4. 真实 Keychain：失败属实，归因未证实；App 路径已有独立进展

核对 `/tmp/dozer-login-real-134608` 和 `/tmp/dozer-login-real-ls`：有 initialize / target
创建记录，无主文档 load_end，存在 teardown watchdog，不能记作通过。
`/tmp/dozer-login-real-single` 虽有 remaining_targets=0 的 shutdown_complete，仍无 load_end，
同样不能作为登录验收成功。

App 与 probe 的 bundle identifier 不同，且都为 ad-hoc 签名。`-67030` 同时出现在 mock 成功
轮次中，因此该告警不能单独证明失败由 Keychain ACL 或包身份导致。还需受控地对照签名、
profile 与真实 Keychain 初始化；避免把推测写成已确诊的根因。

已有 App 证据：0.5.336 日志含 `CEF shutdown_complete: remaining_targets=0 drain_ms=0
shutdown_ms=27`；本轮只读查询 fixture 的 `127.0.0.1 / dozer_session` 元数据，确认 persistent=1、
encrypted_value 长度 67，不读取 Cookie 值。开发 agent 记录了退出/重启后访问保护页成功。
本轮没有再次退出/重启用户 App，不能把以上核对扩称为本轮重跑完整登录闭环。

因此该项应标为“探针真实 Keychain 验收路径未解决”，而非“App 完全无法真实登录”或
“所有后续开发必须等待此探针”。IME/wry 同窗/跨项目/表单保活是待验收项，并非已诊断根因。

## 5. 新增退出代码与验证边界

`ApplicationHandler::exiting` 补齐 Cmd+Q/Quit Apple Event 的关闭入口；shutdown 的每轮
teardown 使用 autoreleasepool，保证同步退出时释放 child view 后有机会触发 OnBeforeClose。
正常 CloseRequested 与 exiting/Drop 重复到达时，runtime 已 take，后续 shutdown 返回，未发现
本轮引入的重复 CefShutdown 路径。

验证结果：

- 干净临时 checkout `/tmp/dozer-20261119-review`，无项目 `.cargo/config.toml` path patch，
  发布依赖与 `--locked --offline`、`cef-browser` 下 browser_native 测试 **16/16 通过**。
- 新 login fixture 的既有 mock 引擎报告用当前 validator 复核，**6/6 通过**。
- 当前 App 稳定页 observe 成功；多 target 与慢导航结果见上。
- 差异 whitespace 检查通过。未用编译/单元测试替代真实退出、IME 或登录验收。

临时证据：`/tmp/dozer-20261119-review-native.log`、`/tmp/dozer-review-live-20261119.log`。
这些路径不是长期归档；对外发布前仍需归档可公开的验收结果。

建议优先解决 runtime 多 target 和宿主失败收敛，再完成 G2 多 tab/切项目保活矩阵；
并行推进 T7 的操作预算，单独调查 probe 的真实 Keychain 环境问题。本轮只新增审核报告，未修改产品源码。
