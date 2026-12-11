//! 从 `app/update.rs` 的 `update_inner` 拆出的一组消息分支。
//!
//! 只搬运代码:分支按原顺序、原提前 `return` 语义整体搬入,外层只留一行路由。
//! 路由用 `m @ (变体 | ...)` 的**pattern**(不是 guard),所以外层 `match` 的
//! 穷尽性仍由编译器守着;这里多了变体而外层没改的话会落到 `_` 并记一条 error。

use super::*;

impl App {
    pub(super) fn update_preview_selection_menu(&mut self, message: Message) {
        match message {
            Message::PreviewSelectionMenuOpen {
                project_id,
                panel,
                tab_id,
                path,
                x,
                y,
                range,
                selected_text,
            } => {
                // 闭包外:换算窗口坐标(webview 本地 + webview 原点),判断当前
                // 是否有可见/激活的 agent 终端(无则菜单项置灰,不报错)。
                let side = self.shell_state().layout.rail_layout.side_of(panel);
                let (x0, y0, _, _) = crate::webview_geometry::content_pane_bounds_for(
                    side,
                    self.window_size.0,
                    self.window_size.1,
                    &self.shell_state(),
                );
                let menu = PreviewSelectionContextMenu {
                    project_id,
                    x: x0 + x,
                    y: y0 + y,
                    panel,
                    tab_id,
                    path,
                    range,
                    selected_text,
                    agent_terminal_visible: self.terminal_visible(),
                };
                #[cfg(target_os = "macos")]
                {
                    // 原生菜单阻塞弹出,mac 不存状态,弹完即取返回值。
                    let items = files::preview_selection_context_menu_items(
                        &menu,
                        self.locale.active_locale(),
                    );
                    let pos = (menu.x, menu.y);
                    if let Some(msg) = self.menu_show_align_no_icon_left(items, pos) {
                        self.update(msg);
                    }
                }
                #[cfg(not(target_os = "macos"))]
                {
                    self.preview_context_menu = Some(menu);
                }
            }
            Message::SendSelectionToAgent {
                project_id,
                path,
                range,
                selected_text,
            } => {
                self.preview_context_menu = None;
                // 非 mac 的 iced 弹层不阻塞输入,用户可能在菜单开着期间切到
                // 别的项目标签再点"发送给 Agent"——`project_id` 是建菜单时
                // 捕获的发起项目,与"当前激活"的项目不再一致就直接放弃,不
                // 能把内容送错项目(同 `term_input` 里"看不见的地方不能
                // 敲字"的既有原则)。
                if self.active_project_id != Some(project_id) {
                    return;
                }
                let Some(ws) = self.active_workspace() else {
                    return;
                };
                let Some(tree) = ws.files.file_tree.as_ref() else {
                    return;
                };
                let relative = crate::project::path_string(
                    crate::project::PathKind::Relative,
                    &path,
                    tree.root(),
                );
                let text = files::selection_reference_text(
                    &relative,
                    range,
                    &selected_text,
                    self.locale.active_locale(),
                );
                self.term_paste(terminal::TermTarget::Shared, text);
            }
            Message::PreviewSelectionMenuClose => {
                self.preview_context_menu = None;
            }
            other => dozer_core::log_error!(
                LOG,
                "消息被错误路由到 update_preview_selection_menu: {other:?}"
            ),
        }
    }
}
