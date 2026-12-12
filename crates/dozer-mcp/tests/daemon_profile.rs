//! daemon profile(三层里的 L1 + L2):外部 agent 没有会话,按工作目录归属
//! 项目;dozerd 没运行不能挡住 `tools/list`。
//!
//! 工具集合这里只测不碰 dozerd 的部分;真 dozerd 的归属与外部署名也在本文件
//! 后半部分(Task 3/4)。

use dozer_capability::Layer;
use dozer_client::Client;
use dozer_mcp::McpFeatures;
use dozer_mcp::local_tools::{local_apply, local_locate};
use dozer_mcp::profile::McpProfile;
use dozer_mcp::registry;
use dozer_mcp::server::{ApplyPreciseEditParams, DozerMcpServer, LocateInFileParams};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::Tool;

fn offline_client() -> Client {
    Client::new(std::path::PathBuf::from("/nonexistent/dozerd.sock"))
}

fn daemon_in(
    dir: &std::path::Path,
    session: Option<&str>,
    features: McpFeatures,
) -> DozerMcpServer {
    DozerMcpServer::with_profile(
        offline_client(),
        session.map(str::to_string),
        features,
        "t".into(),
        McpProfile::Daemon,
    )
    .with_cwd(Some(dir.to_path_buf()))
}

fn names(server: &DozerMcpServer) -> Vec<String> {
    let mut names: Vec<String> = server
        .registered_tools()
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    names.sort();
    names
}

/// 从注册表算 daemon 应提供的工具:全部 L1 + L2,无会话时再去掉
/// `requires_session` 的那些(现为 `submit_session_summary`)。
fn expected_names(with_session: bool) -> Vec<String> {
    let mut names: Vec<String> = McpFeatures::all_tool_names()
        .into_iter()
        .filter(|name| matches!(registry::layer_of(name), Some(Layer::L1 | Layer::L2)))
        .filter(|name| with_session || !registry::requires_session(name))
        .map(str::to_string)
        .collect();
    names.sort();
    names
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
fn daemon_without_a_session_lists_l1_and_l2_but_not_session_tools() {
    let dir = tempfile::tempdir().unwrap();
    let server = daemon_in(dir.path(), None, McpFeatures::all());
    let names = names(&server);
    // 无会话时 9 个(L1 2 + 记忆 3 + 待办 4),仅供一眼核对。
    assert_eq!(names, expected_names(false));
    assert!(
        !names.contains(&"submit_session_summary".to_string()),
        "没有会话时不该列出需要会话的工具: {names:?}"
    );
    for name in &names {
        assert!(
            !name.starts_with("browser_"),
            "daemon 不含 L3 浏览器工具: {name}"
        );
    }
    assert!(!names.contains(&"get_preview_context".to_string()));
    assert!(!names.contains(&"preview_navigate".to_string()));
}

#[test]
fn daemon_with_a_session_also_lists_submit_session_summary() {
    let dir = tempfile::tempdir().unwrap();
    let server = daemon_in(dir.path(), Some("s"), McpFeatures::all());
    let names = names(&server);
    assert_eq!(names, expected_names(true));
    assert!(names.contains(&"submit_session_summary".to_string()));
    for name in &names {
        assert!(!name.starts_with("browser_"), "daemon 不含 L3: {name}");
    }
}

#[test]
fn daemon_respects_the_feature_switches() {
    let dir = tempfile::tempdir().unwrap();
    let features = McpFeatures {
        todos: false,
        ..McpFeatures::all()
    };
    let names = names(&daemon_in(dir.path(), None, features));
    for todo in ["list_todos", "add_todo", "toggle_todo", "edit_todo_text"] {
        assert!(
            !names.contains(&todo.to_string()),
            "关掉 todos 后不该有 {todo}"
        );
    }
    // 其余 L2 组仍在。
    assert!(names.contains(&"write_memory".to_string()));
    assert!(names.contains(&"list_memories".to_string()));
    assert!(names.contains(&"locate_in_file".to_string()));
}

#[test]
fn daemon_tool_schemas_match_the_full_profile() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = daemon_in(dir.path(), None, McpFeatures::all());
    let full = DozerMcpServer::with_profile(
        offline_client(),
        None,
        McpFeatures::all(),
        "t".into(),
        McpProfile::Full,
    )
    .with_cwd(Some(dir.path().to_path_buf()));
    for name in names(&daemon) {
        let (d, f) = (tool(&daemon, &name), tool(&full, &name));
        assert_eq!(d.name, f.name);
        assert_eq!(d.description, f.description, "{name} 的描述应逐字相同");
        assert_eq!(schema(&d), schema(&f), "{name} 的参数 schema 应逐字相同");
    }
}

#[tokio::test]
async fn daemon_file_tools_are_the_in_process_ones() {
    let dir = tempfile::tempdir().unwrap();
    // 进程内实现的项目根是最近的含 `.git` 的祖先。
    std::fs::create_dir_all(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join("a.txt"), "hello\nworld\n").unwrap();
    let server = daemon_in(dir.path(), None, McpFeatures::all());

    let located = local_locate(
        &server,
        Parameters(LocateInFileParams {
            path: "a.txt".into(),
            query: "world".into(),
        }),
    )
    .await
    .expect("locate_in_file 应成功")
    .structured_content
    .expect("应有结构化内容");
    assert_eq!(located["matches"].as_array().unwrap().len(), 1);

    let edited = local_apply(
        &server,
        Parameters(ApplyPreciseEditParams {
            path: "a.txt".into(),
            start_line: 2,
            start_col: 1,
            end_line: 2,
            end_col: 6,
            expected_text: "world".into(),
            new_text: "rust".into(),
            summary: "daemon 测试".into(),
        }),
    )
    .await
    .expect("apply_precise_edit 应成功")
    .structured_content
    .expect("应有结构化内容");
    assert_eq!(edited["kind"], "applied");
    assert!(
        edited["history_id"].is_null(),
        "daemon 的文件工具与 helper 一样在进程内跑,不记编辑历史"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "hello\nrust\n"
    );
}
