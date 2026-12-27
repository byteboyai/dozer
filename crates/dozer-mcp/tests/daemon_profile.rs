//! daemon profile(三层里的 L1 + L2):外部 agent 没有会话,按工作目录归属
//! 项目;dozerd 没运行不能挡住 `tools/list`。
//!
//! 工具集合这里只测不碰 dozerd 的部分;真 dozerd 的归属与外部署名也在本文件
//! 后半部分(Task 3/4)。

use dozer_capability::Layer;
use dozer_client::{Client, NewSession};
use dozer_core::protocol::AgentKind;
use dozer_mcp::McpFeatures;
use dozer_mcp::local_tools::{local_apply, local_locate};
use dozer_mcp::profile::McpProfile;
use dozer_mcp::registry;
use dozer_mcp::server::{
    AddTodoParams, ApplyPreciseEditParams, DozerMcpServer, LocateInFileParams, WriteMemoryParams,
};
use dozer_panel_todo::capabilities::ListTodosParams;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::Tool;
use std::sync::Arc;
use std::time::Duration;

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
    // 无会话时 11 个(L1 4:locate/apply + git_log_list/files;记忆 3;待办 4),仅供一眼核对。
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
    for todo in [
        "list_todos",
        "add_todo",
        "toggle_todo",
        "edit_todo_text",
        "list_todo_categories",
        "add_todo_category",
        "set_todo_category",
        "set_todo_status",
        "get_todo_commits",
        "submit_todo_commit_review",
        "submit_todo_requirement_review",
    ] {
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

// ---------------------------------------------------------------------------
// Task 3:归属解析与 dozerd 未运行的提示
// ---------------------------------------------------------------------------

/// 不连 dozerd 的服务器:daemon 的 L2 工具调用时才报错,`tools/list` 不受影响。
#[test]
fn daemon_tools_list_succeeds_when_dozerd_is_down() {
    let dir = tempfile::tempdir().unwrap();
    let server = daemon_in(dir.path(), None, McpFeatures::all());
    assert!(
        !server.registered_tools().is_empty(),
        "连不上 dozerd 不能让 daemon 的 tools/list 变空"
    );
}

#[tokio::test]
async fn daemon_call_reports_dozerd_not_running() {
    let dir = tempfile::tempdir().unwrap();
    let server = daemon_in(dir.path(), None, McpFeatures::all());
    let err = server
        .list_todos(Parameters(ListTodosParams::default()))
        .await
        .expect_err("dozerd 不在时必须报错");
    assert!(
        err.message.starts_with("dozerd 未运行"),
        "应以 dozerd 未运行为开头: {}",
        err.message
    );
    assert!(
        !err.message.contains("No such file"),
        "原始 io 文案不外泄: {}",
        err.message
    );
}

#[tokio::test]
async fn full_without_session_keeps_the_old_error() {
    let dir = tempfile::tempdir().unwrap();
    let server = DozerMcpServer::with_profile(
        offline_client(),
        None,
        McpFeatures::all(),
        "t".into(),
        McpProfile::Full,
    )
    .with_cwd(Some(dir.path().to_path_buf()));
    let err = server
        .list_todos(Parameters(ListTodosParams::default()))
        .await
        .expect_err("full 没有会话时应保持旧报错");
    assert!(
        err.message.contains("当前会话没有 session id"),
        "{}",
        err.message
    );
}

fn temp_sock() -> std::path::PathBuf {
    let id = uuid::Uuid::new_v4();
    std::path::PathBuf::from(format!("/tmp/dz-mcp-daemon-{}.sock", &id.to_string()[..8]))
}

struct CleanupGuard(std::path::PathBuf);
impl Drop for CleanupGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn start_daemon() -> (std::path::PathBuf, CleanupGuard) {
    let sock = temp_sock();
    let db = std::path::PathBuf::from(format!("/tmp/dz-mcp-daemon-{}.db", uuid::Uuid::new_v4()));
    let stores = dozerd::server::Stores {
        registry: Arc::new(dozerd::registry::SessionRegistry::new()),
        projects: Arc::new(dozerd::projects::ProjectStore::new(&db).unwrap()),
        bookmarks: Arc::new(dozerd::bookmarks::BookmarkStore::new(&db).unwrap()),
        code_health: Arc::new(dozerd::code_health::CodeHealthStore::new(&db).unwrap()),
        transcripts: Arc::new(dozerd::transcripts::TranscriptStore::open(&db).unwrap()),
        session_summaries: Arc::new(
            dozerd::session_summary::SessionSummaryStore::open(&db).unwrap(),
        ),
        summary_jobs: Arc::new(dozerd::summary_jobs::SummaryJobStore::open(&db).unwrap()),
        backfill_registry: Arc::new(dozerd::session_summary_backfill::BackfillRegistry::new()),
        todos: Arc::new(dozerd::todo::TodoStore::new(&db).unwrap()),
        executions: Arc::new(dozerd::task_execution::TaskExecutionStore::open(&db).unwrap()),
        categories: Arc::new(dozerd::todo_category::CategoryStore::new(&db).unwrap()),
        memories: Arc::new(dozerd::memory::MemoryStore::new(&db).unwrap()),
        file_edit_history: Arc::new(
            dozerd::file_edit_history::FileEditHistoryStore::new(&db).unwrap(),
        ),
        groups: dozerd::group_service::GroupService::for_tests(),
        apps: bytehost_apps::service::AppService::unavailable("test"),
        locale: Arc::new(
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
    // 守护进程什么时候开始监听取决于机器忙不忙:连得上才算起来了。
    for _ in 0..500 {
        if tokio::net::UnixStream::connect(&sock).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    (sock.clone(), CleanupGuard(sock))
}

#[tokio::test]
async fn daemon_resolves_the_project_of_the_cwd_without_a_session() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock.clone());
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("sub")).unwrap();
    let project = client
        .open_project(dir.path().to_str().unwrap())
        .await
        .unwrap()
        .expect("project");

    let server = DozerMcpServer::with_profile(
        Client::new(sock.clone()),
        None,
        McpFeatures::all(),
        "t".into(),
        McpProfile::Daemon,
    )
    .with_cwd(Some(dir.path().join("sub")));
    let added = server
        .add_todo(Parameters(AddTodoParams {
            text: "外部 agent 的待办".into(),
            category_id: None,
            user_requested: false,
        }))
        .await
        .expect("daemon 应按工作目录落到项目");
    assert_eq!(
        added.structured_content.expect("结构化内容")["created_by"],
        "external"
    );

    let todos = client.list_todos(project.id).await.unwrap();
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].text, "外部 agent 的待办");
    assert_eq!(todos[0].created_by.as_deref(), Some("external"));
    assert_eq!(todos[0].updated_by.as_deref(), Some("external"));
}

