//! `update` / `restore_tabs` 的库内测试(假时钟不需要:所有超时都是 `Effect`,不真等)。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use byteui::interaction::tab_bar::TabBarEvent;

use crate::capabilities::PreviewCapabilities;
use crate::host_ipc::HostEvent;
use crate::*;

fn ctx<'a>(caps: &'a PreviewCapabilities, root: Option<&'a Path>) -> UpdateCtx<'a> {
    UpdateCtx {
        panel: ViewerPanel::Files,
        project_id: Some(7),
        project_root: root,
        caps,
        locale: "en",
        active_webview_pool_id: None,
        behavior: PanelBehavior {
            persist_tabs: true,
            materialize_suspended: true,
        },
        recovery_dir: None,
        failures_path: PathBuf::from("/nonexistent/preview_failures.json"),
        safe_startup: false,
    }
}

fn file(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    p
}

fn open(
    state: &mut PreviewPanelState,
    c: &UpdateCtx<'_>,
    path: &Path,
) -> (usize, u64, Vec<Effect>) {
    let fx = update(
        state,
        Message::OpenPath {
            path: path.to_path_buf(),
            target_line: None,
        },
        c,
    );
    let (tab_id, generation) = fx
        .iter()
        .find_map(|e| match e {
            Effect::ProbeProfile {
                tab_id, generation, ..
            } => Some((*tab_id, *generation)),
            _ => None,
        })
        .expect("OpenPath 应产生 ProbeProfile");
    (tab_id, generation, fx)
}

fn profile(path: &Path) -> FileProfile {
    profile_file(path).unwrap()
}

#[test]
fn open_path_probes_the_profile_then_routes_by_the_profile() {
    let dir = tempfile::tempdir().unwrap();
    let md = file(dir.path(), "a.md", "# hi\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, generation, fx) = open(&mut st, &c, &md);
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::AllowFile(p) if p == &md))
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::PathOpened(p) if p == &md))
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::PersistTabs { project_id: 7, .. }))
    );
    let fx = update(
        &mut st,
        Message::Profiled {
            tab_id: id,
            generation,
            result: Ok(profile(&md)),
        },
        &c,
    );
    // Markdown 是渲染 host:进入 CreatingHost 并 arm 看门狗。
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::ScheduleLoadTimeout {
            stage: PreviewLoadStage::CreatingHost,
            ..
        }
    )));
}

#[test]
fn opening_a_missing_file_sets_the_panel_error_and_no_effects() {
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let fx = update(
        &mut st,
        Message::OpenPath {
            path: PathBuf::from("/definitely/not/here.rs"),
            target_line: None,
        },
        &c,
    );
    assert!(fx.is_empty());
    assert!(st.error.is_some());
    assert_eq!(st.pane.tabs().len(), 1, "只有 Blank 占位");
}

#[test]
fn opening_the_same_path_twice_keeps_one_tab_and_selects_it() {
    let dir = tempfile::tempdir().unwrap();
    let a = file(dir.path(), "a.md", "a");
    let b = file(dir.path(), "b.md", "b");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    open(&mut st, &c, &a);
    open(&mut st, &c, &b);
    assert_eq!(st.pane.active_idx(), 2);
    let fx = update(
        &mut st,
        Message::OpenPath {
            path: a,
            target_line: None,
        },
        &c,
    );
    assert!(!fx.iter().any(|e| matches!(e, Effect::ProbeProfile { .. })));
    assert_eq!(st.pane.tabs().len(), 3);
    assert_eq!(st.pane.active_idx(), 1);
}

#[test]
fn disabled_backends_degrade_to_unsupported_and_never_load() {
    let dir = tempfile::tempdir().unwrap();
    // (扩展名, 只开其余能力时的预期)——每种后端关掉自己的开关,其余全开。
    type Off = fn(&mut PreviewCapabilities);
    let cases: [(&str, &str, Off); 5] = [
        ("a.rs", "fn main() {}\n", |c| c.code = false),
        ("a.md", "# x\n", |c| c.rendered = false),
        ("a.json", "{}\n", |c| c.json = false),
        ("a.jsonl", "{}\n", |c| c.streamed = false),
        ("a.csv", "a,b\n1,2\n", |c| c.tabular = false),
    ];
    for (name, body, off) in cases {
        let path = file(dir.path(), name, body);
        let mut caps = PreviewCapabilities::all();
        off(&mut caps);
        let c = ctx(&caps, None);
        let mut st = PreviewPanelState::default();
        let (id, generation, _) = open(&mut st, &c, &path);
        let fx = update(
            &mut st,
            Message::Profiled {
                tab_id: id,
                generation,
                result: Ok(profile(&path)),
            },
            &c,
        );
        let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
        assert!(
            matches!(tab.backend, Some(PreviewBackend::Unsupported(_))),
            "{name}: 关闭后应降级"
        );
        assert!(!tab.hosts_any_webview(), "{name}");
        assert!(
            !fx.iter().any(|e| matches!(
                e,
                Effect::ScheduleLoadTimeout { .. }
                    | Effect::LoadTabular { .. }
                    | Effect::LoadPlantUml { .. }
            )),
            "{name}: 降级后不产生加载效果"
        );
        // 全开时同一文件不降级。
        let all = PreviewCapabilities::all();
        let c = ctx(&all, None);
        let mut st = PreviewPanelState::default();
        let (id, generation, _) = open(&mut st, &c, &path);
        update(
            &mut st,
            Message::Profiled {
                tab_id: id,
                generation,
                result: Ok(profile(&path)),
            },
            &c,
        );
        let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
        assert!(
            !matches!(tab.backend, Some(PreviewBackend::Unsupported(_))),
            "{name}: 全开时不应降级"
        );
    }
}

#[test]
fn external_open_action_is_available_on_every_degraded_tab() {
    let dir = tempfile::tempdir().unwrap();
    let path = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::default();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, generation, _) = open(&mut st, &c, &path);
    update(
        &mut st,
        Message::Profiled {
            tab_id: id,
            generation,
            result: Ok(profile(&path)),
        },
        &c,
    );
    let fx = update(&mut st, Message::OpenExternal(id), &c);
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::OpenExternal { path: p } if p == &path))
    );
}

#[test]
fn save_and_legacy_editor_messages_are_noops() {
    let dir = tempfile::tempdir().unwrap();
    let png = file(dir.path(), "a.png", "");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    // .png 走 wry(无 editor):撤销 / 重做 / 保存应静默 no-op,不 panic、不乱标脏。
    open(&mut st, &c, &png);
    for m in [
        Message::SaveActive,
        Message::InsertTab,
        Message::UndoActive,
        Message::RedoActive,
    ] {
        assert!(update(&mut st, m, &c).is_empty());
    }
    assert!(!st.pane.tabs()[st.pane.active_idx()].dirty);
}

#[test]
fn conflict_reload_needs_two_clicks_and_clears_the_recovery_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let path = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, _, _) = open(&mut st, &c, &path);
    let tab = st.pane.tabs_mut().iter_mut().find(|t| t.id == id).unwrap();
    tab.dirty = true;
    let _ = tab.mark_disk_conflict();
    let first = update(&mut st, Message::ConflictReload(id), &c);
    assert!(first.is_empty(), "第一次点击只武装");
    assert!(
        st.pane
            .tabs()
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .conflict_reload_armed
    );
    let second = update(&mut st, Message::ConflictReload(id), &c);
    assert!(
        second
            .iter()
            .any(|e| matches!(e, Effect::ClearRecovery { project_id: 7, path: p } if p == &path))
    );
    assert!(st.pane.active_conflict().is_none());
}

#[test]
fn conflict_keep_clears_the_conflict_without_side_effects() {
    let dir = tempfile::tempdir().unwrap();
    let path = file(dir.path(), "a.rs", "x");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, _, _) = open(&mut st, &c, &path);
    let tab = st.pane.tabs_mut().iter_mut().find(|t| t.id == id).unwrap();
    tab.dirty = true;
    let _ = tab.mark_disk_conflict();
    assert!(update(&mut st, Message::ConflictKeep(id), &c).is_empty());
    assert!(st.pane.active_conflict().is_none());
}

#[test]
fn load_timeout_for_an_older_generation_is_ignored_and_current_marks_failed_once() {
    let dir = tempfile::tempdir().unwrap();
    let md = file(dir.path(), "a.md", "# x");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, generation, _) = open(&mut st, &c, &md);
    update(
        &mut st,
        Message::Profiled {
            tab_id: id,
            generation,
            result: Ok(profile(&md)),
        },
        &c,
    );
    let stage = st
        .pane
        .tabs()
        .iter()
        .find(|t| t.id == id)
        .unwrap()
        .load_state
        .stage;
    let stale = Message::LoadTimeout {
        tab_id: id,
        generation: generation.wrapping_add(99),
        stage,
    };
    update(&mut st, stale, &c);
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(!tab.backend_state.is_failed(), "旧世代的超时被忽略");
    let live = Message::LoadTimeout {
        tab_id: id,
        generation,
        stage,
    };
    update(&mut st, live.clone(), &c);
    assert!(
        st.pane
            .tabs()
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .backend_state
            .is_failed()
    );
    // 再来一次不应 panic,也不重复改变状态。
    update(&mut st, live, &c);
    assert!(
        st.pane
            .tabs()
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .backend_state
            .is_failed()
    );
}

#[test]
fn recovery_messages_for_a_closed_tab_are_ignored() {
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    assert!(update(&mut st, Message::RecoveryWritten(999), &c).is_empty());
    assert!(
        update(
            &mut st,
            Message::RecoveryRead {
                tab_id: 999,
                generation: 1,
                restore: Some("text".into())
            },
            &c
        )
        .is_empty()
    );
    assert!(st.pane.take_pending_editor_commands().is_empty());
}

#[test]
fn blank_info_for_another_project_or_a_non_blank_active_tab_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let caps = PreviewCapabilities::all();
    let info = |path: &Path| BlankPaneInfo {
        path: path.to_path_buf(),
        size_bytes: 1,
        file_count: 1,
        created: None,
        modified: None,
    };
    let mut st = PreviewPanelState::default();
    st.pane.blank_info_in_flight = true;
    let c = ctx(&caps, Some(&root));
    update(&mut st, Message::BlankInfoLoaded { info: info(&root) }, &c);
    assert!(!st.pane.blank_info_in_flight);
    assert!(
        st.pane.blank_info.is_some(),
        "项目一致且激活为 Blank → 接收"
    );
    let mut other = PreviewPanelState::default();
    update(
        &mut other,
        Message::BlankInfoLoaded {
            info: info(Path::new("/elsewhere")),
        },
        &c,
    );
    assert!(other.pane.blank_info.is_none(), "项目不符 → 丢弃");
    let f = file(dir.path(), "a.rs", "x");
    let mut busy = PreviewPanelState::default();
    open(&mut busy, &c, &f);
    update(
        &mut busy,
        Message::BlankInfoLoaded { info: info(&root) },
        &c,
    );
    assert!(busy.pane.blank_info.is_none(), "激活页签不是 Blank → 丢弃");
}

