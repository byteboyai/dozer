//! 控件发来的重绘请求(`shell.request_redraw*`)→ 主循环下次唤醒时间。
//!
//! 页签栏的淡入与提示延时靠控件自己请求下一帧;自写的主循环要照单排唤醒。

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use iced_wgpu::core::window::RedrawRequest;

/// 把一次请求并进待唤醒时间;返回 `true` 表示应立刻 `request_redraw`。
pub(crate) fn apply(pending: &mut Option<Instant>, request: RedrawRequest) -> bool {
    match request {
        RedrawRequest::NextFrame => true,
        RedrawRequest::At(at) => {
            *pending = Some(pending.map_or(at, |current| current.min(at)));
            false
        }
        RedrawRequest::Wait => false,
    }
}

/// 距待唤醒时间还有多久;已经过点的返回零,让主循环立刻唤醒重绘。
/// 重绘一帧可能比请求的间隔还久,过点的请求不能丢,否则淡入会停在半途。
pub(crate) fn wake_in(pending: Option<Instant>, now: Instant) -> Option<std::time::Duration> {
    pending.map(|at| at.saturating_duration_since(now))
}

/// 弹窗动画的帧间隔。
const FRAME: Duration = Duration::from_millis(33);

/// 独立弹窗窗口的下一帧排程。弹窗的绘制器(`bytehost` 的 `OverlayGpu` 与几个
/// 手写的)丢掉控件发来的 `redraw_request`,忙碌按钮的动画会停在一帧;这里按
/// "这一帧画到了忙碌按钮"来排下一帧。
pub(crate) struct OverlayFrames<W> {
    pending: Vec<(Weak<W>, Instant)>,
}

impl<W> Default for OverlayFrames<W> {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
        }
    }
}

impl<W> OverlayFrames<W> {
    /// 画一帧,画到了忙碌按钮就排下一帧。
    pub(crate) fn track(&mut self, window: &Arc<W>, now: Instant, draw: impl FnOnce()) {
        dozer_ui::action_button::take_animating();
        draw();
        if dozer_ui::action_button::take_animating() {
            self.request(window, now + FRAME);
        }
    }

    pub(crate) fn request(&mut self, window: &Arc<W>, at: Instant) {
        let window = Arc::downgrade(window);
        if !self.pending.iter().any(|(w, _)| w.ptr_eq(&window)) {
            self.pending.push((window, at));
        }
    }

    /// 距最早一次待画还有多久;已过点返回零。
    pub(crate) fn wake_in(&self, now: Instant) -> Option<Duration> {
        wake_in(self.pending.iter().map(|(_, at)| *at).min(), now)
    }

    /// 取走到点且还开着的窗口。
    pub(crate) fn take_due(&mut self, now: Instant) -> Vec<Arc<W>> {
        let mut due = Vec::new();
        self.pending.retain(|(window, at)| {
            let Some(window) = window.upgrade() else {
                return false;
            };
            let ready = *at <= now;
            if ready {
                due.push(window);
            }
            !ready
        });
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn an_overdue_request_still_wakes_the_loop() {
        let now = Instant::now();
        let overdue = now - Duration::from_millis(5);
        assert_eq!(wake_in(Some(overdue), now), Some(Duration::ZERO));
        assert_eq!(
            wake_in(Some(now + Duration::from_millis(16)), now),
            Some(Duration::from_millis(16))
        );
        assert_eq!(wake_in(None, now), None);
    }

    /// 弹窗的绘制器丢掉控件的下一帧请求:画到忙碌按钮的那一帧要自己排下一帧。
    #[test]
    fn a_frame_with_a_busy_button_schedules_the_next_one() {
        let window = Arc::new(1u32);
        let busy_button = || {
            let _ = dozer_ui::action_button::action_button(dozer_ui::action_button::ActionButton {
                icon: b"<svg/>",
                label: "x".into(),
                busy: true,
                on_press: Some(()),
            });
        };
        let mut frames = OverlayFrames::default();
        let now = Instant::now();

        frames.track(&window, now, || {});
        assert_eq!(frames.wake_in(now), None);

        frames.track(&window, now, busy_button);
        frames.track(&window, now, busy_button);
        assert_eq!(frames.wake_in(now), Some(FRAME));
        assert!(frames.take_due(now).is_empty());
        assert_eq!(frames.take_due(now + FRAME).len(), 1);
        assert_eq!(frames.wake_in(now), None);
    }

    #[test]
    fn a_closed_window_stops_waking_the_loop() {
        let window = Arc::new(1u32);
        let mut frames = OverlayFrames::default();
        let now = Instant::now();
        frames.request(&window, now);
        drop(window);
        assert!(frames.take_due(now).is_empty());
        assert_eq!(frames.wake_in(now), None);
    }

    #[test]
    fn requests_become_wakeups() {
        let now = Instant::now();
        let (soon, later) = (
            now + Duration::from_millis(16),
            now + Duration::from_secs(2),
        );
        let mut pending = None;
        assert!(!apply(&mut pending, RedrawRequest::At(later)));
        assert!(!apply(&mut pending, RedrawRequest::At(soon)));
        assert_eq!(pending, Some(soon));
        assert!(!apply(&mut pending, RedrawRequest::Wait));
        assert_eq!(pending, Some(soon));
        assert!(apply(&mut pending, RedrawRequest::NextFrame));
    }
}
