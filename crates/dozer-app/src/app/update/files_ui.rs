//! `Message::Files` 域的消息处理,从 `app/update.rs` 的 `update_inner` 拆出。
//!
//! 只搬运代码:`update_inner` 里原本连续的这一组分支按原顺序、原提前 `return`
//! 语义整体搬进来,外层只留一行路由。

use super::*;

impl App {
    pub(super) fn update_files_ui(&mut self, msg: files::Message) {
        match msg {
            files::Message::CopyPath(path, kind) => {
                let _ = (path, kind); // main.rs 拦截处理写剪贴板,这里维持现状空分支
            }
            files::Message::FileHistoryRollbackPrevious(path) => {
                // 右键"回滚到上一版本":先收起右键菜单,再解析出仓库相对路径,
                // 算上一版本 Oid 并 `rollback_to` 还原(同 `FileHistoryOpen` 在
                // app 层接线的写法,但这里是"一键还原"而非"打开历史浮层")。
                self.files.close_context_menu();
                let Some(project_id) = self.active_project_id else {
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
                let handle = self.handle.clone();
                let proxy = self.proxy.clone();
                let locale = self.locale.active_locale().to_owned();
                handle.spawn(async move {
                    let repo_path2 = repo_path.clone();
                    let file_path2 = file_path.clone();
                    let path2 = path.clone();
                    let locale_task = locale.clone();
                    let result = tokio::task::spawn_blocking(move || {
                        file_history::previous_commit(&repo_path2, &file_path2).and_then(|opt| {
                            match opt {
                                Some(oid) => file_history::rollback_to(
                                    &repo_path2,
                                    &file_path2,
                                    oid,
                                    &locale_task,
                                ),
                                None => Err(crate::i18n::host_text(
                                    "file_history.no_version_to_rollback",
                                    "This file has no version to roll back to",
                                    &locale_task,
                                )),
                            }
                        })
                    })
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));
                    let _ = proxy.send_event(Message::Files(
                        files::Message::FileHistoryRollbackDone(project_id, path2, result),
                    ));
                });
            }

            msg @ (files::Message::StatusesRefreshed(project_id, ..)
            | files::Message::PasteDone(project_id, ..)
            | files::Message::DeleteApplied(project_id, ..)
            | files::Message::OpDone { project_id, .. }
            | files::Message::GitInfoLoaded(project_id, ..)
            | files::Message::BranchSwitchDone(project_id, ..)
            | files::Message::GitInitDone(project_id, ..)
            | files::Message::FileDropDone(project_id, ..)
            | files::Message::OpenWithDefaultDone(project_id, ..)) => {
                self.files_project_message(project_id, msg)
            }

            files::Message::TabReloadFromDisk(path) => {
                // 预览 tab 右键"从磁盘重新加载":先收起菜单,再在两个预览面板里
                // 按路径找出对应 tab,调 `PreviewPane::bump_reload` 重建编辑器/
                // 推进 webview 的 `reload_nonce` 让 webview 重新 `load_url` 读盘
                // 最新内容(原生 editor 档重读磁盘、wry 档换 URL 重载,见
                // `preview.rs::PreviewPane::bump_reload` 文档)。路径同时命中两
                // 个面板的概率极低(同一项目),找到即止。
                self.files.close_context_menu();
                let Some(project_id) = self.active_project_id else {
                    return;
                };
                let Some(ws) = loaded_workspace_mut(&mut self.projects, project_id) else {
                    return;
                };
                if bump_reload_for_path(&mut ws.preview, &path) {
                    return;
                }
                bump_reload_for_path(&mut ws.project_preview, &path);
            }

            files::Message::TabContextMenuCloseTab(_kind, path) => {
                // 预览 tab 右键"关闭":先收起菜单,再在两个预览面板里按路径定位
                // 出对应 tab,调 `PreviewPane::close` 把它关掉(原生 editor 档释放
                // 编辑器、wry 档回收 webview,见 `preview.rs::PreviewPane::close`
                // 文档)。路径同时命中两个面板的概率极低(同一项目),找到即止。
                self.files.close_context_menu();
                let Some(project_id) = self.active_project_id else {
                    return;
                };
                let Some(ws) = loaded_workspace_mut(&mut self.projects, project_id) else {
                    return;
                };
                if let Some(idx) = ws.preview.find_existing_file_tab(&path) {
                    // 有未保存修改时先问用户(同页签 × )。
                    if !ws.preview.ask_before_close(idx) {
                        ws.preview.close(idx);
                    }
                    return;
                }
                if let Some(idx) = ws.project_preview.find_existing_file_tab(&path) {
                    // 有未保存修改时先问用户(同页签 × )。
                    if !ws.project_preview.ask_before_close(idx) {
                        ws.project_preview.close(idx);
                    }
                }
            }

            files::Message::ToolbarHover(target, hovered) => {
                // 文件树工具行 icon 按钮的 hover:本面板不挂 App 的 hover 动画
                // 表,把进入/离开转发成 `HoverId` 由内核统一驱动动画进度。
                let id = match target {
                    files::FilesToolbarTarget::SearchSubmit => {
                        HoverId::search_submit(PanelKind::Files)
                    }
                    files::FilesToolbarTarget::Dotfiles => {
                        HoverId::named(PanelKind::Files, "dotfiles")
                    }
                    files::FilesToolbarTarget::BranchSwitch => {
                        HoverId::named(PanelKind::Files, "branch_switch")
                    }
                };
                self.set_hover(id, hovered);
            }
            files::Message::TextInputMenuOpen(target) => {
                self.update(Message::TextInputMenuOpen(crate::app::TextInputTarget {
                    id: target.id,
                    secure: target.secure,
                }));
            }
            // 树内行被按下:只武装拖拽(供 main.rs 全局松开左键时收尾),
            // **不**立即执行任何点击语义(既不展开/折叠目录,也不打开文件)。
            // 两者都推迟到真正松开、且确认这其实只是一次单击(未越过拖拽
            // 确认阈值)时才在 `TreeDragEnd` 里补做——展开目录会让下方行
            // 布局位移,若按下就立即展开,静止不动的光标可能被 iced 判定成
            // 树内行被按下:只武装 `Pending`(见 `TreeDragPhase` 文档)——
            // `Pending` 期间完全没有任何反应,不挂 `on_move`、不展开目录、
            // 不打开文件。真正推进到 `Dragging`(越过距离+时长两道阈值)由
            // `maybe_confirm_tree_drag` 在每次 `CursorMoved` 时判断(main.rs
            // 调用),不在这里做。
            files::Message::TreeRowPress { path, is_dir } => {
                let press_pos = self.last_cursor;
                if let Some(ws) = self.active_workspace_mut() {
                    ws.files
                        .arm_tree_drag(path, is_dir, press_pos, std::time::Instant::now());
                }
            }
            // 树内拖拽松开左键:main.rs 发这条。`confirmed` 就是"这场拖拽有
            // 没有走到 `Dragging` 阶段"——由 `maybe_confirm_tree_drag` 在
            // 越过阈值那一刻就已经推进过一次,这里直接读结果,不重新算
            // 距离/时长(2026-09 用户实测反馈带诊断日志实锤过纯距离阈值挡
            // 不住 trackpad 快速点按的真实位移,才改成阈值判断只在
            // `Pending → Dragging` 转换时做一次、结果落进状态机里的这个
            // 设计,见 `TreeDragPhase` 文档)。
            files::Message::TreeDragRelease { shift, command } => {
                let confirmed = self
                    .active_workspace()
                    .is_some_and(|ws| ws.files.tree_drag_confirmed());
                self.update(Message::Files(files::Message::TreeDragEnd {
                    confirmed,
                    shift,
                    command,
                }));
            }
            // 树行双击:目录复用 `Message::Toggle` 那条本地消息直接切换展开
            // 态(同点箭头效果),文件跨到 `PreviewOpenPath`——该面板本身
            // 不认识这条消息,见 `files::Message::TreeRowDoubleClick` 文档。
            files::Message::TreeRowDoubleClick { path, is_dir } => {
                if is_dir {
                    self.update(Message::Files(files::Message::Toggle(path)));
                } else {
                    self.preview_open_path(path);
                }
            }
            #[cfg(target_os = "macos")]
            files::Message::BranchPickerOpen => {
                // macOS:文件树 git 底栏的版本选择菜单直接弹原生 NSMenu(与
                // tab 组下拉/git log 面板同款,2026-09-28)——`files::update`
                // 的 app_state 够不到内核 `last_cursor`,故与
                // `GitLog(BranchPickerOpen)` 一样在内核拦截。选中经
                // `Message::Files(BranchSwitch)` 走既有 checkout 回路。iced
                // 弹层只在非 macOS 兜底平台保留。
                let Some(project_id) = self.active_project_id else {
                    return;
                };
                let Some(ws) = loaded_workspace_mut(&mut self.projects, project_id) else {
                    return;
                };
                let items = crate::workspace::branch_picker_items(
                    ws.files.current_branch.as_deref(),
                    &ws.files.git_branches,
                    ws.files.git_dirty(),
                    files::Message::BranchSwitch,
                );
                if let Some(msg) = self.menu_show(items, self.last_cursor) {
                    self.update(Message::Files(msg));
                }
            }
            files::Message::RequestSendToAgentTerminal { is_dir, relative } => {
                // 文件树右键"添加到 Agent 上下文":`files::update` 算出相对路径
                // 后经 `emit` 送回内核,这里按当前 locale 拼模板文本并写进当前
                // 激活的 agent 终端输入框(真正的 PTY 句柄只有内核有)。
                //
                // 先发起落库(异步),再写终端;落库失败不影响粘贴——上下文条会
                // 显示"已发送到终端,但未能记录到上下文列表"(见
                // `agent_context::apply`)。
                let text = files::agent_context_reference_text(
                    &relative,
                    is_dir,
                    self.locale.active_locale(),
                );
                if let Some(project_id) = self.active_project_id {
                    let context =
                        crate::host_adapters::services::services_for(&self.client).context;
                    let handle = self.handle.clone();
                    let proxy = self.proxy.clone();
                    let Some(ws) = self.active_workspace() else {
                        return;
                    };
                    crate::extensions::agent_context::request_add(
                        &ws.agent_context.requests,
                        project_id,
                        is_dir,
                        relative,
                        context,
                        &handle,
                        move |m| {
                            let _ = proxy.send_event(Message::AgentContext(project_id, m));
                        },
                    );
                }
                self.term_paste(terminal::TermTarget::Shared, text);
            }
            msg => {
                let Some(project_id) = self.active_project_id else {
                    return;
                };
                let handle = self.handle.clone();
                let proxy = self.proxy.clone();
                let emit = move |m| {
                    let _ = proxy.send_event(Message::Files(m));
                };
                let external_apps = self.external_apps.clone();
                let locale = self.locale.active_locale().to_string();
                let app_files = &mut self.files;
                let Some(ws) = loaded_workspace_mut(&mut self.projects, project_id) else {
                    return;
                };
                files::update(
                    &mut ws.files,
                    app_files,
                    msg,
                    project_id,
                    &handle,
                    emit,
                    &external_apps,
                    &dozer_panel_files::adapter::FilesCapabilities::all(),
                    &locale,
                );
                let requests = ws.files.take_requests();
                self.run_files_requests(requests);
            }
        }
    }
}
