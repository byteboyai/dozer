# CEF P4：B07–B10 尾项与 T8 端到端闭环 Implementation Plan

> **状态：已被 [`2026-12-08-cef-remaining.md`](2026-12-08-cef-remaining.md) 取代，保留作历史记录。** 本文件里的复选框没有随进度勾选，**不代表进度**；现行状态和证据看 `remaining.md` 与验收记录。

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把 B01、B07、B08、B09、B10 的剩余缺口补到有真实引擎证据，并把 T8 的端到端闭环（登录后同 tab agent 操作、故障流程、真实站点）做完，使规格 A05 与 Gate G3 可以按证据裁决。

**Architecture:** 不新增架构。沿用 `cef.rs` 的 v2 分发与 `dozer-browser-use` 的契约，MCP 工具表面保持不变（除任务 1/3 可能追加字段）；验收沿用 `scripts/cef/_gui_harness.py` 的隔离 GUI+daemon+MCP 框架。涉及 bytehost（popup 打开、文件选择器、权限提示）的项先在 Step 1 判定归属，**根因在 bytehost 就停下写需求，不在 dozer 里 patch**。

**Tech Stack:** Rust（dozer-app `cef-browser`、dozer-browser-use、dozer-mcp）、CDP、Python 验收脚本。

**Spec:** `docs/superpowers/specs/2026-11-16-dozer-cef-browser-use-design.md`（B01、B07–B12、A05、G3）；任务来源见归档 `2026-11-16-dozer-cef-browser-use-archive.md` 的 T6/T8 小节；现状与缺口以 `docs/superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md` 的 B01–B12 矩阵为准。

## Global Constraints

- 不得靠 `el.click()`/伪造事件作通用成功兜底；输入走 CDP `Input.*`。已提交动作不自动重放。
- 线上形状只追加字段（`#[serde(default)]`），不改历史 golden；新增 MCP 工具登记 `crates/dozer-mcp/src/features.rs` 并更新 `tools_list_golden.json`。
- `dozer-browser-use`/`dozer-core`/`dozerd`/`dozer-mcp` 依赖闭包保持无 CEF。
- 上传路径必须经项目根限制（canonicalize，拒绝符号链接逃逸）；下载不得自动运行；诊断永不采集 header/body，敏感 URL 值脱敏。
- 隔离真机运行：独立 `DOZER_STATE_DIR` + 临时 HOME + `--use-mock-keychain`；GUI 锁 `/private/tmp/dozer-cef-gui.lock` 仅在 `mkdir` 成功时运行并 `rmdir`；杀进程只按 pid，不按名字（用户的 Dozer 在运行）。
- 证据纪律：结果带 `git_dirty`、`binaries_newer_than_sources`、commit；脏树/旧二进制不算。构建用独立 `CARGO_TARGET_DIR` 与 `DOZER_SKIP_BUMP=1 DOZER_CEF=1`，并用 `strings` 校验二进制含本次新增字符串（防混合包）。
- 提交前：`cargo fmt --check`、`bash scripts/check-log-scope.sh`、`bash scripts/check-i18n.sh`、`python3 scripts/audit/check_panel_boundary.py` 全绿。不 push、不 bump、不打 tag、不替换 `/Applications`。
- 真实站点只做人工登录后的 agent 操作验证；不把凭据写进脚本/fixture；网站阻断 embedded 登录不得误报为通用保证。

## Review Focus

- 对话框挂起期间发来的 observe/写命令：必须在预算内失败或可处理，per-target 队列必须释放，不得永久阻塞后续操作。
- popup/`target=_blank` 打开的新页：必须落在**同 scope profile**，且不得创建未登记的 target；opener 关系可查。
- 上传路径穿越/符号链接逃逸/巨大文件、取消的文件对话框、超限下载：均明确失败，不留半截完整文件。
- 诊断缓冲里的敏感值：URL 的 userinfo/token query、`Authorization`/Cookie 头不得出现在 MCP 输出；`Log.entryAdded` 与 `Runtime.consoleAPICalled` 重复计入要去重。
- 提交型动作的"只提交一次"：任何重试/重复 request/接管后恢复都不得让服务器计数 >1。
- renderer crash 中途的 operation：必须以 `unknown_after_dispatch`/`target_unavailable` 结束，且之后同 tab 可恢复。

---

## 文件结构

