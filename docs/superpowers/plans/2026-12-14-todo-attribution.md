# Todo 记录来源 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** 待办记下"谁建的、谁最后改的",agent 经 MCP 能读到,用户在卡片上看得到 agent 动过哪些条目。

**Architecture:** `todos` 表追加两个可空列;写请求追加可选 `actor`,由写入方声明(GUI 声明 `user`,dozer-mcp 声明 agent 标签或 `external`);dozerd 只存不猜。列表/应答经 `TodoInfo` 带出,卡片只在非 `user` 时显示。

**Tech Stack:** Rust(rusqlite、serde)、Preact(`dozer-panel-todo/web/todo-content`)。

**Spec:** `docs/superpowers/specs/2026-12-11-panel-capability-mcp-design.md` §7.6(第 3 条,P2 推迟项)。

**Branch:** 从 `main` 开 `feat/todo-attribution`,审阅后再合并,不要直接在 `main` 上做。

## 相对 spec 的决定(需确认)

1. spec 只提 `created_by`,本计划**同时加 `updated_by`**。用户关心的是"agent 改没改过我的待办",只记创建者答不了。与 Memory 一致。
2. `updated_by` 只在**文字或状态**变化时写(`edit_text` / `toggle` / `set_status`)。排序、计划日期、分类、指派是整理动作,不写。
3. **请求里没带 `actor` 时记 `NULL`(未知),不默认成 `user`。** 旧版 dozer-mcp 不带该字段,默认成 `user` 会把 agent 的改动算到人头上。代价:未知来源的改动会把 `updated_by` 清成 `NULL`。
4. 卡片**只在创建者或最后修改者是 agent / `external` 时**显示一行小字;人自己的条目界面不变。

## Global Constraints

- 线上形状只追加:新字段一律 `#[serde(default, skip_serializing_if = "Option::is_none")]`;`crates/dozer-core/tests/model_golden.rs` 里现有 JSON 期望值不改。
- `actor` 取值:`"user"`、`AgentKind::label()`、`"external"`;缺省即未知。
- 现有公开签名不改:`Client::{add_todo,toggle_todo,edit_todo_text,set_todo_status}` 与 `TodoService` trait 保持原样。
- `tests/fixtures/tools_list_golden.json` 不改(工具名、描述、schema 都不变,只有返回值多字段)。
- `dozer-mcp` 不引入 `tracing`;`dozerd` 日志走 `dozer_core::log_*!`。
- 文案走 `crates/dozer-panel-todo/locales/{en,zh-CN}.json`,两份同时加。

## Review Focus

- 老库打开:缺两列时补齐,旧行读出为 `None`,不报错。
- 旧客户端(不带 `actor`)对新 daemon:写成功,记 `NULL`。
- 新客户端对旧 daemon:多出的 `actor` 被忽略,写成功。
- agent 会话种类未知(`shell`):照记 `shell`,界面显示它,不当成人。
- 排序/改期后 `updated_by` 保持原值。

---

### Task 1: 模型与存储

**Files:**
- Modify: `crates/dozer-model/src/todo.rs`(`TodoInfo`)
- Modify: `crates/dozerd/src/todo.rs`(建表、迁移、`TODO_COLUMNS`、`row_to_todo`、写方法、测试)
- Modify(补字段 `None`): `TodoInfo {` 字面量处——`dozer-core/src/protocol.rs`、`dozer-core/tests/model_golden.rs`、`dozer-app/src/{service_fakes.rs,extensions/todo/mod.rs}`、`dozer-panel-todo/src/{lib.rs,protocol.rs,update.rs}`

**Interfaces:**
- Produces: `TodoInfo.created_by: Option<String>`、`TodoInfo.updated_by: Option<String>`
- Produces(`TodoStore`,`actor: Option<&str>`):
  `add(project_id, text, actor)`、`toggle(id, done, actor)`、`set_status(id, status, actor)`、`edit_text(id, text, actor)`

- [x] **Step 1: 写失败的测试**(`todo.rs` 的 `mod tests`)

