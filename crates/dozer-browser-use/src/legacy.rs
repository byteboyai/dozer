//! **Legacy schema v1 wire** behind the `browser_use` MCP tool. Kept only so the existing
//! GUI/daemon/MCP path keeps working for old 12-action callers while v2 is the contract
//! for new work.
//!
//! This module encodes the limits that must not leak into new code: page-reported
//! `document_id`, a 5 s default timeout (`COMMAND_TIMEOUT_MS`), no operation/cancel API, and
//! (on a build without the CEF backend) synthetic DOM click/value writes. With the CEF
//! backend the host dispatches legacy click/fill/scroll as engine input instead. New work
//! must use [`crate::v2`].
//! No GUI, transport or MCP dependency.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const COMMAND_TIMEOUT_MS: u64 = 5_000;
pub const MAX_RESULT_BYTES: usize = 256 * 1024;

/// Transitional adapter budgets. Full operation/cancel APIs remain v2/T7.
/// Navigation commands acknowledge dispatch; the budget is not a load-complete guarantee.
pub fn command_timeout_ms(action: &BrowserAction) -> u64 {
    match action {
        BrowserAction::Observe | BrowserAction::ObserveV2 => crate::v2::READ_TIMEOUT_MS,
        BrowserAction::Click { .. } | BrowserAction::Fill { .. } | BrowserAction::Scroll { .. } => {
            crate::v2::INPUT_TIMEOUT_MS
        }
        BrowserAction::Navigate { .. }
        | BrowserAction::Back
        | BrowserAction::Forward
        | BrowserAction::Reload => crate::v2::NAVIGATION_TIMEOUT_MS,
        BrowserAction::ClickRef { .. } | BrowserAction::FillRef { .. } => {
            crate::v2::INPUT_TIMEOUT_MS
        }
        _ => COMMAND_TIMEOUT_MS,
    }
}

