# 浏览器 MCP 工具：删除 v1 `browser_use`，`browser_v2_*` 改名为 `browser_*`

状态：**已完成**（2026-12-11；主体 5 个提交 + 发版 0.5.396，其后两个回归修复，发版 0.5.397、0.5.398，0.5.398 已安装）。执行结果见文末。
未了结两项：`run-profile-upgrade-acceptance.py` 未测（需要不含 profile 标记代码的老 CEF 包）；Digger 下次重钉共享库 tag 时，发布说明要写明 `Request`/`Reply` 删除的变体（见上文"Digger"一节）。

> 实现时发现的计划缺口：本稿 T1 假设"v2 协议有 TabNew/TabActivate/TabClose/Back/Forward/Reload"就等于能用，
> 实测 `crates/dozer-app/src/browser_native/cef.rs` 只接了 `TabList`，其余 6 个动作全部落到
> `unsupported_capability: not wired in the native v2 path`。直接删 v1 会丢页签管理与历史，所以 T1 的
> 实际范围是"先补 GUI 执行端（复用面板 tab 状态与引擎 nav），再接 6 个 MCP 工具"。

## 决定（用户 2026-12-11）

Dozer 还没正式发布，没有外部用户：

1. 删除 v1 `browser_use`。
2. `browser_v2_*`（23 个）改成更合适的名字。

### 名字：`browser_*`（去掉 `_v2`）

`browser_v2_observe` → `browser_observe`，`browser_v2_press_key` → `browser_press_key`，其余同理（完整对照表见下）。

- **不带引擎名**（不用 `browser_cef_*`）：`v2` 是协议版本，`cef` 是实现。面向 agent 的接口不该绑实现；面板、协议类型、`dozer-browser-use` 都是引擎无关的，Digger 也可能用别的引擎实现同一套接口。
- **不带版本号**：v1 删掉后，`v2` 没有可区分的对象了，留着只会让人问"v1 呢"。
- 与现有工具不冲突：非浏览器工具是 `preview_navigate`、`get_preview_context`、`list_todos` 等，没有 `browser_*`。

**不改的**：内部类型与线上协议 `BrowserRequestV2`、`ActionV2`、`BrowserResultV2`、`schema_version: 2`、`Request::RunBrowserV2` 等。它们是协议版本，不是工具名；改了要动 Digger 共享库的线上形状，收益很小。工具名是 agent 的接口，协议类型名是实现细节。

## 必须先处理的冲突

1. **另一份设计稿与此矛盾**：`docs/superpowers/specs/2026-12-11-panel-capability-mcp-design.md`（草案，别的会话在写，未提交）写着"现有 36 个名字**永久不改**"，并把 `browser_use` 计划迁到新总线上。它的前提（"agent 配置里已写死"）在没有外部用户时不成立，**开工前要先改那份草案**：名字可改、`browser_use` 直接删、总线只迁 `preview_navigate` 与（改名后的）`browser_*`。
2. **工作目录被并发会话占用**：主工作目录在 `chore/code-quality-pass` 分支上有 46 个未提交文件，其中有 `dozer-mcp/src/server.rs`、`dozerd/src/server.rs`、`dozer-client/src/lib.rs` 与多个 `browser_v2_*` 测试。**实现用独立 worktree**，并且在开工前确认那批改动已提交并合并，否则合并时会冲突。

## 先补功能缺口：v1 里有、v2 的 MCP 里没有的

v2 **协议**有这些动作，但 **MCP 没有对应工具**（目前只有 `browser_v2_targets` = `TabList`），而 v1 的 `browser_use` 有。直接删 v1 会让 agent 失去它们，所以**先补，再删**：

| v1 动作 | v2 协议动作 | v2 MCP 现状 | 新工具 |
|---|---|---|---|
| `open_tab` | `TabNew` | **无** | `browser_tab_new` |
| `select_tab` | `TabActivate` | **无** | `browser_tab_activate` |
| `close_tab` | `TabClose` | **无** | `browser_tab_close` |
| `back` / `forward` / `reload` | `Back` / `Forward` / `Reload` | **无** | `browser_back` / `browser_forward` / `browser_reload` |
| （v2 另有）`Stop` | `Stop` | 无 | `browser_stop`（顺手补，可省略，见下） |
| `list_tabs` | `TabList` | `browser_v2_targets` | `browser_targets` |
| `navigate` `observe` `click` `fill` `scroll` | 同名 | 有 | 改名即可 |
| `observe_v2` `click_ref` `fill_ref` | `Observe` 带 ref / `Click` `Fill` 带 element | 有 | 改名即可 |

`browser_stop` 不是 v1 的能力，不属于"补缺口"，是否加由审阅时定（默认**不加**，避免范围蔓延）。

## 工具改名对照（23 个）

