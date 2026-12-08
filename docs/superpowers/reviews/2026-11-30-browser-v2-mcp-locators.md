# MCP v2 输入定位扩展复核（`b617dc47`）

日期：2026-11-30
审核范围：单个提交 `b617dc47`「feat(browser): expose v2 ref/role/name locators over MCP」，
6 文件 +870/−38：MCP `browser_v2_click`/`browser_v2_fill` 的五选一定位、
`target_id`/`generation` 成对守卫、原生 v2 observe 的 `last_snapshot` 补写、集成测试与
`tools_list_golden.json`、计划与 §17 记录。
对应计划：[CEF / Browser Use](../plans/2026-11-16-dozer-cef-browser-use.md) T5/T7
对应记录：[v2 observe 桥 §17](2026-11-20-browser-v2-observe-bridge.md)

结论：**实现方向正确，代码阅读未发现功能缺陷，本切片不改变任何 gate 结论**；MCP 参数层的
拒绝语义（半个 target、错配 target、iframe ref、混合定位）设计得当且有测试。但有三处 P2：
本切片最关键、影响面最大的 `last_snapshot` 修复**没有任何自动化覆盖**，而它唯一的真实引擎
证据在时间戳上**早于最终源码 45 秒、晚于被测 GUI 二进制 4 分钟**，证据链不成立；新增定位字段
缺空白校验，与同一切片「半个输入就拒绝」的立场自相矛盾；成对守卫位于共用函数，实际改变了
**全部 6 个 v2 工具**的契约，但提交信息与文档只描述 click/fill。建议在补齐这三项之前，不要把
「ref 动作的产品入口已可用」当作可复核的既成事实。

## 1. 本轮实测（2026-11-30，均在 `b617dc47` 的工作树上重跑）

| 命令 | 结果 |
| --- | --- |
| `cargo test -p dozer-mcp` | 全绿，85 passed / 0 failed；其中 `tests/browser_v2_input.rs` **3/3** |
| `cargo test -p dozer-app --features cef-browser --bin dozer browser_native` | **24 passed / 0 failed**（1134 filtered out），与 §17 声明一致 |
| `cargo fmt --check -p dozer-mcp` | 干净 |
| `cargo fmt --check`（全工作区） | **失败**，见 §7（非本切片） |
| `scripts/check-host-deps.sh` | ok |
| `scripts/check-log-scope.sh` | **exit 1**，3 处，见 §7（非本切片） |
| `/private/tmp/dozer-locators-evidence/results.json` | `bundle_version 0.5.381`，`passed/total = 23/23`，23 项名称与 §17 描述逐条对应 |

对 23/23 的**内容**本轮是核对过的（不是只信文档）：element-ref click/fill（含
contenteditable）、副作用只触发一次、role/name、label、text locator、旧 ref 为
`stale_document` 且计数不增、错配 target pair 与 iframe ref 为 MCP `-32602`、重复 name 为
`ambiguous_target`、跨源 `data:` frame 仍被枚举。驱动脚本确实是端到端的：起真实 `dozerd` +
`Dozer AI Coder.app` GUI + fixture HTTP server，通过 `dozer-mcp serve` 的 stdio 发 MCP 调用，
副作用用页面文本计数（`"ref:1" in text_of(observe())`）判定，不是只看 status。

但这份证据的**时间戳与提交的源码对不上**，见 §3。

## 2. 实现复核：同意的部分

- `input_locator()`（[server.rs:1533](../../../crates/dozer-mcp/src/server.rs)）的五选一计数 +
  `name requires role` 前置检查是穷尽的：`chosen == 1` 之后，`match` 的五个具体分支覆盖全部
  可能组合，因此末尾 `_ => unreachable!()` **确实不可达**，不是掩盖分支遗漏。`name` 只作为
  `role` 的细化项，不会被当成独立定位。
