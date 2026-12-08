# T7 首片：MCP `observe_v2` 桥接

日期：2026-11-20
对应计划：[CEF / Browser Use](../plans/2026-11-16-dozer-cef-browser-use.md) T7
前置：T5 观察/refs/locator 四片（见 [T5 记录](2026-11-20-browser-observe-v2-t5-slice.md)）

状态：**实现、测试与隔离实例端到端验证均完成（0.5.340）。** 用户日常实例仍连接 11-17 启动的
旧 dozerd，需在其安全重启后才会加载新动作；本片不改变 G2/T7 整体结论。

## 1. 实现

- `legacy::BrowserAction` 追加 `ObserveV2`（wire 形状 `{"kind":"observe_v2"}`，只追加不改旧值）；
  `command_timeout_ms` 使用 10s 读取预算，`migrate_legacy` 不做静默等价转换。
- CEF adapter：
  - 由 `NavigationReady`（main）维护每 target 的 **document id**；关 target 时清除。
  - `observe_v2`：要求页面已 ready、有 document id，生成 `snap-<target>-<serial>` 快照 id，
    用固定 v2 观察脚本求值；`decode_observation` 用宿主 seed 盖 target/document/snapshot 与
    element refs（含同源 iframe 的 per-frame document）。
  - 第二阶段拉 `Accessibility.getFullAXTree`，`decode_ax_tree` 挂 `accessibility`；AX 失败
    仍有页面观察，只记 debug。
  - 两个阶段都有 2s/1s 宿主期限、tab 关闭/过期清理，错误分类 `page_not_ready`/
    `context_changed`/`invalid_result`。
- MCP `browser_use` 描述补充 observe_v2 的返回内容，并明确 refs 暂不能直接用于 click/fill。
- 传输仍复用 legacy `BrowserCommand`/`BrowserOutcome`（不新增 UDS wire variant），所以旧 daemon
  也能解析其余动作；只有新动作需要新 daemon 代码。

## 2. 验证

- `cargo test -p dozer-app --bin dozer --features cef-browser browser_native::`：**17/17**。
- `cargo test -p dozer-browser-use`：17 单元 + 10 契约。
- 0.5.339 以 CEF release 构建并安装；`ObserveV2` 序列化/预算测试通过。

## 3. 隔离实例端到端验证（2026-11-21）

用户日常 `dozerd` 自 2026-11-17 起持续运行（pid 69402），是当前 opencode 会话的祖先进程；
重启它会结束本会话，因此**不触碰用户实例**。改为给 `dozer_core::paths` 增加
`<PRODUCT>_STATE_DIR` 覆盖（`DOZER_STATE_DIR`），在独立目录跑完整 daemon + GUI + MCP：

1. `DOZER_STATE_DIR=/private/tmp/dozer-e2e-state` 启动一次 daemon 建库后退出，写入项目行；
2. 复制项目 1 的 `panel_layouts.json`（`left_view=Web`）与 `open_projects.json`，GUI 启动即
   打开项目浏览器面板并创建 CEF target；
3. 通过隔离 daemon 的 UDS `CreateSession` 建一个 project 1 的 shell 会话，作为 MCP 会话；
4. `dozer-mcp serve` + `browser_use {"action":{"kind":"observe_v2"}}`。

实测返回（0.5.340）：

```text
target {target_id: target-1, generation: 1}
document_id doc-target-1-2   snapshot_id snap-target-1-1
frames main/loaded, frame-1/loaded, frame-2/unavailable:cross_origin
elements 7（含 frame-1 的 “Frame 按钮”，document_id = doc-...:frame-1:<frame-token>）
accessibility 含 button/提交、textbox/名字、textbox(disabled)、combobox/选择项、
              button/Shadow 按钮、Iframe(same/cross origin)
viewport 580x790
```

验证后已终止隔离 GUI/daemon/helper 并删除临时 state；用户应用/daemon/会话未受影响。
日常实例在下次 Dozer/daemon 正常重启后即可使用同一调用。

## 4. 隔离数据根（新增能力）

`state_dir()` 支持 `<PRODUCT>_STATE_DIR`（空值等于未设置），socket、数据库、日志、CEF
profile 全部落在指定目录；这让 T8 的独立 daemon + GUI 验收不再依赖手动重启用户会话。
生产默认路径不变。

