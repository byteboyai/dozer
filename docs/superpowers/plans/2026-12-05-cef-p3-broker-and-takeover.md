# CEF P3：broker 收尾与用户接管 Implementation Plan

> **状态：已被 [`2026-12-08-cef-remaining.md`](2026-12-08-cef-remaining.md) 取代，保留作历史记录。** 本文件里的复选框没有随进度勾选，**不代表进度**；现行状态和证据看 `remaining.md` 与验收记录。

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 闭合 T7 还没做的部分：已派发请求的回收、GUI 实例 lease、首次轮询窗口、接管取消 wait/drag 的真机证据、系统 UI 进入 `AwaitingUser`，让规格 A06（页面跳转/接管/超时/取消/重复请求/崩溃不误写）与 A07（后台项目可执行、离线明确失败、Global 不被项目 MCP 操作）有可重复的真机证据。

**Architecture:** broker 是 daemon 里的 `BrowserV2Bus`（`crates/dozerd/src/browser_v2_commands.rs`）：MCP→`RunBrowserV2`→`pending`→GUI 轮询 `TakePendingBrowserV2`→`active`→`ReportBrowserV2Result`。现状只有 `pending` 会被 `reap` 回收，`active` 没有回收；`report` 不校验上报者。本计划在这条既有链路上追加 GUI 实例 id（lease）与 active 回收，不改变线上既有字段（只追加、`#[serde(default)]`）。接管状态机 `dozer-browser-use::takeover::TakeoverTracker` 与 `cef.rs::apply_takeover` 已存在，本计划只补取消范围、触发源与真机验证。

**Tech Stack:** Rust（dozer-core 协议 / dozerd / dozer-app `cef-browser`）、Python 验收脚本（沿用 `scripts/cef/_gui_harness.py` 与 `run-v2-locators-acceptance.py` 的隔离 GUI+daemon+MCP 框架）。

**Spec:** `docs/superpowers/specs/2026-11-16-dozer-cef-browser-use-design.md`（A06、A07、§8 执行机制）；任务来源见归档 `2026-11-16-dozer-cef-browser-use-archive.md` 的 T7 小节与「T7 首片」状态叙述；既有记录 `docs/superpowers/reviews/2026-11-20-browser-v2-observe-bridge.md` §10–§16。

## Global Constraints

- 已派发的写动作**不自动重放**；回收只能把结果判为 `unknown_after_dispatch`（已派发）或 `provider_unavailable`/`project_unavailable`（未派发），不得重新入队。
- 线上形状只追加字段（`#[serde(default)]`），不改既有字段含义，不重生成历史 golden；`dozer-core`、`dozerd`、`dozer-mcp`、`dozer-browser-use` 依赖闭包保持无 CEF。
- 新增 MCP 工具必须登记 `crates/dozer-mcp/src/features.rs`，并更新 `tools_list_golden.json`。
- Global scope 不给项目 MCP；清理站点数据是人类动作，不暴露 MCP（见 P1 任务 4）。
- 日志走 `dozer_core::log_*!`；提交前 `cargo fmt --check`、`bash scripts/check-log-scope.sh`、`bash scripts/check-i18n.sh`、`python3 scripts/audit/check_panel_boundary.py` 必须绿。
- 隔离真机运行一律用独立 `DOZER_STATE_DIR` + 临时 HOME + `--use-mock-keychain`；GUI 锁 `/private/tmp/dozer-cef-gui.lock` 只有 `mkdir` 成功才运行并 `rmdir`。
- 证据纪律：结果必须带 `git_dirty`、`binaries_newer_than_sources`、commit；脏树/旧二进制不得作为勾选依据。不 bump 版本、不打 tag、不替换 `/Applications`。
- 硬件输入接管（真实键鼠）需要人在桌面前，**不得**用合成 NSEvent 的结果替代；合成事件只证明状态机与取消路径。

## Review Focus

- GUI 崩溃/重启后，**已派发未回报**的请求：MCP 调用必须在有界时间内得到 `unknown_after_dispatch`，不能挂到原 deadline，更不能被新 GUI 重放。
- 旧 GUI（已被新实例顶替）迟到的 `ReportBrowserV2Result`：必须拒绝，不能覆盖新实例的结果或让 `active` 槽错位。
- GUI 刚启动、尚未首次轮询时到达的请求：不应被 `reap` 误判为 `provider_unavailable`（首次轮询窗口）。
- 用户接管发生在 wait/drag 进行中：wait 立即 `user_interrupted`，drag 必须收尾 `mouseReleased`，且接管后首个写命令必须先重新 observe。
- 项目 A 的命令在用户停在项目 B 时执行：页面身份不串线（target 前缀/generation 校验仍有效），且不抢 B 的焦点。
- 登录/验证码页：observe 不解锁写命令，自动化不读取密码值。

