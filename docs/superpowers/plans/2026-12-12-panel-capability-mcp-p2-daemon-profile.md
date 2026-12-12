# 面板能力 MCP · P2：`daemon` profile 与外部 agent 归属 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让没有在 Dozer 里拉起的外部 agent 通过 `dozer-mcp serve --profile daemon` 操作 Dozer 的待办与项目记忆:没有会话环境变量也能按工作目录落到正确项目,写入标明来源是外部 agent,dozerd 没运行时给出明确提示。

**Architecture:** 在 P1 的注册表与 `McpProfile` 上加第三个 profile `Daemon`(= L1 + L2)。L1 的两个文件工具沿用 P1 的进程内实现;L2 工具仍走现有 dozerd 接口,只改"归属怎么解析"——没有会话环境时,`scope.rs` 新增纯函数 `resolve_external`,只按工作目录判项目,不借用任何会话。`Scope` 增加 `channel` 字段区分来源,记忆的 `updated_by` 在外部渠道写 `"external"`。

**Tech Stack:** Rust、rmcp 3.8.0(沿用 P1 的 `ToolRouter` 增删路由)、dozerd 集成测试(沿用 `tests/project_by_cwd.rs` 的 `start_daemon`)。

**Spec:** `docs/superpowers/specs/2026-12-11-panel-capability-mcp-design.md` §7.5(三层与 profile)、§7.6(L2 写入归属)、§10 O9(dozerd 未运行)。前置:P1 已合并(`main` @ `13ab722a`),计划见 `docs/superpowers/plans/2026-12-11-panel-capability-mcp-p1-registry-and-helper.md`。

**分支要求:** 在独立分支 `feat/capability-p2` 上开发(从 `main` 切出),完成后审阅再合并;不要直接提交到 `main`。

## 与 spec 的有意偏离(执行前先确认)

1. **Todo 的 `created_by` 不在 P2。** spec §7.6 第 3 条要给 `todos` 表加列并在线上形状里带出来,这要改 `dozer-core` 的 `Request::AddTodo`(或新增变体)与 `dozer-model` 的 `TodoInfo`(公开字段,Digger 若有结构体字面量或穷尽匹配会编译失败)。这属于对外公开类型的变更,需要先在 `../digger` 里核对调用点,单独成 P2b。P2 里外部 agent 写的待办仍与内部写的一样不记来源。
2. **`Scope` 的外部渠道只在"完全没有环境会话"时成立。** spec §7.6 第 1 条写的是"仅靠工作目录推出项目就算 external"。但 opencode 常驻服务的场景(环境变量是别的项目的会话、窗口开在另一个项目)已经在 0.5.391 靠"同 cwd 取最新存活会话"归属,`tests/project_by_cwd.rs` 与 `scope.rs` 里的既有测试钉着它。那条路径**保持不变**,渠道标为 `Integrated`。只有进程里根本没有 `DOZER_SESSION_ID` 的才是 `External`。
3. **`daemon` 里的 `apply_precise_edit` 不上报编辑历史。** spec O8 写"连着 dozerd 时可选上报"。P2 里 `daemon` 的两个 L1 工具与 `helper` 完全相同(进程内、`history_id: null`)。上报需要新增线上请求,放到后面单独评估。

## Global Constraints

- **对外行为不变:** `tests/fixtures/*` 一个字节都不改;`full` 的工具集合、schema、缺会话报错文案不变;`McpFeatures` 公开 API 与 `run_main` 签名不变。
- **`dozer-core` 的 `Request`/`Reply` 不动**(本期没有新增线上请求)。
- **`dozer-mcp` 不引入 `tracing`**,诊断用 `dozer_core::plain_*!`。
- 依赖闭包:`dozer-mcp` 不新增依赖;`scripts/check-host-deps.sh` 与 `scripts/check-log-scope.sh` 必须通过。
- 不使用 `git stash`;提交前看 staged 全貌。
- 各 profile 的工具集合(全部来自注册表的 `layer_of` 与 `requires_session`,不另维护名单):
  - `helper`:L1(2 个,P1 已有)
  - `daemon`:L1 + L2,其中 `requires_session` 的工具在**没有会话环境变量**时不列出(现为 `submit_session_summary`)。无会话时 9 个(L1 的 2 个 + 记忆 3 个 + 待办 4 个):`locate_in_file`、`apply_precise_edit`、`write_memory`、`list_memories`、`get_memory`、`list_todos`、`add_todo`、`toggle_todo`、`edit_todo_text`;有会话时再加 `submit_session_summary`,共 10 个。测试里的集合从注册表算,这个数字只用来让人一眼核对。
  - `full`:全部 41 个(不变)
