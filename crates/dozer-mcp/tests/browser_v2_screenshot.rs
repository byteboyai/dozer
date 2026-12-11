//! B07: screenshots over MCP.
//!
//! The test plays the GUI half of the v2 wire (`take_pending_browser_v2` /
//! `report_browser_v2_result`), so the whole MCP → daemon → artifact → image
//! content path is covered without CEF. What is *not* covered here is the
//! capture itself: producing real pixels needs the `cef-browser` build.

use base64::Engine as _;
use dozer_client::{Client, NewSession};
use dozer_core::browser_use::v2::{
    BrowserErrorV2, BrowserRequestV2, BrowserResultV2, CAPTURE_TIMEOUT_MS, CaptureFormatV2,
    CaptureKindV2, CaptureV2, ErrorClassV2, OperationStateV2, READ_TIMEOUT_MS, SCHEMA_VERSION,
    TabInfoV2, TargetRef, artifacts_root, screenshots_root,
};
use dozer_mcp::server::{BrowserV2ScreenshotParams, DozerMcpServer, read_capture_artifact};
use rmcp::handler::server::wrapper::Parameters;
use std::path::PathBuf;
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

/// `state_dir()` re-reads `DOZER_STATE_DIR` on every call, and the harness runs
/// each test on its own thread. Every test that points the tool at a temp
/// artifact root therefore holds this lock for its whole body — otherwise one
/// test's override would leak into another's artifact lookup and read the wrong
/// directory. The `read_capture_artifact` tests below take their root explicitly
/// and so stay out of this entirely.
static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct IsolatedState {
    root: PathBuf,
    _guard: tokio::sync::MutexGuard<'static, ()>,
}

