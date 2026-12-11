//! Project-scoped native Browser Use v2 rendezvous.
//!
//! One lock makes expiry, dispatch and completion atomic. Only one request per
//! project is in flight (the GUI executes it on the UI thread); the pending
//! queue is bounded.
use dozer_core::browser_use::now_ms;
use dozer_core::browser_use::v2::{
    BrowserErrorV2, BrowserRequestV2, BrowserResultV2, ErrorClassV2, OperationStateV2,
};
use dozer_core::sync::LockRecover;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

pub struct BrowserV2Bus {
    state: Mutex<State>,
    created: Instant,
    startup_grace: Duration,
}

/// After the daemon starts, requests are not failed as `provider_unavailable`
/// while no GUI has polled yet: a GUI that is just starting has not reached its
/// first poll. The measured first-poll latency of a cold GUI start is recorded
/// in the broker acceptance evidence.
pub const STARTUP_GRACE: Duration = Duration::from_secs(3);

impl Default for BrowserV2Bus {
    fn default() -> Self {
        Self::with_startup_grace(STARTUP_GRACE)
    }
}

struct Pending {
    project_id: i64,
    request: BrowserRequestV2,
    enqueued: Instant,
}

#[derive(Default)]
struct State {
    pending: VecDeque<Pending>,
    waiters: HashMap<String, oneshot::Sender<BrowserResultV2>>,
    active: HashMap<i64, (String, BrowserRequestV2)>,
    /// Bounded terminal-result cache: idempotent retries and reconnect queries.
    completed: VecDeque<(String, i64, BrowserResultV2)>,
    /// Last time the GUI polled a project. Used to fail requests promptly when
    /// the GUI is gone or the project is no longer open.
    last_polled: HashMap<i64, Instant>,
    /// GUI instance that currently owns each project (lease).
    owner: HashMap<i64, String>,
    /// Instances that were replaced; their polls and reports are ignored.
    retired: VecDeque<String>,
}

pub enum Enqueue {
    Wait(oneshot::Receiver<BrowserResultV2>),
    Completed(Box<BrowserResultV2>),
}

const COMPLETED_LIMIT: usize = 128;

fn request_id(request: &BrowserRequestV2) -> String {
    request.request_id.clone().into()
}

impl BrowserV2Bus {
    pub fn with_startup_grace(startup_grace: Duration) -> Self {
        Self {
            state: Mutex::new(State::default()),
            created: Instant::now(),
            startup_grace,
        }
    }

    pub fn enqueue(&self, request: BrowserRequestV2, project_id: i64) -> Result<Enqueue, String> {
        let id = request_id(&request);
        {
            let state = self.state.lock_recover("browser v2 bus");
            if let Some((_, _, result)) = state.completed.iter().find(|(done, _, _)| done == &id) {
                return Ok(Enqueue::Completed(Box::new(result.clone())));
            }
        }
        request
            .validate(now_ms())
            .map_err(|error| error.to_string())?;
        let mut state = self.state.lock_recover("browser v2 bus");
        if state.waiters.len() >= 32 {
            return Err("Browser v2 queue is full".into());
        }
        if state.waiters.contains_key(&id) {
            return Err("Browser v2 request is still in flight".into());
        }
        let (tx, rx) = oneshot::channel();
        state.waiters.insert(id, tx);
        state.pending.push_back(Pending {
            project_id,
            request,
            enqueued: Instant::now(),
        });
        Ok(Enqueue::Wait(rx))
    }

