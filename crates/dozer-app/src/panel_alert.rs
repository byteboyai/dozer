//! 面板级警示:面板里"需要用户处理"的事,统一画成页签下方的红色横条。
//!
//! 警示不另存状态,每次从原状态现算(审批队列等)。内容里凡是 agent 给的字符串都先清洗。

use crate::app::Message;
use crate::approval::{ApprovalChoice, ApprovalId, ApprovalQueue, sanitize_detail, sanitize_line};
use crate::i18n::host_text_args;
use crate::ui_text::text;
use iced_widget::core::{Border, Color, Element, Length};
use iced_widget::{button, column, container, opaque, row, scrollable};

/// 这条警示是关于什么的:同一个值 = 同一件事(换了才重新计时、重置滚动)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AlertKey {
    Approval(ApprovalId),
}

#[derive(Debug, Clone)]
pub(crate) struct AlertButton {
    pub label: String,
    /// 甲方动作(金色);否则是次要动作。
    pub emphasis: bool,
    /// 条刚显示出来时忽略它的点击(见 `approval::Shown`)。
    pub needs_arming: bool,
    pub on_press: Message,
}

#[derive(Debug, Clone)]
pub(crate) struct PanelAlert {
    pub key: AlertKey,
    pub title: String,
    /// 谁提出的。
    pub source: Option<String>,
    pub fields: Vec<(String, String)>,
    pub detail: Option<String>,
    /// 排在它后面的同类条数。
    pub waiting: usize,
    pub buttons: Vec<AlertButton>,
}

/// 多行版超出这个高度时内容在条内滚动;按钮行的高度另留。
const BUTTON_ROW_RESERVE: f32 = 48.0;
/// 单行版的固定高度。webview 面板的几何用同一个值。
pub(crate) const LINE_BAR_HEIGHT: f32 = 28.0;

/// 该项目最早一条待审批请求的警示。
pub(crate) fn approval_alert(
    queue: &ApprovalQueue,
    project_id: i64,
    locale: &str,
) -> Option<PanelAlert> {
    let mut mine = queue.iter().filter(|p| p.project_id == project_id);
    let pending = mine.next()?;
    let waiting = mine.count();
    let summary = &pending.ask.summary;
    let button = |label: String, choice: ApprovalChoice| AlertButton {
        label,
        emphasis: choice != ApprovalChoice::Deny,
        needs_arming: choice != ApprovalChoice::Deny,
        on_press: Message::ApprovalDecide(pending.id, choice),
    };
    let tr = |key: &str, fallback: &str| host_text_args(key, fallback, locale, &[]);
    let mut buttons = vec![
        button(tr("approval.deny", "Deny"), ApprovalChoice::Deny),
        button(
            tr("approval.approve", "Approve once"),
            ApprovalChoice::Approve,
        ),
    ];
    if let Some(remember) = &pending.ask.remember {
        buttons.push(button(
            sanitize_line(&remember.label),
            ApprovalChoice::ApproveAndRemember,
        ));
    }
    Some(PanelAlert {
        key: AlertKey::Approval(pending.id),
        title: sanitize_line(&summary.title),
        source: pending.request.actor.as_deref().map(sanitize_line),
        fields: summary
            .fields
            .iter()
            .map(|(k, v)| (sanitize_line(k), sanitize_line(v)))
            .collect(),
        detail: summary.detail.as_deref().map(sanitize_detail),
        waiting,
        buttons,
    })
}

type El<'a> = Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>;

/// 红底上的按钮:深底 + 金/奶油字,跟条本身分得开。
fn alert_button<'a>(
    button_spec: &AlertButton,
) -> button::Button<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let colors = byteui::theme::color::current();
    let color = if button_spec.emphasis {
        colors.gold
    } else {
        colors.cream
    };
    button(
        text(button_spec.label.clone())
            .size(byteui::theme::font::label())
            .color(color),
    )
    .on_press(button_spec.on_press.clone())
    .padding([2, 10])
    .style(
        move |_t: &iced_widget::Theme, status: button::Status| button::Style {
            background: Some(
                if matches!(status, button::Status::Hovered) {
                    colors.panel
                } else {
                    colors.bg
                }
                .into(),
            ),
            text_color: color,
            border: Border {
                radius: 4.0.into(),
                width: 1.0,
                color,
            },
            ..button::Style::default()
        },
    )
}

