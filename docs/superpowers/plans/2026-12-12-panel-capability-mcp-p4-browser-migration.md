# 面板能力 MCP · P4：Browser v2 迁到 `CapabilityBus` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** 把 `browser_*` 的 29 个工具从 `BrowserV2Bus` 迁到通用 `CapabilityBus`,删除 `BrowserV2Bus`,**对外行为(回包状态、错误类别、错误文案、时序)一字不变**。

**Architecture:** P3 已让通用总线承载 `preview_navigate`,并约定"旧线上请求保留为适配层"。本期照同一做法:旧的 `RunBrowserV2` / `TakePendingBrowserV2` / `ReportBrowserV2Result` / `QueryBrowserV2` / `CancelBrowserV2` 线上形状不动,在 dozerd 内部改成总线适配;`dozer-mcp` 与 `dozer-app` 改走新请求。**先写特征化测试把现有行为钉死,再动实现**——这是一次"行为必须不变"的重构,测试在旧代码上先绿,迁完仍绿,才算数。

**Tech Stack:** Rust、tokio、serde_json;`dozer-browser-use` 的 `ActionV2` / `BrowserRequestV2` / `BrowserResultV2`;`dozer-app` 的 CEF 浏览器原生层(`--features cef-browser`)。

**Spec:** `docs/superpowers/specs/2026-12-11-panel-capability-mcp-design.md` §5、§8 阶段 2–3、§9、§10 O4。前置:P3(`docs/superpowers/plans/2026-12-12-panel-capability-mcp-p3-capability-bus.md`)已合并——本计划直接使用 P3 产出的 `CapabilityBus`、`CapabilityRequest/Result`、`run_capability`、`dozer-app` 的 `capability_gui.rs`。

**分支要求:** 独立分支 `feat/capability-p4`(从 P3 合并后的 `main` 切出;计划文件所在的分支开发前先 `git rebase main`),完成后审阅再合并;不要直接提交到 `main`。

## 与 spec 的有意偏离(执行前先确认)

1. **总线类的公共语义继续放在 P3 的 `CapabilityBus` 里,浏览器专有的"文案与状态映射"放在适配层,不进总线。** 总线只产生通用类别(`ProviderUnavailable`/`ProjectUnavailable`/`Timeout`/`UnknownAfterDispatch`/`Cancelled`/`InvalidParams`);浏览器的 `BrowserResultV2` 状态(`Failed`/`Expired`/`UnknownAfterDispatch`/`Cancelled`)与英文文案由一个纯函数模块一次性映射。这样 spec O4("专有语义能否完全由 `GuiExec` 参数表达")的答案是:**能**——表达靠 `mutating = !is_read_only(action)`、`SerialPerProject`、`cancellable`,不需要给总线加浏览器专用分支。
2. **`browser_operation` 与 `browser_cancel` 不是 GUI 执行的能力,而是总线自己的 query/cancel。** 注册表里它们仍声明为 `Gui`(层次 L3、与 `browser_*` 同组,`tools/list` 不变),但"每个 `Gui` 声明都有处理器"的一致性测试里,它们归入"由总线应答"的名单,不要求 GUI 处理器。
3. **新增线上请求 `QueryCapability` / `CancelCapability`**(P3 推迟到本期)。旧的 `QueryBrowserV2` / `CancelBrowserV2` 保留为适配。
4. **能力名按动作派生,不另起 `browser_v2` 之类的总名。** `ActionV2` 的 27 个动作各对应一个工具名(见 Task 2 的表);`Stop` 与 `ClearScopeStorage` 没有对应的 MCP 工具,但仍有能力名,供旧线上请求使用。

## Global Constraints

- **对外行为不变:** `tests/fixtures/*`(含 `tools_list_golden.json`)一个字节不改;`dozer-mcp` 现有的 `tests/browser_*.rs`(history/input/navigate/observe/screenshot/tabs/targets,它们用**旧**线上请求扮演 GUI)**不改一行就必须通过**——它们天然就是"新调用方 ↔ 旧提供方"的兼容证明。
- **线上只追加:** 只新增 `Request::QueryCapability` / `CancelCapability` 与相关 `Reply`;旧五条浏览器请求与应答形状不变;不 bump `PROTOCOL_VERSION`。
- 总线语义以 P3 的 `CapabilityBus` 与 `crates/dozerd/src/browser_v2_commands.rs` 为准(迁移期间后者仍是行为基准):`STARTUP_GRACE` 3s;`reap(2s, 1.5s)`;`reap_active(2s)`(已下发 → `UnknownAfterDispatch`,**绝不重放**);`gui_instance` 租约;等待者上限 32;已完成缓存 128 条。
- 浏览器的写入类动作的超时:已下发且非只读 → `UnknownAfterDispatch`;只读(`Observe`/`TabList`/`Screenshot`/`Wait`,即 `server.rs` 的 `is_read_only`)或未下发 → `Expired` + `Timeout`。
- `dozer-mcp`/`dozer-hook` 不引入 `tracing`;`dozerd`/`dozer-app` 日志走 `dozer_core::log_*!`;`scripts/check-host-deps.sh`、`scripts/check-log-scope.sh` 必须通过。
- `dozer-app` 的改动涉及 CEF:凡验证都要再带一遍 `--features cef-browser`(`cargo test -p dozer-app --features cef-browser`、`cargo clippy -p dozer-app --features cef-browser --all-targets`),不要只跑默认配置。
- 不使用 `git stash`;提交前看 staged 全貌。

