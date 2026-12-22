//! GUI side of the generic capability bus (spec 2026-12-11 §5, P3/P4).
//!
//! The daemon routes requests here; this module owns the handler table and the
//! dispatch of polled requests. `plan` is the pure routing decision (testable
//! without an `App`); [`App::capability_requests_fetched`] executes it.
//!
//! `HANDLED` and `ANSWERED_BY_BUS` together must cover exactly the
//! `ExecLocation::Gui` declarations in `dozer_mcp::registry::DECLS` — a new Gui
//! capability that is neither handled nor explicitly answered by the bus fails
//! the consistency test instead of silently timing out at runtime.
//!
//! Browser actions are handed back to the existing `BrowserV2RequestsFetched`
//! path: the CEF/native layer lives on `Runner`, not on `App`, and that path
//! already owns `browser_native.run_v2` and the navigation mirroring.

use crate::app::{App, MaximizedPane, Message, PanelKind, WorkspaceSlot, loaded_workspace_mut};
use dozer_core::browser_use::v2::BrowserRequestV2;
use dozer_core::protocol::{
    CapabilityErrorClass, CapabilityRequest, CapabilityResult, PreviewCommand,
    PreviewCommandOutcome,
};
use serde_json::json;

dozer_core::scope!(LOG, module, "preview");

/// GUI capabilities this build executes.
pub const HANDLED: &[&str] = &[
    "preview_navigate",
    "git_log_selection",
    // Every browser action, including the two without an MCP tool
    // (`browser_stop` / `browser_clear_scope_storage`) that only ride the
    // legacy wire. `handled_covers_every_browser_action` keeps this in sync
    // with `BROWSER_CAPABILITY_NAMES`.
    "browser_targets",
    "browser_tab_new",
    "browser_tab_activate",
    "browser_tab_close",
    "browser_back",
    "browser_forward",
    "browser_reload",
    "browser_stop",
    "browser_observe",
    "browser_frames",
    "browser_click",
    "browser_hover",
    "browser_drag",
    "browser_fill",
    "browser_type",
    "browser_press_key",
    "browser_check",
    "browser_select",
    "browser_scroll",
    "browser_wait",
    "browser_screenshot",
    "browser_dialogs",
    "browser_dialog",
    "browser_upload",
    "browser_downloads",
    "browser_cancel_download",
    "browser_diagnostics",
    "browser_navigate",
    "browser_clear_scope_storage",
];

/// Declared as `Gui` (L3, same group and `tools/list` as the rest) but answered
/// by the daemon bus itself: they are query/cancel over in-flight requests, not
/// GUI work.
pub const ANSWERED_BY_BUS: &[&str] = &["browser_operation", "browser_cancel"];

/// What the GUI should do with one polled request.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Plan {
    /// Execute a preview command on the project's workspace.
    Preview(PreviewCommand),
    /// Answer which commit the Git Log panel has selected for this project.
    GitLogSelection,
    /// Hand a browser request to the native browser layer (needs `Runner`).
    /// Boxed: the request is the largest thing this short-lived enum carries.
    Browser(Box<BrowserRequestV2>),
    /// Report this value as a successful result (the project is known but not
    /// loaded, e.g. a `Stub` tab).
    ReportOk(serde_json::Value),
    /// Report a typed failure.
    Fail(CapabilityErrorClass, String),
}

/// Pure routing: capability name + project load state → what to do.
///
/// Unknown capabilities are reported, never silently dropped: a caller waiting
/// on them must learn that this build cannot serve them.
pub(crate) fn plan(request: &CapabilityRequest, project_loaded: bool) -> Plan {
    if ANSWERED_BY_BUS.contains(&request.capability.as_str()) {
        // The daemon answers these before any GUI sees them; reaching here
        // means a misrouted request — say so instead of executing anything.
        return Plan::Fail(
            CapabilityErrorClass::Internal,
            format!(
                "capability {} is answered by the daemon bus, not by the GUI",
                request.capability
            ),
        );
    }
    if !HANDLED.contains(&request.capability.as_str()) {
        return Plan::Fail(
            CapabilityErrorClass::Internal,
            format!("unsupported capability: {}", request.capability),
        );
    }
    match request.capability.as_str() {
        "preview_navigate" => {
            let command = match serde_json::from_value::<PreviewCommand>(request.args.clone()) {
                Ok(command) => command,
                Err(error) => {
                    return Plan::Fail(
                        CapabilityErrorClass::InvalidParams,
                        format!("预览命令参数无法解析: {error}"),
                    );
                }
            };
            if project_loaded {
                Plan::Preview(command)
            } else {
                Plan::ReportOk(json!(PreviewCommandOutcome::NotFound {
                    request_id: command.request_id,
                    detail: "项目尚未载入".into(),
                }))
            }
        }
        "git_log_selection" => {
            if project_loaded {
                Plan::GitLogSelection
            } else {
                Plan::ReportOk(json!(dozer_git_log::Selection {
                    selected: None,
                    selected_file: None,
                    reason: Some("项目尚未载入".into()),
                }))
            }
        }
        // Browser state is independent of the project's `Workspace`: a
        // `Stub` tab still has its engine/browser panel state, so no
        // `project_loaded` gate here.
        _ => match dozer_core::browser_capability::request_from_args(&request.args) {
            Ok(browser) => Plan::Browser(Box::new(browser)),
            Err(error) => Plan::Fail(
                CapabilityErrorClass::InvalidParams,
                format!("浏览器请求参数无法解析: {error}"),
            ),
        },
    }
}

