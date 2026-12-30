//! Pure approval logic: the pending queue, outcome mapping and detail
//! sanitiser. No `App` dependency; every clock is an injected parameter.

use dozer_core::protocol::{CapabilityErrorClass, CapabilityRequest, CapabilityResult};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub(crate) type ApprovalId = u64;

/// How long a request waits for a human before it is treated as denied.
pub(crate) const APPROVAL_TIMEOUT: Duration = Duration::from_secs(300);
/// How often a pending request is checked against the daemon's view of it.
/// 每个项目同时最多挂起的审批数。守护进程的等待槽(`WAITERS_LIMIT`)全局只有
/// 32 个,挂起的审批加上长达 17 分钟的 SSH 调用会把它占满、挤掉浏览器与预览工具。
pub(crate) const MAX_PENDING_PER_PROJECT: usize = 8;

pub(crate) const RECONCILE_EVERY: Duration = Duration::from_secs(2);

/// 警示条首次显示后,这段时间内忽略"批准"类点击(拒绝不受限),
/// 防止对上一条的连击批准一条没读过的请求。
pub(crate) const APPROVAL_ARM_DELAY: Duration = Duration::from_millis(500);

/// 屏幕上的警示条正显示哪条请求、从何时起。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Shown {
    id: ApprovalId,
    since: Instant,
}

impl Shown {
    /// 记下此刻屏幕上的条目:换了条目或刚重新可见就重新计时;看不见
    /// (没有条目,或被别的弹窗盖住)就清掉。
    pub(crate) fn track(shown: &mut Option<Shown>, visible: Option<ApprovalId>, now: Instant) {
        match visible {
            None => *shown = None,
            Some(id) if shown.is_some_and(|s| s.id == id) => {}
            Some(id) => *shown = Some(Shown { id, since: now }),
        }
    }

    /// 这次点击算不算数:拒绝永远算;批准只认屏幕上那一条、且已显示满
    /// `APPROVAL_ARM_DELAY`。
    pub(crate) fn accepts(
        shown: Option<Shown>,
        id: ApprovalId,
        choice: ApprovalChoice,
        now: Instant,
    ) -> bool {
        choice == ApprovalChoice::Deny
            || shown.is_some_and(|s| {
                s.id == id && now.saturating_duration_since(s.since) >= APPROVAL_ARM_DELAY
            })
    }
}

/// What the approval card shows.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ApprovalSummary {
    pub title: String,
    pub fields: Vec<(String, String)>,
    pub detail: Option<String>,
}

/// An optional "approve and remember" action offered with an ask.
#[derive(Debug, Clone)]
pub(crate) struct RememberOffer {
    pub label: String,
    pub on_remember: crate::app::Message,
}

#[derive(Debug, Clone)]
pub(crate) struct ApprovalAsk {
    pub panel: &'static str,
    pub summary: ApprovalSummary,
    pub remember: Option<RememberOffer>,
    /// 门禁给出的不透明标记:审批框展示的是哪个对象(SSH 是主机指纹,上传下载还有本地文件的身份)。随条目原样
    /// 交给执行方,由它核对对象没有在等待期间被改掉。不得包含凭据。
    pub bound: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) enum Decision {
    Auto,
    Ask(Box<ApprovalAsk>),
    Fail(CapabilityErrorClass, String),
}

pub(crate) struct GateContext<'a> {
    pub request: &'a CapabilityRequest,
    pub workspace: Option<&'a crate::workspace::Workspace>,
    /// The UI language for the strings of an `Ask`.
    pub locale: &'a str,
    /// Set when a waiting request is decided again: the `ApprovalAsk::bound`
    /// it was queued with. The gate must judge that same object, not whatever
    /// the arguments resolve to by now.
    pub bound: Option<&'a str>,
}

