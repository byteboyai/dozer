//! Timer-driven native v2 operations: conditional wait.
//!
//! Both span several GUI ticks, so they live outside the single
//! request/reply `PendingNativeInput` path:
//!
//! * `wait` is a read. It polls a probe script every
//!   [`browser_use::wait::WAIT_POLL_INTERVAL`] and re-queries the locator from
//!   scratch each time, so a DOM that is replaced wholesale is still found.
//! * `drag` is a write. It resolves both ends first and only then paces the
//!   mouse events ([`browser_use::drag::DRAG_EVENT_INTERVAL`] apart). Whatever
//!   stops it after the press releases the button.
//!
//! The decisions (is the condition met, what is the next mouse event, what must
//! be released) are pure and unit-tested in `dozer_browser_use::{wait, drag}`.

use super::*;

use browser_use::v2::{
    BrowserErrorV2, BrowserRequestV2, BrowserResultV2, ErrorClassV2, OperationStateV2, TargetRef,
    WaitConditionV2,
};
use browser_use::wait::{WAIT_POLL_INTERVAL, WaitStep, WaitTick};

/// A `wait` between polls or with a probe in flight.
pub(super) struct PendingNativeWait {
    request: BrowserRequestV2,
    identity: TargetIdentity,
    key: TargetKey,
    target: TargetRef,
    condition: WaitConditionV2,
    deadline: Instant,
    next_poll: Instant,
    /// Isolated-world context for an element condition in a child frame.
    context_id: Option<i64>,
}

/// Remove and return the items that belong to `key`, keeping the rest in order.
fn take_for_key<T>(items: &mut Vec<T>, key: TargetKey, key_of: impl Fn(&T) -> TargetKey) -> Vec<T> {
    let (taken, kept): (Vec<_>, Vec<_>) = std::mem::take(items)
        .into_iter()
        .partition(|item| key_of(item) == key);
    *items = kept;
    taken
}

fn completed(
    request: &BrowserRequestV2,
    target: &TargetRef,
    document_id: Option<String>,
) -> BrowserResultV2 {
    let operation_id: String = request.request_id.clone().into();
    BrowserResultV2 {
        schema_version: browser_use::v2::SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        operation_id: Some(operation_id),
        status: OperationStateV2::Completed,
        target: Some(target.clone()),
        document_id,
        observation: None,
        capture: None,
        tabs: None,
        dialogs: None,
        popups: None,
        diagnostics: None,
        downloads: None,
        frames: None,
        error: None,
        finished_at_ms: Some(browser_use::now_ms()),
    }
}

fn failed(
    request: &BrowserRequestV2,
    status: OperationStateV2,
    class: ErrorClassV2,
    message: &str,
) -> BrowserResultV2 {
    BrowserResultV2::failure(request, status, BrowserErrorV2::new(class, message))
}

/// The page's bounded locator error code as a v2 error class.
fn locator_error_class(code: &str) -> ErrorClassV2 {
    match code {
        "not_interactable" => ErrorClassV2::NotInteractable,
        "ambiguous_target" => ErrorClassV2::AmbiguousTarget,
        "not_found" => ErrorClassV2::TargetUnavailable,
        "stale_snapshot" => ErrorClassV2::StaleDocument,
        "stale_element" => ErrorClassV2::StaleElement,
        "unsupported_element" => ErrorClassV2::UnsupportedCapability,
        _ => ErrorClassV2::Internal,
    }
}

fn evaluate_params(script: &str, context_id: Option<i64>) -> serde_json::Value {
    let mut params = serde_json::json!({
        "expression": script,
        "returnByValue": true,
        "awaitPromise": false,
        "timeout": 1000,
    });
    if let Some(context_id) = context_id {
        params["contextId"] = serde_json::json!(context_id);
    }
    params
}

impl CefBackend {
    fn emit(&self, result: BrowserResultV2) {
        let _ = self.proxy.send_event(Message::BrowserV2ResultReady(result));
    }

    fn target_is_live(&self, identity: &TargetIdentity) -> bool {
        self.targets.values().any(|candidate| candidate == identity)
    }

    // ----- wait ---------------------------------------------------------

