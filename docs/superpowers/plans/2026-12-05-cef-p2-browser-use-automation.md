# CEF P2：Browser Use 自动化补齐 Implementation Plan

> **状态：已被 [`2026-12-08-cef-remaining.md`](2026-12-08-cef-remaining.md) 取代，保留作历史记录。** 本文件里的复选框没有随进度勾选，**不代表进度**；现行状态和证据看 `remaining.md` 与验收记录。

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 补齐 B02–B06 剩余的自动化能力（条件等待、drag、iframe 内 ref、depth>1 frame 输入、click 修饰键、多选 `<select>`），让 B02–B06 每一行都有真实引擎证据。

**Architecture:** 契约层 `ActionV2` 已有 `Wait`/`Drag`，但 `crates/dozer-app/src/browser_native/cef.rs` 的 native v2 分发把它们落到「This action is not wired in the native v2 path」。本计划沿用既有路径：MCP 参数结构 → `ActionV2` → `cef.rs` 的 `start_native_input`/`PendingNativeInput` 状态机 → CDP `Input.*`；验收沿用 `scripts/cef/run-v2-locators-acceptance.py` 的隔离 GUI+daemon+MCP 框架。不新增线上形状，只追加字段。

**Tech Stack:** Rust（dozer-browser-use / dozer-mcp / dozer-app `cef-browser` feature）、CDP、Python 验收脚本。

**Spec:** `docs/superpowers/specs/2026-11-16-dozer-cef-browser-use-design.md`（§8 自动化执行机制、B02–B06）；总览计划 `docs/superpowers/plans/2026-11-16-dozer-cef-browser-use.md` T5/T7。

## Global Constraints

- 不得靠 `el.click()` 或伪造 input/change 事件作为通用成功兜底（T5 既有约束）；输入一律走 CDP `Input.*`。
- 已提交的动作**不得自动重放**；定位阶段允许有界重查，派发后超时报 `unknown_after_dispatch`。
- 线上形状只追加字段（`#[serde(default)]`），不改既有字段含义，不重生成历史 golden。
- `dozer-browser-use`、`dozer-core`、`dozerd`、`dozer-mcp` 的依赖闭包保持无 CEF。
- 新增 MCP 工具必须登记 `crates/dozer-mcp/src/features.rs`（曾因漏登记出现 `-32602 tool not found`）。
- 日志走 `dozer_core::log_*!`，`dozer-app` 内禁裸 `eprintln!`；提交前 `cargo fmt --check`、`bash scripts/check-log-scope.sh`、`python3 scripts/audit/check_panel_boundary.py` 必须绿。
- 证据纪律：验收脚本结果必须带 `git_dirty`、`binaries_newer_than_sources`、commit；脏树/旧二进制的结果不得作为勾选依据。
- 不 bump 产品版本、不发布 tag、不替换 `/Applications`；构建验证用 `DOZER_SKIP_BUMP=1 DOZER_CEF=1 scripts/build-macos-app.sh release`。

## Review Focus

- 元素在等待期间被 DOM 整体替换：`element_visible` 必须按 locator 重查，不能绑死旧节点；预期超时报 `timeout` 而不是误判成功。
- `wait` 与用户接管并发：用户接管期间 wait 应被取消为 `user_interrupted`，不继续轮询。
- `drag` 的 `from`/`to` 一个不可见或被遮挡：必须在**任何鼠标事件派发前**失败，不能留下按下未释放的鼠标状态。
- `drag` 中途超时/取消：必须发 `mouseReleased` 收尾，否则页面残留拖拽态。
- iframe 内元素 ref 在 frame 重新导航后重放：必须 `stale_element`，不得点到新页面同位置元素。
- 同一 `request_id` 重复提交 drag/wait：只执行一次（幂等）。

---

## 文件结构

| 文件 | 责任 |
|---|---|
| `crates/dozer-browser-use/src/v2.rs` | `ActionV2::Click` 追加 `modifiers`；`WaitConditionV2` 已够用（不改） |
| `crates/dozer-mcp/src/server.rs` + `features.rs` | 新增 `browser_v2_wait`、`browser_v2_drag`；`BrowserV2ClickParams` 追加 `modifiers` |
| `crates/dozer-app/src/browser_native/cef.rs` | wait 轮询状态、drag 序列、frame 内 ref 解析、修饰键 |
| `crates/dozer-mcp/tests/browser_v2_input.rs` | 参数映射与拒绝类集成测试（沿用既有 daemon-stub 方式） |
| `scripts/cef/run-v2-locators-acceptance.py` | 新增 fixture 页与真机断言 |
| `docs/superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md` | 回填 B02–B06 |

