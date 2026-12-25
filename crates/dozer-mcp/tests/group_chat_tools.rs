//! `read_group_messages` 集成测试(plan 2026-12-25-group-chat-read-messages Task 1)。

use dozer_client::Client;
use dozer_mcp::McpFeatures;
use dozer_mcp::group_tools::{GroupScope, ReadGroupMessagesParams};
use dozer_mcp::profile::McpProfile;
use dozer_mcp::server::DozerMcpServer;
use rmcp::handler::server::wrapper::Parameters;
use std::sync::Arc;
use std::time::Duration;

fn temp_sock() -> std::path::PathBuf {
    let id = uuid::Uuid::new_v4();
    std::path::PathBuf::from(format!("/tmp/dz-mcp-group-{}.sock", &id.to_string()[..8]))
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
    Arc<dozerd::group_service::GroupService>,
) {
    let sock = temp_sock();
    let db = std::path::PathBuf::from(format!("/tmp/dz-mcp-group-{}.db", uuid::Uuid::new_v4()));
    let groups = dozerd::group_service::GroupService::for_tests();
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
        groups: groups.clone(),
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
    for _ in 0..500 {
        if tokio::net::UnixStream::connect(&sock).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    (sock.clone(), CleanupGuard(sock), groups)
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

fn group_chat_server(cwd: &std::path::Path, scope: Option<GroupScope>) -> DozerMcpServer {
    let server = DozerMcpServer::with_profile(
        Client::new(std::path::PathBuf::from("/nonexistent/dozerd.sock")),
        None,
        McpFeatures::all(),
        "t".into(),
        McpProfile::GroupChat,
    )
    .with_cwd(Some(cwd.to_path_buf()));
    match scope {
        Some(scope) => server.with_group_scope(scope),
        None => server,
    }
}

#[test]
fn lists_the_tool_only_with_a_group_scope() {
    let dir = tempfile::tempdir().unwrap();
    let without = group_chat_server(dir.path(), None);
    assert_eq!(names(&without), ["add_todo", "list_todos"]);

    let with = group_chat_server(
        dir.path(),
        Some(GroupScope {
            group_id: 7,
            before_seq: 42,
        }),
    );
    assert_eq!(
        names(&with),
        ["add_todo", "list_todos", "read_group_messages"]
    );

    let full = DozerMcpServer::with_profile(
        Client::new(std::path::PathBuf::from("/nonexistent/dozerd.sock")),
        None,
        McpFeatures::all(),
        "t".into(),
        McpProfile::Full,
    )
    .with_cwd(Some(dir.path().to_path_buf()))
    .with_group_scope(GroupScope {
        group_id: 7,
        before_seq: 42,
    });
    assert!(!names(&full).contains(&"read_group_messages".to_string()));
}

#[tokio::test]
async fn reads_across_pages() {
    let (sock, _guard, groups) = start_daemon().await;
    let client = Client::new(sock.clone());
    let dir = tempfile::tempdir().unwrap();
    let project = client
        .open_project(dir.path().to_str().unwrap())
        .await
        .unwrap()
        .expect("project");
    let group = groups
        .store()
        .create_group(project.id, "翻页测试")
        .unwrap();
    for i in 1..=150 {
        groups
            .store()
            .post_human_message(group.id, &format!("消息 {i}"), &[])
            .unwrap();
    }

    let server = DozerMcpServer::with_profile(
        Client::new(sock),
        None,
        McpFeatures::all(),
        "t".into(),
        McpProfile::GroupChat,
    )
    .with_cwd(Some(dir.path().to_path_buf()))
    .with_group_scope(GroupScope {
        group_id: group.id,
        before_seq: i64::MAX,
    });
    let result = server
        .read_group_messages(Parameters(ReadGroupMessagesParams {
            from_seq: Some(140),
            ..Default::default()
        }))
        .await
        .unwrap();
    let value = result.structured_content.expect("结构化内容");
    let seqs: Vec<i64> = value["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["seq"].as_i64().unwrap())
        .collect();
    assert_eq!(seqs, (140..=150).collect::<Vec<_>>());
    assert_eq!(value["messages"][0]["text"], "消息 140");
    assert_eq!(value["next"], serde_json::Value::Null);
}

#[tokio::test]
async fn rejects_a_group_of_another_project() {
    let (sock, _guard, groups) = start_daemon().await;
    let client = Client::new(sock.clone());
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let _project_a = client
        .open_project(dir_a.path().to_str().unwrap())
        .await
        .unwrap()
        .expect("project a");
    let project_b = client
        .open_project(dir_b.path().to_str().unwrap())
        .await
        .unwrap()
        .expect("project b");
    let group_b = groups
        .store()
        .create_group(project_b.id, "别人的群")
        .unwrap();
    groups
        .store()
        .post_human_message(group_b.id, "不该被别的项目读到", &[])
        .unwrap();

    let server = DozerMcpServer::with_profile(
        Client::new(sock),
        None,
        McpFeatures::all(),
        "t".into(),
        McpProfile::GroupChat,
    )
    .with_cwd(Some(dir_a.path().to_path_buf()))
    .with_group_scope(GroupScope {
        group_id: group_b.id,
        before_seq: i64::MAX,
    });
    let error = server
        .read_group_messages(Parameters(ReadGroupMessagesParams::default()))
        .await
        .unwrap_err();
    assert!(
        error.message.contains("不属于本项目"),
        "error: {}",
        error.message
    );
}
