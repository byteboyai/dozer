//! Todo 面板 view:主视图/列表/卡片/搜索栏/footer/清空确认/状态与日历浮层。
use crate::adapter::PanelDisplay;
use bytehost_desktop::HoverSlot;

use byteui::interaction::icons;
use byteui::interaction::panel_tabs::PANEL_TAB_PAD_LEFT;
use iced_widget::core::mouse;
use iced_widget::core::{Border, Color, Element, Length, Padding};
use iced_widget::{MouseArea, button, column, container, row, space, text};

use super::*;

/// Todo 面板渲染成两个独立的边框 pane(镜像 Files/Project 面板已有的
/// "侧栏 + 内容区，中间一条可拖拽分隔线"两栏模式，不再是单个面板内部一个
/// 按面板 owner 解析一条自带英文 fallback 的文案(owner = `dozer.todo`)。
fn t(app: &impl PanelDisplay, key: &str, fallback: &str) -> String {
    crate::i18n::t(key, fallback, app.locale())
}

/// 两栏的几何:每栏一个 `Length` 宽 + 一个 `Border`。四个值的类型两两相同,
/// 位置参数传反了编译器看不出来,故具名。
#[derive(Debug, Clone, Copy)]
pub struct TodoPaneGeometry {
    pub sidebar_width: Length,
    pub sidebar_outer: Border,
    pub content_width: Length,
    pub content_outer: Border,
}

/// `row![sidebar, body]`)——调用方(`app.rs` 的 `PanelKind::Todo` 分支)负责
/// 拼 `row![sidebar_pane, divider_bar(Divider::TodoSplit, ..), content_pane]`。
/// 左栏：面板头 + 分类导航。右栏：列表视图主体 + 底部新增输入。
pub fn view<'a>(
    app: &impl PanelDisplay,
    ws_state: &'a WorkspaceState,
    // 内容区 webview 宿主的失败原因(`App.todo_webview.failed()`,由调用方取了传进来:
    // 面板 view 不再读宿主的 `App` 字段)。
    webview_failed: Option<String>,
    geometry: TodoPaneGeometry,
) -> (
    Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>,
    Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>,
) {
    let TodoPaneGeometry {
        sidebar_width,
        sidebar_outer,
        content_width,
        content_outer,
    } = geometry;

    // ---- header（挂在左栏，同 Project/Files 面板"头在列表侧"的既有惯例） ----
    // 横向沿用面板内边距；顶部与右侧 tab 行的上留白一致。
    // panel_head 自带的 4px 线前间距对应 tab 行下方的 4px 留白,
    // 两侧分割线因此齐平。
    let header_top = crate::adapter::top_row_pad_top_px();
    let header = container(app.panel_head(icons::IconKind::ListTodo, t(app, "title", "Todo")))
        .padding(Padding {
            top: header_top,
            ..app.header_padding()
        });

    // ---- 左栏 pane：header + 状态筛选 + 分类筛选 + 来源筛选 + 底部「清空列表」栏 ----
    // 三组筛选都支持多选:同组取并集,组间取交集,一组都不选等于全部。
    // 看板视图按状态分列、忽略状态筛选,因此这一组在看板视图下不显示,避免出现
    // 点了没有任何效果的可选筛选行(切回列表视图后原选择仍生效)。
    let status_nav: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
        if ws_state.view() == TodoView::List {
            status_nav(app, ws_state)
        } else {
            space::Space::new().height(Length::Fixed(0.0)).into()
        };
    let category_nav = category_tree_nav(app, ws_state);
    let source_nav = source_nav(app, ws_state);
    let sidebar_pane: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
        container(
            column![
                header,
                status_nav,
                category_nav,
                source_nav,
                space::Space::new().height(Length::Fill),
                todo_clear_footer_bar(app, ws_state),
            ]
            .height(Length::Fill),
        )
        .width(sidebar_width)
        .height(Length::Fill)
        .style(move |_t: &iced_widget::Theme| container::Style {
            background: Some(byteui::theme::color::current().bg.into()),
            border: sidebar_outer,
            ..container::Style::default()
        })
        .into();

    // ---- 右栏 pane：视图切换 tab + 收起/展开列表列按钮 + 视图主体 ----
    // 右栏内容区按 `TodoView` 渲染:列表视图(现有逐行列表)与看板视图
    // (一期仅占位,见 `kanban_placeholder`)。顶部一行左侧是这两个视图切换
    // tab、右端是收起/展开列表列按钮。收起/展开按钮消息为本地
    // `Message::ToggleListCollapse`,由内核 `App::update` 拦截转发成顶层
    // `Message::TogglePanelListCollapse`。
    let collapse = app.list_collapse_button(
        app.list_collapsed(),
        t(app, "collapse", "Collapse"),
        t(app, "expand", "Expand"),
        Message::ToggleListCollapse,
        move |hovered| Message::Hover(HoverSlot::ListCollapse, hovered),
    );
    // 右区顶栏(原生,保留):左侧「列表视图 / 看板视图」切换 tab,右端收起/展开
    // 列表列按钮。**钉成固定高度**(`todo_top_row_inner_h_px`,tab 按钮同样钉
    // `tab_button_size()` 高),不靠内容自然撑高——几何侧
    // (`webview_geometry::todo_content_pane_bounds_for`)同源让出 tab 行，
    // 列表网页再在原生分割线的位置绘制自己的 border-top。
    let top_row = container(
        row![
            todo_view_tab(
                t(app, "view.list", "List"),
                TodoView::List,
                ws_state.view() == TodoView::List
            ),
            todo_view_tab(
                t(app, "view.kanban", "Board"),
                TodoView::Kanban,
                ws_state.view() == TodoView::Kanban
            ),
            space::Space::new().width(Length::Fill),
            collapse,
        ]
        .width(Length::Fill)
        .align_y(iced_widget::core::Alignment::Center)
        .spacing(4)
        .padding(Padding {
            top: crate::adapter::top_row_pad_top_px(),
            bottom: top_row_pad_bottom_px(),
            left: app.header_padding().left,
            right: app.header_padding().right,
        }),
    )
    .width(Length::Fill)
    .height(Length::Fixed(crate::adapter::top_row_inner_h_px()));
    // 列表与看板共用同一个网页(由推送里的 `view` 决定渲染哪种)。
    let body: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> = todo_content_slot(
        webview_failed,
        t(app, "content.load_failed", "Todo page failed to load"),
        t(app, "retry", "Retry"),
    );
    let content_pane: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
        container(column![top_row, app.tab_divider(), body].height(Length::Fill))
            .width(content_width)
            .height(Length::Fill)
            .style(move |_t: &iced_widget::Theme| container::Style {
                background: Some(byteui::theme::color::current().bg.into()),
                border: content_outer,
                ..container::Style::default()
            })
            .into();

    (sidebar_pane, content_pane)
}

