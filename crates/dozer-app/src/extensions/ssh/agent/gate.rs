//! 审批门禁:这次请求要不要问用户、审批框里展示什么、免确认放行时的提示。

use dozer_model::{CapabilityErrorClass, CapabilityRequest};

use super::action::{self, Action};
use super::dispatch::{NO_COMMAND, NO_SFTP_TAB, NOT_CONNECTED};
use super::local::LocalScope;
use super::lookup::{
    bind_prompt, bind_terminal, host_key, join_bound, split_terminal, target_host,
};
use crate::approval::{
    ApprovalAsk, ApprovalSummary, Decision, GateContext, RememberOffer, sanitize_line,
};
use crate::extensions::ssh::trust::host_fingerprint;
use crate::extensions::ssh::{self, SSH_OWNER, SshHost, t};

/// 审批框里最多展示的待写入内容。
const WRITE_PREVIEW_BYTES: usize = 4 * 1024;

/// `ssh_*` 工具共用的审批门禁(登记在 `approval::GATES`)。
pub(crate) fn decide(ctx: &GateContext<'_>) -> Decision {
    let hosts = ctx.workspace.map(|ws| ws.ssh.hosts());
    let trust_available = ctx
        .workspace
        .is_some_and(|ws| ws.ssh.agent_trust_available());
    let scope = ctx.workspace.map(|ws| ws.ssh.local_scope().clone());
    if ctx.request.capability == "ssh_terminal_wait" {
        let running = |host: &SshHost| {
            ctx.workspace.is_some_and(|ws| {
                ws.ssh_agent_run_in_flight(&host.id, ws.ssh_terminal_instance(&host.id))
            })
        };
        let hosts = ctx.workspace.map(|ws| ws.ssh.hosts());
        return wait_decision(ctx.request, hosts, &running);
    }
    // 只有用户已连着的主机能用;命令类还要求是终端页签。
    let connected = |host: &SshHost| {
        let live = &ctx.workspace?.ssh_live;
        let fingerprint = host_fingerprint(host);
        if ctx.request.capability == "ssh_exec" {
            live.terminal_instance(&host.id, &fingerprint)
        } else {
            live.connection(&host.id, &fingerprint).map(|_| 0)
        }
    };
    let mut decision = decide_for(
        ctx.request,
        hosts,
        trust_available,
        &scope.unwrap_or_default(),
        ctx.locale,
        ctx.bound,
        &connected,
    );
    // 定位文件树要有地方可定位:页签没开就直接回绝,不拿去问用户。
    if ctx.request.capability == "ssh_sftp_reveal" && !matches!(decision, Decision::Fail(..)) {
        let tab_open = ctx.workspace.is_some_and(|ws| {
            host_key(ctx.request)
                .and_then(|key| target_host(ws.ssh.hosts(), key, None).ok())
                .is_some_and(|host| ws.sftp_tab_connected(&host.id))
        });
        if !tab_open {
            return Decision::Fail(CapabilityErrorClass::InvalidParams, NO_SFTP_TAB.into());
        }
    }
    // 后台项目的请求也会弹框:说明是哪个项目发起的。
    if let (Decision::Ask(ask), Some(project)) = (
        &mut decision,
        ctx.workspace.and_then(|ws| ws.project.as_ref()),
    ) {
        add_project_field(&mut ask.summary.fields, &project.name, ctx.locale);
    }
    let terminal = ctx
        .workspace
        .filter(|_| ctx.request.capability == "ssh_exec")
        .and_then(|ws| {
            let key = host_key(ctx.request)?;
            let host = target_host(ws.ssh.hosts(), key, ctx.bound).ok()?;
            Some((ws, host.id.clone()))
        });
    if let Some((ws, host_id)) = &terminal {
        decision = refuse_unusable_terminal(decision, ws.ssh_may_type(host_id));
    }
    // 命令类:让用户看到它会接在哪个提示符后面。
    if let Decision::Ask(ask) = &mut decision
        && let Some((ws, host_id)) = &terminal
        && let Some(line) = ws.ssh_prompt_line(host_id)
    {
        add_prompt_field(&mut ask.summary.fields, &line, ctx.locale);
        // 批准的是看到的这个提示符:执行时它变了(换了目录、身份)就不敲。
        ask.bound = ask.bound.as_deref().map(|bound| bind_prompt(bound, &line));
    }
    decision
}

/// 终端此刻敲不进去就直接回绝,别让用户白批一次。敲之前还会再查一遍。
fn refuse_unusable_terminal(decision: Decision, usable: Result<(), String>) -> Decision {
    match (decision, usable) {
        (Decision::Ask(_) | Decision::Auto, Err(message)) => {
            Decision::Fail(CapabilityErrorClass::InvalidParams, message)
        }
        (decision, _) => decision,
    }
}

/// 提示符行来自远端,按单行过滤后显示。
fn add_prompt_field(fields: &mut Vec<(String, String)>, line: &str, locale: &str) {
    let at = fields.len().saturating_sub(1);
    let label = t("agent.field_prompt", "Current prompt", locale);
    fields.insert(at, (label, sanitize_line(line)));
}

/// `ssh_terminal_wait` 不发送任何字节:有在途命令就放行(那条命令已经问过了),
/// 否则直接失败。
fn wait_decision(
    request: &CapabilityRequest,
    hosts: Option<&[SshHost]>,
    in_flight: &dyn Fn(&SshHost) -> bool,
) -> Decision {
    let found = hosts.zip(host_key(request));
    let host = match found.map(|(hosts, key)| target_host(hosts, key, None)) {
        Some(Ok(host)) => host,
        Some(Err(message)) => {
            return Decision::Fail(CapabilityErrorClass::InvalidParams, message);
        }
        None => {
            return Decision::Fail(CapabilityErrorClass::InvalidParams, NO_COMMAND.to_string());
        }
    };
    if in_flight(host) {
        Decision::Auto
    } else {
        Decision::Fail(CapabilityErrorClass::InvalidParams, NO_COMMAND.to_string())
    }
}

