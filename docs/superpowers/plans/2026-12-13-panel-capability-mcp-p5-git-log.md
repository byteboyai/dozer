# 面板能力 MCP · P5：`git_log` 首个新增能力 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** 新增三个 MCP 工具 `git_log_list`、`git_log_files`、`git_log_selection`,验证"面板声明能力 → agent 可用"端到端。

**Architecture:** 新的无界面 crate `dozer-git-log` 持有三条声明(名称、说明、参数 schema、策略、执行位置)和两个读历史的实现;`dozer-mcp` 链接它,用动态路由注册。`git_log_list` / `git_log_files` 在 MCP 进程内用 bytegit 读仓库(L1,不需要 dozerd / GUI);`git_log_selection` 走 P3 的通用总线问 GUI"用户在 Git Log 面板里选中了哪个提交"(L3),**不新增线上类型**。

**Tech Stack:** Rust、bytegit(workspace 钉定的 tag)、serde_json、rmcp 3.8.0 的 `ToolRoute`、P3 的 `CapabilityBus`。

**Spec:** `docs/superpowers/specs/2026-12-11-panel-capability-mcp-design.md` §4、§7、§7.5、§8 阶段 4、§10 O6。

**分支要求:** 分支 `feat/capability-p5`(本计划所在分支)。**等 P4 合并进 `main` 之后再开工**——两期都改 `server.rs`、`registry.rs`、`capability_gui.rs`;开工前先 `git rebase main`。完成后审阅再合并,不直接提交到 `main`。下文对这三个文件的描述以 P4 合并后的样子为准,行号不可依赖。

## 与 spec 的有意偏离(四处均已由用户确认,2026-12-13)

1. **声明放在新 crate `dozer-git-log`,不放在 `dozer-app/src/extensions/`(spec §3)。** `dozer-mcp` 不能链接 `dozer-app`,而 L1 工具要在没有 GUI 时运行。与 `dozer-file-edit` 同一做法。
2. **`McpFeatures` 增加字段 `git_log`。** 它的字段是公开的,Digger 用完整结构体字面量构造,**重钉 tag 时要补一行 `git_log: …`**(写进发布说明)。
3. **`git_log_list` / `git_log_files` 在所有 profile 下都进程内执行**,`dozer-mcp` 因此新依赖 bytegit(libgit2)。`local_tools.rs` 里"helper 不引 bytegit"的注释要同步改掉:那条只针对找项目根。
4. **本期不提供 diff / patch 工具,也不输出作者邮箱。** bytegit 没有"某提交相对父提交的 patch"接口,补它要发 bytegit 新版;agent 需要差异时自己跑 `git show`。邮箱是个人信息,只给作者名。

声明仍是静态表,不做 §4.2 的"GUI 启动时注册"(P1–P3 同样如此)。

## Global Constraints

- 现有工具的 `tools/list` 条目**逐字不变**:黄金文件 `tests/fixtures/tools_list_golden.json` 的 diff 只许有新增行。
- `dozer-capability` 依赖只许 `serde`、`serde_json`;`dozer-git-log` 依赖只许 `dozer-capability`、`bytegit`、`serde`、`serde_json`(dev:`bytegit` 的 `testutil`、`tempfile`)。`scripts/check-host-deps.sh` 必须通过,且不得把新 crate 加进它的适配器名单。
- git 读取一律走 `bytegit::Repo`,不写 `Command::new("git")` 或 `git2::`;打开仓库用 `Repo::discover`(向上查找)。
- 对外路径一律**相对仓库根**。
- 三个工具都是 `ReadOnly`;`panel = "git_log"`,`group = "git_log"`。
- 取值上限:`max_count` 默认 20、夹在 1..=200;提交正文 2000 字符;文件列表 500 条。
- 线上协议不改、不追加。
- `dozer-mcp` 不引入 `tracing`;`dozerd`/`dozer-app` 日志走 `dozer_core::log_*!`。
- 改到 `dozer-app`:验证带上 `--features cef-browser` 再跑一遍。
- 不使用 `git stash`;提交前看 staged 全貌。

