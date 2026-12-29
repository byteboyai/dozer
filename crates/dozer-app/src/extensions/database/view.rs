//! Database 面板 view:驱动弹窗/数据源树/表单/内容 pane/浏览与查询视图/
//! schema 树/结果表格/tab 栏与焦点捕获。

use byteui::interaction::icons;
use iced_widget::core::{Border, Element, Length};
use iced_widget::{MouseArea, Scrollable, button, column, container, row, scrollable, text};

use super::*;
use crate::panel_host::PanelHost;
use byteui::interaction::tab_bar::{Tab, TabBar};

/// 驱动管理弹窗:独立原生窗口的卡片内容,视觉模板同 `delete_confirm_popup`
/// (CARD 底 + 圆角描边 + 标题图标)。此前走独立窗口(2026-09-23 起,见
/// `platform::database_drivers_overlay`),卡片填满窗口本身(不再套居中
/// 容器、不再按主窗口宽度算 `dialog::width`)。每行一个 checkbox 前置位的
/// 条目(启用的打 ✓),点按切换启用/禁用,不关弹窗。
pub fn database_drivers_card<'a>(
    app_state: &'a AppState,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let title = row![
        icons::view(
            icons::IconKind::Database,
            byteui::theme::icon_size::row(),
            byteui::theme::color::current().cream,
        ),
        text(t("drivers.title", "Manage Drivers", locale))
            .size(byteui::theme::font::subtitle())
            .color(byteui::theme::color::current().cream),
    ]
    .spacing(6)
    .align_y(iced_widget::core::Alignment::Center);

    let mut items_col = column![].spacing(2);
    for driver in DriverKind::ALL {
        let enabled = app_state.is_enabled(driver);
        let checkbox: Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> =
            text(if enabled { "✓" } else { " " })
                .size(byteui::theme::font::body())
                .into();
        items_col = items_col.push(crate::chrome::menu::item_row_fill(
            Some(checkbox),
            driver.label(),
            byteui::theme::color::current().body,
            Some(Message::ToggleDriver(driver)),
        ));
    }

    let close = button(
        text(t("drivers.close", "Close", locale))
            .size(byteui::theme::font::label())
            .color(byteui::theme::color::current().dim),
    )
    .on_press(Message::DriversPopupToggle)
    .padding([6, 12])
    .style(byteui::feedback::dialog::action_button_style(
        byteui::theme::color::current().dim,
    ));

    container(
        column![
            title,
            text(t(
                "drivers.hint",
                "Only checked drivers appear in the driver dropdown of “New Data Source”.",
                locale,
            ))
            .size(byteui::theme::font::label())
            .color(byteui::theme::color::current().dim),
            items_col,
            byteui::feedback::dialog::actions(row![close]),
        ]
        .spacing(10),
    )
    .padding(16)
    .width(Length::Fill)
    .height(Length::Shrink)
    .style(byteui::feedback::dialog::card_style)
    .into()
}

/// 数据源根节点图标:关系型驱动统一用 `Database`(圆柱),MongoDB 用
/// `Leaf`。现有图标库没有贴切的各厂商品牌图标,退而求其次按"关系型/
/// 文档型"两类区分形状——颜色仍走主题染色(dim),不引入固定品牌色,
/// 跟本仓库其它 icon 的处理口径一致。
pub(crate) fn driver_icon(driver: DriverKind) -> icons::IconKind {
    match driver {
        DriverKind::MongoDB => icons::IconKind::Leaf,
        DriverKind::Postgres | DriverKind::MySQL | DriverKind::Sqlite => icons::IconKind::Database,
    }
}

/// 树行左侧缩进宽度,对齐 header 行的 chevron + 图标列(子行没有自己的
/// chevron 时用这个占位,行内文字信息用这个当左边距)。
pub(crate) fn source_tree_indent() -> Length {
    Length::Fixed(byteui::theme::icon_size::chevron() + byteui::theme::icon_size::tree_row_gap())
}

pub(crate) fn indented_line<'a>(
    text_str: impl Into<String>,
    color: iced_widget::core::Color,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    row![
        iced_widget::space::Space::new().width(source_tree_indent()),
        text(text_str.into())
            .size(byteui::theme::font::caption_sm())
            .color(color),
    ]
    .into()
}

/// `source_tree_node` 的输入。
pub(crate) struct SourceNode<'a> {
    pub source: &'a DataSource,
    pub status: &'a TestStatus,
    pub expanded: bool,
    pub schema: Option<&'a SchemaState>,
    pub hover_action: Option<&'a (String, u8)>,
    pub hovered: bool,
    pub filter: &'a str,
}

/// 数据源卡片:名称与驱动、连接地址、状态、操作按钮;点卡片空白处展开/收起,
/// 右键弹菜单(见 `app.rs` 的 `database_source_context_menu`)。
fn source_card<'a>(
    node: &SourceNode<'a>,
    locale: &str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let SourceNode {
        source,
        status,
        expanded,
        hover_action,
        hovered,
        ..
    } = *node;
    let colors = byteui::theme::color::current();
    let icon_btn =
        |kind: icons::IconKind, on_select: Message, tooltip: String, index: u8, enabled: bool| {
            let id = source.id.clone();
            let lit = hover_action.is_some_and(|(h, i)| h == &source.id && *i == index);
            byteui::interaction::icons::icon_button_entry(
                kind,
                byteui::theme::icon_size::row(),
                false,
                !enabled,
                if lit && enabled { 1.0 } else { 0.0 },
                true,
                byteui::theme::icon_size::row() + 10.0,
                enabled,
                on_select,
                move |over| Message::SourceHoverAction(over.then(|| (id.clone(), index))),
                tooltip,
            )
        };
    let id = &source.id;
    let mut actions = row![].spacing(6);
    if source.driver != DriverKind::MongoDB {
        actions = actions.push(icon_btn(
            icons::IconKind::SquarePlus,
            Message::OpenQueryTab(id.clone()),
            t("card.new_query", "New Query", locale),
            0,
            true,
        ));
    }
    actions = actions
        .push(icon_btn(
            icons::IconKind::RefreshCw,
            Message::TestConnection(id.clone()),
            t("card.test", "Test Connection", locale),
            1,
            true,
        ))
        .push(icon_btn(
            icons::IconKind::RotateCw,
            Message::SchemaRefresh(id.clone()),
            t("card.refresh", "Refresh", locale),
            2,
            expanded,
        ))
        .push(icon_btn(
            icons::IconKind::Settings,
            Message::EditSourceStart(id.clone()),
            t("card.edit", "Edit", locale),
            3,
            true,
        ))
        .push(icon_btn(
            icons::IconKind::Trash,
            Message::DeleteSourceRequest(id.clone()),
            t("card.delete", "Delete", locale),
            4,
            true,
        ));

    let chevron = if expanded {
        icons::IconKind::ChevronDown
    } else {
        icons::IconKind::ChevronRight
    };
    let name = row![
        icons::view(chevron, byteui::theme::icon_size::chevron(), colors.dim),
        icons::view(
            driver_icon(source.driver),
            byteui::theme::icon_size::row(),
            colors.dim
        ),
        text(source.name.clone())
            .size(byteui::theme::font::body())
            .color(colors.cream)
            .shaping(iced_widget::core::text::Shaping::Advanced),
        iced_widget::space::Space::new().width(Length::Fill),
        text(source.driver.label())
            .size(byteui::theme::font::caption_sm())
            .color(colors.dim),
    ]
    .spacing(byteui::theme::icon_size::tree_row_gap())
    .align_y(iced_widget::core::Alignment::Center);
    let mut body = column![
        name,
        text(source_address(source))
            .size(byteui::theme::font::caption_sm())
            .color(colors.dim)
            .shaping(iced_widget::core::text::Shaping::Advanced),
    ]
    .spacing(6);

    let status_line = match status {
        TestStatus::Idle => None,
        TestStatus::Testing => Some((t("source.testing", "Testing…", locale), colors.dim)),
        TestStatus::Ok => Some((t("source.test_ok", "✓ Connected", locale), colors.green)),
        TestStatus::Err(e) => Some((
            t_args(
                "source.test_err",
                "✗ {error}",
                locale,
                &[("error", &crate::i18n::render_localized(e, locale))],
            ),
            colors.red,
        )),
    };
    if let Some((line, color)) = status_line {
        body = body.push(
            text(line)
                .size(byteui::theme::font::caption_sm())
                .color(color)
                .shaping(iced_widget::core::text::Shaping::Advanced),
        );
    }
    body = body.push(
        // 整排按钮不透明:灰掉的按钮不接点击,否则会落到卡片上变成展开/收起。
        container(iced_widget::opaque(actions))
            .width(Length::Fill)
            .align_x(iced_widget::core::alignment::Horizontal::Right),
    );
    let card =
        container(body)
            .padding(10)
            .width(Length::Fill)
            .style(move |_t: &iced_widget::Theme| {
                byteui::interaction::cards::container_card(
                    false,
                    hovered,
                    byteui::theme::color::current().card,
                )
            });
    let hover_id = crate::app::HoverId::row(
        crate::app::PanelKind::Database,
        crate::app::ssh_tab_hover_key(&source.id),
    );
    MouseArea::new(card)
        .on_press(Message::ToggleSourceExpanded(source.id.clone()))
        .on_right_press(Message::SourceContextMenu(source.id.clone()))
        .on_enter(Message::Hover(hover_id, true))
        .on_exit(Message::Hover(hover_id, false))
        .into()
}

/// 数据源卡片 + 展开时的 schema/表子树(复用 `SchemaState`/`schema_tree_row`)。
pub(crate) fn source_tree_node<'a>(
    node: SourceNode<'a>,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let mut col = column![source_card(&node, locale)].spacing(2);
    let SourceNode {
        source,
        expanded,
        schema: st,
        filter,
        ..
    } = node;

    if !expanded {
        return col.into();
    }

    let dim = byteui::theme::color::current().dim;
    let Some(st) = st else {
        return col
            .push(indented_line(t("source.loading", "Loading…", locale), dim))
            .into();
    };

    // 旧快照在手 + 正在刷新 → 一行"刷新中…"提示,旧树照常(同 git_log 不闪空惯例)
    if st.loading_tables() && !st.tables().is_empty() {
        col = col.push(indented_line(
            t("source.refreshing", "Refreshing…", locale),
            dim,
        ));
    }
    if let Some(e) = st.tables_error()
        && !st.tables().is_empty()
    {
        col = col.push(indented_line(
            t_args(
                "source.refresh_failed",
                "Refresh failed: {error}",
                locale,
                &[("error", &crate::i18n::render_localized(e, locale))],
            ),
            byteui::theme::color::current().red,
        ));
    }

    if st.loading_tables() && st.tables().is_empty() {
        col.push(indented_line(t("source.loading", "Loading…", locale), dim))
            .into()
    } else if st.tables().is_empty() {
        if let Some(e) = st.tables_error() {
            col.push(indented_line(
                t_args(
                    "source.refresh_failed_retry",
                    "✗ {error} (right-click to retry)",
                    locale,
                    &[("error", &crate::i18n::render_localized(e, locale))],
                ),
                byteui::theme::color::current().red,
            ))
            .into()
        } else {
            col.push(indented_line(
                t(
                    "source.no_tables",
                    "This database has no tables or views",
                    locale,
                ),
                dim,
            ))
            .into()
        }
    } else {
        let rows = filtered_rows(st, source.driver, filter);
        if rows.is_empty() && !filter.trim().is_empty() {
            col = col.push(indented_line(
                t("source.no_match", "No matching tables", locale),
                dim,
            ));
        }
        for r in rows {
            col = col.push(row![
                iced_widget::space::Space::new().width(source_tree_indent()),
                schema_tree_row(&source.id, source.driver, r, locale),
            ]);
        }
        col.into()
    }
}

