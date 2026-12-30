//! `App::view` 顶层渲染 + 自由 view 函数。Phase 3 结构重组时从 `app/app.rs`
//! 拆出,逻辑保持原样。

use crate::chrome::homespace::{self};
use crate::chrome::rail;
use crate::chrome::tab_widget;
use crate::chrome::topbar;
use crate::extensions::browser;
use crate::extensions::codehealth;
use crate::extensions::database;
use crate::extensions::files;
use crate::extensions::footbar;
use crate::extensions::git_log;
use crate::extensions::group_chat;
use crate::extensions::project;
use crate::extensions::ssh;
use crate::extensions::todo;
use crate::extensions::usage;
use crate::term::term_view;
use crate::term::terminal;
use crate::theme;
use crate::ui_text::text;
use crate::workspace::{
    PreviewPaneKind, Workspace, agent_list_pane, agent_picker_popup, dot_color,
    no_project_placeholder, preview_pane, preview_tab_overflow_popup, project_preview_pane,
    review_content_pane, split_portions, tab_title,
};
use byteui::interaction::icons;
use byteui::interaction::tab_bar::{Tab, TabBar};
use dozer_core::protocol::{AgentKind, AgentState, SessionInfo};
use iced_widget::core::border::Radius;
use iced_widget::core::mouse;
use iced_widget::core::{Border, Color, Element, Font, Length, Padding};
use iced_widget::{MouseArea, column, container, row, stack};

use super::*;
impl App {
    pub fn view(
        &self,
    ) -> iced_widget::core::Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> {
        // 设置弹窗已迁到独立原生窗口(见 `platform::settings_overlay`),
        // 不再作为 iced 叠层叠加。
        byteui::feedback::math_curve::with_animation_paused(self.animations_paused, || {
            dozer_ui::action_button::with_animation_paused(self.animations_paused, || {
                self.view_inner()
            })
        })
    }

    fn view_inner(
        &self,
    ) -> iced_widget::core::Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> {
        // 顶栏先画:它是外壳的一部分(项目页签行 + "＋"就在上面),一个项目都
        // 没打开时更要画得出来——否则用户没有任何入口去打开第一个项目。
        let top = topbar::top_bar(self);
        let alert = self
            .global_alert
            .as_ref()
            .map(crate::chrome::global_alert::view);
        // 首页落地页:点顶栏 Dozer 进入,独立于工作区(即使没开任何项目也画得
        // 出来)。打开/切换项目会自动退回工作区(见各 `ProjectTab*` 处理器)。
        if self.current_page == AppPage::Home {
            return column![top]
                .extend(alert)
                .push(homespace::home_page(self, &self.footbar))
                .into();
        }
        // 一个项目页签都没有(或当前页签还停在 `Stub` 没促成)时的占位正文。
        let Some(ws) = self.active_workspace() else {
            // daemon 不可用时不在这里画错误:那是持久状态,由全局警示条
            // (`chrome::global_alert`)统一展示——首页/空态/工作区三种页面
            // 里都有,所以状态只有这一个展示位。"打开项目失败"这类一次性事件
            // 走 Toast。
            let hint_col = column![
                text(crate::i18n::host_text(
                    "app.no_project_open",
                    "No project open—click ＋ in the top bar to open one",
                    self.locale.active_locale(),
                ))
                .size(byteui::theme::font::subtitle())
                .color(byteui::theme::color::current().dim)
            ]
            .spacing(8);
            let hint = container(hint_col.padding(16))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_t: &iced_widget::Theme| container::Style {
                    background: Some(theme::region::background().into()),
                    ..container::Style::default()
                });
            return column![top].extend(alert).push(hint).into();
        };
        // 用 `row!`(经 `Row::push`/`enclose`)构造:只要子元素里有一个声明了
        // `Length::Fill`/`FillPortion`(如某侧收起时的 `left_panel_area`),
        // 这条 row 自身的宽度就会被自动升级成 `Fill`,从而在 flex 布局里正确
        // 撑满窗口。换成 `Row::from_vec`(其文档明确说明不会检视子元素)或
        // 手动 `.width(Length::Shrink)` 会让 flex 第三阶段(fill 分配)不再
        // 执行,右图标栏就会缩到窗口中间——不要在不理解这个前提的情况下改写。
        let body = row![
            rail::icon_rail(self, Side::Left),
            column![]
                .extend(alert)
                .push(
                    row![
                        left_panel_area(self, ws, false),
                        divider_bar(
                            Divider::LeftRight,
                            byteui::theme::color::current().bg,
                            byteui::theme::color::current().bg,
                            Message::ColumnDragStart(Divider::LeftRight),
                        ),
                        right_panel_area(self, ws, false),
                    ]
                    .height(Length::Fill),
                )
                .push(
                    footbar::view(&self.footbar, self.notifications.unread_count())
                        .map(Message::Footbar)
                )
                .width(Length::Fill),
            rail::icon_rail(self, Side::Right),
        ];
        let base = column![top, body];

        let popped = if self.files.context_menu_is_some() {
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::Files(files::Message::ContextMenuClose));
            stack![
                base,
                dismiss,
                files::context_menu_popup(&self.files, self.locale.active_locale())
                    .map(Message::Files)
            ]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        } else if self.files.tab_context_menu_is_some() {
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::Files(files::Message::TabContextMenuClose));
            stack![
                base,
                dismiss,
                files::tab_context_menu_popup(&self.files, self.locale.active_locale())
                    .map(Message::Files)
            ]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        } else if self.preview_context_menu.is_some() {
            // 预览内选区右键 iced fallback(仅非 mac 会真的进入——mac 弹
            // 原生菜单、不存状态)。dismiss 层同 Files 右键菜单的既有约定。
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::PreviewSelectionMenuClose);
            stack![
                base,
                dismiss,
                files::preview_selection_context_menu_popup(
                    &self.preview_context_menu,
                    self.locale.active_locale(),
                )
            ]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        } else if ws.files.branch_picker_is_open() {
            // 分支切换弹层:窗口级浮层。下层铺一块透明 `MouseArea` 承接
            // "点弹层外的任何地方收起"(与右键菜单同款 dismiss 约定),弹层
            // 本体(`branch_picker_popup`)只占 git 底栏上方一隅。
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::Files(files::Message::BranchPickerClose));
            stack![
                base,
                dismiss,
                files::branch_picker_popup(&ws.files, self.locale.active_locale())
                    .map(Message::Files)
            ]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        } else if self.project_link_menu.is_some() {
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::ProjectLinkContextMenuClose);
            stack![base, dismiss, self.project_link_context_menu_popup()]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else if self.project_memory_menu.is_some() {
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::ProjectMemoryContextMenuClose);
            stack![base, dismiss, self.project_memory_context_menu_popup()]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else if self.category_context_menu.is_some() {
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::CategoryContextMenuClose);
            stack![base, dismiss, self.category_context_menu_popup()]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else if self.text_input_menu.is_some() {
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::TextInputMenuClose);
            stack![base, dismiss, self.text_input_menu_popup()]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else if self.database_source_menu.is_some() {
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::DatabaseSourceContextMenuClose);
            stack![base, dismiss, self.database_source_context_menu_popup()]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else if ws.agent_picker_open {
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::AgentPickerClose);
            stack![base, dismiss, agent_picker_popup(ws)]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else if self.project_add_menu_open {
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::ProjectAddMenuClose);
            stack![base, dismiss, topbar::project_add_menu_popup(self)]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else if ws.term_tab_overflow_anchor.is_some() {
            // 终端 tab 栏"溢出下拉"(V 按钮):窗口级 overlay,理由见
            // `terminal::term_tab_overflow_popup` 文档——必须在这里(顶层)
            // 拼,`anchor`/`window_size` 才与全窗口坐标系一致,否则位置算错
            // (验收反馈"菜单错位了")。
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::TermTabOverflowDismiss);
            match terminal::term_tab_overflow_popup(self, ws) {
                Some(popup) => stack![base, dismiss, popup]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
                None => stack![base, dismiss]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
            }
        } else if ws.preview_tab_overflow_anchor.is_some() {
            // 文件预览 tab 栏"溢出下拉",处理方式同上。
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::Preview(
                PanelKind::Files,
                dozer_panel_preview::Message::TabOverflowDismiss,
            ));
            match preview_tab_overflow_popup(self, ws, PreviewPaneKind::Files) {
                Some(popup) => stack![base, dismiss, popup]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
                None => stack![base, dismiss]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
            }
        } else if ws.project_preview_tab_overflow_anchor.is_some() {
            // Project 面板配对预览 tab 栏"溢出下拉",处理方式同上。
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::Preview(
                PanelKind::Project,
                dozer_panel_preview::Message::TabOverflowDismiss,
            ));
            match preview_tab_overflow_popup(self, ws, PreviewPaneKind::Project) {
                Some(popup) => stack![base, dismiss, popup]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
                None => stack![base, dismiss]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
            }
        } else if ws.ssh_tab_overflow_anchor.is_some() {
            // SSH 面板自己 tab 条"溢出下拉",处理方式同上。
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::Ssh(ssh::Message::TabOverflowDismiss));
            match ssh_tab_overflow_popup(self, ws) {
                Some(popup) => stack![base, dismiss, popup]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
                None => stack![base, dismiss]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
            }
        } else if ws.database.content().tab_overflow_anchor().is_some() {
            // Database 面板内容窗格 tab 栏"溢出下拉",处理方式同上;弹层本身
            // 用的是 database 扩展自己的 `Message`,`.map` 回顶层。
            let dismiss = MouseArea::new(
                container(column![])
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::Database(database::Message::TabOverflowDismiss));
            match database::tab_overflow_popup(self, &ws.database, self.locale.active_locale()) {
                Some(popup) => stack![base, dismiss, popup.map(Message::Database)]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
                None => stack![base, dismiss]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into(),
            }
        } else {
            // 始终用 `Stack` 作根,与上面两个分支(删确认弹窗 / 右键菜单)保持一致:
            // 右键菜单开关会把根 widget 类型在 `Column`(`base.into()`)与 `Stack`
            // 之间切换,而 iced 的 `Tree::diff` 在根 tag 变化时(见
            // `iced_core::widget::tree::Tree::diff`)会整体重建整棵树、丢掉所有
            // 嵌套状态——文件树 scrollable 的滚动偏移就在其中,于是右键后滚动条
            // 跳回顶部。统一成 `Stack` 后根 tag 恒定,`base` 子树被 reconcile 原地
            // 保留,滚动位置不再丢失。
            stack![base].into()
        };

        let with_maximize: Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> =
            if let Some(which) = self.maximized {
                stack![popped, maximize_overlay(self, ws, which)]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into()
            } else {
                popped
            };

        if self.rail_drag_confirmed() {
            stack![with_maximize, rail::rail_drag_ghost(self)]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else if self.tree_drag_confirmed() {
            stack![
                with_maximize,
                files::tree_drag_ghost(
                    self,
                    self.active_workspace()
                        .and_then(|ws| ws.files.tree_drag_ghost_source()),
                )
            ]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        } else {
            with_maximize
        }
    }
}

