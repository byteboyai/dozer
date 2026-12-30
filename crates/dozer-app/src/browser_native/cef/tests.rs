//! `cef.rs` 的单元测试(原内联 `mod tests`),整体搬出,逐字不改。

use super::*;
use bytehost_browser_cef::core::{BrowserSessionId, ProviderVersion, TargetGeneration, TargetId};

#[test]
fn strips_the_instance_from_a_v2_target_ref() {
    assert_eq!(target_suffix("4f2a:target-2"), "target-2");
    assert_eq!(target_suffix("target-2"), "target-2");
    assert_eq!(target_suffix(""), "");
}

/// The v2 tab actions take `tab-<n>`, and nothing else may index a live panel
/// tab: a forged or stale id must not close a neighbour.
#[test]
fn a_v2_tab_id_is_only_tab_dash_a_number() {
    assert_eq!(panel_tab_id("tab-1"), Some(1));
    assert_eq!(panel_tab_id("tab-42"), Some(42));
    assert_eq!(panel_tab_id("tab-"), None);
    assert_eq!(panel_tab_id("tab-x"), None);
    assert_eq!(panel_tab_id("42"), None);
    assert_eq!(panel_tab_id("tab-1 "), None);
    assert_eq!(panel_tab_id(""), None);
}

fn fake_exe(root: &std::path::Path) -> PathBuf {
    let macos = root.join("Contents/MacOS");
    std::fs::create_dir_all(&macos).unwrap();
    macos.join("dozer")
}

#[test]
fn a_closed_gate_never_initializes_again() {
    let mut gate = EngineGate::default();
    gate.record_failure(InitError::StartFailed("boom".into()));
    gate.close();
    assert!(!gate.may_initialize());
    assert!(!gate.retry());
    assert!(!gate.may_initialize());
}

#[test]
fn missing_framework_is_refused_before_the_loader_runs() {
    let dir = tempfile::tempdir().unwrap();
    let exe = fake_exe(dir.path());
    let error = framework_path_check(&exe).unwrap_err();
    assert!(matches!(error, InitError::FrameworkMissing { .. }));
    let text = error.to_string();
    assert!(text.contains("Chromium Embedded Framework"), "{text}");
    assert!(text.contains("DOZER_CEF=1"), "{text}");
}

#[test]
fn present_framework_passes_the_check() {
    let dir = tempfile::tempdir().unwrap();
    let exe = fake_exe(dir.path());
    let binary = dir
        .path()
        .join("Contents/Frameworks")
        .join(FRAMEWORK_RELATIVE_PATH);
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::write(&binary, b"x").unwrap();
    assert!(framework_path_check(&exe).is_ok());
}

#[test]
fn framework_directory_without_binary_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let exe = fake_exe(dir.path());
    std::fs::create_dir_all(
        dir.path()
            .join("Contents/Frameworks/Chromium Embedded Framework.framework"),
    )
    .unwrap();
    assert!(framework_path_check(&exe).is_err());
}

#[test]
fn framework_path_check_works_through_a_symlinked_exe() {
    let dir = tempfile::tempdir().unwrap();
    let exe = fake_exe(dir.path());
    std::fs::write(&exe, b"x").unwrap();
    let link_dir = tempfile::tempdir().unwrap();
    let link = link_dir.path().join("dozer");
    std::os::unix::fs::symlink(&exe, &link).unwrap();
    // The loader resolves relative to the exe's parent as given (it does
    // not follow the exe symlink), so a symlink elsewhere has no
    // Frameworks sibling and must be refused rather than abort.
    assert!(framework_path_check(&link).is_err());
}

fn marker_json(format: u32, cef: &str) -> String {
    format!(r#"{{"format":{format},"cef_version":"{cef}","written_by":"0.0.1"}}"#)
}

#[test]
fn profile_fresh_root_writes_marker() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("profiles");
    assert_eq!(check_profile_root(&root, "156.0.30"), ProfileCheck::Fresh);
    let written: ProfileMarker =
        serde_json::from_str(&std::fs::read_to_string(root.join(PROFILE_MARKER)).unwrap()).unwrap();
    assert_eq!(written.format, PROFILE_FORMAT);
    assert_eq!(written.cef_version, "156.0.30");
    assert_eq!(written.written_by, env!("CARGO_PKG_VERSION"));
    assert!(!root.join(format!("{PROFILE_MARKER}.bak")).exists());
}

#[test]
fn profile_same_version_is_compatible() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    assert_eq!(check_profile_root(&root, "156.0.30"), ProfileCheck::Fresh);
    assert_eq!(
        check_profile_root(&root, "156.0.30"),
        ProfileCheck::Compatible
    );
}

#[test]
fn profile_older_cef_version_is_upgraded_and_backed_up() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let old = marker_json(1, "154.0.34");
    std::fs::write(root.join(PROFILE_MARKER), &old).unwrap();
    assert_eq!(
        check_profile_root(&root, "156.0.30"),
        ProfileCheck::UpgradedFrom("154.0.34".into())
    );
    // The previous marker survives verbatim as the backup; the live one is updated.
    assert_eq!(
        std::fs::read_to_string(root.join(format!("{PROFILE_MARKER}.bak"))).unwrap(),
        old
    );
    let now: ProfileMarker =
        serde_json::from_str(&std::fs::read_to_string(root.join(PROFILE_MARKER)).unwrap()).unwrap();
    assert_eq!(now.cef_version, "156.0.30");
    assert_eq!(
        check_profile_root(&root, "156.0.30"),
        ProfileCheck::Compatible
    );
}

#[test]
fn profile_newer_format_is_refused_and_not_written() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let newer = marker_json(PROFILE_FORMAT + 1, "999.0.0");
    std::fs::write(root.join(PROFILE_MARKER), &newer).unwrap();
    assert_eq!(
        check_profile_root(&root, "156.0.30"),
        ProfileCheck::IncompatibleNewer {
            found_format: PROFILE_FORMAT + 1
        }
    );
    assert_eq!(
        std::fs::read_to_string(root.join(PROFILE_MARKER)).unwrap(),
        newer
    );
    assert!(!root.join(format!("{PROFILE_MARKER}.bak")).exists());
}

#[test]
fn profile_corrupt_marker_is_treated_as_incompatible_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    for garbage in ["not json", "{}", r#"{"format":"one"}"#, ""] {
        std::fs::write(root.join(PROFILE_MARKER), garbage).unwrap();
        assert!(matches!(
            check_profile_root(&root, "156.0.30"),
            ProfileCheck::Corrupt(_)
        ));
        assert_eq!(
            std::fs::read_to_string(root.join(PROFILE_MARKER)).unwrap(),
            garbage
        );
        assert!(!root.join(format!("{PROFILE_MARKER}.bak")).exists());
    }
}

#[test]
fn profile_running_cef_version_matches_the_runtime_manifest() {
    let manifest: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../scripts/cef/runtime-manifest.json"
    ))
    .unwrap();
    assert_eq!(manifest["cache_version"], RUNNING_CEF_VERSION);
}

#[test]
fn profile_errors_map_to_their_own_keys() {
    assert_eq!(
        InitError::ProfileNewer { found_format: 2 }.reason_key(),
        "engine.profile_newer"
    );
    assert_eq!(
        InitError::ProfileCorrupt("x".into()).reason_key(),
        "engine.profile_corrupt"
    );
    let text = InitError::ProfileNewer { found_format: 2 }.to_string();
    assert!(text.contains("format 2"), "{text}");
}

#[derive(Default)]
struct FakeClearHost {
    trail: Vec<&'static str>,
    fail_wipe: bool,
}

impl ClearHost for FakeClearHost {
    fn cancel_pending_and_mark_closing(&mut self, _: &[TargetKey]) {
        self.trail.push("cancel");
    }
    fn blank_pages(&mut self, _: &[TargetKey]) -> Result<(), String> {
        self.trail.push("blank");
        Ok(())
    }
    fn wipe(&mut self, _: Context, _: TargetKey) -> Result<(), String> {
        self.trail.push("wipe");
        if self.fail_wipe {
            Err("cookies survived".into())
        } else {
            Ok(())
        }
    }
    fn close_targets(&mut self, _: &[TargetKey]) {
        self.trail.push("close");
    }
    fn invalidate_refs(&mut self, _: &[TargetKey]) {
        self.trail.push("invalidate");
    }
}

