//! 从 `app/update.rs` 的 `update_inner` 拆出的一组消息分支。
//!
//! 只搬运代码:分支按原顺序、原提前 `return` 语义整体搬入,外层只留一行路由。
//! 路由用 `m @ (变体 | ...)` 的**pattern**(不是 guard),所以外层 `match` 的
//! 穷尽性仍由编译器守着;这里多了变体而外层没改的话会落到 `_` 并记一条 error。

use super::*;

impl App {
    pub(super) fn update_term_tabs(&mut self, message: Message) {
        match message {
            Message::TermTabCloseConfirm => {
                let mut closed = None;
                self.with_focused_project(|ws, io| {
                    // 按 id 现查当前下标,不信打开确认框那一刻存的下标——
                    // 弹窗展示期间主窗口仍可交互,tab 列表可能已经变了
                    // (见 `pending_close_tab` 字段文档)。查不到说明这个
                    // 会话已经通过别的路径被关掉,安全地什么都不做,好过
                    // 用陈旧下标关掉列表里当前占着那个位置的另一个会话。
                    if let Some(id) = ws.pending_close_tab.take()
                        && let Some(idx) = ws.tabs.iter().position(|t| t.info.id == id)
                    {
                        closed = Some((idx, ws.tabs.len()));
                        ws.close_tab(io, idx);
                        ws.ensure_project_terminal(io);
                    }
                });
                if let Some((idx, old_len)) = closed {
                    self.dehover_after_tab_close(
                        HoverId::TermTabItem,
                        HoverId::TermTabClose,
                        idx,
                        old_len,
                    );
                }
            }
            Message::TermTabCloseCancel => {
                self.with_focused_project(|ws, _io| {
                    ws.pending_close_tab = None;
                });
            }
            Message::AgentPickerClose => {
                self.with_focused_project(|ws, _io| {
                    ws.agent_picker_open = false;
                });
            }
            Message::AgentPickerSelect(agent) => {
                self.with_focused_project(|ws, io| {
                    ws.agent_picker_open = false;
                    ws.spawn_new_tab(io, agent, None);
                });
            }
            other => dozer_core::log_error!(LOG, "消息被错误路由到 update_term_tabs: {other:?}"),
        }
    }
}