- `input_target()`（[server.rs:1578](../../../crates/dozer-mcp/src/server.rs)）把 ref 当自描述
  对象处理是对的：未传 target pair 时用 ref 自带 target（而不是 active tab），传了就必须完全
  一致，`frame_id != "main"` 或显式传非 main 的 `frame` 一律在**派发前**以 `invalid_params`
  拒绝。错误文案给出了可操作替代（「use css with frame for iframe elements」），agent 不需要
  猜。
- 跨项目安全：ref 自带 target 不会绕开 scope。宿主 `resolve_native_target`
  （[cef.rs:3806](../../../crates/dozer-app/src/browser_native/cef.rs)）按 `request.scope`
  推出的 `Context` 过滤候选 target，别的项目的 ref 落到 `TargetUnavailable`，不会被执行。
- `deny_unknown_fields` 保留：`locator_text` 与 fill 的写入值 `text` 分开命名后，写错字段名会
  立刻报错而不是被忽略。
- `last_snapshot` 补写本身**在读代码层面是完整的**。本轮枚举了所有会产出 observation 的路径：
  `native_result()`（[cef.rs:5493](../../../crates/dozer-app/src/browser_native/cef.rs)）是
  唯一 `observation: Some(..)` 的构造点，其两个调用点是 `finish_native_ax`
  （[cef.rs:3789](../../../crates/dozer-app/src/browser_native/cef.rs) 前一行写入）与
  AX 派发降级分支（[cef.rs:3753](../../../crates/dozer-app/src/browser_native/cef.rs)），
  两处现在都写。不写的路径（observe 解码失败 3703/3716、AX 过期 reaper 1434-1455）返回的是
  不带 ref 的失败结果，属 fail-closed。`last_snapshot` 与页面 `globalThis.__dozerRefs` 是
  每 target 1:1（store 在主 frame realm），因此宿主/页面不会各自记到不同 snapshot 上。
- 该修复不扰动 css/role/label/text：`locator_v2.js` 只有 `element_ref` 分支
  （[locator_v2.js:104-113](../../../crates/dozer-browser-use/src/locator_v2.js)）读
  `snapshotId`，其余四种定位不比较 snapshot。
- 其余读取点（[cef.rs:4692](../../../crates/dozer-app/src/browser_native/cef.rs)、5060、5111）
  用 `unwrap_or_default()` 得到空串，只会在 ref 分支导致 `stale_snapshot`，也是 fail-closed；
  且截图 element capture 只接受 `css`，实际不经过 ref 分支。

## 3. [P2] `last_snapshot` 修复没有自动化覆盖，真实引擎证据的时间戳早于最终源码

位置：[cef.rs:3747-3757](../../../crates/dozer-app/src/browser_native/cef.rs)（AX 派发降级分支）、
[cef.rs:3783-3790](../../../crates/dozer-app/src/browser_native/cef.rs)（`finish_native_ax`）；
唯一 ref 单测 [cef.rs:5974](../../../crates/dozer-app/src/browser_native/cef.rs)
`ref_validation_pins_generation_document_and_snapshot`。

**（a）没有单测能钉住它。** 24 项 `browser_native` 测试全是纯函数测试（`identity()`、
`target_ref_for()`、`retired_targets()`、`ref_mismatch()`），**没有任何测试构造过
`CefBackend`**；唯一的 ref 测试钉的是纯函数 `ref_mismatch`，它对 `last_snapshot` 的
*写入* 一无所知——写入缺失时该测试照样全绿。根因是构造门槛：
`CefBackend::new(proxy: EventLoopProxy<Message>)`
（[cef.rs:967](../../../crates/dozer-app/src/browser_native/cef.rs)）需要 iced 事件循环代理，
单测里拿不到。所以这不是「忘了写测试」，而是**当前结构下写不出来**，需要重构才能覆盖。

**（b）真实引擎证据与被测代码对不上。** 时间线（本轮 `stat` 实测）：

```
11:08:36  target/.../debug/dozer 构建完成
11:08:38  拷进 bundle：Dozer AI Coder.app/Contents/MacOS/dozer
11:09:26  /private/tmp/dozer_v2_locators_acceptance.py 最后一次修改
11:11:31  crates/dozer-mcp/src/server.rs 最后一次修改
11:11:50  bundle 内 dozer-mcp 被替换
11:12:04  results.json 写出（23/23）
11:12:49  crates/dozer-app/src/browser_native/cef.rs 最后一次修改  ← 晚于证据 45 秒
13:36:38  b617dc47 提交
```