fn project_context(id: i64) -> Context {
    Context {
        project_id: Some(id),
        home: false,
    }
}

fn key(context: Context, tab: usize) -> TargetKey {
    TargetKey { context, tab }
}

#[test]
fn clear_scope_cancels_pending_then_closes_targets_then_clears() {
    let context = project_context(1);
    let mut host = FakeClearHost::default();
    run_clear_sequence(&mut host, context, &[key(context, 1), key(context, 2)]).unwrap();
    // Pending ops are cancelled first; the wipe runs on a still-live target and only then
    // do the targets close and the refs drop.
    assert_eq!(
        host.trail,
        ["cancel", "blank", "wipe", "close", "invalidate"]
    );
}

#[test]
fn clear_scope_still_closes_and_invalidates_when_the_wipe_fails() {
    let context = project_context(1);
    let mut host = FakeClearHost {
        fail_wipe: true,
        ..FakeClearHost::default()
    };
    let error = run_clear_sequence(&mut host, context, &[key(context, 1)]).unwrap_err();
    assert_eq!(error.0, browser_use::v2::ErrorClassV2::Internal);
    assert_eq!(
        host.trail,
        ["cancel", "blank", "wipe", "close", "invalidate"]
    );
}

#[test]
fn clear_scope_without_a_target_fails_before_touching_anything() {
    let mut host = FakeClearHost::default();
    let error = run_clear_sequence(&mut host, project_context(1), &[]).unwrap_err();
    assert_eq!(error.0, browser_use::v2::ErrorClassV2::TargetUnavailable);
    assert!(host.trail.is_empty());
}

#[test]
fn clear_scope_leaves_other_scopes_untouched() {
    let one = project_context(1);
    let two = project_context(2);
    let home = Context {
        project_id: None,
        home: true,
    };
    let mut targets = HashMap::new();
    for (context, tab) in [(one, 2), (one, 1), (two, 1), (home, 1)] {
        targets.insert(
            key(context, tab),
            TargetIdentity::new(
                ProviderVersion::new("cef-test").unwrap(),
                ProfileScope::Global,
                BrowserSessionId::new("session").unwrap(),
                TargetId::new(format!("t-{}-{tab}", one == context)).unwrap(),
                TargetGeneration::new(1),
            ),
        );
    }
    // Only the scope's own targets are selected, in tab order.
    assert_eq!(keys_in_context(&targets, one), [key(one, 1), key(one, 2)]);
    assert_eq!(keys_in_context(&targets, two), [key(two, 1)]);
    assert_eq!(keys_in_context(&targets, home), [key(home, 1)]);
    assert_eq!(
        context_for_scope(&browser_use::v2::Scope::Global),
        Some(home)
    );
    assert_eq!(
        context_for_scope(&browser_use::v2::Scope::Project {
            project: browser_use::v2::ProjectKey::new("p2").unwrap()
        }),
        Some(two)
    );
}

#[test]
fn clear_scope_origins_are_derived_from_urls_and_cookie_domains() {
    assert_eq!(
        origin_of("http://127.0.0.1:8080/a/b?c#d").as_deref(),
        Some("http://127.0.0.1:8080")
    );
    assert_eq!(
        origin_of("https://user@example.com/x").as_deref(),
        Some("https://example.com")
    );
    assert_eq!(origin_of("about:blank"), None);
    assert_eq!(origin_of("file:///tmp/x"), None);
    assert_eq!(
        origins_for_cookie_domain(".example.com"),
        ["https://example.com", "http://example.com"]
    );
}

#[test]
fn init_failure_sets_unavailable_with_reason() {
    let mut gate = EngineGate::default();
    assert!(gate.may_initialize());
    let status = gate.record_failure(InitError::FrameworkMissing {
        path: PathBuf::from("/x/Chromium Embedded Framework"),
    });
    match status {
        CefEngineStatus::Unavailable { reason_key, detail } => {
            assert_eq!(reason_key, "engine.framework_missing");
            assert!(
                detail.contains("/x/Chromium Embedded Framework"),
                "{detail}"
            );
        }
        CefEngineStatus::Ready => panic!("a failure must not report Ready"),
    }
    // Sticky: no per-frame re-initialization until an explicit retry.
    assert!(!gate.may_initialize());
}

#[test]
fn every_init_error_maps_to_a_distinct_localized_key() {
    let keys: std::collections::HashSet<_> = [
        InitError::FrameworkMissing {
            path: PathBuf::new(),
        },
        InitError::FrameworkUnreadable {
            path: PathBuf::new(),
            reason: String::new(),
        },
        InitError::HelperMissing(String::new()),
        InitError::ProfileNewer { found_format: 2 },
        InitError::ProfileCorrupt(String::new()),
        InitError::StartFailed(String::new()),
    ]
    .iter()
    .map(InitError::reason_key)
    .collect();
    assert_eq!(keys.len(), 6);
}

#[test]
fn retry_during_retry_creates_one_runtime() {
    let mut gate = EngineGate::default();
    gate.record_failure(InitError::StartFailed("boom".into()));
    // First click consumes the failure and is allowed to rebuild once...
    assert!(gate.retry());
    // ...a second click before the outcome is recorded is refused.
    assert!(!gate.retry());
    assert!(gate.may_initialize());
}

#[test]
fn retry_without_a_failure_is_refused() {
    let mut gate = EngineGate::default();
    assert!(!gate.retry());
}

#[test]
fn recovery_is_announced_only_after_an_announced_failure() {
    let mut gate = EngineGate::default();
    // Healthy first start: nothing to tell the panel.
    assert_eq!(gate.record_ready(), None);
    gate.record_failure(InitError::StartFailed("boom".into()));
    assert!(gate.retry());
    assert_eq!(gate.record_ready(), Some(CefEngineStatus::Ready));
    // Not repeated.
    assert_eq!(gate.record_ready(), None);
}

#[test]
fn failed_creation_waits_for_backoff_or_an_explicit_retry() {
    let now = Instant::now();
    let failure = CreationFailure {
        url: "https://example.test/".into(),
        message: "unsupported".into(),
        retry_at: None,
    };
    assert!(failure.blocks("https://example.test/", now + Duration::from_secs(30)));
    assert!(!failure.blocks("https://other.test/", now));
    let transient = CreationFailure {
        retry_at: Some(now + Duration::from_millis(500)),
        ..failure
    };
    assert!(transient.blocks("https://example.test/", now));
    assert!(!transient.blocks("https://example.test/", now + Duration::from_millis(500)));
}

#[test]
fn ref_validation_pins_generation_document_and_snapshot() {
    let current = identity(
        Context {
            project_id: Some(1),
            home: false,
        },
        7,
    );
    let element = browser_use::v2::ElementRefV2 {
        target: target_ref_for("inst", &current),
        frame_id: "main".into(),
        document_id: "doc-1".into(),
        snapshot_id: "snap-1".into(),
        node_id: "n1".into(),
    };
    assert!(ref_mismatch("inst", &current, "doc-1", Some("snap-1"), &element).is_none());
    assert_eq!(
        ref_mismatch("inst", &current, "doc-2", Some("snap-1"), &element)
            .unwrap()
            .0,
        "stale_element"
    );
    assert_eq!(
        ref_mismatch("inst", &current, "doc-1", Some("snap-0"), &element)
            .unwrap()
            .0,
        "stale_snapshot"
    );
    let iframe = browser_use::v2::ElementRefV2 {
        frame_id: "frame-1".into(),
        document_id: "doc-1:frame-1:tok".into(),
        ..element.clone()
    };
    assert!(ref_mismatch("inst", &current, "doc-1", Some("snap-1"), &iframe).is_none());
    assert_eq!(
        ref_mismatch("inst", &current, "doc-2", Some("snap-1"), &iframe)
            .unwrap()
            .0,
        "stale_element"
    );
    let other = identity(
        Context {
            project_id: Some(1),
            home: false,
        },
        8,
    );
    assert_eq!(
        ref_mismatch("other", &current, "doc-1", Some("snap-1"), &element)
            .unwrap()
            .0,
        "stale_element"
    );
    assert_eq!(
        ref_mismatch("inst", &other, "doc-1", Some("snap-1"), &element)
            .unwrap()
            .0,
        "stale_element"
    );
}