/// 新增/编辑数据源弹窗的内容(卡片本体):由独立原生窗口宿主
/// `platform::database_source_overlay` 渲染。视觉模板同 `delete_confirm_popup`
/// (CARD 底 + 圆角描边 + 标题图标)。SQLite 只留"文件路径"一栏,其它驱动
/// 列出 host/port/database/username/password。标题图标用面板自己的
/// `icons::IconKind::Database`(同 `home_panel_head` 头部图标),不用
/// footer 按钮的 `SquarePlus`——同 Todo「清空列表」弹窗的既有口径:标题
/// 图标标的是"这是哪个面板的弹窗",不重复按钮本身的动作语义。
pub fn database_source_card<'a>(
    draft: &'a DataSourceDraft,
    app_state: &'a AppState,
    test_status: &'a TestStatus,
    close_hover: bool,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let title_text = if draft.id.is_some() {
        t("form.edit_title", "Edit Data Source", locale)
    } else {
        t("form.new_title", "New Data Source", locale)
    };
    let title = row![
        icons::view(
            icons::IconKind::Database,
            byteui::theme::icon_size::row(),
            byteui::theme::color::current().cream,
        ),
        text(title_text)
            .size(byteui::theme::font::subtitle())
            .color(byteui::theme::color::current().cream),
    ]
    .spacing(6)
    .align_y(iced_widget::core::Alignment::Center);
    let close_btn = icons::icon_button_entry(
        icons::IconKind::X,
        byteui::theme::icon_size::row(),
        false,
        false,
        if close_hover { 1.0 } else { 0.0 },
        false,
        byteui::theme::geometry::tab_button_size(),
        true,
        Message::DraftCancel,
        Message::DraftCloseHover,
        t("form.close", "Close", locale),
    );
    let header = row![
        title,
        iced_widget::Space::new().width(Length::Fill),
        close_btn
    ]
    .align_y(iced_widget::core::Alignment::Center);

    let mut driver_options: Vec<DriverOption> = Vec::new();
    for driver in DriverKind::ALL {
        // 只列已启用的驱动;若正在编辑的数据源本身用的驱动已被禁用,
        // 仍把它加回来并标注"已禁用"(设计文档"目标"第 4 条)——这里判断
        // "已禁用但是当前草稿正用着"这个特例。
        let is_current = draft.driver == driver;
        if !app_state.is_enabled(driver) && !is_current {
            continue;
        }
        let label = if app_state.is_enabled(driver) {
            driver.label().to_string()
        } else {
            t_args(
                "driver.disabled",
                "{name} (disabled)",
                locale,
                &[("name", driver.label())],
            )
        };
        driver_options.push(DriverOption { driver, label });
    }
    let selected_driver_option = driver_options
        .iter()
        .find(|o| o.driver == draft.driver)
        .cloned();
    let driver_select = byteui::form::select::view(
        driver_options,
        selected_driver_option,
        |opt: DriverOption| Message::DraftDriverChanged(opt.driver),
    );

    let mut col = column![header, driver_select].spacing(8);
    col = col.push(wrap_form_input(
        byteui::form::input_text::view_on_bg(
            &t("form.name", "Name", locale),
            &draft.name,
            false,
            Some(form_field_id("name")),
            false,
            None,
            false,
            Message::DraftNameChanged,
        ),
        form_field_id("name"),
        false,
    ));
    if draft.driver == DriverKind::Sqlite {
        col = col.push(wrap_form_input(
            byteui::form::input_text::view_on_bg(
                &t("form.file_path", "File Path", locale),
                &draft.database,
                false,
                Some(form_field_id("sqlite-database")),
                false,
                None,
                false,
                Message::DraftDatabaseChanged,
            ),
            form_field_id("sqlite-database"),
            false,
        ));
    } else {
        col = col.push(wrap_form_input(
            byteui::form::input_text::view_on_bg(
                &t(
                    "form.uri",
                    "Connection URI (optional; if set, the fields below are ignored, e.g. postgres://user:pw@host:5432/db)",
                    locale,
                ),
                &draft.uri,
                false,
                Some(form_field_id("uri")),
                false,
                None,
                false,
                Message::DraftUriChanged,
            ),
            form_field_id("uri"),
            false,
        ));
        col = col.push(wrap_form_input(
            byteui::form::input_text::view_on_bg(
                &t("form.host", "host", locale),
                &draft.host,
                false,
                Some(form_field_id("host")),
                false,
                None,
                false,
                Message::DraftHostChanged,
            ),
            form_field_id("host"),
            false,
        ));
        col = col.push(wrap_form_input(
            byteui::form::input_text::view_on_bg(
                &t("form.port", "port", locale),
                &draft.port,
                false,
                Some(form_field_id("port")),
                false,
                None,
                false,
                Message::DraftPortChanged,
            ),
            form_field_id("port"),
            false,
        ));
        col = col.push(wrap_form_input(
            byteui::form::input_text::view_on_bg(
                &t("form.database", "database", locale),
                &draft.database,
                false,
                Some(form_field_id("database")),
                false,
                None,
                false,
                Message::DraftDatabaseChanged,
            ),
            form_field_id("database"),
            false,
        ));
        col = col.push(wrap_form_input(
            byteui::form::input_text::view_on_bg(
                &t("form.username", "username", locale),
                &draft.username,
                false,
                Some(form_field_id("username")),
                false,
                None,
                false,
                Message::DraftUsernameChanged,
            ),
            form_field_id("username"),
            false,
        ));
        col = col.push(wrap_form_input(
            byteui::form::input_text::view_on_bg(
                &if draft.id.is_some() {
                    t(
                        "form.password",
                        "password (leave blank to keep unchanged)",
                        locale,
                    )
                } else {
                    t("form.password_new", "Password", locale)
                },
                &draft.password,
                true,
                Some(form_field_id("password")),
                false,
                None,
                false,
                Message::DraftPasswordChanged,
            ),
            form_field_id("password"),
            true,
        ));
    }
    // 按钮样式照抄 `ssh.rs::host_form` 的 `text_btn`:透明背景 + 1px
    // 描边(描边色=文字色),不再用纯色填充按钮,跟主机表单保持同一产品
    // 语言(设计文档回顾)。
    let text_btn = |label: String, color: iced_widget::core::Color, msg: Message| {
        button(text(label).size(byteui::theme::font::label()).color(color))
            .on_press(msg)
            .padding([6, 12])
            .style(
                move |_t: &iced_widget::Theme, s: iced_widget::button::Status| {
                    let hovered = matches!(
                        s,
                        iced_widget::button::Status::Hovered | iced_widget::button::Status::Pressed
                    );
                    iced_widget::button::Style {
                        background: Some(byteui::theme::color::current().bg.into()),
                        border: iced_widget::core::Border {
                            color: if hovered {
                                byteui::theme::color::current().gold
                            } else {
                                color
                            },
                            width: 1.0,
                            radius: 4.0.into(),
                        },
                        text_color: color,
                        ..iced_widget::button::Style::default()
                    }
                },
            )
    };
    // 按钮分两组:"测试连接"靠左;保存/取消靠右,中间用 `Fill` 空位把
    // 两组顶到卡片两端——同 `ssh.rs::host_form` 的既有布局(2026-09-15 新增
    // "测试连接",此前只有保存/取消,靠 `dialog::actions` 整行右对齐;现在
    // 两组各自的对齐关系仍旧,`row!` 里混进一个 `Length::Fill` 子元素会让
    // 外层 `row!` 自动升级成 `Fill` 宽度,不需要再套一层 `dialog::actions`)。
    let left = row![dozer_ui::action_button::action_button(
        dozer_ui::action_button::ActionButton {
            icon: include_bytes!("../icons/plug.svg"),
            label: t("form.test_connection", "Test Connection", locale),
            busy: matches!(test_status, TestStatus::Testing),
            on_press: Some(Message::DraftTestConnection),
        }
    )]
    .spacing(6);
    let right = row![
        text_btn(
            t("form.save", "Save", locale),
            byteui::theme::color::current().cream,
            Message::DraftSave
        ),
        text_btn(
            t("form.cancel", "Cancel", locale),
            byteui::theme::color::current().dim,
            Message::DraftCancel
        ),
    ]
    .spacing(6);
    col = col.push(
        row![left, iced_widget::Space::new().width(Length::Fill), right]
            .spacing(6)
            .align_y(iced_widget::core::Alignment::Center),
    );

    // 测试结果提示行,视觉/文案照抄 `source_tree_node` 卡片上那行状态文字
    // (`Idle` 不显示任何内容,同 `ssh.rs::host_form` 的 `status_text` 既有
    // 处理)。
    let (status_text, status_color) = match test_status {
        TestStatus::Idle => (String::new(), byteui::theme::color::current().dim),
        TestStatus::Testing => (
            t("source.testing", "Testing…", locale),
            byteui::theme::color::current().dim,
        ),
        TestStatus::Ok => (
            t("source.test_ok", "✓ Connected", locale),
            byteui::theme::color::current().green,
        ),
        TestStatus::Err(e) => (
            t_args(
                "source.test_err",
                "✗ {error}",
                locale,
                &[("error", &crate::i18n::render_localized(e, locale))],
            ),
            byteui::theme::color::current().red,
        ),
    };
    if !status_text.is_empty() {
        col = col.push(
            text(status_text)
                .size(byteui::theme::font::caption_sm())
                .color(status_color),
        );
    }

    // 统一弹窗卡片样式:panel 底 + 金色 1.5px 边框(同 `byteui::feedback::dialog::card_style`)。
    // 宽度撑满宿主窗口(整窗逻辑尺寸由
    // `database_source_overlay::card_logical_size` 给定)。
    let dialog = container(col)
        .padding(12)
        .width(Length::Fill)
        .style(byteui::feedback::dialog::card_style);

    container(dialog)
        .width(iced_widget::core::Length::Fill)
        .height(iced_widget::core::Length::Shrink)
        .align_x(iced_widget::core::alignment::Horizontal::Center)
        .align_y(iced_widget::core::alignment::Vertical::Center)
        .into()
}

/// 面板主视图:数据源卡片列表。驱动管理/新增编辑表单/删除确认三个弹窗
/// 已改为窗口级 overlay(见 `app.rs` 的 `popped` 分支),不再需要
/// `AppState` 参数。
pub fn view<'a>(
    app: &'a crate::app::App,
    ws_state: &'a WorkspaceState,
    width: Length,
    outer: Border,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    // 顶部面板标题固定、中间可滚动、底部「管理驱动/新增数据源」footer-bar
    // 固定在面板最下方——镜像 `ssh.rs::view`/`ssh_footer_bar` 的既有布局
    // (原先两个按钮跟标题挤在同一行,不随内容滚动分区,验收反馈参照主机
    // 面板"添加主机"统一到 footer-bar)。
    let head = container(crate::chrome::homespace::home_panel_head(
        icons::IconKind::Database,
        t("panel.title", "Database", locale),
    ))
    .padding(crate::theme::region::project_pane().padding);

    let mut list = column![].spacing(12).padding([0, 20]);

    if ws_state.sources().is_empty() {
        list = list.push(
            text(t("list.empty", "No data sources yet", locale))
                .size(byteui::theme::font::body())
                .color(byteui::theme::color::current().dim),
        );
    } else {
        for source in ws_state.sources() {
            let expanded = ws_state.is_expanded(&source.id);
            let hovered = app.hover_progress(crate::app::HoverId::row(
                crate::app::PanelKind::Database,
                crate::app::ssh_tab_hover_key(&source.id),
            )) > 0.0;
            list = list.push(source_tree_node(
                SourceNode {
                    source,
                    status: ws_state.test_status(&source.id),
                    expanded,
                    schema: ws_state.schema_state(&source.id),
                    hover_action: ws_state.hover_action.as_ref(),
                    hovered,
                    filter: ws_state.tree_filter(),
                },
                locale,
            ));
        }
    }

    let filter = ws_state.any_expanded().then(|| {
        let id = iced_widget::core::widget::Id::new("db-tree-filter");
        container(wrap_form_input(
            byteui::form::input_text::view_on_bg(
                &t("list.filter", "Filter tables", locale),
                ws_state.tree_filter(),
                false,
                Some(id.clone()),
                false,
                None,
                false,
                Message::TreeFilterChanged,
            ),
            id,
            false,
        ))
        .padding([0, 20])
    });

    let scroll = Scrollable::new(list)
        .width(Length::Fill)
        .height(Length::Fill)
        .direction(scrollable::Direction::Vertical(
            byteui::interaction::scrollbar::scrollbar(),
        ))
        .style(|_t, _s| byteui::interaction::scrollbar::scrollbar_style());

    let mut body = column![head].spacing(0);
    if let Some(filter) = filter {
        body = body.push(filter);
    }
    let body = body.push(scroll).push(database_footer_bar(locale));

    let base = container(body)
        .width(width)
        .height(iced_widget::core::Length::Fill)
        .style(
            move |_t: &iced_widget::Theme| iced_widget::container::Style {
                background: Some(byteui::theme::color::current().bg.into()),
                border: outer,
                ..iced_widget::container::Style::default()
            },
        );

    // 「删除数据源」确认框 / 「新增/编辑数据源」表单 / 「管理驱动」**不**
    // 在这里叠(此前的 panel-level `stack!` 只在本面板的 `width` 范围内
    // 居中,而不是整个软件窗体——2026-09-15 改为窗口级 overlay)。现已全部
    // 迁到独立原生子窗口:删除确认见 `platform::confirm_overlay`,数据源
    // 表单、驱动管理见各自的 `platform::*_overlay`。三者互斥由
    // `platform::window_events` 的 `close_other_overlays` 保证。
    base.into()
}

