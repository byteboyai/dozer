//! `browser_v2_targets` over MCP: the listing names the project it belongs to,
//! so an agent can check it is driving the project it thinks it is.
//!
//! The GUI half of the wire is played here; the engine itself needs the
//! `cef-browser` build.

use dozer_client::{Client, NewSession};
use dozer_core::browser_use::v2::{BrowserResultV2, OperationStateV2, SCHEMA_VERSION};
use dozer_mcp::server::DozerMcpServer;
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

async fn session_for(client: &Client) -> (dozer_core::protocol::ProjectInfo, DozerMcpServer) {
    let project_dir = tempfile::tempdir().unwrap();
    let path = project_dir.path().to_str().unwrap().to_owned();
    let project = client.open_project(&path).await.unwrap().unwrap();
    let session = client
        .create(&NewSession {
            name: "navigate test",
            command: "/bin/cat",
            args: &[],
            cwd: &path,
            cols: 80,
            rows: 24,
            project_id: project.id,
        })
        .await
        .unwrap();
    project_dir.close().unwrap();
    let server = DozerMcpServer::new(client.clone(), session.id.clone());
    (project.clone(), server)
}

async fn next_request(
    client: &Client,
    project_id: i64,
) -> dozer_core::browser_use::v2::BrowserRequestV2 {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let requests = client.take_pending_browser_v2(project_id).await.unwrap();
            if let Some(request) = requests.into_iter().next() {
                return request;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the GUI never received a v2 request")
}

#[tokio::test]
async fn targets_name_the_project_they_belong_to() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project, server) = session_for(&client).await;

    let tool = tokio::spawn(async move { server.browser_v2_targets().await.unwrap() });

    let request = next_request(&client, project.id).await;
    assert_eq!(request.action.kind(), "tab_list");
    let result = BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        operation_id: Some(request.request_id.clone().into()),
        status: OperationStateV2::Completed,
        target: None,
        document_id: None,
        observation: None,
        capture: None,
        tabs: None,
        dialogs: None,
        popups: None,
        diagnostics: None,
        downloads: None,
        frames: None,
        error: None,
        finished_at_ms: Some(dozer_core::browser_use::now_ms()),
    };
    client.report_browser_v2_result(result).await.unwrap();

    let out = tool.await.unwrap();
    let structured = out.structured_content.unwrap();
    assert_eq!(structured["project"]["id"], serde_json::json!(project.id));
    assert_eq!(
        structured["project"]["name"],
        serde_json::json!(project.name)
    );
    assert_eq!(
        structured["project"]["path"],
        serde_json::json!(project.path)
    );
}