#[test]
fn modifier_bits_follow_cdp_mask() {
    let mask = browser_use::v2::modifier_mask(&["shift".to_owned(), "alt".to_owned()]).unwrap();
    assert_eq!(mask, 9);
    let events = click_events(
        10.0,
        20.0,
        &ClickParams {
            click_count: 1,
            button: "left",
            modifiers: mask,
        },
    )
    .unwrap();
    // The keys ride on the move, the press and the release alike.
    for event in &events {
        assert_eq!(event["modifiers"], 9, "{event}");
    }
    assert_eq!(events[1]["type"], "mousePressed");
    assert_eq!(events[2]["type"], "mouseReleased");
    // A plain click carries no modifier bits.
    let plain = click_events(1.0, 2.0, &ClickParams::plain_left()).unwrap();
    assert!(plain.iter().all(|event| event["modifiers"] == 0));
    assert!(
        click_events(
            1.0,
            2.0,
            &ClickParams {
                click_count: 1,
                button: "wheel",
                modifiers: 0
            }
        )
        .is_err()
    );
}

fn frame_ref(frame_id: &str, document_id: &str) -> browser_use::v2::ElementRefV2 {
    let current = identity(project(1), 7);
    browser_use::v2::ElementRefV2 {
        target: target_ref_for("inst", &current),
        frame_id: frame_id.into(),
        document_id: document_id.into(),
        snapshot_id: "snap-1".into(),
        node_id: "n3".into(),
    }
}

#[test]
fn ref_in_child_frame_resolves_with_page_coordinates() {
    // A ref in a child frame is accepted for that frame only; it never needs
    // a frame context or owner offset because the page reports absolute
    // coordinates for it.
    let element = frame_ref("frame-1", "doc-1:frame-1:12.5:http://h/f.html");
    assert_eq!(ref_frame_conflict("frame-1", &element), None);
    assert!(ref_frame_conflict("main", &element).is_some());
    assert!(ref_frame_conflict("frame-2", &element).is_some());
    let nested = frame_ref("frame-1-1", "doc-1:frame-1-1:9.5:http://h/g.html");
    assert_eq!(ref_frame_conflict("frame-1-1", &nested), None);
    assert!(ref_frame_conflict("frame-1", &nested).is_some());
    // The host still pins target, main document and snapshot for it.
    let current = identity(project(1), 7);
    assert!(ref_mismatch("inst", &current, "doc-1", Some("snap-1"), &element).is_none());
}

#[test]
fn ref_in_child_frame_is_rejected_after_frame_navigates() {
    let current = identity(project(1), 7);
    let element = frame_ref("frame-1", "doc-1:frame-1:12.5:http://h/f.html");
    // The whole page navigated: the main-document prefix no longer matches.
    assert_eq!(
        ref_mismatch("inst", &current, "doc-2", Some("snap-1"), &element)
            .unwrap()
            .0,
        "stale_element"
    );
    // A ref minted for another frame's document is not this frame's.
    let other = frame_ref("frame-2", "doc-1:frame-1:12.5:http://h/f.html");
    assert_eq!(
        ref_mismatch("inst", &current, "doc-1", Some("snap-1"), &other)
            .unwrap()
            .0,
        "stale_element"
    );
    // When only the child frame navigates the host cannot see it; the page
    // does: the locator script compares the frame's current document token
    // with the tail of the ref's document id and answers stale_element.
    let script = browser_use::locate::locator_script(
        &browser_use::v2::LocatorV2::ElementRef { element },
        "snap-1",
    );
    assert!(script.contains("The frame changed since the observation"));
    assert!(script.contains("performance.timeOrigin"));
}

#[test]
fn native_page_stays_below_toolbar_in_flipped_parent() {
    let rect = (63.0, 130.0, 541.0, 790.0);
    assert_eq!(
        native_view_rect(rect, 949.0, true),
        (63.0, 130.0, 541.0, 790.0)
    );
    assert_eq!(
        native_view_rect(rect, 949.0, false),
        (63.0, 29.0, 541.0, 790.0)
    );
    // Resizing the window must not move a top-left-origin page over chrome.
    assert_eq!(
        native_view_rect(rect, 1100.0, true),
        (63.0, 130.0, 541.0, 790.0)
    );
    assert_eq!(
        native_view_rect(rect, 1100.0, false),
        (63.0, 180.0, 541.0, 790.0)
    );
}

#[test]
fn evaluate_payload_decodes_object_results_from_dom_js() {
    // `dom.js` returns an object; `returnByValue` puts that object (not a
    // JSON string) in `result.result.value`.
    let body = r#"{"id":7,"result":{"result":{"type":"object","value":{"ok":true,"data":{"title":"page"}}}}}"#;
    let payload = evaluate_payload(body).expect("object payload");
    let decoded: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(decoded["ok"], true);
    assert_eq!(decoded["data"]["title"], "page");

    // The wry path serialized the same object to a string; keep accepting it.
    let body = r#"{"result":{"result":{"type":"string","value":"{\"ok\":false,\"code\":\"stale_document\"}"}}}"#;
    assert_eq!(
        evaluate_payload(body).expect("string payload"),
        r#"{"ok":false,"code":"stale_document"}"#
    );
}