**2026-11-26 更正：** 上面“`open_projects.json`/`panel_layouts.json` 也落在指定目录”不准确。
这两个文件（以及 `layout.json`）在 `config_dir()`（`~/Library/Application Support/ai.byteboy.dozer`），
不受 `DOZER_STATE_DIR` 影响。只设 `DOZER_STATE_DIR` 时 GUI 读的是用户真实面板布局：
project 1 的 `left_view` 不是 `Web` 就不会创建浏览器面板/CEF target，且退出时可能重写用户的
`open_projects.json`。隔离验收必须同时把 `HOME` 指向临时目录；同时也能避免 daemon 回填真实
agent 历史（首次误用真实 `HOME` 时回填 428 条会话、DB 约 900MB，GUI 卡在初始同步）。见
[T8 验收](2026-11-16-dozer-cef-browser-use-acceptance.md) 的「2026-11-26：B07 真机像素验收」。

## 5. 未完成（T7）

v2 原生 UDS `BrowserRequestV2/BrowserResultV2`、capabilities/targets 查询、operation
查询/取消、幂等/结果未知记录、后台项目路由、用户接管 UI，以及 refs 驱动的 click/fill。
本片只证明“观察结果能通过 MCP 形状返回”的宿主链路；不改变 legacy 的 5s 控制预算语义。


## 6. refs 驱动的 click / fill（2026-11-21，未完成 e2e）

- 新增 `BrowserAction::ClickRef { element }` / `FillRef { element, text }`
  （wire `click_ref`/`fill_ref`），ref 直接使用 observe_v2 返回的元素。
- 宿主在副作用前校验 target/generation、当前 document（main 精确匹配；iframe 要求
  `<main-document>:<frame>:` 前缀）与最后一次 observe_v2 的 snapshot；页面 locator 再检查
  snapshot/isConnected/可见/可写，fill 先 focus/select，文本仍由 CDP `Input.insertText` 写入。
- 错误分类保留 `stale_element`/`stale_snapshot`/`page_not_ready`/`unsupported_element`/
  `not_interactable`；`ref_mismatch` 单测覆盖 target/generation/document/snapshot。
- 单测：`browser_native::` 18/18，`dozer-browser-use` 18 单测 + 10 契约。

**端到端未完成（环境阻断）**：用隔离第二 GUI 实例复跑时，0.5.341 和第二实例的已安装
0.5.340 都出现“HTTP 导航不启动、loading 保持 true”，而 about:blank 正常、用户主实例可加载
同一 URL。没有把 ref 动作记为 e2e 通过；待正常 daemon 重启或换一个能加载 HTTP 的第二实例
后复跑（命令与 fixture 已准备）。本轮不改变 G2/T7 整体结论。


## 7. 原生 v2 wire（2026-11-21，隔离实例 8/8）

不再复用 legacy BrowserCommand：MCP → daemon → GUI 全程使用
`BrowserRequestV2`/`BrowserResultV2`。

- **UDS**：新增 `RunBrowserV2`、`TakePendingBrowserV2`、`ReportBrowserV2Result` 及
  `BrowserV2Result`/`PendingBrowserV2` 应答；客户端增加对应方法与按 deadline 的传输预算。
- **daemon**：`BrowserV2Bus`（每项目一次在飞、32 条上限、重复 request_id 拒绝、过期不派发、
  超时读写区分 `Expired`/`UnknownAfterDispatch`）；`RunBrowserV2` 按 scope 的 `p<id>` 绑定项目，
  Global scope 明确拒绝。
- **GUI**：400ms 轮询同时取 v2 请求（仅当前激活项目），`CefBackend::run_v2` 支持
  `Observe` 与 `TabList`：
  - `TabList` 返回稳定 `tab-<n>`、`TargetRef`、URL/标题/active（新增 `TabInfoV2.tabs`）；
  - `Observe` 从 request 取 target，缺省时要求该 scope 只有一个 live target；校验 document/
    loading，执行 v2 脚本 + `Accessibility.getFullAXTree`，返回带 operation/status/target/
    document/observation/accessibility 的结果；
  - 新增 `ErrorClassV2::PageNotReady`；两阶段宿主期限、tab 关闭清理。