- 外部渠道写记忆的 `actor` 字面量是 `"external"`(`WriteMemory.actor` 本来就是自由字符串,不改线上形状)。
- dozerd 不可达时的错误文案以 `dozerd 未运行` 开头(O9,不自动拉起)。

## Review Focus

按"最可能咬到真实用户"排序,每条都在对应任务里有一个钉住它的测试:

1. **没有会话变量、工作目录不在任何已登记项目里:** 期望明确报错并点出工作目录,不能落到"第一个项目"或随便一个项目(Task 1)。
2. **外部 agent 与某个 Dozer 终端会话工作目录相同:** 期望**不**被算成那个会话,`agent` 不借用该会话的种类,记忆标 `external`(Task 1、Task 4)。
3. **dozerd 没运行:** `tools/list` 仍要成功列出工具(不能因连不上而启动失败),调用 L2 工具时才报 `dozerd 未运行`,且不自动拉起(Task 3)。
4. **环境里带着一个已失效/别的项目的 `DOZER_SESSION_ID`:** `daemon` 要走与 `full` 相同的解析(既有 opencode 修复不退化),不能因为 profile 不同而变成外部渠道(Task 2、Task 4)。
5. **`--profile daemon` 在 Dozer 终端里被拉起(环境里有会话):** `submit_session_summary` 要出现并可用;没有会话时不出现(Task 2、Task 5)。

## File Structure

- 改 `crates/dozer-mcp/src/scope.rs`:`Scope.channel`、`resolve_external`、既有 `resolve` 填 `Integrated`
- 改 `crates/dozer-mcp/src/profile.rs`:`McpProfile::Daemon`、`parse`、`allows`
- 改 `crates/dozer-mcp/src/server.rs`:`with_profile` 处理 `Daemon`、`resolve_scope` 无会话分支、`write_memory` 的 actor、dozerd 不可达错误映射、`run_for_profile`、`serve_profile_from_args` 的帮助文本
- 改 `crates/dozer-mcp/src/registry.rs`:仅加一个 `pub fn requires_session(name) -> bool`
- 改 `crates/dozer-mcp/tests/helper_profile.rs`:更新 P1 里钉死 profile 文案的两个测试
- 新 `crates/dozer-mcp/tests/daemon_profile.rs`:工具集合与外部归属的集成测试
- 改 `crates/dozer-mcp/tests/serve_profile.rs`:进程级 `--profile daemon`
- 改 `docs/user_guide/mcp.md`、`docs/releases/unreleased.md`、spec §7.6/§10

---

### Task 1: 外部渠道的归属解析(纯函数)

**Files:**
- Modify: `crates/dozer-mcp/src/scope.rs`

**Interfaces:**
- Consumes: 既有 `ProjectInfo`、`project_for_cwd`、`normalize`。
- Produces:
  - `pub enum Channel { Integrated, External }`(`Debug, Clone, Copy, PartialEq, Eq`)
  - `Scope` 增加字段 `pub channel: Channel`;`resolve` 返回的 `Scope` 一律 `Channel::Integrated`
  - `pub fn resolve_external(projects: &[ProjectInfo], cwd: Option<&Path>) -> anyhow::Result<Scope>`:返回 `Scope { project_id, agent: AgentKind::Unknown, session_id: None, channel: Channel::External }`

- [x] **Step 1: 写失败的测试**(加在 `scope.rs` 的 `mod tests`,复用其中的 `projects()` 与 `session()` 夹具):
  - `external_scope_uses_the_innermost_project_and_no_session`:cwd `/work/dozer/vendor/inner/src` → `project_id == 3`、`session_id == None`、`agent == Unknown`、`channel == External`。
  - `external_scope_ignores_a_live_session_in_the_same_directory`:存在 cwd 同为 `/work/dozer` 的存活 claude 会话,`resolve_external` 的结果 `session_id == None` 且 `agent == Unknown`(不得借用该会话)。
  - `external_scope_outside_every_project_is_an_error_naming_the_cwd`:cwd `/elsewhere` → `Err`,消息含 `/elsewhere` 与 `不在任何已登记的 Dozer 项目内`。
  - `external_scope_without_a_cwd_is_an_error`:`cwd == None` → `Err`,消息含 `无法确定工作目录`。
  - `integrated_resolution_is_marked_integrated`:既有 `a_matching_cwd_keeps_the_env_session` 里追加断言 `scope.channel == Channel::Integrated`;`a_cwd_in_another_project_overrides_the_env_session` 同样断言(钉住偏离 2)。
