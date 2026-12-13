# 面板能力 MCP · P6:能力声明搬进面板库 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** 41 个原有工具的声明(名称、说明、参数 schema、策略、执行位置)搬进各自的面板库,`dozer-mcp` 只留处理器,`tools/list` 全部由声明生成。**对 agent 可见的行为一字不变。**

**Architecture:** 面板库都硬依赖 iced,`dozer-mcp` 不能带 iced,所以每个面板库把界面部分放进 `ui` feature,声明放在不依赖界面的 `capabilities` feature。`dozer-mcp` 以 `default-features = false, features = ["capabilities"]` 引用。逐个面板迁移,工具黄金文件全程不许变。

**Tech Stack:** Rust、Cargo features、schemars 1、rmcp 3.8.0 的 `ToolRoute` / `ToolRouter`。

**Spec:** `docs/superpowers/specs/2026-12-11-panel-capability-mcp-design.md` §2 目标 1/2/3/5、§3、§4。前置:P1–P5 已合并。

**分支要求:** 分支 `feat/capability-p6`(本计划所在分支),开工前 `git rebase main`;完成后审阅再合并,不直接提交到 `main`。

## 面板归属

| 面板库 | 工具 | 数量 |
|---|---|---|
| `dozer-panel-todo` | `list_todos` `add_todo` `toggle_todo` `edit_todo_text` | 4 |
| `dozer-panel-project` | `write_memory` `list_memories` `get_memory` | 3 |
| `dozer-panel-conversations` | `submit_session_summary` | 1 |
| `dozer-panel-files` | `get_preview_context` `preview_navigate` `locate_in_file` `apply_precise_edit` | 4 |
| `dozer-panel-browser` | 29 个 `browser_*` | 29 |

`git_log_*` 是内置面板,保持在 `dozer-git-log`,不动。

## 与 spec 的有意偏离(执行前先确认)

1. **A/B 类(todo、memory 等)的声明也放面板库,不放 dozerd 一侧(§4.2)。** 目标 2 要求共享面板在库里声明;处理器仍在 `dozer-mcp` / `dozerd`。
2. **面板库新增 `ui` 与 `capabilities` 两个 feature,默认都开。** 现有消费者(`dozer-app`、Digger)不用改;只有 `dozer-mcp` 关掉 `ui`。不另拆五个声明 crate。
3. **`dozer-capability` 新增可选依赖 `schemars`**(feature `schema`),§4.1 原定只依赖 `serde`、`serde_json`。
4. **不做 §4.2 的"GUI 启动时注册能力"。** 清单仍是静态链接。

## Global Constraints

- `crates/dozer-mcp/tests/fixtures/*` **一个字节不改**(44 个工具的名称、说明、`inputSchema`)。任何任务里都不许跑 `UPDATE_GOLDEN=1`。
- `dozer-mcp` 现有测试文件不改;搬走的参数类型在 `dozer_mcp::server` 里 `pub use` 原名重导出。
- `dozer-mcp` 的正常依赖树不得出现 `iced*`、`wry`、`winit`、`wgpu`、`byteui`、`bytehost-desktop`、`bytehost-webview`(`bytehost-apps` 是线上契约,允许)。
- `capabilities` feature 下的代码只依赖 `dozer-capability`、`dozer-model`、`serde`、`serde_json`、`schemars`,浏览器库另加 `dozer-browser-use`(feature `schema`)。**不得依赖 `dozer-core`。**
- 说明文字与字段文档注释**逐字搬移**(它们就是 schema 里的 `description`)。
- 面板库里的 `src/capabilities.rs` 是给 agent 的文字,不是界面文案:每搬一个面板,在 `scripts/i18n/build_inventory.py` 的 `EXCLUDED_FILES` 加上该路径。
- 面板库除 `capabilities.rs` 外的模块全部 `#[cfg(feature = "ui")]`;其 `tests/*.rs` 文件首行加 `#![cfg(feature = "ui")]`。
- 不改线上协议;不改任何工具名;不使用 `git stash`;提交前看 staged 全貌。
- **每个任务结束前跑的门禁:** `scripts/check-mcp-deps.sh`、`scripts/check-host-deps.sh`、`scripts/check-log-scope.sh`、`scripts/check-i18n.sh`、`scripts/check-shared-deps.sh --offline`、`python3 scripts/audit/check_panel_boundary.py`。

## Review Focus

按"最可能咬到真实用户"排序:

