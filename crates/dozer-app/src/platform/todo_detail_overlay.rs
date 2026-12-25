//! Todo 任务详情弹窗的独立原生窗口宿主。设计见
//! `docs/superpowers/specs/2026-09-23-standard-dialog-overlay-design.md`。
//! 简单失焦即关闭 + IME + 原生右键粘贴菜单——结构同 `settings_overlay.rs`,
//! 无需 `suppress_next_blur`。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use iced_wgpu::wgpu;
use iced_winit::core::mouse;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::ModifiersState;
use winit::window::{Window, WindowId};
use wry::WebViewBuilderExtDarwin;

use crate::app::{App, Message};
use crate::extensions::todo;
use crate::platform::overlay_gpu::OverlayGpu;
use crate::platform::overlay_window::{
    backdrop_card, open_overlay, popup_card_size, reposition_overlay,
};
use bytehost_desktop::{FocusTracker, centered_card_offset};

dozer_core::scope!(LOG, module, "platform");

/// 详情正文页(渲染后的 Markdown + CodeMirror 编辑器),`build.mjs` 打成的单文件 HTML。
const DETAIL_HTML: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../dozer-panel-todo/assets/todo-detail/index.html"
));

/// 弹窗里要显示的任务状态:和卡片同一套派生(进行中取决于派发的会话是否还活着)。
fn detail_state(ws: &crate::workspace::Workspace) -> todo::TodoState {
    let Some(item) = ws
        .todo
        .detail_open_idx()
        .and_then(|i| ws.todo.items().get(i))
    else {
        return todo::TodoState::Pending;
    };
    let alive = item.dispatch_session_id.as_deref().is_some_and(|sid| {
        ws.tabs
            .iter()
            .chain(ws.ssh_tabs.iter())
            .any(|t| t.alive && t.info.id == sid)
    });
    todo::todo_display_state(item, alive)
}

fn card_logical_size(window: &Window) -> LogicalSize<f32> {
    popup_card_size(window, 480.0)
}

/// 开关决策拆成纯函数,便于单测(同 `settings_overlay::sync_action`)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncAction {
    Open,
    Close,
    Noop,
}

pub(crate) fn sync_action(open: bool, overlay_present: bool) -> SyncAction {
    match (open, overlay_present) {
        (true, false) => SyncAction::Open,
        (false, true) => SyncAction::Close,
        (true, true) | (false, false) => SyncAction::Noop,
    }
}

pub(crate) struct TodoDetailOverlay {
    window: Arc<Window>,
    gpu: OverlayGpu,
    focus: FocusTracker,
    cursor: mouse::Cursor,
    modifiers: ModifiersState,
    proxy: winit::event_loop::EventLoopProxy<Message>,
    /// 正文 webview(渲染 Markdown / 编辑器)。`None` = 还没建出来或建失败。
    web: Option<wry::WebView>,
    /// 页面脚本跑起来并发回 `ready` 之后才推状态。
    web_ready: Arc<AtomicBool>,
    /// 页面想要的鼠标光标码(见 `window_events::web_cursor_code`)。
    web_cursor: Arc<AtomicU8>,
    /// 最近一次推给页面的状态 JSON,没变就不重推。
    web_pushed: Option<String>,
    /// 最近一次下发的矩形(弹窗客户区逻辑坐标)与可见性。
    web_rect: Option<(f32, f32, f32, f32)>,
    web_visible: bool,
    /// 日历:独立小原生窗口承载的主题化日历(不缩 webview、天然盖在网页之上)。
    calendar: Option<crate::platform::native_date_picker::NativeDatePicker>,
    /// 本次按下鼠标是否已经把日历收起:按钮在松开时才发消息,若正好点在日期
    /// 按钮上,不记这一笔就会刚收起又打开。
    calendar_closed_by_press: bool,
    /// 共享的 wgpu 句柄(日历小窗口自建渲染管线时按需克隆)。
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    instance: wgpu::Instance,
}

impl TodoDetailOverlay {
    pub(crate) fn window_id(&self) -> WindowId {
        self.window.id()
    }

    pub(crate) fn request_redraw(&self) {
        self.window.request_redraw();
    }

    /// `close_other_overlays` 摘掉这扇窗口前要用它发一条关闭消息,道理同
    /// `DatabaseSourceOverlay::cancel_message`。
    pub(crate) fn cancel_message(&self) -> Message {
        Message::Todo(todo::Message::DetailClose)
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
        proxy: winit::event_loop::EventLoopProxy<Message>,
    ) -> TodoDetailOverlay {
        let (window, gpu) = open_overlay(
            main_window,
            adapter,
            device,
            queue,
            instance,
            "todo-detail",
            el,
        );
        window.set_ime_allowed(true);
        TodoDetailOverlay {
            window,
            gpu,
            focus: FocusTracker::default(),
            cursor: mouse::Cursor::Unavailable,
            modifiers: ModifiersState::default(),
            proxy,
            web: None,
            web_ready: Arc::new(AtomicBool::new(false)),
            web_cursor: Arc::new(AtomicU8::new(0)),
            web_pushed: None,
            web_rect: None,
            web_visible: true,
            calendar: None,
            calendar_closed_by_press: false,
            adapter: adapter.clone(),
            device: device.clone(),
            queue: queue.clone(),
            instance: instance.clone(),
        }
    }

