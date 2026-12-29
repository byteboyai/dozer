//! `Message::Ssh` 域的消息处理,从 `app/update.rs` 的 `update_inner` 拆出。
//!
//! 只搬运代码:`update_inner` 里原本连续的这一组分支按原顺序、原提前 `return`
//! 语义整体搬进来,外层只留一行路由。

use super::*;
use std::collections::HashMap;

/// 页签栏交互对宿主的效果。
pub(super) enum TabAction<M> {
    /// 转成一条已有的消息。
    Send(M),
    /// 拖拽开始/结束(隐藏网页、别处松手收尾要用)。
    Dragging(bool),
    Ignore,
}

/// SSH 页签栏事件 → 动作:选中/关闭按页签 ID 转成已有消息(空白占位页签的 × 只是选中它);
/// SSH 页签不支持拖拽换位,`Move` 忽略。
pub(super) fn ssh_tab_action(
    event: byteui::interaction::tab_bar::TabBarEvent<ssh::SshTabKey>,
) -> TabAction<ssh::Message> {
    use byteui::interaction::tab_bar::TabBarEvent;
    match event {
        TabBarEvent::Select(key) => TabAction::Send(match key.tab {
            Some((host_id, kind)) => ssh::Message::SelectSshTab(host_id, kind),
            None => ssh::Message::SelectBlankTab,
        }),
        TabBarEvent::Close(key) => TabAction::Send(match key.tab {
            Some((host_id, kind)) => ssh::Message::CloseSshTab(host_id, kind),
            None => ssh::Message::SelectBlankTab,
        }),
        TabBarEvent::DragStart => TabAction::Dragging(true),
        TabBarEvent::DragEnd => TabAction::Dragging(false),
        TabBarEvent::Move { .. } | TabBarEvent::ContextMenu(_) => TabAction::Ignore,
    }
}

impl App {
    /// 把一条自带 `project_id` 的 SSH 消息落到指定项目(异步结果不能假设
    /// 聚焦项目没变,同 `TestConnectionResult` 的口径)。
    fn ssh_project_event(&mut self, project_id: i64, msg: ssh::Message) {
        self.with_project(project_id, move |ws, io| {
            let handle = io.handle.clone();
            let repo_path = ws
                .project
                .as_ref()
                .map(|p| PathBuf::from(&p.path))
                .unwrap_or_default();
            ssh::update(&mut ws.ssh, msg, project_id, &repo_path, &handle, |_| {});
        });
    }

