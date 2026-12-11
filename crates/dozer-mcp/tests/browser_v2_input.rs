//! v2 click/fill locator mapping over MCP → daemon.
//!
//! The test plays the GUI half of the v2 wire, so it covers the MCP parameter
//! shape and the request that reaches the GUI. It does not exercise the engine
//! input itself: that needs a real CEF fixture.
//!
//! The important contract here is that an element ref is self-describing. An
//! agent copies `elements[].element` from `browser_v2_observe` and must not be
//! silently retargeted to whichever tab happens to be active.

use dozer_client::{Client, NewSession};
use dozer_core::browser_use::v2::{
    ActionV2, BrowserRequestV2, BrowserResultV2, ElementRefV2, LocatorV2, OperationStateV2,
    SCHEMA_VERSION, TargetRef,
};
use dozer_mcp::server::{
    BrowserV2CheckParams, BrowserV2ClickParams, BrowserV2DiagnosticsParams, BrowserV2DragParams,
    BrowserV2FillParams, BrowserV2HoverParams, BrowserV2ObserveParams, BrowserV2PressKeyParams,
    BrowserV2ScreenshotParams, BrowserV2ScrollParams, BrowserV2SelectParams, BrowserV2TargetParams,
    BrowserV2TypeParams, BrowserV2UploadParams, BrowserV2WaitParams, DozerMcpServer,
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

fn completed(request: &BrowserRequestV2) -> BrowserResultV2 {
    BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        operation_id: Some(request.request_id.clone().into()),
        status: OperationStateV2::Completed,
        target: request.target.clone(),
        document_id: Some("doc-77".into()),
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

async fn session_for(client: &Client) -> (i64, DozerMcpServer, tempfile::TempDir) {
    let project_dir = tempfile::tempdir().unwrap();
    let path = project_dir.path().to_str().unwrap().to_owned();
    let project = client.open_project(&path).await.unwrap().unwrap();
    let session = client
        .create(&NewSession {
            name: "locator test",
            command: "/bin/cat",
            args: &[],
            cwd: &path,
            cols: 80,
            rows: 24,
            project_id: project.id,
        })
        .await
        .unwrap();
    let server = DozerMcpServer::new(client.clone(), session.id.clone());
    // Keep the directory alive: upload validation canonicalizes real files.
    (project.id, server, project_dir)
}

fn click_params() -> BrowserV2ClickParams {
    BrowserV2ClickParams {
        css: None,
        element: None,
        role: None,
        name: None,
        label: None,
        locator_text: None,
        exact: false,
        click_count: None,
        button: None,
        modifiers: None,
        frame: None,
        target_id: None,
        generation: None,
    }
}

fn fill_params(text: &str) -> BrowserV2FillParams {
    BrowserV2FillParams {
        css: None,
        element: None,
        role: None,
        name: None,
        label: None,
        locator_text: None,
        exact: false,
        text: text.into(),
        frame: None,
        target_id: None,
        generation: None,
    }
}

fn hover_params() -> BrowserV2HoverParams {
    BrowserV2HoverParams {
        css: None,
        element: None,
        role: None,
        name: None,
        label: None,
        locator_text: None,
        exact: false,
        frame: None,
        target_id: None,
        generation: None,
    }
}

fn type_params(text: &str) -> BrowserV2TypeParams {
    BrowserV2TypeParams {
        css: None,
        element: None,
        role: None,
        name: None,
        label: None,
        locator_text: None,
        exact: false,
        text: text.into(),
        submit: false,
        frame: None,
        target_id: None,
        generation: None,
    }
}

fn press_key_params(keys: &str) -> BrowserV2PressKeyParams {
    BrowserV2PressKeyParams {
        keys: keys.into(),
        css: None,
        element: None,
        role: None,
        name: None,
        label: None,
        locator_text: None,
        exact: false,
        frame: None,
        target_id: None,
        generation: None,
    }
}

fn check_params(checked: bool) -> BrowserV2CheckParams {
    BrowserV2CheckParams {
        css: None,
        element: None,
        role: None,
        name: None,
        label: None,
        locator_text: None,
        exact: false,
        checked,
        frame: None,
        target_id: None,
        generation: None,
    }
}

fn select_params(values: &[&str]) -> BrowserV2SelectParams {
    BrowserV2SelectParams {
        css: None,
        element: None,
        role: None,
        name: None,
        label: None,
        locator_text: None,
        exact: false,
        values: values.iter().map(|value| (*value).into()).collect(),
        frame: None,
        target_id: None,
        generation: None,
    }
}

fn scroll_params(x: i32, y: i32) -> BrowserV2ScrollParams {
    BrowserV2ScrollParams {
        css: None,
        element: None,
        role: None,
        name: None,
        label: None,
        locator_text: None,
        exact: false,
        x,
        y,
        frame: None,
        target_id: None,
        generation: None,
    }
}

fn explicit_target() -> (Option<String>, Option<u64>) {
    (Some("target-1".into()), Some(4))
}

fn element_ref() -> ElementRefV2 {
    ElementRefV2 {
        target: TargetRef {
            target_id: "target-9".into(),
            generation: 3,
        },
        frame_id: "main".into(),
        document_id: "doc-9".into(),
        snapshot_id: "snap-9".into(),
        node_id: "node-7".into(),
    }
}

#[tokio::test]
async fn element_ref_supplies_its_own_target_and_is_main_frame_only() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;

    let element = element_ref();
    let expected_target = element.target.clone();
    let mut params = click_params();
    params.element = Some(element.clone());
    let tool =
        tokio::spawn(async move { server.browser_v2_click(Parameters(params)).await.unwrap() });

    let request = next_request(&client, project_id).await;
    assert_eq!(request.target, Some(expected_target));
    let ActionV2::Click {
        target,
        click_count,
        ..
    } = &request.action
    else {
        panic!("expected a click request, got {:?}", request.action);
    };
    assert_eq!(*click_count, 1);
    assert_eq!(target.frame, "main");
    assert_eq!(target.locator, LocatorV2::ElementRef { element });

    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap();
}

#[tokio::test]
async fn role_name_label_and_text_map_to_v2_locators() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;
    let (target_id, generation) = explicit_target();

    // role + name + exact, inside an explicit frame.
    let mut click = click_params();
    click.role = Some("button".into());
    click.name = Some("Save".into());
    click.exact = true;
    click.frame = Some("frame-2".into());
    click.target_id = target_id.clone();
    click.generation = generation;
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_click(Parameters(click)).await });
    let request = next_request(&client, project_id).await;
    let ActionV2::Click { target, .. } = &request.action else {
        panic!("expected a click request, got {:?}", request.action);
    };
    assert_eq!(target.frame, "frame-2");
    assert_eq!(
        target.locator,
        LocatorV2::RoleName {
            role: "button".into(),
            name: Some("Save".into()),
            exact: true,
        }
    );
    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();

    // label locator for a fill.
    let mut fill = fill_params("agent@example.com");
    fill.label = Some("Email".into());
    fill.target_id = target_id.clone();
    fill.generation = generation;
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_fill(Parameters(fill)).await });
    let request = next_request(&client, project_id).await;
    let ActionV2::Fill { target, text, .. } = &request.action else {
        panic!("expected a fill request, got {:?}", request.action);
    };
    assert_eq!(
        target.locator,
        LocatorV2::Label {
            text: "Email".into(),
            exact: false,
        }
    );
    assert_eq!(text, "agent@example.com");
    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();

    // visible-text locator; the fill value stays in `text`.
    let mut fill = fill_params("hello");
    fill.locator_text = Some("Message".into());
    fill.target_id = target_id;
    fill.generation = generation;
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_fill(Parameters(fill)).await });
    let request = next_request(&client, project_id).await;
    let ActionV2::Fill { target, text, .. } = &request.action else {
        panic!("expected a fill request, got {:?}", request.action);
    };
    assert_eq!(
        target.locator,
        LocatorV2::Text {
            text: "Message".into(),
            exact: false,
        }
    );
    assert_eq!(text, "hello");
    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();
}

