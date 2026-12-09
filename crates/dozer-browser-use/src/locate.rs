//! v2 locator resolution with snapshot-bound element refs.
//!
//! The page resolves exactly one element and reports its viewport center and
//! accessibility-ish facts; the host validates the ref identity against the
//! current target/document before any side effect. Engine input itself lives in
//! the host (CDP `Input.*`), not in this script.

use serde::Deserialize;

use crate::v2::LocatorV2;

/// Fixed locator expression for `Runtime.evaluate { returnByValue: true }`.
pub fn locator_script(locator: &LocatorV2, snapshot_id: &str) -> String {
    locator_script_for(locator, snapshot_id, None)
}

/// `intent = Some("fill")` also checks writability and focuses/selects the
/// element so the host's `Input.insertText` replaces the selection.
pub fn locator_script_for(locator: &LocatorV2, snapshot_id: &str, intent: Option<&str>) -> String {
    let locator = serde_json::to_string(locator).expect("serialize locator");
    let snapshot = serde_json::to_string(snapshot_id).expect("snapshot id");
    let intent = serde_json::to_string(&intent).expect("intent");
    format!(
        "(function () {{\n{}\nreturn ({}) ({locator}, {snapshot}, {intent});\n}})()",
        include_str!("element_v2.js"),
        include_str!("locator_v2.js")
    )
}

