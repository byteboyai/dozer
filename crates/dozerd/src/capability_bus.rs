//! Project-scoped rendezvous for capabilities the GUI must execute.
//!
//! This generalises the browser v2 rendezvous it replaced (P4): one lock makes
//! expiry, dispatch and completion atomic, the pending queue is bounded, and a
//! GUI instance holds a per-project lease. The browser and preview wire
//! requests are thin adapters over this single bus; a new panel capability does
//! not need another queue/waiter/timeout implementation.
//!
//! Differences from the old browser v2 bus (all additive, none weaken the
//! semantics):
//!
//! - `Concurrency::Parallel` capabilities may have several requests in flight
//!   per project (a one-shot navigation is not page driving); `SerialPerProject`
//!   keeps the "one in flight per project" rendezvous unchanged.
//! - `take` can be filtered by capability name, so the legacy preview-command
//!   requests can keep serving their own queue out of the same bus.
use dozer_core::browser_capability::{BUS_QUEUE_FULL, BUS_STILL_IN_FLIGHT};
use dozer_core::browser_use::now_ms;
use dozer_core::protocol::{
    CapabilityConcurrency, CapabilityErrorClass, CapabilityRequest, CapabilityResult,
};
use dozer_core::sync::LockRecover;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

pub struct CapabilityBus {
    state: Mutex<State>,
    created: Instant,
    startup_grace: Duration,
}

/// After the daemon starts, requests are not failed as `provider_unavailable`
/// while no GUI has polled yet: a GUI that is just starting has not reached its
/// first poll (same grace as browser v2).
pub const STARTUP_GRACE: Duration = Duration::from_secs(3);

impl Default for CapabilityBus {
    fn default() -> Self {
        Self::with_startup_grace(STARTUP_GRACE)
    }
}

struct Pending {
    project_id: i64,
    request: CapabilityRequest,
    enqueued: Instant,
}

struct Active {
    project_id: i64,
    request: CapabilityRequest,
}

#[derive(Default)]
struct State {
    pending: VecDeque<Pending>,
    waiters: HashMap<String, oneshot::Sender<CapabilityResult>>,
    /// Dispatched requests, by request id.
    active: HashMap<String, Active>,
    /// Bounded terminal-result cache: idempotent retries and reconnect queries.
    completed: VecDeque<(String, i64, CapabilityResult)>,
    /// Last time the GUI polled a project. Used to fail requests promptly when
    /// the GUI is gone or the project is no longer open.
    last_polled: HashMap<i64, Instant>,
    /// GUI instance that currently owns each project (lease).
    owner: HashMap<i64, String>,
    /// Instances that were replaced; their polls and reports are ignored.
    retired: VecDeque<String>,
}

pub enum Enqueue {
    Wait(oneshot::Receiver<CapabilityResult>),
    Completed(Box<CapabilityResult>),
}

/// How long past its deadline a request nobody is waiting for is kept. A caller
/// that is still around drops its receiver at the deadline and then calls
/// `forget` to classify the timeout; the grace keeps the sweep out of that gap.
const ABANDONED_GRACE: Duration = Duration::from_secs(1);

const COMPLETED_LIMIT: usize = 128;
const WAITERS_LIMIT: usize = 32;

impl CapabilityBus {
    pub fn with_startup_grace(startup_grace: Duration) -> Self {
        Self {
            state: Mutex::new(State::default()),
            created: Instant::now(),
            startup_grace,
        }
    }

    /// Queue a request and register its waiter.
    ///
    /// A duplicate id that is still in flight is rejected (otherwise the new
    /// waiter would replace the old one and the first caller would wait
    /// forever); a duplicate id that already completed returns the cached
    /// result (idempotent retry).
    pub fn enqueue(&self, request: CapabilityRequest) -> Result<Enqueue, String> {
        let id = request.request_id.clone();
        // One lock for the idempotency check and the insert: with two separate
        // acquisitions a request completing in between would be queued again.
        let mut state = self.state.lock_recover("capability bus");
        if let Some((_, _, result)) = state
            .completed
            .iter()
            .find(|(done, _, _)| done == &request.request_id)
        {
            return Ok(Enqueue::Completed(Box::new(result.clone())));
        }
        if state.waiters.len() >= WAITERS_LIMIT {
            return Err(BUS_QUEUE_FULL.into());
        }
        if state.waiters.contains_key(&id) {
            return Err(BUS_STILL_IN_FLIGHT.into());
        }
        let (tx, rx) = oneshot::channel();
        state.waiters.insert(id, tx);
        state.pending.push_back(Pending {
            project_id: request.project_id,
            request,
            enqueued: Instant::now(),
        });
        Ok(Enqueue::Wait(rx))
    }

