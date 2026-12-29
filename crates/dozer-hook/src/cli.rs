use crate::LOG;
use crate::codebuddy;
use crate::codex;
use crate::goose;
use crate::opencode;
use crate::{goose_install, install, opencode_install};

use dozer_core::paths::ProductId;
use dozer_core::protocol::AgentKind;

// 运行期诊断写日志文件(`dozer-hook.log.<日期>`),不写 stderr——hook 的 stderr 可能被
// agent 当成 hook 输出展示。`install`/`launch` 等给命令行用户看的提示仍是 `eprintln!`。

/// hook 二进制的统一入口:`dozer-hook` 传 `ProductId::dozer()`,
/// Digger 的 `digger-hook` 传自己的产品身份。第一件事安装进程身份,
/// 之后一切路径/变量名推导都按它来。
pub fn run_main(product: ProductId) -> ! {
    if let Err(e) = dozer_core::paths::install(product) {
        eprintln!("无法安装产品身份: {e}");
        std::process::exit(2);
    }
    let code = dispatch();
    std::process::exit(code);
}

fn dispatch() -> i32 {
    let arg1 = std::env::args().nth(1);
    match arg1.as_deref() {
        Some("install") => {
            let agent = std::env::args().nth(2).unwrap_or_else(|| "claude".into());
            if agent == "opencode" {
                std::process::exit(opencode_install::run_at(
                    &opencode_install::plugins_dir(),
                    true,
                ));
            }
            if agent == "goose" {
                std::process::exit(goose_install::run_at(&goose_install::plugins_dir(), true));
            }
            std::process::exit(install::run_at(
                &install::settings_path_for(&agent),
                &agent,
                true,
            ))
        }
        Some("uninstall") => {
            let agent = std::env::args().nth(2).unwrap_or_else(|| "claude".into());
            if agent == "opencode" {
                std::process::exit(opencode_install::run_at(
                    &opencode_install::plugins_dir(),
                    false,
                ));
            }
            if agent == "goose" {
                std::process::exit(goose_install::run_at(&goose_install::plugins_dir(), false));
            }
            std::process::exit(install::run_at(
                &install::settings_path_for(&agent),
                &agent,
                false,
            ))
        }
        Some("launch") => {
            // dozer-hook launch aider [-- <extra args>]
            let mut args: Vec<String> = std::env::args().skip(2).collect();
            if args.first().map(String::as_str) == Some("aider") {
                args.remove(0);
                if args.first().map(String::as_str) == Some("--") {
                    args.remove(0);
                }
                std::process::exit(crate::aider_launcher::launch(&args));
            }
            eprintln!("dozer-hook launch: 只支持 aider");
            std::process::exit(1);
        }
        Some("aider") => {
            // dozer-hook aider Stop —— notification command,恒退出 0。
            crate::aider_launcher::handle_stop();
            std::process::exit(0);
        }
        Some("confine-read") => {
            let args: Vec<String> = std::env::args().skip(2).collect();
            std::process::exit(crate::confine_read::run(&args));
        }
        Some(agent_arg) => {
            let agent = parse_agent(agent_arg);
            let event_arg = std::env::args().nth(2);
            forward(agent, event_arg.as_deref());
        }
        None => forward(AgentKind::Unknown, None),
    }
    0
}

/// CLI 里的 agent 名字（安装时写死进 hook command）→ `AgentKind`。
/// 未识别的字符串不 panic，落回 `Unknown`——保持 P1e 定下的"恒静默、
/// 绝不因为解析失败拖慢 agent"这条错误处理哲学。
fn parse_agent(arg: &str) -> AgentKind {
    match arg {
        "claude" => AgentKind::Claude,
        "codebuddy" => AgentKind::Codebuddy,
        "opencode" => AgentKind::Opencode,
        "codex" => AgentKind::Codex,
        "goose" => AgentKind::Goose,
        "qodercn" => AgentKind::Qodercn,
        _ => AgentKind::Unknown,
    }
}

/// 决定最终转发给 dozerd 的事件名：先取原始事件名（CLI 参数缺失时退回
/// hook JSON 里的 `hook_event_name` 字段），再按 agent 过一遍翻译表。
/// `None` 表示这次调用不该转发（spec §5.2：子 agent 生命周期事件丢弃）。
fn resolve_event(agent: AgentKind, event_arg: Option<&str>) -> Option<String> {
    let raw = event_arg.map(str::to_string);
    let raw = raw.unwrap_or_else(|| "unknown".to_string());
    match agent {
        AgentKind::Codebuddy => codebuddy::translate_event(&raw),
        AgentKind::Codex => codex::translate_event(&raw),
        _ => Some(raw),
    }
}

