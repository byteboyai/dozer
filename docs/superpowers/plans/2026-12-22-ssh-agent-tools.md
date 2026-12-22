# SSH 主机 agent 工具 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**前置条件:** 审批基础设施(`2026-12-22-agent-approval-infrastructure.md`)已合并到 main。本计划消费它的 `Gate` / `Decision` / `ApprovalAsk` / `ApprovalSummary` / `RememberOffer` / `GATES`。**分支:** 独立分支 `feature/ssh-agent-tools`,在 worktree 里做,审阅后再合并 main。

**Goal:** 让外部 agent 通过 MCP 在用户已配置的 SSH 主机上执行命令、做 SFTP 文件操作;默认每次确认,可按主机设为自动放行;凭证永不离开 Dozer。

**Architecture:** 新增只含能力声明的 crate `dozer-panel-ssh`;工具经 `dozer-mcp` → dozerd `CapabilityBus` → GUI 执行(`ExecLocation::Gui`)。GUI 侧在 `extensions/ssh/agent.rs` 里:纯逻辑(主机解析、输出截断、路径校验)+ 作用在 `russh` 连接上的执行函数(与握手分离,便于测试)+ 审批门禁(`GATES`)。每次调用自己握手、用完关闭。

**Tech Stack:** Rust、`russh` 0.62、`russh-sftp` 2.4、iced 0.14、现有 `CapabilityBus` 与审批基础设施。

**Spec:** `docs/superpowers/specs/2026-12-22-ssh-agent-tools-design.md`(审批机制见 `2026-12-22-agent-approval-design.md`)。

## Global Constraints

- 工具名均以 `ssh_` 开头;除 `ssh_list_hosts`(`ReadOnly`)外全部 `NeedsApproval`。全部 `ExecLocation::Gui`、`Concurrency::Parallel`、`cancellable: true`;`ssh_exec`/`ssh_sftp_write`/`ssh_sftp_remove`/`ssh_sftp_upload`/`ssh_sftp_download` 的 `mutating: true`,其余 `false`。
- `GuiExec.timeout_ms` 用具名常量 `SSH_BUS_TIMEOUT_MS`,**必须大于** 审批等待 5 分钟 + `ssh_exec` 超时上限 600 秒 + 余量(取 1,020,000 ms)。
- 凭证(密码、私钥口令、私钥内容)不得出现在任何返回值、日志、确认框、Toast 里;钥匙串**批准之后**才读。
- host key 沿用 `TestHandler` 的 known_hosts 校验;未知 key → 错误消息以 `host_key_unverified` 开头,变更 → 以 `host_key_changed` 开头,都告诉 agent「请让用户先在 SSH 面板里手动连接一次并确认指纹」;agent 无任何接受 key 的途径。
- `ssh_exec`:无 PTY、stdin 立即 EOF;`timeout_secs` 默认 60、上限 600、至少 1;stdout/stderr 分开;每路输出封顶 64 KiB,超出保留开头 16 KiB 与结尾 48 KiB、中间一行 `…省略 N 字节…`,`truncated: true`;非 UTF-8 用有损转换。
- `ssh_sftp_read`:`max_bytes` 默认 262144、上限 1048576;只返回 UTF-8 文本,非 UTF-8 返回错误;`offset` 字节偏移。`ssh_sftp_write`:`overwrite` 默认 false,目标已存在且 `overwrite=false` → 错误,不写。`ssh_sftp_remove` 只删文件或空目录。
- `ssh_sftp_upload`/`ssh_sftp_download` 的 `local_path` 解析符号链接后必须落在该项目根目录内,否则 `invalid_params`;**第一版只传单个文件,目录 → `invalid_params`**(现有 `upload`/`download` 会递归,不对 agent 开放)。
- `host` 参数 = 主机 `id` 或**精确**的 `name`;重名/不存在 → 错误并列出候选(id + name),不猜。
- 同一主机同时在途的 SSH 调用最多 3 个,超出排队。
- **批准之后、真正执行之前,必须再向守护进程核对一次请求还在**(`client.query_capability(project_id, &request_id)`,状态为 `Running` 才执行):审批框的对账每 2 秒才轮询一次,agent 取消后用户仍可能在这个窗口内点了批准,而 `ssh_exec`/写类 SFTP 工具有外部副作用,不能执行一个已无人等待的请求。这条属于 Task 6 的执行调度,要有测试(用一个返回「不在 Running」的假查询)。
- `SshHost.agent_auto_approve: bool`,`#[serde(default)]`,默认 `false`;旧 `ssh_hosts.json` 缺字段即关。
- 自动放行的调用弹一条 Info Toast「{agent} 在 {主机名} 上执行了一条命令」,**不含命令文本**,同主机合并(`push_toast_keyed`),并写日志。
- 面板日志来源必须是 `ssh`(`dozer_core::scope!(LOG, panel, "ssh")`);界面文案走 `crates/dozer-app/locales/panels/ssh/{en,zh-CN}.json`(`crate::i18n::panel_keyed*`);`scripts/check-i18n.sh` 必须过。
- `dozer-panel-ssh` 只依赖 `dozer-capability`、`serde`、`serde_json`、`schemars`,**不进共享 libs 的版本组**;`scripts/check-shared-deps.sh` 与 `scripts/check-mcp-deps.sh` 必须过。
- `tools_list_golden.json` 只能追加 `ssh_*` 条目,不得整体重生成;其余条目逐字不变。
- 字体、浮层、Toast 的既有规则同审批计划(确认框是独立窗口,不用 Toast 窗口交互)。

## Review Focus