## Review Focus

按"最可能咬到真实用户"排序:

1. **失败路径的回包与今天逐字相同:** 状态、`error.class`、`error.message`(含 `Browser provider is offline`、`Project is not open in the browser GUI`、`Project is not available`、`Browser v2 request expired; observe before retrying`、`unknown_after_dispatch` 那条长文案、`Operation cancelled`、`unknown browser operation id`)。重构最容易在文案和状态上悄悄变样(Task 1、Task 4)。
2. **CEF 的异步结果路径(`BrowserV2ResultReady`)也要改成新的回报方式:** 漏改会让截图、下载等异步动作永远收不到结果,表现为"全部超时"(Task 6)。
3. **提供方消失后,已下发的写动作判 `unknown_after_dispatch`,且不会被下一个提供方取到;只读动作超时是 `expired` 而不是 `unknown_after_dispatch`**(Task 1、Task 4)。
4. **同一 operation id 重试:** 在途时返回运行中结果、已完成时返回缓存结果,不重复执行(Task 1、Task 4)。
5. **MCP 客户端中途断开:** 释放该项目的唯一在途槽位,后一个请求能被取到(Task 4)。
6. **大结果(截图 capture)经 `value` 原样往返:** 取到的 JSON 与上报的逐字相等,且不触碰帧大小上限(Task 4)。

## File Structure

- 新 `crates/dozerd/tests/browser_v2_wire_characterization.rs`(Task 1,先在旧代码上写绿)
- 新 `crates/dozer-core/src/browser_capability.rs`(Task 2:纯映射函数);改 `crates/dozer-core/src/lib.rs`
- 改 `crates/dozer-core/src/protocol.rs`、`crates/dozer-client/src/lib.rs`、`crates/dozerd/src/capability_bus.rs`、`server_handlers.rs`(Task 3)
- 改 `crates/dozerd/src/server.rs`;**删** `crates/dozerd/src/browser_v2_commands.rs`、`lib.rs` 里的声明(Task 4)
- 改 `crates/dozer-mcp/src/server.rs`、`crates/dozer-mcp/src/registry.rs`(Task 5)
- 改 `crates/dozer-app/src/capability_gui.rs`、`crates/dozer-app/src/workspace/state.rs`、`crates/dozer-app/src/platform/window_events.rs`(Task 6)
- 文档:`docs/releases/unreleased.md`、spec §5/§8/§10、`docs/user_guide/mcp.md`(如提到总线)

---

### Task 1: 特征化测试——先把现有浏览器线上行为钉死

**Files:**
- Create: `crates/dozerd/tests/browser_v2_wire_characterization.rs`

**Interfaces:**
- Consumes: 现有 `dozer-client` 的 `run_browser_v2`、`take_pending_browser_v2_as`、`report_browser_v2_result_as`、`query_browser_v2`、`cancel_browser_v2`;`dozerd::server::serve` 起真 dozerd(沿用 `crates/dozer-mcp/tests/project_by_cwd.rs` 的 `start_daemon` 夹具写法);`BrowserRequestV2` 的构造沿用 `crates/dozerd/src/browser_v2_commands.rs` 测试模块里的请求夹具。
- Produces: 一份在**未改动的旧实现**上通过、迁完后仍须通过的行为清单。