    /// Fail pending requests whose project has not been polled by the GUI for
    /// `stale_after`, once they are at least `min_age` old. This turns a dead
    /// GUI or a closed project into a prompt `project_unavailable` instead of
    /// waiting for the full request deadline.
    pub fn reap(&self, stale_after: Duration, min_age: Duration) -> usize {
        let mut state = self.state.lock_recover("browser v2 bus");
        let now = Instant::now();
        // No poll from any GUI since the daemon started: the GUI may simply not
        // have reached its first poll yet.
        let in_startup_grace =
            state.last_polled.is_empty() && now.duration_since(self.created) < self.startup_grace;
        let doomed: Vec<(String, i64, BrowserRequestV2)> = state
            .pending
            .iter()
            .filter(|pending| {
                !in_startup_grace
                    && now.duration_since(pending.enqueued) >= min_age
                    && state
                        .last_polled
                        .get(&pending.project_id)
                        .is_none_or(|last| now.duration_since(*last) > stale_after)
            })
            .map(|pending| {
                (
                    request_id(&pending.request),
                    pending.project_id,
                    pending.request.clone(),
                )
            })
            .collect();
        // Distinguish "the GUI is gone" from "the GUI is alive but this
        // project is no longer open": the former is a provider outage.
        let gui_alive = state
            .last_polled
            .values()
            .any(|last| now.duration_since(*last) <= stale_after);
        for (id, project, request) in &doomed {
            let (class, message) = if gui_alive {
                (
                    ErrorClassV2::ProjectUnavailable,
                    "Project is not open in the browser GUI",
                )
            } else {
                (
                    ErrorClassV2::ProviderUnavailable,
                    "Browser provider is offline",
                )
            };
            let result = BrowserResultV2::failure(
                request,
                OperationStateV2::Failed,
                BrowserErrorV2::new(class, message),
            );
            if let Some(tx) = state.waiters.remove(id) {
                let _ = tx.send(result.clone());
            }
            state
                .pending
                .retain(|pending| request_id(&pending.request) != *id);
            state.completed.push_front((id.clone(), *project, result));
            while state.completed.len() > COMPLETED_LIMIT {
                state.completed.pop_back();
            }
        }
        doomed.len()
    }

    /// Fail dispatched requests whose project has not been polled by the GUI
    /// for `stale_after`. The request was handed to a GUI that has since gone
    /// away, so its effect is unknown: it is reported as
    /// `unknown_after_dispatch` and never redispatched.
    pub fn reap_active(&self, stale_after: Duration) -> usize {
        let mut state = self.state.lock_recover("browser v2 bus");
        let now = Instant::now();
        let doomed: Vec<i64> = state
            .active
            .keys()
            .copied()
            .filter(|project| {
                state
                    .last_polled
                    .get(project)
                    .is_none_or(|last| now.duration_since(*last) >= stale_after)
            })
            .collect();
        for project in &doomed {
            fail_active(&mut state, *project);
        }
        doomed.len()
    }

    /// Hand the oldest non-expired request for this project to the GUI.
    ///
    /// `gui_instance` is the polling GUI's lease id. The first poll of a new
    /// instance replaces the previous owner: whatever the old instance had in
    /// flight becomes `unknown_after_dispatch`, and the old instance may no
    /// longer take or report. Legacy pollers (`None`) neither claim nor
    /// disturb a lease.
    pub fn take(&self, project_id: i64, gui_instance: Option<&str>) -> Vec<BrowserRequestV2> {
        let mut state = self.state.lock_recover("browser v2 bus");
        if let Some(instance) = gui_instance {
            if state.retired.iter().any(|retired| retired == instance) {
                return Vec::new();
            }
            let previous = state.owner.get(&project_id).cloned();
            if previous.as_deref() != Some(instance) {
                if let Some(previous) = previous {
                    fail_active(&mut state, project_id);
                    state.retired.push_back(previous);
                    while state.retired.len() > 64 {
                        state.retired.pop_front();
                    }
                }
                state.owner.insert(project_id, instance.to_owned());
            }
        }
        state.last_polled.insert(project_id, Instant::now());
        if state.active.contains_key(&project_id) {
            return Vec::new();
        }
        let now = now_ms();
        let Some(index) = state.pending.iter().position(|pending| {
            pending.project_id == project_id && pending.request.deadline_ms > now
        }) else {
            return Vec::new();
        };
        let pending = state.pending.remove(index).unwrap();
        let id = request_id(&pending.request);
        state
            .active
            .insert(project_id, (id, pending.request.clone()));
        vec![pending.request]
    }

    pub fn report(&self, result: BrowserResultV2, gui_instance: Option<&str>) -> bool {
        let id: String = result.request_id.clone().into();
        let mut state = self.state.lock_recover("browser v2 bus");
        if let Some(instance) = gui_instance {
            let replaced = state.retired.iter().any(|retired| retired == instance);
            let foreign = state
                .active
                .iter()
                .find(|(_, (active, _))| active == &id)
                .and_then(|(project, _)| state.owner.get(project))
                .is_some_and(|owner| owner != instance);
            if replaced || foreign {
                return false;
            }
        }
        let Some(tx) = state.waiters.remove(&id) else {
            return false;
        };
        let project = state
            .active
            .iter()
            .find(|(_, (active, _))| active == &id)
            .map(|(project, _)| *project);
        state.active.retain(|_, (active, _)| active != &id);
        state.completed.retain(|(done, _, _)| done != &id);
        if let Some(project) = project {
            state.completed.push_front((id, project, result.clone()));
            while state.completed.len() > COMPLETED_LIMIT {
                state.completed.pop_back();
            }
        }
        tx.send(result).is_ok()
    }