/// 页签下沿到分割线的间距,同 Agent PTY 面板(4,随全局缩放)。
fn top_row_pad_bottom_px() -> f32 {
    4.0 * byteui::theme::icon_size::scale()
}

/// 右区顶部一个视图模式切换 tab(纯文字 pill):选中态 cream 文字 + `card`
/// 实底 + 1px `theme.border` 描边,未选中态静止为 `dim` 文字。
///
/// 视觉对齐文件/浏览器/终端那套共享 `tab_widget::panel_tab` 的激活态
/// (cream 文字 + `card` 底 + 1px 中性描边,非原来自成一派的金描边):因此两
/// 颗「列表视图/看板视图」切换钮与 readme 预览/浏览器打开的文件页签长相一
/// 致 —— 同一行里选中那颗 = `panel_tab` 激活页签,未选中的 = 未激活页签
/// (hover 时浮现 `tab_hover` 胶囊、文字 `dim`→`gold`)。区别只在它是无关闭
/// × 的互斥选择开关(视图切换没有"关掉列表视图"这种语义),故不复用
/// `panel_tab` 那个关不掉关闭按钮的带 close 形状,只 `button::status` 做同一套
/// 静止/hover 两态。点击下发 `Message::SelectView`,切换列表/看板视图。
pub fn todo_view_tab<'a>(
    label: String,
    view: TodoView,
    active: bool,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let theme = byteui::theme::color::current();
    // 文字颜色不固定在构造期:不显式 `.color()`(默认 `None` = 继承父级),
    // 这样才会读 `button::Style.text_color`,按下/hover 驱动 `dim`→`gold`
    // (同 `panel_tab` 的标题染色)。之前误加 `.color(Color::TRANSPARENT)`
    // ——iced `Text::color()` 一旦调用就是固定值、不是"占位待继承",导致
    // 文字恒透明不可见(2026-09-04 用户反馈肉眼看不到 tab 文字)。
    // 字号/字体与 Agent PTY 页签(byteui `TabBar`)一致:标题 `top_bar_font()`
    // (Medium)+ `body()`,高度钉 `tab_button_size()`(与 PTY 页签的关闭按钮
    // 同高)。iced 的 `button` 不会把内容垂直居中,要自己套一层 `center_y`。
    // PTY 页签右侧靠关闭按钮撑开,这里没有 ×,左右内边距取相同值。
    let content = container(
        text(label)
            .font(byteui::theme::font::top_bar_font())
            .size(byteui::theme::font::body())
            .wrapping(iced_widget::core::text::Wrapping::None),
    )
    .center_y(Length::Fill);
    let btn = button(content)
        .on_press(Message::SelectView(view))
        .width(Length::Shrink)
        .height(Length::Fixed(byteui::theme::geometry::tab_button_size()))
        .padding([0.0, PANEL_TAB_PAD_LEFT])
        .style(move |_t: &iced_widget::Theme, status| {
            if active {
                // 选中 → 同 `panel_tab` 激活态:CARD 实底 + 1px `theme.border`。
                button::Style {
                    background: Some(theme.card.into()),
                    text_color: theme.cream,
                    border: Border {
                        color: theme.border,
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    ..button::Style::default()
                }
            } else {
                // 未选中 → 同 `panel_tab` 未激活态:静止透明 dim;hover/press
                // 浮现 `tab_hover` 胶囊、文字 `dim`→`gold`。
                let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
                button::Style {
                    background: if hovered {
                        Some(theme.tab_hover.into())
                    } else {
                        None
                    },
                    text_color: if hovered { theme.gold } else { theme.dim },
                    border: Border {
                        radius: 6.0.into(),
                        ..Border::default()
                    },
                    ..button::Style::default()
                }
            }
        });
    btn.into()
}

/// 右栏内容区的占位槽:列表视图下 webview 作为原生子视图叠在这块区域之上,所以
/// 这里只放一个撑满的透明占位;webview 加载失败时改显示原因与「重试」
/// (不保留旧 iced 列表作回退)。
pub fn todo_content_slot<'a>(
    failed: Option<String>,
    load_failed: String,
    retry: String,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let tokens = byteui::theme::color::current();
    match failed {
        Some(reason) => container(
            column![
                text(load_failed)
                    .size(byteui::theme::font::body())
                    .color(tokens.body),
                text(reason)
                    .size(byteui::theme::font::caption())
                    .color(tokens.dim),
                button(text(retry).size(byteui::theme::font::label()))
                    .on_press(Message::ContentRetry),
            ]
            .spacing(10)
            .padding(16),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .into(),
        None => container(space::Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
    }
}

/// 左栏底部栏(位于分类导航之下、靠底):"清空列表"按钮撑满整行,不再展示
/// 左侧任务计数与图标。已从 content pane 右下角迁到左栏(见 `view`)。样式
/// 对齐 `project/view.rs::project_footer_bar` / `database/view.rs::
/// database_footer_bar` 的统一规范(footer 按钮撑满整行、左缘对齐面板内边距,
/// 顶部分隔线内缩对齐 `project_pane` 水平内距)。危险操作(清空整个列表
/// 不可撤销),点按钮先弹确认框(`clear_confirm_popup`)而非直接清空;
/// 按统一按钮规范(见 `dialog::action_button_border_color` 文档)走红字 +
/// 描边静止态 `border`、悬浮/按下态变 `gold`(此前固定奶油字 + 不响应
/// hover 的静态描边)。**清空本身尚未实现**:`ClearListConfirm` 在
/// `update` 里只收起弹窗,是 no-op,仅占位——弹窗流程已就位,后续接入
/// 清空逻辑时在此落地。
pub fn todo_clear_footer_bar<'a>(
    app: &impl PanelDisplay,
    _ws_state: &'a WorkspaceState,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    // 内容套一层 `width(Fill).align_x(Center)` 容器,让图标+文字在撑满整行
    // 的按钮里整体居中(与 `project/view.rs::footer_button_label` 同款手法)。
    let clear_label = container(
        row![
            icons::view(
                icons::IconKind::Trash,
                byteui::theme::icon_size::row(),
                byteui::theme::color::current().red,
            ),
            text(t(app, "clear_list", "Clear list"))
                .size(byteui::theme::font::label())
                .color(byteui::theme::color::current().red),
        ]
        .spacing(6)
        .align_y(iced_widget::core::Alignment::Center),
    )
    .width(Length::Fill)
    .align_x(iced_widget::core::alignment::Horizontal::Center);

    let clear = button(clear_label)
        .on_press(Message::ClearListRequest)
        .width(Length::Fill)
        .padding([4, 8])
        .style(|_t: &iced_widget::Theme, s| button::Style {
            background: Some(byteui::theme::color::current().bg.into()),
            border: Border {
                color: byteui::feedback::dialog::action_button_border_color(s),
                width: 1.0,
                radius: 4.0.into(),
            },
            text_color: byteui::theme::color::current().red,
            ..button::Style::default()
        });

    let bar = row![clear]
        .spacing(6)
        .align_y(iced_widget::core::Alignment::Center);

    let top_line = container(iced_widget::Space::new())
        .width(Length::Fill)
        .height(Length::Fixed(1.0))
        .style(|_t: &iced_widget::Theme| container::Style {
            background: Some(byteui::theme::color::current().border.into()),
            ..container::Style::default()
        });

    // 顶部分割线左右内缩对齐面板 header 的分割线(`home_panel_head` 被
    // `project_pane().padding` 整体内缩),否则底部 footbar 分割线会比头部
    // 的更长、两端对齐不上。竖直 6px 间距沿用原 `[6,0]` 的观感。
    let pp = app.header_padding();
    container(column![top_line, bar].spacing(4))
        .width(Length::Fill)
        .padding(Padding {
            top: 6.0,
            right: pp.right,
            bottom: 6.0,
            left: pp.left,
        })
        .style(|_t: &iced_widget::Theme| container::Style {
            background: None,
            ..container::Style::default()
        })
        .into()
}

