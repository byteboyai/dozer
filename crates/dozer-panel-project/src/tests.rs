//! Project 面板 state/update 的测试(逐字搬自 Dozer `extensions/project.rs`)。

use super::*;
use crate::disk::{DISK_USAGE_EXCLUDE, compute_blank_info, dir_size_excluding};
use crate::fakes::testing::{TIMEOUT, offline_ctx, runtime};
use crate::fakes::{FakeMemory, FakeProject, batch};
use crate::i18n::stable;
use crate::scaffold;
use dozer_panel_host::NoticeLevel;
use dozer_services::{ServiceError, ServiceErrorKind};
use std::path::PathBuf;
use std::sync::{Mutex, mpsc};

fn new_ws() -> WorkspaceState {
    WorkspaceState::default()
}

fn test_repo_path() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("dozer-project-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn test_services() -> dozer_services::Services {
    crate::fakes::base_services()
}

#[test]
fn git_refreshed_updates_four_fields() {
    let mut ws = new_ws();
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::GitRefreshed(
            1,
            Some("main".to_string()),
            true,
            vec!["https://x.git".to_string()],
        ),
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert_eq!(ws.branch.as_deref(), Some("main"));
    assert!(ws.dirty);
    assert_eq!(ws.remote_url.as_slice(), ["https://x.git"]);
}

#[test]
fn snapshot_applied_is_pure_and_updates_all_git_fields() {
    let mut ws = new_ws();
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::SnapshotApplied(
            1,
            GitSnapshot {
                branch: Some("feature".into()),
                dirty: true,
                remote_urls: vec!["https://x.git".into()],
            },
        ),
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| panic!("纯快照应用不应发起异步请求"),
    );
    assert_eq!(ws.branch(), Some("feature"));
    assert!(ws.dirty());
    assert_eq!(ws.remote_url.as_slice(), ["https://x.git"]);
}

#[test]
fn branch_and_dirty_accessors_read_current_state() {
    let mut ws = new_ws();
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::GitRefreshed(1, Some("main".to_string()), true, vec![]),
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert_eq!(ws.branch(), Some("main"));
    assert!(ws.dirty());
}

#[test]
fn name_edit_start_prefills_current_name() {
    let mut ws = new_ws();
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::NameEditStart,
        1,
        "旧名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert_eq!(ws.name_editing.as_deref(), Some("旧名字"));
}

#[test]
fn name_edit_submit_same_name_closes_without_request() {
    let mut ws = new_ws();
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::NameEditStart,
        1,
        "同名",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert!(ws.name_edit_focus_pending, "点项目名应置一次性聚焦标记");
    update(
        &mut ws,
        Message::NameEditSubmit,
        1,
        "同名",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert!(ws.name_editing.is_none());
    assert!(!ws.error.is_some(), "同名不改名不应报错");
}

#[test]
fn name_renamed_ok_clears_editing_state() {
    let mut ws = new_ws();
    ws.name_editing = Some("新名字".into());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let project = dozer_model::ProjectInfo {
        id: 1,
        path: "/repo".into(),
        name: "新名字".into(),
        last_active_ms: 0,
        created_ms: 0,
        updated_ms: 0,
    };
    update(
        &mut ws,
        Message::NameRenamed(1, Ok(project)),
        1,
        "旧名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert!(ws.name_editing.is_none());
    assert!(ws.error.is_none());
}

#[test]
fn name_renamed_err_keeps_editing_state_and_sets_error() {
    let mut ws = new_ws();
    ws.name_editing = Some("新名字".into());
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::NameRenamed(1, Err(Some("连接失败".into()))),
        1,
        "旧名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert_eq!(ws.name_editing.as_deref(), Some("新名字"));
    assert!(ws.error.is_some());
}

#[test]
fn dir_size_excluding_sums_files_and_skips_excluded_dirs() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "12345").unwrap(); // 5 bytes
    std::fs::create_dir(dir.path().join("target")).unwrap();
    std::fs::write(dir.path().join("target").join("big.bin"), vec![0u8; 1000]).unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src").join("b.txt"), "12").unwrap(); // 2 bytes
    let size = dir_size_excluding(dir.path(), &DISK_USAGE_EXCLUDE);
    assert_eq!(size, 7); // 5 + 2, target 整个跳过
}

#[test]
fn dir_size_excluding_empty_dir_is_zero() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(dir_size_excluding(dir.path(), &DISK_USAGE_EXCLUDE), 0);
}

#[test]
fn disk_usage_loaded_sets_field() {
    let mut ws = new_ws();
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::DiskUsageLoaded(1, 12345),
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert_eq!(ws.disk_usage_bytes, Some(12345));
}

#[test]
fn refresh_project_info_recomputes_disk_and_clears_pending() {
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "12345").unwrap();
    let mut ws = new_ws();
    let (emit, rx) = collect();
    update(
        &mut ws,
        Message::RefreshProjectInfo,
        1,
        "demo",
        dir.path(),
        &test_services(),
        rt.handle(),
        emit,
    );
    assert!(ws.refresh_pending);
    let mut saw_disk = false;
    let mut saw_git = false;
    while !(saw_disk && saw_git) {
        let msg = rx.recv_timeout(TIMEOUT).expect("刷新应有结果");
        if matches!(&msg, Message::DiskUsageLoaded(1, _)) {
            saw_disk = true;
        }
        if matches!(&msg, Message::SnapshotApplied(1, _)) {
            saw_git = true;
        }
        update(
            &mut ws,
            msg,
            1,
            "demo",
            dir.path(),
            &test_services(),
            rt.handle(),
            |_| {},
        );
    }
    assert_eq!(ws.disk_usage_bytes, Some(5));
    assert!(!ws.refresh_pending);
}