/// Todo 内容区 webview 的失败原因:先按当前语言渲染成文本再交给面板视图(共享库不认识宿主的解析器)。
fn todo_webview_failed(app: &crate::app::App) -> Option<String> {
    app.todo_webview
        .failed()
        .map(|text| crate::i18n::host_render(text, app.locale.active_locale()))
}

/// 左二预览 pane:表头 + tab 栏 + 地址栏;内容区本体是 wry webview
/// 子视图(不在 iced 树里),这里只留占位背景——无 tab 时显示提示文案。
/// 左一项目栏：项目卡（名称 + git 分支/脏 + 路径）+ 文件树；无项目时"打开项目…" + 最近。
/// 右一 AI 栏（P1j）：视图切换 [对话|Agents] + 对话列表（当前行金框高亮）。
/// 顶栏：左 Dozer 标题、中 并行项目页签行 + "＋"、右 金色目标胶囊 + 设置齿轮。
///
/// 参数从 `&Workspace` 改成 `&App`：页签行要读的是**外壳级**的
/// `projects`/`project_order`/`active_project_id`（哪些项目开着、什么顺序、
/// 谁在前台），单个 `Workspace` 里没有这份信息。目标胶囊仍只讲当前项目，
/// 从 `app.active_workspace()` 取——没有项目在前台时它自然不画。
///
/// 原先中间的 ⌘K 搜索框是视觉占位（没有任何交互接线），让位给页签行；
/// 搜索入口日后回来时应另找位置，不要再把页签挤掉。
/// 顶栏内容行直接吃满 `top_bar_height()` 并 `align_y(Center)` 垂直居中——
/// 高度由 `workspace.json` 的 `geometry.top_bar_height` 单一来源驱动。
/// (`MACOS_TRAFFIC_LIGHT_BAND_HEIGHT` 的 28px 顶对齐约定已废弃:用户要
/// 求顶栏用自身高度居中内容,不再贴 macOS 交通灯基准。)
///
/// Figma 设计稿(Dozer Phase 1 UI,node-id=87:31)里顶栏标题/页签/加号
/// 文字标的都是 Inter Medium——应用没绑定 Inter,用系统默认字体的
/// Medium 档位贴近这个字重意图,不引入新字体文件。
pub(crate) use byteui::theme::font::top_bar_font;

/// 上面那个的纯逻辑内核(可单测:构造 `Workspace` 需要 daemon + EventLoop,
/// headless 测试里造不出来,与本文件既有约定一致)。`agent == Unknown` 的
/// 会话(纯 shell/git shell/hook 还没上报过——`SessionInfo::agent` 文档:
/// "首个 hook 事件到达前恒 Unknown")不参与正常优先级竞争,它们的
/// `AgentState` 只是从未被真实 hook 改写过的默认值,不代表真实"空闲"——
/// 混进竞争会让纯 shell 页签显示成跟真实 agent 完成一轮工作同款的
/// cyan"空闲"点,分不清"agent 真空下来了"和"这压根不是 agent 会话"。
/// 若项目里**还有**真实 agent 存活,优先级/颜色照旧只看那些;若存活会话
/// **全是** Unknown,显示"死会话"灰点(不是"没有点"——用户仍要看得出这个
/// 项目有存活会话,只是状态不可知)。
pub(crate) fn project_dot(alive: &[(AgentState, AgentKind)]) -> Option<Color> {
    let real_states: Vec<AgentState> = alive
        .iter()
        .filter(|(_, agent)| *agent != AgentKind::Unknown)
        .map(|(state, _)| *state)
        .collect();
    if let Some(state) = winning_agent_state(&real_states) {
        return Some(agent_state_dot(state));
    }
    if alive.iter().any(|(_, agent)| *agent == AgentKind::Unknown) {
        return Some(byteui::theme::color::current().dim);
    }
    None
}

/// 一组存活会话状态里"最值得关注"的那个(2026-08-17 用户重新定案的优先级):
/// AwaitingInput(agent 在等你)> Running(还在跑)> TurnEnded(该你出手了)
/// > Idle > 无存活会话(`None`,不画点)。
///
/// 与 [`agent_state_dot`] 分家是为了让 `Stub` 页签也能用:启动恢复时那些还没
/// 促成的页签手上只有 daemon 的 `SessionInfo` 列表,没有 `Workspace`,但"哪个
/// 状态优先"这条规则必须与 `Loaded` 页签**完全一致**,不能各写一份
/// (最终审查 Required Fix #5)。
pub(crate) fn winning_agent_state(alive_states: &[AgentState]) -> Option<AgentState> {
    [
        AgentState::AwaitingInput,
        AgentState::Running,
        AgentState::TurnEnded,
        AgentState::Idle,
    ]
    .into_iter()
    .find(|candidate| alive_states.contains(candidate))
}

/// 页签要不要闪红:有事卡着等用户——某个会话在等输入,或 `blocked`(有审批在等等)。
pub(crate) fn needs_user(alive_states: &[AgentState], blocked: bool) -> bool {
    blocked || alive_states.contains(&AgentState::AwaitingInput)
}

/// 闪烁半周期。
pub(crate) const BLINK_HALF_MS: u128 = 500;

/// 闪烁红点此刻的不透明度。
pub(crate) fn blink_alpha(since_start_ms: u128) -> f32 {
    if (since_start_ms / BLINK_HALF_MS).is_multiple_of(2) {
        1.0
    } else {
        0.25
    }
}

/// 所有页签共用一个相位,一起明暗。
pub(crate) fn blink_now() -> f32 {
    static START: std::sync::LazyLock<std::time::Instant> =
        std::sync::LazyLock::new(std::time::Instant::now);
    blink_alpha(START.elapsed().as_millis())
}

/// 胜出状态 → 颜色。不另造一套表,直接问既有 `dot_color`——页签点与 tab
/// 点讲的是同一种语言,两份颜色表迟早会漂。
pub(crate) fn agent_state_dot(state: AgentState) -> Color {
    dot_color(state, true)
}

/// 启动恢复时给每个 `Stub` 页签算后台活动状态:从 daemon 一次性吐出的全量
/// 会话列表里,挑出属于该项目的**存活**会话,套用与 `Loaded` 页签相同的优先级。
///
/// 为什么非要有这一步:重启后除了上次聚焦的那一个,**所有**页签都是 `Stub`,
/// 而 `Stub` 手上没有会话列表 → 指示点恒为空。也就是说"切走了还想知道另一个
/// 项目有没有在动"这个整套功能存在的核心理由(设计文档 §6),在最常见的
/// "刚打开 app"场景下完全不工作。这里只额外花一次 `list()` 往返、不促成任何
/// `Workspace`,懒加载照旧(最终审查 Required Fix #5)。
pub(crate) fn stub_activity(sessions: &[SessionInfo], project_id: i64) -> Option<Color> {
    let alive: Vec<(AgentState, AgentKind)> = sessions
        .iter()
        .filter(|s| s.alive && s.project_id == Some(project_id))
        .map(|s| (s.agent_state, s.agent))
        .collect();
    project_dot(&alive)
}

/// 面板区里某块 pane 在外框圆角处要收圆的外角:`Left`/`Right` 配对视图里
/// 左 pane 收左侧、右 pane 收右侧;`All` 是 Web 单 pane 收全部四角;`None`
/// 不收(放大态下 pane 直接撑满放大盒子,外框由金色浮层负责,方角才对)。
#[derive(Clone, Copy)]
pub(crate) enum PaneCorner {
    None,
    Left,
    Right,
    All,
}

/// 只保留下方两个圆角:叠在圆角外框里的底板要跟着圆,否则直角会盖住外框。
fn bottom_corners(outer: Border) -> Border {
    Border {
        radius: Radius {
            top_left: 0.0,
            top_right: 0.0,
            ..outer.radius
        },
        ..outer
    }
}

/// 群聊详情:原生头部(标题行 + 选中群时的信息行),下面是网页的底壳。
/// 头部高度与 `webview_geometry::group_chat_header_height` 对应。
fn group_chat_detail<'a>(
    app: &'a App,
    ws: &'a crate::workspace::Workspace,
    width: Length,
    outer: Border,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let locale = app.locale.active_locale();
    let collapse = app.list_collapse_button(crate::panel_host::CollapseButton {
        kind: PanelKind::GroupChat,
        collapsed: app.list_collapsed(PanelKind::GroupChat),
        hover_id: HoverId::list_collapse(PanelKind::GroupChat),
        tooltip_collapse: crate::i18n::host_text("panel.collapse_list", "Collapse list", locale)
            .into(),
        tooltip_expand: crate::i18n::host_text("panel.expand_list", "Expand list", locale).into(),
        on_select: Message::TogglePanelListCollapse(PanelKind::GroupChat),
        on_hover: |h| Message::Hover(HoverId::list_collapse(PanelKind::GroupChat), h),
    });
    let title = container(homespace::home_panel_head_with_actions(
        byteui::interaction::icons::IconKind::SquareSparkles,
        dozer_panel_group_chat::i18n::t("head.list", "Group chat", locale),
        Some(collapse),
    ))
    .padding(theme::region::project_pane().padding);
    let mut content = column![title];
    if let Some(row) = group_chat::summary_row(
        &ws.group_chat,
        app,
        ws.project.as_ref().map(|p| p.id).unwrap_or_default(),
    ) {
        content = content.push(row.map(Message::GroupChat));
    }
    content = content.push(
        group_chat::content_pane(
            app.group_chat_webview.failed(),
            app,
            Length::Fill,
            bottom_corners(outer),
        )
        .map(Message::GroupChatShell),
    );
    container(content)
        .width(width)
        .height(Length::Fill)
        .style(move |_theme: &iced_widget::Theme| container::Style {
            background: Some(byteui::theme::color::current().panel.into()),
            border: outer,
            ..container::Style::default()
        })
        .into()
}

/// 把 `left_zone`/`right_zone` 的圆角背景"透"到内部 pane 上:iced 的
/// `Container::clip(true)` 只把子元素裁成**矩形**,裁不出圆角,所以 pane
/// 自己的方角会戳出 zone 的圆角 CARD 背景,在四角形成小尖角。让 pane 的外
/// 圆角跟随 zone 圆角(半径减掉 zone 内边距),方角就被收进圆角里,只在外
/// 侧那一边收(`corner` 决定),配对的内部接缝仍是方角(本来就藏在 zone 内)。
pub(crate) fn zone_pane_border(zone: theme::region::RegionStyle, corner: PaneCorner) -> Border {
    let r = zone.border.map(|b| b.radius.top_left).unwrap_or(0.0);
    let r = (r - zone.padding.top).max(0.0);
    let radius = match corner {
        PaneCorner::None => Radius::from(0.0),
        PaneCorner::All => Radius::from(r),
        PaneCorner::Left => Radius {
            top_left: r,
            bottom_left: r,
            ..Radius::from(0.0)
        },
        PaneCorner::Right => Radius {
            top_right: r,
            bottom_right: r,
            ..Radius::from(0.0)
        },
    };
    Border {
        color: Color::TRANSPARENT,
        width: 0.0,
        radius,
    }
}

