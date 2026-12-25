//! 会话详情的原生头部行:左侧"时间 与 <图标> agent",右侧"恢复 / 总结"按钮。
//! 标题、总结与对话内容都在下方的网页里(`web/review-trace`)。
//!
//! 行高固定为 [`ACTIONS_ROW_HEIGHT`],`dozer-app` 按同一个常量下推原生子视图。

use crate::{Message, adapter::*, i18n::t, state::WorkspaceState};
use dozer_ui::action_button::{ActionButton, action_button};
use iced_widget::core::{Alignment, Element, Length};
use iced_widget::{container, row, text};

/// 头部行高度(逻辑像素)。
pub const ACTIONS_ROW_HEIGHT: f32 = 32.0;
/// 与网页正文的左右内边距一致,时间才能和标题左对齐。
const PAD_X: f32 = 20.0;

const RESUME_ICON: &[u8] = include_bytes!("../assets/icons/list-restart.svg");
const SUMMARY_ICON: &[u8] = include_bytes!("../assets/icons/sparkles.svg");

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
        line = line.push(action_button(ActionButton {
            icon: RESUME_ICON,
            label: t("restore_conversation", "Resume", locale),
            busy: false,
            on_press: Some(app.wrap(Message::RestoreConversation(cid.to_string(), rv.agent))),
        }));
    }
    if caps.summaries {
        line = line.push(action_button(ActionButton {
            icon: SUMMARY_ICON,
            label: t("generate_summary", "Summarize", locale),
            busy: state.summary_generating(cid),
            on_press: Some(app.wrap(Message::SummaryGenerate(cid.to_string(), rv.agent))),
        }));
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