```rust
#[test]
fn add_records_the_writer_and_both_fields_start_equal() {
    let (_dir, store) = temp_store();
    let todo = store.add(1, "a", Some("claude")).unwrap();
    assert_eq!(todo.created_by.as_deref(), Some("claude"));
    assert_eq!(todo.updated_by.as_deref(), Some("claude"));
}

#[test]
fn text_and_state_changes_move_updated_by_only() {
    let (_dir, store) = temp_store();
    let id = store.add(1, "a", Some("user")).unwrap().id;
    let t = store.edit_text(id, "b", Some("claude")).unwrap();
    assert_eq!((t.created_by.as_deref(), t.updated_by.as_deref()), (Some("user"), Some("claude")));
    let t = store.toggle(id, true, Some("codex")).unwrap();
    assert_eq!(t.updated_by.as_deref(), Some("codex"));
    let t = store.set_status(id, TodoStoredStatus::Todo, None).unwrap();
    assert_eq!(t.updated_by, None, "unknown writer must not keep the previous name");
    assert_eq!(t.created_by.as_deref(), Some("user"));
}

#[test]
fn organising_a_task_does_not_move_updated_by() {
    let (_dir, store) = temp_store();
    let id = store.add(1, "a", Some("claude")).unwrap().id;
    store.set_plan_date(id, Some("01-02")).unwrap();
    store.assign_agent(id, Some(AgentKind::Claude)).unwrap();
    let t = store.set_category(id, None).unwrap();
    assert_eq!(t.updated_by.as_deref(), Some("claude"));
}

#[test]
fn a_database_from_before_attribution_opens_and_reads_unknown() {
    // 手工建不带两列的旧表并插一行,再用 TodoStore::new 打开。
    // 断言:list 返回该行,created_by == None 且 updated_by == None。
}
```

`temp_store()` 用文件里现有测试的建库写法;没有这个辅助函数就照它们的三行写。最后一条按注释写完整。

- [x] **Step 2: 跑测试确认失败** — `cargo test -p dozerd --lib todo::` → 编译错误(字段/参数不存在)。
- [x] **Step 3: 实现** — 两列 `TEXT` 可空;迁移照 `assigned_agent` 那段的 `pragma_table_info` 写法;`add` 把 `actor` 同时写两列;其余三个方法 `SET updated_by = ?`。
- [x] **Step 4: 跑测试** — `cargo test -p dozerd --lib todo::` 与 `cargo test -p dozer-core` 全过。本任务里 daemon 的调用点先传 `None`,保证能编译。
- [x] **Step 5: Commit** — `feat(todo): record who created and last changed a task`

### Task 2: 线上请求与写入方

**Files:**
- Modify: `crates/dozer-core/src/protocol.rs`(`AddTodo` / `ToggleTodo` / `EditTodoText` / `SetTodoStatus` 加 `actor`)
- Modify: `crates/dozer-client/src/lib.rs`、`crates/dozer-client/src/services.rs`
- Modify: `crates/dozerd/src/server_handlers.rs`
- Test: `crates/dozer-core/src/protocol.rs`、`crates/dozerd/tests/todo_attribution.rs`(新)

**Interfaces:**
- Consumes: Task 1 的存储签名。
- Produces: `Client::{add_todo_as,toggle_todo_as,edit_todo_text_as,set_todo_status_as}`,各比原方法多最后一个参数 `actor: &str`。

- [x] **Step 1: 写失败的测试**

```rust
// protocol.rs
#[test]
fn todo_writes_without_an_actor_keep_their_old_wire_shape() {
    let req = Request::ToggleTodo { id: 1, done: true, actor: None };
    let line = encode_line(&req);
    assert!(!line.contains("actor"), "{line}");
    assert_eq!(decode_line::<Request>(&line).unwrap(), req);
}
```

```rust
// tests/todo_attribution.rs —— 起进程内 daemon,照 agent_context_requests.rs 的
// start_daemon(含"轮询到能连上"的等待)。
// 1. client.add_todo(pid, "x")           → created_by == None
// 2. client.add_todo_as(pid, "y", "claude") → created_by == Some("claude")
// 3. client.edit_todo_text_as(id2, "z", "user") → created_by 仍 claude,updated_by == user
// 4. TodoService::add_todo(&client, pid, "w".into()) → 该条 created_by == Some("user")
```