/// 渲染"某一种面板"的内容——`left_panel_area`/`right_panel_area` 共用。
///
/// Stage 4a 给图标栏面板加了跨栏拖拽后,`left_view` 可以是原先挂右栏的
/// `Agent`/`Conversations`/`Usage`/`Acceptance`,`right_view` 也可以是原先
/// 挂左栏的 `Files`/`GitLog`/`Todo`/`Project`/`Database`/`Ssh`/`Web`——
/// 之前两侧各自 `match` 里那行 `_ => unreachable!("Stage 1 ... 面板还固定
/// 在各自原侧")` 已经不成立,再碰到跨栏后的对侧面板会在渲染期直接 abort
/// (GUI 拖拽核对抓到的崩溃)。
///
/// 所以把"渲染一个面板"抽到这里做穷尽 `match`。每个分支只依赖
/// `zone`(外框主题与内部分割线配色)和 `lc/rc/ac`(pane 圆角朝向),由两侧
/// 各自传入自己那一侧的主题——除此之外同一面板在左/右栏渲染完全一致
/// (内部分割线用的 `Divider` variant 是面板固有属性,和挂哪条栏无关;
/// `panel_mirrored(kind)` 已经按当前实际所在栏算出是否镜像、自行翻转
/// `row!` 顺序)。各面板分割线的几何(`apply_column_drag`)已经由
/// Task 5/6 做成 side+镜像感知,这里只需正确渲染,无需再按左/右分支。
pub(crate) fn panel_body<'a>(
    app: &'a App,
    ws: &'a Workspace,
    kind: PanelKind,
    zone: theme::region::RegionStyle,
    lc: PaneCorner,
    rc: PaneCorner,
    ac: PaneCorner,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    match kind {
        PanelKind::Files => {
            if app.dims.files_tree_collapsed {
                // 收起文件树:整个配对宽度都交给预览,项目树列表与分隔线都不
                // 渲染。`files_split` 比例保留,展开时按原比例恢复。
                return preview_pane(app, ws, Length::Fill, zone_pane_border(zone, ac));
            }
            let (list_portion, content_portion) = split_portions(app.dims.files_split);
            let list_pane: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
                if ws.project.is_some() {
                    files::view(
                        &ws.files,
                        app,
                        Length::FillPortion(list_portion),
                        zone_pane_border(zone, lc),
                        app.hover_progress(HoverId::search_submit(PanelKind::Files)),
                        app.hover_progress(HoverId::named(PanelKind::Files, "dotfiles")),
                        app.hover_progress(HoverId::named(PanelKind::Files, "branch_switch")),
                    )
                    .map(Message::Files)
                } else {
                    no_project_placeholder(
                        ws,
                        Length::FillPortion(list_portion),
                        zone_pane_border(zone, lc),
                        app.locale.active_locale(),
                    )
                };
            let preview = preview_pane(
                app,
                ws,
                Length::FillPortion(content_portion),
                zone_pane_border(zone, rc),
            );
            let list_bg = theme::region::project_pane()
                .background
                .unwrap_or(byteui::theme::color::current().bg);
            let preview_bg = theme::region::preview_pane()
                .background
                .unwrap_or(byteui::theme::color::current().bg);
            if app.panel_mirrored(PanelKind::Files) {
                row![
                    preview,
                    divider_bar(
                        Divider::LeftPairSplit,
                        preview_bg,
                        list_bg,
                        Message::ColumnDragStart(Divider::LeftPairSplit),
                    ),
                    list_pane,
                ]
                .width(Length::Fill)
                .into()
            } else {
                row![
                    list_pane,
                    divider_bar(
                        Divider::LeftPairSplit,
                        list_bg,
                        preview_bg,
                        Message::ColumnDragStart(Divider::LeftPairSplit),
                    ),
                    preview,
                ]
                .width(Length::Fill)
                .into()
            }
        }
        PanelKind::GitLog => git_log::view(
            app,
            &app.git_log,
            app.dims.git_log_split,
            app.panel_mirrored(PanelKind::GitLog),
        )
        .map(Message::GitLog),
        PanelKind::Todo => {
            let collapsed = app.list_collapsed(PanelKind::Todo);
            // 列表列收起:内容拿满整个配对宽度,侧栏不渲染。
            if collapsed {
                return todo::view(
                    app,
                    &ws.todo,
                    todo_webview_failed(app),
                    todo::TodoPaneGeometry {
                        sidebar_width: Length::Fixed(0.0),
                        sidebar_outer: Border::default(),
                        content_width: Length::Fill,
                        content_outer: zone_pane_border(zone, ac),
                    },
                )
                .1
                .map(Message::Todo);
            }
            let (list_portion, content_portion) = split_portions(app.dims.todo_split);
            let (sidebar_pane, content_pane) = todo::view(
                app,
                &ws.todo,
                todo_webview_failed(app),
                todo::TodoPaneGeometry {
                    sidebar_width: Length::FillPortion(list_portion),
                    sidebar_outer: zone_pane_border(zone, lc),
                    content_width: Length::FillPortion(content_portion),
                    content_outer: zone_pane_border(zone, rc),
                },
            );
            let sidebar = sidebar_pane.map(Message::Todo);
            let content = content_pane.map(Message::Todo);
            let sidebar_bg = theme::region::project_pane()
                .background
                .unwrap_or(byteui::theme::color::current().bg);
            let content_bg = theme::region::preview_pane()
                .background
                .unwrap_or(byteui::theme::color::current().bg);
            if app.panel_mirrored(PanelKind::Todo) {
                row![
                    content,
                    divider_bar(
                        Divider::TodoSplit,
                        content_bg,
                        sidebar_bg,
                        Message::ColumnDragStart(Divider::TodoSplit),
                    ),
                    sidebar,
                ]
                .width(Length::Fill)
                .into()
            } else {
                row![
                    sidebar,
                    divider_bar(
                        Divider::TodoSplit,
                        sidebar_bg,
                        content_bg,
                        Message::ColumnDragStart(Divider::TodoSplit),
                    ),
                    content,
                ]
                .width(Length::Fill)
                .into()
            }
        }
        PanelKind::Project => {
            if app.list_collapsed(PanelKind::Project) {
                return project_preview_pane(app, ws, Length::Fill, zone_pane_border(zone, ac));
            }
            let (list_portion, content_portion) = split_portions(app.dims.project_split);
            let info_pane: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
                project::view(
                    app,
                    &ws.project_panel,
                    ws.project.as_ref(),
                    Length::FillPortion(list_portion),
                    zone_pane_border(zone, lc),
                    crate::host_adapters::project_panel::pane_hover(app),
                    app.locale.active_locale(),
                );
            let preview = project_preview_pane(
                app,
                ws,
                Length::FillPortion(content_portion),
                zone_pane_border(zone, rc),
            );
            let info_bg = theme::region::project_pane()
                .background
                .unwrap_or(byteui::theme::color::current().bg);
            let preview_bg = theme::region::preview_pane()
                .background
                .unwrap_or(byteui::theme::color::current().bg);
            if app.panel_mirrored(PanelKind::Project) {
                row![
                    preview,
                    divider_bar(
                        Divider::ProjectSplit,
                        preview_bg,
                        info_bg,
                        Message::ColumnDragStart(Divider::ProjectSplit),
                    ),
                    info_pane,
                ]
                .width(Length::Fill)
                .into()
            } else {
                row![
                    info_pane,
                    divider_bar(
                        Divider::ProjectSplit,
                        info_bg,
                        preview_bg,
                        Message::ColumnDragStart(Divider::ProjectSplit),
                    ),
                    preview,
                ]
                .width(Length::Fill)
                .into()
            }
        }
        PanelKind::Database => {
            // 数据库面板需要项目已打开才能读写 `.dozer/database.json`。
            if ws.project.is_none() {
                return column![].into();
            }
            if app.list_collapsed(PanelKind::Database) {
                return database::content_pane(
                    app,
                    &ws.database,
                    ws.project.as_ref().map(|p| p.id).unwrap_or_default(),
                    app.tab_drag_epoch,
                    Length::Fill,
                    zone_pane_border(zone, ac),
                    app.locale.active_locale(),
                )
                .map(Message::Database);
            }
            let (list_portion, content_portion) = split_portions(app.dims.database_split);
            let list_pane = database::view(
                app,
                &ws.database,
                Length::FillPortion(list_portion),
                zone_pane_border(zone, lc),
                app.locale.active_locale(),
            )
            .map(Message::Database);
            let content_pane = database::content_pane(
                app,
                &ws.database,
                ws.project.as_ref().map(|p| p.id).unwrap_or_default(),
                app.tab_drag_epoch,
                Length::FillPortion(content_portion),
                zone_pane_border(zone, rc),
                app.locale.active_locale(),
            )
            .map(Message::Database);
            let list_bg = theme::region::project_pane()
                .background
                .unwrap_or(byteui::theme::color::current().bg);
            let content_bg = theme::region::preview_pane()
                .background
                .unwrap_or(byteui::theme::color::current().bg);
            if app.panel_mirrored(PanelKind::Database) {
                row![
                    content_pane,
                    divider_bar(
                        Divider::DatabaseSplit,
                        content_bg,
                        list_bg,
                        Message::ColumnDragStart(Divider::DatabaseSplit),
                    ),
                    list_pane,
                ]
                .width(Length::Fill)
                .into()
            } else {
                row![
                    list_pane,
                    divider_bar(
                        Divider::DatabaseSplit,
                        list_bg,
                        content_bg,
                        Message::ColumnDragStart(Divider::DatabaseSplit),
                    ),
                    content_pane,
                ]
                .width(Length::Fill)
                .into()
            }
        }
        PanelKind::Ssh => {
            // 同 Files/Database 面板:`ws.project.is_none()` 是 Stub→Loaded
            // 促成期间的占位态。
            if ws.project.is_none() {
                return column![].into();
            }
            if app.list_collapsed(PanelKind::Ssh) {
                return ssh_terminal_pane(app, ws, Length::Fill, zone_pane_border(zone, ac));
            }
            let (list_portion, content_portion) = split_portions(app.dims.ssh_split);
            let list_pane = ssh::view(
                app,
                &ws.ssh,
                Length::FillPortion(list_portion),
                zone_pane_border(zone, lc),
            )
            .map(Message::Ssh);
            let terminal = ssh_terminal_pane(
                app,
                ws,
                Length::FillPortion(content_portion),
                zone_pane_border(zone, rc),
            );
            let list_bg = theme::region::project_pane()
                .background
                .unwrap_or(byteui::theme::color::current().bg);
            let terminal_bg = theme::region::preview_pane()
                .background
                .unwrap_or(byteui::theme::color::current().bg);
            if app.panel_mirrored(PanelKind::Ssh) {
                row![
                    terminal,
                    divider_bar(
                        Divider::SshSplit,
                        terminal_bg,
                        list_bg,
                        Message::ColumnDragStart(Divider::SshSplit),
                    ),
                    list_pane,
                ]
                .width(Length::Fill)
                .into()
            } else {
                row![
                    list_pane,
                    divider_bar(
                        Divider::SshSplit,
                        list_bg,
                        terminal_bg,
                        Message::ColumnDragStart(Divider::SshSplit),
                    ),
                    terminal,
                ]
                .width(Length::Fill)
                .into()
            }
        }
        PanelKind::Web => browser::view(
            app,
            &ws.browser,
            ws.project.as_ref().map(|p| p.id),
            app.browser_bookmarks_width(),
            Length::Fill,
            zone_pane_border(zone, ac),
            // 浏览器不镜像:收藏夹恒在网页右侧。
            false,
        )
        .map(Message::Browser),
        PanelKind::Agent => {
            if app.list_collapsed(PanelKind::Agent) {
                return terminal::terminal_pane(app, ws, Length::Fill, zone_pane_border(zone, ac));
            }
            let (list_portion, content_portion) = split_portions(app.dims.agent_split);
            let terminal = terminal::terminal_pane(
                app,
                ws,
                Length::FillPortion(content_portion),
                zone_pane_border(zone, lc),
            );
            let list = agent_list_pane(
                app,
                ws,
                Length::FillPortion(list_portion),
                zone_pane_border(zone, rc),
            );
            let terminal_bg = theme::region::terminal_pane()
                .background
                .unwrap_or(byteui::theme::color::current().bg);
            let list_bg = theme::region::agent_list_pane()
                .background
                .unwrap_or(byteui::theme::color::current().bg);
            if app.panel_mirrored(PanelKind::Agent) {
                row![
                    list,
                    divider_bar(
                        Divider::RightPairSplit,
                        list_bg,
                        terminal_bg,
                        Message::ColumnDragStart(Divider::RightPairSplit),
                    ),
                    terminal,
                ]
                .width(Length::Fill)
                .into()
            } else {
                row![
                    terminal,
                    divider_bar(
                        Divider::RightPairSplit,
                        terminal_bg,
                        list_bg,
                        Message::ColumnDragStart(Divider::RightPairSplit),
                    ),
                    list,
                ]
                .width(Length::Fill)
                .into()
            }
        }
        PanelKind::Conversations => {
            if app.list_collapsed(PanelKind::Conversations) {
                return review_content_pane(app, ws, Length::Fill, zone_pane_border(zone, ac));
            }
            let (list_portion, content_portion) = split_portions(app.dims.conversations_split);
            let review = review_content_pane(
                app,
                ws,
                Length::FillPortion(content_portion),
                zone_pane_border(zone, lc),
            );
            let list = dozer_panel_conversations::view::conversations_list(
                app,
                &ws.conversations,
                &crate::host_adapters::conversations_panel::WorkspaceTodos(ws),
                dozer_panel_conversations::adapter::ConversationsCapabilities::all(),
                Length::FillPortion(list_portion),
                zone_pane_border(zone, rc),
            );
            let review_bg = theme::region::review_content_pane()
                .background
                .unwrap_or(byteui::theme::color::current().bg);
            let list_bg = theme::region::conversation_list_pane()
                .background
                .unwrap_or(byteui::theme::color::current().bg);
            if app.panel_mirrored(PanelKind::Conversations) {
                row![
                    list,
                    divider_bar(
                        Divider::RightPairSplit,
                        list_bg,
                        review_bg,
                        Message::ColumnDragStart(Divider::RightPairSplit),
                    ),
                    review,
                ]
                .width(Length::Fill)
                .into()
            } else {
                row![
                    review,
                    divider_bar(
                        Divider::RightPairSplit,
                        review_bg,
                        list_bg,
                        Message::ColumnDragStart(Divider::RightPairSplit),
                    ),
                    list,
                ]
                .width(Length::Fill)
                .into()
            }
        }
        PanelKind::Usage => {
            // 加载中/还没数据时没有 agent 筛选栏可拼(同改造前
            // `sidebar: Option<..>` 为 `None` 时的行为),内容侧独占全宽。
            if !ws.usage.has_agent_filter() {
                return usage::content_pane(
                    app,
                    app.list_collapsed(PanelKind::Usage),
                    &ws.usage,
                    Length::Fill,
                    zone_pane_border(zone, ac),
                    app.locale.active_locale(),
                );
            }
            if app.list_collapsed(PanelKind::Usage) {
                return usage::content_pane(
                    app,
                    true,
                    &ws.usage,
                    Length::Fill,
                    zone_pane_border(zone, ac),
                    app.locale.active_locale(),
                );
            }
            let (list_portion, content_portion) = split_portions(app.dims.usage_split);
            let content_pane = usage::content_pane(
                app,
                false,
                &ws.usage,
                Length::FillPortion(content_portion),
                zone_pane_border(zone, lc),
                app.locale.active_locale(),
            );

            let list_pane = usage::list_pane(
                app,
                &ws.usage,
                Length::FillPortion(list_portion),
                zone_pane_border(zone, rc),
                app.locale.active_locale(),
            );

            let content_bg = byteui::theme::color::current().panel;
            let list_bg = byteui::theme::color::current().bg;
            if app.panel_mirrored(PanelKind::Usage) {
                row![
                    list_pane,
                    divider_bar(
                        Divider::UsageSplit,
                        list_bg,
                        content_bg,
                        Message::ColumnDragStart(Divider::UsageSplit),
                    ),
                    content_pane,
                ]
                .width(Length::Fill)
                .into()
            } else {
                row![
                    content_pane,
                    divider_bar(
                        Divider::UsageSplit,
                        content_bg,
                        list_bg,
                        Message::ColumnDragStart(Divider::UsageSplit),
                    ),
                    list_pane,
                ]
                .width(Length::Fill)
                .into()
            }
        }
        PanelKind::CodeHealth => {
            // 2026-09-20 改为两栏：左边检测结果内容，右边分类导航（Rust / UI
            // 代码健康度）。同 Usage 面板的"内容在前、列表在后"分栏模式。
            let (list_portion, content_portion) = split_portions(app.dims.codehealth_split);
            let content_pane = codehealth::content_pane(
                app.codehealth_webview.failed(),
                app.locale.active_locale(),
                Length::FillPortion(content_portion),
                zone_pane_border(zone, lc),
            )
            .map(Message::CodeHealth);
            let list_pane = codehealth::list_pane(
                &ws.codehealth,
                app.locale.active_locale(),
                Length::FillPortion(list_portion),
                zone_pane_border(zone, rc),
            )
            .map(Message::CodeHealth);
            let content_bg = byteui::theme::color::current().panel;
            let list_bg = byteui::theme::color::current().bg;
            if app.panel_mirrored(PanelKind::CodeHealth) {
                row![
                    list_pane,
                    divider_bar(
                        Divider::CodeHealthSplit,
                        list_bg,
                        content_bg,
                        Message::ColumnDragStart(Divider::CodeHealthSplit),
                    ),
                    content_pane,
                ]
                .width(Length::Fill)
                .into()
            } else {
                row![
                    content_pane,
                    divider_bar(
                        Divider::CodeHealthSplit,
                        content_bg,
                        list_bg,
                        Message::ColumnDragStart(Divider::CodeHealthSplit),
                    ),
                    list_pane,
                ]
                .width(Length::Fill)
                .into()
            }
        }
        PanelKind::GroupChat => {
            // 两栏:左侧聊天详情(webview 盖在原生壳之上,见
            // `group_chat::content_pane`)+ 右侧原生群列表(选择/新建/删除群)。
            // 群列表收起时详情独占整条配对宽,同 Usage/CodeHealth。
            if app.list_collapsed(PanelKind::GroupChat) {
                return group_chat_detail(app, ws, Length::Fill, zone_pane_border(zone, ac));
            }
            let (list_portion, content_portion) = split_portions(app.dims.group_chat_split);
            let content_pane = group_chat_detail(
                app,
                ws,
                Length::FillPortion(content_portion),
                zone_pane_border(zone, lc),
            );
            let list_pane = group_chat::list_pane(
                &ws.group_chat,
                app,
                ws.project.as_ref().map(|p| p.id).unwrap_or_default(),
                Length::FillPortion(list_portion),
                zone_pane_border(zone, rc),
            )
            .map(Message::GroupChat);
            let content_bg = byteui::theme::color::current().panel;
            let list_bg = theme::region::group_chat_list_pane()
                .background
                .unwrap_or(byteui::theme::color::current().bg);
            if app.panel_mirrored(PanelKind::GroupChat) {
                row![
                    list_pane,
                    divider_bar(
                        Divider::GroupChatSplit,
                        list_bg,
                        content_bg,
                        Message::ColumnDragStart(Divider::GroupChatSplit),
                    ),
                    content_pane,
                ]
                .width(Length::Fill)
                .into()
            } else {
                row![
                    content_pane,
                    divider_bar(
                        Divider::GroupChatSplit,
                        content_bg,
                        list_bg,
                        Message::ColumnDragStart(Divider::GroupChatSplit),
                    ),
                    list_pane,
                ]
                .width(Length::Fill)
                .into()
            }
        }
        PanelKind::App(slot) => app_panel_pane(app, slot, zone_pane_border(zone, PaneCorner::All)),
    }
}