- **MCP**：`browser_v2_targets`（TabList）、`browser_v2_observe`（可传 target，缺省时先
  TabList 取 active tab）。两者都在 browser 特性组内。

隔离实例实测（0.5.343，about:blank，避免第二实例 HTTP 导航问题）**8/8**：

```text
status completed, operation_id present
target {target-1, generation 1}, document_id doc-target-1-1
observation.url about:blank, snapshot_id snap-target-1-1, viewport 301x790
accessibility [RootWebArea, none…]
```

**限制**：只接 Observe/TabList；每项目仅一个在飞请求；按激活项目轮询（无后台路由）；没有
operation 查询/取消、幂等存储、用户接管；HTTP 页面的 v2 观察仍受第二实例导航问题影响，
未做端到端。


## 8. operation 查询/取消与幂等（2026-11-21，隔离实例 11/11）

- daemon `BrowserV2Bus`：
  - 完成结果进入有界缓存（128），同一 `request_id` 的重复提交直接返回缓存结果；
  - 在飞/排队请求查询返回 `Running`；
  - `cancel` 对在飞请求返回并缓存 `Cancelled`，已完成请求原样返回缓存终态（幂等）；
  - 未知 operation_id 返回 `Failed/invalid_params`。
- UDS 新增 `QueryBrowserV2`/`CancelBrowserV2`，客户端与 MCP
  `browser_v2_operation`/`browser_v2_cancel` 接通；工具在 browser 特性组内。
- 隔离实例实测 **11/11**：observe → completed；query 返回同一 document/observation；
  cancel 已完成 operation 返回原终态；未知 id 返回 invalid_params。

限制：MCP 每次调用生成新的 request_id（客户端不能显式复用幂等键）；缓存只保留 128 条且仅内存；
当前只有同步 observe/tab list，尚无长 operation/进度与取消窗口；后台项目路由与用户接管仍未做。


## 9. 后台项目路由（v2，2026-11-22）

- GUI 命令轮询现在为**所有已打开项目**（`project_order`）取 `BrowserV2` 请求，不再只轮询聚焦项目；
  legacy BrowserCommand 仍保持激活项目语义（未改）。
- `CefBackend::run_v2` 不再要求 `self.current` 等于请求 scope，只要求该 scope **有 retained target**
  与已知 document；`TabList`/`Observe` 都能在后台项目上执行（页面隐藏时 CDP 求值/AX 仍可用）。
- `window_events` 不再因请求项目不是当前激活项目而拒绝 v2 请求；没有 target 的关闭/未访问项目
  会得到 `target_unavailable`。
- 隔离实例回归仍 **11/11**（about:blank，激活项目）。

**未做/未验**：真正的“用户在项目 B、agent 操作项目 A 且 A 有页面”需要 A 在本进程内先访问过
（target retained）；本环境无法自动切换项目（CEF 点击不可用），所以后台成功路径没有 e2e 证据。
用户接管（Idle/AgentOperating/AwaitingUser/UserTakingOver、真实输入取消写命令）仍未实现，
需要 CEF 真实输入事件钩子与接管 UI。


## 10. 原生 v2 click/fill（CSS locator，2026-11-22，隔离实例 16/16）

- GUI 适配器 `CefBackend::run_v2` 新增 `ActionV2::Click`/`Fill`：请求 target/generation 与
  document 解析、导航中 `page_not_ready`、ref 的 target/document/snapshot 校验都走与 observe
  相同的宿主路径；页面侧仍用固定 `locator_v2.js`（fill intent 负责 focus/select），副作用仍由
  CDP `Input.dispatchMouseEvent` / `Input.insertText` 产生，页面脚本不合成输入。
- 首片范围与拒绝项：仅单次左键点击；`Fill` 仅 `replace=true`；非 ref locator 仅主 frame。
  超出范围返回 `unsupported_capability`，不是静默降级。
- 结果语义：locator 在副作用前失败时映射 `not_interactable`/`ambiguous_target`/
  `target_unavailable`/`stale_document`/`stale_element`/`unsupported_capability`；成功只表示输入
  已下发（`status=completed`、无 observation），页面副作用需再次 observe 验证。
- MCP 新增 `browser_v2_click {"css"}` 与 `browser_v2_fill {"css","text"}`（可选
  `target_id`/`generation`，缺省取 active tab）；与 observe 共用 `resolve_v2_target`。
