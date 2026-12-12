# 面板能力 MCP · P3：通用 `CapabilityBus` 与 `preview_navigate` 迁移 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** 在 dozerd 里落地通用 C 类调用总线 `CapabilityBus`(沿用 Browser v2 总线的全部清扫与租约语义),并把最简单的 C 类工具 `preview_navigate` 迁上去,验证"声明 → 总线 → GUI 处理器"端到端。

**Architecture:** 新增三条线上请求 `RunCapability` / `TakePendingCapabilities` / `ReportCapabilityResult`(只追加),载荷是不透明的 JSON。dozerd 的 `CapabilityBus` 是 `BrowserV2Bus` 的泛化。**旧的 `RunPreviewCommand` / `TakePendingPreviewCommands` / `ReportPreviewCommandOutcome` 不动线上形状,在 dozerd 内部改成总线的适配层**——因为 Digger 自己就是预览命令的 GUI 提供方(它的 `PreviewBridge` 轮询旧请求),不能让它失效。`BrowserV2Bus` 本期不动(P4 迁移)。

**Tech Stack:** Rust、tokio oneshot、serde_json;沿用 dozerd 集成测试夹具(`start_daemon`)与 `dozer-app` 的 GUI 轮询(`workspace/state.rs`)。

**Spec:** `docs/superpowers/specs/2026-12-11-panel-capability-mcp-design.md` §4.2、§5、§8 阶段 2、§9。前置:P1 已合并;P2(`docs/superpowers/plans/2026-12-12-panel-capability-mcp-p2-daemon-profile.md`)合并后再从 `main` 切分支开发,避免与 P2 在 `server.rs` 上冲突。

**分支要求:** 独立分支 `feat/capability-p3`(计划文件已在该分支上;开发前先 `git rebase main` 带上 P2),完成后审阅再合并;不要直接提交到 `main`。

## 与 spec 的有意偏离(执行前先确认)

1. **旧预览线上请求保留为适配层,而不是被取代。** spec §5 写"旧请求保留并在内部转发到总线",本计划照做;并**删除** `PreviewCommandBus` 这个结构体(逻辑并入总线),旧请求的线上形状与应答形状不变。
2. **`BrowserV2Bus` 本期不迁、不动。** 两套总线并存到 P4;P3 的一致性证据只来自"泛化后的总线通过 `BrowserV2Bus` 的全部同类测试"。
3. **`query` / `cancel` 的线上请求推迟到 P4。** 总线类型上实现并测试(浏览器迁移要用,也用于客户端断开时释放槽位),但不加 `QueryCapability` / `CancelCapability` 线上请求——`preview_navigate` 不可取消。
4. **GUI 对预览命令的轮询范围从"当前可见项目"扩到"所有已打开项目"**(与 browser 现状一致,租约与清扫按项目)。对用户可见的变化:对已打开但不在屏幕上的项目调 `preview_navigate`,现在会真的在那个项目里导航,而不是等满 2 秒超时。写进发布说明。
5. **提供方离线时,`preview_navigate` 更快地给出同样形状的 `timeout`。** 总线的 `reap` 在约 1.5–2 秒内失败,而不是等满 `PREVIEW_COMMAND_TIMEOUT_MS`(2000ms)。MCP 回包的 JSON 形状保持 `{"status":"timeout","request_id":…}`,不新增错误形状(O1 的 `provider_unavailable` 对 `preview_navigate` 仍以旧形状表达,新错误类别留给 P4 的 browser,它本来就有)。

## Global Constraints

- **旧行为兼容:** `tests/fixtures/*`(含 `tools_list_golden.json`)不改一个字节;`preview_navigate` 成功时回包就是 `PreviewCommandOutcome` 的 JSON,与今天逐字相同;旧三条预览线上请求的请求/应答形状不变。
- **线上只追加:** 只新增 `Request`/`Reply` 变体与 `dozer-model` 里的新类型;不改既有变体;不 bump `PROTOCOL_VERSION`(`dozer-core/tests/model_golden.rs` 与 `protocol.rs` 里的 hello 测试仍通过)。
- **`dozer-model` 只依赖 serde(及 serde_json)**,新类型放 `crates/dozer-model/src/capability.rs`,`dozer-core::protocol` 重导出。
- `dozer-mcp`/`dozer-hook` 不引入 `tracing`;`dozerd`/`dozer-app` 里日志走 `dozer_core::log_*!`,来源按 `check-log-scope.sh`。
- 不使用 `git stash`;提交前看 staged 全貌;`scripts/check-host-deps.sh`、`scripts/check-log-scope.sh` 必须通过。
- **Digger 只读核对,不修改 `../digger`:** 它的 `PreviewBridge` 用旧请求,本期必须继续可用;发布说明写明新增了哪些 `Request`/`Reply` 变体。
- 总线语义以 `crates/dozerd/src/browser_v2_commands.rs` 为准:`STARTUP_GRACE` 3s;`reap(2s, 1.5s)`(未下发:GUI 整体不再轮询 → `ProviderUnavailable`,GUI 活着但该项目没开 → `ProjectUnavailable`);`reap_active(2s)`(已下发 → `UnknownAfterDispatch`,**绝不重放**);`gui_instance` 租约(新实例接管时旧实例在途请求判 `UnknownAfterDispatch`,旧实例此后的 take/report 被忽略;`None` 的旧提供方既不占用也不扰动租约);`waiters` 上限 32;已完成结果缓存 128 条(幂等重试)。