| 文件 | 责任 |
|---|---|
| `crates/dozer-app/src/browser_native/cef.rs`（及 `cef/` 子模块） | popup→tab、对话框队列释放、诊断补全、park 读回 |
| `crates/dozer-browser-use/src/{v2.rs,diagnostics*.rs}`（以实际文件为准） | 诊断请求摘要/时间过滤字段（追加） |
| `crates/dozer-mcp/src/{server.rs,features.rs}` + golden | 仅在追加参数/工具时改 |
| `scripts/cef/run-b01-popup-nav-acceptance.py`、`run-b07-b08-queue-acceptance.py`、`run-b10-diagnostics-acceptance.py`、`run-e2e-core-flow.py`、`run-e2e-fault-flows.py` | 新建；各自输出 `results.json` 含证据字段 |
| `docs/superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md` | B01–B12 与 A05 回填、分层报告 |
| `docs/superpowers/reviews/2026-12-05-cef-real-site-checklist.md` | 新建：真实站点人工验证清单 |

---

### Task 1: B01 导航历史与 popup/新窗口映射

**Files:**
- Modify: `crates/dozer-app/src/browser_native/cef.rs`（popup 记录→可跟踪 target）、必要时 `crates/dozer-browser-use/src/v2.rs`（追加 `TargetV2.opener` 字段，默认 None）
- Create: `scripts/cef/run-b01-popup-nav-acceptance.py`
- Test: `cef.rs` 的 `mod tests`

**Interfaces:**
- Consumes: 现有 `runtime.popup_records()`（`PopupV2 { url, opener }`，当前"只记录不打开"）、v2 `TabList`、导航动作（back/forward/reload/stop，若 v2 契约已有则复用）。
- Produces: `target=_blank`/`window.open` 产生的页在**同一 scope** 下作为新 tab/target 出现在 `browser_v2_targets`，带 `opener` 指向来源 target；关闭 opener 不影响 popup；导航历史动作（后退/前进/刷新/停止）都有真机断言。

- [ ] **Step 1: 先确认并分流**：popup 目前被丢弃还是只记录；让它成为 tab 需要 bytehost 提供什么（新窗口回调允许/拒绝与目标 context）。若 bytehost 缺能力：停止本任务的 popup 部分，在报告写出所需 API，其余（历史动作断言）照做。结论写进提交说明。
- [ ] **Step 2: 写失败单测**：`popup_opens_as_a_tracked_target_in_the_same_scope`、`popup_records_the_opener_target`、`closing_the_opener_keeps_the_popup`；预期 FAIL。
- [ ] **Step 3: 实现**（仅在 Step 1 确认可在 dozer 侧完成时）。
- [ ] **Step 4: 真机脚本**：断言后退/前进/刷新/停止（fixture 计数与 URL）；`target=_blank` 链接与 `window.open` 各开出一个同 scope 的新 target，`opener` 正确，新 target 可 observe/click；页面身份不串线。通过数与 `git_dirty=false` 入证据。
- [ ] **Step 5: 提交** `feat(browser): popups open as tracked targets in the same scope`（若仅测试则 `test(browser): B01 navigation history and popup acceptance`）。

---

### Task 2: B08 对话框挂起期间的队列释放 + B07 park 读回与长页边界

**Files:**
- Modify: `cef.rs`（仅在发现缺口时）
- Create: `scripts/cef/run-b07-b08-queue-acceptance.py`
- Test: `cef.rs` 的 `mod tests`

**Interfaces:**
- Consumes: v2 `DialogList/DialogHandle`、`Capture`（viewport/full_page/element）、现有 30 s 对话框自动取消、P1 的 park/unpark 机制。
- Produces: 对话框挂起时，observe/capture 在其预算内返回明确错误（含对话框存在的提示）或可继续，写命令不死锁；处理/超时取消对话框后同 target 队列恢复。park（切 tab/隐藏面板）后截图与 observe 能读回正确内容或明确 `target_unavailable`。

- [ ] **Step 1: 先测量**：对话框挂起时 observe、click、capture 各自耗时与结果（写进报告，作为基线）。
- [ ] **Step 2: 写失败单测/脚本断言**（若 Step 1 显示已正确则直接作为回归）：`commands_during_a_pending_dialog_fail_within_budget`、`queue_recovers_after_dialog_is_handled`、`queue_recovers_after_dialog_auto_cancel`、`capture_after_park_reads_back_or_fails_clearly`、`full_page_capture_over_limit_reports_crop_or_refusal`（超长页，断言不产生超限文件且返回明确信息）。
- [ ] **Step 3: 补实现**至全绿；不能在 dozer 内修的（bytehost 对话框队列）停下回报。
- [ ] **Step 4: 真机运行**；通过数与证据入文档。
- [ ] **Step 5: 提交** `test(browser): dialog queue release and capture after park` 或 `fix(browser): ...`。

---

### Task 3: B10 诊断补全（请求摘要、时间过滤、去重）