群聊转待办:在 `crates/dozerd/tests/group_chat_requests.rs` 现有的推送待办用例里追加断言 `todo.created_by.as_deref() == Some("user")`(只有人能触发,见 CLAUDE.md 群聊条款)。

- [x] **Step 2: 确认失败** — `cargo test -p dozer-core todo_writes` → 编译错误。
- [x] **Step 3: 实现** — 四个变体加字段;`Client` 原方法传 `None` 并与 `_as` 版共用一个私有实现;`TodoService for Client` 的四个写方法改调 `_as(..., "user")`;handler 透传 `actor.as_deref()`;群聊 handler 传 `Some("user")`。
- [x] **Step 4: 跑测试** — `cargo test -p dozer-core -p dozer-client -p dozerd` 全过。
- [x] **Step 5: Commit** — `feat(todo): carry the writer on todo requests`

### Task 3: dozer-mcp

**Files:**
- Modify: `crates/dozer-mcp/src/server.rs`(`add_todo` / `toggle_todo` / `edit_todo_text` / `list_todos`)
- Test: `crates/dozer-mcp/tests/todo_tools.rs`、`crates/dozer-mcp/tests/daemon_profile.rs`

**Interfaces:**
- Consumes: `resolve_project_and_actor()`(已有,Memory 在用)、Task 2 的 `_as` 方法。
- Produces: 四个工具返回的每条待办带 `created_by`、`updated_by`(未知为 `null`)。

- [x] **Step 1: 写失败的测试** — `todo_tools.rs`:用现有的会话夹具(Claude)`add_todo`,断言返回与 `list_todos` 里 `created_by == "claude"`;再 `edit_todo_text` 一条由 `client.add_todo_as(.., "user")` 建的,断言 `created_by == "user"`、`updated_by == "claude"`。`daemon_profile.rs`:无会话环境下 `add_todo` → `created_by == "external"`。
- [x] **Step 2: 确认失败** — `cargo test -p dozer-mcp --test todo_tools`。
- [x] **Step 3: 实现** — 三个写处理器取 `actor` 后调 `_as`;`toggle`/`edit` 仍先 `require_own_todo`。四处 `json!` 用同一个 `fn todo_json(&TodoInfo) -> serde_json::Value`(字段 `id`/`text`/`done`/`created_by`/`updated_by`)。
- [x] **Step 4: 跑测试** — `cargo test -p dozer-mcp` 全过,`git status` 里 `tests/fixtures/` 无改动。
- [x] **Step 5: Commit** — `feat(mcp): say which agent wrote a todo`

### Task 4: 卡片显示、文档、验收

**Files:**
- Modify: `crates/dozer-panel-todo/src/protocol.rs`(`TodoCardVm`、`build_payload`)
- Modify: `crates/dozer-panel-todo/web/todo-content/src/{types.ts,fixtures.ts,components/TodoCard.tsx,styles.css}`,新建 `attribution.ts` + `attribution.test.ts`
- Modify: `crates/dozer-panel-todo/locales/{en,zh-CN}.json`、构建产物(`npm run build` 写出的 assets)
- Modify: `docs/user_guide/mcp.md`、`docs/releases/unreleased.md`、spec §7.6

**Interfaces:**
- Consumes: `TodoInfo.{created_by,updated_by}`。
- Produces: `TodoCardVm.{created_by,updated_by}: Option<String>`;`attribution(created: string|null, updated: string|null): { kind: 'created'|'edited', actor: string } | null`。

- [x] **Step 1: 写失败的测试**(`attribution.test.ts`)

```ts
test('a person writing shows nothing', () => {
  assert.equal(attribution('user', 'user'), null);
  assert.equal(attribution(null, null), null);
});
test('an agent edit wins over who created it', () => {
  assert.deepEqual(attribution('user', 'claude'), { kind: 'edited', actor: 'claude' });
  assert.deepEqual(attribution('claude', 'codex'), { kind: 'edited', actor: 'codex' });
});
test('an agent creation stays visible after a person edits it', () => {
  assert.deepEqual(attribution('claude', 'user'), { kind: 'created', actor: 'claude' });
  assert.deepEqual(attribution('external', 'external'), { kind: 'created', actor: 'external' });
});
```