## Review Focus

按"最可能咬到真实用户"排序:

1. **走旧线上请求的提供方(Digger 的 `PreviewBridge`)仍能完整服务 `preview_navigate`:** MCP 发的是新请求,Digger 轮询的是旧请求,命令要能被它取到、回报要能回到调用方(Task 4、Task 6)。
2. **没有提供方轮询、或项目没打开:** 要在约 2 秒内回 `timeout` 形状,不能挂满、不能被当成成功(Task 2、Task 4)。
3. **重复 `request_id`:** 旧行为是 `InternalError`(带 `重复的 request_id`),不能悄悄顶掉旧 waiter(Task 2、Task 4)。
4. **提供方在命令下发后消失:** 结果是 `timeout` 形状,命令**不会**被下一个提供方再取到(Task 2)。
5. **`apply_precise_edit` 之后的"选中 + 高亮"两条尽力而为命令**(`schedule_post_edit_reveal`)仍会到达 GUI,且不在总线里留下泄漏的 waiter(Task 4)。
6. **GUI 对未载入(Stub)项目收到命令:** 回 `NotFound`,不 panic、不挂起(Task 5)。

## File Structure

- 新 `crates/dozer-model/src/capability.rs`;改 `crates/dozer-model/src/lib.rs`、`crates/dozer-core/src/protocol.rs`(追加变体与重导出)
- 改 `crates/dozer-client/src/lib.rs`(三个方法)
- 新 `crates/dozerd/src/capability_bus.rs`;改 `crates/dozerd/src/lib.rs`、`server.rs`、`server_handlers.rs`;`crates/dozerd/src/preview_commands.rs` 改为适配层(删 `PreviewCommandBus` 结构体)
- 新 `crates/dozer-app/src/capability_gui.rs`(处理器表与轮询分发);改 `crates/dozer-app/src/workspace/state.rs`
- 改 `crates/dozer-mcp/src/server.rs`(`preview_navigate`)、`crates/dozer-mcp/src/registry.rs`(该条的 `GuiExec`)
- 新测试:`crates/dozerd/tests/capability_bus_wire.rs`、`crates/dozer-mcp/tests/preview_navigate_capability.rs`
- 文档:`docs/releases/unreleased.md`、spec §5/§8/§10

---

### Task 1: 线上类型与请求(只追加)

**Files:**
- Create: `crates/dozer-model/src/capability.rs`
- Modify: `crates/dozer-model/src/lib.rs`、`crates/dozer-core/src/protocol.rs`、`crates/dozer-client/src/lib.rs`
- Test: `crates/dozer-core/tests/model_golden.rs`

**Interfaces:**
- Produces(`dozer-model`,serde 蛇形命名,字段全部 `pub`):
  - `enum CapabilityConcurrency { SerialPerProject, Parallel }`
  - `struct CapabilityRequest { request_id: String, project_id: i64, capability: String, args: serde_json::Value, deadline_ms: u64, concurrency: CapabilityConcurrency, mutating: bool }`(`deadline_ms` 是绝对时间,毫秒,与 browser v2 的 `deadline_ms` 同口径)
  - `enum CapabilityErrorClass { ProviderUnavailable, ProjectUnavailable, Timeout, UnknownAfterDispatch, Cancelled, InvalidParams, Internal }`
  - `struct CapabilityError { class: CapabilityErrorClass, message: String }`
  - `enum CapabilityStatus { Ok, Failed, Running }`
  - `struct CapabilityResult { request_id: String, status: CapabilityStatus, value: Option<serde_json::Value>, error: Option<CapabilityError> }`;构造器 `CapabilityResult::ok(request_id, value)`、`::failed(request_id, class, message)`
- Produces(`dozer-core::protocol`):`Request::RunCapability { request: CapabilityRequest }`、`Request::TakePendingCapabilities { project_id: i64, #[serde(default)] gui_instance: Option<String> }`、`Request::ReportCapabilityResult { result: CapabilityResult, #[serde(default)] gui_instance: Option<String> }`;`Reply::CapabilityResult { result: CapabilityResult }`、`Reply::PendingCapabilities { requests: Vec<CapabilityRequest> }`。
- Produces(`dozer-client`):`run_capability(&self, request: CapabilityRequest) -> Result<CapabilityResult>`、`take_pending_capabilities(&self, project_id: i64, gui_instance: Option<&str>) -> Result<Vec<CapabilityRequest>>`、`report_capability_result(&self, result: CapabilityResult, gui_instance: Option<&str>) -> Result<()>`(照 `take_pending_browser_v2_as` 的写法)。

