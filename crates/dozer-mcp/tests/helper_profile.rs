//! helper profile:没有会话、没有 dozerd、没有 GUI 时的两个进程内文件工具。

use dozer_client::Client;
use dozer_mcp::McpFeatures;
use dozer_mcp::local_tools::{local_apply, local_locate, project_root_from_cwd};
use dozer_mcp::profile::McpProfile;
use dozer_mcp::server::{ApplyPreciseEditParams, DozerMcpServer, LocateInFileParams};
use rmcp::handler::server::wrapper::Parameters;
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

struct Locate {
    path: String,
    query: String,
}

impl Locate {
    fn new(path: &str, query: &str) -> Self {
        Self {
            path: path.into(),
            query: query.into(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
struct Edit {
    path: String,
    start_line: u32,
    start_col: u32,
    end_line: u32,
    end_col: u32,
    expected_text: String,
    new_text: String,
}

impl Edit {
    fn whole(
        path: &str,
        line: u32,
        start_col: u32,
        end_col: u32,
        expected: &str,
        new: &str,
    ) -> Self {
        Self {
            path: path.into(),
            start_line: line,
            start_col,
            end_line: line,
            end_col,
            expected_text: expected.into(),
            new_text: new.into(),
        }
    }
}

async fn locate(server: &DozerMcpServer, spec: Locate) -> serde_json::Value {
    let result = local_locate(
        server,
        Parameters(LocateInFileParams {
            path: spec.path,
            query: spec.query,
        }),
    )
    .await
    .expect("locate_in_file 调用本身应成功");
    result.structured_content.expect("应有结构化内容")
}

async fn edit(server: &DozerMcpServer, spec: Edit) -> serde_json::Value {
    let result = local_apply(
        server,
        Parameters(ApplyPreciseEditParams {
            path: spec.path,
            start_line: spec.start_line,
            start_col: spec.start_col,
            end_line: spec.end_line,
            end_col: spec.end_col,
            expected_text: spec.expected_text,
            new_text: spec.new_text,
            summary: "helper 测试".into(),
        }),
    )
    .await
    .expect("apply_precise_edit 调用本身应成功");
    result.structured_content.expect("应有结构化内容")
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
fn helper_tool_schemas_match_the_full_profile() {
    let dir = tempfile::tempdir().unwrap();
    let helper = helper_in(dir.path());
    let full = full_in(dir.path());
    for name in [
        "locate_in_file",
        "apply_precise_edit",
        "git_log_list",
        "git_log_files",
    ] {
        let (h, f) = (tool(&helper, name), tool(&full, name));
        assert_eq!(h.description, f.description, "{name} 的描述应逐字相同");
        assert_eq!(schema(&h), schema(&f), "{name} 的参数 schema 应逐字相同");
    }
}

#[tokio::test]
async fn helper_locates_a_match_without_a_session() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "hello\nworld\n").unwrap();
    let server = helper_in(dir.path());

    let value = locate(&server, Locate::new("a.txt", "world")).await;
    let matches = value["matches"].as_array().expect("matches 应是数组");
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["start_line"], 2);
    assert_eq!(matches[0]["start_col"], 1);
    assert_eq!(matches[0]["end_line"], 2);
    assert_eq!(matches[0]["end_col"], 6);
    assert_eq!(value["complete"], true);
    assert!(value["limit_reason"].is_null());
    assert!(value["revision"].is_number(), "应带 revision");
}

#[tokio::test]
async fn helper_edit_applies_and_reports_null_history() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "hello\nworld\n").unwrap();
    let server = helper_in(dir.path());

    let value = edit(&server, Edit::whole("a.txt", 2, 1, 6, "world", "rust")).await;
    assert_eq!(value["kind"], "applied");
    assert!(value["history_id"].is_null(), "helper 独立运行不记编辑历史");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "hello\nrust\n"
    );
}

#[tokio::test]
async fn helper_edit_conflict_does_not_write() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "hello\nworld\n").unwrap();
    let server = helper_in(dir.path());

    let value = edit(&server, Edit::whole("a.txt", 2, 1, 6, "WORLD", "rust")).await;
    assert_eq!(value["kind"], "conflict");
    assert_eq!(value["actual_text"], "world");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "hello\nworld\n",
        "冲突时不得写盘"
    );
}

#[tokio::test]
async fn helper_rejects_path_escape() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "hello\n").unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "secret\n").unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("secret.txt"),
        dir.path().join("link.txt"),
    )
    .unwrap();
    let server = helper_in(dir.path());

    for path in ["../x", "/etc/hosts", "link.txt"] {
        let value = locate(&server, Locate::new(path, "hello")).await;
        assert_eq!(
            value["matches"].as_array().map(|m| m.len()),
            Some(0),
            "{path} 应降级为空匹配"
        );
        assert_eq!(value["complete"], true);

        let value = edit(&server, Edit::whole(path, 1, 1, 2, "hello", "x")).await;
        assert_eq!(value["kind"], "path_out_of_bounds", "{path} 应被拒");
    }
    assert_eq!(
        std::fs::read_to_string(outside.path().join("secret.txt")).unwrap(),
        "secret\n",
        "项目外文件不得被改"
    );
}

#[test]
fn project_root_is_the_nearest_git_ancestor() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("sub/dir")).unwrap();
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    assert_eq!(
        project_root_from_cwd(&repo.join("sub/dir")),
        repo,
        ".git 是目录时取最近祖先"
    );

    // linked worktree / 子模块:.git 是文件。
    let worktree = dir.path().join("worktree");
    std::fs::create_dir_all(worktree.join("nested")).unwrap();
    std::fs::write(worktree.join(".git"), "gitdir: /elsewhere\n").unwrap();
    assert_eq!(
        project_root_from_cwd(&worktree.join("nested")),
        worktree,
        ".git 是文件时同样识别"
    );

    let plain = dir.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    assert_eq!(
        project_root_from_cwd(&plain),
        plain,
        "无 .git 时退回 cwd 本身"
    );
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
    assert!(McpProfile::Helper.allows("locate_in_file"));
    assert!(McpProfile::Helper.allows("apply_precise_edit"));
    assert!(!McpProfile::Helper.allows("list_todos"));
    assert!(!McpProfile::Helper.allows("browser_observe"));
    assert!(!McpProfile::Helper.allows("no_such_tool"));
    for name in McpFeatures::all_tool_names() {
        assert!(McpProfile::Full.allows(name));
    }
}

#[test]
fn daemon_allows_l1_and_l2_but_not_l3() {
    assert!(McpProfile::Daemon.allows("locate_in_file"));
    assert!(McpProfile::Daemon.allows("apply_precise_edit"));
    assert!(McpProfile::Daemon.allows("list_todos"));
    assert!(McpProfile::Daemon.allows("write_memory"));
    assert!(McpProfile::Daemon.allows("submit_session_summary"));
    assert!(!McpProfile::Daemon.allows("browser_click"));
    assert!(!McpProfile::Daemon.allows("preview_navigate"));
    assert!(!McpProfile::Daemon.allows("get_preview_context"));
    assert!(!McpProfile::Daemon.allows("no_such_tool"));
}
