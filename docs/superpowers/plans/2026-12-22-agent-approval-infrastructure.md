# Agent 审批基础设施 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**分支:** 独立分支 `feature/agent-approval`,在 worktree 里做,审阅后再合并 main(不要直接在 main 上开发)。

**Goal:** 让标成 `NeedsApproval` 的 GUI 能力在执行前由面板判断「放行 / 询问」,询问则弹原生确认框,批准、拒绝、超时都回给 agent 明确的结果。

**Architecture:** 审批发生在 GUI 内、执行前(spec §4 方案 A):`capability_gui.rs` 收到请求后先查「审批注册表」,面板的 `decide` 返回 `Auto`/`Ask`/`Fail`;`Ask` 进入 `App` 持有的 `ApprovalQueue`,由新的独立原生窗口 `approval_overlay` 展示,用户选择后再恢复执行或回报失败。队列与映射是纯逻辑,放在 `dozer-app/src/approval.rs`,不依赖 `App`,可以单测。基础设施只管机制,不含任何具体策略。

**Tech Stack:** Rust、iced 0.14、winit 独立子窗口(同 `platform/confirm_overlay.rs`)、`dozer-model`/`dozerd` 现有的 `CapabilityBus`。

**Spec:** `docs/superpowers/specs/2026-12-22-agent-approval-design.md`(后继:`2026-12-22-ssh-agent-tools-design.md`,不在本计划范围)。

## Global Constraints

- 线上形状只追加:`CapabilityErrorClass` 追加 `Denied`、`ApprovalTimeout`;`CapabilityRequest` 追加可选 `actor`。Digger 若对该枚举写了穷尽 `match`,重钉新 libs tag 时要补分支——**在 Task 1 的提交说明里写明这条提醒**。
- 不改 byteui;确认框先在 `dozer-app` 内用 byteui 现有 token 与组件搭建。
- 字体:确认框里所有文本(含命令全文)用系统默认字体,不用 JetBrains Mono。
- 日志走 `dozer_core::log_*!`,来源 `dozer_core::scope!(LOG, module, "approval")`;**不记 `detail` 全文**,只记 capability / panel / outcome / 耗时。
- 不得复用 Toast 窗口(Toast 点击穿透、不聚焦);确认框是需要点击的独立窗口。
- 审批等待上限 5 分钟(常量 `APPROVAL_TIMEOUT`),agent 不可调整。
- 默认就是 `Ask`;**不存在任何默认自动放行**。Esc = 拒绝,没有默认聚焦「批准」的按钮,回车不触发批准。
- 展示前必须把控制字符与双向文本控制符替换成可见占位。
- 给 agent 的结果文案固定:拒绝 =「用户拒绝了这次操作」,超时 =「超过 5 分钟无人审批,已按拒绝处理」。
- 所有界面文案走 i18n(`crates/dozer-app/locales/host/{en,zh-CN}.json`,key 前缀 `approval.`,经 `crate::i18n::host_text_args` 取);打包前 `scripts/check-i18n.sh` 必须过。

## Review Focus

- 同一 `request_id` 被总线重复投递(重复 take):不得产生两个确认框,第二次入队被忽略。→ Task 2
- 用户点击与超时落在同一时刻:先到者生效,后到者返回 `None`,不得对同一请求回报两次。→ Task 2
- 命令全文含 ESC 序列、换行、超长内容、RTL 覆盖符:确认框里看到的必须是可见占位而不是被终端解释的效果。→ Task 2、Task 3
- 批准之后项目已被关闭(`Stub`/未载入):不 panic,按现有 `project_loaded` 口径回报,不弹第二个框。→ Task 4
- 审批期间 agent 取消或总线超时:确认框消失、队列里的条目摘掉,用户不会批准一个已无人等待的操作。→ Task 2、Task 4

---

### Task 1: 线上类型追加(错误类别 + 请求归属)