- [x] **Step 1: 写失败的测试**(`model_golden.rs`):各新类型的 JSON 往返;`Request::RunCapability` 的编码行含 `"type":"run_capability"`;`TakePendingCapabilities` 缺 `gui_instance` 字段时能解码(旧提供方向前兼容);`CapabilityResult::failed(..., Timeout, ..)` 序列化后 `error.class == "timeout"`;**既有三条预览请求与 `Request::Hello` 的编码文本不变**(沿用该文件里已有的钉死测试,不删)。
- [x] **Step 2: 运行确认失败:** `cargo test -p dozer-core --test model_golden`。
- [x] **Step 3: 实现。**
- [x] **Step 4: 运行确认通过:** `cargo test -p dozer-core -p dozer-model -p dozer-client`;`scripts/check-host-deps.sh`(`dozer-model` 闭包不得变宽)。
- [x] **Step 5: 提交:** `feat(capability): add the generic capability wire types and requests (append-only)`

---

### Task 2: `CapabilityBus`(`BrowserV2Bus` 的泛化)

**Files:**
- Create: `crates/dozerd/src/capability_bus.rs`
- Modify: `crates/dozerd/src/lib.rs`(`pub mod capability_bus;`)

**Interfaces:**
- Consumes: Task 1 的类型;`dozer_core::sync::LockRecover`。
- Produces(`pub struct CapabilityBus`,`Default` + `with_startup_grace(Duration)`;状态与 `BrowserV2Bus` 同构:待处理队列、waiters、在途、已完成缓存、`last_polled`、`owner`、`retired`):
  - `enqueue(&self, request: CapabilityRequest) -> Result<Enqueue, String>`,`enum Enqueue { Wait(oneshot::Receiver<CapabilityResult>), Completed(Box<CapabilityResult>) }`;重复 id 在途 → `Err("capability request is still in flight")`;已完成同 id → `Completed`(幂等);队列满(32)→ `Err`
  - `take(&self, project_id: i64, gui_instance: Option<&str>, only: Option<&str>) -> Vec<CapabilityRequest>`:`only` 是能力名过滤(旧预览适配用);`SerialPerProject` 的能力每项目同时只下发一条,`Parallel` 的全部下发;`deadline_ms` 已过的不下发
  - `report(&self, result: CapabilityResult, gui_instance: Option<&str>) -> bool`
  - `reap(&self, stale_after: Duration, min_age: Duration) -> usize`、`reap_active(&self, stale_after: Duration) -> usize`
  - `query(&self, project_id: i64, id: &str) -> Option<CapabilityResult>`、`cancel(&self, project_id: i64, id: &str) -> Option<CapabilityResult>`、`forget(&self, id: &str) -> bool`(返回是否已下发)
- 另提供 `pub async fn run_capability(bus: Arc<CapabilityBus>, request: CapabilityRequest) -> CapabilityResult`:等待到 `deadline_ms`;超时按 `forget` 的返回分类——已下发且 `mutating` ⇒ `UnknownAfterDispatch`,否则 `Timeout`;`enqueue` 的 `Err` 含 `still in flight` 且 `query` 有结果时返回运行中结果,否则 `InvalidParams`。

- [x] **Step 1: 写失败的测试。** `browser_v2_commands.rs` 的测试模块里有 18 个与协议无关的总线行为测试(见下表);**在 `capability_bus.rs` 里用同名测试逐个复刻**,断言同一结论,把请求类型换成 `CapabilityRequest`、错误类别换成 `CapabilityErrorClass`:
  `pending_for_an_unpolled_project_fails_promptly`、`closed_project_fails_as_project_unavailable_while_gui_is_alive`、`polled_project_is_not_reaped`、`serializes_per_project_and_rejects_duplicates`(用 `SerialPerProject` 的请求)、`reports_by_request_id_and_clears_the_active_slot`、`forget_returns_whether_the_request_was_dispatched`、`completed_results_are_idempotent_and_queryable`、`running_requests_are_queryable_and_cancellable`、`expired_requests_are_not_dispatched`、`active_request_of_a_dead_gui_fails_as_unknown_after_dispatch`、`active_request_of_a_polling_gui_is_not_reaped`、`reaped_active_request_is_not_redispatched`、`late_report_after_active_reap_is_rejected`、`report_from_a_replaced_gui_instance_is_rejected`、`new_instance_takeover_reaps_the_old_instances_active_request`、`legacy_client_without_instance_id_keeps_working`、`request_before_first_poll_is_not_reaped_within_startup_grace`;`completed_capture_results_survive_the_bus_intact` 改为 `completed_results_keep_their_json_value_intact`(`value` 里放一段大 JSON,取回逐字相等)。
  再补三个总线独有的:`parallel_capability_dispatches_every_pending_request`、`take_with_a_capability_filter_leaves_other_capabilities_queued`、`run_capability_classifies_timeouts_by_mutating_and_dispatch`(未下发 → `Timeout`;已下发且 `mutating=false` → `Timeout`;已下发且 `mutating=true` → `UnknownAfterDispatch`)。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现**——以 `BrowserV2Bus` 为底稿泛化,`SerialPerProject` 沿用"每项目一条在途",`Parallel` 的在途按请求 id 记。**不要削弱任何一条清扫/租约语义**;任何表达不了的地方先回到这里调整总线,不降低行为。