---

### Task 1: 条件等待 `browser_v2_wait`（B06）

**Files:**
- Modify: `crates/dozer-mcp/src/server.rs`（新增 `BrowserV2WaitParams` 与 `browser_v2_wait`）、`crates/dozer-mcp/src/features.rs`
- Modify: `crates/dozer-app/src/browser_native/cef.rs`（`ActionV2::Wait` 分支 + 轮询状态）
- Test: `crates/dozer-mcp/tests/browser_v2_input.rs`；`crates/dozer-app/src/browser_native/cef.rs` 内 `#[cfg(test)]`
- Modify: `scripts/cef/run-v2-locators-acceptance.py`

**Interfaces:**
- Produces: MCP 工具 `browser_v2_wait`，参数 `BrowserV2WaitParams { condition: String /* element_visible|element_hidden|text_contains|url_matches|document_ready */, css|element|role|name|label|locator_text|exact（同 click 的定位字段，仅元素类条件用）, text: Option<String>, pattern: Option<String>, state: Option<String> /* interactive|complete */, timeout_ms: Option<u64>, frame: Option<String>, target_id, generation }`，映射到既有 `ActionV2::Wait { condition: WaitConditionV2, timeout_ms }`。
- Consumes: `optional_input_locator` / `input_target`（`server.rs` 已有，click/scroll 在用）。

- [ ] **Step 1: 写失败的集成测试** `wait_maps_each_condition_to_actionv2`：对五种 condition 各发一次，断言 daemon stub 收到的 `ActionV2::Wait` 的 `condition` 变体与字段；`wait_rejects_missing_condition_fields`：`text_contains` 缺 `text`、`url_matches` 缺 `pattern`、`document_ready` 的 `state` 不是 `interactive|complete`、元素类条件缺定位字段，全部 `invalid_params`；`wait_rejects_half_target_pair`。
- [ ] **Step 2: 跑测试确认失败** `cargo test -p dozer-mcp --test browser_v2_input wait_ -- --nocapture`，预期 FAIL（工具不存在）。
- [ ] **Step 3: 实现 `browser_v2_wait`**（`server.rs`）并登记 `features.rs`；`timeout_ms` 缺省沿用规格 §9 默认预算，且不超过 `deadline_ms`。
- [ ] **Step 4: 跑测试确认通过**，同命令，预期 PASS。
- [ ] **Step 5: 写 host 单测** `wait_poll_stops_at_deadline_and_reports_timeout`、`wait_is_cancelled_by_takeover`、`wait_element_visible_requeries_locator_each_tick`（用现有 cef.rs 测试里的 fake runtime/clock 方式；先读 `cef.rs` 里 `failed_creation_waits_for_backoff_or_an_explicit_retry` 的写法对齐）。
- [ ] **Step 6: 实现 `ActionV2::Wait` 分支**：新增 `PendingNativeWait`（与 `PendingNativeInput` 并列，含 `identity/key/target/document_id/condition/deadline/next_poll`）；每次泵 tick 到期时用既有 `locator_v2.js` 或 `Runtime.evaluate` 重查（`url_matches` 用宿主已维护的当前 URL，`document_ready` 读 `document.readyState`），满足即返回 `Completed`；document 换代时对元素类条件按**新 document 重查**而不是失败（等 SPA 跳转是主用例），但 `target` 身份变化报 `target_unavailable`。读为只读，不入「已派发写」语义。
- [ ] **Step 7: 跑 host 测试** `cargo test -p dozer-app --features cef-browser browser_native::`，预期全绿。
- [ ] **Step 8: 真机 fixture**：脚本新增 `/wait` 页（延迟 800ms 出现元素、延迟隐藏元素、延迟改文本、pushState 改 URL、延迟 DOM 整体替换），断言五种条件各成功一次；超时条件返回 `timeout` 且耗时在 `timeout_ms±500ms`；DOM 替换后仍能等到新节点。
- [ ] **Step 9: 提交** `git add` 上述文件；`git commit -m "feat(browser): wire v2 conditional wait"`，commit 前先 `git diff --cached --stat` 看全貌。

---

### Task 2: `browser_v2_drag`（B05）

**Files:**
- Modify: `crates/dozer-mcp/src/server.rs`、`features.rs`
- Modify: `crates/dozer-app/src/browser_native/cef.rs`（`NativeInputAction::Drag` + 序列）
- Test: `crates/dozer-mcp/tests/browser_v2_input.rs`、cef.rs 单测
- Modify: `scripts/cef/run-v2-locators-acceptance.py`

