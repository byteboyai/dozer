# 面板能力声明与通用调用总线设计

**状态：草案，待审阅（2026-12-11；代码口径对齐到 `main` 0.5.399，浏览器工具改名与 v1 删除之后）**

取代 `2026-09-18-panel-capability-tools-for-agents-design.md`（该稿停在"待审阅"，其中的机制从未落地，
且前提已变：当时 dozer-mcp 只有 5 个 tool，面板库尚未拆出）。本稿保留它已由用户定案的语义，重画架构。

## 1. 背景

现状（2026-12-11 核实）：

- `dozer-mcp` 的工具在 `server.rs` 里逐个手写 `#[tool]`，`features.rs` 把名字分成六组开关
  （memory / summary / todos / preview / file_edit / browser），共 **41 个**：12 个非浏览器工具 + 29 个 `browser_*`。
  v1 `browser_use` 已删除、`browser_v2_*` 已改名为 `browser_*` 并新增 6 个页签/历史工具（`browser_tab_new/activate/close`、
  `back/forward/reload`），均已发布（0.5.396–0.5.398，见 `2026-12-11-browser-tools-drop-v1-and-rename.md`）。
  **只改了工具名，协议名没改**：`RunBrowserV2`、`BrowserRequestV2`、`schema_version: 2`、dozerd 的 `BrowserV2Bus` /
  `browser_v2_commands.rs` 都还叫 v2（它们是协议版本，不是工具名）。
  **分组开关 ≠ 分层**：`locate_in_file` 在 `preview` 组、`apply_precise_edit` 在 `file_edit` 组，而 §7.5 里它们同属 L1；
  开关组继续按"功能"，层次按"依赖"，两者是正交的两个维度。
- 整个仓库没有 `CapabilityRegistry` / `CapabilityDecl` / `CapabilityPolicy`；没有面板声明能力的机制。
- 面板库（`dozer-panel-*`）已拆成 10 个，Digger 引用其中 9 个；`dozer-panel-host` 依赖闭包不含 dozer-app / dozer-client / dozer-core。
- Usage、Conversations、Git Log、File History、Search、Database、SSH、Code Health 没有任何 MCP 接口。

`dozer-mcp` 自己不持有数据，每次调用现连 dozerd。按"谁来答"，现有工具分三条路径：

| 路径 | 工具 | 答的一方 | 机制 |
|---|---|---|---|
| A 守护进程直答 | todo 4 个、memory 3 个、`submit_session_summary`、`locate_in_file`、`apply_precise_edit` | dozerd | 数据与逻辑在 dozerd（`todo.rs`/`memory.rs`/`file_mutation.rs`…），GUI 没开也能用 |
| B 缓存读 | `get_preview_context` | dozerd 内存缓存 | GUI 推、dozerd 缓存（`preview_context.rs`），回包带 `updated_at_ms` |
| C 转 GUI 执行 | `preview_navigate`、`browser_*` | GUI 进程 | dozerd 只做中转：入队 → GUI 轮询 `TakePending…` → 执行 → `Report…Outcome` → oneshot 回给 dozer-mcp |

C 类现在是两套各写各的总线：`PreviewCommandBus`（`preview_commands.rs`）与 `BrowserV2Bus`（`browser_v2_commands.rs`）。v1 的 `BrowserCommandBus` 已随 `browser_use` 一起删除。

## 2. 目标与非目标

**目标**

