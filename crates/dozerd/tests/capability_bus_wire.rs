//! Wire-level behaviour of the generic capability bus: the caller only speaks
//! `RunCapability`, the provider only speaks `TakePendingCapabilities` /
//! `ReportCapabilityResult`, and dozerd matches them.

use dozer_client::Client;
use dozer_core::protocol::{
    CapabilityConcurrency, CapabilityErrorClass, CapabilityRequest, CapabilityResult,
    CapabilityStatus, PreviewCommand, PreviewCommandAction, PreviewCommandOutcome,
    PreviewCommandTarget,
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
    // 守护进程什么时候开始监听取决于机器忙不忙:连得上才算起来了。
    for _ in 0..500 {
        if tokio::net::UnixStream::connect(&sock).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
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
        actor: None,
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

fn preview_command(id: &str, project_id: i64) -> PreviewCommand {
    PreviewCommand {
        request_id: id.into(),
        project_id,
        target: PreviewCommandTarget::Path {
            path: "a.txt".into(),
        },
        action: PreviewCommandAction::Reveal { line: 1, column: 1 },
        expected_revision: None,
    }
}

fn preview_request(command: &PreviewCommand) -> CapabilityRequest {
    CapabilityRequest {
        request_id: command.request_id.clone(),
        project_id: command.project_id,
        capability: "preview_navigate".into(),
        args: serde_json::to_value(command).unwrap(),
        deadline_ms: now_ms() + 10_000,
        concurrency: CapabilityConcurrency::Parallel,
        mutating: false,
        actor: None,
    }
}

/// Review Focus 1: the MCP caller speaks the new request while the provider is
/// a legacy `PreviewBridge` (old take/report).
#[tokio::test]
async fn a_legacy_provider_serves_a_capability_request() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id) = open_project(&projects).await;
    let caller = Client::new(sock.clone());
    let provider = Client::new(sock.clone());
    let command = preview_command("legacy-nav", project_id);

    let run = tokio::spawn({
        let caller = caller.clone();
        let request = preview_request(&command);
        async move { caller.run_capability(request).await }
    });

    let mut taken = Vec::new();
    for _ in 0..400 {
        taken = provider
            .take_pending_preview_commands(project_id)
            .await
            .unwrap();
        if !taken.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0], command);
    provider
        .report_preview_command_outcome(PreviewCommandOutcome::Accepted {
            request_id: command.request_id.clone(),
        })
        .await
        .unwrap();

    let result = run.await.unwrap().unwrap();
    assert_eq!(result.status, CapabilityStatus::Ok);
    let outcome: PreviewCommandOutcome = serde_json::from_value(result.value.unwrap()).unwrap();
    assert_eq!(
        outcome,
        PreviewCommandOutcome::Accepted {
            request_id: command.request_id.clone()
        }
    );
}

/// The reverse: a legacy caller (`RunPreviewCommand`) served by a new-style
/// provider.
#[tokio::test]
async fn a_new_provider_serves_a_legacy_run_preview_command() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id) = open_project(&projects).await;
    let caller = Client::new(sock.clone());
    let provider = Client::new(sock.clone());
    let command = preview_command("legacy-run", project_id);

    let run = tokio::spawn({
        let caller = caller.clone();
        let command = command.clone();
        async move { caller.run_preview_command(command).await }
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
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0].capability, "preview_navigate");
    provider
        .report_capability_result(
            CapabilityResult::ok(
                &taken[0].request_id,
                json!(PreviewCommandOutcome::Accepted {
                    request_id: command.request_id.clone()
                }),
            ),
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        run.await.unwrap().unwrap(),
        PreviewCommandOutcome::Accepted {
            request_id: command.request_id.clone()
        }
    );
}