1. **agent 看到的工具定义变了**,尤其无参数工具(`list_todos`、`browser_targets` 等 7 个)的空 schema,以及带文档注释的可选字段。黄金文件钉住(每个任务)。
2. **`helper` / `daemon` profile 的名单或 schema 变了**,或 `submit_session_summary` 的"无会话不列出"丢了。现有 `helper_profile`、`daemon_profile`、`serve_profile` 测试不改即过(Task 3、4)。
3. **`dozer-mcp` 悄悄带上了界面依赖**(某个面板库漏关 `ui`,或可选依赖没标 `optional`)。`check-mcp-deps.sh` 钉住(Task 1)。
4. **面板库关掉 `ui` 后编译不过,或默认 feature 下 `dozer-app` 行为变化**。每个面板任务跑一次 `--no-default-features --features capabilities` 检查与默认测试。
5. **说明文字搬进面板库后被 i18n 门禁当成未翻译界面文案**,导致发版打包失败。每个任务跑 `check-i18n.sh`。

## File Structure

- 新 `scripts/check-mcp-deps.sh`
- 改 `crates/dozer-capability/{Cargo.toml,src/lib.rs}`
- 新 `crates/dozer-mcp/src/capability_routes.rs`
- 新 `crates/dozer-panel-{todo,project,conversations,files,browser}/src/capabilities.rs`
- 改这五个库的 `Cargo.toml`、`src/lib.rs`
- 改 `crates/dozer-mcp/{Cargo.toml,src/server.rs,src/registry.rs,src/local_tools.rs,src/git_log_tools.rs}`
- 改 `scripts/i18n/build_inventory.py`、文档

---

### Task 1: 依赖门禁、schema 生成与路由基建

**Files:**
- Create: `scripts/check-mcp-deps.sh`、`crates/dozer-mcp/src/capability_routes.rs`
- Modify: `crates/dozer-capability/{Cargo.toml,src/lib.rs}`、`crates/dozer-mcp/{Cargo.toml,src/lib.rs,src/server.rs,src/git_log_tools.rs}`

**Interfaces:**
- Produces(`dozer-capability`,feature `schema`):

```rust
/// 与 rmcp 3.8.0 的 `schema_for_input` 同一做法:draft 2020-12,去掉根上的 title/description。
pub fn schema_of<T: schemars::JsonSchema>() -> serde_json::Value;
/// 无参数工具(处理器只有 `&self`):`{"type":"object","properties":{}}`。
pub fn empty_schema() -> serde_json::Value;
```

- Produces(`dozer-mcp/src/capability_routes.rs`):

```rust
pub(crate) fn tool(spec: &CapabilityToolSpec) -> rmcp::model::Tool; // 从 git_log_tools 挪来,两处共用
/// 把 `DozerMcpServer` 的 `async fn(&self[, Parameters<P>])` 包成一条路由。
macro_rules! route { ($spec:expr, $method:ident, $params:ty) => {..}; ($spec:expr, $method:ident) => {..} }
```

  宏体展开为一个返回 `Pin<Box<dyn Future<..> + Send + 'a>>` 的内部函数加 `ToolRoute::new`,写法照 `local_tools.rs` 的 `ToolFuture`。
- Produces(`server.rs`):原宏改为 `#[tool_router(router = macro_router)]`;新增手写的 `pub fn tool_router() -> ToolRouter<Self>`(起步时等于 `macro_router()`,之后各任务往里加路由)。现有调用点与测试继续用 `tool_router()`。

- [x] **Step 1: 写门禁脚本:** `cargo tree -p dozer-mcp -e normal --prefix none`,按 Global Constraints 的名单匹配第一列,命中即打印并退出 1。在当前树上应输出 `dozer-mcp deps: ok`。
- [x] **Step 2: 验证门禁会失败:** 临时给 `dozer-mcp` 加 `byteui.workspace = true`,运行脚本应退出 1;撤掉。
- [x] **Step 3: 写失败的测试**(`capability_routes.rs`):

```rust
#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Sample { /// doc
    a: String, #[serde(default)] b: Option<u32> }

#[test]
fn schema_of_matches_rmcp() {
    let rmcp = rmcp::handler::server::common::schema_for_input::<Sample>().unwrap();
    assert_eq!(dozer_capability::schema_of::<Sample>(), serde_json::Value::Object((*rmcp).clone()));
}

#[test]
fn empty_schema_matches_rmcp() {
    let rmcp = rmcp::handler::server::common::schema_for_empty_input();
    assert_eq!(dozer_capability::empty_schema(), serde_json::Value::Object((*rmcp).clone()));
}
```

