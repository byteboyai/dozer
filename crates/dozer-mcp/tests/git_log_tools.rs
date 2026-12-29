//! `git_log_list` / `git_log_files`:在所有 profile 下进程内读历史,不连
//! dozerd、不看会话(helper profile 也能用)。

use bytegit::testutil::TempRepo;
use dozer_client::Client;
use dozer_mcp::features::McpFeatures;
use dozer_mcp::profile::McpProfile;
use dozer_mcp::server::DozerMcpServer;
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
const INITED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

struct Session {
    child: Child,
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
}

impl Session {
    fn start(repo: &Path, args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_dozer-mcp"))
            .args(args)
            .current_dir(repo)
            .env_remove("DOZER_SESSION_ID")
            .env_remove("DIGGER_SESSION_ID")
            .env("HOME", repo)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn dozer-mcp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        let mut session = Self {
            child,
            stdin,
            stdout,
        };
        session.send(INIT);
        session.wait_for(1);
        session.send(INITED);
        session
    }

    fn send(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").expect("write request");
        self.stdin.flush().expect("flush");
    }

    /// 读到指定 id 的应答为止(通知没有 id,直接跳过)。
    fn wait_for(&mut self, id: u64) -> Value {
        loop {
            let mut line = String::new();
            let read = self.stdout.read_line(&mut line).expect("read response");
            assert!(read > 0, "dozer-mcp closed stdout before id {id}");
            if line.trim().is_empty() {
                continue;
            }
            let value: Value = serde_json::from_str(line.trim()).expect("json response");
            if value["id"] == id {
                return value;
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // 关掉 stdin 让服务退出;不关心退出码。
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn call(session: &mut Session, id: u64, tool: &str, arguments: Value) -> Value {
    session.send(&format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments}}}}}"#
    ));
    let response = session.wait_for(id);
    assert!(response["error"].is_null(), "{tool} failed: {response}");
    response["result"]["structuredContent"].clone()
}

fn offline_server(cwd: &Path) -> DozerMcpServer {
    DozerMcpServer::with_profile(
        Client::new(PathBuf::from("/nonexistent/dozerd.sock")),
        None,
        McpFeatures::all(),
        "t".into(),
        McpProfile::Full,
    )
    .with_cwd(Some(cwd.to_path_buf()))
}

fn tool_names(server: &DozerMcpServer) -> Vec<String> {
    let mut names: Vec<String> = server
        .registered_tools()
        .into_iter()
        .map(|tool| tool.name.to_string())
        .collect();
    names.sort();
    names
}

#[test]
fn the_full_profile_reads_history_without_a_daemon() {
    let repo = TempRepo::new();
    repo.commit_file("a.txt", "one", "第一条");
    let second = repo.commit_file("sub/b.txt", "two", "第二条\n\n正文");

    let names = tool_names(&offline_server(repo.path()));
    for name in ["git_log_list", "git_log_files"] {
        assert!(
            names.contains(&name.to_string()),
            "{name} 未注册: {names:?}"
        );
    }

    // helper profile:没有会话、没有 dozerd,也能在仓库里读历史。
    let mut session = Session::start(repo.path(), &["serve", "--profile", "helper"]);

    let listing = call(&mut session, 2, "git_log_list", serde_json::json!({}));
    let commits = listing["commits"].as_array().expect("commits");
    assert_eq!(commits.len(), 2);
    assert_eq!(commits[0]["id"], second.to_hex());
    assert_eq!(commits[0]["summary"], "第二条");
    assert_eq!(commits[0]["body"], "正文");
    assert_eq!(commits[1]["summary"], "第一条");
    assert_eq!(listing["has_more"], false);

    let files = call(
        &mut session,
        3,
        "git_log_files",
        serde_json::json!({ "commit": second.to_hex() }),
    );
    assert_eq!(files["commit"], second.to_hex());
    let changed = files["files"].as_array().expect("files");
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0]["path"], "sub/b.txt");
    assert_eq!(changed[0]["change"], "added");
    assert_eq!(files["truncated"], false);
}

#[test]
fn outside_a_repository_is_a_readable_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::start(dir.path(), &["serve", "--profile", "helper"]);
    session.send(
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"git_log_list","arguments":{}}}"#,
    );
    let response = session.wait_for(2);
    assert!(
        response["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("不在 git 仓库里")),
        "{response}"
    );
}

fn temp_sock() -> std::path::PathBuf {
    std::path::PathBuf::from(format!("/tmp/dz-gitlog-{}.sock", uuid::Uuid::new_v4()))
}

