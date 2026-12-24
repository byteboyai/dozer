//! Project 面板的 update 消息分发 + scaffold 运行/repair/名称提交的异步 spawn。
//!
//! 逐字搬自 Dozer `extensions/project/update.rs`,只换三处归属:
//! - 请求身份与激活上下文来自 `dozer-panel-host`(`RequestTrackers` / `ActivationCtx`);
//! - 提示发件箱是 `dozer-panel-host` 的中性 `NoticeOutbox`;
//! - 转录服务入参是 `Option<Arc<dyn TranscriptService>>`——产品没有转录能力
//!   (Digger)时跳过补录/总结批次/转录删除,其余步骤照常。

use dozer_model::{ReviewAction, ReviewState};
use dozer_panel_host::ActivationCtx;
use dozer_panel_host::RequestTokenWrapExt;
use dozer_services::{
    MemoryService, ProjectService, ServiceErrorKind, Services, TranscriptService,
};
use std::sync::Arc;

use super::*;

/// 处理全部消息——本模块不触碰终端会话域,没有需要内核拦截、`update` 里
/// `unreachable!` 的消息(不像 Files);改名需要 daemon 往返,走
/// `handle`/`emit`。
#[allow(clippy::too_many_arguments)] // 面板状态 + 消息 + 项目 id/名字/路径 + 服务 + 运行时 + emit,异质参数。
pub fn update(
    ws_state: &mut WorkspaceState,
    msg: Message,
    project_id: i64,
    current_name: &str,
    repo_path: &std::path::Path,
    services: &Services,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    let mut msg = msg;
    while let Message::AsyncResult(token, inner) = msg {
        if token.scope() != &dozer_panel_host::scope_of(Some(project_id))
            || !ws_state.requests.accepts(&token)
        {
            return;
        }
        msg = *inner;
    }
    ws_state.supports_import = services.memory.supports_import();
    ws_state.supports_rules = services.memory.supports_rules();
    match msg {
        Message::AsyncResult(..) => unreachable!("nested async result"),
        Message::Noop => {}
        Message::ToolbarHover(..) => {
            unreachable!("由内核拦截处理,见 project::Message::ToolbarHover 文档")
        }
        Message::GitRefreshed(_, branch, dirty, remote_url) => {
            apply_git_snapshot(
                ws_state,
                crate::state::GitSnapshot {
                    branch,
                    dirty,
                    remote_urls: remote_url,
                },
            );
        }
        // Git 快照回得快,刷新按钮等占用空间算完(或失败)才放开。
        Message::SnapshotApplied(_, snapshot) => apply_git_snapshot(ws_state, snapshot),
        Message::DiskUsageLoaded(_, bytes) => {
            ws_state.disk_usage_bytes = Some(bytes);
            ws_state.refresh_pending = false;
        }
        Message::RefreshProjectInfo => {
            if ws_state.refresh_pending {
                return;
            }
            ws_state.refresh_pending = true;
            ws_state.error = None;
            let repo = repo_path.to_path_buf();
            let disk_repo = repo.clone();
            let emit = shared(emit);
            let disk_emit = emit.clone();
            handle.spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    if !disk_repo.exists() {
                        return Err("project directory does not exist".to_string());
                    }
                    Ok(disk::dir_size_excluding(
                        &disk_repo,
                        &disk::DISK_USAGE_EXCLUDE,
                    ))
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
                match res {
                    Ok(bytes) => disk_emit(Message::DiskUsageLoaded(project_id, bytes)),
                    Err(error) => disk_emit(Message::RefreshFailed(project_id, error)),
                }
            });
            handle.spawn(async move {
                let snapshot = tokio::task::spawn_blocking(move || panel_git_snapshot(&repo))
                    .await
                    .unwrap_or_default();
                emit(Message::SnapshotApplied(project_id, snapshot));
            });
        }
        Message::RefreshFailed(_, error) => {
            ws_state.refresh_pending = false;
            ws_state.outbox.push(
                dozer_panel_host::NoticeLevel::Error,
                i18n::keyed_args(
                    "error.refresh_failed",
                    "Failed to refresh project info: {error}",
                    &[("error", &error)],
                ),
            );
        }
        Message::NameEditStart => {
            ws_state.name_editing = Some(current_name.to_string());
            ws_state.name_edit_focus_pending = true;
        }
        Message::NameEditInput(s) => {
            if let Some(buf) = &mut ws_state.name_editing {
                *buf = s;
            }
        }
        Message::NameEditSubmit => {
            submit_name_edit(
                ws_state,
                project_id,
                current_name,
                services.project.clone(),
                handle,
                emit,
            );
        }
        Message::NameRenamed(_, result) => match result {
            Ok(_) => {
                ws_state.name_editing = None;
                ws_state.error = None;
            }
            Err(e) => {
                ws_state.error = Some(if let Some(raw) = e {
                    i18n::keyed_args(
                        "error.rename_failed",
                        "Rename failed: {error}",
                        &[("error", &raw)],
                    )
                } else {
                    i18n::keyed("error.project_not_found", "Project not found")
                });
                // 保留编辑态原始输入,允许重试。
            }
        },
        Message::DescriptionEditStart => {
            let initial = ws_state.description.clone().unwrap_or_default();
            ws_state.description_editing =
                Some(iced_widget::text_editor::Content::with_text(&initial));
        }
        Message::TextInputMenuOpen(_) => {
            unreachable!("由内核拦截处理,见 project::Message::TextInputMenuOpen 文档")
        }
        Message::DescriptionEditAction(action) => {
            if let Some(content) = &mut ws_state.description_editing {
                content.perform(action);
            }
        }
        Message::DescriptionEditSubmit => {
            let Some(content) = ws_state.description_editing.take() else {
                return;
            };
            let text = content.text().trim().to_string();
            match meta::write_description(repo_path, &text) {
                Ok(()) => {
                    ws_state.description = if text.is_empty() { None } else { Some(text) };
                    ws_state.error = None;
                }
                Err(e) => {
                    ws_state.error = Some(i18n::keyed_args(
                        "error.save_failed",
                        "Save failed: {error}",
                        &[("error", &e.to_string())],
                    ));
                    ws_state.description_editing = Some(content); // 保留编辑态允许重试
                }
            }
        }
        Message::LinkAdd { target, path, kind } => {
            let already_present = ws_state.links.list(target).iter().any(|e| e.path == path);
            if !already_present {
                ws_state
                    .links
                    .list_mut(target)
                    .push(links::LinkEntry { path, kind });
                match links::save(repo_path, &ws_state.links) {
                    Ok(()) => ws_state.error = None,
                    Err(e) => {
                        ws_state.links.list_mut(target).pop();
                        ws_state.error = Some(i18n::keyed_args(
                            "error.save_failed",
                            "Save failed: {error}",
                            &[("error", &e.to_string())],
                        ));
                    }
                }
            }
        }
        Message::LinkRemove { target, index } => {
            let list = ws_state.links.list_mut(target);
            if index >= list.len() {
                return;
            }
            let removed = list.remove(index);
            // 记进 dismissed:否则文件还在磁盘上的话,"修复项目"的
            // `merge_rediscovered` 下次会把这条自动发现的记录重新加回来,
            // 删除操作就形同虚设(见 `links::LinksState.dismissed` 文档)。
            ws_state.links.dismissed.push(removed.path.clone());
            if let Err(e) = links::save(repo_path, &ws_state.links) {
                ws_state.links.dismissed.pop();
                ws_state.links.list_mut(target).insert(index, removed);
                ws_state.error = Some(i18n::keyed_args(
                    "error.save_failed",
                    "Save failed: {error}",
                    &[("error", &e.to_string())],
                ));
            } else {
                ws_state.error = None;
            }
        }
        Message::LinkDirToggle { path, .. } => {
            ws_state.selected_link = Some(path.clone());
            if ws_state.expanded_link_dirs.remove(&path).is_none() {
                let rows = links::read_dir_row(&path);
                ws_state.expanded_link_dirs.insert(path, rows);
            }
        }
        Message::LinkSelect { path, .. } => {
            ws_state.selected_link = Some(path);
        }
        Message::OpenLink(_) => {
            unreachable!("由内核拦截处理,见 files::Message::OpenFile 文档")
        }
        Message::Pick(_) => {
            unreachable!("由内核拦截处理,见 files::Message::OpenFile 文档")
        }
        Message::LinkContextMenu { .. } => {
            unreachable!("由内核拦截处理,见 files::Message::ContextMenuOpen 文档")
        }
        Message::RepairProject => {
            // 已有未结束的修复运行时只重新打开弹窗,不重复提交。
            if ws_state
                .scaffold_run
                .as_ref()
                .is_some_and(|run| !run.all_done())
            {
                ws_state.scaffold_popup_open = true;
                return;
            }
            ws_state.scaffold_run = Some(ScaffoldRunState::pending(true));
            ws_state.scaffold_popup_open = true;
            spawn_scaffold_preview(
                project_id,
                repo_path.to_path_buf(),
                services.transcript.clone(),
                handle,
                emit,
            );
        }
        Message::ScaffoldPreviewed(_, result) => {
            let Some(run) = ws_state.scaffold_run.as_mut() else {
                return;
            };
            if run.started {
                return;
            }
            run.preview = match result {
                Ok(preview) => ScaffoldPreviewState::Loaded(preview),
                Err(error) => ScaffoldPreviewState::Failed(i18n::keyed_args(
                    "error.summary_preview_failed",
                    "Failed to count summaries: {error}",
                    &[("error", &error)],
                )),
            };
        }
        Message::ScaffoldPreviewRetry => {
            let Some(run) = ws_state.scaffold_run.as_mut() else {
                return;
            };
            if run.started {
                return;
            }
            run.preview = ScaffoldPreviewState::Loading;
            spawn_scaffold_preview(
                project_id,
                repo_path.to_path_buf(),
                services.transcript.clone(),
                handle,
                emit,
            );
        }
        Message::ScaffoldStart => {
            let emit = shared(emit);
            let Some(run) = ws_state.scaffold_run.as_ref() else {
                return;
            };
            if run.started {
                return;
            }
            let Some(preview) = (match &run.preview {
                ScaffoldPreviewState::Loaded(preview) => Some(preview),
                _ => None,
            }) else {
                return;
            };
            // 已有进行中的补总结批次时,其他修复步骤照常执行,只跳过补总结
            // (避免重复提交批次;进行中的批次继续由后台进度条跟踪/取消)。
            let active_batch = preview.active_batch.clone();
            let skip_summary = active_batch.is_some();
            if let Some(run) = ws_state.scaffold_run.as_mut() {
                run.started = true;
                run.skip_summary = skip_summary;
            }
            spawn_repair_run(
                repo_path.to_path_buf(),
                project_id,
                Some(services.transcript.clone()),
                skip_summary,
                handle,
                emit.clone(),
            );
            if let Some(batch) = active_batch {
                claim_background_batch(ws_state, project_id, batch, services, handle, emit);
            }
        }
        Message::DeleteProjectRequest => {
            ws_state.delete_pending = Some(delete::DeleteScope::DozerOnly);
        }
        Message::DeleteProjectScopeSelect(scope) => {
            ws_state.delete_pending = Some(scope);
        }
        Message::DeleteProjectCancel => {
            ws_state.delete_pending = None;
        }
        Message::DeleteProjectConfirm => {
            unreachable!("由内核拦截处理,见 App::project_delete_confirm 文档")
        }
        Message::ScaffoldDone => {}
        Message::ScaffoldStepStarted(_, idx) => {
            if let Some(run) = &mut ws_state.scaffold_run
                && let Some((_, state)) = run.steps.get_mut(idx)
            {
                *state = ScaffoldStepState::Running;
            }
        }
        Message::ScaffoldStepFinished(_, idx, result) => {
            if let Some(run) = &mut ws_state.scaffold_run
                && let Some((_, state)) = run.steps.get_mut(idx)
            {
                *state = ScaffoldStepState::Done(result);
            }
        }
        Message::TranscriptBackfillStarted(_) => {
            if let Some(run) = &mut ws_state.scaffold_run {
                let last = run.steps.len() - 1;
                if let Some((_, state)) = run.steps.get_mut(last) {
                    *state = ScaffoldStepState::Running;
                }
            }
        }
        Message::TranscriptBackfillFinished(_, result) => {
            if let Some(run) = &mut ws_state.scaffold_run {
                let last = run.steps.len() - 1;
                if let Some((_, state)) = run.steps.get_mut(last) {
                    *state = ScaffoldStepState::Done(result);
                }
            }
        }
        Message::SummaryBatchStarted(_, batch_id, total) => {
            if let Some(run) = &mut ws_state.scaffold_run {
                run.batch_id = Some(batch_id);
                if !matches!(
                    run.backfill,
                    BackfillStepState::Done(_)
                        | BackfillStepState::Skipped
                        | BackfillStepState::Failed(_)
                ) {
                    run.backfill = BackfillStepState::Running(BackfillProgress {
                        total,
                        ..Default::default()
                    });
                }
            }
        }
        Message::SummaryBackfillFailed(_, error) => {
            if let Some(run) = &mut ws_state.scaffold_run {
                run.backfill = BackfillStepState::Failed(error);
                run.cancel_pending = false;
            }
        }
        Message::SummaryBackfillSkipped(_) => {
            if let Some(run) = &mut ws_state.scaffold_run {
                run.backfill = BackfillStepState::Skipped;
                run.cancel_pending = false;
            }
        }
        Message::SummaryBackfillProgress(
            _,
            completed,
            total,
            succeeded,
            failed,
            skipped,
            cancelled,
        ) => {
            if let Some(run) = &mut ws_state.scaffold_run {
                let progress = BackfillProgress {
                    completed,
                    total,
                    succeeded,
                    failed,
                    skipped,
                    cancelled,
                };
                run.backfill = if completed >= total {
                    run.cancel_pending = false;
                    BackfillStepState::Done(progress)
                } else {
                    BackfillStepState::Running(progress)
                };
            }
        }
        Message::SummaryBackfillCancel => {
            // 跳过了补总结的修复不跟踪批次,取消走后台批次那一条。
            let run = ws_state
                .scaffold_run
                .as_ref()
                .filter(|run| !(run.skip_summary && ws_state.background_batch.is_some()));
            let batch_id = if let Some(run) = run {
                if run.cancel_pending {
                    return;
                }
                let id = run.batch_id.or_else(|| match &run.preview {
                    ScaffoldPreviewState::Loaded(preview) => {
                        preview.active_batch.as_ref().map(|b| b.batch_id)
                    }
                    _ => None,
                });
                let Some(id) = id else {
                    return;
                };
                if let Some(run) = ws_state.scaffold_run.as_mut() {
                    run.cancel_pending = true;
                }
                id
            } else if let Some(bg) = &ws_state.background_batch {
                if bg.cancel_pending {
                    return;
                }
                let id = bg.batch_id;
                if let Some(bg) = ws_state.background_batch.as_mut() {
                    bg.cancel_pending = true;
                }
                id
            } else {
                return;
            };
            let emit = ws_state
                .requests
                .scope(Some(project_id))
                .wrap(emit, Message::AsyncResult);
            let transcript = services.transcript.clone();
            handle.spawn(async move {
                let res = transcript
                    .cancel_summary_batch(batch_id)
                    .await
                    .map_err(|e| e.message);
                emit(Message::SummaryBackfillCancelDone(project_id, res));
            });
        }
        Message::BackgroundBatchFound(_, batch) => {
            claim_background_batch(ws_state, project_id, batch, services, handle, emit);
        }
        Message::BackgroundBatchProgress(_, batch) => {
            let Some(bg) = ws_state.background_batch.as_mut() else {
                return;
            };
            if bg.batch_id != batch.batch_id {
                return;
            }
            let progress = backfill_progress(&batch);
            bg.backfill = if batch.queued == 0 && batch.running == 0 {
                bg.cancel_pending = false;
                BackfillStepState::Done(progress)
            } else {
                BackfillStepState::Running(progress)
            };
        }
        Message::BackgroundBatchFailed(_, error) => {
            if let Some(bg) = ws_state.background_batch.as_mut() {
                bg.backfill = BackfillStepState::Failed(error);
                bg.cancel_pending = false;
            }
        }
        Message::SummaryBackfillCancelDone(_, result) => {
            let external_batch = ws_state
                .scaffold_run
                .as_ref()
                .is_some_and(|run| run.batch_id.is_none() && !run.started);
            if let Some(run) = ws_state.scaffold_run.as_mut() {
                run.cancel_pending = false;
            }
            if let Some(bg) = ws_state.background_batch.as_mut() {
                bg.cancel_pending = false;
            }
            match result {
                Ok(()) => {
                    if external_batch {
                        if let Some(run) = ws_state.scaffold_run.as_mut() {
                            run.preview = ScaffoldPreviewState::Loading;
                        }
                        spawn_scaffold_preview(
                            project_id,
                            repo_path.to_path_buf(),
                            services.transcript.clone(),
                            handle,
                            emit,
                        );
                    }
                }
                Err(error) => {
                    ws_state.outbox.push(
                        dozer_panel_host::NoticeLevel::Error,
                        i18n::keyed_args(
                            "error.summary_cancel_failed",
                            "Failed to cancel summary batch: {error}",
                            &[("error", &error)],
                        ),
                    );
                }
            }
        }
        Message::ScaffoldPopupClose => {
            ws_state.scaffold_popup_open = false;
            let clear = ws_state
                .scaffold_run
                .as_ref()
                .is_some_and(|run| !run.started || run.all_done());
            if clear {
                ws_state.scaffold_run = None;
            }
            if ws_state.background_batch.as_ref().is_some_and(|bg| {
                matches!(
                    bg.backfill,
                    BackfillStepState::Done(_)
                        | BackfillStepState::Skipped
                        | BackfillStepState::Failed(_)
                )
            }) {
                ws_state.background_batch = None;
            }
        }
        Message::MemoriesLoaded(memories) => {
            // 只保留仍在当前页签 / 分类里、且内容没变过的勾选:看不见或变过的
            // 条目不能被批量操作波及。
            let toggled = &ws_state.memory_toggled;
            let category = ws_state.memory_category;
            ws_state.memory_checked.retain(|id, seen_ms| {
                memories.iter().any(|m| {
                    m.id == *id
                        && m.updated_ms == *seen_ms
                        && memory_shown(toggled, m)
                        && category.matches(&m.kind)
                        && m.review_state != ReviewState::Rule
                })
            });
            ws_state.memories = memories;
        }
        Message::MemoryCreateStart => {
            ws_state.memory_create_draft = Some(MemoryDraft::default());
        }
        Message::MemoryCreateStartWithKind(kind) => {
            ws_state.memory_create_draft = Some(MemoryDraft {
                kind,
                ..MemoryDraft::default()
            });
        }
        Message::MemoryContextMenu { .. } => {
            unreachable!("由内核拦截处理,见 project::Message::MemoryContextMenu 文档")
        }
        Message::MemoryCreateCancel => {
            ws_state.memory_create_draft = None;
        }
        Message::MemoryCreateTitleInput(v) => {
            if let Some(d) = &mut ws_state.memory_create_draft {
                d.title = v;
            }
        }
        Message::MemoryCreateKindInput(v) => {
            if let Some(d) = &mut ws_state.memory_create_draft {
                d.kind = v;
            }
        }
        Message::MemoryCreateDescriptionInput(v) => {
            if let Some(d) = &mut ws_state.memory_create_draft {
                d.description = v;
            }
        }
        Message::MemoryCreateBodyInput(v) => {
            if let Some(d) = &mut ws_state.memory_create_draft {
                d.body = iced_widget::text_editor::Content::with_text(&v);
            }
        }
        Message::MemoryCreateBodyAction(action) => {
            if let Some(d) = &mut ws_state.memory_create_draft {
                d.body.perform(action);
            }
        }
        Message::MemoryCreateSubmit => {
            ws_state.requests.invalidate("memories");
            let emit = ws_state
                .requests
                .scope(Some(project_id))
                .wrap(emit, Message::AsyncResult);
            let Some(draft) = ws_state.memory_create_draft.take() else {
                return;
            };
            let memory = services.memory.clone();
            handle.spawn(async move {
                let write = draft.clone().into_write();
                let res = memory.write_memory(project_id, write).await;
                emit(match res {
                    Ok(detail) => Message::MemoryCreated(detail),
                    Err(e) => Message::MemoryCreateFailed(draft, e.message),
                });
            });
        }
        Message::MemoryCreateFailed(draft, e) => {
            ws_state.error = Some(save_failed(&e));
            // 没有另开一张新表单,才把草稿放回去。
            ws_state.memory_create_draft.get_or_insert(draft);
            refresh_lists(ws_state, project_id, services, handle, emit);
        }
        Message::MemoryCreated(detail) => {
            ws_state.error = None;
            // 刚建的条目要看得见:展开它所在的两层文件夹。
            let state = MemoryStateFolder::of(detail.review_state);
            for folder in [
                MemoryFolder::State(state),
                MemoryFolder::Kind(state, detail.kind.clone()),
            ] {
                if !folder_open(&ws_state.memory_toggled, &folder)
                    && !ws_state.memory_toggled.remove(&folder)
                {
                    ws_state.memory_toggled.insert(folder);
                }
            }
            reload_memories(ws_state, project_id, services, handle, emit);
        }
        Message::MemoryEditFailed(draft, e) => {
            ws_state.error = Some(save_failed(&e));
            // 还停在这一条、也没重新开始编辑,才把草稿放回去。
            let same_entry = ws_state
                .memory_detail
                .as_ref()
                .is_some_and(|d| d.title == draft.title);
            if same_entry && ws_state.memory_edit_draft.is_none() {
                ws_state.memory_edit_draft = Some(draft);
            }
            reload_memories(ws_state, project_id, services, handle, emit);
        }
        Message::MemoryMutated(res) => {
            let emit = shared(emit);
            if let Err(e) = res {
                ws_state.error = Some(save_failed(&e));
            } else {
                ws_state.error = None;
            }
            refresh_lists(ws_state, project_id, services, handle, emit);
        }
        Message::MemoriesLoadFailed(kind, message) => {
            if kind == ServiceErrorKind::Unavailable {
                crate::log::debug("记忆列表读取失败(dozerd 不可用)", &message);
            } else {
                ws_state.outbox.push_keyed_cooldown(
                    dozer_panel_host::NoticeLevel::Error,
                    i18n::keyed_args(
                        "error.memory_load_failed",
                        "Failed to load memories: {error}",
                        &[("error", &message)],
                    ),
                    "project-memories-load",
                    std::time::Instant::now(),
                );
            }
        }
        Message::MemoryTabSelect(active) => ws_state.memory_tab_active = active,
        Message::MemoryTabBar(event) => match event {
            byteui::interaction::tab_bar::TabBarEvent::Select(id) => {
                switch_memory_tab(ws_state, id, project_id, services, handle, emit);
            }
            byteui::interaction::tab_bar::TabBarEvent::Close(id) => {
                request_close_memory_tab(ws_state, id, project_id, services, handle, emit);
            }
            byteui::interaction::tab_bar::TabBarEvent::Move { id, to } => {
                move_memory_tab(ws_state, id, to);
            }
            byteui::interaction::tab_bar::TabBarEvent::ContextMenu(_) => {}
            byteui::interaction::tab_bar::TabBarEvent::DragStart
            | byteui::interaction::tab_bar::TabBarEvent::DragEnd => {}
        },
        Message::MemoryTabClose(id) => {
            request_close_memory_tab(ws_state, id, project_id, services, handle, emit);
        }
        Message::MemoryTabCloseConfirm => {
            if let Some(id) = ws_state.memory_close_confirm.take() {
                close_memory_tab(ws_state, id, project_id, services, handle, emit);
            }
        }
        Message::MemoryTabCloseCancel => ws_state.memory_close_confirm = None,
        Message::MemoryLinkIgnored => {}
        Message::MemoryDetailOpen(id) => {
            open_memory(ws_state, id, project_id, services, handle, emit);
        }
        Message::MemoryDetailLoaded(detail) => {
            ws_state.memory_markdown = MemoryMarkdown::of(&detail);
            ws_state.memory_detail = Some(detail);
            ws_state.memory_loading = false;
            ws_state.sync_active_memory_tab_meta();
        }
        Message::MemoryDetailLoadFailed(e) => {
            ws_state.memory_loading = false;
            ws_state.sync_active_memory_tab_meta();
            ws_state.error = Some(i18n::keyed_args(
                "error.memory_read_failed",
                "Failed to read memory: {error}",
                &[("error", &e)],
            ));
        }
        Message::MemoryDetailClose => {
            if let Some(tab_id) = ws_state.active_memory_tab {
                request_close_memory_tab(ws_state, tab_id, project_id, services, handle, emit);
            } else {
                ws_state.leave_detail();
            }
        }
        Message::MemoryEditStart => {
            // 编辑中再点"编辑"不重填,免得冲掉没存的草稿。
            if let Some(detail) = &ws_state.memory_detail
                && ws_state.memory_edit_draft.is_none()
            {
                ws_state.memory_edit_draft = Some(MemoryDraft {
                    title: detail.title.clone(),
                    kind: detail.kind.clone(),
                    description: detail.description.clone(),
                    body: iced_widget::text_editor::Content::with_text(&detail.body),
                    expected_ms: Some(detail.version_ms()),
                });
            }
        }
        Message::MemoryEditCancel => {
            ws_state.memory_edit_draft = None;
        }
        Message::MemoryEditOverwrite => {
            if let (Some(draft), Some(detail)) =
                (&mut ws_state.memory_edit_draft, &ws_state.memory_detail)
            {
                draft.expected_ms = Some(detail.version_ms());
                update(
                    ws_state,
                    Message::MemoryEditSubmit,
                    project_id,
                    current_name,
                    repo_path,
                    services,
                    handle,
                    emit,
                );
            }
        }
        Message::MemoryEditKindInput(v) => {
            if let Some(d) = &mut ws_state.memory_edit_draft {
                d.kind = v;
            }
        }
        Message::MemoryEditDescriptionInput(v) => {
            if let Some(d) = &mut ws_state.memory_edit_draft {
                d.description = v;
            }
        }
        Message::MemoryEditBodyInput(v) => {
            if let Some(d) = &mut ws_state.memory_edit_draft {
                d.body = iced_widget::text_editor::Content::with_text(&v);
            }
        }
        Message::MemoryEditBodyAction(action) => {
            if let Some(d) = &mut ws_state.memory_edit_draft {
                d.body.perform(action);
            }
        }
        Message::MemoryEditSubmit => {
            ws_state.requests.invalidate("memories");
            let emit = ws_state
                .requests
                .scope(Some(project_id))
                .wrap(emit, Message::AsyncResult);
            let Some(draft) = ws_state.memory_edit_draft.take() else {
                return;
            };
            let detail_emit = ws_state
                .requests
                .begin(Some(project_id), "detail")
                .wrap(emit.clone(), Message::AsyncResult);
            let memory = services.memory.clone();
            handle.spawn(async move {
                match memory
                    .write_memory(project_id, draft.clone().into_write())
                    .await
                {
                    Ok(detail) => {
                        // 编辑成功后重拉详情(带历史),覆盖 `MemoryMutated`
                        // 只刷新列表的局限——否则详情面板会停在编辑前的内容,
                        // 必须退回列表再点进去才看得到新值。
                        let fresh = memory.get_memory(project_id, detail.id).await;
                        detail_emit(memory_detail_message(fresh));
                        emit(Message::MemoryMutated(Ok(())));
                    }
                    Err(e) => emit(Message::MemoryEditFailed(draft, e.message)),
                }
            });
        }
        Message::MemoryDeleteRequest(id) => {
            ws_state.memory_delete_pending = Some(id);
        }
        Message::MemoryDeleteCancel => {
            ws_state.memory_delete_pending = None;
        }
        Message::MemoryCategoryFilterSelect(category) => {
            ws_state.memory_category = category;
            ws_state.memory_checked.clear();
        }
        Message::MemoryFolderToggle(folder) => {
            let rules = folder == MemoryFolder::State(MemoryStateFolder::Rules);
            if !ws_state.memory_toggled.remove(&folder) {
                ws_state.memory_toggled.insert(folder.clone());
            }
            // 收起后看不见的条目不能被批量操作波及。
            let toggled = &ws_state.memory_toggled;
            let memories = &ws_state.memories;
            let category = ws_state.memory_category;
            ws_state.memory_checked.retain(|id, _| {
                memories
                    .iter()
                    .any(|m| m.id == *id && memory_shown(toggled, m) && category.matches(&m.kind))
            });
            if rules && folder_open(&ws_state.memory_toggled, &folder) {
                request_rules_refresh(
                    &ws_state.requests,
                    project_id,
                    &services.memory,
                    handle,
                    emit,
                );
            }
        }
        Message::MemoryToggleChecked(id) => {
            if ws_state.memory_checked.remove(&id).is_none()
                // 规则条目不参与批量:驳回 / 过时会改仓库里的规则文件,只能在详情页做。
                && let Some(m) = ws_state
                    .memories
                    .iter()
                    .find(|m| m.id == id && m.review_state != ReviewState::Rule)
            {
                ws_state.memory_checked.insert(id, m.updated_ms);
            }
        }
        Message::MemoryBatch(action) => {
            if !matches!(
                action,
                ReviewAction::Confirm | ReviewAction::Reject | ReviewAction::MarkObsolete
            ) {
                return;
            }
            let mut checked: Vec<(i64, u64)> = ws_state
                .memory_checked
                .iter()
                .map(|(id, ms)| (*id, *ms))
                .collect();
            checked.sort_unstable();
            if checked.is_empty() {
                return;
            }
            let emit = ws_state
                .requests
                .scope(Some(project_id))
                .wrap(emit, Message::AsyncResult);
            let memory = services.memory.clone();
            handle.spawn(async move {
                let mut done = 0usize;
                let mut first_error = None;
                // 版本用勾选时的那一份,不重读:期间被改过(或带着没看过的
                // 修订)的条目由存储层拒绝。
                for (id, expected_ms) in checked {
                    match memory
                        .review_memory(project_id, id, action, expected_ms)
                        .await
                    {
                        Ok(_) => done += 1,
                        Err(e) => {
                            first_error.get_or_insert(e.message);
                        }
                    }
                }
                emit(Message::MemoryBatchDone(done, first_error));
            });
        }
        Message::MemoryBatchDone(done, error) => {
            ws_state.memory_checked.clear();
            if let Some(error) = error {
                ws_state.error = Some(i18n::keyed_args(
                    "error.memory_review_failed",
                    "Failed to review memory: {error}",
                    &[("error", &format!("{error} (succeeded: {done})"))],
                ));
            } else {
                ws_state.error = None;
            }
            reload_memories(ws_state, project_id, services, handle, emit);
        }
        Message::Rule(msg) => {
            rules::update(ws_state, msg, project_id, services, handle, emit);
            ws_state.sync_active_memory_tab_meta();
        }
        Message::MemoryReview(id, action) => {
            // 版本必须是人眼前这一份的:此处不重读,过期由存储层拒绝。
            let Some(detail) = ws_state.memory_detail.as_ref().filter(|d| d.id == id) else {
                return;
            };
            let expected_ms = match action {
                ReviewAction::AcceptRevision | ReviewAction::DiscardRevision => {
                    match &detail.revision {
                        Some(revision) => revision.ms,
                        None => return,
                    }
                }
                ReviewAction::Confirm => detail.updated_ms,
                // 顺带丢掉修订,修订也得是眼前这一份。
                ReviewAction::Reject | ReviewAction::MarkObsolete => detail.version_ms(),
            };
            ws_state.memory_advance = next_memory(
                &ws_state.memories,
                id,
                matches!(
                    action,
                    ReviewAction::AcceptRevision | ReviewAction::DiscardRevision
                ),
            );
            let emit = ws_state
                .requests
                .scope(Some(project_id))
                .wrap(emit, Message::AsyncResult);
            let memory = services.memory.clone();
            handle.spawn(async move {
                let res = memory
                    .review_memory(project_id, id, action, expected_ms)
                    .await
                    .map_err(|e| e.message);
                emit(Message::MemoryReviewed(res));
            });
        }
        Message::MemoryDeleted(id, res) => {
            let emit = shared(emit);
            let tab = ws_state
                .memory_tabs
                .iter()
                .find(|t| t.memory_id == id)
                .map(|t| t.id);
            // 删除时已清掉当前详情;详情还空着说明用户仍停在这条上。
            let still_here = ws_state.active_memory_tab == tab && ws_state.memory_detail.is_none();
            match res {
                Ok(()) => {
                    ws_state.error = None;
                    let next = if still_here {
                        ws_state.memory_advance.take()
                    } else {
                        None
                    };
                    if let Some(next) = next {
                        advance_to(ws_state, next, project_id, services, handle, emit.clone());
                    } else if let Some(tab_id) = tab {
                        close_memory_tab(
                            ws_state,
                            tab_id,
                            project_id,
                            services,
                            handle,
                            emit.clone(),
                        );
                    }
                }
                Err(e) => {
                    ws_state.error = Some(save_failed(&e));
                    // 没删成:把正文读回来,不留一个空页签。
                    if still_here && tab.is_some() {
                        start_memory_tab_load(
                            ws_state,
                            id,
                            project_id,
                            services,
                            handle,
                            emit.clone(),
                        );
                    }
                }
            }
            refresh_lists(ws_state, project_id, services, handle, emit);
        }
        Message::MemoryReviewed(res) => {
            let emit = shared(emit);
            // 处理期间关掉了记忆页签的,不再打开下一条。
            if let Some(next) = ws_state.memory_advance.take()
                && res.is_ok()
                && ws_state.memory_detail.is_some()
            {
                advance_to(ws_state, next, project_id, services, handle, emit.clone());
            }
            // 任何错误类别都提示:这是人主动点的动作,不能静默。
            if let Err(e) = res {
                ws_state.outbox.push(
                    dozer_panel_host::NoticeLevel::Error,
                    i18n::keyed_args(
                        "error.memory_review_failed",
                        "Failed to review memory: {error}",
                        &[("error", &e)],
                    ),
                );
            }
            reload_memories(ws_state, project_id, services, handle, emit);
        }
        Message::MemoryImport => {
            let emit = ws_state
                .requests
                .scope(Some(project_id))
                .wrap(emit, Message::AsyncResult);
            let memory = services.memory.clone();
            handle.spawn(async move {
                let res = memory
                    .import_agent_memories(project_id)
                    .await
                    .map_err(|e| e.message);
                emit(Message::MemoryImported(res));
            });
        }
        Message::MemoryImported(res) => {
            match res {
                Ok(summary) => ws_state.outbox.push(
                    dozer_panel_host::NoticeLevel::Success,
                    i18n::keyed_args(
                        "memory.import.done",
                        "Imported {imported}, updated {updated}, skipped {skipped}",
                        &[
                            ("imported", &summary.imported.to_string()),
                            ("updated", &summary.updated.to_string()),
                            ("skipped", &summary.skipped.to_string()),
                        ],
                    ),
                ),
                Err(e) => ws_state.outbox.push(
                    dozer_panel_host::NoticeLevel::Error,
                    i18n::keyed_args(
                        "error.memory_import_failed",
                        "Failed to import memories: {error}",
                        &[("error", &e)],
                    ),
                ),
            }
            reload_memories(ws_state, project_id, services, handle, emit);
        }
        Message::MemoryDeleteConfirm => {
            ws_state.requests.invalidate("memories");
            let emit = ws_state
                .requests
                .scope(Some(project_id))
                .wrap(emit, Message::AsyncResult);
            let pending = ws_state.memory_delete_pending.take();
            // 同 `MemoryReview`:删的必须是人眼前这一份。
            let Some(detail) = &ws_state.memory_detail else {
                return;
            };
            if pending != Some(detail.id) {
                return;
            }
            let (id, expected_ms) = (detail.id, detail.version_ms());
            ws_state.clear_active_memory_fields();
            ws_state.memory_advance = next_memory(&ws_state.memories, id, false);
            let memory = services.memory.clone();
            handle.spawn(async move {
                let res = memory
                    .delete_memory(project_id, id, "user".to_string(), Some(expected_ms))
                    .await
                    .map_err(|e| e.message);
                emit(Message::MemoryDeleted(id, res));
            });
        }
    }
}