## Review Focus

按"最可能咬到真实用户"排序,每条的测试在括号所指任务里:

1. **GUI 的 Git Log 停在别的项目或面板没开时,不能把那个提交当成本项目的选中项返回**(Task 4)。
2. **目录不在 git 仓库里:明确报错;仓库还没有提交:返回空列表而不是报错**(Task 2)。
3. **agent 的工作目录在仓库子目录里:照常工作,路径仍相对仓库根;`path` 传绝对路径或含 `..` 时报参数错误,而不是静默返回空**(Task 2)。
4. **超长中文提交正文、一次改几千个文件的提交:按上限截断并带标记,不在字符中间截断**(Task 2)。
5. **提交 id 写错(短 id、不存在的 id):给出能照做的报错**(Task 2)。

## File Structure

- 改 `crates/dozer-capability/{Cargo.toml,src/lib.rs}` —— `CapabilityToolSpec`
- 新 `crates/dozer-git-log/{Cargo.toml,src/lib.rs,src/history.rs}` —— 声明与类型在 `lib.rs`,读历史在 `history.rs`
- 新 `crates/dozer-mcp/src/git_log_tools.rs` —— 三条动态路由
- 改 `crates/dozer-mcp/{Cargo.toml,src/lib.rs,src/registry.rs,src/features.rs,src/server.rs,src/local_tools.rs(仅注释)}`
- 改 `crates/dozer-app/{Cargo.toml,src/capability_gui.rs,src/extensions/git_log.rs}`
- 测试与黄金:`crates/dozer-mcp/tests/{registry,features_gating,serve_profile,daemon_profile}.rs`、`tests/fixtures/tools_list_golden.json`、新 `tests/git_log_tools.rs`

---

### Task 1: 声明类型与 `dozer-git-log` 骨架

**Files:**
- Modify: `crates/dozer-capability/src/lib.rs`、`crates/dozer-capability/Cargo.toml`
- Create: `crates/dozer-git-log/Cargo.toml`、`crates/dozer-git-log/src/lib.rs`

**Interfaces:**
- Produces(`dozer-capability`):