/// "清空列表"确认弹窗:窗口级居中浮层,视觉模板同
/// `extensions::project::project_delete_confirm_popup`/
/// `ssh.rs::delete_confirm_popup`(CARD 底 + 圆角描边 + 标题图标 +
/// 取消/确认两个圆角按钮)。标题图标用 Todo 面板自己的
/// `icons::IconKind::ListTodo`(同 `home_panel_head` 头部图标),不用
/// footbar 按钮的 `Trash`——图标标的是"这是 Todo 面板的弹窗",危险语义已
/// 由红色"清空"按钮本身表达,不需要标题图标重复。
/// "清空列表"确认弹窗的内容描述——宿主(`platform::confirm_overlay`)取这
/// 一份渲染,保证文案/消息不因迁移而分叉。
pub fn clear_confirm_spec(locale: &str) -> byteui::feedback::dialog::ConfirmDialog<Message> {
    byteui::feedback::dialog::ConfirmDialog {
        icon: Some(icons::IconKind::ListTodo),
        title: crate::i18n::t("clear_confirm.title", "Clear list", locale),
        description: crate::i18n::t(
            "clear_confirm.description",
            "This clears all tasks in the current project and cannot be undone.",
            locale,
        ),
        cancel_label: crate::i18n::t("clear_confirm.cancel", "Cancel", locale),
        cancel_msg: Message::ClearListCancel,
        confirm_label: crate::i18n::t("clear_confirm.confirm", "Clear", locale),
        confirm_msg: Message::ClearListConfirm,
        close_msg: None,
        confirm_color: byteui::theme::color::current().red,
        // 原 `clear_confirm_popup` 的 `column.spacing(12)`，其它三处弹窗
        // 是 8，这里原样保留 12，不随 `confirm()` 默认值归一。
        content_spacing: 12.0,
    }
}

/// 「状态」筛选区:放在「分类」上方,与分类/来源一样支持多选(点一项选中,
/// 再点取消;一个不选等于全部)。列表视图生效,看板视图始终按列展示全部状态。
pub fn status_nav<'a>(
    app: &impl PanelDisplay,
    ws_state: &'a WorkspaceState,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let selected = ws_state.status_selected();
    let mut col = column![
        text(t(app, "status_filter.title", "Status"))
            .size(byteui::theme::font::caption())
            .color(byteui::theme::color::current().dim)
    ]
    .spacing(2)
    .padding([4, 8]);
    for (state, key, fallback) in [
        (TodoState::Pending, "status.pending", "To do"),
        (TodoState::Suspended, "status.suspended", "Suggested"),
        (TodoState::InProgress, "status.in_progress", "In progress"),
        (TodoState::Blocked, "status.blocked", "Blocked"),
        (TodoState::Review, "status.review", "In review"),
        (TodoState::Done, "status.done", "Done"),
    ] {
        col = col.push(category_pseudo_row(
            icons::IconKind::CircleSmall,
            t(app, key, fallback),
            selected.contains(&state),
            Message::StatusSelect(state),
        ));
    }
    col.into()
}

/// 「来源」筛选区:与分类树并列,按任务创建者(我 / 各 agent / 外部)筛选,
/// 与分类/状态筛选取交集。来源行随当前任务动态生成(`source_rows`);多选,
/// 空集即全部,不再有「全部来源」行。
pub fn source_nav<'a>(
    app: &impl PanelDisplay,
    ws_state: &'a WorkspaceState,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let selected = ws_state.source_selected();
    let mut col = column![
        text(t(app, "source.title", "Source"))
            .size(byteui::theme::font::caption())
            .color(byteui::theme::color::current().dim)
    ]
    .spacing(2)
    .padding([4, 8]);
    for (filter, count) in source_rows(ws_state.items()) {
        let name = match &filter {
            SourceFilter::Creator(who) if who == "user" => t(app, "source.user", "Me"),
            SourceFilter::Creator(who) if who == "external" => {
                t(app, "card.actor_external", "An outside agent")
            }
            SourceFilter::Creator(agent) => agent.clone(),
            SourceFilter::Unknown => t(app, "source.unknown", "Unknown"),
        };
        col = col.push(category_pseudo_row(
            icons::IconKind::CircleSmall,
            format!("{name} ({count})"),
            selected.contains(&filter),
            Message::SourceSelect(filter),
        ));
    }
    col.into()
}

