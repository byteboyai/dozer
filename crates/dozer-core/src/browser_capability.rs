//! Mapping between browser v2 requests/results and the generic capability bus.
//!
//! The bus only knows generic error classes; the browser's own statuses
//! (`Expired`, `UnknownAfterDispatch`, `Cancelled`, …) and its English error
//! texts are produced here, so the browser migration does not need a
//! browser-specific branch inside [`crate::protocol::CapabilityResult`] or the
//! daemon's bus. Every function is pure and exhaustively checkable.
//!
//! Wire shape: a capability request for a browser action carries the whole
//! [`BrowserRequestV2`] as `args`; a provider reports the whole
//! [`BrowserResultV2`] as the result `value`.

use crate::browser_use::v2::{
    ActionV2, BrowserErrorV2, BrowserRequestV2, BrowserResultV2, ErrorClassV2, OperationStateV2,
    RequestId, SCHEMA_VERSION, Scope,
};
use crate::protocol::{
    CapabilityConcurrency, CapabilityErrorClass, CapabilityRequest, CapabilityResult,
    CapabilityStatus,
};

/// The capability bus's admission errors. The bus is generic, so it words them
/// generically; browser callers get the browser wording (see [`class_parts`]).
pub const BUS_QUEUE_FULL: &str = "capability queue is full";
pub const BUS_STILL_IN_FLIGHT: &str = "capability request is still in flight";

/// Every capability name a browser v2 request can map to, including the two
/// actions that have no MCP tool but still ride the legacy wire
/// (`browser_stop`, `browser_clear_scope_storage`).
pub const BROWSER_CAPABILITY_NAMES: &[&str] = &[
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

/// The MCP tool name (and capability name) of one action. Exhaustive on
/// purpose: a new `ActionV2` without a name must fail to compile.
pub fn capability_name(action: &ActionV2) -> &'static str {
    match action {
        ActionV2::TabList => "browser_targets",
        ActionV2::TabNew { .. } => "browser_tab_new",
        ActionV2::TabActivate { .. } => "browser_tab_activate",
        ActionV2::TabClose { .. } => "browser_tab_close",
        ActionV2::Back => "browser_back",
        ActionV2::Forward => "browser_forward",
        ActionV2::Reload => "browser_reload",
        ActionV2::Stop => "browser_stop",
        ActionV2::Navigate { .. } => "browser_navigate",
        ActionV2::Observe { .. } => "browser_observe",
        ActionV2::FrameList => "browser_frames",
        ActionV2::Click { .. } => "browser_click",
        ActionV2::Hover { .. } => "browser_hover",
        ActionV2::Drag { .. } => "browser_drag",
        ActionV2::Fill { .. } => "browser_fill",
        ActionV2::Type { .. } => "browser_type",
        ActionV2::PressKey { .. } => "browser_press_key",
        ActionV2::Check { .. } => "browser_check",
        ActionV2::SelectOption { .. } => "browser_select",
        ActionV2::Scroll { .. } => "browser_scroll",
        ActionV2::Wait { .. } => "browser_wait",
        ActionV2::Screenshot { .. } => "browser_screenshot",
        ActionV2::DialogList => "browser_dialogs",
        ActionV2::DialogHandle { .. } => "browser_dialog",
        ActionV2::Upload { .. } => "browser_upload",
        ActionV2::DownloadList => "browser_downloads",
        ActionV2::DownloadCancel { .. } => "browser_cancel_download",
        ActionV2::Diagnostics { .. } => "browser_diagnostics",
        ActionV2::ClearScopeStorage { .. } => "browser_clear_scope_storage",
    }
}

/// Whether the action can leave no trace on the page.
///
/// This decides what an expiry means: a read that timed out is simply
/// `Expired` and safe to repeat, while a write that was already dispatched must
/// be reported as `UnknownAfterDispatch` so the caller observes instead of
/// blindly replaying it. `Screenshot` counts as a read even though a full-page
/// capture temporarily resizes the widget — the engine restores it, and nothing
/// observable to the page changes.
pub fn is_read_only(action: &ActionV2) -> bool {
    matches!(
        action,
        ActionV2::Observe { .. }
            | ActionV2::TabList
            | ActionV2::Screenshot { .. }
            | ActionV2::Wait { .. }
    )
}

