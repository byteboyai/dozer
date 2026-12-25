# 任务、会话、提交关联(第一期) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 任务详情里能看到这条任务的执行会话、相关提交和未提交改动。

**Architecture:** dozerd 记录任务的工作时段(只记时段,不记提交号)。打开任务详情时,界面侧取时段、经 `bytegit` 读全部本地分支的提交,用一个纯函数分成“确定 / 可能”,推给详情网页。

**Tech Stack:** Rust(dozerd、dozer-app、dozer-panel-todo、bytegit),Preact/TS(`web/todo-detail`)。

**Spec:** `docs/superpowers/specs/2026-12-25-task-commit-session-link-design.md`(已确认)

## Global Constraints

- 协议与库结构只追加;旧数据、旧对端缺字段时按“没有关联”处理,不报错。
- Git 读取只经 `bytegit`,dozer 里不写 `git2::` 或 `Command::new("git")`;dozer 只引用 `bytegit` 已发布的 tag。
- 不改写提交说明、不写仓库文件、不装 Git 钩子、不因关联自动改任务状态。
- “可能”的提交永远与“确定”的分开显示,文案「同一时段,可能无关」。
- 未提交文件数的文案为「仓库当前有 N 个文件未提交」,只在任务处于进行中或待验收时显示。
- 面板库之间不互相引用,跨面板跳转走宿主消息。
- 日志用 `dozer_core::log_*!`。
- 第二期(Git Log 标记)、第三期(agent 复核)不在本 plan 内。

## Review Focus

- `#3850`、`PR #385`、`todo #38` 不能算作 `todo #385`(Task 2)。
- 别的机器写的 `todo #12` 早于本机任务 12 的创建时间,不能算(Task 2)。
- agent 会话结束或 dozerd 重启后任务仍是进行中:时段不能无限延长,把之后的提交都算进来(Task 3)。
- 项目不是 Git 仓库、还没有任何提交、或目录已移走:弹窗照常打开,区域内显示原因或整个不显示(Task 4)。
- 快速翻页时,上一条任务的查询结果不能显示到下一条上(Task 4)。

---

### Task 1: `bytegit` 读取全部本地分支的提交

**Files:**(仓库 `../bytegit`)
- Modify: `src/history.rs`、`src/lib.rs`
- Test: `src/history.rs` 内

**Interfaces — Produces:**

```rust
/// 全部本地分支(含 HEAD)上 author 时间 >= since 的非合并提交,去重,按时间倒序,至多 max_count 条。
pub fn log_local_branches(&self, since: SystemTime, max_count: usize) -> Result<Vec<CommitSummary>, GitError>;
```

- [ ] **Step 1: 失败的测试**:`includes_commits_only_on_other_branches`、`dedups_shared_history`、`skips_merge_commits`、`filters_by_since`、`empty_repo_returns_no_commits_error`(`GitErrorKind::NoCommits`)。仓库夹具用 `testutil`。
- [ ] **Step 2:** `cargo test log_local_branches` 看到编译失败。
- [ ] **Step 3: 实现**:revwalk `push_head` + `push_glob("refs/heads/*")`,`Sort::TIME`。时间过滤不要遇到第一条过旧的就停(rebase 后顺序可能不单调)。
- [ ] **Step 4:** `cargo test` 全部通过。
- [ ] **Step 5: Commit**。
- [ ] **Step 6: 发版 `v0.11.0`**(打 tag、推送——**先向用户确认**),dozer 根 `Cargo.toml` 改 tag,`cargo build` 通过后单独提交。

---

### Task 2: 归属判定(纯函数)

**Files:**
- Create: `crates/dozer-panel-todo/src/links.rs`;Modify: `src/lib.rs`
- Modify: `crates/dozer-model/src/todo.rs`
- Test: `links.rs` 内

**Interfaces — Produces:**

```rust
// dozer-model
pub struct WorkInterval {
    pub session_id: Option<String>, pub agent: Option<String>,
    pub conversation_id: Option<String>,
    pub started_ms: u64, pub ended_ms: Option<u64>, // None = 进行中
}
// dozer-panel-todo
pub fn todo_tags(message: &str) -> Vec<i64>; // 只认 `todo #N`,不分大小写
pub struct CommitFacts { pub sha: String, pub summary: String, pub message: String, pub time_ms: u64 }
pub struct Classified { pub confirmed: Vec<CommitFacts>, pub possible: Vec<CommitFacts> }
pub fn classify(todo_id: i64, created_ms: u64, intervals: &[WorkInterval], now_ms: u64,
                commits: Vec<CommitFacts>) -> Classified;