pub(crate) struct Gate {
    pub capability: &'static str,
    pub decide: fn(&GateContext<'_>) -> Decision,
}

const fn ssh_gate(capability: &'static str) -> Gate {
    Gate {
        capability,
        decide: crate::extensions::ssh::agent::decide,
    }
}

pub(crate) const GATES: &[Gate] = &[
    ssh_gate("ssh_exec"),
    ssh_gate("ssh_terminal_wait"),
    ssh_gate("ssh_sftp_list"),
    ssh_gate("ssh_sftp_reveal"),
    ssh_gate("ssh_sftp_read"),
    ssh_gate("ssh_sftp_write"),
    ssh_gate("ssh_sftp_remove"),
    ssh_gate("ssh_sftp_upload"),
    ssh_gate("ssh_sftp_download"),
];

#[cfg(test)]
pub(crate) fn gate_for(capability: &str) -> Option<&'static Gate> {
    GATES.iter().find(|gate| gate.capability == capability)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApprovalChoice {
    Approve,
    ApproveAndRemember,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApprovalOutcome {
    Approved { remember: bool },
    Denied,
    TimedOut,
    Cancelled,
}

#[derive(Debug, Clone)]
pub(crate) struct PendingApproval {
    pub id: ApprovalId,
    pub project_id: i64,
    pub request: CapabilityRequest,
    pub ask: ApprovalAsk,
    pub expires_at: Instant,
    pub last_reconciled: Instant,
}

#[derive(Debug, Clone)]
pub(crate) struct Resolved {
    pub pending: PendingApproval,
    pub outcome: ApprovalOutcome,
}

/// `ApprovalQueue::enqueue` 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Enqueued {
    Queued(ApprovalId),
    /// 这个 `request_id` 已在等待(守护进程可能把同一请求再发一次);原条目会作答。
    Duplicate,
    /// 该项目挂起的审批已达 `MAX_PENDING_PER_PROJECT`。
    TooMany,
}

#[derive(Debug, Default)]
pub(crate) struct ApprovalQueue {
    items: VecDeque<PendingApproval>,
    next_id: ApprovalId,
}

impl ApprovalQueue {
    /// Queue an ask. A `request_id` that is already waiting is `Duplicate`
    /// (the daemon may hand the same request out again); a project already at
    /// `MAX_PENDING_PER_PROJECT` gets `TooMany`.
    pub(crate) fn enqueue(
        &mut self,
        now: Instant,
        project_id: i64,
        request: CapabilityRequest,
        ask: ApprovalAsk,
    ) -> Enqueued {
        if self
            .items
            .iter()
            .any(|p| p.request.request_id == request.request_id)
        {
            return Enqueued::Duplicate;
        }
        if self
            .items
            .iter()
            .filter(|p| p.project_id == project_id)
            .count()
            >= MAX_PENDING_PER_PROJECT
        {
            return Enqueued::TooMany;
        }
        self.next_id += 1;
        let id = self.next_id;
        self.items.push_back(PendingApproval {
            id,
            project_id,
            request,
            ask,
            expires_at: now + APPROVAL_TIMEOUT,
            last_reconciled: now,
        });
        Enqueued::Queued(id)
    }

    #[cfg(test)]
    pub(crate) fn front(&self) -> Option<&PendingApproval> {
        self.items.front()
    }

    /// 这个项目有没有在等用户批准的请求。
    pub(crate) fn waits_for_project(&self, project_id: i64) -> bool {
        self.items.iter().any(|p| p.project_id == project_id)
    }

    /// 这个会话发起的请求有没有在等用户批准。
    pub(crate) fn waits_for_session(&self, session_id: &str) -> bool {
        self.items
            .iter()
            .any(|p| p.request.session_id.as_deref() == Some(session_id))
    }

    /// Waiting entries, oldest first.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &PendingApproval> {
        self.items.iter()
    }

