//! Wire-level behaviour of the generic capability bus: the caller only speaks
//! `RunCapability`, the provider only speaks `TakePendingCapabilities` /
//! `ReportCapabilityResult`, and dozerd matches them.

use dozer_client::Client;
use dozer_core::protocol::{
    CapabilityConcurrency, CapabilityErrorClass, CapabilityRequest, CapabilityResult,
    CapabilityStatus,
};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn temp_sock() -> std::path::PathBuf {
    std::path::PathBuf::from(format!("/tmp/dz-cap-{}.sock", uuid::Uuid::new_v4()))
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
    let db = std::path::PathBuf::from(format!("/tmp/dz-cap-{}.db", uuid::Uuid::new_v4()));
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
    tokio::time::sleep(Duration::from_millis(50)).await;
    (sock.clone(), CleanupGuard(sock), projects)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn request(id: &str, project_id: i64, deadline_ms: u64) -> CapabilityRequest {
    CapabilityRequest {
        request_id: id.into(),
        project_id,
        capability: "preview_navigate".into(),
        args: json!({"path": "a.rs", "line": 1, "column": 1}),
        deadline_ms,
        concurrency: CapabilityConcurrency::SerialPerProject,
        mutating: false,
    }
}

async fn open_project(projects: &Arc<dozerd::projects::ProjectStore>) -> (tempfile::TempDir, i64) {
    let dir = tempfile::tempdir().unwrap();
    let project = projects.open(dir.path().to_str().unwrap()).unwrap();
    (dir, project.id)
}

#[tokio::test]
async fn a_provider_serves_a_capability_end_to_end() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id) = open_project(&projects).await;
    let caller = Client::new(sock.clone());
    let provider = Client::new(sock.clone());

    let run = tokio::spawn({
        let caller = caller.clone();
        async move {
            caller
                .run_capability(request("r1", project_id, now_ms() + 10_000))
                .await
        }
    });

    let mut taken = Vec::new();
    for _ in 0..400 {
        taken = provider
            .take_pending_capabilities(project_id, None)
            .await
            .unwrap();
        if !taken.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(taken.len(), 1, "the provider receives the request");
    assert_eq!(taken[0].request_id, "r1");

    provider
        .report_capability_result(
            CapabilityResult::ok("r1", json!({"status": "accepted"})),
            None,
        )
        .await
        .unwrap();

    let result = run.await.unwrap().unwrap();
    assert_eq!(result.status, CapabilityStatus::Ok);
    assert_eq!(result.value.unwrap(), json!({"status": "accepted"}));
}

#[tokio::test]
async fn no_provider_gives_timeout_promptly() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id) = open_project(&projects).await;
    let caller = Client::new(sock);

    let started = Instant::now();
    let result = caller
        .run_capability(request("lonely", project_id, now_ms() + 2_000))
        .await
        .unwrap();
    let elapsed = started.elapsed();

    assert_eq!(result.status, CapabilityStatus::Failed);
    let class = result.error.unwrap().class;
    assert!(
        matches!(
            class,
            CapabilityErrorClass::ProviderUnavailable | CapabilityErrorClass::Timeout
        ),
        "unexpected class: {class:?}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "must fail promptly, took {elapsed:?}"
    );
}

#[tokio::test]
async fn unknown_project_is_project_unavailable_at_once() {
    let (sock, _guard, _projects) = start_daemon().await;
    let caller = Client::new(sock);

    let started = Instant::now();
    let result = caller
        .run_capability(request("noproj", 99_999, now_ms() + 10_000))
        .await
        .unwrap();
    assert_eq!(result.status, CapabilityStatus::Failed);
    assert_eq!(
        result.error.unwrap().class,
        CapabilityErrorClass::ProjectUnavailable
    );
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn client_hangup_frees_the_slot() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id) = open_project(&projects).await;
    let provider = Client::new(sock.clone());

    let run = tokio::spawn({
        let caller = Client::new(sock.clone());
        async move {
            caller
                .run_capability(request("first", project_id, now_ms() + 30_000))
                .await
        }
    });
    let mut taken = Vec::new();
    for _ in 0..400 {
        taken = provider
            .take_pending_capabilities(project_id, None)
            .await
            .unwrap();
        if !taken.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(taken.len(), 1, "the first request was dispatched");

    // The caller vanishes mid-operation; dozerd must free the serial slot
    // instead of holding it until the first request's own deadline.
    run.abort();
    let _ = run.await;

    let next = tokio::spawn({
        let caller = Client::new(sock.clone());
        async move {
            caller
                .run_capability(request("second", project_id, now_ms() + 30_000))
                .await
        }
    });
    let mut taken = Vec::new();
    for _ in 0..400 {
        taken = provider
            .take_pending_capabilities(project_id, None)
            .await
            .unwrap();
        if !taken.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        taken.len(),
        1,
        "the next serial request is dispatched after the hangup"
    );
    assert_eq!(taken[0].request_id, "second");
    provider
        .report_capability_result(CapabilityResult::ok("second", json!({})), None)
        .await
        .unwrap();
    assert_eq!(next.await.unwrap().unwrap().status, CapabilityStatus::Ok);
}