/// Validate a ref locator against the snapshot it was observed in.
pub fn validate_ref(
    locator: &LocatorV2,
    target: &crate::v2::TargetRef,
    frame_id: &str,
    document_id: &str,
    snapshot_id: &str,
) -> Result<(), LocatorError> {
    let LocatorV2::ElementRef { element } = locator else {
        return Ok(());
    };
    element
        .validate_for(target, frame_id, document_id)
        .map_err(|mismatch| LocatorError {
            code: "stale_element".into(),
            message: format!("element ref was observed for a different {mismatch}"),
        })?;
    if element.snapshot_id != snapshot_id {
        return Err(LocatorError {
            code: "stale_snapshot".into(),
            message: "element ref belongs to an older snapshot; observe again".into(),
        });
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocatedTarget {
    pub node_id: Option<String>,
    pub role: String,
    pub name: String,
    pub tag: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub editable: bool,
    /// Current checked state for `input[type=checkbox|radio]` (`check` intent).
    pub checked: bool,
    /// Available option values for a `<select>` (`select` intent).
    pub options: Vec<String>,
    /// Currently selected option values (`select` intent).
    pub values: Vec<String>,
    /// Whether a `<select>` accepts multiple values (`select` intent).
    pub multiple: bool,
    /// Unique CSS path used to re-find a `<select>` for the value change.
    pub selector: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocatorError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Deserialize)]
struct PageLocator {
    ok: bool,
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    role: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    tag: String,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    #[serde(default)]
    width: f64,
    #[serde(default)]
    height: f64,
    #[serde(default)]
    editable: bool,
    #[serde(default)]
    checked: bool,
    #[serde(default)]
    options: Vec<String>,
    #[serde(default)]
    values: Vec<String>,
    #[serde(default)]
    multiple: bool,
    #[serde(default)]
    selector: String,
}

/// Decode one locator payload. Errors keep the page's bounded error code.
pub fn decode_locator_result(raw: &str) -> Result<LocatedTarget, LocatorError> {
    let page: PageLocator = serde_json::from_str(raw).map_err(|error| LocatorError {
        code: "invalid_result".into(),
        message: format!("locator payload is not valid JSON: {error}"),
    })?;
    if !page.ok {
        return Err(LocatorError {
            code: if page.code.is_empty() {
                "script_error".into()
            } else {
                page.code
            },
            message: if page.message.is_empty() {
                "locator failed".into()
            } else {
                page.message
            },
        });
    }
    if !page.x.is_finite() || !page.y.is_finite() {
        return Err(LocatorError {
            code: "invalid_result".into(),
            message: "locator payload has no finite click point".into(),
        });
    }
    Ok(LocatedTarget {
        node_id: page.node_id.filter(|node| !node.is_empty()),
        role: page.role,
        name: page.name,
        tag: page.tag,
        x: page.x,
        y: page.y,
        width: page.width,
        height: page.height,
        editable: page.editable,
        checked: page.checked,
        options: page.options,
        values: page.values,
        multiple: page.multiple,
        selector: page.selector,
    })
}

/// Fixed script that applies a `<select>` value change to the element a
/// `select` locator resolved. `selector` comes from that locator reply; the
/// script re-finds the element, sets `option.selected` and dispatches the
/// `input`/`change` events a user selection would produce. This is the
/// select-control semantics, not a generic synthetic-input fallback.
pub fn select_option_script(selector: &str, values: &[String]) -> String {
    let selector = serde_json::to_string(selector).expect("serialize selector");
    let values = serde_json::to_string(values).expect("serialize values");
    format!(
        "({})({selector}, {values})",
        include_str!("select_option.js")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v2::{ElementRefV2, TargetRef};

    fn target() -> TargetRef {
        TargetRef {
            target_id: "target-1".into(),
            generation: 2,
        }
    }

    fn element_ref(snapshot: &str) -> ElementRefV2 {
        ElementRefV2 {
            target: target(),
            frame_id: "main".into(),
            document_id: "doc-1".into(),
            snapshot_id: snapshot.into(),
            node_id: "n1".into(),
        }
    }

    #[test]
    fn refs_are_bound_to_target_document_and_snapshot() {
        let locator = LocatorV2::ElementRef {
            element: element_ref("snap-1"),
        };
        validate_ref(&locator, &target(), "main", "doc-1", "snap-1").unwrap();
        let stale = validate_ref(&locator, &target(), "main", "doc-1", "snap-2").unwrap_err();
        assert_eq!(stale.code, "stale_snapshot");
        let document = validate_ref(&locator, &target(), "main", "doc-2", "snap-1").unwrap_err();
        assert_eq!(document.code, "stale_element");
        let generation = validate_ref(
            &locator,
            &TargetRef {
                generation: 3,
                ..target()
            },
            "main",
            "doc-1",
            "snap-1",
        )
        .unwrap_err();
        assert_eq!(generation.code, "stale_element");
    }

    #[test]
    fn decodes_resolved_targets_and_bounded_errors() {
        let target = decode_locator_result(
            r#"{"ok":true,"node_id":"n1","role":"button","name":"Shadow 按钮","tag":"button","x":12,"y":34,"editable":false}"#,
        )
        .unwrap();
        assert_eq!(target.node_id.as_deref(), Some("n1"));
        assert_eq!(target.role, "button");
        assert_eq!(target.name, "Shadow 按钮");
        assert_eq!(target.tag, "button");
        assert_eq!((target.x, target.y), (12.0, 34.0));
        assert!(!target.editable);

        let error = decode_locator_result(
            r#"{"ok":false,"code":"ambiguous_target","message":"two matches"}"#,
        )
        .unwrap_err();
        assert_eq!(error.code, "ambiguous_target");
        assert_eq!(error.message, "two matches");
    }

    #[test]
    fn decodes_optional_node_ids_and_rejects_non_json() {
        assert_eq!(
            decode_locator_result(r#"{"ok":true,"x":0,"y":1}"#)
                .unwrap()
                .node_id,
            None
        );
        assert_eq!(
            decode_locator_result("not json").unwrap_err().code,
            "invalid_result"
        );
    }

    #[test]
    fn decodes_check_and_select_state() {
        let check = decode_locator_result(
            r#"{"ok":true,"role":"checkbox","tag":"input","x":1,"y":2,"width":10,"height":10,"checked":true}"#,
        )
        .unwrap();
        assert!(check.checked);

        let select = decode_locator_result(
            r#"{"ok":true,"role":"combobox","tag":"select","x":1,"y":2,"options":["a","b"],"values":["b"],"multiple":false,"selector":"body > select:nth-of-type(1)"}"#,
        )
        .unwrap();
        assert_eq!(select.options, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(select.values, vec!["b".to_string()]);
        assert!(!select.multiple);
        assert_eq!(select.selector, "body > select:nth-of-type(1)");
    }

    #[test]
    fn select_script_embeds_revalidated_selector_and_values() {
        let script = select_option_script("body > select:nth-of-type(1)", &["b".to_string()]);
        assert!(script.starts_with("(function (selector, values)"));
        assert!(script.contains("\"body > select:nth-of-type(1)\""));
        assert!(script.contains("\"b\""));
        assert!(script.contains("dispatchEvent(new Event('change'"));
    }

    #[test]
    fn script_embeds_locator_kind_and_snapshot() {
        let locator = LocatorV2::Css {
            selector: "#submit".into(),
        };
        let script = locator_script(&locator, "snap-1");
        assert!(script.starts_with("(function () {"), "{script}");
        assert!(script.contains("function (locator, snapshotId, intent)"));
        assert!(script.contains("function roleOf(el)"));
        assert!(script.contains("\"kind\":\"css\""));
        assert!(script.contains("\"snap-1\""));
        assert!(script.contains("stale_snapshot"));
        assert!(script.contains("stale_element"));

        let fill = locator_script_for(&locator, "snap-1", Some("fill"));
        assert!(fill.contains("\"fill\""));
        assert!(fill.contains("unsupported_element"));
        assert!(locator_script_for(&locator, "snap-1", None).contains("null"));
    }
}
