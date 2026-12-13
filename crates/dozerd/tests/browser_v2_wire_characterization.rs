//! Characterisation of the browser v2 wire behaviour, written **before** the
//! bus migration. It must pass unchanged after `browser_*` moves onto the
//! `CapabilityBus`: same statuses, error classes, messages and timing.
//!
//! The provider speaks the old requests (`take_pending_browser_v2_as` /
//! `report_browser_v2_result_as`), which is exactly what an older GUI does.

use dozer_client::Client;
use dozer_core::browser_use::v2::{
    ActionV2, BrowserErrorV2, BrowserRequestV2, BrowserResultV2, CaptureFormatV2, CaptureKindV2,
    CaptureV2, ErrorClassV2, OperationStateV2, ProjectKey, RequestId, SCHEMA_VERSION, Scope,
    TargetRef,
};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn temp_sock() -> std::path::PathBuf {
    std::path::PathBuf::from(format!("/tmp/dz-bv2-{}.sock", uuid::Uuid::new_v4()))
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
    let db = std::path::PathBuf::from(format!("/tmp/dz-bv2-{}.db", uuid::Uuid::new_v4()));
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

async fn open_project(projects: &Arc<dozerd::projects::ProjectStore>) -> (tempfile::TempDir, i64) {
    let dir = tempfile::tempdir().unwrap();
    let project = projects.open(dir.path().to_str().unwrap()).unwrap();
    (dir, project.id)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn request(id: &str, project: i64, action: ActionV2, deadline_ms: u64) -> BrowserRequestV2 {
    BrowserRequestV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new(id).unwrap(),
        scope: Scope::Project {
            project: ProjectKey::new(format!("p{project}")).unwrap(),
        },
        target: Some(TargetRef {
            target_id: "target-1".into(),
            generation: 1,
        }),
        action,
        deadline_ms,
        expected_document: None,
        limits: None,
    }
}

fn observe(id: &str, project: i64, deadline_ms: u64) -> BrowserRequestV2 {
    request(
        id,
        project,
        ActionV2::Observe {
            all_frames: true,
            include_shadow_dom: true,
            page: None,
            visible_only: None,
            max_elements: None,
            include_accessibility: None,
            max_text_chars: None,
        },
        deadline_ms,
    )
}

fn click(id: &str, project: i64, deadline_ms: u64) -> BrowserRequestV2 {
    let json = json!({
        "kind": "click",
        "target": { "frame": "main", "locator": { "kind": "css", "selector": "#submit" } },
    });
    request(
        id,
        project,
        serde_json::from_value(json).unwrap(),
        deadline_ms,
    )
}

fn completed(id: &str) -> BrowserResultV2 {
    BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new(id).unwrap(),
        operation_id: Some(id.into()),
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
        finished_at_ms: None,
    }
}

fn failure_of(result: &BrowserResultV2) -> &BrowserErrorV2 {
    result.error.as_ref().expect("a failure carries an error")
}

/// Keep polling `project` so the daemon never takes it for "the GUI went away",
/// but never report the requests it receives.
fn keep_polling(sock: std::path::PathBuf, project: i64) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let client = Client::new(sock);
        loop {
            let _ = client
                .take_pending_browser_v2_as(project, Some("gui-test"))
                .await;
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    })
}

