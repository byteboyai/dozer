//! Dozer presentation and native menu adapter for the neutral conversations panel.
use crate::app::{App, HoverId, Message as AppMessage, PanelKind, Side};
use crate::workspace::{PickerLaunch, agent_dot_color, agent_icon, relative_time_text};
use byteui::interaction::icons::{self, IconKind};
use dozer_model::AgentKind;
use dozer_panel_conversations::{Message, adapter::*, update::UpdateCtx};
use iced_widget::core::{Color, Element, Length};
use std::path::Path;
impl PanelDisplay<AppMessage> for App {
    fn wrap(&self, message: Message) -> AppMessage {
        AppMessage::Conversations(message)
    }
    fn locale(&self) -> &str {
        self.locale.active_locale()
    }
    fn hover_progress(&self, hover: ConvHover) -> f32 {
        self.hover_progress(hover_id(hover))
    }
    fn panel_head<'a>(
        &self,
        icon: IconKind,
        title: String,
        actions: Option<Element<'a, AppMessage, iced_widget::Theme, iced_renderer::Renderer>>,
    ) -> Element<'a, AppMessage, iced_widget::Theme, iced_renderer::Renderer> {
        crate::chrome::homespace::home_panel_head_with_actions(icon, title, actions)
    }
    fn list_collapse_button<'a>(
        &self,
        collapse: String,
        expand: String,
    ) -> Element<'a, AppMessage, iced_widget::Theme, iced_renderer::Renderer> {
        self.list_collapse_button(crate::panel_host::CollapseButton {
            kind: PanelKind::Conversations,
            collapsed: self.list_collapsed(PanelKind::Conversations),
            hover_id: HoverId::list_collapse(PanelKind::Conversations),
            tooltip_collapse: collapse.into(),
            tooltip_expand: expand.into(),
            on_select: AppMessage::TogglePanelListCollapse(PanelKind::Conversations),
            on_hover: |h| AppMessage::Hover(HoverId::list_collapse(PanelKind::Conversations), h),
        })
    }
    fn tab_divider<'a>(
        &self,
    ) -> Element<'a, AppMessage, iced_widget::Theme, iced_renderer::Renderer> {
        byteui::layout::divider::horizontal()
    }
    fn pane_style(&self, pane: ConversationsPane) -> PaneStyle {
        let region = match pane {
            ConversationsPane::List => crate::theme::region::conversation_list_pane(),
            ConversationsPane::Detail => crate::theme::region::review_content_pane(),
        };
        PaneStyle {
            padding: region.padding,
            gap: region.gap,
            background: region.background,
            header_padding: crate::theme::region::project_pane().padding,
            line_height: crate::theme::terminal_font::line_height_factor(),
        }
    }
    fn agent_icon(
        &self,
        agent: AgentKind,
        color: Color,
    ) -> Element<'static, AppMessage, iced_widget::Theme, iced_renderer::Renderer> {
        icons::view(agent_icon(agent), byteui::theme::icon_size::row(), color)
    }
    fn agent_icon_color(&self, agent: AgentKind) -> Color {
        agent_dot_color(agent)
    }
    fn relative_time(&self, last: u64, now: u64) -> String {
        relative_time_text(last, now, self.locale.active_locale())
    }
    fn cursor_position(&self) -> (f32, f32) {
        self.last_cursor
    }
    fn conversation_content_size(&self) -> Option<(f32, f32)> {
        let side = if self.left_view == PanelKind::Conversations {
            Side::Left
        } else if self.right_view == PanelKind::Conversations {
            Side::Right
        } else {
            return None;
        };
        let (_, _, w, h) = crate::webview_geometry::content_pane_bounds_for(
            side,
            self.window_size.0,
            self.window_size.1,
            &self.shell_state(),
        );
        (w > 0.0 && h > 0.0).then_some((w, h))
    }
    fn supports_conversation_restore(&self, agent: AgentKind, conversation_id: &str) -> bool {
        dozer_panel_agent::launch::conversation_resume_command(agent, conversation_id).is_some()
    }
    fn menu_item<'a>(
        &self,
        leading: Option<Element<'a, AppMessage, iced_widget::Theme, iced_renderer::Renderer>>,
        label: String,
        color: Color,
        message: Option<AppMessage>,
    ) -> Element<'a, AppMessage, iced_widget::Theme, iced_renderer::Renderer> {
        crate::chrome::menu::item_row_fill(leading, label, color, message)
    }
    fn menu_shell<'a>(
        &self,
        items: Vec<Element<'a, AppMessage, iced_widget::Theme, iced_renderer::Renderer>>,
    ) -> Element<'a, AppMessage, iced_widget::Theme, iced_renderer::Renderer> {
        crate::chrome::menu::shell_frosted(items, Length::Fill)
    }
}
/// 对话审阅面板里，面板顶边到内容 body（标题栏 + 间距之后）的逻辑偏移。
/// 与 `view::review_pane` 的 `container(content.padding(region.padding))`、
/// 头部 `padding(region.header_padding)`、`PanelHeading`（行高 + 4 + 1px 分隔线）
/// 和 `column.spacing(region.gap)` 逐项对应；`content_pane_bounds_for` 原先用的
/// `preview_chrome_top_px` 没算头部容器的上下 padding，这里按实际布局校正，
/// 原生总结区才能从标题栏下方开始、不被 webview 盖住。
pub(crate) fn review_body_top_offset() -> f32 {
    let outer = crate::theme::region::review_content_pane();
    let header_pad = crate::theme::region::project_pane().padding;
    outer.padding.top
        + header_pad.top
        + byteui::theme::geometry::tab_button_size()
        + 4.0
        + 1.0
        + header_pad.bottom
        + outer.gap
}

