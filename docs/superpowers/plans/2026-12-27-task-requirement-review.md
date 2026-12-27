# agent 复核任务要求 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** agent 复核时把任务正文拆成要点，逐条判断有没有做到，结果显示在任务详情里供用户验收参考。

**Architecture:** 沿用提交复核的链路（MCP 工具 → 协议 → dozerd 表 → 任务详情后台读取）。dozerd 每个任务按“自评 / 他人”各留最新一份；结果挂在现有的 `DetailLinks` 上送到详情页，不新增面板消息。

**Tech Stack:** Rust（dozer-model / dozer-core / dozerd / dozer-client / dozer-services / dozer-mcp / dozer-panel-todo / dozer-app）、rusqlite、rmcp、todo-detail 网页（TypeScript + esbuild）。

**Spec:** `docs/superpowers/specs/2026-12-27-task-requirement-review-design.md`

## Global Constraints

- `items` 1–30 条；`requirement` 非空、≤200 字符；`reason` 非空、≤500 字符；`verdict` 只能是 `met` / `unmet` / `unclear`；任一条不合格整批不保存。
- 协议和表结构只追加，不改现有请求、应答和列。
- 不改任务状态、不勾选完成；不加审批门禁；`group-chat` profile 不暴露新工具。
- 要点和依据按纯文本渲染（`textContent`），不解释 HTML / Markdown。
- 颜色：做到绿、没做到红、看不出来灰；不用金色。
- 旧 `dozerd` 取不到结果时按“没有复核”处理。
- 日志走 `dozer_core::log`，不记任务正文和要点内容。
- Git 读取只经 `bytegit`。
- 提交说明带 `todo #393`。

## Review Focus

- 恢复对话后会话 id 换了的执行者来复核 → 仍算自评（Task 1）。
- 整批里混进一条空白或超长要点 → 整批拒绝，原结果不变（Task 1）。
- 项目目录不是仓库或还没有提交 → 复核结果照常显示，不标“有新改动”（Task 3）。
- 正文只多了首尾空白或换行 → 不标“内容改过”（Task 3）。
- 要点里带 `<img onerror=…>` → 原样显示成文字（Task 4）。

---

### Task 1: 类型、协议与 dozerd 存储

**Files:**
- Modify: `crates/dozer-model/src/todo.rs`、`crates/dozer-model/src/links.rs`（及 `lib.rs` 导出）
- Modify: `crates/dozer-core/src/protocol.rs`
- Create: `crates/dozerd/src/requirement_reviews.rs`
- Modify: `crates/dozerd/src/{lib.rs,todo.rs,server_handlers.rs}`
- Modify: `crates/dozer-client/src/{lib.rs,services.rs}`、`crates/dozer-services/src/lib.rs`

**Interfaces — Produces:**

```rust
// dozer-model
#[serde(rename_all = "snake_case")]
pub enum RequirementVerdict { Met, Unmet, Unclear }
pub struct RequirementItem { pub requirement: String, pub verdict: RequirementVerdict, pub reason: String }
pub struct RequirementReview {
    pub todo_id: i64, pub self_review: bool, pub items: Vec<RequirementItem>,
    pub commits: Vec<String>, pub task_text: String, pub agent: String,
    pub session_id: Option<String>, pub conversation_id: Option<String>, pub created_ms: u64,
}
pub fn is_own_session(session_id: Option<&str>, conversation_id: Option<&str>, intervals: &[WorkInterval]) -> bool; // links.rs

// protocol（追加）
Request::SaveRequirementReview { todo_id: i64, items: Vec<RequirementItem>, commits: Vec<String>, agent: String, session_id: Option<String> }
Request::ListRequirementReviews { todo_id: i64 }
Reply::RequirementReviews { reviews: Vec<RequirementReview> }

// client
Client::save_requirement_review(&self, todo_id: i64, items: Vec<RequirementItem>, commits: Vec<String>, agent: &str, session_id: Option<&str>) -> Result<Vec<RequirementReview>>
Client::list_requirement_reviews(&self, todo_id: i64) -> Result<Vec<RequirementReview>>

// TodoService（默认实现返回空）
fn list_requirement_reviews(&self, todo_id: i64) -> BoxFuture<'_, Result<Vec<dozer_model::RequirementReview>, ServiceError>>;

// dozerd
TodoStore::save_requirement_review(&self, todo_id, items: &[RequirementItem], commits: &[String], reviewer: &Reviewer<'_>) -> Result<RequirementReview>
TodoStore::requirement_reviews(&self, todo_id: i64) -> Result<Vec<RequirementReview>> // 他人在前
```

