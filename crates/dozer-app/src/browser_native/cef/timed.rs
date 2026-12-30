//! Timer-driven native v2 operations: conditional wait and drag.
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

use bytehost_browser_cef::core::TargetId;

use browser_use::drag::{DRAG_EVENT_INTERVAL, DragEvent, DragEventKind, DragMachine};
use browser_use::v2::{
    ActionTargetV2, BrowserErrorV2, BrowserRequestV2, BrowserResultV2, ErrorClassV2,
    OperationStateV2, TargetRef, WaitConditionV2,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum DragStage {
    LocatingSource,
    LocatingDestination,
    Moving,
}

/// A `drag` resolving its ends or dispatching its mouse events.
pub(super) struct PendingNativeDrag {
    request: BrowserRequestV2,
    identity: TargetIdentity,
    key: TargetKey,
    target: TargetRef,
    to: ActionTargetV2,
    snapshot: String,
    context_id: Option<i64>,
    offset_x: f64,
    offset_y: f64,
    machine: DragMachine,
    stage: DragStage,
    deadline: Instant,
    next_event_at: Instant,
    /// `Input.setInterceptDrags` is on for this drag (see [`set_drag_intercept`]).
    intercepting: bool,
    /// The page started a native HTML5 drag: the engine hands over its payload
    /// instead of starting an OS drag session, and the host plays the drop.
    intercepted: Option<serde_json::Value>,
    dropped: bool,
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

fn dispatch_drag_event(
    runtime: &CefRuntime,
    identity: &TargetIdentity,
    event: &DragEvent,
) -> Result<(), String> {
    let params = serde_json::json!({
        "type": event.kind.cdp_type(),
        "x": event.x,
        "y": event.y,
        "button": event.button(),
        "buttons": event.buttons(),
        "clickCount": if event.kind == DragEventKind::Moved { 0 } else { 1 },
    });
    runtime
        .send_devtools(&identity.target, "Input.dispatchMouseEvent", Some(&params))
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Turn Chromium's drag interception on or off for a page. With it on, a native
/// HTML5 drag started by synthetic mouse events is reported as
/// `Input.dragIntercepted` (with its data) instead of entering the OS drag loop,
/// which never completes for events that did not come from the OS.
fn set_drag_intercept(
    runtime: &CefRuntime,
    identity: &TargetIdentity,
    enabled: bool,
) -> Result<(), String> {
    runtime
        .send_devtools(
            &identity.target,
            "Input.setInterceptDrags",
            Some(&serde_json::json!({ "enabled": enabled })),
        )
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// One `Input.dispatchDragEvent` (`dragEnter`, `dragOver`, `drop`, `dragCancel`).
fn dispatch_drag_data(
    runtime: &CefRuntime,
    identity: &TargetIdentity,
    kind: &str,
    x: f64,
    y: f64,
    data: &serde_json::Value,
) -> Result<(), String> {
    runtime
        .send_devtools(
            &identity.target,
            "Input.dispatchDragEvent",
            Some(&serde_json::json!({ "type": kind, "x": x, "y": y, "data": data })),
        )
        .map(|_| ())
        .map_err(|error| error.to_string())
}

impl CefBackend {
    /// `Input.dragIntercepted` from the page: remember the payload for the drop.
    pub(super) fn note_drag_intercepted(&mut self, target: &TargetId, data: serde_json::Value) {
        if let Some(pending) = self
            .moving_native_drags
            .iter_mut()
            .find(|pending| &pending.identity.target == target && pending.intercepting)
        {
            pending.intercepted = Some(data);
        }
    }

    fn emit(&self, result: BrowserResultV2) {
        let _ = self
            .proxy
            .send_event(Message::BrowserV2ResultReady(Box::new(result)));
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

    // ----- drag ---------------------------------------------------------

    pub(super) fn start_native_drag(
        &mut self,
        request: &BrowserRequestV2,
        from: &ActionTargetV2,
        to: &ActionTargetV2,
    ) -> Option<BrowserResultV2> {
        let fail = |class: ErrorClassV2, message: &str| {
            Some(failed(request, OperationStateV2::Failed, class, message))
        };
        if from.frame != to.frame {
            return fail(
                ErrorClassV2::UnsupportedCapability,
                "Both ends of a drag must be in the same frame",
            );
        }
        let (key, identity, document_id) = match self.resolve_native_target(request, "dragging") {
            Ok(resolved) => resolved,
            Err((class, message)) => return fail(class, &message),
        };
        // Both ends are validated now so a stale ref on either side fails before
        // the first locator evaluation, let alone a mouse event.
        let (context_id, offset_x, offset_y) =
            match self.resolve_action_frame(&key, &identity, &document_id, from) {
                Ok(frame) => frame,
                Err((class, message)) => return fail(class, &message),
            };
        if let Err((class, message)) = self.resolve_action_frame(&key, &identity, &document_id, to)
        {
            return fail(class, &message);
        }
        if self.runtime.is_none() {
            return fail(
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized",
            );
        }
        if !apply_takeover(
            &mut self.takeover,
            &mut self.locks,
            &self.proxy,
            key,
            |tracker| tracker.agent_started(),
        ) {
            return fail(
                ErrorClassV2::UserInterrupted,
                "The person is using this page; observe again before writing",
            );
        }
        super::hold_lock(
            &mut self.locks,
            &self.user_input,
            self.writer_session.as_deref(),
            key,
        );
        let snapshot = self.last_snapshot.get(&key).cloned().unwrap_or_default();
        let target = target_ref_for(&self.instance, &identity);
        let budget = request.deadline_ms.saturating_sub(browser_use::now_ms());
        let now = Instant::now();
        let pending = PendingNativeDrag {
            request: request.clone(),
            identity,
            key,
            target,
            to: to.clone(),
            snapshot,
            context_id,
            offset_x,
            offset_y,
            machine: DragMachine::new(),
            stage: DragStage::LocatingSource,
            deadline: now + Duration::from_millis(budget),
            next_event_at: now,
            intercepting: false,
            intercepted: None,
            dropped: false,
        };
        // Scroll the source into view; the destination is resolved without
        // scrolling afterwards so the source point cannot move.
        let result = self.send_drag_locate(pending, from, None);
        if result.is_some() {
            apply_takeover(
                &mut self.takeover,
                &mut self.locks,
                &self.proxy,
                key,
                |tracker| tracker.agent_finished(),
            );
        }
        result
    }

    /// Ask the page to resolve one end of the drag. `Some` is the failure to
    /// report (nothing was sent); `None` means the reply is pending.
    fn send_drag_locate(
        &mut self,
        pending: PendingNativeDrag,
        end: &ActionTargetV2,
        intent: Option<&str>,
    ) -> Option<BrowserResultV2> {
        let script =
            browser_use::locate::locator_script_for(&end.locator, &pending.snapshot, intent);
        let params = evaluate_params(&script, pending.context_id);
        let Some(runtime) = self.runtime.as_ref() else {
            return Some(failed(
                &pending.request,
                OperationStateV2::Failed,
                ErrorClassV2::ProviderUnavailable,
                "CEF runtime is not initialized",
            ));
        };
        match runtime.send_devtools(&pending.identity.target, "Runtime.evaluate", Some(&params)) {
            Ok(id) => {
                self.pending_native_drag.insert(id, pending);
                None
            }
            Err(error) => {
                dozer_core::log_error!(super::super::LOG, "CEF v2 drag locate failed: {error}");
                Some(failed(
                    &pending.request,
                    OperationStateV2::Failed,
                    ErrorClassV2::ProviderUnavailable,
                    "Could not dispatch the drag",
                ))
            }
        }
    }

    fn finish_drag(&mut self, key: TargetKey, result: BrowserResultV2) {
        apply_takeover(
            &mut self.takeover,
            &mut self.locks,
            &self.proxy,
            key,
            |tracker| tracker.agent_finished(),
        );
        self.emit(result);
    }

    /// A locator reply for one end of a drag.
    pub(super) fn continue_native_drag(&mut self, mut pending: PendingNativeDrag, body: &str) {
        let key = pending.key;
        if Instant::now() >= pending.deadline
            || pending.request.deadline_ms <= browser_use::now_ms()
        {
            let result = failed(
                &pending.request,
                OperationStateV2::Expired,
                ErrorClassV2::Timeout,
                "Drag resolution expired; observe again",
            );
            return self.finish_drag(key, result);
        }
        if !self.target_is_live(&pending.identity) {
            let result = failed(
                &pending.request,
                OperationStateV2::Failed,
                ErrorClassV2::TargetUnavailable,
                "The tab closed before the drag started",
            );
            return self.finish_drag(key, result);
        }
        let payload = match evaluate_payload(body) {
            Ok(payload) => payload,
            Err(error) => {
                let class = if error.code == "page_not_ready" {
                    ErrorClassV2::PageNotReady
                } else {
                    ErrorClassV2::Internal
                };
                let result = failed(
                    &pending.request,
                    OperationStateV2::Failed,
                    class,
                    error.message,
                );
                return self.finish_drag(key, result);
            }
        };
        let located = match browser_use::locate::decode_locator_result(&payload) {
            Ok(located) => located,
            Err(error) => {
                let end = if pending.stage == DragStage::LocatingSource {
                    "source"
                } else {
                    "destination"
                };
                // No mouse event has been dispatched: the page saw nothing.
                let result = failed(
                    &pending.request,
                    OperationStateV2::Failed,
                    locator_error_class(&error.code),
                    &format!("Drag {end}: {}", error.message),
                );
                return self.finish_drag(key, result);
            }
        };
        let (x, y) = (located.x + pending.offset_x, located.y + pending.offset_y);
        match pending.stage {
            DragStage::LocatingSource => {
                pending.machine.on_source_located(x, y);
                pending.stage = DragStage::LocatingDestination;
                let to = pending.to.clone();
                if let Some(result) = self.send_drag_locate(pending, &to, Some("no_scroll")) {
                    self.finish_drag(key, result);
                }
            }
            DragStage::LocatingDestination => {
                if !pending.machine.on_destination_located(x, y) {
                    let result = failed(
                        &pending.request,
                        OperationStateV2::Failed,
                        ErrorClassV2::Internal,
                        "The drag source was lost",
                    );
                    return self.finish_drag(key, result);
                }
                pending.stage = DragStage::Moving;
                pending.next_event_at = Instant::now();
                if let Some(runtime) = self.runtime.as_ref() {
                    match set_drag_intercept(runtime, &pending.identity, true) {
                        Ok(()) => pending.intercepting = true,
                        Err(error) => dozer_core::log_error!(
                            super::super::LOG,
                            "CEF v2 drag interception failed: {error}"
                        ),
                    }
                }
                self.moving_native_drags.push(pending);
                self.poll_native_timed();
            }
            DragStage::Moving => {
                // Moving drags are timer-driven and never wait for a reply.
                self.moving_native_drags.push(pending);
            }
        }
    }

    /// End a drag for any reason: cancel a native drag that was picked up but not
    /// dropped, put the button back up if it is down, and restore normal drag
    /// handling for the page.
    fn release_drag(&self, pending: &mut PendingNativeDrag) {
        if let (Some(data), false, Some(runtime)) = (
            pending.intercepted.as_ref(),
            pending.dropped,
            self.runtime.as_ref(),
        ) {
            let _ = dispatch_drag_data(runtime, &pending.identity, "dragCancel", 0.0, 0.0, data);
            pending.dropped = true;
        }
        if pending.intercepting {
            if let Some(runtime) = self.runtime.as_ref() {
                let _ = set_drag_intercept(runtime, &pending.identity, false);
            }
            pending.intercepting = false;
        }
        if let Some(release) = pending.machine.abort()
            && let Some(runtime) = self.runtime.as_ref()
            && let Err(error) = dispatch_drag_event(runtime, &pending.identity, &release)
        {
            dozer_core::log_error!(super::super::LOG, "CEF v2 drag release failed: {error}");
        }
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
                    "The tab closed or crashed while waiting",
                ));
                continue;
            }
            match browser_use::wait::wait_tick(now, pending.deadline, pending.next_poll) {
                WaitTick::Expired => self.expire_wait(pending),
                WaitTick::PollNow => self.send_wait_probe(pending),
                WaitTick::Sleep => self.idle_native_waits.push(pending),
            }
        }

        let overdue: Vec<i32> = self
            .pending_native_drag
            .iter()
            .filter(|(_, pending)| now >= pending.deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in overdue {
            if let Some(pending) = self.pending_native_drag.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                let key = pending.key;
                let result = failed(
                    &pending.request,
                    OperationStateV2::Expired,
                    ErrorClassV2::Timeout,
                    "Drag resolution expired; observe again",
                );
                self.finish_drag(key, result);
            }
        }
        let drags = std::mem::take(&mut self.moving_native_drags);
        for mut pending in drags {
            let key = pending.key;
            if !self.target_is_live(&pending.identity) {
                let result = failed(
                    &pending.request,
                    OperationStateV2::Failed,
                    ErrorClassV2::TargetUnavailable,
                    "The tab closed during the drag",
                );
                self.finish_drag(key, result);
                continue;
            }
            if now >= pending.deadline || pending.request.deadline_ms <= browser_use::now_ms() {
                // Dispatched input cannot be undone and is never replayed: put
                // the button back up and tell the caller to observe.
                self.release_drag(&mut pending);
                let result = failed(
                    &pending.request,
                    OperationStateV2::UnknownAfterDispatch,
                    ErrorClassV2::UnknownAfterDispatch,
                    "The drag ran out of time after input was sent; observe before retrying",
                );
                self.finish_drag(key, result);
                continue;
            }
            if now < pending.next_event_at {
                self.moving_native_drags.push(pending);
                continue;
            }
            let Some(event) = pending.machine.next_event() else {
                // Everything, including the release, has been dispatched.
                self.release_drag(&mut pending);
                let document_id = self.documents.get(&key).cloned();
                let result = completed(&pending.request, &pending.target, document_id);
                self.finish_drag(key, result);
                continue;
            };
            // A native HTML5 drag never sees the plain release: the engine took the
            // payload, so enter/over/drop the target first, then release.
            if event.kind == DragEventKind::Released
                && !pending.dropped
                && let (Some(data), Some(runtime)) =
                    (pending.intercepted.as_ref(), self.runtime.as_ref())
            {
                for kind in ["dragEnter", "dragOver", "drop"] {
                    if let Err(error) =
                        dispatch_drag_data(runtime, &pending.identity, kind, event.x, event.y, data)
                    {
                        dozer_core::log_error!(
                            super::super::LOG,
                            "CEF v2 drag {kind} failed: {error}"
                        );
                        break;
                    }
                }
                pending.dropped = true;
            }
            let sent = match self.runtime.as_ref() {
                Some(runtime) => dispatch_drag_event(runtime, &pending.identity, &event),
                None => Err("CEF runtime is not initialized".to_owned()),
            };
            if let Err(error) = sent {
                dozer_core::log_error!(super::super::LOG, "CEF v2 drag dispatch failed: {error}");
                self.release_drag(&mut pending);
                let (status, class) = if pending.machine.dispatched_any() {
                    (
                        OperationStateV2::UnknownAfterDispatch,
                        ErrorClassV2::UnknownAfterDispatch,
                    )
                } else {
                    (OperationStateV2::Failed, ErrorClassV2::ProviderUnavailable)
                };
                let result = failed(
                    &pending.request,
                    status,
                    class,
                    "Could not dispatch the drag",
                );
                self.finish_drag(key, result);
                continue;
            }
            if pending.machine.finished() {
                // The release just went out; complete without another tick.
                self.release_drag(&mut pending);
                let document_id = self.documents.get(&key).cloned();
                let result = completed(&pending.request, &pending.target, document_id);
                self.finish_drag(key, result);
                continue;
            }
            pending.next_event_at = now + DRAG_EVENT_INTERVAL;
            self.moving_native_drags.push(pending);
        }
    }

    /// How soon the GUI must come back to advance a timer-driven operation, or
    /// `None` when nothing is pending. The event loop only wakes on input and on
    /// CEF's own scheduling, so a wait or a paced drag asks for its own ticks.
    pub fn timed_poll_interval(&self) -> Option<Duration> {
        // 锁着的页面要定时看发起方的这一轮结束了没有。
        let lock_check = (!self.locks.is_empty()).then(|| Duration::from_millis(500));
        lock_check.into_iter().chain(self.next_timed_poll()).min()
    }

    fn next_timed_poll(&self) -> Option<Duration> {
        if !self.moving_native_drags.is_empty() {
            Some(DRAG_EVENT_INTERVAL)
        } else if !self.idle_native_waits.is_empty()
            || !self.pending_native_wait.is_empty()
            || !self.pending_native_drag.is_empty()
        {
            Some(WAIT_POLL_INTERVAL / 2)
        } else {
            // Nothing in flight: still wake to hide idle background pages.
            self.background_render_wake()
        }
    }

    /// Stop every wait/drag on `key`. A drag that already pressed its button
    /// releases it first; `finish_takeover` also ends the agent-operating state.
    pub(super) fn cancel_timed(
        &mut self,
        key: TargetKey,
        class: ErrorClassV2,
        message: &str,
        finish_takeover: bool,
    ) {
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
        let drag_ids: Vec<i32> = self
            .pending_native_drag
            .iter()
            .filter(|(_, pending)| pending.key == key)
            .map(|(id, _)| *id)
            .collect();
        for id in drag_ids {
            if let Some(pending) = self.pending_native_drag.remove(&id) {
                if let Some(runtime) = &self.runtime {
                    runtime.cancel_devtools(id);
                }
                if finish_takeover {
                    apply_takeover(
                        &mut self.takeover,
                        &mut self.locks,
                        &self.proxy,
                        key,
                        |tracker| tracker.agent_finished(),
                    );
                }
                self.emit(failed(
                    &pending.request,
                    OperationStateV2::Failed,
                    class,
                    message,
                ));
            }
        }
        for mut pending in take_for_key(&mut self.moving_native_drags, key, |pending| pending.key) {
            // The button may be down: always put it back up before reporting.
            self.release_drag(&mut pending);
            if finish_takeover {
                apply_takeover(
                    &mut self.takeover,
                    &mut self.locks,
                    &self.proxy,
                    key,
                    |tracker| tracker.agent_finished(),
                );
            }
            self.emit(failed(
                &pending.request,
                OperationStateV2::Failed,
                class,
                message,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytehost_browser_cef::core::{
        BrowserSessionId, ProfileScope, ProviderVersion, TargetGeneration, TargetId,
    };

    fn key(tab: usize) -> TargetKey {
        TargetKey {
            context: Context {
                project_id: Some(1),
                home: false,
            },
            tab,
        }
    }

    fn wait_for(tab: usize) -> PendingNativeWait {
        let identity = TargetIdentity::new(
            ProviderVersion::new("cef-156.0.30").unwrap(),
            ProfileScope::project("p1").unwrap(),
            BrowserSessionId::new("session-1").unwrap(),
            TargetId::new(format!("target-{tab}")).unwrap(),
            TargetGeneration::new(1),
        );
        let request = BrowserRequestV2 {
            schema_version: browser_use::v2::SCHEMA_VERSION,
            request_id: browser_use::v2::RequestId::new(format!("req-{tab}")).unwrap(),
            scope: browser_use::v2::Scope::Project {
                project: browser_use::v2::ProjectKey::new("p1").unwrap(),
            },
            target: None,
            action: browser_use::v2::ActionV2::TabList,
            deadline_ms: browser_use::now_ms() + 10_000,
            expected_document: None,
            limits: None,
        };
        let now = Instant::now();
        PendingNativeWait {
            request,
            identity,
            key: key(tab),
            target: TargetRef {
                target_id: format!("inst:target-{tab}"),
                generation: 1,
            },
            condition: WaitConditionV2::DocumentReady {
                state: "complete".into(),
            },
            deadline: now + Duration::from_secs(10),
            next_poll: now,
            context_id: None,
        }
    }

    #[test]
    fn wait_is_cancelled_by_takeover() {
        // A takeover on tab 1 stops that tab's wait and leaves other tabs' waits
        // polling; the cancelled wait is removed, so it is never polled again.
        let mut waits = vec![wait_for(1), wait_for(2), wait_for(1)];
        let cancelled = take_for_key(&mut waits, key(1), |pending| pending.key);
        assert_eq!(cancelled.len(), 2);
        assert!(cancelled.iter().all(|pending| pending.key == key(1)));
        assert_eq!(waits.len(), 1);
        assert_eq!(waits[0].key, key(2));
        // Nothing left for that tab: a second takeover event is a no-op.
        assert!(take_for_key(&mut waits, key(1), |pending| pending.key).is_empty());
    }

    #[test]
    fn user_input_cancels_an_inflight_wait_as_user_interrupted() {
        // The cancellation result a takeover hands a wait: a failed operation of
        // class user_interrupted that carries the wait's own request id, so the
        // waiting MCP call returns at once instead of at its deadline.
        let mut waits = vec![wait_for(1), wait_for(2)];
        let cancelled = take_for_key(&mut waits, key(1), |pending| pending.key);
        assert_eq!(cancelled.len(), 1);
        let request = &cancelled[0].request;
        let result = failed(
            request,
            OperationStateV2::Failed,
            ErrorClassV2::UserInterrupted,
            "The person took over the page; observe again before continuing",
        );
        assert_eq!(result.status, OperationStateV2::Failed);
        assert_eq!(result.request_id, request.request_id);
        assert_eq!(result.error.unwrap().class, ErrorClassV2::UserInterrupted);
    }

    #[test]
    fn locator_errors_map_to_v2_classes() {
        assert_eq!(
            locator_error_class("ambiguous_target"),
            ErrorClassV2::AmbiguousTarget
        );
        assert_eq!(
            locator_error_class("not_interactable"),
            ErrorClassV2::NotInteractable
        );
        assert_eq!(locator_error_class("whatever"), ErrorClassV2::Internal);
    }
}
