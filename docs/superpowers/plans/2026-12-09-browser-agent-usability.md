# 让 agent 更好地使用 Dozer 浏览器 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** agent 通过 MCP 操作 Dozer 浏览器时，少走弯路、失败时知道下一步该做什么。

**Architecture:** 不新增能力面，修四处"agent 视角的可用性缺口"：MCP 没有使用指引；`navigate` 在面板不可见时静默不生效；元素没找到却报成"标签不可用"、且定位器认不出常见页签写法；`observe` 一次返回 ~80 KB。全部保持 v2 线上形状只追加（新字段带 `serde(default)`，新错误类别只加不改）。

**Tech Stack:** Rust（`dozer-browser-use`、`dozer-mcp`、`dozer-app/browser_native/cef.rs`）、`locator_v2.js`/`observe_v2.js`（页面内脚本）、node 冒烟脚本（`crates/dozer-browser-use/tests/*.cjs`）。

**Spec:** `docs/superpowers/specs/2026-11-16-dozer-cef-browser-use-design.md`（v2 协议与错误类别）；动机与证据见本计划"背景"。参考设计：browser-use 仓库的 `SKILL.md`（使用剧本）与"无障碍树 + 盒子"的找元素方式，**不**引入"让 agent 执行任意代码"的 `browser_exec`。

## 背景（2026-12-09 实测，用的是 anrong 评级系统页面）

1. opencode 读到了别的项目的面板：已由 `fix/mcp-project-by-cwd` 修复（0836991b），不在本计划内。
2. 面板折叠时 v1 `navigate` 返回 `dispatched`，面板状态里 URL 已变，引擎里的标签仍是 `about:blank`；`browser_v2_*` 之后全部落在空白页上。
3. 点击没找到元素返回 `target_unavailable`（`cef.rs` 两处把 locator 的 `not_found` 映射成它），agent 会误判成"面板/标签有问题"。
4. 页签是没有 `href` 的 `<a>`，可访问名称带前导空格：`locator_text` 加 `exact=true`、`role=link`、`role=tab` 都没命中；v1 `observe` 能列出它。
5. `browser_v2_observe` 一次约 80 KB（155 个元素，一半不可见且没名字；AX 树固定 500 节点）。
6. `dozer-mcp` 的 `get_info` 没有 `instructions`，agent 只有每个工具一行描述。

## Global Constraints

- v2 线上形状**只追加不修改**（`CLAUDE.md`：bytehost 边界同理）：新增请求字段必须 `#[serde(default)]`，新增错误类别不得改动既有类别的 `code()`。
- `dozer-mcp` 的 `initialize` 应答有 golden（`tests/fixtures/initialize_golden.json`，注释写明与抽库前逐字一致）；本计划**有意**改它，改动只允许新增 `instructions` 一个字段。
- Digger 与 Dozer 共用 `dozer-mcp`/`dozer-browser-use`：改动后要按"libs tag"流程发布，Digger 才能拿到（`docs/releases/` 有先例）；本计划只到 Dozer main，不含发 tag。
- 页面内脚本不得放宽 CSP，不得往页面 DOM 写标记（`browser-use` 的高亮同样只用引擎覆盖层）。
- 日志走 `dozer_core::log_*!`，`dozer-mcp` 里不引入 `tracing`。
- 每个任务单独提交；每个任务结束 `cargo test -p <受影响 crate>` 全绿。

## Review Focus

- 名称含前导/尾随空白、连续空白、全角空格的元素（评级系统菜单就是）：定位应命中，且 `exact=true` 仍然区分大小写。
- 页面里同名元素多个（"财务分析"出现两次）：必须报 `ambiguous_target`，不得悄悄点第一个。
- 面板折叠 / 项目不在前台时的 `navigate`：不得返回成功却不生效。
- `observe` 瘦身后，agent 仍能发现"被截断了"：`truncated` 必须给出总数与返回数。
- 老客户端（不传新字段）拿到的 `observe` 形状与默认行为不变。

---

### Task 1: 区分"元素没找到"与"标签不可用"，并给出候选