// ---------------------------------------------------------------------------
// Task 4:外部写入的来源标记
// ---------------------------------------------------------------------------

async fn session_in_project(
    sock: &std::path::Path,
    project_id: i64,
    cwd: &str,
    agent: AgentKind,
) -> String {
    Client::new(sock.to_path_buf())
        .create_for_agent(
            &NewSession {
                name: "外部归属测试",
                command: "/bin/sh",
                args: &["-c".into(), "cat".into()],
                cwd,
                cols: 80,
                rows: 24,
                project_id,
            },
            agent,
        )
        .await
        .unwrap()
        .id
}

async fn write_memory_via_mcp(server: &DozerMcpServer, title: &str) {
    server
        .write_memory(Parameters(WriteMemoryParams {
            title: title.into(),
            body: "正文".into(),
            kind: "project".into(),
            description: "摘要".into(),
        }))
        .await
        .expect("write_memory 应成功");
}

async fn memory_detail(
    client: &Client,
    project_id: i64,
    title: &str,
) -> dozer_core::protocol::MemoryDetail {
    let memories = client.list_memories(project_id, false).await.unwrap();
    let id = memories
        .iter()
        .find(|m| m.title == title)
        .unwrap_or_else(|| panic!("{title} 未写入"))
        .id;
    client.get_memory(project_id, id, false).await.unwrap()
}

#[tokio::test]
async fn external_memory_write_is_attributed_to_external() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock.clone());
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("sub")).unwrap();
    let project = client
        .open_project(dir.path().to_str().unwrap())
        .await
        .unwrap()
        .expect("project");

    let server = DozerMcpServer::with_profile(
        Client::new(sock.clone()),
        None,
        McpFeatures::all(),
        "t".into(),
        McpProfile::Daemon,
    )
    .with_cwd(Some(dir.path().join("sub")));
    write_memory_via_mcp(&server, "外部记忆").await;

    let detail = memory_detail(&client, project.id, "外部记忆").await;
    assert_eq!(detail.created_by, "external");
    assert_eq!(detail.updated_by, "external");
}