/// 应用面板的内容(bytehost A4b2):按 `app_host::State::view_model` 画应用当前状况与可做的操作。
/// 应用在跑且地址就绪时 wry webview 盖在整个面板上(见 `webview_geometry`),这里只是它下面的底;
/// 其余状态(未运行/启动中/打开失败/宿主不可用/崩溃)靠这里告诉用户发生了什么。
fn app_panel_pane<'a>(
    app: &'a App,
    slot: AppSlot,
    border: Border,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    use crate::extensions::app_host::{LogsView, Message as M, PanelView as V};
    let colors = byteui::theme::color::current();
    let locale = app.locale.active_locale();
    let on_press = |m: M| Message::AppHost(m);
    let view = app.app_host.view_model(slot);

    // 运行时/依赖问题页:标题/详情来自 `issue_texts`。运行时缺失给「去设置安装」,
    // 依赖安装失败没有可"去设置"的东西,改成「查看日志」(安装输出在应用日志里)。
    if let V::RuntimeIssue(issue) = &view {
        let (headline, detail) = crate::extensions::app_host::issue_texts(issue);
        let mut body = column![
            text(app.app_host.display_name(slot))
                .size(byteui::theme::font::body())
                .color(colors.cream),
            text(headline)
                .size(byteui::theme::font::body())
                .color(colors.dim),
            text(detail)
                .size(byteui::theme::font::body())
                .color(colors.dim),
        ]
        .spacing(8)
        .align_x(iced_widget::core::alignment::Horizontal::Center);
        let primary = match issue {
            bytehost_apps::proto::AppIssue::DependencyInstall { .. } => iced_widget::button(
                text(crate::i18n::host_text("app.view_logs", "View Logs", locale))
                    .size(byteui::theme::font::body()),
            )
            .padding([4, 12])
            .on_press(on_press(M::ShowLogs(slot)))
            .style(byteui::feedback::dialog::action_button_style(colors.gold)),
            _ => iced_widget::button(
                text(crate::i18n::host_text(
                    "app.install_in_settings",
                    "Install in Settings",
                    locale,
                ))
                .size(byteui::theme::font::body()),
            )
            .padding([4, 12])
            .on_press(on_press(M::OpenRuntimeSettings))
            .style(byteui::feedback::dialog::action_button_style(colors.gold)),
        };
        body = body.push(
            row![
                primary,
                iced_widget::button(
                    text(crate::i18n::host_text("common.retry", "Retry", locale))
                        .size(byteui::theme::font::body()),
                )
                .padding([4, 12])
                .on_press(on_press(M::Start(slot)))
                .style(byteui::feedback::dialog::action_button_style(colors.dim)),
            ]
            .spacing(8),
        );
        // 依赖安装失败页可以展开应用日志看安装输出;运行时缺失页没有日志含义。
        if matches!(
            issue,
            bytehost_apps::proto::AppIssue::DependencyInstall { .. }
        ) {
            let logs = app.app_host.logs_view(slot);
            if logs != LogsView::Hidden {
                body = body.push(render_logs_body(logs, colors.dim, slot, locale));
            }
        }
        return container(body)
            .center(Length::Fill)
            .style(move |_t: &iced_widget::Theme| container::Style {
                background: Some(byteui::theme::color::current().panel.into()),
                border,
                ..container::Style::default()
            })
            .into();
    }

    let crashed = matches!(view, V::Crashed(_));
    let (headline, detail, action): (String, Option<String>, Option<(String, M)>) = match view {
        V::HostUnavailable(reason) => (
            crate::i18n::host_text("app.host_unavailable", "App host unavailable", locale),
            Some(reason),
            None,
        ),
        V::Loading => (
            crate::i18n::host_text("app.reading_state", "Reading app state…", locale),
            None,
            None,
        ),
        V::Disconnected => (
            crate::i18n::host_text(
                "app.cannot_connect_dozerd",
                "Cannot connect to dozerd",
                locale,
            ),
            Some(crate::i18n::host_text(
                "app.state_unavailable_detail",
                "App state is temporarily unavailable; it will recover once connected",
                locale,
            )),
            None,
        ),
        V::Missing => (
            crate::i18n::host_text(
                "app.not_in_installed_list",
                "This app is no longer in the installed list",
                locale,
            ),
            None,
            None,
        ),
        V::Stopped => (
            crate::i18n::host_text("app.not_running", "App not running", locale),
            None,
            Some((
                crate::i18n::host_text("app.start", "Start", locale),
                M::Start(slot),
            )),
        ),
        V::Busy(text) => (text.into(), None, None),
        V::Opening => (
            crate::i18n::host_text("app.opening", "Opening…", locale),
            None,
            None,
        ),
        V::OpenFailed => (
            crate::i18n::host_text("app.open_failed", "Open failed", locale),
            Some(crate::i18n::host_text(
                "app.open_failed_detail",
                "Click the sidebar icon again to retry, or stop the app first",
                locale,
            )),
            Some((
                crate::i18n::host_text("app.stop", "Stop", locale),
                M::Stop(slot),
            )),
        ),
        V::Running => (
            crate::i18n::host_text("app.running", "App running", locale),
            None,
            None,
        ),
        V::Crashed(reason) => (
            crate::i18n::host_text("app.exited", "App exited", locale),
            Some(reason),
            Some((
                crate::i18n::host_text("app.restart", "Restart", locale),
                M::Start(slot),
            )),
        ),
        // 上面已单独处理(带两个按钮),这里不会到达。
        V::RuntimeIssue(_) => (
            crate::i18n::host_text("app.runtime_required", "Runtime required", locale),
            None,
            None,
        ),
    };
    let mut body = column![
        text(app.app_host.display_name(slot))
            .size(byteui::theme::font::body())
            .color(colors.cream),
        text(headline)
            .size(byteui::theme::font::body())
            .color(colors.dim),
    ]
    .spacing(8)
    .align_x(iced_widget::core::alignment::Horizontal::Center);
    if let Some(detail) = detail {
        body = body.push(
            text(detail)
                .size(byteui::theme::font::body())
                .color(colors.dim),
        );
    }

    // 崩溃页才有日志区:按钮行 + (展开时)日志文本。
    let logs = app.app_host.logs_view(slot);
    if crashed {
        let mut buttons = row![].spacing(8);
        if let Some((label, msg)) = action {
            buttons = buttons.push(
                iced_widget::button(text(label).size(byteui::theme::font::body()))
                    .padding([4, 12])
                    .on_press(on_press(msg))
                    .style(byteui::feedback::dialog::action_button_style(colors.gold)),
            );
        }
        let (log_label, log_msg) = match logs {
            LogsView::Hidden | LogsView::Loading => (
                crate::i18n::host_text("app.view_logs", "View Logs", locale),
                M::ShowLogs(slot),
            ),
            _ => (
                crate::i18n::host_text("app.hide_logs", "Hide Logs", locale),
                M::HideLogs(slot),
            ),
        };
        buttons = buttons.push(
            iced_widget::button(text(log_label).size(byteui::theme::font::body()))
                .padding([4, 12])
                .on_press(on_press(log_msg))
                .style(byteui::feedback::dialog::action_button_style(colors.dim)),
        );
        body = body.push(buttons);
        if logs != LogsView::Hidden {
            body = body.push(render_logs_body(logs, colors.dim, slot, locale));
        }
    } else if let Some((label, msg)) = action {
        body = body.push(
            iced_widget::button(text(label).size(byteui::theme::font::body()))
                .padding([4, 12])
                .on_press(on_press(msg))
                .style(byteui::feedback::dialog::action_button_style(colors.gold)),
        );
    }

    container(body)
        .center(Length::Fill)
        .style(move |_t: &iced_widget::Theme| container::Style {
            background: Some(byteui::theme::color::current().panel.into()),
            border,
            ..container::Style::default()
        })
        .into()
}

