//! 通用"标题+说明+取消/确认"弹窗的独立原生窗口宿主。设计见
//! `docs/superpowers/specs/2026-09-23-standard-dialog-overlay-design.md`
//! 「架构」第 1 节。之所以能通用,是因为这一类弹窗的内容已经 100% 由同一个
//! 纯数据结构 `dialog::ConfirmDialog<Message>` 描述——宿主只需要存住这份
//! 数据,`redraw` 时调一次既有的 `dialog::confirm(spec.clone())` 即可
//! 拿到 `Element`,不需要为"内容长什么样"引入 `Box<dyn Fn>` 或标志位。

use std::sync::Arc;

use iced_wgpu::wgpu;
use iced_winit::core::mouse;
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::ModifiersState;
use winit::window::Window;

use crate::app::Message;
use crate::platform::overlay_gpu::OverlayGpu;
use crate::platform::overlay_host::{OverlayHost, OverlayParts};
use crate::platform::overlay_window::{backdrop_card_shrink, open_overlay, popup_card_size};
use byteui::feedback::dialog;
use byteui::interaction::icons::{self, IconKind};
use iced_widget::core::Length;
use iced_widget::{button, column, container, row, text};

/// 五个 confirm 形态弹窗的判别标签——只用来在 `sync_confirm_overlay` 里
/// 判断"这次 desired 和已开的窗口是不是同一个弹窗",不需要 `Message`/
/// `ConfirmDialog` 派生 `PartialEq`(`Message` 枚举很大,不适合整体派生)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfirmTrigger {
    FilesDelete,
    DatabaseDelete,
    SshDelete,
    /// 带冲突序号:换了一次冲突就要换确认框内容。
    SftpOverwrite(u64),
    AgentTabClose,
    TodoClear,
    UnsavedClose,
    FileDiscard,
    /// 打开中的文件在磁盘上变了;换了页签就要换确认框内容。
    FileUpdated(crate::app::file_updated::UpdatedTab),
}

/// 卡片宽度:随主窗口走 `POPUP_WIDTH_FRACTION`(整窗 40%,见 `overlay_window`)。
/// 高度不再写死——`redraw`/`handle_input` 改用 `backdrop_card_shrink`,由 iced
/// 按内容真实排版结果自适应,多文件删除确认列出长文件名也不会被裁切(见
/// `backdrop_card_shrink` 文档)。这里只收敛宽度占比这一项。
fn card_logical_width(window: &Window) -> f32 {
    popup_card_size(window, 0.0).width
}

pub(crate) struct ConfirmOverlay {
    window: Arc<Window>,
    gpu: OverlayGpu,
    trigger: ConfirmTrigger,
    spec: dialog::ConfirmDialog<Message>,
    /// 同 `ssh_host_overlay` 等所有会接收鼠标输入的宿主——没有这个字段
    /// `redraw`/`handle_input` 只能传 `mouse::Cursor::Unavailable`,iced
    /// 就永远算不出鼠标落在哪个按钮上,`Confirm`/`Cancel` 按钮点了没反应。
    cursor: mouse::Cursor,
    /// 第三个按钮(未保存确认框的"不保存");其余弹窗为 `None`。
    extra: Option<crate::app::ExtraButton>,
    /// 同其余 7 个定制宿主——自己跟踪这扇窗口收到的
    /// `WindowEvent::ModifiersChanged`,不依赖调用方传入的主窗口全局
    /// modifiers 状态(这扇窗口拿到焦点时才是 Esc/快捷键该参照的那份)。
    modifiers: ModifiersState,
}

impl OverlayHost for ConfirmOverlay {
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

impl ConfirmOverlay {
    pub(crate) fn trigger(&self) -> ConfirmTrigger {
        self.trigger
    }

    /// Esc/原生关闭按钮统一走这条关闭路径——发 `spec.cancel_msg`,
    /// 五个消费方共用,不需要逐个判断"这是哪个弹窗、该发哪条 Cancel 消息"。
    pub(crate) fn cancel_message(&self) -> Message {
        self.spec.cancel_msg.clone()
    }

    // wgpu 上下文是五个互不相同的句柄(winit 窗口 / Adapter / Device / Queue /
    // Instance),再加 trigger/spec/事件循环,没有同类型相邻参数可传错。
    #[allow(clippy::too_many_arguments)] // 五个互不相同的 wgpu/winit 句柄 + 触发源 + 对话框规格,类型挡住传错顺序。
    pub(crate) fn open(
        main_window: &Arc<Window>,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        instance: &wgpu::Instance,
        trigger: ConfirmTrigger,
        spec: dialog::ConfirmDialog<Message>,
        el: &ActiveEventLoop,
    ) -> ConfirmOverlay {
        let (window, gpu) =
            open_overlay(main_window, adapter, device, queue, instance, "confirm", el);
        ConfirmOverlay {
            window,
            gpu,
            trigger,
            spec,
            cursor: mouse::Cursor::Unavailable,
            modifiers: ModifiersState::default(),
            extra: None,
        }
    }

