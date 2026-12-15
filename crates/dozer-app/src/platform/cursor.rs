//! 窗口光标位置跟踪,主窗口与各独立子窗口共用。
//!
//! iced 控件的悬停态只认传给 `UserInterface::update` 的 `mouse::Cursor`。鼠标
//! 离开窗口后若还停在最后一个位置,`MouseArea` 永远发不出 `on_exit`,页签、
//! 按钮的高亮就一直卡着(上游 `iced_winit` 在 `CursorLeft` 时同样置空)。

use iced_wgpu::core::mouse;
use iced_winit::conversion;
use iced_winit::winit::event::WindowEvent;

/// 按窗口事件更新光标;与光标无关的事件不动它。
pub(crate) fn track_cursor(cursor: &mut mouse::Cursor, event: &WindowEvent, scale_factor: f32) {
    match event {
        WindowEvent::CursorMoved { position, .. } => {
            *cursor =
                mouse::Cursor::Available(conversion::cursor_position(*position, scale_factor));
        }
        WindowEvent::CursorLeft { .. } => *cursor = mouse::Cursor::Unavailable,
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced_wgpu::core::Point;
    use iced_winit::winit::dpi::PhysicalPosition;
    use iced_winit::winit::event::DeviceId;

    fn moved(x: f64, y: f64) -> WindowEvent {
        WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position: PhysicalPosition::new(x, y),
        }
    }

    #[test]
    fn leaving_the_window_clears_the_cursor() {
        let mut cursor = mouse::Cursor::Unavailable;
        track_cursor(&mut cursor, &moved(40.0, 20.0), 2.0);
        assert_eq!(cursor, mouse::Cursor::Available(Point::new(20.0, 10.0)));

        track_cursor(
            &mut cursor,
            &WindowEvent::CursorLeft {
                device_id: DeviceId::dummy(),
            },
            2.0,
        );
        assert_eq!(cursor, mouse::Cursor::Unavailable);

        // 回到窗口后第一次移动即恢复。
        track_cursor(&mut cursor, &moved(2.0, 4.0), 2.0);
        assert_eq!(cursor, mouse::Cursor::Available(Point::new(1.0, 2.0)));
    }
}
