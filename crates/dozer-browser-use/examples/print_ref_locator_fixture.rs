// Compose one real-engine expression: observe (retaining snapshot refs), then
// resolve refs/locators in the same page context.
use dozer_browser_use::v2::{ElementRefV2, LimitsV2, LocatorV2, TargetRef};
use dozer_browser_use::{locate, observe};

fn element_ref(node_id: &str, snapshot_id: &str) -> ElementRefV2 {
    ElementRefV2 {
        target: TargetRef {
            target_id: "target-1".into(),
            generation: 1,
        },
        frame_id: "main".into(),
        document_id: "doc-1".into(),
        snapshot_id: snapshot_id.into(),
        node_id: node_id.into(),
    }
}

fn main() {
    let snapshot = "snap-1";
    let observation = observe::observation_script(LimitsV2::default(), snapshot);
    let by_ref = locate::locator_script(
        &LocatorV2::ElementRef {
            element: element_ref("n1", snapshot),
        },
        snapshot,
    );
    let disabled = locate::locator_script(
        &LocatorV2::ElementRef {
            element: element_ref("n3", snapshot),
        },
        snapshot,
    );
    let wrong_snapshot = locate::locator_script(
        &LocatorV2::ElementRef {
            element: element_ref("n1", snapshot),
        },
        "snap-0",
    );
    let by_role_name = locate::locator_script(
        &LocatorV2::RoleName {
            role: "button".into(),
            name: Some("Shadow 按钮".into()),
            exact: false,
        },
        snapshot,
    );
    let by_label = locate::locator_script(
        &LocatorV2::Label {
            text: "名字".into(),
            exact: false,
        },
        snapshot,
    );
    let by_css = locate::locator_script(
        &LocatorV2::Css {
            selector: "#submit".into(),
        },
        snapshot,
    );
    let ambiguous = locate::locator_script(
        &LocatorV2::Css {
            selector: "input".into(),
        },
        snapshot,
    );
    let by_iframe_role = locate::locator_script(
        &LocatorV2::RoleName {
            role: "button".into(),
            name: Some("Frame 按钮".into()),
            exact: false,
        },
        snapshot,
    );
    let by_iframe_ref = locate::locator_script(
        &LocatorV2::ElementRef {
            element: element_ref("n7", snapshot),
        },
        snapshot,
    );

    print!(
        r#"(function () {{
  var observation = {observation};
  var results = {{
    by_ref: {by_ref},
    disabled: {disabled},
    wrong_snapshot: {wrong_snapshot},
    by_role_name: {by_role_name},
    by_label: {by_label},
    by_css: {by_css},
    ambiguous: {ambiguous},
    by_iframe_role: {by_iframe_role},
    by_iframe_ref: {by_iframe_ref}
  }};
  return JSON.stringify({{observation: observation, results: results}});
}})()"#
    );
}