**Files:**
- Modify: `crates/dozer-app/src/browser_native/cef.rs`（缓冲写入处，去重）、`crates/dozer-browser-use`（追加请求摘要字段：`status`、`duration_ms`、`resource_type`；追加过滤参数 `since_ms`/`until_ms`）、`crates/dozer-mcp/src/server.rs`、golden
- Create: `scripts/cef/run-b10-diagnostics-acceptance.py`

**Interfaces:**
- Consumes: 现有 v2 `Diagnostics`（kind/page，每页 50，新在前，256 条环形缓冲，URL 脱敏）。
- Produces: 请求记录追加 `status: Option<u16>`、`duration_ms: Option<u64>`、`resource_type`（均默认 None，只追加）；`since_ms`/`until_ms`（可选，闭开区间，毫秒时间戳，与记录时间同源）过滤；同一条 console 消息不因 `Log.entryAdded` 与 `Runtime.consoleAPICalled` 双通道重复。

- [ ] **Step 1: 写失败单测**：`console_message_is_not_counted_twice`、`request_summary_carries_status_and_duration`、`time_filter_excludes_outside_range`、`sensitive_url_values_stay_redacted_in_summaries`（含 `https://u:p@h/x?token=abc#frag` 全部脱敏）、`headers_and_bodies_are_never_collected`；预期 FAIL。
- [ ] **Step 2: 实现**；追加字段 `#[serde(default, skip_serializing_if = "Option::is_none")]`，旧客户端/golden 不变。
- [ ] **Step 3: 真机脚本**：fixture 发 200/404/慢请求/重复 console，断言摘要、过滤、去重、`dropped`、分页、脱敏；并含后台项目 target 的诊断读取（与 P3 的后台路由检查 1 一样需要访问过，若无法自动化则标未测）。
- [ ] **Step 4: 提交** `feat(browser): diagnostics request summary, time filter, dedupe`。

---

### Task 4: B09 文件选择器与权限提示（含 bytehost 归属判定）

**Files:**
- Modify: `cef.rs`（仅 dozer 侧可完成的部分）；若需要 bytehost 改动，写 `docs/superpowers/reviews/2026-12-05-bytehost-needs-file-chooser-and-permissions.md`
- Test: `cef.rs` 的 `mod tests`；脚本追加到 `run-b07-b08-queue-acceptance.py` 或新建 `run-b09-chooser-acceptance.py`

**Interfaces:**
- Consumes: 现有上传（CDP `DOM.setFileInputFiles`，主 frame CSS）与下载处理；P3 清单中「权限提示 bytehost 无处理器、页面回调 4 s 内不触发；原生文件选择器未测」。
- Produces: （1）页面点击 `<input type=file>`/`showOpenFilePicker` 弹出的**原生选择器**：默认由宿主拒绝并让页面得到取消结果，或进入 `AwaitingUser`（Step 1 择一，写理由），绝不让 agent 命令永久挂起；（2）权限提示（geolocation/notifications/camera/mic）：默认**拒绝**并让页面回调得到 `denied`，记录一条诊断；不得静默授权。

- [ ] **Step 1: 先确认归属**：这两项在 bytehost 的 handler 现状；是否能经 CDP（`Browser.setPermission`、`Page.setInterceptFileChooserDialog`）在 dozer 侧完成。能则用 CDP 方案；不能则停止实现，只写 bytehost 需求文档（API 形状、默认策略、测试点）并在报告里列出。
- [ ] **Step 2: 写失败单测**：`file_chooser_is_intercepted_and_cancelled_for_the_page`、`permission_request_is_denied_by_default`、`pending_chooser_never_blocks_the_target_queue`；预期 FAIL（仅当 Step 1 判定可做）。
- [ ] **Step 3: 实现与真机验证**；失败路径（无效文件、取消、超限）逐项断言，下载超限与取消回归一遍。
- [ ] **Step 4: 提交** `feat(browser): intercept native file chooser and deny permission prompts`，或仅提交 bytehost 需求文档 `docs(cef): bytehost needs for file chooser and permissions`。

---

### Task 5: T8 端到端：核心流程与故障流程

**Files:**
- Create: `scripts/cef/run-e2e-core-flow.py`、`scripts/cef/run-e2e-fault-flows.py`
- Modify: 验收文档（逐行链接用例与证据）

**Interfaces:**
- Consumes: `_gui_harness.py`、P2 的 wait/drag/modifiers/select、P3 的 broker/接管行为、P1 的 scope 清理（宿主侧）、本地回环 fixture 服务（计数提交次数）。
- Produces: 两个脚本，输出带证据字段的 `results.json`。