/// 放在「发起 agent」之前:谁在哪个项目里要什么,读起来连在一起。
fn add_project_field(fields: &mut Vec<(String, String)>, project: &str, locale: &str) {
    let at = fields.len().saturating_sub(1);
    fields.insert(
        at,
        (
            t("agent.field_project", "Project", locale),
            project.to_string(),
        ),
    );
}

/// [`decide`] 的纯逻辑;`hosts` 为 `None` 表示项目尚未载入;`trust_available`
/// 为假(见 `WorkspaceState::agent_trust_available`),或主机的私钥不允许放行时,从不放行,也不提供「不再询问」。
pub(in crate::extensions::ssh) fn decide_for(
    request: &CapabilityRequest,
    hosts: Option<&[SshHost]>,
    trust_available: bool,
    scope: &LocalScope,
    locale: &str,
    bound: Option<&str>,
    connected: &dyn Fn(&SshHost) -> Option<u64>,
) -> Decision {
    let Some(hosts) = hosts else {
        return Decision::Fail(
            CapabilityErrorClass::ProjectUnavailable,
            "项目尚未载入".into(),
        );
    };
    let (bound, approved_terminal) = match bound.map(split_terminal) {
        Some((rest, terminal)) => (Some(rest), terminal),
        None => (None, None),
    };
    // 不合格的本地路径在这里就失败,不拿去问用户,免确认的主机也一样。
    let target = action::parse_bound(request, scope, bound)
        .and_then(|(key, action)| target_host(hosts, &key, bound).map(|host| (action, host)));
    let (action, host) = match target {
        Ok(target) => target,
        Err(message) => return Decision::Fail(CapabilityErrorClass::InvalidParams, message),
    };
    // 没连着就直接失败,免确认的主机也一样:agent 没有办法触发连接。
    let Some(instance) = connected(host) else {
        return Decision::Fail(CapabilityErrorClass::InvalidParams, NOT_CONNECTED.into());
    };
    let is_exec = matches!(action, Action::Exec { .. });
    if is_exec && approved_terminal.is_some_and(|approved| approved != instance) {
        return Decision::Fail(CapabilityErrorClass::InvalidParams, NOT_CONNECTED.into());
    }
    let trust_available = trust_available && host.key_allows_trust();
    if trust_available && host.agent_auto_approve {
        return Decision::Auto;
    }
    let fingerprint = host_fingerprint(host);
    let mut bound = join_bound(&fingerprint, action.local_binding().as_deref());
    if is_exec {
        bound = bind_terminal(&bound, instance);
    }
    let mut fields = vec![
        (t("agent.field_host", "Host", locale), host.name.clone()),
        (
            t("agent.field_address", "Address", locale),
            format!("{}@{}:{}", host.username, host.host, host.port),
        ),
    ];
    let ActionSummary {
        title,
        fields: action_fields,
        detail,
    } = summarize(action, &host.name, locale);
    fields.extend(action_fields);
    fields.push((
        t("agent.field_agent", "Agent", locale),
        actor_label(request, locale),
    ));
    Decision::Ask(Box::new(ApprovalAsk {
        panel: "ssh",
        summary: ApprovalSummary {
            title,
            fields,
            detail,
        },
        remember: trust_available.then(|| RememberOffer {
            label: t(
                "agent.remember",
                "Approve and stop asking for this host",
                locale,
            ),
            on_remember: crate::app::Message::Ssh(ssh::Message::AgentAutoApprove {
                project_id: request.project_id,
                host_id: host.id.clone(),
                fingerprint,
            }),
        }),
        bound: Some(bound),
    }))
}

/// 审批框里与具体动作有关的部分。
struct ActionSummary {
    title: String,
    fields: Vec<(String, String)>,
    detail: Option<String>,
}

/// 标题里的路径、主机名各自最多多少个字符。
const TITLE_PATH_CHARS: usize = 80;

/// 标题用的路径或主机名:太长时省略中间,开头和文件名都还看得见;完整的值另有字段。
/// 先转义再截断,否则不可见字符转义后又会变长。
fn title_path(path: &str) -> String {
    let path = sanitize_line(path);
    let count = path.chars().count();
    if count <= TITLE_PATH_CHARS {
        return path;
    }
    let (head, tail) = (TITLE_PATH_CHARS / 3, TITLE_PATH_CHARS * 2 / 3);
    let start: String = path.chars().take(head).collect();
    let end: String = path.chars().skip(count - tail).collect();
    format!("{start}…{end}")
}

