//! Agent 审批确认框的独立原生窗口宿主。结构照 `confirm_overlay.rs`:窗口、
//! GPU、输入派发沿用同一套机制,只有卡片内容自己画(现成的
//! `dialog::confirm` 只支持两个按钮,这里要三个)。
//!
//! 行为约定(本计划新定):
//! - 没有任何按钮拿默认焦点,回车不批准;
//! - Esc 与原生关闭按钮 = 拒绝;
//! - **失焦不拒绝**——用户可能要先去看一眼终端再决定,所以这个宿主不实现
//!   `FocusClosable`,也不接"失焦即关闭"那条路径;
//! - 文字一律系统默认字体(不是代码字体);
//! - `detail` 区域可滚动、不截断,高度封顶为窗口高度的一部分。

use std::sync::Arc;

use iced_wgpu::wgpu;
use iced_widget::core::{Element, Length, alignment::Horizontal};
use iced_widget::{button, column, container, row, scrollable, text};
use iced_winit::core::mouse;
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::ModifiersState;
use winit::window::Window;

use crate::app::{App, Message};
use crate::approval::{ApprovalChoice, ApprovalId, PendingApproval, sanitize_detail};
use crate::platform::overlay_gpu::OverlayGpu;
use crate::platform::overlay_host::{OverlayHost, OverlayParts};
use crate::platform::overlay_window::{backdrop_card_shrink, open_overlay, popup_card_size};
use byteui::feedback::dialog;

/// detail 区域高度占窗口逻辑高度的比例。
const DETAIL_HEIGHT_FRACTION: f32 = 0.4;

/// 确认框要显示的全部内容(纯数据,可比较、可测试)。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ApprovalViewSpec {
    pub id: ApprovalId,
    pub title: String,
    pub fields: Vec<(String, String)>,
    /// 已经过 `sanitize_detail`。
    pub detail: Option<String>,
    /// 队列里排在它后面的数量。
    pub waiting: usize,
    /// 有「批准并记住」选项时的按钮文案。
    pub remember_label: Option<String>,
    /// 发起方(请求的 `actor`)。
    pub agent: Option<String>,
    pub locale: String,
}

pub(crate) fn view_spec(
    pending: &PendingApproval,
    behind: usize,
    locale: &str,
) -> ApprovalViewSpec {
    let summary = &pending.ask.summary;
    ApprovalViewSpec {
        id: pending.id,
        title: summary.title.clone(),
        fields: summary.fields.clone(),
        detail: summary.detail.as_deref().map(sanitize_detail),
        waiting: behind,
        remember_label: pending.ask.remember.as_ref().map(|r| r.label.clone()),
        agent: pending.request.actor.clone(),
        locale: locale.to_string(),
    }
}

/// 此刻该显示的确认框(队首),没有待处理项时为 `None`。
pub(crate) fn desired_approval(app: &App) -> Option<ApprovalViewSpec> {
    let pending = app.approvals.front()?;
    Some(view_spec(
        pending,
        app.approvals.behind_front(),
        app.locale.active_locale(),
    ))
}

/// 审批窗口此刻该做什么。审批框从不抢占别的弹窗:有别的弹窗开着时不开,
/// 已开着又来了别的弹窗就静默摘掉(不发任何消息,请求留在队列里)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApprovalWindowAction {
    Open,
    Keep,
    Close,
}

pub(crate) fn approval_window_action(
    has_pending: bool,
    other_overlay_open: bool,
    approval_open: bool,
) -> ApprovalWindowAction {
    match (has_pending && !other_overlay_open, approval_open) {
        (true, false) => ApprovalWindowAction::Open,
        (false, true) => ApprovalWindowAction::Close,
        _ => ApprovalWindowAction::Keep,
    }
}

/// Esc 的语义:拒绝。
pub(crate) fn escape_message(id: ApprovalId) -> Message {
    Message::ApprovalDecide(id, ApprovalChoice::Deny)
}

/// 窗口级事件里"关窗 = 拒绝"的判定:只有原生关闭按钮算;获焦/失焦**不**
/// 产生任何决定。
pub(crate) fn window_close_decision(event: &WindowEvent, id: ApprovalId) -> Option<Message> {
    matches!(event, WindowEvent::CloseRequested).then(|| escape_message(id))
}

fn card_logical_width(window: &Window) -> f32 {
    popup_card_size(window, 0.0).width
}

fn detail_max_height(window: &Window) -> f32 {
    window.inner_size().height as f32 / window.scale_factor() as f32 * DETAIL_HEIGHT_FRACTION
}

type Card<'a> = Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>;