/// The project a request is addressed to (`Scope::Project` only).
pub fn project_id(request: &BrowserRequestV2) -> Option<i64> {
    match &request.scope {
        Scope::Project { project } => project
            .as_str()
            .strip_prefix('p')
            .and_then(|id| id.parse::<i64>().ok()),
        Scope::Global => None,
    }
}

/// Browser request → capability request. `args` is the whole request.
pub fn to_capability_request(request: &BrowserRequestV2, project_id: i64) -> CapabilityRequest {
    CapabilityRequest {
        request_id: request.request_id.clone().into(),
        project_id,
        capability: capability_name(&request.action).into(),
        args: serde_json::to_value(request).unwrap_or(serde_json::Value::Null),
        deadline_ms: request.deadline_ms,
        concurrency: CapabilityConcurrency::SerialPerProject,
        mutating: !is_read_only(&request.action),
        actor: None,
        session_id: None,
    }
}

/// Capability `args` → browser request.
pub fn request_from_args(args: &serde_json::Value) -> Result<BrowserRequestV2, String> {
    serde_json::from_value(args.clone()).map_err(|error| error.to_string())
}

/// A running result for `request` (query answers and duplicate ids).
pub fn running_result(request: &BrowserRequestV2) -> BrowserResultV2 {
    BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        operation_id: Some(request.request_id.clone().into()),
        status: OperationStateV2::Running,
        target: request.target.clone(),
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

/// Typed failure for an unknown operation id (old wire behaviour).
pub fn unknown_result(request_id: &str) -> BrowserResultV2 {
    BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new(request_id)
            .unwrap_or_else(|_| RequestId::new("unknown").unwrap()),
        operation_id: Some(request_id.to_owned()),
        status: OperationStateV2::Failed,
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
        error: Some(BrowserErrorV2::new(
            ErrorClassV2::InvalidParams,
            "unknown browser operation id",
        )),
        finished_at_ms: Some(crate::browser_use::now_ms()),
    }
}

/// Generic class → browser status, class and text.
///
/// `dispatched_mutating` is the caller's own expiry (the request had been
/// dispatched and could change state when *its* deadline elapsed); the bus's
/// reaper reports the same class for a vanished GUI, which keeps status
/// `Failed` and the longer "will not be replayed" text.
fn class_parts(
    class: CapabilityErrorClass,
    dispatched_mutating: bool,
    message: &str,
) -> (OperationStateV2, ErrorClassV2, String) {
    match class {
        CapabilityErrorClass::ProviderUnavailable => (
            OperationStateV2::Failed,
            ErrorClassV2::ProviderUnavailable,
            "Browser provider is offline".into(),
        ),
        CapabilityErrorClass::ProjectUnavailable => (
            OperationStateV2::Failed,
            ErrorClassV2::ProjectUnavailable,
            "Project is not open in the browser GUI".into(),
        ),
        CapabilityErrorClass::Timeout => (
            OperationStateV2::Expired,
            ErrorClassV2::Timeout,
            "Browser v2 request expired; observe before retrying".into(),
        ),
        CapabilityErrorClass::UnknownAfterDispatch if dispatched_mutating => (
            OperationStateV2::UnknownAfterDispatch,
            ErrorClassV2::UnknownAfterDispatch,
            "Browser v2 request expired; observe before retrying".into(),
        ),
        CapabilityErrorClass::UnknownAfterDispatch => (
            OperationStateV2::Failed,
            ErrorClassV2::UnknownAfterDispatch,
            "The request was dispatched but the browser GUI went away; the result is unknown and the request will not be replayed".into(),
        ),
        CapabilityErrorClass::Cancelled => (
            OperationStateV2::Cancelled,
            ErrorClassV2::Cancelled,
            "Operation cancelled".into(),
        ),
        CapabilityErrorClass::InvalidParams => (
            OperationStateV2::Failed,
            ErrorClassV2::InvalidParams,
            match message {
                BUS_QUEUE_FULL => "Browser v2 queue is full".into(),
                BUS_STILL_IN_FLIGHT => "Browser v2 request is still in flight".into(),
                other => other.to_owned(),
            },
        ),
        // Approval outcomes: the request was never executed, so it is a plain
        // failure carrying the approval message.
        CapabilityErrorClass::Internal
        | CapabilityErrorClass::Denied
        | CapabilityErrorClass::ApprovalTimeout => (
            OperationStateV2::Failed,
            ErrorClassV2::Internal,
            message.to_owned(),
        ),
    }
}