- 命令输出含非法 UTF-8 或远超上限:不 panic、不乱码成多字节半截字符、截断标注正确。→ Task 4
- 命令在等 stdin(如 `cat`):必须因 EOF 立即结束,而不是挂到超时。→ Task 4
- 两台主机重名、或某台的 `name` 恰好等于另一台的 `id`:报错并列出候选,不静默选一台。→ Task 3
- `local_path` 经符号链接或 `..` 逃出项目根。→ Task 3、Task 8
- `ssh_sftp_write` 目标已存在且 `overwrite=false`;`ssh_sftp_read` 读到二进制文件。→ Task 7

---

### Task 1: `dozer-panel-ssh` 能力声明 crate

**Files:**
- Create: `crates/dozer-panel-ssh/Cargo.toml`、`crates/dozer-panel-ssh/src/lib.rs`(范本:`crates/dozer-git-log/`,`workspace.members = ["crates/*"]` 自动收录)
- Test: `crates/dozer-panel-ssh/src/lib.rs` 内联测试

**Interfaces:**
- Produces:
  - 参数类型(均 `Debug + Deserialize + JsonSchema`,`host: String` 必填):`ExecParams { host, command, timeout_secs: Option<u32> }`、`SftpListParams { host, path }`、`SftpReadParams { host, path, offset: Option<u64>, max_bytes: Option<u32> }`、`SftpWriteParams { host, path, content, overwrite: Option<bool> }`、`SftpRemoveParams { host, path }`、`SftpTransferParams { host, local_path, remote_path }`;`ssh_list_hosts` 无参数,用 `dozer_capability::NoParams`
  - 常量:`SSH_BUS_TIMEOUT_MS: u64 = 1_020_000`、`APPROVAL_WAIT_MS: u64 = 300_000`、`EXEC_TIMEOUT_DEFAULT_SECS: u32 = 60`、`EXEC_TIMEOUT_MAX_SECS: u32 = 600`、`OUTPUT_CAP_BYTES: usize = 65_536`、`OUTPUT_HEAD_BYTES: usize = 16_384`、`SFTP_READ_DEFAULT_BYTES: u32 = 262_144`、`SFTP_READ_MAX_BYTES: u32 = 1_048_576`、`PER_HOST_INFLIGHT: usize = 3`
  - `CapabilityToolSpec`:`LIST_HOSTS`、`EXEC`、`SFTP_LIST`、`SFTP_READ`、`SFTP_WRITE`、`SFTP_REMOVE`、`SFTP_UPLOAD`、`SFTP_DOWNLOAD`;`pub const SPECS: &[&CapabilityToolSpec]`;`decl.panel = "ssh"`、`decl.group = "ssh"`

- [ ] **Step 1: 写失败的测试**:`names_are_ssh_prefixed_and_in_this_order`(`ssh_list_hosts, ssh_exec, ssh_sftp_list, ssh_sftp_read, ssh_sftp_write, ssh_sftp_remove, ssh_sftp_upload, ssh_sftp_download`);`only_list_hosts_is_read_only_everything_else_needs_approval`;`mutating_flags_match_the_spec`(exec/write/remove/upload/download 为真,list/read 为假);`all_are_gui_parallel_and_cancellable`;`bus_timeout_covers_approval_plus_max_exec`(`SSH_BUS_TIMEOUT_MS > APPROVAL_WAIT_MS + EXEC_TIMEOUT_MAX_SECS as u64 * 1000`);`schemas_are_objects_with_host_required`(除 `list_hosts` 外 `required` 含 `host`)。
- [ ] **Step 2: 运行确认失败**:`cargo test -p dozer-panel-ssh` → crate 不存在。
- [ ] **Step 3: 实现** 声明与参数类型,描述文案写清默认值与上限、「审批后才执行」;依赖只许 Global Constraints 里那四个。
- [ ] **Step 4: 运行确认通过**:`cargo test -p dozer-panel-ssh`、`cargo clippy -p dozer-panel-ssh --all-targets`、`scripts/check-shared-deps.sh`、`scripts/check-mcp-deps.sh`。
- [ ] **Step 5: 提交**:`feat(ssh): add the dozer-panel-ssh capability declarations`

### Task 2: 主机的「允许 agent 自动执行」开关

**Files:**
- Modify: `crates/dozer-app/src/extensions/ssh.rs`(`SshHost`、`SshHostDraft`、`Message`、保存/编辑分支约 700–790 行、`host_form` 约 1234 行)、`crates/dozer-app/locales/panels/ssh/en.json` 与 `zh-CN.json`
- Test: `ssh.rs` 内联测试

**Interfaces:**
- Produces: `SshHost.agent_auto_approve: bool`;`SshHostDraft.agent_auto_approve: bool`;`ssh::Message::DraftAgentAutoApproveToggled(bool)`;`ssh::Message::AgentAutoApprove { project_id: i64, host_id: String }`(审批「批准并不再询问」的回调,经 `crate::app::Message::Ssh(..)` 发出)。**必须带 `project_id` 并按它路由到对应项目的 workspace**——`Message::Ssh(..)` 默认会落到「当前聚焦的项目」(`app/update/ssh_ui.rs` 的兜底分支),而主机是按项目存的,后台项目的请求会把标志写进错误的项目或丢掉;路由方式照 `TestConnectionResult` 的既有写法。
- i18n key:`form.agent_auto_approve`(开关标签)、`form.agent_auto_approve_hint`(风险说明:开启后 agent 可在这台主机上无人值守地执行任意命令)、`card.agent_auto_badge`(卡片小标记)。