被测的 GUI 二进制构建于 11:08:38，而 `cef.rs` 的最终修改在 11:12:49：**23/23 不可能是对提交
状态的验证**。可以推断出更细的结论——`finish_native_ax` 那处写入在 11:08 的二进制里就已经
存在（否则 "element-ref click completes" 会因 `stale_document` 失败），所以 11:12:49 那次编辑
最可能是补上**降级分支**那处写入和/或三条注释；而降级分支（`send_devtools` 失败）本来也不会被
这个 fixture 触发。也就是说：本切片里唯一改到 GUI 的 13 行中，有相当一部分**既无单测、也无
真实引擎覆盖**。

`dozer-mcp` 一侧相对好一些（bundle 内二进制 11:11:50 晚于 `server.rs` 11:11:31），但仍无法从
时间戳证明运行中的 MCP 子进程来自那个二进制——进程在脚本启动时（[driver:74-76]）就已 spawn，
而 11:11:50 → 11:12:04 只有 14 秒，不足以完成 23 项需要冷启动 daemon/GUI/fixture server 的
端到端检查。

**（c）证据不在仓里，且落在易失目录。** 驱动脚本与 `results.json` 都在 `/private/tmp`
（本轮确认仍存在：脚本 18,966 B、结果 7,628 B），重启即消失。仓内已有可复现验收的先例：
[scripts/cef/run-blocker-acceptance.py](../../../scripts/cef/run-blocker-acceptance.py) 驱动
`spike/cef-browser-probe/scripts/` 下的 fixture（`run-ref-locator-fixture.sh`、
`validate-ref-locator-fixture.py` 等都已入仓）。本片新写的是 App 级（真实 `dozer` +
`dozer-mcp`）验收，比探针级更强，却没有对应的仓内位置。

处理要求（任选其一即可闭合，建议两件都做）：

1. 在 `b617dc47` 的干净构建上重跑该验收，并把新证据的时间戳晚于构建产物写进 §17；把驱动脚本
   入仓（如 `scripts/cef/run-v2-locators-acceptance.py`），顺带修掉它从上一份脚本抄来的
   docstring（当前第 2 行仍写着「B07 element / iframe-element / in-navigation screenshot
   acceptance」，与内容不符）。
2. 把 snapshot 记账收敛成一个纯函数，让两处写入无法再次分叉——这次缺陷的成因正是「legacy
   桥写、native 路径漏写」。例如让两个完成分支都经过同一个
   `complete_native_observation(&mut self, pending, observation) -> BrowserResultV2`，在其内部
   唯一一处写 `last_snapshot`；或把记账抽成
   `fn record_snapshot(map: &mut HashMap<TargetKey, String>, key, &Observation)` 这样的自由
   函数并加单测。降级分支另需一条能触发 `send_devtools` 失败的测试，否则它永远只是「读起来对」。

## 4. [P2] 新增定位字段没有空白校验，空串会静默作用于非预期元素

位置：[server.rs:1533](../../../crates/dozer-mcp/src/server.rs) `input_locator`；
判定逻辑在 [locator_v2.js:97-99](../../../crates/dozer-browser-use/src/locator_v2.js)
（`matchesText`）、:127-129（`role_name`）、:130-137（`label`/`text`）。

`input_locator` 只用 `is_some()` 计数，不看内容，所以 `label: ""`、`locator_text: ""`、
`name: ""`、`role: ""` 都能通过校验并派发到页面。到了页面：

- `matchesText(actual, "", exact=false)` → `actual.indexOf("") >= 0` 恒真；
- `exact=true` 时 `actual === ""` 只在元素恰好无名时为真，行为同样不是调用者想要的；
- `role_name` 分支写的是 `!locator.name || matchesText(...)`，空串在 JS 里为假值，
  **name 判别条件被整个丢掉**，退化成「页面上唯一的那个 button」；
