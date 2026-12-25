//! Group-chat panel host adapter. The state machine, protocol, resources and
//! views live in `dozer-panel-group-chat`; this module keeps only Dozer-facing
//! re-exports plus the original effect tests (which exercise the shared code
//! through Dozer's fake services).
pub use dozer_panel_group_chat::consts::POLL_INTERVAL;
pub use dozer_panel_group_chat::view::{ShellMessage, content_pane, list_pane, summary_row};
pub use dozer_panel_group_chat::{
    GroupChatWebviewEvent, Message, WebviewPushState, WorkspaceState, host, on_activate,
    parse_group_chat_event, poll_if_due, run_effect, update,
};

// 只在测试里经 `crate::extensions::group_chat::` 转发的项:生产代码直接调
// `dozer_panel_group_chat`,不把这些名字拉进二级路径。
#[cfg(test)]
pub use dozer_panel_group_chat::consts::{POLL_BACKOFF, POLL_LIMIT};
#[cfg(test)]
pub use dozer_panel_group_chat::i18n::keyed_args;
#[cfg(test)]
pub use dozer_panel_group_chat::{
    Command, Effect, i18n, select_group, spawn_command, spawn_fetch_messages, spawn_load_groups,
};

dozer_core::scope!(pub(crate) LOG, panel, "group_chat");

/// Protocol re-exports for tests.
#[cfg(test)]
pub mod protocol {
    pub use dozer_panel_group_chat::protocol::*;
}

#[cfg(test)]
mod tests;