存储：表 `todo_requirement_reviews`，列同 `RequirementReview`（`items`、`commits` 存 JSON 文本），主键 `(todo_id, self_review)`，`INSERT OR REPLACE`。`task_text` 存写入时的任务正文全文（spec 说的“摘要”，存原文省掉哈希依赖）。`is_self_review` 改为调用 `is_own_session`。agent 名的取法与 `save_commit_reviews` 一致（派发会话用 `dispatch_agent`，把它改成 `pub(crate)` 共用）。

- [ ] **Step 1: 写失败测试**（`requirement_reviews.rs` 的 `mod tests`，建库方式照抄 `commit_reviews.rs` 的测试）

```rust
#[test]
fn self_and_other_reviews_are_kept_side_by_side() {
    // 任务在会话 s1(对话 c1)里设为进行中
    // other(s2) 提交 → self_review == false;自己(s1) 提交 → true;两条都在,他人排前
    // other(s2) 再提交一次 → 仍是两条,他人那条的 items 换成新的,自评不变
}
#[test]
fn a_resumed_conversation_still_counts_as_self() {
    // session_id 换成 s9,conversation_id 仍是 c1 → self_review == true
}
#[test]
fn one_bad_item_rejects_the_whole_batch() {
    // 已有一份;再提交 [好的, requirement="  "] 、[reason 501 字]、[]、31 条 → 全部 Err,原 items 不变
}
#[test]
fn unknown_task_is_rejected_and_deleting_a_task_removes_its_reviews() {}
```

注释里的每个场景写成对应的 `assert_eq!`。

- [ ] **Step 2: 运行确认失败**：`cargo test -p dozerd requirement_reviews` → 编译失败（类型和方法不存在）。
- [ ] **Step 3: 实现**上述类型、协议、存储、`server_handlers.rs` 处理（放进第 30–70 行那组任务请求的匹配清单；会话到对话 id 的换算与 `SaveCommitReviews` 分支相同，抽成一个函数两处共用）、客户端与服务方法。
- [ ] **Step 4: 运行确认通过**：`cargo test -p dozerd -p dozer-model -p dozer-core -p dozer-client -p dozer-services` → 全部通过。
- [ ] **Step 5: 提交** `feat(todo): store agent requirement reviews (todo #393)`

---

### Task 2: MCP 工具与指引

**Files:**
- Modify: `crates/dozer-panel-todo/src/capabilities.rs`
- Modify: `crates/dozer-mcp/src/{server.rs,todo_review.rs}`
- Modify: `crates/dozer-core/src/guidance.rs`、`CLAUDE.md`（“任务与提交、会话的关联”一条补一句：要求复核存 `todo_requirement_reviews`，只叠加显示）
- Test: `crates/dozer-mcp/tests/{todo_tools,registry,daemon_profile,features_gating}.rs`、`tests/fixtures/{tools_list_golden.json,initialize_golden.json}`

**Interfaces:**
- Consumes: Task 1 的 `Client::save_requirement_review`。
- Produces: `SUBMIT_TODO_REQUIREMENT_REVIEW: CapabilityToolSpec`（名 `submit_todo_requirement_review`，`Write`，排在 `SPECS` 末尾）；`SubmitTodoRequirementReviewParams { id: i64, items: Vec<RequirementItemInput> }`；`RequirementItemInput { requirement: String, verdict: VerdictInput, reason: String }`（`VerdictInput` 为本地 `JsonSchema` 枚举 `met|unmet|unclear`）；`todo_review::owned_commits(dir: &Path, task: TaskCommits) -> Result<Vec<String>, String>`（`confirmed` + `reviewed` 的完整提交号）。工具应答 `{ "saved": <条数>, "self_review": <bool> }`。