    /// Fail pending requests whose project has not been polled by the GUI for
    /// `stale_after`, once they are at least `min_age` old. Turns a dead GUI or
    /// a closed project into a prompt failure instead of waiting for the full
    /// request deadline.
    ///
    /// Also releases requests that nobody waits for any more and whose deadline
    /// is long past (see [`sweep_abandoned`]). The count covers both.
    pub fn reap(&self, stale_after: Duration, min_age: Duration) -> usize {
        let mut state = self.state.lock_recover("capability bus");
        let abandoned = sweep_abandoned(&mut state);
        let now = Instant::now();
        let in_startup_grace =
            state.last_polled.is_empty() && now.duration_since(self.created) < self.startup_grace;
        let doomed: Vec<(String, i64, serde_json::Value)> = state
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
                    pending.request.request_id.clone(),
                    pending.project_id,
                    pending.request.args.clone(),
                )
            })
            .collect();
        // Distinguish "the GUI is gone" from "the GUI is alive but this project
        // is no longer open": the former is a provider outage.
        let gui_alive = state
            .last_polled
            .values()
            .any(|last| now.duration_since(*last) <= stale_after);
        for (id, project, args) in &doomed {
            let (class, message) = if gui_alive {
                (
                    CapabilityErrorClass::ProjectUnavailable,
                    "Project is not open in the GUI provider",
                )
            } else {
                (
                    CapabilityErrorClass::ProviderUnavailable,
                    "Capability provider is offline",
                )
            };
            let result = failure_with_args(id, class, message, args);
            if let Some(tx) = state.waiters.remove(id) {
                let _ = tx.send(result.clone());
            }
            state
                .pending
                .retain(|pending| pending.request.request_id != *id);
            complete(&mut state, project.to_owned(), result);
        }
        abandoned + doomed.len()
    }

    /// Fail dispatched requests whose project has not been polled by the GUI for
    /// `stale_after`. The request was handed to a GUI that has since gone away,
    /// so its effect is unknown: it is reported as `unknown_after_dispatch` and
    /// never redispatched.
    pub fn reap_active(&self, stale_after: Duration) -> usize {
        let mut state = self.state.lock_recover("capability bus");
        let now = Instant::now();
        let doomed: Vec<i64> = {
            let mut projects: Vec<i64> = state
                .active
                .values()
                .filter(|active| {
                    state
                        .last_polled
                        .get(&active.project_id)
                        .is_none_or(|last| now.duration_since(*last) >= stale_after)
                })
                .map(|active| active.project_id)
                .collect();
            projects.sort_unstable();
            projects.dedup();
            projects
        };
        let mut failed = 0;
        for project in &doomed {
            failed += fail_active(&mut state, *project);
        }
        failed
    }

    /// Hand the pending requests of this project to the GUI.
    ///
    /// `SerialPerProject` capabilities dispatch at most one request per project
    /// at a time; `Parallel` ones all dispatch. `only` filters by capability
    /// name (used by the legacy preview-command adapter).
    ///
    /// `gui_instance` is the polling GUI's lease id. The first poll of a new
    /// instance replaces the previous owner: whatever the old instance had in
    /// flight becomes `unknown_after_dispatch`, and the old instance may no
    /// longer take or report. Legacy pollers (`None`) neither claim nor disturb
    /// a lease.
    pub fn take(
        &self,
        project_id: i64,
        gui_instance: Option<&str>,
        only: Option<&[&str]>,
    ) -> Vec<CapabilityRequest> {
        let mut state = self.state.lock_recover("capability bus");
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
        let now = now_ms();
        let serial_busy = state.active.values().any(|active| {
            active.project_id == project_id
                && active.request.concurrency == CapabilityConcurrency::SerialPerProject
        });
        let mut dispatch: Vec<usize> = Vec::new();
        let mut serial_taken = serial_busy;
        for (index, pending) in state.pending.iter().enumerate() {
            if pending.project_id != project_id
                || pending.request.deadline_ms <= now
                || only.is_some_and(|names| !names.contains(&pending.request.capability.as_str()))
            {
                continue;
            }
            match pending.request.concurrency {
                CapabilityConcurrency::Parallel => dispatch.push(index),
                CapabilityConcurrency::SerialPerProject => {
                    if !serial_taken {
                        dispatch.push(index);
                        serial_taken = true;
                    }
                }
            }
        }
        if dispatch.is_empty() {
            return Vec::new();
        }
        let mut taken = Vec::with_capacity(dispatch.len());
        for index in dispatch.into_iter().rev() {
            if let Some(pending) = state.pending.remove(index) {
                taken.push(pending.request);
            }
        }
        taken.reverse();
        for request in &taken {
            state.active.insert(
                request.request_id.clone(),
                Active {
                    project_id,
                    request: request.clone(),
                },
            );
        }
        taken
    }

    pub fn report(&self, result: CapabilityResult, gui_instance: Option<&str>) -> bool {
        let id = result.request_id.clone();
        let mut state = self.state.lock_recover("capability bus");
        if let Some(instance) = gui_instance {
            let replaced = state.retired.iter().any(|retired| retired == instance);
            let foreign = state
                .active
                .get(&id)
                .and_then(|active| state.owner.get(&active.project_id))
                .is_some_and(|owner| owner != instance);
            if replaced || foreign {
                return false;
            }
        }
        let Some(tx) = state.waiters.remove(&id) else {
            return false;
        };
        let project = state.active.remove(&id).map(|active| active.project_id);
        state.completed.retain(|(done, _, _)| done != &id);
        if let Some(project) = project {
            complete(&mut state, project, result.clone());
        }
        // A dropped receiver is legitimate: best-effort commands (the preview
        // select/highlight after an edit) enqueue without waiting. The waiter
        // existing means nobody had given up on the request yet.
        let _ = tx.send(result);
        true
    }

    /// Query a terminal result or the running state of an in-flight request.
    ///
    /// A running answer carries the request's original `args` in `value`, so an
    /// adapter can rebuild request-derived fields (the browser result's
    /// `target`) without keeping a shadow copy of the request.
    pub fn query(&self, project_id: i64, id: &str) -> Option<CapabilityResult> {
        let state = self.state.lock_recover("capability bus");
        if let Some((_, _, result)) = state.completed.iter().find(|(done, _, _)| done == id) {
            return Some(result.clone());
        }
        if let Some(active) = state.active.get(id)
            && active.project_id == project_id
        {
            return Some(CapabilityResult {
                value: Some(active.request.args.clone()),
                ..CapabilityResult::running(id)
            });
        }
        state
            .pending
            .iter()
            .find(|pending| pending.project_id == project_id && pending.request.request_id == id)
            .map(|pending| CapabilityResult {
                value: Some(pending.request.args.clone()),
                ..CapabilityResult::running(&pending.request.request_id)
            })
    }

    /// Cancel an in-flight request; completed requests return their cached result.
    ///
    /// The cancelled answer carries the request's `args` in `value` (same
    /// convention as [`Self::query`]).
    pub fn cancel(&self, project_id: i64, id: &str) -> Option<CapabilityResult> {
        let mut state = self.state.lock_recover("capability bus");
        if let Some((_, _, result)) = state.completed.iter().find(|(done, _, _)| done == id) {
            return Some(result.clone());
        }
        let args = state
            .active
            .get(id)
            .filter(|active| active.project_id == project_id)
            .map(|active| active.request.args.clone())
            .or_else(|| {
                state
                    .pending
                    .iter()
                    .find(|pending| {
                        pending.project_id == project_id && pending.request.request_id == id
                    })
                    .map(|pending| pending.request.args.clone())
            })?;
        let result = failure_with_args(id, CapabilityErrorClass::Cancelled, "Cancelled", &args);
        if let Some(tx) = state.waiters.remove(id) {
            let _ = tx.send(result.clone());
        }
        state
            .pending
            .retain(|pending| pending.request.request_id != id);
        state.active.remove(id);
        complete(&mut state, project_id, result.clone());
        Some(result)
    }

    /// Drop a timed-out request. Returns whether it had been dispatched.
    pub fn forget(&self, id: &str) -> bool {
        let mut state = self.state.lock_recover("capability bus");
        let dispatched = state.active.remove(id).is_some();
        state.waiters.remove(id);
        state
            .pending
            .retain(|pending| pending.request.request_id != id);
        dispatched
    }
}

