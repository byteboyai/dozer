//! 自动放行与私钥文件:用户批准的是哪个**文件**,而不只是哪个路径。
//!
//! 攻击者模型:能随意改项目目录里的东西(含符号链接),改不了外面的。

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use super::*;
use crate::approval::{ApprovalAsk, Decision};

const CHANGED: &str = "主机配置在等待审批期间被修改";

/// 临时目录里的 `project/`、`keys/`(两把项目外的私钥)与信任库;路径都已规范化。
struct Fixture {
    root: PathBuf,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for sub in ["project", "keys"] {
            std::fs::create_dir(root.join(sub)).unwrap();
        }
        for key in ["deploy", "admin"] {
            std::fs::write(root.join("keys").join(key), key).unwrap();
        }
        Self { root, _dir: dir }
    }

    fn project(&self) -> PathBuf {
        self.root.join("project")
    }

    fn key(&self, name: &str) -> PathBuf {
        self.root.join("keys").join(name)
    }

    fn store(&self) -> trust::TrustStore {
        trust::TrustStore::at(self.root.join("trust.json"))
    }

    /// 项目配置一台用 `key_path` 认证的主机并载入。
    fn load(&self, key_path: &Path) -> WorkspaceState {
        save_hosts(&self.project(), &[host(key_path.to_str().unwrap())]).unwrap();
        state_for_project(&self.project(), 1, self.store())
    }

    fn reload(&self, ws: &mut WorkspaceState) {
        reload_from_disk(ws, &self.project(), 1);
    }

    fn run(&self, ws: &mut WorkspaceState, msg: Message) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        update(ws, msg, 1, &self.project(), rt.handle(), |_| {});
    }

    /// 审批框里点「批准并不再询问」。
    fn remember(&self, ws: &mut WorkspaceState) {
        let offer = ask(ws).remember.expect("remember offer");
        let crate::app::Message::Ssh(msg) = offer.on_remember else {
            panic!("expected an ssh message");
        };
        self.run(ws, msg);
        assert!(ws.hosts[0].agent_auto_approve);
    }

    /// 用当前载入的主机伪造一条信任(绕过一切检查直接写文件)。
    fn forge_trust(&self, ws: &WorkspaceState) {
        let fingerprint = trust::host_fingerprint(&ws.hosts[0]);
        self.store()
            .set_trusted(1, "h1", &fingerprint, true)
            .unwrap();
    }

    /// 这台主机怎么都不能放行:伪造的条目、回调消息、表单开关全都无效。
    fn assert_never_trusted(&self, key_path: &Path) {
        let mut ws = self.load(key_path);
        self.forge_trust(&ws);
        self.reload(&mut ws);
        assert!(!ws.hosts[0].agent_auto_approve, "forged: {key_path:?}");
        match decide(&ws) {
            Decision::Ask(ask) => assert!(ask.remember.is_none(), "{key_path:?}"),
            // 找不到的私钥根本不会进审批框。
            Decision::Fail(..) => {}
            other => panic!("expected Ask or Fail for {key_path:?}, got {other:?}"),
        }

        std::fs::remove_file(self.root.join("trust.json")).unwrap();
        let grant = Message::AgentAutoApprove {
            project_id: 1,
            host_id: "h1".into(),
            fingerprint: trust::host_fingerprint(&ws.hosts[0]),
        };
        for msg in [
            grant,
            Message::EditHostStart("h1".into()),
            Message::DraftAgentAutoApproveToggled(true),
            Message::DraftSave,
        ] {
            self.run(&mut ws, msg);
            assert!(!ws.hosts[0].agent_auto_approve, "{key_path:?}");
        }
        assert!(!self.root.join("trust.json").exists(), "{key_path:?}");
    }
}

fn host(key_path: &str) -> SshHost {
    let json = serde_json::json!({
        "id": "h1", "name": "web", "host": "example.com", "port": 22, "username": "git",
        "auth": { "PrivateKey": { "key_path": key_path } },
    });
    serde_json::from_value(json).unwrap()
}

fn request() -> dozer_core::protocol::CapabilityRequest {
    dozer_core::protocol::CapabilityRequest {
        request_id: "r".into(),
        project_id: 1,
        capability: "ssh_exec".into(),
        args: serde_json::json!({ "host": "h1", "command": "id" }),
        deadline_ms: u64::MAX,
        concurrency: dozer_core::protocol::CapabilityConcurrency::Parallel,
        mutating: true,
        actor: None,
    }
}

fn decide(ws: &WorkspaceState) -> Decision {
    let available = ws.agent_trust_available();
    let scope = ws.local_scope();
    agent::decide_for(&request(), Some(ws.hosts()), available, scope, "en", None)
}

