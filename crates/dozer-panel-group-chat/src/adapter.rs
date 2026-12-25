//! Product-owned presentation seams for the group-chat panel.
use crate::Message;
use byteui::interaction::icons::IconKind;
use dozer_model::{AgentKind, LocalizedText};
use iced_widget::core::{Color, Element, Padding};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupChatPane {
    List,
    Content,
}

#[derive(Debug, Clone, Copy)]
pub struct PaneStyle {
    pub padding: Padding,
    pub gap: f32,
    pub background: Option<Color>,
    pub header_padding: Padding,
}

pub trait PanelDisplay<M> {
    fn wrap(&self, message: Message) -> M;
    fn locale(&self) -> &str;
    fn panel_head<'a>(
        &self,
        icon: IconKind,
        title: String,
        actions: Option<Element<'a, M, iced_widget::Theme, iced_renderer::Renderer>>,
    ) -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer>;
    fn pane_style(&self, pane: GroupChatPane) -> PaneStyle;
    fn agent_icon(
        &self,
        agent: AgentKind,
        color: Color,
    ) -> Element<'static, M, iced_widget::Theme, iced_renderer::Renderer>;
    fn agent_icon_color(&self, agent: AgentKind) -> Color;
    /// 相对时间文案(如 "26 分钟前"),与会话列表一致。
    fn relative_time(&self, last_ts_ms: u64, now_ms: u64) -> String;
    /// 本地时区的 "YYYY-MM-DD HH:MM"(详情头部)。
    fn absolute_time(&self, ts_ms: u64) -> String;
    /// 行高倍数(与会话列表卡片一致;宿主按当前终端行高注入)。
    fn line_height(&self) -> f32 {
        1.2
    }
    /// Resolve a host-owned `LocalizedText` (e.g. the webview timeout message).
    fn render_localized(&self, text: &LocalizedText) -> String;
}
