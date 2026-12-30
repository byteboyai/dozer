//! helper profile:没有会话、没有 dozerd、没有 GUI 时的进程内工具。

use dozer_client::Client;
use dozer_mcp::McpFeatures;
use dozer_mcp::profile::McpProfile;
use dozer_mcp::server::DozerMcpServer;
use rmcp::model::Tool;

fn offline_client() -> Client {
    Client::new(std::path::PathBuf::from("/nonexistent/dozerd.sock"))
}

fn helper_in(dir: &std::path::Path) -> DozerMcpServer {
    DozerMcpServer::with_profile(
        offline_client(),
        None,
        McpFeatures::all(),
        "t".into(),
        McpProfile::Helper,
    )
    .with_cwd(Some(dir.to_path_buf()))
}

fn full_in(dir: &std::path::Path) -> DozerMcpServer {
    DozerMcpServer::with_profile(
        offline_client(),
        None,
        McpFeatures::all(),
        "t".into(),
        McpProfile::Full,
    )
    .with_cwd(Some(dir.to_path_buf()))
}

fn tool(server: &DozerMcpServer, name: &str) -> Tool {
    server
        .registered_tools()
        .into_iter()
        .find(|t| t.name == name)
        .unwrap_or_else(|| panic!("{name} 未注册"))
}

fn schema(tool: &Tool) -> serde_json::Value {
    serde_json::Value::Object((*tool.input_schema).clone())
}

#[test]
fn helper_lists_the_local_tools() {
    let dir = tempfile::tempdir().unwrap();
    let mut names: Vec<String> = helper_in(dir.path())
        .registered_tools()
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    names.sort();
    assert_eq!(names, ["git_log_files", "git_log_list"]);
}

#[test]
fn helper_tool_schemas_match_the_full_profile() {
    let dir = tempfile::tempdir().unwrap();
    let helper = helper_in(dir.path());
    let full = full_in(dir.path());
    for name in ["git_log_list", "git_log_files"] {
        let (h, f) = (tool(&helper, name), tool(&full, name));
        assert_eq!(h.description, f.description, "{name} 的描述应逐字相同");
        assert_eq!(schema(&h), schema(&f), "{name} 的参数 schema 应逐字相同");
    }
}

#[test]
fn profile_parse_accepts_known_and_rejects_unknown() {
    assert_eq!(McpProfile::parse("helper"), Ok(McpProfile::Helper));
    assert_eq!(McpProfile::parse("daemon"), Ok(McpProfile::Daemon));
    assert_eq!(McpProfile::parse("full"), Ok(McpProfile::Full));
    assert_eq!(McpProfile::parse("group-chat"), Ok(McpProfile::GroupChat));
    for bad in ["", "HELPER", "daemons"] {
        let err = McpProfile::parse(bad).unwrap_err();
        assert!(err.contains("helper|daemon|full|group-chat"), "{err}");
    }
}

#[test]
fn group_chat_profile_only_allows_add_and_list_todos() {
    let allowed: Vec<&str> = McpFeatures::all_tool_names()
        .into_iter()
        .filter(|name| McpProfile::GroupChat.allows(name))
        .collect();
    assert_eq!(allowed, vec!["list_todos", "add_todo"]);
    assert!(!McpProfile::GroupChat.allows("toggle_todo"));
    assert!(!McpProfile::GroupChat.allows("write_memory"));
    assert!(!McpProfile::GroupChat.allows("browser_observe"));
}

#[test]
fn helper_allows_only_l1_and_full_allows_everything() {
    assert!(McpProfile::Helper.allows("git_log_list"));
    assert!(McpProfile::Helper.allows("git_log_files"));
    assert!(!McpProfile::Helper.allows("list_todos"));
    assert!(!McpProfile::Helper.allows("browser_observe"));
    assert!(!McpProfile::Helper.allows("no_such_tool"));
    for name in McpFeatures::all_tool_names() {
        assert!(McpProfile::Full.allows(name));
    }
}

#[test]
fn daemon_allows_l1_and_l2_but_not_l3() {
    assert!(McpProfile::Daemon.allows("git_log_list"));
    assert!(McpProfile::Daemon.allows("git_log_files"));
    assert!(McpProfile::Daemon.allows("list_todos"));
    assert!(McpProfile::Daemon.allows("write_memory"));
    assert!(McpProfile::Daemon.allows("submit_session_summary"));
    assert!(!McpProfile::Daemon.allows("browser_click"));
    assert!(!McpProfile::Daemon.allows("preview_navigate"));
    assert!(!McpProfile::Daemon.allows("get_preview_context"));
    assert!(!McpProfile::Daemon.allows("no_such_tool"));
}