async fn wait_until_running(client: &Client, project: i64, id: &str) {
    for _ in 0..600 {
        let result = client
            .query_browser_v2(project, id.to_owned())
            .await
            .unwrap();
        if result.status == OperationStateV2::Running {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("{id} never became running");
}

async fn wait_until_taken(client: &Client, project: i64) -> Vec<BrowserRequestV2> {
    for _ in 0..600 {
        let taken = client
            .take_pending_browser_v2_as(project, Some("gui-test"))
            .await
            .unwrap();
        if !taken.is_empty() {
            return taken;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("nothing was dispatched");
}

#[tokio::test]
async fn a_provider_serves_a_request_end_to_end() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project) = open_project(&projects).await;
    let caller = Client::new(sock.clone());
    let provider = Client::new(sock.clone());

    let run = tokio::spawn({
        let caller = caller.clone();
        let request = observe("r1", project, now_ms() + 10_000);
        async move { caller.run_browser_v2(request).await }
    });
    let taken = wait_until_taken(&provider, project).await;
    assert_eq!(taken.len(), 1);
    assert_eq!(String::from(taken[0].request_id.clone()).as_str(), "r1");
    provider
        .report_browser_v2_result_as(completed("r1"), Some("gui-test"))
        .await
        .unwrap();

    let result = run.await.unwrap().unwrap();
    assert_eq!(result.status, OperationStateV2::Completed);
    assert_eq!(result.operation_id.as_deref(), Some("r1"));
}

#[tokio::test]
async fn no_provider_after_the_startup_grace_is_provider_unavailable() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project) = open_project(&projects).await;
    let caller = Client::new(sock);

    let request = observe("lonely", project, now_ms() + 20_000);
    let result = tokio::time::timeout(Duration::from_secs(8), caller.run_browser_v2(request))
        .await
        .expect("the daemon must not hang")
        .unwrap();

    assert_eq!(result.status, OperationStateV2::Failed);
    let error = failure_of(&result);
    assert_eq!(error.class, ErrorClassV2::ProviderUnavailable);
    assert_eq!(error.message, "Browser provider is offline");
}

#[tokio::test]
async fn a_polled_gui_without_this_project_is_project_unavailable() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project) = open_project(&projects).await;
    let (_other_dir, other_project) = open_project(&projects).await;
    let poller = keep_polling(sock.clone(), other_project);
    let caller = Client::new(sock);

    let request = observe("closed", project, now_ms() + 20_000);
    let result = tokio::time::timeout(Duration::from_secs(6), caller.run_browser_v2(request))
        .await
        .expect("the daemon must not hang")
        .unwrap();
    poller.abort();

    assert_eq!(result.status, OperationStateV2::Failed);
    let error = failure_of(&result);
    assert_eq!(error.class, ErrorClassV2::ProjectUnavailable);
    assert_eq!(error.message, "Project is not open in the browser GUI");
}

#[tokio::test]
async fn an_unknown_project_is_project_unavailable_at_once() {
    let (sock, _guard, _projects) = start_daemon().await;
    let caller = Client::new(sock);

    let started = Instant::now();
    let result = caller
        .run_browser_v2(observe("noproj", 99_999, now_ms() + 10_000))
        .await
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(result.status, OperationStateV2::Failed);
    let error = failure_of(&result);
    assert_eq!(error.class, ErrorClassV2::ProjectUnavailable);
    assert_eq!(error.message, "Project is not available");
}

#[tokio::test]
async fn a_read_only_request_that_times_out_is_expired() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project) = open_project(&projects).await;
    let poller = keep_polling(sock.clone(), project);
    let caller = Client::new(sock);

    let result = caller
        .run_browser_v2(observe("read", project, now_ms() + 2_000))
        .await
        .unwrap();
    poller.abort();

    assert_eq!(result.status, OperationStateV2::Expired);
    let error = failure_of(&result);
    assert_eq!(error.class, ErrorClassV2::Timeout);
    assert_eq!(
        error.message,
        "Browser v2 request expired; observe before retrying"
    );
}

#[tokio::test]
async fn a_mutating_request_that_times_out_after_dispatch_is_unknown_after_dispatch() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project) = open_project(&projects).await;
    let poller = keep_polling(sock.clone(), project);
    let caller = Client::new(sock);

    let result = caller
        .run_browser_v2(click("write", project, now_ms() + 2_000))
        .await
        .unwrap();
    poller.abort();

    assert_eq!(result.status, OperationStateV2::UnknownAfterDispatch);
    let error = failure_of(&result);
    assert_eq!(error.class, ErrorClassV2::UnknownAfterDispatch);
    assert_eq!(
        error.message,
        "Browser v2 request expired; observe before retrying"
    );
}

