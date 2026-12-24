//! 从 `app/update.rs` 的 `update_inner` 拆出的一组消息分支。
//!
//! 只搬运代码:分支按原顺序、原提前 `return` 语义整体搬入,外层只留一行路由。
//! 路由用 `m @ (变体 | ...)` 的**pattern**(不是 guard),所以外层 `match` 的
//! 穷尽性仍由编译器守着;这里多了变体而外层没改的话会落到 `_` 并记一条 error。

use super::*;

impl App {
    pub(super) fn update_text_input_menu(&mut self, message: Message) {
        match message {
            Message::TextInputMenuOpen(target) => {
                #[cfg(target_os = "macos")]
                {
                    let (x, y) = self.files.last_right_click();
                    let items = text_input_menu_items(&target, self.locale.active_locale());
                    if let Some(msg) = self.menu_show(items, (x, y))
                        && let Some(ch) = crate::platform::window_events::menu_edit_key(&msg)
                    {
                        self.pending_native_menu_edit_key = Some((ch, target.id.clone()));
                    }
                }
                #[cfg(not(target_os = "macos"))]
                {
                    // 与其它右键菜单互斥——关掉别的,只留本菜单(同时避免互相顶)。
                    self.files.close_context_menu();
                    self.project_link_menu = None;
                    self.project_memory_menu = None;
                    let (x, y) = self.files.last_right_click();
                    self.text_input_menu = Some(TextInputMenu {
                        x,
                        y,
                        target: target.clone(),
                    });
                    // 右键不聚焦 iced 输入框(只有左键会),菜单的复制/粘贴需要通过
                    // `interface.operate` 把焦点移到目标输入,否则合成回的 ⌘+c/v
                    // 事件作用不到它。记录待聚焦 id,本帧后由 `apply_pending_focus`
                    // 应用(main.rs)。
                    self.pending_text_input_focus = Some(target.id);
                }
            }
            Message::TextInputMenuClose => {
                self.text_input_menu = None;
            }
            Message::TextInputMenuCut => {
                self.text_input_menu = None;
            }
            Message::TextInputMenuCopy => {
                self.text_input_menu = None;
            }
            Message::TextInputMenuPaste => {
                self.text_input_menu = None;
            }
            Message::TextInputMenuSelectAll => {
                self.text_input_menu = None;
            }
            other => {
                dozer_core::log_error!(LOG, "消息被错误路由到 update_text_input_menu: {other:?}")
            }
        }
    }
}