#[test]
fn large_file_search_drops_progress_and_results_of_an_old_query() {
    let dir = tempfile::tempdir().unwrap();
    let f = file(dir.path(), "big.log", "needle\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, _, _) = open(&mut st, &c, &f);
    st.pane.open_large_file_search(id);
    let fx1 = update(
        &mut st,
        Message::LargeFileSearchSubmit {
            tab_id: id,
            query: "needle".into(),
        },
        &c,
    );
    let g1 = fx1
        .iter()
        .find_map(|e| match e {
            Effect::StartLargeFileSearch { generation, .. } => Some(*generation),
            _ => None,
        })
        .expect("提交产生搜索效果");
    let fx2 = update(
        &mut st,
        Message::LargeFileSearchSubmit {
            tab_id: id,
            query: "other".into(),
        },
        &c,
    );
    let g2 = fx2
        .iter()
        .find_map(|e| match e {
            Effect::StartLargeFileSearch { generation, .. } => Some(*generation),
            _ => None,
        })
        .unwrap();
    assert_ne!(g1, g2);
    update(
        &mut st,
        Message::LargeFileSearchProgress {
            tab_id: id,
            generation: g1,
            completed: 5,
            total: 10,
        },
        &c,
    );
    assert!(
        st.pane
            .large_file_search
            .as_ref()
            .unwrap()
            .progress
            .is_none(),
        "旧查询的进度被丢"
    );
    update(
        &mut st,
        Message::LargeFileSearchResults {
            tab_id: id,
            generation: g1,
            result: Err("late".into()),
        },
        &c,
    );
    assert!(
        st.pane.large_file_search.as_ref().unwrap().error.is_none(),
        "旧查询的结果被丢"
    );
    // 空查询:取消在途并清 loading,不派任务。
    let fx3 = update(
        &mut st,
        Message::LargeFileSearchSubmit {
            tab_id: id,
            query: "  ".into(),
        },
        &c,
    );
    assert!(fx3.is_empty());
    assert!(!st.pane.large_file_search.as_ref().unwrap().running);
}

#[test]
fn update_never_panics_on_messages_for_missing_tab_ids() {
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let bad = 4242;
    let msgs = vec![
        Message::OpenExternal(bad),
        Message::Retry(bad),
        Message::PlainTextOpen(bad),
        Message::ConflictKeep(bad),
        Message::ConflictReload(bad),
        Message::TabularTextModeToggle(bad),
        Message::JsonModeToggle(bad),
        Message::LargeFileSearchSubmit {
            tab_id: bad,
            query: "q".into(),
        },
        Message::LargeFileSearchResults {
            tab_id: bad,
            generation: 1,
            result: Err("e".into()),
        },
        Message::LargeFileSearchProgress {
            tab_id: bad,
            generation: 1,
            completed: 1,
            total: 2,
        },
        Message::Profiled {
            tab_id: bad,
            generation: 1,
            result: Err("e".into()),
        },
        Message::LoadTimeout {
            tab_id: bad,
            generation: 1,
            stage: PreviewLoadStage::Parsing,
        },
        Message::WindowIndex {
            tab_id: bad,
            result: Err("e".into()),
        },
        Message::RecoveryWritten(bad),
        Message::RecoveryRead {
            tab_id: bad,
            generation: 1,
            restore: None,
        },
        Message::TabularLoaded {
            tab_id: bad,
            generation: 1,
            result: Err("e".into()),
        },
        Message::TabularSheetLoaded {
            tab_id: bad,
            sheet_index: 0,
            result: Err("e".into()),
        },
        Message::SelectTab(99),
        Message::CloseTab(99),
        Message::ToggleRenderMode(99),
        Message::FindOpen,
        Message::FindText("x".into()),
        Message::FindGo(true),
        Message::LargeFileSearchGo(true),
        Message::TabOverflowToggle { cursor: (1.0, 2.0) },
        Message::TabOverflowDismiss,
    ];
    for m in msgs {
        let _ = update(&mut st, m, &c);
    }
    assert_eq!(st.pane.tabs().len(), 1);
}

#[test]
fn closing_a_tab_pushes_context_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let a = file(dir.path(), "a.md", "a");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    open(&mut st, &c, &a);
    let fx = update(&mut st, Message::CloseTab(1), &c);
    assert_eq!(st.pane.tabs().len(), 1);
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::ContextChanged { immediate: true }))
    );
}

#[test]
fn project_style_panel_neither_persists_nor_pushes_context() {
    let dir = tempfile::tempdir().unwrap();
    let a = file(dir.path(), "a.md", "a");
    let caps = PreviewCapabilities::all();
    let mut c = ctx(&caps, None);
    c.behavior = PanelBehavior {
        persist_tabs: false,
        materialize_suspended: false,
    };
    let mut st = PreviewPanelState::default();
    let (_, _, fx) = open(&mut st, &c, &a);
    assert!(!fx.iter().any(|e| matches!(
        e,
        Effect::PersistTabs { .. } | Effect::ContextChanged { .. }
    )));
}

#[derive(Default)]
struct FakePersistence {
    state: Mutex<PreviewState>,
}

impl PreviewPersistence for FakePersistence {
    fn load(&self, _project_id: i64) -> PreviewState {
        self.state.lock().unwrap().clone()
    }
    fn save(&self, _project_id: i64, state: &PreviewState) -> std::io::Result<()> {
        *self.state.lock().unwrap() = state.clone();
        Ok(())
    }
    fn recovery_dir(&self) -> PathBuf {
        PathBuf::from("/nonexistent")
    }
}

#[test]
fn restore_tabs_rebuilds_shells_allows_files_and_materializes_the_active_one_once() {
    let dir = tempfile::tempdir().unwrap();
    let a = file(dir.path(), "a.md", "a");
    let b = file(dir.path(), "b.md", "b");
    let gone = dir.path().join("gone.md");
    let persistence = FakePersistence::default();
    persistence
        .save(
            7,
            &PreviewState {
                tabs: vec![
                    PersistedPreviewTab {
                        path: a.clone(),
                        ..Default::default()
                    },
                    PersistedPreviewTab {
                        path: gone,
                        ..Default::default()
                    },
                    PersistedPreviewTab {
                        path: b.clone(),
                        active: true,
                        ..Default::default()
                    },
                ],
                active_path: Some(b.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let fx = restore_tabs(&mut st, &persistence, &c, false);
    assert_eq!(st.pane.tabs().len(), 3, "占位 + 两个存在的文件");
    let allowed: Vec<&PathBuf> = fx
        .iter()
        .filter_map(|e| match e {
            Effect::AllowFile(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(allowed, vec![&a, &b]);
    let active = &st.pane.tabs()[st.pane.active_idx()];
    assert!(matches!(&active.kind, TabKind::File(p) if p == &b));
    assert!(!st.pane.is_suspended(active.id), "active 被物化");
    let other = st
        .pane
        .tabs()
        .iter()
        .find(|t| matches!(&t.kind, TabKind::File(p) if p == &a))
        .unwrap();
    assert!(st.pane.is_suspended(other.id), "其余保持壳");
}

#[test]
fn safe_startup_restores_shells_only() {
    let dir = tempfile::tempdir().unwrap();
    let a = file(dir.path(), "a.md", "a");
    let persistence = FakePersistence::default();
    persistence
        .save(
            7,
            &PreviewState {
                tabs: vec![PersistedPreviewTab {
                    path: a,
                    active: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .unwrap();
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let fx = restore_tabs(&mut st, &persistence, &c, true);
    assert!(
        !fx.iter()
            .any(|e| matches!(e, Effect::ScheduleLoadTimeout { .. }))
    );
    assert!(
        st.pane
            .tabs()
            .iter()
            .skip(1)
            .all(|t| st.pane.is_suspended(t.id))
    );
}

#[test]
fn persisted_snapshot_skips_blank_and_marks_the_active_file() {
    let dir = tempfile::tempdir().unwrap();
    let a = file(dir.path(), "a.md", "a");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    open(&mut st, &c, &a);
    let snap = st.pane.persisted_snapshot();
    assert_eq!(snap.tabs.len(), 1);
    assert!(snap.tabs[0].active);
    assert_eq!(snap.active_path.as_deref(), Some(a.as_path()));
}

fn run_and_collect(effect: Effect, n: usize) -> Vec<Message> {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let persistence: std::sync::Arc<dyn PreviewPersistence> =
        std::sync::Arc::new(FakePersistence::default());
    run_effect(effect, move |m| drop(tx.send(m)), rt.handle(), persistence);
    (0..n)
        .map(|_| {
            rx.recv_timeout(std::time::Duration::from_secs(5))
                .expect("效果应回投消息")
        })
        .collect()
}

#[test]
fn run_effect_probe_profile_replies_with_the_profile() {
    let dir = tempfile::tempdir().unwrap();
    let f = file(dir.path(), "a.rs", "fn main() {}\n");
    let got = run_and_collect(
        Effect::ProbeProfile {
            tab_id: 3,
            generation: 9,
            path: f,
        },
        1,
    );
    assert!(matches!(
        &got[0],
        Message::Profiled {
            tab_id: 3,
            generation: 9,
            result: Ok(_)
        }
    ));
}

#[test]
fn run_effect_probe_profile_reports_unreadable_files_as_errors() {
    let got = run_and_collect(
        Effect::ProbeProfile {
            tab_id: 1,
            generation: 1,
            path: PathBuf::from("/no/such/file"),
        },
        1,
    );
    assert!(matches!(&got[0], Message::Profiled { result: Err(_), .. }));
}

#[test]
fn run_effect_window_index_builds_for_a_real_file() {
    let dir = tempfile::tempdir().unwrap();
    let f = file(dir.path(), "a.log", "1\n2\n3\n");
    let got = run_and_collect(
        Effect::StartWindowIndex {
            tab_id: 2,
            path: f,
            cancel: Default::default(),
        },
        1,
    );
    assert!(matches!(
        &got[0],
        Message::WindowIndex {
            tab_id: 2,
            result: Ok(_)
        }
    ));
}

fn search_effect(f: PathBuf, cancel: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Effect {
    Effect::StartLargeFileSearch {
        tab_id: 1,
        generation: 4,
        path: f,
        query: "needle".into(),
        cancel,
    }
}

#[test]
fn run_effect_large_file_search_returns_results_after_optional_progress() {
    let dir = tempfile::tempdir().unwrap();
    let f = file(dir.path(), "a.log", "alpha\nneedle here\nomega\n");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let persistence: std::sync::Arc<dyn PreviewPersistence> =
        std::sync::Arc::new(FakePersistence::default());
    run_effect(
        search_effect(f, Default::default()),
        move |m| drop(tx.send(m)),
        rt.handle(),
        persistence,
    );
    loop {
        match rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("应有结果")
        {
            Message::LargeFileSearchProgress { .. } => continue,
            Message::LargeFileSearchResults {
                generation: 4,
                result: Ok(o),
                ..
            } => {
                assert_eq!(o.hits.len(), 1);
                assert_eq!(o.hits[0].line, 2);
                break;
            }
            other => panic!("意外消息: {other:?}"),
        }
    }
}

#[test]
fn run_effect_cancelled_large_file_search_never_reports_results() {
    let dir = tempfile::tempdir().unwrap();
    let f = file(dir.path(), "a.log", "needle\n");
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let persistence: std::sync::Arc<dyn PreviewPersistence> =
        std::sync::Arc::new(FakePersistence::default());
    run_effect(
        search_effect(f, cancel),
        move |m| drop(tx.send(m)),
        rt.handle(),
        persistence,
    );
    std::thread::sleep(std::time::Duration::from_millis(300));
    while let Ok(m) = rx.try_recv() {
        assert!(
            !matches!(m, Message::LargeFileSearchResults { .. }),
            "取消后不得回投结果: {m:?}"
        );
    }
}

#[test]
fn run_effect_notifications_are_noops() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let persistence: std::sync::Arc<dyn PreviewPersistence> =
        std::sync::Arc::new(FakePersistence::default());
    for e in [
        Effect::AllowFile(PathBuf::from("/x")),
        Effect::PathOpened(PathBuf::from("/x")),
        Effect::ContextChanged { immediate: true },
        Effect::TabDragging(true),
        Effect::TabContextMenu {
            path: PathBuf::from("/x"),
        },
    ] {
        run_effect(
            e,
            |_| panic!("通知类效果不该回投消息"),
            rt.handle(),
            persistence.clone(),
        );
    }
}

// —— P4:页面事件进库 ——

fn editor_binding(panel: ViewerPanel, tab_id: usize, path: &Path) -> EditorHostBinding {
    EditorHostBinding::new(7, panel, tab_id, path.to_path_buf())
}

fn editor_event(
    binding: &EditorHostBinding,
    revision: u64,
    payload: EditorEvent,
) -> WebviewEnvelope<EditorEvent> {
    WebviewEnvelope {
        protocol_version: 1,
        project_id: binding.project_id,
        panel: binding.panel_token().to_string(),
        tab_id: binding.tab_id,
        document_id: binding.document_id(),
        revision,
        request_id: None,
        payload,
    }
}

fn open_markdown(st: &mut PreviewPanelState, c: &UpdateCtx<'_>, path: &Path) -> (usize, u64) {
    let (id, generation, _) = open(st, c, path);
    let _ = update(
        st,
        Message::Profiled {
            tab_id: id,
            generation,
            result: Ok(profile(path)),
        },
        c,
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    (id, tab.load_state.generation)
}

#[test]
fn editor_ready_advances_to_reading_and_arms_the_watchdog() {
    let dir = tempfile::tempdir().unwrap();
    let md = file(dir.path(), "a.md", "# hi\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &md);
    let binding = editor_binding(ViewerPanel::Files, id, &md);
    let fx = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::Ready {
                    read_only: false,
                    language: "markdown".into(),
                },
            ),
        }),
        &c,
    );
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::ScheduleLoadTimeout {
            tab_id,
            stage: PreviewLoadStage::Reading,
            ..
        } if *tab_id == id
    )));
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::ContextChanged { .. }))
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert_eq!(tab.web_revision, generation);
}

#[test]
fn editor_document_loaded_finishes_the_load() {
    let dir = tempfile::tempdir().unwrap();
    let md = file(dir.path(), "a.md", "# hi\n");
    let caps = PreviewCapabilities::all();
    let mut c = ctx(&caps, None);
    c.failures_path = dir.path().join("preview_failures.json");
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &md);
    let binding = editor_binding(ViewerPanel::Files, id, &md);
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::Ready {
                    read_only: false,
                    language: "markdown".into(),
                },
            ),
        }),
        &c,
    );
    let fx = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::DocumentLoaded {
                    revision: generation,
                    bytes: 6,
                    error: None,
                },
            ),
        }),
        &c,
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(!tab.load_state.is_active(), "正文落地后结束加载");
    assert!(tab.web_error.is_none());
    assert!(!fx.iter().any(|e| matches!(
        e,
        Effect::ScheduleLoadTimeout {
            stage: PreviewLoadStage::Reading,
            ..
        }
    )));
}