impl IsolatedState {
    async fn new() -> Self {
        let guard = ENV_LOCK.lock().await;
        let root = std::env::temp_dir().join(format!("dz-mcp-shot-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(screenshots_root(&root)).unwrap();
        // SAFETY: the only reader of DOZER_STATE_DIR in this test binary is the
        // tool under test, and ENV_LOCK serialises every writer.
        unsafe { std::env::set_var("DOZER_STATE_DIR", &root) };
        Self {
            root,
            _guard: guard,
        }
    }

    fn screenshots(&self) -> PathBuf {
        screenshots_root(&self.root)
    }
}

impl Drop for IsolatedState {
    fn drop(&mut self) {
        // SAFETY: as above; the guard is still held while this runs.
        unsafe { std::env::remove_var("DOZER_STATE_DIR") };
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Stand-in image bytes. The MCP layer transports them opaquely — header parsing
/// happens in the GUI, which this test stands in for — so the payload only has
/// to be distinguishable, not a decodable image.
fn fake_png(tag: u8) -> Vec<u8> {
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    bytes.extend_from_slice(&[tag; 64]);
    bytes
}

async fn next_request(client: &Client, project_id: i64) -> BrowserRequestV2 {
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

fn capture_payload(artifact: &str, bytes: usize) -> CaptureV2 {
    CaptureV2 {
        kind: CaptureKindV2::Viewport,
        format: CaptureFormatV2::Png,
        mime: CaptureFormatV2::Png.mime().into(),
        bytes,
        width: Some(2560),
        height: Some(1600),
        artifact: artifact.into(),
        frame_id: Some("frame-main".into()),
        truncated: None,
    }
}

fn completed(request: &BrowserRequestV2, capture: CaptureV2) -> BrowserResultV2 {
    BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        operation_id: Some(request.request_id.clone().into()),
        status: OperationStateV2::Completed,
        target: request.target.clone(),
        document_id: Some("doc-77".into()),
        observation: None,
        capture: Some(capture),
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

fn explicit_target() -> TargetRef {
    TargetRef {
        target_id: "target-1".into(),
        generation: 4,
    }
}

async fn session_for(client: &Client) -> (i64, DozerMcpServer) {
    let project_dir = tempfile::tempdir().unwrap();
    let path = project_dir.path().to_str().unwrap().to_owned();
    let project = client.open_project(&path).await.unwrap().unwrap();
    let session = client
        .create(&NewSession {
            name: "capture test",
            command: "/bin/cat",
            args: &[],
            cwd: &path,
            cols: 80,
            rows: 24,
            project_id: project.id,
        })
        .await
        .unwrap();
    // The tempdir must outlive the project row it points at.
    project_dir.close().unwrap();
    let server = DozerMcpServer::new(client.clone(), session.id.clone());
    (project.id, server)
}

#[tokio::test]
async fn screenshot_returns_image_content_and_metadata_without_inlining_pixels() {
    let state = IsolatedState::new().await;
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server) = session_for(&client).await;

    let started = dozer_core::browser_use::now_ms();
    let tool = tokio::spawn(async move {
        server
            .browser_v2_screenshot(Parameters(BrowserV2ScreenshotParams {
                css: None,
                frame: None,
                target_id: Some("target-1".into()),
                generation: Some(4),
                capture: Some(CaptureKindV2::Viewport),
                format: None,
                quality: None,
                max_bytes: None,
            }))
            .await
            .unwrap()
    });

    let request = next_request(&client, project_id).await;
    assert_eq!(request.action.kind(), "screenshot");
    // `validate` refuses a Screenshot without a target ref; this is the
    // invariant that keeps a capture pinned to a known tab.
    assert_eq!(request.target, Some(explicit_target()));
    assert!(
        request.limits.is_none(),
        "no max_bytes means no limits on the wire"
    );
    let budget = request.deadline_ms.saturating_sub(started);
    // `started` is sampled a tick before the request is built, so allow a little
    // clock slack; what matters is that a viewport capture does not get the
    // full-page budget.
    assert!(
        (READ_TIMEOUT_MS..READ_TIMEOUT_MS + 1_000).contains(&budget),
        "viewport uses the read timeout, got {budget}ms"
    );

    let image = fake_png(0x41);
    let artifact = "screenshots/test-viewport.png";
    std::fs::write(state.screenshots().join("test-viewport.png"), &image).unwrap();
    client
        .report_browser_v2_result(completed(&request, capture_payload(artifact, image.len())))
        .await
        .unwrap();

    let out = tool.await.unwrap();
    assert_ne!(out.is_error, Some(true));
    assert_eq!(out.content.len(), 2);

    // content[0] must be the short summary, not the metadata JSON that
    // `CallToolResult::structured` seeds: some clients only read content[0].
    let summary = out.content[0].as_text().expect("text block").text.clone();
    assert!(summary.starts_with("Captured "), "{summary}");
    assert!(summary.contains("2560x1600"), "{summary}");
    assert!(summary.contains(artifact), "{summary}");
    assert!(!summary.starts_with('{'), "summary must not be a JSON blob");

    let image_block = out.content[1].as_image().expect("image block");
    assert_eq!(image_block.mime_type, "image/png");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(image_block.data.as_bytes())
        .unwrap();
    assert_eq!(
        decoded, image,
        "pixels must survive the round trip byte for byte"
    );

    let structured = out.structured_content.clone().unwrap();
    assert_eq!(
        structured["capture"]["artifact"],
        serde_json::json!(artifact)
    );
    assert_eq!(structured["capture"]["width"], serde_json::json!(2560));
    assert_eq!(structured["document_id"], serde_json::json!("doc-77"));
    assert_eq!(structured["status"], serde_json::json!("completed"));
    // The base64 belongs in the content block only, never in the metadata.
    assert!(!structured.to_string().contains(&image_block.data));
}

#[tokio::test]
async fn full_page_capture_gets_the_longer_deadline_and_clamped_budget() {
    let _state = IsolatedState::new().await;
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server) = session_for(&client).await;

    let started = dozer_core::browser_use::now_ms();
    let tool = tokio::spawn(async move {
        server
            .browser_v2_screenshot(Parameters(BrowserV2ScreenshotParams {
                css: None,
                frame: None,
                target_id: Some("target-1".into()),
                generation: Some(4),
                capture: Some(CaptureKindV2::FullPage),
                format: Some(CaptureFormatV2::Jpeg),
                quality: Some(60),
                // Above the product cap: clamped() must pull it back down.
                max_bytes: Some(usize::MAX),
            }))
            .await
            .unwrap()
    });

    let request = next_request(&client, project_id).await;
    let budget = request.deadline_ms.saturating_sub(started);
    assert!(
        (CAPTURE_TIMEOUT_MS..CAPTURE_TIMEOUT_MS + 1_000).contains(&budget),
        "full page gets the capture timeout, got {budget}ms"
    );
    let limits = request.limits.expect("max_bytes must set limits");
    assert_eq!(
        limits.screenshot_bytes,
        dozer_core::browser_use::v2::SCREENSHOT_BYTES
    );
    match &request.action {
        dozer_core::browser_use::v2::ActionV2::Screenshot {
            capture,
            format,
            quality,
            ..
        } => {
            assert_eq!(*capture, CaptureKindV2::FullPage);
            assert_eq!(*format, Some(CaptureFormatV2::Jpeg));
            assert_eq!(*quality, Some(60));
        }
        other => panic!("expected a screenshot action, got {other:?}"),
    }

    // Let the spawned tool finish instead of leaving it waiting on the daemon.
    let failure = BrowserResultV2::failure(
        &request,
        OperationStateV2::Failed,
        BrowserErrorV2::new(ErrorClassV2::PageNotReady, "still loading"),
    );
    client.report_browser_v2_result(failure).await.unwrap();
    let out = tool.await.unwrap();
    assert_eq!(out.is_error, Some(true));
}

#[tokio::test]
async fn over_budget_capture_is_a_tool_error_carrying_the_typed_reason() {
    let _state = IsolatedState::new().await;
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server) = session_for(&client).await;

    let tool = tokio::spawn(async move {
        server
            .browser_v2_screenshot(Parameters(BrowserV2ScreenshotParams {
                css: None,
                frame: None,
                target_id: Some("target-1".into()),
                generation: Some(4),
                capture: Some(CaptureKindV2::FullPage),
                format: None,
                quality: None,
                max_bytes: Some(1024),
            }))
            .await
            .unwrap()
    });

    let request = next_request(&client, project_id).await;
    assert_eq!(
        request.limits.expect("limits").screenshot_bytes,
        1024,
        "a budget under the cap passes through untouched"
    );
    // The producer's own constructor, so this test asserts on the error the GUI
    // actually sends rather than on a copy of its wording.
    let error = dozer_core::browser_use::capture::over_budget_error(4096, 1024);
    let failure = BrowserResultV2::failure(&request, OperationStateV2::Failed, error);
    client.report_browser_v2_result(failure).await.unwrap();

    let out = tool.await.unwrap();
    // A tool-level browser failure stays a successful MCP call so the agent can
    // read the typed error and change a parameter; it is not a -32603.
    assert_eq!(out.is_error, Some(true));
    assert!(out.content.iter().all(|block| block.as_image().is_none()));
    let structured = out.structured_content.unwrap();
    assert_eq!(
        structured["error"]["class"],
        serde_json::json!("unsupported_capability")
    );
    assert_eq!(
        structured["error"]["detail"]["limit_bytes"],
        serde_json::json!(1024)
    );
    assert!(structured.get("capture").is_none());
}

#[tokio::test]
async fn a_swept_artifact_is_reported_as_recapturable() {
    let _state = IsolatedState::new().await;
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server) = session_for(&client).await;

    let tool = tokio::spawn(async move {
        server
            .browser_v2_screenshot(Parameters(BrowserV2ScreenshotParams {
                css: None,
                frame: None,
                target_id: Some("target-1".into()),
                generation: Some(4),
                capture: None,
                format: None,
                quality: None,
                max_bytes: None,
            }))
            .await
    });

    let request = next_request(&client, project_id).await;
    // Nothing is ever written at this id, standing in for a retention sweep that
    // ran between the capture and the read.
    client
        .report_browser_v2_result(completed(
            &request,
            capture_payload("screenshots/already-swept.png", 128),
        ))
        .await
        .unwrap();

    let error = tool.await.unwrap().unwrap_err();
    assert!(
        error.message.contains("no longer available"),
        "{}",
        error.message
    );
    assert!(error.message.contains("capture again"), "{}", error.message);
}

#[tokio::test]
async fn omitting_the_target_falls_back_to_the_active_tab() {
    let state = IsolatedState::new().await;
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server) = session_for(&client).await;

    let tool = tokio::spawn(async move {
        server
            .browser_v2_screenshot(Parameters(BrowserV2ScreenshotParams {
                css: None,
                frame: None,
                target_id: None,
                generation: None,
                capture: None,
                format: None,
                quality: None,
                max_bytes: None,
            }))
            .await
            .unwrap()
    });

    // First the TabList that resolves a target, then the screenshot itself.
    let listing = next_request(&client, project_id).await;
    assert_eq!(listing.action.kind(), "tab_list");
    let tabs = BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: listing.request_id.clone(),
        operation_id: Some(listing.request_id.clone().into()),
        status: OperationStateV2::Completed,
        target: None,
        document_id: None,
        observation: None,
        capture: None,
        tabs: Some(vec![
            TabInfoV2 {
                tab_id: "tab-0".into(),
                target: TargetRef {
                    target_id: "target-0".into(),
                    generation: 1,
                },
                url: "about:blank".into(),
                title: "background".into(),
                active: false,
                state: "idle".into(),
                opener: None,
            },
            TabInfoV2 {
                tab_id: "tab-1".into(),
                target: TargetRef {
                    target_id: "target-active".into(),
                    generation: 9,
                },
                url: "https://example.test/".into(),
                title: "active".into(),
                active: true,
                state: "idle".into(),
                opener: None,
            },
        ]),
        dialogs: None,
        popups: None,
        diagnostics: None,
        downloads: None,
        frames: None,
        error: None,
        finished_at_ms: Some(dozer_core::browser_use::now_ms()),
    };
    client.report_browser_v2_result(tabs).await.unwrap();