**Files:**
- Modify: `crates/dozer-model/src/capability.rs`(枚举变体、`CapabilityRequest.actor`、内联测试)
- Modify(每处结构体字面量补 `actor: None`,由编译器逐个指出):`crates/dozer-mcp/src/git_log_tools.rs`、`crates/dozer-mcp/src/server.rs`、`crates/dozer-core/src/browser_capability.rs`、`crates/dozerd/src/preview_commands.rs`、`crates/dozerd/src/capability_bus.rs`(测试)、`crates/dozerd/tests/capability_bus_wire.rs`、`crates/dozer-client/src/lib.rs`(测试)、`crates/dozer-app/src/capability_gui.rs`(测试)、`crates/dozer-core/tests/model_golden.rs`
- Test: `crates/dozer-model/src/capability.rs`、`crates/dozer-core/tests/model_golden.rs`

**Interfaces:**
- Produces: `CapabilityErrorClass::Denied`、`CapabilityErrorClass::ApprovalTimeout`(serde `snake_case`,即 `"denied"`、`"approval_timeout"`);`CapabilityRequest.actor: Option<String>`(`#[serde(default, skip_serializing_if = "Option::is_none")]`)。

- [ ] **Step 1: 写失败的测试** 在 `dozer-model` 内联测试里:`error_class_new_variants_use_snake_case`(断言序列化为 `"denied"` / `"approval_timeout"` 并可反序列化回来);`request_without_actor_still_deserializes`(旧形状 JSON 缺 `actor` 能解析且为 `None`);`request_with_no_actor_does_not_emit_the_field`(`None` 时序列化结果里没有 `actor` 键)。
- [ ] **Step 2: 运行确认失败**:`cargo test -p dozer-model capability` → 编译失败(变体/字段不存在)。
- [ ] **Step 3: 实现** 追加两个变体与 `actor` 字段;按编译器报错给每个结构体字面量补 `actor: None`;对 `CapabilityErrorClass` 的穷尽 `match`(`dozer-core/src/browser_capability.rs` 约 220 行、`dozer-mcp/src/server.rs` 约 2002 行等)补分支:`Denied`/`ApprovalTimeout` 在浏览器映射里归入「失败且未执行」的既有分类,在预览映射里走 `_`/失败分支;`model_golden.rs` 的夹具不应变化(`actor` 为 `None` 不序列化)——若夹具变了说明 `skip_serializing_if` 漏了。
- [ ] **Step 4: 运行确认通过**:`cargo test -p dozer-model -p dozer-core -p dozerd -p dozer-client -p dozer-mcp`,`cargo build`(全 workspace)。Expected: 全绿。
- [ ] **Step 5: 提交**:`feat(capability): add Denied/ApprovalTimeout error classes and an optional request actor`,正文写明 Digger 穷尽 `match` 提醒。

### Task 2: `approval.rs` 纯逻辑核心

**Files:**
- Create: `crates/dozer-app/src/approval.rs`(在 `crates/dozer-app/src/main.rs` 的 `mod` 清单里登记,与 `capability_gui` 同级)
- Test: 同文件内联 `#[cfg(test)]`

