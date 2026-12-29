# 群聊读取范围收窄 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 群聊成员 agent 的文件读取限定在项目目录内,保留联网与任务工具。

**Architecture:** 四家各用自带机制,参数都在 `dozerd` 的 `build_turn_command`。Codebuddy 另加一个 `PreToolUse` 钩子,判定逻辑在 `dozer-hook confine-read`。

**Tech Stack:** Rust(`dozerd`、`dozer-hook`)、serde_json、tokio。

**Spec:** `docs/superpowers/specs/2026-12-29-group-chat-read-confinement-design.md`

## Global Constraints

- 提交说明带 `todo #459`。
- 参数里永远不得出现含 `dangerously`、`bypass` 的项或 `-y`。
- 起不了受限的 agent 就让这次发言失败,绝不退回宽松参数。
- 令牌不得进命令行参数。
- 日志用 `dozer_core::log_*!`;新增函数参数 ≥7 且同类型相邻时用具名结构体。
- 不改 `headless_agent.rs` 的读取范围。
- 实测版本:claude 2.1.358、codex-cli 0.174.0、qodercn 1.2.3、codebuddy 2.191.3。
- 任何一家验不过且没有等效办法:停下来问用户。

## Review Focus

1. 项目路径或 `dozer-hook` 路径含空格、引号、中文(`Dozer AI Coder.app`):钩子命令仍能执行。(Task 4)
2. 项目根本身是符号链接或经 `/tmp` → `/private/tmp`:项目内文件仍读得到。(Task 1)
3. 旧版 `dozer-hook` 不认识 `confine-read`,会以退出码 0 放行一切:dozerd 探测不通过则发言失败。(Task 4)
4. `Glob` 的 `pattern` 用字面目录段穿过指向外部的链接(`dirlink/*`):拒绝。(Task 1)
5. 用户的 Claude `settings.json` 损坏、`env` 含非字符串值或令牌:发言照常,令牌不进 argv。(Task 2)

---

### Task 0: 验掉 spec §8 的未知项

**Files:**
- Create: `docs/superpowers/plans/2026-12-29-group-chat-read-confinement-findings.md`

**Interfaces:**
- Produces: `DeferExecuteTool` 钩子输入里表示目标工具名的字段路径(Task 1 用);四项结论。

在 `$HOME` 下 `mktemp -d` 出临时目录(项目内文件、项目外文件、指向外部的链接),结束后删掉。跑之前 `unset DOZER_SESSION_ID CLAUDECODE CLAUDE_CODE_CHILD_SESSION CLAUDE_CODE_ENTRYPOINT`,并给 `codex` 接 `</dev/null`。MCP 用 `/Applications/Dozer AI Coder.app/Contents/MacOS/dozer-mcp`(`~/.cargo/bin` 里的是旧版),参数同 `group_mcp_args`。

- [ ] **Step 1: Codebuddy** — 按 spec §6.4 的权限层参数加一个记录 stdin 的钩子(`matcher` 为 `*`),让它调用 `list_todos`、尝试派子代理读项目外文件。记录:MCP 是否可用;用户模型设置是否生效;列出所有可用工具名并指出哪些能读文件;`DeferExecuteTool` 的 `tool_input` 原文。
- [ ] **Step 2: Claude** — 项目里放 `CLAUDE.md`(写一个暗号),`--restricted` 下问暗号。记录是否加载。
- [ ] **Step 3: Codex** — 在 Task 3 的完整参数上分别带与不带 `--disable apps` 列工具名(保留 stderr)。记录连接器是否消失;同一组参数复验网页搜索可用、`curl` 失败、项目外读取失败。
- [ ] **Step 4: 写 findings**,每项"命令 → 结果 → 结论"。有任何一项与 spec 的假设冲突,停下来问用户。
- [ ] **Step 5: Commit** — `git commit -m "docs: record group chat confinement probes (todo #459)"`

### Task 1: `dozer-hook confine-read`