    pub(super) fn start_native_wait(
        &mut self,
        request: &BrowserRequestV2,
        condition: &WaitConditionV2,
        timeout_ms: Option<u64>,
    ) -> Option<BrowserResultV2> {
        let fail = |class: ErrorClassV2, message: &str| {
            Some(failed(request, OperationStateV2::Failed, class, message))
        };
        let timeout_ms = timeout_ms.unwrap_or(browser_use::v2::READ_TIMEOUT_MS);
        if timeout_ms == 0 || timeout_ms > browser_use::v2::MAX_COMMAND_TIMEOUT_MS {
            return fail(
                ErrorClassV2::InvalidParams,
                "timeout_ms must be between 1 and 60000",
            );
        }
        let element_target = match condition {
            WaitConditionV2::ElementVisible { target }
            | WaitConditionV2::ElementHidden { target }
            | WaitConditionV2::TextContains { target, .. } => Some(target),
            WaitConditionV2::UrlMatches { .. } | WaitConditionV2::DocumentReady { .. } => None,
        };
        if let WaitConditionV2::DocumentReady { state } = condition
            && !matches!(state.as_str(), "interactive" | "complete")
        {
            return fail(
                ErrorClassV2::InvalidParams,
                "state must be interactive or complete",
            );
        }
        if element_target.is_some_and(|target| {
            matches!(
                target.locator,
                browser_use::v2::LocatorV2::ElementRef { .. }
            )
        }) {
            return fail(
                ErrorClassV2::InvalidParams,
                "wait re-queries the page, so it takes a css, role, label or text locator, not an element ref",
            );
        }
        let (key, identity, _document) = match self.resolve_native_target(request, "waiting") {
            Ok(resolved) => resolved,
            Err((class, message)) => return fail(class, &message),
        };
        let mut context_id = None;
        if let Some(target) = element_target
            && target.frame != "main"
        {
            match self.resolve_action_frame(&key, &identity, &_document, target) {
                Ok((context, _, _)) => context_id = context,
                Err((class, message)) => return fail(class, &message),
            }
        }
        let now = Instant::now();
        let budget = request.deadline_ms.saturating_sub(browser_use::now_ms());
        let deadline = now + Duration::from_millis(timeout_ms.min(budget));
        let target = target_ref_for(&self.instance, &identity);
        // Poll immediately: the condition may already hold.
        self.idle_native_waits.push(PendingNativeWait {
            request: request.clone(),
            identity,
            key,
            target,
            condition: condition.clone(),
            deadline,
            next_poll: now,
            context_id,
        });
        // Drive the first tick right away instead of waiting for the next pump.
        self.poll_native_timed();
        None
    }

    fn send_wait_probe(&mut self, pending: PendingNativeWait) {
        let script = match &pending.condition {
            WaitConditionV2::ElementVisible { target }
            | WaitConditionV2::ElementHidden { target }
            | WaitConditionV2::TextContains { target, .. } => {
                browser_use::wait::element_probe_script(&target.locator)
            }
            WaitConditionV2::UrlMatches { .. } | WaitConditionV2::DocumentReady { .. } => {
                browser_use::wait::PAGE_PROBE_SCRIPT.to_owned()
            }
        };
        let params = evaluate_params(&script, pending.context_id);
        let Some(runtime) = self.runtime.as_ref() else {
            self.emit(failed(
                &pending.request,
                OperationStateV2::Failed,
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized",
            ));
            return;
        };
        match runtime.send_devtools(&pending.identity.target, "Runtime.evaluate", Some(&params)) {
            Ok(id) => {
                self.pending_native_wait.insert(id, pending);
            }
            Err(error) => {
                dozer_core::log_error!(super::super::LOG, "CEF v2 wait probe failed: {error}");
                self.emit(failed(
                    &pending.request,
                    OperationStateV2::Failed,
                    ErrorClassV2::ProviderUnavailable,
                    "Could not poll the page",
                ));
            }
        }
    }

