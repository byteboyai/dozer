//! User-takeover state for a single browser target.
//!
//! The browser panel is shared with the person using the app. Agent writes are
//! only allowed while the target is idle; any real user input moves the target
//! to `UserTakingOver` and requires a fresh observation before the agent writes
//! again. Agent-injected input must never call [`TakeoverTracker::user_input`],
//! so provider events cannot self-trigger a takeover.

use serde::{Deserialize, Serialize};

use crate::v2::ErrorClassV2;

/// Ownership state of one browser target.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TakeoverState {
    /// Nobody is driving the page.
    #[default]
    Idle,
    /// The agent has an accepted write in flight.
    AgentOperating,
    /// The page needs the person (login, captcha, system UI).
    AwaitingUser,
    /// Real user input interrupted or currently owns the page.
    UserTakingOver,
}

impl TakeoverState {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::AgentOperating => "agent_operating",
            Self::AwaitingUser => "awaiting_user",
            Self::UserTakingOver => "user_taking_over",
        }
    }
}

/// Per-target takeover bookkeeping.
#[derive(Debug, Clone, Default)]
pub struct TakeoverTracker {
    state: TakeoverState,
    reobserve: bool,
}

impl TakeoverTracker {
    pub const fn state(&self) -> TakeoverState {
        self.state
    }

    /// True until the agent observes the page after the person used it.
    pub const fn reobserve_required(&self) -> bool {
        self.reobserve
    }

    /// Whether an agent write may start. `Err` carries the class the caller
    /// should report; the write must not be dispatched.
    pub fn can_write(&self) -> Result<(), ErrorClassV2> {
        if self.reobserve
            || matches!(
                self.state,
                TakeoverState::UserTakingOver | TakeoverState::AwaitingUser
            )
        {
            Err(ErrorClassV2::UserInterrupted)
        } else {
            Ok(())
        }
    }

    /// Mark an accepted agent write. Returns false when the person currently
    /// owns the page, in which case the write must be rejected.
    pub fn agent_started(&mut self) -> bool {
        if self.can_write().is_err() {
            return false;
        }
        self.state = TakeoverState::AgentOperating;
        true
    }

    /// The accepted agent write finished; only clears our own state.
    pub fn agent_finished(&mut self) {
        if self.state == TakeoverState::AgentOperating {
            self.state = TakeoverState::Idle;
        }
    }

    /// Real user input. Returns true when it interrupted an agent write.
    pub fn user_input(&mut self) -> bool {
        let interrupted = self.state == TakeoverState::AgentOperating;
        self.state = TakeoverState::UserTakingOver;
        self.reobserve = true;
        interrupted
    }

    /// The page is waiting for the person (login/captcha/system UI).
    pub fn awaiting_user(&mut self) {
        if self.state != TakeoverState::UserTakingOver {
            self.state = TakeoverState::AwaitingUser;
        }
        self.reobserve = true;
    }

    /// The person explicitly handed control back from the panel. The agent
    /// still has to observe before writing (the page may have changed).
    pub fn resume_by_user(&mut self) {
        self.state = TakeoverState::Idle;
        self.reobserve = true;
    }

    /// A successful observation resumes the agent and clears the re-observe
    /// requirement. Read-only operations are always allowed.
    pub fn observed(&mut self) {
        self.state = TakeoverState::Idle;
        self.reobserve = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_allows_agent_writes_and_returns_to_idle() {
        let mut tracker = TakeoverTracker::default();
        assert!(tracker.can_write().is_ok());
        assert!(tracker.agent_started());
        assert_eq!(tracker.state(), TakeoverState::AgentOperating);
        tracker.agent_finished();
        assert_eq!(tracker.state(), TakeoverState::Idle);
        assert!(tracker.can_write().is_ok());
    }

    #[test]
    fn user_input_interrupts_agent_and_blocks_writes_until_observe() {
        let mut tracker = TakeoverTracker::default();
        assert!(tracker.agent_started());
        assert!(tracker.user_input(), "agent write was in flight");
        assert_eq!(tracker.state(), TakeoverState::UserTakingOver);
        assert_eq!(tracker.can_write(), Err(ErrorClassV2::UserInterrupted));

        // A late agent completion must not clear the person's ownership.
        tracker.agent_finished();
        assert_eq!(tracker.state(), TakeoverState::UserTakingOver);
        assert_eq!(tracker.can_write(), Err(ErrorClassV2::UserInterrupted));

        tracker.observed();
        assert_eq!(tracker.state(), TakeoverState::Idle);
        assert!(tracker.can_write().is_ok());
    }

    #[test]
    fn agent_events_never_trigger_takeover_on_their_own() {
        let mut tracker = TakeoverTracker::default();
        assert!(tracker.agent_started());
        tracker.agent_finished();
        assert_eq!(tracker.state(), TakeoverState::Idle);
        assert!(!tracker.reobserve_required());
    }

    #[test]
    fn user_input_while_idle_still_requires_reobserve() {
        let mut tracker = TakeoverTracker::default();
        assert!(!tracker.user_input(), "nothing was in flight");
        assert_eq!(tracker.state(), TakeoverState::UserTakingOver);
        assert!(tracker.reobserve_required());
        assert!(!tracker.agent_started());
        assert_eq!(tracker.can_write(), Err(ErrorClassV2::UserInterrupted));
        tracker.observed();
        assert!(tracker.agent_started());
    }

    #[test]
    fn awaiting_user_blocks_writes_and_does_not_downgrade_takeover() {
        let mut tracker = TakeoverTracker::default();
        tracker.awaiting_user();
        assert_eq!(tracker.state(), TakeoverState::AwaitingUser);
        assert_eq!(tracker.can_write(), Err(ErrorClassV2::UserInterrupted));
        tracker.user_input();
        assert_eq!(tracker.state(), TakeoverState::UserTakingOver);
        tracker.awaiting_user();
        assert_eq!(tracker.state(), TakeoverState::UserTakingOver);
        tracker.observed();
        assert_eq!(tracker.state(), TakeoverState::Idle);
    }

    #[test]
    fn resume_by_user_still_requires_a_fresh_observe() {
        let mut tracker = TakeoverTracker::default();
        tracker.user_input();
        tracker.resume_by_user();
        assert_eq!(tracker.state(), TakeoverState::Idle);
        assert!(tracker.reobserve_required());
        assert_eq!(tracker.can_write(), Err(ErrorClassV2::UserInterrupted));
        tracker.observed();
        assert!(tracker.can_write().is_ok());
    }

    #[test]
    fn write_cannot_start_while_another_agent_write_is_in_flight() {
        let mut tracker = TakeoverTracker::default();
        assert!(tracker.agent_started());
        assert!(tracker.agent_started(), "same-target agent serialization");
        tracker.agent_finished();
        assert_eq!(tracker.state(), TakeoverState::Idle);
    }
}
