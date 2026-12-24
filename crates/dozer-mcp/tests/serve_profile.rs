//! `serve --profile`:helper/daemon 在没有会话环境时也能起来,full 保持原样。

use dozer_capability::Layer;
use dozer_mcp::McpFeatures;
use dozer_mcp::registry;
use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#;
const INITED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
const LIST: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#;

fn command_with_env(home: &std::path::Path, args: &[&str], envs: &[(&str, &str)]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dozer-mcp"));
    cmd.args(args)
        .env_remove("DOZER_SESSION_ID")
        .env_remove("DIGGER_SESSION_ID")
        .envs(envs.iter().copied())
        .env("HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn command(home: &std::path::Path, args: &[&str]) -> Command {
    command_with_env(home, args, &[])
}

fn list_tools_with_env(
    home: &std::path::Path,
    args: &[&str],
    envs: &[(&str, &str)],
) -> (Vec<String>, String, i32) {
    let mut child = command_with_env(home, args, envs).spawn().expect("spawn");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        for line in [INIT, INITED, LIST] {
            writeln!(stdin, "{line}").expect("write");
        }
    }
    drop(child.stdin.take());
    let out = child.wait_with_output().expect("wait");
    let responses: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("json response"))
        .collect();
    let mut names: Vec<String> = responses
        .iter()
        .find(|v| v["id"] == 2)
        .and_then(|v| v["result"]["tools"].as_array())
        .map(|tools| {
            tools
                .iter()
                .map(|t| t["name"].as_str().unwrap_or_default().to_string())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    (
        names,
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code().unwrap_or(-1),
    )
}

fn list_tools(home: &std::path::Path, args: &[&str]) -> (Vec<String>, String, i32) {
    list_tools_with_env(home, args, &[])
}

/// daemon 的工具集合从注册表算,与 `daemon_profile.rs` 同一口径。
fn daemon_names(with_session: bool) -> Vec<String> {
    let mut names: Vec<String> = McpFeatures::all_tool_names()
        .into_iter()
        .filter(|name| matches!(registry::layer_of(name), Some(Layer::L1 | Layer::L2)))
        .filter(|name| with_session || !registry::requires_session(name))
        .map(str::to_string)
        .collect();
    names.sort();
    names
}

#[test]
fn helper_serve_starts_without_any_session_env() {
    let home = tempfile::tempdir().unwrap();
    let (names, stderr, code) = list_tools(home.path(), &["serve", "--profile", "helper"]);
    assert_eq!(code, 0, "helper 不应因缺会话退出: {stderr}");
    assert_eq!(
        names,
        [
            "apply_precise_edit",
            "git_log_files",
            "git_log_list",
            "locate_in_file"
        ]
    );
}

#[test]
fn daemon_serve_starts_without_any_session_env_and_lists_l1_plus_l2() {
    let home = tempfile::tempdir().unwrap();
    let (names, stderr, code) = list_tools(home.path(), &["serve", "--profile", "daemon"]);
    assert_eq!(code, 0, "daemon 不应因缺会话退出: {stderr}");
    assert_eq!(names, daemon_names(false));
    assert!(!names.contains(&"submit_session_summary".to_string()));
    assert!(!names.iter().any(|n| n.starts_with("browser_")));
}

#[test]
fn daemon_serve_with_a_session_env_lists_submit_session_summary() {
    let home = tempfile::tempdir().unwrap();
    let (names, stderr, code) = list_tools_with_env(
        home.path(),
        &["serve", "--profile", "daemon"],
        &[("DOZER_SESSION_ID", "anything")],
    );
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(names, daemon_names(true));
    assert!(names.contains(&"submit_session_summary".to_string()));
}

#[test]
fn daemon_serve_does_not_need_dozerd_to_start() {
    // 空 HOME:没有 dozerd socket;initialize + tools/list 仍然成功。
    let home = tempfile::tempdir().unwrap();
    let (names, stderr, code) = list_tools(home.path(), &["serve", "--profile", "daemon"]);
    assert_eq!(code, 0, "dozerd 不在时 daemon 也要能启动: {stderr}");
    assert!(!names.is_empty());
}

#[test]
fn full_serve_without_session_still_fails_with_the_golden_message() {
    for args in [vec!["serve"], vec!["serve", "--profile", "full"]] {
        let out = command(home_of(), &args)
            .stdin(Stdio::null())
            .output()
            .expect("spawn");
        assert!(!out.status.success(), "{args:?} 应失败");
        let golden = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/serve_error_golden.txt"),
        )
        .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stderr), golden, "{args:?}");
    }
}

fn home_of() -> &'static std::path::Path {
    std::path::Path::new("/tmp")
}

#[test]
fn unknown_profile_exits_2_with_usage() {
    let out = command(home_of(), &["serve", "--profile", "not-a-profile"])
        .stdin(Stdio::null())
        .output()
        .expect("spawn");
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr
            .lines()
            .any(|line| line.contains("serve [--profile helper|daemon|full|group-chat]")),
        "用法行应列出全部合法取值: {stderr}"
    );
}
