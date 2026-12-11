# 能力注册表与 L1 helper profile（P1）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**分支要求：** 在独立分支（建议 `feat/capability-p1`，从 `main` 切出，或独立 worktree）上做，审阅后合并；不要直接在 `main` 上提交。`main` 上常有并发的发版提交，开工前先 `git log --oneline -5`。

**状态：已完成（2026-12-11）**

**Goal:** 建立 `dozer-capability` 声明类型与 41 个现有工具的注册表，把 `locate_in_file` / `apply_precise_edit` 的纯逻辑搬到不依赖 dozerd 的 crate，并让 `dozer-mcp serve --profile helper` 在**没有会话、没有 dozerd、没有 GUI** 时提供这两个工具。

**Architecture:** 注册表是一张静态声明表（名称、面板、功能组、策略、执行位置），`McpFeatures::tool_names()` 改为由它按组派生，对外行为逐字不变。rmcp 3.8.0 的 `ToolRouter` 已支持 `add_route` / `remove_route`（`ToolRoute::new_dyn`），因此**不手写 `ServerHandler`**：现有 `#[tool]` 宏路由保留，helper profile 在构造时把这两个工具的路由换成进程内实现。

**Tech Stack:** Rust 2024 workspace、rmcp 3.8.0（锁文件）、schemars 1、`dozer-file-io`、`dozer-model`。

**Spec:** `docs/superpowers/specs/2026-12-11-panel-capability-mcp-design.md`（§4、§7、§7.5、§8 阶段 1；O2/O8/O10 已决）。

## 本计划范围与有意偏离

- **只做 spec §8 阶段 1 的子集**：骨架 + 注册表 + `Local` 能力 + `helper` profile。不含：通用总线（阶段 2）、浏览器迁移（阶段 3）、git_log（阶段 4）、审批（二期）、`daemon` profile 与外部写入归属（§7.6，另起 P2 计划：`daemon` 需要"没有会话也能按工作目录解析归属"，这是 `scope.rs` 与 Todo `created_by` 的改动，不在此处）。
- **`CapabilityDecl` 暂不带 `params_schema`**：spec §4.1 有这个字段，但 P1 里所有工具仍由 `#[tool]` 宏提供 schema，helper 的两个本地路由用已有的 `LocateInFileParams` / `ApplyPreciseEditParams` 经 schemars 生成。字段在阶段 4（第一个没有宏处理器的能力 `git_log_*`）加入。
- **O2 已消解**：不需要手写 `ServerHandler`，见上面 Architecture。
- **`Layer` 三层都在类型里定义**（`Local`/`Daemon`/`Gui`），但 P1 只有 `helper` 与 `full` 两个 profile。

## Global Constraints

- **现有 41 个工具的名字、描述、参数 schema、回包形状一律不变**：`crates/dozer-mcp/tests/fixtures/tools_list_golden.json`、`initialize_golden.json`、`default_product_golden.rs` 必须全绿，**不得修改这些 fixture**。
- **线上协议只追加不修改**：不动 `dozer-core` 的 `Request`/`Reply`。
- `McpFeatures` 的公开 API（`all()` / `none()` / `tool_names()` / `all_tool_names()` 与六个 `pub bool` 字段）与 `run_main(product, features)` 签名不变——Digger 的 `digger-mcp` 依赖它们。
- `dozer-capability` 依赖闭包只允许 `serde`、`serde_json`；`dozer-file-edit` 只允许 `dozer-file-io`、`dozer-model`（及其传递依赖），不得出现 `dozer-core` / `tokio` / iced / bytehost。
- 日志规则：`dozer-mcp` 不引入 `tracing`；诊断用 `dozer_core::plain_*!`。
- 新增函数参数 ≥7 个且同类型相邻时用具名结构体（CLAUDE.md）。
- 不使用 `git stash`；提交前先单独 `git status` 看 staged 全貌。
- 用户可见文案（工具描述、错误）沿用现有中文口径。

## Review Focus

