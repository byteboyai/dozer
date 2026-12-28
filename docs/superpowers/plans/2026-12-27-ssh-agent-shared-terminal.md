# SSH agent 借用已建立连接(共享终端)Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** agent 的 `ssh_*` 工具只使用用户已连上的连接;`ssh_exec` 把命令输入到用户眼前的终端;agent 路径不读钥匙串、不建连接。

**Architecture:** SSH 页签任务在握手成功后把连接以 `Weak` 登记到工作区的 `LiveConns`,SFTP 类工具在其上开新通道,页签任务结束即失效。`ssh_exec` 在 GUI 线程做检查并写入终端,由 `term_output` 把输出与屏幕状态推给一个后台收集器,收集器判断完成并回报。

**Tech Stack:** Rust, russh / russh-sftp, tokio, alacritty_terminal(经 `dozer-panel-term`)。

**Spec:** `docs/superpowers/specs/2026-12-27-ssh-agent-shared-terminal-design.md`

## Global Constraints

- 在独立分支/worktree 上做(`ssh-agent-shared-terminal`),不直接在 `main` 上改;提交信息末尾带会话给定的署名行。
- `ssh_*` 任何调用都不发起连接、不读钥匙串、不加载私钥;不向远端注入标记或脚本。
- 除 `ssh_list_hosts` 外,每个 `ssh_*` 工具都在 `approval::GATES` 与 `capability_gui.rs` 的 `HANDLED` 登记。
- 错误以消息前缀表示,不新增线上错误类别:`[not_connected]`、`[terminal_busy]`、`[no_command]`。
- 静默判定 1 秒;`timeout_secs` 默认 60、上限 600;输出沿用 `OUTPUT_CAP_BYTES`/`OUTPUT_HEAD_BYTES`。
- `exit_code` 固定 `null`;stdout/stderr 合并。
- 日志、确认框以外的 Toast 不含命令与输出;日志走 `dozer_core::log_*!`。
- agent 可见文案中文;界面文案走 `crate::i18n`(`SSH_OWNER`)。

## Review Focus

- 提示符右侧有 RPROMPT 或自动建议灰字:应拒绝输入并说明原因,而不是硬敲进去(Task 1)。
- 持续刷屏的命令(`tail -f`、`yes`):到超时返回 `completed: false`,内存有上限(Task 2)。
- 命令停在读输入(`cat`、`read x`):不算完成,下一条 `ssh_exec` 被拒(Task 1、5)。
- 等待中连接断开或页签被关:立即返回错误,不挂到超时(Task 2、4)。
- 用户敲了字又退格删光:仍按“有未提交输入”拒绝,提示按 Ctrl-U(Task 1)。

---

### Task 1: 终端屏幕状态与发送前判定

**Files:**
- Modify: `crates/dozer-panel-term/src/model.rs`
- Create: `crates/dozer-app/src/extensions/ssh/agent/terminal_guard.rs`
- Modify: `crates/dozer-app/src/extensions/ssh/agent.rs`(`mod terminal_guard;`)

**Interfaces:**
- Produces:
  - `TerminalModel::alt_screen(&self) -> bool`
  - `TerminalModel::cursor_line(&self) -> (String, String)`:活动屏幕光标行的(光标前文本, 光标起到行尾文本),不受回滚视图影响
  - `check_command(command: &str) -> Result<(), &'static str>`
  - `line_dirty_after(previous: bool, bytes: &[u8]) -> bool`
  - `is_shell_prompt(before: &str, after: &str) -> bool`
  - `is_waiting_for_input(before: &str) -> bool`

- [ ] **Step 1: 写失败测试**