- [ ] **Step 1: 写失败的测试**:`old_hosts_json_without_the_field_loads_as_off`;`editing_an_existing_host_keeps_its_flag`(编辑已有主机再保存,不重置为 false);`draft_toggle_flips_the_flag`;`agent_auto_approve_message_sets_the_flag_and_persists`(用既有的临时 `repo_path` 写盘读回);`unknown_host_id_is_ignored`;`agent_auto_approve_routes_to_the_named_project_not_the_focused_one`(两个项目,聚焦 A,对 B 的主机发消息,只有 B 的主机被置位)。
- [ ] **Step 2: 运行确认失败**:`cargo test -p dozer-app extensions::ssh` → 字段不存在。
- [ ] **Step 3: 实现** 字段、`#[serde(default)]`、表单里的开关行(默认关,旁边放风险说明)、主机卡片上对已开启者的小标记;`AgentAutoApprove` 把对应主机置真并 `persist_hosts`。`SaveHost` 重建 `SshHost` 时必须取自 draft 的该字段。
- [ ] **Step 4: 运行确认通过**:`cargo test -p dozer-app extensions::ssh`、`bash scripts/check-i18n.sh`、`cargo clippy -p dozer-app --all-targets`。
- [ ] **Step 5: 提交**:`feat(ssh): per-host switch letting agents run without asking`

### Task 3: 纯逻辑辅助(`extensions/ssh/agent.rs`)

**Files:**
- Create: `crates/dozer-app/src/extensions/ssh/agent.rs`(在 `ssh.rs` 里 `mod agent;` 登记)
- Modify: `crates/dozer-app/Cargo.toml`(加 `dozer-panel-ssh = { path = "../dozer-panel-ssh" }`——`cap_output` 要用它的 `OUTPUT_CAP_BYTES`/`OUTPUT_HEAD_BYTES` 常量,依赖在本任务加,不要等到 Task 5)
- Test: 同文件内联

**Interfaces:**
- Produces(`pub(crate)`):
  - `fn resolve_host<'a>(hosts: &'a [SshHost], key: &str) -> Result<&'a SshHost, HostLookupError>`;`enum HostLookupError { NotFound { candidates: Vec<(String, String)> }, Ambiguous { candidates: Vec<(String, String)> } }`(候选 = `(id, name)`);`impl HostLookupError { fn message(&self) -> String }`(列出候选)。规则:先按 `id` 精确匹配;否则按 `name` 精确匹配,唯一才返回,多个 → `Ambiguous`,0 → `NotFound`。
  - `fn clamp_timeout_secs(requested: Option<u32>) -> u32`
  - `struct CappedOutput { text: String, truncated: bool, omitted_bytes: usize }`;`fn cap_output(bytes: &[u8]) -> CappedOutput`(规则见 Global Constraints;在 UTF-8 字符边界上切,有损转换)
  - `fn check_local_path(project_root: &Path, local_path: &Path) -> Result<PathBuf, String>`(解析符号链接后必须在 `project_root` 内;只接受文件)
  - `fn host_key_message(err: &SshError) -> Option<String>`(未知/变更 key → 带前缀的固定文案,其余 `None`)

- [ ] **Step 1: 写失败的测试**:`resolve_by_id_wins_over_name`;`resolve_by_exact_name`;`duplicate_names_are_ambiguous_and_list_both`;`name_equal_to_another_hosts_id_resolves_by_id`(Review Focus 3);`missing_host_lists_candidates`;`clamp_timeout_defaults_and_bounds`(`None`→60,`0`→1,`9999`→600);`cap_output_keeps_head_and_tail_and_marks_the_gap`(70 000 字节输入 → 头 16 KiB + 尾 48 KiB、`omitted_bytes == 70000 - 65536`、`truncated`);`cap_output_small_input_is_untouched`;`cap_output_never_splits_a_multibyte_char`(用中文填充);`cap_output_replaces_invalid_utf8`(Review Focus 1);`local_path_inside_root_is_ok`;`local_path_with_dotdot_escaping_root_is_rejected`;`local_path_symlink_escaping_root_is_rejected`(Review Focus 4,用 `tempfile` + `std::os::unix::fs::symlink`);`local_path_directory_is_rejected`;`host_key_messages_have_the_expected_prefixes`。
- [ ] **Step 2: 运行确认失败**:`cargo test -p dozer-app extensions::ssh::agent` → 模块不存在。
- [ ] **Step 3: 实现** 以上函数,不依赖网络与 GUI。
- [ ] **Step 4: 运行确认通过**:同 Step 2 命令 + `cargo clippy -p dozer-app --all-targets`。
- [ ] **Step 5: 提交**:`feat(ssh): host lookup, output capping and local path checks for agent tools`

### Task 4: `run_exec`(在已连接的会话上执行命令)

**Files:**
- Modify: `crates/dozer-app/src/extensions/ssh/agent.rs`
- Create: `crates/dozer-app/src/extensions/ssh/test_server.rs`(`#[cfg(test)]`:进程内最小 `russh` 服务端——接受口令认证、`exec` 请求按命令内容返回预设的 stdout/stderr/退出码)
- Test: `agent.rs` 内联测试

**Interfaces:**
- Consumes: Task 3 的 `cap_output`、`clamp_timeout_secs`。
- Produces: `struct ExecOutcome { exit_code: Option<u32>, signal: Option<String>, stdout: String, stderr: String, truncated: bool, timed_out: bool, duration_ms: u64 }`(`Serialize`);`async fn run_exec<H: russh::client::Handler>(handle: &russh::client::Handle<H>, command: &str, timeout_secs: u32) -> Result<ExecOutcome, SshError>`——开 session channel、**不申请 PTY**、`exec` 后立即 `eof()`、分流 `Data` 与 `ExtendedData(ext=1)`、读到 `ExitStatus`/`ExitSignal`/Close;超时则关闭 channel 并返回 `timed_out: true`;`async fn ssh_exec_once(host: SshHost, password: Option<String>, command: String, timeout_secs: u32) -> Result<ExecOutcome, SshError>` = `handshake` + `run_exec`(薄封装,不单独自动化测试)。