- **helper 在没有 `DOZER_SESSION_ID`、也没有其他产品会话变量时必须能启动**（现有 `run_for` 会报错或进安静模式）；同时 `full` 的缺会话报错文案 `serve_error_golden.txt` 逐字不变。
- **helper 工作目录不在任何 git 仓库里**时，项目根退回工作目录本身，而不是报错或取到 `/`。
- **helper 的路径逃逸**：`../x`、绝对路径、符号链接必须被拒（与 dozerd 路径同一套 `ProjectRoot` 约束，搬家后不得弱化）。
- **helper 的 `apply_precise_edit` 冲突**（`expected_text` 与磁盘不符）返回 `conflict` 并带磁盘实际内容，不写盘。
- **搬家后 dozerd 的 `locate_in_file` / `apply_precise_edit` 行为不变**：`file_mutation_tools.rs` 与 dozerd 现有测试全绿。
- **`--profile` 取值非法**时给明确用法错误并以非零退出，不静默回落到 full。

---

## File Structure

| 文件 | 动作 | 职责 |
|---|---|---|
| `crates/dozer-capability/Cargo.toml`、`src/lib.rs` | 新建 | 声明类型 `CapabilityDecl` / `CapabilityPolicy` / `ExecLocation` / `GuiExec` / `Concurrency` / `Layer`；只依赖 serde |
| `crates/dozer-file-edit/Cargo.toml`、`src/lib.rs` | 新建（由 `git mv` 自 `dozerd/src/file_mutation.rs`） | `locate_in_file` / `apply_precise_edit` 纯逻辑与其测试 |
| `crates/dozerd/src/file_mutation.rs` | 改为薄再导出 | `pub use dozer_file_edit::*;`，调用点不动 |
| `crates/dozer-mcp/src/registry.rs` | 新建 | 41 条静态声明 `DECLS`，`layer_of` / `names_in_group` |
| `crates/dozer-mcp/src/features.rs` | 修改 | `tool_names()` 改由 `registry` 按组派生；公开 API 不变 |
| `crates/dozer-mcp/src/profile.rs` | 新建 | `McpProfile { Helper, Full }`、`parse`、`allows(name)` |
| `crates/dozer-mcp/src/local_tools.rs` | 新建 | helper 的两个进程内工具路由；`project_root_from_cwd` |
| `crates/dozer-mcp/src/server.rs` | 修改 | `with_options` 之外增加按 profile 构造；`run_for` 接受 profile；`run_main` 解析 `--profile` |
| `scripts/check-host-deps.sh` | 修改 | 新 crate 不在 `HOST_ADAPTER_CRATES` 里，自动受检；无需改动则不改，只加自检用例（见 Task 1） |
| `docs/user_guide/mcp.md` | 修改 | 加 helper profile 用法 |

---

### Task 1: `dozer-capability` crate

**Files:**
- Create: `crates/dozer-capability/Cargo.toml`、`crates/dozer-capability/src/lib.rs`
- Test: 同文件 `#[cfg(test)]`

**Interfaces:**
- Produces（后续任务依赖的精确形状）：

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityPolicy { ReadOnly, Write, NeedsApproval }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Concurrency { SerialPerProject, Parallel }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuiExec { pub concurrency: Concurrency, pub timeout_ms: u64, pub mutating: bool, pub cancellable: bool }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecLocation { Local, Daemon, Cached, Gui(GuiExec) }

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer { L1, L2, L3 }          // 逐层叠加：L1 < L2 < L3

