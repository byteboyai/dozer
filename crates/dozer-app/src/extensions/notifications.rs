//! 本次运行期间的通知记录(底栏消息图标打开的列表)。设计见
//! `docs/superpowers/specs/2026-12-29-notification-center-design.md`。

use std::collections::{HashSet, VecDeque};

use dozer_core::log::Scope;
use dozer_model::LocalizedText;

use crate::extensions::toast::{self, Level};

/// 记录上限,超出丢最旧的。
pub const MAX_ENTRIES: usize = 200;

#[derive(Debug, Clone)]
pub struct Entry {
    pub id: u64,
    pub at_unix_secs: i64,
    pub level: Level,
    pub source: Scope,
    /// 原文(不折叠空白),渲染时按当前语言解析。
    pub text: LocalizedText,
    pub key: Option<String>,
    pub unread: bool,
}

#[derive(Debug, Default)]
pub struct History {
    /// 旧 → 新。
    entries: VecDeque<Entry>,
    next_id: u64,
    open: bool,
    /// 本次打开列表那一刻原为未读的条目。
    fresh: HashSet<u64>,
}

impl History {
    /// 记一条。与**最近一条**相同则只更新它(有 key 比 key;都无 key 比来源、级别、文本)。
    pub fn record(
        &mut self,
        source: Scope,
        level: Level,
        text: &LocalizedText,
        key: Option<&str>,
        at_unix_secs: i64,
    ) {
        let stable = toast::normalize(&toast::stable_value(text));
        if stable.is_empty() {
            return;
        }
        let unread = !self.open;
        if let Some(last) = self.entries.back_mut() {
            let same = match (key, last.key.as_deref()) {
                (Some(k), Some(lk)) => k == lk,
                (None, None) => {
                    last.source == source
                        && last.level == level
                        && toast::normalize(&toast::stable_value(&last.text)) == stable
                }
                _ => false,
            };
            if same {
                last.at_unix_secs = at_unix_secs;
                last.level = level;
                last.source = source;
                last.text = text.clone();
                last.unread = unread;
                return;
            }
        }
        self.entries.push_back(Entry {
            id: self.next_id,
            at_unix_secs,
            level,
            source,
            text: text.clone(),
            key: key.map(str::to_string),
            unread,
        });
        self.next_id += 1;
        if self.entries.len() > MAX_ENTRIES {
            self.entries.pop_front();
        }
    }

    pub fn newest_first(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().rev()
    }

    pub fn unread_count(&self) -> usize {
        self.entries.iter().filter(|e| e.unread).count()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        self.open = true;
        self.fresh.clear();
        for e in &mut self.entries {
            if std::mem::take(&mut e.unread) {
                self.fresh.insert(e.id);
            }
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.fresh.clear();
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.fresh.clear();
    }

    /// 该条目要不要画未读圆点(本次打开时原为未读)。
    pub fn shows_dot(&self, id: u64) -> bool {
        self.fresh.contains(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::toast::literal;

    dozer_core::scope!(A, panel, "files");
    dozer_core::scope!(B, panel, "ssh");

    fn rec(h: &mut History, source: Scope, text: &str, key: Option<&str>, at: i64) {
        h.record(source, Level::Error, &literal(text), key, at);
    }

    fn texts(h: &History) -> Vec<String> {
        h.newest_first().map(|e| e.text.fallback.clone()).collect()
    }

    #[test]
    fn blank_text_is_not_recorded() {
        let mut h = History::default();
        rec(&mut h, A, "  \n ", None, 1);
        assert_eq!(h.newest_first().count(), 0);
    }

    #[test]
    fn newest_comes_first_and_counts_unread() {
        let mut h = History::default();
        rec(&mut h, A, "a", None, 1);
        rec(&mut h, A, "b", None, 2);
        assert_eq!(texts(&h), ["b", "a"]);
        assert_eq!(h.unread_count(), 2);
    }

    #[test]
    fn adjacent_repeat_merges_and_updates_time() {
        let mut h = History::default();
        rec(&mut h, A, "x", None, 10);
        rec(&mut h, A, "x", None, 20);
        assert_eq!(h.newest_first().count(), 1);
        assert_eq!(h.newest_first().next().unwrap().at_unix_secs, 20);
    }

    #[test]
    fn same_text_from_another_source_does_not_merge() {
        let mut h = History::default();
        rec(&mut h, A, "x", None, 1);
        rec(&mut h, B, "x", None, 2);
        assert_eq!(h.newest_first().count(), 2);
    }

    #[test]
    fn same_key_merges_with_new_text() {
        let mut h = History::default();
        rec(&mut h, A, "a", Some("k"), 1);
        rec(&mut h, A, "b", Some("k"), 2);
        assert_eq!(texts(&h), ["b"]);
    }

    #[test]
    fn non_adjacent_repeat_is_kept() {
        let mut h = History::default();
        for t in ["x", "y", "x"] {
            rec(&mut h, A, t, None, 1);
        }
        assert_eq!(h.newest_first().count(), 3);
    }

    #[test]
    fn history_is_capped_and_drops_oldest() {
        let mut h = History::default();
        for i in 1..=201 {
            rec(&mut h, A, if i % 2 == 1 { "x" } else { "y" }, None, i);
        }
        assert_eq!(h.newest_first().count(), MAX_ENTRIES);
        assert_eq!(h.newest_first().last().unwrap().at_unix_secs, 2);
    }

    #[test]
    fn opening_reads_all_but_keeps_dots() {
        let mut h = History::default();
        rec(&mut h, A, "x", None, 1);
        let id = h.newest_first().next().unwrap().id;
        h.open();
        assert_eq!(h.unread_count(), 0);
        assert!(h.shows_dot(id));
        h.close();
        assert!(!h.shows_dot(id));
    }

    #[test]
    fn arrivals_while_open_are_read() {
        let mut h = History::default();
        h.open();
        rec(&mut h, A, "x", None, 1);
        assert_eq!(h.unread_count(), 0);
        assert!(!h.shows_dot(h.newest_first().next().unwrap().id));
    }

    #[test]
    fn merge_while_open_stays_read() {
        let mut h = History::default();
        rec(&mut h, A, "x", None, 1);
        h.open();
        rec(&mut h, A, "x", None, 2);
        assert_eq!(h.unread_count(), 0);
    }

    #[test]
    fn cleared_message_comes_back_unread() {
        let mut h = History::default();
        rec(&mut h, A, "x", None, 1);
        h.clear();
        rec(&mut h, A, "x", None, 2);
        assert_eq!(h.newest_first().count(), 1);
        assert_eq!(h.unread_count(), 1);
    }

    #[test]
    fn every_toast_path_goes_through_emit_toast() {
        let update = include_str!("../app/update.rs");
        assert!(!update.contains("toast::update("));
        assert!(!update.contains("toast::log_toast("));
        let app = include_str!("../app/app.rs");
        assert_eq!(app.matches(".record(scope, level, text,").count(), 1);
    }
}