- [x] **Step 4: 运行确认失败:** `cargo test -p dozer-mcp capability_routes`
- [x] **Step 5: 实现。**
- [x] **Step 6: 运行确认通过:** `cargo test -p dozer-capability --all-features && cargo test -p dozer-mcp`
- [x] **Step 7: 提交:** `build(mcp): gate dozer-mcp against UI dependencies and add declaration-driven routing`

---

### Task 2: 试点——Todo 面板的 4 个工具

**Files:**
- Create: `crates/dozer-panel-todo/src/capabilities.rs`
- Modify: `crates/dozer-panel-todo/{Cargo.toml,src/lib.rs}`、`crates/dozer-mcp/{Cargo.toml,src/server.rs,src/registry.rs}`、`scripts/i18n/build_inventory.py`

**Interfaces:**
- Consumes: Task 1 的 `schema_of`、`route!`。
- Produces(后续四个面板照此形状):

```toml
[features]
default = ["ui", "capabilities"]
ui = ["dep:…"]                      # 原来的全部界面依赖,逐个改 optional = true
capabilities = ["dep:dozer-capability", "dep:schemars"]
```

```rust
// dozer-panel-todo/src/capabilities.rs
pub struct NoParams {}
pub struct AddTodoParams { pub text: String }
pub struct ToggleTodoParams { pub id: i64, pub done: bool }
pub struct EditTodoTextParams { pub id: i64, pub text: String }
pub const LIST_TODOS: CapabilityToolSpec;  // ADD_TODO / TOGGLE_TODO / EDIT_TODO_TEXT 同形
pub const SPECS: &[&CapabilityToolSpec];
```

  `dozer-mcp`:`dozer-panel-todo = { path = "../dozer-panel-todo", default-features = false, features = ["capabilities"] }`;`registry::DECLS` 对应条目改为引用 `…::LIST_TODOS.decl` 等(**顺序不变**);这四个方法去掉 `#[tool]`,在 `tool_router()` 里用 `route!` 注册。

- [x] **Step 1: 写失败的测试**(`capabilities.rs`,后续面板同款):

```rust
#[test]
fn specs_name_this_panels_tools() {
    let names: Vec<_> = SPECS.iter().map(|s| s.decl.name).collect();
    assert_eq!(names, ["list_todos", "add_todo", "toggle_todo", "edit_todo_text"]);
    for spec in SPECS {
        assert_eq!((spec.decl.panel, spec.decl.group), ("todo", "todos"));
        assert_eq!((spec.params_schema)()["type"], "object");
    }
}
```

- [x] **Step 2: 运行确认失败:** `cargo test -p dozer-panel-todo capabilities`
- [x] **Step 3: 实现。** `lib.rs` 里其余模块与 `pub use` 全部加 `#[cfg(feature = "ui")]`。
- [x] **Step 4: 验证:** `cargo check -p dozer-panel-todo --no-default-features --features capabilities`、`cargo test -p dozer-panel-todo`、`cargo test -p dozer-mcp`(黄金与现有测试不改即过)、全部门禁。
- [x] **Step 5: 提交:** `refactor(todo): declare the todo capabilities in dozer-panel-todo`

---

### Task 3: 记忆(Project)与会话总结(Conversations)

**Files:** 同 Task 2 的形状,作用于 `dozer-panel-project`、`dozer-panel-conversations`。

**Interfaces:**
- Produces:`dozer_panel_project::capabilities::{WriteMemoryParams, GetMemoryParams, NoParams, WRITE_MEMORY, LIST_MEMORIES, GET_MEMORY, SPECS}`;`dozer_panel_conversations::capabilities::{SubmitSessionSummaryParams, SUBMIT_SESSION_SUMMARY, SPECS}`。`SUBMIT_SESSION_SUMMARY.decl.requires_session == true`。

- [x] **Step 1: 写失败的测试:** 两库各一个 `specs_name_this_panels_tools`(panel/group 分别为 `project`/`memory`、`conversations`/`summary`);conversations 另断言 `requires_session`。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现。** `dozer-panel-preview` 依赖 `dozer-panel-conversations`,检查它是否需要显式开 `ui`;`dozer-panel-conversations/tests/{contracts,review_limits}.rs` 首行加 `#![cfg(feature = "ui")]`。
- [x] **Step 4: 验证:** 两库的 no-default 检查与默认测试、`cargo test -p dozer-mcp`(重点 `daemon_profile`、`submit_session_summary`)、全部门禁。
- [x] **Step 5: 提交:** `refactor(panels): declare the memory and session summary capabilities in their libraries`