#[test]
fn evaluate_payload_classifies_engine_and_page_failures() {
    let not_ready = evaluate_payload(
        r#"{"id":1,"error":{"code":-32000,"message":"Cannot find context with specified id"}}"#,
    )
    .unwrap_err();
    assert_eq!(not_ready.code, "page_not_ready");
    assert_eq!(not_ready.cdp_code, Some(-32000));

    let other = evaluate_payload(
        r#"{"id":2,"error":{"code":-32601,"message":"'Runtime.evaluate' wasn't found"}}"#,
    )
    .unwrap_err();
    assert_eq!(other.code, "cdp_error");
    assert_eq!(other.cdp_code, Some(-32601));

    let page_error = evaluate_payload(
        r#"{"result":{"result":{"type":"object","subtype":"error"},"exceptionDetails":{"text":"Uncaught"}}}"#,
    )
    .unwrap_err();
    assert_eq!(page_error.code, "page_error");

    let undefined = evaluate_payload(r#"{"result":{"result":{"type":"undefined"}}}"#).unwrap_err();
    assert_eq!(undefined.code, "invalid_result");
    assert_eq!(
        evaluate_payload("not json").unwrap_err().code,
        "invalid_result"
    );
}

fn project(id: i64) -> Context {
    Context {
        project_id: Some(id),
        home: false,
    }
}
fn identity(context: Context, serial: u64) -> TargetIdentity {
    TargetIdentity::new(
        ProviderVersion::new("cef-156.0.30").unwrap(),
        if context.home {
            ProfileScope::Global
        } else {
            ProfileScope::project(format!("p{}", context.project_id.unwrap())).unwrap()
        },
        BrowserSessionId::new("session-1").unwrap(),
        TargetId::new(format!("target-{serial}")).unwrap(),
        TargetGeneration::new(serial),
    )
}

#[test]
fn cancelling_a_tab_ends_only_its_native_observations() {
    use browser_use::v2::*;
    let pending = |tab: usize, id: &str| {
        let context = Context {
            project_id: Some(1),
            home: false,
        };
        let target = TargetRef {
            target_id: format!("inst:target-{tab}"),
            generation: 1,
        };
        PendingNativeObserve {
            request: BrowserRequestV2 {
                schema_version: SCHEMA_VERSION,
                request_id: RequestId::new(id).unwrap(),
                scope: Scope::Project {
                    project: ProjectKey::new("p1").unwrap(),
                },
                target: Some(target.clone()),
                action: ActionV2::Observe {
                    all_frames: false,
                    include_shadow_dom: false,
                    page: None,
                    visible_only: None,
                    max_elements: None,
                    include_accessibility: None,
                    max_text_chars: None,
                },
                deadline_ms: browser_use::now_ms() + 1_000,
                expected_document: None,
                limits: None,
            },
            identity: identity(context, tab as u64 + 1),
            key: TargetKey { context, tab },
            document_id: "doc-1".into(),
            snapshot_id: "snap-1".into(),
            target,
            deadline: Instant::now(),
        }
    };
    let mut waiting = HashMap::from([(7, pending(0, "closed")), (8, pending(1, "kept"))]);
    let ended = end_native_observations(
        &mut waiting,
        TargetKey {
            context: Context {
                project_id: Some(1),
                home: false,
            },
            tab: 0,
        },
    );
    assert_eq!(waiting.keys().copied().collect::<Vec<_>>(), vec![8]);
    let [(devtools_id, result)] = ended.as_slice() else {
        panic!("expected one ended observation, got {}", ended.len());
    };
    assert_eq!(*devtools_id, 7);
    assert_eq!(result.request_id, RequestId::new("closed").unwrap());
    assert_eq!(result.status, OperationStateV2::Failed);
    assert_eq!(
        result.error.as_ref().unwrap().class,
        ErrorClassV2::TargetUnavailable
    );
}

fn pending_dialog(serial: u64, kind: &str) -> PendingDialog {
    PendingDialog {
        dialog_id: format!("dialog-{serial}"),
        target: TargetId::new(format!("target-{serial}")).unwrap(),
        kind: kind.to_owned(),
        message: "page text that must not be echoed".to_owned(),
        default_prompt: None,
        is_reload: false,
        opened_at_ms: 1,
    }
}

#[test]
fn commands_during_a_pending_dialog_fail_within_budget() {
    // The check is a pure lookup, so it answers at once instead of waiting
    // out the observe/input/capture budget.
    let dialogs = [pending_dialog(1, "alert")];
    let message = dialog_block_message(&dialogs, &TargetId::new("target-1").unwrap())
        .expect("a dialog on the target blocks it");
    assert!(
        message.contains("dialog-1") && message.contains("alert"),
        "{message}"
    );
    assert!(message.contains("browser_dialog"), "{message}");
    assert!(
        !message.contains("page text that must not be echoed"),
        "the dialog's own text is page content"
    );
    // Another target of the same project is not blocked.
    assert_eq!(
        dialog_block_message(&dialogs, &TargetId::new("target-2").unwrap()),
        None
    );
}

#[test]
fn queue_recovers_after_dialog_is_handled() {
    // Once the dialog is answered or auto-cancelled it is gone from the
    // runtime's pending list, and the same lookup stops blocking.
    let target = TargetId::new("target-1").unwrap();
    let mut dialogs = vec![pending_dialog(1, "confirm")];
    assert!(dialog_block_message(&dialogs, &target).is_some());
    dialogs.clear();
    assert_eq!(dialog_block_message(&dialogs, &target), None);
}

#[test]
fn capture_after_park_reads_back_or_fails_clearly() {
    use browser_use::v2::{ErrorClassV2, RetryPolicyV2};
    assert!(
        hidden_capture_refusal(true).is_none(),
        "a visible tab is captured"
    );
    let (class, message) = hidden_capture_refusal(false).expect("a parked tab is refused");
    assert_eq!(class, ErrorClassV2::TargetUnavailable);
    assert_eq!(class.retry_policy(), RetryPolicyV2::Safe);
    // The tab can be hidden for three reasons and the person decides two of them.
    for hint in [
        "another tab",
        "another project",
        "panel is collapsed",
        "select_tab",
    ] {
        assert!(message.contains(hint), "{hint}: {message}");
    }
}

fn console_api(text: &str) -> serde_json::Value {
    serde_json::json!({"type": "log", "args": [{"type": "string", "value": text}]})
}

fn log_entry(text: &str) -> serde_json::Value {
    serde_json::json!({"entry": {"text": text, "level": "info", "source": "console-api"}})
}

fn messages(buffer: &DiagnosticsBuffer) -> Vec<&str> {
    buffer.entries.iter().map(|e| e.message.as_str()).collect()
}

#[test]
fn console_message_is_not_counted_twice() {
    // CEF can report one console call through both Runtime.consoleAPICalled and
    // Log.entryAdded; whichever arrives first is kept, the echo is dropped.
    for order in [true, false] {
        let mut buffer = DiagnosticsBuffer::default();
        let runtime = ("Runtime.consoleAPICalled", console_api("hello"), 1_000);
        let log = ("Log.entryAdded", log_entry("hello"), 1_040);
        let events = if order {
            [runtime, log]
        } else {
            [log, runtime]
        };
        for (method, params, at) in events {
            buffer.ingest(method, &params, at);
        }
        assert_eq!(
            messages(&buffer).len(),
            1,
            "order={order}: {:?}",
            messages(&buffer)
        );
    }
}

#[test]
fn a_message_logged_twice_by_the_page_still_counts_twice() {
    // Regression: de-duplication only pairs *different* channels.
    let mut buffer = DiagnosticsBuffer::default();
    buffer.ingest("Runtime.consoleAPICalled", &console_api("twice"), 1_000);
    buffer.ingest("Runtime.consoleAPICalled", &console_api("twice"), 1_001);
    assert_eq!(messages(&buffer).len(), 2);
    // Both echoed: each echo pairs with one original, still two entries.
    buffer.ingest("Log.entryAdded", &log_entry("twice"), 1_002);
    buffer.ingest("Log.entryAdded", &log_entry("twice"), 1_003);
    assert_eq!(messages(&buffer).len(), 2, "{:?}", messages(&buffer));
    // The same text long after is a new message, not an echo.
    buffer.ingest("Log.entryAdded", &log_entry("twice"), 5_000);
    assert_eq!(messages(&buffer).len(), 3);
}

fn net(buffer: &mut DiagnosticsBuffer, method: &str, params: serde_json::Value, at: u64) {
    buffer.ingest(method, &params, at);
}

fn request_sent(id: &str, url: &str, kind: &str, ts: f64) -> serde_json::Value {
    serde_json::json!({"requestId": id, "timestamp": ts, "type": kind,
        "request": {"url": url, "method": "GET",
                    "headers": {"Authorization": "Bearer SECRET-BEARER"},
                    "postData": "SECRET-POST-BODY"}})
}

fn response(id: &str, status: u16, ts: f64) -> serde_json::Value {
    serde_json::json!({"requestId": id, "timestamp": ts, "type": "Fetch",
        "response": {"url": "https://a.test/x", "status": status, "statusText": "Not Found",
                     "headers": {"Set-Cookie": "sid=SECRET-COOKIE", "X-Secret": "SECRET-HEADER"}}})
}

#[test]
fn an_error_status_is_recorded_even_when_the_page_never_reads_the_body() {
    // `fetch('/x')` whose Response is dropped never gets `loadingFinished` (measured
    // 2026-12-06): the 404 must still show up, once.
    let mut buffer = DiagnosticsBuffer::default();
    net(
        &mut buffer,
        "Network.requestWillBeSent",
        request_sent("r1", "https://a.test/x", "Fetch", 10.0),
        1_000,
    );
    net(
        &mut buffer,
        "Network.responseReceived",
        response("r1", 404, 10.2),
        1_200,
    );
    let entry = buffer
        .entries
        .back()
        .expect("a 404 is recorded at the response");
    assert_eq!(entry.kind, "request_failed");
    assert_eq!(entry.status, Some(404));
    assert_eq!(entry.duration_ms, Some(200));
    net(
        &mut buffer,
        "Network.loadingFinished",
        serde_json::json!({"requestId": "r1", "timestamp": 10.25}),
        1_250,
    );
    assert_eq!(
        buffer.entries.len(),
        1,
        "loadingFinished must not record it again"
    );
    assert_eq!(
        buffer.entries.back().and_then(|entry| entry.duration_ms),
        Some(250),
        "the total duration refines the time-to-response"
    );
}

#[test]
fn request_summary_carries_status_and_duration() {
    let mut buffer = DiagnosticsBuffer::default();
    net(
        &mut buffer,
        "Network.requestWillBeSent",
        request_sent("r1", "https://a.test/x", "Fetch", 10.0),
        1_000,
    );
    net(
        &mut buffer,
        "Network.responseReceived",
        response("r1", 404, 10.2),
        1_200,
    );
    net(
        &mut buffer,
        "Network.loadingFinished",
        serde_json::json!({"requestId": "r1", "timestamp": 10.25}),
        1_250,
    );
    let entry = buffer.entries.back().expect("a 404 is recorded");
    assert_eq!(entry.kind, "request_failed");
    assert_eq!(entry.status, Some(404));
    assert_eq!(entry.duration_ms, Some(250));
    assert_eq!(entry.resource_type.as_deref(), Some("Fetch"));
    assert_eq!(entry.url.as_deref(), Some("https://a.test/x"));
    assert!(entry.message.contains("404"), "{}", entry.message);

    // A transport failure carries the type and how long it ran, but no status.
    net(
        &mut buffer,
        "Network.requestWillBeSent",
        request_sent("r2", "https://a.test/y", "Image", 20.0),
        2_000,
    );
    net(
        &mut buffer,
        "Network.loadingFailed",
        serde_json::json!({"requestId": "r2", "timestamp": 20.5, "errorText": "net::ERR_FAILED"}),
        2_500,
    );
    let failed = buffer.entries.back().unwrap();
    assert_eq!((failed.status, failed.duration_ms), (None, Some(500)));
    assert_eq!(failed.resource_type.as_deref(), Some("Image"));
}

#[test]
fn slow_successful_requests_are_summarised_and_fast_ones_are_not() {
    let mut buffer = DiagnosticsBuffer::default();
    for (id, finished) in [("fast", 30.2), ("slow", 31.6)] {
        let started = 30.0;
        net(
            &mut buffer,
            "Network.requestWillBeSent",
            request_sent(id, &format!("https://a.test/{id}"), "Fetch", started),
            3_000,
        );
        net(
            &mut buffer,
            "Network.responseReceived",
            response(id, 200, started + 0.1),
            3_100,
        );
        net(
            &mut buffer,
            "Network.loadingFinished",
            serde_json::json!({"requestId": id, "timestamp": finished}),
            4_600,
        );
    }
    assert_eq!(
        buffer.entries.len(),
        1,
        "only the slow one is worth a ring slot"
    );
    let entry = &buffer.entries[0];
    assert_eq!(entry.kind, "request_slow");
    assert_eq!((entry.status, entry.duration_ms), (Some(200), Some(1600)));
    assert_eq!(buffer.requests_total, 2, "both still count as requests");
}

#[test]
fn time_filter_excludes_outside_range() {
    let mut buffer = DiagnosticsBuffer::default();
    for at in [100, 200, 300, 400] {
        buffer.ingest(
            "Runtime.consoleAPICalled",
            &console_api(&format!("m{at}")),
            at,
        );
    }
    let texts = |since, until| -> Vec<String> {
        select_entries(&buffer.entries, None, since, until)
            .iter()
            .map(|e| e.message.clone())
            .collect()
    };
    assert_eq!(
        texts(None, None),
        ["[log] m400", "[log] m300", "[log] m200", "[log] m100"]
    );
    // [since, until): since inclusive, until exclusive.
    assert_eq!(texts(Some(200), Some(400)), ["[log] m300", "[log] m200"]);
    assert_eq!(texts(Some(300), None), ["[log] m400", "[log] m300"]);
    assert_eq!(texts(None, Some(200)), ["[log] m100"]);
    assert!(texts(Some(500), None).is_empty());
    // The kind filter still composes with the window; `network` covers both
    // request kinds, `request_failed` only failures.
    buffer.push(DiagnosticEntry::new(250, "request_slow", "slow".into()));
    let kinds = |filter| -> Vec<&'static str> {
        select_entries(&buffer.entries, Some(filter), Some(200), Some(300))
            .iter()
            .map(|e| e.kind)
            .collect()
    };
    assert_eq!(kinds("network"), ["request_slow"]);
    assert!(kinds("request_failed").is_empty());
    assert_eq!(kinds("console"), ["console"]);
}