```rust
/// 注册表外的能力(不走 `#[tool]` 宏)要自带的工具定义。
#[derive(Debug, Clone, Copy)]
pub struct CapabilityToolSpec {
    pub decl: CapabilityDecl,
    pub description: &'static str,
    pub params_schema: fn() -> serde_json::Value,
}
```

- Produces(`dozer-git-log`):`pub const LIST / FILES / SELECTION: CapabilityToolSpec`、`pub const SPECS: [&CapabilityToolSpec; 3]`、`pub const SELECTION_TIMEOUT_MS: u64 = 5_000`,以及线上 JSON 类型:

```rust
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ListParams { pub max_count: Option<u32>, pub path: Option<String> }
#[derive(Debug, Clone, Deserialize)]
pub struct FilesParams { pub commit: String }
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectedCommit { pub id: String, pub short_id: String, pub summary: String, pub author: Option<String>, pub time_unix: i64 }
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection { pub selected: Option<SelectedCommit>, pub selected_file: Option<String>, pub reason: Option<String> }
```

`exec`:`LIST`、`FILES` 为 `ExecLocation::Local`;`SELECTION` 为 `Gui(GuiExec { concurrency: Parallel, timeout_ms: SELECTION_TIMEOUT_MS, mutating: false, cancellable: false })`。说明文字(即 agent 看到的 description)要写清:

- `git_log_list`:从 HEAD 起按时间倒序;路径相对仓库根;`path` 按字面匹配,不跟踪重命名。
- `git_log_files`:`commit` 必须是 40 位完整 id;合并提交相对第一父;不做重命名检测。
- `git_log_selection`:返回用户此刻在 Dozer 的 Git Log 面板里选中的提交;没有选中时 `selected` 为 `null`,`reason` 说明原因。

- [x] **Step 1: 写失败的测试**(`dozer-git-log/src/lib.rs`):

```rust
#[test]
fn specs_are_read_only_git_log_capabilities_with_object_schemas() {
    let names: Vec<_> = SPECS.iter().map(|s| s.decl.name).collect();
    assert_eq!(names, ["git_log_list", "git_log_files", "git_log_selection"]);
    for spec in SPECS {
        assert_eq!((spec.decl.panel, spec.decl.group), ("git_log", "git_log"));
        assert_eq!(spec.decl.policy, CapabilityPolicy::ReadOnly);
        assert!(!spec.decl.requires_session);
        assert_eq!((spec.params_schema)()["type"], "object");
    }
    assert_eq!(LIST.decl.exec.layer(), Layer::L1);
    assert_eq!(FILES.decl.exec.layer(), Layer::L1);
    assert_eq!(SELECTION.decl.exec.layer(), Layer::L3);
    assert_eq!((FILES.params_schema)()["required"], serde_json::json!(["commit"]));
}
```

- [x] **Step 2: 运行确认失败:** `cargo test -p dozer-git-log`
- [x] **Step 3: 实现。** schema 用 `serde_json::json!` 手写,不引 `schemars`;同步改 `dozer-capability/Cargo.toml` 里"只许依赖 serde"的注释。
- [x] **Step 4: 运行确认通过:** `cargo test -p dozer-capability -p dozer-git-log && ./scripts/check-host-deps.sh`
- [x] **Step 5: 提交:** `feat(capability): declare the git_log capabilities in a headless dozer-git-log crate`

---

### Task 2: 读历史的两个实现

**Files:**
- Create: `crates/dozer-git-log/src/history.rs`
- Modify: `crates/dozer-git-log/src/lib.rs`

**Interfaces:**
- Consumes: Task 1 的 `ListParams`、`FilesParams`;`bytegit::{Repo, LogOptions, CommitId, ChangeKind, GitErrorKind}`。
- Produces:

```rust
pub enum HistoryError { NotARepo, InvalidParams(String), Backend(String) }
// 实现 Display:NotARepo → "当前目录不在 git 仓库里"
pub struct Listing { pub commits: Vec<CommitEntry>, pub has_more: bool }
pub struct CommitEntry { pub id: String, pub short_id: String, pub parents: Vec<String>, pub author: Option<String>, pub time_unix: i64, pub summary: String, pub body: String, pub body_truncated: bool }
pub struct FileList { pub commit: String, pub files: Vec<ChangedFile>, pub truncated: bool }
pub struct ChangedFile { pub path: String, pub change: &'static str } // added|modified|deleted|renamed|copied|type_change
pub fn list(cwd: &Path, params: &ListParams) -> Result<Listing, HistoryError>;
pub fn files(cwd: &Path, params: &FilesParams) -> Result<FileList, HistoryError>;
```

返回类型都派生 `Serialize`。`body` 是提交说明去掉首行后 trim 的部分。`has_more` 靠多取一条判断。

- [x] **Step 1: 写失败的测试**(用 `bytegit::testutil::TempRepo`):
  - `lists_newest_first_with_bodies_and_no_email`:两个提交,断言顺序、`summary`/`body` 拆分、`short_id` 是 `id` 前 7 位;序列化结果里不含 `@`(夹具作者邮箱含 `@`)。
  - `max_count_is_clamped_and_has_more_is_set`:3 个提交,`max_count=2` → 2 条且 `has_more`;`max_count=0` → 1 条;不传 → 3 条且 `!has_more`。
  - `a_path_filter_keeps_only_commits_touching_it`。
  - `works_from_a_subdirectory_with_repo_relative_paths`:`cwd` 取子目录,`files` 返回 `sub/a.txt`。
  - `absolute_and_parent_paths_are_invalid_params`:`/etc/hosts`、`../x` → `InvalidParams`。
  - `outside_a_repository_is_not_a_repo`;`a_repository_without_commits_lists_nothing`(`Ok`,空列表,`!has_more`)。
  - `a_long_chinese_body_is_cut_on_a_char_boundary`:正文 3000 个汉字 → `body.chars().count() == 2000` 且 `body_truncated`。
  - `more_than_500_changed_files_are_truncated`:501 个文件一次提交 → 500 条且 `truncated`。
  - `a_short_or_unknown_commit_id_says_what_to_pass`:`"abc1234"` 与 40 个 `0` 都得到 `InvalidParams`,消息含 `git_log_list`。
- [x] **Step 2: 运行确认失败:** `cargo test -p dozer-git-log`
- [x] **Step 3: 实现。** `NoCommits` → 空 `Listing`。
- [x] **Step 4: 运行确认通过:** `cargo test -p dozer-git-log && cargo clippy -p dozer-git-log --all-targets`
- [x] **Step 5: 提交:** `feat(git-log): read the commit list and a commit's changed files through bytegit`

---

### Task 3: `dozer-mcp` 注册两个 L1 工具

**Files:**
- Create: `crates/dozer-mcp/src/git_log_tools.rs`、`crates/dozer-mcp/tests/git_log_tools.rs`
- Modify: `crates/dozer-mcp/{Cargo.toml,src/lib.rs,src/registry.rs,src/features.rs,src/server.rs}`、`src/local_tools.rs`(注释)
- Test/黄金: `tests/{registry,features_gating,serve_profile,daemon_profile}.rs`、`tests/fixtures/tools_list_golden.json`

**Interfaces:**
- Consumes: Task 1、2。
- Produces:
  - `registry::DECLS` 末尾加 `dozer_git_log::LIST.decl`、`dozer_git_log::FILES.decl`。
  - `McpFeatures { git_log: bool }`,`all()` 为 `true`,`tool_names()` 里排在 `browser` 之后。
  - `pub fn routes() -> Vec<ToolRoute<DozerMcpServer>>`(在 `git_log_tools`):`Tool::new(name, description, schema)` 取自 spec;处理器写法照 `local_tools.rs`,实现放进 `tokio::task::spawn_blocking`,项目根传 `server.cwd()`。
  - `with_profile` 在**所有 profile** 下把 `enabled` 命中的路由 `add_route` 进去。
  - 错误映射:`NotARepo` / `InvalidParams` → `McpError::invalid_params`,`Backend` → `internal_error`;回包用 `CallToolResult::structured`。

- [x] **Step 1: 改/写测试,先失败:**
  - `registry.rs`:条数 41 → 43,组表加 `("git_log", &["git_log_list", "git_log_files"])`。
  - `features_gating.rs`:组表同上;既有结构体字面量补字段。
  - `serve_profile.rs`:helper 名单变为 `["apply_precise_edit", "git_log_files", "git_log_list", "locate_in_file"]`。
  - `daemon_profile.rs`:结构体字面量补字段。
  - `git_log_tools.rs`:`the_full_profile_reads_history_without_a_daemon`——用子进程 JSON-RPC(写法照 `serve_profile.rs`)在临时仓库里以 `--profile helper` 调 `git_log_list` 与 `git_log_files`,断言结构化内容;`with_profile(.., Full)` 的 `registered_tools()` 含这两个工具。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现。**
- [x] **Step 4: 更新黄金并核对只增不改:** `UPDATE_GOLDEN=1 cargo test -p dozer-mcp --test default_product_golden`,然后 `git diff --numstat crates/dozer-mcp/tests/fixtures/` 删除列必须是 `0`。
- [x] **Step 5: 运行确认通过:** `cargo test -p dozer-mcp`
- [x] **Step 6: 提交:** `feat(mcp): git_log_list and git_log_files, served in-process in every profile`

---

### Task 4: `git_log_selection` 端到端

声明、MCP 路由和 GUI 处理器放在同一任务:`dozer-app` 的一致性测试要求每条 `Gui` 声明都有处理器,分开提交会有一个提交是红的。

**Files:**
- Modify: `crates/dozer-mcp/src/{registry.rs,git_log_tools.rs}`、`crates/dozer-app/{Cargo.toml,src/capability_gui.rs,src/extensions/git_log.rs}`
- Test/黄金: 同 Task 3,另加 `capability_gui.rs`、`git_log.rs` 内的测试

**Interfaces:**
- Consumes: Task 1 的 `Selection`、`SelectedCommit`、`SELECTION`;`Client::run_capability`。
- Produces:
  - `git_log.rs`:

```rust
/// `project` 是发问项目的根目录;`panel_open` 即 `App::git_log_panel_active()`。
pub(crate) fn selection(&self, project: &Path, panel_open: bool) -> dozer_git_log::Selection;
```