1. 能力以面板为归属：面板声明自己愿意给 agent 用的能力（名称、参数 schema、策略、执行位置）。
2. 共享库面板在**库里**声明，Digger 引同一个库即得同一份清单；内置面板（见 §3）在 `dozer-app` 里声明。**P6 已实现（2026-12-13）**：五个共享面板库各自有 `capabilities` feature 与 `capabilities::SPECS`（界面部分在 `ui` feature），`dozer-mcp` 只开 `capabilities`；`git_log` 是内置面板，声明留在 `dozer-git-log`。
3. 声明只是数据，不带实现、不引入 dozerd / dozer-core / GUI 依赖。
4. C 类（必须在 GUI 里执行）统一到**一条通用调用总线**，新增面板能力不再复制一套队列/waiter/超时逻辑。
5. `tools/list` 由注册表生成，不再逐个手写 `#[tool]`。**P6 已实现（2026-12-13）**：`dozer-mcp` 的 `#[tool]` / `#[tool_router]` 已全部删除，`tool_router()` 由五个面板库 + `dozer-git-log` 的声明（`CapabilityToolSpec`）逐条构造，工具黄金文件逐字不变。
6. 本稿**不改任何现有工具名**：浏览器工具改名已由 `2026-12-11-browser-tools-drop-v1-and-rename.md` 做完并发布，
   迁入注册表的 41 个名字此后固定。
7. 保留 `apply_precise_edit`（用户 2026-12-11 裁决）。

**非目标**

- 不把 Git Log / File History / Search / Database / SSH / Code Health 抽成共享库——它们是 Dozer 作为 AI IDE 的内置功能（用户裁决）。
- 面板之间互访不走 MCP（`dozer-v2-面板独立性与服务化要求.md` Q1 已决）；MCP 只是 agent 通道。
- 不改 dozer-mcp 的 stdio 形态，不改会话→项目的归属解析（`scope.rs`，以工作目录为准）。
- 本期不要求所有面板都有能力；先建机制，迁现有工具，再选一两个新面板作首个新增消费者。
- 不做能力间依赖/编排。

## 3. 面板归属

| 类别 | 面板 | 能力声明放在 |
|---|---|---|
| 共享库面板 | todo、files、project、browser、conversations、usage、group-chat、preview、agent | 各自 `dozer-panel-*` 库 |
| 内置面板 | git_log、file_history、search、database、ssh、code_health | `dozer-app/src/extensions/<面板>` 旁 |

## 4. 能力声明

### 4.1 新 crate `dozer-capability`

依赖只有 `serde`、`serde_json`（同 `dozer-model` 的纪律），被面板库、dozer-app、dozerd、dozer-mcp 共用。

```rust
pub struct CapabilityDecl {
    pub name: &'static str,          // MCP tool 名
    pub panel: &'static str,         // 与 PanelKind 面板名一致（file、git_log、todo…）
    pub description: &'static str,
    pub params_schema: fn() -> serde_json::Value,   // P6 已落地：面板库用 `dozer_capability::schema_of` / `empty_schema` 生成
    pub policy: CapabilityPolicy,    // ReadOnly | Write | NeedsApproval
    pub exec: ExecLocation,          // Local | Daemon | Cached | Gui
    pub group: &'static str,         // 对应 McpFeatures 的开关组
}

pub enum ExecLocation {
    Local,                           // 在 MCP 进程内执行，只需项目路径，不依赖 dozerd / GUI（§7.5）
    Daemon,                          // 路径 A
    Cached,                          // 路径 B，需声明新鲜度语义
    Gui(GuiExec),                    // 路径 C
}

pub struct GuiExec {
    pub concurrency: Concurrency,    // SerialPerProject | Parallel
    pub timeout_ms: u64,
    pub mutating: bool,              // 决定超时后是 timeout 还是 unknown_after_dispatch
    pub cancellable: bool,
}
```

命名：现有 41 个名字此后固定（改名窗口已随上述 plan 关闭）；新增能力带面板前缀（`git_log_list`、`search_code`）。

### 4.2 声明由谁链接——关键取舍

dozerd 不能依赖面板库（它们带 iced）。而 A 类能力必须在 GUI 没开时也可用，所以不能靠"GUI 启动后把清单推给 dozerd"。因此按执行位置分流：