/// 给当前激活页签拉取详情与规则。调用前该页签已就位为激活态。
fn start_memory_tab_load(
    ws_state: &mut WorkspaceState,
    id: i64,
    project_id: i64,
    services: &Services,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    ws_state.requests.invalidate("detail");
    ws_state.requests.invalidate(rules::PREVIEW_LANE);
    ws_state.memory_loading = true;
    ws_state.sync_active_memory_tab_meta();
    let emit = ws_state
        .requests
        .scope(Some(project_id))
        .wrap(emit, Message::AsyncResult);
    let emit = shared(emit);
    let detail_emit = emit.clone();
    request_memory_detail(
        &ws_state.requests,
        project_id,
        id,
        &services.memory,
        handle,
        detail_emit,
    );
    // 规则文件随时可能被别处改动,打开时重读才看得到现在的不一致。
    request_rules_refresh(
        &ws_state.requests,
        project_id,
        &services.memory,
        handle,
        emit,
    );
}

/// 打开一条记忆:已有对应页签则切过去,否则新建页签并拉取详情与规则。
fn open_memory(
    ws_state: &mut WorkspaceState,
    id: i64,
    project_id: i64,
    services: &Services,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    if let Some(tab_id) = ws_state
        .memory_tabs
        .iter()
        .find(|tab| tab.memory_id == id)
        .map(|tab| tab.id)
    {
        ws_state.memory_close_confirm = None;
        if ws_state.active_memory_tab != Some(tab_id) {
            ws_state.stash_active_memory_tab();
            ws_state.load_memory_tab(tab_id);
        }
        ws_state.memory_tab_active = true;
        ws_state.memory_advance = None;
        if ws_state.memory_detail.is_none() && !ws_state.memory_loading {
            start_memory_tab_load(ws_state, id, project_id, services, handle, emit);
        }
        return;
    }
    ws_state.stash_active_memory_tab();
    ws_state.clear_active_memory_fields();
    let tab_id = ws_state.next_memory_tab_id;
    ws_state.next_memory_tab_id += 1;
    let title = ws_state
        .memories
        .iter()
        .find(|m| m.id == id)
        .map(|m| m.title.clone())
        .unwrap_or_else(|| format!("Memory {id}"));
    ws_state.memory_tabs.push(MemoryTabInfo {
        id: tab_id,
        memory_id: id,
        title,
        loading: true,
    });
    ws_state.active_memory_tab = Some(tab_id);
    ws_state.memory_tab_active = true;
    ws_state.memory_advance = None;
    ws_state.memory_close_confirm = None;
    start_memory_tab_load(ws_state, id, project_id, services, handle, emit);
}