```rust
// model.rs
#[test]
fn cursor_line_and_alt_screen() {
    let mut t = TerminalModel::new(40, 5);
    let _ = t.feed(b"host$ ls\x1b[2D");
    assert_eq!(t.cursor_line(), ("host$ ".into(), "ls".into()));
    assert!(!t.alt_screen());
    let _ = t.feed(b"\x1b[?1049h");
    assert!(t.alt_screen());
}

// terminal_guard.rs
#[test]
fn command_must_be_one_line_without_control_chars() {
    assert!(check_command("ls -la /tmp; echo $?").is_ok());
    assert!(check_command("echo 中文").is_ok());
    for bad in ["", "   ", "ls\n", "a\rb", "a\tb", "a\x1b[Ab", "a\x03", "a\u{2028}b", "a\u{85}b"] {
        assert!(check_command(bad).is_err(), "{bad:?}");
    }
}
#[test]
fn line_is_clean_only_after_enter_ctrl_c_or_ctrl_u() {
    assert!(line_dirty_after(false, b"r"));
    assert!(line_dirty_after(true, b"\x7f"));       // 退格删光仍算脏
    assert!(line_dirty_after(false, b"\x1b[A"));    // 历史回溯
    assert!(line_dirty_after(false, b"ls\rrm "));   // 多行粘贴停在半行
    for clean in [&b"\r"[..], b"\x03", b"\x15", b"ls\r"] {
        assert!(!line_dirty_after(true, clean));
    }
    assert!(line_dirty_after(true, b""));
}
#[test]
fn shell_prompt_shape() {
    for ok in ["host$ ", "root@h:/# ", "h% ", "PS C:\\> ", "$"] {
        assert!(is_shell_prompt(ok, ""), "{ok}");
    }
    assert!(!is_shell_prompt("host$ rm", ""));          // 行上有内容
    assert!(!is_shell_prompt("host$ ", "[main]"));      // RPROMPT / 建议灰字
    for no in ["Password: ", "Continue? [y/N] ", "", "   "] {
        assert!(!is_shell_prompt(no, ""), "{no}");
    }
}
#[test]
fn input_prompts_are_recognised() {
    for ok in ["[sudo] password for a: ", "Enter passphrase for key 'x':", "密码：", "Proceed? [y/N] ", "(yes/no)? "] {
        assert!(is_waiting_for_input(ok), "{ok}");
    }
    assert!(!is_waiting_for_input("host$ "));
}
```

- [ ] **Step 2:** `cargo test -p dozer-panel-term cursor_line` 与 `cargo test -p dozer-app terminal_guard`,预期编译失败。
- [ ] **Step 3: 实现。** `is_shell_prompt`:`after.trim()` 为空,且 `before.trim_end()` 以 `$ # % >` 之一结尾。`check_command` 拒绝 `char::is_control` 以及 U+2028/U+2029,和全空白。
- [ ] **Step 4:** 上述测试通过。
- [ ] **Step 5:** `git commit -m "feat(ssh): terminal state checks for agent input"`

### Task 2: 输出收集器

**Files:**
- Create: `crates/dozer-app/src/extensions/ssh/agent/terminal_run.rs`
- Modify: `crates/dozer-app/src/extensions/ssh/agent/exec.rs`(`StreamBuffer`、`CappedOutput` 改 `pub(super)`)

**Interfaces:**
- Consumes: Task 1 的 `is_shell_prompt`、`is_waiting_for_input`
- Produces:

```rust
pub(crate) struct Screen { pub before: String, pub after: String, pub alt: bool }
pub(crate) enum RunEvent { Output { bytes: Vec<u8>, screen: Screen }, UserInput }
pub(crate) struct RunReport { pub completed: bool, pub waiting_for_input: bool,
    pub user_interfered: bool, pub output: String, pub truncated: bool }
pub(crate) struct RunClosed; // 事件发送端已丢弃
pub(crate) fn run_channel() -> (mpsc::UnboundedSender<RunEvent>, TerminalRun);
impl TerminalRun {
    pub(crate) async fn collect(&mut self, timeout: Duration) -> Result<RunReport, RunClosed>;
    pub(crate) fn finished(&self) -> bool;
}
pub(crate) fn strip_control(bytes: &[u8]) -> String;
```

