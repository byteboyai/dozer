# T5 首片：v2 observe（脚本 + 宿主盖章 + 实机 fixture）

日期：2026-11-20
对应计划：[CEF / Browser Use](../plans/2026-11-16-dozer-cef-browser-use.md) T5
对应规格：B02–B04（观察、定位、refs 的基础）

状态：**四片均已实现并在真实引擎/App 验证；T5 整体未完成，不能勾选。**
覆盖：主 frame + 同源 iframe 的观察 payload、宿主身份盖章、frame 清单与限制/截断；CEF
`Accessibility.getFullAXTree` 的 AX 角色/名称/状态；legacy selector 的引擎输入（click/fill/scroll，
CDP `Input.*`）；snapshot refs 与 v2 locator 解析（含 iframe 遍历与绝对坐标）。
refs 的产品接线、嵌套 iframe/每 frame AX、条件等待与 operation 仍未实现。

## 1. 实现

- `crates/dozer-browser-use/src/observe_v2.js`：固定观察脚本，返回
  `url/title/ready_state/viewport/frames/text/text_total/elements/elements_total`。
  - 可见正文按 `observation_chars` 截断；交互元素按 `observation_elements` 截断并返回总数。
  - 元素角色来自显式 `role` 或标签语义；名称优先 `aria-labelledby`/`aria-label`/`label[for]`，
    退回 placeholder/alt/title/innerText/value（每条 ≤300 字符）。
  - 遍历 open Shadow DOM；每个元素带快照内 `node_id`（`n1…`）。
  - frame 清单：主 frame 恒为 `main`；同源 iframe 标 `loaded`/`loading`；跨源 iframe
    `contentDocument` 不可访问时显式标 `cross_origin=true`、
    `status="unavailable:cross_origin"`，不静默丢弃。同源 iframe 的**元素**本片不枚举。
- `crates/dozer-browser-use/src/observe.rs`：
  - `observation_script(limits)` 生成固定表达式（limits 先 clamp）。
  - `ObservationSeed { target, document_id, snapshot_id, loading }` 由宿主提供；
    `decode_observation` 用 seed 盖 `ObservationV2`/`ElementRefV2` 的 target/document/snapshot，
    页面返回的 `document_id` 等同名字段被忽略（测试钉住）。
  - 二次执行限制并生成 `TruncationV2{kind:"text"|"elements"}`；校验主 frame 唯一、frame_id
    不重复、node_id 非空。
- `v2::ObservationV2` 新增可选 `viewport: ViewportV2`（默认值不序列化，旧 fixture 往返不变）。

## 2. 真实引擎 fixture

```bash
cd spike/cef-browser-probe
PROBE_FIXTURE_OUT=/tmp/dozer-cef-observe \
  bash scripts/run-observe-v2-fixture.sh --mock-keychain
```

脚本从 `dozer-browser-use` 的 example 生成观察表达式，在探针真实 CEF 页面
（主页面 + 同源 iframe + 跨源 iframe + open Shadow DOM + 表单/禁用项）求值，再由
`validate-observe-fixture.py` 校验。

2026-11-20 实测 **13/13 通过**（证据 `/private/tmp/dozer-observe-v2-140316/probe`）：

- 标题 `CEF Probe Main`；主 frame `loaded`；同源 `frame.html` 为 `loaded`；
  跨源 `127.0.0.1:8124` 显式为 `cross_origin=true / unavailable:cross_origin`。
- 正文含“可见正文”；viewport 宽高 > 0；总元素 6。
- 观察到：`textbox/名字`、`button/提交`、`combobox/选择项`、
  `button/Shadow 按钮`（open Shadow DOM）、禁用输入 `blocked` 的 `enabled=false`。
- payload 不含 `document_id`/`snapshot_id`；所有元素 node_id 为快照内编号。

## 3. 测试

- `cargo test -p dozer-browser-use`：8 项单元（含 5 项 observe/limits/identity）+
  10 项 v2 契约全部通过。
- fixture 校验器为负向严格模式：缺主 frame、错 frame 状态、丢跨源 frame、缺元素/禁用态、
  payload 携带宿主身份都会失败（命令行输出 PASS/FAIL 逐项）。

## 4. 未完成（T5 整体）

1. 同源 iframe 元素枚举、每 frame 的 document_id、OOPIF/跨源 frame 的独立 CDP session。
2. 每 frame 的 AX 子树与 OOPIF 会话（当前主 target 的 AX 树只把 iframe 标为 Iframe 节点，
   不展开其子树；页面元素 role/name 仍是 DOM 语义推断，AX 树作为独立 `accessibility` 列表）。
3. refs 的产品接线（v2 请求路径/T7）；locator 已支持 role/name、label、text、CSS 与
   snapshot ref，并在真实引擎 fixture 验证（见 §6）。
4. 条件等待、per-target 串行、operation 查询/取消与竞态测试；引擎输入已覆盖 legacy selector
   的 click/fill/scroll（见 §5），但 v2 locator/refs 动作、遮挡与滚动稳定性、输入后的副作用
   校验仍未做。
5. 产品接线：daemon/MCP 仍走 legacy wire（T7），`decode_observation` 尚未接 CEF adapter。

本片不改变 G1/G2 结论，也不把真实引擎脚本通过扩大为 Browser Use 自动化完成。


## 5. 第二片：legacy selector 的引擎输入（click / fill / scroll）