/// 切换记忆页签;目标页签还没拉过详情就补拉。
fn switch_memory_tab(
    ws_state: &mut WorkspaceState,
    tab_id: u64,
    project_id: i64,
    services: &Services,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    let Some(memory_id) = ws_state
        .memory_tabs
        .iter()
        .find(|tab| tab.id == tab_id)
        .map(|tab| tab.memory_id)
    else {
        return;
    };
    ws_state.memory_close_confirm = None;
    if ws_state.active_memory_tab == Some(tab_id) {
        ws_state.memory_tab_active = true;
        if ws_state.memory_detail.is_none() && !ws_state.memory_loading {
            start_memory_tab_load(ws_state, memory_id, project_id, services, handle, emit);
        }
        return;
    }
    ws_state.stash_active_memory_tab();
    ws_state.load_memory_tab(tab_id);
    ws_state.memory_tab_active = true;
    ws_state.memory_advance = None;
    if ws_state.memory_detail.is_none() {
        start_memory_tab_load(ws_state, memory_id, project_id, services, handle, emit);
    }
}

fn move_memory_tab(ws_state: &mut WorkspaceState, tab_id: u64, to: usize) {
    let Some(from) = ws_state.memory_tabs.iter().position(|tab| tab.id == tab_id) else {
        return;
    };
    let tab = ws_state.memory_tabs.remove(from);
    let to = to.min(ws_state.memory_tabs.len());
    ws_state.memory_tabs.insert(to, tab);
}