    /// A probe reply: decide the condition, then either finish or sleep.
    pub(super) fn continue_native_wait(&mut self, mut pending: PendingNativeWait, body: &str) {
        let step = match evaluate_payload(body) {
            Ok(payload) => match &pending.condition {
                WaitConditionV2::ElementVisible { .. }
                | WaitConditionV2::ElementHidden { .. }
                | WaitConditionV2::TextContains { .. } => browser_use::wait::element_wait_step(
                    &pending.condition,
                    browser_use::wait::decode_element_probe(&payload),
                ),
                WaitConditionV2::UrlMatches { .. } | WaitConditionV2::DocumentReady { .. } => {
                    match browser_use::wait::decode_page_probe(&payload) {
                        Ok((url, ready)) => {
                            browser_use::wait::page_wait_step(&pending.condition, &url, &ready)
                        }
                        Err(error) => WaitStep::Failed {
                            code: error.code,
                            message: error.message,
                        },
                    }
                }
            },
            // The page is mid-navigation or has no context yet: keep waiting;
            // that is the normal state while an SPA or a redirect settles.
            Err(error) if error.code == "page_not_ready" => WaitStep::Pending,
            Err(error) => WaitStep::Failed {
                code: error.code.to_owned(),
                message: error.message.to_owned(),
            },
        };
        match step {
            WaitStep::Satisfied => {
                let document_id = self.documents.get(&pending.key).cloned();
                self.emit(completed(&pending.request, &pending.target, document_id));
            }
            WaitStep::Pending => {
                pending.next_poll = Instant::now() + WAIT_POLL_INTERVAL;
                self.idle_native_waits.push(pending);
            }
            WaitStep::Failed { code, message } => self.emit(failed(
                &pending.request,
                OperationStateV2::Failed,
                locator_error_class(&code),
                &message,
            )),
        }
    }

    fn expire_wait(&mut self, pending: PendingNativeWait) {
        self.emit(failed(
            &pending.request,
            OperationStateV2::Expired,
            ErrorClassV2::Timeout,
            "The condition did not hold before the timeout",
        ));
    }

    // ----- timer --------------------------------------------------------

    /// Advance every timer-driven operation. Called from `poll`.
    pub(super) fn poll_native_timed(&mut self) {
        let now = Instant::now();

        // Probes in flight past their deadline report timeout now; the late
        // reply is ignored because the id is gone.
        let overdue: Vec<i32> = self
            .pending_native_wait
            .iter()
            .filter(|(_, pending)| now >= pending.deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in overdue {
            if let Some(pending) = self.pending_native_wait.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                self.expire_wait(pending);
            }
        }
        let waits = std::mem::take(&mut self.idle_native_waits);
        for pending in waits {
            if !self.target_is_live(&pending.identity) {
                self.emit(failed(
                    &pending.request,
                    OperationStateV2::Failed,
                    ErrorClassV2::TargetUnavailable,
                    "The tab closed while waiting",
                ));
                continue;
            }
            match browser_use::wait::wait_tick(now, pending.deadline, pending.next_poll) {
                WaitTick::Expired => self.expire_wait(pending),
                WaitTick::PollNow => self.send_wait_probe(pending),
                WaitTick::Sleep => self.idle_native_waits.push(pending),
            }
        }
    }

    /// How soon the GUI must come back to advance a timer-driven operation, or
    /// `None` when nothing is pending. The event loop only wakes on input and on
    /// CEF's own scheduling, so a wait or a paced drag asks for its own ticks.
    pub fn timed_poll_interval(&self) -> Option<Duration> {
        if !self.idle_native_waits.is_empty() || !self.pending_native_wait.is_empty() {
            Some(WAIT_POLL_INTERVAL / 2)
        } else {
            None
        }
    }

    /// Stop every wait on `key`. Waits are reads, so there is no takeover state to end.
    pub(super) fn cancel_timed(&mut self, key: TargetKey, class: ErrorClassV2, message: &str) {
        let wait_ids: Vec<i32> = self
            .pending_native_wait
            .iter()
            .filter(|(_, pending)| pending.key == key)
            .map(|(id, _)| *id)
            .collect();
        for id in wait_ids {
            if let Some(pending) = self.pending_native_wait.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                self.emit(failed(
                    &pending.request,
                    OperationStateV2::Failed,
                    class,
                    message,
                ));
            }
        }
        for pending in take_for_key(&mut self.idle_native_waits, key, |pending| pending.key) {
            self.emit(failed(
                &pending.request,
                OperationStateV2::Failed,
                class,
                message,
            ));
        }
    }
}