    /// Query a terminal result or the running state of an in-flight request.
    pub fn query(&self, project_id: i64, id: &str) -> Option<BrowserResultV2> {
        let state = self.state.lock_recover("browser v2 bus");
        if let Some((_, _, result)) = state.completed.iter().find(|(done, _, _)| done == id) {
            return Some(result.clone());
        }
        if let Some((active, request)) = state.active.get(&project_id)
            && active == id
        {
            return Some(running_result(request));
        }
        state
            .pending
            .iter()
            .find(|pending| pending.project_id == project_id && request_id(&pending.request) == id)
            .map(|pending| running_result(&pending.request))
    }

    /// Cancel an in-flight request; completed requests return their cached result.
    pub fn cancel(&self, project_id: i64, id: &str) -> Option<BrowserResultV2> {
        let mut state = self.state.lock_recover("browser v2 bus");
        if let Some((_, _, result)) = state.completed.iter().find(|(done, _, _)| done == id) {
            return Some(result.clone());
        }
        let request = if let Some((active, request)) = state.active.get(&project_id) {
            (active == id).then(|| request.clone())
        } else {
            None
        }
        .or_else(|| {
            state
                .pending
                .iter()
                .find(|pending| {
                    pending.project_id == project_id && request_id(&pending.request) == id
                })
                .map(|pending| pending.request.clone())
        });
        let request = request?;
        let result = BrowserResultV2::failure(
            &request,
            OperationStateV2::Cancelled,
            BrowserErrorV2::new(ErrorClassV2::Cancelled, "Operation cancelled"),
        );
        if let Some(tx) = state.waiters.remove(id) {
            let _ = tx.send(result.clone());
        }
        state
            .pending
            .retain(|pending| request_id(&pending.request) != id);
        state.active.retain(|_, (active, _)| active != id);
        state
            .completed
            .push_front((id.to_owned(), project_id, result.clone()));
        while state.completed.len() > COMPLETED_LIMIT {
            state.completed.pop_back();
        }
        Some(result)
    }

    /// Drop a timed-out request. Returns whether it had been dispatched.
    pub fn forget(&self, id: &str) -> bool {
        let mut state = self.state.lock_recover("browser v2 bus");
        let dispatched = state.active.values().any(|(active, _)| active == id);
        state.waiters.remove(id);
        state
            .pending
            .retain(|pending| request_id(&pending.request) != id);
        state.active.retain(|_, (active, _)| active != id);
        dispatched
    }
}

/// Terminate the dispatched request of `project` as `unknown_after_dispatch`.
fn fail_active(state: &mut State, project: i64) {
    let Some((id, request)) = state.active.remove(&project) else {
        return;
    };
    let result = BrowserResultV2::failure(
        &request,
        OperationStateV2::Failed,
        BrowserErrorV2::new(
            ErrorClassV2::UnknownAfterDispatch,
            "The request was dispatched but the browser GUI went away; the result is unknown and the request will not be replayed",
        ),
    );
    if let Some(tx) = state.waiters.remove(&id) {
        let _ = tx.send(result.clone());
    }
    state.completed.retain(|(done, _, _)| done != &id);
    state.completed.push_front((id, project, result));
    while state.completed.len() > COMPLETED_LIMIT {
        state.completed.pop_back();
    }
}

/// Typed failure for an unknown operation_id.
pub fn unknown_result(request_id: &str) -> BrowserResultV2 {
    use dozer_core::browser_use::v2::{RequestId, SCHEMA_VERSION};
    BrowserResultV2 {
        schema_version: SCHEMA_VERSION,
        request_id: RequestId::new(request_id)
            .unwrap_or_else(|_| RequestId::new("unknown").unwrap()),
        operation_id: Some(request_id.to_owned()),
        status: OperationStateV2::Failed,
        target: None,
        document_id: None,
        observation: None,
        capture: None,
        tabs: None,
        dialogs: None,
        popups: None,
        diagnostics: None,
        downloads: None,
        frames: None,
        error: Some(BrowserErrorV2::new(
            ErrorClassV2::InvalidParams,
            "unknown browser operation id",
        )),
        finished_at_ms: Some(now_ms()),
    }
}