/// 请求关闭记忆页签:有未保存编辑先切到该页签并询问;否则直接关闭。
fn request_close_memory_tab(
    ws_state: &mut WorkspaceState,
    tab_id: u64,
    project_id: i64,
    services: &Services,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    if !ws_state.memory_tabs.iter().any(|tab| tab.id == tab_id) {
        return;
    }
    if ws_state.memory_tab_has_unsaved_edit(tab_id) {
        if ws_state.active_memory_tab != Some(tab_id) {
            switch_memory_tab(ws_state, tab_id, project_id, services, handle, emit);
        }
        ws_state.memory_tab_active = true;
        ws_state.memory_close_confirm = Some(tab_id);
        return;
    }
    close_memory_tab(ws_state, tab_id, project_id, services, handle, emit);
}

/// 关闭记忆页签(不再询问),并激活相邻页签;关掉最后一个则回到文件预览。
fn close_memory_tab(
    ws_state: &mut WorkspaceState,
    tab_id: u64,
    project_id: i64,
    services: &Services,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    let Some(pos) = ws_state.memory_tabs.iter().position(|tab| tab.id == tab_id) else {
        return;
    };
    let was_active = ws_state.active_memory_tab == Some(tab_id);
    ws_state.memory_tabs.remove(pos);
    ws_state.memory_tab_views.remove(&tab_id);
    if ws_state.memory_close_confirm == Some(tab_id) {
        ws_state.memory_close_confirm = None;
    }
    if !was_active {
        return;
    }
    ws_state.clear_active_memory_fields();
    ws_state.memory_advance = None;
    if ws_state.memory_tabs.is_empty() {
        ws_state.active_memory_tab = None;
        ws_state.memory_tab_active = false;
        return;
    }
    let next_idx = pos.min(ws_state.memory_tabs.len() - 1);
    let (next_tab_id, memory_id) = {
        let tab = &ws_state.memory_tabs[next_idx];
        (tab.id, tab.memory_id)
    };
    ws_state.load_memory_tab(next_tab_id);
    ws_state.memory_tab_active = true;
    if ws_state.memory_detail.is_none() {
        start_memory_tab_load(ws_state, memory_id, project_id, services, handle, emit);
    }
}

