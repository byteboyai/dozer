//! `agent` 各模块测试共用的主机与请求样例。

use dozer_core::protocol::{CapabilityConcurrency, CapabilityRequest};

use super::gate::decide_for;
use crate::approval::{ApprovalAsk, Decision};
use crate::extensions::ssh::key_file::ResolvedKey;
use crate::extensions::ssh::{AuthMethod, SshHost};

pub(super) fn host(id: &str, name: &str) -> SshHost {
    SshHost {
        id: id.into(),
        name: name.into(),
        host: "h".into(),
        port: 22,
        username: "u".into(),
        auth: AuthMethod::Password,
        agent_auto_approve: false,
        resolved_key: None,
    }
}

pub(super) const COMMAND: &str = "rm -rf /srv/cache && echo done-marker";

pub(super) fn exec_request(host: &str) -> CapabilityRequest {
    CapabilityRequest {
        request_id: format!("req-{host}"),
        project_id: 7,
        capability: "ssh_exec".into(),
        args: serde_json::json!({ "host": host, "command": COMMAND }),
        deadline_ms: u64::MAX,
        concurrency: CapabilityConcurrency::Parallel,
        mutating: true,
        actor: Some("Claude".into()),
    }
}

pub(super) fn auto_host(id: &str, name: &str) -> SshHost {
    SshHost {
        agent_auto_approve: true,
        ..host(id, name)
    }
}

pub(super) fn expect_ask(decision: Decision) -> ApprovalAsk {
    match decision {
        Decision::Ask(ask) => *ask,
        other => panic!("expected Ask, got {other:?}"),
    }
}

pub(super) fn ask_for(hosts: &[SshHost], key: &str) -> ApprovalAsk {
    expect_ask(decide_for(
        &exec_request(key),
        Some(hosts),
        true,
        "zh-CN",
        None,
    ))
}

pub(super) fn key_host(key_path: &str) -> SshHost {
    SshHost {
        auth: AuthMethod::PrivateKey {
            key_path: key_path.into(),
        },
        resolved_key: Some(ResolvedKey::fake(key_path)),
        ..host("a1", "web")
    }
}