---

## 文件结构

| 文件 | 责任 |
|---|---|
| `crates/dozer-core/src/protocol.rs` | `TakePendingBrowserV2`/`ReportBrowserV2Result` 追加 `gui_instance: Option<String>`（默认 None，向后兼容） |
| `crates/dozerd/src/browser_v2_commands.rs` | lease 登记/校验、`active` 回收、首次轮询窗口；单测都在此文件 |
| `crates/dozerd/src/server.rs` | 把 `gui_instance` 传给 bus；reap 周期调用同时回收 active |
| `crates/dozer-app/src/browser_native/cef.rs`、`crates/dozer-app/src/...`（GUI 轮询处） | 生成并携带实例 id；takeover 取消范围；系统 UI 触发 `AwaitingUser` |
| `crates/dozer-mcp/src/server.rs` | 错误分类核对（仅在发现缺口时改）；Global 拒绝核对 |
| `scripts/cef/run-broker-acceptance.py`（新建） | 隔离多项目/GUI 换代/崩溃回收/重复 ID/迟到回报/Global 拒绝 |
| `scripts/cef/run-takeover-acceptance.py`（新建） | 合成事件接管 wait/drag/click 的取消与恢复；输出人工硬件清单 |
| `docs/superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md` | A06/A07 回填 |

---

### Task 1: 已派发请求的回收（active reap）

**Files:**
- Modify: `crates/dozerd/src/browser_v2_commands.rs`、`crates/dozerd/src/server.rs`（reap 调用点，约 server.rs:541）
- Test: `crates/dozerd/src/browser_v2_commands.rs`（`mod tests`）

**Interfaces:**
- Consumes: 现有 `BrowserV2Bus::{enqueue,take,report,reap,query,cancel,forget}`、`unknown_result(request_id)`。
- Produces: `pub fn reap_active(&self, stale_after: Duration) -> usize`：对 `active` 中「所属项目超过 `stale_after` 未被轮询」的请求，向其 waiter 发送 `OperationStateV2::Failed` + `ErrorClassV2::UnknownAfterDispatch`（消息说明「已派发，GUI 失联，结果未知，不会自动重放」），写入 `completed`（可被 `query` 取到），并移出 `active`。`server.rs` 的周期 reap 里在 `reap` 之后调用它，参数沿用现有 stale 阈值。

- [ ] **Step 1: 写失败单测**，`mod tests` 内，名称与断言：
  - `active_request_of_a_dead_gui_fails_as_unknown_after_dispatch`：enqueue→take（项目被轮询一次）→等价于 GUI 失联（`reap_active(Duration::ZERO)`）；断言返回 1、waiter 收到 `ErrorClassV2::UnknownAfterDispatch`、`query` 返回同一结果、`active` 槽已空（同项目新请求可被 `take`）。
  - `active_request_of_a_polling_gui_is_not_reaped`：take 后立即 `reap_active(Duration::from_secs(5))` 返回 0。
  - `reaped_active_request_is_not_redispatched`：回收后再 `take(project)` 不返回该请求。
  - `late_report_after_active_reap_is_rejected`：回收后 `report(同 request_id 的成功结果)` 返回 false，`query` 仍是 `UnknownAfterDispatch`。
  预期 FAIL（函数未定义）。
- [ ] **Step 2: 实现 `reap_active`**，在 `State` 锁内一次完成；复用 `completed` 的有界缓存逻辑（`COMPLETED_LIMIT`）。`report` 对已移出 `waiters` 的 id 已返回 false，保持不动。
- [ ] **Step 3: 接入 `server.rs` 周期 reap**，并加一条 `dozer_core::log_warn!`（来源沿用文件现有 `LOG`）记录回收数；不记录请求内容。
- [ ] **Step 4: 运行** `cargo test -p dozerd browser_v2_commands`，Expected：新旧用例全 PASS。
- [ ] **Step 5: 提交** `feat(browser): fail dispatched requests of a vanished GUI as unknown_after_dispatch`。

---

### Task 2: GUI 实例 lease 与首次轮询窗口