- [x] **Step 4: 运行确认通过:** `cargo test -p dozerd capability_bus`;同时 `cargo test -p dozerd browser_v2` 仍全绿(`BrowserV2Bus` 未动)。
- [x] **Step 5: 提交:** `feat(dozerd): add the generic CapabilityBus, a generalisation of the browser v2 rendezvous`

---

### Task 3: dozerd 接入新请求与清扫

**Files:**
- Modify: `crates/dozerd/src/server.rs`、`crates/dozerd/src/server_handlers.rs`
- Test: `crates/dozerd/tests/capability_bus_wire.rs`

**Interfaces:**
- Consumes: Task 1、2。
- Produces:
  - `serve()` 里构造 `Arc<CapabilityBus>`,并在现有 `BrowserV2Bus` 清扫循环旁**另起一个**同节奏(500ms)的循环:`reap(2s, 1.5s)`、`reap_active(2s)`,日志用 `dozer_core::log_warn!(LOG, …)`
  - `Request::TakePendingCapabilities` / `ReportCapabilityResult` 在 `server_handlers.rs` 处理(与旧预览的 take/report 同位置、同风格);`Request::RunCapability` 在 `server.rs` 里仿 `RunBrowserV2`:项目不存在 → 立即回 `ProjectUnavailable`("Project is not available");否则 `run_capability`,并在调用方连接中途断开时 `cancel` 释放槽位(沿用 `reader.peer_hung_up()` 的写法)
  - 新旧两个总线(`BrowserV2Bus`、`CapabilityBus`)共享同一个 `Stores`/信号量背压路径,不新增全局状态

- [x] **Step 1: 写失败的集成测试**(`capability_bus_wire.rs`,起真 `dozerd::server::serve`,用 `dozer-client` 的新方法扮演调用方与 GUI 提供方):
  - `a_provider_serves_a_capability_end_to_end`:调用方 `run_capability` 与提供方 `take_pending_capabilities` + `report_capability_result` 并发,调用方拿到 `Ok` 与 `value`。
  - `no_provider_gives_timeout_promptly`:无人轮询,调用方在 5 秒内收到 `Failed`,`class` 为 `ProviderUnavailable` 或 `Timeout`(启动宽限 3 秒内不算)。
  - `unknown_project_is_project_unavailable_at_once`。
  - `client_hangup_frees_the_slot`:调用方连接中途断开后,同项目的下一条 `SerialPerProject` 请求能被取到。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现。**
- [x] **Step 4: 运行确认通过:** `cargo test -p dozerd --test capability_bus_wire`。
- [x] **Step 5: 提交:** `feat(dozerd): serve RunCapability, TakePendingCapabilities and ReportCapabilityResult`

---

### Task 4: 旧预览线上请求改为总线适配层

**Files:**
- Modify: `crates/dozerd/src/preview_commands.rs`(删 `PreviewCommandBus` 结构体,改成适配函数)、`crates/dozerd/src/server.rs`(`RunPreviewCommand`、构造处)、`crates/dozerd/src/server_handlers.rs`(`TakePendingPreviewCommands`、`ReportPreviewCommandOutcome`、`schedule_post_edit_reveal` 的参数)
- Test: `crates/dozerd/src/preview_commands.rs`(单元)、`crates/dozerd/tests/capability_bus_wire.rs`

**Interfaces:**
- Consumes: Task 2 的 `CapabilityBus`;`PreviewCommand`、`PreviewCommandOutcome`(`dozer-model`)。
- Produces: 能力名常量 `pub const PREVIEW_CAPABILITY: &str = "preview_navigate";`;
  - `fn to_request(command: &PreviewCommand) -> CapabilityRequest`:`capability = PREVIEW_CAPABILITY`,`args` = 该 `PreviewCommand` 的 JSON(**约定:`preview_navigate` 的 args 就是 `PreviewCommand`**),`concurrency = Parallel`,`deadline_ms = now + PREVIEW_COMMAND_TIMEOUT_MS`,`mutating = matches!(action, Replace{..})`
  - `RunPreviewCommand` → `run_capability` → 转回 `PreviewCommandOutcome`:`Ok` 且 `value` 能解成 `PreviewCommandOutcome` → 原样;`Ok` 但解不出 → `InternalError { detail }`;`Failed` 且 `class == InvalidParams`,或 `status == Running`(重复 id:`run_capability` 对在途同 id 返回运行中结果) → `InternalError { detail: "重复的 request_id: …" }`(文案与旧行为一致);其余失败类别一律 `Timeout { request_id }`(旧枚举注释:"app 不在线 / 处理超时")
  - `TakePendingPreviewCommands { project_id }` → `bus.take(project_id, None, Some(PREVIEW_CAPABILITY))`,把每条的 `args` 解回 `PreviewCommand`(解不出的丢弃并 `log_warn!`)
  - `ReportPreviewCommandOutcome { outcome }` → `bus.report(CapabilityResult::ok(outcome.request_id(), json(outcome)), None)`
  - `schedule_post_edit_reveal` 改为接收 `Arc<CapabilityBus>`,用 `to_request` 入队两条尽力而为命令(不等待)。

