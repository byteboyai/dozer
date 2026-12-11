//! `Message::Todo` 的库消息分支,从 `app/update.rs` 的 `update_inner` 拆出。
//!
//! 只搬运代码:分支按原顺序、原提前 `return` 语义整体搬入,外层只留一行路由。

use super::*;

impl App {
    pub(super) fn update_todo_ui(&mut self, msg: todo::Message) {
        match msg {
            todo::Message::Hover(slot, h) => self.set_hover(todo::hover_id_of(slot), h),
            todo::Message::TextInputMenuOpen(target) => {
                self.update(Message::TextInputMenuOpen(todo::text_target_of(target)));
            }
            todo::Message::ToggleListCollapse => {
                self.toggle_panel_list_collapse(PanelKind::Todo);
            }
            todo::Message::ContentRetry => self.todo_webview.clear_failed(),
            todo::Message::CategoryContextMenuOpen(id) => {
                self.todo_category_context_menu(id);
            }
            // 分类行被按下:内核拦截以取 `last_cursor`(同文件树
            // `TreeRowPress` 的做法),武装 `Pending`。之后是否确认、松手
            // 收尾、Esc 取消都交给窗口事件与 `todo::update`。
            todo::Message::CategoryRowPress(id) => {
                let press_pos = self.last_cursor;
                self.with_focused_project(|ws, _io| {
                    ws.todo
                        .arm_category_drag(id, press_pos, std::time::Instant::now());
                });
            }
            // 以下几种分类动作都是从右键菜单里点出来的:先关掉菜单本
            // 身,镜像 `files.rs::RenameStart` 落盘动作时
            // `app_state.context_menu = None;` 的既有口径。
            todo::Message::CategoryNewChild(_)
            | todo::Message::CategoryNewSibling(_)
            | todo::Message::CategoryDelete(_)
            | todo::Message::CategoryRenameStart(_)
            | todo::Message::CategoryMoveSibling(_, _) => {
                self.category_context_menu = None;
                self.todo_message(msg);
            }
            other => self.todo_message(other),
        }
    }
}