/// Review Focus 2: no provider → the old `timeout` shape, promptly.
#[tokio::test]
async fn legacy_run_without_a_provider_times_out_in_the_old_shape() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id) = open_project(&projects).await;
    let caller = Client::new(sock);

    let started = Instant::now();
    let outcome = caller
        .run_preview_command(preview_command("lonely", project_id))
        .await
        .unwrap();
    assert_eq!(
        outcome,
        PreviewCommandOutcome::Timeout {
            request_id: "lonely".into()
        }
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// Review Focus 3: a duplicate in-flight id is still an internal error.
#[tokio::test]
async fn legacy_duplicate_request_id_is_an_internal_error() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id) = open_project(&projects).await;
    let caller = Client::new(sock.clone());
    let command = preview_command("dup", project_id);

    let first = tokio::spawn({
        let caller = caller.clone();
        let command = command.clone();
        async move { caller.run_preview_command(command).await }
    });
    // Give the first request time to reach the bus and stay in flight.
    tokio::time::sleep(Duration::from_millis(150)).await;

    let outcome = caller.run_preview_command(command).await.unwrap();
    match outcome {
        PreviewCommandOutcome::InternalError { detail, .. } => {
            assert!(detail.contains("重复的 request_id"), "{detail}");
        }
        other => panic!("expected InternalError, got {other:?}"),
    }
    first.abort();
    let _ = first.await;
}

/// Review Focus 5: the best-effort select+highlight commands after a successful
/// edit still reach a provider and do not leave an in-flight waiter behind.
#[tokio::test]
async fn post_edit_reveal_commands_reach_a_provider_and_leave_no_waiter() {
    use dozer_client::PreciseEditRequest;

    let (sock, _guard, projects) = start_daemon().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "line one\nline two\nline three\n").unwrap();
    let project = projects.open(dir.path().to_str().unwrap()).unwrap();
    let client = Client::new(sock.clone());
    let provider = Client::new(sock.clone());

    let matches = client
        .locate_in_file(project.id, "a.txt", "line two")
        .await
        .unwrap();
    let m = &matches[0];
    let outcome = client
        .apply_precise_edit(&PreciseEditRequest {
            project_id: project.id,
            path: "a.txt",
            start_line: m.start_line,
            start_col: m.start_col,
            end_line: m.end_line,
            end_col: m.end_col,
            expected_text: "line two",
            new_text: "replaced line",
            summary: "把第二行替换掉",
            actor: "claude",
            session_id: "sess-1",
        })
        .await
        .unwrap();
    assert!(matches!(
        outcome,
        dozer_core::protocol::MutationOutcome::Applied { .. }
    ));

    let mut taken = Vec::new();
    for _ in 0..400 {
        let batch = provider
            .take_pending_capabilities(project.id, None)
            .await
            .unwrap();
        taken.extend(batch);
        if taken.len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(taken.len(), 2, "select + highlight reach the provider");
    let commands: Vec<PreviewCommand> = taken
        .iter()
        .map(|request| serde_json::from_value(request.args.clone()).unwrap())
        .collect();
    // The edit takes a project-relative path, but preview tabs are keyed by the
    // full path: a relative target would match no tab and reveal nothing.
    let full = std::path::Path::new(&project.path).join("a.txt");
    for command in &commands {
        assert_eq!(
            command.target,
            PreviewCommandTarget::Path {
                path: full.to_string_lossy().into_owned()
            }
        );
    }
    assert!(
        commands
            .iter()
            .any(|c| matches!(c.action, PreviewCommandAction::Select { .. }))
    );
    assert!(
        commands
            .iter()
            .any(|c| matches!(c.action, PreviewCommandAction::Highlight { .. }))
    );

    for request in &taken {
        provider
            .report_capability_result(
                CapabilityResult::ok(
                    &request.request_id,
                    json!(PreviewCommandOutcome::Accepted {
                        request_id: request.request_id.clone()
                    }),
                ),
                None,
            )
            .await
            .unwrap();
    }

    // Re-submitting an id is answered from the terminal cache, not as "still
    // in flight" — i.e. no waiter was leaked by the fire-and-forget enqueue.
    for request in &taken {
        let result = client.run_capability(request.clone()).await.unwrap();
        assert_eq!(
            result.status,
            CapabilityStatus::Ok,
            "no in-flight waiter for {}",
            request.request_id
        );
    }
}