- [x] **Step 2: 运行确认失败:** `cargo test -p dozer-mcp --lib scope::` → 编译失败(`Channel`/`resolve_external` 未定义)。
- [x] **Step 3: 实现** 上述类型与函数。`resolve_external` 内部只调 `project_for_cwd`,不接收 `sessions` 参数——签名里没有会话,就不可能误借。`from_session` 与 `resolve` 的两处构造补 `channel: Channel::Integrated`。
- [x] **Step 4: 运行确认通过:** `cargo test -p dozer-mcp --lib scope::` 全绿;`cargo test -p dozer-mcp` 里 `project_by_cwd` 等既有测试不受影响。
- [x] **Step 5: 提交:** `feat(mcp): resolve an agent that has no Dozer session by its working directory`

---

### Task 2: `daemon` profile 的工具集合

**Files:**
- Modify: `crates/dozer-mcp/src/profile.rs`、`crates/dozer-mcp/src/registry.rs`、`crates/dozer-mcp/src/server.rs`(`with_profile`)、`crates/dozer-mcp/tests/helper_profile.rs`
- Create: `crates/dozer-mcp/tests/daemon_profile.rs`

**Interfaces:**
- Consumes: Task 1 无;P1 的 `registry::layer_of`、`local_tools::local_routes`。
- Produces:
  - `McpProfile::Daemon`;`McpProfile::parse("daemon")` → `Ok(Daemon)`;未知值的错误文案改为 `未知 profile "{s}",可选: helper|daemon|full`
  - `McpProfile::allows(self, name)`:`Daemon` ⇒ `layer_of(name)` 是 `Some(L1)` 或 `Some(L2)`
  - `registry::requires_session(name: &str) -> bool`:未知名字返回 `false`
  - `DozerMcpServer::with_profile(.., McpProfile::Daemon)`:工具集合 = `features.tool_names()` ∩ `allows`,**再去掉** `requires_session` 且 `session_id.is_none()` 的工具;L1 两个工具换成 `local_routes()`(与 Helper 同一条逻辑,条件改为 `profile != Full`)

- [x] **Step 1: 写失败的测试**
  - `tests/daemon_profile.rs`(用 P1 `helper_profile.rs` 里的 `offline_client` 同款不连 dozerd 的客户端):
    - `daemon_without_a_session_lists_l1_and_l2_but_not_session_tools`:`session_id = None` 时 `registered_tools()` 的名字集合 == 注册表里 L1∪L2 去掉 `requires_session` 的全部名字(断言里**从注册表算**,同时硬断言它不含 `submit_session_summary`、不含任何 `browser_*`、不含 `get_preview_context`/`preview_navigate`)。
    - `daemon_with_a_session_also_lists_submit_session_summary`:`session_id = Some("s")` 时多出 `submit_session_summary`,仍无 L3 工具。
    - `daemon_file_tools_are_the_in_process_ones`:在临时 git 仓库里无会话调用 `apply_precise_edit`,返回 `history_id: null`(证明没有走 dozerd;沿用 `helper_profile.rs` 的 `Edit` 夹具思路)。
    - `daemon_respects_the_feature_switches`:`McpFeatures` 关掉 `todos` 后 `daemon` 里没有 4 个待办工具。
    - `daemon_tool_schemas_match_the_full_profile`:`daemon` 与 `full` 里同名工具的 name/description/input_schema 完全相同。
  - 更新 `helper_profile.rs`:`profile_parse_accepts_known_and_rejects_unknown` 增加 `daemon` 可解析、错误文案断言改为含 `helper|daemon|full`;`helper_allows_only_l1_and_full_allows_everything` 增加 `Daemon` 允许 L1/L2 名字、拒绝 `browser_click`/`preview_navigate`/`get_preview_context`。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现。** `with_profile` 里把 `if profile == Helper` 改为 `if profile != Full` 以补回本地路由;过滤"无会话时去掉 `requires_session`"只在 `Daemon` 生效(`Helper` 本来就没有 L2,`Full` 行为不变)。
