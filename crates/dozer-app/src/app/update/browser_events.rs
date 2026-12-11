//! 浏览器的 CEF/页面事件分支,从 `app/update.rs` 的 `update_inner` 拆出。
//!
//! 只搬运代码:分支按原顺序、原提前 `return` 语义整体搬入。各分支自带的
//! `#[cfg(feature = "cef-browser")]` 原样保留(所以本文件在两种构建下都只有
//! 该存在的那几支);外层 `match` 用三段路由(cef / not-cef / 恒有)覆盖。

use super::*;

impl App {
    pub(super) fn update_browser_events(&mut self, message: Message) {
        match message {
            #[cfg(feature = "cef-browser")]
            Message::BrowserTakeover(event) => {
                use dozer_core::browser_use::takeover::TakeoverState;
                let state = match event.state {
                    TakeoverState::Idle => browser::AgentState::Idle,
                    TakeoverState::AgentOperating => browser::AgentState::Operating,
                    TakeoverState::AwaitingUser => browser::AgentState::AwaitingUser,
                    TakeoverState::UserTakingOver => browser::AgentState::UserTakingOver,
                };
                if event.context.home {
                    self.home_browser.set_agent_state(event.tab, state);
                } else if let Some(project) = event.context.project_id {
                    self.with_project(project, |ws, _| {
                        ws.browser.set_agent_state(event.tab, state);
                    });
                }
            }
            #[cfg(feature = "cef-browser")]
            Message::BrowserEngineStatus(status) => {
                use crate::browser_native::CefEngineStatus;
                self.browser_engine = match status {
                    CefEngineStatus::Ready => browser::BrowserAvailability::Ready,
                    CefEngineStatus::Unavailable { reason_key, detail } => {
                        browser::BrowserAvailability::Unavailable {
                            reason_key: reason_key.to_owned(),
                            detail,
                            retrying: false,
                        }
                    }
                };
            }
            #[cfg(feature = "cef-browser")]
            Message::BrowserCefEvent(event) => {
                use crate::browser_native::CefPageUpdate;
                let msg = match event.page {
                    CefPageUpdate::Title(title) => browser::Message::TitleLoaded(event.tab, title),
                    CefPageUpdate::Navigated(url) => browser::Message::Loaded(event.tab, url),
                };
                if event.context.home {
                    browser::update(
                        &mut self.home_browser,
                        msg,
                        None,
                        &crate::host_adapters::services::services_for(&self.client).bookmark,
                        &self.handle,
                        |_| {},
                    );
                } else if let Some(project) = event.context.project_id {
                    self.with_project(project, |ws, io| {
                        browser::update(
                            &mut ws.browser,
                            msg,
                            Some(project),
                            &crate::host_adapters::services::services_for(&io.client).bookmark,
                            &io.handle,
                            |_| {},
                        );
                    });
                }
            }
            Message::BrowserTitle(id, title) => {
                let msg = browser::Message::TitleLoaded(id, title);
                if self.is_home() {
                    // 首页全局浏览器:webview 属于 `home_browser`,直接落地。
                    browser::update(
                        &mut self.home_browser,
                        msg,
                        None,
                        &crate::host_adapters::services::services_for(&self.client).bookmark,
                        &self.handle,
                        |_| {},
                    );
                } else {
                    // 工作区浏览器:webview id 落在当前聚焦工作区的 `ws.browser`。
                    self.with_focused_project(|ws, io| {
                        browser::update(
                            &mut ws.browser,
                            msg,
                            ws.project.as_ref().map(|p| p.id),
                            &crate::host_adapters::services::services_for(&io.client).bookmark,
                            &io.handle,
                            |_| {},
                        );
                    });
                }
            }
            Message::BrowserCommandsFetched(_, _)
            | Message::BrowserCommandCompleted(_)
            | Message::BrowserV2RequestsFetched(_, _) => {} // Native dispatch owns Browser Use.
            #[cfg(feature = "cef-browser")]
            Message::BrowserV2ResultReady(_) => {} // Native dispatch owns Browser Use.
            #[cfg(not(feature = "cef-browser"))]
            Message::BrowserWidthMeasured(_) => {} // 原生层在 dispatch 中消费。
            #[cfg(feature = "cef-browser")]
            Message::BrowserCefPump => {} // 原生 CEF 层在 sync_previews 中泵送。
            Message::BrowserNavigated(id, url) => {
                let msg = browser::Message::Loaded(id, url);
                if self.is_home() {
                    browser::update(
                        &mut self.home_browser,
                        msg,
                        None,
                        &crate::host_adapters::services::services_for(&self.client).bookmark,
                        &self.handle,
                        |_| {},
                    );
                } else {
                    self.with_focused_project(|ws, io| {
                        browser::update(
                            &mut ws.browser,
                            msg,
                            ws.project.as_ref().map(|p| p.id),
                            &crate::host_adapters::services::services_for(&io.client).bookmark,
                            &io.handle,
                            |_| {},
                        );
                    });
                }
            }
            Message::BrowserFindShortcut => {
                // 浏览器没在显示就忽略(菜单项只在浏览器的 webview 有焦点时启用,这里再兜一层)。
                let visible = self.is_home()
                    || self.left_view == PanelKind::Web
                    || self.right_view == PanelKind::Web;
                if visible && let Some(state) = self.active_browser_state_mut() {
                    state.open_find_bar();
                }
            }
            Message::BrowserNewWindow(url) => {
                let msg = browser::Message::OpenUrl(url);
                if self.is_home() {
                    browser::update(
                        &mut self.home_browser,
                        msg,
                        None,
                        &crate::host_adapters::services::services_for(&self.client).bookmark,
                        &self.handle,
                        |_| {},
                    );
                } else {
                    self.with_focused_project(|ws, io| {
                        browser::update(
                            &mut ws.browser,
                            msg,
                            ws.project.as_ref().map(|p| p.id),
                            &crate::host_adapters::services::services_for(&io.client).bookmark,
                            &io.handle,
                            |_| {},
                        );
                    });
                }
            }
            #[cfg(feature = "cef-browser")]
            Message::BrowserCefNewWindow { context, url } => {
                use crate::browser_native::{PopupDestination, popup_destination};
                let msg = browser::Message::OpenUrl(url);
                match popup_destination(context) {
                    PopupDestination::Home => browser::update(
                        &mut self.home_browser,
                        msg,
                        None,
                        &crate::host_adapters::services::services_for(&self.client).bookmark,
                        &self.handle,
                        |_| {},
                    ),
                    // A project closed in the meantime has no browser left: dropped.
                    PopupDestination::Project(project_id) => {
                        self.with_project(project_id, |ws, io| {
                            browser::update(
                                &mut ws.browser,
                                msg,
                                Some(project_id),
                                &crate::host_adapters::services::services_for(&io.client).bookmark,
                                &io.handle,
                                |_| {},
                            );
                        })
                    }
                }
            }
            other => {
                dozer_core::log_error!(LOG, "消息被错误路由到 update_browser_events: {other:?}")
            }
        }
    }
}
