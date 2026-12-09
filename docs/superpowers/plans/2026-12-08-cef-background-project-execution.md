# 后台项目浏览器执行 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**状态（2026-12-08）：已完成**，合入 `main`（`17fec560` 实机通过，见验收记录「后台项目执行实机验收」）。复选框已于 2026-12-09 按提交回填：任务 1 `711f9eb0`…`ad8310ab`，任务 2 `4c257b99`，任务 3 `8cde5188`，任务 3b `c5c7ba2d`，任务 4 `09dfe4c8`。

**Goal:** 用户停在别的项目时，agent 仍能观察和操作原项目里**本次启动后已打开过**的浏览器页面。

**Architecture:** 后台页面本来就保留着（只是隐藏），原生 v2 的 observe/输入已按请求的 scope 找 target
（`resolve_native_target`，`cef.rs`）。拦住后台执行的只有 `run_v2` 里三处 `self.current != Some(context)`
（页签列表、对话框、下载），而 MCP 在没给 target 时先查页签列表，于是全部失败。所以工作是：先验证隐藏页面真能接收
输入，再放开三处判断，并堵住放开后才会出现的串项目问题（默认页签、弹出新页签）。

**Tech Stack:** Rust；`crates/dozer-app/src/browser_native/cef.rs`（`--features cef-browser`）、`app/update.rs`。

**Spec:** `docs/superpowers/specs/2026-11-16-dozer-cef-browser-use-design.md` A07；
范围裁决见 `docs/superpowers/plans/2026-12-08-cef-remaining.md` D1。

## Global Constraints

- 范围（用户 2026-12-08）：能观察和操作已打开过的页面；**隐藏页面截图维持拒绝**（`hidden_capture_refusal` 不改）。
- 非目标：为本次启动后没打开过的项目创建页面；后台导航/开关页签（只有 legacy `browser_use` 提供，保持
  `context_changed`）；后台「等待用户」的跨项目通知；Global scope 的访问规则不变。
- 项目 MCP 只能碰本项目的 target / 对话框 / 下载。
- 后台操作不得改变用户当前看到的项目、面板、页签或键盘焦点。
- 日志走 `dozer_core::log_*!`；wire 形状不改。
- 验收包从干净 worktree 构建（无本地 bytehost `[patch]`）。

## Review Focus

- 后台页面点击打开 `target=_blank` / `window.open`：新页签必须进**页面所属项目**，不是用户正在看的项目（任务 3）。
- 后台项目有多个页签：不给 target 时应落在用户最后看的那个，不是任意一个（任务 2）。
- 请求别的项目的对话框/下载 id：仍然拒绝（任务 2 的测试）。
- 后台页面弹 `alert`/`confirm`：能列出并处理，不弹出盖在当前项目上的原生窗口（任务 4 实机）。
- 用户在项目 A 手动输入后切走：agent 重新 observe 即可继续写——这是现有语义，任务 4 记录实际表现，不改。

---

### Task 1: 探针——隐藏页面能否接收输入

不改产品代码。同一项目内非当前页签就是隐藏页面，现在带 `target_id` 就能操作，用它验证。

**Files:** Create `scripts/cef/run-hidden-input-acceptance.py`（沿用 `_gui_harness.py`，写法同 `run-takeover-acceptance.py`）

- [x] **Step 1:** 开两个页签，对**非当前**页签依次做 `observe`、`click`、`fill`、`type`、`press_key`、`select`、
  `scroll`、`wait`（text_contains）、`drag`；每项用页面回报值断言副作用确实发生（点击计数 +1、字段值等），
  并记录耗时。另加一项：页面用 `requestAnimationFrame` 与 `setTimeout` 各延后改一段文字，`wait` 能否等到。
- [x] **Step 2:** 运行，结果写入 `docs/superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md`
  新节（通过/超时/无副作用逐项列出，带 commit 与 `git_dirty`）。
- [x] **Step 3: 判定。** 全部通过 → 继续任务 2。有失败 → **停下，把失败项报给用户**，不要自行加变通
  （例如临时取消隐藏会破坏截图拒绝与接管判断）。
- [x] **Step 4: Commit** `test(cef): probe Browser Use input on hidden pages`

### Task 2: 页签列表、对话框、下载按 scope 提供

**Files:** Modify `crates/dozer-app/src/browser_native/cef.rs`（`run_v2` 三处判断、`sync`、`hide_all`）；Test 同文件 `mod tests`

**Interfaces:**
- Produces: `fn scope_available(targets: &HashMap<TargetKey, TargetIdentity>, current: Option<Context>, wanted: Context) -> bool`
  —— `wanted == current` 或 `targets` 里有该 context 的条目。
- Produces: `CefBackend.last_active: HashMap<Context, usize>` 与
  `fn default_tab_flag(key: TargetKey, current: Option<Context>, last_active: &HashMap<Context, usize>, engine_active: bool) -> bool`
  —— 前台项目沿用引擎的 `active`；后台项目为 `last_active[context] == key.tab`。