---

### Task 4: Files 面板的 4 个工具(含 helper 进程内路由)

**Files:** `dozer-panel-files` 同上形状;另改 `crates/dozer-mcp/src/local_tools.rs`。

**Interfaces:**
- Produces:`dozer_panel_files::capabilities::{LocateInFileParams, ApplyPreciseEditParams, PreviewNavigateParams, GET_PREVIEW_CONTEXT, PREVIEW_NAVIGATE, LOCATE_IN_FILE, APPLY_PRECISE_EDIT, SPECS}`。`PREVIEW_NAVIGATE` 的超时用 `dozer_model` 的 `PREVIEW_COMMAND_TIMEOUT_MS`。`local_routes()` 改用 `capability_routes::tool(&LOCATE_IN_FILE)` / `tool(&APPLY_PRECISE_EDIT)`。

- [x] **Step 1: 写失败的测试:** `specs_name_this_panels_tools`(panel 均为 `files`,group 依次 `preview`/`preview`/`preview`/`file_edit`;`LOCATE_IN_FILE`、`APPLY_PRECISE_EDIT` 的 `exec` 为 `Local`)。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现。**
- [x] **Step 4: 验证:** no-default 检查与默认测试、`cargo test -p dozer-mcp`(重点 `helper_profile`、`serve_profile`、`file_mutation_tools`、`preview_navigate_capability`)、全部门禁。
- [x] **Step 5: 提交:** `refactor(files): declare the preview and edit capabilities in dozer-panel-files`

---

### Task 5: Browser 面板的 29 个工具,并去掉宏路由

**Files:** `dozer-panel-browser` 同上形状;`crates/dozer-mcp/src/server.rs` 去掉 `#[tool_router]` 整套。

**Interfaces:**
- Produces:`dozer_panel_browser::capabilities` 导出 29 个 `BROWSER_*` 常量、`SPECS`,以及全部 `BrowserV2*Params`(连同 `server.rs` 里只被它们引用的辅助类型)。类型里的 `dozer_core::browser_use` 改为 `dozer_browser_use`;超时用 `dozer_browser_use::v2::READ_TIMEOUT_MS`;`registry.rs` 里的 `browser`/`browser_read` 两个构造函数随之搬走。
- `tool_router()` 变为纯手写:各面板路由之和。`#[tool_handler(router = self.tool_router)]` 保留。

- [x] **Step 1: 写失败的测试:** `specs_name_this_panels_tools`(29 个,顺序同 `DECLS`);`only_the_four_read_actions_are_non_mutating`(从 `registry.rs` 移来)。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现。**
- [x] **Step 4: 验证:** no-default 检查与默认测试、`cargo test -p dozer-mcp`(全部 `browser_*` 测试不改即过)、`cargo test -p dozer-app` 与 `--features cef-browser`、`rg -n '#\[tool\(|tool_router\]' crates/dozer-mcp/src` 无输出、全部门禁。
- [x] **Step 5: 提交:** `refactor(browser): declare the browser capabilities in dozer-panel-browser and drop the tool macros`

---

### Task 6: 完整性测试、文档、全量验证

**Files:**
- Modify: `crates/dozer-mcp/tests/registry.rs`(只新增用例,不改现有)、spec §2/§4/§7/§8、`docs/releases/unreleased.md`、本计划末尾"执行结果"

- [x] **Step 1: 加测试** `every_declared_tool_has_exactly_one_route_and_one_declaration`:五个库的 `SPECS` 与 `dozer_git_log::SPECS` 拼起来,名字集合等于 `registry::DECLS` 的名字集合、也等于 `tool_router()` 的工具名集合,且无重复。
- [x] **Step 2: 文档。** 发布说明写给 Digger:面板库新增 `ui` / `capabilities` feature(默认都开,无需改动);若自己写了 `default-features = false` 要补 `ui`;列出各库的 `capabilities::SPECS`。
- [x] **Step 3: 全量验证**(干净快照):`cargo test --workspace`、`cargo test -p dozer-app --features cef-browser`、`cargo clippy --all-targets`(`dozer-app` 再带 feature)、`cargo fmt --check`、五个库的 no-default 检查、全部门禁、`git diff main...HEAD --stat` 里没有 `tests/fixtures/*`。
- [x] **Step 4: Digger 只读核对**(不修改 `../digger`):确认它没有对五个面板库写 `default-features = false`,结果记进"执行结果"。
- [x] **Step 5: 真实验收(手动):** `cargo run -p dozer-app --bin dozer`,打开项目,让 agent 调 `list_todos`、`write_memory`、`get_preview_context`、`preview_navigate` 各一次,结果与迁移前一致。
- [x] **Step 6: 提交:** `docs: record the capability declarations now living in the panel libraries`