#[test]
fn sensitive_url_values_stay_redacted_in_summaries() {
    let mut buffer = DiagnosticsBuffer::default();
    let url = "https://u:p@h.test/x?token=abc&keep=1#frag";
    net(
        &mut buffer,
        "Network.requestWillBeSent",
        request_sent("r1", url, "Image", 1.0),
        10,
    );
    net(
        &mut buffer,
        "Network.responseReceived",
        response("r1", 403, 1.1),
        11,
    );
    net(
        &mut buffer,
        "Network.loadingFinished",
        serde_json::json!({"requestId": "r1", "timestamp": 1.2}),
        12,
    );
    net(
        &mut buffer,
        "Network.requestWillBeSent",
        request_sent("r2", url, "Image", 2.0),
        20,
    );
    net(
        &mut buffer,
        "Network.loadingFailed",
        serde_json::json!({"requestId": "r2", "timestamp": 2.1, "errorText": "net::ERR_X"}),
        21,
    );
    assert_eq!(buffer.entries.len(), 2);
    for entry in &buffer.entries {
        assert_eq!(
            entry.url.as_deref(),
            Some("https://h.test/x?token=redacted&keep=1")
        );
    }
}

#[test]
fn headers_and_bodies_are_never_collected() {
    let mut buffer = DiagnosticsBuffer::default();
    net(
        &mut buffer,
        "Network.requestWillBeSent",
        request_sent("r1", "https://a.test/x", "Fetch", 1.0),
        10,
    );
    net(
        &mut buffer,
        "Network.responseReceived",
        response("r1", 500, 1.1),
        11,
    );
    net(
        &mut buffer,
        "Network.loadingFinished",
        serde_json::json!({"requestId": "r1", "timestamp": 1.2}),
        12,
    );
    let report: String = buffer
        .entries
        .iter()
        .map(|e| {
            format!(
                "{} {} {:?} {:?} {:?} {:?}",
                e.kind, e.message, e.url, e.detail, e.status, e.resource_type
            )
        })
        .collect();
    for secret in [
        "SECRET-BEARER",
        "SECRET-POST-BODY",
        "SECRET-COOKIE",
        "SECRET-HEADER",
        "Authorization",
        "Set-Cookie",
    ] {
        assert!(!report.contains(secret), "{secret} leaked into {report}");
    }
    assert_eq!(buffer.entries.len(), 1);
}

#[test]
fn file_chooser_is_intercepted_and_cancelled_for_the_page() {
    let now = Instant::now();
    // An agent action arms it; the person's input never does.
    assert_eq!(chooser_step(true, false, None, now), ChooserStep::Arm);
    assert_eq!(chooser_step(true, true, None, now), ChooserStep::Keep);
    assert_eq!(chooser_step(false, false, None, now), ChooserStep::Keep);
    // `cancel: true` is what gives the page its `cancel` event.
    assert_eq!(
        chooser_intercept_params(true),
        serde_json::json!({"enabled": true, "cancel": true})
    );
    assert_eq!(
        chooser_intercept_params(false),
        serde_json::json!({"enabled": false})
    );
}

#[test]
fn pending_chooser_never_blocks_the_target_queue() {
    // Interception only ever *removes* a dialog: it is armed for the action and
    // its grace, never held, and the person disarms it at once.
    let now = Instant::now();
    let until = now + CHOOSER_GRACE;
    assert_eq!(
        chooser_step(true, false, Some(until), now),
        ChooserStep::Refresh
    );
    assert_eq!(
        chooser_step(false, false, Some(until), now),
        ChooserStep::Keep
    );
    assert_eq!(
        chooser_step(false, false, Some(until), until),
        ChooserStep::Disarm
    );
    assert_eq!(
        chooser_step(false, false, Some(until), until + Duration::from_secs(5)),
        ChooserStep::Disarm
    );
    // A person who starts typing/clicking mid-action gets the real chooser back.
    assert_eq!(
        chooser_step(true, true, Some(until), now),
        ChooserStep::Disarm
    );
}