fn ask(ws: &WorkspaceState) -> ApprovalAsk {
    match decide(ws) {
        Decision::Ask(ask) => *ask,
        other => panic!("expected Ask, got {other:?}"),
    }
}

/// 现在执行会打开哪个私钥文件。
fn exec_key(ws: &WorkspaceState, bound: Option<&str>) -> Result<PathBuf, String> {
    let job = agent::prepare_job(&request(), ws.hosts(), ws.local_scope(), bound, 0)?;
    match &job.host().auth {
        AuthMethod::PrivateKey { key_path } => Ok(key_path.into()),
        AuthMethod::Password => panic!("expected key auth"),
    }
}

fn repoint(link: &Path, target: &Path) {
    let _ = std::fs::remove_file(link);
    symlink(target, link).unwrap();
}

#[test]
fn a_key_outside_the_project_can_be_trusted() {
    let f = Fixture::new();
    let mut ws = f.load(&f.key("deploy"));
    f.remember(&mut ws);
    f.reload(&mut ws);
    assert!(matches!(decide(&ws), Decision::Auto));
}

#[test]
fn a_key_inside_the_project_is_never_trusted() {
    let f = Fixture::new();
    let key = f.project().join("k");
    std::fs::write(&key, "k").unwrap();
    f.assert_never_trusted(&key);
    // 从外面经符号链接指进项目也一样。
    let link = f.key("into-project");
    symlink(&key, &link).unwrap();
    f.assert_never_trusted(&link);
}

#[test]
fn relative_tilde_missing_and_dangling_key_paths_fail_closed() {
    let f = Fixture::new();
    let dangling = f.key("dangling");
    symlink(f.key("nowhere"), &dangling).unwrap();
    for path in [
        Path::new("Cargo.toml"), // 相对路径:相对谁都不算数,即使工作目录下真有
        Path::new("~/.ssh/id_ed25519"),
        Path::new(""),
        &f.key("missing"),
        &dangling,
    ] {
        f.assert_never_trusted(path);
        let ws = f.load(path);
        // 私钥找不到:不问用户,直接拒绝;执行侧同样失败。
        assert!(matches!(decide(&ws), Decision::Fail(..)), "{path:?}");
        assert!(exec_key(&ws, None).is_err(), "{path:?}");
    }
}

#[test]
fn a_project_symlink_to_an_outside_key_repointed_to_another_outside_key_turns_trust_off_after_reload()
 {
    let f = Fixture::new();
    let link = f.project().join("k");
    symlink(f.key("deploy"), &link).unwrap();
    let mut ws = f.load(&link);
    f.remember(&mut ws);
    repoint(&link, &f.key("admin"));
    f.reload(&mut ws);
    assert!(!ws.hosts[0].agent_auto_approve);
    assert!(matches!(decide(&ws), Decision::Ask(_)));
}

#[test]
fn before_a_reload_execution_still_uses_the_originally_resolved_key_file() {
    let f = Fixture::new();
    let link = f.project().join("k");
    symlink(f.key("deploy"), &link).unwrap();
    let mut ws = f.load(&link);
    f.remember(&mut ws);
    repoint(&link, &f.key("admin"));
    assert!(matches!(decide(&ws), Decision::Auto));
    assert_eq!(exec_key(&ws, None).unwrap(), f.key("deploy"));
}

#[test]
fn the_same_through_a_symlinked_directory_in_the_path() {
    let f = Fixture::new();
    let other = f.root.join("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("deploy"), "other").unwrap();
    let link = f.project().join("dir");
    symlink(f.root.join("keys"), &link).unwrap();
    let mut ws = f.load(&link.join("deploy"));
    f.remember(&mut ws);
    repoint(&link, &other);
    assert_eq!(exec_key(&ws, None).unwrap(), f.key("deploy"));
    f.reload(&mut ws);
    assert!(!ws.hosts[0].agent_auto_approve);
}

#[test]
fn a_symlink_repointed_while_an_approval_waits_never_uses_the_second_key() {
    let f = Fixture::new();
    let link = f.project().join("k");
    symlink(f.key("deploy"), &link).unwrap();
    let mut ws = f.load(&link);
    let bound = ask(&ws).bound.unwrap();
    repoint(&link, &f.key("admin"));
    assert_eq!(exec_key(&ws, Some(&bound)).unwrap(), f.key("deploy"));
    // 期间重新载入过:主机已不是用户看到的那台。
    f.reload(&mut ws);
    assert_eq!(exec_key(&ws, Some(&bound)).unwrap_err(), CHANGED);
}

#[test]
fn the_approval_dialog_shows_the_resolved_key_path() {
    let f = Fixture::new();
    let paths = |key_path: &Path| -> Vec<String> {
        let fields = ask(&f.load(key_path)).summary.fields;
        let values = fields.into_iter().map(|(_, value)| value);
        values.filter(|value| value.contains('/')).collect()
    };
    let text = |path: &Path| path.to_str().unwrap().to_string();
    let link = f.project().join("k");
    symlink(f.key("deploy"), &link).unwrap();
    assert_eq!(paths(&link), [text(&f.key("deploy")), text(&link)]);
    // 两者相同时只列一次。
    assert_eq!(paths(&f.key("deploy")), [text(&f.key("deploy"))]);
}

#[test]
fn the_bound_string_contains_neither_key_path() {
    let f = Fixture::new();
    let link = f.project().join("configured-name");
    symlink(f.key("deploy"), &link).unwrap();
    let bound = ask(&f.load(&link)).bound.unwrap();
    for part in ["configured-name", "deploy", "keys"] {
        assert!(!bound.contains(part), "{bound}");
    }
}

/// 只监听、统计有没有人连上来的端口。
async fn listener() -> (tokio::net::TcpListener, u16) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
}