- **A / B 类**：声明与实现一起放在 dozerd 一侧（各领域的 headless 模块，如 `todo.rs`），启动即注册，不依赖 GUI。
- **C 类**：声明放在面板库 / dozer-app 里，**GUI 启动时向 dozerd 注册**（带 `gui_instance` 租约；GUI 退出或租约过期即注销）。`tools/list` = 静态 A/B + 当前存活 GUI 注册的 C。

为保持兼容（O1 已决）：C 类工具**始终列出**，GUI 未注册时调用返回 `provider_unavailable`。因此 `tools/list` 里 C 类部分来自「已知声明」（dozer-mcp 随发行版带一份 C 类声明快照，或由 dozerd 缓存最近一次 GUI 注册的清单），而不是仅看当前存活的注册；快照与 GUI 实际注册不一致时以 GUI 注册为准，快照只用于列出。快照如何生成与防漂移，见 §9 的一致性测试。

## 5. 通用 C 类调用总线（`CapabilityBus`）

在 dozerd 里取代两套现有总线（`PreviewCommandBus`、`BrowserV2Bus`），抽象出共同骨架：

| 操作 | 说明 |
|---|---|
| `enqueue(project_id, capability, args) -> (request_id, rx)` | 重复 request id 拒绝（沿用 `PreviewCommandBus` 的约束） |
| `take(project_id, gui_instance) -> Vec<Pending>` | GUI 轮询取走；按 `concurrency` 决定每项目同时下发几条 |
| `report(result, gui_instance) -> bool` | 校验归属项目与租约；过期则拒绝 |
| `query(request_id)` / `cancel(request_id)` | 仅 `cancellable` 能力；沿用 `BrowserV2Bus` 的 operation 语义 |
| 超时 | `mutating=false` → `timeout`；已下发且 `mutating=true` → `unknown_after_dispatch`（"先观察再重试"） |
| 清扫（`reap`） | 沿用现有两道：①`reap(2s, 1.5s)`——**未下发**的请求，若该项目超过 2 秒没被 GUI 轮询且已排队满 1.5 秒，快速失败；GUI 整体不再轮询判 `ProviderUnavailable`，GUI 活着但该项目没开判 `ProjectUnavailable`。②`reap_active(2s)`——**已下发**的请求，GUI 停止轮询则判 `unknown_after_dispatch`，**绝不重放**。dozerd 每 500ms 清扫一次（`server.rs` 启动时起的后台任务） |
| 启动宽限 | 沿用 `STARTUP_GRACE`（3 秒）：GUI 首次轮询前不立即判 `provider_unavailable` |

线上协议只追加不修改：旧的 `RunPreviewCommand` / `RunBrowserV2` 保留并在内部转发到总线；新增通用 `RunCapability` / `TakePendingCapabilities` / `ReportCapabilityResult`。
**给 Digger 的提醒**：v1 删除时已经从 `dozer-core` 的 `Request`/`Reply` 里删了变体，plan 记录"Digger 重钉新 libs tag 时若对这两个枚举写了穷尽 `match` 需要补分支"。本稿再往这两个枚举**追加**变体，同样有这个风险，打 libs tag 前要核对 Digger 的 `match` 并写进发布说明。

