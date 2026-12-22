//! 审批门禁:这次请求要不要问用户、审批框里展示什么、免确认放行时的提示。

use dozer_core::protocol::{CapabilityErrorClass, CapabilityRequest};

use super::action::{self, Action};
use super::lookup::target_host;
use crate::approval::{
    ApprovalAsk, ApprovalSummary, Decision, GateContext, RememberOffer, sanitize_line,
};
use crate::extensions::ssh::trust::host_fingerprint;
use crate::extensions::ssh::{self, AuthMethod, SSH_OWNER, SshHost, t};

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
    let Action::Exec { command, .. } = action;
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
                    "Private key file (not found, the command will fail)",
                    locale,
                ),
                key_path.clone(),
            )),
        }
    }
    fields.push((
        t("agent.field_agent", "Agent", locale),
        actor_label(request, locale),
    ));
    Decision::Ask(Box::new(ApprovalAsk {
        panel: "ssh",
        summary: ApprovalSummary {
            title: crate::i18n::panel_text_args(
                SSH_OWNER,
                "agent.exec_title",
                "Run a command on {host}",
                locale,
                &[("host", &host.name)],
            ),
            fields,
            detail: Some(command),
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

fn actor_label(request: &CapabilityRequest, locale: &str) -> String {
    request
        .actor
        .clone()
        .unwrap_or_else(|| t("agent.unknown", "unknown", locale))
}

/// 免确认放行一条命令后给用户看的提示。
pub(crate) struct AutoRunNotice {
    pub(crate) host_id: String,
    /// Toast 去重键:同一台主机合并成一条。
    pub(crate) key: String,
    pub(crate) text: dozer_model::LocalizedText,
}

/// 只说谁、在哪台主机上,不含命令文本。不是 `ssh_exec` 或主机解析不到时为 `None`。
pub(crate) fn auto_run_notice(
    request: &CapabilityRequest,
    hosts: &[SshHost],
    locale: &str,
    bound: Option<&str>,
) -> Option<AutoRunNotice> {
    if request.capability != dozer_panel_ssh::EXEC.decl.name {
        return None;
    }
    let (key, _) = action::parse(request).ok()?;
    let host = target_host(hosts, &key, bound).ok()?;
    Some(AutoRunNotice {
        host_id: host.id.clone(),
        key: format!("ssh-agent-auto-run:{}", host.id),
        text: crate::i18n::panel_keyed_args(
            SSH_OWNER,
            "agent.auto_ran",
            "{agent} ran a command on {host}",
            &[
                ("agent", &sanitize_line(&actor_label(request, locale))),
                ("host", &sanitize_line(&host.name)),
            ],
        ),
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
