# 对话详情显示关联任务 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 对话详情在会话总结下方列出这次对话做过的任务,点击打开任务详情。

**Architecture:** 打开对话详情时,面板经宿主注入的数据源读任务与项目工作时段,在面板内现算(不落库、不改协议、不改 `dozerd`),结果放进已有的 `dozer://review-trace/data.json` 快照,由网页渲染;点击经 review-trace IPC 回到宿主,走 Git Log 已在用的 `todo_detail_open_by_id`。

**Tech Stack:** Rust(dozer-panel-conversations、dozer-app)、Preact + TypeScript(`web/review-trace`)。

**Spec:** Todo #426;关联数据的定义见 `docs/superpowers/specs/2026-12-25-task-commit-session-link-design.md` §4.1。

## Global Constraints

- 只列任务,不直接列提交(提交进任务详情看)。
- 没有关联任务时整块不显示。
- 一条任务算“这次对话做过”:有一段工作时段的 `conversation_id` 等于本对话,**或**本对话总结的 `task_id` 指向它(会话列表已用后者显示“关联任务”,两处不能说法不一)。
- 不改 `dozerd`、协议与存储;不改任务状态。
- 只在打开详情时读一次;状态变化重新打开才更新(与任务详情弹窗一致)。
- `dozer-panel-conversations` 是 Digger 也在用的共享面板(钉 tag)。新增能力必须可缺省:数据源为 `None` 时行为与现在完全一样。Digger 下次换 tag 时要补一个 `UpdateCtx` 字段和两个新枚举分支,本计划不改 Digger。
- 文案进 `crates/dozer-app/locales/panels/agent/{en,zh-CN}.json`(网页用的是这一份)。
- 网页改动后 `npm run build`,产物 `crates/dozer-panel-conversations/assets/review-trace/*` 一起提交。
- 提交说明带 `todo #426`。

## Review Focus

1. 对话没做过任何任务 → 页面与现在一模一样,不出现空标题(Task 1、3)。
2. 时段指向的任务已删除 → 跳过,不报错(Task 1)。
3. 结果回来前已切到另一个对话 → 旧结果丢弃,不串到新对话(Task 2)。
4. 任务数据比回合正文先到 → 第一次渲染就带上,不丢(Task 2)。
5. 读取失败或旧 `dozerd` → 详情照常打开,只是没有这一块(Task 2)。

已知查不到、不处理:`dozerd` 重启前没解析出对话 id 的时段(`conversation_id` 为空)。

---

### Task 1: 现算关联任务

**Files:**
- Create: `crates/dozer-panel-conversations/src/linked.rs`(`lib.rs` 里以 `#[cfg(feature = "ui")] pub mod linked;` 挂载)

**Interfaces:**
- Consumes: `dozer_model::{TodoInfo, ProjectWorkInterval, TodoWorkState}`、`dozer_model::links::task_title`
- Produces:
  - `#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)] pub struct LinkedTodo { pub todo_id: i64, pub title: String, pub state: LinkedTodoState }`
  - `#[serde(rename_all = "snake_case")] pub enum LinkedTodoState { Pending, Suggested, InProgress, Blocked, Review, Done }`
  - `pub fn linked_todos(conversation_id: &str, summary_task_id: Option<i64>, todos: &[TodoInfo], intervals: &[ProjectWorkInterval]) -> Vec<LinkedTodo>`

- [ ] **Step 1: 写失败测试**(`linked.rs` 的 `mod tests`;`todo(id, extra)` 与 `interval(todo_id, cid, started_ms)` 两个本地辅助,`todo` 用 `serde_json` 构造,写法照 `crates/dozer-app/src/app/task_badges.rs` 的测试)

