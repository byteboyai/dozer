//! The observation is what an agent reads: its MCP defaults must be the cheap
//! ones, and a trimmed list must still say it was trimmed.
//!
//! The test plays the GUI half of the v2 wire (`take_pending_browser_v2` /
//! `report_browser_v2_result`), so MCP → daemon → result is covered without CEF.

use dozer_client::{Client, NewSession};
use dozer_core::browser_use::v2::{
    ActionV2, BrowserResultV2, OperationStateV2, SCHEMA_VERSION, TargetRef,
};
use dozer_mcp::server::{
    BrowserV2ObserveParams, DozerMcpServer, OBSERVE_INCLUDE_ACCESSIBILITY, OBSERVE_MAX_ELEMENTS,
    OBSERVE_MAX_TEXT_CHARS, OBSERVE_VISIBLE_ONLY,
};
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
            name: "observe test",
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

/// A page big enough to have been the complaint: 160 elements, 150 visible,
/// every name long enough to matter.
fn page_payload() -> String {
    let elements: Vec<serde_json::Value> = (0..160)
        .map(|n| {
            serde_json::json!({
                "node_id": format!("n{n}"),
                "frame_id": "main",
                "role": "button",
                "name": format!("应收账款项下的操作按钮 {n}"),
                "tag": "button",
                "visible": n % 16 != 0,
                "enabled": true,
                "editable": false,
            })
        })
        .collect();
    serde_json::json!({
        "url": "https://example.test/ratings",
        "title": "评级系统",
        "ready_state": "complete",
        "viewport": {"width": 1200, "height": 800, "scroll_x": 0, "scroll_y": 0},
        "frames": [{"frame_id": "main", "url": "https://example.test/ratings",
                    "is_main": true, "cross_origin": false, "oopif": false, "status": "loaded"}],
        "text": "页面正文",
        "text_total": 4,
        "elements": elements,
        "elements_total": 160,
    })
    .to_string()
}

fn observation_for(request: &dozer_core::browser_use::v2::BrowserRequestV2) -> BrowserResultV2 {
    use dozer_core::browser_use::observe::{
        ObservationSeed, ObservePolicy, decode_observation_with,
    };
    use dozer_core::browser_use::v2::{LimitsV2, TargetRef};
    // The host builds the policy from the request the same way.
    let policy = ObservePolicy::from_action(&request.action);
    let seed = ObservationSeed::new(
        TargetRef {
            target_id: "target-1".into(),
            generation: 4,
        },
        "doc-1",
        "snap-1",
        false,
    )
    .unwrap();
    let observation =
        decode_observation_with(&page_payload(), &seed, LimitsV2::default(), policy).unwrap();
    BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        operation_id: Some(request.request_id.clone().into()),
        status: OperationStateV2::Completed,
        target: request.target.clone(),
        document_id: Some("doc-1".into()),
        observation: Some(observation),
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

#[tokio::test]
async fn observe_defaults_visible_capped_and_without_ax_tree() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server) = session_for(&client).await;

    let tool = tokio::spawn(async move {
        server
            .browser_v2_observe(Parameters(BrowserV2ObserveParams {
                target_id: Some("target-1".into()),
                generation: Some(4),
                visible_only: None,
                max_elements: None,
                include_accessibility: None,
                max_text_chars: None,
            }))
            .await
            .unwrap()
    });

    let request = next_request(&client, project_id).await;
    let ActionV2::Observe {
        visible_only,
        max_elements,
        include_accessibility,
        max_text_chars,
        ..
    } = &request.action
    else {
        panic!("expected an observe action");
    };
    assert_eq!(*visible_only, Some(OBSERVE_VISIBLE_ONLY));
    assert_eq!(*max_text_chars, Some(OBSERVE_MAX_TEXT_CHARS));
    assert_eq!(OBSERVE_MAX_TEXT_CHARS, 8_000);
    assert_eq!(*max_elements, Some(OBSERVE_MAX_ELEMENTS));
    assert_eq!(*include_accessibility, Some(OBSERVE_INCLUDE_ACCESSIBILITY));

    let result = observation_for(&request);
    let observation = result.observation.as_ref().unwrap();
    assert_eq!(observation.elements.len(), OBSERVE_MAX_ELEMENTS as usize);
    assert!(observation.elements.iter().all(|element| element.visible));
    let truncated = observation
        .truncated
        .iter()
        .find(|record| record.kind == "elements")
        .expect("a trimmed list must say so");
    assert_eq!(truncated.total, 160);
    assert_eq!(truncated.returned, OBSERVE_MAX_ELEMENTS as usize);

    let wire = serde_json::to_string(&result).unwrap();
    // 120 elements with full refs and CJK names is ~32 KB: the wire keeps a
    // full ref per element, so the cap is the knob that sets the size.
    assert!(
        wire.len() < 40 * 1024,
        "an observation an agent reads must stay bounded, got {} bytes",
        wire.len()
    );
    let smaller = dozer_core::browser_use::observe::decode_observation_with(
        &page_payload(),
        &dozer_core::browser_use::observe::ObservationSeed::new(
            TargetRef {
                target_id: "target-1".into(),
                generation: 4,
            },
            "doc-1",
            "snap-1",
            false,
        )
        .unwrap(),
        dozer_core::browser_use::v2::LimitsV2::default(),
        dozer_core::browser_use::observe::ObservePolicy {
            visible_only: true,
            max_elements: Some(50),
            max_text_chars: Some(OBSERVE_MAX_TEXT_CHARS),
        },
    )
    .unwrap();
    assert!(
        serde_json::to_string(&smaller).unwrap().len() < 20 * 1024,
        "max_elements=50 is the documented way under 20 KB"
    );

    client.report_browser_v2_result(result).await.unwrap();
    let out = tool.await.unwrap();
    assert_ne!(out.is_error, Some(true));
    let structured = out.structured_content.unwrap();
    assert_eq!(
        structured["observation"]["truncated"][0]["kind"],
        serde_json::json!("elements")
    );
    assert!(structured["observation"].get("accessibility").is_none());
}