#[tokio::test]
async fn query_and_cancel_capability_round_trip() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id) = open_project(&projects).await;
    let caller = Client::new(sock.clone());
    let provider = Client::new(sock.clone());
    let watcher = Client::new(sock.clone());

    let pending = request("q", project_id, now_ms() + 30_000);
    let args = pending.args.clone();
    let run = tokio::spawn({
        let caller = caller.clone();
        async move { caller.run_capability(pending).await }
    });

    let mut running = None;
    for _ in 0..600 {
        let result = watcher.query_capability(project_id, "q").await.unwrap();
        if result.status == CapabilityStatus::Running {
            running = Some(result);
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let running = running.expect("the request never became running");
    assert_eq!(
        running.value,
        Some(args.clone()),
        "a running answer carries the original args"
    );

    let cancelled = watcher.cancel_capability(project_id, "q").await.unwrap();
    assert_eq!(cancelled.status, CapabilityStatus::Failed);
    assert_eq!(
        cancelled.error.as_ref().unwrap().class,
        CapabilityErrorClass::Cancelled
    );
    assert_eq!(cancelled.value, Some(args.clone()));
    let run_result = run.await.unwrap().unwrap();
    assert_eq!(
        run_result.error.as_ref().unwrap().class,
        CapabilityErrorClass::Cancelled
    );

    // A completed request keeps its cached terminal result when cancelled.
    let done = request("done", project_id, now_ms() + 30_000);
    let run = tokio::spawn({
        let caller = caller.clone();
        async move { caller.run_capability(done).await }
    });
    let mut taken = Vec::new();
    for _ in 0..600 {
        taken = provider
            .take_pending_capabilities(project_id, None)
            .await
            .unwrap();
        if !taken.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(taken.len(), 1);
    provider
        .report_capability_result(CapabilityResult::ok("done", json!({"ok": true})), None)
        .await
        .unwrap();
    assert_eq!(run.await.unwrap().unwrap().status, CapabilityStatus::Ok);
    let again = watcher.cancel_capability(project_id, "done").await.unwrap();
    assert_eq!(again.status, CapabilityStatus::Ok);

    // Unknown ids are InvalidParams with the generic wording.
    let unknown = watcher
        .query_capability(project_id, "never-existed")
        .await
        .unwrap();
    assert_eq!(
        unknown.error.as_ref().unwrap().class,
        CapabilityErrorClass::InvalidParams
    );
    assert_eq!(
        unknown.error.as_ref().unwrap().message,
        "unknown capability request id"
    );
}

fn browser_request(
    id: &str,
    project_id: i64,
    action: dozer_core::browser_use::v2::ActionV2,
    deadline_ms: u64,
) -> dozer_core::browser_use::v2::BrowserRequestV2 {
    use dozer_core::browser_use::v2::{ProjectKey, RequestId, Scope, TargetRef};
    dozer_core::browser_use::v2::BrowserRequestV2 {
        schema_version: dozer_core::browser_use::v2::SCHEMA_VERSION,
        request_id: RequestId::new(id).unwrap(),
        scope: Scope::Project {
            project: ProjectKey::new(format!("p{project_id}")).unwrap(),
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

/// Task 4: a caller speaking the new generic request, served by a provider
/// that still polls the legacy `TakePendingBrowserV2` wire.
#[tokio::test]
async fn a_new_style_caller_is_served_by_a_legacy_browser_provider() {
    use dozer_core::browser_use::v2::{
        ActionV2, BrowserResultV2, OperationStateV2, RequestId, SCHEMA_VERSION,
    };

    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id) = open_project(&projects).await;
    let caller = Client::new(sock.clone());
    let provider = Client::new(sock.clone());

    let browser = browser_request(
        "observe-1",
        project_id,
        ActionV2::Observe {
            all_frames: true,
            include_shadow_dom: true,
            page: None,
            visible_only: None,
            max_elements: None,
            include_accessibility: None,
            max_text_chars: None,
        },
        now_ms() + 20_000,
    );
    let capability = dozer_core::browser_capability::to_capability_request(&browser, project_id);
    assert_eq!(capability.capability, "browser_observe");
    assert!(!capability.mutating);

    let run = tokio::spawn({
        let caller = caller.clone();
        async move { caller.run_capability(capability).await }
    });
    let mut taken = Vec::new();
    for _ in 0..600 {
        taken = provider
            .take_pending_browser_v2_as(project_id, Some("gui-test"))
            .await
            .unwrap();
        if !taken.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(taken.len(), 1, "the legacy provider received the request");
    assert_eq!(taken[0], browser);

    let completed = BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new("observe-1").unwrap(),
        operation_id: Some("observe-1".into()),
        status: OperationStateV2::Completed,
        target: browser.target.clone(),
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
    };
    provider
        .report_browser_v2_result_as(completed.clone(), Some("gui-test"))
        .await
        .unwrap();

    let result = run.await.unwrap().unwrap();
    assert_eq!(result.status, CapabilityStatus::Ok);
    assert_eq!(
        serde_json::from_value::<BrowserResultV2>(result.value.unwrap()).unwrap(),
        completed
    );
}

/// Keep taking browser requests and never reporting them, so the caller's own
/// deadline (not `reap_active`) classifies the expiry.
fn keep_taking_browser(sock: std::path::PathBuf, project_id: i64) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let client = Client::new(sock);
        loop {
            let _ = client
                .take_pending_browser_v2_as(project_id, Some("gui-test"))
                .await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
}

#[tokio::test]
async fn the_mutating_flag_follows_the_action() {
    use dozer_core::browser_use::v2::ActionV2;
    use serde_json::json;

    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id) = open_project(&projects).await;
    let caller = Client::new(sock.clone());

    let click: ActionV2 = serde_json::from_value(json!({
        "kind": "click",
        "target": { "frame": "main", "locator": { "kind": "css", "selector": "#a" } },
    }))
    .unwrap();
    let write = browser_request("write", project_id, click, now_ms() + 1_500);
    let write = dozer_core::browser_capability::to_capability_request(&write, project_id);
    assert!(write.mutating);
    let poller = keep_taking_browser(sock.clone(), project_id);
    let result = caller.run_capability(write).await.unwrap();
    poller.abort();
    assert_eq!(
        result.error.as_ref().expect("error").class,
        CapabilityErrorClass::UnknownAfterDispatch,
        "a dispatched write is unknown after its deadline"
    );

    let observe = browser_request(
        "read",
        project_id,
        ActionV2::Observe {
            all_frames: true,
            include_shadow_dom: true,
            page: None,
            visible_only: None,
            max_elements: None,
            include_accessibility: None,
            max_text_chars: None,
        },
        now_ms() + 1_500,
    );
    let read = dozer_core::browser_capability::to_capability_request(&observe, project_id);
    assert!(!read.mutating);
    let poller = keep_taking_browser(sock, project_id);
    let result = caller.run_capability(read).await.unwrap();
    poller.abort();
    assert_eq!(
        result.error.as_ref().expect("error").class,
        CapabilityErrorClass::Timeout,
        "a dispatched read is only expired"
    );
}

/// Review Focus 5: an MCP client that disconnects mid-request frees the serial
/// browser slot for the next one.
#[tokio::test]
async fn client_hangup_frees_the_browser_slot() {
    use dozer_core::browser_use::v2::ActionV2;

    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id) = open_project(&projects).await;
    let provider = Client::new(sock.clone());

    let first = browser_request("first", project_id, ActionV2::TabList, now_ms() + 30_000);
    let first = dozer_core::browser_capability::to_capability_request(&first, project_id);
    let run = tokio::spawn({
        let caller = Client::new(sock.clone());
        async move { caller.run_capability(first).await }
    });
    let mut taken = Vec::new();
    for _ in 0..600 {
        taken = provider
            .take_pending_browser_v2_as(project_id, Some("gui-test"))
            .await
            .unwrap();
        if !taken.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(taken.len(), 1);
    run.abort();
    let _ = run.await;

    let second = browser_request("second", project_id, ActionV2::TabList, now_ms() + 30_000);
    let second = dozer_core::browser_capability::to_capability_request(&second, project_id);
    let run = tokio::spawn({
        let caller = Client::new(sock.clone());
        async move { caller.run_capability(second).await }
    });
    let mut taken = Vec::new();
    for _ in 0..600 {
        taken = provider
            .take_pending_browser_v2_as(project_id, Some("gui-test"))
            .await
            .unwrap();
        if !taken.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(taken.len(), 1, "the slot was freed after the hangup");
    assert_eq!(String::from(taken[0].request_id.clone()), "second");
    provider
        .report_browser_v2_result_as(
            dozer_core::browser_use::v2::BrowserResultV2 {
                schema_version: dozer_core::browser_use::v2::SCHEMA_VERSION,
                request_id: dozer_core::browser_use::v2::RequestId::new("second").unwrap(),
                operation_id: Some("second".into()),
                status: dozer_core::browser_use::v2::OperationStateV2::Completed,
                target: taken[0].target.clone(),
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
            },
            Some("gui-test"),
        )
        .await
        .unwrap();
    assert_eq!(run.await.unwrap().unwrap().status, CapabilityStatus::Ok);
}

/// Waiting for the GUI must not occupy a daemon work permit (there are 16):
/// with more callers than that, the GUI's own polls and reports still have to
/// get in, or every caller is failed as if the provider were gone.
#[tokio::test(flavor = "multi_thread")]
async fn many_waiting_capability_calls_do_not_starve_the_daemon() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id) = open_project(&projects).await;
    let provider = Client::new(sock.clone());
    provider
        .take_pending_capabilities(project_id, None)
        .await
        .unwrap();

    let calls: Vec<_> = (0..24)
        .map(|i| {
            let caller = Client::new(sock.clone());
            let request = request(&format!("many-{i}"), project_id, now_ms() + 8_000);
            tokio::spawn(async move { caller.run_capability(request).await })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let pump = tokio::spawn(async move {
        loop {
            if let Ok(taken) = provider.take_pending_capabilities(project_id, None).await {
                for request in taken {
                    let _ = provider
                        .report_capability_result(
                            CapabilityResult::ok(&request.request_id, json!({})),
                            None,
                        )
                        .await;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });

    for call in calls {
        let result = call.await.unwrap().unwrap();
        assert_eq!(result.status, CapabilityStatus::Ok, "{:?}", result.error);
    }
    pump.abort();
}

/// The same for the legacy preview request, which waits on the same bus.
#[tokio::test(flavor = "multi_thread")]
async fn many_waiting_preview_commands_do_not_starve_the_daemon() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id) = open_project(&projects).await;
    let provider = Client::new(sock.clone());
    provider
        .take_pending_preview_commands(project_id)
        .await
        .unwrap();

    let calls: Vec<_> = (0..24)
        .map(|i| {
            let caller = Client::new(sock.clone());
            let command = preview_command(&format!("many-nav-{i}"), project_id);
            tokio::spawn(async move { caller.run_preview_command(command).await })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let pump = tokio::spawn(async move {
        loop {
            if let Ok(taken) = provider.take_pending_preview_commands(project_id).await {
                for command in taken {
                    let _ = provider
                        .report_preview_command_outcome(PreviewCommandOutcome::Accepted {
                            request_id: command.request_id,
                        })
                        .await;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });

    for call in calls {
        let outcome = call.await.unwrap().unwrap();
        assert!(
            matches!(outcome, PreviewCommandOutcome::Accepted { .. }),
            "{outcome:?}"
        );
    }
    pump.abort();
}