**Files:**
- Modify: `crates/dozer-browser-use/src/v2.rs`（`ErrorClassV2` 枚举、`code()`、`retry_policy()`）
- Modify: `crates/dozer-app/src/browser_native/cef.rs:5928`、`cef.rs:6123`（`"not_found"` 映射）
- Modify: `crates/dozer-browser-use/src/locator_v2.js`（未命中时在 message 里带候选）
- Test: `crates/dozer-browser-use/tests/v2_contract.rs`、`crates/dozer-browser-use/tests/locator-smoke.cjs`

**Interfaces:**
- Produces: `ErrorClassV2::ElementNotFound`，`code() == "element_not_found"`，`retry_policy() == RetryPolicyV2::ObserveFirst`；未命中 message 形如 `No element matched role=link name="模型指标"; closest: link "财务分析", link "项目总览"`（至多 5 个，按名称包含/相似度排序）。

- [x] **Step 1: 写失败测试** — `v2_contract.rs`：`element_not_found_is_a_distinct_class`（`ErrorClassV2::ElementNotFound.code() == "element_not_found"`，且 `ErrorClassV2::TargetUnavailable.code()` 仍是 `"target_unavailable"`，序列化往返不变）。`locator-smoke.cjs`：新增用例"未命中时 message 含 `closest:` 且最多 5 个候选"。
- [x] **Step 2: 运行确认失败** — `cargo test -p dozer-browser-use --test v2_contract element_not_found` 应因变体不存在而编译失败；`node crates/dozer-browser-use/tests/locator-smoke.cjs` 应在新用例失败。
- [x] **Step 3: 实现** — 在 `ErrorClassV2` 末尾追加 `ElementNotFound`（追加在末尾，不改序）；两处 `cef.rs` 把 `"not_found"` 改映射到它；`locator_v2.js` 未命中分支收集可交互候选并拼进 message。
- [x] **Step 4: 运行确认通过** — 上述两条命令 + `cargo test -p dozer-app browser_native` 全绿。
- [x] **Step 5: 提交** — `fix(browser-use): report a missed locator as element_not_found with candidates`

### Task 2: 定位器认得出评级系统这类页签

**Files:**
- Modify: `crates/dozer-browser-use/src/locator_v2.js`（名称规整、`a` 的角色回退）
- Modify: `crates/dozer-browser-use/src/observe_v2.js`（`role` 的计算与 locator 保持同一份）
- Test: `crates/dozer-browser-use/tests/locator-smoke.cjs`（新增夹具页：`<ul><li><a> 模型指标</a></li>…</ul>`，`a` 无 `href`）

**Interfaces:**
- Consumes: Task 1 的 `element_not_found` 与候选 message。
- Produces: 名称比较前对元素文本 `trim` 并把连续空白（含全角空格）折叠成单个空格；`exact=true` 仍区分大小写但在规整后比较；无 `href` 的 `<a>` 的 `role` 回退为 `link`。

- [x] **Step 1: 先复现** — 在 `locator-smoke.cjs` 加上述夹具与用例：`locator_text:"模型指标"`、`locator_text:"模型指标", exact:true`、`role:"link", name:"模型指标"` 三种都应命中；`name:"财务分析"` 在夹具里有两处，应得 `ambiguous_target`。**先确认哪几条当前失败**（会话里 `locator_text` 非精确那条未验证）并把结果写进提交信息。
- [x] **Step 2: 运行确认失败** — `node crates/dozer-browser-use/tests/locator-smoke.cjs`。
- [x] **Step 3: 实现** — 在 `locator_v2.js` 抽出一个 `normalizeName(s)` 供 `name`/`label`/`locator_text` 共用；`observe_v2.js` 与 locator 共用同一个 `roleOf(el)`，避免"observe 说是 link、locator 却不认"。
- [x] **Step 4: 运行确认通过** — 同上命令全绿；`cargo test -p dozer-browser-use` 全绿。
- [x] **Step 5: 提交** — `fix(browser-use): normalize names and treat href-less anchors as links in locators`

### Task 3: observe 瘦身

**Files:**
- Modify: `crates/dozer-browser-use/src/v2.rs`（`ActionV2::Observe` 增字段）
- Modify: `crates/dozer-browser-use/src/observe.rs`（应用 `visible_only`/`max_elements`，更新 `truncated`）
- Modify: `crates/dozer-app/src/browser_native/cef.rs`（`include_accessibility=false` 时不取 AX 树）
- Modify: `crates/dozer-mcp/src/server.rs`（`browser_v2_observe` 的参数结构与描述）
- Test: `crates/dozer-browser-use/tests/v2_contract.rs`、`crates/dozer-mcp/tests/browser_v2_observe.rs`（新增）