#[test]
fn editor_save_requested_emits_save_file_and_save_finished_clears_dirty() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let mut c = ctx(&caps, None);
    c.failures_path = dir.path().join("preview_failures.json");
    c.recovery_dir = Some(dir.path());
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::Ready {
                    read_only: false,
                    language: "rust".into(),
                },
            ),
        }),
        &c,
    );
    let fx = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::DocumentChanged {
                    revision: generation,
                    length: 24,
                    changes: Vec::new(),
                },
            ),
        }),
        &c,
    );
    assert!(fx.is_empty(), "DocumentChanged 只标脏");
    assert!(st.pane.tabs().iter().find(|t| t.id == id).unwrap().dirty);

    let fx = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::SaveRequested {
                    revision: generation,
                    text: "fn main() { println!(); }\n".into(),
                },
            ),
        }),
        &c,
    );
    let saved = fx
        .iter()
        .find_map(|e| match e {
            Effect::SaveFile {
                path,
                text,
                revision,
                ..
            } => Some((path.clone(), text.clone(), *revision)),
            _ => None,
        })
        .expect("SaveRequested 应产出 SaveFile");
    assert_eq!(saved.0, rs);
    assert_eq!(saved.1, "fn main() { println!(); }\n");
    assert_eq!(saved.2, generation, "SaveFile 要带上发起时的 revision");

    let fx = update(
        &mut st,
        Message::SaveFinished {
            tab_id: id,
            revision: generation,
            result: Ok(crate::SaveOutcome::Committed),
        },
        &c,
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(!tab.dirty);
    assert!(!tab.recovery_written);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::ClearRecoverySnapshot { path, .. } if *path == rs
    )));
}

#[test]
fn editor_document_clean_clears_dirty_and_recovery_snapshot_unless_conflicted() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let mut c = ctx(&caps, None);
    c.failures_path = dir.path().join("preview_failures.json");
    c.recovery_dir = Some(dir.path());
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::Ready {
                    read_only: false,
                    language: "rust".into(),
                },
            ),
        }),
        &c,
    );
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::DocumentChanged {
                    revision: generation,
                    length: 24,
                    changes: Vec::new(),
                },
            ),
        }),
        &c,
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(tab.dirty);

    let fx = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::DocumentClean {
                    revision: generation,
                },
            ),
        }),
        &c,
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(!tab.dirty, "改回原样应清掉未保存标记");
    assert!(!tab.recovery_written);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::ClearRecoverySnapshot { path, .. } if *path == rs
    )));

    // 磁盘冲突态下不能因内容改回而自动清脏。
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::DocumentChanged {
                    revision: generation,
                    length: 24,
                    changes: Vec::new(),
                },
            ),
        }),
        &c,
    );
    st.pane
        .tabs_mut()
        .iter_mut()
        .find(|t| t.id == id)
        .unwrap()
        .mark_disk_conflict();
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::DocumentClean {
                    revision: generation,
                },
            ),
        }),
        &c,
    );
    assert!(
        st.pane.tabs().iter().find(|t| t.id == id).unwrap().dirty,
        "冲突态仍应保持脏标"
    );
}

#[test]
fn save_finished_durability_unknown_marks_saved_with_warning() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let _ = update(
        &mut st,
        Message::SaveFinished {
            tab_id: id,
            revision: generation,
            result: Ok(crate::SaveOutcome::CommittedDurabilityUnknown(
                "fsync failed".into(),
            )),
        },
        &c,
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(!tab.dirty, "内容已提交,应清脏标");
    assert!(
        tab.web_error.is_some(),
        "持久性未确认必须给用户提示,不能静默当普通成功"
    );
}

#[test]
fn save_finished_then_close_reports_the_real_index_and_resets_tab_first() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::Ready {
                    read_only: false,
                    language: "rust".into(),
                },
            ),
        }),
        &c,
    );
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::DocumentChanged {
                    revision: generation,
                    length: 24,
                    changes: Vec::new(),
                },
            ),
        }),
        &c,
    );
    let idx = st.pane.tabs().iter().position(|t| t.id == id).unwrap();
    let _ = update(&mut st, Message::CloseTab(idx), &c);
    let _ = update(&mut st, Message::CloseSave(id), &c);
    assert!(st.pane.has_pending_close(id));
    let fx = update(
        &mut st,
        Message::SaveFinished {
            tab_id: id,
            revision: generation,
            result: Ok(crate::SaveOutcome::Committed),
        },
        &c,
    );
    assert!(st.pane.tabs().iter().all(|t| t.id != id), "保存回执后关掉");
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::PersistTabs { project_id: 7, .. })),
        "关页签后要持久化新状态"
    );
}

/// Markdown 源码模式走 editor host:脏时关闭要问,确认保存会下发
/// `SaveDocument`,等 host 回 `save_requested` 落盘并回执后才关页签。
#[test]
fn markdown_source_dirty_close_saves_through_the_editor_host_then_closes() {
    let dir = tempfile::tempdir().unwrap();
    let md = file(dir.path(), "edit.md", "# hi\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, _) = open_markdown(&mut st, &c, &md);
    let idx = st.pane.tabs().iter().position(|t| t.id == id).unwrap();
    let _ = update(&mut st, Message::ToggleRenderMode(idx), &c);
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(tab.uses_editor_host(), "Markdown 源码应由 editor host 承载");
    let revision = tab.web_revision;
    let binding = editor_binding(ViewerPanel::Files, id, &md);
    let webview_id = binding.webview_id();
    let _ = send_editor(
        &mut st,
        &c,
        &binding,
        revision,
        EditorEvent::Ready {
            read_only: false,
            language: "markdown".into(),
        },
    );
    let _ = send_editor(
        &mut st,
        &c,
        &binding,
        revision,
        EditorEvent::DocumentChanged {
            revision,
            length: 9,
            changes: Vec::new(),
        },
    );
    assert!(st.pane.tabs().iter().find(|t| t.id == id).unwrap().dirty);
    let idx = st.pane.tabs().iter().position(|t| t.id == id).unwrap();
    let _ = update(&mut st, Message::CloseTab(idx), &c);
    assert_eq!(
        st.pane.close_confirm_tab().map(|(tab, _)| tab),
        Some(id),
        "脏 Markdown 源码关闭前应弹确认"
    );
    let _ = update(&mut st, Message::CloseSave(id), &c);
    assert!(st.pane.has_pending_close(id), "确认保存后等写盘回执再关");
    let scripts = dispatched(&mut st, webview_id);
    assert!(
        scripts.iter().any(|s| s.contains("save_document")),
        "应通过 editor host 下发 SaveDocument: {scripts:?}"
    );
    let fx = send_editor(
        &mut st,
        &c,
        &binding,
        revision,
        EditorEvent::SaveRequested {
            revision,
            text: "# changed\n".into(),
        },
    );
    assert!(
        fx.iter().any(|e| matches!(
            e,
            Effect::SaveFile { path, text, .. } if path == &md && text == "# changed\n"
        )),
        "SaveRequested 应产出写盘效果"
    );
    let _ = update(
        &mut st,
        Message::SaveFinished {
            tab_id: id,
            revision,
            result: Ok(crate::SaveOutcome::Committed),
        },
        &c,
    );
    assert!(st.pane.tabs().iter().all(|t| t.id != id), "写盘成功并关闭");
}

/// 写盘在途期间用户又改了正文:旧写盘的回执不能清掉新的脏标,也不能清冲突
/// 基线(D-I1)。
#[test]
fn save_finished_with_a_stale_revision_keeps_the_tab_dirty() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let mut c = ctx(&caps, None);
    c.failures_path = dir.path().join("preview_failures.json");
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    let changed = |rev: u64| {
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                rev,
                EditorEvent::DocumentChanged {
                    revision: rev,
                    length: 24,
                    changes: Vec::new(),
                },
            ),
        })
    };
    let _ = update(&mut st, changed(generation), &c);
    // 写盘发起时 revision = generation;回执前又来了一次编辑。
    let _ = update(&mut st, changed(generation + 1), &c);
    let _ = update(
        &mut st,
        Message::SaveFinished {
            tab_id: id,
            revision: generation,
            result: Ok(crate::SaveOutcome::Committed),
        },
        &c,
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(tab.dirty, "旧写盘不能清掉写盘后才产生的编辑");

    // 回执的 revision 追平当前 → 正常清脏。
    let _ = update(
        &mut st,
        Message::SaveFinished {
            tab_id: id,
            revision: generation + 1,
            result: Ok(crate::SaveOutcome::Committed),
        },
        &c,
    );
    assert!(!st.pane.tabs().iter().find(|t| t.id == id).unwrap().dirty);
}

