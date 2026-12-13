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
    session.send(&format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"git_log_list","arguments":{{}}}}}}"#
    ));
    let response = session.wait_for(2);
    assert!(
        response["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("不在 git 仓库里")),
        "{response}"
    );
}