    let request = next_request(&client, project_id).await;
    assert_eq!(request.action.kind(), "screenshot");
    assert_eq!(
        request.target,
        Some(TargetRef {
            target_id: "target-active".into(),
            generation: 9,
        }),
        "the active tab is chosen, not the first one"
    );

    let image = fake_png(0x42);
    std::fs::write(state.screenshots().join("tab.png"), &image).unwrap();
    client
        .report_browser_v2_result(completed(
            &request,
            capture_payload("screenshots/tab.png", image.len()),
        ))
        .await
        .unwrap();

    let out = tool.await.unwrap();
    assert_ne!(out.is_error, Some(true));
    let image_block = out.content[1].as_image().expect("image block");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(image_block.data.as_bytes())
            .unwrap(),
        image
    );
}

#[tokio::test]
async fn quality_without_jpeg_is_rejected_before_anything_is_dispatched() {
    let _state = IsolatedState::new().await;
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server) = session_for(&client).await;

    let error = server
        .browser_v2_screenshot(Parameters(BrowserV2ScreenshotParams {
            css: None,
            frame: None,
            target_id: Some("target-1".into()),
            generation: Some(4),
            capture: Some(CaptureKindV2::Viewport),
            format: Some(CaptureFormatV2::Png),
            quality: Some(50),
            max_bytes: None,
        }))
        .await
        .unwrap_err();
    assert!(
        error.message.contains("jpeg"),
        "an agent asking for PNG@50 has the wrong model and should be told: {}",
        error.message
    );
    // Nothing reached the daemon, so there is no orphaned in-flight request.
    assert!(
        client
            .take_pending_browser_v2(project_id)
            .await
            .unwrap()
            .is_empty()
    );
}

