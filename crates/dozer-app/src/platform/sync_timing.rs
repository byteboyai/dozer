//! `sync_previews` 的耗时统计:每个窗口事件(鼠标移动也算)之后都会跑一次,
//! 所以逐次打日志会刷屏、单次数字也没意义。这里只累计次数/总耗时/最大耗时,
//! 每 `REPORT_EVERY` 次汇总成一条 debug 日志。
//!
//! 看法:`RUST_LOG=info,dozer::module::platform=debug cargo run -p dozer-app --bin dozer`,
//! 在有预览 webview 的项目里晃动鼠标,读 `sync_previews 耗时` 那几条。

use std::cell::RefCell;
use std::time::{Duration, Instant};

dozer_core::scope!(LOG, module, "platform");

/// 每累计这么多次调用输出一条汇总。
const REPORT_EVERY: u64 = 500;

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Summary {
    pub(crate) calls: u64,
    pub(crate) avg_us: u64,
    pub(crate) max_us: u64,
}

#[derive(Debug, Default)]
pub(crate) struct Window {
    calls: u64,
    total: Duration,
    max: Duration,
}

impl Window {
    /// 记一次调用;攒满 `every` 次时返回汇总并清零。
    pub(crate) fn record(&mut self, elapsed: Duration, every: u64) -> Option<Summary> {
        self.calls += 1;
        self.total += elapsed;
        self.max = self.max.max(elapsed);
        if self.calls < every {
            return None;
        }
        let summary = Summary {
            calls: self.calls,
            avg_us: (self.total.as_micros() / u128::from(self.calls)) as u64,
            max_us: self.max.as_micros() as u64,
        };
        *self = Window::default();
        Some(summary)
    }
}

thread_local! {
    static WINDOW: RefCell<Window> = RefCell::new(Window::default());
}

/// 作用域守卫:构造时起表,析构时记一次。
pub(crate) struct SyncTimer {
    start: Instant,
}

impl SyncTimer {
    pub(crate) fn start() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl Drop for SyncTimer {
    fn drop(&mut self) {
        let elapsed = self.start.elapsed();
        let summary = WINDOW.with(|w| w.borrow_mut().record(elapsed, REPORT_EVERY));
        if let Some(s) = summary {
            dozer_core::log_debug!(
                LOG,
                calls = s.calls,
                avg_us = s.avg_us,
                max_us = s.max_us,
                "sync_previews 耗时"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_only_when_the_window_fills_and_then_resets() {
        let mut w = Window::default();
        assert_eq!(w.record(Duration::from_micros(10), 3), None);
        assert_eq!(w.record(Duration::from_micros(30), 3), None);
        let s = w
            .record(Duration::from_micros(80), 3)
            .expect("third call reports");
        assert_eq!(
            s,
            Summary {
                calls: 3,
                avg_us: 40,
                max_us: 80
            }
        );
        // 清零后重新计数。
        assert_eq!(w.record(Duration::from_micros(5), 3), None);
    }
}
