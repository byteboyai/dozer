# 代码质量与性能整改 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 清掉 2026-12-11 全仓审视发现的机械性 lint、被压制的死代码与违反 CLAUDE.md 的参数列表，修掉每个窗口事件都触发的 webview 池同步开销和 dozerd 的 Mutex 毒化连锁 panic，并把最大的几个巨型函数拆开。

**Architecture:** 按风险从低到高排序：先机械清理（任务 1–3），再两个有实测/测试依据的行为改动（任务 4–5），最后纯结构性拆分（任务 6–8）。每个任务独立可合并、独立可回滚；拆分类任务必须行为保持，靠现有测试兜底。

**Tech Stack:** Rust workspace、iced 0.14、wry、tokio、`cargo clippy`、`scripts/check-log-scope.sh`。

**Spec:** 无独立 spec。依据是本次审视结论（见会话）与 `CLAUDE.md` 的"关键裁决"：参数结构体规则、`dead_code` 不得掩盖、WebView 恒在 iced 之上、日志统一走 `dozer_core::log`。

## Global Constraints

- 工作在分支 `chore/code-quality-pass`，**不得直接在 `main` 上做**；操作前假定随时有并发提交（WorkBuddy 长驻开发），每次提交前先 `git status`/`git diff --cached` 看 staged 全貌，只 `git add` 指定路径。
- **不要在用户工作区用 `git stash`。**
- 每个任务结束的门禁（全部通过才算完成）：`cargo build --workspace`、`cargo test -p <本任务触及的 crate>`、`cargo clippy --workspace --all-targets` 的 warning 数不高于任务开始时、`scripts/check-log-scope.sh`。任务 4/5/6/7/8 结束再跑一次 `cargo test --workspace`。
- 不新增依赖（不引入 `parking_lot`）。
- 日志只用 `dozer_core::log_*!(LOG, ...)`，禁止裸 `tracing::*!`/`eprintln!`。
- 字体、Toast、浮层、预览路由等 CLAUDE.md 裁决不得因重构被改动；`wire` 形状只追加不修改。
- 拆分类任务（6–8）只搬运代码，**禁止同时改行为**；如发现 bug，另记一条，不在拆分提交里修。
- 提交信息末尾加：`Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。

## Review Focus

- webview 池同步优化后，**地址栏导航、网页内跳转、切项目、缩放**仍要触发 `load_url`/`set_bounds`（不能因缓存而漏发）。
- 毒化锁恢复后，被 panic 打断的持锁区间可能留下半更新状态：恢复路径必须记一条 `log_warn!`，不得静默。
- 清理 `dead_code` 时，只被 `#[cfg(test)]` 使用的函数不能直接删（测试会编译失败）；应移到 `#[cfg(test)]` 或给测试专用 `impl`。
- 参数结构体改造后，相邻同类型参数的**语义顺序**不能在改名时被调换（尤其 `cols`/`rows`、起止时间）。
- 拆分 `update_inner`/`window_event` 后，`match` 分支的**先后顺序与提前 `return`** 必须保持（部分分支靠顺序截获消息）。

---

### Task 1: clippy 机械清理

**Files:**
- Modify: 由 `cargo clippy` 指出的文件，主要在 `crates/dozer-app/src/`（`extensions/settings.rs`、`app/update.rs`、`app/todo_execution.rs`、`platform/window_events.rs`、`extensions/project_create.rs`、`chrome/homespace.rs`、`extensions/files/view.rs`、`preview/mod.rs`、`extensions/database/mod.rs`、`extensions/ssh.rs`）

**Interfaces:**
- Consumes: 无
- Produces: workspace 上 `cargo clippy --workspace --all-targets` 除下列"保留项"外 0 warning。保留项由任务 2/3 处理：`dead_code` 相关、`too_many_arguments`。

- [ ] **Step 1: 记录基线**

Run: `cargo clippy --workspace --all-targets --message-format=short 2>&1 | grep -c 'warning:'`
Expected: 一个数字（约 120），写进提交信息。

- [ ] **Step 2: 自动修复安全项**

Run: `cargo clippy --workspace --all-targets --fix --allow-dirty --allow-staged`
然后 `git diff --stat` 检查只改了预期文件；不得出现 `Cargo.lock` 以外的非 `.rs` 改动。