- [ ] **Step 1: 写失败的测试**(经 `test_server` 起一台本机服务端,客户端用放行任何 key 的 `Handler`——生产用 `TestHandler`,二者都满足泛型 `H`):`run_exec_returns_stdout_stderr_and_exit_code`;`run_exec_reports_nonzero_exit_code`;`run_exec_closes_stdin_so_a_cat_does_not_hang`(服务端对 `cat` 读 stdin 直到 EOF 然后退出;断言在远小于超时的时间内返回,Review Focus 2);`run_exec_times_out_and_marks_timed_out`(服务端对 `sleep` 不返回;`timeout_secs=1`);`run_exec_caps_huge_output_and_marks_truncated`(服务端吐 200 000 字节);`run_exec_survives_invalid_utf8_output`(Review Focus 1)。若 `russh` 的服务端 API 在 0.62 里无法在合理工作量内搭出,**停下并以 BLOCKED 报告**,由控制者决定改用传输层 trait + 假实现。
- [ ] **Step 2: 运行确认失败**:`cargo test -p dozer-app extensions::ssh::agent::run_exec` → 函数不存在。
- [ ] **Step 3: 实现** `run_exec` 与 `ssh_exec_once`;`ExecOutcome` 序列化字段名与上面一致(MCP 返回值就是它)。
- [ ] **Step 4: 运行确认通过**:同 Step 2 命令;`cargo clippy -p dozer-app --all-targets`。
- [ ] **Step 5: 提交**:`feat(ssh): run a command on a connected host without a PTY`

### Task 5: 接入框架 + `ssh_list_hosts`

**Files:**
- Modify: `crates/dozer-mcp/Cargo.toml`(依赖 `dozer-panel-ssh`)、`crates/dozer-mcp/src/registry.rs`(`DECLS` 加 `ssh` 组,此任务只加 `LIST_HOSTS`)、`crates/dozer-mcp/src/features.rs`(`McpFeatures.ssh` 与 `all()`、`tool_names` 的 `groups`)、`crates/dozer-mcp/src/profile.rs` 若有按组裁剪的地方、`crates/dozer-mcp/tests/fixtures/tools_list_golden.json`(只追加)、`crates/dozer-app/src/capability_gui.rs`(`HANDLED`、`Plan::Ssh`、分发)
- Create: `crates/dozer-mcp/src/ssh_tools.rs`(模块在 `lib.rs` 登记,范本 `git_log_tools.rs`)
- Test: `ssh_tools.rs`、`capability_gui.rs` 内联测试;`crates/dozer-mcp/tests/features_gating.rs`

**Interfaces:**
- Consumes: Task 1 的 `SPECS`/`LIST_HOSTS`、`SSH_BUS_TIMEOUT_MS`;Task 3 的 `HostLookupError`。
- Produces:
  - `dozer-mcp`:`pub fn routes() -> Vec<ToolRoute<DozerMcpServer>>`;`async fn run_ssh_capability(server: &DozerMcpServer, spec: &CapabilityToolSpec, args: serde_json::Value, mutating: bool) -> Result<CallToolResult, McpError>`——解析项目与归属(用 `resolve_project_and_actor`,把 actor 填进 `CapabilityRequest.actor`)、`deadline_ms = now + SSH_BUS_TIMEOUT_MS`、`Concurrency::Parallel`、`run_capability`;失败结果映射为 `McpError`,消息以 `[<class>] ` 开头(如 `[denied] 用户拒绝了这次操作`),让 agent 能区分类别。**取消必须传到守护进程**:rmcp 只通过 `RequestContext.ct` 通知取消,`dozer-mcp` 里目前没人读它;`run_ssh_capability` 要把 `ct.cancelled()` 与 `run_capability` 竞速,取消时调用 `client.cancel_capability(project_id, &request_id)`(审批设计 §5.4 的前提:否则 agent 一按 Esc,确认框还开着、批准后命令照跑)。
  - GUI:`fn list_hosts_value(hosts: &[SshHost]) -> serde_json::Value`(每台:`id,name,host,port,username,auth`(`"password"`/`"private_key"`),`agent_auto_approve`;**无** `key_path`、无任何凭证)。

- [ ] **Step 1: 写失败的测试**:`list_hosts_value_has_no_credentials_or_key_path`(序列化文本里不含 `key_path`、`password`);`list_hosts_value_reports_auth_kind_and_flag`;`ssh_group_tools_appear_only_when_the_feature_is_on`(`features_gating.rs`);`run_ssh_capability_prefixes_failures_with_the_class`(对映射函数单测);`handled_covers_ssh_list_hosts`(沿用 `HANDLED` 一致性测试,不得放宽);`run_ssh_capability_cancels_the_daemon_request_when_the_call_is_cancelled`(用假 `Client`/可注入的取消信号断言发出了 `cancel_capability`);`hosts_are_loaded_with_the_workspace_not_only_when_the_ssh_panel_opens`(`ssh::reload_from_disk` 目前只在 SSH 面板激活时被调用,面板没打开过则 `ws.ssh.hosts()` 为空,所有调用都会报「找不到主机」;把加载挪到 workspace 载入时,并测之);golden 测试只多出 `ssh_list_hosts`。
- [ ] **Step 2: 运行确认失败**:`cargo test -p dozer-mcp -p dozer-app capability_gui ssh` → 缺符号。
- [ ] **Step 3: 实现** 注册、路由、`Plan::Ssh`(项目未载入 → `Fail(ProjectUnavailable, "项目尚未载入")`)、`list_hosts_value`。`tools_list_golden.json` 用 `UPDATE_GOLDEN=1` 只重生成该测试后**逐行核对 diff 只含 `ssh_list_hosts`**。
- [ ] **Step 4: 运行确认通过**:`cargo test -p dozer-mcp -p dozer-app`、`cargo clippy -p dozer-mcp -p dozer-app --all-targets`、`scripts/check-mcp-deps.sh`。
- [ ] **Step 5: 提交**:`feat(ssh): expose ssh_list_hosts to agents`

