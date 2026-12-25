# 群聊 `read_group_messages` 工具 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 群聊 agent 能通过 MCP 工具补读提示词里被省略或截断的群消息。

**Architecture:** 守护进程拼 MCP 启动参数时带上当前群 id 与可见范围上界;`dozer-mcp` 的 `group-chat` profile 收到这两个参数才注册 `read_group_messages`,用现成的 `Client::list_group_messages` 翻页取数后在本进程筛选、分段。不改通信协议和库结构。

**Tech Stack:** Rust,rmcp 3.1,`dozer-mcp` / `dozerd`。

**Spec:** `docs/superpowers/specs/2026-10-02-group-chat-panel-design.md`(本工具是对 §8 的追加,Task 3 回写)。任务:Todo #386。

## Global Constraints

- 只读当前群;工具参数里**没有**群 id,agent 无法指定别的群。
- 可见消息与提示词历史同口径:`seq < before_seq`,且为 human 消息或 `Done` 的 agent 消息。
- 单次返回正文合计上限 `12_000` 字符(按 `chars()` 计)。
- 不做:查成员或主题、代发消息或 `@` 别人、跨群搜索。
- 不改 `Request`/`Reply`;不进 `registry::DECLS` 与 `McpFeatures`(其他 profile 的工具清单与 golden 测试不变)。
- 日志用 `dozer_core::plain_*!`,不把消息正文写进日志。
- 不加任何跳过权限的参数。

## Review Focus

- 单条消息长于返回上限(20000 字回复):能靠 `next` 里的 `offset` 读完,不丢字、不死循环(Task 1)。
- 中文与 emoji 在分段边界:按字符切,不 panic(Task 1)。
- 群已删除,或群不属于当前工作目录的项目:明确报错,不返回任何消息(Task 1)。
- 消息数超过一页(100 条):翻页取全,顺序按 `seq`,不是按 `rev`(Task 1)。
- `dozerd` 是新的而同目录 `dozer-mcp` 是旧的:旧二进制不认 `--group`,整个 MCP 起不来;两个二进制必须一起编译、打包(Task 3 手工验收)。

---

### Task 1: `dozer-mcp` 的 `read_group_messages`

**Files:**
- Create: `crates/dozer-mcp/src/group_tools.rs`
- Modify: `crates/dozer-mcp/src/lib.rs`、`src/server.rs`(启动参数解析、`run_for_profile`、`resolve_scope` 可见性)
- Test: `group_tools.rs` 内单测;`crates/dozer-mcp/tests/group_chat_tools.rs`(新建)

**Interfaces:**
- Produces(Task 2 依赖的命令行):`serve --profile group-chat --group <i64> --before-seq <i64>`
- Produces:

```rust
pub struct GroupScope { pub group_id: i64, pub before_seq: i64 }
pub struct ReadGroupMessagesParams {
    pub from_seq: Option<i64>, // 缺省 1
    pub to_seq: Option<i64>,   // 含;缺省不限
    pub query: Option<String>, // 不分大小写的子串,匹配完整正文
    pub offset: Option<usize>, // 只作用于 seq == from_seq 那条,按字符
}
pub const MAX_OUTPUT_CHARS: usize = 12_000;
// DozerMcpServer
pub fn with_group_scope(self, scope: GroupScope) -> Self; // 仅 GroupChat profile 注册工具,其余原样返回
```

返回 JSON:`{"messages":[{"seq","author","text","offset","total_chars"}],"next":{"from_seq","offset"}|null}`。
`author` 为 `用户` / `@handle（Agent 显示名）` / `已移除成员`。

分段规则:按 `seq` 升序累加;下一条放不下且本次已有消息 → 停,`next={那条的 seq, 0}`;本次第一条就放不下 → 截到上限,`next={同一 seq, 已读到的字符位置}`;全部放完 → `next=null`。

- [ ] **Step 1: 写失败的单测**(纯筛选/分段函数 `select(messages, roster, scope, params) -> serde_json::Value`)

  - `hides_messages_outside_prompt_eligibility`:`seq >= before_seq`、`Queued`/`Failed` 的成员消息不出现。
  - `filters_by_range_and_case_insensitive_query`:`from_seq=2,to_seq=4` 只含 2–4;`query="CAPTCHA"` 命中正文里的 `captcha`。
  - `splits_an_oversized_message_and_resumes_by_offset`:一条 `"测🙂".repeat(10_000)`(20000 字符);第一次 `text` 恰好 12000 字符且 `next={from_seq:1,offset:12000}`;带该 offset 再读,两段拼接等于原文,`next` 为 null。
  - `stops_before_a_message_that_does_not_fit`:两条各 7000 字,第一次只回第一条,`next={from_seq:2,offset:0}`。
  - `offset_past_the_end_returns_empty_text_and_moves_on`:`offset` 大于正文长度时不 panic。

- [ ] **Step 2: 确认失败** — `cargo test -p dozer-mcp group_tools`,期望编译失败(类型未定义)。
- [ ] **Step 3: 实现 `group_tools.rs`**

  - 取数:`client.list_group_messages(group_id, after_rev, 100)` 循环,`after_rev = latest_rev`,直到返回空;再按 `seq` 排序。
  - 归属:先解析当前工作目录的项目,`client.list_groups(project_id)` 里找 `group_id`;找不到返回错误「当前群不属于本项目或已删除」。成员名单也从这里取。
  - 路由用 `ToolRoute::new`,写法照 `git_log_tools.rs`。工具描述写明:读当前群聊的完整消息;提示词里提到省略或截断时用。

