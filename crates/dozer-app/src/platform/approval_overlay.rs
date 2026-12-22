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

use crate::ui_text::text;
use iced_wgpu::wgpu;
use iced_widget::core::{Element, Length, alignment::Horizontal};
use iced_widget::{button, column, container, row, scrollable};
use iced_winit::core::mouse;
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::ModifiersState;
use winit::window::Window;

use crate::app::{App, Message};
use crate::approval::{
    ApprovalChoice, ApprovalId, PendingApproval, sanitize_detail, sanitize_line,
};
use crate::platform::overlay_gpu::OverlayGpu;
use crate::platform::overlay_host::{OverlayHost, OverlayParts};
use crate::platform::overlay_window::{backdrop_card_shrink, open_overlay, popup_card_size};
use byteui::feedback::dialog;
use std::time::{Duration, Instant};

/// 按钮行之上的全部内容(可滚动区域)的高度上限,占窗口逻辑高度的比例;
/// 剩下的空间留给按钮行与卡片边距,保证按钮永远看得见。
const CONTENT_HEIGHT_FRACTION: f32 = 0.6;

/// 新请求首次显示后,这段时间内忽略"批准"类点击(拒绝/Esc 不受限),
/// 防止对上一条的连击或"按下—松开跨越切换"批准一条没读过的请求。
pub(crate) const APPROVAL_ARM_DELAY: Duration = Duration::from_millis(500);

/// 窗口里显示的还是同一条请求吗(只有 `waiting` 变化时原地更新即可)。
pub(crate) fn same_request(shown: Option<ApprovalId>, front: ApprovalId) -> bool {
    shown == Some(front)
}

/// 新请求出现已满 `APPROVAL_ARM_DELAY`,批准类点击才生效。
pub(crate) fn approve_armed(shown_at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(shown_at) >= APPROVAL_ARM_DELAY
}

/// 丢掉还没到武装时间的"批准"类决定;拒绝永远放行,其它消息原样放行。
pub(crate) fn filter_unarmed(messages: Vec<Message>, armed: bool) -> Vec<Message> {
    messages
        .into_iter()
        .filter(|m| {
            armed
                || !matches!(
                    m,
                    Message::ApprovalDecide(_, ApprovalChoice::Approve)
                        | Message::ApprovalDecide(_, ApprovalChoice::ApproveAndRemember)
                )
        })
        .collect()
}

/// 当前显示的是哪条请求、从何时起。`show` 返回 `true` 表示换了请求,
/// 调用方必须重建控件状态(按下态、滚动位置)。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Shown {
    id: ApprovalId,
    since: Instant,
}

impl Shown {
    pub(crate) fn new(id: ApprovalId, now: Instant) -> Self {
        Shown { id, since: now }
    }

    pub(crate) fn show(&mut self, id: ApprovalId, now: Instant) -> bool {
        if same_request(Some(self.id), id) {
            return false;
        }
        *self = Shown::new(id, now);
        true
    }

    pub(crate) fn armed(&self, now: Instant) -> bool {
        approve_armed(self.since, now)
    }
}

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
        title: sanitize_line(&summary.title),
        fields: summary
            .fields
            .iter()
            .map(|(k, v)| (sanitize_line(k), sanitize_line(v)))
            .collect(),
        detail: summary.detail.as_deref().map(sanitize_detail),
        waiting: behind,
        remember_label: pending
            .ask
            .remember
            .as_ref()
            .map(|r| sanitize_line(&r.label)),
        agent: pending.request.actor.as_deref().map(sanitize_line),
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
    window.inner_size().height as f32 / window.scale_factor() as f32 * CONTENT_HEIGHT_FRACTION
}

type Card<'a> = Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>;