    pub(crate) fn set_extra(&mut self, extra: Option<crate::app::ExtraButton>) {
        self.extra = extra;
    }

    pub(crate) fn redraw(&mut self) {
        let card = backdrop_card_shrink(
            view(self.spec.clone(), self.extra.clone()),
            card_logical_width(&self.window),
        );
        self.gpu.redraw(&self.window, self.cursor, card);
    }

    /// Esc 发送 `spec.cancel_msg`——五个消费方共用同一条关闭
    /// 路径,不需要逐个判断"这是哪个弹窗、该发哪条 Cancel 消息"。除此之外
    /// 的输入(鼠标移动/点击)要真正喂给 iced,`Confirm`/`Cancel` 按钮才能
    /// 点得动——同其余 7 个定制宿主共用的 `OverlayGpu::track_and_convert`/
    /// `dispatch` 转换+派发手法。
    pub(crate) fn handle_input(&mut self, event: &WindowEvent) -> Vec<Message> {
        // 卡片内容取自本宿主,而 `overlay_input` 要可变借 `self`:先把构造卡片
        // 需要的东西摘出来(取消消息与 spec 本来在派发时也要克隆)。
        let escape = self.spec.cancel_msg.clone();
        let spec = self.spec.clone();
        let extra = self.extra.clone();
        let width = card_logical_width(&self.window);
        self.overlay_input(event, Some(escape), move || {
            Some(backdrop_card_shrink(view(spec, extra), width))
        })
    }
}

type Element =
    iced_widget::core::Element<'static, Message, iced_widget::Theme, iced_renderer::Renderer>;

/// 两按钮的用通用骨架;带第三个按钮(未保存确认框)时按同样的样式自己排:
/// 底部只有「不保存」和「保存」,关闭走标题行右上角的 ×(样式同
/// `byteui::feedback::dialog::confirm` 的 `close_msg`,消息同 `cancel_msg`)。
fn view(spec: dialog::ConfirmDialog<Message>, extra: Option<crate::app::ExtraButton>) -> Element {
    let Some((extra_label, extra_msg)) = extra else {
        return dialog::confirm(spec);
    };
    let colors = byteui::theme::color::current();
    let choice = |label: String, msg: Message, color| {
        button(text(label).size(byteui::theme::font::label()).color(color))
            .on_press(msg)
            .padding([6, 12])
            .style(dialog::action_button_style(color))
    };
    let title_content: Element = match spec.icon {
        Some(icon) => row![
            icons::view(icon, byteui::theme::icon_size::row(), colors.cream),
            text(spec.title)
                .size(byteui::theme::font::subtitle())
                .color(colors.cream),
        ]
        .spacing(6)
        .align_y(iced_widget::core::Alignment::Center)
        .into(),
        None => text(spec.title)
            .size(byteui::theme::font::subtitle())
            .color(colors.cream)
            .into(),
    };
    let header: Element = match spec.close_msg.clone() {
        Some(close_msg) => {
            let close_btn = button(icons::view(
                IconKind::X,
                byteui::theme::icon_size::row(),
                colors.dim,
            ))
            .on_press(close_msg)
            .padding(4)
            .style(
                move |_t: &iced_widget::Theme, s: button::Status| button::Style {
                    background: match s {
                        button::Status::Hovered | button::Status::Pressed => Some(
                            iced_widget::core::Color {
                                a: 0.15,
                                ..colors.gold
                            }
                            .into(),
                        ),
                        _ => None,
                    },
                    border: iced_widget::core::Border {
                        width: 0.0,
                        ..iced_widget::core::Border::default()
                    },
                    ..button::Style::default()
                },
            );
            row![title_content, iced_widget::space::horizontal(), close_btn]
                .align_y(iced_widget::core::Alignment::Center)
                .into()
        }
        None => title_content,
    };
    container(
        column![
            header,
            text(spec.description)
                .size(byteui::theme::font::label())
                .color(colors.dim),
            dialog::actions(
                row![
                    choice(extra_label, extra_msg, colors.red),
                    choice(spec.confirm_label, spec.confirm_msg, spec.confirm_color),
                ]
                .spacing(8)
            ),
        ]
        .spacing(spec.content_spacing),
    )
    .width(Length::Fill)
    .padding(16)
    .style(dialog::card_style)
    .into()
}

/// 按 `if/else if` 优先级链算出"此刻该显示哪个 confirm 弹窗"(至多一个)。
/// 优先级顺序决定互斥弹窗重叠时谁胜出,逐个 `else if` 追加消费方——必须
/// 跟设计文档「架构」第 1 节 `desired_confirm_spec` 伪代码的顺序一致
/// (files → database → ssh → agent-tab-close → todo-clear,todo 最后),
/// 这是当年 `app/view.rs` 那条 `if/else if` 链本来的优先级,不是随意顺序:
/// 这五个弹窗互斥展示,顺序决定"用户在别的面板还点了别的确认操作"时谁赢。
pub(crate) fn desired_confirm(
    ws: Option<&crate::workspace::Workspace>,
    locale: &str,
) -> Option<(ConfirmTrigger, dialog::ConfirmDialog<Message>)> {
    let ws = ws?;
    if let Some(spec) = crate::extensions::files::delete_confirm_spec(&ws.files, locale) {
        return Some((ConfirmTrigger::FilesDelete, map_files_spec(spec)));
    }
    if let Some(source_id) = ws.database.delete_confirm()
        && let Some(spec) =
            crate::extensions::database::delete_confirm_spec(&ws.database, source_id, locale)
    {
        return Some((ConfirmTrigger::DatabaseDelete, map_database_spec(spec)));
    }
    if let Some(host_id) = ws.ssh.delete_confirm()
        && let Some(spec) = crate::extensions::ssh::delete_confirm_spec(&ws.ssh, host_id, locale)
    {
        return Some((ConfirmTrigger::SshDelete, map_ssh_spec(spec)));
    }
    if let Some((host_id, pending)) = ws
        .sftp_tabs
        .iter()
        .filter_map(|(host_id, tab)| Some((host_id, tab.overwrite.front()?)))
        // 多个页签都在等时固定问最早撞名的那个,点击时确认框不会换掉。
        .min_by_key(|(_, pending)| pending.seq)
    {
        let spec = crate::extensions::ssh::sftp::overwrite_confirm_spec(host_id, pending, locale);
        return Some((
            ConfirmTrigger::SftpOverwrite(pending.seq),
            map_ssh_spec(spec),
        ));
    }
    if let Some(spec) = crate::workspace::agent_close_confirm_spec(ws, locale) {
        return Some((ConfirmTrigger::AgentTabClose, spec));
    }
    if ws.todo.clear_confirm_open() {
        return Some((
            ConfirmTrigger::TodoClear,
            map_todo_spec(crate::extensions::todo::clear_confirm_spec(locale)),
        ));
    }
    None
}

/// 把 SSH 扩展的 `ConfirmDialog<ssh::Message>` 提升到 app 级。
fn map_ssh_spec(
    spec: dialog::ConfirmDialog<crate::extensions::ssh::Message>,
) -> dialog::ConfirmDialog<Message> {
    dialog::ConfirmDialog {
        icon: spec.icon,
        title: spec.title,
        description: spec.description,
        cancel_label: spec.cancel_label,
        cancel_msg: Message::Ssh(spec.cancel_msg),
        confirm_label: spec.confirm_label,
        confirm_msg: Message::Ssh(spec.confirm_msg),
        close_msg: None,
        confirm_color: spec.confirm_color,
        content_spacing: spec.content_spacing,
    }
}

/// 把 Database 扩展的 `ConfirmDialog<database::Message>` 提升到 app 级。
fn map_database_spec(
    spec: dialog::ConfirmDialog<crate::extensions::database::Message>,
) -> dialog::ConfirmDialog<Message> {
    dialog::ConfirmDialog {
        icon: spec.icon,
        title: spec.title,
        description: spec.description,
        cancel_label: spec.cancel_label,
        cancel_msg: Message::Database(spec.cancel_msg),
        confirm_label: spec.confirm_label,
        confirm_msg: Message::Database(spec.confirm_msg),
        close_msg: None,
        confirm_color: spec.confirm_color,
        content_spacing: spec.content_spacing,
    }
}

/// 把 Files 扩展的 `ConfirmDialog<files::Message>` 提升到 app 级——同
/// `map_todo_spec`,边界处包 `Message::Files`。
fn map_files_spec(
    spec: dialog::ConfirmDialog<crate::extensions::files::Message>,
) -> dialog::ConfirmDialog<Message> {
    dialog::ConfirmDialog {
        icon: spec.icon,
        title: spec.title,
        description: spec.description,
        cancel_label: spec.cancel_label,
        cancel_msg: Message::Files(spec.cancel_msg),
        confirm_label: spec.confirm_label,
        confirm_msg: Message::Files(spec.confirm_msg),
        close_msg: None,
        confirm_color: spec.confirm_color,
        content_spacing: spec.content_spacing,
    }
}

/// 把 Todo 扩展的 `ConfirmDialog<todo::Message>` 提升到 app 级
/// `ConfirmDialog<Message>`(与旧的 in-window 分支 `.map(Message::Todo)`
/// 等价)。通用宿主只认 app 级 `Message`,各消费方自己负责在边界处包一层。
fn map_todo_spec(
    spec: dialog::ConfirmDialog<crate::extensions::todo::Message>,
) -> dialog::ConfirmDialog<Message> {
    dialog::ConfirmDialog {
        icon: spec.icon,
        title: spec.title,
        description: spec.description,
        cancel_label: spec.cancel_label,
        cancel_msg: Message::Todo(spec.cancel_msg),
        confirm_label: spec.confirm_label,
        confirm_msg: Message::Todo(spec.confirm_msg),
        close_msg: None,
        confirm_color: spec.confirm_color,
        content_spacing: spec.content_spacing,
    }
}