#[tokio::test]
async fn explicit_observe_filters_reach_the_wire() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server) = session_for(&client).await;

    let tool = tokio::spawn(async move {
        server
            .browser_v2_observe(Parameters(BrowserV2ObserveParams {
                target_id: Some("target-1".into()),
                generation: Some(4),
                visible_only: Some(false),
                max_elements: Some(40),
                include_accessibility: Some(true),
                max_text_chars: Some(500),
            }))
            .await
            .unwrap()
    });

    let request = next_request(&client, project_id).await;
    let ActionV2::Observe {
        visible_only,
        max_elements,
        include_accessibility,
        max_text_chars,
        ..
    } = &request.action
    else {
        panic!("expected an observe action");
    };
    assert_eq!(*max_text_chars, Some(500));
    assert_eq!(*visible_only, Some(false));
    assert_eq!(*max_elements, Some(40));
    assert_eq!(*include_accessibility, Some(true));

    client
        .report_browser_v2_result(BrowserResultV2::failure(
            &request,
            OperationStateV2::Failed,
            dozer_core::browser_use::v2::BrowserErrorV2::new(
                dozer_core::browser_use::v2::ErrorClassV2::PageNotReady,
                "still loading",
            ),
        ))
        .await
        .unwrap();
    let _ = tool.await.unwrap();
}

#[test]
fn observe_schema_exposes_the_filters() {
    let tool = DozerMcpServer::tool_router()
        .list_all()
        .into_iter()
        .find(|tool| tool.name == "browser_v2_observe")
        .unwrap();
    let schema = serde_json::to_string(&tool.input_schema).unwrap();
    for field in [
        "visible_only",
        "max_elements",
        "include_accessibility",
        "max_text_chars",
    ] {
        assert!(schema.contains(field), "schema is missing {field}");
    }
    // The old bare params struct must not sneak back in.
    assert!(
        serde_json::from_value::<BrowserV2ObserveParams>(serde_json::json!({"nope": 1})).is_err()
    );
    let request_target = TargetRef {
        target_id: "target-1".into(),
        generation: 4,
    };
    assert_eq!(request_target.generation, 4);
}