**Interfaces:**
- Produces: `BrowserV2DragParams { from_*: 定位字段组, to_*: 定位字段组, frame: Option<String>, target_id, generation }`（`from_`/`to_` 前缀版的 css/element/role/name/label/locator_text/exact），映射到既有 `ActionV2::Drag { from, to }`。
- Produces（host）：`NativeInputAction::Drag { to: ActionTargetV2 }`；序列为 `mouseMoved(from)` → `mousePressed(left)` → 若干 `mouseMoved` 插值点（≥5 步，每步间隔 ≥16ms）→ `mouseMoved(to)` → `mouseReleased(left)`。
- Consumes: `start_native_input` 的 locator 解析与坐标换算；需要先解析 `from` 与 `to` 两个点。

- [ ] **Step 1: 写失败的集成测试** `drag_maps_from_and_to_locators`、`drag_rejects_missing_from_or_to`、`drag_rejects_mixed_frames`；跑 `cargo test -p dozer-mcp --test browser_v2_input drag_`，预期 FAIL。
- [ ] **Step 2: 实现 MCP 工具并登记**；跑测试 PASS。
- [ ] **Step 3: 写 host 单测** `drag_resolves_both_points_before_any_mouse_event`（任一端 `not_interactable` 则零 `Input.dispatchMouseEvent`）、`drag_always_releases_the_button_on_timeout_or_cancel`（序列中途取消，断言最后一个事件是 `mouseReleased`）。
- [ ] **Step 4: 实现 Drag**：两点都解析成功后才开始派发；中途取消/超时/接管走收尾分支补发 `mouseReleased`；结果为已派发写，超时报 `unknown_after_dispatch`。
- [ ] **Step 5: 真机 fixture**：两个页面——(a) pointer 事件拖拽排序列表（断言最终顺序变化且 `pointerup` 恰一次）；(b) HTML5 `draggable` + `dragstart/dragover/drop`。**(b) 是已知风险**：CDP 的合成鼠标事件在 Chromium 里默认不触发原生 HTML5 DnD，需要 `Input.setInterceptDrags` + `Input.dispatchDragEvent`。若 (b) 在纯鼠标序列下失败，在本任务内实现 intercept 路径；若实现后仍不可行，**不要删用例**，把 (b) 标为「CEF 限制」写入验收文档，并保证 (a) 通过。
- [ ] **Step 6: 跑真机脚本**并确认新增检查全过且 `git_dirty=false`。
- [ ] **Step 7: 提交** `feat(browser): wire v2 drag`。

---

### Task 3: click 修饰键与多选 `<select>` 真机项

**Files:**
- Modify: `crates/dozer-browser-use/src/v2.rs`（`ActionV2::Click` 追加 `modifiers`）
- Modify: `crates/dozer-mcp/src/server.rs`（`BrowserV2ClickParams.modifiers`）
- Modify: `crates/dozer-app/src/browser_native/cef.rs`（`NativeInputAction::Click` 带修饰键位掩码）
- Modify: `scripts/cef/run-v2-locators-acceptance.py`

**Interfaces:**
- Produces: `ActionV2::Click { …, #[serde(default, skip_serializing_if = "Vec::is_empty")] modifiers: Vec<String> }`，允许值 `alt|ctrl|meta|shift`，未知值 `invalid_params`；host 把它映射到 CDP `modifiers` 位（Alt=1, Ctrl=2, Meta=4, Shift=8）并同时用于 `mousePressed/Released`。

- [ ] **Step 1: 写失败测试**：`v2.rs` 的 serde 往返 `click_modifiers_roundtrip_and_default_to_empty`（旧 JSON 无该字段仍可解析）；集成测试 `click_rejects_unknown_modifier`。跑 `cargo test -p dozer-browser-use` 与 `-p dozer-mcp --test browser_v2_input`，预期 FAIL。
- [ ] **Step 2: 实现字段与映射**，跑测试 PASS；host 单测 `modifier_bits_follow_cdp_mask`。
- [ ] **Step 3: 真机 fixture**：页面记录 `event.shiftKey/ctrlKey/metaKey`；断言 Shift+click 报 `shift=true`、无修饰为 false；多选 `<select multiple>` 选两个值后 `selectedOptions` 恰为这两个、再选一个值替换整组；`values` 含未知值整体失败且选中集合不变。
- [ ] **Step 4: 提交** `feat(browser): click modifiers and multi-select acceptance`。

---