`targets`、`observe`、`navigate`、`operation`、`cancel`、`click`、`fill`、`hover`、`type`、`press_key`、`check`、`select`、`scroll`、`wait`、`drag`、`screenshot`、`dialogs`、`dialog`、`diagnostics`、`frames`、`upload`、`downloads`、`cancel_download`：一律把 `browser_v2_` 换成 `browser_`。

新增 6 个（`browser_tab_new/activate/close`、`browser_back/forward/reload`），合计 29 个 `browser_*`。

## v1 要删的东西（实测清单，来自 `main` @ `365240e9`）

| 位置 | 内容 |
|---|---|
| `dozer-mcp/src/server.rs`、`features.rs` | `browser_use` 工具、`BrowserUseParams`、功能分组里的名字、`instructions.rs` 里"`browser_use` 仅兼容旧调用" |
| `dozer-core/src/protocol.rs` | `Request::RunBrowserCommand`、`TakePendingBrowserCommands`、`ReportBrowserCommandOutcome`；`Reply::BrowserCommandResult`、`PendingBrowserCommands`；`BrowserCommand` 类型 |
| `dozerd/src/browser_commands.rs`（135 行）、`server.rs` | v1 总线 `BrowserCommandBus` 与三个请求的处理 |
| `dozer-client/src/lib.rs` | `run_browser_command`、`take_pending_browser_commands`、`report_browser_command_outcome` |
| `dozer-browser-use/src/legacy.rs`（398 行） | v1 的动作类型与校验 |
| `dozer-app`：`app/message.rs`、`browser_native/automation.rs`、`browser_native/cef.rs`、`platform/window_events.rs`、`workspace/state.rs` | GUI 轮询并执行 v1 命令的那一半 |
| 测试 | `dozer-mcp/tests/browser_use.rs`（246 行）及各处断言 |
| **验收脚本** | `scripts/cef/_gui_harness.py`、`_v2_accept.py` 和 15 个 `run-*.py` / `measure-*.py` 用 `browser_use` 做 list_tabs / open_tab / select_tab / navigate / observe 的底层操作，要改成新的 `browser_*` 工具 |

协议里删掉的请求/应答变体**不递增** `PROTOCOL_VERSION`：未发布、无外部用户；新旧 `dozerd` 混跑由 0.5.395 加的"版本落差徽标"提示；未知变体只会收到 `Reply::Error`。

**Digger**：不引用 v1（已查）。但 `dozer-core` 删了 `Request`/`Reply` 的变体，Digger 重钉到包含此改动的 libs tag 时，如果它对这两个枚举写了穷尽 `match`，会需要补分支；打 tag 时再核对并写进发布说明，不在本计划里处理。

## 任务顺序（每一步结束 `cargo build --workspace --all-targets` 与 `cargo test --workspace` 全绿，单独提交）

**T0 前置**：确认并发会话的改动已合并；改那份草案；建独立 worktree 与分支 `refactor/browser-tools`。

**T1 补缺口（先红后绿）**：给 6 个新工具各写一个 MCP 端到端测试（沿用 `browser_v2_navigate.rs` 的"GUI 一半由测试扮演"的写法），先看它因工具不存在而失败，再实现。此时 v1 与 v2 并存，没有任何破坏。

**T2 迁移验收脚本**：`_gui_harness.py` / `_v2_accept.py` 的底层操作改走 v2 工具（此时旧名字还在）。单独提交，便于出问题时回退。

**T3 删 v1（先红后绿）**：
- 先改 `tools_list_golden.json` / `initialize_golden.json` / `features_gating.rs`，让它们要求"没有 `browser_use`"，看它们失败（红）；
- 再删 MCP 工具、协议变体、`dozerd` 总线、客户端方法、`legacy.rs`、GUI 侧处理与测试；
- 删完后再次 `cargo build --workspace --all-targets`，并人工 `grep` 一遍 v1 的符号名，保证没有遗漏。注意：`main` 上仍有 27 个文件带 `allow(dead_code)`，遗留的未使用代码**不一定**会被编译器报出来（并发会话的"代码质量整理"分支在清理它们，但还没合并）。

**T4 改名（先红后绿）**：
- 先改黄金文件与 `features_gating.rs` 为新名字（红）；
- 再改 `server.rs` 的 23 个方法名/工具名、`features.rs`、`instructions.rs` 的 playbook 文字、各 `browser_v2_*.rs` 测试（文件名也改成 `browser_*.rs`）、验收脚本里的工具名；
- `docs/user_guide/mcp.md`、`docs/user_guide/browser-use.md` 更新为新名字；历史 plan / review 文档**不改**，它们记录的是当时的事实。