#[tokio::test]
async fn mixed_or_incomplete_locators_are_rejected_before_dispatch() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;

    let mut both = click_params();
    both.css = Some("#a".into());
    both.role = Some("button".into());
    let error = server
        .browser_v2_click(Parameters(both))
        .await
        .expect_err("css + role must be rejected");
    assert!(error.message.contains("exactly one locator"), "{error:?}");

    let error = server
        .browser_v2_fill(Parameters(fill_params("x")))
        .await
        .expect_err("a fill without a locator must be rejected");
    assert!(error.message.contains("exactly one locator"), "{error:?}");

    let mut name_only = click_params();
    name_only.name = Some("Save".into());
    let error = server
        .browser_v2_click(Parameters(name_only))
        .await
        .expect_err("name without role must be rejected");
    assert!(error.message.contains("name requires role"), "{error:?}");

    // A ref plus a half-supplied target would otherwise silently retarget it.
    let mut partial = click_params();
    partial.element = Some(element_ref());
    partial.target_id = Some("target-1".into());
    let error = server
        .browser_v2_click(Parameters(partial))
        .await
        .expect_err("a ref with only target_id must be rejected");
    assert!(
        error.message.contains("both target_id and generation"),
        "{error:?}"
    );

    // A non-ref locator with half a target would otherwise fall back to the
    // active tab; reject it instead of acting on a possibly different page.
    let mut partial_target = click_params();
    partial_target.role = Some("button".into());
    partial_target.target_id = Some("target-1".into());
    let error = server
        .browser_v2_click(Parameters(partial_target))
        .await
        .expect_err("a non-ref locator with only target_id must be rejected");
    assert!(
        error.message.contains("both target_id and generation"),
        "{error:?}"
    );

    // A mismatched target pair must not act on the ref's element.
    let mut mismatched = click_params();
    mismatched.element = Some(element_ref());
    mismatched.target_id = Some("target-1".into());
    mismatched.generation = Some(4);
    let error = server
        .browser_v2_click(Parameters(mismatched))
        .await
        .expect_err("a ref must not be silently retargeted");
    assert!(error.message.contains("element belongs to"), "{error:?}");

    // A ref names its own frame; a conflicting `frame` must not retarget it.
    let mut iframe = click_params();
    iframe.element = Some(ElementRefV2 {
        frame_id: "frame-2".into(),
        ..element_ref()
    });
    iframe.frame = Some("main".into());
    let error = server
        .browser_v2_click(Parameters(iframe))
        .await
        .expect_err("a ref in one frame must not be redirected to another");
    assert!(
        error.message.contains("belongs to frame frame-2"),
        "{error:?}"
    );

    // None of the rejections may leave a command queued for the GUI.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let pending = client.take_pending_browser_v2(project_id).await.unwrap();
    assert!(pending.is_empty(), "rejected inputs dispatched {pending:?}");
}