/// N2:revision 过期的回执**不能**清恢复快照——页签还脏,磁盘上的恢复文件是
/// 崩溃后唯一能找回这段时间编辑的东西。
#[test]
fn stale_save_receipt_keeps_the_recovery_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let mut c = ctx(&caps, None);
    c.recovery_dir = Some(dir.path());
    c.failures_path = dir.path().join("preview_failures.json");
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    let changed = |rev: u64| {
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                rev,
                EditorEvent::DocumentChanged {
                    revision: rev,
                    length: 24,
                    changes: Vec::new(),
                },
            ),
        })
    };
    let _ = update(&mut st, changed(generation), &c);
    // 写盘发起后又有编辑:回执的 revision 落后于当前正文。
    let _ = update(&mut st, changed(generation + 1), &c);
    let fx = update(
        &mut st,
        Message::SaveFinished {
            tab_id: id,
            revision: generation,
            result: Ok(crate::SaveOutcome::Committed),
        },
        &c,
    );
    assert!(
        !fx.iter()
            .any(|e| matches!(e, Effect::ClearRecoverySnapshot { .. })),
        "过期回执不能删恢复快照"
    );
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::PersistTabs { .. })),
        "过期回执不能把旧内容写进落盘快照"
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(tab.dirty, "页签仍是脏的");

    // 追平的回执才清快照。
    let fx = update(
        &mut st,
        Message::SaveFinished {
            tab_id: id,
            revision: generation + 1,
            result: Ok(crate::SaveOutcome::Committed),
        },
        &c,
    );
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::ClearRecoverySnapshot { .. })),
        "当前内容的回执应清掉恢复快照"
    );
}

/// N2:写盘期间又有编辑、且用户已点了关闭 —— 过期回执不能关页签(会丢掉新编辑)。
#[test]
fn stale_save_receipt_does_not_close_a_tab_with_newer_edits() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let mut c = ctx(&caps, None);
    c.failures_path = dir.path().join("preview_failures.json");
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    let event = |rev: u64, event: EditorEvent| {
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(&binding, rev, event),
        })
    };
    // 编辑器就绪 → 正文变更(脏)。
    let _ = update(
        &mut st,
        event(
            generation,
            EditorEvent::Ready {
                read_only: false,
                language: "rust".into(),
            },
        ),
        &c,
    );
    let _ = update(
        &mut st,
        event(
            generation,
            EditorEvent::DocumentChanged {
                revision: generation,
                length: 24,
                changes: Vec::new(),
            },
        ),
        &c,
    );
    assert!(st.pane.tabs().iter().find(|t| t.id == id).unwrap().dirty);

    // 用户点了关闭:脏 CodeMirror 页签应进 `pending_close`,不立刻消失。
    let idx = st.pane.tabs().iter().position(|t| t.id == id).unwrap();
    let _ = update(&mut st, Message::CloseTab(idx), &c);
    let _ = update(&mut st, Message::CloseSave(id), &c);
    assert!(st.pane.has_pending_close(id), "脏页签关闭应等保存");

    // 保存在途时又编辑了一次(envelope 与 payload 的 revision 必须一致,
    // `DocumentChanged` 才采纳——见 host_update 的 doc_revision == revision)。
    let _ = update(
        &mut st,
        event(
            generation + 1,
            EditorEvent::DocumentChanged {
                revision: generation + 1,
                length: 30,
                changes: Vec::new(),
            },
        ),
        &c,
    );
    assert_eq!(
        st.pane
            .tabs()
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .web_revision,
        generation + 1,
        "新编辑应推进 web_revision"
    );

    let _ = update(
        &mut st,
        Message::SaveFinished {
            tab_id: id,
            revision: generation,
            result: Ok(crate::SaveOutcome::Committed),
        },
        &c,
    );
    assert!(
        st.pane.tabs().iter().any(|t| t.id == id),
        "过期回执不能关掉带新编辑的页签"
    );
    assert!(
        st.pane.has_pending_close(id),
        "关闭意图保留,等下一次按新 revision 保存"
    );

    // 新的回执追平后正常关闭。
    let fx = update(
        &mut st,
        Message::SaveFinished {
            tab_id: id,
            revision: generation + 1,
            result: Ok(crate::SaveOutcome::Committed),
        },
        &c,
    );
    assert!(st.pane.tabs().iter().all(|t| t.id != id), "追平后关掉");
    assert!(fx.iter().any(|e| matches!(e, Effect::PersistTabs { .. })));
}

#[test]
fn editor_save_finished_error_sets_web_error() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let mut c = ctx(&caps, None);
    c.failures_path = dir.path().join("preview_failures.json");
    let mut st = PreviewPanelState::default();
    let (id, _) = open_markdown(&mut st, &c, &rs);
    let _ = update(
        &mut st,
        Message::SaveFinished {
            tab_id: id,
            revision: 0,
            result: Err("disk full".into()),
        },
        &c,
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(tab.web_error.as_deref().unwrap().contains("disk full"));
}

#[test]
fn editor_snapshot_writes_recovery_only_with_a_recovery_dir() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    let snapshot = |rev| {
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                rev,
                EditorEvent::Snapshot {
                    revision: rev,
                    text: "fn main() {}\n".into(),
                },
            ),
        })
    };
    let fx = update(&mut st, snapshot(generation), &c);
    assert!(
        !fx.iter()
            .any(|e| matches!(e, Effect::WriteRecoverySnapshot { .. })),
        "没有恢复目录的产品不落快照"
    );
    let mut c2 = ctx(&caps, None);
    c2.recovery_dir = Some(dir.path());
    let fx = update(&mut st, snapshot(generation + 1), &c2);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::WriteRecoverySnapshot { tab_id, .. } if *tab_id == id
    )));
}

#[test]
fn save_and_close_keeps_the_tab_when_the_tab_is_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::Ready {
                    read_only: false,
                    language: "rust".into(),
                },
            ),
        }),
        &c,
    );
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::DocumentChanged {
                    revision: generation,
                    length: 24,
                    changes: Vec::new(),
                },
            ),
        }),
        &c,
    );
    let tab = st.pane.tabs_mut().iter_mut().find(|t| t.id == id).unwrap();
    tab.backend = Some(PreviewBackend::Code(crate::CodeBackend {
        mode: crate::CodeMode::ReadOnly,
        language: "rust".into(),
    }));
    let idx = st.pane.tabs().iter().position(|t| t.id == id).unwrap();
    let _ = update(&mut st, Message::CloseTab(idx), &c);
    let _ = update(&mut st, Message::CloseSave(id), &c);
    assert!(st.pane.has_pending_close(id), "脏页签应进入保存后关闭");
    let fx = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::SaveRequested {
                    revision: generation,
                    text: "fn main() {}\n".into(),
                },
            ),
        }),
        &c,
    );
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::SaveFile { .. })),
        "只读不允许写盘"
    );
    assert!(
        st.pane.tabs().iter().any(|t| t.id == id && t.dirty),
        "没写盘就不能关,修改要留着"
    );
    assert!(!st.pane.has_pending_close(id));
}

#[test]
fn save_and_close_keeps_the_tab_when_there_is_a_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::Ready {
                    read_only: false,
                    language: "rust".into(),
                },
            ),
        }),
        &c,
    );
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::DocumentChanged {
                    revision: generation,
                    length: 24,
                    changes: Vec::new(),
                },
            ),
        }),
        &c,
    );
    let idx = st.pane.tabs().iter().position(|t| t.id == id).unwrap();
    let _ = update(&mut st, Message::CloseTab(idx), &c);
    let _ = update(&mut st, Message::CloseSave(id), &c);
    assert!(st.pane.has_pending_close(id));
    let tab = st.pane.tabs_mut().iter_mut().find(|t| t.id == id).unwrap();
    tab.conflict = Some(std::time::UNIX_EPOCH);
    let fx = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::SaveRequested {
                    revision: generation,
                    text: "fn main() {}\n".into(),
                },
            ),
        }),
        &c,
    );
    assert!(!fx.iter().any(|e| matches!(e, Effect::SaveFile { .. })));
    assert!(
        st.pane.tabs().iter().any(|t| t.id == id && t.dirty),
        "没写盘就不能关,修改要留着"
    );
    assert!(!st.pane.has_pending_close(id));
}

#[test]
fn save_and_close_keeps_the_tab_when_the_revision_is_stale() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::Ready {
                    read_only: false,
                    language: "rust".into(),
                },
            ),
        }),
        &c,
    );
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::DocumentChanged {
                    revision: generation,
                    length: 24,
                    changes: Vec::new(),
                },
            ),
        }),
        &c,
    );
    let idx = st.pane.tabs().iter().position(|t| t.id == id).unwrap();
    let _ = update(&mut st, Message::CloseTab(idx), &c);
    let _ = update(&mut st, Message::CloseSave(id), &c);
    assert!(st.pane.has_pending_close(id));
    let log = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::SaveRequested {
                    revision: generation + 1,
                    text: "stale".into(),
                },
            ),
        }),
        &c,
    );
    assert!(
        !log.iter().any(|e| matches!(e, Effect::SaveFile { .. })),
        "revision 不符不写盘"
    );
    assert!(
        st.pane.tabs().iter().any(|t| t.id == id && t.dirty),
        "没写盘就不能关,修改要留着"
    );
    assert!(!st.pane.has_pending_close(id));
}

