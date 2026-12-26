//! 独立浮层/提示层子窗口的事件处理,从 `platform/window_events.rs` 的
//! `window_event` 里拆出。
//!
//! 每个浮层都是独立原生窗口,各自有 `WindowId`;`window_event` 开头依次问它们
//! "这个事件是你的吗",命中就整体交给这里并提前返回,不干扰主窗口那条长分支。
//! 只搬运代码:块内语句、提前 `return` 与 `sync_*` 收口顺序都原样保留。
//!
//! 注意:主窗口事件尾部那串 `sync_previews → apply_pending_focus →
//! apply_pending_zoom_toggle → …` 收口仍留在 `window_event` 里,不下沉到这里
//! (否则主窗口分支的提前 `return` 会跳过收口)。

use super::*;

impl Runner {
    /// `search_overlay` 窗口自己那份 `WindowId` 的事件:命中原语在
    /// [`Runner::window_event`] 里提前返回,不干扰主窗口分支。
    pub(super) fn try_search_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            app,
            overlay_frames,
            search_overlay,
            ..
        } = self
            && let Some(overlay) = search_overlay
            && window_id == overlay.window_id()
        {
            #[cfg(target_os = "macos")]
            app.set_menu_window(overlay.window_arc());
            if matches!(event, WindowEvent::RedrawRequested) {
                let owner = overlay.window_arc();
                byteui::feedback::math_curve::with_animation_paused(
                    !owner.has_focus() || owner.is_minimized().unwrap_or(false),
                    || {
                        overlay_frames
                            .track(&owner, std::time::Instant::now(), || overlay.redraw(app))
                    },
                );
            } else if matches!(event, WindowEvent::CloseRequested) {
                self.dispatch(Message::Search(extensions::search::Message::SearchClose));
            } else if let WindowEvent::Focused(focused) = event {
                // 合成 Focused(false) 不计为失焦(见 SearchOverlay::handle_focus)。
                if overlay.handle_focus(*focused) {
                    self.dispatch(Message::Search(extensions::search::Message::SearchClose));
                }
            } else {
                for message in overlay.handle_input(app, event) {
                    self.dispatch(message);
                }
            }
            // 查询框原生右键菜单(剪切/复制/粘贴)选中一项后的合成按键收尾——
            // 主窗口那份等价逻辑(window_event 尾部)建的是 `app.view()`,
            // 查询框已经不在那棵树里,够不着,这扇窗口自己补一遍。上面的
            // `self.dispatch(...)` 需要整个 `self` 的可变借用,跟这里已经
            // 借出去的 `app`/`overlay` 冲突不了(NLL 允许 `app`/`overlay`
            // 在各自分支内"最后一次用"之后释放),但这一步要在 dispatch 循环
            // *之后* 再用一次 `app`,所以在这里重新单独借一次,而不是复用
            // 上面那次借用。
            if let Self::Ready {
                app,
                search_overlay,
                ..
            } = self
                && let Some(overlay) = search_overlay
            {
                overlay.apply_pending_native_menu_edit_key(app);
            }
            // 挑中一条结果(`Message::Search(Pick(hit))`)在 `dispatch` 里
            // 被内核拦截成 `PreviewOpenPath` + `SearchClose`,会新开/切换
            // 预览 webview、设置待聚焦意图——这两件事平时都要靠这三个调用
            // 落地(`user_event`/主窗口 `window_event` 尾部都是这个顺序),
            // overlay 这条分支之前漏调了,新开的预览要等主窗口凑巧被别的
            // 事件触发到这段收尾才会真的显示出来/拿到焦点。
            self.sync_previews();
            self.apply_pending_focus();
            self.apply_pending_zoom_toggle();
            self.apply_pending_preview_find();
            self.apply_pending_editor_commands();
            self.sync_search_overlay(event_loop);
            return true;
        }
        false
    }

    /// `file_history_overlay` 窗口自己那份 `WindowId` 的事件:命中原语在
    /// [`Runner::window_event`] 里提前返回,不干扰主窗口分支。
    pub(super) fn try_file_history_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            app,
            overlay_frames,
            file_history_overlay,
            ..
        } = self
            && let Some(overlay) = file_history_overlay
            && window_id == overlay.window_id()
        {
            #[cfg(target_os = "macos")]
            app.set_menu_window(overlay.window_arc());
            if matches!(event, WindowEvent::RedrawRequested) {
                let owner = overlay.window_arc();
                byteui::feedback::math_curve::with_animation_paused(
                    !owner.has_focus() || owner.is_minimized().unwrap_or(false),
                    || {
                        overlay_frames
                            .track(&owner, std::time::Instant::now(), || overlay.redraw(app))
                    },
                );
            } else if matches!(event, WindowEvent::CloseRequested) {
                self.dispatch(Message::FileHistory(
                    extensions::file_history::Message::Close,
                ));
            } else if let WindowEvent::Focused(focused) = event {
                if overlay.handle_focus(*focused) {
                    self.dispatch(Message::FileHistory(
                        extensions::file_history::Message::Close,
                    ));
                }
            } else {
                for message in overlay.handle_input(app, event) {
                    self.dispatch(message);
                }
            }
            self.sync_file_history_overlay(event_loop);
            return true;
        }
        false
    }

    /// `toast_overlay` 窗口自己那份 `WindowId` 的事件:命中原语在
    /// [`Runner::window_event`] 里提前返回,不干扰主窗口分支。
    pub(super) fn try_toast_overlay(
        &mut self,
        _event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            app, toast_overlay, ..
        } = self
            && let Some(overlay) = toast_overlay
            && window_id == overlay.window_id()
        {
            #[cfg(target_os = "macos")]
            app.set_menu_window(overlay.window_arc());
            if matches!(event, WindowEvent::RedrawRequested) {
                let locale = app.locale.active_locale().to_owned();
                overlay.redraw(app.toast.items(), &locale);
            }
            return true;
        }
        false
    }

    /// `edit_history_overlay` 窗口自己那份 `WindowId` 的事件:命中原语在
    /// [`Runner::window_event`] 里提前返回,不干扰主窗口分支。
    pub(super) fn try_edit_history_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            app,
            overlay_frames,
            edit_history_overlay,
            ..
        } = self
            && let Some(overlay) = edit_history_overlay
            && window_id == overlay.window_id()
        {
            #[cfg(target_os = "macos")]
            app.set_menu_window(overlay.window_arc());
            if matches!(event, WindowEvent::RedrawRequested) {
                let owner = overlay.window_arc();
                byteui::feedback::math_curve::with_animation_paused(
                    !owner.has_focus() || owner.is_minimized().unwrap_or(false),
                    || {
                        overlay_frames
                            .track(&owner, std::time::Instant::now(), || overlay.redraw(app))
                    },
                );
            } else if matches!(event, WindowEvent::CloseRequested) {
                self.dispatch(Message::EditHistory(
                    extensions::edit_history::Message::Close,
                ));
            } else if let WindowEvent::Focused(focused) = event {
                if overlay.handle_focus(*focused) {
                    self.dispatch(Message::EditHistory(
                        extensions::edit_history::Message::Close,
                    ));
                }
            } else {
                for message in overlay.handle_input(app, event) {
                    self.dispatch(message);
                }
            }
            self.sync_edit_history_overlay(event_loop);
            return true;
        }
        false
    }

    /// `project_create_overlay` 窗口自己那份 `WindowId` 的事件:命中原语在
    /// [`Runner::window_event`] 里提前返回,不干扰主窗口分支。
    pub(super) fn try_project_create_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            app,
            overlay_frames,
            project_create_overlay,
            ..
        } = self
            && let Some(overlay) = project_create_overlay
            && window_id == overlay.window_id()
        {
            #[cfg(target_os = "macos")]
            app.set_menu_window(overlay.window_arc());
            if matches!(event, WindowEvent::RedrawRequested) {
                let owner = overlay.window_arc();
                byteui::feedback::math_curve::with_animation_paused(
                    !owner.has_focus() || owner.is_minimized().unwrap_or(false),
                    || {
                        overlay_frames
                            .track(&owner, std::time::Instant::now(), || overlay.redraw(app))
                    },
                );
            } else if matches!(event, WindowEvent::CloseRequested) {
                self.dispatch(Message::ProjectCreate(
                    extensions::project_create::Message::Close,
                ));
            } else {
                // 故意不处理 `WindowEvent::Focused`——本窗口不做失焦关闭
                // (见 `ProjectCreateOverlay` 文档注释),根目录字段要弹
                // 嵌套的 rfd 选择器,那会让本窗口瞬间失焦,若照搬 search/
                // file_history 的失焦关闭逻辑会在用户选目录过程中把整个
                // 表单误关掉。Esc 键的关闭由 `handle_input` 内部拦截,
                // 走的是普通消息返回路径,不需要这里特殊处理。
                for message in overlay.handle_input(app, event) {
                    self.dispatch(message);
                }
            }
            // `handle_input` 上面这一圈 `dispatch` 里可能出现
            // `GoToSettings`(向共享控制器排入 `Create`)——那扇窗口的
            // 生命周期由 `sync_settings_overlay` 单独驱动,这个分支只调
            // 自己的 `sync_project_create_overlay` 的话,新窗口不保证在
            // 这一帧就被建出来(代码评审 finding:GoToSettings doesn't
            // sync new overlay same tick),两个都要跟着 dispatch 后调。
            self.sync_project_create_overlay(event_loop);
            self.sync_settings_overlay(event_loop);
            return true;
        }
        false
    }

    /// `settings_overlay` 窗口自己那份 `WindowId` 的事件:命中原语在
    /// [`Runner::window_event`] 里提前返回,不干扰主窗口分支。
    pub(super) fn try_settings_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            app,
            overlay_frames,
            settings_overlay,
            ..
        } = self
            && let Some(overlay) = settings_overlay
            && window_id == overlay.window_id()
        {
            #[cfg(target_os = "macos")]
            app.set_menu_window(overlay.window_arc());
            if matches!(event, WindowEvent::RedrawRequested) {
                let owner = overlay.window_arc();
                byteui::feedback::math_curve::with_animation_paused(
                    !owner.has_focus() || owner.is_minimized().unwrap_or(false),
                    || {
                        overlay_frames
                            .track(&owner, std::time::Instant::now(), || overlay.redraw(app))
                    },
                );
            } else if matches!(event, WindowEvent::CloseRequested) {
                self.dispatch(Message::Settings(extensions::settings::Message::Close));
            } else {
                // 不接入失焦即关闭:2026-09-27 用户要求"点击窗口以外的地方
                // 不需要关闭窗口",只认 Esc 键 / 显式"关闭"按钮(与"新建
                // 项目"弹窗一致)。Focused 事件直接交给 `handle_input` 走
                // 通用分支即可,不再据此关窗。
                for message in overlay.handle_input(app, event) {
                    self.dispatch(message);
                }
            }
            self.sync_settings_overlay(event_loop);
            return true;
        }
        false
    }

    /// `confirm_overlay` 窗口自己那份 `WindowId` 的事件:命中原语在
    /// [`Runner::window_event`] 里提前返回,不干扰主窗口分支。
    pub(super) fn try_confirm_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            confirm_overlay, ..
        } = self
            && let Some(overlay) = confirm_overlay
            && window_id == overlay.window_id()
        {
            if matches!(event, WindowEvent::RedrawRequested) {
                overlay.redraw();
            } else if matches!(event, WindowEvent::CloseRequested) {
                // 关闭窗口本身不代表业务状态清空——若不发 cancel 消息,
                // 下一帧 `sync_confirm_overlay` 会发现 `desired` 仍是
                // `Some`(业务状态没变)又把它重新建出来,所以这里必须真
                // 发一条 cancel 消息,让触发条件本身归位。
                let cancel = overlay.cancel_message();
                self.dispatch(cancel);
            } else if let WindowEvent::Focused(focused) = event {
                // 合成 Focused(false) 不计为失焦(见 FocusTracker 文档)。
                let should_close = overlay.handle_focus(*focused);
                if should_close {
                    let cancel = overlay.cancel_message();
                    self.dispatch(cancel);
                }
            } else {
                let messages = overlay.handle_input(event);
                for message in messages {
                    self.dispatch(message);
                }
            }
            self.sync_confirm_overlay(event_loop);
            return true;
        }
        false
    }

    /// `approval_overlay` 窗口自己那份 `WindowId` 的事件。与 confirm 不同:
    /// 获焦/失焦**不**产生任何决定(用户可能先去看终端),只有 Esc 与原生
    /// 关闭按钮 = 拒绝。
    pub(super) fn try_approval_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            approval_overlay, ..
        } = self
            && let Some(overlay) = approval_overlay
            && window_id == overlay.window_id()
        {
            if matches!(event, WindowEvent::RedrawRequested) {
                overlay.redraw();
            } else if let Some(message) =
                approval_overlay::window_close_decision(event, overlay.spec().id)
            {
                // 不发消息的话队首仍在,下一帧会把窗口重新建出来。
                self.dispatch(message);
            } else if !matches!(event, WindowEvent::Focused(_)) {
                let messages = overlay.handle_input(event);
                for message in messages {
                    self.dispatch(message);
                }
            }
            self.sync_approval_overlay(event_loop);
            return true;
        }
        false
    }

    /// `database_drivers_overlay` 窗口自己那份 `WindowId` 的事件:命中原语在
    /// [`Runner::window_event`] 里提前返回,不干扰主窗口分支。
    pub(super) fn try_database_drivers_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            app,
            overlay_frames,
            database_drivers_overlay,
            ..
        } = self
            && let Some(overlay) = database_drivers_overlay
            && window_id == overlay.window_id()
        {
            #[cfg(target_os = "macos")]
            app.set_menu_window(overlay.window_arc());
            if matches!(event, WindowEvent::RedrawRequested) {
                let owner = overlay.window_arc();
                byteui::feedback::math_curve::with_animation_paused(
                    !owner.has_focus() || owner.is_minimized().unwrap_or(false),
                    || {
                        overlay_frames
                            .track(&owner, std::time::Instant::now(), || overlay.redraw(app))
                    },
                );
            } else if matches!(event, WindowEvent::CloseRequested) {
                self.dispatch(Message::Database(
                    extensions::database::Message::DriversPopupToggle,
                ));
            } else if let WindowEvent::Focused(focused) = event {
                // 无文本输入、无原生选择器,失焦即关闭不需要吞例外。
                if overlay.handle_focus(*focused) {
                    self.dispatch(Message::Database(
                        extensions::database::Message::DriversPopupToggle,
                    ));
                }
            } else {
                for message in overlay.handle_input(app, event) {
                    self.dispatch(message);
                }
            }
            self.sync_database_drivers_overlay(event_loop);
            return true;
        }
        false
    }

    /// `database_source_overlay` 窗口自己那份 `WindowId` 的事件:命中原语在
    /// [`Runner::window_event`] 里提前返回,不干扰主窗口分支。
    pub(super) fn try_database_source_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            app,
            overlay_frames,
            database_source_overlay,
            ..
        } = self
            && let Some(overlay) = database_source_overlay
            && window_id == overlay.window_id()
        {
            #[cfg(target_os = "macos")]
            app.set_menu_window(overlay.window_arc());
            if matches!(event, WindowEvent::RedrawRequested) {
                let owner = overlay.window_arc();
                byteui::feedback::math_curve::with_animation_paused(
                    !owner.has_focus() || owner.is_minimized().unwrap_or(false),
                    || {
                        overlay_frames
                            .track(&owner, std::time::Instant::now(), || overlay.redraw(app))
                    },
                );
            } else if matches!(event, WindowEvent::CloseRequested) {
                self.dispatch(Message::Database(
                    extensions::database::Message::DraftCancel,
                ));
            } else if let WindowEvent::Focused(focused) = event {
                // 表单内无原生选择器,失焦即关闭(同 settings overlay)。
                if overlay.handle_focus(*focused) {
                    self.dispatch(Message::Database(
                        extensions::database::Message::DraftCancel,
                    ));
                }
            } else {
                for message in overlay.handle_input(app, event) {
                    self.dispatch(message);
                }
            }
            self.sync_database_source_overlay(event_loop);
            return true;
        }
        false
    }

    /// `files_move_overlay` 窗口自己那份 `WindowId` 的事件:命中原语在
    /// [`Runner::window_event`] 里提前返回,不干扰主窗口分支。
    pub(super) fn try_files_move_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            app,
            overlay_frames,
            files_move_overlay,
            ..
        } = self
            && let Some(overlay) = files_move_overlay
            && window_id == overlay.window_id()
        {
            #[cfg(target_os = "macos")]
            app.set_menu_window(overlay.window_arc());
            if matches!(event, WindowEvent::RedrawRequested) {
                let owner = overlay.window_arc();
                byteui::feedback::math_curve::with_animation_paused(
                    !owner.has_focus() || owner.is_minimized().unwrap_or(false),
                    || {
                        overlay_frames
                            .track(&owner, std::time::Instant::now(), || overlay.redraw(app))
                    },
                );
            } else if matches!(event, WindowEvent::CloseRequested) {
                self.dispatch(Message::Files(files::Message::MoveCancel));
            } else {
                // 故意不处理 `WindowEvent::Focused`——本窗口不做失焦关闭:
                // "到目录"旁的 `...` 浏览按钮会同步弹出原生 rfd 目录选择器,
                // 那会让本窗口瞬间失焦,若照搬失焦关闭会在用户选目录过程中
                // 把整个移动表单误关掉(同 `project_create_overlay` 分支的
                // 既有考量)。Esc 键的关闭由 `handle_input` 内部拦截,走普通
                // 消息返回路径,不需要这里特殊处理。
                for message in overlay.handle_input(app, event) {
                    self.dispatch(message);
                }
            }
            self.sync_files_move_overlay(event_loop);
            return true;
        }
        false
    }

    /// `project_scaffold_overlay` 窗口自己那份 `WindowId` 的事件:命中原语在
    /// [`Runner::window_event`] 里提前返回,不干扰主窗口分支。
    pub(super) fn try_project_scaffold_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            app,
            overlay_frames,
            project_scaffold_overlay,
            ..
        } = self
            && let Some(overlay) = project_scaffold_overlay
            && window_id == overlay.window_id()
        {
            #[cfg(target_os = "macos")]
            app.set_menu_window(overlay.window_arc());
            if matches!(event, WindowEvent::RedrawRequested) {
                let owner = overlay.window_arc();
                byteui::feedback::math_curve::with_animation_paused(
                    !owner.has_focus() || owner.is_minimized().unwrap_or(false),
                    || {
                        overlay_frames
                            .track(&owner, std::time::Instant::now(), || overlay.redraw(app))
                    },
                );
            } else if matches!(event, WindowEvent::CloseRequested) {
                self.dispatch(Message::Project(
                    crate::extensions::project::Message::ScaffoldPopupClose,
                ));
            } else {
                for message in overlay.handle_input(app, event) {
                    self.dispatch(message);
                }
            }
            self.sync_project_scaffold_overlay(event_loop);
            return true;
        }
        false
    }

    /// `project_delete_overlay` 窗口自己那份 `WindowId` 的事件:命中原语在
    /// [`Runner::window_event`] 里提前返回,不干扰主窗口分支。
    pub(super) fn try_project_delete_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            app,
            overlay_frames,
            project_delete_overlay,
            ..
        } = self
            && let Some(overlay) = project_delete_overlay
            && window_id == overlay.window_id()
        {
            #[cfg(target_os = "macos")]
            app.set_menu_window(overlay.window_arc());
            if matches!(event, WindowEvent::RedrawRequested) {
                let owner = overlay.window_arc();
                byteui::feedback::math_curve::with_animation_paused(
                    !owner.has_focus() || owner.is_minimized().unwrap_or(false),
                    || {
                        overlay_frames
                            .track(&owner, std::time::Instant::now(), || overlay.redraw(app))
                    },
                );
            } else if matches!(event, WindowEvent::CloseRequested) {
                self.dispatch(Message::Project(
                    crate::extensions::project::Message::DeleteProjectCancel,
                ));
            } else if let WindowEvent::Focused(focused) = event {
                if overlay.handle_focus(*focused) {
                    self.dispatch(Message::Project(
                        crate::extensions::project::Message::DeleteProjectCancel,
                    ));
                }
            } else {
                for message in overlay.handle_input(app, event) {
                    self.dispatch(message);
                }
            }
            self.sync_project_delete_overlay(event_loop);
            return true;
        }
        false
    }

    /// `ssh_host_overlay` 窗口自己那份 `WindowId` 的事件:命中原语在
    /// [`Runner::window_event`] 里提前返回,不干扰主窗口分支。
    pub(super) fn try_ssh_host_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            app,
            overlay_frames,
            ssh_host_overlay,
            ..
        } = self
            && let Some(overlay) = ssh_host_overlay
            && window_id == overlay.window_id()
        {
            #[cfg(target_os = "macos")]
            app.set_menu_window(overlay.window_arc());
            if matches!(event, WindowEvent::RedrawRequested) {
                let owner = overlay.window_arc();
                byteui::feedback::math_curve::with_animation_paused(
                    !owner.has_focus() || owner.is_minimized().unwrap_or(false),
                    || {
                        overlay_frames
                            .track(&owner, std::time::Instant::now(), || overlay.redraw(app))
                    },
                );
            } else if matches!(event, WindowEvent::CloseRequested) {
                self.dispatch(Message::Ssh(extensions::ssh::Message::DraftCancel));
            } else if let WindowEvent::Focused(focused) = event {
                // 表单内无原生选择器,失焦即关闭(同 settings overlay)。
                if overlay.handle_focus(*focused) {
                    self.dispatch(Message::Ssh(extensions::ssh::Message::DraftCancel));
                }
            } else {
                for message in overlay.handle_input(app, event) {
                    self.dispatch(message);
                }
            }
            self.sync_ssh_host_overlay(event_loop);
            return true;
        }
        false
    }

    /// `group_chat_create_overlay` 窗口自己那份 `WindowId` 的事件:命中原语在
    /// [`Runner::window_event`] 里提前返回,不干扰主窗口分支。
    pub(super) fn try_group_chat_create_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            app,
            overlay_frames,
            group_chat_create_overlay,
            ..
        } = self
            && let Some(overlay) = group_chat_create_overlay
            && window_id == overlay.window_id()
        {
            #[cfg(target_os = "macos")]
            app.set_menu_window(overlay.window_arc());
            if matches!(event, WindowEvent::RedrawRequested) {
                let owner = overlay.window_arc();
                byteui::feedback::math_curve::with_animation_paused(
                    !owner.has_focus() || owner.is_minimized().unwrap_or(false),
                    || {
                        overlay_frames
                            .track(&owner, std::time::Instant::now(), || overlay.redraw(app))
                    },
                );
            } else if matches!(event, WindowEvent::CloseRequested) {
                let msg = overlay.cancel_message();
                self.dispatch(msg);
            } else {
                for message in overlay.handle_input(app, event) {
                    self.dispatch(message);
                }
            }
            self.sync_group_chat_create_overlay(event_loop);
            return true;
        }
        false
    }

    /// 任务详情的主题化日历小窗口事件(独立原生窗口,浮在详情 webview 之上)。
    pub(super) fn try_todo_calendar_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        let (hit, messages) = match self {
            Self::Ready {
                todo_detail_overlay,
                ..
            } => {
                if let Some(overlay) = todo_detail_overlay.as_mut()
                    && Some(window_id) == overlay.calendar_window_id()
                {
                    let messages = if matches!(event, WindowEvent::RedrawRequested) {
                        overlay.redraw_calendar();
                        Vec::new()
                    } else {
                        overlay.handle_calendar_input(event)
                    };
                    (true, messages)
                } else {
                    (false, Vec::new())
                }
            }
            _ => (false, Vec::new()),
        };
        if hit {
            for message in messages {
                self.dispatch(message);
            }
            self.sync_todo_detail_overlay(event_loop);
        }
        hit
    }

    /// `todo_detail_overlay` 窗口自己那份 `WindowId` 的事件:命中原语在
    /// [`Runner::window_event`] 里提前返回,不干扰主窗口分支。
    pub(super) fn try_todo_detail_overlay(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: &WindowEvent,
    ) -> bool {
        if let Self::Ready {
            app,
            overlay_frames,
            todo_detail_overlay,
            ..
        } = self
            && let Some(overlay) = todo_detail_overlay
            && window_id == overlay.window_id()
        {
            #[cfg(target_os = "macos")]
            app.set_menu_window(overlay.window_arc());
            if matches!(event, WindowEvent::RedrawRequested) {
                let owner = overlay.window_arc();
                byteui::feedback::math_curve::with_animation_paused(
                    !owner.has_focus() || owner.is_minimized().unwrap_or(false),
                    || {
                        overlay_frames
                            .track(&owner, std::time::Instant::now(), || overlay.redraw(app))
                    },
                );
            } else if matches!(event, WindowEvent::CloseRequested) {
                self.dispatch(Message::Todo(crate::extensions::todo::Message::DetailClose));
            } else if let WindowEvent::Focused(focused) = event {
                // 日历窗口开着时详情失焦是日历经原生窗口抢走焦点造成,不关闭详情;
                // 其余失焦即关闭(同 settings overlay)。
                if *focused {
                    let _ = overlay.handle_focus(true);
                } else if !overlay.calendar_is_open() && overlay.handle_focus(false) {
                    self.dispatch(Message::Todo(crate::extensions::todo::Message::DetailClose));
                }
            } else {
                for message in overlay.handle_input(app, event, event_loop) {
                    self.dispatch(message);
                }
            }
            self.sync_todo_detail_overlay(event_loop);
            return true;
        }
        false
    }
}
