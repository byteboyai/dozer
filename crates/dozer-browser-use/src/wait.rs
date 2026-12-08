//! Conditional wait (`browser_v2_wait`): the pure half.
//!
//! A wait is a read. The host polls the page on a timer; every tick re-queries
//! the locator from scratch (never a remembered node), so a DOM that was
//! replaced wholesale is still found. Nothing here touches the engine: this
//! module builds the probe scripts, decodes their replies and decides whether a
//! condition holds, so the decisions are testable without a browser.

use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::locate::{LocatorError, locator_script_for};
use crate::v2::{LocatorV2, WaitConditionV2};

/// Poll interval between two condition checks.
pub const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// What the page said about the located element on one tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementProbe {
    pub visible: bool,
    pub text: String,
}

/// The verdict of one tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitStep {
    Satisfied,
    /// Not yet; poll again until the deadline.
    Pending,
    /// The wait can never succeed (ambiguous locator, broken page script).
    Failed {
        code: String,
        message: String,
    },
}

/// Locator expression for one poll tick. It resolves the locator afresh each
/// time and reports presence/visibility/text without scrolling or focusing.
pub fn element_probe_script(locator: &LocatorV2) -> String {
    locator_script_for(locator, "", Some("probe"))
}

/// Page-level probe: the live URL and `document.readyState`.
pub const PAGE_PROBE_SCRIPT: &str =
    "JSON.stringify({ok:true,url:String(location.href),ready:String(document.readyState)})";

#[derive(Deserialize)]
struct PageElementProbe {
    ok: bool,
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    visible: bool,
    #[serde(default)]
    text: String,
}

/// Decode an element probe reply. `Ok(None)` means the locator matched nothing
/// right now, which is a normal state while waiting.
pub fn decode_element_probe(raw: &str) -> Result<Option<ElementProbe>, LocatorError> {
    let page: PageElementProbe = serde_json::from_str(raw).map_err(|error| LocatorError {
        code: "invalid_result".into(),
        message: format!("probe payload is not valid JSON: {error}"),
    })?;
    if !page.ok {
        if page.code == "not_found" {
            return Ok(None);
        }
        return Err(LocatorError {
            code: if page.code.is_empty() {
                "script_error".into()
            } else {
                page.code
            },
            message: if page.message.is_empty() {
                "probe failed".into()
            } else {
                page.message
            },
        });
    }
    Ok(Some(ElementProbe {
        visible: page.visible,
        text: page.text,
    }))
}

#[derive(Deserialize)]
struct PagePageProbe {
    #[serde(default)]
    url: String,
    #[serde(default)]
    ready: String,
}

/// Decode a page probe reply into `(url, ready_state)`.
pub fn decode_page_probe(raw: &str) -> Result<(String, String), LocatorError> {
    let page: PagePageProbe = serde_json::from_str(raw).map_err(|error| LocatorError {
        code: "invalid_result".into(),
        message: format!("probe payload is not valid JSON: {error}"),
    })?;
    Ok((page.url, page.ready))
}

/// Decide an element condition from one probe. A missing element is "not
/// visible" for `element_hidden` and simply "not yet" for the other two.
pub fn element_wait_step(
    condition: &WaitConditionV2,
    probe: Result<Option<ElementProbe>, LocatorError>,
) -> WaitStep {
    let probe = match probe {
        Ok(probe) => probe,
        Err(error) => {
            return WaitStep::Failed {
                code: error.code,
                message: error.message,
            };
        }
    };
    let holds = match (condition, probe) {
        (WaitConditionV2::ElementVisible { .. }, Some(probe)) => probe.visible,
        (WaitConditionV2::ElementVisible { .. }, None) => false,
        (WaitConditionV2::ElementHidden { .. }, Some(probe)) => !probe.visible,
        (WaitConditionV2::ElementHidden { .. }, None) => true,
        (WaitConditionV2::TextContains { text, .. }, Some(probe)) => probe.text.contains(text),
        (WaitConditionV2::TextContains { .. }, None) => false,
        _ => {
            return WaitStep::Failed {
                code: "invalid_params".into(),
                message: "not an element condition".into(),
            };
        }
    };
    if holds {
        WaitStep::Satisfied
    } else {
        WaitStep::Pending
    }
}