/// 分类树导航区:钉顶的"未分类"伪节点 + 用户自建分类节点(可展开/收起、
/// 点选/取消过滤)。本函数只做展示 + 选中;右键菜单/增删改在后续任务接入。
/// 不显示「全部」行(一个都不选即全部);分组标题在拖拽时是移到顶层的落点。
pub fn category_tree_nav<'a>(
    app: &impl PanelDisplay,
    ws_state: &'a WorkspaceState,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let drag_confirmed = ws_state.category_drag_confirmed();
    let root_is_drop_target = ws_state
        .category_drag()
        .is_some_and(|d| d.over == Some(DropTarget::Root));
    let title = text(t(app, "category.title", "Category"))
        .size(byteui::theme::font::caption())
        .color(byteui::theme::color::current().dim);
    let header: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
        if drag_confirmed {
            let area = MouseArea::new(container(title).width(Length::Fill))
                .on_move(|_| Message::CategoryDragOver(Some(DropTarget::Root)))
                .interaction(mouse::Interaction::Grabbing);
            container(area)
                .width(Length::Fill)
                .style(move |_t: &iced_widget::Theme| container::Style {
                    border: Border {
                        color: if root_is_drop_target {
                            byteui::theme::color::current().gold
                        } else {
                            Color::TRANSPARENT
                        },
                        width: if root_is_drop_target { 1.0 } else { 0.0 },
                        radius: 6.0.into(),
                    },
                    ..container::Style::default()
                })
                .into()
        } else {
            container(title).width(Length::Fill).into()
        };
    let mut col = column![header].spacing(2).padding([4, 8]);

    // "未分类"伪节点可右键弹出顶层"新建分类"(见
    // `CategoryContextMenuOpen(None)` 的语义:新建的是顶层分类,新建后并不会
    // 真挂在哪个名字下面——未分类只是视图桶)。列表不再有「全部」行:一组
    // 里一项都不选即等于全部。拖拽移到顶层的目标仍由拖拽态 `DropTarget::Root`
    // 表达(见 update/view 里的拖拽逻辑)。
    let mut uncat_area = MouseArea::new(category_pseudo_row(
        icons::IconKind::CircleSmall,
        t(app, "category.uncategorized", "Uncategorized"),
        ws_state
            .category_selected()
            .contains(&CategoryFilter::Uncategorized),
        Message::CategorySelect(CategoryFilter::Uncategorized),
    ));
    if drag_confirmed {
        uncat_area = uncat_area.on_enter(Message::CategoryDragOver(None));
    }
    col = col.push(byteui::interaction::context_menu::wrap(
        uncat_area.into(),
        Some(Message::CategoryContextMenuOpen(None)),
    ));

    let rows = visible_category_rows(ws_state.categories(), ws_state.category_expanded());
    for row in rows {
        if let Some((renaming_id, draft)) = ws_state.category_renaming()
            && renaming_id == row.id
        {
            col = col.push(category_rename_row(row.depth, draft));
            continue;
        }
        let active = ws_state
            .category_selected()
            .contains(&CategoryFilter::Node(row.id));
        let fg = if active {
            byteui::theme::color::current().cream
        } else {
            byteui::theme::color::current().dim
        };
        // 拖动进行时:源行变淡,合法落点描边金色(都只在已确认 `Dragging`
        // 时才有视觉——`Pending` 期间必须完全没反应)。
        let is_source =
            ws_state.category_drag().is_some_and(|d| d.source == row.id) && drag_confirmed;
        let is_drop_target = ws_state
            .category_drag()
            .is_some_and(|d| d.over == Some(DropTarget::Node(row.id)));
        let chevron: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
            if row.has_children {
                icons::icon_button_entry(
                    if row.expanded {
                        icons::IconKind::ChevronDown
                    } else {
                        icons::IconKind::ChevronRight
                    },
                    byteui::theme::icon_size::row(),
                    active,
                    !active,
                    app.hover_progress(HoverSlot::Row(row.id as u64)),
                    false,
                    byteui::theme::geometry::tab_button_size(),
                    true,
                    Message::CategoryToggleExpand(row.id),
                    move |hovered| Message::Hover(HoverSlot::Row(row.id as u64), hovered),
                    if row.expanded {
                        t(app, "collapse", "Collapse")
                    } else {
                        t(app, "expand", "Expand")
                    },
                )
            } else {
                space::Space::new()
                    .width(byteui::theme::geometry::tab_button_size())
                    .into()
            };
        // 行内 `button` 不接 `on_press`(iced 的 `on_press` 实际在松开时才发,
        // 会把"按下即武装拖拽"错开);点击选中改由松手收尾
        // (`CategoryDragRelease` → `ReleaseAction::Select`)完成。chevron 是
        // 独立 `icon_button_entry`,按下被它捕获,不会冒泡武装拖拽。
        let label = button(
            row![
                chevron,
                text(row.name.clone())
                    .size(byteui::theme::font::body())
                    .color(fg),
            ]
            .spacing(4)
            .align_y(iced_widget::core::alignment::Vertical::Center),
        )
        .width(Length::Fill)
        .padding([6, 4 + (row.depth as u16) * 16])
        .style(move |_t: &iced_widget::Theme, _s| button::Style {
            background: if active {
                Some(byteui::theme::color::current().card.into())
            } else {
                None
            },
            text_color: if is_source {
                Color { a: 0.4, ..fg }
            } else {
                fg
            },
            border: Border {
                color: if is_drop_target || active {
                    byteui::theme::color::current().gold
                } else {
                    Color::TRANSPARENT
                },
                width: if is_drop_target || active { 1.0 } else { 0.0 },
                radius: 6.0.into(),
            },
            ..button::Style::default()
        });
        let mut area = MouseArea::new(label).on_press(Message::CategoryRowPress(row.id));
        // 已确认(`Dragging`)才挂 `on_move` 与抓取光标;`Pending` 期间必须完全
        // 没有反应("点一下就进入拖拽态"的根因,见文件树 `TreeDragPhase`)。
        if drag_confirmed {
            let target = DropTarget::Node(row.id);
            area = area
                .on_move(move |_| Message::CategoryDragOver(Some(target)))
                .interaction(mouse::Interaction::Grabbing);
        }
        col = col.push(byteui::interaction::context_menu::wrap(
            area.into(),
            Some(Message::CategoryContextMenuOpen(Some(row.id))),
        ));
    }

    // 光标移出整棵分类树(空白处/别的面板)时清空悬停目标,否则会停在最后一个
    // 目标上,松手时误落。只在拖拽确认期间挂,平时零负担。
    let tree: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> = col.into();
    if drag_confirmed {
        MouseArea::new(tree)
            .on_exit(Message::CategoryDragOver(None))
            .into()
    } else {
        tree
    }
}