```rust
#[test]
fn lists_tasks_worked_in_this_conversation_oldest_first() {
    let todos = [todo(1, json!({})), todo(2, json!({})), todo(3, json!({}))];
    let intervals = [
        interval(2, Some("c1"), 100),
        interval(1, Some("c1"), 200),
        interval(2, Some("c1"), 300), // 同一任务多段只列一次
        interval(3, Some("other"), 50),
        interval(3, None, 60),
    ];
    let ids: Vec<i64> = linked_todos("c1", None, &todos, &intervals).iter().map(|t| t.todo_id).collect();
    assert_eq!(ids, [2, 1]);
}

#[test]
fn includes_the_task_named_by_the_summary_once() {
    let todos = [todo(1, json!({})), todo(2, json!({}))];
    let intervals = [interval(1, Some("c1"), 100)];
    let ids = |task| linked_todos("c1", task, &todos, &intervals).iter().map(|t| t.todo_id).collect::<Vec<_>>();
    assert_eq!(ids(Some(2)), [1, 2]); // 只来自总结的排在后面
    assert_eq!(ids(Some(1)), [1]);
}

#[test]
fn skips_deleted_tasks_and_is_empty_without_links() {
    let todos = [todo(1, json!({}))];
    assert!(linked_todos("c1", Some(9), &todos, &[interval(8, Some("c1"), 1)]).is_empty());
    assert!(linked_todos("c1", None, &todos, &[]).is_empty());
}

#[test]
fn title_and_state_follow_the_task() {
    let todos = [
        todo(1, json!({"text": "**修一个问题**\n细节", "work_state": "review"})),
        todo(2, json!({"done": true, "work_state": "review"})),
        todo(3, json!({"paused": true})),
    ];
    let intervals = [interval(1, Some("c1"), 1), interval(2, Some("c1"), 2), interval(3, Some("c1"), 3)];
    let got = linked_todos("c1", None, &todos, &intervals);
    assert_eq!(got[0].title, "修一个问题");
    assert_eq!(got.iter().map(|t| t.state).collect::<Vec<_>>(),
        [LinkedTodoState::Review, LinkedTodoState::Done, LinkedTodoState::Suggested]);
}
```

- [ ] **Step 2: 确认失败** — `cargo test -p dozer-panel-conversations linked` → 编译失败,`linked_todos` 未定义。
- [ ] **Step 3: 实现** 上面三个定义。状态优先级与 `task_badges.rs::task_state` 相同:`done` → `paused`(建议) → `work_state` → 待办。
- [ ] **Step 4: 确认通过** — 同一命令 → 4 passed。
- [ ] **Step 5: 提交** — `feat(conversations): derive the tasks a conversation worked on (todo #426)`

### Task 2: 打开详情时读取并写进快照

**Files:**
- Modify: `crates/dozer-panel-conversations/src/{adapter.rs,state.rs,update.rs,snapshot.rs,review.rs,fakes.rs,task3_tests.rs}`
- Modify: `crates/dozer-app/src/host_adapters/conversations_panel.rs`(只为编译:`todos: None`,Task 4 换成真实实现)

**Interfaces:**
- Consumes: Task 1 的 `LinkedTodo`、`linked_todos`
- Produces:
  - `adapter.rs`:`pub trait ConversationTodoSource: Send + Sync { fn todos_and_intervals(&self, project_id: i64) -> dozer_services::BoxFuture<'_, Result<(Vec<TodoInfo>, Vec<ProjectWorkInterval>), ServiceError>>; }`
  - `UpdateCtx` 新字段 `pub todos: Option<Arc<dyn ConversationTodoSource>>`
  - `Message::LinkedTodosLoaded { source: ReviewSource, todos: Vec<LinkedTodo> }`
  - `WorkspaceState::detail_linked: Vec<LinkedTodo>`(`pub(crate)`)
  - `ReviewSnapshot` 新字段 `pub linked_todos: &'a [LinkedTodo]`,`#[serde(skip_serializing_if = "<[_]>::is_empty")]`(黄金快照因此不变)