/// Whether the Git Log panel is on screen: shown on a side that is neither
/// collapsed nor covered by the other side being maximized, and the user is not
/// on the Home page. `App::git_log_panel_active` is not enough here — it stays
/// true for a collapsed side, and reporting that selection would tell the agent
/// the user is looking at a commit they cannot see.
fn git_log_on_screen(
    on_home: bool,
    left: (PanelKind, bool),
    right: (PanelKind, bool),
    maximized: Option<MaximizedPane>,
) -> bool {
    let shows = |(view, collapsed): (PanelKind, bool)| view == PanelKind::GitLog && !collapsed;
    let visible = match maximized {
        Some(MaximizedPane::Left) => shows(left),
        Some(MaximizedPane::Right) => shows(right),
        None => shows(left) || shows(right),
    };
    !on_home && visible
}

/// The capability result a GUI reports for a finished browser request.
///
/// One helper for the synchronous path and the asynchronous CEF path, so an
/// async action (screenshot, download) can never be reported on the old wire.
pub(crate) fn browser_result_report(
    result: &dozer_core::browser_use::v2::BrowserResultV2,
) -> CapabilityResult {
    CapabilityResult::ok(
        String::from(result.request_id.clone()),
        serde_json::to_value(result).unwrap_or(serde_json::Value::Null),
    )
}