- [ ] **Step 1: 写失败测试**(`#[tokio::test(start_paused = true)]`,辅助函数 `out(bytes, before)` 造事件)
  - `completes_after_quiet_at_a_prompt`:发 `"ls\r\n"`、`"a b\r\nh$ "`(before=`"h$ "`)→ `completed`,`output == "ls\na b\nh$ "`。
  - `echo_alone_is_not_completion`:只有不含 `\n` 的回显,即使 before 像提示符 → `timeout=3s` 后 `completed == false`。
  - `waiting_for_input_returns_early`:`"sudo x\r\n[sudo] password for a: "` → 1 秒后 `waiting_for_input`,`completed == false`。
  - `alt_screen_never_completes`。
  - `endless_output_times_out_and_is_capped`:推 200_000 字节 → `completed == false`、`truncated`、`output.len() <= OUTPUT_CAP_BYTES + 200`。
  - `second_collect_returns_only_new_output`。
  - `user_input_sets_interfered`。
  - `dropped_sender_is_an_error_immediately`:drop 发送端 → `Err(RunClosed)`,虚拟时间推进小于 `timeout`。
  - `strip_control_removes_escapes`:`b"\x1b[31mred\x1b[0m\r\n\x1b]0;t\x07ab\x08c"` → `"red\nac"`。
- [ ] **Step 2:** `cargo test -p dozer-app terminal_run`,预期失败。
- [ ] **Step 3: 实现。** 完成条件:本次运行出现过 `\n`、最后一个 `Screen` 非 alt 且 `is_shell_prompt`,之后 1 秒无事件。
- [ ] **Step 4:** 测试通过。 - [ ] **Step 5:** `git commit -m "feat(ssh): collect agent command output from the shared terminal"`

### Task 3: 连接登记表,页签任务登记

**Files:**
- Create: `crates/dozer-app/src/extensions/ssh/live.rs`
- Modify: `extensions/ssh.rs`(`pub(crate) mod live;`)、`workspace/state.rs`(字段 `ssh_live: LiveConns`;`spawn_ssh_tab`、`spawn_sftp_tab`、`close_ssh_tab`)

**Interfaces:**
- Produces:

```rust
pub(crate) type PanelHandle = russh::client::Handle<super::TestHandler>;
pub(crate) struct LiveConns<H = PanelHandle> { .. }   // Default
pub(crate) struct LiveWriter<H = PanelHandle> { .. }  // 由页签任务持有,丢弃即失效
pub(crate) struct Conn<H = PanelHandle> { pub handle: Arc<H>, pub closed: watch::Receiver<()> }
impl<H> LiveConns<H> {
    pub(crate) fn open(&mut self, host_id: &str, kind: SshTabKind, fingerprint: String) -> LiveWriter<H>;
    pub(crate) fn remove(&mut self, host_id: &str, kind: SshTabKind);
    pub(crate) fn connection(&self, host_id: &str, fingerprint: &str) -> Option<Conn<H>>; // 终端优先,其次 SFTP
    pub(crate) fn terminal_instance(&self, host_id: &str, fingerprint: &str) -> Option<u64>; // 每次 open 递增
}
impl<H> LiveWriter<H> { pub(crate) fn connected(&self, handle: &Arc<H>); }
```

- [ ] **Step 1: 写失败测试**(用 `LiveConns<()>`):握手前查不到;`connected` 后查得到;丢弃 writer 或 `Arc` 后查不到;指纹不同查不到;`remove` 后查不到;重开后 `terminal_instance` 变化;终端与 SFTP 都在时取终端;`closed.changed()` 在 writer 丢弃时返回 `Err`。
- [ ] **Step 2:** `cargo test -p dozer-app ssh::live`,预期失败。
- [ ] **Step 3: 实现**,并在两个页签任务里:spawn 前 `open(..., host_fingerprint(&host))`,握手成功后 `Arc::new(handle)` 并 `connected`,writer 与 `Arc` 活到任务结束;终端页签要在 `TabAttached` 之后(shell 就绪)才 `connected`。`close_ssh_tab` 调 `remove`。
- [ ] **Step 4:** `cargo test -p dozer-app ssh` 通过。 - [ ] **Step 5:** `git commit -m "feat(ssh): register live panel connections"`

### Task 4: agent 只用现有连接,删除拨号路径