/// 删除数据源确认框的内容描述——宿主(`platform::confirm_overlay`)取这一
/// 份渲染。仅当 `source_id` 能在当前数据源列表里定位到(或至少存在一条待
/// 确认删除)时返回 `Some`。
pub(crate) fn delete_confirm_spec(
    ws_state: &WorkspaceState,
    source_id: &str,
    locale: &str,
) -> Option<byteui::feedback::dialog::ConfirmDialog<Message>> {
    let name = ws_state
        .sources()
        .iter()
        .find(|s| s.id == source_id)
        .map(|s| s.name.to_string())
        .unwrap_or_else(|| source_id.to_string());
    Some(byteui::feedback::dialog::ConfirmDialog {
        icon: None,
        title: t_args(
            "delete.title",
            "Delete data source “{name}”?",
            locale,
            &[("name", &name)],
        ),
        description: t(
            "delete.description",
            "This permanently deletes this connection record and its saved password.",
            locale,
        ),
        cancel_label: t("delete.cancel", "Cancel", locale),
        cancel_msg: Message::DeleteSourceCancel,
        confirm_label: t("delete.confirm", "Delete", locale),
        confirm_msg: Message::DeleteSource(source_id.to_string()),
        close_msg: None,
        confirm_color: byteui::theme::color::current().red,
        content_spacing: 8.0,
    })
}

/// 数据库面板底部 footer-bar:1px `BORDER` 分隔线 + `padding([6, 8])` 容器,
/// 结构照抄 `ssh.rs::ssh_footer_bar`(同一产品语言——"管理驱动"+"新增数据源"
/// 两个按钮固定在面板最下方,不随数据源列表滚动)。两者都是非破坏性操作,
/// 按统一按钮规范(见 `dialog::action_button_border_color` 文档)走灰字 +
/// 描边静止态 `border`、悬浮/按下态变 `gold`(此前固定奶油字 + 不响应
/// hover 的静态描边)。
pub(crate) fn database_footer_bar<'a>(
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let btn = |icon: icons::IconKind, label: String, on_press: Message| {
        // 内容套一层 `width(Fill).align_x(Center)` 容器,让图标+文字在撑满
        // 半行的按钮里整体居中(与 `project/view.rs::footer_button_label`
        // 同款手法——button 本身不会把 Shrink 内容居中,只贴左上角)。
        let content = container(
            row![
                icons::view(
                    icon,
                    byteui::theme::icon_size::row(),
                    byteui::theme::color::current().dim,
                ),
                text(label)
                    .size(byteui::theme::font::label())
                    .color(byteui::theme::color::current().dim),
            ]
            .spacing(6)
            .align_y(iced_widget::core::Alignment::Center),
        )
        .width(Length::Fill)
        .align_x(iced_widget::core::alignment::Horizontal::Center);

        button(content)
            .on_press(on_press)
            .width(Length::Fill)
            .padding([4, 8])
            .style(|_t: &iced_widget::Theme, s| button::Style {
                background: Some(byteui::theme::color::current().bg.into()),
                border: iced_widget::core::Border {
                    color: byteui::feedback::dialog::action_button_border_color(s),
                    width: 1.0,
                    radius: 4.0.into(),
                },
                text_color: byteui::theme::color::current().dim,
                ..button::Style::default()
            })
    };

    let bar = row![
        btn(
            icons::IconKind::Settings,
            t("footer.manage_drivers", "Manage Drivers", locale),
            Message::DriversPopupToggle,
        ),
        btn(
            icons::IconKind::SquarePlus,
            t("footer.add_source", "New Data Source", locale),
            Message::AddSourceStart
        ),
    ]
    .spacing(6)
    .align_y(iced_widget::core::Alignment::Center);

    let top_line = container(iced_widget::Space::new())
        .width(iced_widget::core::Length::Fill)
        .height(iced_widget::core::Length::Fixed(1.0))
        .style(|_t: &iced_widget::Theme| iced_widget::container::Style {
            background: Some(byteui::theme::color::current().border.into()),
            ..iced_widget::container::Style::default()
        });

    let pp = crate::theme::region::project_pane().padding;
    container(column![top_line, bar].spacing(4))
        .width(iced_widget::core::Length::Fill)
        .padding(iced_widget::core::Padding {
            top: 6.0,
            right: pp.right,
            bottom: 6.0,
            left: pp.left,
        })
        .style(|_t: &iced_widget::Theme| iced_widget::container::Style {
            background: None,
            ..iced_widget::container::Style::default()
        })
        .into()
}

/// 右侧内容窗格:tab 栏(表/集合/查询)+ 当前激活 tab 的内容。骨架照抄
/// `workspace.rs::preview_pane_for`,**不**带拖拽换位/右键菜单(设计文档
/// 非目标)。
pub fn content_pane<'a>(
    app: &'a impl PanelHost,
    ws_state: &'a WorkspaceState,
    scope: i64,
    drag_epoch: u64,
    width: Length,
    outer: Border,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let content = ws_state.content();
    // "空白"占位 tab 固定打头,不对应 `content.tabs()` 里任何一条记录,
    // 选中态即 `content.active_idx() == None`——参考 SSH 面板同款设计
    // (见 `Message::SelectBlankTab`)。
    let key = |tab: Option<usize>| DatabaseTabKey { scope, tab };
    // 空白占位 tab 标题前挂 Dozer 品牌标(同 SSH tab 的 Terminal 前缀图标口径),
    // 让"还没有打开任何数据源"的落点带上产品识别度。
    let blank_icon = icons::view(
        icons::IconKind::Dozer,
        byteui::theme::icon_size::row(),
        byteui::theme::color::current().dim,
    );
    let mut tabs: Vec<Tab<'a, DatabaseTabKey, Message>> = vec![Tab {
        id: key(None),
        title: t("tab.blank_title", "Blank", locale),
        prefix: Some(blank_icon),
        suffix: None,
        closable: true,
    }];
    tabs.extend(content.tabs().iter().map(|tab| Tab {
        id: key(Some(tab.id)),
        title: tab_title(tab, ws_state, locale),
        prefix: None,
        suffix: None,
        closable: true,
    }));
    let active = Some(key(content.active_tab().map(|tab| tab.id)));
    let clipped = TabBar::new(tabs, active, Message::TabBar).drag_epoch(drag_epoch);
    // 下拉按钮一直显示(todo #494);只有空白页时下拉里列"空白"一项。
    let db_tab_total = content.tabs().len();
    let overflow_button = crate::chrome::tab_widget::tab_overflow_button(
        db_tab_total,
        app.hover_progress(crate::app::HoverId::tab_overflow(
            crate::app::PanelKind::Database,
        )),
        Message::TabOverflowToggle,
        move |hovered| {
            Message::Hover(
                crate::app::HoverId::tab_overflow(crate::app::PanelKind::Database),
                hovered,
            )
        },
    );
    // 内容侧"收起/展开列表列"按钮(收起左列 schema 树后仍在此可见以便恢复)。
    // 消息为本地 `Message::ToggleListCollapse`,由内核 `App::update` 拦截。
    let collapse = app.list_collapse_button(crate::panel_host::CollapseButton {
        kind: crate::app::PanelKind::Database,
        collapsed: app.list_collapsed(crate::app::PanelKind::Database),
        hover_id: crate::app::HoverId::list_collapse(crate::app::PanelKind::Database),
        tooltip_collapse: t("list.collapse", "Collapse list", locale).into(),
        tooltip_expand: t("list.expand", "Expand list", locale).into(),
        on_select: Message::ToggleListCollapse,
        on_hover: move |hovered| {
            Message::Hover(
                crate::app::HoverId::list_collapse(crate::app::PanelKind::Database),
                hovered,
            )
        },
    });
    let mut tab_bar_row = row![]
        .spacing(4)
        .align_y(iced_widget::core::Alignment::Center);
    if let Some(btn) = overflow_button {
        tab_bar_row = tab_bar_row.push(btn);
    }
    let tab_bar = tab_bar_row.push(clipped).push(collapse);

    // tab 栏下方 1px 分割线,同 SSH/预览面板的 `tab_divider()`(此前漏加,
    // 验收反馈 tab 下方少了一根横线)。外层 padding/tab 栏间距改用
    // `terminal_pane` region(同 `app.rs::ssh_terminal_pane` 的既有取值:
    // padding 8、gap 4)——之前硬编码 16/8 是 SSH 面板的两倍,tab 栏看起来
    // 比主机面板厚一圈(验收反馈"右侧 tab 高度太高")。
    let region = crate::theme::region::terminal_pane();
    let mut col = column![tab_bar, crate::app::tab_divider()].spacing(region.gap);

    match content.active_tab() {
        None => {
            col = col.push(
                container(
                    text(t(
                        "content.placeholder",
                        "Click a table/view/collection in the schema tree on the left, or click + New Query",
                        locale,
                    ))
                    .size(byteui::theme::font::subtitle())
                    .color(byteui::theme::color::current().dim),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(iced_widget::core::alignment::Horizontal::Center)
                .align_y(iced_widget::core::alignment::Vertical::Center),
            );
        }
        Some(tab) => {
            let tab_id = tab.id;
            match content.content(tab_id) {
                Some(TabContent::Browse(b)) => {
                    // 只有关系型表页签能按列排序。
                    let sort_kind = match &tab.kind {
                        DatabaseTabKind::Table { source_id, .. } => driver_of(ws_state, source_id),
                        _ => None,
                    };
                    col = col.push(browse_view(tab_id, b, sort_kind, locale))
                }
                Some(TabContent::Query(q)) => col = col.push(query_view(tab_id, q, locale)),
                None => {}
            }
        }
    }

    let outer_container = container(col.padding(region.padding))
        .width(width)
        .height(iced_widget::core::Length::Fill)
        .style(
            move |_t: &iced_widget::Theme| iced_widget::container::Style {
                background: Some(byteui::theme::color::current().bg.into()),
                border: outer,
                ..iced_widget::container::Style::default()
            },
        );
    outer_container.into()
}

/// `tab_overflow_popup` 的原生菜单版本——纯选择列表,由内核在
/// `app.rs::Message::Database(TabOverflowToggle)` 里调用(需要 `App::last_cursor`
/// 当锚点,同 `tab_overflow_popup` 的既有拦截理由)。仅 macOS 编译。
#[cfg(target_os = "macos")]
pub(crate) fn tab_overflow_items(
    ws_state: &WorkspaceState,
    locale: &str,
) -> Vec<crate::chrome::native_menu::Item<Message>> {
    let content = ws_state.content();
    let mut entries: Vec<(usize, String, bool)> = Vec::new();
    for (i, tab) in content.tabs().iter().enumerate() {
        let idx = i + 1;
        entries.push((
            idx,
            tab_title(tab, ws_state, locale),
            Some(i) == content.active_idx(),
        ));
    }
    let entries =
        crate::chrome::tab_widget::or_blank_entry(entries, t("tab.blank_title", "Blank", locale));
    crate::chrome::tab_widget::tab_overflow_items(&entries, |idx| {
        if idx == 0 {
            Message::SelectBlankTab
        } else {
            Message::SelectTab(idx - 1)
        }
    })
}

/// Database 面板 tab 栏"溢出下拉"浮层。**必须**在 `App::view` 顶层
/// `stack![base, ...]` 里拼(同 `terminal::term_tab_overflow_popup` 文档
/// 解释的理由——`anchor`/`window_size` 是全窗口坐标系,嵌在 `content_pane`
/// 自己的局部布局里换算位置会跟真实点击位置对不上)。
pub fn tab_overflow_popup<'a>(
    app: &'a impl PanelHost,
    ws_state: &'a WorkspaceState,
    locale: &'a str,
) -> Option<Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>> {
    let content = ws_state.content();
    let anchor = content.tab_overflow_anchor()?;
    // 下拉列出该面板内**真实** tab,方便一览/直接跳到任一项,而不是只列
    // 当前被挤出可见区的子集。"空白"占位不进列表(点开也没什么可跳的);
    // 下标沿用调用方 `on_select`/`on_close`(`idx - 1` 换算)既有的 1 起步
    // 方案(0 留给空白,虽然它现在不会出现在列表里,翻译逻辑不用跟着改)。
    let mut overflow_entries: Vec<crate::chrome::tab_widget::TabOverflowEntry<'_, Message>> =
        Vec::new();
    for (i, tab) in content.tabs().iter().enumerate() {
        let idx = i + 1;
        overflow_entries.push(crate::chrome::tab_widget::TabOverflowEntry {
            index: idx,
            prefix: None,
            title: tab_title(tab, ws_state, locale),
            active: Some(i) == content.active_idx(),
            closable: true,
            hover_t: app.hover_progress(crate::app::HoverId::TabOverflowRow(idx)),
        });
    }
    if overflow_entries.is_empty() {
        overflow_entries.push(crate::chrome::tab_widget::TabOverflowEntry {
            index: 0,
            prefix: None,
            title: t("tab.blank_title", "Blank", locale),
            active: true,
            closable: false,
            hover_t: app.hover_progress(crate::app::HoverId::TabOverflowRow(0)),
        });
    }
    Some(crate::chrome::tab_widget::tab_overflow_menu(
        crate::chrome::tab_widget::TabOverflowMenuArgs {
            entries: overflow_entries,
            anchor,
            window_size: app.window_size(),
            on_select: |idx| {
                if idx == 0 {
                    Message::SelectBlankTab
                } else {
                    Message::SelectTab(idx - 1)
                }
            },
            on_close: |idx| Message::CloseTab(idx - 1),
            on_dismiss: Message::TabOverflowDismiss,
            on_row_hover: move |idx, hovered| {
                Message::Hover(crate::app::HoverId::TabOverflowRow(idx), hovered)
            },
        },
    ))
}