`protocol.rs` 加一条:`build_payload` 把两个字段原样带进 `TodoCardVm`。

- [x] **Step 2: 确认失败** — `npm test`(在 `web/todo-content`)。
- [x] **Step 3: 实现** — 卡片在 `card-top` 之后、`showDetail` 区附近显示一行弱色小字,类名 `attribution`。文案键:
  `card.created_by` = `Added by {actor}` / `{actor} 添加`;
  `card.edited_by` = `Changed by {actor}` / `{actor} 修改`;
  `card.actor_external` = `an outside agent` / `外部 agent`(`actor === 'external'` 时代入,其余直接用标签)。
- [x] **Step 4: 构建并验证** — `npm ci && npm test && npm run typecheck && npm run build`;提交产物后 `git status` 干净。
- [x] **Step 5: 全量门禁** — `cargo test --workspace`、`cargo test -p dozer-app --features cef-browser`、两配置 clippy、`cargo fmt --check`、`scripts/check-{mcp-deps,host-deps,log-scope,i18n,shared-deps}.sh`(shared-deps 带 `--offline`)、`python3 scripts/audit/check_panel_boundary.py`。
- [x] **Step 6: 文档** — 用户手册 Todo 工具段说明两个字段与取值;`unreleased.md` 写明:`TodoInfo` 多两个字段(**用结构体字面量构造它的消费方要补 `created_by: None, updated_by: None`,Digger 有两处**)、写请求多可选 `actor`、升级后要重启 `dozerd`;spec §7.6 第 3 条改为已实现。
- [x] **Step 7: 真实验收** — 隔离 `HOME` / `DOZER_STATE_DIR` 起应用:GUI 里建一条(无小字);MCP `add_todo` 一条(显示"添加");MCP `edit_todo_text` 改 GUI 那条(显示"修改");重启应用后三者仍在。结果记进本计划。
- [x] **Step 8: Commit** — `feat(todo): show which tasks an agent added or changed`

---

## 验收记录(2026-12-14)

- **自动化门禁全部通过**:`cargo test --workspace`、`cargo test -p dozer-app --features cef-browser`(1272 个)、两种配置的 `cargo clippy --all-targets`、`cargo fmt --all --check`、`scripts/check-{mcp-deps,host-deps,log-scope,i18n}.sh`、`scripts/check-shared-deps.sh --offline`、`python3 scripts/audit/check_panel_boundary.py`。
- **前端**:`npm test`(63 + 9 个渲染冒烟)、`npm run typecheck`、`npm run build` 全过;`attribution.test.ts` 钉住显示规则,`protocol::payload_carries_attribution_verbatim` 钉住两个字段原样进卡片视图。
- **真实进程验收**:用隔离的 `HOME`/`DOZER_STATE_DIR` 启动 `target/debug/dozer`(0.5.401)与它拉起的 dozerd,经真实 UDS 协议写入:人建的条目 `created_by/updated_by = user`;外部 agent 建的条目 `= external`;人建的条目被 `claude` 修改后 `created_by = user, updated_by = claude`。杀掉并重新启动应用后,两条归属原样保留,旧库启动时自动补列。
- **MCP 路径**:`dozer-mcp/tests/todo_tools.rs` 覆盖会话内 `created_by = claude`、人建的条目被 agent 改后两个字段的取值;`daemon_profile.rs` 覆盖无会话 `add_todo` → `external`;群聊转待办追加 `created_by = user` 断言。
- **未做**:本机终端没有屏幕录制/辅助功能权限,无法截图或驱动 GUI 点击,因此"卡片小字长什么样"没有做人工视觉核对,由 `attribution.test.ts`(三种显示规则)与 `TodoCard` 渲染冒烟覆盖。其余(GUI 写入走 `TodoService` → `actor = "user"`、MCP/外部写入、重启保留)均已用真实进程验证。