/// 把一次 hook 调用转发给 dozerd。恒静默、恒成功退出——绝不拖慢 agent
/// （spec P1e 错误处理：dozerd 不在/超时/畸形输入一律吞掉）。
/// forward 的可测试内核:环境读取以注入的 lookup 闭包替代
/// (std::env::var 不满足 Fn(&str)->Option<String> 的注入需求)。
/// 没有本产品的会话变量时静默成功退出——退出码 0、不写 stderr
/// (P1e:绝不拖慢 agent;别的产品的会话触发本 hook 也一样安静)。
fn handle(
    env: &dyn Fn(&str) -> Option<String>,
    stdin: &mut dyn std::io::Read,
    out: &mut dyn std::io::Write,
    connect: &dyn Fn() -> Option<std::os::unix::net::UnixStream>,
    agent: AgentKind,
    event_arg: Option<&str>,
) -> std::process::ExitCode {
    let Some(session_id) = env(dozer_core::paths::session_env()) else {
        return std::process::ExitCode::SUCCESS;
    };
    let mut input = String::new();
    let _ = stdin.read_to_string(&mut input);
    let mut data = serde_json::from_str(&input).unwrap_or(serde_json::Value::Null);
    let event_arg = event_arg.or_else(|| data.get("hook_event_name").and_then(|v| v.as_str()));
    let Some(event) = resolve_event(agent, event_arg) else {
        return std::process::ExitCode::SUCCESS; // 事件按翻译表规则被丢弃（如 CodeBuddy 的 Subagent* 事件）
    };
    let ts_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    if agent == AgentKind::Opencode
        && let Some(cwd) = data.get("cwd").and_then(|v| v.as_str()).map(str::to_string)
    {
        // OpenCode 插件(`opencode_plugin/dozer.ts::emit`)发来的 stdin 只有
        // `{cwd, transcript_line}` 两个字段,从不带 `transcript_path`——跟
        // Claude/CodeBuddy 原生 hook payload 自带这个字段的形状不一样。
        // dozerd 只认 `data.transcript_path`(见 dozerd
        // `server::extract_transcript_path`),不补上的话 dozerd 永远存不下
        // OpenCode 会话的 transcript 路径,Agent 卡片的 LLM/当前工作内容
        // 因此恒读不到内容(2026-08-17 修的真实 bug——不是最近的回归,是
        // 多 agent 落地时"代写 transcript"和"上报路径"两步一直没打通)。
        // 这里代写的路径(`opencode::transcript_path`)跟
        // `append_transcript_line` 实际落盘的路径是同一套算法,保证两者
        // 一致;不管这次事件有没有带 `transcript_line`,只要有 `cwd` 就
        // 补上路径——session 生命周期类事件(没有 transcript_line)一样
        // 需要路径,好让 Agent 卡片在任意状态变化时都能读到内容。
        let path = opencode::transcript_path(&cwd, &session_id);
        if let Some(obj) = data.as_object_mut() {
            obj.insert(
                "transcript_path".to_string(),
                serde_json::Value::String(path.to_string_lossy().into_owned()),
            );
        }
        if let Some(line) = data
            .get("transcript_line")
            .filter(|v| !v.is_null())
            .cloned()
            && let Err(e) = opencode::append_transcript_line(&cwd, &session_id, &line)
        {
            dozer_core::plain_warn!(
                dozer_core::log::Component::Hook,
                LOG,
                "opencode transcript 落盘失败（已忽略，不影响转发）: {e}"
            );
        }
    }
    if agent == AgentKind::Goose {
        // Goose hook 事件是 Goose 的原生 JSON,不是 Dozer 可摄取的 transcript
        // 形状。这里先把它落盘成 Dozer 自有 journal(见 `goose` 模块),再把
        // journal 绝对路径补进 `transcript_path`,复用 dozerd 的
        // `maybe_ingest_from_hook_data` 增量摄取。cwd 取 hook 进程自己的当前
        // 工作目录(Goose 用 `sh -c` 起 hook,继承会话工作目录,见 spec D3)。
        let Ok(cwd) = std::env::current_dir() else {
            return std::process::ExitCode::SUCCESS;
        };
        let path = goose::write_journal(&cwd, &session_id, &event, ts_ms, &data);
        if let Some(obj) = data.as_object_mut() {
            obj.insert(
                "transcript_path".to_string(),
                serde_json::Value::String(path.to_string_lossy().into_owned()),
            );
        }
    }
    if let Some(mut stream) = connect() {
        crate::forward::send_hook_event_via(&mut stream, agent, &session_id, &event, ts_ms, &data);
    }
    if event == "SessionStart" && matches!(agent, AgentKind::Claude | AgentKind::Codebuddy) {
        print_briefing(out, connect, &session_id);
    }
    std::process::ExitCode::SUCCESS
}

