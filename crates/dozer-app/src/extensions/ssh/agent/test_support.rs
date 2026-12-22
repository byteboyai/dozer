//! `agent` 各模块测试共用的主机与请求样例。

use std::path::Path;

use dozer_core::protocol::{CapabilityConcurrency, CapabilityRequest};

use super::gate::decide_for;
use super::local::LocalScope;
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
        &LocalScope::default(),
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

/// 对主机 `web` 的 SFTP 请求;`args` 里不必带 `host`。
pub(super) fn sftp_request(capability: &str, mut args: serde_json::Value) -> CapabilityRequest {
    args["host"] = "web".into();
    CapabilityRequest {
        capability: capability.into(),
        args,
        mutating: !matches!(capability, "ssh_sftp_list" | "ssh_sftp_read"),
        ..exec_request("web")
    }
}

pub(super) const UPLOAD_SOURCE: &str = "build/upload-source.bin";
pub(super) const DOWNLOAD_TARGET: &str = "build/download-target.bin";

/// 临时项目,里面有 [`UPLOAD_SOURCE`](9 字节),没有 [`DOWNLOAD_TARGET`]。
pub(super) struct Project {
    pub(super) scope: LocalScope,
    pub(super) dir: tempfile::TempDir,
}

impl Project {
    pub(super) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project_root = dir.path().join("proj");
        std::fs::create_dir_all(project_root.join("build")).unwrap();
        std::fs::write(project_root.join(UPLOAD_SOURCE), "some-data").unwrap();
        let trust_file = dir.path().join("state/trust.json");
        let scope = LocalScope {
            project_root,
            trust_file,
        };
        Self { scope, dir }
    }

    pub(super) fn root(&self) -> &Path {
        &self.scope.project_root
    }
}

/// 每个 SFTP 工具一条合法的请求;上传下载的本地路径相对 [`Project`]。
pub(super) fn sftp_requests() -> [CapabilityRequest; 6] {
    let path = "/srv/app/config.toml";
    [
        sftp_request("ssh_sftp_list", serde_json::json!({ "path": path })),
        sftp_request("ssh_sftp_read", serde_json::json!({ "path": path })),
        sftp_request(
            "ssh_sftp_write",
            serde_json::json!({ "path": path, "content": "secret-content" }),
        ),
        sftp_request("ssh_sftp_remove", serde_json::json!({ "path": path })),
        sftp_request(
            "ssh_sftp_upload",
            serde_json::json!({ "local_path": UPLOAD_SOURCE, "remote_path": path }),
        ),
        sftp_request(
            "ssh_sftp_download",
            serde_json::json!({ "local_path": DOWNLOAD_TARGET, "remote_path": path }),
        ),
    ]
}
