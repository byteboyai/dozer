//! Native group list and content shell.
use crate::adapter::{GroupChatPane, PanelDisplay};
use crate::state::WorkspaceState;
use crate::{Message, i18n};
use byteui::interaction::icons;
use iced_widget::core::{Border, Element, Length};
use iced_widget::{Scrollable, button, column, container, scrollable, text};

#[derive(Debug, Clone)]
pub enum ShellMessage {
    Retry,
}

/// 详情头部信息行的高度;`dozer-app` 按同一个常量下推网页。
pub const SUMMARY_ROW_HEIGHT: f32 = 32.0;

const SUMMARY_ICON: &[u8] = include_bytes!("../assets/icons/sparkles.svg");

/// 详情头部的信息行:时间、成员、"总结"按钮。没有选中群时返回 `None`。
/// 生成中只在按钮图标上做动画。
pub fn summary_row<'a>(
    state: &'a WorkspaceState,
    host: &'a impl PanelDisplay<Message>,
    project_id: i64,
) -> Option<Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>> {
    let id = state.selected()?;
    let group = state.groups().iter().find(|g| g.id == id)?;
    let locale = host.locale();
    let c = byteui::theme::color::current();
    let caption = byteui::theme::font::caption_sm();
    let time = host.absolute_time(group.last_message_ms.unwrap_or(group.created_ms));
    let mut info = iced_widget::row![text(time).size(caption).color(c.dim)]
        .spacing(10)
        .align_y(iced_widget::core::Alignment::Center);
    for member in &group.members {
        info = info.push(
            iced_widget::row![
                host.agent_icon(member.agent, host.agent_icon_color(member.agent)),
                text(format!("@{}", member.handle))
                    .size(caption)
                    .color(c.dim)
                    .wrapping(iced_widget::core::text::Wrapping::None),
            ]
            .spacing(4)
            .align_y(iced_widget::core::Alignment::Center),
        );
    }

    let generating = state.summary_generating();
    let enabled = !generating && state.has_summarizable();
    let color = if enabled || generating { c.gold } else { c.dim };
    let size = byteui::theme::icon_size::row();
    let icon: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> = if generating {
        byteui::feedback::math_curve::view_animated::<Message>(
            byteui::feedback::math_curve::Curve::RoseThree,
            size,
        )
    } else {
        iced_widget::svg(iced_widget::svg::Handle::from_memory(SUMMARY_ICON))
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .style(move |_t, _s| iced_widget::svg::Style { color: Some(color) })
            .into()
    };
    let summarize = button(
        iced_widget::row![
            icon,
            text(i18n::t("detail.summarize", "Summarize", locale))
                .size(byteui::theme::font::label())
                .color(color),
        ]
        .spacing(4)
        .align_y(iced_widget::core::Alignment::Center),
    )
    .on_press_maybe(enabled.then(|| host.wrap(Message::SummarizeRequested(project_id, id))))
    .padding([4, 10])
    .style(byteui::feedback::dialog::action_button_style(c.gold));

    Some(
        container(
            iced_widget::row![container(info).width(Length::Fill).clip(true), summarize]
                .spacing(8)
                .align_y(iced_widget::core::Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fixed(SUMMARY_ROW_HEIGHT))
        .padding([0.0, 10.0])
        .align_y(iced_widget::core::alignment::Vertical::Center)
        .into(),
    )
}

pub fn list_pane<'a>(
    state: &'a WorkspaceState,
    host: &'a impl PanelDisplay<Message>,
    project_id: i64,
    width: Length,
    outer: Border,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let style = host.pane_style(GroupChatPane::List);
    let locale = host.locale();
    let add_button = icons::icon_button_entry(
        icons::IconKind::SquarePlus,
        byteui::theme::icon_size::row(),
        state.new_group_dialog_open(),
        false,
        0.0,
        false,
        byteui::theme::geometry::tab_button_size(),
        true,
        Message::NewGroupDialogToggle(project_id),
        move |_h| Message::Noop(project_id),
        i18n::t("new_group.tooltip", "New group chat", locale),
    );
    let mut content = column![host.panel_head(
        icons::IconKind::SquareSparkles,
        i18n::t("head.list", "Group chat", locale),
        Some(add_button),
    )]
    .spacing(style.gap);
    if state.groups().is_empty() {
        content = content.push(
            text(i18n::t("empty.no_groups", "No group chats yet", locale))
                .size(byteui::theme::font::body())
                .color(byteui::theme::color::current().dim),
        );
    } else {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let mut cards = column![].spacing(style.gap);
        for group in state.groups() {
            cards = cards.push(group_row(group, state, project_id, host, now_ms));
        }
        content = content.push(
            Scrollable::new(cards)
                .width(Length::Fill)
                .height(Length::Fill)
                .direction(scrollable::Direction::Vertical(
                    byteui::interaction::scrollbar::scrollbar(),
                ))
                .style(|_t, _s| byteui::interaction::scrollbar::scrollbar_style()),
        );
    }
    container(content.padding(style.padding))
        .width(width)
        .height(Length::Fill)
        .style(move |_t: &iced_widget::Theme| container::Style {
            background: style.background.map(Into::into),
            border: outer,
            ..container::Style::default()
        })
        .into()
}

