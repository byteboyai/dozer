//! Generic panel-capability wire types (spec 2026-12-11 §4.1/§5).
//!
//! A capability request is an opaque `args` payload addressed to one panel in
//! one project. The daemon never interprets `args`: it only routes the request
//! to a GUI provider and hands the reported value back. This keeps one bus for
//! every GUI-executed capability (`preview_navigate` today, the browser tools
//! and panel-specific abilities later).

use serde::{Deserialize, Serialize};

/// How many requests of one capability may be in flight per project.
///
/// `SerialPerProject` keeps the browser-v2 rendezvous semantics (one in flight
/// per project, the rest wait in the bounded queue); `Parallel` hands every
/// pending request to the provider at once (`preview_navigate` is a one-shot
/// navigation, not a page-driving operation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityConcurrency {
    SerialPerProject,
    Parallel,
}

/// One capability call, addressed to a project and a named capability.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapabilityRequest {
    pub request_id: String,
    pub project_id: i64,
    /// Capability name (the MCP tool name for capabilities that mirror one).
    pub capability: String,
    /// Opaque payload; only the provider and the caller agree on its shape.
    pub args: serde_json::Value,
    /// Absolute Unix-epoch deadline in milliseconds (same clock as
    /// `BrowserRequestV2::deadline_ms`).
    pub deadline_ms: u64,
    pub concurrency: CapabilityConcurrency,
    /// Whether the capability can change state. A mutating request that was
    /// already dispatched when the provider vanished is
    /// `unknown_after_dispatch`, never replayed.
    pub mutating: bool,
    /// Who issued the request (an agent identity), when known. Absent on the
    /// wire when `None`, so older peers keep parsing and emitting the old shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// The Dozer session that asked, when known. Used to mark its tab; never
    /// part of any allow decision. Absent on the wire when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

/// Failure categories a capability result can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityErrorClass {
    /// No GUI provider is polling (GUI not running).
    ProviderUnavailable,
    /// A GUI is polling, but not for this project (project not open).
    ProjectUnavailable,
    Timeout,
    UnknownAfterDispatch,
    Cancelled,
    InvalidParams,
    Internal,
    /// The user refused the request (approval flow); nothing was executed.
    Denied,
    /// No approval decision arrived in time; nothing was executed.
    ApprovalTimeout,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapabilityError {
    pub class: CapabilityErrorClass,
    pub message: String,
}

/// Terminal or in-flight state of a capability request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityStatus {
    Ok,
    Failed,
    Running,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CapabilityResult {
    pub request_id: String,
    pub status: CapabilityStatus,
    pub value: Option<serde_json::Value>,
    pub error: Option<CapabilityError>,
}

impl CapabilityResult {
    pub fn ok(request_id: impl Into<String>, value: serde_json::Value) -> Self {
        Self {
            request_id: request_id.into(),
            status: CapabilityStatus::Ok,
            value: Some(value),
            error: None,
        }
    }

    pub fn failed(
        request_id: impl Into<String>,
        class: CapabilityErrorClass,
        message: impl Into<String>,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            status: CapabilityStatus::Failed,
            value: None,
            error: Some(CapabilityError {
                class,
                message: message.into(),
            }),
        }
    }

    /// The request is in flight (query/cancel answer, or a duplicate id).
    pub fn running(request_id: impl Into<String>) -> Self {
        Self {
            request_id: request_id.into(),
            status: CapabilityStatus::Running,
            value: None,
            error: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_round_trips_and_uses_snake_case() {
        let request = CapabilityRequest {
            request_id: "r1".into(),
            project_id: 7,
            capability: "preview_navigate".into(),
            args: json!({"path": "a.rs"}),
            deadline_ms: 1_700_000_000_000,
            concurrency: CapabilityConcurrency::SerialPerProject,
            mutating: false,
            actor: None,
            session_id: None,
        };
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(value["concurrency"], "serial_per_project");
        assert_eq!(value["mutating"], false);
        let back: CapabilityRequest = serde_json::from_value(value).unwrap();
        assert_eq!(back, request);
        assert_eq!(
            serde_json::to_string(&CapabilityConcurrency::Parallel).unwrap(),
            "\"parallel\""
        );
    }

    #[test]
    fn failed_result_carries_a_typed_class() {
        let result = CapabilityResult::failed(
            "r1",
            CapabilityErrorClass::UnknownAfterDispatch,
            "provider went away",
        );
        let value = serde_json::to_value(&result).unwrap();
        assert_eq!(value["status"], "failed");
        assert_eq!(value["error"]["class"], "unknown_after_dispatch");
        assert!(value["value"].is_null());
        let back: CapabilityResult = serde_json::from_value(value).unwrap();
        assert_eq!(back, result);
    }

    #[test]
    fn ok_result_keeps_the_value_verbatim() {
        let value = json!({"accepted": true, "nested": [1, 2, 3]});
        let result = CapabilityResult::ok("r1", value.clone());
        let encoded = serde_json::to_value(&result).unwrap();
        assert_eq!(encoded["status"], "ok");
        assert_eq!(encoded["value"], value);
        assert!(encoded["error"].is_null());
    }

    #[test]
    fn error_class_new_variants_use_snake_case() {
        for (class, text) in [
            (CapabilityErrorClass::Denied, "\"denied\""),
            (
                CapabilityErrorClass::ApprovalTimeout,
                "\"approval_timeout\"",
            ),
        ] {
            assert_eq!(serde_json::to_string(&class).unwrap(), text);
            let back: CapabilityErrorClass = serde_json::from_str(text).unwrap();
            assert_eq!(back, class);
        }
    }

    #[test]
    fn session_id_is_optional_on_the_wire() {
        let old = r#"{"request_id":"r","project_id":1,"capability":"c","args":{},
            "deadline_ms":1,"concurrency":"parallel","mutating":false}"#;
        let mut request: CapabilityRequest = serde_json::from_str(old).unwrap();
        assert_eq!(request.session_id, None);
        assert!(
            serde_json::to_value(&request)
                .unwrap()
                .get("session_id")
                .is_none()
        );
        request.session_id = Some("s1".into());
        assert_eq!(serde_json::to_value(&request).unwrap()["session_id"], "s1");
    }

    #[test]
    fn request_without_actor_still_deserializes() {
        let old = json!({
            "request_id": "r1", "project_id": 7, "capability": "x",
            "args": {}, "deadline_ms": 1, "concurrency": "parallel", "mutating": false
        });
        let request: CapabilityRequest = serde_json::from_value(old).unwrap();
        assert_eq!(request.actor, None);
    }

    #[test]
    fn request_with_no_actor_does_not_emit_the_field() {
        let mut request = CapabilityRequest {
            request_id: "r1".into(),
            project_id: 7,
            capability: "x".into(),
            args: json!({}),
            deadline_ms: 1,
            concurrency: CapabilityConcurrency::Parallel,
            mutating: false,
            actor: None,
            session_id: None,
        };
        assert!(
            serde_json::to_value(&request)
                .unwrap()
                .get("actor")
                .is_none()
        );
        request.actor = Some("agent-1".into());
        assert_eq!(serde_json::to_value(&request).unwrap()["actor"], "agent-1");
    }
}