- [x] **Step 1: 写失败的测试**
  - 把 `preview_commands.rs` 里旧的 5 个单元测试**迁成对适配函数的断言,保持原结论**:`enqueue_take_and_report_round_trip`、`queues_are_per_project`、`forget_removes_waiter_and_queued_command`(超时后命令不会再被取到)、`report_without_waiter_is_false`、`duplicate_request_id_is_rejected`。
  - `capability_bus_wire.rs`:
    - `a_legacy_provider_serves_a_capability_request`(Review Focus 1):调用方走**新**的 `run_capability("preview_navigate", args=PreviewCommand)`,提供方走**旧**的 `take_pending_preview_commands` + `report_preview_command_outcome`,调用方拿到的 `value` 解出同一个 `PreviewCommandOutcome`。
    - `a_new_provider_serves_a_legacy_run_preview_command`:反向——调用方走旧 `run_preview_command`,提供方走新 take/report,旧调用方拿到 `Accepted`。
    - `legacy_run_without_a_provider_times_out_in_the_old_shape`(Review Focus 2):旧 `run_preview_command` 无提供方 → 约 2 秒内回 `PreviewCommandOutcome::Timeout`。
    - `legacy_duplicate_request_id_is_an_internal_error`(Review Focus 3)。
    - `post_edit_reveal_commands_reach_a_provider_and_leave_no_waiter`(Review Focus 5):对一个已登记项目调 `apply_precise_edit` 成功后,提供方在 1 秒内取到 `Select` 与 `Highlight` 两条;提供方回报后总线里无残留 waiter(`query` 查不到在途)。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现。**
- [x] **Step 4: 运行确认通过:** `cargo test -p dozerd`(全量,约 560 个,不得少);`dozer-mcp` 里 `file_mutation_tools` 仍通过。
- [x] **Step 5: 提交:** `refactor(dozerd): serve the legacy preview-command requests through the CapabilityBus`

---

### Task 5: GUI 的能力轮询与处理器表

**Files:**
- Create: `crates/dozer-app/src/capability_gui.rs`
- Modify: `crates/dozer-app/src/workspace/state.rs`(轮询)、`crates/dozer-app/src/app/message.rs` 与 `app/update/preview_webview_events.rs`(消息与处理)、`crates/dozer-app/src/main.rs`(或对应 `mod` 声明处)

**Interfaces:**
- Consumes: Task 1 的 `Client` 新方法;既有 `Workspace::apply_preview_command`、`gui_instance_id()`。
- Produces:
  - `pub const HANDLED: &[&str] = &["preview_navigate"];` 与 `pub const PENDING_MIGRATION: &[&str]` = 注册表里其余全部 `Gui` 工具名(29 个 `browser_*`,P4 逐步清空)
  - 轮询:在 `workspace/state.rs` 现有轮询里,对**每个已打开项目**(同 browser v2 的 `polled` 列表)调 `take_pending_capabilities(id, Some(gui_instance_id()))`,有结果就发 `Message::CapabilityRequestsFetched(i64, Vec<CapabilityRequest>)`;**删除**原来只对可见项目的旧预览轮询(`take_pending_preview_commands` 一段),旧请求保持给 Digger 用
  - 分发:`preview_navigate` → 把 `args` 解成 `PreviewCommand`,走 `with_project(project_id, …)` 里的 `apply_preview_command`,把 `PreviewCommandOutcome` 装进 `CapabilityResult::ok` 用 `report_capability_result(…, Some(gui_instance_id()))` 回报;**项目未载入(Stub)** 时回 `PreviewCommandOutcome::NotFound { detail: "项目尚未载入" }`;`args` 解不出回 `CapabilityResult::failed(.., InvalidParams, ..)`;不认识的能力名回 `failed(.., Internal, "unsupported capability")` ——不静默丢弃。

- [x] **Step 1: 写失败的测试**
  - `capability_gui.rs` 单元:`preview_navigate_args_that_are_not_a_preview_command_report_invalid_params`;`unknown_capability_reports_internal_not_silence`;`a_stub_project_reports_not_found`(Review Focus 6,沿用 `workspace/state.rs` 里现有的 Stub/`with_project` 测试夹具)。
  - **声明与处理器一致性(spec §9):** `every_gui_declaration_has_a_handler_or_is_pending_migration`——`dozer_mcp::registry::DECLS` 里所有 `ExecLocation::Gui` 的名字,必须各自恰好属于 `HANDLED` 或 `PENDING_MIGRATION` 之一;两个常量不相交;`HANDLED` 里的名字都确实在注册表里(`dozer-app` 已依赖 `dozer-mcp`,无需新增依赖)。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现。**