#[test]
fn refresh_failure_clears_pending_and_reports_a_toast() {
    let rt = runtime();
    let mut ws = new_ws();
    let (emit, rx) = collect();
    update(
        &mut ws,
        Message::RefreshProjectInfo,
        1,
        "demo",
        std::path::Path::new("/definitely/missing/dozer-project"),
        &test_services(),
        rt.handle(),
        emit,
    );
    assert!(ws.refresh_pending);
    let mut failed = None;
    while failed.is_none() {
        let msg = rx.recv_timeout(TIMEOUT).expect("应有刷新结果");
        if matches!(&msg, Message::RefreshFailed(1, _)) {
            failed = Some(msg);
        }
    }
    update(
        &mut ws,
        failed.unwrap(),
        1,
        "demo",
        std::path::Path::new("/definitely/missing/dozer-project"),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert!(!ws.refresh_pending);
    let toasts = ws.take_outbox();
    assert_eq!(toasts.len(), 1);
    assert_eq!(toasts[0].level, NoticeLevel::Error);
}

#[test]
fn description_edit_start_prefills_from_field() {
    let mut ws = new_ws();
    ws.description = Some("已有描述".to_string());
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::DescriptionEditStart,
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    let content = ws.description_editing.expect("进入编辑态");
    assert_eq!(content.text(), "已有描述");
}

#[test]
fn description_edit_submit_writes_to_disk_and_clears_editing() {
    let mut ws = new_ws();
    let dir = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let action = iced_widget::text_editor::Action::Edit(iced_widget::text_editor::Edit::Paste(
        std::sync::Arc::new("新描述内容".to_string()),
    ));
    update(
        &mut ws,
        Message::DescriptionEditStart,
        1,
        "名字",
        dir.path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    update(
        &mut ws,
        Message::DescriptionEditAction(action),
        1,
        "名字",
        dir.path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    update(
        &mut ws,
        Message::DescriptionEditSubmit,
        1,
        "名字",
        dir.path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert!(ws.description_editing.is_none());
    assert_eq!(ws.description.as_deref(), Some("新描述内容"));
    let on_disk = crate::meta::load_description(dir.path());
    assert_eq!(on_disk.as_deref(), Some("新描述内容"));
}

#[test]
fn description_edit_submit_empty_clears_field_and_file() {
    let mut ws = new_ws();
    let dir = tempfile::tempdir().unwrap();
    crate::meta::write_description(dir.path(), "旧描述").unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::DescriptionEditStart,
        1,
        "名字",
        dir.path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    // 清空编辑内容:直接提交空编辑器。
    update(
        &mut ws,
        Message::DescriptionEditSubmit,
        1,
        "名字",
        dir.path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert!(ws.description_editing.is_none());
    assert!(ws.description.is_none());
    assert!(crate::meta::load_description(dir.path()).is_none());
}

#[test]
fn link_add_appends_and_writes_disk() {
    let mut ws = new_ws();
    let repo = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::LinkAdd {
            target: links::LinkTarget::Docs,
            path: PathBuf::from("/repo/README.md"),
            kind: links::LinkKind::File,
        },
        1,
        "名字",
        repo.path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert_eq!(ws.links.docs.len(), 1);
    let loaded = links::load(repo.path()).unwrap();
    assert_eq!(loaded.docs.len(), 1);
}

#[test]
fn link_add_dedupes_existing_path() {
    let mut ws = new_ws();
    ws.links.docs.push(links::LinkEntry {
        path: PathBuf::from("/repo/README.md"),
        kind: links::LinkKind::File,
    });
    let repo = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::LinkAdd {
            target: links::LinkTarget::Docs,
            path: PathBuf::from("/repo/README.md"),
            kind: links::LinkKind::File,
        },
        1,
        "名字",
        repo.path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert_eq!(ws.links.docs.len(), 1);
}

#[test]
fn link_remove_deletes_and_writes_disk() {
    let mut ws = new_ws();
    ws.links.docs.push(links::LinkEntry {
        path: PathBuf::from("/repo/README.md"),
        kind: links::LinkKind::File,
    });
    let repo = tempfile::tempdir().unwrap();
    links::save(repo.path(), &ws.links).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::LinkRemove {
            target: links::LinkTarget::Docs,
            index: 0,
        },
        1,
        "名字",
        repo.path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert!(ws.links.docs.is_empty());
    assert!(links::load(repo.path()).unwrap().docs.is_empty());
}

#[test]
fn link_dir_toggle_expands_then_collapses() {
    let mut ws = new_ws();
    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir(repo.path().join("docs")).unwrap();
    std::fs::write(repo.path().join("docs").join("a.md"), "").unwrap();
    let docs_path = repo.path().join("docs");
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::LinkDirToggle {
            target: links::LinkTarget::Docs,
            path: docs_path.clone(),
        },
        1,
        "名字",
        repo.path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert_eq!(
        ws.expanded_link_dirs.get(&docs_path).map(|r| r.len()),
        Some(1)
    );
    update(
        &mut ws,
        Message::LinkDirToggle {
            target: links::LinkTarget::Docs,
            path: docs_path.clone(),
        },
        1,
        "名字",
        repo.path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert!(!ws.expanded_link_dirs.contains_key(&docs_path));
}

#[test]
fn link_dir_toggle_selects_the_entry() {
    let mut ws = new_ws();
    let repo = tempfile::tempdir().unwrap();
    std::fs::create_dir(repo.path().join("docs")).unwrap();
    let docs_path = repo.path().join("docs");
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::LinkDirToggle {
            target: links::LinkTarget::Docs,
            path: docs_path.clone(),
        },
        1,
        "名字",
        repo.path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert_eq!(ws.selected_link.as_deref(), Some(docs_path.as_path()));
}

#[test]
fn link_select_only_marks_selection_without_expanding() {
    let mut ws = new_ws();
    let repo = tempfile::tempdir().unwrap();
    let child = repo.path().join("docs").join("sub");
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::LinkSelect {
            target: links::LinkTarget::Docs,
            path: child.clone(),
        },
        1,
        "名字",
        repo.path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert_eq!(ws.selected_link.as_deref(), Some(child.as_path()));
    assert!(ws.expanded_link_dirs.is_empty());
}

#[test]
fn scaffold_done_is_a_pure_noop() {
    let mut ws = new_ws();
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::ScaffoldDone,
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert!(ws.scaffold_run.is_none());
}

#[test]
fn repair_project_sets_pending_scaffold_run() {
    let mut ws = new_ws();
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::RepairProject,
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert!(ws.scaffold_popup_open);
    let run = ws.scaffold_run.expect("弹窗状态应已初始化");
    assert_eq!(run.steps.len(), 5);
    assert!(
        run.steps
            .iter()
            .all(|(_, s)| matches!(s, ScaffoldStepState::Pending))
    );
    assert_eq!(run.backfill, BackfillStepState::Pending);
    assert!(!run.started, "打开弹窗只预览,点开始才执行");
}

#[test]
fn opening_repair_popup_lists_steps_without_counting_or_writing() {
    let rt = runtime();
    let fake = FakeProject::default();
    let services = fake.clone().into_services();
    let dir = tempfile::tempdir().unwrap();
    let mut ws = new_ws();
    let rx = run(&mut ws, Message::RepairProject, 1, &services, &rt);
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(20))
            .is_err(),
        "打开弹窗不应起任何统计/写操作"
    );
    let run = ws.scaffold_run.as_ref().unwrap();
    assert!(!run.started);
    assert!(ws.scaffold_popup_open);
    assert_eq!(run.backfill, BackfillStepState::Pending);
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    assert!(!dir.path().join("README.md").exists());
}

#[test]
fn closing_popup_before_start_discards_without_writing() {
    let rt = runtime();
    let fake = FakeProject::default();
    let services = fake.clone().into_services();
    let mut ws = new_ws();
    ws.scaffold_run = Some(ScaffoldRunState::pending(true));
    ws.scaffold_popup_open = true;
    run(&mut ws, Message::ScaffoldPopupClose, 1, &services, &rt);
    assert!(ws.scaffold_run.is_none());
    assert!(!ws.scaffold_popup_open);
    assert!(fake.calls().is_empty());
}

#[test]
fn closing_popup_after_start_keeps_background_run_and_cancel_calls_service() {
    let rt = runtime();
    let fake = FakeProject::default();
    let services = fake.clone().into_services();
    let mut ws = new_ws();
    let mut run_state = ScaffoldRunState::pending(true);
    run_state.started = true;
    run_state.batch_id = Some(7);
    run_state.backfill = BackfillStepState::Running(BackfillProgress {
        total: 3,
        ..Default::default()
    });
    ws.scaffold_run = Some(run_state);
    ws.scaffold_popup_open = true;
    run(&mut ws, Message::ScaffoldPopupClose, 1, &services, &rt);
    assert!(!ws.scaffold_popup_open);
    assert!(
        ws.scaffold_run.as_ref().unwrap().background_running(),
        "关闭弹窗只能收起,后台修复/补总结继续"
    );
    let rx = run(&mut ws, Message::SummaryBackfillCancel, 1, &services, &rt);
    assert!(ws.scaffold_run.as_ref().unwrap().cancel_pending);
    let reply = recv_n(&rx, 1).remove(0);
    run(&mut ws, reply, 1, &services, &rt);
    assert!(!ws.scaffold_run.as_ref().unwrap().cancel_pending);
    assert_eq!(fake.calls(), ["cancel_summary_batch(7)"]);
}

#[test]
fn starting_repair_runs_once_and_ignores_duplicate_start() {
    use dozer_model::SummaryBatchPreview;
    let rt = runtime();
    let fake = FakeProject::default()
        .with_preview(Ok(SummaryBatchPreview {
            total: 1,
            to_generate: 1,
            skipped: 0,
            active_batch: None,
        }))
        .with_submit(Ok((7, 1)))
        .with_batches(vec![Ok(Some(batch(1, 0, 0, 1, 0, 0)))]);
    let services = fake.clone().into_services();
    let mut ws = new_ws();
    ws.scaffold_run = Some(ScaffoldRunState::pending(true));
    ws.scaffold_popup_open = true;
    let rx = run(&mut ws, Message::ScaffoldStart, 1, &services, &rt);
    // 第二次开始被 `started` 拦下,不产生任何任务/回包。
    let second = run(&mut ws, Message::ScaffoldStart, 1, &services, &rt);
    assert!(
        second
            .recv_timeout(std::time::Duration::from_millis(20))
            .is_err()
    );
    assert!(ws.scaffold_run.as_ref().unwrap().started);
    assert_eq!(
        ws.scaffold_run.as_ref().unwrap().backfill,
        BackfillStepState::Counting,
        "开始后补总结先显示正在统计"
    );
    let mut finished = false;
    while !finished {
        let msg = rx.recv_timeout(TIMEOUT).expect("修复流程应在超时内结束");
        finished = matches!(
            &msg,
            Message::SummaryBackfillProgress(_, completed, total, ..) if completed >= total
        );
        run(&mut ws, msg, 1, &services, &rt);
    }
    let submits = fake
        .calls()
        .iter()
        .filter(|c| c.starts_with("submit_summary_batch("))
        .count();
    assert_eq!(submits, 1, "重复点开始不能重复提交: {:?}", fake.calls());
    assert_eq!(ws.scaffold_run.as_ref().unwrap().batch_id, Some(7));
    assert!(matches!(
        ws.scaffold_run.as_ref().unwrap().backfill,
        BackfillStepState::Done(_)
    ));
}

#[test]
fn known_background_batch_is_visible_and_cancel_targets_it_before_start() {
    let rt = runtime();
    let fake = FakeProject::default().with_cancel(Ok(()));
    let services = fake.clone().into_services();
    let mut ws = new_ws();
    ws.scaffold_run = Some(ScaffoldRunState::pending(true));
    ws.scaffold_popup_open = true;
    ws.background_batch = Some(BackgroundSummaryBatch {
        batch_id: 7,
        backfill: BackfillStepState::Running(BackfillProgress {
            completed: 1,
            total: 5,
            ..Default::default()
        }),
        cancel_pending: false,
    });
    let rx = run(&mut ws, Message::SummaryBackfillCancel, 1, &services, &rt);
    let reply = recv_n(&rx, 1).remove(0);
    run(&mut ws, reply, 1, &services, &rt);
    assert!(
        fake.calls().iter().any(|c| c == "cancel_summary_batch(7)"),
        "{:?}",
        fake.calls()
    );
}

#[test]
fn active_batch_allows_start_but_skips_summarizing() {
    use dozer_model::SummaryBatchPreview;
    let rt = runtime();
    let active = batch(5, 3, 1, 1, 0, 0);
    let fake = FakeProject::default().with_preview(Ok(SummaryBatchPreview {
        total: 5,
        to_generate: 2,
        skipped: 3,
        active_batch: Some(active),
    }));
    let services = fake.clone().into_services();
    let mut ws = new_ws();
    ws.scaffold_run = Some(ScaffoldRunState::pending(true));
    ws.scaffold_popup_open = true;

    let rx = run(&mut ws, Message::ScaffoldStart, 1, &services, &rt);
    assert!(ws.scaffold_run.as_ref().unwrap().started);
    assert_eq!(
        ws.scaffold_run.as_ref().unwrap().backfill,
        BackfillStepState::Counting
    );
    let mut skipped = false;
    while !skipped {
        let msg = rx.recv_timeout(TIMEOUT).expect("修复流程应在超时内结束");
        if matches!(msg, Message::SummaryBackfillSkipped(1)) {
            skipped = true;
        }
        run(&mut ws, msg, 1, &services, &rt);
    }
    // Skipped 之后还有 BackgroundBatchFound 认领批次;收完直到认领落地。
    while ws.background_batch.is_none() {
        let msg = rx.recv_timeout(TIMEOUT).expect("应认领进行中的批次");
        run(&mut ws, msg, 1, &services, &rt);
    }
    assert!(ws.scaffold_run.as_ref().unwrap().skip_summary);
    assert_eq!(
        ws.scaffold_run.as_ref().unwrap().backfill,
        BackfillStepState::Skipped
    );
    assert!(ws.scaffold_run.as_ref().unwrap().all_done());
    assert!(
        fake.calls().iter().all(|c| !c.starts_with("submit_")),
        "有进行中批次时不应重复提交: {:?}",
        fake.calls()
    );
    assert_eq!(
        ws.background_batch.as_ref().map(|bg| bg.batch_id),
        Some(7),
        "跳过补总结时认领进行中的批次,进度与取消才看得到"
    );
}

#[test]
fn summary_count_failure_only_fails_summary_step_and_retry_continues() {
    let rt = runtime();
    let failing = FakeProject::default().with_preview(Err(ServiceError::new(
        ServiceErrorKind::Unavailable,
        "统计失败",
    )));
    let services = failing.clone().into_services();
    let mut ws = new_ws();
    ws.scaffold_run = Some(ScaffoldRunState::pending(true));
    ws.scaffold_popup_open = true;
    let rx = run(&mut ws, Message::ScaffoldStart, 1, &services, &rt);
    let mut failed = false;
    while !failed {
        let msg = rx
            .recv_timeout(TIMEOUT)
            .expect("统计失败应发出 SummaryBackfillFailed");
        if matches!(msg, Message::SummaryBackfillFailed(1, _)) {
            failed = true;
        }
        run(&mut ws, msg, 1, &services, &rt);
    }
    let state_run = ws.scaffold_run.as_ref().unwrap();
    assert!(matches!(state_run.backfill, BackfillStepState::Failed(_)));
    assert!(
        state_run
            .steps
            .iter()
            .all(|(_, s)| matches!(s, ScaffoldStepState::Done(_))),
        "统计失败不影响其它步骤"
    );
    assert!(
        failing
            .calls()
            .iter()
            .any(|c| c == "preview_summary_batch(/tmp/demo)"),
        "开始后先统计: {:?}",
        failing.calls()
    );
    assert!(
        failing
            .calls()
            .iter()
            .all(|c| !c.starts_with("submit_summary_batch(")),
        "统计失败不应提交批次: {:?}",
        failing.calls()
    );

    // 重试只重跑补总结这一步:重新统计并直接提交批次。
    let retrying = FakeProject::default()
        .with_submit(Ok((7, 2)))
        .with_batches(vec![Ok(Some(batch(2, 0, 0, 2, 0, 0)))]);
    let retry_services = retrying.clone().into_services();
    let rx = run(
        &mut ws,
        Message::ScaffoldSummaryRetry,
        1,
        &retry_services,
        &rt,
    );
    assert_eq!(
        ws.scaffold_run.as_ref().unwrap().backfill,
        BackfillStepState::Counting
    );
    let mut done = false;
    while !done {
        let msg = rx.recv_timeout(TIMEOUT).expect("重试应完成补总结");
        done = matches!(&msg, Message::SummaryBackfillProgress(_, c, t, ..) if c >= t);
        run(&mut ws, msg, 1, &retry_services, &rt);
    }
    let state_run = ws.scaffold_run.as_ref().unwrap();
    assert!(matches!(state_run.backfill, BackfillStepState::Done(_)));
    assert_eq!(state_run.batch_id, Some(7));
    assert!(
        retrying
            .calls()
            .iter()
            .any(|c| c == "preview_summary_batch(/tmp/demo)"),
        "{:?}",
        retrying.calls()
    );
    assert!(
        retrying
            .calls()
            .iter()
            .any(|c| c == "submit_summary_batch(/tmp/demo)"),
        "{:?}",
        retrying.calls()
    );
}

#[test]
fn scaffold_step_started_then_finished_updates_that_step_only() {
    let mut ws = new_ws();
    ws.scaffold_run = Some(ScaffoldRunState::pending(true));
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::ScaffoldStepStarted(1, 1),
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    let run = ws.scaffold_run.as_ref().unwrap();
    assert_eq!(run.steps[0].1, ScaffoldStepState::Pending);
    assert_eq!(run.steps[1].1, ScaffoldStepState::Running);

    update(
        &mut ws,
        Message::ScaffoldStepFinished(1, 1, scaffold::ScaffoldStepResult::AlreadyOk),
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    let run = ws.scaffold_run.as_ref().unwrap();
    assert_eq!(
        run.steps[1].1,
        ScaffoldStepState::Done(scaffold::ScaffoldStepResult::AlreadyOk)
    );
}

#[test]
fn transcript_backfill_started_then_finished_updates_last_step_only() {
    let mut ws = new_ws();
    ws.scaffold_run = Some(ScaffoldRunState::pending(true));
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::TranscriptBackfillStarted(1),
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    let run = ws.scaffold_run.as_ref().unwrap();
    let last = run.steps.len() - 1;
    assert_eq!(run.steps[last].1, ScaffoldStepState::Running);
    assert_eq!(run.steps[0].1, ScaffoldStepState::Pending);

    update(
        &mut ws,
        Message::TranscriptBackfillFinished(
            1,
            scaffold::ScaffoldStepResult::Created("导入 3 个历史文件".into()),
        ),
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    let run = ws.scaffold_run.as_ref().unwrap();
    assert_eq!(
        run.steps[last].1,
        ScaffoldStepState::Done(scaffold::ScaffoldStepResult::Created(
            "导入 3 个历史文件".into()
        ))
    );
}

#[test]
fn summary_backfill_progress_marks_done_when_completed_reaches_total() {
    let mut ws = new_ws();
    ws.scaffold_run = Some(ScaffoldRunState::pending(true));
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::SummaryBackfillProgress(1, 2, 5, 2, 0, 0, 0),
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert_eq!(
        ws.scaffold_run.as_ref().unwrap().backfill,
        BackfillStepState::Running(BackfillProgress {
            completed: 2,
            total: 5,
            succeeded: 2,
            failed: 0,
            skipped: 0,
            cancelled: 0,
        })
    );

    update(
        &mut ws,
        Message::SummaryBackfillProgress(1, 5, 5, 5, 0, 0, 0),
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert_eq!(
        ws.scaffold_run.as_ref().unwrap().backfill,
        BackfillStepState::Done(BackfillProgress {
            completed: 5,
            total: 5,
            succeeded: 5,
            failed: 0,
            skipped: 0,
            cancelled: 0,
        })
    );
}

#[test]
fn summary_backfill_progress_of_zero_total_is_immediately_done() {
    let mut ws = new_ws();
    ws.scaffold_run = Some(ScaffoldRunState::pending(true));
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::SummaryBackfillProgress(1, 0, 0, 0, 0, 0, 0),
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert_eq!(
        ws.scaffold_run.as_ref().unwrap().backfill,
        BackfillStepState::Done(BackfillProgress {
            completed: 0,
            total: 0,
            succeeded: 0,
            failed: 0,
            skipped: 0,
            cancelled: 0,
        })
    );
}

#[test]
fn popup_close_clears_state_once_all_steps_and_backfill_are_done() {
    let mut ws = new_ws();
    let mut run = ScaffoldRunState::pending(true);
    for (_, state) in run.steps.iter_mut() {
        *state = ScaffoldStepState::Done(scaffold::ScaffoldStepResult::AlreadyOk);
    }
    run.backfill = BackfillStepState::Done(BackfillProgress {
        completed: 0,
        total: 0,
        succeeded: 0,
        failed: 0,
        skipped: 0,
        cancelled: 0,
    });
    ws.scaffold_run = Some(run);
    ws.scaffold_popup_open = true;
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::ScaffoldPopupClose,
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert!(ws.scaffold_run.is_none());
    assert!(!ws.scaffold_popup_open);
}

#[test]
fn delete_project_request_then_scope_select_then_cancel() {
    let mut ws_state = WorkspaceState::new(None, links::LinksState::default());
    let noop_services = crate::fakes::base_services();
    let handle = tokio::runtime::Handle::try_current()
        .unwrap_or_else(|_| tokio::runtime::Runtime::new().unwrap().handle().clone());
    let repo = std::path::Path::new("/tmp/demo");

    update(
        &mut ws_state,
        Message::DeleteProjectRequest,
        1,
        "demo",
        repo,
        &noop_services,
        &handle,
        |_| {},
    );
    assert_eq!(
        ws_state.delete_pending,
        Some(delete::DeleteScope::DozerOnly)
    );

    update(
        &mut ws_state,
        Message::DeleteProjectScopeSelect(delete::DeleteScope::WithProjectFiles),
        1,
        "demo",
        repo,
        &noop_services,
        &handle,
        |_| {},
    );
    assert_eq!(
        ws_state.delete_pending,
        Some(delete::DeleteScope::WithProjectFiles)
    );

    update(
        &mut ws_state,
        Message::DeleteProjectCancel,
        1,
        "demo",
        repo,
        &noop_services,
        &handle,
        |_| {},
    );
    assert_eq!(ws_state.delete_pending, None);
}

/// 空白页信息卡:递归时跳过 `DISK_USAGE_EXCLUDE`(`target/`/`.git/`/
/// `node_modules` 等),只算真实项目内容。构造 tempdir 写 3 个文件——1
/// 个普通,2 个分别落在 `target/` 与 `.git/`,断言 size/count 只统计
/// 普通那一个。
#[test]
fn compute_blank_info_excludes_git_target_node_modules() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.txt"), b"hi").expect("write a.txt"); // 2B
    std::fs::create_dir(dir.path().join("target")).expect("mkdir target");
    std::fs::write(dir.path().join("target").join("junk"), b"xxxxxx").expect("write junk"); // 6B
    std::fs::create_dir_all(dir.path().join(".git").join("objects")).expect("mkdir .git");
    std::fs::write(dir.path().join(".git").join("HEAD"), b"junk").expect("write HEAD");
    // 嵌套不计入但要确认递归子树仍被正确剪枝:
    std::fs::create_dir_all(dir.path().join("node_modules").join("pkg"))
        .expect("mkdir node_modules");
    std::fs::write(
        dir.path().join("node_modules").join("pkg").join("index.js"),
        b"xxxxxx",
    )
    .expect("write");

    let info = compute_blank_info(dir.path());
    assert_eq!(info.path, dir.path());
    assert_eq!(info.size_bytes, 2, "只 a.txt 该计入");
    assert_eq!(info.file_count, 1, "只 a.txt 该计入");
}

/// 空白页信息卡:不存在路径不应 panic,view 端对应渲染 "—"。
#[test]
fn compute_blank_info_missing_root_returns_zeros() {
    let info = compute_blank_info(std::path::Path::new("/definitely/not/here/please"));
    assert_eq!(info.size_bytes, 0);
    assert_eq!(info.file_count, 0);
    assert!(info.created.is_none());
    assert!(info.modified.is_none());
}

fn sample_memory_detail() -> dozer_model::MemoryDetail {
    dozer_model::MemoryDetail {
        id: 1,
        project_id: 1,
        title: "t".into(),
        kind: "note".into(),
        description: "d".into(),
        body: "b".into(),
        created_ms: 0,
        created_by: "user".into(),
        updated_ms: 0,
        updated_by: "user".into(),
        history: Vec::new(),
        review_state: Default::default(),
        source: Default::default(),
        revision: None,
        has_source_file: false,
    }
}

#[test]
fn memory_detail_message_maps_ok_and_err() {
    assert!(matches!(
        memory_detail_message(Ok::<_, String>(sample_memory_detail())),
        Message::MemoryDetailLoaded(_)
    ));
    match memory_detail_message(Err::<dozer_model::MemoryDetail, _>("连接被拒")) {
        Message::MemoryDetailLoadFailed(e) => assert_eq!(e, "连接被拒"),
        other => panic!("期望 MemoryDetailLoadFailed,得到 {other:?}"),
    }
}

#[test]
fn memory_detail_load_failed_sets_the_inline_error() {
    let mut ws = new_ws();
    let rt = tokio::runtime::Runtime::new().unwrap();
    update(
        &mut ws,
        Message::MemoryDetailLoadFailed("连接被拒".to_string()),
        1,
        "名字",
        &test_repo_path(),
        &test_services(),
        rt.handle(),
        |_| {},
    );
    assert_eq!(
        ws.error.as_ref().map(crate::i18n::resolve_zh),
        Some("读取记忆失败: 连接被拒".to_string())
    );
    assert!(ws.memory_detail.is_none(), "读取失败不应留下半截详情");
}

// ---- H6:切入钩子 ----

#[test]
fn on_activate_requests_the_shared_memories() {
    let rt = runtime();
    let (ctx, rx) = offline_ctx::<Message>(&rt, 7, None);
    let ctx = dozer_panel_host::ActivationCtx {
        io: ctx.io.with_services(FakeMemory::default().into_services()),
        ..ctx
    };
    on_activate(&WorkspaceState::default(), &ctx);
    assert!(matches!(
        rx.recv_timeout(TIMEOUT).unwrap().result_payload(),
        Message::MemoriesLoaded(_)
    ));
}

#[test]
fn on_activate_discovers_a_running_background_summary_batch() {
    use dozer_model::SummaryBatchPreview;
    let rt = runtime();
    let active = batch(5, 3, 1, 1, 0, 0);
    let fake = FakeProject::default().with_preview(Ok(SummaryBatchPreview {
        total: 5,
        to_generate: 4,
        skipped: 1,
        active_batch: Some(active.clone()),
    }));
    let (ctx, rx) = offline_ctx::<Message>(&rt, 7, Some(PathBuf::from("/tmp/demo")));
    let ctx = dozer_panel_host::ActivationCtx {
        io: ctx.io.with_services(fake.clone().into_services()),
        ..ctx
    };
    on_activate(&WorkspaceState::default(), &ctx);
    let mut found = None;
    for _ in 0..4 {
        let Ok(msg) = rx.recv_timeout(TIMEOUT) else {
            break;
        };
        if let Message::BackgroundBatchFound(project_id, batch) = msg {
            found = Some((project_id, batch));
            break;
        }
    }
    let (project_id, batch) = found.expect("应探测到进行中的后台批次");
    assert_eq!(project_id, 7);
    assert_eq!(batch.batch_id, active.batch_id);
    assert!(
        fake.calls()
            .iter()
            .any(|c| c == "preview_summary_batch(/tmp/demo)")
    );
}

#[test]
fn background_batch_found_tracks_progress_and_finishes() {
    let rt = runtime();
    let fake = FakeProject::default().with_batches(vec![Ok(Some(batch(5, 0, 0, 5, 0, 0)))]);
    let services = fake.into_services();
    let mut ws = new_ws();
    let rx = run(
        &mut ws,
        Message::BackgroundBatchFound(1, batch(5, 3, 1, 1, 0, 0)),
        1,
        &services,
        &rt,
    );
    let bg = ws.background_batch.as_ref().expect("应记录后台批次");
    assert_eq!(bg.batch_id, 7);
    assert_eq!(
        bg.backfill,
        BackfillStepState::Running(BackfillProgress {
            completed: 1,
            total: 5,
            succeeded: 1,
            failed: 0,
            skipped: 0,
            cancelled: 0,
        })
    );
    let msg = rx.recv_timeout(TIMEOUT).expect("应轮询到批次进度");
    assert!(
        matches!(&msg, Message::BackgroundBatchProgress(1, b) if b.queued == 0 && b.running == 0)
    );
    run(&mut ws, msg, 1, &services, &rt);
    assert!(matches!(
        &ws.background_batch.as_ref().unwrap().backfill,
        BackfillStepState::Done(p) if p.completed == 5 && p.succeeded == 5
    ));
    // 已结束的后台批次行可以用 Close 清掉。
    run(&mut ws, Message::ScaffoldPopupClose, 1, &services, &rt);
    assert!(ws.background_batch.is_none());
}

#[test]
fn background_batch_cancel_targets_the_discovered_batch_id() {
    let rt = runtime();
    let fake = FakeProject::default().with_cancel(Ok(()));
    let services = fake.clone().into_services();
    let mut ws = new_ws();
    ws.background_batch = Some(BackgroundSummaryBatch {
        batch_id: 7,
        backfill: BackfillStepState::Running(BackfillProgress {
            completed: 1,
            total: 5,
            ..Default::default()
        }),
        cancel_pending: false,
    });
    let rx = run(&mut ws, Message::SummaryBackfillCancel, 1, &services, &rt);
    assert!(ws.background_batch.as_ref().unwrap().cancel_pending);
    let reply = recv_n(&rx, 1).remove(0);
    run(&mut ws, reply, 1, &services, &rt);
    assert!(!ws.background_batch.as_ref().unwrap().cancel_pending);
    assert_eq!(fake.calls(), ["cancel_summary_batch(7)"]);
}

#[test]
fn background_batch_found_ignores_already_finished_batches() {
    let rt = runtime();
    let services = test_services();
    let mut ws = new_ws();
    let rx = run(
        &mut ws,
        Message::BackgroundBatchFound(1, batch(5, 0, 0, 5, 0, 0)),
        1,
        &services,
        &rt,
    );
    assert!(ws.background_batch.is_none());
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(20))
            .is_err()
    );
}

fn collect() -> (
    impl Fn(Message) + Send + Sync + 'static,
    mpsc::Receiver<Message>,
) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    (
        move |m| {
            let _ = tx.lock().unwrap().send(m);
        },
        rx,
    )
}

fn memory_info(id: i64, title: &str) -> dozer_model::MemoryInfo {
    dozer_model::MemoryInfo {
        id,
        project_id: 1,
        title: title.into(),
        kind: "project".into(),
        description: String::new(),
        updated_ms: 0,
        updated_by: "user".into(),
        review_state: Default::default(),
        source: Default::default(),
        has_revision: false,
        update_count: 0,
    }
}

#[test]
fn unavailable_memory_read_failure_keeps_the_list_and_stays_silent() {
    let mut ws = WorkspaceState::new(None, links::LinksState::default());
    let rt = runtime();
    let services = FakeMemory::default().into_services();
    let (e1, _r1) = collect();
    update(
        &mut ws,
        Message::MemoriesLoaded(vec![memory_info(1, "a")]),
        1,
        "demo",
        std::path::Path::new("/tmp/demo"),
        &services,
        rt.handle(),
        e1,
    );
    let (e2, _r2) = collect();
    update(
        &mut ws,
        Message::MemoriesLoadFailed(ServiceErrorKind::Unavailable, "daemon 断开".into()),
        1,
        "demo",
        std::path::Path::new("/tmp/demo"),
        &services,
        rt.handle(),
        e2,
    );
    assert_eq!(ws.memories().len(), 1, "读失败不得清空已有记忆");
    assert!(
        ws.take_outbox().is_empty(),
        "Unavailable 由顶栏徽标表达,不弹 Toast"
    );
}

#[test]
fn repeated_rejected_memory_read_failures_toast_once_per_text() {
    let mut ws = WorkspaceState::new(None, links::LinksState::default());
    let rt = runtime();
    let services = FakeMemory::default().into_services();
    for _ in 0..3 {
        let (e, _r) = collect();
        update(
            &mut ws,
            Message::MemoriesLoadFailed(ServiceErrorKind::Rejected, "daemon 错误: boom".into()),
            1,
            "demo",
            std::path::Path::new("/tmp/demo"),
            &services,
            rt.handle(),
            e,
        );
    }
    let toasts = ws.take_outbox();
    assert_eq!(toasts.len(), 1, "相同文本 60 秒内只提示一次");
    assert_eq!(toasts[0].level, NoticeLevel::Error);
    assert!(stable(&toasts[0].text).contains("daemon 错误: boom"));
    assert_eq!(toasts[0].key.as_deref(), Some("project-memories-load"));
    let (e, _r) = collect();
    update(
        &mut ws,
        Message::MemoriesLoadFailed(ServiceErrorKind::Protocol, "另一种错误".into()),
        1,
        "demo",
        std::path::Path::new("/tmp/demo"),
        &services,
        rt.handle(),
        e,
    );
    assert_eq!(ws.take_outbox().len(), 1, "换了文本要再提示");
}

#[test]
fn failing_memory_list_emits_load_failed_instead_of_an_empty_loaded() {
    let rt = runtime();
    let memory = FakeMemory::failing_list(ServiceErrorKind::Unavailable, "x")
        .into_services()
        .memory;
    let (emit, rx) = collect();
    request_memories_refresh(&Default::default(), 1, &memory, rt.handle(), emit);
    assert!(
        matches!(
            rx.recv_timeout(TIMEOUT).unwrap().result_payload(),
            Message::MemoriesLoadFailed(ServiceErrorKind::Unavailable, _)
        ),
        "读失败必须发 MemoriesLoadFailed,不得发 MemoriesLoaded(vec![])"
    );
}

#[test]
fn batch_review_reviews_each_checked_memory_with_its_own_version() {
    let rt = runtime();
    let fake = FakeMemory::ok(vec![]);
    let services = fake.clone().into_services();
    let mut ws = new_ws();
    let mut rule = memory_info(5, "规则");
    rule.review_state = dozer_model::ReviewState::Rule;
    ws.memories = vec![memory_info(3, "甲"), memory_info(4, "乙"), rule];
    // 版本取勾选时列表里的这一份,批量执行时不重读。
    ws.memories[0].updated_ms = 7;
    ws.memories[1].updated_ms = 9;
    // 规则条目不能进批量。
    run(&mut ws, Message::MemoryToggleChecked(5), 1, &services, &rt);
    assert!(ws.memory_checked.is_empty());
    run(&mut ws, Message::MemoryToggleChecked(3), 1, &services, &rt);
    run(&mut ws, Message::MemoryToggleChecked(4), 1, &services, &rt);
    run(&mut ws, Message::MemoryToggleChecked(4), 1, &services, &rt);
    assert_eq!(ws.memory_checked.keys().copied().collect::<Vec<_>>(), [3]);
    run(&mut ws, Message::MemoryToggleChecked(4), 1, &services, &rt);
    settle(
        &mut ws,
        Message::MemoryBatch(ReviewAction::Confirm),
        &services,
        &rt,
    );
    let calls = fake.calls();
    assert!(
        calls
            .iter()
            .any(|c| c.contains("review_memory(1,3,Confirm,7)")),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c.contains("review_memory(1,4,Confirm,9)")),
        "{calls:?}"
    );
    assert!(ws.memory_checked.is_empty());
    // 收起分类子文件夹只影响显示状态。
    let folder = MemoryFolder::Kind(MemoryStateFolder::Pending, "feedback".into());
    assert!(folder_open(&ws.memory_toggled, &folder), "子文件夹默认展开");
    run(
        &mut ws,
        Message::MemoryFolderToggle(folder.clone()),
        1,
        &services,
        &rt,
    );
    assert!(!folder_open(&ws.memory_toggled, &folder));
}

#[test]
fn memory_write_failure_text_is_the_service_message_unchanged() {
    let rt = runtime();
    let fake = FakeMemory::failing_writes(ServiceErrorKind::Rejected, "daemon 错误: boom");
    let services = fake.clone().into_services();
    let mut ws = WorkspaceState::new(None, links::LinksState::default());
    let repo = std::path::Path::new("/tmp/demo");
    let (e, _r) = collect();
    update(
        &mut ws,
        Message::MemoryCreateStart,
        1,
        "demo",
        repo,
        &services,
        rt.handle(),
        e,
    );
    let (e, _r) = collect();
    update(
        &mut ws,
        Message::MemoryCreateTitleInput("标题".into()),
        1,
        "demo",
        repo,
        &services,
        rt.handle(),
        e,
    );
    let (e, rx) = collect();
    update(
        &mut ws,
        Message::MemoryCreateSubmit,
        1,
        "demo",
        repo,
        &services,
        rt.handle(),
        e,
    );
    match rx.recv_timeout(TIMEOUT).unwrap().result_payload() {
        Message::MemoryCreateFailed(draft, text) => {
            assert_eq!(text, "daemon 错误: boom");
            assert_eq!(draft.title, "标题");
        }
        other => panic!("意外消息: {other:?}"),
    }
    assert_eq!(fake.calls(), vec!["write_memory(1,标题,None)".to_string()]);
}

#[test]
fn renaming_to_a_missing_project_reports_it_does_not_exist() {
    let rt = runtime();
    let project = FakeProject::default().into_services().project; // rename → Ok(None)
    let mut ws = WorkspaceState::new(None, links::LinksState::default());
    ws.name_editing = Some("新名".into());
    let (emit, rx) = collect();
    submit_name_edit(&mut ws, 1, "旧名", project, rt.handle(), emit);
    match rx.recv_timeout(TIMEOUT).unwrap().result_payload() {
        Message::NameRenamed(1, Err(None)) => {}
        other => panic!("意外消息: {other:?}"),
    }
}

/// 收集 `spawn_repair_run` 的全部消息,直到出现 `SummaryBackfillFailed` 或批次全部完成的 `SummaryBackfillProgress`。
fn run_repair(project: FakeProject) -> Vec<Message> {
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let (emit, rx) = collect();
    spawn_repair_run(
        dir.path().to_path_buf(),
        1,
        Some(project.into_services().transcript),
        false,
        rt.handle(),
        emit,
    );
    let mut out = Vec::new();
    loop {
        let m = rx.recv_timeout(TIMEOUT).expect("修复流程应在超时内结束");
        let done = matches!(&m, Message::SummaryBackfillFailed(..))
            || matches!(&m, Message::SummaryBackfillProgress(_, completed, total, ..) if completed >= total);
        out.push(m);
        if done {
            return out;
        }
    }
}

#[test]
fn repair_run_success_reports_the_import_count_and_final_progress() {
    let project = FakeProject::default()
        .with_backfill(Ok(2))
        .with_submit(Ok((7, 3)))
        .with_batches(vec![Ok(Some(batch(3, 0, 0, 3, 0, 0)))]);
    let msgs = run_repair(project);
    assert!(
        msgs.iter().any(|m| matches!(
            m,
            Message::TranscriptBackfillFinished(1, scaffold::ScaffoldStepResult::Created(t))
                if stable(t) == "Imported 2 history files"
        )),
        "{msgs:?}"
    );
    assert!(
        matches!(
            msgs.last().unwrap(),
            Message::SummaryBackfillProgress(1, 3, 3, 3, 0, 0, 0)
        ),
        "{msgs:?}"
    );
    assert!(
        msgs.iter()
            .any(|m| matches!(m, Message::SummaryBatchStarted(1, 7, 3))),
        "提交后要广播批次 id 供取消按钮使用: {msgs:?}"
    );
}

#[test]
fn repair_run_reports_a_missing_batch() {
    let project = FakeProject::default().with_batches(vec![Ok(None)]);
    let msgs = run_repair(project);
    assert!(
        matches!(msgs.last().unwrap(),
            Message::SummaryBackfillFailed(1, t)
                if stable(t)
                    == "Summary batch not found, please retry"),
        "{msgs:?}"
    );
}

#[test]
fn repair_run_reports_a_failed_batch_query_with_the_service_text() {
    let project = FakeProject::default().with_batches(vec![Err(ServiceError::new(
        ServiceErrorKind::Rejected,
        "daemon 错误: nope",
    ))]);
    let msgs = run_repair(project);
    assert!(
        matches!(msgs.last().unwrap(),
            Message::SummaryBackfillFailed(1, t)
                if stable(t) == "Failed to summarize: daemon 错误: nope"),
        "{msgs:?}"
    );
}

#[test]
fn scaffold_run_still_finishes_when_the_backfill_fails() {
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProject::default().with_backfill(Err(ServiceError::new(
        ServiceErrorKind::Unavailable,
        "daemon 断开",
    )));
    let (emit, rx) = collect();
    spawn_scaffold_run(
        dir.path().to_path_buf(),
        Some(fake.clone().into_services().transcript),
        rt.handle(),
        emit,
        true,
    );
    assert!(matches!(
        rx.recv_timeout(TIMEOUT).unwrap().result_payload(),
        Message::ScaffoldDone
    ));
    assert_eq!(fake.calls().len(), 1, "补录失败不阻止流程结束,也不重试");
}

#[test]
fn delete_stops_after_a_failed_deregistration() {
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeProject::default()
        .with_remove(Err(ServiceError::new(ServiceErrorKind::Rejected, "boom")));
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    delete::spawn_delete_project(
        1,
        dir.path().to_path_buf(),
        delete::DeleteScope::WithAgentCache,
        fake.clone().into_services().project,
        Some(fake.clone().into_services().transcript),
        |_, repo| repo.join(".agent-cache"),
        rt.handle(),
        move |id, dereg, errors| {
            let _ = tx.lock().unwrap().send((id, dereg, errors));
        },
    );
    let (id, dereg, errors) = rx.recv_timeout(TIMEOUT).unwrap();
    assert_eq!((id, dereg), (1, false));
    assert_eq!(errors, vec!["Deregister project: boom".to_string()]);
    assert_eq!(
        fake.calls(),
        vec!["remove_project(1)".to_string()],
        "不得继续删转录"
    );
}

#[test]
fn delete_without_a_transcript_service_leaves_agent_cache_dirs_alone() {
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let probe = cache.path().join("probe.txt");
    std::fs::write(&probe, "keep").unwrap();
    let fake = FakeProject::default();
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let cache_dir = cache.path().to_path_buf();
    delete::spawn_delete_project(
        1,
        dir.path().to_path_buf(),
        delete::DeleteScope::WithAgentCache,
        fake.clone().into_services().project,
        None,
        move |_, _| cache_dir.clone(),
        rt.handle(),
        move |id, dereg, errors| {
            let _ = tx.lock().unwrap().send((id, dereg, errors));
        },
    );
    let (_, dereg, errors) = rx.recv_timeout(TIMEOUT).unwrap();
    assert!(dereg && errors.is_empty(), "{errors:?}");
    assert!(
        probe.exists(),
        "agent 缓存目录不属于没有转录的产品,不得被删"
    );
}

#[test]
fn stale_memory_detail_cannot_replace_new_selection_or_reopen_closed_detail() {
    let rt = runtime();
    let services = test_services();
    let repo = test_repo_path();
    let mut state = new_ws();
    let apply = |state: &mut WorkspaceState, msg| {
        update(
            state,
            msg,
            1,
            "project",
            &repo,
            &services,
            rt.handle(),
            |_| {},
        )
    };
    let old = state.requests.begin(Some(1), "detail");
    let new = state.requests.begin(Some(1), "detail");
    let mut detail = sample_memory_detail();
    detail.id = 2;
    apply(
        &mut state,
        Message::AsyncResult(
            new.clone(),
            Box::new(Message::MemoryDetailLoaded(detail.clone())),
        ),
    );
    apply(
        &mut state,
        Message::AsyncResult(
            old.clone(),
            Box::new(Message::MemoryDetailLoaded(sample_memory_detail())),
        ),
    );
    apply(
        &mut state,
        Message::AsyncResult(
            old,
            Box::new(Message::MemoryDetailLoadFailed("old failure".into())),
        ),
    );
    assert_eq!(state.memory_detail.as_ref().unwrap().id, 2);
    assert!(state.error.is_none());
    apply(&mut state, Message::MemoryDetailClose);
    apply(
        &mut state,
        Message::AsyncResult(new, Box::new(Message::MemoryDetailLoaded(detail))),
    );
    assert!(state.memory_detail.is_none());
    let old_list = state.requests.begin(Some(1), "memories");
    let new_list = state.requests.begin(Some(1), "memories");
    apply(
        &mut state,
        Message::AsyncResult(
            new_list.clone(),
            Box::new(Message::MemoriesLoaded(vec![memory_info(2, "new")])),
        ),
    );
    apply(
        &mut state,
        Message::AsyncResult(old_list, Box::new(Message::MemoriesLoaded(vec![]))),
    );
    assert_eq!(state.memories[0].id, 2);
    let mut reopened = new_ws();
    apply(
        &mut reopened,
        Message::AsyncResult(
            new_list,
            Box::new(Message::MemoriesLoaded(vec![memory_info(
                3,
                "old workspace",
            )])),
        ),
    );
    assert!(reopened.memories.is_empty());
}

#[test]
fn rename_to_blank_name_is_rejected_without_touching_the_registry() {
    let mut ws = new_ws();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let fake = FakeProject::default();
    let services = fake.clone().into_services();
    ws.name_editing = Some("   ".to_string());
    update(
        &mut ws,
        Message::NameEditSubmit,
        1,
        "名字",
        &test_repo_path(),
        &services,
        rt.handle(),
        |_| {},
    );
    assert!(ws.name_editing.is_none());
    assert!(fake.calls().is_empty());
}

#[test]
fn stale_async_result_from_previous_project_is_dropped() {
    let mut ws = new_ws();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let services = test_services();
    let (tx, rx) = mpsc::channel::<Message>();
    request_memories_refresh(&ws.requests, 1, &services.memory, rt.handle(), move |m| {
        let _ = tx.send(m);
    });
    let stale = rx.recv_timeout(TIMEOUT).expect("旧项目的记忆结果应当到达");
    assert!(matches!(
        stale.clone().result_payload(),
        Message::MemoriesLoaded(_)
    ));

    let before = ws.memories.clone();
    update(
        &mut ws,
        stale,
        2,
        "名字",
        &test_repo_path(),
        &services,
        rt.handle(),
        |_| {},
    );
    assert_eq!(ws.memories, before);
}

#[test]
fn scaffold_and_repair_without_transcript_service_skip_backfill_and_still_finish() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let fake = FakeProject::default();

    let (tx, rx) = mpsc::channel::<Message>();
    spawn_scaffold_run(
        test_repo_path(),
        None,
        rt.handle(),
        move |m| {
            let _ = tx.send(m);
        },
        true,
    );
    let scaffold_done = std::iter::from_fn(|| rx.recv_timeout(TIMEOUT).ok())
        .any(|m| matches!(m, Message::ScaffoldDone));
    assert!(scaffold_done, "无转录服务时脚手架仍须发出 ScaffoldDone");

    let step_count = scaffold::scaffold_steps().len();
    let (tx, rx) = mpsc::channel::<Message>();
    spawn_repair_run(test_repo_path(), 1, None, false, rt.handle(), move |m| {
        let _ = tx.send(m);
    });
    let seen: Vec<Message> = std::iter::from_fn(|| rx.recv_timeout(TIMEOUT).ok()).collect();
    assert_eq!(
        seen.len(),
        step_count * 2,
        "无转录服务时修复只应发出各步骤的开始/结束: {seen:?}"
    );
    assert!(
        fake.calls()
            .iter()
            .all(|c| !c.starts_with("backfill(") && !c.starts_with("submit_summary_batch(")),
        "无转录服务时不应触发补录/总结批次: {:?}",
        fake.calls()
    );
}

// ---- 记忆 review ----

/// 依次收 `n` 条回包(剥掉 `AsyncResult` 前的原样消息)。
fn recv_n(rx: &mpsc::Receiver<Message>, n: usize) -> Vec<Message> {
    (0..n)
        .map(|_| rx.recv_timeout(TIMEOUT).expect("应有回包"))
        .collect()
}

fn run(
    ws: &mut WorkspaceState,
    msg: Message,
    project_id: i64,
    services: &dozer_services::Services,
    rt: &tokio::runtime::Runtime,
) -> mpsc::Receiver<Message> {
    let (emit, rx) = collect();
    update(
        ws,
        msg,
        project_id,
        "demo",
        std::path::Path::new("/tmp/demo"),
        services,
        rt.handle(),
        emit,
    );
    rx
}

fn reviewable_detail(id: i64) -> dozer_model::MemoryDetail {
    dozer_model::MemoryDetail {
        id,
        updated_ms: 5,
        revision: Some(dozer_model::MemoryRevision {
            kind: "project".into(),
            description: "new".into(),
            body: "new body".into(),
            by: "claude".into(),
            ms: 9,
        }),
        ..sample_memory_detail()
    }
}

#[test]
fn pending_filter_includes_entries_with_revisions() {
    use dozer_model::ReviewState as S;
    let entry = |state, has_revision| dozer_model::MemoryInfo {
        review_state: state,
        has_revision,
        ..memory_info(1, "a")
    };
    for (state, folder, shown) in [
        (S::Pending, MemoryStateFolder::Pending, true),
        (S::Confirmed, MemoryStateFolder::Confirmed, false),
        (S::Rule, MemoryStateFolder::Confirmed, false),
        (S::Rejected, MemoryStateFolder::Rejected, false),
        (S::Obsolete, MemoryStateFolder::Obsolete, false),
    ] {
        assert_eq!(MemoryStateFolder::of(state), folder, "{state:?}");
        // 默认只有“待审”展开。
        let m = entry(state, false);
        assert_eq!(memory_shown(&Default::default(), &m), shown, "{state:?}");
    }
    let mut ws = new_ws();
    let rt = runtime();
    ws.memories = vec![entry(S::Pending, false)];
    ws.memory_checked.insert(ws.memories[0].id, 0);
    // 收起后看不见的条目取消勾选。
    run(
        &mut ws,
        Message::MemoryFolderToggle(MemoryFolder::State(MemoryStateFolder::Pending)),
        1,
        &test_services(),
        &rt,
    );
    assert!(ws.memory_checked.is_empty());
}

#[test]
fn review_action_calls_service_then_refreshes_list_and_detail() {
    use dozer_model::ReviewAction as A;
    for (action, expected_ms) in [
        (A::Confirm, 5),
        (A::Reject, 9),
        (A::MarkObsolete, 9),
        (A::AcceptRevision, 9),
        (A::DiscardRevision, 9),
    ] {
        let rt = runtime();
        let fake = FakeMemory::default();
        let services = fake.clone().into_services();
        let mut ws = new_ws();
        ws.memory_detail = Some(reviewable_detail(3));
        let rx = run(&mut ws, Message::MemoryReview(3, action), 1, &services, &rt);
        let reply = recv_n(&rx, 1).remove(0);
        assert_eq!(
            fake.calls(),
            vec![format!("review_memory(1,3,{action:?},{expected_ms})")],
            "版本取自用户看着的详情,发请求前不重读"
        );
        let rx = run(&mut ws, reply, 1, &services, &rt);
        let followups = recv_n(&rx, 2);
        assert!(
            followups
                .iter()
                .any(|m| matches!(m.clone().result_payload(), Message::MemoriesLoaded(_)))
        );
        assert!(
            followups
                .iter()
                .any(|m| matches!(m.clone().result_payload(), Message::MemoryDetailLoaded(_)))
        );
        assert!(ws.take_outbox().is_empty());
    }
}

#[test]
fn review_ignores_a_memory_that_is_not_on_screen() {
    use dozer_model::ReviewAction as A;
    let rt = runtime();
    let fake = FakeMemory::default();
    let services = fake.clone().into_services();
    let mut ws = new_ws();
    run(
        &mut ws,
        Message::MemoryReview(3, A::Confirm),
        1,
        &services,
        &rt,
    );
    ws.memory_detail = Some(sample_memory_detail()); // id 1,无修订
    run(
        &mut ws,
        Message::MemoryReview(3, A::Confirm),
        1,
        &services,
        &rt,
    );
    run(
        &mut ws,
        Message::MemoryReview(1, A::AcceptRevision),
        1,
        &services,
        &rt,
    );
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[test]
fn review_failure_keeps_detail_and_reports_to_outbox() {
    let rt = runtime();
    // 旧版 dozerd / 版本过期都是这一条路径:任何错误类别都要让用户看见。
    let fake = FakeMemory::failing_review(ServiceErrorKind::Unavailable, "memory changed");
    let services = fake.clone().into_services();
    let mut ws = new_ws();
    ws.memory_detail = Some(reviewable_detail(3));
    let rx = run(
        &mut ws,
        Message::MemoryReview(3, dozer_model::ReviewAction::Confirm),
        1,
        &services,
        &rt,
    );
    let reply = recv_n(&rx, 1).remove(0);
    let rx = run(&mut ws, reply, 1, &services, &rt);
    assert_eq!(ws.memory_detail.as_ref().unwrap().id, 3);
    let toasts = ws.take_outbox();
    assert_eq!(toasts.len(), 1);
    assert_eq!(toasts[0].level, NoticeLevel::Error);
    assert!(stable(&toasts[0].text).contains("memory changed"));
    recv_n(&rx, 2); // 列表与详情都重读
    let calls = fake.calls();
    assert!(calls.contains(&"list_memories(1)".to_string()), "{calls:?}");
    assert!(calls.contains(&"get_memory(1,3)".to_string()), "{calls:?}");
}

#[test]
fn stale_review_reply_after_project_switch_is_ignored() {
    let rt = runtime();
    let fake = FakeMemory::failing_review(ServiceErrorKind::Rejected, "boom");
    let services = fake.clone().into_services();
    let mut ws = new_ws();
    ws.memory_detail = Some(reviewable_detail(3));
    let rx = run(
        &mut ws,
        Message::MemoryReview(3, dozer_model::ReviewAction::Confirm),
        1,
        &services,
        &rt,
    );
    let reply = recv_n(&rx, 1).remove(0);
    run(&mut ws, reply, 2, &services, &rt);
    assert!(ws.take_outbox().is_empty());
    assert_eq!(fake.calls().len(), 1, "不应触发刷新: {:?}", fake.calls());
}

#[test]
fn import_reports_counts_and_reloads() {
    let rt = runtime();
    let fake = FakeMemory::importing(Ok(dozer_model::MemoryImportSummary {
        imported: 2,
        updated: 1,
        skipped: 4,
    }));
    let services = fake.clone().into_services();
    let mut ws = new_ws();
    let rx = run(&mut ws, Message::MemoryImport, 1, &services, &rt);
    let reply = recv_n(&rx, 1).remove(0);
    let rx = run(&mut ws, reply, 1, &services, &rt);
    assert!(matches!(
        recv_n(&rx, 1).remove(0).result_payload(),
        Message::MemoriesLoaded(_)
    ));
    let toasts = ws.take_outbox();
    assert_eq!(toasts.len(), 1);
    assert_eq!(toasts[0].level, NoticeLevel::Success);
    assert_eq!(
        crate::i18n::resolve_zh(&toasts[0].text),
        "导入 2 条,更新 1 条,跳过 4 条"
    );
}

#[test]
fn import_failure_is_reported() {
    let rt = runtime();
    let fake = FakeMemory::importing(Err(ServiceError::new(
        ServiceErrorKind::Rejected,
        "unknown request",
    )));
    let services = fake.into_services();
    let mut ws = new_ws();
    let rx = run(&mut ws, Message::MemoryImport, 1, &services, &rt);
    let reply = recv_n(&rx, 1).remove(0);
    run(&mut ws, reply, 1, &services, &rt);
    let toasts = ws.take_outbox();
    assert_eq!(toasts[0].level, NoticeLevel::Error);
    assert!(stable(&toasts[0].text).contains("unknown request"));
}

#[test]
fn review_buttons_follow_the_entry_state() {
    use dozer_model::{ReviewAction as A, ReviewState as S};
    let pending = [A::Confirm, A::Reject, A::MarkObsolete];
    assert_eq!(state_actions(S::Pending), pending.as_slice());
    for state in [S::Confirmed, S::Rule] {
        assert_eq!(state_actions(state), [A::MarkObsolete].as_slice());
    }
    for state in [S::Rejected, S::Obsolete] {
        assert_eq!(state_actions(state), [A::Confirm].as_slice());
    }
}

/// 把发出的回包喂回 `update`,直到没有新回包。
fn settle(
    ws: &mut WorkspaceState,
    msg: Message,
    services: &dozer_services::Services,
    rt: &tokio::runtime::Runtime,
) {
    let mut queue = vec![msg];
    while let Some(msg) = queue.pop() {
        let rx = run(ws, msg, 1, services, rt);
        // 任务都结束后发送端随之丢弃,这里自然收完。
        while let Ok(reply) = rx.recv_timeout(TIMEOUT) {
            queue.push(reply);
        }
    }
}

#[test]
fn saving_an_edit_sends_the_version_seen_when_editing_started() {
    let rt = runtime();
    let fake = FakeMemory::default();
    let services = fake.clone().into_services();
    let mut ws = new_ws();
    ws.memory_detail = Some(reviewable_detail(3));
    run(&mut ws, Message::MemoryEditStart, 1, &services, &rt);
    // 编辑期间后台重读到了更新的一份:版本仍是开始编辑时看到的那份。
    let mut newer = reviewable_detail(3);
    newer.revision.as_mut().unwrap().ms = 20;
    run(
        &mut ws,
        Message::MemoryDetailLoaded(newer),
        1,
        &services,
        &rt,
    );
    settle(&mut ws, Message::MemoryEditSubmit, &services, &rt);
    assert_eq!(fake.calls()[0], "write_memory(1,t,Some(9))");
    assert!(ws.memory_edit_draft.is_none());
    assert!(ws.error.is_none());
}

#[test]
fn a_refused_edit_keeps_the_draft_and_can_be_saved_over_what_is_now_shown() {
    let rt = runtime();
    let fake = FakeMemory::failing_writes(ServiceErrorKind::Rejected, "请重新加载");
    let services = fake.clone().into_services();
    let mut ws = new_ws();
    ws.memory_detail = Some(dozer_model::MemoryDetail {
        updated_ms: 5,
        ..sample_memory_detail()
    });
    run(&mut ws, Message::MemoryEditStart, 1, &services, &rt);
    run(
        &mut ws,
        Message::MemoryEditBodyInput("typed".into()),
        1,
        &services,
        &rt,
    );
    settle(&mut ws, Message::MemoryEditSubmit, &services, &rt);
    let draft = ws.memory_edit_draft.as_ref().expect("草稿要留着");
    assert_eq!(
        (draft.body.text().as_str(), draft.expected_ms),
        ("typed", Some(5))
    );
    assert!(stable(ws.error.as_ref().unwrap()).contains("请重新加载"));
    // 重读到了现在的版本(假服务回的是 updated_ms = 0),界面据此显示冲突。
    let calls = fake.calls();
    assert!(calls.contains(&"get_memory(1,1)".to_string()), "{calls:?}");
    assert!(calls.contains(&"list_memories(1)".to_string()), "{calls:?}");
    assert!(ws.edit_conflicts());
    run(&mut ws, Message::MemoryEditStart, 1, &services, &rt);
    assert_eq!(ws.memory_edit_draft.as_ref().unwrap().body.text(), "typed");

    let before = calls.len();
    settle(&mut ws, Message::MemoryEditOverwrite, &services, &rt);
    assert_eq!(fake.calls()[before], "write_memory(1,t,Some(0))");
}

#[test]
fn a_failed_edit_does_not_bring_its_draft_back_on_another_entry() {
    let rt = runtime();
    let fake = FakeMemory::failing_writes(ServiceErrorKind::Rejected, "boom");
    let services = fake.into_services();
    let mut ws = new_ws();
    ws.memory_detail = Some(sample_memory_detail());
    run(&mut ws, Message::MemoryEditStart, 1, &services, &rt);
    let rx = run(&mut ws, Message::MemoryEditSubmit, 1, &services, &rt);
    let reply = recv_n(&rx, 1).remove(0);
    ws.memory_detail = Some(dozer_model::MemoryDetail {
        title: "other".into(),
        ..reviewable_detail(3)
    });
    settle(&mut ws, reply, &services, &rt);
    assert!(ws.memory_edit_draft.is_none());
    assert!(ws.error.is_some());
}

#[test]
fn creating_a_memory_from_a_kind_folder_prefills_the_kind() {
    let rt = runtime();
    let services = FakeMemory::writing_as(dozer_model::ReviewState::Pending).into_services();
    let mut ws = new_ws();
    run(
        &mut ws,
        Message::MemoryCreateStartWithKind("feedback".into()),
        1,
        &services,
        &rt,
    );
    let draft = ws.memory_create_draft.as_ref().expect("表单应已打开");
    assert_eq!(draft.kind, "feedback");
}

#[test]
fn creating_a_memory_opens_the_folder_that_holds_it() {
    use dozer_model::ReviewState as S;
    for written in [S::Pending, S::Confirmed, S::Rejected] {
        let rt = runtime();
        let fake = FakeMemory::writing_as(written);
        let services = fake.clone().into_services();
        let mut ws = new_ws();
        run(&mut ws, Message::MemoryCreateStart, 1, &services, &rt);
        settle(&mut ws, Message::MemoryCreateSubmit, &services, &rt);
        let state = MemoryStateFolder::of(written);
        assert!(
            folder_open(&ws.memory_toggled, &MemoryFolder::State(state)),
            "{written:?}"
        );
        assert!(ws.memory_create_draft.is_none());
        assert_eq!(fake.calls(), ["write_memory(1,,None)", "list_memories(1)"]);
    }
}

#[test]
fn import_is_offered_only_when_the_service_supports_it() {
    let rt = runtime();
    for (fake, supported) in [
        (FakeMemory::default(), false),
        (FakeMemory::importing(Ok(Default::default())), true),
    ] {
        let mut ws = new_ws();
        assert!(!ws.supports_import);
        let loaded = Message::MemoriesLoaded(vec![]);
        run(&mut ws, loaded, 1, &fake.into_services(), &rt);
        assert_eq!(ws.supports_import, supported);
    }
}

#[test]
fn entries_with_a_source_file_are_known_to_come_back() {
    use dozer_model::MemorySource as S;
    for (source, has_source_file, back) in [
        (S::Agent, false, false),
        (S::User, false, false),
        (S::Agent, true, true),
        // 旧版 dozerd 不带 `has_source_file`。
        (S::Mirror, false, true),
    ] {
        let detail = dozer_model::MemoryDetail {
            source,
            has_source_file,
            ..sample_memory_detail()
        };
        assert_eq!(comes_back_on_sync(&detail), back, "{source:?}");
    }
}

// ---- 项目规则 ----

use crate::rules::DetailActions;
use dozer_model::{ProjectRule, ReviewAction, ReviewState, RuleDrift, RuleFileChange};

/// 开着详情的面板,已从服务读到规则列表。
struct RulePanel {
    ws: WorkspaceState,
    fake: FakeMemory,
    services: dozer_services::Services,
    rt: tokio::runtime::Runtime,
}

impl RulePanel {
    fn open(detail: dozer_model::MemoryDetail, rules: Vec<ProjectRule>) -> Self {
        Self::with(FakeMemory::with_rules(rules), detail)
    }

    fn with(fake: FakeMemory, detail: dozer_model::MemoryDetail) -> Self {
        fake.set_detail(detail.clone());
        let mut panel = Self {
            ws: new_ws(),
            services: fake.clone().into_services(),
            fake,
            rt: runtime(),
        };
        panel.send(Message::MemoryDetailOpen(detail.id));
        panel
    }

    /// 发一条消息,处理完由它引出的全部回包。
    /// 展开“规则”文件夹(展开时拉取规则);已经展开的先收起。
    fn open_rules(&mut self) {
        let folder = MemoryFolder::State(MemoryStateFolder::Rules);
        if folder_open(&self.ws.memory_toggled, &folder) {
            self.send(Message::MemoryFolderToggle(folder.clone()));
        }
        self.send(Message::MemoryFolderToggle(folder));
    }

    fn send(&mut self, msg: Message) {
        settle(&mut self.ws, msg, &self.services, &self.rt);
    }

    fn rule(&mut self, msg: RuleMessage) {
        self.send(Message::Rule(msg));
    }

    /// 发一条消息,只收下第一条回包,不处理它。
    fn reply_to(&mut self, msg: RuleMessage) -> Message {
        let msg = Message::Rule(msg);
        let rx = run(&mut self.ws, msg, 1, &self.services, &self.rt);
        recv_n(&rx, 1).remove(0)
    }

    fn type_body(&mut self, typed: &str) {
        for c in typed.chars() {
            let edit = iced_widget::text_editor::Edit::Insert(c);
            self.rule(RuleMessage::BodyAction(
                iced_widget::text_editor::Action::Edit(edit),
            ));
        }
    }

    fn calls(&self, name: &str) -> Vec<String> {
        let calls = self.fake.calls();
        calls.into_iter().filter(|c| c.starts_with(name)).collect()
    }

    fn actions(&self) -> DetailActions {
        self.ws.detail_actions().expect("详情应开着")
    }
}

fn entry(state: ReviewState) -> dozer_model::MemoryDetail {
    dozer_model::MemoryDetail {
        review_state: state,
        body: "body".into(),
        revision: None,
        ..reviewable_detail(3)
    }
}

fn revised(state: ReviewState) -> dozer_model::MemoryDetail {
    dozer_model::MemoryDetail {
        review_state: state,
        ..reviewable_detail(3)
    }
}

/// 条目 3 对应的规则。
fn project_rule(drift: RuleDrift) -> ProjectRule {
    let present = drift != RuleDrift::Missing;
    ProjectRule {
        uuid: "u".into(),
        memory_id: Some(3),
        title: "t".into(),
        file_body: present.then(|| "file body".into()),
        file_hash: present.then(|| "h1".into()),
        drift,
    }
}

fn file_change(text: &str) -> RuleFileChange {
    RuleFileChange {
        path: "docs/dozer-rules.md".into(),
        create: false,
        text: text.into(),
        base_hash: None,
        previous_text: None,
    }
}

#[test]
fn promote_sends_the_shown_version_and_edited_text() {
    let mut p = RulePanel::open(entry(ReviewState::Confirmed), vec![]);
    p.fake.set_preview(Ok(vec![file_change("a")]));
    p.rule(RuleMessage::PromoteStart);
    assert_eq!(p.calls("preview("), ["preview(1,3,t,body)"]);
    assert!(p.ws.rule_draft.as_ref().unwrap().preview.is_some());

    // 输入让预览失效;没有与输入相符的预览就不能确认。
    p.rule(RuleMessage::TitleInput("T2".into()));
    p.type_body("X");
    assert!(p.ws.rule_draft.as_ref().unwrap().preview.is_none());
    p.rule(RuleMessage::Confirm);
    assert!(p.calls("promote(").is_empty());

    p.rule(RuleMessage::PreviewRequest);
    p.rule(RuleMessage::Confirm);
    assert_eq!(p.calls("preview(").len(), 3, "确认前要重新取一次");
    assert_eq!(p.calls("preview(")[2], "preview(1,3,T2,Xbody)");
    assert_eq!(p.calls("promote("), ["promote(1,3,5,T2,Xbody)"]);
    assert!(p.ws.rule_draft.is_none());
    assert!(p.ws.take_outbox().is_empty());
}

#[test]
fn moving_the_cursor_keeps_the_preview() {
    let mut p = RulePanel::open(entry(ReviewState::Confirmed), vec![]);
    p.rule(RuleMessage::PromoteStart);
    let motion = iced_widget::text_editor::Motion::Right;
    p.rule(RuleMessage::BodyAction(
        iced_widget::text_editor::Action::Move(motion),
    ));
    assert!(p.ws.rule_draft.as_ref().unwrap().preview.is_some());
}

#[test]
fn files_that_changed_since_the_preview_are_shown_again_before_writing() {
    let mut p = RulePanel::open(entry(ReviewState::Confirmed), vec![]);
    p.fake.set_preview(Ok(vec![file_change("a")]));
    p.rule(RuleMessage::PromoteStart);
    p.fake.set_preview(Ok(vec![file_change("b")]));
    p.rule(RuleMessage::Confirm);
    assert!(p.calls("promote(").is_empty());
    let shown = p.ws.rule_draft.as_ref().unwrap().preview.clone();
    assert_eq!(shown, Some(vec![file_change("b")]));
    assert_eq!(p.ws.take_outbox().len(), 1);
    p.rule(RuleMessage::Confirm);
    assert_eq!(p.calls("promote(").len(), 1);
}

#[test]
fn typing_or_cancelling_while_confirming_stops_the_write() {
    for interrupt in [RuleMessage::TitleInput("T2".into()), RuleMessage::Cancel] {
        let mut p = RulePanel::open(entry(ReviewState::Confirmed), vec![]);
        p.rule(RuleMessage::PromoteStart);
        let checked = p.reply_to(RuleMessage::Confirm);
        p.rule(interrupt);
        p.send(checked);
        assert!(p.calls("promote(").is_empty());
    }
}

#[test]
fn promote_is_not_offered_with_a_pending_revision_or_without_support() {
    use ReviewState as S;
    for (detail, offered) in [
        (entry(S::Confirmed), true),
        (entry(S::Pending), true),
        (entry(S::Rule), false),
        (entry(S::Rejected), false),
        (entry(S::Obsolete), false),
        (revised(S::Confirmed), false),
        (revised(S::Pending), false),
    ] {
        let mut p = RulePanel::open(detail, vec![]);
        assert_eq!(p.actions().promote, offered);
        p.rule(RuleMessage::PromoteStart);
        assert_eq!(p.ws.rule_draft.is_some(), offered);
    }
    // Digger:不支持规则时什么都不多出来,也不去读。
    for state in [S::Confirmed, S::Rule] {
        let mut p = RulePanel::with(FakeMemory::default(), entry(state));
        let a = p.actions();
        assert!(!(a.promote || a.demote || a.use_file || a.use_entry));
        assert!(a.edit && a.delete);
        assert_eq!(a.review, [ReviewAction::MarkObsolete]);
        p.rule(RuleMessage::PromoteStart);
        assert!(p.ws.rule_draft.is_none() && !p.ws.supports_rules);
        assert_eq!(p.fake.calls(), ["get_memory(1,3)"]);
    }
}

#[test]
fn failed_promotion_keeps_the_draft() {
    let mut p = RulePanel::open(entry(ReviewState::Confirmed), vec![]);
    p.fake.fail_rule_writes("请重新加载");
    p.rule(RuleMessage::PromoteStart);
    p.type_body("X");
    p.rule(RuleMessage::PreviewRequest);
    // 存储里已经是更新的一份,失败后的重读会带回它。
    p.fake.set_detail(dozer_model::MemoryDetail {
        updated_ms: 8,
        ..entry(ReviewState::Confirmed)
    });
    p.rule(RuleMessage::Confirm);
    assert_eq!(p.calls("promote("), ["promote(1,3,5,t,Xbody)"]);
    let draft = p.ws.rule_draft.as_ref().expect("草稿要留着");
    assert_eq!(draft.body.text(), "Xbody");
    let toasts = p.ws.take_outbox();
    assert_eq!(toasts.len(), 1);
    assert!(stable(&toasts[0].text).contains("请重新加载"));

    // 条目变了:先看过现在的版本,再确认。
    assert!(p.ws.rule_draft_conflicts());
    p.rule(RuleMessage::PreviewRequest);
    p.rule(RuleMessage::Confirm);
    assert_eq!(p.calls("promote(").len(), 1);
    p.rule(RuleMessage::Rebase);
    p.rule(RuleMessage::Confirm);
    assert_eq!(p.calls("promote(")[1], "promote(1,3,8,t,Xbody)");
}

#[test]
fn failed_preview_keeps_the_draft_and_is_reported() {
    let mut p = RulePanel::open(entry(ReviewState::Confirmed), vec![]);
    let refused = ServiceError::new(ServiceErrorKind::Rejected, "标题已被占用");
    p.fake.set_preview(Err(refused));
    p.rule(RuleMessage::PromoteStart);
    assert!(p.ws.rule_draft.as_ref().unwrap().preview.is_none());
    assert!(stable(&p.ws.take_outbox()[0].text).contains("标题已被占用"));
}

#[test]
fn drift_choice_sends_the_shown_hash() {
    use dozer_model::RuleResolution as R;
    for (drift, choice, call) in [
        (
            RuleDrift::Edited,
            R::UseFile,
            "resolve(1,3,5,Some(\"h1\"),UseFile)",
        ),
        (
            RuleDrift::Edited,
            R::UseEntry,
            "resolve(1,3,5,Some(\"h1\"),UseEntry)",
        ),
        (RuleDrift::Edited, R::Demote, "demote(1,3,5,Some(\"h1\"))"),
        (
            RuleDrift::Missing,
            R::UseEntry,
            "resolve(1,3,5,None,UseEntry)",
        ),
        (RuleDrift::Missing, R::Demote, "demote(1,3,5,None)"),
        (RuleDrift::None, R::Demote, "demote(1,3,5,Some(\"h1\"))"),
    ] {
        let mut p = RulePanel::open(entry(ReviewState::Rule), vec![project_rule(drift)]);
        let before = p.fake.calls().len();
        p.rule(RuleMessage::Resolve(choice));
        let calls = p.fake.calls().split_off(before);
        assert_eq!(calls[0], call);
        // 写完重读列表、规则与详情。
        for reload in [
            "list_memories(1)",
            "list_project_rules(1)",
            "get_memory(1,3)",
        ] {
            assert!(calls.contains(&reload.to_string()), "{calls:?}");
        }
    }
    // 没有的选择不发请求。
    let mut p = RulePanel::open(
        entry(ReviewState::Rule),
        vec![project_rule(RuleDrift::Missing)],
    );
    p.rule(RuleMessage::Resolve(R::UseFile));
    assert!(p.calls("resolve(").is_empty());
}

#[test]
fn a_drifted_rule_offers_only_what_can_succeed() {
    use ReviewAction as A;
    let offered = |detail, drift| {
        let p = RulePanel::open(detail, vec![project_rule(drift)]);
        let a = p.actions();
        (
            [a.edit, a.delete, a.demote, a.use_file, a.use_entry],
            a.review,
        )
    };
    let rule = || entry(ReviewState::Rule);
    assert_eq!(
        offered(rule(), RuleDrift::None),
        ([true, true, true, false, false], vec![A::MarkObsolete])
    );
    assert_eq!(
        offered(rule(), RuleDrift::Edited),
        ([false, false, true, true, true], vec![])
    );
    assert_eq!(
        offered(rule(), RuleDrift::Missing),
        ([false, true, true, false, true], vec![A::MarkObsolete])
    );
    for drift in [RuleDrift::Edited, RuleDrift::Missing] {
        assert_eq!(
            offered(revised(ReviewState::Rule), drift),
            ([false, false, true, false, false], vec![A::DiscardRevision])
        );
    }
    // 文件里只剩空小节:没有可采用的内容。
    let mut empty = project_rule(RuleDrift::Edited);
    empty.file_body = Some(String::new());
    let p = RulePanel::open(rule(), vec![empty]);
    assert!(!p.actions().use_file && p.actions().use_entry);
}

#[test]
fn a_rule_write_in_flight_is_not_sent_twice() {
    let mut p = RulePanel::open(
        entry(ReviewState::Rule),
        vec![project_rule(RuleDrift::None)],
    );
    let demote = || RuleMessage::Resolve(dozer_model::RuleResolution::Demote);
    let reply = p.reply_to(demote());
    assert!(!p.actions().demote);
    p.rule(demote());
    assert_eq!(p.calls("demote(").len(), 1);
    p.send(reply);
    assert!(p.actions().demote, "回包后恢复");
}

#[test]
fn stale_rule_replies_after_project_switch_are_ignored() {
    let mut p = RulePanel::open(entry(ReviewState::Confirmed), vec![]);
    p.fake.fail_rule_writes("boom");
    p.rule(RuleMessage::PromoteStart);
    let checked = p.reply_to(RuleMessage::Confirm);
    let before = p.fake.calls().len();
    run(&mut p.ws, checked.clone(), 2, &p.services, &p.rt);
    assert_eq!(p.fake.calls().len(), before, "不应写入");

    let rx = run(&mut p.ws, checked, 1, &p.services, &p.rt);
    let written = recv_n(&rx, 1).remove(0);
    let before = p.fake.calls().len();
    run(&mut p.ws, written, 2, &p.services, &p.rt);
    assert!(p.ws.take_outbox().is_empty());
    assert_eq!(p.fake.calls().len(), before, "不应触发刷新");

    let (emit, rx) = collect();
    request_rules_refresh(&p.ws.requests, 1, &p.services.memory, p.rt.handle(), emit);
    let loaded = recv_n(&rx, 1).remove(0);
    p.ws.rules = vec![project_rule(RuleDrift::None)];
    run(&mut p.ws, loaded, 2, &p.services, &p.rt);
    assert_eq!(p.ws.rules.len(), 1);
}

#[test]
fn rule_replies_for_another_entry_do_not_touch_the_one_on_screen() {
    let other = || dozer_model::MemoryDetail {
        id: 4,
        ..entry(ReviewState::Confirmed)
    };
    // 预览。
    let mut p = RulePanel::open(entry(ReviewState::Confirmed), vec![]);
    let preview = p.reply_to(RuleMessage::PromoteStart);
    p.fake.set_detail(other());
    p.send(Message::MemoryDetailOpen(4));
    assert!(p.ws.rule_draft.is_none());
    let next = p.reply_to(RuleMessage::PromoteStart);
    p.send(preview);
    assert!(p.ws.rule_draft.as_ref().unwrap().preview.is_none());
    p.send(next);
    assert!(p.ws.rule_draft.as_ref().unwrap().preview.is_some());

    // 写入,成功与失败。
    for fail in [false, true] {
        let mut p = RulePanel::open(entry(ReviewState::Confirmed), vec![]);
        if fail {
            p.fake.fail_rule_writes("boom");
        }
        p.rule(RuleMessage::PromoteStart);
        let checked = p.reply_to(RuleMessage::Confirm);
        let rx = run(&mut p.ws, checked, 1, &p.services, &p.rt);
        let written = recv_n(&rx, 1).remove(0);
        p.fake.set_detail(other());
        p.send(Message::MemoryDetailOpen(4));
        p.rule(RuleMessage::PromoteStart);
        let before = p.fake.calls().len();
        p.send(written);
        assert_eq!(p.ws.memory_detail.as_ref().unwrap().id, 4);
        assert!(p.ws.rule_draft.as_ref().unwrap().preview.is_some());
        assert!(p.ws.take_outbox().is_empty());
        // 列表照样重读:规则与条目可能已经变了。
        let calls = p.fake.calls().split_off(before);
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert!(calls.contains(&"list_project_rules(1)".to_string()));
        assert!(calls.contains(&"preview_rule_references(1)".to_string()));
    }
}

#[test]
fn deleting_sends_the_shown_version() {
    let mut p = RulePanel::open(revised(ReviewState::Confirmed), vec![]);
    p.send(Message::MemoryDeleteRequest(3));
    p.send(Message::MemoryDeleteConfirm);
    assert_eq!(
        p.calls("delete_memory("),
        ["delete_memory(1,3,user,Some(9))"]
    );
    assert!(p.ws.memory_detail.is_none() && p.ws.memory_delete_pending.is_none());
}

#[test]
fn a_refused_new_memory_keeps_its_draft() {
    let rt = runtime();
    let fake = FakeMemory::failing_writes(ServiceErrorKind::Rejected, "已有同名规则");
    let services = fake.into_services();
    let mut ws = new_ws();
    run(&mut ws, Message::MemoryCreateStart, 1, &services, &rt);
    let typed = Message::MemoryCreateBodyInput("typed".into());
    run(&mut ws, typed, 1, &services, &rt);
    settle(&mut ws, Message::MemoryCreateSubmit, &services, &rt);
    assert_eq!(
        ws.memory_create_draft.as_ref().unwrap().body.text(),
        "typed"
    );
    assert!(stable(ws.error.as_ref().unwrap()).contains("已有同名规则"));

    // 等回包时又开了一张新表单:不覆盖它。
    let rx = run(&mut ws, Message::MemoryCreateSubmit, 1, &services, &rt);
    let failed = recv_n(&rx, 1).remove(0);
    run(&mut ws, Message::MemoryCreateStart, 1, &services, &rt);
    settle(&mut ws, failed, &services, &rt);
    assert!(
        ws.memory_create_draft
            .as_ref()
            .unwrap()
            .body
            .text()
            .is_empty()
    );
}

#[test]
fn an_unreadable_rules_file_is_shown_until_it_reads_again() {
    let mut p = RulePanel::open(
        entry(ReviewState::Rule),
        vec![project_rule(RuleDrift::None)],
    );
    assert!(p.actions().demote);
    let broken = ServiceError::new(ServiceErrorKind::Rejected, "标记不成对");
    p.fake.set_rules(Err(broken));
    p.open_rules();
    assert_eq!(p.ws.rules_error.as_deref(), Some("标记不成对"));
    // 服务端此时拒绝一切会碰规则文件的操作。
    assert_eq!(p.actions(), DetailActions::default());
    p.ws.memory_detail = Some(revised(ReviewState::Rule));
    let discard_only = DetailActions {
        review: vec![ReviewAction::DiscardRevision],
        ..Default::default()
    };
    assert_eq!(p.actions(), discard_only);
    // 不是规则的条目只是不能提升。
    p.ws.memory_detail = Some(entry(ReviewState::Confirmed));
    let a = p.actions();
    assert!(!a.promote && a.edit && a.delete);
    assert_eq!(a.review, [ReviewAction::MarkObsolete]);
    p.ws.memory_detail = Some(entry(ReviewState::Rule));
    p.fake.set_rules(Ok(vec![project_rule(RuleDrift::None)]));
    p.open_rules();
    assert!(p.ws.rules_error.is_none() && p.actions().demote);
}

#[test]
fn the_preview_shows_what_is_written_not_the_whole_file() {
    let section = "<!-- dozer:rule:new:begin -->\n## T\n\nbody\n<!-- dozer:rule:new:end -->\n";
    let appended = file_change(&format!("# 项目规则\n\nothers\n\n{section}"));
    assert_eq!(rules::written_text(&appended), "## T\n\nbody");
    let reference = RuleFileChange {
        path: "CLAUDE.md".into(),
        text: "long file\r\n\n<!-- dozer:rules:begin -->\n@docs/dozer-rules.md\n\
               <!-- dozer:rules:end -->\nmore\n"
            .into(),
        ..file_change("")
    };
    assert_eq!(rules::written_text(&reference), "@docs/dozer-rules.md");
    // 新建的文件显示全文(不含标记行)。
    let created = RuleFileChange {
        create: true,
        text: format!("# 项目规则\n\n{section}"),
        ..file_change("")
    };
    assert_eq!(rules::written_text(&created), "# 项目规则\n\n## T\n\nbody");
    // 认不出块时宁可显示全文。
    assert_eq!(rules::written_text(&file_change("plain\n")), "plain");
}

#[test]
fn a_draft_survives_an_unreadable_rules_file_and_can_be_retried() {
    let mut p = RulePanel::open(entry(ReviewState::Confirmed), vec![]);
    p.rule(RuleMessage::PromoteStart);
    p.type_body("X");
    let broken = ServiceError::new(ServiceErrorKind::Rejected, "标记不成对");
    p.fake.set_rules(Err(broken.clone()));
    p.fake.set_preview(Err(broken));
    p.rule(RuleMessage::PreviewRequest);
    assert!(!p.actions().promote);
    p.fake.set_rules(Ok(vec![]));
    p.fake.set_preview(Ok(vec![]));
    p.rule(RuleMessage::Reload);
    p.rule(RuleMessage::PreviewRequest);
    p.rule(RuleMessage::Confirm);
    assert_eq!(p.calls("promote("), ["promote(1,3,5,t,Xbody)"]);
}

#[test]
fn a_blank_title_or_body_is_not_previewed() {
    let blank_body = dozer_model::MemoryDetail {
        body: " \n".into(),
        ..entry(ReviewState::Confirmed)
    };
    let mut p = RulePanel::open(blank_body, vec![]);
    p.rule(RuleMessage::PromoteStart);
    assert!(p.ws.rule_draft.as_ref().unwrap().is_blank());
    p.type_body("X");
    assert!(!p.ws.rule_draft.as_ref().unwrap().is_blank());
    p.rule(RuleMessage::TitleInput("  ".into()));
    assert!(p.ws.rule_draft.as_ref().unwrap().is_blank());
    p.rule(RuleMessage::PreviewRequest);
    assert!(p.calls("preview(").is_empty() && p.ws.take_outbox().is_empty());
    p.rule(RuleMessage::TitleInput("T".into()));
    p.rule(RuleMessage::PreviewRequest);
    assert_eq!(p.calls("preview(").len(), 1);
}

#[test]
fn typing_in_the_memory_forms_is_kept_out_of_the_terminal() {
    use iced_widget::core::widget::operation::{Focusable, Operation};
    struct Field(bool);
    impl Focusable for Field {
        fn is_focused(&self) -> bool {
            self.0
        }
        fn focus(&mut self) {}
        fn unfocus(&mut self) {}
    }
    let mut fields = vec![
        description_field_id(),
        rules::title_field_id(),
        rules::body_field_id(),
    ];
    fields.extend(memory_field::ALL.map(iced_widget::core::widget::Id::new));
    assert_eq!(fields.len(), 10);
    for focused in &fields {
        take_description_edit_focused();
        for id in &fields {
            let mut field = Field(id == focused);
            CaptureDescriptionEditFocus.focusable(
                Some(id),
                iced_widget::core::Rectangle::default(),
                &mut field,
            );
        }
        assert!(take_description_edit_focused());
        assert!(!take_description_edit_focused());
    }
}

fn unlinked_panel() -> RulePanel {
    let fake = FakeMemory::with_rules(vec![project_rule(RuleDrift::None)]);
    let change = RuleFileChange {
        path: "CLAUDE.md".into(),
        ..file_change("x\n")
    };
    fake.set_references(Ok(vec![change]));
    let mut p = RulePanel::with(fake, entry(ReviewState::Rule));
    p.open_rules();
    p
}

#[test]
fn lost_references_are_flagged_and_written_as_shown() {
    let mut p = unlinked_panel();
    assert_eq!(p.ws.reference_changes.len(), 1);
    let label = rules::view::tab_label(&p.ws.rules, true, "en");
    assert_eq!(label, "Rules (1, not referenced)");
    assert_eq!(
        rules::view::tab_label(&p.ws.rules, true, "zh-CN"),
        "规则 (1, 引用缺失)"
    );
    assert_eq!(rules::view::tab_label(&[], false, "zh-CN"), "规则 (0)");

    // 没看过预览不写。
    p.rule(RuleMessage::ReferencesWrite);
    assert!(p.calls("restore_rule_references").is_empty());

    p.rule(RuleMessage::ReferencesShow);
    p.rule(RuleMessage::ReferencesWrite);
    assert_eq!(
        p.calls("restore_rule_references"),
        ["restore_rule_references(1,[\"CLAUDE.md\"])"]
    );
    assert!(p.ws.reference_changes.is_empty() && !p.ws.references_open);
}

#[test]
fn a_refused_restore_keeps_the_warning_and_reports_it() {
    let mut p = unlinked_panel();
    p.fake.fail_rule_writes("文件变过");
    p.rule(RuleMessage::ReferencesShow);
    p.rule(RuleMessage::ReferencesWrite);
    assert_eq!(p.ws.reference_changes.len(), 1);
    assert!(!p.ws.references_pending);
    assert_eq!(p.ws.take_outbox().len(), 1);
}

#[test]
fn a_restore_in_flight_is_not_sent_twice() {
    let mut p = unlinked_panel();
    p.rule(RuleMessage::ReferencesShow);
    let _reply = p.reply_to(RuleMessage::ReferencesWrite);
    p.rule(RuleMessage::ReferencesWrite);
    assert_eq!(p.calls("restore_rule_references").len(), 1);
}

#[test]
fn a_failed_reference_check_is_shown_not_swallowed() {
    let mut p = unlinked_panel();
    let broken = ServiceError::new(ServiceErrorKind::Rejected, "标记不成对");
    p.fake.set_references(Err(broken));
    p.open_rules();
    assert!(p.ws.reference_changes.is_empty() && !p.ws.references_open);
    assert_eq!(p.ws.references_error.as_deref(), Some("标记不成对"));
    // dozerd 暂时连不上不算检查失败。
    let down = ServiceError::new(ServiceErrorKind::Unavailable, "down");
    p.fake.set_references(Err(down));
    p.open_rules();
    assert!(p.ws.references_error.is_some());
    p.fake.set_references(Ok(vec![]));
    p.open_rules();
    assert!(p.ws.references_error.is_none());
}

#[test]
fn rules_folder_is_hidden_when_empty_and_shown_when_it_needs_attention() {
    let mut ws = new_ws();
    ws.supports_rules = true;
    assert!(
        !rules_folder_visible(&ws),
        "0 条且无提示时不应显示规则文件夹"
    );

    ws.rules_error = Some("读不出来".into());
    assert!(rules_folder_visible(&ws), "规则文件读失败需要提示");

    ws.rules_error = None;
    ws.references_error = Some("检查失败".into());
    assert!(rules_folder_visible(&ws), "引用检查失败需要提示");

    ws.references_error = None;
    ws.reference_changes = vec![RuleFileChange {
        path: "CLAUDE.md".into(),
        ..file_change("x\n")
    }];
    assert!(rules_folder_visible(&ws), "引用缺失需要提示");

    ws.reference_changes.clear();
    ws.rules = vec![project_rule(RuleDrift::None)];
    assert!(rules_folder_visible(&ws), "有规则时显示");

    ws.rules.clear();
    ws.supports_rules = false;
    assert!(!rules_folder_visible(&ws), "不支持规则时不显示");
}

#[test]
fn category_filter_limits_what_can_be_checked_and_batched() {
    use dozer_model::ReviewAction;
    let rt = runtime();
    let fake = FakeMemory::ok(vec![]);
    let services = fake.clone().into_services();
    let mut ws = new_ws();
    let mut project = memory_info(1, "project");
    project.kind = "project".into();
    let mut feedback = memory_info(2, "feedback");
    feedback.kind = "feedback".into();
    let mut reference = memory_info(3, "reference");
    reference.kind = "reference".into();
    ws.memories = vec![project, feedback, reference];
    // 默认全部分类可见。
    assert!(MemoryCategoryFilter::All.matches("project"));
    assert!(MemoryCategoryFilter::All.matches("weird"));
    assert!(MemoryCategoryFilter::Project.matches("project"));
    assert!(!MemoryCategoryFilter::Project.matches("feedback"));
    assert!(MemoryCategoryFilter::Feedback.matches("feedback"));
    assert!(MemoryCategoryFilter::Reference.matches("reference"));
    // 勾选两条,切到 feedback 分类后不在当前分类的勾选被清掉。
    run(&mut ws, Message::MemoryToggleChecked(1), 1, &services, &rt);
    run(&mut ws, Message::MemoryToggleChecked(2), 1, &services, &rt);
    assert_eq!(ws.memory_checked.len(), 2);
    run(
        &mut ws,
        Message::MemoryCategoryFilterSelect(MemoryCategoryFilter::Feedback),
        1,
        &services,
        &rt,
    );
    assert_eq!(ws.memory_category, MemoryCategoryFilter::Feedback);
    assert!(ws.memory_checked.is_empty());
    run(&mut ws, Message::MemoryToggleChecked(2), 1, &services, &rt);
    assert_eq!(ws.memory_checked.keys().copied().collect::<Vec<_>>(), [2]);
    settle(
        &mut ws,
        Message::MemoryBatch(ReviewAction::Confirm),
        &services,
        &rt,
    );
    assert!(
        fake.calls()
            .iter()
            .any(|c| c.contains("review_memory(1,2,Confirm,")),
        "{:?}",
        fake.calls()
    );
}

#[test]
fn next_memory_walks_the_folder_in_tree_order() {
    use dozer_model::ReviewState as S;
    let entry = |id, kind: &str, state, has_revision| dozer_model::MemoryInfo {
        kind: kind.to_string(),
        review_state: state,
        has_revision,
        ..memory_info(id, "t")
    };
    // 树里的顺序:project(1, 3) → feedback(2);4 在另一个文件夹。
    let list = [
        entry(1, "project", S::Pending, false),
        entry(2, "feedback", S::Pending, true),
        entry(3, "project", S::Pending, false),
        entry(4, "project", S::Obsolete, false),
    ];
    assert_eq!(next_memory(&list, 1, false), Some(3));
    assert_eq!(next_memory(&list, 3, false), Some(2));
    assert_eq!(next_memory(&list, 2, false), Some(3), "末尾取上一条");
    assert_eq!(next_memory(&list, 4, false), None);
    assert_eq!(next_memory(&list, 1, true), Some(2));
}

#[test]
fn memory_tabs_open_switch_and_close_independently() {
    let rt = runtime();
    let fake = FakeMemory::default();
    let services = fake.clone().into_services();
    let mut ws = new_ws();
    ws.memories = vec![memory_info(1, "first"), memory_info(2, "second")];
    let mut d1 = sample_memory_detail();
    d1.id = 1;
    d1.title = "first".into();
    let mut d2 = sample_memory_detail();
    d2.id = 2;
    d2.title = "second".into();
    // 打开两条记忆 -> 两个页签,当前在第二个。
    run(&mut ws, Message::MemoryDetailOpen(1), 1, &services, &rt);
    run(&mut ws, Message::MemoryDetailLoaded(d1), 1, &services, &rt);
    run(&mut ws, Message::MemoryDetailOpen(2), 1, &services, &rt);
    run(&mut ws, Message::MemoryDetailLoaded(d2), 1, &services, &rt);
    assert_eq!(ws.memory_tabs.len(), 2);
    assert!(ws.memory_front());
    assert_eq!(ws.active_memory_id(), Some(2));
    let first_tab = ws.memory_tabs[0].id;
    // 再点第一条:切到已打开页签,不新增。
    run(&mut ws, Message::MemoryDetailOpen(1), 1, &services, &rt);
    assert_eq!(ws.memory_tabs.len(), 2);
    assert_eq!(ws.active_memory_id(), Some(1));
    assert_eq!(ws.memory_detail.as_ref().unwrap().id, 1);
    // 切回第二条仍能看见详情(缓存恢复)。
    run(
        &mut ws,
        Message::MemoryTabClose(first_tab),
        1,
        &services,
        &rt,
    );
    assert_eq!(ws.memory_tabs.len(), 1);
    assert_eq!(ws.active_memory_id(), Some(2));
    assert_eq!(ws.memory_detail.as_ref().unwrap().id, 2);
    // 关掉最后一个页签 -> 回到文件预览。
    let last_tab = ws.memory_tabs[0].id;
    run(
        &mut ws,
        Message::MemoryTabClose(last_tab),
        1,
        &services,
        &rt,
    );
    assert!(ws.memory_tabs.is_empty());
    assert!(!ws.memory_tab_active);
    assert!(!ws.memory_front());
}

#[test]
fn only_a_delete_result_closes_a_memory_tab() {
    let rt = runtime();
    let services = FakeMemory::default().into_services();
    let mut ws = new_ws();
    ws.memories = vec![memory_info(1, "first")];
    run(&mut ws, Message::MemoryDetailOpen(1), 1, &services, &rt);
    // 详情还在读取时别处的写操作回来了,页签不能关。
    run(&mut ws, Message::MemoryMutated(Ok(())), 1, &services, &rt);
    assert_eq!(ws.memory_tabs.len(), 1);
    run(
        &mut ws,
        Message::MemoryDeleted(1, Err("boom".into())),
        1,
        &services,
        &rt,
    );
    assert_eq!(ws.memory_tabs.len(), 1);
    assert!(ws.memory_loading, "没删成要把正文读回来");
    run(
        &mut ws,
        Message::MemoryDeleted(1, Ok(())),
        1,
        &services,
        &rt,
    );
    assert!(ws.memory_tabs.is_empty());
}

#[test]
fn closing_a_memory_tab_with_unsaved_edits_asks_first() {
    let rt = runtime();
    let services = FakeMemory::default().into_services();
    let mut ws = new_ws();
    ws.memories = vec![memory_info(1, "first")];
    let mut detail = sample_memory_detail();
    detail.id = 1;
    detail.title = "first".into();
    run(&mut ws, Message::MemoryDetailOpen(1), 1, &services, &rt);
    run(
        &mut ws,
        Message::MemoryDetailLoaded(detail),
        1,
        &services,
        &rt,
    );
    let tab_id = ws.memory_tabs[0].id;
    run(&mut ws, Message::MemoryEditStart, 1, &services, &rt);
    run(
        &mut ws,
        Message::MemoryEditDescriptionInput("changed".into()),
        1,
        &services,
        &rt,
    );
    assert!(ws.memory_tab_has_unsaved_edit(tab_id));
    run(&mut ws, Message::MemoryTabClose(tab_id), 1, &services, &rt);
    assert_eq!(ws.memory_tabs.len(), 1, "有未保存编辑不能直接关");
    assert_eq!(ws.memory_close_confirm, Some(tab_id));
    run(&mut ws, Message::MemoryTabCloseCancel, 1, &services, &rt);
    assert_eq!(ws.memory_tabs.len(), 1);
    assert_eq!(ws.memory_close_confirm, None);
    // 关闭确认:丢弃草稿并关闭。
    run(&mut ws, Message::MemoryTabClose(tab_id), 1, &services, &rt);
    run(&mut ws, Message::MemoryTabCloseConfirm, 1, &services, &rt);
    assert!(ws.memory_tabs.is_empty());
    assert!(ws.memory_edit_draft.is_none());
}

#[test]
fn handling_a_memory_replaces_the_current_tab_instead_of_opening_a_new_one() {
    let rt = runtime();
    let services = FakeMemory::default().into_services();
    let mut ws = new_ws();
    ws.memories = vec![memory_info(1, "first"), memory_info(2, "second")];
    let mut d1 = sample_memory_detail();
    d1.id = 1;
    d1.updated_ms = 5;
    run(&mut ws, Message::MemoryDetailOpen(1), 1, &services, &rt);
    run(&mut ws, Message::MemoryDetailLoaded(d1), 1, &services, &rt);
    assert_eq!(ws.memory_tabs.len(), 1);
    let tab_id = ws.memory_tabs[0].id;
    ws.memory_advance = Some(2);
    run(
        &mut ws,
        Message::MemoryReviewed(Ok(sample_memory_detail())),
        1,
        &services,
        &rt,
    );
    assert_eq!(ws.memory_tabs.len(), 1, "自动跳下一条不新增页签");
    assert_eq!(ws.memory_tabs[0].id, tab_id, "页签身份不变");
    assert_eq!(ws.memory_tabs[0].memory_id, 2);
    assert_eq!(ws.memory_tabs[0].title, "second");
    assert!(ws.memory_loading);
}

#[test]
fn reviewing_opens_the_next_memory_and_a_failure_stays() {
    let rt = runtime();
    for ok in [true, false] {
        let mut ws = new_ws();
        ws.memory_detail = Some(crate::fakes::memory_detail(1, "t"));
        ws.memory_advance = Some(2);
        ws.memory_tab_active = false;
        let res = if ok {
            Ok(crate::fakes::memory_detail(1, "t"))
        } else {
            Err("boom".to_string())
        };
        run(
            &mut ws,
            Message::MemoryReviewed(res),
            1,
            &test_services(),
            &rt,
        );
        // 打开下一条时先清空当前详情,等新的回来。
        assert_eq!(ws.memory_detail.is_none(), ok);
        assert!(ws.memory_open(), "读取下一条期间页签不关");
        assert!(!ws.memory_tab_active, "切去看文件的不抢回来");
    }
}