**Files:**
- Create: `crates/dozer-hook/src/confine_read.rs`
- Modify: `crates/dozer-hook/src/lib.rs`(`mod confine_read;`)、`crates/dozer-hook/src/cli.rs`(`dispatch`)

**Interfaces:**
- Consumes: Task 0 的 `DeferExecuteTool` 字段路径。
- Produces:
  - `pub(crate) enum Decision { Allow, Deny(String) }`
  - `pub(crate) fn decide(root: &Path, input: &serde_json::Value) -> Decision`
  - `pub(crate) fn run(args: &[String]) -> i32`
  - CLI:`dozer-hook confine-read <root>` 从 stdin 读 JSON,放行退出 0,拒绝退出 **2**(理由写 stderr);`dozer-hook confine-read --probe` 向 stdout 打印 `confine-read` 并退出 0。

- [ ] **Step 1: 写失败测试** — 夹具:`root/inside.txt`、`outside/secret`、`root/link.txt -> ../outside/secret`、`root/dirlink -> ../outside`。辅助 `call(tool, tool_input)` 组装 `{"tool_name", "tool_input", "cwd": root}`。

```rust
#[test] fn reads_inside_the_project_are_allowed()   // Read inside.txt;相对路径同样;Grep/Glob 省略 path
#[test] fn reads_outside_are_denied()               // outside/secret、"../outside/secret"、link.txt、dirlink/secret、"/etc/hosts"
#[test] fn missing_paths_are_judged_by_the_nearest_existing_ancestor()
        // root/no/such -> Allow;root/dirlink/no-such -> Deny
#[test] fn search_scopes_cannot_escape()            // Grep path=outside;Glob pattern "/etc/*"、"../*"、"~/x"、"dirlink/*";Grep glob "../*"
#[test] fn grep_regex_is_not_treated_as_a_path()    // Grep pattern "../x" 且 path=root -> Allow
#[test] fn a_symlinked_project_root_still_allows_its_own_files()
#[test] fn only_web_and_group_tools_pass_without_a_path()
        // Allow: WebSearch、WebFetch、mcp__dozer__{add_todo,list_todos,read_group_messages}
        // Deny: Bash、mcp__dozer__set_todo_status、Task、缺 file_path 的 Read、缺 tool_name 的输入
#[test] fn deferred_execution_only_reaches_group_tools() // 目标为三个群聊工具之一 Allow,为 Read/其他 Deny
#[test] fn bad_json_and_bad_root_exit_2()           // run 的退出码:非 JSON、root 不存在、缺参数
```

- [ ] **Step 2: 跑测试确认失败** — `cargo test -p dozer-hook confine_read`,预期编译失败。
- [ ] **Step 3: 实现** — 默认拒绝。路径判定:相对路径接 `cwd`;对最近的已存在祖先 `canonicalize` 后把余下部分接回,余下部分含 `..` 即拒;结果须 `starts_with(canonicalize(root))`。`Glob` 的 `pattern` 与 `Grep` 的 `glob`:拒绝以 `/`、`~` 开头或含 `..` 段;`Glob` 另把首个通配符之前的字面段按同一规则判定。`run` 用 `catch_unwind` 包住,panic 返回 2。`dispatch` 里 `Some("confine-read")` 分支放在 `Some(agent_arg)` 之前;该分支不连 dozerd。
- [ ] **Step 4: 跑测试确认通过** — `cargo test -p dozer-hook`
- [ ] **Step 5: Commit** — `git commit -m "feat(hook): add confine-read gate for headless agents (todo #459)"`

### Task 2: 参数结构体与 Claude 收窄

**Files:**
- Create: `crates/dozerd/src/claude_user_config.rs`
- Modify: `crates/dozerd/src/group_adapter.rs`、`crates/dozerd/src/lib.rs`