/// 处理完一条后接着打开下一条:在当前激活页签里替换内容,不新增页签;
/// 已经切去看文件的不抢回来。
fn advance_to(
    ws_state: &mut WorkspaceState,
    next: i64,
    project_id: i64,
    services: &Services,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    let Some(tab_id) = ws_state.active_memory_tab else {
        let active = ws_state.memory_tab_active;
        open_memory(ws_state, next, project_id, services, handle, emit);
        ws_state.memory_tab_active = active;
        return;
    };
    let title = ws_state
        .memories
        .iter()
        .find(|m| m.id == next)
        .map(|m| m.title.clone())
        .unwrap_or_else(|| format!("Memory {next}"));
    ws_state.clear_active_memory_fields();
    if let Some(tab) = ws_state.memory_tabs.iter_mut().find(|t| t.id == tab_id) {
        tab.memory_id = next;
        tab.title = title;
    }
    start_memory_tab_load(ws_state, next, project_id, services, handle, emit);
}

/// 让只要求 `Send` 的回调可以分给多个任务。
fn shared(emit: impl Fn(Message) + Send + 'static) -> impl Fn(Message) + Clone + Send + 'static {
    let emit = Arc::new(std::sync::Mutex::new(emit));
    move |m| {
        (emit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))(m)
    }
}