**Interfaces:**
- Produces(均 `pub(crate)`):
  - `type ApprovalId = u64;`、`const APPROVAL_TIMEOUT: Duration = Duration::from_secs(300);`
  - `struct ApprovalSummary { title: String, fields: Vec<(String, String)>, detail: Option<String> }`
  - `struct RememberOffer { label: String, on_remember: crate::app::Message }`
  - `struct ApprovalAsk { panel: &'static str, summary: ApprovalSummary, remember: Option<RememberOffer> }`
  - `enum Decision { Auto, Ask(Box<ApprovalAsk>), Fail(CapabilityErrorClass, String) }`
  - `struct GateContext<'a> { request: &'a CapabilityRequest, workspace: Option<&'a crate::workspace::Workspace> }`
  - `struct Gate { capability: &'static str, decide: fn(&GateContext<'_>) -> Decision }`;`const GATES: &[Gate] = &[];`;`fn gate_for(capability: &str) -> Option<&'static Gate>`
  - `enum ApprovalChoice { Approve, ApproveAndRemember, Deny }`
  - `enum ApprovalOutcome { Approved { remember: bool }, Denied, TimedOut, Cancelled }`
  - `struct PendingApproval { id, project_id: i64, request: CapabilityRequest, ask: ApprovalAsk, expires_at: Instant, last_reconciled: Instant }`
  - `struct Resolved { pending: PendingApproval, outcome: ApprovalOutcome }`
  - `struct ApprovalQueue`,`Default`:
    `enqueue(&mut self, now: Instant, project_id: i64, request: CapabilityRequest, ask: ApprovalAsk) -> Option<ApprovalId>`(同 `request_id` 已在队列返回 `None`);
    `front(&self) -> Option<&PendingApproval>`;`len(&self) -> usize`;`behind_front(&self) -> usize`;
    `resolve(&mut self, now: Instant, now_ms: u64, id: ApprovalId, choice: ApprovalChoice) -> Option<Resolved>`(**条目已失效时点击不得变成批准**:`expires_at <= now` → outcome `TimedOut`;请求自身 `deadline_ms <= now_ms` → `Cancelled`;两者都过期时 `Cancelled` 优先,与 `expire` 一致;条目照常移出队列);
    `cancel(&mut self, id: ApprovalId) -> Option<Resolved>`(outcome `Cancelled`);
    `expire(&mut self, now: Instant, now_ms: u64) -> Vec<Resolved>`(审批到期 → `TimedOut`;请求自身 `deadline_ms <= now_ms` → `Cancelled`);
    `due_for_reconcile(&mut self, now: Instant) -> Vec<(ApprovalId, i64, String)>`(距上次对账 ≥ `RECONCILE_EVERY = 2s` 的条目,返回后更新时间戳);
    `next_wake(&self, now: Instant) -> Option<Duration>`。
  - `enum Next { Execute, Report(CapabilityResult), Drop }`;`fn next_step(request_id: &str, outcome: &ApprovalOutcome) -> Next`
  - `fn sanitize_detail(text: &str) -> String`

- [ ] **Step 1: 写失败的测试**(全在 `approval.rs` 内联,测试名即行为):
  `enqueue_assigns_increasing_ids_and_front_is_oldest`;`enqueue_same_request_id_twice_is_ignored`(Review Focus 1);`behind_front_counts_the_rest`;`resolve_approve_removes_and_reports_approved_without_remember`;`resolve_approve_and_remember_sets_remember_true`;`resolve_unknown_id_returns_none`;`resolve_after_expire_returns_none`(Review Focus 2);`resolve_after_the_window_lapsed_reports_timed_out_not_approved`;`resolve_after_the_request_deadline_reports_cancelled_not_approved`;`resolve_when_both_lapsed_reports_cancelled`;`expire_marks_timed_out_after_approval_timeout`;`expire_cancels_when_request_deadline_passed`;`cancel_removes_the_entry`;`due_for_reconcile_throttles_to_every_two_seconds`;`next_wake_is_the_nearest_expiry_or_reconcile`;
  `next_step_maps_outcomes`:`Approved` → `Next::Execute`;`Denied` → `Report` 且 `result.error.class == Denied`、消息 `用户拒绝了这次操作`;`TimedOut` → `Report`、`ApprovalTimeout`、消息 `超过 5 分钟无人审批,已按拒绝处理`;`Cancelled` → `Next::Drop`;
  `sanitize_detail_replaces_controls_and_bidi`:断言 `"echo \u{1b}[31mhi"` → `"echo \\x1b[31mhi"`,`"a\nb\tc"` 原样保留换行与制表,`"\u{202e}evil"` → `"\\u{202e}evil"`,`"\u{7f}"` → `"\\x7f"`,`"\u{85}"` → `"\\u{85}"`(Review Focus 3)。
- [ ] **Step 2: 运行确认失败**:`cargo test -p dozer-app approval::` → 模块不存在。
- [ ] **Step 3: 实现** 上述类型与函数。队列用 `VecDeque<PendingApproval>` + 自增 id;`expires_at = now + APPROVAL_TIMEOUT`;`sanitize_detail` 规则:`char::is_control()` 且不是 `\n`/`\t` 的字符,码点 < 0x100 写成 `\x{:02x}`,否则 `\u{...}`;U+202A–U+202E、U+2066–U+2069 一律写成 `\u{...}`。
- [ ] **Step 4: 运行确认通过**:`cargo test -p dozer-app approval::` + `cargo clippy -p dozer-app --all-targets`。
- [ ] **Step 5: 提交**:`feat(approval): add the approval queue, outcome mapping and detail sanitiser`

