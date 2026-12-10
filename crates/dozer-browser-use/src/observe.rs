//! v2 observation: fixed page script plus host-side identity and limits.
//!
//! The page returns only page-controlled facts (frame list, text, elements).
//! `target`, `document_id`, `snapshot_id` and the snapshot-scoped element refs
//! are stamped here so a page cannot claim another target or document.
//!
//! Same-origin iframe elements are not enumerated in this slice: only the main
//! frame is collected. Cross-origin frames are listed explicitly with
//! `status = "unavailable:cross_origin"` instead of being silently dropped.

use serde::Deserialize;

use crate::v2::{
    ActionV2, ElementInfoV2, ElementRefV2, FrameInfoV2, LimitsV2, ObservationV2, SchemaError,
    TargetRef, TextExcerptV2, TruncationV2, ViewportV2,
};

/// Host-owned identity for one observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservationSeed {
    pub target: TargetRef,
    pub document_id: String,
    pub snapshot_id: String,
    pub loading: bool,
}

impl ObservationSeed {
    pub fn new(
        target: TargetRef,
        document_id: impl Into<String>,
        snapshot_id: impl Into<String>,
        loading: bool,
    ) -> Result<Self, SchemaError> {
        let document_id = document_id.into();
        let snapshot_id = snapshot_id.into();
        if document_id.is_empty() || document_id.chars().count() > 256 {
            return Err(SchemaError::Invalid(
                "document_id must be 1..=256 characters".into(),
            ));
        }
        if snapshot_id.is_empty() || snapshot_id.chars().count() > 256 {
            return Err(SchemaError::Invalid(
                "snapshot_id must be 1..=256 characters".into(),
            ));
        }
        Ok(Self {
            target,
            document_id,
            snapshot_id,
            loading,
        })
    }
}

pub const MAIN_FRAME_ID: &str = "main";

/// How much of the page an observation should list. The wire default keeps the
/// historical behaviour (everything the page script returned); the MCP entry
/// point asks for visible, capped elements because an agent reads this text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservePolicy {
    pub visible_only: bool,
    pub max_elements: Option<u32>,
    pub max_text_chars: Option<u32>,
}

impl Default for ObservePolicy {
    fn default() -> Self {
        Self {
            visible_only: false,
            max_elements: None,
            max_text_chars: None,
        }
    }
}

impl ObservePolicy {
    /// The policy an `Observe` request asks for. Absent fields (and every other
    /// action) keep the historical behaviour, so the page script and the decoder
    /// are always built from the same request.
    pub fn from_action(action: &ActionV2) -> Self {
        match action {
            ActionV2::Observe {
                visible_only,
                max_elements,
                max_text_chars,
                ..
            } => Self {
                visible_only: visible_only.unwrap_or(false),
                max_elements: *max_elements,
                max_text_chars: *max_text_chars,
            },
            _ => Self::default(),
        }
    }
}

/// Whether the accessibility tree should be fetched with this request. Absent
/// means yes, which keeps older clients byte-identical.
pub fn include_accessibility(action: &ActionV2) -> bool {
    match action {
        ActionV2::Observe {
            include_accessibility,
            ..
        } => include_accessibility.unwrap_or(true),
        _ => true,
    }
}

/// Fixed observation expression for `Runtime.evaluate { returnByValue: true }`.
///
/// `snapshot_id` is stored with the page-realm ref map so a later locator can
/// reject refs from an older snapshot.
pub fn observation_script(limits: LimitsV2, snapshot_id: &str) -> String {
    observation_script_with(limits, snapshot_id, ObservePolicy::default())
}

/// [`observation_script`] for a caller that asked for less than the whole page.
/// `visible_only` goes into the page script so hidden elements are skipped
/// *before* its element cap: filtering afterwards would let hidden elements at
/// the top of the page use up the budget and hide visible ones below.
pub fn observation_script_with(
    limits: LimitsV2,
    snapshot_id: &str,
    policy: ObservePolicy,
) -> String {
    let limits = limits.clamped();
    // The page returns at most what the caller will keep: no point shipping 32 KB
    // of text across the wire to drop it in the decoder.
    let chars = policy
        .max_text_chars
        .map_or(limits.observation_chars, |cap| {
            limits.observation_chars.min((cap as usize).max(1))
        });
    let args = serde_json::json!({
        "observation_chars": chars,
        "observation_elements": limits.observation_elements,
        "visible_only": policy.visible_only,
    });
    let snapshot = serde_json::to_string(snapshot_id).expect("snapshot id");
    format!(
        "(function () {{\n{}\nreturn ({}) ({args}, {snapshot});\n}})()",
        include_str!("element_v2.js"),
        include_str!("observe_v2.js")
    )
}

