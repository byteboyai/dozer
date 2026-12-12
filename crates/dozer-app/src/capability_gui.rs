//! GUI side of the generic capability bus (spec 2026-12-11 §5, P3).
//!
//! The daemon routes requests here; this module owns the handler table and the
//! dispatch of polled requests. `plan` is the pure routing decision (testable
//! without an `App`); [`App::capability_requests_fetched`] executes it against
//! the owning project's `Workspace` and reports the result back.
//!
//! `HANDLED` and `PENDING_MIGRATION` together must cover exactly the
//! `ExecLocation::Gui` declarations in `dozer_mcp::registry::DECLS` — a new Gui
//! capability that is neither handled nor declared pending fails the
//! consistency test instead of silently timing out at runtime.

use crate::app::{App, WorkspaceSlot, loaded_workspace_mut};
use dozer_core::protocol::{
    CapabilityErrorClass, CapabilityRequest, CapabilityResult, PreviewCommand,
    PreviewCommandOutcome,
};
use serde_json::json;

dozer_core::scope!(LOG, module, "preview");
/// GUI capabilities this build actually serves.
pub const HANDLED: &[&str] = &["preview_navigate"];

/// GUI capabilities declared in the registry but still served by their own
/// path (browser v2); P4 empties this list as they migrate.
pub const PENDING_MIGRATION: &[&str] = &[
    "browser_targets",
    "browser_tab_new",
    "browser_tab_activate",
    "browser_tab_close",
    "browser_back",
    "browser_forward",
    "browser_reload",
    "browser_observe",
    "browser_navigate",
    "browser_operation",
    "browser_cancel",
    "browser_click",
    "browser_fill",
    "browser_hover",
    "browser_type",
    "browser_press_key",
    "browser_check",
    "browser_select",
    "browser_scroll",
    "browser_wait",
    "browser_drag",
    "browser_screenshot",
    "browser_dialogs",
    "browser_dialog",
    "browser_diagnostics",
    "browser_frames",
    "browser_upload",
    "browser_downloads",
    "browser_cancel_download",
];

/// What the GUI should do with one polled request.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Plan {
    /// Execute a preview command on the project's workspace.
    Preview(PreviewCommand),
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
    if !HANDLED.contains(&request.capability.as_str()) {
        if PENDING_MIGRATION.contains(&request.capability.as_str()) {
            return Plan::Fail(
                CapabilityErrorClass::Internal,
                format!(
                    "capability {} is still served by its own path, not the capability bus",
                    request.capability
                ),
            );
        }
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
        other => Plan::Fail(
            CapabilityErrorClass::Internal,
            format!("unsupported capability: {other}"),
        ),
    }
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dozer_core::protocol::{CapabilityConcurrency, PreviewCommandAction, PreviewCommandTarget};

    fn request(id: &str, capability: &str) -> CapabilityRequest {
        CapabilityRequest {
            request_id: id.into(),
            project_id: 1,
            capability: capability.into(),
            args: json!({
                "request_id": id,
                "project_id": 1,
                "target": {"by": "path", "path": "a.rs"},
                "action": {"kind": "reveal", "line": 1, "column": 1},
            }),
            deadline_ms: 10_000,
            concurrency: CapabilityConcurrency::Parallel,
            mutating: false,
        }
    }

    #[test]
    fn preview_navigate_args_that_are_not_a_preview_command_report_invalid_params() {
        let mut request = request("r1", "preview_navigate");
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
        match plan(&request("r1", "browser_teleport"), true) {
            Plan::Fail(CapabilityErrorClass::Internal, message) => {
                assert!(message.contains("unsupported capability"), "{message}")
            }
            other => panic!("expected Internal failure, got {other:?}"),
        }
    }

    #[test]
    fn a_stub_project_reports_not_found() {
        match plan(&request("r1", "preview_navigate"), false) {
            Plan::ReportOk(value) => {
                assert_eq!(value["status"], "not_found");
                assert_eq!(value["detail"], "项目尚未载入");
            }
            other => panic!("expected a NotFound report, got {other:?}"),
        }
    }

    #[test]
    fn a_loaded_project_plans_the_parsed_command() {
        match plan(&request("r1", "preview_navigate"), true) {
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

    /// spec §9: every declared GUI capability must have a handler, or a
    /// conscious "still on its own path" entry. Nothing may be forgotten.
    #[test]
    fn every_gui_declaration_has_a_handler_or_is_pending_migration() {
        use dozer_mcp::registry::ExecLocation;
        let gui: Vec<&str> = dozer_mcp::registry::DECLS
            .iter()
            .filter(|decl| matches!(decl.exec, ExecLocation::Gui(_)))
            .map(|decl| decl.name)
            .collect();
        for name in &gui {
            let handled = HANDLED.contains(name);
            let pending = PENDING_MIGRATION.contains(name);
            assert!(
                handled ^ pending,
                "{name} must be exactly one of HANDLED / PENDING_MIGRATION"
            );
        }
        for name in HANDLED.iter().chain(PENDING_MIGRATION) {
            assert!(
                gui.contains(name),
                "{name} is not a Gui capability in the registry"
            );
        }
        assert!(
            HANDLED.iter().all(|name| !PENDING_MIGRATION.contains(name)),
            "HANDLED and PENDING_MIGRATION must not overlap"
        );
    }
}