    // Only the tests count entries.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    fn take(&mut self, id: ApprovalId) -> Option<PendingApproval> {
        let index = self.items.iter().position(|p| p.id == id)?;
        self.items.remove(index)
    }

    /// Resolve an entry with the user's choice. A lapsed entry (approval
    /// window over -> `TimedOut`, request deadline over -> `Cancelled`, the
    /// latter winning when both apply) never resolves to `Approved`: the
    /// choice is ignored and the entry is removed.
    pub(crate) fn resolve(
        &mut self,
        now: Instant,
        now_ms: u64,
        id: ApprovalId,
        choice: ApprovalChoice,
    ) -> Option<Resolved> {
        let pending = self.take(id)?;
        let outcome = lapsed_outcome(&pending, now, now_ms).unwrap_or(match choice {
            ApprovalChoice::Approve => ApprovalOutcome::Approved { remember: false },
            ApprovalChoice::ApproveAndRemember => ApprovalOutcome::Approved { remember: true },
            ApprovalChoice::Deny => ApprovalOutcome::Denied,
        });
        Some(Resolved { pending, outcome })
    }

    pub(crate) fn cancel(&mut self, id: ApprovalId) -> Option<Resolved> {
        let pending = self.take(id)?;
        Some(Resolved {
            pending,
            outcome: ApprovalOutcome::Cancelled,
        })
    }

    /// Remove entries whose approval window passed (`TimedOut`) or whose
    /// request deadline passed (`Cancelled`).
    pub(crate) fn expire(&mut self, now: Instant, now_ms: u64) -> Vec<Resolved> {
        let mut resolved = Vec::new();
        let mut kept = VecDeque::with_capacity(self.items.len());
        for pending in self.items.drain(..) {
            match lapsed_outcome(&pending, now, now_ms) {
                Some(outcome) => resolved.push(Resolved { pending, outcome }),
                None => kept.push_back(pending),
            }
        }
        self.items = kept;
        resolved
    }

    /// Entries not reconciled for `RECONCILE_EVERY`; stamps them as done.
    pub(crate) fn due_for_reconcile(&mut self, now: Instant) -> Vec<(ApprovalId, i64, String)> {
        let mut due = Vec::new();
        for pending in &mut self.items {
            if now.saturating_duration_since(pending.last_reconciled) >= RECONCILE_EVERY {
                pending.last_reconciled = now;
                due.push((
                    pending.id,
                    pending.project_id,
                    pending.request.request_id.clone(),
                ));
            }
        }
        due
    }

    /// Time until the nearest expiry or reconcile; zero when already due.
    pub(crate) fn next_wake(&self, now: Instant) -> Option<Duration> {
        self.items
            .iter()
            .map(|p| p.expires_at.min(p.last_reconciled + RECONCILE_EVERY))
            .min()
            .map(|at| at.saturating_duration_since(now))
    }
}

/// `Cancelled`/`TimedOut` when the entry can no longer be approved.
fn lapsed_outcome(pending: &PendingApproval, now: Instant, now_ms: u64) -> Option<ApprovalOutcome> {
    if pending.request.deadline_ms <= now_ms {
        Some(ApprovalOutcome::Cancelled)
    } else if pending.expires_at <= now {
        Some(ApprovalOutcome::TimedOut)
    } else {
        None
    }
}

/// Which waiting entries need no human any more: those whose gate, asked again
/// through `redecide`, now says `Auto`. Everything else keeps waiting, also a
/// `Fail`: the user still decides, and the executor reports what is wrong.
pub(crate) fn newly_auto<'a>(
    pending: impl Iterator<Item = &'a PendingApproval>,
    redecide: impl Fn(&PendingApproval) -> Option<Decision>,
) -> Vec<ApprovalId> {
    pending
        .filter(|entry| matches!(redecide(entry), Some(Decision::Auto)))
        .map(|entry| entry.id)
        .collect()
}

/// What to do with a request once its approval resolved.
#[derive(Debug)]
pub(crate) enum Next {
    Execute,
    Report(CapabilityResult),
    Drop,
}

pub(crate) fn next_step(request_id: &str, outcome: &ApprovalOutcome) -> Next {
    match outcome {
        ApprovalOutcome::Approved { .. } => Next::Execute,
        ApprovalOutcome::Denied => Next::Report(CapabilityResult::failed(
            request_id,
            CapabilityErrorClass::Denied,
            "用户拒绝了这次操作",
        )),
        ApprovalOutcome::TimedOut => Next::Report(CapabilityResult::failed(
            request_id,
            CapabilityErrorClass::ApprovalTimeout,
            "超过 5 分钟无人审批,已按拒绝处理",
        )),
        ApprovalOutcome::Cancelled => Next::Drop,
    }
}

/// Single-line variant of [`sanitize_detail`] for titles, field labels and
/// values, agent names and button labels: newlines and carriage returns also
/// become visible placeholders (`\n`, `\r`) so they cannot fake an extra row.
pub(crate) fn sanitize_line(text: &str) -> String {
    sanitize_detail(&text.replace('\r', "\\r")).replace('\n', "\\n")
}