#[tokio::test]
async fn a_gui_that_stops_polling_after_dispatch_fails_the_active_request() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project) = open_project(&projects).await;
    let caller = Client::new(sock.clone());
    let provider = Client::new(sock.clone());

    let run = tokio::spawn({
        let caller = caller.clone();
        let request = click("gone", project, now_ms() + 20_000);
        async move { caller.run_browser_v2(request).await }
    });
    let taken = wait_until_taken(&provider, project).await;
    assert_eq!(taken.len(), 1);

    // The provider vanishes: no further poll, no report.
    let result = tokio::time::timeout(Duration::from_secs(6), run)
        .await
        .expect("reap_active must fail the request")
        .unwrap()
        .unwrap();
    assert_eq!(result.status, OperationStateV2::Failed);
    let error = failure_of(&result);
    assert_eq!(error.class, ErrorClassV2::UnknownAfterDispatch);
    assert_eq!(
        error.message,
        "The request was dispatched but the browser GUI went away; the result is unknown and the request will not be replayed"
    );

    // Never replayed to the next provider.
    let replayed = provider
        .take_pending_browser_v2_as(project, Some("gui-b"))
        .await
        .unwrap();
    assert!(replayed.is_empty(), "{replayed:?}");
}

#[tokio::test]
async fn cancelling_a_running_request_returns_cancelled() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project) = open_project(&projects).await;
    let caller = Client::new(sock.clone());
    let watcher = Client::new(sock.clone());

    let run = tokio::spawn({
        let caller = caller.clone();
        let request = observe("cancelme", project, now_ms() + 20_000);
        async move { caller.run_browser_v2(request).await }
    });
    wait_until_running(&watcher, project, "cancelme").await;

    let cancelled = watcher
        .cancel_browser_v2(project, "cancelme".into())
        .await
        .unwrap();
    assert_eq!(cancelled.status, OperationStateV2::Cancelled);
    let error = failure_of(&cancelled);
    assert_eq!(error.class, ErrorClassV2::Cancelled);
    assert_eq!(error.message, "Operation cancelled");
    assert_eq!(cancelled.operation_id.as_deref(), Some("cancelme"));
    assert_eq!(
        cancelled.target,
        Some(TargetRef {
            target_id: "target-1".into(),
            generation: 1,
        })
    );

    let result = run.await.unwrap().unwrap();
    assert_eq!(result.status, OperationStateV2::Cancelled);

    // Cancelling a completed request returns the cached terminal result.
    let provider = Client::new(sock.clone());
    let run = tokio::spawn({
        let caller = caller.clone();
        let request = observe("done", project, now_ms() + 20_000);
        async move { caller.run_browser_v2(request).await }
    });
    let taken = wait_until_taken(&provider, project).await;
    assert_eq!(taken.len(), 1);
    provider
        .report_browser_v2_result_as(completed("done"), Some("gui-test"))
        .await
        .unwrap();
    assert_eq!(
        run.await.unwrap().unwrap().status,
        OperationStateV2::Completed
    );
    let again = watcher
        .cancel_browser_v2(project, "done".into())
        .await
        .unwrap();
    assert_eq!(again.status, OperationStateV2::Completed);
}

#[tokio::test]
async fn querying_an_unknown_operation_id_is_invalid_params() {
    let (sock, _guard, _projects) = start_daemon().await;
    let client = Client::new(sock);

    let result = client
        .query_browser_v2(1, "never-existed".into())
        .await
        .unwrap();
    assert_eq!(result.status, OperationStateV2::Failed);
    let error = failure_of(&result);
    assert_eq!(error.class, ErrorClassV2::InvalidParams);
    assert_eq!(error.message, "unknown browser operation id");
    assert_eq!(result.operation_id.as_deref(), Some("never-existed"));
}

#[tokio::test]
async fn a_duplicate_in_flight_request_returns_the_running_result() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project) = open_project(&projects).await;
    let caller = Client::new(sock.clone());
    let watcher = Client::new(sock.clone());

    let run = tokio::spawn({
        let caller = caller.clone();
        let request = observe("dup", project, now_ms() + 20_000);
        async move { caller.run_browser_v2(request).await }
    });
    wait_until_running(&watcher, project, "dup").await;

    let duplicate = watcher
        .run_browser_v2(observe("dup", project, now_ms() + 20_000))
        .await
        .unwrap();
    assert_eq!(duplicate.status, OperationStateV2::Running);
    assert_eq!(duplicate.operation_id.as_deref(), Some("dup"));

    run.abort();
    let _ = run.await;
}

