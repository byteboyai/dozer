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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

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