/// Release the waiter slot (and serial slot) of every request that is past its
/// deadline by [`ABANDONED_GRACE`] and whose receiver is gone.
///
/// Fire-and-forget requests (the post-edit select/highlight) have no caller to
/// `forget` them: undispatched ones are skipped by `take`, dispatched ones may
/// never be reported, and neither reaper touches them while the project is
/// still polled. Without this they would fill [`WAITERS_LIMIT`] for good.
fn sweep_abandoned(state: &mut State) -> usize {
    let cutoff = now_ms().saturating_sub(ABANDONED_GRACE.as_millis() as u64);
    let abandoned = |id: &str| state.waiters.get(id).is_some_and(|tx| tx.is_closed());
    let pending = state
        .pending
        .iter()
        .filter(|p| p.request.deadline_ms <= cutoff && abandoned(&p.request.request_id))
        .map(|p| {
            (
                p.project_id,
                p.request.request_id.clone(),
                false,
                p.request.args.clone(),
            )
        });
    let active = state
        .active
        .values()
        .filter(|a| a.request.deadline_ms <= cutoff && abandoned(&a.request.request_id))
        .map(|a| {
            (
                a.project_id,
                a.request.request_id.clone(),
                a.request.mutating,
                a.request.args.clone(),
            )
        });
    let doomed: Vec<(i64, String, bool, serde_json::Value)> = pending.chain(active).collect();
    for (project, id, dispatched_mutating, args) in &doomed {
        state.waiters.remove(id);
        state.active.remove(id);
        state.pending.retain(|p| p.request.request_id != *id);
        let class = if *dispatched_mutating {
            CapabilityErrorClass::UnknownAfterDispatch
        } else {
            CapabilityErrorClass::Timeout
        };
        complete(
            state,
            *project,
            failure_with_args(id, class, "Capability request expired", args),
        );
    }
    doomed.len()
}

