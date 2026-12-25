# 任务备注字段 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** agent 的受阻原因和待验收说明单独存放,显示在任务详情正文上方。

**Architecture:** `todos` 表加可空列 `note`,写入与清除规则全部收在 `TodoStore`;协议只在 `TodoInfo` 上追加字段;详情网页在正文前渲染它。

**Tech Stack:** Rust(dozerd、dozer-model、dozer-mcp、dozer-panel-todo),TS(`web/todo-detail`)。

**Spec:** `docs/superpowers/specs/2026-12-25-todo-note-field-design.md`(已确认)

## Global Constraints

- 协议与库结构只追加;请求形状不变。
- 每条任务只保留最新一条 `note`;不再往正文末尾追加;历史追加内容不迁移。
- `blocked` 时 agent 的 `note` 去空白后必须非空,否则拒绝且任务不变。
- `note` 上限 10000 字符(与任务正文一致),超出拒绝。
- 列表卡片不显示 `note`;`list_todos` 返回它,`brief` 模式不带。
- 日志不记 `note` 内容。

## Review Focus

- `note` 只有空白或换行时设受阻:要被拒绝(Task 1)。
- 建议状态或已完成的任务带 `note` 改状态被拒时,旧 `note` 和状态都不能变(Task 1)。
- 用户在界面上把受阻任务改成别的状态,受阻原因不能残留(Task 1)。
- `note` 里的 HTML、脚本:按与正文相同的安全渲染处理(Task 3)。
- 新 `dozer-mcp` 连旧 dozerd:要报错提示重启,不能假装写成功(Task 2)。

---

### Task 1: 存储与写入规则

**Files:**
- Modify: `crates/dozer-model/src/todo.rs`、`crates/dozerd/src/todo.rs`(以及各处 `TodoInfo { .. }` 字面量)
- Test: `crates/dozerd/src/todo.rs` 内

**Interfaces — Produces:**

```rust
// TodoInfo 追加
#[serde(default, skip_serializing_if = "Option::is_none")]
pub note: Option<String>,
// set_status_with_note 签名不变,语义改为写 note 字段
```

写入规则(`actor` 为 `Some` 且不是 `"user"` 记作 agent):

| 写入 | `note` 结果 |
|---|---|
| agent → `Blocked` | 必填,写入 |
| agent → `Review` | 给了写入,没给清掉 |
| 任何人 → `InProgress` | 清掉 |
| 用户 → 任意状态 | 清掉 |
| `toggle`、`set_dispatch_session` | 清掉 |
| 改正文、计划日期、分类、排序、指派 | 不变 |

- [ ] **Step 1: 失败的测试**
  - `blocked_without_note_is_rejected_and_nothing_changes`(`None` 与 `"  \n"`,错误信息含「卡在哪里」)
  - `blocked_note_is_stored_and_text_is_untouched`
  - `review_without_note_clears_the_blocked_reason`
  - `in_progress_user_status_toggle_and_dispatch_clear_the_note`
  - `rejected_status_change_keeps_the_old_note`
  - `over_long_note_is_rejected`
  - `old_database_gets_the_note_column`
  - 现有的追加正文测试改为断言新行为。
- [ ] **Step 2:** `cargo test -p dozerd todo::` 失败。
- [ ] **Step 3: 实现。** 列迁移照现有 `created_by` 那一组;`TODO_COLUMNS` 末尾追加 `note`。校验与写入在同一次持锁内,拒绝时不产生任何改动。
- [ ] **Step 4:** `cargo test -p dozerd -p dozer-model` 通过。
- [ ] **Step 5: Commit** `feat(todo): store the agent note in its own field`

---

### Task 2: MCP 与指引

**Files:**
- Modify: `crates/dozer-mcp/src/server.rs`、`crates/dozer-panel-todo/src/capabilities.rs`、`crates/dozer-core/src/guidance.rs`
- Test: `crates/dozer-mcp/tests/todo_tools.rs`、`server.rs` 内、`tools_list_golden.json`

**Interfaces — Consumes:** `TodoInfo.note` 与上表规则。

- [ ] **Step 1: 失败的测试**
  - `blocked_without_note_returns_an_error`
  - `list_todos_returns_note_except_in_brief_mode`
  - `in_progress_with_note_says_it_was_not_saved`
  - `stale_daemon_is_reported`:返回的 `note` 与传入值不一致(仅 `review`/`blocked`)时报错,提示重启 dozerd。把判断抽成纯函数来测。
- [ ] **Step 2:** `cargo test -p dozer-mcp` 失败。
- [ ] **Step 3: 实现。** `todo_json` 加 `note`;`SetTodoStatusParams.note` 的说明改为「显示在任务详情顶部;受阻时必填(写卡在哪里),待验收时写做了什么」;更新 golden。`TODO_PLAYBOOK` 第 7 条里关于 note 的两句改为同样口径,并写明不要重复任务内容。
- [ ] **Step 4:** `cargo test -p dozer-mcp -p dozer-core -p dozerd` 通过。
- [ ] **Step 5: Commit** `feat(mcp): require a note when a task is blocked`

---

### Task 3: 详情页显示

**Files:**
- Modify: `crates/dozer-panel-todo/src/detail_web.rs`
- Modify: `crates/dozer-panel-todo/web/todo-detail/src/{protocol.ts,main.ts}` 及样式;构建产物一并提交
- Test: `detail_web.rs` 内、`web/todo-detail` 的 TS 测试

**Interfaces — Produces:** 详情载荷追加 `note: string | null`、`noteBlocked: boolean`;颜色表追加 `red`。

- [ ] **Step 1: 失败的测试**:`payload_carries_note_and_blocked_flag`;`payload_note_is_null_when_absent`;TS:渲染结果里脚本与事件属性被去掉(与正文同一套渲染)。
- [ ] **Step 2:** `cargo test -p dozer-panel-todo detail_web` 失败。
- [ ] **Step 3: 实现**
  - `note` 块放在正文之前、同一滚动区内,用 `renderMarkdown`,路径引用照常可点。
  - 受阻时背景为主题红加透明度,其他情况用现有卡片底色。
  - 双击 `note` 块不进入编辑;编辑器内容只有 `text`;查看文件时不显示。
- [ ] **Step 4:** 测试通过,`npm run build`,`cargo clippy --all-targets` 无新增警告。
- [ ] **Step 5: Commit** `feat(todo): show the note above the task text`

---

### Task 4: 实机验收

- [ ] **Step 1:** 默认与 `--features cef-browser` 两种配置各跑一次 `cargo test`。
- [ ] **Step 2:** 征得用户同意后重启 dozerd(会结束现有会话)。让 agent 依次:不带 note 设受阻(应被拒)→ 带 note 设受阻(详情顶部浅红块)→ 设进行中(块消失)→ 带 note 设待验收(顶部显示)→ 在界面改为完成(块消失)。全程正文不变。
