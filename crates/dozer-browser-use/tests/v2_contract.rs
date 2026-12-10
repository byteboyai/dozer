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
        downloads_root(data),
        data.join("browser/cef/artifacts/downloads")
    );
    assert_eq!(
        screenshots_root(data),
        data.join("browser/cef/artifacts/screenshots")
    );
    assert!(screenshots_root(data).starts_with(artifacts_root(data)));
    // No app version in the path, same invariant as the profile roots above.
    assert!(!screenshots_root(data).to_string_lossy().contains("0.5."));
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

#[test]
fn screenshot_action_gains_optional_format_and_quality() {
    let bare: ActionV2 =
        serde_json::from_value(serde_json::json!({"kind": "screenshot", "capture": "viewport"}))
            .unwrap();
    assert_eq!(
        bare,
        ActionV2::Screenshot {
            capture: CaptureKindV2::Viewport,
            target: None,
            format: None,
            quality: None,
        }
    );
    // Omitted when unset, so a pre-capture reader still sees the shape it knew.
    let value = serde_json::to_value(&bare).unwrap();
    assert!(!value.as_object().unwrap().contains_key("format"));
    assert!(!value.as_object().unwrap().contains_key("quality"));
    assert_eq!(value["capture"], serde_json::json!("viewport"));
    assert_eq!(bare.kind(), "screenshot");

    let full: ActionV2 = serde_json::from_value(serde_json::json!({
        "kind": "screenshot",
        "capture": "full_page",
        "format": "jpeg",
        "quality": 70,
    }))
    .unwrap();
    assert_eq!(
        serde_json::to_value(&full).unwrap()["quality"],
        serde_json::json!(70)
    );

    // The enums still reject values outside the published vocabulary.
    assert!(
        serde_json::from_value::<ActionV2>(
            serde_json::json!({"kind": "screenshot", "capture": "window"})
        )
        .is_err()
    );
    assert!(
        serde_json::from_value::<ActionV2>(
            serde_json::json!({"kind": "screenshot", "capture": "viewport", "format": "webp"})
        )
        .is_err()
    );
}

#[test]
fn screenshot_request_requires_a_target_ref() {
    // `validate` does not list Screenshot among the target-less actions, so an
    // MCP tool that forgets to resolve one fails here rather than capturing an
    // arbitrary tab. This is the invariant `resolve_v2_target` exists to satisfy.
    let request = BrowserRequestV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new("capture-1").unwrap(),
        scope: scope_for_project(7),
        target: None,
        action: ActionV2::Screenshot {
            capture: CaptureKindV2::Viewport,
            target: None,
            format: None,
            quality: None,
        },
        deadline_ms: 1_795_000_000_000,
        expected_document: None,
        limits: None,
    };
    assert_eq!(
        request.validate(1_795_000_000_000 - 1).unwrap_err().class,
        ErrorClassV2::InvalidParams
    );

    let with_target = BrowserRequestV2 {
        target: Some(target()),
        ..request
    };
    assert!(with_target.validate(1_795_000_000_000 - 1).is_ok());
}

#[test]
fn capture_result_field_is_absent_when_unset() {
    // This is what keeps the historical result golden passing unchanged.
    let raw = include_str!("fixtures/browser-use-v2-result.json");
    let result: BrowserResultV2 = serde_json::from_str(raw).unwrap();
    assert_eq!(result.capture, None);
    let value = serde_json::to_value(&result).unwrap();
    assert!(!value.as_object().unwrap().contains_key("capture"));
}