#[tokio::test]
async fn blank_locator_fields_are_rejected_before_dispatch() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;

    let mut css = click_params();
    css.css = Some("   ".into());
    let error = server
        .browser_v2_click(Parameters(css))
        .await
        .expect_err("blank css must be rejected");
    assert!(error.message.contains("css must not be empty"), "{error:?}");

    let mut role = click_params();
    role.role = Some("\t".into());
    let error = server
        .browser_v2_click(Parameters(role))
        .await
        .expect_err("blank role must be rejected");
    assert!(
        error.message.contains("role must not be empty"),
        "{error:?}"
    );

    let mut label = click_params();
    label.label = Some("".into());
    let error = server
        .browser_v2_click(Parameters(label))
        .await
        .expect_err("blank label must be rejected");
    assert!(
        error.message.contains("label must not be empty"),
        "{error:?}"
    );

    let mut text = click_params();
    text.locator_text = Some(" \n".into());
    let error = server
        .browser_v2_click(Parameters(text))
        .await
        .expect_err("blank locator_text must be rejected");
    assert!(
        error.message.contains("locator_text must not be empty"),
        "{error:?}"
    );

    let mut name = click_params();
    name.role = Some("button".into());
    name.name = Some("".into());
    let error = server
        .browser_v2_click(Parameters(name))
        .await
        .expect_err("blank name must be rejected");
    assert!(
        error.message.contains("name must not be empty"),
        "{error:?}"
    );

    tokio::time::sleep(Duration::from_millis(50)).await;
    let pending = client.take_pending_browser_v2(project_id).await.unwrap();
    assert!(pending.is_empty(), "blank locators dispatched {pending:?}");
}

#[tokio::test]
async fn css_maps_alone_and_exact_is_rejected_for_css_and_element() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;
    let (target_id, generation) = explicit_target();

    let mut css = click_params();
    css.css = Some("#save".into());
    css.target_id = target_id;
    css.generation = generation;
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_click(Parameters(css)).await });
    let request = next_request(&client, project_id).await;
    let ActionV2::Click { target, .. } = &request.action else {
        panic!("expected a click request, got {:?}", request.action);
    };
    assert_eq!(
        target.locator,
        LocatorV2::Css {
            selector: "#save".into()
        },
        "a lone css selector must still map to LocatorV2::Css"
    );
    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();

    let mut exact_css = click_params();
    exact_css.css = Some("#save".into());
    exact_css.exact = true;
    let error = server
        .browser_v2_click(Parameters(exact_css))
        .await
        .expect_err("exact with css must be rejected, not ignored");
    assert!(error.message.contains("exact only applies"), "{error:?}");

    let mut exact_element = click_params();
    exact_element.element = Some(element_ref());
    exact_element.exact = true;
    let error = server
        .browser_v2_click(Parameters(exact_element))
        .await
        .expect_err("exact with element must be rejected, not ignored");
    assert!(error.message.contains("exact only applies"), "{error:?}");

    tokio::time::sleep(Duration::from_millis(50)).await;
    let pending = client.take_pending_browser_v2(project_id).await.unwrap();
    assert!(
        pending.is_empty(),
        "rejected exact usage dispatched {pending:?}"
    );
}

