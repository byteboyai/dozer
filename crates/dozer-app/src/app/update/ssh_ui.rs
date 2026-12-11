//! `Message::Ssh` 域的消息处理,从 `app/update.rs` 的 `update_inner` 拆出。
//!
//! 只搬运代码:`update_inner` 里原本连续的这一组分支按原顺序、原提前 `return`
//! 语义整体搬进来,外层只留一行路由。

use super::*;

impl App {
    pub(super) fn update_ssh_ui(&mut self, msg: ssh::Message) {
        match msg {
            ssh::Message::TestConnectionResult(project_id, host_id, result) => {
                self.ssh_test_connection_result(project_id, host_id, result)
            }
            ssh::Message::UnknownKeyDetected(project_id, host_id, fingerprint, key_bytes) => {
                self.ssh_unknown_key_detected(project_id, host_id, fingerprint, key_bytes)
            }
            ssh::Message::KeyChanged(project_id, host_id, fingerprint) => {
                self.ssh_key_changed(project_id, host_id, fingerprint)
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
                    // 已经开着这台主机的终端 tab 就直接切过去,不重新握手
                    // 连一遍(阶段 3 SFTP 决定"每个 tab 独立新建连接",但
                    // 终端 tab 本来就是"一台主机一条常驻连接",重复点
                    // "终端"图标应该是切换焦点而不是叠加新连接)。
                    let already_open = ws
                        .ssh_tabs
                        .iter()
                        .any(|t| t.info.id.strip_prefix("ssh:") == Some(host_id.as_str()));
                    if already_open {
                        ws.select_ssh_tab(host_id, ssh::SshTabKind::Terminal);
                    } else {
                        ws.ssh.record_reopen_after_trust(host_id.clone());
                        ws.spawn_ssh_tab(io, host_id, ssh_cols, ssh_rows);
                    }
                });
            }
            // Sftp 阶段 3:真实打开一个 SFTP tab(独立连接 + 命令通道)。
            ssh::Message::OpenSshTab(host_id, ssh::SshTabKind::Sftp) => {
                self.with_focused_project(|ws, io| {
                    if ws.sftp_tabs.contains_key(&host_id) {
                        ws.select_ssh_tab(host_id, ssh::SshTabKind::Sftp);
                    } else {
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
                // 占位 tab 的宽度必须与视图里实际渲染的本地化标题一致。
                let blank =
                    crate::i18n::host_text("ssh.blank_tab", "Blank", self.locale.active_locale());
                self.with_focused_project(|ws, _io| {
                    ws.select_ssh_tab(host_id, kind);
                    let mut widths: Vec<f32> = vec![tab_display_width(&blank)];
                    widths.extend(ws.ssh_tabs.iter().map(|t| {
                        tab_display_width(&tab_title(t.agent, t.cwd.as_deref(), &t.info.name))
                    }));
                    widths.extend(ws.sftp_tabs.keys().map(|host_id| {
                        tab_display_width(
                            &ws.ssh
                                .hosts()
                                .iter()
                                .find(|h| &h.id == host_id)
                                .map(|h| h.name.clone())
                                .unwrap_or_else(|| host_id.clone()),
                        )
                    }));
                    let target = match &ws.ssh_active {
                        None => 0,
                        Some((active_host, ssh::SshTabKind::Terminal)) => ws
                            .ssh_tabs
                            .iter()
                            .position(|t| {
                                t.info.id.strip_prefix("ssh:") == Some(active_host.as_str())
                            })
                            .map(|i| i + 1)
                            .unwrap_or(0),
                        Some((active_host, ssh::SshTabKind::Sftp)) => ws
                            .sftp_tabs
                            .keys()
                            .position(|h| h == active_host)
                            .map(|i| i + 1 + ws.ssh_tabs.len())
                            .unwrap_or(0),
                    };
                    ws.ssh_tab_first = byteui::interaction::tab_strip::tab_window_reveal(
                        &widths,
                        4.0,
                        byteui::theme::geometry::tab_bar_avail_px(),
                        ws.ssh_tab_first,
                        target,
                    );
                    ws.ssh_tab_overflow_anchor = None;
                });
            }
            // 点固定的"空白"占位 tab:它不对应 `ssh_tabs`/`sftp_tabs` 里
            // 任何一条记录,选中态就是 `ssh_active == None`。
            ssh::Message::SelectBlankTab => {
                // 占位 tab 的宽度必须与视图里实际渲染的本地化标题一致。
                let blank =
                    crate::i18n::host_text("ssh.blank_tab", "Blank", self.locale.active_locale());
                self.with_focused_project(|ws, _io| {
                    ws.ssh_active = None;
                    let mut widths: Vec<f32> = vec![tab_display_width(&blank)];
                    widths.extend(ws.ssh_tabs.iter().map(|t| {
                        tab_display_width(&tab_title(t.agent, t.cwd.as_deref(), &t.info.name))
                    }));
                    widths.extend(ws.sftp_tabs.keys().map(|host_id| {
                        tab_display_width(
                            &ws.ssh
                                .hosts()
                                .iter()
                                .find(|h| &h.id == host_id)
                                .map(|h| h.name.clone())
                                .unwrap_or_else(|| host_id.clone()),
                        )
                    }));
                    ws.ssh_tab_first = byteui::interaction::tab_strip::tab_window_reveal(
                        &widths,
                        4.0,
                        byteui::theme::geometry::tab_bar_avail_px(),
                        ws.ssh_tab_first,
                        0,
                    );
                    ws.ssh_tab_overflow_anchor = None;
                });
            }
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
