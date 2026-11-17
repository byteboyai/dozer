use dozer_browser_use::legacy::BrowserAction as LegacyAction;
use dozer_browser_use::v2::*;

fn target() -> TargetRef {
    TargetRef {
        target_id: "target-1".into(),
        generation: 3,
    }
}

fn element() -> ElementRefV2 {
    ElementRefV2 {
        target: target(),
        frame_id: "frame-main".into(),
        document_id: "doc-1".into(),
        snapshot_id: "snap-1".into(),
        node_id: "node-7".into(),
    }
}

#[test]
fn request_fixture_round_trips_without_regenerating_historical_goldens() {
    let raw = include_str!("fixtures/browser-use-v2-request.json");
    let request: BrowserRequestV2 = serde_json::from_str(raw).unwrap();
    assert_eq!(request.schema_version, SCHEMA_VERSION);
    assert_eq!(request.action.kind(), "click");
    assert_eq!(request.scope, scope_for_project(7));

    let value = serde_json::to_value(&request).unwrap();
    assert_eq!(
        value,
        serde_json::from_str::<serde_json::Value>(raw).unwrap()
    );
}

#[test]
fn result_fixture_round_trips_observation_and_cross_origin_frame() {
    let raw = include_str!("fixtures/browser-use-v2-result.json");
    let result: BrowserResultV2 = serde_json::from_str(raw).unwrap();
    assert_eq!(result.status, OperationStateV2::Completed);
    let observation = result.observation.as_ref().unwrap();
    assert_eq!(observation.frames.len(), 2);
    assert!(observation.frames[1].cross_origin);
    assert!(observation.frames[1].oopif);
    let value = serde_json::to_value(&result).unwrap();
    assert_eq!(
        value,
        serde_json::from_str::<serde_json::Value>(raw).unwrap()
    );
}

#[test]
fn unknown_fields_and_actions_are_rejected() {
    let raw = include_str!("fixtures/browser-use-v2-request.json");
    let mut value: serde_json::Value = serde_json::from_str(raw).unwrap();
    value["action"]["kind"] = serde_json::json!("eval_js");
    assert!(serde_json::from_value::<BrowserRequestV2>(value.clone()).is_err());

    value["unexpected"] = serde_json::json!(true);
    assert!(serde_json::from_value::<BrowserRequestV2>(value).is_err());
}

#[test]
fn legacy_actions_only_convert_when_semantics_are_identical() {
    assert_eq!(
        migrate_legacy(&LegacyAction::ListTabs, None).unwrap(),
        ActionV2::TabList
    );
    assert_eq!(
        migrate_legacy(
            &LegacyAction::Navigate {
                url: "https://example.test/".into()
            },
            Some(1)
        )
        .unwrap()
        .kind(),
        "navigate"
    );
    assert_eq!(
        migrate_legacy(&LegacyAction::SelectTab, Some(4)).unwrap(),
        ActionV2::TabActivate {
            tab_id: "tab-4".into()
        }
    );
    assert_eq!(
        migrate_legacy(
            &LegacyAction::Click {
                document_id: "doc".into(),
                selector: "#a".into()
            },
            Some(1)
        ),
        Err(MigrationError::SyntheticDomNotConvertible)
    );
    assert_eq!(
        migrate_legacy(&LegacyAction::Observe, Some(1)),
        Err(MigrationError::MissingTarget)
    );
}

#[test]
fn element_refs_are_bound_to_target_generation_frame_and_document() {
    let element = element();
    assert!(
        element
            .validate_for(&target(), "frame-main", "doc-1")
            .is_ok()
    );
    let newer = TargetRef {
        generation: 4,
        ..target()
    };
    assert_eq!(
        element.validate_for(&newer, "frame-main", "doc-1"),
        Err(RefMismatch::Generation)
    );
    assert_eq!(
        element.validate_for(&target(), "frame-other", "doc-1"),
        Err(RefMismatch::Frame)
    );
    assert_eq!(
        element.validate_for(&target(), "frame-main", "doc-2"),
        Err(RefMismatch::Document)
    );
    assert_eq!(
        BrowserErrorV2::from_ref_mismatch(RefMismatch::Document).class,
        ErrorClassV2::StaleDocument
    );
}