**Files:**
- Modify: `extensions/ssh/agent/dispatch.rs`、`gate.rs`、`lookup.rs`、`agent.rs`、`capability_gui.rs`(`spawn_ssh_job`、`run_ssh_capability`)

**Interfaces:**
- Consumes: Task 3 的 `LiveConns`、`Conn`
- Produces:
  - `pub(crate) const NOT_CONNECTED: &str = "[not_connected] 这台主机没有打开的连接:请让用户在 Dozer 的 SSH 面板里连接后再试";`
  - `prepare_job(request, hosts, scope, bound, config_epoch, live: &LiveConns) -> Result<Job, String>`,`Job` 携带 `Conn`
  - `run_job(job, limiter, query, run)`(去掉 `password` 参数),`run: FnOnce(Arc<PanelHandle>, Action) -> impl Future<Output = Result<Value, JobError>>`(测试里对 handle 泛型)
  - `JobError::ConnectionClosed`,结果文案 `"[not_connected] 连接已关闭,操作中止"`
  - `decide_for(..)` 增加参数 `connected: &dyn Fn(&SshHost) -> Option<u64>`(终端实例号;SFTP 调用里只看是否有任一连接)

- [ ] **Step 1: 写失败测试**
  - `gate_fails_without_a_connection`:免确认主机与普通主机都得到 `Decision::Fail(InvalidParams, m)` 且 `m.starts_with("[not_connected]")`,不弹框。
  - `exec_bound_includes_terminal_instance`:两个实例号得到不同 `bound`;旧 `bound` 在新实例上复判为 `Fail`。
  - `exec_needs_a_terminal_not_just_sftp`。
  - `job_aborts_when_the_connection_closes`:`run` 永不返回,drop writer → 结果为 `[not_connected] 连接已关闭`。
  - `dialog_no_longer_shows_key_file_fields`。
  - `agent_modules_never_dial`:读 `agent.rs`、`agent/*.rs`、`capability_gui.rs` 源码的非测试部分,断言不含 `keyring_password`、`handshake`、`russh::client::connect`、`.load(password`。
- [ ] **Step 2:** `cargo test -p dozer-app ssh::agent`,预期失败。
- [ ] **Step 3: 实现。** 删除 `connect_and_run`、`load_credential`、`agent_client_config`、`CONNECT_TIMEOUT`、`ConnectTimeout`、`KEY_NOT_FOUND` 检查与确认框私钥字段,及只测它们的测试(`key_trust_tests` 里仍适用于信任判定的保留)。执行与连接关闭用 `tokio::select!`。`ssh_exec` 本任务暂时仍走独立通道,Task 5 替换。
- [ ] **Step 4:** `cargo test -p dozer-app` 与 `cargo clippy -p dozer-app --all-targets` 通过。 - [ ] **Step 5:** `git commit -m "feat(ssh)!: agent tools reuse the user's connection only"`

### Task 5: `ssh_exec` 敲进终端,新增 `ssh_terminal_wait`

**Files:**
- Modify: `crates/dozer-panel-ssh/src/lib.rs`、`crates/dozer-mcp/tests/{registry,features_gating}.rs`
- Modify: `workspace/state.rs`、`app/update.rs`(`term_output`)、`capability_gui.rs`、`approval.rs`、`extensions/ssh/agent/{gate,exec}.rs`

**Interfaces:**
- Consumes: Task 1–4 全部
- Produces:
  - `dozer_panel_ssh::TerminalWaitParams { host: String, timeout_secs: Option<u32> }`,`TERMINAL_WAIT`(`ssh_terminal_wait`,`NeedsApproval`,`mutating=false`),`SPECS` 中排在 `ssh_exec` 之后
  - `Workspace` 字段 `ssh_line_dirty: HashMap<String, bool>`、`ssh_runs: HashMap<String, ActiveRun>`;`ActiveRun { events: UnboundedSender<RunEvent>, run: Arc<tokio::sync::Mutex<TerminalRun>>, instance: u64 }`
  - `Workspace::ssh_agent_type(&mut self, io, host_id: &str, command: &str) -> Result<Arc<tokio::sync::Mutex<TerminalRun>>, String>`
  - 纯函数 `may_type(state: &TypeCheck) -> Result<(), String>`,`TypeCheck { alive, alt, dirty, screen: (String, String), awaited: bool }`
  - `ssh_list_hosts` 每项增加 `connected: bool`、`has_terminal: bool`
  - 结果 JSON:`{completed, waiting_for_input, user_interfered, output, truncated, exit_code: null}`

