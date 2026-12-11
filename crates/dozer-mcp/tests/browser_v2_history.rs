//! `browser_v2_back` / `browser_v2_forward` / `browser_v2_reload` over MCP: the
//! history action reaches the GUI with the target it applies to.
//!
//! The GUI half of the wire is played here; the engine itself needs the
//! `cef-browser` build.

use dozer_client::{Client, NewSession};
use dozer_core::browser_use::v2::{
    BrowserResultV2, OperationStateV2, SCHEMA_VERSION, TargetRef,
};
use dozer_mcp::server::{BrowserV2TargetParams, DozerMcpServer};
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

async fn session_for(client: &Client) -> (i64, DozerMcpServer) {
    let project_dir = tempfile::tempdir().unwrap();
    let path = project_dir.path().to_str().unwrap().to_owned();
    let project = client.open_project(&path).await.unwrap().unwrap();
    let session = client
        .create(&NewSession {
            name: "history test",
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
    (project.id, server)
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

fn completed(request: &dozer_core::browser_use::v2::BrowserRequestV2) -> BrowserResultV2 {
    BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        operation_id: Some(request.request_id.clone().into()),
        status: OperationStateV2::Completed,
        target: request.target.clone(),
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
    }
}

/// One history action end to end: the request carries the target it applies to
/// and the kind the engine expects.
async fn expect_history_action(kind: &str, dispatch: impl FnOnce(DozerMcpServer) -> ToolCall) {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server) = session_for(&client).await;

    let tool = tokio::spawn(dispatch(server));
    let request = next_request(&client, project_id).await;
    assert_eq!(request.action.kind(), kind);
    assert_eq!(
        request.target,
        Some(TargetRef {
            target_id: "target-9".into(),
            generation: 2,
        }),
        "{kind} must apply to the tab it was given"
    );

    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    let out = tool.await.unwrap().unwrap();
    assert_ne!(out.is_error, Some(true), "{kind}");
    assert_eq!(
        out.structured_content.unwrap()["status"],
        serde_json::json!("completed"),
        "{kind}"
    );
}

type ToolCall = std::pin::Pin<
    Box<
        dyn std::future::Future<
                Output = Result<rmcp::model::CallToolResult, rmcp::model::ErrorData>,
            > + Send,
    >,
>;

fn target_params() -> Parameters<BrowserV2TargetParams> {
    Parameters(BrowserV2TargetParams {
        target_id: Some("target-9".into()),
        generation: Some(2),
    })
}

#[tokio::test]
async fn back_carries_the_target_and_the_kind() {
    expect_history_action("back", |server| {
        Box::pin(async move { server.browser_v2_back(target_params()).await })
    })
    .await;
}

#[tokio::test]
async fn forward_carries_the_target_and_the_kind() {
    expect_history_action("forward", |server| {
        Box::pin(async move { server.browser_v2_forward(target_params()).await })
    })
    .await;
}

#[tokio::test]
async fn reload_carries_the_target_and_the_kind() {
    expect_history_action("reload", |server| {
        Box::pin(async move { server.browser_v2_reload(target_params()).await })
    })
    .await;
}

/// Without a target the daemon would have to guess between tabs; the tool asks
/// the listing instead, so a project with no live page fails loudly.
#[tokio::test]
async fn reload_without_a_target_resolves_the_active_tab() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server) = session_for(&client).await;

    let tool = tokio::spawn(async move {
        server
            .browser_v2_reload(Parameters(BrowserV2TargetParams {
                target_id: None,
                generation: None,
            }))
            .await
            .unwrap()
    });

    let list = next_request(&client, project_id).await;
    assert_eq!(list.action.kind(), "tab_list");
    let mut result = completed(&list);
    result.tabs = Some(vec![dozer_core::browser_use::v2::TabInfoV2 {
        tab_id: "tab-1".into(),
        target: TargetRef {
            target_id: "target-1".into(),
            generation: 7,
        },
        url: "https://example.test/".into(),
        title: "example".into(),
        active: true,
        state: "idle".into(),
        opener: None,
    }]);
    client.report_browser_v2_result(result).await.unwrap();

    let request = next_request(&client, project_id).await;
    assert_eq!(request.action.kind(), "reload");
    assert_eq!(
        request.target,
        Some(TargetRef {
            target_id: "target-1".into(),
            generation: 7,
        })
    );
    client.report_browser_v2_result(completed(&request)).await.unwrap();
    assert_ne!(tool.await.unwrap().is_error, Some(true));
}