工具描述原文：

> 写回你对“任务要求有没有做到”的判断：把任务正文拆成要点，每条给 met（做到）/ unmet（没做到）/ unclear（看不出来）和一句依据。只有看得到依据才给 met，要实机或人工确认的给 unclear。任一条不合格整批拒绝；同类（自评或他人）再次提交整份替换。只单独显示给用户，不改变任务状态，也不代表任务完成。

`TODO_PLAYBOOK` 在“审核某条任务的实现时”那一条末尾追加：

> 同时用 submit_todo_requirement_review 按要点判断任务要求有没有做到。

读仓库失败（不是仓库、没有提交）时 `commits` 传空，照常保存。`require` 本项目任务用现有的 `own_todo`，会话与 agent 用 `session_for_record` 和 `resolve_project_and_actor`。

- [ ] **Step 1: 写失败测试**（`todo_tools.rs`，复用 `review_fixture`）

```rust
#[tokio::test]
async fn submit_requirement_review_records_current_commits() {
    // 提交两条要点 → saved == 2;client.list_requirement_reviews 读回:
    // commits == 说明里写了本任务编号的那些(不含 possible),task_text == "做点事"
}
#[tokio::test]
async fn requirement_review_of_another_projects_task_is_rejected() {}
```

同时在 `registry.rs`、`daemon_profile.rs`、`features_gating.rs` 的清单里追加新工具名（`registry.rs` 的能力行为 `"submit_todo_requirement_review todo/todos Write Daemon"`），`capabilities.rs` 的 `specs_name_this_panels_tools` 同步追加。

- [ ] **Step 2: 运行确认失败**：`cargo test -p dozer-mcp -p dozer-panel-todo` → 编译失败。
- [ ] **Step 3: 实现**工具、路由（`server.rs` 现有 `add_route(route!(…))` 处）与指引。
- [ ] **Step 4: 重生成黄金并核对**：`UPDATE_GOLDEN=1 cargo test -p dozer-mcp --test default_product_golden`，然后 `git diff crates/dozer-mcp/tests/fixtures` → 只新增这一个工具和指引里那一句；其他有变化就停下来查原因。
- [ ] **Step 5: 运行确认通过**：`cargo test -p dozer-mcp -p dozer-panel-todo -p dozer-core -p dozerd` → 全部通过。
- [ ] **Step 6: 提交** `feat(mcp): submit_todo_requirement_review (todo #393)`

---

### Task 3: 详情数据

**Files:**
- Modify: `crates/dozer-panel-todo/src/links.rs`
- Modify: `crates/dozer-app/src/app/{todo_links.rs,todo_execution.rs}`

**Interfaces:**
- Consumes: Task 1 的 `TodoService::list_requirement_reviews`。
- Produces（网页读同名字段）：

```rust
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RequirementBlock {
    pub agent: String, pub self_review: bool, pub created_ms: u64,
    pub new_changes: bool, pub text_changed: bool,
    pub items: Vec<dozer_model::RequirementItem>,
}
DetailLinks { pub requirement_reviews: Vec<RequirementBlock>, .. } // skip_serializing_if 空
LinkQuery { pub text: String, pub requirement_reviews: Vec<dozer_model::RequirementReview>, .. }
```

`is_empty()` 要把 `requirement_reviews` 算进去。`collect` 在任何提前返回之前填好 `requirement_reviews`（他人在前，`text_changed` 比较两边 `trim()` 后的正文），拿到分组后再置 `new_changes`：`confirmed` 或 `reviewed` 里有 `commits` 之外的提交号。

- [ ] **Step 1: 写失败测试**（`todo_links.rs` 的 `mod tests`，仓库用现有测试的建法）