- `role: ""` 会去比 `roleOf(c) === ""`，而 `roleOf` 对无显式 role 的非交互标签返回空串，
  匹配集合变得不可预测。

后果：只要候选集里恰好只剩一个元素，工具就会**成功点击/填充一个 agent 并没有指定的元素**，
返回 `completed`。fill 尤其危险——它写内容。这与本切片自己在
`mixed_or_incomplete_locators_are_rejected_before_dispatch`
（[browser_v2_input.rs:315](../../../crates/dozer-mcp/tests/browser_v2_input.rs)）里确立的立场
（「半个输入宁可拒绝，也不要猜」）直接矛盾；`css: ""` 稍好，`querySelectorAll("")` 抛异常被
catch 成 `script_error`，但错误信息对 agent 没有指导意义。

仓内已有现成先例：`require_text()`（[server.rs:1523](../../../crates/dozer-mcp/src/server.rs)）
就是「不能为空、不能只有空白」，并且 todo 侧有对应测试
（`blank_text_is_rejected_when_adding_and_creates_no_task`）。

处理要求：在 `input_locator` 里对 `css`/`role`/`label`/`locator_text` 做 trim 非空校验，
`name` 允许缺省但一旦给出也必须非空（或显式规定「`name: ""` 等价于不传」并在字段文档里写明）；
每个拒绝都补一条集成测试，断言 `take_pending_browser_v2` 为空。

## 5. [P2] 成对守卫位于共用函数，实际改变全部 6 个 v2 工具的契约，却只按 click/fill 记录

位置：[server.rs:952-958](../../../crates/dozer-mcp/src/server.rs)（`resolve_v2_target` 内，
本提交新增）；调用点 394（observe）、579（screenshot）、750（diagnostics）、784（frames）、
815（upload）、1616（`input_target` 的非 ref 分支）。

新增的守卫：

```rust
if target_id.is_some() != generation.is_some() {
    return Err(McpError::invalid_params(
        "pass both target_id and generation, or neither", None));
}
```

改前：只传 `target_id`（漏了 `generation`）会落到下面的 `if let (Some, Some)` 之外，转而
`TabList` → **静默使用 active tab**。改后：`-32602`。这是明确的改进（fail-closed），但它作用
在 `resolve_v2_target` 上，因此 `browser_v2_observe`/`screenshot`/`diagnostics`/`frames`/
`upload` 的对外行为一起变了。

问题不在改动本身，在于**可追溯性**：提交信息只写 click/fill，计划里那条 2026-11-30 注记和
§17 也只写 click/fill，`tools_list_golden.json` 的 diff 同样只涉及这两个工具的 schema；测试
只在 click 路径上覆盖了「非 ref 定位 + 半个 target」这一种组合
（[browser_v2_input.rs:359-369](../../../crates/dozer-mcp/tests/browser_v2_input.rs)）。
其余 5 个工具的行为变更没有任何测试或文档承载。按本仓「回填要写清作用范围」的惯例，这属于
声明与实际影响面不一致。

处理要求：在 §17 与计划注记里补一句「守卫位于共用的 `resolve_v2_target`，因此同样约束
observe/screenshot/diagnostics/frames/upload；此前半对 target 会静默落到 active tab」，并给
一个非 click 工具（observe 或 screenshot 最省事）的拒绝测试。

## 6. [P3] 其余观察

- **css 正向映射无测试**：`css` 由 `String` 改为 `Option<String>` 后，没有任何测试断言
  `{css: "#a"}` 单独映射为 `LocatorV2::Css`（`features_gating.rs` 只校验工具已登记；
  `browser_v2_input.rs` 里的 `css` 只出现在 css+role 的拒绝用例）。改动前也没有，所以不是
  回归，但这条最老的兼容路径现在只有 2026-11-22 的 16/16（早于本次参数类型变更）在背书。
  **修复轮（2026-11-30）**：新增 `css_maps_alone_and_exact_is_rejected_for_css_and_element`，
  `browser_v2_input.rs` 6/6。