fn bar_style(_theme: &iced_widget::Theme) -> container::Style {
    let radius = crate::theme::region::right_zone()
        .border
        .unwrap_or_default()
        .radius;
    container::Style {
        background: Some(byteui::theme::color::current().red.into()),
        text_color: Some(Color::WHITE),
        border: Border {
            radius,
            ..Border::default()
        },
        ..container::Style::default()
    }
}

fn heading(alert: &PanelAlert, locale: &str) -> String {
    let mut parts = vec![format!("⚠ {}", alert.title)];
    if let Some(source) = &alert.source {
        parts.push(host_text_args(
            "approval.from_agent",
            "From: {agent}",
            locale,
            &[("agent", source)],
        ));
    }
    if alert.waiting > 0 {
        parts.push(host_text_args(
            "approval.waiting",
            "{n} more waiting",
            locale,
            &[("n", &alert.waiting.to_string())],
        ));
    }
    parts.join(" · ")
}

/// 多行版:标题、字段、详情在限高的滚动区里,按钮行在滚动区外,永远看得见。
/// 内容完整显示、不截断。
pub(crate) fn bar<'a>(alert: &PanelAlert, locale: &str, max_height: f32) -> El<'a> {
    let label = byteui::theme::font::label();
    let mut content = column![text(heading(alert, locale)).size(label).color(Color::WHITE)]
        .spacing(6)
        .width(Length::Fill);
    for (name, value) in &alert.fields {
        content = content.push(
            row![
                text(name.clone())
                    .size(label)
                    .color(Color::WHITE)
                    .width(Length::Fixed(96.0)),
                text(value.clone())
                    .size(label)
                    .color(Color::WHITE)
                    .width(Length::Fill),
            ]
            .spacing(8),
        );
    }
    if let Some(detail) = &alert.detail {
        let colors = byteui::theme::color::current();
        content = content.push(
            container(text(detail.clone()).size(label).color(colors.cream))
                .padding(8)
                .width(Length::Fill)
                .style(move |_t: &iced_widget::Theme| container::Style {
                    background: Some(colors.bg.into()),
                    border: Border {
                        radius: 4.0.into(),
                        ..Border::default()
                    },
                    ..container::Style::default()
                }),
        );
    }
    let content = container(scrollable(content).width(Length::Fill))
        .max_height((max_height - BUTTON_ROW_RESERVE).max(BUTTON_ROW_RESERVE))
        .width(Length::Fill);
    let mut buttons = row![].spacing(8).width(Length::Fill);
    for spec in &alert.buttons {
        let mut one = alert_button(spec);
        // 长文案在剩余宽度里换行,前两个按钮保持完整可见。
        if buttons_fill(spec) {
            one = one.width(Length::Fill);
        }
        buttons = buttons.push(one);
    }
    opaque(
        container(column![content, buttons].spacing(8))
            .width(Length::Fill)
            .padding([8, 10])
            .style(bar_style),
    )
}