#[tokio::test]
async fn every_v2_tool_rejects_half_a_target_pair() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, project_dir) = session_for(&client).await;
    let upload = project_dir.path().join("upload.txt");
    std::fs::write(&upload, b"x").unwrap();
    let upload = upload.to_string_lossy().into_owned();
    const EXPECTED: &str = "pass both target_id and generation, or neither";

    let error = server
        .browser_v2_observe(Parameters(BrowserV2ObserveParams {
            target_id: Some("target-1".into()),
            generation: None,
            visible_only: None,
            max_elements: None,
            include_accessibility: None,
            max_text_chars: None,
        }))
        .await
        .expect_err("observe must reject a half target pair");
    assert_eq!(error.message.as_ref(), EXPECTED);

    let error = server
        .browser_v2_screenshot(Parameters(BrowserV2ScreenshotParams {
            target_id: None,
            generation: Some(4),
            capture: None,
            css: None,
            frame: None,
            format: None,
            quality: None,
            max_bytes: None,
        }))
        .await
        .expect_err("screenshot must reject a half target pair");
    assert_eq!(error.message.as_ref(), EXPECTED);

    let error = server
        .browser_v2_diagnostics(Parameters(BrowserV2DiagnosticsParams {
            target_id: Some("target-1".into()),
            generation: None,
            kind: None,
            page: None,
            since_ms: None,
            until_ms: None,
        }))
        .await
        .expect_err("diagnostics must reject a half target pair");
    assert_eq!(error.message.as_ref(), EXPECTED);

    let error = server
        .browser_v2_frames(Parameters(BrowserV2TargetParams {
            target_id: None,
            generation: Some(4),
        }))
        .await
        .expect_err("frames must reject a half target pair");
    assert_eq!(error.message.as_ref(), EXPECTED);

    let error = server
        .browser_v2_upload(Parameters(BrowserV2UploadParams {
            css: "#file".into(),
            files: vec![upload],
            target_id: Some("target-1".into()),
            generation: None,
        }))
        .await
        .expect_err("upload must reject a half target pair");
    assert_eq!(error.message.as_ref(), EXPECTED);

    let mut click = click_params();
    click.role = Some("button".into());
    click.target_id = Some("target-1".into());
    let error = server
        .browser_v2_click(Parameters(click))
        .await
        .expect_err("click must reject a half target pair");
    assert_eq!(error.message.as_ref(), EXPECTED);

    let mut fill = fill_params("x");
    fill.role = Some("textbox".into());
    fill.generation = Some(4);
    let error = server
        .browser_v2_fill(Parameters(fill))
        .await
        .expect_err("fill must reject a half target pair");
    assert_eq!(error.message.as_ref(), EXPECTED);

    let mut hover = hover_params();
    hover.role = Some("button".into());
    hover.target_id = Some("target-1".into());
    let error = server
        .browser_v2_hover(Parameters(hover))
        .await
        .expect_err("hover must reject a half target pair");
    assert_eq!(error.message.as_ref(), EXPECTED);

    let mut type_ = type_params("x");
    type_.role = Some("textbox".into());
    type_.generation = Some(4);
    let error = server
        .browser_v2_type(Parameters(type_))
        .await
        .expect_err("type must reject a half target pair");
    assert_eq!(error.message.as_ref(), EXPECTED);

    let mut press = press_key_params("Enter");
    press.target_id = Some("target-1".into());
    let error = server
        .browser_v2_press_key(Parameters(press))
        .await
        .expect_err("press_key must reject a half target pair");
    assert_eq!(error.message.as_ref(), EXPECTED);

    let mut check = check_params(true);
    check.role = Some("checkbox".into());
    check.generation = Some(4);
    let error = server
        .browser_v2_check(Parameters(check))
        .await
        .expect_err("check must reject a half target pair");
    assert_eq!(error.message.as_ref(), EXPECTED);

    let mut select = select_params(&["a"]);
    select.role = Some("combobox".into());
    select.target_id = Some("target-1".into());
    let error = server
        .browser_v2_select(Parameters(select))
        .await
        .expect_err("select must reject a half target pair");
    assert_eq!(error.message.as_ref(), EXPECTED);

    let mut scroll = scroll_params(0, 600);
    scroll.target_id = Some("target-1".into());
    let error = server
        .browser_v2_scroll(Parameters(scroll))
        .await
        .expect_err("scroll must reject a half target pair");
    assert_eq!(error.message.as_ref(), EXPECTED);

    tokio::time::sleep(Duration::from_millis(50)).await;
    let pending = client.take_pending_browser_v2(project_id).await.unwrap();
    assert!(
        pending.is_empty(),
        "half target pairs dispatched {pending:?}"
    );
}

#[tokio::test]
async fn click_count_and_button_reach_the_wire() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;
    let (target_id, generation) = explicit_target();

    let mut click = click_params();
    click.css = Some("#save".into());
    click.target_id = target_id;
    click.generation = generation;
    click.click_count = Some(2);
    click.button = Some("right".into());
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_click(Parameters(click)).await });
    let request = next_request(&client, project_id).await;
    let ActionV2::Click {
        click_count,
        button,
        ..
    } = &request.action
    else {
        panic!("expected a click request, got {:?}", request.action);
    };
    assert_eq!(*click_count, 2);
    assert_eq!(button.as_deref(), Some("right"));

    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();

    let mut too_many = click_params();
    too_many.css = Some("#save".into());
    too_many.click_count = Some(4);
    let error = server
        .browser_v2_click(Parameters(too_many))
        .await
        .expect_err("click_count 4 must be rejected before dispatch");
    assert!(error.message.contains("click_count"), "{error:?}");

    let mut bad_button = click_params();
    bad_button.css = Some("#save".into());
    bad_button.button = Some("wheel".into());
    let error = server
        .browser_v2_click(Parameters(bad_button))
        .await
        .expect_err("an unknown button must be rejected before dispatch");
    assert!(error.message.contains("button must be"), "{error:?}");

    tokio::time::sleep(Duration::from_millis(50)).await;
    let pending = client.take_pending_browser_v2(project_id).await.unwrap();
    assert!(pending.is_empty(), "rejected clicks dispatched {pending:?}");
}

