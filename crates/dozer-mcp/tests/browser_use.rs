use dozer_client::{Client, NewSession};
use dozer_core::browser_use::{BrowserAction, BrowserOutcome};
use dozer_mcp::server::{BrowserUseParams, DozerMcpServer};
use rmcp::handler::server::wrapper::Parameters;
use std::sync::Arc;
use std::time::Duration;

fn temp_sock() -> std::path::PathBuf {
    let id = uuid::Uuid::new_v4();
    std::path::PathBuf::from(format!("/tmp/dz-mcp-{}.sock", &id.to_string()[..8]))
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
    let db = std::path::PathBuf::from(format!("/tmp/dz-mcp-{}.db", uuid::Uuid::new_v4()));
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

#[tokio::test]
async fn browser_tool_routes_to_own_project_and_waits_for_gui_completion() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock.clone());
    let project_dir = tempfile::tempdir().unwrap();
    let project = client
        .open_project(project_dir.path().to_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    let session = client
        .create(&NewSession {
            name: "browser test",
            command: "/bin/cat",
            args: &[],
            cwd: project_dir.path().to_str().unwrap(),
            cols: 80,
            rows: 24,
            project_id: project.id,
        })
        .await
        .unwrap();
    let server = DozerMcpServer::new(client.clone(), session.id.clone());
    let tool = tokio::spawn(async move {
        server
            .browser_use(Parameters(BrowserUseParams {
                tab_id: None,
                action: BrowserAction::ListTabs,
            }))
            .await
            .unwrap()
    });
    // A GUI polling another project cannot take this command.
    assert!(
        client
            .take_pending_browser_commands(project.id + 1)
            .await
            .unwrap()
            .is_empty()
    );
    let commands = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let commands = client
                .take_pending_browser_commands(project.id)
                .await
                .unwrap();
            if !commands.is_empty() {
                break commands;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let command = &commands[0];
    assert_eq!(command.project_id, project.id);
    assert!(command.expires_at_ms > dozer_core::browser_use::now_ms());
    let expected = serde_json::json!({"tabs":[{"tab_id":7,"url":"https://example.com/"}]});
    client
        .report_browser_command_outcome(BrowserOutcome::success(command, expected.clone()))
        .await
        .unwrap();
    let result = tool.await.unwrap();
    assert_ne!(result.is_error, Some(true));
    assert_eq!(result.structured_content.unwrap(), expected);
    assert!(
        client
            .report_browser_command_outcome(BrowserOutcome::success(command, expected))
            .await
            .is_err()
    );
    let server = DozerMcpServer::new(client.clone(), session.id.clone());
    assert!(
        server
            .browser_use(Parameters(BrowserUseParams {
                tab_id: None,
                action: BrowserAction::Observe
            }))
            .await
            .is_err()
    );
    let unknown = DozerMcpServer::new(client.clone(), "unknown-session".into());
    assert!(
        unknown
            .browser_use(Parameters(BrowserUseParams {
                tab_id: None,
                action: BrowserAction::ListTabs
            }))
            .await
            .is_err()
    );
    let _ = client.kill(&session.id).await;
}

#[test]
fn schema_exposes_typed_actions_and_rejects_unknown_fields() {
    let tool = DozerMcpServer::tool_router()
        .list_all()
        .into_iter()
        .find(|t| t.name == "browser_use")
        .unwrap();
    let schema = serde_json::to_string(&tool.input_schema).unwrap();
    for operation in [
        "list_tabs",
        "open_tab",
        "observe",
        "click",
        "fill",
        "scroll",
        "document_id",
    ] {
        assert!(schema.contains(operation), "missing {operation}");
    }
    assert!(serde_json::from_value::<BrowserUseParams>(serde_json::json!({"action":{"kind":"click","document_id":"d","selector":"button","javascript":"evil"}})).is_err());
}

#[tokio::test]
async fn waiting_browser_calls_leave_workers_available_for_gui_completion() {
    use dozer_core::browser_use::BrowserCommand;
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let mut calls = Vec::new();
    // More than the daemon's 16 ordinary workers. Awaiting GUI must release them.
    for n in 0..20 {
        let client = client.clone();
        calls.push(tokio::spawn(async move {
            client
                .run_browser_command(BrowserCommand {
                    request_id: format!("parallel-{n}"),
                    project_id: 99,
                    tab_id: None,
                    action: BrowserAction::ListTabs,
                    expires_at_ms: 0,
                })
                .await
                .unwrap()
        }));
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        for _ in 0..20 {
            let command = loop {
                let commands = client.take_pending_browser_commands(99).await.unwrap();
                if let Some(command) = commands.into_iter().next() {
                    break command;
                }
                tokio::task::yield_now().await;
            };
            client
                .report_browser_command_outcome(BrowserOutcome::success(
                    &command,
                    serde_json::json!({"tabs":[]}),
                ))
                .await
                .unwrap();
        }
        for call in calls {
            assert!(call.await.unwrap().result.is_ok());
        }
    })
    .await
    .expect("GUI completion must not be starved by awaiting browser commands");
}