/// 分类树一行的行内改名输入框,镜像 `files.rs::tree_edit_row`(同款
/// `byteui::form::input_text::view` 单行 `text_input`,`on_submit` 直接
/// 回车提交,缩进用外层 `Padding::left` 换算,不拼进文本内容)。
pub fn category_rename_row<'a>(
    depth: usize,
    draft: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let indent_px = 4.0 + depth as f32 * 16.0; // 对齐 category_tree_nav 里真实行的缩进算法
    let field = container(byteui::form::input_text::view(
        "",
        draft,
        false,
        Some(category_rename_field_id()),
        false,
        Some(Message::CategoryRenameSubmit),
        false,
        Message::CategoryRenameEdit,
    ))
    .width(Length::Fill)
    .padding(Padding {
        left: indent_px,
        ..Padding::default()
    });
    byteui::interaction::context_menu::wrap(
        field.into(),
        Some(Message::TextInputMenuOpen(
            crate::adapter::TextInputTarget {
                id: category_rename_field_id(),
                secure: false,
            },
        )),
    )
}

/// "全部"/"未分类"两个不可删除/不可右键的伪节点行,视觉对齐真实分类
/// 节点但没有展开箭头。
pub fn category_pseudo_row<'a>(
    icon: icons::IconKind,
    label: String,
    active: bool,
    on_press: Message,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let fg = if active {
        byteui::theme::color::current().cream
    } else {
        byteui::theme::color::current().dim
    };
    button(
        row![
            icons::view(
                icon,
                byteui::theme::icon_size::row(),
                if active {
                    byteui::theme::color::current().gold
                } else {
                    byteui::theme::color::current().dim
                }
            ),
            text(label).size(byteui::theme::font::body()).color(fg),
        ]
        .spacing(8)
        .align_y(iced_widget::core::alignment::Vertical::Center),
    )
    .on_press(on_press)
    .width(Length::Fill)
    .padding([6, 10])
    .style(move |_t: &iced_widget::Theme, _s| button::Style {
        background: if active {
            Some(byteui::theme::color::current().card.into())
        } else {
            None
        },
        text_color: fg,
        border: Border {
            color: if active {
                byteui::theme::color::current().gold
            } else {
                Color::TRANSPARENT
            },
            width: if active { 1.0 } else { 0.0 },
            radius: 6.0.into(),
        },
        ..button::Style::default()
    })
    .into()
}