### Task 3: 确认框窗口与文案

**Files:**
- Create: `crates/dozer-app/src/platform/approval_overlay.rs`
- Modify: `crates/dozer-app/src/platform/mod.rs`(登记模块)、`crates/dozer-app/src/platform/window_events.rs`(`OverlayKind::Approval`;`Ready` 里加 `approval_overlay: Option<ApprovalOverlay>`;`close_other_overlays`、初始化、销毁、`about_to_wait` 的 `sync_approval_overlay`、窗口事件分发各接一处——**照着 `confirm_overlay` 在该文件里的每一处引用逐个镜像**,约在 321、1505、1534、1962、3760、3798、3849、3931、4025、4139、4334 行附近)、`crates/dozer-app/src/platform/window_events/overlay_windows.rs`(`try_approval_overlay`,镜像 `try_confirm_overlay`)、`crates/dozer-app/src/app/message.rs`(`ApprovalDecide(ApprovalId, ApprovalChoice)`、`ApprovalGone(ApprovalId)`)、`crates/dozer-app/src/app/app.rs`(`App.approvals: ApprovalQueue`,在 `App` 结构体(约 226 行)加字段并在构造处初始化——`desired_approval` 要读它,所以放在本任务而不是 Task 4)、`crates/dozer-app/src/app/update.rs` 或 `update/` 下合适的文件(`Message` 的 `match` 若是穷尽的,补两个最小分支:`ApprovalDecide` → `self.approvals.resolve(Instant::now(), now_ms(), id, choice)` 并写日志,`ApprovalGone` → `self.approvals.cancel(id)`;Task 4 把它们替换成真正的恢复/回报逻辑)
- Modify: `crates/dozer-app/locales/host/en.json`、`zh-CN.json`
- Test: `approval_overlay.rs` 内联测试

**Interfaces:**
- Consumes: Task 2 的 `PendingApproval`、`ApprovalChoice`、`sanitize_detail`、`ApprovalQueue::{front, behind_front}`。
- Produces: `pub(crate) struct ApprovalViewSpec { id: ApprovalId, title: String, fields: Vec<(String, String)>, detail: Option<String>, waiting: usize, remember_label: Option<String>, agent: Option<String> }`;`pub(crate) fn view_spec(pending: &PendingApproval, behind: usize, locale: &str) -> ApprovalViewSpec`(`detail` 已 `sanitize_detail`);`pub(crate) fn desired_approval(app: &App) -> Option<ApprovalViewSpec>`;`ApprovalOverlay::{open, redraw, handle_input}`(签名同 `ConfirmOverlay`,`handle_input` 返回 `Vec<Message>`)。
- i18n key(en/zh-CN 成对):`approval.approve` 批准一次、`approval.deny` 拒绝、`approval.waiting` 还有 {n} 个待处理、`approval.from_agent` 发起方:{agent}、`approval.detail_title` 详情。

- [ ] **Step 1: 写失败的测试**:`view_spec_sanitises_detail_and_counts_waiting`(含 ESC 的 detail 在 spec 里已被替换;`waiting == behind`);`view_spec_carries_remember_label_only_when_offered`;`escape_maps_to_deny`(`handle_input` 对 Esc 返回 `[Message::ApprovalDecide(id, ApprovalChoice::Deny)]`;若该宿主的窗口事件难以在测试里构造,把「Esc → 消息」抽成纯函数 `escape_message(id) -> Message` 再测);`focus_loss_does_not_decide`(失焦路径**不**产生 `ApprovalDecide`,见下)。
- [ ] **Step 2: 运行确认失败**:`cargo test -p dozer-app approval_overlay` → 模块不存在。
- [ ] **Step 3: 实现** 三个按钮(批准一次、拒绝、可选的「批准并…」,后者文案取自 `remember_label`);**没有任何按钮拿默认焦点,回车不批准**;`detail` 区域系统默认字体、可滚动、不截断;标题行显示 `approval.waiting`(`waiting > 0` 时);**失焦不拒绝**(这是本计划新定的行为:用户可能要先去看一眼终端再决定;因此不要把该宿主挂到「失焦即关闭」的 `FocusClosable` 路径上,Esc 与原生关闭按钮 = 拒绝)。宿主窗口的创建/GPU/输入派发完全沿用 `confirm_overlay.rs` 的做法。
- [ ] **Step 4: 运行确认通过**:`cargo test -p dozer-app approval_overlay`;`cargo build -p dozer-app`;`bash scripts/check-i18n.sh`。
- [ ] **Step 5: 提交**:`feat(approval): add the native approval dialog window`

