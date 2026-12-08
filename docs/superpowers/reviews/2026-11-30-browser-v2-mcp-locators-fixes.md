# MCP v2 定位扩展复核修复工单（`b617dc47`）

日期：2026-11-30
对应：[复核](2026-11-30-browser-v2-mcp-locators.md)、[计划](../plans/2026-11-16-dozer-cef-browser-use.md) 的 2026-11-30 条目、[§17 台账](2026-11-20-browser-v2-observe-bridge.md)。

状态：**P2 已关闭（2026-11-30）；P3 已处理可安全项（单独提交）。** F1–F3 的修复与证据见下表和
「闭合记录」；P3 的测试/文档/拒绝语义也已补，未实现的只是 `click_count`/`button` 暴露本身。
本文同时保留工单与修复记录：每项的状态/证据层级已回填，复核文档 §8「仍未校正」中
被本轮修掉的条目也已标记。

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
| F1 重跑真实引擎验收 | 已完成 | 真实引擎 23/23 | 2026-11-30T08:17:51Z–08:18:04Z，干净提交 `558eadc9`；证据 `/private/tmp/dozer-v2-locators-state-evidence/results.json` |
| F1 driver 入仓 `scripts/cef/` | 已完成 | 脚本 + 元数据 | `scripts/cef/run-v2-locators-acceptance.py`；docstring 已改；记录 bundle 二进制 mtime/SHA-256 且拒绝旧于源码的二进制 |
| F1 记录路径自动化回归 | 已完成 | 单测 1 项 | `complete_native_observation()` 收敛两处写入；`completing_an_observation_records_the_snapshot_for_later_refs`；`browser_native` 25/25 |
| F2 空白定位符校验 | 已完成 | 集成测试 1 项（5 个字段） | `css`/`role`/`name`/`label`/`locator_text` 在派发前 `-32602`；`blank_locator_fields_are_rejected_before_dispatch` |
| F3 跨工具守卫测试与文档 | 已完成 | 集成测试 1 项（7 个工具入口 / 6 条共用路径） | `every_v2_tool_rejects_half_a_target_pair`；click/fill 共用 `input_target`，其余 5 个工具直接走 `resolve_v2_target` |

## 闭合记录（2026-11-30）

修复提交：`558eadc9`「fix(browser): harden v2 locator validation and snapshot recording」。
提交前工作树干净；下面的真实引擎运行直接以该提交构建的 bundle 二进制执行。

### F1 证据链

- 驱动脚本已入仓：`scripts/cef/run-v2-locators-acceptance.py`。它启动隔离
  `dozerd` + 真实 CEF `dozer` GUI + 本地 fixture server，通过 bundle 内
  `dozer-mcp serve` 的 stdio 调 MCP；清理只删隔离 state/home/fixtures，保留 evidence。
- 脚本在运行前检查 `dozer`/`dozer-mcp` 的 mtime 不早于
  `crates/dozer-app/src/browser_native/cef.rs` / `crates/dozer-mcp/src/server.rs`，
  不满足时退出（`ALLOW_STALE_BINARY=1` 仅用于显式审计）。`results.json` 同时记录二进制
  mtime、SHA-256、源码路径、`git_commit`、`git_dirty` 与起止时间。
- 本次运行：
  - `git_commit=558eadc93c875bfcdcc4b63777adf2e610b431de`，`git_dirty=false`
  - `started_at=2026-11-30T08:17:51+00:00`，`finished_at=2026-11-30T08:18:04+00:00`
  - `dozer` mtime `2026-11-30T16:17:24+08:00`，SHA-256 前缀 `0c4cdf1a3a1fc328`
  - `dozer-mcp` mtime `2026-11-30T16:17:24+08:00`，SHA-256 前缀 `659d6ccd39228a2b`
  - `binaries_newer_than_sources` 两项均为 true；`23/23` 全绿
  - 证据：`/private/tmp/dozer-v2-locators-state-evidence/results.json`
    （该路径在 P3 重跑时被覆盖；P2 的 commit/时间戳/哈希以本段记录为准，可用
    `git checkout 558eadc9` + 同一脚本复跑）