#[test]
fn url_normalization_preserves_path_query_and_fragment() {
    assert!(urls_equivalent(
        "https://EXAMPLE.test:443",
        "https://example.test/"
    ));
    for (a, b) in [
        ("https://example.test/docs", "https://example.test/docs/"),
        ("https://example.test/?q=a", "https://example.test/?q=a/"),
        (
            "https://example.test/#anchor",
            "https://example.test/#anchor/",
        ),
    ] {
        assert!(!urls_equivalent(a, b), "{a} must navigate to {b}");
    }
}

#[test]
fn a_background_project_with_a_page_is_available() {
    let a = TargetKey {
        context: project(1),
        tab: 0,
    };
    let targets = HashMap::from([(a, identity(a.context, 1))]);
    assert!(scope_available(&targets, Some(project(2)), project(1)));
    assert!(scope_available(&targets, None, project(1)));
    // The project on screen counts even before its first page exists.
    assert!(scope_available(&targets, Some(project(2)), project(2)));
}

#[test]
fn a_project_never_opened_stays_unavailable() {
    let a = TargetKey {
        context: project(1),
        tab: 0,
    };
    let targets = HashMap::from([(a, identity(a.context, 1))]);
    assert!(!scope_available(&targets, Some(project(2)), project(3)));
}

#[test]
fn the_global_scope_still_needs_to_be_on_screen() {
    let home = Context {
        project_id: None,
        home: true,
    };
    let key = TargetKey {
        context: home,
        tab: 0,
    };
    let targets = HashMap::from([(key, identity(home, 1))]);
    assert!(!scope_available(&targets, Some(project(1)), home));
    assert!(scope_available(&targets, Some(home), home));
}

#[test]
fn only_a_plain_command_f_opens_the_find_bar() {
    use super::is_find_chord;
    use super::is_quit_chord;
    assert!(is_quit_chord("q", true, false));
    assert!(!is_quit_chord("q", false, false), "typing q in the page");
    assert!(!is_quit_chord("q", true, true), "⌃⌘Q locks the screen");
    assert!(is_find_chord("f", true, false));
    assert!(is_find_chord("F", true, false), "caps lock");
    assert!(!is_find_chord("f", false, false), "typing f in the page");
    assert!(!is_find_chord("f", true, true), "⌃⌘F is full screen");
    assert!(!is_find_chord("g", true, false));
}

#[test]
fn background_default_tab_is_the_one_last_shown() {
    let tab = |tab| TargetKey {
        context: project(1),
        tab,
    };
    let last = HashMap::from([(project(1), 1)]);
    assert!(default_tab_flag(tab(1), &last, false));
    // Rendering a sibling off screen makes the engine call it active too; the tab
    // the person saw stays the only default, on screen or not.
    assert!(!default_tab_flag(tab(0), &last, true));
    // Nothing shown yet: the engine's answer is all there is.
    assert!(default_tab_flag(tab(0), &HashMap::new(), true));
}

#[test]
fn an_absurd_deadline_cannot_overflow_the_render_window() {
    let now = Instant::now();
    let cap = Duration::from_millis(browser_use::v2::MAX_COMMAND_TIMEOUT_MS);
    assert_eq!(
        background_render_until(now, u64::MAX),
        now + cap + BACKGROUND_RENDER_IDLE
    );
    assert_eq!(
        background_render_until(now, 1_000),
        now + Duration::from_secs(1) + BACKGROUND_RENDER_IDLE
    );
}

#[test]
fn popup_goes_to_the_project_that_owns_the_page() {
    assert_eq!(popup_destination(project(7)), PopupDestination::Project(7));
    let home = Context {
        project_id: None,
        home: true,
    };
    assert_eq!(popup_destination(home), PopupDestination::Home);
}

#[test]
fn background_render_lasts_until_idle_and_is_never_shortened() {
    let key = TargetKey {
        context: project(1),
        tab: 0,
    };
    let now = Instant::now();
    let at = |secs| now + Duration::from_secs(secs);
    let mut render = BackgroundRender::default();
    assert!(!render.is_active(&key, now));
    render.touch(key, at(60));
    // A shorter request that arrives later must not cut a longer one off.
    render.touch(key, at(10));
    assert!(render.is_active(&key, at(59)));
    assert!(!render.is_active(&key, at(60)));
    assert_eq!(render.next_expiry(), Some(at(60)));
}

#[test]
fn expired_pages_are_returned_once() {
    let tab = |tab| TargetKey {
        context: project(1),
        tab,
    };
    let now = Instant::now();
    let mut render = BackgroundRender::default();
    render.touch(tab(0), now + Duration::from_secs(1));
    render.touch(tab(1), now + Duration::from_secs(100));
    assert_eq!(
        render.take_expired(now + Duration::from_secs(2)),
        vec![tab(0)]
    );
    assert!(render.take_expired(now + Duration::from_secs(2)).is_empty());
    render.forget(&tab(1));
    assert_eq!(render.next_expiry(), None);
}

#[test]
fn hidden_tabs_and_background_projects_remain_owned() {
    let a = TargetKey {
        context: project(1),
        tab: 0,
    };
    let b = TargetKey {
        context: project(2),
        tab: 0,
    };
    let targets = HashMap::from([(a, identity(a.context, 1)), (b, identity(b.context, 2))]);
    // Ownership does not depend on the empty visible surface list when Web
    // is hidden, nor on which of these two projects is foreground.
    assert!(retired_targets(&targets, &[(a.context, 0), (b.context, 0)]).is_empty());
    assert_eq!(retired_targets(&targets, &[(b.context, 0)]), vec![a]);
    assert_eq!(retired_targets(&targets, &[(a.context, 0)]), vec![b]);
}

#[test]
fn queued_events_keep_owner_and_full_generation_identity() {
    let a = TargetKey {
        context: project(1),
        tab: 0,
    };
    let b = TargetKey {
        context: project(2),
        tab: 0,
    };
    let targets = HashMap::from([(a, identity(a.context, 1)), (b, identity(b.context, 2))]);
    let mut event = CefPageEvent {
        context: a.context,
        tab: 0,
        identity: targets[&a].clone(),
        page: CefPageUpdate::Title("background A".into()),
    };
    assert!(event_matches(&targets, &HashSet::new(), &event));
    event.context = b.context;
    assert!(!event_matches(&targets, &HashSet::new(), &event));
    event.context = a.context;
    event.identity.generation = TargetGeneration::new(99);
    assert!(!event_matches(&targets, &HashSet::new(), &event));
    event.identity = targets[&a].clone();
    event.identity.session = BrowserSessionId::new("old-session").unwrap();
    assert!(!event_matches(&targets, &HashSet::new(), &event));
    event.identity = targets[&a].clone();
    assert!(!event_matches(&targets, &HashSet::from([a]), &event));
    assert!(!event_matches(&HashMap::new(), &HashSet::new(), &event));
}