- [ ] **Step 3: 手工处理自动修不了的**
  - `automation.rs:15`、`theme/region.rs:501`：给过于复杂的类型起 `type` 别名，别名放在使用处同文件顶部。
  - `chrome/homespace.rs:608-611`、`extensions/files/view.rs:191-194`：文档列表缩进。
  - 4 处 `field assignment outside of initializer`：改为结构体更新语法 `Foo { x, ..Default::default() }`。
  - 4 处 `items after a test module`：把测试模块移到文件末尾。

- [ ] **Step 4: 验证**

Run: `cargo clippy --workspace --all-targets --message-format=short 2>&1 | grep 'warning:' | grep -vE 'never used|too many arguments|dead_code'`
Expected: 无输出。再跑 `cargo test -p dozer-app` 全绿。

- [ ] **Step 5: Commit**

```bash
git add -u crates
git commit -m "chore(lint): clear mechanical clippy warnings"
```

---

### Task 2: 移除 `dead_code` 压制

**Files:**
- Modify: 文件级 `#![allow(dead_code)]` 的 10 个文件：`crates/dozer-panel-preview/src/{webview_protocol,code_host}.rs`、`crates/dozer-preview-core/src/{recovery,backend,loading,startup,large_text,file_policy,resources}.rs`、`crates/dozer-panel-conversations/src/fakes.rs`
- Modify: 条目级 `#[allow(dead_code)]`（54 处，集中在 `dozer-panel-preview/src/pane.rs` 15、`dozer-app/src/extensions/file_history.rs` 9、`dozer-panel-project/src/state.rs` 5、`dozer-app/src/app/locale.rs` 5）
- Modify: clippy 已确认未使用的：`workspace/preview_panel.rs:202`（`preview_pane_tabular_action`、`preview_find_set_webview_state`）、`workspace/state.rs:1554`（`preview_tab_first_mut`）

**Interfaces:**
- Consumes: 任务 1 结束后的干净 clippy 基线。
- Produces: 仓库中不再有文件级 `#![allow(dead_code)]`；条目级只剩带一行理由注释的（例如 FFI/serde 字段）。

- [ ] **Step 1: 去掉一个文件的 allow，编译，看 warning 清单**

逐文件做（从 `dozer-preview-core` 开始）：删 `#![allow(dead_code)]`，`cargo build -p <crate>`，收集 `never used`。

- [ ] **Step 2: 对每个未使用项三选一**
  - 无任何调用者（含测试）→ 删除。
  - 只有 `#[cfg(test)]` 调用者 → 加 `#[cfg(test)]`。
  - 是公开 API 且 crate 对外导出 → 确认是 `pub` 后警告自然消失；否则按上两条处理。
  - 保留的必须在原位写一行 `// 保留原因:...`，并改用条目级 `#[allow(dead_code)]`。

- [ ] **Step 3: 每清完一个 crate 跑 `cargo test -p <crate>` 与 `cargo build --workspace`**

Expected: 全绿。

- [ ] **Step 4: 验证总数**

Run: `grep -rn '#!\[allow(dead_code)\]' crates --include='*.rs' | wc -l`
Expected: `0`。条目级数量显著下降（目标 ≤ 15，且每个有理由注释）。

- [ ] **Step 5: Commit（每个 crate 一个提交）**

```bash
git add crates/dozer-preview-core
git commit -m "chore(preview-core): drop blanket allow(dead_code) and remove unused items"
```

---

### Task 3: 长参数列表改具名结构体

**Files:**
- Modify: 28 处 `#[allow(clippy::too_many_arguments)]`，优先处理**有相邻同类型参数**的：`crates/dozerd/src/server.rs`（275、327、498、898、1843）、`task_processor.rs`（69、195）、`summary_jobs.rs`（450、736）、`crates/dozer-client/src/lib.rs`（352、376、1104）、`crates/dozer-app/src/platform/confirm_overlay.rs:96`（8 参，当前直接触发 clippy）、`platform/group_create_overlay.rs:80`、`chrome/topbar.rs:722`
- 保留不动：已带"边界合理"注释且参数异质的 `extensions/database/update.rs:69`、`database/load.rs:256`（`PanelUpdate` 风格签名）

**Interfaces:**
- Consumes: CLAUDE.md 规则：≥7 参数且有多个同类型相邻参数 → 具名字段结构体；带闭包字段时用结构体泛型参数承载，不用 `Box<dyn Fn>`。
- Produces: 每个被改函数对应一个 `<Fn>Args`（或语义更准的名字）结构体，与函数同文件；调用点用字段名构造。