**Interfaces:**
- Produces（请求新增，全部 `#[serde(default)]`）：`visible_only: Option<bool>`、`max_elements: Option<u32>`、`include_accessibility: Option<bool>`。
- 默认值（**决定**：只改 MCP 入口的默认，不改协议层默认，老客户端不受影响）：MCP 入口 `visible_only=true`、`max_elements=120`、`include_accessibility=false`；协议层不传即沿用旧行为。
- `truncated` 在被 `max_elements`/`visible_only` 裁掉时追加一项：`{kind:"elements", total, returned, reason}`。

- [x] **Step 1: 写失败测试** — `v2_contract.rs`：旧请求 JSON（`tests/fixtures/browser-use-v2-request.json`）不含新字段时仍能解析，且解析出的新字段均为 `None`。`observe.rs` 单元测试：给 200 个元素（其中 80 个 `visible:false`、30 个无名），`visible_only=true, max_elements=50` → 返回 ≤50 个且全部 `visible`，`truncated` 含 `total` 与 `returned`。
- [x] **Step 2: 运行确认失败** — `cargo test -p dozer-browser-use observe`。
- [x] **Step 3: 实现** — 过滤顺序：先 `visible_only`（并丢弃"无名且无 role 的不可见按钮"），再按文档顺序截到 `max_elements`；MCP 入口把默认值填进请求。
- [x] **Step 4: MCP 层测试** — `browser_v2_observe.rs`：用夹具观察结果（≥150 元素）走 MCP 参数默认值，断言序列化后 `< 20 KB` 且含 `truncated`。
- [x] **Step 5: 运行确认通过** — `cargo test -p dozer-browser-use -p dozer-mcp`。
- [x] **Step 6: 提交** — `feat(browser-use): bound observe output for agents`

### Task 4: 导航在面板不可见时不再静默失败，并暴露 v2 `navigate`

**Files:**
- Modify: `crates/dozer-app/src/browser_native/automation.rs`（`apply_tab_action` 的 `Navigate`/`OpenTab`）
- Modify: `crates/dozer-app/src/browser_native/cef.rs`（确认 `ActionV2::Navigate` 的处理；面板不可见时的返回）
- Modify: `crates/dozer-mcp/src/server.rs`（新增 `browser_v2_navigate`；更新 v1 工具描述）
- Test: `crates/dozer-app/src/browser_native/automation.rs` 内单元测试、`crates/dozer-mcp/tests/browser_v2_navigate.rs`（新增）

**Interfaces:**
- Produces: MCP 工具 `browser_v2_navigate { url: String, wait: Option<String>, target_id: Option<String>, generation: Option<u64> }`；面板不可见时返回 `ProjectUnavailable`/`TargetUnavailable` 之外的**明确消息**：`The browser panel is not on screen; ask the person to show it, then navigate again`。

- [x] **Step 1: 先诊断（不写代码）** — 在 `cef.rs` 的 `sync` 里确认：面板折叠（`browser_page_shown` 为假）与"Web 面板不在左右栏"（`browser_desired` 返回空列表）两种情况下，状态里改了 URL 后**哪一步**没有调用 `runtime.navigate`。把结论写进本任务的提交信息；这决定下面两个实现分支里选哪个。
- [x] **Step 2: 写失败测试** — `automation.rs`：对"面板不可见"的状态调用 `Navigate`，断言**不返回** `status:"dispatched"`，而是 `error.code` 为 `panel_not_visible`（v1 沿用字符串错误码）。对可见状态断言行为不变。
- [x] **Step 3: 实现** — 若 Step 1 结论是"引擎同步被跳过"：在同步里对"有待导航的 URL 变化"的标签，即使不可见也执行 `runtime.navigate`（引擎已有后台渲染机制 `background.is_active`），不再报错；否则让 v1 返回上面的明确错误。两种选择在提交信息里写明依据。
- [x] **Step 4: 暴露 v2 `navigate`** — `server.rs` 增加 `browser_v2_navigate`，直接发 `ActionV2::Navigate`（协议里已有，见 `v2.rs`），描述里写明"必须先 `browser_v2_targets` 确认标签"。更新 `browser_use`（v1）工具描述，指向 v2 的导航。
- [x] **Step 5: 运行确认通过** — `cargo test -p dozer-app browser_native -p dozer-mcp`；`tools_list_golden.json` 因新增工具变化，**有意**更新并在提交信息说明。
- [x] **Step 6: 提交** — `fix(browser): navigation either reaches the engine or says why not`