/// A tab id is local to its project. Mutations target an explicit tab, never the current tab.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BrowserAction {
    ListTabs,
    OpenTab {
        url: String,
    },
    SelectTab,
    CloseTab,
    Navigate {
        url: String,
    },
    Back,
    Forward,
    Reload,
    Observe,
    /// v2 observation through the legacy transport: snapshot refs, frames, AX.
    /// Refs are not actionable until the v2 request path lands.
    ObserveV2,
    /// Use document_id and a unique CSS selector from observe. DOM click is synthetic.
    Click {
        document_id: String,
        selector: String,
    },
    /// Replace a text input/textarea value and dispatch input/change. No file inputs.
    Fill {
        document_id: String,
        selector: String,
        text: String,
    },
    /// Click a snapshot ref from observe_v2 through engine input.
    ClickRef {
        element: crate::v2::ElementRefV2,
    },
    /// Fill a snapshot ref from observe_v2 (engine `Input.insertText`).
    FillRef {
        element: crate::v2::ElementRefV2,
        text: String,
    },
    /// Scroll the top-level document by CSS pixels.
    Scroll {
        document_id: String,
        x: i32,
        y: i32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowserCommand {
    pub request_id: String,
    pub project_id: i64,
    pub tab_id: Option<usize>,
    pub action: BrowserAction,
    /// Set by the daemon, checked again immediately before GUI execution.
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowserOutcome {
    pub request_id: String,
    pub project_id: i64,
    pub result: Result<Value, BrowserError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowserError {
    pub code: String,
    pub message: String,
}

impl BrowserOutcome {
    pub fn error(command: &BrowserCommand, code: &str, message: &str) -> Self {
        Self {
            request_id: command.request_id.clone(),
            project_id: command.project_id,
            result: Err(BrowserError {
                code: code.into(),
                message: message.into(),
            }),
        }
    }

    pub fn success(command: &BrowserCommand, value: Value) -> Self {
        Self {
            request_id: command.request_id.clone(),
            project_id: command.project_id,
            result: Ok(value),
        }
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn validate(tab_id: Option<usize>, action: &BrowserAction) -> Result<(), &'static str> {
    match action {
        BrowserAction::ListTabs | BrowserAction::OpenTab { .. } if tab_id.is_some() => {
            return Err("list_tabs/open_tab must omit tab_id");
        }
        BrowserAction::ListTabs | BrowserAction::OpenTab { .. } => {}
        _ if tab_id.is_none() => return Err("this action requires an explicit tab_id"),
        _ => {}
    }
    match action {
        BrowserAction::OpenTab { url } | BrowserAction::Navigate { url } if url.len() > 16_384 => {
            Err("URL is too long")
        }
        BrowserAction::Click {
            selector,
            document_id,
        }
        | BrowserAction::Fill {
            selector,
            document_id,
            ..
        } if selector.is_empty()
            || selector.len() > 4096
            || document_id.is_empty()
            || document_id.len() > 32_768 =>
        {
            Err("selector/document_id is empty or too long")
        }
        BrowserAction::Fill { text, .. } | BrowserAction::FillRef { text, .. }
            if text.len() > 65_536 =>
        {
            Err("text is too long")
        }
        BrowserAction::ClickRef { element } | BrowserAction::FillRef { element, .. }
            if element.target.target_id.is_empty()
                || element.frame_id.is_empty()
                || element.document_id.is_empty()
                || element.snapshot_id.is_empty()
                || element.node_id.is_empty() =>
        {
            Err("element ref is incomplete")
        }
        BrowserAction::Scroll { document_id, .. }
            if document_id.is_empty() || document_id.len() > 32_768 =>
        {
            Err("document_id is empty or too long")
        }
        _ => Ok(()),
    }
}

/// Fixed operations with JSON-encoded arguments. No agent-supplied JavaScript and no page IPC bridge.
pub fn dom_script(action: &BrowserAction, expires_at_ms: u64) -> Option<String> {
    if !matches!(
        action,
        BrowserAction::Observe
            | BrowserAction::Click { .. }
            | BrowserAction::Fill { .. }
            | BrowserAction::Scroll { .. }
    ) {
        return None;
    }
    let args = serde_json::to_string(action).expect("serialize browser action");
    Some(format!(
        "({})({}, {})",
        include_str!("dom.js"),
        args,
        expires_at_ms
    ))
}

/// Resolve/validate-only script for engine input (T5 slice 2). It returns the
/// element center and stale/ambiguity/disabled errors; the host dispatches the
/// actual input through CDP `Input.*`, never `el.click()` or value assignment.
pub fn input_prepare_script(action: &BrowserAction, expires_at_ms: u64) -> Option<String> {
    if !matches!(
        action,
        BrowserAction::Click { .. } | BrowserAction::Fill { .. } | BrowserAction::Scroll { .. }
    ) {
        return None;
    }
    let args = serde_json::to_string(action).expect("serialize browser action");
    Some(format!(
        "({})({}, {})",
        include_str!("input_prepare.js"),
        args,
        expires_at_ms
    ))
}

/// wry serializes the returned JavaScript object once; never decode nested page-controlled JSON.
pub fn decode_dom_result(command: &BrowserCommand, raw: &str) -> BrowserOutcome {
    if raw.len() > MAX_RESULT_BYTES {
        return BrowserOutcome::error(
            command,
            "result_too_large",
            "Browser result exceeded the size limit",
        );
    }
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return BrowserOutcome::error(command, "invalid_result", "Browser returned invalid JSON");
    };
    match value.get("ok").and_then(Value::as_bool) {
        Some(true) => BrowserOutcome::success(command, value["data"].clone()),
        Some(false) => BrowserOutcome::error(
            command,
            value["code"].as_str().unwrap_or("script_error"),
            value["message"]
                .as_str()
                .unwrap_or("Browser operation failed"),
        ),
        None => BrowserOutcome::error(
            command,
            "invalid_result",
            "Browser returned an invalid operation result",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ref_actions_require_a_complete_ref_and_use_the_input_budget() {
        let element = crate::v2::ElementRefV2 {
            target: crate::v2::TargetRef {
                target_id: "target-1".into(),
                generation: 1,
            },
            frame_id: "main".into(),
            document_id: "doc-1".into(),
            snapshot_id: "snap-1".into(),
            node_id: "n1".into(),
        };
        let click = BrowserAction::ClickRef {
            element: element.clone(),
        };
        assert_eq!(command_timeout_ms(&click), 10_000);
        assert_eq!(serde_json::to_value(&click).unwrap()["kind"], "click_ref");
        assert!(validate(Some(1), &click).is_ok());
        let incomplete = BrowserAction::FillRef {
            element: crate::v2::ElementRefV2 {
                node_id: String::new(),
                ..element.clone()
            },
            text: "x".into(),
        };
        assert!(validate(Some(1), &incomplete).is_err());
        let long = BrowserAction::FillRef {
            element,
            text: "x".repeat(65_537),
        };
        assert!(validate(Some(1), &long).is_err());
    }

    #[test]
    fn input_prepare_only_resolves_and_never_synthesizes_dom_input() {
        let click = BrowserAction::Click {
            document_id: "doc-1".into(),
            selector: "#box".into(),
        };
        let script = input_prepare_script(&click, 42).expect("click prepare");
        assert!(script.contains("stale_document"));
        assert!(script.contains("document_id"));
        assert!(script.contains(", 42)"));
        assert!(script.contains("not_interactable"));
        // The transitional adapter must never fake input in the page.
        assert!(!script.contains("dispatchEvent"));
        assert!(!script.contains("setter.call"));
        assert!(!script.contains("el.click();"));
        assert!(input_prepare_script(&BrowserAction::Observe, 1).is_none());
        assert!(input_prepare_script(&BrowserAction::ListTabs, 1).is_none());
        let fill = BrowserAction::Fill {
            document_id: "doc-1".into(),
            selector: "#name".into(),
            text: "text".into(),
        };
        assert!(
            input_prepare_script(&fill, 1)
                .unwrap()
                .contains("unsupported_element")
        );
    }

    #[test]
    fn action_budgets_keep_control_requests_short_without_capping_navigation_at_five_seconds() {
        assert_eq!(command_timeout_ms(&BrowserAction::ListTabs), 5_000);
        assert_eq!(command_timeout_ms(&BrowserAction::Observe), 10_000);
        assert_eq!(command_timeout_ms(&BrowserAction::ObserveV2), 10_000);
        assert_eq!(
            serde_json::to_value(BrowserAction::ObserveV2).unwrap(),
            serde_json::json!({"kind": "observe_v2"})
        );
        assert_eq!(
            command_timeout_ms(&BrowserAction::Navigate {
                url: "https://example.test".into()
            }),
            30_000
        );
        assert_eq!(
            command_timeout_ms(&BrowserAction::Fill {
                document_id: "doc".into(),
                selector: "input".into(),
                text: "text".into()
            }),
            10_000
        );
    }

    #[test]
    fn explicit_targets_and_bounded_input_are_required() {
        assert!(validate(None, &BrowserAction::Observe).is_err());
        assert!(validate(Some(1), &BrowserAction::ListTabs).is_err());
        assert!(
            validate(
                Some(1),
                &BrowserAction::Fill {
                    document_id: "d".into(),
                    selector: "input".into(),
                    text: "x".repeat(65_537)
                }
            )
            .is_err()
        );
        assert!(validate(Some(1), &BrowserAction::Observe).is_ok());
    }

    #[test]
    fn arguments_are_encoded_as_data_and_results_are_bounded() {
        let action = BrowserAction::Fill {
            document_id: "doc".into(),
            selector: "#a".into(),
            text: "\"; alert('x');\n中文".into(),
        };
        let script = dom_script(&action, u64::MAX).unwrap();
        assert!(script.contains(&serde_json::to_string(&action).unwrap()));
        let command = BrowserCommand {
            request_id: "r".into(),
            project_id: 1,
            tab_id: Some(0),
            action,
            expires_at_ms: 0,
        };
        assert!(
            decode_dom_result(&command, r#"{"ok":true,"data":{"title":"page"}}"#)
                .result
                .is_ok()
        );
        assert_eq!(
            decode_dom_result(&command, "null").result.unwrap_err().code,
            "invalid_result"
        );
        assert_eq!(
            decode_dom_result(&command, &"x".repeat(MAX_RESULT_BYTES + 1))
                .result
                .unwrap_err()
                .code,
            "result_too_large"
        );
    }
}