pub(crate) fn tab_title(tab: &DatabaseTab, ws_state: &WorkspaceState, locale: &str) -> String {
    let source_name = |id: &str| {
        ws_state
            .sources()
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| id.to_string())
    };
    match &tab.kind {
        DatabaseTabKind::Table {
            source_id,
            schema,
            table,
        } => match schema {
            Some(s) => format!("{table}@{}.{s}", source_name(source_id)),
            None => format!("{table}@{}", source_name(source_id)),
        },
        DatabaseTabKind::Collection { source_id, name } => {
            format!("{name}@{}", source_name(source_id))
        }
        DatabaseTabKind::Query {
            source_id,
            console_seq,
        } => t_args(
            "tab.query_title",
            "Query {seq}@{source}",
            locale,
            &[
                ("seq", &console_seq.to_string()),
                ("source", &source_name(source_id)),
            ],
        ),
    }
}

// 各输入框/SQL 编辑器的稳定 `widget::Id`,供右键菜单把焦点移到被右键的
// 输入(复制/粘贴作用于它,见 main.rs 的合成键盘事件)。表单字段是单例、
// 固定 id;浏览 WHERE/ORDER BY 与查询 SQL 编辑器按 `tab_id` 区分(同个 tab
// 内是单例,多个 tab 互不抢焦点)。
pub(crate) fn form_field_id(component: &'static str) -> iced_widget::core::widget::Id {
    match component {
        "name" => iced_widget::core::widget::Id::new("db-form-name"),
        "sqlite-database" => iced_widget::core::widget::Id::new("db-form-sqlite-database"),
        "uri" => iced_widget::core::widget::Id::new("db-form-uri"),
        "host" => iced_widget::core::widget::Id::new("db-form-host"),
        "port" => iced_widget::core::widget::Id::new("db-form-port"),
        "database" => iced_widget::core::widget::Id::new("db-form-database"),
        "username" => iced_widget::core::widget::Id::new("db-form-username"),
        "password" => iced_widget::core::widget::Id::new("db-form-password"),
        _ => iced_widget::core::widget::Id::new("db-form-unknown"),
    }
}

/// 面板里全部文本输入框的 `widget::Id`。任一真聚焦,按键就不能再转发给终端
/// (漏一个,在那个框里打字会同时写进终端,回车会提交给 agent 会话)。
pub(crate) const DB_INPUT_IDS: &[&str] = &[
    "db-form-name",
    "db-form-sqlite-database",
    "db-form-uri",
    "db-form-host",
    "db-form-port",
    "db-form-database",
    "db-form-username",
    "db-form-password",
    "db-query",
    "db-browse-where",
    "db-browse-order",
    "db-tree-filter",
    "db-cell-detail",
];

pub(crate) fn is_database_input_id(id: &iced_widget::core::widget::Id) -> bool {
    DB_INPUT_IDS
        .iter()
        .any(|name| *id == iced_widget::core::widget::Id::new(name))
}

static DB_FORM_FOCUSED: std::sync::LazyLock<std::sync::Mutex<bool>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(false));

/// 读走并复位(消费式)数据库新增/编辑表单**任意一个字段**上一帧是否持有
/// iced 内部真实焦点——同 `extensions::files::take_search_focused` 的既有
/// 桥接手法。main.rs 键盘路由据此放行给标准 iced 管线,不再像旧版那样只看
/// "表单是否打开"这个粗粒度信号(2026-09 用户反馈根因:数据库/主机面板与
/// Agent 终端分栏同屏显示时,表单开着但用户实际点进的是右侧终端输入框,
/// 旧版信号仍卡真,导致终端收不到任何按键——面板"可不可见"跟字段"是否真
/// 聚焦"是两回事,必须查后者)。
pub(crate) fn take_form_focused() -> bool {
    std::mem::replace(&mut *DB_FORM_FOCUSED.lock().unwrap(), false)
}

/// 每帧 `interface.operate()` 跑一遍:命中 [`DB_INPUT_IDS`] 里任一
/// 输入框且该字段真聚焦,就把 `DB_FORM_FOCUSED` 置真。只在找到"真聚焦"时才
/// 写 `true`,不在遇到未聚焦的匹配字段时写回 `false`——由 `take_form_focused`
/// 消费式复位负责清零(同一帧内至多一个 widget 持有真焦点,不会有两个匹配
/// 字段互相覆盖出错误结果)。`traverse` 必须调用传入的 `operate` 闭包才能
/// 继续递归子节点,道理同 `extensions::files::CaptureSearchFocus` 的既有文档。
pub(crate) struct CaptureFormFocus;
impl iced_widget::core::widget::Operation<()> for CaptureFormFocus {
    fn focusable(
        &mut self,
        id: Option<&iced_widget::core::widget::Id>,
        _bounds: iced_widget::core::Rectangle,
        state: &mut dyn iced_widget::core::widget::operation::Focusable,
    ) {
        if id.is_some_and(is_database_input_id) && state.is_focused() {
            *DB_FORM_FOCUSED.lock().unwrap() = true;
        }
    }

    fn traverse(
        &mut self,
        operate: &mut dyn for<'a> FnMut(
            &'a mut (dyn iced_widget::core::widget::Operation<()> + 'a),
        ),
    ) {
        operate(self);
    }
}
pub(crate) fn new_tab_field_id(
    component: &'static str,
    _tab_id: usize,
) -> iced_widget::core::widget::Id {
    // 内容窗格同一时刻只渲染激活 tab 的控件,不同 tab 用同一个静态 id 不冲突
    // (激活 tab 的编辑器是唯一在 widget 树里的那个)。
    match component {
        "browse-where" => iced_widget::core::widget::Id::new("db-browse-where"),
        "browse-order" => iced_widget::core::widget::Id::new("db-browse-order"),
        "query" => iced_widget::core::widget::Id::new("db-query"),
        _ => iced_widget::core::widget::Id::new("db-unknown"),
    }
}

/// 给数据库表单/浏览/编辑器等输入框套上统一右键菜单封装:外包
/// `MouseArea::on_right_press`,右键下发 `TextInputMenuOpen`(见
/// `byteui::interaction::context_menu`)。`secure` 输入(密码)禁用
/// 复制/剪切(菜单项灰掉),见 `text_input_menu_popup`。
pub(crate) fn wrap_form_input<'a, I>(
    input: I,
    id: iced_widget::core::widget::Id,
    secure: bool,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>
where
    I: Into<Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer>>,
{
    byteui::interaction::context_menu::wrap(
        input.into(),
        Some(Message::TextInputMenuOpen(crate::app::TextInputTarget {
            id,
            secure,
        })),
    )
}

/// 带描边的小按钮;`message` 为 `None` 时置灰不可点。
fn pager_button<'a>(
    label: String,
    message: Option<Message>,
) -> iced_widget::Button<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let colors = byteui::theme::color::current();
    let color = if message.is_some() {
        colors.cream
    } else {
        colors.dim
    };
    button(text(label).size(byteui::theme::font::caption_sm()))
        .padding([3.0, 10.0])
        .on_press_maybe(message)
        .style(
            move |_t: &iced_widget::Theme, _s| iced_widget::button::Style {
                background: None,
                text_color: color,
                border: iced_widget::core::Border {
                    color: iced_widget::core::Color { a: 0.4, ..color },
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..iced_widget::button::Style::default()
            },
        )
}

/// “复制 ▾”“导出 ▾”两个下拉和它们的范围说明。`insert` 只对关系型表页签开放,
/// 且结果里有读不出的值时不给。
fn export_bar<'a>(
    tab_id: usize,
    result: &QueryResult,
    insert: bool,
    locale: &str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let rows = result.rows.len();
    let unreadable = has_unreadable(result);
    let insert = insert && !unreadable;
    let mut scope = t_args(
        "export.scope",
        "{n} rows on this page",
        locale,
        &[("n", &rows.to_string())],
    );
    if unreadable {
        scope.push_str(" · ");
        scope.push_str(&t(
            "export.unreadable",
            "Some values could not be read and export as placeholders",
            locale,
        ));
    }
    let formats = move || {
        let mut formats = vec![
            ExportFormat::Csv,
            ExportFormat::Json,
            ExportFormat::Markdown,
        ];
        if insert {
            formats.push(ExportFormat::Insert);
        }
        formats
    };
    let pick = |label: String, message: fn(usize, ExportFormat) -> Message| {
        let colors = byteui::theme::color::current();
        iced_widget::pick_list(formats(), None::<ExportFormat>, move |f| message(tab_id, f))
            .placeholder(label)
            .padding([3.0, 8.0])
            .text_size(byteui::theme::font::caption_sm())
            .style(
                move |_t: &iced_widget::Theme, _s| iced_widget::pick_list::Style {
                    text_color: colors.cream,
                    placeholder_color: colors.cream,
                    handle_color: colors.dim,
                    background: colors.card.into(),
                    border: iced_widget::core::Border {
                        color: colors.border,
                        width: 1.0,
                        radius: 4.0.into(),
                    },
                },
            )
    };
    row![
        pick(t("export.copy", "Copy", locale), Message::CopyResult),
        pick(t("export.save", "Export", locale), Message::ExportResult),
        text(scope)
            .size(byteui::theme::font::caption_sm())
            .color(byteui::theme::color::current().dim),
    ]
    .spacing(8)
    .align_y(iced_widget::core::Alignment::Center)
    .into()
}

pub(crate) fn browse_view<'a>(
    tab_id: usize,
    b: &'a BrowseState,
    sort_kind: Option<DriverKind>,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let toolbar = row![
        wrap_form_input(
            byteui::form::input_text::view(
                &t(
                    "browse.where",
                    "WHERE (raw SQL fragment, e.g. id > 100)",
                    locale
                ),
                &b.where_clause,
                false,
                Some(new_tab_field_id("browse-where", tab_id)),
                false,
                Some(Message::BrowseRun(tab_id)),
                false,
                move |v| Message::BrowseWhereChanged(tab_id, v),
            ),
            new_tab_field_id("browse-where", tab_id),
            false,
        ),
        wrap_form_input(
            byteui::form::input_text::view(
                &t(
                    "browse.order_by",
                    "ORDER BY (raw SQL fragment, e.g. title DESC)",
                    locale
                ),
                &b.order_by,
                false,
                Some(new_tab_field_id("browse-order", tab_id)),
                false,
                Some(Message::BrowseRun(tab_id)),
                false,
                move |v| Message::BrowseOrderByChanged(tab_id, v),
            ),
            new_tab_field_id("browse-order", tab_id),
            false,
        ),
        byteui::form::select::view(&PAGE_SIZES[..], Some(&b.page_size), move |v| {
            Message::BrowsePageSizeChanged(tab_id, v)
        }),
        pager_button(
            t("browse.prev", "Previous", locale),
            (b.page > 0).then_some(Message::BrowsePrev(tab_id)),
        ),
        text(t_args(
            "browse.page",
            "Page {n}",
            locale,
            &[("n", &(b.page + 1).to_string())],
        ))
        .size(byteui::theme::font::caption_sm())
        .color(byteui::theme::color::current().dim),
        pager_button(
            t("browse.next", "Next", locale),
            b.has_more.then_some(Message::BrowseNext(tab_id)),
        ),
    ]
    .spacing(8)
    .align_y(iced_widget::core::Alignment::Center);

    let mut col = column![toolbar].spacing(8).height(Length::Fill);

    if b.loading {
        col = col.push(loading_hint_localized(
            byteui::feedback::math_curve::Curve::RoseThree,
            "browse.querying",
            "Querying…",
            locale,
            48.0,
        ));
        return col.into();
    }
    if let Some(e) = &b.error {
        col = col.push(
            text(t_args(
                "source.test_err",
                "✗ {error}",
                locale,
                &[("error", &crate::i18n::render_localized(e, locale))],
            ))
            .size(byteui::theme::font::caption_sm())
            .color(byteui::theme::color::current().red),
        );
    }

    match &b.result {
        None => {
            if !b.loading && b.error.is_none() {
                col = col.push(
                    text(t("browse.no_data", "No data", locale))
                        .size(byteui::theme::font::body())
                        .color(byteui::theme::color::current().dim),
                );
            }
        }
        Some(result) if result.rows.is_empty() => {
            col = col.push(
                text(t(
                    "browse.empty_table",
                    "This table currently has no data (or no rows match the filter)",
                    locale,
                ))
                .size(byteui::theme::font::body())
                .color(byteui::theme::color::current().dim),
            );
        }
        Some(result) => {
            col = col.push(export_bar(tab_id, result, sort_kind.is_some(), locale));
            col = col.push(view_grid(
                tab_id,
                result,
                &b.grid,
                sort_kind.map(|k| (k, b.order_by.as_str())),
            ));
            if let Some(detail) = view_detail(tab_id, result, &b.grid, locale) {
                col = col.push(detail);
            }
        }
    }

    col.into()
}

