//! agent 操作网页期间挡住用户输入的纯逻辑。锁住的页面由 CEF 适配器记着,
//! 输入在 AppKit 事件监视器里丢弃;agent 的操作走 CDP,不经过那里。

// 只有 CEF 构建会用到;逻辑本身两种构建都测。
#![cfg_attr(not(feature = "cef-browser"), allow(dead_code))]

use std::time::{Duration, Instant};

/// 会话一直显示"运行中"时,距上次写操作最多锁这么久。
const RUNNING_LIMIT: Duration = Duration::from_secs(120);

/// 不知道 agent 这一轮有没有结束时,这么久没有新的写操作就解锁。
pub(crate) const LOCK_IDLE: Duration = Duration::from_secs(30);

/// 发起写操作的会话此刻在做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Turn {
    Running,
    /// 这一轮回复结束了,或在等用户输入,或会话没了。
    Over,
    /// 没有会话号,或该 agent 不上报状态。
    Unknown,
}

/// 一个页面上的锁。解锁 = 从表里删掉。
#[derive(Debug, Clone)]
pub(crate) struct ControlLock {
    session: Option<String>,
    last_write: Instant,
}

impl ControlLock {
    /// 每次写操作都换一个新的,发起方和计时一起更新。
    pub(crate) fn new(session: Option<&str>, now: Instant) -> Self {
        Self {
            session: session.map(str::to_string),
            last_write: now,
        }
    }

    pub(crate) fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }

    pub(crate) fn locked(&self, now: Instant, turn: Turn) -> bool {
        match turn {
            // 被打断的 agent 发不出结束信号,所以也有上限;下一次写操作会重新锁上。
            Turn::Running => now.saturating_duration_since(self.last_write) < RUNNING_LIMIT,
            Turn::Over => false,
            Turn::Unknown => now.saturating_duration_since(self.last_write) < LOCK_IDLE,
        }
    }
}

/// 锁住的页面上,这个事件要不要丢掉。`chars`/`command` 只对按键有意义。
pub(crate) fn swallow(key_down: bool, chars: &str, command: bool) -> bool {
    // ⌘Q / ⌘W / ⌘H / ⌘M 永远放行:锁不能把人关在应用里。
    !(key_down
        && command
        && ["q", "w", "h", "m"]
            .iter()
            .any(|chord| chars.eq_ignore_ascii_case(chord)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_turn_holds_the_lock_but_not_forever() {
        // An interrupted agent sends no end-of-turn event.
        let t0 = Instant::now();
        let lock = ControlLock::new(Some("s"), t0);
        assert_eq!(lock.session(), Some("s"));
        assert!(lock.locked(t0, Turn::Running));
        assert!(lock.locked(t0 + Duration::from_secs(119), Turn::Running));
        assert!(!lock.locked(t0 + Duration::from_secs(120), Turn::Running));
        assert!(!lock.locked(t0, Turn::Over));
    }

    #[test]
    fn without_a_turn_signal_the_lock_lapses_after_30s_of_no_writes() {
        let t0 = Instant::now();
        let mut lock = ControlLock::new(None, t0);
        assert!(lock.locked(t0 + Duration::from_secs(29), Turn::Unknown));
        assert!(!lock.locked(t0 + Duration::from_secs(30), Turn::Unknown));
        lock = ControlLock::new(None, t0 + Duration::from_secs(20));
        assert!(lock.locked(t0 + Duration::from_secs(40), Turn::Unknown));
    }

    #[test]
    fn everything_is_swallowed_but_the_chords_that_leave_the_app() {
        assert!(swallow(false, "", false), "mouse and scroll");
        assert!(swallow(true, "a", false));
        assert!(swallow(true, "v", true), "paste would write into the page");
        for chord in ["q", "w", "h", "m"] {
            assert!(!swallow(true, chord, true), "{chord}");
            assert!(swallow(true, chord, false), "{chord} without command");
        }
    }
}
