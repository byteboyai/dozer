//! 从 `app/update.rs` 的 `update_inner` 拆出的一组消息分支。
//!
//! 只搬运代码:分支按原顺序、原提前 `return` 语义整体搬入,外层只留一行路由。
//! 路由用 `m @ (变体 | ...)` 的**pattern**(不是 guard),所以外层 `match` 的
//! 穷尽性仍由编译器守着;这里多了变体而外层没改的话会落到 `_` 并记一条 error。

use super::*;

impl App {
    pub(super) fn update_project_menu(&mut self, message: Message) {
        match message {
            Message::ProjectAddMenuToggle => {
                #[cfg(target_os = "macos")]
                {
                    let last_cursor = self.last_cursor;
                    let open_ids: std::collections::HashSet<i64> =
                        self.projects.keys().copied().collect();
                    // 激活页签判定与 `project_tabs_row` 同一套互斥口径。
                    let active_project_id = (self.current_page == AppPage::Workspace)
                        .then_some(self.active_project_id)
                        .flatten();
                    let items = crate::chrome::topbar::project_add_menu_items(
                        &self.recent_projects,
                        &open_ids,
                        active_project_id,
                        self.locale.active_locale(),
                    );
                    if let Some(msg) = self.menu_show(items, last_cursor) {
                        // 经事件循环代理回送选择结果,使其重新走 `Runner::dispatch`
                        // ——rfd 文件夹选择器、剪贴板等原生副作用只在 `dispatch`
                        // 拦截层启动。直接 `self.update(msg)` 会绕过该层,导致
                        // 「打开项目」(`ProjectTabPickFolder`)静默失效(macOS 原生
                        // 菜单同步返回、不经 iced 事件管线)。自洽型菜单项
                        // (如「创建项目」)经 `dispatch` 同样正常。
                        let _ = self.proxy.send_event(msg);
                    }
                }
                #[cfg(not(target_os = "macos"))]
                {
                    self.project_add_menu_open = !self.project_add_menu_open;
                    if self.project_add_menu_open {
                        // 点"＋"时的光标逻辑坐标,作为菜单弹出锚点——同
                        // `todo::set_calendar_anchor`/`set_dispatch_anchor` 手法。
                        self.project_add_menu_anchor = self.last_cursor;
                    }
                }
            }
            Message::ProjectAddMenuClose => {
                self.project_add_menu_open = false;
            }
            other => dozer_core::log_error!(LOG, "消息被错误路由到 update_project_menu: {other:?}"),
        }
    }
}