/// Decide a page condition from the live URL and ready state.
pub fn page_wait_step(condition: &WaitConditionV2, url: &str, ready: &str) -> WaitStep {
    let holds = match condition {
        WaitConditionV2::UrlMatches { pattern } => url_pattern_matches(pattern, url),
        WaitConditionV2::DocumentReady { state } => match state.as_str() {
            "interactive" => matches!(ready, "interactive" | "complete"),
            "complete" => ready == "complete",
            _ => {
                return WaitStep::Failed {
                    code: "invalid_params".into(),
                    message: "state must be interactive or complete".into(),
                };
            }
        },
        _ => {
            return WaitStep::Failed {
                code: "invalid_params".into(),
                message: "not a page condition".into(),
            };
        }
    };
    if holds {
        WaitStep::Satisfied
    } else {
        WaitStep::Pending
    }
}

/// `*` is a wildcard matching any run of characters and the whole URL must
/// match; a pattern without `*` is a substring test.
pub fn url_pattern_matches(pattern: &str, url: &str) -> bool {
    if !pattern.contains('*') {
        return url.contains(pattern);
    }
    let parts: Vec<&str> = pattern.split('*').collect();
    let first = parts[0];
    let last = parts[parts.len() - 1];
    if !url.starts_with(first) || !url.ends_with(last) || url.len() < first.len() + last.len() {
        return false;
    }
    let end = url.len() - last.len();
    let mut at = first.len();
    for middle in &parts[1..parts.len() - 1] {
        if middle.is_empty() {
            continue;
        }
        match url[at..end].find(middle) {
            Some(found) => at += found + middle.len(),
            None => return false,
        }
    }
    true
}

/// Where a pending wait stands on a timer tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitTick {
    /// The deadline passed: report `timeout`; never poll again.
    Expired,
    /// A poll is due now.
    PollNow,
    /// Sleep until `next_poll`.
    Sleep,
}

