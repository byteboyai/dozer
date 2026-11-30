# MCP v2 定位扩展复核修复工单（`b617dc47`）

日期：2026-11-30
对应：[复核](2026-11-30-browser-v2-mcp-locators.md)、[计划](../plans/2026-11-16-dozer-cef-browser-use.md) 的 2026-11-30 条目、[§17 台账](2026-11-20-browser-v2-observe-bridge.md)。

状态：**未开始（2026-11-30 派发）。** 三项 P2（F1–F3）待关闭；P3 为可选，不要与 P2 混在同一提交。
本文是工单，不是修复记录：每做完一项，请更新对应行的「状态/证据层级」，并把复核文档 §8「仍未校正」清单里被你顺带修掉的条目划掉。

复核结论已经明确：`b617dc47` 的实现方向正确，**不改变任何 gate 结论**，但 `last_snapshot` 修复目前只有人工验收兜着，且新增定位字段缺少空白校验。

## 必修（P2）

### F1：给 `last_snapshot` 修复补上可复现证据与自动化回归（复核 §3）

现状：`finish_native_ax` 与降级 `Err(_)` 分支各写一次 `last_snapshot.insert`，但 24 项 `browser_native` 单测没有一项能构造 `CefBackend`（`crates/dozer-app/src/browser_native/cef.rs:967` 的 `new` 需要 iced `EventLoopProxy<Message>`），唯一相关的 `ref_validation_pins_generation_document_and_snapshot`（`cef.rs:5974`）只钉住纯函数 `ref_mismatch`。真实引擎证据 `/private/tmp/dozer-locators-evidence/results.json`（23/23）写于 11:12:04，而 `cef.rs` 最后修改在 11:12:49，**证据早于最终源码 45 秒**。

要做：

1. 在干净的 `b617dc47`（或你的修复提交）构建上重跑真实引擎验收，23 项全绿，并把新证据的路径与时间戳写进本文。
2. 把 driver 从 `/private/tmp/dozer_v2_locators_acceptance.py`（18,966 B）落到 `scripts/cef/`，参照已入仓先例 `scripts/cef/run-blocker-acceptance.py`（它驱动 `spike/cef-browser-probe/scripts/run-ref-locator-fixture.sh` + `validate-ref-locator-fixture.py`）。顺手修掉该脚本第 2 行复制粘贴来的过期 docstring（现在写的是 `"""B07 element / iframe-element / in-navigation screenshot acceptance."""`）。
3. 补一层自动化回归：把两处重复的 `insert` 收敛成一个 `complete_native_observation()`，或抽一个纯函数 `record_snapshot(key, snapshot_id)` 并加单测。目标是「忘记记录 snapshot」这类回归能被 `cargo test` 挡住，而不是只靠人工验收。

验收标准：`cargo test -p dozer-app --features cef-browser --bin dozer browser_native` 出现一项**真正覆盖记录路径**的新测试；重跑的 23/23 证据可复现（脚本已入仓，任何人能从提交状态跑出来）。

### F2：补空白字符串定位符校验（复核 §4）

现状：`label:""`、`locator_text:""`、`name:""`、`role:""` 能通过 `input_locator`（`crates/dozer-mcp/src/server.rs:1533`）的五路计数——它只判 `is_some()`。进页面 JS 后：`matchesText(actual,"",false)` 因 `indexOf("")>=0` 恒真（`crates/dozer-browser-use/src/locator_v2.js:97-99`）；`!locator.name` 对 `""` 为真，判别条件被直接丢掉（`locator_v2.js:127-129`）；`roleOf` 对未映射标签返回 `''`。候选恰好只有一个时，工具会**成功**点到/填到非预期元素。`css:""` 走 `querySelectorAll("")` 抛错，被兜成 `script_error`。

要做：按本仓既有做法拒绝空串——`require_text()`（`server.rs:1523`）和测试 `blank_text_is_rejected_when_adding_and_creates_no_task` 就是现成先例；这也与本切片自己的立场一致（`mixed_or_incomplete_locators_are_rejected_before_dispatch`）。在 `crates/dozer-mcp/tests/browser_v2_input.rs` 加对应用例，覆盖四个字段。

验收标准：四个空串字段都在**派发前**被拒（错误信息可读、可操作），且不产生任何页面副作用；新增集成测试计入 `cargo test -p dozer-mcp`。

