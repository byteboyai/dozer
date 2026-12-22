//! 审批门禁:这次请求要不要问用户、审批框里展示什么、免确认放行时的提示。

use dozer_core::protocol::{CapabilityErrorClass, CapabilityRequest};

use super::action::{self, Action};
use super::lookup::target_host;
use crate::approval::{
    ApprovalAsk, ApprovalSummary, Decision, GateContext, RememberOffer, sanitize_line,
};
use crate::extensions::ssh::trust::host_fingerprint;
use crate::extensions::ssh::{self, AuthMethod, SSH_OWNER, SshHost, t};

/// 审批框里最多展示的待写入内容。
const WRITE_PREVIEW_BYTES: usize = 4 * 1024;

/// `ssh_*` 工具共用的审批门禁(登记在 `approval::GATES`)。
pub(crate) fn decide(ctx: &GateContext<'_>) -> Decision {
    let hosts = ctx.workspace.map(|ws| ws.ssh.hosts());
    let trust_available = ctx
        .workspace
        .is_some_and(|ws| ws.ssh.agent_trust_available());
    decide_for(ctx.request, hosts, trust_available, ctx.locale, ctx.bound)
}

/// [`decide`] 的纯逻辑;`hosts` 为 `None` 表示项目尚未载入;`trust_available`
/// 为假(见 `WorkspaceState::agent_trust_available`),或主机的私钥不允许放行时,从不放行,也不提供「不再询问」。
pub(in crate::extensions::ssh) fn decide_for(
    request: &CapabilityRequest,
    hosts: Option<&[SshHost]>,
    trust_available: bool,
    locale: &str,
    bound: Option<&str>,
) -> Decision {
    let Some(hosts) = hosts else {
        return Decision::Fail(
            CapabilityErrorClass::ProjectUnavailable,
            "项目尚未载入".into(),
        );
    };
    let target = action::parse(request)
        .and_then(|(key, action)| target_host(hosts, &key, bound).map(|host| (action, host)));
    let (action, host) = match target {
        Ok(target) => target,
        Err(message) => return Decision::Fail(CapabilityErrorClass::InvalidParams, message),
    };
    let trust_available = trust_available && host.key_allows_trust();
    if trust_available && host.agent_auto_approve {
        return Decision::Auto;
    }
    let fingerprint = host_fingerprint(host);
    let mut fields = vec![
        (t("agent.field_host", "Host", locale), host.name.clone()),
        (
            t("agent.field_address", "Address", locale),
            format!("{}@{}:{}", host.username, host.host, host.port),
        ),
    ];
    if let AuthMethod::PrivateKey { key_path } = &host.auth {
        // 先列真正会用的文件;配置的路径不同(经过符号链接)时也列出来。
        match &host.resolved_key {
            Some(key) => {
                fields.push((
                    t("agent.field_key_file", "Private key file", locale),
                    key.path.clone(),
                ));
                if key.path != *key_path {
                    fields.push((
                        t("agent.field_key_configured", "Configured key path", locale),
                        key_path.clone(),
                    ));
                }
            }
            None => fields.push((
                t(
                    "agent.field_key_unresolved",
                    "Private key file (not found, this will fail)",
                    locale,
                ),
                key_path.clone(),
            )),
        }
    }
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
                fingerprint: fingerprint.clone(),
            }),
        }),
        bound: Some(fingerprint),
    }))
}

/// 审批框里与具体动作有关的部分。
struct ActionSummary {
    title: String,
    fields: Vec<(String, String)>,
    detail: Option<String>,
}

/// 只依据参数,不连接主机(所以不知道目标是否已存在)。
fn summarize(action: Action, host: &str, locale: &str) -> ActionSummary {
    let args = |key: &str, fallback: &str, args: &[(&str, &str)]| {
        crate::i18n::panel_text_args(SSH_OWNER, key, fallback, locale, args)
    };
    let path_field = |path: &str| {
        let label = t("agent.field_path", "Remote path", locale);
        (label, path.to_string())
    };
    match action {
        Action::Exec { command, .. } => ActionSummary {
            title: args(
                "agent.exec_title",
                "Run a command on {host}",
                &[("host", host)],
            ),
            fields: Vec::new(),
            detail: Some(command),
        },
        Action::List { path } => ActionSummary {
            title: args(
                "agent.list_title",
                "List a directory on {host}: {path}",
                &[("host", host), ("path", &path)],
            ),
            fields: vec![path_field(&path)],
            detail: None,
        },
        Action::Read { path, .. } => ActionSummary {
            title: args(
                "agent.read_title",
                "Read a file on {host}: {path}",
                &[("host", host), ("path", &path)],
            ),
            fields: vec![path_field(&path)],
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
                (
                    t("agent.field_size", "Size", locale),
                    args(
                        "agent.size_bytes",
                        "{n} bytes",
                        &[("n", &total.to_string())],
                    ),
                ),
                (
                    t("agent.field_overwrite", "Overwrite", locale),
                    if overwrite {
                        t(
                            "agent.overwrite_yes",
                            "Yes, replaces the file if it exists",
                            locale,
                        )
                    } else {
                        t("agent.overwrite_no", "No, fails if the file exists", locale)
                    },
                ),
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
                    &[("host", host), ("path", &path)],
                ),
                fields,
                detail: (shown > 0).then(|| content[..shown].to_string()),
            }
        }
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

