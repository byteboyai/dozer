//! `Message::GitLog` 域的消息处理,从 `app/update.rs` 的 `update_inner` 拆出。
//!
//! 只搬运代码:`update_inner` 里原本连续的这一组分支按原顺序、原提前 `return`
//! 语义整体搬进来,外层只留一行路由。

use super::*;

impl App {
    pub(super) fn update_git_log_ui(&mut self, msg: git_log::Message) {
        match msg {
            git_log::Message::ToggleListCollapse => {
                self.update(Message::TogglePanelListCollapse(PanelKind::GitLog));
            }
            git_log::Message::ListCollapseHover(hovered) => {
                self.update(Message::Hover(
                    HoverId::list_collapse(PanelKind::GitLog),
                    hovered,
                ));
            }
            git_log::Message::SendToAgent(commit) => self.git_commit_send_to_agent(commit),
            git_log::Message::ColumnDragStart => {
                // Git Log 三栏布局里左右分割线开始拖拽——扩展发不了 app 级
                // 拖拽消息,由内核代发。
                self.update(Message::ColumnDragStart(Divider::GitLogSplit));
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
                // 快照换了时重算任务标记。任务数据的变化在 `Message::Todo` 那边
                // 触发,重新切进面板时也会补算;点选提交不重算(要读 500 条提交)。
                let refresh_badges = matches!(
                    &msg,
                    git_log::Message::SnapshotLoaded(..) | git_log::Message::RefreshTaskBadges
                );
                if let Some(next) = git_log::update(&mut self.git_log, msg, &handle, emit.clone()) {
                    self.update(Message::GitLog(next));
                }
                self.restore_and_remember_commit();
                if refresh_badges {
                    self.refresh_task_badges();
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

    /// 没有选中时选回上次打开的提交(或第一条),并记下现在选中的。
    fn restore_and_remember_commit(&mut self) {
        let Some(project) = self.active_workspace().and_then(|ws| ws.project.as_ref()) else {
            return;
        };
        let (project_id, repo) = (project.id, std::path::PathBuf::from(&project.path));
        if self.git_log.cache_repo_path() != Some(repo.as_path()) {
            return;
        }
        let remembered = self.last_selection.get(project_id).git_commit;
        if let Some(oid) = self.git_log.default_selection(remembered.as_deref()) {
            self.update(Message::GitLog(git_log::Message::SelectCommit(oid)));
            return;
        }
        if let Some(oid) = self.git_log.selected() {
            self.last_selection
                .update(project_id, |s| s.git_commit = Some(oid.to_hex()));
        }
    }

    /// 后台算当前仓库的"提交 → 任务",结果回给 Git Log。
    pub(crate) fn refresh_task_badges(&mut self) {
        let Some(project) = self.active_workspace().and_then(|ws| ws.project.as_ref()) else {
            return;
        };
        let (project_id, repo) = (project.id, std::path::PathBuf::from(&project.path));
        if self.git_log.cache_repo_path() != Some(repo.as_path()) {
            return;
        }
        let Some(generation) = self.git_log.begin_badge_request() else {
            return;
        };
        let service = crate::host_adapters::services::services_for(&self.client).todo;
        let proxy = self.proxy.clone();
        self.handle.spawn(async move {
            // 没算成也要回一条:否则"正在算"永远不清。
            let badges = async {
                let todos = service.list_todos(project_id).await.ok()?;
                // 旧 dozerd 不认识这个请求:按没有时段处理,提交说明里的编号照样能认。
                let intervals = service
                    .list_project_work_intervals(project_id)
                    .await
                    .unwrap_or_default();
                // 读不到(旧 dozerd)按没有复核处理。
                let reviews = service
                    .list_commit_reviews(project_id, None)
                    .await
                    .unwrap_or_default();
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64);
                let dir = repo.clone();
                tokio::task::spawn_blocking(move || {
                    crate::app::task_badges::collect(&dir, &todos, &intervals, &reviews, now_ms)
                })
                .await
                .ok()
            }
            .await;
            let _ = proxy.send_event(Message::GitLog(git_log::Message::TaskBadgesLoaded(
                repo, generation, badges,
            )));
        });
    }

    pub(super) fn git_commit_content_event(
        &mut self,
        event: git_log::GitCommitWebviewEvent,
        surface: Option<bytehost_core::SurfaceId>,
    ) {
        if !self.git_commit_surface.accepts(surface) {
            dozer_core::log_warn!(git_log::LOG, "拒绝非当前代数的 git-commit-content IPC");
            return;
        }
        if matches!(event, git_log::GitCommitWebviewEvent::Ready) {
            self.git_commit_surface.apply_ready();
            return;
        }
        let handle = self.handle.clone();
        let proxy = self.proxy.clone();
        let emit = move |m| {
            let _ = proxy.send_event(Message::GitLog(m));
        };
        match git_log::route_content_event(&mut self.git_log, event, &handle, emit) {
            Some(git_log::ContentAction::OpenCommit(oid)) => {
                self.update(Message::GitLog(git_log::Message::SelectCommit(oid)));
            }
            Some(git_log::ContentAction::OpenTask(id)) => self.todo_detail_open_by_id(id),
            Some(git_log::ContentAction::SetMode(mode)) => self.apply_git_diff_mode(mode),
            Some(git_log::ContentAction::OpenHistory { commit, path }) => {
                self.git_commit_open_history(commit, &path);
            }
            None => {}
        }
    }

    /// 提交详情里的路径相对仓库根,文件历史要相对项目根的。
    fn git_commit_open_history(&mut self, commit: bytegit::CommitId, path: &str) {
        let Some(project) = self.active_workspace().and_then(|ws| ws.project.as_ref()) else {
            return;
        };
        let (project_id, repo_path) = (project.id, std::path::PathBuf::from(&project.path));
        let relative = crate::extensions::diff_content::open_project_repo(&repo_path)
            .ok()
            .and_then(|repo| {
                repo.project_relative(std::path::Path::new(path))
                    .map(Into::into)
            });
        let Some(file_path) = relative else {
            self.push_toast(
                git_log::LOG,
                toast::Level::Warning,
                crate::i18n::panel_keyed(
                    git_log::GIT_LOG_OWNER,
                    "error.history_outside_project",
                    "This file is outside the project folder",
                ),
            );
            return;
        };
        self.open_file_history(project_id, repo_path, file_path, Some(commit));
    }

    fn apply_git_diff_mode(&mut self, mode: GitDiffMode) {
        if self.shell_layout.git_diff_mode != mode {
            self.shell_layout.git_diff_mode = mode;
            self.spawn_shell_layout_save();
        }
    }
}