- [x] **Step 1: 写测试**(每个用例用真 dozerd + 旧线上请求,断言整个 `BrowserResultV2` 的 `status`、`error.class`、`error.message`;文案逐字写进断言):
  - `a_provider_serves_a_request_end_to_end`:调用方 `run_browser_v2` 与提供方 take/report 并发,调用方拿到提供方上报的结果。
  - `no_provider_after_the_startup_grace_is_provider_unavailable`:`Failed` + `ProviderUnavailable` + `Browser provider is offline`(等过启动宽限)。
  - `a_polled_gui_without_this_project_is_project_unavailable`:提供方只轮询别的项目 → `ProjectUnavailable` + `Project is not open in the browser GUI`。
  - `an_unknown_project_is_project_unavailable_at_once`:`Project is not available`。
  - `a_read_only_request_that_times_out_is_expired`:`Observe` 已下发不回报,到期 → `Expired` + `Timeout` + `Browser v2 request expired; observe before retrying`。
  - `a_mutating_request_that_times_out_after_dispatch_is_unknown_after_dispatch`:`Click` 已下发不回报,到期 → `UnknownAfterDispatch` 状态与类别。
  - `a_gui_that_stops_polling_after_dispatch_fails_the_active_request`:提供方取走后停止轮询,约 2 秒内 → `UnknownAfterDispatch`(`reap_active`),其后另一个提供方取不到该请求。
  - `cancelling_a_running_request_returns_cancelled`:`Cancelled` + `Operation cancelled`;对已完成的请求 cancel 返回缓存的终态。
  - `querying_an_unknown_operation_id_is_invalid_params`:`unknown browser operation id`。
  - `a_duplicate_in_flight_request_returns_the_running_result`;`a_completed_request_id_is_idempotent`(第二次调用返回缓存结果,提供方只被取到一次)。
  - `a_replaced_gui_instance_cannot_take_or_report`、`a_new_instance_takeover_fails_the_old_ones_active_request`、`a_legacy_poller_without_an_instance_id_still_works`。
  - `a_large_capture_result_round_trips_intact`:上报带接近上限大小的 `capture` 的结果,调用方取回逐字相等。
- [x] **Step 2: 在当前(未改动)代码上运行,确认全部通过:** `cargo test -p dozerd --test browser_v2_wire_characterization`。**任何一条在旧代码上失败,都说明断言写错了,先改断言,不要改实现。**
- [x] **Step 3: 提交:** `test(dozerd): pin the browser v2 wire behaviour before moving it onto the CapabilityBus`

---

### Task 2: 映射模块(纯函数,全部可穷尽检查)

**Files:**
- Create: `crates/dozer-core/src/browser_capability.rs`
- Modify: `crates/dozer-core/src/lib.rs`

**Interfaces:**
- Consumes: `dozer_core::browser_use::v2::{ActionV2, BrowserRequestV2, BrowserResultV2, BrowserErrorV2, ErrorClassV2, OperationStateV2}`;P3 的 `CapabilityRequest`、`CapabilityResult`、`CapabilityErrorClass`、`CapabilityConcurrency`。
- Produces(全是纯函数,`pub`):
  - `capability_name(action: &ActionV2) -> &'static str`:**对 `ActionV2` 的穷尽 `match`(不得有 `_` 兜底)**,新增动作不给名字就编译失败。映射:`TabList→browser_targets`、`TabNew→browser_tab_new`、`TabActivate→browser_tab_activate`、`TabClose→browser_tab_close`、`Back→browser_back`、`Forward→browser_forward`、`Reload→browser_reload`、`Navigate→browser_navigate`、`Observe→browser_observe`、`FrameList→browser_frames`、`Click→browser_click`、`Hover→browser_hover`、`Drag→browser_drag`、`Fill→browser_fill`、`Type→browser_type`、`PressKey→browser_press_key`、`Check→browser_check`、`SelectOption→browser_select`、`Scroll→browser_scroll`、`Wait→browser_wait`、`Screenshot→browser_screenshot`、`DialogList→browser_dialogs`、`DialogHandle→browser_dialog`、`Upload→browser_upload`、`DownloadList→browser_downloads`、`DownloadCancel→browser_cancel_download`、`Diagnostics→browser_diagnostics`;`Stop→browser_stop`、`ClearScopeStorage→browser_clear_scope_storage`(无 MCP 工具,仅旧线上请求使用)
  - `is_read_only(action: &ActionV2) -> bool`:把 `dozerd/src/server.rs` 里的同名函数**搬到这里**(`Observe | TabList | Screenshot | Wait`),原处改为引用
  - `to_capability_request(request: &BrowserRequestV2, project_id: i64) -> CapabilityRequest`:`capability = capability_name(..)`、`args = 整个请求的 JSON`、`deadline_ms = request.deadline_ms`、`concurrency = SerialPerProject`、`mutating = !is_read_only(..)`
  - `request_from_args(args: &serde_json::Value) -> Result<BrowserRequestV2, String>`
  - `failure_result(request: &BrowserRequestV2, class: &CapabilityErrorClass, dispatched_mutating: bool) -> BrowserResultV2`:把总线的通用类别映射成浏览器的状态与英文文案(`ProviderUnavailable`→`Failed`/`ProviderUnavailable`/`Browser provider is offline`;`ProjectUnavailable`→`Project is not open in the browser GUI`;`Timeout`→`Expired`/`Timeout`/`Browser v2 request expired; observe before retrying`;`UnknownAfterDispatch`→`UnknownAfterDispatch` 状态与类别 + 那条长文案;`Cancelled`→`Cancelled`/`Operation cancelled`;`InvalidParams`/`Internal`→`InvalidParams`/`Internal` 带总线给的 message)。文案常量逐字取自 `browser_v2_commands.rs` 与 `server.rs`。
  - `running_result(request: &BrowserRequestV2) -> BrowserResultV2`(从 `browser_v2_commands.rs` 的同名私有函数搬来)

