//! 本次运行期间的通知记录(底栏消息图标打开的列表)。设计见
//! `docs/superpowers/specs/2026-12-29-notification-center-design.md`。

use std::collections::{HashSet, VecDeque};

use iced_widget::core::{Alignment, Border, Element, Length, text::Shaping, text::Wrapping};
use iced_widget::{Space, button, column, container, row, scrollable, text};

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
    /// 列表显示的内容每变一次加一,弹窗据此决定要不要重画。
    revision: u64,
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
        self.revision += 1;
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

    pub fn revision(&self) -> u64 {
        self.revision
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
        self.revision += 1;
        self.open = true;
        self.fresh.clear();
        for e in &mut self.entries {
            if std::mem::take(&mut e.unread) {
                self.fresh.insert(e.id);
            }
        }
    }

    pub fn close(&mut self) {
        self.revision += 1;
        self.open = false;
        self.fresh.clear();
    }

    pub fn clear(&mut self) {
        self.revision += 1;
        self.entries.clear();
        self.fresh.clear();
    }

    /// 该条目要不要画未读圆点(本次打开时原为未读)。
    pub fn shows_dot(&self, id: u64) -> bool {
        self.fresh.contains(&id)
    }
}

/// 底栏图标与弹窗发出的消息。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    Toggle,
    Close,
    Clear,
}

pub fn update(state: &mut History, msg: Message) {
    match msg {
        Message::Toggle if state.is_open() => state.close(),
        Message::Toggle => state.open(),
        Message::Close => state.close(),
        Message::Clear => state.clear(),
    }
}

/// 图标上的未读数;没有未读返回 `None`。
pub fn badge_text(unread: usize) -> Option<String> {
    match unread {
        0 => None,
        1..=99 => Some(unread.to_string()),
        _ => Some("99+".to_string()),
    }
}

/// 两个参数都是**已换算成本地时间**的秒。当天只给 `HH:MM`,否则带上 `MM-DD`。
pub fn format_stamp(local_secs: i64, local_now: i64) -> String {
    let day = local_secs.div_euclid(86_400);
    let secs = local_secs.rem_euclid(86_400);
    let time = format!("{:02}:{:02}", secs / 3600, secs % 3600 / 60);
    if day == local_now.div_euclid(86_400) {
        return time;
    }
    let (month, dom) = month_day(day);
    format!("{month:02}-{dom:02} {time}")
}

/// 1970-01-01 起的天数 → (月, 日)。公历换算(Howard Hinnant 的 civil_from_days)。
fn month_day(days: i64) -> (i64, i64) {
    let z = days + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (month, day)
}

/// 来源显示名:面板来源用 `panel.<name>`,其余归"系统"。
pub fn source_label(source: Scope, locale: &str) -> String {
    if source.kind == "panel" {
        crate::i18n::host_text(&format!("panel.{}", source.name), source.name, locale)
    } else {
        crate::i18n::host_text("notifications.system", "System", locale)
    }
}

type Card<'a> = Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>;