- [x] **Step 4: 运行确认通过:** `cargo test -p dozer-app`(默认 feature);`cargo clippy -p dozer-app --all-targets`。涉及 `window_events.rs` 的消息路由时按 CLAUDE.md 再带一遍 `--features cef-browser`:`cargo test -p dozer-app --features cef-browser`、`cargo clippy -p dozer-app --features cef-browser --all-targets`。
- [x] **Step 5: 提交:** `feat(app): poll the CapabilityBus for every open project and serve preview_navigate from a handler table`

---

### Task 6: `preview_navigate` 改走 `RunCapability`、文档、验收

**Files:**
- Modify: `crates/dozer-mcp/src/server.rs`(`preview_navigate` 约 `server.rs:2291`)、`crates/dozer-mcp/src/registry.rs`(`preview_navigate` 的 `GuiExec`)、`docs/releases/unreleased.md`、spec §5/§8/§10、本计划末尾"执行结果"
- Test: `crates/dozer-mcp/tests/preview_navigate_capability.rs`

**Interfaces:**
- Consumes: Task 1 的 `Client::run_capability`;`preview_commands::PREVIEW_CAPABILITY` 的值 `"preview_navigate"`(MCP 端直接写字面量,不依赖 `dozerd`)。
- Produces: `preview_navigate` 组装 `CapabilityRequest { capability: "preview_navigate", args: <PreviewCommand JSON,与今天组装的完全相同>, concurrency: Parallel, mutating: false, deadline_ms: now + PREVIEW_COMMAND_TIMEOUT_MS, .. }`;回包:`Ok` → `value` 原样作为 `structured` 内容;`Failed` 且类别为 `ProviderUnavailable`/`ProjectUnavailable`/`Timeout`/`UnknownAfterDispatch`/`Cancelled` → `{"status":"timeout","request_id":…}`(旧形状);`InvalidParams`/`Internal` → `McpError::internal_error`。注册表该条改为 `Concurrency::Parallel`、`timeout_ms = PREVIEW_COMMAND_TIMEOUT_MS`(元数据与实际一致;`registry` 测试里若钉了旧值要同步改)。

- [x] **Step 1: 写失败的测试**(真 dozerd,沿用 `project_by_cwd.rs` 的 `start_daemon`):
  - `preview_navigate_reaches_a_new_style_provider`:提供方走新 take/report,MCP 工具回包 JSON 等于提供方回报的 `PreviewCommandOutcome`。
  - `preview_navigate_reaches_a_legacy_provider`(Review Focus 1,模拟 Digger):提供方走旧 `take_pending_preview_commands`/`report_preview_command_outcome`,MCP 工具回包相同。
  - `preview_navigate_without_a_provider_returns_the_old_timeout_shape`(Review Focus 2):无提供方,回包 `status == "timeout"` 且带 `request_id`,总耗时 < 5 秒。
  - `a_provider_that_vanishes_after_dispatch_does_not_get_replayed`(Review Focus 4):提供方取走后不回报也不再轮询 → 工具回 `timeout` 形状;之后另一个提供方轮询**取不到**该命令。
  - `tools_list_is_unchanged`:`tests/fixtures/tools_list_golden.json` 对应既有测试仍通过(不改 fixture)。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现。**
- [x] **Step 4: 全量验证**(在干净快照里,不要在开发目录里想当然):`cargo test -p dozer-model -p dozer-core -p dozer-client -p dozerd -p dozer-mcp -p dozer-app`、`cargo clippy --all-targets`(涉及 `dozer-app` 再带 `--features cef-browser`)、`cargo fmt --check`、`scripts/check-host-deps.sh`、`scripts/check-log-scope.sh`;`git diff main...HEAD --stat` 中 `tests/fixtures/*` 不应出现,`dozer-core` 的改动只能是追加变体与重导出。
- [x] **Step 5: Digger 只读核对:** 在 `../digger` 里 `grep` 对 `dozer_core::protocol::{Request,Reply}` 的穷尽 `match`(没有 `_` 兜底的),把结果记进"执行结果";**不修改 `../digger`**。
- [x] **Step 6: 真实验收(手动,记录结果)** 用 `cargo run -p dozer-app --bin dozer --features cef-browser` 起 GUI,打开两个项目 A、B,屏幕上显示 A:
  1. 在 A 的目录里的 agent 调 `preview_navigate` 到某文件某行 → 预览滚动并选中,回包 `accepted`;
  2. 对 B(已打开但不在屏幕上)调 `preview_navigate` → 回包有结果(不再是等满 2 秒的 `timeout`),切到 B 能看到已定位;
  3. 退出 GUI 后再调 → 约 2 秒内 `timeout` 形状;
  4. `apply_precise_edit` 改一个已在预览里打开的文件 → 预览里出现选中 + 短暂高亮。
  结果写进本文件末尾"执行结果"。
- [x] **Step 7: 提交:** `feat(mcp): route preview_navigate through RunCapability`;文档(发布说明含"新增 `Request::RunCapability` 等三个变体和两个 `Reply` 变体,Digger 重钉 libs tag 前核对穷尽 `match`"与偏离 4/5 的用户可见变化)单独一个提交。

---

