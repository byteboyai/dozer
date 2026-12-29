//! 打开中的文件在磁盘上变了:决定要不要弹"重新打开"确认框。只看 Files 面板。

use super::*;
use crate::app::app::panel_visible_on_sides;
use crate::i18n::{host_text, host_text_args};
use crate::platform::confirm_overlay::ConfirmTrigger;
use byteui::feedback::dialog::ConfirmDialog;

/// 一个文件页签的身份。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UpdatedTab {
    pub(crate) project: i64,
    pub(crate) tab: usize,
}

/// 眼前的页签 `visible` 是否还该被问到:点过"暂不"的页签只要没离开过就不问。
fn prompt_for(
    visible: Option<UpdatedTab>,
    dismissed: &mut Option<UpdatedTab>,
) -> Option<UpdatedTab> {
    if visible.is_some() && visible == *dismissed {
        return None;
    }
    *dismissed = None;
    visible
}

/// 本框从不抢占别的浮层;已经开着的自己保持。
pub(crate) fn may_open(other_overlay_open: bool, already_open: bool) -> bool {
    already_open || !other_overlay_open
}

impl App {
    pub(crate) fn file_updated_confirm(
        &mut self,
    ) -> Option<(ConfirmTrigger, ConfirmDialog<Message>)> {
        let files_visible = self.current_page != AppPage::Home
            && panel_visible_on_sides(
                self.left_view,
                self.left_collapsed,
                self.right_view,
                self.right_collapsed,
                self.maximized,
                PanelKind::Files,
            );
        let mut pending = None;
        let visible = self
            .active_project_id
            .filter(|_| files_visible)
            .and_then(|project| {
                let pane = &self.active_workspace()?.preview;
                let tab = pane.tabs().get(pane.active_idx())?.id;
                pending = pane.active_pending_update();
                Some(UpdatedTab { project, tab })
            });
        let target = prompt_for(visible, &mut self.file_updated_dismissed)?;
        let (_, file) = pending?;
        let locale = self.locale.active_locale();
        Some((
            ConfirmTrigger::FileUpdated(target),
            ConfirmDialog {
                icon: None,
                content_spacing: 12.0,
                title: host_text("file_updated.title", "File changed on disk", locale),
                description: host_text_args(
                    "file_updated.detail",
                    "\"{file}\" was modified. Reopen the latest version?",
                    locale,
                    &[("file", &file)],
                ),
                confirm_label: host_text("file_updated.reload", "Reopen", locale),
                confirm_color: byteui::theme::color::current().gold,
                confirm_msg: Message::PreviewResult(
                    target.project,
                    PanelKind::Files,
                    dozer_panel_preview::Message::ReloadUpdated(target.tab),
                ),
                cancel_label: host_text("file_updated.later", "Not now", locale),
                cancel_msg: Message::DismissFileUpdated(target),
                close_msg: None,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: UpdatedTab = UpdatedTab { project: 1, tab: 1 };
    const B: UpdatedTab = UpdatedTab { project: 1, tab: 2 };

    #[test]
    fn prompt_shows_once_until_the_tab_is_left() {
        let mut dismissed = Some(A);
        assert_eq!(prompt_for(Some(A), &mut dismissed), None);
        assert_eq!(prompt_for(Some(B), &mut dismissed), Some(B));
        assert_eq!(prompt_for(Some(A), &mut dismissed), Some(A));
    }

    #[test]
    fn leaving_the_panel_forgets_the_dismissal() {
        let mut dismissed = Some(A);
        assert_eq!(prompt_for(None, &mut dismissed), None);
        assert_eq!(dismissed, None);
    }

    #[test]
    fn never_takes_over_another_overlay() {
        assert!(!may_open(true, false));
        assert!(may_open(false, false));
        assert!(may_open(true, true));
    }
}