pub(crate) fn hover_id(hover: ConvHover) -> HoverId {
    match hover {
        ConvHover::SearchSubmit => HoverId::search_submit(PanelKind::Conversations),
        ConvHover::More => HoverId::more(PanelKind::Conversations),
    }
}
pub(crate) struct WorkspaceTodos<'a>(pub &'a crate::workspace::Workspace);
impl LinkedTodos for WorkspaceTodos<'_> {
    fn linked_text(&self, cid: &str) -> Option<String> {
        let task_id = self
            .0
            .conversations
            .sessions()?
            .iter()
            .find(|r| r.conversation_id == cid)?
            .task_id?;
        self.0
            .todo
            .items()
            .iter()
            .find(|item| item.id == task_id)
            .map(|item| item.text.clone())
    }
}
fn agent_color_hex(agent: AgentKind) -> String {
    let c = crate::workspace::agent_dot_color(agent);
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02X}{:02X}{:02X}", byte(c.r), byte(c.g), byte(c.b))
}

dozer_core::scope!(LOG, panel, "conversations");

/// 对话详情的"关联任务"数据:任务列表加项目的全部工作时段。
struct ServiceTodoSource(std::sync::Arc<dyn dozer_services::TodoService>);
impl dozer_panel_conversations::adapter::ConversationTodoSource for ServiceTodoSource {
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
    > {
        Box::pin(async move {
            let todos = self.0.list_todos(project_id).await?;
            // 旧 dozerd 不认识时段请求:按没有时段处理,总结指向的任务照样能列。
            let intervals = self
                .0
                .list_project_work_intervals(project_id)
                .await
                .unwrap_or_else(|error| {
                    dozer_core::log_warn!(LOG, %error, project_id, "读取任务工作时段失败");
                    Vec::new()
                });
            Ok((todos, intervals))
        })
    }
}