#[tokio::test]
async fn a_completed_request_id_is_idempotent() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project) = open_project(&projects).await;
    let caller = Client::new(sock.clone());
    let provider = Client::new(sock.clone());

    let run = tokio::spawn({
        let caller = caller.clone();
        let request = observe("once", project, now_ms() + 10_000);
        async move { caller.run_browser_v2(request).await }
    });
    let taken = wait_until_taken(&provider, project).await;
    assert_eq!(taken.len(), 1);
    provider
        .report_browser_v2_result_as(completed("once"), Some("gui-test"))
        .await
        .unwrap();
    assert_eq!(
        run.await.unwrap().unwrap().status,
        OperationStateV2::Completed
    );

    // A retry is answered from the cache and never reaches the provider.
    let again = caller
        .run_browser_v2(observe("once", project, now_ms() + 10_000))
        .await
        .unwrap();
    assert_eq!(again.status, OperationStateV2::Completed);
    let replayed = provider
        .take_pending_browser_v2_as(project, Some("gui-test"))
        .await
        .unwrap();
    assert!(replayed.is_empty(), "{replayed:?}");
}

#[tokio::test]
async fn a_replaced_gui_instance_cannot_take_or_report() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project) = open_project(&projects).await;
    let caller_a = Client::new(sock.clone());
    let caller_b = Client::new(sock.clone());
    let gui_a = Client::new(sock.clone());
    let gui_b = Client::new(sock.clone());
    let watcher = Client::new(sock.clone());

    let run_a = tokio::spawn({
        let caller = caller_a.clone();
        let request = observe("a", project, now_ms() + 20_000);
        async move { caller.run_browser_v2(request).await }
    });
    wait_until_running(&watcher, project, "a").await;
    assert_eq!(
        gui_a
            .take_pending_browser_v2_as(project, Some("gui-a"))
            .await
            .unwrap()
            .len(),
        1
    );

    let run_b = tokio::spawn({
        let caller = caller_b.clone();
        let request = observe("b", project, now_ms() + 20_000);
        async move { caller.run_browser_v2(request).await }
    });
    wait_until_running(&watcher, project, "b").await;

    // gui-b takes the project over: a is failed, b is dispatched to gui-b.
    let taken = gui_b
        .take_pending_browser_v2_as(project, Some("gui-b"))
        .await
        .unwrap();
    assert_eq!(taken.len(), 1);
    assert_eq!(String::from(taken[0].request_id.clone()).as_str(), "b");

    assert!(
        gui_a
            .report_browser_v2_result_as(completed("a"), Some("gui-a"))
            .await
            .is_err(),
        "a replaced instance cannot report"
    );
    let failed_a = watcher.query_browser_v2(project, "a".into()).await.unwrap();
    assert_eq!(failed_a.status, OperationStateV2::Failed);
    assert!(
        gui_a
            .report_browser_v2_result_as(completed("b"), Some("gui-a"))
            .await
            .is_err(),
        "an instance cannot report another instance's request"
    );
    gui_b
        .report_browser_v2_result_as(completed("b"), Some("gui-b"))
        .await
        .unwrap();

    let request_c = observe("c", project, now_ms() + 20_000);
    let run_c = tokio::spawn({
        let caller = Client::new(sock.clone());
        async move { caller.run_browser_v2(request_c).await }
    });
    wait_until_running(&watcher, project, "c").await;
    assert!(
        gui_a
            .take_pending_browser_v2_as(project, Some("gui-a"))
            .await
            .unwrap()
            .is_empty(),
        "a retired instance cannot take work back"
    );
    assert_eq!(
        gui_b
            .take_pending_browser_v2_as(project, Some("gui-b"))
            .await
            .unwrap()
            .len(),
        1
    );

    for handle in [run_b, run_c] {
        handle.abort();
        let _ = handle.await;
    }
    let _ = run_a.await;
}

#[tokio::test]
async fn a_new_instance_takeover_fails_the_old_ones_active_request() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project) = open_project(&projects).await;
    let caller = Client::new(sock.clone());
    let gui_a = Client::new(sock.clone());
    let gui_b = Client::new(sock.clone());
    let watcher = Client::new(sock.clone());

    let run = tokio::spawn({
        let caller = caller.clone();
        let request = observe("a", project, now_ms() + 20_000);
        async move { caller.run_browser_v2(request).await }
    });
    wait_until_running(&watcher, project, "a").await;
    assert_eq!(
        gui_a
            .take_pending_browser_v2_as(project, Some("gui-a"))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        gui_b
            .take_pending_browser_v2_as(project, Some("gui-b"))
            .await
            .unwrap()
            .is_empty()
    );
    let failed = watcher.query_browser_v2(project, "a".into()).await.unwrap();
    assert_eq!(failed.status, OperationStateV2::Failed);
    let _ = run.await;
}

