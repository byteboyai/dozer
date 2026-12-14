use dozer_client::Client;
use dozer_services::TodoService;
use std::sync::Arc;

struct CleanupGuard(std::path::PathBuf);
impl Drop for CleanupGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        if let Some(db) = self.0.to_str().and_then(|s| s.strip_suffix(".sock")) {
            let _ = std::fs::remove_file(format!("{db}.db"));
        }
    }
}

async fn start_daemon() -> (
    std::path::PathBuf,
    CleanupGuard,
    Arc<dozerd::projects::ProjectStore>,
) {
    let sock = std::path::PathBuf::from(format!("/tmp/dz-todo-attr-{}.sock", uuid::Uuid::new_v4()));
    let db = std::path::PathBuf::from(format!("/tmp/dz-todo-attr-{}.db", uuid::Uuid::new_v4()));
    let projects = Arc::new(dozerd::projects::ProjectStore::new(&db).unwrap());
    let stores = dozerd::server::Stores {
        registry: Arc::new(dozerd::registry::SessionRegistry::new()),
        projects: projects.clone(),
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
    for _ in 0..500 {
        if tokio::net::UnixStream::connect(&sock).await.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    (sock.clone(), CleanupGuard(sock), projects)
}

#[tokio::test]
async fn todo_writes_carry_the_writer_from_client_to_daemon() {
    let (sock, _guard, projects) = start_daemon().await;
    let dir = tempfile::tempdir().unwrap();
    let project = projects.open(dir.path().to_str().unwrap()).unwrap();
    let pid = project.id;
    let client = Client::new(sock);

    let unknown = client.add_todo(pid, "x").await.unwrap();
    assert_eq!(unknown.created_by, None);
    assert_eq!(unknown.updated_by, None);

    let added = client.add_todo_as(pid, "y", "claude").await.unwrap();
    assert_eq!(added.created_by.as_deref(), Some("claude"));
    assert_eq!(added.updated_by.as_deref(), Some("claude"));

    let edited = client
        .edit_todo_text_as(added.id, "z", "user")
        .await
        .unwrap();
    assert_eq!(edited.created_by.as_deref(), Some("claude"));
    assert_eq!(edited.updated_by.as_deref(), Some("user"));

    TodoService::add_todo(&client, pid, "w".into())
        .await
        .unwrap();
    let todos = client.list_todos(pid).await.unwrap();
    let w = todos.iter().find(|t| t.text == "w").unwrap();
    assert_eq!(w.created_by.as_deref(), Some("user"));
    assert_eq!(w.updated_by.as_deref(), Some("user"));
}