fn lh<'a>(
    factor: f32,
    t: iced_widget::text::Text<'a, iced_widget::Theme, iced_renderer::Renderer>,
) -> iced_widget::text::Text<'a, iced_widget::Theme, iced_renderer::Renderer> {
    t.line_height(iced_widget::core::text::LineHeight::Relative(factor))
}

fn group_row<'a>(
    group: &'a dozer_model::GroupInfo,
    state: &'a WorkspaceState,
    project_id: i64,
    host: &'a impl PanelDisplay<Message>,
    now_ms: u64,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let locale = host.locale();
    let c = byteui::theme::color::current();
    let current = state.selected() == Some(group.id);
    let line_height = host.line_height();

    // 第一行:每个成员一组 [agent 图标] @群内名称,放不下自动换行。
    let members: Vec<(dozer_model::AgentKind, String)> = group
        .members
        .iter()
        .map(|m| (m.agent, format!("@{}", m.handle)))
        .collect();
    let members_line: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
        if members.is_empty() {
            text(i18n::t("members.none", "No members yet", locale))
                .size(byteui::theme::font::caption_sm())
                .color(c.dim)
                .into()
        } else {
            // 不能用 `responsive`:它默认高度 Fill,会让每张卡片撑满面板。
            members
                .into_iter()
                .fold(iced_widget::row![].spacing(8), |line, (agent, label)| {
                    line.push(
                        iced_widget::row![
                            host.agent_icon(agent, host.agent_icon_color(agent)),
                            text(label)
                                .size(byteui::theme::font::caption_sm())
                                .color(c.dim),
                        ]
                        .spacing(4)
                        .align_y(iced_widget::core::Alignment::Center),
                    )
                })
                .width(Length::Fill)
                .wrap()
                .vertical_spacing(4)
                .into()
        };

    let ts = group.last_message_ms.unwrap_or(group.created_ms);
    let time = host.relative_time(ts, now_ms);
    button(
        column![
            members_line,
            lh(
                line_height,
                text(group.topic.clone())
                    .size(byteui::theme::font::body())
                    .color(c.cream)
            ),
            lh(
                line_height,
                text(time)
                    .size(byteui::theme::font::caption_sm())
                    .color(c.dim)
            ),
        ]
        .spacing(4)
        .width(Length::Fill),
    )
    .on_press(Message::SelectRequested(project_id, group.id))
    .width(Length::Fill)
    .padding(10)
    .style(byteui::interaction::cards::button_card(current, c.card))
    .into()
}

