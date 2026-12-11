//! `Message::GitLog` 域的消息处理,从 `app/update.rs` 的 `update_inner` 拆出。
//!
//! 只搬运代码:`update_inner` 里原本连续的这一组分支按原顺序、原提前 `return`
//! 语义整体搬进来,外层只留一行路由。

use super::*;

impl App {
    pub(super) fn update_git_log_ui(&mut self, msg: git_log::Message) {
        match msg {
            git_log::Message::ColumnDragStart => {
                // Git Log 三栏布局里左右分割线开始拖拽——扩展发不了 app 级
                // 拖拽消息,由内核代发。
                self.update(Message::ColumnDragStart(Divider::GitLogSplit));
            }
            git_log::Message::RowDragStart => {
                self.update(Message::RowDragStart(RowDivider::GitLogFileDiffSplit));
            }
            git_log::Message::BranchPickerOpen => {
                #[cfg(target_os = "macos")]
                {
                    // macOS:版本选择菜单直接弹原生 NSMenu(与 tab 组下拉/
                    // 文件树分支菜单同款,2026-09-28),选中即转 `BranchSwitch`
                    // 走下方既有 checkout 回路。原生菜单是同步模态的,没有
                    // "先弹层、列表异步落地再填充"的窗口,故首次展开(分支
                    // 列表还没缓存)时直接在主线程同步查一次本地分支——纯
                    // 本地 git refs 读取,毫秒级,可接受。
                    if self.git_log.branches_is_empty()
                        && let Some(repo_path) = self
                            .active_workspace()
                            .and_then(|ws| ws.active_project_path())
                    {
                        let (branches, dirty) = git_log::load_branch_picker_data(&repo_path);
                        git_log::update(
                            &mut self.git_log,
                            git_log::Message::BranchesLoaded(repo_path, branches, dirty),
                            &self.handle,
                            |_| {},
                        );
                    }
                    let (head_branch, branches, dirty) = self.git_log.branch_picker_snapshot();
                    let last_cursor = self.last_cursor;
                    let items = crate::workspace::branch_picker_items(
                        head_branch.as_deref(),
                        &branches,
                        dirty,
                        |name| Message::GitLog(git_log::Message::BranchSwitch(name)),
                    );
                    if let Some(msg) = self.menu_show(items, last_cursor) {
                        self.update(msg);
                    }
                }
                #[cfg(not(target_os = "macos"))]
                {
                    // 非 macOS:iced 弹层兜底——先把"展开"状态位落地(纯状态
                    // 机部分仍走 update),首次展开且还没缓存过分支列表时,
                    // 顺带异步查一次本地分支。
                    let handle = self.handle.clone();
                    let proxy = self.proxy.clone();
                    let emit = move |m| {
                        let _ = proxy.send_event(Message::GitLog(m));
                    };
                    let needs_fetch = self.git_log.branches_is_empty();
                    git_log::update(
                        &mut self.git_log,
                        git_log::Message::BranchPickerOpen,
                        &handle,
                        emit.clone(),
                    );
                    if needs_fetch
                        && let Some(repo_path) = self
                            .active_workspace()
                            .and_then(|ws| ws.active_project_path())
                    {
                        self.handle.spawn(async move {
                            let repo_path2 = repo_path.clone();
                            let (branches, dirty) = tokio::task::spawn_blocking(move || {
                                git_log::load_branch_picker_data(&repo_path2)
                            })
                            .await
                            .unwrap_or_default();
                            emit(git_log::Message::BranchesLoaded(repo_path, branches, dirty));
                        });
                    }
                }
            }
            git_log::Message::BranchSwitch(name) => {
                let Some(repo_path) = self
                    .active_workspace()
                    .and_then(|ws| ws.active_project_path())
                else {
                    return;
                };
                self.git_log.set_branch_switch_pending(true);
                let proxy = self.proxy.clone();
                self.handle.spawn(async move {
                    let repo_path2 = repo_path.clone();
                    let result = tokio::task::spawn_blocking(move || {
                        bytegit::Repo::discover(&repo_path2)
                            .and_then(|repo| repo.checkout_branch(&name))
                            .map_err(|e| {
                                crate::i18n::panel_keyed_args(
                                    git_log::GIT_LOG_OWNER,
                                    "error.branch_switch_failed",
                                    "Failed to switch branch: {err}",
                                    &[("err", e.message())],
                                )
                            })
                    })
                    .await
                    .unwrap_or_else(|e| {
                        Err(crate::i18n::panel_keyed_args(
                            git_log::GIT_LOG_OWNER,
                            "error.branch_switch_failed",
                            "Failed to switch branch: {err}",
                            &[("err", &e.to_string())],
                        ))
                    });
                    let _ = proxy
                        .send_event(Message::GitLog(git_log::Message::BranchSwitchDone(result)));
                });
            }
            git_log::Message::TextInputMenuOpen(target) => {
                self.update(Message::TextInputMenuOpen(crate::app::TextInputTarget {
                    id: target.id,
                    secure: target.secure,
                }));
            }
            msg => {
                if let git_log::Message::Hover(id, h) = msg {
                    self.set_hover(id, h);
                    return;
                }
                // 分支切换成功后(checkout 改了 HEAD/工作区),commit 列表要重拉。
                let is_branch_switch_success =
                    matches!(&msg, git_log::Message::BranchSwitchDone(Ok(())));
                let handle = self.handle.clone();
                let proxy = self.proxy.clone();
                let emit = move |m| {
                    let _ = proxy.send_event(Message::GitLog(m));
                };
                if let Some(next) = git_log::update(&mut self.git_log, msg, &handle, emit.clone()) {
                    self.update(Message::GitLog(next));
                }
                if is_branch_switch_success
                    && let Some(repo_path) = self
                        .active_workspace()
                        .and_then(|ws| ws.active_project_path())
                {
                    let max_count = self.git_log.cache_max_count();
                    git_log::request_refresh(
                        &mut self.git_log,
                        repo_path,
                        max_count,
                        &handle,
                        emit,
                    );
                }
            }
        }
    }
}