fn approval_card<'a>(spec: &ApprovalViewSpec, detail_max: f32) -> Card<'a> {
    use crate::i18n::host_text_args;
    let colors = byteui::theme::color::current();
    let label = byteui::theme::font::label() as f32;
    let tr = |key: &str, fallback: &str| host_text_args(key, fallback, &spec.locale, &[]);

    let mut title_row = row![
        text(spec.title.clone())
            .size(byteui::theme::font::subtitle() as f32)
            .color(colors.cream)
    ]
    .spacing(8)
    .align_y(iced_widget::core::Alignment::Center);
    if spec.waiting > 0 {
        title_row = title_row.push(iced_widget::space::horizontal()).push(
            text(host_text_args(
                "approval.waiting",
                "{n} more waiting",
                &spec.locale,
                &[("n", &spec.waiting.to_string())],
            ))
            .size(label)
            .color(colors.dim),
        );
    }

    let mut body = column![title_row].spacing(10);
    if let Some(agent) = &spec.agent {
        body = body.push(
            text(host_text_args(
                "approval.from_agent",
                "From: {agent}",
                &spec.locale,
                &[("agent", agent)],
            ))
            .size(label)
            .color(colors.dim),
        );
    }
    for (name, value) in &spec.fields {
        body = body.push(
            row![
                text(name.clone())
                    .size(label)
                    .color(colors.dim)
                    .width(Length::Fixed(96.0)),
                text(value.clone()).size(label).color(colors.cream),
            ]
            .spacing(8),
        );
    }
    if let Some(detail) = &spec.detail {
        body = body.push(
            text(tr("approval.detail_title", "Details"))
                .size(label)
                .color(colors.dim),
        );
        body = body.push(
            container(
                scrollable(
                    container(text(detail.clone()).size(label).color(colors.cream)).padding(8),
                )
                .width(Length::Fill),
            )
            .max_height(detail_max)
            .width(Length::Fill)
            .style(move |_t: &iced_widget::Theme| container::Style {
                border: iced_widget::core::Border {
                    color: colors.border,
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..container::Style::default()
            }),
        );
    }

    let action = |text_label: String, color, msg: Message| {
        button(text(text_label).size(label).color(color))
            .on_press(msg)
            .padding([6, 12])
            .style(dialog::action_button_style(color))
    };
    let mut buttons = row![
        action(
            tr("approval.deny", "Deny"),
            colors.dim,
            Message::ApprovalDecide(spec.id, ApprovalChoice::Deny),
        ),
        action(
            tr("approval.approve", "Approve once"),
            colors.gold,
            Message::ApprovalDecide(spec.id, ApprovalChoice::Approve),
        ),
    ]
    .spacing(8);
    if let Some(remember) = &spec.remember_label {
        buttons = buttons.push(action(
            remember.clone(),
            colors.gold,
            Message::ApprovalDecide(spec.id, ApprovalChoice::ApproveAndRemember),
        ));
    }
    body = body.push(dialog::actions(buttons));

    let card = container(body)
        .width(Length::Fill)
        .padding(16)
        .style(dialog::card_style);
    container(card)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Horizontal::Center)
        .align_y(iced_widget::core::alignment::Vertical::Center)
        .into()
}

pub(crate) struct ApprovalOverlay {
    window: Arc<Window>,
    gpu: OverlayGpu,
    spec: ApprovalViewSpec,
    cursor: mouse::Cursor,
    modifiers: ModifiersState,
}

impl OverlayHost for ApprovalOverlay {
    fn overlay_window(&self) -> &Window {
        &self.window
    }

    fn overlay_parts(&mut self) -> OverlayParts<'_> {
        OverlayParts {
            window: &self.window,
            gpu: &mut self.gpu,
            cursor: &mut self.cursor,
            modifiers: &mut self.modifiers,
        }
    }
}

impl ApprovalOverlay {
    pub(crate) fn spec(&self) -> &ApprovalViewSpec {
        &self.spec
    }

    pub(crate) fn set_spec(&mut self, spec: ApprovalViewSpec) {
        self.spec = spec;
    }

    pub(crate) fn open(
        main_window: &Arc<Window>,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        instance: &wgpu::Instance,
        spec: ApprovalViewSpec,
        el: &ActiveEventLoop,
    ) -> ApprovalOverlay {
        let (window, gpu) = open_overlay(
            main_window,
            adapter,
            device,
            queue,
            instance,
            "approval",
            el,
        );
        ApprovalOverlay {
            window,
            gpu,
            spec,
            cursor: mouse::Cursor::Unavailable,
            modifiers: ModifiersState::default(),
        }
    }