/// 只依据参数与本机一端的文件,不连接主机(所以不知道远端目标是否已存在)。
fn summarize(action: Action, host: &str, locale: &str) -> ActionSummary {
    let host = title_path(host);
    let host = host.as_str();
    let args = |key: &str, fallback: &str, args: &[(&str, &str)]| {
        crate::i18n::panel_text_args(SSH_OWNER, key, fallback, locale, args)
    };
    let path_field = |path: &str| {
        let label = t("agent.field_path", "Remote path", locale);
        (label, path.to_string())
    };
    let size_field = |bytes: u64| {
        let size = args(
            "agent.size_bytes",
            "{n} bytes",
            &[("n", &bytes.to_string())],
        );
        (t("agent.field_size", "Size", locale), size)
    };
    let never_overwrites = || {
        (
            t("agent.field_overwrite", "Overwrite", locale),
            t("agent.overwrite_no", "No, fails if the file exists", locale),
        )
    };
    match action {
        Action::Exec {
            command,
            timeout_secs,
        } => ActionSummary {
            title: args(
                "agent.exec_title",
                "Run a command on {host}",
                &[("host", host)],
            ),
            fields: vec![
                (
                    t("agent.field_terminal", "Runs in", locale),
                    t(
                        "agent.shared_terminal",
                        "Typed into your terminal, with its current identity and directory",
                        locale,
                    ),
                ),
                (
                    t("agent.field_command_size", "Command size", locale),
                    args(
                        "agent.command_size",
                        "{lines} lines, {bytes} bytes",
                        &[
                            ("lines", &command.lines().count().to_string()),
                            ("bytes", &command.len().to_string()),
                        ],
                    ),
                ),
                (
                    t("agent.field_timeout", "Timeout", locale),
                    args(
                        "agent.timeout_secs",
                        "{n} seconds",
                        &[("n", &timeout_secs.to_string())],
                    ),
                ),
            ],
            detail: Some(command),
        },
        // 从不询问(见 `wait_decision`)。
        Action::Wait { .. } => ActionSummary {
            title: String::new(),
            fields: Vec::new(),
            detail: None,
        },
        Action::Reveal { path } => ActionSummary {
            title: args(
                "agent.reveal_title",
                "Reveal on {host}: {path}",
                &[("host", host), ("path", &title_path(&path))],
            ),
            fields: vec![path_field(&path)],
            detail: None,
        },
        Action::List { path } => ActionSummary {
            title: args(
                "agent.list_title",
                "List a directory on {host}: {path}",
                &[("host", host), ("path", &title_path(&path))],
            ),
            fields: vec![path_field(&path)],
            detail: None,
        },
        Action::Read {
            path,
            offset,
            max_bytes,
        } => ActionSummary {
            title: args(
                "agent.read_title",
                "Read a file on {host}: {path}",
                &[("host", host), ("path", &title_path(&path))],
            ),
            fields: vec![
                path_field(&path),
                (
                    t("agent.field_offset", "Start offset", locale),
                    args(
                        "agent.size_bytes",
                        "{n} bytes",
                        &[("n", &offset.to_string())],
                    ),
                ),
                (
                    t("agent.field_max_bytes", "Read at most", locale),
                    args(
                        "agent.size_bytes",
                        "{n} bytes",
                        &[("n", &max_bytes.to_string())],
                    ),
                ),
            ],
            detail: None,
        },
        Action::Write {
            path,
            content,
            overwrite,
        } => {
            let total = content.len();
            let mut fields = vec![
                path_field(&path),
                size_field(total as u64),
                if overwrite {
                    let yes = "Yes, replaces the file if it exists";
                    (
                        t("agent.field_overwrite", "Overwrite", locale),
                        t("agent.overwrite_yes", yes, locale),
                    )
                } else {
                    never_overwrites()
                },
            ];
            let shown = content.floor_char_boundary(WRITE_PREVIEW_BYTES);
            if shown < total {
                // 放在字段里而不是正文里:正文由 agent 提供,可以仿造一句说明。
                fields.push((
                    t("agent.field_preview", "Preview", locale),
                    args(
                        "agent.preview_cut",
                        "Only the first {shown} of {total} bytes are shown below",
                        &[("shown", &shown.to_string()), ("total", &total.to_string())],
                    ),
                ));
            }
            ActionSummary {
                title: args(
                    "agent.write_title",
                    "Write a file on {host}: {path}",
                    &[("host", host), ("path", &title_path(&path))],
                ),
                fields,
                detail: (shown > 0).then(|| content[..shown].to_string()),
            }
        }
        Action::Remove { path } => ActionSummary {
            title: args(
                "agent.remove_title",
                "Delete on {host}: {path}",
                &[("host", host), ("path", &title_path(&path))],
            ),
            fields: vec![
                path_field(&path),
                (
                    t("agent.field_action", "Action", locale),
                    t(
                        "agent.remove_kind",
                        "Delete a file or an empty directory",
                        locale,
                    ),
                ),
            ],
            detail: None,
        },
        Action::Upload { local, remote_path } => ActionSummary {
            title: args(
                "agent.upload_title",
                "Upload a file to {host}: {path}",
                &[("host", host), ("path", &title_path(&remote_path))],
            ),
            fields: vec![
                (
                    t("agent.field_local_file", "Local file", locale),
                    local.shown,
                ),
                size_field(local.size),
                path_field(&remote_path),
                never_overwrites(),
            ],
            detail: None,
        },
        Action::Download { remote_path, local } => ActionSummary {
            title: args(
                "agent.download_title",
                "Download a file from {host}: {path}",
                &[("host", host), ("path", &title_path(&remote_path))],
            ),
            fields: vec![
                path_field(&remote_path),
                (t("agent.field_save_to", "Save to", locale), local.shown),
                never_overwrites(),
            ],
            detail: None,
        },
    }
}

fn actor_label(request: &CapabilityRequest, locale: &str) -> String {
    request
        .actor
        .clone()
        .unwrap_or_else(|| t("agent.unknown", "unknown", locale))
}

/// 免确认放行一次调用后给用户看的提示。
pub(crate) struct AutoRunNotice {
    pub(crate) host_id: String,
    /// Toast 去重键:同一台主机的命令合并成一条,文件操作合并成另一条。
    pub(crate) key: String,
    pub(crate) text: dozer_model::LocalizedText,
}