- 记录路径回归：两处完成分支都改为调用 `complete_native_observation()`，函数内唯一一处写
  `last_snapshot`；新增单测 `completing_an_observation_records_the_snapshot_for_later_refs`
  覆盖写入、结果 observation 与第二次观察替换 scope。`cargo test -p dozer-app --features
  cef-browser --bin dozer browser_native` = **25 passed**。AX 派发失败分支本身仍未构造出
  `send_devtools` 失败，但它现在只调用同一个已测函数，不再有第二份写入逻辑。

### F2 空白定位符

`input_locator()` 在计数前对 `css`/`role`/`name`/`label`/`locator_text` 做 trim 非空校验；
空串或纯空白返回 `-32602`，文案为 `<field> must not be empty or whitespace`。集成测试
`blank_locator_fields_are_rejected_before_dispatch` 覆盖五个字段，并断言
`take_pending_browser_v2` 为空。

### F3 共用守卫的影响面

守卫仍在共用的 `resolve_v2_target()`，因此同时约束
observe/screenshot/diagnostics/frames/upload 与非 ref 的 click/fill。新增集成测试
`every_v2_tool_rejects_half_a_target_pair`，逐一断言 7 个入口（observe、screenshot、
diagnostics、frames、upload、click、fill）在只给 `target_id` 或只给 `generation` 时返回同一
`-32602`，且没有请求进入队列。§17 与计划注记已补「全部 6 个 v2 工具」的作用范围。

### 本轮完整测试

- `cargo test -p dozer-mcp`：全绿；`tests/browser_v2_input.rs` **5/5**
- `cargo test -p dozer-app --features cef-browser`：**1157 passed / 2 ignored**
- `cargo test -p dozer-app --features cef-browser --bin dozer browser_native`：**25 passed**
- `cargo fmt --check -p dozer-mcp`：干净；`cef.rs` 单独 `rustfmt --check`：干净
- `scripts/check-host-deps.sh`：ok
- 真实引擎：**23/23**（见上）

P3 未做；未触碰任何 checkbox、gate 结论或 B01–B12 矩阵。

## P3（可选，2026-11-30，单独提交）

| 复核 §6 项 | 处理 | 证据 |
|---|---|---|
| `css` 正向映射无测试 | 新增 `css_maps_alone_and_exact_is_rejected_for_css_and_element`，断言 `{css}` 映射为 `LocatorV2::Css` 并完成一次 click | 集成测试，`browser_v2_input.rs` **6/6** |
| `exact` 对 css/element 静默忽略 | 改为派发前 `-32602`：`exact only applies to name, label or locator_text`；不再“接受但不用” | 同上测试 |
| `role`/`locator_text` 只搜固定交互候选集 | 在 `role`/`locator_text` 的 schema 文档写明：links/buttons/form controls/`[role]`/contenteditable，`<p>`/`<td>`/裸 `<div>` 文本会 `not_found` | `tools_list_golden.json` |
| 契约不对称：observe 发 iframe ref，消费端只收主 frame | 在 `browser_v2_observe` 描述中写明：iframe 元素 ref 的 `frame_id != main`，click/fill 只接受主 frame ref，iframe 内定位用 `css`+`frame` | `tools_list_golden.json`；§17 仍列为未做 |
| `click_count`/`button` 硬编码 | 未实现双击/右键；在 `browser_v2_click` 描述与 §17/计划注记写明只支持单击左键 | `tools_list_golden.json`、§17、计划 2026-11-30 条 |
| AX 派发降级分支静默 | `Err(_)` 改为记录 `CEF v2 AX dispatch failed, returning observation without AX: {error}` 的 debug 日志；仍未写入 `diagnostics` 环形缓冲 | 代码审阅；无真实引擎 AX 失败 fixture |

P3 未改变任何勾选框、gate 或 B01–B12 矩阵。P3 提交 `21893ac8` 上重跑了同一真实引擎验收：
`23/23` 全绿，`started_at=2026-11-30T08:44:28+00:00`、`finished_at=08:45:08+00:00`，
`git_dirty=false`，`binaries_newer_than_sources` 两项为 true；证据仍是
`/private/tmp/dozer-v2-locators-state-evidence/results.json`（内容已更新为 P3 运行）。
因此该路径当前对应 `21893ac8`，P2 的运行元数据见「F1 证据链」段。