### Task 5b: 审批基础设施的跟进修补(SSH 的前置)

最终评审指出审批基础设施还差下面几处,SSH 工具是第一个会踩到它们的消费者,所以在 `ssh_exec` 之前先补(`feature/agent-approval` 合并之后做,改动落在 `dozer-app` 的审批代码里)。

**Files:** `crates/dozer-app/src/capability_gui.rs`、`crates/dozer-app/src/approval.rs`、`crates/dozer-panel-ssh/src/lib.rs`(只读常量)、对应内联测试
**Interfaces:**
- Produces:`GateAction` 增加 `RunAuto`(`Decision::Auto` 的结果),与未登记门禁的 `Run` 区分,让执行方能为自动放行的调用弹 Toast、写日志;审批结果上报在**守护进程不认识新类别**时的回退(见下);每项目待审批数量上限 `MAX_PENDING_PER_PROJECT: usize = 8`。
- [ ] **Step 1: 写失败的测试**:`auto_decision_is_distinguishable_from_an_ungated_run`;`report_falls_back_to_cancelled_with_the_same_message_when_the_daemon_rejects_the_new_class`(已在运行的旧 dozerd 解不了 `denied`/`approval_timeout`,上报被拒后 agent 要等满总线超时,这里 GUI 改用 `cancelled` + 同样的消息重报一次;用可注入的假上报函数断言重报发生且只发生一次);`enqueue_beyond_the_per_project_cap_fails_the_request`(`WAITERS_LIMIT` 是整个守护进程共 32 个等待槽,挂起的审批和 17 分钟的 SSH 调用会把它占满、挤掉浏览器与预览工具;超过上限时 `Fail(InvalidParams, "待审批的请求过多,请先处理确认框")`);`ssh_approval_wait_equals_the_approval_timeout`(`dozer_panel_ssh::APPROVAL_WAIT_MS == approval::APPROVAL_TIMEOUT.as_millis() as u64`,防止两处常量漂移);**日志不得带出口令与命令**:`russh` 在 `trace` 级别会把发出的原始数据包(含口令、命令)写进日志(`russh/src/session.rs`),而 `RUST_LOG=trace` 时我们的日志会落盘。在 `crates/dozer-core/src/log.rs` 构建 `EnvFilter` 的地方(约 364 行 `log::init`),无论 `RUST_LOG` 怎么设,都把 `russh`、`russh_sftp` 相关目标封顶在 `info`(把追加指令的逻辑抽成纯函数,例如 `fn clamp_secret_bearing_targets(filter: EnvFilter) -> EnvFilter`);测试 `russh_trace_is_never_enabled_even_with_rust_log_trace`(仿 `log.rs` 里现有的 `capture(filter, f)` 夹具:用 `trace` 过滤器 + 钳制后,发一条 `target: "russh::client"` 的 trace 事件,断言不出现;同时断言 `dozer::...` 的 trace 事件仍然出现,即没有误伤)。
- [ ] **Step 2: 运行确认失败**:`cargo test -p dozer-app approval capability_gui` → 缺符号。
- [ ] **Step 3: 实现** 上述三处与常量核对。
- [ ] **Step 4: 运行确认通过**:`cargo test -p dozer-app`、`cargo test -p dozer-app --features cef-browser`、`cargo clippy -p dozer-app --all-targets`、`bash scripts/check-log-scope.sh`。
- [ ] **Step 5: 提交**:`feat(approval): auto-run distinction, old-daemon fallback and a per-project pending cap`

### Task 6: `ssh_exec`(审批门禁 + 执行)

**Files:**
- Modify: `crates/dozer-app/src/extensions/ssh/agent.rs`(门禁与执行调度)、`crates/dozer-app/src/approval.rs`(`GATES` 登记)、`crates/dozer-app/src/capability_gui.rs`(`HANDLED`、`Plan::Ssh` 分发到执行)、`crates/dozer-mcp/src/registry.rs`、`crates/dozer-mcp/src/ssh_tools.rs`、`tools_list_golden.json`(只追加 `ssh_exec`)、`crates/dozer-app/locales/panels/ssh/{en,zh-CN}.json`
- Test: `agent.rs` 内联测试