    pub(super) fn update_ssh_ui(&mut self, msg: ssh::Message) {
        match msg {
            ssh::Message::TestConnectionResult(project_id, host_id, result) => {
                self.ssh_test_connection_result(project_id, host_id, result)
            }
            // 审批「批准并不再询问」:主机按项目存,必须落到消息指名的项目,
            // 而不是聚焦项目(同 `TestConnectionResult` 的 `with_project` 路径)。
            msg @ ssh::Message::AgentAutoApprove { .. } => {
                let Some(project_id) = ssh::message_project(&msg) else {
                    return;
                };
                self.with_project(project_id, move |ws, io| {
                    let handle = io.handle.clone();
                    let repo_path = ws
                        .project
                        .as_ref()
                        .map(|p| PathBuf::from(&p.path))
                        .unwrap_or_default();
                    ssh::update(&mut ws.ssh, msg, project_id, &repo_path, &handle, |_| {});
                });
            }
            ssh::Message::UnknownKeyDetected(project_id, host_id, fingerprint, seen) => {
                self.ssh_unknown_key_detected(project_id, host_id, fingerprint, seen)
            }
            ssh::Message::KeyChanged(project_id, host_id, fingerprint) => {
                self.ssh_key_changed(project_id, host_id, fingerprint)
            }
            msg @ (ssh::Message::TestDraftConnectionResult(project_id, _, _)
            | ssh::Message::DraftUnknownKeyDetected(project_id, _, _, _)
            | ssh::Message::DraftKeyChanged(project_id, _, _)) => {
                self.ssh_project_event(project_id, msg)
            }
            // 点"终端"按钮:与既有 `TestConnection`/其它同步交互消息不同,
            // 这个消息不走 `ssh::update`(它要新建一个 tab,需要 `&mut
            // Workspace` 整体,`ssh::update` 只拿得到 `&mut ws.ssh`)——
            // 拦截在通配 `Message::Ssh(msg)` 之前,直接调 `Workspace::
            // spawn_ssh_tab`。
            ssh::Message::OpenSshTab(host_id, ssh::SshTabKind::Terminal) => {
                // 新 SSH 终端从一开始就用 SSH 面板自己的网格(不是共享终端的
                // 列数)——在闭包里再借 `self` 会与 `with_focused_project` 的
                // `&mut self` 冲突,先取到局变量。
                let ssh_cols = self.ssh_cols;
                let ssh_rows = self.ssh_rows;
                self.with_focused_project(|ws, io| {
                    // 终端 tab 是"一台主机一条常驻连接":还活着就切过去,
                    // 不叠加新连接;断掉的丢弃后重新握手。
                    if !ws.reuse_ssh_terminal(&host_id) {
                        ws.ssh
                            .record_reopen_after_trust(host_id.clone(), ssh::SshTabKind::Terminal);
                        ws.spawn_ssh_tab(io, host_id, ssh_cols, ssh_rows);
                    }
                });
            }
            // Sftp 阶段 3:真实打开一个 SFTP tab(独立连接 + 命令通道)。
            ssh::Message::OpenSshTab(host_id, ssh::SshTabKind::Sftp) => {
                self.with_focused_project(|ws, io| {
                    // 没连上或已经断掉的页签重新建连,而不是切过去看旧错误。
                    if ws.sftp_tabs.get(&host_id).is_some_and(|t| t.connected()) {
                        ws.select_ssh_tab(host_id, ssh::SshTabKind::Sftp);
                    } else {
                        ws.ssh
                            .record_reopen_after_trust(host_id.clone(), ssh::SshTabKind::Sftp);
                        ws.spawn_sftp_tab(io, host_id.clone());
                        ws.select_ssh_tab(host_id, ssh::SshTabKind::Sftp);
                    }
                });
            }
            ssh::Message::CloseSshTab(host_id, kind) => {
                self.with_focused_project(|ws, io| match kind {
                    ssh::SshTabKind::Terminal => ws.close_ssh_tab(io, &host_id, kind),
                    ssh::SshTabKind::Sftp => {
                        ws.sftp_tabs.remove(&host_id);
                        ws.ssh_live.remove(&host_id, kind);
                        if ws.ssh_active.as_ref().map(|(h, k)| (h.as_str(), *k))
                            == Some((host_id.as_str(), ssh::SshTabKind::Sftp))
                        {
                            ws.ssh_active = None; // 简化处理:关掉 SFTP tab 后不自动
                            // 切到其它 tab,和终端 tab 关闭后的
                            // "切到剩下第一个"逻辑不强行统一,
                            // 因为 ssh_tabs/sftp_tabs 是两个不同
                            // 集合,统一切换逻辑收益不大,YAGNI。
                        }
                    }
                });
            }
            ssh::Message::SelectSshTab(host_id, kind) => {
                self.with_focused_project(|ws, _io| {
                    ws.select_ssh_tab(host_id, kind);
                    ws.ssh_tab_overflow_anchor = None;
                });
            }
            // 点固定的"空白"占位 tab:它不对应 `ssh_tabs`/`sftp_tabs` 里
            // 任何一条记录,选中态就是 `ssh_active == None`。
            ssh::Message::SelectBlankTab => {
                self.with_focused_project(|ws, _io| {
                    ws.ssh_active = None;
                    ws.ssh_tab_overflow_anchor = None;
                });
            }
            // 页签栏(byteui `TabBar`)交互:按页签 ID 转成上面几条;SSH 页签不支持
            // 拖拽换位,`Move` 忽略,但拖拽期间仍要告诉主循环(隐藏网页、别处松手收尾)。
            ssh::Message::TabBar(event) => match ssh_tab_action(event) {
                TabAction::Send(msg) => self.update_ssh_ui(msg),
                TabAction::Dragging(on) => self.tab_bar_dragging = on,
                TabAction::Ignore => {}
            },
            ssh::Message::TabOverflowToggle => {
                #[cfg(target_os = "macos")]
                {
                    let last_cursor = self.last_cursor;
                    let items = match self.active_workspace() {
                        Some(ws) => {
                            let mut entries: Vec<(usize, String, bool)> = Vec::new();
                            for (i, tab) in ws.ssh_tabs.iter().enumerate() {
                                let idx = i + 1;
                                let host_id = tab
                                    .info
                                    .id
                                    .strip_prefix("ssh:")
                                    .unwrap_or(&tab.info.id)
                                    .to_string();
                                entries.push((
                                    idx,
                                    tab_title(tab.agent, tab.cwd.as_deref(), &tab.info.name),
                                    ws.ssh_active.as_ref().is_some_and(|(h, k)| {
                                        h == &host_id && *k == ssh::SshTabKind::Terminal
                                    }),
                                ));
                            }
                            for (i, (host_id, _)) in ws.sftp_tabs.iter().enumerate() {
                                let idx = i + 1 + ws.ssh_tabs.len();
                                let label = ws
                                    .ssh
                                    .hosts()
                                    .iter()
                                    .find(|h| &h.id == host_id)
                                    .map(|h| h.name.clone())
                                    .unwrap_or_else(|| host_id.clone());
                                entries.push((
                                    idx,
                                    label,
                                    ws.ssh_active.as_ref()
                                        == Some(&(host_id.clone(), ssh::SshTabKind::Sftp)),
                                ));
                            }
                            let entries = tab_widget::or_blank_entry(
                                entries,
                                crate::i18n::host_text(
                                    "ssh.blank_tab",
                                    "Blank",
                                    self.locale.active_locale(),
                                ),
                            );
                            tab_widget::tab_overflow_items(&entries, |idx| {
                                ssh_tab_overflow_select_message(ws, idx)
                            })
                        }
                        None => Vec::new(),
                    };
                    if let Some(msg) = self.menu_show(items, last_cursor) {
                        self.update(msg);
                    }
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let last_cursor = self.last_cursor;
                    self.with_focused_project(|ws, _io| {
                        ws.ssh_tab_overflow_anchor = if ws.ssh_tab_overflow_anchor.is_some() {
                            None
                        } else {
                            Some(last_cursor)
                        };
                    });
                }
            }
            ssh::Message::TabOverflowDismiss => {
                self.with_focused_project(|ws, _io| {
                    ws.ssh_tab_overflow_anchor = None;
                });
            }
            // SFTP tab 内部交互:按 host_id 路由到 `sftp::route`,真正的
            // 处理逻辑在那边(sftp::Message 有 7+ 个变体,内容又都操作
            // `ws.sftp_tabs`,摊平会让这里的大 match 更难读)。
            ssh::Message::Sftp(ssh::sftp::Message::ContextMenuOpen {
                host_id,
                is_local,
                path,
            }) => {
                #[cfg(target_os = "macos")]
                {
                    // 先落选中态(同 `sftp::route` 的 ContextMenuOpen 分支),
                    // 再同步弹原生菜单,结果经 `Ssh(Sftp(msg))` 回路由。
                    self.with_focused_project(|ws, io| {
                        ssh::sftp::route(
                            &mut ws.sftp_tabs,
                            io,
                            ssh::sftp::Message::ContextMenuOpen {
                                host_id: host_id.clone(),
                                is_local,
                                path: path.clone(),
                            },
                        );
                    });
                    let (x, y) = self.files.last_right_click();
                    let items = ssh::sftp::context_menu_items(
                        &host_id,
                        is_local,
                        self.locale.active_locale(),
                    );
                    if let Some(msg) = self.menu_show(items, (x, y)) {
                        self.update(Message::Ssh(ssh::Message::Sftp(msg)));
                    }
                }
                #[cfg(not(target_os = "macos"))]
                {
                    self.with_focused_project(|ws, io| {
                        ssh::sftp::route(
                            &mut ws.sftp_tabs,
                            io,
                            ssh::sftp::Message::ContextMenuOpen {
                                host_id,
                                is_local,
                                path,
                            },
                        );
                    });
                }
            }
            ssh::Message::Sftp(msg) => {
                self.with_focused_project(|ws, io| {
                    ssh::sftp::route(&mut ws.sftp_tabs, io, msg);
                });
            }
            ssh::Message::SftpEvent(project_id, msg) => {
                deliver_sftp_event(&mut self.projects, project_id, msg)
            }
            // 终端连接失败:先做内核层面的清理(pending/ssh_out_pending
            // 两处暂存——这次连接没能走到 `TabAttached`,不清理会一直占着
            // 这两个 map 的位置),再转给 `ssh::update` 落卡片状态(同
            // `TestConnectionResult` 的路由口径,带显式 project_id,套用
            // 一模一样的 `with_project` 外壳)。
            ssh::Message::TerminalConnectFailed(project_id, host_id, tab_id, err) => {
                self.ssh_terminal_connect_failed(project_id, host_id, tab_id, err)
            }
            ssh::Message::TextInputMenuOpen(target) => {
                self.update(Message::TextInputMenuOpen(crate::app::TextInputTarget {
                    id: target.id,
                    secure: target.secure,
                }));
            }
            msg => {
                if let ssh::Message::Hover(id, h) = msg {
                    self.set_hover(id, h);
                    return;
                }
                self.with_focused_project(|ws, io| {
                    let Some(project) = ws.project.as_ref() else {
                        return;
                    };
                    let project_id = project.id;
                    let repo_path = PathBuf::from(&project.path);
                    let handle = io.handle.clone();
                    let proxy = io.proxy.clone();
                    let emit = move |m| {
                        let _ = proxy.send_event(Message::Ssh(m));
                    };
                    ssh::update(&mut ws.ssh, msg, project_id, &repo_path, &handle, emit);
                });
            }
        }
    }
}