> **P3 已实现（2026-12-12）**：`CapabilityBus` 是 `BrowserV2Bus` 的泛化（同一把锁、有界队列、waiter、已完成缓存、`gui_instance` 租约、两道清扫、`STARTUP_GRACE`），并多出两处：`Concurrency::Parallel` 的能力每项目可同时下发多条；`take` 可按能力名过滤，旧预览请求因此可以直接复用同一条总线。`PreviewCommandBus` 已删除，`preview_navigate` 已迁到 `RunCapability`；**`BrowserV2Bus` 与 29 个 `browser_*` 本期不动**（P4）。计划见 `docs/superpowers/plans/2026-12-12-panel-capability-mcp-p3-capability-bus.md`。`query` / `cancel` 的总线实现已就绪并测试，但 `QueryCapability` / `CancelCapability` 线上请求推迟到 P4（`preview_navigate` 不可取消）。
>
> **P4 已完成（2026-12-13）**：`BrowserV2Bus` 与 `browser_v2_commands.rs` 已删除；旧的五条浏览器线上请求保留为总线适配层（形状不变），`dozer-mcp` 与 `dozer-app` 改走 `RunCapability` / `QueryCapability` / `CancelCapability`。浏览器专有的状态与文案映射集中在 `dozer-core::browser_capability`（纯函数），总线本身没有浏览器分支；`browser_operation` / `browser_cancel` 由总线的 query/cancel 直接应答，不派发给 GUI。**O4 的答案是"能"**：`SerialPerProject` + `mutating = !is_read_only(action)` + `cancellable` 足以表达 v2 的语义，`browser_v2_wire_characterization.rs` 的 15 个用例在迁移前后一个字符都没改。计划见 `docs/superpowers/plans/2026-12-12-panel-capability-mcp-p4-browser-migration.md`。

Browser v2 协议的专有语义（每项目同时只有一条在执行、有界待处理队列、operation_id 查询/取消、两道清扫）用 `GuiExec` 的参数表达；表达不了的部分在迁移阶段 3 再评估，**不为迁移而削弱 v2 的语义**。

## 6. 策略与审批

- 面板有默认策略，单个能力可覆盖（如 database：`db_query` 只读，`db_execute` 需审批）。
- `NeedsApproval`：GUI 弹**原生确认框**（独立窗口机制，见 CLAUDE.md "新增浮层"），批准才执行，拒绝回明确的"被拒绝"结果，不静默失败。
- `apply_precise_edit` 归 `Write`：保持现有约束（`expected_text` 冲突检测、必填 `summary`、写入记入 edit_history）。
- 审批流程放第二期；一期所有迁入的现有工具维持现有行为（不新增确认框）。

## 7. dozer-mcp 动态化

- `tools/list` 从注册表生成；`tools/call` 按名查表，A 类走现有 dozerd 接口，C 类走总线。
- `McpFeatures` 的六个开关保留，改为按声明里的 `group` 过滤；`features.rs` 的 `tool_names()` 与服务器注册一一对应的测试改为"注册表与开关一致"。
- **已核实（O2）**：不需要手写 `ServerHandler`。`#[tool_router]` 生成的 `ToolRouter` 支持运行时 `add_route` / `remove_route`，现有 `with_options` 已用它按开关裁剪；动态能力用 `ToolRoute::new_dyn` 加入即可，`tools/list` 与 `tools/call` 仍走原有 `#[tool_handler]`。

## 7.5 MCP 三层（用户 2026-12-11 提出，取代此前的 helper / 完整 MCP 两分法）

按"运行依赖"分三层，**每一层对应一种用途**。分层依据就是 §4.1 的 `ExecLocation`，不需要给工具另行手标：

| 层 | `exec` | 依赖 | 目的 | 典型工具 |
|---|---|---|---|---|
| L1 通用层 | `Local` | 只需项目路径；不依赖 dozerd / GUI | 给用户一批与 Dozer 无关的通用工具 | `locate_in_file`、`apply_precise_edit`、`git_log` 读历史部分；将来的 browser use、computer use |
| L2 dozerd 层 | `Daemon` | 需要 dozerd | 让**外部 agent** 操作 Dozer | Todo 4 个、Memory 3 个、`submit_session_summary` |
| L3 GUI 层 | `Cached` / `Gui` | 需要 GUI（经 dozerd 中转） | 让**内部 agent**（Dozer 内拉起的）操作 Dozer | `get_preview_context`、`preview_navigate`、`browser_*`、`git_log` 的"当前选中提交" |

三层是**逐层叠加**的：L2 = L1 + 本层，L3 = L1 + L2 + 本层。这样 agent 只配一个 server，不会出现同名工具重复。对外是三个 profile：