- [x] **Step 1: 写失败的测试:** `every_action_has_a_name_and_the_names_are_unique`(遍历所有 `ActionV2` 的构造样例);`the_27_tool_names_match_the_registry`(把 `capability_name` 对 27 个有 MCP 工具的动作产生的名字,与 `dozer_mcp::registry::DECLS` 里 `browser_*` 去掉 `browser_operation`/`browser_cancel` 后的集合比对——该测试放 `dozer-app` 或 `dozer-mcp` 的测试里,因 `dozer-core` 不能反向依赖,二选一并在实现里注明);`read_only_set_is_exactly_observe_tablist_screenshot_wait`;`failure_result_texts_are_verbatim`(对每个类别逐字断言文案);`request_round_trips_through_args`。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现。**
- [x] **Step 4: 运行确认通过:** `cargo test -p dozer-core`。
- [x] **Step 5: 提交:** `feat(core): map browser v2 requests and failures to and from capability requests`

---

### Task 3: 总线补齐——运行中结果带原参数、Query/Cancel 线上请求

**Files:**
- Modify: `crates/dozer-core/src/protocol.rs`、`crates/dozer-client/src/lib.rs`、`crates/dozerd/src/capability_bus.rs`、`crates/dozerd/src/server_handlers.rs`
- Test: `crates/dozerd/src/capability_bus.rs`(单元)、`crates/dozerd/tests/capability_bus_wire.rs`

**Interfaces:**
- Produces:
  - `Request::QueryCapability { project_id: i64, request_id: String }`、`Request::CancelCapability { project_id: i64, request_id: String }`;复用 P3 的 `Reply::CapabilityResult`;未知 id 返回 `failed(.., InvalidParams, "unknown capability request id")`
  - 总线 `query` 对运行中请求返回 `Running` 状态,**`value` 携带该请求的原 `args`**(适配层靠它重建 `running_result`,不必另存请求)
  - `dozer-client`:`query_capability(&self, project_id: i64, request_id: &str) -> Result<CapabilityResult>`、`cancel_capability(同)`

- [x] **Step 1: 写失败的测试:** 单元 `query_of_a_running_request_carries_its_args`;线上 `query_and_cancel_capability_round_trip`(运行中 query 为 `Running`;cancel 后调用方收到 `Cancelled`;对已完成请求 cancel 返回缓存终态;未知 id 为 `InvalidParams`)。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现**(只追加变体,不改既有)。
- [x] **Step 4: 运行确认通过:** `cargo test -p dozer-core -p dozer-client -p dozerd`。
- [x] **Step 5: 提交:** `feat(capability): add QueryCapability and CancelCapability`

---

### Task 4: 旧浏览器线上请求改为总线适配层,删除 `BrowserV2Bus`

**Files:**
- Modify: `crates/dozerd/src/server.rs`(`RunBrowserV2`、`QueryBrowserV2`、`CancelBrowserV2`、构造与清扫循环)、`crates/dozerd/src/server_handlers.rs`(`TakePendingBrowserV2`、`ReportBrowserV2Result`)、`crates/dozerd/src/lib.rs`
- Delete: `crates/dozerd/src/browser_v2_commands.rs`
- Test: `crates/dozerd/tests/browser_v2_wire_characterization.rs`(**不改**)、`crates/dozerd/tests/capability_bus_wire.rs`

**Interfaces:**
- Consumes: Task 2 的映射函数;P3 的 `CapabilityBus`、`run_capability`。
- Produces:
  - `RunBrowserV2` 保留现有前置检查(`request.validate(now)`、`Global` 范围拒绝、项目不存在)与文案,然后 `to_capability_request` → `run_capability` → 把 `Ok` 的 `value` 解回 `BrowserResultV2`、把 `Failed` 经 `failure_result` 映射;**在途同 id 返回 `running_result`;已完成同 id 返回缓存结果**
  - 调用方连接中途断开时 `cancel` 释放槽位(保留 `reader.peer_hung_up()` 那段逻辑)
  - `TakePendingBrowserV2` → `bus.take(project_id, gui_instance, only = 浏览器能力名集合)` 并解回 `BrowserRequestV2`;`ReportBrowserV2Result` → `bus.report(CapabilityResult::ok(request_id, 结果 JSON), gui_instance)`
  - 删除浏览器专用的清扫循环(P3 的通用清扫已覆盖),`BrowserV2Bus` 整个删除