/// Decide what a wait should do at `now`. The deadline wins over a due poll, so
/// a wait never starts a poll after its budget ran out.
pub fn wait_tick(now: Instant, deadline: Instant, next_poll: Instant) -> WaitTick {
    if now >= deadline {
        WaitTick::Expired
    } else if now >= next_poll {
        WaitTick::PollNow
    } else {
        WaitTick::Sleep
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v2::ActionTargetV2;

    fn target() -> ActionTargetV2 {
        ActionTargetV2 {
            frame: "main".into(),
            locator: LocatorV2::Css {
                selector: "#late".into(),
            },
        }
    }

    fn probe(visible: bool, text: &str) -> Result<Option<ElementProbe>, LocatorError> {
        Ok(Some(ElementProbe {
            visible,
            text: text.into(),
        }))
    }

    #[test]
    fn wait_poll_stops_at_deadline_and_reports_timeout() {
        let start = Instant::now();
        let deadline = start + Duration::from_millis(300);
        assert_eq!(wait_tick(start, deadline, start), WaitTick::PollNow);
        assert_eq!(
            wait_tick(start, deadline, start + WAIT_POLL_INTERVAL),
            WaitTick::Sleep
        );
        // At the deadline even a due poll is not started.
        assert_eq!(wait_tick(deadline, deadline, start), WaitTick::Expired);
        assert_eq!(
            wait_tick(deadline + Duration::from_secs(5), deadline, start),
            WaitTick::Expired
        );
    }

    #[test]
    fn wait_element_visible_requeries_locator_each_tick() {
        let condition = WaitConditionV2::ElementVisible { target: target() };
        // The probe script is built from the locator alone: no remembered node
        // or snapshot, so a replaced DOM is found again on the next tick.
        let script = element_probe_script(&target().locator);
        assert!(script.contains("\"kind\":\"css\""), "{script}");
        assert!(script.contains("\"probe\""), "{script}");
        assert!(!script.contains("node_id\":\"n"), "{script}");
        // Tick 1: nothing yet. Tick 2: the old node vanished (replacement in
        // progress). Tick 3: the new node is there and visible.
        assert_eq!(element_wait_step(&condition, Ok(None)), WaitStep::Pending);
        assert_eq!(
            element_wait_step(&condition, probe(false, "")),
            WaitStep::Pending
        );
        assert_eq!(
            element_wait_step(&condition, probe(true, "new")),
            WaitStep::Satisfied
        );
    }

    #[test]
    fn hidden_holds_for_a_missing_element_and_text_needs_the_text() {
        let hidden = WaitConditionV2::ElementHidden { target: target() };
        assert_eq!(element_wait_step(&hidden, Ok(None)), WaitStep::Satisfied);
        assert_eq!(
            element_wait_step(&hidden, probe(true, "x")),
            WaitStep::Pending
        );
        let text = WaitConditionV2::TextContains {
            target: target(),
            text: "done".into(),
        };
        assert_eq!(
            element_wait_step(&text, probe(true, "almost")),
            WaitStep::Pending
        );
        assert_eq!(
            element_wait_step(&text, probe(true, "all done now")),
            WaitStep::Satisfied
        );
        assert_eq!(element_wait_step(&text, Ok(None)), WaitStep::Pending);
    }

    #[test]
    fn an_ambiguous_locator_fails_instead_of_polling_forever() {
        let condition = WaitConditionV2::ElementVisible { target: target() };
        let error = decode_element_probe(
            r#"{"ok":false,"code":"ambiguous_target","message":"Locator must resolve exactly one element"}"#,
        );
        assert!(matches!(
            element_wait_step(&condition, error),
            WaitStep::Failed { ref code, .. } if code == "ambiguous_target"
        ));
        assert_eq!(
            decode_element_probe(r#"{"ok":false,"code":"not_found","message":"x"}"#),
            Ok(None)
        );
    }

    #[test]
    fn page_conditions_follow_url_and_ready_state() {
        let url = WaitConditionV2::UrlMatches {
            pattern: "*/done?ok=1".into(),
        };
        assert_eq!(
            page_wait_step(&url, "http://h/start", "complete"),
            WaitStep::Pending
        );
        assert_eq!(
            page_wait_step(&url, "http://h/done?ok=1", "complete"),
            WaitStep::Satisfied
        );
        let interactive = WaitConditionV2::DocumentReady {
            state: "interactive".into(),
        };
        assert_eq!(
            page_wait_step(&interactive, "u", "loading"),
            WaitStep::Pending
        );
        assert_eq!(
            page_wait_step(&interactive, "u", "complete"),
            WaitStep::Satisfied
        );
        let complete = WaitConditionV2::DocumentReady {
            state: "complete".into(),
        };
        assert_eq!(
            page_wait_step(&complete, "u", "interactive"),
            WaitStep::Pending
        );
    }

    #[test]
    fn url_patterns_are_substrings_or_anchored_globs() {
        assert!(url_pattern_matches("done", "http://h/done?x"));
        assert!(!url_pattern_matches("gone", "http://h/done?x"));
        assert!(url_pattern_matches("http://h/*", "http://h/a/b"));
        assert!(url_pattern_matches("*/b", "http://h/a/b"));
        assert!(!url_pattern_matches("*/b", "http://h/a/b/c"));
        assert!(url_pattern_matches("http://*/a/*", "http://h/a/b"));
        assert!(!url_pattern_matches("https://*", "http://h/a"));
    }

    #[test]
    fn page_probe_decodes_url_and_ready_state() {
        assert_eq!(
            decode_page_probe(r#"{"ok":true,"url":"http://h/x","ready":"complete"}"#).unwrap(),
            ("http://h/x".to_owned(), "complete".to_owned())
        );
    }
}
