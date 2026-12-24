//! 会话总结的原生 iced 区域:位于标题栏下方、对话内容(webview)上方。
//!
//! 总结区高度由 [`summary_area_height`] 纯函数按可用宽高估算,面板视图与
//! `dozer-app` 的 webview 摆位共用同一个结果,保证原生子视图不会盖住总结区;
//! 区内正文可滚动,内容少时随估算高度收缩,最大约为面板高度的三分之一。

use crate::{Message, adapter::*, i18n::t, snapshot::ReviewView, state::WorkspaceState};
use iced_widget::core::{Border, Element, Length};
use iced_widget::{Scrollable, button, column, container, row, scrollable, text};

const PAD_X: f32 = 10.0;
const PAD_Y: f32 = 8.0;
const GAP: f32 = 6.0;
/// 总结区底部分隔线高度。
const DIVIDER_H: f32 = 1.0;
const BUTTON_H: f32 = 28.0;
const LOADER_H: f32 = 24.0;
const LOADER_SIZE: f32 = 22.0;
/// 折叠/展开入口行的高度。
const TOGGLE_H: f32 = 22.0;

/// 总结区的布局结果:高度、是否需要折叠/展开入口、展开后是否滚动。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SummaryLayout {
    /// 总结区最终高度(含分隔线)。
    pub height: f32,
    /// 全部内容放得下折叠上限(面板三分之一)时不显示展开/收起入口。
    pub toggle: bool,
    /// 实际按"展开"渲染(内容放得下折叠上限但标记了展开时按内容自然高度)。
    pub expanded: bool,
    /// 只有展开后内容超过整个面板高度时才允许滚动。
    pub scroll: bool,
}

fn has_summary(rv: &ReviewView) -> bool {
    rv.summary_text
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
}

fn visible(
    state: &WorkspaceState,
    caps: ConversationsCapabilities,
    can_restore: bool,
) -> Option<&ReviewView> {
    let rv = state.review.as_ref()?;
    let show = caps.summaries || has_summary(rv) || can_restore;
    show.then_some(rv)
}

/// 文本宽度估算(逻辑像素):ASCII 按 0.55em,CJK/全角按 1em。
fn text_width(s: &str, size: f32) -> f32 {
    s.chars()
        .map(|c| {
            if c == '\t' {
                4.0 * 0.55
            } else if c.is_ascii() {
                if c.is_whitespace() { 0.33 } else { 0.55 }
            } else {
                1.0
            }
        })
        .sum::<f32>()
        * size
}

fn wrapped_lines(s: &str, width: f32, size: f32) -> usize {
    let width = width.max(40.0);
    s.split('\n')
        .map(|line| ((text_width(line, size) / width).ceil() as usize).max(1))
        .sum()
}

fn text_height(s: &str, width: f32, size: f32) -> f32 {
    // 1.5 倍行高留一点余量,避免固定区块被压扁。
    wrapped_lines(s, width, size) as f32 * size * 1.5
}

fn markdown_height(s: &str, width: f32, size: f32) -> f32 {
    let line_h = size * 1.5;
    let mut total = 0.0;
    let mut in_code = false;
    for line in s.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            total += line_h * 0.6;
            continue;
        }
        if in_code {
            total += line_h;
            continue;
        }
        if trimmed.is_empty() {
            total += line_h * 0.45;
            continue;
        }
        let lines = wrapped_lines(trimmed, width, size);
        let scale = if trimmed.starts_with('#') { 1.25 } else { 1.0 };
        total += lines as f32 * line_h * scale + line_h * 0.25;
    }
    total
}