| profile | 包含 | 谁用 | 配置方式 |
|---|---|---|---|
| `helper` | L1 | 任何 agent，包括完全不用 Dozer 的场景 | 用户手动配置 |
| `daemon` | L1 + L2 | 外部 agent 操作 Dozer | 用户手动配置 |
| `full` | L1 + L2 + L3 | Dozer 内集成的 agent | Dozer 自动注册（现 `ensure_mcp` 的行为） |

形态：同一个 crate，`--profile helper|daemon|full`，是否拆发行物见 O7。命名倾向连字符（`dozer-helper` 等）。

**依赖与受众是两件事，别混。** 分层靠依赖，受众靠配置：L2 对外部 agent 可用，但没有哪条规则禁止内部 agent 用 L2，`full` 本来就包含它；外部 agent 也可以连 `full`，只是 L3 工具会报 `provider_unavailable`（O1）。因此"2 给外部、3 给内部"是**默认配置**，不是访问控制。

**需要特别处理的几处**

- **L1 里的 browser use 与现有浏览器工具不是一回事。** 现有 `browser_*`（29 个）驱动的是 Dozer 内嵌的 CEF 浏览器，在 GUI 进程里，属 L3。L1 的 browser use 需要另一个自带引擎的实现（如独立无头浏览器），与"CDP agent 浏览器已推迟"的既有结论相关，**不在本期范围**，只在分层里留位。
- **computer use 的系统权限归谁。** macOS 辅助功能/屏幕录制权限挂在"责任进程"上；helper 由外部 agent 拉起时，责任进程是那个 agent 或终端，不是 Dozer。这与"PTY 里跑 agent-desktop 被拒因责任进程是 dozerd"的既有结论同类。computer use 进 L1 之前要先验证权限归属，**本期不做**。
- **`submit_session_summary` 按依赖在 L2，但需要会话。** 外部 agent 没有 Dozer 会话，调用只会失败。声明里加 `requires_session`：没有会话环境时不列出，而不是列出后报错。
- **L1 的写操作没有 Dozer 的编辑历史。** `apply_precise_edit` 在 L1 独立运行时不连 dozerd，也就不写编辑历史；连着 dozerd 时才可选上报并标"外部 agent"（O8）。

## 7.6 L2 写入归属（O11 查实结果）

| 数据 | 现状 | 外部 agent 写入时 |
|---|---|---|
| Memory | 记 `created_by`/`updated_by`（`AgentKind::label()` 或 `"user"`），改动有 `memory_history` 快照 | 项目内没有存活会话时标成 `unknown`；与某存活会话同工作目录时被误归到该会话的 agent |
| Todo | 记 `created_by`/`updated_by`（`AgentKind::label()`、`"user"` 或 `"external"`；旧数据/未声明为 `NULL`），文字或状态变化时更新 `updated_by`；`assigned_agent` 仍只表示指派对象 | 无从区分 |
| 编辑历史（`apply_precise_edit`） | 记 `actor`（agent 标签）与 `session_id`；`session_id` 缺失时写空串 | 同 Memory 的归属问题；L1 独立运行时本来就不记（O8） |

**建议（待确认）**

> **P2 已实现（2026-12-12）**：第 1 条（收窄后：只有进程里完全没有会话环境变量才算 `external`，有会话时仍按既有工作目录规则走）、第 2 条；第 3 条（Todo `created_by`）推迟到 P2b。计划见 `docs/superpowers/plans/2026-12-12-panel-capability-mcp-p2-daemon-profile.md`。
>
> **P2b 已实现（2026-12-14）**：第 3 条完成，并同时记录 `updated_by`（只在文字或状态变化时写）。`todos` 表追加可空 `created_by`/`updated_by` 列，`TodoInfo` 与写请求只追加字段；MCP 写入方声明 `AgentKind::label()` 或 `"external"`，GUI/群聊转待办声明 `"user"`，未带 `actor` 的写入记 `NULL`。卡片只在创建者或最后修改者是 agent/`external` 时显示来源。计划见 `docs/superpowers/plans/2026-12-14-todo-attribution.md`。