#[tokio::test]
async fn hover_type_check_select_and_located_scroll_reach_the_wire() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;
    let (target_id, generation) = explicit_target();
    let expected_target = TargetRef {
        target_id: target_id.clone().unwrap(),
        generation: generation.unwrap(),
    };

    let mut hover = hover_params();
    hover.css = Some("#card".into());
    hover.target_id = target_id.clone();
    hover.generation = generation;
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_hover(Parameters(hover)).await });
    let request = next_request(&client, project_id).await;
    assert_eq!(request.target, Some(expected_target.clone()));
    let ActionV2::Hover { target } = &request.action else {
        panic!("expected a hover request, got {:?}", request.action);
    };
    assert_eq!(
        target.locator,
        LocatorV2::Css {
            selector: "#card".into()
        }
    );
    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();

    let mut type_ = type_params(" agent");
    type_.css = Some("#name".into());
    type_.submit = true;
    type_.target_id = target_id.clone();
    type_.generation = generation;
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_type(Parameters(type_)).await });
    let request = next_request(&client, project_id).await;
    let ActionV2::Type {
        text,
        submit,
        target,
    } = &request.action
    else {
        panic!("expected a type request, got {:?}", request.action);
    };
    assert_eq!(text, " agent");
    assert!(*submit);
    assert_eq!(
        target.locator,
        LocatorV2::Css {
            selector: "#name".into()
        }
    );
    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();

    let mut check = check_params(true);
    check.css = Some("#agree".into());
    check.target_id = target_id.clone();
    check.generation = generation;
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_check(Parameters(check)).await });
    let request = next_request(&client, project_id).await;
    let ActionV2::Check { checked, target } = &request.action else {
        panic!("expected a check request, got {:?}", request.action);
    };
    assert!(*checked);
    assert_eq!(
        target.locator,
        LocatorV2::Css {
            selector: "#agree".into()
        }
    );
    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();

    let mut select = select_params(&["green"]);
    select.css = Some("#color".into());
    select.target_id = target_id.clone();
    select.generation = generation;
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_select(Parameters(select)).await });
    let request = next_request(&client, project_id).await;
    let ActionV2::SelectOption { values, target } = &request.action else {
        panic!("expected a select request, got {:?}", request.action);
    };
    assert_eq!(values, &vec!["green".to_string()]);
    assert_eq!(
        target.locator,
        LocatorV2::Css {
            selector: "#color".into()
        }
    );
    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();

    let mut scroll = scroll_params(0, 600);
    scroll.css = Some("#list".into());
    scroll.target_id = target_id;
    scroll.generation = generation;
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_scroll(Parameters(scroll)).await });
    let request = next_request(&client, project_id).await;
    let ActionV2::Scroll { x, y, target } = &request.action else {
        panic!("expected a scroll request, got {:?}", request.action);
    };
    assert_eq!((*x, *y), (0, 600));
    let target = target.as_ref().expect("a located scroll keeps its target");
    assert_eq!(
        target.locator,
        LocatorV2::Css {
            selector: "#list".into()
        }
    );
    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();
}

#[tokio::test]
async fn press_key_and_page_scroll_can_omit_the_locator() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;
    let (target_id, generation) = explicit_target();
    let expected_target = TargetRef {
        target_id: target_id.clone().unwrap(),
        generation: generation.unwrap(),
    };

    let mut press = press_key_params("Meta+A");
    press.target_id = target_id.clone();
    press.generation = generation;
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_press_key(Parameters(press)).await });
    let request = next_request(&client, project_id).await;
    assert_eq!(request.target, Some(expected_target.clone()));
    let ActionV2::PressKey { keys, target } = &request.action else {
        panic!("expected a press_key request, got {:?}", request.action);
    };
    assert_eq!(keys, "Meta+A");
    assert!(target.is_none(), "a page-level press must omit the locator");
    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();

    let mut scroll = scroll_params(0, 600);
    scroll.target_id = target_id;
    scroll.generation = generation;
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_scroll(Parameters(scroll)).await });
    let request = next_request(&client, project_id).await;
    let ActionV2::Scroll { x, y, target } = &request.action else {
        panic!("expected a scroll request, got {:?}", request.action);
    };
    assert_eq!((*x, *y), (0, 600));
    assert!(target.is_none(), "a page-level scroll has no locator");
    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();

    tokio::time::sleep(Duration::from_millis(50)).await;
    let pending = client.take_pending_browser_v2(project_id).await.unwrap();
    assert!(pending.is_empty(), "page-level writes disappeared");
}