struct CleanupGuard(std::path::PathBuf);
impl Drop for CleanupGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn start_daemon() -> (
    std::path::PathBuf,
    CleanupGuard,
    std::sync::Arc<dozerd::projects::ProjectStore>,
) {
    let sock = temp_sock();
    let db = std::path::PathBuf::from(format!("/tmp/dz-gitlog-{}.db", uuid::Uuid::new_v4()));
    let projects = std::sync::Arc::new(dozerd::projects::ProjectStore::new(&db).unwrap());
    let stores = dozerd::server::Stores {
        registry: std::sync::Arc::new(dozerd::registry::SessionRegistry::new()),
        projects: projects.clone(),
        bookmarks: std::sync::Arc::new(dozerd::bookmarks::BookmarkStore::new(&db).unwrap()),
        code_health: std::sync::Arc::new(dozerd::code_health::CodeHealthStore::new(&db).unwrap()),
        transcripts: std::sync::Arc::new(dozerd::transcripts::TranscriptStore::open(&db).unwrap()),
        session_summaries: std::sync::Arc::new(
            dozerd::session_summary::SessionSummaryStore::open(&db).unwrap(),
        ),
        summary_jobs: std::sync::Arc::new(
            dozerd::summary_jobs::SummaryJobStore::open(&db).unwrap(),
        ),
        backfill_registry: std::sync::Arc::new(
            dozerd::session_summary_backfill::BackfillRegistry::new(),
        ),
        todos: std::sync::Arc::new(dozerd::todo::TodoStore::new(&db).unwrap()),
        executions: std::sync::Arc::new(
            dozerd::task_execution::TaskExecutionStore::open(&db).unwrap(),
        ),
        categories: std::sync::Arc::new(dozerd::todo_category::CategoryStore::new(&db).unwrap()),
        memories: std::sync::Arc::new(dozerd::memory::MemoryStore::new(&db).unwrap()),
        file_edit_history: std::sync::Arc::new(
            dozerd::file_edit_history::FileEditHistoryStore::new(&db).unwrap(),
        ),
        groups: dozerd::group_service::GroupService::for_tests(),
        apps: bytehost_apps::service::AppService::unavailable("test"),
        locale: std::sync::Arc::new(
            dozerd::locale_settings::LocaleSettingsStore::open(
                &std::env::temp_dir().join(format!("dz-locale-{}.json", uuid::Uuid::new_v4())),
            )
            .unwrap(),
        ),
    };
    let ide_lock_dir = tempfile::tempdir().expect("ide_lock_dir tempdir");
    let s = sock.clone();
    tokio::spawn(async move {
        dozerd::server::serve(
            &s,
            ide_lock_dir.path().to_path_buf(),
            stores,
            dozerd::task_poller::new_in_flight(),
            true,
        )
        .await
    });
    for _ in 0..100 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let guard = CleanupGuard(sock.clone());
    (sock, guard, projects)
}

/// P5 端到端:调用方(`git_log_selection`)走通用总线,GUI 用
/// take/report 扮演提供方;收到的 `Selection` 原样回到 agent。
#[tokio::test]
async fn selection_round_trips_through_the_bus() {
    use dozer_client::NewSession;
    use dozer_core::protocol::CapabilityResult;

    let (sock, _guard, projects) = start_daemon().await;
    let dir = tempfile::tempdir().unwrap();
    let project = projects.open(dir.path().to_str().unwrap()).unwrap();
    let session = Client::new(sock.clone())
        .create(&NewSession {
            name: "测试",
            command: "/bin/sh",
            args: &["-c".into(), "cat".into()],
            cwd: dir.path().to_str().unwrap(),
            cols: 80,
            rows: 24,
            project_id: project.id,
        })
        .await
        .unwrap();
    let provider = Client::new(sock.clone());

    let selection = dozer_git_log::Selection {
        selected: Some(dozer_git_log::SelectedCommit {
            id: "a".repeat(40),
            short_id: "aaaaaaa".into(),
            summary: "fix the thing".into(),
            author: Some("Alice".into()),
            time_unix: 1_700_000_000,
        }),
        selected_file: Some("src/a.rs".into()),
        reason: None,
    };
    let served = {
        let selection = selection.clone();
        tokio::spawn(async move {
            for _ in 0..600 {
                let taken = provider
                    .take_pending_capabilities(project.id, Some("gui-test"))
                    .await
                    .unwrap();
                if let Some(request) = taken.into_iter().next() {
                    assert_eq!(request.capability, "git_log_selection");
                    provider
                        .report_capability_result(
                            CapabilityResult::ok(
                                &request.request_id,
                                serde_json::to_value(&selection).unwrap(),
                            ),
                            Some("gui-test"),
                        )
                        .await
                        .unwrap();
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            panic!("no git_log_selection request was received");
        })
    };

    let server = DozerMcpServer::new(Client::new(sock), session.id);
    let result = dozer_mcp::git_log_tools::git_log_selection(&server)
        .await
        .unwrap();
    served.await.unwrap();
    let value = result.structured_content.expect("structured content");
    assert_eq!(value["selected"]["id"], "a".repeat(40));
    assert_eq!(value["selected"]["summary"], "fix the thing");
    assert_eq!(value["selected_file"], "src/a.rs");
    assert!(value["reason"].is_null());
}

/// `git_log_selection` 与全部 `ssh_*` 是 L3:helper 与 daemon 都不列出它们。
#[test]
fn selection_is_only_in_the_full_profile() {
    use dozer_mcp::features::McpFeatures;
    use dozer_mcp::profile::McpProfile;
    use dozer_mcp::server::DozerMcpServer;

    for profile in [McpProfile::Helper, McpProfile::Daemon] {
        let server = DozerMcpServer::with_profile(
            Client::new(PathBuf::from("/nonexistent/dozerd.sock")),
            None,
            McpFeatures::all(),
            "t".into(),
            profile,
        );
        let names = tool_names(&server);
        assert!(
            !names.contains(&"git_log_selection".to_string()),
            "{profile:?} must not list git_log_selection: {names:?}"
        );
        assert!(names.contains(&"git_log_list".to_string()));
        assert!(
            !names.iter().any(|name| name.starts_with("ssh_")),
            "{profile:?} must not list ssh tools: {names:?}"
        );
    }
    let full = DozerMcpServer::with_profile(
        Client::new(PathBuf::from("/nonexistent/dozerd.sock")),
        None,
        McpFeatures::all(),
        "t".into(),
        McpProfile::Full,
    );
    // 声明的每个 ssh 工具在 full 里都有,所以上面的「都没有」不是空话。
    let listed = tool_names(&full);
    assert_eq!(dozer_panel_ssh::SPECS.len(), 10);
    for spec in dozer_panel_ssh::SPECS {
        assert!(
            listed.contains(&spec.decl.name.to_string()),
            "{}",
            spec.decl.name
        );
    }
}