#[test]
fn editor_context_menu_requested_emits_selection_context_menu() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    let fx = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::ContextMenuRequested {
                    x: 10.0,
                    y: 20.0,
                    range: TextRange {
                        start: TextPosition { line: 1, column: 1 },
                        end: TextPosition { line: 1, column: 3 },
                    },
                    selected_text: "fn".into(),
                },
            ),
        }),
        &c,
    );
    let effect = fx
        .iter()
        .find_map(|e| match e {
            Effect::SelectionContextMenu {
                tab_id,
                path,
                x,
                y,
                selected_text,
                ..
            } => Some((*tab_id, path.clone(), *x, *y, selected_text.clone())),
            _ => None,
        })
        .expect("ContextMenuRequested 应产出 SelectionContextMenu");
    assert_eq!(effect, (id, rs, 10.0, 20.0, "fn".to_string()));
}

#[test]
fn editor_failed_bumps_the_failure_counter() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let mut c = ctx(&caps, None);
    c.failures_path = dir.path().join("preview_failures.json");
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    for _ in 0..FAILURE_THRESHOLD {
        let _ = update(
            &mut st,
            Message::Host(HostEvent::Editor {
                binding: binding.clone(),
                envelope: editor_event(
                    &binding,
                    generation,
                    EditorEvent::Failed {
                        message: "boom".into(),
                        recoverable: true,
                    },
                ),
            }),
            &c,
        );
    }
    let raw = std::fs::read_to_string(&c.failures_path).unwrap();
    assert!(raw.contains("a.rs"), "失败计数按路径落盘: {raw}");
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    let error = tab.web_error.as_deref().unwrap();
    assert!(error.contains("boom"), "{error}");
    assert!(error.contains('3'), "达到阈值应附连续失败次数: {error}");
}

#[test]
fn editor_event_for_a_foreign_path_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let other = file(dir.path(), "b.rs", "fn other() {}\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, _generation) = open_markdown(&mut st, &c, &rs);
    let revision = st
        .pane
        .tabs()
        .iter()
        .find(|t| t.id == id)
        .unwrap()
        .load_state
        .generation;
    // binding 与事件的 envelope 一致(都是 b.rs),但与 tab 的 a.rs 不符。
    let binding = editor_binding(ViewerPanel::Files, id, &other);
    let fx = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                revision,
                EditorEvent::Ready {
                    read_only: false,
                    language: "rust".into(),
                },
            ),
        }),
        &c,
    );
    assert!(fx.is_empty(), "{fx:?}");
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(tab.load_state.is_active(), "路径失配的 ready 不得推进阶段");
}

/// D-I3:保存请求里的绑定路径与页签绑定路径不符时必须被拒绝——不产出 `SaveFile`,页签不变脏。
#[test]
fn save_is_rejected_when_the_event_path_differs_from_the_bound_path() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let other = file(dir.path(), "b.rs", "fn other() {}\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, Some(dir.path()));
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    // 事件自洽地指向 b.rs(binding 与 envelope 一致),但页签绑定的是 a.rs。
    let foreign = editor_binding(ViewerPanel::Files, id, &other);
    let fx = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: foreign.clone(),
            envelope: editor_event(
                &foreign,
                generation,
                EditorEvent::SaveRequested {
                    revision: generation,
                    text: "fn evil() {}\n".into(),
                },
            ),
        }),
        &c,
    );
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::SaveFile { .. })),
        "路径不符的保存不得落盘: {fx:?}"
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(!tab.dirty, "被拒绝的保存不得改动页签");
    assert_eq!(std::fs::read_to_string(&rs).unwrap(), "fn main() {}\n");
}

/// D-I3:已关闭页签的 host 事件是空操作,不能复活页签或产生效果。
#[test]
fn host_event_for_a_closed_tab_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    let idx = st.pane.tabs().iter().position(|t| t.id == id).unwrap();
    let _ = update(&mut st, Message::CloseTab(idx), &c);
    assert!(st.pane.tabs().iter().all(|t| t.id != id));
    let before_len = st.pane.tabs().len();
    for payload in [
        EditorEvent::Ready {
            read_only: false,
            language: "rust".into(),
        },
        EditorEvent::DocumentChanged {
            revision: generation,
            length: 12,
            changes: Vec::new(),
        },
        EditorEvent::SaveRequested {
            revision: generation,
            text: "fn main() {}\n".into(),
        },
    ] {
        let fx = update(
            &mut st,
            Message::Host(HostEvent::Editor {
                binding: binding.clone(),
                envelope: editor_event(&binding, generation, payload),
            }),
            &c,
        );
        assert!(fx.is_empty(), "已关闭页签的事件不得产生效果: {fx:?}");
        assert_eq!(st.pane.tabs().len(), before_len, "不得复活页签");
    }
}

/// D-I3:比页签当前 revision 更旧的 host 事件被丢弃——旧 replay 不能把
/// `web_revision` 推回去,也不能触发保存。
#[test]
fn host_event_from_a_stale_generation_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    // 先把页签推进到一个更新的 revision。
    let newer = generation + 5;
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                newer,
                EditorEvent::DocumentChanged {
                    revision: newer,
                    length: 20,
                    changes: Vec::new(),
                },
            ),
        }),
        &c,
    );
    assert_eq!(
        st.pane
            .tabs()
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .web_revision,
        newer
    );

    // 一个更旧 generation 的事件。
    let fx = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::SaveRequested {
                    revision: generation,
                    text: "old".into(),
                },
            ),
        }),
        &c,
    );
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::SaveFile { .. })),
        "过期 generation 不得触发写盘: {fx:?}"
    );
    assert_eq!(
        st.pane
            .tabs()
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .web_revision,
        newer,
        "过期事件不得把 web_revision 推回去"
    );
}

/// D-I3:保存路径必须落在项目根内。根外的文件即使能打开,也不能从这里写回。
#[test]
fn save_is_rejected_outside_the_project_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let inside_file = file(dir.path(), "proj/in.rs", "fn main() {}\n");
    let outside_file = file(dir.path(), "outside/out.rs", "fn other() {}\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, Some(&root));
    let mut st = PreviewPanelState::default();

    // 根内:正常写盘。
    let (id, generation) = open_markdown(&mut st, &c, &inside_file);
    let binding = editor_binding(ViewerPanel::Files, id, &inside_file);
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::Ready {
                    read_only: false,
                    language: "rust".into(),
                },
            ),
        }),
        &c,
    );
    let fx = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::SaveRequested {
                    revision: generation,
                    text: "fn main() { changed(); }\n".into(),
                },
            ),
        }),
        &c,
    );
    assert!(
        fx.iter().any(|e| matches!(e, Effect::SaveFile { .. })),
        "根内文件应允许保存: {fx:?}"
    );

    // 根外:拒绝,报错不给 SaveFile。
    let (out_id, out_gen) = open_markdown(&mut st, &c, &outside_file);
    let out_binding = editor_binding(ViewerPanel::Files, out_id, &outside_file);
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: out_binding.clone(),
            envelope: editor_event(
                &out_binding,
                out_gen,
                EditorEvent::Ready {
                    read_only: false,
                    language: "rust".into(),
                },
            ),
        }),
        &c,
    );
    let fx = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: out_binding.clone(),
            envelope: editor_event(
                &out_binding,
                out_gen,
                EditorEvent::SaveRequested {
                    revision: out_gen,
                    text: "evil".into(),
                },
            ),
        }),
        &c,
    );
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::SaveFile { .. })),
        "根外文件不得写盘: {fx:?}"
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == out_id).unwrap();
    assert!(
        tab.web_error.as_deref().is_some_and(|e| !e.is_empty()),
        "根外保存要给出可见错误"
    );
    assert_eq!(
        std::fs::read_to_string(&outside_file).unwrap(),
        "fn other() {}\n",
        "磁盘内容不得被改写"
    );
}

/// D-I3:保存正文超过单条消息上限时直接拒绝,不写盘、不改页签内容。
#[test]
fn oversized_text_change_is_rejected_without_changing_the_tab() {
    let dir = tempfile::tempdir().unwrap();
    let rs = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, Some(dir.path()));
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::Ready {
                    read_only: false,
                    language: "rust".into(),
                },
            ),
        }),
        &c,
    );
    let before = st
        .pane
        .tabs()
        .iter()
        .find(|t| t.id == id)
        .unwrap()
        .web_revision;
    let huge = "a".repeat(webview_protocol::MAX_MESSAGE_BYTES + 1);
    let fx = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                generation,
                EditorEvent::SaveRequested {
                    revision: generation,
                    text: huge,
                },
            ),
        }),
        &c,
    );
    assert!(
        !fx.iter().any(|e| matches!(e, Effect::SaveFile { .. })),
        "超大正文不得写盘: {fx:?}"
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(
        tab.web_error.as_deref().is_some_and(|e| !e.is_empty()),
        "超大正文要给出可见错误"
    );
    assert_eq!(tab.web_revision, before, "页签 revision 不得被超大正文推进");
    assert_eq!(
        std::fs::read_to_string(&rs).unwrap(),
        "fn main() {}\n",
        "磁盘内容不得被改写"
    );
}

#[test]
fn take_host_scripts_skips_unpooled_webviews_and_encodes_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let md = file(dir.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities {
        rendered: false,
        ..PreviewCapabilities::all()
    };
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, _) = open_markdown(&mut st, &c, &md);
    st.pane
        .queue_editor_command(id, EditorCommand::RevealPosition { line: 1, column: 1 });
    mark_document_ready(&mut st, id, true);
    if let Some(tab) = st.pane.tabs_mut().iter_mut().find(|t| t.id == id) {
        tab.doc_mtime = disk_mtime(&md);
    }
    let webview_id = EditorHostBinding::new(7, ViewerPanel::Files, id, md.clone()).webview_id();

    let scripts =
        st.pane
            .take_host_scripts(&std::collections::HashSet::new(), 7, ViewerPanel::Files);
    assert!(scripts.is_empty(), "未进池的命令必须留队");
    let scripts = st.pane.take_host_scripts(
        &std::collections::HashSet::from([webview_id]),
        7,
        ViewerPanel::Files,
    );
    assert_eq!(scripts.len(), 1, "{scripts:?}");
    assert_eq!(scripts[0].0, webview_id);
    assert!(scripts[0].1.contains("__dozer.dispatch"));
    assert!(scripts[0].1.contains("reveal_position"));
}