pub(crate) fn update_ctx<'a>(
    project_id: i64,
    path: &'a Path,
    services: &'a dozer_services::Services,
    handle: &'a tokio::runtime::Handle,
    locale: &'a str,
) -> UpdateCtx<'a> {
    UpdateCtx {
        project_id,
        project_path: path,
        conversation: &services.conversation,
        summary: &services.summary,
        handle,
        caps: ConversationsCapabilities {
            open_linked_todo: crate::panel_registry::link_targets().todo,
            ..ConversationsCapabilities::all()
        },
        locale,
        now_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
        format_time: &dozer_panel_todo::format_todo_datetime,
        agent_color: &agent_color_hex,
        todos: Some(std::sync::Arc::new(ServiceTodoSource(
            services.todo.clone(),
        ))),
    }
}
impl App {
    pub(crate) fn conversations_message(&mut self, project_id: Option<i64>, msg: Message) {
        match msg {
            Message::Hover(hover, h) => {
                self.set_hover(hover_id(hover), h);
                return;
            }
            Message::TextInputMenuOpen(target) => {
                self.update(AppMessage::TextInputMenuOpen(crate::app::TextInputTarget {
                    id: target.id,
                    secure: target.secure,
                }));
                return;
            }
            _ => {}
        }
        let locale = self.locale.active_locale().to_owned();
        let target = project_id.or_else(|| msg.result_project());
        let apply = move |ws: &mut crate::workspace::Workspace, io: &crate::workspace::ShellIo| {
            let Some(project) = ws.project.as_ref() else {
                return;
            };
            let services = crate::host_adapters::services::services_for(&io.client);
            let ctx = update_ctx(
                project.id,
                Path::new(&project.path),
                &services,
                &io.handle,
                &locale,
            );
            let proxy = io.proxy.clone();
            dozer_panel_conversations::update::update(
                &mut ws.conversations,
                msg,
                &ctx,
                move |message| {
                    let _ = proxy.send_event(AppMessage::Conversations(message));
                },
            );
        };
        if let Some(id) = target {
            self.with_project(id, apply);
        } else {
            self.with_focused_project(apply);
        }
        self.drain_conversations_requests();
        if let Some(id) = target.or(self.active_project_id) {
            self.restore_and_remember_conversation(id);
        }
    }

    /// 列表到了而没打开任何会话时,打开上次那条(或第一条);并记下现在打开的。
    fn restore_and_remember_conversation(&mut self, project_id: i64) {
        let remembered = self.last_selection.get(project_id).conversation;
        let mut open = None;
        let mut current = None;
        self.with_project(project_id, |ws, _io| {
            current = ws
                .conversations
                .current_conversation_id()
                .map(str::to_owned);
            if current.is_some() {
                return;
            }
            open = ws.conversations.sessions().and_then(|rows| {
                rows.iter()
                    .find(|row| Some(&row.conversation_id) == remembered.as_ref())
                    .or_else(|| rows.first())
                    .map(|row| (row.conversation_id.clone(), row.agent))
            });
        });
        if let Some((conversation_id, agent)) = open {
            self.conversations_message(
                Some(project_id),
                Message::SessionOpen(conversation_id, agent),
            );
        } else if let Some(id) = current {
            self.last_selection
                .update(project_id, |s| s.conversation = Some(id));
        }
    }
    fn drain_conversations_requests(&mut self) {
        let Some(project_id) = self.active_project_id else {
            return;
        };
        let Some(ws) = self.active_workspace_mut() else {
            return;
        };
        let requests = ws.conversations.take_requests();
        for request in requests {
            match request {
                ConversationsRequest::ShowAgentFilter {
                    at,
                    current,
                    present,
                } => {
                    #[cfg(target_os = "macos")]
                    {
                        let items =
                            agent_picker_items_for(current, &present, self.locale.active_locale());
                        if let Some(msg) = self.menu_show(items, at) {
                            self.update(AppMessage::Conversations(msg));
                        }
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        let _ = (at, current, present);
                        if let Some(ws) = self.active_workspace_mut() {
                            ws.conversations.set_agent_picker_open(true);
                        }
                    }
                }
                ConversationsRequest::RestoreConversation {
                    conversation_id,
                    agent,
                } => self.restore_conversation(project_id, conversation_id, agent),
                ConversationsRequest::OpenTodo(todo_id) => self.todo_detail_open_by_id(todo_id),
            }
        }
    }