fn save_failed(error: &str) -> dozer_model::LocalizedText {
    i18n::keyed_args(
        "error.memory_save_failed",
        "Failed to save memory: {error}",
        &[("error", error)],
    )
}

/// 读一条记忆的详情(含历史)。同一时刻只认最后一次请求。
fn request_memory_detail(
    requests: &dozer_panel_host::RequestTrackers,
    project_id: i64,
    id: i64,
    memory: &Arc<dyn MemoryService>,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    let emit = requests
        .begin(Some(project_id), "detail")
        .wrap(emit, Message::AsyncResult);
    let memory = memory.clone();
    handle.spawn(async move {
        // 先 await 再调用 `emit`:`emit` 是 `Fn + Send`(非 `Sync`),
        // 写成 `emit(f(x.await))` 会让 `&emit` 横跨 await,future 就不是 `Send` 了。
        let res = memory.get_memory(project_id, id).await;
        emit(memory_detail_message(res));
    });
}

/// 重读记忆列表与规则列表。
pub(crate) fn refresh_lists(
    ws_state: &WorkspaceState,
    project_id: i64,
    services: &Services,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    let requests = &ws_state.requests;
    // 包一层作用域令牌只为拿到可克隆的 emit。
    let emit = requests
        .scope(Some(project_id))
        .wrap(emit, Message::AsyncResult);
    let memory = &services.memory;
    request_memories_refresh(requests, project_id, memory, handle, emit.clone());
    request_rules_refresh(requests, project_id, memory, handle, emit);
}

