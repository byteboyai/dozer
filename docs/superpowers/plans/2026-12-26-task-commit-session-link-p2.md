# 任务、会话、提交关联(第二期:Git Log 标记与跳转)Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 Git Log 里看到提交属于哪条任务,点一下跳到该任务的详情。

**Architecture:** 归属仍然现算、不落库。Git Log 载入快照或选中提交时,宿主在后台取项目的全部任务与工作时段、经 `bytegit` 读本地分支提交,用一个纯函数算出“提交 → 任务”表,交给 Git Log 面板显示。Git Log 面板不引用 Todo 面板库,只认自己定义的类型。

**Tech Stack:** Rust(dozerd、dozer-app、dozer-panel-todo),Preact/TS(`dozer-app/web/git-commit-content`)。

**Spec:** `docs/superpowers/specs/2026-12-25-task-commit-session-link-design.md` §4.5(已确认)

## Global Constraints

- 协议只追加;旧 dozerd 不认识新请求时按“没有时段”处理,提交说明里的编号照样能认,不报错。
- Git 读取只经 `bytegit`。本期不需要改 `bytegit`。
- 归属规则与第一期完全一致(spec §4.3):范围是全部本地分支,不含合并提交;“确定”= 说明含 `todo #N`、N 是本项目现存任务、提交时间不早于任务创建时间;“可能”= 时间落在任务时段内且说明里没有任何 `todo #N`。
- 提交列表只标“确定”的;“可能”只在提交详情里出现,并注明「同一时段,可能无关」。
- 面板库之间不互相引用,跨面板跳转由宿主完成。
- 金色是甲方动作专属,任务标记不用金色。
- 日志用 `dozer_core::log_*!`;网页产物改后 `npm run build` 并一起提交。
- 第三期(agent 复核)不在本 plan 内。

## Review Focus

- 切换项目或仓库后,晚到的旧结果不能标到新仓库的提交上(Task 3)。
- 写着 `todo #N` 但本项目没有任务 N(别人机器写的、或任务已删):不显示任何标记(Task 1)。
- 点击任务时该任务刚被删除:提示一句,不弹空窗(Task 5)。
- 任务列表还没载入过(没打开过 Todo 面板)时点击任务,详情仍要弹出(Task 5)。
- 旧 dozerd:列表标记照常出现,只是没有“可能”(Task 3)。

---

### Task 1: 一次算出“提交 → 任务”

**Files:** Modify: `crates/dozer-panel-todo/src/links.rs`(测试在同文件)

**Interfaces — Produces:**

```rust
pub struct TaskFacts { pub todo_id: i64, pub created_ms: u64, pub intervals: Vec<WorkInterval> }
pub struct TaskHit { pub todo_id: i64, pub possible: bool }
/// 键是提交 sha;没有命中任务的提交不出现。每个提交的结果按 todo_id 升序。
pub fn tasks_by_commit(tasks: &[TaskFacts], commits: &[CommitFacts], now_ms: u64) -> HashMap<String, Vec<TaskHit>>;
/// 任务正文的首个非空行,去掉行首 `#`、列表符号和行内 `**`、反引号。
pub fn task_title(text: &str) -> String;
```

- [ ] **Step 1: 失败的测试**
  - `map_agrees_with_classify`:3 个任务(时段重叠)、6 条提交(单编号、双编号、编号指向不存在的任务、无编号在时段内、无编号在时段外、早于任务创建的编号);对每个任务断言 `tasks_by_commit` 里 `possible=false/true` 的 sha 集合分别等于 `classify(..)` 的 `confirmed` / `possible`。
  - `unknown_task_number_marks_nothing`:`todo #99`、任务只有 1,结果里没有该 sha(即使时间落在任务 1 的时段里)。
  - `title_strips_markdown`:`task_title("\n**修 `x` 的问题**\n- 细节") == "修 x 的问题"`。
- [ ] **Step 2:** `cargo test -p dozer-panel-todo links::` → 编译失败。
- [ ] **Step 3: 实现**。每条提交只调一次 `todo_tags`。时间比较不在这里取整,由调用方传入已取整的值(与 `classify` 相同)。
- [ ] **Step 4:** 同上命令 → 全部通过。
- [ ] **Step 5: Commit** `feat(todo): map commits to the tasks they belong to`

---

### Task 2: 一次取整个项目的工作时段

**Files:**
- Modify: `crates/dozer-model/src/todo.rs`、`crates/dozer-core/src/protocol.rs`、`crates/dozerd/src/work_intervals.rs`、`crates/dozerd/src/server_handlers.rs`、`crates/dozer-client/src/lib.rs`、`crates/dozer-client/src/services.rs`、`crates/dozer-services/src/lib.rs`
- Test: `crates/dozerd/src/work_intervals.rs`

**Interfaces — Produces:**