```rust
#[test]
fn requirement_reviews_flag_later_commits_and_edited_text() {
    // 复核记下提交 A;仓库又有 "todo #N" 提交 B,正文已改 → new_changes && text_changed
    // commits == [A, B] 且正文相同(仅多尾换行) → 两个都是 false
}
#[test]
fn requirement_reviews_show_without_a_repository() {
    // 非仓库目录 → requirement_reviews.len() == 1, new_changes == false, !links.is_empty()
}
#[test]
fn others_come_before_self_review() {}
```

- [ ] **Step 2: 运行确认失败**：`cargo test -p dozer-app --bin dozer requirement_reviews`
- [ ] **Step 3: 实现**；`todo_execution.rs` 的后台任务里与 `list_commit_reviews` 并列读取，失败按空处理。
- [ ] **Step 4: 运行确认通过**：`cargo test -p dozer-app -p dozer-panel-todo`
- [ ] **Step 5: 提交** `feat(todo): load requirement reviews into the task detail (todo #393)`

---

### Task 4: 详情页展示

**Files:**
- Modify: `crates/dozer-panel-todo/src/detail_web.rs`、`locales/{zh-CN,en}.json`
- Modify: `crates/dozer-panel-todo/web/todo-detail/src/{protocol.ts,main.ts,style.css,protocol.test.ts}`
- Build: `crates/dozer-panel-todo/assets/todo-detail/`

**Interfaces:**
- Consumes: Task 3 的 `links.requirement_reviews`。
- Produces（`protocol.ts`）：`interface RequirementBlock`（字段同上）；`verdictMark(v: 'met'|'unmet'|'unclear'): '✓'|'✗'|'?'`；`hasRelatedWork(links: DetailLinks): boolean`（原“关联”区是否有内容）。

文案（键 / zh-CN / en）：

| 键 | zh-CN | en |
|---|---|---|
| `detail.requirements.title` | 要求复核 | Requirement review |
| `detail.requirements.other` | 他人复核 | Reviewed by another agent |
| `detail.requirements.new_changes` | 复核后有新改动 | New commits since this review |
| `detail.requirements.text_changed` | 复核后任务内容改过 | Task text changed since this review |

自评沿用 `detail.links.self_review`。区块放在“关联”之前；只有复核、没有其他关联时不出现“关联”标题。每块抬头是“他人复核/自评 · agent · 时间”，要点行前缀 `✓ ✗ ?`，依据另起一行灰字。全部用 `textContent`。样式里做到用 `colors.green`（payload 没有就照 `red` 的做法追加），没做到用 `red`，看不出来用 `dim`。

- [ ] **Step 1: 写失败测试**

```ts
test('verdictMark covers the three verdicts', () => {
  assert.deepEqual(['met', 'unmet', 'unclear'].map(verdictMark), ['✓', '✗', '?']);
});
test('a review alone does not open the related-work block', () => { /* 其余全空 → false;有一个会话 → true */ });
test('requirement text is never set as HTML', () => {
  // 读 main.ts 源码,requirementBlock 函数体内不含 innerHTML
});
```

`detail_web.rs` 测试：带一份复核的 payload 里 `links.requirement_reviews[0].items[0].verdict == "unmet"`，`labels.requirementsTitle == "要求复核"`。

- [ ] **Step 2: 运行确认失败**：在 `web/todo-detail` 里 `npm test`；`cargo test -p dozer-panel-todo`
- [ ] **Step 3: 实现**，再 `npm run typecheck && npm run build`。
- [ ] **Step 4: 运行确认通过**：`npm test && npm run typecheck`、`cargo test`、`cargo test -p dozer-app --features cef-browser`、两组 `cargo clippy … --all-targets`、`cargo fmt --check`、`scripts/check-{host-deps,log-scope,i18n,shared-deps}.sh` → 全部通过。
- [ ] **Step 5: 提交**（含构建产物）`feat(todo): show requirement reviews in the task detail (todo #393)`

## 完成后

人工验收按 spec 第 7 节：需要重启 `dozerd`（新表、新请求），由用户决定时机。`dozer-panel-todo` 是共用面板，Digger 升版本时 `DetailLinks` 多了一个字段。