### Task 4: 接入 `capability_gui` 与 `App`

**Files:**
- Modify: `crates/dozer-app/src/capability_gui.rs`(拆出单条请求的执行函数;接入门禁与恢复路径)、`crates/dozer-app/src/app/app.rs`(`App.approvals` 字段已在 Task 3 加好;本任务加 `next_approval_wake`、`advance_approvals`,镜像 `next_toast_wake`/`advance_toasts`,并在 `crates/dozer-app/src/platform/window_events.rs` 里调用它们的同一处——`advance_toasts` 约 3425 行、`next_toast_wake` 约 3468 行——补上对应调用)、`crates/dozer-app/src/app/update.rs` 或 `update/` 下合适的文件(处理 `Message::ApprovalDecide`、`Message::ApprovalGone`)(`Message::ApprovalDecide`/`ApprovalGone` 已在 Task 3 加好,本任务把它们的最小分支替换成真正的逻辑)
- Test: `capability_gui.rs` 与 `approval.rs` 的内联测试

**Interfaces:**
- Consumes: Task 2/3 全部。
- Produces: `fn gate_decision(request: &CapabilityRequest, workspace: Option<&Workspace>) -> Option<Decision>`(查 `gate_for`,无门禁返回 `None`);`App::run_capability_request(&mut self, io: &ShellIo, project_id: i64, request: CapabilityRequest, browser: &mut Vec<BrowserRequestV2>) -> Option<CapabilityResult>`(从 `capability_requests_fetched` 循环体拆出,行为不变);`App::approval_resolved(&mut self, resolved: Resolved)`。

- [ ] **Step 1: 写失败的测试**:
  `gate_decision_is_none_for_ungated_capabilities`;
  `gate_decision_uses_the_registered_gate`(用测试专用的 `Gate { capability: "test_gated", decide: ... }` 构造 `&[Gate]` 版本的纯函数 `gate_decision_in(gates: &[Gate], ...)`,生产的 `gate_decision` 只是传 `GATES`);
  门禁一致性(`HANDLED` 同类):`every_needs_approval_gui_capability_has_a_gate`——遍历 `dozer_mcp::registry::DECLS`,凡 `policy == NeedsApproval` 且 `exec` 为 `Gui` 的,必须 `gate_for(name).is_some()`;`every_gate_names_a_needs_approval_capability`(反向,避免策略散落);当前两者都是空集,测试仍要存在。
  `approved_after_project_closed_reports_like_any_unloaded_project`(Review Focus 4):把「批准后重走 `plan(request, project_loaded=false)`」写成对纯 `plan` 的断言,确认不 panic 且返回既有的 `ReportOk`/`Fail`。
- [ ] **Step 2: 运行确认失败**:`cargo test -p dozer-app capability_gui approval` → 函数不存在。
- [ ] **Step 3: 实现**:
  1. 把 `capability_requests_fetched` 循环体里「`plan` → 执行 → 得到 `CapabilityResult`」拆成 `run_capability_request`,原函数调用它,**行为与现有测试保持不变**(先跑一遍确认)。
  2. 循环里,在 `plan` 之前先 `gate_decision`:`Auto`/`None` → 原路径;`Fail(class, msg)` → 直接回报失败;`Ask(ask)` → `self.approvals.enqueue(Instant::now(), project_id, request, *ask)`,**不回报、`continue`**,日志记 `capability/panel` 与「已入队」。
  3. `Message::ApprovalDecide(id, choice)` → `approvals.resolve(Instant::now(), now_ms(), id, choice)`(带当前时间;过期的点击回报 `TimedOut`/`Cancelled`,不会变成批准)→ `approval_resolved`:`next_step` 为 `Execute` 时,若 `outcome` 带 `remember` 先 `update(on_remember)`,再对该请求调 `run_capability_request`(若结果是浏览器请求则立即发 `BrowserV2RequestsFetched`)并回报;`Report(result)` → 回报(`report_capability_result` 同现有写法);`Drop` → 不回报。每次都写 `approval` 日志(outcome、耗时,不含 detail)。
  4. `advance_approvals`:`approvals.expire(now, now_ms)` 逐个 `approval_resolved`;对 `due_for_reconcile` 返回的每项 `spawn` 一次 `client.query_capability(project_id, &request_id)`,结果为 `None` 或 `status != Running`(请求已作废)→ `Message::ApprovalGone(id)` → `approvals.cancel(id)`(Review Focus 5)。
  5. `desired_approval(app)` 取 `approvals.front()` 驱动 Task 3 的 `sync_approval_overlay`;队列清空即关窗。