/// 未按折叠上限裁剪前的内容自然高度(含上下内边距、各区块间距与分隔线)。
fn summary_content_height(
    state: &WorkspaceState,
    caps: ConversationsCapabilities,
    locale: &str,
    content_width: f32,
    can_restore: bool,
) -> Option<f32> {
    let rv = visible(state, caps, can_restore)?;
    let width = (content_width - 2.0 * PAD_X).max(40.0);
    let body_size = byteui::theme::font::body() as f32;
    let caption_size = byteui::theme::font::caption_sm() as f32;
    let label_size = byteui::theme::font::label() as f32;

    let mut sections = 0usize;
    let mut total = 2.0 * PAD_Y;

    // 头部:标题 + 时间。
    let title = rv
        .summary_title
        .as_deref()
        .map(|s| text_height(s, width, body_size))
        .unwrap_or(0.0);
    let time = rv
        .summary_time
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| text_height(s, width, caption_size))
        .unwrap_or(0.0);
    let header = title + if title > 0.0 && time > 0.0 { 2.0 } else { 0.0 } + time;
    if header > 0.0 {
        sections += 1;
        total += header;
    }

    // 正文(有总结)或空态提示。
    let cid = state.current_conversation_id().unwrap_or("");
    if has_summary(rv) {
        sections += 1;
        total += markdown_height(rv.summary_text.as_deref().unwrap_or(""), width, body_size)
            .max(body_size * 1.5);
    } else if caps.summaries {
        sections += 1;
        let hint = t(
            "summary.empty",
            "No summary has been generated for this conversation yet",
            locale,
        );
        total += text_height(&hint, width, body_size);
    }

    // 生成中的加载动画行。
    if caps.summaries && state.summary_generating(cid) {
        sections += 1;
        total += text_height(
            &t("summary.generating", "Generating summary…", locale),
            width - LOADER_SIZE - 8.0,
            label_size,
        )
        .max(LOADER_H);
    }

    // 失败原因。
    if let Some(error) = state.summary_error(cid) {
        sections += 1;
        let text = crate::i18n::render(error, locale);
        total += text_height(&text, width, caption_size);
    }

    // 右下角按钮行(恢复会话 / 生成总结同排)。
    if caps.summaries || can_restore {
        sections += 1;
        total += BUTTON_H;
    }

    if sections > 1 {
        total += GAP * (sections - 1) as f32;
    }
    total += DIVIDER_H;
    Some(total)
}

/// 计算总结区布局:
/// - **折叠(默认)**:高度不超过面板可用高度的三分之一,放不下的内容截断且不出
///   滚动条;需要时在底部显示"展开"入口。
/// - **展开**:显示全部内容,最高可占满整个面板高度;入口变为"收起";只有内容
///   超过整个面板高度时才在正文区滚动。
/// - 内容本来就在折叠上限内放得下时:不显示展开入口,高度就是内容自然高度。
pub(crate) fn summary_layout(
    state: &WorkspaceState,
    caps: ConversationsCapabilities,
    locale: &str,
    content_width: f32,
    content_height: f32,
    can_restore: bool,
) -> SummaryLayout {
    let hidden = SummaryLayout {
        height: 0.0,
        toggle: false,
        expanded: false,
        scroll: false,
    };
    if state.review.is_none() || content_width <= 0.0 || content_height <= 0.0 {
        return hidden;
    }
    let Some(base) = summary_content_height(state, caps, locale, content_width, can_restore) else {
        return hidden;
    };
    let max_collapsed = content_height / 3.0;
    if base <= max_collapsed {
        // 内容本来就放得下:不显示展开入口,也不裁剪。
        return SummaryLayout {
            height: base.max(0.0),
            toggle: false,
            expanded: false,
            scroll: false,
        };
    }
    let needed = base + GAP + TOGGLE_H;
    if state.summary_expanded() {
        if needed <= content_height {
            SummaryLayout {
                height: needed,
                toggle: true,
                expanded: true,
                scroll: false,
            }
        } else {
            SummaryLayout {
                height: content_height,
                toggle: true,
                expanded: true,
                scroll: true,
            }
        }
    } else {
        SummaryLayout {
            height: max_collapsed,
            toggle: true,
            expanded: false,
            scroll: false,
        }
    }
}