**Interfaces:**
- Consumes: 审批计划的 `Gate`/`Decision`/`ApprovalAsk`/`ApprovalSummary`/`RememberOffer`/`GateContext`;Task 2 的 `Message::AgentAutoApprove`;Task 3、4。
- Produces: `fn decide(ctx: &GateContext<'_>) -> Decision`(`ssh_*` 共用,在 `agent.rs`):项目未载入 → `Fail(ProjectUnavailable, …)`;`host` 解析失败 → `Fail(InvalidParams, HostLookupError::message())`;主机 `agent_auto_approve` → `Auto`;否则 `Ask`,`ApprovalSummary`:标题「在 {主机名} 上执行命令」、字段 主机/`用户@地址:端口`/发起 agent、`detail = Some(命令全文)`,`remember = Some(RememberOffer { label: "批准并对这台主机不再询问", on_remember: Message::Ssh(ssh::Message::AgentAutoApprove { project_id: ctx.request.project_id, host_id: host.id.clone() }) })`;`GATES` 增加 `Gate { capability: "ssh_exec", decide }`;**执行绑定审批时展示的主机**:`decide` 解析出主机后,执行必须用同一份主机信息(按 `host.id` 重新取并核对 `host/port/username` 与展示时一致,不一致则失败并提示「主机配置在等待审批期间被修改」),不得按 `host` 参数的 `name` 重新查找;批准后、执行前先 `query_capability` 核对请求仍是 `Running`(见 Global Constraints);「批准并不再询问」生效后,队列里同一主机的其他待审请求要立刻按新设置重新判定(`Auto` 的直接放行),否则用户会被同一台主机再问一遍;`struct HostLimiter`(同主机在途数 ≤ `PER_HOST_INFLIGHT`,超出排队;纯结构,可单测);批准后的执行:`keyring_password` → **`clamp_timeout_secs(args.timeout_secs)` 钳制后**(`run_exec` 自己不钳制,传 0 会立刻超时)→ `ssh_exec_once` 外面包一层 **15 秒连接超时**(`tokio::time::timeout`;`run_exec` 的 `timeout_secs` 从通道打开才开始计时,不可达主机否则要等操作系统的 TCP 超时,超时回 `Fail(Timeout, "连接主机超时")`)→ `CapabilityResult::ok(ExecOutcome)`;同时把 `dozer-panel-ssh` 里 `ssh_exec` 的工具描述补一句「`exit_code` 为 null 表示退出状态未知(例如连接中断或超时),不代表成功;命令若在后台留下仍占用输出的子进程会一直等到超时,请把后台进程的输出重定向」,SSH 错误经 `host_key_message` 等映射成带前缀的失败消息。

- [ ] **Step 1: 写失败的测试**:`decide_asks_by_default`;`decide_auto_when_the_host_is_flagged`;`decide_fails_with_candidates_for_an_ambiguous_host`;`decide_fails_when_the_project_is_not_loaded`;`ask_summary_shows_the_whole_command_and_the_host`;`ask_offers_remember_that_targets_this_host`;`host_limiter_allows_three_then_queues`;`host_limiter_releases_on_drop`;`ssh_errors_map_to_prefixed_messages`;`exec_clamps_the_timeout_before_running`(对把 `Option<u32>` 变成传给 `run_exec` 的秒数的那个函数断言 0→1、None→60、9999→600);`connect_phase_is_bounded`(用一个永不应答的本地监听端口调用带超时的握手包装,断言在上限附近以 Timeout 失败而不是挂住;上限在测试里可注入成很小的值);`exec_description_says_null_exit_code_means_unknown`;`auto_approved_calls_use_a_keyed_toast_without_the_command_text`(对生成 Toast 文案的纯函数断言文案里不含命令)。审批计划留下的门禁一致性测试(`every_needs_approval_gui_capability_has_a_gate`)此时应自然通过。
- [ ] **Step 2: 运行确认失败**:`cargo test -p dozer-app extensions::ssh::agent` → 缺符号。
- [ ] **Step 3: 实现** 门禁、限流、执行调度(`tokio` 任务内执行,结果经 `report_capability_result` 回报,同既有写法);自动放行时(`GateAction::RunAuto`,Task 5b)`push_toast_keyed` 与日志(不含命令);同时给 `Decision::Fail`/`Auto` 补一条 `approval` 日志(capability、panel、host id,不含命令),自动放行的调用必须可审计;`registry.rs` 加 `EXEC`,golden 只追加。
- [ ] **Step 4: 运行确认通过**:`cargo test -p dozer-mcp -p dozer-app`、`cargo clippy -p dozer-mcp -p dozer-app --all-targets`、`bash scripts/check-i18n.sh`、`bash scripts/check-log-scope.sh`。
- [ ] **Step 5: 提交**:`feat(ssh): ssh_exec behind the approval gate`

### Task 6b: 自动放行的信任移出项目目录(Task 6 评审的安全修订)

**背景:** Task 6 的评审指出:自动放行标志存在 `<项目>/.dozer/ssh_hosts.json`,任何能改项目文件的 agent(或克隆来的仓库)都能写 `"agent_auto_approve": true`,下次 `reload_from_disk` 后该主机就成了 `Decision::Auto`——agent 自己批准自己。规格 §5.2「数据」已修订(信任存用户级信任库)。本任务落实它,**必须在 Task 7/8 之前完成**(它们复用同一个 `decide`)。

**Files:** Create `crates/dozer-app/src/extensions/ssh/trust.rs`(`mod trust;` 登记);Modify `crates/dozer-app/src/extensions/ssh.rs`(`SshHost`、`WorkspaceState` 加载/保存、`AgentAutoApprove` 与表单开关)、`crates/dozer-app/src/extensions/ssh/agent.rs`(`decide`、`bound` 指纹复用)、`crates/dozer-app/locales/panels/ssh/{en,zh-CN}.json`(风险说明文案补一句「该设置保存在本机用户目录,不随项目」)、对应测试。

**Interfaces:**
- Produces:`struct TrustStore`(`TrustStore::at(path: PathBuf)`、`TrustStore::in_state_dir()`(= `dozer_core::paths::state_dir().join("ssh_agent_trust.json")`));`is_trusted(&self, project_id: i64, host_id: &str, fingerprint: &str) -> bool`;`set_trusted(&mut self, project_id, host_id, fingerprint, trusted: bool) -> std::io::Result<()>`(原子写:临时文件 + rename,权限 0600);`forget_host(&mut self, project_id, host_id) -> io::Result<()>`。`pub(crate) fn host_fingerprint(host: &SshHost) -> String`(Task 6 已有的指纹函数,搬到这里或复用,**一个定义**)。`SshHost.agent_auto_approve` 改为 `#[serde(skip)]`(只在内存里,加载主机列表后由信任库填充,从不写回项目文件)。`ssh::Message::AgentAutoApprove { project_id, host_id, fingerprint }`(新增 `fingerprint`)。

