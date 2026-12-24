//! 从 `app/update.rs` 的 `update_inner` 拆出的一组消息分支。
//!
//! 只搬运代码:分支按原顺序、原提前 `return` 语义整体搬入,外层只留一行路由。
//! 路由用 `m @ (变体 | ...)` 的**pattern**(不是 guard),所以外层 `match` 的
//! 穷尽性仍由编译器守着;这里多了变体而外层没改的话会落到 `_` 并记一条 error。

use super::*;

impl App {
    pub(super) fn update_project_tabs(&mut self, message: Message) {
        match message {
            Message::ProjectSelect(id) => self.project_select(id),
            Message::ProjectTabPickFolder => {
                // 副作用在 main.rs(rfd 文件夹选择);从新增项目菜单触发时顺带
                // 关掉菜单,同 `project_select` 的处理口径。
                self.project_add_menu_open = false;
            }
            // rfd 弹窗在 main.rs 里同步处理,选中后转成 project::Message::LinkAdd
            // 再回送到这里;这条顶层消息本身不需要 App::update 处理任何东西。
            Message::ProjectLinkPick(_) => {}
            Message::ProjectLinkContextMenuClose => {
                self.project_link_menu = None;
            }
            Message::ProjectMemoryContextMenuClose => {
                self.project_memory_menu = None;
            }
            Message::CategoryContextMenuClose => {
                self.category_context_menu = None;
            }
            Message::DatabaseSourceContextMenuClose => {
                self.database_source_menu = None;
            }
            Message::ProjectTabOpen(path) => {
                let client = self.client.clone();
                let proxy = self.proxy.clone();
                let path_s = path.to_string_lossy().into_owned();
                self.handle.spawn(async move {
                    let opened = client.open_project(&path_s).await.ok().flatten();
                    let recent = client.list_projects().await.unwrap_or_default();
                    let _ = proxy.send_event(Message::ProjectTabOpened(opened, recent, false));
                });
            }
            Message::ProjectTabOpened(project, recent, skip_git_init) => {
                self.project_tab_opened(project, recent, skip_git_init)
            }
            Message::ProjectTabSwitch(id) => self.project_tab_switch(id),
            Message::ProjectTabClose(id) => self.project_tab_close(id),
            Message::ProjectSlotLoaded(id, payload) => self.project_slot_loaded(id, payload),
            Message::GitRuntimeEvent(event) => self.git_runtime_event(event),
            Message::AgentGitProjection(projection) => {
                if self.git_token_current(&projection.token)
                    && let Some(ws) =
                        loaded_workspace_mut(&mut self.projects, projection.project_id)
                {
                    ws.agent_git_projection.apply(
                        projection.version,
                        projection.tabs,
                        projection.info,
                        &mut ws.agent.tabs,
                    );
                }
            }
            Message::GitSubscriptionReady(project_id, owner, request, token) => {
                self.git_subscription_ready(project_id, owner, request, token)
            }
            Message::PlainFsChanged(project_id, changes) => {
                self.plain_fs_changed(project_id, changes)
            }
            Message::FilesTreeRefresh(project_id, owner, generation, snapshots) => {
                let next = loaded_workspace_mut(&mut self.projects, project_id)
                    .and_then(|ws| ws.files.apply_tree_refresh(owner, generation, snapshots));
                if let Some(request) = next {
                    spawn_tree_refresh(project_id, request, &self.shell_io());
                }
            }
            other => dozer_core::log_error!(LOG, "消息被错误路由到 update_project_tabs: {other:?}"),
        }
    }
}