**Files:**
- Modify: `crates/dozer-core/src/protocol.rs`（`TakePendingBrowserV2`/`ReportBrowserV2Result` 追加字段）、`crates/dozerd/src/browser_v2_commands.rs`、`crates/dozerd/src/server.rs`、GUI 轮询与上报处（Step 1 用 `grep -rn "TakePendingBrowserV2\|ReportBrowserV2Result" crates/dozer-app crates/dozer-client` 定位）
- Test: `crates/dozerd/src/browser_v2_commands.rs`、`crates/dozer-core` 的协议兼容测试

**Interfaces:**
- Produces（协议）：`TakePendingBrowserV2 { project_id, #[serde(default)] gui_instance: Option<String> }`；`ReportBrowserV2Result { result, #[serde(default)] gui_instance: Option<String> }`。旧客户端不带字段仍可工作（视为无 lease，行为同现状，仅在日志标注）。
- Produces（bus）：`take(project_id, gui_instance: Option<&str>)` 记录「该项目当前归属的实例 id」；新实例首次 `take` 同项目时**替换归属**并对旧实例已派发请求按 Task 1 规则回收为 `UnknownAfterDispatch`；`report(result, gui_instance: Option<&str>)` 对「带 id 且不是当前归属」的上报返回 false。
- Produces（首次轮询窗口）：`reap` 对「从未被任何实例轮询过」的项目，在 daemon 启动后前 `STARTUP_GRACE`（常量，取 3 s，Step 1 可按实测调整并写明理由）内不判 `provider_unavailable`。

- [ ] **Step 1: 先确认**：GUI 轮询的实际位置、轮询周期、`gui_instance` 的生成点（进程启动时生成一次的随机串，进程内不变）；`reap` 当前 stale/min_age 阈值与启动时序。结论写进提交说明。
- [ ] **Step 2: 写失败单测**：
  - `report_from_a_replaced_gui_instance_is_rejected`：实例 A take → 实例 B 对同项目 take → A 上报返回 false，且 B 的新请求结果不被覆盖。
  - `new_instance_takeover_reaps_the_old_instances_active_request`：A 已派发未回报，B 首次 take 后 A 的请求变为 `UnknownAfterDispatch`。
  - `legacy_client_without_instance_id_keeps_working`：不带 id 的 take/report 行为同旧。
  - `request_before_first_poll_is_not_reaped_within_startup_grace`：从未轮询的项目，在 grace 内 `reap` 返回 0；grace 之后返回 1（`provider_unavailable`）。
  - 协议单测：旧 JSON（无 `gui_instance`）能反序列化；新字段序列化往返。预期 FAIL。
- [ ] **Step 3: 实现**；GUI 侧在轮询与上报都带同一 `gui_instance`。
- [ ] **Step 4: 运行** `cargo test -p dozer-core -p dozerd`、`cargo test -p dozer-app --features cef-browser`，Expected：PASS；`tools_list_golden`/历史协议 golden 未被改写。
- [ ] **Step 5: 提交** `feat(browser): GUI instance lease for the v2 browser bus`。

---

### Task 3: 真实 UDS 的 broker 验收（A06/A07 的 broker 部分）

**Files:**
- Create: `scripts/cef/run-broker-acceptance.py`
- Modify: `docs/superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md`（回填 A06/A07 的 broker 行与证据路径）

**Interfaces:**
- Consumes: `scripts/cef/_gui_harness.py` 的隔离启动/GUI 锁/mock keychain、`run-v2-locators-acceptance.py` 的 MCP 调用方式（先读两者再复用，不复制粘贴整段）；Task 1/2 的行为。
- Produces: 脚本输出 `results.json`（含 `git_commit`、`git_dirty`、`binaries_newer_than_sources`、每项 pass/fail 与总数），退出码非 0 表示有失败。