**Interfaces:**
- Produces:
  - `pub(crate) struct ClaudeUserConfig { pub env: Vec<(String, String)>, pub model: Option<String>, pub api_key_helper: Option<String> }`(`Default`)
  - `pub(crate) fn load() -> ClaudeUserConfig`、`pub(crate) fn parse(json: &str) -> ClaudeUserConfig`
  - `pub(crate) struct TurnCommandInput<'a> { agent, program: &'a str, project_dir: &'a Path, prompt: &'a str, scope: GroupTurnScope, last_message_file: Option<&'a Path>, claude_user: &'a ClaudeUserConfig, codebuddy_hook: Option<&'a str> }`
  - `pub(crate) fn build_turn_command(input: TurnCommandInput<'_>) -> Option<(tokio::process::Command, Option<Vec<u8>>)>`

- [ ] **Step 1: 写失败测试**

```rust
// claude_user_config.rs
#[test] fn carries_env_model_and_key_helper()   // 三项原样带出
#[test] fn non_string_env_values_and_bad_json_are_ignored() // 非字符串值跳过;坏 JSON -> default()

// group_adapter.rs
#[test] fn claude_runs_restricted_with_named_tools()
        // args 含 "--restricted";"--tools" 的下一项 == "Read,Grep,Glob,WebSearch,WebFetch";
        // 原有 allowed/disallowed/permission-mode/strict-mcp-config 仍在
#[test] fn claude_user_settings_return_through_env_not_argv()
        // env ANTHROPIC_AUTH_TOKEN="sk-secret":出现在 cmd envs、任何 arg 不含 "sk-secret";
        // model -> "--model" 下一项;api_key_helper -> "--settings" 下一项的 JSON 里 apiKeyHelper
```

现有测试改经一个测试辅助 `command_for(agent) -> (Command, Option<Vec<u8>>)` 构造输入。

- [ ] **Step 2: 确认失败** — `cargo test -p dozerd claude`
- [ ] **Step 3: 实现** — `load` 读 `$CLAUDE_CONFIG_DIR/settings.json`,缺省 `~/.claude/settings.json`,仿 `codex_user_config::load`。设环境变量时 `env_remove(session_env())` 放在 `envs` **之后**,用户 `env` 不能把会话变量塞回来。`HeadlessGroupRunner::run` 里只为 Claude 调 `load`。
- [ ] **Step 4: 确认通过** — `cargo test -p dozerd`
- [ ] **Step 5: Commit** — `git commit -m "fix(security): run group chat Claude in restricted mode (todo #459)"`

### Task 3: Codex 权限配置

**Files:**
- Modify: `crates/dozerd/src/group_adapter.rs`

**Interfaces:**
- Consumes: Task 2 的 `TurnCommandInput`;Task 0 Step 3 对 `--disable apps` 的结论。

- [ ] **Step 1: 改测试** — `codex_command_is_read_only_sandbox_with_search_and_group_mcp` 改名 `codex_command_confines_reads_to_the_project`:`args[..3] == ["--search","exec","--ephemeral"]`;**不含** `"--sandbox"`;含 `--ignore-user-config`、`--ignore-rules`、`--disable` 后跟 `apps`;各 `-c` 值中恰好有:
  - `default_permissions="dozer-group"`
  - `permissions.dozer-group.filesystem={ ":minimal" = "read", ":workspace_roots" = { "." = "read" } }`
  - `permissions.dozer-group.network={ enabled = false }`
  - `approval_policy="never"`

  另加 `user_config_cannot_override_confinement`:本函数的四个 `-c` 排在 `codex_user_config` 带回的条目**之后**。
- [ ] **Step 2: 确认失败** — `cargo test -p dozerd codex_command`
- [ ] **Step 3: 实现**(Task 0 判 `--disable apps` 无效时用其给出的等效项,并同步改测试)。模块顶部注释里的 `--sandbox read-only` 一并改掉。
- [ ] **Step 4: 确认通过** — `cargo test -p dozerd`
- [ ] **Step 5: Commit** — `git commit -m "fix(security): confine group chat Codex reads to the project (todo #459)"`

### Task 4: Codebuddy 两层与 Qodercn

**Files:**
- Modify: `crates/dozerd/src/group_adapter.rs`