impl App {
    /// Execute the capability requests polled for one open project and report
    /// each terminal result to dozerd.
    pub(crate) fn capability_requests_fetched(
        &mut self,
        project_id: i64,
        requests: Vec<CapabilityRequest>,
    ) {
        let io = self.shell_io();
        let mut browser_requests = Vec::new();
        for request in requests {
            let loaded = matches!(
                self.projects.get(&project_id),
                Some(WorkspaceSlot::Loaded(_))
            );
            let result = match plan(&request, loaded) {
                Plan::Preview(command) => {
                    let outcome = loaded_workspace_mut(&mut self.projects, project_id)
                        .map(|ws| ws.apply_preview_command(&command, &io));
                    let outcome = outcome.unwrap_or_else(|| PreviewCommandOutcome::NotFound {
                        request_id: command.request_id.clone(),
                        detail: "项目尚未载入".into(),
                    });
                    CapabilityResult::ok(&request.request_id, json!(outcome))
                }
                Plan::GitLogSelection => {
                    let project = loaded_workspace_mut(&mut self.projects, project_id)
                        .and_then(|ws| ws.active_project_path());
                    let on_screen = git_log_on_screen(
                        self.is_home(),
                        (self.left_view, self.left_collapsed),
                        (self.right_view, self.right_collapsed),
                        self.maximized,
                    );
                    let selection = match project {
                        Some(project) => self.git_log.selection(&project, on_screen),
                        None => dozer_git_log::Selection {
                            selected: None,
                            selected_file: None,
                            reason: Some("项目尚未载入".into()),
                        },
                    };
                    CapabilityResult::ok(&request.request_id, json!(selection))
                }
                Plan::Browser(browser) => {
                    browser_requests.push(*browser);
                    continue;
                }
                Plan::ReportOk(value) => CapabilityResult::ok(&request.request_id, value),
                Plan::Fail(class, message) => {
                    CapabilityResult::failed(&request.request_id, class, message)
                }
            };
            let client = io.client.clone();
            io.handle.spawn(async move {
                if let Err(error) = client
                    .report_capability_result(result, Some(crate::workspace::gui_instance_id()))
                    .await
                {
                    dozer_core::log_warn!(LOG, %error, "回报能力结果失败");
                }
            });
        }
        if !browser_requests.is_empty() {
            // The native browser layer is owned by `Runner`; route through the
            // existing message so `browser_native.run_v2` and the navigation
            // mirroring stay in one place.
            let _ = io.proxy.send_event(Message::BrowserV2RequestsFetched(
                project_id,
                browser_requests,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dozer_core::protocol::{CapabilityConcurrency, PreviewCommandAction, PreviewCommandTarget};

    fn preview_request(id: &str) -> CapabilityRequest {
        CapabilityRequest {
            request_id: id.into(),
            project_id: 1,
            capability: "preview_navigate".into(),
            args: json!({
                "request_id": id,
                "project_id": 1,
                "target": {"by": "path", "path": "a.rs"},
                "action": {"kind": "reveal", "line": 1, "column": 1},
            }),
            deadline_ms: 10_000,
            concurrency: CapabilityConcurrency::Parallel,
            mutating: false,
            actor: None,
        }
    }

    fn browser_request(id: &str) -> CapabilityRequest {
        let request = dozer_core::browser_use::v2::BrowserRequestV2 {
            schema_version: dozer_core::browser_use::v2::SCHEMA_VERSION,
            request_id: dozer_core::browser_use::v2::RequestId::new(id).unwrap(),
            scope: dozer_core::browser_use::v2::Scope::Project {
                project: dozer_core::browser_use::v2::ProjectKey::new("p1").unwrap(),
            },
            target: Some(dozer_core::browser_use::v2::TargetRef {
                target_id: "target-1".into(),
                generation: 1,
            }),
            action: dozer_core::browser_use::v2::ActionV2::TabList,
            deadline_ms: 10_000,
            expected_document: None,
            limits: None,
        };
        dozer_core::browser_capability::to_capability_request(&request, 1)
    }

    #[test]
    fn preview_navigate_args_that_are_not_a_preview_command_report_invalid_params() {
        let mut request = preview_request("r1");
        request.args = json!({"not": "a command"});
        match plan(&request, true) {
            Plan::Fail(CapabilityErrorClass::InvalidParams, message) => {
                assert!(message.contains("预览命令"), "{message}")
            }
            other => panic!("expected InvalidParams, got {other:?}"),
        }
    }

    #[test]
    fn unknown_capability_reports_internal_not_silence() {
        let mut request = preview_request("r1");
        request.capability = "browser_teleport".into();
        match plan(&request, true) {
            Plan::Fail(CapabilityErrorClass::Internal, message) => {
                assert!(message.contains("unsupported capability"), "{message}")
            }
            other => panic!("expected Internal failure, got {other:?}"),
        }
    }

    #[test]
    fn browser_capability_args_that_are_not_a_browser_request_report_invalid_params() {
        let mut request = browser_request("b1");
        request.args = json!({"not": "a browser request"});
        match plan(&request, true) {
            Plan::Fail(CapabilityErrorClass::InvalidParams, message) => {
                assert!(message.contains("浏览器请求"), "{message}")
            }
            other => panic!("expected InvalidParams, got {other:?}"),
        }
    }

    #[test]
    fn browser_actions_plan_to_the_parsed_request() {
        let request = browser_request("b1");
        assert_eq!(request.capability, "browser_targets");
        match plan(&request, false) {
            Plan::Browser(parsed) => {
                assert_eq!(String::from(parsed.request_id.clone()), "b1");
            }
            other => panic!("expected a browser request, got {other:?}"),
        }
    }

    #[test]
    fn a_stub_project_reports_not_found_for_preview_but_still_browsers() {
        match plan(&preview_request("r1"), false) {
            Plan::ReportOk(value) => {
                assert_eq!(value["status"], "not_found");
                assert_eq!(value["detail"], "项目尚未载入");
            }
            other => panic!("expected a NotFound report, got {other:?}"),
        }
        assert!(matches!(
            plan(&browser_request("b1"), false),
            Plan::Browser(_)
        ));
    }

    #[test]
    fn a_loaded_project_plans_the_parsed_command() {
        match plan(&preview_request("r1"), true) {
            Plan::Preview(command) => {
                assert_eq!(
                    command.target,
                    PreviewCommandTarget::Path {
                        path: "a.rs".into()
                    }
                );
                assert_eq!(
                    command.action,
                    PreviewCommandAction::Reveal { line: 1, column: 1 }
                );
            }
            other => panic!("expected the parsed command, got {other:?}"),
        }
    }

    /// P5: `git_log_selection` routes to the panel query on a loaded project,
    /// and answers `selected: null` (with a reason) when the tab is a `Stub`.
    #[test]
    fn git_log_selection_routes_on_a_loaded_project_and_answers_null_on_a_stub() {
        let request = CapabilityRequest {
            request_id: "g1".into(),
            project_id: 1,
            capability: "git_log_selection".into(),
            args: json!({}),
            deadline_ms: 10_000,
            concurrency: CapabilityConcurrency::Parallel,
            mutating: false,
            actor: None,
        };
        assert_eq!(plan(&request, true), Plan::GitLogSelection);
        match plan(&request, false) {
            Plan::ReportOk(value) => {
                assert!(value["selected"].is_null(), "{value}");
                assert!(value["selected_file"].is_null(), "{value}");
                assert_eq!(value["reason"], "项目尚未载入");
            }
            other => panic!("expected a null selection report, got {other:?}"),
        }
    }

    /// "Open" means on screen: a second click on the rail icon only collapses
    /// the side, and leaves its view set.
    #[test]
    fn git_log_is_on_screen_only_when_its_side_shows_it() {
        use PanelKind::{Agent, Files, GitLog};
        let left = |collapsed| (GitLog, collapsed);
        let other = (Agent, false);
        assert!(git_log_on_screen(false, left(false), other, None));
        assert!(git_log_on_screen(
            false,
            (Files, false),
            (GitLog, false),
            None
        ));
        assert!(!git_log_on_screen(false, left(true), other, None));
        assert!(!git_log_on_screen(
            false,
            (Files, false),
            (GitLog, true),
            None
        ));
        assert!(!git_log_on_screen(false, (Files, false), other, None));
        assert!(!git_log_on_screen(true, left(false), other, None));
        // The other side maximized covers it.
        assert!(!git_log_on_screen(
            false,
            left(false),
            other,
            Some(MaximizedPane::Right)
        ));
        assert!(git_log_on_screen(
            false,
            left(false),
            other,
            Some(MaximizedPane::Left)
        ));
    }

    #[test]
    fn handled_covers_every_browser_action() {
        let mut expected: Vec<&str> = vec!["preview_navigate", "git_log_selection"];
        expected.extend_from_slice(dozer_core::browser_capability::BROWSER_CAPABILITY_NAMES);
        expected.sort_unstable();
        let mut handled = HANDLED.to_vec();
        handled.sort_unstable();
        assert_eq!(handled, expected, "HANDLED drifted from the action map");
    }

    /// Review Focus 2: the async CEF path must report through the capability
    /// wire too; a leftover legacy call would make screenshots/downloads time
    /// out. A source scan catches both reporting sites at once.
    #[test]
    fn the_gui_never_uses_the_legacy_browser_report() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/platform/window_events.rs"
        ))
        .expect("window_events.rs");
        assert!(
            !source.contains("report_browser_v2_result_as"),
            "the GUI must report browser results through the capability bus"
        );
        assert!(source.contains("report_capability_result"));
    }

    #[test]
    fn a_browser_result_report_keeps_the_payload() {
        let result = dozer_core::browser_use::v2::BrowserResultV2 {
            schema_version: dozer_core::browser_use::v2::SCHEMA_VERSION,
            request_id: dozer_core::browser_use::v2::RequestId::new("b1").unwrap(),
            operation_id: Some("b1".into()),
            status: dozer_core::browser_use::v2::OperationStateV2::Completed,
            target: None,
            document_id: Some("doc-1".into()),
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
        let reported = browser_result_report(&result);
        assert_eq!(reported.request_id, "b1");
        assert_eq!(
            serde_json::from_value::<dozer_core::browser_use::v2::BrowserResultV2>(
                reported.value.unwrap()
            )
            .unwrap(),
            result
        );
    }

    /// spec §9: every declared GUI capability must have a handler, or be
    /// explicitly answered by the bus. `PENDING_MIGRATION` is gone: P4 migrated
    /// the browser tools.
    #[test]
    fn every_gui_declaration_has_a_handler_or_is_answered_by_the_bus() {
        use dozer_mcp::registry::ExecLocation;
        let gui: Vec<&str> = dozer_mcp::registry::DECLS
            .iter()
            .filter(|decl| matches!(decl.exec, ExecLocation::Gui(_)))
            .map(|decl| decl.name)
            .collect();
        for name in &gui {
            let handled = HANDLED.contains(name);
            let by_bus = ANSWERED_BY_BUS.contains(name);
            assert!(
                handled ^ by_bus,
                "{name} must be exactly one of HANDLED / ANSWERED_BY_BUS"
            );
        }
        for name in HANDLED.iter().chain(ANSWERED_BY_BUS) {
            assert!(
                gui.contains(name)
                    || dozer_core::browser_capability::BROWSER_CAPABILITY_NAMES.contains(name),
                "{name} is neither a Gui capability in the registry nor a browser action"
            );
        }
        assert!(
            HANDLED.iter().all(|name| !ANSWERED_BY_BUS.contains(name)),
            "HANDLED and ANSWERED_BY_BUS must not overlap"
        );
    }
}