    fn close_calendar(&mut self, refocus_detail: bool) {
        if self.calendar.take().is_some() && refocus_detail {
            self.window.focus_window();
        }
    }

    pub(crate) fn calendar_is_open(&self) -> bool {
        self.calendar.is_some()
    }

    pub(crate) fn calendar_window_id(&self) -> Option<WindowId> {
        self.calendar.as_ref().map(|c| c.window_id())
    }

    /// 点日期按钮:开/关独立窗口的主题化日历。日历浮在正文上方,正文矩形不变。
    fn toggle_date_picker(&mut self, app: &App, el: &ActiveEventLoop) {
        if self.calendar.is_some() {
            self.close_calendar(true);
            return;
        }
        let Some(ws) = app.active_workspace() else {
            return;
        };
        let Some(item) = ws
            .todo
            .detail_open_idx()
            .and_then(|i| ws.todo.items().get(i))
        else {
            return;
        };
        let window_logical: LogicalSize<f32> = self
            .window
            .inner_size()
            .to_logical(self.window.scale_factor());
        let card = card_logical_size(&self.window);
        let offset = centered_card_offset(window_logical, card);
        let (cal_w, cal_h) = crate::platform::native_date_picker::CALENDAR_LOGICAL_SIZE;
        // 贴在卡片右上日期按钮下方:靠卡片右缘、顶部行下。
        let x = offset.x + card.width - crate::extensions::todo::detail_web::CARD_PAD - cal_w;
        let y = (offset.y
            + crate::extensions::todo::detail_web::CARD_PAD
            + crate::extensions::todo::detail_web::chrome_row_h()
            + crate::extensions::todo::detail_web::CARD_GAP)
            .min((window_logical.height - cal_h).max(0.0));
        let anchor = (x.max(0.0), y.max(0.0));
        let locale = app.locale.active_locale().to_owned();
        self.calendar = crate::platform::native_date_picker::NativeDatePicker::show(
            crate::platform::native_date_picker::CalendarOpen {
                parent: &self.window,
                adapter: &self.adapter,
                device: &self.device,
                queue: &self.queue,
                instance: &self.instance,
                el,
                anchor,
                selected: item.plan_date.as_deref(),
                locale: &locale,
                today: todo::today_ymd(),
            },
        );
    }

    pub(crate) fn redraw_calendar(&mut self) {
        if let Some(calendar) = &mut self.calendar {
            calendar.redraw();
        }
    }

    /// 日历窗口的事件:选日期/切月/关闭。返回给 `App` 的消息(如 `DetailSetDate`、
    /// 点击其它窗口时连带关闭详情)。
    pub(crate) fn handle_calendar_input(&mut self, event: &WindowEvent) -> Vec<Message> {
        let mut out = Vec::new();
        let mut closed = false;
        let mut lost_focus = false;
        if let Some(calendar) = &mut self.calendar {
            match event {
                WindowEvent::CloseRequested => closed = true,
                WindowEvent::Focused(focused) => {
                    if !focused && calendar.handle_focus(false) {
                        closed = true;
                        lost_focus = true;
                    } else if *focused {
                        let _ = calendar.handle_focus(true);
                    }
                }
                _ => {
                    out = calendar.handle_input(event);
                    if calendar.closed() {
                        closed = true;
                    }
                }
            }
        }
        if closed {
            let detail_focused = self.window.has_focus();
            self.close_calendar(false);
            if lost_focus && !detail_focused {
                out.push(Message::Todo(todo::Message::DetailClose));
            } else {
                self.window.focus_window();
            }
        }
        out
    }