/// SQL 编辑器:代码字体、关键字高亮,`⌘+Enter`(非 mac 为 `Ctrl`)执行。
fn sql_editor<'a>(
    tab_id: usize,
    sql: &'a iced_widget::text_editor::Content,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    use iced_widget::text_editor::{self, Binding, KeyPress, Status};
    iced_widget::text_editor(sql)
        .placeholder("SELECT * FROM ...")
        .id(new_tab_field_id("query", tab_id))
        .font(crate::assets::fonts::code_font())
        .size(byteui::theme::font::body())
        .padding(8)
        .height(Length::Fixed(200.0))
        .on_action(move |action| Message::QueryTextAction(tab_id, action))
        .key_binding(move |press: KeyPress| {
            let enter = press.key
                == iced_widget::core::keyboard::Key::Named(
                    iced_widget::core::keyboard::key::Named::Enter,
                );
            if enter && press.modifiers.command() && matches!(press.status, Status::Focused { .. })
            {
                return Some(Binding::Custom(Message::QueryRun(tab_id)));
            }
            Binding::from_key_press(press)
        })
        .highlight_with::<SqlHighlighter>((), token_format)
        .style(|_theme: &iced_widget::Theme, status: Status| {
            let colors = byteui::theme::color::current();
            let lit = matches!(status, Status::Hovered | Status::Focused { .. });
            text_editor::Style {
                background: colors.card.into(),
                border: iced_widget::core::Border {
                    color: if lit { colors.gold } else { colors.border },
                    width: 1.0,
                    radius: 6.0.into(),
                },
                placeholder: colors.dim,
                value: colors.cream,
                selection: byteui::theme::color::mix(colors.gold, colors.card, 0.6),
            }
        })
        .into()
}

/// 查询历史列表;点一条填回编辑器,不执行。
fn history_view<'a>(
    tab_id: usize,
    entries: &'a [HistoryEntry],
    locale: &str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let colors = byteui::theme::color::current();
    if entries.is_empty() {
        return text(t("history.empty", "No history yet", locale))
            .size(byteui::theme::font::body())
            .color(colors.dim)
            .into();
    }
    let now = now_ms();
    let mut list = column![].spacing(6).width(Length::Fill);
    for (index, entry) in entries.iter().enumerate() {
        let mark = if entry.ok { "✓" } else { "✗" };
        let head = text(format!(
            "{mark} {} · {}",
            entry.source_name,
            age_label(entry.at_ms, now, locale)
        ))
        .size(byteui::theme::font::caption_sm())
        .color(if entry.ok { colors.dim } else { colors.red });
        let preview: String = entry
            .sql
            .lines()
            .take(2)
            .map(|l| l.chars().take(200).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        let body = text(preview)
            .size(byteui::theme::font::caption_sm())
            .font(crate::assets::fonts::code_font())
            .shaping(iced_widget::core::text::Shaping::Advanced)
            .color(colors.body);
        list = list.push(
            button(column![head, body].spacing(2))
                .width(Length::Fill)
                .padding([4.0, 8.0])
                .on_press(Message::HistoryPick(tab_id, index))
                .style(
                    move |_t: &iced_widget::Theme, status| iced_widget::button::Style {
                        background: matches!(status, iced_widget::button::Status::Hovered)
                            .then(|| colors.card.into()),
                        text_color: colors.body,
                        ..iced_widget::button::Style::default()
                    },
                ),
        );
    }
    column![
        pager_button(
            t("history.clear", "Clear History", locale),
            Some(Message::HistoryClear(tab_id)),
        ),
        scrollable(list)
            .height(Length::Fill)
            .direction(scrollable::Direction::Vertical(
                byteui::interaction::scrollbar::scrollbar(),
            ))
            .style(|_t, _s| byteui::interaction::scrollbar::scrollbar_style()),
    ]
    .spacing(6)
    .height(Length::Fill)
    .into()
}

/// SQL 查询控制台 tab。`text_editor` 多行输入 + "执行"按钮 + 结果区;
/// `QueryOutcome` 三态(行集 / 受影响行数 / DDL)分别渲染。
pub(crate) fn query_view<'a>(
    tab_id: usize,
    q: &'a QueryState,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let toolbar = row![
        dozer_ui::action_button::action_button(dozer_ui::action_button::ActionButton {
            icon: include_bytes!("../icons/play.svg"),
            label: t("query.run", "Run", locale),
            busy: q.running,
            on_press: Some(Message::QueryRun(tab_id)),
        }),
        pager_button(
            t("query.history", "History", locale),
            Some(Message::HistoryToggle(tab_id)),
        ),
        text(t("query.shortcut", "Cmd+Enter to run", locale))
            .size(byteui::theme::font::caption_sm())
            .color(byteui::theme::color::current().dim),
    ]
    .spacing(8)
    .align_y(iced_widget::core::Alignment::Center);

    let editor = wrap_form_input(
        sql_editor(tab_id, &q.sql),
        new_tab_field_id("query", tab_id),
        false,
    );

    let mut col = column![toolbar, editor].spacing(8);

    if q.history_open {
        col = col.push(history_view(tab_id, &q.history, locale));
        return col.into();
    }

    if let Some(e) = &q.error {
        col = col.push(
            text(t_args(
                "source.test_err",
                "✗ {error}",
                locale,
                &[("error", &crate::i18n::render_localized(e, locale))],
            ))
            .size(byteui::theme::font::caption_sm())
            .color(byteui::theme::color::current().red),
        );
    }

    let mut notes = Vec::new();
    if let Some(elapsed) = q.elapsed {
        notes.push(t_args(
            "query.elapsed",
            "{ms} ms",
            locale,
            &[("ms", &elapsed.as_millis().to_string())],
        ));
    }
    if let Some(QueryOutcome::Rows(result)) = &q.result
        && result.truncated
    {
        notes.push(t_args(
            "query.truncated",
            "Only the first {n} rows are shown",
            locale,
            &[("n", &result.rows.len().to_string())],
        ));
    }
    if !notes.is_empty() {
        col = col.push(
            text(notes.join(" · "))
                .size(byteui::theme::font::caption_sm())
                .color(byteui::theme::color::current().dim),
        );
    }

    match &q.result {
        None => {}
        Some(QueryOutcome::Rows(result)) if result.rows.is_empty() => {
            col = col.push(
                text(t("query.no_rows", "Query returned no rows", locale))
                    .size(byteui::theme::font::body())
                    .color(byteui::theme::color::current().dim),
            );
        }
        Some(QueryOutcome::Rows(result)) => {
            col = col.push(export_bar(tab_id, result, false, locale));
            col = col.push(view_grid(tab_id, result, &q.grid, None));
            if let Some(detail) = view_detail(tab_id, result, &q.grid, locale) {
                col = col.push(detail);
            }
        }
        Some(QueryOutcome::Affected(n)) => {
            col = col.push(
                text(t_args(
                    "query.affected",
                    "{n} rows affected",
                    locale,
                    &[("n", &n.to_string())],
                ))
                .size(byteui::theme::font::body())
                .color(byteui::theme::color::current().green),
            );
        }
        Some(QueryOutcome::Ddl) => {
            col = col.push(
                text(t("query.success", "Execution succeeded", locale))
                    .size(byteui::theme::font::body())
                    .color(byteui::theme::color::current().green),
            );
        }
    }

    col.into()
}

/// 单行渲染。source_id 用于构造 `ToggleTable`/`OpenTableTab`/`OpenCollectionTab`,driver
/// 决定 MongoDB 集合行(无 chevron、点文字开集合 tab)与关系型表/视图行的差异。
/// 树行按钮:悬停时给底色。
fn tree_row_style(
    _theme: &iced_widget::Theme,
    status: iced_widget::button::Status,
) -> iced_widget::button::Style {
    iced_widget::button::Style {
        background: matches!(status, iced_widget::button::Status::Hovered)
            .then(|| byteui::theme::color::current().card.into()),
        ..iced_widget::button::Style::default()
    }
}

pub(crate) fn schema_tree_row<'a>(
    source_id: &str,
    driver: DriverKind,
    r: SchemaRow<'a>,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let indent = text("  ".repeat(r.depth)).size(crate::workspace::tree_row_font_size());
    match r.kind {
        SchemaRowKind::Schema(name) => {
            let chevron = if r.expanded {
                icons::IconKind::ChevronDown
            } else {
                icons::IconKind::ChevronRight
            };
            let folder = if r.expanded {
                icons::IconKind::FolderOpen
            } else {
                icons::IconKind::Folder
            };
            button(
                row![
                    indent,
                    icons::view(
                        chevron,
                        byteui::theme::icon_size::chevron(),
                        byteui::theme::color::current().dim
                    ),
                    icons::view(
                        folder,
                        byteui::theme::icon_size::row(),
                        byteui::theme::color::current().dim
                    ),
                    text(name.to_string())
                        .size(crate::workspace::tree_row_font_size())
                        .color(byteui::theme::color::current().cream),
                ]
                .spacing(byteui::theme::icon_size::tree_row_gap())
                .align_y(iced_widget::core::Alignment::Center),
            )
            .on_press(Message::ToggleSchema(
                source_id.to_string(),
                name.to_string(),
            ))
            .width(Length::Fill)
            .style(tree_row_style)
            .into()
        }
        SchemaRowKind::Table(t) => {
            let icon_kind = if t.is_view {
                icons::IconKind::Eye
            } else {
                icons::IconKind::Table // MongoDB 集合复用这个图标,视觉上够用(设计文档)
            };
            let icon = icons::view(
                icon_kind,
                byteui::theme::icon_size::row(),
                byteui::theme::color::current().dim,
            );
            let label = text(t.name.clone())
                .size(crate::workspace::tree_row_font_size())
                .color(byteui::theme::color::current().cream);
            let open_msg = if driver == DriverKind::MongoDB {
                Message::OpenCollectionTab {
                    source_id: source_id.to_string(),
                    name: t.name.clone(),
                }
            } else {
                Message::OpenTableTab {
                    source_id: source_id.to_string(),
                    schema: t.schema.clone(),
                    table: t.name.clone(),
                }
            };
            let label_btn = button(
                row![icon, label]
                    .spacing(byteui::theme::icon_size::tree_row_gap())
                    .align_y(iced_widget::core::Alignment::Center),
            )
            .on_press(open_msg)
            .width(Length::Fill)
            .style(tree_row_style);

            let mut row_el = row![indent].spacing(byteui::theme::icon_size::tree_row_gap());
            if driver == DriverKind::MongoDB {
                // MongoDB 集合无列层可展开,不画 chevron,留同宽空位对齐。
                row_el = row_el.push(
                    iced_widget::space::Space::new()
                        .width(Length::Fixed(byteui::theme::icon_size::chevron())),
                );
            } else {
                let chevron_icon = if r.expanded {
                    icons::IconKind::ChevronDown
                } else {
                    icons::IconKind::ChevronRight
                };
                let chevron_btn = button(icons::view(
                    chevron_icon,
                    byteui::theme::icon_size::chevron(),
                    byteui::theme::color::current().dim,
                ))
                .on_press(Message::ToggleTable {
                    source_id: source_id.to_string(),
                    schema: t.schema.clone(),
                    table: t.name.clone(),
                })
                .style(tree_row_style);
                row_el = row_el.push(chevron_btn);
            }
            row_el
                .push(label_btn)
                .align_y(iced_widget::core::Alignment::Center)
                .into()
        }
        SchemaRowKind::Column(c) => {
            // 可空性用颜色深浅表达:非空 CREAM、可空 BODY(不加 "NOT NULL" 文本)
            let name_color = if c.nullable {
                byteui::theme::color::current().body
            } else {
                byteui::theme::color::current().cream
            };
            row![
                indent,
                iced_widget::space::Space::new()
                    .width(Length::Fixed(
                        byteui::theme::icon_size::chevron()
                            + byteui::theme::icon_size::tree_row_gap()
                            + byteui::theme::icon_size::row()
                            + byteui::theme::icon_size::tree_row_gap(),
                    ))
                    .height(Length::Shrink),
                text(c.name.clone())
                    .size(crate::workspace::tree_row_font_size())
                    .color(name_color),
                text(c.type_name.clone())
                    .size(byteui::theme::font::caption_sm())
                    .color(byteui::theme::color::current().dim),
            ]
            .spacing(6)
            .align_y(iced_widget::core::Alignment::Center)
            .into()
        }
        SchemaRowKind::ColumnsLoading => row![
            indent,
            iced_widget::space::Space::new()
                .width(Length::Fixed(
                    byteui::theme::icon_size::chevron()
                        + byteui::theme::icon_size::tree_row_gap()
                        + byteui::theme::icon_size::row()
                        + byteui::theme::icon_size::tree_row_gap(),
                ))
                .height(Length::Shrink),
            text(t("tree.columns_loading", "Loading columns…", locale))
                .size(crate::workspace::tree_row_font_size())
                .color(byteui::theme::color::current().dim),
        ]
        .spacing(6)
        .align_y(iced_widget::core::Alignment::Center)
        .into(),
        SchemaRowKind::ColumnsFailed(e) => row![
            indent,
            iced_widget::space::Space::new()
                .width(Length::Fixed(
                    byteui::theme::icon_size::chevron()
                        + byteui::theme::icon_size::tree_row_gap()
                        + byteui::theme::icon_size::row()
                        + byteui::theme::icon_size::tree_row_gap(),
                ))
                .height(Length::Shrink),
            text(t_args(
                "tree.columns_failed",
                "Failed to load columns: {error}",
                locale,
                &[("error", &crate::i18n::render_localized(e, locale))],
            ))
            .size(crate::workspace::tree_row_font_size())
            .color(byteui::theme::color::current().red),
            text(t(
                "tree.columns_failed_retry",
                "(collapse and expand to retry)",
                locale,
            ))
            .size(byteui::theme::font::caption_sm())
            .color(byteui::theme::color::current().dim),
        ]
        .spacing(6)
        .align_y(iced_widget::core::Alignment::Center)
        .into(),
    }
}