/// "批准并记住"的文案可能很长。
fn buttons_fill(spec: &AlertButton) -> bool {
    matches!(
        spec.on_press,
        Message::ApprovalDecide(_, ApprovalChoice::ApproveAndRemember)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::{ApprovalAsk, ApprovalSummary, RememberOffer};
    use dozer_core::protocol::{CapabilityConcurrency, CapabilityRequest};
    use std::time::Instant;

    fn request(id: &str, project_id: i64, actor: &str) -> CapabilityRequest {
        CapabilityRequest {
            request_id: id.into(),
            project_id,
            capability: "ssh_exec".into(),
            args: serde_json::json!({}),
            deadline_ms: u64::MAX,
            concurrency: CapabilityConcurrency::Parallel,
            mutating: true,
            actor: Some(actor.into()),
        }
    }

    fn ask(remember: Option<&str>) -> ApprovalAsk {
        ApprovalAsk {
            panel: "ssh",
            summary: ApprovalSummary {
                title: "Run command".into(),
                fields: vec![("Host".into(), "prod-1".into())],
                detail: None,
            },
            remember: remember.map(|label| RememberOffer {
                label: label.into(),
                on_remember: Message::ZoomReset,
            }),
            bound: None,
        }
    }

    fn push(q: &mut ApprovalQueue, id: &str, project: i64, actor: &str, ask: ApprovalAsk) {
        q.enqueue(Instant::now(), project, request(id, project, actor), ask);
    }

    #[test]
    fn each_project_sees_only_its_own_oldest_request() {
        let mut q = ApprovalQueue::default();
        push(&mut q, "a", 1, "claude", ask(None));
        push(&mut q, "b", 2, "codex", ask(None));
        push(&mut q, "c", 1, "claude", ask(None));
        let first = q.iter().next().unwrap().id;

        let one = approval_alert(&q, 1, "en").unwrap();
        assert_eq!(one.key, AlertKey::Approval(first));
        assert_eq!(one.waiting, 1);
        assert_eq!(one.source.as_deref(), Some("claude"));
        let two = approval_alert(&q, 2, "en").unwrap();
        assert_eq!(two.waiting, 0);
        assert_eq!(two.source.as_deref(), Some("codex"));
        assert!(approval_alert(&q, 3, "en").is_none());
    }

    #[test]
    fn approving_buttons_need_arming_and_deny_does_not() {
        let mut q = ApprovalQueue::default();
        push(&mut q, "a", 1, "claude", ask(Some("Approve and remember")));
        let alert = approval_alert(&q, 1, "en").unwrap();
        let shape: Vec<(bool, ApprovalChoice)> = alert
            .buttons
            .iter()
            .map(|b| match b.on_press {
                Message::ApprovalDecide(_, choice) => (b.needs_arming, choice),
                ref other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            shape,
            vec![
                (false, ApprovalChoice::Deny),
                (true, ApprovalChoice::Approve),
                (true, ApprovalChoice::ApproveAndRemember),
            ]
        );
        let mut q = ApprovalQueue::default();
        push(&mut q, "a", 1, "claude", ask(None));
        assert_eq!(approval_alert(&q, 1, "en").unwrap().buttons.len(), 2);
    }

    #[test]
    fn every_displayed_string_is_sanitised() {
        let mut q = ApprovalQueue::default();
        let mut hostile = ask(Some("Rem\u{202e}ember\n"));
        hostile.summary.title = "T\u{202e}itle\u{1b}".into();
        hostile.summary.fields = vec![("La\u{1b}bel".into(), "ho\u{202e}st\nfake: row".into())];
        hostile.summary.detail = Some("rm -rf /\u{1b}[31m".into());
        push(&mut q, "a", 1, "ag\u{202e}ent\u{1b}", hostile);
        let alert = approval_alert(&q, 1, "en").unwrap();
        for text in [
            &alert.title,
            &alert.fields[0].0,
            &alert.fields[0].1,
            alert.source.as_ref().unwrap(),
            &alert.buttons[2].label,
        ] {
            assert!(!text.contains(['\u{202e}', '\u{1b}', '\n']), "{text:?}");
        }
        assert!(alert.fields[0].1.contains("\\nfake"));
        assert!(alert.detail.unwrap().contains("\\x1b"));
    }

    #[test]
    fn huge_content_still_builds() {
        let mut q = ApprovalQueue::default();
        let mut long = ask(Some(&"remember ".repeat(80)));
        long.summary.title = "t".repeat(2000);
        long.summary.fields = (0..60)
            .map(|i| (format!("k{i}"), "v".repeat(2000)))
            .collect();
        long.summary.detail = Some("d\n".repeat(500));
        push(&mut q, "a", 1, "claude", long);
        let _ = bar(&approval_alert(&q, 1, "zh-CN").unwrap(), "zh-CN", 200.0);
    }
}