- [ ] **Step 1: 写失败测试**(`task3_tests.rs`;`fakes.rs` 加 `FakeTodoSource { result: Result<(Vec<TodoInfo>, Vec<ProjectWorkInterval>), ServiceError> }`)。按该文件已有的"发消息、收 `emit`、再喂回 `update`"写法,覆盖:
  - `opening_a_conversation_puts_its_tasks_in_the_snapshot`:`SessionOpen` 后依次喂回两个异步结果,快照 JSON 的 `linked_todos == [{"todo_id":1,"title":"任务1","state":"in_progress"}]`。
  - `tasks_arriving_before_the_turns_are_not_lost`:先喂 `LinkedTodosLoaded` 再喂 `ReviewLoaded`,第一次写出的快照就带 `linked_todos`。
  - `tasks_arriving_after_the_page_refresh_it`:顺序相反,`take_review_refresh()` 为 `true` 且快照带 `linked_todos`。
  - `a_late_result_for_another_conversation_is_ignored`:打开 `c2` 后喂 `c1` 的结果,快照没有 `linked_todos`。
  - `switching_conversations_drops_the_previous_tasks`:`c1` 有任务,再开 `c2`,`c2` 的快照没有 `linked_todos`。
  - `a_failing_source_leaves_the_detail_usable`:数据源返回 `Err` → 快照正常、无 `linked_todos`、`take_outbox()` 为空。
  - `without_a_source_nothing_is_requested`:`todos: None` 时 `SessionOpen` 只发出 `ReviewLoaded`。
- [ ] **Step 2: 确认失败** — `cargo test -p dozer-panel-conversations` → 编译失败,缺少上述类型。
- [ ] **Step 3: 实现**
  - `SessionOpen`:清空 `detail_linked`;当 `ctx.caps.linked_todos` 且有数据源时,`requests.begin(Some(project_id), "linked")` 包住 `emit`,异步读取后调 `linked_todos(cid, row.task_id, ..)`;`Err` 记一条 `log::warn` 并按空列表处理。
  - `LinkedTodosLoaded`:`source` 不是当前详情就丢弃;存入 `detail_linked`;仅当 `rv.nonce != 0`(页面已有数据)且列表非空时 `publish_review`。
  - `write_review_snapshot` 带上 `linked_todos: &ws_state.detail_linked`;`review.rs` 黄金测试的结构体字面量加 `linked_todos: &[]`。
- [ ] **Step 4: 确认通过** — `cargo test -p dozer-panel-conversations` 全过;`cargo build -p dozer-app` 成功。
- [ ] **Step 5: 提交** — `feat(conversations): load linked tasks into the conversation detail (todo #426)`

### Task 3: 网页上的关联任务区

**Files:**
- Create: `crates/dozer-panel-conversations/web/review-trace/src/components/LinkedTasks.ts`(用 `h` 写,不用 JSX,`node --test` 才能直接加载,同 `markdown.ts`)
- Create: `crates/dozer-panel-conversations/web/review-trace/src/linkedTasks.test.ts`
- Modify: 同目录 `types.ts`、`main.tsx`、`styles.css`
- Modify: `crates/dozer-app/locales/panels/agent/en.json`、`zh-CN.json`
- Rebuild: `crates/dozer-panel-conversations/assets/review-trace/`

**Interfaces:**
- Consumes: Task 2 快照字段 `linked_todos`
- Produces:
  - `types.ts`:`interface LinkedTodo { todo_id: number; title: string; state: 'pending'|'suggested'|'in_progress'|'blocked'|'review'|'done' }`,`TraceData.linked_todos?: LinkedTodo[]`
  - 点击发出 `{"protocol_version":1,"payload":{"kind":"open_todo","todo_id":<id>}}`
  - 文案键:`trace.linked_todos`(关联任务 / Related tasks)、`trace.todo_state_pending`(待办 / To do)、`..._suggested`(建议 / Suggested)、`..._in_progress`(进行中 / In progress)、`..._blocked`(受阻 / Blocked)、`..._review`(待验收 / In review)、`..._done`(已完成 / Done)

- [ ] **Step 1: 写失败测试**(`linkedTasks.test.ts`,用 `preact-render-to-string`)

```ts
test('renders nothing without linked tasks', () => {
  assert.equal(render(h(LinkedTasks, { todos: undefined })), '');
  assert.equal(render(h(LinkedTasks, { todos: [] })), '');
});

test('lists number, title and state, escaping the title', () => {
  const html = render(h(LinkedTasks, {
    todos: [{ todo_id: 7, title: '<img src=x>', state: 'review' }],
  }));
  assert.match(html, /Related tasks/);
  assert.match(html, /#7/);
  assert.match(html, /&lt;img src=x>/);
  assert.match(html, /In review/);
  assert.doesNotMatch(html, /<img/);
});
```