```

- [ ] **Step 1: 失败的测试**
  - `tags_require_the_todo_word`:`"(todo #385)"`→`[385]`;`"Todo #1, todo#2"`→`[1,2]`;`"PR #385"`、`"#385"`→`[]`;`"todo #3850"`→`[3850]`。
  - `tagged_commit_is_confirmed_even_outside_intervals`
  - `tag_older_than_task_is_ignored`
  - `untagged_commit_inside_interval_is_possible`(含端点;`ended_ms=None` 用 `now_ms`)
  - `commit_tagged_for_another_task_is_never_possible`
  - `multiple_intervals_are_unioned`
- [ ] **Step 2:** `cargo test -p dozer-panel-todo links` 编译失败。
- [ ] **Step 3: 实现**(不引入 regex)。
- [ ] **Step 4:** 测试通过。
- [ ] **Step 5: Commit** `feat(todo): classify commits belonging to a task`

---

### Task 3: dozerd 记录工作时段

**Files:**
- Create: `crates/dozerd/src/work_intervals.rs`
- Modify: `dozerd/src/{lib.rs,server.rs,server_handlers.rs,task_processor.rs}`(及构造 `Stores` 的测试)、`dozer-core/src/protocol.rs`、`dozer-core/src/guidance.rs`、`dozer-client/src/lib.rs`、`dozer-mcp/src/server.rs`、`dozer-services/src/lib.rs`
- Test: `work_intervals.rs` 内;`crates/dozer-mcp/tests/todo_tools.rs`

**Interfaces — Consumes:** `WorkInterval`。**Produces:**

```rust
// protocol:追加
Request::SetTodoStatus { .., session_id: Option<String> }   // serde(default, skip_serializing_if)
Request::ListTodoWorkIntervals { todo_id: i64 }
Reply::TodoWorkIntervals { intervals: Vec<WorkInterval> }
// dozer-services::TodoService,默认实现返回空
fn list_work_intervals(&self, todo_id: i64) -> BoxFuture<'_, Result<Vec<WorkInterval>, ServiceError>>;
// store
open(todo_id, session_id: Option<&str>, agent: Option<&str>, now_ms)
close_todo(todo_id, now_ms)
close_orphans(ended_for: impl Fn(&WorkInterval) -> u64)
delete_todo(todo_id)
list(todo_id) -> Vec<WorkInterval>
```

规则:
- 仅当目标状态为 `InProgress` 且 `actor != Some("user")`,或面板派发(`set_dispatch_session`)时 `open`;同一任务同一会话已有未结束时段不重复开。
- 其他任何状态写入(含 `ToggleTodo`)→ `close_todo`;状态写入失败则不动时段。删除任务 → `delete_todo`。
- `list` 时:会话已退出的未结束时段用其退出时间结束并落库;`conversation_id` 为空时再解析一次(`conversation_id_for_session`)。
- 启动时:带 `session_id` 的未结束时段,用对应会话记录的最后时间结束;查不到就用 `started_ms`(宁可少给候选)。无会话的不动。
- `dozer-mcp` 的 `set_todo_status` 传 `resolve_scope()` 得到的 `session_id`。
- `TODO_PLAYBOOK` 第 7 条追加:「为某条任务提交时,提交说明里带 `todo #N`。」

- [ ] **Step 1: 失败的测试**
  - store:`reopening_the_same_session_keeps_one_interval`、`rework_adds_a_second_interval`、`close_orphans_never_extends_past_the_given_time`、`delete_removes_intervals`。
  - 集成(`todo_tools.rs`):agent `in_progress` → `review` 后有一条带该会话且已结束的时段;用户身份设进行中不产生时段。
  - 协议:旧形状的 `SetTodoStatus`(无 `session_id`)仍能解码。
  - 指引:`TODO_PLAYBOOK.contains("todo #N")`。
- [ ] **Step 2:** `cargo test -p dozerd work_intervals` 失败。
- [ ] **Step 3: 实现。** 表 `todo_work_intervals` 与 todos 同库,`CREATE TABLE IF NOT EXISTS`。时段写入失败只记日志,不让状态修改失败。
- [ ] **Step 4:** `cargo test -p dozerd -p dozer-mcp -p dozer-core` 通过。
- [ ] **Step 5: Commit** `feat(dozerd): record when and in which session a task was worked on`

---

### Task 4: 任务详情显示“关联”区