#[tokio::test]
async fn optional_inputs_reject_incomplete_shapes_before_dispatch() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;

    let error = server
        .browser_v2_press_key(Parameters(press_key_params("   ")))
        .await
        .expect_err("blank keys must be rejected");
    assert!(
        error.message.contains("keys must not be empty"),
        "{error:?}"
    );

    let mut framed = scroll_params(0, 600);
    framed.frame = Some("frame-2".into());
    let error = server
        .browser_v2_scroll(Parameters(framed))
        .await
        .expect_err("frame without a locator must be rejected");
    assert!(
        error.message.contains("frame requires a locator"),
        "{error:?}"
    );

    let error = server
        .browser_v2_scroll(Parameters(scroll_params(0, 0)))
        .await
        .expect_err("a zero scroll must be rejected");
    assert!(error.message.contains("non-zero"), "{error:?}");

    let error = server
        .browser_v2_select(Parameters(select_params(&[])))
        .await
        .expect_err("an empty select must be rejected");
    assert!(error.message.contains("values must contain"), "{error:?}");

    let mut name_only = press_key_params("Enter");
    name_only.name = Some("Save".into());
    let error = server
        .browser_v2_press_key(Parameters(name_only))
        .await
        .expect_err("name alone must be rejected");
    assert!(error.message.contains("name requires role"), "{error:?}");

    tokio::time::sleep(Duration::from_millis(50)).await;
    let pending = client.take_pending_browser_v2(project_id).await.unwrap();
    assert!(pending.is_empty(), "rejected inputs dispatched {pending:?}");
}

fn wait_params(condition: &str) -> BrowserV2WaitParams {
    BrowserV2WaitParams {
        condition: condition.into(),
        css: None,
        element: None,
        role: None,
        name: None,
        label: None,
        locator_text: None,
        exact: false,
        text: None,
        pattern: None,
        state: None,
        timeout_ms: None,
        frame: None,
        target_id: Some("target-1".into()),
        generation: Some(4),
    }
}

fn drag_params() -> BrowserV2DragParams {
    BrowserV2DragParams {
        from_css: None,
        from_element: None,
        from_role: None,
        from_name: None,
        from_label: None,
        from_locator_text: None,
        from_exact: false,
        to_css: None,
        to_element: None,
        to_role: None,
        to_name: None,
        to_label: None,
        to_locator_text: None,
        to_exact: false,
        frame: None,
        target_id: Some("target-1".into()),
        generation: Some(4),
    }
}

async fn assert_nothing_dispatched(client: &Client, project_id: i64) {
    tokio::time::sleep(Duration::from_millis(50)).await;
    let pending = client.take_pending_browser_v2(project_id).await.unwrap();
    assert!(pending.is_empty(), "a rejected call dispatched {pending:?}");
}