/// 应用崩溃页与依赖安装失败页共用的日志区:加载中/截断提示/失败原因/等宽正文
/// (系统默认字体 + `Shaping::Advanced`,不贴边、可滚动)。滚动位置由滚动区自己的
/// `Id` 定位,贴底跟随时由 `App::take_log_scroll` 每帧钉到底部;`on_scroll` 回报
/// 是否贴底。
fn render_logs_body<'a>(
    logs: crate::extensions::app_host::LogsView,
    dim: Color,
    slot: AppSlot,
    locale: &str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    use crate::extensions::app_host::{LogsView, Message as M};
    let item = |label: String| {
        text(label)
            .size(byteui::theme::font::body())
            .color(dim)
            .into()
    };
    match logs {
        LogsView::Loading => item(crate::i18n::host_text(
            "app.reading_logs",
            "Reading logs…",
            locale,
        )),
        LogsView::Loaded { text, truncated } => {
            let mut col = column![].spacing(8).width(Length::Fill);
            if truncated {
                col = col.push(item(crate::i18n::host_text(
                    "app.logs_truncated",
                    "Showing only the last lines",
                    locale,
                )));
            }
            let lines = iced_widget::text(text)
                .size(byteui::theme::font::body())
                .color(crate::extensions::app_logs::log_text_color(
                    &byteui::theme::color::current(),
                ))
                .font(Font::default())
                .shaping(iced_widget::core::text::Shaping::Advanced)
                .width(Length::Fill);
            col = col.push(
                iced_widget::scrollable(container(lines).width(Length::Fill).padding(8))
                    .id(crate::extensions::app_logs::scroll_id(slot.id()))
                    .height(Length::Fixed(220.0))
                    .width(Length::Fill)
                    .on_scroll(move |viewport| {
                        Message::AppHost(M::LogsScrolled(slot, at_bottom(&viewport)))
                    }),
            );
            col.into()
        }
        LogsView::Failed(reason) => item(reason),
        LogsView::Hidden => column![].into(),
    }
}

/// 视口是否贴底(留 4px 容差,浮点/取整误差不误判)。
fn at_bottom(viewport: &iced_widget::scrollable::Viewport) -> bool {
    let abs = viewport.absolute_offset();
    let bottom = abs.y + viewport.bounds().height;
    bottom >= viewport.content_bounds().height - 4.0
}

/// 左面板区:按当前左视图组合"项目树+文件预览"配对或单个 Web 预览面板;
/// 收起时渲染成空元素(不占宽度)。
///
/// 宽度语义与 `left_zone_width` 严格对应:对侧收起时本区 `Fill` 独占
/// `zones_width`(否则整行会缩到"两条图标栏+一条分隔线"那么宽,右图标栏
/// 跑到窗口中间去);两侧都收起时由本区出一个 `Fill` 空白把窗口撑满;
/// 常规态用 `Workspace::effective_left_width()`——**不是**直接读持久化的
/// `dims.left_width`。持久化宽可能大过当前窗口容得下的范围(用户
/// 在大窗口拖宽后把窗口缩小),那样这条 `Length::Fixed` 会在 flex 第一趟
/// 把可用空间吃光,唯一 `Fill` 的右面板区拿到 0 宽(Fix round 2 Critical #1)。
///
/// `maximized`(放大态用):为 `true` 时强制 `Length::Fill`,不看持久化宽/
/// 对侧收起态——`maximize_overlay` 需要这块区域真正撑满整个放大盒子,而不是
/// 停在平时拖拽出来的 `left_width` 那么宽。放大态下 `left_collapsed` 仍可能
/// 为真(旧注释断言"恒为 false"是错的:放大浮层不拦图标栏点击,先放大再点
/// 图标收起本侧是可达路径),此时上面那条收起分支返回空元素;`maximized`
/// 会被 `PanelSelect` 无条件清掉,所以这个组合不会
/// 停留超过一帧(Fix round 2 #2)。
/// 非放大态下,左1(项目树/Web)+左2(预览)两栏被视觉框成一个整体,套
/// `theme::region::left_zone()` 的外框(四向 margin 做悬浮留白,无描边)。
/// 放大态跳过——`maximize_overlay` 已经用金色边框把同一块内容整体框起来,
/// 再套一层外框会在金框内侧多出一圈视觉噪音。
pub(crate) fn left_panel_area<'a>(
    app: &'a App,
    ws: &'a Workspace,
    maximized: bool,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    if app.left_collapsed {
        return if app.right_collapsed {
            iced_widget::space::horizontal().into()
        } else {
            column![].into()
        };
    }
    let total = if maximized || app.right_collapsed {
        Length::Fill
    } else {
        Length::Fixed(app.effective_left_width())
    };
    let zone = theme::region::left_zone();
    let (lc, rc, ac) = if maximized {
        (PaneCorner::None, PaneCorner::None, PaneCorner::None)
    } else {
        (PaneCorner::Left, PaneCorner::Right, PaneCorner::All)
    };
    let inner = panel_body(app, ws, app.left_view, zone, lc, rc, ac);
    if maximized {
        return inner;
    }
    let region = zone;
    // 其它 worktree 切换条已从 Git Log 面板移除(用户需求),这里不再包任何
    // 额外层,直接透传面板本体。
    let zone_body: Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> = inner;
    // 聚焦态外框:本 zone 拿到焦点(= `active_zone`)时描 GOLD 边,否则沿用
    // region 的默认(无描边)外框。半径保持与默认外框一致。
    let left_focused = app.active_zone == Some(ZoneSide::Left);
    let base_border = region.border.unwrap_or_default();
    let zone_box = container(zone_body)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(region.padding)
        .clip(true)
        .style(move |_t: &iced_widget::Theme| container::Style {
            background: region.background.map(Into::into),
            border: if left_focused {
                Border {
                    color: byteui::theme::color::current().gold,
                    width: 2.0,
                    radius: base_border.radius,
                }
            } else {
                base_border
            },
            ..container::Style::default()
        });
    // 四向 margin:把整块外边框从顶栏/窗口底/图标栏/对侧分隔条各推开一段,
    // 做出悬浮留白。左右 margin 来自 `left_zone` 配置(默认左 8、右 0)。
    let m = region.margin;
    container(zone_box)
        .width(total)
        .height(Length::Fill)
        .padding(Padding {
            top: m.top,
            right: m.right,
            bottom: m.bottom,
            left: m.left,
        })
        .into()
}

