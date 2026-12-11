//! Project-scoped Browser Use rendezvous. One lock makes expiry, dispatch and completion atomic.
use dozer_core::browser_use::{
    BrowserCommand, BrowserOutcome, command_timeout_ms, now_ms, validate,
};
use dozer_core::sync::LockRecover;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use tokio::sync::oneshot;

#[derive(Default)]
pub struct BrowserCommandBus(Mutex<State>);

#[derive(Default)]
struct State {
    pending: VecDeque<BrowserCommand>,
    waiters: HashMap<String, (i64, oneshot::Sender<BrowserOutcome>)>,
    active: HashMap<i64, String>,
}

impl BrowserCommandBus {
    pub fn enqueue(
        &self,
        mut command: BrowserCommand,
    ) -> Result<oneshot::Receiver<BrowserOutcome>, String> {
        validate(command.tab_id, &command.action).map_err(str::to_owned)?;
        let mut state = self.0.lock_recover("browser bus");
        if state.waiters.len() >= 32 {
            return Err("Browser command queue is full".into());
        }
        if state.waiters.contains_key(&command.request_id) {
            return Err("Duplicate browser request_id".into());
        }
        command.expires_at_ms = now_ms() + command_timeout_ms(&command.action);
        let (tx, rx) = oneshot::channel();
        state
            .waiters
            .insert(command.request_id.clone(), (command.project_id, tx));
        state.pending.push_back(command);
        Ok(rx)
    }

    /// Serialize operations per project, including asynchronous DOM callbacks.
    pub fn take(&self, project_id: i64) -> Vec<BrowserCommand> {
        let mut state = self.0.lock_recover("browser bus");
        if state.active.contains_key(&project_id) {
            return Vec::new();
        }
        let now = now_ms();
        let Some(index) = state
            .pending
            .iter()
            .position(|c| c.project_id == project_id && c.expires_at_ms > now)
        else {
            return Vec::new();
        };
        let command = state.pending.remove(index).unwrap();
        state.active.insert(project_id, command.request_id.clone());
        vec![command]
    }

    pub fn report(&self, outcome: BrowserOutcome) -> bool {
        let mut state = self.0.lock_recover("browser bus");
        if state.active.get(&outcome.project_id) != Some(&outcome.request_id) {
            return false;
        }
        let Some((project, _)) = state.waiters.get(&outcome.request_id) else {
            return false;
        };
        if *project != outcome.project_id {
            return false;
        }
        let (_, tx) = state.waiters.remove(&outcome.request_id).unwrap();
        state.active.remove(&outcome.project_id);
        tx.send(outcome).is_ok()
    }

    /// Return whether the request left the queue, so a timed-out write is
    /// reported as unknown_after_dispatch rather than safe-to-retry timeout.
    pub fn forget(&self, request_id: &str) -> bool {
        let mut state = self.0.lock_recover("browser bus");
        let dispatched = state.active.values().any(|id| id == request_id);
        state.waiters.remove(request_id);
        state.pending.retain(|c| c.request_id != request_id);
        state.active.retain(|_, id| id != request_id);
        dispatched
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dozer_core::browser_use::BrowserAction;
    fn command(id: &str, project_id: i64) -> BrowserCommand {
        BrowserCommand {
            request_id: id.into(),
            project_id,
            tab_id: None,
            action: BrowserAction::ListTabs,
            expires_at_ms: 0,
        }
    }

    #[test]
    fn projects_are_isolated_and_operations_are_serialized_until_completion() {
        let bus = BrowserCommandBus::default();
        let mut rx = bus.enqueue(command("a", 1)).unwrap();
        let _b = bus.enqueue(command("b", 1)).unwrap();
        let _c = bus.enqueue(command("c", 2)).unwrap();
        assert!(bus.enqueue(command("a", 1)).is_err());
        let a = bus.take(1).remove(0);
        assert!(a.expires_at_ms > now_ms());
        assert!(bus.take(1).is_empty());
        assert_eq!(bus.take(2)[0].request_id, "c");
        assert!(!bus.report(BrowserOutcome::success(
            &command("a", 2),
            serde_json::json!({})
        )));
        assert!(bus.report(BrowserOutcome::success(&a, serde_json::json!({"tabs":[]}))));
        assert!(rx.try_recv().unwrap().result.is_ok());
        assert_eq!(bus.take(1)[0].request_id, "b");
    }

    #[test]
    fn timeout_removes_pending_and_active_work_and_rejects_late_reports() {
        let bus = BrowserCommandBus::default();
        let _rx = bus.enqueue(command("a", 1)).unwrap();
        assert!(!bus.forget("a"));
        assert!(bus.take(1).is_empty());
        let _rx = bus.enqueue(command("b", 1)).unwrap();
        let b = bus.take(1).remove(0);
        assert!(bus.forget("b"));
        assert!(!bus.report(BrowserOutcome::success(&b, serde_json::json!({}))));
        let _rx = bus.enqueue(command("c", 1)).unwrap();
        assert_eq!(bus.take(1)[0].request_id, "c");
    }
}
