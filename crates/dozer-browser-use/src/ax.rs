//! CEF/CDP accessibility tree decoding.
//!
//! `Accessibility.getFullAXTree` is a host-side CDP call; this module only turns
//! the reply into a bounded, typed node list that can be attached to a v2
//! observation. It never trusts page-supplied accessibility data.

use serde::Deserialize;

use crate::v2::{AxNodeV2, ObservationV2, SchemaError};

pub const MAX_AX_NODES: usize = 500;

#[derive(Debug, Deserialize)]
struct AxReply {
    #[serde(default)]
    nodes: Vec<RawAxNode>,
}

#[derive(Debug, Deserialize)]
struct RawAxNode {
    #[serde(default)]
    ignored: bool,
    #[serde(default)]
    role: Option<RawAxValue>,
    #[serde(default)]
    name: Option<RawAxValue>,
    #[serde(default, rename = "backendDOMNodeId")]
    backend_dom_node_id: Option<i64>,
    #[serde(default)]
    properties: Vec<RawAxProperty>,
}

#[derive(Debug, Deserialize)]
struct RawAxValue {
    #[serde(default)]
    value: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct RawAxProperty {
    #[serde(default)]
    name: String,
    #[serde(default)]
    value: Option<RawAxValue>,
}

fn value_string(value: Option<RawAxValue>) -> String {
    match value.map(|value| value.value) {
        Some(serde_json::Value::String(text)) => text,
        Some(serde_json::Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn property_flag(properties: &[RawAxProperty], name: &str) -> Option<bool> {
    properties
        .iter()
        .find(|property| property.name == name)
        .and_then(|property| {
            property
                .value
                .as_ref()
                .and_then(|value| value.value.as_bool())
        })
}

fn invalid(message: impl Into<String>) -> SchemaError {
    SchemaError::Invalid(message.into())
}

/// Decode a full CDP reply or its `{ "nodes": [...] }` payload.
pub fn decode_ax_tree(raw: &str, max_nodes: usize) -> Result<Vec<AxNodeV2>, SchemaError> {
    let value: serde_json::Value = serde_json::from_str(raw)
        .map_err(|error| invalid(format!("AX reply is not valid JSON: {error}")))?;
    let nodes = value
        .pointer("/result/nodes")
        .or_else(|| value.get("nodes"))
        .ok_or_else(|| invalid("AX reply has no nodes"))?;
    let reply: AxReply = serde_json::from_value(serde_json::json!({ "nodes": nodes }))
        .map_err(|error| invalid(format!("AX nodes are malformed: {error}")))?;
    let limit = max_nodes.clamp(1, MAX_AX_NODES);
    let mut out = Vec::with_capacity(reply.nodes.len().min(limit));
    for node in reply.nodes.into_iter().take(limit) {
        let role = value_string(node.role);
        let name = value_string(node.name);
        if role.is_empty() && name.is_empty() && !node.ignored {
            continue;
        }
        out.push(AxNodeV2 {
            role,
            name,
            ignored: node.ignored,
            backend_dom_node_id: node.backend_dom_node_id,
            disabled: property_flag(&node.properties, "disabled"),
            focused: property_flag(&node.properties, "focused"),
            editable: property_flag(&node.properties, "editable"),
        });
    }
    Ok(out)
}

/// Attach AX nodes to an already-decoded observation.
pub fn attach_accessibility(
    observation: &mut ObservationV2,
    raw: &str,
    max_nodes: usize,
) -> Result<(), SchemaError> {
    observation.accessibility = decode_ax_tree(raw, max_nodes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> serde_json::Value {
        serde_json::json!({
            "result": {
                "nodes": [
                    {"nodeId": "1", "ignored": false,
                     "role": {"type": "role", "value": "button"},
                     "name": {"type": "computedString", "value": "提交"},
                     "backendDOMNodeId": 12,
                     "properties": [
                        {"name": "focused", "value": {"type": "booleanOrUndefined", "value": true}},
                        {"name": "disabled", "value": {"type": "booleanOrUndefined", "value": false}}
                     ]},
                    {"nodeId": "2", "ignored": false,
                     "role": {"type": "role", "value": "textbox"},
                     "name": {"type": "computedString", "value": "名字"},
                     "backendDOMNodeId": 13,
                     "properties": [
                        {"name": "editable", "value": {"type": "booleanOrUndefined", "value": true}}
                     ]},
                    {"nodeId": "3", "ignored": true,
                     "role": {"type": "role", "value": "generic"},
                     "name": {"type": "computedString", "value": ""}}
                ]
            }
        })
    }

    #[test]
    fn decodes_roles_names_and_states() {
        let nodes = decode_ax_tree(&sample().to_string(), MAX_AX_NODES).unwrap();
        assert_eq!(nodes.len(), 3);
        assert_eq!(nodes[0].role, "button");
        assert_eq!(nodes[0].name, "提交");
        assert_eq!(nodes[0].backend_dom_node_id, Some(12));
        assert_eq!(nodes[0].focused, Some(true));
        assert_eq!(nodes[0].disabled, Some(false));
        assert_eq!(nodes[1].role, "textbox");
        assert_eq!(nodes[1].name, "名字");
        assert_eq!(nodes[1].editable, Some(true));
        assert!(nodes[2].ignored);
    }

    #[test]
    fn accepts_the_inner_nodes_payload_and_caps_the_result() {
        let inner = serde_json::json!({ "nodes": sample()["result"]["nodes"].clone() });
        let capped = decode_ax_tree(&inner.to_string(), 2).unwrap();
        assert_eq!(capped.len(), 2);
    }

    #[test]
    fn rejects_replies_without_nodes() {
        let error = decode_ax_tree(r#"{"result":{}}"#, 10).unwrap_err();
        assert!(error.to_string().contains("no nodes"));
        assert!(decode_ax_tree("not json", 10).is_err());
    }

    #[test]
    fn attaches_to_an_observation() {
        let target = crate::v2::TargetRef {
            target_id: "target-1".into(),
            generation: 1,
        };
        let seed = crate::observe::ObservationSeed::new(target, "doc-1", "snap-1", false).unwrap();
        let page = serde_json::json!({
            "url": "http://example.test/",
            "title": "t",
            "ready_state": "complete",
            "viewport": {"width": 10, "height": 10, "scroll_x": 0, "scroll_y": 0},
            "frames": [{"frame_id": "main", "url": "http://example.test/", "is_main": true,
                        "cross_origin": false, "oopif": false, "status": "loaded"}],
            "text": "", "text_total": 0, "elements": [], "elements_total": 0
        });
        let mut observation = crate::observe::decode_observation(
            &page.to_string(),
            &seed,
            crate::v2::LimitsV2::default(),
        )
        .unwrap();
        attach_accessibility(&mut observation, &sample().to_string(), 10).unwrap();
        assert_eq!(observation.accessibility.len(), 3);
        assert_eq!(observation.accessibility[0].name, "提交");
    }
}