```rust
// dozer-model
pub struct ProjectWorkInterval { pub todo_id: i64, pub interval: WorkInterval }
// protocol(追加)
Request::ListProjectWorkIntervals { project_id: i64 }
Reply::ProjectWorkIntervals { intervals: Vec<ProjectWorkInterval> }
// TodoStore
pub fn project_work_intervals(&self, project_id: i64) -> Result<Vec<ProjectWorkInterval>>;
// TodoService(默认实现返回空)
fn list_project_work_intervals(&self, project_id: i64) -> BoxFuture<'_, Result<Vec<ProjectWorkInterval>, ServiceError>>;
```

- [ ] **Step 1: 失败的测试** `project_intervals_only_cover_that_project`:两个项目各一个任务各开一段,查项目 1 只回项目 1 的那段且 `todo_id` 正确。
- [ ] **Step 2:** `cargo test -p dozerd work_intervals` → 编译失败。
- [ ] **Step 3: 实现**。查询按 `todos.project_id` 联表。处理请求前先收掉已退出会话的未结束时段:`settle_exited` 的 `todo_id` 参数改为 `Option<i64>`(`None` 走 `settle_intervals(None, ..)`)。`server_handlers.rs` 开头那个请求分类 `matches!` 里,新请求与 `ListTodoWorkIntervals` 放在一起。
- [ ] **Step 4:** `cargo test -p dozerd work_intervals`、`cargo test -p dozer-core` → 通过。
- [ ] **Step 5: Commit** `feat(dozerd): list work intervals for a whole project`

---

### Task 3: 提交列表标记 `#N`

**Files:**
- Create: `crates/dozer-app/src/app/task_badges.rs`(后台计算,与 `todo_links.rs` 同级)
- Modify: `crates/dozer-app/src/app/mod.rs`、`crates/dozer-app/src/app/update/git_log_ui.rs`、`crates/dozer-app/src/extensions/git_log.rs`

**Interfaces:**
- Consumes: Task 1 `tasks_by_commit`、`task_title`;Task 2 `list_project_work_intervals`。
- Produces:

```rust
// extensions/git_log.rs(面板自己的类型,不引用 Todo 面板库)
pub enum TaskState { Suggested, Pending, InProgress, Review, Blocked, Done }
pub struct CommitTask { pub todo_id: i64, pub title: String, pub state: TaskState, pub possible: bool }
pub type TaskBadges = HashMap<CommitId, Vec<CommitTask>>;
Message::TaskBadgesLoaded(PathBuf /* repo */, u64 /* generation */, TaskBadges)
impl State { pub fn tasks_for(&self, id: CommitId) -> &[CommitTask]; pub fn next_badge_request(&mut self) -> u64; }
fn badge_text(tasks: &[CommitTask]) -> Option<String>;
// app/task_badges.rs
pub(crate) fn collect(dir: &Path, todos: &[TodoInfo], intervals: &[ProjectWorkInterval], now_ms: u64) -> TaskBadges;
```

- [ ] **Step 1: 失败的测试**
  - `task_badges.rs`(用 `bytegit::testutil::TempRepo`,需要时给它加指定时间的提交):`tagged_commit_gets_its_task`、`untagged_commit_in_interval_is_possible`、`without_intervals_only_tagged_commits_are_marked`(旧 dozerd)、`not_a_repo_is_empty`、`state_follows_done_suggested_and_work_state`。
  - `git_log.rs`:`badge_text` 只列 `possible == false`;`[1,2,3,4,5]` → `"#1 #2 #3 +2"`;全是 possible → `None`。`stale_badges_are_dropped`:先 `next_badge_request()` 两次,交付第一次的结果不改变状态;仓库路径与当前快照不同也不改变状态。
- [ ] **Step 2:** `cargo test -p dozer-app -- task_badges badge` → 编译失败。
- [ ] **Step 3: 实现**
  - `collect`:`Repo::discover_workdir`;`since` = 全部任务里最早的 `created_ms`(降到整秒);`log_local_branches(since, git_log::DEFAULT_MAX_COMMITS)`;时段起点降到整秒(同 `todo_links.rs`)。任务为空直接返回空表。
  - 触发:`git_log::Message::SnapshotLoaded` 成功后、`SelectCommit` 时,在 `update_git_log_ui` 里起后台任务(取 `list_todos` + `list_project_work_intervals`,后者出错按空处理)。切换仓库时清空表。
  - 列表:`commit_list_view` 里每张卡片第一行作者名之后,右对齐显示 `badge_text`,用 `dim` 色、默认字体。
- [ ] **Step 4:** 同 Step 2 命令 → 通过;`cargo clippy -p dozer-app --all-targets` 无警告。
- [ ] **Step 5: Commit** `feat(git-log): mark commits with the task they belong to`

---

### Task 4: 提交详情的“关联任务”区

**Files:**
- Modify: `crates/dozer-app/src/extensions/git_log/detail.rs`、`crates/dozer-app/web/git-commit-content/src/{types.ts,components/CommitDetailView.tsx,styles.css,render-smoke.tsx}`、`crates/dozer-app/locales/panels/git_log/{en,zh-CN}.json`、网页构建产物