/// 文件传输后台任务的结果:交给发起它的项目,与用户此刻停在哪个项目无关。
fn deliver_sftp_event(
    projects: &mut HashMap<i64, WorkspaceSlot>,
    project_id: i64,
    msg: ssh::sftp::Message,
) {
    let Some(ws) = loaded_workspace_mut(projects, project_id) else {
        return;
    };
    if let ssh::sftp::Message::Connected(_, Err(e)) = &msg {
        ws.ssh.notify_failure(e.clone());
    }
    ssh::sftp::apply(&mut ws.sftp_tabs, msg);
}

#[cfg(test)]
mod tests {
    use super::*;
    use byteui::interaction::tab_bar::TabBarEvent;

    fn key(tab: Option<(&str, ssh::SshTabKind)>) -> ssh::SshTabKey {
        ssh::SshTabKey {
            scope: 3,
            tab: tab.map(|(h, k)| (h.to_string(), k)),
        }
    }

    #[test]
    fn ssh_tab_events_map_to_the_existing_messages() {
        let host = Some(("h1", ssh::SshTabKind::Sftp));
        assert!(matches!(
            ssh_tab_action(TabBarEvent::Select(key(host))),
            TabAction::Send(ssh::Message::SelectSshTab(h, ssh::SshTabKind::Sftp)) if h == "h1"
        ));
        assert!(matches!(
            ssh_tab_action(TabBarEvent::Close(key(host))),
            TabAction::Send(ssh::Message::CloseSshTab(h, ssh::SshTabKind::Sftp)) if h == "h1"
        ));
        // 空白占位页签:选中和 × 都只是选中它。
        for event in [
            TabBarEvent::Select(key(None)),
            TabBarEvent::Close(key(None)),
        ] {
            assert!(matches!(
                ssh_tab_action(event),
                TabAction::Send(ssh::Message::SelectBlankTab)
            ));
        }
    }