#[tokio::test]
async fn a_legacy_poller_without_an_instance_id_still_works() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project) = open_project(&projects).await;
    let caller = Client::new(sock.clone());
    let provider = Client::new(sock.clone());

    let run_a = tokio::spawn({
        let caller = caller.clone();
        let request = observe("a", project, now_ms() + 20_000);
        async move { caller.run_browser_v2(request).await }
    });
    let taken = wait_until_taken(&provider, project).await;
    assert_eq!(taken.len(), 1);
    provider
        .report_browser_v2_result_as(completed("a"), None)
        .await
        .unwrap();
    assert_eq!(
        run_a.await.unwrap().unwrap().status,
        OperationStateV2::Completed
    );

    let run_b = tokio::spawn({
        let caller = caller.clone();
        let request = observe("b", project, now_ms() + 20_000);
        async move { caller.run_browser_v2(request).await }
    });
    let watcher = Client::new(sock.clone());
    wait_until_running(&watcher, project, "b").await;
    assert_eq!(
        provider
            .take_pending_browser_v2_as(project, Some("gui-a"))
            .await
            .unwrap()
            .len(),
        1
    );
    provider
        .report_browser_v2_result_as(completed("b"), Some("gui-a"))
        .await
        .unwrap();
    assert_eq!(
        run_b.await.unwrap().unwrap().status,
        OperationStateV2::Completed
    );
}

#[tokio::test]
async fn a_large_capture_result_round_trips_intact() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project) = open_project(&projects).await;
    let caller = Client::new(sock.clone());
    let provider = Client::new(sock.clone());

    let run = tokio::spawn({
        let caller = caller.clone();
        let request = request(
            "shot",
            project,
            ActionV2::Screenshot {
                capture: CaptureKindV2::Viewport,
                target: None,
                format: None,
                quality: None,
            },
            now_ms() + 20_000,
        );
        async move { caller.run_browser_v2(request).await }
    });
    let taken = wait_until_taken(&provider, project).await;
    assert_eq!(taken.len(), 1);

    let capture = CaptureV2 {
        kind: CaptureKindV2::Viewport,
        format: CaptureFormatV2::Png,
        mime: "image/png".into(),
        bytes: 2048,
        width: Some(2560),
        height: Some(1600),
        // Close to the server frame cap, to prove the payload rides `value`
        // untouched and nothing re-encodes or truncates it.
        artifact: format!("screenshots/{}", "a".repeat(2_000_000)),
        frame_id: None,
        truncated: None,
    };
    let reported = BrowserResultV2 {
        capture: Some(capture.clone()),
        document_id: Some("doc-9".into()),
        target: Some(TargetRef {
            target_id: "target-1".into(),
            generation: 1,
        }),
        ..completed("shot")
    };
    provider
        .report_browser_v2_result_as(reported, Some("gui-test"))
        .await
        .unwrap();

    let result = run.await.unwrap().unwrap();
    assert_eq!(result.capture.as_ref().unwrap(), &capture);
    assert_eq!(result.document_id.as_deref(), Some("doc-9"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_queue_says_so_in_browser_words() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project) = open_project(&projects).await;
    let client = Client::new(sock.clone());
    client
        .take_pending_browser_v2_as(project, Some("gui-test"))
        .await
        .unwrap();
    for i in 0..32 {
        let caller = Client::new(sock.clone());
        let request = observe(&format!("full-{i}"), project, now_ms() + 8_000);
        tokio::spawn(async move { caller.run_browser_v2(request).await });
    }
    tokio::time::sleep(Duration::from_millis(500)).await;

    let result = client
        .run_browser_v2(observe("full-over", project, now_ms() + 8_000))
        .await
        .unwrap();
    assert_eq!(result.status, OperationStateV2::Failed);
    let error = failure_of(&result);
    assert_eq!(error.class, ErrorClassV2::InvalidParams);
    assert_eq!(error.message, "Browser v2 queue is full");
}
