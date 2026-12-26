# 任务、会话、提交关联(第三期:agent 复核) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** agent 审任务时能逐个判断相关提交“属于 / 无关”并给理由,结果单独显示在任务详情和 Git Log 里。

**Architecture:** 归属判定挪到 `dozer-model`(面板库和 `dozer-mcp` 都能用)。`dozer-mcp` 增加一读一写两个工具;复核结论存 dozerd 新表,按任务与提交号记录。显示时把结论叠加在现算的归属上,不改归属本身。

**Tech Stack:** Rust(dozer-model、dozerd、dozer-mcp、dozer-app、dozer-panel-todo、bytegit),Preact/TS 与原生 TS 网页。

**Spec:** `docs/superpowers/specs/2026-12-25-task-commit-session-link-design.md` §6.1(已确认)

## Global Constraints

- 复核结果单独标为“agent 复核”,不并入“确定”。
- 判为无关的提交折叠显示,可展开,不删除。提交说明写明属于本任务、复核却认为无关时显示提醒,归属不自动改变。
- 记录复核的 agent 与会话;复核会话就是执行该任务的会话时标“自评”。
- 按任务与提交号记录;rebase 后提交号变化,结论自然失效。
- 复核不改任务状态。不做“任务要求有没有做到”的判断(todo #393)。
- 协议与库结构只追加;旧 dozerd:界面按“没有复核”处理,写工具明确报错提示重启,不能假装写成功。
- Git 读取只经 `bytegit`;复核理由是不可信文本,网页里只按文本节点写入。
- 带数量占位符的文案取用时要传 `args`(todo #416 的教训)。
- `dozer-panel-todo` 不依赖 `dozer-core`。

## Review Focus

- 复核理由里带 HTML 或脚本:按纯文本显示(Task 5)。
- 同一提交复核两次:以最后一次为准(Task 2)。
- 提交号写错、给短号、或 rebase 后已不存在:整批拒绝并指出是哪一个,一条都不写(Task 4)。
- 对别的项目的任务复核:拒绝(Task 4)。
- 说明里写了 `todo #N` 但复核判无关:仍在“确定”里,带提醒(Task 3)。

---

### Task 1: 归属判定挪到 `dozer-model`

**Files:**
- Create: `crates/dozer-model/src/links.rs`
- Modify: `crates/dozer-model/src/lib.rs`、`crates/dozer-panel-todo/src/links.rs`、`crates/dozer-app/src/app/{todo_links,task_badges}.rs`

**Interfaces — Produces:** `dozer_model::links::{CommitFacts, Classified, TaskFacts, TaskHit, todo_tags, classify, tasks_by_commit, task_title, floor_to_second, MAX_COMMITS}`。签名与现有一致;`MAX_COMMITS: usize = 500`。

- [ ] **Step 1:** 把这些定义和它们的测试原样搬过去;`dozer-panel-todo/src/links.rs` 只留界面用的 `DetailLinks`/`LinkedCommit`/`LinkedSession`,并 `pub use dozer_model::links::*`。`floor_to_second`、`MAX_COMMITS` 从 `todo_links.rs` 搬来。
- [ ] **Step 2:** `cargo test -p dozer-model links`、`cargo test -p dozer-panel-todo`、`cargo test -p dozer-app -- task_badges todo_links` → 全部通过,测试总数不减。
- [ ] **Step 3: Commit** `refactor(todo): move commit classification to dozer-model`

---

### Task 2: 复核结论的存储与协议

**Files:**
- Create: `crates/dozerd/src/commit_reviews.rs`
- Modify: `crates/dozer-model/src/todo.rs`、`crates/dozer-core/src/protocol.rs`、`crates/dozerd/src/{lib,todo,server_handlers}.rs`、`crates/dozer-client/src/{lib,services}.rs`、`crates/dozer-services/src/lib.rs`

**Interfaces — Produces:**

```rust
// dozer-model
pub struct CommitVerdict { pub sha: String, pub belongs: bool, pub reason: String }
pub struct CommitReview { pub todo_id: i64, pub sha: String, pub belongs: bool, pub reason: String,
                          pub agent: String, pub session_id: Option<String>, pub created_ms: u64 }
// protocol(追加)
Request::SaveCommitReviews { todo_id: i64, verdicts: Vec<CommitVerdict>, agent: String, session_id: Option<String> }
Request::ListCommitReviews { project_id: i64, todo_id: Option<i64> }
Reply::CommitReviews { reviews: Vec<CommitReview> }
// Client
pub async fn save_commit_reviews(..) -> Result<Vec<CommitReview>>;
pub async fn list_commit_reviews(&self, project_id: i64, todo_id: Option<i64>) -> Result<Vec<CommitReview>>;
// TodoService(默认返回空)
fn list_commit_reviews(&self, project_id: i64, todo_id: Option<i64>) -> BoxFuture<'_, Result<Vec<CommitReview>, ServiceError>>;
```

表 `todo_commit_reviews`,主键 `(todo_id, sha)`,与 `todos` 同库。

- [ ] **Step 1: 失败的测试**(`commit_reviews.rs`):`a_second_verdict_replaces_the_first`;`reviews_only_cover_that_project`(`todo_id = None` 只回本项目的);`deleting_a_task_removes_its_reviews`;`saving_for_an_unknown_task_fails_and_writes_nothing`。
- [ ] **Step 2:** `cargo test -p dozerd commit_reviews` → 编译失败。
- [ ] **Step 3: 实现**。一批结论在一个事务里写。`dozerd` 端再校验一次:`sha` 为 40 位十六进制、`reason` 非空且 ≤ 500 字符。新请求加进 `server_handlers.rs` 开头的请求分类 `matches!`。日志不记理由内容。
- [ ] **Step 4:** `cargo test -p dozerd commit_reviews`、`cargo test -p dozer-core` → 通过。
- [ ] **Step 5: Commit** `feat(dozerd): store agent verdicts on task commits`

---

### Task 3: 把结论叠加到归属上(纯函数)

**Files:** Modify: `crates/dozer-model/src/links.rs`

**Interfaces:**
- Consumes: Task 1、Task 2 的类型。
- Produces:

```rust
pub struct ReviewedCommit { pub commit: CommitFacts, pub review: Option<CommitReview> }
pub struct Reviewed {
    pub confirmed: Vec<ReviewedCommit>,  // 可能带 belongs=false,界面据此提醒
    pub reviewed: Vec<ReviewedCommit>,   // 复核认为属于、但不在 confirmed
    pub possible: Vec<ReviewedCommit>,   // 还没复核的
    pub rejected: Vec<ReviewedCommit>,   // 原属 possible、复核认为无关
}
/// `commits` 是候选窗口内的全部提交;结论指向窗口外提交号的忽略。
pub fn apply_reviews(found: Classified, commits: &[CommitFacts], reviews: &[CommitReview]) -> Reviewed;
pub fn is_self_review(review: &CommitReview, intervals: &[WorkInterval]) -> bool;
```

- [ ] **Step 1: 失败的测试**
  - `verdicts_move_possible_commits`:possible 里判属于 → 进 `reviewed`;判无关 → 进 `rejected`。
  - `a_tagged_commit_stays_confirmed_when_rejected`:仍在 `confirmed`,`review.belongs == false`。
  - `a_reviewer_can_add_a_commit_outside_both_lists`:进 `reviewed`;同样情况判无关 → 哪组都不出现。
  - `a_verdict_for_a_vanished_commit_is_ignored`(rebase 后)。
  - `self_review_matches_session_or_conversation_id`;`session_id` 为 `None` → `false`。
- [ ] **Step 2:** `cargo test -p dozer-model links` → 编译失败。
- [ ] **Step 3: 实现**,每组内保持 `commits` 的顺序(时间倒序)。
- [ ] **Step 4:** 同上 → 通过。
- [ ] **Step 5: Commit** `feat(todo): overlay agent verdicts on commit attribution`

---

### Task 4: MCP 工具与指引

**Files:**
- Create: `crates/dozer-mcp/src/todo_review.rs`(读仓库组装应答)
- Modify: `crates/dozer-panel-todo/src/capabilities.rs`、`crates/dozer-mcp/{Cargo.toml,src/server.rs,src/lib.rs}`、`crates/dozer-core/src/guidance.rs`、`crates/dozer-mcp/tests/{registry,daemon_profile,features_gating,todo_tools}.rs`、`tests/fixtures/tools_list_golden.json`

**Interfaces:**
- Consumes: Task 2 的 `Client` 方法、Task 3 的 `apply_reviews`。
- Produces(两个工具,`todo` 开关组,需要 dozerd,不需要会话;`group-chat` profile 不暴露):

```
get_todo_commits { id }                                   ReadOnly
  → { task: {id, text}, intervals: [{agent, started_ms, ended_ms}],
      commits: [{commit, summary, message, time_ms, files: [路径,至多 50],
                 group: "confirmed"|"possible"|"reviewed"|"rejected", review: null|{belongs, reason, agent}}] }
submit_todo_commit_review { id, reviews: [{commit, belongs, reason}] }   Write
  → { saved: N }
```

校验:`reviews` 1–50 条;`commit` 为 40 位完整提交号且在候选窗口内(本地分支、非合并、任务创建之后、最新 `MAX_COMMITS` 条);`reason` 去空白后非空且 ≤ 500 字符。任一条不合格整批拒绝,错误里写出是哪个提交号、为什么。

- [ ] **Step 1: 失败的测试**(`todo_tools.rs`,项目目录用 `bytegit::testutil::TempRepo`):
  - `get_todo_commits_lists_tagged_and_possible_commits`
  - `submitted_reviews_show_up_on_the_next_read`
  - `a_bad_commit_rejects_the_whole_batch`(一条好、一条短号、一条不存在;读回为空)
  - `reviewing_another_projects_task_is_refused`
  - `the_review_records_the_session`(面板派发的会话 id 用环境变量里的那个)
- [ ] **Step 2:** `cargo test -p dozer-mcp --test todo_tools` → 编译失败。
- [ ] **Step 3: 实现**
  - `require_own_todo` 沿用;项目路径由 `list_projects` 按任务的 `project_id` 取。
  - 会话 id 的取法与 `set_todo_status` 相同,抽成一个 `session_for_record()` 两处共用。
  - 旧 dozerd 应答不是 `CommitReviews` → “dozerd 版本较旧,请让用户重启 dozerd”。
  - `TODO_PLAYBOOK` 第 7 条追加:「审核某条任务的实现时,先用 get_todo_commits 取相关提交,逐个判断属于或无关并给一句理由,用 submit_todo_commit_review 写回;判断不了的不提交。复核不代表任务完成,不要据此改状态。」
  - 更新注册表清单与 golden(按测试失败输出核对,只应新增这两个工具)。
- [ ] **Step 4:** `cargo test -p dozer-mcp`、`cargo test -p dozer-core` → 通过。
- [ ] **Step 5: Commit** `feat(mcp): let agents review the commits of a task`

---

### Task 5: 任务详情显示复核结果

**Files:**
- Modify: `crates/dozer-app/src/app/{todo_links,todo_execution}.rs`、`crates/dozer-panel-todo/src/{links,detail_web}.rs`、`crates/dozer-panel-todo/web/todo-detail/src/{protocol.ts,main.ts,styles.css,protocol.test.ts}`、`crates/dozer-panel-todo/locales/{en,zh-CN}.json`、网页构建产物

**Interfaces:**
- Consumes: Task 3 `apply_reviews`、`is_self_review`;Task 2 `list_commit_reviews`。
- Produces:

```rust
pub struct ReviewMark { pub belongs: bool, pub reason: String, pub agent: String, pub self_review: bool }
LinkedCommit { .., pub review: Option<ReviewMark> }
DetailLinks  { .., pub reviewed: Vec<LinkedCommit>, pub rejected: Vec<LinkedCommit> }
todo_links::LinkQuery { .., pub reviews: Vec<CommitReview> }
```

文案:`detail.links.reviewed`「agent 复核」/ "Agent review";`detail.links.rejected`「复核认为无关（{count}）」/ "Judged unrelated ({count})";`detail.links.disputed`「提交说明写明属于本任务，agent 复核认为无关」/ "The message names this task, but the agent review says it is unrelated";`detail.links.self_review`「自评」/ "Self-review"。

- [ ] **Step 1: 失败的测试**
  - `todo_links.rs`:`reviews_split_the_commit_groups`。
  - `detail_web.rs`:`payload_keeps_review_groups_apart`;`link_count_labels_keep_their_placeholder` 增加 `detail.links.rejected`。
  - `protocol.test.ts`:`linkGroups` 顺序为确定、agent 复核、可能;`rejected` 不在其中(单独折叠)。
  - 渲染:理由 `<img onerror=x>` 出现在文本节点里,不产生元素。
- [ ] **Step 2:** 对应的 `cargo test` 与该网页目录的 `npm test` → 失败。
- [ ] **Step 3: 实现**。结论行:agent、理由,自评时带「自评」。`rejected` 用 `<details>` 默认收起。读取结论失败按空处理。`DetailLinks::is_empty` 计入两个新列表。
- [ ] **Step 4:** Step 2 命令、`npm run typecheck`、`npm run build`、`./scripts/check-i18n.sh` 通过。
- [ ] **Step 5: Commit** `feat(todo): show agent verdicts in task detail`

---

### Task 6: Git Log 详情带上复核结论

**Files:**
- Modify: `crates/dozer-app/src/app/{task_badges.rs,update/git_log_ui.rs}`、`crates/dozer-app/src/extensions/{git_log.rs,git_log/detail.rs}`、`crates/dozer-app/web/git-commit-content/src/{types.ts,i18n.ts,components/RelatedTasks.tsx,render-smoke.tsx}`、`crates/dozer-app/locales/panels/git_log/{en,zh-CN}.json`、网页构建产物

**Interfaces:**
- Produces:`CommitTask { .., pub verdict: Option<bool> /* 复核:属于与否 */, pub by_review_only: bool }`;`collect(dir, todos, intervals, reviews, now_ms)`;`CommitTaskDto { .., verdict: Option<bool>, by_review_only: bool }`。

规则:列表的 `#N` 不变(只标确定)。只有复核认为属于的任务,在详情里单列「agent 复核」分组;可能的任务若被判无关,仍在“可能”组并标「复核：无关」。

- [ ] **Step 1: 失败的测试**:`task_badges.rs` 的 `a_review_adds_a_task_without_a_badge`、`a_rejected_possible_task_is_labelled`;`render-smoke.tsx` 有「agent 复核」分组与「复核：无关」。
- [ ] **Step 2:** `cargo test -p dozer-app task_badges` 与网页 `npm test` → 失败。
- [ ] **Step 3: 实现**。`badge_text` 同时排除 `by_review_only`。
- [ ] **Step 4:** Step 2 命令、`cargo test -p dozer-app git_log`、`npm run typecheck && npm run build`、`./scripts/check-i18n.sh` 通过。
- [ ] **Step 5: Commit** `feat(git-log): show agent verdicts on related tasks`

---

### Task 7: 文档与验证

**Files:** Modify: `CLAUDE.md`(“任务与提交、会话的关联”一条);Create: `docs/superpowers/specs/2026-12-26-task-commit-link-p3-acceptance.md`

- [ ] **Step 1:** `CLAUDE.md`:判定函数位置改为 `dozer-model/src/links.rs`;补一句“agent 复核结论只叠加显示,不改归属、不改任务状态”。
- [ ] **Step 2:** 验收清单:让 agent 审一条任务 → 详情出现「agent 复核」组与折叠的无关组;执行任务的会话自己复核显示「自评」;带 `todo #N` 的提交判无关后仍在“确定”并有提醒;Git Log 详情一致;任务状态全程不变。
- [ ] **Step 3:** `cargo test`、`cargo test -p dozer-app --features cef-browser`、两个配置的 `cargo clippy --all-targets`、`cargo fmt --check`、`./scripts/check-log-scope.sh`、`./scripts/check-i18n.sh` 通过。
- [ ] **Step 4: Commit** `docs: record agent commit review and acceptance steps`
- [ ] **Step 5:** 实机验收需要装新版并重启 `dozerd`(会结束现有会话)——**先问用户**。