- [ ] **Step 1: 构建**：`DOZER_SKIP_BUMP=1 DOZER_CEF=1 CARGO_TARGET_DIR=<独立目录> scripts/build-macos-app.sh release`；记录 commit/dirty。
- [ ] **Step 2: 写脚本，覆盖以下断言**（每条一个具名检查）：
  1. **多项目后台路由**：两个项目各开一个 target；停在项目 B 时对项目 A 执行 click/observe 成功，且 target 身份不串线。
  2. **Global 拒绝**：项目 MCP 对 Global target 的操作得到明确失败（`project_unavailable`/`target_unavailable`，以代码实际分类为准并记录）。
  3. **离线/关闭**：关闭项目 A 后对其命令得 `project_unavailable`；GUI 被杀后得 `provider_unavailable`，各在有界时间内返回。
  4. **GUI 换代**：杀 GUI、起新 GUI（同 `DOZER_STATE_DIR`）后，旧 ref 为 `target_unavailable`；新 GUI 可继续服务。
  5. **已派发回收**：构造一个长 `wait`（条件永不满足、deadline 较长），派发后杀 GUI；MCP 调用在回收阈值内返回 `unknown_after_dispatch`，且新 GUI 起来后该请求**不被重放**（页面无副作用计数）。
  6. **迟到回报**：用旧 `gui_instance` 手工发 `ReportBrowserV2Result`（直连 UDS），被拒，`query` 结果不变。
  7. **重复 request_id**：同 ID 重复提交 click 只执行一次（fixture 计数为 1）。
  8. **并发**：20+ 并发读调用与 1 个写调用同时在飞，无饥饿、无重复写入、cancel/close 仍及时响应。
  9. **首次轮询窗口**：冷启动后立即发命令，不得误报 `provider_unavailable`。
- [ ] **Step 3: 运行**，目标全绿；任何一项失败先定位根因再改代码（回到 Task 1/2），不改断言迁就。结果文件放 `/private/tmp/dozer-broker-evidence/`，通过数与 `git_dirty=false` 写入验收文档。
- [ ] **Step 4: 提交** `test(browser): broker acceptance on a real UDS and GUI`（脚本与文档回填分开两次提交也可）。

---

### Task 4: 接管取消 wait/drag 与恢复（合成事件 + 人工硬件清单）

**Files:**
- Modify: `crates/dozer-app/src/browser_native/cef.rs`（Step 1 先确认取消范围，必要时补）
- Create: `scripts/cef/run-takeover-acceptance.py`
- Modify: `docs/superpowers/reviews/2026-12-05-cef-g2-manual-matrix.md` 或在验收文档新增「接管硬件清单」小节（Step 1 选定一处，不要两处）

**Interfaces:**
- Consumes: `TakeoverTracker::{agent_started,agent_finished,user_input,awaiting_user,resume_by_user,observed,can_write}`、`apply_takeover`、P2 的 `wait`/`drag` 在 `cef/timed.rs` 的取消入口、既有开发钩子 `DOZER_CEF_AUTOTEST_USER_INPUT`（合成 NSEvent）。
- Produces: 用户输入到来时，**该 target 上所有未完成的 agent 操作**（含 wait、drag、未执行的 click/type）被取消为 `user_interrupted`；drag 已按下则发 `mouseReleased` 收尾；之后写命令返回 `user_interrupted`/需要重新 observe，直到 observe 成功。

- [ ] **Step 1: 先审查**：现有 `user_input()` 触发后，`cef/timed.rs` 的 wait 与 drag 是否被取消、drag 是否收尾释放；列出实际缺口（P2 报告称仅单测覆盖）。结论写进提交说明，再决定改动范围。
- [ ] **Step 2: 写失败单测**（`cef.rs`/`timed.rs` 现有测试风格）：
  - `user_input_cancels_an_inflight_wait_as_user_interrupted`
  - `user_input_during_drag_releases_the_mouse_and_cancels`
  - `agent_input_events_do_not_trigger_takeover`（回归，若已有则引用不重复）
  - `writes_after_takeover_require_a_fresh_observe`（回归）
  预期：已满足的直接 PASS，缺口项 FAIL。
- [ ] **Step 3: 补实现**至单测全绿。
- [ ] **Step 4: 写合成事件真机脚本**：用 `DOZER_CEF_AUTOTEST_USER_INPUT` 在 wait/drag/click 进行中注入合成点击，断言：结果 `user_interrupted`、页面无残留拖拽态（fixture 上报 `mouseup` 已到）、状态变为 `UserTakingOver`、未 observe 的写命令失败、observe 后写命令恢复。得到通过数、`git_dirty=false`。
- [ ] **Step 5: 产出「硬件输入人工清单」**（需用户在桌面前，**本任务不勾选**）：真实键盘/鼠标/触控板滚动各一次打断 wait、drag、type；Accessibility/Screen Recording 权限提示；打断后点「交还 Agent」再 observe 恢复。清单每行含步骤、期望、结果栏。
- [ ] **Step 6: 提交** `fix(browser): user takeover cancels in-flight wait and drag`（若无需改实现，则提交为 `test(browser): takeover acceptance for wait and drag`）。

---

### Task 5: 系统 UI 进入 AwaitingUser 与错误分类核对