impl ExecLocation { pub const fn layer(self) -> Layer }   // Local→L1, Daemon→L2, Cached|Gui→L3

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapabilityDecl {
    pub name: &'static str,
    pub panel: &'static str,
    pub group: &'static str,       // memory|summary|todos|preview|file_edit|browser
    pub policy: CapabilityPolicy,
    pub exec: ExecLocation,
    pub requires_session: bool,
}
```

- [x] **Step 1: 写失败测试**（`lib.rs` 的 `tests` 模块）：`layer_of_each_exec_location`（`Local`→`L1`、`Daemon`→`L2`、`Cached`→`L3`、`Gui(..)`→`L3`）、`layers_are_ordered`（`Layer::L1 < Layer::L2 && Layer::L2 < Layer::L3`）、`policy_serializes_snake_case`（`serde_json::to_string(&CapabilityPolicy::NeedsApproval) == "\"needs_approval\""`）。
- [x] **Step 2: 运行确认失败：** `cargo test -p dozer-capability`，期望：编译失败（类型未定义）。
- [x] **Step 3: 实现上面 Interfaces 里的类型**，`Cargo.toml` 的 `[dependencies]` 只有 `serde`（`features = ["derive"]`）与 `serde_json`（仅 dev 亦可，若测试用到则放 `[dev-dependencies]`）。crate 头注释写明"纯数据，不带实现，不得依赖 dozer-core / dozerd / GUI"。
- [x] **Step 4: 运行确认通过：** `cargo test -p dozer-capability`，期望：3 passed。
- [x] **Step 5: 依赖闭包门禁：** 运行 `scripts/check-host-deps.sh`，期望：输出 `dozer host-deps check: ok(...)`（新 crate 不在适配层名单里，自动受检）；再 `cargo tree -p dozer-capability --edges normal`，确认只有 serde 系。
- [x] **Step 6: 提交：** `git add crates/dozer-capability Cargo.lock && git commit -m "feat(capability): add the declaration types for panel capabilities"`

---

### Task 2: 把 `file_mutation` 搬进 `dozer-file-edit`

**Files:**
- Create: `crates/dozer-file-edit/Cargo.toml`；`git mv crates/dozerd/src/file_mutation.rs crates/dozer-file-edit/src/lib.rs`
- Modify: `crates/dozerd/Cargo.toml`（加 `dozer-file-edit = { path = "../dozer-file-edit" }`）、`crates/dozerd/src/lib.rs`（`mod file_mutation` 保持）
- Create: `crates/dozerd/src/file_mutation.rs`（新文件，仅再导出）

**Interfaces:**
- Consumes: 现有 `file_mutation.rs` 的全部 `pub` 项：`LocateError`、`resolve_project_path`、`locate_in_file`、`locate_in_file_report`、`ApplyEditInput`、`AppliedEdit`、`apply_precise_edit`。
- Produces: `dozer_file_edit` 导出同名同签名的全部上述项（零改动搬家）；`LocateMatch` / `LocateReport` 改从 `dozer_model` 引入（原 `dozer_core::protocol` 只是兼容出口，形状相同）。

- [x] **Step 1: 记录基线：** `cargo test -p dozerd file_mutation 2>&1 | tail -5` 与 `cargo test -p dozer-mcp --test file_mutation_tools 2>&1 | tail -5`，记下通过数（后面逐字比对）。
- [x] **Step 2: 搬家：** `git mv` 保留历史；新 crate `Cargo.toml` 依赖仅 `dozer-file-io`、`dozer-model`（`[dev-dependencies]` 放 `tempfile`，以原测试实际用到的为准）；`use dozer_core::protocol::{LocateMatch, LocateReport}` 改为 `use dozer_model::{LocateMatch, LocateReport}`（先 `grep -n "pub use" crates/dozer-model/src/lib.rs` 确认导出名，若在子模块则用完整路径）。
- [x] **Step 3: dozerd 侧再导出：** 新建 `crates/dozerd/src/file_mutation.rs`，内容仅一行 `pub use dozer_file_edit::*;` 加一句说明注释；`server.rs` / `server_handlers.rs` / `agent_context.rs` 的 `crate::file_mutation::…` 调用点**不改**。
- [x] **Step 4: 编译与全量测试：** `cargo build --workspace` 无新 warning；`cargo test -p dozer-file-edit` 通过数 = Step 1 里 dozerd 搬走的 file_mutation 测试数；`cargo test -p dozerd` 与 `cargo test -p dozer-mcp --test file_mutation_tools` 通过数与基线一致。
- [x] **Step 5: 依赖闭包门禁：** `scripts/check-host-deps.sh` 通过；`cargo tree -p dozer-file-edit --edges normal` 里不得出现 `dozer-core`、`tokio`、`iced`、`bytehost`。
- [x] **Step 6: 提交：** `git add -A crates/dozer-file-edit crates/dozerd Cargo.lock && git commit -m "refactor(file-edit): move the locate/edit core out of dozerd so a helper can run it alone"`（先 `git status` 看全貌，确认没有无关改动）。

---

### Task 3: 注册表 `registry.rs`，`McpFeatures` 由它派生

**Files:**
- Create: `crates/dozer-mcp/src/registry.rs`
- Modify: `crates/dozer-mcp/src/lib.rs`（`pub mod registry;`）、`crates/dozer-mcp/src/features.rs`、`crates/dozer-mcp/Cargo.toml`（加 `dozer-capability`）
- Test: `crates/dozer-mcp/tests/registry.rs`（新建）；现有 `features_gating.rs` 不改

**Interfaces:**
- Consumes: Task 1 的 `CapabilityDecl`、`ExecLocation`、`Layer`、`CapabilityPolicy`。
- Produces:

```rust
pub const DECLS: &[CapabilityDecl];                       // 恰好 41 条
pub fn layer_of(name: &str) -> Option<Layer>;
pub fn names_in_group(group: &str) -> Vec<&'static str>;  // 保持 DECLS 声明顺序
```

分层归属（逐条写进 `DECLS`，`panel` 填面板名）：

| 组 | 工具 | exec | policy | requires_session |
|---|---|---|---|---|
| memory | `write_memory` | `Daemon` | Write | false |
| memory | `list_memories`、`get_memory` | `Daemon` | ReadOnly | false |
| summary | `submit_session_summary` | `Daemon` | Write | **true** |
| todos | `add_todo`、`toggle_todo`、`edit_todo_text` | `Daemon` | Write | false |
| todos | `list_todos` | `Daemon` | ReadOnly | false |
| preview | `get_preview_context` | `Cached` | ReadOnly | false |
| preview | `preview_navigate` | `Gui`（`SerialPerProject`、`mutating:false`、`cancellable:false`、`timeout_ms` 取 `dozer_core::protocol::PREVIEW_COMMAND_TIMEOUT_MS`——但 `dozer-mcp` 已依赖 `dozer-core`，可直接引用常量） | ReadOnly | false |
| preview | `locate_in_file` | **`Local`** | ReadOnly | false |
| file_edit | `apply_precise_edit` | **`Local`** | Write | false |
| browser | 29 个 `browser_*` | `Gui`（并发 `SerialPerProject`；`mutating` 与 `cancellable` 先全部保守填 `true` / `true`，阶段 3 再逐个校准并加测试） | 读类（`targets`/`observe`/`screenshot`/`frames`/`diagnostics`/`dialogs`/`downloads`/`operation`）ReadOnly，其余 Write | false |

`panel` 取值：memory→`project`、summary→`conversations`、todos→`todo`、preview 与 file_edit→`files`、browser→`browser`。

- [x] **Step 1: 写失败测试**（`tests/registry.rs`）：
  - `registry_names_equal_the_golden_tools_list`：`DECLS` 的名字排序后 == `tests/fixtures/tools_list_golden.json` 的名字排序后，且无重复，条数 41。
  - `registry_groups_match_the_feature_groups`：六个组名各自 `names_in_group` 与 `features_gating.rs` 里 `each_feature_group_removes_exactly_its_tools` 的期望名单一致（memory 3、summary 1、todos 4、preview 3、file_edit 1、browser 29）。
  - `l1_is_exactly_the_two_file_tools`：`layer_of` 为 `Layer::L1` 的名字集合 == `{"locate_in_file","apply_precise_edit"}`。
  - `session_bound_tools_are_flagged`：`requires_session == true` 的只有 `submit_session_summary`。
- [x] **Step 2: 运行确认失败：** `cargo test -p dozer-mcp --test registry`，期望：编译失败（`registry` 模块不存在）。
- [x] **Step 3: 实现 `registry.rs`**（按上表逐条声明）；`McpFeatures::tool_names()` 改为：对每个开着的组调用 `registry::names_in_group(<组名>)` 并按原有组顺序（memory, summary, todos, preview, file_edit, browser）拼接。**组内顺序必须与改动前逐字一致**，由 Step 4 的既有测试兜底。
- [x] **Step 4: 运行确认通过：** `cargo test -p dozer-mcp`，期望：新增 4 个测试通过，且 `features_gating`、`default_product_golden`、`quiet_mode`、`coexistence` 等既有测试全部通过、fixture 无改动（`git diff --stat -- crates/dozer-mcp/tests/fixtures` 为空）。
- [x] **Step 5: 提交：** `git add crates/dozer-mcp Cargo.lock && git commit -m "feat(mcp): declare every tool in a registry and derive the feature groups from it"`

---

### Task 4: profile 与 helper 的进程内工具

**Files:**
- Create: `crates/dozer-mcp/src/profile.rs`、`crates/dozer-mcp/src/local_tools.rs`
- Modify: `crates/dozer-mcp/src/lib.rs`、`crates/dozer-mcp/Cargo.toml`（加 `dozer-file-edit`）、`crates/dozer-mcp/src/server.rs`
- Test: `crates/dozer-mcp/tests/helper_profile.rs`（新建）

**Interfaces:**
- Consumes: Task 2 的 `dozer_file_edit::{locate_in_file_report, apply_precise_edit, ApplyEditInput, AppliedEdit, LocateError}`；Task 3 的 `registry::{layer_of, DECLS}`。
- Produces:

```rust
// profile.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpProfile { Helper, Full }
impl McpProfile {
    pub fn parse(s: &str) -> Result<Self, String>;   // "helper" | "full"；其它 → Err(含合法取值的用法文案)
    pub fn allows(self, name: &str) -> bool;         // Full: 恒 true；Helper: layer_of(name) == Some(Layer::L1)
}

