//! 任务详情弹窗里的主题化日历(独立原生窗口,iced 绘制)。
//!
//! 从 macOS `NSDatePicker` 换成和 Todo 列表日历同款的主题化日历:独立的小原生
//! 子窗口浮在详情 webview 之上,不缩/不截正文;样式参考
//! `crates/dozer-panel-todo/web/todo-content/src/styles.css` 的 `.calendar*`,
//! 尺寸约为列表日历缩小后的 85%。

use crate::app::Message;

/// 详情日历窗口的逻辑尺寸(约列表日历缩小 15% 后的大小)。
pub(crate) const CALENDAR_LOGICAL_SIZE: (f32, f32) = (200.0, 204.0);

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use crate::platform::overlay_gpu::OverlayGpu;
    use crate::platform::overlay_window::open_child_window;
    use bytehost_desktop::FocusTracker;
    use iced_wgpu::wgpu;
    use iced_widget::{Row, Space, button, column, container, row, text};
    use iced_winit::core::mouse;
    use iced_winit::core::{Alignment, Border, Element, Length, Theme};
    use std::sync::Arc;
    use winit::dpi::{PhysicalPosition, PhysicalSize};
    use winit::event::WindowEvent;
    use winit::event_loop::ActiveEventLoop;
    use winit::keyboard::ModifiersState;
    use winit::window::{Window, WindowId};

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum CalMsg {
        Prev,
        Next,
        Pick(String),
    }

    /// 打开日历窗口需要的上下文(参数多且同类,打包传入)。
    pub(crate) struct CalendarOpen<'a> {
        pub parent: &'a Window,
        pub adapter: &'a wgpu::Adapter,
        pub device: &'a wgpu::Device,
        pub queue: &'a wgpu::Queue,
        pub instance: &'a wgpu::Instance,
        pub el: &'a ActiveEventLoop,
        /// 相对父窗口客户区的逻辑矩形:日历左上角贴在这里。
        pub anchor: (f32, f32),
        pub selected: Option<&'a str>,
        pub locale: &'a str,
        pub today: (i32, u32, u32),
    }

    fn parse_date(s: &str) -> Option<(i32, u32, u32)> {
        let mut parts = s.trim().split('-');
        let y = parts.next()?.parse::<i32>().ok()?;
        let m = parts.next()?.parse::<u32>().ok()?;
        let d = parts.next()?.parse::<u32>().ok()?;
        if parts.next().is_some() || !(1..=12).contains(&m) || d == 0 {
            return None;
        }
        Some((y, m, d))
    }

    fn shift_month(year: i32, month: u32, delta: i32) -> (i32, u32) {
        let idx = year * 12 + (month as i32 - 1) + delta;
        (idx.div_euclid(12), (idx.rem_euclid(12) + 1) as u32)
    }

    struct CalendarState {
        year: i32,
        month: u32,
        selected: Option<(i32, u32, u32)>,
        locale: String,
    }

    fn view(state: &CalendarState) -> Element<'static, CalMsg, Theme, iced_renderer::Renderer> {
        let colors = byteui::theme::color::current();
        let dim = colors.dim;
        let nav_style = move |_t: &Theme, st: button::Status| button::Style {
            background: None,
            border: Border::default(),
            text_color: if matches!(st, button::Status::Hovered | button::Status::Pressed) {
                colors.gold
            } else {
                dim
            },
            ..button::Style::default()
        };
        let head = row![
            button(text("‹").size(13))
                .on_press(CalMsg::Prev)
                .padding([0, 6])
                .style(nav_style),
            container(text(format!("{:04}-{:02}", state.year, state.month)).size(11))
                .width(Length::Fill)
                .align_x(Alignment::Center)
                .style(move |_t: &Theme| container::Style {
                    text_color: Some(colors.cream),
                    ..container::Style::default()
                }),
            button(text("›").size(13))
                .on_press(CalMsg::Next)
                .padding([0, 6])
                .style(nav_style),
        ]
        .align_y(Alignment::Center);

        let weekday_keys = [
            "weekday.0",
            "weekday.1",
            "weekday.2",
            "weekday.3",
            "weekday.4",
            "weekday.5",
            "weekday.6",
        ];
        let weekday_fallbacks = ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"];
        let weekdays_el: Element<'static, CalMsg, Theme, iced_renderer::Renderer> =
            Row::with_children(
                weekday_keys
                    .iter()
                    .zip(weekday_fallbacks)
                    .map(|(key, fallback)| {
                        container(
                            text(dozer_panel_todo::i18n::t(key, fallback, &state.locale)).size(10),
                        )
                        .width(Length::Fill)
                        .align_x(Alignment::Center)
                        .style(move |_t: &Theme| container::Style {
                            text_color: Some(colors.dim),
                            ..container::Style::default()
                        })
                        .into()
                    })
                    .collect::<Vec<_>>(),
            )
            .spacing(2)
            .into();

        let lead = dozer_panel_todo::first_weekday_of(state.year, state.month) as usize;
        let days = dozer_panel_todo::days_in_month(state.year, state.month) as usize;
        let mut grid_rows: Vec<Element<'static, CalMsg, Theme, iced_renderer::Renderer>> =
            Vec::with_capacity(6);
        for week in 0..6 {
            let mut cells: Vec<Element<'static, CalMsg, Theme, iced_renderer::Renderer>> =
                Vec::with_capacity(7);
            for col in 0..7 {
                let idx = week * 7 + col;
                if idx >= lead && idx < lead + days {
                    let day = (idx - lead + 1) as u32;
                    let date = format!("{:04}-{:02}-{:02}", state.year, state.month, day);
                    let selected = state.selected == Some((state.year, state.month, day));
                    let cell_style = move |_t: &Theme, st: button::Status| button::Style {
                        background: if selected
                            || matches!(st, button::Status::Hovered | button::Status::Pressed)
                        {
                            Some(colors.tab_hover.into())
                        } else {
                            None
                        },
                        text_color: if selected { colors.cream } else { colors.body },
                        border: Border {
                            radius: 6.0.into(),
                            ..Border::default()
                        },
                        ..button::Style::default()
                    };
                    cells.push(
                        button(text(day.to_string()).size(11))
                            .on_press(CalMsg::Pick(date))
                            .width(Length::Fill)
                            .height(Length::Fixed(22.0))
                            .padding(0)
                            .style(cell_style)
                            .into(),
                    );
                } else {
                    cells.push(
                        Space::new()
                            .width(Length::Fill)
                            .height(Length::Fixed(22.0))
                            .into(),
                    );
                }
            }
            grid_rows.push(Row::with_children(cells).spacing(2).into());
        }
        let grid: Element<'static, CalMsg, Theme, iced_renderer::Renderer> =
            iced_widget::Column::with_children(grid_rows)
                .spacing(2)
                .into();

        let body = column![head, weekdays_el, grid]
            .spacing(3)
            .width(Length::Fill);
        container(body)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding([8, 8])
            .style(move |_t: &Theme| container::Style {
                background: Some(colors.card.into()),
                border: Border {
                    color: colors.border,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            })
            .into()
    }

    pub(crate) struct NativeDatePicker {
        window: Arc<Window>,
        gpu: OverlayGpu,
        cursor: mouse::Cursor,
        modifiers: ModifiersState,
        state: CalendarState,
        closed: bool,
        focus: FocusTracker,
    }

    impl NativeDatePicker {
        pub(crate) fn show(args: CalendarOpen<'_>) -> Option<Self> {
            let CalendarOpen {
                parent,
                adapter,
                device,
                queue,
                instance,
                el,
                anchor,
                selected,
                locale,
                today,
            } = args;
            let scale = parent.scale_factor();
            let parent_pos = parent
                .outer_position()
                .unwrap_or(PhysicalPosition::new(0, 0));
            let (width, height) = CALENDAR_LOGICAL_SIZE;
            let size = PhysicalSize::new(
                (width * scale as f32).round().max(1.0) as u32,
                (height * scale as f32).round().max(1.0) as u32,
            );
            let pos = PhysicalPosition::new(
                parent_pos.x + (anchor.0 * scale as f32).round() as i32,
                parent_pos.y + (anchor.1 * scale as f32).round() as i32,
            );
            let window = open_child_window(parent, pos, size, "todo-calendar", el);
            let gpu = OverlayGpu::open(&window, instance, adapter, device, queue, size, scale);
            let parsed = selected.and_then(parse_date);
            let (year, month) = parsed.map(|(y, m, _)| (y, m)).unwrap_or((today.0, today.1));
            let state = CalendarState {
                year,
                month,
                // 与列表日历一致:没设计划日期时高亮今天。
                selected: parsed.or(Some(today)),
                locale: locale.to_string(),
            };
            let pic = Self {
                window,
                gpu,
                cursor: mouse::Cursor::Unavailable,
                modifiers: ModifiersState::default(),
                state,
                closed: false,
                focus: FocusTracker::default(),
            };
            pic.window.request_redraw();
            Some(pic)
        }

        pub(crate) fn window_id(&self) -> WindowId {
            self.window.id()
        }

        pub(crate) fn closed(&self) -> bool {
            self.closed
        }

        /// 记录窗口焦点事件,返回"是否真的失焦了"(刚创建时的合成 `Focused(false)`
        /// 不算,同其它独立窗口宿主)。
        pub(crate) fn handle_focus(&mut self, focused: bool) -> bool {
            self.focus.handle_focus(focused)
        }

        pub(crate) fn redraw(&mut self) {
            let content = view(&self.state);
            self.gpu.redraw(&self.window, self.cursor, content);
        }

        pub(crate) fn handle_input(&mut self, event: &WindowEvent) -> Vec<Message> {
            if let WindowEvent::KeyboardInput {
                event: key_event,
                is_synthetic: false,
                ..
            } = event
                && key_event.state == winit::event::ElementState::Pressed
                && key_event.logical_key
                    == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
            {
                self.closed = true;
                return Vec::new();
            }
            let Some(iced_event) =
                self.gpu
                    .track_and_convert(&mut self.cursor, &mut self.modifiers, event)
            else {
                return Vec::new();
            };
            let content = view(&self.state);
            let messages = self
                .gpu
                .dispatch(&self.window, self.cursor, content, iced_event);
            let mut out = Vec::new();
            for message in messages {
                match message {
                    CalMsg::Prev => {
                        let (y, m) = shift_month(self.state.year, self.state.month, -1);
                        self.state.year = y;
                        self.state.month = m;
                    }
                    CalMsg::Next => {
                        let (y, m) = shift_month(self.state.year, self.state.month, 1);
                        self.state.year = y;
                        self.state.month = m;
                    }
                    CalMsg::Pick(date) => {
                        self.closed = true;
                        out.push(Message::Todo(
                            crate::extensions::todo::Message::DetailSetDate(date),
                        ));
                    }
                }
            }
            // 月份切换只改窗口内状态,补一次重绘。
            if !self.closed {
                self.window.request_redraw();
            }
            out
        }
    }

    impl Drop for NativeDatePicker {
        fn drop(&mut self) {
            self.window.set_visible(false);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn parses_plan_dates_and_shifts_months() {
            assert_eq!(parse_date("2026-12-25"), Some((2026, 12, 25)));
            assert_eq!(parse_date("bad"), None);
            assert_eq!(shift_month(2026, 1, -1), (2025, 12));
            assert_eq!(shift_month(2026, 12, 1), (2027, 1));
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use imp::{CalendarOpen, NativeDatePicker};