  - `capability_gui.rs`:`HANDLED` 加 `"git_log_selection"`;路由新增对应分支。未载入的项目(`Stub`)回 `selected: null`。
  - `git_log_tools.rs`:处理器用既有的项目归属解析拿 `project_id`,发 `CapabilityRequest { args: {}, deadline_ms: now_ms() + SELECTION_TIMEOUT_MS, concurrency: Parallel, mutating: false, .. }`,`request_id` 照 `preview_navigate` 的做法带进程号与时间戳,前缀 `gitsel-`;`Ok` → `value` 原样作结构化内容,`Failed` → `internal_error(总线给的 message)`。

`selection` 返回 `selected: None` 的三种情形及 `reason` 文案:面板没开 → `Git Log 面板没有打开`;缓存的仓库不是该项目 → `Git Log 面板当前显示的不是这个项目`(此时 `selected_file` 也为 `None`);没有选中行 → `还没有选中任何提交`。

- [x] **Step 1: 写失败的测试:**
  - `git_log.rs`:`selection_returns_the_selected_row_and_file`;`selection_of_another_projects_cache_is_empty`;`selection_is_empty_while_the_panel_is_closed`;`selection_is_empty_when_the_selected_commit_left_the_snapshot`。
  - `capability_gui.rs`:`git_log_selection` 在已载入项目上路由到选中查询,在 `Stub` 项目上回 `selected: null`;既有一致性测试应因新声明而失败。
  - `tests/git_log_tools.rs`:`selection_round_trips_through_the_bus`——真 dozerd,测试扮演 GUI(`take_pending_capabilities` / `report_capability_result`,写法照 `preview_navigate_capability.rs`),调用方收到上报的 `Selection`;helper / daemon profile 不列出该工具。
  - `registry.rs`、`features_gating.rs`:条数 44,组里加第三个名字。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现。**
- [x] **Step 4: 更新黄金**(同 Task 3 Step 4),然后运行:`cargo test -p dozer-mcp`、`cargo test -p dozer-app`、`cargo test -p dozer-app --features cef-browser`、`cargo clippy -p dozer-app --all-targets` 与带 feature 一遍。
- [x] **Step 5: 提交:** `feat: git_log_selection answers which commit is selected in the Git Log panel`

---

### Task 5: 文档、全量验证、真实验收

**Files:**
- Modify: `docs/releases/unreleased.md`、`docs/user_guide/mcp.md`(工具表与"41 个")、spec §8 / §10、本计划末尾"执行结果"

- [x] **Step 1: 文档。** 发布说明列三个新工具,并写明 Digger 重钉时 `McpFeatures` 要补 `git_log` 字段。
- [x] **Step 2: 全量验证**(干净快照):`cargo test -p dozer-capability -p dozer-git-log -p dozer-mcp -p dozer-app -p dozerd`、`cargo test -p dozer-app --features cef-browser`、`cargo clippy --all-targets`(`dozer-app` 再带 feature)、`cargo fmt --check`、`scripts/check-host-deps.sh`、`scripts/check-log-scope.sh`。
- [x] **Step 3: 真实验收**(手动,记录结果):
  1. Git Log 面板里点一个提交和一个文件,让 agent 调 `git_log_selection` → 返回同一个提交与文件;拿返回的 `id` 调 `git_log_files`,列表与面板一致。
  2. 关掉 Git Log 面板再调 → `selected: null`,原因正确。
  3. 切到另一个项目页签,从原项目的会话调 → 不返回别的项目的提交。
  4. 退出 GUI → `git_log_selection` 报提供方不可用,`git_log_list` 照常。
- [x] **Step 4: 提交:** `docs: record the git_log capabilities and their acceptance`

---

## 明确不在 P5 里

diff / patch 工具、分支与标签查询、写操作(checkout 等)、审批(二期)、其余内置面板的能力、GUI 启动时注册能力清单。

## 执行结果

分支 `feat/capability-p5`(计划提交先 `git rebase main`,基于 P4 合并后的 `main`)。逐任务提交:

| 任务 | 提交 | 结果 |
|---|---|---|
| 1 声明类型与 `dozer-git-log` | `0ccb9a32` | `dozer-capability` 新增 `CapabilityToolSpec`(声明 + 描述 + `params_schema`),依赖加 `serde_json`;新 crate `dozer-git-log` 的 `LIST`/`FILES`/`SELECTION` 与线上类型;单测验证三条声明都是 `ReadOnly`、`panel=group="git_log"`、L1/L1/L3、schema 是 object、`files.required == ["commit"]`;`check-host-deps.sh` ok(12 个业务 crate,新 crate 自动受检) |
| 2 读历史实现 | `b0e9df21` | `history.rs`:bytegit `Repo::discover`(子目录可用)、`max_count` 1..=200 / 默认 20、多取一条判 `has_more`、正文按字符截 2000、文件列表截 500、路径拒绝绝对路径与 `..`、短/未知 id 报参数错误且消息点出 `git_log_list`、无提交返回空列表;11 个单测全绿(含 3000 汉字正文、501 文件、作者邮箱不出现在 JSON 里) |
| 3 MCP 注册两个 L1 工具 | `49df2771` | 新 `git_log_tools.rs`(动态 `ToolRoute`,描述/schema 取自 spec,读历史进 `spawn_blocking`);`with_profile` 在**所有 profile** 补 git_log 路由;`registry::DECLS` 追加两条、`McpFeatures` 增 `git_log` 组;黄金 `tools_list_golden.json` **+46/-0**(既有 41 条逐字未动);`default_product_golden` 的工具清单改为构建 full server(否则动态路由进不了黄金);新增 `tests/git_log_tools.rs`(helper 子进程 JSON-RPC 读列表与改动文件、仓库外报错) |
| 4 `git_log_selection` 端到端 | `b9680588` | `git_log::State::selection(project, panel_open)` 四类空结果(面板没开 / 面板显示别的项目 / 还没选 / 选中项已不在快照)+ 规范化路径比较,6 个单测;`capability_gui` `HANDLED` 加 `git_log_selection`、`Plan::GitLogSelection`、Stub 回 `selected:null + "项目尚未载入"`;MCP 处理器走 `CapabilityRequest`(`gitsel-<pid>-<ms>`,deadline 5s)与 `Ok → value` 原样返回;`tests/git_log_tools.rs` 真 dozerd 扮演 GUI 往返 `Selection`,`--profile helper/daemon` 不列出它;黄金再 +9/-0 |
| 5 文档 | (本提交) | `unreleased.md` 列三个新工具、`McpFeatures` 新增 `git_log` 字段(Digger 重钉要补)、新 crate;`mcp.md` 增 Git Log 一节、profile 表(helper 4 个 / full 44 个)、helper 小节;spec §8 阶段 4 与 §10 O6 记录结果 |

收尾门禁:`cargo test -p dozer-capability -p dozer-git-log -p dozer-mcp -p dozer-app -p dozerd` **2018 passed / 0 failed / 5 ignored**;`cargo test -p dozer-app --features cef-browser` **1267 passed / 0 failed**;`cargo clippy --all-targets` 与 `cargo clippy -p dozer-app --features cef-browser --all-targets` 无 warning;`cargo fmt --check` 通过;`scripts/check-host-deps.sh` ok(12 个业务 crate);`scripts/check-log-scope.sh` ok。`git diff main...HEAD --numstat` 里 `tools_list_golden.json` 是 **+46/-0**、没有其他 fixture 改动;`dozer-core` 与 `dozerd` 零改动(不新增线上类型)。

**Task 5 Step 2 依赖核对**:`dozer-capability` 依赖 `serde` + `serde_json`;`dozer-git-log` 依赖 `dozer-capability` + `bytegit` + `serde` + `serde_json`(dev 加 `bytegit/testutil`、`tempfile`),闭包不含 dozer-core/dozerd/iced/bytehost/wry。

**Digger 只读核对(未修改 `../digger`)**:`crates/digger-mcp/src/main.rs` 与 `tests/{tool_set,memory_roundtrip,todo_roundtrip}.rs` 用**完整结构体字面量**构造 `McpFeatures`(目前 6 个字段),重钉本库版本时必须补 `git_log` 字段(或改用 `..McpFeatures::all()`),已写进发布说明。Digger 不调用 `git_log_*`,也不使用任何浏览器/能力总线接口。

**Task 5 Step 3 真实验收**:GUI 手工验收(在 Git Log 面板点提交/文件后调 `git_log_selection`、关面板、切项目页签、退出 GUI)未在本环境执行。等价覆盖:`git_log::tests` 的 6 个 selection 用例钉住面板/项目/选中四项理由;`tests/git_log_tools.rs` 用真 dozerd + 扮演 GUI 的 provider 验证 `git_log_selection` 端到端往返与 profile 可见性;`git_log_list`/`files` 在 helper 子进程里读临时仓库。退出 GUI 时的 `provider_unavailable` 由 P3/P4 的总线路径覆盖(capability_bus_wire 的 `no_provider_gives_timeout_promptly`),MCP 侧把它映射成 `internal_error` 并带总线消息。


### 审核修复(2026-12-13)

1. **收起的面板仍回选中项。** 计划指定的 `git_log_panel_active()` 只看当前选的是不是 Git Log,栏收起后仍为真。改用 `capability_gui::git_log_on_screen`(收起、被另一侧放大盖住、在首页都算不在屏幕上)。
2. **`path` 写成 `./x`、`.`、`x//y` 时静默返回空。** 现在先归一化;指向仓库根即不过滤。
3. **`summary` 无上限,多行首段与 `body` 重复。** `summary` 改为首行、上限 500 字符,新增 `summary_truncated`;选中项的 `summary` 同样截到 500。
4. **`scripts/check-i18n.sh` 不通过。** 11 处回给 MCP 调用方的字符串登记为非 UI;其中 4 处来自 P3/P4,当时审核漏跑了这个门禁,`main` 上一直是红的。**以后验证清单要带上它**(发版打包会跑)。

### 真机验收(2026-12-13,默认构建,隔离实例,提交 `0be853e2`)

| 项 | 结果 |
|---|---|
| 点提交与文件后 `git_log_selection` | 返回同一个提交与文件(非预选的那个);`git_log_files` 列出该提交的两个文件 |
| 收起面板 | `selected: null`,`Git Log 面板没有打开` |
| 切到另一个项目页签,从原项目会话查 | `selected: null`,`Git Log 面板当前显示的不是这个项目` |
| 停在首页 | `selected: null`,`Git Log 面板没有打开` |
| 退出 GUI | `git_log_selection` 1.66s 报 `Capability provider is offline`;`git_log_list` 照常 |

观察到但与本期无关:启动时若上次布局就停在 Git Log,面板显示"未打开项目",要切一次面板才加载提交列表(本期没有改加载逻辑)。