#[derive(Debug, Deserialize)]
struct PageObservation {
    url: String,
    title: String,
    ready_state: String,
    viewport: PageViewport,
    #[serde(default)]
    frames: Vec<PageFrame>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    text_total: usize,
    #[serde(default)]
    elements: Vec<PageElement>,
    #[serde(default)]
    elements_total: usize,
}

#[derive(Debug, Deserialize)]
struct PageViewport {
    width: f64,
    height: f64,
    scroll_x: f64,
    scroll_y: f64,
}

#[derive(Debug, Deserialize)]
struct PageFrame {
    frame_id: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    is_main: bool,
    #[serde(default)]
    cross_origin: bool,
    #[serde(default)]
    oopif: bool,
    #[serde(default)]
    status: String,
}

#[derive(Debug, Deserialize)]
struct PageElement {
    node_id: String,
    #[serde(default)]
    frame_id: String,
    #[serde(default)]
    frame_document: String,
    #[serde(default)]
    role: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    tag: String,
    #[serde(default)]
    visible: bool,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    editable: bool,
}

fn pixels(value: f64) -> u32 {
    if value.is_finite() && value > 0.0 {
        value.round().min(u32::MAX as f64) as u32
    } else {
        0
    }
}

fn offset(value: f64) -> i32 {
    if value.is_finite() {
        value.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32
    } else {
        0
    }
}

fn invalid(message: impl Into<String>) -> SchemaError {
    SchemaError::Invalid(message.into())
}

/// Decode one page payload into a host-owned observation.
pub fn decode_observation(
    page_json: &str,
    seed: &ObservationSeed,
    limits: LimitsV2,
) -> Result<ObservationV2, SchemaError> {
    decode_observation_with(page_json, seed, limits, ObservePolicy::default())
}