fn running_result(request: &BrowserRequestV2) -> BrowserResultV2 {
    let operation_id: String = request.request_id.clone().into();
    BrowserResultV2 {
        schema_version: dozer_core::browser_use::v2::SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        operation_id: Some(operation_id),
        status: OperationStateV2::Running,
        target: request.target.clone(),
        document_id: None,
        observation: None,
        capture: None,
        tabs: None,
        dialogs: None,
        popups: None,
        diagnostics: None,
        downloads: None,
        frames: None,
        error: None,
        finished_at_ms: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dozer_core::browser_use::v2::{
        ActionV2, BrowserResultV2, CaptureFormatV2, CaptureKindV2, CaptureV2, OperationStateV2,
        ProjectKey, RequestId, SCHEMA_VERSION, Scope, TargetRef,
    };

    fn request(id: &str, deadline_ms: u64) -> BrowserRequestV2 {
        BrowserRequestV2 {
            schema_version: SCHEMA_VERSION,
            request_id: RequestId::new(id).unwrap(),
            scope: Scope::Project {
                project: ProjectKey::new("p1").unwrap(),
            },
            target: Some(TargetRef {
                target_id: "target-1".into(),
                generation: 1,
            }),
            action: ActionV2::Observe {
                all_frames: true,
                include_shadow_dom: true,
                page: None,
                visible_only: None,
                max_elements: None,
                include_accessibility: None,
                max_text_chars: None,
            },
            deadline_ms,
            expected_document: None,
            limits: None,
        }
    }

    #[test]
    fn pending_for_an_unpolled_project_fails_promptly() {
        let bus = BrowserV2Bus::with_startup_grace(Duration::ZERO);
        let deadline = now_ms() + 60_000;
        let _ = bus.enqueue(request("orphan", deadline), 1).unwrap();
        assert_eq!(bus.reap(Duration::ZERO, Duration::ZERO), 1);
        let result = bus.query(1, "orphan").expect("terminal result");
        assert_eq!(result.status, OperationStateV2::Failed);
        assert_eq!(
            result.error.expect("error").class,
            ErrorClassV2::ProviderUnavailable
        );
    }

    #[test]
    fn closed_project_fails_as_project_unavailable_while_gui_is_alive() {
        let bus = BrowserV2Bus::default();
        let deadline = now_ms() + 60_000;
        let _ = bus.take(1, None);
        let _ = bus.enqueue(request("closed", deadline), 2).unwrap();
        assert_eq!(bus.reap(Duration::from_secs(5), Duration::ZERO), 1);
        let result = bus.query(2, "closed").expect("terminal result");
        assert_eq!(
            result.error.expect("error").class,
            ErrorClassV2::ProjectUnavailable
        );
    }

    #[test]
    fn polled_project_is_not_reaped() {
        let bus = BrowserV2Bus::default();
        let deadline = now_ms() + 60_000;
        let _ = bus.take(1, None);
        let _ = bus.enqueue(request("live", deadline), 1).unwrap();
        assert_eq!(bus.reap(Duration::from_secs(5), Duration::ZERO), 0);
    }

    fn result(id: &str) -> BrowserResultV2 {
        BrowserResultV2 {
            schema_version: SCHEMA_VERSION,
            request_id: RequestId::new(id).unwrap(),
            operation_id: Some(id.into()),
            status: OperationStateV2::Completed,
            target: None,
            document_id: None,
            observation: None,
            capture: None,
            tabs: None,
            dialogs: None,
            popups: None,
            diagnostics: None,
            downloads: None,
            frames: None,
            error: None,
            finished_at_ms: None,
        }
    }

    #[test]
    fn serializes_per_project_and_rejects_duplicates() {
        let bus = BrowserV2Bus::default();
        let _a = bus.enqueue(request("a", now_ms() + 5_000), 1).unwrap();
        assert!(bus.enqueue(request("a", now_ms() + 5_000), 1).is_err());
        let _b = bus.enqueue(request("b", now_ms() + 5_000), 1).unwrap();
        assert_eq!(bus.take(1, None).len(), 1);
        assert!(
            bus.take(1, None).is_empty(),
            "one active request per project"
        );
        assert_eq!(bus.take(2, None).len(), 0);
    }

    #[test]
    fn reports_by_request_id_and_clears_the_active_slot() {
        let bus = BrowserV2Bus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 5_000), 1).unwrap();
        let taken = bus.take(1, None);
        assert_eq!(taken.len(), 1);
        assert!(bus.report(result("a"), None));
        assert!(!bus.report(result("a"), None));
    }

    #[test]
    fn forget_returns_whether_the_request_was_dispatched() {
        let bus = BrowserV2Bus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 5_000), 1).unwrap();
        assert!(!bus.forget("a"));
        let _rx = bus.enqueue(request("b", now_ms() + 5_000), 1).unwrap();
        let _ = bus.take(1, None);
        assert!(bus.forget("b"));
    }

    #[test]
    fn completed_results_are_idempotent_and_queryable() {
        let bus = BrowserV2Bus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 5_000), 1).unwrap();
        let _ = bus.take(1, None);
        assert!(bus.report(result("a"), None));
        match bus.enqueue(request("a", now_ms() + 5_000), 1).unwrap() {
            Enqueue::Completed(result) => assert_eq!(result.status, OperationStateV2::Completed),
            Enqueue::Wait(_) => panic!("a completed request must not run again"),
        }
        assert_eq!(
            bus.query(1, "a").unwrap().status,
            OperationStateV2::Completed
        );
    }

    #[test]
    fn completed_capture_results_survive_the_bus_intact() {
        let bus = BrowserV2Bus::default();
        let _rx = bus.enqueue(request("shot", now_ms() + 5_000), 1).unwrap();
        let _ = bus.take(1, None);
        let capture = CaptureV2 {
            kind: CaptureKindV2::Viewport,
            format: CaptureFormatV2::Png,
            mime: "image/png".into(),
            bytes: 2048,
            width: Some(2560),
            height: Some(1600),
            artifact: "screenshots/19700101T000000Z-project-p1-viewport-0000000000000000.png"
                .into(),
            frame_id: None,
            truncated: None,
        };
        let reported = BrowserResultV2 {
            capture: Some(capture.clone()),
            target: Some(TargetRef {
                target_id: "target-1".into(),
                generation: 1,
            }),
            document_id: Some("doc-9".into()),
            ..result("shot")
        };
        assert!(bus.report(reported, None));

        let queried = bus.query(1, "shot").expect("terminal result");
        assert_eq!(queried.capture.as_ref().unwrap(), &capture);
        // The target/document association a capture is graded on rides the envelope.
        assert_eq!(queried.document_id.as_deref(), Some("doc-9"));
        assert_eq!(queried.target.as_ref().unwrap().target_id, "target-1");

        // Pixels never ride this wire: only the artifact reference is stored.
        let encoded = serde_json::to_string(&queried).unwrap();
        assert!(encoded.contains("screenshots/"));
        assert!(!encoded.contains("iVBOR"));
    }

    #[test]
    fn running_requests_are_queryable_and_cancellable() {
        let bus = BrowserV2Bus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 5_000), 1).unwrap();
        assert_eq!(bus.query(1, "a").unwrap().status, OperationStateV2::Running);
        let cancelled = bus.cancel(1, "a").unwrap();
        assert_eq!(cancelled.status, OperationStateV2::Cancelled);
        assert_eq!(
            bus.query(1, "a").unwrap().status,
            OperationStateV2::Cancelled
        );
        assert!(bus.take(1, None).is_empty());
        assert!(bus.cancel(1, "missing").is_none());
    }

    #[test]
    fn expired_requests_are_not_dispatched() {
        let bus = BrowserV2Bus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 50), 1).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(120));
        assert!(bus.take(1, None).is_empty());
    }

    #[test]
    fn active_request_of_a_dead_gui_fails_as_unknown_after_dispatch() {
        let bus = BrowserV2Bus::default();
        let rx = bus.enqueue(request("a", now_ms() + 60_000), 1).unwrap();
        let Enqueue::Wait(mut rx) = rx else {
            panic!("expected wait")
        };
        assert_eq!(bus.take(1, None).len(), 1);
        assert_eq!(bus.reap_active(Duration::ZERO), 1);
        let waited = rx.try_recv().expect("waiter is notified");
        assert_eq!(
            waited.error.expect("error").class,
            ErrorClassV2::UnknownAfterDispatch
        );
        let queried = bus.query(1, "a").expect("terminal result");
        assert_eq!(
            queried.error.expect("error").class,
            ErrorClassV2::UnknownAfterDispatch
        );
        // The active slot is free again for the same project.
        let _ = bus.enqueue(request("b", now_ms() + 60_000), 1).unwrap();
        assert_eq!(bus.take(1, None).len(), 1);
    }

    #[test]
    fn active_request_of_a_polling_gui_is_not_reaped() {
        let bus = BrowserV2Bus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 60_000), 1).unwrap();
        assert_eq!(bus.take(1, None).len(), 1);
        assert_eq!(bus.reap_active(Duration::from_secs(5)), 0);
    }

    #[test]
    fn reaped_active_request_is_not_redispatched() {
        let bus = BrowserV2Bus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 60_000), 1).unwrap();
        assert_eq!(bus.take(1, None).len(), 1);
        assert_eq!(bus.reap_active(Duration::ZERO), 1);
        assert!(bus.take(1, None).is_empty());
    }

    #[test]
    fn late_report_after_active_reap_is_rejected() {
        let bus = BrowserV2Bus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 60_000), 1).unwrap();
        assert_eq!(bus.take(1, None).len(), 1);
        assert_eq!(bus.reap_active(Duration::ZERO), 1);
        assert!(!bus.report(result("a"), None));
        assert_eq!(
            bus.query(1, "a").unwrap().error.expect("error").class,
            ErrorClassV2::UnknownAfterDispatch
        );
    }

    #[test]
    fn report_from_a_replaced_gui_instance_is_rejected() {
        let bus = BrowserV2Bus::default();
        let _a = bus.enqueue(request("a", now_ms() + 60_000), 1).unwrap();
        assert_eq!(bus.take(1, Some("gui-a")).len(), 1);
        let _b = bus.enqueue(request("b", now_ms() + 60_000), 1).unwrap();
        // Instance B takes the project over and gets the next request.
        assert_eq!(bus.take(1, Some("gui-b")).len(), 1);
        assert!(!bus.report(result("a"), Some("gui-a")));
        // B's own request is untouched by A's late report and completes for B.
        assert_eq!(bus.query(1, "b").unwrap().status, OperationStateV2::Running);
        assert!(!bus.report(result("b"), Some("gui-a")));
        assert!(bus.report(result("b"), Some("gui-b")));
        // The replaced instance may not take work back.
        let _c = bus.enqueue(request("c", now_ms() + 60_000), 1).unwrap();
        assert!(bus.take(1, Some("gui-a")).is_empty());
        assert_eq!(bus.take(1, Some("gui-b")).len(), 1);
    }

    #[test]
    fn new_instance_takeover_reaps_the_old_instances_active_request() {
        let bus = BrowserV2Bus::default();
        let _a = bus.enqueue(request("a", now_ms() + 60_000), 1).unwrap();
        assert_eq!(bus.take(1, Some("gui-a")).len(), 1);
        assert!(bus.take(1, Some("gui-b")).is_empty());
        let result = bus.query(1, "a").expect("terminal result");
        assert_eq!(
            result.error.expect("error").class,
            ErrorClassV2::UnknownAfterDispatch
        );
    }

    #[test]
    fn legacy_client_without_instance_id_keeps_working() {
        let bus = BrowserV2Bus::default();
        let _a = bus.enqueue(request("a", now_ms() + 60_000), 1).unwrap();
        assert_eq!(bus.take(1, None).len(), 1);
        assert!(bus.report(result("a"), None));
        // A legacy poller does not disturb an established lease.
        let _b = bus.enqueue(request("b", now_ms() + 60_000), 1).unwrap();
        assert_eq!(bus.take(1, Some("gui-a")).len(), 1);
        let _c = bus.enqueue(request("c", now_ms() + 60_000), 1).unwrap();
        assert!(bus.take(1, None).is_empty());
        assert!(bus.report(result("b"), Some("gui-a")));
    }

    #[test]
    fn request_before_first_poll_is_not_reaped_within_startup_grace() {
        let bus = BrowserV2Bus::with_startup_grace(Duration::from_millis(150));
        let _a = bus.enqueue(request("a", now_ms() + 60_000), 1).unwrap();
        assert_eq!(bus.reap(Duration::from_secs(2), Duration::ZERO), 0);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(bus.reap(Duration::from_secs(2), Duration::ZERO), 1);
        assert_eq!(
            bus.query(1, "a").unwrap().error.expect("error").class,
            ErrorClassV2::ProviderUnavailable
        );
    }
}