#[test]
fn request_validation_requires_target_and_deadline() {
    let request: BrowserRequestV2 =
        serde_json::from_str(include_str!("fixtures/browser-use-v2-request.json")).unwrap();
    assert!(request.validate(1_795_000_000_000 - 1).is_ok());
    assert_eq!(
        request.validate(1_795_000_000_000).unwrap_err().class,
        ErrorClassV2::Timeout
    );

    let mut missing_target = request.clone();
    missing_target.target = None;
    assert_eq!(
        missing_target
            .validate(1_795_000_000_000 - 1)
            .unwrap_err()
            .class,
        ErrorClassV2::InvalidParams
    );

    let mut wrong_schema = request;
    wrong_schema.schema_version = 1;
    assert_eq!(
        wrong_schema
            .validate(1_795_000_000_000 - 1)
            .unwrap_err()
            .class,
        ErrorClassV2::InvalidParams
    );
}

#[test]
fn budgets_are_clamped_to_product_caps() {
    let limits = LimitsV2 {
        observation_chars: usize::MAX,
        observation_elements: 0,
        screenshot_bytes: usize::MAX,
    }
    .clamped();
    assert_eq!(limits.observation_chars, OBSERVATION_CHARS);
    assert_eq!(limits.observation_elements, 1);
    assert_eq!(limits.screenshot_bytes, SCREENSHOT_BYTES);
}

#[test]
fn project_scope_mapping_is_single_and_path_safe() {
    assert_eq!(scope_for_home().storage_segment(), "global");
    assert_eq!(scope_for_project(7).storage_segment(), "project-p7");
    // CEF requires scope roots to be direct children of the profiles root.
    assert!(!scope_for_project(7).storage_segment().contains('/'));
    assert!(ProjectKey::new("../escape").is_err());
    assert!(ProjectKey::new("a/b").is_err());
    assert!(serde_json::from_str::<ProjectKey>(r#""../x""#).is_err());
}

#[test]
fn profile_paths_are_stable_descendants_and_scope_isolated() {
    let data = std::path::Path::new("/Users/example/Library/Application Support/Dozer");
    let global = profile_paths(data, &scope_for_home());
    let a = profile_paths(data, &scope_for_project(7));
    let b = profile_paths(data, &scope_for_project(8));

    assert_eq!(global.scope_root, data.join("browser/cef/profiles/global"));
    assert_eq!(a.scope_root, data.join("browser/cef/profiles/project-p7"));
    assert_ne!(a.scope_root, b.scope_root);
    assert!(a.scope_root.starts_with(data.join("browser/cef")));
    let profiles_root = data.join("browser/cef/profiles");
    for root in [&global.scope_root, &a.scope_root, &b.scope_root] {
        assert_eq!(root.parent(), Some(profiles_root.as_path()));
    }
    assert!(a.cache.starts_with(&a.scope_root));
    assert!(!a.scope_root.to_string_lossy().contains(".."));
    assert!(!a.scope_root.to_string_lossy().contains("0.5."));
    assert_eq!(artifacts_root(data), data.join("browser/cef/artifacts"));
    assert_eq!(
        instance_lock_path(data),
        data.join("browser/cef/.instance-lock")
    );
}

#[test]
fn error_retry_policies_match_mutation_risk() {
    assert_eq!(
        ErrorClassV2::UnknownAfterDispatch.retry_policy(),
        RetryPolicyV2::ObserveFirst
    );
    assert_eq!(
        ErrorClassV2::StaleElement.retry_policy(),
        RetryPolicyV2::ObserveFirst
    );
    assert_eq!(
        ErrorClassV2::NavigationDenied.retry_policy(),
        RetryPolicyV2::Never
    );
    assert_eq!(ErrorClassV2::Timeout.retry_policy(), RetryPolicyV2::Safe);
    assert!(OperationStateV2::UnknownAfterDispatch.is_terminal());
    assert!(!OperationStateV2::Running.is_terminal());
}
