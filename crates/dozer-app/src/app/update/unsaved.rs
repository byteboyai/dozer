//! 有未保存修改时关闭项目 / 退出应用:先问用户,保存成功才继续。
//! 单个页签的关闭确认在预览面板库里(`PreviewPane::ask_before_close`),这里只负责弹框。

use std::time::{Duration, Instant};

use byteui::feedback::dialog::ConfirmDialog;

use super::*;
use crate::i18n::{host_text, host_text_args};

dozer_core::scope!(LOG, module, "preview");

/// 保存迟迟没有结果就放弃关闭,免得很久以后突然退出。
const SAVE_DEADLINE: Duration = Duration::from_secs(10);

/// 正在等用户决定的"关项目 / 退出"。
pub(crate) struct UnsavedExit {
    /// `None` = 退出应用;`Some` = 关这个项目页签。
    closing: Option<i64>,
    /// 当前问的是哪个项目的文件。
    project: i64,
    /// `Some` = 用户选了保存,正在等写盘结果。
    deadline: Option<Instant>,
}

/// 确认框的选项。
#[derive(Debug, Clone, Copy)]
pub enum UnsavedChoice {
    Save,
    Discard,
    Cancel,
}

/// 第三个按钮(不保存):文字与消息。
pub(crate) type ExtraButton = (String, Message);

const PANES: [PanelKind; 2] = [PanelKind::Files, PanelKind::Project];

impl App {
    /// 某项目里有未保存修改的预览页签:(面板, tab id, 能否直接保存)。
    fn dirty_tabs(&self, project: i64) -> Vec<(PanelKind, usize, bool)> {
        let Some(WorkspaceSlot::Loaded(ws)) = self.projects.get(&project) else {
            return Vec::new();
        };
        PANES
            .iter()
            .flat_map(|kind| {
                ws.preview_pane(*kind)
                    .dirty_editor_tabs()
                    .into_iter()
                    .map(|(tab, savable)| (*kind, tab, savable))
            })
            .collect()
    }

    /// 记忆页签里未保存的草稿:(页签 id, 能否直接保存)。
    fn dirty_memory_tabs(&self, project: i64) -> Vec<(u64, bool)> {
        match self.projects.get(&project) {
            Some(WorkspaceSlot::Loaded(ws)) => ws.project_panel.unsaved_memory_tabs(),
            _ => Vec::new(),
        }
    }

    fn has_unsaved(&self, project: i64) -> bool {
        !self.dirty_tabs(project).is_empty() || !self.dirty_memory_tabs(project).is_empty()
    }

    fn first_dirty_project(&self) -> Option<i64> {
        self.active_project_id
            .into_iter()
            .chain(self.project_order.iter().copied())
            .find(|id| self.has_unsaved(*id))
    }

    fn ask_about_exit(&mut self, closing: Option<i64>, project: i64) {
        self.unsaved_exit = Some(UnsavedExit {
            closing,
            project,
            deadline: None,
        });
        // 让用户看得到问的是哪些文件,保存也要在当前项目里做。
        if self.active_project_id != Some(project) {
            self.update_inner(Message::ProjectTabSwitch(project));
        }
    }

    /// 能否现在退出;有未保存修改时弹确认框并返回 `false`。
    pub fn request_quit(&mut self) -> bool {
        match self.first_dirty_project() {
            Some(project) => {
                self.ask_about_exit(None, project);
                false
            }
            None => true,
        }
    }

    /// 用户处理完未保存修改、可以退出了(取走)。
    pub fn take_quit_ready(&mut self) -> bool {
        std::mem::take(&mut self.quit_ready)
    }

    /// 关项目页签前的拦截:返回 `true` 表示先别关。
    pub(crate) fn hold_project_close(&mut self, id: i64) -> bool {
        if !self.has_unsaved(id) {
            return false;
        }
        self.ask_about_exit(Some(id), id);
        true
    }

    pub(crate) fn unsaved_choice(&mut self, choice: UnsavedChoice) {
        let Some(pending) = self.unsaved_exit.take() else {
            return;
        };
        let UnsavedExit {
            closing, project, ..
        } = pending;
        match choice {
            UnsavedChoice::Cancel => {}
            UnsavedChoice::Discard => {
                for (kind, tab, _) in self.dirty_tabs(project) {
                    self.preview_ui_for(
                        Some(project),
                        kind,
                        dozer_panel_preview::Message::CloseDiscard(tab),
                    );
                }
                if let Some(WorkspaceSlot::Loaded(ws)) = self.projects.get_mut(&project) {
                    ws.project_panel.discard_memory_drafts();
                }
                self.continue_exit(closing);
            }
            UnsavedChoice::Save => {
                if self.active_project_id != Some(project) {
                    // 后台项目的页面不在,不能保证写回的是修改后的内容。
                    self.update_inner(Message::ProjectTabSwitch(project));
                    self.unsaved_toast(
                        "unsaved.switched",
                        "Switched to the project with unsaved files. Check them, then close again.",
                    );
                    return;
                }
                let dirty = self.dirty_tabs(project);
                let memory = self.dirty_memory_tabs(project);
                if memory.iter().any(|(_, savable)| !savable) {
                    self.unsaved_toast(
                        "unsaved.rule_draft",
                        "A rule promotion form is still open. Submit or cancel it first.",
                    );
                    return;
                }
                if dirty.iter().any(|(_, _, savable)| !savable) {
                    self.unsaved_toast(
                        "unsaved.cannot_save",
                        "A file changed on disk or is read-only. Resolve it first.",
                    );
                    return;
                }
                if let Some(WorkspaceSlot::Loaded(ws)) = self.projects.get_mut(&project) {
                    for (kind, tab, _) in dirty {
                        ws.preview_pane_mut(kind).queue_save(tab);
                    }
                }
                if !memory.is_empty() {
                    self.update_project_ui(dozer_panel_project::Message::MemorySaveDrafts);
                }
                self.unsaved_exit = Some(UnsavedExit {
                    closing,
                    project,
                    deadline: Some(Instant::now() + SAVE_DEADLINE),
                });
            }
        }
    }