/// 右面板区:按当前右视图组合"Agent 列表+终端"或"对话列表+对话审阅"配对;
/// 收起时渲染成空元素。总宽恒为剩余空间(`Fill`),不像左面板区那样有持久化
/// 的固定像素宽——所以内部分割只能用 `FillPortion` 表达,不能预先算像素。
///
/// 两块 pane 的宽度直接由它们自己的外层容器声明成 `FillPortion`,不再套一层
/// 包装容器:`Limits::width(Fixed(w))` 会把子元素的 min/max 都钉成 `w`,父级
/// 的 `FillPortion` 只约束包装容器本身、传不进子元素,曾导致这四块 pane 全部
/// 以 0 宽布局(右半边整片空白)。
///
/// 非放大态下,右1(Agent 列表/对话列表)+右2(终端/审阅)两栏被视觉框成
/// 一个整体,套 `theme::region::right_zone()` 的外框(四向 margin 做悬浮留白,
/// 无描边),`maximized` 时跳过(理由同 `left_panel_area`)。
pub(crate) fn right_panel_area<'a>(
    app: &'a App,
    ws: &'a Workspace,
    maximized: bool,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    if app.right_collapsed {
        return column![].into();
    }
    // 两个配对都是"内容侧渲染在左、列表侧渲染在右"——终端在左/Agent 列表
    // 在右,审阅在左/对话列表在右。`agent_split`/`conversations_split` 仍是
    // "列表侧(Agent 列表/对话列表)占右面板区宽度的比例"这个原有语义不变
    // (`terminal_pane_pixel_size` 等既有几何公式全靠它,不能跟着挪);只是
    // `content_portion`(∝ 1-split)现在给左边那块、`list_portion`(∝ split)
    // 给右边那块,单纯是 `row!` 里两个 pane 的先后顺序换了。`apply_column_drag`
    // 的 `RightPairSplit` 分支要相应把算出来的 ratio 取反再写回,否则拖拽
    // 方向感会反过来(见该函数注释)。
    let zone = theme::region::right_zone();
    let (lc, rc, ac) = if maximized {
        (PaneCorner::None, PaneCorner::None, PaneCorner::None)
    } else {
        (PaneCorner::Left, PaneCorner::Right, PaneCorner::All)
    };
    let inner = panel_body(app, ws, app.right_view, zone, lc, rc, ac);
    if maximized {
        return inner;
    }
    let region = zone;
    // 聚焦态外框:本 zone 拿到焦点(= `active_zone`)时描 GOLD 边,否则沿用
    // region 的默认(无描边)外框。半径保持与默认外框一致。
    let right_focused = app.active_zone == Some(ZoneSide::Right);
    let base_border = region.border.unwrap_or_default();
    let zone_box = container(inner)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(region.padding)
        .clip(true)
        .style(move |_t: &iced_widget::Theme| container::Style {
            background: region.background.map(Into::into),
            border: if right_focused {
                Border {
                    color: byteui::theme::color::current().gold,
                    width: 2.0,
                    radius: base_border.radius,
                }
            } else {
                base_border
            },
            ..container::Style::default()
        });
    // 四向 margin:同 `left_panel_area`,左右 margin 来自 `right_zone` 配置
    // (默认左 0、右 8)。
    let m = region.margin;
    container(zone_box)
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(Padding {
            top: m.top,
            right: m.right,
            bottom: m.bottom,
            left: m.left,
        })
        .into()
}

/// 放大态浮层:两条图标栏之间的整个内容区变暗+背景虚化，放大的那一侧
/// 内容(左/右面板区，含其内部列表:内容子分隔线，原样渲染，只是占满整个
/// 中间区域)金色描边突出。点变暗区域(放大内容之外的部分)退出放大。
pub(crate) fn maximize_overlay<'a>(
    app: &'a App,
    ws: &'a Workspace,
    which: MaximizedPane,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let inner = match which {
        MaximizedPane::Left => left_panel_area(app, ws, true),
        MaximizedPane::Right => right_panel_area(app, ws, true),
    };
    // `bordered` 显式给 `Length::Fill`(不留给默认 `Length::Shrink`)——
    // iced 0.14 的 `Limits` 有个"compression"传染机制:一个 `Shrink` 容器
    // 包一个 `Fill`/`FillPortion` 子元素时,子元素的 Fill 不会展开到可用
    // 空间,而是退化成"贴着内容收缩"(`Limits::resolve` 对 Fill 的展开分支
    // 要求 `!compression`,`Shrink` 会把 compression 设 true 并一路往下传,
    // 直到遇到一个显式 `Length::Fixed` 才重置)。这里如果不显式给 Fill,
    // `inner`(`left_panel_area`/`right_panel_area` 内部大量 FillPortion
    // 组成)会整体收缩成远小于放大盒子的intrinsic 尺寸,金色描边就会贴着
    // 一小块内容而不是撑满两条图标栏之间的放大区域。
    let overlay_style = theme::region::maximize_overlay();
    let bordered = container(inner)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_t: &iced_widget::Theme| container::Style {
            border: overlay_style.border,
            ..container::Style::default()
        });
    // 放大内容自己再罩一层"吃掉点击/滚轮"的 MouseArea,拦住它们冒泡到外层
    // dim 遮罩的 `MaximizeClose`(Fix round 2 #4)。iced 的事件是子先父后:
    // 内容里真正可交互的控件(按钮、终端 canvas)会先自己 capture,压根到不了
    // 这一层;到得了这一层的正是"不消费点击的地方"——审阅正文、卡片下方空白、
    // 列表空处——此前它们会一路穿到 dim 遮罩上,点一下正文就把放大退掉,而
    // 放大审阅恰恰是这个功能存在的理由。滚轮同理:内部 scrollable 真滚动了
    // 会自己 capture,滚不动时旧行为是穿到下层(基础层那块被遮住的终端
    // canvas)去滚终端历史,这里一并吃掉。
    let content_guard = MouseArea::new(bordered)
        .on_press(Message::Noop)
        .on_scroll(|_delta| Message::Noop);
    let dim_bg = MouseArea::new(
        container(content_guard)
            .padding(overlay_style.scrim_padding)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_t: &iced_widget::Theme| container::Style {
                background: Some(overlay_style.scrim_background.into()),
                ..container::Style::default()
            }),
    )
    .on_press(Message::MaximizeClose);

    // 顶部垫一条透明的 `byteui::theme::geometry::top_bar_height()` 高 Space,把变暗遮罩钉在顶栏
    // 之下——`base = column![top, body]` 里顶栏和内容区就是这么分的,
    // 这里镜像同一结构,让变暗区域精确对齐 `body` 的渲染范围,不覆盖顶栏
    // (Important:此前没有这条 Space,遮罩会盖住整个窗口高度,连顶栏的
    // 项目 tab 等控件都会被染黑)。
    column![
        iced_widget::space::Space::new().height(Length::Fixed(
            crate::chrome::global_alert::chrome_top_height()
        )),
        row![
            iced_widget::space::Space::new()
                .width(Length::Fixed(byteui::theme::geometry::icon_rail_width())),
            dim_bg,
            iced_widget::space::Space::new()
                .width(Length::Fixed(byteui::theme::geometry::icon_rail_width())),
        ],
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

/// 分隔线:命中区 `byteui::theme::geometry::divider_width()` 宽、`Length::Fill` 高,
/// 中间一条 2px BORDER 竖线。悬停变 resize 光标走 `MouseArea::interaction` →
/// iced 既有的 `mouse_interaction` → `window.set_cursor` 管线(main.rs:808-816
/// 已有),不必另起一套光标代码。`on_press` 只发起拖拽状态,不指望 `MouseArea`
/// 的 `on_move`/`on_release`——它们要求光标不离开这条窄带才触发,快速拖拽会
/// 在光标移出后"断掉";持续追踪交给 `main.rs` 原始事件层。
///
/// 配对视图(左1左2 / 右1右2)内部:`left_bg`/`right_bg` 是分隔线两侧紧贴的
/// pane 底色。命中区左右两半(各 `(divider_width-2)/2`)分别填上这两色,只留
/// 中间 2px BORDER 竖线——否则 8px 命中区是透明的,会露出 zone 的 CARD 底色,
/// 在两块 pane 之间顶出一条浅色"沟",看起来像多了 padding/margin。填色后两块
/// pane 视觉贴合、只剩一条分割线,命中区宽度(拖拽手感)不变。
///
/// `Divider::LeftRight` 不画那条 2px 竖线、也不填色——它两侧各自套了
/// `theme::region::left_zone()`/`right_zone()` 的整体外框,这条 8px 缝是故意
/// 空出来给两侧 zone 圆角边框各自收边的,不能填成某侧 pane 色。
pub(crate) fn divider_bar<'a, M: Clone + 'a>(
    divider: Divider,
    left_bg: Color,
    right_bg: Color,
    on_drag: M,
) -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer> {
    let show_line = !matches!(divider, Divider::LeftRight);
    let body: Element<'_, M, iced_widget::Theme, iced_renderer::Renderer> = if !show_line {
        iced_widget::Space::new()
            .width(Length::Fixed(byteui::theme::geometry::divider_width()))
            .height(Length::Fill)
            .into()
    } else {
        let line_w = 2.0_f32;
        let side_w = (byteui::theme::geometry::divider_width() - line_w) / 2.0;
        let left_side = container(iced_widget::Space::new())
            .width(Length::Fixed(side_w))
            .height(Length::Fill)
            .style(move |_t: &iced_widget::Theme| container::Style {
                background: Some(left_bg.into()),
                ..container::Style::default()
            });
        let right_side = container(iced_widget::Space::new())
            .width(Length::Fixed(side_w))
            .height(Length::Fill)
            .style(move |_t: &iced_widget::Theme| container::Style {
                background: Some(right_bg.into()),
                ..container::Style::default()
            });
        let line = container(iced_widget::Space::new())
            .width(Length::Fixed(line_w))
            .height(Length::Fill)
            .style(|_t: &iced_widget::Theme| container::Style {
                background: Some(byteui::theme::color::current().border.into()),
                ..container::Style::default()
            });
        row![left_side, line, right_side]
            .width(Length::Fixed(byteui::theme::geometry::divider_width()))
            .height(Length::Fill)
            .into()
    };
    MouseArea::new(body)
        .interaction(mouse::Interaction::ResizingColumn)
        .on_press(on_drag)
        .into()
}