/// 弹窗卡片。高度随内容,超高时列表滚动(上限由弹窗宿主给)。
pub fn popover_card<'a>(history: &'a History, locale: &str, now_unix_secs: i64) -> Card<'a> {
    use dozer_panel_host::local_time::to_local_secs;
    let colors = byteui::theme::color::current();
    let font = byteui::theme::font::caption_sm;
    let label = |s: String, color| text(s).size(font()).color(color).shaping(Shaping::Advanced);

    let clear = button(label(
        crate::i18n::host_text("notifications.clear", "Clear", locale),
        colors.cyan,
    ))
    .padding(0)
    .style(button::text)
    .on_press(Message::Clear);
    let header = row![
        text(crate::i18n::host_text(
            "notifications.title",
            "Notifications",
            locale
        ))
        .size(byteui::theme::font::body())
        .color(colors.cream)
        .shaping(Shaping::Advanced),
        Space::new().width(Length::Fill),
        clear,
    ]
    .align_y(Alignment::Center);

    let local_now = to_local_secs(now_unix_secs);
    let mut list = column![].spacing(10).width(Length::Fill);
    for e in history.newest_first() {
        let accent = match e.level {
            Level::Info => colors.cyan,
            Level::Success => colors.green,
            Level::Warning => colors.gold,
            Level::Error => colors.red,
        };
        let mut meta = row![
            label("●".to_string(), accent),
            label(
                format_stamp(to_local_secs(e.at_unix_secs), local_now),
                colors.dim
            ),
            label(source_label(e.source, locale), colors.dim),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        if history.shows_dot(e.id) {
            meta = meta.push(Space::new().width(Length::Fill));
            meta = meta.push(label("●".to_string(), colors.gold));
        }
        let body = label(crate::i18n::host_render(&e.text, locale), colors.cream)
            .width(Length::Fill)
            .wrapping(Wrapping::WordOrGlyph);
        list = list.push(column![meta, body].spacing(2).width(Length::Fill));
    }
    let content: Card<'a> = if history.newest_first().next().is_none() {
        label(
            crate::i18n::host_text("notifications.empty", "No notifications", locale),
            colors.dim,
        )
        .into()
    } else {
        // 右侧留白给滚动条,不盖住文字。
        scrollable(container(list).padding(iced_widget::core::Padding {
            right: 12.0,
            ..Default::default()
        }))
        .into()
    };

    let panel = colors.panel;
    let edge = colors.dim;
    container(column![header, content].spacing(10))
        .padding(12)
        .width(Length::Fill)
        .style(move |_t: &iced_widget::Theme| container::Style {
            background: Some(panel.into()),
            border: Border {
                color: edge,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        })
        .into()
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

    dozer_core::scope!(SHELL, module, "shell");

    #[test]
    fn revision_moves_only_when_the_shown_list_changes() {
        let mut h = History::default();
        let mut last = h.revision();
        let mut moved = |h: &History| std::mem::replace(&mut last, h.revision()) != h.revision();
        rec(&mut h, A, "x", None, 1);
        assert!(moved(&h), "new entry");
        rec(&mut h, A, "x", None, 2);
        assert!(moved(&h), "merged entry gets a new time");
        rec(&mut h, A, "  ", None, 3);
        assert!(!moved(&h), "blank text is not recorded");
        h.open();
        assert!(moved(&h));
        let _ = h.newest_first().count();
        assert!(!moved(&h), "reading changes nothing");
        h.close();
        assert!(moved(&h));
        h.clear();
        assert!(moved(&h));
    }

    #[test]
    fn badge_shows_count_and_caps_at_99() {
        assert_eq!(badge_text(0), None);
        assert_eq!(badge_text(7).as_deref(), Some("7"));
        assert_eq!(badge_text(100).as_deref(), Some("99+"));
    }

    #[test]
    fn stamp_adds_date_only_for_other_days() {
        assert_eq!(format_stamp(86_400 + 3_660, 86_400 + 7_200), "01:01");
        assert_eq!(format_stamp(3_660, 86_400 + 7_200), "01-01 01:01");
    }

    #[test]
    fn source_label_names_panels_and_groups_the_rest() {
        assert_eq!(source_label(A, "en"), "Files");
        assert_eq!(source_label(SHELL, "en"), "System");
        assert_eq!(source_label(SHELL, "zh-CN"), "系统");
    }

    #[test]
    fn toggle_opens_and_closes_and_clear_keeps_it_open() {
        let mut h = History::default();
        rec(&mut h, A, "x", None, 1);
        update(&mut h, Message::Toggle);
        assert!(h.is_open());
        update(&mut h, Message::Clear);
        assert!(h.is_open());
        assert_eq!(h.newest_first().count(), 0);
        update(&mut h, Message::Toggle);
        assert!(!h.is_open());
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
