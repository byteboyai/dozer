//! `preview_navigate` now goes through `RunCapability` (P3). Both a new-style
//! provider (take/report capability) and a legacy one (`PreviewBridge`'s
//! take/report preview commands) must serve it; nobody serving it keeps the
//! old `timeout` shape; a provider that vanishes must not have the command
//! replayed.

use dozer_client::{Client, NewSession};
use dozer_core::protocol::{CapabilityResult, PreviewCommandOutcome, PreviewCommandTarget};
use dozer_mcp::server::{DozerMcpServer, PreviewNavigateParams};
use rmcp::handler::server::wrapper::Parameters;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn temp_sock() -> std::path::PathBuf {
    std::path::PathBuf::from(format!("/tmp/dz-nav-{}.sock", uuid::Uuid::new_v4()))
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
    let db = std::path::PathBuf::from(format!("/tmp/dz-nav-{}.db", uuid::Uuid::new_v4()));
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
        agent_context: Arc::new(dozerd::agent_context::AgentContextStore::new(&db).unwrap()),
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

/// Start a project with one text file and a session bound to it.
async fn project_with_session(
    sock: &std::path::Path,
    projects: &Arc<dozerd::projects::ProjectStore>,
) -> (tempfile::TempDir, i64, String) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "line one\nline two\n").unwrap();
    let project = projects.open(dir.path().to_str().unwrap()).unwrap();
    let session = Client::new(sock.to_path_buf())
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
    (dir, project.id, session.id)
}

fn navigate_params() -> PreviewNavigateParams {
    PreviewNavigateParams {
        path: "a.txt".into(),
        line: 2,
        column: 1,
        end_line: None,
        end_column: None,
    }
}

#[tokio::test]
async fn preview_navigate_reaches_a_new_style_provider() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id, session_id) = project_with_session(&sock, &projects).await;
    let provider = Client::new(sock.clone());

    let asking = session_id.clone();
    let served = tokio::spawn(async move {
        for _ in 0..600 {
            let taken = provider
                .take_pending_capabilities(project_id, Some("gui-test"))
                .await
                .unwrap();
            if let Some(request) = taken.into_iter().next() {
                assert_eq!(request.session_id.as_deref(), Some(asking.as_str()));
                let command =
                    serde_json::from_value::<dozer_core::protocol::PreviewCommand>(request.args)
                        .unwrap();
                assert_eq!(
                    command.target,
                    PreviewCommandTarget::Path {
                        path: "a.txt".into()
                    }
                );
                provider
                    .report_capability_result(
                        CapabilityResult::ok(
                            &request.request_id,
                            json!(PreviewCommandOutcome::Accepted {
                                request_id: request.request_id.clone()
                            }),
                        ),
                        Some("gui-test"),
                    )
                    .await
                    .unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("no capability request was received");
    });

    let server = DozerMcpServer::new(Client::new(sock), session_id);
    let result = server
        .preview_navigate(Parameters(navigate_params()))
        .await
        .unwrap();
    served.await.unwrap();

    let value = result.structured_content.expect("structured content");
    assert_eq!(value["status"], "accepted");
    assert!(
        value["request_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("nav-")),
        "{value}"
    );
}

/// Review Focus 1: a legacy provider (old take/report, like Digger's
/// `PreviewBridge`) still serves the command end-to-end.
#[tokio::test]
async fn preview_navigate_reaches_a_legacy_provider() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id, session_id) = project_with_session(&sock, &projects).await;
    let provider = Client::new(sock.clone());

    let served = tokio::spawn(async move {
        for _ in 0..600 {
            let taken = provider
                .take_pending_preview_commands(project_id)
                .await
                .unwrap();
            if let Some(command) = taken.into_iter().next() {
                provider
                    .report_preview_command_outcome(PreviewCommandOutcome::Accepted {
                        request_id: command.request_id,
                    })
                    .await
                    .unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("no preview command was received");
    });

    let server = DozerMcpServer::new(Client::new(sock), session_id);
    let result = server
        .preview_navigate(Parameters(navigate_params()))
        .await
        .unwrap();
    served.await.unwrap();

    let value = result.structured_content.expect("structured content");
    assert_eq!(value["status"], "accepted");
    assert!(value["request_id"].is_string());
}

/// Review Focus 2: nobody polling → the old timeout shape, promptly.
#[tokio::test]
async fn preview_navigate_without_a_provider_returns_the_old_timeout_shape() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, _project_id, session_id) = project_with_session(&sock, &projects).await;

    let server = DozerMcpServer::new(Client::new(sock), session_id);
    let started = Instant::now();
    let result = server
        .preview_navigate(Parameters(navigate_params()))
        .await
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));

    let value = result.structured_content.expect("structured content");
    assert_eq!(value["status"], "timeout");
    assert!(value["request_id"].is_string());
}

/// Review Focus 4: a provider that takes the command and vanishes must not let
/// a later provider receive it again.
#[tokio::test]
async fn a_provider_that_vanishes_after_dispatch_does_not_get_replayed() {
    let (sock, _guard, projects) = start_daemon().await;
    let (_dir, project_id, session_id) = project_with_session(&sock, &projects).await;
    let vanishing = Client::new(sock.clone());

    let took_it = tokio::spawn(async move {
        for _ in 0..600 {
            let taken = vanishing
                .take_pending_capabilities(project_id, Some("gui-a"))
                .await
                .unwrap();
            if !taken.is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the request was never dispatched");
    });

    let server = DozerMcpServer::new(Client::new(sock.clone()), session_id);
    let result = server
        .preview_navigate(Parameters(navigate_params()))
        .await
        .unwrap();
    took_it.await.unwrap();
    let value = result.structured_content.expect("structured content");
    assert_eq!(value["status"], "timeout");

    // A different provider instance polls afterwards: nothing to replay.
    let other = Client::new(sock);
    let replayed = other
        .take_pending_capabilities(project_id, Some("gui-b"))
        .await
        .unwrap();
    assert!(replayed.is_empty(), "{replayed:?}");
}

/// The tool list and the `preview_navigate` schema did not change in P3.
#[test]
fn tools_list_is_unchanged() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/tools_list_golden.json")).unwrap();
    let expected = fixture
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "preview_navigate")
        .expect("preview_navigate in the golden list")
        .clone();
    let actual = DozerMcpServer::tool_router()
        .list_all()
        .into_iter()
        .find(|tool| tool.name.as_ref() == "preview_navigate")
        .expect("preview_navigate registered");
    let actual = serde_json::to_value(&actual).unwrap();
    assert_eq!(actual, expected);
}