    /// 恢复历史会话:若同一会话已在某 agent 页签里运行,直接切到该页签;否则
    /// 在当前项目目录下新开一个 agent 页签并执行该 agent 的恢复命令,然后切到
    /// Agent 面板。
    pub(crate) fn restore_conversation(
        &mut self,
        project_id: i64,
        conversation_id: String,
        agent: AgentKind,
    ) {
        if dozer_panel_agent::launch::conversation_resume_command(agent, &conversation_id).is_none()
        {
            return;
        }
        let mut shown = false;
        self.with_project(project_id, |ws, io| {
            if let Some(idx) = ws.agent.restored_tab_index(&conversation_id) {
                ws.agent.active = idx;
                shown = true;
                return;
            }
            if ws.agent.restore_pending(&conversation_id) {
                shown = true;
                return;
            }
            let launch = PickerLaunch::Resume {
                agent,
                conversation_id: conversation_id.clone(),
            };
            if let Some(tab_id) = ws.spawn_new_tab(io, launch, None) {
                ws.agent.mark_restored_tab(tab_id, conversation_id.clone());
                shown = true;
            }
        });
        if shown {
            self.show_panel(PanelKind::Agent);
        }
    }
}
#[cfg(target_os = "macos")]
fn agent_picker_items_for(
    current: Option<AgentKind>,
    agents: &[AgentKind],
    locale: &str,
) -> Vec<crate::chrome::native_menu::Item<Message>> {
    use crate::chrome::native_menu::Item;
    let gold = byteui::theme::color::current().gold;
    let body = byteui::theme::color::current().body;
    let mut items: Vec<Item<Message>> = Vec::new();
    let is_all_current = current.is_none();
    items.push(Item::Entry {
        icon: None,
        icon_color: None,
        label: dozer_panel_conversations::i18n::t("filter.all", "All", locale),
        color: if is_all_current { gold } else { body },
        enabled: !is_all_current,
        msg: Message::AgentFilterSelect(None),
    });
    for &agent in agents {
        let is_current = current == Some(agent);
        items.push(Item::Entry {
            icon: Some(agent_icon(agent)),
            icon_color: Some(agent_dot_color(agent)),
            label: agent.label().into(),
            color: if is_current { gold } else { body },
            enabled: !is_current,
            msg: Message::AgentFilterSelect(Some(agent)),
        });
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    #[test]
    fn agent_picker_items_all_entry_enabled_only_when_a_filter_is_set() {
        let no_filter = None;
        let all_enabled = |current: &Option<AgentKind>| match &agent_picker_items_for(
            *current,
            &[AgentKind::Claude],
            "en",
        )[0]
        {
            crate::chrome::native_menu::Item::Entry { enabled, .. } => *enabled,
            crate::chrome::native_menu::Item::Separator => panic!("expected entry"),
        };
        assert!(!all_enabled(&no_filter), "已经是'全部'时该项自身该锁定");

        let with_filter = Some(AgentKind::Claude);
        assert!(all_enabled(&with_filter), "筛了某个 agent 时'全部'项该可点");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn agent_picker_items_locks_currently_selected_agent() {
        let items = agent_picker_items_for(
            Some(AgentKind::Claude),
            &[AgentKind::Claude, AgentKind::Opencode],
            "en",
        );
        // items[0] = "全部",之后按 conversation_agents_present 的稳定顺序
        // (Claude 先于 Opencode)排列。
        let enabled_at = |i: usize| match &items[i] {
            crate::chrome::native_menu::Item::Entry { enabled, .. } => *enabled,
            crate::chrome::native_menu::Item::Separator => panic!("expected entry"),
        };
        assert!(!enabled_at(1), "当前选中的 Claude 该锁定");
        assert!(enabled_at(2), "未选中的 Opencode 该可点");
    }
}