/// tab 栏下方的 1px 分割线。
pub(crate) fn tab_divider<'a, M: 'a>() -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer>
{
    byteui::layout::divider::horizontal()
}

/// 页签 / 顶栏的标题全称气泡:`content` **始终**包进 `Tooltip`,2 秒延迟交给 iced 自带的
/// `Tooltip::delay`(它自己计时并在到期时请求重绘)。
///
/// 原先的做法是"悬停满 2s 才把 `content` 包进 `Tooltip`、离开就返回裸 `content`",理由是
/// 当时认为 `Tooltip` 没有延迟开关——但 iced 0.14 有。那种做法会让控件树结构随 `show`
/// 翻转,里面 `MouseArea` 的状态被重置成"未悬停":翻转那一帧如果光标已经离开,`on_exit`
/// 永远不会触发,悬停底色与 × 就卡住不消失(用户反馈"tab 经常鼠标离开后 hover 色还留着")。
/// 所以结构恒定,`show` 只保留为参数以免改动所有调用方(见测试)。`position` 由调用方按
/// 页签位置定(顶栏页签用 `Bottom`、底部面板页签用 `Top`,免得气泡出屏)。`label` 收
/// `String`(拥有所有权),使气泡 `Element` 寿命不受调用方局部借用牵制。
pub(crate) use byteui::feedback::tooltip::controlled_tooltip;

/// `host_id` → `HoverId::tab_item`/`tab_close`(`PanelKind::Ssh`) 用的哈希键(`HoverId` 整体
/// `derive(Copy)`,`String` 不是 `Copy`,退化成 `u64`,不要求无碰撞——
/// 碰撞在同一台主机的 tab hover 高亮场景下不构成实际风险)。
pub(crate) fn ssh_tab_hover_key(host_id: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    host_id.hash(&mut hasher);
    hasher.finish()
}

/// SSH 面板自己的 tab 条:固定一个"空白"占位 tab 打头,后面遍历
/// `ws.ssh_tabs`/`ws.sftp_tabs`,每个渲染一个可关闭 tab。直接复用
/// `panel_tab`(右侧共享终端条 `tab_item` 用的同一个函数)而不是自己拼
/// 容器样式,视觉/hover 动画与全应用其它 tab 完全一致——不需要
/// `tabs::tab_core` 手动接线。前缀图标固定用 `IconKind::Terminal`(阶段
/// 4 只有这一种;阶段 3 加 `Sftp` 变体后按 tab 的种类换图标,`SessionTab`
/// 本身不带 `SshTabKind` 字段,种类信息只在 `ws.ssh_active` 里——阶段 4
/// 全部 `ssh_tabs` 里的 tab 都是 `Terminal` 种类,这里暂时不需要按 tab
/// 查种类,阶段 3 扩展这个函数时才需要处理"同一个 host_id 可能对应两个
/// 不同种类的 tab,要分别渲染两个 tab 条目"这件事)。
///
/// 翻页箭头 + 窗口化裁剪(P1L T5 那套 `tab_window` 索引窗口)镜像
/// `workspace.rs::preview_pane_for`:先把全部 tab 元素连同估算宽度收进
/// `entries`,再用 `tab_window` 算出可视窗口起点 `first`,只渲染
/// `entries[first..]`,左右箭头到头置灰。原先没有这套窗口化,tab 一多
/// 就会被右侧"收起列表"按钮的 `clip` 直接裁没、连滚动入口都没有。
pub(crate) fn ssh_tab_bar<'a>(
    app: &'a App,
    ws: &'a Workspace,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let scope = ws.project.as_ref().map(|p| p.id).unwrap_or_default();
    let key = |tab: Option<(String, ssh::SshTabKind)>| ssh::SshTabKey { scope, tab };
    let icon = |kind: icons::IconKind| {
        icons::view(
            kind,
            byteui::theme::icon_size::row(),
            byteui::theme::color::current().dim,
        )
    };
    // "空白"占位 tab:不对应 `ssh_tabs`/`sftp_tabs` 里任何一条记录,选中态
    // 即 `ssh_active == None`。跟文件预览面板的空白页是同一个产品概念。
    let mut tabs: Vec<Tab<'a, ssh::SshTabKey, Message>> = vec![Tab {
        id: key(None),
        title: crate::i18n::host_text("ssh.blank_tab", "Blank", app.locale.active_locale()),
        prefix: None,
        suffix: None,
        closable: true,
    }];
    // 命令在等用户回答的主机页签:标题标红,红点闪烁。
    let red = byteui::theme::color::current().red;
    let now = std::time::Instant::now();
    let waiting_alpha = |host_id: &str| {
        (ws.ssh_control_at(host_id, now) == crate::workspace::SshControl::WaitingUser)
            .then(blink_now)
    };
    let tints: Vec<_> = ws
        .ssh_tabs
        .iter()
        .filter_map(|tab| tab.info.id.strip_prefix("ssh:"))
        .filter(|host_id| waiting_alpha(host_id).is_some())
        .map(|host_id| {
            (
                key(Some((host_id.to_string(), ssh::SshTabKind::Terminal))),
                red,
            )
        })
        .collect();
    let mut active = ws.ssh_active.is_none().then(|| key(None));
    for tab in &ws.ssh_tabs {
        let host_id = tab
            .info
            .id
            .strip_prefix("ssh:")
            .unwrap_or(&tab.info.id)
            .to_string();
        let id = key(Some((host_id.clone(), ssh::SshTabKind::Terminal)));
        if ws
            .ssh_active
            .as_ref()
            .is_some_and(|(h, k)| h == &host_id && *k == ssh::SshTabKind::Terminal)
        {
            active = Some(id.clone());
        }
        tabs.push(Tab {
            id,
            title: tab_title(tab.agent, tab.cwd.as_deref(), &tab.info.name),
            prefix: Some(match waiting_alpha(&host_id) {
                Some(a) => byteui::feedback::status::dot(iced_widget::core::Color { a, ..red }),
                None => icon(icons::IconKind::Terminal),
            }),
            suffix: None,
            closable: true,
        });
    }
    // SFTP tab(阶段 3):`sftp_tabs` 按 host_id 去重,图标用 FolderSync、标题用主机名。
    for host_id in ws.sftp_tabs.keys() {
        let id = key(Some((host_id.clone(), ssh::SshTabKind::Sftp)));
        if ws.ssh_active.as_ref() == Some(&(host_id.clone(), ssh::SshTabKind::Sftp)) {
            active = Some(id.clone());
        }
        let label = ws
            .ssh
            .hosts()
            .iter()
            .find(|h| &h.id == host_id)
            .map(|h| h.name.clone())
            .unwrap_or_else(|| host_id.clone());
        tabs.push(Tab {
            id,
            title: label,
            prefix: Some(icon(icons::IconKind::FolderSync)),
            suffix: None,
            closable: true,
        });
    }
    // tab 条本身占 Fill,让"收起列表"钉在最右侧。
    let clipped = TabBar::new(tabs, active, |event| {
        Message::Ssh(ssh::Message::TabBar(event))
    })
    .drag_epoch(app.tab_drag_epoch)
    .title_tints(tints);
    // 下拉按钮一直显示(todo #494);只有空白页时下拉里列"空白"一项。
    let ssh_tab_total = ws.ssh_tabs.len() + ws.sftp_tabs.len();
    let overflow_button = tab_widget::tab_overflow_button(
        ssh_tab_total,
        app.hover_progress(HoverId::tab_overflow(PanelKind::Ssh)),
        Message::Ssh(ssh::Message::TabOverflowToggle),
        move |hovered| Message::Hover(HoverId::tab_overflow(PanelKind::Ssh), hovered),
    );
    // 内容侧"收起/展开列表列"按钮(收起左列主机列表后仍在此可见以便恢复)。
    let collapse = app.list_collapse_button(crate::panel_host::CollapseButton {
        kind: PanelKind::Ssh,
        collapsed: app.list_collapsed(PanelKind::Ssh),
        hover_id: HoverId::list_collapse(PanelKind::Ssh),
        tooltip_collapse: crate::i18n::host_text(
            "panel.collapse_list",
            "Collapse list",
            app.locale.active_locale(),
        )
        .into(),
        tooltip_expand: crate::i18n::host_text(
            "panel.expand_list",
            "Expand list",
            app.locale.active_locale(),
        )
        .into(),
        on_select: Message::TogglePanelListCollapse(PanelKind::Ssh),
        on_hover: move |hovered| Message::Hover(HoverId::list_collapse(PanelKind::Ssh), hovered),
    });
    let mut tab_bar_row = row![]
        .spacing(4)
        .align_y(iced_widget::core::Alignment::Center);
    if let Some(btn) = overflow_button {
        tab_bar_row = tab_bar_row.push(btn);
    }
    let tab_bar = tab_bar_row.push(clipped).push(collapse);

    let base: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> = tab_bar.into();
    base
}