- **门控修复**：上两片新增的 `browser_v2_*` 工具未加入 `McpFeatures::tool_names()`，工具路由会
  按特性列表删除未登记路由，实际表现为 JSON-RPC `-32602 tool not found`。本次补入 click/fill
  并同步 `tools_list_golden.json` 与 `features_gating` 期望；`cargo test -p dozer-mcp
  --test features_gating --test default_product_golden` 全绿（10 项）。
- 隔离 daemon+GUI+MCP（`DOZER_STATE_DIR`，独立于用户会话）在 `file://.../fixtures/input.html`
  实测 **16/16**：about:blank observe/query/cancel 11 项保持通过；file 页原生 observe；
  `#box` click 后 `点击计数：1`；`#name` fill “小测” + `#submit` click 后 `submitted:小测`；
  禁用 `#blocked` 返回 `not_interactable`。证据层级：真实 CEF 引擎 + App-MCP，未做人工 GUI。

**未做/未验**：MCP 尚未暴露 role/name/label/text/element_ref locator（宿主已支持，ref 动作仍需
legacy 工具路径）；无 click_count>1/右键、`replace=false`、iframe 内非 ref locator、等待/进度、
用户接管；G2 人工矩阵未通过，安装包仍是运行中的旧 daemon 版本（未替换用户实例）。


## 11. 用户接管首片（2026-11-22，隔离实例 21/21）

- `dozer-browser-use::takeover` 新增纯状态机 `TakeoverState`（Idle / AgentOperating /
  AwaitingUser / UserTakingOver）与 `TakeoverTracker`：agent 写开始/结束、真实用户输入、
  等待用户、观察恢复各有显式迁移；agent 自己的事件不调用 `user_input`，不会自触发接管；
  用户输入后 `can_write()` 返回 `user_interrupted`，直到下一次成功观察清除。
- GUI 接入：v2 Click/Fill 与 legacy click/fill/scroll 在副作用前检查同一 tracker；真实输入时
  取消所有未执行的 native/legacy 写命令并回 `user_interrupted`；`TabInfoV2.state` 暴露
  `idle`/`agent_operating`/`awaiting_user`/`user_taking_over`。
- 真实输入来源：macOS AppKit 本地事件监视器（`NSEvent` keyDown/flags/鼠标按下/滚轮），按
  可见 CEF NSView 命中测试与窗口身份过滤；CDP/provider 注入输入不会变成 `NSEvent`，因此
  不会伪造接管。显式 `focus(tab)` 记录键盘归属，隐藏时清除。
- 隔离验收钩子：`DOZER_CEF_AUTOTEST_USER_INPUT=<延迟ms>` 在文档就绪后经
  `NSApplication.sendEvent` 投递一次真实 AppKit 鼠标按下/抬起（仅测试路径）。当前环境没有
  Accessibility 权限，无法用 CGEvent/cliclick 产生硬件级输入；该事件仍走真实 AppKit 事件分发
  与本地监视器，但不是物理键鼠。
- 实测（`DOZER_STATE_DIR` 隔离 daemon+GUI+MCP，`file://.../input.html`）**21/21**：前 16 项
  观察/点击/填充/operation 保持通过；用户事件后 `browser_v2_targets` 返回
  `state=user_taking_over`；随后 `browser_v2_click` 返回 `failed/user_interrupted`；一次
  `browser_v2_observe` 后回到 `idle`，再次点击成功。证据层级：真实 CEF 引擎 + App-MCP +
  AppKit 合成事件，未做人工 GUI/硬件输入。

**未做/未验**：`AwaitingUser` 只有状态与接口，尚无登录/验证码/系统 UI 触发器；未做面板接管
指示/恢复按钮；写命令在飞时被真实输入取消只有单元与代码路径证据，没有竞态 e2e；legacy 门控
未单独实测；无硬件 CGEvent 输入、IME 与多窗口/全屏矩阵；G2 人工矩阵仍未通过。


## 12. 等待用户与面板接管入口（2026-11-22，隔离实例 26/26）

- 主 frame `NavigationReady` 后运行固定的只读探测脚本：可见 `input[type=password]` 或已知
  reCAPTCHA/hCaptcha/Turnstile/Cloudflare 容器 → `awaiting_user`；只判断存在/可见，不读取
  输入值，不注入用户脚本、不绕过验证。探测结果按 target 记在 `auth_challenges`。
