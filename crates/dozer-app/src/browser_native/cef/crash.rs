//! Targets whose renderer process died.
//!
//! A dead renderer never answers a DevTools call, so without this every operation sent to
//! the tab would sit until its own deadline (measured 2026-12-06: an in-flight `wait` ran its
//! whole 40 s, an `observe` right after the crash expired). The tracker lets the backend
//! refuse new work at once and end in-flight work as `target_unavailable`; a new document
//! (the person or agent navigated/reloaded) makes the tab usable again.

use std::collections::HashSet;
use std::hash::Hash;

#[derive(Debug)]
pub(super) struct CrashTracker<K: Hash + Eq + Copy> {
    crashed: HashSet<K>,
}

impl<K: Hash + Eq + Copy> Default for CrashTracker<K> {
    fn default() -> Self {
        Self {
            crashed: HashSet::new(),
        }
    }
}

impl<K: Hash + Eq + Copy> CrashTracker<K> {
    /// The renderer of `key` died. Returns whether this is news (not a repeated event).
    pub(super) fn mark(&mut self, key: K) -> bool {
        self.crashed.insert(key)
    }

    pub(super) fn is_crashed(&self, key: &K) -> bool {
        self.crashed.contains(key)
    }

    /// A new document committed (or the target went away): the tab is usable again.
    pub(super) fn clear(&mut self, key: &K) {
        self.crashed.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crashed_target_is_refused_until_a_new_document_commits() {
        let mut tracker = CrashTracker::<u32>::default();
        assert!(!tracker.is_crashed(&1));
        assert!(tracker.mark(1), "first crash event is news");
        assert!(tracker.is_crashed(&1));
        assert!(!tracker.is_crashed(&2), "other tabs are unaffected");
        assert!(!tracker.mark(1), "a repeated event is not news");
        tracker.clear(&1);
        assert!(!tracker.is_crashed(&1));
    }
}