- [ ] **Step 1: 写失败的测试**:`a_flag_written_into_ssh_hosts_json_is_ignored`(项目文件里 `"agent_auto_approve": true` 的主机加载后仍是关,`decide` 返回 `Ask`——这是本任务的核心回归测试);`saving_hosts_never_writes_the_flag_into_the_project_file`;`trust_survives_a_reload_when_the_fingerprint_matches`;`editing_the_host_address_revokes_trust`(改 host/port/username/认证方式任一项后 `is_trusted` 为假,主机显示为关);`renaming_the_host_keeps_trust`(只改 `name` 不撤销——指纹不含 `name`;如果现有指纹含 `name` 则按规格「id、host、port、username、认证方式」修正);`deleting_a_host_forgets_its_trust`;`trust_is_per_project`(同 host id 在两个项目里互不影响);`remember_with_a_stale_fingerprint_does_not_grant_trust`(Task 6 评审 Important 1:对话框展示的是旧地址、主机已被改成新地址时点「批准并不再询问」,信任库不得写入新配置;本次命令因 `bound` 不符被拒);`trust_file_is_written_atomically_with_private_permissions`(0600);`a_corrupt_trust_file_means_nothing_is_trusted`(解析失败按「全不信任」,不 panic、不覆盖用户文件之外的东西)。
- [ ] **Step 2: 运行确认失败**:`cargo test -p dozer-app extensions::ssh` → 缺符号/行为不符。
- [ ] **Step 3: 实现** 信任库、`serde(skip)`、加载时填充(`state_for_project`/`reload_from_disk` 之后统一应用信任库)、表单开关与 `AgentAutoApprove` 写信任库、`delete` 清除、`decide` 沿用 `host.agent_auto_approve`(现在来自信任库)。信任库路径可注入以便测试(不得在测试里碰真实用户目录)。
- [ ] **Step 4: 运行确认通过**:`cargo test -p dozer-app -p dozer-mcp -p dozer-core -p dozerd -p dozer-model -p dozer-client`、`cargo test -p dozer-app --features cef-browser`、`cargo clippy --workspace --all-targets`、`bash scripts/check-i18n.sh`、`bash scripts/check-log-scope.sh`。
- [ ] **Step 5: 提交**:`fix(ssh): keep the agent auto-approve trust out of the project directory`

### Task 7: SFTP 第一批(列目录、读、写)

**Files:**
- Modify: `crates/dozer-app/src/extensions/ssh/sftp.rs`(新增可复用的 `list_dir`/`read_text`/`write_text`)、`crates/dozer-app/src/extensions/ssh/agent.rs`(三个工具的摘要与执行)、`approval.rs`(`GATES`)、`capability_gui.rs`(`HANDLED`)、`registry.rs`、`ssh_tools.rs`、golden(只追加)、locales
- Test: `sftp.rs`、`agent.rs` 内联测试

**Interfaces:**
- Consumes: Task 3、6;现有 `open_sftp_session(host, password) -> Result<(Handle<TestHandler>, SftpSession), SshError>`。
- Produces(`pub(crate)`):`async fn list_dir(sftp: &SftpSession, path: &str) -> Result<Vec<RemoteEntryInfo>, String>`(`RemoteEntryInfo { name, kind: "file"|"dir"|"symlink"|"other", size: u64, modified_unix: Option<i64> }`);`async fn read_text(sftp, path, offset: u64, max_bytes: u32) -> Result<ReadOutcome, String>`(`ReadOutcome { text, offset, bytes_read, eof: bool }`;非 UTF-8 → `Err("binary or non-UTF-8 file")`);`async fn write_text(sftp, path, content: &str, overwrite: bool) -> Result<WriteOutcome, String>`(目标已存在且 `!overwrite` → `Err`,不写;`WriteOutcome { bytes_written }`)。各工具的 `ApprovalSummary`:`list`/`read` 标题含「列目录/读取」+路径;`write` 另含字节数与 `overwrite`;**审批前不连接主机**。

**先拆文件(本任务的第一个提交,纯重构、行为不变):** Task 6 评审指出 `extensions/ssh/agent.rs` 已经 1,400 多行(主机解析、门禁 `decide`、调度/限流、`run_exec`、路径检查混在一起)。在加 SFTP 之前把它按职责拆成同目录下的模块(例如 `agent/lookup.rs` 主机解析与路径检查、`agent/gate.rs` 审批摘要与 `decide`、`agent/exec.rs` 命令执行与限流),`agent.rs` 只留 `mod` 声明与对外 `pub(crate)` 重新导出;**只搬代码,不改行为**,拆完全部既有测试原样通过(测试随它们测的代码一起搬),再继续本任务。

- [ ] **Step 1: 写失败的测试**:`read_text_rejects_non_utf8`(Review Focus 5);`read_text_respects_offset_and_max_bytes`;`read_text_marks_eof`;`write_text_refuses_to_overwrite_by_default`(Review Focus 5);`write_text_overwrites_when_asked`;`write_summary_shows_size_and_overwrite_flag`;`list_summary_names_the_path`;`sftp_tools_share_the_ssh_decide_gate`(三个名字都在 `GATES` 且用同一个 `decide`)。`list_dir`/`read_text`/`write_text` 的网络行为没有现成的假 `SftpSession` 可用时,把「是否存在/是否 UTF-8/偏移截取」抽成纯函数并测纯函数,网络路径由 Task 9 人工验收覆盖。
- [ ] **Step 2: 运行确认失败**:`cargo test -p dozer-app extensions::ssh` → 缺符号。
- [ ] **Step 3: 实现** 三个函数(用 `russh-sftp` 的 `read_dir`/`open`/`create` 等,不复制 `route` 里的 UI 逻辑)、门禁登记、MCP 注册;golden 只追加这三条。
- [ ] **Step 4: 运行确认通过**:同 Task 6 的四条命令。
- [ ] **Step 5: 提交**:`feat(ssh): sftp list, read and write tools`

