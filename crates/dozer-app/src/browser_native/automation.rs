//! Browser Use adapter. Only this layer touches native webview handles, on the GUI thread.
use super::*;
use dozer_core::browser_use::{self, BrowserAction, BrowserCommand, BrowserOutcome};
use serde_json::json;

/// 导航回调的失败形态:(错误码, 给用户看的说明)。
type NavigateOutcome = Result<(), (&'static str, String)>;

// Pure tab-state adapter; native operations return None and continue through WebPool.
//
// `navigate` is the engine half of a `Navigate`: on CEF the page lives in the
// engine, and a URL only changed here would leave the tab list and the engine
// disagreeing whenever the panel is off screen. A failed navigation is reported
// instead of a `dispatched` that never happened.
fn apply_tab_action(
    command: &BrowserCommand,
    state: &mut browser::State,
    navigate: &mut dyn FnMut(usize, &str) -> NavigateOutcome,
) -> Option<BrowserOutcome> {
    let error = |code, message| Some(BrowserOutcome::error(command, code, message));
    let tabs = state.browser_tabs();
    if let BrowserAction::ListTabs = command.action {
        return Some(BrowserOutcome::success(
            command,
            json!({
                "tabs": tabs.iter().map(|(id, url, title, active)| json!({
                    "tab_id": id, "url": url, "title": title, "active": active,
                })).collect::<Vec<_>>()
            }),
        ));
    }
    if let BrowserAction::OpenTab { url } = &command.action {
        if !bytehost_webview::browse::allows_browse_navigation(url) {
            return error(
                "navigation_denied",
                "URL is not allowed by the browser navigation policy",
            );
        }
        let id = state.open_browser_tab(url.clone());
        return Some(BrowserOutcome::success(
            command,
            json!({"tab_id": id, "status": "dispatched"}),
        ));
    }
    let tab = command.tab_id.expect("validated explicit tab");
    if !tabs.iter().any(|(id, _, _, _)| *id == tab) {
        return error("tab_not_found", "Tab does not exist in this project");
    }
    match &command.action {
        BrowserAction::SelectTab => {
            state.select_tab_id(tab);
        }
        BrowserAction::CloseTab => {
            state.close_tab_id(tab);
        }
        BrowserAction::Navigate { url } => {
            if !bytehost_webview::browse::allows_browse_navigation(url) {
                return error(
                    "navigation_denied",
                    "URL is not allowed by the browser navigation policy",
                );
            }
            if let Err((code, message)) = navigate(tab, url) {
                return error(code, &message);
            }
            state.navigate_tab_id(tab, url.clone());
        }
        _ => return None,
    }
    Some(BrowserOutcome::success(
        command,
        json!({"tab_id": tab, "status": "dispatched"}),
    ))
}

impl BrowserNative {
    /// Native v2 Browser Use request from the daemon. `state` is the browser
    /// panel of the project the request scoped to: the v2 tab actions change the
    /// tab list, which lives there rather than in the engine.
    #[cfg(feature = "cef-browser")]
    pub(crate) fn run_v2(
        &mut self,
        request: &dozer_core::browser_use::v2::BrowserRequestV2,
        state: Option<&mut browser::State>,
    ) -> Option<dozer_core::browser_use::v2::BrowserResultV2> {
        self.cef.run_v2(request, state)
    }

    #[cfg(not(feature = "cef-browser"))]
    pub(crate) fn run_v2(
        &mut self,
        request: &dozer_core::browser_use::v2::BrowserRequestV2,
        _state: Option<&mut browser::State>,
    ) -> Option<dozer_core::browser_use::v2::BrowserResultV2> {
        Some(dozer_core::browser_use::v2::BrowserResultV2::failure(
            request,
            dozer_core::browser_use::v2::OperationStateV2::Failed,
            dozer_core::browser_use::v2::BrowserErrorV2::new(
                dozer_core::browser_use::v2::ErrorClassV2::UnsupportedCapability,
                "CEF browser backend is not enabled",
            ),
        ))
    }

    /// Context and panel tab id for a v2 target ref, so a v2 navigation can be
    /// mirrored into the owning project's tab list. `None` when the engine does
    /// not know the target.
    #[cfg(feature = "cef-browser")]
    pub(crate) fn tab_for_v2_target(
        &self,
        target: &dozer_core::browser_use::v2::TargetRef,
    ) -> Option<(Context, usize)> {
        self.cef.tab_for_target(&target.target_id)
    }

    #[cfg(not(feature = "cef-browser"))]
    pub(crate) fn tab_for_v2_target(
        &self,
        _target: &dozer_core::browser_use::v2::TargetRef,
    ) -> Option<(Context, usize)> {
        None
    }

    /// `None` means an async DOM callback will complete the command.
    pub(crate) fn automate(
        &mut self,
        command: &BrowserCommand,
        state: &mut browser::State,
        proxy: EventLoopProxy<Message>,
    ) -> Option<BrowserOutcome> {
        let error = |code, message| Some(BrowserOutcome::error(command, code, message));
        if command.expires_at_ms <= browser_use::now_ms() {
            return error("timeout", "Command expired before execution");
        }
        if let Err(message) = browser_use::validate(command.tab_id, &command.action) {
            return error("invalid_params", message);
        }
        #[cfg(feature = "cef-browser")]
        let tab_outcome = {
            let mut navigate = |tab: usize, url: &str| {
                self.cef.navigate_now(tab, url).map_err(|error| match error {
                    cef::NavigateNowError::NotOnScreen => (
                        "panel_not_visible",
                        "The browser panel is not on screen; ask the person to show it, then navigate again"
                            .to_owned(),
                    ),
                    cef::NavigateNowError::Failed(message) => ("navigation_failed", message),
                })
            };
            apply_tab_action(command, state, &mut navigate)
        };
        // Without CEF the page is created when the panel is shown, so a hidden
        // panel needs no engine call: the URL takes effect with the new view.
        #[cfg(not(feature = "cef-browser"))]
        let tab_outcome = apply_tab_action(command, state, &mut |_, _| Ok(()));
        if let Some(outcome) = tab_outcome {
            return Some(outcome);
        }
        #[cfg(feature = "cef-browser")]
        {
            use browser_use::BrowserAction;
            let _ = proxy;
            let tab = command.tab_id.expect("validated explicit tab");
            match &command.action {
                BrowserAction::Observe => self.cef.observe_legacy(command),
                BrowserAction::ObserveV2 => self.cef.observe_v2(command),
                BrowserAction::Click { .. }
                | BrowserAction::Fill { .. }
                | BrowserAction::Scroll { .. } => self.cef.input_legacy(command),
                BrowserAction::ClickRef { .. } | BrowserAction::FillRef { .. } => {
                    self.cef.ref_action(command)
                }
                BrowserAction::Back | BrowserAction::Forward | BrowserAction::Reload => {
                    let action = match &command.action {
                        BrowserAction::Back => browser::NavAction::Back,
                        BrowserAction::Forward => browser::NavAction::Forward,
                        _ => browser::NavAction::Refresh,
                    };
                    self.cef.nav(tab, action);
                    Some(BrowserOutcome::success(
                        command,
                        json!({"tab_id": tab, "status": "dispatched"}),
                    ))
                }
                _ => error(
                    "unsupported_capability",
                    "CEF Browser Use input is not wired yet; engine input and refs are pending T5",
                ),
            }
        }
        #[cfg(not(feature = "cef-browser"))]
        {
            let tab = command.tab_id.expect("validated explicit tab");
            if self.context
                != Some(Context {
                    project_id: Some(command.project_id),
                    home: false,
                })
            {
                return error("context_changed", "Browser context changed; observe again");
            }
            match &command.action {
                BrowserAction::Back | BrowserAction::Forward | BrowserAction::Reload => {
                    // navigate_now does not report a missing view, so check first.
                    if self.pool.with_view(self.generation, tab, |_| ()).is_none() {
                        return error(
                            "browser_unavailable",
                            "Show the browser panel before using this tab",
                        );
                    }
                    self.nav(
                        tab,
                        match command.action {
                            BrowserAction::Back => browser::NavAction::Back,
                            BrowserAction::Forward => browser::NavAction::Forward,
                            _ => browser::NavAction::Refresh,
                        },
                    );
                }
                action => {
                    let Some(script) = browser_use::dom_script(action, command.expires_at_ms)
                    else {
                        return error("unsupported_action", "Unsupported browser operation");
                    };
                    let callback_command = command.clone();
                    let epoch = self.epoch.clone();
                    let generation = self.generation;
                    let dispatched = self.pool.with_view(generation, tab, |view| {
                                view.evaluate_script_with_callback(&script, move |raw| {
                                    let outcome = if epoch.load(Ordering::SeqCst) != generation {
                                        BrowserOutcome::error(&callback_command, "context_changed", "Browser context changed during execution")
                                    } else if callback_command.expires_at_ms <= browser_use::now_ms() {
                                        BrowserOutcome::error(&callback_command, "timeout", "Browser operation completed after its deadline; observe before retrying")
                                    } else {
                                        browser_use::decode_dom_result(&callback_command, &raw)
                                    };
                                    let _ = proxy.send_event(Message::BrowserCommandCompleted(outcome));
                                })
                            });
                    return match dispatched {
                        None => error(
                            "browser_unavailable",
                            "Show the browser panel before using this tab",
                        ),
                        Some(Err(_)) => error(
                            "script_dispatch_failed",
                            "Could not dispatch browser operation",
                        ),
                        Some(Ok(())) => None,
                    };
                }
            }
            Some(BrowserOutcome::success(
                command,
                json!({"tab_id": tab, "status": "dispatched"}),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn command(action: BrowserAction, tab_id: Option<usize>) -> BrowserCommand {
        BrowserCommand {
            request_id: "test".into(),
            project_id: 1,
            tab_id,
            action,
            expires_at_ms: browser_use::now_ms() + 5000,
        }
    }
    #[test]
    fn tab_actions_use_stable_ids_validate_urls_and_preserve_last_tab() {
        let mut state = browser::State::default();
        let denied = command(
            BrowserAction::OpenTab {
                url: "dozer://private".into(),
            },
            None,
        );
        assert_eq!(
            apply_tab_action(&denied, &mut state, &mut |_, _| Ok(()))
                .unwrap()
                .result
                .unwrap_err()
                .code,
            "navigation_denied"
        );
        let open = command(
            BrowserAction::OpenTab {
                url: "https://example.com/".into(),
            },
            None,
        );
        let id = apply_tab_action(&open, &mut state, &mut |_, _| Ok(()))
            .unwrap()
            .result
            .unwrap()["tab_id"]
            .as_u64()
            .unwrap() as usize;
        state.reorder_tab(1, 0);
        let navigate = command(
            BrowserAction::Navigate {
                url: "http://localhost:3000/".into(),
            },
            Some(id),
        );
        assert!(
            apply_tab_action(&navigate, &mut state, &mut |_, _| Ok(()))
                .unwrap()
                .result
                .is_ok()
        );
        assert_eq!(
            state.browser_tabs().iter().find(|t| t.0 == id).unwrap().1,
            "http://localhost:3000/"
        );
        let missing = command(BrowserAction::Observe, Some(999));
        assert_eq!(
            apply_tab_action(&missing, &mut state, &mut |_, _| Ok(()))
                .unwrap()
                .result
                .unwrap_err()
                .code,
            "tab_not_found"
        );
        let observe = command(BrowserAction::Observe, Some(id));
        assert!(apply_tab_action(&observe, &mut state, &mut |_, _| Ok(())).is_none());
        for (id, _, _, _) in state.browser_tabs() {
            assert!(
                apply_tab_action(
                    &command(BrowserAction::CloseTab, Some(id)),
                    &mut state,
                    &mut |_, _| Ok(())
                )
                .unwrap()
                .result
                .is_ok()
            );
        }
        assert_eq!(state.tab_count(), 1);
        assert_eq!(state.browser_tabs()[0].1, "about:blank");
    }

    /// A navigation the engine never received must not report `dispatched`:
    /// the panel would show the new URL while the page stayed on the old one.
    #[test]
    fn a_navigation_that_cannot_reach_the_engine_is_reported_not_dispatched() {
        let mut state = browser::State::default();
        let id = apply_tab_action(
            &command(
                BrowserAction::OpenTab {
                    url: "https://example.com/".into(),
                },
                None,
            ),
            &mut state,
            &mut |_, _| Ok(()),
        )
        .unwrap()
        .result
        .unwrap()["tab_id"]
            .as_u64()
            .unwrap() as usize;

        let navigate = command(
            BrowserAction::Navigate {
                url: "https://example.com/next".into(),
            },
            Some(id),
        );
        let outcome = apply_tab_action(&navigate, &mut state, &mut |_, _| {
            Err((
                "panel_not_visible",
                "The browser panel is not on screen; ask the person to show it, then navigate again"
                    .into(),
            ))
        })
        .unwrap();
        let error = outcome.result.unwrap_err();
        assert_eq!(error.code, "panel_not_visible");
        assert!(error.message.contains("not on screen"));
        // The tab keeps the old URL, so the panel and the engine still agree.
        assert_eq!(
            state
                .browser_tabs()
                .iter()
                .find(|tab| tab.0 == id)
                .unwrap()
                .1,
            "https://example.com/"
        );

        let denied = command(
            BrowserAction::Navigate {
                url: "dozer://private".into(),
            },
            Some(id),
        );
        assert_eq!(
            apply_tab_action(&denied, &mut state, &mut |_, _| Ok(()))
                .unwrap()
                .result
                .unwrap_err()
                .code,
            "navigation_denied"
        );
    }
}