#[tokio::test]
async fn an_in_project_key_replaced_by_a_symlink_after_approval_fails_as_changed() {
    let f = Fixture::new();
    let key = f.project().join("k");
    std::fs::write(&key, "k").unwrap();
    let ws = f.load(&key);
    let bound = ask(&ws).bound.unwrap();
    let job =
        agent::prepare_job(&request(), ws.hosts(), ws.local_scope(), Some(&bound), 0).unwrap();
    repoint(&key, &f.key("admin"));

    let (listener, port) = listener().await;
    let target = SshHost {
        host: "127.0.0.1".into(),
        port,
        ..job.host().clone()
    };
    let limit = std::time::Duration::from_secs(5);
    let id = agent::Action::Exec {
        command: "id".into(),
        timeout_secs: 5,
    };
    let result = agent::connect_and_run(target, None, id, limit).await;
    assert!(
        matches!(result, Err(agent::JobError::HostChanged)),
        "{result:?}"
    );
    let connection = std::time::Duration::from_millis(100);
    assert!(
        tokio::time::timeout(connection, listener.accept())
            .await
            .is_err(),
        "nothing may connect"
    );
}

/// 表单上点开开关之后、保存之前,项目里的符号链接被改指向另一把私钥。
#[test]
fn a_key_swapped_while_the_form_is_open_is_not_trusted_on_save() {
    let f = Fixture::new();
    let link = f.project().join("k");
    symlink(f.key("deploy"), &link).unwrap();
    let mut ws = f.load(&link);
    f.run(&mut ws, Message::EditHostStart("h1".into()));
    f.run(&mut ws, Message::DraftAgentAutoApproveToggled(true));
    assert!(ws.editing().unwrap().agent_auto_approve);
    repoint(&link, &f.key("admin"));
    f.run(&mut ws, Message::DraftSave);
    assert!(!ws.hosts[0].agent_auto_approve);
}

#[test]
fn the_form_turns_the_toggle_off_for_a_key_that_cannot_be_trusted() {
    let f = Fixture::new();
    std::fs::write(f.project().join("k"), "k").unwrap();
    let mut ws = f.load(&f.key("deploy"));
    let path = |path: PathBuf| Message::DraftKeyPathChanged(path.to_str().unwrap().into());
    f.run(&mut ws, Message::EditHostStart("h1".into()));
    f.run(&mut ws, Message::DraftAgentAutoApproveToggled(true));
    f.run(&mut ws, path(f.project().join("k")));
    assert!(!ws.editing().unwrap().key_allows_trust());
    assert!(!ws.editing().unwrap().agent_auto_approve);
    // 换回可放行的钥匙后要再点一次。
    f.run(&mut ws, path(f.key("admin")));
    assert!(ws.editing().unwrap().key_allows_trust());
    assert!(!ws.editing().unwrap().agent_auto_approve);
    f.run(&mut ws, Message::DraftAgentAutoApproveToggled(true));
    f.run(&mut ws, Message::DraftSave);
    assert!(ws.hosts[0].agent_auto_approve);
}

#[test]
fn a_changed_key_file_is_reported_like_a_changed_host() {
    let result = agent::job_result("r", Err(agent::JobError::HostChanged));
    assert_eq!(result.error.unwrap().message, CHANGED);
}

/// 写入口自己也把关,不只靠界面与消息处理。
#[test]
fn recording_trust_for_a_key_inside_the_project_writes_nothing() {
    let f = Fixture::new();
    std::fs::write(f.project().join("k"), "k").unwrap();
    let ws = f.load(&f.project().join("k"));
    f.store().record(1, &ws.hosts[0], true).unwrap();
    assert!(!f.root.join("trust.json").exists());
}