- [ ] **Step 1: 为每个站点判断是否需要改**

相邻同型参数 ≥2 对 → 改；参数天然异质（如 `&State, &mut Host, Msg, Id, ...`）→ 保留 `allow`，补一行理由注释。

- [ ] **Step 2: 先改 `confirm_overlay.rs:96`**（唯一触发 clippy 的）

新增 `struct ConfirmOverlayArgs<'a> { ... }`，字段名与原参数名一致；原函数改为接收它。编译并跑 `cargo test -p dozer-app`。

- [ ] **Step 3: 按 crate 依次改 dozerd、dozer-client、其余**

每个 crate 改完 `cargo test -p <crate>`。注意 `dozer-client/src/lib.rs` 属公开 API：若签名变化影响 `dozer-mcp`/`dozer-app`，同一提交内改完调用点。

- [ ] **Step 4: 验证**

Run: `grep -rn 'too_many_arguments' crates --include='*.rs' | grep -v '///'` 
Expected: 剩余的每一处旁边都有理由注释。`cargo clippy --workspace --all-targets` 无 `too many arguments`。

- [ ] **Step 5: Commit（按 crate 分提交）**

```bash
git add crates/dozerd
git commit -m "refactor(dozerd): replace long positional arg lists with named structs"
```

---

### Task 4: webview 池同步去重（性能）

**Files:**
- Modify: `crates/dozer-app/src/runtime.rs:315`（`sync_webview_pool`，485-512 行的已存在分支）
- Modify: `crates/dozer-app/src/platform/window_events.rs:1170`（`sync_previews`）及其调用点 3674、3756、5434
- Test: `crates/dozer-app/src/runtime.rs` 底部测试模块

**Interfaces:**
- Consumes: 现有 `PoolSyncOutcome`、`WebviewSpec`、池类型 `HashMap<usize, (wry::WebView, String)>`。
- Produces: 纯函数 `fn bounds_or_visibility_changed(prev: Option<&AppliedState>, next: &AppliedState) -> bool`，其中 `struct AppliedState { x: f64, y: f64, w: f64, h: f64, visible: bool }`（`PartialEq`）。池值扩展为带 `last_applied: Option<AppliedState>` 的命名结构体 `PoolEntry { view, loaded_url, last_applied }`，以 `type`/结构体替换元组。

- [ ] **Step 1: 先量，写下基线**

在 `window_event` 尾部 `sync_previews()` 前后临时用 `std::time::Instant` 记录耗时，`CursorMoved` 触发时输出到 `dozer_core::log_debug!`。开 `RUST_LOG=dozer::module::runtime=debug` 在有预览 webview 的项目里晃动鼠标 10 秒，记录平均耗时与调用次数。**把数字写进提交信息。** 若耗时 < 50µs，则本任务降级为只做 Step 3（零风险项）并跳过 Step 4–6。

- [ ] **Step 2: 写失败测试**

在 `runtime.rs` 测试模块：
```rust
#[test] fn unchanged_applied_state_is_not_reapplied()   // prev == next → false
#[test] fn moved_bounds_are_reapplied()                  // x 变化 → true
#[test] fn visibility_flip_is_reapplied()                // visible 变化 → true
#[test] fn first_application_always_applies()            // prev == None → true
```
Run: `cargo test -p dozer-app runtime::tests::unchanged_applied_state` → FAIL（函数未定义）。

- [ ] **Step 3: 零风险项——`view.url()` 只在需要时调用**

`runtime.rs:498` 的条件是 `current != spec.url && *loaded_url != spec.url` 的合取。改为先判 `*loaded_url != spec.url`，为真时才调 `view.url()`。语义等价（合取交换律），去掉每次同步每个 webview 的一次 AppKit 查询。

- [ ] **Step 4: 实现 `bounds_or_visibility_changed` 与 `PoolEntry`**

把池元组替换为 `PoolEntry`（grep `webviews` 的所有使用点一并改）。`set_bounds`/`set_visible` 仅在 `bounds_or_visibility_changed` 为真时调用，并更新 `last_applied`。**新建 webview、`load_url` 后、缩放变化后必须把 `last_applied` 置 `None`**（强制下一次下发）。

- [ ] **Step 5: 跑测试与手工回归**

Run: `cargo test -p dozer-app` 全绿。手工：打开项目 → 文件预览 → 拖窗口缩放 → 切页签 → 切项目 → ⌘+/⌘- 缩放 → 浏览器面板地址栏导航 → 网页内点链接跳转，每项预览位置与内容正确。