- [ ] **Step 1: 核心流程脚本**，具名检查：
  1. 隔离产品数据根 + 真实 CEF GUI；测试失败也清理自己的进程/socket/临时文件。
  2. 用户在项目页"登录"（脚本模拟：直接在 CEF 页面经 CDP 之外的合成 AppKit 输入或预置 cookie 页，二选一并注明；**真人输入部分不得由合成事件冒充**）→ 同 tab MCP `observe` → `fill`/`check`/`select` → submit → `wait` 成功标识 → 截图 + 诊断摘要；服务器计数断言只提交一次。
  3. 关闭重开 tab、重启 GUI、复制 bundle 路径后访问保护页（mock keychain 下；真实 Keychain 属 P1 人工）；Global/项目 A/项目 B 的 scope 隔离；logout/expiry 后保护页失效。
  4. 跨源 frame、open Shadow DOM、SPA、popup（任务 1）、dialog、上传下载、长页/元素截图各一条，并在文档里把 B01–B12 逐行链接到用例。
- [ ] **Step 2: 故障流程脚本**，每条验证"最终状态 + 副作用计数"：
  - DOM 在 locate 与 click 之间被替换（`stale_element`/重新定位，计数 ≤1）；
  - 用户中途键入（合成事件，接管取消，计数不变；硬件另见 P3 清单）；
  - navigation 超时；
  - **renderer crash**（用 `Page.crash` 或 `chrome://crash` 经 CDP，仅限隔离实例）：进行中 operation 以 `unknown_after_dispatch`/`target_unavailable` 结束，同 tab 可恢复；
  - 断开 MCP、杀 GUI（按 pid）；
  - 项目关闭；
  - 相同 tab 编号跨项目不串线；
  - 旧 ref 重放得 `stale_*` 且计数不变。
  无法自动化的（需真人）标「未测」并进清单。
- [ ] **Step 3: 运行**，目标全绿；失败先找根因再改代码，不改断言迁就。证据放 `/private/tmp/dozer-e2e-evidence/`，通过数与 `git_dirty=false` 写入文档。
- [ ] **Step 4: 提交** `test(browser): end-to-end core flow and fault flow acceptance`。

---

### Task 6: 真实站点清单、分层报告与出口回填

**Files:**
- Create: `docs/superpowers/reviews/2026-12-05-cef-real-site-checklist.md`
- Modify: 验收文档、`docs/superpowers/plans/2026-11-16-dozer-cef-browser-use.md`（P4 行与 T6/T8 行）

- [ ] **Step 1: 真实站点清单**（人工，**本任务不勾选**）：选一个允许 embedded 登录的站点（由用户指定，不在计划里写死）；步骤：人工登录 → agent observe/click/fill/wait/截图/诊断 → 重启 GUI 后保护页仍登录；每步写期望与结果栏、日期、CEF 版本、站点限制；不保存任何凭据。
- [ ] **Step 2: 分层报告**：验收文档按"编译 / 纯契约 / mock+DOM / 真实 CEF / 本机 GUI / 真实站点 / 安装包"七层汇总 B01–B12 与 A05，受限环境未测的项明确标未测并写补测条件。
- [ ] **Step 3: G3 与 A05 裁决**：A05 仅在 B07–B10 各有真机用例与 MCP 响应断言（含本计划新增）时勾；G3 仅在 B01–B12 与 A03–A07 证据齐全时勾——**依赖 P1 的 G1/G2 人工、P3 的硬件接管清单与真实站点清单**，任何一项未做则保持未通过并列出具体缺口，不得因脚本全绿而勾。
- [ ] **Step 4: 门禁**：`cargo fmt --check`、`cargo test -p dozer-core -p dozerd -p dozer-mcp -p dozer-browser-use`、`cargo test -p dozer-app --features cef-browser`、`bash scripts/check-i18n.sh`、`bash scripts/check-log-scope.sh`、`python3 scripts/audit/check_panel_boundary.py`（在带 `.git` 的目录里跑）全绿。
- [ ] **Step 5: 提交** `docs(cef): record the B01-B12 layered report and the G3 decision`。

**出口条件：** A05 有证据；B01、B07–B10 的未测项只剩人工/真实站点/bytehost 依赖项且已逐条列出；G3 裁决基于证据（可以是「仍未通过」）。

## 与其他子计划的关系

- 依赖 P1（G1/G2 人工与 scope 清理）、P2、P3（broker、接管）；任务 1–4 可与 P1 的人工验收并行，任务 5 需要它们合并后再跑。
- 本计划产出的人工清单（真实站点）与 P1 的 G2 矩阵、P3 的硬件接管清单合并成**一次桌面会话**。
- 任务 4 若判定需要 bytehost 改动，需先在 bytehost 仓库发版并更新 dozer 的 tag 依赖，再继续；这属于跨仓库动作，不在本计划内自动执行。
- P6（收口）依赖本计划与 P5。