/// 任务详情弹窗的卡片本体:由独立原生窗口宿主
/// `platform::todo_detail_overlay` 渲染。上半部分是任务**全文**,按 Markdown
/// 渲染(卡片上只显示去掉标记、截断后的纯文字);任务曾被指派给 agent、
/// 或有过派发会话时,下半部分再显示往来回合与回复框。
/// 宽度撑满宿主窗口(整窗逻辑尺寸由 `todo_detail_overlay::card_logical_size`
/// 给定)。
pub fn todo_detail_card<'a>(
    todo: &'a WorkspaceState,
    locale: &str,
    state: TodoState,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let Some(idx) = todo.detail_open_idx() else {
        return column![].into();
    };
    let Some(item) = todo.items().get(idx) else {
        return column![].into();
    };

    let colors = byteui::theme::color::current();
    let body = byteui::theme::font::body();
    // 正文区只留一块空位:渲染后的 Markdown / 编辑器是叠在上面的 wry 子 webview
    // (矩形见 `detail_web::web_rect`,与这里钉死的行高/间距逐项对应)。
    let content_scroll: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
        iced_widget::Space::new()
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
    let row_h = crate::detail_web::chrome_row_h();
    let gap = crate::detail_web::CARD_GAP;
    let pad = crate::detail_web::CARD_PAD;

    // 图标按钮悬停时是图标线条变金色(dim → gold),不加底色,与系统其它图标按钮一致。
    let hover_icon = move |bytes: &'static [u8], size: f32, base: Color| {
        iced_widget::svg(iced_widget::svg::Handle::from_memory(bytes))
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .style(
                move |_t: &iced_widget::Theme, status| iced_widget::svg::Style {
                    color: Some(if status == iced_widget::svg::Status::Hovered {
                        colors.gold
                    } else {
                        base
                    }),
                },
            )
    };
    // 文字按钮同理:悬停文字变金色,无底色。
    let ghost = move |base: Color| {
        move |_t: &iced_widget::Theme, st: button::Status| button::Style {
            background: None,
            border: Border {
                width: 0.0,
                ..Border::default()
            },
            text_color: if matches!(st, button::Status::Hovered | button::Status::Pressed) {
                colors.gold
            } else {
                base
            },
            ..button::Style::default()
        }
    };
    // 右上角 × 关闭按钮。
    let close_btn = button(hover_icon(
        icons::IconKind::X.bytes(),
        byteui::theme::icon_size::row(),
        colors.dim,
    ))
    .on_press(Message::DetailClose)
    .padding(4)
    .style(ghost(colors.dim));
    // 版式与任务卡一致:上方 id + 计划日期(+ 关闭),中间正文,最下面一行固定:
    // 左边“创建者 @ 创建时间”,右边分类、状态、发送给 Agent。
    // 状态与分类在这里只是展示,要改回卡片上改。
    let state_key = match state {
        TodoState::Pending => ("status.pending", "Pending"),
        TodoState::InProgress => ("status.in_progress", "In progress"),
        TodoState::Suspended => ("status.suspended", "Suggested"),
        TodoState::Review => ("status.review", "In review"),
        TodoState::Blocked => ("status.blocked", "Blocked"),
        TodoState::Done => ("status.done", "Done"),
    };
    let category_name = item
        .category_id
        .and_then(|cid| todo.categories().iter().find(|c| c.id == cid))
        .map(|c| c.name.clone())
        .unwrap_or_else(|| crate::i18n::t("category.uncategorized", "Uncategorized", locale));
    let send_tip = crate::i18n::t("card.send_to_agent", "Send to Agent", locale);
    let send_btn = button(hover_icon(
        include_bytes!("../assets/icons/send.svg"),
        byteui::theme::icon_size::row(),
        colors.cream,
    ))
    .on_press(Message::DetailSendToAgent(item.id))
    .padding(4)
    .style(ghost(colors.cream));
    let send_btn = iced_widget::tooltip(
        send_btn,
        container(text(send_tip).size(byteui::theme::font::caption()))
            .padding([4, 8])
            .style(byteui::feedback::dialog::card_style),
        iced_widget::tooltip::Position::Bottom,
    );
    let delete_tip = if todo.detail_is_executing() {
        crate::i18n::t(
            "detail_delete.running",
            "The task is running and cannot be deleted",
            locale,
        )
    } else {
        crate::i18n::t("detail_delete.button", "Delete task", locale)
    };
    let delete_btn = button(icons::view(
        icons::IconKind::Trash,
        byteui::theme::icon_size::row(),
        colors.red,
    ))
    .on_press_maybe((!todo.detail_is_executing()).then_some(Message::DetailDeleteRequest))
    .padding(4)
    .style(ghost(colors.red));
    let delete_btn = iced_widget::tooltip(
        delete_btn,
        container(text(delete_tip).size(byteui::theme::font::caption()))
            .padding([4, 8])
            .style(byteui::feedback::dialog::card_style),
        iced_widget::tooltip::Position::Bottom,
    );
    // 上一条/下一条导航:组内顺序,边界置灰、不循环;有未提交回复时本地 update 忽略。
    let can_leave = !todo.detail_has_draft();
    let prev_id = todo
        .detail_group_neighbor(item.id, -1)
        .filter(|_| can_leave);
    let next_id = todo.detail_group_neighbor(item.id, 1).filter(|_| can_leave);
    let prev_tip = crate::i18n::t("detail.nav.prev", "Previous task", locale);
    let next_tip = crate::i18n::t("detail.nav.next", "Next task", locale);
    let nav_btn = |kind: icons::IconKind, enabled: bool, msg: Message, tip: String| {
        let icon_color = if enabled { colors.cream } else { colors.dim };
        let inner = button(icons::view(
            kind,
            byteui::theme::icon_size::row(),
            icon_color,
        ))
        .padding(4)
        .style(ghost(icon_color));
        let inner = if enabled { inner.on_press(msg) } else { inner };
        iced_widget::tooltip(
            inner,
            container(text(tip).size(byteui::theme::font::caption()))
                .padding([4, 8])
                .style(byteui::feedback::dialog::card_style),
            iced_widget::tooltip::Position::Bottom,
        )
    };
    let prev_btn = nav_btn(
        icons::IconKind::ChevronLeft,
        prev_id.is_some(),
        Message::DetailNavigate(-1),
        prev_tip,
    );
    let next_btn = nav_btn(
        icons::IconKind::ChevronRight,
        next_id.is_some(),
        Message::DetailNavigate(1),
        next_tip,
    );
    let caption = byteui::theme::font::caption();
    let created_at = crate::format_todo_datetime(item.created_ms);
    let created_info = match item.created_by.as_deref() {
        Some("user") => format!(
            "{} @ {created_at}",
            crate::i18n::t("detail.you", "You", locale)
        ),
        Some("external") => format!(
            "{} @ {created_at}",
            crate::i18n::t("card.actor_external", "an outside agent", locale)
        ),
        Some(agent) => format!("{agent} @ {created_at}"),
        None => created_at,
    };
    let menu_button = |label: String, color: Color, msg: Message| {
        button(text(label).size(body))
            .on_press(msg)
            .padding([4, 8])
            .style(ghost(color))
    };
    let with_chevron = |label: String, color: Color, msg: Message| {
        button(
            row![
                text(label).size(body),
                hover_icon(icons::IconKind::ChevronDown.bytes(), 14.0, colors.dim),
            ]
            .spacing(4)
            .align_y(iced_widget::core::Alignment::Center),
        )
        .on_press(msg)
        .padding([4, 8])
        .style(ghost(color))
    };
    let plan_date_label = display_plan_date(item.plan_date.as_deref(), today_ymd().0);
    let top_row = row![
        text(format!("#{:03}", item.id))
            .size(body)
            .color(colors.cream),
        iced_widget::Space::new().width(Length::Fill),
        menu_button(
            plan_date_label,
            colors.dim,
            Message::DetailMenuToggle(DetailMenu::Calendar)
        ),
        close_btn,
    ]
    .spacing(8)
    .align_y(iced_widget::core::Alignment::Center);
    let top_row = container(top_row)
        .height(Length::Fixed(row_h))
        .align_y(iced_widget::core::alignment::Vertical::Center);
    let bottom_row = row![
        text(created_info).size(caption).color(colors.dim),
        iced_widget::Space::new().width(Length::Fill),
        with_chevron(
            category_name,
            colors.cream,
            Message::DetailMenuToggle(DetailMenu::Category)
        ),
        with_chevron(
            crate::i18n::t(state_key.0, state_key.1, locale),
            colors.cream,
            Message::DetailMenuToggle(DetailMenu::Status)
        ),
        prev_btn,
        next_btn,
        delete_btn,
        send_btn,
    ]
    .spacing(0)
    .align_y(iced_widget::core::Alignment::Center);
    // 删除确认就地占用底部行(不另开浮层:另开窗口会让本弹窗失焦关闭)。
    let bottom_row: Element<'a, Message, iced_widget::Theme, iced_widget::Renderer> =
        if todo.detail_delete_confirm_open() {
            row![
                text(crate::i18n::t(
                    "detail_delete.description",
                    "This task will be permanently deleted and cannot be restored.",
                    locale,
                ))
                .size(caption)
                .color(colors.red),
                iced_widget::Space::new().width(Length::Fill),
                menu_button(
                    crate::i18n::t("detail_delete.cancel", "Cancel", locale),
                    colors.cream,
                    Message::DetailDeleteCancel
                ),
                menu_button(
                    crate::i18n::t("detail_delete.confirm", "Delete", locale),
                    colors.red,
                    Message::DetailDeleteConfirm
                ),
            ]
            .spacing(8)
            .align_y(iced_widget::core::Alignment::Center)
            .into()
        } else {
            bottom_row.into()
        };
    let bottom_row = container(bottom_row)
        .height(Length::Fixed(row_h))
        .align_y(iced_widget::core::alignment::Vertical::Center);
    let menu_overlay = detail_menu_overlay(todo, item, locale);
    let has_conversation = item.assigned_agent.is_some() || item.dispatch_session_id.is_some();
    if !has_conversation {
        let card = container(with_menu_layer(
            column![top_row, content_scroll, bottom_row]
                .spacing(gap)
                .padding(pad)
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
            menu_overlay,
        ))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(byteui::feedback::dialog::card_style);
        return container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(iced_widget::core::alignment::Horizontal::Center)
            .align_y(iced_widget::core::alignment::Vertical::Center)
            .into();
    }

    let header = text(
        item.assigned_agent
            .map(|a| {
                crate::i18n::t_args(
                    "detail.assigned_to",
                    "Assigned to: {agent}",
                    locale,
                    &[("agent", a.label())],
                )
            })
            .unwrap_or_else(|| crate::i18n::t("detail.unassigned", "Unassigned", locale)),
    )
    .size(body)
    .color(colors.dim);

    let mut turns_col = column![].spacing(8);
    for turn in todo.detail_turns() {
        let label = if turn.role == "human" {
            crate::i18n::t("detail.you", "You", locale)
        } else {
            item.assigned_agent
                .map(|a| a.label().to_string())
                .unwrap_or_else(|| crate::i18n::t("detail.ai", "AI", locale))
        };
        turns_col = turns_col.push(
            column![
                text(label)
                    .size(byteui::theme::font::caption())
                    .color(byteui::theme::color::current().gold),
                text(turn.content.clone())
                    .size(byteui::theme::font::body())
                    .width(Length::Fill),
            ]
            .spacing(2),
        );
    }
    let turns_scroll = iced_widget::Scrollable::new(turns_col)
        .width(Length::Fill)
        .height(Length::Fill)
        .direction(iced_widget::scrollable::Direction::Vertical(
            byteui::interaction::scrollbar::scrollbar(),
        ))
        .style(|_t, _s| byteui::interaction::scrollbar::scrollbar_style());

    let reply_box = container(byteui::form::input_text::view(
        &crate::i18n::t("detail.reply_placeholder", "Reply...", locale),
        todo.detail_reply_draft(),
        false,
        Some(detail_reply_field_id()),
        false,
        None,
        false,
        Message::DetailReplyInput,
    ))
    .width(Length::Fill);
    let submit_label = if todo.detail_processing() {
        crate::i18n::t("detail.processing", "Processing...", locale)
    } else if todo.detail_execution.as_ref().is_some_and(|i| {
        matches!(
            i.status,
            dozer_model::TaskExecutionStatus::Failed
                | dozer_model::TaskExecutionStatus::Interrupted
        )
    }) {
        crate::i18n::t("detail.retry", "Retry execution", locale)
    } else {
        crate::i18n::t("detail.submit", "Send", locale)
    };
    let submit = button(text(submit_label))
        .on_press_maybe((!todo.detail_processing()).then_some(Message::DetailReplySubmit))
        .padding([6, 12])
        .style(byteui::feedback::dialog::action_button_style(
            byteui::theme::color::current().cream,
        ));

    let status = if let Some(error) = &todo.detail_execution_error {
        error.clone()
    } else if let Some(info) = &todo.detail_execution {
        let key = format!("detail.execution.{}", info.status.as_str());
        let label = crate::i18n::t(&key, info.status.as_str(), locale);
        format!(
            "{}{}",
            label,
            info.error_message
                .as_ref()
                .map(|m| format!(": {m}"))
                .unwrap_or_default()
        )
    } else {
        String::new()
    };
    // 对话区钉成固定高度(`detail_web::conv_block_h`),正文 webview 的高度据此反推。
    let conversation = container(
        column![
            header,
            text(status).size(byteui::theme::font::caption()),
            turns_scroll,
            row![reply_box, submit].spacing(8),
        ]
        .spacing(gap)
        .height(Length::Fill),
    )
    .height(Length::Fixed(crate::detail_web::conv_block_h()));
    let card: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
        column![top_row, content_scroll, conversation, bottom_row,]
            .spacing(gap)
            .padding(pad)
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
    let card = container(with_menu_layer(card, menu_overlay))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(byteui::feedback::dialog::card_style);

    container(card)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(iced_widget::core::alignment::Horizontal::Center)
        .align_y(iced_widget::core::alignment::Vertical::Center)
        .into()
}