**Files:**
- Modify: `dozer-panel-todo/src/{state.rs,detail_web.rs,i18n.rs}`、`locales/*`
- Modify: `dozer-panel-todo/web/todo-detail/src/{protocol.ts,main.ts}` 及样式;构建产物一并提交
- Modify: `dozer-app/src/app/todo_execution.rs`
- Test: `state.rs`、`detail_web.rs`、`protocol.test.ts`

**Interfaces — Consumes:** `log_local_branches`、`classify`、`list_work_intervals`。**Produces:**

```rust
pub struct LinkedCommit { pub sha: String, pub short: String, pub summary: String, pub files: usize }
pub struct LinkedSession { pub agent: String, pub started_ms: u64, pub ended_ms: Option<u64>, pub conversation_id: Option<String> }
pub struct DetailLinks { pub sessions: Vec<LinkedSession>, pub confirmed: Vec<LinkedCommit>,
    pub possible: Vec<LinkedCommit>, pub uncommitted: Option<usize>, pub error: Option<String> }
// WorkspaceState
pub fn set_detail_links(&mut self, todo_id: i64, links: DetailLinks); // 与当前打开的任务不符则丢弃
```

详情载荷新增 `links`(没有任何内容时为 `null`)及对应 `labels`。

- [ ] **Step 1: 失败的测试**
  - `links_for_another_task_are_dropped`;`switching_task_clears_links`。
  - `payload_omits_links_when_empty`;`payload_keeps_confirmed_and_possible_apart`。
  - TS:`links` 缺失或为 `null` 时不渲染区域;提交标题按文本节点写入,不经 `innerHTML`。
- [ ] **Step 2:** `cargo test -p dozer-panel-todo` 与 `npm test`(在 `web/todo-detail`,若无 test 脚本则按 `todo-content` 的写法补一个)失败。
- [ ] **Step 3: 实现**
  - 打开与翻页详情时,在后台任务里:取时段 → `spawn_blocking` 读仓库(`Repo::discover_workdir`,`since` = 任务创建时间,至多 500 条)→ `classify` → 只对命中的提交数文件 → 发消息回主线程。
  - 非仓库或无提交:`confirmed/possible` 为空,不设 `error`;其他读取错误写入 `error`。
  - 区域放在正文下方、同一网页内随正文滚动;版式沿用详情页现有样式。查看文件时不显示。
- [ ] **Step 4:** 测试通过;`cargo clippy --all-targets` 无新增警告;`npm run build`。
- [ ] **Step 5: Commit** `feat(todo): show linked sessions and commits in task detail`

---

### Task 5: 跳转到提交与会话

**Files:**
- Modify: `dozer-panel-todo/src/protocol.rs`、`web/todo-detail/src/{protocol.ts,main.ts}`
- Modify: `dozer-app/src/app/{update.rs,todo_execution.rs}`、`src/extensions/git_log.rs`
- Test: `protocol.rs`、`git_log.rs` 内

**Interfaces — Produces:**

```rust
// TodoWebviewEvent / Routed 各加
OpenCommit { sha: String }
OpenSession { conversation_id: String, agent: String }
// git_log::State
pending_select: Option<CommitId>   // 快照载入后执行一次 SelectCommit
```

- [ ] **Step 1: 失败的测试**:`open_commit_rejects_non_hex_sha`;`open_session_rejects_unknown_agent`;`select_before_snapshot_is_applied_after_load`。事件里的值必须出现在当前 `DetailLinks` 中,否则忽略。
- [ ] **Step 2:** 运行看到失败。
- [ ] **Step 3: 实现**:关闭详情弹窗 → `show_panel`(Git Log / 对话)→ 提交走 `SelectCommit` 或记 `pending_select`;会话走 `conversations::Message::SessionOpen(conversation_id, agent)`。没有 `conversation_id` 的会话行不给按钮。
- [ ] **Step 4:** 测试通过。
- [ ] **Step 5: Commit** `feat(todo): jump from task detail to commit and conversation`

---

### Task 6: 文档与实机验收

- [ ] **Step 1:** `CLAUDE.md` 增加一条简短说明:任务工作时段的记录点与“只存时段、归属现算”。
- [ ] **Step 2:** 带 CEF 与默认两种配置各跑一次 `cargo test`、`cargo clippy --all-targets`。
- [ ] **Step 3: 实机验收**(需重启 dozerd,会结束现有会话,**先征得用户同意**):
  agent 领一条任务设进行中 → 提交两次(一次带 `todo #N`,一次不带)→ 另一条分支再提交一次带编号的 → 设待验收。期望:详情里两条“确定”(含另一分支那条)、一条“可能”、一个会话;“打开”与点击提交能跳过去。
- [ ] **Step 4: Commit** `docs: record the task–commit link`
