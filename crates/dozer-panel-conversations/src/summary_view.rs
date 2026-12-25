//! 会话详情的原生头部行:左侧"时间 与 <图标> agent",右侧"恢复 / 总结"按钮。
//! 标题、总结与对话内容都在下方的网页里(`web/review-trace`)。
//!
//! 行高固定为 [`ACTIONS_ROW_HEIGHT`],`dozer-app` 按同一个常量下推原生子视图。

use crate::{Message, adapter::*, i18n::t, state::WorkspaceState};
use iced_widget::core::{Alignment, Color, Element, Length};
use iced_widget::{button, container, row, svg, text};

/// 头部行高度(逻辑像素)。
pub const ACTIONS_ROW_HEIGHT: f32 = 32.0;
const PAD_X: f32 = 10.0;

const RESUME_ICON: &[u8] = include_bytes!("../assets/icons/list-restart.svg");
const SUMMARY_ICON: &[u8] = include_bytes!("../assets/icons/sparkles.svg");

fn svg_icon<'a, M: 'a>(
    bytes: &'static [u8],
    color: Color,
) -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer> {
    let size = byteui::theme::icon_size::row();
    svg(svg::Handle::from_memory(bytes))
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .style(move |_t, _s| svg::Style { color: Some(color) })
        .into()
}

fn action_button<'a, M: Clone + 'a>(
    icon: Element<'a, M, iced_widget::Theme, iced_renderer::Renderer>,
    label: String,
    color: Color,
    msg: Option<M>,
) -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer> {
    button(
        row![
            icon,
            text(label).size(byteui::theme::font::label()).color(color)
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .on_press_maybe(msg)
    .padding([4, 10])
    .style(byteui::feedback::dialog::action_button_style(color))
    .into()
}

/// 头部行;没有打开的对话时返回 `None`。生成总结期间只在按钮上做动画。
pub fn header_row<'a, M: Clone + 'a>(
    state: &'a WorkspaceState,
    app: &'a impl PanelDisplay<M>,
    caps: ConversationsCapabilities,
) -> Option<Element<'a, M, iced_widget::Theme, iced_renderer::Renderer>> {
    let rv = state.review.as_ref()?;
    let cid = state.current_conversation_id().unwrap_or("");
    let locale = app.locale();
    let colors = byteui::theme::color::current();
    let caption = byteui::theme::font::caption_sm();
    let agent_color = app.agent_icon_color(rv.agent);
    let meta = row![
        text(rv.summary_time.as_deref().unwrap_or(""))
            .size(caption)
            .color(colors.dim),
        text(t("detail.with", "with", locale))
            .size(caption)
            .color(colors.dim),
        app.agent_icon(rv.agent, agent_color),
        text(rv.agent.label()).size(caption).color(agent_color),
    ]
    .spacing(5)
    .align_y(Alignment::Center);

    let mut line = row![meta, iced_widget::space::horizontal()]
        .spacing(6)
        .width(Length::Fill)
        .align_y(Alignment::Center);
    if app.supports_conversation_restore(rv.agent, cid) {
        line = line.push(action_button(
            svg_icon(RESUME_ICON, colors.gold),
            t("restore_conversation", "Resume", locale),
            colors.gold,
            Some(app.wrap(Message::RestoreConversation(cid.to_string(), rv.agent))),
        ));
    }
    if caps.summaries {
        let generating = state.summary_generating(cid);
        let icon = if generating {
            byteui::feedback::math_curve::view_animated::<M>(
                byteui::feedback::math_curve::Curve::RoseThree,
                byteui::theme::icon_size::row(),
            )
        } else {
            svg_icon(SUMMARY_ICON, colors.gold)
        };
        line = line.push(action_button(
            icon,
            t("generate_summary", "Summarize", locale),
            colors.gold,
            // 生成中不可点。
            (!generating).then(|| app.wrap(Message::SummaryGenerate(cid.to_string(), rv.agent))),
        ));
    }
    Some(
        container(line)
            .width(Length::Fill)
            .height(Length::Fixed(ACTIONS_ROW_HEIGHT))
            .padding([0.0, PAD_X])
            .align_y(iced_widget::core::alignment::Vertical::Center)
            .into(),
    )
}