type DetailElement<'a> = Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>;

/// 有展开的菜单时,在卡片内容上叠一层:整层透明、点一下收起菜单,上面放菜单本身。
fn with_menu_layer<'a>(
    base: DetailElement<'a>,
    overlay: Option<DetailElement<'a>>,
) -> DetailElement<'a> {
    match overlay {
        Some(layer) => iced_widget::Stack::with_children([base, layer])
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        None => base,
    }
}

/// 详情弹窗里的分类 / 状态 / 日历菜单(没有展开的菜单时返回 `None`)。
fn detail_menu_overlay<'a>(
    todo: &'a WorkspaceState,
    item: &'a dozer_model::TodoInfo,
    locale: &str,
) -> Option<DetailElement<'a>> {
    use iced_widget::core::alignment::{Horizontal, Vertical};
    let menu = todo.detail_menu?;
    let colors = byteui::theme::color::current();
    let body = byteui::theme::font::body();
    // 菜单项/日历格的悬停与系统菜单一致:`tab_hover` 底 + 6px 圆角。
    let menu_style = move |_t: &iced_widget::Theme, st: button::Status| button::Style {
        background: matches!(st, button::Status::Hovered | button::Status::Pressed)
            .then(|| colors.tab_hover.into()),
        border: Border {
            radius: 6.0.into(),
            ..Border::default()
        },
        text_color: colors.cream,
        ..button::Style::default()
    };
    let entry = move |label: String, color: Color, msg: Message| -> DetailElement<'a> {
        button(text(label).size(body).color(color))
            .on_press(msg)
            .width(Length::Fill)
            .padding([6, 12])
            .style(menu_style)
            .into()
    };

    let (content, vertical, right_pad): (DetailElement<'a>, Vertical, f32) = match menu {
        DetailMenu::Status => {
            let current = state_of_item(item);
            let mut col = column![]
                .spacing(2)
                .width(Length::Fixed(crate::detail_web::MENU_STATUS_W));
            for (state, key, fallback) in [
                (TodoState::Pending, "status.pending", "Pending"),
                (TodoState::Suspended, "status.suspended", "Suggested"),
                (TodoState::InProgress, "status.in_progress", "In progress"),
                (TodoState::Blocked, "status.blocked", "Blocked"),
                (TodoState::Review, "status.review", "In review"),
                (TodoState::Done, "status.done", "Done"),
            ] {
                let color = if current == state {
                    colors.gold
                } else {
                    colors.cream
                };
                col = col.push(entry(
                    crate::i18n::t(key, fallback, locale),
                    color,
                    Message::DetailSetStatus(state),
                ));
            }
            (
                col.into(),
                Vertical::Bottom,
                crate::detail_web::MENU_STATUS_RIGHT,
            )
        }
        DetailMenu::Category => {
            let mut col = column![]
                .spacing(2)
                .width(Length::Fixed(crate::detail_web::MENU_CATEGORY_W));
            let uncategorized = item.category_id.is_none();
            col = col.push(entry(
                crate::i18n::t("category.uncategorized", "Uncategorized", locale),
                if uncategorized {
                    colors.gold
                } else {
                    colors.cream
                },
                Message::DetailSetCategory(None),
            ));
            for (depth, category) in category_rows(todo.categories()) {
                let label = format!("{}{}", "    ".repeat(depth), category.name);
                let current = item.category_id == Some(category.id);
                col = col.push(entry(
                    label,
                    if current { colors.gold } else { colors.cream },
                    Message::DetailSetCategory(Some(category.id)),
                ));
            }
            let scroll = iced_widget::Scrollable::new(col)
                .height(Length::Shrink)
                .direction(iced_widget::scrollable::Direction::Vertical(
                    byteui::interaction::scrollbar::scrollbar(),
                ))
                .style(|_t, _s| byteui::interaction::scrollbar::scrollbar_style());
            (
                container(scroll).max_height(260.0).into(),
                Vertical::Bottom,
                crate::detail_web::MENU_CATEGORY_RIGHT,
            )
        }
        DetailMenu::Calendar => {
            let (year, month) = todo.detail_cal;
            let selected = item
                .plan_date
                .as_deref()
                .and_then(parse_plan_date)
                .filter(|(y, m, _)| *y == year && *m == month);
            let nav = |label: &'static str, delta: i32| {
                button(text(label).size(body).color(colors.cream))
                    .on_press(Message::DetailCalShift(delta))
                    .padding([2, 10])
                    .style(menu_style)
            };
            let mut grid = column![
                row![
                    nav("‹", -1),
                    text(format!("{year:04}-{month:02}"))
                        .size(body)
                        .color(colors.cream)
                        .width(Length::Fill)
                        .align_x(Horizontal::Center),
                    nav("›", 1),
                ]
                .align_y(iced_widget::core::Alignment::Center),
                row((0..7).map(|w| {
                    text(crate::i18n::t(&format!("weekday.{w}"), "", locale))
                        .size(byteui::theme::font::caption())
                        .color(colors.dim)
                        .width(Length::Fill)
                        .align_x(Horizontal::Center)
                        .into()
                })),
            ]
            .spacing(6);
            let lead = first_weekday_of(year, month);
            let days = days_in_month(year, month);
            let mut day = 1u32;
            for week in 0..6u32 {
                if day > days {
                    break;
                }
                let cells = (0..7u32).map(|w| -> DetailElement<'a> {
                    let slot = week * 7 + w;
                    if slot < lead || day > days {
                        return iced_widget::Space::new().width(Length::Fill).into();
                    }
                    let d = day;
                    day += 1;
                    let is_selected = selected.is_some_and(|(_, _, sd)| sd == d);
                    button(
                        text(d.to_string())
                            .size(body)
                            .color(if is_selected {
                                colors.gold
                            } else {
                                colors.cream
                            })
                            .width(Length::Fill)
                            .align_x(Horizontal::Center),
                    )
                    .on_press(Message::DetailSetDate(format_plan_date(year, month, d)))
                    .width(Length::Fill)
                    .padding([4, 0])
                    .style(menu_style)
                    .into()
                });
                grid = grid.push(row(cells).spacing(2));
            }
            (
                container(grid)
                    .width(Length::Fixed(crate::detail_web::MENU_CALENDAR_W))
                    .into(),
                Vertical::Bottom,
                crate::detail_web::MENU_CALENDAR_RIGHT,
            )
        }
    };

    let dismiss = iced_widget::MouseArea::new(
        iced_widget::Space::new()
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_press(Message::DetailMenuClose);
    let panel = container(content)
        .padding(crate::detail_web::MENU_PANEL_PAD)
        .style(byteui::feedback::dialog::card_style);
    let positioned = container(panel)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Horizontal::Right)
        .align_y(vertical)
        .padding(Padding {
            top: crate::detail_web::MENU_VERTICAL_PAD,
            right: right_pad,
            bottom: crate::detail_web::MENU_VERTICAL_PAD,
            left: 0.0,
        });
    Some(
        iced_widget::Stack::with_children([dismiss.into(), positioned.into()])
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
    )
}