/// Cache a terminal result (bounded, newest first).
fn complete(state: &mut State, project: i64, result: CapabilityResult) {
    state
        .completed
        .push_front((result.request_id.clone(), project, result));
    while state.completed.len() > COMPLETED_LIMIT {
        state.completed.pop_back();
    }
}

/// A terminal failure that carries the request's original `args` in `value`.
///
/// Adapters use it to rebuild request-derived fields (the browser result echoes
/// its `target`) without keeping a shadow copy of the request. The caller's own
/// deadline classification ([`run_capability`]) deliberately has no `value`.
fn failure_with_args(
    id: &str,
    class: CapabilityErrorClass,
    message: &str,
    args: &serde_json::Value,
) -> CapabilityResult {
    CapabilityResult {
        value: Some(args.clone()),
        ..CapabilityResult::failed(id, class, message)
    }
}

/// Terminate every dispatched request of `project` as `unknown_after_dispatch`.
/// Returns how many requests were failed.
fn fail_active(state: &mut State, project: i64) -> usize {
    let doomed: Vec<(String, serde_json::Value)> = state
        .active
        .values()
        .filter(|active| active.project_id == project)
        .map(|active| {
            (
                active.request.request_id.clone(),
                active.request.args.clone(),
            )
        })
        .collect();
    for (id, args) in &doomed {
        state.active.remove(id);
        let result = failure_with_args(
            id,
            CapabilityErrorClass::UnknownAfterDispatch,
            "The request was dispatched but the GUI provider went away; the result is unknown and the request will not be replayed",
            args,
        );
        if let Some(tx) = state.waiters.remove(id) {
            let _ = tx.send(result.clone());
        }
        state.completed.retain(|(done, _, _)| done != id);
        complete(state, project, result);
    }
    doomed.len()
}

