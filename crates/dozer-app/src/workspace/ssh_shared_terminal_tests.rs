//! agent 敲进用户终端这条路在 `Workspace` 上的行为。

use std::time::{Duration, Instant};

use dozer_model::{AgentKind, AgentState, SessionInfo};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::osc::OscScanner;
use crate::term::term_model::TerminalModel;
use crate::workspace::{SessionTab, SshControl, SshOut, TabBackend, Workspace};

/// 一个停在 `h$ ` 提示符的终端页签;返回值收到的就是发往远端的字节。
fn terminal(rt: &tokio::runtime::Runtime) -> (Workspace, UnboundedReceiver<SshOut>) {
    let (tx, rx) = unbounded_channel();
    let mut model = TerminalModel::new(80, 24);
    let _ = model.feed(b"h$ ");
    let tab = SessionTab {
        info: SessionInfo {
            id: "ssh:a1".into(),
            name: "web".into(),
            command: "ssh".into(),
            cwd: "/tmp".into(),
            alive: true,
            created_ms: 0,
            agent_state: AgentState::Idle,
            transcript_path: None,
            project_id: None,
            agent: AgentKind::Unknown,
        },
        model,
        alive: true,
        agent_state: AgentState::Idle,
        agent: AgentKind::Unknown,
        transcript_path: None,
        osc: OscScanner::new(),
        cwd: None,
        last_exit: None,
        command_phase: Default::default(),
        llm_model: None,
        permission_mode: None,
        last_activity: None,
        workspace_override: None,
        tab_id: 7,
        forwarder: rt.spawn(async {}),
        backend: TabBackend::Custom(tx),
    };
    let mut ws = Workspace::empty_for_project_placeholder();
    ws.ssh_tabs.push(tab);
    (ws, rx)
}

fn sent(rx: &mut UnboundedReceiver<SshOut>) -> Vec<u8> {
    let mut bytes = Vec::new();
    while let Ok(SshOut::Data(data)) = rx.try_recv() {
        bytes.extend(data);
    }
    bytes
}

fn output(ws: &mut Workspace, bytes: &[u8]) {
    let _ = ws.ssh_tabs[0].model.feed(bytes);
    ws.ssh_terminal_output(7, bytes);
}

fn refused<T>(outcome: Result<T, String>) -> String {
    match outcome {
        Ok(_) => panic!("accepted"),
        Err(message) => message,
    }
}

#[test]
fn agent_type_writes_command_and_carriage_return() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut ws, mut rx) = terminal(&rt);
    let _guard = ws
        .ssh_agent_type("a1", Some(1), None, "ls -la")
        .expect("typed");
    assert_eq!(sent(&mut rx), b"ls -la\r");
    // 这条还在等:第二条不发任何字节。
    let error = refused(ws.ssh_agent_type("a1", Some(1), None, "pwd"));
    assert!(error.starts_with("[terminal_busy]"), "{error}");
    assert!(sent(&mut rx).is_empty());
}

#[test]
fn a_refused_command_sends_nothing() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut ws, mut rx) = terminal(&rt);
    // 敲了又退格,行上什么都不剩,仍按脏行处理。
    ws.ssh_user_typed("a1", b"r");
    ws.ssh_user_typed("a1", b"\x7f");
    let error = refused(ws.ssh_agent_type("a1", Some(1), None, "ls"));
    assert!(error.contains("Ctrl-U"), "{error}");
    let error = refused(ws.ssh_agent_type("a1", None, None, "ls"));
    assert!(error.starts_with("[not_connected]"), "{error}");
    assert!(sent(&mut rx).is_empty());
    ws.ssh_user_typed("a1", b"\x15");
    assert!(ws.ssh_agent_type("a1", Some(1), None, "ls").is_ok());
}

/// 命令停在读输入上:不算完成,下一条命令被拒。
#[test]
fn a_command_blocked_on_input_refuses_the_next_one() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut ws, _rx) = terminal(&rt);
    drop(
        ws.ssh_agent_type("a1", Some(1), None, "read x")
            .expect("typed"),
    );
    output(&mut ws, b"read x\r\n");
    let error = refused(ws.ssh_agent_type("a1", Some(1), None, "ls"));
    assert!(error.starts_with("[terminal_busy]"), "{error}");
}

#[test]
fn user_keys_mark_the_line_dirty_and_notify_the_run() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut ws, _rx) = terminal(&rt);
    let mut guard = ws.ssh_agent_type("a1", Some(1), None, "ls").expect("typed");
    ws.ssh_user_typed("a1", b"x");
    assert_eq!(ws.ssh_line_dirty.get("a1"), Some(&true));
    let report = rt
        .block_on(guard.collect(Duration::from_millis(10)))
        .unwrap();
    assert!(report.user_interfered);
}