/// 一个已进池、可直接取脚本的 Code 页签;返回 `(页签 id, webview id)`。
fn pooled_code_tab(
    st: &mut PreviewPanelState,
    c: &UpdateCtx<'_>,
    dir: &std::path::Path,
) -> (usize, usize) {
    let path = file(dir, "a.rs", "fn main() {}\n");
    let (id, _) = open_markdown(st, c, &path);
    let webview_id = EditorHostBinding::new(7, ViewerPanel::Files, id, path.clone()).webview_id();
    // 这些用例关心的是导航/命令队列;把页面当成"刚载入磁盘内容"的状态,
    // 免得派发导航前的过期检查先插一条 reload。
    if let Some(tab) = st.pane.tabs_mut().iter_mut().find(|t| t.id == id) {
        tab.doc_mtime = disk_mtime(&path);
    }
    (id, webview_id)
}

fn dispatched(st: &mut PreviewPanelState, webview_id: usize) -> Vec<String> {
    st.pane
        .take_host_scripts(
            &std::collections::HashSet::from([webview_id]),
            7,
            ViewerPanel::Files,
        )
        .into_iter()
        .map(|(_, script)| script)
        .collect()
}

fn mark_document_ready(st: &mut PreviewPanelState, id: usize, ready: bool) {
    st.pane
        .tabs_mut()
        .iter_mut()
        .find(|t| t.id == id)
        .unwrap()
        .editor_doc_ready = ready;
}

/// 页面还在启动时下发的脚本会被静默丢掉(切项目会重建整个 webview 池),所以
/// 导航命令要等页面报告正文已装入。
#[test]
fn navigation_waits_until_the_page_has_its_document() {
    let dir = tempfile::tempdir().unwrap();
    let caps = PreviewCapabilities {
        rendered: false,
        ..PreviewCapabilities::all()
    };
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, webview_id) = pooled_code_tab(&mut st, &c, dir.path());
    st.pane
        .queue_editor_command(id, EditorCommand::RevealPosition { line: 1, column: 1 });

    assert!(dispatched(&mut st, webview_id).is_empty(), "正文未装入");
    // 非导航命令不受影响。
    st.pane.queue_editor_command(id, EditorCommand::Focus);
    assert_eq!(dispatched(&mut st, webview_id).len(), 1);

    mark_document_ready(&mut st, id, true);
    let scripts = dispatched(&mut st, webview_id);
    assert_eq!(scripts.len(), 1, "{scripts:?}");
    assert!(scripts[0].contains("reveal_position"));
}

#[test]
fn a_destroyed_page_holds_navigation_again() {
    let dir = tempfile::tempdir().unwrap();
    let caps = PreviewCapabilities {
        rendered: false,
        ..PreviewCapabilities::all()
    };
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, webview_id) = pooled_code_tab(&mut st, &c, dir.path());
    mark_document_ready(&mut st, id, true);
    st.pane
        .tabs_mut()
        .iter_mut()
        .find(|t| t.id == id)
        .unwrap()
        .web_revision = 9;

    st.pane.forget_editor_hosts(
        &std::collections::HashSet::from([webview_id]),
        7,
        ViewerPanel::Files,
    );
    st.pane
        .queue_editor_command(id, EditorCommand::RevealPosition { line: 1, column: 1 });
    assert!(dispatched(&mut st, webview_id).is_empty());
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert_eq!(
        tab.web_revision, 0,
        "新页面的 revision 从头开始,旧镜像会让它的事件被当成过期丢掉"
    );
}

/// 装入正文时一并排出的视图恢复不得盖掉导航。重读磁盘不扣住后续导航:页面端
/// 目前不回应 `reload_document`,等它回报就会永远扣住。
#[test]
fn navigation_waits_for_the_reload() {
    let dir = tempfile::tempdir().unwrap();
    let caps = PreviewCapabilities {
        rendered: false,
        ..PreviewCapabilities::all()
    };
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, webview_id) = pooled_code_tab(&mut st, &c, dir.path());
    mark_document_ready(&mut st, id, true);

    st.pane.queue_editor_command(id, EditorCommand::Focus);
    st.pane
        .queue_editor_command(id, EditorCommand::RevealPosition { line: 1, column: 1 });
    let scripts = dispatched(&mut st, webview_id);
    assert!(scripts[0].contains("focus"), "{scripts:?}");
    assert!(scripts[1].contains("reveal_position"), "{scripts:?}");

    // 重读会整体替换正文:下发后先扣住导航,等 `document_loaded` 才放行。
    st.pane
        .queue_editor_command(id, EditorCommand::ReloadDocument);
    let scripts = dispatched(&mut st, webview_id);
    assert_eq!(scripts.len(), 1, "{scripts:?}");
    assert!(scripts[0].contains("reload_document"));
    st.pane
        .queue_editor_command(id, EditorCommand::RevealPosition { line: 1, column: 1 });
    assert!(
        dispatched(&mut st, webview_id).is_empty(),
        "重读期间导航必须扣住"
    );

    let path = dir.path().join("a.rs");
    let binding = EditorHostBinding::new(7, ViewerPanel::Files, id, path);
    let revision = st
        .pane
        .tabs()
        .iter()
        .find(|t| t.id == id)
        .unwrap()
        .web_revision;
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                revision,
                EditorEvent::DocumentLoaded {
                    revision,
                    bytes: 13,
                    error: None,
                },
            ),
        }),
        &c,
    );
    let scripts = dispatched(&mut st, webview_id);
    assert_eq!(scripts.len(), 1, "{scripts:?}");
    assert!(scripts[0].contains("reveal_position"));
}

#[test]
fn document_loaded_releases_held_navigation() {
    let dir = tempfile::tempdir().unwrap();
    let caps = PreviewCapabilities {
        rendered: false,
        ..PreviewCapabilities::all()
    };
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let (id, webview_id) = pooled_code_tab(&mut st, &c, dir.path());
    st.pane
        .queue_editor_command(id, EditorCommand::RevealPosition { line: 1, column: 1 });
    assert!(dispatched(&mut st, webview_id).is_empty());

    let path = dir.path().join("a.rs");
    let binding = EditorHostBinding::new(7, ViewerPanel::Files, id, path);
    let revision = st
        .pane
        .tabs()
        .iter()
        .find(|t| t.id == id)
        .unwrap()
        .web_revision;
    update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                revision,
                EditorEvent::DocumentLoaded {
                    revision,
                    bytes: 13,
                    error: None,
                },
            ),
        }),
        &c,
    );

    let scripts = dispatched(&mut st, webview_id);
    assert!(
        scripts.iter().any(|s| s.contains("reveal_position")),
        "{scripts:?}"
    );
}

/// D-I3:`path_within_root` fail-closed——目标尚不存在时 canonical 它的父目录;指向根外的符号链接目录、
/// 根本不存在的根、不存在的父目录一律拒绝。
#[test]
fn path_within_root_is_fail_closed() {
    use crate::host_update::path_within_root;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(root.join("ok.txt"), "x").unwrap();
    // 根内:已存在 / 尚不存在(父目录在根内)。
    assert!(path_within_root(&root, &root.join("ok.txt")));
    assert!(path_within_root(&root, &root.join("sub/new.txt")));
    // 词法 `..`。
    assert!(!path_within_root(
        &root,
        &root.join("sub/../../outside/x.txt")
    ));
    // 根内的符号链接指向根外:已存在的文件与尚不存在的新文件都要拒绝。
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        std::fs::write(outside.join("secret.txt"), "s").unwrap();
        assert!(!path_within_root(&root, &root.join("link/secret.txt")));
        assert!(!path_within_root(&root, &root.join("link/new.txt")));
    }
    // 父目录不存在 / 根不存在:拒绝,不凭词法放行。
    assert!(!path_within_root(&root, &root.join("missing_dir/new.txt")));
    assert!(!path_within_root(
        &dir.path().join("no_such_root"),
        &dir.path().join("no_such_root/a.txt")
    ));
    // 根外。
    assert!(!path_within_root(&root, &outside.join("secret.txt")));
}

// ---- 保存闸门:页面里这份正文对应的磁盘时间 ----

fn send_editor(
    st: &mut PreviewPanelState,
    c: &UpdateCtx<'_>,
    binding: &EditorHostBinding,
    revision: u64,
    payload: EditorEvent,
) -> Vec<Effect> {
    update(
        st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(binding, revision, payload),
        }),
        c,
    )
}

fn ready_code_tab(dir: &Path) -> (tempfile::TempDir, PreviewPanelState, PathBuf, usize, u64) {
    let holder = tempfile::tempdir().unwrap();
    let rs = file(holder.path(), "a.rs", "fn main() {}\n");
    let caps = PreviewCapabilities::all();
    let mut c = ctx(&caps, None);
    c.failures_path = dir.join("preview_failures.json");
    let mut st = PreviewPanelState::default();
    let (id, generation) = open_markdown(&mut st, &c, &rs);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    let _ = send_editor(
        &mut st,
        &c,
        &binding,
        generation,
        EditorEvent::Ready {
            read_only: false,
            language: "rust".into(),
        },
    );
    (holder, st, rs, id, generation)
}