- **`exact` 对 `css`/`element` 静默忽略**：字段文档已写明「for `name`/`label`/`locator_text`」，
  可接受；若要与本切片「不接受半份输入」的立场一致，可以对 `css`+`exact` 直接报错。
  **修复轮**：已改为派发前 `-32602`（`exact only applies to name, label or locator_text`）。
- **`role`/`locator_text` 只在固定候选集里找**：`candidates()`
  （[locator_v2.js:47-69](../../../crates/dozer-browser-use/src/locator_v2.js)）用固定选择器
  `a[href],button,input,textarea,select,[role],[contenteditable="true"]`，因此非交互文本
  （`<p>`、`<td>`、纯 `<div>`）一律 `not_found`。字段文档没提这一点，agent 容易误判为
  「页面上没有这段文字」。建议在 `locator_text` 的 doc comment 里加一句。
  **修复轮**：`role`/`locator_text` 的 schema 文档已写明候选集与 `not_found` 条件。
- **契约不对称（已在 §17「未做」列出，此处只记后果）**：`browser_v2_observe` 会为同源 iframe
  元素返回 `frame_id != "main"` 的 ref，而 `input_target` 与宿主
  （[cef.rs:4631-4636](../../../crates/dozer-app/src/browser_native/cef.rs)）都拒绝 iframe ref，
  `browser_v2_screenshot` 的 element capture 又只接受 `css`——即 observe 产出的 iframe ref
  目前没有任何 MCP 工具能消费。错误信息给了替代路径，属可接受的产品缺口。
  **修复轮**：`browser_v2_observe` 的描述已写明「iframe 元素 ref 为 `frame_id != main`，
  click/fill 只接受主 frame ref；iframe 内定位用 css+frame」。
- **`click_count`/`button` 未暴露**：`browser_v2_click` 恒为 `click_count: 1`、`button: None`
  （[server.rs:491-497](../../../crates/dozer-mcp/src/server.rs)），双击与右键不可达。与
  「type/press_key/hover/drag/check/select/scroll 仍未暴露」是同一类缺口，建议在计划那条注记里
  一并写上，免得后来者以为 click 已完整。
  **修复轮**：工具描述、§17 与计划注记已写明「只支持单击左键」；仍未实现双击/右键。
- **AX 派发降级分支静默**：[cef.rs:3747](../../../crates/dozer-app/src/browser_native/cef.rs)
  的 `Err(_)` 既不写日志也不在 `diagnostics` 里留痕，agent 只会看到 `accessibility` 为空，
  无法区分「页面没有 AX 节点」和「AX 请求派发失败」。属既有行为，本切片只在其中加了一行。
  **修复轮**：改为记录 debug 日志（`CEF v2 AX dispatch failed...`）；仍未写入 diagnostics
  环形缓冲。

## 7. 预存问题（不属本切片，已按提交归属，勿记在 `b617dc47` 账上）

- **HEAD 不满足 `cargo fmt --check`**：唯一 diff 在
  [webview_geometry.rs:1150](../../../crates/dozer-app/src/webview_geometry.rs)
  （一个需要多行格式的 `assert!(point_in_browser_content(..))`）。`git log -- ` 该文件追到
  `a57762b3`（2026-11-29 焦点修复）。`cargo fmt --check -p dozer-mcp` 单独是干净的。
  仓内 `.githooks/pre-push` 只跑 shared-deps + host-deps，没有 fmt/clippy 关口，也没有远端 CI，
  所以这类漂移不会被拦住。
- **`check-log-scope.sh` exit 1**：3 处裸 `eprintln!` 缺 `// cli-output`
  （`crates/dozer-app/src/bin/cef_helper.rs:9`、`browser_native/cef.rs:944`、`:960`）。
  `git log -L 940,962` 追到 `6eb49ffc`（CEF 后端初始提交）。
- **clippy 未使用导入**：[server.rs:389](../../../crates/dozer-mcp/src/server.rs)
  （`BrowserRequestV2`、`TargetRef`，在 `browser_v2_observe` 内）追到 `b3fdb6bc`；
  `dozer-app` 侧另有约 20 条 unused import 警告。