- [x] **Step 1: 先确认 Task 1 的特征化测试仍绿**(此时旧实现还在):`cargo test -p dozerd --test browser_v2_wire_characterization`。
- [x] **Step 2: 写失败的测试**(`capability_bus_wire.rs` 追加):`a_new_style_caller_is_served_by_a_legacy_browser_provider`(新 `run_capability("browser_observe", args)`,旧 take/report 提供方);`the_mutating_flag_follows_the_action`(`Click` 超时 → `UnknownAfterDispatch`,`Observe` 超时 → `Timeout`);`client_hangup_frees_the_browser_slot`(Review Focus 5)。
- [x] **Step 3: 实现适配层并删除 `BrowserV2Bus`。**
- [x] **Step 4: 运行确认通过:** `cargo test -p dozerd`(全量,不得少于迁移前的数量);特别地,**Task 1 的特征化测试一个字符都没改且全绿**。若有失败,回到映射模块/总线调整,**不要削弱断言**(spec §5:"不为迁移而削弱 v2 的语义")。
- [x] **Step 5: 提交:** `refactor(dozerd): serve the browser v2 requests through the CapabilityBus and drop BrowserV2Bus`

---

### Task 5: `dozer-mcp` 的 browser 工具改走新请求

**Files:**
- Modify: `crates/dozer-mcp/src/server.rs`(`run_v2_result`、`browser_operation`、`browser_cancel`,约 `server.rs:2212` 与 `:1001`/`:1023`)、`crates/dozer-mcp/src/registry.rs`(浏览器声明的 `mutating` / `cancellable` / 超时校准)
- Test: 既有 `crates/dozer-mcp/tests/browser_*.rs`(**不改**)、`crates/dozer-mcp/tests/registry.rs`

**Interfaces:**
- Consumes: Task 2 的 `to_capability_request`/`failure_result`/`running_result`;Task 3 的 `query_capability`/`cancel_capability`;P3 的 `Client::run_capability`。
- Produces: `run_v2_result` 先本地 `request.validate(now)`(失败直接按旧方式组装 `BrowserResultV2::failure`,与 dozerd 旧前置检查文案一致),再 `run_capability`;`Ok` → `value` 解回 `BrowserResultV2`;`Failed` → `failure_result`;`is_error` 的判定不变(`result.error.is_some()`)。注册表:浏览器声明改为 `mutating = !is_read_only(..)`(`browser_targets`/`browser_observe`/`browser_screenshot`/`browser_wait` 为 `false`,其余 `true`)、`cancellable = true`、`SerialPerProject`;`browser_operation` 与 `browser_cancel` 保持 `Gui` 声明但标注"由总线应答"。

- [x] **Step 1: 写失败的测试:** `registry.rs` 里钉住上述 `mutating` 取值(`browser_*` 只有四个只读);`browser_operation_and_cancel_are_answered_by_the_bus`(用真 dozerd:`browser_cancel` 对在途请求返回 `cancelled`,对未知 id 返回 `unknown browser operation id`)。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现。**
- [x] **Step 4: 运行确认通过:** `cargo test -p dozer-mcp`——**重点:`tests/browser_*.rs` 全部不改且通过**,`tools_list_golden.json` 不变。
- [x] **Step 5: 提交:** `feat(mcp): route the browser tools through RunCapability, QueryCapability and CancelCapability`

---

### Task 6: GUI 改走新的轮询与回报(含 CEF 异步路径)

**Files:**
- Modify: `crates/dozer-app/src/capability_gui.rs`(`HANDLED` 增加全部 `browser_*`,删除 `PENDING_MIGRATION`)、`crates/dozer-app/src/workspace/state.rs`(轮询)、`crates/dozer-app/src/platform/window_events.rs`(两处回报:同步路径与 `BrowserV2ResultReady`)
- Test: `crates/dozer-app/src/capability_gui.rs`、`window_events.rs` 附近既有测试

**Interfaces:**
- Consumes: Task 2 的 `request_from_args`;`Client::take_pending_capabilities`/`report_capability_result`(P3);`gui_instance_id()`。
- Produces: 轮询已经在 P3 里对所有打开项目调 `take_pending_capabilities`——本期让分发表对 `browser_*` 能力名**解出 `BrowserRequestV2` 并沿用现有 `Message::BrowserV2RequestsFetched` 路径**(`browser_native.run_v2` 的调用与镜像导航逻辑不动);两处回报改为 `report_capability_result(CapabilityResult::ok(request_id, 结果 JSON), Some(gui_instance_id()))`。**删除** `workspace/state.rs` 里对 `take_pending_browser_v2_as` 的调用。`browser_operation`/`browser_cancel` 不进 `HANDLED`,而是列入"由总线应答"名单。