/// 右侧内容窗格里的一个 tab。`id` 是跨重排/关闭都稳定的标识(消息/异步
/// 结果按它路由,不用索引——索引会随关闭其它 tab 而漂移)。
pub struct DatabaseTab {
    pub id: usize,
    pub kind: DatabaseTabKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DatabaseTabKind {
    Table {
        source_id: String,
        schema: Option<String>,
        table: String,
    },
    Collection {
        source_id: String,
        name: String,
    },
    /// `console_seq` 只用来生成默认标题("查询 1"/"查询 2"),不参与去重
    /// 比较——`open_query` 永远新开,同一数据源可以有多个查询 tab。
    Query {
        source_id: String,
        console_seq: u32,
    },
}

impl DatabaseTabKind {
    fn source_id(&self) -> &str {
        match self {
            DatabaseTabKind::Table { source_id, .. }
            | DatabaseTabKind::Collection { source_id, .. }
            | DatabaseTabKind::Query { source_id, .. } => source_id,
        }
    }
}

/// 表格/集合浏览页的页大小可选项。
pub const PAGE_SIZES: [u32; 3] = [50, 100, 500];

/// 表格/集合浏览 tab 的状态。`run_seq` 是过期结果防线:每次发起查询
/// `+1` 并带进异步闭包,结果落地时核对是否仍是发出时那个值(设计文档
/// "异步路由与过期防线"一节)。
pub struct BrowseState {
    pub where_clause: String,
    pub order_by: String,
    pub page: u32,
    pub page_size: u32,
    pub has_more: bool,
    pub loading: bool,
    pub error: Option<dozer_model::LocalizedText>,
    pub result: Option<QueryResult>,
    pub(crate) grid: GridState,
    pub(crate) run_seq: u64,
}

impl Default for BrowseState {
    fn default() -> Self {
        Self {
            where_clause: String::new(),
            order_by: String::new(),
            page: 0,
            page_size: PAGE_SIZES[0],
            has_more: false,
            loading: false,
            error: None,
            result: None,
            grid: GridState::default(),
            run_seq: 0,
        }
    }
}

impl BrowseState {
    /// 发起一次新请求前调用:`run_seq +1` 并置 loading,返回新 seq 供
    /// 异步闭包携带。
    pub fn begin_run(&mut self) -> u64 {
        self.run_seq += 1;
        self.loading = true;
        self.run_seq
    }

    /// 结果落地时核对:seq 不是当前这轮 → 过期,调用方应丢弃不落地。
    pub fn is_current_run(&self, seq: u64) -> bool {
        self.loading && self.run_seq == seq
    }
}

/// SQL 查询控制台 tab 的状态。`sql` 用 `text_editor::Content`(同
/// `todo.rs` 任务内容多行编辑框的既有用法),不是纯 `String`——
/// `byteui::form::text_area::view` 要求这个类型。
pub struct QueryState {
    pub sql: iced_widget::text_editor::Content,
    pub running: bool,
    pub error: Option<dozer_model::LocalizedText>,
    pub result: Option<QueryOutcome>,
    /// 这一轮开始的时刻与上一轮耗时。
    pub started: Option<std::time::Instant>,
    pub elapsed: Option<std::time::Duration>,
    /// 正在跑的语句,结果落地时记进历史。
    pub(crate) ran_sql: Option<String>,
    /// 历史列表开着时占住结果区;条目在打开时读一次。
    pub(crate) history_open: bool,
    pub(crate) history: Vec<HistoryEntry>,
    pub(crate) grid: GridState,
    pub(crate) run_seq: u64,
}

impl Default for QueryState {
    fn default() -> Self {
        Self {
            sql: iced_widget::text_editor::Content::new(),
            running: false,
            error: None,
            result: None,
            started: None,
            elapsed: None,
            ran_sql: None,
            history_open: false,
            history: Vec::new(),
            grid: GridState::default(),
            run_seq: 0,
        }
    }
}

impl QueryState {
    pub fn begin_run(&mut self) -> u64 {
        self.run_seq += 1;
        self.running = true;
        self.started = Some(std::time::Instant::now());
        self.elapsed = None;
        self.run_seq
    }

    pub fn is_current_run(&self, seq: u64) -> bool {
        self.running && self.run_seq == seq
    }
}

pub enum TabContent {
    Browse(BrowseState),
    Query(QueryState),
}

#[derive(Debug, Clone, PartialEq)]
pub enum CellValue {
    /// 读不出真实值(二进制、不认识的类型);里面是给人看的占位文字,不是数据。
    Unreadable(String),
    Text(String),
    Null,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<CellValue>>,
    /// 只取了前 [`QUERY_ROW_LIMIT`] 行。
    pub truncated: bool,
}

/// 查询控制台一次最多取这么多行。
pub(crate) const QUERY_ROW_LIMIT: usize = 1000;

#[derive(Debug, Clone)]
pub enum QueryOutcome {
    Rows(QueryResult),
    Affected(u64),
    Ddl,
}

/// 右侧内容窗格:多个表/集合/查询 tab,`active` 是**索引**(同
/// `PreviewPane::active_idx()` 的约定,tab 栏渲染/hover 状态按索引找)。
/// `None` = 当前选中的是 tab 栏最前面固定的"空白"占位 tab(不在
/// `tabs` 里,参考 `extensions/ssh.rs::ssh_active` 同款 `Option` 设计)。
/// `contents` 按**稳定 id**存(消息/异步结果按 id 路由,索引会随关闭
/// 漂移)。
#[derive(Default)]
pub struct DatabaseContentState {
    pub(crate) tabs: Vec<DatabaseTab>,
    pub(crate) contents: std::collections::HashMap<usize, TabContent>,
    pub(crate) active: Option<usize>,
    pub(crate) next_id: usize,
    pub(crate) next_console_seq: u32,
    /// tab 栏溢出下拉的悬浮锚点,语义同 `Workspace::term_tab_overflow_anchor`。
    pub(crate) tab_overflow_anchor: Option<(f32, f32)>,
}

impl DatabaseContentState {
    pub fn tabs(&self) -> &[DatabaseTab] {
        &self.tabs
    }

    pub fn active_idx(&self) -> Option<usize> {
        self.active
    }

    pub fn tab_overflow_anchor(&self) -> Option<(f32, f32)> {
        self.tab_overflow_anchor
    }

    // 仅非 mac 平台调用:mac 上 `TabOverflowToggle` 直接同步弹原生 NSMenu,
    // 不再写这个锚点(见 `app.rs` 对应分支)。
    #[cfg(not(target_os = "macos"))]
    pub fn toggle_tab_overflow(&mut self, cursor: (f32, f32)) {
        self.tab_overflow_anchor = if self.tab_overflow_anchor.is_some() {
            None
        } else {
            Some(cursor)
        };
    }

    pub fn dismiss_tab_overflow(&mut self) {
        self.tab_overflow_anchor = None;
    }

    pub fn active_tab(&self) -> Option<&DatabaseTab> {
        self.tabs.get(self.active?)
    }

    pub fn content(&self, id: usize) -> Option<&TabContent> {
        self.contents.get(&id)
    }

    pub fn content_mut(&mut self, id: usize) -> Option<&mut TabContent> {
        self.contents.get_mut(&id)
    }

    fn push(&mut self, kind: DatabaseTabKind, content: TabContent) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(DatabaseTab { id, kind });
        self.contents.insert(id, content);
        self.active = Some(self.tabs.len() - 1);
        id
    }

    /// 已开同一张表的 tab → 聚焦(内容/游标不重置);否则新开一个空浏览态。
    pub fn open_table(
        &mut self,
        source_id: String,
        schema: Option<String>,
        table: String,
    ) -> usize {
        if let Some((idx, tab)) = self.tabs.iter().enumerate().find(|(_, t)| {
            matches!(&t.kind, DatabaseTabKind::Table { source_id: s, schema: sc, table: tb }
                if *s == source_id && *sc == schema && *tb == table)
        }) {
            self.active = Some(idx);
            return tab.id;
        }
        self.push(
            DatabaseTabKind::Table {
                source_id,
                schema,
                table,
            },
            TabContent::Browse(BrowseState::default()),
        )
    }

    /// 已开同一个集合的 tab → 聚焦;否则新开。
    pub fn open_collection(&mut self, source_id: String, name: String) -> usize {
        if let Some((idx, tab)) = self.tabs.iter().enumerate().find(|(_, t)| {
            matches!(&t.kind, DatabaseTabKind::Collection { source_id: s, name: n }
                if *s == source_id && *n == name)
        }) {
            self.active = Some(idx);
            return tab.id;
        }
        self.push(
            DatabaseTabKind::Collection { source_id, name },
            TabContent::Browse(BrowseState::default()),
        )
    }

    /// 查询 tab 永不去重,`console_seq` 递增当默认标题的编号来源。
    pub fn open_query(&mut self, source_id: String) -> usize {
        self.next_console_seq += 1;
        let seq = self.next_console_seq;
        self.push(
            DatabaseTabKind::Query {
                source_id,
                console_seq: seq,
            },
            TabContent::Query(QueryState::default()),
        )
    }

    /// 切换页签后滚动控件从顶部重建,记着的滚动量要一起清掉。
    fn rewind_scroll(&mut self) {
        for content in self.contents.values_mut() {
            match content {
                TabContent::Browse(b) => b.grid.offset_y = 0.0,
                TabContent::Query(q) => q.grid.offset_y = 0.0,
            }
        }
    }

    pub fn select(&mut self, idx: usize) {
        self.rewind_scroll();
        if idx < self.tabs.len() {
            self.active = Some(idx);
        }
        self.tab_overflow_anchor = None;
    }

    /// 点固定的"空白"占位 tab:不对应 `tabs` 里任何一条记录,选中态就是
    /// `active == None`(同 `ssh::update` 里 `Message::SelectBlankTab` 的
    /// 处理)。
    pub fn select_blank(&mut self) {
        self.active = None;
        self.tab_overflow_anchor = None;
    }

    /// 关闭指定索引的 tab。`active` 调整规则同浏览器标签页惯例:关掉
    /// active 之前的 tab → active 索引减 1(仍指向原 tab);关掉 active
    /// 自己且不是最后一个 → active 索引不变(自然落到后一个 tab 上);
    /// 关掉最后一个 tab 且它正是 active → active 收缩到新的最后一个。
    /// `active == None`(正显示"空白"占位 tab)时关掉某个后台 tab 不改变
    /// 选中态,仍留在空白 tab 上。
    pub fn close(&mut self, idx: usize) {
        self.rewind_scroll();
        if idx >= self.tabs.len() {
            return;
        }
        let id = self.tabs[idx].id;
        self.tabs.remove(idx);
        self.contents.remove(&id);
        if self.tabs.is_empty() {
            self.active = None;
            return;
        }
        match self.active {
            None => {}
            Some(a) if a >= self.tabs.len() => self.active = Some(self.tabs.len() - 1),
            Some(a) if idx < a => self.active = Some(a - 1),
            Some(_) => {}
        }
    }

    /// 数据源被删除/编辑保存(连接信息可能变了)时,关掉所有关联 tab。
    pub fn close_by_source(&mut self, source_id: &str) {
        while let Some(idx) = self
            .tabs
            .iter()
            .position(|t| t.kind.source_id() == source_id)
        {
            self.close(idx);
        }
    }
}

/// 数据浏览/查询执行用的驱动原生连接池(区别于阶段 1/2 introspection
/// 专用的 `sqlx::AnyPool`——原生池才能正确解码真实列类型,设计文档
/// "架构与数据流 §4"一节)。
pub(crate) enum NativePool {
    Pg(sqlx::PgPool),
    MySql(sqlx::MySqlPool),
    Sqlite(sqlx::SqlitePool),
}