1. 在 `Scope` 里区分"来源渠道"：`integrated`（环境变量里的会话 id 与项目一致）与 `external`（仅靠工作目录推出项目）。`session_in_cwd` 那条"同 cwd 取最新存活会话"的推断仅用于填 agent 种类，不再把外部调用算作该会话本身。
2. Memory：外部写入的 `updated_by` 标为 `external`（或 `external:<已知 agent>`），不动表结构。
3. Todo：给表加 `created_by`（可空，旧行为 `NULL`）。这是 schema 追加，不改既有字段；`TodoInfo` 里加 `#[serde(default)]` 字段，线上形状只追加。
4. 这几项都不阻塞 L1 / helper 的落地，放进 §8 阶段 1 之后。

## 8. 迁移顺序

1. **骨架**：`dozer-capability` crate、注册表、`tools/list` 动态化（输出与现状逐字相同），先迁 12 个非浏览器工具；同阶段把 `file_mutation.rs` 的纯逻辑搬进新 crate（O10），使 `locate_in_file` / `apply_precise_edit` 成为 `Local` 能力，helper profile 随之可用。**P6 补充（2026-12-13）**：骨架之后又走了一步——41 个工具的声明（含说明与参数 schema）搬进各自的面板库，`dozer-mcp` 只留处理器，`#[tool]` 宏全部删除；`tools/list` 输出仍逐字不变。
2. **总线**：实现 `CapabilityBus`；先迁最简单的 `preview_navigate`，再迁改名后的 `browser_*`（29 个：原 23 个 + 6 个页签/历史工具）。`browser_use` 已删除，不在迁移范围内。**P3 已完成：`CapabilityBus` + `preview_navigate`（2026-12-12）。**
3. **browser 一致性**：迁完带一致性测试（同一批请求在新旧总线上结果相同，含 `reap` / `reap_active` 的触发与错误类别）；任何语义缺口回到 §5 调整总线而非削弱 v2。**P4 已完成：`browser_v2_wire_characterization.rs` 的 15 个用例迁移前先绿、迁移后不改仍绿（2026-12-13）。**
4. **首个新增消费者：git_log**（O6 已决），验证"面板声明 → agent 可用"端到端。**P5 已完成（2026-12-13）**：`dozer-git-log` 声明 `git_log_list` / `git_log_files`（L1，进程内 bytegit）与 `git_log_selection`（L3，走既有 `RunCapability`，不新增线上类型），`dozer-mcp` 用 `ToolRoute` 动态注册（`CapabilityToolSpec` 带上描述与手写 schema）；`McpFeatures` 增加 `git_log` 开关组。
5. **审批（二期）**。

每阶段独立分支、审阅后合并；每阶段保持当期全部工具可用。

## 9. 门禁与测试

- 每个声明的能力必须有处理器（A 类有 dozerd 实现、C 类有 GUI 实现），缺失时测试失败。
- `dozer-capability` 的依赖闭包用 `check-host-deps.sh` 同类脚本钉死（不得出现 iced / dozer-core / dozerd）。
- 兼容测试：迁移前后 `tools/list` 中当期工具集合（现为 41 个）的 schema 逐字相同。`features.rs` 的 `all_tool_names()` 是现成的比对基准。
- 总线测试：重复 id、租约过期、超时分类（只读 vs 变更）、GUI 未启动的宽限期。

## 10. 待决项