- [ ] **Step 2: 确认失败** — 在 `web/review-trace` 跑 `npm ci`(缺依赖时)和 `npm test` → 找不到 `LinkedTasks`。
- [ ] **Step 3: 实现** `export function LinkedTasks({ todos }: { todos?: LinkedTodo[] })`:`section.linked-tasks`,标题加每条一个 `button`(`#id`、标题、右侧状态);`main.tsx` 里放在 `<Summary>` 之后、回合列表之前。样式沿用 `.summary` 的分隔线与 `--dim`/`--cream`,标题单行省略。
- [ ] **Step 4: 确认通过** — `npm test && npm run typecheck && npm run build` 全部退出 0;`scripts/check-i18n.sh` 退出 0。
- [ ] **Step 5: 提交**(含构建产物) — `feat(conversations): show related tasks under the summary (todo #426)`

### Task 4: 宿主接线与点击跳转

**Files:**
- Modify: `crates/dozer-panel-conversations/src/{assets.rs,adapter.rs,update.rs,task3_tests.rs}`
- Modify: `crates/dozer-app/src/host_adapters/conversations_panel.rs`、`crates/dozer-app/src/app/update/preview_webview_events.rs`
- Create: `docs/superpowers/specs/2026-12-27-conversation-linked-todos-acceptance.md`

**Interfaces:**
- Consumes: Task 2 的 `ConversationTodoSource`、`detail_linked`;Task 3 的 `open_todo` 消息
- Produces: `ReviewTraceEvent::OpenTodo { todo_id: i64 }`、`Message::OpenLinkedTodo(i64)`、`ConversationsRequest::OpenTodo(i64)`

- [ ] **Step 1: 写失败测试**
  - `assets.rs`:`{"protocol_version":1,"payload":{"kind":"open_todo","todo_id":7}}` 解析为 `ReviewTraceEvent::OpenTodo { todo_id: 7 }`;缺 `todo_id` 报 `ProtocolError::UnknownPayload`。
  - `task3_tests.rs`:`opening_a_listed_task_asks_the_host`——列表里有 1 时 `OpenLinkedTodo(1)` 产生 `[ConversationsRequest::OpenTodo(1)]`;`OpenLinkedTodo(99)` 不产生请求。
- [ ] **Step 2: 确认失败** — `cargo test -p dozer-panel-conversations` → 编译失败。
- [ ] **Step 3: 实现**
  - 面板:只接受 `detail_linked` 里有的 id。
  - `conversations_panel.rs`:用 `services.todo` 实现 `ConversationTodoSource`(`list_todos` 出错则整体出错;`list_project_work_intervals` 出错按空,旧 `dozerd` 下仍能显示总结指向的任务),`update_ctx` 里填入;`drain_conversations_requests` 里 `OpenTodo(id) => self.todo_detail_open_by_id(id)`。
  - `preview_webview_events.rs`:`OpenTodo { todo_id } => conversations::Message::OpenLinkedTodo(todo_id)`。
- [ ] **Step 4: 写验收清单**:做过任务的对话看到关联区且位置在总结下方;点击打开对应任务详情;没做过任务的对话没有这一块;任务改状态后重开详情状态更新;恢复过的对话仍能看到。前提:只需装新版并重启界面,不必重启 `dozerd`。
- [ ] **Step 5: 全量验证** — `cargo test`、`cargo test -p dozer-app --features cef-browser`、`cargo clippy --all-targets`、`cargo clippy -p dozer-app --features cef-browser --all-targets`、`cargo fmt --check`、`scripts/check-log-scope.sh`、`scripts/check-shared-deps.sh --rev HEAD` 全部退出 0(最后一条若因未提交而比较旧树,提交后再跑)。
- [ ] **Step 6: 提交** — `feat(conversations): open a linked task from the conversation detail (todo #426)`