- [x] **Step 4: 运行确认通过:** `cargo test -p dozer-mcp`,并确认 `features_gating`、`default_product_golden`、`registry` 三个既有测试仍绿(`full` 未受影响)。
- [x] **Step 5: 提交:** `feat(mcp): add the daemon profile (L1 + L2) with the session-bound tools hidden when there is no session`

---

### Task 3: 没有会话也能解析归属;dozerd 未运行的明确提示

**Files:**
- Modify: `crates/dozer-mcp/src/server.rs`(`resolve_scope`、新增 `daemon_down_message`)
- Test: `crates/dozer-mcp/tests/daemon_profile.rs`

**Interfaces:**
- Consumes: Task 1 的 `resolve_external`;Task 2 的 `Daemon` profile。
- Produces:
  - `DozerMcpServer` 内部记录构造时的 `profile`(私有字段,`with_options` 恒为 `Full`)
  - `resolve_scope`:`session_id` 为 `None` 且 `profile == Daemon` ⇒ 取 `client.list_projects()` 后走 `resolve_external(&projects, cwd)`;`session_id` 为 `None` 且 profile 是别的 ⇒ 保持现有报错 `当前会话没有 session id`
  - 连接 dozerd 失败(底层是 `io::ErrorKind::NotFound` 或 `ConnectionRefused`,沿 `anyhow` 错误链查)的统一文案:`dozerd 未运行(连接 {socket 路径} 失败);请先启动 Dozer,dozer-mcp 不会自动拉起它`。所有经 `resolve_scope` 的工具都走这一处,不在各工具里各写一份。

- [x] **Step 1: 写失败的测试**(`daemon_profile.rs`)
  - `daemon_tools_list_succeeds_when_dozerd_is_down`:`Client` 指向不存在的 socket,`registered_tools()` 非空(不连接)。
  - `daemon_call_reports_dozerd_not_running`:同一个服务器调 `list_todos`,错误消息以 `dozerd 未运行` 开头,且不含 `No such file`(原始 io 文案不外泄)。
  - `full_without_session_keeps_the_old_error`:`full` 且 `session_id=None` 调 `list_todos` 仍是 `当前会话没有 session id`(钉住不退化)。
  - 在 Task 4 之前,可先用 `start_daemon()` 起真 dozerd 验证 `daemon_resolves_the_project_of_the_cwd_without_a_session`:`open_project(dir)`,`daemon` 服务器 `with_cwd(dir/sub)`、`session_id=None`,`add_todo` 后 `client.list_todos(project.id)` 有 1 条。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现。** 错误链判断写成一个小函数 `is_daemon_down(&anyhow::Error) -> bool`,单元测试里用 `io::Error::from(NotFound)` 与一个无关错误各断言一次。
- [x] **Step 4: 运行确认通过:** `cargo test -p dozer-mcp`。
- [x] **Step 5: 提交:** `feat(mcp): resolve the project of an agent without a session and say when dozerd is not running`

---

### Task 4: 外部写入的来源标记

**Files:**
- Modify: `crates/dozer-mcp/src/server.rs`(`write_memory` 取 actor 的位置,约 `server.rs:2456` 一带)
- Test: `crates/dozer-mcp/tests/daemon_profile.rs`

**Interfaces:**
- Consumes: Task 1 的 `Scope.channel`;`resolve_project_and_agent` 目前只返回 `(project_id, agent)`——新增 `resolve_project_and_actor(&self) -> anyhow::Result<(i64, String)>`,外部渠道返回 `"external"`,否则 `agent.label().to_string()`。其余工具继续用 `resolve_project_and_agent`,不动。
- Produces: 记忆写入的 `actor`:外部渠道为 `"external"`;内部渠道与今天完全一致(`agent.label()`)。