#[test]
fn stored_captures_land_whole_and_the_area_stays_at_its_cap() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("screenshots");
    fn spec(now_ms: u64, request_id: &str) -> browser_use::capture::ArtifactNameSpec<'_> {
        browser_use::capture::ArtifactNameSpec {
            now_ms,
            kind: browser_use::v2::CaptureKindV2::Viewport,
            format: browser_use::v2::CaptureFormatV2::Png,
            scope_segment: "project-p7",
            request_id,
        }
    }
    std::fs::create_dir_all(&root).unwrap();
    // A file this module never named must survive every sweep, however old.
    std::fs::write(root.join("foreign.txt"), b"keep").unwrap();

    let id = store_capture(&root, &spec(1_795_512_612_000, "req-a"), b"png-bytes").unwrap();
    assert!(id.starts_with("screenshots/"), "{id}");
    assert!(!std::path::Path::new(&id).is_absolute(), "{id}");
    let name = id.rsplit_once('/').unwrap().1;
    assert_eq!(std::fs::read(root.join(name)).unwrap(), b"png-bytes");
    // The transient write is renamed into place, never left behind.
    assert!(!root.join(format!("{name}.part")).exists());

    // A re-reported request rewrites its own artifact instead of leaking a
    // second one, so a retry after an unknown result cannot fill the area.
    let again = store_capture(&root, &spec(1_795_512_612_000, "req-a"), b"second").unwrap();
    assert_eq!(again, id);
    assert_eq!(std::fs::read(root.join(name)).unwrap(), b"second");

    let cap = browser_use::capture::ArtifactRetention::default().max_files;
    let mut newest = String::new();
    for index in 0..cap + 3 {
        let id = store_capture(
            &root,
            &spec(1_795_512_612_000 + (index as u64 + 1) * 1_000, "req-sweep"),
            b"x",
        )
        .unwrap();
        newest = id.rsplit_once('/').unwrap().1.to_owned();
    }
    let artifacts: Vec<String> = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().to_string_lossy().into_owned();
            browser_use::capture::is_artifact_name(&name).then_some(name)
        })
        .collect();
    assert_eq!(artifacts.len(), cap, "the steady state is exactly the cap");
    assert!(
        artifacts.contains(&newest),
        "the last capture is still there"
    );
    assert!(
        !artifacts.iter().any(|artifact| artifact == name),
        "the oldest capture was swept"
    );
    assert!(root.join("foreign.txt").exists());
}

#[test]
fn diagnostic_urls_drop_credentials_and_sensitive_query_values() {
    let url =
        redact_url("https://user:pass@example.test/path?ok=1&access_token=secret&sig=abc#fragment");
    assert_eq!(
        url,
        "https://example.test/path?ok=1&access_token=redacted&sig=redacted"
    );
    assert!(!url.contains("user:pass"));
    assert!(!url.contains("secret"));
    assert!(!url.contains("fragment"));
}

#[test]
fn diagnostic_urls_are_capped() {
    let long = format!(
        "https://example.test/{}",
        "a".repeat(DIAGNOSTICS_URL_CAP + 10)
    );
    let url = redact_url(&long);
    assert!(url.chars().count() <= DIAGNOSTICS_URL_CAP + 1, "{url}");
    assert!(url.ends_with('…'));
}

#[test]
fn diagnostics_ring_bounds_and_counts_dropped_entries() {
    let mut buffer = DiagnosticsBuffer::default();
    for index in 0..(DIAGNOSTICS_CAP + 3) {
        buffer.push(DiagnosticEntry::new(
            index as u64,
            "console",
            format!("m{index}"),
        ));
    }
    assert_eq!(buffer.entries.len(), DIAGNOSTICS_CAP);
    assert_eq!(buffer.dropped, 3);
    assert_eq!(buffer.entries.front().unwrap().message, "m3");
    assert_eq!(
        buffer.entries.back().unwrap().message,
        format!("m{}", DIAGNOSTICS_CAP + 2)
    );
}

#[test]
fn network_requests_are_bounded_and_redirects_do_not_double_count() {
    let mut buffer = DiagnosticsBuffer::default();
    buffer.remember_request("r1", "https://example.test/a".into(), "POST".into());
    buffer.remember_request("r1", "https://example.test/b".into(), "GET".into());
    assert_eq!(buffer.requests_total, 1);
    assert_eq!(
        buffer.request("r1"),
        Some(("https://example.test/b".into(), "GET".into()))
    );

    for index in 0..(NETWORK_REQUEST_CAP + 2) {
        buffer.remember_request(
            &format!("n{index}"),
            "https://example.test/".into(),
            "GET".into(),
        );
    }
    assert_eq!(buffer.requests.len(), NETWORK_REQUEST_CAP);
    assert_eq!(
        buffer.requests_total,
        (NETWORK_REQUEST_CAP + 3) as u64,
        "r1 plus every distinct new id"
    );
    assert!(buffer.request("r1").is_none(), "oldest ids are evicted");
}

#[test]
fn console_text_flattens_values_and_descriptions() {
    let params = serde_json::json!({
        "args": [{"value": "hello"}, {"value": 42}, {"description": "Object"}]
    });
    assert_eq!(console_text(&params), "hello 42 Object");
}

#[test]
fn completing_an_observation_records_the_snapshot_for_later_refs() {
    use browser_use::v2::{
        ActionV2, BrowserRequestV2, ObservationV2, ProjectKey, RequestId, SCHEMA_VERSION, Scope,
        TargetRef,
    };

    let key = TargetKey {
        context: Context {
            project_id: Some(1),
            home: false,
        },
        tab: 0,
    };
    let target = TargetRef {
        target_id: "inst:target-1".into(),
        generation: 3,
    };
    let request = BrowserRequestV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new("req-1").unwrap(),
        scope: Scope::Project {
            project: ProjectKey::new("p1").unwrap(),
        },
        target: Some(target.clone()),
        action: ActionV2::Observe {
            all_frames: false,
            include_shadow_dom: false,
            page: None,
            visible_only: None,
            max_elements: None,
            include_accessibility: None,
            max_text_chars: None,
        },
        deadline_ms: browser_use::now_ms() + 1_000,
        expected_document: None,
        limits: None,
    };
    let observation = |snapshot_id: &str| ObservationV2 {
        target: target.clone(),
        frame_id: "main".into(),
        document_id: "doc-1".into(),
        snapshot_id: snapshot_id.into(),
        url: "https://example.test/".into(),
        title: "test".into(),
        loading: false,
        viewport: Default::default(),
        frames: Vec::new(),
        text: None,
        elements: Vec::new(),
        truncated: Vec::new(),
        accessibility: Vec::new(),
        next_page: None,
    };

    let mut snapshots = std::collections::HashMap::new();
    let result = complete_native_observation(
        &mut snapshots,
        &request,
        target.clone(),
        "doc-1",
        key,
        observation("snap-1"),
    );
    assert_eq!(snapshots.get(&key).map(String::as_str), Some("snap-1"));
    assert_eq!(
        result.observation.as_ref().unwrap().snapshot_id,
        "snap-1",
        "the result and the recorded ref scope must agree"
    );

    // A second observation replaces the scope; refs from the first are stale.
    let _ = complete_native_observation(
        &mut snapshots,
        &request,
        target.clone(),
        "doc-1",
        key,
        observation("snap-2"),
    );
    assert_eq!(snapshots.get(&key).map(String::as_str), Some("snap-2"));
}

#[test]
fn key_chords_parse_modifiers_and_named_keys() {
    assert_eq!(parse_key_chord("Enter").unwrap(), (0, "Enter".into()));
    assert_eq!(
        parse_key_chord("Meta+Shift+A").unwrap(),
        (4 | 8, "A".into())
    );
    assert_eq!(
        parse_key_chord("control+ArrowDown").unwrap(),
        (2, "ArrowDown".into())
    );
    assert!(parse_key_chord("   ").is_err());
    assert!(parse_key_chord("Hyper+A").unwrap_err().contains("modifier"));

    let enter = key_descriptor("Enter", 0).unwrap();
    assert_eq!((enter.key.as_str(), enter.virtual_key), ("Enter", 13));
    assert_eq!(enter.text.as_deref(), Some("\r"));
    let tap = key_descriptor("tab", 0).unwrap();
    assert_eq!((tap.code.as_str(), tap.virtual_key), ("Tab", 9));
    assert!(tap.text.is_none());
    let letter = key_descriptor("a", 0).unwrap();
    assert_eq!((letter.code.as_str(), letter.virtual_key), ("KeyA", 65));
    let shifted = key_descriptor("a", 8).unwrap();
    assert_eq!(shifted.key, "A");
    let digit = key_descriptor("7", 0).unwrap();
    assert_eq!((digit.code.as_str(), digit.virtual_key), ("Digit7", 55));
    assert!(key_descriptor("F13", 0).is_err());
    assert!(key_descriptor("不", 0).is_err());
}