`dozer-browser-use/src/input_prepare.js` 只做解析与校验：校验 `document_id` 与当前页面一致、
唯一选择器、可见/未禁用、fill 仅接受可写文本控件，然后 `scrollIntoView` 并返回元素中心；
**不执行 `el.click()`、不写 `value`、不派发合成 input/change**。宿主在
`crates/dozer-app/src/browser_native/cef.rs` 的 `finish_input` 中用 CDP
`Input.dispatchMouseEvent`（moved/pressed/released）与 `Input.insertText` 派发真实引擎输入；
scroll 用 `mouseWheel`。读取路径沿用 2 秒宿主期限与 1 秒 CDP evaluate 预算；过期/关闭有明确错误。

2026-11-20 在已安装 0.5.338（v0.4.28）用 `browser_use` 实测（fixture `main.html`）：

| 操作 | 结果 |
| --- | --- |
| click `#box`（新页面） | `dispatched`，observe 计数 0→1 |
| fill `#name` 为“小测” → click `#submit` | `dispatched`，observe `submitted:小测` |
| click `#blocked`（disabled） | `not_interactable` |
| click `input`（多个匹配） | `ambiguous_target` |
| 旧 document_id 上 click | `stale_document` |
| scroll 0,300 | `dispatched`，observe `scroll_y=300` |

限制：结果语义仍是 legacy 的 `dispatched`（调用方需 observe 确认副作用）；无遮挡/固定头部点击
检测；无 iframe/Shadow DOM 内的坐标映射；v2 locator/refs 与 operation 查询/取消仍属 T5/T7。


## 6. 第三片：snapshot refs 与 v2 locator 解析

- 观察脚本现在接收宿主生成的 `snapshot_id`，把返回的 `n1…` 元素引用保存在页面 realm 的
  `__dozerRefs = { snapshot_id, nodes }`；引用只覆盖本次返回的元素（截断掉的元素没有 ref）。
- `locator_v2.js` 支持 `element_ref` / `role_name` / `label` / `text` / `css`：
  - `element_ref` 校验 snapshot 一致、元素仍 `isConnected`；
  - 非 ref locator 在 main document + open Shadow DOM 中检索，要求恰好一个；
  - 统一检查可见/禁用/可编辑与视口内坐标，返回元素中心；不合成输入。
- `locate.rs`：`locator_script`、`validate_ref`（target/generation/frame/document/snapshot 在
  副作用前校验）与 `decode_locator_result`（`not_found`/`ambiguous_target`/`not_interactable`/
  `stale_snapshot`/`stale_element` 等错误原样保留）。单元测试 4 项。

真实引擎 fixture（同一页面上下文先 observe 再解析）：

```bash
cd spike/cef-browser-probe
PROBE_FIXTURE_OUT=/tmp/dozer-cef-refs \
  bash scripts/run-ref-locator-fixture.sh --mock-keychain
```

2026-11-20 实测 **8/8 通过**（证据 `/private/tmp/dozer-refs-142308/probe`）：

- `by_ref`：n1 → 计数按钮（role=button，name“点击计数：0”）。
- `by_role_name`：“Shadow 按钮” → open Shadow DOM 内 button。
- `by_label`：“名字” → input（role=textbox，editable=true）。
- `by_css`：“#submit” → 提交按钮。
- `disabled` ref（n3）→ `not_interactable`；错误 snapshot → `stale_snapshot`；
  `css "input"` → `ambiguous_target`。

**未接线**：产品仍走 legacy CSS selector + 引擎输入；refs 的可点击/输入要等 v2 请求路径（T7）。
AX 树仍未接，role/name 仍是 DOM 语义推断。


## 7. 第四片：AX 树与同源 iframe 元素

- `ax.rs`：解析 CDP `Accessibility.getFullAXTree`（接受完整 reply 或 `{nodes}`），输出有界
  `AxNodeV2 { role, name, ignored, backend_dom_node_id, disabled, focused, editable }`（上限 500）；
  `attach_accessibility` 把节点挂到已有观察的 `accessibility` 字段。`ObservationV2` 的该字段
  为空时不序列化，旧 fixture 往返不变。
- 观察脚本：同源 iframe 的交互元素随主页面一起收集，带 `frame_id` 与 frame document token；
  宿主把其 `document_id` 盖成 `<main-document>:<frame>:<frame-token>`（frame 内导航会使旧 ref 失效）。
  ref map 仍在同一页面 realm，因此同源 iframe 元素也能被 ref 定位。
- 定位脚本：role/name、label、text 的候选遍历进入同源 iframe（以及其中的 open Shadow DOM）；
  `css` 仍只查主文档。iframe 元素的坐标通过祖先 frame 的 rect/clientLeft 累加为**主视口坐标**，
  点击前会把祖先 frame 一起滚入视口。
- 探针报告对 `Accessibility.getFullAXTree`/`Page.getFrameTree` 保留更大 body，供校验与 Rust 解码。

真实引擎 fixture：

- `run-observe-v2-fixture.sh` **18/18**：新增同源 iframe 元素带 `frame-1`/frame token；
  AX 树列出 `button/提交`、`textbox/名字`、`Iframe/same origin`、`Iframe/cross origin` 与
  `disabled` 状态；Rust `decode_ax_tree` 对真实报告解码成功。
- `run-ref-locator-fixture.sh` **10/10**：新增 role/name 在 iframe 内解析出 “Frame 按钮”，
  以及 iframe 元素 ref `n7` 解析成功。

仍未做：嵌套 iframe、每 frame AX 子树/OOPIF、跨源 frame 内部元素（显式列为 unavailable）、
遮挡检测与 refs 的产品请求路径（T7）。
