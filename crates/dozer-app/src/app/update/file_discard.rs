//! 文件树/预览页签右键「丢弃改动」:确认框与确认后的后台还原。

use std::path::PathBuf;

use super::*;
use crate::i18n::{host_text, host_text_args};
use byteui::feedback::dialog::ConfirmDialog;

impl App {
    /// 待确认的丢弃;切到别的项目时不显示,切回来还在。
    pub(crate) fn file_discard_confirm(&self) -> Option<ConfirmDialog<Message>> {
        let (project_id, path) = self.file_discard_pending.as_ref()?;
        if self.active_project_id != Some(*project_id) {
            return None;
        }
        let locale = self.locale.active_locale();
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        Some(ConfirmDialog {
            icon: None,
            content_spacing: 12.0,
            title: host_text("file_history.discard", "Discard changes", locale),
            description: host_text_args(
                "file_history.discard_file_confirm",
                "\"{file}\" will be restored to the last commit. Discarded changes cannot be recovered",
                locale,
                &[("file", &file)],
            ),
            confirm_label: host_text("file_history.discard_yes", "Discard", locale),
            confirm_color: byteui::theme::color::current().red,
            confirm_msg: Message::ConfirmFileDiscard,
            cancel_label: host_text("file_history.discard_cancel", "Cancel", locale),
            cancel_msg: Message::CancelFileDiscard,
            close_msg: None,
        })
    }

    pub(super) fn run_file_discard(&mut self) {
        let Some((project_id, path)) = self.file_discard_pending.take() else {
            return;
        };
        let Some(ws) = loaded_workspace_mut(&mut self.projects, project_id) else {
            return;
        };
        let Some(project) = ws.project.as_ref() else {
            return;
        };
        let repo_path = PathBuf::from(&project.path);
        let Ok(file_path) = path.strip_prefix(&repo_path).map(|p| p.to_path_buf()) else {
            return;
        };
        let proxy = self.proxy.clone();
        self.handle.spawn(async move {
            let result = tokio::task::spawn_blocking(move || {
                file_history::discard_changes(&repo_path, &file_path)
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            let _ = proxy.send_event(Message::Files(files::Message::FileDiscardDone(
                project_id, path, result,
            )));
        });
    }
}