/// 把开工简报按 SessionStart hook 的输出格式写到 `out`(会进 agent 上下文)。
/// 任何一步拿不到非空正文就什么都不写。
fn print_briefing(
    out: &mut dyn std::io::Write,
    connect: &dyn Fn() -> Option<std::os::unix::net::UnixStream>,
    session_id: &str,
) {
    let Some(text) = connect()
        .and_then(|mut s| crate::forward::fetch_session_briefing(&mut s, session_id))
        .filter(|text| !text.is_empty())
    else {
        return;
    };
    let output = serde_json::json!({"hookSpecificOutput": {
        "hookEventName": "SessionStart",
        "additionalContext": text,
    }});
    // 不用 println!:stdout 已关时它会 panic 并写 stderr。
    let _ = writeln!(out, "{output}");
}

/// 生产路径:真实环境变量 + 真实 stdin 走 handle。
fn forward(agent: AgentKind, event_arg: Option<&str>) {
    let env = |k: &str| std::env::var(k).ok();
    let mut stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let _ = handle(
        &env,
        &mut stdin,
        &mut stdout,
        &crate::forward::connect,
        agent,
        event_arg,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_without_own_session_env_exits_zero_and_writes_nothing() {
        // 环境里没有本产品的会话变量:静默成功,不碰 stdin 之后的世界。
        let env = |_: &str| None;
        let mut stdin = &b""[..];
        let mut out = Vec::new();
        let code = handle(
            &env,
            &mut stdin,
            &mut out,
            &|| None,
            AgentKind::Claude,
            Some("Stop"),
        );
        assert!(out.is_empty());
        assert_eq!(code, std::process::ExitCode::SUCCESS);
    }

    #[test]
    fn hook_with_foreign_session_env_only_also_exits_zero() {
        // 别的产品的变量(如 DIGGER_SESSION_ID)在环境里、自己的不在:
        // 同样静默成功——两个产品同机并存互不串线的另一半保证。
        let env = |k: &str| {
            if k == "DIGGER_SESSION_ID" {
                Some("digger-session".to_string())
            } else {
                None
            }
        };
        let mut stdin = &b""[..];
        let mut out = Vec::new();
        let code = handle(
            &env,
            &mut stdin,
            &mut out,
            &|| None,
            AgentKind::Claude,
            Some("Stop"),
        );
        assert!(out.is_empty());
        assert_eq!(code, std::process::ExitCode::SUCCESS);
    }

    #[test]
    fn parse_agent_recognizes_known_names() {
        assert_eq!(parse_agent("claude"), AgentKind::Claude);
        assert_eq!(parse_agent("codebuddy"), AgentKind::Codebuddy);
        assert_eq!(parse_agent("qodercn"), AgentKind::Qodercn);
        assert_eq!(parse_agent("opencode"), AgentKind::Opencode);
    }

    #[test]
    fn parse_agent_falls_back_to_unknown() {
        assert_eq!(parse_agent("something-else"), AgentKind::Unknown);
        assert_eq!(parse_agent(""), AgentKind::Unknown);
    }

    /// qodercn 的事件名与 Claude 完全一致(2026-10-15 实测),按原名透传,不做 CodeBuddy 式翻译。
    #[test]
    fn resolve_event_passes_qodercn_events_through_unchanged() {
        for ev in [
            "SessionStart",
            "UserPromptSubmit",
            "PreToolUse",
            "PostToolUse",
            "Notification",
            "Stop",
            "SessionEnd",
        ] {
            assert_eq!(
                resolve_event(AgentKind::Qodercn, Some(ev)),
                Some(ev.to_string()),
                "{ev}"
            );
        }
    }

    #[test]
    fn resolve_event_translates_codebuddy_failure_variants() {
        assert_eq!(
            resolve_event(AgentKind::Codebuddy, Some("PostToolUseFailure")),
            Some("PostToolUse".to_string())
        );
        assert_eq!(
            resolve_event(AgentKind::Codebuddy, Some("StopFailure")),
            Some("Stop".to_string())
        );
    }

    #[test]
    fn resolve_event_drops_codebuddy_subagent_events() {
        assert_eq!(
            resolve_event(AgentKind::Codebuddy, Some("SubagentStart")),
            None
        );
    }

    #[test]
    fn resolve_event_passes_claude_events_through_untranslated() {
        assert_eq!(
            resolve_event(AgentKind::Claude, Some("PostToolUseFailure")),
            Some("PostToolUseFailure".to_string()),
            "Claude 分支不套用 CodeBuddy 的翻译表"
        );
    }

    #[test]
    fn parse_agent_recognizes_codex() {
        assert_eq!(parse_agent("codex"), AgentKind::Codex);
    }

    #[test]
    fn parse_agent_recognizes_goose() {
        assert_eq!(parse_agent("goose"), AgentKind::Goose);
    }

    #[test]
    fn resolve_event_translates_codex_permission_request() {
        assert_eq!(
            resolve_event(AgentKind::Codex, Some("PermissionRequest")),
            Some("Notification".to_string())
        );
    }

    #[test]
    fn resolve_event_drops_codex_compaction_events() {
        assert_eq!(resolve_event(AgentKind::Codex, Some("PreCompact")), None);
    }

    use dozer_core::protocol::{PROTOCOL_VERSION, Reply, Request, decode_line, encode_line};
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    #[derive(Clone, Copy)]
    enum Daemon {
        /// 认识简报请求,回给定正文。
        Briefs(&'static str),
        /// 旧 daemon:简报请求解码失败,回 Error。
        Old,
        /// 接了连接但永远不回话。
        Silent,
    }

    /// 每次调用造一条新连接,对端线程扮演 daemon;收到的请求记进 channel。
    fn fake_daemon(
        kind: Daemon,
    ) -> (
        impl Fn() -> Option<UnixStream>,
        std::sync::mpsc::Receiver<Request>,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        let connect = move || {
            let (hook, daemon) = UnixStream::pair().ok()?;
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut writer = daemon.try_clone().unwrap();
                for line in BufReader::new(daemon).lines() {
                    let Ok(line) = line else { break };
                    let request: Request = decode_line(&line).unwrap();
                    let reply = match (&request, kind) {
                        (_, Daemon::Silent) => None,
                        (Request::Hello { .. }, _) => Some(Reply::Hello {
                            protocol: PROTOCOL_VERSION,
                            product: "dozer".into(),
                            release: None,
                            fingerprint: None,
                        }),
                        (Request::SessionBriefing { .. }, Daemon::Briefs(text)) => {
                            Some(Reply::SessionBriefing { text: text.into() })
                        }
                        (Request::SessionBriefing { .. }, _) => Some(Reply::Error {
                            message: "协议错误".into(),
                        }),
                        _ => None,
                    };
                    let _ = tx.send(request);
                    if let Some(reply) = reply {
                        let _ = writer.write_all(encode_line(&reply).as_bytes());
                    }
                }
            });
            Some(hook)
        };
        (connect, rx)
    }

    fn run(connect: &dyn Fn() -> Option<UnixStream>, agent: AgentKind, event: &str) -> String {
        let env = |_: &str| Some("sess-1".to_string());
        let mut stdin = &b"{}"[..];
        let mut out = Vec::new();
        let code = handle(&env, &mut stdin, &mut out, connect, agent, Some(event));
        assert_eq!(code, std::process::ExitCode::SUCCESS);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn session_start_prints_additional_context_for_claude() {
        for agent in [AgentKind::Claude, AgentKind::Codebuddy] {
            let (connect, requests) = fake_daemon(Daemon::Briefs("简报\n\"正文\""));
            let out = run(&connect, agent, "SessionStart");
            let value: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(
                value,
                serde_json::json!({"hookSpecificOutput": {
                    "hookEventName": "SessionStart",
                    "additionalContext": "简报\n\"正文\"",
                }})
            );
            let seen: Vec<Request> =
                std::iter::from_fn(|| requests.recv_timeout(Duration::from_millis(200)).ok())
                    .collect();
            assert!(
                seen.iter().any(|r| matches!(r, Request::HookEvent { .. })),
                "事件照常上报: {seen:?}"
            );
            assert!(seen.contains(&Request::SessionBriefing {
                session_id: "sess-1".into()
            }));
        }
    }

    #[test]
    fn nothing_is_printed_when_the_daemon_is_old_silent_or_absent() {
        for kind in [Daemon::Old, Daemon::Silent, Daemon::Briefs("")] {
            let (connect, _requests) = fake_daemon(kind);
            let start = Instant::now();
            assert_eq!(run(&connect, AgentKind::Claude, "SessionStart"), "");
            assert!(start.elapsed() < Duration::from_millis(1500));
        }
        assert_eq!(run(&|| None, AgentKind::Claude, "SessionStart"), "");
    }

    #[test]
    fn other_events_and_agents_print_nothing() {
        let (connect, requests) = fake_daemon(Daemon::Briefs("简报"));
        assert_eq!(run(&connect, AgentKind::Claude, "Stop"), "");
        for agent in [AgentKind::Codex, AgentKind::Qodercn, AgentKind::Unknown] {
            assert_eq!(run(&connect, agent, "SessionStart"), "");
        }
        while let Ok(request) = requests.recv_timeout(Duration::from_millis(200)) {
            assert!(
                !matches!(request, Request::SessionBriefing { .. }),
                "不该请求简报"
            );
        }
    }
}