- [x] **Step 1: 写失败的测试**(真 dozerd)
  - `external_memory_write_is_attributed_to_external`:无会话的 `daemon` 服务器 `write_memory` 后,经 `client.list_memories(project_id)` 取回,`created_by == "external"` 且 `updated_by == "external"`。
  - `external_write_is_not_attributed_to_a_live_session_in_the_same_directory`(Review Focus 2):目录里有一个 cwd 相同的存活会话(`session_in_project` 夹具,agent 非 Unknown),外部写入仍是 `"external"`。
  - `integrated_write_keeps_the_agent_label`:带真实环境会话的 `daemon` 服务器写入,`updated_by` 等于该会话 agent 的 `label()`(钉住内部渠道不变)。
  - `stale_env_session_in_daemon_profile_follows_the_cwd_like_full`(Review Focus 4):沿用 `project_by_cwd.rs` 的场景(环境会话在 A、cwd 在 B),用 `Daemon` profile,`add_todo` 落在 B,渠道为内部归属。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现。**
- [x] **Step 4: 运行确认通过:** `cargo test -p dozer-mcp --test daemon_profile --test memory_tools --test project_by_cwd`。
- [x] **Step 5: 提交:** `feat(mcp): mark memory written by an agent outside Dozer as external`

---

### Task 5: `serve --profile daemon`、文档、验收

**Files:**
- Modify: `crates/dozer-mcp/src/server.rs`(`run_for_profile`、`serve_profile_from_args` 的用法文本、`run_main` 的用法行)、`crates/dozer-mcp/tests/serve_profile.rs`、`docs/user_guide/mcp.md`、`docs/releases/unreleased.md`、spec §7.6 与 §10、本计划末尾"执行结果"

**Interfaces:**
- Consumes: 前四个任务。
- Produces: `run_for_profile(.., Daemon)`:读自己产品的会话环境变量,**有则带上、没有也不报错**;不做"别家产品会话在"的安静模式判断(外部 agent 就是不在 Dozer 里);启动时不连接 dozerd。用法文本里 profile 取值改为 `helper|daemon|full`。

- [x] **Step 1: 写失败的进程级测试**(沿用 `serve_profile.rs` 的 `list_tools` 夹具)
  - `daemon_serve_starts_without_any_session_env_and_lists_l1_plus_l2`:清掉所有 `*_SESSION_ID` 起 `serve --profile daemon`,`tools/list` 的名字集合与 Task 2 的断言一致,退出码 0。
  - `daemon_serve_with_a_session_env_lists_submit_session_summary`:设 `DOZER_SESSION_ID=anything` 时多出 `submit_session_summary`。
  - `daemon_serve_does_not_need_dozerd_to_start`:`HOME` 指向空目录(没有 socket),仍能 `initialize` 并 `tools/list`。
  - 更新 `unknown_profile_exits_2_with_usage`:用法行含 `helper|daemon|full`。
- [x] **Step 2: 运行确认失败。**
- [x] **Step 3: 实现**;`docs/user_guide/mcp.md` 增加"三个 profile"小节(表格:工具集合、谁用、需要什么、dozerd 没运行时的表现、外部写入如何标记);`docs/releases/unreleased.md` 追加一条 `--profile daemon` 与"外部写入的记忆 `updated_by = external`";spec §7.6 把"建议"改成"P2 已实现 1(收窄后,见本计划偏离 2)、2;3 推迟到 P2b",§10 O9 追加"已实现"。
- [x] **Step 4: 全量验证**(在干净快照里,不要在开发目录里想当然):
  `cargo test -p dozer-mcp -p dozerd -p dozer-file-edit -p dozer-capability`、`cargo clippy -p dozer-mcp --all-targets`、`cargo fmt --check`、`scripts/check-host-deps.sh`、`scripts/check-log-scope.sh`;`git diff main...HEAD --stat` 里 `tests/fixtures/*` 与 `crates/dozer-core` 不应出现。
- [x] **Step 5: 真实验收(手动,记录结果):** 先起 Dozer(或只起 `dozerd`),在 Dozer 里打开一个项目;然后在**不是** Dozer 拉起的终端里,`cd` 到该项目的子目录,用一个外部 agent(或脚本走 `initialize` + `tools/call`)连 `dozer-mcp serve --profile daemon`:
  1. `add_todo` 后在 Dozer 的待办面板里能看到;
  2. `write_memory` 后在项目面板里看到作者为 `external`;
  3. 不在任何项目里的目录调 `list_todos` → 报错点出该目录;
  4. 退出 Dozer 后再调 `list_todos` → `dozerd 未运行`,且没有任何进程被自动拉起(`pgrep dozerd` 为空)。
  结果写进本文件末尾"执行结果"。
- [x] **Step 6: 提交:** `feat(mcp): serve --profile daemon for agents that operate Dozer from outside`

---