- [ ] **Step 6: 复测耗时并对比 Step 1，去掉临时计时代码，Commit**

```bash
git add crates/dozer-app/src/runtime.rs crates/dozer-app/src/platform/window_events.rs
git commit -m "perf(webview): skip redundant bounds/visibility/url FFI calls in pool sync"
```

---

### Task 5: dozerd 的 Mutex 毒化防护

**Files:**
- Create: `crates/dozer-core/src/sync.rs`（并在 `lib.rs` 导出 `pub mod sync;`）
- Modify: `crates/dozerd/src/{session,summary_jobs,transcripts/mod,group_store,ingestion,todo,group_service,registry}.rs` 中的 `lock().unwrap()`/`lock().expect(..)`
- Test: `crates/dozer-core/src/sync.rs` 内测试模块

**Interfaces:**
- Consumes: `dozer_core::log_warn!`、`dozer_core::scope!`
- Produces:
```rust
pub trait LockRecover<T> {
    /// 加锁；若锁已被 panic 毒化，记一条 warn 并返回内部 guard，不 panic。
    fn lock_recover(&self, what: &'static str) -> std::sync::MutexGuard<'_, T>;
}
impl<T> LockRecover<T> for std::sync::Mutex<T> { ... }
```

- [ ] **Step 1: 写失败测试**

```rust
#[test] fn lock_recover_returns_guard_after_poison() {
    // 线程持锁 panic → 毒化；lock_recover 仍返回 guard 且可读到数据
}
#[test] fn lock_recover_on_healthy_mutex_is_plain_lock() { ... }
```
Run: `cargo test -p dozer-core sync::` → FAIL（未定义）。

- [ ] **Step 2: 实现 `LockRecover`**

`self.lock().unwrap_or_else(|e| { log_warn!(LOG, "锁被毒化,按现有数据继续: {what}"); e.into_inner() })`。`LOG` 用 `dozer_core::scope!(LOG, module, "sync")`。

- [ ] **Step 3: 替换 dozerd 生产代码里的 `lock().unwrap()/expect()`**

逐文件替换并给出 `what`（如 `"session.pty_pool"`）。**只改生产代码，测试模块里的 `.unwrap()` 不动。** 文件优先级按数量：`session.rs`(26) → `summary_jobs.rs`(25) → `transcripts/mod.rs`(20) → `group_store.rs`(20) → `ingestion.rs`(15) → `todo.rs`(14) → `group_service.rs`(12) → `registry.rs`(10)。

- [ ] **Step 4: 验证**

Run: `cargo test -p dozer-core -p dozerd` 全绿；`scripts/check-log-scope.sh` 通过。
Run: 统计 `lock().unwrap()` 在上述 8 个文件生产段的剩余数量，Expected: 0。

- [ ] **Step 5: Commit**

```bash
git add crates/dozer-core crates/dozerd
git commit -m "fix(dozerd): recover from poisoned mutexes instead of cascading panics"
```

---

### Task 6: 轮询式 `thread::sleep` 复核

**Files:**
- Modify（视调查结果）: `crates/dozerd/src/session.rs:169,346,477,1048`；`crates/dozer-app/src/browser_native/cef.rs:1493,7464,7615`

**Interfaces:**
- Consumes: 无
- Produces: 每处 sleep 要么被事件/通道/条件变量替换，要么留下一行说明"为何必须轮询、上限多少"的注释。

- [ ] **Step 1: 逐处判定运行线程**

读每处上下文：是否在 tokio worker（async fn 内）、UI/主线程、还是独立 `std::thread`。**在 async 内或主线程 → 必须处理；在独立线程内 → 通常保留。**

- [ ] **Step 2: 对必须处理的处写复现测试或计时证据**

能用通道替换的，先写覆盖"消息到达后在 X ms 内被处理"的测试（现状 FAIL 或临界），再替换；不能写测试的在提交信息里写明理由。

- [ ] **Step 3: 替换或注释，跑 `cargo test -p dozerd -p dozer-app`，Commit**

```bash
git add crates/dozerd/src/session.rs crates/dozer-app/src/browser_native/cef.rs
git commit -m "refactor: replace/document polling sleeps"
```

---

### Task 7: 拆分 `update_inner`（2187 行）