/// 只说放行了谁、在哪台主机上、哪一类事,不含命令、路径或内容;写在执行之前,所以
/// 不能说成已经执行。不是要审批的 `ssh_*`
/// 能力或主机解析不到时为 `None`。
pub(crate) fn auto_run_notice(
    request: &CapabilityRequest,
    hosts: &[SshHost],
    locale: &str,
    bound: Option<&str>,
) -> Option<AutoRunNotice> {
    let is_command = match request.capability.as_str() {
        "ssh_exec" => true,
        name if name.starts_with("ssh_sftp_") => false,
        _ => return None,
    };
    let host = target_host(hosts, request.args.get("host")?.as_str()?, bound).ok()?;
    let (actor, name) = (
        sanitize_line(&actor_label(request, locale)),
        sanitize_line(&host.name),
    );
    let args = [("agent", actor.as_str()), ("host", name.as_str())];
    let (key, text) = if is_command {
        (
            "ssh-agent-auto-run",
            crate::i18n::panel_keyed_args(
                SSH_OWNER,
                "agent.auto_ran",
                "Auto-approved a command call by {agent} on {host}",
                &args,
            ),
        )
    } else {
        (
            "ssh-agent-auto-files",
            crate::i18n::panel_keyed_args(
                SSH_OWNER,
                "agent.auto_files",
                "Auto-approved a file operation by {agent} on {host}",
                &args,
            ),
        )
    };
    Some(AutoRunNotice {
        host_id: host.id.clone(),
        key: format!("{key}:{}", host.id),
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::super::lookup::request_host_id;
    use super::super::test_support::*;
    use super::*;
    use std::time::Instant;

    fn decide_with(host: &SshHost, instance: Option<u64>, bound: Option<&str>) -> Decision {
        let request = exec_request(&host.name);
        decide_for(
            &request,
            Some(std::slice::from_ref(host)),
            true,
            &LocalScope::default(),
            "zh-CN",
            bound,
            &|_| instance,
        )
    }

    fn not_connected(decision: Decision) -> bool {
        matches!(&decision, Decision::Fail(CapabilityErrorClass::InvalidParams, m) if m.starts_with("[not_connected]"))
    }

    #[test]
    fn gate_fails_without_a_connection() {
        for target in [host("a1", "web"), auto_host("a1", "web")] {
            assert!(not_connected(decide_with(&target, None, None)));
        }
    }

    #[test]
    fn exec_bound_includes_terminal_instance() {
        let target = host("a1", "web");
        let first = expect_ask(decide_with(&target, Some(1), None))
            .bound
            .unwrap();
        let second = expect_ask(decide_with(&target, Some(2), None))
            .bound
            .unwrap();
        assert_ne!(first, second);
        assert!(not_connected(decide_with(&target, Some(2), Some(&first))));
        expect_ask(decide_with(&target, Some(1), Some(&first)));
    }

    #[test]
    fn a_waiting_command_still_gets_its_auto_run_notice() {
        let target = auto_host("a1", "web");
        let bound = expect_ask(decide_with(&host("a1", "web"), Some(1), None))
            .bound
            .unwrap();
        let notice = auto_run_notice(&exec_request("web"), &[target], "zh-CN", Some(&bound));
        assert_eq!(notice.expect("notice").host_id, "a1");
    }

    #[test]
    fn wait_gate_is_auto_only_with_a_run() {
        let hosts = [host("a1", "web")];
        let mut request = exec_request("web");
        request.capability = "ssh_terminal_wait".into();
        let decide = |running: bool| wait_decision(&request, Some(&hosts), &|_| running);
        assert!(matches!(decide(true), Decision::Auto));
        assert!(matches!(
            decide(false),
            Decision::Fail(CapabilityErrorClass::InvalidParams, m) if m.starts_with("[no_command]")
        ));
    }

    #[test]
    fn exec_dialog_shows_prompt_line_and_shared_terminal_note() {
        let mut fields = expect_ask(decide_with(&host("a1", "web"), Some(1), None))
            .summary
            .fields;
        add_prompt_field(&mut fields, "root@web:/srv# ", "zh-CN");
        let value = |label: &str| {
            fields
                .iter()
                .find(|(name, _)| name == label)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(value("当前提示符"), Some("root@web:/srv# "));
        assert!(value("执行位置").expect("note").contains("你的终端"));
    }

    #[test]
    fn a_multi_line_command_is_refused_before_asking() {
        let mut request = exec_request("web");
        request.args["command"] = "ls\nrm x".into();
        let decision = decide_for(
            &request,
            Some(&[host("a1", "web")]),
            true,
            &LocalScope::default(),
            "zh-CN",
            None,
            &online,
        );
        assert!(matches!(
            decision,
            Decision::Fail(CapabilityErrorClass::InvalidParams, m) if m.contains("单行")
        ));
    }

    #[test]
    fn dialog_no_longer_shows_key_file_fields() {
        let ask = expect_ask(decide_with(&key_host("/keys/deploy"), Some(1), None));
        for (_, value) in ask.summary.fields {
            assert!(!value.contains("/keys/"), "{value}");
        }
    }

    #[test]
    fn decide_asks_by_default() {
        ask_for(&[host("a1", "web")], "web");
    }

    #[test]
    fn decide_auto_when_the_host_is_flagged() {
        let hosts = [auto_host("a1", "web"), host("b2", "db")];
        let decide = |key| {
            decide_for(
                &exec_request(key),
                Some(&hosts),
                true,
                &LocalScope::default(),
                "zh-CN",
                None,
                &|_| Some(1),
            )
        };
        assert!(matches!(decide("web"), Decision::Auto));
        assert!(matches!(decide("db"), Decision::Ask(_)));
    }

    #[test]
    fn decide_never_auto_approves_without_a_usable_trust_store() {
        let hosts = [auto_host("a1", "web")];
        let ask = expect_ask(decide_for(
            &exec_request("web"),
            Some(&hosts),
            false,
            &LocalScope::default(),
            "zh-CN",
            None,
            &|_| Some(1),
        ));
        assert!(ask.remember.is_none());
    }

    #[test]
    fn decide_fails_with_candidates_for_an_ambiguous_host() {
        // 即使重名的都已放行也不猜。
        let hosts = [auto_host("a1", "web"), auto_host("b2", "web")];
        match decide_for(
            &exec_request("web"),
            Some(&hosts),
            true,
            &LocalScope::default(),
            "zh-CN",
            None,
            &|_| Some(1),
        ) {
            Decision::Fail(CapabilityErrorClass::InvalidParams, message) => {
                assert!(
                    message.contains("a1") && message.contains("b2"),
                    "{message}"
                )
            }
            other => panic!("expected InvalidParams, got {other:?}"),
        }
    }

    #[test]
    fn decide_fails_when_the_project_is_not_loaded() {
        let request = exec_request("web");
        match decide(&GateContext {
            request: &request,
            workspace: None,
            locale: "zh-CN",
            bound: None,
        }) {
            Decision::Fail(CapabilityErrorClass::ProjectUnavailable, message) => {
                assert_eq!(message, "项目尚未载入")
            }
            other => panic!("expected ProjectUnavailable, got {other:?}"),
        }
    }

    #[test]
    fn decide_fails_on_malformed_args_without_echoing_them() {
        let mut request = exec_request("web");
        request.args = serde_json::json!({ "command": COMMAND });
        match decide_for(
            &request,
            Some(&[auto_host("a1", "web")]),
            true,
            &LocalScope::default(),
            "zh-CN",
            None,
            &|_| Some(1),
        ) {
            Decision::Fail(CapabilityErrorClass::InvalidParams, message) => {
                assert!(!message.contains("done-marker"), "{message}")
            }
            other => panic!("expected InvalidParams, got {other:?}"),
        }
    }

    #[test]
    fn ask_summary_shows_the_whole_command_and_the_host() {
        let long = format!("{COMMAND} {}", "x".repeat(5_000));
        let mut request = exec_request("web");
        request.args["command"] = long.clone().into();
        let hosts = [host("a1", "web")];
        let ask = expect_ask(decide_for(
            &request,
            Some(&hosts),
            true,
            &LocalScope::default(),
            "zh-CN",
            None,
            &|_| Some(1),
        ));
        assert_eq!(ask.panel, "ssh");
        assert_eq!(ask.summary.title, "在 web 上执行命令");
        let values: Vec<&str> = ask.summary.fields.iter().map(|(_, v)| v.as_str()).collect();
        // 主机、地址在前,命令大小与超时居中,发起方在最后。
        assert_eq!(values[..2], ["web", "u@h:22"]);
        assert_eq!(values.last(), Some(&"Claude"));
        assert_eq!(values.len(), 6, "{values:?}");
        assert_eq!(ask.summary.detail.as_deref(), Some(long.as_str()));

        request.actor = None;
        let ask = expect_ask(decide_for(
            &request,
            Some(&hosts),
            true,
            &LocalScope::default(),
            "zh-CN",
            None,
            &|_| Some(1),
        ));
        let last = ask.summary.fields.last().expect("fields");
        assert_eq!(last.1, "未知");
    }

    #[test]
    fn ask_offers_remember_that_targets_this_host() {
        let ask = ask_for(&[host("z9", "db"), host("a1", "web")], "web");
        let offer = ask.remember.expect("remember offer");
        assert_eq!(offer.label, "批准并对这台主机不再询问");
        match offer.on_remember {
            crate::app::Message::Ssh(crate::extensions::ssh::Message::AgentAutoApprove {
                project_id,
                host_id,
                fingerprint,
            }) => {
                assert_eq!(project_id, 7);
                assert_eq!(host_id, "a1");
                // 「不再询问」认主机指纹;审批绑定另带终端实例号。
                assert_eq!(
                    Some(fingerprint),
                    Some(host_fingerprint(&host("a1", "web")))
                );
                assert!(ask.bound.expect("bound").ends_with("terminal=1"));
            }
            other => panic!("unexpected message {other:?}"),
        }
    }

    #[test]
    fn the_dialog_shows_the_command_size_and_timeout() {
        let fields = ask_for(&[host("a1", "web")], "web").summary.fields;
        let value = |label: &str| {
            fields
                .iter()
                .find(|(l, _)| l == label)
                .map(|(_, v)| v.clone())
        };
        let size = value("命令大小").expect("a size row");
        assert!(size.contains("行") && size.contains("字节"), "{size}");
        assert!(value("超时").expect("a timeout row").contains('秒'));
    }

    #[test]
    fn a_read_shows_its_offset_and_limit() {
        let request = sftp_request(
            "ssh_sftp_read",
            serde_json::json!({ "host": "web", "path": "/etc/hosts", "offset": 4096, "max_bytes": 100 }),
        );
        let hosts = [host("a1", "web")];
        let fields = expect_ask(decide_for(
            &request,
            Some(&hosts),
            true,
            &LocalScope::default(),
            "zh-CN",
            None,
            &|_| Some(1),
        ))
        .summary
        .fields;
        let value = |label: &str| {
            fields
                .iter()
                .find(|(l, _)| l == label)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(value("起始偏移").as_deref(), Some("4096 字节"));
        assert_eq!(value("最多读取").as_deref(), Some("100 字节"));
    }

    #[test]
    fn the_project_row_sits_right_before_the_agent() {
        let mut fields = ask_for(&[host("a1", "web")], "web").summary.fields;
        add_project_field(&mut fields, "我的项目", "zh-CN");
        let n = fields.len();
        assert_eq!(fields[n - 2], ("项目".to_string(), "我的项目".to_string()));
        assert_eq!(fields[n - 1].0, "发起 agent");
    }

    #[test]
    fn a_waiting_request_is_not_auto_approved_by_another_hosts_flag() {
        let bound = ask_for(&[host("a1", "web")], "web").bound.unwrap();
        // 名字现在指向已放行的 b2,但用户看到的是 a1。
        let hosts = [auto_host("b2", "web"), host("a1", "renamed")];
        let again = decide_for(
            &exec_request("web"),
            Some(&hosts),
            true,
            &LocalScope::default(),
            "zh-CN",
            Some(&bound),
            &|_| Some(1),
        );
        assert!(matches!(again, Decision::Ask(_)), "{again:?}");
    }

    #[test]
    fn the_binding_has_no_key_path() {
        let h = key_host("/home/me/id_secret");
        let bound = ask_for(&[h], "web").bound.unwrap();
        assert!(!bound.contains("id_secret"), "{bound}");
    }

    // ---- 自动放行的提示 ----

    #[test]
    fn auto_approved_calls_use_a_keyed_toast_without_the_command_text() {
        let hosts = [auto_host("a1", "web"), auto_host("b2", "db")];
        let notice =
            |key: &str| auto_run_notice(&exec_request(key), &hosts, "zh-CN", None).expect("notice");
        let web = notice("web");
        assert_eq!(
            crate::i18n::render_localized(&web.text, "zh-CN"),
            "已自动放行 Claude 在 web 上的一次命令调用"
        );
        assert!(!format!("{:?}{}", web.text, web.key).contains("done-marker"));
        assert_eq!(web.host_id, "a1");
        // 同一台主机合并,不同主机分开。
        assert_eq!(web.key, notice("a1").key);
        assert_ne!(web.key, notice("db").key);
        assert_eq!(
            request_host_id(&exec_request("web"), &hosts).as_deref(),
            Some("a1")
        );
        assert_eq!(request_host_id(&exec_request("nope"), &hosts), None);
        // 其它能力不产生这条提示。
        let mut other = exec_request("web");
        other.capability = "git_log_selection".into();
        assert!(auto_run_notice(&other, &hosts, "zh-CN", None).is_none());
    }

    // ---- SFTP 工具 ----

    fn sftp_ask(capability: &str, args: serde_json::Value) -> ApprovalSummary {
        let request = sftp_request(capability, args);
        let hosts = [host("a1", "web")];
        expect_ask(decide_for(
            &request,
            Some(&hosts),
            true,
            &LocalScope::default(),
            "zh-CN",
            None,
            &|_| Some(1),
        ))
        .summary
    }

    fn field<'a>(summary: &'a ApprovalSummary, label: &str) -> Option<&'a str> {
        let found = summary.fields.iter().find(|(name, _)| name == label);
        found.map(|(_, value)| value.as_str())
    }

    #[test]
    fn list_summary_names_the_path() {
        for (capability, title) in [
            ("ssh_sftp_list", "在 web 上列目录:/var/log"),
            ("ssh_sftp_read", "在 web 上读取文件:/var/log"),
        ] {
            let summary = sftp_ask(capability, serde_json::json!({ "path": "/var/log" }));
            assert_eq!(summary.title, title);
            assert_eq!(field(&summary, "远端路径"), Some("/var/log"));
            assert_eq!(field(&summary, "地址"), Some("u@h:22"));
            assert_eq!(field(&summary, "发起 agent"), Some("Claude"));
            assert_eq!(summary.detail, None);
        }
    }

    #[test]
    fn write_summary_shows_size_and_overwrite_flag() {
        let ask = |content: &str, overwrite: Option<bool>| {
            let args = serde_json::json!({
                "path": "/etc/motd", "content": content, "overwrite": overwrite,
            });
            sftp_ask("ssh_sftp_write", args)
        };
        let summary = ask("你好", None);
        assert_eq!(summary.title, "在 web 上写入文件:/etc/motd");
        assert_eq!(field(&summary, "大小"), Some("6 字节"));
        assert_eq!(field(&summary, "覆盖"), Some("否,文件已存在则失败"));
        assert_eq!(summary.detail.as_deref(), Some("你好"));
        assert_eq!(field(&summary, "预览"), None);

        let summary = ask("", Some(true));
        assert_eq!(field(&summary, "大小"), Some("0 字节"));
        assert_eq!(field(&summary, "覆盖"), Some("是,文件已存在则替换"));
        assert_eq!(summary.detail, None);

        // 正好 4 KiB 全部展示;再多就只展示开头,并停在字符边界上。
        let exact = "x".repeat(4_096);
        let summary = ask(&exact, None);
        assert_eq!(summary.detail, Some(exact));
        assert_eq!(field(&summary, "预览"), None);
        let summary = ask(&"中".repeat(2_000), None);
        assert_eq!(summary.detail, Some("中".repeat(1_365)));
        assert_eq!(field(&summary, "大小"), Some("6000 字节"));
        assert_eq!(
            field(&summary, "预览"),
            Some("下面只显示开头 4095 字节,共 6000 字节")
        );
    }

    #[test]
    fn sftp_tools_share_the_ssh_decide_gate() {
        let request = exec_request("web");
        let unloaded = GateContext {
            request: &request,
            workspace: None,
            locale: "zh-CN",
            bound: None,
        };
        let project = Project::new();
        for request in sftp_requests() {
            let gate = crate::approval::gate_for(&request.capability).expect("a gate");
            assert!(std::ptr::fn_addr_eq(
                gate.decide,
                decide as fn(&GateContext<'_>) -> Decision
            ));
            let context = GateContext {
                request: &request,
                ..unloaded
            };
            assert!(matches!(
                (gate.decide)(&context),
                Decision::Fail(CapabilityErrorClass::ProjectUnavailable, _)
            ));

            let decide = |hosts: &[SshHost], trust| {
                decide_for(
                    &request,
                    Some(hosts),
                    trust,
                    &project.scope,
                    "zh-CN",
                    None,
                    &|_| Some(1),
                )
            };
            let auto = [auto_host("a1", "web")];
            assert!(matches!(decide(&auto, true), Decision::Auto));
            assert!(expect_ask(decide(&auto, false)).remember.is_none());
            let ask = expect_ask(decide(&[host("a1", "web")], true));
            assert!(ask.remember.is_some() && ask.bound.is_some());
            for unresolved in [&[][..], &[host("a1", "web"), host("b2", "web")]] {
                assert!(matches!(
                    decide(unresolved, true),
                    Decision::Fail(CapabilityErrorClass::InvalidParams, _)
                ));
            }
        }
    }

    #[test]
    fn the_new_tools_share_the_ssh_decide_gate() {
        for capability in ["ssh_sftp_remove", "ssh_sftp_upload", "ssh_sftp_download"] {
            let gate = crate::approval::gate_for(capability).expect(capability);
            let shared = decide as fn(&GateContext<'_>) -> Decision;
            assert!(std::ptr::fn_addr_eq(gate.decide, shared));
            // 上一个测试对其中每个请求走一遍各种判定。
            assert!(sftp_requests().iter().any(|r| r.capability == capability));
        }
    }

    // ---- 删除、上传、下载 ----

    fn transfer(capability: &str, local: &str, remote: &str) -> CapabilityRequest {
        let args = serde_json::json!({ "local_path": local, "remote_path": remote });
        sftp_request(capability, args)
    }

    fn summary_in(project: &Project, request: &CapabilityRequest) -> ApprovalSummary {
        let hosts = [host("a1", "web")];
        let scope = &project.scope;
        expect_ask(decide_for(
            request,
            Some(&hosts),
            true,
            scope,
            "zh-CN",
            None,
            &|_| Some(1),
        ))
        .summary
    }

    /// 免确认的主机也一样:都以参数错误结束,既不询问也不放行。
    fn refusal(project: &Project, request: &CapabilityRequest) -> String {
        let decide = |host: SshHost| {
            let hosts = [host];
            let decision = decide_for(
                request,
                Some(&hosts),
                true,
                &project.scope,
                "zh-CN",
                None,
                &|_| Some(1),
            );
            match decision {
                Decision::Fail(CapabilityErrorClass::InvalidParams, message) => message,
                other => panic!("expected InvalidParams, got {other:?}"),
            }
        };
        let message = decide(host("a1", "web"));
        assert_eq!(decide(auto_host("a1", "web")), message);
        message
    }

    #[test]
    fn decide_rejects_a_local_path_outside_the_project_before_asking() {
        let project = Project::new();
        let outside = project.dir.path().join("MARK");
        std::fs::write(&outside, "x").unwrap();
        for local in ["../MARK", outside.to_str().unwrap()] {
            let request = transfer("ssh_sftp_upload", local, "/srv/a");
            let message = refusal(&project, &request);
            assert!(message.contains("项目目录内"), "{message}");
            assert!(!message.contains("MARK"), "{message}");
        }
        let new = project.dir.path().join("NEW");
        for local in ["../NEW", new.to_str().unwrap()] {
            let request = transfer("ssh_sftp_download", local, "/srv/a");
            let message = refusal(&project, &request);
            assert!(message.contains("项目目录内"), "{message}");
            assert!(!message.contains("NEW"), "{message}");
        }
    }

    #[test]
    fn decide_rejects_a_directory_local_path() {
        let project = Project::new();
        for capability in ["ssh_sftp_upload", "ssh_sftp_download"] {
            refusal(&project, &transfer(capability, "build", "/srv/a"));
        }
        // 下载不覆盖已有文件。
        let existing = transfer("ssh_sftp_download", UPLOAD_SOURCE, "/srv/a");
        assert!(refusal(&project, &existing).contains("已存在"));
    }

    #[test]
    fn upload_rejects_files_over_the_size_cap_before_connecting() {
        let project = Project::new();
        let big = std::fs::File::create(project.root().join("big")).unwrap();
        let request = transfer("ssh_sftp_upload", "big", "/srv/a");
        big.set_len(64 * 1024 * 1024).unwrap();
        let summary = summary_in(&project, &request);
        assert_eq!(field(&summary, "大小"), Some("67108864 字节"));
        big.set_len(64 * 1024 * 1024 + 1).unwrap();
        assert!(refusal(&project, &request).contains("太大"));
    }

    #[test]
    fn transfer_summaries_show_both_paths_and_size() {
        let project = Project::new();
        // 绝对路径也按项目内的相对路径展示。
        let absolute = project.root().join(UPLOAD_SOURCE);
        for local in [UPLOAD_SOURCE, absolute.to_str().unwrap()] {
            let request = transfer("ssh_sftp_upload", local, "/srv/a.bin");
            let summary = summary_in(&project, &request);
            assert_eq!(summary.title, "上传文件到 web:/srv/a.bin");
            assert_eq!(field(&summary, "本地文件"), Some(UPLOAD_SOURCE));
            assert_eq!(field(&summary, "远端路径"), Some("/srv/a.bin"));
            assert_eq!(field(&summary, "大小"), Some("9 字节"));
            assert_eq!(field(&summary, "覆盖"), Some("否,文件已存在则失败"));
        }
        let request = transfer("ssh_sftp_download", DOWNLOAD_TARGET, "/srv/a.bin");
        let summary = summary_in(&project, &request);
        assert_eq!(summary.title, "从 web 下载文件:/srv/a.bin");
        assert_eq!(field(&summary, "远端路径"), Some("/srv/a.bin"));
        assert_eq!(field(&summary, "保存到"), Some(DOWNLOAD_TARGET));
        assert_eq!(field(&summary, "覆盖"), Some("否,文件已存在则失败"));
        assert_eq!(field(&summary, "大小"), None);
    }

    /// 展示的是解析后的文件,而不是 agent 给的名字。
    #[test]
    fn an_upload_through_a_link_shows_the_real_file() {
        let project = Project::new();
        let link = project.root().join("harmless.txt");
        std::os::unix::fs::symlink(project.root().join(UPLOAD_SOURCE), link).unwrap();
        let request = transfer("ssh_sftp_upload", "harmless.txt", "/srv/a");
        let summary = summary_in(&project, &request);
        assert_eq!(field(&summary, "本地文件"), Some(UPLOAD_SOURCE));
    }

    #[test]
    fn remove_summary_names_the_path() {
        let summary = sftp_ask(
            "ssh_sftp_remove",
            serde_json::json!({ "path": "/srv/old/" }),
        );
        assert_eq!(summary.title, "在 web 上删除:/srv/old");
        assert_eq!(field(&summary, "远端路径"), Some("/srv/old"));
        assert_eq!(field(&summary, "操作"), Some("删除文件或空目录"));
    }

    #[test]
    fn a_very_long_path_is_shortened_in_the_title_only() {
        let path = format!("/start/{}/end.txt", "\u{202e}中".repeat(500));
        let summary = sftp_ask("ssh_sftp_remove", serde_json::json!({ "path": path }));
        assert!(summary.title.chars().count() < 100, "{}", summary.title);
        assert!(summary.title.contains("/start/") && summary.title.ends_with("/end.txt"));
        assert!(summary.title.contains('…') && !summary.title.contains('\u{202e}'));
        assert_eq!(field(&summary, "远端路径"), Some(path.as_str()));
        assert_eq!(title_path(&"x".repeat(80)), "x".repeat(80));
    }

    /// 路径由 agent 提供,主机名来自项目里可写的文件:都不能把标题撑长,完整值在字段里。
    #[test]
    fn long_paths_and_host_names_never_stretch_a_title() {
        let project = Project::new();
        let path = format!("/{}", "p".repeat(4_999));
        let name = "h".repeat(5_000);
        let hosts = [host("a1", &name)];
        let mut requests = sftp_requests().to_vec();
        requests.push(exec_request("a1"));
        // `ssh_list_hosts` 与 `ssh_terminal_wait` 从不询问,没有标题;其余一个不漏。
        assert_eq!(requests.len(), dozer_panel_ssh::SPECS.len() - 2);
        for mut request in requests {
            request.args["host"] = "a1".into();
            let has_path = ["path", "remote_path"].into_iter().any(|key| {
                let found = request.args.get(key).is_some();
                if found {
                    request.args[key] = path.clone().into();
                }
                found
            });
            for locale in ["zh-CN", "en"] {
                let scope = &project.scope;
                let summary = expect_ask(decide_for(
                    &request,
                    Some(&hosts),
                    true,
                    scope,
                    locale,
                    None,
                    &|_| Some(1),
                ))
                .summary;
                let length = summary.title.chars().count();
                assert!(length < 200, "{} {locale}: {length}", request.capability);
                let shown = |value: &str| summary.fields.iter().any(|(_, v)| v == value);
                assert!(shown(&name), "{}", request.capability);
                assert_eq!(shown(&path), has_path, "{}", request.capability);
            }
        }
    }

    /// 自动放行时日志与 Toast 只用 [`AutoRunNotice`] 的字段。
    #[test]
    fn write_content_never_reaches_logs_or_toast_text() {
        let hosts = [auto_host("a1", "web")];
        for request in sftp_requests() {
            let notice = auto_run_notice(&request, &hosts, "zh-CN", None).expect("notice");
            assert_eq!(
                crate::i18n::render_localized(&notice.text, "zh-CN"),
                "已自动放行 Claude 在 web 上的一次文件操作"
            );
            let everything = format!("{:?} {} {}", notice.text, notice.key, notice.host_id);
            assert!(!everything.contains("secret-content"), "{everything}");
            assert!(!everything.contains("config.toml"), "{everything}");
            assert!(!everything.contains("load-"), "{everything}");
            // 不与命令的提示互相顶掉。
            let exec = auto_run_notice(&exec_request("web"), &hosts, "zh-CN", None).unwrap();
            assert_ne!(notice.key, exec.key);
        }
    }

    // ---- 「批准并不再询问」之后重新判定其余待审请求 ----

    #[test]
    fn remembering_a_host_releases_its_other_waiting_requests_only() {
        use crate::approval::{
            ApprovalChoice, ApprovalOutcome, ApprovalQueue, Enqueued, newly_auto,
        };
        let mut hosts = vec![host("a1", "web"), host("b2", "db")];
        let mut queue = ApprovalQueue::default();
        let now = Instant::now();
        // 同一台主机一条按名称、一条按 id;中间夹着另一台主机的请求。
        let ids: Vec<_> = [("r1", "web"), ("r2", "db"), ("r3", "a1")]
            .into_iter()
            .map(|(request_id, key)| {
                let request = CapabilityRequest {
                    request_id: request_id.into(),
                    ..exec_request(key)
                };
                let ask = ask_for(&hosts, key);
                match queue.enqueue(now, 7, request, ask) {
                    Enqueued::Queued(id) => id,
                    other => panic!("not queued: {other:?}"),
                }
            })
            .collect();
        let released = |queue: &ApprovalQueue, hosts: &[SshHost]| {
            newly_auto(queue.iter(), |pending| {
                let bound = pending.ask.bound.as_deref();
                Some(decide_for(
                    &pending.request,
                    Some(hosts),
                    true,
                    &LocalScope::default(),
                    "zh-CN",
                    bound,
                    &|_| Some(1),
                ))
            })
        };
        assert!(released(&queue, &hosts).is_empty());

        let first = queue
            .resolve(now, 0, ids[0], ApprovalChoice::ApproveAndRemember)
            .expect("resolved");
        assert_eq!(first.outcome, ApprovalOutcome::Approved { remember: true });
        hosts[0].agent_auto_approve = true; // `AgentAutoApprove` 的效果
        assert_eq!(released(&queue, &hosts), [ids[2]]);
        assert!(queue.iter().any(|pending| pending.id == ids[1]));
    }

    #[test]
    fn an_unusable_terminal_is_refused_before_asking() {
        let busy = || Err("[terminal_busy] 忙".to_string());
        let refused = refuse_unusable_terminal(Decision::Auto, busy());
        assert!(matches!(refused, Decision::Fail(_, message) if message.contains("忙")));
        assert!(matches!(
            refuse_unusable_terminal(Decision::Auto, Ok(())),
            Decision::Auto
        ));
        // 原本就失败的,保留原来的原因。
        let other = Decision::Fail(CapabilityErrorClass::Internal, "原因".into());
        let kept = refuse_unusable_terminal(other, busy());
        assert!(matches!(kept, Decision::Fail(_, message) if message == "原因"));
    }
}
