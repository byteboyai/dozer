//! 项目生命周期相关的消息分支(删除完成 / 新建项目弹窗),从 `app/update.rs` 的
//! `update_inner` 拆出。只搬运代码:分支按原顺序、原提前 `return` 语义整体搬入。

use super::*;

impl App {
    pub(super) fn update_project_lifecycle(&mut self, message: Message) {
        match message {
            Message::ProjectDeleteDone {
                project_id,
                deregistered,
                errors,
            } => {
                if !errors.is_empty() {
                    self.push_toast(
                        LOG,
                        toast::Level::Warning,
                        dozer_model::LocalizedText::keyed(
                            crate::i18n::HOST_OWNER,
                            "toast.delete_projects_incomplete",
                            "Some projects could not be deleted: {errors}",
                        )
                        .with_arg("errors", errors.join("; ")),
                    );
                }
                // 登记一取消就把这个项目从所有 recent 列表里剪掉——
                // `recent_projects` 只是 `list_projects()` 的快照,删除流程
                // 只改了 dozerd 的 DB,不刷这里的话,首页项目卡/顶栏"＋"菜单/
                // 未打开项目占位列表会继续留着一条已删除的死条目(点它会
                // 报"打开项目失败")。
                if deregistered {
                    self.prune_recent_projects(project_id);
                }
            }

            Message::ProjectCreateOpen => {
                self.project_create = Some(project_create::State::default());
            }
            Message::ProjectCreate(project_create::Message::GoToSettings) => {
                self.project_create = None;
                self.open_settings();
            }
            Message::ProjectCreate(project_create::Message::Done(Ok((
                project,
                recent,
                skip_git_init,
            )))) => {
                self.project_create = None;
                self.project_tab_opened(project, recent, skip_git_init);
            }
            Message::ProjectCreate(msg) => {
                let project = crate::host_adapters::services::services_for(&self.client).project;
                let handle = self.handle.clone();
                let proxy = self.proxy.clone();
                let locale = self.locale.active_locale().to_owned();
                let emit = move |m| {
                    let _ = proxy.send_event(Message::ProjectCreate(m));
                };
                project_create::update(
                    &mut self.project_create,
                    msg,
                    &locale,
                    project,
                    &handle,
                    emit,
                );
            }
            other => {
                dozer_core::log_error!(LOG, "消息被错误路由到 update_project_lifecycle: {other:?}")
            }
        }
    }
}