/// Make agent-supplied text safe to show: control characters (other than
/// newline and tab) and bidi overrides become visible escapes.
pub(crate) fn sanitize_detail(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        // Bidi overrides, paragraph/line separators (U+2029 makes cosmic-text
        // assert on mixed-direction paragraphs) and invisible/reordering marks.
        let bidi = matches!(
            c,
            '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2060}'..='\u{2064}'
                | '\u{061c}'
                | '\u{feff}'
                | '\u{00ad}'
                | '\u{e0000}'..='\u{e007f}'
        );
        if bidi || (c.is_control() && c != '\n' && c != '\t') {
            let code = c as u32;
            // C0 controls and DEL as `\xNN`; C1 controls and bidi as `\u{..}`.
            if !bidi && (code < 0x20 || code == 0x7f) {
                out.push_str(&format!("\\x{code:02x}"));
            } else {
                out.push_str(&format!("\\u{{{code:x}}}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_waiting_request_is_found_by_session_and_by_project() {
        let now = Instant::now();
        let (mut q, _) = queue_with(now, &["a"]);
        let project = q.front().unwrap().project_id;
        assert!(q.waits_for_project(project));
        assert!(!q.waits_for_project(project + 1));
        assert!(!q.waits_for_session("s1"), "no session on the request");
        q.items[0].request.session_id = Some("s1".into());
        assert!(q.waits_for_session("s1"));
        assert!(!q.waits_for_session("s2"));
    }

    #[test]
    fn approve_waits_500ms_and_deny_does_not() {
        let t0 = Instant::now();
        let mut shown = None;
        Shown::track(&mut shown, Some(1), t0);
        let at = |ms| t0 + Duration::from_millis(ms);
        use ApprovalChoice::*;
        for choice in [Approve, ApproveAndRemember] {
            assert!(!Shown::accepts(shown, 1, choice, at(499)));
            assert!(Shown::accepts(shown, 1, choice, at(500)));
        }
        assert!(Shown::accepts(shown, 1, Deny, at(0)));
        assert!(Shown::accepts(None, 1, Deny, at(0)));
    }

    #[test]
    fn arming_restarts_for_a_new_entry_and_after_being_hidden() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let approve = ApprovalChoice::Approve;
        let mut shown = None;
        Shown::track(&mut shown, Some(1), t0);
        Shown::track(&mut shown, Some(1), at(400));
        assert!(
            Shown::accepts(shown, 1, approve, at(500)),
            "same entry keeps its clock"
        );
        assert!(
            !Shown::accepts(shown, 2, approve, at(900)),
            "not the entry on screen"
        );
        Shown::track(&mut shown, Some(2), at(1000));
        assert!(!Shown::accepts(shown, 2, approve, at(1400)));
        Shown::track(&mut shown, None, at(2000));
        assert!(!Shown::accepts(shown, 2, approve, at(3000)), "hidden");
        Shown::track(&mut shown, Some(2), at(3000));
        assert!(!Shown::accepts(shown, 2, approve, at(3400)));
        assert!(Shown::accepts(shown, 2, approve, at(3500)));
    }

    use super::*;
    use dozer_core::protocol::CapabilityConcurrency;

    fn request(id: &str, deadline_ms: u64) -> CapabilityRequest {
        CapabilityRequest {
            request_id: id.into(),
            project_id: 1,
            capability: "x".into(),
            args: serde_json::json!({}),
            deadline_ms,
            concurrency: CapabilityConcurrency::Parallel,
            mutating: true,
            actor: None,
            session_id: None,
        }
    }

    fn ask() -> ApprovalAsk {
        ApprovalAsk {
            panel: "ssh",
            summary: ApprovalSummary {
                title: "t".into(),
                fields: vec![],
                detail: None,
            },
            remember: None,
            bound: None,
        }
    }

    fn queued(result: Enqueued) -> ApprovalId {
        match result {
            Enqueued::Queued(id) => id,
            other => panic!("expected Queued, got {other:?}"),
        }
    }

    fn queue_with(now: Instant, ids: &[&str]) -> (ApprovalQueue, Vec<ApprovalId>) {
        let mut q = ApprovalQueue::default();
        let ids = ids
            .iter()
            .map(|r| queued(q.enqueue(now, 1, request(r, u64::MAX), ask())))
            .collect();
        (q, ids)
    }

    #[test]
    fn enqueue_assigns_increasing_ids_and_front_is_oldest() {
        let (q, ids) = queue_with(Instant::now(), &["a", "b"]);
        assert!(ids[0] < ids[1]);
        assert_eq!(q.front().unwrap().request.request_id, "a");
    }

    #[test]
    fn enqueue_same_request_id_twice_is_ignored() {
        let now = Instant::now();
        let (mut q, _) = queue_with(now, &["a"]);
        assert_eq!(
            q.enqueue(now, 1, request("a", u64::MAX), ask()),
            Enqueued::Duplicate
        );
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn enqueue_beyond_the_per_project_cap_fails_the_request() {
        let now = Instant::now();
        let mut q = ApprovalQueue::default();
        let ids: Vec<ApprovalId> = (0..MAX_PENDING_PER_PROJECT)
            .map(|i| queued(q.enqueue(now, 1, request(&format!("p1-{i}"), u64::MAX), ask())))
            .collect();
        assert_eq!(
            q.enqueue(now, 1, request("p1-over", u64::MAX), ask()),
            Enqueued::TooMany
        );
        // The cap is per project.
        assert!(matches!(
            q.enqueue(now, 2, request("p2-0", u64::MAX), ask()),
            Enqueued::Queued(_)
        ));
        // A duplicate of a waiting request is still a duplicate, not "too many".
        assert_eq!(
            q.enqueue(now, 1, request("p1-0", u64::MAX), ask()),
            Enqueued::Duplicate
        );
        // Resolving frees a slot.
        q.resolve(now, 0, ids[0], ApprovalChoice::Deny)
            .expect("resolved");
        assert!(matches!(
            q.enqueue(now, 1, request("p1-next", u64::MAX), ask()),
            Enqueued::Queued(_)
        ));
        // Cancelling frees one too.
        assert_eq!(
            q.enqueue(now, 1, request("p1-over2", u64::MAX), ask()),
            Enqueued::TooMany
        );
        q.cancel(ids[1]).expect("cancelled");
        assert!(matches!(
            q.enqueue(now, 1, request("p1-after-cancel", u64::MAX), ask()),
            Enqueued::Queued(_)
        ));
        // Expiry frees them all.
        assert!(!q.expire(now + APPROVAL_TIMEOUT, 0).is_empty());
        assert_eq!(q.len(), 0);
        assert!(matches!(
            q.enqueue(
                now + APPROVAL_TIMEOUT,
                1,
                request("p1-late", u64::MAX),
                ask()
            ),
            Enqueued::Queued(_)
        ));
    }

    #[test]
    fn ssh_approval_wait_equals_the_approval_timeout() {
        assert_eq!(
            dozer_panel_ssh::APPROVAL_WAIT_MS,
            APPROVAL_TIMEOUT.as_millis() as u64
        );
    }

    #[test]
    fn resolve_approve_removes_and_reports_approved_without_remember() {
        let now = Instant::now();
        let (mut q, ids) = queue_with(now, &["a", "b"]);
        let r = q.resolve(now, 0, ids[0], ApprovalChoice::Approve).unwrap();
        assert_eq!(r.outcome, ApprovalOutcome::Approved { remember: false });
        assert_eq!(r.pending.request.request_id, "a");
        assert_eq!(q.len(), 1);
        let d = q.resolve(now, 0, ids[1], ApprovalChoice::Deny).unwrap();
        assert_eq!(d.outcome, ApprovalOutcome::Denied);
    }

    #[test]
    fn resolve_approve_and_remember_sets_remember_true() {
        let now = Instant::now();
        let (mut q, ids) = queue_with(now, &["a"]);
        let r = q
            .resolve(now, 0, ids[0], ApprovalChoice::ApproveAndRemember)
            .unwrap();
        assert_eq!(r.outcome, ApprovalOutcome::Approved { remember: true });
    }

    #[test]
    fn resolve_unknown_id_returns_none() {
        let now = Instant::now();
        let (mut q, _) = queue_with(now, &["a"]);
        assert!(q.resolve(now, 0, 999, ApprovalChoice::Approve).is_none());
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn resolve_after_expire_returns_none() {
        let now = Instant::now();
        let (mut q, ids) = queue_with(now, &["a"]);
        assert_eq!(q.expire(now + APPROVAL_TIMEOUT, 0).len(), 1);
        assert!(q.resolve(now, 0, ids[0], ApprovalChoice::Approve).is_none());
    }

    fn lapsed_resolve(deadline_ms: u64, at: Duration, now_ms: u64) -> ApprovalOutcome {
        let now = Instant::now();
        let mut q = ApprovalQueue::default();
        let id = queued(q.enqueue(now, 1, request("a", deadline_ms), ask()));
        let r = q
            .resolve(now + at, now_ms, id, ApprovalChoice::Approve)
            .unwrap();
        assert_eq!(q.len(), 0);
        r.outcome
    }

    #[test]
    fn resolve_after_the_window_lapsed_reports_timed_out_not_approved() {
        assert_eq!(
            lapsed_resolve(u64::MAX, APPROVAL_TIMEOUT, 0),
            ApprovalOutcome::TimedOut
        );
    }

    #[test]
    fn resolve_after_the_request_deadline_reports_cancelled_not_approved() {
        assert_eq!(
            lapsed_resolve(1_000, Duration::ZERO, 1_000),
            ApprovalOutcome::Cancelled
        );
    }

    #[test]
    fn resolve_when_both_lapsed_reports_cancelled() {
        assert_eq!(
            lapsed_resolve(1_000, APPROVAL_TIMEOUT, 1_000),
            ApprovalOutcome::Cancelled
        );
    }

    #[test]
    fn expire_marks_timed_out_after_approval_timeout() {
        let now = Instant::now();
        let (mut q, _) = queue_with(now, &["a"]);
        assert!(
            q.expire(now + APPROVAL_TIMEOUT - Duration::from_secs(1), 0)
                .is_empty()
        );
        let out = q.expire(now + APPROVAL_TIMEOUT, 0);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].outcome, ApprovalOutcome::TimedOut);
        assert_eq!(q.len(), 0);
    }

    #[test]
    fn expire_cancels_when_request_deadline_passed() {
        let now = Instant::now();
        let mut q = ApprovalQueue::default();
        queued(q.enqueue(now, 1, request("a", 1_000), ask()));
        queued(q.enqueue(now, 1, request("b", 5_000), ask()));
        let out = q.expire(now, 1_000);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].outcome, ApprovalOutcome::Cancelled);
        assert_eq!(out[0].pending.request.request_id, "a");
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn cancel_removes_the_entry() {
        let (mut q, ids) = queue_with(Instant::now(), &["a", "b"]);
        let r = q.cancel(ids[0]).unwrap();
        assert_eq!(r.outcome, ApprovalOutcome::Cancelled);
        assert_eq!(q.len(), 1);
        assert!(q.cancel(ids[0]).is_none());
    }

    #[test]
    fn due_for_reconcile_throttles_to_every_two_seconds() {
        let now = Instant::now();
        let (mut q, ids) = queue_with(now, &["a"]);
        assert!(q.due_for_reconcile(now + Duration::from_secs(1)).is_empty());
        let t2 = now + Duration::from_secs(2);
        assert_eq!(q.due_for_reconcile(t2), vec![(ids[0], 1, "a".to_string())]);
        assert!(q.due_for_reconcile(t2 + Duration::from_secs(1)).is_empty());
        assert_eq!(q.due_for_reconcile(t2 + Duration::from_secs(2)).len(), 1);
    }

    #[test]
    fn next_wake_is_the_nearest_expiry_or_reconcile() {
        let now = Instant::now();
        assert_eq!(ApprovalQueue::default().next_wake(now), None);
        let (mut q, _) = queue_with(now, &["a"]);
        assert_eq!(q.next_wake(now), Some(RECONCILE_EVERY));
        assert_eq!(
            q.next_wake(now + Duration::from_secs(5)),
            Some(Duration::ZERO)
        );
        // After reconciling late, the expiry becomes the nearest wake.
        let late = now + APPROVAL_TIMEOUT - Duration::from_secs(1);
        q.due_for_reconcile(late);
        assert_eq!(q.next_wake(late), Some(Duration::from_secs(1)));
    }

    #[test]
    fn newly_auto_picks_only_entries_whose_gate_says_auto() {
        let (q, ids) = queue_with(Instant::now(), &["ungated", "auto", "ask", "fail"]);
        let released = newly_auto(q.iter(), |p| match p.request.request_id.as_str() {
            "auto" => Some(Decision::Auto),
            "ask" => Some(Decision::Ask(Box::new(ask()))),
            "fail" => Some(Decision::Fail(CapabilityErrorClass::Internal, "m".into())),
            _ => None,
        });
        assert_eq!(released, [ids[1]]);
    }

    #[test]
    fn next_step_maps_outcomes() {
        assert!(matches!(
            next_step("r", &ApprovalOutcome::Approved { remember: true }),
            Next::Execute
        ));
        let Next::Report(denied) = next_step("r", &ApprovalOutcome::Denied) else {
            panic!("denied should report")
        };
        let err = denied.error.unwrap();
        assert_eq!(err.class, CapabilityErrorClass::Denied);
        assert_eq!(err.message, "用户拒绝了这次操作");
        assert_eq!(denied.request_id, "r");
        let Next::Report(timed_out) = next_step("r", &ApprovalOutcome::TimedOut) else {
            panic!("timeout should report")
        };
        let err = timed_out.error.unwrap();
        assert_eq!(err.class, CapabilityErrorClass::ApprovalTimeout);
        assert_eq!(err.message, "超过 5 分钟无人审批,已按拒绝处理");
        assert!(matches!(
            next_step("r", &ApprovalOutcome::Cancelled),
            Next::Drop
        ));
    }

    #[test]
    fn sanitize_line_makes_newlines_visible_and_reuses_the_rules() {
        assert_eq!(sanitize_line("a\nb\rc"), "a\\nb\\rc");
        assert_eq!(sanitize_line("x\u{202e}y\u{1b}"), "x\\u{202e}y\\x1b");
        assert_eq!(sanitize_line("plain"), "plain");
    }

    #[test]
    fn invisible_and_reordering_chars_are_escaped_at_range_edges() {
        let hidden = [
            0x2028, 0x2029, 0x200b, 0x200f, 0x2060, 0x2064, 0x061c, 0xfeff, 0xad, 0xe0000, 0xe007f,
        ];
        for code in hidden {
            let c = char::from_u32(code).unwrap();
            let want = format!("\\u{{{code:x}}}");
            assert_eq!(
                sanitize_detail(&format!("a{c}b")),
                format!("a{want}b"),
                "{code:x}"
            );
            assert_eq!(
                sanitize_line(&format!("a{c}b")),
                format!("a{want}b"),
                "{code:x}"
            );
        }
        // One outside each range stays untouched.
        for code in [
            0x2027, 0x202f, 0x2010, 0x2065, 0x061b, 0x061d, 0xfefe, 0xac, 0xae, 0xdffff, 0xe0080,
        ] {
            let Some(c) = char::from_u32(code) else {
                continue;
            };
            if c.is_control() {
                continue;
            }
            let s = format!("a{c}b");
            assert_eq!(sanitize_detail(&s), s, "{code:x}");
        }
    }

    #[test]
    fn paragraph_separator_never_reaches_the_text_layout() {
        for s in [
            sanitize_detail("ls\u{2029}אב"),
            sanitize_line("ls\u{2029}אב"),
        ] {
            assert!(!s.contains('\u{2029}'));
            assert!(s.contains("\\u{2029}"));
        }
    }

    #[test]
    fn sanitize_detail_replaces_controls_and_bidi() {
        assert_eq!(sanitize_detail("echo \u{1b}[31mhi"), "echo \\x1b[31mhi");
        assert_eq!(sanitize_detail("a\nb\tc"), "a\nb\tc");
        assert_eq!(sanitize_detail("\u{202e}evil"), "\\u{202e}evil");
        assert_eq!(sanitize_detail("\u{7f}"), "\\x7f");
        assert_eq!(sanitize_detail("\u{85}"), "\\u{85}");
        assert_eq!(sanitize_detail("普通 text"), "普通 text");
    }
}