#[test]
fn capture_payload_round_trips_and_rejects_unknown_fields() {
    let capture = CaptureV2 {
        kind: CaptureKindV2::FullPage,
        format: CaptureFormatV2::Jpeg,
        mime: CaptureFormatV2::Jpeg.mime().into(),
        bytes: 284_311,
        width: Some(2560),
        height: Some(1600),
        artifact: "screenshots/20261124T093012Z-project-p7-full_page-0123456789abcdef.jpeg".into(),
        frame_id: Some("frame-main".into()),
        truncated: None,
    };
    let value = serde_json::to_value(&capture).unwrap();
    assert_eq!(value["mime"], serde_json::json!("image/jpeg"));
    assert_eq!(value["kind"], serde_json::json!("full_page"));
    // Never set today: over-budget captures are rejected, not cropped.
    assert!(!value.as_object().unwrap().contains_key("truncated"));
    assert_eq!(serde_json::from_value::<CaptureV2>(value).unwrap(), capture);

    let mut hostile = serde_json::to_value(&capture).unwrap();
    hostile["pixels_b64"] = serde_json::json!("iVBORw0KGgo=");
    assert!(
        serde_json::from_value::<CaptureV2>(hostile).is_err(),
        "pixels must never ride this wire, not even as an extra field"
    );

    // The artifact id is a relative reference, never an absolute path.
    assert!(!capture.artifact.starts_with('/'));
    assert!(!capture.artifact.contains(".."));
}

#[test]
fn dialog_actions_omit_the_target_and_round_trip() {
    let request = BrowserRequestV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new("dialog-1").unwrap(),
        scope: scope_for_project(7),
        target: None,
        action: ActionV2::DialogHandle {
            dialog_id: "dialog-1".into(),
            accept: true,
            prompt_text: Some("小测".into()),
        },
        deadline_ms: 1_795_000_000_000,
        expected_document: None,
        limits: None,
    };
    assert_eq!(request.action.kind(), "dialog_handle");
    request.validate(0).unwrap();

    let value = serde_json::to_value(&request.action).unwrap();
    assert_eq!(value["kind"], "dialog_handle");
    assert_eq!(value["dialog_id"], "dialog-1");
    assert_eq!(value["accept"], true);
    assert_eq!(value["prompt_text"], "小测");

    let mut listed = request.clone();
    listed.action = ActionV2::DialogList;
    listed.validate(0).unwrap();
    listed.target = Some(target());
    assert!(
        listed.validate(0).is_err(),
        "dialog actions must not be pinned to a target"
    );
}

#[test]
fn dialog_result_carries_pending_dialogs_and_popups() {
    let result = BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new("dialog-2").unwrap(),
        operation_id: Some("dialog-2".into()),
        status: OperationStateV2::Completed,
        target: None,
        document_id: None,
        observation: None,
        capture: None,
        tabs: None,
        dialogs: Some(vec![DialogV2 {
            dialog_id: "dialog-1".into(),
            target: target(),
            kind: "before_unload".into(),
            message: "Leave site?".into(),
            default_prompt: None,
            is_reload: false,
            opened_at_ms: 1,
        }]),
        popups: Some(vec![PopupV2 {
            url: "https://popup.test/".into(),
            opener: Some(target()),
            at_ms: 2,
        }]),
        diagnostics: None,
        downloads: None,
        frames: None,
        error: None,
        finished_at_ms: Some(3),
    };
    let value = serde_json::to_value(&result).unwrap();
    assert_eq!(value["dialogs"][0]["kind"], "before_unload");
    assert_eq!(value["popups"][0]["opener"]["target_id"], "target-1");
    let back: BrowserResultV2 = serde_json::from_value(value).unwrap();
    assert_eq!(back, result);
}

#[test]
fn diagnostics_action_and_result_round_trip() {
    let request = BrowserRequestV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new("diag-1").unwrap(),
        scope: scope_for_project(7),
        target: Some(target()),
        action: ActionV2::Diagnostics {
            filter: Some("console".into()),
            page: Some(1),
            since_ms: None,
            until_ms: None,
        },
        deadline_ms: 1_795_000_000_000,
        expected_document: None,
        limits: None,
    };
    assert_eq!(request.action.kind(), "diagnostics");
    request.validate(0).unwrap();
    let value = serde_json::to_value(&request.action).unwrap();
    assert_eq!(value["kind"], "diagnostics");
    assert_eq!(value["filter"], "console");
    assert_eq!(value["page"], 1);

    let result = BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        operation_id: Some("diag-1".into()),
        status: OperationStateV2::Completed,
        target: Some(target()),
        document_id: Some("doc-1".into()),
        observation: None,
        capture: None,
        tabs: None,
        dialogs: None,
        popups: None,
        diagnostics: Some(DiagnosticsV2 {
            entries: vec![DiagnosticV2 {
                at_ms: 4,
                kind: "request_failed".into(),
                message: "net::ERR_CONNECTION_REFUSED".into(),
                url: Some("http://127.0.0.1:1/?access_token=redacted".into()),
                detail: Some("GET".into()),
                status: None,
                duration_ms: None,
                resource_type: None,
            }],
            dropped: 2,
            truncated: true,
            requests: 9,
        }),
        downloads: None,
        frames: None,
        error: None,
        finished_at_ms: Some(5),
    };
    let value = serde_json::to_value(&result).unwrap();
    assert_eq!(value["diagnostics"]["entries"][0]["kind"], "request_failed");
    assert_eq!(value["diagnostics"]["dropped"], 2);
    let back: BrowserResultV2 = serde_json::from_value(value).unwrap();
    assert_eq!(back, result);
}