/// 只说谁、在哪台主机上、做了哪一类事,不含命令、路径或内容。不是要审批的 `ssh_*`
/// 能力或主机解析不到时为 `None`。
pub(crate) fn auto_run_notice(
    request: &CapabilityRequest,
    hosts: &[SshHost],
    locale: &str,
    bound: Option<&str>,
) -> Option<AutoRunNotice> {
    let (key, action) = action::parse(request).ok()?;
    let host = target_host(hosts, &key, bound).ok()?;
    let (actor, name) = (
        sanitize_line(&actor_label(request, locale)),
        sanitize_line(&host.name),
    );
    let args = [("agent", actor.as_str()), ("host", name.as_str())];
    let (key, text) = match action {
        Action::Exec { .. } => (
            "ssh-agent-auto-run",
            crate::i18n::panel_keyed_args(
                SSH_OWNER,
                "agent.auto_ran",
                "{agent} ran a command on {host}",
                &args,
            ),
        ),
        Action::List { .. } | Action::Read { .. } | Action::Write { .. } => (
            "ssh-agent-auto-files",
            crate::i18n::panel_keyed_args(
                SSH_OWNER,
                "agent.auto_files",
                "{agent} worked with files on {host}",
                &args,
            ),
        ),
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

    #[test]
    fn decide_asks_by_default() {
        ask_for(&[host("a1", "web")], "web");
    }

    #[test]
    fn decide_auto_when_the_host_is_flagged() {
        let hosts = [auto_host("a1", "web"), host("b2", "db")];
        let decide = |key| decide_for(&exec_request(key), Some(&hosts), true, "zh-CN", None);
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
            "zh-CN",
            None,
        ));
        assert!(ask.remember.is_none());
    }

    #[test]
    fn decide_fails_with_candidates_for_an_ambiguous_host() {
        // 即使重名的都已放行也不猜。
        let hosts = [auto_host("a1", "web"), auto_host("b2", "web")];
        match decide_for(&exec_request("web"), Some(&hosts), true, "zh-CN", None) {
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
            "zh-CN",
            None,
        ) {
            Decision::Fail(CapabilityErrorClass::InvalidParams, message) => {
                assert!(!message.contains("done-marker"), "{message}")
            }
            other => panic!("expected InvalidParams, got {other:?}"),
        }
    }

    #[test]
    fn ask_summary_shows_the_whole_command_and_the_host() {
        let long = format!("{COMMAND}\n{}", "x".repeat(5_000));
        let mut request = exec_request("web");
        request.args["command"] = long.clone().into();
        let hosts = [host("a1", "web")];
        let ask = expect_ask(decide_for(&request, Some(&hosts), true, "zh-CN", None));
        assert_eq!(ask.panel, "ssh");
        assert_eq!(ask.summary.title, "在 web 上执行命令");
        let values: Vec<&str> = ask.summary.fields.iter().map(|(_, v)| v.as_str()).collect();
        assert_eq!(values, ["web", "u@h:22", "Claude"]);
        assert_eq!(ask.summary.detail.as_deref(), Some(long.as_str()));

        request.actor = None;
        let ask = expect_ask(decide_for(&request, Some(&hosts), true, "zh-CN", None));
        assert_eq!(ask.summary.fields[2].1, "未知");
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
                assert_eq!(Some(fingerprint), ask.bound);
            }
            other => panic!("unexpected message {other:?}"),
        }
    }

    #[test]
    fn the_approval_dialog_lists_the_key_file_for_key_auth_hosts() {
        let field = |h: SshHost| {
            let fields = ask_for(&[h], "web").summary.fields;
            fields.into_iter().find(|(label, _)| label == "私钥文件")
        };
        let (_, path) = field(key_host("/keys/deploy")).expect("key file field");
        assert_eq!(path, "/keys/deploy");
        assert!(field(host("a1", "web")).is_none());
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
            "zh-CN",
            Some(&bound),
        );
        assert!(matches!(again, Decision::Ask(_)), "{again:?}");
    }

    #[test]
    fn the_binding_has_no_key_path() {
        let mut h = host("a1", "web");
        h.auth = AuthMethod::PrivateKey {
            key_path: "/home/me/id_secret".into(),
        };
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
            "Claude 在 web 上执行了一条命令"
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
        expect_ask(decide_for(&request, Some(&hosts), true, "zh-CN", None)).summary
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

            let decide =
                |hosts: &[SshHost], trust| decide_for(&request, Some(hosts), trust, "zh-CN", None);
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

    /// 自动放行时日志与 Toast 只用 [`AutoRunNotice`] 的字段。
    #[test]
    fn write_content_never_reaches_logs_or_toast_text() {
        let hosts = [auto_host("a1", "web")];
        for request in sftp_requests() {
            let notice = auto_run_notice(&request, &hosts, "zh-CN", None).expect("notice");
            assert_eq!(
                crate::i18n::render_localized(&notice.text, "zh-CN"),
                "Claude 在 web 上操作了文件"
            );
            let everything = format!("{:?} {} {}", notice.text, notice.key, notice.host_id);
            assert!(!everything.contains("secret-content"), "{everything}");
            assert!(!everything.contains("config.toml"), "{everything}");
            // 不与「执行了一条命令」互相顶掉。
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
                    "zh-CN",
                    bound,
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
}