## 明确不在 P3 里

- `BrowserV2Bus` 与 29 个 `browser_*` 的迁移、`QueryCapability` / `CancelCapability` 线上请求、`unknown_after_dispatch` 以外的新错误形状暴露给 MCP(P4)。
- GUI 启动时向 dozerd 注册能力清单与租约广播(C 类工具按 O1 始终列出,处理器表是编译期的;一致性靠 Task 5 的测试,不靠运行时注册)。
- Digger 侧改成新请求(Digger 继续用旧请求,由它自己择期迁移)。
- 审批流程、`git_log` 与 `params_schema`(P5)。

## 执行结果

分支 `feat/capability-p3`(计划提交先 `git rebase main`,基于 `54034d59`)。逐任务提交:

| 任务 | 提交 | 结果 |
|---|---|---|
| 1 线上类型与请求 | `3e687b38` | `dozer-model` 新增 `capability.rs`(3 个单测);`dozer-core` 只追加 3 个 `Request` / 2 个 `Reply` 变体与重导出;`dozer-client` 3 个方法。`cargo test -p dozer-core --test model_golden` 14 passed(既有 11 个逐字未动 + 3 个新增);`PROTOCOL_VERSION` 未变;`check-host-deps.sh` ok |
| 2 `CapabilityBus` | `766f6fae` | `capability_bus.rs` 21 个单测:复刻 `BrowserV2Bus` 的 18 个同名结论 + `parallel_capability_dispatches_every_pending_request`、`take_with_a_capability_filter_leaves_other_capabilities_queued`、`run_capability_classifies_timeouts_by_mutating_and_dispatch`;`cargo test -p dozerd browser_v2` 18 passed(`BrowserV2Bus` 未动) |
| 3 dozerd 接入 | `35748cd9` | `serve()` 起 500ms 清扫循环(`reap(2s,1.5s)` + `reap_active(2s)`);`RunCapability` 在 `server.rs`(未知项目立即 `ProjectUnavailable`、调用方挂断即 `cancel`),take/report 在 `server_handlers.rs`;`tests/capability_bus_wire.rs` 4 个用例 |
| 4 旧预览请求适配层 | `9e32d50e` | `PreviewCommandBus` 删除;`preview_commands.rs` 变为适配层(`to_request`/`take`/`report`/`run`/`enqueue_without_waiting`),8 个单测保持旧结论;`capability_bus_wire.rs` 增至 9 个(旧提供方/旧调用方互换、旧形状超时、重复 id、`schedule_post_edit_reveal` 不残留在途 waiter);`cargo test -p dozerd` 585 passed(原 564 + 21) |
| 5 GUI 轮询与处理器表 | `25f7ee41` | 新 `capability_gui.rs`(`HANDLED`/`PENDING_MIGRATION`/纯 `plan` + `App::capability_requests_fetched`),5 个单测(含 spec §9 声明-处理器一致性);`workspace/state.rs` 对**每个已打开项目**轮询 `take_pending_capabilities`,删除旧的仅可见项目预览轮询;Stub 项目回 `PreviewCommandOutcome::NotFound{detail:"项目尚未载入"}`;`cargo test -p dozer-app` 1163 passed / 2 ignored |
| 6 `preview_navigate` 改走 `RunCapability` | `aff1b844` | MCP 工具组装 `CapabilityRequest`(args 与今天逐字相同)、失败类别收敛回旧 `timeout` 形状、`InvalidParams`/`Internal` 走 `McpError`;注册表 `preview_navigate` 的 `concurrency` 改为 `Parallel`;`tests/preview_navigate_capability.rs` 5 个用例(新/旧提供方、无提供方、下发后失联不重放、tools/list 逐字不变);`cargo test -p dozer-mcp` 172 passed |
| 文档 | (本提交) | `unreleased.md` 写明新增 5 个线上变体(Digger 需核对穷尽 `match`)、`preview_navigate` 的超时与后台项目行为;spec §5/§8/§10 O4/O5 更新 |

收尾门禁:`cargo test -p dozer-model -p dozer-core -p dozer-client -p dozerd -p dozer-mcp -p dozer-app` **2233 passed / 0 failed / 5 ignored**;`cargo test -p dozer-app --features cef-browser` **1256 passed / 0 failed**;`cargo clippy --all-targets` 与 `cargo clippy -p dozer-app --features cef-browser --all-targets` 无 warning;`cargo fmt --check` 通过;`scripts/check-host-deps.sh` ok(11 个业务 crate);`scripts/check-log-scope.sh` ok。`git diff main...HEAD --stat` 里没有 `tests/fixtures/*`;`dozer-core` 的改动只有 `protocol.rs` 的追加变体/重导出与 `model_golden.rs` 的新增测试。

**Task 6 Step 5 Digger 只读核对(未修改 `../digger`)**:`rg 'decode_line::<(Request|Reply)>' ../digger` 命中 5 处(`crates/desktop/src/daemon.rs` 两处、`adapters/todo.rs`、`adapters/preview_bridge.rs`、`digger-mcp/tests/todo_roundtrip.rs`),**每处都有 `_` / `other` 兜底分支**,新增变体不会让 Digger 编译失败。Digger 的 `PreviewBridge` 继续用旧的三条预览请求,本期保持可用(适配层专门有新旧互换测试)。