/// Wait for a capability result until `deadline_ms`.
///
/// A caller that disconnects mid-operation can be cancelled through `forget`;
/// a request that was already dispatched and can mutate state is
/// `unknown_after_dispatch` after the deadline, never silently retried.
pub async fn run_capability(
    bus: Arc<CapabilityBus>,
    request: CapabilityRequest,
) -> CapabilityResult {
    let id = request.request_id.clone();
    let budget = request.deadline_ms.saturating_sub(now_ms());
    match bus.enqueue(request.clone()) {
        Err(message) => {
            if message == BUS_STILL_IN_FLIGHT
                && let Some(running) = bus.query(request.project_id, &id)
            {
                return running;
            }
            CapabilityResult::failed(&id, CapabilityErrorClass::InvalidParams, message)
        }
        Ok(Enqueue::Completed(result)) => *result,
        Ok(Enqueue::Wait(rx)) => {
            match tokio::time::timeout(Duration::from_millis(budget), rx).await {
                Ok(Ok(result)) => result,
                _ => {
                    let dispatched = bus.forget(&id);
                    if dispatched && request.mutating {
                        CapabilityResult::failed(
                            &id,
                            CapabilityErrorClass::UnknownAfterDispatch,
                            "The request was dispatched but no result arrived; observe before retrying",
                        )
                    } else {
                        CapabilityResult::failed(
                            &id,
                            CapabilityErrorClass::Timeout,
                            "Capability request expired",
                        )
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(id: &str, deadline_ms: u64) -> CapabilityRequest {
        CapabilityRequest {
            request_id: id.into(),
            project_id: 1,
            capability: "preview_navigate".into(),
            args: json!({"path": "a.rs"}),
            deadline_ms,
            concurrency: CapabilityConcurrency::SerialPerProject,
            mutating: false,
            actor: None,
            session_id: None,
        }
    }

    fn parallel(id: &str, deadline_ms: u64) -> CapabilityRequest {
        CapabilityRequest {
            concurrency: CapabilityConcurrency::Parallel,
            ..request(id, deadline_ms)
        }
    }

    fn result(id: &str) -> CapabilityResult {
        CapabilityResult::ok(id, json!({"accepted": true}))
    }

    fn class(result: &CapabilityResult) -> CapabilityErrorClass {
        result.error.as_ref().expect("error").class
    }

    #[test]
    fn pending_for_an_unpolled_project_fails_promptly() {
        let bus = CapabilityBus::with_startup_grace(Duration::ZERO);
        let _ = bus.enqueue(request("orphan", now_ms() + 60_000)).unwrap();
        assert_eq!(bus.reap(Duration::ZERO, Duration::ZERO), 1);
        let result = bus.query(1, "orphan").expect("terminal result");
        assert_eq!(
            result.status,
            dozer_core::protocol::CapabilityStatus::Failed
        );
        assert_eq!(class(&result), CapabilityErrorClass::ProviderUnavailable);
    }

    #[test]
    fn closed_project_fails_as_project_unavailable_while_gui_is_alive() {
        let bus = CapabilityBus::default();
        assert!(bus.take(1, None, None).is_empty());
        let mut closed = request("closed", now_ms() + 60_000);
        closed.project_id = 2;
        let _ = bus.enqueue(closed).unwrap();
        assert_eq!(bus.reap(Duration::from_secs(5), Duration::ZERO), 1);
        let result = bus.query(2, "closed").expect("terminal result");
        assert_eq!(class(&result), CapabilityErrorClass::ProjectUnavailable);
    }

    #[test]
    fn polled_project_is_not_reaped() {
        let bus = CapabilityBus::default();
        assert!(bus.take(1, None, None).is_empty());
        let _ = bus.enqueue(request("live", now_ms() + 60_000)).unwrap();
        assert_eq!(bus.reap(Duration::from_secs(5), Duration::ZERO), 0);
    }

    #[test]
    fn serializes_per_project_and_rejects_duplicates() {
        let bus = CapabilityBus::default();
        let _a = bus.enqueue(request("a", now_ms() + 5_000)).unwrap();
        assert!(bus.enqueue(request("a", now_ms() + 5_000)).is_err());
        let _b = bus.enqueue(request("b", now_ms() + 5_000)).unwrap();
        assert_eq!(bus.take(1, None, None).len(), 1);
        assert!(
            bus.take(1, None, None).is_empty(),
            "one serial request per project"
        );
        assert_eq!(bus.take(2, None, None).len(), 0);
    }

    #[test]
    fn reports_by_request_id_and_clears_the_active_slot() {
        let bus = CapabilityBus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 5_000)).unwrap();
        assert_eq!(bus.take(1, None, None).len(), 1);
        assert!(bus.report(result("a"), None));
        assert!(!bus.report(result("a"), None));
    }

    #[test]
    fn forget_returns_whether_the_request_was_dispatched() {
        let bus = CapabilityBus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 5_000)).unwrap();
        assert!(!bus.forget("a"));
        let _rx = bus.enqueue(request("b", now_ms() + 5_000)).unwrap();
        let _ = bus.take(1, None, None);
        assert!(bus.forget("b"));
    }

    #[test]
    fn completed_results_are_idempotent_and_queryable() {
        let bus = CapabilityBus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 5_000)).unwrap();
        let _ = bus.take(1, None, None);
        assert!(bus.report(result("a"), None));
        match bus.enqueue(request("a", now_ms() + 5_000)).unwrap() {
            Enqueue::Completed(result) => {
                assert_eq!(result.status, dozer_core::protocol::CapabilityStatus::Ok)
            }
            Enqueue::Wait(_) => panic!("a completed request must not run again"),
        }
        assert_eq!(
            bus.query(1, "a").unwrap().status,
            dozer_core::protocol::CapabilityStatus::Ok
        );
    }

    #[test]
    fn completed_results_keep_their_json_value_intact() {
        let bus = CapabilityBus::default();
        let _rx = bus.enqueue(request("big", now_ms() + 5_000)).unwrap();
        let _ = bus.take(1, None, None);
        let value = json!({
            "status": "accepted",
            "nested": {"rows": [1, 2, 3], "text": "x".repeat(4096)},
        });
        assert!(bus.report(CapabilityResult::ok("big", value.clone()), None));
        let queried = bus.query(1, "big").expect("terminal result");
        assert_eq!(queried.value.as_ref().unwrap(), &value);
    }

    #[test]
    fn running_requests_are_queryable_and_cancellable() {
        use dozer_core::protocol::CapabilityStatus;
        let bus = CapabilityBus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 5_000)).unwrap();
        assert_eq!(bus.query(1, "a").unwrap().status, CapabilityStatus::Running);
        let cancelled = bus.cancel(1, "a").unwrap();
        assert_eq!(cancelled.status, CapabilityStatus::Failed);
        assert_eq!(class(&cancelled), CapabilityErrorClass::Cancelled);
        assert_eq!(bus.query(1, "a").unwrap().status, CapabilityStatus::Failed);
        assert!(bus.take(1, None, None).is_empty());
        assert!(bus.cancel(1, "missing").is_none());
    }

    #[test]
    fn query_of_a_running_request_carries_its_args() {
        let bus = CapabilityBus::default();
        let pending = request("a", now_ms() + 5_000);
        let args = pending.args.clone();
        let _rx = bus.enqueue(pending).unwrap();
        let running = bus.query(1, "a").expect("running");
        assert_eq!(
            running.status,
            dozer_core::protocol::CapabilityStatus::Running
        );
        assert_eq!(running.value, Some(args.clone()));
        // Dispatched but not reported: still running, still carrying the args.
        assert_eq!(bus.take(1, None, None).len(), 1);
        assert_eq!(bus.query(1, "a").unwrap().value, Some(args.clone()));
        // A cancelled answer carries them too, so an adapter can echo the
        // request's own fields.
        assert_eq!(bus.cancel(1, "a").unwrap().value, Some(args));
    }

    #[test]
    fn expired_requests_are_not_dispatched() {
        let bus = CapabilityBus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 50)).unwrap();
        std::thread::sleep(Duration::from_millis(120));
        assert!(bus.take(1, None, None).is_empty());
    }

    #[test]
    fn active_request_of_a_dead_gui_fails_as_unknown_after_dispatch() {
        let bus = CapabilityBus::default();
        let rx = bus.enqueue(request("a", now_ms() + 60_000)).unwrap();
        let Enqueue::Wait(mut rx) = rx else {
            panic!("expected wait")
        };
        assert_eq!(bus.take(1, None, None).len(), 1);
        assert_eq!(bus.reap_active(Duration::ZERO), 1);
        let waited = rx.try_recv().expect("waiter is notified");
        assert_eq!(class(&waited), CapabilityErrorClass::UnknownAfterDispatch);
        let queried = bus.query(1, "a").expect("terminal result");
        assert_eq!(class(&queried), CapabilityErrorClass::UnknownAfterDispatch);
        // The serial slot is free again for the same project.
        let _ = bus.enqueue(request("b", now_ms() + 60_000)).unwrap();
        assert_eq!(bus.take(1, None, None).len(), 1);
    }

    #[test]
    fn active_request_of_a_polling_gui_is_not_reaped() {
        let bus = CapabilityBus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 60_000)).unwrap();
        assert_eq!(bus.take(1, None, None).len(), 1);
        assert_eq!(bus.reap_active(Duration::from_secs(5)), 0);
    }

    #[test]
    fn reaped_active_request_is_not_redispatched() {
        let bus = CapabilityBus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 60_000)).unwrap();
        assert_eq!(bus.take(1, None, None).len(), 1);
        assert_eq!(bus.reap_active(Duration::ZERO), 1);
        assert!(bus.take(1, None, None).is_empty());
    }

    #[test]
    fn late_report_after_active_reap_is_rejected() {
        let bus = CapabilityBus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 60_000)).unwrap();
        assert_eq!(bus.take(1, None, None).len(), 1);
        assert_eq!(bus.reap_active(Duration::ZERO), 1);
        assert!(!bus.report(result("a"), None));
        assert_eq!(
            class(&bus.query(1, "a").unwrap()),
            CapabilityErrorClass::UnknownAfterDispatch
        );
    }

    #[test]
    fn report_from_a_replaced_gui_instance_is_rejected() {
        let bus = CapabilityBus::default();
        let _a = bus.enqueue(request("a", now_ms() + 60_000)).unwrap();
        assert_eq!(bus.take(1, Some("gui-a"), None).len(), 1);
        let _b = bus.enqueue(request("b", now_ms() + 60_000)).unwrap();
        // Instance B takes the project over and gets the next request.
        assert_eq!(bus.take(1, Some("gui-b"), None).len(), 1);
        assert!(!bus.report(result("a"), Some("gui-a")));
        // B's own request is untouched by A's late report and completes for B.
        assert_eq!(
            bus.query(1, "b").unwrap().status,
            dozer_core::protocol::CapabilityStatus::Running
        );
        assert!(!bus.report(result("b"), Some("gui-a")));
        assert!(bus.report(result("b"), Some("gui-b")));
        // The replaced instance may not take work back.
        let _c = bus.enqueue(request("c", now_ms() + 60_000)).unwrap();
        assert!(bus.take(1, Some("gui-a"), None).is_empty());
        assert_eq!(bus.take(1, Some("gui-b"), None).len(), 1);
    }

    #[test]
    fn new_instance_takeover_reaps_the_old_instances_active_request() {
        let bus = CapabilityBus::default();
        let _a = bus.enqueue(request("a", now_ms() + 60_000)).unwrap();
        assert_eq!(bus.take(1, Some("gui-a"), None).len(), 1);
        assert!(bus.take(1, Some("gui-b"), None).is_empty());
        let result = bus.query(1, "a").expect("terminal result");
        assert_eq!(class(&result), CapabilityErrorClass::UnknownAfterDispatch);
    }

    #[test]
    fn legacy_client_without_instance_id_keeps_working() {
        let bus = CapabilityBus::default();
        let _a = bus.enqueue(request("a", now_ms() + 60_000)).unwrap();
        assert_eq!(bus.take(1, None, None).len(), 1);
        assert!(bus.report(result("a"), None));
        // A legacy poller does not disturb an established lease.
        let _b = bus.enqueue(request("b", now_ms() + 60_000)).unwrap();
        assert_eq!(bus.take(1, Some("gui-a"), None).len(), 1);
        let _c = bus.enqueue(request("c", now_ms() + 60_000)).unwrap();
        assert!(bus.take(1, None, None).is_empty());
        assert!(bus.report(result("b"), Some("gui-a")));
    }

    #[test]
    fn request_before_first_poll_is_not_reaped_within_startup_grace() {
        let bus = CapabilityBus::with_startup_grace(Duration::from_millis(150));
        let _a = bus.enqueue(request("a", now_ms() + 60_000)).unwrap();
        assert_eq!(bus.reap(Duration::from_secs(2), Duration::ZERO), 0);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(bus.reap(Duration::from_secs(2), Duration::ZERO), 1);
        assert_eq!(
            class(&bus.query(1, "a").unwrap()),
            CapabilityErrorClass::ProviderUnavailable
        );
    }

    #[test]
    fn parallel_capability_dispatches_every_pending_request() {
        let bus = CapabilityBus::default();
        let _a = bus.enqueue(parallel("a", now_ms() + 5_000)).unwrap();
        let _b = bus.enqueue(parallel("b", now_ms() + 5_000)).unwrap();
        assert_eq!(bus.take(1, None, None).len(), 2);
        assert!(bus.take(1, None, None).is_empty());
    }

    #[test]
    fn take_with_a_capability_filter_leaves_other_capabilities_queued() {
        let bus = CapabilityBus::default();
        let mut other = parallel("other", now_ms() + 5_000);
        other.capability = "browser_observe".into();
        let _a = bus.enqueue(parallel("nav", now_ms() + 5_000)).unwrap();
        let _b = bus.enqueue(other).unwrap();
        let taken = bus.take(1, None, Some(&["preview_navigate"]));
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].request_id, "nav");
        // The other capability is untouched by the filtered poll.
        let taken = bus.take(1, None, None);
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].capability, "browser_observe");
    }

    #[tokio::test]
    async fn run_capability_classifies_timeouts_by_mutating_and_dispatch() {
        // Never dispatched: plain timeout.
        let bus = Arc::new(CapabilityBus::with_startup_grace(Duration::ZERO));
        let result = run_capability(bus, request("undispatched", now_ms() + 20)).await;
        assert_eq!(class(&result), CapabilityErrorClass::Timeout);

        // Dispatched but read-only: still a plain timeout.
        let bus = Arc::new(CapabilityBus::default());
        let task = tokio::spawn(run_capability(
            bus.clone(),
            parallel("read", now_ms() + 250),
        ));
        poll_until_taken(&bus).await;
        let result = task.await.unwrap();
        assert_eq!(class(&result), CapabilityErrorClass::Timeout);

        // Dispatched and mutating: the effect is unknown.
        let bus = Arc::new(CapabilityBus::default());
        let mut write = parallel("write", now_ms() + 250);
        write.mutating = true;
        let task = tokio::spawn(run_capability(bus.clone(), write));
        poll_until_taken(&bus).await;
        let result = task.await.unwrap();
        assert_eq!(class(&result), CapabilityErrorClass::UnknownAfterDispatch);
    }

    async fn poll_until_taken(bus: &CapabilityBus) {
        for _ in 0..200 {
            if !bus.take(1, None, None).is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("the request was never enqueued");
    }

    /// Fire-and-forget commands (the post-edit reveal) drop their receiver at
    /// once. If they are never dispatched nor reported while the project keeps
    /// being polled, only the abandoned sweep can give their waiter slot back.
    fn fill_with_abandoned(bus: &CapabilityBus, mutating: bool) {
        for i in 0..WAITERS_LIMIT {
            let mut request = parallel(&format!("gone{i}"), now_ms() + 20);
            request.mutating = mutating;
            drop(bus.enqueue(request).unwrap());
        }
    }

    fn outlive_the_deadline() {
        std::thread::sleep(Duration::from_millis(20) + ABANDONED_GRACE);
    }

    #[test]
    fn abandoned_undispatched_requests_free_their_waiter_slot() {
        let bus = CapabilityBus::default();
        fill_with_abandoned(&bus, false);
        outlive_the_deadline();
        assert!(
            bus.take(1, None, None).is_empty(),
            "expired, not dispatched"
        );
        assert_eq!(
            bus.reap(Duration::from_secs(5), Duration::ZERO),
            WAITERS_LIMIT
        );
        assert!(bus.enqueue(request("next", now_ms() + 5_000)).is_ok());
        assert_eq!(
            class(&bus.query(1, "gone0").unwrap()),
            CapabilityErrorClass::Timeout
        );
    }

    #[test]
    fn abandoned_dispatched_requests_free_their_waiter_slot() {
        let bus = CapabilityBus::default();
        fill_with_abandoned(&bus, true);
        assert_eq!(bus.take(1, None, None).len(), WAITERS_LIMIT);
        outlive_the_deadline();
        bus.take(1, None, None); // the provider keeps polling, never reports
        assert_eq!(
            bus.reap(Duration::from_secs(5), Duration::ZERO),
            WAITERS_LIMIT
        );
        assert!(bus.enqueue(request("next", now_ms() + 5_000)).is_ok());
        assert_eq!(
            class(&bus.query(1, "gone0").unwrap()),
            CapabilityErrorClass::UnknownAfterDispatch
        );
        assert!(
            !bus.report(result("gone0"), None),
            "late report is rejected"
        );
    }

    /// A caller still holding its receiver classifies its own timeout; the
    /// sweep must not take the entry away from under it.
    #[test]
    fn a_request_with_a_waiting_caller_is_not_swept() {
        let bus = CapabilityBus::default();
        let _rx = bus.enqueue(parallel("waited", now_ms() + 20)).unwrap();
        assert_eq!(bus.take(1, None, None).len(), 1);
        outlive_the_deadline();
        bus.take(1, None, None);
        assert_eq!(bus.reap(Duration::from_secs(5), Duration::ZERO), 0);
        assert!(bus.forget("waited"), "still recorded as dispatched");
    }
}