/// 终端自动应答(设备查询)走输出路径,不算用户输入。
#[test]
fn terminal_replies_do_not_mark_dirty() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut ws, _rx) = terminal(&rt);
    output(&mut ws, b"\x1b[6n");
    assert!(!ws.ssh_line_dirty.get("a1").copied().unwrap_or(false));
}

#[test]
fn output_reaches_the_waiting_run_and_wait_continues_it() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut ws, mut rx) = terminal(&rt);
    assert!(refused(ws.ssh_agent_wait("a1", Some(1))).starts_with("[no_command]"));
    assert!(!ws.ssh_agent_run_in_flight("a1", Some(1)));
    let mut guard = ws
        .ssh_agent_type("a1", Some(1), None, "make")
        .expect("typed");
    sent(&mut rx);
    assert!(refused(ws.ssh_agent_wait("a1", Some(1))).starts_with("[terminal_busy]"));
    output(&mut ws, b"make\r\none\r\n");
    let report = rt
        .block_on(guard.collect(Duration::from_millis(10)))
        .unwrap();
    assert!(report.output.contains("one") && !report.completed);
    drop(guard);
    assert!(ws.ssh_agent_run_in_flight("a1", Some(1)));
    assert!(!ws.ssh_agent_run_in_flight("a1", Some(2)));
    let mut guard = ws.ssh_agent_wait("a1", Some(1)).expect("still running");
    assert!(sent(&mut rx).is_empty(), "waiting sends nothing");
    output(&mut ws, b"two\r\nh$ ");
    let report = rt.block_on(guard.collect(Duration::from_secs(5))).unwrap();
    assert!(report.completed, "{report:?}");
    drop(guard);
    assert!(!ws.ssh_agent_run_in_flight("a1", Some(1)));
}

#[test]
fn forgetting_the_terminal_ends_the_run() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut ws, _rx) = terminal(&rt);
    let mut guard = ws
        .ssh_agent_type("a1", Some(1), None, "tail -f log")
        .expect("typed");
    ws.ssh_forget_terminal("a1");
    assert!(rt.block_on(guard.collect(Duration::from_secs(60))).is_err());
}

/// 回车发出去了、远端还没任何反应:屏幕上的旧提示符不能当真。
#[test]
fn a_line_just_submitted_refuses_until_the_terminal_reacts() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut ws, mut rx) = terminal(&rt);
    ws.ssh_user_typed("a1", b"\x1b[A");
    ws.ssh_user_typed("a1", b"\r");
    let error = refused(ws.ssh_agent_type("a1", Some(1), None, "ls"));
    assert!(error.starts_with("[terminal_busy]"), "{error}");
    assert!(sent(&mut rx).is_empty());
    output(&mut ws, b"\r\nh$ ");
    assert!(ws.ssh_agent_type("a1", Some(1), None, "ls").is_ok());
}

/// agent 自己的命令同样:超时了还没回显,不能再敲一条。
#[test]
fn an_unechoed_agent_command_refuses_the_next_one() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut ws, mut rx) = terminal(&rt);
    drop(ws.ssh_agent_type("a1", Some(1), None, "ls").expect("typed"));
    sent(&mut rx);
    let error = refused(ws.ssh_agent_type("a1", Some(1), None, "pwd"));
    assert!(error.starts_with("[terminal_busy]"), "{error}");
    assert!(sent(&mut rx).is_empty());
}

#[test]
fn a_prompt_that_changed_while_waiting_for_approval_is_refused() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut ws, mut rx) = terminal(&rt);
    let approved = ws.ssh_prompt_line("a1").expect("prompt");
    output(&mut ws, b"\r\nroot# ");
    let error = refused(ws.ssh_agent_type("a1", Some(1), Some(&approved), "rm -rf ./x"));
    assert!(error.contains("提示符"), "{error}");
    assert!(sent(&mut rx).is_empty());
    let current = ws.ssh_prompt_line("a1").expect("prompt");
    assert!(
        ws.ssh_agent_type("a1", Some(1), Some(&current), "ls")
            .is_ok()
    );
}

/// 同一主机出现第二个页签时,它的输出不能混进命令结果。
#[test]
fn output_from_another_tab_is_not_collected() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut ws, _rx) = terminal(&rt);
    let (mut other, _other_rx) = terminal(&rt);
    let mut second = other.ssh_tabs.remove(0);
    second.tab_id = 8;
    let _ = second.model.feed(b"other\r\n");
    ws.ssh_tabs.push(second);
    let mut guard = ws.ssh_agent_type("a1", Some(1), None, "ls").expect("typed");
    ws.ssh_terminal_output(8, b"other\r\n");
    let report = rt
        .block_on(guard.collect(Duration::from_millis(10)))
        .unwrap();
    assert_eq!(report.output, "");
}