/// SSH 面板 tab 栏"溢出下拉"浮层。**必须**在 `App::view` 顶层
/// `stack![base, ...]` 里拼(同 `terminal::term_tab_overflow_popup` 文档
/// 解释的理由——`anchor`/`window_size` 是全窗口坐标系,嵌在 `ssh_tab_bar`
/// 自己的局部布局里换算位置会跟真实点击位置对不上)。
pub(crate) fn ssh_tab_overflow_popup<'a>(
    app: &'a App,
    ws: &'a Workspace,
) -> Option<Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>> {
    let anchor = ws.ssh_tab_overflow_anchor?;
    // 下拉列出该 SSH 面板内**真实** tab(终端 + SFTP),即 horizontal tab
    // 条之上的完整视图——点 V 不是为了翻越隐藏项,而是一览/跳到任意 tab。
    // "空白"占位不进列表(点开也没什么可跳的);下标沿用
    // `ssh_tab_overflow_select_message`/`_close_message` 既有的 1 起步方案
    // (0 留给空白,虽然它现在不会出现在列表里,翻译函数不用跟着改)。
    let mut entries: Vec<tab_widget::TabOverflowEntry<'_, Message>> = Vec::new();
    for (i, tab) in ws.ssh_tabs.iter().enumerate() {
        let idx = i + 1;
        let host_id = tab
            .info
            .id
            .strip_prefix("ssh:")
            .unwrap_or(&tab.info.id)
            .to_string();
        entries.push(tab_widget::TabOverflowEntry {
            index: idx,
            prefix: Some(icons::view(
                icons::IconKind::Terminal,
                byteui::theme::icon_size::row(),
                byteui::theme::color::current().dim,
            )),
            title: tab_title(tab.agent, tab.cwd.as_deref(), &tab.info.name),
            active: ws
                .ssh_active
                .as_ref()
                .is_some_and(|(h, k)| h == &host_id && *k == ssh::SshTabKind::Terminal),
            closable: true,
            hover_t: app.hover_progress(HoverId::TabOverflowRow(idx)),
        });
    }
    for (i, (host_id, _)) in ws.sftp_tabs.iter().enumerate() {
        let idx = i + 1 + ws.ssh_tabs.len();
        let label = ws
            .ssh
            .hosts()
            .iter()
            .find(|h| &h.id == host_id)
            .map(|h| h.name.clone())
            .unwrap_or_else(|| host_id.clone());
        entries.push(tab_widget::TabOverflowEntry {
            index: idx,
            prefix: Some(icons::view(
                icons::IconKind::FolderSync,
                byteui::theme::icon_size::row(),
                byteui::theme::color::current().dim,
            )),
            title: label,
            active: ws.ssh_active.as_ref() == Some(&(host_id.clone(), ssh::SshTabKind::Sftp)),
            closable: true,
            hover_t: app.hover_progress(HoverId::TabOverflowRow(idx)),
        });
    }
    if entries.is_empty() {
        entries.push(tab_widget::TabOverflowEntry {
            index: 0,
            prefix: None,
            title: crate::i18n::host_text("ssh.blank_tab", "Blank", app.locale.active_locale()),
            active: true,
            closable: false,
            hover_t: app.hover_progress(HoverId::TabOverflowRow(0)),
        });
    }
    Some(tab_widget::tab_overflow_menu(
        tab_widget::TabOverflowMenuArgs {
            entries,
            anchor,
            window_size: app.window_size,
            on_select: |idx| ssh_tab_overflow_select_message(ws, idx),
            on_close: |idx| ssh_tab_overflow_close_message(ws, idx),
            on_dismiss: Message::Ssh(ssh::Message::TabOverflowDismiss),
            on_row_hover: move |idx, hovered| Message::Hover(HoverId::TabOverflowRow(idx), hovered),
        },
    ))
}

/// 把溢出下拉的扁平下标翻回 SSH 的 `(host_id, kind)`：下标 0 = 空白占位
/// tab；`1..=ssh_tabs.len()` 是终端段；再往后是 SFTP 段。越界兜底回空白态。
pub(crate) fn ssh_tab_overflow_select_message(ws: &Workspace, idx: usize) -> Message {
    if idx == 0 {
        return Message::Ssh(ssh::Message::SelectBlankTab);
    }
    let terminal_count = ws.ssh_tabs.len();
    if idx <= terminal_count {
        let tab = &ws.ssh_tabs[idx - 1];
        let host_id = tab
            .info
            .id
            .strip_prefix("ssh:")
            .unwrap_or(&tab.info.id)
            .to_string();
        return Message::Ssh(ssh::Message::SelectSshTab(
            host_id,
            ssh::SshTabKind::Terminal,
        ));
    }
    match ws.sftp_tabs.keys().nth(idx - 1 - terminal_count) {
        Some(host_id) => Message::Ssh(ssh::Message::SelectSshTab(
            host_id.clone(),
            ssh::SshTabKind::Sftp,
        )),
        None => Message::Ssh(ssh::Message::SelectBlankTab),
    }
}

/// `ssh_tab_overflow_select_message` 的关闭版。空白占位 `closable: false`
/// 保证下拉里它没有 x，走到这只能是兜底，发顶层 no-op。
pub(crate) fn ssh_tab_overflow_close_message(ws: &Workspace, idx: usize) -> Message {
    if idx == 0 {
        return Message::Noop;
    }
    let terminal_count = ws.ssh_tabs.len();
    if idx <= terminal_count {
        let tab = &ws.ssh_tabs[idx - 1];
        let host_id = tab
            .info
            .id
            .strip_prefix("ssh:")
            .unwrap_or(&tab.info.id)
            .to_string();
        return Message::Ssh(ssh::Message::CloseSshTab(
            host_id,
            ssh::SshTabKind::Terminal,
        ));
    }
    match ws.sftp_tabs.keys().nth(idx - 1 - terminal_count) {
        Some(host_id) => Message::Ssh(ssh::Message::CloseSshTab(
            host_id.clone(),
            ssh::SshTabKind::Sftp,
        )),
        None => Message::Noop,
    }
}

/// SSH 面板内嵌终端区:tab 条 + 终端画布(或空态)。镜像 `preview_pane`/
/// `project_preview_pane` 的既有模式——渲染函数不属于 `extensions::ssh`
/// 模块,因为它要用顶层 `Message` 直接操作 `ws.ssh_tabs`。
pub(crate) fn ssh_terminal_pane<'a>(
    app: &'a App,
    ws: &'a Workspace,
    width: Length,
    outer: Border,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let region = theme::region::terminal_pane();
    let body: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> = match ws
        .ssh_active
        .as_ref()
    {
        Some((host_id, ssh::SshTabKind::Terminal)) => {
            let tab = ws
                .ssh_tabs
                .iter()
                .find(|t| t.info.id.strip_prefix("ssh:") == Some(host_id.as_str()));
            match tab {
                Some(tab) => {
                    let focused = terminal::keyboard_term_target(app.left_view, app.active_zone)
                        == terminal::TermTarget::SshPanel;
                    let term = term_view::view(
                        &tab.model,
                        focused,
                        terminal::TermTarget::SshPanel,
                        focused.then(|| app.term_ime_preedit()).flatten(),
                    );
                    // 行列数按实际画出来的大小定,见 `ssh_pane_px`。
                    let term: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
                        iced_widget::sensor(term)
                            .on_resize(|size| Message::SshTerminalMeasured(size.width, size.height))
                            .into();
                    // 红条浮在终端顶部,不改终端行列。
                    let locale = app.locale.active_locale();
                    match ws.ssh_alert(host_id, locale) {
                        Some(alert) => iced_widget::stack![
                            term,
                            crate::panel_alert::bar(&alert, locale, app.alert_max_height()),
                        ]
                        .into(),
                        None => term,
                    }
                }
                None => ssh_empty_state(app.locale.active_locale()),
            }
        }
        Some((host_id, ssh::SshTabKind::Sftp)) => match ws.sftp_tabs.get(host_id) {
            Some(state) => ssh::sftp::sftp_pane_view(state, app.locale.active_locale())
                .map(|m| Message::Ssh(ssh::Message::Sftp(m))),
            None => ssh_empty_state(app.locale.active_locale()),
        },
        None => ssh_empty_state(app.locale.active_locale()),
    };
    container(
        column![ssh_tab_bar(app, ws), tab_divider(), body]
            .spacing(region.gap)
            .height(Length::Fill),
    )
    .width(width)
    .padding(region.padding)
    .style(move |_t: &iced_widget::Theme| container::Style {
        background: region.background.map(Into::into),
        border: outer,
        ..container::Style::default()
    })
    .into()
}

/// "空白" tab(`ssh_active == None`)选中时的内容:跟文件预览面板
/// `preview.rs::TabKind::Blank` 是同一套视觉语言——居中放 Dozer 品牌标 +
/// 引导文案。SSH 这边每个真实 tab 都对应一条 PTY/SFTP 连接
/// (`SessionTab`/`SftpTabState`),没有轻量数据能塞进 `ws.ssh_tabs` 去
/// 表示"空白",所以"空白" tab 只在 `ssh_tab_bar()` 里画一个固定条目,
/// 内容侧靠 `ssh_active == None` 这个分支渲染,不是真的建一个 tab 结构体
/// (对照 preview 那边"tab 数据里有一个 `TabKind::Blank` 变体"的做法)。
pub(crate) fn ssh_empty_state<'a>(
    locale: &str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    container(
        column![
            icons::view(
                icons::IconKind::Dozer,
                72.0,
                byteui::theme::color::current().dim,
            ),
            text(crate::i18n::host_text(
                "ssh.empty_hint",
                "Click a host card's terminal/file-transfer icon to start",
                locale,
            ))
            .size(byteui::theme::font::body())
            .color(byteui::theme::color::current().dim),
        ]
        .spacing(14)
        .align_x(iced_widget::core::alignment::Horizontal::Center),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(iced_widget::core::alignment::Horizontal::Center)
    .align_y(iced_widget::core::alignment::Vertical::Center)
    .into()
}

#[cfg(test)]
mod controlled_tooltip_tests {
    use super::*;
    use iced_widget::tooltip::Position;

    /// 控件树的"形状":顶层控件的 tag 与子节点数。
    fn shape(show: bool) -> (iced_widget::core::widget::tree::Tag, usize) {
        let content: Element<'_, (), iced_widget::Theme, iced_renderer::Renderer> =
            iced_widget::text("tab").into();
        let el = controlled_tooltip(content, "full title".into(), Position::Top, show);
        (el.as_widget().tag(), el.as_widget().children().len())
    }

    #[test]
    fn the_widget_tree_shape_does_not_depend_on_show() {
        // 到期才把页签包进 `Tooltip`,会让控件树结构翻转,里面 `MouseArea` 的状态被重置成
        // "未悬停":翻转那一帧如果光标已经离开,`on_exit` 永远不会触发,悬停底色和 ×
        // 就卡住不消失。结构必须恒定,是否显示气泡交给 `Tooltip` 自带的延迟。
        assert_eq!(shape(true), shape(false), "show 不同,控件树结构必须相同");
    }

    /// 气泡延迟的真相源现在是 byteui 的 `TOOLTIP_DELAY`(Digger 同用);Dozer 的悬停计时
    /// (`HOVER_TOOLTIP_DELAY`,`App::hover_tooltip_ready`)必须与它相同,否则"计时已满"与"气泡弹出"错开。
    #[test]
    fn the_hover_timer_matches_byteuis_tooltip_delay() {
        assert_eq!(
            crate::app::state::HOVER_TOOLTIP_DELAY,
            byteui::feedback::tooltip::TOOLTIP_DELAY
        );
    }
}

#[cfg(test)]
mod corner_tests {
    use super::*;

    #[test]
    fn inner_shell_keeps_the_outer_bottom_corners_only() {
        let outer = Border {
            radius: Radius::from(8.0),
            ..Border::default()
        };
        let r = bottom_corners(outer).radius;
        assert_eq!((r.top_left, r.top_right), (0.0, 0.0));
        assert_eq!((r.bottom_left, r.bottom_right), (8.0, 8.0));
    }
}