**Files:**
- Modify: `crates/dozer-app/src/browser_native/cef.rs`（触发源）、`crates/dozer-mcp/src/server.rs`（仅在核对发现缺口时）
- Test: 同文件 `mod tests`；`scripts/cef/run-takeover-acceptance.py`（追加检查）

**Interfaces:**
- Consumes: 既有 `awaiting_user()` 触发（密码/CAPTCHA 探测）、dialog/权限/文件选择器等 CEF 事件（P4 范围内的覆盖不在本任务；本任务只处理**会让自动化无法继续**的系统 UI）。
- Produces: 原生系统 UI（Step 1 列出 CEF 实际会弹、且 agent 无法经 CDP 处理的情形，如 HTTP 认证框、证书错误页、权限提示）使该 target 进入 `AwaitingUser`；面板 chip 与「交还 Agent」可用；用户处理完或离页后自动退出该状态。

- [ ] **Step 1: 先确认并列表**：枚举 CEF 在 Dozer 里实际会出现的、自动化无法处理的系统 UI（至少核对 HTTP Basic 认证、证书错误、权限请求、原生文件选择器、`beforeunload`）；对每一项记录现状（已有处理/阻塞 agent/无感知）。不做的项写明原因，留给 P4。
- [ ] **Step 2: 写失败单测**：对每个纳入的触发源一条 `awaiting_user_on_<情形>`；以及 `awaiting_user_clears_when_the_page_navigates_away`、`awaiting_user_does_not_read_password_values`（断言 observe 输出的 password 字段无值，若已有则引用）。预期 FAIL。
- [ ] **Step 3: 实现**，最小改动复用 `apply_takeover`。
- [ ] **Step 4: MCP 错误分类核对**：构造并断言结构化分类全集可达——`invalid_params`、`unsupported_capability`、`project_unavailable`、`target_unavailable`、`provider_unavailable`、`stale_document`、`stale_element`、`ambiguous_target`、`not_interactable`、`timeout`、`cancelled`、`user_interrupted`、`unknown_after_dispatch`；对不可达项写明原因（不为凑齐而造假）。历史 12 个工具与 quiet mode 行为不变（运行 `cargo test -p dozer-mcp`，`tools_list_golden` 无意外差异）。
- [ ] **Step 5: 合成脚本追加**可程序化触发的情形（如 `beforeunload`、HTTP 认证若 fixture 能起）并断言状态；其余写入人工清单。
- [ ] **Step 6: 提交** `feat(browser): system UI puts the target into awaiting-user`。

---

### Task 6: 出口回填

**Files:** Modify `docs/superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md`、`docs/superpowers/plans/2026-11-16-dozer-cef-browser-use.md`（P3 行与 T7 行）。

- [ ] **Step 1:** 汇总 Task 3、4、5 的通过数、`git_dirty`、commit 与证据路径，写入 A06、A07 行。
- [ ] **Step 2:** A06 仅在「wait/drag 被接管取消（合成）+ 重复请求 + 崩溃回收 + 迟到回报」均有 `git_dirty=false` 的真机记录时勾；**硬件输入人工清单未做则 A06 保持「部分」并列出缺口**。A07 在 Task 3 第 1–4 项全绿时勾。
- [ ] **Step 3:** 门禁：`cargo fmt --check`、`cargo test -p dozer-core -p dozerd -p dozer-mcp -p dozer-browser-use`、`cargo test -p dozer-app --features cef-browser`、`bash scripts/check-i18n.sh`、`bash scripts/check-log-scope.sh`、`python3 scripts/audit/check_panel_boundary.py` 全绿（在带 `.git` 的目录里跑，快照里 `git_log` 的 3 个用例无仓库会失败，属已知）。
- [ ] **Step 4: 提交** `docs(cef): record the A06/A07 outcome`。

**出口条件：** A06、A07 有证据（A06 的硬件部分若未做，如实标「部分」）；`dozerd` 不再存在「已派发永远无人回收」的路径；旧 GUI 实例无法污染新实例。

## 与其他子计划的关系

- 依赖 P2 的 `wait`/`drag`（已合并）；与 P1 的 `cef.rs` 改动串行（P1 任务 5 已合并，本计划可直接开工）。
- 本计划的「系统 UI」只处理阻塞自动化的情形；dialog/popup/上传下载/截图尾项归 P4。
- 人工硬件清单与 P1 的 G2 人工矩阵可在同一次桌面会话里一起做。