- 安全门：`awaiting_user` 时 agent 写命令返回 `user_interrupted`；**对登录页 observe 不会解锁**
  （观察完成时若仍有 auth challenge 则保持等待）。离开密码页后下一次导航探测为无挑战，自动
  清除并回到 `idle`；面板“交还 Agent”会清掉挑战标记并进入需重新观察的 idle。
- 面板 UI：`dozer-panel-browser` 新增中立的 `AgentState`（Idle/Operating/AwaitingUser/
  UserTakingOver），按稳定 `BrowserTab::id` 存储；地址栏内显示状态 chip，非 Operating 的接管
  状态带“交还 Agent”按钮（`Message::ResumeAgent`）。`CefBackend` 的状态迁移经
  `Message::BrowserTakeover` 回送，`window_events` 把按钮消息转成 `resume_agent`。
- 隔离验收 **26/26**：在原有 21 项上新增——打开含密码框的 `login.html` 后
  `browser_v2_targets` 返回 `awaiting_user`；写命令 `user_interrupted`；对该页 observe 后写
  命令仍被拒；导航到 `logged-in.html` 后回到 `idle`，写命令恢复。证据层级：真实 CEF 引擎 +
  App-MCP + AppKit 合成输入。

**未做/未验**：面板 chip 与“交还”按钮没有视觉/点击 e2e——当前环境没有 Screen Recording 与
Accessibility 权限（`screencapture` 失败；`orca get-app-state` 不暴露 iced 文本）；按钮路径只有
编译与状态机/视图构建测试。CAPTCHA 识别是保守启发式（主文档 only，可能误报/漏报）；iframe/
嵌套登录页、系统对话框/文件选择器、验证码交互、真实站点登录均未验；G2 人工矩阵仍未通过。


## 13. 真实 UDS 并发/幂等/取消/未知 scope（2026-11-22，隔离实例 34/34）

- **发现的饥饿**：GUI 请求轮询固定 400ms，且 daemon 每项目每 tick 只交付一个在飞请求；24 个
  v2 请求在 5s 预算内只完成 12 个、其余 `expired`。已改为**忙时 25ms / 空闲 400ms** 的自适应
  轮询（`workspace/state.rs`），同一隔离验收下 24/24 完成、operation id 全不相同、全部落在
  `target-1`。
- **重复 request_id 只在副作用上执行一次**：两个并发同 id click 中一个执行、另一个得到
  Running/缓存；完成后同 id 重试返回缓存 Completed，页面计数只 +1。
- **取消**：在 8 个 TabList 积压后提交 observe 并立即 `CancelBrowserV2`，取消回
  `cancelled`，运行方收到同一 Cancelled，`QueryBrowserV2` 仍返回 Cancelled（最多重试 5 次以
  避开完成竞态）。
- **未知项目 scope**：daemon 在 `RunBrowserV2` 入口用 `ProjectStore::path_of` 检查项目是否存在；
  `p99` 立即返回 `failed/project_unavailable`，不再等一个永远不会来的 GUI 轮询。
- 本切片所有请求走真实 UDS（`run_browser_v2`/`cancel_browser_v2`/`query_browser_v2`），
  连接隔离 daemon + 真实 CEF GUI；证据层级为 daemon/协议/真实引擎，人工 GUI 未参与。

**未做/未验**：已存在但未打开/未加载的项目仍会等到 deadline（daemon 不知道 GUI 是否持有该
project），未形成即时失败；“关闭项目/重启 GUI/在飞请求断开”没有 e2e；取消测试只覆盖读操作，
未断言被取消写操作的最大副作用次数；GUI 换代/迟到回报的串项目检查仍待 T8。


## 14. GUI 消失/项目不再轮询的即时失败（2026-11-22，隔离实例 35/35）

- 根因：daemon 只把请求放进 pending，等 GUI 轮询/回报；GUI 崩溃或项目关闭后没人取走，
  MCP 只能等到自己的 deadline（可达 30s）。