## 明确不在 P2 里

- Todo 的 `created_by` 与 `TodoInfo` 新字段(P2b,先核对 Digger 调用点)。
- `daemon` 下 `apply_precise_edit` 上报编辑历史(需要新增线上请求,单独评估)。
- 自动注册 `daemon` profile 的配置(现 `ensure_mcp` 只注册 `full`,不改)。
- `CapabilityBus`、`preview_navigate` 迁移、browser 迁移(P3/P4);`git_log` 与 `params_schema`(P5)。

## 执行结果

分支 `feat/capability-p2`(从 `main` `13ab722a` 切出)。逐任务提交:

| 任务 | 提交 | 结果 |
|---|---|---|
| 1 外部渠道归属(纯函数) | `4d4e0896` | `scope.rs` 14 个单元测试通过;`Channel` 与 `resolve_external` 落地,`resolve` 的两处构造都填 `Integrated` |
| 2 `daemon` profile | `666057d8` | `tests/daemon_profile.rs` 5 个 + `helper_profile.rs` 10 个测试通过;无会话 9 个工具、有会话 10 个(集合从注册表算);schema/description 与 `full` 逐字相同;`features_gating`、`default_product_golden`、`registry` 仍绿,`tests/fixtures/*` 无改动 |
| 3 无会话归属 + dozerd 未运行 | `38280ec6` | `daemon_profile.rs` 9 个 + `server::tests` 3 个单元测试通过;`list_projects` 连不上时统一报 `dozerd 未运行(连接 <socket> 失败);请先启动 Dozer,dozer-mcp 不会自动拉起它`;`full` 缺会话仍是 `当前会话没有 session id` |
| 4 外部署名 | `31e5ed58` | `daemon_profile.rs` 13 个(含 `memory_tools`、`project_by_cwd` 同跑)通过;外部写记忆 `created_by`/`updated_by` 均为 `external`,同目录存活会话不被借用;内部渠道仍是 agent 标签 |
| 5 `serve --profile daemon`、文档、验收 | (本次) | `tests/serve_profile.rs` 6 个进程级测试通过;用法行改为 `helper|daemon|full`;`mcp.md`、`unreleased.md`、spec §7.6/§10 O9 更新 |

收尾门禁:`cargo test -p dozer-mcp` **166 passed**;`cargo test -p dozer-mcp -p dozerd -p dozer-file-edit -p dozer-capability` **801 passed / 3 ignored**;`cargo clippy -p dozer-mcp --all-targets` 无 warning;`cargo fmt --check` 通过;`scripts/check-host-deps.sh` ok(11 个业务 crate);`scripts/check-log-scope.sh` ok;`git diff main...HEAD --stat` 里 `tests/fixtures/*` 与 `crates/dozer-core` 无改动。

**Step 5 真实验收(2026-12-12)**:用真 `dozerd`(进程内 `dozerd::server::serve`,socket 在临时 `DOZER_STATE_DIR` 下)+ 真 `dozer-mcp serve --profile daemon` 子进程(清掉所有 `*_SESSION_ID`,cwd 为项目子目录),走完整 `initialize` + `tools/call`:

- `list_todos` 与 `add_todo` 成功;`client.list_todos(project.id)` 能看到 1 条,说明按工作目录落到了正确项目。
- `write_memory` 后 `client.get_memory` 取回 `created_by == "external"`、`updated_by == "external"`。
- 不在任何项目里的目录调 `list_todos` → 报错点出该目录、含"不在任何已登记的 Dozer 项目内"。
- 换一个没有 dozerd 的 `DOZER_STATE_DIR` 再调 `list_todos` → `dozerd 未运行(连接 <state>/dozerd.sock 失败);请先启动 Dozer,dozer-mcp 不会自动拉起它`,且调用前后 `pgrep dozerd` 输出一致(没有自动拉起)。

验收脚本是临时的集成测试(跑完即删,不入库);四类行为都已有常驻测试钉住(`daemon_profile.rs` 的 13 个用例)。

观察到的问题(已在审核后修复):`daemon`/`helper` 的 `initialize` 曾带浏览器 playbook(instructions 只看 `features.browser`,没看 profile 实际提供的工具)。现改为同时要求浏览器工具真的已注册,`daemon_profile.rs` 的 `helper_and_daemon_do_not_ship_the_browser_playbook` 钉住,`full` 行为不变。