**Files:**
- Modify: `crates/dozer-app/src/app/update.rs:217`
- Create: `crates/dozer-app/src/app/update/` 下按消息域的子模块（域划分由 `Message` 枚举现有分组决定，例如 `preview.rs`、`project.rs`、`workspace.rs`、`overlay.rs`；每个文件 < 800 行）

**Interfaces:**
- Consumes: 现有 `App::update_inner(&mut self, message: Message) -> Task<Message>` 及其所有分支。
- Produces: `update_inner` 缩减为路由：`match message { Message::Preview(m) => self.update_preview(m), ... }`；子函数签名统一为 `fn update_<domain>(&mut self, message: <DomainMsg>) -> Task<Message>`。对外行为与消息处理顺序不变。

- [ ] **Step 1: 建立行为基线**

Run: `cargo test -p dozer-app 2>&1 | tail -5`，记录通过数。

- [ ] **Step 2: 画分支地图**

列出 `update_inner` 顶层 `match` 的所有分支，标出：(a) 有提前 `return`/`take()` 截获顺序依赖的分支；(b) 按域归类。把地图写在子模块 `mod.rs` 顶部注释里（Review Focus 的第 5 条）。

- [ ] **Step 3: 一次抽一个域**

每次只搬一个域：原样移动代码为 `fn update_<domain>`，原分支改成一行调用，`cargo test -p dozer-app` 通过后立即提交。**不改任何逻辑、不顺手重命名。**

- [ ] **Step 4: 重复 Step 3 直到 `update_inner` ≤ 300 行**

- [ ] **Step 5: 验证**

Run: `cargo test -p dozer-app`，通过数与基线一致；`cargo clippy --workspace --all-targets` 无新增 warning。

- [ ] **Step 6: Commit（每个域一个提交）**

```bash
git add crates/dozer-app/src/app
git commit -m "refactor(app): extract <domain> handling out of update_inner"
```

---

### Task 8: 拆分 `window_event` / `on_window_event` / `cef.rs::run_v2`

**Files:**
- Modify: `crates/dozer-app/src/platform/window_events.rs`（`window_event` 3697、`on_window_event` 357、`dispatch` 2460）
- Modify: `crates/dozer-app/src/browser_native/cef.rs`（`run_v2` 4085；文件 10202 行）
- Create: `crates/dozer-app/src/platform/window_events/` 与 `crates/dozer-app/src/browser_native/cef/` 子模块

**Interfaces:**
- Consumes: 现有 `impl` 块与 `WindowEvent`/CEF 命令分发。
- Produces: `window_event` 按 `WindowEvent` 变体（`CursorMoved`/`MouseInput`/`KeyboardInput`/`Resized`/`RedrawRequested`…）分发到同文件夹内的 `on_<event>` 方法；`cef.rs` 按"命令 / 事件 / 生命周期"拆为 3–4 个子模块，`run_v2` 变成分发器。

- [ ] **Step 1: 记录基线**：`cargo test -p dozer-app` 通过数；`window_event` 尾部收口序列（`sync_previews` → `apply_pending_focus` → `apply_pending_zoom_toggle`）原样保留在分发函数里，**不得下沉到子函数**（否则提前 return 会跳过收口）。

- [ ] **Step 2: 先拆 `window_event`**，一次一个事件变体，规则同任务 7 Step 3。

- [ ] **Step 3: 再拆 `on_window_event`、`dispatch`**。

- [ ] **Step 4: 拆 `cef.rs`**：先只做"整块移动文件"（不改函数体），`pub(super)` 暴露；`cargo build` + `cargo test -p dozer-app`；然后再拆 `run_v2`。CEF 相关改动需手工回归：打开浏览器面板、导航、截图、下载、对话框、DevTools 各一次。

- [ ] **Step 5: 验证并 Commit（每步一个提交）**

Run: `cargo test --workspace`；`cargo clippy --workspace --all-targets` 无新增 warning。

```bash
git add crates/dozer-app/src/platform crates/dozer-app/src/browser_native
git commit -m "refactor(platform): split window_event by event variant"
```

---

## 收尾

- [ ] 全部任务完成后：`cargo build --workspace`、`cargo test --workspace`、`cargo clippy --workspace --all-targets`、`scripts/check-log-scope.sh`、`scripts/check-shared-deps.sh`。
- [ ] 把最终 clippy warning 数、`dead_code` 压制数、`too_many_arguments` 压制数、`update_inner` 行数、任务 4 的前后耗时写进 PR 描述。
- [ ] 合并前核对 `git log main..HEAD` 与并发提交是否冲突。