- [x] **Step 1: 写失败的测试:**
  - 一致性(spec §9):`every_gui_declaration_has_a_handler_or_is_answered_by_the_bus`——`DECLS` 里所有 `Gui` 声明的名字,各自恰好属于 `HANDLED` 或 `ANSWERED_BY_BUS`(仅 `browser_operation`、`browser_cancel`);两者不相交;**不再有 `PENDING_MIGRATION`**。
  - `browser_capability_args_that_are_not_a_browser_request_report_invalid_params`。
  - `the_async_cef_result_is_reported_through_the_capability_wire`(`#[cfg(feature = "cef-browser")]`,沿用该文件里已有的 `BrowserV2ResultReady` 测试夹具,断言走的是 `report_capability_result` 且带 `gui_instance`)。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现。**
- [x] **Step 4: 运行确认通过:** `cargo test -p dozer-app` **与** `cargo test -p dozer-app --features cef-browser`;`cargo clippy -p dozer-app --all-targets` **与** `--features cef-browser`。
- [x] **Step 5: 提交:** `feat(app): serve the browser capabilities from the CapabilityBus, including the async CEF result path`

---

### Task 7: 文档、全量验证、真实验收

**Files:**
- Modify: `docs/releases/unreleased.md`、spec §5/§8/§10(O4 记结论)、本计划末尾"执行结果"

- [x] **Step 1: 全量验证**(在干净快照里,不要在开发目录里想当然):`cargo test -p dozer-core -p dozer-model -p dozer-client -p dozerd -p dozer-mcp`、`cargo test -p dozer-app` 与 `--features cef-browser`、`cargo clippy --all-targets`(`dozer-app` 再带 feature)、`cargo fmt --check`、`scripts/check-host-deps.sh`、`scripts/check-log-scope.sh`;`git diff main...HEAD --stat` 中 `tests/fixtures/*` 与 `crates/dozer-mcp/tests/browser_*.rs` 不应出现;`dozer-core` 的改动只能是追加。
- [x] **Step 2: Digger 只读核对:** `../digger` 不使用 `RunBrowserV2` 等浏览器请求(已确认);仍要 `grep` 其对 `Request`/`Reply` 的穷尽 `match`,把结果记进"执行结果",**不修改 `../digger`**。发布说明列出新增的 `Request`/`Reply` 变体。
- [x] **Step 3: 真实验收(手动,记录结果):** `cargo run -p dozer-app --bin dozer --features cef-browser`,打开一个项目与浏览器面板,让 agent 依次:`browser_targets` → `browser_navigate` → `browser_observe` → `browser_click` → `browser_screenshot`(异步,CEF 路径)→ `browser_wait`;再验证:
  1. 截图返回的 `capture` 完整可读(Review Focus 2、6);
  2. 一个长耗时的写动作进行中**强制结束 GUI** → 约 2 秒后 `unknown_after_dispatch`,重新打开 GUI 后该动作**没有被重放**(Review Focus 3);
  3. 一个只读动作在 GUI 不响应时超时 → `expired`(不是 `unknown_after_dispatch`);
  4. `browser_cancel` 一个进行中的 `browser_wait` → `cancelled`;
  5. 退出 GUI 后调任一 `browser_*` → 约 2 秒内 `provider_unavailable`,文案是 `Browser provider is offline`。
  结果写进本文件末尾。
- [x] **Step 4: 提交:** `docs: record the browser migration and the O4 conclusion`

---

## 明确不在 P4 里

- 审批流程;`git_log` 与 `params_schema`(P5)。
- 把 `RunBrowserV2` 等旧请求从线上协议里删除(只追加不删除;旧请求在整个 libs 生命周期里保留,由未来的发布说明单独宣布弃用)。
- L1 的 browser use / computer use(spec O12)。
- GUI 启动时的运行时能力注册(处理器表仍是编译期的)。

## 执行结果

分支 `feat/capability-p4`(计划提交先 `git rebase main`,基于 `1ba902b5`)。逐任务提交:

| 任务 | 提交 | 结果 |
|---|---|---|
| 1 特征化测试 | `c261106d` | 新 `crates/dozerd/tests/browser_v2_wire_characterization.rs` 15 个用例,**在未改动的旧实现上全绿**。钉住了两处容易搞混的语义:调用方自己的 deadline 过期(已下发写动作)→ 状态 `UnknownAfterDispatch`;总线 `reap_active` / 新实例接管 → 状态 `Failed` + `error.class = unknown_after_dispatch`(长文案) |
| 2 映射模块 | `320c4e75` | 新 `dozer-core/src/browser_capability.rs`:29 个动作的穷尽 `capability_name`、`is_read_only`、`to_capability_request`、`request_from_args`、`running_result`/`unknown_result`、`failure_result(.., dispatched_mutating)`、`browser_result`、`from_capability`;11 个单测(名字唯一且与 `BROWSER_CAPABILITY_NAMES` 一一对应、只读集合、请求往返、离线/项目/超时/失联/取消文案逐字、两类 `unknown_after_dispatch` 区分、运行中 query 带 target) |
| 3 总线补齐 | `1c6ba31f` | 追加 `QueryCapability` / `CancelCapability` 与 `dozer-client` 两个方法;`query` 的运行中结果与 `cancel` 的失败结果在 `value` 里带原 `args`(适配层据此还原 `target`),总线自己合成的失败也一律带 `args`(`run_capability` 自己的 deadline 分类不带,正好区分两种 `unknown_after_dispatch`);单测 25 个 + 线上 `query_and_cancel_capability_round_trip` |
| 4 旧浏览器请求适配 + 删 `BrowserV2Bus` | `2bcb3323` | `browser_v2_commands.rs` 删除;五条旧请求保留形状、内部走 `to_capability_request → run_capability → browser_result`;take 按 `BROWSER_CAPABILITY_NAMES` 过滤(旧的 `take` 过滤器从单个名字扩成名字表,预览适配层同步);**任务 1 的 15 个用例一个字符没改、全绿**;新增 3 个线上用例(新调用方↔旧浏览器提供方、`mutating` 随动作、MCP 断连释放浏览器槽位) |
| 5 dozer-mcp | `f7ac0cca` | `run_v2` 先本地 `validate` 再走 `RunCapability`(24 处调用点统一);`browser_operation`/`browser_cancel` 改 `QueryCapability`/`CancelCapability` + `from_capability`;注册表浏览器声明 `mutating` 按动作校准(四个只读)、`cancellable = true`、`SerialPerProject`,`registry.rs` 新测试钉住;既有 `tests/browser_*.rs` **不改一行全绿**,`tools_list_golden.json` 未动;新增 `browser_operation_capability.rs`(运行中 query / cancel / 已完成缓存 / 未知 id 文案) |
| 6 GUI | `9afd947e` | `HANDLED` 覆盖 `preview_navigate` + 全部 29 个浏览器动作,新增 `ANSWERED_BY_BUS = {browser_operation, browser_cancel}`,删除 `PENDING_MIGRATION`;`plan` 增 `Browser(Box<BrowserRequestV2>)`(浏览器状态与项目 `Workspace` 解耦,Stub 项目照样派发);轮询只保留 `take_pending_capabilities`,浏览器请求经既有 `Message::BrowserV2RequestsFetched` 回到 `browser_native.run_v2`;同步与 CEF 异步两处回报改 `browser_result_report` + `report_capability_result`,并有源码扫描测试禁止旧的 `report_browser_v2_result_as` 回归 |
| 7 文档 | (本提交) | 发布说明写明 `QueryCapability`/`CancelCapability` 与浏览器工具改走 `RunCapability`、旧五条请求保留为适配层;spec §5/§8/§10 O4 记录结论 |
| 补充 | `2cf778d9` | `Client::operation_timeout` 给 `RunCapability` 用请求自己的 deadline + 1s(与旧的 `RunBrowserV2` 特例一致)。否则 `browser_wait`/整页截图的 deadline 超过通用 10s 时,MCP 会先于 dozerd 判超时——这是迁移中最容易漏掉的一处时序差异;`dozer-client` 新单测钉住 |

收尾门禁:`cargo test -p dozer-core -p dozer-model -p dozer-client -p dozerd -p dozer-mcp -p dozer-app` **2257 passed / 0 failed / 5 ignored**;`cargo test -p dozer-app --features cef-browser` **1261 passed / 0 failed**;`cargo clippy --all-targets` 与 `cargo clippy -p dozer-app --features cef-browser --all-targets` 无 warning;`cargo fmt --check` 通过;`scripts/check-host-deps.sh` ok(11 个业务 crate);`scripts/check-log-scope.sh` ok。`git diff main...HEAD --stat` 里没有 `tests/fixtures/*`,也没有 `crates/dozer-mcp/tests/browser_*.rs`(它们未改动);`dozer-core` 的改动只有追加(新模块 + 2 个 `Request` 变体),`PROTOCOL_VERSION` 未变。

**Task 1 特征化测试迁移前后对比**:同一个文件、同 15 个用例,`cargo test -p dozerd --test browser_v2_wire_characterization` 在 `c261106d`(旧 `BrowserV2Bus`)上 15 passed,在 `2bcb3323`(总线适配)上仍是 15 passed,文件零改动(`git diff c261106d 2bcb3323 -- crates/dozerd/tests/browser_v2_wire_characterization.rs` 为空)。