pub(crate) async fn connect_native(kind: DriverKind, url: &str) -> Result<NativePool, String> {
    match kind {
        DriverKind::Postgres => sqlx::PgPool::connect(url)
            .await
            .map(NativePool::Pg)
            .map_err(|e| e.to_string()),
        DriverKind::MySQL => sqlx::MySqlPool::connect(url)
            .await
            .map(NativePool::MySql)
            .map_err(|e| e.to_string()),
        DriverKind::Sqlite => sqlx::SqlitePool::connect(url)
            .await
            .map(NativePool::Sqlite)
            .map_err(|e| e.to_string()),
        DriverKind::MongoDB => unreachable!("connect_native 不处理 MongoDB"),
    }
}

pub(crate) async fn close_native(pool: NativePool) {
    match pool {
        NativePool::Pg(p) => p.close().await,
        NativePool::MySql(p) => p.close().await,
        NativePool::Sqlite(p) => p.close().await,
    }
}

/// 行 → 结果集:表头来自首行的列元信息(0 行结果时没有列头——已知限制,
/// 见设计文档"错误处理"一节的补充说明,浏览页对 0 行走友好提示而不是
/// 空表头)。三种 `Row` 类型共享这一个泛型函数。
pub(crate) fn rows_to_result<R: sqlx::Row>(
    rows: &[R],
    stringify: impl Fn(&R) -> Vec<CellValue>,
) -> QueryResult
where
    <R::Database as sqlx::Database>::Column: sqlx::Column,
{
    use sqlx::Column;
    let columns = rows
        .first()
        .map(|r| r.columns().iter().map(|c| c.name().to_string()).collect())
        .unwrap_or_default();
    let rows = rows.iter().map(&stringify).collect();
    QueryResult {
        columns,
        rows,
        truncated: false,
    }
}

/// 二进制列只报长度,并且标成“读不出”:这串文字不能当数据导出。
macro_rules! return_unreadable_bytes {
    ($row:ident, $i:ident, $out:ident) => {{
        if let Ok(bytes) = $row.try_get::<Vec<u8>, _>($i) {
            $out.push(CellValue::Unreadable(format!("<{} bytes>", bytes.len())));
            continue;
        }
        None
    }};
}

/// Postgres 行转字符串。常见标量类型直接 match `TypeInfo::name()`;
/// UUID/时间/JSON(B)/NUMERIC 走 Step 1 新加的 sqlx feature 解码;解不出的
/// 生僻类型(数组、自定义枚举、复合类型…)显示占位,不 panic、不让整行
/// 失败(设计文档"架构与数据流 §4")。
pub(crate) fn stringify_pg_row(row: &sqlx::postgres::PgRow) -> Vec<CellValue> {
    use sqlx::{Row, TypeInfo, ValueRef};
    let mut out = Vec::with_capacity(row.len());
    for i in 0..row.len() {
        let Ok(raw) = row.try_get_raw(i) else {
            out.push(CellValue::Null);
            continue;
        };
        if raw.is_null() {
            out.push(CellValue::Null);
            continue;
        }
        let type_name = raw.type_info().name().to_ascii_uppercase();
        let decoded: Option<String> = match type_name.as_str() {
            "BOOL" => row.try_get::<bool, _>(i).ok().map(|v| v.to_string()),
            "INT2" => row.try_get::<i16, _>(i).ok().map(|v| v.to_string()),
            "INT4" => row.try_get::<i32, _>(i).ok().map(|v| v.to_string()),
            "INT8" => row.try_get::<i64, _>(i).ok().map(|v| v.to_string()),
            "FLOAT4" => row.try_get::<f32, _>(i).ok().map(|v| v.to_string()),
            "FLOAT8" => row.try_get::<f64, _>(i).ok().map(|v| v.to_string()),
            "TEXT" | "VARCHAR" | "BPCHAR" | "NAME" | "CITEXT" => row.try_get::<String, _>(i).ok(),
            "BYTEA" => return_unreadable_bytes!(row, i, out),
            "UUID" => row
                .try_get::<sqlx::types::Uuid, _>(i)
                .ok()
                .map(|v| v.to_string()),
            "TIMESTAMP" => row
                .try_get::<sqlx::types::chrono::NaiveDateTime, _>(i)
                .ok()
                .map(|v| v.to_string()),
            "TIMESTAMPTZ" => row
                .try_get::<sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>, _>(i)
                .ok()
                .map(|v| v.to_string()),
            "DATE" => row
                .try_get::<sqlx::types::chrono::NaiveDate, _>(i)
                .ok()
                .map(|v| v.to_string()),
            "JSON" | "JSONB" => row
                .try_get::<serde_json::Value, _>(i)
                .ok()
                .map(|v| v.to_string()),
            "NUMERIC" => row
                .try_get::<sqlx::types::Decimal, _>(i)
                .ok()
                .map(|v| v.to_string()),
            _ => None,
        };
        out.push(match decoded {
            Some(s) => CellValue::Text(s),
            None => CellValue::Unreadable(format!("<unsupported type: {type_name}>")),
        });
    }
    out
}

/// MySQL 行转字符串,类型名集合参照 `information_schema.columns.data_type`
/// 在 MySQL 里的常见取值(大写)。
pub(crate) fn stringify_mysql_row(row: &sqlx::mysql::MySqlRow) -> Vec<CellValue> {
    use sqlx::{Row, TypeInfo, ValueRef};
    let mut out = Vec::with_capacity(row.len());
    for i in 0..row.len() {
        let Ok(raw) = row.try_get_raw(i) else {
            out.push(CellValue::Null);
            continue;
        };
        if raw.is_null() {
            out.push(CellValue::Null);
            continue;
        }
        let type_name = raw.type_info().name().to_ascii_uppercase();
        let decoded: Option<String> = match type_name.as_str() {
            "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "INTEGER" => {
                row.try_get::<i64, _>(i).ok().map(|v| v.to_string())
            }
            // 驱动把 TINYINT(1) 叫 BOOLEAN,但里面可以是任意小整数。
            "BOOLEAN" => row
                .try_get_unchecked::<i64, _>(i)
                .ok()
                .map(|v| v.to_string()),
            "TINYINT UNSIGNED" | "SMALLINT UNSIGNED" | "MEDIUMINT UNSIGNED" | "INT UNSIGNED"
            | "BIGINT UNSIGNED" | "YEAR" | "BIT" => row
                .try_get_unchecked::<u64, _>(i)
                .ok()
                .map(|v| v.to_string()),
            "TIME" => row
                .try_get::<sqlx::mysql::types::MySqlTime, _>(i)
                .ok()
                .map(|v| v.to_string()),
            "BIGINT" => row.try_get::<i64, _>(i).ok().map(|v| v.to_string()),
            "FLOAT" => row.try_get::<f32, _>(i).ok().map(|v| v.to_string()),
            "DOUBLE" => row.try_get::<f64, _>(i).ok().map(|v| v.to_string()),
            "VARCHAR" | "CHAR" | "TINYTEXT" | "TEXT" | "MEDIUMTEXT" | "LONGTEXT" | "ENUM"
            | "SET" => row.try_get_unchecked::<String, _>(i).ok(),
            "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB" | "VARBINARY" | "BINARY" => {
                return_unreadable_bytes!(row, i, out)
            }
            "DATE" => row
                .try_get::<sqlx::types::chrono::NaiveDate, _>(i)
                .ok()
                .map(|v| v.to_string()),
            "DATETIME" | "TIMESTAMP" => row
                .try_get::<sqlx::types::chrono::NaiveDateTime, _>(i)
                .ok()
                .map(|v| v.to_string()),
            "JSON" => row
                .try_get::<serde_json::Value, _>(i)
                .ok()
                .map(|v| v.to_string()),
            "DECIMAL" => row
                .try_get::<sqlx::types::Decimal, _>(i)
                .ok()
                .map(|v| v.to_string()),
            _ => None,
        };
        out.push(match decoded {
            Some(s) => CellValue::Text(s),
            None => CellValue::Unreadable(format!("<unsupported type: {type_name}>")),
        });
    }
    out
}

/// SQLite 行转字符串。SQLite 只有 5 种存储类型(含 NULL),`Any` 驱动
/// 原本也能应付——这里用原生池只是为了和 Postgres/MySQL 走同一套
/// `NativePool`/`rows_to_result` 代码路径,不是因为 SQLite 真的需要。
pub(crate) fn stringify_sqlite_row(row: &sqlx::sqlite::SqliteRow) -> Vec<CellValue> {
    use sqlx::{Row, TypeInfo, ValueRef};
    let mut out = Vec::with_capacity(row.len());
    for i in 0..row.len() {
        let Ok(raw) = row.try_get_raw(i) else {
            out.push(CellValue::Null);
            continue;
        };
        if raw.is_null() {
            out.push(CellValue::Null);
            continue;
        }
        let type_name = raw.type_info().name().to_ascii_uppercase();
        let decoded: Option<String> = match type_name.as_str() {
            "INTEGER" | "BOOLEAN" => row.try_get::<i64, _>(i).ok().map(|v| v.to_string()),
            "REAL" => row.try_get::<f64, _>(i).ok().map(|v| v.to_string()),
            "TEXT" => row.try_get::<String, _>(i).ok(),
            "BLOB" => return_unreadable_bytes!(row, i, out),
            _ => row.try_get::<String, _>(i).ok(), // SQLite 动态类型,兜底当文本试一次
        };
        out.push(match decoded {
            Some(s) => CellValue::Text(s),
            None => CellValue::Unreadable(format!("<unsupported type: {type_name}>")),
        });
    }
    out
}

/// 按驱动给标识符加引号,内部的同种引号翻倍。
pub(crate) fn quote_ident(kind: DriverKind, name: &str) -> String {
    let quote = match kind {
        DriverKind::Postgres => '"',
        DriverKind::MySQL | DriverKind::Sqlite => '`',
        DriverKind::MongoDB => unreachable!("quote_ident 不处理 MongoDB"),
    };
    let doubled = name.replace(quote, &format!("{quote}{quote}"));
    format!("{quote}{doubled}{quote}")
}

pub(crate) fn quote_table(kind: DriverKind, schema: Option<&str>, table: &str) -> String {
    match schema {
        Some(s) if kind == DriverKind::Postgres => {
            format!("{}.{}", quote_ident(kind, s), quote_ident(kind, table))
        }
        _ => quote_ident(kind, table),
    }
}

/// 浏览页 SQL 生成:`LIMIT page_size+1` 用来判断"是否有下一页"(多出的
/// 第 page_size+1 行渲染前丢弃),不做 `COUNT(*)`(设计文档"架构与数据流
/// §5")。`where_clause`/`order_by` 原样拼接,不转义——原始片段输入框的
/// 既定口径,用户对拼错/注入自担。
pub(crate) fn build_browse_sql(
    kind: DriverKind,
    schema: Option<&str>,
    table: &str,
    where_clause: &str,
    order_by: &str,
    page: u32,
    page_size: u32,
) -> String {
    let mut sql = format!("SELECT * FROM {}", quote_table(kind, schema, table));
    let w = where_clause.trim();
    if !w.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(w);
    }
    let o = order_by.trim();
    if !o.is_empty() {
        sql.push_str(" ORDER BY ");
        sql.push_str(o);
    }
    sql.push_str(&format!(
        " LIMIT {} OFFSET {}",
        page_size as u64 + 1,
        page as u64 * page_size as u64
    ));
    sql
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatementKind {
    /// `fetch_all` 走结果集渲染。
    Rows,
    /// `execute` 走"N 行受影响"/DDL 文案。
    Execute,
}

/// 按 SQL 文本首个关键字(大小写不敏感、忽略前导空白)分流。设计文档
/// "架构与数据流 §6":不识别 `RETURNING` 子句,`INSERT`/`UPDATE`/`DELETE`
/// 一律走 `Execute`。
pub(crate) fn classify_statement(sql: &str) -> StatementKind {
    let first_word: String = sql
        .trim_start()
        .chars()
        .take_while(|c| c.is_alphabetic())
        .collect::<String>()
        .to_ascii_uppercase();
    match first_word.as_str() {
        "SELECT" | "WITH" | "SHOW" | "EXPLAIN" | "PRAGMA" => StatementKind::Rows,
        _ => StatementKind::Execute,
    }
}

/// `Execute` 分支里进一步区分"DDL(执行成功,不显示行数)" vs "DML(显示
/// 受影响行数)"。
pub(crate) fn is_ddl_keyword(sql: &str) -> bool {
    let first_word: String = sql
        .trim_start()
        .chars()
        .take_while(|c| c.is_alphabetic())
        .collect::<String>()
        .to_ascii_uppercase();
    matches!(
        first_word.as_str(),
        "CREATE" | "ALTER" | "DROP" | "TRUNCATE"
    )
}

/// 浏览页一次查询的结果:`has_more` 由"多取一行"判断(设计文档"架构与
/// 数据流 §5"),渲染前已把多出的那行丢弃。
#[derive(Debug, Clone)]
pub struct BrowsePage {
    pub result: QueryResult,
    pub has_more: bool,
}