/// 卡片拆成两块:`content`(标题/排队数/发起方/字段/详情,放进同一个限高的
/// 可滚动区域)与 `buttons`(永远在滚动区之外)。拆成两个独立元素就是为了让
/// "按钮行不是滚动区的子节点"由构造保证。
fn approval_parts<'a>(spec: &ApprovalViewSpec, content_max: f32) -> (Card<'a>, Card<'a>) {
    use crate::i18n::host_text_args;
    let colors = byteui::theme::color::current();
    let label = byteui::theme::font::label() as f32;
    let tr = |key: &str, fallback: &str| host_text_args(key, fallback, &spec.locale, &[]);

    let mut content = column![
        text(spec.title.clone())
            .size(byteui::theme::font::subtitle() as f32)
            .color(colors.cream)
    ]
    .spacing(10)
    .width(Length::Fill);
    if spec.waiting > 0 {
        content = content.push(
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
    if let Some(agent) = &spec.agent {
        content = content.push(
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
        content = content.push(
            row![
                text(name.clone())
                    .size(label)
                    .color(colors.dim)
                    .width(Length::Fixed(96.0)),
                text(value.clone())
                    .size(label)
                    .color(colors.cream)
                    .width(Length::Fill),
            ]
            .spacing(8),
        );
    }
    if let Some(detail) = &spec.detail {
        content = content.push(
            text(tr("approval.detail_title", "Details"))
                .size(label)
                .color(colors.dim),
        );
        content = content.push(
            container(text(detail.clone()).size(label).color(colors.cream))
                .padding(8)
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
    let content: Card<'a> = container(scrollable(content).width(Length::Fill))
        .max_height(content_max)
        .width(Length::Fill)
        .into();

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
        // 长文案在剩余宽度里换行,前两个按钮保持完整可见。
        buttons = buttons.push(
            action(
                remember.clone(),
                colors.gold,
                Message::ApprovalDecide(spec.id, ApprovalChoice::ApproveAndRemember),
            )
            .width(Length::Fill),
        );
    }
    (content, buttons.width(Length::Fill).into())
}

fn approval_card<'a>(spec: &ApprovalViewSpec, content_max: f32) -> Card<'a> {
    let (content, buttons) = approval_parts(spec, content_max);
    let card = container(column![content, buttons].spacing(10))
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
    shown: Shown,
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

    /// 同一条请求只换内容(如排队数)就原地更新;换了请求必须重建 iced 控件
    /// 状态(`OverlayGpu.cache` 里的按下态与滚动位置),并重新计时武装期。
    pub(crate) fn set_spec(&mut self, spec: ApprovalViewSpec) {
        if self.shown.show(spec.id, Instant::now()) {
            self.gpu.cache = iced_winit::runtime::user_interface::Cache::new();
        }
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
            shown: Shown::new(spec.id, Instant::now()),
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
        let armed = self.shown.armed(Instant::now());
        let messages = self.overlay_input(event, Some(escape), move || {
            Some(backdrop_card_shrink(approval_card(&spec, max), width))
        });
        filter_unarmed(messages, armed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::{ApprovalAsk, ApprovalQueue, ApprovalSummary, RememberOffer};
    use dozer_core::protocol::{CapabilityConcurrency, CapabilityRequest};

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
    fn same_request_only_for_the_shown_id() {
        assert!(same_request(Some(3), 3));
        assert!(!same_request(Some(3), 4));
        assert!(!same_request(None, 3));
    }

    #[test]
    fn a_swap_resets_state_but_a_waiting_only_change_does_not() {
        let t0 = Instant::now();
        let mut shown = Shown::new(1, t0);
        assert!(
            !shown.show(1, t0 + Duration::from_secs(1)),
            "same id keeps state"
        );
        // the arming clock was not restarted by the in-place update
        assert!(shown.armed(t0 + APPROVAL_ARM_DELAY));
        assert!(
            shown.show(2, t0 + Duration::from_secs(2)),
            "new id resets state"
        );
        assert!(!shown.armed(t0 + Duration::from_secs(2)));
    }

    #[test]
    fn approve_is_ignored_at_499ms_and_honoured_at_500ms() {
        let t0 = Instant::now();
        assert!(!approve_armed(t0, t0 + Duration::from_millis(499)));
        assert!(approve_armed(t0, t0 + Duration::from_millis(500)));
        let approve = || vec![Message::ApprovalDecide(1, ApprovalChoice::Approve)];
        let remember = || {
            vec![Message::ApprovalDecide(
                1,
                ApprovalChoice::ApproveAndRemember,
            )]
        };
        assert!(filter_unarmed(approve(), false).is_empty());
        assert!(filter_unarmed(remember(), false).is_empty());
        assert_eq!(filter_unarmed(approve(), true).len(), 1);
        assert_eq!(filter_unarmed(remember(), true).len(), 1);
    }

    #[test]
    fn deny_is_honoured_at_0ms() {
        let deny = vec![Message::ApprovalDecide(1, ApprovalChoice::Deny)];
        assert_eq!(filter_unarmed(deny, false).len(), 1);
    }

    #[test]
    fn view_spec_sanitises_every_displayed_string() {
        let mut ask = ask(Some("d"), Some("Rem\u{202e}ember\n"));
        ask.summary.title = "T\u{202e}itle\u{1b}".into();
        ask.summary.fields = vec![("La\u{1b}bel".into(), "ho\u{202e}st\nfake: row".into())];
        let mut q = ApprovalQueue::default();
        q.enqueue(
            Instant::now(),
            1,
            request("a", Some("ag\u{202e}ent\u{1b}")),
            ask,
        )
        .unwrap();
        let spec = view_spec(q.front().unwrap(), 0, "en");
        let all = [
            spec.title.clone(),
            spec.fields[0].0.clone(),
            spec.fields[0].1.clone(),
            spec.agent.clone().unwrap(),
            spec.remember_label.clone().unwrap(),
        ];
        for text in all {
            assert!(
                !text.contains('\u{202e}') && !text.contains('\u{1b}') && !text.contains('\n'),
                "{text:?}"
            );
        }
        assert!(spec.fields[0].1.contains("\\nfake"));
    }

    #[test]
    fn huge_content_and_labels_still_build_with_the_buttons_outside_the_scroll() {
        let mut spec = view_spec(
            queue(vec![(
                "a",
                ask(Some(&"d\n".repeat(500)), Some(&"remember ".repeat(80))),
            )])
            .front()
            .unwrap(),
            3,
            "en",
        );
        spec.fields = (0..60)
            .map(|i| (format!("k{i}"), "v".repeat(2000)))
            .collect();
        spec.title = "t".repeat(2000);
        // Structural: `approval_parts` returns the scrolled content and the
        // button row as two separate elements, so the buttons cannot be a
        // child of the scrollable. iced elements are opaque, so this (plus
        // building without panic) is as far as a unit test can go; visual
        // confirmation of clipping is Task 5.
        let (_content, _buttons) = approval_parts(&spec, 200.0);
        let _ = approval_card(&spec, 200.0);
    }

    #[test]
    fn card_builds_with_and_without_optional_parts() {
        let q = queue(vec![("a", ask(Some("x"), Some("Remember")))]);
        let full = view_spec(q.front().unwrap(), 2, "zh-CN");
        let _ = approval_card(&full, 200.0);
        let q = queue(vec![("a", ask(None, None))]);
        let _ = approval_card(&view_spec(q.front().unwrap(), 0, "en"), 200.0);
    }

    /// 卡片里每个文本都必须能折行(无空格长串按字符断),否则命令的一部分会被
    /// 挤出卡片右缘而用户看不见(规格 §5.5 "不截断")。iced 默认 `Wrapping::Word`
    /// 不会断无空格长串,所以必须走 `crate::ui_text::text`。布局测试需要一个真实
    /// 渲染器,这里不可行,改为扫描源码:生产部分不得出现 `iced_widget::text` 的导入。
    #[test]
    fn card_text_uses_the_wrapping_ui_text() {
        let src = include_str!("approval_overlay.rs");
        let prod = src.split("#[cfg(test)]").next().unwrap();
        let import = prod
            .lines()
            .find(|l| l.trim_start().starts_with("use iced_widget::{"))
            .unwrap();
        let names: Vec<&str> = import
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .collect();
        assert!(
            !names.contains(&"text"),
            "bare iced text imported: {import}"
        );
        assert!(prod.contains("crate::ui_text::text"), "ui_text not used");
        assert!(!prod.contains("iced_widget::text("), "bare text call");
    }
}