### Task 4: iframe 内 ref 与 depth>1 frame 输入

**Files:**
- Modify: `crates/dozer-app/src/browser_native/cef.rs`（`start_native_input` 的 `frame != "main"` 拒绝分支、`ref_mismatch`、observe 的 all_frames 产出）
- Modify: `crates/dozer-browser-use/src/observe_v2.js` / `observe.rs`（frame 内元素 ref 的产出，若 observe 目前只给主 frame 元素 ref）
- Test: cef.rs 单测、`crates/dozer-browser-use` 解码测试、`scripts/cef/run-v2-locators-acceptance.py`

**Interfaces:**
- 现状（已核实）：`start_native_input` 对 `LocatorV2::ElementRef` 且 `frame != "main"` 直接返回 `UnsupportedCapability`（"Ref actions are main-frame only"）；frame 内 CSS locator 靠 `self.frame_contexts[key][frame]`（隔离世界 context）+ owner 偏移，深度 1 可用。
- Produces: observe（`all_frames=true`）返回的元素 ref 带 frame id；`ref_mismatch` 额外校验该 frame 的 generation（frame 重新导航或 detach 即 `stale_element`）；frame 内 ref 动作复用既有 context+偏移换算。depth>1 时偏移为各级 owner 偏移累加。

- [ ] **Step 1: 先读后写**：读 `ref_mismatch`、`frame_contexts` 的写入点、`observe_v2.js` 的 frame 部分，在本任务文档注释里写出「ref 里 frame 信息放在哪个字段」的决定（优先复用 `ElementRefV2` 现有字段，不加字段则不改线上形状）。
- [ ] **Step 2: 写失败单测** `ref_in_child_frame_is_rejected_after_frame_navigates`、`ref_in_child_frame_resolves_with_owner_offset`、`depth2_offset_is_the_sum_of_owner_offsets`；跑 `cargo test -p dozer-app --features cef-browser browser_native::`，预期 FAIL。
- [ ] **Step 3: 实现**，去掉 `main-frame only` 拒绝，改为「frame 未知/已 detach → `stale_element`」。
- [ ] **Step 4: 真机 fixture**：沿用 B03 的同源/`data:` 跨源/depth-2 嵌套页；断言 depth-1 与 depth-2 内 `observe → click ref`、`fill ref` 各恰好生效一次；frame 内导航后重放旧 ref 得 `stale_element` 且计数不变。
- [ ] **Step 5: 提交** `feat(browser): frame-scoped element refs and depth>1 input`。

---

### Task 5: OOPIF 探测（仅记录，不实现）

**Files:**
- Modify: `docs/superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md`

- [ ] **Step 1:** 读 `scripts/cef/runtime-manifest.json` 的当前 CEF 版本（156.0.30）与 bytehost 当前 tag；检查是否有更新 stable 版本，且其 release notes/issue 中是否提到 flat session auto-attach 的 frame 保留修复。
- [ ] **Step 2:** 若无变化，在验收文档 B03 节追加一行日期 + 版本 + 「仍被 CEF 阻塞」；若有可能的修复，写出需要的升级评估（归 P5 的 CEF 更新流程），不在本计划实现。
- [ ] **Step 3: 提交** `docs(cef): re-check the OOPIF blocker`。

---

### Task 6: 验收回填与出口

**Files:** Modify `docs/superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md`；Modify `docs/superpowers/plans/2026-11-16-dozer-cef-browser-use.md`（顶部状态与 T5/T7 勾选）。

- [ ] **Step 1:** 干净树 + 最新构建下完整重跑 `python3 scripts/cef/run-v2-locators-acceptance.py`，记录通过数、`git_dirty`、`binaries_newer_than_sources`、commit、证据路径。
- [ ] **Step 2:** 门禁全绿：`cargo fmt --check`、`cargo clippy -p dozer-mcp -p dozer-browser-use --all-targets`、`cargo test -p dozer-browser-use -p dozer-mcp`、`cargo test -p dozer-app --features cef-browser`、`bash scripts/check-log-scope.sh`、`python3 scripts/audit/check_panel_boundary.py`。
- [ ] **Step 3:** B02–B06 逐行写证据链接；T5 仅在 **OOPIF 以外**全部满足时勾选，OOPIF 作为已声明的 CEF 平台限制单列，不据此宣称 T5 完全完成。
- [ ] **Step 4: 提交** `docs(cef): record the P2 automation acceptance`。

**出口条件：** B02–B06 每行有真机证据；wait/drag/frame ref/modifiers/multi-select 全部落地；OOPIF 状态有日期更新。
