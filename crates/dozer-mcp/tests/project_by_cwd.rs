use dozer_client::{Client, NewSession};
use dozer_mcp::McpFeatures;
use dozer_mcp::profile::McpProfile;
use dozer_mcp::server::{AddTodoParams, DozerMcpServer};
use dozer_panel_todo::capabilities::ListTodosParams;
use rmcp::handler::server::wrapper::Parameters;
use std::sync::Arc;
use std::time::Duration;

fn temp_sock() -> std::path::PathBuf {
    let id = uuid::Uuid::new_v4();
    std::path::PathBuf::from(format!("/tmp/dz-mcp-scope-{}.sock", &id.to_string()[..8]))
}

struct CleanupGuard(std::path::PathBuf);
impl Drop for CleanupGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn start_daemon() -> (std::path::PathBuf, CleanupGuard) {
    let sock = temp_sock();
    let registry = Arc::new(dozerd::registry::SessionRegistry::new());
    let db = std::path::PathBuf::from(format!("/tmp/dz-mcp-scope-{}.db", uuid::Uuid::new_v4()));
    let projects = Arc::new(dozerd::projects::ProjectStore::new(&db).unwrap());
    let bookmarks = Arc::new(dozerd::bookmarks::BookmarkStore::new(&db).unwrap());
    let code_health = Arc::new(dozerd::code_health::CodeHealthStore::new(&db).unwrap());
    let transcripts = Arc::new(dozerd::transcripts::TranscriptStore::open(&db).unwrap());
    let session_summaries =
        Arc::new(dozerd::session_summary::SessionSummaryStore::open(&db).unwrap());
    let summary_jobs = Arc::new(dozerd::summary_jobs::SummaryJobStore::open(&db).unwrap());
    let backfill_registry = Arc::new(dozerd::session_summary_backfill::BackfillRegistry::new());
    let todos = Arc::new(dozerd::todo::TodoStore::new(&db).unwrap());
    let executions = Arc::new(dozerd::task_execution::TaskExecutionStore::open(&db).unwrap());
    let categories = Arc::new(dozerd::todo_category::CategoryStore::new(&db).unwrap());
    let memories = Arc::new(dozerd::memory::MemoryStore::new(&db).unwrap());
    let file_edit_history =
        Arc::new(dozerd::file_edit_history::FileEditHistoryStore::new(&db).unwrap());
    let groups = dozerd::group_service::GroupService::for_tests();
    let ide_lock_dir = tempfile::tempdir().expect("ide_lock_dir tempdir");
    let s = sock.clone();
    tokio::spawn(async move {
        dozerd::server::serve(
            &s,
            ide_lock_dir.path().to_path_buf(),
            dozerd::server::Stores {
                registry,
                projects,
                bookmarks,
                code_health,
                transcripts,
                session_summaries,
                summary_jobs,
                backfill_registry,
                todos,
                executions,
                categories,
                memories,
                file_edit_history,
                groups,
                apps: bytehost_apps::service::AppService::unavailable("test"),
                locale: std::sync::Arc::new(
                    dozerd::locale_settings::LocaleSettingsStore::open(
                        &std::env::temp_dir()
                            .join(format!("dz-locale-{}.json", uuid::Uuid::new_v4())),
                    )
                    .unwrap(),
                ),
            },
            dozerd::task_poller::new_in_flight(),
            true,
        )
        .await
    });
    for _ in 0..100 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let guard = CleanupGuard(sock.clone());
    (sock, guard)
}

async fn session_in_project(sock: &std::path::Path, project_id: i64, cwd: &str) -> String {
    Client::new(sock.to_path_buf())
        .create(&NewSession {
            name: "测试",
            command: "/bin/sh",
            args: &["-c".into(), "cat".into()],
            cwd,
            cols: 80,
            rows: 24,
            project_id,
        })
        .await
        .unwrap()
        .id
}

/// opencode 常驻服务:MCP 继承的是别的项目会话的环境变量,窗口却开在这个项目的目录里。
/// 工具必须按工作目录落到这个项目,而不是串到环境变量的那个项目。
#[tokio::test]
async fn a_cwd_in_another_project_wins_over_a_stale_session_env() {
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
    assert_ne!(a.id, b.id);
    let stale_session = session_in_project(&sock, a.id, dir_a.path().to_str().unwrap()).await;

    let in_b = DozerMcpServer::new(Client::new(sock.clone()), stale_session.clone())
        .with_cwd(Some(dir_b.path().join("sub")));
    in_b.add_todo(Parameters(AddTodoParams {
        text: "属于 B".into(),
        category_id: None,
        user_requested: false,
    }))
    .await
    .unwrap();

    let b_todos = client.list_todos(b.id).await.unwrap();
    let a_todos = client.list_todos(a.id).await.unwrap();
    assert_eq!(b_todos.len(), 1, "工作目录在 B,待办应写进 B");
    assert!(a_todos.is_empty(), "不得串进环境变量会话所在的 A");

    // 同一个会话 id、工作目录在 A 里的 MCP,看不到 B 的待办。
    let in_a = DozerMcpServer::new(Client::new(sock), stale_session)
        .with_cwd(Some(dir_a.path().to_path_buf()));
    let listed = in_a
        .list_todos(Parameters(ListTodosParams::default()))
        .await
        .unwrap();
    assert!(
        listed.structured_content.unwrap()["todos"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn group_chat_profile_lists_only_add_and_list_todos_and_creates_in_cwd_project() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock.clone());
    let dir = tempfile::tempdir().unwrap();
    let project = client
        .open_project(dir.path().to_str().unwrap())
        .await
        .unwrap()
        .expect("project");
    let server = DozerMcpServer::with_profile(
        client.clone(),
        None,
        McpFeatures::all(),
        "rmcp".into(),
        McpProfile::GroupChat,
    )
    .with_cwd(Some(dir.path().to_path_buf()));
    let mut names: Vec<String> = server
        .registered_tools()
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    names.sort();
    assert_eq!(names, vec!["add_todo", "list_todos"]);

    let asked = server
        .add_todo(Parameters(AddTodoParams {
            text: "用户明确要求记下的任务".into(),
            category_id: None,
            user_requested: true,
        }))
        .await
        .unwrap();
    assert_eq!(asked.structured_content.unwrap()["suggested"], false);
    let proposed = server
        .add_todo(Parameters(AddTodoParams {
            text: "agent 自己提的建议".into(),
            category_id: None,
            user_requested: false,
        }))
        .await
        .unwrap();
    assert_eq!(proposed.structured_content.unwrap()["suggested"], true);

    let listed = server
        .list_todos(Parameters(ListTodosParams::default()))
        .await
        .unwrap();
    let listed = listed.structured_content.unwrap();
    assert_eq!(listed["total"], 2, "默认列表列出未完成待办与建议项");
    let suggested: Vec<bool> = listed["todos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["suggested"].as_bool().unwrap())
        .collect();
    assert!(suggested.contains(&true) && suggested.contains(&false));
    let todos = client.list_todos(project.id).await.unwrap();
    assert_eq!(todos.len(), 2, "两条都应落进群聊所在项目");
}