#[test]
fn upload_and_download_actions_round_trip() {
    let mut upload = BrowserRequestV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new("upload-1").unwrap(),
        scope: scope_for_project(7),
        target: Some(target()),
        action: ActionV2::Upload {
            target: ActionTargetV2 {
                frame: "main".into(),
                locator: LocatorV2::Css {
                    selector: "input[type=file]".into(),
                },
            },
            files: vec!["/project/report.pdf".into()],
        },
        deadline_ms: 1_795_000_000_000,
        expected_document: None,
        limits: None,
    };
    assert_eq!(upload.action.kind(), "upload");
    upload.validate(0).unwrap();
    upload.target = None;
    assert!(upload.validate(0).is_err(), "upload needs a tab target");
    let value = serde_json::to_value(&upload.action).unwrap();
    assert_eq!(value["kind"], "upload");
    assert_eq!(value["files"][0], "/project/report.pdf");

    for (action, kind) in [
        (ActionV2::DownloadList, "download_list"),
        (
            ActionV2::DownloadCancel {
                download_id: "42".into(),
            },
            "download_cancel",
        ),
    ] {
        let mut request = BrowserRequestV2 {
            schema_version: SCHEMA_VERSION,
            request_id: RequestId::new(kind).unwrap(),
            scope: scope_for_project(7),
            target: None,
            action,
            deadline_ms: 1_795_000_000_000,
            expected_document: None,
            limits: None,
        };
        assert_eq!(request.action.kind(), kind);
        request.validate(0).unwrap();
        request.target = Some(target());
        assert!(request.validate(0).is_err(), "{kind} must omit target");
    }
}

#[test]
fn download_result_round_trips_progress_and_path() {
    let downloads = vec![DownloadV2 {
        download_id: "42".into(),
        target: Some(target()),
        url: "blob:dozer/123".into(),
        suggested_name: "report.txt".into(),
        path: Some("/state/browser/cef/artifacts/downloads/report.txt".into()),
        state: "completed".into(),
        received_bytes: 12,
        total_bytes: 12,
        percent: 100,
        started_at_ms: 1,
        updated_at_ms: 2,
        interrupt_reason: None,
    }];
    let result = BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new("dl-1").unwrap(),
        operation_id: Some("dl-1".into()),
        status: OperationStateV2::Completed,
        target: None,
        document_id: None,
        observation: None,
        capture: None,
        tabs: None,
        dialogs: None,
        popups: None,
        diagnostics: None,
        downloads: Some(downloads),
        frames: None,
        error: None,
        finished_at_ms: Some(3),
    };
    let value = serde_json::to_value(&result).unwrap();
    assert_eq!(value["downloads"][0]["state"], "completed");
    assert_eq!(value["downloads"][0]["percent"], 100);
    let back: BrowserResultV2 = serde_json::from_value(value).unwrap();
    assert_eq!(back, result);
}