#[tokio::test]
async fn wait_maps_each_condition_to_actionv2() {
    use dozer_core::browser_use::v2::WaitConditionV2;
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;

    let mut visible = wait_params("element_visible");
    visible.css = Some("#late".into());
    visible.timeout_ms = Some(3000);
    let mut hidden = wait_params("element_hidden");
    hidden.role = Some("dialog".into());
    hidden.name = Some("Busy".into());
    let mut contains = wait_params("text_contains");
    contains.label = Some("Status".into());
    contains.text = Some("done".into());
    contains.frame = Some("frame-2".into());
    let mut url = wait_params("url_matches");
    url.pattern = Some("*/done".into());
    let mut ready = wait_params("document_ready");
    ready.state = Some("complete".into());

    let cases = vec![visible, hidden, contains, url, ready];
    for params in cases {
        let handle = server.clone();
        let tool = tokio::spawn(async move { handle.browser_v2_wait(Parameters(params)).await });
        let request = next_request(&client, project_id).await;
        assert_eq!(
            request.target,
            Some(TargetRef {
                target_id: "target-1".into(),
                generation: 4
            })
        );
        let ActionV2::Wait {
            condition,
            timeout_ms,
        } = &request.action
        else {
            panic!("expected a wait request, got {:?}", request.action);
        };
        match condition {
            WaitConditionV2::ElementVisible { target } => {
                assert_eq!(target.frame, "main");
                assert_eq!(
                    target.locator,
                    LocatorV2::Css {
                        selector: "#late".into()
                    }
                );
                assert_eq!(*timeout_ms, Some(3000));
                // The request outlives the condition so `timeout` is reported by
                // the GUI, not by the daemon's expiry path.
                assert!(request.deadline_ms > dozer_core::browser_use::now_ms() + 3000);
            }
            WaitConditionV2::ElementHidden { target } => {
                assert_eq!(
                    target.locator,
                    LocatorV2::RoleName {
                        role: "dialog".into(),
                        name: Some("Busy".into()),
                        exact: false
                    }
                );
                assert_eq!(*timeout_ms, Some(10_000));
            }
            WaitConditionV2::TextContains { target, text } => {
                assert_eq!(target.frame, "frame-2");
                assert_eq!(text, "done");
                assert_eq!(
                    target.locator,
                    LocatorV2::Label {
                        text: "Status".into(),
                        exact: false
                    }
                );
            }
            WaitConditionV2::UrlMatches { pattern } => assert_eq!(pattern, "*/done"),
            WaitConditionV2::DocumentReady { state } => assert_eq!(state, "complete"),
        }
        client
            .report_browser_v2_result(completed(&request))
            .await
            .unwrap();
        tool.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn wait_rejects_missing_condition_fields() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;

    let mut cases: Vec<(BrowserV2WaitParams, &str)> = Vec::new();
    let mut p = wait_params("text_contains");
    p.css = Some("#x".into());
    cases.push((p, "text_contains needs text"));
    cases.push((wait_params("url_matches"), "url_matches needs pattern"));
    let mut p = wait_params("document_ready");
    p.state = Some("loaded".into());
    cases.push((p, "document_ready needs state"));
    cases.push((wait_params("document_ready"), "document_ready needs state"));
    cases.push((wait_params("element_visible"), "needs a locator"));
    cases.push((wait_params("element_hidden"), "needs a locator"));
    cases.push((wait_params("sleep"), "unknown condition"));
    let mut p = wait_params("element_visible");
    p.element = Some(element_ref());
    cases.push((p, "not an element ref"));
    let mut p = wait_params("url_matches");
    p.pattern = Some("x".into());
    p.css = Some("#x".into());
    cases.push((p, "only apply to element_visible"));
    let mut p = wait_params("element_visible");
    p.css = Some("#x".into());
    p.timeout_ms = Some(0);
    cases.push((p, "timeout_ms must be between"));
    let mut p = wait_params("element_visible");
    p.css = Some("#x".into());
    p.timeout_ms = Some(60_001);
    cases.push((p, "timeout_ms must be between"));
    let mut p = wait_params("element_visible");
    p.css = Some("#x".into());
    p.text = Some("stray".into());
    cases.push((p, "text only applies"));

    for (params, expected) in cases {
        let condition = params.condition.clone();
        let error = server
            .browser_v2_wait(Parameters(params))
            .await
            .expect_err("an incomplete wait must be rejected before dispatch");
        assert!(
            error.message.contains(expected),
            "{condition}: expected {expected:?}, got {error:?}"
        );
    }
    assert_nothing_dispatched(&client, project_id).await;
}

#[tokio::test]
async fn wait_rejects_half_target_pair() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;
    let mut p = wait_params("url_matches");
    p.pattern = Some("x".into());
    p.generation = None;
    let error = server
        .browser_v2_wait(Parameters(p))
        .await
        .expect_err("half pair");
    assert_eq!(
        error.message.as_ref(),
        "pass both target_id and generation, or neither"
    );
    let mut p = wait_params("element_visible");
    p.css = Some("#x".into());
    p.target_id = None;
    let error = server
        .browser_v2_wait(Parameters(p))
        .await
        .expect_err("half pair");
    assert_eq!(
        error.message.as_ref(),
        "pass both target_id and generation, or neither"
    );
    assert_nothing_dispatched(&client, project_id).await;
}

#[tokio::test]
async fn drag_maps_from_and_to_locators() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;

    let mut p = drag_params();
    p.from_css = Some("#card".into());
    p.to_role = Some("listitem".into());
    p.to_name = Some("Done".into());
    p.frame = Some("frame-3".into());
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_drag(Parameters(p)).await });
    let request = next_request(&client, project_id).await;
    let ActionV2::Drag { from, to } = &request.action else {
        panic!("expected a drag request, got {:?}", request.action);
    };
    assert_eq!(from.frame, "frame-3");
    assert_eq!(to.frame, "frame-3");
    assert_eq!(
        from.locator,
        LocatorV2::Css {
            selector: "#card".into()
        }
    );
    assert_eq!(
        to.locator,
        LocatorV2::RoleName {
            role: "listitem".into(),
            name: Some("Done".into()),
            exact: false
        }
    );
    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();
}

#[tokio::test]
async fn drag_rejects_missing_from_or_to() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;

    let mut p = drag_params();
    p.to_css = Some("#to".into());
    let error = server
        .browser_v2_drag(Parameters(p))
        .await
        .expect_err("a drag without a source");
    assert!(error.message.starts_with("from:"), "{error:?}");

    let mut p = drag_params();
    p.from_css = Some("#from".into());
    let error = server
        .browser_v2_drag(Parameters(p))
        .await
        .expect_err("a drag without a destination");
    assert!(error.message.starts_with("to:"), "{error:?}");

    let mut p = drag_params();
    p.from_css = Some("#from".into());
    p.from_label = Some("also".into());
    p.to_css = Some("#to".into());
    let error = server
        .browser_v2_drag(Parameters(p))
        .await
        .expect_err("two source locators");
    assert!(error.message.starts_with("from:"), "{error:?}");
    assert_nothing_dispatched(&client, project_id).await;
}