/// [`decode_observation`] with the caller's choice of how much to list.
pub fn decode_observation_with(
    page_json: &str,
    seed: &ObservationSeed,
    limits: LimitsV2,
    policy: ObservePolicy,
) -> Result<ObservationV2, SchemaError> {
    let limits = limits.clamped();
    let page: PageObservation = serde_json::from_str(page_json)
        .map_err(|error| invalid(format!("observation payload is not valid JSON: {error}")))?;

    // The host decides the document; a page field with the same name is not part
    // of `PageObservation` and therefore cannot override the seed.
    if seed.document_id.is_empty() || seed.snapshot_id.is_empty() {
        return Err(invalid("observation identity must be set by the host"));
    }

    let mut frames = Vec::with_capacity(page.frames.len());
    let mut seen_main = false;
    let mut seen_ids = std::collections::HashSet::new();
    for frame in page.frames {
        let is_main = frame.is_main;
        let frame_id = if is_main {
            if seen_main {
                return Err(invalid(
                    "observation payload contains more than one main frame",
                ));
            }
            seen_main = true;
            MAIN_FRAME_ID.to_owned()
        } else {
            if frame.frame_id.is_empty() {
                return Err(invalid("observation frame has an empty frame_id"));
            }
            frame.frame_id
        };
        if !seen_ids.insert(frame_id.clone()) {
            return Err(invalid(format!("duplicate frame_id {frame_id}")));
        }
        frames.push(FrameInfoV2 {
            frame_id,
            parent_id: (!is_main).then(|| MAIN_FRAME_ID.to_owned()),
            url: frame.url,
            is_main,
            cross_origin: frame.cross_origin,
            oopif: frame.oopif,
            status: frame.status,
        });
    }
    if !seen_main {
        return Err(invalid("observation payload has no main frame"));
    }

    let mut truncated = Vec::new();
    let total_chars = page.text_total.max(page.text.chars().count());
    // `max_text_chars` can only lower the wire cap, like `max_elements`.
    let text_cap = policy
        .max_text_chars
        .map_or(limits.observation_chars, |cap| {
            limits.observation_chars.min(cap as usize)
        });
    let text_reason = if policy
        .max_text_chars
        .is_some_and(|cap| (cap as usize) < limits.observation_chars)
    {
        "max_text_chars"
    } else {
        "observation_chars"
    };
    let text: String = page.text.chars().take(text_cap).collect();
    let returned_chars = text.chars().count();
    let text_truncated = total_chars > returned_chars;
    if text_truncated {
        truncated.push(TruncationV2 {
            kind: "text".into(),
            total: total_chars,
            returned: returned_chars,
            reason: text_reason.into(),
        });
    }

    let elements_total = page.elements_total.max(page.elements.len());
    let frame_ids: std::collections::HashSet<&str> =
        frames.iter().map(|frame| frame.frame_id.as_str()).collect();
    // `max_elements` can only lower the wire cap; both are reported as a
    // truncation so a short list is never mistaken for a small page.
    let cap = policy
        .max_elements
        .map(|value| value as usize)
        .unwrap_or(usize::MAX)
        .min(limits.observation_elements);
    let mut node_ids = std::collections::HashSet::new();
    let mut elements = Vec::with_capacity(page.elements.len().min(cap));
    for element in page.elements {
        if element.node_id.is_empty() {
            return Err(invalid("observation element has an empty node_id"));
        }
        if !node_ids.insert(element.node_id.clone()) {
            return Err(invalid(format!(
                "duplicate element node_id {}",
                element.node_id
            )));
        }
        let frame_id = if element.frame_id.is_empty() {
            MAIN_FRAME_ID.to_owned()
        } else {
            element.frame_id
        };
        if !frame_ids.contains(frame_id.as_str()) {
            return Err(invalid(format!(
                "element references unknown frame {frame_id}"
            )));
        }
        // Main-frame documents use the host identity. Same-origin frame
        // elements add the frame id and the frame document token, so a frame
        // navigation invalidates old refs even when the main document is stable.
        let document_id = if frame_id == MAIN_FRAME_ID {
            seed.document_id.clone()
        } else {
            if element.frame_document.is_empty() {
                return Err(invalid(format!(
                    "iframe element in {frame_id} has no document token"
                )));
            }
            format!("{}:{frame_id}:{}", seed.document_id, element.frame_document)
        };
        elements.push(ElementInfoV2 {
            element: ElementRefV2 {
                target: seed.target.clone(),
                frame_id,
                document_id,
                snapshot_id: seed.snapshot_id.clone(),
                node_id: element.node_id,
            },
            role: element.role,
            name: element.name,
            tag: element.tag,
            visible: element.visible,
            enabled: element.enabled,
            editable: element.editable,
        });
    }
    // `visible_only` first (in document order), then the element cap. The
    // reported reason is whichever step actually dropped elements.
    let mut dropped_reason: Option<&'static str> = None;
    if policy.visible_only {
        let before = elements.len();
        elements.retain(|element| element.visible);
        if elements.len() != before {
            dropped_reason = Some("visible_only");
        }
    }
    if elements.len() > cap {
        elements.truncate(cap);
        dropped_reason = Some(
            if policy
                .max_elements
                .is_some_and(|value| (value as usize) <= limits.observation_elements)
            {
                "max_elements"
            } else {
                "observation_elements"
            },
        );
    }
    if elements_total > elements.len() {
        truncated.push(TruncationV2 {
            kind: "elements".into(),
            total: elements_total,
            returned: elements.len(),
            reason: dropped_reason.unwrap_or("observation_elements").into(),
        });
    }

    Ok(ObservationV2 {
        target: seed.target.clone(),
        frame_id: MAIN_FRAME_ID.to_owned(),
        document_id: seed.document_id.clone(),
        snapshot_id: seed.snapshot_id.clone(),
        url: page.url,
        title: page.title,
        loading: seed.loading || page.ready_state != "complete",
        viewport: ViewportV2 {
            width: pixels(page.viewport.width),
            height: pixels(page.viewport.height),
            scroll_x: offset(page.viewport.scroll_x),
            scroll_y: offset(page.viewport.scroll_y),
        },
        frames,
        text: Some(TextExcerptV2 {
            text,
            total_chars,
            returned_chars,
            truncated: text_truncated,
        }),
        elements,
        truncated,
        accessibility: Vec::new(),
        next_page: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed() -> ObservationSeed {
        ObservationSeed::new(
            TargetRef {
                target_id: "target-1".into(),
                generation: 3,
            },
            "doc-target-1-2",
            "snapshot-7",
            false,
        )
        .unwrap()
    }

    fn payload() -> serde_json::Value {
        serde_json::json!({
            "url": "http://127.0.0.1:8123/main.html",
            "title": "CEF Probe Main",
            "ready_state": "complete",
            "viewport": {"width": 1100, "height": 700, "scroll_x": 0, "scroll_y": 12},
            "frames": [
                {"frame_id": "main", "url": "http://127.0.0.1:8123/main.html",
                 "is_main": true, "cross_origin": false, "oopif": false, "status": "loaded"},
                {"frame_id": "frame-1", "url": "http://127.0.0.1:8123/frame.html",
                 "is_main": false, "cross_origin": false, "oopif": false, "status": "loaded"},
                {"frame_id": "frame-2", "url": "http://127.0.0.1:8124/cross.html",
                 "is_main": false, "cross_origin": true, "oopif": false,
                 "status": "unavailable:cross_origin"}
            ],
            "text": "可见正文",
            "text_total": 4,
            "elements": [
                {"node_id": "n1", "frame_id": "main", "role": "textbox", "name": "名字",
                 "tag": "input", "visible": true, "enabled": true, "editable": true},
                {"node_id": "n2", "frame_id": "frame-1", "frame_document": "frame-token",
                 "role": "button", "name": "Frame 按钮", "tag": "button",
                 "visible": true, "enabled": true, "editable": false}
            ],
            "elements_total": 2
        })
    }

    #[test]
    fn decodes_frames_text_and_host_stamped_refs() {
        let observation =
            decode_observation(&payload().to_string(), &seed(), LimitsV2::default()).unwrap();
        assert_eq!(observation.target.target_id, "target-1");
        assert_eq!(observation.document_id, "doc-target-1-2");
        assert_eq!(observation.snapshot_id, "snapshot-7");
        assert_eq!(observation.frames.len(), 3);
        assert!(observation.frames[0].is_main);
        assert_eq!(observation.frames[1].parent_id.as_deref(), Some("main"));
        assert!(observation.frames[2].cross_origin);
        assert_eq!(observation.frames[2].status, "unavailable:cross_origin");
        assert_eq!(observation.text.as_ref().unwrap().text, "可见正文");
        assert_eq!(observation.viewport.width, 1100);
        assert_eq!(observation.viewport.height, 700);
        assert_eq!(observation.viewport.scroll_y, 12);
        assert!(observation.truncated.is_empty());
        assert_eq!(observation.elements.len(), 2);
        let first = &observation.elements[0].element;
        assert_eq!(first.target.generation, 3);
        assert_eq!(first.frame_id, "main");
        assert_eq!(first.document_id, "doc-target-1-2");
        assert_eq!(first.snapshot_id, "snapshot-7");
        assert_eq!(first.node_id, "n1");
        let iframe = &observation.elements[1].element;
        assert_eq!(iframe.frame_id, "frame-1");
        assert_eq!(iframe.document_id, "doc-target-1-2:frame-1:frame-token");
    }

    #[test]
    fn applies_text_and_element_limits_with_truncation_records() {
        let mut page = payload();
        page["text"] = serde_json::json!("abcdefghij");
        page["text_total"] = serde_json::json!(10);
        let limits = LimitsV2 {
            observation_chars: 4,
            observation_elements: 1,
            screenshot_bytes: 1024,
        };
        let observation = decode_observation(&page.to_string(), &seed(), limits).unwrap();
        let text = observation.text.as_ref().unwrap();
        assert_eq!(text.text, "abcd");
        assert_eq!(text.total_chars, 10);
        assert_eq!(text.returned_chars, 4);
        assert!(text.truncated);
        assert_eq!(observation.elements.len(), 1);
        assert_eq!(
            observation
                .truncated
                .iter()
                .map(|t| t.kind.as_str())
                .collect::<Vec<_>>(),
            vec!["text", "elements"]
        );
    }

    #[test]
    fn page_cannot_override_document_identity() {
        let mut page = payload();
        page["document_id"] = serde_json::json!("page-controlled");
        page["snapshot_id"] = serde_json::json!("page-controlled");
        let observation =
            decode_observation(&page.to_string(), &seed(), LimitsV2::default()).unwrap();
        assert_eq!(observation.document_id, "doc-target-1-2");
        assert_eq!(observation.snapshot_id, "snapshot-7");
        assert_eq!(
            observation.elements[0].element.document_id,
            "doc-target-1-2"
        );
    }

    #[test]
    fn rejects_payloads_without_a_main_frame() {
        let mut page = payload();
        page["frames"] = serde_json::json!([]);
        assert!(decode_observation(&page.to_string(), &seed(), LimitsV2::default()).is_err());
    }

    #[test]
    fn max_text_chars_lowers_the_excerpt_and_says_why() {
        let mut page = payload();
        page["text"] = serde_json::json!("abcdefghijklmnopqrstuvwxyz");
        page["text_total"] = serde_json::json!(26);
        let policy = ObservePolicy {
            max_text_chars: Some(10),
            ..ObservePolicy::default()
        };
        let observation =
            decode_observation_with(&page.to_string(), &seed(), LimitsV2::default(), policy)
                .unwrap();
        let text = observation.text.expect("text excerpt");
        assert_eq!(text.text, "abcdefghij");
        assert_eq!((text.returned_chars, text.total_chars), (10, 26));
        assert!(text.truncated);
        let record = observation
            .truncated
            .iter()
            .find(|record| record.kind == "text")
            .expect("text truncation");
        assert_eq!((record.total, record.returned), (26, 10));
        assert_eq!(record.reason, "max_text_chars");

        // Without the option the wire cap still applies, with its old reason.
        let limits = LimitsV2 {
            observation_chars: 5,
            ..LimitsV2::default()
        };
        let observation =
            decode_observation_with(&page.to_string(), &seed(), limits, ObservePolicy::default())
                .unwrap();
        let record = observation
            .truncated
            .iter()
            .find(|record| record.kind == "text")
            .unwrap();
        assert_eq!(record.reason, "observation_chars");
    }

    #[test]
    fn max_text_chars_cannot_raise_the_wire_cap() {
        let mut page = payload();
        page["text"] = serde_json::json!("abcdefghij");
        page["text_total"] = serde_json::json!(10);
        let limits = LimitsV2 {
            observation_chars: 4,
            ..LimitsV2::default()
        };
        let policy = ObservePolicy {
            max_text_chars: Some(1000),
            ..ObservePolicy::default()
        };
        let observation =
            decode_observation_with(&page.to_string(), &seed(), limits, policy).unwrap();
        assert_eq!(observation.text.unwrap().returned_chars, 4);
        assert_eq!(
            observation
                .truncated
                .iter()
                .find(|record| record.kind == "text")
                .unwrap()
                .reason,
            "observation_chars"
        );
    }

    #[test]
    fn the_page_script_is_asked_for_no_more_text_than_the_policy_allows() {
        let policy = ObservePolicy {
            max_text_chars: Some(300),
            ..ObservePolicy::default()
        };
        let script = observation_script_with(LimitsV2::default(), "snapshot-1", policy);
        assert!(script.contains("\"observation_chars\":300"), "{script}");
        let script =
            observation_script_with(LimitsV2::default(), "snapshot-1", ObservePolicy::default());
        assert!(script.contains("\"observation_chars\":32768"));
    }

    #[test]
    fn visible_only_and_max_elements_bound_the_listing() {
        let mut page = payload();
        let elements: Vec<serde_json::Value> = (0..200)
            .map(|n| {
                serde_json::json!({
                    "node_id": format!("n{n}"),
                    "frame_id": "main",
                    "role": if n % 20 < 3 { "" } else { "button" },
                    "name": if n % 20 < 3 { String::new() } else { format!("按钮 {n}") },
                    "tag": "button",
                    // 80 of the 200 are invisible, spread through the page.
                    "visible": n % 5 >= 2,
                    "enabled": true,
                    "editable": false,
                })
            })
            .collect();
        page["elements"] = serde_json::json!(elements);
        page["elements_total"] = serde_json::json!(200);

        let policy = ObservePolicy {
            visible_only: true,
            max_elements: Some(50),
            max_text_chars: None,
        };
        let observation =
            decode_observation_with(&page.to_string(), &seed(), LimitsV2::default(), policy)
                .unwrap();
        assert_eq!(observation.elements.len(), 50);
        assert!(observation.elements.iter().all(|element| element.visible));
        let truncated = observation
            .truncated
            .iter()
            .find(|record| record.kind == "elements")
            .expect("elements truncation");
        assert_eq!(truncated.total, 200);
        assert_eq!(truncated.returned, 50);
        assert_eq!(truncated.reason, "max_elements");

        // Visibility dropped 80, but the cap is what stopped the list at 50.
        let policy = ObservePolicy {
            visible_only: true,
            max_elements: None,
            max_text_chars: None,
        };
        let observation =
            decode_observation_with(&page.to_string(), &seed(), LimitsV2::default(), policy)
                .unwrap();
        assert_eq!(observation.elements.len(), 120);
        let truncated = observation
            .truncated
            .iter()
            .find(|record| record.kind == "elements")
            .unwrap();
        assert_eq!(truncated.returned, 120);
        assert_eq!(truncated.reason, "visible_only");

        // The default policy keeps the historical list.
        let observation = decode_observation_with(
            &page.to_string(),
            &seed(),
            LimitsV2::default(),
            ObservePolicy::default(),
        )
        .unwrap();
        assert_eq!(observation.elements.len(), 200);
        assert!(
            observation
                .truncated
                .iter()
                .all(|record| record.kind != "elements")
        );
    }

    #[test]
    fn script_embeds_clamped_limits() {
        let script = observation_script(
            LimitsV2 {
                observation_chars: 10,
                observation_elements: 5,
                screenshot_bytes: 1,
            },
            "snapshot-7",
        );
        assert!(script.starts_with("(function () {"), "{script}");
        assert!(script.contains("function (limits, snapshotId)"));
        assert!(script.contains("function roleOf(el)"));
        assert!(script.contains("\"observation_chars\":10"));
        assert!(script.contains("\"observation_elements\":5"));
        assert!(script.contains("shadowRoot"));
        assert!(script.contains("\"snapshot-7\""));
        // The historical script does not filter: older callers keep their output.
        assert!(script.contains("\"visible_only\":false"));
    }

    /// The page script must hear `visible_only` so it filters before its own cap.
    #[test]
    fn script_carries_the_visibility_policy() {
        let policy = ObservePolicy {
            visible_only: true,
            max_elements: Some(10),
            max_text_chars: None,
        };
        let script = observation_script_with(LimitsV2::default(), "snapshot-8", policy);
        assert!(script.contains("\"visible_only\":true"), "{script}");
    }

    /// One place turns a request into the policy, so the script and the decoder
    /// cannot disagree about what was asked for.
    #[test]
    fn policy_and_accessibility_come_from_the_observe_action() {
        use crate::v2::ActionV2;
        let action = ActionV2::Observe {
            all_frames: true,
            include_shadow_dom: true,
            page: None,
            visible_only: Some(true),
            max_elements: Some(40),
            include_accessibility: Some(false),
            max_text_chars: Some(2000),
        };
        let policy = ObservePolicy::from_action(&action);
        assert!(policy.visible_only);
        assert_eq!(policy.max_elements, Some(40));
        assert_eq!(policy.max_text_chars, Some(2000));
        assert!(!include_accessibility(&action));

        // Absent fields keep the historical behaviour; other actions too.
        let legacy = ActionV2::Observe {
            all_frames: false,
            include_shadow_dom: false,
            page: None,
            visible_only: None,
            max_elements: None,
            include_accessibility: None,
            max_text_chars: None,
        };
        assert_eq!(
            ObservePolicy::from_action(&legacy),
            ObservePolicy::default()
        );
        assert!(include_accessibility(&legacy));
        assert_eq!(
            ObservePolicy::from_action(&ActionV2::Reload),
            ObservePolicy::default()
        );
        assert!(include_accessibility(&ActionV2::Reload));
    }
}