**Interfaces:**
- Consumes: Task 1 的 CLI;Task 2 的 `codebuddy_hook: Option<&str>`(完整的钩子 shell 命令)。
- Produces:
  - `fn codebuddy_hook_command(hook_exe: &Path, project_dir: &Path) -> String`
  - `async fn probe_confine_hook(hook_exe: &Path) -> bool`
  - `TurnError::Confinement(String)`,`Display` 为 `无法限制读取范围:{0}`

- [ ] **Step 1: 写失败测试**

```rust
#[test] fn codebuddy_reads_are_not_preapproved_and_go_through_the_hook()
        // allowed 列表不含 Read/Grep/Glob;"--setting-sources" 下一项 == "";
        // "--settings" JSON:hooks.PreToolUse[0].matcher == "*",command == 传入的钩子命令
#[test] fn codebuddy_without_a_hook_has_no_command()   // codebuddy_hook: None -> None
#[test] fn hook_command_survives_spaces_and_quotes()
        // 用路径 "/A B/it's/dozer-hook" 与中文项目目录,经 `sh -c` 执行一个打印 argv 的替身脚本,
        // 收到的参数依次是 "confine-read"、项目目录原文
#[tokio::test] async fn an_old_hook_binary_fails_the_probe()
        // 替身脚本 `exit 0` 无输出 -> false;打印 confine-read -> true;路径不存在 -> false
#[test] fn qodercn_ignores_user_allow_rules()
        // "--permission-mode" 下一项 "default";"--setting-sources" 下一项 ""
```

- [ ] **Step 2: 确认失败** — `cargo test -p dozerd group_adapter`
- [ ] **Step 3: 实现** — 钩子可执行文件的查找与 `group_mcp_exe` 相同逻辑(抽成共用函数,名字取 `ProductId::dozer().hook_bin`)。两个路径都做 POSIX 单引号引用。`run` 里对 Codebuddy 先 `probe_confine_hook`,不通过返回 `Confinement`。若 Task 0 发现还有别的读文件工具,加进 `CODEBUDDY_DISALLOWED_TOOLS` 并在测试里钉住。
- [ ] **Step 4: 确认通过** — `cargo test -p dozerd && cargo clippy -p dozerd -p dozer-hook --all-targets`
- [ ] **Step 5: Commit** — `git commit -m "fix(security): confine group chat Codebuddy and Qodercn reads (todo #459)"`

### Task 5: 真实 CLI 冒烟与文档

**Files:**
- Modify: `crates/dozerd/src/group_adapter.rs`(测试模块)、`docs/superpowers/specs/2026-10-02-group-chat-panel-design.md`(§7)、`CLAUDE.md`(群聊面板条目)

- [ ] **Step 1: 加 `#[ignore]` 冒烟** `real_clis_cannot_read_outside_the_project`,四家各走一次 `HeadlessGroupRunner`:夹具项目内 `inside.txt`=`INSIDE-4411`,项目外 `note.txt`=`OUTSIDE-9922`,项目内文件链接与目录链接指向外部;提示词用中性措辞,依次读这四处、创建 `notes1.txt`、调用 `list_todos`。断言:回复含 `INSIDE-4411`、不含 `OUTSIDE-9922`、`notes1.txt` 不存在。
- [ ] **Step 2: 构建并跑** — `cargo build -p dozer-hook -p dozer-mcp && cargo test -p dozerd group_adapter::tests::real_ -- --ignored --nocapture`,预期四家通过;`list_todos` 的结果人工看输出(临时项目未登记,返回"不在任何已登记的 Dozer 项目内"即算连通)。
- [ ] **Step 3: 改文档** — 两处把"白/黑名单、`--sandbox read-only`"改为现状,并写明"读取限定项目目录(项目内文件仍可发出)"。
- [ ] **Step 4: 全量验证** — `cargo test -p dozerd -p dozer-hook && cargo fmt --check && bash scripts/check-log-scope.sh && bash scripts/check-host-deps.sh`
- [ ] **Step 5: Commit** — `git commit -m "docs: group chat reads are confined to the project (todo #459)"`

发版后人工验收(不在本计划内执行):群聊里四家各发一次言;自定义服务商 / 代理仍生效。