#[test]
fn awaiting_user_on_certificate_error() {
    // net::ERR_CERT_* range is a person's decision (proceed anyway), never the agent's.
    assert!(is_certificate_error(-202)); // AUTHORITY_INVALID
    assert!(is_certificate_error(-200));
    assert!(is_certificate_error(-219));
    assert!(!is_certificate_error(-3)); // aborted: not a failure to report
    assert!(!is_certificate_error(-105)); // name not resolved
    assert!(!is_certificate_error(-220));
    let mut tracker = browser_use::takeover::TakeoverTracker::default();
    tracker.awaiting_user();
    assert_eq!(
        tracker.state(),
        browser_use::takeover::TakeoverState::AwaitingUser
    );
    assert!(tracker.can_write().is_err());
}

#[test]
fn awaiting_user_clears_when_the_page_navigates_away() {
    let held = "https://127.0.0.1:4433/".to_owned();
    // The interstitial for the failed navigation itself keeps the hold ...
    assert!(cert_hold_applies(Some(&held), "https://127.0.0.1:4433/"));
    // ... any other page, or no hold at all, does not.
    assert!(!cert_hold_applies(Some(&held), "http://127.0.0.1:8000/"));
    assert!(!cert_hold_applies(None, "https://127.0.0.1:4433/"));
    let mut tracker = browser_use::takeover::TakeoverTracker::default();
    tracker.awaiting_user();
    tracker.observed();
    assert_eq!(tracker.state(), browser_use::takeover::TakeoverState::Idle);
    assert!(tracker.can_write().is_ok());
}

#[test]
fn leaving_the_certificate_interstitial_releases_the_hold_even_for_the_same_url() {
    let key = TargetKey {
        context: Context {
            project_id: Some(1),
            home: false,
        },
        tab: 0,
    };
    let url = "https://127.0.0.1:4433/";
    let held = || {
        (
            HashMap::from([(key, url.to_owned())]),
            HashMap::from([(key, "certificate_error".to_owned())]),
        )
    };
    // The interstitial itself and subframes leave the hold in place.
    for (nav_url, is_main) in [("chrome-error://chromewebdata/", true), (url, false)] {
        let (mut holds, mut challenges) = held();
        release_cert_hold(&mut holds, &mut challenges, key, nav_url, is_main);
        assert!(holds.contains_key(&key) && challenges.contains_key(&key));
    }
    // "Proceed" loads the very URL that failed.
    let (mut holds, mut challenges) = held();
    release_cert_hold(&mut holds, &mut challenges, key, url, true);
    assert!(holds.is_empty() && challenges.is_empty());
    // A login challenge that has nothing to do with certificates stays.
    let mut holds = HashMap::new();
    let mut challenges = HashMap::from([(key, "password".to_owned())]);
    release_cert_hold(&mut holds, &mut challenges, key, url, true);
    assert!(challenges.contains_key(&key));
}

#[test]
fn awaiting_user_does_not_read_password_values() {
    // The login/captcha probe only checks that a visible field exists; it must
    // never read what the person typed into it.
    for forbidden in [
        ".value",
        "textContent",
        "innerText",
        "innerHTML",
        "autocomplete",
    ] {
        assert!(
            !AUTH_PROBE_SCRIPT.contains(forbidden),
            "auth probe must not touch {forbidden}"
        );
    }
    assert!(AUTH_PROBE_SCRIPT.contains("input[type=\"password\"]"));
}

/// A renderer crash leaves the tab with a dead page; `reload` is the way back, and
/// the crash mark only clears once the navigation it starts is ready. So a history
/// action must still find the crashed target instead of refusing it. (The lookup
/// takes no crash state at all, so a refusal cannot creep back in unnoticed; the
/// real-renderer check is `scripts/cef/measure-crash-recovery.py`.)
#[test]
fn a_crashed_page_can_still_be_reloaded() {
    let context = project(1);
    let tab = key(context, 0);
    let identity = identity(context, 1);
    let wanted = target_ref_for("inst", &identity);
    let found = pick_nav_target(vec![(tab, identity.clone())], "inst", Some(&wanted));
    assert_eq!(found.map(|(found_key, _)| found_key), Ok(tab));
}

#[test]
fn history_actions_still_refuse_an_unknown_target() {
    let context = project(1);
    let tab = key(context, 0);
    let known = identity(context, 1);
    let other = target_ref_for("inst", &identity(context, 2));

    let refused = pick_nav_target(vec![(tab, known)], "inst", Some(&other));
    assert_eq!(
        refused.map(|(found_key, _)| found_key).unwrap_err().0,
        browser_use::v2::ErrorClassV2::TargetUnavailable
    );
    assert_eq!(
        pick_nav_target(vec![], "inst", None)
            .map(|(found_key, _)| found_key)
            .unwrap_err()
            .0,
        browser_use::v2::ErrorClassV2::InvalidParams
    );
}

/// Navigating is the way out of a crashed, loading or document-less page, so the
/// lookup takes the named target, or the scope's only one, and nothing more.
#[test]
fn navigate_finds_the_only_page_when_no_target_is_named() {
    let context = project(1);
    let tab = key(context, 0);
    let only = identity(context, 1);
    let found = pick_navigate_target(vec![(tab, only)], "inst", None);
    assert_eq!(found.map(|(found_key, _)| found_key), Ok(tab));
}

#[test]
fn navigate_without_a_target_needs_exactly_one_page() {
    let context = project(1);
    let none = pick_navigate_target(vec![], "inst", None).map(|(found_key, _)| found_key);
    assert_eq!(
        none.unwrap_err().0,
        browser_use::v2::ErrorClassV2::TargetUnavailable
    );
    let two = pick_navigate_target(
        vec![
            (key(context, 0), identity(context, 1)),
            (key(context, 1), identity(context, 2)),
        ],
        "inst",
        None,
    )
    .map(|(found_key, _)| found_key);
    assert_eq!(
        two.unwrap_err().0,
        browser_use::v2::ErrorClassV2::AmbiguousTarget
    );
}

#[test]
fn navigate_still_refuses_a_target_that_is_gone() {
    let context = project(1);
    let gone = target_ref_for("inst", &identity(context, 9));
    let refused = pick_navigate_target(
        vec![(key(context, 0), identity(context, 1))],
        "inst",
        Some(&gone),
    )
    .map(|(found_key, _)| found_key);
    assert_eq!(
        refused.unwrap_err().0,
        browser_use::v2::ErrorClassV2::TargetUnavailable
    );
}

/// 引擎没起来时 `browser_targets` 怎么说:面板还没上过屏是常态,要告诉 agent 下一步;
/// 启动失败或正在退出是故障,要带原因。
#[test]
fn a_tab_list_without_an_engine_says_why() {
    let mut gate = EngineGate::default();
    let waiting = gate.unavailable_reason();
    assert!(waiting.contains("open the browser panel"), "{waiting}");

    gate.record_failure(InitError::StartFailed("boom".into()));
    let failed = gate.unavailable_reason();
    assert!(failed.contains("boom"), "{failed}");

    let mut gate = EngineGate::default();
    gate.close();
    assert!(gate.unavailable_reason().contains("shutting down"));
}

#[test]
fn a_page_taken_with_the_button_stays_taken_across_observes() {
    use dozer_core::browser_use::takeover::{TakeoverState, TakeoverTracker};
    let key = TargetKey {
        context: Context {
            project_id: Some(1),
            home: false,
        },
        tab: 1,
    };
    let mut held = HashSet::new();
    let mut tracker = TakeoverTracker::default();
    tracker.user_input();
    held.insert(key);
    observed_unless_held(&held, key, &mut tracker);
    assert_eq!(tracker.state(), TakeoverState::UserTakingOver);
    assert!(!tracker.agent_started());
    held.clear();
    observed_unless_held(&held, key, &mut tracker);
    assert!(tracker.agent_started());
}