/// Capability failure → browser result, echoing the request's target.
pub fn failure_result(
    request: &BrowserRequestV2,
    class: CapabilityErrorClass,
    dispatched_mutating: bool,
    message: &str,
) -> BrowserResultV2 {
    let (status, class, text) = class_parts(class, dispatched_mutating, message);
    BrowserResultV2::failure(request, status, BrowserErrorV2::new(class, text))
}

/// Capability failure for a query/cancel answer that has no caller request.
fn failure_without_request(
    request_id: &str,
    class: CapabilityErrorClass,
    dispatched_mutating: bool,
    message: &str,
) -> BrowserResultV2 {
    let (status, class, text) = class_parts(class, dispatched_mutating, message);
    BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new(request_id)
            .unwrap_or_else(|_| RequestId::new("unknown").unwrap()),
        operation_id: Some(request_id.to_owned()),
        status,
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
        error: Some(BrowserErrorV2::new(class, text)),
        finished_at_ms: Some(crate::browser_use::now_ms()),
    }
}

/// Decode the browser result a provider reported in `value`.
fn reported_value(result: &CapabilityResult) -> Option<BrowserResultV2> {
    result
        .value
        .as_ref()
        .and_then(|value| serde_json::from_value(value.clone()).ok())
}

/// Capability result → browser result for a caller that still holds `request`.
///
/// The bus synthesises failures with the request's `args` in `value` (so a
/// query/cancel answer can rebuild the target); the caller's own expiry does
/// not (`value` is `None`), which is exactly the difference between the
/// `Failed`/`UnknownAfterDispatch`-class result of a reaped provider and the
/// `UnknownAfterDispatch` status of a local deadline.
pub fn browser_result(result: &CapabilityResult, request: &BrowserRequestV2) -> BrowserResultV2 {
    match result.status {
        CapabilityStatus::Ok => reported_value(result).unwrap_or_else(|| {
            failure_result(
                request,
                CapabilityErrorClass::Internal,
                false,
                "browser result payload could not be decoded",
            )
        }),
        CapabilityStatus::Running => running_result(request),
        CapabilityStatus::Failed => {
            let (class, message) = match &result.error {
                Some(error) => (error.class, error.message.as_str()),
                None => (
                    CapabilityErrorClass::Internal,
                    "browser request failed (no error detail)",
                ),
            };
            let dispatched_mutating =
                class == CapabilityErrorClass::UnknownAfterDispatch && result.value.is_none();
            failure_result(request, class, dispatched_mutating, message)
        }
    }
}