- `BrowserV2Bus` 记录每个项目最后一次 `TakePendingBrowserV2` 的时间；新增 `reap(stale, min_age)`：
  仍未派发、入队超过 min_age、且所属项目超过 stale 未被轮询的请求，直接以
  `failed/project_unavailable`（"Browser provider is not polling this project"）结束并进入
  完成缓存。daemon 启动一个 500ms tick、stale=2s、min_age=1.5s 的清理任务。
- 隔离实测 **35/35**：杀掉 GUI 后发送带 30s deadline 的 TabList，约 2.5s 内返回
  `project_unavailable`，不再挂到 deadline；此前 34 项全部保持通过。

**未做/未验**：已派发（active）的请求无法回收，只能等 GUI 结果或 deadline（写操作仍可能是
`unknown_after_dispatch`）；“关闭项目”和“GUI 崩溃”目前共用 `project_unavailable`，没有区分；
GUI 重启后 target/generation 是否跨实例复用、旧 ref 是否误命中新实例仍未验（缺少 GUI 实例
标识/lease）；重启 GUI 后的恢复路径没有 e2e。


## 15. GUI 实例身份与重启后的旧 ref（2026-11-22，隔离实例 40/40）

- 根因：CEF 的 `target-1`/generation 在进程内生成，GUI 重启后会从同值重新开始；daemon 没有
  GUI 实例标识，旧 v2 target/ref 可能误命中新进程。
- 修复（Dozer 侧，不改 Bytehost 契约）：`CefBackend` 启动时生成随机实例前缀，所有对外的
  `TargetRef.target_id` 变为 `<instance>:<cef-target>`；请求匹配、TabList、observation、element
  ref 校验统一走 `target_ref_for`/`target_matches`。旧进程的 ref 在新进程必然不匹配。
- 隔离实测 **40/40**：杀掉 GUI 后约 2.5s 现有请求 `project_unavailable`；重启后
  `browser_v2_targets` 返回新实例前缀；旧 target 的 click 返回 `failed/target_unavailable`；
  新 target 导航并 click 成功。原有并发/幂等/取消/等待用户/接管 35 项保持通过。

**未做/未验**：实例前缀只是进程内随机值，daemon 不持久化、不在 operation 层校验；旧
operation 的缓存结果仍可查询；GUI 重启后页面/cookie 恢复与多项目 target 迁移未验；已派发
请求仍只能等结果或 deadline。T7 的“实例/lease 防重复消费”只完成了 target 身份部分。


## 16. GUI 离线与项目关闭分类（2026-11-22，隔离实例 41/41）

- `reap` 不再一律回 `project_unavailable`：先看是否**还有任何项目**在 2s 内被 GUI 轮询。
  - 没有任何项目被轮询 → GUI 离线：`failed/provider_unavailable`（"Browser provider is offline"）。
  - 其他项目仍被轮询、但该请求所属项目未被轮询 → 项目已关闭：`failed/project_unavailable`
    （"Project is not open in the browser GUI"）。
- 单元测试 9 项：无轮询 → ProviderUnavailable；GUI 轮询 p1、请求 p2 → ProjectUnavailable；
  已轮询项目不会被误杀。
- 隔离 **41/41**：p2 留在数据库但不打开 → ~2s 后 `project_unavailable`（p1 仍可正常请求）；
  杀掉 GUI → 在飞 TabList 约 2.5s 内 `provider_unavailable`；重启/旧 ref/新 ref 检查保持通过。

**未做/未验**：已派发（active）请求仍无法回收；一个项目刚打开但尚未完成首次轮询的窗口内会按
“未轮询”处理；没有 GUI 实例 lease/persisted epoch，daemon 不校验 operation 归属；系统对话框、
文件选择器、真实登录站点仍未验。


## 17. MCP ref/role/name 输入与快照失效根因（2026-11-30，真实引擎 23/23）

- **暴露缺口**：`browser_v2_click`/`browser_v2_fill` 此前只接受 `css`；宿主虽已实现
  `LocatorV2::ElementRef`/`RoleName`/`Label`/`Text`，MCP 参数层没有入口。现在两个工具统一接受
  五选一定位：
  - `element`：直接粘贴 `browser_v2_observe` 的 `elements[].element`，自带
    target/generation/frame/document/snapshot/node；未传 `target_id`/`generation` 时使用 ref
    自带 target，传了则必须完全一致，不允许静默改投 active tab。
  - `role` + 可选 `name`（`exact` 控制精确匹配）、`label`、`locator_text`；
    `locator_text` 与 fill 的写入值 `text` 分开命名，避免歧义。
  - `frame` 仍用于非 ref 的同进程 iframe；ref 暂只支持主 frame，iframe ref 在派发前以
    `invalid_params` 拒绝。`css` 保持兼容。