/// 总结区高度(逻辑像素)。`caps.summaries` 为假且没有总结时返回 0(整块隐藏)。
/// 折叠时最大约为可用内容高度的三分之一,展开时最高占满整个面板高度。
pub fn summary_area_height(
    state: &WorkspaceState,
    caps: ConversationsCapabilities,
    locale: &str,
    content_width: f32,
    content_height: f32,
    can_restore: bool,
) -> f32 {
    summary_layout(
        state,
        caps,
        locale,
        content_width,
        content_height,
        can_restore,
    )
    .height
}

struct SummaryMarkdownViewer;

impl<'a> iced_widget::markdown::Viewer<'a, Message, iced_widget::Theme, iced_renderer::Renderer>
    for SummaryMarkdownViewer
{
    fn on_link_click(_url: iced_widget::markdown::Uri) -> Message {
        Message::SummaryLinkIgnored
    }

    fn heading(
        &self,
        settings: iced_widget::markdown::Settings,
        level: &'a iced_widget::markdown::HeadingLevel,
        text: &'a iced_widget::markdown::Text,
        index: usize,
    ) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
        let colors = byteui::theme::color::current();
        container(iced_widget::markdown::heading(
            settings,
            level,
            text,
            index,
            Self::on_link_click,
        ))
        .style(move |_t| container::Style {
            text_color: Some(colors.cream),
            ..container::Style::default()
        })
        .into()
    }

    fn code_block(
        &self,
        settings: iced_widget::markdown::Settings,
        _language: Option<&'a str>,
        _code: &'a str,
        lines: &'a [iced_widget::markdown::Text],
    ) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
        let colors = byteui::theme::color::current();
        container(iced_widget::markdown::code_block(
            settings,
            lines,
            Self::on_link_click,
        ))
        .style(move |_t| container::Style {
            background: Some(colors.card.into()),
            border: Border {
                color: colors.border,
                width: 1.0,
                radius: 6.0.into(),
            },
            text_color: Some(colors.body),
            ..container::Style::default()
        })
        .into()
    }
}

fn markdown_body(
    items: &[iced_widget::markdown::Item],
) -> Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let colors = byteui::theme::color::current();
    let mut style = iced_widget::markdown::Style::from_palette(iced_widget::Theme::Dark.palette());
    // 中文用系统默认字体(只有编辑器/终端用等宽)。
    style.font = iced_widget::core::Font::default();
    style.inline_code_font = iced_widget::core::Font::default();
    style.code_block_font = iced_widget::core::Font::default();
    style.inline_code_color = colors.cream;
    style.inline_code_highlight = iced_widget::markdown::Highlight {
        background: colors.card.into(),
        border: Border {
            color: colors.border,
            width: 1.0,
            radius: 4.0.into(),
        },
    };
    style.link_color = colors.cyan;
    let settings =
        iced_widget::markdown::Settings::with_text_size(byteui::theme::font::body(), style);
    let body = iced_widget::markdown::view_with(items, settings, &SummaryMarkdownViewer);
    container(body)
        .width(Length::Fill)
        .style(move |_t| container::Style {
            text_color: Some(colors.body),
            ..container::Style::default()
        })
        .into()
}

fn action_button<'a, M: Clone + 'a>(
    label: String,
    color: iced_widget::core::Color,
    enabled: bool,
    msg: Option<M>,
) -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer> {
    let label_color = if enabled {
        color
    } else {
        byteui::theme::color::current().dim
    };
    button(
        text(label)
            .size(byteui::theme::font::label())
            .color(label_color),
    )
    .on_press_maybe(msg)
    .padding([5, 10])
    .style(byteui::feedback::dialog::action_button_style(color))
    .into()
}