/// 重写文件直到 mtime 真的变了(文件系统时间戳粒度因平台而异)。
fn rewrite_with_new_mtime(path: &Path, body: &str) -> std::time::SystemTime {
    let before = disk_mtime(path);
    for _ in 0..200 {
        std::fs::write(path, body).unwrap();
        let now = disk_mtime(path).unwrap();
        if Some(now) != before {
            return now;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("mtime did not change for {}", path.display());
}

fn has_save_file(fx: &[Effect]) -> bool {
    fx.iter().any(|e| matches!(e, Effect::SaveFile { .. }))
}

#[test]
fn saving_over_a_file_changed_since_it_was_loaded_is_a_conflict() {
    let holder = tempfile::tempdir().unwrap();
    let (_dir, mut st, rs, id, generation) = ready_code_tab(holder.path());
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    rewrite_with_new_mtime(&rs, "fn main() { changed(); }\n");
    let _ = send_editor(
        &mut st,
        &c,
        &binding,
        generation,
        EditorEvent::DocumentChanged {
            revision: generation,
            length: 28,
            changes: Vec::new(),
        },
    );
    let fx = send_editor(
        &mut st,
        &c,
        &binding,
        generation,
        EditorEvent::SaveRequested {
            revision: generation,
            text: "fn main() { println!(); }\n".into(),
        },
    );
    assert!(!has_save_file(&fx), "磁盘在页面载入后变了,不能落盘覆盖");
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(tab.conflict.is_some(), "应进入显式冲突态");
    assert!(tab.web_error.is_some());
}

#[test]
fn our_own_save_does_not_count_as_an_external_change() {
    let holder = tempfile::tempdir().unwrap();
    let (_dir, mut st, rs, id, generation) = ready_code_tab(holder.path());
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    let _ = send_editor(
        &mut st,
        &c,
        &binding,
        generation,
        EditorEvent::DocumentChanged {
            revision: generation,
            length: 24,
            changes: Vec::new(),
        },
    );
    let fx = send_editor(
        &mut st,
        &c,
        &binding,
        generation,
        EditorEvent::SaveRequested {
            revision: generation,
            text: "fn main() { println!(); }\n".into(),
        },
    );
    assert!(has_save_file(&fx));
    // 模拟写盘:磁盘确实变了,但这是我自己写的。
    std::fs::write(&rs, "fn main() { println!(); }\n").unwrap();
    let _ = update(
        &mut st,
        Message::SaveFinished {
            tab_id: id,
            revision: generation,
            result: Ok(crate::SaveOutcome::Committed),
        },
        &c,
    );
    let _ = send_editor(
        &mut st,
        &c,
        &binding,
        generation,
        EditorEvent::DocumentChanged {
            revision: generation,
            length: 28,
            changes: Vec::new(),
        },
    );
    let fx = send_editor(
        &mut st,
        &c,
        &binding,
        generation,
        EditorEvent::SaveRequested {
            revision: generation,
            text: "fn main() { println!(); } // again\n".into(),
        },
    );
    assert!(has_save_file(&fx), "自己的写盘不能被当成外部改动");
}

#[test]
fn keeping_my_changes_still_allows_the_save() {
    let holder = tempfile::tempdir().unwrap();
    let (_dir, mut st, rs, id, generation) = ready_code_tab(holder.path());
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let binding = editor_binding(ViewerPanel::Files, id, &rs);
    rewrite_with_new_mtime(&rs, "fn main() { changed(); }\n");
    let _ = send_editor(
        &mut st,
        &c,
        &binding,
        generation,
        EditorEvent::DocumentChanged {
            revision: generation,
            length: 24,
            changes: Vec::new(),
        },
    );
    let fx = send_editor(
        &mut st,
        &c,
        &binding,
        generation,
        EditorEvent::SaveRequested {
            revision: generation,
            text: "mine\n".into(),
        },
    );
    assert!(!has_save_file(&fx));
    let _ = update(&mut st, Message::ConflictKeep(id), &c);
    let fx = send_editor(
        &mut st,
        &c,
        &binding,
        generation,
        EditorEvent::SaveRequested {
            revision: generation,
            text: "mine\n".into(),
        },
    );
    assert!(has_save_file(&fx), "用户选择保留后应允许保存");
}

#[test]
fn a_destroyed_page_forgets_its_mtime() {
    let holder = tempfile::tempdir().unwrap();
    let (_dir, mut st, rs, id, _generation) = ready_code_tab(holder.path());
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(tab.doc_mtime.is_some(), "Ready 应记下磁盘时间");
    let webview_id = EditorHostBinding::new(7, ViewerPanel::Files, id, rs).webview_id();
    st.pane.forget_editor_hosts(
        &std::collections::HashSet::from([webview_id]),
        7,
        ViewerPanel::Files,
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(tab.doc_mtime.is_none(), "页面销毁后不能再拿旧磁盘时间比");
}

// ---- 只在过期时重读,导航等重读完成 ----

fn code_tab_for_reload(
    dir: &Path,
) -> (
    PreviewCapabilities,
    PreviewPanelState,
    usize,
    usize,
    PathBuf,
) {
    let caps = PreviewCapabilities {
        rendered: false,
        ..PreviewCapabilities::all()
    };
    let mut st = PreviewPanelState::default();
    let (id, webview_id) = {
        let c = ctx(&caps, None);
        pooled_code_tab(&mut st, &c, dir)
    };
    let path = dir.join("a.rs");
    (caps, st, id, webview_id, path)
}

#[test]
fn an_unchanged_file_is_not_reloaded() {
    let dir = tempfile::tempdir().unwrap();
    let (_caps, mut st, id, webview_id, path) = code_tab_for_reload(dir.path());
    mark_document_ready(&mut st, id, true);
    let tab = st.pane.tabs_mut().iter_mut().find(|t| t.id == id).unwrap();
    tab.web_selection = Some(crate::TextRange {
        start: crate::TextPosition { line: 1, column: 1 },
        end: crate::TextPosition { line: 1, column: 3 },
    });

    st.pane.reload_webviews_for(&[path], "en");
    assert!(
        dispatched(&mut st, webview_id).is_empty(),
        "磁盘没变就不重读"
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(tab.web_selection.is_some(), "选区要保住");
}

#[test]
fn a_changed_file_is_reloaded_once() {
    let dir = tempfile::tempdir().unwrap();
    let (_caps, mut st, id, webview_id, path) = code_tab_for_reload(dir.path());
    mark_document_ready(&mut st, id, true);
    rewrite_with_new_mtime(&path, "fn main() { changed(); }\n");

    // 两次监听事件(或监听 + 导航前检查)只下发一条重读。
    assert!(st.pane.request_reload_if_stale(id));
    st.pane.reload_webviews_for(&[path], "en");
    let scripts = dispatched(&mut st, webview_id);
    assert_eq!(scripts.len(), 1, "{scripts:?}");
    assert!(scripts[0].contains("reload_document"));
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(tab.reload_pending.is_some());
    assert!(!tab.editor_doc_ready);
}

#[test]
fn navigation_to_a_stale_page_reloads_first() {
    let dir = tempfile::tempdir().unwrap();
    let (caps, mut st, id, webview_id, path) = code_tab_for_reload(dir.path());
    let c = ctx(&caps, None);
    mark_document_ready(&mut st, id, true);
    // 不发监听事件,只改盘:导航前检查必须自己发现。
    let disk = rewrite_with_new_mtime(&path, "fn main() { changed(); }\n");
    st.pane
        .queue_editor_command(id, EditorCommand::RevealPosition { line: 1, column: 1 });
    let scripts = dispatched(&mut st, webview_id);
    assert_eq!(scripts.len(), 1, "{scripts:?}");
    assert!(scripts[0].contains("reload_document"), "{scripts:?}");
    assert!(!scripts[0].contains("reveal_position"));

    let binding = EditorHostBinding::new(7, ViewerPanel::Files, id, path);
    let revision = st
        .pane
        .tabs()
        .iter()
        .find(|t| t.id == id)
        .unwrap()
        .web_revision;
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                revision,
                EditorEvent::DocumentLoaded {
                    revision,
                    bytes: 26,
                    error: None,
                },
            ),
        }),
        &c,
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert_eq!(tab.doc_mtime, Some(disk), "重读成功后基线跟着走");
    assert!(tab.reload_pending.is_none());
    let scripts = dispatched(&mut st, webview_id);
    assert_eq!(scripts.len(), 1, "{scripts:?}");
    assert!(scripts[0].contains("reveal_position"));
}

#[test]
fn a_failed_reload_keeps_navigation_flowing_and_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let (caps, mut st, id, webview_id, path) = code_tab_for_reload(dir.path());
    let c = ctx(&caps, None);
    mark_document_ready(&mut st, id, true);
    rewrite_with_new_mtime(&path, "fn main() { changed(); }\n");
    st.pane
        .queue_editor_command(id, EditorCommand::RevealPosition { line: 1, column: 1 });
    let scripts = dispatched(&mut st, webview_id);
    assert_eq!(scripts.len(), 1, "{scripts:?}");
    assert!(scripts[0].contains("reload_document"));
    // 页面去取新内容之前文件被删了。
    std::fs::remove_file(&path).unwrap();

    let binding = EditorHostBinding::new(7, ViewerPanel::Files, id, path);
    let revision = st
        .pane
        .tabs()
        .iter()
        .find(|t| t.id == id)
        .unwrap()
        .web_revision;
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(
                &binding,
                revision,
                EditorEvent::DocumentLoaded {
                    revision,
                    bytes: 0,
                    error: Some("读取文件失败: 404".into()),
                },
            ),
        }),
        &c,
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(tab.web_error.is_some(), "失败要留提示");
    assert!(tab.editor_doc_ready, "失败也不能把导航永久扣住");
    let scripts = dispatched(&mut st, webview_id);
    assert_eq!(scripts.len(), 1, "{scripts:?}");
    assert!(scripts[0].contains("reveal_position"));
}

#[test]
fn a_refused_reload_becomes_a_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let (caps, mut st, id, webview_id, path) = code_tab_for_reload(dir.path());
    let c = ctx(&caps, None);
    mark_document_ready(&mut st, id, true);
    rewrite_with_new_mtime(&path, "fn main() { changed(); }\n");
    st.pane
        .queue_editor_command(id, EditorCommand::RevealPosition { line: 1, column: 1 });
    assert_eq!(dispatched(&mut st, webview_id).len(), 1);

    let binding = EditorHostBinding::new(7, ViewerPanel::Files, id, path);
    let revision = st
        .pane
        .tabs()
        .iter()
        .find(|t| t.id == id)
        .unwrap()
        .web_revision;
    let _ = update(
        &mut st,
        Message::Host(HostEvent::Editor {
            binding: binding.clone(),
            envelope: editor_event(&binding, revision, EditorEvent::ReloadRefused { revision }),
        }),
        &c,
    );
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(tab.dirty, "页面里有未保存改动");
    assert!(tab.conflict.is_some(), "拒绝重读要进冲突态");
    assert!(tab.web_error.is_some());
    assert!(tab.reload_pending.is_none());
    assert!(tab.editor_doc_ready);
}

#[test]
fn saving_does_not_raise_a_conflict_when_the_watcher_reports_it() {
    let dir = tempfile::tempdir().unwrap();
    let (caps, mut st, id, webview_id, path) = code_tab_for_reload(dir.path());
    let c = ctx(&caps, None);
    let binding = editor_binding(ViewerPanel::Files, id, &path);
    let revision = st
        .pane
        .tabs()
        .iter()
        .find(|t| t.id == id)
        .unwrap()
        .web_revision;
    let _ = send_editor(
        &mut st,
        &c,
        &binding,
        revision,
        EditorEvent::DocumentChanged {
            revision,
            length: 24,
            changes: Vec::new(),
        },
    );
    let fx = send_editor(
        &mut st,
        &c,
        &binding,
        revision,
        EditorEvent::SaveRequested {
            revision,
            text: "fn main() { println!(); }\n".into(),
        },
    );
    assert!(has_save_file(&fx));
    // 写盘成功后磁盘时间变了;用户紧接着又改了一笔(仍是脏的)。监听事件不能
    // 把这次自己的写盘当成外部改动。
    std::fs::write(&path, "fn main() { println!(); }\n").unwrap();
    let _ = update(
        &mut st,
        Message::SaveFinished {
            tab_id: id,
            revision,
            result: Ok(crate::SaveOutcome::Committed),
        },
        &c,
    );
    let _ = send_editor(
        &mut st,
        &c,
        &binding,
        revision,
        EditorEvent::DocumentChanged {
            revision,
            length: 30,
            changes: Vec::new(),
        },
    );
    st.pane.reload_webviews_for(&[path], "en");
    let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
    assert!(tab.dirty);
    assert!(tab.conflict.is_none(), "自己的写盘不是外部改动");
    // 只有写盘回执,没有重读 / 换页指令。
    let scripts = dispatched(&mut st, webview_id);
    assert_eq!(scripts.len(), 1, "{scripts:?}");
    assert!(scripts[0].contains("save_result"), "{scripts:?}");
}