/// `browse_table` 的参数对象:8 个位置参数里 `schema`/`table`/
/// `where_clause`/`order_by` 四个 `Option<&str>`/`&str` 挨在一起,顺序传错
/// 编译器发现不了(Rust Design Patterns:Builder,用具名字段替代同类型
/// 位置参数)。
pub(crate) struct BrowseTableParams<'a> {
    pub(crate) kind: DriverKind,
    pub(crate) url: &'a str,
    pub(crate) schema: Option<&'a str>,
    pub(crate) table: &'a str,
    pub(crate) where_clause: &'a str,
    pub(crate) order_by: &'a str,
    pub(crate) page: u32,
    pub(crate) page_size: u32,
}

pub(crate) async fn browse_table(
    params: BrowseTableParams<'_>,
) -> Result<BrowsePage, dozer_model::LocalizedText> {
    let BrowseTableParams {
        kind,
        url,
        schema,
        table,
        where_clause,
        order_by,
        page,
        page_size,
    } = params;
    let sql = build_browse_sql(kind, schema, table, where_clause, order_by, page, page_size);
    let work = async {
        let pool = connect_native(kind, url).await?;
        let mut result = match &pool {
            NativePool::Pg(p) => {
                let rows = sqlx::query(&sql).fetch_all(p).await.map_err(db_error)?;
                rows_to_result(&rows, stringify_pg_row)
            }
            NativePool::MySql(p) => {
                let rows = sqlx::query(&sql).fetch_all(p).await.map_err(db_error)?;
                rows_to_result(&rows, stringify_mysql_row)
            }
            NativePool::Sqlite(p) => {
                let rows = sqlx::query(&sql).fetch_all(p).await.map_err(db_error)?;
                rows_to_result(&rows, stringify_sqlite_row)
            }
        };
        close_native(pool).await;
        let has_more = result.rows.len() > page_size as usize;
        if has_more {
            result.rows.truncate(page_size as usize);
        }
        Ok::<_, dozer_model::LocalizedText>(BrowsePage { result, has_more })
    };
    match tokio::time::timeout(std::time::Duration::from_secs(15), work).await {
        Ok(r) => r,
        Err(_) => Err(keyed("error.query_timeout_15s", "Query timed out (15s)")),
    }
}

/// MongoDB 集合浏览:游标式拉取,`limit(page_size+1)` 判"是否有下一页"
/// (同浏览页其余路径,不做 `COUNT(*)`)。单列 `document`,整份 JSON 文本
/// (设计文档"架构与数据流 §4")。
pub(crate) async fn browse_collection(
    url: &str,
    db_name: &str,
    name: &str,
    page: u32,
    page_size: u32,
) -> Result<BrowsePage, dozer_model::LocalizedText> {
    use futures::stream::TryStreamExt;
    let work = async {
        let client = mongodb::Client::with_uri_str(url).await.map_err(db_error)?;
        let coll: mongodb::Collection<mongodb::bson::Document> =
            client.database(db_name).collection(name);
        let mut cursor = coll
            .find(mongodb::bson::doc! {})
            .skip(page as u64 * page_size as u64)
            .limit(page_size as i64 + 1)
            .await
            .map_err(db_error)?;
        let mut docs = Vec::new();
        while let Some(doc) = cursor.try_next().await.map_err(db_error)? {
            docs.push(doc);
        }
        let has_more = docs.len() > page_size as usize;
        docs.truncate(page_size as usize);
        let rows = docs
            .into_iter()
            .map(|d| {
                let json = mongodb::bson::Bson::Document(d).into_relaxed_extjson();
                vec![CellValue::Text(
                    serde_json::to_string_pretty(&json).unwrap_or_default(),
                )]
            })
            .collect();
        Ok::<_, dozer_model::LocalizedText>(BrowsePage {
            result: QueryResult {
                truncated: false,
                columns: vec!["document".to_string()],
                rows,
            },
            has_more,
        })
    };
    match tokio::time::timeout(std::time::Duration::from_secs(15), work).await {
        Ok(r) => r,
        Err(_) => Err(keyed("error.query_timeout_15s", "Query timed out (15s)")),
    }
}

/// 任意 SQL 执行入口。语句分流见 `classify_statement`(设计文档"架构与
/// 数据流 §6");超时比被动加载的 5 秒更宽(30秒)——用户主动点"执行"、
/// 愿意等,且任意 SQL 可能是有意的慢查询。
/// 流式取结果,读到上限的下一行就停:无论表多大,内存里最多这么多行。
async fn capped<R: sqlx::Row>(
    mut stream: impl futures::Stream<Item = Result<R, sqlx::Error>> + Unpin,
    stringify: impl Fn(&R) -> Vec<CellValue>,
) -> Result<QueryResult, dozer_model::LocalizedText>
where
    <R::Database as sqlx::Database>::Column: sqlx::Column,
{
    use futures::TryStreamExt;
    let mut rows = Vec::new();
    let mut truncated = false;
    while let Some(row) = stream.try_next().await.map_err(db_error)? {
        if rows.len() == QUERY_ROW_LIMIT {
            truncated = true;
            break;
        }
        rows.push(row);
    }
    let mut result = rows_to_result(&rows, stringify);
    result.truncated = truncated;
    Ok(result)
}

pub(crate) async fn run_query(
    kind: DriverKind,
    url: &str,
    sql: &str,
) -> Result<QueryOutcome, dozer_model::LocalizedText> {
    let work = async {
        let pool = connect_native(kind, url).await?;
        let outcome = match classify_statement(sql) {
            StatementKind::Rows => {
                let result = match &pool {
                    NativePool::Pg(p) => {
                        capped(sqlx::query(sql).fetch(p), stringify_pg_row).await?
                    }
                    NativePool::MySql(p) => {
                        capped(sqlx::query(sql).fetch(p), stringify_mysql_row).await?
                    }
                    NativePool::Sqlite(p) => {
                        capped(sqlx::query(sql).fetch(p), stringify_sqlite_row).await?
                    }
                };
                QueryOutcome::Rows(result)
            }
            StatementKind::Execute => {
                let affected = match &pool {
                    NativePool::Pg(p) => sqlx::query(sql)
                        .execute(p)
                        .await
                        .map_err(db_error)?
                        .rows_affected(),
                    NativePool::MySql(p) => sqlx::query(sql)
                        .execute(p)
                        .await
                        .map_err(db_error)?
                        .rows_affected(),
                    NativePool::Sqlite(p) => sqlx::query(sql)
                        .execute(p)
                        .await
                        .map_err(db_error)?
                        .rows_affected(),
                };
                if is_ddl_keyword(sql) {
                    QueryOutcome::Ddl
                } else {
                    QueryOutcome::Affected(affected)
                }
            }
        };
        close_native(pool).await;
        Ok::<_, dozer_model::LocalizedText>(outcome)
    };
    match tokio::time::timeout(std::time::Duration::from_secs(30), work).await {
        Ok(r) => r,
        Err(_) => Err(keyed("error.query_timeout_30s", "Query timed out (30s)")),
    }
}

#[cfg(test)]
mod input_id_tests {
    use super::is_database_input_id;

    #[test]
    fn every_database_input_blocks_terminal_forwarding() {
        for id in [
            "db-query",
            "db-browse-where",
            "db-browse-order",
            "db-tree-filter",
            "db-cell-detail",
            "db-form-password",
        ] {
            assert!(
                is_database_input_id(&iced_widget::core::widget::Id::new(id)),
                "{id}"
            );
        }
        assert!(!is_database_input_id(&iced_widget::core::widget::Id::new(
            "db-unknown"
        )));
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    #[tokio::test]
    async fn run_query_stops_at_row_limit() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}?mode=rwc", dir.path().join("t.db").display());
        let outcome = run_query(
            DriverKind::Sqlite,
            &url,
            "WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM t WHERE n<1500) SELECT n FROM t",
        )
        .await
        .unwrap();
        let QueryOutcome::Rows(r) = outcome else {
            panic!("expected rows")
        };
        assert_eq!((r.rows.len(), r.truncated), (1000, true));
        assert_eq!(r.columns, ["n"]);
    }

    async fn rows_of(kind: DriverKind, url: &str, sql: &str) -> QueryResult {
        match run_query(kind, url, sql).await {
            Ok(QueryOutcome::Rows(r)) => r,
            other => panic!("expected rows: {other:?}"),
        }
    }

    #[tokio::test]
    async fn values_that_cannot_be_read_are_not_passed_off_as_text() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}?mode=rwc", dir.path().join("t.db").display());
        let r = rows_of(
            DriverKind::Sqlite,
            &url,
            "SELECT x'0001' AS b, '<2 bytes>' AS t",
        )
        .await;
        assert!(matches!(r.rows[0][0], CellValue::Unreadable(_)), "{r:?}");
        assert!(matches!(r.rows[0][1], CellValue::Text(_)));
        assert!(has_unreadable(&r));
    }

    /// 需要真实服务:`DOZER_TEST_MYSQL_URL=mysql://… cargo test -p dozer-app -- --ignored real_mysql`。
    #[tokio::test]
    #[ignore = "needs a MySQL server"]
    async fn real_mysql_common_column_types_are_readable() {
        let url = std::env::var("DOZER_TEST_MYSQL_URL").unwrap();
        for sql in [
            "DROP TABLE IF EXISTS dozer_types",
            "CREATE TABLE dozer_types (b BOOLEAN, t1 TINYINT UNSIGNED, t2 SMALLINT UNSIGNED, \
             t3 MEDIUMINT UNSIGNED, t4 INT UNSIGNED, t5 BIGINT UNSIGNED, s1 TINYTEXT, \
             s2 MEDIUMTEXT, s3 LONGTEXT, y YEAR, tm TIME, st SET('a','b'), bi BIT(8), \
             bl LONGBLOB)",
            "INSERT INTO dozer_types VALUES (1, 200, 60000, 16000000, 4000000000, \
             18000000000000000000, 'a', 'b', 'c', 2026, '-25:00:01', 'a,b', b'101', x'0001')",
        ] {
            run_query(DriverKind::MySQL, &url, sql).await.unwrap();
        }
        let r = rows_of(DriverKind::MySQL, &url, "SELECT * FROM dozer_types").await;
        let got: Vec<(&str, &CellValue)> = r
            .columns
            .iter()
            .map(String::as_str)
            .zip(&r.rows[0])
            .collect();
        let want = [
            ("b", "1"),
            ("t1", "200"),
            ("t2", "60000"),
            ("t3", "16000000"),
            ("t4", "4000000000"),
            ("t5", "18000000000000000000"),
            ("s1", "a"),
            ("s2", "b"),
            ("s3", "c"),
            ("y", "2026"),
            ("tm", "-25:00:01"),
            ("st", "a,b"),
            ("bi", "5"),
        ];
        for ((name, cell), (want_name, value)) in got.iter().zip(want) {
            assert_eq!(*name, want_name);
            assert_eq!(**cell, CellValue::Text(value.into()), "{name}");
        }
        assert!(matches!(r.rows[0][13], CellValue::Unreadable(_)));
    }

    async fn first_rows_arrive_without_waiting_for_the_rest(
        kind: DriverKind,
        url: &str,
        sql: &str,
    ) {
        let started = std::time::Instant::now();
        let r = rows_of(kind, url, sql).await;
        assert_eq!((r.rows.len(), r.truncated), (QUERY_ROW_LIMIT, true));
        let took = started.elapsed();
        assert!(took.as_secs() < 5, "took {took:?}");
    }

    #[tokio::test]
    #[ignore = "needs a PostgreSQL server"]
    async fn real_postgres_truncated_results_do_not_wait_for_every_row() {
        let url = std::env::var("DOZER_TEST_PG_URL").unwrap();
        first_rows_arrive_without_waiting_for_the_rest(
            DriverKind::Postgres,
            &url,
            "SELECT repeat('x', 1000) FROM generate_series(1, 5000000)",
        )
        .await;
    }

    #[tokio::test]
    #[ignore = "needs a MySQL server"]
    async fn real_mysql_truncated_results_do_not_wait_for_every_row() {
        let url = std::env::var("DOZER_TEST_MYSQL_URL").unwrap();
        first_rows_arrive_without_waiting_for_the_rest(
            DriverKind::MySQL,
            &url,
            "SELECT repeat('x', 1000) FROM information_schema.columns a, \
             information_schema.columns b LIMIT 5000000",
        )
        .await;
    }

    #[test]
    fn quote_ident_escapes_embedded_quotes() {
        assert_eq!(quote_ident(DriverKind::Postgres, "a\"b"), "\"a\"\"b\"");
        assert_eq!(quote_ident(DriverKind::MySQL, "a`b"), "`a``b`");
        assert_eq!(
            quote_table(DriverKind::Postgres, Some("s\"x"), "t"),
            "\"s\"\"x\".\"t\""
        );
    }
}