#[tokio::test]
async fn drag_rejects_mixed_frames() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;

    // A main-frame element ref on one end cannot be combined with a frame-scoped
    // other end: the ends must share target and frame.
    let mut p = drag_params();
    p.target_id = None;
    p.generation = None;
    p.from_element = Some(element_ref());
    p.to_css = Some("#to".into());
    p.frame = Some("frame-1".into());
    let error = server
        .browser_v2_drag(Parameters(p))
        .await
        .expect_err("a main-frame ref with a frame-scoped end");
    assert!(error.message.contains("frame"), "{error:?}");

    // Two refs from different targets are a retarget, not a drag.
    let mut other = element_ref();
    other.target.target_id = "target-2".into();
    let mut p = drag_params();
    p.target_id = None;
    p.generation = None;
    p.from_element = Some(element_ref());
    p.to_element = Some(other);
    let error = server
        .browser_v2_drag(Parameters(p))
        .await
        .expect_err("refs from two targets");
    assert!(error.message.contains("element belongs to"), "{error:?}");
    assert_nothing_dispatched(&client, project_id).await;
}

#[tokio::test]
async fn click_modifiers_reach_the_wire_and_unknown_ones_are_rejected() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;
    let (target_id, generation) = explicit_target();

    let mut click = click_params();
    click.css = Some("#row".into());
    click.target_id = target_id.clone();
    click.generation = generation;
    click.modifiers = Some(vec!["shift".into(), "meta".into()]);
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_click(Parameters(click)).await });
    let request = next_request(&client, project_id).await;
    let ActionV2::Click { modifiers, .. } = &request.action else {
        panic!("expected a click request, got {:?}", request.action);
    };
    assert_eq!(modifiers, &vec!["shift".to_owned(), "meta".to_owned()]);
    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();

    // No modifiers: the wire carries none (the field is skipped when empty).
    let mut plain = click_params();
    plain.css = Some("#row".into());
    plain.target_id = target_id.clone();
    plain.generation = generation;
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_click(Parameters(plain)).await });
    let request = next_request(&client, project_id).await;
    let ActionV2::Click { modifiers, .. } = &request.action else {
        panic!("expected a click request, got {:?}", request.action);
    };
    assert!(modifiers.is_empty());
    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();
}

#[tokio::test]
async fn click_rejects_unknown_modifier() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;
    let (target_id, generation) = explicit_target();

    let mut click = click_params();
    click.css = Some("#row".into());
    click.target_id = target_id;
    click.generation = generation;
    click.modifiers = Some(vec!["shift".into(), "hyper".into()]);
    let error = server
        .browser_v2_click(Parameters(click))
        .await
        .expect_err("an unknown modifier must be rejected before dispatch");
    assert_eq!(error.code, rmcp::model::ErrorCode::INVALID_PARAMS);
    assert!(error.message.contains("hyper"), "{error:?}");
    assert_nothing_dispatched(&client, project_id).await;
}

#[tokio::test]
async fn a_frame_ref_carries_its_own_frame_and_target_to_the_wire() {
    let (sock, _guard) = start_daemon().await;
    let client = Client::new(sock);
    let (project_id, server, _project_dir) = session_for(&client).await;

    let element = ElementRefV2 {
        frame_id: "frame-1-1".into(),
        document_id: "doc-9:frame-1-1:123.5:http://h/f2.html".into(),
        ..element_ref()
    };
    let expected_target = element.target.clone();

    // Click, with the matching frame passed explicitly or omitted.
    for explicit_frame in [None, Some("frame-1-1".to_owned())] {
        let mut params = click_params();
        params.element = Some(element.clone());
        params.frame = explicit_frame;
        let handle = server.clone();
        let tool = tokio::spawn(async move { handle.browser_v2_click(Parameters(params)).await });
        let request = next_request(&client, project_id).await;
        assert_eq!(request.target, Some(expected_target.clone()));
        let ActionV2::Click { target, .. } = &request.action else {
            panic!("expected a click request, got {:?}", request.action);
        };
        assert_eq!(target.frame, "frame-1-1");
        assert_eq!(
            target.locator,
            LocatorV2::ElementRef {
                element: element.clone()
            }
        );
        client
            .report_browser_v2_result(completed(&request))
            .await
            .unwrap();
        tool.await.unwrap().unwrap();
    }

    // Fill takes the same path.
    let mut fill = fill_params("hello");
    fill.element = Some(element.clone());
    let handle = server.clone();
    let tool = tokio::spawn(async move { handle.browser_v2_fill(Parameters(fill)).await });
    let request = next_request(&client, project_id).await;
    let ActionV2::Fill { target, .. } = &request.action else {
        panic!("expected a fill request, got {:?}", request.action);
    };
    assert_eq!(target.frame, "frame-1-1");
    client
        .report_browser_v2_result(completed(&request))
        .await
        .unwrap();
    tool.await.unwrap().unwrap();
}