### Task 5: MCP 使用指引（`instructions`）

**Files:**
- Create: `crates/dozer-mcp/src/instructions.rs`（`pub const BROWSER_PLAYBOOK: &str`）
- Modify: `crates/dozer-mcp/src/server.rs`（`get_info` 设置 `instructions`；仅当浏览器工具启用时附带）
- Modify: `crates/dozer-mcp/tests/fixtures/initialize_golden.json`（**有意**新增 `instructions`）
- Test: `crates/dozer-mcp/tests/default_product_golden.rs`、`crates/dozer-mcp/tests/features_gating.rs`

**Interfaces:**
- Consumes: Task 1–4 的错误类别与新工具名（指引里直接引用）。
- Produces: `instructions` 文本，要点（≤ 40 行）：①页面操作要求项目与浏览器面板在屏幕上，否则先请用户展开；②顺序是 `browser_v2_targets` → `browser_v2_observe`（用 `max_elements`）→ 操作 → `browser_v2_wait` → 再 observe 或截图验证；③`element_not_found` 后看 message 里的候选，不要盲重试；④`user_interrupted` 表示用户正在用页面，先观察再写；⑤登录页/验证码/会写数据的按钮（提交、删除、提取、发布）先问用户；⑥截图只在需要看布局时用，且标签必须在屏幕上。

- [x] **Step 1: 写失败测试** — `default_product_golden.rs`：`initialize` 应答新增 `instructions` 且其余字段与旧 golden 逐字一致；`features_gating.rs`：浏览器工具被裁掉的特性组合下 `instructions` 不含 `browser_v2_`。
- [x] **Step 2: 运行确认失败** — `cargo test -p dozer-mcp --test default_product_golden --test features_gating`。
- [x] **Step 3: 实现** — `get_info` 里按 `features` 是否含浏览器工具决定是否设置；文本用中文，与现有工具描述一致。
- [x] **Step 4: 运行确认通过** — `cargo test -p dozer-mcp`。
- [x] **Step 5: 提交** — `feat(mcp): ship a browser usage playbook as server instructions`

### Task 6: 实机验收

> 已完成（2026-12-09）：20/20 通过，脚本 `scripts/cef/run-browser-agent-usability-acceptance.py`，
> 结果与已知限制见 `docs/superpowers/reviews/2026-12-09-browser-agent-usability-acceptance.md`。

**Files:**
- Create: `docs/superpowers/reviews/2026-12-09-browser-agent-usability-acceptance.md`

- [x] **Step 1: 打包安装本分支的 Dozer**（用独立数据目录，不动正式数据）。
- [x] **Step 2: 复刻本次会话的场景**：展开/折叠浏览器面板各一次；打开带无 `href` 页签的页面，用 `locator_text`、`role=link` 点击；故意写错名称看候选；对大页面 observe 看体量；折叠面板后 `navigate` 看提示或生效。
- [x] **Step 3: 用 opencode 在**另一个项目目录**里重复上面几步**（连同归属修复一起验证）。
- [x] **Step 4: 把结果、体量对比（observe 前后字节数）写进验收文档并提交。**

---

## 不在本计划内（有意推迟）

- 坐标点击、observe 带元素盒子、带编号标记的截图（P1）。
- agent 请求展开面板的工具；agent 自有后台标签（P2，需先验证"停放标签截图像素不对"的风险）。
- 项目级域名白名单与 `type_secret` 式敏感值处理（P2，涉及产品决策，单独立项）。
- 发 libs tag 让 Digger 拿到这些改动。

## Self-Review

- **覆盖**：背景 2、3、4、5、6 分别对应 Task 4、1、2、3、5；背景 1 已修。
- **类型一致**：`ErrorClassV2::ElementNotFound` 在 Task 1 定义，Task 5 的指引引用同名 `element_not_found`；`browser_v2_navigate` 在 Task 4 定义，Task 5 引用同名。
- **比例**：6 个任务，代码只给签名、断言与数值，无函数体。