    /// 保存中的关闭:全部写盘了就继续,超时就放弃。每次处理完消息后调用。
    pub(crate) fn advance_unsaved_exit(&mut self) {
        let Some((closing, project, deadline)) = self
            .unsaved_exit
            .as_ref()
            .and_then(|p| Some((p.closing, p.project, p.deadline?)))
        else {
            return;
        };
        let memory_failed = match self.projects.get_mut(&project) {
            Some(WorkspaceSlot::Loaded(ws)) => ws.project_panel.take_memory_save_failed(),
            _ => false,
        };
        if memory_failed {
            self.unsaved_exit = None;
            self.unsaved_toast(
                "unsaved.save_failed",
                "Saving did not finish, so nothing was closed.",
            );
        } else if !self.has_unsaved(project) {
            self.unsaved_exit = None;
            self.continue_exit(closing);
        } else if Instant::now() > deadline {
            self.unsaved_exit = None;
            self.unsaved_toast(
                "unsaved.save_failed",
                "Saving did not finish, so nothing was closed.",
            );
        }
    }

    fn continue_exit(&mut self, closing: Option<i64>) {
        match closing {
            Some(id) => self.project_tab_close(id),
            None => {
                if self.request_quit() {
                    self.quit_ready = true;
                }
            }
        }
    }

    fn unsaved_toast(&mut self, key: &str, fallback: &str) {
        let text = dozer_model::LocalizedText::keyed("dozer.host", key, fallback);
        self.push_toast(LOG, toast::Level::Warning, text);
    }

    /// 此刻要显示的未保存确认框:页签关闭优先,其次关项目 / 退出。
    pub(crate) fn unsaved_confirm(&self) -> Option<(ConfirmDialog<Message>, ExtraButton)> {
        let locale = self.locale.active_locale().to_string();
        let project = self.active_project_id?;
        let Some(WorkspaceSlot::Loaded(ws)) = self.projects.get(&project) else {
            return None;
        };
        let tab = PANES.iter().find_map(|kind| {
            let (tab, title) = ws.preview_pane(*kind).close_confirm_tab()?;
            Some((*kind, tab, title))
        });
        let (description, save, discard, cancel) = if let Some((kind, tab, title)) = tab {
            let send = |msg| Message::PreviewResult(project, kind, msg);
            (
                host_text_args(
                    "unsaved.tab_detail",
                    "\"{file}\" has unsaved changes.",
                    &locale,
                    &[("file", &title)],
                ),
                send(dozer_panel_preview::Message::CloseSave(tab)),
                send(dozer_panel_preview::Message::CloseDiscard(tab)),
                send(dozer_panel_preview::Message::CloseCancel),
            )
        } else {
            let pending = self.unsaved_exit.as_ref()?;
            if pending.deadline.is_some() {
                return None;
            }
            let count = (self.dirty_tabs(pending.project).len()
                + self.dirty_memory_tabs(pending.project).len())
            .to_string();
            (
                host_text_args(
                    "unsaved.exit_detail",
                    "{count} item(s) in this project have unsaved changes.",
                    &locale,
                    &[("count", &count)],
                ),
                Message::UnsavedExit(UnsavedChoice::Save),
                Message::UnsavedExit(UnsavedChoice::Discard),
                Message::UnsavedExit(UnsavedChoice::Cancel),
            )
        };
        let colors = byteui::theme::color::current();
        Some((
            ConfirmDialog {
                icon: None,
                title: host_text("unsaved.title", "Save changes?", &locale),
                description,
                cancel_label: host_text("unsaved.cancel", "Cancel", &locale),
                cancel_msg: cancel.clone(),
                confirm_label: host_text("unsaved.save", "Save", &locale),
                confirm_msg: save,
                // 这个框不显示底部「取消」按钮,关闭/取消统一走右上角 ×。
                close_msg: Some(cancel),
                confirm_color: colors.gold,
                content_spacing: 12.0,
            },
            (host_text("unsaved.discard", "Don't save", &locale), discard),
        ))
    }
}