**Interfaces:**
- Consumes: Task 3 `State::tasks_for`。
- Produces:

```rust
pub struct CommitTaskDto { pub id: i64, pub title: String, pub state: &'static str, pub possible: bool }
CommitDetailDto { .., pub tasks: Vec<CommitTaskDto> }   // state: pending|in_progress|review|blocked|done|suggested
GitCommitWebviewEvent::OpenTask { commit: String, todo_id: i64 }
ContentAction::OpenTask(i64)
```

文案键:`detail.tasks.title`「关联任务」/ "Related tasks";`detail.tasks.possible`「同一时段，可能无关」/ "Same time window, may be unrelated";`detail.tasks.state.<state>` 六个,中文「待办、进行中、待验收、受阻、已完成、建议」。

- [ ] **Step 1: 失败的测试**
  - `detail.rs`:`payload_carries_the_commit_tasks`;`open_task_only_for_a_listed_task`(当前提交没列出的 `todo_id`、或 `commit` 不是当前提交 → `None`,列出的 → `Some(ContentAction::OpenTask(id))`)。
  - `render-smoke.tsx`:有确定与可能各一条时,页面含两条 `#N`、「可能」分组标题;`tasks` 为空时页面没有「关联任务」。
- [ ] **Step 2:** `cargo test -p dozer-app git_log` 与 `cd crates/dozer-app/web/git-commit-content && npm test` → 失败。
- [ ] **Step 3: 实现**。区块放在提交说明下、文件列表上;每行是按钮:`#N`、标题、状态文字;确定的在前,可能的单独分组。文案取用新增的键,带数量或占位符的取法要传 `args`(第一期关联区正是漏传参数,见 todo #416)。
- [ ] **Step 4:** Step 2 两条命令通过,`npm run typecheck`、`npm run build`、`./scripts/check-i18n.sh` 通过。
- [ ] **Step 5: Commit** `feat(git-log): show related tasks in commit detail`

---

### Task 5: 从提交跳到任务详情

**Files:**
- Modify: `crates/dozer-panel-todo/src/state.rs`、`crates/dozer-app/src/app/todo_execution.rs`、`crates/dozer-app/src/app/update/git_log_ui.rs`、`crates/dozer-app/src/app/update.rs`、`crates/dozer-panel-todo/locales/{en,zh-CN}.json`

**Interfaces:**
- Consumes: Task 4 `ContentAction::OpenTask`。
- Produces:

```rust
pub enum PendingOpen { None, Open(usize), Missing }
impl WorkspaceState { pub fn request_open(&mut self, todo_id: i64); pub fn take_pending_open(&mut self) -> PendingOpen; }
pub(crate) fn todo_detail_open_by_id(&mut self, todo_id: i64);
```

- [ ] **Step 1: 失败的测试**(`state.rs`):`pending_open_resolves_once_the_list_has_the_task`(返回 `Open(idx)`,第二次 `None`);`pending_open_reports_a_deleted_task`(载入的列表里没有 → `Missing`,且只报一次);`no_request_is_none`。
- [ ] **Step 2:** `cargo test -p dozer-panel-todo pending_open` → 编译失败。
- [ ] **Step 3: 实现**。`todo_detail_open_by_id`:`show_panel(PanelKind::Todo)`;列表里已有 → `todo_detail_open(idx, vec![todo_id])`;没有 → `request_open` 并立即 `request_todos_refresh`。`update.rs` 处理完 `todo::Message::Loaded` 后调 `take_pending_open`:`Open` 打开,`Missing` 弹 Toast(键 `error.task_missing`,「任务已不存在」/ "This task no longer exists")。
- [ ] **Step 4:** `cargo test -p dozer-panel-todo`、`cargo test -p dozer-app git_log` 通过。
- [ ] **Step 5: Commit** `feat(git-log): open a task's detail from a commit`

---

### Task 6: 文档与验证

**Files:** Modify: `CLAUDE.md`(“任务与提交、会话的关联”一条);Create: `docs/superpowers/specs/2026-12-26-task-commit-link-p2-acceptance.md`

- [ ] **Step 1:** `CLAUDE.md` 补一句:Git Log 标记由宿主现算(`app/task_badges.rs`),归属规则与第一期共用 `links.rs`,两边不得各写一套。
- [ ] **Step 2:** 验收清单逐项写明操作与预期:列表出现 `#N`;详情两组任务;点击跳到 Todo 并弹出详情;切换项目后不串;非 Git 项目不报错;重启 dozerd 前(旧版本)只有“确定”。
- [ ] **Step 3:** `cargo test`、`cargo test -p dozer-app --features cef-browser`、两个配置的 `cargo clippy --all-targets`、`cargo fmt --check`、`./scripts/check-log-scope.sh`、`./scripts/check-i18n.sh` 全部通过。
- [ ] **Step 4: Commit** `docs: record git log task links and acceptance steps`
- [ ] **Step 5:** 实机验收需要装新版并重启 dozerd(会结束现有会话)——**先问用户**。