- **真实引擎测试暴露的既有缺陷**：`browser_v2_observe` 的原生 v2 路径
  （`finish_native_ax`）只返回带 snapshot id 的 refs，却没有把该 snapshot 写入
  `last_snapshot`；旧的 legacy `observe_v2` 桥在 `finish_v2_ax` 里才写。因此从
  `browser_v2_observe` 拿到 ref 后立即 click/fill 一律返回 `failed/stale_document`。
  修复把两处完成分支收敛到 `complete_native_observation()`，函数内唯一一处写
  `last_snapshot`；重新 observe 后旧 ref 继续按设计失效。
- **测试**：
  - `crates/dozer-mcp/tests/browser_v2_input.rs` **5 项集成测试**：ref 自带 target、
    role/label/text 映射、混合/缺失/不匹配 target/iframe ref 在派发前拒绝、
    `css`/`role`/`name`/`label`/`locator_text` 五个空串字段拒绝，以及
    observe/screenshot/diagnostics/frames/upload/click/fill 七个入口的半 target 拒绝。
    所有拒绝路径都断言没有请求进入 `take_pending_browser_v2`。
  - `last_snapshot` 记录路径新增单测
    `completing_an_observation_records_the_snapshot_for_later_refs`：
    `cargo test -p dozer-app --features cef-browser --bin dozer browser_native` = **25/25**。
    AX 派发失败的降级分支本身仍未构造 `send_devtools` 失败，但它现在只调用同一个已测函数。
  - `tools_list_golden.json` 因 click/fill 参数 schema 变化按既有 `UPDATE_GOLDEN=1` 流程
    更新；`cargo test -p dozer-mcp` 全绿，`cargo test -p dozer-app --features cef-browser`
    = **1157 passed / 2 ignored**。
  - 隔离真实 CEF 实例 **23/23**，运行在干净提交 `558eadc9` 的构建上：
    `started_at=2026-11-30T08:17:51+00:00`、`finished_at=08:18:04+00:00`，
    `git_dirty=false`，`dozer`/`dozer-mcp` 均构建于 16:17:24（+08:00）且 mtime 晚于源码。
    驱动已入仓 `scripts/cef/run-v2-locators-acceptance.py`，证据
    `/private/tmp/dozer-v2-locators-state-evidence/results.json`。检查内容：element-ref click
    只触发一次、element-ref fill（input 与 contenteditable）、role/name、label、text locator
    都到达页面；重新 observe 后旧 ref 为 `stale_document` 且副作用计数不增加；错配 target
    pair 与 iframe ref 为 MCP `-32602`；重复 name 的 role 定位为 `ambiguous_target`；跨源
    `data:` frame 仍被 frame 列表显式列出而不是静默消失。
- **共用守卫的影响面**：`target_id`/`generation` 成对校验位于 `resolve_v2_target()`，因此
  不只 click/fill，observe、screenshot、diagnostics、frames、upload 也一起从“半对 target
  静默回落 active tab”改为 `-32602`。这是 fail-closed 改进；上列集成测试逐一覆盖 7 个入口。
- **未做/未验**：ref 仍限主 frame（iframe 内 ref 未接）；`type`/`press_key`/`hover`/`drag`/
  `check`/`select_option`/`scroll` 仍未暴露为 MCP 工具；`browser_v2_click` 的
  `click_count`/`button` 仍硬编码为单击左键；`exact` 只对 `name`/`label`/`locator_text`
  生效（对 `css`/`element` 传 `exact` 会 `-32602`）；`role`/`locator_text` 只搜固定交互候选集
  （links/buttons/form controls/`[role]`/contenteditable），非交互文本不匹配；role/name 走
  页面内 role 映射，不是完整 AX locator；ref 的 detach/replace 只有脚本的 `isConnected`
  检查与单测，缺真实引擎的 DOM 替换竞态；“重新 observe 后旧 ref 失效”是设计行为，agent
  每次写后仍应重新观察。