    /// 建/摆正文 webview,并在状态变化时把任务内容推给页面。每次重绘调一次:
    /// 全是“没变就什么都不做”的比较。
    fn sync_web(&mut self, app: &App) {
        let Some(ws) = app.active_workspace() else {
            return;
        };
        let Some(item) = ws
            .todo
            .detail_open_idx()
            .and_then(|i| ws.todo.items().get(i))
        else {
            return;
        };
        let has_conversation = item.assigned_agent.is_some() || item.dispatch_session_id.is_some();
        let window_logical: LogicalSize<f32> = self
            .window
            .inner_size()
            .to_logical(self.window.scale_factor());
        let card = card_logical_size(&self.window);
        let offset = centered_card_offset(window_logical, card);
        let (x, y, w, h) = todo::detail_web::web_rect(card.width, card.height, has_conversation);
        let rect = (x + offset.x, y + offset.y, w, h);
        let bounds = wry::Rect {
            position: wry::dpi::LogicalPosition::new(rect.0 as f64, rect.1 as f64).into(),
            size: wry::dpi::LogicalSize::new(rect.2 as f64, rect.3 as f64).into(),
        };

        if self.web.is_none() {
            self.web = self.build_web(bounds);
            self.web_rect = Some(rect);
            // 创建时先藏着:页面还没渲染完就露出来会闪一下白,等 ready 并推过内容后再显示。
            self.web_visible = false;
        }
        let Some(view) = &self.web else {
            return;
        };
        if self.web_rect != Some(rect) {
            let _ = view.set_bounds(bounds);
            self.web_rect = Some(rect);
        }
        // 分类/状态/日历菜单打开时 webview 保持全宽、只缩短到底部菜单上方
        // (见 `web_rect_with_menu`),正文保持可见且不会因变窄而重排。
        let visible = self.web_pushed.is_some();
        if self.web_visible != visible {
            let _ = view.set_visible(visible);
            self.web_visible = visible;
        }
        if !self.web_ready.load(Ordering::Relaxed) {
            return;
        }
        if let Some(json) = todo::detail_web::payload_json(&ws.todo, app.locale.active_locale())
            && self.web_pushed.as_deref() != Some(json.as_str())
        {
            let literal = serde_json::to_string(&json).unwrap_or_else(|_| "\"\"".into());
            let _ = view.evaluate_script(&format!(
                "window.__dozerDetail && window.__dozerDetail.set({literal})"
            ));
            if self.web_pushed.is_none() {
                let _ = view.focus();
            }
            self.web_pushed = Some(json);
        }
        // 首次推完内容后立刻显示(页面已 ready,不会再露白底)。
        let visible = self.web_pushed.is_some();
        if self.web_visible != visible {
            let _ = view.set_visible(visible);
            self.web_visible = visible;
        }
    }