- **v2 错误类映射与契约模块不一致**：
  [cef.rs:4644-4647](../../../crates/dozer-app/src/browser_native/cef.rs) 把
  `"stale_snapshot"` 映射成 `ErrorClassV2::StaleDocument`，其余（含 `ref_mismatch` 里
  **document 不匹配**返回的 `"stale_element"`）映射成 `StaleElement`。而
  [v2.rs:704](../../../crates/dozer-browser-use/src/v2.rs) 的规范映射是
  `RefMismatch::Document => StaleDocument`。结果是「页面导航了」上报为 `stale_element`、
  「重新 observe 了」上报为 `stale_document`，与名字相反。§17 与 23/23 记录的就是这个反向行为
  （"a ref from an older observation is stale_document"），所以它是**已被验收固化的既有缺陷**，
  改动时要连带更新文档与验收断言。两者对 agent 的含义都是「重新 observe」，故只记 P3。
  来自 `1e016580`（跨 frame 输入），非本切片。

## 8. 需要校正的文档声明

- **已校正（本轮，2026-11-30）**：计划
  [2026-11-16-dozer-cef-browser-use.md](../plans/2026-11-16-dozer-cef-browser-use.md)
  2026-11-30 那条注记原写证据层级「**unit + 真实引擎**（隔离实例 23/23，脚本与证据在
  `/private/tmp`，未入仓）」。就 MCP 参数映射而言「集成」成立（3 项新测试 + golden）；但就
  `last_snapshot` 修复而言两个都不成立：没有单测（§3a），真实引擎证据早于最终源码（§3b）。
  已按分别标注改写，并加上指向本文件 §3 的链接。未改动任何 checkbox、gate 结论与
  B01–B12 矩阵。
- **已校正（修复轮，2026-11-30）**：
  [§17](2026-11-20-browser-v2-observe-bridge.md) 的「测试」小节不再把 `browser_native` 的
  数量与 `last_snapshot` 修复混在一起：记录路径现在有专门单测
  `completing_an_observation_records_the_snapshot_for_later_refs`（`browser_native` 25/25），
  真实引擎证据已改为干净提交 `558eadc9` 的重跑结果（23/23，驱动入仓
  `scripts/cef/run-v2-locators-acceptance.py`）。§17 与计划注记都补上了「守卫位于共用
  `resolve_v2_target`，因此同样约束 observe/screenshot/diagnostics/frames/upload」以及
  `click_count`/`button` 未暴露（§6）。原工单的 P2 闭合记录见
  [修复工单](2026-11-30-browser-v2-mcp-locators-fixes.md)。
- 两处「不改变 gate 结论 / 未勾选 checkbox」的声明本轮核对为真：`git show b617dc47` 未触及
  任何 checkbox 与 B01–B12 矩阵，T5/T7 仍标未完成。

## 9. 未做/未验（本轮）

- **未在提交状态上重跑真实引擎验收**：重跑需要在本机启动真实 GUI（`Dozer AI Coder.app`）、
  本地 daemon 与 fixture HTTP server，并 `pkill` 匹配临时 user-data-dir 的进程；这类会占用桌面
  的动作未在本轮擅自执行。§3 的时间戳结论只基于 `stat`，不是通过重跑得到的。
- **未验证 DOM 替换/detach 竞态**：`locator_v2.js` 只有 `isConnected` 检查，§17 已列为未验，
  本轮没有新增证据。
- **未审 `dozerd`/GUI 侧的 v2 总线改动**：本切片没有改它们，本轮也未回头审。
- **未运行 clippy 全量清理**：只确认了 `server.rs:389` 那条警告的归属提交。
- iframe 内 ref、type/press_key/hover/drag/check/select_option/scroll 的 MCP 暴露、嵌套
  iframe/每 frame AX/OOPIF、条件等待：仍是 T5/T7 未完成项，本片未推进，也未据此勾选任何
  checkbox。
