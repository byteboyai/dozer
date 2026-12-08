//! Popup opener bookkeeping (B01).
//!
//! bytehost never creates an untracked popup: it blocks the native window and,
//! for a user-gesture popup (`target=_blank`, `window.open`), reports
//! `NewTabRequested` together with the opening target. The host then opens a
//! normal tab in the *same* context (so the same scope profile). This module
//! remembers who asked for which URL so that the tab created for that URL can
//! be linked back to its opener. A silent (no gesture) popup stays blocked and
//! only shows up in the popup record list.
//!
//! The link is a plain value (`TargetRef`) stored at claim time, so closing the
//! opener neither removes it nor affects the popup tab.

use super::*;

use browser_use::v2::TargetRef;

/// Requests older than this are never claimed: the tab for a popup is created on
/// the next GUI sync, so anything older is an abandoned request.
const PENDING_TTL: Duration = Duration::from_secs(10);
const PENDING_CAP: usize = 32;

struct PendingOpen {
    context: Context,
    url: String,
    opener: TargetRef,
    at: Instant,
}

#[derive(Default)]
pub(super) struct OpenerTracker {
    pending: VecDeque<PendingOpen>,
    claimed: HashMap<TargetKey, TargetRef>,
}

impl OpenerTracker {
    /// A user-gesture popup asked for `url` on behalf of `opener`.
    pub(super) fn record_request(
        &mut self,
        context: Context,
        url: &str,
        opener: TargetRef,
        now: Instant,
    ) {
        self.expire(now);
        if self.pending.len() >= PENDING_CAP {
            self.pending.pop_front();
        }
        self.pending.push_back(PendingOpen {
            context,
            url: url.to_owned(),
            opener,
            at: now,
        });
    }

    /// The host is creating `key` for `url`: link it to the matching request.
    /// Only a request from the same context can match, so a popup can never be
    /// attributed to another project's page.
    pub(super) fn claim(&mut self, key: TargetKey, url: &str, now: Instant) -> bool {
        self.expire(now);
        let found = self.pending.iter().position(|pending| {
            pending.context == key.context && urls_equivalent(&pending.url, url)
        });
        if let Some(index) = found
            && let Some(pending) = self.pending.remove(index)
        {
            self.claimed.insert(key, pending.opener);
            return true;
        }
        false
    }

    pub(super) fn opener_of(&self, key: &TargetKey) -> Option<&TargetRef> {
        self.claimed.get(key)
    }

    /// The popup tab itself went away.
    pub(super) fn forget(&mut self, key: &TargetKey) {
        self.claimed.remove(key);
    }

    fn expire(&mut self, now: Instant) {
        self.pending
            .retain(|pending| now.duration_since(pending.at) < PENDING_TTL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(id: i64) -> Context {
        Context {
            project_id: Some(id),
            home: false,
        }
    }

    fn key(context: Context, tab: usize) -> TargetKey {
        TargetKey { context, tab }
    }

    fn opener(id: &str) -> TargetRef {
        TargetRef {
            target_id: id.to_owned(),
            generation: 1,
        }
    }

    #[test]
    fn popup_opens_as_a_tracked_target_in_the_same_scope() {
        let now = Instant::now();
        let mut tracker = OpenerTracker::default();
        tracker.record_request(ctx(1), "https://a.test/popup", opener("t-a"), now);
        // A tab created in another project for the same URL is not the popup.
        let _ = tracker.claim(key(ctx(2), 7), "https://a.test/popup", now);
        assert_eq!(tracker.opener_of(&key(ctx(2), 7)), None);
        let _ = tracker.claim(key(ctx(1), 7), "https://a.test/popup", now);
        assert_eq!(tracker.opener_of(&key(ctx(1), 7)), Some(&opener("t-a")));
    }

    #[test]
    fn popup_records_the_opener_target() {
        let now = Instant::now();
        let mut tracker = OpenerTracker::default();
        tracker.record_request(ctx(1), "https://a.test/one", opener("t-one"), now);
        tracker.record_request(ctx(1), "https://a.test/two", opener("t-two"), now);
        let _ = tracker.claim(key(ctx(1), 9), "https://a.test/two", now);
        assert_eq!(tracker.opener_of(&key(ctx(1), 9)), Some(&opener("t-two")));
        // A request is consumed once: a second tab for the same URL has no opener.
        let _ = tracker.claim(key(ctx(1), 10), "https://a.test/two", now);
        assert_eq!(tracker.opener_of(&key(ctx(1), 10)), None);
    }

    #[test]
    fn closing_the_opener_keeps_the_popup() {
        let now = Instant::now();
        let mut tracker = OpenerTracker::default();
        tracker.record_request(ctx(1), "https://a.test/p", opener("t-a"), now);
        let _ = tracker.claim(key(ctx(1), 3), "https://a.test/p", now);
        // The opener (tab 1) closing is a `forget` of *its* key only.
        tracker.forget(&key(ctx(1), 1));
        assert_eq!(tracker.opener_of(&key(ctx(1), 3)), Some(&opener("t-a")));
        tracker.forget(&key(ctx(1), 3));
        assert_eq!(tracker.opener_of(&key(ctx(1), 3)), None);
    }

    #[test]
    fn stale_requests_are_never_claimed() {
        let now = Instant::now();
        let mut tracker = OpenerTracker::default();
        tracker.record_request(ctx(1), "https://a.test/p", opener("t-a"), now);
        tracker.claim(
            key(ctx(1), 3),
            "https://a.test/p",
            now + PENDING_TTL + Duration::from_secs(1),
        );
        assert_eq!(tracker.opener_of(&key(ctx(1), 3)), None);
    }
}