**T5 全量验证**：`cargo test --workspace`、`scripts/check-i18n.sh`、`cargo clippy --all-targets`、`cargo fmt --check`；用 `DOZER_CEF=1` 构建并跑 `scripts/cef/run-browser-agent-usability-acceptance.py` 与几个主要验收脚本，确认迁移后的 harness 真的能跑通。

**T6 发版**：发新版；**必须重启 `dozerd`**（GUI 与 MCP 要认同一套请求），重启前告知用户；opencode 等 agent 要重启，工具名变了。

## 风险

- **agent 侧**：所有正在跑的 agent 会话在重启前仍用旧工具名，调用会报"工具不存在"。未发布、无外部用户，可接受；发版说明里写明。
- **验收脚本迁移**：15 个脚本依赖 v1 的底层行为（例如 `open_tab` 返回的格式）；改成 v2 后要逐个确认它们仍能跑通，所以 T2 单独提交、T5 实跑。
- **Digger 的 libs tag**：删协议变体与改名都在 tag 之后才会影响它，见上。
- **并发会话**：这是本计划最大的执行风险，见"必须先处理的冲突"。

## 不做

- 不改协议类型名与 `schema_version`。
- 不加 `browser_stop`（除非审阅时要求）。
- 不动 `preview_navigate` 及其总线（另一份设计稿在管）。
- 不做运行时可切换的工具别名：没有外部用户，不需要新旧并存。

## 执行结果（2026-12-11）

- 提交：`feat(browser)` 补 6 个 v2 动作的 GUI 执行与 MCP 工具 → `test(cef)` 验收脚本迁移（`_legacy_browser`
  适配层，脚本调用形状不变）→ `refactor(browser)!` 删除 v1 → `refactor(browser)!` 改名 `browser_*` →
  `fix(ssh)` 修掉阻塞发版的 i18n 门禁（与浏览器无关的既有问题），随后发版 0.5.396。
- 代码验证：`cargo test --workspace`、`cargo test -p dozer-app --features cef-browser`、
  `cargo clippy --all-targets`、`cargo fmt --check`、`check-log-scope.sh`、`check-shared-deps.sh` 全绿；
  `check-i18n.sh` 在修掉 ssh 占位宽度后同样通过。
- 真机验证（CEF 0.5.396 包）：`run-browser-agent-usability-acceptance.py` 17/17；
  `run-b01-popup-nav-acceptance.py` 29/29（1 skipped：`stop` 无工具暴露），其中
  `history_back/forward/reload` 走的是新工具，reload 恰好重取一次（没有 sync 二次导航）。
- 事后补跑（0.5.396 包）：`run-clear-scope` 19/19、`run-b09-download-cancel` 15/15、`run-b12-park-scope` 23/23
  （先补了 `_legacy_browser.structured`，迁移时漏了）、`measure-crash-recovery` **失败**。
- **迁移引入的回归（0.5.397 修复）**：`browser_reload/back/forward` 的目标解析 `resolve_nav_target` 拒绝渲染进程已崩溃的页签，
  而崩溃标记只在 reload 触发的导航完成后才清除，崩溃页签无法恢复（旧 v1 reload 走另一条路径，没有这个检查）。
  修复为纯函数 `pick_nav_target`（不看崩溃状态）；真机 3/3 轮恢复（约 0.9s，旧版约 0.45s）。
  教训：计划里"先补 GUI 执行端"时只覆盖了正常路径，崩溃/失败路径要对照 v1 行为逐项核。
- **第二个回归（0.5.398 修复）**：`browser_navigate` 的目标解析沿用 `resolve_native_target`，要求页面已崩溃以外、
  不在加载中、已有 document，所以崩溃/卡在加载/弹出对话框的页面无法再用 navigate 脱困。v1 的 navigate 走面板导航，
  没有这些检查，删 v1 后才暴露。修复为 `pick_navigate_target`（只要求页面存在）。
  真机：`e2e-fault-flows` 43/52 → 52/52，`b07-b08` 42/45 → 45/45，`hidden-input` 11/14 → 14/14，
  `public-sites` 35/37 → 44/44（后三者是同一原因的连带失败）。
- 其余脚本补跑（0.5.397）：`broker` 16/16、`takeover` 14/14、`v2-locators` 103/103、`engine-unavailable` 13/13、
  `b09-chooser` 29/29、`b10` 25/25、`measure-resources` 跑完。`profile-upgrade` 需要不含 profile 标记的老 CEF 包，未测。
- 教训：计划里"v2 覆盖 v1"要逐动作核**失败路径**（崩溃、加载中、对话框），而不只是正常路径。
- 已知限制：面板不在屏幕上时新建的页签没有引擎 target，要等面板显示后才可驱动（v1 是直接拒绝）；
  `browser_back/forward` 落地后靠 `UrlChanged` 回写面板地址，与工具栏按钮走同一条路径。