fn start(ws: &mut Workspace, command: &str) -> impl Sized + use<> {
    ws.ssh_agent_type("a1", Some(1), None, command)
        .expect("typed")
}

#[test]
fn a_running_agent_command_locks_the_terminal_until_taken_over() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut ws, _rx) = terminal(&rt);
    let now = Instant::now();
    assert_eq!(ws.ssh_control_at("a1", now), SshControl::Free);
    let _guard = start(&mut ws, "tail -f log");
    output(&mut ws, b"tail -f log\r\nline\r\n");
    assert_eq!(ws.ssh_control_at("a1", now), SshControl::Locked);
    assert!(!ws.ssh_accept_input("a1", b"x", now));
    assert!(!ws.ssh_line_dirty.get("a1").copied().unwrap_or(false));
    ws.ssh_take_control("a1");
    assert_eq!(ws.ssh_control_at("a1", now), SshControl::Free);
    assert!(ws.ssh_accept_input("a1", b"\x03", now));
}

#[test]
fn a_prompt_for_input_unlocks_until_it_is_answered() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    for question in [
        &b"sudo ls\r\n[sudo] password for me: "[..],
        &b"apt install x\r\nContinue? [y/n]"[..],
    ] {
        let (mut ws, _rx) = terminal(&rt);
        let _guard = start(&mut ws, "cmd");
        output(&mut ws, question);
        let now = Instant::now();
        assert_eq!(ws.ssh_control_at("a1", now), SshControl::WaitingUser);
        assert!(ws.ssh_awaits_user());
        assert!(ws.ssh_accept_input("a1", b"y\r", now));
        output(&mut ws, b"\r\nworking\r\n");
        assert_eq!(ws.ssh_control_at("a1", Instant::now()), SshControl::Locked);
        assert!(!ws.ssh_awaits_user());
    }
}

#[test]
fn the_lock_ends_once_the_shell_is_back_even_if_nobody_collects() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut ws, _rx) = terminal(&rt);
    drop(start(&mut ws, "ls"));
    let before = Instant::now();
    output(&mut ws, b"ls\r\na\r\nh$ ");
    assert_eq!(
        ws.ssh_control_at("a1", before),
        SshControl::Locked,
        "a prompt-like line mid-output must not unlock at once"
    );
    let later = Instant::now() + Duration::from_secs(2);
    assert_eq!(ws.ssh_control_at("a1", later), SshControl::Free);
    // The person types: the finished command must not lock the line again.
    assert!(ws.ssh_accept_input("a1", b"l", later));
    let _ = ws.ssh_tabs[0].model.feed(b"l");
    assert_eq!(ws.ssh_control_at("a1", later), SshControl::Free);

    // Once seen finished, later background output must not lock it again.
    let (mut ws, _rx) = terminal(&rt);
    drop(start(&mut ws, "make &"));
    output(&mut ws, b"make &\r\nh$ ");
    let later = Instant::now() + Duration::from_secs(2);
    ws.ssh_settle_runs(later);
    output(&mut ws, b"\r\nbuilding...\r\n");
    assert_eq!(ws.ssh_control_at("a1", later), SshControl::Free);

    let (mut ws, _rx) = terminal(&rt);
    drop(start(&mut ws, "sleep 9"));
    ws.ssh_tabs.clear();
    assert_eq!(ws.ssh_control_at("a1", later), SshControl::Free);
}

/// The remote echoes the answer onto the question line; that must not re-lock
/// the terminal before the answer is submitted.
#[test]
fn typing_an_answer_key_by_key_stays_unlocked_until_enter() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut ws, _rx) = terminal(&rt);
    let _guard = start(&mut ws, "apt install x");
    output(&mut ws, b"apt install x\r\nContinue? (yes/no)? ");
    let now = Instant::now();
    for key in [&b"y"[..], b"e", b"\x7f", b"e", b"s"] {
        assert!(ws.ssh_accept_input("a1", key, now), "{key:?}");
        output(&mut ws, if key == b"\x7f" { b"\x08 \x08" } else { key });
        assert_eq!(ws.ssh_control_at("a1", now), SshControl::WaitingUser);
    }
    assert!(ws.ssh_accept_input("a1", b"\r", now));
    output(&mut ws, b"\r\nworking\r\n");
    assert_eq!(ws.ssh_control_at("a1", Instant::now()), SshControl::Locked);
}