/// Capability result → browser result when the caller does not hold the
/// request (the old `QueryBrowserV2` / `CancelBrowserV2` answers). Unknown ids
/// keep the browser wording `unknown browser operation id`.
pub fn from_capability(result: &CapabilityResult) -> BrowserResultV2 {
    match result.status {
        CapabilityStatus::Ok => reported_value(result).unwrap_or_else(|| {
            failure_without_request(
                &result.request_id,
                CapabilityErrorClass::Internal,
                false,
                "browser result payload could not be decoded",
            )
        }),
        CapabilityStatus::Running => result
            .value
            .as_ref()
            .and_then(|value| request_from_args(value).ok())
            .map(|request| running_result(&request))
            .unwrap_or_else(|| {
                failure_without_request(
                    &result.request_id,
                    CapabilityErrorClass::Internal,
                    false,
                    "unknown capability request id",
                )
            }),
        CapabilityStatus::Failed => {
            let (class, message) = match &result.error {
                Some(error) => (error.class, error.message.as_str()),
                None => (
                    CapabilityErrorClass::Internal,
                    "browser request failed (no error detail)",
                ),
            };
            if class == CapabilityErrorClass::InvalidParams {
                return unknown_result(&result.request_id);
            }
            if let Some(request) = result
                .value
                .as_ref()
                .and_then(|value| request_from_args(value).ok())
            {
                failure_result(&request, class, false, message)
            } else {
                failure_without_request(&result.request_id, class, false, message)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_use::v2::{ActionTargetV2, LocatorV2, ProjectKey, TargetRef};

    fn request(id: &str, action: ActionV2) -> BrowserRequestV2 {
        BrowserRequestV2 {
            schema_version: SCHEMA_VERSION,
            request_id: RequestId::new(id).unwrap(),
            scope: Scope::Project {
                project: ProjectKey::new("p7").unwrap(),
            },
            target: Some(TargetRef {
                target_id: "target-1".into(),
                generation: 3,
            }),
            action,
            deadline_ms: 4_000,
            expected_document: None,
            limits: None,
        }
    }

    fn css(selector: &str) -> ActionTargetV2 {
        ActionTargetV2 {
            frame: "main".into(),
            locator: LocatorV2::Css {
                selector: selector.into(),
            },
        }
    }

    /// One sample of every action, in declaration order.
    fn every_action() -> Vec<ActionV2> {
        vec![
            ActionV2::Navigate {
                url: "https://example.com".into(),
                wait: None,
            },
            ActionV2::Back,
            ActionV2::Forward,
            ActionV2::Reload,
            ActionV2::Stop,
            ActionV2::TabList,
            ActionV2::TabNew {
                url: "https://example.com".into(),
            },
            ActionV2::TabActivate {
                tab_id: "tab-1".into(),
            },
            ActionV2::TabClose {
                tab_id: "tab-1".into(),
            },
            ActionV2::Observe {
                all_frames: true,
                include_shadow_dom: true,
                page: None,
                visible_only: None,
                max_elements: None,
                include_accessibility: None,
                max_text_chars: None,
            },
            ActionV2::FrameList,
            ActionV2::Click {
                target: css("#a"),
                click_count: 1,
                button: None,
                modifiers: vec![],
            },
            ActionV2::Hover { target: css("#a") },
            ActionV2::Drag {
                from: css("#a"),
                to: css("#b"),
            },
            ActionV2::Fill {
                target: css("#a"),
                text: "x".into(),
                replace: true,
            },
            ActionV2::Type {
                target: css("#a"),
                text: "x".into(),
                submit: false,
            },
            ActionV2::PressKey {
                keys: "Enter".into(),
                target: None,
            },
            ActionV2::Check {
                target: css("#a"),
                checked: true,
            },
            ActionV2::SelectOption {
                target: css("#a"),
                values: vec!["v".into()],
            },
            ActionV2::Scroll {
                target: None,
                x: 0,
                y: 10,
            },
            ActionV2::Wait {
                condition: crate::browser_use::v2::WaitConditionV2::UrlMatches {
                    pattern: "example".into(),
                },
                timeout_ms: None,
            },
            ActionV2::Screenshot {
                capture: crate::browser_use::v2::CaptureKindV2::Viewport,
                target: None,
                format: None,
                quality: None,
            },
            ActionV2::DialogList,
            ActionV2::DialogHandle {
                dialog_id: "d1".into(),
                accept: true,
                prompt_text: None,
            },
            ActionV2::Upload {
                target: css("#a"),
                files: vec!["/tmp/a".into()],
            },
            ActionV2::DownloadList,
            ActionV2::DownloadCancel {
                download_id: "d1".into(),
            },
            ActionV2::Diagnostics {
                filter: None,
                page: None,
                since_ms: None,
                until_ms: None,
            },
            ActionV2::ClearScopeStorage {
                scope: Scope::Global,
            },
        ]
    }

    #[test]
    fn every_action_has_a_unique_name_in_the_declared_set() {
        let mut names: Vec<&'static str> = every_action().iter().map(capability_name).collect();
        let total = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), total, "action names must be unique");
        assert_eq!(
            names,
            {
                let mut all = BROWSER_CAPABILITY_NAMES.to_vec();
                all.sort_unstable();
                all
            },
            "every emitted name is declared and vice versa"
        );
        assert_eq!(BROWSER_CAPABILITY_NAMES.len(), 29);
    }

    #[test]
    fn read_only_set_is_exactly_observe_tablist_screenshot_wait() {
        let read_only: Vec<&'static str> = every_action()
            .iter()
            .filter(|action| is_read_only(action))
            .map(capability_name)
            .collect();
        assert_eq!(
            read_only,
            [
                "browser_targets",
                "browser_observe",
                "browser_wait",
                "browser_screenshot"
            ]
        );
    }

    #[test]
    fn request_round_trips_through_args() {
        for action in every_action() {
            let request = request("r1", action);
            let args = serde_json::to_value(&request).unwrap();
            assert_eq!(request_from_args(&args).unwrap(), request);
        }
    }

    #[test]
    fn to_capability_request_uses_the_action_name_and_mutating_flag() {
        let click = request(
            "c1",
            ActionV2::Click {
                target: css("#a"),
                click_count: 1,
                button: None,
                modifiers: vec![],
            },
        );
        let capability = to_capability_request(&click, 7);
        assert_eq!(capability.request_id, "c1");
        assert_eq!(capability.project_id, 7);
        assert_eq!(capability.capability, "browser_click");
        assert_eq!(
            capability.concurrency,
            CapabilityConcurrency::SerialPerProject
        );
        assert!(capability.mutating);
        assert_eq!(capability.deadline_ms, 4_000);
        assert_eq!(
            request_from_args(&capability.args).unwrap(),
            click,
            "args carry the whole request"
        );

        let observe = request("o1", every_action()[9].clone());
        assert!(!to_capability_request(&observe, 7).mutating);
        assert_eq!(
            to_capability_request(&observe, 7).capability,
            "browser_observe"
        );
    }

    #[test]
    fn project_id_parses_only_project_scopes() {
        assert_eq!(project_id(&request("r1", ActionV2::TabList)), Some(7));
        let global = BrowserRequestV2 {
            scope: Scope::Global,
            ..request("r2", ActionV2::TabList)
        };
        assert_eq!(project_id(&global), None);
    }

    #[test]
    fn failure_result_texts_are_verbatim() {
        let request = request("r1", ActionV2::TabList);
        let cases = [
            (
                CapabilityErrorClass::ProviderUnavailable,
                false,
                OperationStateV2::Failed,
                ErrorClassV2::ProviderUnavailable,
                "Browser provider is offline",
            ),
            (
                CapabilityErrorClass::ProjectUnavailable,
                false,
                OperationStateV2::Failed,
                ErrorClassV2::ProjectUnavailable,
                "Project is not open in the browser GUI",
            ),
            (
                CapabilityErrorClass::Timeout,
                false,
                OperationStateV2::Expired,
                ErrorClassV2::Timeout,
                "Browser v2 request expired; observe before retrying",
            ),
            (
                CapabilityErrorClass::UnknownAfterDispatch,
                true,
                OperationStateV2::UnknownAfterDispatch,
                ErrorClassV2::UnknownAfterDispatch,
                "Browser v2 request expired; observe before retrying",
            ),
            (
                CapabilityErrorClass::UnknownAfterDispatch,
                false,
                OperationStateV2::Failed,
                ErrorClassV2::UnknownAfterDispatch,
                "The request was dispatched but the browser GUI went away; the result is unknown and the request will not be replayed",
            ),
            (
                CapabilityErrorClass::Cancelled,
                false,
                OperationStateV2::Cancelled,
                ErrorClassV2::Cancelled,
                "Operation cancelled",
            ),
            (
                CapabilityErrorClass::InvalidParams,
                false,
                OperationStateV2::Failed,
                ErrorClassV2::InvalidParams,
                "bad params",
            ),
            (
                CapabilityErrorClass::Internal,
                false,
                OperationStateV2::Failed,
                ErrorClassV2::Internal,
                "boom",
            ),
        ];
        for (class, dispatched, status, v2class, message) in cases {
            let mapped = failure_result(
                &request,
                class,
                dispatched,
                match class {
                    CapabilityErrorClass::InvalidParams => "bad params",
                    CapabilityErrorClass::Internal => "boom",
                    _ => "",
                },
            );
            assert_eq!(mapped.status, status, "{class:?}");
            let error = mapped.error.expect("error");
            assert_eq!(error.class, v2class, "{class:?}");
            assert_eq!(error.message, message, "{class:?}");
            assert_eq!(mapped.target, request.target, "target is echoed");
            assert_eq!(mapped.operation_id.as_deref(), Some("r1"));
        }
    }

    #[test]
    fn a_local_expiry_and_a_reaped_provider_differ_in_status_only() {
        let request = request("r1", ActionV2::TabList);
        let local = CapabilityResult::failed(
            "r1",
            CapabilityErrorClass::UnknownAfterDispatch,
            "The request was dispatched but no result arrived; observe before retrying",
        );
        let mapped = browser_result(&local, &request);
        assert_eq!(mapped.status, OperationStateV2::UnknownAfterDispatch);

        let reaped = CapabilityResult {
            value: Some(serde_json::to_value(&request).unwrap()),
            ..CapabilityResult::failed(
                "r1",
                CapabilityErrorClass::UnknownAfterDispatch,
                "The request was dispatched but the GUI provider went away; the result is unknown and the request will not be replayed",
            )
        };
        let mapped = browser_result(&reaped, &request);
        assert_eq!(mapped.status, OperationStateV2::Failed);
        assert_eq!(
            mapped.error.expect("error").class,
            ErrorClassV2::UnknownAfterDispatch
        );
    }

    #[test]
    fn a_reported_result_round_trips_through_browser_result() {
        let request = request("r1", ActionV2::TabList);
        let reported = BrowserResultV2 {
            status: OperationStateV2::Completed,
            ..running_result(&request)
        };
        let result = CapabilityResult::ok("r1", serde_json::to_value(&reported).unwrap());
        assert_eq!(browser_result(&result, &request), reported);
    }

    #[test]
    fn a_running_query_carries_the_original_target() {
        let request = request("r1", ActionV2::TabList);
        let result = CapabilityResult {
            value: Some(serde_json::to_value(&request).unwrap()),
            ..CapabilityResult::running("r1")
        };
        let mapped = from_capability(&result);
        assert_eq!(mapped.status, OperationStateV2::Running);
        assert_eq!(mapped.target, request.target);
        assert_eq!(mapped.operation_id.as_deref(), Some("r1"));
    }

    #[test]
    fn a_cancelled_capability_maps_to_the_old_cancelled_result() {
        let request = request("r1", ActionV2::TabList);
        let result = CapabilityResult {
            value: Some(serde_json::to_value(&request).unwrap()),
            ..CapabilityResult::failed("r1", CapabilityErrorClass::Cancelled, "Cancelled")
        };
        let mapped = from_capability(&result);
        assert_eq!(mapped.status, OperationStateV2::Cancelled);
        let error = mapped.error.expect("error");
        assert_eq!(error.class, ErrorClassV2::Cancelled);
        assert_eq!(error.message, "Operation cancelled");
        assert_eq!(mapped.target, request.target);
    }

    #[test]
    fn an_unknown_capability_id_keeps_the_browser_wording() {
        let unknown = CapabilityResult::failed(
            "nope",
            CapabilityErrorClass::InvalidParams,
            "unknown capability request id",
        );
        let mapped = from_capability(&unknown);
        assert_eq!(mapped.status, OperationStateV2::Failed);
        let error = mapped.error.expect("error");
        assert_eq!(error.class, ErrorClassV2::InvalidParams);
        assert_eq!(error.message, "unknown browser operation id");
    }
}