---

## 明确不在 P6 里

GUI 启动时注册能力清单、审批、给尚无能力的面板新增工具、Todo 记录来源、发布新的 libs tag、改 Digger。

## 执行结果

分支 `feat/capability-p6`(基于 P5 合并后的 `main`)。逐任务提交:

| 任务 | 提交 | 结果 |
|---|---|---|
| 1 门禁 + schema + 路由基建 | `5a4d4b9a` | 新 `scripts/check-mcp-deps.sh`(临时加 `byteui` 验证会退出 1,撤掉后 `dozer-mcp deps: ok`);`dozer-capability` 加 `schema` feature(`schema_of` / `empty_schema` / 共享 `NoParams`),3 个测试分别与 rmcp 的 `schema_for_input`、`schema_for_empty_input`、`NoParams` 逐字比对;`capability_routes.rs` 提供 `tool()` 与 `route!`(带/不带 `Parameters` 两种);`server.rs` 的宏路由改名为 `macro_router`,手写 `tool_router()` 起步 = 宏路由 + git_log |
| 2 Todo 试点 | `1f685065` | `dozer-panel-todo` 拆 `ui`/`capabilities`(默认都开);`capabilities.rs` 4 个声明 + 参数类型;`dozer-mcp` 以 `default-features = false, features = ["capabilities"]` 引用,4 个方法去掉 `#[tool]`、改由 `route!` 注册,参数类型从 `dozer_mcp::server` 原名重导出;`check-i18n` 新路径进 `EXCLUDED_FILES`(inline 测试模块改成 `#[cfg(test)]` + 外层 `#[cfg(feature = "ui")]`,既不加 i18n 噪音也不触发 clippy 的 mixed-attributes);黄金 0 改动 |
| 3 记忆 + 会话总结 | `cf868265` | `dozer-panel-project::capabilities`(write/list/get memory)与 `dozer-panel-conversations::capabilities`(session summary,`requires_session = true`);两个库同样拆 feature;`dozer-panel-conversations/tests/*.rs` 首行加 `#![cfg(feature = "ui")]`;`dozer-mcp` 的 `daemon_profile` / `submit_session_summary` 测试不改即过 |
| 4 Files 面板 4 个工具 | `c8c915f0` | `dozer-panel-files::capabilities`(get_preview_context / preview_navigate / locate_in_file / apply_precise_edit,`preview_navigate` 用 `dozer_model::PREVIEW_COMMAND_TIMEOUT_MS`);`local_routes()` 改用 `capability_routes::tool(&LOCATE_IN_FILE / &APPLY_PRECISE_EDIT)`;`helper_profile` / `serve_profile` / `file_mutation_tools` / `preview_navigate_capability` 不改即过 |
| 5 Browser 29 个工具 + 删宏 | `8653b02b` | `dozer-panel-browser::capabilities` 搬走全部 `BrowserV2*Params`(字段文档逐字保留,`dozer_core::browser_use` → `dozer_browser_use`)与 29 条描述/声明;`only_the_four_read_actions_are_non_mutating` 移到面板库;`dozer-mcp` 删除 `#[tool]` / `#[tool_router]`,`tool_router()` 纯手写(41 + git_log 3),`#[tool_handler]` 保留;`registry.rs` 只剩声明引用与 `layer_of` / `requires_session` / `names_in_group`;`rg '#\[tool\(|tool_router\]' crates/dozer-mcp/src` 无输出;`dozer-app` 默认与 cef 全绿 |
| 6 完整性测试 + 文档 | (本提交) | `tests/registry.rs` 新增 `every_declared_tool_has_exactly_one_route_and_one_declaration`(六组 `SPECS` == 注册表 == `tool_router()` 且无重复);发布说明写给 Digger(feature 默认都开、`default-features = false` 时要补 `ui`)、spec §2/§4/§8 记录 |

