//! 底栏通知列表的独立原生窗口宿主。设计见
//! `docs/superpowers/specs/2026-12-29-notification-center-design.md`。

//!
//! 与其它弹窗不同:没有半透明遮罩,点列表以外的地方就关闭(外层透明
//! `mouse_area`)。底栏图标也在外层之下,所以"再点一次图标"同样关掉它。

use std::sync::Arc;

use iced_wgpu::wgpu;
use iced_widget::{container, mouse_area, opaque};
use iced_winit::core::{Length, Padding, mouse};
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::ModifiersState;
use winit::window::Window;

use crate::app::{App, Message};
use crate::extensions::notifications;
use crate::platform::overlay_gpu::OverlayGpu;
use crate::platform::overlay_host::{OverlayElement, OverlayHost, OverlayParts};
use crate::platform::overlay_window::{bounded_list, open_overlay, popup_list_width};

pub(crate) use crate::platform::overlay_host::{SyncAction, sync_action};

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 卡片贴右下角:让开右侧图标栏与底栏;尺寸按 `popup_size` 的统一规则。
fn anchored<'a>(app: &'a App, window: &Window) -> OverlayElement<'a> {
    let now = unix_now();
    let card = notifications::popover_card(&app.notifications, app.locale.active_locale(), now)
        .map(Message::Notifications);
    let boxed = container(bounded_list(card)).width(Length::Fixed(popup_list_width(window)));
    mouse_area(
        container(opaque(boxed))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_right(Length::Fill)
            .align_bottom(Length::Fill)
            .padding(Padding {
                top: 0.0,
                right: byteui::theme::geometry::icon_rail_width() + 8.0,
                bottom: byteui::theme::geometry::footbar_height() + 4.0,
                left: 0.0,
            }),
    )
    .on_press(Message::Notifications(notifications::Message::Close))
    .into()
}

/// 决定要不要重画的输入。鼠标、滚动、按键不在此列:它们经 `overlay_input`
/// 派发时自己请求重绘。
#[derive(PartialEq)]
struct PaintStamp {
    revision: u64,
    locale: String,
    /// 本地日期:跨天后时间戳要补上月日。
    local_day: i64,
    size: PhysicalSize<u32>,
}

pub(crate) struct NotificationOverlay {
    window: Arc<Window>,
    gpu: OverlayGpu,
    cursor: mouse::Cursor,
    modifiers: ModifiersState,
    drawn: Option<PaintStamp>,
}

impl OverlayHost for NotificationOverlay {
    fn overlay_window(&self) -> &Window {
        &self.window
    }

    fn overlay_parts(&mut self) -> OverlayParts<'_> {
        OverlayParts {
            window: &self.window,
            gpu: &mut self.gpu,
            cursor: &mut self.cursor,
            modifiers: &mut self.modifiers,
        }
    }
}

impl NotificationOverlay {
    /// 别的弹窗要打开时,`close_other_overlays` 摘窗前用它同步关掉状态。
    pub(crate) fn cancel_message(&self) -> Message {
        Message::Notifications(notifications::Message::Close)
    }

    pub(crate) fn window_arc(&self) -> Arc<Window> {
        self.window.clone()
    }

    pub(crate) fn open(
        main_window: &Arc<Window>,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        instance: &wgpu::Instance,
        el: &ActiveEventLoop,
    ) -> NotificationOverlay {
        let (window, gpu) = open_overlay(
            main_window,
            adapter,
            device,
            queue,
            instance,
            "notifications",
            el,
        );
        NotificationOverlay {
            window,
            gpu,
            cursor: mouse::Cursor::Unavailable,
            modifiers: ModifiersState::default(),
            drawn: None,
        }
    }

    /// 只在画面内容变了时请求重绘(含刚打开的第一帧)。
    pub(crate) fn redraw_if_changed(&mut self, app: &App) {
        let stamp = PaintStamp {
            revision: app.notifications.revision(),
            locale: app.locale.active_locale().to_string(),
            local_day: dozer_panel_host::local_time::to_local_secs(unix_now()).div_euclid(86_400),
            size: self.window.inner_size(),
        };
        if self.drawn.as_ref() != Some(&stamp) {
            self.drawn = Some(stamp);
            self.window.request_redraw();
        }
    }

    pub(crate) fn redraw(&mut self, app: &mut App) {
        let element = anchored(app, &self.window);
        self.gpu.redraw(&self.window, self.cursor, element);
    }

    pub(crate) fn handle_input(&mut self, app: &mut App, event: &WindowEvent) -> Vec<Message> {
        let window = self.window.clone();
        self.overlay_input(
            event,
            Some(Message::Notifications(notifications::Message::Close)),
            || Some(anchored(app, &window)),
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_open_list_is_repainted_only_when_it_changes() {
        let src = include_str!("window_events.rs");
        let start = src.find("fn sync_notification_overlay").unwrap();
        let body = &src[start..];
        let body = &body[..body.find("fn sync_project_scaffold_overlay").unwrap()];
        assert!(body.contains("redraw_if_changed("));
        // 重绘事件处理完会再同步一次,这里无条件请求重绘就成了按刷新率空转。
        assert!(!body.contains("request_redraw"));
    }

    #[test]
    fn card_size_comes_from_the_shared_popup_rules() {
        let src = include_str!("notification_overlay.rs");
        let production = src.split("#[cfg(test)]").next().unwrap();
        assert!(production.contains("popup_list_width(window)"));
        assert!(production.contains("bounded_list(card)"));
        assert!(!production.contains("0.75"));
    }

    #[test]
    fn notification_overlay_is_wired_like_every_other_popup() {
        let src = include_str!("window_events.rs");
        for needle in [
            "OverlayKind::Notifications",
            "fn sync_notification_overlay",
            "|| notification_overlay.is_some()",
            "*notification_overlay = None",
            "|| app.notifications.is_open()",
        ] {
            assert!(src.contains(needle), "{needle}");
        }
        assert_eq!(
            src.matches("self.sync_notification_overlay(event_loop);")
                .count(),
            3
        );
    }
}