**Task 6 Step 6 真实验收**:本环境无法执行"起 GUI、打开两个项目、人工观察预览滚动/高亮"这一步,未做 GUI 层手工验收。等价路径由真实 `dozerd` 进程覆盖:`capability_bus_wire.rs`(9 个,含新旧提供方互换、hangup 释放槽位、post-edit reveal)与 `preview_navigate_capability.rs`(5 个,含无提供方的旧 `timeout` 形状、提供方消失不重放)都走真实 UDS;GUI 侧的分发规则由 `capability_gui.rs` 的纯函数单测与 Stub 用例钉住。建议合并前在真机上补一遍计划里的四步(GUI 打开 A/B、对 B 导航、退出后超时、`apply_precise_edit` 高亮)。

**观察到的一处行为修正**:`CapabilityBus::report` 在"waiter 还在但接收端已被丢弃"时返回 `true`(终态仍写入缓存)。这是 `schedule_post_edit_reveal` 的 fire-and-forget 所需——旧 `PreviewCommandBus` 在这种情况下 `send` 失败返回 `false`,但旧处理器不计较返回值;新总线的 `ReportCapabilityResult` 会把它当提供方错误,因此这里按"waiter 存在即未被放弃"判定成功。

**审阅后修复:等待名额泄漏。** 不等结果的请求(`schedule_post_edit_reveal` 的两条)在项目仍被轮询时,"过期未下发"和"已下发永不回报"两种都没有任何清扫能移除,会永久占用 32 个 waiter 名额,占满后 `preview_navigate` 全部失败直到重启 `dozerd`。现在 `reap` 会移除"超过 deadline 1 秒且无人等待"的请求(仍在等待的调用方不受影响),`capability_bus.rs` 增加 3 个单测。

**真实验收(2026-12-12,审阅时补做;隔离的 `DOZER_STATE_DIR` + 临时 `HOME`,默认 feature,两个临时项目):**

| 步骤 | 结果 |
|---|---|
| 1 当前项目 `preview_navigate` | 通过:`accepted`,滚到第 301 行并选中 301–302 |
| 2 后台项目 | **部分**:已打开但从未载入的项目返回 `not_found`("项目尚未载入");"载入过、现在不在屏幕上"的情形未测(需要人工点页签) |
| 3 退出 GUI 后 | 通过:两次均为 `timeout` 形状,1.67s / 1.96s |
| 4 `apply_precise_edit` 后选中+高亮 | **不通过**:文件已改,预览未定位。该工具用相对路径(绝对路径返回 `path_out_of_bounds`),`schedule_post_edit_reveal` 原样带相对路径,GUI 按完整路径匹配页签,匹配不到(同一页签用相对路径调 `preview_navigate` 返回 `not_found`)。`main` 上这两处代码相同,不是本分支引入 |

另:非 git 临时目录里,文件在磁盘上改动后预览未自动重载(页签无未保存改动);原因未查,本分支未改监听与重载代码。

**复验(同日,修复 `bd53b80b` 之后):**

- 步骤 4:**定位通过**(滚到被改行,选中并高亮)。但预览文字仍是旧内容——磁盘改动后预览没有重载(git 仓库、页签无未保存改动),原因未查,本分支未改重载代码。
- 步骤 2:**不通过**。projB 载入过、切回 projA 后对 projB 调用:回包 `accepted`,切到 projB 后停在第 1 行,命令丢失。对照:projB 可见时同一命令生效。推断(据代码,未插桩验证):切项目时 webview 重建,`take_host_scripts` 只要句柄存在就下发脚本,页面尚未就绪,命令被丢弃。P3 之前后台项目不轮询,调用方得到 `timeout`;现在得到 `accepted` 却没有效果,偏离 4 的说法与发布说明目前不成立。

**最终结果(同日):** 四步通过。

- 步骤 2 的修复(`d1c03cf6`):导航类命令等页面装入正文(`document_loaded` / `window_applied`)才下发,页面销毁时由 GUI 调 `forget_editor_hosts` 清标志。真机复验:后台的 projB 切过去后停在第 301–302 行并选中。
- `d1c03cf6` 另加的"重读磁盘后等下一次装入"造成回归(导航永久扣住),已由 `35439dab` 去掉;复验:编辑后选区到第 102 行,随后导航到 40–41 行生效(以 `get_preview_context` 的页面选区为准)。

**遗留(早于本分支):** 页面端 `web/editor/src/protocol.ts` 的 `decodeCommand` 没有 `reload_document` 分支,CodeMirror 预览在磁盘改动后从不重读,所以编辑后定位到的位置正确、文字仍旧。修它时要一并恢复"重读后等装入"的门槛,否则编辑后的选中会被重读冲掉。
**未验证:** 窗口化大文件在切项目后的导航;表格单元格定位(`RevealCell`,MCP 不会发)。

