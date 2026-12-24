//! `Message::Project` 域的消息处理,从 `app/update.rs` 的 `update_inner` 拆出。
//!
//! 只搬运代码:`update_inner` 里原本连续的这一组分支按原顺序、原提前 `return`
//! 语义整体搬进来,外层只留一行路由。

use super::*;

impl App {
    pub(super) fn update_project_ui(&mut self, msg: project::Message) {
        match msg {
            msg @ (project::Message::GitRefreshed(project_id, ..)
            | project::Message::NameRenamed(project_id, ..)
            | project::Message::DiskUsageLoaded(project_id, ..)
            | project::Message::RefreshFailed(project_id, ..)
            | project::Message::ScaffoldStepStarted(project_id, ..)
            | project::Message::ScaffoldStepFinished(project_id, ..)
            | project::Message::TranscriptBackfillStarted(project_id, ..)
            | project::Message::TranscriptBackfillFinished(project_id, ..)
            | project::Message::ScaffoldPreviewed(project_id, ..)
            | project::Message::SummaryBatchStarted(project_id, ..)
            | project::Message::SummaryBackfillProgress(project_id, ..)
            | project::Message::SummaryBackfillFailed(project_id, ..)
            | project::Message::SummaryBackfillSkipped(project_id)
            | project::Message::SummaryBackfillCancelDone(project_id, ..)
            | project::Message::BackgroundBatchFound(project_id, ..)
            | project::Message::BackgroundBatchProgress(project_id, ..)
            | project::Message::BackgroundBatchFailed(project_id, ..)) => {
                let Some(ws) = loaded_workspace_mut(&mut self.projects, project_id) else {
                    return;
                };
                if matches!(
                    msg,
                    project::Message::DiskUsageLoaded(..) | project::Message::RefreshFailed(..)
                ) {
                    ws.disk_refresh_inflight = false;
                }
                let Some(project) = ws.project.as_ref() else {
                    return;
                };
                let current_name = project.name.clone();
                let repo_path = std::path::PathBuf::from(&project.path);
                // `NameRenamed(Ok(updated))` 要把顶栏项目页签等读的 `ws.project`
                // 缓存一并更新——这是这个面板第一次出现需要内核介入(而不是纯
                // 委托给 `project::update`)的消息。
                if let project::Message::NameRenamed(_, Ok(updated)) = &msg {
                    ws.project = Some(updated.clone());
                }
                // 补总结进度追到 Done 时,弹窗外面缓存的 `conversation_sessions`
                // (`spawn_conversations_refresh` 唯一写入点)不会自动感知
                // `session_summaries` 表的新增行——不重新拉一次,对话列表会一直
                // 显示"未总结"直到用户重开项目 tab 或触发别的回合结束刷新。
                let refresh_conversations = match &msg {
                    project::Message::SummaryBackfillProgress(_, completed, total, ..) => {
                        completed >= total
                    }
                    project::Message::BackgroundBatchProgress(_, batch) => {
                        batch.queued == 0 && batch.running == 0
                    }
                    _ => false,
                };
                let services = crate::host_adapters::services::services_for(&self.client);
                let handle = self.handle.clone();
                let proxy = self.proxy.clone();
                let emit = move |m| {
                    let _ = proxy.send_event(Message::Project(m));
                };
                project::update(
                    &mut ws.project_panel,
                    msg,
                    project_id,
                    &current_name,
                    &repo_path,
                    &services,
                    &handle,
                    emit,
                );
                if refresh_conversations {
                    self.with_project(project_id, |ws, io| {
                        ws.spawn_conversations_refresh(io);
                    });
                }
            }
            project::Message::OpenLink(path) => {
                // 项目链接打开的文件进 Project 面板右配对的预览(`ws.project_preview`),
                // 不冲进 Files 预览——两条预览各自独立,互相不打扰。记忆页签保留,
                // 只是前台切回文件。
                if let Some(ws) = self
                    .active_project_id
                    .and_then(|id| loaded_workspace_mut(&mut self.projects, id))
                {
                    ws.project_panel.memory_tab_active = false;
                }
                self.project_preview_open_path(path);
            }
            project::Message::Pick(target) => {
                // 文件/目录选择器依赖 macOS 主线程原生能力(rfd/NSOpenPanel 模态,
                // 见 main.rs `pick_file_or_dir`),必须由 main.rs 的 winit 事件循环
                // 里 `dispatch` 拦截同步执行。这里只用代理把这条消息回灌回事件循环
                // ——不能 `self.update(Message::ProjectLinkPick(..))` 直调:那是同步
                // 递归,只会命中 `App::update` 里那格 no-op,绝不会触发文件选择弹窗。
                let _ = self.proxy.send_event(Message::ProjectLinkPick(target));
            }
            project::Message::LinkContextMenu { target, index } => {
                self.project_link_context_menu(target, index);
            }
            project::Message::MemoryContextMenu { kind } => {
                self.project_memory_context_menu(kind);
            }
            project::Message::MemoryTabBar(event) => {
                use byteui::interaction::tab_bar::TabBarEvent;
                match &event {
                    TabBarEvent::DragStart => self.tab_bar_dragging = true,
                    TabBarEvent::DragEnd => self.tab_bar_dragging = false,
                    _ => {}
                }
                let Some(project_id) = self.active_project_id else {
                    return;
                };
                let Some(ws) = loaded_workspace_mut(&mut self.projects, project_id) else {
                    return;
                };
                let Some(project) = ws.project.as_ref() else {
                    return;
                };
                let current_name = project.name.clone();
                let repo_path = std::path::PathBuf::from(&project.path);
                let services = crate::host_adapters::services::services_for(&self.client);
                let handle = self.handle.clone();
                let proxy = self.proxy.clone();
                let emit = move |m| {
                    let _ = proxy.send_event(Message::Project(m));
                };
                project::update(
                    &mut ws.project_panel,
                    project::Message::MemoryTabBar(event),
                    project_id,
                    &current_name,
                    &repo_path,
                    &services,
                    &handle,
                    emit,
                );
            }
            project::Message::RefreshProjectInfo => {
                let Some(project_id) = self.active_project_id else {
                    return;
                };
                let io = self.git_runtime.as_ref().map(|_| self.shell_io());
                let Some(ws) = loaded_workspace_mut(&mut self.projects, project_id) else {
                    return;
                };
                if ws.project_panel.refresh_pending {
                    return;
                }
                ws.disk_refresh_inflight = true;
                ws.disk_refresh_at = Some(std::time::Instant::now());
                let Some(project) = ws.project.as_ref() else {
                    return;
                };
                let current_name = project.name.clone();
                let repo_path = std::path::PathBuf::from(&project.path);
                let services = crate::host_adapters::services::services_for(&self.client);
                let handle = self.handle.clone();
                let proxy = self.proxy.clone();
                let emit = move |m| {
                    let _ = proxy.send_event(Message::Project(m));
                };
                if let Some(io) = &io {
                    if let Some(token) = ws.git_token.clone() {
                        io.git_runtime.refresh_manual(&token);
                    } else {
                        ws.start_git_subscription(io);
                    }
                }
                project::update(
                    &mut ws.project_panel,
                    project::Message::RefreshProjectInfo,
                    project_id,
                    &current_name,
                    &repo_path,
                    &services,
                    &handle,
                    emit,
                );
            }
            project::Message::LinkRemove { target, index } => {
                // 删除来自行内右键菜单:落 `LinkRemove` 时把菜单浮层一并收起,
                // 然后委托 `project::update` 真正执行删除(含越界校验与保存失败
                // 回滚,见 `project.rs` 的 `Message::LinkRemove`)。不能
                // `self.update(同一条 LinkRemove)` 直调——那会命中本分支自身
                // 再次匹配 `LinkRemove`,无限递归爆栈。
                self.project_link_menu = None;
                let Some(project_id) = self.active_project_id else {
                    return;
                };
                let Some(ws) = loaded_workspace_mut(&mut self.projects, project_id) else {
                    return;
                };
                let Some(project) = ws.project.as_ref() else {
                    return;
                };
                let current_name = project.name.clone();
                let repo_path = std::path::PathBuf::from(&project.path);
                let services = crate::host_adapters::services::services_for(&self.client);
                let handle = self.handle.clone();
                let proxy = self.proxy.clone();
                let emit = move |m| {
                    let _ = proxy.send_event(Message::Project(m));
                };
                project::update(
                    &mut ws.project_panel,
                    project::Message::LinkRemove { target, index },
                    project_id,
                    &current_name,
                    &repo_path,
                    &services,
                    &handle,
                    emit,
                );
            }
            project::Message::DeleteProjectConfirm => {
                self.project_delete_confirm();
            }
            project::Message::TextInputMenuOpen(target) => {
                self.update(Message::TextInputMenuOpen(
                    crate::host_adapters::project_panel::text_target_of(target),
                ));
            }
            project::Message::ToolbarHover(target, hovered) => {
                // Project 面板头部"＋"按钮的 hover:本面板不挂 App 的 hover 动画表,
                // 把进入/离开转发成 `HoverId` 由内核统一驱动动画进度(同
                // `Message::Files(files::Message::ToolbarHover(..))` 的既有先例)。
                let id = match target {
                    project::ProjectToolbarTarget::Docs => {
                        HoverId::named(PanelKind::Project, "docs_add")
                    }
                    project::ProjectToolbarTarget::Remote => {
                        HoverId::named(PanelKind::Project, "remote_add")
                    }
                    project::ProjectToolbarTarget::MemoryImport => {
                        HoverId::named(PanelKind::Project, "memory_import")
                    }
                    project::ProjectToolbarTarget::Refresh => {
                        HoverId::named(PanelKind::Project, "refresh")
                    }
                };
                self.set_hover(id, hovered);
            }
            msg => {
                let Some(project_id) = msg.result_project().or(self.active_project_id) else {
                    return;
                };
                let Some(ws) = loaded_workspace_mut(&mut self.projects, project_id) else {
                    return;
                };
                let Some(project) = ws.project.as_ref() else {
                    return;
                };
                let current_name = project.name.clone();
                let repo_path = std::path::PathBuf::from(&project.path);
                let services = crate::host_adapters::services::services_for(&self.client);
                let handle = self.handle.clone();
                let proxy = self.proxy.clone();
                let emit = move |m| {
                    let _ = proxy.send_event(Message::Project(m));
                };
                project::update(
                    &mut ws.project_panel,
                    msg,
                    project_id,
                    &current_name,
                    &repo_path,
                    &services,
                    &handle,
                    emit,
                );
            }
        }
    }
}