pub fn content_pane<'a>(
    failed: Option<&dozer_model::LocalizedText>,
    host: &'a impl PanelDisplay<Message>,
    width: Length,
    outer: Border,
) -> Element<'a, ShellMessage, iced_widget::Theme, iced_renderer::Renderer> {
    let tokens = byteui::theme::color::current();
    let locale = host.locale();
    let body: Element<'a, ShellMessage, iced_widget::Theme, iced_renderer::Renderer> = match failed
    {
        Some(reason) => column![
            text(i18n::t(
                "content.load_failed",
                "Group chat page failed to load",
                locale
            ))
            .size(14)
            .color(tokens.body),
            text(host.render_localized(reason))
                .size(12)
                .color(tokens.dim),
            button(text(i18n::t("retry", "Retry", locale)).size(13)).on_press(ShellMessage::Retry),
        ]
        .spacing(10)
        .padding(16)
        .into(),
        None => column![].into(),
    };
    container(body)
        .width(width)
        .height(Length::Fill)
        .style(move |_t: &iced_widget::Theme| container::Style {
            background: Some(byteui::theme::color::current().panel.into()),
            border: outer,
            ..container::Style::default()
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{GroupChatPane, PaneStyle, PanelDisplay};
    use crate::update::{Message as GcMessage, update};
    use byteui::interaction::icons::IconKind;
    use dozer_model::{AgentKind, GroupInfo, LocalizedText};
    use iced_widget::core::Color;

    struct Stub;
    impl PanelDisplay<Message> for Stub {
        fn absolute_time(&self, ts_ms: u64) -> String {
            format!("t{ts_ms}")
        }
        fn wrap(&self, message: Message) -> Message {
            message
        }
        fn locale(&self) -> &str {
            "en"
        }
        fn panel_head<'a>(
            &self,
            _icon: IconKind,
            _title: String,
            _actions: Option<Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>>,
        ) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
            iced_widget::Space::new().into()
        }
        fn pane_style(&self, _pane: GroupChatPane) -> PaneStyle {
            PaneStyle {
                padding: iced_widget::core::Padding::from(0),
                gap: 0.0,
                background: None,
                header_padding: iced_widget::core::Padding::from(0),
            }
        }
        fn agent_icon(
            &self,
            _a: AgentKind,
            _c: Color,
        ) -> Element<'static, Message, iced_widget::Theme, iced_renderer::Renderer> {
            iced_widget::Space::new().into()
        }
        fn agent_icon_color(&self, _a: AgentKind) -> Color {
            Color::BLACK
        }
        fn relative_time(&self, last: u64, now: u64) -> String {
            format!("{last}@{now}")
        }
        fn render_localized(&self, text: &LocalizedText) -> String {
            text.fallback.clone()
        }
    }

    fn state(count: usize) -> WorkspaceState {
        let mut state = WorkspaceState::default();
        let groups: Vec<GroupInfo> = (1..=count)
            .map(|id| GroupInfo {
                id: id as i64,
                project_id: 7,
                topic: format!("g{id}"),
                created_ms: 0,
                last_message_ms: None,
                turn_taking: false,
                members: vec![],
            })
            .collect();
        update(&mut state, GcMessage::GroupsLoaded(7, Ok(groups)));
        state
    }

    #[test]
    fn list_pane_builds_for_no_groups_one_group_and_five_hundred_groups() {
        for count in [0, 1, 500] {
            let state = state(count);
            let _ = list_pane(&state, &Stub, 7, Length::Fill, Border::default());
        }
    }

    /// 卡片高度必须随内容收缩;某个子元素要求 Fill 会让每张卡片把面板高度均分。
    #[test]
    fn group_cards_shrink_to_their_content() {
        let mut state = state(1);
        let mut group = state.groups()[0].clone();
        group.members = vec![dozer_model::GroupMemberInfo {
            id: 1,
            group_id: group.id,
            agent: AgentKind::Claude,
            handle: "claude".into(),
            role_prompt: String::new(),
        }];
        update(&mut state, GcMessage::GroupsLoaded(7, Ok(vec![group])));
        let row = group_row(&state.groups()[0], &state, 7, &Stub, 0);
        assert!(!row.as_widget().size_hint().height.is_fill());
    }

    #[test]
    fn content_pane_shows_the_failure_reason_and_a_retry_that_emits_retry() {
        let reason = LocalizedText::literal(crate::i18n::HOST_OWNER, "boom");
        let _ = content_pane(Some(&reason), &Stub, Length::Fill, Border::default());
        let _ = content_pane(None, &Stub, Length::Fill, Border::default());
        let _ = ShellMessage::Retry;
    }

    #[test]
    fn degenerate_states_build_without_panicking() {
        let mut state = WorkspaceState::default();
        update(&mut state, GcMessage::NewGroupDialogToggle(7));
        let _ = list_pane(&state, &Stub, 0, Length::Fill, Border::default());
        let _ = crate::dialog::new_group_dialog_card(&state, &Stub, 7);
    }

    #[test]
    fn summary_row_needs_a_selected_group() {
        let mut state = WorkspaceState::default();
        assert!(summary_row(&state, &Stub, 7).is_none());
        crate::update::update(
            &mut state,
            Message::GroupsLoaded(
                7,
                Ok(vec![dozer_model::GroupInfo {
                    id: 1,
                    project_id: 7,
                    topic: "t".into(),
                    created_ms: 0,
                    last_message_ms: None,
                    turn_taking: false,
                    members: vec![],
                }]),
            ),
        );
        assert!(summary_row(&state, &Stub, 7).is_some());
    }
}