- [ ] **Step 4: 写失败的集成测试** `tests/group_chat_tools.rs`

  起守护进程的方式照 `tests/daemon_profile.rs::start_daemon`(另外留一份 `groups` 的 `Arc`,用 `groups.store()` 造数据:`create_group`、`add_member`、`post_human_message`)。

  - `lists_the_tool_only_with_a_group_scope`:`GroupChat` 无 scope → 工具为 `["add_todo","list_todos"]`;有 scope → 多出 `read_group_messages`;`Full` 加 scope 也不出现。
  - `reads_across_pages`:发 150 条 human 消息,从 `from_seq=140` 读能拿到 140–150。
  - `rejects_a_group_of_another_project`:scope 指向别的项目的群 → 错误含「不属于本项目」。
  - `serve_args_require_both_group_flags_and_the_group_chat_profile`(放在 `server.rs` 现有 `mod tests`):只给 `--group`、只给 `--before-seq`、非数字、或 profile 不是 `group-chat` 时都报错;两个都给且合法时解析成功。

- [ ] **Step 5: 接上启动参数**

  `serve_profile_from_args` 改为返回 `(McpProfile, Option<GroupScope>)`。`run_for_profile` 是公开签名(Digger 在用),保持不变:把它的函数体抽成带 `Option<GroupScope>` 的私有函数,两边都调它。

- [ ] **Step 6: 跑测试** — `cargo test -p dozer-mcp`,期望全部通过,`tools_list_golden.json` 无改动。
- [ ] **Step 7: Commit** — `feat(mcp): add read_group_messages to the group-chat profile`

---

### Task 2: `dozerd` 传范围、放行工具、提示词带序号

**Files:**
- Modify: `crates/dozerd/src/group_adapter.rs`、`group_service.rs`、`group_prompt.rs`
- Test: 同文件内现有 `mod tests`

**Interfaces:**
- Consumes: Task 1 的命令行参数与工具名 `read_group_messages`。
- Produces: `TurnRequest` 增加 `pub group_id: i64, pub before_seq: i64`;`build_turn_command` 增加对应的两个值(打包成一个小结构体传入,不要加两个相邻的 `i64` 位置参数)。

- [ ] **Step 1: 写失败的测试**

  - 适配器,Claude / Qodercn / Codebuddy:解析 `--mcp-config`,`args == ["serve","--profile","group-chat","--group","7","--before-seq","42"]`;各自的放行清单含 `mcp__dozer__read_group_messages`。
  - 适配器,Codex:`mcp_servers=` 那个参数包含 `"--group", "7", "--before-seq", "42"`。
  - 调度器:在 `group_service.rs` 现有 `FakeRunner` 上记录请求;首次发言 `before_seq` 等于占位消息的 `seq`,重试时等于 `i64::MAX`,`group_id` 正确。
  - 提示词:`prompt.contains("[#1 用户] 议题")`、`contains("[#2 @架构师（Claude）] 我的观点")`;有省略时含 `更早的 25 条已省略,可用 read_group_messages 读取`;超 4000 字的消息后跟 `（本条过长已截断,用 read_group_messages from_seq=2 读全文）`;超 2000 字的触发消息带同样的提示;没有省略和截断时提示词里不出现 `read_group_messages`。

- [ ] **Step 2: 确认失败** — `cargo test -p dozerd group_`。
- [ ] **Step 3: 实现**

  - `group_service.rs`:把现有的 `history_before_seq` 原样放进 `TurnRequest.before_seq`。
  - `group_adapter.rs`:参数列表只在一处生成,JSON 配置与 Codex 的 TOML 串都用它;`CLAUDE_ALLOWED_TOOLS`、`CODEBUDDY_ALLOWED_TOOLS`(长度 8→9)、`QODERCN_ALLOWED_TOOLS` 各加 `mcp__dozer__read_group_messages`;顶部注释里的工具清单同步改。
  - `group_prompt.rs`:更新 `history_labels_authors_and_includes_earlier_speakers` 等现有断言到带序号的格式。

- [ ] **Step 4: 跑测试** — `cargo test -p dozerd group_` 与 `cargo clippy -p dozerd -p dozer-mcp --all-targets`,均无失败、无新增警告。
- [ ] **Step 5: Commit** — `feat(dozerd): let group chat agents read omitted messages`

---

### Task 3: 文档与实机验收

**Files:**
- Modify: `docs/superpowers/specs/2026-10-02-group-chat-panel-design.md`(§1 表格「联网与建任务」行、§8 的 MCP 段落)
- Modify: `CLAUDE.md`(「群聊面板」条目里“该 profile 只暴露这两个工具”)

- [ ] **Step 1: 回写两处文档**:第三个工具 `read_group_messages`,只读当前群,范围由 dozerd 经启动参数给定。
- [ ] **Step 2: 一起编译** — `cargo build -p dozerd -p dozer-mcp`。
- [ ] **Step 3: 实机验收**(需要用户同意后重启 `dozerd`,重启会结束现有会话)

  对本机装了的每一家(Claude、Codex、Codebuddy、Qodercn):建一个群,发一条超过 4000 字、末尾藏一个暗号的消息,`@` 该成员问暗号。期望:回复里给出暗号,且没有权限报错。没装或没测的在任务里如实记下。

- [ ] **Step 4: Commit** — `docs: record the read_group_messages group chat tool`
