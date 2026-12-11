//! `browser_tab_new` / `browser_tab_activate` / `browser_tab_close`
//! over MCP: the wire request carries what the GUI needs to change the panel tab
//! list, and a tab id that does not exist is refused before anything is queued.
//!
//! The GUI half of the wire is played here; the engine itself needs the
//! `cef-browser` build.

use dozer_client::{Client, NewSession};
use dozer_core::browser_use::v2::{
    BrowserResultV2, OperationStateV2, SCHEMA_VERSION, TabInfoV2, TargetRef,
};
use dozer_mcp::server::{BrowserV2TabIdParams, BrowserV2TabNewParams, DozerMcpServer};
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
            name: "tabs test",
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

fn tab(tab_id: &str, target_id: &str, active: bool) -> TabInfoV2 {
    TabInfoV2 {
        tab_id: tab_id.into(),
        target: TargetRef {
            target_id: target_id.into(),
            generation: 3,
        },
        url: "https://example.test/".into(),
        title: "example".into(),
        active,
        state: "idle".into(),
        opener: None,
    }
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

/// The GUI half of a `TabList`: two live tabs, the second one active.
async fn answer_tab_list(client: &Client, request: &dozer_core::browser_use::v2::BrowserRequestV2) {
    let mut result = completed(request);
    result.tabs = Some(vec![
        tab("tab-1", "target-1", false),
        tab("tab-2", "target-2", true),
    ]);
    client.report_browser_v2_result(result).await.unwrap();
}

#[tokio::test]
async fn tab_new_sends_the_url_and_no_target() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server) = session_for(&client).await;

    let tool = tokio::spawn(async move {
        server
            .browser_tab_new(Parameters(BrowserV2TabNewParams {
                url: "https://example.test/new".into(),
            }))
            .await
            .unwrap()
    });

    let request = next_request(&client, project_id).await;
    assert_eq!(request.action.kind(), "tab_new");
    // A new tab has no engine target yet: the wire forbids one, because the
    // target only exists after the panel syncs the new page.
    assert_eq!(request.target, None);
    assert!(
        serde_json::to_value(&request.action).unwrap()["url"]
            .as_str()
            .is_some_and(|url| url == "https://example.test/new")
    );

    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    let out = tool.await.unwrap();
    assert_ne!(out.is_error, Some(true));
    assert_eq!(
        out.structured_content.unwrap()["status"],
        serde_json::json!("completed")
    );
}

#[tokio::test]
async fn tab_activate_carries_the_target_of_the_named_tab() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server) = session_for(&client).await;

    let tool = tokio::spawn(async move {
        server
            .browser_tab_activate(Parameters(BrowserV2TabIdParams {
                tab_id: "tab-1".into(),
            }))
            .await
            .unwrap()
    });

    // The tool resolves the tab's own target from the live listing, because the
    // wire requires a target on TabActivate.
    let list = next_request(&client, project_id).await;
    assert_eq!(list.action.kind(), "tab_list");
    answer_tab_list(&client, &list).await;

    let request = next_request(&client, project_id).await;
    assert_eq!(request.action.kind(), "tab_activate");
    assert_eq!(
        request.target,
        Some(TargetRef {
            target_id: "target-1".into(),
            generation: 3,
        })
    );
    assert!(
        serde_json::to_value(&request.action).unwrap()["tab_id"]
            .as_str()
            .is_some_and(|id| id == "tab-1")
    );

    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    assert_ne!(tool.await.unwrap().is_error, Some(true));
}

#[tokio::test]
async fn tab_close_carries_the_target_of_the_named_tab() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server) = session_for(&client).await;

    let tool = tokio::spawn(async move {
        server
            .browser_tab_close(Parameters(BrowserV2TabIdParams {
                tab_id: "tab-2".into(),
            }))
            .await
            .unwrap()
    });

    let list = next_request(&client, project_id).await;
    answer_tab_list(&client, &list).await;

    let request = next_request(&client, project_id).await;
    assert_eq!(request.action.kind(), "tab_close");
    assert_eq!(
        request.target,
        Some(TargetRef {
            target_id: "target-2".into(),
            generation: 3,
        })
    );

    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    assert_ne!(tool.await.unwrap().is_error, Some(true));
}

/// A stale or forged id must not reach the GUI: it would close a neighbour.
#[tokio::test]
async fn an_unknown_tab_id_is_refused_before_anything_is_queued() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server) = session_for(&client).await;

    let tool = tokio::spawn(async move {
        server
            .browser_tab_close(Parameters(BrowserV2TabIdParams {
                tab_id: "tab-99".into(),
            }))
            .await
    });

    let list = next_request(&client, project_id).await;
    answer_tab_list(&client, &list).await;

    let error = tool
        .await
        .unwrap()
        .expect_err("an unknown tab id must fail the call");
    assert!(error.message.contains("tab-99"), "{:?}", error.message);
    assert!(
        client
            .take_pending_browser_v2(project_id)
            .await
            .unwrap()
            .is_empty(),
        "nothing may be dispatched for a tab that does not exist"
    );
}