- [x] **Step 1: 失败测试**
  - `a_background_project_with_a_page_is_available`：current=p2，targets 有 p1 → `scope_available(p1)` 为 true。
  - `a_project_never_opened_stays_unavailable`：targets 无 p3 → false。
  - `background_default_tab_is_the_one_last_shown`：current=p2，`last_active[p1]=1` → p1 的 tab 1 为 true、tab 0 为 false。
- [x] **Step 2:** `cargo test -p dozer-app --features cef-browser background` → 编译失败（函数不存在）。
- [x] **Step 3:** 实现两个函数；`sync` 里遇到 `visible` 的 spec 时写 `last_active`；页签移除时清掉对应项。
  三处判断改为 `!scope_available(..)`，错误类别仍是 `ProjectUnavailable`，文案
  `"The requested project has no open browser page"`。对话框与下载的归属过滤（`target_ref_of` 按 context）不动，
  并补测试断言别的项目的 id 查不到。
- [x] **Step 4:** `cargo test -p dozer-app --features cef-browser` 与 `cargo test -p dozer-app` 全过；
  `cargo clippy --all-targets -p dozer-app --features cef-browser` 无新告警。
- [x] **Step 5: Commit** `feat(browser): serve tabs, dialogs and downloads of background projects`

### Task 3: 页面弹出的新页签进所属项目

**Files:** Modify `cef.rs`（`BrowserEvent::NewTabRequested`）、`app/message.rs`、`app/update.rs`；Test `update.rs` 既有测试模块或 `cef.rs`

**Interfaces:**
- Produces: `#[cfg(feature = "cef-browser")] Message::BrowserCefNewWindow { context: crate::browser_native::Context, url: String }`。
  wry 路径继续用 `Message::BrowserNewWindow(url)`，行为不变。

- [x] **Step 1: 失败测试** `popup_from_a_background_project_opens_there`：两个项目、焦点在 B，处理
  context=A 的消息后，A 的页签数 +1、B 不变、焦点仍在 B。`context.home` 时进 `home_browser`。
  （若 `App` 没有可用的测试构造，抽纯函数 `fn popup_destination(context: Context) -> PopupDestination { Home, Project(i64) }`
  测路由，并在任务 4 实机验证落点。）
- [x] **Step 2:** 运行确认失败。
- [x] **Step 3:** `cef.rs` 改发新消息；`update.rs` 按 context 的 `project_id` 路由（用 `with_project`，不是
  `with_focused_project`）；项目已关闭则丢弃并记一条 `log_info!`。opener 记录逻辑不变。
- [x] **Step 4:** 两套 feature 测试与 clippy 通过。
- [x] **Step 5: Commit** `fix(browser): open a page's popup in its own project`

### Task 3b: 按需让后台页面保持渲染（用户 2026-12-08 选定）

**Files:** Modify `cef.rs`（`run_v2`、`sync`、`hide_all`、`poll`、`cef_timed_poll_interval`）；Test 同文件

**Interfaces:**
- Produces: `struct BackgroundRender`，`touch(key, until: Instant)`（只延后不提前）、`is_active(key, now) -> bool`、
  `take_expired(now) -> Vec<TargetKey>`、`next_expiry() -> Option<Instant>`、`forget(key)`。
- 空闲时长常量 `BACKGROUND_RENDER_IDLE = 30s`；`until = 请求截止时间 + BACKGROUND_RENDER_IDLE`。
- 页面呈现三态：可见 / 后台渲染（原生视图不隐藏、移到窗口外、`set_hidden(false)`）/ 隐藏。

- [x] **Step 1: 失败测试** `background_render_lasts_until_idle_and_is_never_shortened`、`expired_pages_are_returned_once`。
- [x] **Step 2:** 实现；移到窗口外前，若窗口的 first responder 在该视图内，交还给父视图（按键不得进看不见的页面）。
- [x] **Step 3:** 探针脚本改为期望 12 项全过（`observe` 前页面为 hidden，操作后为 visible），打包运行。
- [x] **Step 4: Commit** `feat(browser): render a background page while an agent is using it`

### Task 4: 实机验收与收口

**Files:** Modify 验收记录、`docs/user_guide/browser-use.md`、`2026-12-08-cef-remaining.md`

- [x] **Step 1:** 干净 worktree 打包。用户停在项目 B，agent 对项目 A 做：页签列表、observe、click、fill、
  wait、`target=_blank` 点击、`confirm` 对话框处理、截图（应拒绝）。
- [x] **Step 2:** 用户确认：界面没跳转、B 里的输入没被打断、没有原生窗口弹出；切回 A 后副作用可见、
  新页签在 A。再验：A 里手动输入后切走，agent 直接写被拒、observe 后可写。
- [x] **Step 3:** 记录结果；用户指南写明「可在后台观察和操作本次启动后打开过的页面；不能截图、不能导航；
  需要你处理时 agent 会收到错误，界面不会跨项目提醒」。全部通过才把 A07 记为通过。
- [x] **Step 4:** `cargo fmt --check`、`bash scripts/check-log-scope.sh`、`python3 scripts/audit/check_panel_boundary.py` 通过。
- [x] **Step 5: Commit** `docs(cef): record background project execution`