| # | 问题 | 倾向 |
|---|---|---|
| O1 | GUI 没开时是否仍列出 C 类工具 | **已决（2026-12-11）：仍列出，调用时报 `provider_unavailable`，保持兼容** |
| O2 | rmcp 动态 `tools/list` 与宏共存方式 | **已消解（2026-12-11）**：锁文件里 rmcp 为 3.8.0，`ToolRouter` 自带 `add_route` / `remove_route` / `ToolRoute::new_dyn`，`with_options` 现在就是用 `remove_route` 按开关裁剪的；**不需要手写 `ServerHandler`**，宏路由与动态路由共存即可 |
| O3 | B 类（缓存读）的新鲜度语义怎么声明 | 声明里带 `max_age_ms`，回包统一带 `updated_at_ms` |
| O4 | Browser v2 协议的专有语义（含两道清扫的触发条件与错误类别）能否完全由 `GuiExec` 参数表达 | **已决（2026-12-13，P4）**：能。`SerialPerProject` 表达"每项目一条在途"、`mutating = !is_read_only(action)` 表达写动作的下发后失联语义、`cancellable` 表达 query/cancel；两道清扫与租约在总线上原样复用。迁移前后 15 个特征化用例逐字不变（含 `Failed`+`unknown_after_dispatch` 与 `UnknownAfterDispatch` 状态两种失败、`Browser provider is offline`、`Project is not open in the browser GUI`、`Operation cancelled`、`unknown browser operation id`、大 `capture` 往返） |
| O5 | 能力注册的租约与多 GUI 实例（`gui_instance`）的关系 | 沿用原 `BrowserV2Bus` 的 `gui_instance` 租约，P4 起它就是 `CapabilityBus` 自己的机制。**P3/P4 已实现**：新实例接管时旧实例在途请求判 `unknown_after_dispatch`，旧实例此后的 take/report 被忽略，`None` 的旧提供方既不占用也不扰动租约 |
| O6 | 新增内置面板能力的首个候选 | **已决（2026-12-11）：git_log**。**已实现（2026-12-13，P5）**：三个工具，`git_log_list`/`git_log_files` 为 L1（helper/daemon/full 都有），`git_log_selection` 为 L3（仅 full）；不提供 diff/patch，不输出作者邮箱 |
| O7 | 三个 profile 是同一二进制的参数，还是拆成多个发行物 | 倾向同一 crate、`--profile`，先不拆发行物 |
| O8 | `apply_precise_edit` 在 L1 的编辑历史 | **已决（2026-12-11）**：放进 L1、去掉会话要求；独立运行时不记编辑历史，连着 dozerd 时可选上报并标"外部 agent" |
| O9 | 外部 agent 用 `daemon` profile 时 dozerd 没在运行 | **已决（2026-12-11）**：不自动拉起，明确报"dozerd 未运行"。**已实现（2026-12-12，P2）**：`tools/list` 不受影响，调用 L2 工具时报 `dozerd 未运行(连接 <socket> 失败);请先启动 Dozer,dozer-mcp 不会自动拉起它` |
| O10 | `Local` 能力的逻辑搬到哪个 crate | **已决（2026-12-11）**：不并入 `dozer-file-io`（其 Cargo 注释明确刻意不依赖 `dozer-model`，而 `LocateMatch` 来自 `dozer-model`）；新建依赖 `dozer-file-io` + `dozer-model` 的小 crate 承接 `file_mutation.rs` 纯逻辑，线上形状不变 |
| O11 | L2 工具的写入归属：外部与内部 agent 写同一项目 Todo/Memory 时怎么标来源 | **已查（2026-12-11）**，现状：Memory 已记 `created_by`/`updated_by`（`AgentKind` 标签或 `"user"`）并有 `memory_history` 表；Todo **完全不记来源**（`add_todo` 把解析出的 agent 丢弃，`assigned_agent` 是"指派给谁"，不是"谁创建"）；外部 agent 在项目里没有存活会话时标签是 `Unknown`；若恰好与某个存活会话同工作目录，会被归到那个会话（`session_in_cwd` 取同 cwd 最新的存活会话）。结论与建议见 §7.6 |
| O12 | L1 的 browser use / computer use 何时做、怎么做 | 本期不做；computer use 先验证权限归属（见 §7.5） |