/// 页面回报重读失败(文件还在,只是读不了)。
fn fail_reload(st: &mut PreviewPanelState, c: &UpdateCtx<'_>, id: usize, path: &Path) {
    let binding = EditorHostBinding::new(7, ViewerPanel::Files, id, path.to_path_buf());
    let revision = st
        .pane
        .tabs()
        .iter()
        .find(|t| t.id == id)
        .unwrap()
        .web_revision;
    send_editor(
        st,
        c,
        &binding,
        revision,
        EditorEvent::DocumentLoaded {
            revision,
            bytes: 0,
            error: Some("读取文件失败: 403".into()),
        },
    );
}

#[test]
fn a_reload_that_failed_is_not_retried_by_navigation() {
    let dir = tempfile::tempdir().unwrap();
    let (caps, mut st, id, webview_id, path) = code_tab_for_reload(dir.path());
    let c = ctx(&caps, None);
    mark_document_ready(&mut st, id, true);
    rewrite_with_new_mtime(&path, "fn main() { changed(); }\n");
    st.pane
        .queue_editor_command(id, EditorCommand::RevealPosition { line: 1, column: 1 });
    assert!(dispatched(&mut st, webview_id)[0].contains("reload_document"));
    fail_reload(&mut st, &c, id, &path);
    // 文件没再变:导航直接放出,不再发起重读。
    let scripts = dispatched(&mut st, webview_id);
    assert_eq!(scripts.len(), 1, "{scripts:?}");
    assert!(scripts[0].contains("reveal_position"));
    st.pane
        .queue_editor_command(id, EditorCommand::RevealPosition { line: 1, column: 1 });
    let scripts = dispatched(&mut st, webview_id);
    assert_eq!(scripts.len(), 1, "{scripts:?}");
    assert!(scripts[0].contains("reveal_position"));
}

#[test]
fn a_watcher_event_retries_a_failed_reload_once() {
    let dir = tempfile::tempdir().unwrap();
    let (caps, mut st, id, webview_id, path) = code_tab_for_reload(dir.path());
    let c = ctx(&caps, None);
    mark_document_ready(&mut st, id, true);
    rewrite_with_new_mtime(&path, "fn main() { changed(); }\n");
    let changed = [path.clone()];
    st.pane.reload_webviews_for(&changed, "en");
    assert_eq!(dispatched(&mut st, webview_id).len(), 1);
    fail_reload(&mut st, &c, id, &path);
    assert!(dispatched(&mut st, webview_id).is_empty());
    // 例如权限恢复:mtime 没变,但监听事件是一次明确的重试机会。
    st.pane.reload_webviews_for(&changed, "en");
    let scripts = dispatched(&mut st, webview_id);
    assert_eq!(scripts.len(), 1, "{scripts:?}");
    assert!(scripts[0].contains("reload_document"));
}

#[test]
fn a_failed_reload_raises_a_notice() {
    let dir = tempfile::tempdir().unwrap();
    let (caps, mut st, id, webview_id, path) = code_tab_for_reload(dir.path());
    let c = ctx(&caps, None);
    mark_document_ready(&mut st, id, true);
    rewrite_with_new_mtime(&path, "fn main() { changed(); }\n");
    st.pane
        .reload_webviews_for(std::slice::from_ref(&path), "en");
    dispatched(&mut st, webview_id);
    fail_reload(&mut st, &c, id, &path);
    let notices = st.pane.take_outbox();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(
        notices[0].text.key.as_deref(),
        Some("preview.reload_failed_notice")
    );
    assert_eq!(notices[0].text.args["name"], "a.rs");
}

#[test]
fn removing_the_open_file_raises_one_notice() {
    let dir = tempfile::tempdir().unwrap();
    let (_caps, mut st, id, _webview_id, path) = code_tab_for_reload(dir.path());
    mark_document_ready(&mut st, id, true);
    std::fs::remove_file(&path).unwrap();
    st.pane
        .reload_webviews_for(std::slice::from_ref(&path), "en");
    st.pane
        .reload_webviews_for(std::slice::from_ref(&path), "en");
    let notices = st.pane.take_outbox();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(
        notices[0].text.key.as_deref(),
        Some("preview.file_removed_notice")
    );
}

// —— 页签栏事件 ——

fn key(project: i64, tab: usize) -> TabKey {
    TabKey {
        project,
        panel: ViewerPanel::Files,
        tab,
    }
}

/// 一个 Blank 加 `names` 个文件页签,返回状态与文件页签 id。
fn state_with_files(
    c: &UpdateCtx<'_>,
    dir: &Path,
    names: &[&str],
) -> (PreviewPanelState, Vec<usize>) {
    let mut st = PreviewPanelState::default();
    let ids = names
        .iter()
        .map(|name| open(&mut st, c, &file(dir, name, "x")).0)
        .collect();
    (st, ids)
}

fn tab_ids(st: &PreviewPanelState) -> Vec<usize> {
    st.pane.tabs().iter().map(|t| t.id).collect()
}

fn send(st: &mut PreviewPanelState, c: &UpdateCtx<'_>, event: TabBarEvent<TabKey>) -> Vec<Effect> {
    update(st, Message::TabBar(event), c)
}

#[test]
fn tab_bar_close_for_another_project_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let (mut st, ids) = state_with_files(&c, dir.path(), &["a.md"]);
    let before = tab_ids(&st);
    let fx = send(&mut st, &c, TabBarEvent::Close(key(8, ids[0])));
    assert_eq!(tab_ids(&st), before);
    assert!(fx.is_empty());
}

#[test]
fn tab_bar_event_for_a_gone_tab_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let (mut st, _) = state_with_files(&c, dir.path(), &["a.md", "b.md"]);
    let (before, active) = (tab_ids(&st), st.pane.active_idx());
    for event in [
        TabBarEvent::Select(key(7, 999)),
        TabBarEvent::Close(key(7, 999)),
        TabBarEvent::Move {
            id: key(7, 999),
            to: 1,
        },
    ] {
        assert!(send(&mut st, &c, event).is_empty());
    }
    assert_eq!(tab_ids(&st), before);
    assert_eq!(st.pane.active_idx(), active);
}

#[test]
fn tab_bar_select_and_close_resolve_the_tab_by_id() {
    let dir = tempfile::tempdir().unwrap();
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let (mut st, ids) = state_with_files(&c, dir.path(), &["a.md", "b.md"]);
    send(&mut st, &c, TabBarEvent::Select(key(7, ids[0])));
    assert_eq!(st.pane.active_idx(), 1);
    send(&mut st, &c, TabBarEvent::Close(key(7, ids[1])));
    assert!(!tab_ids(&st).contains(&ids[1]));
}

#[test]
fn tab_bar_close_on_the_lone_blank_tab_only_selects_it() {
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    let blank = st.pane.tabs()[0].id;
    send(&mut st, &c, TabBarEvent::Close(key(7, blank)));
    assert_eq!(tab_ids(&st), vec![blank]);
}

#[test]
fn tab_bar_move_reorders_and_drag_end_persists_once() {
    let dir = tempfile::tempdir().unwrap();
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let (mut st, ids) = state_with_files(&c, dir.path(), &["a.md", "b.md", "c.md"]);
    let blank = st.pane.tabs()[0].id;
    let fx = send(
        &mut st,
        &c,
        TabBarEvent::Move {
            id: key(7, ids[2]),
            to: 2,
        },
    );
    assert_eq!(tab_ids(&st), vec![blank, ids[0], ids[2], ids[1]]);
    // 拖动途中不写盘:异步写盘落地顺序不定,可能存下中间顺序。
    assert!(!fx.iter().any(|e| matches!(e, Effect::PersistTabs { .. })));
    let fx = send(&mut st, &c, TabBarEvent::DragEnd);
    assert!(fx.iter().any(|e| matches!(e, Effect::PersistTabs { .. })));
    assert!(fx.iter().any(|e| matches!(e, Effect::TabDragging(false))));
}

#[test]
fn tab_bar_context_menu_skips_the_blank_tab() {
    let dir = tempfile::tempdir().unwrap();
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let (mut st, ids) = state_with_files(&c, dir.path(), &["a.md"]);
    let blank = st.pane.tabs()[0].id;
    assert!(send(&mut st, &c, TabBarEvent::ContextMenu(key(7, blank))).is_empty());
    let fx = send(&mut st, &c, TabBarEvent::ContextMenu(key(7, ids[0])));
    assert!(matches!(
        fx.as_slice(),
        [Effect::TabContextMenu { path }] if path.ends_with("a.md")
    ));
}

#[test]
fn tab_bar_drag_events_become_effects() {
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    let mut st = PreviewPanelState::default();
    for (event, on) in [
        (TabBarEvent::DragStart, true),
        (TabBarEvent::DragEnd, false),
    ] {
        let fx = send(&mut st, &c, event);
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::TabDragging(v) if *v == on))
        );
    }
}

/// 有未保存修改时切换查看模式会撤掉编辑器网页、丢失正文:必须拒绝切换并提示
/// (Markdown 源码、JSON 文本、CSV 原文三条切换路径)。
#[test]
fn switching_view_mode_with_unsaved_changes_is_refused_with_a_notice() {
    let dir = tempfile::tempdir().unwrap();
    let caps = PreviewCapabilities::all();
    let c = ctx(&caps, None);
    type Toggle = fn(usize, usize) -> Message;
    let cases: [(&str, &str, Toggle); 3] = [
        ("a.md", "# hi\n", |_, idx| Message::ToggleRenderMode(idx)),
        ("a.json", "{\"a\":1}\n", |id, _| Message::JsonModeToggle(id)),
        ("a.csv", "a,b\n1,2\n", |id, _| {
            Message::TabularTextModeToggle(id)
        }),
    ];
    for (name, content, toggle) in cases {
        let path = file(dir.path(), name, content);
        let mut st = PreviewPanelState::default();
        let id = st.pane.open_path(path.clone());
        let idx = st.pane.tabs().iter().position(|t| t.id == id).unwrap();
        // 进到 editor host 模式后弄脏。
        let _ = update(&mut st, toggle(id, idx), &c);
        let tab = st.pane.tabs_mut().iter_mut().find(|t| t.id == id).unwrap();
        assert!(tab.uses_editor_host(), "{name}: 应进入 editor host 模式");
        tab.dirty = true;
        let _ = st.pane.take_outbox();

        let _ = update(&mut st, toggle(id, idx), &c);

        let tab = st.pane.tabs().iter().find(|t| t.id == id).unwrap();
        assert!(tab.uses_editor_host(), "{name}: 脏页签不得切走");
        assert!(tab.dirty, "{name}: 脏标保留");
        assert_eq!(st.pane.take_outbox().len(), 1, "{name}: 应提示先保存");
    }
}