/// 原生总结区。没有可显示内容(无会话详述,或不支持生成且没有总结)时返回 `None`。
pub fn summary_area<'a, M: Clone + 'a>(
    state: &'a WorkspaceState,
    app: &'a impl PanelDisplay<M>,
    caps: ConversationsCapabilities,
) -> Option<Element<'a, M, iced_widget::Theme, iced_renderer::Renderer>> {
    let rv = state.review.as_ref()?;
    let cid = state.current_conversation_id().unwrap_or("");
    let can_restore = app.supports_conversation_restore(rv.agent, cid);
    let rv = visible(state, caps, can_restore)?;
    let (content_w, content_h) = app.conversation_content_size().unwrap_or((0.0, 0.0));
    let layout = summary_layout(state, caps, app.locale(), content_w, content_h, can_restore);
    let height = layout.height;
    if height <= 0.0 {
        return None;
    }
    let locale = app.locale();
    let colors = byteui::theme::color::current();
    let generating = state.summary_generating(cid);
    let has_summary = has_summary(rv);

    let mut inner: iced_widget::Column<'a, M, iced_widget::Theme, iced_renderer::Renderer> =
        column![].spacing(GAP).width(Length::Fill);

    // 标题 + 时间。
    let mut head: iced_widget::Column<'a, M, iced_widget::Theme, iced_renderer::Renderer> =
        column![].spacing(2).width(Length::Fill);
    let mut has_head = false;
    if let Some(title) = rv.summary_title.as_deref().filter(|s| !s.is_empty()) {
        head = head.push(
            text(title)
                .size(byteui::theme::font::body())
                .color(colors.cream)
                .width(Length::Fill),
        );
        has_head = true;
    }
    if let Some(time) = rv.summary_time.as_deref().filter(|s| !s.is_empty()) {
        head = head.push(
            text(time)
                .size(byteui::theme::font::caption_sm())
                .color(colors.dim),
        );
        has_head = true;
    }
    if has_head {
        inner = inner.push(head);
    }

    // 正文或空态提示。折叠时不滚动(超出部分直接截断);只有展开后内容仍
    // 超过整个面板高度时才在正文区滚动。
    if has_summary {
        let body = markdown_body(&state.summary_markdown).map(|m| app.wrap(m));
        if layout.scroll {
            let scroll = Scrollable::new(body)
                .width(Length::Fill)
                .height(Length::Fill)
                .direction(scrollable::Direction::Vertical(
                    byteui::interaction::scrollbar::scrollbar(),
                ))
                .style(|_t, _s| byteui::interaction::scrollbar::scrollbar_style());
            inner = inner.push(container(scroll).width(Length::Fill).height(Length::Fill));
        } else {
            inner = inner.push(
                container(body)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .clip(true),
            );
        }
    } else {
        inner = inner.push(
            container(
                text(t(
                    "summary.empty",
                    "No summary has been generated for this conversation yet",
                    locale,
                ))
                .size(byteui::theme::font::body())
                .color(colors.dim),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(iced_widget::core::alignment::Vertical::Top),
        );
    }

    if caps.summaries && generating {
        let loading = row![
            byteui::feedback::math_curve::view_animated::<M>(
                byteui::feedback::math_curve::Curve::RoseThree,
                LOADER_SIZE,
            ),
            text(t("summary.generating", "Generating summary…", locale))
                .size(byteui::theme::font::label())
                .color(colors.gold),
        ]
        .spacing(8)
        .align_y(iced_widget::core::Alignment::Center);
        inner = inner.push(loading);
    }

    if let Some(error) = state.summary_error(cid) {
        inner = inner.push(
            text(crate::i18n::render(error, locale))
                .size(byteui::theme::font::caption_sm())
                .color(colors.red),
        );
    }

    if caps.summaries || can_restore {
        let mut actions = row![iced_widget::space::horizontal()]
            .width(Length::Fill)
            .align_y(iced_widget::core::Alignment::Center)
            .spacing(6);
        if can_restore {
            actions = actions.push(action_button(
                t("restore_conversation", "Restore session", locale),
                colors.gold,
                true,
                Some(app.wrap(Message::RestoreConversation(cid.to_string(), rv.agent))),
            ));
        }
        if caps.summaries {
            let label = if generating {
                t("generating", "Generating…", locale)
            } else {
                t("generate_summary", "Generate Summary", locale)
            };
            // 生成中不可点;不调用 `wrap` 以免仍生成可触发消息。
            let msg = if generating {
                None
            } else {
                Some(app.wrap(Message::SummaryGenerate(cid.to_string(), rv.agent)))
            };
            actions = actions.push(action_button(label, colors.gold, !generating, msg));
        }
        inner = inner.push(
            container(actions)
                .width(Length::Fill)
                .height(Length::Fixed(BUTTON_H))
                .align_y(iced_widget::core::Alignment::Center),
        );
    }

    // 内容超过折叠上限时底部给"展开/收起"入口(内容本来就放得下时不显示)。
    if layout.toggle {
        let (key, fallback) = if layout.expanded {
            ("summary.collapse", "Collapse")
        } else {
            ("summary.expand", "Expand")
        };
        let toggle = button(
            text(t(key, fallback, locale))
                .size(byteui::theme::font::caption())
                .color(colors.gold),
        )
        .on_press(app.wrap(Message::SummaryToggleExpand))
        .padding([2, 6])
        .style(byteui::feedback::dialog::action_button_style(colors.gold));
        inner = inner.push(
            container(toggle)
                .width(Length::Fill)
                .height(Length::Fixed(TOGGLE_H))
                .align_y(iced_widget::core::Alignment::Center),
        );
    }

    let body = container(inner)
        .width(Length::Fill)
        .height(Length::Fixed((height - DIVIDER_H).max(0.0)))
        .padding([PAD_Y, PAD_X]);
    let divider = container(iced_widget::Space::new())
        .width(Length::Fill)
        .height(Length::Fixed(DIVIDER_H))
        .style(move |_t: &iced_widget::Theme| container::Style {
            background: Some(colors.border.into()),
            ..container::Style::default()
        });
    Some(
        column![body, divider]
            .width(Length::Fill)
            .height(Length::Fixed(height))
            .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::ReviewEntry;
    use crate::snapshot::ReviewSource;
    use dozer_model::AgentKind;

    fn state(summary: Option<&str>, title: &str) -> WorkspaceState {
        let mut state = WorkspaceState {
            review: Some(ReviewView {
                source: ReviewSource::Conversation("c1".into()),
                entries: vec![ReviewEntry::Human { text: "hi".into() }],
                error: None,
                agent: AgentKind::Claude,
                agent_color: None,
                nonce: 1,
                summary_title: Some(title.into()),
                summary_text: summary.map(str::to_string),
                summary_time: Some("3 分钟前".into()),
                loaded_nonce: Some(1),
            }),
            ..Default::default()
        };
        state.sync_summary_markdown();
        state
    }

    #[test]
    fn no_review_or_unsupported_without_summary_is_hidden() {
        assert_eq!(
            summary_area_height(
                &WorkspaceState::default(),
                ConversationsCapabilities::all(),
                "zh-CN",
                800.0,
                600.0,
                false,
            ),
            0.0
        );
        let empty = state(None, "标题");
        assert_eq!(
            summary_area_height(
                &empty,
                ConversationsCapabilities::default(),
                "zh-CN",
                800.0,
                600.0,
                false,
            ),
            0.0
        );
        assert!(
            summary_area_height(
                &empty,
                ConversationsCapabilities::all(),
                "zh-CN",
                800.0,
                600.0,
                false,
            ) > 0.0,
            "支持生成总结时即使没有总结也显示空态与按钮"
        );
        let has = state(Some("总结"), "标题");
        assert!(
            summary_area_height(
                &has,
                ConversationsCapabilities::default(),
                "zh-CN",
                800.0,
                600.0,
                false,
            ) > 0.0,
            "不支持生成但已有总结时仍显示总结正文"
        );
        assert_eq!(
            summary_area_height(
                &empty,
                ConversationsCapabilities::default(),
                "zh-CN",
                800.0,
                600.0,
                false,
            ),
            0.0
        );
        assert!(
            summary_area_height(
                &empty,
                ConversationsCapabilities::default(),
                "zh-CN",
                800.0,
                600.0,
                true,
            ) > 0.0,
            "可恢复会话时即使不支持生成且没有总结也显示按钮行"
        );
    }

    #[test]
    fn height_caps_at_one_third_and_scrolls_long_summaries() {
        let short = state(Some("一句话总结"), "标题");
        let long_text = "很长的总结。\n".repeat(200);
        let long = state(Some(&long_text), "标题");
        let short_h = summary_area_height(
            &short,
            ConversationsCapabilities::all(),
            "zh-CN",
            800.0,
            600.0,
            false,
        );
        let long_h = summary_area_height(
            &long,
            ConversationsCapabilities::all(),
            "zh-CN",
            800.0,
            600.0,
            false,
        );
        assert!(short_h > 0.0);
        assert!(long_h > short_h);
        assert!(long_h <= 600.0 / 3.0 + 0.01);
    }

    #[test]
    fn generating_and_error_sections_are_accounted_for() {
        let mut s = state(Some("总结"), "标题");
        let base = summary_area_height(
            &s,
            ConversationsCapabilities::all(),
            "zh-CN",
            800.0,
            600.0,
            false,
        );
        s.start_summary_generation("c1".into());
        let generating = summary_area_height(
            &s,
            ConversationsCapabilities::all(),
            "zh-CN",
            800.0,
            600.0,
            false,
        );
        assert!(generating > base);
        s.finish_summary_generation(
            "c1".into(),
            Err(crate::i18n::keyed("summary_failed", "⚠ 生成总结失败")),
        );
        let failed = summary_area_height(
            &s,
            ConversationsCapabilities::all(),
            "zh-CN",
            800.0,
            600.0,
            false,
        );
        assert!(failed > base);
    }

    #[test]
    fn collapsed_by_default_and_expand_shows_all_without_scroll_until_panel_height() {
        let long_text = "很长的总结。\n".repeat(15);
        let mut s = state(Some(&long_text), "标题");
        let (w, h) = (800.0, 600.0);
        let collapsed = summary_layout(&s, ConversationsCapabilities::all(), "zh-CN", w, h, false);
        assert!(collapsed.toggle, "超过折叠上限要有展开入口");
        assert!(!collapsed.expanded);
        assert!(!collapsed.scroll, "折叠时不允许滚动条");
        assert!(collapsed.height <= h / 3.0 + 0.01);

        s.summary_expanded = true;
        let expanded = summary_layout(&s, ConversationsCapabilities::all(), "zh-CN", w, h, false);
        assert!(expanded.toggle, "展开后入口变为收起");
        assert!(expanded.expanded);
        assert!(!expanded.scroll);
        assert!(expanded.height > collapsed.height);
        assert!(expanded.height <= h + 0.01);

        // 内容超过整个面板高度:展开后封顶到面板高度并允许正文滚动。
        let huge_text = "很长的总结。\n".repeat(300);
        let mut huge = state(Some(&huge_text), "标题");
        huge.summary_expanded = true;
        let huge_layout = summary_layout(
            &huge,
            ConversationsCapabilities::all(),
            "zh-CN",
            w,
            h,
            false,
        );
        assert!(huge_layout.expanded);
        assert!(huge_layout.scroll, "超过整个面板高度才允许滚动");
        assert!((huge_layout.height - h).abs() < 0.01);
    }

    #[test]
    fn short_summary_has_no_expand_entry_even_when_marked_expanded() {
        let mut s = state(Some("一句话总结"), "标题");
        s.summary_expanded = true;
        let layout = summary_layout(
            &s,
            ConversationsCapabilities::all(),
            "zh-CN",
            800.0,
            600.0,
            false,
        );
        assert!(!layout.toggle, "内容本来就放得下时不显示展开入口");
        assert!(!layout.expanded);
        assert!(!layout.scroll);
        assert!(layout.height > 0.0 && layout.height < 600.0 / 3.0);
    }

    #[test]
    fn sync_summary_markdown_parses_summary_text() {
        let s = state(Some("- 列表\n- **粗体**"), "标题");
        assert!(!s.summary_markdown.is_empty());
        let empty = state(None, "标题");
        assert!(empty.summary_markdown.is_empty());
    }
}
