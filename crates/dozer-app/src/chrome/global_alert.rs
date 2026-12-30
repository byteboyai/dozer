//! 全局警示条:整个程序级、需要用户处理的**持久状态**(目前只有 dozerd
//! 不可用 / 需重启),在顶栏下方、左右两栏上方占一整条,卡片底 + 红边的圆角矩形,与面板红条同一套样式。
//! 瞬时消息仍走 Toast。
//!
//! 警示条占布局高度,顶栏以下的一切几何(原生 webview 矩形、终端行列、
//! 放大遮罩、IME 落点)都要用 [`chrome_top_height`],不要直接用
//! `top_bar_height()`,否则会和实际画面错开、webview 盖住警示条。

use std::cell::Cell;

use iced_widget::core::{Border, Element, Length, Padding};
use iced_widget::{button, container, text};

use crate::app::{App, Message};

/// 警示条矩形本身的高度。
const BAR_HEIGHT: f32 = 28.0;

thread_local! {
    /// 当前画面上是否有警示条。几何函数是纯函数、拿不到 `App`,而布局只在
    /// GUI 主线程算,所以用线程局部变量;只由 `App::refresh_global_alert` 写。
    static VISIBLE: Cell<bool> = const { Cell::new(false) };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GlobalAlert {
    pub(crate) label: String,
    pub(crate) detail: String,
}

/// 记录警示条是否在画面上;返回值表示是否发生了变化(需要重算终端网格)。
pub(crate) fn set_visible(visible: bool) -> bool {
    VISIBLE.replace(visible) != visible
}

/// 警示条占用的总高度:矩形加上方留白(与面板区的 margin 同值;下方的缝
/// 由面板区自己的上 margin 给出)。
fn reserved_height() -> f32 {
    BAR_HEIGHT + crate::theme::region::left_zone().margin.top
}

fn strip_height() -> f32 {
    if VISIBLE.get() {
        reserved_height()
    } else {
        0.0
    }
}

/// 内容区顶边的 y:顶栏高度,有警示条时再加上它。
pub(crate) fn chrome_top_height() -> f32 {
    byteui::theme::geometry::top_bar_height() + strip_height()
}

/// 警示条本体,整条可点,打开设置("高级"区块里有"重新启动 dozerd")。
pub(crate) fn view(
    alert: &GlobalAlert,
) -> Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let colors = byteui::theme::color::current();
    // 圆角与左右留白取左右面板区的值,和它们对齐。
    let left = crate::theme::region::left_zone();
    let right = crate::theme::region::right_zone();
    let radius = left.border.unwrap_or_default().radius;
    // 详情可能是带换行的原始错误,压成一行。
    let detail = alert
        .detail
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let message = text(format!("{} — {detail}", alert.label))
        .size(byteui::theme::font::label())
        .color(colors.cream)
        .wrapping(iced_widget::text::Wrapping::None)
        .shaping(iced_widget::text::Shaping::Advanced);
    let content = iced_widget::row![byteui::feedback::status::dot(colors.red), message]
        .spacing(8)
        .align_y(iced_widget::core::alignment::Vertical::Center);
    let bar = button(
        container(content)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .clip(true),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .padding(Padding {
        top: 0.0,
        right: 12.0,
        bottom: 0.0,
        left: 12.0,
    })
    .on_press(Message::SettingsOpen)
    .style(
        move |_t: &iced_widget::Theme, status: button::Status| button::Style {
            background: Some(
                if matches!(status, button::Status::Hovered) {
                    colors.tab_active_bg
                } else {
                    colors.card
                }
                .into(),
            ),
            text_color: colors.cream,
            border: Border {
                color: colors.red,
                width: 1.0,
                radius,
            },
            ..button::Style::default()
        },
    );
    container(bar)
        .width(Length::Fill)
        .height(Length::Fixed(reserved_height()))
        .padding(Padding {
            top: left.margin.top,
            right: right.margin.right,
            bottom: 0.0,
            left: left.margin.left,
        })
        .style(|_t: &iced_widget::Theme| container::Style {
            background: Some(crate::theme::region::background().into()),
            ..container::Style::default()
        })
        .into()
}

impl App {
    fn current_global_alert(&self) -> Option<GlobalAlert> {
        use crate::chrome::topbar;
        let skew = topbar::daemon_skew(
            dozer_fingerprint::DOZERD,
            self.client.daemon_fingerprint().as_deref(),
            topbar::release_skew(
                topbar::app_release(),
                self.client.daemon_release().as_deref(),
            ),
        );
        topbar::daemon_badge(
            self.daemon_unavailable.as_ref(),
            self.client.daemon_is_outdated(),
            skew.as_ref(),
            self.locale.active_locale(),
        )
        .map(|(label, detail)| GlobalAlert { label, detail })
    }

    /// 按当前状态刷新警示条。出现/消失会改变内容区高度,所以要跟着重算
    /// 终端网格。
    pub(crate) fn refresh_global_alert(&mut self) {
        self.global_alert = self.current_global_alert();
        if set_visible(self.global_alert.is_some()) {
            self.sync_terminal_grid();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_top_moves_down_only_while_the_alert_is_visible() {
        let bar = byteui::theme::geometry::top_bar_height();
        assert_eq!(chrome_top_height(), bar);
        assert!(set_visible(true), "从无到有要报告变化");
        assert!(!set_visible(true), "没变化不重复报告");
        assert_eq!(chrome_top_height(), bar + reserved_height());
        assert!(set_visible(false));
        assert_eq!(chrome_top_height(), bar);
    }
}