**Task 7 Step 2 Digger 只读核对(未修改 `../digger`)**:`rg` 五处 `decode_line::<Request>`(`crates/desktop/src/daemon.rs` 两处、`adapters/todo.rs`、`adapters/preview_bridge.rs`、`digger-mcp/tests/todo_roundtrip.rs`)**全部有 `_` / `other` 兜底**;`rg 'RunBrowserV2|BrowserRequestV2|...' ../digger` 无命中,Digger 不使用浏览器 v2 请求。新增的 `QueryCapability`/`CancelCapability` 不会让它编译失败。

**偏离与说明**

1. `failure_result` 的第三参数 `dispatched_mutating` 保留,但调用方只能从"总线合成的失败带 `value`、`run_capability` 自己的 deadline 分类不带"来推断;没有为此加新的线上字段。两种 `unknown_after_dispatch` 的状态差异(见任务 1)由此保真。
2. `Plan::Browser` 用 `Box<BrowserRequestV2>`(clippy 的 large-enum-variant):枚举生命周期极短,装箱只省栈空间,不改语义。
3. 旧的 `capability_bus::take` 过滤参数由 `Option<&str>` 扩成 `Option<&[&str]>`,预览适配层传单个名字的切片;这是内部 API,无线上影响。
4. `run_v2` 在 MCP 侧新增本地 `validate`(计划要求),daemon 侧旧的前置检查(项目不存在/Global 作用域)原样保留,因此未知项目的文案仍是 `Project is not available`。

**Task 7 Step 3 真实验收**:未在本环境执行 GUI 手工验收(需要真实窗口与人工点击)。等价路径已由真 `dozerd` + 真 `dozer-mcp` 子进程覆盖:`browser_v2_wire_characterization.rs`(15)、`capability_bus_wire.rs`(13,含新调用方↔旧提供方、mutating 分类、断连释放槽位)、`browser_operation_capability.rs`(1);GUI 侧分发由 `capability_gui.rs` 的 10 个单测与源码扫描钉住。合并前建议按计划做一遍:CEF 截图完整可读、强杀 GUI 后写动作 2 秒内 `unknown_after_dispatch` 且不重放、只读动作超时为 `expired`、`browser_cancel` 取消 `browser_wait`、退出 GUI 后约 2 秒 `Browser provider is offline`。

### 审核修复(2026-12-13)

审核用探针测出两处,已修并补测试:

1. **并发调用堵死守护进程。** `RunCapability` 等待期间占着工作名额(全局 16 个),`RunBrowserV2` 原本是先释放的。GUI 正常时 16 个并发浏览器调用全部失败为 `Browser provider is offline`,旧路径全部成功。`RunCapability` 与 `RunPreviewCommand` 现在先释放名额(该缺口 P3 起就在,P3 审核漏掉)。测试:`many_waiting_capability_calls_do_not_starve_the_daemon`、`many_waiting_preview_commands_do_not_starve_the_daemon`。
2. **队列满文案变了**(`capability queue is full`)。适配层改回 `Browser v2 queue is full` / `Browser v2 request is still in flight`,总线的两条原文在 `dozer-core::browser_capability` 里定义一次。测试:`a_full_queue_says_so_in_browser_words`。

与旧实现的剩余差异:等待上限 32 现在由浏览器与预览导航共用(原来各自一份)。


### 真机验收(2026-12-13,CEF 打包版,隔离实例,提交 `376c65d8`)

| 项 | 结果 |
|---|---|
| targets / observe / fill / click / wait | 通过。`wait` 条件成立 `completed`,不成立 3s 后 `expired` |
| 截图(CEF 异步回报路径) | 通过,0.09s 返回,PNG 可读且内容与页面一致 |
| 24 个并发 `observe` | 全部 `completed`,1.49s |
| 调用方在 `wait` 进行中被杀 | 下一个请求 0.11s 处理完 |
| 页面卡住时的只读动作 | `expired`(不是 `unknown_after_dispatch`) |
| `fill` 进行中强杀 GUI | 2.15s 后 `unknown_after_dispatch`,长文案逐字;重开后输入框为空,没有重放 |
| GUI 不在时调用 | 1.51s `Browser provider is offline` |

未在真机验:`browser_cancel`(MCP 调用方拿不到进行中请求的 operation id,迁移前后一致;由 `browser_operation_capability.rs` 覆盖)。

观察到但与本期无关、未查原因:CEF 内核在浏览器面板有页签后才初始化,此前 `browser_targets` 报 `CEF runtime is not initialized`;强杀 GUI 后重开,首个页面从页签创建到开始加载用了约 12s(首次启动约 20ms),期间 `observe` 返回失败。