/// 记忆在存储里变了(或可能变了):重读两个列表,以及正在展示的那条详情。
pub(crate) fn reload_memories(
    ws_state: &WorkspaceState,
    project_id: i64,
    services: &Services,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    // 包一层作用域令牌只为拿到可克隆的 emit。
    let emit = ws_state
        .requests
        .scope(Some(project_id))
        .wrap(emit, Message::AsyncResult);
    if let Some(detail) = &ws_state.memory_detail {
        request_memory_detail(
            &ws_state.requests,
            project_id,
            detail.id,
            &services.memory,
            handle,
            emit.clone(),
        );
    }
    refresh_lists(ws_state, project_id, services, handle, emit);
}

/// 静默 scaffold 跑(项目 tab 打开时触发,产品侧唯一调用点,不弹窗)。
/// 跑完四个同步步骤 + 转录历史补录,不产出任何 UI 可见结果——
/// `emit(Message::ScaffoldDone)` 只是让调用方知道这批 spawn 任务已经跑完
/// (目前没有消费方,`update()` 是空分支),不携带内容。
/// **不触发补总结**:补总结只在显式点击"修复项目"时跑(spec
/// 2026-08-28,避免每次静默打开项目都真实拉起 agent 进程)。
///
/// `transcript` 为 `None`(产品没有转录能力,如 Digger)时跳过补录这一步。
pub fn spawn_scaffold_run(
    repo_path: std::path::PathBuf,
    transcript: Option<Arc<dyn TranscriptService>>,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
    skip_git_init: bool,
) {
    let cwd = repo_path.to_string_lossy().into_owned();
    handle.spawn(async move {
        let repo_path2 = repo_path.clone();
        let _ = tokio::task::spawn_blocking(move || {
            scaffold::run_sync_steps(&repo_path2, skip_git_init)
        })
        .await;
        if let Some(transcript) = transcript
            && let Err(e) = transcript.backfill_project_transcripts(cwd.clone()).await
        {
            crate::log::warn("补录转录失败", &e.to_string());
        }
        emit(Message::ScaffoldDone);
    });
}

/// 只读预览补总结批次规模(打开"修复项目"弹窗时调用,不创建批次/任务)。
pub fn spawn_scaffold_preview(
    project_id: i64,
    repo_path: std::path::PathBuf,
    transcript: Arc<dyn TranscriptService>,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    let cwd = repo_path.to_string_lossy().into_owned();
    handle.spawn(async move {
        let res = transcript
            .preview_summary_batch(cwd)
            .await
            .map_err(|e| e.message);
        emit(Message::ScaffoldPreviewed(project_id, res));
    });
}

/// 拉取某项目的共享记忆列表首屏数据,完成后 `emit(Message::MemoriesLoaded)`。
/// 打开/切入 Project 面板时触发一次(同 Todo 面板的 `request_todos_refresh`
/// 时机);之后的刷新走 `Message::MemoryMutated` 分支。
pub fn request_memories_refresh(
    requests: &dozer_panel_host::RequestTrackers,
    project_id: i64,
    memory: &Arc<dyn MemoryService>,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    let emit = requests
        .begin(Some(project_id), "memories")
        .wrap(emit, Message::AsyncResult);
    let memory = memory.clone();
    handle.spawn(async move {
        match memory.list_memories(project_id).await {
            Ok(memories) => emit(Message::MemoriesLoaded(memories)),
            Err(e) => emit(Message::MemoriesLoadFailed(e.kind, e.message)),
        }
    });
}

/// 面板切入:刷新共享记忆与项目规则列表(README 的展开/定位是 host 的预览动作,不在这里)。
/// 同时探测 dozerd 里是否还有本项目进行中的补总结批次(重启后可重新显示进度并取消)。
pub fn on_activate(state: &WorkspaceState, ctx: &ActivationCtx<Message>) {
    request_memories_refresh(
        &state.requests,
        ctx.project_id,
        &ctx.io.services().memory,
        ctx.io.handle(),
        ctx.io.emitter(),
    );
    request_rules_refresh(
        &state.requests,
        ctx.project_id,
        &ctx.io.services().memory,
        ctx.io.handle(),
        ctx.io.emitter(),
    );
    let claimed_running = state
        .background_batch
        .as_ref()
        .is_some_and(|bg| matches!(bg.backfill, BackfillStepState::Running(_)));
    if !claimed_running
        && !state
            .scaffold_run
            .as_ref()
            .is_some_and(|run| run.background_running())
        && let Some(path) = ctx.project_path.clone()
    {
        spawn_background_batch_probe(
            ctx.project_id,
            path,
            ctx.io.services().transcript.clone(),
            ctx.io.handle(),
            ctx.io.emitter(),
        );
    }
}

/// 认领一个仍在后台运行的批次并开始轮询;已结束或已在跟踪的忽略。
fn claim_background_batch(
    ws_state: &mut WorkspaceState,
    project_id: i64,
    batch: dozer_model::SummaryBatchInfo,
    services: &Services,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    if batch.queued == 0 && batch.running == 0 {
        return;
    }
    let tracked_by_run = ws_state
        .scaffold_run
        .as_ref()
        .is_some_and(|run| run.batch_id == Some(batch.batch_id) && run.background_running());
    let already_claimed = ws_state
        .background_batch
        .as_ref()
        .is_some_and(|bg| bg.batch_id == batch.batch_id);
    if tracked_by_run || already_claimed {
        return;
    }
    let batch_id = batch.batch_id;
    ws_state.background_batch = Some(BackgroundSummaryBatch {
        batch_id,
        backfill: BackfillStepState::Running(backfill_progress(&batch)),
        cancel_pending: false,
    });
    spawn_background_batch_poll(
        project_id,
        batch_id,
        services.transcript.clone(),
        handle,
        emit,
    );
}

fn backfill_progress(batch: &dozer_model::SummaryBatchInfo) -> BackfillProgress {
    BackfillProgress {
        completed: batch
            .total
            .saturating_sub(batch.queued)
            .saturating_sub(batch.running),
        total: batch.total,
        succeeded: batch.succeeded,
        failed: batch.failed,
        skipped: batch.skipped,
        cancelled: batch.cancelled,
    }
}

/// 打开项目面板时只读探测:有进行中的补总结批次才发 `BackgroundBatchFound`。
/// 没批次/不支持转录的产品静默忽略(不打扰用户)。
fn spawn_background_batch_probe(
    project_id: i64,
    repo_path: std::path::PathBuf,
    transcript: Arc<dyn TranscriptService>,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    let cwd = repo_path.to_string_lossy().into_owned();
    handle.spawn(async move {
        if let Ok(preview) = transcript.preview_summary_batch(cwd).await
            && let Some(batch) = preview.active_batch
            && (batch.queued > 0 || batch.running > 0)
        {
            emit(Message::BackgroundBatchFound(project_id, batch));
        }
    });
}