### F3：把跨工具成对守卫的影响面测全并写清（复核 §5）

现状：「`frame` 与 `locator` 必须成对」的守卫加在共用的 `resolve_v2_target`（`server.rs:952-958`，本次新增），因此实际改变全部 6 个 v2 工具的契约：observe（`server.rs:394`）、screenshot（`:579`）、diagnostics（`:750`）、frames（`:784`）、upload（`:815`）、click/fill 经 `input_target`（`:1616`）。但 commit message、计划、§17、golden 都只描述 click/fill，测试也只覆盖 click（`browser_v2_input.rs:359-369`）。行为变化是「半个 pair 静默回落到活动 tab」→ `-32602`，属 fail-closed 改进，**不要回退**。

要做：为其余调用路径补测试（至少 observe 与 screenshot 各一项），并在 commit message / 计划 / §17 里把影响面写成「全部 6 个 v2 工具」。

验收标准：只传 `frame` 或只传 `locator` 时，6 个工具都返回 `-32602` 且描述一致；文档不再把它写成 click/fill 专属。

## 可选（P3，复核 §6；单独提交）

- css 定位符在 `String` → `Option<String>` 之后没有正向映射测试。
- `exact` 对 css/element 静默忽略（已在参数文档写明，但缺测试钉住）。
- `role`/`locator_text` 只在固定候选选择器 `a[href],button,input,textarea,select,[role],[contenteditable="true"]`（`locator_v2.js:47-69`）里搜，非交互文本一律 `not_found`——需要在工具描述里写明。
- 契约不对称：observe 会发出 iframe ref，但没有任何 MCP 工具能消费；screenshot 的 element 截取只接受 `css`（`server.rs:594`、`:823`）。
- `click_count: 1` / `button: None` 被硬编码（`server.rs:491-497`），双击与右键不可达。
- AX 派发的降级 `Err(_)` 分支完全静默（无日志、无 `diagnostics` 记录）。

## 边界（勿越界）

- **不要动任何勾选框、gate（G1–G4）结论、B01–B12 矩阵**，除非你手上有新的真实引擎证据。T5/T7 仍是未完成状态：type/press_key/hover/drag/check/select/scroll 尚未暴露，ref 仍限主 frame。
- 复核 §7 的四项都是**预存问题**，来自别的提交，不要塞进本次修复：workspace `cargo fmt --check` 失败于 `webview_geometry.rs:1150`（← `a57762b3`）；`check-log-scope.sh` 因三处裸 `eprintln!` 退出 1（`bin/cef_helper.rs:9`、`cef.rs:944`、`cef.rs:960`，← `6eb49ffc`）；`server.rs:389` 未用 import（← `b3fdb6bc`）；`cef.rs:4644-4647` 的 stale_* 错误类映射与 `crates/dozer-core/src/browser_use/v2.rs:704` 相反（← `1e016580`）。**最后一条已被写进「已验收行为」**（"a ref from an older observation is stale_document"），要改必须先单独讨论，不要顺手改。
- 每处声明都要写清证据层级（单测 N 项 / 集成测试 N 项 / 真实引擎 N/M），不要再用「unit + 真实引擎」这种笼统写法。计划文档的 2026-11-30 条目已经按这个标准拆过一次，照着写。
- 提交前跑 `cargo test -p dozer-mcp`、`cargo test -p dozer-app --features cef-browser --bin dozer browser_native`、`cargo fmt --check -p dozer-mcp`、`scripts/check-host-deps.sh`。workspace 级 `cargo fmt --check` 与 `check-log-scope.sh` 目前是红的（预存问题，见上），不要为了让它们变绿而改无关文件。

## 进展

| 项 | 状态 | 证据层级 | 备注 |
|---|---|---|---|
| F1 重跑真实引擎验收 | 未开始 | — | 需记录新证据路径与时间戳 |
| F1 driver 入仓 `scripts/cef/` | 未开始 | — | 含 docstring 修正 |
| F1 记录路径自动化回归 | 未开始 | — | 收敛两处 `insert` |
| F2 空白定位符校验 | 未开始 | — | 四个字段 + 集成测试 |
| F3 跨工具守卫测试与文档 | 未开始 | — | 6 个工具 |