#[tokio::test]
async fn external_write_is_not_attributed_to_a_live_session_in_the_same_directory() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock.clone());
    let dir = tempfile::tempdir().unwrap();
    let project = client
        .open_project(dir.path().to_str().unwrap())
        .await
        .unwrap()
        .expect("project");
    // 同目录有一个存活 claude 会话:外部 agent 不得被算成它。
    let live = session_in_project(
        &sock,
        project.id,
        dir.path().to_str().unwrap(),
        AgentKind::Claude,
    )
    .await;
    assert!(!live.is_empty());

    let server = DozerMcpServer::with_profile(
        Client::new(sock.clone()),
        None,
        McpFeatures::all(),
        "t".into(),
        McpProfile::Daemon,
    )
    .with_cwd(Some(dir.path().to_path_buf()));
    write_memory_via_mcp(&server, "同目录记忆").await;

    let detail = memory_detail(&client, project.id, "同目录记忆").await;
    assert_eq!(detail.created_by, "external");
    assert_eq!(detail.updated_by, "external");
    assert_ne!(detail.updated_by, AgentKind::Claude.label());
}

#[tokio::test]
async fn integrated_write_keeps_the_agent_label() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock.clone());
    let dir = tempfile::tempdir().unwrap();
    let project = client
        .open_project(dir.path().to_str().unwrap())
        .await
        .unwrap()
        .expect("project");
    let session = session_in_project(
        &sock,
        project.id,
        dir.path().to_str().unwrap(),
        AgentKind::Claude,
    )
    .await;

    let server = DozerMcpServer::with_profile(
        Client::new(sock.clone()),
        Some(session),
        McpFeatures::all(),
        "t".into(),
        McpProfile::Daemon,
    )
    .with_cwd(Some(dir.path().to_path_buf()));
    write_memory_via_mcp(&server, "内部记忆").await;

    let detail = memory_detail(&client, project.id, "内部记忆").await;
    assert_eq!(detail.created_by, AgentKind::Claude.label());
    assert_eq!(detail.updated_by, AgentKind::Claude.label());
}

#[tokio::test]
async fn stale_env_session_in_daemon_profile_follows_the_cwd_like_full() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock.clone());
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let a = client
        .open_project(dir_a.path().to_str().unwrap())
        .await
        .unwrap()
        .expect("project a");
    let b = client
        .open_project(dir_b.path().to_str().unwrap())
        .await
        .unwrap()
        .expect("project b");
    let stale = session_in_project(
        &sock,
        a.id,
        dir_a.path().to_str().unwrap(),
        AgentKind::Opencode,
    )
    .await;

    let server = DozerMcpServer::with_profile(
        Client::new(sock.clone()),
        Some(stale),
        McpFeatures::all(),
        "t".into(),
        McpProfile::Daemon,
    )
    .with_cwd(Some(dir_b.path().join("sub")));
    server
        .add_todo(Parameters(AddTodoParams {
            text: "属于 B".into(),
            category_id: None,
            user_requested: false,
        }))
        .await
        .expect("daemon 应按工作目录落到 B");
    write_memory_via_mcp(&server, "B 的记忆").await;

    assert_eq!(client.list_todos(b.id).await.unwrap().len(), 1);
    assert!(
        client.list_todos(a.id).await.unwrap().is_empty(),
        "不得串进 A"
    );
    let detail = memory_detail(&client, b.id, "B 的记忆").await;
    // 有会话环境变量就是内部渠道:找不到 B 目录下的存活会话时标 shell,
    // 而不是外部渠道的 external。
    assert_eq!(detail.updated_by, AgentKind::Unknown.label());
}

/// 浏览器使用说明只在浏览器工具真的存在时才带:`helper`/`daemon` 没有
/// 这些工具,不能让 agent 读到一份指向不存在工具的指引。
#[test]
fn helper_and_daemon_do_not_ship_the_browser_playbook() {
    use rmcp::ServerHandler;
    let dir = tempfile::tempdir().unwrap();
    for profile in [
        McpProfile::Helper,
        McpProfile::Daemon,
        McpProfile::GroupChat,
    ] {
        let server = DozerMcpServer::with_profile(
            offline_client(),
            None,
            McpFeatures::all(),
            "t".into(),
            profile,
        )
        .with_cwd(Some(dir.path().to_path_buf()));
        let instructions = server.get_info().instructions.unwrap_or_default();
        assert!(
            !instructions.contains("browser_"),
            "{profile:?} has no browser tools, so it must not ship the playbook"
        );
        assert_eq!(
            instructions.contains("add_todo"),
            matches!(profile, McpProfile::Daemon | McpProfile::GroupChat),
            "only the profile that registers the todo tools ships the todo playbook"
        );
    }
    let full = DozerMcpServer::with_profile(
        offline_client(),
        Some("s".into()),
        McpFeatures::all(),
        "t".into(),
        McpProfile::Full,
    );
    assert!(
        full.get_info().instructions.is_some(),
        "full keeps shipping the playbook"
    );
}