### Task 8: SFTP 第二批(删除、上传、下载)

**Files:** 同 Task 7 涉及的文件。
- Test: `agent.rs`、`sftp.rs` 内联测试

**Interfaces:**
- Consumes: Task 3 的 `check_local_path`;Task 7。
- **下载目标的本地检查(Task 6b 评审的提醒)**:`check_local_path` 要求路径已存在,下载目标通常还不存在,需要单独的 `check_local_destination`:规范化**父目录**(必须在项目根内)、拒绝最后一个路径分量是符号链接(否则 `ssh_sftp_download` 可借符号链接把内容写进信任文件或其他项目外文件)、拒绝目标是目录、拒绝目标路径等于信任文件。同样要有同前缀兄弟目录、`..`、符号链接最后分量、已存在目录的测试。
- Produces:`async fn remove_path(sftp, path) -> Result<(), String>`(文件用 `remove_file`,目录用 `remove_dir`,非空目录报错,**不递归**);`async fn upload_file(sftp, local: &Path, remote_path: &str) -> Result<u64, String>`、`async fn download_file(sftp, remote_path: &str, local: &Path) -> Result<u64, String>`(**单文件**;现有 `upload`/`download` 的目录递归不暴露)。摘要:删除含路径;上传/下载同时显示本地路径与远端路径。`local_path` 先经 `check_local_path`,失败 → `Fail(InvalidParams, …)` **在审批之前**(`decide` 里做,不弹框)。

- [ ] **Step 1: 写失败的测试**:`decide_rejects_a_local_path_outside_the_project_before_asking`(Review Focus 4);`decide_rejects_a_directory_local_path`;`remove_summary_names_the_path`;`transfer_summary_shows_both_paths`;`remove_refuses_a_non_empty_directory`(抽成纯判定函数测)。
- [ ] **Step 2: 运行确认失败**:`cargo test -p dozer-app extensions::ssh` → 缺符号。
- [ ] **Step 3: 实现** 三个函数、`decide` 里的 `local_path` 预检(`GateContext.workspace` 提供项目根)、登记、MCP 注册;golden 只追加三条。
- [ ] **Step 4: 运行确认通过**:同 Task 6 的四条命令。
- [ ] **Step 5: 提交**:`feat(ssh): sftp remove, upload and download tools`

### Task 9: 验收清单、真实 agent 验证与文档

**Files:**
- Create: `docs/superpowers/specs/2026-12-22-ssh-agent-tools-acceptance.md`
- Modify: `CLAUDE.md`(「关键裁决」加一条:SSH 工具经审批门禁、凭证不出 GUI、`dozer-panel-ssh` 不进共享 libs、新增 `ssh_*` 工具必须登记 `GATES` 与 `HANDLED`)、`docs/user_guide/`(若有 SSH 面板说明,补一节「让 agent 使用主机」,没有则不新建)

- [ ] **Step 1:** 写人工验收清单(对**真实主机**逐项勾选):列主机;`ls`;带 stderr 与非零退出码;超时命令;等待输入的命令(应立即失败);超大输出;未知 host key;变更 host key;拒绝;5 分钟超时未审批;「批准并不再询问」后再次调用不弹框;自动放行时出现不含命令的 Toast;SFTP 列/读/写(含 `overwrite=false` 冲突)/删/上传/下载(含越界 `local_path`、目录 `local_path`);GUI 关闭后调用得到 `provider_unavailable`。
- [ ] **Step 2:** 按清单走一遍并把结果记在清单文件末尾;至少用一个真实 agent(Claude Code)完成一个小任务(列主机 → 查一个日志 → 遇到确认框 → 拒绝一次后它能合理收尾),并记下 Codex/opencode 的审批超时与客户端工具超时的实测结果(审批设计 §8 的风险)。
- [ ] **Step 3:** 更新 `CLAUDE.md` 与用户指南。
- [ ] **Step 4: 运行确认通过**:`cargo test -p dozer-app -p dozer-mcp -p dozer-panel-ssh -p dozerd`、`cargo test -p dozer-app --features cef-browser`、`cargo clippy --all-targets`、`bash scripts/check-i18n.sh`、`scripts/check-shared-deps.sh`。
- [ ] **Step 5: 提交**:`docs(ssh): acceptance checklist and guidance for agent SSH tools`

## 自检记录

- **Spec 覆盖**:§5.1 工具表 → Task 1/5/6/7/8;§5.2 审批接入(决策、摘要、记住、表单开关、数据、Toast)→ Task 2/6/7/8;§5.3 凭证与 host key → Task 3/6;§5.4 并发与超时 → Task 1(常量)、Task 6(限流);§5.5 代码位置 → Task 1/5;§6 测试与验收 → Task 4(进程内服务端)、Task 9;§8 风险(客户端工具超时)→ Task 9 Step 2 实测。
- **相对 spec 收紧了一点**(请审阅时看):第一版 `ssh_sftp_upload`/`download` **只传单个文件**,目录一律 `invalid_params`(spec 把「是否允许目录」留给实现者,这里直接定死,避免递归传输失控);`local_path` 的越界检查放进 `decide`,在**审批之前**拒绝,不让用户去批准一个注定失败的请求。
- **有一项我无法在写计划时确认**:`russh` 0.62 的服务端 API 能否在合理工作量内搭出 Task 4 要的进程内测试服务端。已在 Task 4 里写明搭不出就 BLOCKED 上报,由控制者改用传输层 trait + 假实现,而不是让实现者自行降低测试标准。
