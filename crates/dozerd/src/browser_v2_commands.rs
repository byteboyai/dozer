//! Project-scoped native Browser Use v2 rendezvous.
//!
//! One lock makes expiry, dispatch and completion atomic. Only one request per
//! project is in flight (the GUI executes it on the UI thread); the pending
//! queue is bounded.
use dozer_core::browser_use::now_ms;
use dozer_core::browser_use::v2::{BrowserRequestV2, BrowserResultV2};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use tokio::sync::oneshot;

#[derive(Default)]
pub struct BrowserV2Bus(Mutex<State>);

struct Pending {
    project_id: i64,
    request: BrowserRequestV2,
}

#[derive(Default)]
struct State {
    pending: VecDeque<Pending>,
    waiters: HashMap<String, oneshot::Sender<BrowserResultV2>>,
    active: HashMap<i64, String>,
}

fn request_id(request: &BrowserRequestV2) -> String {
    request.request_id.clone().into()
}

impl BrowserV2Bus {
    pub fn enqueue(
        &self,
        request: BrowserRequestV2,
        project_id: i64,
    ) -> Result<oneshot::Receiver<BrowserResultV2>, String> {
        request
            .validate(now_ms())
            .map_err(|error| error.to_string())?;
        let id = request_id(&request);
        let mut state = self.0.lock().expect("browser v2 bus");
        if state.waiters.len() >= 32 {
            return Err("Browser v2 queue is full".into());
        }
        if state.waiters.contains_key(&id) {
            return Err("Duplicate browser v2 request_id".into());
        }
        let (tx, rx) = oneshot::channel();
        state.waiters.insert(id, tx);
        state.pending.push_back(Pending {
            project_id,
            request,
        });
        Ok(rx)
    }

    /// Hand the oldest non-expired request for this project to the GUI.
    pub fn take(&self, project_id: i64) -> Vec<BrowserRequestV2> {
        let mut state = self.0.lock().expect("browser v2 bus");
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
        state
            .active
            .insert(project_id, request_id(&pending.request));
        vec![pending.request]
    }

    pub fn report(&self, result: BrowserResultV2) -> bool {
        let id: String = result.request_id.clone().into();
        let mut state = self.0.lock().expect("browser v2 bus");
        let Some(tx) = state.waiters.remove(&id) else {
            return false;
        };
        state.active.retain(|_, active| active != &id);
        tx.send(result).is_ok()
    }

    /// Drop a timed-out request. Returns whether it had been dispatched.
    pub fn forget(&self, id: &str) -> bool {
        let mut state = self.0.lock().expect("browser v2 bus");
        let dispatched = state.active.values().any(|active| active == id);
        state.waiters.remove(id);
        state
            .pending
            .retain(|pending| request_id(&pending.request) != id);
        state.active.retain(|_, active| active != id);
        dispatched
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dozer_core::browser_use::v2::{
        ActionV2, BrowserResultV2, OperationStateV2, ProjectKey, RequestId, SCHEMA_VERSION, Scope,
        TargetRef,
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
            },
            deadline_ms,
            expected_document: None,
            limits: None,
        }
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
            tabs: None,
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
        assert_eq!(bus.take(1).len(), 1);
        assert!(bus.take(1).is_empty(), "one active request per project");
        assert_eq!(bus.take(2).len(), 0);
    }

    #[test]
    fn reports_by_request_id_and_clears_the_active_slot() {
        let bus = BrowserV2Bus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 5_000), 1).unwrap();
        let taken = bus.take(1);
        assert_eq!(taken.len(), 1);
        assert!(bus.report(result("a")));
        assert!(!bus.report(result("a")));
    }

    #[test]
    fn forget_returns_whether_the_request_was_dispatched() {
        let bus = BrowserV2Bus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 5_000), 1).unwrap();
        assert!(!bus.forget("a"));
        let _rx = bus.enqueue(request("b", now_ms() + 5_000), 1).unwrap();
        let _ = bus.take(1);
        assert!(bus.forget("b"));
    }

    #[test]
    fn expired_requests_are_not_dispatched() {
        let bus = BrowserV2Bus::default();
        let _rx = bus.enqueue(request("a", now_ms() + 50), 1).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(120));
        assert!(bus.take(1).is_empty());
    }
}