#[test]
fn frame_tree_result_round_trips_cross_origin_content() {
    let result = BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new("frames-1").unwrap(),
        operation_id: Some("frames-1".into()),
        status: OperationStateV2::Completed,
        target: Some(target()),
        document_id: Some("doc-1".into()),
        observation: None,
        capture: None,
        tabs: None,
        dialogs: None,
        popups: None,
        diagnostics: None,
        downloads: None,
        frames: Some(vec![FrameV2 {
            frame_id: "frame-1".into(),
            parent_id: Some("frame-0".into()),
            depth: 1,
            url: "http://127.0.0.1:8137/cross.html".into(),
            origin: "http://127.0.0.1:8137".into(),
            status: "loaded".into(),
            reason: None,
            title: Some("cross".into()),
            text: Some("cross origin text".into()),
            elements: vec![FrameElementV2 {
                role: "button".into(),
                name: "cross button".into(),
                tag: "button".into(),
                x: 12,
                y: 40,
                width: 120,
                height: 32,
                visible: true,
                enabled: true,
                editable: false,
            }],
            viewport: Some(ViewportV2 {
                width: 420,
                height: 160,
                scroll_x: 0,
                scroll_y: 0,
            }),
            offset: Some(PointV2 { x: 24, y: 180 }),
        }]),
        error: None,
        finished_at_ms: Some(9),
    };
    let value = serde_json::to_value(&result).unwrap();
    assert_eq!(value["frames"][0]["depth"], 1);
    assert_eq!(value["frames"][0]["elements"][0]["name"], "cross button");
    let back: BrowserResultV2 = serde_json::from_value(value).unwrap();
    assert_eq!(back, result);
}

#[test]
fn capture_format_wire_names_are_stable() {
    assert_eq!(
        serde_json::to_value(CaptureFormatV2::Png).unwrap(),
        serde_json::json!("png")
    );
    assert_eq!(
        serde_json::to_value(CaptureFormatV2::Jpeg).unwrap(),
        serde_json::json!("jpeg")
    );
    assert_eq!(CaptureFormatV2::default(), CaptureFormatV2::Png);
    for format in [CaptureFormatV2::Png, CaptureFormatV2::Jpeg] {
        assert_eq!(format.cdp(), format.extension());
        assert_eq!(format.mime(), format!("image/{}", format.extension()));
    }
}

#[test]
fn tab_opener_is_additive_on_the_wire() {
    // An old payload without `opener` still parses, and a tab without one
    // serializes exactly as before.
    let old = serde_json::json!({
        "tab_id": "tab-1",
        "target": { "target_id": "t1", "generation": 1 },
        "url": "https://a.test/", "title": "a", "active": true, "state": "idle"
    });
    let tab: TabInfoV2 = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(tab.opener, None);
    assert_eq!(serde_json::to_value(&tab).unwrap(), old);
    let popup = TabInfoV2 {
        opener: Some(TargetRef {
            target_id: "t0".into(),
            generation: 1,
        }),
        ..tab
    };
    let value = serde_json::to_value(&popup).unwrap();
    assert_eq!(value["opener"]["target_id"], "t0");
    assert_eq!(serde_json::from_value::<TabInfoV2>(value).unwrap(), popup);
}

#[test]
fn diagnostics_summary_and_window_fields_are_additive() {
    // Entries without the summary fields (every entry written before) parse and
    // serialize unchanged.
    let old = serde_json::json!({"at_ms": 5, "kind": "console", "message": "[log] hi"});
    let entry: DiagnosticV2 = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(entry.status, None);
    assert_eq!(entry.duration_ms, None);
    assert_eq!(entry.resource_type, None);
    assert_eq!(serde_json::to_value(&entry).unwrap(), old);
    let summary = DiagnosticV2 {
        at_ms: 9,
        kind: "request_failed".into(),
        message: "HTTP 404".into(),
        url: Some("https://a.test/x".into()),
        detail: Some("GET".into()),
        status: Some(404),
        duration_ms: Some(12),
        resource_type: Some("Fetch".into()),
    };
    let value = serde_json::to_value(&summary).unwrap();
    assert_eq!(value["status"], 404);
    assert_eq!(value["duration_ms"], 12);
    assert_eq!(value["resource_type"], "Fetch");
    assert_eq!(
        serde_json::from_value::<DiagnosticV2>(value).unwrap(),
        summary
    );

    // An old request without a window still parses and does not grow fields.
    let action: ActionV2 =
        serde_json::from_value(serde_json::json!({"kind": "diagnostics", "filter": "console"}))
            .unwrap();
    assert_eq!(
        action,
        ActionV2::Diagnostics {
            filter: Some("console".into()),
            page: None,
            since_ms: None,
            until_ms: None,
        }
    );
    assert_eq!(
        serde_json::to_value(&action).unwrap(),
        serde_json::json!({"kind": "diagnostics", "filter": "console"})
    );
}