    #[test]
    fn ssh_tab_drag_is_tracked_but_never_reorders() {
        assert!(matches!(
            ssh_tab_action(TabBarEvent::DragStart),
            TabAction::Dragging(true)
        ));
        assert!(matches!(
            ssh_tab_action(TabBarEvent::DragEnd),
            TabAction::Dragging(false)
        ));
        assert!(matches!(
            ssh_tab_action(TabBarEvent::Move {
                id: key(None),
                to: 1
            }),
            TabAction::Ignore
        ));
    }

    #[test]
    fn a_transfer_result_reaches_the_project_that_started_it() {
        let loaded = || {
            let mut ws = Workspace::empty_for_project_placeholder();
            ws.sftp_tabs.insert(
                "h".into(),
                ssh::sftp::SftpTabState::new("h".into(), "/tmp".into(), "/r".into()),
            );
            WorkspaceSlot::Loaded(Box::new(ws))
        };
        let mut projects = HashMap::from([(1, loaded()), (2, loaded())]);
        let transfer = ssh::sftp::Transfer::Upload {
            local: "/tmp/f".into(),
            remote_dir: "/r".into(),
        };
        let conflict = Ok(ssh::sftp::Outcome::Conflict { name: "f".into() });
        let result = ssh::sftp::Message::TransferResult("h".into(), transfer, conflict);
        deliver_sftp_event(&mut projects, 2, result);
        let waiting = |id| {
            let WorkspaceSlot::Loaded(ws) = &projects[&id] else {
                unreachable!()
            };
            ws.sftp_tabs["h"].overwrite.len()
        };
        assert_eq!((waiting(1), waiting(2)), (0, 1));
    }
}
