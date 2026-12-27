//! Product-owned rendering and native menu seams.
use crate::Message;
use byteui::interaction::icons::IconKind;
use dozer_model::AgentKind;
use iced_widget::core::{Color, Element, Padding};
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConversationsCapabilities {
    pub summaries: bool,
    pub linked_todos: bool,
    /// 宿主能打开任务详情;为假时关联任务只显示、不可点。
    pub open_linked_todo: bool,
}
impl ConversationsCapabilities {
    pub const fn all() -> Self {
        Self {
            summaries: true,
            linked_todos: true,
            open_linked_todo: true,
        }
    }
}
pub trait LinkedTodos {
    fn linked_text(&self, conversation_id: &str) -> Option<String>;
}
/// 宿主提供的任务数据:对话详情用它现算"这次对话做过的任务"。
/// 没有任务系统的产品不提供,详情里就没有这一块。
pub trait ConversationTodoSource: Send + Sync {
    fn todos_and_intervals(
        &self,
        project_id: i64,
    ) -> dozer_services::BoxFuture<
        '_,
        Result<
            (
                Vec<dozer_model::TodoInfo>,
                Vec<dozer_model::ProjectWorkInterval>,
            ),
            dozer_services::ServiceError,
        >,
    >;
}
#[derive(Debug, Clone, PartialEq)]
pub enum ConversationsRequest {
    ShowAgentFilter {
        at: (f32, f32),
        current: Option<AgentKind>,
        present: Vec<AgentKind>,
    },
    /// 恢复历史会话:宿主在当前项目打开 agent 页签并执行该 agent 的恢复命令
    /// (已在页签里运行则直接切换)。
    RestoreConversation {
        conversation_id: String,
        agent: AgentKind,
    },
    /// 打开这条任务的详情。
    OpenTodo(i64),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvHover {
    SearchSubmit,
    More,
}
#[derive(Debug, Clone)]
pub struct TextInputTarget {
    pub id: iced_widget::core::widget::Id,
    pub secure: bool,
}
#[derive(Debug, Clone, Copy)]
pub enum ConversationsPane {
    List,
    Detail,
}
#[derive(Clone, Copy)]
pub struct PaneStyle {
    pub padding: Padding,
    pub gap: f32,
    pub background: Option<Color>,
    pub header_padding: Padding,
    pub line_height: f32,
}
pub trait PanelDisplay<M> {
    fn wrap(&self, message: Message) -> M;
    fn locale(&self) -> &str;
    fn hover_progress(&self, hover: ConvHover) -> f32;
    fn panel_head<'a>(
        &self,
        icon: IconKind,
        title: String,
        actions: Option<Element<'a, M, iced_widget::Theme, iced_renderer::Renderer>>,
    ) -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer>;
    fn list_collapse_button<'a>(
        &self,
        tooltip_collapse: String,
        tooltip_expand: String,
    ) -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer>;
    fn tab_divider<'a>(&self) -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer>;
    fn pane_style(&self, pane: ConversationsPane) -> PaneStyle;
    fn agent_icon(
        &self,
        agent: AgentKind,
        color: Color,
    ) -> Element<'static, M, iced_widget::Theme, iced_renderer::Renderer>;
    fn agent_icon_color(&self, agent: AgentKind) -> Color;
    fn relative_time(&self, last_ts_ms: u64, now_ms: u64) -> String;
    fn menu_item<'a>(
        &self,
        leading: Option<Element<'a, M, iced_widget::Theme, iced_renderer::Renderer>>,
        label: String,
        color: Color,
        message: Option<M>,
    ) -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer>;
    fn menu_shell<'a>(
        &self,
        items: Vec<Element<'a, M, iced_widget::Theme, iced_renderer::Renderer>>,
    ) -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer>;
    fn cursor_position(&self) -> (f32, f32) {
        (0.0, 0.0)
    }
    /// 审阅内容区的可用像素尺寸(宽, 高)。原生总结区高度与 webview 让位都用它,
    /// 保证两边算出的偏移一致;测试默认给一个常见尺寸。
    fn conversation_content_size(&self) -> Option<(f32, f32)> {
        Some((800.0, 600.0))
    }
    /// 该会话是否支持恢复(受支持 agent 且 conversation_id 是 CLI 认的会话 id)。
    fn supports_conversation_restore(&self, _agent: AgentKind, _conversation_id: &str) -> bool {
        false
    }
}
