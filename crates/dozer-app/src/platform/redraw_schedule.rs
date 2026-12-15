//! 控件发来的重绘请求(`shell.request_redraw*`)→ 主循环下次唤醒时间。
//!
//! 页签栏的淡入与提示延时靠控件自己请求下一帧;自写的主循环要照单排唤醒。

use std::time::Instant;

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