    pub(crate) fn redraw(&mut self) {
        let card = backdrop_card_shrink(
            approval_card(&self.spec, detail_max_height(&self.window)),
            card_logical_width(&self.window),
        );
        self.gpu.redraw(&self.window, self.cursor, card);
    }

    pub(crate) fn handle_input(&mut self, event: &WindowEvent) -> Vec<Message> {
        let escape = escape_message(self.spec.id);
        let spec = self.spec.clone();
        let width = card_logical_width(&self.window);
        let max = detail_max_height(&self.window);
        self.overlay_input(event, Some(escape), move || {
            Some(backdrop_card_shrink(approval_card(&spec, max), width))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::{ApprovalAsk, ApprovalQueue, ApprovalSummary, RememberOffer};
    use dozer_core::protocol::{CapabilityConcurrency, CapabilityRequest};
    use std::time::Instant;

    fn request(id: &str, actor: Option<&str>) -> CapabilityRequest {
        CapabilityRequest {
            request_id: id.into(),
            project_id: 1,
            capability: "ssh.exec".into(),
            args: serde_json::json!({}),
            deadline_ms: u64::MAX,
            concurrency: CapabilityConcurrency::Parallel,
            mutating: true,
            actor: actor.map(str::to_string),
        }
    }

    fn ask(detail: Option<&str>, remember: Option<&str>) -> ApprovalAsk {
        ApprovalAsk {
            panel: "ssh",
            summary: ApprovalSummary {
                title: "Run command".into(),
                fields: vec![("Host".into(), "prod-1".into())],
                detail: detail.map(str::to_string),
            },
            remember: remember.map(|label| RememberOffer {
                label: label.into(),
                on_remember: Message::ZoomReset,
            }),
        }
    }

    fn queue(asks: Vec<(&str, ApprovalAsk)>) -> ApprovalQueue {
        let mut q = ApprovalQueue::default();
        let now = Instant::now();
        for (id, ask) in asks {
            q.enqueue(now, 1, request(id, Some("claude")), ask).unwrap();
        }
        q
    }

    #[test]
    fn view_spec_sanitises_detail_and_counts_waiting() {
        let q = queue(vec![
            ("a", ask(Some("rm -rf /\u{1b}[31m"), None)),
            ("b", ask(None, None)),
        ]);
        let spec = view_spec(q.front().unwrap(), q.behind_front(), "zh-CN");
        let detail = spec.detail.unwrap();
        assert!(!detail.contains('\u{1b}'));
        assert!(detail.contains("\\x1b"));
        assert_eq!(spec.waiting, 1);
        assert_eq!(spec.agent.as_deref(), Some("claude"));
        assert_eq!(
            spec.fields,
            vec![("Host".to_string(), "prod-1".to_string())]
        );
    }

    #[test]
    fn view_spec_carries_remember_label_only_when_offered() {
        let q = queue(vec![("a", ask(None, Some("Approve and remember")))]);
        let spec = view_spec(q.front().unwrap(), 0, "en");
        assert_eq!(spec.remember_label.as_deref(), Some("Approve and remember"));
        let q = queue(vec![("a", ask(None, None))]);
        assert_eq!(view_spec(q.front().unwrap(), 0, "en").remember_label, None);
    }

    #[test]
    fn window_action_never_preempts_other_overlays() {
        use ApprovalWindowAction::*;
        assert_eq!(approval_window_action(true, false, false), Open);
        assert_eq!(approval_window_action(true, false, true), Keep);
        assert_eq!(approval_window_action(true, true, true), Close);
        assert_eq!(approval_window_action(true, true, false), Keep);
        assert_eq!(approval_window_action(false, false, true), Close);
        assert_eq!(approval_window_action(false, false, false), Keep);
    }

    #[test]
    fn escape_maps_to_deny() {
        assert!(matches!(
            escape_message(7),
            Message::ApprovalDecide(7, ApprovalChoice::Deny)
        ));
    }

    #[test]
    fn focus_loss_does_not_decide() {
        assert!(window_close_decision(&WindowEvent::Focused(false), 7).is_none());
        assert!(window_close_decision(&WindowEvent::Focused(true), 7).is_none());
        assert!(matches!(
            window_close_decision(&WindowEvent::CloseRequested, 7),
            Some(Message::ApprovalDecide(7, ApprovalChoice::Deny))
        ));
    }

    #[test]
    fn card_builds_with_and_without_optional_parts() {
        let q = queue(vec![("a", ask(Some("x"), Some("Remember")))]);
        let full = view_spec(q.front().unwrap(), 2, "zh-CN");
        let _ = approval_card(&full, 200.0);
        let q = queue(vec![("a", ask(None, None))]);
        let _ = approval_card(&view_spec(q.front().unwrap(), 0, "en"), 200.0);
    }
}