- [ ] **Step 1: 写失败测试**
  - `may_type_refuses_each_condition`:死页签、alt、脏行(文案含 `Ctrl-U`)、非提示符、`awaited` 各返回以 `[terminal_busy]` 开头的错误;全部满足时 `Ok`。
  - `agent_type_writes_command_and_carriage_return`:用现有 `TabBackend::Custom` 测试装置,收到的字节恰为 `b"ls -la\r"`;拒绝时收到零字节。
  - `user_keys_mark_the_line_dirty_and_notify_the_run`:`ssh_send_input` 改 `&mut self`。
  - `terminal_replies_do_not_mark_dirty`。
  - `wait_gate_is_auto_only_with_a_run`:有同实例的 `ActiveRun` → `Auto`,否则 `Fail`,消息以 `[no_command]` 开头(命令已审批过,等待不发字节)。
  - `exec_dialog_shows_prompt_line_and_shared_terminal_note`。
  - `list_hosts_reports_connection_state`,且仍不含 `password`/`key_path`。
  - `dozer-panel-ssh`:工具名顺序含 `ssh_terminal_wait`;`EXEC.description` 含“用户的终端”“没有退出码”“; echo $?”“completed”“waiting_for_input”,不再含 “stderr”。
- [ ] **Step 2:** `cargo test -p dozer-app -p dozer-panel-ssh -p dozer-mcp`,预期失败。
- [ ] **Step 3: 实现。** `ssh_exec` 在 `run_ssh_capability` 内同步调 `ssh_agent_type`(检查与写入之间不让出 GUI 线程),`bound` 里的实例号须等于当前值;写入前 `scroll_to_bottom`;后台任务 `run.lock().collect(timeout)` 后回报,`RunClosed` → `[not_connected]`。`awaited` 用 `try_lock` 失败判断。`term_output` 对 SSH 页签在 `feed` 之后推 `RunEvent::Output`。新页签与关页签清掉该主机的 dirty 与 run。删除 `run_exec` 及其测试。
- [ ] **Step 4:** 上述 crate 测试与 `cargo clippy --all-targets` 通过。 - [ ] **Step 5:** `git commit -m "feat(ssh)!: ssh_exec types into the user's terminal"`

### Task 6: 旧信任作废、文案与文档

**Files:**
- Modify: `extensions/ssh/trust.rs`、`extensions/ssh.rs`(主机表单风险说明)、i18n 目录
- Modify: `CLAUDE.md`(SSH agent 工具一条)、`docs/superpowers/specs/2026-12-22-ssh-agent-tools-acceptance.md`

- [ ] **Step 1: 写失败测试** `version_1_trust_entries_are_ignored`:写 `{"version":1,"entries":[匹配项]}` → `is_trusted == false`;随后 `trust` 一次,文件为 `version: 2` 且只含新条目。
- [ ] **Step 2:** `cargo test -p dozer-app ssh::trust`,预期失败。
- [ ] **Step 3:** `VERSION = 2`。表单风险说明改为:“开启后,agent 的命令会不经确认直接敲进你的终端,沿用当前身份(可能是 root);它也能改变你终端里的命令含义,例如截获之后输入的密码。”验收清单用新行为替换 exec/连接/私钥相关条目(全部未勾选):未连接被拒、关页签即失效、半行输入被拒、vim 中被拒、密码提示返回 `waiting_for_input`、`tail -f` 超时与 `ssh_terminal_wait`、旧信任需重新确认、SFTP 在仅有 SFTP 页签时可用。
- [ ] **Step 4:** `cargo test && cargo clippy --all-targets && cargo fmt --check && scripts/check-log-scope.sh` 全部通过。
- [ ] **Step 5:** `git commit -m "feat(ssh): reset agent trust and document shared-terminal access"`