    fn build_web(&self, bounds: wry::Rect) -> Option<wry::WebView> {
        let ready = self.web_ready.clone();
        let cursor_code = self.web_cursor.clone();
        let proxy = self.proxy.clone();
        let window = self.window.clone();
        let colors = byteui::theme::color::current();
        let bg = (
            (colors.panel.r * 255.0).round() as u8,
            (colors.panel.g * 255.0).round() as u8,
            (colors.panel.b * 255.0).round() as u8,
            255u8,
        );
        let built = wry::WebViewBuilder::new()
            .with_html(DETAIL_HTML)
            .with_bounds(bounds)
            .with_visible(false)
            .with_background_color(bg)
            .with_devtools(false)
            .with_allow_link_preview(false)
            .with_download_started_handler(|_, _| false)
            .with_navigation_handler(|url| url.starts_with("about:") || url.starts_with("data:"))
            .with_new_window_req_handler(|_url, _features| wry::NewWindowResponse::Deny)
            .with_ipc_handler(move |req| {
                let body = req.body().as_str();
                // 光标:窗口级 cursor rect 会盖掉 WebKit 自己设的,页面报上来由宿主设。
                if let Some(name) = body
                    .strip_prefix(r#"{"kind":"cursor","value":""#)
                    .and_then(|rest| rest.strip_suffix(r#""}"#))
                {
                    let code = crate::platform::window_events::web_cursor_code(name);
                    cursor_code.store(code, Ordering::Relaxed);
                    window.set_cursor(crate::platform::window_events::web_cursor_icon(code));
                    return;
                }
                let kind = serde_json::from_str::<serde_json::Value>(body)
                    .ok()
                    .and_then(|v| v.get("kind").and_then(|k| k.as_str().map(str::to_owned)));
                let message = match kind.as_deref() {
                    Some("ready") => {
                        ready.store(true, Ordering::Relaxed);
                        Message::Noop
                    }
                    Some("close") => Message::Todo(todo::Message::DetailClose),
                    Some("edit_text")
                    | Some("open_file")
                    | Some("open_in_preview")
                    | Some("close_file")
                    | Some("check_paths")
                    | Some("open_commit")
                    | Some("open_session")
                    | Some("edit_dirty") => match todo::parse_todo_event(body) {
                        Ok(event) => Message::TodoContentWebviewEvent(event),
                        Err(error) => {
                            dozer_core::log_warn!(LOG, %error, "无法解析 todo-detail IPC");
                            return;
                        }
                    },
                    _ => return,
                };
                let _ = proxy.send_event(message);
            })
            .build_as_child(&self.window);
        match built {
            Ok(view) => Some(view),
            Err(error) => {
                dozer_core::log_warn!(LOG, %error, "任务详情正文 webview 创建失败");
                None
            }
        }
    }

    pub(crate) fn reposition(
        &mut self,
        device: &wgpu::Device,
        main_outer_pos: PhysicalPosition<i32>,
        main_inner_size: PhysicalSize<u32>,
        scale: f64,
    ) {
        reposition_overlay(
            &self.window,
            &mut self.gpu,
            device,
            main_outer_pos,
            main_inner_size,
            scale,
        );
    }

    pub(crate) fn handle_focus(&mut self, focused: bool) -> bool {
        self.focus.handle_focus(focused)
    }

    pub(crate) fn redraw(&mut self, app: &mut App) {
        self.sync_web(app);
        let Some(ws) = app.active_workspace() else {
            return;
        };
        self.gpu.redraw(
            &self.window,
            self.cursor,
            backdrop_card(
                todo::todo_detail_card(&ws.todo, app.locale.active_locale(), detail_state(ws))
                    .map(Message::Todo),
                card_logical_size(&self.window),
            ),
        );
    }

    pub(crate) fn handle_input(
        &mut self,
        app: &mut App,
        event: &WindowEvent,
        el: &ActiveEventLoop,
    ) -> Vec<Message> {
        if let WindowEvent::KeyboardInput {
            event: key_event,
            is_synthetic: false,
            ..
        } = event
            && key_event.state == winit::event::ElementState::Pressed
            && key_event.logical_key
                == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
        {
            // 日历开着时 Esc 先收起日历,不关弹窗。
            if self.calendar_is_open() {
                self.close_calendar(true);
                return Vec::new();
            }
            // Esc 逐层退:删除确认 → 文件预览 → 关弹窗。
            let ws = app.active_workspace();
            let message = if ws.is_some_and(|ws| ws.todo.detail_delete_confirm_open()) {
                todo::Message::DetailDeleteCancel
            } else if ws.is_some_and(|ws| ws.todo.detail_file.is_some()) {
                todo::Message::DetailCloseFile
            } else {
                todo::Message::DetailClose
            };
            return vec![Message::Todo(message)];
        }
        let Some(iced_event) =
            self.gpu
                .track_and_convert(&mut self.cursor, &mut self.modifiers, event)
        else {
            return Vec::new();
        };
        // 详情弹窗里的原生菜单(状态/分类)要用点击位置,同步给 App。
        if let Some(point) = self.cursor.position() {
            app.last_cursor = (point.x, point.y);
        }
        // 点击详情窗口(日历外面的区域):收起日历(点击本身继续照常派发)。
        if let WindowEvent::MouseInput {
            state: winit::event::ElementState::Pressed,
            button: winit::event::MouseButton::Left,
            ..
        } = event
        {
            // 每次按下都重新赋值,避免上一次留下的标记吞掉之后的日期按钮点击。
            self.calendar_closed_by_press = self.calendar_is_open();
            self.close_calendar(false);
        }
        let Some(ws) = app.active_workspace() else {
            return Vec::new();
        };
        let messages = self.gpu.dispatch(
            &self.window,
            self.cursor,
            backdrop_card(
                todo::todo_detail_card(&ws.todo, app.locale.active_locale(), detail_state(ws))
                    .map(Message::Todo),
                card_logical_size(&self.window),
            ),
            iced_event,
        );
        self.keep_web_cursor();
        let mut out = Vec::new();
        for message in messages {
            if matches!(
                message,
                Message::Todo(todo::Message::DetailMenuToggle(todo::DetailMenu::Calendar))
            ) {
                if !std::mem::take(&mut self.calendar_closed_by_press) {
                    self.toggle_date_picker(app, el);
                }
            } else {
                out.push(message);
            }
        }
        out
    }

    /// iced 每个事件都会按自己那一层的交互态重设窗口光标;指针在正文 webview 上时
    /// 要把页面报上来的光标设回去。
    fn keep_web_cursor(&self) {
        let Some((x, y, w, h)) = self.web_rect.filter(|_| self.web_visible) else {
            return;
        };
        let Some(point) = self.cursor.position() else {
            return;
        };
        if point.x >= x && point.x <= x + w && point.y >= y && point.y <= y + h {
            let code = self.web_cursor.load(Ordering::Relaxed);
            self.window
                .set_cursor(crate::platform::window_events::web_cursor_icon(code));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_action_opens_when_open_and_no_overlay() {
        assert_eq!(sync_action(true, false), SyncAction::Open);
    }

    #[test]
    fn sync_action_closes_when_closed_but_overlay_present() {
        assert_eq!(sync_action(false, true), SyncAction::Close);
    }

    #[test]
    fn sync_action_noop_when_states_already_match() {
        assert_eq!(sync_action(true, true), SyncAction::Noop);
        assert_eq!(sync_action(false, false), SyncAction::Noop);
    }
}