#[test]
fn diagnostics_window_must_be_a_forward_interval() {
    let request = |since_ms, until_ms| BrowserRequestV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new("diag-window").unwrap(),
        scope: scope_for_project(7),
        target: Some(target()),
        action: ActionV2::Diagnostics {
            filter: None,
            page: None,
            since_ms,
            until_ms,
        },
        deadline_ms: 1_795_000_000_000,
        expected_document: None,
        limits: None,
    };
    request(Some(10), Some(20)).validate(0).unwrap();
    request(Some(10), None).validate(0).unwrap();
    request(None, Some(20)).validate(0).unwrap();
    for (since, until) in [(20, 10), (10, 10)] {
        let error = request(Some(since), Some(until)).validate(0).unwrap_err();
        assert_eq!(error.class, ErrorClassV2::InvalidParams, "{since}..{until}");
    }
}

#[test]
fn element_not_found_is_a_distinct_class() {
    // A missed locator is not a broken panel: it keeps its own class so an
    // agent reads the candidates instead of retrying the target.
    assert_eq!(ErrorClassV2::ElementNotFound.code(), "element_not_found");
    assert_eq!(
        ErrorClassV2::ElementNotFound.retry_policy(),
        RetryPolicyV2::ObserveFirst
    );
    // Adding a class must not renumber the existing wire codes.
    assert_eq!(ErrorClassV2::TargetUnavailable.code(), "target_unavailable");

    let encoded = serde_json::to_value(ErrorClassV2::ElementNotFound).unwrap();
    assert_eq!(encoded, serde_json::json!("element_not_found"));
    assert_eq!(
        serde_json::from_value::<ErrorClassV2>(encoded).unwrap(),
        ErrorClassV2::ElementNotFound
    );
}

#[test]
fn observe_filters_are_additive_and_absent_by_default() {
    // An older client sends `{"kind":"observe"}` only; the new fields must
    // deserialize to None and must not appear on the way back out.
    let legacy = serde_json::json!({
        "schema_version": SCHEMA_VERSION,
        "request_id": "observe-legacy",
        "scope": { "kind": "project", "project": "p7" },
        "target": { "target_id": "target-1", "generation": 3 },
        "action": { "kind": "observe" },
        "deadline_ms": 1_795_000_000_000u64
    });
    let request: BrowserRequestV2 = serde_json::from_value(legacy.clone()).unwrap();
    let ActionV2::Observe {
        visible_only,
        max_elements,
        include_accessibility,
        max_text_chars,
        ..
    } = &request.action
    else {
        panic!("expected observe");
    };
    assert_eq!(
        (
            *visible_only,
            *max_elements,
            *include_accessibility,
            *max_text_chars
        ),
        (None, None, None, None)
    );
    // The historical shape is unchanged: the new fields are skipped when unset.
    let encoded = serde_json::to_value(&request).unwrap();
    assert_eq!(
        encoded["action"],
        serde_json::json!({
            "kind": "observe",
            "all_frames": false,
            "include_shadow_dom": false
        })
    );

    let mut with_filters = legacy;
    with_filters["action"] = serde_json::json!({
        "kind": "observe",
        "visible_only": true,
        "max_elements": 120,
        "include_accessibility": false
    });
    let request: BrowserRequestV2 = serde_json::from_value(with_filters).unwrap();
    let encoded = serde_json::to_value(&request).unwrap();
    assert_eq!(
        encoded["action"],
        serde_json::json!({
            "kind": "observe",
            "all_frames": false,
            "include_shadow_dom": false,
            "visible_only": true,
            "max_elements": 120,
            "include_accessibility": false
        })
    );
}