/// 认领的后台补总结批次轮询进度,直到没有排队/运行中的任务。
fn spawn_background_batch_poll(
    project_id: i64,
    batch_id: i64,
    transcript: Arc<dyn TranscriptService>,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    handle.spawn(async move {
        loop {
            tokio::time::sleep(SUMMARY_BACKFILL_POLL_INTERVAL).await;
            match transcript.get_summary_batch(batch_id).await {
                Ok(Some(batch)) => {
                    let terminal = batch.queued == 0 && batch.running == 0;
                    emit(Message::BackgroundBatchProgress(project_id, batch));
                    if terminal {
                        break;
                    }
                }
                Ok(None) => {
                    crate::log::warn("后台批次不存在,停止轮询", &batch_id.to_string());
                    emit(Message::BackgroundBatchFailed(
                        project_id,
                        i18n::keyed(
                            "error.summary_batch_missing",
                            "Summary batch not found, please retry",
                        ),
                    ));
                    break;
                }
                Err(e) => {
                    crate::log::warn("查询后台总结批次失败,停止轮询", &e.to_string());
                    emit(Message::BackgroundBatchFailed(
                        project_id,
                        i18n::keyed_args(
                            "error.summary_failed",
                            "Failed to summarize: {error}",
                            &[("error", &e.message)],
                        ),
                    ));
                    break;
                }
            }
        }
    });
}

const SUMMARY_BACKFILL_POLL_INTERVAL: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(5)
} else {
    std::time::Duration::from_secs(2)
};

/// "修复项目"按钮触发的完整跑法:4 个同步步骤逐个 Started/Finished、
/// 转录历史补录 Started/Finished、再触发补总结并轮询进度,全部实时
/// `emit` 给弹窗(spec 2026-08-28)。所有消息都携带 `project_id`,靠
/// 产品侧按 `project_id` 查找 workspace 的路由分支落地(不依赖"当前激活
/// 哪个 tab"),避免用户在补总结进行中切换项目 tab 时消息投递到错误的
/// workspace。
///
/// `transcript` 为 `None` 时跳过转录补录与补总结两步(其余 4 个同步步骤
/// 照常跑),弹窗里也不出现"agent 历史"这一行。
pub fn spawn_repair_run(
    repo_path: std::path::PathBuf,
    project_id: i64,
    transcript: Option<Arc<dyn TranscriptService>>,
    skip_summary: bool,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    let cwd = repo_path.to_string_lossy().into_owned();
    handle.spawn(async move {
        let steps = scaffold::scaffold_steps();
        for (idx, step) in steps.into_iter().enumerate() {
            emit(Message::ScaffoldStepStarted(project_id, idx));
            let repo_path3 = repo_path.clone();
            let result = tokio::task::spawn_blocking(move || (step.run)(&repo_path3))
                .await
                .unwrap_or_else(|e| {
                    scaffold::ScaffoldStepResult::Failed(i18n::keyed_args(
                        "scaffold.result.internal_error",
                        "Internal error: {error}",
                        &[("error", &e.to_string())],
                    ))
                });
            emit(Message::ScaffoldStepFinished(project_id, idx, result));
        }

        let Some(transcript) = transcript else {
            return;
        };

        emit(Message::TranscriptBackfillStarted(project_id));
        let backfill_result = match transcript.backfill_project_transcripts(cwd.clone()).await {
            Ok(0) => scaffold::ScaffoldStepResult::AlreadyOk,
            Ok(n) => scaffold::ScaffoldStepResult::Created(i18n::keyed_args(
                "scaffold.result.imported",
                "Imported {n} history files",
                &[("n", &n.to_string())],
            )),
            Err(e) => scaffold::ScaffoldStepResult::Failed(e.message.into()),
        };
        emit(Message::TranscriptBackfillFinished(
            project_id,
            backfill_result,
        ));

        if skip_summary {
            emit(Message::SummaryBackfillSkipped(project_id));
            return;
        }

        // 总结步骤改用 V2 批次协议:提交批次 → 轮询批次状态,展示成功/失败/
        // 跳过计数,不再用旧 0/0 进度掩盖失败(spec 2026-09-26 A7)。
        let (batch_id, total) = match transcript
            .submit_summary_batch(cwd.clone(), None, None)
            .await
        {
            Ok(pair) => pair,
            Err(e) => {
                crate::log::warn("提交总结批次失败", &e.to_string());
                emit(Message::SummaryBackfillFailed(
                    project_id,
                    i18n::keyed_args(
                        "error.summary_failed",
                        "Failed to summarize: {error}",
                        &[("error", &e.message)],
                    ),
                ));
                return;
            }
        };
        emit(Message::SummaryBatchStarted(project_id, batch_id, total));
        loop {
            tokio::time::sleep(SUMMARY_BACKFILL_POLL_INTERVAL).await;
            match transcript.get_summary_batch(batch_id).await {
                Ok(Some(batch)) => {
                    let completed = batch
                        .total
                        .saturating_sub(batch.queued)
                        .saturating_sub(batch.running);
                    emit(Message::SummaryBackfillProgress(
                        project_id,
                        completed,
                        batch.total,
                        batch.succeeded,
                        batch.failed,
                        batch.skipped,
                        batch.cancelled,
                    ));
                    if batch.queued == 0 && batch.running == 0 {
                        break;
                    }
                }
                Ok(None) => {
                    crate::log::warn("批次不存在,停止轮询", &batch_id.to_string());
                    emit(Message::SummaryBackfillFailed(
                        project_id,
                        i18n::keyed(
                            "error.summary_batch_missing",
                            "Summary batch not found, please retry",
                        ),
                    ));
                    break;
                }
                Err(e) => {
                    crate::log::warn("查询总结批次失败,停止轮询", &e.to_string());
                    emit(Message::SummaryBackfillFailed(
                        project_id,
                        i18n::keyed_args(
                            "error.summary_failed",
                            "Failed to summarize: {error}",
                            &[("error", &e.message)],
                        ),
                    ));
                    break;
                }
            }
        }
    });
}

/// 把组合快照里的 Project 部分落到状态;legacy `GitRefreshed` 与新入口共用。
fn apply_git_snapshot(ws_state: &mut WorkspaceState, snapshot: GitSnapshot) {
    ws_state.apply_git_snapshot(snapshot);
}

/// 面板自己去读一次 Git 快照(供不接宿主 git runtime 的产品/单测用)。
fn panel_git_snapshot(repo_path: &std::path::Path) -> GitSnapshot {
    let Ok(repo) = bytegit::Repo::discover(repo_path) else {
        return GitSnapshot::default();
    };
    let branch = repo.head().ok().and_then(|head| head.branch);
    let dirty = repo
        .is_dirty(bytegit::StatusOptions::default())
        .unwrap_or(false);
    let mut seen = std::collections::HashSet::new();
    let mut remote_urls = Vec::new();
    if let Ok(remotes) = repo.remotes() {
        for remote in remotes {
            if seen.insert(remote.url.clone()) {
                remote_urls.push(remote.url);
            }
        }
    }
    GitSnapshot {
        branch,
        dirty,
        remote_urls,
    }
}

/// 项目名称编辑的共享提交逻辑:回车提交(`NameEditSubmit`)与失焦提交
/// (产品侧 `App::set_project_name_focused` 的边缘触发)两条路径共用,避免两份
/// 重复的 `rename_project` 调用(现状历史遗留,这次一并合并)。
/// 空名字/未改动直接退出编辑态,不发请求。
pub fn submit_name_edit(
    ws_state: &mut WorkspaceState,
    project_id: i64,
    current_name: &str,
    project: Arc<dyn ProjectService>,
    handle: &tokio::runtime::Handle,
    emit: impl Fn(Message) + Send + 'static,
) {
    let Some(raw) = ws_state.name_editing.take() else {
        return;
    };
    let name = raw.trim().to_string();
    if name.is_empty() || name == current_name {
        return;
    }
    handle.spawn(async move {
        let result = project
            .rename_project(project_id, name)
            .await
            .map_err(|e| Some(e.message))
            .and_then(|opt| opt.ok_or(None));
        emit(Message::NameRenamed(project_id, result));
    });
}
