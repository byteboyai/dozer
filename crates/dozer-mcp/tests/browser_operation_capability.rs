//! `browser_operation` / `browser_cancel` are answered by the capability bus
//! itself (query/cancel), not by a GUI handler. The old wire requests must keep
//! their browser wording.

use dozer_client::{Client, NewSession};
use dozer_core::browser_use::v2::{
    ActionV2, BrowserRequestV2, ProjectKey, RequestId, SCHEMA_VERSION, Scope, TargetRef,
};
use dozer_mcp::server::{BrowserV2OperationParams, DozerMcpServer};
use rmcp::handler::server::wrapper::Parameters;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

fn temp_sock() -> std::path::PathBuf {
    std::path::PathBuf::from(format!("/tmp/dz-op-{}.sock", uuid::Uuid::new_v4()))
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
    Arc<dozerd::projects::ProjectStore>,
) {
    let sock = temp_sock();
    let db = std::path::PathBuf::from(format!("/tmp/dz-op-{}.db", uuid::Uuid::new_v4()));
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
        locale: std::sync::Arc::new(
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
    for _ in 0..100 {
        if sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let guard = CleanupGuard(sock.clone());
    (sock, guard, projects)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn wait_request(id: &str, project_id: i64) -> BrowserRequestV2 {
    BrowserRequestV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new(id).unwrap(),
        scope: Scope::Project {
            project: ProjectKey::new(format!("p{project_id}")).unwrap(),
        },
        target: Some(TargetRef {
            target_id: "target-1".into(),
            generation: 1,
        }),
        action: ActionV2::Wait {
            condition: dozer_core::browser_use::v2::WaitConditionV2::UrlMatches {
                pattern: "example".into(),
            },
            timeout_ms: None,
        },
        deadline_ms: now_ms() + 30_000,
        expected_document: None,
        limits: None,
    }
}

fn structured(result: rmcp::model::CallToolResult) -> Value {
    result.structured_content.expect("structured content")
}

#[tokio::test]
async fn browser_operation_and_cancel_are_answered_by_the_bus() {
    let (sock, _guard, projects) = start_daemon().await;
    let dir = tempfile::tempdir().unwrap();
    let project = projects.open(dir.path().to_str().unwrap()).unwrap();
    let session = Client::new(sock.clone())
        .create(&NewSession {
            name: "测试",
            command: "/bin/sh",
            args: &["-c".into(), "cat".into()],
            cwd: dir.path().to_str().unwrap(),
            cols: 80,
            rows: 24,
            project_id: project.id,
        })
        .await
        .unwrap();
    let provider = Client::new(sock.clone());

    let browser = wait_request("wait-1", project.id);
    let capability = dozer_core::browser_capability::to_capability_request(&browser, project.id);
    let run = tokio::spawn({
        let caller = Client::new(sock.clone());
        async move { caller.run_capability(capability).await }
    });
    // Dispatch it to a provider that never reports, so the operation stays
    // running and cancellable.
    let mut taken = Vec::new();
    for _ in 0..600 {
        taken = provider
            .take_pending_capabilities(project.id, Some("gui-test"))
            .await
            .unwrap();
        if !taken.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(taken.len(), 1);

    let server = DozerMcpServer::new(Client::new(sock.clone()), session.id.clone());
    let running = structured(
        server
            .browser_operation(Parameters(BrowserV2OperationParams {
                operation_id: "wait-1".into(),
            }))
            .await
            .unwrap(),
    );
    assert_eq!(running["status"], "running");
    assert_eq!(running["operation_id"], "wait-1");
    assert_eq!(running["target"]["target_id"], "target-1");

    let cancelled = structured(
        server
            .browser_cancel(Parameters(BrowserV2OperationParams {
                operation_id: "wait-1".into(),
            }))
            .await
            .unwrap(),
    );
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["error"]["class"], "cancelled");
    assert_eq!(cancelled["error"]["message"], "Operation cancelled");
    assert_eq!(
        run.await.unwrap().unwrap().error.unwrap().class,
        dozer_core::protocol::CapabilityErrorClass::Cancelled
    );

    let unknown = structured(
        server
            .browser_operation(Parameters(BrowserV2OperationParams {
                operation_id: "never-existed".into(),
            }))
            .await
            .unwrap(),
    );
    assert_eq!(unknown["status"], "failed");
    assert_eq!(unknown["error"]["class"], "invalid_params");
    assert_eq!(unknown["error"]["message"], "unknown browser operation id");
}