// local_tools.rs
pub fn project_root_from_cwd(cwd: &std::path::Path) -> std::path::PathBuf;
//   自 cwd 向上找第一个含 `.git`（目录或文件）的祖先，找到即返回；找不到返回 cwd 本身

pub fn local_routes() -> Vec<rmcp::handler::server::router::tool::ToolRoute<DozerMcpServer>>;
//   两条路由：locate_in_file、apply_precise_edit。名字/描述/参数 schema 与宏路由逐字相同
//   （描述取自宏路由的 `Tool.description`，参数用 `LocateInFileParams` / `ApplyPreciseEditParams`）

// server.rs
impl DozerMcpServer {
    pub fn with_profile(client: Client, session_id: Option<String>, features: McpFeatures,
                        server_name: String, profile: McpProfile) -> Self;
}
```

helper 行为约定（写进测试）：
- 工具集合 = `features` ∩ `profile.allows`，即 helper 下只有 `locate_in_file`、`apply_precise_edit`。
- 项目根 = `project_root_from_cwd(self.cwd)`；`self.cwd` 缺失时返回 `McpError::internal_error("无法确定工作目录", None)`。
- `locate_in_file` 回包与 full 路径同形：`{"matches":[…],"complete":bool,"limit_reason":…,"revision":…}`。
- `apply_precise_edit` 回包与 full 路径同形，**`applied` 里 `history_id` 为 `null`**（O8：独立运行不记编辑历史）；`conflict` 带 `actual_text`；`not_found` / `path_out_of_bounds` / `unwritable` 与 `MutationOutcome` 的映射和 `server_handlers.rs` 的同名分支一致（`OutOfBounds`、`SymlinkRejected`→`path_out_of_bounds`；`NotFound`→`not_found`；`UnsupportedFile`/`Io`/`Limit`/`Unwritable`→`unwritable{reason}`）。
- 不调用 `Client`，不要求 `session_id`。

- [x] **Step 1: 写失败测试**（`tests/helper_profile.rs`，用 `tempfile::tempdir()`，构造 `DozerMcpServer::with_profile(Client::new("/nonexistent/dozerd.sock".into()), None, McpFeatures::all(), "t".into(), McpProfile::Helper).with_cwd(Some(dir))`，直接调 `call` 路径或用 `list_all`/路由，沿用 `tests/file_mutation_tools.rs` 的调用方式）：
  - `helper_lists_exactly_the_two_local_tools`：`ToolRouter::list_all` 的名字排序 == `["apply_precise_edit","locate_in_file"]`。
  - `helper_tool_schemas_match_the_full_profile`：两个工具的 `description` 与 `input_schema` 与 `Full` 下同名工具相等。
  - `helper_locates_a_match_without_a_session`：临时目录里写 `a.txt` 内容 `"hello\nworld\n"`，`locate_in_file(path:"a.txt", query:"world")` → 一条 `start_line==2`、`start_col==1`、`end_col==6`，`complete==true`。
  - `helper_edit_applies_and_reports_null_history`：把 `world` 换成 `rust`（`expected_text:"world"`），回包 `kind=="applied"`、`history_id` 为 JSON null，磁盘文件变为 `"hello\nrust\n"`。
  - `helper_edit_conflict_does_not_write`：`expected_text:"WORLD"` → `kind=="conflict"`、`actual_text=="world"`，文件不变。
  - `helper_rejects_path_escape`：`path:"../x"` 与绝对路径 → `locate` 返回空匹配（沿用 dozerd 的"错误降级为空"口径，见 `locate_error_to_empty_with_log`），`apply` 返回 `path_out_of_bounds`；符号链接（`std::os::unix::fs::symlink`）同样被拒。
  - `project_root_is_the_nearest_git_ancestor`：`<tmp>/repo/.git/`（目录）+ cwd=`<tmp>/repo/sub/dir` → 根为 `<tmp>/repo`；`.git` 是**文件**（worktree）同样识别；无 `.git` 的目录 → 根即 cwd 自身。
  - `profile_parse_accepts_known_and_rejects_unknown`：`"helper"`/`"full"` 成功；`"daemon"`、`""`、`"HELPER"` → `Err`，文案含 `helper|full`。
- [x] **Step 2: 运行确认失败：** `cargo test -p dozer-mcp --test helper_profile`，期望：编译失败。
- [x] **Step 3: 实现 `profile.rs`**（`parse` 的错误文案：`未知 profile "{s}"，可选: helper|full`）。
- [x] **Step 4: 实现 `local_tools.rs`**：`project_root_from_cwd` 手写向上遍历（不引 bytegit，避免给 helper 增加依赖）；两条路由用 `ToolRoute::new_dyn(Tool, async handler)`——**先读** `~/.cargo/registry/src/*/rmcp-3.8.0/src/handler/server/router/tool.rs` 里 `ToolRoute::new_dyn` 与 `ToolAttrGenerateFunctionAdapter` 的签名再写；`Tool` 的 name/description/schema 从 `DozerMcpServer::tool_router().get(name)` 取出复用，保证与宏路由逐字一致。处理器内调 `dozer_file_edit`，错误映射按上面约定。
- [x] **Step 5: 实现 `with_profile`**：先按现有 `with_options` 逻辑构造按 `features` 裁剪后的 router；若 `profile == Helper`，再删除所有 `!profile.allows(name)` 的路由，并对 `locate_in_file`、`apply_precise_edit` 执行 `remove_route` 后 `add_route(local_routes()…)`。**`with_options` 保持原签名与行为**（内部等价于 `with_profile(.., McpProfile::Full)`），Digger 与既有测试不受影响。
- [x] **Step 6: 运行确认通过：** `cargo test -p dozer-mcp`，期望：`helper_profile` 全部通过，其余既有测试与 Task 3 结束时的通过数一致。
- [x] **Step 7: 提交：** `git add crates/dozer-mcp && git commit -m "feat(mcp): add the helper profile that edits and locates files without dozerd"`

---

### Task 5: `serve --profile` 入口、文档、验收

**Files:**
- Modify: `crates/dozer-mcp/src/server.rs`（`run_main`、`run_for`）、`docs/user_guide/mcp.md`
- Test: `crates/dozer-mcp/tests/serve_profile.rs`（新建，进程级）；既有 `serve_requires_session_id.rs`、`quiet_mode.rs` 不改

**Interfaces:**
- Consumes: Task 4 的 `McpProfile::parse`、`DozerMcpServer::with_profile`。
- Produces: 命令行 `dozer-mcp serve [--profile helper|full]`，缺省 `full`；`pub async fn run_for_profile(product: &ProductId, features: McpFeatures, profile: McpProfile) -> anyhow::Result<()>`；原 `run_for(product, features)` 保留为 `run_for_profile(.., McpProfile::Full)` 的薄封装（签名不变）。

行为约定：
- `Helper`：**不读** `product.session_env`，不做"其他产品会话变量"检测，不创建需要 dozerd 的前置检查；`session_id = None`；`server_name` 规则不变。
- `Full`：与现状逐字相同（含缺会话报错文案与安静模式）。
- `--profile` 值非法：stderr 打印 `McpProfile::parse` 的错误文案并 `exit(2)`（与"用法错误"同码）。
- `run_main` 的其它子命令（`install` / `uninstall`）不受影响，且**不为 helper 写入 agent 配置**（spec：helper 由用户手动配置）。

- [x] **Step 1: 写失败测试**（`tests/serve_profile.rs`，用 `std::process::Command` 拉起 `env!("CARGO_BIN_EXE_dozer-mcp")`，沿用 `serve_requires_session_id.rs` 的写法；子进程环境清掉所有 `DOZER_SESSION_ID` 及其它产品会话变量）：
  - `helper_serve_starts_without_any_session_env`：`serve --profile helper`，向 stdin 写一条 MCP `initialize` 再 `tools/list`（参照 `tests/quiet_mode.rs` 的 JSON-RPC 收发辅助），应答里工具名排序 == `["apply_precise_edit","locate_in_file"]`，进程未提前退出。
  - `full_serve_without_session_still_fails_with_the_golden_message`：`serve`（无 profile）+ 无会话变量 → 退出码与 stderr 同 `fixtures/serve_error_golden.txt`。
  - `unknown_profile_exits_2_with_usage`：`serve --profile daemon` → 退出码 2，stderr 含 `helper|full`。
- [x] **Step 2: 运行确认失败：** `cargo test -p dozer-mcp --test serve_profile`，期望：helper 用例失败（`--profile` 不被识别）。
- [x] **Step 3: 实现：** `run_main` 的 `serve` 分支解析第 2、3 个参数中的 `--profile <值>`；`run_for` 变薄封装；`run_for_profile` 按上述约定分支。
- [x] **Step 4: 运行确认通过：** `cargo test -p dozer-mcp`、`cargo test -p dozerd`、`cargo clippy -p dozer-mcp -p dozer-capability -p dozer-file-edit --all-targets`（无新 warning）、`cargo fmt --check`。
- [x] **Step 5: 文档：** 在 `docs/user_guide/mcp.md` 加一节"helper 模式"：何时用（没有集成进 Dozer 的 agent）、配置示例（`{"command":"dozer-mcp","args":["serve","--profile","helper"]}`）、提供哪两个工具、不记编辑历史、项目根如何确定（最近的 `.git` 祖先，否则工作目录）、需要 dozerd/GUI 的工具在 helper 里不存在。
- [x] **Step 6: 真实验收（手动，记录结果）：** 在一个**不是** Dozer 拉起的终端里 `cargo run -p dozer-mcp -- serve --profile helper`，通过任一支持 MCP 的外部 agent（或 `npx @modelcontextprotocol/inspector`）调用 `locate_in_file` 与 `apply_precise_edit`，确认能定位、能改、冲突不写盘。结果写进本计划末尾"执行结果"。
- [x] **Step 7: 门禁与提交：** `scripts/check-host-deps.sh`、`scripts/check-log-scope.sh` 通过；`git status` 看全貌后 `git add -A crates/dozer-mcp docs/user_guide/mcp.md && git commit -m "feat(mcp): serve --profile helper for agents that do not run inside Dozer"`

---

## 完成标准

1. `tests/fixtures/*` 无任何改动，`cargo test -p dozer-mcp -p dozerd -p dozer-file-edit -p dozer-capability` 全绿。
2. `McpFeatures` 公开 API 与 `run_main` 签名不变（`cargo build -p dozer-mcp` 后，对照 `../digger/crates/digger-mcp/src/main.rs` 的调用点仍能编译——只读核对，不改 Digger）。
3. 外部 agent 在无 Dozer 环境下可经 helper 定位与编辑文件。
4. 依赖门禁：`dozer-capability`、`dozer-file-edit` 的依赖闭包符合 Global Constraints。

## 不在本计划内（后续计划）

- **P2**：`daemon` profile——无会话时按工作目录解析归属（`scope.rs`）、Memory 外部写入标 `external`、Todo `created_by`（spec §7.6）。
- **P3**：`CapabilityBus` 通用总线 + `preview_navigate` 迁移。
- **P4**：`browser_*` 迁移与一致性测试（含 `reap` / `reap_active`）。
- **P5**：`git_log_*` 首个新增消费者；此时给 `CapabilityDecl` 加 `params_schema`。
- **发版注意**：往 `dozer-core` 的 `Request`/`Reply` 追加变体会影响 Digger 的穷尽 `match`（P3 起）；P1 不碰这两个枚举。

## 执行结果

分支 `feat/capability-p1`(从 `main` `aa11a881` 切出)。逐任务提交:

| 任务 | 提交 | 结果 |
|---|---|---|
| 文档(spec 对齐 + 本计划) | `f17bc6a8` | — |
| 1 `dozer-capability` | `680c01f7` | 3 个测试通过;`cargo tree` 只有 serde;`check-host-deps.sh` ok |
| 2 `dozer-file-edit` | `c35ad133` | 21 个测试从 `dozerd` 搬走(搬前基线 21、搬后 `dozer-file-edit` 21);`dozerd` lib 561 passed / 3 ignored;`dozer-mcp --test file_mutation_tools` 2 passed;依赖闭包里无 `dozer-core`/`tokio`/`iced`/`bytehost` |
| 3 注册表 | `e6ce13cc` | `tests/registry.rs` 4 个测试通过(名字 == golden、41 条、分组逐组一致、L1 恰两条、会话绑定只有 summary);`cargo test -p dozer-mcp` 全绿,`tests/fixtures/*` 无改动 |
| 4 profile + 进程内工具 | `538eb3e8` | `tests/helper_profile.rs` 9 个测试通过(工具集合、schema 与 full 逐字相同、无会话 locate/apply、`history_id: null`、conflict 不写盘、路径逃逸、项目根、profile 解析) |
| 5 `serve --profile` | `1ad435fe` | `tests/serve_profile.rs` 3 个测试通过(helper 无会话环境起得来且只列两个工具、full 缺会话仍是 golden 文案、非法 profile 退出码 2) |

收尾:`cargo test -p dozer-mcp -p dozerd -p dozer-file-edit -p dozer-capability` 共 **777 passed / 0 failed**;`cargo clippy -p dozer-mcp -p dozer-capability -p dozer-file-edit --all-targets` 无 warning;`cargo fmt --check` 通过;`scripts/check-host-deps.sh` ok(11 个业务 crate);`scripts/check-log-scope.sh` ok;`tests/fixtures/*` 与 `dozerd` 既有测试无改动。`McpFeatures` 公开 API 与 `run_main` 签名未变(对照 `../digger/crates/digger-mcp/src/main.rs` 的调用点逐字可编译,只读核对)。

**Step 6 真实验收(2026-12-11)**:用 Python 通过 stdio 拉起 `target/debug/dozer-mcp serve --profile helper`(环境里清掉所有 `*_SESSION_ID`,cwd 为临时 `git init` 仓库的 `src/deep/` 子目录),走完整的 `initialize` + `tools/call`:

- `locate_in_file{a.txt, "world"}` → `start_line 2 / start_col 1 / end_col 6`、`complete: true`、带 `revision`(项目根正确地从子目录上溯到仓库根)。
- `apply_precise_edit{2:1-2:6, expected "world", new "rust"}` → `kind: applied`、`history_id: null`,磁盘变成 `hello\nrust\n`。
- 同一工具再传 `expected "RUST"` → `kind: conflict`、`actual_text: "rust"`,磁盘未变。
- 无 `.git` 的目录里 `locate_in_file{b.txt, "two"}` → 仍能定位(项目根退回 cwd)。

未做:`npx @modelcontextprotocol/inspector` 的 GUI 验收(上述脚本用同一套 JSON-RPC 覆盖了同样三条路径);P2 的 `daemon` profile 不在本计划内。