#[test]
fn read_capture_artifact_returns_the_bytes_it_was_told_to_expect() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("screenshots")).unwrap();
    let bytes = fake_png(0x43);
    std::fs::write(tmp.path().join("screenshots/ok.png"), &bytes).unwrap();

    let got = read_capture_artifact(tmp.path(), "screenshots/ok.png", bytes.len()).unwrap();
    assert_eq!(got, bytes);
    // The reported length is the budget, so an exact match still passes.
    assert!(read_capture_artifact(tmp.path(), "screenshots/ok.png", bytes.len() - 1).is_err());
}

#[test]
fn read_capture_artifact_refuses_to_leave_the_artifact_root() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("screenshots")).unwrap();
    let bytes = fake_png(0x44);
    std::fs::write(tmp.path().join("escape.png"), &bytes).unwrap();

    for id in [
        "/etc/passwd",
        "../escape.png",
        "screenshots/../../escape.png",
        "",
    ] {
        let error = read_capture_artifact(tmp.path(), id, 4096).unwrap_err();
        assert!(
            error
                .message
                .contains("Rejected capture artifact reference"),
            "{id} -> {}",
            error.message
        );
    }
}

#[cfg(unix)]
#[test]
fn read_capture_artifact_refuses_a_symlinked_artifact() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("screenshots")).unwrap();
    let bytes = fake_png(0x45);
    std::fs::write(tmp.path().join("real.png"), &bytes).unwrap();
    std::os::unix::fs::symlink(
        tmp.path().join("real.png"),
        tmp.path().join("screenshots/link.png"),
    )
    .unwrap();

    let error = read_capture_artifact(tmp.path(), "screenshots/link.png", 4096).unwrap_err();
    assert!(
        error
            .message
            .contains("Rejected capture artifact reference"),
        "{}",
        error.message
    );
}

#[test]
fn read_capture_artifact_reports_a_missing_file_as_recapturable() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("screenshots")).unwrap();
    let error = read_capture_artifact(tmp.path(), "screenshots/gone.png", 4096).unwrap_err();
    assert!(
        error.message.contains("no longer available"),
        "{}",
        error.message
    );
    assert!(error.message.contains("capture again"), "{}", error.message);
}

#[test]
fn read_capture_artifact_rejects_a_non_regular_file() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("screenshots")).unwrap();
    let error = read_capture_artifact(tmp.path(), "screenshots", 4096).unwrap_err();
    assert!(
        error
            .message
            .contains("Rejected capture artifact reference"),
        "{}",
        error.message
    );
}

#[test]
fn the_artifact_root_is_derived_locally_not_taken_from_the_wire() {
    // The tool builds its root from the product state dir and hands the sandboxed
    // reader a *relative* id, so these two must agree on the layout.
    let state = std::path::Path::new("/tmp/dz-mcp-layout");
    assert_eq!(
        screenshots_root(state),
        artifacts_root(state).join("screenshots")
    );
    let id = dozer_core::browser_use::capture::artifact_id("shot.png");
    assert_eq!(id, "screenshots/shot.png");
    assert!(!id.starts_with('/'));
    assert!(screenshots_root(state).starts_with(artifacts_root(state)));
}