/// 分类按树先序展开成 (缩进层级, 分类)。
fn category_rows(
    categories: &[dozer_model::CategoryInfo],
) -> Vec<(usize, &dozer_model::CategoryInfo)> {
    fn walk<'c>(
        all: &'c [dozer_model::CategoryInfo],
        parent: Option<i64>,
        depth: usize,
        out: &mut Vec<(usize, &'c dozer_model::CategoryInfo)>,
    ) {
        let mut children: Vec<&dozer_model::CategoryInfo> =
            all.iter().filter(|c| c.parent_id == parent).collect();
        children.sort_by_key(|c| c.rank);
        for child in children {
            out.push((depth, child));
            if depth < 8 {
                walk(all, Some(child.id), depth + 1, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(categories, None, 0, &mut out);
    out
}

/// 弹窗里高亮“当前状态”用:已完成 / 搁置 / 其余算待办(进行中只是待办的派生展示)。
fn state_of_item(item: &dozer_model::TodoInfo) -> TodoState {
    todo_display_state(item, false)
}

#[cfg(test)]
mod clear_confirm_tests {
    use super::*;

    #[test]
    fn clear_confirm_spec_carries_cancel_and_confirm_messages() {
        let spec = clear_confirm_spec("en");
        assert_eq!(spec.title, "Clear list");
        assert_eq!(spec.confirm_label, "Clear");
        assert_eq!(spec.cancel_label, "Cancel");
        assert!(matches!(spec.confirm_msg, Message::ClearListConfirm));
        assert!(matches!(spec.cancel_msg, Message::ClearListCancel));
        assert_eq!(spec.content_spacing, 12.0);

        let zh = clear_confirm_spec("zh-CN");
        assert_eq!(zh.title, "清空列表");
        assert_eq!(zh.confirm_label, "清空");
        assert_eq!(zh.cancel_label, "取消");
    }
}

#[cfg(test)]
mod top_row_tests {
    /// 评审关注点 4:视图用的顶栏行高就是 `adapter::top_row_inner_h_px`,没有第二份。
    #[test]
    fn top_row_height_has_one_source() {
        let scale = byteui::theme::icon_size::scale();
        assert_eq!(
            crate::adapter::top_row_inner_h_px(),
            byteui::theme::geometry::tab_button_size() + 12.0 * scale
        );
    }
}