收尾门禁:`cargo test --workspace` **4192 passed / 0 failed**;`dozer-app --features cef-browser` **1269 passed / 0 failed**;`cargo clippy --all-targets` 与带 feature 的 `dozer-app` clippy 无 warning;`cargo fmt --check` 通过;五个面板库 `--no-default-features --features capabilities` 均编译通过;`scripts/check-mcp-deps.sh`、`check-host-deps.sh`、`check-log-scope.sh`、`check-i18n.sh`、`check-shared-deps.sh --offline`、`audit/check_panel_boundary.py` 全绿。`git diff main...HEAD --stat -- crates/dozer-mcp/tests/fixtures` 为空:**44 个工具的 `tools/list` 一个字节没改**。分 crate 测试数:`dozer-mcp` 181、`dozer-panel-todo` 70、`dozer-panel-project` 91、`dozer-panel-conversations` 99、`dozer-panel-files` 165、`dozer-panel-browser` 90、`dozer-capability` 3、`dozer-git-log` 13。

**Task 6 Step 4 Digger 只读核对(未修改 `../digger`)**:`../digger/Cargo.toml` 以 `dozer-panel-{todo,project,conversations,files,browser} = { git = "...", tag = "libs-2026-12-12" }` 引用五个面板库,**没有**对它们写 `default-features = false`(`default-features = false` 只出现在 iced/pulldown-cmark 等无关依赖上)。默认 feature 下 `ui` + `capabilities` 都开,所以 Digger 重钉 tag 后行为不变;若它以后关掉默认 feature,必须显式加 `ui`(已写进发布说明)。`McpFeatures` 的新字段 `git_log` 仍要补(P5 的说明仍然有效)。

**Task 6 Step 5 真实验收(审阅时补做,2026-12-13)**:隔离的 HOME / `DOZER_STATE_DIR` 下跑本分支的 `dozer`、`dozerd`、`dozer-mcp`。`list_todos`、`add_todo`、`write_memory`、`list_memories`、`get_memory`、`locate_in_file`、`get_preview_context` 返回正常;`preview_navigate` 返回 `accepted`,随后 `get_preview_context` 回读到目标选区(第 4 行整行)。观察到:窗口未聚焦时截图里的选区高亮停在上一次位置,当前行底色已在新行;本分支没有改 `dozer-app` / 编辑器页面,原因未查。

**审阅修复(2026-12-13)**

- Task 5 搬移时有 6 个浏览器工具的 `policy` 写错(跟着 `mutating` 走了,两者本就独立):`browser_operation` / `browser_dialogs` / `browser_diagnostics` / `browser_frames` / `browser_downloads` 应为 `ReadOnly`,`browser_wait` 应为 `Write`。当时没有生产代码读 `policy`,agent 行为未受影响。已改回,并在 `tests/registry.rs` 把 44 条声明(面板、分组、策略、执行位置)按 `main` 的值钉住。**计划本身漏了这一条:黄金文件不覆盖声明。**
- `check-mcp-deps.sh` 接进 CI;去掉几处还在说"宏路由"的注释。
- 修复后干净快照:`cargo test --workspace` 4193 通过 / 0 失败,CEF 下 1269 / 0,clippy、fmt、各门禁通过。

**实现备注**

1. `NoParams` 只保留一份(`dozer_capability::NoParams`),五个面板的"无参数"工具共用它;否则 `dozer_mcp::server::NoParams` 会变成五个互不相同的类型,现有测试无法不改就通过。
2. `empty_schema()` 只用于"处理器只有 `&self`"的三个浏览器工具(`browser_targets` / `browser_dialogs` / `browser_downloads`)——它们的黄金 schema 是 `{"properties":{},"type":"object"}`;带 `Parameters<NoParams>` 的工具用 `schema_of::<NoParams>()`,黄金是 `{"$schema":…,"type":"object"}`。两者分别有测试与 rmcp 对齐。
3. `dozer-mcp` 的 `schemars` 从正常依赖降为 dev-dependency(它只给 `capability_routes` 的 schema 等价性测试用);正常依赖树因此更干净,`check-mcp-deps.sh` 仍 ok。
4. 迁移中唯一一处需要人工纠正的字节:从源码正则提取 `browser_upload` 描述时把 `\"` 当成了字面反斜杠,导致 golden 不匹配;修正为 `"` 后 44 个工具逐字一致。

