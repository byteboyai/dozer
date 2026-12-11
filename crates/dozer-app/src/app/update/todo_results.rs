//! 从 `app/update.rs` 的 `update_inner` 拆出的一组消息分支。
//!
//! 只搬运代码:分支按原顺序、原提前 `return` 语义整体搬入,外层只留一行路由。
//! 路由用 `m @ (变体 | ...)` 的**pattern**(不是 guard),所以外层 `match` 的
//! 穷尽性仍由编译器守着;这里多了变体而外层没改的话会落到 `_` 并记一条 error。

use super::*;

impl App {
    pub(super) fn update_todo_results(&mut self, message: Message) {
        match message {
            Message::TodoDetailLoaded(project_id, id, nonce, turns) => {
                self.with_project(project_id, move |ws, _io| {
                    if ws.todo.detail_nonce == nonce
                        && ws
                            .todo
                            .detail_open_idx()
                            .and_then(|idx| ws.todo.items().get(idx))
                            .is_some_and(|t| t.id == id)
                    {
                        ws.todo.replace_detail_turns(turns);
                    }
                });
            }
            Message::TodoExecutionLoaded(project_id, id, nonce, result) => {
                self.with_project(project_id, move |ws, _io| {
                    if ws.todo.detail_nonce != nonce
                        || !ws
                            .todo
                            .detail_open_idx()
                            .and_then(|idx| ws.todo.items().get(idx))
                            .is_some_and(|t| t.id == id)
                    {
                        return;
                    }
                    match result {
                        Ok(info) => {
                            ws.todo.detail_processing = info.as_ref().is_some_and(|i| {
                                matches!(
                                    i.status,
                                    dozer_model::TaskExecutionStatus::Running
                                        | dozer_model::TaskExecutionStatus::Queued
                                )
                            });
                            ws.todo.detail_execution = info;
                            ws.todo.detail_execution_error = None;
                        }
                        Err(error) => {
                            ws.todo.detail_processing = false;
                            ws.todo.detail_execution_error = Some(error);
                        }
                    }
                });
            }
            other => dozer_core::log_error!(LOG, "消息被错误路由到 update_todo_results: {other:?}"),
        }
    }
}
