//! 从 `app/update.rs` 的 `update_inner` 拆出的一组消息分支。
//!
//! 只搬运代码:分支按原顺序、原提前 `return` 语义整体搬入,外层只留一行路由。
//! 路由用 `m @ (变体 | ...)` 的**pattern**(不是 guard),所以外层 `match` 的
//! 穷尽性仍由编译器守着;这里多了变体而外层没改的话会落到 `_` 并记一条 error。

use super::*;

impl App {
    pub(super) fn update_term_selection(&mut self, message: Message) {
        match message {
            Message::TermScroll(target, delta) => {
                if target == terminal::TermTarget::Shared {
                    if let Some(project_id) = self.active_project_id() {
                        self.agent_panel_message(
                            project_id,
                            dozer_panel_agent::update::Message::Scroll(delta),
                        );
                    }
                    return;
                }
                self.with_focused_project(|ws, _io| {
                    let tab = ws.ssh_active_tab_mut();
                    if let Some(tab) = tab {
                        tab.model.scroll_display(delta);
                    }
                });
            }
            Message::TermTabOverflowDismiss => {
                self.with_focused_project(|ws, _io| {
                    ws.term_tab_overflow_anchor = None;
                });
            }
            Message::TermSelStart {
                target,
                col,
                row,
                right,
            } => {
                if target == terminal::TermTarget::Shared {
                    if let Some(project_id) = self.active_project_id() {
                        self.agent_panel_message(
                            project_id,
                            dozer_panel_agent::update::Message::SelStart { col, row, right },
                        );
                    }
                    return;
                }
                self.with_focused_project(|ws, _io| {
                    let tab = ws.ssh_active_tab_mut();
                    if let Some(tab) = tab {
                        tab.model.selection_start(col, row, right);
                    }
                });
            }
            Message::TermSelUpdate {
                target,
                col,
                row,
                right,
            } => {
                if target == terminal::TermTarget::Shared {
                    if let Some(project_id) = self.active_project_id() {
                        self.agent_panel_message(
                            project_id,
                            dozer_panel_agent::update::Message::SelUpdate { col, row, right },
                        );
                    }
                    return;
                }
                self.with_focused_project(|ws, _io| {
                    let tab = ws.ssh_active_tab_mut();
                    if let Some(tab) = tab {
                        tab.model.selection_update(col, row, right);
                    }
                });
            }
            other => {
                dozer_core::log_error!(LOG, "消息被错误路由到 update_term_selection: {other:?}")
            }
        }
    }
}