- [ ] **Step 4: 运行确认通过**:`cargo test -p dozer-app`(全量)、`cargo clippy -p dozer-app --all-targets`、`cargo test -p dozer-app --features cef-browser`(`capability_gui` 与 CEF 路径相邻)、`bash scripts/check-log-scope.sh`。
- [ ] **Step 5: 提交**:`feat(approval): gate GUI capabilities behind the approval queue`

### Task 5: 开发期演示入口、验收清单与文档

**Files:**
- Modify: `crates/dozer-app/src/app/app.rs`(仅 `#[cfg(debug_assertions)]` 的 `enqueue_demo_approvals`,环境变量 `DOZER_APPROVAL_DEMO=1` 时启动后入队两条 `request_id` 以 `demo-` 开头的请求,其中一条的 `detail` 含 ESC 与 RTL 覆盖符)、`crates/dozer-app/src/capability_gui.rs`(`approval_resolved` 对 `demo-` 请求只写日志、不回报)
- Create: `docs/superpowers/specs/2026-12-22-agent-approval-acceptance.md`(人工验收清单)
- Modify: `CLAUDE.md`(「关键裁决」里加一条审批机制说明:新增需审批能力必须登记 `GATES`;确认框是独立窗口;各面板自管策略)

**Interfaces:**
- Consumes: Task 2–4。Produces: 无。

- [ ] **Step 1: 写失败的测试**:`demo_requests_are_never_reported_to_the_daemon`(`approval_resolved` 对 `demo-` 前缀返回 `Next::Drop` 语义的单测;抽成纯函数 `is_demo_request(&str) -> bool` 测)。
- [ ] **Step 2: 运行确认失败**:`cargo test -p dozer-app is_demo` → 函数不存在。
- [ ] **Step 3: 实现** 演示入口与 `is_demo_request`;写验收清单,逐条列:确认框叠在 webview 之上;两个请求排队、标题显示「还有 1 个待处理」;批准/拒绝各点一次;5 分钟超时(可临时用环境变量缩短,仅 debug);ESC 与 RTL 字符显示为占位;弹窗期间终端输入焦点在关闭后恢复;失焦不会自动拒绝;原生关闭按钮 = 拒绝。更新 `CLAUDE.md`。
- [ ] **Step 4: 运行确认通过**:`cargo test -p dozer-app`;`DOZER_APPROVAL_DEMO=1 cargo run -p dozer-app --bin dozer` 按清单走一遍并把结果记在清单文件末尾。Expected: 清单全部勾选。
- [ ] **Step 5: 提交**:`feat(approval): debug-only demo trigger, acceptance checklist and docs`

## 自检记录

- **Spec 覆盖**:§5.1 数据 → Task 2;§5.2 流程 → Task 4;§5.3 结果类别 → Task 1、2;§5.4 队列与取消 → Task 2、4;§5.5 确认框 → Task 3;§5.6 门禁 → Task 4;§6 测试日志 → 各 Task;§8 客户端工具超时风险**不在本计划内**,在 SSH 计划开工前核实。
- **本计划相对 spec 新定的两点**(请审阅时看):失焦不拒绝(Task 3);请求归属用新增的 `CapabilityRequest.actor` 字段而不是 spec 假设的「总线请求里本来就有」——代码核实后发现原来没有,是 Task 1 的一部分,**现有各工具暂时都填 `None`,SSH 计划里再填**。
