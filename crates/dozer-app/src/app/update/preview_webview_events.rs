//! 从 `app/update.rs` 的 `update_inner` 拆出的一组消息分支。
//!
//! 只搬运代码:分支按原顺序、原提前 `return` 语义整体搬入,外层只留一行路由。
//! 路由用 `m @ (变体 | ...)` 的**pattern**(不是 guard),所以外层 `match` 的
//! 穷尽性仍由编译器守着;这里多了变体而外层没改的话会落到 `_` 并记一条 error。

use super::*;

impl App {
    pub(super) fn update_preview_webview_events(&mut self, message: Message) {
        match message {
            Message::GitLogDiffWebviewEvent(_binding, event) => {
                if matches!(event.payload, crate::preview::EditorEvent::Ready { .. }) {
                    // 真正的推送发生在 `App::take_git_log_diff_script`(每帧轮询,
                    // 见下),这里只翻状态:webview 刚确认 `__dozer.dispatch`
                    // 已注册,`diff_sent_for` 清空强制下一帧重发一次当前内容
                    // (覆盖"webview 被销毁重建,新实例第一次 ready"的场景)。
                    self.git_log.set_diff_webview_ready(true);
                    self.git_log.clear_diff_sent_for();
                }
                // 其余事件(selection_changed/viewport_changed/...):diff 面板
                // 恒只读、不需要 Agent 跳转/保存,忽略即可。
            }
            Message::FileHistoryDiffWebviewEvent(_binding, event) => {
                if matches!(event.payload, crate::preview::EditorEvent::Ready { .. })
                    && let Some(s) = self.file_history.as_mut()
                {
                    s.set_diff_webview_ready(true);
                }
                // 其余事件忽略,同 GitLogDiffWebviewEvent 的处理。
            }
            Message::EditHistory(msg) => self.edit_history_message(msg),
            Message::EditHistoryDiffWebviewEvent(_binding, event) => {
                if matches!(event.payload, crate::preview::EditorEvent::Ready { .. })
                    && let Some(s) = self.edit_history.as_mut()
                {
                    s.set_diff_webview_ready(true);
                }
            }
            Message::UsageContentWebviewEvent(event, surface) => {
                // 先经共享宿主路由层校验归属:旧代数/未知来源的事件一律丢弃
                // (webview 已销毁重建后,旧实例的在途事件不能写进新实例)。
                if !self.usage_surface.accepts(surface) {
                    dozer_core::log_warn!(
                        LOG,
                        panel = "usage",
                        "拒绝非当前代数的 usage-content IPC"
                    );
                } else if matches!(event, crate::extensions::usage::UsageWebviewEvent::Ready) {
                    // 内置面板走 Ready 握手:推进到 Ready 后下一帧会重发当前内容
                    // (覆盖"webview 被销毁重建,新实例第一次 ready"的场景)。
                    self.usage_surface.apply_ready();
                }
            }
            Message::CodeHealthContentWebviewEvent(event, surface) => {
                use crate::extensions::codehealth::CodeHealthWebviewEvent as Ev;
                // 先经共享宿主路由层校验归属:旧代数/未知来源的事件一律丢弃
                // (webview 已销毁重建后,旧实例的在途事件不能写进新实例)。
                if !self.codehealth_surface.accepts(surface) {
                    dozer_core::log_warn!(
                        LOG,
                        panel = "code_health",
                        "拒绝非当前代数的 codehealth-content IPC"
                    );
                } else {
                    match event {
                        Ev::Ready => self.codehealth_surface.apply_ready(),
                        Ev::ScanRequested => self.code_health_request_scan(),
                        Ev::AnalyzeFinding { id } => self.code_health_analyze_finding(id),
                        Ev::OpenLocation { path, line } => {
                            // webview 内容不可信:拒绝绝对路径与 `..`。
                            if codehealth::is_safe_relative_path(&path) {
                                self.code_health_open_location(path, line);
                            } else {
                                dozer_core::log_warn!(
                                    LOG,
                                    panel = "code_health",
                                    path = %path.display(),
                                    "拒绝 webview 发来的非相对路径跳转"
                                );
                            }
                        }
                        Ev::Failed { reason } => {
                            dozer_core::log_warn!(
                                LOG,
                                panel = "code_health",
                                %reason,
                                "代码健康度内容页渲染失败,回落原生占位"
                            );
                            self.codehealth_webview.set_failed(reason);
                        }
                    }
                }
            }
            Message::TodoContentWebviewEvent(event) => self.todo_content_event(event),
            Message::ReviewTraceWebviewEvent(_event) => {
                self.conversations_message(None, conversations::Message::ReviewTraceLoaded)
            }
            Message::Host(host_event) => self.host_event(host_event),
            Message::Preview(kind, msg) => self.preview_ui(kind, msg),
            Message::PreviewResult(project_id, kind, msg) => {
                self.preview_result(project_id, kind, msg)
            }
            Message::PreviewCommandsFetched(project_id, commands) => {
                self.with_project(project_id, move |ws, io| {
                    for cmd in commands {
                        let outcome = ws.apply_preview_command(&cmd, io);
                        let client = io.client.clone();
                        io.handle.spawn(async move {
                            if let Err(e) = client.report_preview_command_outcome(outcome).await {
                                dozer_core::log_warn!(PREVIEW_LOG, %e, "回报预览命令结果失败");
                            }
                        });
                    }
                });
            }
            Message::Agent(project_id, msg) => {
                self.agent_panel_message(project_id, msg);
            }
            other => dozer_core::log_error!(
                LOG,
                "消息被错误路由到 update_preview_webview_events: {other:?}"
            ),
        }
    }
}
